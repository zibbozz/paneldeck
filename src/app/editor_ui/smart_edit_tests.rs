//! Ende zu Ende mit dem Ersatz-Server (`examples/fake_lsp.rs`, #397): Umbenennen in einer Datei (direkt, ein
//! Rückgängig-Schritt) und in zwei Dateien (Vorschau, geschlossene Datei geöffnet und nicht gespeichert, Plattenprüfung,
//! in allen Dateien rückgängig), Quick-Fixes (direkt, Befehl ausgegraut, über `codeAction/resolve`), Formatieren über
//! den Server (Vorschau; beim Speichern mit Frist). Ohne den Ersatz-Server übersprungen.

use super::smart::State;
use super::{EditorPrefs, EditorUi};
use crate::editor::syntax::Mode;
use crate::lsp::{self, servers};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Env {
    ed: EditorUi,
    prefs: EditorPrefs,
    settings: lsp::SmartSettings,
    data: PathBuf,
    dir: PathBuf,
}

impl Env {
    fn tick(&mut self) {
        self.ed.smart_tick(&self.prefs, &self.settings, &self.data);
    }

    /// Ticken, bis `done` gilt (höchstens 10 s).
    fn until(&mut self, what: &str, done: impl Fn(&EditorUi) -> bool) {
        let t0 = Instant::now();
        while !done(&self.ed) {
            self.tick();
            assert!(t0.elapsed() < Duration::from_secs(60), "Zeitüberschreitung: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Datei öffnen, in den Smart-Modus schalten und warten, bis der Server sie kennt.
    fn open_smart(&mut self, p: &Path) -> u64 {
        let id = self.ed.open_path(p, false);
        self.ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&self.prefs);
        self.ed.set_doc_mode(id, Some(Mode::Smart));
        self.until("Server läuft", |ed| matches!(ed.smart.state_of(id), State::Running(_)) && ed.smart_doc_info(id).is_some());
        self.until("Server bereit", |ed| ed.smart_doc_info(id).and_then(|(k, ..)| ed.smart.servers.entries.get(&k)).and_then(|e| e.client.as_ref()).is_some_and(|c| c.supports(crate::lsp::features::FeatureKind::Rename)));
        id
    }

    fn text(&self, id: u64) -> String {
        self.ed.docs[&id].text().unwrap()
    }

    /// Cursor an Zeichen `pos` der aktiven Ansicht.
    fn cursor(&mut self, pos: usize) {
        let g = self.ed.panes.focused;
        let idx = self.ed.panes.groups[&g].active;
        let (Some(v), Some(e)) = self.ed.view_doc_mut(g, idx) else { panic!("Ansicht") };
        let d = e.doc.as_ref().unwrap();
        v.sync(d);
        v.sels = Some(d.new_selections(pos));
    }
}

fn setup(name: &str) -> Option<Env> {
    let exe = crate::lsp::client::tests::fake_server_exe()?;
    let dir = crate::lsp::client::tests::temp_root().join(format!("pd-smart-edit-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let proj = dir.join("proj");
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]\n").unwrap();
    std::fs::write(proj.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(proj.join("other.rs"), "fn other() {}\r\n").unwrap();
    std::fs::write(proj.join("slow.rs"), "fn slow() {}\n").unwrap();
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut ed = EditorUi::default();
    ed.smart.test_resolve = Some(servers::Launch { program: exe.clone(), args: vec![], found: exe, rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None });
    ed.smart_trust(&proj, &data).unwrap();
    Some(Env { ed, prefs: EditorPrefs::default(), settings: lsp::SmartSettings::default(), data, dir })
}

#[test]
fn rename_in_one_file_applies_directly_and_in_two_files_through_the_preview() {
    let Some(mut env) = setup("rename") else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    let proj = env.dir.join("proj");
    let main = env.open_smart(&proj.join("main.rs"));
    let g = env.ed.panes.focused;
    env.cursor(0);
    // Nur die offene Datei: direkt, ein Rückgängig-Schritt
    assert_eq!(env.ed.smart_rename_start(g), None);
    env.until("prepareRename", |ed| ed.smart.edit.rename.as_ref().is_some_and(|b| !b.waiting));
    assert_eq!(env.ed.smart.edit.rename.as_ref().map(|b| b.text.clone()).as_deref(), Some("fn"), "Vorschlag des Servers");
    env.ed.smart.edit.rename.as_mut().unwrap().text = "solo".into();
    assert_eq!(env.ed.smart_rename_confirm(), None);
    env.until("umbenannt", |ed| ed.docs[&main].text().unwrap().starts_with("solo"));
    assert!(env.ed.smart.edit.preview.is_none(), "keine Vorschau für nur diese Datei");
    assert!(env.ed.docs.get_mut(&main).unwrap().undo_user());
    assert_eq!(env.text(main), "fn main() {}\n", "ein Rückgängig-Schritt");
    // Zwei Dateien: Vorschau, `other.rs` geschlossen (Inhalt im Hintergrund gelesen)
    env.tick();
    env.cursor(0);
    env.ed.smart_rename_start(g);
    env.until("prepareRename", |ed| ed.smart.edit.rename.as_ref().is_some_and(|b| !b.waiting));
    env.ed.smart.edit.rename.as_mut().unwrap().text = "multi".into();
    env.ed.smart_rename_confirm();
    env.until("Vorschau", |ed| ed.smart.edit.preview.as_ref().is_some_and(|p| !p.loading()));
    {
        let p = env.ed.smart.edit.preview.as_ref().unwrap();
        assert_eq!(p.files.len(), 2);
        assert!(p.can_apply(), "{:?}", p.files.iter().map(|f| f.lines.as_ref().map(|r| r.is_ok())).collect::<Vec<_>>());
        let other = p.files.iter().find(|f| f.closed()).expect("geschlossene Datei");
        assert_eq!(other.summary, (1, 1));
    }
    // Platte geändert nach der Vorschau: nichts wird übernommen
    std::fs::write(proj.join("other.rs"), "fn other() { changed }\r\n").unwrap();
    env.ed.preview_apply(&env.prefs.clone());
    env.until("Prüfung", |ed| ed.smart.edit.preview.as_ref().is_some_and(|p| !p.applying()));
    assert!(env.ed.smart.edit.preview.as_ref().unwrap().error.as_deref().is_some_and(|e| e.contains("disk") || e.contains("Platte")), "{:?}", env.ed.smart.edit.preview.as_ref().unwrap().error);
    assert_eq!(env.text(main), "fn main() {}\n", "alles oder nichts");
    assert!(env.ed.doc_for_path(&proj.join("other.rs")).is_none(), "nichts geöffnet");
    // Neu: Datei wieder wie zuvor, Vorschau neu, anwenden
    std::fs::write(proj.join("other.rs"), "fn other() {}\r\n").unwrap();
    env.ed.smart.edit.preview = None;
    env.cursor(0);
    env.ed.smart_rename_start(g);
    env.until("prepareRename", |ed| ed.smart.edit.rename.as_ref().is_some_and(|b| !b.waiting));
    env.ed.smart.edit.rename.as_mut().unwrap().text = "multi".into();
    env.ed.smart_rename_confirm();
    env.until("Vorschau", |ed| ed.smart.edit.preview.as_ref().is_some_and(|p| !p.loading()));
    env.ed.want_focus = false;
    env.ed.preview_apply(&env.prefs.clone());
    env.until("angewendet", |ed| ed.smart.edit.preview.is_none());
    assert!(env.ed.want_focus, "Klicktest 3.5.0: nach *Anwenden* hat der Editor die Tastatur (Strg+Z ohne Klick)");
    let other = env.ed.doc_for_path(&proj.join("other.rs")).expect("in einem Reiter geöffnet");
    assert_eq!(env.text(main), "multi main() {}\n");
    assert_eq!(env.text(other), "multi other() {}\n");
    assert!(env.ed.docs[&other].dirty(), "geändert, aber nicht gespeichert");
    assert_eq!(std::fs::read_to_string(proj.join("other.rs")).unwrap(), "fn other() {}\r\n");
    assert_eq!(env.ed.panes.groups[&g].active_tab().map(|t| t.doc), Some(main), "das Ausgangsdokument bleibt vorn");
    // In allen Dateien rückgängig
    assert!(env.ed.multi_undo_ready());
    env.ed.smart_undo_multi();
    assert_eq!(env.text(main), "fn main() {}\n");
    assert_eq!(env.text(other), "fn other() {}\n");
    assert!(!env.ed.multi_undo_ready());
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn quick_fixes_apply_grey_out_commands_and_resolve_lazily() {
    let Some(mut env) = setup("fix") else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    let main = env.open_smart(&env.dir.join("proj").join("main.rs"));
    let g = env.ed.panes.focused;
    env.cursor(3);
    // Glühbirne: Diagnose an Zeile 1 (Ersatz-Server) → nach der Ruhe des Cursors Code-Aktionen
    env.until("Glühbirne", |ed| ed.smart.edit.fixes.as_ref().is_some_and(|f| f.has_quick_fix()));
    let (entries, _) = env.ed.fix_entries(g, main).unwrap();
    assert_eq!(entries.len(), 3);
    assert!(entries[0].1.is_none() && entries[0].0.contains("Fix it"), "{entries:?}");
    assert!(entries[1].1.is_some(), "Befehl ausgegraut");
    assert!(entries[2].1.is_none(), "über resolve");
    // Strg+. öffnet das Menü mit denselben Aktionen
    assert_eq!(env.ed.smart_quick_fix(g, None), None);
    assert!(env.ed.smart.edit.fixes.as_ref().is_some_and(|f| f.menu));
    assert!(env.ed.smart_fix_pick(1).is_some(), "Befehl: nur ein Grund");
    assert_eq!(env.ed.smart_fix_pick(0).as_deref().map(|h| h.contains(&crate::keys::pretty("Mod+Z", false)) || h.contains(&crate::keys::pretty("Mod+Z", true))), Some(true));
    assert_eq!(env.text(main), "// fn main() {}\n");
    // Neuer Stand: neu fragen, dann die träge Aktion über resolve
    env.until("neue Aktionen", |ed| ed.smart.edit.fixes.as_ref().is_some_and(|f| f.has_quick_fix() && Some(f.rev) == ed.docs[&main].doc.as_ref().map(|d| d.revision())));
    assert_eq!(env.ed.smart_fix_pick(2), None, "resolve läuft");
    env.until("resolve", |ed| ed.docs[&main].text().unwrap().starts_with("/* lazy */"));
    // Ohne Glühbirne (Einstellung aus) fragt nichts von selbst
    env.prefs.smart_bulb = None;
    env.ed.smart.edit.fixes = None;
    env.tick();
    std::thread::sleep(Duration::from_millis(300));
    env.tick();
    assert!(env.ed.smart.edit.fixes.is_none());
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn server_formatting_previews_by_hand_and_waits_at_most_the_limit_on_save() {
    let Some(mut env) = setup("format") else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    let proj = env.dir.join("proj");
    let main = env.open_smart(&proj.join("main.rs"));
    let g = env.ed.panes.focused;
    let prefs = env.prefs.clone();
    assert_eq!(env.ed.format_engine(main, &prefs, false), lsp::formatting::Engine::Server);
    let mut builtin = prefs.clone();
    builtin.smart_format.formatter.insert("rust".into(), lsp::formatting::Formatter::Builtin);
    assert_eq!(env.ed.format_engine(main, &builtin, false), lsp::formatting::Engine::Builtin, "Wahl je Sprache");
    // Von Hand: Vorschau, dann anwenden (ein Rückgängig-Schritt)
    assert!(env.ed.smart_format_start(g).is_some(), "Hinweis „formatiert …“");
    env.until("Vorschau", |ed| ed.smart.edit.preview.is_some());
    assert_eq!(env.text(main), "fn main() {}\n", "erst die Vorschau");
    env.ed.preview_apply(&prefs);
    env.until("formatiert", |ed| ed.smart.edit.preview.is_none());
    assert_eq!(env.text(main), "// formatted\nfn main() {}\n");
    assert!(env.ed.docs.get_mut(&main).unwrap().undo_user());
    // Beim Speichern: über den Server, ohne Vorschau, gespeichert
    let saved = env.ed.save_doc(main, None, &[crate::save_actions::Builtin::Format], &prefs, crate::state::Lang::En, &[]).unwrap();
    assert_eq!(saved.builtins.len(), 1);
    assert_eq!(saved.builtins[0].1, Ok(None), "{:?}", saved.builtins);
    assert_eq!(std::fs::read_to_string(proj.join("main.rs")).unwrap(), "// formatted\nfn main() {}\n");
    // Server zu langsam: nach der Frist unformatiert gespeichert, mit Hinweis
    let slow = env.open_smart(&proj.join("slow.rs"));
    let mut quick = prefs.clone();
    quick.smart_format.save_wait = Duration::from_millis(150);
    let t0 = Instant::now();
    let saved = env.ed.save_doc(slow, None, &[crate::save_actions::Builtin::Format], &quick, crate::state::Lang::En, &[]).unwrap();
    assert!(t0.elapsed() < Duration::from_secs(3));
    assert!(matches!(&saved.builtins[0].1, Ok(Some(h)) if h.contains("150 ms")), "{:?}", saved.builtins);
    assert_eq!(std::fs::read_to_string(proj.join("slow.rs")).unwrap(), "fn slow() {}\n");
    let _ = std::fs::remove_dir_all(&env.dir);
}

/// Review 3.5.0: Formatieren beim Speichern (Strg+S, automatisch) fragt den Server, ohne im UI-Thread zu warten;
/// gespeichert wird mit der Antwort – hat der Nutzer inzwischen getippt bzw. antwortet der Server nicht bis zur
/// Frist, unformatiert (das Speichern geht nie verloren).
#[test]
fn save_formatting_asks_without_waiting_and_saves_with_the_answer() {
    let Some(mut env) = setup("savefmt") else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    use crate::save_actions::{Builtin, SaveOrigin};
    let en = crate::state::Lang::En;
    let proj = env.dir.join("proj");
    let main = env.open_smart(&proj.join("main.rs"));
    let prefs = env.prefs.clone();
    // Fragen kehrt sofort zurück; geschrieben ist noch nichts
    assert!(env.ed.save_format_start(main, None, SaveOrigin::User, Duration::from_secs(8)));
    assert!(env.ed.save_format_waiting(main) && !env.ed.save_format_ready(main));
    assert_eq!(std::fs::read_to_string(proj.join("main.rs")).unwrap(), "fn main() {}\n");
    env.until("Antwort", |ed| ed.save_format_ready(main));
    let ready = env.ed.save_formats_ready();
    assert_eq!(ready.iter().map(|r| (r.0, r.2)).collect::<Vec<_>>(), vec![(main, SaveOrigin::User)]);
    let saved = env.ed.save_doc(main, None, &[Builtin::Format], &prefs, en, &[]).unwrap();
    assert_eq!(saved.builtins[0].1, Ok(None), "{:?}", saved.builtins);
    assert_eq!(std::fs::read_to_string(proj.join("main.rs")).unwrap(), "// formatted\nfn main() {}\n");
    assert!(env.ed.save_formats.is_empty(), "Ergebnis abgeholt");
    // Weitergetippt, bevor die Antwort da war: unformatiert gespeichert, das Getippte bleibt und ist auf der Platte
    assert!(env.ed.save_format_start(main, None, SaveOrigin::Autosave, Duration::from_secs(8)));
    {
        let d = env.ed.docs.get_mut(&main).unwrap().doc.as_mut().unwrap();
        let mut s = d.new_selections(0);
        d.apply_edits(&mut s, vec![crate::editor::TextEdit::new(0..0, "// typed\n")], crate::editor::EditOrigin::User).unwrap();
    }
    env.until("Antwort", |ed| ed.save_format_ready(main));
    let saved = env.ed.save_doc(main, None, &[Builtin::Format], &prefs, en, &[]).unwrap();
    assert!(matches!(&saved.builtins[0].1, Ok(Some(h)) if h.contains("changed while formatting")), "{:?}", saved.builtins);
    assert_eq!(std::fs::read_to_string(proj.join("main.rs")).unwrap(), env.text(main));
    assert!(env.text(main).starts_with("// typed\n// formatted\n"));
    // Server antwortet nie: fertig erst nach der Frist (abgebrochen), dann unformatiert gespeichert
    let slow = env.open_smart(&proj.join("slow.rs"));
    let mut quick = prefs.clone();
    quick.smart_format.save_wait = Duration::from_millis(1500);
    let t0 = Instant::now();
    assert!(env.ed.save_format_start(slow, None, SaveOrigin::User, quick.smart_format.save_wait));
    assert!(t0.elapsed() < Duration::from_millis(1500), "nicht gewartet");
    assert!(env.ed.save_formats_ready().is_empty(), "vor der Frist nicht fertig");
    env.until("Frist", |ed| ed.save_format_ready(slow) || Instant::now() >= t0 + Duration::from_millis(1600));
    let ready = env.ed.save_formats_ready();
    assert_eq!(ready.iter().map(|r| r.0).collect::<Vec<_>>(), vec![slow]);
    let saved = env.ed.save_doc(slow, None, &[Builtin::Format], &quick, en, &[]).unwrap();
    assert!(matches!(&saved.builtins[0].1, Ok(Some(h)) if h.contains("1500 ms")), "{:?}", saved.builtins);
    assert_eq!(std::fs::read_to_string(proj.join("slow.rs")).unwrap(), "fn slow() {}\n");
    // Ein anderer Speicherweg (z. B. Schließen) bricht eine offene Anfrage ab und wartet selbst (höchstens die Frist)
    assert!(env.ed.save_format_start(main, None, SaveOrigin::User, Duration::from_secs(8)));
    let saved = env.ed.save_doc(main, None, &[Builtin::Format], &prefs, en, &[]).unwrap();
    assert_eq!(saved.builtins[0].1, Ok(None), "{:?}", saved.builtins);
    assert!(env.ed.save_formats.is_empty() && !env.ed.save_format_waiting(main));
    let _ = std::fs::remove_dir_all(&env.dir);
}

/// Klicktest 3.5.0 (F2 auf ein Schlüsselwort): die eigene Meldung bleibt ein Satz in der Sprache der Oberfläche, der
/// (meist englische) Text des Servers steht als Zitat dahinter.
#[test]
fn server_text_is_quoted_after_the_own_sentence() {
    let s = super::smart_edit::with_server_text("Hier lässt sich nichts umbenennen.", " No references found at position ");
    assert!(s.starts_with("Hier lässt sich nichts umbenennen. "), "{s}");
    assert!(s.ends_with("„No references found at position“") || s.ends_with("“No references found at position”"), "{s}");
    assert!(s.contains("Sprachserver: ") || s.contains("Language server: "), "{s}");
    assert_eq!(super::smart_edit::with_server_text("Formatting failed.", "  "), "Formatting failed.");
}
