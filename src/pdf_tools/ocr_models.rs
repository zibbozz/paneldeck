//! Modelle der eingebauten OCR-Engine *ocrs* (#524): zwei feste Dateien, nur nach Klick geladen, gepinnt per Adresse
//! (fester Stand des Hugging-Face-Repositorys `robertknight/ocrs`, das `robertknight/ocrs-models` als Quelle nennt),
//! Größe und SHA-256. Ablage im Modellordner unter `ocr/`. Vor jedem Laden werden Größe und Prüfsumme erneut geprüft –
//! eine veränderte Datei wird nie geladen.
//!
//! Lizenz der Modelle: CC-BY-SA 4.0 (trainiert auf HierText); Hinweis in `THIRD_PARTY.md`.

use super::{tr, Result, ToolError};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Eine Modelldatei.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelFile {
    /// Dateiname im Ordner `ocr/`.
    pub name: &'static str,
    pub url: &'static str,
    /// SHA-256 (klein, hex).
    pub sha256: &'static str,
    pub size: u64,
}

/// Fester Stand (Commit) von `huggingface.co/robertknight/ocrs`.
pub const REVISION: &str = "df0edd170279ab971b53e094c627255a87e1a503";

pub const DETECTION: ModelFile = ModelFile {
    name: "text-detection.rten",
    url: "https://huggingface.co/robertknight/ocrs/resolve/df0edd170279ab971b53e094c627255a87e1a503/text-detection-ssfbcj81.rten",
    sha256: "614aafabf27c94d386f7aa036c967c2e47e4b9938fa11531ca8f5698c1ca4c36",
    size: 2_523_564,
};

pub const RECOGNITION: ModelFile = ModelFile {
    name: "text-recognition.rten",
    url: "https://huggingface.co/robertknight/ocrs/resolve/df0edd170279ab971b53e094c627255a87e1a503/text-rec-checkpoint-s52qdbqt.rten",
    sha256: "606d9a0414c6b73c99df75b707c11c70d1c8b12e1d4f900922e185fc37bfca65",
    size: 9_716_444,
};

pub const MODELS: [ModelFile; 2] = [DETECTION, RECOGNITION];

/// Ordner der Modelle im Modellordner.
pub fn dir(models_root: &Path) -> PathBuf {
    models_root.join("ocr")
}

/// Summe der Downloadgrößen.
pub fn total_size() -> u64 {
    MODELS.iter().map(|m| m.size).sum()
}

/// Dateien, die fehlen oder die falsche Größe haben (schnelle Prüfung ohne Prüfsumme).
pub fn missing(dir: &Path) -> Vec<ModelFile> {
    MODELS.iter().copied().filter(|m| std::fs::metadata(dir.join(m.name)).map(|md| !md.is_file() || md.len() != m.size).unwrap_or(true)).collect()
}

/// Sind beide Modelle da (Größe stimmt)?
pub fn present(dir: &Path) -> bool {
    missing(dir).is_empty()
}

fn hex_digest(data: &[u8]) -> String {
    crate::app::update::sha256::hex(&crate::app::update::sha256::digest(data))
}

/// Modelldatei lesen und gegen Größe und SHA-256 prüfen.
pub fn read_verified(dir: &Path, m: &ModelFile) -> Result<Vec<u8>> {
    let p = dir.join(m.name);
    let md = std::fs::symlink_metadata(&p).map_err(|e| ToolError(format!("{} ({}): {e}", tr("OCR-Modell fehlt", "OCR model missing"), m.name)))?;
    if !md.is_file() || md.len() != m.size {
        return Err(ToolError(format!("{} ({})", tr("OCR-Modell hat die falsche Größe – bitte neu laden", "OCR model has the wrong size – please download it again"), m.name)));
    }
    let data = std::fs::read(&p).map_err(|e| ToolError(format!("{}: {e}", m.name)))?;
    if hex_digest(&data) != m.sha256 {
        return Err(ToolError(format!("{} ({})", tr("Prüfsumme des OCR-Modells stimmt nicht – bitte neu laden", "Checksum of the OCR model does not match – please download it again"), m.name)));
    }
    Ok(data)
}

/// Erlaubte Adressen für den Download: nur HTTPS zu `huggingface.co` und seinen Download-Servern (`*.hf.co`).
pub fn allowed_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.contains(['@', ':']) || host.is_empty() {
        return false;
    }
    let host = host.to_ascii_lowercase();
    host == "huggingface.co" || (host.ends_with(".hf.co") && host.len() > ".hf.co".len())
}

/// Lädt eine Datei: `fetch(url, sink)` liefert die Daten blockweise an `sink`. Geschrieben wird in eine neue Teildatei;
/// erst wenn Größe und SHA-256 stimmen, ersetzt sie die Zieldatei. Bei Fehlern bleibt nichts liegen.
pub fn install(dir: &Path, m: &ModelFile, fetch: &mut dyn FnMut(&str, &mut dyn FnMut(&[u8]) -> std::result::Result<(), String>) -> std::result::Result<(), String>) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).map_err(|e| ToolError(format!("{}: {e}", tr("Ordner nicht anlegbar", "Cannot create folder"))))?;
    let target = dir.join(m.name);
    let part = dir.join(format!(".{}.{}.part", m.name, std::process::id()));
    let _ = std::fs::remove_file(&part);
    let res = (|| -> std::result::Result<(), String> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&part).map_err(|e| e.to_string())?;
        let mut h = crate::app::update::sha256::Sha256::new();
        let mut n = 0u64;
        fetch(m.url, &mut |b| {
            n += b.len() as u64;
            if n > m.size {
                return Err(tr("Datei größer als erwartet", "File larger than expected"));
            }
            h.update(b);
            f.write_all(b).map_err(|e| e.to_string())
        })?;
        f.sync_all().map_err(|e| e.to_string())?;
        drop(f);
        if n != m.size {
            return Err(format!("{} ({n} / {})", tr("Größe stimmt nicht", "Size does not match"), m.size));
        }
        if crate::app::update::sha256::hex(&h.finish()) != m.sha256 {
            return Err(tr("Prüfsumme stimmt nicht", "Checksum does not match"));
        }
        std::fs::rename(&part, &target).map_err(|e| e.to_string())
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&part);
        return Err(ToolError(format!("{} ({}): {e}", tr("OCR-Modell nicht geladen", "OCR model not downloaded"), m.name)));
    }
    Ok(target)
}
