//! Vertrauenswürdige Ordner für den Smart-Modus (#367): Ein Language Server liest und führt Projektdateien aus
//! (Build-Skripte, Makros, Plug-ins). Darum startet er nur für Dateien in einem Ordner, dem der Nutzer vertraut –
//! bis dahin bleibt der Syntax-Modus. Gespeichert in `trust.json` im Datenordner (internes Format, keine öffentliche
//! API); Agenten können es nie ändern (es gibt kein Werkzeug dafür). Ein Ordner gilt mit allen Unterordnern.
//!
//! Ab 3.5.0 (#397) stehen dort auch die Antworten auf „Projektversion verwenden?“ (Server des Projekts selbst in
//! `node_modules/.bin`, `.venv`, `vendor/bin`): je Projektwurzel genau ein Eintrag `{folder, use}` unter `project`.
//! Ältere Dateien ohne `project` bleiben gültig; ältere Versionen übergehen das Feld.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const FILE: &str = "trust.json";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trust {
    folders: Vec<PathBuf>,
    /// Antworten je Projektwurzel (#397): `true` = Server des Projekts verwenden, `false` = nicht für diesen Ordner.
    project: Vec<(PathBuf, bool)>,
}

/// Liegt `path` in `folder` (oder ist es)? Gleiche Vergleichsform wie [`Trust::trusted`] (ohne die UNC-Regel).
pub fn within(folder: &Path, path: &Path) -> bool {
    let (f, p) = (key(folder), key(path));
    let sep = if cfg!(windows) { '\\' } else { '/' };
    !f.is_empty() && (p == f || p.starts_with(&format!("{f}{sep}")))
}

/// Pfad lexikalisch bereinigen: `.` fällt weg, `..` nimmt den Ordner davor weg (wie Windows es tut); unter Unix
/// zuerst der echte Pfad (`canonicalize`, Verknüpfungen aufgelöst), sonst ebenso lexikalisch. Nur im Hintergrund bzw.
/// für schon bekannte Pfade aufrufen (Unix fragt die Platte).
pub fn normalize(p: &Path) -> PathBuf {
    #[cfg(unix)]
    if let Ok(c) = std::fs::canonicalize(p) {
        return c;
    }
    normalize_lexical(p)
}

/// Vergleichsform eines Pfads (Windows: bereinigt, ohne Groß/Klein, `\`, ohne Trenner am Ende; Unix: bereinigt, `\`
/// bleibt ein gewöhnliches Zeichen).
fn key(p: &Path) -> String {
    let p = normalize_lexical(p);
    if cfg!(windows) {
        let s = p.to_string_lossy().replace('/', "\\");
        s.trim_end_matches('\\').to_lowercase()
    } else {
        let s = p.to_string_lossy().to_string();
        s.trim_end_matches('/').to_string()
    }
}

/// Wie [`normalize`], aber immer nur lexikalisch (ohne Plattenzugriff, für den UI-Thread).
pub fn normalize_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

impl Trust {
    /// Tolerant lesen: fehlt die Datei oder ist sie kaputt, vertraut Paneldeck keinem Ordner.
    pub fn load(data: &Path) -> Trust {
        let v: Value = std::fs::read_to_string(data.join(FILE)).ok().and_then(|s| serde_json::from_str(crate::state::strip_bom(&s)).ok()).unwrap_or(Value::Null);
        let folders = v.get("folders").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(PathBuf::from).filter(|p| p.is_absolute()).take(1000).collect()).unwrap_or_default();
        // Antworten zu Server des Projekts (#397): kaputte Einträge fallen weg, doppelte zählen einmal (der erste).
        let mut project: Vec<(PathBuf, bool)> = Vec::new();
        for e in v.get("project").and_then(Value::as_array).into_iter().flatten().take(1000) {
            let (Some(f), Some(u)) = (e.get("folder").and_then(Value::as_str), e.get("use").and_then(Value::as_bool)) else { continue };
            let f = PathBuf::from(f);
            if f.is_absolute() && !key(&f).is_empty() && !project.iter().any(|(p, _)| key(p) == key(&f)) {
                project.push((f, u));
            }
        }
        Trust { folders, project }
    }

    /// Atomar speichern (temporäre Datei, dann umbenennen).
    pub fn save(&self, data: &Path) -> std::io::Result<()> {
        let project: Vec<Value> = self.project.iter().map(|(f, u)| json!({"folder": f.to_string_lossy(), "use": u})).collect();
        let v = json!({"version": 1, "folders": self.folders.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(), "project": project});
        let tmp = data.join(format!("{FILE}.tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&v).map_err(std::io::Error::other)?)?;
        std::fs::rename(&tmp, data.join(FILE))
    }

    /// Ist der Ordner `path` vertrauenswürdig? Lokal zählen auch Unterordner eines vertrauten Ordners; UNC- und
    /// WSL-Pfade (`\\server\…`, `\\wsl.localhost\…`) nur als genau dieser Ordner (Entscheidung zu #367).
    pub fn trusted(&self, path: &Path) -> bool {
        let p = key(path);
        let sep = if cfg!(windows) { '\\' } else { '/' };
        let unc = p.starts_with("\\\\") || p.starts_with("//");
        self.folders.iter().any(|f| {
            let f = key(f);
            !f.is_empty() && (p == f || (!unc && p.starts_with(&format!("{f}{sep}"))))
        })
    }

    /// Ordner vertrauen (schon enthalten = nichts).
    pub fn add(&mut self, folder: &Path) -> bool {
        // Nie das ganze Dateisystem (`/` unter Unix ergäbe einen leeren Schlüssel): siehe [`Trust::check_folder`].
        if !folder.is_absolute() || key(folder).is_empty() || self.folders.iter().any(|f| key(f) == key(folder)) {
            return false;
        }
        self.folders.push(normalize_lexical(folder));
        true
    }

    /// Taugt `folder` als vertrauenswürdiger Ordner? Fehlertext (DE/EN) sonst.
    pub fn check_folder(folder: &Path) -> Result<(), &'static str> {
        if !folder.is_absolute() {
            return Err(crate::state::t("Nur absolute Ordner.", "Only absolute folders."));
        }
        if key(folder).is_empty() {
            return Err(crate::state::t("Dem ganzen Dateisystem (/) kann nicht vertraut werden.", "The whole file system (/) cannot be trusted."));
        }
        Ok(())
    }

    /// Vertrauen entziehen: `folder` selbst und alle Einträge darunter (liefert, ob sich etwas geändert hat). Die
    /// Antworten zu Servern des Projekts darunter fallen mit weg (wer wieder vertraut, wird wieder gefragt).
    pub fn remove(&mut self, folder: &Path) -> bool {
        let k = key(folder);
        let under = |f: &Path| {
            let fk = key(f);
            fk == k || fk.starts_with(&format!("{k}\\")) || fk.starts_with(&format!("{k}/"))
        };
        let n = self.folders.len() + self.project.len();
        self.folders.retain(|f| !under(f));
        self.project.retain(|(f, _)| !under(f));
        n != self.folders.len() + self.project.len()
    }

    pub fn folders(&self) -> &[PathBuf] {
        &self.folders
    }

    /// Antwort für die Projektwurzel `root` (genau dieser Ordner): `Some(true)` = Server des Projekts verwenden. Gilt
    /// nur, solange der Ordner vertraut ist.
    pub fn project_answer(&self, root: &Path) -> Option<bool> {
        if !self.trusted(root) {
            return None;
        }
        let k = key(root);
        self.project.iter().find(|(f, _)| key(f) == k).map(|(_, u)| *u)
    }

    /// Antwort merken (nur für vertraute Ordner; ersetzt eine frühere). Liefert, ob gemerkt.
    pub fn set_project(&mut self, root: &Path, allow: bool) -> bool {
        if !root.is_absolute() || key(root).is_empty() || !self.trusted(root) {
            return false;
        }
        let k = key(root);
        self.project.retain(|(f, _)| key(f) != k);
        self.project.push((normalize_lexical(root), allow));
        true
    }

    /// Antwort vergessen (beim nächsten Mal wird wieder gefragt). Liefert, ob es eine gab.
    pub fn forget_project(&mut self, root: &Path) -> bool {
        let k = key(root);
        let n = self.project.len();
        self.project.retain(|(f, _)| key(f) != k);
        n != self.project.len()
    }

    /// Alle Antworten (Einstellungen).
    pub fn project_answers(&self) -> &[(PathBuf, bool)] {
        &self.project
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_count_with_subfolders_survive_a_restart_and_can_be_revoked() {
        let dir = std::env::temp_dir().join(format!("pd-trust-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut t = Trust::load(&dir);
        assert!(!t.trusted(Path::new(r"C:\work\a\x.rs")), "ohne Datei: nichts vertraut");
        let root = if cfg!(windows) { PathBuf::from(r"C:\Work\A") } else { PathBuf::from("/work/a") };
        assert!(t.add(&root));
        assert!(!t.add(&root), "doppelt");
        assert!(!t.add(Path::new("relative")), "nur absolute Pfade");
        let inner = root.join("src").join("x.rs");
        assert!(t.trusted(&inner));
        let sibling = if cfg!(windows) { PathBuf::from(r"C:\Work\AB\x.rs") } else { PathBuf::from("/work/ab/x.rs") };
        assert!(!t.trusted(&sibling), "Nachbarordner mit gleichem Anfang");
        if cfg!(windows) {
            assert!(t.trusted(Path::new(r"c:\work\a\src\x.rs")), "ohne Groß/Klein");
        }
        t.save(&dir).unwrap();
        let back = Trust::load(&dir);
        assert_eq!(back, t);
        let mut b = back;
        assert!(b.remove(&root));
        assert!(!b.trusted(&inner));
        // `..` wird aufgelöst: ein Ordner neben dem vertrauten ist nicht vertraut
        if cfg!(windows) {
            assert!(!t.trusted(Path::new(r"C:\Work\A\..\Evil\src")), "..");
            assert!(t.trusted(Path::new(r"C:\Work\X\..\A\src")));
        } else {
            assert!(!t.trusted(Path::new("/work/a/../evil")));
            assert!(Trust::check_folder(Path::new("/")).is_err());
            assert!(!Trust::default().add(Path::new("/")));
            assert_eq!(key(Path::new("/a\\b")), "/a\\b", "Backslash bleibt unter Unix");
        }
        // UNC/WSL: nur genau der Ordner
        let mut u = Trust::default();
        if cfg!(windows) {
            assert!(u.add(Path::new(r"\\wsl.localhost\Ubuntu\home\u\proj")));
            assert!(u.trusted(Path::new(r"\\wsl.localhost\Ubuntu\home\u\proj")));
            assert!(!u.trusted(Path::new(r"\\wsl.localhost\Ubuntu\home\u\proj\sub")), "kein Unterordner");
        }
        std::fs::write(dir.join(FILE), b"{kaputt").unwrap();
        assert!(Trust::load(&dir).folders().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #397: Antworten zu Servern des Projekts – nur in vertrauten Ordnern, genau je Wurzel, alte Dateien bleiben
    /// gültig, Entziehen des Vertrauens nimmt die Antwort mit.
    #[test]
    fn project_answers_are_per_root_tolerant_and_go_with_the_trust() {
        let dir = std::env::temp_dir().join(format!("pd-trust-proj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (top, root, sub) = if cfg!(windows) { (PathBuf::from(r"C:\Work"), PathBuf::from(r"C:\Work\App"), PathBuf::from(r"C:\Work\App\pkg")) } else { (PathBuf::from("/work"), PathBuf::from("/work/app"), PathBuf::from("/work/app/pkg")) };
        // Datei von 3.3 (ohne „project“) bleibt gültig
        std::fs::write(dir.join(FILE), serde_json::to_vec(&json!({"version": 1, "folders": [top.to_string_lossy()]})).unwrap()).unwrap();
        let mut t = Trust::load(&dir);
        assert!(t.trusted(&root) && t.project_answer(&root).is_none());
        assert!(!t.set_project(Path::new("relative"), true));
        assert!(t.set_project(&root, true));
        assert_eq!(t.project_answer(&root), Some(true));
        assert_eq!(t.project_answer(&sub), None, "genau je Projektwurzel");
        assert!(t.set_project(&root, false), "ersetzt");
        assert_eq!(t.project_answers().len(), 1);
        if cfg!(windows) {
            assert_eq!(t.project_answer(Path::new(r"c:\work\app")), Some(false), "ohne Groß/Klein");
        }
        t.save(&dir).unwrap();
        assert_eq!(Trust::load(&dir), t);
        // kaputte und doppelte Einträge fallen weg
        let raw = json!({"folders": [top.to_string_lossy()], "project": [{"folder": root.to_string_lossy(), "use": true}, {"folder": root.to_string_lossy(), "use": false}, {"folder": "rel", "use": true}, {"folder": 3}, "x", {"folder": sub.to_string_lossy()}]});
        std::fs::write(dir.join(FILE), serde_json::to_vec(&raw).unwrap()).unwrap();
        let mut l = Trust::load(&dir);
        assert_eq!(l.project_answers(), &[(root.clone(), true)]);
        // ohne Vertrauen gilt keine Antwort und es wird keine gemerkt
        let mut n = Trust::default();
        assert!(!n.set_project(&root, true));
        assert!(l.forget_project(&root) && l.project_answer(&root).is_none());
        assert!(l.set_project(&root, true));
        assert!(l.remove(&top));
        assert!(l.project_answers().is_empty(), "Entziehen nimmt die Antwort mit");
        assert!(within(&root, &sub) && within(&root, &root) && !within(&sub, &root));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
