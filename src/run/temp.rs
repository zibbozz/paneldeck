//! Temp-Ordner der Läufe (#369): `%TEMP%\paneldeck-run\<hash>\` für übersetzte Einzeldateien und Testberichte. Was
//! älter als sieben Tage ist, räumt der Start auf; das Aufräum-Fenster zeigt den Ordner (`cleanup::RUN_TEMP`).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

pub fn base() -> PathBuf {
    std::env::temp_dir().join(crate::cleanup::RUN_TEMP)
}

/// Kennung einer Datei (FNV-1a über den Pfad, unter Windows ohne Groß/Klein).
pub fn hash(p: &Path) -> String {
    crate::lsp::langtools::root_hash(p)
}

/// Eigener Ordner für `p` in `base` anlegen (nur für diesen Benutzer lesbar unter Unix).
pub fn dir_for(base: &Path, p: &Path) -> std::io::Result<PathBuf> {
    let d = base.join(hash(p));
    std::fs::create_dir_all(&d)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for x in [base, d.as_path()] {
            std::fs::set_permissions(x, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    // Als benutzt merken (Alter zählt ab dem letzten Lauf).
    let _ = std::fs::write(d.join(".used"), b"");
    Ok(d)
}

/// Unterordner löschen, die länger als `max_age` nicht benutzt wurden. Nur Ordner mit einem Namen aus [`hash`]
/// (16 Hex-Zeichen), nie Verknüpfungen. Liefert die Anzahl.
pub fn clean(base: &Path, now: SystemTime, max_age: Duration) -> usize {
    let mut n = 0;
    for e in std::fs::read_dir(base).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.len() != 16 || !name.bytes().all(|b| b.is_ascii_hexdigit()) || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let p = e.path();
        let used = std::fs::metadata(p.join(".used")).and_then(|m| m.modified()).or_else(|_| std::fs::metadata(&p).and_then(|m| m.modified()));
        if used.is_ok_and(|t| now.duration_since(t).is_ok_and(|a| a > max_age)) && std::fs::remove_dir_all(&p).is_ok() {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_folders_go_fresh_and_foreign_ones_stay() {
        let b = std::env::temp_dir().join(format!("pd-run-temp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&b);
        let a = dir_for(&b, Path::new("x")).unwrap();
        std::fs::create_dir_all(b.join("nothex")).unwrap();
        assert_eq!(clean(&b, SystemTime::now(), MAX_AGE), 0);
        assert!(a.is_dir());
        assert_eq!(clean(&b, SystemTime::now() + MAX_AGE + Duration::from_secs(60), MAX_AGE), 1);
        assert!(!a.exists() && b.join("nothex").is_dir());
        let _ = std::fs::remove_dir_all(&b);
    }
}
