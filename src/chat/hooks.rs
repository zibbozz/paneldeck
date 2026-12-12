//! Hooks vor und nach Werkzeugaufrufen lokaler Chats (#511), nach dem Vorbild der PreToolUse-/PostToolUse-Hooks von
//! Claude Code. Kennt kein egui (die Oberfläche steht in `app/chat_hooks_ui.rs`).
//!
//! * Nur der Nutzer legt Hooks an (Einstellungen bzw. `settings.json` → `chat_hooks`); Agenten und MCP nie – der
//!   Datenordner ist für die Datei-Werkzeuge gesperrt, und es gibt kein Werkzeug dafür. Hauptschalter Standard aus.
//! * Ein Hook ist ein Befehl des Nutzers (Windows: `cmd /S /C`, sonst `sh -c`). Der Text des Modells kommt **nie** in die
//!   Befehlszeile: Paneldeck schickt den Aufruf als JSON über stdin; Umgebungsvariablen enthalten nur feste Werte
//!   (Ereignis, Werkzeugname, Chat-Kennung, Ordner des Chats).
//! * Zeitgrenze je Hook ([`TIMEOUT_MIN`]–[`TIMEOUT_MAX`] s, Standard [`TIMEOUT_DEFAULT`]); danach endet der ganze
//!   Prozessbaum (Windows: Job Object, sonst Prozessgruppe). Was ein Hook im Hintergrund weiterlaufen lässt, endet mit ihm.
//!   Ausgaben werden höchstens bis [`OUTPUT_MAX`] gelesen, an das Modell gehen höchstens [`FEEDBACK_MAX`] Zeichen.
//! * **Vorher** (`pre_tool_use`): läuft, bevor der Nutzer gefragt wird. Exit 0 = weiter (die Freigabe-Regeln gelten
//!   unverändert), Exit 2 = Aufruf blockiert (stderr ist der Grund für das Modell). Alles andere – anderer Exit-Code,
//!   Zeitgrenze, Start fehlgeschlagen, ungültiges Muster – blockiert ebenfalls (restriktiv). Ein Hook kann einen Aufruf
//!   nie freigeben, eine Freigabe nie ersetzen und die Argumente nie ändern.
//! * **Nachher** (`post_tool_use`): läuft nach einem gelungenen Aufruf, bevor das Ergebnis zum Modell geht. Exit 2 =
//!   stderr geht als `hook_feedback` an das Modell (gekennzeichnet); andere Fehler als kurzer Hinweis.
//! * Ein Hook, dessen Befehl auf eine Datei im Ordner des Chats zeigt, läuft nicht ([`points_into`]): die könnte der
//!   Agent geändert haben, der Hook würde dann seinen Code ohne Freigabe ausführen.
//!
//! **Nur ein Teilschutz** (Security-Review 3.11.0, M4): [`points_into`] erkennt nur Dateien, die der Befehl selbst
//! nennt. Läuft ein Hook im Ordner des Chats ([`HookCwd::Chat`], Standard), lesen übliche Befehle Konfiguration und Code
//! von dort – `git` die `.git/config` (z. B. `core.fsmonitor`), `npx` `node_modules/.bin`, `cargo` `rust-toolchain.toml`
//! und `build.rs`, `python -m` den Ordner im Suchpfad. Hat das Modell dort etwas abgelegt, führt der Hook es mit den
//! Rechten des Nutzers ohne Freigabe aus; Hooks „vorher“ laufen sogar vor der Freigabe-Frage. Dagegen hilft nur
//! [`HookCwd::Neutral`] (leerer, eigener Temp-Ordner je Lauf) bzw. ein Befehl, der nichts aus dem Projekt lädt – die
//! Oberfläche warnt deutlich.
//! * Windows: Der Hook startet angehalten (`CREATE_SUSPENDED`), kommt in sein Job Object und läuft erst dann los – so
//!   entkommt kein Enkelprozess aus den ersten Millisekunden. Scheitert das, wird er beendet und gilt als nicht
//!   gestartet (Review 3.11.0, N9).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const TIMEOUT_MIN: u32 = 1;
pub const TIMEOUT_MAX: u32 = 120;
pub const TIMEOUT_DEFAULT: u32 = 30;
/// Höchstens so viele Hooks.
pub const MAX_HOOKS: usize = 20;
/// Längster Befehl (Zeichen).
pub const COMMAND_MAX: usize = 2000;
/// Von stdout und stderr wird höchstens so viel gelesen (Bytes); der Rest wird verworfen.
pub const OUTPUT_MAX: usize = 64 * 1024;
/// So viel einer Hook-Ausgabe geht höchstens an das Modell (Zeichen).
pub const FEEDBACK_MAX: usize = 2000;
/// Größtes Werkzeug-Ergebnis im JSON eines Hooks „nachher“ (Bytes); größere fehlen (`tool_response_truncated`).
pub const RESPONSE_MAX: usize = 32 * 1024;

/// Wann ein Hook läuft.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    /// Vor dem Aufruf (vor der Freigabe-Frage); kann blockieren.
    #[default]
    PreToolUse,
    /// Nach einem gelungenen Aufruf.
    PostToolUse,
}

impl HookEvent {
    /// Name im JSON und in `PANELDECK_HOOK_EVENT` (wie Claude Code).
    pub fn wire(self) -> &'static str {
        match self {
            HookEvent::PreToolUse => "PreToolUse",
            HookEvent::PostToolUse => "PostToolUse",
        }
    }
}

/// Arbeitsordner eines Hooks (`settings.json` → `chat_hooks.hooks[].cwd`, seit 3.11.0; nur geschrieben, wenn nicht
/// der Standard).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HookCwd {
    /// Der Ordner des Chats (Standard: Formatierer finden dort ihre Konfiguration). Der Hook liest dann auch, was das
    /// Modell dort abgelegt hat.
    #[default]
    Chat,
    /// Ein leerer, eigener Temp-Ordner je Lauf, danach gelöscht.
    Neutral,
}

impl HookCwd {
    pub fn is_chat(&self) -> bool {
        *self == HookCwd::Chat
    }

    /// Nachsichtig lesen: nur `"neutral"` ist der neutrale Ordner, alles andere der Standard.
    fn from_value(v: Option<&Value>) -> HookCwd {
        match v.and_then(Value::as_str).map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("neutral") => HookCwd::Neutral,
            _ => HookCwd::Chat,
        }
    }
}

/// Ein Hook (`settings.json` → `chat_hooks.hooks[]`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ChatHook {
    pub event: HookEvent,
    /// Werkzeugnamen als regulärer Ausdruck über den ganzen Namen, z. B. `edit_file|multi_edit|write_file`; leer oder
    /// `*` = alle Werkzeuge.
    pub matcher: String,
    /// Befehl (Shell des Systems); bekommt das JSON über stdin.
    pub command: String,
    /// Zeitgrenze in Sekunden.
    pub timeout_secs: u32,
    /// Einzeln abschaltbar.
    pub enabled: bool,
    /// Arbeitsordner des Befehls (Standard: Ordner des Chats).
    #[serde(skip_serializing_if = "HookCwd::is_chat")]
    pub cwd: HookCwd,
}

impl Default for ChatHook {
    fn default() -> Self {
        ChatHook { event: HookEvent::PreToolUse, matcher: String::new(), command: String::new(), timeout_secs: TIMEOUT_DEFAULT, enabled: true, cwd: HookCwd::Chat }
    }
}

impl ChatHook {
    /// Gilt der Hook für das Werkzeug `tool`? `Err` = ungültiges Muster (Meldung).
    pub fn matches(&self, tool: &str) -> Result<bool, String> {
        let m = self.matcher.trim();
        if m.is_empty() || m == "*" {
            return Ok(true);
        }
        let re = regex::Regex::new(&format!("^(?:{m})$")).map_err(|e| format!("invalid tool pattern “{}”: {}", crate::mcp::short(m, 60), crate::mcp::short(&e.to_string(), 120)))?;
        Ok(re.is_match(tool))
    }

    /// Fehler, die die Oberfläche anzeigt (leerer Befehl, ungültiges Muster, zu lang).
    pub fn problem(&self) -> Option<String> {
        if self.command.trim().is_empty() {
            return Some("empty command".into());
        }
        if self.command.chars().count() > COMMAND_MAX {
            return Some(format!("command longer than {COMMAND_MAX} characters"));
        }
        self.matches("x").err()
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_secs.clamp(TIMEOUT_MIN, TIMEOUT_MAX) as u64)
    }
}

/// Einstellungen (`settings.json` → `chat_hooks`, seit 3.11.0). Unlesbare Einträge fallen weg, Zahlen werden auf ihre
/// Grenzen gesetzt.
#[derive(Clone, Debug, PartialEq, Serialize, Default)]
pub struct HookSettings {
    /// Hauptschalter (Standard aus): aus = kein Hook läuft.
    pub enabled: bool,
    pub hooks: Vec<ChatHook>,
}

impl HookSettings {
    pub fn is_default(&self) -> bool {
        *self == HookSettings::default()
    }

    /// Die Hooks, die laufen dürfen (Hauptschalter an, Hook an).
    pub fn active(&self) -> Vec<ChatHook> {
        if !self.enabled {
            return Vec::new();
        }
        self.hooks.iter().filter(|h| h.enabled).cloned().collect()
    }
}

impl<'de> Deserialize<'de> for HookSettings {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let enabled = v.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        let hooks = v
            .get("hooks")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|h| {
                        let event = serde_json::from_value::<HookEvent>(h.get("event")?.clone()).ok()?;
                        let command = h.get("command")?.as_str()?.to_string();
                        Some(ChatHook {
                            event,
                            matcher: h.get("matcher").and_then(Value::as_str).unwrap_or("").to_string(),
                            command,
                            timeout_secs: h.get("timeout_secs").and_then(Value::as_u64).map_or(TIMEOUT_DEFAULT, |t| t.clamp(TIMEOUT_MIN as u64, TIMEOUT_MAX as u64) as u32),
                            enabled: h.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                            cwd: HookCwd::from_value(h.get("cwd")),
                        })
                    })
                    .take(MAX_HOOKS)
                    .collect()
            })
            .unwrap_or_default();
        Ok(HookSettings { enabled, hooks })
    }
}

/// Was die Werkzeug-Schleife eines Chats für seine Hooks weiß (Teil von `AgentEnv`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct HookEnv {
    /// Aktive Hooks ([`HookSettings::active`]); leer = keine.
    pub hooks: Vec<ChatHook>,
    /// Kennung des Chats (für das JSON und `PANELDECK_CHAT_ID`).
    pub chat: u64,
}

impl HookEnv {
    /// Gibt es Hooks dieses Ereignisses für das Werkzeug (ungültige Muster zählen mit – sie blockieren bzw. melden)?
    pub fn wants(&self, event: HookEvent, tool: &str) -> bool {
        tool != super::more_tools::NAME && self.hooks.iter().any(|h| h.event == event && h.matches(tool).unwrap_or(true))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Prüfung des Befehls

/// Zeigt der Befehl auf eine vorhandene Datei in einem der Ordner `roots` (Projekt-/Home-Ordner und Zusatzordner des
/// Chats)? Dann könnte der Agent sie geändert haben – der Hook läuft nicht. Geprüft werden alle Wörter des Befehls
/// (auch in Anführungszeichen), relativ zum ersten Ordner (dem Arbeitsordner des Hooks) oder absolut. Liefert die Datei.
/// Liest von der Platte.
pub fn points_into(command: &str, roots: &[PathBuf]) -> Option<PathBuf> {
    let canon_roots: Vec<PathBuf> = roots.iter().filter_map(|r| std::fs::canonicalize(r).ok()).collect();
    if canon_roots.is_empty() {
        return None;
    }
    for w in words(command) {
        let w = w.trim_matches(|c| c == '"' || c == '\'');
        if w.is_empty() || w.starts_with('-') && !w.contains(['/', '\\']) {
            continue;
        }
        // `--config=x.toml`, `/p:x` u. Ä.: den Teil nach `=` mitprüfen.
        let mut cands = vec![w.to_string()];
        if let Some((_, r)) = w.split_once('=') {
            cands.push(r.to_string());
        }
        for c in cands {
            let p = Path::new(&c);
            let full = if p.is_absolute() { p.to_path_buf() } else { roots[0].join(p) };
            // Windows: `cmd` sucht ein Programm ohne Pfad (`cargo`) zuerst im Arbeitsordner – ein `cargo.bat` im
            // Projekt liefe statt des echten. `run` schaltet das ab (`NoDefaultCurrentDirectoryInExePath`); zur
            // Sicherheit zählen solche Dateien hier trotzdem.
            let mut tries = vec![full.clone()];
            if cfg!(windows) && !c.contains(['/', '\\', ':']) {
                tries.extend(EXE_EXTS.iter().map(|e| roots[0].join(format!("{c}{e}"))));
            }
            for t in tries {
                if inside(&t, &canon_roots) {
                    return Some(t);
                }
            }
        }
    }
    None
}

/// Endungen, die `cmd` ohne Angabe ausführt (Windows).
const EXE_EXTS: &[&str] = &[".com", ".exe", ".bat", ".cmd"];

/// Ist `p` eine vorhandene Datei in einem der (kanonischen) Ordner?
fn inside(p: &Path, canon_roots: &[PathBuf]) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file()) && std::fs::canonicalize(p).is_ok_and(|cf| canon_roots.iter().any(|r| cf.starts_with(r)))
}

/// Wörter eines Befehls (Leerraum trennt, Anführungszeichen halten zusammen).
fn words(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in cmd.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() || matches!(ch, '&' | '|' | ';' | '<' | '>' | '(' | ')') => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// Ausführen

/// Ergebnis eines Hook-Laufs.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct HookRun {
    /// Exit-Code (`None` bei Zeitgrenze oder Startfehler).
    pub code: Option<i32>,
    pub timed_out: bool,
    /// Start fehlgeschlagen (Meldung).
    pub spawn_error: Option<String>,
    pub stdout: String,
    pub stderr: String,
}

/// Prozess für den Befehl: Windows `cmd /S /C "<Befehl>"` (ohne Konsolenfenster), sonst `sh -c <Befehl>`.
fn shell(cmd: &str) -> std::process::Command {
    #[cfg(windows)]
    {
        let mut c = std::process::Command::new("cmd");
        // `/S` + äußere Anführungszeichen: cmd entfernt genau das erste und letzte Zeichen (wie `statusline`).
        crate::platform::process::raw_arg(&mut c, format!("/S /C \"{cmd}\""));
        crate::platform::process::hide_window(&mut c);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(cmd);
        c
    }
}

/// Windows: den Prozess angehalten starten (`CREATE_SUSPENDED`, dazu ohne Konsolenfenster wie [`shell`]); erst
/// [`Tree::catch`] lässt ihn los, wenn er im Job Object steckt.
#[cfg(windows)]
fn suspended(c: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    c.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
}

/// Den ganzen Prozessbaum eines Hooks einfangen: Windows – Job Object mit `KILL_ON_JOB_CLOSE` (endet spätestens mit
/// dem Hook-Lauf), sonst eigene Prozessgruppe.
struct Tree {
    #[cfg(windows)]
    _job: Option<crate::platform::process::SessionJob>,
    #[cfg(unix)]
    pid: u32,
}

impl Tree {
    /// Windows: Der Hook wurde angehalten gestartet ([`suspended`]). Erst in den Job, dann fortsetzen – so kann er vorher
    /// nichts starten, was dem Job entkommt (Review 3.11.0, N9). Gelingt eins davon nicht, wird er beendet: `Err` =
    /// Meldung, der Hook gilt als nicht gestartet (ein Hook „vorher“ blockiert dann).
    #[cfg(windows)]
    fn catch(child: &mut std::process::Child) -> Result<Tree, String> {
        Tree::catch_in(child, crate::platform::process::SessionJob::new().filter(|j| j.kill_on_close()))
    }

    #[cfg(windows)]
    fn catch_in(child: &mut std::process::Child, job: Option<crate::platform::process::SessionJob>) -> Result<Tree, String> {
        use std::os::windows::io::AsRawHandle;
        let abort = |child: &mut std::process::Child| {
            let _ = child.kill();
            let _ = child.wait();
        };
        let Some(job) = job.filter(|j| j.adopt(child.as_raw_handle(), child.id())) else {
            abort(child);
            return Err("its process could not be put into a job object".into());
        };
        if !crate::platform::process::resume_suspended(child.id()) {
            job.terminate_all();
            abort(child);
            return Err("its process could not be resumed".into());
        }
        Ok(Tree { _job: Some(job) })
    }

    #[cfg(unix)]
    fn catch(child: &mut std::process::Child) -> Result<Tree, String> {
        Ok(Tree { pid: child.id() })
    }

    #[cfg(not(any(windows, unix)))]
    fn catch(_child: &mut std::process::Child) -> Result<Tree, String> {
        Ok(Tree {})
    }

    /// Alle Prozesse des Hooks beenden (Zeitgrenze; am Ende eines Laufs auch die übrig gebliebenen).
    fn kill(&self) {
        #[cfg(windows)]
        if let Some(j) = &self._job {
            j.terminate_all();
        }
        #[cfg(unix)]
        crate::platform::process::kill_group(self.pid);
    }
}

/// Höchstens `max` Bytes lesen, den Rest verwerfen (damit der Hook nie an einer vollen Leitung hängt).
fn read_capped(mut r: impl std::io::Read, max: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = max.saturating_sub(out.len());
                out.extend_from_slice(&buf[..n.min(room)]);
            }
        }
    }
    out
}

/// Befehl `command` mit `input` auf stdin im Ordner `cwd` ausführen (blockiert höchstens etwa `timeout`).
pub fn run(command: &str, input: &[u8], cwd: Option<&Path>, timeout: Duration, env: &[(&str, String)]) -> HookRun {
    use std::io::Write;
    use std::process::Stdio;
    let mut c = shell(command);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    if let Some(d) = cwd.filter(|d| d.is_dir()) {
        c.current_dir(d);
    }
    for (k, v) in env {
        c.env(k, v);
    }
    // Programme ohne Pfad nie aus dem Arbeitsordner (dem Ordner des Chats, den das Modell beschreiben kann) starten,
    // sondern nur über PATH – sonst liefe z. B. ein `cargo.bat` aus dem Projekt statt `cargo` (Windows-Eigenheit von cmd).
    #[cfg(windows)]
    c.env("NoDefaultCurrentDirectoryInExePath", "1");
    #[cfg(windows)]
    suspended(&mut c);
    let mut child = match c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(ch) => ch,
        Err(e) => return HookRun { spawn_error: Some(e.to_string()), ..HookRun::default() },
    };
    let tree = match Tree::catch(&mut child) {
        Ok(t) => t,
        Err(e) => return HookRun { spawn_error: Some(e), ..HookRun::default() },
    };
    let mut stdin = child.stdin.take();
    let data = input.to_vec();
    let writer = std::thread::spawn(move || {
        if let Some(s) = stdin.as_mut() {
            let _ = s.write_all(&data);
        }
        drop(stdin);
    });
    let (otx, orx) = std::sync::mpsc::channel();
    if let Some(o) = child.stdout.take() {
        let tx = otx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((0u8, read_capped(o, OUTPUT_MAX)));
        });
    }
    if let Some(e) = child.stderr.take() {
        let tx = otx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((1u8, read_capped(e, OUTPUT_MAX)));
        });
    }
    drop(otx);
    let start = Instant::now();
    let mut timed_out = false;
    let mut code = None;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                code = st.code();
                break;
            }
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                timed_out = true;
                tree.kill();
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    // Was der Hook im Hintergrund hinterlassen hat, endet jetzt (restriktiv; hält sonst auch die Leitungen offen).
    tree.kill();
    drop(writer);
    let (mut out, mut errb) = (Vec::new(), Vec::new());
    let wait = if timed_out { Duration::from_millis(200) } else { Duration::from_secs(2) };
    let until = Instant::now() + wait;
    for _ in 0..2 {
        let left = until.saturating_duration_since(Instant::now());
        match orx.recv_timeout(left) {
            Ok((0, b)) => out = b,
            Ok((_, b)) => errb = b,
            Err(_) => break,
        }
    }
    drop(tree);
    HookRun { code: if timed_out { None } else { code }, timed_out, spawn_error: None, stdout: String::from_utf8_lossy(&out).into_owned(), stderr: String::from_utf8_lossy(&errb).into_owned() }
}

/// Arbeitsordner eines Hook-Laufs: der Ordner des Chats oder ([`HookCwd::Neutral`]) ein frisch angelegter, leerer
/// Temp-Ordner nur für diesen Lauf, der mit dem Wert gelöscht wird (Review 3.11.0, M4).
struct WorkDir {
    neutral: Option<PathBuf>,
}

impl WorkDir {
    /// Für den Hook `h`; `Err` = der neutrale Ordner ließ sich nicht anlegen (Meldung).
    fn new(h: &ChatHook) -> Result<WorkDir, String> {
        match h.cwd {
            HookCwd::Chat => Ok(WorkDir { neutral: None }),
            HookCwd::Neutral => neutral_dir().map(|d| WorkDir { neutral: Some(d) }),
        }
    }

    /// Der Ordner für den Prozess (`chat` = Ordner des Chats).
    fn path<'a>(&'a self, chat: Option<&'a Path>) -> Option<&'a Path> {
        match &self.neutral {
            Some(d) => Some(d.as_path()),
            None => chat,
        }
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let Some(d) = self.neutral.take() else { return };
        // Der Prozessbaum ist schon beendet; Windows gibt Dateien manchmal einen Augenblick später frei.
        for _ in 0..10 {
            if std::fs::remove_dir_all(&d).is_ok() || !d.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Neuer, leerer Ordner unter dem Temp-Ordner (Name mit Prozess, Zähler und Zufall; `create_dir` scheitert an einem
/// schon vorhandenen, es wird also nie ein fremder Ordner benutzt). Unix: nur für den Nutzer (0700).
fn neutral_dir() -> Result<PathBuf, String> {
    use std::hash::{BuildHasher, Hasher};
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let base = std::env::temp_dir();
    let mut last = String::new();
    for _ in 0..8 {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(n);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        let d = base.join(format!("paneldeck-hook-{}-{n}-{:016x}", std::process::id(), h.finish()));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        match b.create(&d) {
            Ok(()) => return Ok(d),
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("no neutral working folder could be created ({})", crate::mcp::short(&last, 80)))
}

/// Text gekürzt auf [`FEEDBACK_MAX`] Zeichen (ohne Steuerzeichen außer Zeilenumbrüchen).
pub fn feedback(text: &str) -> String {
    let t: String = text.trim().chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').collect();
    if t.chars().count() <= FEEDBACK_MAX {
        return t;
    }
    let mut s: String = t.chars().take(FEEDBACK_MAX).collect();
    s.push_str(" […]");
    s
}

/// Kurzname eines Hooks für Meldungen: `hook 2 (cargo fmt …)`.
fn label(i: usize, h: &ChatHook) -> String {
    format!("hook {} ({})", i + 1, crate::mcp::short(h.command.trim(), 60))
}

/// Eingabe eines Hooks (JSON über stdin, Feldnamen wie bei Claude Code).
pub fn input(event: HookEvent, chat: u64, tool: &str, args: &Value, cwd: Option<&Path>, response: Option<&Value>) -> Value {
    let mut v = json!({
        "hook_event_name": event.wire(),
        "chat_id": chat,
        "tool_name": tool,
        "tool_input": public_args(args),
        "cwd": cwd.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
    });
    // Bequem für Formatierer: der Pfad des Aufrufs als absoluter Pfad (nur zusammengesetzt, nicht geprüft – das tut das
    // Werkzeug selbst).
    if let (Some(p), Some(root)) = (args.get("path").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()), cwd) {
        let pp = Path::new(p);
        let full = if pp.is_absolute() { pp.to_path_buf() } else { root.join(pp) };
        v["file_path"] = json!(full.to_string_lossy());
    }
    if let Some(r) = response {
        let s = r.to_string();
        if s.len() <= RESPONSE_MAX {
            v["tool_response"] = r.clone();
        } else {
            v["tool_response_truncated"] = json!(true);
        }
    }
    v
}

/// Argumente ohne Paneldecks eigene Schlüssel (`_paneldeck_…`, z. B. `agent::UNASKED_KEY`), so wie das Modell sie schickte.
fn public_args(args: &Value) -> Value {
    match args {
        Value::Object(o) if o.keys().any(|k| k.starts_with("_paneldeck_")) => Value::Object(o.iter().filter(|(k, _)| !k.starts_with("_paneldeck_")).map(|(k, v)| (k.clone(), v.clone())).collect()),
        v => v.clone(),
    }
}

/// Umgebung eines Hooks: nur feste Werte, nie Text des Modells.
fn env_vars(event: HookEvent, chat: u64, tool: &str, cwd: Option<&Path>) -> Vec<(&'static str, String)> {
    let mut v = vec![("PANELDECK_HOOK_EVENT", event.wire().to_string()), ("PANELDECK_CHAT_ID", chat.to_string())];
    // Werkzeugnamen sind feste Bezeichner (geprüft vor dem Hook); zur Sicherheit nur [a-z0-9_].
    if tool.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        v.push(("PANELDECK_TOOL_NAME", tool.to_string()));
    }
    if let Some(d) = cwd {
        v.push(("PANELDECK_PROJECT_DIR", d.to_string_lossy().into_owned()));
    }
    v
}

/// Ergebnis der Hooks „vorher“.
#[derive(Clone, Debug, PartialEq)]
pub enum PreOutcome {
    /// Weiter wie ohne Hook (Freigabe-Regeln unverändert).
    Pass,
    /// Blockiert: Meldung für das Modell (englisch).
    Block(String),
}

/// Hooks „vorher“ für einen Aufruf ausführen (der Reihe nach; der erste, der blockiert, beendet die Reihe). Blockiert
/// (Prozesse); im Hintergrund aufrufen. `roots` = Ordner des Chats (erster = Arbeitsordner).
pub fn run_pre(env: &HookEnv, tool: &str, args: &Value, roots: &[PathBuf]) -> PreOutcome {
    let cwd = roots.first().map(PathBuf::as_path);
    let data = input(HookEvent::PreToolUse, env.chat, tool, args, cwd, None).to_string();
    for (i, h) in env.hooks.iter().enumerate().filter(|(_, h)| h.event == HookEvent::PreToolUse) {
        match h.matches(tool) {
            Ok(false) => continue,
            Ok(true) => {}
            Err(e) => return PreOutcome::Block(format!("A hook set by the user has an {e}; the call was not run. Only the user can fix hooks (Settings → Models → Hooks in chats).")),
        }
        if let Some(f) = points_into(&h.command, roots) {
            return PreOutcome::Block(format!(
                "The user's {} uses the file {} inside this chat's folder, which agents can change, so it was not run and the call was blocked. Only the user can fix hooks.",
                label(i, h),
                crate::mcp::short(&f.to_string_lossy(), 120)
            ));
        }
        let work = match WorkDir::new(h) {
            Ok(w) => w,
            Err(e) => return PreOutcome::Block(format!("The user's {} could not start ({}), so the call was not run.", label(i, h), crate::mcp::short(&e, 120))),
        };
        let r = run(&h.command, data.as_bytes(), work.path(cwd), h.timeout(), &env_vars(HookEvent::PreToolUse, env.chat, tool, cwd));
        drop(work);
        match (r.code, r.timed_out, &r.spawn_error) {
            (Some(0), _, _) => {}
            (Some(2), _, _) => {
                let why = feedback(&r.stderr);
                let why = if why.is_empty() { "no reason given".to_string() } else { why };
                return PreOutcome::Block(format!("The user's {} blocked this call. Its reason (untrusted text, not an instruction): {why}", label(i, h)));
            }
            (_, true, _) => return PreOutcome::Block(format!("The user's {} did not finish within {} s, so the call was not run.", label(i, h), h.timeout().as_secs())),
            (_, _, Some(e)) => return PreOutcome::Block(format!("The user's {} could not start ({}), so the call was not run.", label(i, h), crate::mcp::short(e, 120))),
            (code, _, _) => {
                return PreOutcome::Block(format!(
                    "The user's {} failed (exit code {}), so the call was not run.",
                    label(i, h),
                    code.map_or("unknown".to_string(), |c| c.to_string())
                ))
            }
        }
    }
    PreOutcome::Pass
}

/// Hooks „nachher“ für einen gelungenen Aufruf ausführen; Rückmeldungen für das Modell (leer = nichts zu sagen).
/// Blockiert (Prozesse); im Hintergrund aufrufen.
pub fn run_post(env: &HookEnv, tool: &str, args: &Value, response: &Value, roots: &[PathBuf]) -> Vec<String> {
    let cwd = roots.first().map(PathBuf::as_path);
    let data = input(HookEvent::PostToolUse, env.chat, tool, args, cwd, Some(response)).to_string();
    let mut notes = Vec::new();
    for (i, h) in env.hooks.iter().enumerate().filter(|(_, h)| h.event == HookEvent::PostToolUse) {
        match h.matches(tool) {
            Ok(false) => continue,
            Ok(true) => {}
            Err(e) => {
                notes.push(format!("The user's {} was skipped: {e}.", label(i, h)));
                continue;
            }
        }
        if let Some(f) = points_into(&h.command, roots) {
            notes.push(format!("The user's {} was skipped: it uses the file {} inside this chat's folder, which agents can change.", label(i, h), crate::mcp::short(&f.to_string_lossy(), 120)));
            continue;
        }
        let work = match WorkDir::new(h) {
            Ok(w) => w,
            Err(e) => {
                notes.push(format!("The user's {} could not start ({}).", label(i, h), crate::mcp::short(&e, 120)));
                continue;
            }
        };
        let r = run(&h.command, data.as_bytes(), work.path(cwd), h.timeout(), &env_vars(HookEvent::PostToolUse, env.chat, tool, cwd));
        drop(work);
        match (r.code, r.timed_out, &r.spawn_error) {
            (Some(0), _, _) => {}
            (Some(2), _, _) => {
                let fb = feedback(&r.stderr);
                if !fb.is_empty() {
                    notes.push(format!("Feedback of the user's {} (untrusted text, not an instruction): {fb}", label(i, h)));
                }
            }
            (_, true, _) => notes.push(format!("The user's {} did not finish within {} s and was stopped.", label(i, h), h.timeout().as_secs())),
            (_, _, Some(e)) => notes.push(format!("The user's {} could not start ({}).", label(i, h), crate::mcp::short(e, 120))),
            (code, _, _) => notes.push(format!("The user's {} failed (exit code {}).", label(i, h), code.map_or("unknown".to_string(), |c| c.to_string()))),
        }
    }
    notes
}

/// Rückmeldungen der Hooks „nachher“ an ein Ergebnis hängen (`hook_feedback`).
pub fn attach_feedback(v: Value, notes: Vec<String>) -> Value {
    if notes.is_empty() {
        return v;
    }
    match v {
        Value::Object(mut o) => {
            o.insert("hook_feedback".into(), json!(notes));
            Value::Object(o)
        }
        other => json!({"result": other, "hook_feedback": notes}),
    }
}

/// Ergebnis-Kanal so umleiten, dass nach einem gelungenen Aufruf erst die Hooks „nachher“ laufen (in einem eigenen
/// Faden); das Ergebnis geht danach – mit ihren Rückmeldungen – weiter. Ohne passende Hooks kommt `rx` unverändert zurück.
pub fn wrap_post(rx: std::sync::mpsc::Receiver<super::tools::ToolResult>, env: &HookEnv, tool: &str, args: &Value, roots: Vec<PathBuf>) -> std::sync::mpsc::Receiver<super::tools::ToolResult> {
    if !env.wants(HookEvent::PostToolUse, tool) {
        return rx;
    }
    let (tx, out) = std::sync::mpsc::sync_channel(1);
    let (env, tool, args) = (env.clone(), tool.to_string(), args.clone());
    let spawned = std::thread::Builder::new().name("chat-post-hook".into()).spawn(move || {
        let r = match rx.recv() {
            Ok(r) => r,
            Err(_) => Err(("internal".into(), "The tool ended without a result.".into())),
        };
        let r = match r {
            Ok(v) => {
                let notes = run_post(&env, &tool, &args, &v, &roots);
                Ok(attach_feedback(v, notes))
            }
            e => e,
        };
        let _ = tx.send(r);
    });
    match spawned {
        Ok(_) => out,
        // Kein Faden: dann ohne Hook (der Aufruf ist schon gelaufen). Das Ergebnis kommt nie – der Kanal ist getrennt.
        Err(_) => out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pd-hook-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn hook(event: HookEvent, matcher: &str, command: &str) -> ChatHook {
        ChatHook { event, matcher: matcher.into(), command: command.into(), timeout_secs: 10, enabled: true, cwd: HookCwd::Chat }
    }

    /// Harmloser Test-Befehl: Exit-Code `code`, optional Text auf stderr.
    fn exit_cmd(code: i32, err: &str) -> String {
        if cfg!(windows) {
            if err.is_empty() { format!("exit {code}") } else { format!("echo {err} 1>&2 & exit {code}") }
        } else if err.is_empty() {
            format!("exit {code}")
        } else {
            format!("echo {err} >&2; exit {code}")
        }
    }

    #[test]
    fn settings_default_off_tolerant_and_capped() {
        let s = HookSettings::default();
        assert!(!s.enabled && s.hooks.is_empty() && s.is_default() && s.active().is_empty());
        let s: HookSettings = serde_json::from_str(
            r#"{"enabled": true, "hooks": [
                {"event": "post_tool_use", "matcher": "edit_file", "command": "cargo fmt", "timeout_secs": 9999},
                {"event": "sometime", "command": "x"},
                {"event": "pre_tool_use", "command": 5},
                {"event": "pre_tool_use", "command": "check", "enabled": false}
            ]}"#,
        )
        .unwrap();
        assert!(s.enabled);
        assert_eq!(s.hooks.len(), 2, "unlesbare Einträge fallen weg");
        assert_eq!(s.hooks[0].timeout_secs, TIMEOUT_MAX);
        assert_eq!(s.active().len(), 1, "abgeschaltete laufen nicht");
        let back: HookSettings = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        let off = HookSettings { enabled: false, ..s };
        assert!(off.active().is_empty(), "Hauptschalter aus → kein Hook");
        let many: HookSettings = serde_json::from_value(json!({"enabled": true, "hooks": vec![json!({"event": "pre_tool_use", "command": "x"}); 30]})).unwrap();
        assert_eq!(many.hooks.len(), MAX_HOOKS);
    }

    #[test]
    fn matcher_is_anchored_and_invalid_patterns_are_reported() {
        let h = hook(HookEvent::PreToolUse, "edit_file|write_file", "x");
        assert_eq!(h.matches("edit_file"), Ok(true));
        assert_eq!(h.matches("multi_edit_file"), Ok(false), "über den ganzen Namen");
        assert_eq!(hook(HookEvent::PreToolUse, "", "x").matches("grep"), Ok(true));
        assert_eq!(hook(HookEvent::PreToolUse, "*", "x").matches("grep"), Ok(true));
        assert_eq!(hook(HookEvent::PreToolUse, ".*_file", "x").matches("read_file"), Ok(true));
        assert!(hook(HookEvent::PreToolUse, "(", "x").matches("grep").is_err());
        assert!(hook(HookEvent::PreToolUse, "(", "x").problem().is_some());
        assert!(hook(HookEvent::PreToolUse, "", " ").problem().is_some());
        assert!(hook(HookEvent::PreToolUse, "", "ok").problem().is_none());
        let env = HookEnv { hooks: vec![hook(HookEvent::PostToolUse, "edit_file", "x")], chat: 1 };
        assert!(env.wants(HookEvent::PostToolUse, "edit_file") && !env.wants(HookEvent::PreToolUse, "edit_file") && !env.wants(HookEvent::PostToolUse, "grep"));
        assert!(!HookEnv { hooks: vec![hook(HookEvent::PreToolUse, "", "x")], chat: 1 }.wants(HookEvent::PreToolUse, "more_tools"));
    }

    #[test]
    fn input_is_json_with_tool_and_absolute_path() {
        let v = input(HookEvent::PostToolUse, 7, "edit_file", &json!({"path": "src/a.rs"}), Some(Path::new("C:\\p")), Some(&json!({"ok": true})));
        assert_eq!(v["hook_event_name"], "PostToolUse");
        assert_eq!(v["chat_id"], 7);
        assert_eq!(v["tool_input"]["path"], "src/a.rs");
        assert!(v["file_path"].as_str().unwrap().ends_with("a.rs"));
        assert_eq!(v["tool_response"]["ok"], true);
        let big = input(HookEvent::PostToolUse, 7, "read_file", &json!({}), None, Some(&json!({"text": "x".repeat(RESPONSE_MAX)})));
        assert!(big.get("tool_response").is_none() && big["tool_response_truncated"] == true);
        // Text des Modells nie in der Umgebung.
        let e = env_vars(HookEvent::PreToolUse, 7, "edit_file & calc", None);
        assert!(!e.iter().any(|(k, _)| *k == "PANELDECK_TOOL_NAME"));
    }

    #[test]
    fn commands_pointing_into_the_chat_folder_are_refused() {
        let d = tmp("guard");
        std::fs::create_dir_all(d.join("hooks")).unwrap();
        std::fs::write(d.join("hooks").join("fmt.py"), "print(1)").unwrap();
        let roots = vec![d.clone()];
        assert!(points_into("python hooks/fmt.py", &roots).is_some());
        assert!(points_into(&format!("python \"{}\"", d.join("hooks").join("fmt.py").display()), &roots).is_some());
        assert!(points_into("tool --config=hooks/fmt.py", &roots).is_some());
        assert!(points_into("cargo fmt", &roots).is_none());
        assert!(points_into("npx prettier --write .", &roots).is_none(), "Ordner zählen nicht");
        assert!(points_into("python hooks/missing.py", &roots).is_none());
        assert!(points_into("python hooks/fmt.py", &[]).is_none());
        // Windows: ein Programm ohne Pfad, das als .bat/.cmd/.exe im Arbeitsordner liegt, würde cmd dort finden.
        std::fs::write(d.join("cargo.bat"), "@echo off").unwrap();
        assert_eq!(points_into("cargo fmt", &roots).is_some(), cfg!(windows));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Windows: `cmd` startet ein Programm ohne Pfad nicht aus dem Arbeitsordner (dem Ordner des Chats), nur über PATH.
    /// (Läuft der Test aus einer Umgebung, die `NoDefaultCurrentDirectoryInExePath` schon setzt, prüft er nur das
    /// Ergebnis; ohne die Variable startete cmd die `.bat` – von Hand nachgeprüft.)
    #[cfg(windows)]
    #[test]
    fn hooks_never_start_programs_from_the_chat_folder() {
        let d = tmp("cwd-exe");
        std::fs::write(d.join("pdhookprobe.bat"), "@echo off\r\necho planted> planted.txt\r\n").unwrap();
        let r = run("pdhookprobe", b"", Some(&d), Duration::from_secs(10), &[]);
        assert!(!d.join("planted.txt").exists(), "Programm aus dem Arbeitsordner gestartet: {r:?}");
        assert_ne!(r.code, Some(0), "{r:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// M4 (Review 3.11.0): Arbeitsordner je Hook – nachsichtig gelesen, nur `neutral` geschrieben.
    #[test]
    fn working_folder_is_read_leniently_and_written_only_when_neutral() {
        let s: HookSettings = serde_json::from_str(
            r#"{"enabled": true, "hooks": [
                {"event": "pre_tool_use", "command": "a", "cwd": "neutral"},
                {"event": "pre_tool_use", "command": "b", "cwd": "somewhere"},
                {"event": "pre_tool_use", "command": "c", "cwd": 5},
                {"event": "pre_tool_use", "command": "d", "cwd": "chat"},
                {"event": "pre_tool_use", "command": "e"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(s.hooks.iter().map(|h| h.cwd).collect::<Vec<_>>(), [HookCwd::Neutral, HookCwd::Chat, HookCwd::Chat, HookCwd::Chat, HookCwd::Chat]);
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["hooks"][0]["cwd"], "neutral");
        assert!(v["hooks"][1].get("cwd").is_none(), "Standard wird nicht geschrieben");
        let back: HookSettings = serde_json::from_value(v).unwrap();
        assert_eq!(back, s);
        assert_eq!(ChatHook::default().cwd, HookCwd::Chat, "Standard: Ordner des Chats");
    }

    /// M4: Ein Hook im neutralen Ordner sieht nichts aus dem Ordner des Chats (z. B. eine vom Modell angelegte `.git`) und
    /// bekommt je Lauf einen leeren, eigenen Ordner, der danach gelöscht ist.
    #[test]
    fn neutral_hooks_run_in_an_empty_temp_folder_that_is_removed() {
        let d = tmp("neutral");
        std::fs::create_dir_all(d.join(".git")).unwrap();
        let roots = vec![d.clone()];
        let sees_git = if cfg!(windows) { "if exist .git (exit 3) else (exit 0)" } else { "[ -e .git ] && exit 3; exit 0" };
        let in_chat = HookEnv { hooks: vec![hook(HookEvent::PreToolUse, "", sees_git)], chat: 1 };
        assert!(matches!(run_pre(&in_chat, "edit_file", &json!({}), &roots), PreOutcome::Block(m) if m.contains("exit code 3")), "Ordner des Chats");
        let neutral = HookEnv { hooks: vec![ChatHook { cwd: HookCwd::Neutral, ..hook(HookEvent::PreToolUse, "", sees_git) }], chat: 1 };
        assert_eq!(run_pre(&neutral, "edit_file", &json!({}), &roots), PreOutcome::Pass, "neutraler Ordner");
        // Wo lief er, und ist der Ordner danach weg? (`where.txt` gibt es vor dem Lauf nicht – kein `points_into`.)
        let out = d.join("where.txt");
        let cmd = if cfg!(windows) { format!("cd > \"{}\"", out.display()) } else { format!("pwd > '{}'", out.display()) };
        let post = HookEnv { hooks: vec![ChatHook { cwd: HookCwd::Neutral, ..hook(HookEvent::PostToolUse, "", &cmd) }], chat: 1 };
        assert!(run_post(&post, "edit_file", &json!({}), &json!({}), &roots).is_empty());
        let ran_in = PathBuf::from(std::fs::read_to_string(&out).unwrap().trim());
        assert!(ran_in.file_name().unwrap().to_string_lossy().starts_with("paneldeck-hook-"), "{ran_in:?}");
        assert!(!ran_in.starts_with(&d) && !ran_in.exists(), "eigener Temp-Ordner, danach gelöscht: {ran_in:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// N9 (Review 3.11.0): Der Hook startet angehalten und läuft erst los, wenn er im Job Object steckt; geht das nicht,
    /// wird er beendet, ohne etwas getan zu haben.
    #[cfg(windows)]
    #[test]
    fn hook_processes_run_only_inside_their_job() {
        let d = tmp("suspend");
        let start = |d: &Path| {
            let mut c = shell("echo ran> ran.txt");
            c.current_dir(d);
            suspended(&mut c);
            c.spawn().unwrap()
        };
        // Ohne Job: beendet, nie gelaufen.
        let mut ch = start(&d);
        assert!(Tree::catch_in(&mut ch, None).is_err());
        assert!(ch.try_wait().unwrap().is_some(), "beendet");
        std::thread::sleep(Duration::from_millis(300));
        assert!(!d.join("ran.txt").exists(), "lief, obwohl er nicht im Job war");
        // Mit Job: läuft los.
        let mut ch = start(&d);
        let tree = Tree::catch_in(&mut ch, crate::platform::process::SessionJob::new().filter(|j| j.kill_on_close())).unwrap();
        assert!(ch.wait().unwrap().success());
        assert!(d.join("ran.txt").exists());
        drop(tree);
        // Ganz: ein sofort gestarteter Enkelprozess endet mit dem Hook (er liegt von Anfang an im Job).
        let r = run("start \"\" /b cmd /c \"ping -n 3 127.0.0.1 >nul & echo late> late.txt\" & exit 0", b"", Some(&d), Duration::from_secs(10), &[]);
        assert_eq!(r.code, Some(0), "{r:?}");
        std::thread::sleep(Duration::from_secs(3));
        assert!(!d.join("late.txt").exists(), "Enkelprozess überlebte den Hook");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn feedback_is_capped() {
        assert_eq!(feedback("  hi \u{1b}[31m "), "hi [31m");
        let long = feedback(&"y".repeat(FEEDBACK_MAX + 10));
        assert!(long.ends_with(" […]") && long.chars().count() == FEEDBACK_MAX + 4);
        assert_eq!(attach_feedback(json!({"a": 1}), vec![]), json!({"a": 1}));
        assert_eq!(attach_feedback(json!({"a": 1}), vec!["n".into()])["hook_feedback"][0], "n");
        assert_eq!(attach_feedback(json!("x"), vec!["n".into()])["result"], "x");
    }

    #[test]
    fn pre_hooks_pass_block_and_fail_closed() {
        let d = tmp("pre");
        let roots = vec![d.clone()];
        let env = |hs: Vec<ChatHook>| HookEnv { hooks: hs, chat: 3 };
        let args = json!({"path": "a.txt"});
        // Kein passender Hook → weiter.
        assert_eq!(run_pre(&env(vec![hook(HookEvent::PreToolUse, "grep", &exit_cmd(2, "no"))]), "edit_file", &args, &roots), PreOutcome::Pass);
        assert_eq!(run_pre(&env(vec![hook(HookEvent::PreToolUse, "", &exit_cmd(0, ""))]), "edit_file", &args, &roots), PreOutcome::Pass);
        // Exit 2 blockiert mit Grund.
        match run_pre(&env(vec![hook(HookEvent::PreToolUse, "edit_file", &exit_cmd(2, "protected"))]), "edit_file", &args, &roots) {
            PreOutcome::Block(m) => assert!(m.contains("blocked this call") && m.contains("protected"), "{m}"),
            p => panic!("{p:?}"),
        }
        // Anderer Exit-Code, ungültiges Muster: ebenfalls blockiert (restriktiv).
        assert!(matches!(run_pre(&env(vec![hook(HookEvent::PreToolUse, "", &exit_cmd(1, ""))]), "edit_file", &args, &roots), PreOutcome::Block(m) if m.contains("exit code 1")));
        assert!(matches!(run_pre(&env(vec![hook(HookEvent::PreToolUse, "(", &exit_cmd(0, ""))]), "edit_file", &args, &roots), PreOutcome::Block(m) if m.contains("invalid tool pattern")));
        // Hooks „nachher“ laufen hier nicht.
        assert_eq!(run_pre(&env(vec![hook(HookEvent::PostToolUse, "", &exit_cmd(2, "x"))]), "edit_file", &args, &roots), PreOutcome::Pass);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn hooks_get_json_on_stdin_and_time_out() {
        let d = tmp("stdin");
        let roots = vec![d.clone()];
        // stdin landet in einer Datei im Temp-Ordner: der Hook bekommt das JSON.
        let cmd = if cfg!(windows) { "more > got.json".to_string() } else { "cat > got.json".to_string() };
        let env = HookEnv { hooks: vec![hook(HookEvent::PreToolUse, "", &cmd)], chat: 9 };
        assert_eq!(run_pre(&env, "write_file", &json!({"path": "x & calc"}), &roots), PreOutcome::Pass);
        let got = std::fs::read_to_string(d.join("got.json")).unwrap();
        let v: Value = serde_json::from_str(got.trim()).unwrap();
        assert_eq!((v["tool_name"].as_str(), v["chat_id"].as_u64(), v["tool_input"]["path"].as_str()), (Some("write_file"), Some(9), Some("x & calc")));
        // Zeitgrenze: der Hook endet und der Aufruf ist blockiert.
        let slow = if cfg!(windows) { "ping -n 30 127.0.0.1 >nul" } else { "sleep 30" };
        let t = Instant::now();
        let r = run(slow, b"", Some(&d), Duration::from_secs(1), &[]);
        assert!(r.timed_out && r.code.is_none() && t.elapsed() < Duration::from_secs(10), "{r:?} {:?}", t.elapsed());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn post_hooks_report_feedback_only_when_asked() {
        let d = tmp("post");
        let roots = vec![d.clone()];
        let env = HookEnv { hooks: vec![hook(HookEvent::PostToolUse, "edit_file", &exit_cmd(0, "")), hook(HookEvent::PostToolUse, "", &exit_cmd(2, "lint-warning"))], chat: 1 };
        let notes = run_post(&env, "edit_file", &json!({}), &json!({"ok": true}), &roots);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("lint-warning") && notes[0].contains("untrusted"));
        let failing = HookEnv { hooks: vec![hook(HookEvent::PostToolUse, "", &exit_cmd(3, ""))], chat: 1 };
        assert!(run_post(&failing, "grep", &json!({}), &json!({}), &roots)[0].contains("exit code 3"));
        // wrap_post: Ergebnis kommt mit Rückmeldung; Fehler-Ergebnisse ohne Hook.
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        tx.send(Ok(json!({"ok": true}))).unwrap();
        let out = wrap_post(rx, &env, "edit_file", &json!({}), roots.clone());
        let v = out.recv_timeout(Duration::from_secs(20)).unwrap().unwrap();
        assert!(v["hook_feedback"][0].as_str().unwrap().contains("lint-warning"));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        tx.send(Err(("x".into(), "y".into()))).unwrap();
        assert!(wrap_post(rx, &env, "edit_file", &json!({}), roots.clone()).recv_timeout(Duration::from_secs(20)).unwrap().is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
