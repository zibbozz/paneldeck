//! Exakte Speicher-Vorschau (#409), laufender Teil: `llama-fit-params` suchen (neben dem tatsächlich gefundenen
//! `llama-server`, Verknüpfungen aufgelöst), prüfen (`--help`), im Hintergrund aufrufen, Ergebnisse zwischenspeichern
//! und Abstürze merken. Genau ein Arbeitsfaden, höchstens ein Prozess gleichzeitig; eine neuere Anfrage für dasselbe
//! Modell ersetzt die ältere (der alte Prozess wird beendet). Ergebnisse mit Grafikkarte verfallen nach 60 s und wenn ein
//! Server von Paneldeck startet oder endet; solange einer lädt, wartet die Berechnung.
//!
//! Der Prozess läuft ohne Fenster, mit bereinigter Umgebung und im Arbeitsordner von Paneldeck (nie im Modellordner),
//! stdout und stderr getrennt. Nie Optionen eines Servers (siehe [`super::fit::FitInput::args`]).

use super::fit::{self, ExitInfo, FitInput, FitResult, FreeNow, GpuSuggestion, Outcome, Report, Unavailable};
use super::manager::{self, Key};
use super::memory;
use super::opts::{self, Backend, GpuLayers};
use super::program::{self, Program, ResolveError};
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Ergebnisse mit Grafikkarte gelten so lange.
pub const GPU_TTL: Duration = Duration::from_secs(60);
/// So viele Ergebnisse bleiben im Zwischenspeicher.
const KEEP: usize = 64;
/// Datei mit den gemerkten Abstürzen (im Datenordner, intern, nicht öffentlich).
pub const CRASH_FILE: &str = "llamacpp-fit.json";

/// Zählt Starts und Enden von Servern: ältere Ergebnisse mit Grafikkarte sind dann überholt.
static GPU_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Ein Server von Paneldeck ist gestartet oder beendet (belegt bzw. gibt Grafikspeicher frei).
pub fn bump_gpu_epoch() {
    GPU_EPOCH.fetch_add(1, Ordering::SeqCst);
}

// ---------------------------------------------------------------------------------------------------------------
// Anfrage

/// Was berechnet werden soll.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub key: Key,
    /// Eigener Pfad des Servers (`llamacpp.program`; leer = Komponente/PATH).
    pub program: String,
    pub backend: Backend,
    pub force_cpu: bool,
    pub input: FitInput,
    /// Zweiter Aufruf mit `-ngl auto`, wenn eine Grafikkarte da ist und das Modell mit 0 Schichten läuft.
    pub gpu_suggestion: bool,
}

/// Was die Oberfläche sieht.
#[derive(Clone, Debug, PartialEq)]
pub enum Peek {
    /// Nichts gerechnet (und nichts unterwegs).
    None,
    /// Wird gerechnet oder wartet.
    Pending,
    Ready { res: FitResult, age: Duration, stale: bool },
}

struct Stored {
    res: FitResult,
    at: Instant,
    epoch: u64,
}

struct Job {
    req: Request,
    ckey: String,
}

struct Running {
    key: Key,
    ckey: String,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct Inner {
    queue: VecDeque<Job>,
    running: Option<Running>,
    results: HashMap<String, Stored>,
    order: VecDeque<String>,
    started: bool,
    data_dir: Option<PathBuf>,
}

type Resolver = Arc<dyn Fn(&Request) -> Result<Program, ResolveError> + Send + Sync>;

type ProgInfo = (Instant, Result<Program, ResolveError>, Option<PathBuf>);

pub struct Service {
    inner: Mutex<Inner>,
    cv: Condvar,
    resolver: Mutex<Option<Resolver>>,
    /// Programmsuche (höchstens alle 10 s neu) je Anfrage-Art.
    progs: Mutex<HashMap<String, ProgInfo>>,
    stamps: Mutex<HashMap<String, (Instant, String)>>,
    /// Treiberversion (Windows, einmal im Hintergrund gelesen).
    driver: OnceLock<String>,
}

/// Der eine Dienst des Prozesses.
pub fn service() -> &'static Service {
    static S: OnceLock<Service> = OnceLock::new();
    S.get_or_init(Service::new)
}

fn file_stamp(p: &Path) -> String {
    match std::fs::metadata(p) {
        Ok(m) => format!("{}:{}", m.len(), m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)),
        Err(_) => "missing".into(),
    }
}

/// Neben dem tatsächlich gefundenen `llama-server` suchen (Verknüpfungen aufgelöst, z. B. Homebrew); zuerst der Ordner
/// der aufgelösten Datei, dann der des Funds selbst.
pub fn locate(server: &Path) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(real) = std::fs::canonicalize(server) {
        // `\\?\C:\…` ohne Präfix (außer UNC), damit Pfade lesbar bleiben.
        let s = real.display().to_string();
        let real = match s.strip_prefix(r"\\?\") {
            Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
            _ => real,
        };
        if let Some(d) = real.parent() {
            dirs.push(d.to_path_buf());
        }
    }
    if let Some(d) = server.parent() {
        if !dirs.iter().any(|x| x == d) {
            dirs.push(d.to_path_buf());
        }
    }
    dirs.into_iter().map(|d| d.join(fit::exe_name())).find(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0))
}

impl Default for Service {
    fn default() -> Self {
        Service::new()
    }
}

impl Service {
    pub fn new() -> Service {
        Service { inner: Mutex::new(Inner::default()), cv: Condvar::new(), resolver: Mutex::new(None), progs: Mutex::new(HashMap::new()), stamps: Mutex::new(HashMap::new()), driver: OnceLock::new() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Datenordner (für die gemerkten Abstürze).
    pub fn set_data_dir(&self, d: PathBuf) {
        self.lock().data_dir = Some(d);
    }

    /// Programmsuche ersetzen (Tests).
    pub fn set_resolver(&self, f: Resolver) {
        *self.resolver.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
        self.progs.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn resolve(&self, req: &Request) -> Result<Program, ResolveError> {
        let custom = self.resolver.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match custom {
            Some(f) => f(req),
            None => program::resolve_system(&req.program, req.backend, req.force_cpu),
        }
    }

    /// Programm und `llama-fit-params` dazu (höchstens alle 10 s neu gesucht; mit `hint` der schon gefundene Server).
    fn prog_info(&self, req: &Request, hint: Option<&Program>) -> (Result<Program, ResolveError>, Option<PathBuf>) {
        let id = format!("{}|{:?}|{}|{}", req.program, req.backend, req.force_cpu, hint.map(|p| p.path.display().to_string()).unwrap_or_default());
        if let Some((t, p, f)) = self.progs.lock().unwrap_or_else(|e| e.into_inner()).get(&id) {
            if t.elapsed() < Duration::from_secs(10) {
                return (p.clone(), f.clone());
            }
        }
        let p = match hint {
            Some(h) => Ok(h.clone()),
            None => self.resolve(req),
        };
        let f = p.as_ref().ok().and_then(|p| locate(&p.path));
        let mut g = self.progs.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() > 32 {
            g.clear();
        }
        g.insert(id, (Instant::now(), p.clone(), f.clone()));
        (p, f)
    }

    fn model_stamp(&self, p: &str) -> String {
        if let Some((t, s)) = self.stamps.lock().unwrap_or_else(|e| e.into_inner()).get(p) {
            if t.elapsed() < Duration::from_secs(5) {
                return s.clone();
            }
        }
        let s = file_stamp(Path::new(p));
        let mut g = self.stamps.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() > 128 {
            g.clear();
        }
        g.insert(p.to_string(), (Instant::now(), s.clone()));
        s
    }

    /// Schlüssel des Zwischenspeichers: Programm-Stempel + Stempel von Modell und Projektor + normierte Argumente
    /// (der Sicherheitsabstand steckt in `-fitt`).
    pub fn cache_key(&self, req: &Request, hint: Option<&Program>) -> String {
        let (prog, fit_exe) = self.prog_info(req, hint);
        let prog_part = match (&prog, &fit_exe) {
            (Ok(p), Some(f)) => format!("{}:{}|{}:{}|{}", p.path.display(), file_stamp(&p.path), f.display(), file_stamp(f), p.cpu_only),
            (Ok(p), None) => format!("{}:{}|nofit", p.path.display(), file_stamp(&p.path)),
            (Err(e), _) => format!("noprog:{e:?}"),
        };
        let mm = if req.input.mmproj.is_empty() { String::new() } else { self.model_stamp(&req.input.mmproj) };
        format!("{prog_part}\n{}\n{mm}\n{}\n{}", self.model_stamp(&req.input.file), req.input.args().join("\u{1f}"), u8::from(req.gpu_suggestion))
    }

    fn stale(s: &Stored) -> bool {
        s.res.uses_gpu && (s.at.elapsed() > GPU_TTL || s.epoch != GPU_EPOCH.load(Ordering::SeqCst))
    }

    /// Was gibt es zu dieser Anfrage? Billig genug für jedes Bild.
    pub fn peek(&self, req: &Request) -> Peek {
        self.peek_with(req, None)
    }

    pub fn peek_with(&self, req: &Request, hint: Option<&Program>) -> Peek {
        let ck = self.cache_key(req, hint);
        let g = self.lock();
        if let Some(s) = g.results.get(&ck) {
            return Peek::Ready { res: s.res.clone(), age: s.at.elapsed(), stale: Self::stale(s) };
        }
        if g.running.as_ref().is_some_and(|r| r.ckey == ck) || g.queue.iter().any(|j| j.ckey == ck) {
            return Peek::Pending;
        }
        Peek::None
    }

    /// Ein gültiges (nicht überholtes) genaues Ergebnis für genau diese Argumente – für die Prüfung beim Start.
    pub fn exact_now(&self, req: &Request, prog: &Program) -> Option<FitResult> {
        match self.peek_with(req, Some(prog)) {
            Peek::Ready { res, stale: false, .. } if res.exact() => Some(res),
            _ => None,
        }
    }

    /// Berechnen lassen (nichts zu tun, wenn es ein gültiges Ergebnis gibt oder es schon unterwegs ist). Ein älterer Auftrag
    /// für dasselbe Modell wird ersetzt, ein laufender Prozess dafür beendet. `force` rechnet auch bei vorhandenem
    /// Ergebnis neu („Neu berechnen“).
    pub fn submit(&'static self, req: Request, force: bool) {
        let ck = self.cache_key(&req, None);
        let mut g = self.lock();
        if !force {
            if let Some(s) = g.results.get(&ck) {
                if !Self::stale(s) {
                    return;
                }
            }
        }
        if g.running.as_ref().is_some_and(|r| r.ckey == ck && !r.cancel.load(Ordering::SeqCst)) || g.queue.iter().any(|j| j.ckey == ck) {
            return;
        }
        g.queue.retain(|j| j.req.key != req.key);
        if let Some(r) = g.running.as_ref().filter(|r| r.key == req.key) {
            r.cancel.store(true, Ordering::SeqCst);
        }
        if force {
            g.results.remove(&ck);
        }
        g.queue.push_back(Job { req, ckey: ck });
        if !g.started {
            g.started = true;
            let me: &'static Service = self;
            let _ = std::thread::Builder::new().name("llama-fit".into()).spawn(move || me.worker());
        }
        drop(g);
        self.cv.notify_all();
    }

    /// Ein Absturz-Eintrag für diese Anfrage vergessen („Erneut versuchen“).
    pub fn forget_crash(&self, req: &Request) {
        let key = self.crash_key(req);
        let dir = self.lock().data_dir.clone();
        if let Some(d) = dir {
            let mut f = load_crashes(&d);
            let n = f.crashes.len();
            f.crashes.retain(|c| c.key != key);
            if f.crashes.len() != n {
                save_crashes(&d, &f);
            }
        }
        // Gemerkte Ergebnisse dieses Modells verwerfen, damit neu gerechnet wird.
        let mut g = self.lock();
        let keys: Vec<String> = g.results.iter().filter(|(_, s)| matches!(s.res.unavailable(), Some(Unavailable::Crashed { .. }))).map(|(k, _)| k.clone()).collect();
        for k in keys {
            g.results.remove(&k);
            g.order.retain(|o| *o != k);
        }
    }

    /// Wurde `llama-fit-params` mit dieser Kombination schon einmal zum Absturz gebracht?
    pub fn crash_known(&self, req: &Request) -> Option<String> {
        let key = self.crash_key(req);
        let dir = self.lock().data_dir.clone()?;
        load_crashes(&dir).crashes.into_iter().find(|c| c.key == key).map(|c| c.code)
    }

    /// Schlüssel der Absturz-Erinnerung: Programm-Stempel + Beschreibung der Geräte aus `--list-devices` + Version des
    /// Grafiktreibers.
    fn crash_key(&self, req: &Request) -> String {
        let (prog, fit_exe) = self.prog_info(req, None);
        let (stamp, devs) = match (&prog, &fit_exe) {
            (Ok(p), f) => (format!("{}|{}", file_stamp(f.as_deref().unwrap_or(&p.path)), p.cpu_only), if p.cpu_only || req.input.cpu_only { "cpu".to_string() } else { devices_desc(&p.path) }),
            _ => (String::new(), String::new()),
        };
        let driver = self.driver.get_or_init(driver_version).clone();
        format!("{stamp}|{devs}|{driver}")
    }

    // -------------------------------------------------------------------------------------------------------------
    // Arbeitsfaden

    fn worker(&'static self) {
        loop {
            let (job, cancel) = {
                let mut g = self.lock();
                loop {
                    if let Some(j) = g.queue.pop_front() {
                        let cancel = Arc::new(AtomicBool::new(false));
                        g.running = Some(Running { key: j.req.key.clone(), ckey: j.ckey.clone(), cancel: cancel.clone() });
                        break (j, cancel);
                    }
                    g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
                }
            };
            // Solange ein Server von Paneldeck lädt, wartet die Berechnung (Grafikspeicher ändert sich gerade).
            while manager::manager().loading_count() > 0 && !cancel.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(300));
            }
            let res = if cancel.load(Ordering::SeqCst) { None } else { self.run_job(&job.req, &cancel) };
            let mut g = self.lock();
            g.running = None;
            if let Some(res) = res.filter(|_| !cancel.load(Ordering::SeqCst)) {
                if g.results.insert(job.ckey.clone(), Stored { res, at: Instant::now(), epoch: GPU_EPOCH.load(Ordering::SeqCst) }).is_none() {
                    g.order.push_back(job.ckey.clone());
                }
                while g.order.len() > KEEP {
                    if let Some(old) = g.order.pop_front() {
                        g.results.remove(&old);
                    }
                }
            }
            drop(g);
            self.cv.notify_all();
        }
    }

    /// Ein Auftrag: Programm prüfen, aufrufen, Ausgabe lesen.
    fn run_job(&self, req: &Request, cancel: &AtomicBool) -> Option<FitResult> {
        let unavailable = |u: Unavailable| Some(FitResult::unavailable_result(u));
        let (prog, fit_exe) = self.prog_info(req, None);
        let Ok(prog) = prog else { return unavailable(Unavailable::NoProgram) };
        let Some(exe) = fit_exe else { return unavailable(Unavailable::Missing) };
        let Some(feat) = program::features(&exe) else { return unavailable(Unavailable::Failed(None)) };
        let missing = fit::missing_flags(&feat);
        if !missing.is_empty() {
            return unavailable(Unavailable::TooOld(missing.iter().map(|m| m.to_string()).collect()));
        }
        let mut input = req.input.clone();
        if prog.cpu_only {
            input.cpu_only = true;
            input.gpu_layers = GpuLayers::N(0);
        }
        let devices = if input.cpu_only { Vec::new() } else { program::devices(&prog.path).unwrap_or_default() };
        let uses_gpu = !devices.is_empty() && input.gpu_layers != GpuLayers::N(0);
        let projector_mib = if input.mmproj.is_empty() { 0 } else { std::fs::metadata(&input.mmproj).map(|m| m.len() >> 20).unwrap_or(0) };
        let cwd = manager::manager().work_dir().unwrap_or_else(std::env::temp_dir);
        // Früher mit diesem Treiber abgestürzt: nicht noch einmal versuchen („Erneut versuchen“ löscht die Erinnerung).
        let with_gpu = !devices.is_empty() && !input.cpu_only;
        if with_gpu {
            if let Some(code) = self.crash_known(req) {
                return unavailable(Unavailable::Crashed { code, remembered: true });
            }
        }
        let first = self.call(&exe, &input, &cwd, cancel, with_gpu, req)?;
        let mut res = FitResult { outcome: first.0, report: first.1, projector_mib, uses_gpu, gpu: None };
        // Vorschlag „Mit GPU“: ein zweiter Aufruf mit `-ngl auto`.
        if req.gpu_suggestion && with_gpu && input.gpu_layers == GpuLayers::N(0) && res.exact() {
            let gpu_input = input.clone().with_gpu_auto();
            if let Some((outcome, report)) = self.call(&exe, &gpu_input, &cwd, cancel, true, req) {
                let layers = report.fitted.as_ref().and_then(|f| f.ngl).filter(|n| *n > 0).map(|n| n.min(9999) as u32);
                res.gpu = Some(GpuSuggestion { outcome, report, layers });
            }
        }
        Some(res)
    }

    /// Ein Aufruf; `None`, wenn er abgebrochen wurde.
    fn call(&self, exe: &Path, input: &FitInput, cwd: &Path, cancel: &AtomicBool, remember_crash: bool, req: &Request) -> Option<(Outcome, Report)> {
        let args = input.args();
        let raw = run_process(exe, &args, cwd, Duration::from_secs(fit::TIMEOUT_SECS), cancel);
        if raw.cancelled {
            return None;
        }
        if let Some(e) = raw.spawn_error {
            return Some((Outcome::Unavailable(Unavailable::Failed(None)), Report { reason: Some(e), ..Default::default() }));
        }
        let report = fit::parse(&raw.stdout, &raw.stderr, &raw.exit);
        let outcome = match fit::outcome_of(&report) {
            Outcome::Unavailable(Unavailable::Crashed { .. }) => {
                if remember_crash {
                    self.remember_crash(req, &raw.exit.text());
                }
                Outcome::Unavailable(Unavailable::Crashed { code: raw.exit.text(), remembered: false })
            }
            o => o,
        };
        Some((outcome, report))
    }

    fn remember_crash(&self, req: &Request, code: &str) {
        let key = self.crash_key(req);
        let dir = self.lock().data_dir.clone();
        let Some(dir) = dir else { return };
        let mut f = load_crashes(&dir);
        f.crashes.retain(|c| c.key != key);
        f.crashes.push(CrashEntry { key, code: code.to_string(), at: now_secs() });
        let excess = f.crashes.len().saturating_sub(32);
        f.crashes.drain(..excess);
        save_crashes(&dir, &f);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Prozess

/// Rohe Ausgabe eines Aufrufs.
#[derive(Debug, Default)]
pub struct RawRun {
    pub stdout: String,
    pub stderr: String,
    pub exit: ExitInfo,
    pub spawn_error: Option<String>,
    pub cancelled: bool,
}

/// `exe` ohne Fenster, mit bereinigter Umgebung und im Arbeitsordner `cwd` aufrufen; nach `timeout` oder bei `cancel`
/// beendet.
pub fn run_process(exe: &Path, args: &[String], cwd: &Path, timeout: Duration, cancel: &AtomicBool) -> RawRun {
    let _ = std::fs::create_dir_all(cwd);
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    cmd.current_dir(cwd);
    for (k, _) in std::env::vars_os() {
        if k.to_str().is_some_and(opts::scrubbed_env) {
            cmd.env_remove(&k);
        }
    }
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    crate::platform::process::hide_window(&mut cmd);
    let spawned = crate::platform::process::without_crash_dialogs(|| cmd.spawn());
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => return RawRun { spawn_error: Some(e.to_string()), ..Default::default() },
    };
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let t1 = std::thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(o) = out.as_mut() {
            let _ = o.take(8 << 20).read_to_end(&mut s);
        }
        s
    });
    let t2 = std::thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(o) = err.as_mut() {
            let _ = o.take(1 << 20).read_to_end(&mut s);
        }
        s
    });
    let start = Instant::now();
    let mut run = RawRun::default();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if cancel.load(Ordering::SeqCst) => {
                let _ = child.kill();
                let _ = child.wait();
                run.cancelled = true;
                break None;
            }
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                run.exit.timed_out = true;
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                run.spawn_error = Some(e.to_string());
                break None;
            }
        }
    };
    if let Some(s) = status {
        run.exit.code = s.code().map(i64::from);
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            run.exit.signal = s.signal();
        }
    }
    run.stdout = String::from_utf8_lossy(&t1.join().unwrap_or_default()).into_owned();
    run.stderr = String::from_utf8_lossy(&t2.join().unwrap_or_default()).into_owned();
    run
}

// ---------------------------------------------------------------------------------------------------------------
// Absturz-Erinnerung (intern, nicht öffentlich)

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct CrashEntry {
    key: String,
    code: String,
    at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct CrashFile {
    #[serde(default)]
    crashes: Vec<CrashEntry>,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn load_crashes(dir: &Path) -> CrashFile {
    crate::state::load_json::<CrashFile>(&dir.join(CRASH_FILE)).unwrap_or_default()
}

fn save_crashes(dir: &Path, f: &CrashFile) {
    crate::state::save_json(&dir.join(CRASH_FILE), f);
}

/// Beschreibung der Geräte aus `--list-devices` (ohne freien Speicher).
fn devices_desc(server: &Path) -> String {
    let mut v: Vec<String> = program::devices(server).unwrap_or_default().iter().map(|d| format!("{} {} {}", d.name, d.desc, d.total_mib.unwrap_or(0))).collect();
    v.sort();
    v.join("; ")
}

/// Version des Grafiktreibers (Windows: Registry der Anzeigegeräte, nur lesend); sonst leer.
fn driver_version() -> String {
    let mut v: Vec<String> = Vec::new();
    for i in 0..10 {
        let sub = format!(r"SYSTEM\CurrentControlSet\Control\Class\{{4d36e968-e325-11ce-bfc1-08002be10318}}\{i:04}");
        if let Some(d) = crate::platform::registry::get_str_machine(&sub, Some("DriverVersion")) {
            v.push(d);
        }
    }
    v.join(",")
}

// ---------------------------------------------------------------------------------------------------------------
// Freier Speicher

/// Freier Speicher jetzt (MiB). `own` = Anteil, den das Modell selbst gerade belegt (zählt zum Freien).
pub fn free_now(own: Option<memory::Need>) -> FreeNow {
    let mib = |b: u64| b >> 20;
    FreeNow { ram_free_mib: memory::free_ram().map(mib), ram_total_mib: memory::total_ram().map(mib), own_ram_mib: own.map_or(0, |n| mib(n.ram)), own_vram_mib: own.map_or(0, |n| mib(n.vram)) }
}

/// Anteil eines genauen Ergebnisses in Bytes.
pub fn need_of(res: &FitResult) -> memory::Need {
    let (g, r) = res.need_mib(res.uses_gpu);
    memory::Need { ram: r << 20, vram: g << 20 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_is_looked_up_next_to_the_server_and_through_links() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-fitloc-{}", std::process::id()));
        let real = d.join("cellar");
        let bin = d.join("bin");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let server = real.join(if cfg!(windows) { "llama-server.exe" } else { "llama-server" });
        std::fs::write(&server, b"x").unwrap();
        assert_eq!(locate(&server), None, "ohne Programm daneben");
        let fit = real.join(fit::exe_name());
        std::fs::write(&fit, b"x").unwrap();
        assert_eq!(locate(&server).map(|p| p.file_name().map(|n| n.to_os_string())), Some(Some(fit::exe_name().into())));
        // Verknüpfung (Homebrew): der Fund liegt in `bin`, die echte Datei in `cellar`.
        #[cfg(unix)]
        {
            let link = bin.join("llama-server");
            std::os::unix::fs::symlink(&server, &link).unwrap();
            let found = locate(&link).expect("neben der aufgelösten Datei");
            assert_eq!(std::fs::canonicalize(found).unwrap(), std::fs::canonicalize(&fit).unwrap());
        }
        // Eine leere Datei zählt nicht (Platzhalter).
        std::fs::write(&fit, b"").unwrap();
        assert_eq!(locate(&server), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_stale_result_needs_a_gpu_and_old_age_or_a_changed_server_set() {
        let res = FitResult { outcome: Outcome::Fit, report: Report::default(), projector_mib: 0, uses_gpu: true, gpu: None };
        let cpu = FitResult { uses_gpu: false, ..res.clone() };
        let epoch = GPU_EPOCH.load(Ordering::SeqCst);
        assert!(!Service::stale(&Stored { res: res.clone(), at: Instant::now(), epoch }));
        assert!(Service::stale(&Stored { res: res.clone(), at: Instant::now() - Duration::from_secs(61), epoch }), "nach 60 s");
        assert!(!Service::stale(&Stored { res: cpu.clone(), at: Instant::now() - Duration::from_secs(3600), epoch }), "CPU-Ergebnisse verfallen nicht");
        bump_gpu_epoch();
        assert!(Service::stale(&Stored { res, at: Instant::now(), epoch }), "Server gestartet oder beendet");
        assert!(!Service::stale(&Stored { res: cpu, at: Instant::now(), epoch }));
    }

    // -----------------------------------------------------------------------------------------------------------
    // Dienst mit dem Ersatz-Programm (`examples/fake_llama_server.rs` als `llama-fit-params`)

    use crate::llm::llamacpp::opts::{Backend, LlamaOpts};
    use crate::llm::llamacpp::program::Origin;

    struct Rig {
        svc: &'static Service,
        dir: PathBuf,
        req: Request,
    }

    /// Ordner mit Kopien des Ersatz-Programms als `llama-server` und (außer bei `with_fit == false`) `llama-fit-params`;
    /// `vulkan` = Ordner heißt `vulkan` (der Ersatz-Server meldet dann ein Gerät). Modelldatei `<model>.gguf`.
    fn rig(tag: &str, model: &str, vulkan: bool, with_fit: bool) -> Option<Rig> {
        let fake = crate::llm::llamacpp::tests::fake_exe()?;
        let root = std::env::temp_dir().join(format!("paneldeck-test-fitsvc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = if vulkan { root.join("vulkan") } else { root.clone() };
        std::fs::create_dir_all(&dir).unwrap();
        let server = dir.join(if cfg!(windows) { "llama-server.exe" } else { "llama-server" });
        std::fs::copy(&fake, &server).unwrap();
        if with_fit {
            std::fs::copy(&fake, dir.join(fit::exe_name())).unwrap();
        }
        let file = root.join(format!("{model}.gguf"));
        std::fs::write(&file, b"GGUF").unwrap();
        let svc: &'static Service = Box::leak(Box::new(Service::new()));
        let cpu_only = !vulkan;
        let srv = server.clone();
        svc.set_resolver(Arc::new(move |_| Ok(Program { path: srv.clone(), origin: Origin::Bundled, variant: if cpu_only { "cpu".into() } else { "vulkan".into() }, cpu_only, note: None })));
        svc.set_data_dir(root.clone());
        let o = LlamaOpts::with_file(&file.display().to_string());
        let req = Request { key: Key::new(&format!("srv-{tag}"), model), program: String::new(), backend: if cpu_only { Backend::Cpu } else { Backend::Auto }, force_cpu: cpu_only, input: FitInput::from_opts(&o, 8192, 1024, cpu_only), gpu_suggestion: false };
        Some(Rig { svc, dir, req })
    }

    fn calls(r: &Rig) -> usize {
        std::fs::read_to_string(r.dir.join("fit-calls.log")).map(|t| t.lines().count()).unwrap_or(0)
    }

    fn wait_ready(r: &Rig, req: &Request) -> FitResult {
        let t = Instant::now();
        loop {
            if let Peek::Ready { res, .. } = r.svc.peek(req) {
                return res;
            }
            assert!(t.elapsed() < Duration::from_secs(30), "keine Antwort: {:?}", r.svc.peek(req));
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    #[test]
    fn an_exact_result_is_cached_and_recalculated_only_on_request() {
        let Some(r) = rig("ok", "model", false, true) else { return eprintln!("fake_llama_server fehlt – übersprungen") };
        assert_eq!(r.svc.peek(&r.req), Peek::None);
        r.svc.submit(r.req.clone(), false);
        let res = wait_ready(&r, &r.req);
        assert_eq!(res.outcome, Outcome::Fit, "{res:?}");
        assert!(res.exact() && !res.uses_gpu);
        let (gpu, ram) = res.need_mib(false);
        assert_eq!((gpu, ram > 1000), (0, true), "Bedarf aus der Host-Zeile");
        assert_eq!(calls(&r), 1);
        // Ohne Änderung nicht noch einmal rechnen; das Ergebnis eines CPU-Laufs veraltet nicht.
        r.svc.submit(r.req.clone(), false);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(calls(&r), 1, "aus dem Zwischenspeicher");
        assert!(matches!(r.svc.peek(&r.req), Peek::Ready { stale: false, .. }));
        // „Neu berechnen“
        r.svc.submit(r.req.clone(), true);
        let t = Instant::now();
        while calls(&r) < 2 {
            assert!(t.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(30));
        }
        // Andere Startfelder = anderer Schlüssel
        let other = Request { input: r.req.input.clone().with_ctx(16384), ..r.req.clone() };
        assert_eq!(r.svc.peek(&other), Peek::None);
        let log = std::fs::read_to_string(r.dir.join("fit-calls.log")).unwrap();
        for l in log.lines() {
            assert!(l.contains("--log-jsonl") && l.contains("-fitt 1024") && !l.contains("--jinja") && !l.contains("--host"), "{l}");
        }
        let _ = std::fs::remove_dir_all(r.dir);
    }

    #[test]
    fn exit_codes_and_texts_become_the_right_outcome() {
        let Some(no) = rig("no", "fitno", false, true) else { return eprintln!("fake_llama_server fehlt – übersprungen") };
        no.svc.submit(no.req.clone(), false);
        let res = wait_ready(&no, &no.req);
        assert_eq!(res.outcome, Outcome::DoesNotFit, "passt nicht ist eine genaue Antwort: {res:?}");
        assert!(res.exact());
        let load = rig("load", "fitload", false, true).unwrap();
        load.svc.submit(load.req.clone(), false);
        assert_eq!(wait_ready(&load, &load.req).unavailable(), Some(&Unavailable::ModelUnreadable));
        let crash = rig("crash", "fitcrash", false, true).unwrap();
        crash.svc.submit(crash.req.clone(), false);
        let res = wait_ready(&crash, &crash.req);
        assert!(matches!(res.unavailable(), Some(Unavailable::Crashed { remembered: false, .. })), "{res:?}");
        assert!(crash.svc.crash_known(&crash.req).is_none(), "ohne Grafikkarte wird kein Absturz gemerkt");
        let none = rig("nofit", "model", false, false).unwrap();
        none.svc.submit(none.req.clone(), false);
        assert_eq!(wait_ready(&none, &none.req).unavailable(), Some(&Unavailable::Missing));
        for r in [no, load, crash, none] {
            let _ = std::fs::remove_dir_all(r.dir);
        }
    }

    #[test]
    fn a_newer_request_for_the_same_model_replaces_a_slow_one() {
        let Some(slow) = rig("slow", "fitslow", false, true) else { return eprintln!("fake_llama_server fehlt – übersprungen") };
        slow.svc.submit(slow.req.clone(), false);
        let t = Instant::now();
        while calls(&slow) < 1 {
            assert!(t.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(30));
        }
        // Neue Startfelder desselben Modells: der hängende Prozess wird beendet, das neue Ergebnis kommt schnell.
        let quick_file = slow.dir.join("quick.gguf");
        std::fs::write(&quick_file, b"GGUF").unwrap();
        let mut quick = slow.req.clone();
        quick.input.file = quick_file.display().to_string();
        slow.svc.submit(quick.clone(), false);
        assert_eq!(wait_ready(&slow, &quick).outcome, Outcome::Fit);
        assert_eq!(slow.svc.peek(&slow.req), Peek::None, "ein abgebrochener Lauf hinterlässt kein Ergebnis");
        let _ = std::fs::remove_dir_all(slow.dir);
    }

    #[test]
    fn a_gpu_crash_is_remembered_and_try_again_forgets_it() {
        let Some(r) = rig("gpucrash", "fitcrashgpu", true, true) else { return eprintln!("fake_llama_server fehlt – übersprungen") };
        let mut req = r.req.clone();
        req.input.gpu_layers = GpuLayers::Auto;
        req.input.cpu_only = false;
        r.svc.submit(req.clone(), false);
        let res = wait_ready(&r, &req);
        assert!(matches!(res.unavailable(), Some(Unavailable::Crashed { remembered: false, .. })), "{res:?}");
        assert!(r.svc.crash_known(&req).is_some(), "Absturz gemerkt");
        // Zweiter Versuch mit gleichem Programm und Gerät: nicht noch einmal gestartet.
        let before = calls(&r);
        r.svc.submit(req.clone(), true);
        let res = wait_ready(&r, &req);
        assert!(matches!(res.unavailable(), Some(Unavailable::Crashed { remembered: true, .. })), "{res:?}");
        assert_eq!(calls(&r), before, "nicht erneut versucht");
        // „Erneut versuchen“
        r.svc.forget_crash(&req);
        assert!(r.svc.crash_known(&req).is_none());
        r.svc.submit(req.clone(), true);
        let t = Instant::now();
        while calls(&r) <= before {
            assert!(t.elapsed() < Duration::from_secs(30), "kein neuer Versuch");
            std::thread::sleep(Duration::from_millis(30));
        }
        let _ = std::fs::remove_dir_all(r.dir);
    }

    #[test]
    fn a_gpu_result_goes_stale_and_the_gpu_suggestion_comes_from_a_second_call() {
        let Some(r) = rig("gpu", "gpumodel", true, true) else { return eprintln!("fake_llama_server fehlt – übersprungen") };
        let mut req = r.req.clone();
        req.input.gpu_layers = GpuLayers::N(0);
        req.input.cpu_only = false;
        req.gpu_suggestion = true;
        r.svc.submit(req.clone(), false);
        let res = wait_ready(&r, &req);
        assert_eq!(res.outcome, Outcome::Fit, "{res:?}");
        assert_eq!(calls(&r), 2, "Aufruf mit 0 Schichten und der Vorschlag mit -ngl auto");
        assert_eq!(res.gpu.as_ref().and_then(|g| g.layers), Some(33), "{res:?}");
        assert!(r.svc.peek(&req) != Peek::None);
        bump_gpu_epoch();
        assert!(matches!(r.svc.peek(&req), Peek::Ready { stale: true, .. }) || !res.uses_gpu, "mit Grafikkarte veraltet es, wenn ein Server startet oder endet");
        let _ = std::fs::remove_dir_all(r.dir);
    }
}
