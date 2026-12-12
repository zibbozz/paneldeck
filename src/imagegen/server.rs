//! Laufende `sd-server`-Prozesse (#483): einer je geladenem Bildmodell, gestartet und überwacht von Paneldeck – ohne
//! Fenster, im eigenen Job Object (endet spätestens mit Paneldeck), Arbeitsordner `imagegen-work` im Datenordner,
//! bereinigte Umgebung. Sicherer Start: nur `127.0.0.1`, zufälliger Schlüssel aus einer Datei (`--api-key-file`, nicht
//! in der Prozessliste), keine Medienansicht, DGL- und Ausgabeordner im Arbeitsordner, keine automatischen Downloads.
//! Bereit ist ein Server, wenn `GET /sdcpp/v1/capabilities` 200 meldet.
//!
//! Regeln (Entscheidungen zu #483): ein Bildmodell gleichzeitig – ein anderes (oder ein anderes VAE, ein anderer Build)
//! entlädt das bisherige, sobald dessen Auftrag fertig ist; Leerlauf nach 10 min (Einstellung: aus oder 1–60 min);
//! „Jetzt entladen“; beim Beenden von Paneldeck immer gestoppt. Ein Server, der gerade rechnet, wird nie im Leerlauf
//! entladen. Kein automatischer Neustart nach einem Absturz. Die Ausgabe ist die Prozessausgabe im Reiter „Prozesse“
//! (Kennung `sdcpp-<n>`).
//!
//! Kennt kein egui; die App fragt den Zustand ab ([`Manager::snapshot`]) und ruft [`Manager::tick`] für den Leerlauf.

use super::program::{self, Note, Origin, Program, ResolveError};
use super::settings::Build;
use crate::llm::llamacpp::manager::{pick_port, Log, StopReason};
use crate::state::Lang;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Erster Port, den Paneldeck versucht (sd-server selbst nimmt sonst 1234).
pub const DEFAULT_PORT: u16 = 7860;
/// Längste Zeile der Ausgabe.
const LINE_MAX: usize = 4096;
/// Abstand der Bereitschaftsabfragen beim Laden.
const READY_EVERY: Duration = Duration::from_millis(250);
/// Unterordner im Arbeitsordner.
pub const DGL_DIR: &str = "dgl";
pub const OUTPUT_DIR: &str = "output";
pub const KEYS_DIR: &str = "keys";
/// So viele beendete Einträge bleiben für die Prozessliste.
const KEEP_STOPPED: usize = 4;

/// Was ein Server laden soll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    /// Bildmodell (vollständiger Pfad).
    pub model: PathBuf,
    /// Eigenes VAE (`--vae`), sonst das im Modell.
    pub vae: Option<PathBuf>,
    /// Modellordner in Suchreihenfolge (der eigene zuerst, dann die vom Nutzer hinzugefügten): `--model-dir` je Ordner;
    /// sd-server findet darin LoRAs (Kennung ohne Vorsilbe nur im eigenen `loras`). Eingebettete Texte und
    /// Hochskalierer kommen aus dem eigenen Ordner (`--embd-dir`, `--hires-upscalers-dir`) – nur, solange darin keine
    /// Pickle-Datei liegt ([`dir_has_pickle`]). Anfragen nennen LoRAs nur mit den Kennungen, die Paneldeck aus geprüften
    /// Dateien bildet, und der Prompt geht ohne `<lora:…>`-Angaben hinaus ([`super::params::without_lora_tags`]).
    pub roots: Vec<PathBuf>,
    /// Eigener Pfad zu sd-server (leer = Komponente, dann PATH).
    pub program: String,
    pub build: Build,
    /// „Mit CPU starten“.
    pub force_cpu: bool,
    /// Leerlauf bis zum Entladen (`None` = nie).
    pub idle: Option<Duration>,
    /// Speicher sparen: `--offload-to-cpu` (Standard aus).
    pub offload_to_cpu: bool,
    /// Speicher sparen: `--max-vram <GB>` (Standard aus).
    pub max_vram_gb: Option<u32>,
    /// Weitere Teile, die beim Start geladen werden (#484): Text-Encoder, ControlNet.
    pub parts: Parts,
}

/// Teile, die sd-server beim Start lädt (#484). Alles leer = wie in Welle 1 (`-m` mit ganzem Checkpoint).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    /// Modell ohne Text-Encoder (Flux/SD3): `--diffusion-model` statt `-m`.
    pub diffusion_only: bool,
    pub clip_l: Option<PathBuf>,
    pub clip_g: Option<PathBuf>,
    pub t5xxl: Option<PathBuf>,
    /// Sprachmodell als Text-Encoder (`--llm`; Z-Image, FLUX.2, Qwen Image).
    pub llm: Option<PathBuf>,
    /// ControlNet (`--control-net`); das Steuerbild kommt mit jeder Anfrage.
    pub control_net: Option<PathBuf>,
}

impl Parts {
    /// Alle Dateien (für Größe und Speicherschätzung).
    pub fn files(&self) -> impl Iterator<Item = &PathBuf> {
        [&self.clip_l, &self.clip_g, &self.t5xxl, &self.llm, &self.control_net].into_iter().flatten()
    }
}

impl Spec {
    /// Gleicher Server = gleiches Modell, VAE, Programm, Build und gleiche Teile (Leerlauf und Ordner ändern ihn nicht).
    pub fn same_server(&self, o: &Spec) -> bool {
        let n = |p: &Path| crate::launch::norm_path(&p.display().to_string());
        let on = |p: &Option<PathBuf>| p.as_deref().map(n);
        let parts = self.parts.diffusion_only == o.parts.diffusion_only && on(&self.parts.clip_l) == on(&o.parts.clip_l) && on(&self.parts.clip_g) == on(&o.parts.clip_g) && on(&self.parts.t5xxl) == on(&o.parts.t5xxl) && on(&self.parts.llm) == on(&o.parts.llm) && on(&self.parts.control_net) == on(&o.parts.control_net);
        n(&self.model) == n(&o.model) && self.vae.as_deref().map(n) == o.vae.as_deref().map(n) && self.program.trim() == o.program.trim() && self.build.effective() == o.build.effective() && self.force_cpu == o.force_cpu && self.offload_to_cpu == o.offload_to_cpu && self.max_vram_gb == o.max_vram_gb && self.roots.iter().map(|p| n(p)).eq(o.roots.iter().map(|p| n(p))) && parts
    }

    /// Anzeigename (Dateiname des Modells).
    pub fn model_name(&self) -> String {
        self.model.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

/// Liegt in `dir` (oder darunter, höchstens 4 Ebenen, ohne Verknüpfungen) eine Pickle-Datei? Bei sehr vielen Einträgen
/// gilt der Ordner vorsichtshalber als belastet.
pub fn dir_has_pickle(dir: &Path) -> bool {
    fn walk(d: &Path, depth: usize, seen: &mut usize) -> bool {
        let Ok(rd) = std::fs::read_dir(d) else { return false };
        for e in rd.flatten() {
            *seen += 1;
            if *seen > 5000 {
                return true;
            }
            let p = e.path();
            let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
            if m.is_dir() && !m.file_type().is_symlink() {
                if depth < 4 && walk(&p, depth + 1, seen) {
                    return true;
                }
            } else if super::meta::is_pickle(&p) {
                return true;
            }
        }
        false
    }
    walk(dir, 0, &mut 0)
}

/// Startargumente (ohne Programm). `key_file` enthält den Schlüssel; `cpu_only` = `--backend cpu`.
pub fn build_args(spec: &Spec, port: u16, work_dir: &Path, key_file: &Path, cpu_only: bool) -> Vec<String> {
    let s = |p: &Path| p.display().to_string();
    let mut a: Vec<String> = vec![
        "--listen-ip".into(),
        "127.0.0.1".into(),
        "--listen-port".into(),
        port.to_string(),
        "--api-key-file".into(),
        s(key_file),
        "--no-media-view".into(),
        "--dgl-dir".into(),
        s(&work_dir.join(DGL_DIR)),
        "--output-dir".into(),
        s(&work_dir.join(OUTPUT_DIR)),
        // fertige Aufträge holt Paneldeck sofort ab
        "--completed-ttl-seconds".into(),
        "300".into(),
        "--max-pending-jobs".into(),
        "8".into(),
    ];
    for r in &spec.roots {
        a.extend(["--model-dir".into(), s(r)]);
    }
    // Ohne eigene Text-Encoder (Flux/SD3, #484): reines Diffusionsmodell, die Encoder einzeln.
    a.extend([if spec.parts.diffusion_only { "--diffusion-model" } else { "-m" }.into(), s(&spec.model)]);
    if let Some(v) = &spec.vae {
        a.extend(["--vae".into(), s(v)]);
    }
    for (flag, p) in [("--clip_l", &spec.parts.clip_l), ("--clip_g", &spec.parts.clip_g), ("--t5xxl", &spec.parts.t5xxl), ("--llm", &spec.parts.llm), ("--control-net", &spec.parts.control_net)] {
        if let Some(p) = p {
            a.extend([flag.into(), s(p)]);
        }
    }
    if let Some(own) = spec.roots.first() {
        use super::layout::Category;
        // Review 3.10.0: sd-server lädt Embeddings über ihren Namen im Prompt, auch `.pt`/`.ckpt` – an Paneldecks Prüfung
        // vorbei. Einen Ordner mit Pickle-Dateien bekommt er darum gar nicht (Hinweis im Protokoll und unter Modelle).
        for (flag, cat) in [("--embd-dir", Category::Embedding), ("--hires-upscalers-dir", Category::Upscale)] {
            let d = own.join(cat.dir());
            if !dir_has_pickle(&d) {
                a.extend([flag.into(), s(&d)]);
            }
        }
    }
    if cpu_only {
        a.extend(["--backend".into(), "cpu".into()]);
    }
    // Beide Optionen kennt der gepinnte Build master-1203 (geprüft mit `sd-server --help`).
    if spec.offload_to_cpu {
        a.push("--offload-to-cpu".into());
    }
    if let Some(g) = spec.max_vram_gb {
        a.extend(["--max-vram".into(), g.to_string()]);
    }
    a
}

/// Zustand eines Servers.
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Programm wird gesucht, geprüft und gestartet.
    Starting,
    /// Prozess läuft, lädt das Modell.
    Loading,
    Ready,
    Stopping,
    Stopped(StopReason),
    /// Ließ sich nicht starten; Text in [`Status::message`].
    Failed,
    /// Unerwartet beendet.
    Crashed,
}

impl Phase {
    pub fn active(&self) -> bool {
        matches!(self, Phase::Starting | Phase::Loading | Phase::Ready | Phase::Stopping)
    }

    /// Wert für die Prozessliste (`status`).
    pub fn process_status(&self) -> &'static str {
        match self {
            Phase::Starting | Phase::Loading => "starting",
            Phase::Ready => "running",
            Phase::Stopping => "stopping",
            Phase::Stopped(_) => "stopped",
            Phase::Failed | Phase::Crashed => "crashed",
        }
    }

    pub fn label(&self, lang: Lang) -> String {
        match self {
            Phase::Starting => lang.t("startet", "starting").into(),
            Phase::Loading => lang.t("lädt das Modell", "loading the model").into(),
            Phase::Ready => lang.t("bereit", "ready").into(),
            Phase::Stopping => lang.t("wird beendet", "stopping").into(),
            Phase::Stopped(r) => r.label(lang).into(),
            Phase::Failed => lang.t("Start fehlgeschlagen", "failed to start").into(),
            Phase::Crashed => lang.t("abgestürzt", "crashed").into(),
        }
    }
}

struct Entry {
    no: u64,
    spec: Spec,
    phase: Phase,
    port: Option<u16>,
    key: String,
    message: Option<String>,
    exit_code: Option<i64>,
    log: Arc<Mutex<Log>>,
    stop: Arc<AtomicBool>,
    last_used: Instant,
    busy: usize,
    started_at: Option<u64>,
    origin: Option<Origin>,
    variant: String,
    note: Option<Note>,
    caps: Option<Arc<serde_json::Value>>,
}

/// Zustand für Anzeige und Prozessliste (ohne Schlüssel).
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub no: u64,
    pub model: String,
    pub vae: Option<String>,
    pub phase: Phase,
    pub message: Option<String>,
    pub exit_code: Option<i64>,
    pub port: Option<u16>,
    pub busy: bool,
    pub started_at: Option<u64>,
    pub origin: Option<Origin>,
    pub variant: String,
    pub note: Option<Note>,
    pub force_cpu: bool,
    pub idle_left: Option<Duration>,
}

impl Status {
    fn of(e: &Entry) -> Status {
        Status {
            no: e.no,
            model: e.spec.model_name(),
            vae: e.spec.vae.as_ref().and_then(|v| v.file_name()).map(|n| n.to_string_lossy().into_owned()),
            phase: e.phase.clone(),
            message: e.message.clone(),
            exit_code: e.exit_code,
            port: e.port,
            busy: e.busy > 0,
            started_at: e.started_at,
            origin: e.origin,
            variant: e.variant.clone(),
            note: e.note.clone(),
            force_cpu: e.spec.force_cpu,
            idle_left: e.spec.idle.filter(|_| e.phase == Phase::Ready && e.busy == 0).map(|d| d.saturating_sub(e.last_used.elapsed())),
        }
    }

    /// Kennung in der Prozessliste.
    pub fn process_id(&self) -> String {
        format!("sdcpp-{}", self.no)
    }

    /// Name in der Prozessliste.
    pub fn process_name(&self) -> String {
        format!("stable-diffusion.cpp: {}", self.model)
    }
}

/// Ein bereiter Server, solange der Auftrag läuft (verhindert das Entladen im Leerlauf).
pub struct Lease {
    pub no: u64,
    pub port: u16,
    pub key: String,
    /// Antwort von `/sdcpp/v1/capabilities` (Sampler, Scheduler, LoRAs).
    pub caps: Arc<serde_json::Value>,
    mgr: &'static Manager,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut g = self.mgr.lock();
        if let Some(e) = g.entries.iter_mut().find(|e| e.no == self.no) {
            e.busy = e.busy.saturating_sub(1);
            e.last_used = Instant::now();
        }
    }
}

#[derive(Default)]
struct Inner {
    entries: Vec<Entry>,
    next_no: u64,
    /// Grund je gestopptem Lauf (der Lauf setzt nach dem Ende `Stopped(grund)`).
    reasons: Vec<(u64, StopReason)>,
}

type Resolver = Arc<dyn Fn(&str, Build, bool) -> Result<Program, ResolveError> + Send + Sync>;

pub struct Manager {
    inner: Mutex<Inner>,
    cv: Condvar,
    work_dir: Mutex<Option<PathBuf>>,
    resolver: Mutex<Resolver>,
    /// Keine neuen Server starten (Tausch der Komponente bzw. des CUDA-Pakets für Bilder läuft); zählt.
    hold: std::sync::atomic::AtomicU32,
}

pub fn manager() -> &'static Manager {
    static M: OnceLock<Manager> = OnceLock::new();
    M.get_or_init(Manager::new)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Umgebungsvariablen, die sd-server nicht sehen soll (Downloads, Schlüssel, Einstellungen fremder Programme).
pub fn scrubbed_env(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    crate::llm::llamacpp::opts::scrubbed_env(&n) || n.starts_with("SD_") || n.starts_with("SDCPP_")
}

/// Programm verborgen starten (eigene Konsole nie sichtbar), bereinigte Umgebung, eigener Arbeitsordner, im Job Object
/// (endet mit Paneldeck). Liefert Prozess und Job.
pub fn spawn_hidden(prog: &Path, args: &[String], work_dir: &Path) -> std::io::Result<(std::process::Child, Option<crate::platform::process::SessionJob>)> {
    let mut cmd = std::process::Command::new(prog);
    cmd.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    cmd.current_dir(work_dir);
    for (k, _) in std::env::vars_os() {
        if k.to_str().is_some_and(scrubbed_env) {
            cmd.env_remove(&k);
        }
    }
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    // eigener CUDA-Build ohne Laufzeit-DLLs: der gemeinsame Ordner `cuda\` des CUDA-Pakets (#482, #483)
    if let Some(p) = crate::llm::llamacpp::program::path_with(program::runtime_path(prog).as_deref()) {
        cmd.env("PATH", p);
    }
    crate::platform::process::hide_window(&mut cmd);
    crate::platform::process::die_with_parent(&mut cmd);
    let job = crate::platform::process::SessionJob::new();
    if let Some(j) = &job {
        j.kill_on_close();
    }
    let child = cmd.spawn()?;
    #[cfg(windows)]
    if let Some(j) = &job {
        use std::os::windows::io::AsRawHandle;
        j.adopt(child.as_raw_handle(), child.id());
    }
    #[cfg(unix)]
    if let Some(j) = &job {
        j.adopt_pid(child.id());
    }
    Ok((child, job))
}

/// Ausgabe (stdout, stderr) zeilenweise an `sink` geben, bis der Prozess sie schließt.
pub fn read_output(child: &mut std::process::Child, sink: Arc<dyn Fn(&str) + Send + Sync>) -> Vec<std::thread::JoinHandle<()>> {
    let mut readers = Vec::new();
    for s in [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)].into_iter().flatten() {
        let sink = sink.clone();
        readers.push(std::thread::spawn(move || {
            let mut r = BufReader::new(s);
            let mut buf = Vec::new();
            while let Ok(n) = crate::lsp::client::read_capped_line(&mut r, LINE_MAX, &mut buf) {
                if n == 0 {
                    break;
                }
                // Fortschrittsbalken überschreiben die Zeile mit \r: nur den letzten Stand behalten
                let line = String::from_utf8_lossy(&buf);
                let line = line.trim_end_matches(['\r', '\n']);
                let line = line.rsplit('\r').next().unwrap_or(line);
                sink(line);
            }
        }));
    }
    readers
}

/// Zufälliger Schlüssel (32 Hex-Zeichen).
fn random_key() -> String {
    let mut b = [0u8; 16];
    if getrandom::fill(&mut b).is_err() {
        // ohne Zufall: Zeit und Prozess (nur 127.0.0.1, daher vertretbar)
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        b.copy_from_slice(&(t ^ u128::from(std::process::id()) << 64).to_le_bytes());
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Manager {
    pub fn new() -> Manager {
        Manager { inner: Mutex::new(Inner { entries: Vec::new(), next_no: 1, reasons: Vec::new() }), cv: Condvar::new(), work_dir: Mutex::new(None), resolver: Mutex::new(Arc::new(program::resolve_system)), hold: std::sync::atomic::AtomicU32::new(0) }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Arbeitsordner (`<Datenordner>\imagegen-work`); ohne ihn startet kein Server.
    pub fn set_work_dir(&self, d: PathBuf) {
        *self.work_dir.lock().unwrap_or_else(|e| e.into_inner()) = Some(d);
    }

    pub fn work_dir(&self) -> Option<PathBuf> {
        self.work_dir.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Programmsuche ersetzen (Tests).
    pub fn set_resolver(&self, f: Resolver) {
        *self.resolver.lock().unwrap_or_else(|e| e.into_inner()) = f;
    }

    /// Bereiten Server für `spec` holen: läuft er schon, sofort; sonst andere Bildmodelle entladen, starten und warten,
    /// bis er bereit ist (oder `cancel` gesetzt wird). Der Server bleibt belegt, bis die [`Lease`] fallengelassen wird.
    pub fn acquire(&'static self, spec: &Spec, cancel: &AtomicBool) -> Result<Lease, String> {
        let lang = crate::state::lang();
        let no = {
            let mut g = self.lock();
            let found = g.entries.iter().find(|e| e.phase.active() && e.phase != Phase::Stopping && e.spec.same_server(spec)).map(|e| e.no);
            match found {
                Some(no) => {
                    if let Some(e) = g.entries.iter_mut().find(|e| e.no == no) {
                        e.spec.idle = spec.idle;
                    }
                    no
                }
                None if self.hold.load(Ordering::SeqCst) > 0 => {
                    return Err(lang.t("stable-diffusion.cpp wird gerade installiert – bitte gleich noch einmal versuchen.", "stable-diffusion.cpp is being installed right now – please try again in a moment.").into());
                }
                None => {
                    // ein Bildmodell gleichzeitig
                    for e in g.entries.iter_mut().filter(|e| e.phase.active() && e.phase != Phase::Stopping) {
                        e.phase = Phase::Stopping;
                        e.stop.store(true, Ordering::SeqCst);
                        e.log.lock().unwrap_or_else(|x| x.into_inner()).push_own(lang.t("wird für ein anderes Bildmodell entladen", "unloading for another image model"), lang.t("wird für ein anderes Bildmodell entladen", "unloading for another image model"));
                    }
                    let no = g.next_no.max(1);
                    g.next_no = no + 1;
                    let e = Entry {
                        no,
                        spec: spec.clone(),
                        phase: Phase::Starting,
                        port: None,
                        key: random_key(),
                        message: None,
                        exit_code: None,
                        log: Arc::new(Mutex::new(Log::default())),
                        stop: Arc::new(AtomicBool::new(false)),
                        last_used: Instant::now(),
                        busy: 0,
                        started_at: Some(now_secs()),
                        origin: None,
                        variant: String::new(),
                        note: None,
                        caps: None,
                    };
                    let (log, stop, key) = (e.log.clone(), e.stop.clone(), e.key.clone());
                    g.entries.push(e);
                    let stopped: Vec<usize> = g.entries.iter().enumerate().filter(|(_, e)| !e.phase.active()).map(|(i, _)| i).collect();
                    if stopped.len() > KEEP_STOPPED {
                        let drop_n = stopped.len() - KEEP_STOPPED;
                        let gone: Vec<u64> = stopped.iter().take(drop_n).map(|i| g.entries[*i].no).collect();
                        g.entries.retain(|e| !gone.contains(&e.no));
                    }
                    let sp = spec.clone();
                    std::thread::Builder::new().name("sd-server".into()).spawn(move || self.run(sp, no, key, log, stop)).map_err(|e| e.to_string())?;
                    no
                }
            }
        };
        let mut g = self.lock();
        loop {
            let Some(e) = g.entries.iter_mut().find(|e| e.no == no) else { return Err(lang.t("Der Server wurde entfernt.", "The server was removed.").into()) };
            match &e.phase {
                Phase::Ready => {
                    e.busy += 1;
                    e.last_used = Instant::now();
                    let caps = e.caps.clone().unwrap_or_default();
                    return Ok(Lease { no, port: e.port.unwrap_or(0), key: e.key.clone(), caps, mgr: self });
                }
                Phase::Failed | Phase::Crashed => return Err(e.message.clone().unwrap_or_else(|| lang.t("sd-server ließ sich nicht starten.", "sd-server could not be started.").into())),
                Phase::Stopped(r) => return Err(r.label(lang).into()),
                _ => {}
            }
            if cancel.load(Ordering::SeqCst) {
                return Err(lang.t("abgebrochen", "cancelled").into());
            }
            g = self.cv.wait_timeout(g, Duration::from_millis(200)).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0);
        }
    }

    fn update(&self, no: u64, f: impl FnOnce(&mut Entry)) -> bool {
        let mut g = self.lock();
        let found = g.entries.iter_mut().find(|e| e.no == no).map(f).is_some();
        drop(g);
        self.cv.notify_all();
        found
    }

    /// Server beenden (Leerlauf, Nutzer, Agent, Einstellungen).
    pub fn stop(&self, no: u64, why: StopReason) -> bool {
        let mut g = self.lock();
        let Some(e) = g.entries.iter_mut().find(|e| e.no == no && e.phase.active() && e.phase != Phase::Stopping) else { return false };
        e.phase = Phase::Stopping;
        e.stop.store(true, Ordering::SeqCst);
        let t = why.label(crate::state::lang());
        e.log.lock().unwrap_or_else(|x| x.into_inner()).push_own(t, t);
        g.reasons.push((no, why));
        drop(g);
        self.cv.notify_all();
        true
    }

    /// Grund des Stoppens (ohne gemerkten Grund: für ein anderes Bildmodell entladen).
    fn take_reason(&self, no: u64) -> StopReason {
        let mut g = self.lock();
        match g.reasons.iter().position(|(n, _)| *n == no) {
            Some(i) => g.reasons.remove(i).1,
            None => StopReason::Swapped,
        }
    }

    /// „Jetzt entladen“: alle Bildmodelle (auch mitten im Laden); liefert die Zahl.
    pub fn unload_now(&self, why: StopReason) -> usize {
        let nos: Vec<u64> = self.lock().entries.iter().filter(|e| e.phase.active()).map(|e| e.no).collect();
        nos.into_iter().filter(|n| self.stop(*n, why)).count()
    }

    /// Für den Tausch von `sdcpp\` (#483): keine neuen Server starten (`true`, zählt) bzw. wieder erlauben (`false`).
    pub fn hold_starts(&self, on: bool) {
        if on {
            self.hold.fetch_add(1, Ordering::SeqCst);
        } else {
            // nie unter 0 (ohne fetch_update, das neuere Toolchains als veraltet melden)
            let mut h = self.hold.load(Ordering::SeqCst);
            while h > 0 {
                match self.hold.compare_exchange(h, h - 1, Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(_) => break,
                    Err(now) => h = now,
                }
            }
        }
    }

    /// Paneldeck schließt: alle beenden.
    pub fn stop_all(&self) {
        self.unload_now(StopReason::Quit);
    }

    /// Warten, bis alle Prozesse beendet sind (höchstens `max`).
    pub fn wait_all_stopped(&self, max: Duration) {
        let until = Instant::now() + max;
        let mut g = self.lock();
        while g.entries.iter().any(|e| e.phase.active()) && Instant::now() < until {
            g = self.cv.wait_timeout(g, Duration::from_millis(50)).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0);
        }
    }

    /// Leerlauf prüfen (die App ruft das regelmäßig); liefert, ob etwas entladen wurde.
    pub fn tick(&self) -> bool {
        let due: Vec<u64> = self.lock().entries.iter().filter(|e| e.phase == Phase::Ready && e.busy == 0 && e.spec.idle.is_some_and(|d| e.last_used.elapsed() >= d)).map(|e| e.no).collect();
        due.into_iter().filter(|n| self.stop(*n, StopReason::Idle)).count() > 0
    }

    /// Eintrag aus der Liste nehmen (nur beendete).
    pub fn remove(&self, no: u64) -> bool {
        let mut g = self.lock();
        let before = g.entries.len();
        g.entries.retain(|e| e.no != no || e.phase.active());
        g.entries.len() != before
    }

    pub fn snapshot(&self) -> Vec<Status> {
        self.lock().entries.iter().map(Status::of).collect()
    }

    /// Fähigkeiten (`capabilities`) eines bereiten Servers – für Sampler und Scheduler in der Auswahl; `None`, solange keiner läuft.
    pub fn live_caps(&self) -> Option<Arc<serde_json::Value>> {
        self.lock().entries.iter().find(|e| e.phase == Phase::Ready).and_then(|e| e.caps.clone())
    }

    pub fn status_no(&self, no: u64) -> Option<Status> {
        self.lock().entries.iter().find(|e| e.no == no).map(Status::of)
    }

    /// Speicher, den der laufende Server belegt (für die Entscheidung, wenn ein anderes Bildmodell ihn ersetzt): `None`,
    /// wenn keiner läuft; sonst die Schätzung seines Modells.
    pub fn loaded_spec(&self) -> Option<Spec> {
        self.lock().entries.iter().find(|e| matches!(e.phase, Phase::Ready | Phase::Loading | Phase::Starting)).map(|e| e.spec.clone())
    }

    pub fn log_tail(&self, no: u64, n: usize) -> Option<(Vec<String>, bool)> {
        let log = self.lock().entries.iter().find(|e| e.no == no).map(|e| e.log.clone())?;
        let g = log.lock().unwrap_or_else(|e| e.into_inner());
        Some(g.tail(n))
    }

    pub fn log_tail_agent(&self, no: u64, n: usize) -> Option<(Vec<String>, bool)> {
        let log = self.lock().entries.iter().find(|e| e.no == no).map(|e| e.log.clone())?;
        let g = log.lock().unwrap_or_else(|e| e.into_inner());
        Some(g.tail_agent(n))
    }

    /// Ein Lauf: Programm suchen und prüfen, Port wählen, Schlüsseldatei schreiben, starten, auf Bereitschaft warten,
    /// überwachen. Ein Stoppen vor dem Start startet keinen Prozess mehr.
    fn run(&'static self, spec: Spec, no: u64, key: String, log: Arc<Mutex<Log>>, stop: Arc<AtomicBool>) {
        let lang = crate::state::lang();
        let model_s = spec.model.display().to_string();
        let name = spec.model_name();
        let say2 = |user: &str, agent: &str| log.lock().unwrap_or_else(|e| e.into_inner()).push_own(user, agent);
        let say = |t: &str| say2(t, t);
        let early_stop = || {
            let why = self.take_reason(no);
            self.update(no, |e| {
                e.phase = Phase::Stopped(why);
                e.port = None;
            });
        };
        let fail = |user: String| {
            // Pfade nicht an Agenten
            let agent = user.replace(&model_s, &name);
            say2(&user, &agent);
            let why = self.take_reason(no);
            self.update(no, |e| {
                if e.phase == Phase::Stopping {
                    e.phase = Phase::Stopped(why);
                } else {
                    e.phase = Phase::Failed;
                    e.message = Some(user);
                }
                e.port = None;
            });
        };
        let resolver = self.resolver.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let prog = match resolver(&spec.program, spec.build, spec.force_cpu) {
            Ok(p) => p,
            Err(e) => return fail(e.text(lang)),
        };
        let prog_s = prog.server.display().to_string();
        match lang {
            Lang::De => say2(&format!("Programm: {prog_s} ({})", prog.origin.label(lang)), &format!("Programm: sd-server ({})", prog.origin.label(lang))),
            Lang::En => say2(&format!("program: {prog_s} ({})", prog.origin.label(lang)), &format!("program: sd-server ({})", prog.origin.label(lang))),
        }
        if let Some(n) = &prog.note {
            say(&n.text(lang));
        }
        let Some(help) = program::help(&prog.server) else { return fail(lang.t("sd-server antwortet nicht auf --help (kein sd-server oder beschädigt).", "sd-server does not answer --help (not sd-server or damaged).").into()) };
        let missing = program::missing_flags(&help);
        if !missing.is_empty() {
            return fail(match lang {
                Lang::De => format!("Diese stable-diffusion.cpp-Version passt nicht zu Paneldeck (es fehlen {}). Bitte die mitgelieferte Version oder eine neuere nehmen.", missing.join(", ")),
                Lang::En => format!("This stable-diffusion.cpp version does not fit Paneldeck (missing {}). Please use the bundled version or a newer one.", missing.join(", ")),
            });
        }
        if stop.load(Ordering::SeqCst) {
            return early_stop();
        }
        if !spec.model.is_file() {
            return fail(match lang {
                Lang::De => format!("Die Modelldatei fehlt: {model_s}"),
                Lang::En => format!("The model file is missing: {model_s}"),
            });
        }
        if let Some(v) = spec.vae.as_ref().filter(|v| !v.is_file()) {
            return fail(match lang {
                Lang::De => format!("Die VAE-Datei fehlt: {}", v.display()),
                Lang::En => format!("The VAE file is missing: {}", v.display()),
            });
        }
        let Some(wd) = self.work_dir() else {
            return fail(lang.t("Interner Fehler: Paneldeck hat noch keinen Arbeitsordner für sd-server – bitte erneut versuchen.", "Internal error: Paneldeck has no working folder for sd-server yet – please try again.").into());
        };
        for d in [DGL_DIR, OUTPUT_DIR, KEYS_DIR] {
            let _ = std::fs::create_dir_all(wd.join(d));
        }
        // Port (unter der Sperre vorgemerkt, damit zwei Starts nicht denselben nehmen)
        let port = {
            let mut g = self.lock();
            let taken: Vec<u16> = g.entries.iter().filter(|e| e.no != no && e.phase.active()).filter_map(|e| e.port).collect();
            let p = pick_port(DEFAULT_PORT, false, false, &taken);
            if let (Some(p), Some(e)) = (p, g.entries.iter_mut().find(|e| e.no == no)) {
                e.port = Some(p);
            }
            p
        };
        let Some(port) = port else { return fail(lang.t("Kein freier Port gefunden.", "No free port found.").into()) };
        let key_file = wd.join(KEYS_DIR).join(format!("sd-server-{no}.key"));
        if let Err(e) = crate::state::write_atomic(&key_file, format!("{key}\n").as_bytes()) {
            return fail(format!("{} {e}", lang.t("Schlüsseldatei nicht geschrieben:", "Key file not written:")));
        }
        let args = build_args(&spec, port, &wd, &key_file, prog.cpu_only);
        if spec.roots.first().is_some() && !args.iter().any(|a| a == "--embd-dir") {
            say2(
                lang.t("Embeddings sind aus: Im Ordner embeddings liegt eine Pickle-Datei (.pt, .ckpt …).", "Embeddings are off: the embeddings folder holds a pickle file (.pt, .ckpt …)."),
                lang.t("Embeddings sind aus (Pickle-Datei im Ordner embeddings).", "Embeddings are off (pickle file in the embeddings folder)."),
            );
        }
        match lang {
            Lang::De => say2(&format!("starte sd-server mit {} Argumenten (Port {port})", args.len()), &format!("starte sd-server mit {} Argumenten", args.len())),
            Lang::En => say2(&format!("starting sd-server with {} arguments (port {port})", args.len()), &format!("starting sd-server with {} arguments", args.len())),
        }
        if stop.load(Ordering::SeqCst) {
            let _ = std::fs::remove_file(&key_file);
            return early_stop();
        }
        let (mut child, job) = match spawn_hidden(&prog.server, &args, &wd) {
            Ok(x) => x,
            Err(e) => {
                let _ = std::fs::remove_file(&key_file);
                return fail(format!("{} {e}", lang.t("Start fehlgeschlagen:", "Failed to start:")));
            }
        };
        let sink_log = log.clone();
        let readers = read_output(&mut child, Arc::new(move |l: &str| sink_log.lock().unwrap_or_else(|e| e.into_inner()).push(l)));
        let (origin, variant, note) = (prog.origin, prog.variant.clone(), prog.note.clone());
        self.update(no, |e| {
            if e.phase != Phase::Stopping {
                e.phase = Phase::Loading;
            }
            e.origin = Some(origin);
            e.variant = variant;
            e.note = note;
        });
        let mut ready = false;
        let code = loop {
            if stop.load(Ordering::SeqCst) {
                if let Some(j) = &job {
                    j.terminate_all();
                }
                let _ = child.kill();
                let c = child.wait().ok().and_then(|s| s.code()).map(i64::from);
                break Err(c);
            }
            match child.try_wait() {
                Ok(Some(s)) => break Ok(s.code().map(i64::from)),
                Ok(None) => {}
                Err(_) => break Ok(None),
            }
            if !ready {
                if let Ok(caps) = super::client::capabilities(port, Some(&key)) {
                    ready = true;
                    let (user, agent) = match lang {
                        Lang::De => (format!("bereit auf Port {port}: {name}"), format!("bereit: {name}")),
                        Lang::En => (format!("ready on port {port}: {name}"), format!("ready: {name}")),
                    };
                    say2(&user, &agent);
                    self.update(no, |e| {
                        if e.phase != Phase::Stopping {
                            e.phase = Phase::Ready;
                        }
                        e.caps = Some(Arc::new(caps));
                        e.last_used = Instant::now();
                    });
                    continue;
                }
                std::thread::sleep(READY_EVERY);
            } else {
                std::thread::sleep(Duration::from_millis(200));
            }
        };
        drop(job);
        let _ = std::fs::remove_file(&key_file);
        let until = Instant::now() + Duration::from_secs(2);
        while readers.iter().any(|r| !r.is_finished()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        match code {
            Err(c) => {
                say(lang.t("beendet", "stopped"));
                let why = self.take_reason(no);
                self.update(no, |e| {
                    e.exit_code = c;
                    e.phase = Phase::Stopped(why);
                    e.port = None;
                });
            }
            Ok(c) => {
                let code_s = crate::llm::llamacpp::manager::exit_code_text(c);
                let t = match lang {
                    Lang::De => format!("sd-server ist unerwartet beendet (Exit-Code {code_s})"),
                    Lang::En => format!("sd-server ended unexpectedly (exit code {code_s})"),
                };
                say(&t);
                let why = self.take_reason(no);
                self.update(no, |e| {
                    e.exit_code = c;
                    e.port = None;
                    if e.phase == Phase::Stopping {
                        e.phase = Phase::Stopped(why);
                    } else {
                        e.phase = Phase::Crashed;
                        e.message = Some(match lang {
                            Lang::De => format!("sd-server ist abgestürzt (Exit-Code {code_s}). Die letzten Zeilen stehen in der Prozessausgabe; zu wenig Speicher ist die häufigste Ursache."),
                            Lang::En => format!("sd-server crashed (exit code {code_s}). The last lines are in the process output; too little memory is the most common cause."),
                        });
                    }
                });
            }
        }
        self.cv.notify_all();
    }
}

impl Default for Manager {
    fn default() -> Self {
        Manager::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_start_the_server_safely() {
        let root = PathBuf::from("/data/models");
        let spec = Spec { model: root.join("checkpoints/sd15.safetensors"), vae: Some(root.join("vae/v.safetensors")), roots: vec![root.clone(), PathBuf::from("/webui/models")], program: String::new(), build: Build::Cpu, force_cpu: false, idle: None, parts: Parts::default(), offload_to_cpu: false, max_vram_gb: None };
        let a = build_args(&spec, 7861, Path::new("/data/imagegen-work"), Path::new("/data/imagegen-work/keys/k"), true);
        let pos = |f: &str| a.iter().position(|x| x == f).unwrap_or_else(|| panic!("{f} fehlt"));
        assert_eq!(a[pos("--listen-ip") + 1], "127.0.0.1");
        assert_eq!(a[pos("--listen-port") + 1], "7861");
        assert!(a[pos("--api-key-file") + 1].ends_with('k'));
        assert!(a.contains(&"--no-media-view".to_string()));
        assert!(!a.iter().any(|x| x == "--api-key" || x.contains("autodl") || x == "--cors-origins"), "Schlüssel nie auf der Kommandozeile, keine Downloads");
        assert_eq!(a.iter().filter(|x| *x == "--model-dir").count(), 2);
        assert!(!a.contains(&"--lora-model-dir".to_string()), "LoRAs aus allen Modellordnern");
        assert_eq!(a[pos("--backend") + 1], "cpu");
        assert!(a[pos("--vae") + 1].ends_with("v.safetensors"));
        for f in program::REQUIRED_FLAGS {
            assert!(a.iter().any(|x| x == f), "{f}");
        }
        let b = build_args(&Spec { vae: None, ..spec.clone() }, 7861, Path::new("/w"), Path::new("/w/k"), false);
        assert!(!b.contains(&"--vae".to_string()) && !b.contains(&"--backend".to_string()));
        // gleicher Server
        assert!(spec.same_server(&Spec { idle: Some(Duration::from_secs(1)), ..spec.clone() }));
        assert!(!spec.same_server(&Spec { vae: None, ..spec.clone() }));
        assert!(!spec.same_server(&Spec { force_cpu: true, ..spec.clone() }));
        // #484: Flux ohne Encoder → --diffusion-model und die Teile; andere Teile = anderer Server
        assert!(!a.contains(&"--diffusion-model".to_string()) && a.contains(&"-m".to_string()));
        let flux = Spec { parts: Parts { diffusion_only: true, clip_l: Some(root.join("text_encoders/clip_l.safetensors")), clip_g: None, t5xxl: Some(root.join("text_encoders/t5xxl.gguf")), llm: None, control_net: Some(root.join("controlnet/canny.safetensors")) }, ..spec.clone() };
        let f = build_args(&flux, 7861, Path::new("/w"), Path::new("/w/k"), false);
        let fp = |x: &str| f.iter().position(|y| y == x).unwrap_or_else(|| panic!("{x} fehlt"));
        assert!(f[fp("--diffusion-model") + 1].ends_with("sd15.safetensors") && !f.contains(&"-m".to_string()));
        assert!(f[fp("--clip_l") + 1].ends_with("clip_l.safetensors") && f[fp("--t5xxl") + 1].ends_with("t5xxl.gguf") && f[fp("--control-net") + 1].ends_with("canny.safetensors"));
        assert!(!f.contains(&"--clip_g".to_string()));
        assert_eq!(flux.parts.files().count(), 3);
        assert!(!flux.same_server(&spec) && flux.same_server(&flux.clone()));
        assert!(!flux.same_server(&Spec { parts: Parts { control_net: None, ..flux.parts.clone() }, ..flux.clone() }), "anderes ControlNet = neu laden");
        // Z-Image/FLUX.2/Qwen Image: Sprachmodell über --llm (Entscheidung 14)
        let z = Spec { parts: Parts { diffusion_only: true, llm: Some(root.join("text_encoders/Qwen3-4B.gguf")), ..Parts::default() }, ..spec.clone() };
        let za = build_args(&z, 7861, Path::new("/w"), Path::new("/w/k"), false);
        assert!(za[za.iter().position(|x| x == "--llm").unwrap() + 1].ends_with("Qwen3-4B.gguf") && !za.contains(&"--t5xxl".to_string()));
        assert!(!z.same_server(&Spec { parts: Parts { llm: Some(root.join("text_encoders/other.gguf")), ..z.parts.clone() }, ..z.clone() }));
        assert!(!spec.same_server(&Spec { offload_to_cpu: true, ..spec.clone() }));
        assert!(!spec.same_server(&Spec { max_vram_gb: Some(8), ..spec.clone() }));
        assert!(!b.contains(&"--offload-to-cpu".to_string()) && !b.contains(&"--max-vram".to_string()), "Standard aus");
        let m = build_args(&Spec { offload_to_cpu: true, max_vram_gb: Some(8), ..spec.clone() }, 7861, Path::new("/w"), Path::new("/w/k"), false);
        assert!(m.contains(&"--offload-to-cpu".to_string()));
        assert_eq!(m[m.iter().position(|x| x == "--max-vram").unwrap() + 1], "8");
        assert!(scrubbed_env("hf_token") && scrubbed_env("SD_MODEL") && scrubbed_env("LLAMA_ARG_X") && !scrubbed_env("PATH"));
        assert_eq!(random_key().len(), 32);
    }

    #[test]
    fn folders_with_pickle_files_are_not_given_to_sd_server() {
        // Review 3.10.0: sd-server lädt Embeddings per Name aus dem Prompt (auch `.pt`) – so ein Ordner bleibt draußen
        let root = std::env::temp_dir().join(format!("paneldeck-test-sd-embd-{}", std::process::id()));
        let emb = root.join(super::super::layout::Category::Embedding.dir());
        let up = root.join(super::super::layout::Category::Upscale.dir());
        std::fs::create_dir_all(emb.join("sub")).unwrap();
        std::fs::create_dir_all(&up).unwrap();
        std::fs::write(emb.join("good.safetensors"), b"x").unwrap();
        std::fs::write(up.join("4x.safetensors"), b"x").unwrap();
        let spec = Spec { model: root.join("checkpoints/m.safetensors"), vae: None, roots: vec![root.clone()], program: String::new(), build: Build::Cpu, force_cpu: false, idle: None, parts: Parts::default(), offload_to_cpu: false, max_vram_gb: None };
        let has = |a: &[String], f: &str| a.iter().any(|x| x == f);
        let a = build_args(&spec, 7861, Path::new("/w"), Path::new("/w/k"), false);
        assert!(has(&a, "--embd-dir") && has(&a, "--hires-upscalers-dir"));
        std::fs::write(emb.join("sub").join("bad.PT"), b"pickle").unwrap();
        std::fs::write(up.join("old.pth"), b"pickle").unwrap();
        assert!(dir_has_pickle(&emb) && dir_has_pickle(&up) && !dir_has_pickle(&root.join("missing")));
        let a = build_args(&spec, 7861, Path::new("/w"), Path::new("/w/k"), false);
        assert!(!has(&a, "--embd-dir") && !has(&a, "--hires-upscalers-dir"), "{a:?}");
        assert!(has(&a, "--model-dir"), "LoRAs bleiben (Anfragen nennen nur geprüfte Kennungen)");
        let _ = std::fs::remove_dir_all(&root);
    }
}
