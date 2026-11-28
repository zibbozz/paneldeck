//! Laufende `llama-server`-Prozesse (#404): einer je geladenem Modell, gestartet und überwacht von Paneldeck (kein
//! Router-Modus von llama.cpp). Ohne Fenster, im eigenen Job Object (endet spätestens mit Paneldeck), Arbeitsordner =
//! Datenordner, bereinigte Umgebung. Bereit ist ein Server, wenn `/health` 200 meldet; Kontext, Bilder und Build kommen
//! dann aus `/props`.
//!
//! Regeln (Entscheidungen zu #404): standardmäßig ein Modell gleichzeitig (bis 4); ein weiteres entlädt das am längsten
//! unbenutzte, sobald dessen laufende Antworten fertig sind (bis dahin wartet es, `Queued`); ein Modell, das gerade
//! antwortet, wird nie entladen. Leerlauf: nach der Zeit des Modells bzw. Servers (Standard 10 min, 0 = nie). Vorladen
//! (Chat sichtbar, Modell gewählt) startet nie nach einem Fehler neu und nie gegen eine Speicher-Warnung. Kein
//! automatischer Neustart nach einem Absturz. Die Ausgabe des Servers ist die Prozessausgabe im Reiter „Prozesse“.
//!
//! Kennt kein egui; die App fragt den Zustand je Bild ab ([`Manager::snapshot`], [`Manager::view`]) und ruft
//! [`Manager::tick`] für Leerlauf und Warteschlange.

use super::gguf::GgufInfo;
use super::memory;
use super::opts::{self, LlamaOpts};
use super::program::{self, Origin};
use crate::state::Lang;
use std::collections::VecDeque;
use std::io::{BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Zeilen der Ausgabe je Server (Ringpuffer).
pub const LOG_LINES: usize = 4000;
/// Längste Zeile der Ausgabe.
const LINE_MAX: usize = 4096;
/// So viele letzte Zeilen zeigt die Absturzmeldung.
pub const CRASH_LINES: usize = 8;
/// Abstand der Abfragen von `/health` beim Laden.
const HEALTH_EVERY: Duration = Duration::from_millis(250);

/// Ein Modell eines Servers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub server: String,
    pub model: String,
}

impl Key {
    pub fn new(server: &str, model: &str) -> Key {
        Key { server: server.to_string(), model: model.to_string() }
    }
}

/// Zustand eines Servers.
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Wartet, bis ein anderes Modell seine Antworten beendet hat (Grenze der gleichzeitig geladenen).
    Queued,
    /// Programm wird gesucht, geprüft und gestartet.
    Starting,
    /// Prozess läuft, `/health` meldet noch 503.
    Loading,
    Ready,
    Stopping,
    /// Beendet (vom Nutzer, Agenten, Leerlauf oder Wechsel).
    Stopped(StopReason),
    /// Ließ sich nicht starten (Programm fehlt, zu alt, Port belegt …); Text in [`Entry::message`].
    Failed,
    /// Unerwartet beendet (Exit-Code in [`Entry::exit_code`]).
    Crashed,
    /// Laut Schätzung zu wenig Speicher: wartet auf „Trotzdem laden“ bzw. „Kleineren Kontext nehmen“.
    MemoryWarning(MemoryNote),
}

impl Phase {
    /// Läuft ein Prozess bzw. ist einer unterwegs?
    pub fn active(&self) -> bool {
        matches!(self, Phase::Queued | Phase::Starting | Phase::Loading | Phase::Ready | Phase::Stopping)
    }

    /// Wert von `state` in `list_models` (öffentliche API): `loaded`, `loading`, `off`, `error`.
    pub fn model_state(&self) -> &'static str {
        match self {
            Phase::Ready => "loaded",
            Phase::Queued | Phase::Starting | Phase::Loading => "loading",
            Phase::Failed | Phase::Crashed => "error",
            Phase::Stopping | Phase::Stopped(_) | Phase::MemoryWarning(_) => "off",
        }
    }

    /// Wert von `status` in `list_processes` (wie die Prozessliste: `running`, `stopping`, `stopped`, `crashed`, `failed`).
    pub fn process_status(&self) -> &'static str {
        match self {
            Phase::Queued | Phase::Starting | Phase::Loading | Phase::Ready => "running",
            Phase::Stopping => "stopping",
            Phase::Stopped(_) | Phase::MemoryWarning(_) => "stopped",
            Phase::Crashed => "crashed",
            Phase::Failed => "failed",
        }
    }

    pub fn label(&self, lang: Lang) -> String {
        match self {
            Phase::Queued => lang.t("wartet auf ein anderes Modell", "waiting for another model").into(),
            Phase::Starting => lang.t("startet", "starting").into(),
            Phase::Loading => lang.t("lädt das Modell", "loading the model").into(),
            Phase::Ready => lang.t("geladen", "loaded").into(),
            Phase::Stopping => lang.t("wird beendet", "stopping").into(),
            Phase::Stopped(r) => r.label(lang).into(),
            Phase::Failed => lang.t("Start fehlgeschlagen", "failed to start").into(),
            Phase::Crashed => lang.t("abgestürzt", "crashed").into(),
            Phase::MemoryWarning(_) => lang.t("zu wenig Speicher?", "not enough memory?").into(),
        }
    }
}

/// Warum ein Server beendet wurde.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    User,
    Agent,
    Idle,
    /// Für ein anderes Modell entladen (Grenze der gleichzeitig geladenen).
    Swapped,
    /// Einstellungen geändert oder Server entfernt.
    Settings,
    Quit,
}

impl StopReason {
    pub fn label(self, lang: Lang) -> &'static str {
        match self {
            StopReason::User => lang.t("gestoppt", "stopped"),
            StopReason::Agent => lang.t("von einem Agenten gestoppt", "stopped by an agent"),
            StopReason::Idle => lang.t("im Leerlauf entladen", "unloaded when idle"),
            StopReason::Swapped => lang.t("für ein anderes Modell entladen", "unloaded for another model"),
            StopReason::Settings => lang.t("Einstellungen geändert", "settings changed"),
            StopReason::Quit => lang.t("mit Paneldeck beendet", "ended with Paneldeck"),
        }
    }
}

/// Ergebnis der Speicher-Schätzung, wenn es nicht passt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryNote {
    pub need: memory::Need,
    pub free: memory::Free,
    /// Größter Kontext, der laut Schätzung passt (`None` = nicht einmal 4K).
    pub smaller_ctx: Option<u32>,
}

impl MemoryNote {
    pub fn text(&self, lang: Lang) -> String {
        let need = memory::gb(self.need.total(), lang);
        let free = memory::gb(self.free.ram.unwrap_or(0) + self.free.vram.unwrap_or(0), lang);
        match lang {
            Lang::De => format!("Das Modell passt laut Schätzung nicht in den freien Speicher (braucht etwa {need}, frei sind {free}). Laden kann den Rechner stark verlangsamen."),
            Lang::En => format!("By estimate the model does not fit into free memory (needs about {need}, {free} are free). Loading it can slow the computer down a lot."),
        }
    }
}

/// Wer den Start ausgelöst hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// Chat sichtbar bzw. Modell gewählt: startet nie nach einem Fehler und nie gegen eine Speicher-Warnung neu.
    Preload,
    Chat,
    User,
    /// Ein Agent (Name für den Hinweis an den Nutzer).
    Agent(String),
}

/// Alles für den Start eines Modells (von der App aus den Einstellungen gebaut).
#[derive(Clone, PartialEq)]
pub struct LaunchSpec {
    pub key: Key,
    /// Eigener Pfad zum Programm (leer = Komponente, dann PATH).
    pub program: String,
    pub opts: LlamaOpts,
    /// Kontext (`-c`), aufgelöst.
    pub ctx: u32,
    /// Entschlüsselter API-Schlüssel (nur im Speicher; geht als `LLAMA_API_KEY` an den Prozess).
    pub api_key: Option<String>,
    pub max_loaded: u32,
    /// Leerlauf (`None` = nie).
    pub idle: Option<Duration>,
}

/// `Debug` zeigt den Schlüssel nicht.
impl std::fmt::Debug for LaunchSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaunchSpec").field("key", &self.key).field("program", &self.program).field("ctx", &self.ctx).field("api_key", &self.api_key.as_ref().map(|_| "***")).field("max_loaded", &self.max_loaded).field("idle", &self.idle).finish_non_exhaustive()
    }
}

/// Bereiter Server: wohin Paneldeck die Anfragen schickt.
#[derive(Clone, PartialEq)]
pub struct Ready {
    pub port: u16,
    pub api_key: Option<String>,
    pub n_ctx: Option<u32>,
}

impl std::fmt::Debug for Ready {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ready").field("port", &self.port).field("api_key", &self.api_key.as_ref().map(|_| "***")).field("n_ctx", &self.n_ctx).finish()
    }
}

/// Warum kein bereiter Server kam.
#[derive(Clone, Debug, PartialEq)]
pub enum WaitError {
    Cancelled,
    /// Fehler mit Text für den Nutzer.
    Failed(String),
    Memory(MemoryNote),
}

/// Ausgabe eines Servers.
#[derive(Default, Debug)]
pub struct Log {
    lines: VecDeque<String>,
    /// Zeilen seit dem Start insgesamt (für `more_above`).
    pub total: u64,
}

impl Log {
    pub fn push(&mut self, line: &str) {
        let mut l: String = line.chars().filter(|c| *c != '\u{1b}').collect();
        if l.len() > LINE_MAX {
            let mut cut = LINE_MAX;
            while !l.is_char_boundary(cut) {
                cut -= 1;
            }
            l.truncate(cut);
            l.push('…');
        }
        self.lines.push_back(l);
        self.total += 1;
        while self.lines.len() > LOG_LINES {
            self.lines.pop_front();
        }
    }

    /// Letzte `n` Zeilen und ob es davor mehr gibt.
    pub fn tail(&self, n: usize) -> (Vec<String>, bool) {
        let skip = self.lines.len().saturating_sub(n);
        (self.lines.iter().skip(skip).cloned().collect(), skip > 0 || self.total > self.lines.len() as u64)
    }

    pub fn clear(&mut self) {
        self.lines.clear();
    }
}

/// Ein Server (laufend oder zuletzt gelaufen).
#[derive(Debug)]
pub struct Entry {
    /// Laufende Nummer (Kennung `llamacpp-<no>` in der Prozessliste), fest für die Laufzeit von Paneldeck.
    pub no: u64,
    pub spec: LaunchSpec,
    pub phase: Phase,
    pub message: Option<String>,
    pub exit_code: Option<i64>,
    pub log: Arc<Mutex<Log>>,
    pub port: Option<u16>,
    pub n_ctx: Option<u32>,
    pub vision: Option<bool>,
    pub build: Option<String>,
    pub origin: Option<Origin>,
    pub variant: String,
    /// Laufende Anfragen (Chats, die gerade senden oder darauf warten).
    pub busy: usize,
    pub last_used: Instant,
    /// Startzeit (Sekunden seit 1970).
    pub started_at: Option<u64>,
    queued_at: Instant,
    run_no: u64,
    stop: Arc<AtomicBool>,
    stop_reason: Option<StopReason>,
    /// Einmal mit CPU starten („Mit CPU starten“ nach einem Fehler).
    pub force_cpu: bool,
    ignore_memory: bool,
    /// Zuletzt per Agent geladen (für den Hinweis).
    pub by_agent: Option<String>,
}

/// Hinweis an die App (Toast).
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    AgentLoaded { agent: String, model: String },
    Crashed { model: String },
}

#[derive(Default)]
struct Inner {
    entries: Vec<Entry>,
    next_no: u64,
    next_gen: u64,
    notices: Vec<Notice>,
}

/// Alle verwalteten Server.
pub struct Manager {
    inner: Mutex<Inner>,
    cv: Condvar,
    /// Arbeitsordner der Prozesse (Datenordner).
    work_dir: Mutex<Option<PathBuf>>,
    /// Programmsuche (Tests ersetzen sie).
    #[allow(clippy::type_complexity)]
    resolver: Mutex<Arc<dyn Fn(&str, opts::Backend, bool) -> Result<program::Program, program::ResolveError> + Send + Sync>>,
    /// Freier Speicher (Tests ersetzen ihn).
    #[allow(clippy::type_complexity)]
    free_mem: Mutex<Arc<dyn Fn(&program::Program) -> memory::Free + Send + Sync>>,
}

/// Der eine Manager des Prozesses.
pub fn manager() -> &'static Manager {
    static M: OnceLock<Manager> = OnceLock::new();
    M.get_or_init(Manager::new)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn system_free(p: &program::Program) -> memory::Free {
    let vram = if p.cpu_only { None } else { program::devices(&p.path).and_then(|d| d.iter().filter_map(|x| x.free_mib).max()).map(|m| m * (1 << 20)) };
    memory::Free { ram: memory::free_ram(), vram }
}

impl Manager {
    pub fn new() -> Manager {
        Manager {
            inner: Mutex::new(Inner { next_no: 1, ..Default::default() }),
            cv: Condvar::new(),
            work_dir: Mutex::new(None),
            resolver: Mutex::new(Arc::new(program::resolve_system)),
            free_mem: Mutex::new(Arc::new(system_free)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_work_dir(&self, d: PathBuf) {
        *self.work_dir.lock().unwrap_or_else(|e| e.into_inner()) = Some(d);
    }

    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    pub fn set_resolver(&self, f: Arc<dyn Fn(&str, opts::Backend, bool) -> Result<program::Program, program::ResolveError> + Send + Sync>) {
        *self.resolver.lock().unwrap() = f;
    }

    #[cfg(test)]
    pub fn set_free(&self, f: Arc<dyn Fn(&program::Program) -> memory::Free + Send + Sync>) {
        *self.free_mem.lock().unwrap() = f;
    }

    /// Modell laden (falls nicht schon unterwegs). Liefert den Zustand danach.
    pub fn request(&'static self, spec: LaunchSpec, why: Why, ignore_memory: bool) -> Phase {
        let mut g = self.lock();
        let i = match g.entries.iter().position(|e| e.spec.key == spec.key) {
            Some(i) => i,
            None => {
                let no = g.next_no;
                g.next_no += 1;
                g.entries.push(Entry {
                    no,
                    spec: spec.clone(),
                    phase: Phase::Stopped(StopReason::User),
                    message: None,
                    exit_code: None,
                    log: Arc::new(Mutex::new(Log::default())),
                    port: None,
                    n_ctx: None,
                    vision: None,
                    build: None,
                    origin: None,
                    variant: String::new(),
                    busy: 0,
                    last_used: Instant::now(),
                    started_at: None,
                    queued_at: Instant::now(),
                    run_no: 0,
                    stop: Arc::new(AtomicBool::new(false)),
                    stop_reason: None,
                    force_cpu: false,
                    ignore_memory: false,
                    by_agent: None,
                });
                g.entries.len() - 1
            }
        };
        let key = spec.key.clone();
        let e = &mut g.entries[i];
        // Läuft schon: nur „benutzt“ merken. Andere Einstellungen gelten erst nach einem Neustart (Hinweis in den
        // Einstellungen; ein laufender Server wird nie still ersetzt).
        if e.phase.active() && e.phase != Phase::Stopping {
            e.last_used = Instant::now();
            return e.phase.clone();
        }
        if why == Why::Preload && matches!(e.phase, Phase::Failed | Phase::Crashed | Phase::MemoryWarning(_)) {
            return e.phase.clone();
        }
        // Speicher-Warnung bleibt, bis jemand ausdrücklich „trotzdem“ lädt.
        if !ignore_memory && matches!(e.phase, Phase::MemoryWarning(_)) && e.spec == spec {
            return e.phase.clone();
        }
        e.spec = spec;
        e.ignore_memory = ignore_memory;
        e.phase = Phase::Queued;
        e.queued_at = Instant::now();
        e.message = None;
        e.exit_code = None;
        if let Why::Agent(a) = &why {
            e.by_agent = Some(a.clone());
            g.notices.push(Notice::AgentLoaded { agent: a.clone(), model: key.model.clone() });
        }
        drop(g);
        self.pump();
        self.cv.notify_all();
        self.phase(&key).unwrap_or(Phase::Queued)
    }

    /// Wartende starten, soweit die Grenze es erlaubt (entlädt dafür unbenutzte Modelle desselben Servers).
    fn pump(&'static self) {
        let mut g = self.lock();
        let mut order: Vec<usize> = (0..g.entries.len()).filter(|&i| g.entries[i].phase == Phase::Queued).collect();
        order.sort_by_key(|&i| g.entries[i].queued_at);
        for i in order {
            let server = g.entries[i].spec.key.server.clone();
            let max = g.entries[i].spec.max_loaded.clamp(1, opts::MAX_LOADED) as usize;
            let loaded = |g: &Inner| g.entries.iter().enumerate().filter(|(j, e)| *j != i && e.spec.key.server == server && matches!(e.phase, Phase::Starting | Phase::Loading | Phase::Ready | Phase::Stopping)).count();
            while loaded(&g) >= max {
                // Am längsten unbenutztes, bereites, nicht antwortendes Modell entladen.
                let victim = g.entries.iter().enumerate().filter(|(j, e)| *j != i && e.spec.key.server == server && e.phase == Phase::Ready && e.busy == 0).min_by_key(|(_, e)| e.last_used).map(|(j, _)| j);
                match victim {
                    Some(j) => Self::stop_locked(&mut g.entries[j], StopReason::Swapped),
                    None => break,
                }
            }
            // Wird noch eines beendet, zählt es mit (der Speicher ist erst danach frei).
            if loaded(&g) >= max {
                continue;
            }
            g.next_gen += 1;
            let run_no = g.next_gen;
            let e = &mut g.entries[i];
            e.run_no = run_no;
            e.phase = Phase::Starting;
            e.stop = Arc::new(AtomicBool::new(false));
            e.stop_reason = None;
            e.port = None;
            e.n_ctx = None;
            e.started_at = Some(now_secs());
            e.last_used = Instant::now();
            let spec = e.spec.clone();
            let log = e.log.clone();
            let stop = e.stop.clone();
            let force_cpu = e.force_cpu;
            let ignore_memory = e.ignore_memory;
            log.lock().unwrap_or_else(|e| e.into_inner()).clear();
            let me: &'static Manager = self;
            std::thread::spawn(move || me.run(spec, run_no, log, stop, force_cpu, ignore_memory));
        }
    }

    fn stop_locked(e: &mut Entry, why: StopReason) {
        match e.phase {
            Phase::Queued | Phase::MemoryWarning(_) => e.phase = Phase::Stopped(why),
            Phase::Starting | Phase::Loading | Phase::Ready => {
                e.phase = Phase::Stopping;
                e.stop_reason = Some(why);
                e.stop.store(true, Ordering::SeqCst);
            }
            _ => {}
        }
    }

    /// Server beenden (Nutzer, Agent, Einstellungen). Ein Server, der gerade antwortet, wird nur vom Nutzer beendet –
    /// die laufende Antwort bricht dann ab. `false`, wenn es keinen gibt.
    pub fn stop(&'static self, key: &Key, why: StopReason) -> bool {
        let mut g = self.lock();
        let Some(e) = g.entries.iter_mut().find(|e| &e.spec.key == key) else { return false };
        Self::stop_locked(e, why);
        drop(g);
        self.cv.notify_all();
        self.pump();
        true
    }

    /// Neu starten (gleiche Einstellungen, `spec` = neue, falls die App sie hat). `cpu` = einmal mit CPU.
    pub fn restart(&'static self, key: &Key, spec: Option<LaunchSpec>, cpu: bool, why: Why) -> Phase {
        let spec = {
            let mut g = self.lock();
            let Some(e) = g.entries.iter_mut().find(|e| &e.spec.key == key) else {
                drop(g);
                return match spec {
                    Some(s) => self.request(s, why, false),
                    None => Phase::Stopped(StopReason::User),
                };
            };
            e.force_cpu = cpu;
            if e.phase.active() {
                Self::stop_locked(e, StopReason::User);
            }
            spec.unwrap_or_else(|| e.spec.clone())
        };
        // Erst nach dem Ende des alten Prozesses starten (der Port ist dann frei).
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let busy = self.phase(key).is_some_and(|p| p == Phase::Stopping);
            if !busy || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.request(spec, why, false)
    }

    /// Einstellung „Trotzdem laden“ bzw. kleinerer Kontext nach einer Speicher-Warnung.
    pub fn load_anyway(&'static self, spec: LaunchSpec) -> Phase {
        self.request(spec, Why::User, true)
    }

    /// Alle beenden (Paneldeck schließt).
    pub fn stop_all(&self) {
        let mut g = self.lock();
        for e in g.entries.iter_mut() {
            Self::stop_locked(e, StopReason::Quit);
        }
        drop(g);
        self.cv.notify_all();
    }

    /// Warten, bis alle Prozesse beendet sind (höchstens `max`).
    pub fn wait_all_stopped(&self, max: Duration) {
        let end = Instant::now() + max;
        while Instant::now() < end && self.lock().entries.iter().any(|e| e.phase == Phase::Stopping) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Server von Modellen, die es nicht mehr gibt (Modell bzw. Server entfernt), beenden und vergessen.
    pub fn retain(&'static self, keep: impl Fn(&Key) -> bool) {
        let mut g = self.lock();
        for e in g.entries.iter_mut().filter(|e| !keep(&e.spec.key)) {
            Self::stop_locked(e, StopReason::Settings);
        }
        g.entries.retain(|e| keep(&e.spec.key) || e.phase == Phase::Stopping);
        drop(g);
        self.cv.notify_all();
    }

    /// Je Bild: Leerlauf prüfen, Warteschlange weiterschalten. Liefert, ob noch etwas unterwegs ist (für das Neuzeichnen).
    pub fn tick(&'static self) -> bool {
        let mut g = self.lock();
        let now = Instant::now();
        for e in g.entries.iter_mut() {
            if e.phase == Phase::Ready && e.busy == 0 {
                if let Some(idle) = e.spec.idle {
                    if now.duration_since(e.last_used) >= idle {
                        e.log.lock().unwrap_or_else(|x| x.into_inner()).push(&format!("[paneldeck] unloaded after {} min without requests", idle.as_secs() / 60));
                        Self::stop_locked(e, StopReason::Idle);
                    }
                }
            }
        }
        let busy = g.entries.iter().any(|e| matches!(e.phase, Phase::Queued | Phase::Starting | Phase::Loading | Phase::Stopping));
        drop(g);
        self.pump();
        busy
    }

    /// Hinweise für die App abholen.
    pub fn take_notices(&self) -> Vec<Notice> {
        std::mem::take(&mut self.lock().notices)
    }

    pub fn phase(&self, key: &Key) -> Option<Phase> {
        self.lock().entries.iter().find(|e| &e.spec.key == key).map(|e| e.phase.clone())
    }

    /// Anfrage beginnt (zählt bis zum Ende als „antwortet“; Leerlauf und Wechsel warten).
    pub fn begin_use(&'static self, key: &Key) -> UseGuard {
        let mut g = self.lock();
        if let Some(e) = g.entries.iter_mut().find(|e| &e.spec.key == key) {
            e.busy += 1;
            e.last_used = Instant::now();
        }
        UseGuard { key: key.clone(), mgr: self }
    }

    fn end_use(&'static self, key: &Key) {
        let mut g = self.lock();
        if let Some(e) = g.entries.iter_mut().find(|e| &e.spec.key == key) {
            e.busy = e.busy.saturating_sub(1);
            e.last_used = Instant::now();
        }
        drop(g);
        self.pump();
    }

    /// Warten, bis der Server bereit ist (oder scheitert). `cancel` bricht ab.
    pub fn wait_ready(&'static self, key: &Key, cancel: &AtomicBool, lang: Lang) -> Result<Ready, WaitError> {
        let mut g = self.lock();
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(WaitError::Cancelled);
            }
            let Some(e) = g.entries.iter().find(|e| &e.spec.key == key) else { return Err(WaitError::Failed(lang.t("Das Modell ist nicht mehr eingerichtet.", "The model is no longer set up.").into())) };
            match &e.phase {
                Phase::Ready => return Ok(Ready { port: e.port.unwrap_or(0), api_key: e.spec.api_key.clone(), n_ctx: e.n_ctx }),
                Phase::Failed => return Err(WaitError::Failed(failure_text(e, lang))),
                Phase::Crashed => return Err(WaitError::Failed(failure_text(e, lang))),
                Phase::MemoryWarning(m) => return Err(WaitError::Memory(m.clone())),
                Phase::Stopped(r) => {
                    return Err(WaitError::Failed(match lang {
                        Lang::De => format!("Der llama.cpp-Server wurde beendet ({}).", r.label(lang)),
                        Lang::En => format!("The llama.cpp server was ended ({}).", r.label(lang)),
                    }))
                }
                _ => {}
            }
            g = self.cv.wait_timeout(g, Duration::from_millis(200)).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0);
        }
    }

    /// Momentaufnahme aller Server (Reiter „Prozesse“, MCP).
    pub fn snapshot(&self) -> Vec<Status> {
        self.lock().entries.iter().map(Status::of).collect()
    }

    pub fn status(&self, key: &Key) -> Option<Status> {
        self.lock().entries.iter().find(|e| &e.spec.key == key).map(Status::of)
    }

    pub fn status_no(&self, no: u64) -> Option<Status> {
        self.lock().entries.iter().find(|e| e.no == no).map(Status::of)
    }

    /// Letzte `n` Zeilen der Ausgabe.
    pub fn log_tail(&self, no: u64, n: usize) -> Option<(Vec<String>, bool)> {
        let log = self.lock().entries.iter().find(|e| e.no == no).map(|e| e.log.clone())?;
        let r = log.lock().unwrap_or_else(|e| e.into_inner()).tail(n);
        Some(r)
    }

    pub fn clear_log(&self, no: u64) {
        if let Some(l) = self.lock().entries.iter().find(|e| e.no == no).map(|e| e.log.clone()) {
            l.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
    }

    fn update(&self, key: &Key, run_no: u64, f: impl FnOnce(&mut Entry)) -> bool {
        let mut g = self.lock();
        let ok = match g.entries.iter_mut().find(|e| &e.spec.key == key && e.run_no == run_no) {
            Some(e) => {
                f(e);
                true
            }
            None => false,
        };
        drop(g);
        self.cv.notify_all();
        ok
    }

    /// Ein Lauf: Programm suchen und prüfen, Speicher schätzen, Port wählen, starten, auf `/health` warten, überwachen.
    fn run(&'static self, spec: LaunchSpec, run_no: u64, log: Arc<Mutex<Log>>, stop: Arc<AtomicBool>, force_cpu: bool, ignore_memory: bool) {
        let key = spec.key.clone();
        let lang = crate::state::lang();
        let say = |l: &str| log.lock().unwrap_or_else(|e| e.into_inner()).push(&format!("[paneldeck] {l}"));
        let fail = |msg: String| {
            say(&msg);
            self.update(&key, run_no, |e| {
                e.phase = Phase::Failed;
                e.message = Some(msg);
            });
            self.pump();
        };
        let resolver = self.resolver.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let prog = match resolver(&spec.program, spec.opts.backend, force_cpu) {
            Ok(p) => p,
            Err(e) => return fail(e.text(lang)),
        };
        say(&format!("program: {} ({})", prog.path.display(), prog.origin.label(Lang::En)));
        let Some(feat) = program::features(&prog.path) else { return fail(lang.t("llama-server antwortet nicht auf --help (kein llama-server oder beschädigt).", "llama-server does not answer --help (not llama-server or damaged).").into()) };
        let missing = opts::missing_features(&feat);
        if !missing.is_empty() {
            return fail(match lang {
                Lang::De => format!("Diese llama.cpp-Version ist zu alt für Paneldeck (es fehlen {}). Bitte ein neueres llama.cpp installieren.", missing.join(", ")),
                Lang::En => format!("This llama.cpp version is too old for Paneldeck (missing {}). Please install a newer llama.cpp.", missing.join(", ")),
            });
        }
        if !std::path::Path::new(&spec.opts.file).is_file() {
            return fail(match lang {
                Lang::De => format!("Die Modelldatei fehlt: {}", spec.opts.file),
                Lang::En => format!("The model file is missing: {}", spec.opts.file),
            });
        }
        // Speicher schätzen (warnen, nie verhindern: „Trotzdem laden“ übergeht die Warnung).
        if !ignore_memory {
            let free = (self.free_mem.lock().unwrap_or_else(|e| e.into_inner()).clone())(&prog);
            if let Some(note) = memory_check(&spec, &prog, &free) {
                say(&format!("memory warning: needs about {} MB, {} MB free", note.need.total() >> 20, (free.ram.unwrap_or(0) + free.vram.unwrap_or(0)) >> 20));
                self.update(&key, run_no, |e| e.phase = Phase::MemoryWarning(note));
                self.pump();
                return;
            }
        }
        // Port: gewünschter bzw. Standard, sonst der nächste freie (außer „genau dieser Port“).
        let want = spec.opts.port.unwrap_or(opts::DEFAULT_PORT);
        let taken: Vec<u16> = self.lock().entries.iter().filter(|e| e.spec.key != key && e.phase.active()).filter_map(|e| e.port).collect();
        let host = if spec.opts.host_all { std::net::Ipv4Addr::UNSPECIFIED } else { std::net::Ipv4Addr::LOCALHOST };
        let Some(port) = pick_port(host, want, spec.opts.exact_port, &taken) else {
            return fail(match (lang, spec.opts.exact_port) {
                (Lang::De, true) => format!("Port {want} ist belegt (eingestellt: genau dieser Port)."),
                (Lang::En, true) => format!("Port {want} is in use (set to: exactly this port)."),
                (Lang::De, false) => format!("Kein freier Port ab {want} gefunden."),
                (Lang::En, false) => format!("No free port found from {want} on."),
            });
        };
        if port != want {
            say(&format!("port {want} is in use – using {port}"));
        }
        let args = opts::build_args(&opts::ArgInput { opts: &spec.opts, ctx: spec.ctx, port, cpu_only: prog.cpu_only }, &feat);
        say(&format!("starting llama-server with {} arguments (context {}, port {port})", args.len(), spec.ctx));
        let mut cmd = std::process::Command::new(&prog.path);
        cmd.args(&args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let wd = self.work_dir.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(std::env::temp_dir);
        cmd.current_dir(&wd);
        for (k, _) in std::env::vars_os() {
            if k.to_str().is_some_and(opts::scrubbed_env) {
                cmd.env_remove(&k);
            }
        }
        if let Some(k) = spec.api_key.as_deref().filter(|k| !k.is_empty()) {
            cmd.env("LLAMA_API_KEY", k);
        }
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
        crate::platform::process::hide_window(&mut cmd);
        let job = crate::platform::process::SessionJob::new();
        if let Some(j) = &job {
            j.kill_on_close();
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return fail(format!("{} {e}", lang.t("Start fehlgeschlagen:", "Failed to start:"))),
        };
        #[cfg(windows)]
        if let Some(j) = &job {
            use std::os::windows::io::AsRawHandle;
            j.adopt(child.as_raw_handle(), child.id());
        }
        #[cfg(unix)]
        if let Some(j) = &job {
            j.adopt_pid(child.id());
        }
        let mut readers = Vec::new();
        for s in [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)].into_iter().flatten() {
            let log = log.clone();
            readers.push(std::thread::spawn(move || {
                let mut r = BufReader::new(s);
                let mut buf = Vec::new();
                while let Ok(n) = crate::lsp::client::read_capped_line(&mut r, LINE_MAX, &mut buf) {
                    if n == 0 {
                        break;
                    }
                    let line = String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string();
                    log.lock().unwrap_or_else(|e| e.into_inner()).push(&line);
                }
            }));
        }
        let origin = prog.origin;
        let variant = prog.variant.clone();
        if !self.update(&key, run_no, |e| {
            e.phase = Phase::Loading;
            e.port = Some(port);
            e.origin = Some(origin);
            e.variant = variant;
        }) {
            stop.store(true, Ordering::SeqCst);
        }
        let key_s = spec.api_key.clone().filter(|k| !k.is_empty());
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
                if let Ok((200, _)) = http_get(port, "/health", None, Duration::from_secs(2)) {
                    ready = true;
                    let props = http_get(port, "/props", key_s.as_deref(), Duration::from_secs(5)).ok().filter(|(c, _)| *c == 200).and_then(|(_, b)| serde_json::from_str::<serde_json::Value>(&b).ok());
                    let n_ctx = props.as_ref().and_then(|p| p["default_generation_settings"]["n_ctx"].as_u64()).map(|n| n.min(u32::MAX as u64) as u32);
                    let vision = props.as_ref().and_then(|p| p["modalities"]["vision"].as_bool());
                    let build = props.as_ref().and_then(|p| p["build_info"].as_str().map(str::to_string));
                    say(&format!("ready on port {port}{}", n_ctx.map(|n| format!(", context {n}")).unwrap_or_default()));
                    self.update(&key, run_no, |e| {
                        e.phase = Phase::Ready;
                        e.n_ctx = n_ctx;
                        e.vision = vision;
                        e.build = build;
                        e.last_used = Instant::now();
                    });
                    continue;
                }
                std::thread::sleep(HEALTH_EVERY);
            } else {
                std::thread::sleep(Duration::from_millis(200));
            }
        };
        drop(job);
        // Die letzten Zeilen der Ausgabe abwarten (die Absturzmeldung zeigt sie), höchstens kurz.
        let until = Instant::now() + Duration::from_secs(2);
        while readers.iter().any(|r| !r.is_finished()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        match code {
            Err(c) => {
                say("stopped");
                self.update(&key, run_no, |e| {
                    e.phase = Phase::Stopped(e.stop_reason.unwrap_or(StopReason::User));
                    e.exit_code = c;
                    e.port = None;
                });
            }
            Ok(c) => {
                say(&format!("llama-server ended unexpectedly (exit code {})", c.map(|c| c.to_string()).unwrap_or_else(|| "?".into())));
                let model = key.model.clone();
                self.update(&key, run_no, |e| {
                    e.phase = Phase::Crashed;
                    e.exit_code = c;
                    e.port = None;
                    e.message = Some(crash_hint(c, lang));
                });
                self.lock().notices.push(Notice::Crashed { model });
            }
        }
        self.cv.notify_all();
        self.pump();
    }
}

impl Default for Manager {
    fn default() -> Self {
        Manager::new()
    }
}

/// Hält eine Anfrage als „antwortet“ fest, bis sie fallengelassen wird.
pub struct UseGuard {
    key: Key,
    mgr: &'static Manager,
}

impl Drop for UseGuard {
    fn drop(&mut self) {
        self.mgr.end_use(&self.key);
    }
}

/// Text zum Exit-Code (Windows: fehlende DLL = Laufzeit von Visual C++ oder Treiber).
fn crash_hint(code: Option<i64>, lang: Lang) -> String {
    let c = code.map(|c| c as u32);
    match c {
        // STATUS_DLL_NOT_FOUND
        Some(0xC000_0135) => lang.t("Eine DLL fehlt – meist die Laufzeit „Microsoft Visual C++ Redistributable (x64)“ oder beim CUDA-Build die CUDA-DLLs.", "A DLL is missing – usually the “Microsoft Visual C++ Redistributable (x64)” runtime, or the CUDA DLLs for a CUDA build.").into(),
        // STATUS_ILLEGAL_INSTRUCTION
        Some(0xC000_001D) => lang.t("Der Prozessor kennt einen Befehl dieses Builds nicht – den CPU-Build versuchen.", "The processor does not know an instruction of this build – try the CPU build.").into(),
        _ => lang.t("Der llama.cpp-Server ist unerwartet beendet. Die letzten Zeilen seiner Ausgabe stehen unten; die ganze Ausgabe im Reiter „Prozesse“.", "The llama.cpp server ended unexpectedly. The last lines of its output are below; the whole output is in the Processes tab.").into(),
    }
}

/// Meldung für einen Chat: Grund plus die letzten Zeilen der Ausgabe.
pub fn failure_text(e: &Entry, lang: Lang) -> String {
    let head = match &e.phase {
        Phase::Crashed => match lang {
            Lang::De => format!("llama.cpp ist abgestürzt (Exit-Code {}). {}", e.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()), e.message.clone().unwrap_or_default()),
            Lang::En => format!("llama.cpp crashed (exit code {}). {}", e.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()), e.message.clone().unwrap_or_default()),
        },
        _ => e.message.clone().unwrap_or_else(|| Phase::Failed.label(lang)),
    };
    let (lines, _) = e.log.lock().unwrap_or_else(|x| x.into_inner()).tail(CRASH_LINES);
    let lines: Vec<String> = lines.into_iter().filter(|l| !l.starts_with("[paneldeck]")).collect();
    if lines.is_empty() || e.phase != Phase::Crashed {
        head
    } else {
        format!("{head}\n\n{}", lines.join("\n"))
    }
}

/// Speicher prüfen: `Some`, wenn es laut Schätzung nicht passt.
pub fn memory_check(spec: &LaunchSpec, prog: &program::Program, free: &memory::Free) -> Option<MemoryNote> {
    let info = super::scan::header(std::path::Path::new(&spec.opts.file)).ok().unwrap_or_default();
    let weights = model_bytes(&spec.opts);
    let (offload, kv_gpu) = offload_of(&spec.opts, &info, prog.cpu_only);
    let kv = memory::kv_bytes(&info, spec.ctx, spec.opts.cache_type_k.as_deref(), spec.opts.cache_type_v.as_deref());
    let need = memory::estimate(weights, kv, offload, kv_gpu);
    if memory::fits(&need, free) != Some(false) {
        return None;
    }
    let smaller = memory::largest_fitting_ctx(weights, &info, spec.ctx.saturating_sub(1).max(4096), offload, kv_gpu, spec.opts.cache_type_k.as_deref(), spec.opts.cache_type_v.as_deref(), free).filter(|c| *c < spec.ctx);
    Some(MemoryNote { need, free: *free, smaller_ctx: smaller })
}

/// Wie viel auf die GPU kommt (für die Schätzung).
pub fn offload_of(o: &LlamaOpts, info: &GgufInfo, cpu_only: bool) -> (memory::Offload, bool) {
    if cpu_only || o.backend == opts::Backend::Cpu {
        return (memory::Offload::None, false);
    }
    let f = match o.gpu_layers {
        opts::GpuLayers::N(0) => return (memory::Offload::None, false),
        opts::GpuLayers::N(n) => info.block_count.map_or(1.0, |b| (n as f64 / (b.max(1) + 1) as f64).min(1.0)),
        opts::GpuLayers::Auto | opts::GpuLayers::All => 1.0,
    };
    (memory::Offload::Layers(f), !o.no_kv_offload)
}

/// Größe der Modelldatei (alle Teile) samt Projektor.
pub fn model_bytes(o: &LlamaOpts) -> u64 {
    let p = std::path::Path::new(&o.file);
    let mut total = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if let (Some((1, n)), Some(dir)) = (super::gguf::split_part(&name), p.parent()) {
        let stem = super::gguf::model_stem(&name);
        for i in 2..=n {
            total += std::fs::metadata(dir.join(format!("{stem}-{i:05}-of-{n:05}.gguf"))).map(|m| m.len()).unwrap_or(0);
        }
    }
    if !o.mmproj.is_empty() {
        total += std::fs::metadata(&o.mmproj).map(|m| m.len()).unwrap_or(0);
    }
    total
}

/// Freien Port suchen: `want`, sonst die folgenden (außer `exact`); `taken` = schon vergebene eigener Server.
pub fn pick_port(host: std::net::Ipv4Addr, want: u16, exact: bool, taken: &[u16]) -> Option<u16> {
    let free = |p: u16| !taken.contains(&p) && std::net::TcpListener::bind((host, p)).is_ok() && (host == std::net::Ipv4Addr::LOCALHOST || std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, p)).is_ok());
    if exact {
        return free(want).then_some(want);
    }
    (0..opts::PORT_TRIES).filter_map(|i| want.checked_add(i)).find(|p| free(*p))
}

/// Kleines HTTP-GET an den eigenen Server auf 127.0.0.1 (ohne Proxy; nur für `/health`, `/props`, `/v1/models`).
pub fn http_get(port: u16, path: &str, key: Option<&str>, timeout: Duration) -> Result<(u16, String), String> {
    let addr = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port));
    let mut s = std::net::TcpStream::connect_timeout(&addr, timeout.min(Duration::from_secs(2))).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    let auth = key.map(|k| format!("Authorization: Bearer {k}\r\n")).unwrap_or_default();
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\n{auth}Connection: close\r\n\r\n").map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    s.take(4 << 20).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text.split_once("\r\n\r\n").ok_or("bad response")?;
    let code: u16 = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("bad status")?;
    let chunked = head.lines().any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
    let body = if chunked { dechunk(body) } else { body.to_string() };
    Ok((code, body))
}

fn dechunk(mut s: &str) -> String {
    let mut out = String::new();
    while let Some((len, rest)) = s.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(len.trim().split(';').next().unwrap_or(""), 16) else { break };
        if n == 0 || rest.len() < n {
            break;
        }
        out.push_str(&rest[..n]);
        s = rest[n..].strip_prefix("\r\n").unwrap_or(&rest[n..]);
    }
    out
}

/// Zustand eines Servers für Anzeige und MCP (ohne Pfade, Ports oder Schlüssel außer `port` für die eigene Anzeige).
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub no: u64,
    pub key: Key,
    pub phase: Phase,
    pub message: Option<String>,
    pub exit_code: Option<i64>,
    pub port: Option<u16>,
    pub n_ctx: Option<u32>,
    pub vision: Option<bool>,
    pub build: Option<String>,
    pub origin: Option<Origin>,
    pub variant: String,
    pub busy: usize,
    pub started_at: Option<u64>,
    pub ctx: u32,
    pub jinja: bool,
    pub host_all: bool,
    pub force_cpu: bool,
    pub idle_left: Option<Duration>,
}

impl Status {
    fn of(e: &Entry) -> Status {
        let idle_left = e.spec.idle.filter(|_| e.phase == Phase::Ready && e.busy == 0).map(|d| d.saturating_sub(e.last_used.elapsed()));
        Status {
            no: e.no,
            key: e.spec.key.clone(),
            phase: e.phase.clone(),
            message: e.message.clone(),
            exit_code: e.exit_code,
            port: e.port,
            n_ctx: e.n_ctx,
            vision: e.vision,
            build: e.build.clone(),
            origin: e.origin,
            variant: e.variant.clone(),
            busy: e.busy,
            started_at: e.started_at,
            ctx: e.spec.ctx,
            jinja: e.spec.opts.jinja,
            host_all: e.spec.opts.host_all,
            force_cpu: e.force_cpu,
            idle_left,
        }
    }

    /// Kennung in der Prozessliste.
    pub fn process_id(&self) -> String {
        format!("llamacpp-{}", self.no)
    }

    /// Name in der Prozessliste.
    pub fn process_name(&self) -> String {
        format!("llama.cpp: {}", self.key.model)
    }
}

/// Banner im Chat (Laden, Fehler, Speicher-Warnung) – `None`, wenn nichts zu zeigen ist.
pub fn banner(st: &Status, lang: Lang, log: &[String]) -> Option<(String, bool)> {
    match &st.phase {
        Phase::Queued => Some((lang.t("Das Modell wartet, bis ein anderes seine Antwort beendet hat …", "The model waits until another one has finished its answer …").into(), false)),
        Phase::Starting | Phase::Loading => Some((lang.t("Modell wird geladen …", "Model is loading …").into(), false)),
        Phase::MemoryWarning(m) => Some((m.text(lang), true)),
        Phase::Failed => Some((st.message.clone().unwrap_or_default(), true)),
        Phase::Crashed => {
            let mut t = match lang {
                Lang::De => format!("llama.cpp ist abgestürzt (Exit-Code {}). {}", st.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()), st.message.clone().unwrap_or_default()),
                Lang::En => format!("llama.cpp crashed (exit code {}). {}", st.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()), st.message.clone().unwrap_or_default()),
            };
            let lines: Vec<&String> = log.iter().filter(|l| !l.starts_with("[paneldeck]")).collect();
            if !lines.is_empty() {
                t.push_str("\n\n");
                t.push_str(&lines.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n"));
            }
            Some((t, true))
        }
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn log_ring_ports_and_chunked_bodies() {
        let mut l = Log::default();
        for i in 0..(LOG_LINES + 5) {
            l.push(&format!("line {i}\u{1b}[0m"));
        }
        let (t, more) = l.tail(2);
        assert_eq!(t, vec![format!("line {}[0m", LOG_LINES + 3), format!("line {}[0m", LOG_LINES + 4)]);
        assert!(more);
        l.push(&"x".repeat(LINE_MAX + 10));
        assert!(l.tail(1).0[0].ends_with('…'));
        assert_eq!(dechunk("5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"), "hello world");
        // belegter Port: der nächste freie; „genau dieser“ = keiner
        let l = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let busy = l.local_addr().unwrap().port();
        assert_eq!(pick_port(std::net::Ipv4Addr::LOCALHOST, busy, true, &[]), None);
        let p = pick_port(std::net::Ipv4Addr::LOCALHOST, busy, false, &[]).unwrap();
        assert!(p > busy);
        let q = pick_port(std::net::Ipv4Addr::LOCALHOST, p, false, &[p]).unwrap();
        assert_ne!(q, p, "von einem eigenen Server belegt");
    }

    #[test]
    fn phases_map_to_the_public_values() {
        assert_eq!(Phase::Ready.model_state(), "loaded");
        assert_eq!(Phase::Loading.model_state(), "loading");
        assert_eq!(Phase::Queued.model_state(), "loading");
        assert_eq!(Phase::Crashed.model_state(), "error");
        assert_eq!(Phase::Stopped(StopReason::Idle).model_state(), "off");
        assert_eq!(Phase::Loading.process_status(), "running");
        assert_eq!(Phase::Crashed.process_status(), "crashed");
        assert_eq!(Phase::Failed.process_status(), "failed");
        for p in [Phase::Queued, Phase::Starting, Phase::Loading, Phase::Ready, Phase::Stopping, Phase::Failed, Phase::Crashed, Phase::Stopped(StopReason::Swapped)] {
            assert_ne!(p.label(Lang::De), p.label(Lang::En));
        }
        assert_ne!(crash_hint(Some(0xC000_0135u32 as i32 as i64), Lang::En), crash_hint(Some(1), Lang::En));
    }
}
