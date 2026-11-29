//! Suche nach GGUF-Modellen (#404) – nur in den Ordnern, die der Nutzer eingetragen hat (samt Unterordnern), wenn
//! *Einstellungen → Modelle* geöffnet wird oder auf „Erneut suchen“. Keine fremden Ordner anderer Programme, keine
//! Ollama-Blobs. Funde sind nur Vorschläge; übernommen wird nichts ohne Klick. Projektoren (`mmproj`) werden nie als
//! Chat-Modell angeboten, geteilte Modelle nur mit ihrem ersten Teil. Ordner-Verknüpfungen werden nicht verfolgt.

use super::gguf::{self, GgufInfo, Limits};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Grenzen der Suche.
pub const MAX_DEPTH: usize = 8;
pub const MAX_ENTRIES: usize = 50_000;
pub const MAX_FOUND: usize = 500;

/// Ein gefundenes Modell.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// Vorschlag für den Namen (Dateiname ohne `.gguf` und Teilnummer).
    pub name: String,
    pub path: PathBuf,
    /// Größe in Bytes (bei geteilten Modellen alle vorhandenen Teile).
    pub size: u64,
    /// Teile insgesamt (1 = ungeteilt) und gefundene.
    pub parts: u32,
    pub parts_found: u32,
    pub info: GgufInfo,
    /// Projektoren im selben Ordner (Vorschlag für `--mmproj`).
    pub projectors: Vec<PathBuf>,
}

/// Ergebnis einer Suche.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScanResult {
    pub found: Vec<Found>,
    /// Ordner, die sich nicht lesen ließen (für einen Hinweis).
    pub unreadable: Vec<String>,
    /// Dateien mit kaputtem Kopf.
    pub broken: Vec<PathBuf>,
    /// Grenze erreicht (zu viele Einträge).
    pub truncated: bool,
}

type Stamp = (PathBuf, u64, Option<std::time::SystemTime>);

/// Zwischenspeicher der Köpfe (Pfad, Größe, Änderungszeit).
fn header_cache() -> &'static Mutex<Vec<(Stamp, Result<GgufInfo, gguf::GgufError>)>> {
    static C: Mutex<Vec<(Stamp, Result<GgufInfo, gguf::GgufError>)>> = Mutex::new(Vec::new());
    &C
}

/// Kopf einer Datei (zwischengespeichert).
pub fn header(path: &Path) -> Result<GgufInfo, gguf::GgufError> {
    let m = std::fs::metadata(path).map_err(|e| gguf::GgufError::Io(e.to_string()))?;
    let st = (path.to_path_buf(), m.len(), m.modified().ok());
    if let Some((_, r)) = header_cache().lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(s, _)| *s == st) {
        return r.clone();
    }
    let r = gguf::read_file(path, Limits::default());
    let mut g = header_cache().lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|(s, _)| s.0 != st.0);
    if g.len() > 2000 {
        drop(g.remove(0));
    }
    g.push((st, r.clone()));
    r
}

/// Wie [`header`], aber ohne zu warten: liegt der Kopf noch nicht im Zwischenspeicher, wird er im Hintergrund gelesen
/// und `None` geliefert (für die Oberfläche und MCP-Antworten im Hauptdurchgang – eine langsame Platte hält sie nie auf).
pub fn header_now(path: &Path) -> Option<Result<GgufInfo, gguf::GgufError>> {
    static BUSY: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let m = std::fs::metadata(path).ok()?;
    let st = (path.to_path_buf(), m.len(), m.modified().ok());
    if let Some((_, r)) = header_cache().lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(s, _)| *s == st) {
        return Some(r.clone());
    }
    let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    if !busy.iter().any(|p| p == path) && busy.len() < 8 {
        busy.push(path.to_path_buf());
        let p = path.to_path_buf();
        std::thread::spawn(move || {
            let _ = header(&p);
            BUSY.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| *x != p);
        });
    }
    None
}

fn is_gguf(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".gguf")
}

/// Ordner durchsuchen (ohne Verknüpfungen auf Ordner, höchstens [`MAX_DEPTH`] tief).
pub fn scan(dirs: &[String]) -> ScanResult {
    let mut res = ScanResult::default();
    let mut files: Vec<(PathBuf, u64)> = Vec::new();
    let mut seen = 0usize;
    for d in dirs {
        let root = PathBuf::from(d);
        if !root.is_dir() {
            res.unreadable.push(d.clone());
            continue;
        }
        let mut stack = vec![(root, 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                res.unreadable.push(dir.display().to_string());
                continue;
            };
            for e in rd.flatten() {
                seen += 1;
                if seen > MAX_ENTRIES {
                    res.truncated = true;
                    break;
                }
                let Ok(ft) = e.file_type() else { continue };
                let p = e.path();
                if ft.is_dir() {
                    if depth + 1 < MAX_DEPTH {
                        stack.push((p, depth + 1));
                    }
                } else if is_gguf(&e.file_name().to_string_lossy()) {
                    // Datei oder Verknüpfung auf eine Datei (Hugging-Face-Cache): Größe der Zieldatei.
                    if let Ok(m) = std::fs::metadata(&p) {
                        if m.is_file() {
                            files.push((p, m.len()));
                        }
                    }
                }
            }
        }
    }
    files.sort();
    files.dedup_by(|a, b| a.0 == b.0);
    // Projektoren je Ordner
    let mut projectors: std::collections::HashMap<PathBuf, Vec<PathBuf>> = std::collections::HashMap::new();
    let mut models = Vec::new();
    for (p, size) in &files {
        let fname = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let parent = p.parent().map(Path::to_path_buf).unwrap_or_default();
        if gguf::is_projector_name(&fname) {
            projectors.entry(parent).or_default().push(p.clone());
            continue;
        }
        // Weitere Teile eines geteilten Modells: nur der erste wird gelistet.
        if let Some((no, _)) = gguf::split_part(&fname) {
            if no != 1 {
                continue;
            }
        }
        match header(p) {
            Ok(info) if info.is_projector() => projectors.entry(parent).or_default().push(p.clone()),
            Ok(info) => models.push((p.clone(), *size, fname, info)),
            Err(_) => res.broken.push(p.clone()),
        }
    }
    for (p, size, fname, info) in models {
        let parent = p.parent().map(Path::to_path_buf).unwrap_or_default();
        let (parts, parts_found, total) = match gguf::split_part(&fname) {
            Some((_, total)) => {
                let stem = gguf::model_stem(&fname);
                let mut found = 0;
                let mut bytes = 0;
                for (q, s) in &files {
                    let n = q.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    if q.parent() == Some(parent.as_path()) && gguf::model_stem(&n) == stem && gguf::split_part(&n).is_some_and(|(_, t)| t == total) {
                        found += 1;
                        bytes += s;
                    }
                }
                (total, found, bytes)
            }
            None => (1, 1, size),
        };
        res.found.push(Found { name: gguf::model_stem(&fname), path: p, size: total, parts, parts_found, info, projectors: projectors.get(&parent).cloned().unwrap_or_default() });
        if res.found.len() >= MAX_FOUND {
            res.truncated = true;
            break;
        }
    }
    unique_names(&mut res.found);
    res
}

/// Gleiche Namen bekommen den Ordner davor (`<ordner>/<name>`).
pub fn unique_names(found: &mut [Found]) {
    let mut count: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for f in found.iter() {
        *count.entry(f.name.clone()).or_default() += 1;
    }
    for f in found.iter_mut() {
        if count[&f.name] > 1 {
            let dir = f.path.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if !dir.is_empty() {
                f.name = format!("{dir}/{}", f.name);
            }
        }
    }
}

/// Freier Name für ein neues Modell (`name`, sonst `name (2)` …).
pub fn free_name(base: &str, taken: &[String]) -> String {
    if !taken.iter().any(|t| t == base) {
        return base.to_string();
    }
    (2..).map(|i| format!("{base} ({i})")).find(|n| !taken.contains(n)).unwrap_or_default()
}

/// Suche im Hintergrund.
pub struct Scanner {
    rx: Option<std::sync::mpsc::Receiver<ScanResult>>,
    /// Letztes Ergebnis je Server.
    pub last: Option<ScanResult>,
    /// Ordner, für die `last` gilt.
    pub dirs: Vec<String>,
}

impl Default for Scanner {
    fn default() -> Self {
        Scanner { rx: None, last: None, dirs: Vec::new() }
    }
}

impl Scanner {
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    pub fn start(&mut self, dirs: Vec<String>, repaint: std::sync::Arc<dyn Fn() + Send + Sync>) {
        if self.busy() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.dirs = dirs.clone();
        std::thread::spawn(move || {
            let _ = tx.send(scan(&dirs));
            repaint();
        });
        self.rx = Some(rx);
    }

    /// Fertiges Ergebnis übernehmen. `true`, wenn eins kam.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else { return false };
        match rx.try_recv() {
            Ok(r) => {
                self.last = Some(r);
                self.rx = None;
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_lists_models_once_skips_projectors_and_later_parts() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-ggufscan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let sub = d.join("lmstudio").join("org").join("Llama-3.1-8B");
        std::fs::create_dir_all(&sub).unwrap();
        let h = gguf::tests::llama_header();
        std::fs::write(sub.join("Llama-3.1-8B-Instruct-Q4_K_M.gguf"), &h).unwrap();
        let proj = gguf::tests::Builder::default().str("general.architecture", "clip").bool("clip.has_vision_encoder", true).build();
        std::fs::write(sub.join("mmproj-model-f16.gguf"), &proj).unwrap();
        // Projektor ohne „mmproj“ im Namen: am Kopf erkannt
        std::fs::write(sub.join("vision-proj.gguf"), &proj).unwrap();
        let big = d.join("big");
        std::fs::create_dir_all(&big).unwrap();
        for i in 1..=3 {
            std::fs::write(big.join(format!("Qwen3-235B-Q4_K_M-0000{i}-of-00003.gguf")), &h).unwrap();
        }
        std::fs::write(d.join("broken.gguf"), b"GGUF\x03\x00\x00\x00short").unwrap();
        std::fs::write(d.join("notes.txt"), b"x").unwrap();
        // gleicher Name in einem anderen Ordner
        let other = d.join("copy");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("Llama-3.1-8B-Instruct-Q4_K_M.gguf"), &h).unwrap();
        let r = scan(&[d.display().to_string(), d.join("missing").display().to_string()]);
        let names: Vec<&str> = r.found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(r.found.len(), 3, "{names:?}");
        assert!(names.contains(&"Qwen3-235B-Q4_K_M"));
        assert!(names.contains(&"Llama-3.1-8B/Llama-3.1-8B-Instruct-Q4_K_M") && names.contains(&"copy/Llama-3.1-8B-Instruct-Q4_K_M"), "{names:?}");
        let q = r.found.iter().find(|f| f.name.starts_with("Qwen3")).unwrap();
        assert_eq!((q.parts, q.parts_found, q.size), (3, 3, 3 * h.len() as u64));
        assert!(q.path.to_string_lossy().ends_with("-00001-of-00003.gguf"));
        let l = r.found.iter().find(|f| f.name.starts_with("Llama-3.1-8B/")).unwrap();
        assert_eq!(l.projectors.len(), 2, "beide Projektoren als Vorschlag");
        assert_eq!(l.info.context_length, Some(131072));
        assert_eq!(r.broken.len(), 1);
        assert_eq!(r.unreadable.len(), 1);
        assert_eq!(free_name("a", &["a".into(), "a (2)".into()]), "a (3)");
        assert_eq!(free_name("b", &["a".into()]), "b");
        let _ = std::fs::remove_dir_all(&d);
    }
}
