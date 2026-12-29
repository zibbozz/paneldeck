//! Tests der Brotkrume und der Übernahme (#472). Alles in eigenen Temp-Ordnern – nie die echte Ablage
//! `%LOCALAPPDATA%\Paneldeck-Backups`, nie ein echter Datenordner.

use super::*;
use crate::full_backup::{self, Store};
use chrono::NaiveDate;

fn tmp(tag: &str) -> PathBuf {
    static C: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let base = std::env::var("PANELDECK_TEST_ROOT").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let d = base.join(format!("paneldeck-test-takeover-{tag}-{}-{}", std::process::id(), C.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn at(h: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 3).unwrap().and_hms_opt(h, 0, 0).unwrap()
}

#[test]
fn crumb_roundtrip_is_utf16_and_documented() {
    let list = vec![
        Crumb { path: PathBuf::from(r"C:\Users\Jürgen\AppData\Local\Programs\Paneldeck\paneldeck-data"), version: "3.5.2".into(), last_start: Some(at(10)) },
        Crumb { path: PathBuf::from(r"D:\pd"), version: String::new(), last_start: None },
    ];
    let bytes = render_crumbs(&list);
    assert_eq!(&bytes[..2], &[0xFF, 0xFE], "UTF-16LE mit BOM (NSIS FileReadUTF16LE)");
    let back = parse_crumbs(&bytes);
    assert_eq!(back, list);
    // Kommentarkopf und CRLF
    let text = String::from_utf16_lossy(&bytes[2..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>());
    assert!(text.starts_with("# Paneldeck data folders"));
    assert!(text.contains("paneldeck-data\t3.5.2\t2026-12-03T10:00:00\r\nD:\\pd\t\t\r\n"), "{text}");
}

#[test]
fn crumb_parsing_is_tolerant() {
    // UTF-8 (von Hand bearbeitet), Leerzeilen, Kommentare, Doppelte (Groß/klein, Trenner), fehlende Felder, kaputte Zeit
    let text = "\u{feff}# x\n\nC:\\A\\data\t3.4.1\t2026-12-01T08:00:00\r\nc:/a/data/\t9.9.9\nD:\\B\nE:\\C\t\tkaputt\n   \n";
    let v = parse_crumbs(text.as_bytes());
    assert_eq!(v.len(), 3);
    assert_eq!(v[0].version, "3.4.1");
    assert_eq!(v[0].last_start, NaiveDate::from_ymd_opt(2026, 12, 1).unwrap().and_hms_opt(8, 0, 0));
    assert_eq!(v[1], Crumb { path: PathBuf::from(r"D:\B"), version: String::new(), last_start: None });
    assert_eq!(v[2].last_start, None);
    // Ein halbes UTF-16-Zeichen bricht nichts
    assert!(parse_crumbs(&[0xFF, 0xFE, 0x41]).is_empty());
}

#[test]
fn crumb_merge_puts_own_first_and_drops_missing() {
    let t = tmp("merge");
    let a = t.join("a");
    let b = t.join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let old = vec![
        Crumb { path: b.clone(), version: "1".into(), last_start: Some(at(1)) },
        Crumb { path: t.join("gone"), version: "1".into(), last_start: Some(at(2)) },
        Crumb { path: a.clone(), version: "1".into(), last_start: Some(at(3)) },
    ];
    let v = merge_crumb(old, &a, "3.5.2", at(9));
    assert_eq!(v.iter().map(|c| c.path.clone()).collect::<Vec<_>>(), vec![a.clone(), b.clone()]);
    assert_eq!((v[0].version.as_str(), v[0].last_start), ("3.5.2", Some(at(9))));
    // Höchstens CRUMB_MAX Einträge
    let many: Vec<Crumb> = (0..40)
        .map(|i| {
            let p = t.join(format!("d{i}"));
            std::fs::create_dir_all(&p).unwrap();
            Crumb { path: p, version: String::new(), last_start: None }
        })
        .collect();
    assert_eq!(merge_crumb(many, &a, "x", at(1)).len(), CRUMB_MAX);
    // Schreiben und wieder lesen (legt die Wurzel an)
    let root = t.join("Paneldeck-Backups");
    write_crumb(&root, &a, "3.5.2", at(5)).unwrap();
    write_crumb(&root, &b, "3.5.2", at(6)).unwrap();
    write_crumb(&root, &a, "3.5.3", at(7)).unwrap();
    let r = read_crumbs(&root);
    assert_eq!(r.iter().map(|c| c.path.clone()).collect::<Vec<_>>(), vec![a.clone(), b.clone()]);
    assert_eq!(r[0].version, "3.5.3");
    let _ = std::fs::remove_dir_all(&t);
}

#[test]
fn fresh_and_candidates() {
    let t = tmp("cand");
    let own = t.join("own").join("paneldeck-data");
    std::fs::create_dir_all(&own).unwrap();
    put(&own.join("instance.lock"), "");
    assert!(is_fresh(&own), "nur Sperre/IPC = frisch");
    let old = t.join("old").join("paneldeck-data");
    put(&old.join("settings.json"), "{}");
    let appdata = t.join("Roaming").join("Paneldeck");
    put(&appdata.join(crate::db::FILE), "db");
    let empty = t.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let profile = t.join("old").join("paneldeck-data").join("profiles").join("work");
    put(&profile.join("settings.json"), "{}");
    let inner = own.join("sub");
    put(&inner.join("state.json"), "{}");
    // neuere Änderung im AppData-Ordner
    std::thread::sleep(std::time::Duration::from_millis(30));
    put(&appdata.join("state.json"), "{}");
    let crumbs = vec![
        Crumb { path: own.clone(), version: "3.5.2".into(), last_start: None },
        Crumb { path: old.clone(), version: "3.4.1".into(), last_start: None },
        Crumb { path: profile.clone(), version: "3.4.1".into(), last_start: None },
        Crumb { path: inner.clone(), version: "3.4.1".into(), last_start: None },
        Crumb { path: empty.clone(), version: "3.4.1".into(), last_start: None },
    ];
    let c = candidates(&own, &crumbs, &[appdata.clone(), old.clone(), t.join("missing")], true);
    assert_eq!(c.iter().map(|c| c.path.clone()).collect::<Vec<_>>(), vec![appdata.clone(), old.clone()], "eigener, innerer, Profil, leerer, fehlender Ordner fallen weg; neueste zuerst");
    assert_eq!(c[1].version, "3.4.1", "Version aus der Brotkrume");
    assert!(c[0].version.is_empty());
    assert!(c[0].size > 0 && c[0].modified.is_some());
    // eigener Ordner liegt in einem Fund: der Fund fällt weg
    assert!(candidates(&old.join("x"), &[], std::slice::from_ref(&old), false).is_empty());
    let _ = std::fs::remove_dir_all(&t);
}

#[test]
fn standard_places_per_system() {
    let get = |k: &str| match k {
        "APPDATA" => Some(r"C:\U\AppData\Roaming".to_string()),
        "LOCALAPPDATA" => Some(r"C:\U\AppData\Local".to_string()),
        "HOME" => Some("/home/u".to_string()),
        _ => None,
    };
    let v = standard_places_from(&get);
    #[cfg(windows)]
    assert_eq!(v, vec![PathBuf::from(r"C:\U\AppData\Roaming\Paneldeck"), PathBuf::from(r"C:\U\AppData\Local\Programs\Paneldeck\paneldeck-data")]);
    #[cfg(not(windows))]
    assert_eq!(v.len(), 1);
    assert!(standard_places().is_empty(), "Tests nie an echten Orten");
}

/// Übernahme: Kopie (Original bleibt), Sicherung des Ziels vorher, Einspielen beim nächsten Start, Kopie danach weg.
#[test]
fn takeover_copies_backs_up_and_applies() {
    let t = tmp("apply");
    let src = t.join("old").join("paneldeck-data");
    put(&src.join("settings.json"), r#"{"language":"De"}"#);
    put(&src.join("themes").join("mine.json"), "{}");
    put(&src.join("instance.lock"), "");
    put(&src.join("profiles").join("p").join("settings.json"), "{}");
    let c = rusqlite::Connection::open(src.join(crate::db::FILE)).unwrap();
    c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t (x TEXT); INSERT INTO t VALUES ('alt');").unwrap();
    let target = t.join("new").join("paneldeck-data");
    put(&target.join("settings.json"), r#"{"language":"En"}"#);
    put(&target.join("instance.lock"), "");
    let store = Store::new(t.join("Paneldeck-Backups"), target.clone());
    let pre = store.prepare_takeover(&src).unwrap().expect("Ziel hatte Inhalt → vorher gesichert");
    assert!(pre.path.join("settings.json").is_file());
    assert!(target.join(full_backup::TAKEOVER_DIR).join("settings.json").is_file());
    assert!(target.join(full_backup::RESTORE_MARKER).is_file());
    // Noch nichts ersetzt, bis zum Start
    assert!(std::fs::read_to_string(target.join("settings.json")).unwrap().contains("En"));
    let r = full_backup::apply_pending_restore(&target).unwrap().unwrap();
    assert_eq!(r.takeover.as_deref(), Some(src.as_path()));
    assert!(std::fs::read_to_string(target.join("settings.json")).unwrap().contains("De"));
    assert!(target.join("themes").join("mine.json").is_file());
    let x: String = rusqlite::Connection::open(target.join(crate::db::FILE)).unwrap().query_row("SELECT x FROM t", [], |r| r.get(0)).unwrap();
    assert_eq!(x, "alt", "Datenbank samt WAL-Inhalt (VACUUM INTO)");
    assert!(!target.join("profiles").exists(), "Profile werden nicht mitkopiert");
    assert!(!target.join(full_backup::TAKEOVER_DIR).exists(), "Kopie ist nach dem Einspielen weg");
    assert!(!target.join(full_backup::RESTORE_MARKER).exists());
    // Original unverändert
    assert!(std::fs::read_to_string(src.join("settings.json")).unwrap().contains("De"));
    assert!(src.join("profiles").join("p").join("settings.json").is_file());
    drop(c);
    let _ = std::fs::remove_dir_all(&t);
}

#[test]
fn takeover_into_empty_folder_needs_no_backup_and_refuses_nonsense() {
    let t = tmp("empty");
    let src = t.join("src");
    put(&src.join("state.json"), "{}");
    let target = t.join("target");
    std::fs::create_dir_all(&target).unwrap();
    put(&target.join("instance.lock"), "");
    let store = Store::new(t.join("Paneldeck-Backups"), target.clone());
    assert_eq!(store.prepare_takeover(&src).unwrap(), None, "nur Sperre im Ziel → keine Sicherung nötig");
    assert!(full_backup::apply_pending_restore(&target).unwrap().is_ok());
    assert!(target.join("state.json").is_file());
    // Kein Datenordner, der eigene Ordner, ein Ordner darüber: abgelehnt, nichts geschrieben
    let nodata = t.join("nodata");
    std::fs::create_dir_all(&nodata).unwrap();
    assert!(store.prepare_takeover(&nodata).is_err());
    assert!(store.prepare_takeover(&target).is_err());
    put(&t.join("settings.json"), "{}");
    assert!(store.prepare_takeover(&t).is_err());
    assert!(!target.join(full_backup::TAKEOVER_DIR).exists());
    assert!(!target.join(full_backup::RESTORE_MARKER).exists());
    let _ = std::fs::remove_dir_all(&t);
}
