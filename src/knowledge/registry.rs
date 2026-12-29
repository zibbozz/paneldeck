//! Liste der Wissensdatenbanken: `knowledge/bases.json` (**internes** Format, darf sich ändern; Entscheidung vom
//! 2026-12-04). Je Datenbank Name, Projekt, privat, Sicherung und die Einstellungen für Chunking und Modelle. Die Inhalte
//! liegen in `knowledge/<id>.db` (`store`).

use super::ModelRef;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE: &str = "bases.json";
const VERSION: u32 = 1;

pub const CHUNK_TOKENS_DEFAULT: u32 = 800;
pub const CHUNK_TOKENS_RANGE: (u32, u32) = (200, 2000);
pub const OVERLAP_DEFAULT: u8 = 15;
pub const OVERLAP_RANGE: (u8, u8) = (0, 50);
pub const QUESTIONS_DEFAULT: u8 = 3;
pub const QUESTIONS_RANGE: (u8, u8) = (0, 10);
/// Höchstlänge eines Namens (Zeichen).
pub const NAME_MAX: usize = 60;

/// Eine Wissensdatenbank.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BaseInfo {
    /// Dateiname ohne `.db` (nur `a-z`, `0-9`, `-`; vergeben von [`new_id`], nie vom Nutzer frei gewählt).
    pub id: String,
    pub name: String,
    /// Seitenleisten-Projekt; `None` = „Allgemein“ (Entscheidung 20: neue Datenbanken gehören zu „Allgemein“).
    pub project: Option<u64>,
    /// Privat: für Agenten über MCP unsichtbar, im eigenen Chat nutzbar (Entscheidung 22).
    pub private: bool,
    /// In die Komplett-Sicherung aufnehmen (Entscheidung 23, Standard aus).
    pub backup: bool,
    pub chunk_tokens: u32,
    pub overlap_percent: u8,
    /// Erzeugte Fragen je Abschnitt (0–10, Standard 3).
    pub questions: u8,
    /// Kapitel-Zusammenfassungen und Stichwörter erzeugen.
    pub summaries: bool,
    pub keywords: bool,
    /// Textmodell für die Extras; `None` = das zuletzt gewählte Chat-Modell (Entscheidung 13).
    pub text_model: Option<ModelRef>,
    /// Modell mit Bildverständnis; `None` = das Textmodell. Ohne Bildverständnis werden Bilder übersprungen und markiert.
    pub vision_model: Option<ModelRef>,
    pub created: u64,
}

impl Default for BaseInfo {
    fn default() -> Self {
        BaseInfo {
            id: String::new(),
            name: String::new(),
            project: None,
            private: false,
            backup: false,
            chunk_tokens: CHUNK_TOKENS_DEFAULT,
            overlap_percent: OVERLAP_DEFAULT,
            questions: QUESTIONS_DEFAULT,
            summaries: true,
            keywords: true,
            text_model: None,
            vision_model: None,
            created: 0,
        }
    }
}

impl BaseInfo {
    /// Zahlen auf ihre Grenzen, Name gekürzt und ohne Steuerzeichen.
    pub fn sanitize(&mut self) {
        self.chunk_tokens = self.chunk_tokens.clamp(CHUNK_TOKENS_RANGE.0, CHUNK_TOKENS_RANGE.1);
        self.overlap_percent = self.overlap_percent.clamp(OVERLAP_RANGE.0, OVERLAP_RANGE.1);
        self.questions = self.questions.clamp(QUESTIONS_RANGE.0, QUESTIONS_RANGE.1);
        self.name = clean_name(&self.name);
        if self.text_model.as_ref().is_some_and(ModelRef::is_empty) {
            self.text_model = None;
        }
        if self.vision_model.as_ref().is_some_and(ModelRef::is_empty) {
            self.vision_model = None;
        }
    }

    pub fn db_path(&self, data: &Path) -> PathBuf {
        super::dir(data).join(format!("{}.db", self.id))
    }
}

/// Name ohne Steuerzeichen, höchstens [`NAME_MAX`] Zeichen, getrimmt.
pub fn clean_name(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(NAME_MAX).collect::<String>().trim().to_string()
}

/// Ist das eine Kennung, wie [`new_id`] sie vergibt? (Schutz vor Pfaden aus einer veränderten `bases.json`.)
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 48 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !id.starts_with('-')
}

/// Neue Kennung aus dem Namen (nur `a-z0-9-`, eindeutig in `taken`).
pub fn new_id(name: &str, taken: &[String]) -> String {
    let mut base: String = name
        .chars()
        .map(|c| match c {
            'ä' | 'Ä' => 'a',
            'ö' | 'Ö' => 'o',
            'ü' | 'Ü' => 'u',
            'ß' => 's',
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            _ => '-',
        })
        .collect();
    while base.contains("--") {
        base = base.replace("--", "-");
    }
    let mut base = base.trim_matches('-').chars().take(32).collect::<String>().trim_end_matches('-').to_string();
    if base.is_empty() {
        base = "base".into();
    }
    // Reservierte Gerätenamen unter Windows (`con.db` …) nie.
    if ["con", "prn", "aux", "nul", "com1", "lpt1"].contains(&base.as_str()) {
        base.push_str("-kb");
    }
    if !taken.iter().any(|t| t == &base) {
        return base;
    }
    (2..).map(|n| format!("{base}-{n}")).find(|c| !taken.iter().any(|t| t == c)).unwrap_or(base)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Registry {
    pub version: u32,
    pub bases: Vec<BaseInfo>,
}

impl Registry {
    /// Lesen; fehlt die Datei oder ist sie unlesbar, eine leere Liste. Ungültige Kennungen fallen weg.
    pub fn load(data: &Path) -> Registry {
        let p = super::dir(data).join(FILE);
        let Ok(bytes) = std::fs::read(&p) else { return Registry { version: VERSION, bases: Vec::new() } };
        let text = String::from_utf8_lossy(&bytes);
        // Eintrag für Eintrag: ein kaputter Eintrag (falscher Typ, fehlende Kennung) kostet nur sich selbst, nicht die Liste.
        let v: serde_json::Value = serde_json::from_str(crate::state::strip_bom(&text)).unwrap_or_default();
        let bases = v.get("bases").and_then(|b| b.as_array()).map(|a| a.iter().filter_map(|x| serde_json::from_value::<BaseInfo>(x.clone()).ok()).collect()).unwrap_or_default();
        let mut r = Registry { version: VERSION, bases };
        r.bases.retain(|b| valid_id(&b.id));
        let mut seen = std::collections::HashSet::new();
        r.bases.retain(|b| seen.insert(b.id.clone()));
        for b in &mut r.bases {
            b.sanitize();
        }
        r
    }

    pub fn save(&self, data: &Path) -> Result<(), String> {
        let dir = super::dir(data);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::state::write_atomic(&dir.join(FILE), &json).map_err(|e| e.to_string())
    }

    pub fn get(&self, id: &str) -> Option<&BaseInfo> {
        self.bases.iter().find(|b| b.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut BaseInfo> {
        self.bases.iter_mut().find(|b| b.id == id)
    }

    /// Neue Datenbank anlegen (Projekt „Allgemein“); liefert ihre Kennung.
    pub fn add(&mut self, name: &str) -> String {
        let taken: Vec<String> = self.bases.iter().map(|b| b.id.clone()).collect();
        let name = clean_name(name);
        let id = new_id(&name, &taken);
        let mut b = BaseInfo { id: id.clone(), name: if name.is_empty() { id.clone() } else { name }, created: super::now_secs(), ..Default::default() };
        b.sanitize();
        self.bases.push(b);
        id
    }

    /// Datenbank anhand von Kennung oder Name (Groß/Klein egal) finden.
    pub fn find(&self, key: &str) -> Option<&BaseInfo> {
        let k = key.trim();
        self.bases.iter().find(|b| b.id == k).or_else(|| self.bases.iter().find(|b| b.name.eq_ignore_ascii_case(k)))
    }
}

/// Soll diese Datei der Komplett-Sicherung wegfallen? (`rel` = Pfad relativ zum Datenordner.) Wissensdatenbanken nur
/// mit dem Schalter „In die Sicherung“ (Standard aus); `bases.json` immer.
pub fn backup_excluded(data: &Path, rel: &[String]) -> bool {
    if rel.len() != 2 || !rel[0].eq_ignore_ascii_case(super::DIR) {
        return false;
    }
    let name = rel[1].to_ascii_lowercase();
    let stem = name.strip_suffix(".db").or_else(|| name.strip_suffix(".db-journal")).or_else(|| name.strip_suffix(".db-wal")).or_else(|| name.strip_suffix(".db-shm"));
    match stem {
        Some(id) => {
            if name.ends_with("-journal") || name.ends_with("-wal") || name.ends_with("-shm") {
                return true;
            }
            !Registry::load(data).get(id).is_some_and(|b| b.backup)
        }
        None => false,
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Momentaufnahme für Chats und Werkzeuge ohne Zugriff auf die App (je Änderung von der App veröffentlicht).

/// Kurzangaben einer Datenbank für die Auswahl im Chat.
#[derive(Clone, Debug, PartialEq)]
pub struct BaseBrief {
    pub id: String,
    pub name: String,
    pub project: Option<u64>,
    pub private: bool,
}

static SNAPSHOT: std::sync::Mutex<Vec<BaseBrief>> = std::sync::Mutex::new(Vec::new());

pub fn publish(r: &Registry) {
    let v = r.bases.iter().map(|b| BaseBrief { id: b.id.clone(), name: b.name.clone(), project: b.project, private: b.private }).collect();
    *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

pub fn snapshot() -> Vec<BaseBrief> {
    SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
