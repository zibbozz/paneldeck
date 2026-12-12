//! Gemerkte Faltung je Datei (#443) in `editor-folds.json` im Datenordner. Die Datei ist **intern** (kein öffentliches
//! Datenformat): je Datei die eingeklappten Kopfzeilen als (Zeile, Prüfsumme der Kopfzeile); beim Öffnen gilt eine Falte
//! nur, wo beides zu einem aktuellen Bereich passt. Höchstens [`fold::MAX_SAVED_FILES`] Dateien (zuletzt benutzte
//! bleiben).

use crate::editor::fold;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

pub const FILE: &str = "editor-folds.json";

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
struct Saved {
    files: Vec<SavedFile>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
struct SavedFile {
    path: String,
    /// (Zeile, Prüfsumme der Kopfzeile).
    folds: Vec<(usize, u64)>,
    /// Zuletzt benutzt (wächst je Änderung).
    used: u64,
}

/// Speicher im Arbeitsspeicher: Pfad-Schlüssel → (Pfad, Falten, zuletzt benutzt).
#[derive(Debug, Default)]
pub(crate) struct Store {
    files: HashMap<String, (String, Vec<(usize, u64)>, u64)>,
    clock: u64,
    pub(crate) changed: bool,
}

impl Store {
    pub fn load(dir: &Path) -> Store {
        let s: Saved = std::fs::read_to_string(dir.join(FILE)).ok().and_then(|s| serde_json::from_str(crate::state::strip_bom(&s)).ok()).unwrap_or_default();
        let mut st = Store::default();
        for f in s.files.into_iter().filter(|f| !f.path.is_empty() && !f.folds.is_empty()) {
            st.clock = st.clock.max(f.used);
            let mut folds = f.folds;
            folds.truncate(fold::MAX_SAVED_FOLDS);
            st.files.insert(super::doc::path_key(Path::new(&f.path)), (f.path, folds, f.used));
        }
        st
    }

    pub fn get(&self, path: &Path) -> Vec<(usize, u64)> {
        self.files.get(&super::doc::path_key(path)).map(|(_, f, _)| f.clone()).unwrap_or_default()
    }

    /// Stand einer Datei setzen (leer = vergessen); liefert, ob sich etwas geändert hat.
    pub fn set(&mut self, path: &Path, mut folds: Vec<(usize, u64)>) -> bool {
        let key = super::doc::path_key(path);
        folds.truncate(fold::MAX_SAVED_FOLDS);
        let same = match self.files.get(&key) {
            Some((_, f, _)) => *f == folds,
            None => folds.is_empty(),
        };
        if same {
            return false;
        }
        if folds.is_empty() {
            self.files.remove(&key);
        } else {
            self.clock += 1;
            self.files.insert(key, (path.to_string_lossy().to_string(), folds, self.clock));
            if self.files.len() > fold::MAX_SAVED_FILES {
                let mut v: Vec<(String, u64)> = self.files.iter().map(|(k, (_, _, u))| (k.clone(), *u)).collect();
                v.sort_by_key(|(_, u)| *u);
                for (k, _) in v.into_iter().take(self.files.len() - fold::MAX_SAVED_FILES) {
                    self.files.remove(&k);
                }
            }
        }
        self.changed = true;
        true
    }

    pub fn save(&mut self, dir: &Path) {
        if !self.changed {
            return;
        }
        let mut files: Vec<SavedFile> = self.files.values().map(|(p, f, u)| SavedFile { path: p.clone(), folds: f.clone(), used: *u }).collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.used));
        if let Ok(b) = serde_json::to_vec(&Saved { files }) {
            let _ = crate::state::write_atomic(&dir.join(FILE), &b);
            self.changed = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_round_trip_forget_empty_and_keep_the_newest_files() {
        let dir = std::env::temp_dir().join(format!("pd-folds-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut s = Store::default();
        assert!(s.set(Path::new("C:/p/a.rs"), vec![(3, 42)]));
        assert!(!s.set(Path::new("C:/p/a.rs"), vec![(3, 42)]), "unverändert");
        assert!(!s.set(Path::new("C:/p/b.rs"), vec![]), "leer und unbekannt");
        s.save(&dir);
        let l = Store::load(&dir);
        assert_eq!(l.get(Path::new("C:/p/a.rs")), vec![(3, 42)]);
        let mut s = l;
        assert!(s.set(Path::new("C:/p/a.rs"), vec![]));
        assert!(s.get(Path::new("C:/p/a.rs")).is_empty());
        for i in 0..fold::MAX_SAVED_FILES + 3 {
            s.set(Path::new(&format!("C:/p/{i}.rs")), vec![(1, i as u64)]);
        }
        assert_eq!(s.files.len(), fold::MAX_SAVED_FILES);
        assert!(s.get(Path::new("C:/p/0.rs")).is_empty(), "älteste fällt weg");
        assert_eq!(s.get(Path::new(&format!("C:/p/{}.rs", fold::MAX_SAVED_FILES + 2))).len(), 1);
        // Kaputte Datei: leer
        let _ = std::fs::write(dir.join(FILE), "{kaputt");
        assert!(Store::load(&dir).files.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
