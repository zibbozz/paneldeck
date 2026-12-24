//! Bereich `themes` der Befehls-Schicht (#527, 3.12.0): aktives Theme wechseln, ein Theme als eigene Kopie anlegen,
//! eigene Themes umbenennen und die Farben der von Agenten angelegten Kopien setzen. Ausgeführt in
//! `app::theme_editor::agent_cmds` (Test `every_theme_command_has_an_operation`).
//!
//! Themes sind Daten in `themes/*.json` (öffentliches Format, unverändert). **Bewusst nicht hier:** Themes löschen,
//! importieren oder exportieren (Dateipfade), Hintergrundbilder setzen (Dateien), Farben von Themes des Nutzers oder
//! eingebauten Themes ändern (nur eine Kopie), die Design-Prüfung ausschalten (Einstellung).

use super::{opt, req, Command, Kind, Param};
use crate::mcp::McpLevel;

/// Bereich (erster Teil jeder Kennung).
pub const AREA: &str = "themes";

const THEME: Param = req("theme", Kind::Str, "Exact theme name (see theme_list)");

/// Befehle des Bereichs (Reihenfolge = Reihenfolge der Liste).
pub const COMMANDS: &[Command] = &[
    Command {
        id: "themes.theme.activate",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Switch Paneldeck's active theme (the look of the whole app; needs Manage in General). Returns undo with the previous theme.",
        params: &[THEME],
    },
    Command {
        id: "themes.theme.copy",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Create a new theme file as a copy of a theme (built-in or the user's, with its background images up to 32 MB). Only copies an agent made (in this Paneldeck run) can get new colours with themes.color.set. Not while the user edits themes.",
        params: &[THEME, opt("name", Kind::Str, "Name of the copy (at most 80 characters; default: the name with a number)")],
    },
    Command {
        id: "themes.theme.rename",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Rename a theme file of the user (not a built-in theme; the name must not be taken). The active theme and profiles follow the new name. Not while the user edits themes.",
        params: &[THEME, req("name", Kind::Str, "New name (at most 80 characters)")],
    },
    Command {
        id: "themes.color.set",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Set colours of a theme an agent created with themes.theme.copy (in this Paneldeck run). colors maps names to values: terminal fg, bg, cursor, selection, ansi0-ansi15 take #RRGGBB; interface colours (see theme_get colors) take #RRGGBB, #RRGGBBAA, @name or @name/NN (link with opacity) or null (derived again). Refused when the change makes text unreadable or states/status colours indistinct (theme checks). Returns undo.",
        params: &[THEME, req("colors", Kind::Object, "Map of colour name to value (at most 64 entries)")],
    },
];

/// Was ein Befehl tut (Ausführung in `app::theme_editor::agent_cmds`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Activate,
    Copy,
    Rename,
    Colors,
}

/// Operation zu einer Kennung.
pub fn op(id: &str) -> Option<Op> {
    Some(match id {
        "themes.theme.activate" => Op::Activate,
        "themes.theme.copy" => Op::Copy,
        "themes.theme.rename" => Op::Rename,
        "themes.color.set" => Op::Colors,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_command_has_an_operation() {
        for c in COMMANDS {
            assert!(op(c.id).is_some(), "keine Ausführung: {}", c.id);
            // Das Aussehen der ganzen App ist Struktur: alles Verwalten (in „Allgemein“), nichts Expertenmodus.
            assert_eq!(c.level, McpLevel::Manage, "{}", c.id);
            assert!(!c.expert_only, "{}", c.id);
            for p in c.params {
                for w in ["path", "file", "url", "image", "background"] {
                    assert!(!p.name.contains(w), "{}: {}", c.id, p.name);
                }
            }
        }
        assert_eq!(op("themes.nope"), None);
    }
}
