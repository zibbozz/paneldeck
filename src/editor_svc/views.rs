//! Einstellungen der Ansichten im Editor (3.11.0): Feld `views` im Objekt `editor` von `settings.json` (öffentliches
//! Datenformat, nur additiv). Fehlt es, gelten die Standards; falsche Typen ergeben den Standard des Werts.
//!
//! * `image_view` (#522, Standard an): Bilder öffnen in der Bildansicht; aus = wie früher als Text.
//! * `image_memory_mb` (#522): Speichergrenze für ein Bild in MB, 0 = automatisch (das Kleinere von 1 GB und 25 % RAM).
//! * `md_mode` (#526): Modus neuer Markdown-Dateien: `text` (Standard), `view`, `split`. Der Modus je Datei wird gemerkt.
//! * `md_emoji` (#526, Standard an): `:smile:`-Kürzel als Emoji.
//! * `md_math`/`md_mermaid` (#526, Standard an): Formeln und Mermaid-Diagramme in der Ansicht zeichnen.
//! * `md_web_links_ask` (#526, Standard an, Rückfrage vor dem Öffnen im Browser).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Grenzen der Speichergrenze für Bilder (MB).
pub const IMAGE_MEMORY_MB_RANGE: (u32, u32) = (64, 65_536);

/// Modus einer Markdown-Datei im Editor (#526).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MdMode {
    /// Nur der Text (Standard).
    #[default]
    Text,
    /// Nur die gerenderte Ansicht.
    View,
    /// Text und Ansicht nebeneinander.
    Split,
}

impl MdMode {
    pub fn from_id(s: &str) -> Option<MdMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "text" => Some(MdMode::Text),
            "view" => Some(MdMode::View),
            "split" => Some(MdMode::Split),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            MdMode::Text => "text",
            MdMode::View => "view",
            MdMode::Split => "split",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewSettings {
    pub image_view: bool,
    pub image_memory_mb: u32,
    pub md_mode: MdMode,
    pub md_emoji: bool,
    pub md_math: bool,
    pub md_mermaid: bool,
}

impl Default for ViewSettings {
    fn default() -> Self {
        ViewSettings { image_view: true, image_memory_mb: 0, md_mode: MdMode::Text, md_emoji: true, md_math: true, md_mermaid: true }
    }
}

impl ViewSettings {
    /// Tolerant aus einem JSON-Wert lesen.
    pub fn from_value(v: Option<&Value>) -> ViewSettings {
        let d = ViewSettings::default();
        let Some(o) = v.and_then(Value::as_object) else { return d };
        let on = |k: &str, def: bool| o.get(k).and_then(Value::as_bool).unwrap_or(def);
        ViewSettings {
            image_view: on("image_view", d.image_view),
            image_memory_mb: match o.get("image_memory_mb").and_then(Value::as_u64) {
                Some(0) | None => 0,
                Some(n) => n.clamp(IMAGE_MEMORY_MB_RANGE.0 as u64, IMAGE_MEMORY_MB_RANGE.1 as u64) as u32,
            },
            md_mode: o.get("md_mode").and_then(Value::as_str).and_then(MdMode::from_id).unwrap_or_default(),
            md_emoji: on("md_emoji", d.md_emoji),
            md_math: on("md_math", d.md_math),
            md_mermaid: on("md_mermaid", d.md_mermaid),
        }
    }

    /// Speichergrenze für ein Bild in Bytes.
    pub fn image_memory_bytes(&self) -> u64 {
        if self.image_memory_mb == 0 { crate::imageview::default_memory_limit() } else { u64::from(self.image_memory_mb) << 20 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_and_tolerant_reading() {
        let d = ViewSettings::default();
        assert!(d.image_view && d.md_emoji && d.md_math && d.md_mermaid);
        assert_eq!((d.image_memory_mb, d.md_mode), (0, MdMode::Text));
        assert_eq!(ViewSettings::from_value(None), d);
        let s = ViewSettings::from_value(Some(&json!({"image_view": false, "image_memory_mb": 5, "md_mode": "SPLIT", "md_emoji": "x"})));
        assert!(!s.image_view && s.md_emoji);
        assert_eq!((s.image_memory_mb, s.md_mode), (IMAGE_MEMORY_MB_RANGE.0, MdMode::Split));
        assert_eq!(ViewSettings::from_value(Some(&json!({"image_memory_mb": 0}))).image_memory_mb, 0);
        assert_eq!(ViewSettings::from_value(Some(&json!({"image_memory_mb": 2048}))).image_memory_bytes(), 2048 << 20);
        assert_eq!(ViewSettings::from_value(Some(&json!(7))), d);
    }
}
