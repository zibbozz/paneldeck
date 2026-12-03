//! KI-Inline-Vervollständigung im Editor (#397, 3.5.0): Geistertext nach dem Cursor, standardmäßig aus.
//!
//! Ablauf: Nach einer Tipp-Pause (Standard 300 ms) fragt der Editor den eingestellten Server (ein globaler Server samt
//! Modell, *Einstellungen → Editor → KI-Vervollständigung*) im Hintergrund nach einem Vorschlag für die Stelle des
//! Cursors – nur ohne offenes Popup der Vervollständigung, ohne laufendes Snippet, ohne Auswahl und mit einem Cursor;
//! von selbst nur, wenn hinter dem Cursor in der Zeile höchstens schließende Zeichen stehen (das Kürzel `ed_ai_complete`
//! fragt überall). Die nächste Taste bricht eine laufende Anfrage ab. **Tab** übernimmt alles, **Strg+→** das nächste
//! Wort, **Esc** verwirft; Weitertippen, das zum Vorschlag passt, behält den Rest. Gilt im Text-, Syntax- und
//! Smart-Modus, nicht im Vergleichs-Reiter.
//!
//! Gesendet wird nur die aktuelle Datei (gekürzt auf Tokens vor/nach dem Cursor, höchstens die Kontextlänge des
//! Modells) und nur an den eingetragenen Server. Ausgeschlossene Dateien (Muster, `.gitignore`) senden nie Inhalt – die
//! Prüfung liest Dateien und läuft darum im Faden der Anfrage, vor dem Senden; für die Statusleiste („KI –“ hat Vorrang
//! vor einem alten Fehler) prüft ein eigener Faden die sichtbaren Dokumente beim Wechsel und alle 20 s. Ein Server, der nicht auf diesem Rechner
//! läuft, bekommt erst nach dem einmaligen Hinweis „Dateiinhalt geht an <Host>“ etwas (Hinweisleiste über dem Text,
//! bestätigt je Schema/Host/Port in `editor.ai.hint_hosts`). Keine Netzwerkanfrage blockiert den UI-Thread.
//!
//! llama.cpp-Server, die Paneldeck selbst startet (#404): Der erste Wunsch nach einem Vorschlag startet den Server bei
//! Bedarf (über den Manager, wie die Chats – dasselbe Modell desselben Servers ist derselbe Prozess); bis er bereit ist,
//! gibt es keine Vorschläge, die Statusleiste zeigt den Zustand, und die aufgeschobene Anfrage geht danach hinaus.
//! Gefragt wird `/infill` auf der aktuellen Adresse des Prozesses (`127.0.0.1:<Port>`); jede Anfrage zählt als
//! Aktivität für den Leerlauf. Von selbst startet nie ein Server nach einem Fehler neu (wie beim Vorladen der Chats).
//! Fehlen dem Modell die FIM-Tokens, sagt die Statusleiste das klar und es wird nicht mehr von selbst gefragt, bis
//! Server oder Modell wechseln (das Kürzel fragt trotzdem).

use super::EditorUi;
use super::view::Cmd;
use crate::editor::{EditOrigin, Selection, Selections, TextEdit};
use crate::editor_svc::ai::{self, AiSettings, Limits};
use crate::llm::config::LlmServer;
use crate::llm::fim::{self, FimApi, FimRequest};
use crate::llm::llamacpp::{self as lc, manager::{self as lm, Key, Manager, Phase, Why}};
use crate::llm::{Endpoint, LlmError, ServerKind, Transport};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Rect, RichText, Ui, Vec2};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// So lange gilt „Datei ausgeschlossen“, bevor neu geprüft wird (z. B. nach einer Änderung der `.gitignore`).
const EXCLUDED_TTL: Duration = Duration::from_secs(30);
/// So oft wird der Ausschluss eines sichtbaren Dokuments ohne Anfrage neu geprüft (kürzer als [`EXCLUDED_TTL`], damit
/// „ausgeschlossen“ nicht zwischendurch abläuft).
const PROBE_EVERY: Duration = Duration::from_secs(20);

/// Ergebnis einer Prüfung im Hintergrund: Dokument, geprüfter Pfad, ausgeschlossen.
type Probed = (u64, Option<PathBuf>, bool);
/// So viele Zeichen hinter dem Vorschlag merkt sich das Weitertippen zum Vergleich.
const FOLLOW_CHARS: usize = 64;

/// Angezeigter Vorschlag.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Ghost {
    pub doc: u64,
    pub group: u64,
    /// Zeichenposition des Cursors, hinter der er steht.
    pub at: usize,
    /// Stand des Dokuments, für den er gilt.
    pub rev: u64,
    pub text: String,
    /// Text hinter dem Cursor beim Anzeigen (Weitertippen: er muss gleich bleiben).
    follow: String,
}

/// Ergebnis eines Hintergrund-Aufrufs.
#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    /// Zugeschnittener Vorschlag (`None` = nichts Brauchbares) und Tokens laut Server.
    Text(Option<String>, Option<u32>),
    /// Datei ausgeschlossen: nichts gesendet.
    Excluded,
    Failed(LlmError),
}

/// Laufende Anfrage.
struct Job {
    doc: u64,
    group: u64,
    at: usize,
    rev: u64,
    follow: String,
    path: Option<PathBuf>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Outcome>,
    started: Instant,
    /// Gewählter Server und Modell (für „kein FIM“).
    sel: (String, String),
}

/// Was der Faden braucht (alles kopiert; der Faden liest keine Daten der Oberfläche).
pub(crate) struct Ask {
    pub ep: Endpoint,
    pub api: FimApi,
    pub model: String,
    /// Text vor/nach dem Cursor (schon auf grob die nötige Zeichenzahl begrenzt; der Faden kürzt genau).
    pub before: String,
    pub after: String,
    /// Tokens vor, nach, Antwort.
    pub budgets: (u32, u32, u32),
    pub num_ctx: Option<u32>,
    pub limits: Limits,
    pub path: Option<PathBuf>,
    pub exclude: Vec<String>,
    pub gitignore: bool,
    /// Datenordner von Paneldeck: von dort nie etwas (Review 3.5.0).
    pub data: Option<PathBuf>,
}

/// Fällige Anfrage: (Dokument, Gruppe, fällig ab, von Hand).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Due {
    doc: u64,
    group: u64,
    at: Instant,
    manual: bool,
}

/// Zahlen für die Statusleiste.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Stats {
    pub last_ms: Option<u64>,
    pub last_tokens: Option<u32>,
    pub day: Option<chrono::NaiveDate>,
    pub today: u32,
}

impl Stats {
    /// Eine Anfrage ging hinaus (Zähler „heute“ beginnt jeden Tag neu).
    pub fn count(&mut self, today: chrono::NaiveDate) {
        if self.day != Some(today) {
            self.day = Some(today);
            self.today = 0;
        }
        self.today += 1;
    }

    /// Anfragen heute (auch wenn seit der letzten Anfrage ein neuer Tag begann).
    pub fn today(&self, today: chrono::NaiveDate) -> u32 {
        if self.day == Some(today) { self.today } else { 0 }
    }
}

/// Zustand der KI-Vervollständigung (für alle Fenster gemeinsam, wie der Editor).
#[derive(Default)]
pub(crate) struct AiUi {
    pub ghost: Option<Ghost>,
    job: Option<Job>,
    due: Option<Due>,
    transport: Option<Arc<dyn Transport>>,
    pub stats: Stats,
    /// Stand aus den Einstellungen (jedes Bild): an, Tipp-Pause, Modell (Statusleiste).
    pub on: bool,
    delay: Duration,
    pub model: String,
    /// Letzter Fehler (Text in der Sprache der Oberfläche) bzw. Grund, warum nichts gefragt wird.
    pub last_error: Option<String>,
    /// Hinweis „Dateiinhalt geht an <Host>“ wartet auf Bestätigung: (Schlüssel des Servers, Host zur Anzeige).
    pub hint: Option<(String, String)>,
    /// Ausgeschlossene Dokumente (Pfad beim Prüfen, Zeitpunkt).
    excluded: HashMap<u64, (Option<PathBuf>, Instant)>,
    /// Ausschluss der sichtbaren Dokumente, unabhängig von einer Anfrage im Hintergrund geprüft (Klicktest 3.5.0: nach
    /// einem Fehler zeigte `.env` sonst „KI ⚠“ statt „KI –“): je Dokument Pfad und Zeitpunkt der letzten Prüfung,
    /// die Muster dazu und der Rückkanal.
    probed: HashMap<u64, (Option<PathBuf>, Instant)>,
    probe_cfg: Option<(Vec<String>, bool)>,
    probe_ch: Option<(std::sync::mpsc::Sender<Probed>, Receiver<Probed>)>,
    /// Seite der Einstellungen: *Testen* und Modellliste mit FIM-Angabe (im Hintergrund).
    pub(crate) page: super::ai_page::PageState,
    /// Verwaltete llama.cpp-Server (#404); Tests setzen einen eigenen Manager.
    mgr: Option<&'static Manager>,
    /// Ein llama.cpp-Server startet für die Vervollständigung: Modell und die Anfrage, die danach hinausgeht.
    starting: Option<(Key, Option<Due>)>,
    /// Zustand des startenden Servers (Statusleiste).
    pub server_state: Option<String>,
    /// Modell ohne FIM-Tokens (Server, Modell): von selbst wird nicht mehr gefragt, bis die Wahl sich ändert.
    no_fim: Option<(String, String)>,
}

impl AiUi {
    fn transport(&mut self) -> Arc<dyn Transport> {
        self.transport.get_or_insert_with(crate::llm::system_transport).clone()
    }

    /// Transport ersetzen (Tests).
    #[cfg(test)]
    pub(crate) fn set_transport(&mut self, t: Arc<dyn Transport>) {
        self.transport = Some(t);
    }

    pub(crate) fn mgr(&self) -> &'static Manager {
        self.mgr.unwrap_or_else(lm::manager)
    }

    /// Manager der llama.cpp-Server ersetzen (Tests).
    #[cfg(test)]
    pub(crate) fn set_manager(&mut self, m: &'static Manager) {
        self.mgr = Some(m);
    }

    /// Startet gerade ein llama.cpp-Server für die Vervollständigung?
    pub fn starting(&self) -> bool {
        self.starting.is_some()
    }

    /// Fällige Anfragen verwerfen (auch die, die auf einen startenden Server wartet; der Server lädt weiter).
    fn drop_due(&mut self) {
        self.due = None;
        if let Some((_, d)) = &mut self.starting {
            *d = None;
        }
    }

    /// Läuft gerade eine Anfrage?
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn cancel_job(&mut self) {
        if let Some(j) = self.job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Ist das Dokument gerade als ausgeschlossen bekannt?
    pub fn is_excluded(&self, doc: u64) -> bool {
        self.excluded.get(&doc).is_some_and(|(_, t)| t.elapsed() < EXCLUDED_TTL)
    }
}

/// Im Faden: Ausschluss prüfen, Kontext kürzen, fragen, zuschneiden. Ausgeschlossene Dateien senden nie etwas.
pub(crate) fn run(t: &dyn Transport, ask: &Ask, cancel: &Arc<AtomicBool>) -> Outcome {
    if let Some(p) = &ask.path
        && (ai::in_data_folder(p, ask.data.as_deref()) || ai::excluded(p, &ask.exclude, ask.gitignore))
    {
        return Outcome::Excluded;
    }
    if cancel.load(Ordering::Relaxed) {
        return Outcome::Failed(LlmError::Cancelled);
    }
    let (b, a, max) = ask.budgets;
    let prefix = ai::cut_before(&ask.before, b);
    let suffix = ai::cut_after(&ask.after, a);
    let stop = if ask.limits.stop_at_empty_line { vec!["\n\n".to_string()] } else { Vec::new() };
    let req = FimRequest { model: ask.model.clone(), prefix: prefix.to_string(), suffix: suffix.to_string(), max_tokens: max, num_ctx: ask.num_ctx, stop };
    match fim::complete(t, &fim::endpoint_for_completion(&ask.ep), ask.api, &req, cancel) {
        Ok(r) => Outcome::Text(ai::trim_suggestion(&r.text, suffix, ask.limits), r.tokens),
        Err(e) => Outcome::Failed(e),
    }
}

/// Grund, warum nichts gefragt werden kann (Text für die Statusleiste).
fn setup_problem(cfg: &AiSettings, servers: &[LlmServer], lang: Lang) -> Option<String> {
    let Some(s) = servers.iter().find(|s| s.id == cfg.server) else {
        return Some(lang.t("Kein Server gewählt – Einstellungen → Editor → KI-Vervollständigung.", "No server chosen – Settings → Editor → AI completion.").into());
    };
    if cfg.model.trim().is_empty() {
        return Some(lang.t("Kein Modell gewählt – Einstellungen → Editor → KI-Vervollständigung.", "No model chosen – Settings → Editor → AI completion.").into());
    }
    // Von Paneldeck gestartetes llama.cpp (#404): keine feste Adresse; Startangaben prüft `ai_start`.
    if s.kind == ServerKind::LlamaCpp {
        return None;
    }
    s.endpoint(lang).err()
}

impl EditorUi {
    /// Vorschlag für diese Gruppe und dieses Dokument (zum Zeichnen).
    pub(super) fn ai_ghost_for(&self, g: u64, doc: u64) -> Option<(usize, String)> {
        self.ai.ghost.as_ref().filter(|x| x.group == g && x.doc == doc).map(|x| (x.at, x.text.clone()))
    }

    /// Hat Gruppe `g` gerade einen Vorschlag (dann gehören Tab, Strg+→ und Esc ihm)?
    pub(super) fn ai_has_ghost(&self, g: u64) -> bool {
        self.ai.ghost.as_ref().is_some_and(|x| x.group == g)
    }

    /// Eine Taste wurde gedrückt: laufende Anfrage abbrechen, fällige verwerfen (eine Eingabe plant danach neu).
    pub(super) fn ai_key_pressed(&mut self) {
        self.ai.cancel_job();
        self.ai.drop_due();
    }

    /// Esc: Vorschlag verwerfen.
    pub(super) fn ai_discard(&mut self) {
        self.ai.ghost = None;
        self.ai.cancel_job();
        self.ai.drop_due();
    }

    /// Kürzel `ed_ai_complete`: sofort fragen (auch mitten in der Zeile).
    pub(super) fn ai_request_now(&mut self, g: u64) -> Option<&'static str> {
        if !self.ai.on {
            return Some(crate::state::t("KI-Vervollständigung ist aus – Einstellungen → Editor → KI-Vervollständigung.", "AI completion is off – Settings → Editor → AI completion."));
        }
        let doc = self.panes.groups.get(&g)?.active_tab()?.doc;
        self.ai.ghost = None;
        self.ai.cancel_job();
        self.ai.due = Some(Due { doc, group: g, at: Instant::now(), manual: true });
        None
    }

    /// Nach einer Eingabe des Nutzers: Passt das Getippte zum Vorschlag, bleibt der Rest stehen; sonst fällt er weg und
    /// nach der Tipp-Pause wird neu gefragt.
    pub(super) fn ai_after_edit(&mut self, doc: u64, g: u64) {
        if !self.ai.on {
            return;
        }
        self.ai.cancel_job();
        if let Some(gh) = self.ai.ghost.take() {
            if let Some(next) = self.type_through(&gh) {
                self.ai.ghost = (!next.text.is_empty()).then_some(next);
                self.ai.due = None;
                return;
            }
        }
        self.ai.due = Some(Due { doc, group: g, at: Instant::now() + self.ai.delay, manual: false });
    }

    /// Weitertippen: Der neue Text zwischen alter Stelle und Cursor ist der Anfang des Vorschlags, dahinter steht noch
    /// dasselbe – dann der verkürzte Vorschlag.
    fn type_through(&self, gh: &Ghost) -> Option<Ghost> {
        let t = self.panes.groups.get(&gh.group)?.active_tab()?;
        let d = self.docs.get(&gh.doc)?.doc.as_ref()?;
        let mut sels = t.view.sels.clone()?;
        d.sync(&mut sels);
        if sels.is_multi() || !sels.primary().is_empty() {
            return None;
        }
        let head = sels.primary().head.min(d.len_chars());
        if head <= gh.at {
            return None;
        }
        let typed = d.slice_string(gh.at..head);
        let rest = gh.text.strip_prefix(typed.as_str())?;
        let n = gh.follow.chars().count();
        let follow = d.slice_string(head..(head + n).min(d.len_chars()));
        if follow != gh.follow {
            return None;
        }
        Some(Ghost { at: head, rev: d.revision(), text: rest.to_string(), ..gh.clone() })
    }

    /// Tab (alles) bzw. Strg+→ (nächstes Wort) übernimmt den Vorschlag als ein Rückgängig-Schritt.
    pub(super) fn ai_accept(&mut self, g: u64, all: bool) -> bool {
        let Some(gh) = self.ai.ghost.take().filter(|x| x.group == g) else { return false };
        let n = if all { gh.text.len() } else { ai::next_word(&gh.text) };
        let (part, rest) = gh.text.split_at(n.min(gh.text.len()));
        let Some(idx) = self.panes.groups.get(&g).map(|x| x.active) else { return false };
        let (Some(view), Some(e)) = self.view_doc_mut(g, idx) else { return false };
        let Some(doc) = e.doc.as_mut() else { return false };
        view.sync(doc);
        let Some(sels) = view.sels.as_mut() else { return false };
        if sels.is_multi() || sels.primary().head != gh.at || doc.revision() != gh.rev {
            return false;
        }
        doc.break_undo_group();
        let ok = doc.apply_edits(&mut sels.clone(), vec![TextEdit::insert(gh.at, part)], EditOrigin::User).unwrap_or(false);
        doc.break_undo_group();
        if !ok {
            return false;
        }
        let end = gh.at + part.chars().count();
        let rev = doc.revision();
        let mut s = Selections::single(Selection::cursor(end));
        s.rev = Some(rev);
        *sels = s;
        view.reveal = true;
        e.on_user_edit();
        if !rest.is_empty() {
            self.ai.ghost = Some(Ghost { at: end, rev, text: rest.to_string(), ..gh });
        }
        self.ai.due = None;
        true
    }

    /// Passt der Vorschlag noch zur Lage (gleiches Dokument und Stand, ein leerer Cursor an seiner Stelle, kein Popup,
    /// kein Snippet)?
    fn ghost_valid(&self, gh: &Ghost) -> bool {
        (|| {
            let t = self.panes.groups.get(&gh.group)?.active_tab()?;
            if t.doc != gh.doc || t.diff.is_some() || self.blocked(gh.group) {
                return Some(false);
            }
            let d = self.docs.get(&gh.doc)?.doc.as_ref()?;
            let s = t.view.sels.as_ref()?;
            Some(d.revision() == gh.rev && !s.is_multi() && s.primary().is_empty() && s.primary().head == gh.at)
        })()
        .unwrap_or(false)
    }

    /// Popup der Vervollständigung oder Snippet in der Gruppe offen?
    fn blocked(&self, g: u64) -> bool {
        self.smart.popup.as_ref().is_some_and(|p| p.group == g) || self.smart.snippet.as_ref().is_some_and(|s| s.group == g)
    }

    /// Je Bild (auch außerhalb des Editor-Reiters): Ergebnisse abholen, Vorschlag prüfen, fällige Anfrage starten.
    /// Liefert, wann wieder nachgesehen werden soll.
    pub(crate) fn ai_tick(&mut self, cfg: &AiSettings, servers: &[LlmServer], lang: Lang, repaint: Arc<dyn Fn() + Send + Sync>) -> Option<Duration> {
        self.ai.on = cfg.enabled;
        self.ai.delay = Duration::from_millis(cfg.delay_ms as u64);
        self.ai.model = cfg.model.clone();
        self.ai.page.poll(lang);
        if !cfg.enabled {
            self.ai.ghost = None;
            self.ai.cancel_job();
            self.ai.due = None;
            self.ai.hint = None;
            self.ai.starting = None;
            self.ai.server_state = None;
            return None;
        }
        if self.ai.hint.as_ref().is_some_and(|(o, _)| cfg.hint_seen(o)) {
            self.ai.hint = None;
        }
        self.ai_probe(cfg, &repaint);
        let mut again = None;
        if self.ai.no_fim.as_ref().is_some_and(|(s, m)| *s != cfg.server || *m != cfg.model) {
            self.ai.no_fim = None;
        }
        // llama.cpp-Server startet (#404): bereit → die aufgeschobene Anfrage geht gleich hinaus.
        if let Some((key, due)) = self.ai.starting.clone() {
            let m = self.ai.mgr();
            if key.server != cfg.server || key.model != cfg.model {
                self.ai.starting = None;
                self.ai.server_state = None;
            } else {
                match m.try_ready(&key, lang) {
                    None => {
                        self.ai.server_state = Some(fim::starting_text(&m.phase(&key).unwrap_or(Phase::Starting), lang));
                        again = Some(Duration::from_millis(250));
                    }
                    Some(r) => {
                        self.ai.starting = None;
                        self.ai.server_state = None;
                        match r {
                            Ok(_) => {
                                if let Some(d) = due {
                                    self.ai.due = Some(Due { at: Instant::now(), ..d });
                                }
                            }
                            Err(e) => {
                                if let Some(t) = fim::wait_error_text(&e, lang) {
                                    self.ai.last_error = Some(t);
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(j) = &self.ai.job {
            match j.rx.try_recv() {
                Ok(out) => {
                    let j = self.ai.job.take().expect("job");
                    self.ai_finish(j, out, lang);
                }
                Err(TryRecvError::Empty) => again = Some(Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => {
                    self.ai.job = None;
                    self.ai.last_error = Some(lang.t("Anfrage unerwartet beendet.", "The request ended unexpectedly.").into());
                }
            }
        }
        if let Some(gh) = self.ai.ghost.clone()
            && !self.ghost_valid(&gh)
        {
            self.ai.ghost = None;
        }
        self.ai.excluded.retain(|_, (_, t)| t.elapsed() < EXCLUDED_TTL);
        if let Some(due) = self.ai.due {
            let now = Instant::now();
            if now >= due.at {
                self.ai.due = None;
                self.ai_start(due, cfg, servers, lang, repaint);
                if self.ai.job.is_some() {
                    again = Some(Duration::from_millis(100));
                } else if self.ai.starting.is_some() {
                    // llama.cpp-Server startet: Zustand nachsehen, ohne zu warten.
                    again = Some(Duration::from_millis(250));
                }
            } else {
                let rest = due.at - now;
                again = Some(again.map_or(rest, |a: Duration| a.min(rest)));
            }
        }
        again
    }

    /// Ausschluss der in den Teilungen sichtbaren Dokumente im Hintergrund prüfen (beim Wechsel des Dokuments bzw. Pfads,
    /// sonst alle [`PROBE_EVERY`]; die Prüfung liest Dateien). Das Ergebnis bestimmt den Chip – auch ohne Anfrage und vor
    /// einem alten Fehler.
    fn ai_probe(&mut self, cfg: &AiSettings, repaint: &Arc<dyn Fn() + Send + Sync>) {
        let pc = (cfg.exclude.clone(), cfg.exclude_gitignored);
        if self.ai.probe_cfg.as_ref() != Some(&pc) {
            self.ai.probe_cfg = Some(pc);
            self.ai.probed.clear();
        }
        if let Some((_, rx)) = &self.ai.probe_ch {
            while let Ok((doc, path, ex)) = rx.try_recv() {
                // Inzwischen umbenannt/geschlossen: verwerfen (die nächste Prüfung kommt).
                if self.docs.get(&doc).map(|e| e.path.clone()) != Some(path.clone()) {
                    continue;
                }
                if ex {
                    self.ai.excluded.insert(doc, (path, Instant::now()));
                } else {
                    self.ai.excluded.remove(&doc);
                }
            }
        }
        let docs = &self.docs;
        self.ai.probed.retain(|d, _| docs.contains_key(d));
        let visible: Vec<u64> = self.panes.groups.values().filter_map(|g| g.active_tab()).map(|t| t.doc).collect();
        for doc in visible {
            let path = self.docs.get(&doc).and_then(|e| e.path.clone());
            if self.ai.probed.get(&doc).is_some_and(|(p, t)| *p == path && t.elapsed() < PROBE_EVERY) {
                continue;
            }
            self.ai.probed.insert(doc, (path.clone(), Instant::now()));
            let Some(p) = path else {
                self.ai.excluded.remove(&doc);
                continue;
            };
            let tx = self.ai.probe_ch.get_or_insert_with(std::sync::mpsc::channel).0.clone();
            let (patterns, gitignore, data, rp) = (cfg.exclude.clone(), cfg.exclude_gitignored, self.smart.data_dir.clone(), repaint.clone());
            std::thread::spawn(move || {
                let ex = ai::in_data_folder(&p, data.as_deref()) || ai::excluded(&p, &patterns, gitignore);
                let _ = tx.send((doc, Some(p), ex));
                rp();
            });
        }
    }

    /// Antwort übernehmen, wenn sie noch passt.
    fn ai_finish(&mut self, j: Job, out: Outcome, lang: Lang) {
        match out {
            Outcome::Excluded => {
                self.ai.excluded.insert(j.doc, (j.path.clone(), Instant::now()));
            }
            Outcome::Failed(LlmError::Cancelled) => {}
            Outcome::Failed(e) => {
                self.ai.stats.last_ms = Some(j.started.elapsed().as_millis() as u64);
                if fim::lacks_fim(&e) {
                    self.ai.no_fim = Some(j.sel.clone());
                }
                self.ai.last_error = Some(fim::error_text(&e, &j.sel.1, lang));
            }
            Outcome::Text(text, tokens) => {
                self.ai.stats.last_ms = Some(j.started.elapsed().as_millis() as u64);
                self.ai.stats.last_tokens = tokens.or_else(|| text.as_deref().map(|t| crate::llm::estimate_tokens(t) as u32));
                self.ai.last_error = None;
                if let Some(text) = text {
                    let gh = Ghost { doc: j.doc, group: j.group, at: j.at, rev: j.rev, text, follow: j.follow };
                    if self.ghost_valid(&gh) {
                        self.ai.ghost = Some(gh);
                    }
                }
            }
        }
    }

    /// Anfrage starten, wenn alles passt (sonst still nichts; Gründe stehen in der Statusleiste).
    fn ai_start(&mut self, due: Due, cfg: &AiSettings, servers: &[LlmServer], lang: Lang, repaint: Arc<dyn Fn() + Send + Sync>) {
        let g = due.group;
        if self.blocked(g) || self.ai.is_excluded(due.doc) {
            return;
        }
        let Some(t) = self.panes.groups.get(&g).and_then(|x| x.active_tab()) else { return };
        if t.doc != due.doc || t.diff.is_some() {
            return;
        }
        let Some(e) = self.docs.get(&due.doc) else { return };
        let Some(d) = e.doc.as_ref() else { return };
        let Some(mut sels) = t.view.sels.clone() else { return };
        d.sync(&mut sels);
        if sels.is_multi() || !sels.primary().is_empty() {
            return;
        }
        let head = sels.primary().head.min(d.len_chars());
        let line = d.char_to_line(head);
        let line_end = (d.line_to_char(line) + d.line_len(line)).max(head);
        let rest_of_line = d.slice_string(head..line_end);
        if !due.manual && !ai::auto_position_ok(&rest_of_line) {
            return;
        }
        if let Some(p) = setup_problem(cfg, servers, lang) {
            self.ai.last_error = Some(p);
            return;
        }
        let Some(server) = servers.iter().find(|s| s.id == cfg.server) else { return };
        let (ep, ctx, guard) = if server.kind == ServerKind::LlamaCpp {
            // Von Paneldeck gestartet (#404): bei Bedarf starten, bis dahin keine Vorschläge (läuft immer auf 127.0.0.1).
            if !due.manual && self.ai.no_fim.as_ref().is_some_and(|(s, m)| *s == server.id && *m == cfg.model) {
                self.ai.last_error = Some(fim::no_fim_text(&cfg.model, lang));
                return;
            }
            let spec = match lc::spec_for(server, &cfg.model, lang) {
                Ok(s) => s,
                Err(t) => {
                    self.ai.last_error = Some(t);
                    return;
                }
            };
            let key = spec.key.clone();
            let m = self.ai.mgr();
            // Von selbst wie das Vorladen der Chats (nie nach einem Fehler neu), außerdem nie ein vom Nutzer gestopptes
            // Modell und nie auf Kosten eines anderen (Review 3.5.0: `Why::Inline`); von Hand wie das Senden im Chat.
            let ph = m.request(spec, if due.manual { Why::Chat } else { Why::Inline }, false);
            if !due.manual && matches!(ph, Phase::Stopped(_)) {
                self.ai.last_error = None;
                self.ai.server_state = Some(fim::not_loaded_text(lang));
                return;
            }
            // Schon jetzt „antwortet“: zwischen Prüfen und Senden entlädt ihn weder Leerlauf noch Wechsel.
            let guard = m.begin_use(&key);
            match m.try_ready(&key, lang) {
                Some(Ok(r)) => {
                    let ctx = r.n_ctx.filter(|c| *c > 0).unwrap_or_else(|| server.request_context(&cfg.model, None));
                    (fim::managed_endpoint(&r), ctx, Some(guard))
                }
                Some(Err(e)) => {
                    if let Some(t) = fim::wait_error_text(&e, lang) {
                        self.ai.last_error = Some(t);
                    }
                    return;
                }
                None => {
                    self.ai.last_error = None;
                    self.ai.server_state = Some(fim::starting_text(&m.phase(&key).unwrap_or(Phase::Starting), lang));
                    self.ai.starting = Some((key, Some(due)));
                    return;
                }
            }
        } else {
            // Einmaliger Hinweis je Server, der nicht auf diesem Rechner läuft: bis zur Bestätigung geht nichts hinaus.
            if !fim::is_local(&server.url) {
                let origin = fim::origin(&server.url).unwrap_or_else(|| server.url.clone());
                if !cfg.hint_seen(&origin) {
                    self.ai.hint = Some((origin, fim::host_display(&server.url)));
                    return;
                }
            }
            let Ok(ep) = server.endpoint(lang) else { return };
            (ep, server.context_length(&cfg.model), None)
        };
        let budgets = ai::budgets(cfg.before_tokens, cfg.after_tokens, cfg.max_tokens, ctx);
        let api = cfg.api.resolve(server.kind);
        let num_ctx = (api == FimApi::Ollama).then(|| ai::ollama_ctx(budgets.0, budgets.1, budgets.2, ctx));
        let lo = head.saturating_sub(ai::chars_for(budgets.0));
        let hi = (head + ai::chars_for(budgets.1)).min(d.len_chars());
        let ask = Ask {
            ep,
            api,
            model: cfg.model.clone(),
            before: d.slice_string(lo..head),
            after: d.slice_string(head..hi),
            budgets,
            num_ctx,
            limits: cfg.limits(),
            path: e.path.clone(),
            exclude: cfg.exclude.clone(),
            gitignore: cfg.exclude_gitignored,
            data: self.smart.data_dir.clone(),
        };
        let follow = d.slice_string(head..(head + FOLLOW_CHARS).min(d.len_chars()));
        let rev = d.revision();
        let path = e.path.clone();
        let transport = self.ai.transport();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let c = cancel.clone();
        std::thread::spawn(move || {
            let out = run(transport.as_ref(), &ask, &c);
            // llama.cpp: Ende der Anfrage = Aktivität (der Leerlauf zählt ab hier).
            drop(guard);
            let _ = tx.send(out);
            repaint();
        });
        // Gezählt wird beim Start; eine ausgeschlossene Datei schickt nichts – das zeigt die Statusleiste.
        self.ai.stats.count(chrono::Local::now().date_naive());
        let sel = (cfg.server.clone(), cfg.model.clone());
        self.ai.job = Some(Job { doc: due.doc, group: g, at: head, rev, follow, path, cancel, rx, started: Instant::now(), sel });
    }
}

/// Hinweisleiste über dem Text: einmal je Server, der nicht auf diesem Rechner läuft.
pub(super) fn hint_bar(ui: &mut Ui, r: Rect, origin: &str, host: &str, lang: Lang, cmds: &mut Vec<Cmd>) {
    let u = style::ui();
    ui.painter().rect_filled(r, 0.0, u.warning.gamma_multiply(0.12));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(10.0, 2.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    if child.small_button(lang.t("KI-Vervollständigung aus", "Turn AI completion off")).clicked() {
        cmds.push(Cmd::AiOff);
    }
    if child.small_button(lang.t("Senden erlauben", "Allow sending")).on_hover_text(origin).clicked() {
        cmds.push(Cmd::AiAllowHost(origin.to_string()));
    }
    child.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let t = if lang == Lang::De {
            format!("KI-Vervollständigung: Der Inhalt der Datei (Ausschnitt um den Cursor) geht an {host}. Dieser Server läuft nicht auf diesem Rechner.")
        } else {
            format!("AI completion: the file content (an excerpt around the cursor) goes to {host}. This server does not run on this computer.")
        };
        ui.add(egui::Label::new(RichText::new(t).small()).truncate());
    });
}

/// Statusleiste: Chip „KI“ mit Modell, letzter Antwortzeit, Tokens je Vorschlag und Anfragen heute; Klick öffnet die
/// Einstellungen.
pub(super) fn status_chip(ui: &mut Ui, ed: &EditorUi, doc: u64, lang: Lang, cmds: &mut Vec<Cmd>) {
    if !ed.ai.on {
        return;
    }
    let (label, tip) = chip_text(&ed.ai, doc, lang);
    let r = ui.add(egui::Button::new(RichText::new(label).small().color(style::dim(ui))).frame(false)).on_hover_text(tip);
    if r.clicked() {
        cmds.push(Cmd::AiSettings);
    }
}

/// Beschriftung und Tooltip des Chips für `doc`. Ein ausgeschlossenes Dokument zeigt „KI –“ ohne den Fehler einer
/// anderen Datei (Klicktest 3.5.0: `.env` zeigte nach einem FIM-Fehler „KI ⚠“ samt dessen Text).
fn chip_text(a: &AiUi, doc: u64, lang: Lang) -> (&'static str, String) {
    let excluded = a.is_excluded(doc);
    let label = if a.busy() || a.starting() {
        lang.t("KI …", "AI …")
    } else if excluded {
        lang.t("KI –", "AI –")
    } else if a.last_error.is_some() {
        lang.t("KI ⚠", "AI ⚠")
    } else {
        lang.t("KI", "AI")
    };
    let dash = "–".to_string();
    let ms = a.stats.last_ms.map(|m| format!("{m} ms")).unwrap_or_else(|| dash.clone());
    let tok = a.stats.last_tokens.map(|t| t.to_string()).unwrap_or_else(|| dash.clone());
    let today = a.stats.today(chrono::Local::now().date_naive());
    let model = if a.model.is_empty() { dash.clone() } else { a.model.clone() };
    let mut tip = match lang {
        Lang::De => format!("KI-Vervollständigung\nModell: {model}\nLetzte Antwort: {ms}\nTokens je Vorschlag: {tok}\nAnfragen heute: {today}"),
        Lang::En => format!("AI completion\nModel: {model}\nLast response: {ms}\nTokens per suggestion: {tok}\nRequests today: {today}"),
    };
    if excluded {
        tip.push_str(lang.t("\nDiese Datei ist ausgeschlossen – es wird nichts gesendet.", "\nThis file is excluded – nothing is sent."));
    }
    if let Some(s) = &a.server_state {
        tip.push('\n');
        tip.push_str(s);
    }
    if let Some(e) = a.last_error.as_ref().filter(|_| !excluded) {
        tip.push('\n');
        tip.push_str(e);
    }
    (label, tip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ServerKind;
    use crate::llm::http::Method;
    use crate::llm::http::fake::{Canned, Fake};

    fn ask(path: Option<PathBuf>) -> Ask {
        Ask {
            ep: Endpoint::new(ServerKind::Ollama, "http://localhost:11434"),
            api: FimApi::Ollama,
            model: "coder".into(),
            before: "fn main() {\n    let x = ".into(),
            after: ";\n}\n".into(),
            budgets: (1500, 500, 128),
            num_ctx: Some(4096),
            limits: Limits { max_lines: 8, max_tokens: 128, stop_at_empty_line: true },
            path,
            exclude: ai::DEFAULT_EXCLUDE.iter().map(|s| s.to_string()).collect(),
            gitignore: true,
            data: None,
        }
    }

    fn no() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    #[test]
    fn run_asks_and_trims() {
        let t = Fake::default().with(Method::Post, "http://localhost:11434/api/generate", Canned::ok(r#"{"response":"42;\n\nmore","done":true,"eval_count":5}"#));
        assert_eq!(run(&t, &ask(None), &no()), Outcome::Text(Some("42".into()), Some(5)), "Rest der Zeile und Leerzeile fallen weg");
        let b = t.log()[0].body.clone().unwrap();
        assert_eq!(b["prompt"], "fn main() {\n    let x = ");
        assert_eq!(b["options"]["stop"], serde_json::json!(["\n\n"]));
        let t = Fake::default().with(Method::Post, "http://localhost:11434/api/generate", Canned::status(500, r#"{"error":"boom"}"#));
        assert!(matches!(run(&t, &ask(None), &no()), Outcome::Failed(LlmError::Status { code: 500, .. })));
    }

    /// Ausgeschlossene Dateien senden nie Inhalt: der Transport sieht keine Anfrage.
    #[test]
    fn excluded_files_send_nothing() {
        let t = Fake::default();
        let p = std::env::temp_dir().join("pd-ai-nowhere").join(".env");
        assert_eq!(run(&t, &ask(Some(p)), &no()), Outcome::Excluded);
        assert!(t.log().is_empty());
        let cancelled = Arc::new(AtomicBool::new(true));
        assert_eq!(run(&t, &ask(Some(PathBuf::from("x.rs"))), &cancelled), Outcome::Failed(LlmError::Cancelled));
        assert!(t.log().is_empty(), "abgebrochen: nichts gesendet");
    }

    /// Klicktest 3.5.0: Nach einem Fehler (z. B. Modell ohne FIM) zeigte `.env` weiter „KI ⚠“ mit dem Fehlertext. Der
    /// Ausschluss wird je sichtbarem Dokument ohne Anfrage geprüft und hat Vorrang.
    #[test]
    fn excluded_document_wins_over_an_old_error() {
        let dir = std::env::temp_dir().join(format!("pd-ai-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (env, code) = (dir.join(".env"), dir.join("main.rs"));
        std::fs::write(&env, "KEY=1\n").unwrap();
        std::fs::write(&code, "fn main() {}\n").unwrap();
        let mut ed = EditorUi::default();
        let c = cfg();
        let servers = vec![server("http://localhost:11434")];
        ed.ai.last_error = Some("FIM error".into());
        let tick_until = |ed: &mut EditorUi, ok: &dyn Fn(&EditorUi) -> bool| {
            let t0 = Instant::now();
            while !ok(ed) && t0.elapsed() < Duration::from_secs(10) {
                ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let rs = ed.open_path(&code, false);
        tick_until(&mut ed, &|ed| ed.ai.probed.contains_key(&rs));
        // Ergebnis der Prüfung abholen (nicht ausgeschlossen): Fehler bleibt sichtbar.
        for _ in 0..50 {
            ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!ed.ai.is_excluded(rs));
        let (label, tip) = chip_text(&ed.ai, rs, Lang::En);
        assert_eq!(label, "AI ⚠");
        assert!(tip.contains("FIM error"));
        // Wechsel nach `.env`: ohne Tippen und ohne Anfrage „ausgeschlossen“, der alte Fehler steht nicht im Tooltip.
        let e = ed.open_path(&env, false);
        tick_until(&mut ed, &|ed| ed.ai.is_excluded(e));
        assert!(ed.ai.is_excluded(e), "ausgeschlossen erkannt");
        let (label, tip) = chip_text(&ed.ai, e, Lang::En);
        assert_eq!(label, "AI –");
        assert!(tip.contains("excluded") && !tip.contains("FIM error"), "{tip}");
        assert!(!ed.ai.busy() && ed.ai.stats.today(chrono::Local::now().date_naive()) == 0, "nichts gesendet");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn server(url: &str) -> LlmServer {
        LlmServer { id: "s1".into(), url: url.into(), kind: ServerKind::Ollama, ..Default::default() }
    }

    fn cfg() -> AiSettings {
        AiSettings { enabled: true, server: "s1".into(), model: "coder".into(), delay_ms: 100, ..Default::default() }
    }

    /// Editor mit einem Dokument, Cursor am Ende der Zeile 1.
    fn editor(text: &str) -> (EditorUi, u64, u64) {
        let mut ed = EditorUi::default();
        let id = ed.new_untitled(Some(text));
        ed.docs.get_mut(&id).unwrap().ensure_loaded(&super::super::EditorPrefs::default());
        let g = ed.panes.focused;
        ed.goto_line(0, text.lines().next().unwrap_or("").chars().count());
        (ed, id, g)
    }

    fn wait_job(ed: &mut EditorUi, c: &AiSettings, servers: &[LlmServer]) {
        let t0 = Instant::now();
        while ed.ai.busy() && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
            ed.ai_tick(c, servers, Lang::En, Arc::new(|| {}));
        }
        assert!(!ed.ai.busy(), "Anfrage endet");
    }

    #[test]
    fn typing_pause_request_ghost_and_accept() {
        let (mut ed, id, g) = editor("let total = \nnext");
        let t = Arc::new(Fake::default().with(Method::Post, "http://localhost:11434/api/generate", Canned::ok(r#"{"response":"a + b;","done":true,"eval_count":4}"#)));
        ed.ai.set_transport(t.clone());
        let servers = vec![server("http://localhost:11434")];
        let c = cfg();
        assert_eq!(ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {})), None, "ohne Eingabe nichts");
        ed.ai_after_edit(id, g);
        // Vor Ablauf der Pause: noch nichts gesendet.
        assert!(ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {})).is_some());
        assert!(t.log().is_empty() && !ed.ai.busy());
        std::thread::sleep(Duration::from_millis(120));
        ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        assert!(ed.ai.busy(), "nach der Pause läuft die Anfrage");
        wait_job(&mut ed, &c, &servers);
        let gh = ed.ai.ghost.clone().expect("Vorschlag");
        assert_eq!((gh.text.as_str(), gh.at), ("a + b;", 12));
        assert_eq!((ed.ai.stats.last_tokens, ed.ai.stats.today(chrono::Local::now().date_naive())), (Some(4), 1));
        assert_eq!(ed.ai_ghost_for(g, id).map(|x| x.0), Some(12));
        // Strg+→: Wort für Wort, Tab: der Rest.
        assert!(ed.ai_accept(g, false));
        assert_eq!(ed.docs[&id].text().unwrap(), "let total = a\nnext");
        assert_eq!(ed.ai.ghost.as_ref().map(|x| x.text.as_str()), Some(" + b;"));
        assert!(ed.ai_accept(g, true));
        assert_eq!(ed.docs[&id].text().unwrap(), "let total = a + b;\nnext");
        assert!(ed.ai.ghost.is_none());
        assert!(!ed.ai_accept(g, true), "nichts mehr da");
    }

    #[test]
    fn next_key_cancels_and_esc_discards() {
        let (mut ed, id, g) = editor("x = \n");
        let mut slow = Canned::ok(r#"{"response":"1","done":true}"#);
        slow.chunks.insert(0, Vec::new());
        ed.ai.set_transport(Arc::new(Fake::default().with(Method::Post, "http://localhost:11434/api/generate", slow)));
        let servers = vec![server("http://localhost:11434")];
        let c = AiSettings { delay_ms: 100, ..cfg() };
        ed.ai.on = true;
        ed.ai_request_now(g);
        ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        assert!(ed.ai.busy());
        let cancel = ed.ai.job.as_ref().unwrap().cancel.clone();
        ed.ai_key_pressed();
        assert!(!ed.ai.busy() && cancel.load(Ordering::Relaxed), "die nächste Taste bricht ab");
        assert!(ed.ai.due.is_none());
        // Vorschlag von Hand setzen, Esc verwirft ihn.
        let rev = ed.docs[&id].doc.as_ref().unwrap().revision();
        ed.ai.ghost = Some(Ghost { doc: id, group: g, at: 4, rev, text: "1".into(), follow: "\n".into() });
        assert!(ed.ai_has_ghost(g));
        ed.ai_discard();
        assert!(!ed.ai_has_ghost(g));
    }

    #[test]
    fn no_request_with_popup_selection_or_mid_line() {
        let (mut ed, id, g) = editor("foo(bar)\n");
        let t = Arc::new(Fake::default());
        ed.ai.set_transport(t.clone());
        let servers = vec![server("http://localhost:11434")];
        let c = cfg();
        ed.ai.on = true;
        // Cursor mitten in der Zeile (vor „bar)“): von selbst nicht.
        ed.goto_line(0, 4);
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: false });
        ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        assert!(!ed.ai.busy());
        // Auswahl: nie, auch nicht von Hand.
        let rev = ed.docs[&id].doc.as_ref().unwrap().revision();
        if let Some(t) = ed.panes.groups.get_mut(&g).and_then(|x| x.active_tab_mut()) {
            let mut s = Selections::single(Selection::new(0, 3));
            s.rev = Some(rev);
            t.view.sels = Some(s);
        }
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: true });
        ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        assert!(!ed.ai.busy());
        // Popup der Vervollständigung offen: nie.
        ed.goto_line(0, 8);
        ed.smart.popup = Some(super::super::smart::Popup { doc: id, group: g, start: 8, items: vec![], shown: vec![], selected: 0, ticket: 0, waiting: true, incomplete: false, ..Default::default() });
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: true });
        ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        assert!(!ed.ai.busy());
        assert!(t.log().is_empty());
        // Aus: nichts, und ein fälliger Auftrag fällt weg.
        ed.smart.popup = None;
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: true });
        ed.ai_tick(&AiSettings { enabled: false, ..cfg() }, &servers, Lang::En, Arc::new(|| {}));
        assert!(!ed.ai.busy() && ed.ai.due.is_none());
    }

    #[test]
    fn remote_servers_wait_for_the_one_time_hint() {
        let (mut ed, id, g) = editor("x = \n");
        let t = Arc::new(Fake::default().with(Method::Post, "http://192.168.1.5:11434/api/generate", Canned::ok(r#"{"response":"1","done":true}"#)));
        ed.ai.set_transport(t.clone());
        let servers = vec![server("http://192.168.1.5:11434")];
        let mut c = cfg();
        ed.ai.on = true;
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: true });
        ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        assert!(!ed.ai.busy() && t.log().is_empty(), "vor dem Hinweis geht nichts hinaus");
        assert_eq!(ed.ai.hint.clone(), Some(("http://192.168.1.5:11434".into(), "192.168.1.5".into())));
        c.acknowledge("http://192.168.1.5:11434");
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: true });
        ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        assert!(ed.ai.hint.is_none());
        assert!(ed.ai.busy(), "nach der Bestätigung");
        wait_job(&mut ed, &c, &servers);
        assert_eq!(t.log().len(), 1);
    }

    #[test]
    fn typing_through_keeps_the_rest_and_other_edits_drop_it() {
        let (mut ed, id, g) = editor("x = \n");
        ed.ai.on = true;
        ed.ai.delay = Duration::from_millis(300);
        let rev = ed.docs[&id].doc.as_ref().unwrap().revision();
        ed.ai.ghost = Some(Ghost { doc: id, group: g, at: 4, rev, text: "foo()".into(), follow: "\n".into() });
        // „f“ tippen wie der Nutzer (Text ändern, Cursor dahinter).
        let type_char = |ed: &mut EditorUi, at: usize, s: &str| {
            let idx = ed.panes.groups[&g].active;
            let (Some(v), Some(e)) = ed.view_doc_mut(g, idx) else { panic!() };
            let d = e.doc.as_mut().unwrap();
            let mut sels = v.sels.clone().unwrap();
            d.sync(&mut sels);
            d.apply_edits(&mut sels, vec![TextEdit::insert(at, s)], EditOrigin::User).unwrap();
            let mut c = Selections::single(Selection::cursor(at + s.chars().count()));
            c.rev = Some(d.revision());
            v.sels = Some(c);
        };
        type_char(&mut ed, 4, "f");
        ed.ai_after_edit(id, g);
        assert_eq!(ed.ai.ghost.as_ref().map(|x| (x.at, x.text.as_str())), Some((5, "oo()")), "passt: Rest bleibt");
        assert!(ed.ai.due.is_none(), "keine neue Anfrage");
        type_char(&mut ed, 5, "x");
        ed.ai_after_edit(id, g);
        assert!(ed.ai.ghost.is_none(), "passt nicht: weg");
        assert!(ed.ai.due.is_some(), "neue Anfrage nach der Pause");
    }

    /// llama.cpp-Server, die Paneldeck startet (#404), mit Modellen (Name, GGUF-Datei, Port).
    fn llama_server(id: &str, models: &[(&str, &std::path::Path, u16)]) -> LlmServer {
        use crate::llm::config::LlmModel;
        use crate::llm::llamacpp::opts::LlamaOpts;
        let mut s = LlmServer { id: id.into(), name: "llama".into(), kind: ServerKind::LlamaCpp, ..Default::default() };
        for (name, file, port) in models {
            let mut o = LlamaOpts::with_file(&file.display().to_string());
            o.port = Some(*port);
            s.set_model_cfg(LlmModel { llamacpp: Some(o), ..LlmModel::named(name) });
        }
        s
    }

    /// Ticken, bis weder ein Server startet noch eine Anfrage läuft.
    fn settle(ed: &mut EditorUi, c: &AiSettings, servers: &[LlmServer]) {
        let t0 = Instant::now();
        while (ed.ai.starting() || ed.ai.busy()) && t0.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
            ed.ai_tick(c, servers, Lang::En, Arc::new(|| {}));
        }
        assert!(!ed.ai.starting() && !ed.ai.busy(), "fertig");
    }

    /// #397 mit llama.cpp (#404): Der erste Wunsch startet den Server, ohne die Oberfläche aufzuhalten und ohne
    /// Vorschlag; die Statusleiste zeigt den Zustand. Bereit, geht die aufgeschobene Anfrage an `/infill` auf seinem
    /// Port (Ersatz-Server, kein echter llama-server). Ein Chat mit demselben Modell nutzt denselben Prozess, und jede
    /// Vervollständigung zählt als Aktivität für den Leerlauf.
    #[test]
    fn managed_llama_server_starts_on_demand_then_answers() {
        use crate::llm::llamacpp::tests::{fake_exe, free_port, mgr, model_file};
        let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
        let m = mgr(exe, Default::default());
        let (mut ed, id, g) = editor("let total = \nnext");
        ed.ai.set_manager(m);
        ed.ai.set_transport(crate::llm::system_transport());
        let port = free_port();
        let servers = vec![llama_server("srv-ai-llama", &[("coder", &model_file("ai-llama", "slow-coder.gguf"), port)])];
        let c = AiSettings { server: "srv-ai-llama".into(), model: "coder".into(), ..cfg() };
        ed.ai.on = true;
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: false });
        let t0 = Instant::now();
        let again = ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        assert!(t0.elapsed() < Duration::from_millis(500), "der UI-Thread wartet nicht auf den Start");
        assert!(again.is_some(), "es wird wieder nachgesehen");
        assert!(ed.ai.starting() && !ed.ai.busy() && ed.ai.ghost.is_none(), "startet: noch keine Anfrage");
        assert!(ed.ai.server_state.as_deref().is_some_and(|s| s.starts_with("llama.cpp server: ")), "{:?}", ed.ai.server_state);
        let key = Key::new("srv-ai-llama", "coder");
        assert!(m.phase(&key).is_some_and(|p| p.active()), "Server startet bei Bedarf");
        settle(&mut ed, &c, &servers);
        assert_eq!((ed.ai.server_state.as_deref(), ed.ai.last_error.as_deref()), (None, None));
        let gh = ed.ai.ghost.clone().expect("Vorschlag nach dem Start");
        assert_eq!((gh.text.as_str(), gh.at), ("a + b", 12));
        assert_eq!(m.status(&key).unwrap().port, Some(port), "aktuelle Adresse des Prozesses");
        // Derselbe Server und dasselbe Modell im Chat: derselbe Prozess.
        let spec = lc::spec_for(&servers[0], "coder", Lang::En).unwrap();
        assert_eq!(m.request(spec, Why::Chat, false), Phase::Ready);
        assert_eq!(m.snapshot().len(), 1, "nur ein Server-Prozess");
        // Aktivität: eine weitere Vervollständigung setzt den Leerlauf zurück.
        std::thread::sleep(Duration::from_millis(400));
        let before = m.status(&key).unwrap().idle_left.expect("Leerlauf");
        ed.ai.ghost = None;
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: true });
        ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        assert!(ed.ai.busy() && !ed.ai.starting(), "bereit: die Anfrage geht gleich hinaus");
        settle(&mut ed, &c, &servers);
        let end = Instant::now() + Duration::from_secs(5);
        while m.status(&key).unwrap().busy > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let after = m.status(&key).unwrap().idle_left.expect("Leerlauf");
        assert!(after > before, "Leerlauf zählt ab der letzten Vervollständigung: {before:?} → {after:?}");
        assert!(ed.ai.ghost.is_some());
        m.stop_all();
        m.wait_all_stopped(Duration::from_secs(10));
    }

    /// Modell ohne FIM-Tokens: klare Meldung statt stiller Fehlschläge, danach fragt der Editor von selbst nicht mehr
    /// (das Kürzel schon); ein Modell ohne GGUF-Datei sagt, was fehlt, und startet nichts.
    #[test]
    fn managed_llama_without_fim_or_file_says_so() {
        use crate::llm::llamacpp::tests::{fake_exe, free_port, mgr, model_file};
        let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
        let m = mgr(exe, Default::default());
        let (mut ed, id, g) = editor("x = \n");
        ed.ai.set_manager(m);
        ed.ai.set_transport(crate::llm::system_transport());
        let servers = vec![llama_server("srv-ai-nofim", &[("gemma", &model_file("ai-nofim", "gemma-nofim.gguf"), free_port())])];
        let c = AiSettings { server: "srv-ai-nofim".into(), model: "gemma".into(), ..cfg() };
        ed.ai.on = true;
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: false });
        ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        settle(&mut ed, &c, &servers);
        assert_eq!(ed.ai.last_error, Some(fim::no_fim_text("gemma", Lang::En)));
        assert!(ed.ai.ghost.is_none());
        let sent = ed.ai.stats.today(chrono::Local::now().date_naive());
        assert_eq!(sent, 1);
        // Von selbst nicht mehr …
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: false });
        ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        assert!(!ed.ai.busy() && !ed.ai.starting());
        assert_eq!(ed.ai.stats.today(chrono::Local::now().date_naive()), sent, "nichts gesendet");
        assert_eq!(ed.ai.last_error, Some(fim::no_fim_text("gemma", Lang::En)));
        // … von Hand schon.
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: true });
        ed.ai_tick(&c, &servers, Lang::En, Arc::new(|| {}));
        assert!(ed.ai.busy());
        settle(&mut ed, &c, &servers);
        // Anderes Modell ohne GGUF-Datei: klarer Text, kein Start.
        let c2 = AiSettings { model: "nofile".into(), ..c.clone() };
        ed.ai.due = Some(Due { doc: id, group: g, at: Instant::now(), manual: false });
        ed.ai_tick(&c2, &servers, Lang::En, Arc::new(|| {}));
        assert!(!ed.ai.busy() && !ed.ai.starting());
        assert!(ed.ai.last_error.as_deref().is_some_and(|e| e.contains("No GGUF file")), "{:?}", ed.ai.last_error);
        assert!(m.phase(&Key::new("srv-ai-nofim", "nofile")).is_none());
        m.stop_all();
        m.wait_all_stopped(Duration::from_secs(10));
    }

    #[test]
    fn stats_count_per_day() {
        let mut s = Stats::default();
        let d1 = chrono::NaiveDate::from_ymd_opt(2026, 11, 28).unwrap();
        let d2 = d1.succ_opt().unwrap();
        s.count(d1);
        s.count(d1);
        assert_eq!(s.today(d1), 2);
        assert_eq!(s.today(d2), 0, "neuer Tag");
        s.count(d2);
        assert_eq!((s.today(d2), s.today(d1)), (1, 0));
    }
}
