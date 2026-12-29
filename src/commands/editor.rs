//! Bereich `editor` der Befehls-Schicht (#527, 3.12.0): Reiter und Teilungen des Editors und der Syntax-Modus offener
//! Dokumente – was die Werkzeuge `editor_*` nicht abdecken. Ausgeführt in `app::editor_ui::app_cmds` (Test
//! `every_editor_command_has_an_operation`). Ziel ist immer „Allgemein“ (wie bei den Werkzeugen `editor_*`); Dokumente
//! in Ordnern gesperrter Projekte gibt es für den Agenten nicht (`not_found`, kein Orakel).
//!
//! * Kein Befehl ändert Dateiinhalt oder speichert: dafür bleiben `editor_edit`/`editor_save` mit ihren Schaltern.
//! * Kein Befehl nimmt einen Pfad (nur Kennungen offener Dokumente) – Agenten richten den Editor so nie auf andere Orte.
//! * **Nie für Agenten:** Einstellungen des Editors ändern (`settings.json`, Nie-Liste), Regeln der Aktionen beim
//!   Speichern anlegen/ändern/schalten (sie starten Befehle, kopieren Dateien, schreiben in Sitzungen), den Smart-Modus
//!   wählen (startet einen Sprachserver = Programmstart), Reiter mit ungespeicherten Änderungen oder Reiter, die nicht
//!   ein Agent geöffnet hat, schließen (Datenverlust bzw. Arbeit des Nutzers).

use super::{opt, opt_null, req, Command, Kind, Param};
use crate::mcp::McpLevel;

/// Bereich (erster Teil jeder Kennung).
pub const AREA: &str = "editor";

const DOC: Param = req("doc", Kind::Int, "Document id from editor_list or editor.tab.list");

/// Befehle des Bereichs (Reihenfolge = Reihenfolge der Liste).
pub const COMMANDS: &[Command] = &[
    Command {
        id: "editor.tab.list",
        area: AREA,
        level: McpLevel::Read,
        expert_only: false,
        summary: "List the editor's splits (groups, in layout order) with their tabs: kind (file, untitled, diff, image), document id, title, path, active tab, focused split, dirty, opened_by_agent and opened_by_you (you opened it, so you may close it). Tabs of files in folders of projects locked for you are left out.",
        params: &[],
    },
    Command {
        id: "editor.options.get",
        area: AREA,
        level: McpLevel::Read,
        expert_only: false,
        summary: "Read the editor options that matter for agents: the agent switches (open, edit, save, format, selections – only the user changes them), the default syntax mode, modes per language, the user's language mapping and the known language ids.",
        params: &[],
    },
    Command {
        id: "editor.tab.split",
        area: AREA,
        level: McpLevel::Control,
        expert_only: false,
        summary: "Show an open document in a new split next to its tab (right or below). The new split gets its own view of the same text; the keyboard focus stays with the user. At most 16 splits.",
        params: &[DOC, opt("direction", Kind::Str, "right (default) or down")],
    },
    Command {
        id: "editor.tab.close",
        area: AREA,
        level: McpLevel::Control,
        expert_only: false,
        summary: "Close all tabs of a document that you opened yourself (opened_by_you) and that has no unsaved changes. Documents the user or another agent opened, or that were already open when you opened them, and tabs with unsaved changes are never closed by agents.",
        params: &[DOC],
    },
    Command {
        id: "editor.doc.set_language",
        area: AREA,
        level: McpLevel::Control,
        expert_only: false,
        summary: "Choose the syntax language of an open document (like the status bar) – only how it is shown, the file is not changed. null = detect again. Refused while smart mode is in effect (another language server would start).",
        params: &[DOC, opt_null("language", Kind::Str, "Language id from editor.options.get (languages), or null to detect it again; required")],
    },
    Command {
        id: "editor.doc.set_mode",
        area: AREA,
        level: McpLevel::Control,
        expert_only: false,
        summary: "Choose the mode of an open document: text or syntax (colours), or null for the default from the user's options. Smart mode starts a language server and stays the user's choice.",
        params: &[DOC, opt_null("mode", Kind::Str, "text, syntax or null (default from the options); required")],
    },
];

/// Was ein Befehl tut (Ausführung in `app::editor_ui::app_cmds`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    TabList,
    OptionsGet,
    TabSplit,
    TabClose,
    SetLanguage,
    SetMode,
}

/// Ausführung je Kennung; `None` = kein Befehl dieses Bereichs.
pub fn op(id: &str) -> Option<Op> {
    Some(match id {
        "editor.tab.list" => Op::TabList,
        "editor.options.get" => Op::OptionsGet,
        "editor.tab.split" => Op::TabSplit,
        "editor.tab.close" => Op::TabClose,
        "editor.doc.set_language" => Op::SetLanguage,
        "editor.doc.set_mode" => Op::SetMode,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_editor_command_has_an_operation() {
        let mut seen = Vec::new();
        for c in COMMANDS {
            let o = op(c.id).unwrap_or_else(|| panic!("keine Ausführung: {}", c.id));
            assert!(!seen.contains(&o), "zwei Befehle, eine Ausführung: {}", c.id);
            seen.push(o);
            assert_eq!(c.area, AREA);
            assert!(!c.expert_only, "{}", c.id);
            // Lesen nur für Listen/Abfragen, alles andere ist eine Aktion an einem Gegenstand (Steuern); Struktur gibt es
            // im Editor für Agenten nicht (Einstellungen sind nie für Agenten).
            let reads = c.id.ends_with(".list") || c.id.ends_with(".get");
            assert_eq!(c.level, if reads { McpLevel::Read } else { McpLevel::Control }, "{}", c.id);
        }
        assert_eq!(op("editor.nope"), None);
    }

    /// Kein Befehl nimmt einen Pfad: Agenten richten den Editor nie auf Orte außerhalb dessen, was offen ist.
    #[test]
    fn no_command_takes_a_path() {
        for c in COMMANDS {
            for p in c.params {
                // Je Teilwort des Namens (`direction` ist eine Richtung, kein Ordner).
                assert!(!p.name.split('_').any(|x| ["path", "paths", "folder", "file", "files", "dir", "target", "cwd"].contains(&x)), "{}: {}", c.id, p.name);
            }
        }
    }

    /// Einstellungen, Regeln beim Speichern und Speichern gibt es nie als Befehl – auch nicht unter anderem Namen.
    #[test]
    fn settings_rules_and_saving_are_never_commands() {
        for id in ["editor.settings.set", "editor.agent_settings.set", "editor.save_rule.delete", "editor.autosave.permission"] {
            assert!(super::super::is_never(id).is_some(), "{id}");
        }
        for id in ["editor.save_rule.enable", "editor.save_rule.set_enabled", "editor.doc.save", "editor.autosave.set", "editor.formatter.set", "editor.doc.edit", "editor.tab.open"] {
            assert!(super::super::find(id).is_none(), "{id}");
        }
    }
}
