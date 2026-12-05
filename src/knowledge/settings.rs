//! `settings.json` → `knowledge` (#458, seit 3.8.0; öffentlich, jedes Feld optional, Unlesbares ergibt je Wert den
//! Standard). Fehlt das Objekt, ist die Wissensdatenbank aus (klein nach groß).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Standard: so viele Abschnitte fügt ein Chat im Modus „automatisch“ ein.
pub const AUTO_CHUNKS_DEFAULT: u8 = 5;
pub const AUTO_CHUNKS_RANGE: (u8, u8) = (1, 10);

/// Woher die Einbettungen kommen (Entscheidung 10/11: nur lokale Server, nie Cloud-Dienste).
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbeddingCfg {
    /// Kennung des Servers aus *Einstellungen → Modelle → Server & Modelle* (Ollama, OpenAI-kompatibel oder llama.cpp).
    pub server: String,
    /// Modellname beim Server (Ollama/OpenAI-kompatibel). Bei llama.cpp leer: dann gilt `file`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// llama.cpp: GGUF-Datei des Einbettungsmodells (der Nutzer wählt sie; vorgeschlagen wird bge-m3, nichts wird geladen).
    /// Paneldeck startet dafür eine eigene Instanz von `llama-server` mit `--embedding`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
}

impl EmbeddingCfg {
    pub fn is_set(&self) -> bool {
        !self.server.is_empty() && (!self.model.is_empty() || !self.file.is_empty())
    }

    /// Kennzeichen des Modells: Datenbanken merken es sich; weicht es ab, passen ihre Vektoren nicht mehr (Entscheidung 12:
    /// erst fragen, dann neu aufbauen).
    pub fn signature(&self) -> String {
        if !self.is_set() {
            return String::new();
        }
        if self.file.is_empty() {
            format!("{}|{}", self.server, self.model)
        } else {
            let stem = file_name_any(&self.file).to_string();
            format!("llamacpp|{stem}")
        }
    }

    /// Kurzer Name für die Oberfläche und für Agenten (nie ein Pfad).
    pub fn display(&self) -> String {
        if self.file.is_empty() {
            self.model.clone()
        } else {
            let name = file_name_any(&self.file);
            name.rsplit_once('.').map(|(s, _)| s).filter(|s| !s.is_empty()).unwrap_or(name).to_string()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KnowledgeSettings {
    /// Hauptschalter (Standard aus).
    pub enabled: bool,
    /// Der einmalige Hinweis zum Urheberrecht wurde bestätigt (Entscheidung 24).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub notice_seen: bool,
    /// Einbettungsmodell für alle Datenbanken; ohne gibt es nur die Volltextsuche.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedding: Option<EmbeddingCfg>,
    /// Abschnitte, die ein Chat im Modus „automatisch“ einfügt (1–10, Standard 5).
    pub auto_chunks: u8,
    /// Warteschlange angehalten (bleibt über einen Neustart).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
}

impl Default for KnowledgeSettings {
    fn default() -> Self {
        KnowledgeSettings { enabled: false, notice_seen: false, embedding: None, auto_chunks: AUTO_CHUNKS_DEFAULT, paused: false }
    }
}

impl KnowledgeSettings {
    pub fn is_default(&self) -> bool {
        *self == KnowledgeSettings::default()
    }

    /// Je Wert tolerant: Unlesbares ergibt den Standard, Zahlen auf ihre Grenzen.
    pub fn from_value(v: &Value) -> KnowledgeSettings {
        let d = KnowledgeSettings::default();
        let b = |k: &str, def: bool| v.get(k).and_then(Value::as_bool).unwrap_or(def);
        let embedding = v.get("embedding").and_then(|e| serde_json::from_value::<EmbeddingCfg>(e.clone()).ok()).filter(EmbeddingCfg::is_set);
        let auto = v.get("auto_chunks").and_then(Value::as_u64).map(|n| n.clamp(AUTO_CHUNKS_RANGE.0 as u64, AUTO_CHUNKS_RANGE.1 as u64) as u8).unwrap_or(d.auto_chunks);
        KnowledgeSettings { enabled: b("enabled", d.enabled), notice_seen: b("notice_seen", d.notice_seen), embedding, auto_chunks: auto, paused: b("paused", d.paused) }
    }

    pub fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<KnowledgeSettings, D::Error> {
        let v = Value::deserialize(d)?;
        Ok(KnowledgeSettings::from_value(&v))
    }

    /// Einbettungsmodell, falls eingerichtet.
    pub fn embedding(&self) -> Option<&EmbeddingCfg> {
        self.embedding.as_ref().filter(|e| e.is_set())
    }
}

impl<'de> Deserialize<'de> for KnowledgeSettings {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        KnowledgeSettings::lenient(d)
    }
}

/// Dateiname hinter dem letzten `/` oder `\` – unabhängig vom Betriebssystem, damit die Signatur
/// (und die Anzeige) auf allen Plattformen gleich ist, auch für Pfade aus Windows-Einstellungen.
fn file_name_any(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}
