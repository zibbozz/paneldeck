//! Bereich `knowledge` der Befehls-Schicht (#527, 3.12.0): Wissensdatenbanken verwalten – was die Werkzeuge
//! `list_knowledge_bases`/`search_knowledge`/`read_knowledge` (nur lesen) nicht abdecken. Ausgeführt in
//! `app::knowledge_ui::app_cmds` (Test `every_knowledge_command_has_an_operation`). Ziel ist das Projekt der Datenbank
//! (ohne Projekt „Allgemein“); private Datenbanken und solche gesperrter Projekte gibt es für den Agenten nicht
//! (`not_found` mit demselben Text wie für unbekannte, kein Orakel). Ausgeschaltete Wissensdatenbank: `knowledge_off`.
//!
//! * Lesen: Einstellungen einer Datenbank. Steuern: fehlgeschlagene Schritte erneut versuchen, fehlende Extras nachholen
//!   (beides fügt nur hinzu). Verwalten: Datenbank anlegen, umbenennen, Einstellungen für neue Importe.
//! * Kein Befehl nimmt einen Pfad: importiert wird nur über die Oberfläche (Entscheidung zu #458), Agenten richten eine
//!   Datenbank nie auf Dateien oder Ordner.
//! * **Nie für Agenten:** Datenbank löschen, Dokumente entfernen, neu einlesen, neu aufbauen oder die Warteschlange leeren
//!   (löscht Abschnitte, Vektoren bzw. offene Schritte unwiderruflich), privat schalten, in ein anderes Projekt
//!   verschieben (ändert, wer sie sieht), in die Sicherung aufnehmen, Hauptschalter, Pause und Einbettungsmodell
//!   (`settings.json`).

use super::{opt, opt_null, req, Command, Kind, Param};
use crate::mcp::McpLevel;

/// Bereich (erster Teil jeder Kennung).
pub const AREA: &str = "knowledge";

const BASE: Param = req("base", Kind::Str, "Knowledge base id or name from list_knowledge_bases");

/// Befehle des Bereichs (Reihenfolge = Reihenfolge der Liste).
pub const COMMANDS: &[Command] = &[
    Command {
        id: "knowledge.base.get",
        area: AREA,
        level: McpLevel::Read,
        expert_only: false,
        summary: "Read the options of a knowledge base: name, project, chunk size, overlap, generated questions, keywords, chapter summaries, text and vision model, and its state (documents, chunks and vectors without private documents; pending and failed steps of the whole base).",
        params: &[BASE],
    },
    Command {
        id: "knowledge.base.create",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Create an empty knowledge base in General or in a project (Manage there). Documents are imported only by the user in Paneldeck. At most 64 bases you can see.",
        params: &[req("name", Kind::Str, "Name (at most 60 characters)"), opt("project", Kind::Any, "Project name or id (see whoami); default: General")],
    },
    Command {
        id: "knowledge.base.rename",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Rename a knowledge base.",
        params: &[BASE, req("name", Kind::Str, "New name (at most 60 characters)")],
    },
    Command {
        id: "knowledge.base.set_options",
        area: AREA,
        level: McpLevel::Manage,
        expert_only: false,
        summary: "Change the options of a knowledge base for new imports and extras: chunk size, overlap, generated questions per chunk, keywords, chapter summaries, text and vision model (configured local models only – llama.cpp or a server on this computer; the vision model must read images; see list_models). Omitted values stay.",
        params: &[
            BASE,
            opt("chunk_tokens", Kind::Int, "Tokens per chunk, 200-2000"),
            opt("overlap_percent", Kind::Int, "Overlap in percent, 0-50"),
            opt("questions", Kind::Int, "Generated questions per chunk, 0-10"),
            opt("keywords", Kind::Bool, "Generate keywords"),
            opt("summaries", Kind::Bool, "Summarise chapters"),
            opt_null("text_model", Kind::Object, "{\"server\": id, \"model\": name} from list_models, or null for the default (the last chat model)"),
            opt_null("vision_model", Kind::Object, "{\"server\": id, \"model\": name} with vision, or null for the default (the text model)"),
        ],
    },
    Command {
        id: "knowledge.base.retry_failed",
        area: AREA,
        level: McpLevel::Control,
        expert_only: false,
        summary: "Queue the failed background steps of a knowledge base again (images, embeddings, keywords, summaries).",
        params: &[BASE],
    },
    Command {
        id: "knowledge.base.queue_extras",
        area: AREA,
        level: McpLevel::Control,
        expert_only: false,
        summary: "Queue the missing extras of a knowledge base (keywords, questions, chapter summaries as set in its options). Nothing existing is removed.",
        params: &[BASE],
    },
];

/// Was ein Befehl tut (Ausführung in `app::knowledge_ui::app_cmds`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Get,
    Create,
    Rename,
    SetOptions,
    RetryFailed,
    QueueExtras,
}

/// Ausführung je Kennung; `None` = kein Befehl dieses Bereichs.
pub fn op(id: &str) -> Option<Op> {
    Some(match id {
        "knowledge.base.get" => Op::Get,
        "knowledge.base.create" => Op::Create,
        "knowledge.base.rename" => Op::Rename,
        "knowledge.base.set_options" => Op::SetOptions,
        "knowledge.base.retry_failed" => Op::RetryFailed,
        "knowledge.base.queue_extras" => Op::QueueExtras,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_knowledge_command_has_an_operation() {
        let mut seen = Vec::new();
        for c in COMMANDS {
            let o = op(c.id).unwrap_or_else(|| panic!("keine Ausführung: {}", c.id));
            assert!(!seen.contains(&o), "zwei Befehle, eine Ausführung: {}", c.id);
            seen.push(o);
            assert_eq!(c.area, AREA);
            assert!(!c.expert_only, "{}", c.id);
            let want = match o {
                Op::Get => McpLevel::Read,
                Op::RetryFailed | Op::QueueExtras => McpLevel::Control,
                Op::Create | Op::Rename | Op::SetOptions => McpLevel::Manage,
            };
            assert_eq!(c.level, want, "{}", c.id);
        }
        assert_eq!(op("knowledge.nope"), None);
    }

    /// Kein Befehl nimmt einen Pfad (kein Import über MCP).
    #[test]
    fn no_command_takes_a_path() {
        for c in COMMANDS {
            for p in c.params {
                assert!(!["path", "folder", "file", "dir", "source"].iter().any(|w| p.name.contains(w)), "{}: {}", c.id, p.name);
            }
        }
    }

    /// Was löscht oder Sichtbarkeit ändert, gibt es nie als Befehl – auch künftig nicht unter diesen Namen.
    #[test]
    fn deleting_and_visibility_are_never_commands() {
        for id in ["knowledge.base.delete", "knowledge.doc.delete", "knowledge.base.set_private", "knowledge.base.erase_vectors", "knowledge.queue.wipe", "knowledge.base.purge"] {
            assert!(super::super::is_never(id).is_some(), "{id}");
        }
        for id in ["knowledge.doc.remove", "knowledge.doc.import", "knowledge.base.rebuild", "knowledge.doc.reimport", "knowledge.queue.cancel", "knowledge.base.move", "knowledge.base.set_project", "knowledge.base.add_folder", "knowledge.base.set_backup"] {
            assert!(super::super::find(id).is_none(), "{id}");
        }
    }
}
