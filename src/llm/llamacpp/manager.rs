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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
/// Leerer Unterordner des Arbeitsordners für `--video-ffmpeg-dir`: llama-server findet dort kein ffmpeg/ffprobe und
/// startet keines aus dem PATH (Videos gehen dann nicht; Paneldeck schickt keine).
pub const NO_FFMPEG_DIR: &str = "no-ffmpeg";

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

    /// Steht der Eintrag in der Prozessliste (Seitenleiste, MCP `list_processes`)? Ein normal beendeter Server
    /// (gestoppt, Leerlauf, Modellwechsel) verschwindet von selbst (#431); abgestürzte, nicht gestartete und
    /// Speicher-Warnungen bleiben, bis sie entfernt oder neu gestartet werden.
    pub fn listed(&self) -> bool {
        !matches!(self, Phase::Stopped(_))
    }

    /// Lässt sich der Eintrag aus der Liste entfernen (Kontextmenü „Entfernen“)? Nur wenn kein Prozess läuft.
    pub fn removable(&self) -> bool {
        matches!(self, Phase::Failed | Phase::Crashed | Phase::MemoryWarning(_) | Phase::Stopped(_))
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
    /// Aus der genauen Berechnung mit `llama-fit-params` (sonst die grobe Schätzung, ≈; #409).
    pub exact: bool,
}

impl MemoryNote {
    pub fn text(&self, lang: Lang) -> String {
        let need = memory::gb(self.need.total(), lang);
        let free = memory::gb(self.free.ram.unwrap_or(0) + self.free.vram.unwrap_or(0), lang);
        match (lang, self.exact) {
            (Lang::De, false) => format!("Das Modell passt laut Schätzung (≈) nicht in den freien Speicher (braucht etwa {need}, frei sind {free}). Laden kann den Rechner stark verlangsamen."),
            (Lang::En, false) => format!("By estimate (≈) the model does not fit into free memory (needs about {need}, {free} are free). Loading it can slow the computer down a lot."),
            (Lang::De, true) => format!("Das Modell passt laut genauer Berechnung (exakt) nicht in den freien Speicher (braucht {need}, frei sind {free}). Laden kann den Rechner stark verlangsamen."),
            (Lang::En, true) => format!("By exact calculation (exact) the model does not fit into free memory (needs {need}, {free} are free). Loading it can slow the computer down a lot."),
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
    /// KI-Inline-Vervollständigung von selbst (Tipp-Pause, #397): wie `Preload`, startet außerdem nie ein vom Nutzer
    /// gestopptes Modell neu und verdrängt nie ein anderes – lädt nur, wenn neben den geladenen Modellen desselben
    /// Servers Platz ist (Review 3.5.0).
    Inline,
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
    /// Sicherheitsabstand je Gerät für die genaue Speicher-Prüfung in MiB (`-fitt`, #409).
    pub fit_margin_mib: u32,
    /// Genaue Speicher-Prüfung mit `llama-fit-params` (Einstellung des Servers, Standard an).
    pub fit_preview: bool,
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

/// Vorsilbe der eigenen Zeilen von Paneldeck in der Ausgabe eines Servers.
pub const OWN_PREFIX: &str = "[paneldeck] ";

/// Eine Zeile der Ausgabe. Eigene Zeilen von Paneldeck haben eine Fassung für Agenten ohne Pfade und Ports
/// (`read_process_output`); Zeilen des Servers sind seine eigene Ausgabe und gehen unverändert (als nicht
/// vertrauenswürdig gekennzeichnet) an Agenten.
#[derive(Debug)]
struct Line {
    text: String,
    agent: Option<String>,
}

/// Ausgabe eines Servers.
#[derive(Default, Debug)]
pub struct Log {
    lines: VecDeque<Line>,
    /// Zeilen seit dem Start insgesamt (für `more_above`).
    pub total: u64,
}

fn clean_line(line: &str) -> String {
    let mut l: String = line.chars().filter(|c| *c != '\u{1b}').collect();
    if l.len() > LINE_MAX {
        let mut cut = LINE_MAX;
        while !l.is_char_boundary(cut) {
            cut -= 1;
        }
        l.truncate(cut);
        l.push('…');
    }
    l
}

impl Log {
    /// Zeile des Servers.
    pub fn push(&mut self, line: &str) {
        self.push_line(Line { text: clean_line(line), agent: None });
    }

    /// Eigene Zeile von Paneldeck: `text` für den Nutzer, `agent` ohne Pfade und Ports (beide ohne Vorsilbe).
    pub fn push_own(&mut self, text: &str, agent: &str) {
        self.push_line(Line { text: clean_line(&format!("{OWN_PREFIX}{text}")), agent: Some(clean_line(&format!("{OWN_PREFIX}{agent}"))) });
    }

    fn push_line(&mut self, l: Line) {
        self.lines.push_back(l);
        self.total += 1;
        while self.lines.len() > LOG_LINES {
            self.lines.pop_front();
        }
    }

    /// Letzte `n` Zeilen und ob es davor mehr gibt.
    pub fn tail(&self, n: usize) -> (Vec<String>, bool) {
        let skip = self.lines.len().saturating_sub(n);
        (self.lines.iter().skip(skip).map(|l| l.text.clone()).collect(), skip > 0 || self.total > self.lines.len() as u64)
    }

    /// Wie [`Log::tail`], aber eigene Zeilen in der Fassung für Agenten.
    pub fn tail_agent(&self, n: usize) -> (Vec<String>, bool) {
        let skip = self.lines.len().saturating_sub(n);
        (self.lines.iter().skip(skip).map(|l| l.agent.clone().unwrap_or_else(|| l.text.clone())).collect(), skip > 0 || self.total > self.lines.len() as u64)
    }

    pub fn clear(&mut self) {
        self.lines.clear();
    }

    /// Zeilen für Agenten ab der laufenden Nummer `from` (#460, Lese-Cursor; Nummern zählen ab dem Start, `total`):
    /// (höchstens `n` Zeilen, nächste Nummer, schon verworfene Zeilen ab `from`, es gibt weitere).
    pub fn since_agent(&self, from: u64, n: usize) -> (Vec<String>, u64, u64, bool) {
        let first = self.total - self.lines.len() as u64;
        let start = from.clamp(first, self.total);
        let lost = first.saturating_sub(from);
        let lines: Vec<String> = self.lines.iter().skip((start - first) as usize).take(n).map(|l| l.agent.clone().unwrap_or_else(|| l.text.clone())).collect();
        let next = start + lines.len() as u64;
        (lines, next, lost, next < self.total)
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
    /// [`Entry::message`] ohne Pfade und Ports (für Agenten).
    pub message_agent: Option<String>,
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
    /// Ein Chat steckt mit diesem Modell mitten in einer Runde (zwischen Werkzeugschritten, wartet auf eine Freigabe
    /// …), auch wenn gerade keine Anfrage läuft – setzt die App je Bild ([`Manager::set_held`]).
    held: bool,
    /// Nach dem Ende des laufenden Prozesses mit diesen Angaben neu starten (Neustart, Anfrage während des Beendens,
    /// Adresse von 0.0.0.0 auf 127.0.0.1 zurückgestellt).
    restart_spec: Option<LaunchSpec>,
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
    /// Vom Nutzer gestoppt (seit dem letzten Start): [`Why::Inline`] lädt es dann nicht von selbst neu.
    user_stopped: bool,
    /// Bedarf laut genauer Berechnung beim Start (`llama-fit-params`, #409): sein eigener Anteil am belegten Speicher.
    pub fit_need: Option<memory::Need>,
}

impl Entry {
    /// Neuer, noch nicht gestarteter Eintrag.
    fn new(no: u64, spec: LaunchSpec) -> Entry {
        Entry {
            no,
            spec,
            phase: Phase::Stopped(StopReason::User),
            message: None,
            message_agent: None,
            exit_code: None,
            log: Arc::new(Mutex::new(Log::default())),
            port: None,
            n_ctx: None,
            vision: None,
            build: None,
            origin: None,
            variant: String::new(),
            busy: 0,
            held: false,
            restart_spec: None,
            last_used: Instant::now(),
            started_at: None,
            queued_at: Instant::now(),
            run_no: 0,
            stop: Arc::new(AtomicBool::new(false)),
            stop_reason: None,
            force_cpu: false,
            ignore_memory: false,
            by_agent: None,
            user_stopped: false,
            fit_need: None,
        }
    }

    /// Antwortet das Modell gerade (eine Anfrage läuft oder ein Chat ist mitten in einer Runde)? Dann wird es nie
    /// entladen – weder im Leerlauf noch für ein anderes Modell noch von einem Agenten.
    pub fn answering(&self) -> bool {
        self.busy > 0 || self.held
    }

    /// Der Prozess ist beendet: neu einreihen, wenn ein Neustart ansteht, sonst `Stopped`.
    fn stopped(&mut self) {
        self.port = None;
        match self.restart_spec.take() {
            Some(s) => {
                self.spec = s;
                self.phase = Phase::Queued;
                self.queued_at = Instant::now();
                self.message = None;
                self.message_agent = None;
                self.exit_code = None;
            }
            None => self.phase = Phase::Stopped(self.stop_reason.unwrap_or(StopReason::User)),
        }
    }
}

/// Pfade in einem Text durch ihren Dateinamen ersetzen (Meldungen für Agenten).
fn redact(text: &str, paths: &[&str]) -> String {
    let mut t = text.to_string();
    for p in paths.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        // Letzter Teil nach `/` oder `\` – auf jeder Plattform (unter Unix kennt `Path` keinen Backslash).
        let name = p.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default().to_string();
        t = t.replace(p, &name);
    }
    t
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
    /// Keine neuen Prozesse starten, solange > 0 (die Komponente wird ersetzt, [`Manager::hold_starts`]; ein Zähler, weil sich
    /// Sperren überlappen können – Update und Knopf „llama.cpp installieren“, G12).
    hold: AtomicUsize,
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
    let vram = if p.cpu_only { None } else { program::devices_fresh(&p.path, program::FREE_MAX_AGE).and_then(|d| d.iter().filter_map(|x| x.free_mib).max()).map(|m| m * (1 << 20)) };
    memory::Free { ram: memory::free_ram(), vram }
}

impl Manager {
    pub fn new() -> Manager {
        Manager {
            inner: Mutex::new(Inner { next_no: 1, ..Default::default() }),
            cv: Condvar::new(),
            hold: AtomicUsize::new(0),
            work_dir: Mutex::new(None),
            resolver: Mutex::new(Arc::new(program::resolve_system)),
            free_mem: Mutex::new(Arc::new(system_free)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Arbeitsordner der Prozesse: ein eigener, leerer Ordner von Paneldeck (nie der Temp-Ordner selbst, nie ein
    /// Projekt- oder Modellordner – ggml lädt Bibliotheken auch aus dem Arbeitsordner). Darin ein leerer Ordner
    /// [`NO_FFMPEG_DIR`] für `--video-ffmpeg-dir` (kein ffmpeg/ffprobe aus dem PATH).
    pub fn set_work_dir(&self, d: PathBuf) {
        let _ = std::fs::create_dir_all(d.join(NO_FFMPEG_DIR));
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

    /// Leerlauf und Höchstzahl geladener Modelle eines Eintrags aus den aktuellen Einstellungen übernehmen – sofort, auch
    /// bei einem laufenden Server: beides ist kein Startargument von `llama-server`, ein Neustart ist nicht nötig (die App
    /// ruft das regelmäßig; ohne Änderung passiert nichts). Ein anstehender Neustart bekommt die Werte mit. `own_idle`
    /// ist der eigene Wert des Modells in Minuten (`LlamaOpts::idle_minutes`), `idle` der wirksame (siehe `spec_for`).
    pub fn set_limits(&'static self, key: &Key, own_idle: Option<u32>, idle: Option<Duration>, max_loaded: u32) {
        let mut g = self.lock();
        let Some(e) = g.entries.iter_mut().find(|e| &e.spec.key == key) else { return };
        let changed = e.spec.idle != idle || e.spec.max_loaded != max_loaded || e.spec.opts.idle_minutes != own_idle;
        for s in std::iter::once(&mut e.spec).chain(e.restart_spec.as_mut()) {
            s.idle = idle;
            s.max_loaded = max_loaded;
            s.opts.idle_minutes = own_idle;
        }
        drop(g);
        if changed {
            // Ein kürzerer Leerlauf kann schon abgelaufen sein; eine höhere Grenze lässt Wartende starten.
            self.tick();
        }
    }

    /// Modell laden (falls nicht schon unterwegs). Liefert den Zustand danach.
    pub fn request(&'static self, spec: LaunchSpec, why: Why, ignore_memory: bool) -> Phase {
        let mut g = self.lock();
        let i = match g.entries.iter().position(|e| e.spec.key == spec.key) {
            Some(i) => i,
            None => {
                let no = g.next_no;
                g.next_no += 1;
                g.entries.push(Entry::new(no, spec.clone()));
                g.entries.len() - 1
            }
        };
        let key = spec.key.clone();
        // KI-Inline von selbst: Belegen die anderen Modelle dieses Servers schon alle Plätze?
        let full = why == Why::Inline && {
            let max = spec.max_loaded.clamp(1, opts::MAX_LOADED) as usize;
            g.entries.iter().enumerate().filter(|(j, x)| *j != i && x.spec.key.server == key.server && x.phase.active()).count() >= max
        };
        let e = &mut g.entries[i];
        // Läuft schon: nur „benutzt“ merken. Andere Einstellungen gelten erst nach einem Neustart (Hinweis in den
        // Einstellungen; ein laufender Server wird nie still ersetzt).
        if e.phase.active() && e.phase != Phase::Stopping {
            e.last_used = Instant::now();
            return e.phase.clone();
        }
        // KI-Inline von selbst (Review 3.5.0): kein Neustart eines vom Nutzer gestoppten Modells (auch nicht nach dem
        // Beenden), kein Verdrängen eines anderen.
        if why == Why::Inline && (e.user_stopped || full) {
            return e.phase.clone();
        }
        // Wird gerade beendet: danach mit diesen Angaben neu starten (der alte Prozess gibt erst Port und Speicher frei).
        if e.phase == Phase::Stopping {
            e.restart_spec = Some(spec);
            e.ignore_memory = ignore_memory;
            if let Why::Agent(a) = &why {
                e.by_agent = Some(a.clone());
                g.notices.push(Notice::AgentLoaded { agent: a.clone(), model: key.model.clone() });
            }
            return Phase::Stopping;
        }
        if matches!(why, Why::Preload | Why::Inline) && matches!(e.phase, Phase::Failed | Phase::Crashed | Phase::MemoryWarning(_)) {
            return e.phase.clone();
        }
        // Speicher-Warnung bleibt, bis jemand ausdrücklich „trotzdem“ lädt.
        if !ignore_memory && matches!(e.phase, Phase::MemoryWarning(_)) && e.spec == spec {
            return e.phase.clone();
        }
        e.spec = spec;
        e.ignore_memory = ignore_memory;
        e.user_stopped = false;
        e.phase = Phase::Queued;
        e.queued_at = Instant::now();
        e.message = None;
        e.message_agent = None;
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
        // Die Komponente wird gerade ersetzt (#404): Wartende bleiben in der Warteschlange, bis `hold_starts(false)`.
        if self.hold.load(Ordering::SeqCst) > 0 {
            return;
        }
        let mut g = self.lock();
        let mut order: Vec<usize> = (0..g.entries.len()).filter(|&i| g.entries[i].phase == Phase::Queued).collect();
        order.sort_by_key(|&i| g.entries[i].queued_at);
        for i in order {
            let server = g.entries[i].spec.key.server.clone();
            let max = g.entries[i].spec.max_loaded.clamp(1, opts::MAX_LOADED) as usize;
            let count = |g: &Inner, stopping: bool| g.entries.iter().enumerate().filter(|(j, e)| *j != i && e.spec.key.server == server && (matches!(e.phase, Phase::Starting | Phase::Loading | Phase::Ready) || (stopping && e.phase == Phase::Stopping))).count();
            // Nur so viele entladen, dass neben den noch laufenden Platz für dieses ist (Modelle, die schon beendet
            // werden, geben ihren Platz ohnehin frei – sie zählen hier nicht, sonst flögen alle anderen mit raus).
            while count(&g, false) >= max {
                // Am längsten unbenutztes, bereites, nicht antwortendes Modell entladen.
                let victim = g.entries.iter().enumerate().filter(|(j, e)| *j != i && e.spec.key.server == server && e.phase == Phase::Ready && !e.answering()).min_by_key(|(_, e)| e.last_used).map(|(j, _)| j);
                match victim {
                    Some(j) => Self::stop_locked(&mut g.entries[j], StopReason::Swapped),
                    None => break,
                }
            }
            // Wird noch eines beendet, zählt es mit (der Speicher ist erst danach frei).
            if count(&g, true) >= max {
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
        // Ausdrücklich gestoppt: auch ein anstehender Neustart entfällt.
        e.restart_spec = None;
        if why == StopReason::User {
            e.user_stopped = true;
        }
        if e.phase == Phase::Stopping {
            e.stop_reason = Some(why);
        }
        Self::stop_locked(e, why);
        drop(g);
        self.cv.notify_all();
        self.pump();
        true
    }

    /// Neu starten (gleiche Einstellungen, `spec` = neue, falls die App sie hat). `cpu` = einmal mit CPU. Läuft (oder
    /// startet) gerade ein Prozess, wird er beendet und danach neu gestartet – auch mitten im Start (`Starting`).
    pub fn restart(&'static self, key: &Key, spec: Option<LaunchSpec>, cpu: bool, why: Why) -> Phase {
        let mut g = self.lock();
        let Some(i) = g.entries.iter().position(|e| &e.spec.key == key) else {
            drop(g);
            return match spec {
                Some(s) => self.request(s, why, false),
                None => Phase::Stopped(StopReason::User),
            };
        };
        let e = &mut g.entries[i];
        e.force_cpu = cpu;
        let spec = spec.unwrap_or_else(|| e.spec.clone());
        if !matches!(e.phase, Phase::Starting | Phase::Loading | Phase::Ready | Phase::Stopping) {
            drop(g);
            return self.request(spec, why, false);
        }
        // Erst nach dem Ende des alten Prozesses starten (Port und Speicher sind dann frei): `Entry::stopped`.
        Self::stop_locked(e, StopReason::User);
        e.restart_spec = Some(spec);
        e.ignore_memory = false;
        if let Why::Agent(a) = &why {
            e.by_agent = Some(a.clone());
            g.notices.push(Notice::AgentLoaded { agent: a.clone(), model: key.model.clone() });
        }
        drop(g);
        self.cv.notify_all();
        Phase::Stopping
    }

    /// Mit neuen Angaben neu starten, sobald das Modell nicht mehr antwortet (Adresse von 0.0.0.0 auf 127.0.0.1
    /// zurückgestellt: der laufende Server darf nicht weiter im Netz erreichbar bleiben). Ohne laufenden Prozess nichts.
    pub fn restart_soon(&'static self, key: &Key, spec: LaunchSpec) {
        let mut g = self.lock();
        let Some(e) = g.entries.iter_mut().find(|e| &e.spec.key == key) else { return };
        match e.phase {
            Phase::Queued => e.spec = spec,
            Phase::Starting | Phase::Loading | Phase::Ready | Phase::Stopping => e.restart_spec = Some(spec),
            _ => {}
        }
        drop(g);
        self.tick();
    }

    /// Chats, die mit ihrem Modell mitten in einer Runde stecken (setzt die App je Bild). Ein Modell, das hier fehlt,
    /// gilt ab jetzt als unbenutzt (Leerlauf zählt ab hier).
    pub fn set_held(&'static self, held: &std::collections::HashSet<Key>) {
        let mut g = self.lock();
        let mut released = false;
        for e in g.entries.iter_mut() {
            let h = held.contains(&e.spec.key);
            if e.held && !h {
                released = true;
                e.last_used = Instant::now();
            }
            e.held = h;
        }
        drop(g);
        if released {
            self.pump();
        }
    }

    /// Einstellung „Trotzdem laden“ bzw. kleinerer Kontext nach einer Speicher-Warnung.
    pub fn load_anyway(&'static self, spec: LaunchSpec) -> Phase {
        self.request(spec, Why::User, true)
    }

    /// Alle beenden (Paneldeck schließt).
    pub fn stop_all(&self) {
        let mut g = self.lock();
        for e in g.entries.iter_mut() {
            e.restart_spec = None;
            Self::stop_locked(e, StopReason::Quit);
        }
        drop(g);
        self.cv.notify_all();
    }

    /// Starts zurückhalten (`true`, eine Sperre mehr) bzw. eine Sperre aufheben (`false`), während die Komponente `llamacpp\`
    /// ersetzt wird (#404). Angefragte Modelle warten in der Warteschlange und starten erst, wenn die letzte Sperre endet (G12).
    /// Aufrufe kommen paarweise (`llama::Hold`).
    pub fn hold_starts(&'static self, on: bool) {
        let left = if on {
            self.hold.fetch_add(1, Ordering::SeqCst) + 1
        } else {
            // nie unter 0 (ein überzähliges Aufheben gibt nur frei)
            let mut cur = self.hold.load(Ordering::SeqCst);
            loop {
                match self.hold.compare_exchange(cur, cur.saturating_sub(1), Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(_) => break cur.saturating_sub(1),
                    Err(now) => cur = now,
                }
            }
        };
        if left == 0 {
            self.pump();
            self.cv.notify_all();
        }
    }

    /// Server beenden, die (womöglich) ein Programm der mitgelieferten Komponente nutzen – auch solche, deren Programm noch
    /// gesucht wird. Server aus einem CUDA-Ordner, einem eigenen Pfad oder dem PATH laufen weiter. Liefert die Zahl.
    pub fn stop_bundled(&self) -> usize {
        self.stop_where(|o| matches!(o, None | Some(Origin::Bundled)))
    }

    /// Wie [`Manager::stop_bundled`] für Server aus dem CUDA-Paket (#482: „CUDA-Paket installieren“ ersetzt `cuda\` und
    /// `llamacpp\cuda\`; auch selbst gefüllte CUDA-Ordner nutzen `cuda\`).
    pub fn stop_cuda(&self) -> usize {
        self.stop_where(|o| matches!(o, None | Some(Origin::CudaPack) | Some(Origin::Cuda)))
    }

    fn stop_where(&self, pred: impl Fn(Option<Origin>) -> bool) -> usize {
        let mut g = self.lock();
        let mut n = 0;
        for e in g.entries.iter_mut().filter(|e| matches!(e.phase, Phase::Starting | Phase::Loading | Phase::Ready) && pred(e.origin)) {
            e.restart_spec = None;
            Self::stop_locked(e, StopReason::Settings);
            n += 1;
        }
        drop(g);
        self.cv.notify_all();
        n
    }

    /// Warten, bis alle Prozesse beendet sind (höchstens `max`).
    pub fn wait_all_stopped(&self, max: Duration) {
        let end = Instant::now() + max;
        while Instant::now() < end && self.lock().entries.iter().any(|e| e.phase == Phase::Stopping) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Einen Eintrag der Prozessliste entfernen (#431): nur wenn kein Prozess läuft (abgestürzt, nicht gestartet,
    /// Speicher-Warnung). `false`, wenn es ihn nicht gibt oder er noch läuft. Erneutes Laden legt ihn mit neuer Nummer an.
    pub fn remove(&self, no: u64) -> bool {
        let mut g = self.lock();
        let Some(i) = g.entries.iter().position(|e| e.no == no && e.phase.listed()) else { return false };
        if !g.entries[i].phase.removable() {
            return false;
        }
        g.entries.remove(i);
        drop(g);
        self.cv.notify_all();
        true
    }

    /// Server von Modellen, die es nicht mehr gibt (Modell bzw. Server entfernt), beenden und vergessen.
    pub fn retain(&'static self, keep: impl Fn(&Key) -> bool) {
        let mut g = self.lock();
        for e in g.entries.iter_mut().filter(|e| !keep(&e.spec.key)) {
            e.restart_spec = None;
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
            // Anstehender Neustart (z. B. Adresse zurück auf 127.0.0.1): sobald das Modell nicht mehr antwortet.
            if e.restart_spec.is_some() && matches!(e.phase, Phase::Starting | Phase::Loading | Phase::Ready) && !e.answering() {
                let t = crate::state::t("Einstellungen geändert – Neustart", "settings changed – restarting");
                e.log.lock().unwrap_or_else(|x| x.into_inner()).push_own(t, t);
                Self::stop_locked(e, StopReason::Settings);
                continue;
            }
            if e.phase == Phase::Ready && !e.answering() {
                if let Some(idle) = e.spec.idle {
                    if now.duration_since(e.last_used) >= idle {
                        let min = idle.as_secs() / 60;
                        let t = match crate::state::lang() {
                            Lang::De => format!("nach {min} min ohne Anfrage entladen"),
                            Lang::En => format!("unloaded after {min} min without requests"),
                        };
                        e.log.lock().unwrap_or_else(|x| x.into_inner()).push_own(&t, &t);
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
            if let Some(r) = Self::outcome(&g, key, lang) {
                return r;
            }
            g = self.cv.wait_timeout(g, Duration::from_millis(200)).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0);
        }
    }

    /// Wie [`Manager::wait_ready`], ohne zu warten (UI-Thread, KI-Inline-Vervollständigung #397): `None`, solange der
    /// Server noch unterwegs ist (wartet, startet, lädt, wird für einen Neustart beendet).
    pub fn try_ready(&self, key: &Key, lang: Lang) -> Option<Result<Ready, WaitError>> {
        Self::outcome(&self.lock(), key, lang)
    }

    /// Ergebnis für einen Wartenden (`None` = noch unterwegs).
    fn outcome(g: &Inner, key: &Key, lang: Lang) -> Option<Result<Ready, WaitError>> {
        let Some(e) = g.entries.iter().find(|e| &e.spec.key == key) else { return Some(Err(WaitError::Failed(lang.t("Das Modell ist nicht mehr eingerichtet.", "The model is no longer set up.").into()))) };
        Some(match &e.phase {
            Phase::Ready => Ok(Ready { port: e.port.unwrap_or(0), api_key: e.spec.api_key.clone(), n_ctx: e.n_ctx }),
            Phase::Failed | Phase::Crashed => Err(WaitError::Failed(failure_text(e, lang))),
            Phase::MemoryWarning(m) => Err(WaitError::Memory(m.clone())),
            Phase::Stopped(r) => Err(WaitError::Failed(match lang {
                Lang::De => format!("Der llama.cpp-Server wurde beendet ({}).", r.label(lang)),
                Lang::En => format!("The llama.cpp server was ended ({}).", r.label(lang)),
            })),
            Phase::Queued | Phase::Starting | Phase::Loading | Phase::Stopping => return None,
        })
    }

    /// Momentaufnahme aller Server (Reiter „Prozesse“, MCP).
    pub fn snapshot(&self) -> Vec<Status> {
        self.lock().entries.iter().filter(|e| e.phase.listed()).map(Status::of).collect()
    }

    pub fn status(&self, key: &Key) -> Option<Status> {
        self.lock().entries.iter().find(|e| &e.spec.key == key).map(Status::of)
    }

    pub fn status_no(&self, no: u64) -> Option<Status> {
        self.lock().entries.iter().find(|e| e.no == no && e.phase.listed()).map(Status::of)
    }

    /// Letzte `n` Zeilen der Ausgabe.
    pub fn log_tail(&self, no: u64, n: usize) -> Option<(Vec<String>, bool)> {
        let log = self.lock().entries.iter().find(|e| e.no == no).map(|e| e.log.clone())?;
        let r = log.lock().unwrap_or_else(|e| e.into_inner()).tail(n);
        Some(r)
    }

    /// Wie [`Manager::log_tail`], für Agenten: eigene Zeilen von Paneldeck ohne Pfade und Ports.
    pub fn log_tail_agent(&self, no: u64, n: usize) -> Option<(Vec<String>, bool)> {
        let log = self.lock().entries.iter().find(|e| e.no == no).map(|e| e.log.clone())?;
        let r = log.lock().unwrap_or_else(|e| e.into_inner()).tail_agent(n);
        Some(r)
    }

    /// [`Log::since_agent`] des Servers `no`.
    pub fn log_since_agent(&self, no: u64, from: u64, n: usize) -> Option<(Vec<String>, u64, u64, bool)> {
        let log = self.lock().entries.iter().find(|e| e.no == no).map(|e| e.log.clone())?;
        let r = log.lock().unwrap_or_else(|e| e.into_inner()).since_agent(from, n);
        Some(r)
    }

    pub fn clear_log(&self, no: u64) {
        if let Some(l) = self.lock().entries.iter().find(|e| e.no == no).map(|e| e.log.clone()) {
            l.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
    }

    fn update(&self, key: &Key, run_no: u64, f: impl FnOnce(&mut Entry)) -> bool {
        self.update_noting(key, run_no, |e, _| f(e))
    }

    /// Wie [`Manager::update`], mit Hinweisen unter derselben Sperre: Wer die neue Phase sieht, findet auch den Hinweis.
    fn update_noting(&self, key: &Key, run_no: u64, f: impl FnOnce(&mut Entry, &mut Vec<Notice>)) -> bool {
        let mut g = self.lock();
        let Inner { entries, notices, .. } = &mut *g;
        let mut moved = false;
        let ok = match entries.iter_mut().find(|e| &e.spec.key == key && e.run_no == run_no) {
            Some(e) => {
                let (was_active, was_ready) = (e.phase.active(), e.phase == Phase::Ready);
                f(e, notices);
                // Ein Server belegt Speicher bzw. gibt ihn frei: Ergebnisse mit Grafikkarte sind überholt (#409).
                moved = was_active != e.phase.active() || was_ready != (e.phase == Phase::Ready);
                true
            }
            None => false,
        };
        drop(g);
        if moved {
            super::fit_service::bump_gpu_epoch();
        }
        self.cv.notify_all();
        ok
    }

    /// Wie viele Server starten oder laden gerade (Wartende zählen nicht)? Solange > 0, rechnet `llama-fit-params` nicht.
    pub fn loading_count(&self) -> usize {
        self.lock().entries.iter().filter(|e| matches!(e.phase, Phase::Starting | Phase::Loading)).count()
    }

    /// Arbeitsordner der Prozesse (auch für `llama-fit-params`).
    pub fn work_dir(&self) -> Option<PathBuf> {
        self.work_dir.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Ein Lauf: Programm suchen und prüfen, Speicher schätzen, Port wählen, starten, auf `/health` warten, überwachen.
    /// Wird der Lauf vor dem Start gestoppt (Stoppen, Neustart, Paneldeck schließt), startet er keinen Prozess mehr; ein
    /// Zustand `Stopping` wird von keinem Zwischenschritt überschrieben.
    fn run(&'static self, spec: LaunchSpec, run_no: u64, log: Arc<Mutex<Log>>, stop: Arc<AtomicBool>, force_cpu: bool, ignore_memory: bool) {
        let key = spec.key.clone();
        let lang = crate::state::lang();
        // Eigene Zeile: für den Nutzer und (ohne Pfade/Ports) für Agenten.
        let say2 = |user: &str, agent: &str| log.lock().unwrap_or_else(|e| e.into_inner()).push_own(user, agent);
        let model_paths = [spec.opts.file.as_str(), spec.opts.mmproj.as_str(), spec.program.as_str()];
        // Abbruch vor dem Start: beendet ist beendet (ggf. mit anstehendem Neustart).
        let early_stop = || {
            self.update(&key, run_no, Entry::stopped);
            self.pump();
        };
        let fail2 = |user: String, agent: String| {
            say2(&user, &agent);
            self.update(&key, run_no, |e| {
                if e.phase == Phase::Stopping {
                    e.stopped();
                } else {
                    e.phase = Phase::Failed;
                    e.port = None;
                    e.message = Some(user);
                    e.message_agent = Some(agent);
                }
            });
            self.pump();
        };
        let fail = |user: String| {
            let agent = redact(&user, &model_paths);
            fail2(user, agent)
        };
        let resolver = self.resolver.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let prog = match resolver(&spec.program, spec.opts.backend, force_cpu) {
            Ok(p) => p,
            Err(e) => return fail(e.text(lang)),
        };
        let prog_s = prog.path.display().to_string();
        let model_paths = [spec.opts.file.as_str(), spec.opts.mmproj.as_str(), spec.program.as_str(), prog_s.as_str()];
        let fail = |user: String| {
            let agent = redact(&user, &model_paths);
            fail2(user, agent)
        };
        match lang {
            Lang::De => say2(&format!("Programm: {prog_s} ({})", prog.origin.label(lang)), &format!("Programm: llama-server ({})", prog.origin.label(lang))),
            Lang::En => say2(&format!("program: {prog_s} ({})", prog.origin.label(lang)), &format!("program: llama-server ({})", prog.origin.label(lang))),
        }
        // #482: gewählter Build fehlt bzw. NVIDIA-Treiber passt nicht (dann läuft der CPU-Build) – als Hinweis ins Protokoll
        if let Some(n) = &prog.note {
            let t = n.text(lang);
            say2(&t, &t);
        }
        let Some(feat) = program::features(&prog.path) else { return fail(lang.t("llama-server antwortet nicht auf --help (kein llama-server oder beschädigt).", "llama-server does not answer --help (not llama-server or damaged).").into()) };
        if stop.load(Ordering::SeqCst) {
            return early_stop();
        }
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
        // Eigener, leerer Arbeitsordner (nie der Temp-Ordner, nie ein Projekt- oder Modellordner).
        let Some(wd) = self.work_dir.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return fail(lang.t("Interner Fehler: Paneldeck hat noch keinen Arbeitsordner für llama-server – bitte erneut versuchen.", "Internal error: Paneldeck has no working folder for llama-server yet – please try again.").into());
        };
        // Speicher prüfen (warnen, nie verhindern: „Trotzdem laden“ übergeht die Warnung): mit der genauen Berechnung von
        // `llama-fit-params`, wenn es für genau diese Startargumente eine gültige gibt (ohne zu warten), sonst grob (≈).
        let exact = fit_for_spec(&spec, &prog);
        let fit_need = exact.as_ref().map(super::fit_service::need_of);
        if !ignore_memory {
            let free = (self.free_mem.lock().unwrap_or_else(|e| e.into_inner()).clone())(&prog);
            if let Some(note) = memory_check(&spec, &prog, &free, exact.as_ref()) {
                let (need, have) = (note.need.total() >> 20, (free.ram.unwrap_or(0) + free.vram.unwrap_or(0)) >> 20);
                let t = match (lang, note.exact) {
                    (Lang::De, false) => format!("Speicher-Warnung (≈): braucht etwa {need} MB, frei sind {have} MB"),
                    (Lang::En, false) => format!("memory warning (≈): needs about {need} MB, {have} MB free"),
                    (Lang::De, true) => format!("Speicher-Warnung (exakt): braucht {need} MB, frei sind {have} MB"),
                    (Lang::En, true) => format!("memory warning (exact): needs {need} MB, {have} MB free"),
                };
                say2(&t, &t);
                self.update(&key, run_no, |e| {
                    if e.phase == Phase::Stopping {
                        e.stopped();
                    } else {
                        e.phase = Phase::MemoryWarning(note);
                        e.port = None;
                    }
                });
                self.pump();
                return;
            }
        }
        // Port: gewünschter bzw. Standard, sonst der nächste freie (außer „genau dieser Port“). Unter der Sperre
        // vorgemerkt, damit zwei gleichzeitige Starts nicht denselben nehmen.
        let want = spec.opts.port.unwrap_or(opts::DEFAULT_PORT);
        let mut skip: Vec<u16> = Vec::new();
        let port = loop {
            let mut taken: Vec<u16> = self.lock().entries.iter().filter(|e| e.spec.key != key && e.phase.active()).filter_map(|e| e.port).collect();
            taken.extend(&skip);
            let Some(p) = pick_port(want, spec.opts.exact_port, spec.opts.host_all, &taken) else { break None };
            let mut g = self.lock();
            if g.entries.iter().any(|e| e.spec.key != key && e.phase.active() && e.port == Some(p)) {
                // Inzwischen von einem anderen Start vorgemerkt.
                drop(g);
                skip.push(p);
                continue;
            }
            if let Some(e) = g.entries.iter_mut().find(|e| e.spec.key == key && e.run_no == run_no) {
                e.port = Some(p);
            }
            break Some(p);
        };
        let Some(port) = port else {
            let (user, agent) = match (lang, spec.opts.exact_port) {
                (Lang::De, true) => (format!("Port {want} ist belegt (eingestellt: genau dieser Port)."), "Der eingestellte Port ist belegt (eingestellt: genau dieser Port).".to_string()),
                (Lang::En, true) => (format!("Port {want} is in use (set to: exactly this port)."), "The configured port is in use (set to: exactly this port).".to_string()),
                (Lang::De, false) => (format!("Kein freier Port ab {want} gefunden."), "Kein freier Port gefunden.".to_string()),
                (Lang::En, false) => (format!("No free port found from {want} on."), "No free port found.".to_string()),
            };
            return fail2(user, agent);
        };
        if port != want {
            let (user, agent) = match lang {
                Lang::De => (format!("Port {want} ist belegt – nehme {port}"), "der eingestellte Port ist belegt – nehme den nächsten freien".to_string()),
                Lang::En => (format!("port {want} is in use – using {port}"), "the configured port is in use – using the next free one".to_string()),
            };
            say2(&user, &agent);
        }
        let no_ffmpeg = wd.join(NO_FFMPEG_DIR);
        let _ = std::fs::create_dir_all(&no_ffmpeg);
        let args = opts::build_args(&opts::ArgInput { opts: &spec.opts, ctx: spec.ctx, port, cpu_only: prog.cpu_only, no_ffmpeg_dir: &no_ffmpeg.display().to_string() }, &feat);
        match lang {
            Lang::De => say2(&format!("starte llama-server mit {} Argumenten (Kontext {}, Port {port})", args.len(), spec.ctx), &format!("starte llama-server mit {} Argumenten (Kontext {})", args.len(), spec.ctx)),
            Lang::En => say2(&format!("starting llama-server with {} arguments (context {}, port {port})", args.len(), spec.ctx), &format!("starting llama-server with {} arguments (context {})", args.len(), spec.ctx)),
        }
        // Letzte Gelegenheit vor dem Start: gestoppt (Stoppen, Neustart, Paneldeck schließt) = kein Prozess.
        if stop.load(Ordering::SeqCst) {
            return early_stop();
        }
        let mut cmd = std::process::Command::new(&prog.path);
        cmd.args(&args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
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
        // CUDA-Build des Pakets (#482): die Laufzeit-DLLs (cudart, cublas, cublasLt) liegen im gemeinsamen Ordner `cuda\`
        if let Some(p) = program::path_with(program::runtime_path(&prog.path).as_deref()) {
            cmd.env("PATH", p);
        }
        crate::platform::process::hide_window(&mut cmd);
        // Linux: endet mit Paneldeck, auch wenn Paneldeck abstürzt (macOS: beim normalen Beenden, `stop_all`).
        crate::platform::process::die_with_parent(&mut cmd);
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
            // Ein Stoppen während des Starts bleibt stehen: die Schleife unten beendet den Prozess sofort.
            if e.phase != Phase::Stopping {
                e.phase = Phase::Loading;
            }
            e.port = Some(port);
            e.origin = Some(origin);
            e.variant = variant;
            e.fit_need = fit_need;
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
                    let ctx_s = n_ctx.map(|n| format!(", {} {n}", lang.t("Kontext", "context"))).unwrap_or_default();
                    match lang {
                        Lang::De => say2(&format!("bereit auf Port {port}{ctx_s}"), &format!("bereit{ctx_s}")),
                        Lang::En => say2(&format!("ready on port {port}{ctx_s}"), &format!("ready{ctx_s}")),
                    }
                    self.update(&key, run_no, |e| {
                        if e.phase != Phase::Stopping {
                            e.phase = Phase::Ready;
                        }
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
                let t = lang.t("beendet", "stopped");
                say2(t, t);
                self.update(&key, run_no, |e| {
                    e.exit_code = c;
                    e.stopped();
                });
            }
            Ok(c) => {
                let code_s = exit_code_text(c);
                let t = match lang {
                    Lang::De => format!("llama-server ist unerwartet beendet (Exit-Code {code_s})"),
                    Lang::En => format!("llama-server ended unexpectedly (exit code {code_s})"),
                };
                say2(&t, &t);
                let model = key.model.clone();
                self.update_noting(&key, run_no, |e, notices| {
                    e.exit_code = c;
                    if e.phase == Phase::Stopping {
                        // Endete von selbst, während es ohnehin beendet wurde: kein Absturz.
                        e.stopped();
                    } else {
                        e.phase = Phase::Crashed;
                        e.port = None;
                        e.message = Some(crash_hint(c, lang));
                        e.message_agent = e.message.clone();
                        notices.push(Notice::Crashed { model });
                    }
                });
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

/// Exit-Code für die Anzeige: Windows-Statuscodes (NTSTATUS ab `0xC0000000`, als negative Zahl gemeldet) auch
/// hexadezimal – `0xC0000005 (-1073741819)` –, sonst die Zahl; unbekannt = „?“.
pub fn exit_code_text(code: Option<i64>) -> String {
    let Some(c) = code else { return "?".into() };
    // -1 (0xFFFFFFFF) ist kein Statuscode, sondern meist „beendet“ ohne eigenen Code.
    let ntstatus = (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&c) && (0xC000_0000..0xFFFF_FFFF).contains(&(c as u32));
    if ntstatus {
        format!("0x{:08X} ({})", c as u32, c as u32 as i32)
    } else {
        c.to_string()
    }
}

/// Text zum Exit-Code (Windows: fehlende DLL = Laufzeit von Visual C++ oder Treiber).
fn crash_hint(code: Option<i64>, lang: Lang) -> String {
    let c = code.map(|c| c as u32);
    match c {
        // STATUS_DLL_NOT_FOUND
        Some(0xC000_0135) => lang.t("Eine DLL fehlt – meist die Laufzeit „Microsoft Visual C++ Redistributable (x64)“ oder beim CUDA-Build die CUDA-DLLs.", "A DLL is missing – usually the “Microsoft Visual C++ Redistributable (x64)” runtime, or the CUDA DLLs for a CUDA build.").into(),
        // STATUS_ACCESS_VIOLATION: mit Vulkan/CUDA meist im Grafiktreiber (z. B. nvoglv64.dll beim Laden des Modells)
        Some(0xC000_0005) => lang.t("Zugriffsverletzung – mit Vulkan oder CUDA meist ein Absturz im Grafiktreiber. „Mit CPU starten“ versuchen (dauerhaft: Variante = CPU), den Grafiktreiber aktualisieren oder einen anderen Build nehmen.", "Access violation – with Vulkan or CUDA usually a crash in the graphics driver. Try “Start with CPU” (permanently: Backend = CPU), update the graphics driver or use another build.").into(),
        // STATUS_ILLEGAL_INSTRUCTION
        Some(0xC000_001D) => lang.t("Der Prozessor kennt einen Befehl dieses Builds nicht – den CPU-Build versuchen.", "The processor does not know an instruction of this build – try the CPU build.").into(),
        _ => lang.t("Der llama.cpp-Server ist unerwartet beendet. Die letzten Zeilen seiner Ausgabe stehen unten; die ganze Ausgabe im Reiter „Prozesse“.", "The llama.cpp server ended unexpectedly. The last lines of its output are below; the whole output is in the Processes tab.").into(),
    }
}

/// Meldung für einen Chat: Grund plus die letzten Zeilen der Ausgabe.
pub fn failure_text(e: &Entry, lang: Lang) -> String {
    let head = match &e.phase {
        Phase::Crashed => match lang {
            Lang::De => format!("llama.cpp ist abgestürzt (Exit-Code {}). {}", exit_code_text(e.exit_code), e.message.clone().unwrap_or_default()),
            Lang::En => format!("llama.cpp crashed (exit code {}). {}", exit_code_text(e.exit_code), e.message.clone().unwrap_or_default()),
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

/// Genaue Berechnung für genau diese Startargumente (`None`: keine gültige da, ausgeschaltet oder nur Fallback).
pub fn fit_for_spec(spec: &LaunchSpec, prog: &program::Program) -> Option<super::fit::FitResult> {
    if !spec.fit_preview {
        return None;
    }
    let req = super::fit_service::Request {
        key: spec.key.clone(),
        program: spec.program.clone(),
        backend: spec.opts.backend,
        force_cpu: prog.cpu_only,
        input: super::fit::FitInput::from_opts(&spec.opts, spec.ctx, spec.fit_margin_mib, prog.cpu_only),
        gpu_suggestion: false,
    };
    super::fit_service::service().exact_now(&req, prog)
}

/// Speicher prüfen: `Some`, wenn es nicht passt – laut genauer Berechnung (`exact`, wenn eine gültige für genau diese
/// Startargumente vorliegt) oder sonst laut grober Schätzung (≈). Warnt nur, verhindert nie.
pub fn memory_check(spec: &LaunchSpec, prog: &program::Program, free: &memory::Free, exact: Option<&super::fit::FitResult>) -> Option<MemoryNote> {
    let info = super::scan::header(std::path::Path::new(&spec.opts.file)).ok().unwrap_or_default();
    let weights = model_bytes(&spec.opts);
    let (offload, kv_gpu) = offload_of(&spec.opts, &info, prog.cpu_only);
    let kv = memory::kv_bytes(&info, spec.ctx, spec.opts.cache_type_k.as_deref(), spec.opts.cache_type_v.as_deref());
    let smaller = || memory::largest_fitting_ctx(weights, &info, spec.ctx.saturating_sub(1).max(4096), offload, kv_gpu, spec.opts.cache_type_k.as_deref(), spec.opts.cache_type_v.as_deref(), free).filter(|c| *c < spec.ctx);
    if let Some(res) = exact {
        let need = super::fit_service::need_of(res);
        let now = super::fit::FreeNow { ram_free_mib: free.ram.map(|r| r >> 20), ram_total_mib: memory::total_ram().map(|r| r >> 20), ..Default::default() };
        let no = super::fit::verdict(res, &now, u64::from(spec.fit_margin_mib)) == Some(super::fit::Verdict::No);
        if !no && memory::fits(&need, free) != Some(false) {
            return None;
        }
        return Some(MemoryNote { need, free: *free, smaller_ctx: smaller(), exact: true });
    }
    let need = memory::estimate(weights, kv, offload, kv_gpu);
    if memory::fits(&need, free) != Some(false) {
        return None;
    }
    Some(MemoryNote { need, free: *free, smaller_ctx: smaller(), exact: false })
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

/// Freien Port suchen: `want`, sonst die folgenden (außer `exact`); `taken` = schon vergebene eigener Server. Geprüft
/// wird nur auf 127.0.0.1 (ein Probe-Bind auf 0.0.0.0 löste für Paneldeck selbst eine Firewall-Frage aus); für
/// `host_all` zusätzlich, ob dort schon jemand annimmt (ein Programm auf 0.0.0.0 nimmt auch über 127.0.0.1 an).
pub fn pick_port(want: u16, exact: bool, host_all: bool, taken: &[u16]) -> Option<u16> {
    let lo = std::net::Ipv4Addr::LOCALHOST;
    let free = |p: u16| {
        !taken.contains(&p) && std::net::TcpListener::bind((lo, p)).is_ok() && (!host_all || std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from((lo, p)), Duration::from_millis(200)).is_err())
    };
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
    parse_response(&buf)
}

/// Antwort lesen: Status und Rumpf (Teilstücke von `chunked` werden als Bytes zusammengesetzt – ein Zeichen kann über
/// zwei Stücke gehen; erst danach wird Text daraus).
fn parse_response(buf: &[u8]) -> Result<(u16, String), String> {
    let at = buf.windows(4).position(|w| w == b"\r\n\r\n").ok_or("bad response")?;
    let head = String::from_utf8_lossy(&buf[..at]);
    let body = &buf[at + 4..];
    let code: u16 = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("bad status")?;
    let chunked = head.lines().any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
    let body = if chunked { dechunk(body) } else { body.to_vec() };
    Ok((code, String::from_utf8_lossy(&body).into_owned()))
}

fn dechunk(mut s: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(i) = s.windows(2).position(|w| w == b"\r\n") {
        let (len, rest) = (&s[..i], &s[i + 2..]);
        let len = String::from_utf8_lossy(len);
        let Ok(n) = usize::from_str_radix(len.trim().split(';').next().unwrap_or(""), 16) else { break };
        if n == 0 || rest.len() < n {
            break;
        }
        out.extend_from_slice(&rest[..n]);
        s = rest[n..].strip_prefix(b"\r\n").unwrap_or(&rest[n..]);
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
    /// [`Status::message`] ohne Pfade und Ports (für Agenten).
    pub message_agent: Option<String>,
    pub exit_code: Option<i64>,
    pub port: Option<u16>,
    pub n_ctx: Option<u32>,
    pub vision: Option<bool>,
    pub build: Option<String>,
    pub origin: Option<Origin>,
    pub variant: String,
    /// Laufende Anfragen, plus 1, wenn ein Chat mitten in einer Runde steckt (> 0 = antwortet, wird nie entladen).
    pub busy: usize,
    /// Ein Neustart mit neuen Einstellungen steht an.
    pub restart_pending: bool,
    pub started_at: Option<u64>,
    pub ctx: u32,
    pub jinja: bool,
    pub host_all: bool,
    pub force_cpu: bool,
    pub idle_left: Option<Duration>,
    /// Bedarf laut genauer Berechnung beim Start (`llama-fit-params`), sein eigener Anteil am belegten Speicher.
    pub fit_need: Option<memory::Need>,
}

impl Status {
    fn of(e: &Entry) -> Status {
        let idle_left = e.spec.idle.filter(|_| e.phase == Phase::Ready && !e.answering()).map(|d| d.saturating_sub(e.last_used.elapsed()));
        Status {
            no: e.no,
            key: e.spec.key.clone(),
            phase: e.phase.clone(),
            message: e.message.clone(),
            message_agent: e.message_agent.clone(),
            exit_code: e.exit_code,
            port: e.port,
            n_ctx: e.n_ctx,
            vision: e.vision,
            build: e.build.clone(),
            origin: e.origin,
            variant: e.variant.clone(),
            busy: e.busy + usize::from(e.held),
            restart_pending: e.restart_spec.is_some(),
            started_at: e.started_at,
            ctx: e.spec.ctx,
            jinja: e.spec.opts.jinja,
            host_all: e.spec.opts.host_all,
            force_cpu: e.force_cpu,
            idle_left,
            fit_need: e.fit_need,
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
                Lang::De => format!("llama.cpp ist abgestürzt (Exit-Code {}). {}", exit_code_text(st.exit_code), st.message.clone().unwrap_or_default()),
                Lang::En => format!("llama.cpp crashed (exit code {}). {}", exit_code_text(st.exit_code), st.message.clone().unwrap_or_default()),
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

    /// G12: Zwei Sperren überlappen (Update-Setup und Knopf „llama.cpp installieren“): endet die erste, bleibt ein wartendes
    /// Modell in der Warteschlange; erst nach der letzten startet es.
    #[test]
    fn overlapping_holds_keep_starts_back_until_the_last_ends() {
        let m: &'static Manager = Box::leak(Box::new(Manager::new()));
        m.set_resolver(Arc::new(|_, _, _| Err(program::ResolveError::NotFound)));
        let spec = LaunchSpec { key: Key::new("srv-hold", "m"), program: String::new(), opts: LlamaOpts::with_file("m.gguf"), ctx: 4096, api_key: None, max_loaded: 1, idle: None, fit_margin_mib: opts::DEFAULT_FIT_MARGIN_MIB, fit_preview: true };
        m.hold_starts(true);
        m.hold_starts(true);
        let mut e = Entry::new(1, spec.clone());
        e.phase = Phase::Queued;
        m.lock().entries.push(e);
        m.pump();
        assert_eq!(m.phase(&spec.key), Some(Phase::Queued));
        m.hold_starts(false);
        assert_eq!(m.phase(&spec.key), Some(Phase::Queued), "eine Sperre besteht noch");
        m.hold_starts(false);
        assert_ne!(m.phase(&spec.key), Some(Phase::Queued), "letzte Sperre weg: Start versucht");
        // überzähliges Aufheben bleibt bei 0 (keine Sperre „auf Vorrat“)
        m.hold_starts(false);
        assert_eq!(m.hold.load(Ordering::SeqCst), 0);
        m.hold_starts(true);
        assert_eq!(m.hold.load(Ordering::SeqCst), 1);
        m.hold_starts(false);
    }

    /// #460: Lesen ab einer laufenden Nummer – nichts doppelt, verworfene Zeilen gezählt.
    #[test]
    fn log_reads_since_a_cursor() {
        let mut l = Log::default();
        for i in 0..5 {
            l.push(&format!("l{i}"));
        }
        let (a, next, lost, more) = l.since_agent(0, 3);
        assert_eq!((a, next, lost, more), (vec!["l0".to_string(), "l1".into(), "l2".into()], 3, 0, true));
        let (b, next, _, more) = l.since_agent(next, 10);
        assert_eq!((b.len(), next, more), (2, 5, false));
        assert_eq!(l.since_agent(next, 10).0.len(), 0, "nichts Neues");
        for i in 5..(LOG_LINES as u64 + 10) {
            l.push(&format!("l{i}"));
        }
        let (c, _, lost, _) = l.since_agent(5, 1);
        assert_eq!((c[0].clone(), lost), ("l10".to_string(), 5), "die ersten Zeilen sind aus dem Ring gefallen");
    }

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
        assert_eq!(dechunk(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"), b"hello world");
        // Ein Zeichen über zwei Teilstücke (früher: Absturz beim Zerschneiden des Textes)
        let r = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n\xc3\r\n3\r\n\xa4x\xe2\r\n2\r\n\x82\xac\r\n0\r\n\r\n").unwrap();
        assert_eq!(r, (200, "äx€".to_string()));
        let r = parse_response(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 2\r\n\r\n{}").unwrap();
        assert_eq!(r, (503, "{}".to_string()));
        assert!(parse_response(b"garbage").is_err());
        // belegter Port: der nächste freie; „genau dieser“ = keiner
        let l = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let busy = l.local_addr().unwrap().port();
        assert_eq!(pick_port(busy, true, false, &[]), None);
        assert_eq!(pick_port(busy, true, true, &[]), None);
        let p = pick_port(busy, false, false, &[]).unwrap();
        assert!(p > busy);
        let q = pick_port(p, false, false, &[p]).unwrap();
        assert_ne!(q, p, "von einem eigenen Server belegt");
        // eigene Zeilen: für Agenten ohne Pfad und Port
        let mut l = Log::default();
        l.push_own(r"program: C:\x\llama-server.exe, port 9931", "program: llama-server");
        l.push("server line");
        assert_eq!(l.tail(5).0, vec![r"[paneldeck] program: C:\x\llama-server.exe, port 9931".to_string(), "server line".into()]);
        assert_eq!(l.tail_agent(5).0, vec!["[paneldeck] program: llama-server".to_string(), "server line".into()]);
        assert_eq!(redact(r"The model file is missing: D:\m\x.gguf", &[r"D:\m\x.gguf", ""]), "The model file is missing: x.gguf");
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
        assert!(crash_hint(Some(0xC000_0005u32 as i32 as i64), Lang::En).contains("Start with CPU"));
        assert!(crash_hint(Some(0xC000_0005u32 as i32 as i64), Lang::De).contains("Mit CPU starten"));
    }

    /// Klicktest 3.4.0: „Entladen nach“ von 10 auf 1 min gestellt, während das Modell seit 2 min ohne Anfrage geladen
    /// war – es blieb geladen (der Leerlauf stand fest in den Startangaben). Jetzt gilt der neue Wert sofort.
    #[test]
    fn idle_changes_apply_to_a_running_server() {
        let m: &'static Manager = Box::leak(Box::new(Manager::new()));
        let key = Key::new("srv-idle-live", "m");
        let spec = LaunchSpec { key: key.clone(), program: String::new(), opts: LlamaOpts::with_file("m.gguf"), ctx: 4096, api_key: None, max_loaded: 1, idle: Some(Duration::from_secs(600)), fit_margin_mib: opts::DEFAULT_FIT_MARGIN_MIB, fit_preview: true };
        let mut e = Entry::new(1, spec.clone());
        e.phase = Phase::Ready;
        e.last_used = Instant::now() - Duration::from_secs(120);
        let mut other = Entry::new(2, LaunchSpec { key: Key::new("srv-idle-live", "busy"), ..spec.clone() });
        other.phase = Phase::Ready;
        other.last_used = e.last_used;
        other.busy = 1;
        {
            let mut g = m.lock();
            g.entries.push(e);
            g.entries.push(other);
            g.next_no = 3;
        }
        m.tick();
        assert_eq!(m.status(&key).unwrap().phase, Phase::Ready, "10 min noch nicht um");
        // Unverändert: nichts passiert
        m.set_limits(&key, None, Some(Duration::from_secs(600)), 1);
        assert_eq!(m.status(&key).unwrap().phase, Phase::Ready);
        // Eigener Wert des Modells 1 min, höhere Grenze: sofort übernommen, das Modell wird entladen
        m.set_limits(&key, Some(1), Some(Duration::from_secs(60)), 2);
        let g = m.lock();
        let e = g.entries.iter().find(|e| e.spec.key == key).unwrap();
        assert_eq!((e.spec.idle, e.spec.max_loaded, e.spec.opts.idle_minutes), (Some(Duration::from_secs(60)), 2, Some(1)));
        assert_eq!((e.phase.clone(), e.stop_reason), (Phase::Stopping, Some(StopReason::Idle)));
        drop(g);
        // Ein antwortendes Modell wird auch mit kürzerem Leerlauf nie entladen
        let busy = Key::new("srv-idle-live", "busy");
        m.set_limits(&busy, None, Some(Duration::from_secs(60)), 1);
        assert_eq!(m.status(&busy).unwrap().phase, Phase::Ready);
        // „nie“ (0 min) ebenso
        m.set_limits(&busy, Some(0), None, 1);
        assert_eq!(m.status(&busy).unwrap().idle_left, None);
    }

    /// Klicktest 3.4.0: „Exit-Code -1073741819“ sagt wenig – Windows-Statuscodes stehen auch hexadezimal da.
    #[test]
    fn windows_status_codes_are_shown_in_hex_too() {
        assert_eq!(exit_code_text(Some(-1073741819)), "0xC0000005 (-1073741819)");
        assert_eq!(exit_code_text(Some(0xC000_0135)), "0xC0000135 (-1073741515)", "auch als positive Zahl gemeldet");
        assert_eq!(exit_code_text(Some(3)), "3");
        assert_eq!(exit_code_text(Some(0)), "0");
        assert_eq!(exit_code_text(Some(-1)), "-1", "kein NTSTATUS");
        assert_eq!(exit_code_text(Some(i64::from(u32::MAX) + 1)), "4294967296");
        assert_eq!(exit_code_text(None), "?");
    }

    fn listed_manager(tag: &str) -> (&'static Manager, LaunchSpec) {
        let m: &'static Manager = Box::leak(Box::new(Manager::new()));
        m.set_resolver(Arc::new(|_, _, _| Err(program::ResolveError::NotFound)));
        let spec = LaunchSpec { key: Key::new(tag, "m"), program: String::new(), opts: LlamaOpts::with_file("m.gguf"), ctx: 4096, api_key: None, max_loaded: 1, idle: None, fit_margin_mib: opts::DEFAULT_FIT_MARGIN_MIB, fit_preview: true };
        (m, spec)
    }

    fn mem_note() -> MemoryNote {
        MemoryNote { need: Default::default(), free: Default::default(), smaller_ctx: None, exact: false }
    }

    fn put(m: &Manager, spec: &LaunchSpec, no: u64, phase: Phase) {
        let mut e = Entry::new(no, spec.clone());
        e.phase = phase;
        m.lock().entries.push(e);
    }

    /// #431: Ein normal beendeter Server (gestoppt, Leerlauf, Modellwechsel, Einstellungen, Beenden) steht nicht mehr in
    /// der Prozessliste; ein abgestürzter oder nicht gestarteter bleibt.
    #[test]
    fn normally_ended_servers_leave_the_list_but_crashed_ones_stay() {
        for why in [StopReason::User, StopReason::Agent, StopReason::Idle, StopReason::Swapped, StopReason::Settings, StopReason::Quit] {
            let (m, spec) = listed_manager("srv-gone");
            put(&m, &spec, 1, Phase::Stopping);
            m.lock().entries[0].stop_reason = Some(why);
            m.lock().entries[0].stopped();
            assert_eq!(m.phase(&spec.key), Some(Phase::Stopped(why)));
            assert!(m.snapshot().is_empty(), "{why:?}");
            assert!(m.status_no(1).is_none());
            assert!(!m.remove(1), "nichts mehr zu entfernen");
        }
        for ph in [Phase::Crashed, Phase::Failed, Phase::MemoryWarning(mem_note())] {
            let (m, spec) = listed_manager("srv-stay");
            put(&m, &spec, 4, ph.clone());
            assert_eq!(m.snapshot().iter().map(|s| s.no).collect::<Vec<_>>(), vec![4]);
            assert_eq!(m.status_no(4).map(|s| s.phase), Some(ph));
        }
        // Ein Server, der gestoppt wird, bleibt bis zum Ende des Prozesses sichtbar („wird beendet“).
        let (m, spec) = listed_manager("srv-stopping");
        put(&m, &spec, 2, Phase::Stopping);
        assert_eq!(m.snapshot().len(), 1);
    }

    /// #431: Entfernen geht nur ohne laufenden Prozess.
    #[test]
    fn only_servers_without_a_process_can_be_removed() {
        let (m, spec) = listed_manager("srv-remove");
        for (i, ph) in [Phase::Queued, Phase::Starting, Phase::Loading, Phase::Ready, Phase::Stopping].into_iter().enumerate() {
            let no = i as u64 + 1;
            put(&m, &spec, no, ph.clone());
            assert!(!ph.removable() && !m.remove(no), "{ph:?}");
            assert_eq!(m.snapshot().len(), 1, "{ph:?} bleibt");
            m.lock().entries.clear();
        }
        assert!(!m.remove(99), "unbekannt");
        for (no, ph) in [(10, Phase::Crashed), (11, Phase::Failed), (12, Phase::MemoryWarning(mem_note()))] {
            put(&m, &spec, no, ph);
            m.lock().entries[0].message = Some("x".into());
            assert!(m.remove(no));
            assert!(m.snapshot().is_empty() && m.phase(&spec.key).is_none() && m.status_no(no).is_none());
            assert!(!m.remove(no), "zweites Mal nicht");
        }
    }

    /// #431: Erneutes Laden eines beendeten oder entfernten Servers legt ihn sauber neu an – genau ein Eintrag, ohne
    /// Reste (Meldung, Exit-Code) des vorigen Laufs.
    #[test]
    fn loading_again_after_the_end_or_removal_starts_clean() {
        let (m, spec) = listed_manager("srv-again");
        m.hold_starts(true);
        // beendet (unsichtbar): derselbe Eintrag wird wieder sichtbar
        put(&m, &spec, 1, Phase::Stopped(StopReason::Idle));
        assert!(m.snapshot().is_empty());
        assert_eq!(m.request(spec.clone(), Why::Chat, false), Phase::Queued);
        assert_eq!(m.snapshot().iter().map(|s| s.no).collect::<Vec<_>>(), vec![1]);
        // abgestürzt: Neustart räumt Meldung und Exit-Code
        {
            let mut g = m.lock();
            g.entries[0].phase = Phase::Crashed;
            g.entries[0].message = Some("boom".into());
            g.entries[0].exit_code = Some(3);
        }
        assert_eq!(m.request(spec.clone(), Why::Chat, false), Phase::Queued);
        let st = m.status_no(1).unwrap();
        assert_eq!((st.exit_code, st.message), (None, None));
        // entfernt: neuer Eintrag mit neuer Nummer, kein zweiter
        m.lock().entries[0].phase = Phase::Crashed;
        m.lock().next_no = 50;
        assert!(m.remove(1));
        assert_eq!(m.request(spec.clone(), Why::Chat, false), Phase::Queued);
        let list = m.snapshot();
        assert_eq!(list.len(), 1);
        assert_ne!(list[0].no, 1);
        m.hold_starts(false);
    }
}
