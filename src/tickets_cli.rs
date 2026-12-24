//! Lese-Kommandozeile für Tickets (#554, I17/B18): `paneldeck tickets search|get|export …`.
//!
//! * Spricht wie `paneldeck mcp` mit der laufenden Instanz (Port und Token aus `ipc.json`) und ruft dieselben Werkzeuge
//!   (`search_tickets`, `get_ticket`, `export_project`) – also dieselben Rechte, Sperren, privaten Regeln und dasselbe
//!   `not_found` ohne Existenz-Orakel wie ein Agent. Nur Lesen: keine anderen Werkzeuge.
//! * Ausgabe: JSON auf stdout. JSON maskiert nur Zeichen unter U+0020; [`escape_terminal`] maskiert zusätzlich alle
//!   übrigen Steuer- und täuschenden Zeichen (DEL, C1 U+0080–U+009F, Bidi-Steuerzeichen …) als `\uXXXX` – also keine
//!   Terminal-Escapes und keine umgedrehte Schrift aus Ticket-Texten; das JSON bedeutet dasselbe. Fehlermeldungen ebenso.
//!   Fehler: Meldung auf stderr, stdout bleibt leer, Exit-Code 1 (Aufruf) bzw. 2 (Kommandozeile).
//! * `export --out <datei>` überschreibt eine vorhandene Datei nur mit `--force`.
//! * `export_project` und `search_tickets {filter}` kommen aus Teil A von #554; `export` gibt die Tickets mit derselben
//!   Import-Herkunft aus wie `get_ticket`. Kennt eine ältere laufende Instanz `export_project` nicht, kommt `not_supported`.

use crate::state::Lang;
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;

/// `export`: Tickets je Seite (größte Seite von `export_project`) und Obergrenze der Seiten (Schutz vor Endlosschleifen).
const EXPORT_PAGE: i64 = 100;
const MAX_EXPORT_PAGES: i64 = 10_000;

/// Was aufgerufen wird.
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Search { project: String, query: Option<String>, filter: Option<String> },
    Get { key: String, history: bool },
    Export { project: String, out: Option<PathBuf>, force: bool },
    Help,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Opts {
    pub cmd: Cmd,
    pub data_dir: Option<String>,
    pub profile: Option<String>,
    pub lang: Option<Lang>,
}

/// Fehler der Kommandozeile (Exit-Code 2).
#[derive(Debug, Clone, PartialEq)]
pub enum UsageError {
    NoCommand,
    UnknownCommand(String),
    Missing(&'static str),
    MissingValue(String),
    Unknown(String),
    BadLang(String),
    NotFor(String, &'static str),
}

impl UsageError {
    pub fn message(&self, l: Lang) -> String {
        let body = match self {
            UsageError::NoCommand => l.t("Es fehlt der Befehl: search, get oder export.", "The command is missing: search, get or export.").to_string(),
            UsageError::UnknownCommand(c) => format!("{} {c}", l.t("Unbekannter Befehl (search, get oder export):", "Unknown command (search, get or export):")),
            UsageError::Missing(what) => format!("{} {what}", l.t("Es fehlt:", "Missing:")),
            UsageError::MissingValue(o) => format!("{} {o}", l.t("Wert fehlt für", "Missing value for")),
            UsageError::Unknown(o) => format!("{} {o}", l.t("Unbekannte Angabe:", "Unknown argument:")),
            UsageError::BadLang(v) => format!("{} {v} (en, de)", l.t("Unbekannte Sprache:", "Unknown language:")),
            UsageError::NotFor(o, c) => format!("{o} {} {c}", l.t("gibt es nicht bei", "does not apply to")),
        };
        format!("Paneldeck: {body}\n{}", l.t("Hilfe: paneldeck tickets --help", "Help: paneldeck tickets --help"))
    }
}

/// Zerlegt die Argumente nach `tickets` (ohne Programmname und `tickets`).
pub fn parse(args: &[String]) -> Result<Opts, UsageError> {
    let mut it = args.iter().peekable();
    let mut o = Opts { cmd: Cmd::Help, data_dir: None, profile: None, lang: None };
    let sub = match it.next().map(|s| s.as_str()) {
        None => return Err(UsageError::NoCommand),
        Some("--help" | "-h" | "-?" | "/?") => return Ok(o),
        Some("search") => "search",
        Some("get") => "get",
        Some("export") => "export",
        Some(other) => return Err(UsageError::UnknownCommand(other.to_string())),
    };
    let (mut project, mut query, mut filter, mut key, mut out) = (None, None, None, None, None);
    let (mut history, mut force, mut help) = (false, false, false);
    while let Some(a) = it.next() {
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n.to_string(), Some(v.to_string())),
            _ => (a.clone(), None),
        };
        let mut value = |n: &str| -> Result<String, UsageError> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => it.next().cloned().filter(|v| !v.starts_with("--")).ok_or_else(|| UsageError::MissingValue(n.to_string())),
            }
        };
        let only = |c: &'static str| if sub == c { Ok(()) } else { Err(UsageError::NotFor(name.clone(), sub)) };
        match name.as_str() {
            "--project" => {
                if sub == "get" {
                    return Err(UsageError::NotFor(name.clone(), "get"));
                }
                project = Some(value("--project")?);
            }
            "--query" => {
                only("search")?;
                query = Some(value("--query")?);
            }
            "--filter" => {
                only("search")?;
                filter = Some(value("--filter")?);
            }
            "--out" => {
                only("export")?;
                out = Some(PathBuf::from(value("--out")?));
            }
            "--force" => {
                only("export")?;
                force = true;
            }
            "--history" => {
                only("get")?;
                history = true;
            }
            // JSON ist die einzige Ausgabe; `--json` darf trotzdem dastehen (wie in der Beschreibung des Befehls).
            "--json" => {}
            "--data-dir" => o.data_dir = Some(value("--data-dir")?),
            "--profile" => o.profile = Some(value("--profile")?),
            "--lang" => {
                let v = value("--lang")?;
                o.lang = Some(match v.to_ascii_lowercase().as_str() {
                    "en" => Lang::En,
                    "de" => Lang::De,
                    _ => return Err(UsageError::BadLang(v)),
                });
            }
            "--help" | "-h" | "-?" | "/?" => help = true,
            s if sub == "get" && !s.starts_with('-') && key.is_none() => key = Some(s.to_string()),
            _ => return Err(UsageError::Unknown(a.clone())),
        }
    }
    if help {
        return Ok(o);
    }
    o.cmd = match sub {
        "search" => Cmd::Search { project: project.ok_or(UsageError::Missing("--project <KEY>"))?, query, filter },
        "get" => Cmd::Get { key: key.ok_or(UsageError::Missing("<KEY-N>"))?, history },
        _ => Cmd::Export { project: project.ok_or(UsageError::Missing("--project <KEY>"))?, out, force },
    };
    Ok(o)
}

/// Werkzeug und Argumente für die laufende Instanz.
pub fn tool_call(cmd: &Cmd) -> Option<(&'static str, Value)> {
    match cmd {
        Cmd::Search { project, query, filter } => {
            let mut a = json!({"project": project});
            if let Some(q) = query {
                a["query"] = json!(q);
            }
            if let Some(f) = filter {
                a["filter"] = json!(f);
            }
            Some(("search_tickets", a))
        }
        Cmd::Get { key, history } => Some(("get_ticket", if *history { json!({"ticket": key, "history": true}) } else { json!({"ticket": key}) })),
        Cmd::Export { project, .. } => Some(("export_project", json!({"project": project, "limit": EXPORT_PAGE}))),
        Cmd::Help => None,
    }
}

/// Ein Fehler des Aufrufs: (Code, Meldung). `export_project` unbekannt (ältere Instanz, Teil A fehlt) = `not_supported`.
pub fn map_error(tool: &str, code: &str, message: &str, l: Lang) -> (String, String) {
    let (reason, text) = crate::mcp::errors::split(message);
    let unknown = reason == Some("unknown_tool") || text.starts_with("Unknown tool") || text.starts_with("Unbekanntes Werkzeug");
    if tool == "export_project" && code == "not_found" && unknown {
        return ("not_supported".to_string(), l.t("Die laufende Paneldeck-Instanz kann Projekte noch nicht exportieren (export_project fehlt).", "The running Paneldeck instance cannot export projects yet (export_project is missing).").to_string());
    }
    (code.to_string(), text.to_string())
}

/// Die Zieldatei von `--out` (ohne `--force` nie überschreiben).
fn open_out(path: &PathBuf, force: bool) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true);
    if force {
        o.create(true).truncate(true);
    } else {
        o.create_new(true);
    }
    o.open(path)
}

/// Maskiert Steuer- und täuschende Zeichen ([`crate::commands::names::bad_char`]: DEL, C1, Bidi-Steuerzeichen …) außer dem
/// Zeilenumbruch als `\uXXXX` (über U+FFFF als Ersatzpaar). In JSON stehen sie nur in Zeichenketten, die Bedeutung bleibt.
pub fn escape_terminal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c != '\n' && crate::commands::names::bad_char(c) {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Führt den Befehl gegen den Datenordner `dir` aus. Ok = Text für stdout; Err = (Code, Meldung) für stderr.
pub fn execute(opts: &Opts, dir: &std::path::Path, l: Lang) -> Result<String, (String, String)> {
    let Some((tool, args)) = tool_call(&opts.cmd) else { return Ok(help(l)) };
    if let Cmd::Export { out: Some(p), force: false, .. } = &opts.cmd {
        if p.exists() {
            return Err(("exists".to_string(), format!("{} {} ({})", l.t("Die Datei gibt es schon:", "The file already exists:"), p.display(), l.t("mit --force überschreiben", "use --force to overwrite"))));
        }
    }
    let caller: Option<u64> = std::env::var(crate::hooks::ENV_SESSION).ok().and_then(|s| s.parse().ok());
    let key: Option<String> = std::env::var(crate::hooks::ENV_SESSION_KEY).ok().filter(|k| !k.is_empty());
    let call = |args: &Value| crate::hooks::call_mcp_hub(dir, tool, args, caller, key.as_deref(), None, None).result.map_err(|(code, msg)| map_error(tool, &code, &msg, l));
    let mut v = call(&args)?;
    // `export_project` ist seitenweise (#554 Teil A: `next_page`); die Kommandozeile holt alle Seiten und hängt die Tickets an.
    if tool == "export_project" {
        let mut guard = 0;
        while let Some(next) = v["next_page"].as_i64() {
            guard += 1;
            if guard > MAX_EXPORT_PAGES {
                return Err(("too_large".to_string(), l.t("Zu viele Seiten beim Export", "Too many pages in the export").to_string()));
            }
            let mut a = args.clone();
            a["page"] = json!(next);
            a["limit"] = json!(EXPORT_PAGE);
            let more = call(&a)?;
            if let (Some(all), Some(extra)) = (v["tickets"].as_array().cloned(), more["tickets"].as_array()) {
                let mut all = all;
                all.extend(extra.iter().cloned());
                v["tickets"] = Value::Array(all);
            }
            v["next_page"] = more["next_page"].clone();
        }
        if let Some(o) = v.as_object_mut() {
            o.remove("page");
            o.remove("next_page");
        }
    }
    let text = escape_terminal(&serde_json::to_string_pretty(&v).unwrap_or_else(|_| "null".to_string()));
    match &opts.cmd {
        Cmd::Export { out: Some(p), force, .. } => {
            let mut f = open_out(p, *force).map_err(|e| ("io".to_string(), format!("{} {}: {e}", l.t("Datei lässt sich nicht schreiben:", "Cannot write the file:"), p.display())))?;
            f.write_all(text.as_bytes()).and_then(|_| f.write_all(b"\n")).map_err(|e| ("io".to_string(), format!("{}: {e}", p.display())))?;
            Ok(serde_json::to_string_pretty(&json!({"written": p.display().to_string(), "bytes": text.len() + 1})).unwrap_or_default())
        }
        _ => Ok(text),
    }
}

/// `paneldeck tickets …` (Argumente samt Programmname): Exit-Code.
pub fn run(all: &[String]) -> i32 {
    let rest: Vec<String> = all.iter().skip(2).cloned().collect();
    let fallback = crate::cli::scan_lang(all).unwrap_or(Lang::En);
    let opts = match parse(&rest) {
        Ok(o) => o,
        Err(e) => {
            crate::platform::console::error_plain(&e.message(fallback));
            return 2;
        }
    };
    if opts.cmd == Cmd::Help {
        let l = opts.lang.unwrap_or(fallback);
        crate::platform::console::print_plain(&help(l));
        return 0;
    }
    // Datenordner wie die Brücke (`mcp --data-dir/--profile`, sonst Terminal des Hubs, sonst die übliche Suche).
    let mut bridge = vec!["paneldeck".to_string(), "mcp".to_string()];
    for (k, v) in [("--data-dir", &opts.data_dir), ("--profile", &opts.profile)] {
        if let Some(v) = v {
            bridge.push(k.to_string());
            bridge.push(v.clone());
        }
    }
    match crate::cli::parse(&bridge, &crate::cli::abs_from_cwd, &crate::cli::fs_kind) {
        Ok(c) => crate::cli::set(c),
        Err(e) => {
            crate::platform::console::error_plain(&e.message(opts.lang.unwrap_or(fallback)));
            return 2;
        }
    }
    let dir = match crate::paths::bridge_dir(crate::cli::get()) {
        Ok(d) => d,
        Err(e) => {
            crate::platform::console::error_plain(&format!("Paneldeck: {}", e.message(opts.lang.unwrap_or(fallback))));
            return 1;
        }
    };
    match opts.lang {
        Some(l) => crate::state::set_lang(l),
        None => crate::state::init_lang_from_disk(&dir),
    }
    let l = crate::state::lang();
    match execute(&opts, &dir, l) {
        Ok(text) => {
            crate::platform::console::print_plain(&text);
            0
        }
        Err((code, msg)) => {
            crate::platform::console::error_plain(&escape_terminal(&format!("Paneldeck: {code}: {msg}")));
            1
        }
    }
}

pub fn help(l: Lang) -> String {
    match l {
        Lang::En => HELP_EN.to_string(),
        Lang::De => HELP_DE.to_string(),
    }
}

const HELP_EN: &str = "Usage:
  paneldeck tickets search --project <KEY> [--query \"<JQL>\"] [--filter <name>] [--json]
  paneldeck tickets get <KEY-N> [--history] [--json]
  paneldeck tickets export --project <KEY> [--out <file> [--force]] [--json]
  Common options: [--data-dir <folder>] [--profile <name>] [--lang en|de]

Reads tickets from the running Paneldeck and prints JSON on stdout. It talks to the
instance like `paneldeck mcp` and counts as an agent: the agent interface must be on
(Settings > Agents > Access, at least Read), locked projects and private tickets stay
hidden exactly as for agents. It only reads; nothing is changed.

  search   Search tickets of a project; --query takes the JQL-like query of the
           search tab, --filter the name of a saved filter.
  get      One ticket with fields, comments, links and time; --history adds the whole
           history (first page of 50 entries).
  export   The whole project as JSON; --out writes it to a file instead of stdout
           (an existing file is only overwritten with --force).

Errors go to stderr; stdout stays empty. Exit codes: 0 = ok, 1 = error (Paneldeck not
running, agent interface off, not found …), 2 = invalid command line.
";

const HELP_DE: &str = "Aufruf:
  paneldeck tickets search --project <KEY> [--query \"<JQL>\"] [--filter <name>] [--json]
  paneldeck tickets get <KEY-N> [--history] [--json]
  paneldeck tickets export --project <KEY> [--out <datei> [--force]] [--json]
  Gemeinsame Optionen: [--data-dir <ordner>] [--profile <name>] [--lang en|de]

Liest Tickets aus dem laufenden Paneldeck und gibt JSON auf stdout aus. Spricht mit der
Instanz wie `paneldeck mcp` und zählt als Agent: Die Agenten-Schnittstelle muss an sein
(Einstellungen > Agenten > Zugriff, mindestens Lesen), gesperrte Projekte und private
Tickets bleiben genau wie für Agenten unsichtbar. Es wird nur gelesen, nichts geändert.

  search   Tickets eines Projekts suchen; --query nimmt die JQL-artige Abfrage der
           Suche, --filter den Namen eines gespeicherten Filters.
  get      Ein Ticket mit Feldern, Kommentaren, Verknüpfungen und Zeiten; --history
           liefert dazu den ganzen Verlauf (erste Seite mit 50 Einträgen).
  export   Das ganze Projekt als JSON; --out schreibt es in eine Datei statt auf stdout
           (eine vorhandene Datei wird nur mit --force überschrieben).

Fehler stehen auf stderr; stdout bleibt dann leer. Exit-Codes: 0 = ok, 1 = Fehler
(Paneldeck läuft nicht, Agenten-Schnittstelle aus, nicht gefunden …), 2 = ungültige
Kommandozeile.
";

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Result<Opts, UsageError> {
        parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn parses_the_three_commands() {
        let o = p(&["search", "--project", "PAN", "--query", "status = Done", "--json"]).unwrap();
        assert_eq!(o.cmd, Cmd::Search { project: "PAN".into(), query: Some("status = Done".into()), filter: None });
        let o = p(&["search", "--project=PAN", "--filter", "Mine"]).unwrap();
        assert_eq!(o.cmd, Cmd::Search { project: "PAN".into(), query: None, filter: Some("Mine".into()) });
        assert_eq!(p(&["get", "PAN-3", "--history"]).unwrap().cmd, Cmd::Get { key: "PAN-3".into(), history: true });
        let o = p(&["export", "--project", "PAN", "--out", "x.json", "--force", "--data-dir", "D:\\d", "--lang", "de"]).unwrap();
        assert_eq!(o.cmd, Cmd::Export { project: "PAN".into(), out: Some(PathBuf::from("x.json")), force: true });
        assert_eq!((o.data_dir.as_deref(), o.lang), (Some("D:\\d"), Some(Lang::De)));
        assert_eq!(p(&["--help"]).unwrap().cmd, Cmd::Help);
        assert_eq!(p(&["get", "--help"]).unwrap().cmd, Cmd::Help);
    }

    #[test]
    fn usage_errors_are_strict() {
        assert_eq!(p(&[]), Err(UsageError::NoCommand));
        assert_eq!(p(&["delete", "PAN-1"]), Err(UsageError::UnknownCommand("delete".into())));
        assert_eq!(p(&["search"]), Err(UsageError::Missing("--project <KEY>")));
        assert_eq!(p(&["get"]), Err(UsageError::Missing("<KEY-N>")));
        assert_eq!(p(&["search", "--project"]), Err(UsageError::MissingValue("--project".into())));
        assert!(matches!(p(&["get", "PAN-1", "--force"]), Err(UsageError::NotFor(..))));
        assert!(matches!(p(&["search", "--project", "PAN", "--history"]), Err(UsageError::NotFor(..))));
        assert!(matches!(p(&["get", "PAN-1", "PAN-2"]), Err(UsageError::Unknown(_))));
        assert_eq!(p(&["get", "PAN-1", "--lang", "fr"]), Err(UsageError::BadLang("fr".into())));
        for l in [Lang::En, Lang::De] {
            assert!(UsageError::NoCommand.message(l).contains("paneldeck tickets --help"));
        }
    }

    #[test]
    fn only_read_tools_are_called() {
        let cmds = [
            Cmd::Search { project: "P".into(), query: Some("x".into()), filter: Some("f".into()) },
            Cmd::Get { key: "P-1".into(), history: true },
            Cmd::Export { project: "P".into(), out: None, force: false },
        ];
        for c in &cmds {
            let (tool, _) = tool_call(c).unwrap();
            assert_eq!(crate::mcp::tool_level(tool).unwrap_or(crate::mcp::McpLevel::Read), crate::mcp::McpLevel::Read, "{tool}");
        }
        assert_eq!(tool_call(&cmds[1]).unwrap().1, json!({"ticket": "P-1", "history": true}));
    }

    #[test]
    fn a_missing_export_tool_is_not_supported() {
        let msg = crate::mcp::errors::tag("unknown_tool", "Unknown tool");
        assert_eq!(map_error("export_project", "not_found", &msg, Lang::En).0, "not_supported");
        assert_eq!(map_error("export_project", "not_found", "Unbekanntes Werkzeug", Lang::De).0, "not_supported");
        assert_eq!(map_error("export_project", "not_found", "There is no project “X”", Lang::En).0, "not_found");
        assert_eq!(map_error("get_ticket", "not_found", "There is no ticket", Lang::En), ("not_found".to_string(), "There is no ticket".to_string()));
        assert_eq!(map_error("get_ticket", "mcp_disabled", &crate::mcp::errors::tag("mcp_disabled", "off"), Lang::En).1, "off");
    }

    #[test]
    fn without_a_running_instance_it_fails_cleanly_and_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("pd-tickets-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let o = Opts { cmd: Cmd::Get { key: "PAN-1".into(), history: false }, data_dir: None, profile: None, lang: None };
        assert_eq!(execute(&o, &dir, Lang::En).unwrap_err().0, "hub_not_running");
        let out = dir.join("export.json");
        std::fs::write(&out, "keep").unwrap();
        let o = Opts { cmd: Cmd::Export { project: "PAN".into(), out: Some(out.clone()), force: false }, data_dir: None, profile: None, lang: None };
        assert_eq!(execute(&o, &dir, Lang::En).unwrap_err().0, "exists");
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "keep");
        assert!(open_out(&out, false).is_err() && open_out(&out, true).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn terminal_escapes_and_bidi_controls_are_masked_and_the_json_stays_the_same() {
        // Review #554: serde_json maskiert DEL, C1 (z. B. U+009B = CSI) und Bidi-Steuerzeichen nicht
        let v = json!({"title": "a\u{9b}31mb\u{202e}gpj.exe\u{7f}", "x": "\u{e0041}tag", "ok": "äöü – 😀"});
        let raw = serde_json::to_string_pretty(&v).unwrap();
        let out = escape_terminal(&raw);
        assert!(!out.chars().any(|c| c != '\n' && crate::commands::names::bad_char(c)), "{out}");
        assert!(out.contains("\\u009b") && out.contains("\\u202e") && out.contains("\\u007f") && out.contains("\\udb40\\udc41"), "{out}");
        assert!(out.contains("äöü – 😀"), "gewöhnliche Zeichen bleiben");
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), v);
        assert_eq!(escape_terminal("a\u{1b}[2Jb"), "a\\u001b[2Jb");
    }

    #[test]
    fn help_exists_in_both_languages() {
        assert!(help(Lang::En).contains("paneldeck tickets search") && help(Lang::De).contains("Aufruf"));
    }
}
