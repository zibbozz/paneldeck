//! Bildmodelle in den Modellordnern finden (#483): nur in den Wurzeln aus den Einstellungen (eigener Modellordner und
//! die Ordner, die der Nutzer selbst hinzufügt), je Art im passenden Unterordner, bis [`MAX_DEPTH`] Ebenen tief, ohne
//! Verknüpfungen zu folgen. `.safetensors` und `.gguf` gelten (im Ordner `detect` zusätzlich `.onnx`, #484); Pickle-Dateien (`.ckpt`, `.pt`, `.pth`, `.bin`) werden
//! mit Grund gelistet, aber nie benutzt. Die Köpfe werden je Datei (Pfad, Größe, Änderungszeit) zwischengespeichert.

use super::layout::{self, Category};
use super::meta::{self, Format, Info, MetaError};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

pub const MAX_DEPTH: usize = 4;
/// Höchstens so viele Dateien je Art und Wurzel.
pub const MAX_FILES: usize = 5000;

/// Warum eine Datei nicht benutzt wird.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// `.ckpt`/`.pt`/`.pth`/`.bin`: Pickle kann beim Laden Code ausführen.
    Pickle,
}

impl Refused {
    pub fn text(&self, lang: crate::state::Lang) -> &'static str {
        match self {
            Refused::Pickle => lang.t(
                "Pickle-Datei (.ckpt/.pt/.pth) – wird aus Sicherheitsgründen nicht geladen; bitte als .safetensors oder .gguf besorgen.",
                "Pickle file (.ckpt/.pt/.pth) – not loaded for safety reasons; please get it as .safetensors or .gguf.",
            ),
        }
    }
}

/// Eine gefundene Datei.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelFile {
    pub path: PathBuf,
    pub category: Category,
    /// Stelle der Wurzel in den Einstellungen (0 = eigener Modellordner).
    pub root: usize,
    /// Pfad relativ zum Unterordner der Art, mit `/` (Kennung in Anfragen an sd-server und in der Galerie).
    pub rel: String,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub format: Option<Format>,
    pub refused: Option<Refused>,
}

impl ModelFile {
    /// Anzeigename: Dateiname ohne Endung.
    pub fn name(&self) -> String {
        self.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
    }

    pub fn usable(&self) -> bool {
        self.refused.is_none() && self.format.is_some()
    }
}

/// Alles, was in den Wurzeln liegt.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub files: Vec<ModelFile>,
    /// Wurzeln, die fehlen oder nicht lesbar sind (z. B. Laufwerk nicht angeschlossen).
    pub missing_roots: Vec<PathBuf>,
}

impl Found {
    pub fn of(&self, cat: Category) -> impl Iterator<Item = &ModelFile> {
        self.files.iter().filter(move |f| f.category == cat)
    }

    /// Benutzbare Bildmodelle (Checkpoints).
    pub fn checkpoints(&self) -> Vec<&ModelFile> {
        self.of(Category::Checkpoint).filter(|f| f.usable()).collect()
    }

    /// Benutzbare Datei dieser Art mit genau diesem Pfad (#484: Modelle aus Ketten, Vorlagen und von Agenten müssen in
    /// einem Modellordner liegen – nie ein beliebiger Pfad).
    pub fn usable_at(&self, path: &Path, cat: Category) -> Option<&ModelFile> {
        self.find(path).filter(|f| f.category == cat && f.usable())
    }

    /// Benutzbare Datei dieser Art nach Kennung (`rel` wie in der Liste, mit `/`) oder Name (Dateiname ohne Endung, ohne
    /// Groß-/Kleinschreibung). Mehrdeutig (gleicher Name in mehreren Ordnern) = `Err` mit allen Treffern; `folder` wählt
    /// die Wurzel (0 = eigener Modellordner).
    pub fn lookup(&self, cat: Category, key: &str, folder: Option<usize>) -> Result<&ModelFile, Vec<&ModelFile>> {
        let key = key.trim().replace('\\', "/");
        let all: Vec<&ModelFile> = self.of(cat).filter(|f| f.usable() && folder.is_none_or(|r| f.root == r)).collect();
        let by_rel: Vec<&ModelFile> = all.iter().copied().filter(|f| f.rel.eq_ignore_ascii_case(&key)).collect();
        let hits = if by_rel.is_empty() { all.iter().copied().filter(|f| f.name().eq_ignore_ascii_case(&key)).collect() } else { by_rel };
        match hits.len() {
            1 => Ok(hits[0]),
            _ => Err(hits),
        }
    }

    pub fn find(&self, path: &Path) -> Option<&ModelFile> {
        let n = crate::launch::norm_path(&path.to_string_lossy());
        self.files.iter().find(|f| crate::launch::norm_path(&f.path.to_string_lossy()) == n)
    }
}

/// Alle Wurzeln durchsuchen (blockierend, im Hintergrund aufrufen). Die erste Wurzel ist der eigene Modellordner.
pub fn scan(roots: &[PathBuf]) -> Found {
    let mut out = Found::default();
    for (i, root) in roots.iter().enumerate() {
        if !root.is_dir() {
            out.missing_roots.push(root.clone());
            continue;
        }
        for cat in Category::ALL.into_iter().filter(|c| *c != Category::Llm) {
            for dir in layout::dirs_for(root, cat, i == 0) {
                let mut n = 0;
                walk(&dir, &dir, 0, &mut |path, m| {
                    if n >= MAX_FILES {
                        return;
                    }
                    // `.onnx` nur als Erkennungsmodell (#484), sonst wie eine fremde Datei übergangen.
                    let format = Format::of(path).filter(|f| *f != Format::Onnx || cat == Category::Detect);
                    let refused = meta::is_pickle(path).then_some(Refused::Pickle);
                    if format.is_none() && refused.is_none() {
                        return;
                    }
                    n += 1;
                    let rel = path.strip_prefix(&dir).map(|r| r.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join("/")).unwrap_or_default();
                    out.files.push(ModelFile { path: path.to_path_buf(), category: cat, root: i, rel, size: m.len(), modified: m.modified().ok(), format, refused });
                });
            }
        }
    }
    out.files.sort_by(|a, b| (a.category, a.root, a.rel.to_lowercase()).cmp(&(b.category, b.root, b.rel.to_lowercase())));
    out
}

fn walk(dir: &Path, base: &Path, depth: usize, f: &mut dyn FnMut(&Path, &std::fs::Metadata)) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.eq_ignore_ascii_case(layout::PLACEHOLDER) {
            continue;
        }
        let p = e.path();
        // Verknüpfungen nie folgen (auch keine Junctions unter Windows).
        let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
        if m.file_type().is_symlink() || is_reparse(&m) {
            continue;
        }
        if m.is_dir() {
            if depth + 1 < MAX_DEPTH {
                walk(&p, base, depth + 1, f);
            }
        } else if m.is_file() {
            f(&p, &m);
        }
    }
}

#[cfg(windows)]
fn is_reparse(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_reparse(_m: &std::fs::Metadata) -> bool {
    false
}

type Stamp = (PathBuf, u64, Option<SystemTime>);

fn cache() -> &'static Mutex<Vec<(Stamp, Result<Info, MetaError>)>> {
    static C: Mutex<Vec<(Stamp, Result<Info, MetaError>)>> = Mutex::new(Vec::new());
    &C
}

/// Kopf einer Datei (zwischengespeichert je Pfad, Größe und Änderungszeit; blockierend).
pub fn info(path: &Path) -> Result<Info, MetaError> {
    let m = std::fs::metadata(path).map_err(|e| MetaError::Io(e.to_string()))?;
    let st: Stamp = (path.to_path_buf(), m.len(), m.modified().ok());
    if let Some((_, r)) = cache().lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(s, _)| *s == st) {
        return r.clone();
    }
    let r = meta::read_file(path);
    let mut g = cache().lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|(s, _)| s.0 != st.0);
    if g.len() > 2000 {
        drop(g.remove(0));
    }
    g.push((st, r.clone()));
    r
}

/// Wie [`info`], ohne auf die Platte zu warten (Oberfläche): `None`, solange der Kopf im Hintergrund gelesen wird.
pub fn info_now(path: &Path) -> Option<Result<Info, MetaError>> {
    static BUSY: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let m = std::fs::metadata(path).ok()?;
    let st: Stamp = (path.to_path_buf(), m.len(), m.modified().ok());
    if let Some((_, r)) = cache().lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(s, _)| *s == st) {
        return Some(r.clone());
    }
    let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    if !busy.iter().any(|p| p == path) && busy.len() < 8 {
        busy.push(path.to_path_buf());
        let p = path.to_path_buf();
        std::thread::spawn(move || {
            let _ = info(&p);
            BUSY.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| *x != p);
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_found_by_category_and_pickle_files_are_refused() {
        let base = std::env::temp_dir().join(format!("pd-img-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let own = base.join("models");
        let extra = base.join("webui");
        layout::ensure(&own).unwrap();
        std::fs::create_dir_all(own.join("checkpoints").join("xl").join("deep")).unwrap();
        std::fs::write(own.join("checkpoints").join("sd15.safetensors"), meta::tests::sd15_checkpoint()).unwrap();
        std::fs::write(own.join("checkpoints").join("xl").join("b.GGUF"), b"GGUF").unwrap();
        std::fs::write(own.join("checkpoints").join("old.ckpt"), b"pickle").unwrap();
        std::fs::write(own.join("checkpoints").join("notes.txt"), b"x").unwrap();
        std::fs::write(own.join("loras").join("style.safetensors"), b"x").unwrap();
        // zu tief
        let deep = own.join("checkpoints").join("1").join("2").join("3").join("4");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("too-deep.safetensors"), b"x").unwrap();
        // weiterer Ordner mit WebUI-Namen
        std::fs::create_dir_all(extra.join("Stable-diffusion")).unwrap();
        std::fs::write(extra.join("Stable-diffusion").join("w.safetensors"), b"x").unwrap();
        let f = scan(&[own.clone(), extra.clone(), base.join("gone")]);
        assert_eq!(f.missing_roots, vec![base.join("gone")]);
        let ck: Vec<(&str, usize)> = f.of(Category::Checkpoint).map(|m| (m.rel.as_str(), m.root)).collect();
        assert_eq!(ck, vec![("old.ckpt", 0), ("sd15.safetensors", 0), ("xl/b.GGUF", 0), ("w.safetensors", 1)]);
        let old = f.of(Category::Checkpoint).find(|m| m.rel == "old.ckpt").unwrap();
        assert_eq!((old.refused.clone(), old.usable()), (Some(Refused::Pickle), false));
        assert_eq!(f.checkpoints().len(), 3);
        assert_eq!(f.of(Category::Lora).count(), 1);
        assert!(f.files.iter().all(|m| !m.rel.contains(layout::PLACEHOLDER) && !m.rel.contains("too-deep")));
        let sd = f.find(&own.join("checkpoints").join("sd15.safetensors")).unwrap();
        assert_eq!(sd.name(), "sd15");
        let i = info(&sd.path).unwrap();
        assert_eq!((i.kind, i.family), (meta::Kind::Checkpoint, meta::Family::Sd1));
        assert!(info(&own.join("checkpoints").join("xl").join("b.GGUF")).is_err(), "abgeschnittenes GGUF");
        // #484: Text-Encoder, ControlNet und Erkennung (.onnx nur dort)
        std::fs::write(own.join("text_encoders").join("t5xxl_fp16.safetensors"), b"x").unwrap();
        std::fs::write(own.join("controlnet").join("canny.safetensors"), b"x").unwrap();
        std::fs::write(own.join("detect").join("face_yolov8n.onnx"), b"x").unwrap();
        std::fs::write(own.join("checkpoints").join("stray.onnx"), b"x").unwrap();
        let f = scan(&[own.clone()]);
        assert_eq!(f.of(Category::TextEncoder).map(|m| m.rel.as_str()).collect::<Vec<_>>(), vec!["t5xxl_fp16.safetensors"]);
        assert_eq!(f.of(Category::ControlNet).count(), 1);
        let det: Vec<_> = f.of(Category::Detect).collect();
        assert_eq!((det.len(), det[0].format), (1, Some(Format::Onnx)));
        assert!(!f.files.iter().any(|m| m.rel == "stray.onnx"), ".onnx nur im Ordner detect");
        assert_eq!(f.lookup(Category::Checkpoint, "SD15", None).map(|m| m.rel.as_str()), Ok("sd15.safetensors"));
        assert_eq!(f.lookup(Category::Checkpoint, "xl/b.gguf", Some(0)).map(|m| m.rel.as_str()), Ok("xl/b.GGUF"));
        assert!(f.lookup(Category::Checkpoint, "old", None).is_err(), "Pickle nie");
        assert!(f.lookup(Category::Checkpoint, "sd15", Some(1)).is_err());
        assert!(f.usable_at(&own.join("controlnet").join("canny.safetensors"), Category::ControlNet).is_some());
        assert!(f.usable_at(&own.join("controlnet").join("canny.safetensors"), Category::Lora).is_none());
        assert!(f.usable_at(&base.join("elsewhere.safetensors"), Category::Checkpoint).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
