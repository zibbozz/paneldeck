//! Paneldeck-Daten an anderen Orten finden und übernehmen (#472). Kein egui.
//!
//! **Brotkrume:** Bei jedem Start schreibt der Hub `data-folders.txt` in die Standard-Wurzel der Komplett-Sicherungen
//! (`%LOCALAPPDATA%\Paneldeck-Backups`, Linux `~/.local/share/Paneldeck-Backups`, macOS
//! `~/Library/Application Support/Paneldeck-Backups`). Diesen Ordner fassen Installer und Deinstaller nie an, die Datei
//! übersteht also eine Deinstallation. Format (UTF-16LE mit BOM, damit der NSIS-Installer sie mit `FileReadUTF16LE`
//! lesen kann; Paneldeck liest auch UTF-8), Zeilenende CRLF:
//!
//! ```text
//! # Kommentarzeilen beginnen mit '#'
//! <Pfad des Datenordners><TAB><Paneldeck-Version><TAB><letzter Start JJJJ-MM-TTTHH:MM:SS>
//! ```
//!
//! Je Datenordner (auch je Profil) genau eine Zeile, zuletzt gestartete zuerst, höchstens [`CRUMB_MAX`] Zeilen; Ordner,
//! die es nicht mehr gibt, fallen beim nächsten Schreiben heraus. Fehlen Version oder Zeit, gilt die Zeile trotzdem.
//!
//! **Übernehmen:** Beim ersten Start mit frischem Datenordner (keine `settings.json`, `state.json`, `paneldeck.db`)
//! sucht Paneldeck in der Brotkrume und an den Standardorten ([`standard_places`]) nach anderen Datenordnern und fragt
//! einmal. Übernommen wird immer als Kopie (`full_backup::Store::prepare_takeover`); das Original bleibt.

use chrono::NaiveDateTime;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Name der Brotkrume in der Wurzel `Paneldeck-Backups`.
pub const CRUMB_FILE: &str = "data-folders.txt";
/// Höchstens so viele Datenordner merkt sich die Brotkrume.
pub const CRUMB_MAX: usize = 20;
/// Dateien, an denen ein Paneldeck-Datenordner erkannt wird (eine genügt).
pub const DATA_FILES: &[&str] = &["settings.json", "state.json", crate::db::FILE];

/// Eine Zeile der Brotkrume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    pub path: PathBuf,
    pub version: String,
    pub last_start: Option<NaiveDateTime>,
}

const TIME_FMT: &str = "%Y-%m-%dT%H:%M:%S";

/// Text der Brotkrume lesen (UTF-16LE mit BOM oder UTF-8); unlesbare Zeilen werden übergangen.
pub fn parse_crumbs(bytes: &[u8]) -> Vec<Crumb> {
    let text = if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).to_string()
    };
    let mut out: Vec<Crumb> = Vec::new();
    for line in text.lines() {
        let line = line.trim_start_matches('\u{feff}').trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let mut parts = line.split('\t');
        let path = parts.next().unwrap_or("").trim();
        if path.is_empty() {
            continue;
        }
        let version = parts.next().unwrap_or("").trim().to_string();
        let last_start = parts.next().and_then(|t| NaiveDateTime::parse_from_str(t.trim(), TIME_FMT).ok());
        let p = PathBuf::from(path);
        if out.iter().any(|c| same(&c.path, &p)) {
            continue;
        }
        out.push(Crumb { path: p, version, last_start });
    }
    out
}

/// Text der Brotkrume (UTF-16LE mit BOM, CRLF).
pub fn render_crumbs(crumbs: &[Crumb]) -> Vec<u8> {
    let mut text = String::from(
        "# Paneldeck data folders – written by Paneldeck at every start, read by the Paneldeck setup and by Paneldeck itself\r\n\
         # to find data in other places. One line per data folder, last started first:\r\n\
         # <path><TAB><version><TAB><last start>. Safe to delete.\r\n",
    );
    for c in crumbs {
        let t = c.last_start.map(|t| t.format(TIME_FMT).to_string()).unwrap_or_default();
        text.push_str(&format!("{}\t{}\t{}\r\n", c.path.display(), c.version, t));
    }
    let mut out = vec![0xFF, 0xFE];
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

/// Brotkrume in `root` lesen (fehlt = leer).
pub fn read_crumbs(root: &Path) -> Vec<Crumb> {
    std::fs::read(root.join(CRUMB_FILE)).map(|b| parse_crumbs(&b)).unwrap_or_default()
}

/// Neue Liste: `data_dir` zuerst, dann die übrigen (ohne Doppelte und ohne Ordner, die es nicht mehr gibt), gekürzt.
pub fn merge_crumb(old: Vec<Crumb>, data_dir: &Path, version: &str, now: NaiveDateTime) -> Vec<Crumb> {
    let mut v = vec![Crumb { path: data_dir.to_path_buf(), version: version.to_string(), last_start: Some(now) }];
    for c in old {
        if !same(&c.path, data_dir) && c.path.is_dir() {
            v.push(c);
        }
    }
    v.truncate(CRUMB_MAX);
    v
}

/// Diesen Datenordner in die Brotkrume unter `root` eintragen (legt `root` an).
pub fn write_crumb(root: &Path, data_dir: &Path, version: &str, now: NaiveDateTime) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    let list = merge_crumb(read_crumbs(root), data_dir, version, now);
    crate::state::write_atomic(&root.join(CRUMB_FILE), &render_crumbs(&list))
}

/// Beim Start (Hub): Brotkrume in der Standard-Wurzel schreiben. Fehler sind still (nur ein Hinweis für Installer/Übernahme).
pub fn note_start(data_dir: &Path) {
    if let Some(root) = crate::full_backup::default_root() {
        let _ = write_crumb(&root, data_dir, env!("CARGO_PKG_VERSION"), chrono::Local::now().naive_local());
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Erkennen

fn same(a: &Path, b: &Path) -> bool {
    crate::launch::norm_path(&a.to_string_lossy()) == crate::launch::norm_path(&b.to_string_lossy())
}

/// Liegt `inner` in `outer` (oder ist derselbe Ordner)?
pub fn inside(inner: &Path, outer: &Path) -> bool {
    let i = crate::launch::norm_path(&inner.to_string_lossy());
    let o = crate::launch::norm_path(&outer.to_string_lossy());
    i == o || i.starts_with(&format!("{o}\\"))
}

/// Enthält der Ordner Paneldeck-Daten?
pub fn has_data(dir: &Path) -> bool {
    DATA_FILES.iter().any(|f| dir.join(f).is_file())
}

/// Ist der Datenordner frisch (noch keine Paneldeck-Daten)?
pub fn is_fresh(dir: &Path) -> bool {
    !has_data(dir)
}

/// Ein Profilordner (`…\profiles\<name>`)? Profile werden nie angeboten (jede Instanz hat ihre eigenen Daten).
fn is_profile(dir: &Path) -> bool {
    dir.parent().and_then(|p| p.file_name()).is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("profiles"))
}

/// Letzte Änderung der Daten (neueste Zeit der Erkennungsdateien samt `-wal`).
pub fn last_change(dir: &Path) -> Option<SystemTime> {
    let wal = format!("{}-wal", crate::db::FILE);
    DATA_FILES.iter().copied().chain(std::iter::once(wal.as_str())).filter_map(|f| std::fs::metadata(dir.join(f)).ok()?.modified().ok()).max()
}

/// Standardorte, an denen Paneldeck-Daten liegen können (außer dem eigenen Ordner): Windows `%APPDATA%\Paneldeck` und
/// `%LOCALAPPDATA%\Programs\Paneldeck\paneldeck-data` (Standard-Installation); Linux/macOS der Benutzerordner `Paneldeck`.
pub fn standard_places_from(get: &dyn Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let var = |k: &str| get(k).filter(|v| !v.trim().is_empty()).map(PathBuf::from);
    let mut v = Vec::new();
    #[cfg(windows)]
    {
        if let Some(a) = var("APPDATA") {
            v.push(a.join("Paneldeck"));
        }
        if let Some(l) = var("LOCALAPPDATA") {
            v.push(l.join("Programs").join("Paneldeck").join("paneldeck-data"));
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(h) = var("HOME") {
        v.push(h.join("Library").join("Application Support").join("Paneldeck"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Some(d) = crate::paths::xdg_data_home(var("XDG_DATA_HOME"), var("HOME")) {
        v.push(d.join("Paneldeck"));
    }
    v
}

pub fn standard_places() -> Vec<PathBuf> {
    if cfg!(test) {
        return Vec::new();
    }
    standard_places_from(&|k| std::env::var(k).ok())
}

/// Ein gefundener Datenordner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub path: PathBuf,
    /// Version aus der Brotkrume (die zuletzt mit diesem Ordner lief), sonst leer.
    pub version: String,
    pub modified: Option<SystemTime>,
    /// Größe in Bytes (nur mit `sizes`).
    pub size: u64,
}

/// Andere Datenordner mit Paneldeck-Daten, neueste Änderung zuerst. Nie der eigene Ordner, keiner darin oder darüber, keine
/// Profile, keine Doppelten.
pub fn candidates(own: &Path, crumbs: &[Crumb], standard: &[PathBuf], sizes: bool) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    let all = crumbs.iter().map(|c| (c.path.clone(), c.version.clone())).chain(standard.iter().map(|p| (p.clone(), String::new())));
    for (p, version) in all {
        if inside(&p, own) || inside(own, &p) || is_profile(&p) || !has_data(&p) {
            continue;
        }
        if let Some(c) = out.iter_mut().find(|c| same(&c.path, &p)) {
            if c.version.is_empty() {
                c.version = version;
            }
            continue;
        }
        let size = if sizes { crate::full_backup::tree_size(&p) } else { 0 };
        out.push(Candidate { modified: last_change(&p), size, path: p, version });
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.modified));
    out
}

/// Für die Oberfläche (im Hintergrund): Kandidaten aus Brotkrume und Standardorten, mit Größen.
pub fn find_for(own: &Path) -> Vec<Candidate> {
    let crumbs = crate::full_backup::default_root().map(|r| read_crumbs(&r)).unwrap_or_default();
    candidates(own, &crumbs, &standard_places(), true)
}

/// Beim Start festgestellt (vor dem Laden): Datenordner war frisch und gehört zu keinem Profil → einmal nachfragen.
pub static ASK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

#[cfg(test)]
#[path = "takeover_tests.rs"]
mod tests;
