//! Tests zu #470: unlesbare Datendateien werden beiseitegelegt und gemeldet, nie überschrieben.

use super::*;
use crate::state::{self, Settings};

fn dir(tag: &str) -> PathBuf {
    crate::editor::test_dir(&format!("datafile-{tag}"))
}

/// Genau eine Meldung zu `path`; gibt sie zurück.
fn one(path: &Path) -> Problem {
    let r = reported(path);
    assert_eq!(r.len(), 1, "{r:?}");
    r.into_iter().next().unwrap()
}

/// Das Original liegt unverändert unter `<stamm>.unlesbar-…`, der alte Name ist frei.
fn moved_intact(p: &Problem, stem: &str, bytes: &[u8]) -> PathBuf {
    let to = p.moved_to.clone().expect("verschoben");
    let name = to.file_name().unwrap().to_string_lossy().to_string();
    assert!(name.starts_with(&format!("{stem}.{TAG}-")), "{name}");
    assert_eq!(std::fs::read(&to).unwrap(), bytes, "Original unverändert");
    assert!(!p.path.exists(), "alter Name frei");
    assert!(p.move_error.is_none());
    to
}

const BAD_UTF8: &[u8] = b"{\"language\":\"De\xff\"}";
const BAD_JSON: &[u8] = b"{\"language\": ";

#[test]
fn json_files_with_invalid_utf8_or_json_are_moved_aside_and_reported() {
    // settings, prompts, templates laufen über `state::load_json`.
    for (file, stem) in [("settings.json", "settings"), ("prompts.json", "prompts"), ("templates.json", "templates")] {
        for (case, bytes, want) in [("utf8", BAD_UTF8, Reason::NotUtf8), ("json", BAD_JSON, Reason::Invalid(String::new())), ("empty", &b""[..], Reason::Invalid(String::new()))] {
            let d = dir(&format!("{stem}-{case}"));
            let p = d.join(file);
            std::fs::write(&p, bytes).unwrap();
            let v: Option<serde_json::Value> = state::load_json(&p);
            assert!(v.is_none(), "{file} {case}");
            let r = one(&p);
            assert_eq!(std::mem::discriminant(&r.reason), std::mem::discriminant(&want), "{file} {case}: {r:?}");
            let to = moved_intact(&r, stem, bytes);
            // Späteres Speichern schreibt eine neue Datei, das Original bleibt.
            state::save_json(&p, &serde_json::json!({"x": 1}));
            assert!(p.exists());
            assert_eq!(std::fs::read(&to).unwrap(), bytes);
            let _ = std::fs::remove_dir_all(&d);
        }
    }
}

#[test]
fn templates_load_reports_a_broken_file() {
    let d = dir("templates-load");
    std::fs::write(d.join("templates.json"), BAD_JSON).unwrap();
    assert!(crate::templates::load(&d).is_empty());
    moved_intact(&one(&d.join("templates.json")), "templates", BAD_JSON);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn state_file_unreadable_as_a_whole_is_moved_aside() {
    for (case, bytes) in [("utf8", BAD_UTF8), ("json", BAD_JSON), ("array", &b"[1,2]"[..])] {
        let d = dir(&format!("state-{case}"));
        let p = d.join("state.json");
        std::fs::write(&p, bytes).unwrap();
        let (st, note) = state::load_saved(&p);
        assert!(st.sessions.is_empty() && note.is_none(), "{case}: gemeldet wird im Startdialog");
        moved_intact(&one(&p), "state", bytes);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn state_file_with_one_bad_session_keeps_the_rest_and_only_copies() {
    let d = dir("state-partial");
    let p = d.join("state.json");
    std::fs::write(&p, r#"{"sessions":[{"id":1},{"id":"kaputt"}],"next_id":2}"#).unwrap();
    let (st, note) = state::load_saved(&p);
    assert_eq!(st.sessions.len(), 1);
    assert!(note.is_some());
    assert!(p.exists() && reported(&p).is_empty(), "Teilfehler: kein Umbenennen, keine Startmeldung");
    assert!(std::fs::read_dir(&d).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("state.defekt-")));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn save_actions_invalid_json_is_moved_aside() {
    let d = dir("sa");
    let p = d.join(crate::save_actions::FILE);
    std::fs::write(&p, BAD_JSON).unwrap();
    let (cfg, meta, note) = crate::save_actions::load(&d);
    assert!(cfg.rules.is_empty() && meta.locked.is_none() && note.is_none());
    moved_intact(&one(&p), "save-actions", BAD_JSON);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn processes_invalid_json_is_moved_aside() {
    let d = dir("procs");
    let p = d.join(crate::procs::FILE);
    std::fs::write(&p, b"\"just a string\"").unwrap();
    let (l, meta, _) = crate::procs::load(&d);
    assert!(l.is_empty() && meta.locked.is_none());
    let r = one(&p);
    assert_eq!(r.reason, Reason::NotObject);
    moved_intact(&r, "processes", b"\"just a string\"");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn failed_rename_blocks_every_later_save_of_that_file() {
    let d = dir("norename");
    let p = d.join("settings.json");
    std::fs::write(&p, BAD_JSON).unwrap();
    fail_renames_in_this_thread(true);
    let s: Option<Settings> = state::load_json(&p);
    fail_renames_in_this_thread(false);
    assert!(s.is_none());
    let r = one(&p);
    assert!(r.moved_to.is_none() && r.move_error.is_some(), "{r:?}");
    assert!(is_blocked(&p));
    assert!(!r.outcome(Lang::En).is_empty() && !r.outcome(Lang::De).is_empty());
    state::save_json(&p, &Settings::default());
    let e = state::write_atomic(&p, b"{}").unwrap_err().to_string();
    assert!(e.contains("not saved") || e.contains("nicht gespeichert"), "{e}");
    assert_eq!(std::fs::read(&p).unwrap(), BAD_JSON, "nie überschrieben");
    assert!(!is_blocked(&d.join("prompts.json")), "nur diese Datei");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn failed_rename_locks_processes_and_save_actions() {
    let d = dir("norename-lists");
    std::fs::write(d.join(crate::procs::FILE), BAD_JSON).unwrap();
    std::fs::write(d.join(crate::save_actions::FILE), BAD_JSON).unwrap();
    fail_renames_in_this_thread(true);
    let (_, pmeta, _) = crate::procs::load(&d);
    let (scfg, smeta, _) = crate::save_actions::load(&d);
    fail_renames_in_this_thread(false);
    assert!(pmeta.locked.is_some() && smeta.locked.is_some());
    assert!(crate::procs::save(&d, &[], &pmeta).is_err());
    assert!(crate::save_actions::save(&d, &scfg, &smeta).is_err());
    assert_eq!(std::fs::read(d.join(crate::procs::FILE)).unwrap(), BAD_JSON);
    assert_eq!(std::fs::read(d.join(crate::save_actions::FILE)).unwrap(), BAD_JSON);
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(windows)]
#[test]
fn locked_file_is_reported_and_never_overwritten() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = dir("locked");
    let p = d.join("prompts.json");
    std::fs::write(&p, b"[]").unwrap();
    // Wie ein Virenscanner: ohne Freigabe geöffnet – Lesen und Umbenennen scheitern.
    let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&p).unwrap();
    let v: Option<serde_json::Value> = state::load_json(&p);
    assert!(v.is_none());
    let r = one(&p);
    assert!(matches!(r.reason, Reason::Read(_)) && r.moved_to.is_none() && r.move_error.is_some(), "{r:?}");
    drop(lock);
    state::save_json(&p, &serde_json::json!([{"name": "neu"}]));
    assert_eq!(std::fs::read(&p).unwrap(), b"[]", "auch nach dem Entsperren nicht überschrieben");
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(windows)]
#[test]
fn readable_but_unmovable_broken_file_is_never_overwritten() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = dir("readonly-share");
    let p = d.join("templates.json");
    std::fs::write(&p, BAD_JSON).unwrap();
    // Andere dürfen lesen, aber nicht umbenennen/löschen (FILE_SHARE_READ).
    let lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(&p).unwrap();
    assert!(crate::templates::load(&d).is_empty());
    let r = one(&p);
    assert!(matches!(r.reason, Reason::Invalid(_)) && r.move_error.is_some(), "{r:?}");
    drop(lock);
    crate::templates::save(&d, &[]);
    assert_eq!(std::fs::read(&p).unwrap(), BAD_JSON);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn target_names_are_unique_and_never_overwrite() {
    let d = dir("unique");
    let p = d.join("settings.json");
    let a = target_for(&p, "20261203-101500", &[]);
    assert_eq!(a.file_name().unwrap(), "settings.unlesbar-20261203-101500.json");
    std::fs::write(&a, "x").unwrap();
    let b = target_for(&p, "20261203-101500", &[]);
    assert_eq!(b.file_name().unwrap(), "settings.unlesbar-20261203-101500-2.json");
    // Datenbank: auch eine liegengebliebene Begleitdatei macht den Namen besetzt.
    let db = d.join("paneldeck.db");
    std::fs::write(d.join("paneldeck.unlesbar-1-1.db-wal"), "x").unwrap();
    assert_eq!(target_for(&db, "1-1", DB_SIDECARS).file_name().unwrap(), "paneldeck.unlesbar-1-1-2.db");
    // Zweimal kaputt in derselben Sekunde: zwei Originale.
    std::fs::write(d.join("prompts.json"), "x").unwrap();
    let first = quarantine(&d.join("prompts.json"), Reason::NotUtf8).unwrap();
    std::fs::write(d.join("prompts.json"), "y").unwrap();
    let second = quarantine(&d.join("prompts.json"), Reason::NotUtf8).unwrap();
    assert_ne!(first, second);
    assert_eq!(std::fs::read_to_string(&first).unwrap(), "x");
    assert_eq!(std::fs::read_to_string(&second).unwrap(), "y");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn bom_and_missing_files_are_not_reported() {
    let d = dir("ok");
    let p = d.join("settings.json");
    assert!(state::load_json::<Settings>(&p).is_none());
    std::fs::write(&p, "\u{feff}{\"language\":\"De\"}").unwrap();
    assert!(state::load_json::<Settings>(&p).is_some());
    assert!(p.exists() && reported(&p).is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn processes_without_rename_problems_load_normally() {
    let d = dir("procs-ok");
    std::fs::write(d.join(crate::procs::FILE), r#"{"version":1,"processes":[{"id":1,"name":"a","command":"x"}]}"#).unwrap();
    let (l, meta, note) = crate::procs::load(&d);
    assert_eq!(l.len(), 1);
    assert!(meta.locked.is_none() && note.is_none() && reported(&d.join(crate::procs::FILE)).is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn bridge_language_lookup_never_moves_settings() {
    let d = dir("bridge");
    let p = d.join("settings.json");
    std::fs::write(&p, BAD_JSON).unwrap();
    state::init_lang_from_disk(&d);
    assert!(p.exists() && reported(&p).is_empty(), "nur der Hub legt beiseite");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn missing_or_empty_database_with_existing_data_is_reported() {
    // Keine Daten: erster Start, nichts zu melden.
    let d = dir("db-first");
    let db = d.join(crate::db::FILE);
    assert!(!had_data(&d));
    assert!(check_db(&db, had_data(&d)));
    assert!(reported(&db).is_empty());
    let _ = std::fs::remove_dir_all(&d);

    // state.json vorhanden, Datenbank fehlt: möglicher Datenverlust.
    let d = dir("db-missing");
    let db = d.join(crate::db::FILE);
    std::fs::write(d.join("state.json"), "{}").unwrap();
    assert!(had_data(&d));
    assert!(check_db(&db, true), "neu anlegen ist nach der Meldung erlaubt");
    assert_eq!(one(&db).reason, Reason::DbMissing);
    assert!(crate::db::open(&d, &d.join("backups")).is_ok());
    let _ = std::fs::remove_dir_all(&d);

    // settings.json vorhanden, Datenbank 0 Byte.
    let d = dir("db-empty");
    let db = d.join(crate::db::FILE);
    std::fs::write(d.join("settings.json"), "{}").unwrap();
    std::fs::write(&db, b"").unwrap();
    assert!(check_db(&db, had_data(&d)));
    assert_eq!(one(&db).reason, Reason::DbEmpty);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn foreign_database_file_is_moved_aside_with_its_wal() {
    let d = dir("db-garbage");
    let db = d.join(crate::db::FILE);
    let junk = b"this is not an sqlite database, just some text that is long enough".to_vec();
    std::fs::write(&db, &junk).unwrap();
    std::fs::write(d.join("paneldeck.db-wal"), b"wal").unwrap();
    assert!(check_db(&db, true));
    let r = one(&db);
    assert_eq!(r.reason, Reason::NotDatabase);
    let to = moved_intact(&r, "paneldeck", &junk);
    assert!(to.to_string_lossy().ends_with(".db"));
    let mut wal = to.as_os_str().to_os_string();
    wal.push("-wal");
    assert_eq!(std::fs::read(PathBuf::from(wal)).unwrap(), b"wal", "WAL zieht mit um");
    assert!(!d.join("paneldeck.db-wal").exists());
    assert!(crate::db::open(&d, &d.join("backups")).is_ok(), "danach neue, leere Datenbank");
    // Eine gültige Datenbank bleibt unangetastet.
    assert!(check_db(&db, true));
    assert_eq!(reported(&db).len(), 1);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn failed_database_move_keeps_it_closed() {
    let d = dir("db-norename");
    let db = d.join(crate::db::FILE);
    std::fs::write(&db, b"garbage garbage garbage garbage").unwrap();
    fail_renames_in_this_thread(true);
    let ok = check_db(&db, true);
    fail_renames_in_this_thread(false);
    assert!(!ok, "nicht öffnen");
    assert!(one(&db).move_error.is_some());
    assert_eq!(std::fs::read(&db).unwrap(), b"garbage garbage garbage garbage");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn reasons_and_outcomes_have_both_languages() {
    let p = |reason, moved_to: Option<PathBuf>| Problem { path: PathBuf::from("x").join("settings.json"), reason, moved_to, move_error: None };
    let all = [
        p(Reason::Read("e".into()), Some(PathBuf::from("y"))),
        p(Reason::NotUtf8, Some(PathBuf::from("y"))),
        p(Reason::Invalid("e".into()), Some(PathBuf::from("y"))),
        p(Reason::NotObject, Some(PathBuf::from("y"))),
        p(Reason::NotDatabase, Some(PathBuf::from("y"))),
        p(Reason::DbMissing, None),
        p(Reason::DbEmpty, None),
        p(Reason::DbOpen("e".into()), None),
    ];
    for x in &all {
        assert_ne!(x.reason.text(Lang::En), x.reason.text(Lang::De), "{x:?}");
        assert!(!x.outcome(Lang::En).is_empty() && x.outcome(Lang::En) != x.outcome(Lang::De), "{x:?}");
    }
    assert_eq!(all[0].file_name(), "settings.json");
}

#[test]
fn cleanup_never_counts_moved_originals_as_old_backups() {
    // Alte Sicherungen sind beim Aufräumen vorausgewählt – ein beiseitegelegtes Original ist oft die einzige Kopie.
    assert!(!crate::cleanup::is_old_backup_name("settings.unlesbar-20261203-101500.json"));
    assert!(!crate::cleanup::is_old_backup_name("paneldeck.unlesbar-20261203-101500.db"));
}
