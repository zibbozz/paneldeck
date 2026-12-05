//! Wissensdatenbank aus Büchern und Dokumenten (#458, 3.8.0): lokale Suche (RAG) für die eingebauten Chats und für
//! Agenten über MCP – vollständig offline. Kein egui, keine App.
//!
//! * `settings` – Schalter und Einbettungsmodell (`settings.json` → `knowledge`, öffentlich, alles optional),
//! * `registry` – Liste der Datenbanken (`knowledge/bases.json`, **intern**) mit Projekt, privat, Sicherung, Chunking,
//!   Modellen je Datenbank,
//! * `store` – eine SQLite-Datei je Datenbank (`knowledge/<id>.db`, **intern**): Dokumente, Abschnitte (Chunks),
//!   Volltext (FTS5), Vektoren (BLOB), Zusammenfassungen, Warteschlange,
//! * `extract` – Text aus PDF (reines Rust), EPUB, TXT, Markdown; Bilder für das Bildverständnis,
//! * `chunk` – Aufteilen nach Struktur (Kapitel/Absatz), ~800 Tokens, 15 % Überlappung,
//! * `search` – Volltext, Vektoren und beides zusammen (Reciprocal Rank Fusion),
//! * `embed` – Einbettungen über lokale Server (llama.cpp mit `--embedding`, Ollama, OpenAI-kompatibel),
//! * `worker` – Import und Warteschlange im Hintergrund (pausierbar, abbrechbar, läuft nach einem Neustart weiter),
//! * `agent` – MCP-Werkzeuge `list_knowledge_bases`, `search_knowledge`, `read_knowledge` (Stufe Lesen),
//! * `api` – Suchfunktion für den lokalen Agenten-Modus (#328) und das Chat-Werkzeug.
//!
//! **Sicherheit:** importierter Text und Ausgaben der Modelle sind nicht vertrauenswürdig (MCP-Antworten und Chat-Auszüge
//! sagen das). Importiert wird nur über die Oberfläche (kein MCP-Import). Private Datenbanken und Dokumente sieht kein
//! Agent über MCP (`not_found`), im eigenen Chat sind sie nutzbar. Jede Datenbank gehört einem Seitenleisten-Projekt oder
//! „Allgemein“ und folgt dessen Zugriff (#386). Die Dateien der Datenbanken liegen immer im Datenordner; Originale werden
//! nur referenziert, nie kopiert.

pub mod agent;
pub mod api;
pub mod chunk;
pub mod embed;
pub mod extract;
pub mod models;
pub mod registry;
pub mod search;
pub mod settings;
pub mod store;
pub mod worker;

#[cfg(test)]
mod tests;

pub use settings::KnowledgeSettings;

/// Unterordner des Datenordners.
pub const DIR: &str = "knowledge";

/// Ordner der Datenbanken im Datenordner.
pub fn dir(data: &std::path::Path) -> std::path::PathBuf {
    data.join(DIR)
}

/// Bezug eines Modells (Server-Kennung + Modellname aus *Einstellungen → Modelle*).
#[derive(Clone, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ModelRef {
    pub server: String,
    pub model: String,
}

impl ModelRef {
    pub fn is_empty(&self) -> bool {
        self.server.is_empty() || self.model.is_empty()
    }
}

/// Sekunden seit 1970.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Text für Agenten und Modelle: Steuerzeichen (außer Zeilenumbruch und Tab) entfernt, höchstens `max` Bytes (an einer
/// Zeichengrenze, mit `…`).
pub fn clean_text(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max + 4));
    for c in s.chars() {
        if c.is_control() && c != '\n' && c != '\t' {
            continue;
        }
        // Unsichtbare Richtungs- und Formatzeichen (Täuschung in Zitaten) fallen weg.
        if matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}') {
            continue;
        }
        if out.len() + c.len_utf8() > max {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out
}
