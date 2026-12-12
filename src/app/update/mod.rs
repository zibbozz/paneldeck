//! Selbst-Update aus den GitHub-Releases (Issue #113).
//!
//! Ablauf: Prüfen (Knopf unter *Einstellungen → Info → Updates* oder automatisch beim Start, höchstens einmal am Tag – Standard aus) →
//! neuere reguläre Version gefunden → Knopf in der Fensterleiste → Dialog („Jetzt aktualisieren“, „Später“, „Diese Version
//! überspringen“, „Was ist neu“) → Herunterladen samt Prüfung gegen `SHA256SUMS.txt` → bei laufenden Sitzungen nachfragen →
//! (Hauptversion: Datenbank sichern) → installieren (Setup still bzw. `paneldeck.exe` tauschen) → Zustand speichern, neu starten.
//! Alles Netzwerk läuft in Hintergrundfäden; die Oberfläche blockiert nie. Agenten (MCP) können kein Update auslösen.
//!
//! - `version.rs`: SemVer-Vergleich · `release.rs`: API-Antwort, Dateien, Prüfsummen, erlaubte Adressen, Entscheidung
//! - `http.rs`: Abruf mit Weiterleitungsprüfung (WinHTTP; Attrappe in Tests) · `sha256.rs`, `zip.rs`: Prüfsumme, ZIP lesen
//! - `install.rs`: Installationsart, Setup/Tausch, Neustart · `ui.rs`: Fensterleisten-Knopf, Dialoge, Abschnitt unter „Info“

pub(super) mod http;
pub mod install;
/// llama.cpp-Komponente: Knopf „llama.cpp installieren“ und Auffrischen beim portablen Update (#404).
pub(crate) mod cuda_pack;
/// CUDA-Paket für Bilder (#483, Entscheidung 13): eigene Release-Datei `paneldeck-<v>-cuda-pack-sd.zip`.
pub(crate) mod cuda_pack_sd;
pub(crate) mod llama;
/// Sprachpaket im Selbst-Update (#368).
pub(crate) mod pack;
pub(super) mod release;
/// „stable-diffusion.cpp installieren“ (#483, Entscheidung 19): gepinnte Archive des offiziellen Releases.
pub(crate) mod sdcpp;
pub(crate) mod sha256;
mod ui;
pub(super) mod version;
pub(crate) mod zip;

// Für `main.rs`: vor der Einzelinstanz-Weiterleitung aufrufen.
pub use install::wait_for_previous_instance;

use crate::state::Lang;
use release::{Flavor, Offer, Outcome, Plan};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use version::Version;

/// Automatische Prüfung höchstens einmal in 24 Stunden.
pub const DAY_SECS: i64 = 24 * 3600;
/// Nach einer gescheiterten automatischen Prüfung (z. B. offline) frühestens nach einer Stunde erneut.
const RETRY_SECS: i64 = 3600;

pub fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Ist eine automatische Prüfung fällig? Nur wenn eingeschaltet, für diesen Start erlaubt (`--no-update-check`) und die letzte
/// erfolgreiche Prüfung mindestens 24 h her ist (eine Uhr, die zurückgestellt wurde, blockiert nicht dauerhaft).
pub fn auto_due(enabled: bool, allowed: bool, last_check: i64, retry_at: i64, now: i64) -> bool {
    enabled && allowed && now >= retry_at && (last_check <= 0 || now < last_check || now - last_check >= DAY_SECS)
}

/// Soll der Knopf in der Fensterleiste nach einer Prüfung erscheinen? Übersprungene Versionen nur bei manueller Prüfung.
pub fn show_after_check(manual: bool, skipped: bool) -> bool {
    manual || !skipped
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Idle,
    Checking { manual: bool },
    Downloading,
    /// Heruntergeladen und geprüft; wartet auf die Bestätigung des Neustarts.
    Ready,
    Installing,
}

enum Msg {
    Checked { manual: bool, res: Result<Outcome, String> },
    /// Sprachpaket (#368), vor `Downloaded` gemeldet.
    Pack(PackDl),
    /// llama.cpp-Komponente im portablen ZIP (#404), vor `Downloaded` gemeldet (`Ready` nennt das ZIP des Programms selbst).
    Llama(PackDl),
    /// Geprüfte Datei samt erwarteter Prüfsumme (wird vor der Installation erneut verglichen).
    Downloaded(Result<(PathBuf, [u8; 32]), String>),
    /// Fertig; `Some` = das Programm ist aktualisiert, das Sprachpaket aber nicht (Meldung vor dem Neustart).
    Installed(Result<Option<String>, InstallFail>),
}

/// Ergebnis des Sprachpakets beim Download (#368). Ein Fehler hält das Programm-Update nie auf.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum PackDl {
    /// Kein Paket installiert bzw. keins im Release: nichts zu tun.
    Skipped,
    /// Installiertes Paket hat schon diesen Inhalts-Hash: nicht geladen.
    Current,
    /// Geladen und geprüft (Datei, erwartete Hashes von ZIP und Inhalt).
    Ready(PathBuf, pack::Want),
    /// Nicht geladen bzw. verworfen (Text); das alte Paket bleibt.
    Failed(String),
}

/// Zustand des Updates in der Oberfläche (ein Feld in `App`).
pub struct Updater {
    /// Automatische Prüfung für diesen Start erlaubt (`false` bei `--no-update-check`).
    allowed: bool,
    pub(super) phase: Phase,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    /// Bekannte neuere Version.
    pub(super) offer: Option<Offer>,
    /// „Später“: Knopf bis zur nächsten Prüfung bzw. zum nächsten Start ausblenden.
    hidden: bool,
    /// „Später“ während des Downloads: danach nicht nachfragen, nur „Neu starten“ in der Fensterleiste zeigen.
    deferred: bool,
    pub(super) dialog: bool,
    pub(super) confirm_restart: bool,
    /// Ergebnis der letzten Prüfung bzw. letzter Fehler (Text, ok).
    pub(super) result: Option<(String, bool)>,
    /// Fehler des Downloads/der Installation (im Dialog).
    pub(super) error: Option<String>,
    /// Neutraler Hinweis im Dialog (z. B. Download abgebrochen).
    pub(super) info: Option<String>,
    /// Heruntergeladene, geprüfte Datei und ihre erwartete SHA-256-Prüfsumme.
    prepared: Option<(PathBuf, [u8; 32])>,
    /// Sprachpaket (#368): geladenes, geprüftes ZIP; Hinweis zum Paket (aktuell, gescheitert); Download läuft gerade.
    pub(super) prepared_pack: Option<(PathBuf, pack::Want)>,
    pub(super) pack_note: Option<String>,
    pack_stage: Arc<AtomicBool>,
    /// llama.cpp (#404, nur portabel): wird aus dem geladenen ZIP mit ersetzt (Datei = `prepared`), Hinweis dazu.
    pub(super) prepared_llama: Option<(PathBuf, pack::Want)>,
    pub(super) llama_note: Option<String>,
    /// llama.cpp kommt mit diesem Update neu dazu (angehakt), statt ersetzt zu werden (Texte „installiert“/„ersetzt“).
    llama_fresh: bool,
    /// Häkchen im Dialog: fehlende Komponenten mit dem Update nachinstallieren (Standard aus, je Angebot neu).
    pub(super) want_llama: bool,
    pub(super) want_pack: bool,
    /// Schalter `/WITH=` für das stille Setup aus der Auswahl beim Download.
    setup_with: Vec<&'static str>,
    /// Programm installiert, Sprachpaket nicht: Meldung mit *Neu starten* (der Neustart wartet auf den Klick).
    pub(super) restart_note: Option<String>,
    retry_at: i64,
    next_tick: Instant,
    /// Gezählte Frames bis 2: nach dem ersten gezeichneten Frame wird `paneldeck.exe.old` gelöscht.
    frames: u8,
    flavor: Option<Option<Flavor>>,
}

impl Updater {
    pub fn new(auto_check_allowed: bool) -> Self {
        // Im Hintergrund: der Start soll nicht warten.
        std::thread::spawn(|| cleanup_old_downloads(&downloads_root()));
        let (tx, rx) = std::sync::mpsc::channel();
        Self {
            allowed: auto_check_allowed,
            phase: Phase::Idle,
            tx,
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
            done: Arc::new(AtomicU64::new(0)),
            total: Arc::new(AtomicU64::new(0)),
            offer: None,
            hidden: false,
            deferred: false,
            dialog: false,
            confirm_restart: false,
            result: None,
            error: None,
            info: None,
            prepared: None,
            prepared_pack: None,
            pack_note: None,
            pack_stage: Arc::new(AtomicBool::new(false)),
            prepared_llama: None,
            llama_note: None,
            llama_fresh: false,
            want_llama: false,
            want_pack: false,
            setup_with: Vec::new(),
            restart_note: None,
            retry_at: 0,
            // Erste automatische Prüfung kurz nach dem Start (nicht im ersten Frame, damit der Start nicht wartet).
            next_tick: Instant::now() + Duration::from_secs(3),
            frames: 0,
            flavor: None,
        }
    }

    /// Ist der Knopf in der Fensterleiste sichtbar?
    pub(super) fn button_visible(&self) -> bool {
        matches!(self.phase, Phase::Downloading | Phase::Ready | Phase::Installing) || (self.offer.is_some() && !self.hidden)
    }

    pub(super) fn busy(&self) -> bool {
        self.phase != Phase::Idle
    }

    /// Fortschritt des Downloads (geladen, gesamt; gesamt 0 = unbekannt).
    pub(super) fn progress(&self) -> (u64, u64) {
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed))
    }

    /// Wird gerade das Sprachpaket geladen (#368)?
    pub(super) fn pack_downloading(&self) -> bool {
        self.phase == Phase::Downloading && self.pack_stage.load(Ordering::Relaxed)
    }

    pub(super) fn flavor(&mut self, exe: &Path) -> Option<Flavor> {
        *self.flavor.get_or_insert_with(|| install::detect(exe))
    }

    /// „Später“. Während des Downloads: weiterladen, danach nur den Knopf „Neu starten“ zeigen (keine Nachfrage).
    pub(super) fn later(&mut self) {
        if self.phase == Phase::Downloading {
            self.deferred = true;
        } else {
            self.hidden = true;
        }
        self.dialog = false;
    }

    /// Prüfung starten (im Hintergrund).
    pub(super) fn start_check(&mut self, manual: bool, exe: PathBuf, skip: String, lang: Lang, ctx: &eframe::egui::Context) {
        if self.busy() {
            return;
        }
        self.phase = Phase::Checking { manual };
        if manual {
            self.result = Some((lang.t("Suche nach Updates …", "Checking for updates …").into(), true));
        }
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        std::thread::spawn(move || {
            let res = check(&exe, &skip, lang, &cancel);
            let _ = tx.send(Msg::Checked { manual, res });
            ctx.request_repaint();
        });
    }

    /// Download der angebotenen Version starten; ist neben `exe` ein Sprachpaket installiert und hat es sich geändert,
    /// danach auch das ZIP mit Sprachpaket (#368). Angehakte fehlende Komponenten bestimmen die Datei
    /// ([`release::choose`]): mit Sprachpaket die große Variante, sonst die kleine.
    pub(super) fn start_download(&mut self, exe: PathBuf, lang: Lang, ctx: &eframe::egui::Context) {
        let Some(offer) = self.offer.clone() else { return };
        let Offer { plan: Plan::Install { sums, .. }, pack, .. } = offer.clone() else { return };
        if self.busy() {
            return;
        }
        let flavor = self.flavor(&exe);
        // stable-diffusion.cpp (#483): eine installierte Komponente nimmt der Full-Installer mit (/WITH=sdcpp)
        let sd = !crate::imagegen::program::installed().base_missing();
        let Some(choice) = release::choose_with_sd(&offer, flavor, self.want_llama, self.want_pack, sd) else {
            self.error = Some(lang.t("Die große Variante mit Sprachpaket fehlt in diesem Release – ohne Sprachpaket aktualisieren oder von der Release-Seite laden.", "The large variant with the language pack is missing in this release – update without the language pack or download it from the release page.").into());
            return;
        };
        let version = offer.version.clone();
        let asset = choice.asset.clone();
        self.setup_with = choice.setup_with.clone();
        // llama.cpp steckt im portablen ZIP; der Installer nimmt eine installierte Komponente selbst mit (#404).
        let llama_check = flavor == Some(Flavor::Portable);
        // Paket aus der großen Variante neu installieren: dann kein eigener Download für ein (nicht installiertes) Paket
        let pack = pack.filter(|_| !choice.pack_from_zip);
        self.phase = Phase::Downloading;
        self.error = None;
        self.info = None;
        self.pack_note = None;
        self.llama_note = None;
        self.prepared_llama = None;
        self.llama_fresh = choice.llama_from_zip || choice.setup_with.contains(&release::WITH_LLAMACPP);
        self.deferred = false;
        self.cancel.store(false, Ordering::Relaxed);
        self.pack_stage.store(false, Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
        self.total.store(asset.size, Ordering::Relaxed);
        let (tx, ctx, cancel, done, total, stage) = (self.tx.clone(), ctx.clone(), self.cancel.clone(), self.done.clone(), self.total.clone(), self.pack_stage.clone());
        std::thread::spawn(move || {
            let t = match http::system_transport() {
                Ok(t) => t,
                Err(e) => {
                    let _ = tx.send(Msg::Downloaded(Err(e.text(lang))));
                    ctx.request_repaint();
                    return;
                }
            };
            let mut progress = |d: u64, tot: Option<u64>| {
                done.store(d, Ordering::Relaxed);
                if let Some(t) = tot {
                    total.store(t, Ordering::Relaxed);
                }
            };
            // G16: `SHA256SUMS.txt` nur einmal laden; Paket und Komponenten lesen denselben Text (ein zweiter Abruf, der
            // scheitert, verwarf früher den fertigen Download – auch ohne Sprachpaket und llama.cpp).
            let res = download_with_sums(t.as_ref(), &asset, &sums, &version, &downloads_root(), lang, &cancel, &mut progress);
            if let (Ok((path, _, text)), Some(pa)) = (&res, &pack) {
                stage.store(true, Ordering::Relaxed);
                done.store(0, Ordering::Relaxed);
                total.store(pa.size, Ordering::Relaxed);
                let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
                let p = download_pack_with(t.as_ref(), &exe, pa, text, &version, &dir, lang, &cancel, &mut progress);
                if cancel.load(Ordering::Relaxed) {
                    // „Download abbrechen“ gilt für beides
                    let _ = std::fs::remove_dir_all(&dir);
                    let _ = tx.send(Msg::Downloaded(Err(lang.t("Abgebrochen.", "Cancelled.").into())));
                    ctx.request_repaint();
                    return;
                }
                let _ = tx.send(Msg::Pack(p));
            }
            // Komponenten aus dem geladenen ZIP (portabel): angehakte müssen klappen, sonst gibt es kein halbes Update
            let mut res = res;
            if let Ok((path, _, text)) = &res
                && (llama_check || choice.pack_from_zip)
            {
                // Fehler gibt es hier nur für angehakte Komponenten (dann kein halbes Update); sonst höchstens einen Hinweis.
                let extra = (|| {
                    let p = if choice.pack_from_zip { Some(pack_in_zip(text, &asset.name, path, lang)?) } else { None };
                    let l = llama_in_zip(&exe, &asset.name, text, path, lang, choice.llama_from_zip)?;
                    Ok::<_, String>((p, l))
                })();
                match extra {
                    Ok((p, l)) => {
                        if let Some(p) = p {
                            let _ = tx.send(Msg::Pack(p));
                        }
                        let _ = tx.send(Msg::Llama(l));
                    }
                    Err(e) => {
                        if let Some(d) = path.parent() {
                            let _ = std::fs::remove_dir_all(d);
                        }
                        res = Err(e);
                    }
                }
            }
            let _ = tx.send(Msg::Downloaded(res.map(|(path, want, _)| (path, want))));
            ctx.request_repaint();
        });
    }

    pub(super) fn cancel_download(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Installation starten (nach der Bestätigung). `backup` = Sicherungen vorher ([`PreBackup`]). Wird das Sprachpaket mit
    /// ersetzt, hat der Aufrufer die Sprachserver beendet: `stops` = die Fäden, die sie beenden (auf sie wird vor dem Tausch
    /// gewartet), `guard` = Startsperre bis zum Ende der Installation (W1).
    pub(super) fn start_install(&mut self, exe: PathBuf, backup: PreBackup, lang: Lang, ctx: &eframe::egui::Context, stops: Vec<std::thread::JoinHandle<()>>, guard: Option<crate::lsp::langpack::SwapGuard>) {
        let (Some((file, want)), Some(offer)) = (self.prepared.clone(), self.offer.clone()) else { return };
        if self.phase != Phase::Ready {
            return;
        }
        // G12: nicht, solange „llama.cpp installieren“ läuft (beide ersetzen `llamacpp\`; das Setup ohne die Sperre des Tauschs)
        if llama::job().state() == llama::JobState::Running {
            self.error = Some(llama_job_busy(lang).into());
            self.dialog = true;
            return;
        }
        // ebenso „stable-diffusion.cpp installieren“ (#483: der Full-Installer ersetzt dieselben Ordner in `sdcpp\`)
        if sdcpp::job().state() == sdcpp::JobState::Running || cuda_pack_sd::job().state() == sdcpp::JobState::Running {
            self.error = Some(lang.t("stable-diffusion.cpp bzw. das CUDA-Paket für Bilder wird gerade installiert – das Update lässt sich danach installieren.", "stable-diffusion.cpp or the CUDA pack for images is being installed right now – the update can be installed afterwards.").into());
            self.dialog = true;
            return;
        }
        // Ab hier sperrt das Update den Knopf „llama.cpp installieren“ (im UI-Faden gesetzt: kein Wettlauf mit dem Knopf).
        let busy = llama::UpdateBusy::new();
        self.phase = Phase::Installing;
        self.error = None;
        let flavor = self.flavor(&exe);
        let pack = self.prepared_pack.clone();
        let llama = self.prepared_llama.clone();
        let setup_with = self.setup_with.clone();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _guard = guard;
            let _busy = busy;
            // Erst das Programm; Sprachpaket und llama.cpp danach und nur nach bestem Bemühen (#368, #404). Das stille Setup
            // (installiert) sperrt llama.cpp selbst bis zu seinem Ende (W3/G13, in `install`).
            let res = install(&exe, flavor, &file, &want, &offer, backup, lang, &setup_with).map(|lock| {
                // H23: Paket und llama.cpp aus derselben, schon geprüften Datei nehmen den gesperrten Handle (kein neuer Hash)
                let from = |f: &Path| lock.as_ref().filter(|_| f == file.as_path());
                let p = pack.and_then(|(pf, pw)| {
                    // Die Sprachserver sind beendet, wenn ihre Fäden enden (höchstens etwa eine Sekunde).
                    for h in stops {
                        let _ = h.join();
                    }
                    install_pack(&exe, &pf, &pw, &offer.version, lang, from(&pf))
                });
                let l = llama.and_then(|(lf, lw)| install_llama(&exe, &lf, &lw, &offer.version, lang, from(&lf)));
                match (p, l) {
                    (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
                    (a, b) => a.or(b),
                }
            });
            let _ = tx.send(Msg::Installed(res));
            ctx.request_repaint();
        });
    }

    /// Nachrichten der Hintergrundfäden abholen. Liefert `true`, wenn die Installation fertig ist (→ neu starten).
    pub(super) fn poll(&mut self, settings: &mut crate::state::Settings) -> bool {
        let lang = settings.language;
        let mut installed = false;
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Checked { manual, res } => {
                    self.phase = Phase::Idle;
                    match res {
                        Ok(Outcome::UpToDate) => {
                            settings.update_last_check = now_unix();
                            self.offer = None;
                            self.result = Some((format!("{} ({})", lang.t("Paneldeck ist aktuell", "Paneldeck is up to date"), Version::current()), true));
                        }
                        Ok(Outcome::Newer { offer, skipped }) => {
                            settings.update_last_check = now_unix();
                            let mut text = format!("{} {} {}", lang.t("Version", "Version"), offer.version, lang.t("ist verfügbar", "is available"));
                            if skipped {
                                text.push_str(lang.t(" (übersprungen)", " (skipped)"));
                            }
                            self.result = Some((text, true));
                            if show_after_check(manual, skipped) {
                                self.hidden = false;
                                self.dialog |= manual;
                                if self.offer.as_ref().map(|o| &o.version) != Some(&offer.version) {
                                    self.prepared = None;
                                    self.prepared_pack = None;
                                    self.prepared_llama = None;
                                    // Häkchen gelten je Angebot (Standard aus)
                                    self.want_llama = false;
                                    self.want_pack = false;
                                }
                                self.offer = Some(offer);
                            }
                        }
                        Err(e) => {
                            self.retry_at = now_unix() + RETRY_SECS;
                            self.result = Some((format!("{}: {e}", lang.t("Prüfung fehlgeschlagen", "Check failed")), false));
                        }
                    }
                }
                Msg::Pack(p) => match p {
                    PackDl::Ready(f, w) => {
                        self.prepared_pack = Some((f, w));
                        self.pack_note = Some(lang.t("Das Sprachpaket wird mit installiert bzw. ersetzt.", "The language pack is installed or replaced too.").into());
                    }
                    PackDl::Current => {
                        self.prepared_pack = None;
                        self.pack_note = Some(lang.t("Das Sprachpaket ist aktuell – nicht geladen.", "The language pack is up to date – not downloaded.").into());
                    }
                    PackDl::Skipped => self.prepared_pack = None,
                    PackDl::Failed(e) => {
                        self.prepared_pack = None;
                        self.pack_note = Some(format!(
                            "{}: {e}",
                            lang.t("Sprachpaket nicht aktualisiert (das bisherige bleibt; das Programm-Update geht weiter)", "Language pack not updated (the current one stays; the program update goes on)")
                        ));
                    }
                },
                Msg::Llama(p) => match p {
                    PackDl::Ready(f, w) => {
                        self.prepared_llama = Some((f, w));
                        self.llama_note = Some(llama_ready_note(self.llama_fresh, lang).into());
                    }
                    PackDl::Current | PackDl::Skipped => self.prepared_llama = None,
                    PackDl::Failed(e) => {
                        self.prepared_llama = None;
                        self.llama_note = Some(format!("{}: {e}", lang.t("llama.cpp wird nicht aufgefrischt (das bisherige bleibt; das Programm-Update geht weiter)", "llama.cpp is not refreshed (the current one stays; the program update goes on)")));
                    }
                },
                Msg::Downloaded(res) => match res {
                    Ok(p) => {
                        self.prepared = Some(p);
                        self.phase = Phase::Ready;
                        // Nie still neu starten: immer nachfragen – außer der Nutzer hat „Später“ gewählt (dann nur der Knopf).
                        self.confirm_restart = !self.deferred;
                    }
                    Err(_) if self.cancel.load(Ordering::Relaxed) => {
                        // Selbst abgebrochen: kein Fehler, nur ein Hinweis.
                        self.phase = Phase::Idle;
                        self.info = Some(lang.t("Download abgebrochen.", "Download cancelled.").into());
                    }
                    Err(e) => {
                        self.phase = Phase::Idle;
                        self.error = Some(e);
                        self.dialog = true;
                    }
                },
                Msg::Installed(res) => match res {
                    Ok(None) => installed = true,
                    Ok(Some(note)) => {
                        // Programm installiert, Paket bzw. llama.cpp nicht: melden, der Neustart wartet auf den Klick.
                        self.prepared_pack = None;
                        self.prepared_llama = None;
                        self.restart_note = Some(note);
                    }
                    Err(InstallFail::Retry(e)) => {
                        // Datei bleibt geprüft liegen: erneut versuchen geht ohne neuen Download.
                        self.phase = Phase::Ready;
                        self.error = Some(e);
                        self.dialog = true;
                    }
                    Err(InstallFail::Discard(e)) => {
                        // Datei fehlt/verändert: verwerfen, damit ein neuer Download möglich ist (sonst bliebe „Bereit“ hängen).
                        self.discard_prepared();
                        self.phase = Phase::Idle;
                        self.error = Some(e);
                        self.dialog = true;
                    }
                    Err(InstallFail::StillRunning(e)) => {
                        // Das Setup arbeitet noch: nichts erneut anbieten (kein zweites Setup), nur melden.
                        self.prepared = None;
                        self.offer = None;
                        self.phase = Phase::Idle;
                        self.error = Some(e);
                        self.dialog = true;
                    }
                },
            }
        }
        installed
    }

    /// Vorbereitete Datei vergessen und samt (dann leerem) Download-Ordner löschen.
    fn discard_prepared(&mut self) {
        // llama.cpp kommt aus der Datei des Programms (unten gelöscht)
        self.prepared_llama = None;
        if let Some((p, _)) = self.prepared_pack.take() {
            let _ = std::fs::remove_file(&p);
        }
        if let Some((p, _)) = self.prepared.take() {
            let _ = std::fs::remove_file(&p);
            if let Some(d) = p.parent() {
                let _ = std::fs::remove_dir(d);
            }
        }
    }

    /// Pro Frame: `true` genau einmal, sobald der erste Frame gezeichnet ist (beim Aufruf im zweiten Frame).
    pub(super) fn first_frame_done(&mut self) -> bool {
        if self.frames >= 2 {
            return false;
        }
        self.frames += 1;
        self.frames == 2
    }

    /// Pro Frame (billig): ist eine automatische Prüfung fällig?
    pub(super) fn auto_tick(&mut self, settings: &crate::state::Settings) -> bool {
        if Instant::now() < self.next_tick || self.busy() {
            return false;
        }
        self.next_tick = Instant::now() + Duration::from_secs(60);
        auto_due(settings.update_auto_check, self.allowed, settings.update_last_check, self.retry_at, now_unix())
    }
}

/// Abfrage der API und Entscheidung.
fn check(exe: &Path, skip: &str, lang: Lang, cancel: &AtomicBool) -> Result<Outcome, String> {
    let t = http::system_transport().map_err(|e| e.text(lang))?;
    check_components(t.as_ref(), &Version::current(), install::detect(exe), skip, lang, cancel, pack::installed(exe), llama::installed(exe))
}

#[cfg(test)]
fn check_with(t: &dyn http::Transport, current: &Version, flavor: Option<Flavor>, skip: &str, lang: Lang, cancel: &AtomicBool) -> Result<Outcome, String> {
    check_full(t, current, flavor, skip, lang, cancel, false)
}

/// Abfrage und Entscheidung; `pack_installed` = neben der .exe liegt ein Sprachpaket (#368): dann gehört das ZIP mit
/// Sprachpaket zum Angebot (Windows, installierbar), geladen wird es erst bei geändertem SHA-256. (Tests; die App nimmt
/// [`check_components`].)
#[cfg(test)]
fn check_full(t: &dyn http::Transport, current: &Version, flavor: Option<Flavor>, skip: &str, lang: Lang, cancel: &AtomicBool, pack_installed: bool) -> Result<Outcome, String> {
    check_components(t, current, flavor, skip, lang, cancel, pack_installed, true)
}

/// Wie [`check_full`]; `llama_installed` = die llama.cpp-Komponente liegt schon neben der .exe. Nicht installierte
/// Komponenten bietet das Angebot zum Nachinstallieren an (`Offer::extras`, das Sprachpaket nur mit großer Variante).
#[allow(clippy::too_many_arguments)]
fn check_components(t: &dyn http::Transport, current: &Version, flavor: Option<Flavor>, skip: &str, lang: Lang, cancel: &AtomicBool, pack_installed: bool, llama_installed: bool) -> Result<Outcome, String> {
    let json = http::fetch_bytes(t, release::LATEST_URL, "application/vnd.github+json", release::MAX_JSON, cancel).map_err(|e| e.text(lang))?;
    let rel = release::parse_latest(&json).map_err(|e| format!("{}: {e}", lang.t("Unerwartete Antwort von GitHub", "Unexpected answer from GitHub")))?;
    let mut out = release::evaluate(current, &rel, flavor, skip);
    if let Outcome::Newer { offer, .. } = &mut out
        && matches!(flavor, Some(Flavor::Installed | Flavor::Portable))
        && matches!(offer.plan, Plan::Install { .. })
    {
        if pack_installed {
            offer.pack = pack::pack_asset(&rel);
        }
        offer.full = release::full_asset(&rel, flavor);
        offer.extras = release::Extras { llama: !llama_installed, pack: !pack_installed && offer.full.is_some() };
    }
    Ok(out)
}

/// Übergeordneter Ordner der Downloads: `%LOCALAPPDATA%\Paneldeck\updates` (nicht der gemeinsame, vorhersagbare Temp-Ordner).
fn downloads_root() -> PathBuf {
    match std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d).join("Paneldeck").join("updates"),
        None => std::env::temp_dir().join("Paneldeck-updates"),
    }
}

/// Neuer, leerer Download-Ordner `<root>/<pid>-<zufall>`: mit `create_dir` angelegt, damit nie ein schon vorhandener
/// (womöglich fremd vorbereiteter) Ordner benutzt wird. Die PID im Namen braucht das Aufräumen (`cleanup_old_downloads`).
fn fresh_download_dir(root: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    let mut last = None;
    for _ in 0..8 {
        let mut r = [0u8; 8];
        if getrandom::fill(&mut r).is_err() {
            // Ersatz ohne Zufallsquelle: Zeit in Nanosekunden (create_dir schützt trotzdem vor vorhandenen Ordnern)
            let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
            r = n.to_le_bytes();
        }
        let d = root.join(format!("{}-{}", std::process::id(), r.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        match std::fs::create_dir(&d) {
            Ok(()) => return Ok(d),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("download folder")))
}

/// Läuft der Prozess `pid` noch? Im Zweifel (z. B. kein Zugriff) ja – dann wird sein Ordner nicht angefasst.
fn pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    crate::platform::process::is_alive(pid)
}

/// Download-Ordner beendeter Instanzen entfernen. Ordner laufender Instanzen (auch anderer Datenordner) und alles, was nicht
/// wie `<pid>-<zufall>` heißt, bleiben unberührt.
fn cleanup_old_downloads(root: &Path) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let pid = name
            .split_once('-')
            .filter(|(_, rest)| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_hexdigit()))
            .and_then(|(p, _)| p.parse::<u32>().ok());
        let Some(pid) = pid else { continue };
        if e.file_type().is_ok_and(|t| t.is_dir()) && !pid_alive(pid) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Prüfsummen laden, Datei in einen neuen Ordner unter `root` laden (mit Fortschritt) und prüfen; bei Abweichung wird der Ordner
/// samt Datei gelöscht. ZIPs werden zusätzlich probehalber entpackt, damit ein kaputtes Archiv vor der Neustart-Frage auffällt.
/// (Tests; die App nimmt [`download_with_sums`].)
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn download(
    t: &dyn http::Transport,
    asset: &release::Asset,
    sums: &release::Asset,
    version: &Version,
    root: &Path,
    lang: Lang,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<(PathBuf, [u8; 32]), String> {
    download_with_sums(t, asset, sums, version, root, lang, cancel, progress).map(|(p, w, _)| (p, w))
}

/// Wie [`download`]; liefert zusätzlich den Text von `SHA256SUMS.txt` (G16: Sprachpaket und Komponenten nutzen ihn, statt die
/// Datei erneut zu laden).
#[allow(clippy::too_many_arguments)]
fn download_with_sums(
    t: &dyn http::Transport,
    asset: &release::Asset,
    sums: &release::Asset,
    version: &Version,
    root: &Path,
    lang: Lang,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<(PathBuf, [u8; 32], String), String> {
    use std::io::Write;
    let text = fetch_sums_text(t, sums, lang, cancel)?;
    let list = release::parse_sums(&text);
    let want = release::expected_hash(&list, &asset.name).ok_or_else(|| {
        format!("{} ({}: {})", lang.t("Die Prüfsummen-Datei enthält keine Prüfsumme für diese Datei", "The checksum file has no checksum for this file"), release::SUMS_NAME, asset.name)
    })?;
    if asset.name.contains(['/', '\\']) || asset.name.contains("..") {
        return Err(format!("{} ({})", lang.t("Ungültiger Dateiname im Release", "Invalid file name in the release"), asset.name));
    }
    let save_err = |e: &dyn std::fmt::Display, p: &Path| format!("{} ({}: {e})", lang.t("Download konnte nicht gespeichert werden", "Could not save the download"), p.display());
    let dir = fresh_download_dir(root).map_err(|e| save_err(&e, root))?;
    let path = dir.join(&asset.name);
    let res = (|| {
        // Platz vorher prüfen (die große Variante ist gut 1 GB): Datei plus Reserve
        pack::ensure_space(&dir, asset.size.saturating_add(64 << 20)).map_err(|e| format!("{}: {e}", lang.t("Zu wenig Speicherplatz für den Download", "Not enough disk space for the download")))?;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|e| save_err(&e, &path))?;
        let mut h = sha256::Sha256::new();
        let max = if release::is_full_name(&asset.name) { release::MAX_FULL } else { release::MAX_ASSET };
        http::fetch(t, &asset.url, "application/octet-stream", max, cancel, progress, &mut |b| {
            h.update(b);
            f.write_all(b).map_err(|e| save_err(&e, &path))
        })
        .map_err(|e| e.text(lang))?;
        f.sync_all().map_err(|e| save_err(&e, &path))?;
        drop(f);
        if h.finish() != want {
            return Err(lang.t("Prüfsumme stimmt nicht – der Download wurde verworfen.", "Checksum mismatch – the download was discarded.").to_string());
        }
        if asset.name.ends_with(".zip") && release::is_full_name(&asset.name) {
            // große Variante: nur die Programmdatei probehalber auspacken (das Archiv bleibt auf der Platte)
            let f = std::fs::File::open(&path).map_err(|e| save_err(&e, &path))?;
            check_exe(&program_files_from(&f, version, &dir.join("probe")).map_err(|e| zip_err(e, lang))?.0, lang)?;
        } else if asset.name.ends_with(".zip") {
            let z = std::fs::read(&path).map_err(|e| save_err(&e, &path))?;
            check_exe(&zip::extract(&z, &release::zip_exe_entry(version), release::MAX_ASSET as usize).map_err(|e| zip_err(e, lang))?, lang)?;
        }
        Ok(())
    })();
    match res {
        Ok(()) => Ok((path, want, text)),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(e)
        }
    }
}

/// `SHA256SUMS.txt` als Text laden.
fn fetch_sums_text(t: &dyn http::Transport, sums: &release::Asset, lang: Lang, cancel: &AtomicBool) -> Result<String, String> {
    let text = http::fetch_bytes(t, &sums.url, "application/octet-stream", release::MAX_SUMS, cancel)
        .map_err(|e| format!("{} ({}): {}", lang.t("Prüfsummen-Datei nicht geladen", "Could not load the checksum file"), release::SUMS_NAME, e.text(lang)))?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// Zeile im Dialog vor dem Download (#404, portabel mit installierter Komponente; sonst `None`). `SHA256SUMS.txt` kommt
/// erst mit dem Download (G16) – ob sich llama.cpp geändert hat, steht vorher nicht fest; darum neutral (Klicktest 3.5.0).
pub(super) fn llama_plan_note(flavor: Option<Flavor>, extras: release::Extras, lang: Lang) -> Option<&'static str> {
    (flavor == Some(Flavor::Portable) && !extras.llama).then(|| {
        lang.t(
            "llama.cpp: wird mit aktualisiert, falls es sich geändert hat (Inhalts-Hash aus SHA256SUMS.txt, geprüft nach dem Download); scheitert es, bleibt das bisherige",
            "llama.cpp: updated too if it changed (content checksum from SHA256SUMS.txt, checked after the download); if that fails, the current one stays",
        )
    })
}

/// Hinweis nach dem Download, wenn llama.cpp mitkommt: `fresh` = neu mitinstalliert (angehakt), sonst geändert und ersetzt.
pub(super) fn llama_ready_note(fresh: bool, lang: Lang) -> &'static str {
    if fresh {
        lang.t("llama.cpp wird mit installiert (aus demselben ZIP).", "llama.cpp is installed too (from the same ZIP).")
    } else {
        lang.t("llama.cpp hat sich geändert und wird mit ersetzt (aus demselben ZIP).", "llama.cpp changed and is replaced too (from the same ZIP).")
    }
}

/// Zeile in der Neustart-Frage: „installiert“ beim Neu-Mitinstallieren, „ersetzt“ beim Tausch (laufende Server enden).
pub(super) fn llama_restart_note(fresh: bool, lang: Lang) -> &'static str {
    if fresh {
        lang.t("llama.cpp wird mit installiert.", "llama.cpp is installed too.")
    } else {
        lang.t("llama.cpp wird mit ersetzt; laufende llama.cpp-Server enden dafür.", "llama.cpp is replaced too; running llama.cpp servers stop for that.")
    }
}

impl Updater {
    /// Kommt llama.cpp mit diesem Update (portabel aus dem ZIP bzw. angehakt im Setup)? `Some(fresh)`, sonst `None`.
    pub(super) fn llama_on_restart(&self) -> Option<bool> {
        let setup = self.setup_with.contains(&release::WITH_LLAMACPP);
        (self.prepared_llama.is_some() || setup).then_some(self.llama_fresh)
    }
}

/// llama.cpp im geladenen, geprüften portablen ZIP `name` (`path`, #404). Ohne `install` (nicht angehakt) nur, wenn neben `exe`
/// die Komponente installiert ist und ihr Inhalts-Hash (Kommentarzeile in `SHA256SUMS.txt`) von dem des installierten Stands
/// abweicht – nie ungefragt neu; fehlt dann der Hash, nur ein Hinweis. Mit `install` (angehakt) wird sie in jedem Fall installiert;
/// fehlt der Inhalts-Hash, ist das ein Fehler (kein halbes Update).
fn llama_in_zip(exe: &Path, name: &str, sums_text: &str, path: &Path, lang: Lang, install: bool) -> Result<PackDl, String> {
    let sums = release::parse_sums(sums_text);
    let content = release::parse_content_hash(sums_text, release::LLAMA_HASH_KEY);
    let no_hash = || lang.t("Die Prüfsummen-Datei nennt keinen Inhalts-Hash für llama.cpp.", "The checksum file has no content checksum for llama.cpp.").to_string();
    if install && !llama::installed(exe) {
        let (Some(zip), Some(content)) = (release::expected_hash(&sums, name), content) else { return Err(no_hash()) };
        return Ok(PackDl::Ready(path.to_path_buf(), pack::Want { zip, content }));
    }
    Ok(match llama::needed(exe, name, &sums, content) {
        pack::Need::NotInstalled => PackDl::Skipped,
        pack::Need::Current => PackDl::Current,
        pack::Need::NoChecksum => PackDl::Failed(no_hash()),
        pack::Need::Update(w) => PackDl::Ready(path.to_path_buf(), w),
    })
}

/// Sprachpaket aus der geladenen, geprüften großen Variante `name` (`path`, portabel) neu installieren (angehakt): Prüfsumme des
/// ZIPs und Inhalts-Hash des Pakets müssen in `SHA256SUMS.txt` stehen, sonst gibt es kein halbes Update.
fn pack_in_zip(sums_text: &str, name: &str, path: &Path, lang: Lang) -> Result<PackDl, String> {
    let zip = release::expected_hash(&release::parse_sums(sums_text), name);
    let content = release::parse_pack_hash(sums_text);
    let (Some(zip), Some(content)) = (zip, content) else {
        return Err(lang.t("Die Prüfsummen-Datei nennt keinen Inhalts-Hash für das Sprachpaket – das Update wurde nicht installiert.", "The checksum file has no content checksum for the language pack – the update was not installed.").into());
    };
    Ok(PackDl::Ready(path.to_path_buf(), pack::Want { zip, content }))
}

/// Sprachpaket (#368) nach der Programmdatei in denselben Ordner `dir` laden – nur wenn neben `exe` ein Paket liegt und
/// sein SHA-256 von dem in `SHA256SUMS.txt` abweicht. Gleiche Prüfungen wie [`download`] (Prüfsummen-Datei, genauer
/// Name, eigene Größengrenze, SHA-256; bei Abweichung gelöscht). Fehler werden zu [`PackDl::Failed`]. (Tests; die App reicht
/// den schon geladenen Text an [`download_pack_with`].)
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn download_pack(
    t: &dyn http::Transport,
    exe: &Path,
    asset: &release::Asset,
    sums: &release::Asset,
    version: &Version,
    dir: &Path,
    lang: Lang,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> PackDl {
    match fetch_sums_text(t, sums, lang, cancel) {
        Ok(text) => download_pack_with(t, exe, asset, &text, version, dir, lang, cancel, progress),
        Err(e) => PackDl::Failed(e),
    }
}

/// Wie [`download_pack`], mit dem Text von `SHA256SUMS.txt` aus dem Download der Programmdatei (G16).
#[allow(clippy::too_many_arguments)]
fn download_pack_with(
    t: &dyn http::Transport,
    exe: &Path,
    asset: &release::Asset,
    sums_text: &str,
    version: &Version,
    dir: &Path,
    lang: Lang,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> PackDl {
    if asset.name != pack::langpack_zip_name(version) || asset.name.contains(['/', '\\']) || asset.name.contains("..") {
        return PackDl::Failed(format!("{} ({})", lang.t("Ungültiger Dateiname im Release", "Invalid file name in the release"), asset.name));
    }
    if asset.size > pack::MAX_PACK_ZIP {
        return PackDl::Failed(lang.t("Das Sprachpaket ist größer als erlaubt.", "The language pack is larger than allowed.").into());
    }
    let (list, content) = (release::parse_sums(sums_text), release::parse_pack_hash(sums_text));
    let want = match pack::needed(exe, &asset.name, &list, content) {
        pack::Need::NotInstalled => return PackDl::Skipped,
        pack::Need::Current => return PackDl::Current,
        pack::Need::NoChecksum => {
            return PackDl::Failed(format!("{} ({}: {})", lang.t("Die Prüfsummen-Datei enthält keine Prüfsumme für diese Datei", "The checksum file has no checksum for this file"), release::SUMS_NAME, asset.name));
        }
        pack::Need::Update(w) => w,
    };
    let path = dir.join(&asset.name);
    if let Err(e) = pack::ensure_space(dir, asset.size.saturating_add(64 << 20)) {
        return PackDl::Failed(format!("{}: {e}", lang.t("Zu wenig Speicherplatz für den Download", "Not enough disk space for the download")));
    }
    match fetch_to_file(t, &asset.url, pack::MAX_PACK_ZIP, &path, &want.zip, lang, cancel, progress) {
        Ok(()) => PackDl::Ready(path, want),
        Err(e) => PackDl::Failed(e),
    }
}

/// `url` nach `path` laden (neue Datei, höchstens `max` Bytes) und gegen `want` prüfen; bei einem Fehler wird die Datei gelöscht.
#[allow(clippy::too_many_arguments)]
fn fetch_to_file(t: &dyn http::Transport, url: &str, max: u64, path: &Path, want: &[u8; 32], lang: Lang, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<(), String> {
    use std::io::Write;
    let save_err = |e: &dyn std::fmt::Display| format!("{} ({}: {e})", lang.t("Download konnte nicht gespeichert werden", "Could not save the download"), path.display());
    let res = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| save_err(&e))?;
        let mut h = sha256::Sha256::new();
        http::fetch(t, url, "application/octet-stream", max, cancel, progress, &mut |b| {
            h.update(b);
            f.write_all(b).map_err(|e| save_err(&e))
        })
        .map_err(|e| e.text(lang))?;
        f.sync_all().map_err(|e| save_err(&e))?;
        if h.finish() != *want {
            return Err(lang.t("Prüfsumme stimmt nicht – der Download wurde verworfen.", "Checksum mismatch – the download was discarded.").to_string());
        }
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(path);
    }
    res
}

/// Sprachpaket nach dem Programm installieren (#368). `None` = ersetzt; sonst die Meldung (das alte Paket bleibt). `lock` = der
/// schon geprüfte, gesperrte Handle derselben Datei (H23: das Full-ZIP nicht erneut hashen).
fn install_pack(exe: &Path, file: &Path, want: &pack::Want, v: &Version, lang: Lang, lock: Option<&std::fs::File>) -> Option<String> {
    let res = match lock.map(std::fs::File::try_clone) {
        Some(Ok(f)) => pack::install_from(exe, f, &want.content, v),
        _ => pack::install(exe, file, want, v),
    };
    match res {
        Ok(_) => None,
        Err(e) => Some(format!(
            "{} ({e})",
            lang.t(
                "Paneldeck ist aktualisiert, das Sprachpaket aber nicht – das bisherige bleibt. Es lässt sich mit dem nächsten Update oder von Hand ersetzen",
                "Paneldeck is updated, but the language pack is not – the current one stays. It can be replaced with the next update or by hand"
            )
        )),
    }
}

/// llama.cpp nach dem Programm auffrischen (#404, portabel). `None` = ersetzt; sonst die Meldung (der bisherige Stand bleibt).
/// `lock` wie bei [`install_pack`].
fn install_llama(exe: &Path, file: &Path, want: &pack::Want, v: &Version, lang: Lang, lock: Option<&std::fs::File>) -> Option<String> {
    let res = match lock.map(std::fs::File::try_clone) {
        Some(Ok(f)) => llama::install_guarded_from(exe, f, &want.content, v),
        _ => llama::install_guarded(exe, file, want, v),
    };
    match res {
        Ok(_) => None,
        Err(e) => Some(format!(
            "{} ({e})",
            lang.t(
                "Paneldeck ist aktualisiert, llama.cpp aber nicht – das bisherige bleibt. Es wird mit dem nächsten Update erneut versucht",
                "Paneldeck is updated, but llama.cpp is not – the current one stays. The next update tries again"
            )
        )),
    }
}

/// Mitgelieferte Dateien neben `paneldeck.exe` aus dem geprüften ZIP ersetzen: die ConPTY nur als Paar und gemeinsam
/// (`install::swap_files`, alles oder nichts), `paneldeck-ls` (seit 3.5.0 im ZIP) getrennt davon und nur, wenn das ZIP ihn
/// enthält. Läuft vor dem Tausch der .exe und nur nach bestem Bemühen: fehlt eine Datei, ist sie unbrauchbar oder klappt der
/// Tausch nicht, bleiben die bisherigen (bzw. Paneldeck nutzt die ConPTY von Windows). Eine neue ConPTY neben der alten .exe
/// ist unbedenklich, falls danach der Tausch der .exe scheitert.
fn swap_companions(exe: &Path, zip_data: &[u8], v: &Version) {
    let found = install::COMPANIONS
        .iter()
        .chain([&install::LS_COMPANION, &install::PDFIUM_COMPANION])
        .filter_map(|name| zip::extract(zip_data, &release::zip_entry(v, name), release::MAX_ASSET as usize).ok().map(|b| (name.to_string(), b)))
        .collect();
    swap_companion_files(exe, found);
}

/// Wie [`swap_companions`], mit schon gelesenen Dateien (Name, Inhalt): `paneldeck-ls` für sich, die ConPTY nur vollständig;
/// nur echte Programmdateien.
fn swap_companion_files(exe: &Path, files: Vec<(String, Vec<u8>)>) {
    let Some(dir) = exe.parent() else { return };
    let usable = |b: &[u8]| b.len() >= 1024 && b.starts_with(b"MZ");
    // PDF-Engine (#523): für sich, nur wenn das ZIP sie enthält.
    let (pdfium, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|(n, _)| n == install::PDFIUM_COMPANION);
    if let Some((_, bytes)) = pdfium.into_iter().next()
        && usable(&bytes)
    {
        let _ = install::swap_files(&[(dir.join(install::PDFIUM_COMPANION), bytes)]);
    }
    let (ls, conpty): (Vec<_>, Vec<_>) = files.into_iter().partition(|(n, _)| n == install::LS_COMPANION);
    if let Some((_, bytes)) = ls.into_iter().next()
        && usable(&bytes)
    {
        let _ = install::swap_files(&[(dir.join(install::LS_COMPANION), bytes)]);
    }
    if conpty.len() != install::COMPANIONS.len() || conpty.iter().any(|(_, b)| !usable(b)) {
        return;
    }
    let items: Vec<(PathBuf, Vec<u8>)> = conpty.into_iter().map(|(n, b)| (dir.join(n), b)).collect();
    let _ = install::swap_files(&items);
}

/// `paneldeck.exe` und die mitgelieferten Dateien (ConPTY, `paneldeck-ls`) aus einem großen ZIP (Full-ZIP) lesen, ohne das
/// Archiv in den Speicher zu laden: nur diese Einträge werden nach `tmp` ausgepackt (alle anderen geprüft, aber übergangen),
/// gelesen und `tmp` wieder gelöscht.
fn program_files_from(f: &std::fs::File, v: &Version, tmp: &Path) -> Result<(Vec<u8>, Vec<(String, Vec<u8>)>), String> {
    let src = zip::FileSource::new(f.try_clone().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(tmp);
    let wanted = |rel: &str| rel == "paneldeck.exe" || rel == install::LS_COMPANION || rel == install::PDFIUM_COMPANION || install::COMPANIONS.contains(&rel);
    let res = zip::extract_tree_filtered(&src, &format!("paneldeck-{v}/"), tmp, release::MAX_ASSET, pack::MAX_ENTRIES, &|rel| !wanted(rel)).and_then(|_| {
        let exe = std::fs::read(tmp.join("paneldeck.exe")).map_err(|_| format!("zip: paneldeck-{v}/paneldeck.exe not found"))?;
        let comps = install::COMPANIONS.iter().chain([&install::LS_COMPANION, &install::PDFIUM_COMPANION]).filter_map(|n| std::fs::read(tmp.join(n)).ok().map(|b| (n.to_string(), b))).collect();
        Ok((exe, comps))
    });
    let _ = std::fs::remove_dir_all(tmp);
    res
}

fn zip_err(e: String, lang: Lang) -> String {
    format!("{} ({e})", lang.t("Das ZIP ist beschädigt oder unvollständig", "The ZIP is damaged or incomplete"))
}

fn check_exe(b: &[u8], lang: Lang) -> Result<(), String> {
    if b.len() < 1024 || &b[..2] != b"MZ" {
        return Err(lang.t("Das ZIP enthält keine gültige paneldeck.exe.", "The ZIP does not contain a valid paneldeck.exe.").into());
    }
    Ok(())
}

/// Höchstens so viel wird aus dem macOS-ZIP entpackt (Universal-Binary + Ressourcen). Seit 3.11.0 512 MB: Mit PDFium
/// (zwei Bibliotheken) und den neuen Ansichten passt das Bündel nicht mehr in die 256 MB von 3.10 – Macs mit 3.10
/// lehnen das Update deshalb ab und brauchen einmal einen Download von Hand.
pub(super) const MAX_MAC_APP: usize = 512 << 20;

/// Wie lange auf das Setup gewartet wird (danach läuft es weiter, Paneldeck wartet nur nicht mehr; die Sperre für llama.cpp
/// hält trotzdem bis zu seinem Ende, G13). Der Full-Installer schreibt gut 1 GB Sprachpaket (HDD, Virenscanner): länger.
const SETUP_WAIT: Duration = Duration::from_secs(300);
const SETUP_WAIT_FULL: Duration = Duration::from_secs(900);

/// Meldung, wenn das Update installiert werden soll, während „llama.cpp installieren“ läuft (G12).
fn llama_job_busy(lang: Lang) -> &'static str {
    lang.t("llama.cpp wird gerade installiert – das Update bitte danach installieren.", "llama.cpp is being installed – please install the update afterwards.")
}

/// Sicherungen vor dem Installieren.
#[derive(Default)]
pub(super) struct PreBackup {
    /// (Datenbank, Sicherungsordner): Datenbank-Sicherung vor einer Hauptversion (wie bisher).
    pub db: Option<(PathBuf, PathBuf)>,
    /// #472: Komplett-Sicherung vor JEDEM Selbst-Update (Ablage des Datenordners, behaltene tägliche fürs Aufräumen).
    pub full: Option<(crate::full_backup::Store, usize)>,
}

/// Meldung zu einem Fehlercode des Setups. Code 2 = der Installer konnte die Daten vor dem Update nicht sichern und hat
/// nichts geändert (`installer/backup-data.nsh`); `root` = wo die Sicherungen liegen.
pub(super) fn setup_exit_text(code: i32, lang: Lang, root: Option<&Path>) -> String {
    if code == 2 {
        let place = root.map(|r| r.display().to_string()).unwrap_or_else(|| "%LOCALAPPDATA%\\Paneldeck-Backups".into());
        return match lang {
            Lang::De => format!(
                "Das Setup konnte deine Daten (paneldeck-data) vor dem Update nicht sichern (Datenträger voll oder kein Zugriff?) und hat nichts geändert – Paneldeck bleibt auf der bisherigen Version. Platz schaffen und erneut aktualisieren. Sicherungen liegen in {place}."
            ),
            Lang::En => format!(
                "The setup could not back up your data (paneldeck-data) before the update (disk full or no access?) and changed nothing – Paneldeck stays on the current version. Free some space and update again. Backups are kept in {place}."
            ),
        };
    }
    format!("{} ({} {code})", lang.t("Installation fehlgeschlagen", "Installation failed"), lang.t("Setup endete mit Code", "setup exit code"))
}

/// `/BACKUPDONE` (#472) nur beim Installer und nur für `paneldeck-data` neben der .exe – den Ordner, den der Installer sonst
/// selbst sichern würde. Für jeden anderen Datenordner (z. B. `--data-dir`) sichert der Installer wie bisher.
pub(super) fn backup_done_for(flavor: Option<Flavor>, data_dir: &Path, exe: &Path, backup: &Path) -> Option<PathBuf> {
    (flavor == Some(Flavor::Installed) && crate::full_backup::installer_backs_up(data_dir, exe.parent())).then(|| backup.to_path_buf())
}

/// Fehlschlag der Installation – und was danach gilt.
#[derive(Debug, PartialEq)]
pub(super) enum InstallFail {
    /// Die geprüfte Datei bleibt liegen: erneut versuchen geht ohne neuen Download (Sicherung, Setup-Code, Tausch).
    Retry(String),
    /// Die Datei fehlt, wurde verändert oder ist unbrauchbar: verworfen, ein neuer Download ist nötig.
    Discard(String),
    /// Das Setup läuft nach der Wartezeit noch: nicht abgebrochen, nur gemeldet.
    StillRunning(String),
}

/// Installieren: die heruntergeladene Datei gesperrt öffnen (nur Lesen bleibt anderen erlaubt) und erneut gegen die Prüfsumme
/// vergleichen, bei einer Hauptversion vorher die Datenbank sichern (scheitert das, wird nicht aktualisiert), dann Setup still
/// ausführen (die Sperre hält, bis es endet) bzw. die Programmdatei tauschen. Liefert beim portablen Full-ZIP den geprüften,
/// weiter gesperrten Handle (H23: Sprachpaket und llama.cpp packen daraus aus, ohne die Datei erneut zu hashen).
#[allow(clippy::too_many_arguments)]
fn install(exe: &Path, flavor: Option<Flavor>, file: &Path, want: &[u8; 32], offer: &Offer, backup: PreBackup, lang: Lang, setup_with: &[&str]) -> Result<Option<std::fs::File>, InstallFail> {
    use InstallFail::*;
    let missing = |e: &dyn std::fmt::Display| Discard(format!("{} ({}: {e})", lang.t("Die heruntergeladene Datei fehlt – bitte erneut aktualisieren", "The downloaded file is missing – please update again"), file.display()));
    let changed = || Discard(lang.t("Die heruntergeladene Datei wurde verändert – bitte erneut aktualisieren.", "The downloaded file was changed – please update again.").into());
    // Große Variante (gut 1 GB): in Stücken prüfen und nie ganz in den Speicher lesen; die Sperre hält genauso.
    let big = file.file_name().is_some_and(|n| release::is_full_name(&n.to_string_lossy()));
    let (data, lock) = if big {
        match pack::open_verified(file, want) {
            Ok(f) => (Vec::new(), f),
            Err(e) if e.contains("checksum") => {
                let _ = std::fs::remove_file(file);
                return Err(changed());
            }
            Err(e) => return Err(missing(&e)),
        }
    } else {
        let (data, lock) = install::read_locked(file).map_err(|e| missing(&e))?;
        if sha256::digest(&data) != *want {
            drop(lock);
            let _ = std::fs::remove_file(file);
            return Err(changed());
        }
        (data, lock)
    };
    // #472: vor jedem Selbst-Update (alle Arten) eine Komplett-Sicherung `-pre-<neue Version>`; scheitert sie, wird nicht
    // aktualisiert. Beim Installer: `/BACKUPDONE` nur für den Datenordner, den er selbst sichern würde (neben der .exe).
    let backup_done = match (&backup.full, flavor) {
        (Some((store, keep)), Some(_)) => {
            let b = store
                .create_and_rotate(crate::full_backup::Kind::PreUpdate(offer.version.to_string()), *keep)
                .map_err(|e| Retry(format!("{} ({e})", lang.t("Komplett-Sicherung fehlgeschlagen – Update abgebrochen, nichts geändert", "Full backup failed – update cancelled, nothing changed"))))?;
            backup_done_for(flavor, &store.data_dir, exe, &b.path)
        }
        _ => None,
    };
    if offer.major {
        if let Some((db, dir)) = backup.db {
            crate::backup::create(&db, &dir, crate::backup::Kind::Manual).map_err(|e| Retry(format!("{} ({e})", lang.t("Sicherung fehlgeschlagen – Update abgebrochen", "Backup failed – update cancelled"))))?;
        }
    }
    let res = match flavor {
        Some(Flavor::Installed) => {
            let fail = lang.t("Installation fehlgeschlagen", "Installation failed");
            let dir = exe.parent().ok_or_else(|| Retry(format!("{fail} ({})", lang.t("Programmordner nicht gefunden", "program folder not found"))))?;
            // W3/G13: das stille Setup ersetzt `llamacpp\cpu|vulkan` – laufende verwaltete Server der Komponente vorher beenden
            // (synchron) und keine neuen starten, bis das Setup wirklich endet (auch wenn Paneldeck nach der Wartezeit nicht
            // mehr wartet); ebenso lange bleibt der Knopf „llama.cpp installieren“ gesperrt.
            let keep: Box<dyn std::any::Any + Send> = Box::new((llama::Hold::stop_bundled(), llama::UpdateBusy::new()));
            let wait = if big { SETUP_WAIT_FULL } else { SETUP_WAIT };
            match install::run_setup(file, dir, wait, setup_with, backup_done.as_deref(), keep) {
                Ok(()) => Ok(None),
                Err(install::SetupError::StillRunning) => Err(StillRunning(match lang {
                    Lang::De => format!("Das Setup läuft nach {} Minuten noch. Paneldeck wartet nicht länger – bitte später unter Einstellungen → Info → Updates prüfen, ob die neue Version installiert ist, und Paneldeck dann selbst neu starten.", wait.as_secs() / 60),
                    Lang::En => format!("The setup is still running after {} minutes. Paneldeck stops waiting – please check later under Settings → About → Updates whether the new version is installed, then restart Paneldeck yourself.", wait.as_secs() / 60),
                })),
                Err(install::SetupError::Exit(c)) => Err(Retry(setup_exit_text(c, lang, crate::full_backup::default_root().as_deref()))),
                Err(install::SetupError::Start(e) | install::SetupError::Wait(e)) => Err(Retry(format!("{fail} ({e})"))),
            }
        }
        Some(Flavor::Portable) => {
            let bytes = if big {
                let (bytes, comps) = program_files_from(&lock, &offer.version, &file.with_extension("unpacked")).map_err(|e| Discard(zip_err(e, lang)))?;
                check_exe(&bytes, lang).map_err(Discard)?;
                swap_companion_files(exe, comps);
                bytes
            } else {
                let bytes = zip::extract(&data, &release::zip_exe_entry(&offer.version), release::MAX_ASSET as usize).map_err(|e| Discard(zip_err(e, lang)))?;
                check_exe(&bytes, lang).map_err(Discard)?;
                swap_companions(exe, &data, &offer.version);
                bytes
            };
            install::swap_exe(exe, &bytes).map_err(|e| Retry(format!("{} ({e})", lang.t("paneldeck.exe konnte nicht ersetzt werden", "Could not replace paneldeck.exe")))).map(|()| None)
        }
        Some(Flavor::AppImage) => {
            if !install::is_appimage(&data) {
                return Err(Discard(lang.t("Die heruntergeladene Datei ist keine AppImage.", "The downloaded file is not an AppImage.").into()));
            }
            install::swap_appimage(exe, &data).map_err(|e| Retry(format!("{} ({e})", lang.t("Die AppImage konnte nicht ersetzt werden", "Could not replace the AppImage")))).map(|()| None)
        }
        Some(Flavor::MacApp) => {
            let bundle = install::mac_bundle(exe).ok_or_else(|| Retry(lang.t("Paneldeck.app nicht gefunden", "Paneldeck.app not found").into()))?;
            let entries = zip::extract_tree(&data, release::MAC_APP_PREFIX, MAX_MAC_APP).map_err(|e| Discard(zip_err(e, lang)))?;
            install::swap_bundle(&bundle, &entries).map_err(|e| Retry(format!("{} ({e})", lang.t("Paneldeck.app konnte nicht ersetzt werden", "Could not replace Paneldeck.app")))).map(|()| None)
        }
        None => Err(Discard(lang.t("Automatische Updates gibt es nur unter Windows, für die Linux-AppImage und die macOS-App.", "Automatic updates are only available on Windows, for the Linux AppImage and for the macOS app.").into())),
    };
    // Sperre erst hier lösen: das Setup ist beendet (oder läuft nach der Wartezeit allein weiter). Portables Full-ZIP: der
    // Handle bleibt für Sprachpaket und llama.cpp offen (H23).
    match res {
        Ok(_) if big && flavor == Some(Flavor::Portable) => Ok(Some(lock)),
        r => {
            drop(lock);
            r
        }
    }
}

#[cfg(test)]
mod tests {
    use super::http::fake::{Canned, Fake};
    use super::*;

    #[test]
    fn schedule() {
        let now = 1_800_000_000;
        // Aus oder per --no-update-check unterdrückt: nie
        assert!(!auto_due(false, true, 0, 0, now));
        assert!(!auto_due(true, false, 0, 0, now));
        // Noch nie geprüft: sofort
        assert!(auto_due(true, true, 0, 0, now));
        // Höchstens einmal am Tag
        assert!(!auto_due(true, true, now - DAY_SECS + 60, 0, now));
        assert!(auto_due(true, true, now - DAY_SECS, 0, now));
        // Uhr zurückgestellt: nicht dauerhaft blockiert
        assert!(auto_due(true, true, now + 3600, 0, now));
        // Nach einem Fehler eine Stunde Pause
        assert!(!auto_due(true, true, 0, now + 10, now));
        assert!(auto_due(true, true, 0, now, now));
    }

    #[test]
    fn skip_logic() {
        assert!(show_after_check(false, false));
        assert!(!show_after_check(false, true), "automatisch: übersprungene Version nicht anzeigen");
        assert!(show_after_check(true, true), "manuell: trotzdem anzeigen");
    }

    fn feed(tag: &str, sums: bool) -> String {
        super::release::tests::fixture(tag, sums)
    }

    #[test]
    fn check_against_fake_api() {
        let t = Fake::default().with(release::LATEST_URL, Canned::ok(feed("v9.1.0", true)));
        let cancel = AtomicBool::new(false);
        let out = check_with(&t, &Version::new(9, 0, 0), Some(Flavor::Portable), "", Lang::En, &cancel).unwrap();
        let Outcome::Newer { offer, skipped: false } = out else { panic!() };
        assert_eq!(offer.version, Version::new(9, 1, 0));
        assert!(check_with(&t, &Version::new(9, 1, 0), Some(Flavor::Portable), "", Lang::En, &cancel).unwrap() == Outcome::UpToDate);
        let t = Fake::default().with(release::LATEST_URL, Canned::status(403));
        assert!(check_with(&t, &Version::new(9, 0, 0), None, "", Lang::En, &cancel).unwrap_err().contains("403"));
        let t = Fake::default().with(release::LATEST_URL, Canned::ok(b"<html>".to_vec()));
        assert!(check_with(&t, &Version::new(9, 0, 0), None, "", Lang::De, &cancel).unwrap_err().contains("GitHub"));
    }

    fn tmp(tag: &str) -> PathBuf {
        static C: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!("paneldeck-test-upddl-{tag}-{}-{}", std::process::id(), C.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn fake_exe() -> Vec<u8> {
        b"MZ".iter().copied().chain((0..4000u32).map(|i| (i * 7 % 256) as u8)).collect()
    }

    /// Fake-Release 9.1.0 mit ZIP und Prüfsummen; `corrupt` = ZIP nach dem Erzeugen der Prüfsummen verändern.
    fn fake_release(corrupt: bool) -> (Fake, release::Release) {
        let v = Version::new(9, 1, 0);
        let zip = zip::tests::make_zip(&[("paneldeck-9.1.0/paneldeck.exe", &fake_exe(), true), ("paneldeck-9.1.0/LICENSE", b"MIT", false)]);
        let sums = format!("{}  paneldeck-9.1.0-windows-x64.zip\n{}  Paneldeck-Setup-9.1.0.exe\n", sha256::hex(&sha256::digest(&zip)), "0".repeat(64));
        let mut served = zip.clone();
        if corrupt {
            let n = served.len() / 2;
            served[n] ^= 1;
        }
        let rel = release::parse_latest(feed("v9.1.0", true).as_bytes()).unwrap();
        let cdn = "https://release-assets.githubusercontent.com/x/zip?sig=1";
        let t = Fake::default()
            .with(&rel.asset(release::SUMS_NAME).unwrap().url, Canned::ok(sums.into_bytes()))
            .with(&rel.asset(&release::zip_name(&v)).unwrap().url, Canned::redirect(cdn))
            .with(cdn, Canned::ok(served));
        (t, rel)
    }

    #[test]
    fn download_verifies_and_swaps_portable() {
        let (t, rel) = fake_release(false);
        let d = tmp("ok");
        let v = Version::new(9, 1, 0);
        let asset = rel.asset(&release::zip_name(&v)).unwrap().clone();
        let sums = rel.asset(release::SUMS_NAME).unwrap().clone();
        let mut last = 0;
        let (p, want) = download(&t, &asset, &sums, &v, &d.join("dl"), Lang::En, &AtomicBool::new(false), &mut |n, _| last = n).unwrap();
        assert!(p.is_file());
        assert!(last > 0);
        // Portabel installieren: exe getauscht, alte als .old
        let exe = d.join("paneldeck.exe");
        std::fs::write(&exe, b"MZ old").unwrap();
        let offer = Offer { version: v.clone(), plan: Plan::Install { asset, sums }, major: false, pack: None, full: None, extras: release::Extras::default() };
        install(&exe, Some(Flavor::Portable), &p, &want, &offer, PreBackup::default(), Lang::En, &[]).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), fake_exe());
        assert_eq!(std::fs::read(d.join("paneldeck.exe.old")).unwrap(), b"MZ old");
        // Dieses ZIP enthält keine ConPTY: nichts angelegt.
        assert!(!d.join("conpty.dll").exists() && !d.join("OpenConsole.exe").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn portable_update_swaps_companions() {
        let d = tmp("companions");
        let v = Version::new(9, 1, 0);
        let dll: Vec<u8> = b"MZ dll".iter().copied().chain(std::iter::repeat_n(1u8, 2000)).collect();
        let host: Vec<u8> = b"MZ host".iter().copied().chain(std::iter::repeat_n(2u8, 2000)).collect();
        let zip = zip::tests::make_zip(&[
            ("paneldeck-9.1.0/paneldeck.exe", &fake_exe(), true),
            ("paneldeck-9.1.0/conpty.dll", &dll, true),
            ("paneldeck-9.1.0/OpenConsole.exe", &host, false),
            ("paneldeck-9.1.0/LICENSE", b"MIT", false),
        ]);
        let exe = d.join("paneldeck.exe");
        std::fs::write(&exe, b"MZ old").unwrap();
        // Vorhandene ConPTY wird getauscht (alte als .old), fehlende OpenConsole.exe neu angelegt.
        std::fs::write(d.join("conpty.dll"), b"MZ old dll").unwrap();
        swap_companions(&exe, &zip, &v);
        assert_eq!(std::fs::read(d.join("conpty.dll")).unwrap(), dll);
        assert_eq!(std::fs::read(d.join("conpty.dll.old")).unwrap(), b"MZ old dll");
        assert_eq!(std::fs::read(d.join("OpenConsole.exe")).unwrap(), host);
        // Ungültiger Inhalt (kein MZ / zu klein) wird nicht übernommen, und nur als Paar: auch die gültige zweite Datei nicht.
        let host2: Vec<u8> = b"MZ host2".iter().copied().chain(std::iter::repeat_n(3u8, 2000)).collect();
        let bad = zip::tests::make_zip(&[("paneldeck-9.1.0/conpty.dll", b"nope", false), ("paneldeck-9.1.0/OpenConsole.exe", &host2, false)]);
        swap_companions(&exe, &bad, &v);
        assert_eq!(std::fs::read(d.join("conpty.dll")).unwrap(), dll);
        assert_eq!(std::fs::read(d.join("OpenConsole.exe")).unwrap(), host);
        // Nur eine der beiden Dateien im ZIP: nichts getauscht.
        let half = zip::tests::make_zip(&[("paneldeck-9.1.0/OpenConsole.exe", &host2, false)]);
        swap_companions(&exe, &half, &v);
        assert_eq!(std::fs::read(d.join("OpenConsole.exe")).unwrap(), host);
        // paneldeck-ls (seit 3.5.0 im ZIP) für sich: auch ohne vollständige ConPTY, nur als echte Programmdatei.
        let ls_entry = format!("paneldeck-9.1.0/{}", install::LS_COMPANION);
        let ls: Vec<u8> = b"MZ ls".iter().copied().chain(std::iter::repeat_n(4u8, 2000)).collect();
        std::fs::write(d.join(install::LS_COMPANION), b"MZ old ls").unwrap();
        swap_companions(&exe, &zip::tests::make_zip(&[(ls_entry.as_str(), &ls, true), ("paneldeck-9.1.0/OpenConsole.exe", &host2, false)]), &v);
        assert_eq!(std::fs::read(d.join(install::LS_COMPANION)).unwrap(), ls);
        assert_eq!(std::fs::read(d.join("OpenConsole.exe")).unwrap(), host, "ConPTY weiter nur als Paar");
        swap_companions(&exe, &zip::tests::make_zip(&[(ls_entry.as_str(), b"nope", false)]), &v);
        assert_eq!(std::fs::read(d.join(install::LS_COMPANION)).unwrap(), ls);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn install_rechecks_downloaded_file() {
        let (t, rel) = fake_release(false);
        let d = tmp("recheck");
        let v = Version::new(9, 1, 0);
        let asset = rel.asset(&release::zip_name(&v)).unwrap().clone();
        let sums = rel.asset(release::SUMS_NAME).unwrap().clone();
        let (p, want) = download(&t, &asset, &sums, &v, &d.join("dl"), Lang::En, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        // Zwischen Download und Neustart verändert → nichts wird angefasst, Datei verworfen
        let mut b = std::fs::read(&p).unwrap();
        b[10] ^= 1;
        std::fs::write(&p, b).unwrap();
        let exe = d.join("paneldeck.exe");
        std::fs::write(&exe, b"MZ old").unwrap();
        let offer = Offer { version: v, plan: Plan::Install { asset, sums }, major: false, pack: None, full: None, extras: release::Extras::default() };
        let e = install(&exe, Some(Flavor::Portable), &p, &want, &offer, PreBackup::default(), Lang::En, &[]).unwrap_err();
        assert!(matches!(&e, InstallFail::Discard(t) if t.contains("was changed")), "{e:?}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ old");
        assert!(!p.exists());
        // Datei fehlt ganz: ebenfalls verwerfen (neuer Download nötig)
        let e = install(&exe, Some(Flavor::Portable), &p, &want, &offer, PreBackup::default(), Lang::En, &[]).unwrap_err();
        assert!(matches!(&e, InstallFail::Discard(t) if t.contains("missing")), "{e:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn download_mismatch_discards_file() {
        let (t, rel) = fake_release(true);
        let d = tmp("bad");
        let v = Version::new(9, 1, 0);
        let asset = rel.asset(&release::zip_name(&v)).unwrap().clone();
        let sums = rel.asset(release::SUMS_NAME).unwrap().clone();
        let e = download(&t, &asset, &sums, &v, &d, Lang::En, &AtomicBool::new(false), &mut |_, _| {}).unwrap_err();
        assert!(e.contains("Checksum mismatch"), "{e}");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0, "verworfene Datei samt Ordner ist gelöscht");
        // Prüfsumme fehlt für die Datei
        let setup = rel.asset(&release::setup_name(&v)).unwrap().clone();
        let t2 = Fake::default().with(&sums.url, Canned::ok(b"".to_vec()));
        let e = download(&t2, &setup, &sums, &v, &d, Lang::En, &AtomicBool::new(false), &mut |_, _| {}).unwrap_err();
        assert!(e.contains("no checksum for this file"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn download_folders_are_fresh_and_cleaned_per_process() {
        let root = tmp("dirs");
        let a = fresh_download_dir(&root).unwrap();
        let b = fresh_download_dir(&root).unwrap();
        assert_ne!(a, b, "jeder Download bekommt einen neuen Ordner");
        let name = a.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with(&format!("{}-", std::process::id())), "{name}");
        // Ordner eines beendeten Prozesses wird entfernt, eigene und fremde (laufende) bleiben, ebenso Unbekanntes
        let mut child = std::process::Command::new(if cfg!(windows) { "cmd" } else { "true" }).args(if cfg!(windows) { &["/c", "exit"][..] } else { &[][..] }).spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        drop(child);
        let dead_dir = root.join(format!("{dead}-00ff"));
        std::fs::create_dir(&dead_dir).unwrap();
        std::fs::write(dead_dir.join("x.zip"), b"x").unwrap();
        let other = root.join("notes-folder");
        std::fs::create_dir(&other).unwrap();
        let mut running = if cfg!(windows) {
            std::process::Command::new("cmd").args(["/c", "ping", "-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap()
        } else {
            std::process::Command::new("sleep").arg("30").spawn().unwrap()
        };
        let parent_pid = root.join(format!("{}-abcd", running.id()));
        std::fs::create_dir(&parent_pid).unwrap();
        cleanup_old_downloads(&root);
        assert!(!dead_dir.exists(), "beendeter Prozess: aufgeräumt");
        assert!(a.exists() && b.exists(), "eigene Ordner bleiben");
        assert!(other.exists(), "fremd benannter Ordner bleibt");
        assert!(parent_pid.exists(), "Ordner einer laufenden Instanz bleibt");
        let _ = running.kill();
        let _ = running.wait();
        // Vorhandene Datei wird nie überschrieben (create_new)
        let (t, rel) = fake_release(false);
        let v = Version::new(9, 1, 0);
        let asset = rel.asset(&release::zip_name(&v)).unwrap().clone();
        let sums = rel.asset(release::SUMS_NAME).unwrap().clone();
        let (p, _) = download(&t, &asset, &sums, &v, &root, Lang::En, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        assert!(p.starts_with(&root) && p.parent() != Some(a.as_path()) && p.parent() != Some(b.as_path()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn major_backup_failure_blocks_install() {
        let d = tmp("major");
        let exe = d.join("paneldeck.exe");
        std::fs::write(&exe, b"MZ old").unwrap();
        let v = Version::new(10, 0, 0);
        let a = release::Asset { name: "x".into(), url: String::new(), size: 0 };
        let offer = Offer { version: v, plan: Plan::Install { asset: a.clone(), sums: a }, major: true, pack: None, full: None, extras: release::Extras::default() };
        // Eine (unbrauchbare) heruntergeladene Datei mit passender Prüfsumme
        let file = d.join("none.zip");
        std::fs::write(&file, b"not a zip").unwrap();
        let want = sha256::digest(b"not a zip");
        // Datenbank fehlt → Sicherung scheitert → nichts wird angefasst
        let e = install(&exe, Some(Flavor::Portable), &file, &want, &offer, PreBackup { db: Some((d.join("missing.db"), d.join("backups"))), full: None }, Lang::En, &[]).unwrap_err();
        assert!(matches!(&e, InstallFail::Retry(t) if t.contains("Backup failed")), "{e:?}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ old");
        // Mit echter Datenbank wird gesichert
        let db = d.join("paneldeck.db");
        rusqlite::Connection::open(&db).unwrap().execute_batch("CREATE TABLE t(x); INSERT INTO t VALUES (1);").unwrap();
        let _ = install(&exe, Some(Flavor::Portable), &file, &want, &offer, PreBackup { db: Some((db, d.join("backups"))), full: None }, Lang::En, &[]);
        assert_eq!(crate::backup::list(&d.join("backups")).len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #472: vor jedem Selbst-Update eine Komplett-Sicherung `-pre-<neue Version>`; scheitert sie, bleibt alles unverändert.
    #[test]
    fn full_backup_before_every_update() {
        let d = tmp("fullpre");
        let exe = d.join("paneldeck.exe");
        std::fs::write(&exe, b"MZ old").unwrap();
        let v = Version::new(9, 2, 0);
        let a = release::Asset { name: "x".into(), url: String::new(), size: 0 };
        let offer = Offer { version: v, plan: Plan::Install { asset: a.clone(), sums: a }, major: false, pack: None, full: None, extras: release::Extras::default() };
        let file = d.join("none.zip");
        std::fs::write(&file, b"not a zip").unwrap();
        let want = sha256::digest(b"not a zip");
        let root = d.join("Paneldeck-Backups");
        // Datenordner fehlt → Sicherung scheitert → nichts wird angefasst
        let missing = crate::full_backup::Store::new(root.clone(), d.join("missing-data"));
        let e = install(&exe, Some(Flavor::Portable), &file, &want, &offer, PreBackup { db: None, full: Some((missing, 7)) }, Lang::En, &[]).unwrap_err();
        assert!(matches!(&e, InstallFail::Retry(t) if t.contains("Full backup failed")), "{e:?}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ old");
        // Mit Datenordner: Sicherung `-pre-9.2.0` entsteht vor dem (hier scheiternden) Tausch
        let data = d.join("paneldeck-data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("settings.json"), "{}").unwrap();
        let store = crate::full_backup::Store::new(root.clone(), data.clone());
        let e = install(&exe, Some(Flavor::Portable), &file, &want, &offer, PreBackup { db: None, full: Some((store.clone(), 7)) }, Lang::En, &[]).unwrap_err();
        assert!(matches!(e, InstallFail::Discard(_)), "das ZIP ist kaputt: {e:?}");
        let list = store.list(false);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].kind, crate::full_backup::Kind::PreUpdate("9.2.0".into()));
        assert!(list[0].path.join("settings.json").is_file());
        // Ohne Installationsart (kein Selbst-Update möglich): keine Sicherung
        let _ = install(&exe, None, &file, &want, &offer, PreBackup { db: None, full: Some((store.clone(), 7)) }, Lang::En, &[]);
        assert_eq!(store.list(false).len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn backup_done_only_for_the_installers_data_folder() {
        let exe = Path::new(r"C:\P\Paneldeck\paneldeck.exe");
        let b = Path::new(r"C:\B\x-pre-9.9.9");
        let own = Path::new(r"C:\P\Paneldeck\paneldeck-data");
        let installed = backup_done_for(Some(Flavor::Installed), own, exe, b);
        if cfg!(windows) {
            assert_eq!(installed.as_deref(), Some(b));
        } else {
            assert_eq!(installed, None);
        }
        assert_eq!(backup_done_for(Some(Flavor::Portable), own, exe, b), None, "kein Installer");
        assert_eq!(backup_done_for(Some(Flavor::Installed), Path::new(r"D:\pd"), exe, b), None, "anderer Datenordner: der Installer sichert selbst");
    }

    #[test]
    fn setup_exit_code_two_names_the_backup_problem() {
        let root = Path::new(r"C:\U\AppData\Local\Paneldeck-Backups");
        let en = setup_exit_text(2, Lang::En, Some(root));
        assert!(en.contains("could not back up") && en.contains(r"C:\U\AppData\Local\Paneldeck-Backups") && en.contains("changed nothing"), "{en}");
        let de = setup_exit_text(2, Lang::De, None);
        assert!(de.contains("nicht sichern") && de.contains("Paneldeck-Backups"), "{de}");
        assert!(!en.contains("exit code"));
        assert_eq!(setup_exit_text(5, Lang::En, Some(root)), "Installation failed (setup exit code 5)");
        assert_eq!(setup_exit_text(5, Lang::De, None), "Installation fehlgeschlagen (Setup endete mit Code 5)");
    }

    /// Lokaler Schein-Release-Feed von `tools/update-feed.sh` (nur von Hand, kein Netz):
    /// `PANELDECK_TEST_FEED_DIR=<feed> cargo test --release local_feed -- --ignored`. Prüft API-Antwort, Prüfsummen, Download
    /// beider Dateien und den portablen Tausch gegen das echte ZIP (aus Pythons `zipfile`).
    #[test]
    #[ignore = "needs a feed from tools/update-feed.sh"]
    fn local_feed() {
        let dir = PathBuf::from(std::env::var_os("PANELDECK_TEST_FEED_DIR").expect("PANELDECK_TEST_FEED_DIR"));
        let t = http::feed::FeedTransport { dir };
        let cancel = AtomicBool::new(false);
        let d = tmp("feed");
        for flavor in [Flavor::Portable, Flavor::Installed] {
            let Outcome::Newer { offer, .. } = check_with(&t, &Version::new(0, 0, 1), Some(flavor), "", Lang::En, &cancel).unwrap() else { panic!("no offer") };
            let Plan::Install { asset, sums } = &offer.plan else { panic!("announce only: {:?}", offer.plan) };
            let (p, want) = download(&t, asset, sums, &offer.version, &d.join("dl"), Lang::En, &cancel, &mut |_, _| {}).unwrap();
            if flavor == Flavor::Portable {
                let exe = d.join("paneldeck.exe");
                std::fs::write(&exe, b"MZ old").unwrap();
                install(&exe, Some(flavor), &p, &want, &offer, PreBackup::default(), Lang::En, &[]).unwrap();
                assert_eq!(&std::fs::read(&exe).unwrap()[..2], b"MZ");
                assert!(d.join("paneldeck.exe.old").is_file());
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Echter Abruf über WinHTTP (nur von Hand: `cargo test --release live_github -- --ignored`). Liest `releases/latest` und lädt
    /// das Setup des neuesten Releases über die Weiterleitung zu `release-assets.githubusercontent.com`.
    #[test]
    #[ignore = "network"]
    fn live_github() {
        let t = http::system_transport().unwrap();
        let cancel = AtomicBool::new(false);
        let json = http::fetch_bytes(t.as_ref(), release::LATEST_URL, "application/vnd.github+json", release::MAX_JSON, &cancel).unwrap();
        let rel = release::parse_latest(&json).unwrap();
        let a = rel.asset(&release::setup_name(&rel.version)).expect("setup asset").clone();
        let mut h = sha256::Sha256::new();
        let mut first = Vec::new();
        let n = http::fetch(t.as_ref(), &a.url, "application/octet-stream", release::MAX_ASSET, &cancel, &mut |_, _| {}, &mut |b| {
            if first.len() < 2 {
                first.extend_from_slice(&b[..b.len().min(2)]);
            }
            h.update(b);
            Ok(())
        })
        .unwrap();
        assert_eq!(n, a.size);
        assert_eq!(&first[..2], b"MZ");
        eprintln!("{} {} {}", rel.tag, a.name, sha256::hex(&h.finish()));
    }

    /// #368: Das ZIP mit Sprachpaket gehört nur zum Angebot, wenn ein Paket installiert ist, wird nur bei geändertem
    /// SHA-256 geladen (gleiche Prüfungen wie die Programmdatei) und nach dem Programm installiert; ein Fehler beim Paket
    /// hält das Programm-Update nie auf.
    #[test]
    fn language_pack_follows_the_update_only_when_it_changed() {
        let d = tmp("pack");
        let v = Version::new(9, 1, 0);
        std::fs::create_dir_all(d.join("app")).unwrap();
        let exe = d.join("app").join("paneldeck.exe");
        std::fs::write(&exe, b"MZ old").unwrap();
        let main = zip::tests::make_zip(&[("paneldeck-9.1.0/paneldeck.exe", &fake_exe(), true)]);
        let packz = pack::tests::pack_zip(&v, br#"{"n": 1}"#);
        let pname = pack::langpack_zip_name(&v);
        let purl = format!("{}v9.1.0/{pname}", release::DOWNLOAD_PREFIX);
        // API-Antwort mit dem ZIP mit Sprachpaket
        let json = feed("v9.1.0", true).replacen(r#""assets":["#, &format!(r#""assets":[{{"name":"{pname}","size":{},"browser_download_url":"{purl}"}},"#, packz.len()), 1);
        let rel = release::parse_latest(json.as_bytes()).unwrap();
        let sums_asset = rel.asset(release::SUMS_NAME).unwrap().clone();
        let main_asset = rel.asset(&release::zip_name(&v)).unwrap().clone();
        let content_of = |n: u8| sha256::hex(&pack::tests::content_hash_of(format!(r#"{{"n": {n}}}"#).as_bytes()));
        // Inhalts-Hash als Kommentarzeile (ältere Leser überspringen sie)
        let sums_for = |p: &[u8], n: u8| format!("{}  paneldeck-9.1.0-windows-x64.zip\n{}  {pname}\n# {} {}\n", sha256::hex(&sha256::digest(&main)), sha256::hex(&sha256::digest(p)), release::PACK_HASH_KEY, content_of(n));
        let fake = |served_pack: &[u8], sums: String| {
            Fake::default()
                .with(release::LATEST_URL, Canned::ok(json.clone()))
                .with(&sums_asset.url, Canned::ok(sums.into_bytes()))
                .with(&main_asset.url, Canned::ok(main.clone()))
                .with(&purl, Canned::ok(served_pack.to_vec()))
        };
        let t = fake(&packz, sums_for(&packz, 1));
        let cancel = AtomicBool::new(false);
        // Angebot: nur mit installiertem Paket, nur unter Windows (installiert/portabel)
        let offer_pack = |installed: bool, flavor: Flavor| {
            let Outcome::Newer { offer, .. } = check_full(&t, &Version::new(9, 0, 0), Some(flavor), "", Lang::En, &cancel, installed).unwrap() else { panic!() };
            offer.pack
        };
        assert!(offer_pack(false, Flavor::Portable).is_none());
        assert_eq!(offer_pack(true, Flavor::Portable).map(|a| a.name), Some(pname.clone()));
        assert!(offer_pack(true, Flavor::AppImage).is_none());
        let pa = offer_pack(true, Flavor::Installed).unwrap();
        // Programmdatei wie bisher; Paket ohne installiertes Paket: übersprungen
        let (p, want) = download(&t, &main_asset, &sums_asset, &v, &d.join("dl"), Lang::En, &cancel, &mut |_, _| {}).unwrap();
        let dir = p.parent().unwrap().to_path_buf();
        assert_eq!(download_pack(&t, &exe, &pa, &sums_asset, &v, &dir, Lang::En, &cancel, &mut |_, _| {}), PackDl::Skipped);
        // Installiertes Paket ohne `.source-sha256` (Voll-Installer): geladen, im selben Ordner, mit Fortschritt
        std::fs::create_dir_all(d.join("app").join("langpack").join("tools").join("old")).unwrap();
        let mut last = 0;
        let PackDl::Ready(pf, pw) = download_pack(&t, &exe, &pa, &sums_asset, &v, &dir, Lang::En, &cancel, &mut |n, _| last = n) else { panic!("nicht geladen") };
        assert!(pf.starts_with(&dir) && pf.is_file() && last == packz.len() as u64);
        // Installieren: erst das Programm, dann das Paket
        let offer = Offer { version: v.clone(), plan: Plan::Install { asset: main_asset.clone(), sums: sums_asset.clone() }, major: false, pack: Some(pa.clone()), full: None, extras: release::Extras::default() };
        install(&exe, Some(Flavor::Portable), &p, &want, &offer, PreBackup::default(), Lang::En, &[]).unwrap();
        assert_eq!(install_pack(&exe, &pf, &pw, &v, Lang::En, None), None);
        assert_eq!(std::fs::read(&exe).unwrap(), fake_exe());
        assert_eq!(std::fs::read(d.join("app").join("langpack").join("tools").join("x").join("tool.json")).unwrap(), br#"{"n": 1}"#);
        assert!(!d.join("app").join("langpack").join("tools").join("old").exists());
        // Gleicher SHA-256: nicht noch einmal geladen
        let dir2 = fresh_download_dir(&d.join("dl")).unwrap();
        assert_eq!(download_pack(&t, &exe, &pa, &sums_asset, &v, &dir2, Lang::En, &cancel, &mut |_, _| {}), PackDl::Current);
        // Neues Paket, aber verfälscht ausgeliefert: verworfen, Meldung; das Programm-Update ist davon unberührt
        let newer = pack::tests::pack_zip(&v, br#"{"n": 2}"#);
        let mut bad = newer.clone();
        let n = bad.len() / 2;
        bad[n] ^= 1;
        let t2 = fake(&bad, sums_for(&newer, 2));
        let PackDl::Failed(e) = download_pack(&t2, &exe, &pa, &sums_asset, &v, &dir2, Lang::En, &cancel, &mut |_, _| {}) else { panic!() };
        assert!(e.contains("Checksum mismatch"), "{e}");
        assert!(!dir2.join(&pname).exists(), "verworfen");
        assert!(download(&t2, &main_asset, &sums_asset, &v, &d.join("dl"), Lang::En, &cancel, &mut |_, _| {}).is_ok(), "Programmdatei weiter ladbar");
        // Paket fehlt in SHA256SUMS.txt: nicht geladen, gemeldet
        let t3 = fake(&newer, format!("{}  paneldeck-9.1.0-windows-x64.zip\n", sha256::hex(&sha256::digest(&main))));
        assert!(matches!(download_pack(&t3, &exe, &pa, &sums_asset, &v, &dir2, Lang::En, &cancel, &mut |_, _| {}), PackDl::Failed(e) if e.contains("no checksum")));
        // Falscher Name bzw. zu groß: abgelehnt ohne Abruf
        let mut evil = pa.clone();
        evil.name = "../evil.zip".into();
        assert!(matches!(download_pack(&t, &exe, &evil, &sums_asset, &v, &dir2, Lang::En, &cancel, &mut |_, _| {}), PackDl::Failed(_)));
        let mut big = pa.clone();
        big.size = pack::MAX_PACK_ZIP + 1;
        assert!(matches!(download_pack(&t, &exe, &big, &sums_asset, &v, &dir2, Lang::En, &cancel, &mut |_, _| {}), PackDl::Failed(_)));
        // Installation des Pakets scheitert (falsche Prüfsumme): Meldung, das bisherige Paket bleibt
        let note = install_pack(&exe, &pf, &pack::Want { zip: [0u8; 32], content: pw.content }, &v, Lang::En, None).unwrap();
        assert!(note.contains("language pack is not"), "{note}");
        assert!(d.join("app").join("langpack").join("tools").join("x").join("tool.json").is_file());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Klicktest 3.5.0: Der Dialog vor dem Download kennt `SHA256SUMS.txt` noch nicht (G16) und sagt darum neutral „falls es
    /// sich geändert hat“; danach heißt es „installiert“ beim Neu-Mitinstallieren und „ersetzt“ beim Tausch.
    #[test]
    fn llama_texts_say_installed_or_replaced() {
        let installed = release::Extras { llama: false, pack: false };
        let missing = release::Extras { llama: true, pack: false };
        for lang in [Lang::De, Lang::En] {
            assert!(llama_plan_note(Some(Flavor::Portable), installed, lang).is_some_and(|t| t.contains("SHA256SUMS.txt")));
            assert_eq!(llama_plan_note(Some(Flavor::Portable), missing, lang), None, "fehlt: das Häkchen sagt es");
            assert_eq!(llama_plan_note(Some(Flavor::Installed), installed, lang), None, "Setup nimmt sie selbst mit");
            assert_ne!(llama_ready_note(true, lang), llama_ready_note(false, lang));
        }
        assert!(llama_restart_note(true, Lang::De).contains("installiert") && !llama_restart_note(true, Lang::De).contains("ersetzt"));
        assert!(llama_restart_note(false, Lang::De).contains("ersetzt"));
        assert!(llama_restart_note(true, Lang::En).contains("installed") && llama_restart_note(false, Lang::En).contains("replaced"));
        let mut u = Updater::new(false);
        assert_eq!(u.llama_on_restart(), None);
        u.prepared_llama = Some((PathBuf::from("x.zip"), pack::Want { zip: [0; 32], content: [0; 32] }));
        assert_eq!(u.llama_on_restart(), Some(false), "Tausch");
        u.llama_fresh = true;
        assert_eq!(u.llama_on_restart(), Some(true), "neu mitinstalliert");
        u.prepared_llama = None;
        u.setup_with = vec![release::WITH_LLAMACPP];
        assert_eq!(u.llama_on_restart(), Some(true), "Setup mit /WITH=llamacpp");
    }

    #[test]
    fn updater_poll_flow() {
        let mut s = crate::state::Settings::default();
        let mut u = Updater::new(true);
        assert!(!u.button_visible());
        let rel = release::parse_latest(feed("v99.0.0", true).as_bytes()).unwrap();
        let out = release::evaluate(&Version::current(), &rel, Some(Flavor::Portable), "");
        // Automatische Prüfung: Knopf ja, Dialog nein
        u.tx.send(Msg::Checked { manual: false, res: Ok(out.clone()) }).unwrap();
        assert!(!u.poll(&mut s));
        assert!(u.button_visible() && !u.dialog);
        assert!(s.update_last_check > 0);
        u.later();
        assert!(!u.button_visible());
        // Übersprungen + automatisch: bleibt verborgen; manuell: Dialog öffnet sich
        let skipped = release::evaluate(&Version::current(), &rel, Some(Flavor::Portable), "99.0.0");
        u.tx.send(Msg::Checked { manual: false, res: Ok(skipped.clone()) }).unwrap();
        u.poll(&mut s);
        assert!(!u.button_visible());
        u.tx.send(Msg::Checked { manual: true, res: Ok(skipped) }).unwrap();
        u.poll(&mut s);
        assert!(u.button_visible() && u.dialog);
        // Fehler: Meldung, keine Zeit gespeichert, Wiederholung frühestens in einer Stunde
        s.update_last_check = 0;
        u.tx.send(Msg::Checked { manual: false, res: Err("offline".into()) }).unwrap();
        u.poll(&mut s);
        assert_eq!(s.update_last_check, 0);
        assert!(!u.result.as_ref().unwrap().1);
        assert!(u.retry_at > now_unix());
        // Download fertig: Nachfrage (nie still neu starten); nach „Später“ während des Downloads nur der Knopf
        let f0 = std::env::temp_dir().join(format!("paneldeck-test-ready-{}.zip", std::process::id()));
        u.phase = Phase::Downloading;
        u.tx.send(Msg::Downloaded(Ok((f0.clone(), [0; 32])))).unwrap();
        u.poll(&mut s);
        assert!(u.phase == Phase::Ready && u.confirm_restart);
        u.confirm_restart = false;
        u.phase = Phase::Downloading;
        u.later();
        assert!(u.deferred && !u.dialog);
        u.tx.send(Msg::Downloaded(Ok((f0, [0; 32])))).unwrap();
        u.poll(&mut s);
        assert!(u.phase == Phase::Ready && !u.confirm_restart && u.button_visible());
        // Sprachpaket (#368): Fehler nur als Hinweis (das Programm-Update bleibt bereit), geladen = wird mit ersetzt
        u.tx.send(Msg::Pack(PackDl::Failed("offline".into()))).unwrap();
        u.poll(&mut s);
        assert!(u.phase == Phase::Ready && u.prepared_pack.is_none() && u.error.is_none());
        assert!(u.pack_note.as_deref().is_some_and(|n| n.contains("offline") && n.contains("current one stays")));
        u.tx.send(Msg::Pack(PackDl::Ready(PathBuf::from("p.zip"), pack::Want { zip: [1; 32], content: [2; 32] }))).unwrap();
        u.poll(&mut s);
        assert!(u.prepared_pack.is_some());
        u.tx.send(Msg::Pack(PackDl::Current)).unwrap();
        u.poll(&mut s);
        assert!(u.prepared_pack.is_none() && u.pack_note.as_deref() == Some("The language pack is up to date – not downloaded."));
        // Abgebrochener Download: neutraler Hinweis statt Fehler
        u.phase = Phase::Downloading;
        u.error = None;
        u.cancel_download();
        u.tx.send(Msg::Downloaded(Err("Cancelled.".into()))).unwrap();
        u.poll(&mut s);
        assert_eq!(u.phase, Phase::Idle);
        assert!(u.error.is_none() && u.info.as_deref() == Some("Download cancelled."));
        u.cancel.store(false, Ordering::Relaxed);
        // Installation: Fehler mit noch gültiger Datei → erneut versuchen ohne Download
        let f = std::env::temp_dir().join(format!("paneldeck-test-prepared-{}.zip", std::process::id()));
        std::fs::write(&f, b"x").unwrap();
        u.prepared = Some((f.clone(), [0; 32]));
        u.phase = Phase::Installing;
        u.tx.send(Msg::Installed(Err(InstallFail::Retry("setup exit code 2".into())))).unwrap();
        assert!(!u.poll(&mut s));
        assert_eq!(u.phase, Phase::Ready);
        assert!(u.prepared.is_some() && u.dialog);
        // Datei fehlt/verändert → verworfen, neuer Download möglich (nicht in „Bereit“ hängen)
        u.phase = Phase::Installing;
        u.tx.send(Msg::Installed(Err(InstallFail::Discard("changed".into())))).unwrap();
        u.poll(&mut s);
        assert_eq!(u.phase, Phase::Idle);
        assert!(u.prepared.is_none() && !f.exists());
        // Setup läuft noch → nichts mehr anbieten
        let Outcome::Newer { offer, .. } = out else { panic!() };
        u.offer = Some(offer);
        u.phase = Phase::Installing;
        u.tx.send(Msg::Installed(Err(InstallFail::StillRunning("still running".into())))).unwrap();
        u.poll(&mut s);
        assert_eq!(u.phase, Phase::Idle);
        assert!(u.offer.is_none() && u.error.as_deref() == Some("still running"));
        // Installation fertig → Neustart verlangt
        u.tx.send(Msg::Installed(Ok(None))).unwrap();
        assert!(u.poll(&mut s));
        // Programm installiert, Sprachpaket nicht (#368): Meldung, kein Neustart ohne Klick
        u.tx.send(Msg::Installed(Ok(Some("pack failed".into())))).unwrap();
        assert!(!u.poll(&mut s));
        assert_eq!(u.restart_note.as_deref(), Some("pack failed"));
    }

    /// Häkchen im Update-Dialog (portabel): „Sprachpaket“ zieht das Full-ZIP; daraus kommen Programm, Paket und – auch angehakt –
    /// llama.cpp (ohne CUDA-Ordner). Fehlt ein Inhalts-Hash in SHA256SUMS.txt, gibt es kein halbes Update. Das Full-ZIP hat wie das
    /// echte (gut 30 000 Dateien) mehr als 10 000 Einträge außerhalb von `llamacpp/` (W7), `SHA256SUMS.txt` wird nur einmal
    /// geladen (G16) und das Full-ZIP nur einmal beim Installieren gehasht (H23: Paket und llama.cpp aus dem gesperrten Handle).
    #[test]
    fn portable_update_with_extra_components_from_the_full_zip() {
        let d = tmp("extras");
        let v = Version::new(9, 1, 0);
        std::fs::create_dir_all(d.join("app")).unwrap();
        let exe = d.join("app").join("paneldeck.exe");
        std::fs::write(&exe, b"MZ old").unwrap();
        let fname = release::zip_full_name(&v);
        let p = |s: &str| format!("paneldeck-9.1.0/{s}");
        let names = [p("paneldeck.exe"), p(install::LS_COMPANION), p("langpack/tools/x/tool.json"), p("langpack/pack.json"), p("llamacpp/cpu/llama-server.exe"), p("llamacpp/cuda12/")];
        let fexe = fake_exe();
        let data: [&[u8]; 6] = [&fexe, &fexe, b"{}", b"{}", b"S", b""];
        let mut files: Vec<(&str, &[u8], bool)> = names.iter().zip(data).map(|(n, b)| (n.as_str(), b, true)).collect();
        let filler: Vec<String> = (0..10_050).map(|i| p(&format!("docs/f{i}.md"))).collect();
        files.extend(filler.iter().map(|n| (n.as_str(), &b"x"[..], false)));
        let full = zip::tests::make_zip(&files);
        let furl = format!("{}v9.1.0/{fname}", release::DOWNLOAD_PREFIX);
        let json = feed("v9.1.0", true).replacen(r#""assets":["#, &format!(r#""assets":[{{"name":"{fname}","size":{},"browser_download_url":"{furl}"}},"#, full.len()), 1);
        let rel = release::parse_latest(json.as_bytes()).unwrap();
        let sums_asset = rel.asset(release::SUMS_NAME).unwrap().clone();
        let pack_content = pack::tests::content_hash_of(b"{}");
        let lc = d.join("lc");
        std::fs::create_dir_all(lc.join("cpu")).unwrap();
        std::fs::write(lc.join("cpu").join("llama-server.exe"), b"S").unwrap();
        let llama_content = llama::content_hash(&lc).unwrap();
        let zhex = sha256::hex(&sha256::digest(&full));
        let sums_ok = format!("{zhex}  {fname}\n# {} {}\n# {} {}\n", release::PACK_HASH_KEY, sha256::hex(&pack_content), release::LLAMA_HASH_KEY, sha256::hex(&llama_content));
        let t = Fake::default().with(release::LATEST_URL, Canned::ok(json.clone())).with(&sums_asset.url, Canned::ok(sums_ok.clone().into_bytes())).with(&furl, Canned::ok(full.clone()));
        let cancel = AtomicBool::new(false);
        // beide fehlen: angeboten, die große Variante ist bekannt; installiert: nicht angeboten
        let Outcome::Newer { offer, .. } = check_components(&t, &Version::new(9, 0, 0), Some(Flavor::Portable), "", Lang::En, &cancel, false, false).unwrap() else { panic!() };
        assert_eq!(offer.extras, release::Extras { llama: true, pack: true });
        assert_eq!(offer.full.as_ref().map(|a| a.name.clone()), Some(fname.clone()));
        let Outcome::Newer { offer: o2, .. } = check_components(&t, &Version::new(9, 0, 0), Some(Flavor::Portable), "", Lang::En, &cancel, true, true).unwrap() else { panic!() };
        assert_eq!(o2.extras, release::Extras::default());
        let Outcome::Newer { offer: o3, .. } = check_components(&t, &Version::new(9, 0, 0), Some(Flavor::AppImage), "", Lang::En, &cancel, false, false).unwrap() else { panic!() };
        assert_eq!((o3.extras, o3.full), (release::Extras::default(), None), "nur Windows");
        let choice = release::choose(&offer, Some(Flavor::Portable), true, true).unwrap();
        assert_eq!(choice.asset.name, fname);
        let (path, want, text) = download_with_sums(&t, &choice.asset, &sums_asset, &v, &d.join("dl"), Lang::En, &cancel, &mut |_, _| {}).unwrap();
        assert_eq!(t.log.borrow().iter().filter(|u| **u == sums_asset.url).count(), 1, "G16: SHA256SUMS.txt einmal geladen");
        let PackDl::Ready(pf, pw) = pack_in_zip(&text, &fname, &path, Lang::En).unwrap() else { panic!() };
        let PackDl::Ready(lf, lw) = llama_in_zip(&exe, &fname, &text, &path, Lang::En, true).unwrap() else { panic!() };
        assert_eq!(llama_in_zip(&exe, &fname, &text, &path, Lang::En, false).unwrap(), PackDl::Skipped, "nicht angehakt: nie ungefragt");
        let lock = install(&exe, Some(Flavor::Portable), &path, &want, &offer, PreBackup::default(), Lang::En, &[]).unwrap();
        assert!(lock.is_some(), "H23: der geprüfte Handle des Full-ZIPs bleibt für Paket und llama.cpp");
        if cfg!(windows) {
            assert!(std::fs::OpenOptions::new().write(true).open(&path).is_err(), "solange gegen Schreiben gesperrt");
        }
        assert_eq!(std::fs::read(&exe).unwrap(), fexe, "Programm aus dem Full-ZIP (in Stücken gelesen)");
        assert_eq!(std::fs::read(d.join("app").join(install::LS_COMPANION)).unwrap(), fexe, "paneldeck-ls aus dem Full-ZIP");
        assert!(!path.with_extension("unpacked").exists());
        assert_eq!(install_pack(&exe, &pf, &pw, &v, Lang::En, lock.as_ref()), None);
        assert!(d.join("app").join("langpack").join("tools").join("x").join("tool.json").is_file());
        // W7: mehr als 10 000 Einträge im Full-ZIP (außerhalb von llamacpp/) – llama.cpp kommt trotzdem
        assert_eq!(install_llama(&exe, &lf, &lw, &v, Lang::En, lock.as_ref()), None);
        assert!(d.join("app").join("llamacpp").join("cpu").join("llama-server.exe").is_file());
        assert!(!d.join("app").join("llamacpp").join("cuda12").exists());
        assert!(!d.join("app").join("docs").exists(), "nur llamacpp/ ausgepackt");
        drop(lock);
        // ohne Handle (z. B. eigene Paket-Datei) wie bisher: Datei öffnen und prüfen
        assert_eq!(llama::install(&exe, &lf, &lw, &v).unwrap(), 1);
        // ohne Inhalts-Hashes: Fehler statt halbem Update
        let bare = format!("{zhex}  {fname}\n");
        assert!(pack_in_zip(&bare, &fname, &path, Lang::En).is_err());
        assert!(llama_in_zip(&d.join("other").join("paneldeck.exe"), &fname, &bare, &path, Lang::En, true).is_err());
        // verändertes Full-ZIP: beim Installieren verworfen (Prüfung in Stücken)
        let mut f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        std::io::Write::write_all(&mut f, b"XX").unwrap();
        drop(f);
        assert!(matches!(install(&exe, Some(Flavor::Portable), &path, &want, &offer, PreBackup::default(), Lang::En, &[]), Err(InstallFail::Discard(_))));
        let _ = std::fs::remove_dir_all(&d);
    }
}
