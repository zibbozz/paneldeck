//! Claude-Nutzung zentral anzeigen (#457): 5-Stunden-/7-Tage-Limit, Kontext und Modell je Sitzung.
//!
//! Datenquelle ist das Statuszeilen-JSON von Claude Code. Paneldeck trägt sich (auf Wunsch, Standard aus) als
//! `statusLine` in die Claude-`settings.json` ein: `paneldeck.exe --statusline`. Dieser Aufruf
//! 1. liest das JSON von stdin,
//! 2. schickt die wenigen Zahlen an den Hub (Umgebungsvariablen des Hub-Terminals, wie bei `--hook`),
//! 3. führt den vorher eingetragenen Statuszeilen-Befehl mit demselben stdin aus und gibt dessen Ausgabe unverändert aus
//!    (gab es keinen: eine kurze eigene Zeile).
//!
//! Der Hub merkt sich je Sitzung den letzten Stand ([`Board`]) und die Limits kontoweit (neuester Wert gewinnt).
//! Alles offline; der Aufruf blockiert die Statuszeile nie (kurze Zeitgrenzen, Fehler werden verschluckt).

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Sicherung des vorherigen `statusLine`-Eintrags, neben der `settings.json` (wird beim Ausschalten zurückgespielt).
pub const BACKUP_FILE: &str = "paneldeck-statusline-backup.json";

// ------------------------------------------------------------------------------------------------ Daten

/// Ein Limit-Fenster (5 Stunden bzw. 7 Tage) laut Claude Code.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    /// Verbrauch in Prozent (0–100).
    pub percent: f64,
    /// Zeitpunkt des Zurücksetzens (Unix-Sekunden), falls bekannt.
    pub resets_at: Option<u64>,
}

/// Das, was eine Statuszeilen-Meldung an Zahlen enthält (fehlende Felder bleiben `None`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    /// Konversation von Claude (`session_id`).
    pub claude_session: Option<String>,
    /// Anzeigename des Modells (sonst die Kennung).
    pub model: Option<String>,
    /// Arbeitsordner (`workspace.current_dir`, sonst `cwd`).
    pub cwd: Option<String>,
    /// Belegter Kontext in Token und Größe des Kontextfensters.
    pub ctx_used: Option<u64>,
    pub ctx_size: Option<u64>,
    /// Auslastung des Kontexts in Prozent (von Claude, sonst aus Token und Größe berechnet).
    pub ctx_percent: Option<f64>,
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
}

impl Info {
    /// Enthält die Meldung irgendetwas Anzeigbares?
    pub fn is_empty(&self) -> bool {
        *self == Info::default()
    }
}

fn text(v: &Value, max: usize) -> Option<String> {
    let s = crate::hooks::untrusted_text(v.as_str()?, max).replace('\n', " ");
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn count(v: &Value) -> Option<u64> {
    let f = v.as_f64()?;
    (f.is_finite() && f >= 0.0 && f < 1.0e15).then_some(f as u64)
}

fn percent(v: &Value) -> Option<f64> {
    let f = v.as_f64()?;
    f.is_finite().then(|| f.clamp(0.0, 100.0))
}

fn window(v: &Value) -> Option<Window> {
    let percent = percent(v.get("used_percentage").or_else(|| v.get("percent"))?)?;
    Some(Window { percent, resets_at: v.get("resets_at").and_then(count).filter(|r| *r > 0) })
}

/// Das statusLine-JSON von Claude Code lesen. Unbekannte, fehlende oder falsch typisierte Felder ergeben `None`.
pub fn parse(v: &Value) -> Info {
    let ctx = &v["context_window"];
    let ctx_used = ctx.get("total_input_tokens").and_then(count);
    let ctx_size = ctx.get("context_window_size").and_then(count).filter(|s| *s > 0);
    let ctx_percent = ctx.get("used_percentage").and_then(percent).or_else(|| match (ctx_used, ctx_size) {
        (Some(u), Some(s)) => Some((u as f64 * 100.0 / s as f64).clamp(0.0, 100.0)),
        _ => None,
    });
    // `model` ist ein Objekt (`display_name`, `id`); ältere Versionen schickten einen Text.
    let model = text(&v["model"]["display_name"], 64).or_else(|| text(&v["model"]["id"], 64)).or_else(|| text(&v["model"], 64));
    Info {
        claude_session: text(&v["session_id"], 80),
        model,
        cwd: text(&v["workspace"]["current_dir"], 400).or_else(|| text(&v["cwd"], 400)),
        ctx_used,
        ctx_size,
        ctx_percent,
        five_hour: v["rate_limits"].get("five_hour").and_then(window),
        seven_day: v["rate_limits"].get("seven_day").and_then(window),
    }
}

fn win_json(w: &Window) -> Value {
    json!({"percent": w.percent, "resets_at": w.resets_at})
}

/// Kurzfassung für den Hub (nur diese Zahlen und kurze Texte gehen über die Verbindung).
pub fn to_wire(i: &Info) -> Value {
    let mut m = serde_json::Map::new();
    let mut put = |k: &str, v: Value| {
        if !v.is_null() {
            m.insert(k.into(), v);
        }
    };
    put("claude_session", json!(i.claude_session));
    put("model", json!(i.model));
    put("cwd", json!(i.cwd));
    put("ctx_used", json!(i.ctx_used));
    put("ctx_size", json!(i.ctx_size));
    put("ctx_percent", json!(i.ctx_percent));
    put("five_hour", i.five_hour.as_ref().map(win_json).unwrap_or(Value::Null));
    put("seven_day", i.seven_day.as_ref().map(win_json).unwrap_or(Value::Null));
    Value::Object(m)
}

/// Gegenstück zu [`to_wire`] im Hub; prüft alles erneut (die Meldung kommt aus einem Terminal).
pub fn from_wire(v: &Value) -> Info {
    Info {
        claude_session: text(&v["claude_session"], 80),
        model: text(&v["model"], 64),
        cwd: text(&v["cwd"], 400),
        ctx_used: v.get("ctx_used").and_then(count),
        ctx_size: v.get("ctx_size").and_then(count).filter(|s| *s > 0),
        ctx_percent: v.get("ctx_percent").and_then(percent),
        five_hour: v.get("five_hour").and_then(window),
        seven_day: v.get("seven_day").and_then(window),
    }
}

// ------------------------------------------------------------------------------------------------ Stand im Hub

/// Ein Limit mit dem Zeitpunkt, zu dem der Wert zuletzt bestätigt wurde (Unix-Sekunden).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limit {
    pub win: Window,
    pub updated: u64,
}

impl Limit {
    /// Veraltet: der Zeitpunkt des Zurücksetzens ist vorbei (der Wert gilt nicht mehr), oder – ohne bekannte Reset-Zeit –
    /// der Wert ist älter als eine halbe Stunde.
    pub fn stale(&self, now: u64) -> bool {
        match self.win.resets_at {
            Some(r) => r <= now,
            None => now.saturating_sub(self.updated) > 30 * 60,
        }
    }
}

/// Neuester Stand einer Sitzung.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionStatus {
    pub info: Info,
    pub updated: u64,
}

/// Alles, was der Hub aus den Statuszeilen kennt: die Limits des Kontos (für alle Sitzungen gleich) und der letzte Stand
/// je Sitzung.
#[derive(Debug, Default)]
pub struct Board {
    pub five_hour: Option<Limit>,
    pub seven_day: Option<Limit>,
    pub sessions: HashMap<u64, SessionStatus>,
}

/// Ein neu gemeldetes Limit einarbeiten. Grundsatz: Der neueste empfangene Wert irgendeiner Instanz gilt. Eine Instanz,
/// die lange nichts gefragt hat, meldet aber den Stand ihrer letzten Antwort (aus einem schon beendeten Fenster oder mit
/// kleinerem Verbrauch). Deshalb zählt ein Wert nicht, wenn er zu einem früher endenden Fenster gehört als der bekannte,
/// und innerhalb desselben Fensters sinkt der Verbrauch nie (er kann nur wachsen).
fn merge(cur: &mut Option<Limit>, new: Window, now: u64) {
    let accept = match cur {
        None => true,
        Some(c) if c.stale(now) => true, // der bekannte Wert gilt nicht mehr: jeder lebende Wert ersetzt ihn
        Some(c) => match (c.win.resets_at, new.resets_at) {
            (Some(a), Some(b)) if b < a => false,
            (Some(a), Some(b)) if b == a => true,
            (Some(_), None) => false,
            _ => true,
        },
    };
    if !accept {
        return;
    }
    let mut win = new;
    if let Some(c) = cur.as_ref().filter(|c| c.win.resets_at.is_some() && c.win.resets_at == new.resets_at) {
        win.percent = win.percent.max(c.win.percent);
    }
    *cur = Some(Limit { win, updated: now });
}

impl Board {
    /// Eine Meldung einarbeiten. `session`: die Hub-Sitzung, aus der sie kam (`None` = unbekannt, dann zählen nur die
    /// Limits). `now`: Unix-Sekunden.
    pub fn apply(&mut self, session: Option<u64>, info: Info, now: u64) {
        if info.is_empty() {
            return;
        }
        if let Some(w) = info.five_hour {
            merge(&mut self.five_hour, w, now);
        }
        if let Some(w) = info.seven_day {
            merge(&mut self.seven_day, w, now);
        }
        // Nur Meldungen mit Angaben zur Sitzung selbst (nicht nur Limits) legen einen Stand an.
        let own = info.claude_session.is_some() || info.model.is_some() || info.cwd.is_some() || info.ctx_used.is_some() || info.ctx_size.is_some() || info.ctx_percent.is_some();
        if let Some(id) = session.filter(|_| own) {
            // Nur Felder überschreiben, die die Meldung wirklich hat (eine unvollständige Meldung löscht nichts).
            let st = self.sessions.entry(id).or_insert_with(|| SessionStatus { info: Info::default(), updated: now });
            let cur = &mut st.info;
            macro_rules! take {
                ($f:ident) => {
                    if info.$f.is_some() {
                        cur.$f = info.$f.clone();
                    }
                };
            }
            // Eine neue Konversation (anderes `session_id`) beginnt ohne Kontextwerte der alten.
            if info.claude_session.is_some() && cur.claude_session.is_some() && info.claude_session != cur.claude_session {
                cur.ctx_used = None;
                cur.ctx_size = None;
                cur.ctx_percent = None;
            }
            take!(claude_session);
            take!(model);
            take!(cwd);
            take!(ctx_used);
            take!(ctx_size);
            take!(ctx_percent);
            if info.ctx_used.is_some() || info.ctx_percent.is_some() {
                // `ctx_size`/`ctx_percent` gehören zu `ctx_used`: fehlt eines in der neuen Meldung, bleibt der alte Wert
                // nicht stehen, wenn er nicht mehr dazu passt.
                if info.ctx_percent.is_none() {
                    cur.ctx_percent = match (cur.ctx_used, cur.ctx_size) {
                        (Some(u), Some(s)) => Some((u as f64 * 100.0 / s as f64).clamp(0.0, 100.0)),
                        _ => None,
                    };
                }
            }
            st.updated = now;
        }
    }

    /// Stände von Sitzungen entfernen, die es nicht mehr gibt.
    pub fn retain_sessions(&mut self, alive: impl Fn(u64) -> bool) {
        self.sessions.retain(|id, _| alive(*id));
    }

    pub fn has_limits(&self) -> bool {
        self.five_hour.is_some() || self.seven_day.is_some()
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ------------------------------------------------------------------------------------------------ Anzeige

/// Zahl mit Tausendertrennzeichen der Sprache (Deutsch `1.000.000`, Englisch `1,000,000`).
pub fn grouped(n: u64, sep: char) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

fn sep() -> char {
    if crate::state::lang() == crate::state::Lang::De { '.' } else { ',' }
}

/// Kontext für die Sitzungszeile: als Prozent (`42%`) oder als Token (`123.456 / 1.000.000`, ohne bekannte Größe nur
/// der Verbrauch). `None`, wenn für die gewählte Darstellung nichts bekannt ist.
pub fn context_text(i: &Info, as_tokens: bool, sep: char) -> Option<String> {
    if as_tokens {
        let used = i.ctx_used?;
        return Some(match i.ctx_size {
            Some(s) => format!("{} / {}", grouped(used, sep), grouped(s, sep)),
            None => grouped(used, sep),
        });
    }
    i.ctx_percent.map(|p| format!("{}%", p.floor() as u32))
}

/// Dasselbe mit der Sprache des Programms.
pub fn context_label(i: &Info, as_tokens: bool) -> Option<String> {
    context_text(i, as_tokens, sep())
}

/// Verbleibende Zeit bis zum Zurücksetzen, kompakt: `2h05m`, `1d4h`, `9m`, `<1m`; `None` = schon vorbei.
pub fn eta(resets_at: u64, now: u64) -> Option<String> {
    let mut s = resets_at.checked_sub(now).filter(|s| *s > 0)?;
    let d = s / 86400;
    s %= 86400;
    let h = s / 3600;
    s %= 3600;
    let m = s / 60;
    Some(if d > 0 {
        format!("{d}d{h}h")
    } else if h > 0 {
        format!("{h}h{m:02}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        "<1m".to_string()
    })
}

/// Uhrzeit des Zurücksetzens in der Ortszeit, mit Wochentag/Datum, wenn nicht heute.
pub fn reset_clock(resets_at: u64) -> String {
    use chrono::{DateTime, Local};
    let Some(t) = DateTime::from_timestamp(resets_at as i64, 0).map(|t| t.with_timezone(&Local)) else { return String::new() };
    if t.date_naive() == Local::now().date_naive() {
        t.format("%H:%M").to_string()
    } else {
        t.format("%a %H:%M").to_string()
    }
}

/// Text eines Balkens: `42% · ↻ 1h20m`; veraltet: `42% · ↻ vorbei`.
pub fn limit_text(l: &Limit, now: u64, lang: crate::state::Lang) -> String {
    let p = format!("{}%", l.win.percent.floor() as u32);
    match l.win.resets_at {
        Some(r) => match eta(r, now) {
            Some(e) => format!("{p} · ↻ {e}"),
            None => format!("{p} · {}", lang.t("zurückgesetzt?", "reset?")),
        },
        None => p,
    }
}

/// Tooltip eines Limits: Stand, Zeitpunkt des Zurücksetzens, Alter, Hinweis bei veraltetem Wert.
pub fn limit_tip(name: &str, l: &Limit, now: u64, lang: crate::state::Lang) -> String {
    let mut t = format!("{name}: {:.0}% {}", l.win.percent, lang.t("verbraucht", "used"));
    if let Some(r) = l.win.resets_at {
        t += &format!("\n{} {}", lang.t("Zurückgesetzt um", "Resets at"), reset_clock(r));
    }
    t += &format!("\n{} {}", lang.t("Stand vor", "Updated"), age_text(now.saturating_sub(l.updated), lang));
    if l.stale(now) {
        t += &format!(
            "\n{}",
            lang.t(
                "Veraltet: Der Zeitpunkt des Zurücksetzens ist vorbei – der Wert erneuert sich mit der nächsten Antwort von Claude.",
                "Outdated: the reset time has passed – the value refreshes with Claude's next response."
            )
        );
    }
    t
}

/// `5 min`, `2 h` … für „Stand vor …“ (Deutsch) bzw. `5 min ago` (Englisch, mit `ago` hinten).
pub fn age_text(secs: u64, lang: crate::state::Lang) -> String {
    let v = if secs < 60 {
        lang.t("wenigen Sekunden", "a few seconds").to_string()
    } else if secs < 3600 {
        format!("{} min", secs / 60)
    } else if secs < 86400 {
        format!("{} h", secs / 3600)
    } else {
        format!("{} d", secs / 86400)
    };
    if lang == crate::state::Lang::En { format!("{v} ago") } else { v }
}

/// Kurze eigene Zeile, wenn es vorher keine Statuszeile gab.
pub fn own_line(i: &Info) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(m) = &i.model {
        parts.push(m.clone());
    }
    if let Some(c) = context_text(i, false, '.') {
        parts.push(format!("ctx {c}"));
    }
    if let Some(w) = &i.five_hour {
        parts.push(format!("5h {}%", w.percent.floor() as u32));
    }
    if let Some(w) = &i.seven_day {
        parts.push(format!("7d {}%", w.percent.floor() as u32));
    }
    parts.join(" | ")
}

/// Farbe der Auslastung: grün, gelb ab 70 %, rot ab 90 %.
pub fn level_color(percent: f64) -> eframe::egui::Color32 {
    let c = crate::style::ui();
    if percent >= 90.0 {
        c.error
    } else if percent >= 70.0 {
        c.warning
    } else {
        c.success
    }
}

// ------------------------------------------------------------------------------------------------ Eintragen

/// Befehl, den Claude Code als Statuszeile aufruft.
pub fn command(exe: &Path) -> String {
    let hook = crate::hooks::hook_command(exe);
    match hook.strip_suffix(" --hook") {
        Some(base) => format!("{base} --statusline"),
        None => format!("{hook} --statusline"),
    }
}

/// Ist dieser `statusLine`-Wert von Paneldeck?
pub fn is_ours(entry: &Value) -> bool {
    entry["command"].as_str().is_some_and(|c| c.contains("--statusline") && c.to_lowercase().contains("paneldeck"))
}

/// Sicherungsdatei zu einer `settings.json`.
pub fn backup_path(settings: &Path) -> PathBuf {
    settings.parent().map(|p| p.join(BACKUP_FILE)).unwrap_or_else(|| PathBuf::from(BACKUP_FILE))
}

fn load(path: &Path) -> Result<Value, String> {
    match std::fs::read_to_string(path) {
        Ok(s) if crate::state::strip_bom(&s).trim().is_empty() => Ok(json!({})),
        Ok(s) => serde_json::from_str(crate::state::strip_bom(&s)).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn store(path: &Path, v: &Value) -> Result<(), String> {
    // Wie die Hooks: das Original genau einmal sichern, dann atomar schreiben.
    if path.exists() {
        let backup = path.with_extension("json.paneldeck-backup");
        if !backup.exists() {
            std::fs::copy(path, &backup).map_err(|e| format!("Backup fehlgeschlagen ({}): {e}", backup.display()))?;
        }
    }
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let tmp = path.with_extension("json.paneldeck-tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(v).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Nur lesend: ist Paneldeck als Statuszeile eingetragen?
pub fn installed(settings: &Path) -> bool {
    let Ok(s) = std::fs::read_to_string(settings) else { return false };
    let Ok(v) = serde_json::from_str::<Value>(crate::state::strip_bom(&s)) else { return false };
    is_ours(&v["statusLine"])
}

/// Paneldeck als Statuszeile eintragen. Der bisherige Eintrag (auch „keiner“) wird neben der `settings.json`
/// gesichert und beim Ausschalten genau so zurückgespielt. Ist Paneldeck schon eingetragen, wird nur der Befehl
/// aktualisiert (die Sicherung des ursprünglichen Eintrags bleibt).
pub fn install(settings: &Path, exe: &Path) -> Result<(), String> {
    let mut v = load(settings)?;
    let Some(root) = v.as_object_mut() else {
        return Err(crate::state::t("settings.json ist kein JSON-Objekt", "settings.json is not a JSON object").into());
    };
    let cmd = command(exe);
    let prev = root.get("statusLine").cloned();
    let ours = prev.as_ref().is_some_and(is_ours);
    let mut entry = json!({"type": "command", "command": cmd});
    // Abstand der bisherigen Zeile beibehalten, damit sie unverändert aussieht.
    if let Some(p) = prev.as_ref().and_then(|p| p.get("padding")).filter(|p| p.is_number()) {
        entry["padding"] = p.clone();
    }
    let backup = backup_path(settings);
    if !ours || !backup.exists() {
        // Zuerst sichern; scheitert das, wird nichts geändert.
        let b = json!({"present": prev.is_some() && !ours, "previous": if ours { Value::Null } else { prev.clone().unwrap_or(Value::Null) }});
        crate::state::write_atomic(&backup, serde_json::to_string_pretty(&b).map_err(|e| e.to_string())?.as_bytes()).map_err(|e| format!("{}: {e}", backup.display()))?;
    }
    root.insert("statusLine".into(), entry);
    store(settings, &v)
}

/// Den gesicherten Eintrag zurückspielen. Ein Eintrag, der inzwischen nicht mehr von Paneldeck ist, bleibt unberührt
/// (nur die Sicherung wird gelöscht). Ohne Sicherung wird der Paneldeck-Eintrag einfach entfernt.
pub fn uninstall(settings: &Path) -> Result<(), String> {
    let backup = backup_path(settings);
    let mut v = load(settings)?;
    if is_ours(&v["statusLine"]) {
        let saved: Option<Value> = std::fs::read_to_string(&backup).ok().and_then(|s| serde_json::from_str(crate::state::strip_bom(&s)).ok());
        let previous = saved.as_ref().filter(|b| b["present"].as_bool() == Some(true)).map(|b| b["previous"].clone()).filter(|p| !p.is_null());
        if let Some(root) = v.as_object_mut() {
            match previous {
                Some(p) => {
                    root.insert("statusLine".into(), p);
                }
                None => {
                    root.remove("statusLine");
                }
            }
        }
        store(settings, &v)?;
    }
    match std::fs::remove_file(&backup) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", backup.display())),
    }
}

/// Der gesicherte frühere Befehl (für den Aufruf `--statusline`).
pub fn previous_command(settings: &Path) -> Option<String> {
    let s = std::fs::read_to_string(backup_path(settings)).ok()?;
    let b: Value = serde_json::from_str(crate::state::strip_bom(&s)).ok()?;
    if b["present"].as_bool() != Some(true) {
        return None;
    }
    let c = b["previous"]["command"].as_str()?.trim();
    (!c.is_empty() && !is_ours(&b["previous"])).then(|| c.to_string())
}

// ------------------------------------------------------------------------------------------------ Aufruf `--statusline`

/// Zeitgrenze für den früheren Statuszeilen-Befehl.
const PREVIOUS_TIMEOUT: Duration = Duration::from_secs(8);

#[cfg(windows)]
fn shell_for(cmd: &str) -> std::process::Command {
    // Claude Code führt Statuszeilen unter Windows mit Git Bash aus (`$HOME`, `node "…"`); `System32\bash.exe` wäre WSL.
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH") {
        cands.push(PathBuf::from(p));
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(var) {
            let base = PathBuf::from(base);
            cands.push(base.join("Git").join("bin").join("bash.exe"));
            cands.push(base.join("Programs").join("Git").join("bin").join("bash.exe"));
        }
    }
    let mut c = match cands.into_iter().find(|p| p.is_file()) {
        Some(b) => {
            let mut c = std::process::Command::new(b);
            c.arg("-c").arg(cmd);
            c
        }
        None => {
            use std::os::windows::process::CommandExt as _;
            let mut c = std::process::Command::new("cmd");
            // `raw_arg`: cmd.exe versteht das Anführungszeichen-Escaping von Rust (`\"`) nicht.
            c.arg("/C").raw_arg(cmd);
            c
        }
    };
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: kein Konsolenfenster aufblitzen lassen
    c
}

#[cfg(not(windows))]
fn shell_for(cmd: &str) -> std::process::Command {
    let mut c = std::process::Command::new("sh");
    c.arg("-c").arg(cmd);
    c
}

/// Den früheren Befehl mit `input` auf stdin ausführen; seine Ausgabe (stdout), wenn er rechtzeitig fertig wurde.
pub fn run_previous(cmd: &str, input: &[u8], timeout: Duration) -> Option<Vec<u8>> {
    run_command(shell_for(cmd), input, timeout)
}

fn run_command(mut c: std::process::Command, input: &[u8], timeout: Duration) -> Option<Vec<u8>> {
    use std::process::Stdio;
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    // stdin und stdout in eigenen Threads, damit weder ein großer Eingang noch eine große Ausgabe den Aufruf verklemmt.
    let mut stdin = child.stdin.take()?;
    let data = input.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&data);
    });
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let start = Instant::now();
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                timed_out = true;
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    drop(writer);
    // Nicht auf das Ende der Ausgabe warten, wenn der Befehl abgebrochen wurde oder ein Kindprozess die Leitung offen hält.
    let out = rx.recv_timeout(if timed_out { Duration::from_millis(200) } else { Duration::from_secs(2) }).ok()?;
    (!timed_out).then_some(out)
}

/// Meldung an den Hub (kurze Zeitgrenzen, Fehler still).
fn send(info: &Info) {
    let get = |k: &str| std::env::var(k).ok();
    let (Some(port), Some(token), Some(session)) = (get(crate::hooks::ENV_PORT), get(crate::hooks::ENV_TOKEN), get(crate::hooks::ENV_SESSION)) else { return };
    let (Ok(port), Ok(session)) = (port.parse::<u16>(), session.parse::<u64>()) else { return };
    let body = json!({"token": token, "session": session, "key": get(crate::hooks::ENV_SESSION_KEY), "statusline": to_wire(info)}).to_string();
    let addr = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port));
    if let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(400)) {
        let _ = s.set_write_timeout(Some(Duration::from_millis(400)));
        let _ = s.write_all(body.as_bytes());
        let _ = s.shutdown(std::net::Shutdown::Write);
    }
}

/// Der Ablauf von `--statusline` ohne Ein-/Ausgabe: gibt die Bytes zurück, die auf stdout gehören.
pub fn handle(input: &[u8], previous: Option<&str>, send_to_hub: impl FnOnce(&Info)) -> Vec<u8> {
    let payload: Value = serde_json::from_str(&String::from_utf8_lossy(input)).unwrap_or(Value::Null);
    let info = parse(&payload);
    if !info.is_empty() {
        send_to_hub(&info);
    }
    if let Some(cmd) = previous {
        if let Some(out) = run_previous(cmd, input, PREVIOUS_TIMEOUT) {
            return out;
        }
    }
    let mut line = if info.is_empty() { String::new() } else { own_line(&info) };
    if previous.is_none() && !line.is_empty() {
        line.push('\n');
    }
    line.into_bytes()
}

/// `paneldeck.exe --statusline`: wird von Claude Code als Statuszeile aufgerufen. Gibt immer 0 zurück.
pub fn run_client() -> i32 {
    let mut input = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut input);
    let previous = crate::hooks::global_settings_candidates().iter().find_map(|p| previous_command(p));
    let out = handle(&input, previous.as_deref(), send);
    let mut so = std::io::stdout();
    let _ = so.write_all(&out);
    let _ = so.flush();
    0
}

/// `--statusline` in der Kommandozeile (wie `--hook`: vor allem anderen behandelt).
pub fn is_invocation(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| a == "--statusline")
}

/// Meldung des Clients im Hub auswerten: Token prüfen, Sitzung und Zahlen lesen.
pub fn parse_message(raw: &str, token: &str) -> Option<(u64, Info)> {
    let v: Value = serde_json::from_str(raw).ok()?;
    if v.get("token")?.as_str()? != token {
        return None;
    }
    let wire = v.get("statusline").filter(|w| w.is_object())?;
    Some((v.get("session")?.as_u64()?, from_wire(wire)))
}

// ------------------------------------------------------------------------------------------------ Tests

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let root = std::env::var_os("PANELDECK_TEST_ROOT").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let d = root.join(format!("pd-statusline-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn exe() -> PathBuf {
        PathBuf::from(if cfg!(windows) { "C:/Apps/Paneldeck/paneldeck.exe" } else { "/opt/paneldeck/paneldeck" })
    }

    fn sample() -> Value {
        json!({
            "session_id": "abc-123",
            "model": {"id": "claude-x", "display_name": "Claude X"},
            "workspace": {"current_dir": "/work/proj"},
            "cwd": "/other",
            "context_window": {"total_input_tokens": 123456, "context_window_size": 1000000},
            "rate_limits": {"five_hour": {"used_percentage": 42.7, "resets_at": 2000}, "seven_day": {"used_percentage": 10, "resets_at": 90000}}
        })
    }

    #[test]
    fn parses_the_full_status_line_json() {
        let i = parse(&sample());
        assert_eq!(i.claude_session.as_deref(), Some("abc-123"));
        assert_eq!(i.model.as_deref(), Some("Claude X"));
        assert_eq!(i.cwd.as_deref(), Some("/work/proj"), "workspace.current_dir vor cwd");
        assert_eq!((i.ctx_used, i.ctx_size), (Some(123456), Some(1_000_000)));
        assert!((i.ctx_percent.unwrap() - 12.3456).abs() < 1e-9, "aus Token und Größe berechnet");
        assert_eq!(i.five_hour, Some(Window { percent: 42.7, resets_at: Some(2000) }));
        assert_eq!(i.seven_day, Some(Window { percent: 10.0, resets_at: Some(90000) }));
    }

    #[test]
    fn parses_missing_and_partial_fields() {
        assert!(parse(&json!({})).is_empty());
        assert!(parse(&Value::Null).is_empty());
        assert!(parse(&json!("text")).is_empty());
        // nur ein Limit, ohne Reset-Zeit; kein Modell; cwd als Rückfall
        let i = parse(&json!({"cwd": "/x", "rate_limits": {"five_hour": {"used_percentage": 5}}}));
        assert_eq!(i.cwd.as_deref(), Some("/x"));
        assert_eq!(i.five_hour, Some(Window { percent: 5.0, resets_at: None }));
        assert!(i.seven_day.is_none() && i.model.is_none() && i.ctx_percent.is_none());
        // Kontext nur mit Token (keine Größe): kein Prozentwert
        let i = parse(&json!({"context_window": {"total_input_tokens": 10}}));
        assert_eq!((i.ctx_used, i.ctx_size, i.ctx_percent), (Some(10), None, None));
        // Prozent von Claude hat Vorrang; Modell als Text und als Objekt nur mit Kennung
        let i = parse(&json!({"model": "old-model", "context_window": {"used_percentage": 33.3, "total_input_tokens": 1, "context_window_size": 100}}));
        assert_eq!((i.model.as_deref(), i.ctx_percent), (Some("old-model"), Some(33.3)));
        assert_eq!(parse(&json!({"model": {"id": "m-1"}})).model.as_deref(), Some("m-1"));
        // falsche Typen, negative und unsinnige Zahlen ergeben nichts statt eines Fehlers; Prozent wird begrenzt
        let i = parse(&json!({"model": 5, "workspace": [], "context_window": {"total_input_tokens": "x", "context_window_size": 0},
            "rate_limits": {"five_hour": "x", "seven_day": {"used_percentage": 250, "resets_at": -3}}}));
        assert!(i.model.is_none() && i.cwd.is_none() && i.ctx_used.is_none() && i.ctx_size.is_none() && i.five_hour.is_none());
        assert_eq!(i.seven_day, Some(Window { percent: 100.0, resets_at: None }));
    }

    #[test]
    fn wire_round_trip_and_hostile_values() {
        let i = parse(&sample());
        assert_eq!(from_wire(&to_wire(&i)), i);
        assert!(from_wire(&json!({})).is_empty());
        // Steuerzeichen in Texten werden entschärft, lange Texte gekürzt
        let w = from_wire(&json!({"model": format!("a\u{1b}[31m{}", "x".repeat(500)), "cwd": "line1\nline2"}));
        assert!(!w.model.as_ref().unwrap().contains('\u{1b}') && w.model.as_ref().unwrap().chars().count() <= 70);
        assert_eq!(w.cwd.as_deref(), Some("line1 line2"));
        // Meldung des Clients: Token wird geprüft, Sitzung gelesen
        let raw = json!({"token": "t", "session": 7, "statusline": to_wire(&i)}).to_string();
        let (s, got) = parse_message(&raw, "t").unwrap();
        assert_eq!((s, got), (7, i));
        assert!(parse_message(&raw, "other").is_none());
        assert!(parse_message(&json!({"token": "t", "session": 7, "payload": {}}).to_string(), "t").is_none(), "Hook-Meldungen sind keine Statuszeile");
        assert!(parse_message("kein json", "t").is_none());
    }

    fn win(p: f64, r: Option<u64>) -> Window {
        Window { percent: p, resets_at: r }
    }

    #[test]
    fn newest_limit_wins_across_instances() {
        let mut b = Board::default();
        let now = 1000;
        b.apply(Some(1), Info { five_hour: Some(win(10.0, Some(5000))), ..Default::default() }, now);
        assert_eq!(b.five_hour.unwrap().win.percent, 10.0);
        // eine andere Instanz meldet später einen höheren Wert: gilt für alle
        b.apply(Some(2), Info { five_hour: Some(win(25.0, Some(5000))), ..Default::default() }, now + 60);
        let l = b.five_hour.unwrap();
        assert_eq!((l.win.percent, l.updated), (25.0, now + 60));
        // Meldung einer ruhenden Instanz mit niedrigerem Wert desselben Fensters: Verbrauch sinkt nicht
        b.apply(Some(3), Info { five_hour: Some(win(12.0, Some(5000))), ..Default::default() }, now + 120);
        let l = b.five_hour.unwrap();
        assert_eq!((l.win.percent, l.updated), (25.0, now + 120), "Wert bleibt, Zeitstempel zählt als bestätigt");
        // Wert aus einem früher endenden (älteren) Fenster wird ignoriert
        b.apply(Some(3), Info { five_hour: Some(win(99.0, Some(4000))), ..Default::default() }, now + 130);
        assert_eq!(b.five_hour.unwrap().win, win(25.0, Some(5000)));
        // neues Fenster (späterer Reset) ersetzt, auch mit kleinerem Wert
        b.apply(Some(1), Info { five_hour: Some(win(3.0, Some(23000))), ..Default::default() }, now + 5000);
        assert_eq!(b.five_hour.unwrap().win, win(3.0, Some(23000)));
        // 7-Tage-Limit ist unabhängig; fehlt es in einer Meldung, bleibt der alte Wert
        b.apply(Some(1), Info { seven_day: Some(win(40.0, Some(900_000))), ..Default::default() }, now + 5001);
        b.apply(Some(2), Info { five_hour: Some(win(4.0, Some(23000))), ..Default::default() }, now + 5002);
        assert_eq!(b.seven_day.unwrap().win.percent, 40.0);
        // Meldung ohne Limits und ohne Sitzung ändert nichts
        let before = b.five_hour;
        b.apply(None, Info::default(), now + 6000);
        assert_eq!(b.five_hour, before);
    }

    #[test]
    fn stale_limits_are_marked_and_replaced() {
        let l = Limit { win: win(80.0, Some(1000)), updated: 500 };
        assert!(!l.stale(999) && l.stale(1000) && l.stale(5000), "Reset-Zeit vorbei = veraltet");
        let l = Limit { win: win(80.0, None), updated: 100 };
        assert!(!l.stale(100 + 1800) && l.stale(100 + 1801), "ohne Reset-Zeit: nach einer halben Stunde");
        // Ein veralteter Wert wird von jeder lebenden Meldung ersetzt, auch mit kleinerem Wert
        let mut b = Board::default();
        b.apply(Some(1), Info { five_hour: Some(win(90.0, Some(1000))), ..Default::default() }, 900);
        b.apply(Some(2), Info { five_hour: Some(win(5.0, Some(19000))), ..Default::default() }, 1100);
        assert_eq!(b.five_hour.unwrap().win, win(5.0, Some(19000)));
        // Ohne Reset-Zeit in der Meldung ersetzt sie einen lebenden Wert mit Reset-Zeit nicht
        b.apply(Some(2), Info { five_hour: Some(win(50.0, None)), ..Default::default() }, 1200);
        assert_eq!(b.five_hour.unwrap().win, win(5.0, Some(19000)));
    }

    #[test]
    fn session_status_keeps_unreported_fields_and_resets_on_new_conversation() {
        let mut b = Board::default();
        b.apply(Some(1), parse(&sample()), 100);
        // Meldung ohne Kontext: Modell neu, Kontext bleibt
        b.apply(Some(1), Info { model: Some("Claude Y".into()), ..Default::default() }, 200);
        let s = &b.sessions[&1];
        assert_eq!((s.info.model.as_deref(), s.info.ctx_used, s.updated), (Some("Claude Y"), Some(123456), 200));
        // andere Konversation in derselben Sitzung: alter Kontext gilt nicht mehr
        b.apply(Some(1), Info { claude_session: Some("zzz".into()), model: Some("Claude Z".into()), ..Default::default() }, 300);
        let s = &b.sessions[&1];
        assert_eq!((s.info.claude_session.as_deref(), s.info.ctx_used, s.info.ctx_percent), (Some("zzz"), None, None));
        // Meldung ohne bekannte Sitzung: nur Limits
        b.apply(None, parse(&sample()), 400);
        assert_eq!(b.sessions.len(), 1);
        assert!(b.has_limits());
        b.retain_sessions(|_| false);
        assert!(b.sessions.is_empty());
    }

    #[test]
    fn formats_context_and_times() {
        let i = parse(&sample());
        assert_eq!(context_text(&i, false, '.').as_deref(), Some("12%"));
        assert_eq!(context_text(&i, true, '.').as_deref(), Some("123.456 / 1.000.000"));
        assert_eq!(context_text(&i, true, ',').as_deref(), Some("123,456 / 1,000,000"));
        assert_eq!(context_text(&Info { ctx_used: Some(5), ..Default::default() }, true, '.').as_deref(), Some("5"));
        assert_eq!(context_text(&Info { ctx_used: Some(5), ..Default::default() }, false, '.'), None);
        assert_eq!(grouped(0, '.'), "0");
        assert_eq!(grouped(999, '.'), "999");
        assert_eq!(grouped(1000, '.'), "1.000");
        assert_eq!(grouped(12_345_678, ','), "12,345,678");
        assert_eq!(eta(100 + 7500, 100).as_deref(), Some("2h05m"));
        assert_eq!(eta(100 + 90_000, 100).as_deref(), Some("1d1h"));
        assert_eq!(eta(100 + 540, 100).as_deref(), Some("9m"));
        assert_eq!(eta(100 + 30, 100).as_deref(), Some("<1m"));
        assert_eq!(eta(100, 100), None);
        assert_eq!(eta(50, 100), None);
        let l = Limit { win: win(42.7, Some(100 + 7500)), updated: 100 };
        assert_eq!(limit_text(&l, 100, crate::state::Lang::En), "42% · ↻ 2h05m");
        assert!(limit_text(&l, 100 + 7500, crate::state::Lang::En).starts_with("42% · "));
        assert_eq!(own_line(&i), "Claude X | ctx 12% | 5h 42% | 7d 10%");
        assert_eq!(own_line(&Info::default()), "");
    }

    #[test]
    fn command_is_quoted_like_the_hook_and_recognised() {
        let c = command(&exe());
        assert!(c.ends_with(" --statusline") && !c.contains("--hook"), "{c}");
        assert!(is_ours(&json!({"type": "command", "command": c})));
        assert!(!is_ours(&json!({"type": "command", "command": "node \"$HOME/.claude/statusline.js\""})));
        assert!(!is_ours(&json!({"type": "command", "command": "other.exe --statusline"})), "ohne paneldeck im Pfad");
        assert!(!is_ours(&Value::Null));
    }

    fn read(p: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn install_and_uninstall_restore_the_previous_entry_exactly() {
        let d = tmp("restore");
        let s = d.join("settings.json");
        let prev = json!({"type": "command", "command": "node \"$HOME/.claude/statusline.js\"", "padding": 2});
        std::fs::write(&s, json!({"model": "x", "hooks": {"Stop": []}, "statusLine": prev}).to_string()).unwrap();
        assert!(!installed(&s));
        install(&s, &exe()).unwrap();
        assert!(installed(&s));
        let v = read(&s);
        assert_eq!(v["model"], "x", "übrige Einträge bleiben");
        assert_eq!(v["statusLine"]["padding"], 2, "Abstand der alten Zeile bleibt");
        assert_eq!(previous_command(&s).as_deref(), Some("node \"$HOME/.claude/statusline.js\""));
        // zweites Einschalten (z. B. neuer Pfad der .exe) behält die Sicherung des Originals
        install(&s, &PathBuf::from(if cfg!(windows) { "D:/New/paneldeck.exe" } else { "/new/paneldeck" })).unwrap();
        assert_eq!(previous_command(&s).as_deref(), Some("node \"$HOME/.claude/statusline.js\""));
        uninstall(&s).unwrap();
        assert!(!installed(&s) && !backup_path(&s).exists());
        let v = read(&s);
        assert_eq!(v["statusLine"], prev, "genau der frühere Eintrag");
        assert_eq!(v["model"], "x");
        // Ausschalten ohne Eintrag ist harmlos
        uninstall(&s).unwrap();
        assert_eq!(read(&s)["statusLine"], prev);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn install_without_previous_entry_and_without_file() {
        let d = tmp("none");
        std::fs::create_dir_all(d.join("sub")).unwrap(); // der Ordner .claude existiert; nur settings.json fehlt
        let s = d.join("sub").join("settings.json");
        install(&s, &exe()).unwrap();
        assert!(installed(&s));
        assert_eq!(previous_command(&s), None, "kein früherer Befehl");
        uninstall(&s).unwrap();
        assert!(read(&s).get("statusLine").is_none(), "Eintrag ganz entfernt, nicht null");
        assert!(!backup_path(&s).exists());
        // Datei mit anderen Einstellungen, aber ohne statusLine
        std::fs::write(&s, r#"{"theme":"dark"}"#).unwrap();
        install(&s, &exe()).unwrap();
        uninstall(&s).unwrap();
        assert_eq!(read(&s), json!({"theme": "dark"}));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_foreign_change_is_left_untouched() {
        let d = tmp("foreign");
        let s = d.join("settings.json");
        let orig = json!({"type": "command", "command": "mine.sh"});
        std::fs::write(&s, json!({"statusLine": orig}).to_string()).unwrap();
        install(&s, &exe()).unwrap();
        // jemand anderes ersetzt den Eintrag
        let theirs = json!({"type": "command", "command": "theirs.sh"});
        let mut v = read(&s);
        v["statusLine"] = theirs.clone();
        std::fs::write(&s, v.to_string()).unwrap();
        let before = std::fs::read_to_string(&s).unwrap();
        uninstall(&s).unwrap();
        assert_eq!(std::fs::read_to_string(&s).unwrap(), before, "Datei unverändert");
        assert_eq!(read(&s)["statusLine"], theirs);
        assert!(!backup_path(&s).exists(), "veraltete Sicherung wird gelöscht");
        // auch ohne vorherigen Eintrag: fremder Eintrag bleibt
        let d2 = tmp("foreign2");
        let s2 = d2.join("settings.json");
        install(&s2, &exe()).unwrap();
        std::fs::write(&s2, json!({"statusLine": theirs}).to_string()).unwrap();
        uninstall(&s2).unwrap();
        assert_eq!(read(&s2)["statusLine"], theirs);
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&d2);
    }

    #[test]
    fn broken_settings_are_not_overwritten() {
        let d = tmp("broken");
        let s = d.join("settings.json");
        std::fs::write(&s, "{ kaputt").unwrap();
        assert!(install(&s, &exe()).is_err());
        assert_eq!(std::fs::read_to_string(&s).unwrap(), "{ kaputt");
        assert!(!backup_path(&s).exists(), "nichts gesichert, nichts geändert");
        std::fs::write(&s, "[1]").unwrap();
        assert!(install(&s, &exe()).is_err());
        assert!(uninstall(&s).is_ok(), "ohne eigenen Eintrag nichts zu tun");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn uninstall_hooks_style_restore_works_with_bom_and_missing_backup() {
        let d = tmp("nobackup");
        let s = d.join("settings.json");
        install(&s, &exe()).unwrap();
        std::fs::remove_file(backup_path(&s)).unwrap();
        // Mit BOM (Windows-PowerShell 5.1) geschrieben
        let text = std::fs::read_to_string(&s).unwrap();
        std::fs::write(&s, format!("\u{feff}{text}")).unwrap();
        assert!(installed(&s));
        uninstall(&s).unwrap();
        assert!(read(&s).get("statusLine").is_none(), "ohne Sicherung: unseren Eintrag entfernen");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn passthrough_cmd() -> &'static str {
        // liest stdin und gibt es unverändert aus (cmd und sh)
        if cfg!(windows) { "findstr \"^\"" } else { "cat" }
    }

    #[test]
    fn previous_command_gets_the_same_stdin_and_its_output_is_passed_through() {
        let input = sample().to_string();
        let mut got: Option<Info> = None;
        let out = handle(input.as_bytes(), Some(passthrough_cmd()), |i| got = Some(i.clone()));
        let out = String::from_utf8_lossy(&out).to_string();
        assert!(out.contains("\"session_id\":\"abc-123\""), "stdin an den alten Befehl: {out}");
        assert_eq!(got.unwrap().model.as_deref(), Some("Claude X"), "und an den Hub");
        // Ausgabe wird nicht verändert (kein Anhängen einer eigenen Zeile)
        let fixed = if cfg!(windows) { "echo fixed-line" } else { "printf 'fixed-line\\n'" };
        let out = handle(input.as_bytes(), Some(fixed), |_| {});
        assert!(String::from_utf8_lossy(&out).trim() == "fixed-line", "{out:?}");
    }

    #[test]
    fn own_line_without_previous_command_and_broken_previous_command() {
        let input = sample().to_string();
        let out = String::from_utf8(handle(input.as_bytes(), None, |_| {})).unwrap();
        assert_eq!(out, "Claude X | ctx 12% | 5h 42% | 7d 10%\n");
        // Eingang ohne JSON: nichts an den Hub, leere Ausgabe, kein Absturz
        let mut sent = false;
        assert!(handle(b"kein json", None, |_| sent = true).is_empty() && !sent);
        assert!(handle(b"", None, |_| sent = true).is_empty() && !sent);
        // der alte Befehl scheitert (gibt nichts aus / startet nicht): Rückfall auf die eigene Zeile
        let missing = "paneldeck-test-command-that-does-not-exist-457";
        let out = String::from_utf8(handle(input.as_bytes(), Some(missing), |_| {})).unwrap();
        assert!(out.is_empty() || out.starts_with("Claude X"), "{out:?}");
    }

    #[test]
    fn a_hanging_previous_command_is_cut_off() {
        let slow = if cfg!(windows) { "ping -n 20 127.0.0.1" } else { "sleep 20" };
        let t = Instant::now();
        let _ = run_previous(slow, b"{}", Duration::from_millis(300));
        assert!(t.elapsed() < Duration::from_secs(15), "Zeitgrenze greift: {:?}", t.elapsed());
    }

    #[test]
    fn invocation_is_detected() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_invocation(&a(&["x.exe", "--statusline"])));
        assert!(!is_invocation(&a(&["x.exe", "--hook"])));
        assert!(!is_invocation(&a(&["--statusline"])), "Programmname allein ist kein Aufruf");
    }
}
