//! Werkzeug-Profile der Brücke (#460, Detail 27/28): `paneldeck mcp --tools <liste>` filtert, was `tools/list` zeigt.
//!
//! Feste Profile (`full`, `core`, `read`, `sessions`, `planning`, `editor`) und einzelne Werkzeugnamen lassen sich als
//! Komma-Liste mischen (`--tools core,editor_read`). Ein Profil ist **nur Bequemlichkeit, keine Sicherheitsgrenze**: Es
//! filtert allein die Werkzeugliste. Der Hub nimmt jeden Aufruf an, den die Stufe erlaubt (der Client startet die Brücke
//! selbst und könnte jede Liste angeben); was ein Agent wirklich darf, entscheiden weiter Stufe, Zugriff je Projekt und
//! die Schutzregeln. `find_tool` zeigt auch verborgene Werkzeuge ([`in_profile`] beantwortet, ob ein Werkzeug im Profil
//! des Aufrufs steht).
//!
//! Die Profil-Tabellen nennen auch Werkzeuge anderer Teile von #460, die es auf diesem Stand noch nicht geben muss
//! (`get_session`, `wait_for_output`, `find_tool` …); was `mcp::tools()` nicht kennt, fällt zur Laufzeit weg
//! ([`profile_tools`]). Kein egui, keine App.

use std::collections::BTreeSet;
use std::sync::OnceLock;

/// Standardprofil (alle Werkzeuge der Stufe, wie vor 3.7.0).
pub const DEFAULT: &str = "full";

/// Die festen Profile, in der Reihenfolge der Doku und der Einstellungen.
pub const NAMES: [&str; 6] = ["full", "core", "read", "sessions", "planning", "editor"];

/// `core` (Detail 27): das Nötigste für kleine Kontexte.
pub const CORE: &[&str] = &[
    "overview",
    "whoami",
    "list_sessions",
    "get_session",
    "read_terminal",
    "wait_for_status",
    "wait_for_output",
    "send_text",
    "send_keys",
    "run_command",
    "queue_prompt",
    "create_session",
    "find_tool",
    "help",
];

/// Selbstauskunft und Orientierung: in `sessions`, `planning` und `editor` immer dabei.
const BASICS: &[&str] = &["overview", "whoami", "find_tool", "help", "get_server_info", "get_capabilities", "get_instructions"];

/// `sessions`: Sitzungen, Terminals, Chats, Warteschlange, Vorlagen und Prozessliste (dazu die App-Befehle, siehe
/// [`profile_tools`]).
const SESSIONS: &[&str] = &[
    "list_sessions",
    "list_windows",
    "get_session",
    "read_terminal",
    "screenshot",
    "get_usage",
    "search_history",
    "create_session",
    "list_templates",
    "send_text",
    "send_keys",
    "run_command",
    "wait_for_status",
    "wait_for_output",
    "queue_prompt",
    "cancel_queued",
    "rename_session",
    "focus_session",
    "close_session",
    "request_ownership",
    "release_ownership",
    "read_chat",
    "send_chat_message",
    "list_models",
    "load_model",
    "list_processes",
    "read_process_output",
    "start_process",
    "stop_process",
    "restart_process",
    "get_events",
    "ack_restart",
    "restore_report",
    "create_process",
    "restart_session",
    "claude_action",
    "set_session_meta",
    "read_claude_transcript",
    "ask_user",
];

/// Namen aller Werkzeuge, die `mcp::tools()` kennt (beide To-do-Modi).
fn known_tools() -> Vec<&'static str> {
    super::tools().into_iter().map(|t| t.name).collect()
}

/// Werkzeuge eines festen Profils, nur die, die es gibt (unbekannte Namen der Tabellen fallen weg). `None` = kein Profil.
pub fn profile_tools(profile: &str) -> Option<Vec<&'static str>> {
    let defs = super::tools();
    let known: Vec<&'static str> = defs.iter().map(|t| t.name).collect();
    let pick = |list: &[&str]| -> Vec<&'static str> { known.iter().copied().filter(|n| list.contains(n)).collect() };
    Some(match profile {
        "full" => known.clone(),
        "core" => pick(CORE),
        "read" => defs.iter().filter(|t| t.level == super::McpLevel::Read).map(|t| t.name).collect(),
        "sessions" => {
            let mut v: Vec<&str> = BASICS.to_vec();
            v.extend_from_slice(SESSIONS);
            // App-Befehle (#527): Sitzungsbaum und Prozessliste sind Bereiche davon (`sessions.*`, `processes.*`).
            v.extend([crate::commands::LIST_TOOL, crate::commands::RUN_TOOL]);
            pick(&v)
        }
        "planning" => {
            let mut v: Vec<&str> = BASICS.to_vec();
            v.extend(crate::planning::agent::TOOLS.iter().copied());
            v.extend([crate::commands::LIST_TOOL, crate::commands::RUN_TOOL]);
            v.extend(crate::time::agent::TOOLS.iter().copied());
            v.extend(crate::calendar::agent::TOOLS.iter().copied());
            pick(&v)
        }
        "editor" => {
            let mut v: Vec<&str> = BASICS.to_vec();
            v.extend(crate::editor_svc::tools::TOOLS.iter().copied());
            v.push("list_save_actions");
            // Fensternummern für `editor_open` (#574).
            v.push("list_windows");
            // App-Befehle (#558): Bereich `editor.*` (z. B. Tabs, Ansicht).
            v.extend([crate::commands::LIST_TOOL, crate::commands::RUN_TOOL]);
            pick(&v)
        }
        _ => return None,
    })
}

/// Ein Werkzeug-Filter aus `--tools`: alle Werkzeuge (`full`) oder eine feste Menge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolFilter {
    /// Bereinigte Angabe (klein geschrieben, ohne Leerraum und doppelte Teile), z. B. `core,editor_read`.
    spec: String,
    /// `None` = alle Werkzeuge.
    names: Option<BTreeSet<&'static str>>,
}

impl Default for ToolFilter {
    fn default() -> Self {
        ToolFilter::full()
    }
}

impl ToolFilter {
    /// Alle Werkzeuge (Standard).
    pub fn full() -> ToolFilter {
        ToolFilter { spec: DEFAULT.to_string(), names: None }
    }

    /// `--tools` lesen: Komma-Liste aus Profilen und Werkzeugnamen (Groß-/Kleinschreibung egal, Leerraum und leere
    /// Teile egal). `Err(teil)` = unbekanntes Profil bzw. Werkzeug oder leere Angabe (dann `""`).
    pub fn parse(spec: &str) -> Result<ToolFilter, String> {
        let known = known_tools();
        let mut parts: Vec<String> = Vec::new();
        for p in spec.split(',').map(|p| p.trim().to_ascii_lowercase()).filter(|p| !p.is_empty()) {
            if !parts.contains(&p) {
                parts.push(p);
            }
        }
        if parts.is_empty() {
            return Err(String::new());
        }
        let mut names: BTreeSet<&'static str> = BTreeSet::new();
        let mut all = false;
        for p in &parts {
            if p == DEFAULT {
                all = true;
            } else if let Some(list) = profile_tools(p) {
                names.extend(list);
            } else if let Some(n) = known.iter().find(|n| **n == p.as_str()) {
                names.insert(*n);
            } else {
                return Err(p.clone());
            }
        }
        Ok(ToolFilter { spec: parts.join(","), names: (!all).then_some(names) })
    }

    /// Steht das Werkzeug im Profil?
    pub fn allows(&self, tool: &str) -> bool {
        self.names.as_ref().is_none_or(|n| n.contains(tool))
    }

    /// Alle Werkzeuge (`full`)?
    pub fn is_full(&self) -> bool {
        self.names.is_none()
    }

    /// Bereinigte Angabe, wie sie die Brücke an den Hub weitergibt (`full` = alle).
    pub fn spec(&self) -> &str {
        &self.spec
    }
}

/// Profil dieser Brücke (`mcp --tools`), einmal beim Start gesetzt; ohne Angabe `full`.
static ACTIVE: OnceLock<ToolFilter> = OnceLock::new();

/// Profil der Brücke festlegen (nur einmal, beim Start von `paneldeck mcp`).
pub fn set_active(f: ToolFilter) {
    let _ = ACTIVE.set(f);
}

/// Profil dieser Brücke (im Hub-Prozess immer `full`).
pub fn active() -> &'static ToolFilter {
    static FULL: OnceLock<ToolFilter> = OnceLock::new();
    ACTIVE.get().unwrap_or_else(|| FULL.get_or_init(ToolFilter::full))
}

/// Angabe für die Anfrage an den Hub: `None` bei `full` (dann schickt die Brücke nichts mit, wie bis 3.6).
pub fn active_spec() -> Option<String> {
    let f = active();
    (!f.is_full()).then(|| f.spec().to_string())
}

/// Steht `tool` im Profil, das die Brücke dem Hub mit dem Aufruf genannt hat (`spec`; `None`, leer oder unlesbar =
/// `full`)? Für `find_tool` (Teil 1 von #460): verborgene Werkzeuge mit dem Hinweis, das Profil zu wechseln.
pub fn in_profile(spec: Option<&str>, tool: &str) -> bool {
    match spec.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(s) => ToolFilter::parse(s).map(|f| f.allows(tool)).unwrap_or(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_is_the_default_and_allows_everything() {
        let f = ToolFilter::default();
        assert!(f.is_full() && f.spec() == "full");
        for t in known_tools() {
            assert!(f.allows(t), "{t}");
        }
        assert!(active().is_full(), "ohne --tools: alles");
        assert!(in_profile(None, "send_text") && in_profile(Some(""), "send_text") && in_profile(Some("???"), "send_text"));
    }

    #[test]
    fn every_profile_parses_and_lists_only_existing_tools() {
        let known = known_tools();
        for p in NAMES {
            let list = profile_tools(p).unwrap_or_else(|| panic!("{p}"));
            assert!(!list.is_empty(), "{p} ist leer");
            assert!(list.iter().all(|t| known.contains(t)), "{p}: nur vorhandene Werkzeuge");
            let f = ToolFilter::parse(p).unwrap();
            for t in &list {
                assert!(f.allows(t), "{p}: {t}");
            }
        }
        assert!(profile_tools("nope").is_none());
    }

    #[test]
    fn core_holds_the_small_set_and_hides_the_rest() {
        let f = ToolFilter::parse("core").unwrap();
        for t in ["whoami", "list_sessions", "read_terminal", "send_text", "send_keys", "run_command", "queue_prompt", "create_session", "wait_for_status", "overview"] {
            assert!(f.allows(t), "core: {t}");
        }
        for t in ["create_ticket", "editor_edit", "list_alarms", "close_session", "screenshot"] {
            assert!(!f.allows(t), "core: {t} verborgen");
        }
        assert!(CORE.len() == 14, "Detail 27: 14 Namen in der Tabelle");
    }

    /// #527: Die App-Befehle stehen in den Profilen der Bereiche, die sie haben (Sitzungen/Prozesse, Planung).
    #[test]
    fn app_commands_are_in_sessions_and_planning() {
        for p in ["sessions", "planning", "editor", "full"] {
            let f = ToolFilter::parse(p).unwrap();
            assert!(f.allows("list_app_commands") && f.allows("run_app_command"), "{p}");
        }
        assert!(!ToolFilter::parse("core").unwrap().allows("run_app_command"));
    }

    #[test]
    fn read_contains_only_read_tools() {
        let f = ToolFilter::parse("read").unwrap();
        for t in super::super::tools() {
            assert_eq!(f.allows(t.name), t.level == super::super::McpLevel::Read, "{}", t.name);
        }
    }

    #[test]
    fn comma_lists_mix_profiles_and_tool_names() {
        let f = ToolFilter::parse(" Core , editor_read,,core ").unwrap();
        assert_eq!(f.spec(), "core,editor_read");
        assert!(f.allows("editor_read") && f.allows("whoami") && !f.allows("editor_edit"));
        let f = ToolFilter::parse("planning,editor").unwrap();
        assert!(f.allows("create_ticket") && f.allows("editor_edit") && f.allows("list_alarms") && !f.allows("send_text"));
        assert!(ToolFilter::parse("core,full").unwrap().is_full(), "full in der Liste = alles");
        assert_eq!(ToolFilter::parse("core,gibts_nicht"), Err("gibts_nicht".to_string()));
        assert_eq!(ToolFilter::parse(" , "), Err(String::new()));
        assert_eq!(ToolFilter::parse("get_session_typo").unwrap_err(), "get_session_typo");
    }

    #[test]
    fn in_profile_reads_the_spec_of_the_call() {
        assert!(!in_profile(Some("core"), "create_ticket"));
        assert!(in_profile(Some("core,create_ticket"), "create_ticket"));
        assert!(in_profile(Some("full"), "create_ticket"));
    }
}
