//! Diagnose für Agenten (#462, Entscheidungen 12 und 13): `collect_diagnostics`, `health_check`, `wsl_status`. Nur lesen.
//! Nie Token, Ports oder unmaskierte Pfade ([`mask`]); gezählt wird nur, was der Agent sehen darf.

use crate::mcp::{Group, McpLevel, ToolDef};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const COLLECT: &str = "collect_diagnostics";
pub const HEALTH: &str = "health_check";
pub const WSL: &str = "wsl_status";
/// So viele Zeilen vom Ende des Absturzprotokolls.
const CRASH_LINES: usize = 20;
/// Weniger freier Platz gilt als Warnung.
const LOW_SPACE: u64 = 500 * 1024 * 1024;

pub fn defs() -> Vec<ToolDef> {
    let none = || json!({"type": "object", "properties": {}, "required": [], "additionalProperties": false});
    vec![
        ToolDef {
            name: COLLECT,
            level: McpLevel::Read,
            group: Group::Always,
            description: "Facts for a bug report: Paneldeck version, operating system, shell ids, how many sessions and projects you can see, the switches that affect agents, which services run, and the last 20 lines of the crash log. Paths are masked as <data>, <home>, <exe> or <path>; tokens, ports and names are never included.",
            schema: none(),
        },
        ToolDef {
            name: HEALTH,
            level: McpLevel::Read,
            group: Group::Always,
            description: "Quick check (about a second) whether Paneldeck works: ok, and per part ok plus details - ui (delay of the interface loop in ms), database, hook_server (status reports from Claude), data_folder (writable), disk (free bytes). Use it when calls are slow or time out.",
            schema: none(),
        },
        ToolDef {
            name: WSL,
            level: McpLevel::Read,
            group: Group::Always,
            description: "WSL on this computer: installed distributions, which are running and the default. Does not start WSL. `probe` = true additionally starts a trivial command in one distribution (`distro`, default: the default one) and reports whether it answers and how fast; that starts the WSL virtual machine if it is off, so only do it when needed.",
            schema: json!({
                "type": "object",
                "properties": {
                    "probe": {"type": "boolean", "description": "Start a test command in the distribution (default false)"},
                    "distro": {"type": "string", "description": "Only with probe: installed distribution to test"}
                },
                "required": [],
                "additionalProperties": false
            }),
        },
    ]
}

/// Ordner, die maskiert werden.
pub struct Places<'a> {
    pub data: &'a Path,
    pub exe: &'a Path,
    pub home: Option<std::path::PathBuf>,
}

fn rx(cell: &'static OnceLock<regex::Regex>, pat: &str) -> &'static regex::Regex {
    cell.get_or_init(|| regex::Regex::new(pat).expect("fester Ausdruck"))
}

/// Text ohne Pfade, Token und Ports: zuerst die bekannten Ordner, dann alles, was wie ein absoluter Pfad, eine lange
/// Zeichenfolge aus Hex-Ziffern oder eine Adresse mit Port aussieht.
pub fn mask(text: &str, p: &Places) -> String {
    let mut out = text.to_string();
    let known = [(p.exe.to_string_lossy().to_string(), "<exe>"), (p.data.to_string_lossy().to_string(), "<data>"), (p.home.as_ref().map(|h| h.to_string_lossy().to_string()).unwrap_or_default(), "<home>")];
    for (path, name) in known {
        // Beide Schreibweisen der Trenner, ohne Groß-/Kleinschreibung (Windows).
        let path = path.trim_end_matches(['/', '\\']);
        if path.chars().count() < 3 {
            continue;
        }
        let pat: String = path.chars().map(|c| if c == '/' || c == '\\' { r"[\\/]+".to_string() } else { regex::escape(&c.to_string()) }).collect();
        if let Ok(r) = regex::Regex::new(&format!("(?i){pat}")) {
            out = r.replace_all(&out, regex::NoExpand(name)).into_owned();
        }
    }
    static WIN: OnceLock<regex::Regex> = OnceLock::new();
    static UNC: OnceLock<regex::Regex> = OnceLock::new();
    static UNIX: OnceLock<regex::Regex> = OnceLock::new();
    static HEX: OnceLock<regex::Regex> = OnceLock::new();
    static PORT: OnceLock<regex::Regex> = OnceLock::new();
    static WORD: OnceLock<regex::Regex> = OnceLock::new();
    // Bis zum Zeilenende bzw. Anführungszeichen: Ordnernamen enthalten Leerzeichen.
    out = rx(&WIN, r#"(?i)\b[a-z]:[\\/][^"'<>|\r\n]*"#).replace_all(&out, "<path>").into_owned();
    out = rx(&UNC, r#"\\\\[^"'<>|\r\n]*"#).replace_all(&out, "<path>").into_owned();
    out = rx(&UNIX, r#"(^|[\s"'(=:])/(?:[a-z]|home|Users|root|mnt|media|tmp|var|opt|srv|usr|etc|private|Volumes)/[^"'<>|\r\n]*"#).replace_all(&out, "$1<path>").into_owned();
    out = rx(&HEX, r"(?i)\b[0-9a-f]{16,}\b").replace_all(&out, "<hidden>").into_owned();
    out = rx(&PORT, r"(?i)((?:\d{1,3}\.){3}\d{1,3}|localhost|\[::1\]):\d{1,5}").replace_all(&out, "$1:<port>").into_owned();
    out = rx(&WORD, r"(?i)\b(port|token|key|password|secret)(\s*[=:]?\s*)\S+").replace_all(&out, "$1$2<hidden>").into_owned();
    out
}

/// Ende des Absturzprotokolls, maskiert (Plattenzugriff: nur im Hilfsthread).
pub fn crash_tail(p: &Places) -> Value {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(p.data.join("crash.log")) else { return Value::Null };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(32 * 1024)));
    let mut buf = Vec::new();
    if f.take(32 * 1024).read_to_end(&mut buf).is_err() {
        return Value::Null;
    }
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    json!(lines[lines.len().saturating_sub(CRASH_LINES)..].iter().map(|l| crate::mcp::short(&mask(l, p), 400)).collect::<Vec<_>>())
}

/// Teile von `health_check`, die auf die Platte zugreifen (Hilfsthread). Der letzte Wert ist der Zeitpunkt des Endes – die
/// Oberfläche misst daran ihre eigene Verzögerung.
pub fn disk_checks(data: &Path) -> (Value, Value, Instant) {
    let name = data.join(format!(".health-{}.tmp", std::process::id()));
    let written = std::fs::OpenOptions::new().write(true).create_new(true).open(&name).and_then(|mut f| std::io::Write::write_all(&mut f, b"ok"));
    let exists = matches!(&written, Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists);
    let _ = std::fs::remove_file(&name);
    let folder = json!({"ok": written.is_ok() || exists});
    let free = crate::platform::fs::free_space(data);
    (folder, disk_json(free), Instant::now())
}

fn disk_json(free: Option<u64>) -> Value {
    json!({"ok": free.is_none_or(|f| f >= LOW_SPACE), "free_bytes": free})
}

/// Ergebnis von `health_check` zusammensetzen; `ok` = alle Teile sind in Ordnung.
pub fn health(parts: Vec<(&str, Value)>) -> Value {
    let ok = parts.iter().all(|(_, v)| v["ok"] != json!(false));
    let mut o = serde_json::Map::new();
    o.insert("ok".into(), json!(ok));
    for (k, v) in parts {
        o.insert(k.into(), v);
    }
    Value::Object(o)
}

/// Verzögerung der Oberfläche als Teil von `health_check`.
pub fn ui_part(delay: Duration) -> Value {
    json!({"ok": delay < Duration::from_millis(1000), "delay_ms": delay.as_millis() as u64})
}

/// `wsl_status` (Hilfsthread). `probe` startet einen Befehl in der Distribution und damit womöglich die VM.
pub fn wsl_status(probe: Option<Option<String>>) -> Result<Value, (String, String)> {
    if !cfg!(windows) {
        return Ok(json!({"available": false, "distros": [], "default": null}));
    }
    let Some((names, default)) = crate::wsl::distros_and_default() else {
        return Ok(json!({"available": false, "distros": [], "default": null}));
    };
    let running = crate::wsl::running_distros().unwrap_or_default();
    let list: Vec<Value> = names.iter().map(|n| json!({"name": n, "running": running.contains(n), "default": default.as_ref() == Some(n)})).collect();
    let mut v = json!({"available": true, "distros": list, "default": default});
    if let Some(want) = probe {
        let d = probe_target(want.as_deref(), &names, default.as_deref())?;
        let start = Instant::now();
        let ok = crate::wsl::answers(&d);
        v["probe"] = json!({"distro": d, "ok": ok, "ms": start.elapsed().as_millis() as u64});
    }
    Ok(v)
}

/// Welche Distribution geprüft wird: nur eine installierte, genau benannt.
fn probe_target(want: Option<&str>, names: &[String], default: Option<&str>) -> Result<String, (String, String)> {
    let t = crate::state::t;
    match want.map(str::trim).filter(|s| !s.is_empty()) {
        Some(w) => names.iter().find(|n| n.as_str() == w).cloned().ok_or_else(|| ("not_found".to_string(), t("Diese Distribution ist nicht installiert (siehe distros).", "This distribution is not installed (see distros).").to_string())),
        None => default.map(str::to_string).or_else(|| names.first().cloned()).ok_or_else(|| ("not_found".to_string(), t("Keine WSL-Distribution installiert.", "No WSL distribution is installed.").to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places() -> Places<'static> {
        Places { data: Path::new(r"D:\Apps\Paneldeck\paneldeck-data"), exe: Path::new(r"D:\Apps\Paneldeck\paneldeck.exe"), home: Some(r"C:\Users\Jane Doe".into()) }
    }

    #[test]
    fn known_folders_get_names_and_everything_else_is_hidden() {
        let m = |s: &str| mask(s, &places());
        assert_eq!(m(r"open D:\Apps\Paneldeck\paneldeck-data\state.json"), r"open <data>\state.json");
        assert_eq!(m("open d:/apps/paneldeck/PANELDECK-DATA/x"), "open <data>/x");
        assert_eq!(m(r"C:\Users\Jane Doe\.claude"), r"<home>\.claude");
        assert_eq!(m(r"exe D:\Apps\Paneldeck\paneldeck.exe"), "exe <exe>");
        for secret in [
            r"at E:\Clients\Secret Corp\main.rs",
            r"\\server\Secret\x",
            "\"/home/Secret/x\"",
            "listening on 127.0.0.1:Secret 127.0.0.1:49231",
            "token=Secret",
            "Port 49231",
            "deadbeefdeadbeefdeadbeefdeadbeef",
        ] {
            let out = m(secret);
            let want_gone = if secret.contains("token") || !secret.contains("listening") { vec!["Secret", "49231", "deadbeef"] } else { vec!["49231"] };
            for g in want_gone {
                assert!(!out.contains(g), "{secret} → {out}");
            }
        }
        // Quelltext-Stellen bleiben lesbar
        assert_eq!(m(r"panicked at src\app\mod.rs:120:5: index out of bounds"), r"panicked at src\app\mod.rs:120:5: index out of bounds");
    }

    #[test]
    fn the_crash_log_is_shortened_and_masked() {
        let dir = std::env::temp_dir().join(format!("pd-diag-462-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = Places { data: &dir, exe: Path::new("/x/paneldeck"), home: None };
        assert!(crash_tail(&p).is_null());
        let text: String = (0..50).map(|i| format!("line {i} {}\n", dir.join("a").display())).collect();
        std::fs::write(dir.join("crash.log"), text).unwrap();
        let v = crash_tail(&p);
        let l = v.as_array().unwrap();
        assert!(l.len() == CRASH_LINES && l[0].as_str().unwrap().starts_with("line 30 <data>"), "{v}");
        let (folder, _, _) = disk_checks(&dir);
        assert_eq!(folder["ok"], true);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "keine Reste");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn health_is_ok_only_when_every_part_is() {
        let v = health(vec![("ui", ui_part(Duration::from_millis(12))), ("disk", disk_json(Some(10 * LOW_SPACE)))]);
        assert!(v["ok"] == true && v["ui"]["delay_ms"] == 12);
        assert_eq!(health(vec![("ui", ui_part(Duration::from_secs(3)))])["ok"], false);
        assert_eq!(health(vec![("disk", disk_json(Some(5)))])["ok"], false);
        assert_eq!(disk_json(None)["ok"], true, "unbekannt ist kein Fehler");
    }

    #[test]
    fn only_installed_distributions_are_probed() {
        let names = vec!["Ubuntu".to_string(), "Debian".to_string()];
        assert_eq!(probe_target(None, &names, Some("Debian")).unwrap(), "Debian");
        assert_eq!(probe_target(Some("Ubuntu"), &names, None).unwrap(), "Ubuntu");
        for bad in ["ubuntu", "-x", "Ubuntu; calc"] {
            assert_eq!(probe_target(Some(bad), &names, None).unwrap_err().0, "not_found", "{bad}");
        }
        assert!(probe_target(None, &[], None).is_err());
    }
}
