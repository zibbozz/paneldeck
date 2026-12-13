//! Bereich `processes` der Befehls-Schicht (#527, 3.12.0): Ordnung der Prozessliste – Einträge umbenennen und Gruppen
//! zuordnen (Stufe Verwalten im Projekt des Prozesses, ohne Projekt „Allgemein“). Ausgeführt in `app::mcp::app_cmds`
//! (Test `every_process_command_has_an_operation`). Starten, Stoppen, Neustarten und die Ausgabe lesen können die
//! Werkzeuge `start_process`/`stop_process`/`restart_process`/`read_process_output` schon.
//!
//! **Nie für Agenten:** Einträge anlegen, duplizieren oder löschen, Befehl, Ordner, Shell, Umgebungsvariablen und
//! automatischen Start ändern (Programmstart = Sicherheitsfunktion), einen Eintrag in ein anderes Projekt verschieben
//! (ändert, wer ihn sieht), die Ausgabe leeren (löschen).

use super::{opt, req, Command, Kind, Param};
use crate::mcp::McpLevel;

/// Bereich (erster Teil jeder Kennung).
pub const AREA: &str = "processes";

const PROCESS: Param = req("process", Kind::Any, "Process id (number) or name (see list_processes)");

/// Befehle des Bereichs (Reihenfolge = Reihenfolge der Liste).
pub const COMMANDS: &[Command] = &[
    Command {
        id: "processes.process.rename",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Rename an entry of the process list (the name must not be taken). Its command, folder, shell, variables and automatic start are never changed by agents.",
        params: &[PROCESS, req("name", Kind::Str, "New name")],
    },
    Command {
        id: "processes.process.set_group",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Put a process into a group (started and stopped together, in their order) or take it out, and set its order in the group.",
        params: &[PROCESS, req("group", Kind::Str, "Group name; empty string = no group"), opt("order", Kind::Int, "Order in the group, -999..999 (lower starts first, stops last); default: unchanged")],
    },
];

/// Was ein Befehl tut (Ausführung in `app::mcp::app_cmds`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Rename,
    SetGroup,
}

/// Ausführung je Kennung; `None` = kein Befehl dieses Bereichs.
pub fn op(id: &str) -> Option<Op> {
    Some(match id {
        "processes.process.rename" => Op::Rename,
        "processes.process.set_group" => Op::SetGroup,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_process_command_has_an_operation() {
        let mut seen = Vec::new();
        for c in COMMANDS {
            let o = op(c.id).unwrap_or_else(|| panic!("keine Ausführung: {}", c.id));
            assert!(!seen.contains(&o), "zwei Befehle, eine Ausführung: {}", c.id);
            seen.push(o);
            assert_eq!(c.area, AREA);
            assert_eq!(c.level, McpLevel::Manage, "{}", c.id);
            assert!(!c.expert_only, "{}", c.id);
        }
        assert_eq!(op("processes.nope"), None);
    }

    /// Was Programme startet oder löscht, gibt es als Befehl nie – auch künftig nicht unter diesen Namen.
    #[test]
    fn program_start_settings_are_never_commands() {
        for id in ["processes.process.set_autostart", "processes.process.delete", "processes.output.erase", "processes.process.env_set", "processes.process.set_env"] {
            assert!(super::super::is_never(id).is_some(), "{id}");
        }
        for id in ["processes.process.set_command", "processes.process.set_cwd", "processes.process.set_shell", "processes.process.create", "processes.process.duplicate", "processes.process.move"] {
            assert!(super::super::find(id).is_none(), "{id}");
        }
    }
}
