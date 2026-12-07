//! Zoom und Position je PDF merken (Entscheidung J): `pdf-view.json` im Datenordner, höchstens [`MAX_ENTRIES`]
//! Dateien (die ältesten fallen weg). Internes Format (nicht Teil der öffentlichen Datenformate).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const FILE: &str = "pdf-view.json";
pub const MAX_ENTRIES: usize = 300;

/// Zoom einer PDF-Ansicht.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Zoom {
    /// Breite einpassen (Standard).
    #[default]
    FitWidth,
    /// Ganze Seite einpassen.
    FitPage,
    /// Fester Faktor (1.0 = 100 %, 72 dpi × Bildschirmskalierung).
    Factor(f32),
}

impl Zoom {
    pub fn clamp(self) -> Zoom {
        match self {
            Zoom::Factor(f) if f.is_finite() => Zoom::Factor(f.clamp(MIN_ZOOM, MAX_ZOOM)),
            Zoom::Factor(_) => Zoom::FitWidth,
            z => z,
        }
    }
}

pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 8.0;

/// Gemerkte Ansicht einer Datei.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct View {
    /// Seite oben (ab 0) und Anteil, wie weit sie schon gescrollt ist (0..1).
    pub page: usize,
    pub frac: f32,
    pub zoom: Zoom,
    /// Miniaturen-Leiste offen.
    #[serde(default = "yes")]
    pub thumbs: bool,
    /// Zeitpunkt (Sekunden seit 1970) – die ältesten fallen bei zu vielen Einträgen weg.
    pub at: u64,
}

fn yes() -> bool {
    true
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    files: BTreeMap<String, View>,
}

fn key(path: &Path) -> String {
    let s = path.to_string_lossy().to_string();
    if cfg!(windows) { s.to_lowercase() } else { s }
}

fn read(dir: &Path) -> Store {
    std::fs::read_to_string(dir.join(FILE)).ok().and_then(|t| serde_json::from_str(crate::state::strip_bom(&t)).ok()).unwrap_or_default()
}

/// Gemerkte Ansicht einer Datei (falls vorhanden).
pub fn load(dir: &Path, path: &Path) -> Option<View> {
    read(dir).files.get(&key(path)).copied().map(|mut v| {
        v.zoom = v.zoom.clamp();
        v.frac = if v.frac.is_finite() { v.frac.clamp(0.0, 1.0) } else { 0.0 };
        v
    })
}

/// Ansicht merken (schreibt die Datei; Fehler werden ignoriert – nur Komfort).
pub fn store(dir: &Path, path: &Path, mut v: View) {
    let mut s = read(dir);
    v.at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    s.files.insert(key(path), v);
    while s.files.len() > MAX_ENTRIES {
        let Some(oldest) = s.files.iter().min_by_key(|(_, v)| v.at).map(|(k, _)| k.clone()) else { break };
        s.files.remove(&oldest);
    }
    if let Ok(t) = serde_json::to_string(&s) {
        let _ = crate::state::write_atomic(&dir.join(FILE), t.as_bytes());
    }
}
