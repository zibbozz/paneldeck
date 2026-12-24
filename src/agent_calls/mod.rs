//! Agenten-Schnittstelle, Welle 3 (#462, ab 3.18.0): Werkzeuge und Regeln, die für alle Aufrufe gelten. Kennt kein egui;
//! die Ausführung in der UI-Schleife steht in `app/mcp/wave3.rs`.
//!
//! * [`respath`]: `resolve_path` (Windows, WSL, Linux, Git Bash).
//! * [`diag`]: `collect_diagnostics`, `health_check`, `wsl_status`.
//! * [`aliases`]: Zweitnamen und Werte als Text → Form des Schemas, vor allen Prüfungen.
//! * [`paging`], [`idem`], [`confirm`], [`limits`]: Seiten, `idempotency_key`, Bestätigungen, Grenzen und Not-Aus.
//!
//! Der **Umschlag** ([`open`]) sind Felder, die jeder passende Aufruf zusätzlich annimmt und die kein Werkzeug sieht.

pub mod aliases;
pub mod confirm;
pub mod diag;
pub mod idem;
pub mod limits;
pub mod paging;
pub mod respath;

use crate::layouts;
use crate::mcp::{McpLevel, ToolDef};
use serde_json::{json, Value};

/// Namen aller Werkzeuge dieses Moduls.
pub const TOOLS: &[&str] = &[respath::NAME, layouts::LIST, layouts::SAVE, layouts::APPLY, diag::COLLECT, diag::HEALTH, diag::WSL, confirm::NAME];

/// Höchstens so viele Befehle in einem `run_command` (`commands`).
pub const MAX_COMMANDS: usize = 20;
/// Werkzeuge außerhalb der Tickets mit `dry_run`.
const EDITOR_DRY_RUN: [&str; 3] = ["editor_edit", "find_replace", "format_file"];

/// Kann ein Aufruf dieses Werkzeugs etwas ändern (in irgendeiner Form)?
fn may_write(name: &str) -> bool {
    name == crate::commands::RUN_TOOL || EDITOR_DRY_RUN.contains(&name) || crate::mcp::tool_level(name).is_some_and(|l| l >= McpLevel::Control)
}

fn has_dry_run(name: &str) -> bool {
    EDITOR_DRY_RUN.contains(&name) || crate::planning::agent::DRY_RUN.contains(&name)
}

/// Schema eines Werkzeugs für externe Agenten: Kurznamen (`mcp::handle_schema`) und die Felder des Umschlags. Chats
/// bekommen das kürzere Schema aus `mcp::tools()`.
pub fn external_schema(name: &str, schema: Value) -> Value {
    let mut s = crate::mcp::handle_schema(schema);
    let write = may_write(name);
    if let Some(p) = s.get_mut("properties").and_then(Value::as_object_mut) {
        if write {
            p.entry(idem::PARAM).or_insert_with(|| json!({"type": "string", "description": "Optional, 1-64 characters: repeat the call with the same key and arguments within 10 minutes and it runs only once (the old answer comes back with replayed)"}));
            if name != confirm::NAME {
                p.entry(confirm::PARAM).or_insert_with(|| json!({"type": "string", "description": "From request_confirmation, for exactly this call"}));
            }
        }
        if has_dry_run(name) {
            p.entry("dry_run").or_insert_with(|| json!({"type": "boolean", "description": "Check everything and show what would change, but change nothing (default false)"}));
        }
        if paging::key_of(name).is_some() {
            p.extend(paging_props());
        }
    }
    if name == "run_command" {
        s["properties"]["commands"] = json!({"type": "array", "items": {"type": "string"}, "maxItems": MAX_COMMANDS, "description": "Instead of command: up to 20 commands, run one after another; the answer has results with output and exit code per command. timeout_secs counts for all together"});
        s["properties"]["stop_on_error"] = json!({"type": "boolean", "description": "With commands: stop after the first exit code other than 0 (default true)"});
        if let Some(r) = s.get_mut("required").and_then(Value::as_array_mut) {
            r.retain(|k| k != "command");
        }
    }
    s
}

/// `limit` und `offset` für [`paging::PAGED`].
pub fn paging_props() -> serde_json::Map<String, Value> {
    let v = json!({
        "limit": {"type": "integer", "minimum": 1, "maximum": paging::MAX_LIMIT, "description": "Page size; the answer then has total and next_offset (without it: everything as usual)"},
        "offset": {"type": "integer", "minimum": 0, "description": "Skip this many entries (next_offset of the last page)"}
    });
    v.as_object().cloned().unwrap_or_default()
}

/// Umschlag eines Aufrufs.
#[derive(Debug, Default, PartialEq)]
pub struct Envelope {
    pub key: Option<String>,
    pub confirmation: Option<String>,
    pub page: Option<paging::Page>,
}

impl Envelope {
    pub fn is_plain(&self) -> bool {
        *self == Envelope::default()
    }
}

/// Umschlag abnehmen: (Umschlag, Argumente für das Werkzeug). `dry_run` an einem Werkzeug ohne Vorschau ist ein Fehler –
/// sonst liefe ein Aufruf echt, der nur nachsehen sollte.
pub fn open(tool: &str, args: &Value) -> Result<(Envelope, Value), (String, String)> {
    let mut env = Envelope { page: paging::of_call(tool, args)?, ..Default::default() };
    let mut inner = args.clone();
    let Some(o) = inner.as_object_mut() else { return Ok((env, inner)) };
    if paging::key_of(tool).is_some() {
        paging::PARAMS.iter().for_each(|k| drop(o.remove(*k)));
    }
    if may_write(tool) {
        if let Some(v) = o.remove(idem::PARAM) {
            env.key = idem::key_of(&v)?;
        }
        if tool != confirm::NAME {
            env.confirmation = match o.remove(confirm::PARAM) {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s),
                Some(_) => return Err(confirm::invalid()),
            };
        }
    }
    if !has_dry_run(tool) && o.get("dry_run").is_some_and(|v| !matches!(v, Value::Null | Value::Bool(false))) {
        return Err(("bad_args".into(), crate::state::t("Dieses Werkzeug kennt kein dry_run. Nichts wurde ausgeführt.", "This tool has no dry_run. Nothing was executed.").into()));
    }
    Ok((env, inner))
}


pub fn defs() -> Vec<ToolDef> {
    let mut v = vec![respath::def()];
    v.extend(layouts::defs());
    v.extend(diag::defs());
    v.push(confirm::def());
    v
}

/// Kurzbeschreibung (Deutsch, Englisch) für die Werkzeugliste und den Systemprompt der Chats.
pub fn short_desc(name: &str) -> (&'static str, &'static str) {
    match name {
        respath::NAME => ("Einen Pfad zwischen Windows, WSL, Linux und Git Bash umrechnen.", "Convert a path between Windows, WSL, Linux and Git Bash."),
        layouts::LIST => ("Benannte Layouts des Terminal Hubs auflisten.", "List the named layouts of the terminal hub."),
        layouts::SAVE => ("Die Anordnung der Bereiche eines Fensters unter einem Namen speichern.", "Save how a window's panes are arranged under a name."),
        layouts::APPLY => ("Bereiche wie in einem gespeicherten Layout anordnen (nur vorhandene Sitzungen).", "Arrange panes as in a saved layout (existing sessions only)."),
        diag::COLLECT => ("Angaben für einen Fehlerbericht (maskiert, ohne Pfade, Ports und Token).", "Facts for a bug report (masked, without paths, ports and tokens)."),
        diag::HEALTH => ("Schnelle Prüfung, ob Paneldeck arbeitet.", "Quick check whether Paneldeck works."),
        diag::WSL => ("Installierte und laufende WSL-Distributionen.", "Installed and running WSL distributions."),
        confirm::NAME => ("Den Nutzer vor einem heiklen Schritt um Bestätigung bitten.", "Ask the user to confirm a risky step first."),
        _ => ("", ""),
    }
}

/// Fürs Aufrufprotokoll: nur Kennungen, nie Inhalte.
pub fn log_info(name: &str, args: &serde_json::Value) -> String {
    match name {
        respath::NAME => crate::mcp::short(args["path"].as_str().unwrap_or(""), 120),
        layouts::SAVE => crate::mcp::short(args["name"].as_str().unwrap_or(""), 60),
        confirm::NAME => crate::mcp::short(args["note"].as_str().or(args["tool"].as_str()).unwrap_or(""), 80),
        layouts::APPLY => crate::mcp::short(args["layout"].to_string().trim_matches('"'), 60),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_is_taken_off_before_the_tool_sees_the_arguments() {
        let (e, a) = open("create_ticket", &json!({"title": "x", "idempotency_key": "k", "confirmation_id": "c", "dry_run": true})).unwrap();
        assert_eq!((e.key.as_deref(), e.confirmation.as_deref(), a), (Some("k"), Some("c"), json!({"title": "x", "dry_run": true})));
        let (e, a) = open("list_sessions", &json!({"include_exited": true, "limit": 2})).unwrap();
        assert!(e.page.is_some() && a == json!({"include_exited": true}));
        let (e, a) = open("send_text", &json!({"session": 1, "text": "x"})).unwrap();
        assert!(e.is_plain() && a == json!({"session": 1, "text": "x"}));
        // ein Aufruf, der nur nachsehen sollte, läuft nie echt
        for v in [json!(true), json!("true"), json!(1)] {
            assert_eq!(open("send_text", &json!({"session": 1, "text": "x", "dry_run": v})).unwrap_err().0, "bad_args");
        }
        assert!(open("send_text", &json!({"session": 1, "text": "x", "dry_run": false})).is_ok());
        assert_eq!(open("send_text", &json!({"session": 1, "text": "x", "confirmation_id": 5})).unwrap_err().0, "bad_args");
    }

    /// Jedes Feld, das `open` abnimmt, steht im Schema für externe Agenten – und nur dort, wo es wirkt.
    #[test]
    fn external_schemas_name_the_envelope() {
        for d in crate::mcp::tools() {
            let (name, writes) = (d.name, may_write(d.name));
            let s = external_schema(name, d.schema.clone());
            let has = |k: &str| s["properties"].get(k).is_some();
            assert_eq!(has(idem::PARAM), writes, "{name}");
            assert_eq!(has(confirm::PARAM), writes && name != confirm::NAME, "{name}");
            assert_eq!(has("dry_run"), has_dry_run(name), "{name}");
            if paging::key_of(name).is_some() {
                assert!(has("limit") && has("offset"), "{name}");
            }
            assert_eq!(s["additionalProperties"], d.schema["additionalProperties"], "{name}");
        }
        assert!(crate::planning::agent::DRY_RUN.iter().all(|t| crate::mcp::tool_level(t) == Some(McpLevel::Control)));
        let r = external_schema("run_command", crate::mcp::tools().into_iter().find(|t| t.name == "run_command").unwrap().schema);
        assert!(!r["required"].as_array().unwrap().contains(&json!("command")) && r["required"].as_array().unwrap().contains(&json!("session")), "{r}");
    }

    #[test]
    fn every_tool_has_a_definition_and_a_short_description() {
        let defs = defs();
        assert_eq!(defs.iter().map(|d| d.name).collect::<Vec<_>>(), TOOLS);
        for d in &defs {
            assert_eq!(d.schema["additionalProperties"], false, "{}", d.name);
            for r in d.schema["required"].as_array().unwrap() {
                assert!(d.schema["properties"].get(r.as_str().unwrap()).is_some(), "{}: {r}", d.name);
            }
            let (de, en) = short_desc(d.name);
            assert!(!de.is_empty() && !en.is_empty(), "{}", d.name);
        }
    }
}
