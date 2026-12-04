//! Anschluss für die Wissensdatenbank (#458; Entscheidung 2026-12-04): Hauptagent sowie die Subagenten Explore und
//! Plan dürfen sie **nur lesend** durchsuchen. Die Datenbank selbst baut #458; hier steht nur der Platz dafür, damit
//! der Agentenmodus (#328) sie ohne Umbau anbinden kann.
//!
//! * Eine Quelle meldet sich mit [`register`] an (einmal beim Start). Ohne Quelle gibt es kein Werkzeug.
//! * [`spec_for`] liefert die Beschreibung des Such-Werkzeugs für eine Rolle – `None`, wenn die Rolle nicht suchen darf
//!   (General-Subagent) oder keine Quelle da ist.
//! * [`search`] führt eine Suche aus (im Hintergrund aufrufen). Ergebnisse sind nicht vertrauenswürdige Daten.

use serde_json::Value;
use std::sync::{Arc, OnceLock, RwLock};

/// Name des Such-Werkzeugs (fest, damit Prompt und Prüfung schon jetzt darauf zeigen können).
pub const TOOL: &str = "search_knowledge";

/// Wer sucht: der Hauptagent oder ein Subagent einer Art.
pub use super::agent_mode::AgentRole as Role;

/// Eine Wissensdatenbank (umgesetzt von #458). Nur lesend: es gibt bewusst keine schreibende Methode.
pub trait KnowledgeSource: Send + Sync {
    /// Beschreibung des Werkzeugs für das Modell (JSON-Schema der Parameter).
    fn spec(&self) -> crate::llm::ToolSpec;
    /// Suche ausführen; das Ergebnis geht als Werkzeug-Ergebnis an das Modell.
    fn search(&self, args: &Value) -> Result<Value, (String, String)>;
}

fn slot() -> &'static RwLock<Option<Arc<dyn KnowledgeSource>>> {
    static S: OnceLock<RwLock<Option<Arc<dyn KnowledgeSource>>>> = OnceLock::new();
    S.get_or_init(|| RwLock::new(None))
}

/// Quelle anmelden (ersetzt eine frühere). Ruft erst #458 auf (Wissensdatenbank).
#[allow(dead_code)]
pub fn register(src: Arc<dyn KnowledgeSource>) {
    if let Ok(mut s) = slot().write() {
        *s = Some(src);
    }
}

/// Angemeldete Quelle, falls es eine gibt.
fn source() -> Option<Arc<dyn KnowledgeSource>> {
    slot().read().ok()?.clone()
}

/// Werkzeug-Beschreibung für diese Rolle, wenn sie suchen darf und eine Quelle angemeldet ist.
pub fn spec_for(role: Role) -> Option<crate::llm::ToolSpec> {
    role.may_search().then(source).flatten().map(|s| s.spec())
}

/// Suche für diese Rolle. Ohne Erlaubnis oder ohne Quelle ein Fehler für das Modell.
pub fn search(role: Role, args: &Value) -> Result<Value, (String, String)> {
    if !role.may_search() {
        return Err(("forbidden".into(), "This agent may not search the knowledge base.".into()));
    }
    match source() {
        Some(s) => s.search(args),
        None => Err(("unavailable".into(), "There is no knowledge base.".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::agent_mode::SubType;

    #[test]
    fn only_main_explore_and_plan_may_search_and_without_a_source_there_is_no_tool() {
        assert!(Role::Main.may_search() && Role::Sub(SubType::Explore).may_search() && Role::Sub(SubType::Plan).may_search());
        assert!(!Role::Sub(SubType::General).may_search());
        assert!(search(Role::Sub(SubType::General), &Value::Null).is_err_and(|e| e.0 == "forbidden"));
    }
}
