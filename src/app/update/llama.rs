//! llama.cpp-Komponente (#404) aus dem Release der installierten Version: Knopf „llama.cpp installieren“ (Einstellungen →
//! Modelle und der Hinweis „llama-server nicht gefunden“, nur Windows) und Auffrischen beim Selbst-Update des portablen ZIPs.
//!
//! Quelle ist immer `paneldeck-<v>-windows-x64.zip` desselben Releases (Adresse fest auf dieses Repository und das Tag der
//! Version, wie beim Programm-Update), geprüft gegen `SHA256SUMS.txt`. Ausgepackt wird nur `paneldeck-<v>/llamacpp/` (sichere
//! Pfade, Grenzen, ZIP64 wie beim Sprachpaket), und zwar ohne die CUDA-Ordner: `cuda12\`, `cuda13\` (alles, was mit `cuda`
//! beginnt) füllt der Nutzer selbst; sie werden nie gelöscht, verschoben oder überschrieben. Der Inhalts-Hash (Zeile
//! `# paneldeck-llamacpp-content-sha256 <hex>` in `SHA256SUMS.txt`, `tools/llamacpp.py content-hash`) läuft über die Zeilen
//! `<sha256>  <pfad>` aller Dateien unter `llamacpp/` ohne CUDA-Ordner und ohne Markerdateien; die Markerdatei
//! `llamacpp\.content-sha256` merkt sich den des installierten Stands. Das Selbst-Update (nur portabel; der Installer nimmt
//! eine installierte Komponente selbst mit) frischt llama.cpp nur auf, wenn es schon installiert ist und sich dieser Hash
//! geändert hat – nie ungefragt neu.
//!
//! Tausch: Auspacken nach `llamacpp.new\`, Inhalts-Hash nachrechnen, laufende verwaltete Server der Komponente beenden (neue
//! starten solange nicht), dann je Eintrag oben in `llamacpp\` (außer CUDA-Ordnern) alt → `llamacpp.old\`, neu → `llamacpp\`
//! (bei einem Fehler zurück); [`recover`] beim Start holt nach einem Abbruch den alten Stand zurück.

use super::http;
use super::pack::{self, Need, Want};
use super::release;
use super::version::Version;
use crate::llm::llamacpp::program;
use crate::state::Lang;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Markerdatei mit dem Inhalts-Hash des installierten Stands (wie beim Sprachpaket).
pub const CONTENT_FILE: &str = pack::CONTENT_FILE;
/// Höchstens so viel ausgepackt bzw. so viele Einträge (Komponente ≈ 150 MB, mit Reserve).
pub const MAX_UNPACKED: u64 = 1 << 30;
pub const MAX_ENTRIES: u64 = 10_000;
/// Einträge oben in `llamacpp\`, die zur Komponente gehören (auch wenn ein neuer Stand sie nicht mehr hat).
const MANAGED: [&str; 4] = [program::CPU_DIR, program::VULKAN_DIR, program::BUNDLE_INFO, "LICENSES.txt"];
/// Programm in den Builds der Komponente (sie ist immer ein Windows-Build, auch wenn die Tests anderswo laufen).
const SERVER_EXE: &str = "llama-server.exe";

/// Ordner der Komponente neben der .exe.
pub fn bundle_dir(exe: &Path) -> Option<PathBuf> {
    exe.parent().map(|d| d.join(program::BUNDLE_DIR))
}

/// Liegt `rel` (relativ zu `llamacpp/`, mit `/`) in einem CUDA-Ordner des Nutzers (erster Teil beginnt mit `cuda`)?
pub fn is_cuda(rel: &str) -> bool {
    rel.split('/').next().is_some_and(|f| f.to_ascii_lowercase().starts_with("cuda"))
}

fn skip_in_hash(rel: &str) -> bool {
    rel == CONTENT_FILE || rel == ".source-sha256" || is_cuda(rel)
}

/// Inhalts-Hash eines `llamacpp`-Ordners (ohne CUDA-Ordner und Markerdateien; Format wie `pack::content_hash`).
pub fn content_hash(dir: &Path) -> std::io::Result<[u8; 32]> {
    pack::content_hash_filtered(dir, &skip_in_hash)
}

/// Ist die Komponente installiert (CPU- oder Vulkan-Build neben der .exe; ein selbst gefüllter CUDA-Ordner zählt nicht)?
/// Plattenzugriff: nur im Hintergrund.
pub fn installed(exe: &Path) -> bool {
    bundle_dir(exe).is_some_and(|d| [program::CPU_DIR, program::VULKAN_DIR].iter().any(|v| d.join(v).join(SERVER_EXE).is_file()))
}

/// Muss die Komponente ersetzt werden? `name` = portables ZIP, `content` = Inhalts-Hash aus `SHA256SUMS.txt`.
pub fn needed(exe: &Path, name: &str, sums: &[([u8; 32], String)], content: Option<[u8; 32]>) -> Need {
    if !installed(exe) {
        return Need::NotInstalled;
    }
    let Some(dir) = bundle_dir(exe) else { return Need::NotInstalled };
    let (Some(zip), Some(content)) = (release::expected_hash(sums, name), content) else { return Need::NoChecksum };
    let have = std::fs::read_to_string(dir.join(CONTENT_FILE)).ok().and_then(|s| super::sha256::parse_hex(s.trim()));
    if have == Some(content) { Need::Current } else { Need::Update(Want { zip, content }) }
}

/// Einträge oben in einem Ordner (ohne CUDA-Ordner), sortiert; die Markerdatei zuletzt (sie gilt erst, wenn alles da ist).
fn top_names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !is_cuda(n)).collect()).unwrap_or_default();
    v.sort_by_key(|n| (n == CONTENT_FILE, n.clone()));
    v
}

/// Neuen Stand aus `new` nach `dir` bringen: je Eintrag der Komponente alt → `old`, neu → `dir`; bei einem Fehler alles
/// zurück. CUDA-Ordner und fremde Einträge in `dir` bleiben, wo sie sind.
fn swap_children(dir: &Path, new: &Path, old: &Path) -> Result<(), String> {
    let incoming = top_names(new);
    let mut outgoing: Vec<String> = MANAGED.iter().map(|s| s.to_string()).chain(incoming.iter().cloned()).chain([CONTENT_FILE.to_string()]).filter(|n| !is_cuda(n)).collect();
    outgoing.sort();
    outgoing.dedup();
    outgoing.retain(|n| std::fs::symlink_metadata(dir.join(n)).is_ok());
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let _ = std::fs::remove_dir_all(old);
    std::fs::create_dir_all(old).map_err(|e| format!("{}: {e}", old.display()))?;
    let undo = |moved_in: &[String], moved_out: &[String]| {
        for n in moved_in {
            let _ = pack::rename_retry(&dir.join(n), &new.join(n));
        }
        for n in moved_out {
            let _ = pack::rename_retry(&old.join(n), &dir.join(n));
        }
    };
    let mut moved_out = Vec::new();
    for n in &outgoing {
        if let Err(e) = pack::rename_retry(&dir.join(n), &old.join(n)) {
            undo(&[], &moved_out);
            return Err(format!("llama.cpp in use? {n}: {e}"));
        }
        moved_out.push(n.clone());
    }
    let mut moved_in = Vec::new();
    for n in &incoming {
        if let Err(e) = pack::rename_retry(&new.join(n), &dir.join(n)) {
            undo(&moved_in, &moved_out);
            return Err(format!("{n}: {e}"));
        }
        moved_in.push(n.clone());
    }
    Ok(())
}

/// Komponente aus dem geladenen portablen ZIP installieren bzw. ersetzen (Prüfsumme, nur `paneldeck-<v>/llamacpp/` ohne
/// CUDA-Ordner auspacken, Inhalts-Hash nachrechnen, Tausch). Laufende Server beendet [`install_guarded`]. Liefert die Zahl
/// der Dateien.
pub fn install(exe: &Path, zip_file: &Path, want: &Want, v: &Version) -> Result<usize, String> {
    let _g = pack::swap_lock();
    let file = pack::open_verified(zip_file, &want.zip).map_err(|e| format!("llama.cpp: {e}"))?;
    install_locked(exe, file, &want.content, v)
}

/// Wie [`install`], aus einem schon geprüften, gesperrten Handle des ZIPs (H23: das Full-ZIP wird nicht erneut gehasht). Der
/// Aufrufer hält [`pack::swap_lock`].
fn install_locked(exe: &Path, file: std::fs::File, content: &[u8; 32], v: &Version) -> Result<usize, String> {
    let src = super::zip::FileSource::new(file).map_err(|e| e.to_string())?;
    let dir = bundle_dir(exe).ok_or("no program folder")?;
    let prefix = format!("paneldeck-{v}/{}/", program::BUNDLE_DIR);
    // W7: Platz nach dem, was wirklich ausgepackt wird (nicht nach der Größe des ganzen, evtl. großen Archivs)
    let (_, size) = super::zip::tree_size(&src, &prefix, &is_cuda).map_err(|e| format!("llama.cpp: {e}"))?;
    if let Some(p) = exe.parent() {
        pack::ensure_space(p, size.min(MAX_UNPACKED).saturating_add(64 << 20)).map_err(|e| format!("llama.cpp: {e}"))?;
    }
    let (new, old) = (pack::sibling(&dir, "new"), pack::sibling(&dir, "old"));
    let _ = std::fs::remove_dir_all(&new);
    let n = super::zip::extract_tree_filtered(&src, &prefix, &new, MAX_UNPACKED, MAX_ENTRIES, &is_cuda).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&new);
    })?;
    drop(src);
    let fail = |e: String| {
        let _ = std::fs::remove_dir_all(&new);
        Err(e)
    };
    if ![program::CPU_DIR, program::VULKAN_DIR].iter().any(|d| new.join(d).join(SERVER_EXE).is_file()) {
        return fail("llama.cpp: no llama-server in the archive".into());
    }
    if content_hash(&new).ok().as_ref() != Some(content) {
        return fail("llama.cpp: content checksum mismatch".into());
    }
    if let Err(e) = std::fs::write(new.join(CONTENT_FILE), super::sha256::hex(content)) {
        return fail(e.to_string());
    }
    if let Err(e) = swap_children(&dir, &new, &old) {
        return fail(e);
    }
    let _ = std::fs::remove_dir_all(&new);
    // ein eben beendeter Server kann Dateien im alten Stand noch offen haben: Aufräumen darf scheitern (Start, Deinstallation)
    let _ = std::fs::remove_dir_all(&old);
    Ok(n)
}

/// Wie [`install`]; vorher die verwalteten Server der Komponente beenden (und auf ihr Ende warten), während des Tauschs
/// keine neuen starten (sie warten in der Warteschlange und starten danach).
pub fn install_guarded(exe: &Path, zip_file: &Path, want: &Want, v: &Version) -> Result<usize, String> {
    let _hold = Hold::stop_bundled();
    install(exe, zip_file, want, v)
}

/// Wie [`install_guarded`], aus dem schon geprüften, gesperrten Handle des ZIPs (H23: beim Update aus dem Full-ZIP nicht erneut
/// hashen; `content` = erwarteter Inhalts-Hash).
pub fn install_guarded_from(exe: &Path, file: std::fs::File, content: &[u8; 32], v: &Version) -> Result<usize, String> {
    let _hold = Hold::stop_bundled();
    let _g = pack::swap_lock();
    install_locked(exe, file, content, v)
}

/// Läuft gerade eine Installation des Selbst-Updates (bzw. ein Setup, auf das Paneldeck nicht mehr wartet)? Solange ist der
/// Knopf „llama.cpp installieren“ gesperrt (G12): das stille Setup ersetzt `llamacpp\cpu|vulkan` ohne die Sperre des Tauschs.
static UPDATE_BUSY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn update_busy() -> bool {
    UPDATE_BUSY.load(Ordering::SeqCst) > 0
}

/// Markiert eine laufende Update-Installation, solange der Wert lebt (zählt, mehrere dürfen sich überlappen).
pub struct UpdateBusy(());

impl UpdateBusy {
    #[allow(clippy::new_without_default)]
    pub fn new() -> UpdateBusy {
        UPDATE_BUSY.fetch_add(1, Ordering::SeqCst);
        UpdateBusy(())
    }
}

impl Drop for UpdateBusy {
    fn drop(&mut self) {
        UPDATE_BUSY.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Startsperre für verwaltete llama.cpp-Server, solange der Wert lebt; beim Anlegen werden laufende Server der Komponente
/// beendet und ihr Ende abgewartet (höchstens 10 s). Für den Tausch hier und für das stille Setup, das `llamacpp\cpu|vulkan`
/// ersetzt (W3). Mehrere Sperren zählen (G12): Starts gehen erst wieder, wenn die letzte endet. Nicht im UI-Thread anlegen.
pub struct Hold(&'static crate::llm::llamacpp::manager::Manager);

impl Hold {
    pub fn stop_bundled() -> Hold {
        let m = crate::llm::llamacpp::manager::manager();
        m.hold_starts(true);
        if m.stop_bundled() > 0 {
            m.wait_all_stopped(std::time::Duration::from_secs(10));
        }
        Hold(m)
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.hold_starts(false);
    }
}

/// Nach einem Abbruch mitten im Tausch (beim Start, im Hintergrund): Einträge aus `llamacpp.old\`, die in `llamacpp\` fehlen,
/// zurückholen (dann gilt der Inhalts-Hash nicht mehr: die Markerdatei geht, das nächste Update ersetzt die Komponente),
/// `llamacpp.new\` und Reste löschen. Ebenso die Zwischenstände des Installers (G14: `llamacpp\cpu.new|old`,
/// `llamacpp\vulkan.new|old`, `llamacpp.json.new`, `LICENSES.txt.new`). Liefert, ob etwas zurückgeholt wurde.
pub fn recover(exe: &Path) -> bool {
    let Some(dir) = bundle_dir(exe) else { return false };
    let _g = pack::swap_lock();
    let mut restored = recover_setup(&dir);
    let (new, old) = (pack::sibling(&dir, "new"), pack::sibling(&dir, "old"));
    let _ = std::fs::remove_dir_all(&new);
    if !old.is_dir() {
        if restored {
            let _ = std::fs::remove_file(dir.join(CONTENT_FILE));
        }
        return restored;
    }
    let mut kept = false;
    for n in top_names(&old) {
        if std::fs::symlink_metadata(dir.join(&n)).is_ok() {
            continue;
        }
        let _ = std::fs::create_dir_all(&dir);
        if std::fs::rename(old.join(&n), dir.join(&n)).is_ok() {
            restored = true;
        } else {
            kept = true;
        }
    }
    if restored {
        let _ = std::fs::remove_file(dir.join(CONTENT_FILE));
    }
    if !kept {
        let _ = std::fs::remove_dir_all(&old);
    }
    restored
}

/// Reste eines abgebrochenen Installer-Tauschs (G14, `installer/paneldeck.nsi`, SecLlama) in `llamacpp\`: fehlt ein Build-Ordner,
/// kommt `<ordner>.old` zurück; `<ordner>.new` (halb ausgepackt) und ein übriges `<ordner>.old` gehen. Nie ein CUDA-Ordner.
fn recover_setup(dir: &Path) -> bool {
    let mut restored = false;
    for sub in [program::CPU_DIR, program::VULKAN_DIR] {
        let (cur, new, old) = (dir.join(sub), dir.join(format!("{sub}.new")), dir.join(format!("{sub}.old")));
        if std::fs::symlink_metadata(&cur).is_err() && old.join(SERVER_EXE).is_file() && std::fs::rename(&old, &cur).is_ok() {
            restored = true;
        }
        let _ = std::fs::remove_dir_all(&new);
        // die einzige Kopie nie löschen (Zurückbenennen gescheitert)
        if cur.is_dir() {
            let _ = std::fs::remove_dir_all(&old);
        }
    }
    for f in [program::BUNDLE_INFO, "LICENSES.txt"] {
        let (cur, new) = (dir.join(f), dir.join(format!("{f}.new")));
        if new.is_file() && !cur.exists() {
            restored |= std::fs::rename(&new, &cur).is_ok();
        }
        let _ = std::fs::remove_file(&new);
    }
    restored
}

/// Komponente aus dem Release der Version `v` laden und installieren (Knopf). `root` = Ordner der Downloads.
#[allow(clippy::too_many_arguments)]
fn fetch_and_install(t: &dyn http::Transport, v: &Version, root: &Path, lang: Lang, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, Option<u64>), swap: &dyn Fn(&Path, &Want) -> Result<usize, String>) -> Result<usize, String> {
    let name = release::zip_name(v);
    let base = format!("{}v{v}/", release::DOWNLOAD_PREFIX);
    let text = http::fetch_bytes(t, &format!("{base}{}", release::SUMS_NAME), "application/octet-stream", release::MAX_SUMS, cancel).map_err(|e| match e {
        http::FetchError::Status(404) => format!("{} ({v})", lang.t("Für diese Version gibt es kein Release mit llama.cpp", "There is no release with llama.cpp for this version")),
        e => format!("{} ({}): {}", lang.t("Prüfsummen-Datei nicht geladen", "Could not load the checksum file"), release::SUMS_NAME, e.text(lang)),
    })?;
    let text = String::from_utf8_lossy(&text);
    let sums = release::parse_sums(&text);
    let zip = release::expected_hash(&sums, &name).ok_or_else(|| format!("{} ({}: {name})", lang.t("Die Prüfsummen-Datei enthält keine Prüfsumme für diese Datei", "The checksum file has no checksum for this file"), release::SUMS_NAME))?;
    let content = release::parse_content_hash(&text, release::LLAMA_HASH_KEY)
        .ok_or_else(|| lang.t("Die Prüfsummen-Datei dieses Releases nennt keinen Inhalts-Hash für llama.cpp (Release vor 3.5.0?).", "The checksum file of this release has no content checksum for llama.cpp (release before 3.5.0?).").to_string())?;
    let dir = super::fresh_download_dir(root).map_err(|e| format!("{} ({}: {e})", lang.t("Download konnte nicht gespeichert werden", "Could not save the download"), root.display()))?;
    let path = dir.join(&name);
    // ZIP (≈ 80 MB) plus ausgepackte Komponente
    if let Err(e) = pack::ensure_space(&dir, 512 << 20) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    let res = super::fetch_to_file(t, &format!("{base}{name}"), release::MAX_ASSET, &path, &zip, lang, cancel, progress).and_then(|()| swap(&path, &Want { zip, content }));
    let _ = std::fs::remove_dir_all(&dir);
    if cancel.load(Ordering::Relaxed) && res.is_err() {
        return Err(lang.t("Abgebrochen.", "Cancelled.").into());
    }
    res
}

/// Zustand des Knopfs „llama.cpp installieren“ (einer für den ganzen Prozess: er erscheint an mehreren Stellen).
#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    Idle,
    Running,
    /// Fertig: Text der Meldung, ok.
    Done(String, bool),
}

pub struct Job {
    state: Mutex<JobState>,
    cancel: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    /// Zählt fertige Läufe (die Einstellungen suchen danach neu).
    finished: AtomicU64,
}

pub fn job() -> &'static Job {
    static J: OnceLock<Job> = OnceLock::new();
    J.get_or_init(|| Job { state: Mutex::new(JobState::Idle), cancel: AtomicBool::new(false), done: AtomicU64::new(0), total: AtomicU64::new(0), finished: AtomicU64::new(0) })
}

impl Job {
    pub fn state(&self) -> JobState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn finished(&self) -> u64 {
        self.finished.load(Ordering::Relaxed)
    }

    /// Die Komponente fehlt (wieder), z. B. nach dem Löschen von `llamacpp\cpu|vulkan`: eine alte Erfolgsmeldung gilt
    /// nicht mehr, der Knopf erscheint wieder (Klicktest 3.5.0: die grüne Meldung blieb bis zum Neustart stehen).
    pub fn component_missing(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*s, JobState::Done(_, true)) {
            *s = JobState::Idle;
        }
    }

    fn progress(&self) -> (u64, u64) {
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed))
    }

    /// Im Hintergrund laden und installieren (aus dem Release der laufenden Version).
    pub fn start(&'static self, lang: Lang, ctx: &eframe::egui::Context) {
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if *s == JobState::Running {
                return;
            }
            // G12: nicht gleichzeitig mit der Installation eines Updates (das Setup ersetzt dieselben Ordner)
            if update_busy() {
                *s = JobState::Done(busy_text(lang).into(), false);
                return;
            }
            *s = JobState::Running;
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
        self.total.store(0, Ordering::Relaxed);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let res = (|| {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let t = http::system_transport().map_err(|e| e.text(lang))?;
                let mut progress = |d: u64, tot: Option<u64>| {
                    self.done.store(d, Ordering::Relaxed);
                    if let Some(t) = tot {
                        self.total.store(t, Ordering::Relaxed);
                    }
                    ctx.request_repaint();
                };
                fetch_and_install(t.as_ref(), &Version::current(), &super::downloads_root(), lang, &self.cancel, &mut progress, &|p, w| install_guarded(&exe, p, w, &Version::current()))
            })();
            let st = match res {
                Ok(n) => JobState::Done(format!("{} ({n} {})", lang.t("llama.cpp ist installiert", "llama.cpp is installed"), lang.t("Dateien", "files")), true),
                Err(e) => JobState::Done(format!("{}: {e}", lang.t("llama.cpp nicht installiert", "llama.cpp not installed")), false),
            };
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = st;
            self.finished.fetch_add(1, Ordering::Relaxed);
            ctx.request_repaint();
        });
    }
}

/// Knopf „llama.cpp installieren“ samt Fortschritt und Ergebnis (nur Windows; sonst nichts). `show_button` = die Komponente
/// fehlt (sonst nur ein laufender bzw. eben beendeter Vorgang).
pub fn install_ui(ui: &mut eframe::egui::Ui, lang: Lang, show_button: bool) {
    use eframe::egui::{Color32, RichText};
    if !cfg!(windows) {
        return;
    }
    let j = job();
    let st = j.state();
    let busy = update_busy();
    if busy && matches!(st, JobState::Idle | JobState::Done(_, false)) && show_button {
        // der Zustand ändert sich ohne eigenes Ereignis: nachsehen, wann der Knopf wieder geht
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    }
    let tip = lang.t(
        "Lädt das portable ZIP dieser Paneldeck-Version (paneldeck-<Version>-windows-x64.zip, etwa 80 MB) aus ihrem GitHub-Release, prüft es gegen SHA256SUMS.txt und packt nur den Ordner llamacpp\\ (CPU- und Vulkan-Build von llama-server) neben Paneldeck aus. CUDA-Ordner (llamacpp\\cuda12, llamacpp\\cuda13) bleiben unberührt; laufende llama.cpp-Server der Komponente enden dafür kurz.",
        "Downloads the portable ZIP of this Paneldeck version (paneldeck-<version>-windows-x64.zip, about 80 MB) from its GitHub release, checks it against SHA256SUMS.txt and unpacks only the folder llamacpp\\ (CPU and Vulkan build of llama-server) next to Paneldeck. CUDA folders (llamacpp\\cuda12, llamacpp\\cuda13) are left alone; running llama.cpp servers of the component stop briefly for that.",
    );
    match st {
        JobState::Running => {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                let (d, t) = j.progress();
                let mb = |b: u64| format!("{:.1} MB", b as f64 / (1u64 << 20) as f64);
                let text = if t > 0 && d < t {
                    format!("{} {} / {}", lang.t("llama.cpp wird geladen …", "Downloading llama.cpp …"), mb(d), mb(t))
                } else if d > 0 {
                    lang.t("llama.cpp wird installiert …", "Installing llama.cpp …").to_string()
                } else {
                    lang.t("Verbinde mit GitHub …", "Connecting to GitHub …").to_string()
                };
                ui.label(RichText::new(text).small());
                if ui.small_button(lang.t("Abbrechen", "Cancel")).clicked() {
                    j.cancel.store(true, Ordering::Relaxed);
                }
            });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        }
        JobState::Done(text, ok) => {
            ui.label(RichText::new(text).small().color(if ok { Color32::from_rgb(0x50, 0xb0, 0x60) } else { Color32::LIGHT_RED }));
            if !ok && show_button && ui.add_enabled(!busy, eframe::egui::Button::new(lang.t("Erneut versuchen", "Try again")).small()).on_hover_text(tip).on_disabled_hover_text(busy_text(lang)).clicked() {
                j.start(lang, ui.ctx());
            }
        }
        JobState::Idle => {
            if show_button && ui.add_enabled(!busy, eframe::egui::Button::new(lang.t("llama.cpp installieren (Download etwa 80 MB)", "Install llama.cpp (download about 80 MB)"))).on_hover_text(tip).on_disabled_hover_text(busy_text(lang)).clicked() {
                j.start(lang, ui.ctx());
            }
        }
    }
}

fn busy_text(lang: Lang) -> &'static str {
    lang.t("Gerade wird ein Update installiert – llama.cpp lässt sich danach installieren.", "An update is being installed – llama.cpp can be installed afterwards.")
}

#[cfg(test)]
mod tests {
    use super::super::http::fake::{Canned, Fake};
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("paneldeck-test-llama-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app")).unwrap();
        d
    }

    /// Portables ZIP mit llama.cpp (Programm, CPU-/Vulkan-Build, Info, Lizenzen, leere CUDA-Ordner wie package.sh).
    fn llama_zip(v: &Version, server: &[u8]) -> Vec<u8> {
        let p = |s: &str| format!("paneldeck-{v}/{s}");
        let names = [p("paneldeck.exe"), p("llamacpp/cpu/llama-server.exe"), p("llamacpp/cpu/ggml.dll"), p("llamacpp/vulkan/llama-server.exe"), p("llamacpp/llamacpp.json"), p("llamacpp/LICENSES.txt"), p("llamacpp/cuda12/"), p("llamacpp/cuda13/")];
        let data: [&[u8]; 8] = [b"MZ", server, b"dll", server, br#"{"build":"b1"}"#, b"lic", b"", b""];
        let files: Vec<(&str, &[u8], bool)> = names.iter().zip(data).map(|(n, d)| (n.as_str(), d, true)).collect();
        super::super::zip::tests::make_zip(&files)
    }

    /// Inhalts-Hash, den `llama_zip(v, server)` haben muss – von Hand aus denselben Dateien.
    fn expected_content(server: &[u8]) -> [u8; 32] {
        let mut files: Vec<(&str, &[u8])> = vec![("LICENSES.txt", b"lic"), ("cpu/ggml.dll", b"dll"), ("cpu/llama-server.exe", server), ("llamacpp.json", br#"{"build":"b1"}"#), ("vulkan/llama-server.exe", server)];
        files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        let text: String = files.iter().map(|(r, d)| format!("{}  {r}\n", super::super::sha256::hex(&super::super::sha256::digest(d)))).collect();
        super::super::sha256::digest(text.as_bytes())
    }

    /// Klicktest 3.5.0: Nach dem Löschen von `llamacpp\cpu|vulkan` blieb „llama.cpp ist installiert“ stehen, der Knopf kam
    /// erst nach einem Neustart wieder. Fehlt die Komponente, fällt nur eine Erfolgsmeldung weg.
    #[test]
    fn missing_component_drops_an_old_success() {
        let j = Job { state: Mutex::new(JobState::Done("ok".into(), true)), cancel: AtomicBool::new(false), done: AtomicU64::new(0), total: AtomicU64::new(0), finished: AtomicU64::new(1) };
        j.component_missing();
        assert_eq!(j.state(), JobState::Idle, "Knopf statt alter Meldung");
        for keep in [JobState::Running, JobState::Done("kaputt".into(), false), JobState::Idle] {
            *j.state.lock().unwrap() = keep.clone();
            j.component_missing();
            assert_eq!(j.state(), keep, "laufend bzw. Fehler (mit „Erneut versuchen“) bleiben");
        }
    }

    #[test]
    fn content_hash_leaves_out_cuda_folders_and_markers() {
        let d = tmp("hash");
        let l = d.join("llamacpp");
        for (rel, data) in [("cpu/llama-server.exe", &b"S"[..]), ("cpu/ggml.dll", b"dll"), ("vulkan/llama-server.exe", b"S"), ("llamacpp.json", br#"{"build":"b1"}"#), ("LICENSES.txt", b"lic")] {
            let p = l.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, data).unwrap();
        }
        let h = content_hash(&l).unwrap();
        assert_eq!(h, expected_content(b"S"));
        // dieselben Dateien mit `tools/llamacpp.py content-hash` gerechnet (gleiches Verfahren in Python und Rust)
        assert_eq!(super::super::sha256::hex(&h), "7d45e831ad1f76083d89c72c3ce166de7d6076b1addc2196673b9af77243f75a");
        // Dateien des Nutzers in CUDA-Ordnern (auch künftige wie cuda14, groß geschrieben) und die Marker zählen nicht
        for c in ["cuda12", "cuda13", "CUDA14"] {
            std::fs::create_dir_all(l.join(c)).unwrap();
            std::fs::write(l.join(c).join("llama-server.exe"), b"own").unwrap();
        }
        std::fs::write(l.join(CONTENT_FILE), b"x").unwrap();
        assert_eq!(content_hash(&l).unwrap(), h);
        // ein Ordner, der nur so ähnlich heißt, zählt
        std::fs::create_dir_all(l.join("cpu").join("cuda")).unwrap();
        std::fs::write(l.join("cpu").join("cuda").join("x"), b"1").unwrap();
        assert_ne!(content_hash(&l).unwrap(), h);
        assert!(is_cuda("cuda12/x.dll") && is_cuda("Cuda13") && !is_cuda("cpu/cuda/x") && !is_cuda("vulkan"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn install_unpacks_only_llamacpp_and_keeps_cuda_folders() {
        let d = tmp("inst");
        let app = d.join("app");
        let exe = app.join("paneldeck.exe");
        std::fs::write(&exe, b"old exe").unwrap();
        let v = Version::new(9, 1, 0);
        let zip = llama_zip(&v, b"server-1");
        let want = Want { zip: super::super::sha256::digest(&zip), content: expected_content(b"server-1") };
        let zf = d.join("p.zip");
        std::fs::write(&zf, &zip).unwrap();
        // CUDA-Build des Nutzers und eine eigene Datei liegen schon da
        std::fs::create_dir_all(app.join("llamacpp").join("cuda12")).unwrap();
        std::fs::write(app.join("llamacpp").join("cuda12").join("llama-server.exe"), b"cuda").unwrap();
        std::fs::write(app.join("llamacpp").join("notes.txt"), b"mine").unwrap();
        assert!(!installed(&exe), "ein CUDA-Ordner allein ist keine Komponente");
        let sums = vec![(want.zip, release::zip_name(&v))];
        assert_eq!(needed(&exe, &release::zip_name(&v), &sums, Some(want.content)), Need::NotInstalled, "Self-Update installiert nie neu");
        // falsche Prüfsumme bzw. manipulierter Inhalt: abgelehnt, nichts liegen gelassen
        assert!(install(&exe, &zf, &Want { zip: [0; 32], content: want.content }, &v).is_err());
        assert!(install(&exe, &zf, &Want { zip: want.zip, content: [9; 32] }, &v).unwrap_err().contains("content checksum"));
        assert!(!app.join("llamacpp.new").exists() && !app.join("llamacpp").join("cpu").exists());
        assert_eq!(install(&exe, &zf, &want, &v).unwrap(), 5);
        let l = app.join("llamacpp");
        assert_eq!(std::fs::read(l.join("cpu").join("llama-server.exe")).unwrap(), b"server-1");
        assert!(l.join("vulkan").join("llama-server.exe").is_file() && l.join("LICENSES.txt").is_file());
        assert_eq!(std::fs::read(l.join("cuda12").join("llama-server.exe")).unwrap(), b"cuda", "CUDA-Ordner unberührt");
        assert_eq!(std::fs::read(l.join("notes.txt")).unwrap(), b"mine", "fremde Datei bleibt");
        assert!(!l.join("cuda13").exists(), "leere CUDA-Ordner aus dem ZIP werden nicht angelegt");
        assert_eq!(std::fs::read(&exe).unwrap(), b"old exe", "nur llamacpp/ wird ausgepackt");
        assert!(!app.join("paneldeck-9.1.0").exists() && !app.join("llamacpp.new").exists() && !app.join("llamacpp.old").exists());
        assert!(installed(&exe));
        assert_eq!(std::fs::read_to_string(l.join(CONTENT_FILE)).unwrap(), super::super::sha256::hex(&want.content), "Marker");
        assert_eq!(needed(&exe, &release::zip_name(&v), &sums, Some(want.content)), Need::Current, "gleicher Inhalt: nichts tun");
        assert_eq!(needed(&exe, &release::zip_name(&v), &[], Some(want.content)), Need::NoChecksum);
        assert_eq!(needed(&exe, &release::zip_name(&v), &sums, None), Need::NoChecksum);
        // neuer Build: ersetzt, ein alter Eintrag der Komponente, den der neue Stand nicht mehr hat, geht mit
        std::fs::write(l.join("cpu").join("stale.dll"), b"x").unwrap();
        let zip2 = llama_zip(&v, b"server-2");
        let want2 = Want { zip: super::super::sha256::digest(&zip2), content: expected_content(b"server-2") };
        assert_eq!(needed(&exe, &release::zip_name(&v), &[(want2.zip, release::zip_name(&v))], Some(want2.content)), Need::Update(want2));
        std::fs::write(&zf, &zip2).unwrap();
        install(&exe, &zf, &want2, &v).unwrap();
        assert_eq!(std::fs::read(l.join("vulkan").join("llama-server.exe")).unwrap(), b"server-2");
        assert!(!l.join("cpu").join("stale.dll").exists());
        assert_eq!(std::fs::read(l.join("cuda12").join("llama-server.exe")).unwrap(), b"cuda");
        assert_eq!(std::fs::read(l.join("notes.txt")).unwrap(), b"mine");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn install_refuses_malicious_archives() {
        let d = tmp("evil");
        let app = d.join("app");
        let exe = app.join("paneldeck.exe");
        let v = Version::new(9, 1, 0);
        std::fs::create_dir_all(app.join("llamacpp").join("cpu")).unwrap();
        std::fs::write(app.join("llamacpp").join("cpu").join("llama-server.exe"), b"good").unwrap();
        let p = |s: &str| format!("paneldeck-{v}/llamacpp/{s}");
        for (i, bad) in ["../../evil.exe", "cpu/../../evil.exe", "cpu/NUL", "cpu/x.dll.", "cpu/a:b", "cuda12/../../../evil.dll", "/abs.exe", "cpu\\..\\evil.exe"].iter().enumerate() {
            let (a, b) = (p("cpu/llama-server.exe"), p(bad));
            let zip = super::super::zip::tests::make_zip(&[(a.as_str(), b"S", false), (b.as_str(), b"evil", false)]);
            let zf = d.join(format!("e{i}.zip"));
            std::fs::write(&zf, &zip).unwrap();
            let r = install(&exe, &zf, &Want { zip: super::super::sha256::digest(&zip), content: [0; 32] }, &v);
            assert!(r.as_ref().is_err_and(|e| e.contains("unsafe path")), "{bad}: {r:?}");
            assert!(!d.join("evil.exe").exists() && !app.join("evil.exe").exists() && !d.join("evil.dll").exists());
            assert_eq!(std::fs::read(app.join("llamacpp").join("cpu").join("llama-server.exe")).unwrap(), b"good", "alter Stand bleibt");
            assert!(!app.join("llamacpp.new").exists());
        }
        // Archiv ohne llama-server: abgelehnt
        let a = p("LICENSES.txt");
        let zip = super::super::zip::tests::make_zip(&[(a.as_str(), b"lic", false)]);
        let zf = d.join("none.zip");
        std::fs::write(&zf, &zip).unwrap();
        assert!(install(&exe, &zf, &Want { zip: super::super::sha256::digest(&zip), content: [0; 32] }, &v).unwrap_err().contains("no llama-server"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn recover_brings_back_an_interrupted_swap() {
        let d = tmp("rec");
        let app = d.join("app");
        let exe = app.join("paneldeck.exe");
        let (l, old, new) = (app.join("llamacpp"), app.join("llamacpp.old"), app.join("llamacpp.new"));
        // Abbruch nach dem Wegräumen von cpu\ und der Markerdatei, vulkan\ schon neu
        std::fs::create_dir_all(old.join("cpu")).unwrap();
        std::fs::write(old.join("cpu").join("llama-server.exe"), b"old").unwrap();
        std::fs::write(old.join(CONTENT_FILE), b"aa").unwrap();
        std::fs::create_dir_all(old.join("vulkan")).unwrap();
        std::fs::create_dir_all(l.join("vulkan")).unwrap();
        std::fs::write(l.join("vulkan").join("llama-server.exe"), b"new").unwrap();
        std::fs::create_dir_all(l.join("cuda12")).unwrap();
        std::fs::write(l.join("cuda12").join("x.dll"), b"cuda").unwrap();
        std::fs::create_dir_all(new.join("cpu")).unwrap();
        assert!(recover(&exe));
        assert_eq!(std::fs::read(l.join("cpu").join("llama-server.exe")).unwrap(), b"old");
        assert_eq!(std::fs::read(l.join("vulkan").join("llama-server.exe")).unwrap(), b"new", "schon getauschte Einträge bleiben");
        assert!(!l.join(CONTENT_FILE).exists(), "gemischter Stand: der Inhalts-Hash gilt nicht mehr");
        assert_eq!(std::fs::read(l.join("cuda12").join("x.dll")).unwrap(), b"cuda");
        assert!(!old.exists() && !new.exists());
        assert!(!recover(&exe), "nichts mehr zu tun");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// W7: ein ZIP mit mehr als `MAX_ENTRIES` Einträgen außerhalb von `llamacpp/` (wie das Full-ZIP mit gut 30 000 Dateien des
    /// Sprachpakets): llama.cpp wird trotzdem ausgepackt; die Grenze gilt nur für den Teil `llamacpp/`.
    #[test]
    fn install_from_a_zip_with_many_entries_outside_llamacpp() {
        let d = tmp("many");
        let app = d.join("app");
        let exe = app.join("paneldeck.exe");
        let v = Version::new(9, 1, 0);
        let p = |s: &str| format!("paneldeck-{v}/{s}");
        let mut names = vec![p("llamacpp/cpu/llama-server.exe"), p("llamacpp/cpu/ggml.dll"), p("llamacpp/vulkan/llama-server.exe"), p("llamacpp/llamacpp.json"), p("llamacpp/LICENSES.txt"), p("llamacpp/cuda12/")];
        let data: Vec<&[u8]> = vec![b"S", b"dll", b"S", br#"{"build":"b1"}"#, b"lic", b""];
        let n_fill = MAX_ENTRIES as usize + 500;
        names.extend((0..n_fill).map(|i| p(&format!("langpack/tools/t{}/f{i}.txt", i % 50))));
        let mut files: Vec<(&str, &[u8], bool)> = names.iter().zip(data.iter()).map(|(n, b)| (n.as_str(), *b, true)).collect();
        files.extend(names[6..].iter().map(|n| (n.as_str(), &b"x"[..], false)));
        let zip = super::super::zip::tests::make_zip(&files);
        let zf = d.join("full.zip");
        std::fs::write(&zf, &zip).unwrap();
        let src = super::super::zip::FileSource::new(std::fs::File::open(&zf).unwrap()).unwrap();
        let (entries, size) = super::super::zip::tree_size(&src, &p("llamacpp/"), &is_cuda).unwrap();
        assert_eq!((entries, size), (6, 1 + 3 + 1 + 14 + 3), "nur llamacpp/ zählt (ohne CUDA-Ordner)");
        drop(src);
        let want = Want { zip: super::super::sha256::digest(&zip), content: expected_content(b"S") };
        assert_eq!(install(&exe, &zf, &want, &v).unwrap(), 5);
        assert!(installed(&exe));
        assert!(!app.join("langpack").exists(), "nur llamacpp/ ausgepackt");
        // zu viele Einträge unter llamacpp/ selbst: weiterhin abgelehnt
        let many: Vec<String> = (0..=MAX_ENTRIES).map(|i| p(&format!("llamacpp/cpu/x{i}.dll"))).collect();
        let mut files: Vec<(&str, &[u8], bool)> = vec![(names[0].as_str(), b"S", false)];
        files.extend(many.iter().map(|n| (n.as_str(), &b"x"[..], false)));
        let zip2 = super::super::zip::tests::make_zip(&files);
        std::fs::write(&zf, &zip2).unwrap();
        let e = install(&exe, &zf, &Want { zip: super::super::sha256::digest(&zip2), content: want.content }, &v).unwrap_err();
        assert!(e.contains("too many entries"), "{e}");
        assert_eq!(std::fs::read(app.join("llamacpp").join("cpu").join("ggml.dll")).unwrap(), b"dll", "alter Stand bleibt");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// G14: Reste eines abgebrochenen Installer-Tauschs in `llamacpp\` (cpu.new|old, vulkan.new|old, *.new-Dateien).
    #[test]
    fn recover_cleans_up_an_interrupted_setup_swap() {
        let d = tmp("recsetup");
        let app = d.join("app");
        let exe = app.join("paneldeck.exe");
        let l = app.join("llamacpp");
        // Abbruch nach `cpu -> cpu.old`, vor `cpu.new -> cpu`; vulkan noch alt, vulkan.new halb; JSON gelöscht, .new da
        for (rel, data) in [("cpu.old/llama-server.exe", &b"old"[..]), ("cpu.new/llama-server.exe", b"new"), ("vulkan/llama-server.exe", b"old"), ("vulkan.new/x.dll", b"half"), ("llamacpp.json.new", b"{}"), ("LICENSES.txt", b"lic"), ("LICENSES.txt.new", b"lic2"), ("cuda12/mine.dll", b"cuda"), (CONTENT_FILE, b"aa")] {
            let f = l.join(rel);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, data).unwrap();
        }
        assert!(recover(&exe));
        assert_eq!(std::fs::read(l.join("cpu").join("llama-server.exe")).unwrap(), b"old", "bisheriger cpu-Build zurück");
        assert_eq!(std::fs::read(l.join("vulkan").join("llama-server.exe")).unwrap(), b"old");
        assert_eq!(std::fs::read(l.join("llamacpp.json")).unwrap(), b"{}");
        assert_eq!(std::fs::read(l.join("LICENSES.txt")).unwrap(), b"lic", "vorhandene Datei bleibt");
        for gone in ["cpu.old", "cpu.new", "vulkan.new", "vulkan.old", "llamacpp.json.new", "LICENSES.txt.new", CONTENT_FILE] {
            assert!(!l.join(gone).exists(), "{gone}");
        }
        assert_eq!(std::fs::read(l.join("cuda12").join("mine.dll")).unwrap(), b"cuda", "CUDA-Ordner unberührt");
        // Tausch fertig, nur Aufräumen fehlte: nichts zurückgeholt, Reste weg
        std::fs::create_dir_all(l.join("vulkan.old")).unwrap();
        std::fs::write(l.join("vulkan.old").join("llama-server.exe"), b"older").unwrap();
        assert!(!recover(&exe));
        assert!(!l.join("vulkan.old").exists());
        assert_eq!(std::fs::read(l.join("vulkan").join("llama-server.exe")).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Knopf: lädt `SHA256SUMS.txt` und das portable ZIP aus dem Release der installierten Version (nur diese Adressen; offline
    /// über die Attrappe), prüft beides und installiert.
    #[test]
    fn button_downloads_from_the_installed_versions_release() {
        let d = tmp("btn");
        let app = d.join("app");
        let exe = app.join("paneldeck.exe");
        let v = Version::new(9, 3, 0);
        let zip = llama_zip(&v, b"S");
        let content = expected_content(b"S");
        let base = format!("{}v9.3.0/", release::DOWNLOAD_PREFIX);
        let sums_ok = format!("{}  paneldeck-9.3.0-windows-x64.zip\n# {} {}\n", super::super::sha256::hex(&super::super::sha256::digest(&zip)), release::LLAMA_HASH_KEY, super::super::sha256::hex(&content));
        let fake = |sums: &str, z: &[u8]| Fake::default().with(&format!("{base}SHA256SUMS.txt"), Canned::ok(sums.as_bytes().to_vec())).with(&format!("{base}paneldeck-9.3.0-windows-x64.zip"), Canned::ok(z.to_vec()));
        let cancel = AtomicBool::new(false);
        let root = d.join("dl");
        let swap = |p: &Path, w: &Want| install(&exe, p, w, &v);
        let n = fetch_and_install(&fake(&sums_ok, &zip), &v, &root, Lang::En, &cancel, &mut |_, _| {}, &swap).unwrap();
        assert_eq!(n, 5);
        assert!(installed(&exe));
        assert!(std::fs::read_dir(&root).map(|r| r.count()).unwrap_or(0) == 0, "Download-Ordner aufgeräumt");
        // verändertes ZIP (passt nicht zur Prüfsumme): verworfen
        let mut bad = zip.clone();
        let last = bad.len() - 30;
        bad[last] ^= 1;
        assert!(fetch_and_install(&fake(&sums_ok, &bad), &v, &root, Lang::En, &cancel, &mut |_, _| {}, &swap).unwrap_err().contains("Checksum mismatch"));
        // Release ohne Inhalts-Hash (vor 3.5.0) bzw. ohne Zeile für das ZIP bzw. kein Release (404)
        let no_hash = format!("{}  paneldeck-9.3.0-windows-x64.zip\n", super::super::sha256::hex(&super::super::sha256::digest(&zip)));
        assert!(fetch_and_install(&fake(&no_hash, &zip), &v, &root, Lang::En, &cancel, &mut |_, _| {}, &swap).unwrap_err().contains("no content checksum"));
        assert!(fetch_and_install(&fake("", &zip), &v, &root, Lang::En, &cancel, &mut |_, _| {}, &swap).unwrap_err().contains("no checksum"));
        let none = Fake::default().with(&format!("{base}SHA256SUMS.txt"), Canned::status(404));
        assert!(fetch_and_install(&none, &v, &root, Lang::En, &cancel, &mut |_, _| {}, &swap).unwrap_err().contains("no release"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
