//! Bereich `sessions` der Befehls-Schicht (#527, 3.12.0): Ordnung der Seitenleiste – Ordner eines Projekts (lesen,
//! anlegen, umbenennen, verschieben, Farbe), Sitzungen einsortieren (Ordner, Farbe, Tags), Projekt umbenennen und
//! Vorlagen umbenennen. Ausgeführt in `app::mcp::app_cmds` (Test `every_session_command_has_an_operation`).
//!
//! **Bewusst nicht hier** (Entscheidungen „Bereich Sitzungen/Prozesse“): Ordner und Projekte löschen, Projekte anlegen
//! (beginnen für Agenten gesperrt), Vorgaben eines Ordners für neue Sitzungen (Arbeitsordner, Profil – ein Profil trägt
//! Programm, Argumente, Umgebung und kann Administrator sein), Gruppen-Vorlagen starten, Vorlagen speichern oder
//! duplizieren (ein neuer Programmstart-Eintrag) und gespeicherte Layouts (gibt es in Paneldeck nicht; Anzeigen bleibt
//! `focus_session` mit `placement`). Vorlagen auflisten bzw. Terminal-Vorlagen starten können `list_templates` und
//! `create_session {template}` schon.

use super::{opt, opt_null, req, Command, Kind, Param};
use crate::mcp::McpLevel;

/// Bereich (erster Teil jeder Kennung).
pub const AREA: &str = "sessions";

const PROJECT: Param = opt("project", Kind::Str, "Sidebar project name or id (see whoami.access.projects); default: the project of your session, outside Paneldeck the project shown in the main window");
const FOLDER: Param = req("folder", Kind::Str, "Folder path in the session tree, e.g. Backend/API (see sessions.folder.list)");
const SESSION: Param = req("session", Kind::Int, "Session id (see list_sessions)");

/// Befehle des Bereichs (Reihenfolge = Reihenfolge der Liste).
pub const COMMANDS: &[Command] = &[
    Command {
        id: "sessions.folder.list",
        area: AREA,
        level: McpLevel::Read,
        expert_only: false,
        summary: "List the folders of a sidebar project's session tree: path, colour, collapsed, the ids of the sessions in each folder, the sessions outside any folder, and whether the tree view is on.",
        params: &[PROJECT],
    },
    Command {
        id: "sessions.folder.create",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Create a folder (with its parent folders) in a project's session tree. Folders never get a working folder or profile from an agent.",
        params: &[PROJECT, req("path", Kind::Str, "New folder path, e.g. Backend/API (at most 8 levels)")],
    },
    Command {
        id: "sessions.folder.rename",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Rename a folder; it stays in its parent, its sub-folders and sessions move with it.",
        params: &[PROJECT, FOLDER, req("name", Kind::Str, "New name of the folder itself (no /)")],
    },
    Command {
        id: "sessions.folder.move",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Move a folder (with its sub-folders and sessions) into another folder of the same project, or to the top level.",
        params: &[PROJECT, FOLDER, req("parent", Kind::Str, "Existing target folder; empty string = top level")],
    },
    Command {
        id: "sessions.folder.set_color",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Set or remove the colour of a folder.",
        params: &[PROJECT, FOLDER, opt_null("color", Kind::Str, "#RRGGBB; null removes the colour (required)")],
    },
    Command {
        id: "sessions.session.move",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Put a session into an existing folder of its project, or at the top level. Not your agent chain, not administrator sessions, not while the session waits for an approval decision.",
        params: &[SESSION, req("folder", Kind::Str, "Existing folder path; empty string = top level")],
    },
    Command {
        id: "sessions.session.set_color",
        area: AREA,
        level: McpLevel::Control,
        expert_only: false,
        summary: "Set the colour of a session (same rules as rename_session; not while it waits for an approval decision).",
        params: &[SESSION, req("color", Kind::Str, "#RRGGBB")],
    },
    Command {
        id: "sessions.session.set_tags",
        area: AREA,
        level: McpLevel::Control,
        expert_only: false,
        summary: "Replace the tags of a session (same rules as rename_session; not while it waits for an approval decision).",
        params: &[SESSION, req("tags", Kind::Str, "Tags separated by commas; empty string removes all")],
    },
    Command {
        id: "sessions.project.rename",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Rename a sidebar project (the name must not be taken by another project).",
        params: &[PROJECT, req("name", Kind::Str, "New name")],
    },
    Command {
        id: "sessions.template.rename",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Rename a template of the user's template library (templates are global: needs Manage in General; the name must not be taken).",
        params: &[req("template", Kind::Str, "Current name (see list_templates)"), req("name", Kind::Str, "New name")],
    },
];

/// Was ein Befehl tut (Ausführung in `app::mcp::app_cmds`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    FolderList,
    FolderCreate,
    FolderRename,
    FolderMove,
    FolderColor,
    SessionMove,
    SessionColor,
    SessionTags,
    ProjectRename,
    TemplateRename,
}

/// Ausführung je Kennung; `None` = kein Befehl dieses Bereichs.
pub fn op(id: &str) -> Option<Op> {
    Some(match id {
        "sessions.folder.list" => Op::FolderList,
        "sessions.folder.create" => Op::FolderCreate,
        "sessions.folder.rename" => Op::FolderRename,
        "sessions.folder.move" => Op::FolderMove,
        "sessions.folder.set_color" => Op::FolderColor,
        "sessions.session.move" => Op::SessionMove,
        "sessions.session.set_color" => Op::SessionColor,
        "sessions.session.set_tags" => Op::SessionTags,
        "sessions.project.rename" => Op::ProjectRename,
        "sessions.template.rename" => Op::TemplateRename,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Jeder Befehl des Bereichs hat eine Ausführung (wie `every_ticket_command_is_dispatched`).
    #[test]
    fn every_session_command_has_an_operation() {
        let mut seen = Vec::new();
        for c in COMMANDS {
            let o = op(c.id).unwrap_or_else(|| panic!("keine Ausführung: {}", c.id));
            assert!(!seen.contains(&o), "zwei Befehle, eine Ausführung: {}", c.id);
            seen.push(o);
            assert_eq!(c.area, AREA);
        }
        assert_eq!(op("sessions.nope"), None);
        assert_eq!(op("tickets.schema.get"), None);
    }

    /// Lesen nur `*.list`, einsortieren/Farbe/Tags einer Sitzung Steuern, Struktur Verwalten; nichts im Expertenmodus.
    #[test]
    fn levels_follow_the_kind_of_change() {
        for c in COMMANDS {
            let want = match c.id {
                "sessions.folder.list" => McpLevel::Read,
                "sessions.session.set_color" | "sessions.session.set_tags" => McpLevel::Control,
                _ => McpLevel::Manage,
            };
            assert_eq!(c.level, want, "{}", c.id);
            assert!(!c.expert_only, "{}", c.id);
        }
    }

    /// Befehle mit Sitzung als Ziel nennen sie `session` – `chat::tools::proxy_forbidden` liest genau das.
    #[test]
    fn session_targets_are_named_session_for_the_chat_guard() {
        for c in COMMANDS.iter().filter(|c| c.id.starts_with("sessions.session.")) {
            assert!(c.params.iter().any(|p| p.name == "session" && p.required && p.kind == Kind::Int), "{}", c.id);
            assert!(crate::chat::tools::proxy_forbidden(super::super::RUN_TOOL, &json!({"command": c.id, "args": {"session": 7}}), &[7]), "{}", c.id);
            assert!(!crate::chat::tools::proxy_forbidden(super::super::RUN_TOOL, &json!({"command": c.id, "args": {"session": 8}}), &[7]), "{}", c.id);
        }
        // Lesen schreibt nie: kein Umweg-Verbot.
        assert!(!crate::chat::tools::proxy_forbidden(super::super::RUN_TOOL, &json!({"command": "sessions.folder.list", "args": {"session": 7}}), &[7]));
    }

    /// Hub: Verwalten-Befehle scheitern bei globaler Stufe Steuern mit `manage_level`, Steuern-Befehle bei Lesen mit `level`.
    #[test]
    fn the_hub_checks_the_level_of_each_command() {
        for c in COMMANDS {
            let a = json!({"command": c.id});
            assert!(crate::mcp::check_call_level(super::super::RUN_TOOL, &a, c.level).is_ok(), "{}", c.id);
            if c.level > McpLevel::Read {
                let below = if c.level == McpLevel::Manage { McpLevel::Control } else { McpLevel::Read };
                let e = crate::mcp::check_call_level(super::super::RUN_TOOL, &a, below).unwrap_err();
                let want = if c.level == McpLevel::Manage { "manage_level" } else { "level" };
                assert_eq!((e.0.as_str(), crate::mcp::errors::split(&e.1).0), ("forbidden", Some(want)), "{}", c.id);
            }
        }
    }
}
