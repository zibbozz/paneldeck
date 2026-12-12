//! Vorlagen für Werkzeugketten (#524, Entscheidung J/M): die gewählten Schritte und Optionen einer Kette unter einem
//! Namen im Datenordner (`pdf-chains.json`). **Passwörter werden nie gespeichert** – eine Vorlage merkt sich beim
//! Schritt *Schützen* nur die Rechte; die Passwörter fragt das Fenster bei jedem Lauf neu ab.

use super::compress::Level;
use super::ocr::OcrOpts;
use super::protect::Rights;
use std::path::{Path, PathBuf};

/// Dateiname im Datenordner.
pub const FILE: &str = "pdf-chains.json";
/// Höchstens so viele Vorlagen.
pub const MAX_TEMPLATES: usize = 100;
/// Längster Name (Zeichen).
pub const MAX_NAME: usize = 80;

/// Eine gespeicherte Kette: Komprimieren → OCR → Schützen (jeweils optional, in dieser Reihenfolge).
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct ChainTemplate {
    pub name: String,
    #[serde(default)]
    pub compress: Option<Level>,
    #[serde(default)]
    pub ocr: Option<OcrOpts>,
    /// Schützen mit diesen Rechten (Passwörter nie gespeichert).
    #[serde(default)]
    pub protect: Option<Rights>,
}

impl ChainTemplate {
    /// Vorlage ohne Rechnerpfade (der Modellordner kommt bei jedem Lauf aus den Einstellungen).
    pub fn new(name: &str, compress: Option<Level>, ocr: Option<OcrOpts>, protect: Option<Rights>) -> Self {
        let ocr = ocr.map(|o| OcrOpts { models_dir: None, ..o });
        ChainTemplate { name: clean_name(name), compress, ocr, protect }
    }
}

#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
struct FileData {
    #[serde(default)]
    templates: Vec<ChainTemplate>,
}

/// Pfad der Datei im Datenordner.
pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE)
}

/// Name ohne Steuerzeichen, getrimmt und gekürzt.
pub fn clean_name(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(MAX_NAME).collect()
}

/// Vorlagen laden (fehlende/unlesbare Datei = keine; eine unlesbare wird wie alle Datendateien beiseitegelegt).
pub fn load(data_dir: &Path) -> Vec<ChainTemplate> {
    let mut v = crate::state::load_json::<FileData>(&path(data_dir)).map(|d| d.templates).unwrap_or_default();
    v.retain(|t| !t.name.is_empty());
    for t in &mut v {
        t.name = clean_name(&t.name);
        if let Some(o) = &mut t.ocr {
            o.models_dir = None;
        }
    }
    v.truncate(MAX_TEMPLATES);
    v
}

/// Vorlagen atomar speichern.
pub fn save(data_dir: &Path, templates: &[ChainTemplate]) -> std::io::Result<()> {
    let data = FileData { templates: templates.iter().take(MAX_TEMPLATES).cloned().collect() };
    let s = serde_json::to_string_pretty(&data).map_err(std::io::Error::other)?;
    crate::state::write_atomic(&path(data_dir), s.as_bytes())
}

/// Vorlage einfügen oder gleichnamige (ohne Groß-/Kleinschreibung) ersetzen; `Err` = Grund.
pub fn upsert(list: &mut Vec<ChainTemplate>, t: ChainTemplate) -> std::result::Result<(), &'static str> {
    if t.name.is_empty() {
        return Err("name");
    }
    if t.compress.is_none() && t.ocr.is_none() && t.protect.is_none() {
        return Err("empty");
    }
    let key = t.name.to_lowercase();
    match list.iter().position(|x| x.name.to_lowercase() == key) {
        Some(i) => list[i] = t,
        None if list.len() >= MAX_TEMPLATES => return Err("full"),
        None => list.push(t),
    }
    Ok(())
}
