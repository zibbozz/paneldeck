//! Tests der Komplett-Sicherung (#468/#471). Alles in eigenen Temp-Ordnern – nie die echte Ablage
//! `%LOCALAPPDATA%\Paneldeck-Backups`, nie ein echter Datenordner.

use super::*;
use chrono::NaiveDate;
use rusqlite::Connection;

fn tmp(tag: &str) -> PathBuf {
    static C: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("paneldeck-test-fullbk-{tag}-{}-{}", std::process::id(), C.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn make_db(path: &Path, marker: &str) {
    let c = Connection::open(path).unwrap();
    c.execute_batch(&format!("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS t (x TEXT); DELETE FROM t; INSERT INTO t VALUES ('{marker}');")).unwrap();
}

fn db_marker(path: &Path) -> String {
    Connection::open(path).unwrap().query_row("SELECT x FROM t", [], |r| r.get(0)).unwrap()
}

/// Ein Datenordner mit typischem Inhalt und allem, was nicht in eine Sicherung gehört.
fn sample(base: &Path) -> PathBuf {
    let d = base.join("paneldeck-data");
    put(&d.join("settings.json"), r#"{"language":"En"}"#);
    put(&d.join("state.json"), r#"{"sessions":[]}"#);
    put(&d.join("chats").join("1.json"), "chat");
    put(&d.join("themes").join("mine.json"), "{}");
    put(&d.join("instance.lock"), "");
    put(&d.join("ipc.json"), "{}");
    put(&d.join("restore.pending"), "x");
    put(&d.join("cleanup-pending.json"), "{}");
    put(&d.join("clipboard").join("c.png"), "png");
    put(&d.join("backups").join("auto-20261114-103005.db"), "db");
    put(&d.join("llamacpp-work").join("w"), "w");
    put(&d.join("profiles").join("work").join("settings.json"), "{}");
    put(&d.join("state.json.tmp"), "half");
    make_db(&d.join(crate::db::FILE), "eins");
    d
}

fn store(base: &Path, data: &Path) -> Store {
    Store::new(base.join("Paneldeck-Backups"), data.to_path_buf())
}

fn at(day: u32, h: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, day).unwrap().and_hms_opt(h, 0, 0).unwrap()
}

/// Sicherung von Hand mit fester Zeit anlegen (nur Name und Beschreibung), für Aufräum-Tests.
fn fake(dir: &Path, name: &str, fp: &str) {
    put(&dir.join(name).join("settings.json"), "{}");
    put(&dir.join(name).join(META_FILE), &serde_json::to_string(&Meta { format: 1, kind: "daily".into(), version: "3.5.2".into(), fingerprint: fp.into(), ..Default::default() }).unwrap());
}

#[test]
fn names_round_trip() {
    let t = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap().and_hms_opt(14, 30, 5).unwrap();
    assert_eq!(parse_name("2026-12-03_143005"), Some((t, Kind::Daily)));
    assert_eq!(parse_name("2026-12-03_143005-2"), Some((t, Kind::Daily)));
    assert_eq!(parse_name("2026-12-03_143005-pre-3.5.1"), Some((t, Kind::PreUpdate("3.5.1".into()))));
    assert_eq!(parse_name("2026-12-03_143005-pre-3.5.1-2"), Some((t, Kind::PreUpdate("3.5.1".into()))), "Zähler des Installers");
    assert_eq!(parse_name("2026-12-03_143005-pre-1.0.0-rc.1"), Some((t, Kind::PreUpdate("1.0.0-rc.1".into()))));
    assert_eq!(parse_name("2026-12-03_143005-pre-restore"), Some((t, Kind::PreRestore)));
    assert_eq!(parse_name("2026-12-03_143005-pre-restore-3"), Some((t, Kind::PreRestore)));
    for bad in ["paneldeck-data-1a2b3c4d", "source.txt", "2026-13-03_143005", "2026-12-03_143005-x", "2026-12-03_143005-pre-", "2026-12-03_143005-pre-x.y", ".2026-12-03_143005.partial", "ä"] {
        assert_eq!(parse_name(bad), None, "{bad}");
    }
}

#[test]
#[cfg(not(windows))]
fn folder_name_is_stable_per_data_folder() {
    // Unter Linux/macOS ist `\` kein Trenner – dieselben Regeln mit Unix-Pfaden.
    let a = folder_name(Path::new("/home/x/.local/share/paneldeck/paneldeck-data"));
    assert!(a.starts_with("paneldeck-data-") && a.len() == "paneldeck-data-".len() + 8, "{a}");
    assert_eq!(a, folder_name(Path::new("/home/x/.local/share/paneldeck/paneldeck-data/")));
    assert_ne!(a, folder_name(Path::new("/opt/pd/paneldeck-data")), "gleicher Name, anderer Ordner → anderer Unterordner");
    assert!(folder_name(Path::new("/opt/pd/profiles/Mein Profil")).starts_with("Mein_Profil-"));
    assert!(folder_name(Path::new("/")).starts_with("data-"));
}

#[test]
#[cfg(windows)]
fn folder_name_is_stable_per_data_folder() {
    let a = folder_name(Path::new(r"C:\Users\x\AppData\Local\Programs\Paneldeck\paneldeck-data"));
    assert!(a.starts_with("paneldeck-data-") && a.len() == "paneldeck-data-".len() + 8, "{a}");
    assert_eq!(a, folder_name(Path::new(r"c:/users/x/appdata/local/programs/paneldeck/paneldeck-data/")));
    assert_ne!(a, folder_name(Path::new(r"D:\pd\paneldeck-data")), "gleicher Name, anderer Ordner → anderer Unterordner");
    assert!(folder_name(Path::new(r"D:\pd\profiles\Mein Profil")).starts_with("Mein_Profil-"));
    assert!(folder_name(Path::new("/")).starts_with("data-"));
}

#[test]
fn settings_are_optional_and_tolerant() {
    let d = DataBackupSettings::default();
    assert!(d.enabled && d.keep == 7 && d.interval_hours == 24 && d.dir.is_empty());
    let s: crate::state::Settings = serde_json::from_str(r#"{"language":"En"}"#).unwrap();
    assert_eq!(s.data_backup, d, "fehlt = Standard");
    let s: crate::state::Settings = serde_json::from_str(r#"{"data_backup":{"enabled":false,"keep":500,"interval_hours":0,"dir":"D:\\bk"}}"#).unwrap();
    assert!(!s.data_backup.enabled);
    assert_eq!((s.data_backup.keep, s.data_backup.interval_hours, s.data_backup.dir.as_str()), (60, 1, r"D:\bk"));
    let s: crate::state::Settings = serde_json::from_str(r#"{"data_backup":{"enabled":"ja","keep":"x"}}"#).unwrap();
    assert!(s.data_backup.enabled && s.data_backup.keep == 7, "Unlesbares = Standard");
    let s: crate::state::Settings = serde_json::from_str(r#"{"data_backup":42,"backup_keep":3}"#).unwrap();
    assert_eq!(s.data_backup, d);
    assert_eq!(s.backup_keep, 3, "die Felder der Datenbank-Sicherung bleiben unverändert");
    let v = serde_json::to_value(crate::state::Settings::default()).unwrap();
    assert!(v.get("data_backup").is_none(), "Standard wird nicht geschrieben");
}

#[test]
fn default_root_follows_the_platform() {
    let env = |k: &str| -> Option<String> {
        match k {
            "LOCALAPPDATA" => Some(r"C:\U\AppData\Local".into()),
            "HOME" => Some("/home/u".into()),
            "XDG_DATA_HOME" => Some("relative/not/used".into()),
            _ => None,
        }
    };
    let r = root_from_env(&env).unwrap();
    #[cfg(windows)]
    assert_eq!(r, PathBuf::from(r"C:\U\AppData\Local").join(ROOT_NAME));
    #[cfg(target_os = "macos")]
    assert_eq!(r, PathBuf::from("/home/u/Library/Application Support").join(ROOT_NAME));
    #[cfg(all(unix, not(target_os = "macos")))]
    assert_eq!(r, PathBuf::from("/home/u/.local/share").join(ROOT_NAME), "relatives XDG_DATA_HOME zählt nicht");
    assert!(root_from_env(&|_| None).is_none());
    let mut s = DataBackupSettings::default();
    s.dir = r"D:\eigene".into();
    assert_eq!(root_for(&s), Some(PathBuf::from(r"D:\eigene")));
}

#[test]
fn backup_copies_everything_valuable_and_nothing_else() {
    let base = tmp("content");
    let data = sample(&base);
    let st = store(&base, &data);
    let b = st.create(Kind::Daily).unwrap();
    assert_eq!(b.path.parent().unwrap(), st.folder());
    assert!(parse_name(&b.name()).is_some_and(|(_, k)| k == Kind::Daily));
    for f in ["settings.json", "state.json", "chats/1.json", "themes/mine.json", META_FILE] {
        assert!(b.path.join(f).is_file(), "{f} fehlt");
    }
    for f in ["instance.lock", "ipc.json", "restore.pending", "cleanup-pending.json", "clipboard", "backups", "llamacpp-work", "profiles", "state.json.tmp", "paneldeck.db-wal", "paneldeck.db-shm"] {
        assert!(!b.path.join(f).exists(), "{f} gehört nicht in die Sicherung");
    }
    assert_eq!(db_marker(&b.path.join(crate::db::FILE)), "eins", "Datenbank per VACUUM INTO");
    let meta = read_meta(&b.path).unwrap();
    assert_eq!((meta.kind.as_str(), meta.version.as_str()), ("daily", env!("CARGO_PKG_VERSION")));
    assert_eq!(meta.source, data.display().to_string());
    assert_eq!(std::fs::read_to_string(st.folder().join(SOURCE_FILE)).unwrap().trim(), data.display().to_string());
    assert!(b.size > 0);
    assert!(!std::fs::read_dir(st.folder()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".partial")), "keine halbe Sicherung");
    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn backups_are_private_on_unix() {
    use std::os::unix::fs::PermissionsExt;
    let base = tmp("perm");
    let data = sample(&base);
    let st = store(&base, &data);
    let b = st.create(Kind::Daily).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    for d in [st.root.clone(), st.folder(), b.path.clone(), b.path.join("chats")] {
        assert_eq!(mode(&d), 0o700, "{}", d.display());
    }
    for f in [b.path.join("settings.json"), b.path.join(crate::db::FILE), b.path.join(META_FILE), st.folder().join(SOURCE_FILE)] {
        assert_eq!(mode(&f), 0o600, "{}", f.display());
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_root_inside_the_data_folder_is_never_copied_into_itself() {
    let base = tmp("inside");
    let data = sample(&base);
    let st = Store::new(data.join("my-full-backups"), data.clone());
    let b = st.create(Kind::Daily).unwrap();
    assert!(!b.path.join("my-full-backups").exists());
    let b2 = st.create(Kind::Daily).unwrap();
    assert!(!b2.path.join("my-full-backups").exists());
    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    let base = tmp("links");
    let data = sample(&base);
    let outside = base.join("outside");
    put(&outside.join("secret.txt"), "geheim");
    std::os::unix::fs::symlink(&outside, data.join("linked")).unwrap();
    let b = store(&base, &data).create(Kind::Daily).unwrap();
    assert!(!b.path.join("linked").exists());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn names_are_unique_within_a_second() {
    let base = tmp("unique");
    let data = sample(&base);
    let st = store(&base, &data);
    let names: Vec<String> = (0..3).map(|_| st.create(Kind::Daily).unwrap().name()).collect();
    let set: std::collections::HashSet<&String> = names.iter().collect();
    assert_eq!(set.len(), 3, "{names:?}");
    assert_eq!(st.list(false).len(), 3);
    let p = st.create(Kind::PreUpdate("3.5.3".into())).unwrap();
    assert!(p.name().contains("-pre-3.5.3"), "{}", p.name());
    assert!(st.create(Kind::PreUpdate("../x".into())).is_err(), "Version mit Pfadzeichen");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn retention_counts_each_kind_separately() {
    let base = tmp("rotate");
    let data = sample(&base);
    let st = store(&base, &data);
    let f = st.folder();
    for d in 1..=9 {
        fake(&f, &format!("2026-12-{d:02}_100000"), "a");
    }
    for d in 1..=7 {
        fake(&f, &format!("2026-11-{d:02}_100000-pre-3.5.{d}"), "a");
        fake(&f, &format!("2026-10-{d:02}_100000-pre-restore"), "a");
    }
    put(&f.join("not-a-backup").join("x"), "x");
    let removed = st.rotate(3);
    assert_eq!(removed.len(), 6 + 2 + 2);
    let l = st.list(false);
    let daily: Vec<String> = l.iter().filter(|b| b.kind == Kind::Daily).map(BackupInfo::name).collect();
    assert_eq!(daily, ["2026-12-09_100000", "2026-12-08_100000", "2026-12-07_100000"], "die neuesten bleiben");
    assert_eq!(l.iter().filter(|b| matches!(b.kind, Kind::PreUpdate(_))).count(), KEEP_PRE_UPDATE);
    assert_eq!(l.iter().filter(|b| b.kind == Kind::PreRestore).count(), KEEP_PRE_RESTORE);
    assert!(f.join("not-a-backup").exists(), "Fremdes bleibt");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn other_data_folders_are_never_touched() {
    let base = tmp("isolation");
    let data = sample(&base);
    let other_data = base.join("other").join("paneldeck-data");
    std::fs::create_dir_all(&other_data).unwrap();
    let st = store(&base, &data);
    let other = store(&base, &other_data);
    assert_ne!(st.folder(), other.folder());
    for d in 1..=5 {
        fake(&other.folder(), &format!("2026-12-{d:02}_100000"), "o");
    }
    st.create(Kind::Daily).unwrap();
    st.rotate(1);
    assert_eq!(other.list(false).len(), 5, "Grenzen gelten nur für den eigenen Unterordner");
    assert_eq!(st.list(false).len(), 1, "fremde Sicherungen stehen nicht in der Liste");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn installer_backups_belong_only_to_the_installed_data_folder() {
    let base = tmp("legacy");
    let data = sample(&base);
    let root = base.join("Paneldeck-Backups");
    for d in 1..=7 {
        fake(&root, &format!("2026-11-{d:02}_100000-pre-3.5.1"), "");
    }
    // Ein Ordner oben in der Wurzel, der keine Sicherung vor einem Update ist, zählt nicht.
    fake(&root, "2026-11-20_100000", "");
    let plain = Store::new(root.clone(), data.clone());
    assert!(plain.list(false).is_empty(), "ohne Bezug zum Installer keine fremden Sicherungen");
    let st = Store { legacy_root: Some(root.clone()), ..plain };
    let l = st.list(false);
    assert_eq!(l.len(), 7);
    assert!(l.iter().all(|b| b.legacy && b.kind == Kind::PreUpdate("3.5.1".into())));
    st.rotate(7);
    assert_eq!(st.list(false).len(), KEEP_PRE_UPDATE, "eigene Grenze von 5");
    assert!(root.join("2026-11-20_100000").exists());
    assert!(root.join("2026-11-07_100000-pre-3.5.1").exists() && !root.join("2026-11-01_100000-pre-3.5.1").exists(), "die ältesten gehen");
    // Zuordnung
    let exe = base.join("app");
    assert_eq!(installer_backs_up(&exe.join("paneldeck-data"), Some(&exe)), cfg!(windows));
    assert!(!installer_backs_up(&exe.join("paneldeck-data").join("profiles").join("p"), Some(&exe)));
    assert!(!installer_backs_up(&base.join("elsewhere"), Some(&exe)));
    assert!(!installer_backs_up(&exe.join("paneldeck-data"), None));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn due_catches_up_once_and_respects_the_interval() {
    assert!(due(None, 24, at(3, 10)), "noch keine Sicherung: sofort");
    assert!(!due(Some(at(3, 10)), 24, at(4, 9)));
    assert!(due(Some(at(3, 10)), 24, at(4, 10)));
    assert!(due(Some(at(1, 10)), 24, at(9, 10)), "mehrere verpasste ergeben eine");
    assert!(due(Some(at(9, 10)), 24, at(3, 10)), "Uhr zurückgestellt");
    assert!(!due(Some(at(3, 10)), 1, at(3, 10) + chrono::Duration::minutes(59)));
}

#[test]
fn scheduled_backup_skips_when_nothing_changed() {
    let base = tmp("change");
    let data = sample(&base);
    let st = store(&base, &data);
    let mut cfg = DataBackupSettings::default();
    let mut cache = DigestCache::default();
    let now = chrono::Local::now().naive_local();
    assert!(matches!(scheduled_step(&st, &cfg, now, &mut cache), Outcome::Created(_)), "Nachholen beim Start");
    assert_eq!(scheduled_step(&st, &cfg, now, &mut cache), Outcome::NotDue);
    let later = now + chrono::Duration::hours(25);
    assert_eq!(scheduled_step(&st, &cfg, later, &mut cache), Outcome::Unchanged, "fällig, aber nichts geändert");
    // Neu geschrieben mit gleichem Inhalt (wie das minütliche Speichern) ist keine Änderung.
    std::fs::write(data.join("state.json"), r#"{"sessions":[]}"#).unwrap();
    assert_eq!(scheduled_step(&st, &cfg, later, &mut cache), Outcome::Unchanged);
    // Was nicht gesichert wird, zählt nicht.
    put(&data.join("clipboard").join("new.png"), "x");
    put(&data.join("ipc.json"), r#"{"port":1}"#);
    assert_eq!(scheduled_step(&st, &cfg, later, &mut cache), Outcome::Unchanged);
    put(&data.join("chats").join("2.json"), "neu");
    assert!(matches!(scheduled_step(&st, &cfg, later, &mut cache), Outcome::Created(_)));
    std::fs::write(data.join("settings.json"), r#"{"language":"De"}"#).unwrap();
    assert!(matches!(scheduled_step(&st, &cfg, later + chrono::Duration::hours(25), &mut cache), Outcome::Created(_)));
    assert_eq!(st.list(false).len(), 3);
    cfg.enabled = false;
    put(&data.join("chats").join("3.json"), "neu");
    assert_eq!(scheduled_step(&st, &cfg, later + chrono::Duration::days(9), &mut cache), Outcome::Off);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn fingerprint_matches_what_was_copied() {
    let base = tmp("fp");
    let data = sample(&base);
    let st = store(&base, &data);
    let b = st.create(Kind::Daily).unwrap();
    assert_eq!(b.fingerprint.as_deref(), Some(fingerprint(&data, &st.root, &mut DigestCache::default()).as_str()));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn scheduler_thread_backs_up_at_start_and_on_request() {
    let base = tmp("thread");
    let data = sample(&base);
    let st = store(&base, &data);
    let s = Scheduler::start(st.clone(), DataBackupSettings::default());
    let wait = |s: &Scheduler| {
        let t0 = Instant::now();
        loop {
            if let Some(e) = s.try_recv() {
                return e;
            }
            assert!(t0.elapsed() < Duration::from_secs(20), "keine Antwort");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    assert!(matches!(wait(&s), Event::Created(_)), "beim Start nachgeholt");
    s.back_up_now();
    assert!(matches!(wait(&s), Event::Created(_)), "Jetzt sichern");
    drop(s);
    assert_eq!(st.list(false).len(), 2);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn restore_replaces_the_content_and_keeps_the_kept_entries() {
    let base = tmp("restore");
    let data = sample(&base);
    put(&data.join("chats").join("old-only.json"), "alt");
    let st = store(&base, &data);
    let b = st.create(Kind::Daily).unwrap();
    // Danach ändert sich alles.
    put(&data.join("settings.json"), r#"{"language":"De"}"#);
    std::fs::remove_file(data.join("chats").join("old-only.json")).unwrap();
    put(&data.join("chats").join("newer.json"), "neu");
    put(&data.join("only-now.txt"), "neu");
    make_db(&data.join(crate::db::FILE), "zwei");
    let pre = st.prepare_restore(&b.path).unwrap();
    assert_eq!(pre.kind, Kind::PreRestore);
    assert!(pre.path.join("chats").join("newer.json").is_file(), "neuere Chats liegen in der Sicherung davor");
    assert!(data.join(RESTORE_MARKER).is_file());
    let r = apply_pending_restore(&data).expect("vorgemerkt").unwrap();
    assert_eq!(r, RestoreReport { backup: b.path.clone(), pre_restore: Some(pre.path.clone()), takeover: None });
    assert_eq!(std::fs::read_to_string(data.join("settings.json")).unwrap(), r#"{"language":"En"}"#);
    assert!(data.join("chats").join("old-only.json").is_file());
    assert!(!data.join("chats").join("newer.json").exists() && !data.join("only-now.txt").exists());
    assert_eq!(db_marker(&data.join(crate::db::FILE)), "eins");
    assert!(!data.join(format!("{}-wal", crate::db::FILE)).exists() || db_marker(&data.join(crate::db::FILE)) == "eins");
    for k in ["instance.lock", "ipc.json", "backups/auto-20261114-103005.db", "profiles/work/settings.json", "clipboard/c.png", "llamacpp-work/w"] {
        assert!(data.join(k).exists(), "{k} bleibt");
    }
    assert!(!data.join(META_FILE).exists(), "die Beschreibung wird nicht zurückgespielt");
    assert!(!data.join(RESTORE_MARKER).exists() && !data.join(".restore-staging").exists() && !data.join(".restore-old").exists());
    assert!(apply_pending_restore(&data).is_none(), "Marker verbraucht");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn restore_of_an_installer_backup_skips_what_must_stay() {
    let base = tmp("restore-legacy");
    let data = sample(&base);
    let root = base.join("Paneldeck-Backups");
    // Der Installer kopiert alles außer instance.lock – auch ipc.json, backups/, profiles/.
    let lb = root.join("2026-12-01_100000-pre-3.5.1");
    put(&lb.join("settings.json"), r#"{"language":"Fr"}"#);
    put(&lb.join("ipc.json"), "alt");
    put(&lb.join("profiles").join("work").join("settings.json"), "alt");
    put(&lb.join("paneldeck.db-shm"), "shm");
    let st = Store { legacy_root: Some(root.clone()), ..Store::new(root.clone(), data.clone()) };
    st.prepare_restore(&lb).unwrap();
    apply_pending_restore(&data).unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(data.join("settings.json")).unwrap(), r#"{"language":"Fr"}"#);
    assert_eq!(std::fs::read_to_string(data.join("ipc.json")).unwrap(), "{}", "ipc.json bleibt");
    assert_eq!(std::fs::read_to_string(data.join("profiles").join("work").join("settings.json")).unwrap(), "{}", "Profile bleiben");
    assert!(!data.join("paneldeck.db-shm").exists());
    assert!(!data.join(crate::db::FILE).exists(), "die Sicherung hatte keine Datenbank");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn restore_never_moves_the_backup_folder_inside_the_data_folder() {
    let base = tmp("restore-inside");
    let data = sample(&base);
    let st = Store::new(data.join("fb"), data.clone());
    let b = st.create(Kind::Daily).unwrap();
    put(&data.join("settings.json"), "neu");
    st.prepare_restore(&b.path).unwrap();
    apply_pending_restore(&data).unwrap().unwrap();
    assert!(b.path.is_dir(), "die Ablage im Datenordner bleibt");
    assert_eq!(std::fs::read_to_string(data.join("settings.json")).unwrap(), r#"{"language":"En"}"#);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn restore_rejects_bad_backups_and_changes_nothing() {
    let base = tmp("restore-bad");
    let data = sample(&base);
    let st = store(&base, &data);
    let empty = base.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(st.prepare_restore(&empty).is_err(), "kein Paneldeck-Inhalt");
    assert!(st.prepare_restore(&base.join("missing")).is_err());
    let corrupt = base.join("corrupt");
    put(&corrupt.join("settings.json"), "{}");
    put(&corrupt.join(crate::db::FILE), "keine datenbank");
    assert!(st.prepare_restore(&corrupt).is_err(), "kaputte Datenbank");
    assert!(!data.join(RESTORE_MARKER).exists(), "nichts vorgemerkt");
    assert!(st.list(false).is_empty(), "keine Sicherung vor der Wiederherstellung angelegt");
    // Marker zeigt auf etwas Ungültiges: Fehler, Daten unverändert, Marker weg.
    put(&data.join(RESTORE_MARKER), &serde_json::to_string(&Marker { backup: corrupt.display().to_string(), pre_restore: None, takeover: None }).unwrap());
    assert!(apply_pending_restore(&data).unwrap().is_err());
    assert_eq!(std::fs::read_to_string(data.join("settings.json")).unwrap(), r#"{"language":"En"}"#);
    assert!(!data.join(RESTORE_MARKER).exists());
    put(&data.join(RESTORE_MARKER), "kein json");
    assert!(apply_pending_restore(&data).unwrap().is_err());
    assert!(!data.join(RESTORE_MARKER).exists());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_protected_entry_is_neither_moved_nor_overwritten() {
    let base = tmp("restore-protect");
    let data = sample(&base);
    let st = store(&base, &data);
    let b = st.create(Kind::Daily).unwrap();
    put(&data.join("chats").join("1.json"), "jetzt");
    put(&data.join("extra.txt"), "weg");
    restore_into(&data, &b.path, &[data.join("chats").join("1.json")]).unwrap();
    assert_eq!(std::fs::read_to_string(data.join("chats").join("1.json")).unwrap(), "jetzt", "geschützter Eintrag bleibt");
    assert!(!data.join("extra.txt").exists());
    let _ = std::fs::remove_dir_all(&base);
}

/// Scheitert das Beiseitelegen (Windows: eine Datei ist ohne Freigabe geöffnet) bzw. das Kopieren (Unix: unlesbare Datei),
/// wird alles zurückgenommen: der Datenordner ist unverändert, keine Zwischenordner bleiben.
#[test]
fn a_failure_rolls_everything_back() {
    let base = tmp("restore-rollback");
    let data = sample(&base);
    let st = store(&base, &data);
    let b = st.create(Kind::Daily).unwrap();
    put(&data.join("settings.json"), "jetzt");
    put(&data.join("zz-later.txt"), "bleibt");
    let intact = |data: &Path| {
        assert_eq!(std::fs::read_to_string(data.join("settings.json")).unwrap(), "jetzt", "Datenordner unverändert");
        assert!(data.join("zz-later.txt").is_file() && data.join("chats").join("1.json").is_file() && data.join("state.json").is_file());
        assert!(!data.join(".restore-staging").exists() && !data.join(".restore-old").exists());
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(data.join("chats").join("1.json")).unwrap();
        assert!(restore_into(&data, &b.path, &[]).is_err());
        drop(lock);
        intact(&data);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        put(&b.path.join("unreadable.json"), "x");
        std::fs::set_permissions(b.path.join("unreadable.json"), std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(b.path.join("unreadable.json")).is_err() {
            assert!(restore_into(&data, &b.path, &[]).is_err());
            intact(&data);
        }
    }
    let _ = (&b, &intact);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn image_generation_models_and_work_never_gallery_only_on_request_and_its_database_always() {
    let base = tmp("imagegen");
    let data = sample(&base);
    put(&data.join("models").join("checkpoints").join("sd15.safetensors"), "weights");
    put(&data.join("imagegen-work").join("keys").join("k"), "secret");
    put(&data.join("gallery").join("2026-12").join("a.png"), "png");
    make_db(&data.join(crate::imagegen::gallery::DB_FILE), "galerie");
    let st = store(&base, &data);
    let b = st.create(Kind::Daily).unwrap();
    assert_eq!(db_marker(&b.path.join(crate::imagegen::gallery::DB_FILE)), "galerie", "gallery.db immer, per VACUUM INTO");
    for f in ["models", "imagegen-work", "gallery", "gallery.db-wal", "gallery.db-shm"] {
        assert!(!b.path.join(f).exists(), "{f} gehört nicht in die Sicherung");
    }
    // Wiederherstellen: Sicherung ohne Galerie lässt die vorhandenen Bilder und die Modelle stehen
    put(&data.join("gallery").join("2026-12").join("b.png"), "png");
    make_db(&data.join(crate::imagegen::gallery::DB_FILE), "neuer");
    st.prepare_restore(&b.path).unwrap();
    apply_pending_restore(&data).expect("vorgemerkt").unwrap();
    assert_eq!(db_marker(&data.join(crate::imagegen::gallery::DB_FILE)), "galerie");
    for k in ["gallery/2026-12/a.png", "gallery/2026-12/b.png", "models/checkpoints/sd15.safetensors", "imagegen-work/keys/k"] {
        assert!(data.join(k).is_file(), "{k} bleibt");
    }
    // „Galerie sichern“ an
    set_include_gallery(true);
    let b2 = st.create(Kind::Daily);
    set_include_gallery(false);
    let b2 = b2.unwrap();
    assert!(b2.path.join("gallery").join("2026-12").join("b.png").is_file());
    assert!(!b2.path.join("models").exists());
    let _ = std::fs::remove_dir_all(&base);
}
