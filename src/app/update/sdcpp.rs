//! „stable-diffusion.cpp installieren“ (#483, Entscheidung 19): lädt auf Klick genau die in `tools/sdcpp.json` gepinnten
//! Archive des offiziellen Releases (github.com/leejet/stable-diffusion.cpp), prüft ihren SHA-256 (der Pin ist der
//! `digest` der GitHub-API) und packt sie aus – unter Windows `cpu` + `vulkan` neben `paneldeck.exe` (wie die Komponente
//! des Full-Installers), unter Linux `cpu` + `vulkan` und unter macOS `metal` in den Datenordner
//! (`imagegen::program::install_root`; AppImage und `.app` sind schreibgeschützt). Die Pins sind in das Programm
//! eingebaut: es lädt nie etwas anderes und nie ohne Klick. Ist eine Komponente mit anderem Build installiert (z. B. nach
//! einem Lite-Update), heißt der Knopf „stable-diffusion.cpp aktualisieren“.
//!
//! Ablauf wie „llama.cpp installieren“: jede Variante nach `<variante>.new\` auspacken (ohne die Startskripte
//! `start-server.*`), prüfen (sd-server und sd-cli da), laufende sd-server beenden und keine neuen starten, dann tauschen
//! (`<variante>` → `<variante>.old\`, neu → `<variante>`; bei einem Fehler alles zurück); [`recover`] räumt nach einem
//! Abbruch auf. Unter Linux/macOS bekommen die Dateien den Modus 0755 (der ZIP-Leser setzt keine Modi).
//!
//! [`Job`] (Zustand, Fortschritt, Abbrechen) teilt sich der Knopf mit „CUDA für Bilder installieren“ (`super::cuda_pack_sd`).

use super::http;
use super::pack;
use super::sha256;
use crate::imagegen::program;
use crate::state::Lang;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

/// Die gepinnten Archive (dieselbe Datei, aus der `tools/sdcpp.py` die Komponente des Full-Pakets baut).
const PINS: &str = include_str!("../../../tools/sdcpp.json");
/// Nur Archive dieses Releases (die Host-Prüfung in `http::fetch` gilt zusätzlich).
const URL_PREFIX: &str = "https://github.com/leejet/stable-diffusion.cpp/releases/download/";
/// Größtes Archiv, das geladen wird (die gepinnten sind 20–51 MB).
pub const MAX_ASSET: u64 = 256 << 20;
/// Höchstens so viel ausgepackt bzw. so viele Einträge je Archiv.
pub const MAX_UNPACKED: u64 = 1 << 30;
pub const MAX_ENTRIES: u64 = 500;

/// Ein gepinntes Archiv für diese Plattform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedAsset {
    /// Zielordner in `sdcpp/` (`cpu`, `vulkan`, `metal`).
    pub variant: &'static str,
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: [u8; 32],
}

/// Gepinnter Build und seine Archive für eine Plattform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pins {
    pub build: String,
    pub assets: Vec<PinnedAsset>,
}

/// Plattform-Kennung wie in `other_assets[].platform`. Das Release von stable-diffusion.cpp hat nur Builds für Windows x64,
/// Linux x86_64 und macOS arm64 (Apple Silicon): auf anderen Prozessoren (Intel-Mac, Linux arm64) gibt es keinen Pin und
/// damit keinen Knopf.
pub fn platform() -> &'static str {
    if cfg!(all(windows, target_arch = "x86_64")) {
        "windows"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux"
    } else {
        "unsupported"
    }
}

/// `tools/sdcpp.json` lesen: Windows = `variants` `cpu`/`vulkan`, Linux = `other_assets` `linux-cpu`/`linux-vulkan`, macOS =
/// `macos-metal`. Jeder Eintrag braucht Name, Adresse des Releases, Größe und SHA-256.
pub fn parse_pins(text: &str, platform: &str) -> Result<Pins, String> {
    let v: serde_json::Value = serde_json::from_str(crate::state::strip_bom(text)).map_err(|e| format!("sdcpp.json: {e}"))?;
    let build = v["build"].as_str().filter(|b| !b.is_empty() && b.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).ok_or("sdcpp.json: build")?.to_string();
    let wanted: &[(&str, &str, &'static str)] = match platform {
        "windows" => &[("variants", "cpu", program::CPU_DIR), ("variants", "vulkan", program::VULKAN_DIR)],
        "linux" => &[("other_assets", "linux-cpu", program::CPU_DIR), ("other_assets", "linux-vulkan", program::VULKAN_DIR)],
        "macos" => &[("other_assets", "macos-metal", program::METAL_DIR)],
        p => return Err(format!("sdcpp.json: no build for {p}")),
    };
    let mut assets = Vec::new();
    for (list, name, variant) in wanted {
        let e = v[*list].as_array().and_then(|a| a.iter().find(|x| x["name"].as_str() == Some(name))).ok_or_else(|| format!("sdcpp.json: {name} missing"))?;
        let s = |k: &str| e[k].as_str().unwrap_or("").to_string();
        let (asset, url) = (s("asset"), s("url"));
        let size = e["size"].as_u64().filter(|n| *n > 0 && *n <= MAX_ASSET).ok_or_else(|| format!("sdcpp.json: {name}: size"))?;
        let sha = sha256::parse_hex(&s("sha256")).ok_or_else(|| format!("sdcpp.json: {name}: sha256"))?;
        let ok_name = !asset.is_empty() && asset.ends_with(".zip") && !asset.contains(['/', '\\']);
        if !ok_name || url != format!("{URL_PREFIX}{build}/{asset}") || !super::release::allowed_url(&url) {
            return Err(format!("sdcpp.json: {name}: url"));
        }
        assets.push(PinnedAsset { variant, name: asset, url, size, sha256: sha });
    }
    Ok(Pins { build, assets })
}

/// Die eingebauten Pins dieser Plattform.
pub fn pins() -> Result<Pins, String> {
    parse_pins(PINS, platform())
}

/// Wie steht die Komponente zum eingebauten Pin?
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Kein Grund-Build (CPU/Vulkan bzw. Metal): „installieren“.
    Missing,
    /// Anderer Build installiert (z. B. älter nach einem Lite-Update): „aktualisieren“.
    Outdated { have: String },
    /// Gepinnter Build (oder ein Build ohne `sdcpp.json`, z. B. selbst ausgepackt: nichts anbieten).
    Current,
}

pub fn status(inst: &program::Installed, pinned: &str) -> Status {
    if inst.base_missing() {
        return Status::Missing;
    }
    match &inst.build {
        Some(b) if b != pinned => Status::Outdated { have: b.clone() },
        _ => Status::Current,
    }
}

/// Unter Linux/macOS: ausführbar machen (der ZIP-Leser setzt keine Modi).
fn make_executable(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten() {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                make_executable(&p)?;
            } else if e.file_type().is_ok_and(|t| t.is_file()) {
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("{}: {e}", p.display()))?;
            }
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Startskripte des Archivs (`start-server.bat`/`.sh`) nicht auspacken: Paneldeck startet sd-server selbst.
fn skip_entry(rel: &str) -> bool {
    rel.rsplit('/').next().is_some_and(|n| n.to_ascii_lowercase().starts_with("start-server"))
}

/// Geladene, geprüfte Archive in `root` (`…/sdcpp`) einsetzen. `files` = (Archiv, Datei); `build` landet in `sdcpp.json`.
/// Liefert die Zahl der ausgepackten Dateien. Laufende sd-server beendet [`install_guarded`].
pub fn install(root: &Path, files: &[(PinnedAsset, PathBuf)], build: &str) -> Result<usize, String> {
    let _g = pack::swap_lock();
    std::fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let need: u64 = files.iter().map(|(a, _)| a.size.saturating_mul(4)).sum();
    pack::ensure_space(root, need.min(MAX_UNPACKED * 2).saturating_add(64 << 20))?;
    let clean = || {
        for (a, _) in files {
            let _ = std::fs::remove_dir_all(pack::sibling(&root.join(a.variant), "new"));
        }
    };
    clean();
    let mut n = 0;
    for (a, path) in files {
        let new = pack::sibling(&root.join(a.variant), "new");
        let res = (|| {
            let f = pack::open_verified(path, &a.sha256)?;
            let src = super::zip::FileSource::new(f).map_err(|e| e.to_string())?;
            std::fs::create_dir_all(&new).map_err(|e| e.to_string())?;
            let k = super::zip::extract_tree_filtered(&src, "", &new, MAX_UNPACKED, MAX_ENTRIES, &skip_entry)?;
            for exe in [program::server_name(), program::cli_name()] {
                if !new.join(exe).is_file() {
                    return Err(format!("{exe} missing"));
                }
            }
            make_executable(&new)?;
            Ok(k)
        })();
        match res {
            Ok(k) => n += k,
            Err(e) => {
                clean();
                return Err(format!("{}: {e}", a.name));
            }
        }
    }
    let rels: Vec<PathBuf> = files.iter().map(|(a, _)| PathBuf::from(a.variant)).collect();
    if let Err(e) = pack::swap_dirs(root, &rels, "stable-diffusion.cpp") {
        clean();
        return Err(e);
    }
    for r in &rels {
        let _ = std::fs::remove_dir_all(pack::sibling(&root.join(r), "old"));
    }
    // Herkunft für die Anzeige und den Vergleich mit dem Pin; der Marker des Full-Pakets passt nicht mehr
    let variants: Vec<&str> = files.iter().map(|(a, _)| a.variant).collect();
    let info = serde_json::json!({ "format": 1, "build": build, "source": "download", "variants": variants });
    crate::state::write_atomic(&root.join(program::BUNDLE_INFO), format!("{info:#}\n").as_bytes()).map_err(|e| format!("{}: {e}", program::BUNDLE_INFO))?;
    let _ = std::fs::remove_file(root.join(".content-sha256"));
    Ok(n)
}

/// Wie [`install`]; vorher enden die sd-server (Paneldeck wartet auf ihr Ende), solange starten keine neuen.
pub fn install_guarded(root: &Path, files: &[(PinnedAsset, PathBuf)], build: &str) -> Result<usize, String> {
    let m = crate::imagegen::server::manager();
    m.hold_starts(true);
    if m.unload_now(crate::llm::llamacpp::manager::StopReason::Settings) > 0 {
        m.wait_all_stopped(std::time::Duration::from_secs(10));
    }
    let r = install(root, files, build);
    m.hold_starts(false);
    r
}

/// Nach einem Abbruch mitten im Tausch (beim Start, im Hintergrund): fehlt eine Variante, kommt sie aus `<variante>.old\`
/// zurück; `<variante>.new\` und Reste gehen. Gilt auch für `cuda` (CUDA-Paket für Bilder).
pub fn recover(root: &Path) -> bool {
    let _g = pack::swap_lock();
    let mut restored = false;
    for v in [program::CPU_DIR, program::VULKAN_DIR, program::METAL_DIR, program::PACK_DIR] {
        let cur = root.join(v);
        let (new, old) = (pack::sibling(&cur, "new"), pack::sibling(&cur, "old"));
        if std::fs::symlink_metadata(&cur).is_err() && old.is_dir() && std::fs::rename(&old, &cur).is_ok() {
            restored = true;
        }
        let _ = std::fs::remove_dir_all(&new);
        if cur.exists() {
            let _ = std::fs::remove_dir_all(&old);
        }
    }
    restored
}

/// Archive laden (je in einen frischen Download-Ordner, gegen den Pin geprüft) und mit `swap` einsetzen.
#[allow(clippy::too_many_arguments)]
fn fetch_and_install(t: &dyn http::Transport, pins: &Pins, dl_root: &Path, lang: Lang, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, Option<u64>), swap: &dyn Fn(&[(PinnedAsset, PathBuf)]) -> Result<usize, String>) -> Result<usize, String> {
    let dir = super::fresh_download_dir(dl_root).map_err(|e| format!("{} ({}: {e})", lang.t("Download konnte nicht gespeichert werden", "Could not save the download"), dl_root.display()))?;
    let total: u64 = pins.assets.iter().map(|a| a.size).sum();
    let res = (|| {
        pack::ensure_space(&dir, total.saturating_add(16 << 20))?;
        let mut files = Vec::new();
        let mut offset = 0u64;
        for a in &pins.assets {
            let path = dir.join(&a.name);
            let mut p = |d: u64, _: Option<u64>| progress(offset + d, Some(total));
            super::fetch_to_file(t, &a.url, a.size, &path, &a.sha256, lang, cancel, &mut p)?;
            offset += a.size;
            files.push((a.clone(), path));
        }
        swap(&files)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    if cancel.load(Ordering::Relaxed) && res.is_err() {
        return Err(lang.t("Abgebrochen.", "Cancelled.").into());
    }
    res
}

/// Zustand eines Knopfs („stable-diffusion.cpp installieren“, „CUDA für Bilder installieren“; je einer im Prozess).
#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    Idle,
    Running,
    /// Fertig: Meldung, ok.
    Done(String, bool),
}

pub struct Job {
    state: Mutex<JobState>,
    pub(super) cancel: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    /// Zählt fertige Läufe (die Anzeige sieht danach neu nach).
    finished: AtomicU64,
}

static JOB: Job = Job::new();

/// Der Knopf „stable-diffusion.cpp installieren“.
pub fn job() -> &'static Job {
    &JOB
}

impl Job {
    pub(super) const fn new() -> Job {
        Job { state: Mutex::new(JobState::Idle), cancel: AtomicBool::new(false), done: AtomicU64::new(0), total: AtomicU64::new(0), finished: AtomicU64::new(0) }
    }

    pub fn state(&self) -> JobState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn finished(&self) -> u64 {
        self.finished.load(Ordering::Relaxed)
    }

    pub(super) fn progress(&self) -> (u64, u64) {
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed))
    }

    /// Fertig-Meldung zurücknehmen, wenn die Komponente (wieder) fehlt: dann zeigt die Anzeige wieder den Knopf.
    pub fn reset_done(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*s, JobState::Done(_, true)) {
            *s = JobState::Idle;
        }
    }

    /// `work` im Hintergrund ausführen (Ergebnis = Erfolgsmeldung bzw. Fehler, dem `fail` vorangestellt wird). Nicht während
    /// einer Update-Installation (das Setup ersetzt dieselben Ordner).
    pub(super) fn run(&'static self, ctx: &eframe::egui::Context, busy: &'static str, fail: &'static str, work: impl FnOnce(&AtomicBool, &mut dyn FnMut(u64, Option<u64>)) -> Result<String, String> + Send + 'static) {
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if *s == JobState::Running {
                return;
            }
            if super::llama::update_busy() {
                *s = JobState::Done(busy.into(), false);
                return;
            }
            *s = JobState::Running;
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
        self.total.store(0, Ordering::Relaxed);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut progress = |d: u64, tot: Option<u64>| {
                self.done.store(d, Ordering::Relaxed);
                if let Some(t) = tot {
                    self.total.store(t, Ordering::Relaxed);
                }
                ctx.request_repaint();
            };
            let st = match work(&self.cancel, &mut progress) {
                Ok(m) => JobState::Done(m, true),
                Err(e) => JobState::Done(format!("{fail}: {e}"), false),
            };
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = st;
            self.finished.fetch_add(1, Ordering::Relaxed);
            ctx.request_repaint();
        });
    }

    /// Fortschritt, Ergebnis bzw. Knopf. `label` = Text des Knopfs (`None` = nur einen laufenden oder eben fertigen Lauf zeigen).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ui(&'static self, ui: &mut eframe::egui::Ui, lang: Lang, label: Option<&str>, tip: &str, loading: &str, installing: &str, busy_text: &'static str, start: &dyn Fn(&eframe::egui::Context)) {
        use eframe::egui::{Color32, RichText};
        let busy = super::llama::update_busy();
        match self.state() {
            JobState::Running => {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    let (d, t) = self.progress();
                    let mb = |b: u64| format!("{:.0} MB", b as f64 / (1u64 << 20) as f64);
                    let text = if t > 0 && d < t {
                        format!("{loading} {} / {}", mb(d), mb(t))
                    } else if d > 0 {
                        installing.to_string()
                    } else {
                        lang.t("Verbinde mit GitHub …", "Connecting to GitHub …").to_string()
                    };
                    ui.label(RichText::new(text).small());
                    if ui.small_button(lang.t("Abbrechen", "Cancel")).clicked() {
                        self.cancel.store(true, Ordering::Relaxed);
                    }
                });
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
            }
            JobState::Done(text, ok) => {
                ui.label(RichText::new(text).small().color(if ok { Color32::from_rgb(0x50, 0xb0, 0x60) } else { Color32::LIGHT_RED }));
                if !ok && label.is_some() && ui.add_enabled(!busy, eframe::egui::Button::new(lang.t("Erneut versuchen", "Try again")).small()).on_hover_text(tip).on_disabled_hover_text(busy_text).clicked() {
                    start(ui.ctx());
                }
            }
            JobState::Idle => {
                if let Some(l) = label {
                    if ui.add_enabled(!busy, eframe::egui::Button::new(l)).on_hover_text(tip).on_disabled_hover_text(busy_text).clicked() {
                        start(ui.ctx());
                    }
                }
            }
        }
    }
}

fn busy_text(lang: Lang) -> &'static str {
    lang.t("Gerade wird ein Update installiert – stable-diffusion.cpp lässt sich danach installieren.", "An update is being installed – stable-diffusion.cpp can be installed afterwards.")
}

/// Download und Installation im Hintergrund starten.
pub fn start(lang: Lang, ctx: &eframe::egui::Context) {
    job().run(ctx, busy_text(lang), lang.t("stable-diffusion.cpp nicht installiert", "stable-diffusion.cpp not installed"), move |cancel, progress| {
        let pins = pins()?;
        let root = program::install_root().ok_or("no program folder")?;
        let t = http::system_transport().map_err(|e| e.text(lang))?;
        let build = pins.build.clone();
        let n = fetch_and_install(t.as_ref(), &pins, &super::downloads_root(), lang, cancel, progress, &|files| install_guarded(&root, files, &build))?;
        Ok(format!("{} {build} ({n} {})", lang.t("stable-diffusion.cpp ist installiert:", "stable-diffusion.cpp is installed:"), lang.t("Dateien", "files")))
    });
}

/// Knopf „stable-diffusion.cpp installieren“ bzw. „… aktualisieren“ mit Fortschritt und Ergebnis (alle Plattformen).
/// `status` = [`status`] der Komponente (`Current` = nur einen laufenden oder eben fertigen Lauf zeigen).
pub fn install_ui(ui: &mut eframe::egui::Ui, lang: Lang, st: &Status) {
    let Ok(p) = pins() else { return };
    let total_mb = p.assets.iter().map(|a| a.size).sum::<u64>() >> 20;
    let label = match st {
        Status::Missing => Some(match lang {
            Lang::De => format!("stable-diffusion.cpp installieren (Download etwa {total_mb} MB)"),
            Lang::En => format!("Install stable-diffusion.cpp (download about {total_mb} MB)"),
        }),
        Status::Outdated { have } => Some(match lang {
            Lang::De => format!("stable-diffusion.cpp aktualisieren ({have} → {}, etwa {total_mb} MB)", p.build),
            Lang::En => format!("Update stable-diffusion.cpp ({have} → {}, about {total_mb} MB)", p.build),
        }),
        Status::Current => None,
    };
    let where_ = if cfg!(windows) { lang.t("neben Paneldeck (Ordner sdcpp)", "next to Paneldeck (folder sdcpp)") } else { lang.t("in den Datenordner von Paneldeck (Ordner sdcpp)", "into the data folder of Paneldeck (folder sdcpp)") };
    let files = p.assets.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
    let tip = match lang {
        Lang::De => format!("Lädt genau die in Paneldeck festgelegten Archive von stable-diffusion.cpp {} aus dem offiziellen GitHub-Release (github.com/leejet/stable-diffusion.cpp: {files}), prüft ihre SHA-256-Prüfsummen und packt sie {where_} aus. Laufende Bildmodelle werden dafür kurz entladen. Keine Modelle, keine Admin-Rechte.", p.build),
        Lang::En => format!("Downloads exactly the archives of stable-diffusion.cpp {} fixed in Paneldeck from the official GitHub release (github.com/leejet/stable-diffusion.cpp: {files}), checks their SHA-256 checksums and unpacks them {where_}. Loaded image models are unloaded briefly for that. No models, no admin rights.", p.build),
    };
    job().ui(ui, lang, label.as_deref(), &tip, lang.t("stable-diffusion.cpp wird geladen …", "Downloading stable-diffusion.cpp …"), lang.t("stable-diffusion.cpp wird installiert …", "Installing stable-diffusion.cpp …"), busy_text(lang), &|ctx| start(lang, ctx));
}

#[cfg(test)]
mod tests {
    use super::super::http::fake::{Canned, Fake};
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("paneldeck-test-sdinst-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn archive(server: &[u8]) -> Vec<u8> {
        let files: Vec<(&str, &[u8], bool)> = vec![(program::server_name(), server, true), (program::cli_name(), &b"cli"[..], true), ("ggml.dll", &b"g"[..], true), ("stable-diffusion.cpp.txt", &b"MIT"[..], true), ("start-server.bat", &b"x"[..], false), ("start-server.sh", &b"x"[..], false)];
        super::super::zip::tests::make_zip(&files)
    }

    fn asset(variant: &'static str, data: &[u8]) -> PinnedAsset {
        PinnedAsset { variant, name: format!("sd-{variant}.zip"), url: format!("{URL_PREFIX}master-1-abc/sd-{variant}.zip"), size: data.len() as u64, sha256: sha256::digest(data) }
    }

    #[test]
    fn built_in_pins_are_complete_for_every_platform() {
        for (plat, variants) in [("windows", vec!["cpu", "vulkan"]), ("linux", vec!["cpu", "vulkan"]), ("macos", vec!["metal"])] {
            let p = parse_pins(PINS, plat).unwrap();
            assert!(p.build.starts_with("master-"), "{plat}");
            assert_eq!(p.assets.iter().map(|a| a.variant).collect::<Vec<_>>(), variants, "{plat}");
            for a in &p.assets {
                assert!(a.url.starts_with(URL_PREFIX) && a.url.ends_with(&a.name), "{}", a.url);
                assert!(a.size > 1 << 20 && a.size <= MAX_ASSET);
            }
        }
        // Intel-Mac, Linux arm64: kein Build im Release, also kein Knopf
        assert_eq!(pins().is_ok(), platform() != "unsupported");
        assert!(parse_pins(PINS, "unsupported").is_err());
        // nichts anderes als das Release von leejet, nur mit Prüfsumme
        let good = r#"{"build":"master-1-abc","variants":[{"name":"cpu","asset":"a.zip","url":"https://github.com/leejet/stable-diffusion.cpp/releases/download/master-1-abc/a.zip","size":10,"sha256":"7f19e922fc5d0648b80db506397c6652e36d4eb1bef9564dc43fa270799d0827"},{"name":"vulkan","asset":"b.zip","url":"https://github.com/leejet/stable-diffusion.cpp/releases/download/master-1-abc/b.zip","size":10,"sha256":"7f19e922fc5d0648b80db506397c6652e36d4eb1bef9564dc43fa270799d0827"}]}"#;
        assert!(parse_pins(good, "windows").is_ok());
        for (from, to) in [("https://github.com/leejet/stable-diffusion.cpp/releases/download/master-1-abc/a.zip", "https://evil.example/a.zip"), ("\"size\":10,", "\"size\":0,"), ("7f19e922fc5d0648b80db506397c6652e36d4eb1bef9564dc43fa270799d0827\"},{", "xyz\"},{"), ("\"master-1-abc\",\"variants", "\"../x\",\"variants")] {
            assert!(parse_pins(&good.replacen(from, to, 1), "windows").is_err(), "{to}");
        }
        assert!(parse_pins(good, "linux").is_err(), "Linux-Archive fehlen");
    }

    #[test]
    fn status_follows_the_pin() {
        let mut i = program::Installed::default();
        assert_eq!(status(&i, "master-2"), Status::Missing);
        i.variants = vec!["cuda12".into()];
        assert_eq!(status(&i, "master-2"), Status::Missing, "nur ein eigener CUDA-Build");
        i.variants.push("cpu".into());
        assert_eq!(status(&i, "master-2"), Status::Current, "ohne sdcpp.json nichts anbieten");
        i.build = Some("master-1".into());
        assert_eq!(status(&i, "master-2"), Status::Outdated { have: "master-1".into() });
        assert_eq!(status(&i, "master-1"), Status::Current);
    }

    #[test]
    fn install_swaps_variants_skips_scripts_and_keeps_cuda_folders() {
        let d = tmp("install");
        let root = d.join("sdcpp");
        std::fs::create_dir_all(root.join("cuda12")).unwrap();
        std::fs::write(root.join("cuda12").join(program::server_name()), b"own").unwrap();
        std::fs::create_dir_all(root.join("cpu")).unwrap();
        std::fs::write(root.join("cpu").join(program::server_name()), b"old").unwrap();
        std::fs::write(root.join(".content-sha256"), b"x").unwrap();
        let (zc, zv) = (archive(b"S-cpu"), archive(b"S-vk"));
        let (pc, pv) = (d.join("c.zip"), d.join("v.zip"));
        std::fs::write(&pc, &zc).unwrap();
        std::fs::write(&pv, &zv).unwrap();
        let files = vec![(asset("cpu", &zc), pc.clone()), (asset("vulkan", &zv), pv.clone())];
        let n = install(&root, &files, "master-9-x").unwrap();
        assert_eq!(n, 8, "je 4 Dateien, ohne Startskripte");
        assert_eq!(std::fs::read(root.join("cpu").join(program::server_name())).unwrap(), b"S-cpu");
        assert_eq!(std::fs::read(root.join("vulkan").join(program::server_name())).unwrap(), b"S-vk");
        assert!(!root.join("cpu").join("start-server.bat").exists());
        assert_eq!(std::fs::read(root.join("cuda12").join(program::server_name())).unwrap(), b"own", "CUDA-Ordner unberührt");
        assert!(!root.join(".content-sha256").exists());
        let i = program::installed_in(std::slice::from_ref(&root));
        assert_eq!(i.build.as_deref(), Some("master-9-x"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(root.join("cpu").join(program::server_name())).unwrap().permissions().mode() & 0o777, 0o755);
        }
        // falsche Prüfsumme bzw. Archiv ohne sd-cli: abgelehnt, der bisherige Stand bleibt
        let mut bad = asset("cpu", &zc);
        bad.sha256 = [0; 32];
        assert!(install(&root, &[(bad, pc.clone())], "master-10").is_err());
        let no_cli = super::super::zip::tests::make_zip(&[(program::server_name(), &b"S3"[..], true)]);
        std::fs::write(&pc, &no_cli).unwrap();
        let e = install(&root, &[(asset("cpu", &no_cli), pc.clone())], "master-10").unwrap_err();
        assert!(e.contains(program::cli_name()), "{e}");
        assert_eq!(std::fs::read(root.join("cpu").join(program::server_name())).unwrap(), b"S-cpu");
        assert!(!root.join("cpu.new").exists() && !root.join("cpu.old").exists());
        assert_eq!(program::installed_in(std::slice::from_ref(&root)).build.as_deref(), Some("master-9-x"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn recover_brings_back_an_interrupted_swap() {
        let d = tmp("recover");
        let root = d.join("sdcpp");
        std::fs::create_dir_all(root.join("vulkan.old")).unwrap();
        std::fs::write(root.join("vulkan.old").join(program::server_name()), b"old").unwrap();
        std::fs::create_dir_all(root.join("vulkan.new")).unwrap();
        std::fs::create_dir_all(root.join("cuda.new")).unwrap();
        assert!(recover(&root));
        assert_eq!(std::fs::read(root.join("vulkan").join(program::server_name())).unwrap(), b"old");
        assert!(!root.join("vulkan.new").exists() && !root.join("vulkan.old").exists() && !root.join("cuda.new").exists());
        assert!(!recover(&root));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn download_checks_every_pinned_archive() {
        let d = tmp("fetch");
        let (zc, zv) = (archive(b"A"), archive(b"B"));
        let pins = Pins { build: "master-1-abc".into(), assets: vec![asset("cpu", &zc), asset("vulkan", &zv)] };
        let cancel = AtomicBool::new(false);
        let t = Fake::default().with(&pins.assets[0].url, Canned::ok(zc.clone())).with(&pins.assets[1].url, Canned::ok(zv.clone()));
        let got = Mutex::new(Vec::new());
        let mut last = (0, 0);
        let n = fetch_and_install(&t, &pins, &d, Lang::En, &cancel, &mut |a, b| last = (a, b.unwrap_or(0)), &|files| {
            *got.lock().unwrap() = files.iter().map(|(a, p)| (a.variant, std::fs::read(p).unwrap())).collect();
            Ok(8)
        })
        .unwrap();
        assert_eq!(n, 8);
        assert_eq!(*got.lock().unwrap(), vec![("cpu", zc.clone()), ("vulkan", zv.clone())]);
        let total = (zc.len() + zv.len()) as u64;
        assert_eq!(last, (total, total), "Fortschritt über beide Archive");
        // ein Archiv passt nicht zum Pin: nichts wird eingesetzt
        let t = Fake::default().with(&pins.assets[0].url, Canned::ok(zc.clone())).with(&pins.assets[1].url, Canned::ok(zc.clone()));
        let e = fetch_and_install(&t, &pins, &d, Lang::En, &cancel, &mut |_, _| {}, &|_| panic!("kein Tausch")).unwrap_err();
        assert!(e.contains("Checksum") || e.contains("checksum") || e.contains("size"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
