//! Befehls-Schicht der Agenten-Schnittstelle (#527, 3.12.0): Aktionen der Oberfläche als Befehle mit Kennung,
//! Beschreibung, Parameterschema, Mindeststufe und Bereich. Kennt weder egui noch die App; ausgeführt wird in den Bereichen
//! (zuerst das Ticket-Schema: `planning::agent::schema_cmds`).
//!
//! * MCP: `list_app_commands` (Liste mit Suche/Filter und Parameterbeschreibungen) und `run_app_command` (ausführen). Die
//!   Namen sind absichtlich nicht `list_commands`/`run_command`: `run_command` ist seit 1.0 das Shell-Werkzeug (öffentliche
//!   API, bleibt unverändert).
//! * Stufe: [`call_level`] liefert die Stufe des Befehls; der Hub prüft sie gegen die globale Stufe
//!   (`mcp::check_call_level`), der Bereich prüft die Stufe des Projekts (Verwalten nur, wenn das Projekt ausdrücklich auf
//!   Verwalten steht).
//! * **Nie für Agenten** ([`NEVER`], [`is_never`]): eigene Rechte ändern, endgültig löschen, Sicherheitsfunktionen
//!   abschalten, Geheimnisse lesen, App-Einstellungen ändern. Ein Test stellt sicher, dass kein registrierter Befehl
//!   darunter fällt; `run_app_command` lehnt solche Kennungen vor allem anderen mit `forbidden`/`never_for_agents` ab.
//! * **Neuer Bereich** (je Bereich eine Datei, damit parallele Arbeit sich nicht in die Quere kommt):
//!   1. `src/commands/<bereich>.rs` mit `pub const AREA: &str = "<bereich>";` und `pub const COMMANDS: &[Command]`
//!      (Kennung `<bereich>.<gegenstand>.<verb>`, `level`, `expert_only`, `summary` Englisch, `params` mit
//!      [`req`]/[`opt`]/[`opt_null`]);
//!   2. hier `pub mod <bereich>;` und eine Zeile in [`AREAS`];
//!   3. Ausführung im Bereich und eine Zeile in `App::mcp_app_command` (`src/app/mcp.rs`), die den Bereich dorthin leitet;
//!   4. Test im Bereich, dass jeder Befehl eine Ausführung hat (Vorbild `every_ticket_command_is_dispatched` in
//!      `planning::agent::schema_cmds`). Die Tests hier prüfen alle Bereiche: Kennungen eindeutig und wohlgeformt, kein
//!      Befehl unter [`NEVER`], Bereich passt zur Kennung.

use crate::mcp::McpLevel;
use serde_json::{json, Map, Value};

/// MCP-Werkzeug: Befehle auflisten.
pub const LIST_TOOL: &str = "list_app_commands";
/// MCP-Werkzeug: Befehl ausführen.
pub const RUN_TOOL: &str = "run_app_command";

// ---- Bereiche: je Bereich eine Datei `src/commands/<bereich>.rs` mit `AREA` und `COMMANDS`, hier je eine Zeile in `mod`
// und in [`AREAS`]. Parallele Arbeit an verschiedenen Bereichen berührt so nur die eigene Datei und diese zwei Zeilen.
pub mod tickets;
pub mod sessions;
pub mod processes;
pub mod editor;
pub mod knowledge;
pub mod todo;
pub mod calendar;
pub mod ai;
pub mod themes;

/// Gemeinsame Namensprüfung der Bereiche (kein Bereich).
pub mod names;

/// Bereich der Ticket-Befehle (Expertenmodus).
pub const AREA_TICKETS: &str = tickets::AREA;

/// Alle Bereiche: (Bereich, Befehle). Reihenfolge = Reihenfolge in `list_app_commands` und in der Doku (App-Befehle):
/// Tickets, Sitzungsbaum und Prozesse, Editor und Wissen, Todo und Kalender, lokale KI und Themes – Zusammengehöriges
/// steht beieinander.
pub const AREAS: &[(&str, &[Command])] = &[
    (tickets::AREA, tickets::COMMANDS),
    (sessions::AREA, sessions::COMMANDS),
    (processes::AREA, processes::COMMANDS),
    (editor::AREA, editor::COMMANDS),
    (knowledge::AREA, knowledge::COMMANDS),
    (todo::AREA, todo::COMMANDS),
    (calendar::AREA, calendar::COMMANDS),
    (ai::AREA, ai::COMMANDS),
    (themes::AREA, themes::COMMANDS),
    // weitere Bereiche hier eintragen
];

/// Typ eines Parameters (für die Beschreibung und die Vorprüfung).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Int,
    Str,
    Bool,
    IntList,
    Object,
    ObjectList,
    /// Beliebiger JSON-Wert (z. B. Standardwert eines Felds).
    Any,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Int => "integer",
            Kind::Str => "string",
            Kind::Bool => "boolean",
            Kind::IntList => "array of integers",
            Kind::Object => "object",
            Kind::ObjectList => "array of objects",
            Kind::Any => "any JSON value",
        }
    }

    fn matches(self, v: &Value) -> bool {
        match self {
            Kind::Int => v.is_i64(),
            Kind::Str => v.is_string(),
            Kind::Bool => v.is_boolean(),
            Kind::IntList => v.as_array().is_some_and(|a| a.iter().all(Value::is_i64)),
            Kind::Object => v.is_object(),
            Kind::ObjectList => v.as_array().is_some_and(|a| a.iter().all(Value::is_object)),
            Kind::Any => true,
        }
    }
}

/// Ein Parameter eines Befehls.
#[derive(Clone, Copy, Debug)]
pub struct Param {
    pub name: &'static str,
    pub kind: Kind,
    pub required: bool,
    /// `null` erlaubt (z. B. Icon oder Standardwert entfernen).
    pub nullable: bool,
    pub description: &'static str,
}

pub(crate) const fn req(name: &'static str, kind: Kind, description: &'static str) -> Param {
    Param { name, kind, required: true, nullable: false, description }
}

pub(crate) const fn opt(name: &'static str, kind: Kind, description: &'static str) -> Param {
    Param { name, kind, required: false, nullable: false, description }
}

pub(crate) const fn opt_null(name: &'static str, kind: Kind, description: &'static str) -> Param {
    Param { name, kind, required: false, nullable: true, description }
}

/// Ein Befehl.
#[derive(Clone, Copy, Debug)]
pub struct Command {
    pub id: &'static str,
    pub area: &'static str,
    pub level: McpLevel,
    /// Nur im Expertenmodus der Todo-Liste.
    pub expert_only: bool,
    /// Kurzbeschreibung (Englisch, für Agenten – wie die Werkzeugbeschreibungen).
    pub summary: &'static str,
    pub params: &'static [Param],
}

/// Was kein Agent je darf – auch nicht mit Verwalten (#527). Kennungen, die eines dieser Wörter (oder Wortstämme)
/// enthalten, werden nie registriert und nie ausgeführt – auch unbekannte nicht. (Wort, Grund deutsch, Grund englisch)
/// Geprüft wird jedes Teilwort der Kennung als Teilzeichenkette (`autoupdate`, `webhooks`, `api_tokens`); nur die
/// Wörter in [`NEVER_PREFIX_ONLY`] zählen am Wortanfang, auch nach einer Vorsilbe aus [`NEVER_PREFIXES`] (`unlock`).
pub const NEVER: &[(&str, &str, &str)] = &[
    ("settings", "App-Einstellungen ändern", "changing app settings"),
    ("access", "Rechte von Agenten ändern: Stufe, Zugriff je Projekt", "changing agent rights: level, project access"),
    ("level", "Rechte von Agenten ändern: Stufe", "changing agent rights: level"),
    ("grant", "Rechte von Agenten ändern: Zugriff gewähren", "changing agent rights: granting access"),
    ("revoke", "Rechte von Agenten ändern: Zugriff entziehen", "changing agent rights: revoking access"),
    ("elevat", "Rechte erhöhen (Administrator)", "elevating rights (administrator)"),
    ("lock", "Sperren ändern", "changing locks"),
    ("approv", "Freigaberegeln und Freigabe-Fragen", "approval rules and prompts"),
    ("permission", "Freigaberegeln und Berechtigungsmodi", "approval rules and permission modes"),
    ("permit", "Freigaberegeln und Berechtigungsmodi", "approval rules and permission modes"),
    ("private", "Privates setzen oder lesen", "setting or reading private items"),
    ("public", "Sichtbarkeit ändern (privat/öffentlich)", "changing visibility (private/public)"),
    ("visib", "Sichtbarkeit ändern (privat/öffentlich)", "changing visibility (private/public)"),
    ("purge", "endgültig löschen", "deleting permanently"),
    ("permanent", "endgültig löschen", "deleting permanently"),
    ("delete", "löschen (Agenten legen nur Tickets und Kommentare in den Papierkorb, mit dem Schalter des Nutzers)", "deleting (agents only move tickets and comments to the trash with the user's switch)"),
    ("erase", "löschen", "deleting"),
    ("wipe", "löschen", "deleting"),
    ("destroy", "löschen", "deleting"),
    ("trash", "den Papierkorb verwalten (nur der Nutzer)", "managing the trash (only the user)"),
    ("restore", "aus dem Papierkorb wiederherstellen (nur der Nutzer)", "restoring from the trash (only the user)"),
    ("hook", "Hooks abschalten", "switching off hooks"),
    ("admin", "Administrator-Profile", "administrator profiles"),
    ("autostart", "Autostart", "autostart"),
    ("context_menu", "das Explorer-Kontextmenü", "the Explorer context menu"),
    ("installer", "der Installer", "the installer"),
    ("update", "Updates installieren", "installing updates"),
    ("upgrade", "Updates installieren", "installing updates"),
    ("data_dir", "den Datenordner verschieben", "moving the data folder"),
    ("data_folder", "den Datenordner verschieben", "moving the data folder"),
    ("secret", "Geheimnisse lesen", "reading secrets"),
    ("credential", "Zugangsdaten lesen", "reading credentials"),
    ("password", "Passwörter lesen", "reading passwords"),
    ("token", "Tokens lesen", "reading tokens"),
    ("api_key", "API-Schlüssel lesen", "reading API keys"),
    ("env", "Werte von Umgebungsvariablen lesen", "reading values of environment variables"),
    ("signature", "gespeicherte Signaturen", "stored signatures"),
    ("gps", "GPS-Daten", "GPS data"),
];

/// Wörter aus [`NEVER`], die nur am Wortanfang zählen (als Teilzeichenkette träfen sie harmlose Wörter: `clock`,
/// `block`, `inventory`).
const NEVER_PREFIX_ONLY: &[&str] = &["lock", "env"];

/// Vorsilben, nach denen ein Wort aus [`NEVER_PREFIX_ONLY`] trotzdem zählt (`unlock`, `relock`, `autolock`).
const NEVER_PREFIXES: &[&str] = &["un", "re", "dis", "de", "auto", "self", "over"];

/// Teilwörter, die harmlos sind, obwohl sie ein Wort aus [`NEVER`] enthalten (Barrierefreiheit ist kein Zugriffsrecht).
const NEVER_ALLOWED: &[&str] = &["accessibility"];

/// Bereiche und Gegenstände, bei denen `update` immer ein Programm-Update meint (`app.self.update`).
const PROGRAM_WORDS: &[&str] = &["app", "paneldeck", "self", "program", "version", "binary", "system"];

/// Teilwörter der Kennung, gegen die [`NEVER`] geprüft wird: jeder Teil (an `.` getrennt) ganz, ohne `_`/`-` und in
/// seinen Stücken. Ausnahme: das Verb `update` als letzter Teil eines Befehls mit Bereich und Gegenstand
/// (`tickets.type.update` ändert ein Element, kein Programm-Update) – nicht, wenn Bereich oder Gegenstand das Programm
/// selbst meinen ([`PROGRAM_WORDS`]).
fn id_words(id: &str) -> Vec<String> {
    let lower = id.trim().to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('.').collect();
    // #554 A: `tickets.version.update` ändert eine Ticket-Version (Release eines Projekts), kein Programm-Update.
    let ticket_version = |i: usize, p: &str| i == 1 && parts.first() == Some(&tickets::AREA) && p == "version";
    let program = parts.iter().enumerate().take(parts.len().saturating_sub(1)).any(|(i, p)| PROGRAM_WORDS.contains(p) && !ticket_version(i, p));
    let mut words = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        let last = i + 1 == parts.len() && parts.len() >= 3;
        if last && *p == "update" && !program {
            continue;
        }
        words.push(p.to_string());
        words.push(p.replace(['_', '-'], ""));
        words.extend(p.split(['_', '-']).filter(|w| !w.is_empty() && *w != *p).map(str::to_string));
    }
    words.retain(|w| !NEVER_ALLOWED.contains(&w.as_str()));
    words
}

/// Trifft das Teilwort `x` das Wort `w` aus [`NEVER`]?
fn never_hits(x: &str, w: &str) -> bool {
    let w = w.replace('_', "");
    if NEVER_PREFIX_ONLY.contains(&w.as_str()) {
        x.starts_with(&w) || NEVER_PREFIXES.iter().any(|p| x.strip_prefix(p).is_some_and(|r| r.starts_with(&w)))
    } else {
        x.contains(&w)
    }
}

/// Fällt die Kennung unter [`NEVER`]? Liefert den Grund in der Sprache der Oberfläche.
pub fn is_never(id: &str) -> Option<&'static str> {
    let words = id_words(id);
    NEVER.iter().find(|(w, _, _)| words.iter().any(|x| never_hits(x, w))).map(|(_, de, en)| crate::state::t(de, en))
}

/// Alle Befehle aller Bereiche in der Reihenfolge von [`AREAS`].
pub fn all() -> impl Iterator<Item = &'static Command> {
    AREAS.iter().flat_map(|(_, cmds)| cmds.iter())
}

pub fn find(id: &str) -> Option<&'static Command> {
    all().find(|c| c.id == id.trim())
}

/// Stufe eines Aufrufs von `run_app_command` (Befehl aus `args.command`); `None` = kein bekannter Befehl.
pub fn call_level(args: &Value) -> Option<McpLevel> {
    find(args.get("command")?.as_str()?).map(|c| c.level)
}

/// Fehler „Stufe zu niedrig“ für einen Befehl (Hub, globale Stufe).
pub fn level_error(need: McpLevel) -> (String, String) {
    if need >= McpLevel::Manage {
        crate::mcp::errors::er(
            "forbidden",
            "manage_level",
            crate::state::t(
                "Dieser Befehl ändert Struktur und braucht die Stufe „Verwalten“ – global und im Projekt (Einstellungen → Agenten → Zugriff). Nur der Nutzer kann sie setzen.",
                "This command changes structure and needs the level “Manage” – globally and in the project (Settings → Agents → Access). Only the user can set it.",
            ),
        )
    } else {
        crate::mcp::errors::er(
            "forbidden",
            "level",
            crate::state::t("Die Stufe reicht für diesen Befehl nicht (Einstellungen → Agenten → Zugriff).", "The level is too low for this command (Settings → Agents → Access)."),
        )
    }
}

fn level_name(l: McpLevel) -> &'static str {
    l.as_str()
}

fn param_json(p: &Param) -> Value {
    json!({"name": p.name, "type": p.kind.as_str(), "required": p.required, "nullable": p.nullable, "description": p.description})
}

/// Antwort von `list_app_commands`. `global` = globale Stufe des Agenten, `expert` = Expertenmodus an.
pub fn list(args: &Value, global: McpLevel, expert: bool) -> Result<Value, (String, String)> {
    let bad = |de: String, en: String| crate::mcp::errors::er("bad_args", "bad_args", if crate::state::lang() == crate::state::Lang::De { de } else { en });
    let Some(m) = args.as_object() else {
        return Err(bad("arguments muss ein Objekt sein".into(), "arguments must be an object".into()));
    };
    const ALLOWED: [&str; 4] = ["query", "area", "level", "include_params"];
    if let Some(k) = m.keys().find(|k| !ALLOWED.contains(&k.as_str())) {
        return Err(bad(format!("Unbekannter Parameter „{k}“ (erlaubt: {})", ALLOWED.join(", ")), format!("Unknown parameter “{k}” (allowed: {})", ALLOWED.join(", "))));
    }
    let text = |k: &str| -> Result<Option<String>, (String, String)> {
        match m.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.chars().count() <= 200 => Ok(Some(s.trim().to_lowercase())),
            Some(_) => Err(bad(format!("{k} muss ein Text sein (höchstens 200 Zeichen)"), format!("{k} must be a string (at most 200 characters)"))),
        }
    };
    let query = text("query")?;
    let area = text("area")?;
    let max = match text("level")?.as_deref() {
        None => None,
        Some("read") => Some(McpLevel::Read),
        Some("control") => Some(McpLevel::Control),
        Some("manage") => Some(McpLevel::Manage),
        Some(o) => return Err(bad(format!("level „{o}“ gibt es nicht (read, control, manage)"), format!("There is no level “{o}” (read, control, manage)"))),
    };
    let params = match m.get("include_params") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad("include_params muss true oder false sein".into(), "include_params must be true or false".into())),
    };
    let words: Vec<String> = query.as_deref().unwrap_or("").split_whitespace().map(str::to_string).collect();
    let list: Vec<Value> = all()
        .filter(|c| area.as_deref().is_none_or(|a| c.area == a))
        .filter(|c| max.is_none_or(|l| c.level <= l))
        .filter(|c| {
            let hay = format!("{} {}", c.id, c.summary).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|c| {
            let mut o = Map::new();
            o.insert("id".into(), json!(c.id));
            o.insert("area".into(), json!(c.area));
            o.insert("level".into(), json!(level_name(c.level)));
            o.insert("expert_only".into(), json!(c.expert_only));
            o.insert("available".into(), json!(c.level <= global && (!c.expert_only || expert) && !(todo::simple_only(c) && expert)));
            o.insert("summary".into(), json!(c.summary));
            if params {
                o.insert("params".into(), Value::Array(c.params.iter().map(param_json).collect()));
            }
            Value::Object(o)
        })
        .collect();
    let areas: Vec<&str> = AREAS.iter().map(|(a, _)| *a).collect();
    Ok(json!({
        "commands": list,
        "total": all().count(),
        "areas": areas,
        "your_level": level_name(global),
        "mode": if expert { "expert" } else { "simple" },
        "never_for_agents": NEVER.iter().map(|(_, de, en)| crate::state::t(de, en)).fold(Vec::<&str>::new(), |mut v, w| { if !v.contains(&w) { v.push(w); } v }),
        "note": crate::state::t(
            "Einen Befehl führt run_app_command {\"command\": \"<Kennung>\", \"args\": {...}} aus. Die Stufe des Zielprojekts gilt trotzdem: Befehle mit Stufe manage brauchen dort Verwalten (nur der Nutzer setzt es).",
            "Run a command with run_app_command {\"command\": \"<id>\", \"args\": {...}}. The level of the target project still applies: manage commands need Manage in that project (only the user sets it).",
        ),
    }))
}

/// Was `run_app_command` ausführt: der Befehl und seine (vorgeprüften) Parameter.
#[derive(Debug)]
pub struct Call {
    pub command: &'static Command,
    pub args: Value,
}

/// `run_app_command` vorprüfen (rein): `command` vorhanden, nie für Agenten, bekannt, Modus, Parameter (unbekannt,
/// fehlend, Typ). Fehler mit Code und Grund wie überall (`mcp::errors::er`).
pub fn resolve(args: &Value, expert: bool) -> Result<Call, (String, String)> {
    use crate::state::t;
    let bad = |reason: &str, msg: String| crate::mcp::errors::er("bad_args", reason, msg);
    let Some(m) = args.as_object() else {
        return Err(bad("bad_args", t("arguments muss ein Objekt sein", "arguments must be an object").into()));
    };
    if let Some(k) = m.keys().find(|k| !["command", "args"].contains(&k.as_str())) {
        let de = crate::state::lang() == crate::state::Lang::De;
        return Err(bad("bad_args", if de { format!("Unbekannter Parameter „{k}“ (erlaubt: command, args)") } else { format!("Unknown parameter “{k}” (allowed: command, args)") }));
    }
    let Some(id) = m.get("command").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty() && s.len() <= 200) else {
        return Err(bad("bad_args", t("command fehlt (Kennung aus list_app_commands)", "command is missing (an id from list_app_commands)").into()));
    };
    if let Some(why) = is_never(id) {
        let de = crate::state::lang() == crate::state::Lang::De;
        return Err(crate::mcp::errors::er(
            "forbidden",
            "never_for_agents",
            if de { format!("Das dürfen Agenten nie, auch nicht mit Verwalten ({why}). Nur der Nutzer kann es in Paneldeck tun.") } else { format!("Agents may never do this, not even with Manage ({why}). Only the user can do it in Paneldeck.") },
        ));
    }
    let Some(cmd) = find(id) else {
        let de = crate::state::lang() == crate::state::Lang::De;
        let near: Vec<&str> = all().filter(|c| id.split('.').any(|w| !w.is_empty() && c.id.contains(w))).map(|c| c.id).take(8).collect();
        return Err(crate::mcp::errors::er(
            "not_found",
            "unknown_command",
            if de { format!("Unbekannter Befehl „{}“ (list_app_commands listet alle; ähnlich: {})", crate::mcp::short(id, 64), near.join(", ")) } else { format!("Unknown command “{}” (list_app_commands lists them; similar: {})", crate::mcp::short(id, 64), near.join(", ")) },
        ));
    };
    if cmd.expert_only && !expert {
        return Err(crate::mcp::errors::er(
            "wrong_mode",
            "expert_mode_off",
            t(
                "Dieser Befehl gibt es nur im Expertenmodus der Todo-Liste (nur der Nutzer schaltet ihn ein).",
                "This command exists only in the to-do expert mode (only the user switches it on).",
            ),
        ));
    }
    // Todo-Liste (#527): ändernde Befehle der einfachen Liste gibt es nur im einfachen Modus (wie `add_todo`).
    if todo::simple_only(cmd) && expert {
        return Err(crate::mcp::errors::er(
            "wrong_mode",
            "expert_mode_on",
            t(
                "Der Expertenmodus ist an: Die einfache Todo-Liste ist für Agenten nur lesbar. Hier gelten die Ticket-Werkzeuge und -Befehle (tickets.*).",
                "Expert mode is on: the simple to-do list is read-only for agents. Use the ticket tools and commands (tickets.*) here.",
            ),
        ));
    }
    let params = match m.get("args") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(v @ Value::Object(_)) => v.clone(),
        Some(_) => return Err(bad("bad_args", t("args muss ein Objekt sein", "args must be an object").into())),
    };
    check_params(cmd, &params)?;
    Ok(Call { command: cmd, args: params })
}

/// Parameter gegen das Schema des Befehls prüfen: nur bekannte, Pflicht vorhanden, Typ passt (`null` nur, wo erlaubt).
pub fn check_params(cmd: &Command, params: &Value) -> Result<(), (String, String)> {
    let de = crate::state::lang() == crate::state::Lang::De;
    let bad = |de_msg: String, en_msg: String| crate::mcp::errors::er("bad_args", "bad_args", if de { de_msg } else { en_msg });
    let Some(m) = params.as_object() else {
        return Err(bad("args muss ein Objekt sein".into(), "args must be an object".into()));
    };
    let names: Vec<&str> = cmd.params.iter().map(|p| p.name).collect();
    if let Some(k) = m.keys().find(|k| !names.contains(&k.as_str())) {
        return Err(bad(format!("{}: unbekannter Parameter „{k}“ (erlaubt: {})", cmd.id, names.join(", ")), format!("{}: unknown parameter “{k}” (allowed: {})", cmd.id, names.join(", "))));
    }
    for p in cmd.params {
        match m.get(p.name) {
            None if p.required => return Err(bad(format!("{}: {} fehlt ({})", cmd.id, p.name, p.kind.as_str()), format!("{}: {} is missing ({})", cmd.id, p.name, p.kind.as_str()))),
            None => {}
            Some(Value::Null) if p.nullable && !p.required => {}
            Some(v) if !p.kind.matches(v) => return Err(bad(format!("{}: {} muss {} sein", cmd.id, p.name, p.kind.as_str()), format!("{}: {} must be {}", cmd.id, p.name, p.kind.as_str()))),
            Some(_) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_reasons_are_in_both_languages() {
        for (w, de, en) in NEVER {
            assert!(!w.is_empty() && !de.is_empty() && !en.is_empty() && de != en, "{w}");
            assert!(!en.chars().any(|c| "äöüÄÖÜß„".contains(c)), "{w}: {en}");
        }
    }

    #[test]
    fn ids_are_unique_well_formed_and_never_forbidden() {
        let mut seen = std::collections::HashSet::new();
        let areas: Vec<&str> = AREAS.iter().map(|(a, _)| *a).collect();
        assert!(areas.iter().enumerate().all(|(i, a)| !areas[..i].contains(a)), "Bereich doppelt: {areas:?}");
        for (area, cmds) in AREAS {
            assert!(cmds.iter().all(|c| c.area == *area), "Bereich {area}: falsches area-Feld");
        }
        for c in all() {
            assert!(seen.insert(c.id), "doppelt: {}", c.id);
            assert!(c.id.starts_with(&format!("{}.", c.area)), "{}", c.id);
            assert!(c.id.chars().all(|ch| ch.is_ascii_lowercase() || ch == '.' || ch == '_'), "{}", c.id);
            assert_eq!(is_never(c.id), None, "registrierter Befehl fällt unter NEVER: {}", c.id);
            assert!(c.level > McpLevel::Off, "{}", c.id);
            assert!(!c.summary.is_empty() && c.params.iter().all(|p| !p.description.is_empty()), "{}", c.id);
            let mut pn = std::collections::HashSet::new();
            assert!(c.params.iter().all(|p| pn.insert(p.name)), "Parameter doppelt: {}", c.id);
        }
    }

    #[test]
    fn writes_of_the_ticket_schema_need_manage() {
        // #554 A: Inhalt (Tickets in Sprints verschieben, gespeicherte Filter) auf Steuern, Struktur auf Verwalten.
        const CONTROL: [&str; 4] = ["tickets.sprint.add_tickets", "tickets.sprint.remove_tickets", "tickets.filter.create", "tickets.filter.update"];
        for c in all().filter(|c| c.area == AREA_TICKETS) {
            let reads = c.id.ends_with(".get") || c.id.ends_with(".list");
            let want = if reads {
                McpLevel::Read
            } else if CONTROL.contains(&c.id) {
                McpLevel::Control
            } else {
                McpLevel::Manage
            };
            assert_eq!(c.level, want, "{}", c.id);
            assert!(c.expert_only, "{}", c.id);
        }
    }

    #[test]
    fn forbidden_areas_are_refused_before_anything_else() {
        for id in [
            "settings.set",
            "app.settings.update",
            "access.set_level",
            "tickets.project.set_access",
            "tickets.project.lock",
            "tickets.ticket.set_private",
            "tickets.ticket.delete_permanently",
            "tickets.trash.purge",
            "tickets.trash.restore",
            "hooks.disable",
            "approvals.allow_all",
            "claude.permission_mode",
            "profiles.admin_create",
            "integration.autostart",
            "integration.context_menu",
            "installer.run",
            "updates.install",
            "app.update",
            "data_dir.move",
            "llm.read_secret",
            "secrets.password",
            "mcp.token",
            "session.env_values",
            "pdf.signature_read",
            "images.gps",
            "tickets.status.delete",
        ] {
            assert!(is_never(id).is_some(), "{id}");
            let e = resolve(&json!({"command": id}), true).unwrap_err();
            assert_eq!(e.0, "forbidden", "{id}");
            assert_eq!(crate::mcp::errors::split(&e.1).0, Some("never_for_agents"), "{id}");
        }
        // `update` als Verb am Ende ist kein Programm-Update.
        assert_eq!(is_never("tickets.type.update"), None);
        // #554 A: eine Ticket-Version ändern ist kein Programm-Update – die Programm-Versionen bleiben gesperrt.
        assert_eq!(is_never("tickets.version.update"), None);
        for id in ["app.version.update", "paneldeck.version.update", "version.update", "sessions.version.update", "tickets.app.version.update"] {
            assert!(is_never(id).is_some(), "{id}");
        }
        // #554 A: Löschen der Struktur-Elemente gibt es nie.
        for obj in ["version", "milestone", "sprint", "board", "dashboard", "filter", "work_kind"] {
            let id = format!("tickets.{obj}.delete");
            let e = resolve(&json!({"command": id, "args": {}}), true).unwrap_err();
            assert_eq!((e.0.as_str(), crate::mcp::errors::split(&e.1).0), ("forbidden", Some("never_for_agents")), "{id}");
        }
        assert!(is_never("updates.check").is_some());
    }

    /// Review #544: Synonyme, Teilwörter und un…-Formen fallen ebenfalls unter die Nie-Liste – auch für Kennungen, die es
    /// (noch) nicht gibt.
    #[test]
    fn never_list_catches_synonyms_compounds_and_negations() {
        for id in [
            "sessions.prompt.approve",
            "projects.unlock",
            "tickets.ticket.set_public",
            "tickets.trash.empty",
            "app.autoupdate.set",
            "app.self.update",
            "paneldeck.update",
            "tickets.project.relock",
            "tickets.ticket.visibility",
            "hub.webhooks.off",
            "llm.api_keys",
            "llm.apikey.read",
            "accounts.credentials",
            "agents.grant_access",
            "agents.revoke",
            "profiles.elevate",
            "system.upgrade",
            "tickets.type.erase",
            "tickets.type.wipe",
            "Tickets.Lock.Set",
        ] {
            assert!(is_never(id).is_some(), "{id}");
            let e = resolve(&json!({"command": id}), true).unwrap_err();
            assert_eq!(crate::mcp::errors::split(&e.1).0, Some("never_for_agents"), "{id}");
        }
        // Harmlose Wörter, die ein verbotenes nur enthalten, bleiben erlaubt.
        for id in ["calendar.clock.list", "tickets.link_type.block", "pdf.accessibility.check", "todo.inventory.list", "tickets.workflow.allow_all"] {
            assert_eq!(is_never(id), None, "{id}");
        }
    }

    /// Alle registrierten Befehle gehen weiter durch `resolve` (keiner fällt versehentlich unter die Nie-Liste).
    #[test]
    fn every_registered_command_still_resolves() {
        for c in all() {
            assert_eq!(is_never(c.id), None, "{}", c.id);
            // Ändernde Befehle der einfachen Todo-Liste gehen nur im einfachen Modus.
            if let Err(e) = resolve(&json!({"command": c.id}), !todo::simple_only(c)) {
                assert_ne!(crate::mcp::errors::split(&e.1).0, Some("never_for_agents"), "{}", c.id);
                assert!(matches!(e.0.as_str(), "bad_args"), "{}: {} {}", c.id, e.0, e.1);
            }
        }
    }

    #[test]
    fn resolve_checks_mode_unknown_ids_and_params() {
        let e = resolve(&json!({"command": "tickets.nope"}), true).unwrap_err();
        assert_eq!((e.0.as_str(), crate::mcp::errors::split(&e.1).0), ("not_found", Some("unknown_command")));
        let e = resolve(&json!({"command": "tickets.schema.get", "args": {"project": "PAN"}}), false).unwrap_err();
        assert_eq!(e.0, "wrong_mode");
        assert!(resolve(&json!({"command": "tickets.schema.get", "args": {"project": "PAN"}}), true).is_ok());
        for bad in [
            json!({"command": "tickets.schema.get"}),
            json!({"command": "tickets.schema.get", "args": {"project": 5}}),
            json!({"command": "tickets.schema.get", "args": {"project": "PAN", "x": 1}}),
            json!({"command": "tickets.schema.get", "args": []}),
            json!({"command": "tickets.type.update", "args": {"type": 1, "name": null}}),
            json!({"command": "tickets.type.reorder", "args": {"project": "PAN", "types": [1, "2"]}}),
            json!({"args": {}}),
            json!({"command": "tickets.schema.get", "args": {"project": "PAN"}, "extra": 1}),
        ] {
            assert_eq!(resolve(&bad, true).err().map(|e| e.0), Some("bad_args".to_string()), "{bad}");
        }
        // `null` nur, wo erlaubt (Icon entfernen).
        assert!(resolve(&json!({"command": "tickets.type.update", "args": {"type": 1, "icon": null}}), true).is_ok());
    }

    #[test]
    fn todo_writes_need_simple_mode_reads_work_in_both() {
        let e = resolve(&json!({"command": "todo.card.update", "args": {"card": 1}}), true).unwrap_err();
        assert_eq!((e.0.as_str(), crate::mcp::errors::split(&e.1).0), ("wrong_mode", Some("expert_mode_on")));
        assert!(resolve(&json!({"command": "todo.card.update", "args": {"card": 1}}), false).is_ok());
        assert!(resolve(&json!({"command": "todo.tag.list"}), true).is_ok());
        assert!(resolve(&json!({"command": "todo.tag.list"}), false).is_ok());
        // Kalender und Zeit kennen keinen Modus.
        assert!(resolve(&json!({"command": "calendar.options.get"}), true).is_ok());
        assert!(resolve(&json!({"command": "calendar.options.get"}), false).is_ok());
    }

    #[test]
    fn call_level_follows_the_command() {
        assert_eq!(call_level(&json!({"command": "tickets.schema.get"})), Some(McpLevel::Read));
        assert_eq!(call_level(&json!({"command": "tickets.type.create"})), Some(McpLevel::Manage));
        assert_eq!(call_level(&json!({"command": "nope"})), None);
        assert_eq!(crate::mcp::call_level(RUN_TOOL, &json!({"command": "tickets.type.create"})), Some(McpLevel::Manage));
        assert_eq!(crate::mcp::call_level(RUN_TOOL, &json!({"command": "tickets.schema.get"})), Some(McpLevel::Read));
        assert_eq!(crate::mcp::call_level(RUN_TOOL, &json!({})), Some(McpLevel::Read));
        // Hub: Steuern reicht für Verwalten-Befehle nie.
        let e = crate::mcp::check_call_level(RUN_TOOL, &json!({"command": "tickets.type.create"}), McpLevel::Control).unwrap_err();
        assert_eq!((e.0.as_str(), crate::mcp::errors::split(&e.1).0), ("forbidden", Some("manage_level")));
        assert!(crate::mcp::check_call_level(RUN_TOOL, &json!({"command": "tickets.type.create"}), McpLevel::Manage).is_ok());
        assert!(crate::mcp::check_call_level(RUN_TOOL, &json!({"command": "tickets.schema.get"}), McpLevel::Read).is_ok());
    }

    #[test]
    fn list_filters_and_marks_availability() {
        let all = list(&json!({}), McpLevel::Control, true).unwrap();
        assert_eq!(all["commands"].as_array().unwrap().len(), super::all().count());
        let get = all["commands"].as_array().unwrap().iter().find(|c| c["id"] == "tickets.schema.get").unwrap();
        assert_eq!(get["available"], json!(true));
        let mk = all["commands"].as_array().unwrap().iter().find(|c| c["id"] == "tickets.type.create").unwrap();
        assert_eq!((mk["available"].clone(), mk["level"].clone()), (json!(false), json!("manage")));
        assert!(mk["params"].as_array().unwrap().iter().any(|p| p["name"] == "project" && p["required"] == json!(true)));
        let reads = list(&json!({"level": "read"}), McpLevel::Manage, true).unwrap();
        assert!(reads["commands"].as_array().unwrap().iter().all(|c| c["level"] == "read"));
        // Gesucht wird in Kennung und Beschreibung (`tickets.schema.get` nennt Quick Actions in der Beschreibung).
        let q = list(&json!({"query": "quick_action", "include_params": false}), McpLevel::Manage, true).unwrap();
        let ids: Vec<&str> = q["commands"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert!(ids.len() == 4 && ids.iter().all(|i| i.contains("quick_action")), "{ids:?}");
        let q2 = list(&json!({"query": "Quick Action"}), McpLevel::Manage, true).unwrap();
        let ids2: Vec<&str> = q2["commands"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert!(ids2.contains(&"tickets.quick_action.create") && ids2.contains(&"tickets.schema.get") && !ids2.contains(&"tickets.type.reorder"), "{ids2:?}");
        assert!(q["commands"][0].get("params").is_none());
        let simple = list(&json!({}), McpLevel::Manage, false).unwrap();
        // Im einfachen Modus fehlen nur die Befehle des Expertenmodus (andere Bereiche gibt es in beiden Modi).
        assert!(simple["commands"].as_array().unwrap().iter().filter(|c| c["expert_only"] == json!(true)).all(|c| c["available"] == json!(false)));
        // Todo-Liste (#527): ändernde Befehle nur im einfachen Modus, Lesen in beiden.
        let avail = |l: &Value, id: &str| l["commands"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap()["available"].clone();
        assert_eq!((avail(&simple, "todo.card.update"), avail(&all, "todo.card.update")), (json!(true), json!(false)));
        assert_eq!((avail(&simple, "todo.tag.list"), avail(&all, "todo.tag.list")), (json!(true), json!(true)));
        // Bereiche ohne Modus (Abschluss-Durchgang): in beiden Modi verfügbar, sofern die Stufe reicht.
        for id in ["sessions.folder.list", "editor.tab.list", "knowledge.base.get", "ai.prompt.list"] {
            assert_eq!((avail(&simple, id), avail(&all, id)), (json!(true), json!(true)), "{id}");
        }
        assert_eq!(avail(&simple, "themes.theme.activate"), json!(true), "Verwalten bei globaler Stufe Verwalten");
        assert_eq!(avail(&all, "themes.theme.activate"), json!(false), "Verwalten bei globaler Stufe Steuern");
        // Die Liste ist nach Bereichen gruppiert, in der Reihenfolge von `AREAS` (wie `areas`).
        let order: Vec<&str> = all["commands"].as_array().unwrap().iter().map(|c| c["area"].as_str().unwrap()).fold(Vec::new(), |mut v, a| {
            if v.last() != Some(&a) {
                v.push(a);
            }
            v
        });
        assert_eq!(json!(order), all["areas"], "jeder Bereich genau ein zusammenhängender Block");
        assert!(list(&json!({"level": "root"}), McpLevel::Manage, true).is_err());
        assert!(list(&json!({"x": 1}), McpLevel::Manage, true).is_err());
        assert!(all["never_for_agents"].as_array().unwrap().iter().any(|w| w == "changing app settings" || w == "App-Einstellungen ändern"));
    }
}
