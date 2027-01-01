//! Ein laufender Language Server (#367): Prozess (eigenes Job Object, ohne Fenster), Lese- und Schreibfaden, Anfragen
//! mit Zeitgrenze, Dokumente öffnen/ändern/schließen, Diagnosen und Vervollständigen; ab 3.5.0 (#397) die weiteren
//! Anfragen aus [`features`] (Hover, Signaturhilfe, Gehe zu, Verweise, Umbenennen, Code-Aktionen, Formatieren,
//! Gliederung) – je Art höchstens eine offen (eine neue bricht die alte ab), mit Zeitgrenze, Ergebnis als
//! [`Reply::Feature`]. Kein egui: die Oberfläche fragt [`Client::poll`] je Bild ab.
//!
//! Sicherheit (Entscheidung zu #367): Anfragen des Servers, die Dateien ändern, Programme ausführen oder etwas öffnen
//! (`workspace/applyEdit`, `window/showDocument`, `workspace/executeCommand`), lehnt der Lesefaden sofort ab
//! ([`proto::answer_server_request`]). Das Protokoll landet nur im Speicher (höchstens 1 MB je Server, Mitschnitt der
//! Nachrichten nur mit dem Schalter), nie auf der Platte und nie im MCP-Protokoll.

use super::edit::{self, EditPlan, EditScope, Refusal, TextEdit};
use super::features::{self, CodeAction, ColorInfo, ColorPresentation, FeatureKind, FormatOptions, Highlight, Hover, LinkedRanges, Location, PrepareRename, Rgba, SignatureHelp, Symbol, WorkspaceSymbol};
use super::proto::{self, Caps, Completion, Diagnostic, Incoming, Pos, ReadError, Span};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Größe des Protokolls im Speicher je Server.
pub const LOG_BYTES: usize = 1024 * 1024;
/// Antwortet der Server so lange nicht auf `initialize`, gilt er als abgestürzt (zählt für die Absturz-Regel).
pub const INIT_TIMEOUT: Duration = Duration::from_secs(60);
/// Zeitgrenze der längeren Anfragen (#397: Verweise, Umbenennen, Formatieren, Gliederung, Gehe zu).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Längste Zeile der Fehlerausgabe, die gelesen wird (der Rest der Zeile wird verworfen).
const STDERR_LINE: usize = 8192;

/// Eine Zeile mit Obergrenze lesen: höchstens `max` Bytes landen in `out`, der Rest der Zeile wird überlesen. Liefert die
/// Zahl gelesener Bytes (0 = Ende).
pub(crate) fn read_capped_line(r: &mut dyn BufRead, max: usize, out: &mut Vec<u8>) -> std::io::Result<usize> {
    out.clear();
    let mut total = 0;
    loop {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            return Ok(total);
        }
        let (take, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        let room = max.saturating_sub(out.len());
        out.extend_from_slice(&buf[..take.min(room)]);
        r.consume(take);
        total += take;
        if done {
            return Ok(total);
        }
    }
}

/// Protokoll eines Servers im Speicher (Ring, älteste Zeilen fallen weg).
#[derive(Default, Debug)]
pub struct Log {
    lines: VecDeque<String>,
    bytes: usize,
    /// Wächst mit jeder Zeile (die Anzeige merkt sich den zusammengesetzten Text je Stand).
    pub rev: u64,
}

impl Log {
    pub fn push(&mut self, line: impl Into<String>) {
        let mut l: String = line.into();
        if l.len() > 8192 {
            let mut cut = 8192;
            while !l.is_char_boundary(cut) {
                cut -= 1;
            }
            l.truncate(cut);
            l.push('…');
        }
        self.bytes += l.len();
        self.rev += 1;
        self.lines.push_back(l);
        while self.bytes > LOG_BYTES {
            match self.lines.pop_front() {
                Some(x) => self.bytes -= x.len(),
                None => break,
            }
        }
    }

    pub fn lines(&self) -> impl Iterator<Item = &String> {
        self.lines.iter()
    }

    pub fn text(&self) -> String {
        self.lines.iter().cloned().collect::<Vec<_>>().join("\n")
    }
}

/// Zustand eines Servers.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Gestartet, `initialize` läuft.
    Starting,
    Ready,
    /// Beendet (Grund für die Anzeige).
    Exited(String),
}

/// Was der Lesefaden meldet.
enum Event {
    Message(Incoming),
    /// Strom zu Ende oder kaputt (Grund).
    Closed(String),
    Stderr(String),
}

/// Ergebnis einer Anfrage, das die Oberfläche abholt.
#[derive(Debug, PartialEq)]
pub enum Reply {
    Completions { ticket: u64, items: Vec<Completion>, incomplete: bool },
    /// Antwort auf `completionItem/resolve` (#432): der aufgelöste Eintrag ([`Completion::merge_resolved`]).
    CompletionResolved { ticket: u64, item: Value },
    /// Zeitgrenze oder Fehler des Servers (`ticket` der Anfrage).
    Failed { ticket: u64, message: String },
    /// Antwort auf eine Anfrage aus #397: Art, Dokument und dessen Version beim Fragen (die Oberfläche verwirft, was
    /// nicht mehr passt).
    Feature { ticket: u64, kind: FeatureKind, uri: String, version: i64, result: Feature },
}

/// Ergebnis einer Anfrage aus #397 (Positionen in der Kodierung des Servers, [`Caps::encoding`]).
#[derive(Debug, PartialEq)]
pub enum Feature {
    Hover(Option<Hover>),
    SignatureHelp(Option<SignatureHelp>),
    /// Definition, Deklaration, Typ, Implementierung, Verweise.
    Locations(Vec<Location>),
    PrepareRename(PrepareRename),
    /// Geprüfter Plan (`Ok` mit leerem Plan = nichts umzubenennen).
    Rename(Result<EditPlan, Refusal>),
    CodeActions(Vec<CodeAction>),
    /// `codeAction/resolve` (`None` = Antwort unbrauchbar).
    CodeActionResolved(Option<CodeAction>),
    /// Änderungen für das gefragte Dokument (geprüft auf Überlappung, in der Reihenfolge zum Anwenden); abgelehnt,
    /// wenn sich das Dokument seit dem Fragen geändert hat.
    Formatting(Result<Vec<TextEdit>, Refusal>),
    Symbols { items: Vec<Symbol>, cut: bool },
    /// `workspace/symbol` (#433).
    WorkspaceSymbols { items: Vec<WorkspaceSymbol>, cut: bool },
    /// `textDocument/selectionRange` (#435): die Bereiche von innen nach außen (Server-Kodierung).
    SelectionRanges(Vec<Span>),
    /// Vorkommen des Symbols am Cursor (#434).
    Highlights(Vec<Highlight>),
    /// Gekoppelte Bereiche (#436; `None` = hier gibt es nichts zu koppeln).
    LinkedEditing(Option<LinkedRanges>),
    /// Änderungen nach einem Auslösezeichen (#436): geprüft wie beim Formatieren, abgelehnt, wenn sich das Dokument
    /// seit dem Fragen geändert hat.
    OnTypeFormatting(Result<Vec<TextEdit>, Refusal>),
    /// Farbwerte des Dokuments (#437).
    Colors(Vec<ColorInfo>),
    /// Schreibweisen einer Farbe (#437).
    ColorPresentations(Vec<ColorPresentation>),
    /// Faltbereiche (#443).
    FoldingRanges(Vec<super::view_features::FoldingRange>),
    /// Code-Lens (#438) bzw. eine aufgelöste.
    CodeLens(Vec<super::view_features::CodeLens>),
    CodeLensResolved(Option<super::view_features::CodeLens>),
    /// Hierarchie (#439): Einträge (Vorbereitung, Ober-/Untertypen) bzw. Aufrufe mit ihren Stellen.
    HierItems(Vec<super::view_features::HierItem>),
    Calls(Vec<(super::view_features::HierItem, Vec<super::proto::Span>)>),
    /// Inlay-Hinweise (#441) und semantische Tokens (#442; `None` = unlesbar).
    InlayHints(Vec<super::view_features::InlayHint>),
    SemTokens(Option<super::view_features::SemTokens>),
}

enum Pending {
    Initialize,
    Shutdown,
    /// `typed` = beim Fragen schon getippter Wortanfang (#430: bestimmt, was beim Kürzen auf `max` bleibt).
    Completion { ticket: u64, max: usize, typed: String },
    /// `completionItem/resolve` (#432).
    CompletionResolve { ticket: u64 },
    /// Diagnosen abholen (Pull): Adresse und Version beim Fragen.
    Diagnostic { uri: String, version: i64 },
    /// Anfrage aus #397: Dokument und Version beim Fragen; `asked` = alle offenen Dokumente beim Fragen (nur für
    /// Bearbeitungen, siehe [`edit::plan`]).
    Feature { ticket: u64, kind: FeatureKind, uri: String, version: i64, asked: Option<HashMap<String, i64>> },
}

/// Diagnosen einer Datei (zum Stand `version` des Dokuments, falls der Server sie nennt).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileDiagnostics {
    pub version: Option<i64>,
    pub items: Vec<Diagnostic>,
    /// Mehr als die Grenze je Datei: abgeschnitten.
    pub cut: bool,
}

/// Grenzen eines Servers.
#[derive(Clone, Copy, Debug)]
pub struct ClientLimits {
    pub max_message: usize,
    pub completion_timeout: Duration,
    pub max_diagnostics: usize,
    pub trace: bool,
    /// Zeitgrenze für die Antwort auf `initialize` (danach gilt der Server als abgestürzt).
    pub init_timeout: Duration,
    /// Zeitgrenze der längeren Anfragen aus #397 (die kurzen – Hover, Signaturhilfe, Vorprüfung, Code-Aktionen – haben
    /// die des Vervollständigens).
    pub request_timeout: Duration,
}

impl Default for ClientLimits {
    fn default() -> Self {
        ClientLimits { max_message: proto::DEFAULT_MAX_MESSAGE, completion_timeout: Duration::from_secs(5), max_diagnostics: 1000, trace: false, init_timeout: INIT_TIMEOUT, request_timeout: REQUEST_TIMEOUT }
    }
}

/// Grund von [`Reply::Failed`], wenn Paneldeck den Server beendet hat (anders als „server ended“ bei einem Absturz).
pub const STOPPED: &str = "server stopped";

/// Ein Language Server.
pub struct Client {
    /// Kennung dieses Laufs: nach einem Neustart unter demselben Schlüssel eine andere.
    pub id: u64,
    tx: mpsc::Sender<Value>,
    rx: mpsc::Receiver<Event>,
    next_id: i64,
    pending: HashMap<i64, (Pending, Instant)>,
    pub caps: Caps,
    pub state: State,
    pub log: Log,
    limits: ClientLimits,
    /// Offene Dokumente: Adresse → Version.
    docs: HashMap<String, i64>,
    /// Diagnosen je Adresse.
    pub diagnostics: HashMap<String, FileDiagnostics>,
    /// Zähler: wächst bei jeder neuen Diagnose-Meldung (die Oberfläche merkt so Änderungen).
    pub diag_gen: u64,
    replies: Vec<Reply>,
    /// Nach `initialize` zu sendende Nachrichten (Dokumente, die vorher geöffnet wurden).
    queued: Vec<Value>,
    pub pid: Option<u32>,
    process: Option<std::process::Child>,
    /// Fehlerausgabe des Prozesses (zeilenweise).
    stderr: Option<mpsc::Receiver<Event>>,
    #[cfg_attr(not(any(windows, unix)), allow(dead_code))]
    job: Option<crate::platform::process::SessionJob>,
    pub last_used: Instant,
    /// Start (Zeitgrenze für `initialize`).
    started: Instant,
    /// Stand des Fortschritts (`$/progress`): Titel/Meldung, solange etwas läuft.
    pub progress: Option<String>,
    /// Laufende Fortschritte je Token (#432: rust-analyzer meldet mehrere zugleich; das Ende des einen darf den
    /// anderen nicht ausblenden). Angezeigt wird der zuletzt gemeldete.
    progress_tokens: Vec<Progress>,
    /// Bitten des Servers um neues Fragen (`workspace/…/refresh`), gezählt je Art.
    refreshes: Refreshes,
    /// Projektwurzel des Servers (#397): Grenze für Bearbeitungen, Umrechnung der Adressen in Pfade. Setzt
    /// [`super::Servers::ensure`]; ohne Bereich werden alle Bearbeitungen abgelehnt.
    pub scope: Option<EditScope>,
}

/// Einen `$/progress`-Schritt einsortieren (#432): `begin` legt den Token an (Titel), `report` ändert die Meldung
/// (Titel bleibt), `end` entfernt nur diesen Token. Liefert die Anzeige: der zuletzt gemeldete laufende Fortschritt.
fn progress_step(tokens: &mut Vec<Progress>, token: &str, v: Option<&Value>) -> Option<String> {
    let text = |k: &str| v.and_then(|v| v.get(k)).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(|s| s.chars().take(80).collect::<String>());
    match v.and_then(|v| v.get("kind")).and_then(Value::as_str) {
        Some("begin") => {
            tokens.retain(|p| p.token != token);
            if tokens.len() >= 64 {
                tokens.remove(0);
            }
            tokens.push(Progress { token: token.to_string(), title: text("title").unwrap_or_else(|| "…".into()), message: text("message") });
        }
        Some("report") => {
            if let Some(i) = tokens.iter().position(|p| p.token == token) {
                let mut p = tokens.remove(i);
                if let Some(m) = text("message") {
                    p.message = Some(m);
                }
                tokens.push(p);
            }
        }
        Some("end") => tokens.retain(|p| p.token != token),
        _ => {}
    }
    tokens.last().map(|p| match &p.message {
        Some(m) if p.title != "…" => format!("{} – {m}", p.title).chars().take(80).collect(),
        Some(m) => m.clone(),
        None => p.title.clone(),
    })
}

/// Zähler der Bitten um neues Fragen (Review 3.13.0): semantische Tokens, Inlay-Hinweise, Code-Lens.
#[derive(Default)]
struct Refreshes {
    sem: u64,
    inlay: u64,
    lens: u64,
}

/// Ein laufender Fortschritt (`$/progress`, #432).
#[derive(Clone, Debug, PartialEq)]
struct Progress {
    token: String,
    title: String,
    message: Option<String>,
}

impl Client {
    /// Mit fertigen Strömen (Tests, Prozess): startet Lese- und Schreibfaden und sendet `initialize`.
    pub fn with_streams(read: Box<dyn Read + Send>, write: Box<dyn Write + Send>, root: &Path, limits: ClientLimits, init: Option<Value>) -> Client {
        let (tx, wrx) = mpsc::channel::<Value>();
        let (etx, rx) = mpsc::channel::<Event>();
        // Schreibfaden
        std::thread::spawn(move || {
            let mut w = write;
            while let Ok(m) = wrx.recv() {
                if proto::write_message(&mut w, &m).is_err() {
                    break;
                }
            }
        });
        // Lesefaden: beantwortet Anfragen des Servers selbst (verweigert, was etwas ändern würde)
        let answer = tx.clone();
        let max = limits.max_message;
        std::thread::spawn(move || {
            let mut r = BufReader::new(read);
            loop {
                match proto::read_message(&mut r, max) {
                    Ok(v) => match proto::classify(v) {
                        Some(Incoming::Request { id, method, params }) => {
                            let _ = answer.send(proto::answer_server_request(&id, &method, &params));
                            if etx.send(Event::Message(Incoming::Request { id, method, params: Value::Null })).is_err() {
                                break;
                            }
                        }
                        Some(m) => {
                            if etx.send(Event::Message(m)).is_err() {
                                break;
                            }
                        }
                        None => {}
                    },
                    Err(e) => {
                        let why = match e {
                            ReadError::Eof => "eof".to_string(),
                            ReadError::TooLarge(n) => format!("message too large ({n} bytes)"),
                            ReadError::Malformed(m) => format!("malformed message: {m}"),
                            ReadError::Io(m) => m,
                        };
                        let _ = etx.send(Event::Closed(why));
                        break;
                    }
                }
            }
        });
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut c = Client {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            tx,
            rx,
            next_id: 1,
            pending: HashMap::new(),
            caps: Caps::default(),
            state: State::Starting,
            log: Log::default(),
            limits,
            docs: HashMap::new(),
            diagnostics: HashMap::new(),
            diag_gen: 0,
            replies: Vec::new(),
            queued: Vec::new(),
            pid: None,
            process: None,
            stderr: None,
            job: None,
            last_used: Instant::now(),
            started: Instant::now(),
            progress: None,
            progress_tokens: Vec::new(),
            refreshes: Refreshes::default(),
            scope: None,
        };
        let root_s = root.to_string_lossy().to_string();
        let uri = proto::path_to_uri(&root_s);
        let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| root_s.clone());
        let mut params = proto::initialize_params(std::process::id(), &uri, &name);
        if let Some(o) = init {
            params["initializationOptions"] = o;
        }
        c.request(Pending::Initialize, "initialize", params);
        c
    }

    /// Server starten: `program` mit `args` im Ordner `cwd`, ohne Fenster, in einem eigenen Job Object (endet mit
    /// Paneldeck), Fehlerausgabe ins Protokoll.
    pub fn spawn(program: &Path, args: &[String], raw_tail: Option<&str>, cwd: &Path, root: &Path, limits: ClientLimits, init: Option<Value>) -> Result<Client, String> {
        let mut cmd = std::process::Command::new(program);
        cmd.args(args).current_dir(cwd).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        // Befehlszeile einer `.cmd`-Hülle unverändert (sonst maskiert Rust die Anführungszeichen für cmd unlesbar).
        if let Some(t) = raw_tail {
            crate::platform::process::raw_arg(&mut cmd, t.to_string());
        }
        // Programme ohne Pfad (z. B. `node` in einer npm-Hülle) nie im Arbeitsordner (= Projekt) suchen.
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
        crate::platform::process::hide_window(&mut cmd);
        let job = crate::platform::process::SessionJob::new();
        if let Some(j) = &job {
            j.kill_on_close();
        }
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let pid = child.id();
        #[cfg(windows)]
        if let Some(j) = &job {
            use std::os::windows::io::AsRawHandle;
            j.adopt(child.as_raw_handle(), pid);
        }
        #[cfg(unix)]
        if let Some(j) = &job {
            j.adopt_pid(pid);
        }
        let out = child.stdout.take().ok_or("no stdout")?;
        let inp = child.stdin.take().ok_or("no stdin")?;
        let err = child.stderr.take();
        let mut c = Client::with_streams(Box::new(out), Box::new(inp), root, limits, init);
        c.pid = Some(pid);
        c.process = Some(child);
        c.job = job;
        if let Some(e) = err {
            // Fehlerausgabe des Servers zeilenweise ins Protokoll (über den Ereignis-Kanal).
            let (etx, erx) = mpsc::channel::<Event>();
            std::thread::spawn(move || {
                let mut r = BufReader::new(e);
                let mut buf = Vec::new();
                while let Ok(n) = read_capped_line(&mut r, STDERR_LINE, &mut buf) {
                    if n == 0 {
                        break;
                    }
                    let line = String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string();
                    if etx.send(Event::Stderr(line)).is_err() {
                        break;
                    }
                }
            });
            c.stderr = Some(erx);
        }
        c.log.push(format!("started {} (pid {pid})", program.display()));
        Ok(c)
    }

    fn send(&mut self, msg: Value) {
        if self.limits.trace {
            self.log.push(format!("→ {msg}"));
        }
        let _ = self.tx.send(msg);
    }

    fn request(&mut self, kind: Pending, method: &str, params: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, (kind, Instant::now()));
        self.send(proto::request(id, method, params));
        id
    }

    fn notify(&mut self, method: &str, params: Value) {
        let msg = proto::notification(method, params);
        if self.state == State::Starting {
            self.queued.push(msg);
        } else {
            self.send(msg);
        }
    }

    /// Diagnosen abholen (Pull, falls der Server es so will); ein älteres Abholen für dieselbe Adresse wird verworfen.
    fn pull(&mut self, uri: &str) {
        if self.state != State::Ready || !self.caps.pull_diagnostics {
            return;
        }
        let Some(&version) = self.docs.get(uri) else { return };
        let old: Vec<i64> = self.pending.iter().filter(|(_, (p, _))| matches!(p, Pending::Diagnostic { uri: u, .. } if u == uri)).map(|(id, _)| *id).collect();
        for id in old {
            self.pending.remove(&id);
            self.send(proto::notification("$/cancelRequest", json!({"id": id})));
        }
        self.request(Pending::Diagnostic { uri: uri.to_string(), version }, "textDocument/diagnostic", json!({"textDocument": {"uri": uri}}));
    }

    /// Vor der Antwort auf `initialize`: für dieses Dokument nur den neuesten Text vormerken (nie eine wachsende
    /// Schlange): das vorgemerkte `didOpen` bekommt den neuen Text, `didChange` entfällt.
    fn queue_latest(&mut self, uri: &str, version: i64, text: &str) -> bool {
        for q in self.queued.iter_mut() {
            if q["method"] == "textDocument/didOpen" && q["params"]["textDocument"]["uri"] == uri {
                q["params"]["textDocument"]["text"] = Value::String(text.to_string());
                q["params"]["textDocument"]["version"] = json!(version);
                return true;
            }
        }
        false
    }

    /// Dokument öffnen (`didOpen`); schon offen = nichts.
    pub fn open(&mut self, uri: &str, language: &str, text: &str) {
        if self.docs.contains_key(uri) || matches!(self.state, State::Exited(_)) {
            return;
        }
        self.docs.insert(uri.to_string(), 1);
        self.notify("textDocument/didOpen", json!({"textDocument": {"uri": uri, "languageId": language_id(language), "version": 1, "text": text}}));
        self.pull(uri);
        self.last_used = Instant::now();
    }

    /// Ganzen Text senden (`didChange` sofort, Entscheidung zu #367: nur das Anzeigen der Diagnosen wartet).
    pub fn change(&mut self, uri: &str, text: &str) -> Option<i64> {
        let v = self.docs.get_mut(uri)?;
        *v += 1;
        let version = *v;
        if self.state == State::Starting && self.queue_latest(uri, version, text) {
            self.last_used = Instant::now();
            return Some(version);
        }
        self.notify("textDocument/didChange", json!({"textDocument": {"uri": uri, "version": version}, "contentChanges": [{"text": text}]}));
        self.pull(uri);
        // Diagnosen für einen älteren Stand sind ab jetzt veraltet (die Oberfläche zeigt sie nicht mehr an).
        self.last_used = Instant::now();
        Some(version)
    }

    /// Mitschnitt der Nachrichten an?
    pub fn traced(&self) -> bool {
        self.limits.trace
    }

    pub fn open_docs(&self) -> usize {
        self.docs.len()
    }

    /// Arbeitsspeicher des Prozesses (Bytes; unter WSL nur der von `wsl.exe`, darum dort `None`).
    pub fn memory(&self) -> Option<u64> {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            self.process.as_ref().and_then(|p| crate::platform::process::working_set(p.as_raw_handle()))
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    pub fn version(&self, uri: &str) -> Option<i64> {
        self.docs.get(uri).copied()
    }

    pub fn saved(&mut self, uri: &str, text: &str) {
        if !self.docs.contains_key(uri) {
            return;
        }
        let params = if self.caps.save_text { json!({"textDocument": {"uri": uri}, "text": text}) } else { json!({"textDocument": {"uri": uri}}) };
        self.notify("textDocument/didSave", params);
    }

    pub fn close(&mut self, uri: &str) {
        if self.docs.remove(uri).is_some() {
            self.diagnostics.remove(uri);
            self.diag_gen += 1;
            self.notify("textDocument/didClose", json!({"textDocument": {"uri": uri}}));
        }
    }

    /// Vervollständigen an `pos` anfragen; die Antwort kommt als [`Reply::Completions`] mit diesem `ticket`, höchstens
    /// `max` Einträge – bei mehr die zum schon getippten Wortanfang `typed` passenden ([`proto::parse_completions`]).
    pub fn complete(&mut self, uri: &str, pos: Pos, trigger: Option<char>, ticket: u64, max: usize, typed: &str) -> bool {
        if self.state != State::Ready || !self.caps.completion || !self.docs.contains_key(uri) {
            return false;
        }
        let context = match trigger {
            Some(c) => json!({"triggerKind": 2, "triggerCharacter": c.to_string()}),
            None => json!({"triggerKind": 1}),
        };
        self.request(Pending::Completion { ticket, max, typed: typed.to_string() }, "textDocument/completion", json!({"textDocument": {"uri": uri}, "position": pos.json(), "context": context}));
        self.last_used = Instant::now();
        true
    }

    /// Einen Vorschlag auflösen lassen (`completionItem/resolve`, #432): `raw` = der Eintrag, wie der Server ihn
    /// geschickt hat. Die Antwort kommt als [`Reply::CompletionResolved`] mit diesem `ticket`. Eine noch offene
    /// Auflösung wird abgebrochen (immer nur der markierte Eintrag).
    pub fn resolve_completion(&mut self, raw: &Value, ticket: u64) -> bool {
        if self.state != State::Ready || !self.caps.completion_resolve {
            return false;
        }
        let ids: Vec<i64> = self.pending.iter().filter(|(_, (p, _))| matches!(p, Pending::CompletionResolve { .. })).map(|(id, _)| *id).collect();
        self.cancel_ids(ids);
        self.request(Pending::CompletionResolve { ticket }, "completionItem/resolve", raw.clone());
        self.last_used = Instant::now();
        true
    }

    /// Anfragen abbrechen, deren Ergebnis keiner mehr will (`$/cancelRequest`).
    pub fn cancel_completions(&mut self) {
        let ids: Vec<i64> = self.pending.iter().filter(|(_, (p, _))| matches!(p, Pending::Completion { .. })).map(|(id, _)| *id).collect();
        for id in ids {
            self.pending.remove(&id);
            self.send(proto::notification("$/cancelRequest", json!({"id": id})));
        }
    }

    /// Kann der Server diese Anfrage (und läuft er)?
    pub fn supports(&self, kind: FeatureKind) -> bool {
        self.state == State::Ready && self.caps.supports(kind)
    }

    /// Offene Dokumente: Adresse → Version (für [`EditPlan::still_current`]).
    pub fn versions(&self) -> &HashMap<String, i64> {
        &self.docs
    }

    /// Vor dem Anwenden eines Plans: stimmen die Stände der offenen Dokumente noch?
    pub fn check_plan(&self, plan: &EditPlan) -> Result<(), Refusal> {
        let scope = self.scope.as_ref().ok_or(Refusal::NoScope)?;
        plan.still_current(scope, &self.docs)
    }

    /// Anfrage aus #397 senden: nur für offene Dokumente und wenn der Server sie kann; eine offene Anfrage derselben
    /// Art wird abgebrochen (`$/cancelRequest`). Die Antwort kommt als [`Reply::Feature`] bzw. [`Reply::Failed`].
    fn feature(&mut self, kind: FeatureKind, uri: &str, params: Value, ticket: u64) -> bool {
        let Some(&version) = self.docs.get(uri) else { return false };
        self.feature_at(kind, uri, version, params, ticket)
    }

    /// Wie [`Client::feature`], aber ohne Dokument (`workspace/symbol`: `uri` leer, Stand 0).
    fn feature_at(&mut self, kind: FeatureKind, uri: &str, version: i64, params: Value, ticket: u64) -> bool {
        if !self.supports(kind) {
            return false;
        }
        self.cancel(kind);
        let asked = kind.edits_workspace().then(|| self.docs.clone());
        self.request(Pending::Feature { ticket, kind, uri: uri.to_string(), version, asked }, kind.method(), params);
        self.last_used = Instant::now();
        true
    }

    fn at(uri: &str, pos: Pos) -> Value {
        json!({"textDocument": {"uri": uri}, "position": pos.json()})
    }

    /// Hover an `pos`.
    pub fn hover(&mut self, uri: &str, pos: Pos, ticket: u64) -> bool {
        self.feature(FeatureKind::Hover, uri, Self::at(uri, pos), ticket)
    }

    /// Signaturhilfe: `trigger` = Auslösezeichen; ohne Zeichen und `retrigger` = nach einer Änderung bei offener Hilfe.
    pub fn signature_help(&mut self, uri: &str, pos: Pos, trigger: Option<char>, retrigger: bool, ticket: u64) -> bool {
        let mut p = Self::at(uri, pos);
        p["context"] = match trigger {
            Some(c) => json!({"triggerKind": 2, "triggerCharacter": c.to_string(), "isRetrigger": retrigger}),
            None if retrigger => json!({"triggerKind": 3, "isRetrigger": true}),
            None => json!({"triggerKind": 1, "isRetrigger": false}),
        };
        self.feature(FeatureKind::SignatureHelp, uri, p, ticket)
    }

    /// Gehe zu Definition, Deklaration, Typ oder Implementierung (andere Arten: `false`).
    pub fn goto(&mut self, kind: FeatureKind, uri: &str, pos: Pos, ticket: u64) -> bool {
        if !matches!(kind, FeatureKind::Definition | FeatureKind::Declaration | FeatureKind::TypeDefinition | FeatureKind::Implementation) {
            return false;
        }
        self.feature(kind, uri, Self::at(uri, pos), ticket)
    }

    /// Alle Verweise (`include_declaration`: auch die Stelle der Deklaration).
    pub fn references(&mut self, uri: &str, pos: Pos, include_declaration: bool, ticket: u64) -> bool {
        let mut p = Self::at(uri, pos);
        p["context"] = json!({"includeDeclaration": include_declaration});
        self.feature(FeatureKind::References, uri, p, ticket)
    }

    /// Vorprüfung vor dem Umbenennen (Bereich und Vorschlag).
    pub fn prepare_rename(&mut self, uri: &str, pos: Pos, ticket: u64) -> bool {
        self.feature(FeatureKind::PrepareRename, uri, Self::at(uri, pos), ticket)
    }

    /// Umbenennen in `new_name` (leer oder mit Zeilenumbruch: `false`). Das Ergebnis ist ein geprüfter Plan.
    pub fn rename(&mut self, uri: &str, pos: Pos, new_name: &str, ticket: u64) -> bool {
        if new_name.is_empty() || new_name.contains(['\n', '\r']) || new_name.len() > 1000 {
            return false;
        }
        let mut p = Self::at(uri, pos);
        p["newName"] = Value::from(new_name);
        self.feature(FeatureKind::Rename, uri, p, ticket)
    }

    /// Code-Aktionen für `range`: `diagnostics` = die Diagnosen dort (wie vom Server, siehe [`Diagnostic::wire`]),
    /// `only` = gewünschte Arten (leer = alle), `automatic` = ungefragt (z. B. Glühbirne) statt vom Nutzer verlangt.
    pub fn code_actions(&mut self, uri: &str, range: Span, diagnostics: &[Diagnostic], only: &[String], automatic: bool, ticket: u64) -> bool {
        let mut context = json!({"diagnostics": diagnostics.iter().take(100).map(|d| d.wire.clone()).collect::<Vec<_>>(), "triggerKind": if automatic { 2 } else { 1 }});
        if !only.is_empty() {
            context["only"] = json!(only);
        }
        self.feature(FeatureKind::CodeAction, uri, json!({"textDocument": {"uri": uri}, "range": span_json(range), "context": context}), ticket)
    }

    /// Bearbeitung einer Code-Aktion nachladen (`codeAction/resolve`); `uri` = Dokument, für das sie gefragt wurde.
    pub fn resolve_code_action(&mut self, uri: &str, action: &CodeAction, ticket: u64) -> bool {
        let Some(raw) = action.raw.clone().filter(|_| action.resolvable) else { return false };
        self.feature(FeatureKind::CodeActionResolve, uri, raw, ticket)
    }

    /// Ganzes Dokument über den Server formatieren.
    pub fn format(&mut self, uri: &str, options: &FormatOptions, ticket: u64) -> bool {
        self.feature(FeatureKind::Formatting, uri, json!({"textDocument": {"uri": uri}, "options": options.json()}), ticket)
    }

    /// Bereich über den Server formatieren.
    pub fn format_range(&mut self, uri: &str, range: Span, options: &FormatOptions, ticket: u64) -> bool {
        self.feature(FeatureKind::RangeFormatting, uri, json!({"textDocument": {"uri": uri}, "range": span_json(range), "options": options.json()}), ticket)
    }

    /// Gliederung des Dokuments.
    pub fn document_symbols(&mut self, uri: &str, ticket: u64) -> bool {
        self.feature(FeatureKind::DocumentSymbol, uri, json!({"textDocument": {"uri": uri}}), ticket)
    }

    /// Symbole im ganzen Projekt suchen (#433); eine offene Suche wird abgebrochen. Leere Suche: `false`.
    pub fn workspace_symbols(&mut self, query: &str, ticket: u64) -> bool {
        if query.trim().is_empty() || query.len() > 1000 {
            return false;
        }
        self.feature_at(FeatureKind::WorkspaceSymbol, "", 0, json!({"query": query}), ticket)
    }

    /// Auswahlbereiche an `pos` (#435), von innen nach außen.
    pub fn selection_ranges(&mut self, uri: &str, pos: Pos, ticket: u64) -> bool {
        self.feature(FeatureKind::SelectionRange, uri, json!({"textDocument": {"uri": uri}, "positions": [pos.json()]}), ticket)
    }

    /// Vorkommen des Symbols an `pos` (#434).
    pub fn highlights(&mut self, uri: &str, pos: Pos, ticket: u64) -> bool {
        self.feature(FeatureKind::DocumentHighlight, uri, Self::at(uri, pos), ticket)
    }

    /// Gekoppelte Bereiche an `pos` (#436).
    pub fn linked_editing(&mut self, uri: &str, pos: Pos, ticket: u64) -> bool {
        self.feature(FeatureKind::LinkedEditingRange, uri, Self::at(uri, pos), ticket)
    }

    /// Formatieren nach dem getippten Zeichen `ch` (#436); `pos` = Cursor hinter dem Zeichen.
    pub fn on_type_formatting(&mut self, uri: &str, pos: Pos, ch: char, options: &FormatOptions, ticket: u64) -> bool {
        self.feature(FeatureKind::OnTypeFormatting, uri, json!({"textDocument": {"uri": uri}, "position": pos.json(), "ch": ch.to_string(), "options": options.json()}), ticket)
    }

    /// Farbwerte des Dokuments (#437).
    pub fn document_colors(&mut self, uri: &str, ticket: u64) -> bool {
        self.feature(FeatureKind::DocumentColor, uri, json!({"textDocument": {"uri": uri}}), ticket)
    }

    /// Schreibweisen der Farbe `color` an `range` (#437).
    pub fn color_presentations(&mut self, uri: &str, color: Rgba, range: Span, ticket: u64) -> bool {
        self.feature(FeatureKind::ColorPresentation, uri, json!({"textDocument": {"uri": uri}, "color": color.json(), "range": span_json(range)}), ticket)
    }

    /// Faltbereiche des Dokuments (#443).
    pub fn folding_ranges(&mut self, uri: &str, ticket: u64) -> bool {
        self.feature(FeatureKind::FoldingRange, uri, json!({"textDocument": {"uri": uri}}), ticket)
    }

    /// Code-Lens des Dokuments (#438).
    pub fn code_lens(&mut self, uri: &str, ticket: u64) -> bool {
        self.feature(FeatureKind::CodeLens, uri, json!({"textDocument": {"uri": uri}}), ticket)
    }

    /// Eine Code-Lens auflösen (die Lens geht unverändert zurück an den Server).
    pub fn code_lens_resolve(&mut self, uri: &str, lens: &Value, ticket: u64) -> bool {
        self.feature(FeatureKind::CodeLensResolve, uri, lens.clone(), ticket)
    }

    /// Inlay-Hinweise für die Zeilen `lines` (#441).
    pub fn inlay_hints(&mut self, uri: &str, range: Span, ticket: u64) -> bool {
        self.feature(FeatureKind::InlayHint, uri, json!({"textDocument": {"uri": uri}, "range": range.json()}), ticket)
    }

    /// Semantische Tokens (#442): `previous` = Ergebnis-Kennung für eine Änderungsliste, `range` = nur ein Bereich.
    pub fn semantic_tokens(&mut self, uri: &str, previous: Option<&str>, range: Option<Span>, ticket: u64) -> bool {
        let doc = json!({"uri": uri});
        match (range, previous) {
            (Some(r), _) => self.feature(FeatureKind::SemanticRange, uri, json!({"textDocument": doc, "range": r.json()}), ticket),
            (None, Some(p)) if self.caps.sem_delta => self.feature(FeatureKind::SemanticDelta, uri, json!({"textDocument": doc, "previousResultId": p}), ticket),
            _ => self.feature(FeatureKind::SemanticFull, uri, json!({"textDocument": doc}), ticket),
        }
    }

    /// Hierarchie vorbereiten (#439): `types` = Typhierarchie, sonst Aufrufe.
    pub fn hierarchy_prepare(&mut self, uri: &str, pos: Pos, types: bool, ticket: u64) -> bool {
        let k = if types { FeatureKind::TypeHierarchyPrepare } else { FeatureKind::CallHierarchyPrepare };
        self.feature(k, uri, Self::at(uri, pos), ticket)
    }

    /// Kinder eines Eintrags (#439): `kind` = eingehende/ausgehende Aufrufe, Ober-/Untertypen. `uri` = Dokument, aus dem
    /// die Hierarchie stammt (Stand für die Zuordnung).
    pub fn hierarchy_children(&mut self, kind: FeatureKind, uri: &str, item: &Value, ticket: u64) -> bool {
        self.feature(kind, uri, json!({"item": item}), ticket)
    }

    /// Offene Anfrage dieser Art abbrechen (die Antwort wird nie geliefert).
    pub fn cancel(&mut self, kind: FeatureKind) {
        let ids: Vec<i64> = self.pending.iter().filter(|(_, (p, _))| matches!(p, Pending::Feature { kind: k, .. } if *k == kind)).map(|(id, _)| *id).collect();
        self.cancel_ids(ids);
    }

    /// Anfrage mit diesem `ticket` abbrechen (Vervollständigen oder #397).
    pub fn cancel_ticket(&mut self, ticket: u64) {
        let ids: Vec<i64> = self.pending.iter().filter(|(_, (p, _))| matches!(p, Pending::Feature { ticket: t, .. } | Pending::Completion { ticket: t, .. } | Pending::CompletionResolve { ticket: t } if *t == ticket)).map(|(id, _)| *id).collect();
        self.cancel_ids(ids);
    }

    /// Läuft gerade eine Anfrage dieser Art? Eine neue derselben Art bräche sie ab ([`Client::feature`]) – MCP (#397)
    /// fragt deshalb vorher und wartet lieber (`busy`), statt eine Anfrage des Nutzers abzubrechen.
    pub fn busy_with(&self, kind: FeatureKind) -> bool {
        self.pending.values().any(|(p, _)| matches!(p, Pending::Feature { kind: k, .. } if *k == kind))
    }

    /// Kommt für dieses `ticket` noch ein Ergebnis (Anfrage offen oder Ergebnis abholbereit)? `false` = abgebrochen
    /// (z. B. von einer neueren Anfrage derselben Art) oder schon abgeholt.
    pub fn expects(&self, ticket: u64) -> bool {
        self.pending.values().any(|(p, _)| matches!(p, Pending::Feature { ticket: t, .. } if *t == ticket))
            || self.replies.iter().any(|r| matches!(r, Reply::Feature { ticket: t, .. } | Reply::Failed { ticket: t, .. } if *t == ticket))
    }

    /// Wie oft der Server um neues Fragen dieser Art gebeten hat (andere Arten: 0).
    pub fn refreshes(&self, kind: FeatureKind) -> u64 {
        match kind {
            FeatureKind::SemanticFull | FeatureKind::SemanticDelta | FeatureKind::SemanticRange => self.refreshes.sem,
            FeatureKind::InlayHint => self.refreshes.inlay,
            FeatureKind::CodeLens => self.refreshes.lens,
            _ => 0,
        }
    }

    fn cancel_ids(&mut self, ids: Vec<i64>) {
        for id in ids {
            self.pending.remove(&id);
            self.send(proto::notification("$/cancelRequest", json!({"id": id})));
        }
    }

    /// Antwort einer Anfrage aus #397 auswerten.
    fn feature_result(&self, kind: FeatureKind, v: &Value, uri: &str, version: i64, asked: Option<&HashMap<String, i64>>) -> Feature {
        let scope = self.scope.as_ref();
        let docs = &self.docs;
        let mut plan = |e: &Value| edit::plan(e, scope, docs, asked);
        match kind {
            FeatureKind::Hover => Feature::Hover(features::parse_hover(v)),
            FeatureKind::SignatureHelp => Feature::SignatureHelp(features::parse_signature_help(v, self.caps.encoding)),
            FeatureKind::Definition | FeatureKind::Declaration | FeatureKind::TypeDefinition | FeatureKind::Implementation | FeatureKind::References => Feature::Locations(features::parse_locations(v, scope)),
            FeatureKind::PrepareRename => Feature::PrepareRename(features::parse_prepare_rename(v)),
            FeatureKind::Rename => Feature::Rename(plan(v)),
            FeatureKind::CodeAction => Feature::CodeActions(features::parse_code_actions(v, &mut plan, self.caps.code_action_resolve)),
            FeatureKind::CodeActionResolve => Feature::CodeActionResolved(features::parse_code_action(v, &mut plan, false)),
            FeatureKind::Formatting | FeatureKind::RangeFormatting => Feature::Formatting(checked_edits(docs, uri, version, v)),
            FeatureKind::OnTypeFormatting => Feature::OnTypeFormatting(checked_edits(docs, uri, version, v)),
            FeatureKind::DocumentHighlight => Feature::Highlights(features::parse_highlights(v)),
            FeatureKind::LinkedEditingRange => Feature::LinkedEditing(features::parse_linked_ranges(v)),
            FeatureKind::DocumentColor => Feature::Colors(features::parse_colors(v)),
            FeatureKind::ColorPresentation => Feature::ColorPresentations(features::parse_color_presentations(v)),
            FeatureKind::DocumentSymbol => {
                let (items, cut) = features::parse_symbols(v);
                Feature::Symbols { items, cut }
            }
            FeatureKind::WorkspaceSymbol => {
                let (items, cut) = features::parse_workspace_symbols(v, scope);
                Feature::WorkspaceSymbols { items, cut }
            }
            FeatureKind::SelectionRange => Feature::SelectionRanges(features::parse_selection_chain(v)),
            FeatureKind::FoldingRange => Feature::FoldingRanges(super::view_features::parse_folding_ranges(v)),
            FeatureKind::CodeLens => Feature::CodeLens(super::view_features::parse_code_lens(v)),
            FeatureKind::CodeLensResolve => Feature::CodeLensResolved(super::view_features::parse_code_lens_resolved(v)),
            FeatureKind::CallHierarchyPrepare | FeatureKind::TypeHierarchyPrepare | FeatureKind::TypeSupertypes | FeatureKind::TypeSubtypes => Feature::HierItems(super::view_features::parse_hier_items(v, scope)),
            FeatureKind::CallIncoming => Feature::Calls(super::view_features::parse_calls(v, "from", scope)),
            FeatureKind::InlayHint => Feature::InlayHints(super::view_features::parse_inlay_hints(v, scope)),
            FeatureKind::SemanticFull | FeatureKind::SemanticDelta | FeatureKind::SemanticRange => Feature::SemTokens(super::view_features::parse_sem_tokens(v)),
            FeatureKind::CallOutgoing => Feature::Calls(super::view_features::parse_calls(v, "to", scope)),
        }
    }

    /// Ergebnisse abholen.
    pub fn take_replies(&mut self) -> Vec<Reply> {
        std::mem::take(&mut self.replies)
    }

    /// Vor dem Beenden: nicht abgeholte Ergebnisse, offene Anfragen als gescheitert ([`STOPPED`]) – sonst warteten die
    /// Fragenden ewig.
    pub fn take_unanswered(&mut self) -> Vec<Reply> {
        let mut out = self.take_replies();
        for (_, (p, _)) in self.pending.drain() {
            if let Pending::Completion { ticket, .. } | Pending::CompletionResolve { ticket } | Pending::Feature { ticket, .. } = p {
                out.push(Reply::Failed { ticket, message: STOPPED.into() });
            }
        }
        out
    }

    /// Nur das Ergebnis mit diesem `ticket` abholen (die übrigen bleiben für [`Client::take_replies`]).
    pub fn take_reply(&mut self, ticket: u64) -> Option<Reply> {
        let i = self.replies.iter().position(|r| matches!(r, Reply::Feature { ticket: t, .. } | Reply::Failed { ticket: t, .. } | Reply::Completions { ticket: t, .. } if *t == ticket))?;
        Some(self.replies.remove(i))
    }

    /// Auf das Ergebnis mit diesem `ticket` warten (höchstens `timeout`; danach wird die Anfrage abgebrochen und es
    /// kommt `None`). Hält den aufrufenden Faden an – nur für kurze Fristen (Formatieren beim Speichern, #397).
    pub fn wait_reply(&mut self, ticket: u64, timeout: Duration) -> Option<Reply> {
        let until = Instant::now() + timeout;
        loop {
            self.poll();
            if let Some(r) = self.take_reply(ticket) {
                return Some(r);
            }
            if Instant::now() >= until {
                self.cancel_ticket(ticket);
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Je Bild: Nachrichten verarbeiten, Zeitgrenzen prüfen. Liefert, ob sich etwas getan hat.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        if let Some(erx) = &self.stderr {
            let lines: Vec<String> = erx.try_iter().filter_map(|e| if let Event::Stderr(l) = e { Some(l) } else { None }).collect();
            for l in lines {
                self.log.push(format!("stderr: {l}"));
                any = true;
            }
        }
        while let Ok(ev) = self.rx.try_recv() {
            any = true;
            match ev {
                Event::Message(m) => self.handle(m),
                Event::Closed(why) => {
                    self.log.push(format!("closed: {why}"));
                    self.exited(why);
                }
                Event::Stderr(l) => self.log.push(format!("stderr: {l}")),
            }
        }
        let now = Instant::now();
        let (short, long) = (self.limits.completion_timeout, self.limits.request_timeout);
        let late: Vec<i64> = self
            .pending
            .iter()
            .filter(|(_, (p, at))| match p {
                Pending::Completion { .. } | Pending::CompletionResolve { .. } => now.duration_since(*at) > short,
                Pending::Feature { kind, .. } => now.duration_since(*at) > if kind.interactive() { short } else { long },
                _ => false,
            })
            .map(|(id, _)| *id)
            .collect();
        for id in late {
            if let Some((Pending::Completion { ticket, .. } | Pending::CompletionResolve { ticket } | Pending::Feature { ticket, .. }, _)) = self.pending.remove(&id) {
                self.send(proto::notification("$/cancelRequest", json!({"id": id})));
                self.replies.push(Reply::Failed { ticket, message: "timeout".into() });
                any = true;
            }
        }
        if self.state == State::Starting && self.started.elapsed() > self.limits.init_timeout {
            self.log.push("initialize timeout");
            self.kill();
            self.exited("initialize timeout".into());
            any = true;
        }
        if let Some(p) = self.process.as_mut()
            && let Ok(Some(status)) = p.try_wait()
            && !matches!(self.state, State::Exited(_))
        {
            self.exited(format!("exit {}", status.code().map(|c| c.to_string()).unwrap_or_else(|| "?".into())));
            any = true;
        }
        any
    }

    fn exited(&mut self, why: String) {
        if !matches!(self.state, State::Exited(_)) {
            self.state = State::Exited(why);
            for (_, (p, _)) in self.pending.drain() {
                if let Pending::Completion { ticket, .. } | Pending::CompletionResolve { ticket } | Pending::Feature { ticket, .. } = p {
                    self.replies.push(Reply::Failed { ticket, message: "server ended".into() });
                }
            }
            self.diagnostics.clear();
            self.diag_gen += 1;
        }
    }

    fn handle(&mut self, m: Incoming) {
        match m {
            Incoming::Response { id, result } => {
                let Some((kind, _)) = self.pending.remove(&id) else { return };
                match (kind, result) {
                    (Pending::Initialize, Ok(v)) => {
                        self.caps = proto::parse_caps(&v);
                        self.state = State::Ready;
                        self.send(proto::notification("initialized", json!({})));
                        for q in std::mem::take(&mut self.queued) {
                            self.send(q);
                        }
                        let open: Vec<String> = self.docs.keys().cloned().collect();
                        for u in open {
                            self.pull(&u);
                        }
                        self.log.push("initialized");
                    }
                    (Pending::Initialize, Err((c, msg))) => {
                        self.log.push(format!("initialize failed ({c}): {msg}"));
                        self.exited(format!("initialize failed: {msg}"));
                    }
                    (Pending::Completion { ticket, max, typed }, Ok(v)) => {
                        let (items, incomplete) = proto::parse_completions(&v, max, &typed);
                        self.replies.push(Reply::Completions { ticket, items, incomplete });
                    }
                    (Pending::Completion { ticket, .. } | Pending::CompletionResolve { ticket }, Err((_, msg))) => self.replies.push(Reply::Failed { ticket, message: msg }),
                    (Pending::CompletionResolve { ticket }, Ok(item)) => self.replies.push(Reply::CompletionResolved { ticket, item }),
                    (Pending::Diagnostic { uri, version }, Ok(v)) => {
                        // Nur zum Stand, nach dem gefragt wurde; „unverändert“ lässt die alten stehen.
                        if self.docs.get(&uri) == Some(&version)
                            && let Some((items, cut)) = proto::parse_pull(&v, self.limits.max_diagnostics)
                        {
                            self.diagnostics.insert(uri, FileDiagnostics { version: Some(version), items, cut });
                            self.diag_gen += 1;
                        }
                    }
                    (Pending::Diagnostic { .. }, Err(_)) => {}
                    (Pending::Feature { ticket, kind, uri, version, asked }, Ok(v)) => {
                        let result = self.feature_result(kind, &v, &uri, version, asked.as_ref());
                        self.replies.push(Reply::Feature { ticket, kind, uri, version, result });
                    }
                    (Pending::Feature { ticket, .. }, Err((_, msg))) => self.replies.push(Reply::Failed { ticket, message: msg }),
                    (Pending::Shutdown, _) => {
                        self.send(proto::notification("exit", Value::Null));
                    }
                }
            }
            Incoming::Notification { method, params } => {
                if self.limits.trace {
                    self.log.push(format!("← {method} {params}"));
                }
                match method.as_str() {
                    "textDocument/publishDiagnostics" => {
                        if let Some((uri, version, items, cut)) = proto::parse_publish(&params, self.limits.max_diagnostics) {
                            // Nur für offene Dokumente; eine Meldung für einen älteren Stand fällt weg (sie passte nicht
                            // mehr zum Text).
                            // Adressen vergleichen wie Pfade: `file:///c%3A/x` (vscode-uri) = `file:///c:/x`.
                            let k = proto::uri_key(&uri);
                            let Some(ours) = self.docs.keys().find(|d| proto::uri_key(d) == k).cloned() else { return };
                            let cur = self.docs.get(&ours).copied();
                            if cur.is_some() && !version.is_some_and(|v| cur.is_some_and(|c| v < c)) {
                                self.diagnostics.insert(ours, FileDiagnostics { version, items, cut });
                                self.diag_gen += 1;
                            }
                        }
                    }
                    "window/logMessage" | "window/showMessage" => {
                        let msg = params.get("message").and_then(Value::as_str).unwrap_or("");
                        self.log.push(format!("{method}: {msg}"));
                    }
                    "$/progress" => {
                        let token = params.get("token").map(|t| t.to_string()).unwrap_or_default();
                        let v = params.get("value");
                        self.progress = progress_step(&mut self.progress_tokens, &token, v);
                    }
                    _ => {}
                }
            }
            Incoming::Request { method, .. } => {
                // Schon im Lesefaden beantwortet; hier nur fürs Protokoll.
                if proto::REFUSED_SERVER_REQUESTS.contains(&method.as_str()) {
                    self.log.push(format!("refused server request {method}"));
                } else if self.limits.trace {
                    self.log.push(format!("← request {method}"));
                }
                // Der Server hat neue Diagnosen (z. B. nach dem Laden des Projekts): alle offenen neu abholen.
                if method == "workspace/diagnostic/refresh" {
                    let open: Vec<String> = self.docs.keys().cloned().collect();
                    for u in open {
                        self.pull(&u);
                    }
                }
                // Review 3.13.0: nur zählen; neu gefragt wird je gezeigtem Dokument mit Abstand (`smart_view`).
                match method.as_str() {
                    "workspace/semanticTokens/refresh" => self.refreshes.sem += 1,
                    "workspace/inlayHint/refresh" => self.refreshes.inlay += 1,
                    "workspace/codeLens/refresh" => self.refreshes.lens += 1,
                    _ => {}
                }
            }
        }
    }

    /// Server ordentlich beenden (`shutdown`, `exit`), ohne den UI-Thread warten zu lassen: ein Hilfsfaden gibt ihm
    /// kurz Zeit und beendet ihn dann hart über das Job Object.
    pub fn stop(&mut self) {
        let _ = self.stop_handle();
    }

    /// Wie [`Client::stop`]; liefert den Faden, der den Prozess beendet (`None`, wenn er schon beendet war). Wer auf das Ende
    /// warten muss (Paket-Tausch, W1), wartet darauf – höchstens etwa 800 ms plus das harte Beenden.
    pub fn stop_handle(&mut self) -> Option<std::thread::JoinHandle<()>> {
        if matches!(self.state, State::Exited(_)) {
            return None;
        }
        self.request(Pending::Shutdown, "shutdown", Value::Null);
        self.send(proto::notification("exit", Value::Null));
        let (mut process, job) = (self.process.take(), self.job.take());
        let h = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_millis(800);
            while Instant::now() < until {
                if process.as_mut().is_none_or(|p| p.try_wait().ok().flatten().is_some()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if let Some(j) = &job {
                j.terminate_all();
            }
            if let Some(p) = process.as_mut() {
                let _ = p.kill();
                let _ = p.wait();
            }
        });
        self.exited("stopped".into());
        Some(h)
    }

    fn kill(&mut self) {
        if let Some(j) = &self.job {
            j.terminate_all();
        }
        if let Some(p) = self.process.as_mut() {
            let _ = p.kill();
            let _ = p.wait();
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Änderungen des Servers für das gefragte Dokument: nur zum Stand `version`, ohne Überlappung, in der Reihenfolge zum
/// Anwenden (Formatieren, Formatieren beim Tippen).
fn checked_edits(docs: &HashMap<String, i64>, uri: &str, version: i64, v: &Value) -> Result<Vec<TextEdit>, Refusal> {
    let current = docs.get(uri).copied();
    if current != Some(version) {
        return Err(Refusal::VersionMismatch { expected: Some(version), current });
    }
    let list = edit::parse_text_edits(v)?;
    let order = edit::check_edits(&list)?;
    Ok(order.into_iter().map(|i| list[i].clone()).collect())
}

fn span_json(s: Span) -> Value {
    json!({"start": s.start.json(), "end": s.end.json()})
}

/// `languageId` für LSP aus der Sprach-Id des Syntax-Modus.
pub fn language_id(lang: &str) -> &str {
    match lang {
        "shell" => "shellscript",
        "tsx" => "typescriptreact",
        "csharp" => "csharp",
        "latex" => "latex",
        "makefile" => "makefile",
        other => other,
    }
}

/// Wurzel des Projekts: der nächste Ordner über `file` mit einer Markierungsdatei der Sprache (`Cargo.toml`,
/// `package.json` …), sonst mit `.git`, sonst der Ordner der Datei. `stop` (z. B. das Benutzerverzeichnis) wird nie
/// überschritten.
pub fn project_root(file: &Path, lang: &str, exists: &dyn Fn(&Path) -> bool, stop: Option<&Path>) -> PathBuf {
    let markers: &[&str] = match lang {
        "rust" => &["Cargo.toml"],
        "python" => &["pyproject.toml", "setup.py", "setup.cfg", "requirements.txt"],
        "typescript" | "javascript" | "tsx" | "json" => &["package.json", "tsconfig.json", "jsconfig.json"],
        "go" => &["go.mod"],
        "c" | "cpp" => &["compile_commands.json", "CMakeLists.txt", ".clangd"],
        "csharp" => &["*.sln", "*.csproj"],
        "java" | "kotlin" => &["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle"],
        "php" => &["composer.json"],
        "ruby" => &["Gemfile"],
        "lua" => &[".luarc.json"],
        _ => &[],
    };
    let dir = file.parent().unwrap_or(file).to_path_buf();
    let mut best_git: Option<PathBuf> = None;
    let mut cur = Some(dir.as_path());
    // Rust-Arbeitsbereiche: der oberste Ordner mit Cargo.toml (Workspace) gewinnt.
    let mut found: Option<PathBuf> = None;
    while let Some(d) = cur {
        if markers.iter().any(|m| !m.starts_with('*') && exists(&d.join(m))) {
            found = Some(d.to_path_buf());
            if lang != "rust" {
                break;
            }
        }
        if best_git.is_none() && exists(&d.join(".git")) {
            best_git = Some(d.to_path_buf());
        }
        if stop.is_some_and(|s| s == d) {
            break;
        }
        cur = d.parent();
    }
    found.or(best_git).unwrap_or(dir)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Ersatz-Server im selben Prozess: liest, was der Client schreibt, und antwortet nach `script`.
    struct Fake {
        to_client: Option<std::io::PipeWriter>,
    }

    fn pair() -> (std::io::PipeReader, std::io::PipeWriter) {
        std::io::pipe().unwrap()
    }

    /// Startet den Ersatz-Server; `seen` sammelt die Methoden, die er bekam.
    fn fake(seen: Arc<Mutex<Vec<Value>>>, diag_version: i64) -> (Client, Fake) {
        fake_with(seen, diag_version, false)
    }

    /// Wie [`fake`]; `pull` = der Server meldet keine Diagnosen, sondern beantwortet `textDocument/diagnostic`.
    fn fake_with(seen: Arc<Mutex<Vec<Value>>>, diag_version: i64, pull: bool) -> (Client, Fake) {
        let (c_read, s_write) = pair();
        let (s_read, c_write) = pair();
        let mut s_out = s_write.try_clone().unwrap();
        std::thread::spawn(move || {
            let mut r = BufReader::new(s_read);
            while let Ok(m) = proto::read_message(&mut r, proto::DEFAULT_MAX_MESSAGE) {
                seen.lock().unwrap().push(m.clone());
                let method = m.get("method").and_then(Value::as_str).unwrap_or("").to_string();
                let id = m.get("id").cloned();
                match method.as_str() {
                    "initialize" => {
                        let caps = if pull { json!({"textDocumentSync": 1, "diagnosticProvider": {"interFileDependencies": false, "workspaceDiagnostics": false}}) } else { json!({"textDocumentSync": 1, "completionProvider": {"triggerCharacters": ["."], "resolveProvider": true}}) };
                        let _ = proto::write_message(&mut s_out, &proto::response(&id.unwrap(), json!({"capabilities": caps})));
                        // Der Server versucht, eine Datei zu ändern: muss abgelehnt werden.
                        let _ = proto::write_message(&mut s_out, &json!({"jsonrpc": "2.0", "id": "s1", "method": "workspace/applyEdit", "params": {"edit": {}}}));
                    }
                    "textDocument/diagnostic" => {
                        let d = json!({"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "severity": 2, "message": "pulled"});
                        let _ = proto::write_message(&mut s_out, &proto::response(&id.unwrap(), json!({"kind": "full", "items": [d]})));
                    }
                    "textDocument/didOpen" if pull => {
                        // Wie csharp-ls nach dem Laden des Projekts: um neues Abholen bitten.
                        let _ = proto::write_message(&mut s_out, &json!({"jsonrpc": "2.0", "id": "r1", "method": "workspace/diagnostic/refresh", "params": null}));
                    }
                    "textDocument/didOpen" => {
                        let uri = m["params"]["textDocument"]["uri"].clone();
                        let d = json!({"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 2}}, "severity": 1, "message": "bad"});
                        let _ = proto::write_message(&mut s_out, &proto::notification("textDocument/publishDiagnostics", json!({"uri": uri, "version": diag_version, "diagnostics": [d]})));
                    }
                    "textDocument/completion" => {
                        let _ = proto::write_message(&mut s_out, &proto::response(&id.unwrap(), json!([{"label": "len", "kind": 2, "data": {"n": 1}}, {"label": "last", "kind": 3}])));
                    }
                    // #432: Auflösen bringt Dokumentation und einen Auto-Import (der Eintrag kommt samt `data` zurück).
                    "completionItem/resolve" => {
                        let mut item = m["params"].clone();
                        item["documentation"] = json!({"kind": "markdown", "value": "**len** of it"});
                        item["additionalTextEdits"] = json!([{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "use x;
"}]);
                        let _ = proto::write_message(&mut s_out, &proto::response(&id.unwrap(), item));
                    }
                    "shutdown" => {
                        let _ = proto::write_message(&mut s_out, &proto::response(&id.unwrap(), Value::Null));
                    }
                    "exit" => break,
                    _ => {}
                }
            }
        });
        let c = Client::with_streams(Box::new(c_read), Box::new(c_write), Path::new(r"C:\proj"), ClientLimits::default(), Some(json!({"x": 1})));
        (c, Fake { to_client: Some(s_write) })
    }

    /// Ersatz-Server im selben Prozess für Tests der Oberfläche: `answer` bekommt jede Nachricht und liefert, was der Server
    /// darauf schickt (vollständige Nachrichten). Endet `answer` mit `None`, schließt der Server den Strom (Absturz).
    pub(crate) fn scripted(mut answer: impl FnMut(&Value) -> Option<Vec<Value>> + Send + 'static) -> Client {
        let (c_read, mut s_out) = pair();
        let (s_read, c_write) = pair();
        std::thread::spawn(move || {
            let mut r = BufReader::new(s_read);
            while let Ok(m) = proto::read_message(&mut r, proto::DEFAULT_MAX_MESSAGE) {
                let Some(list) = answer(&m) else { break };
                for x in list {
                    let _ = proto::write_message(&mut s_out, &x);
                }
            }
        });
        Client::with_streams(Box::new(c_read), Box::new(c_write), &std::env::temp_dir(), ClientLimits::default(), None)
    }

    fn wait(c: &mut Client, done: impl Fn(&Client) -> bool) {
        let t0 = Instant::now();
        while !done(c) {
            c.poll();
            assert!(t0.elapsed() < Duration::from_secs(5), "Zeitüberschreitung");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn initialize_open_diagnostics_completion_and_refused_edits() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (mut c, _f) = fake(seen.clone(), 1);
        // Vor `initialize` geöffnet: wartet und geht danach raus
        c.open("file:///c:/proj/a.rs", "rust", "fn main() {}");
        wait(&mut c, |c| c.state == State::Ready);
        assert!(c.caps.completion && c.caps.triggers == vec![".".to_string()]);
        wait(&mut c, |c| c.diagnostics.contains_key("file:///c:/proj/a.rs"));
        assert_eq!(c.diagnostics["file:///c:/proj/a.rs"].items[0].message, "bad");
        assert!(c.complete("file:///c:/proj/a.rs", Pos { line: 0, character: 3 }, Some('.'), 7, 100, ""));
        wait(&mut c, |c| !c.replies.is_empty());
        match &c.take_replies()[0] {
            Reply::Completions { ticket, items, incomplete } => assert_eq!((*ticket, items.len(), *incomplete), (7, 2, false)),
            r => panic!("{r:?}"),
        }
        // #430: gekürzt bleibt, was zum getippten Wort passt, und die Liste gilt als unvollständig.
        assert!(c.complete("file:///c:/proj/a.rs", Pos { line: 0, character: 2 }, None, 8, 1, "la"));
        wait(&mut c, |c| !c.replies.is_empty());
        match &c.take_replies()[0] {
            Reply::Completions { ticket, items, incomplete } => assert_eq!((*ticket, items[0].label.as_str(), items.len(), *incomplete), (8, "last", 1, true)),
            r => panic!("{r:?}"),
        }
        // #432: completionItem/resolve mit dem ursprünglichen Eintrag (samt `data`), Ergebnis wird übernommen.
        assert!(c.caps.completion_resolve);
        let raw = json!({"label": "len", "kind": 2, "data": {"n": 1}});
        let mut item = proto::Completion::parse(&raw).unwrap();
        assert!(item.needs_resolve() && item.documentation.is_none());
        assert!(c.resolve_completion(item.raw.as_deref().unwrap(), 9));
        wait(&mut c, |c| !c.replies.is_empty());
        match c.take_replies().remove(0) {
            Reply::CompletionResolved { ticket: 9, item: v } => item.merge_resolved(&v),
            r => panic!("{r:?}"),
        }
        assert!(item.resolved && !item.needs_resolve() && item.doc_markdown);
        assert_eq!(item.documentation.as_deref(), Some("**len** of it"));
        assert_eq!(item.additional.len(), 1);
        let sent = seen.lock().unwrap().iter().find(|m| m["method"] == "completionItem/resolve").cloned().unwrap();
        assert_eq!(sent["params"]["data"], json!({"n": 1}), "data unverändert zurück");
        // Die Antwort auf applyEdit war ein Fehler
        let t0 = Instant::now();
        loop {
            let s = seen.lock().unwrap();
            if let Some(a) = s.iter().find(|m| m.get("id") == Some(&json!("s1"))) {
                assert_eq!(a["error"]["code"], proto::REQUEST_FAILED);
                break;
            }
            drop(s);
            assert!(t0.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        let methods: Vec<String> = seen.lock().unwrap().iter().filter_map(|m| m.get("method").and_then(Value::as_str).map(str::to_string)).collect();
        assert_eq!(&methods[..3], &["initialize".to_string(), "initialized".to_string(), "textDocument/didOpen".to_string()]);
        assert_eq!(seen.lock().unwrap()[0]["params"]["initializationOptions"], json!({"x": 1}));
        // Ändern: neue Version; Schließen nimmt die Diagnosen weg
        assert_eq!(c.change("file:///c:/proj/a.rs", "fn main() { }"), Some(2));
        c.close("file:///c:/proj/a.rs");
        assert!(c.diagnostics.is_empty());
        c.stop();
        assert!(matches!(c.state, State::Exited(_)));
    }

    /// Server mit Pull-Diagnosen (wie tsgo): Paneldeck holt sie nach dem Öffnen und jeder Änderung ab.
    #[test]
    fn pull_diagnostics_are_requested_after_open_and_change() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (mut c, _f) = fake_with(seen.clone(), 1, true);
        c.open("file:///c:/proj/p.ts", "typescript", "x");
        wait(&mut c, |c| c.diagnostics.get("file:///c:/proj/p.ts").is_some_and(|d| d.items.first().is_some_and(|i| i.message == "pulled")));
        assert!(c.caps.pull_diagnostics);
        let count = |n: usize, c: &mut Client| {
            let t0 = Instant::now();
            loop {
                c.poll();
                if seen.lock().unwrap().iter().filter(|m| m["method"] == "textDocument/diagnostic").count() >= n {
                    break;
                }
                assert!(t0.elapsed() < Duration::from_secs(5), "{n}. Abholen");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        // Nach dem Öffnen und nach `workspace/diagnostic/refresh` des Servers
        count(2, &mut c);
        c.change("file:///c:/proj/p.ts", "xy");
        count(3, &mut c);
        wait(&mut c, |c| c.diagnostics.get("file:///c:/proj/p.ts").is_some_and(|d| d.version == Some(2)));
        c.stop();
    }

    #[test]
    fn stale_diagnostics_are_dropped_and_the_end_of_the_stream_ends_the_server() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (mut c, mut f) = fake(seen, 1);
        wait(&mut c, |c| c.state == State::Ready);
        // Schon vor der Meldung geändert: Version 2 > 1 der Meldung → verworfen
        c.open("file:///c:/proj/b.rs", "rust", "x");
        c.change("file:///c:/proj/b.rs", "xy");
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(300) {
            c.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!c.diagnostics.contains_key("file:///c:/proj/b.rs"), "alte Diagnose fällt weg");
        // Server weg: Zustand beendet
        f.to_client.take();
        drop(f);
        c.tx.send(proto::notification("exit", Value::Null)).ok();
        wait(&mut c, |c| matches!(c.state, State::Exited(_)));
    }

    /// Projektwurzel und Adress-Anfang des Ersatz-Servers für #397 (Pfade je System).
    fn proj() -> (PathBuf, String) {
        if cfg!(windows) { (PathBuf::from(r"C:\proj"), "file:///c:/proj".to_string()) } else { (PathBuf::from("/proj"), "file:///proj".to_string()) }
    }

    /// Ersatz-Server mit allen Anfragen aus #397. Er merkt sich die Versionen der Dokumente; `implementation`
    /// beantwortet er nie (Zeitgrenze).
    fn fake_features(seen: Arc<Mutex<Vec<Value>>>) -> Client {
        let (c_read, s_write) = pair();
        let (s_read, c_write) = pair();
        let mut s_out = s_write;
        let (_, base) = proj();
        let outside = if cfg!(windows) { "file:///c:/other/x.rs" } else { "file:///other/x.rs" };
        std::thread::spawn(move || {
            let mut r = BufReader::new(s_read);
            let mut versions: HashMap<String, i64> = HashMap::new();
            let rng = |l: u32, a: u32, b: u32| json!({"start": {"line": l, "character": a}, "end": {"line": l, "character": b}});
            while let Ok(m) = proto::read_message(&mut r, proto::DEFAULT_MAX_MESSAGE) {
                seen.lock().unwrap().push(m.clone());
                let method = m["method"].as_str().unwrap_or("").to_string();
                let id = m.get("id").cloned().unwrap_or(Value::Null);
                let p = &m["params"];
                let a = format!("{base}/a.rs");
                let reply = match method.as_str() {
                    "initialize" => json!({"capabilities": {"textDocumentSync": 1, "positionEncoding": "utf-16", "hoverProvider": true, "signatureHelpProvider": {"triggerCharacters": ["("]}, "definitionProvider": true, "implementationProvider": true, "referencesProvider": true, "renameProvider": {"prepareProvider": true}, "codeActionProvider": {"resolveProvider": true}, "documentFormattingProvider": true, "documentRangeFormattingProvider": true, "documentSymbolProvider": true}}),
                    "textDocument/didOpen" | "textDocument/didChange" => {
                        versions.insert(p["textDocument"]["uri"].as_str().unwrap_or("").to_string(), p["textDocument"]["version"].as_i64().unwrap_or(0));
                        continue;
                    }
                    "textDocument/hover" => json!({"contents": {"kind": "markdown", "value": "**hover**"}, "range": rng(0, 0, 2)}),
                    "textDocument/signatureHelp" => json!({"signatures": [{"label": "f(a: i32)", "parameters": [{"label": [2, 8]}]}]}),
                    "textDocument/definition" => json!([{"targetUri": format!("{base}/b.rs"), "targetRange": rng(3, 0, 9), "targetSelectionRange": rng(3, 3, 4)}]),
                    "textDocument/references" => json!([{"uri": a, "range": rng(0, 0, 1)}, {"uri": outside, "range": rng(1, 0, 1)}, {"uri": "file://server/share/x.rs", "range": rng(1, 0, 1)}]),
                    "exit" => break,
                    "textDocument/implementation" => continue,
                    "textDocument/documentSymbol" => json!([{"name": "main", "kind": 12, "range": rng(0, 0, 9), "selectionRange": rng(0, 3, 7), "children": [{"name": "x", "kind": 13, "range": rng(0, 1, 2), "selectionRange": rng(0, 1, 2)}]}]),
                    "textDocument/prepareRename" => json!({"range": rng(0, 3, 4), "placeholder": "a"}),
                    "textDocument/rename" => {
                        let v = versions.get(&a).copied();
                        if p["newName"] == "evil" {
                            json!({"documentChanges": [{"textDocument": {"uri": a, "version": v}, "edits": [{"range": rng(0, 3, 4), "newText": "evil"}]}, {"textDocument": {"uri": outside, "version": null}, "edits": [{"range": rng(0, 0, 1), "newText": "x"}]}, {"kind": "delete", "uri": format!("{base}/c.rs")}]})
                        } else {
                            json!({"documentChanges": [{"textDocument": {"uri": a, "version": v}, "edits": [{"range": rng(0, 3, 4), "newText": p["newName"].clone()}]}, {"textDocument": {"uri": format!("{base}/b.rs"), "version": null}, "edits": [{"range": rng(0, 0, 1), "newText": "z"}]}]})
                        }
                    }
                    "textDocument/codeAction" => {
                        let n = p["context"]["diagnostics"].as_array().map_or(0, Vec::len);
                        json!([{"title": format!("fix {n}"), "kind": "quickfix", "isPreferred": true, "edit": {"changes": {a.clone(): [{"range": rng(0, 0, 0), "newText": "// "}]}}}, {"title": "run", "command": "x.run"}, {"title": "lazy", "kind": "quickfix", "data": {"k": 1}}])
                    }
                    "codeAction/resolve" => {
                        let mut act = p.clone();
                        act["edit"] = json!({"changes": {a.clone(): [{"range": rng(0, 1, 1), "newText": "!"}]}});
                        act
                    }
                    "textDocument/formatting" | "textDocument/rangeFormatting" => json!([{"range": rng(0, 2, 2), "newText": " "}, {"range": rng(0, 0, 1), "newText": "F"}]),
                    "shutdown" => Value::Null,
                    _ => continue,
                };
                let _ = proto::write_message(&mut s_out, &proto::response(&id, reply));
            }
        });
        let (root, _) = proj();
        let mut c = Client::with_streams(Box::new(c_read), Box::new(c_write), &root, ClientLimits { request_timeout: Duration::from_millis(200), ..Default::default() }, None);
        c.scope = Some(EditScope::local(&root));
        c
    }

    fn feature_reply(c: &mut Client, ticket: u64) -> Result<Feature, String> {
        let t0 = Instant::now();
        loop {
            c.poll();
            let mut found = None;
            for r in c.take_replies() {
                match r {
                    Reply::Feature { ticket: t, result, .. } if t == ticket => found = Some(Ok(result)),
                    Reply::Failed { ticket: t, message } if t == ticket => found = Some(Err(message)),
                    _ => {}
                }
            }
            if let Some(f) = found {
                return f;
            }
            assert!(t0.elapsed() < Duration::from_secs(5), "Zeitüberschreitung {ticket}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Review 3.13.0: `workspace/…/refresh` wird beantwortet und je Art gezählt (neu gefragt wird in der Oberfläche).
    #[test]
    fn refresh_requests_of_the_server_are_answered_and_counted() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        let mut c = scripted(move |m| {
            seen2.lock().unwrap().push(m.clone());
            let ask = |id: &str, method: &str| json!({"jsonrpc": "2.0", "id": id, "method": method, "params": null});
            Some(match m["method"].as_str() {
                Some("initialize") => vec![proto::response(&m["id"], json!({"capabilities": {}})), ask("a", "workspace/semanticTokens/refresh"), ask("b", "workspace/semanticTokens/refresh"), ask("c", "workspace/codeLens/refresh"), ask("d", "workspace/inlayHint/refresh")],
                _ => vec![],
            })
        });
        wait(&mut c, |c| c.refreshes(FeatureKind::InlayHint) == 1);
        assert_eq!((c.refreshes(FeatureKind::SemanticFull), c.refreshes(FeatureKind::CodeLens), c.refreshes(FeatureKind::Hover)), (2, 1, 0));
        let t0 = Instant::now();
        while !["a", "b", "c", "d"].iter().all(|id| seen.lock().unwrap().iter().any(|m| m["id"] == **id && m.get("result").is_some())) {
            assert!(t0.elapsed() < Duration::from_secs(5), "jede Bitte bekommt eine Antwort");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// #434, #436, #437: die neuen Anfragen gegen einen Ersatz-Server – Parameter, Ergebnisse, nur wenn der Server es kann,
    /// Formatieren beim Tippen nur zum gefragten Stand.
    #[test]
    fn highlight_linked_on_type_and_color_requests_round_trip() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (c_read, s_write) = pair();
        let (s_read, c_write) = pair();
        let mut s_out = s_write;
        let (root, base) = proj();
        let a = format!("{base}/a.html");
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(s_read);
            let rng = |l: u32, a: u32, b: u32| json!({"start": {"line": l, "character": a}, "end": {"line": l, "character": b}});
            while let Ok(m) = proto::read_message(&mut r, proto::DEFAULT_MAX_MESSAGE) {
                seen2.lock().unwrap().push(m.clone());
                let id = m.get("id").cloned().unwrap_or(Value::Null);
                let reply = match m["method"].as_str().unwrap_or("") {
                    "initialize" => json!({"capabilities": {"textDocumentSync": 1, "documentHighlightProvider": true, "linkedEditingRangeProvider": true, "documentOnTypeFormattingProvider": {"firstTriggerCharacter": "}", "moreTriggerCharacter": [";"]}, "colorProvider": {}}}),
                    "textDocument/documentHighlight" => json!([{"range": rng(0, 1, 4), "kind": 3}, {"range": rng(1, 1, 4), "kind": 2}]),
                    "textDocument/linkedEditingRange" => json!({"ranges": [rng(0, 1, 4), rng(1, 2, 5)], "wordPattern": "[a-z]+"}),
                    "textDocument/onTypeFormatting" => json!([{"range": rng(0, 0, 0), "newText": "  "}]),
                    "textDocument/documentColor" => json!([{"range": rng(0, 7, 14), "color": {"red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 1.0}}]),
                    "textDocument/colorPresentation" => json!([{"label": "#00ff00", "textEdit": {"range": m["params"]["range"].clone(), "newText": "#00ff00"}}]),
                    "shutdown" => Value::Null,
                    "exit" => break,
                    _ => continue,
                };
                let _ = proto::write_message(&mut s_out, &proto::response(&id, reply));
            }
        });
        let mut c = Client::with_streams(Box::new(c_read), Box::new(c_write), &root, ClientLimits::default(), None);
        c.scope = Some(EditScope::local(&root));
        let t0 = Instant::now();
        while c.state != State::Ready {
            c.poll();
            assert!(t0.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(c.caps.document_highlight && c.caps.linked_editing && c.caps.on_type_formatting && c.caps.color);
        assert_eq!(c.caps.on_type_triggers, vec!["}".to_string(), ";".to_string()]);
        c.open(&a, "html", "<a>\n</a>\n");
        let p0 = Pos { line: 0, character: 1 };
        assert!(c.highlights(&a, p0, 1));
        match feature_reply(&mut c, 1) {
            Ok(Feature::Highlights(h)) => assert_eq!(h.iter().map(|x| x.kind).collect::<Vec<_>>(), vec![features::HighlightKind::Write, features::HighlightKind::Read]),
            other => panic!("{other:?}"),
        }
        assert!(c.linked_editing(&a, p0, 2));
        assert!(matches!(feature_reply(&mut c, 2), Ok(Feature::LinkedEditing(Some(l))) if l.ranges.len() == 2 && l.word_pattern.as_deref() == Some("[a-z]+")));
        assert!(c.on_type_formatting(&a, Pos { line: 0, character: 3 }, '}', &FormatOptions::default(), 3));
        assert!(matches!(feature_reply(&mut c, 3), Ok(Feature::OnTypeFormatting(Ok(e))) if e.len() == 1 && e[0].new_text == "  "));
        assert!(c.document_colors(&a, 4));
        let color = match feature_reply(&mut c, 4) {
            Ok(Feature::Colors(v)) => v[0].clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(color.color.bytes(), [255, 0, 0, 255]);
        assert!(c.color_presentations(&a, Rgba::from_bytes([0, 255, 0, 255]), color.range, 5));
        assert!(matches!(feature_reply(&mut c, 5), Ok(Feature::ColorPresentations(p)) if p[0].label == "#00ff00" && p[0].edit.as_ref().is_some_and(|e| e.range == color.range)));
        {
            let seen = seen.lock().unwrap();
            let on_type = seen.iter().find(|m| m["method"] == "textDocument/onTypeFormatting").unwrap();
            assert_eq!((on_type["params"]["ch"].clone(), on_type["params"]["position"]["character"].clone(), on_type["params"]["options"]["tabSize"].clone()), (json!("}"), json!(3), json!(4)));
            let pres = seen.iter().find(|m| m["method"] == "textDocument/colorPresentation").unwrap();
            assert_eq!((pres["params"]["color"]["green"].clone(), pres["params"]["range"]["start"]["character"].clone()), (json!(1.0), json!(7)));
        }
        // Eine Änderung nach dem Fragen: das Ergebnis des Formatierens beim Tippen wird abgelehnt.
        assert!(c.on_type_formatting(&a, Pos { line: 0, character: 3 }, ';', &FormatOptions::default(), 6));
        c.change(&a, "<a>;\n</a>\n");
        assert!(matches!(feature_reply(&mut c, 6), Ok(Feature::OnTypeFormatting(Err(Refusal::VersionMismatch { .. })))));
        // Ohne Fähigkeit des Servers wird nicht gefragt
        c.caps.linked_editing = false;
        assert!(!c.linked_editing(&a, p0, 7));
    }

    /// #397: alle neuen Anfragen gegen den Ersatz-Server – Ergebnisse, Abbrechen, Zeitgrenze, geprüfte Bearbeitungen.
    #[test]
    fn feature_requests_cancel_time_out_and_return_checked_edits() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut c = fake_features(seen.clone());
        let (_, base) = proj();
        let a = format!("{base}/a.rs");
        let p0 = Pos { line: 0, character: 3 };
        assert!(!c.hover(&a, p0, 1), "vor `initialize`: nichts");
        c.open(&a, "rust", "fn a() {}\n");
        wait(&mut c, |c| c.state == State::Ready);
        assert!(!c.hover(&format!("{base}/zu.rs"), p0, 1), "nur offene Dokumente");
        // Hover: der zweite bricht den ersten ab, nur seine Antwort kommt
        assert!(c.hover(&a, p0, 1) && c.hover(&a, p0, 2));
        assert!(matches!(feature_reply(&mut c, 2), Ok(Feature::Hover(Some(h))) if h.contents.len() == 1));
        assert!(c.take_replies().is_empty());
        assert!(seen.lock().unwrap().iter().any(|m| m["method"] == "$/cancelRequest"), "abgebrochen");
        assert!(c.signature_help(&a, p0, Some('('), false, 3));
        assert!(matches!(feature_reply(&mut c, 3), Ok(Feature::SignatureHelp(Some(s))) if s.signatures[0].parameters[0].range == Some(2..8)));
        assert!(c.goto(FeatureKind::Definition, &a, p0, 4));
        match feature_reply(&mut c, 4) {
            Ok(Feature::Locations(l)) => assert!(l.len() == 1 && l[0].inside_root && l[0].selection.start.character == 3),
            r => panic!("{r:?}"),
        }
        assert!(!c.goto(FeatureKind::Hover, &a, p0, 5), "nur Ziele");
        assert!(c.references(&a, p0, true, 5));
        match feature_reply(&mut c, 5) {
            Ok(Feature::Locations(l)) => assert_eq!(l.iter().map(|x| (x.path.is_some(), x.inside_root)).collect::<Vec<_>>(), vec![(true, true), (true, false), (false, false)]),
            r => panic!("{r:?}"),
        }
        // Zeitgrenze (der Server antwortet nie)
        assert!(c.goto(FeatureKind::Implementation, &a, p0, 6));
        assert_eq!(feature_reply(&mut c, 6), Err("timeout".to_string()));
        assert!(c.document_symbols(&a, 7));
        assert!(matches!(feature_reply(&mut c, 7), Ok(Feature::Symbols { items, cut: false }) if items[0].children.len() == 1));
        assert!(c.prepare_rename(&a, p0, 8));
        assert!(matches!(feature_reply(&mut c, 8), Ok(Feature::PrepareRename(features::PrepareRename::Range { .. }))));
        // Umbenennen: offene Datei mit Version, geschlossene Datei – anwendbar, bis getippt wird
        assert!(!c.rename(&a, p0, "", 9) && !c.rename(&a, p0, "a\nb", 9));
        assert!(c.rename(&a, p0, "alpha", 9));
        let plan = match feature_reply(&mut c, 9) {
            Ok(Feature::Rename(Ok(p))) => p,
            r => panic!("{r:?}"),
        };
        assert!(plan.applicable(), "{plan:?}");
        assert_eq!(plan.files.iter().filter(|f| f.target == edit::Target::Closed).count(), 1);
        assert_eq!(c.check_plan(&plan), Ok(()));
        let fa = plan.files.iter().find(|f| matches!(f.target, edit::Target::Open { .. })).unwrap();
        assert_eq!(edit::apply("fn a() {}\n", &fa.edits, c.caps.encoding).as_deref(), Ok("fn alpha() {}\n"));
        c.change(&a, "fn a() { }\n");
        assert!(matches!(c.check_plan(&plan), Err(Refusal::VersionMismatch { .. })), "inzwischen getippt");
        // Böse Bearbeitung: außerhalb der Wurzel und eine Datei-Operation – aufgeführt, nicht anwendbar
        assert!(c.rename(&a, p0, "evil", 10));
        match feature_reply(&mut c, 10) {
            Ok(Feature::Rename(Ok(p))) => {
                assert!(!p.applicable());
                assert_eq!(p.refused.iter().map(|r| r.reason.code()).collect::<Vec<_>>(), vec!["resource_operation", "outside_root"]);
            }
            r => panic!("{r:?}"),
        }
        // Code-Aktionen mit den Diagnosen im Kontext; Befehle nie anwendbar; Nachladen über resolve
        let d = proto::Diagnostic::parse(&json!({"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "message": "m", "code": 7})).unwrap();
        let span = Span { start: Pos { line: 0, character: 0 }, end: Pos { line: 0, character: 1 } };
        assert!(c.code_actions(&a, span, &[d], &[], false, 11));
        let acts = match feature_reply(&mut c, 11) {
            Ok(Feature::CodeActions(a)) => a,
            r => panic!("{r:?}"),
        };
        assert_eq!(acts[0].title, "fix 1", "Diagnosen im Kontext");
        assert!(acts[0].applicable() && !acts[1].applicable() && acts[2].resolvable);
        assert!(!c.resolve_code_action(&a, &acts[0], 12), "nichts nachzuladen");
        assert!(c.resolve_code_action(&a, &acts[2], 12));
        assert!(matches!(feature_reply(&mut c, 12), Ok(Feature::CodeActionResolved(Some(x))) if x.applicable()));
        let sent = seen.lock().unwrap().iter().find(|m| m["method"] == "codeAction/resolve").cloned().unwrap();
        assert_eq!(sent["params"]["data"], json!({"k": 1}), "die Aktion, wie der Server sie schickte");
        // Formatieren: sortiert und geprüft; nach einer Änderung während der Anfrage abgelehnt
        assert!(c.format(&a, &FormatOptions::default(), 13));
        match feature_reply(&mut c, 13) {
            Ok(Feature::Formatting(Ok(e))) => assert_eq!(e[0].new_text, "F", "Reihenfolge zum Anwenden"),
            r => panic!("{r:?}"),
        }
        assert!(c.format_range(&a, span, &FormatOptions::default(), 14));
        c.change(&a, "fn a() {  }\n");
        assert!(matches!(feature_reply(&mut c, 14), Ok(Feature::Formatting(Err(Refusal::VersionMismatch { .. })))));
        let fmt = seen.lock().unwrap().iter().find(|m| m["method"] == "textDocument/formatting").cloned().unwrap();
        assert_eq!(fmt["params"]["options"], json!({"tabSize": 4, "insertSpaces": true}));
        // Abbrechen über das Ticket; offene Anfragen enden mit dem Server
        assert!(c.hover(&a, p0, 15));
        c.cancel_ticket(15);
        assert!(c.document_symbols(&a, 16));
        c.stop();
        assert_eq!(c.take_replies().into_iter().filter(|r| matches!(r, Reply::Failed { ticket: 16, .. })).count(), 1, "Server beendet");
        assert!(!c.hover(&a, p0, 17), "beendet: nichts mehr");
    }

    /// Temp-Ordner in der aufgelösten Form (macOS: `/var/…` ist ein Link auf `/private/var/…`): Die Smart-Modus-Tests
    /// vertrauen einem Ordner und vergleichen später mit der aufgelösten Projektwurzel; mit dem Link-Pfad passte beides nie.
    pub(crate) fn temp_root() -> PathBuf {
        let t = std::env::temp_dir();
        // Windows: `canonicalize` liefert `\?\…`, das die Ordnerprüfung ablehnt – dort ist der Pfad ohnehin eindeutig.
        if cfg!(unix) { std::fs::canonicalize(&t).unwrap_or(t) } else { t }
    }

    /// Ersatz-Server als eigener Prozess (`examples/fake_lsp.rs`, von `cargo test` gebaut); fehlt er, wird übersprungen.
    pub(crate) fn fake_server_exe() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let name = if cfg!(windows) { "fake_lsp.exe" } else { "fake_lsp" };
        // Nicht nur `<Zielordner>/deps/../examples`: neuere Cargo-Versionen legen das Testprogramm anders ab (z. B.
        // `build/<Paket>/<Hash>/out/`), darum alle Ordner über dem Programm absuchen.
        let found = exe.ancestors().skip(1).take(6).map(|d| d.join("examples").join(name)).find(|p| p.is_file());
        // In der CI (Umgebungsvariable `CI`) darf der Ersatz-Server nicht still fehlen: sonst bestehen die Tests, ohne zu laufen.
        assert!(found.is_some() || std::env::var_os("CI").is_none(), "fake_lsp nicht gefunden (gesucht über {})", exe.display());
        found
    }

    #[test]
    fn a_real_server_process_starts_reports_and_stops() {
        let Some(exe) = fake_server_exe() else {
            eprintln!("fake_lsp fehlt – übersprungen");
            return;
        };
        let dir = std::env::temp_dir();
        let mut c = Client::spawn(&exe, &[], None, &dir, &dir, ClientLimits::default(), None).expect("startet");
        assert!(c.pid.is_some());
        #[cfg(windows)]
        assert!(c.memory().is_some_and(|m| m > 0), "Arbeitsspeicher");
        c.open("file:///c:/t/a.rs", "rust", "abc");
        wait(&mut c, |c| c.diagnostics.contains_key("file:///c:/t/a.rs"));
        assert_eq!(c.diagnostics["file:///c:/t/a.rs"].items[0].message, "fake error");
        assert!(c.complete("file:///c:/t/a.rs", Pos { line: 0, character: 1 }, None, 3, 50, ""));
        wait(&mut c, |c| !c.replies.is_empty());
        assert!(matches!(&c.take_replies()[0], Reply::Completions { items, .. } if items[0].snippet));
        wait(&mut c, |c| c.log.lines().any(|l| l.contains("refused server request workspace/applyEdit")));
        c.stop();
        assert!(matches!(c.state, State::Exited(_)));
    }

    /// #432: Mehrere Fortschritte zugleich (rust-analyzer): das Ende des einen blendet den anderen nicht aus.
    #[test]
    fn progress_tokens_end_independently() {
        let mut t = Vec::new();
        let begin = |title: &str| json!({"kind": "begin", "title": title});
        assert_eq!(progress_step(&mut t, "1", Some(&begin("Indexing"))).as_deref(), Some("Indexing"));
        assert_eq!(progress_step(&mut t, "2", Some(&begin("Fetching"))).as_deref(), Some("Fetching"));
        assert_eq!(progress_step(&mut t, "1", Some(&json!({"kind": "report", "message": "3/10"}))).as_deref(), Some("Indexing – 3/10"));
        assert_eq!(progress_step(&mut t, "2", Some(&json!({"kind": "end"}))).as_deref(), Some("Indexing – 3/10"), "Indexing läuft weiter");
        assert_eq!(progress_step(&mut t, "9", Some(&json!({"kind": "report", "message": "x"}))).as_deref(), Some("Indexing – 3/10"), "unbekannter Token");
        assert_eq!(progress_step(&mut t, "1", Some(&json!({"kind": "end"}))), None);
    }

    /// Server hinter einer `.cmd`-Hülle in einem Pfad mit Leerzeichen startet wirklich (Review: cmd-Zeile über
    /// `raw_arg`, nicht über die maskierende Übergabe).
    #[cfg(windows)]
    #[test]
    fn a_cmd_wrapper_in_a_path_with_spaces_starts() {
        let Some(exe) = fake_server_exe() else {
            eprintln!("fake_lsp fehlt – übersprungen");
            return;
        };
        let dir = std::env::temp_dir().join(format!("pd lsp cmd {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("fake lsp.cmd");
        std::fs::write(&shim, format!("@\"{}\" %*\r\n", exe.display())).unwrap();
        let f = |p: &Path| std::fs::metadata(p).ok().map(|m| m.len());
        let sys32 = std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("System32")).unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32"));
        let env = super::super::servers::Env { path: vec![], exts: vec![], project: None, system32: sys32, rustup_size: None, is_file: &f };
        let l = super::super::servers::launch_for(&shim, ".cmd", vec!["--stdio".into()], &env, 10);
        assert!(l.invalid.is_none());
        let mut c = Client::spawn(&l.program, &l.args, l.raw_tail.as_deref(), &dir, &dir, ClientLimits::default(), None).expect("startet");
        c.open("file:///c:/t/b.rs", "rust", "x");
        wait(&mut c, |c| c.diagnostics.contains_key("file:///c:/t/b.rs"));
        c.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Vor `initialize`: nur der neueste Text je Dokument wartet; antwortet der Server nicht, endet er nach der Frist.
    #[test]
    fn the_queue_before_initialize_keeps_only_the_latest_text_and_initialize_times_out() {
        let (c_read, s_write) = pair();
        let (_s_read, c_write) = pair();
        let limits = ClientLimits { init_timeout: Duration::from_millis(100), ..Default::default() };
        let mut c = Client::with_streams(Box::new(c_read), Box::new(c_write), Path::new(r"C:\p"), limits, None);
        c.open("file:///c:/p/a.rs", "rust", "v1");
        for i in 0..500 {
            c.change("file:///c:/p/a.rs", &format!("v{i}"));
        }
        assert_eq!(c.queued.len(), 1, "nie eine wachsende Schlange");
        assert_eq!(c.queued[0]["params"]["textDocument"]["text"], "v499");
        wait(&mut c, |c| matches!(c.state, State::Exited(_)));
        assert!(matches!(&c.state, State::Exited(w) if w.contains("initialize")));
        drop(s_write);
    }

    #[test]
    fn long_stderr_lines_are_capped() {
        let data = format!("{}\nshort\n", "x".repeat(100_000));
        let mut r = BufReader::new(data.as_bytes());
        let mut buf = Vec::new();
        assert_eq!(read_capped_line(&mut r, 10, &mut buf).unwrap(), 100_001);
        assert_eq!(buf.len(), 10);
        read_capped_line(&mut r, 10, &mut buf).unwrap();
        assert_eq!(buf, b"short\n");
        assert_eq!(read_capped_line(&mut r, 10, &mut buf).unwrap(), 0);
    }

    #[test]
    fn project_roots_use_markers_then_git_and_never_pass_the_stop_folder() {
        let files = ["C:/w/ws/Cargo.toml", "C:/w/ws/crates/a/Cargo.toml", "C:/w/.git", "C:/w/js/package.json"];
        let exists = |p: &Path| files.contains(&p.to_string_lossy().replace('\\', "/").as_str());
        assert_eq!(project_root(Path::new("C:/w/ws/crates/a/src/lib.rs"), "rust", &exists, None), PathBuf::from("C:/w/ws"), "Workspace");
        assert_eq!(project_root(Path::new("C:/w/js/src/x.ts"), "typescript", &exists, None), PathBuf::from("C:/w/js"));
        assert_eq!(project_root(Path::new("C:/w/docs/a.md"), "markdown", &exists, None), PathBuf::from("C:/w"), ".git");
        assert_eq!(project_root(Path::new("C:/w/docs/a.md"), "markdown", &exists, Some(Path::new("C:/w/docs"))), PathBuf::from("C:/w/docs"));
        let mut log = Log::default();
        for i in 0..3000 {
            log.push(format!("{i} {}", "x".repeat(500)));
        }
        assert!(log.bytes <= LOG_BYTES && log.lines().next().is_some_and(|l| !l.starts_with("0 ")));
        assert_eq!(language_id("shell"), "shellscript");
    }
}
