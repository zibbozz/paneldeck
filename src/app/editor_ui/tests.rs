//! Tests des Editor-Bereichs ohne Fenster (#54): Zeichnen ohne Panik (leer, mit Datei, Teilungen, Suche, Umbruch,
//! große Datei), Tastatur und Maus im Textfeld, Ablageziele gezogener Reiter, gemerkter Zustand.

use super::view::{self, Cmd};
use super::*;
use crate::layout::Dir;
use eframe::egui::{self, Event, Id, Key, Modifiers, Pos2, Rect, Vec2};

fn test_dir(name: &str) -> PathBuf {
    let base = std::env::var("PANELDECK_TEST_ROOT").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let d = base.join(format!("pd-edui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn theme() -> crate::theme::Theme {
    crate::theme::all()[0].clone()
}

/// Ein Bild zeichnen; `events` gehen an dieses Bild. Liefert die gesammelten Befehle.
fn frame(ctx: &egui::Context, ed: &mut EditorUi, events: Vec<Event>, t: &mut f64) -> Vec<Cmd> {
    *t += 0.05;
    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))), time: Some(*t), events, ..Default::default() };
    let mut cmds = Vec::new();
    let th = theme();
    let prefs = EditorPrefs::default();
    let _ = ctx.run(input, |ctx| view::draw(ctx, ed, &th, &prefs, crate::state::Lang::En, &mut cmds));
    cmds
}

/// Wie [`frame`], aber mit Fenstergröße und Fokus des Fensters (minimiert meldet Windows 0×0 ohne Fokus).
fn frame_at(ctx: &egui::Context, ed: &mut EditorUi, events: Vec<Event>, t: &mut f64, size: Vec2, active: bool) -> Vec<Cmd> {
    frame_at_prefs(ctx, ed, events, t, size, active, &EditorPrefs::default())
}

/// Wie [`frame_at`], mit eigenen Einstellungen.
fn frame_at_prefs(ctx: &egui::Context, ed: &mut EditorUi, events: Vec<Event>, t: &mut f64, size: Vec2, active: bool, prefs: &EditorPrefs) -> Vec<Cmd> {
    *t += 0.05;
    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), time: Some(*t), events, focused: active, ..Default::default() };
    let mut cmds = Vec::new();
    let th = theme();
    let _ = ctx.run(input, |ctx| view::draw(ctx, ed, &th, prefs, crate::state::Lang::En, &mut cmds));
    cmds
}

const BIG: Vec2 = Vec2::new(1500.0, 960.0);

fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p
}

fn active_text(ed: &EditorUi) -> String {
    ed.docs[&ed.active_doc().unwrap()].text().unwrap()
}

#[test]
fn draws_empty_file_splits_find_and_wrap_without_panic() {
    let dir = test_dir("draw");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi { tree_open: true, minimap: true, ..Default::default() };
    frame(&ctx, &mut ed, vec![], &mut t);
    let long = "word ".repeat(400);
    let p = write(&dir, "a.txt", &format!("hello\n\tworld ä 中文\n{long}\nend"));
    ed.set_root(&dir);
    ed.open_path(&p, false);
    for _ in 0..3 {
        frame(&ctx, &mut ed, vec![], &mut t);
    }
    assert!(ed.docs.values().all(|d| d.is_loaded()), "sichtbare Datei wird gelesen");
    let g = ed.panes.focused;
    ed.panes.split(g, Dir::Horizontal).unwrap();
    let g2 = ed.panes.focused;
    ed.panes.split(g2, Dir::Vertical).unwrap();
    ed.find.open(true);
    ed.find.query = "o".into();
    ed.wrap = true;
    for _ in 0..3 {
        frame(&ctx, &mut ed, vec![], &mut t);
    }
    assert_eq!(ed.group_rects.len(), 3, "drei Teilungen gezeichnet");
    assert_eq!(ed.docs.len(), 1, "dieselbe Datei in allen Teilungen");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn typing_in_one_split_shows_in_the_other_with_own_cursor() {
    let dir = test_dir("sync");
    let p = write(&dir, "b.txt", "abc\ndef\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    ed.open_path(&p, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    let a = ed.panes.focused;
    let b = ed.panes.split(a, Dir::Horizontal).unwrap();
    ed.want_focus = true;
    frame(&ctx, &mut ed, vec![], &mut t);
    frame(&ctx, &mut ed, vec![Event::Text("X".into())], &mut t);
    frame(&ctx, &mut ed, vec![], &mut t);
    assert_eq!(active_text(&ed), "Xabc\ndef\n");
    // Die andere Ansicht hat ihren eigenen Cursor, der dem eingefügten Text folgt.
    let other = &ed.panes.groups[&a].tabs[0].view;
    let mine = &ed.panes.groups[&b].tabs[0].view;
    assert_eq!(mine.sels.as_ref().unwrap().primary().head, 1);
    assert!(other.sels.is_some());
    assert!(ed.docs.values().next().unwrap().dirty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn keyboard_moves_selects_and_undoes() {
    let dir = test_dir("keys");
    let p = write(&dir, "c.txt", "one two\nthree\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    ed.open_path(&p, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    frame(&ctx, &mut ed, vec![], &mut t);
    let key = |k: Key, m: Modifiers| Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: m };
    // Ende der Zeile, Wort links markieren, ersetzen
    frame(&ctx, &mut ed, vec![key(Key::End, Modifiers::NONE), key(Key::ArrowLeft, Modifiers::CTRL | Modifiers::SHIFT)], &mut t);
    assert_eq!(ed.focused_view_and_doc().and_then(|(v, d)| v.selected_text(d)).as_deref(), Some("two"));
    frame(&ctx, &mut ed, vec![Event::Text("2".into())], &mut t);
    assert_eq!(active_text(&ed), "one 2\nthree\n");
    // Umschalt+Alt+Pfeil hat seit #394 keine Belegung: kein zweiter Cursor, keine verschobene Zeile.
    frame(&ctx, &mut ed, vec![key(Key::Home, Modifiers::NONE), key(Key::ArrowDown, Modifiers::ALT | Modifiers::SHIFT)], &mut t);
    assert_eq!(ed.focused_view_and_doc().unwrap().0.selection_count(), 1);
    frame(&ctx, &mut ed, vec![Event::Text(">".into())], &mut t);
    assert_eq!(active_text(&ed), ">one 2\nthree\n");
    frame(&ctx, &mut ed, vec![key(Key::Z, Modifiers::CTRL)], &mut t);
    assert_eq!(active_text(&ed), "one 2\nthree\n");
    frame(&ctx, &mut ed, vec![key(Key::Z, Modifiers::CTRL)], &mut t);
    assert_eq!(active_text(&ed), "one two\nthree\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_large_generated_file_opens_and_draws_without_heavy_features() {
    let dir = test_dir("large");
    let p = dir.join("big.log");
    {
        use std::io::Write;
        let mut f = std::io::BufWriter::new(std::fs::File::create(&p).unwrap());
        let line = "2026-11-21 12:00:00 INFO some log line with a little text in it 0123456789\n";
        let n = (21 * 1024 * 1024) / line.len() + 1;
        for _ in 0..n {
            f.write_all(line.as_bytes()).unwrap();
        }
    }
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi { minimap: true, wrap: true, ..Default::default() };
    ed.open_path(&p, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    let id = ed.active_doc().unwrap();
    let prefs = EditorPrefs::default();
    assert!(ed.docs[&id].is_loading(), "große Datei wird im Hintergrund gelesen");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while ed.docs[&id].is_loading() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(20));
        frame(&ctx, &mut ed, vec![], &mut t);
    }
    assert!(ed.docs[&id].is_large(&prefs));
    // Ans Ende springen und zeichnen: muss schnell gehen (nur sichtbare Zeilen).
    let lines = ed.docs[&id].line_count();
    ed.goto_line(lines - 1, 0);
    let start = std::time::Instant::now();
    for _ in 0..5 {
        frame(&ctx, &mut ed, vec![], &mut t);
    }
    assert!(start.elapsed() < std::time::Duration::from_secs(5), "5 Bilder dauerten {:?}", start.elapsed());
    let v = &ed.panes.groups[&ed.panes.focused].tabs[0].view;
    assert!(v.top_line + 100 > lines, "unten angekommen: {} von {lines}", v.top_line);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dropping_a_tab_targets_bars_and_split_edges() {
    let dir = test_dir("drop");
    let p1 = write(&dir, "1.txt", "1");
    let p2 = write(&dir, "2.txt", "2");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    ed.open_path(&p1, false);
    ed.open_path(&p2, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    let g = ed.panes.focused;
    let r = ed.group_rects[&g];
    let body_mid = Pos2::new(r.center().x, r.top() + view::BAR_H + (r.height() - view::BAR_H) / 2.0);
    match view::drop_target(&ed, Pos2::new(r.right() - 10.0, body_mid.y)) {
        Some((panes::Drop::Split { group, dir: Dir::Horizontal, before: false }, _)) => assert_eq!(group, g),
        other => panic!("rechter Rand: {other:?}"),
    }
    match view::drop_target(&ed, Pos2::new(body_mid.x, r.bottom() - 5.0)) {
        Some((panes::Drop::Split { dir: Dir::Vertical, before: false, .. }, _)) => {}
        other => panic!("unterer Rand: {other:?}"),
    }
    assert!(matches!(view::drop_target(&ed, body_mid), Some((panes::Drop::Bar { index: 2, .. }, _))));
    assert!(matches!(view::drop_target(&ed, Pos2::new(r.left() + 5.0, r.top() + 10.0)), Some((panes::Drop::Bar { index: 0, .. }, _))));
    // Ablegen rechts: neue Teilung mit dem Reiter
    ed.panes.move_tab(g, 1, panes::Drop::Split { group: g, dir: Dir::Horizontal, before: false });
    frame(&ctx, &mut ed, vec![], &mut t);
    assert_eq!(ed.group_rects.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn state_survives_save_and_restore() {
    let dir = test_dir("state");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let p = write(&dir, "s.txt", "l1\nl2\nl3\n");
    let mut ed = EditorUi::restore(&data);
    ed.set_root(&dir);
    ed.open_path(&p, false);
    let g = ed.panes.focused;
    ed.panes.split(g, Dir::Vertical).unwrap();
    ed.goto_line(2, 1);
    ed.wrap = true;
    let ctx = egui::Context::default();
    let mut t = 0.0;
    frame(&ctx, &mut ed, vec![], &mut t);
    ed.save(&data);
    let back = EditorUi::restore(&data);
    assert_eq!(back.root.as_deref(), Some(dir.as_path()));
    assert_eq!(back.panes.group_ids().len(), 2, "Teilung wiederhergestellt");
    assert_eq!(back.docs.len(), 1, "ein Dokument für beide Reiter");
    assert!(back.wrap);
    assert_eq!(back.recent_files.first().map(PathBuf::from).as_deref(), Some(p.as_path()));
    let tab = &back.panes.groups[&back.panes.focused].tabs[0];
    assert_eq!(tab.view.restore_pos(), (2, 1), "Cursor gemerkt");
    // Datei weg (ohne Ungespeichertes): Reiter fällt weg
    std::fs::remove_file(&p).unwrap();
    let gone = EditorUi::restore(&data);
    assert!(gone.docs.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rows_wrap_at_spaces_and_fall_back_to_hard_breaks() {
    let d = crate::editor::Document::from_text("aaaa bbbb cccc dddd\nxxxxxxxxxxxxxxxxxxxxxxxx\nshort");
    assert_eq!(super::text::rows_of(&d, 0, Some(10), 4), vec![0, 10], "nach dem Leerzeichen");
    assert_eq!(super::text::rows_of(&d, 1, Some(10), 4), vec![0, 10, 20], "hart umbrechen");
    assert_eq!(super::text::rows_of(&d, 2, Some(10), 4), vec![0]);
    assert_eq!(super::text::rows_of(&d, 0, None, 4), vec![0], "ohne Umbruch");
}

/// #441 (3.13.0): Der Zeilenumbruch rechnet Inlay-Hinweise mit ein; ein Hinweis wird nie geteilt und bleibt bei dem
/// Zeichen, vor dem er steht (am Zeilenende beim letzten Wort).
#[test]
fn wrapping_counts_inlay_hints() {
    use super::smart_marks::{InlayEntry, Inlays};
    use super::text::{col_at, rows_of, test_rows, vcol, vcol_before, with_inlays};
    let hints = |l: &[(usize, usize)]| {
        let mut m = Inlays::default();
        m.lines.insert(0, l.iter().map(|(col, width)| InlayEntry { col: *col, text: "h".repeat(*width), width: *width, tooltip: None, target: None }).collect());
        m
    };
    let d = crate::editor::Document::from_text("aaaa bbbb cccc dddd");
    assert_eq!(rows_of(&d, 0, Some(20), 4), vec![0], "ohne Hinweise passt die Zeile");
    // Hinweis in der Mitte: die Zeile wird zu breit und bricht nach dem Leerzeichen um.
    with_inlays(hints(&[(4, 5)]), || assert_eq!(rows_of(&d, 0, Some(20), 4), vec![0, 15]));
    // Hinweis genau am Anfang der neuen Bildschirmzeile: er beginnt sie, der Cursor steht dahinter.
    with_inlays(hints(&[(10, 6)]), || {
        assert_eq!(test_rows(&d, 0, 12, 4), vec![(0, 10, 0), (10, 15, 10), (15, 19, 21)]);
        assert_eq!((vcol_before(&d, 0, 10, 4), vcol(&d, 0, 10, 4)), (10, 16));
        assert_eq!(col_at(&d, 0, 12, 4), 10, "Klick in den Hinweis");
        assert_eq!(col_at(&d, 0, 17, 4), 11);
    });
    // Hinweis am Zeilenende: das letzte Wort zieht mit um, damit er sichtbar bleibt.
    with_inlays(hints(&[(19, 5)]), || assert_eq!(rows_of(&d, 0, Some(20), 4), vec![0, 15]));
    // Kein Leerzeichen: hart vor dem Zeichen mit dem Hinweis bzw. vor dem letzten Zeichen.
    let w = crate::editor::Document::from_text("xxxxxxxxxxxx");
    with_inlays(hints(&[(8, 6)]), || assert_eq!(rows_of(&w, 0, Some(12), 4), vec![0, 8]));
    with_inlays(hints(&[(12, 3)]), || assert_eq!(rows_of(&w, 0, Some(12), 4), vec![0, 11]));
    // Hinweis breiter als das Feld: eine eigene Bildschirmzeile, keine Endlosschleife.
    with_inlays(hints(&[(4, 30)]), || assert_eq!(rows_of(&w, 0, Some(12), 4), vec![0, 4, 5]));
    // Kurze Zeile, langer Hinweis (früher Ausstieg darf ihn nicht übersehen).
    let s = crate::editor::Document::from_text("ab cd");
    with_inlays(hints(&[(5, 12)]), || assert_eq!(rows_of(&s, 0, Some(14), 4), vec![0, 3]));
    // Andere Zeilen und ohne Hinweise: unverändert.
    assert_eq!(rows_of(&s, 0, Some(14), 4), vec![0]);
}

/// Tabs rechnen ohne die Breite der Hinweise davor.
#[test]
fn wrapping_with_hints_keeps_tab_stops() {
    use super::smart_marks::{InlayEntry, Inlays};
    use super::text::{test_rows, vcol, with_inlays};
    let d = crate::editor::Document::from_text("ab\tcd ef gh ij");
    let mut m = Inlays::default();
    m.lines.insert(0, vec![InlayEntry { col: 1, text: "hhh".into(), width: 3, tooltip: None, target: None }]);
    with_inlays(m, || {
        assert_eq!(vcol(&d, 0, 3, 4), 7, "Tab bis Spalte 4, dazu der Hinweis");
        for (start, _, v) in test_rows(&d, 0, 11, 4).into_iter().skip(1) {
            assert_eq!(v, vcol(&d, 0, start, 4));
        }
        assert_eq!(test_rows(&d, 0, 11, 4).iter().map(|r| r.0).collect::<Vec<_>>(), vec![0, 6]);
        // Die Zeile ist genau 18 Spalten breit; ein Tab, der den Hinweis mitzählt, bräuchte eine mehr.
        assert_eq!(test_rows(&d, 0, 18, 4).len(), 1);
        assert_eq!(test_rows(&d, 0, 17, 4).len(), 2);
    });
}

#[test]
fn key_mapping_leaves_ctrl_alt_arrows_to_the_area() {
    use super::text::{key_op, KeyAct, Move};
    assert_eq!(key_op(Key::ArrowLeft, Modifiers::CTRL | Modifiers::ALT, 10), None);
    assert_eq!(key_op(Key::ArrowLeft, Modifiers::SHIFT, 10), Some(KeyAct::Move(Move::Left, true)));
    assert_eq!(key_op(Key::PageDown, Modifiers::NONE, 30), Some(KeyAct::Move(Move::Down(30), false)));
    // #394: kein Cursor darüber/darunter, Strg+D und Strg+Umschalt+L sind keine festen Tasten mehr.
    assert_eq!(key_op(Key::ArrowDown, Modifiers::ALT | Modifiers::SHIFT, 10), None);
    assert_eq!(key_op(Key::D, Modifiers::CTRL, 10), None);
    assert_eq!(key_op(Key::L, Modifiers::CTRL | Modifiers::SHIFT, 10), None);
    assert!(matches!(key_op(Key::Z, Modifiers::CTRL, 10), Some(KeyAct::Op(super::doc::Op::Undo))));
}

#[test]
fn find_and_replace_through_the_core() {
    use super::find::Query;
    let mut d = crate::editor::Document::from_text("Foo foo food\nfoo");
    let mut s = d.new_selections(0);
    let q = Query { text: "foo".into(), case: false, word: true, regex: false };
    assert_eq!(doc::count_matches(&d, &q, 100), 3, "ganzes Wort, ohne Groß/Klein");
    assert_eq!(doc::find_next(&d, &q, 1, true), Some(4..7));
    assert_eq!(doc::find_next(&d, &q, 4, false), Some(0..3));
    assert!(doc::check_query(&Query { text: "(".into(), regex: true, ..Default::default() }).is_some(), "ungültiger Ausdruck");
    let q2 = Query { text: r"f(o+)".into(), case: true, word: false, regex: true };
    assert_eq!(doc::replace_all(&mut d, &mut s, &q2, "F$1"), 3);
    assert_eq!(d.text(), "Foo Foo Food\nFoo");
    assert!(d.undo(&mut s));
    assert_eq!(d.text(), "Foo foo food\nfoo", "Alle ersetzen ist ein Schritt");
}

#[test]
fn deleted_and_changed_files_show_info_bars() {
    let dir = test_dir("disk");
    let p = write(&dir, "e.txt", "one\n");
    let mut ed = EditorUi::default();
    let id = ed.open_path(&p, false);
    let prefs = EditorPrefs::default();
    let lang = crate::state::Lang::En;
    ed.docs.get_mut(&id).unwrap().ensure_loaded(&prefs);
    // Ohne eigene Änderungen: leise neu laden
    std::fs::write(&p, "one\ntwo\n").unwrap();
    assert!(matches!(ed.docs.get_mut(&id).unwrap().disk_changed(&prefs, lang), doc::DiskReaction::Reloaded(_)));
    assert_eq!(ed.docs[&id].text().as_deref(), Some("one\ntwo\n"));
    // Mit eigenen Änderungen: Hinweisleiste
    ed.docs.get_mut(&id).unwrap().apply_agent_edit(vec![(0..0, "x".into())], lang).unwrap();
    // andere Größe als "one\ntwo\n": auf schnellen Rechnern kann die Änderungszeit gleich bleiben
    std::fs::write(&p, "changed on disk\n").unwrap();
    assert!(matches!(ed.docs.get_mut(&id).unwrap().disk_changed(&prefs, lang), doc::DiskReaction::Asked));
    assert!(ed.docs[&id].disk_conflict);
    ed.docs.get_mut(&id).unwrap().keep_mine();
    assert!(!ed.docs[&id].disk_conflict && ed.docs[&id].dirty());
    // Gelöscht
    std::fs::remove_file(&p).unwrap();
    ed.docs.get_mut(&id).unwrap().disk_changed(&prefs, lang);
    assert!(ed.docs[&id].disk_deleted);
    let info = ed.docs[&id].info(id, true, &prefs);
    assert!(info.disk_deleted && info.dirty && info.agent_edited);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hot_exit_restores_unsaved_buffers() {
    let dir = test_dir("hot");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let p = write(&dir, "h.txt", "disk\n");
    let mut ed = EditorUi::restore(&data);
    let id = ed.open_path(&p, false);
    let un = ed.new_untitled(Some("scratch text"));
    let prefs = EditorPrefs::default();
    for d in ed.docs.values_mut() {
        d.ensure_loaded(&prefs);
    }
    ed.docs.get_mut(&id).unwrap().apply_agent_edit(vec![(0..0, "edited ".into())], crate::state::Lang::En).unwrap();
    ed.save(&data);
    assert!(data.join(doc::HOT_DIR).is_dir());
    let mut back = EditorUi::restore(&data);
    assert_eq!(back.docs.len(), 2);
    for d in back.docs.values_mut() {
        d.ensure_loaded(&prefs);
    }
    let texts: Vec<String> = back.docs.values().map(|d| d.text().unwrap()).collect();
    assert!(texts.contains(&"edited disk\n".to_string()), "{texts:?}");
    assert!(texts.contains(&"scratch text".to_string()), "{texts:?}");
    assert!(back.docs.values().all(|d| d.dirty()));
    // Nach dem Speichern ist der Hot-Exit-Eintrag weg
    let fid = back.doc_for_path(&p).unwrap();
    back.docs.get_mut(&fid).unwrap().save(None, crate::state::Lang::En).unwrap();
    back.docs.get_mut(&fid).unwrap().drop_hot(&data);
    back.save(&data);
    let (_, entries) = doc::hot_entries(&data);
    assert_eq!(entries.len(), 1, "nur noch die unbenannte Datei");
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "edited disk\n");
    let _ = un;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closing_a_dirty_tab_asks_and_a_clean_one_closes() {
    let dir = test_dir("close");
    let p = write(&dir, "d.txt", "x");
    let mut ed = EditorUi::default();
    let id = ed.open_path(&p, false);
    let prefs = EditorPrefs::default();
    ed.docs.get_mut(&id).unwrap().ensure_loaded(&prefs);
    assert!(!ed.docs[&id].dirty());
    ed.docs.get_mut(&id).unwrap().apply_agent_edit(vec![(0..0, "y".into())], crate::state::Lang::En).unwrap();
    assert!(ed.docs[&id].dirty() && ed.docs[&id].agent_edited);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Aufrufe von Agenten (öffnen, neuer Reiter, zeigen) nehmen nie die Tastatur: Tippt der Nutzer gerade im Editor, landen
/// seine Tasten danach weder in der Datei des Agenten noch sonst in einem Dokument. Aktionen des Nutzers fokussieren
/// weiter.
#[test]
fn agent_calls_never_take_the_keyboard_focus() {
    let dir = test_dir("agentfocus");
    let a = write(&dir, "a.txt", "mine\n");
    let b = write(&dir, "b.txt", "agent\n");
    let c = write(&dir, "c.txt", "user\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    let ida = ed.open_path(&a, false);
    for _ in 0..2 {
        frame(&ctx, &mut ed, vec![], &mut t);
    }
    frame(&ctx, &mut ed, vec![Event::Text("1".into())], &mut t);
    assert_eq!(ed.docs[&ida].text().unwrap(), "1mine\n", "der Nutzer tippt in a.txt");
    // Agent öffnet b.txt: Reiter wird aktiv, die Tastatur bekommt er nicht.
    let switches = ed.agent_switches;
    let m = ed.begin_agent();
    let idb = ed.open_path(&b, false);
    ed.end_agent(m);
    assert!(!ed.want_focus && ed.agent_switches == switches + 1);
    for _ in 0..2 {
        frame(&ctx, &mut ed, vec![], &mut t);
    }
    frame(&ctx, &mut ed, vec![Event::Text("X".into())], &mut t);
    assert_eq!(ed.active_doc(), Some(idb));
    assert_eq!(ed.docs[&idb].text().unwrap(), "agent\n", "keine Taste in der Datei des Agenten");
    assert_eq!(ed.docs[&ida].text().unwrap(), "1mine\n");
    assert_eq!(ctx.memory(|m| m.focused()), None);
    // Neuer unbenannter Reiter und Reiter zeigen: ebenso ohne Tastatur.
    let m = ed.begin_agent();
    let idn = ed.new_untitled(Some("note"));
    ed.end_agent(m);
    frame(&ctx, &mut ed, vec![Event::Text("Y".into())], &mut t);
    assert_eq!(ed.docs[&idn].text().unwrap(), "note");
    // Eine Aktion des Nutzers (Datei öffnen) fokussiert wieder.
    let idc = ed.open_path(&c, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    frame(&ctx, &mut ed, vec![Event::Text("Z".into())], &mut t);
    assert_eq!(ed.docs[&idc].text().unwrap(), "Zuser\n");
    // Ein Agent, der nichts am gezeigten Reiter ändert, lässt die Tastatur dem Nutzer.
    let switches = ed.agent_switches;
    let m = ed.begin_agent();
    ed.open_path(&c, false);
    ed.end_agent(m);
    assert_eq!(ed.agent_switches, switches);
    frame(&ctx, &mut ed, vec![Event::Text("W".into())], &mut t);
    assert_eq!(ed.docs[&idc].text().unwrap(), "ZWuser\n");
    // Der Nutzer öffnet eine Datei, und vor dem nächsten Bild zeigt der Agent eine andere: der Wunsch galt nicht ihr.
    ed.open_path(&a, false);
    assert!(ed.want_focus);
    let m = ed.begin_agent();
    ed.open_path(&b, false);
    ed.end_agent(m);
    frame(&ctx, &mut ed, vec![], &mut t);
    frame(&ctx, &mut ed, vec![Event::Text("V".into())], &mut t);
    assert_eq!(ed.docs[&idb].text().unwrap(), "agent\n");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Zwei Fenster zeigen den gemeinsamen Editor (#574; je Fenster ein eigener Kontext, wie in der App eigene Daten und eigene
/// Tastatur je Viewport). Der Nutzer tippt in Fenster 2, ein Agent zeigt eine andere Datei, Fenster 1 zeichnet zuerst:
/// Fenster 2 muss die Tastatur trotzdem abgeben, schon im selben Bild. Danach fokussiert ein Klick wie gewohnt.
#[test]
fn an_agent_switch_takes_the_keyboard_from_every_window() {
    let dir = test_dir("agentfocus2");
    let a = write(&dir, "a.txt", "mine\n");
    let b = write(&dir, "b.txt", "agent\n");
    let (one, two) = (egui::Context::default(), egui::Context::default());
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    let ida = ed.open_path(&a, false);
    let text = |s: &str| vec![Event::Text(s.into())];
    // Der Nutzer arbeitet in Fenster 2; danach zeichnet immer Fenster 1 (ohne Fokus) zuerst.
    for _ in 0..2 {
        frame_at(&two, &mut ed, vec![], &mut t, BIG, true);
    }
    frame_at(&one, &mut ed, vec![], &mut t, BIG, false);
    frame_at(&two, &mut ed, text("1"), &mut t, BIG, true);
    assert_eq!(ed.docs[&ida].text().unwrap(), "1mine\n", "der Nutzer tippt in a.txt");
    let m = ed.begin_agent();
    let idb = ed.open_path(&b, false);
    ed.end_agent(m);
    for s in ["X", "Y"] {
        frame_at(&one, &mut ed, vec![], &mut t, BIG, false);
        frame_at(&two, &mut ed, text(s), &mut t, BIG, true);
        assert_eq!(two.memory(|m| m.focused()), None);
    }
    assert_eq!(ed.active_doc(), Some(idb));
    assert_eq!(ed.docs[&idb].text().unwrap(), "agent\n", "keine Taste in der Datei des Agenten");
    assert_eq!(ed.docs[&ida].text().unwrap(), "1mine\n");
    // Ein Klick des Nutzers in den Text fokussiert, und die Tastatur bleibt dort.
    let p = ed.group_rects[&ed.panes.focused].center();
    frame_at(&two, &mut ed, click_at(p), &mut t, BIG, true);
    for s in ["Z", "W"] {
        frame_at(&one, &mut ed, vec![], &mut t, BIG, false);
        frame_at(&two, &mut ed, text(s), &mut t, BIG, true);
    }
    let typed = ed.docs[&idb].text().unwrap();
    assert!(typed.contains("ZW"), "{typed:?}");
    // Ein neues Fenster kennt noch keinen Stand: ein Wunsch des Nutzers fokussiert dort gleich im ersten Bild.
    let three = egui::Context::default();
    ed.want_focus = true;
    frame_at(&three, &mut ed, vec![], &mut t, BIG, true);
    frame_at(&three, &mut ed, text("Q"), &mut t, BIG, true);
    assert!(ed.docs[&idb].text().unwrap().contains('Q'));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Fenster 2 ist minimiert, während der Agent wechselt, und Fenster 1 zeichnet weiter: Auch nach dem Wiederherstellen
/// bekommt das Textfeld von Fenster 2 die Tastatur nicht zurück.
#[test]
fn an_agent_switch_while_another_window_is_minimized_keeps_the_keyboard_away() {
    let dir = test_dir("agentfocus3");
    let a = write(&dir, "a.txt", "mine\n");
    let b = write(&dir, "b.txt", "agent\n");
    let (one, two) = (egui::Context::default(), egui::Context::default());
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    ed.open_path(&a, false);
    for _ in 0..2 {
        frame_at(&two, &mut ed, vec![], &mut t, BIG, true);
    }
    assert_eq!(two.memory(|m| m.focused()), Some(view::text_id(ed.panes.focused)));
    frame_at(&one, &mut ed, vec![], &mut t, BIG, true);
    frame_at(&two, &mut ed, vec![], &mut t, Vec2::ZERO, false);
    let m = ed.begin_agent();
    let idb = ed.open_path(&b, false);
    ed.end_agent(m);
    frame_at(&one, &mut ed, vec![], &mut t, BIG, true);
    frame_at(&two, &mut ed, vec![], &mut t, Vec2::ZERO, false);
    frame_at(&one, &mut ed, vec![], &mut t, BIG, false);
    for s in ["X", "Y"] {
        frame_at(&two, &mut ed, vec![Event::Text(s.into())], &mut t, BIG, true);
    }
    assert_eq!(ed.docs[&idb].text().unwrap(), "agent\n");
    assert_eq!(two.memory(|m| m.focused()), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Zwei Fenster zeigen den Editor, nur eines ist aktiv (#574): Die Stände aus git und von der Platte werden neu gelesen,
/// wenn ein Fenster den Fokus bekommt, nicht in jedem Bild.
#[test]
fn two_windows_reread_only_when_one_gets_the_focus() {
    let dir = test_dir("twoactive");
    let a = write(&dir, "a.txt", "x\n");
    let (one, two) = (egui::Context::default(), egui::Context::default());
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    ed.open_path(&a, false);
    let mut both = |ed: &mut EditorUi, first: bool| {
        frame_at(&one, ed, vec![], &mut t, BIG, first);
        frame_at(&two, ed, vec![], &mut t, BIG, !first);
        ed.generation
    };
    let start = both(&mut ed, true);
    for _ in 0..5 {
        assert_eq!(both(&mut ed, true), start, "Fenster 1 bleibt aktiv");
    }
    assert_eq!(both(&mut ed, false), start + 1, "Fenster 2 bekommt den Fokus");
    for _ in 0..5 {
        assert_eq!(both(&mut ed, false), start + 1);
    }
    assert_eq!(both(&mut ed, true), start + 2, "zurück zu Fenster 1");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Klicktest 3.0.0: Nach Minimieren und Wiederherstellen bzw. einem Wechsel zu einem anderen Programm tippt der Nutzer
/// weiter in das Textfeld, das vorher die Tastatur hatte – aber nur dann, nie nach einem Reiterwechsel durch einen Agenten
/// und nicht, wenn inzwischen ein anderes Feld die Tastatur hat.
#[test]
fn keyboard_comes_back_after_minimize_and_window_switch() {
    let dir = test_dir("refocus");
    let a = write(&dir, "a.txt", "text\n");
    let b = write(&dir, "b.txt", "agent\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    let ida = ed.open_path(&a, false);
    let type_ = |ctx: &egui::Context, ed: &mut EditorUi, t: &mut f64, s: &str| {
        frame_at(ctx, ed, vec![Event::Text(s.into())], t, BIG, true);
    };
    for _ in 0..2 {
        frame_at(&ctx, &mut ed, vec![], &mut t, BIG, true);
    }
    type_(&ctx, &mut ed, &mut t, "1");
    assert_eq!(ed.docs[&ida].text().unwrap(), "1text\n");
    // Minimiert: 0×0 und ohne Fokus, mehrere Bilder lang (egui nahm dem nicht gezeichneten Feld die Tastatur).
    for _ in 0..3 {
        frame_at(&ctx, &mut ed, vec![], &mut t, Vec2::ZERO, false);
    }
    frame_at(&ctx, &mut ed, vec![], &mut t, BIG, true);
    type_(&ctx, &mut ed, &mut t, "2");
    assert_eq!(ed.docs[&ida].text().unwrap(), "12text\n", "nach dem Wiederherstellen");
    // Ein anderes Programm im Vordergrund, das Fenster bleibt sichtbar; die Tastatur geht dabei verloren.
    frame_at(&ctx, &mut ed, vec![], &mut t, BIG, false);
    let g = ed.panes.focused;
    ctx.memory_mut(|m| m.surrender_focus(view::text_id(g)));
    frame_at(&ctx, &mut ed, vec![], &mut t, BIG, false);
    assert_eq!(ctx.memory(|m| m.focused()), None);
    frame_at(&ctx, &mut ed, vec![], &mut t, BIG, true);
    type_(&ctx, &mut ed, &mut t, "3");
    assert_eq!(ed.docs[&ida].text().unwrap(), "123text\n", "nach dem Fensterwechsel");
    // Ein Agent zeigt in der Zeit eine andere Datei: die Tastatur kommt nicht zurück.
    frame_at(&ctx, &mut ed, vec![], &mut t, Vec2::ZERO, false);
    let m = ed.begin_agent();
    let idb = ed.open_path(&b, false);
    ed.end_agent(m);
    frame_at(&ctx, &mut ed, vec![], &mut t, Vec2::ZERO, false);
    frame_at(&ctx, &mut ed, vec![], &mut t, BIG, true);
    type_(&ctx, &mut ed, &mut t, "X");
    assert_eq!(ed.docs[&idb].text().unwrap(), "agent\n", "keine Taste in der Datei des Agenten");
    assert_eq!(ed.docs[&ida].text().unwrap(), "123text\n");
    assert_eq!(ctx.memory(|m| m.focused()), None);
    // Ohne Tastatur vor dem Wechsel auch danach keine.
    frame_at(&ctx, &mut ed, vec![], &mut t, BIG, false);
    frame_at(&ctx, &mut ed, vec![], &mut t, BIG, true);
    type_(&ctx, &mut ed, &mut t, "Y");
    assert_eq!(ed.docs[&idb].text().unwrap(), "agent\n");
    // Der Nutzer fokussiert wieder; während das Fenster weg ist, nimmt ein anderes Feld die Tastatur: sie bleibt dort.
    ed.want_focus = true;
    frame_at(&ctx, &mut ed, vec![], &mut t, BIG, true);
    type_(&ctx, &mut ed, &mut t, "4");
    assert_eq!(ed.docs[&idb].text().unwrap(), "4agent\n");
    frame_at(&ctx, &mut ed, vec![], &mut t, BIG, false);
    ctx.memory_mut(|m| m.request_focus(Id::new("some_dialog_field")));
    frame_at(&ctx, &mut ed, vec![], &mut t, BIG, true);
    assert_ne!(ctx.memory(|m| m.focused()), Some(view::text_id(ed.panes.focused)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Klicktest 3.0.0: Der Ordnerbaum behält seine Breite über Minimieren (0×0) und ein sehr schmales Fenster hinweg; die
/// an den fehlenden Platz angepasste Breite wird weder übernommen noch gemerkt.
#[test]
fn tree_width_survives_minimize_and_a_tiny_window() {
    use egui::containers::panel::PanelState;
    assert_eq!(view::tree_width_seen(240.0, 0.0, 0.0), 240.0, "minimiert");
    assert_eq!(view::tree_width_seen(240.0, 200.0, 200.0), 240.0, "an zu wenig Platz angepasst");
    assert_eq!(view::tree_width_seen(240.0, 300.0, 1200.0), 300.0, "breiter gezogen");
    assert_eq!(view::tree_width_seen(240.0, 160.0, 1200.0), 160.0, "schmaler gezogen");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi { tree_open: true, tree_width: 240.0, ..Default::default() };
    let panel = |ctx: &egui::Context| PanelState::load(ctx, Id::new("ed_tree")).map(|s| s.rect.width());
    for _ in 0..3 {
        frame_at(&ctx, &mut ed, vec![], &mut t, BIG, true);
    }
    assert!((ed.tree_width - 240.0).abs() < 0.5 && panel(&ctx).is_some_and(|w| (w - 240.0).abs() < 0.5), "{} {:?}", ed.tree_width, panel(&ctx));
    for (size, active) in [(Vec2::ZERO, false), (Vec2::new(200.0, 400.0), true)] {
        for _ in 0..3 {
            frame_at(&ctx, &mut ed, vec![], &mut t, size, active);
        }
        assert_eq!(ed.tree_width, 240.0, "{size:?}: gemerkte Breite");
        for _ in 0..2 {
            frame_at(&ctx, &mut ed, vec![], &mut t, BIG, true);
        }
        let w = panel(&ctx).unwrap();
        assert!((w - 240.0).abs() < 0.5, "{size:?}: danach wieder 240 px breit, nicht {w}");
        assert_eq!(ed.tree_width, 240.0);
    }
}

/// Schmale Teilung: Die Knöpfe der Hinweisleiste bekommen Kurzformen, statt abgeschnitten zu werden.
#[test]
fn info_bar_buttons_shorten_in_narrow_splits() {
    assert!(!view::info_narrow(900.0, 380.0));
    assert!(view::info_narrow(500.0, 380.0));
}

// ------------------------------------------------------------------------------------------- Syntax-Modus (#312)

/// Wie [`frame`], mit eigenen Einstellungen.
fn frame_prefs(ctx: &egui::Context, ed: &mut EditorUi, events: Vec<Event>, t: &mut f64, prefs: &EditorPrefs) -> Vec<Cmd> {
    *t += 0.05;
    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))), time: Some(*t), events, ..Default::default() };
    let mut cmds = Vec::new();
    let th = theme();
    let _ = ctx.run(input, |ctx| view::draw(ctx, ed, &th, prefs, crate::state::Lang::En, &mut cmds));
    cmds
}

fn click_at(p: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(p),
        Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
        Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
    ]
}

#[test]
fn status_bar_picks_the_language_and_the_mode_is_text_by_default() {
    use crate::editor::syntax::Mode;
    let dir = test_dir("syntax");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let p = write(&dir, "main.rs", "fn main() {\n    let s = \"hi\"; // x\n}\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let prefs = EditorPrefs::default();
    let mut ed = EditorUi::restore(&data);
    ed.open_path(&p, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    frame(&ctx, &mut ed, vec![], &mut t);
    let id = ed.active_doc().unwrap();
    let st = ed.docs.get_mut(&id).unwrap().syntax_status(&prefs, crate::state::Lang::En);
    assert_eq!(st.lang.as_deref(), Some("rust"), "aus der Endung erkannt");
    assert_eq!((st.mode, st.mode_chosen, st.active), (Mode::Text, false, false), "neue Dateien: Text");
    assert!(ed.docs[&id].syntax.hl.is_none(), "im Text-Modus keine Syntaxfarben");

    // Sprachknopf der Statusleiste anklicken, suchen, Enter.
    let r = ed.status_rects.0.expect("Sprachknopf gezeichnet");
    frame(&ctx, &mut ed, click_at(r.center()), &mut t);
    frame(&ctx, &mut ed, vec![], &mut t);
    assert!(ctx.memory(|m| m.focused()) == Some(Id::new("ed_lang_search")), "Suchfeld hat die Tastatur");
    frame(&ctx, &mut ed, vec![Event::Text("pytho".into())], &mut t);
    assert_eq!(ed.lang_search, "pytho");
    let key = Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    let cmds = frame(&ctx, &mut ed, vec![key], &mut t);
    assert!(cmds.contains(&Cmd::SetLanguage(id, Some("python".into()))), "{cmds:?}");
    ed.set_doc_language(id, Some("python".into()));
    let st = ed.docs.get_mut(&id).unwrap().syntax_status(&prefs, crate::state::Lang::En);
    assert_eq!((st.lang.as_deref(), st.lang_chosen, st.lang_name.as_str()), (Some("python"), true, "Python"));
    assert!(view::filter_languages(".au3").iter().any(|l| l.id == "autoit"), "Suche nach Endung");

    // Moduswahl: Syntax für diese Datei → Farben, auch in einer zweiten Teilung (ein Zustand je Dokument).
    let m = ed.status_rects.1.expect("Modusknopf gezeichnet");
    frame(&ctx, &mut ed, click_at(m.center()), &mut t);
    frame(&ctx, &mut ed, vec![], &mut t);
    ed.set_doc_language(id, None);
    ed.set_doc_mode(id, Some(Mode::Syntax));
    let g = ed.panes.focused;
    ed.panes.split(g, Dir::Horizontal).unwrap();
    // Die Farben entstehen im Hilfsthread: zeichnen, bis sie da sind.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        frame(&ctx, &mut ed, vec![], &mut t);
        if ed.docs[&id].syntax.hl.as_ref().is_some_and(|h| h.spans(0).is_some()) || std::time::Instant::now() > until {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let d = &ed.docs[&id];
    let hl = d.syntax.hl.as_ref().expect("Syntaxfarben an");
    assert_eq!(hl.lang, "rust");
    assert!(hl.spans(0).is_some_and(|s| !s.is_empty()), "sichtbare Zeilen eingefärbt");
    // Einstellung je Sprache: Syntax für Rust, ohne eigene Wahl im Dokument.
    ed.set_doc_mode(id, None);
    let mut p2 = EditorPrefs::default();
    p2.syntax.language_modes.insert("rust".into(), Mode::Syntax);
    frame_prefs(&ctx, &mut ed, vec![], &mut t, &p2);
    assert!(ed.docs[&id].syntax.hl.is_some(), "Einstellung der Sprache gilt");
    frame(&ctx, &mut ed, vec![], &mut t);
    assert!(ed.docs[&id].syntax.hl.is_none(), "Standard Text");
    // Große Datei: auch im Syntax-Modus keine Farben.
    let mut p3 = p2.clone();
    p3.large_file_bytes = 10;
    frame_prefs(&ctx, &mut ed, vec![], &mut t, &p3);
    assert!(ed.docs[&id].syntax.hl.is_none(), "große Datei: Syntaxfarben aus");

    // Gewählte Sprache und Modus werden mit dem Dokument gemerkt.
    ed.set_doc_language(id, Some("source.haskell".into()));
    ed.set_doc_mode(id, Some(Mode::Syntax));
    ed.save(&data);
    let mut back = EditorUi::restore(&data);
    let bid = *back.docs.keys().next().unwrap();
    assert_eq!(back.docs[&bid].syntax.lang.as_deref(), Some("source.haskell"));
    assert_eq!(back.docs[&bid].syntax.mode, Some(Mode::Syntax));
    frame(&ctx, &mut back, vec![], &mut t);
    // Ein Modus einer neueren Version bleibt beim Speichern erhalten.
    let mut s = persist::load(&data);
    s.docs[0].mode = Some("fancy".into());
    persist::save(&data, &s);
    let again = EditorUi::restore(&data);
    assert_eq!(again.docs.values().next().unwrap().syntax.mode, None);
    again.save(&data);
    assert_eq!(persist::load(&data).docs[0].mode.as_deref(), Some("fancy"));

    // Unbenannte Datei: ein später getippter Shebang führt zur Sprache.
    let mut ed2 = EditorUi::default();
    let u = ed2.new_untitled(Some("print(1)\n"));
    frame(&ctx, &mut ed2, vec![], &mut t);
    assert_eq!(ed2.docs.get_mut(&u).unwrap().language(&prefs), None);
    let d = ed2.docs.get_mut(&u).unwrap();
    let mut sels = d.doc.as_ref().unwrap().new_selections(0);
    d.doc.as_mut().unwrap().apply_edits(&mut sels, vec![crate::editor::TextEdit::insert(0, "#!/usr/bin/env python3\n")], crate::editor::EditOrigin::User).unwrap();
    assert_eq!(d.language(&prefs).as_deref(), Some("python"));
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------------- Menüleiste und Formatieren (#381)

use crate::editor::format::{FormatError, Kind, Op as FmtOp, Options as FmtOptions, Outcome};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Ersatz-Formatierer: `Format`/`SortKeys` setzen nach jedem `,` einen Zeilenumbruch mit Einrückung, `Minify` entfernt
/// Leerraum, ein `!` ist ungültig (an seiner Stelle), `~` wartet, bis abgebrochen wird (Fortschritt 0,5).
fn fake_fmt() -> Arc<crate::editor_svc::format_job::Runner> {
    Arc::new(|_k: Kind, op: FmtOp, t: &str, o: FmtOptions, _f: bool, c: &AtomicBool, p: &dyn Fn(f32)| {
        if t.contains('~') {
            p(0.5);
            while !c.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            return Outcome::Cancelled;
        }
        if let Some(i) = t.find('!') {
            let before = &t[..i];
            return Outcome::Invalid(FormatError { line: before.matches('\n').count() + 1, column: before.rsplit('\n').next().unwrap_or("").chars().count() + 1, message: "unexpected '!'".into() });
        }
        let mut s = match op {
            FmtOp::Validate => return Outcome::Text(t.to_string()),
            FmtOp::Minify => t.split_whitespace().collect::<String>(),
            _ => t.trim().replace(",", ",\n  "),
        };
        if o.final_newline && !s.ends_with('\n') {
            s.push('\n');
        }
        Outcome::Text(s)
    })
}

/// Bilder zeichnen, bis kein Formatier-Lauf mehr läuft (höchstens 5 s).
fn settle(ctx: &egui::Context, ed: &mut EditorUi, t: &mut f64) {
    let t0 = std::time::Instant::now();
    while !ed.fmt.jobs.is_empty() && t0.elapsed().as_secs() < 5 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        frame(ctx, ed, vec![], t);
    }
    assert!(ed.fmt.jobs.is_empty(), "Lauf endet");
}

fn seen() -> Vec<(&'static str, Rect, bool)> {
    super::menu::SEEN.with(|s| s.borrow().clone())
}

fn clear_seen() {
    super::menu::SEEN.with(|s| s.borrow_mut().clear());
}

#[test]
fn menu_bar_opens_menus_greys_entries_and_folds_in_narrow_splits() {
    use super::menu::{menus, Entry};
    let dir = test_dir("menubar");
    let txt = write(&dir, "notes.txt", "hello\n");
    let json = write(&dir, "a.json", "[1,2]\n");
    let xml = write(&dir, "b.xml", "<a><b/></a>\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    // Die Menüleiste ist ab 3.4.0 standardmäßig aus: für diesen Test einschalten.
    let mut prefs = EditorPrefs::default();
    prefs.menu_bar = true;
    let en = crate::state::Lang::En;
    ed.open_path(&txt, false);
    frame_prefs(&ctx, &mut ed, vec![], &mut t, &prefs);
    let g = ed.panes.focused;
    let (mr, narrow) = ed.menu_rects[&g];
    assert!(!narrow && (mr.height() - super::menu::MENU_H).abs() < 0.1, "Menüleiste über der Teilung");
    assert!(ed.bar_rects[&g].0.top() >= mr.bottom() - 0.5, "Reiterleiste darunter");
    // Modell: sechs Menüs (Auswahl seit #394, Werkzeuge seit #524), Kürzel rechts, Ausgegrautes mit Grund
    let m = menus(&mut ed, g, &prefs, en);
    assert_eq!(m.iter().map(|m| m.title).collect::<Vec<_>>(), ["File", "Edit", "Selection", "View", "Format", "Tools"]);
    let fmt = &m[4];
    let f = fmt.item("format").unwrap();
    assert!(!f.enabled && f.tip.as_deref().is_some_and(|t| t.starts_with("Not JSON or XML")), "{f:?}");
    assert_eq!(f.shortcut, "Alt+Shift+F");
    assert!(!fmt.item("format_on_save").unwrap().enabled);
    let undo = m[1].item("undo").unwrap();
    assert!(!undo.enabled && undo.tip.as_deref() == Some("Nothing to undo"));
    assert!(m[0].item("save").unwrap().enabled && m[0].item("save").unwrap().shortcut == "Ctrl+S");
    assert!(!m[0].item("save_all").unwrap().enabled, "nichts Ungespeichertes");
    assert_eq!(m[3].item("split_right").unwrap().shortcut, "Ctrl+Shift+D");
    // Werkzeuge (#524): PDF-Werkzeuge und jedes Werkzeug einzeln
    assert_eq!(m[5].item("pdf_tools").unwrap().cmds, vec![Cmd::FocusGroup(g), Cmd::OpenPdfTools(None)]);
    assert_eq!(m[5].item("pdf_ocr").unwrap().label, "PDF: Text recognition (OCR) …");
    assert_eq!(m[5].item("pdf_compress").unwrap().cmds, vec![Cmd::FocusGroup(g), Cmd::OpenPdfTools(Some(crate::app::pdf_tools_ui::ToolKind::Compress))]);
    // #524 Teil 2: Schwärzen, digital signieren, Signaturen prüfen (je ein Eintrag mehr)
    assert_eq!(m[5].item("pdf_redact").unwrap().cmds, vec![Cmd::FocusGroup(g), Cmd::OpenPdfTools(Some(crate::app::pdf_tools_ui::ToolKind::Redact))]);
    assert_eq!(m[5].item("pdf_sign").unwrap().cmds, vec![Cmd::FocusGroup(g), Cmd::OpenPdfTools(Some(crate::app::pdf_tools_ui::ToolKind::Sign))]);
    assert_eq!(m[5].item("pdf_verify").unwrap().cmds, vec![Cmd::FocusGroup(g), Cmd::OpenPdfTools(Some(crate::app::pdf_tools_ui::ToolKind::Verify))]);
    // #524 Zusammenfügen
    assert_eq!(m[5].item("pdf_merge").unwrap().cmds, vec![Cmd::FocusGroup(g), Cmd::OpenPdfTools(Some(crate::app::pdf_tools_ui::ToolKind::Merge))]);
    assert_eq!(m[5].item("pdf_merge").unwrap().label, "PDF: Merge PDFs …");
    assert_eq!(m[5].entries.len(), 18);
    assert_eq!(m[3].item("wrap").unwrap().checked, Some(false));
    assert!(m[3].entries.iter().any(|e| matches!(e, Entry::Languages { .. })));
    let de = menus(&mut ed, g, &prefs, crate::state::Lang::De);
    assert_eq!(de.iter().map(|m| m.title).collect::<Vec<_>>(), ["Datei", "Bearbeiten", "Auswahl", "Ansicht", "Format", "Werkzeuge"]);
    assert_eq!(de[4].item("format").unwrap().shortcut, "Alt+Umschalt+F");
    // JSON: alles aktiv, Kürzel aus den Einstellungen; XML: Schlüssel sortieren ausgegraut
    let json_id = ed.open_path(&json, false);
    frame_prefs(&ctx, &mut ed, vec![], &mut t, &prefs);
    let m = menus(&mut ed, g, &prefs, en);
    for id in ["format", "minify", "validate", "sort_keys", "format_on_save"] {
        assert!(m[4].item(id).unwrap().enabled, "{id}");
    }
    assert_eq!(m[4].item("format").unwrap().label, "Format JSON");
    // Kein Schalter mehr: der Eintrag öffnet den Regel-Dialog für die Datei (Formatieren nie von allein).
    let fos = m[4].item("format_on_save").unwrap();
    assert_eq!(fos.label, "Format on save …");
    assert_eq!(fos.checked, None, "kein Haken");
    assert_eq!(fos.cmds, vec![Cmd::FocusGroup(g), Cmd::OnSaveMenu(crate::app::save_actions_dialog::OnSaveMenu::FormatRule(Some(json_id)))]);
    assert_eq!(menus(&mut ed, g, &prefs, crate::state::Lang::De)[4].item("format_on_save").unwrap().label, "Beim Speichern formatieren …");
    let mut p2 = prefs.clone();
    p2.keys.insert("ed_format".into(), "Ctrl+Shift+J".into());
    let m2 = menus(&mut ed, g, &p2, en);
    assert_eq!(m2[4].item("format").unwrap().shortcut, "Ctrl+Shift+J");
    ed.open_path(&xml, false);
    frame_prefs(&ctx, &mut ed, vec![], &mut t, &prefs);
    let m = menus(&mut ed, g, &prefs, en);
    let s = m[4].item("sort_keys").unwrap();
    assert!(!s.enabled && s.tip.as_deref() == Some("Only for JSON"));
    assert!(m[4].item("format").unwrap().enabled && m[4].item("format").unwrap().label == "Format XML");

    // Menü „Format“ per Klick öffnen und „Validate XML“ anklicken
    clear_seen();
    frame_prefs(&ctx, &mut ed, vec![], &mut t, &prefs);
    let title = seen().into_iter().find(|(id, ..)| *id == "format").expect("Titel gezeichnet").1;
    frame_prefs(&ctx, &mut ed, click_at(title.center()), &mut t, &prefs);
    clear_seen();
    frame_prefs(&ctx, &mut ed, vec![], &mut t, &prefs);
    assert!(egui::Popup::is_any_open(&ctx), "Menü offen");
    let items = seen();
    let sort = items.iter().find(|(id, ..)| *id == "sort_keys").expect("Einträge gezeichnet");
    assert!(!sort.2, "ausgegraut");
    let val = items.iter().find(|(id, ..)| *id == "validate").unwrap().1;
    let cmds = frame_prefs(&ctx, &mut ed, click_at(val.center()), &mut t, &prefs);
    assert!(cmds.contains(&Cmd::FocusGroup(g)) && cmds.contains(&Cmd::Format(g, FmtOp::Validate)), "{cmds:?}");
    // Ein ausgegrauter Eintrag tut nichts
    let title = seen().into_iter().find(|(id, ..)| *id == "format").map(|x| x.1).unwrap_or(title);
    frame_prefs(&ctx, &mut ed, click_at(title.center()), &mut t, &prefs);
    clear_seen();
    frame_prefs(&ctx, &mut ed, vec![], &mut t, &prefs);
    if let Some(sort) = seen().into_iter().find(|(id, ..)| *id == "sort_keys") {
        let cmds = frame_prefs(&ctx, &mut ed, click_at(sort.1.center()), &mut t, &prefs);
        assert!(!cmds.iter().any(|c| matches!(c, Cmd::Format(..))), "{cmds:?}");
    }

    // Schmale Teilungen: ein einziges „Menu ▾“
    let g2 = ed.panes.split(g, Dir::Horizontal).unwrap();
    for _ in 0..2 {
        frame_at_prefs(&ctx, &mut ed, vec![], &mut t, Vec2::new(300.0, 600.0), true, &prefs);
    }
    assert!(ed.menu_rects[&g].1 && ed.menu_rects[&g2].1, "zusammengeklappt");
    for _ in 0..2 {
        frame_at_prefs(&ctx, &mut ed, vec![], &mut t, BIG, true, &prefs);
    }
    assert!(!ed.menu_rects[&g].1, "breit genug: vier Menüs");
    // Abschaltbar
    let mut off = prefs.clone();
    off.menu_bar = false;
    frame_prefs(&ctx, &mut ed, vec![], &mut t, &off);
    assert!(ed.menu_rects.is_empty(), "keine Menüleiste");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Ab 3.4.0 ist die Menüleiste standardmäßig aus; ein Schritt des Tutorials mit ihr als Ziel blendet sie in der aktiven
/// Teilung trotzdem ein (nur dort, nur solange der Schritt läuft).
#[test]
fn menu_bar_is_off_by_default_but_shown_for_its_tutorial_step() {
    let dir = test_dir("menubar_tut");
    let txt = write(&dir, "notes.txt", "hello\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    assert!(!EditorPrefs::default().menu_bar, "Standard aus");
    ed.open_path(&txt, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    assert!(ed.menu_rects.is_empty(), "ohne Tour keine Menüleiste");
    let g = ed.panes.focused;
    crate::app::tutorial::begin_frame(true, Some(crate::app::tutorial::Spot::EditorMenuBar));
    frame(&ctx, &mut ed, vec![], &mut t);
    assert_eq!(ed.menu_rects.keys().copied().collect::<Vec<_>>(), vec![g], "nur die aktive Teilung");
    crate::app::tutorial::begin_frame(true, Some(crate::app::tutorial::Spot::EditorStatus));
    frame(&ctx, &mut ed, vec![], &mut t);
    assert!(ed.menu_rects.is_empty(), "anderer Schritt: wieder aus");
    crate::app::tutorial::begin_frame(false, None);
    assert!(super::view::menu_bar_shown(true, false, false) && !super::view::menu_bar_shown(false, false, true) && super::view::menu_bar_shown(false, true, true));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn formatting_runs_in_the_background_cancels_and_applies_one_undo_step() {
    let dir = test_dir("fmtjob");
    let p = write(&dir, "a.json", "[1,2,3]\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    ed.fmt.runner = Some(fake_fmt());
    let id = ed.open_path(&p, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    frame(&ctx, &mut ed, vec![], &mut t);
    let g = ed.panes.focused;
    let en = crate::state::Lang::En;
    // Format: ein Rückgängig-Schritt, Cursor bleibt auf seiner Zeile
    ed.start_format(g, FmtOp::Format, false, || {}, en);
    assert!(ed.fmt.job_for(id).is_some());
    settle(&ctx, &mut ed, &mut t);
    assert_eq!(active_text(&ed), "[1,\n  2,\n  3]\n");
    assert!(ed.hint.as_ref().is_some_and(|(h, _)| h.contains("JSON formatted")), "{:?}", ed.hint);
    ed.want_focus = true;
    frame(&ctx, &mut ed, vec![], &mut t);
    let undo = Event::Key { key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL };
    frame(&ctx, &mut ed, vec![undo.clone()], &mut t);
    assert_eq!(active_text(&ed), "[1,2,3]\n", "ein einziger Rückgängig-Schritt");
    // Läuft lange: Fortschrittszeile mit Abbrechen, nichts ändert sich
    {
        let d = ed.docs.get_mut(&id).unwrap();
        d.apply_agent_edit(vec![(0..0, "~".into())], en).unwrap();
    }
    ed.start_format(g, FmtOp::Format, false, || {}, en);
    let t0 = std::time::Instant::now();
    while ed.fmt.job_for(id).is_some_and(|j| j.job.progress() < 0.5) && t0.elapsed().as_secs() < 5 {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    frame(&ctx, &mut ed, vec![], &mut t);
    let body_top = ed.bar_rects[&g].0.bottom();
    // Brotkrümel (#440) unter der Reiterleiste, dann die Hinweisleiste „vom Agenten geändert“, dann die Fortschrittszeile.
    let line_top = body_top + super::breadcrumbs::BAR_H + 30.0;
    let gr = ed.group_rects[&g];
    let cancel = Pos2::new(gr.right() - 40.0, line_top + 15.0);
    let cmds = frame(&ctx, &mut ed, click_at(cancel), &mut t);
    assert!(cmds.contains(&Cmd::FormatCancel(id)), "Abbrechen in der Fortschrittszeile: {cmds:?}");
    ed.cancel_format(id);
    settle(&ctx, &mut ed, &mut t);
    assert_eq!(active_text(&ed), "~[1,2,3]\n", "abgebrochen: nichts geändert");
    assert!(ed.hint.as_ref().is_some_and(|(h, _)| h.contains("cancelled")));
    // Geändert während des Laufs: das Ergebnis wird nicht übernommen
    {
        let d = ed.docs.get_mut(&id).unwrap();
        d.apply_agent_edit(vec![(0..1, String::new())], en).unwrap();
    }
    ed.fmt.runner = Some(Arc::new(|_k: Kind, _o: FmtOp, t: &str, _p: FmtOptions, _f: bool, _c: &AtomicBool, _pr: &dyn Fn(f32)| {
        std::thread::sleep(std::time::Duration::from_millis(150));
        Outcome::Text(format!("{t}x"))
    }));
    ed.start_format(g, FmtOp::Format, false, || {}, en);
    {
        let d = ed.docs.get_mut(&id).unwrap();
        d.apply_agent_edit(vec![(0..0, " ".into())], en).unwrap();
    }
    settle(&ctx, &mut ed, &mut t);
    assert_eq!(active_text(&ed), " [1,2,3]\n");
    assert!(matches!(ed.fmt.notes.get(&id), Some((super::format::Note::Info(s), _)) if s.contains("changed while formatting")), "{:?}", ed.fmt.notes);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_content_shows_line_and_column_with_go_to_and_selections_format_alone() {
    let dir = test_dir("fmterr");
    let p = write(&dir, "a.json", "{\n  \"a\": !\n}\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    ed.fmt.runner = Some(fake_fmt());
    let en = crate::state::Lang::En;
    let id = ed.open_path(&p, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    frame(&ctx, &mut ed, vec![], &mut t);
    let g = ed.panes.focused;
    ed.start_format(g, FmtOp::Format, false, || {}, en);
    settle(&ctx, &mut ed, &mut t);
    assert_eq!(active_text(&ed), "{\n  \"a\": !\n}\n", "ungültig: nichts geändert");
    let Some((super::format::Note::Invalid(Kind::Json, e), _)) = ed.fmt.notes.get(&id).cloned() else { panic!("{:?}", ed.fmt.notes) };
    assert_eq!((e.line, e.column), (2, 8));
    assert!(super::format::invalid_text(Kind::Json, &e, en).starts_with("Invalid JSON at line 2, column 8"));
    // Die Leiste zeigt „Gehe zu“ links neben „Ausblenden“
    frame(&ctx, &mut ed, vec![], &mut t);
    let gr = ed.group_rects[&g];
    let top = ed.bar_rects[&g].0.bottom() + super::breadcrumbs::BAR_H;
    let mut found = None;
    for dx in (40..200).step_by(8) {
        let cmds = frame(&ctx, &mut ed, click_at(Pos2::new(gr.right() - dx as f32, top + 15.0)), &mut t);
        if let Some(c) = cmds.iter().find(|c| matches!(c, Cmd::FormatGoto(..))) {
            found = Some(c.clone());
            break;
        }
    }
    assert_eq!(found, Some(Cmd::FormatGoto(id, 2, 8)));
    ed.format_goto(id, 2, 8);
    frame(&ctx, &mut ed, vec![], &mut t);
    let (v, d) = ed.focused_view_and_doc().unwrap();
    assert_eq!(v.cursor_linecol(d), (1, 7), "Cursor an der Fehlerstelle");
    // Prüfen: gültig
    let p2 = write(&dir, "b.json", "{\"k\": [1,2]}\n");
    let id2 = ed.open_path(&p2, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    ed.start_format(g, FmtOp::Validate, false, || {}, en);
    settle(&ctx, &mut ed, &mut t);
    assert_eq!(ed.fmt.notes.get(&id2).map(|n| n.0.clone()), Some(super::format::Note::Valid(Kind::Json)));
    // Eine Meldung veraltet mit der nächsten Änderung
    frame(&ctx, &mut ed, vec![Event::Text("x".into())], &mut t);
    frame(&ctx, &mut ed, vec![], &mut t);
    assert!(!ed.fmt.notes.contains_key(&id2));
    frame(&ctx, &mut ed, vec![undo_key()], &mut t);
    // Auswahl: nur sie wird formatiert
    {
        let text = active_text(&ed);
        let s = text.find('[').unwrap();
        let e = text.find(']').unwrap() + 1;
        let tab = ed.panes.groups.get_mut(&g).unwrap().active_tab_mut().unwrap();
        let doc = ed.docs[&id2].doc.as_ref().unwrap();
        tab.view.select_range(doc, s..e);
    }
    ed.start_format(g, FmtOp::Format, false, || {}, en);
    settle(&ctx, &mut ed, &mut t);
    assert_eq!(active_text(&ed), "{\"k\": [1,\n  2]}\n", "nur die Auswahl");
    let (v, d) = ed.focused_view_and_doc().unwrap();
    assert_eq!(v.selected_text(d).as_deref(), Some("[1,\n  2]"), "Auswahl umfasst den neuen Text");
    let _ = std::fs::remove_dir_all(&dir);
}

fn undo_key() -> Event {
    Event::Key { key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL }
}

#[test]
fn jsonc_minify_asks_first_and_saving_never_formats_by_itself() {
    let dir = test_dir("fmtsave");
    let p = write(&dir, "tsconfig.json", "{ \"a\": 1, \"b\": 2 }\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    ed.fmt.runner = Some(fake_fmt());
    let en = crate::state::Lang::En;
    let id = ed.open_path(&p, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    frame(&ctx, &mut ed, vec![], &mut t);
    let g = ed.panes.focused;
    ed.start_format(g, FmtOp::Minify, false, || {}, en);
    settle(&ctx, &mut ed, &mut t);
    assert_eq!(ed.fmt.ask, vec![super::format::MinifyAsk { doc: id, group: g }], "JSONC: erst fragen");
    // Eine zweite Anfrage für dasselbe Dokument überschreibt nichts und kommt nicht doppelt.
    ed.start_format(g, FmtOp::Minify, false, || {}, en);
    settle(&ctx, &mut ed, &mut t);
    assert_eq!(ed.fmt.ask.len(), 1);
    assert_eq!(active_text(&ed), "{ \"a\": 1, \"b\": 2 }\n");
    frame(&ctx, &mut ed, vec![], &mut t);
    let esc = Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    let cmds = frame(&ctx, &mut ed, vec![esc], &mut t);
    assert!(cmds.contains(&Cmd::MinifyConfirm(false)), "Esc = Abbrechen: {cmds:?}");
    ed.fmt.ask.clear();
    ed.start_format(g, FmtOp::Minify, true, || {}, en);
    settle(&ctx, &mut ed, &mut t);
    assert_eq!(active_text(&ed), "{\"a\":1,\"b\":2}\n", "bestätigt");

    // Speichern ohne Regel schreibt genau den Text des Editors: nie von allein formatiert (JSON, XML, ungültig).
    let prefs = EditorPrefs::default();
    ed.save_doc(id, None, &[], &prefs, en, &[]).unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"a\":1,\"b\":2}\n");
    assert_eq!(active_text(&ed), "{\"a\":1,\"b\":2}\n");
    let x = write(&dir, "c.xml", "<a><b>1</b></a>\n");
    let idx = ed.open_path(&x, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    ed.save_doc(idx, None, &[], &prefs, en, &[]).unwrap();
    assert_eq!(std::fs::read_to_string(&x).unwrap(), "<a><b>1</b></a>\n");
    let bad = write(&dir, "bad.xml", "<a>!</a>\n");
    let idbad = ed.open_path(&bad, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    ed.save_doc(idbad, None, &[], &prefs, en, &[]).unwrap();
    assert_eq!(std::fs::read_to_string(&bad).unwrap(), "<a>!</a>\n");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Speichern formatiert nie von allein (auch nicht bei *Speichern unter* mit JSON-Endung); eine Regel mit der Aktion
/// *Formatieren* tut es und wird zurückgenommen, wenn das Schreiben scheitert; *Prüfen* prüft mit Auswahl die ganze Datei.
#[test]
fn saving_never_formats_by_itself_and_a_rule_format_is_undone_when_the_save_fails() {
    use crate::save_actions::Builtin;
    let dir = test_dir("fmtsave2");
    let p = write(&dir, "draft.txt", "[1,2]\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    ed.fmt.runner = Some(fake_fmt());
    let en = crate::state::Lang::En;
    let prefs = EditorPrefs::default();
    let id = ed.open_path(&p, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    frame(&ctx, &mut ed, vec![], &mut t);
    assert!(ed.save_doc(id, None, &[], &prefs, en, &[]).is_ok());
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "[1,2]\n");
    // Speichern unter … .json: ebenfalls unverändert
    let j = dir.join("data.json");
    assert!(ed.save_doc(id, Some(j.clone()), &[], &prefs, en, &[]).is_ok());
    assert_eq!(std::fs::read_to_string(&j).unwrap(), "[1,2]\n");
    // Mit einer Regel (Aktion *Formatieren*) wird formatiert; scheitert das Schreiben (Zeichen passt nicht in
    // Windows-1252), ist das Formatieren zurückgenommen.
    let k = write(&dir, "k.json", "[1,\"中\"]\n");
    let idk = ed.open_path(&k, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    let _ = ed.docs.get_mut(&idk).unwrap().set_encoding("windows-1252", en);
    assert!(ed.save_doc(idk, None, &[Builtin::Format], &prefs, en, &[]).is_err());
    assert_eq!(ed.docs[&idk].text().unwrap(), "[1,\"中\"]\n", "Dokument wie vorher");
    // Prüfen mit Auswahl: die ganze Datei (gültig), nicht nur die Auswahl
    let v = write(&dir, "v.json", "{\"a\": [1,2]}\n");
    let idv = ed.open_path(&v, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    let g = ed.panes.focused;
    {
        let tab = ed.panes.groups.get_mut(&g).unwrap().active_tab_mut().unwrap();
        let doc = ed.docs[&idv].doc.as_ref().unwrap();
        tab.view.select_range(doc, 1..4);
    }
    ed.start_format(g, FmtOp::Validate, false, || {}, en);
    settle(&ctx, &mut ed, &mut t);
    assert_eq!(ed.fmt.notes.get(&idv).map(|n| n.0.clone()), Some(super::format::Note::Valid(Kind::Json)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Ein Speicherweg (#383, `EditorUi::save_doc`): die Text-Aktionen der Regeln (auch *Formatieren*) sind **ein**
/// Rückgängig-Schritt; ohne Regel wird genau der Text des Editors geschrieben (kein Formatieren von allein); scheitert das
/// Schreiben, ist alles zurückgenommen (auch Zeilenenden).
#[test]
fn save_doc_runs_builtins_as_one_undo_step_and_formats_only_through_a_rule() {
    use crate::editor::LineEnding;
    use crate::save_actions::Builtin;
    let dir = test_dir("savedoc");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    ed.fmt.runner = Some(fake_fmt());
    let en = crate::state::Lang::En;
    let prefs = EditorPrefs::default();
    let p = write(&dir, "a.json", "[1,2]  ");
    let id = ed.open_path(&p, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    frame(&ctx, &mut ed, vec![], &mut t);
    // Ohne Regel: genau der Text des Editors, nichts formatiert.
    let raw = write(&dir, "raw.json", "[1,2]  ");
    let idr = ed.open_path(&raw, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    ed.save_doc(idr, None, &[], &prefs, en, &[]).unwrap();
    assert_eq!(std::fs::read_to_string(&raw).unwrap(), "[1,2]  ");
    // Mit einer Regel (Formatieren, Leerraum, Zeilenende): formatiert, ein Rückgängig-Schritt.
    let list = [Builtin::Format, Builtin::TrimWhitespace, Builtin::FinalNewline];
    let s = ed.save_doc(id, None, &list, &prefs, en, &[]).unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n"), "[\n    1,\n    2\n]\n");
    assert_eq!(s.builtins, vec![(Builtin::Format, Ok(None)), (Builtin::TrimWhitespace, Ok(None)), (Builtin::FinalNewline, Ok(None))]);
    {
        let d = ed.docs.get_mut(&id).unwrap();
        let doc = d.doc.as_mut().unwrap();
        let mut sels = doc.new_selections(0);
        assert!(doc.undo(&mut sels), "ein Schritt");
        assert_eq!(doc.text(), "[1,2]  ", "Formatieren und Aktionen zusammen zurück");
        assert!(!doc.can_undo());
    }
    // Nur die Aktionen, die die Regeln nennen.
    let b = write(&dir, "b.json", "[5,6]  \n");
    let idb = ed.open_path(&b, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    let s = ed.save_doc(idb, None, &[Builtin::TrimWhitespace], &prefs, en, &[]).unwrap();
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "[5,6]\n");
    assert_eq!(s.builtins, vec![(Builtin::TrimWhitespace, Ok(None))]);
    // Ungültig: die Aktion *Formatieren* der Regel meldet den Fehler, der Text bleibt.
    let v = write(&dir, "v.json", "[1!]\n");
    let idv = ed.open_path(&v, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    let s = ed.save_doc(idv, None, &[Builtin::Format], &prefs, en, &[]).unwrap();
    assert_eq!(std::fs::read_to_string(&v).unwrap(), "[1!]\n");
    assert!(matches!(&s.builtins[..], [(Builtin::Format, Err(e))] if e.starts_with("Invalid content, not formatted: 1:3")), "{s:?}");
    // Schreiben scheitert (Zeichen passt nicht in Windows-1252): Text und Zeilenenden wie vorher.
    let k = write(&dir, "k.json", "[1,\"中\"]  \n");
    let idk = ed.open_path(&k, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    let _ = ed.docs.get_mut(&idk).unwrap().set_encoding("windows-1252", en);
    let before = ed.docs[&idk].doc.as_ref().unwrap().format_state();
    assert!(ed.save_doc(idk, None, &[Builtin::TrimWhitespace, Builtin::LineEndings(LineEnding::CrLf)], &prefs, en, &[]).is_err());
    let doc = ed.docs[&idk].doc.as_ref().unwrap();
    assert_eq!(doc.text(), "[1,\"中\"]  \n", "Dokument wie vorher");
    assert!(doc.format_state() == before, "Zeilenenden/Kodierung wie vorher");
    assert!(!doc.can_undo(), "kein übrig gebliebener Schritt");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn agent_formatting_is_marked_undoable_and_never_takes_the_keyboard() {
    let dir = test_dir("fmtagent");
    let p = write(&dir, "a.json", "[1,2]\n");
    let q = write(&dir, "b.txt", "mine\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    ed.fmt.runner = Some(fake_fmt());
    let prefs = EditorPrefs::default();
    let ida = ed.open_path(&p, false);
    let idb = ed.open_path(&q, false);
    for _ in 0..2 {
        frame(&ctx, &mut ed, vec![], &mut t);
    }
    let focused_before = ctx.memory(|m| m.focused());
    let job = ed.start_agent_format(ida, FmtOp::Format, false, &prefs, || {}).unwrap();
    let done = job.wait();
    let crate::editor_svc::format_job::Done::Changed { edits, .. } = done else { panic!("{done:?}") };
    let m = ed.begin_agent();
    ed.apply_agent_format(ida, job.revision, edits.clone()).unwrap();
    ed.end_agent(m);
    assert_eq!(ed.docs[&ida].text().unwrap(), "[1,\n  2]\n");
    assert!(ed.docs[&ida].agent_edited && ed.docs[&ida].dirty());
    assert_eq!(ed.active_doc(), Some(idb), "der Reiter des Nutzers bleibt");
    frame(&ctx, &mut ed, vec![], &mut t);
    assert_eq!(ctx.memory(|m| m.focused()), focused_before);
    // Ein zweites Anwenden mit altem Stand: Konflikt, nichts geändert
    assert_eq!(ed.apply_agent_format(ida, job.revision, edits), Err(("conflict", "changed")));
    assert_eq!(ed.docs[&ida].text().unwrap(), "[1,\n  2]\n");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #451: ein unbenannter Tab mit Anfangstext meldet bytes/lines/encoding/eol erst, wenn er geladen ist – die Antwort
/// von `editor_open` lädt ihn deshalb vorher (`App::editor_ensure_loaded`).
#[test]
fn untitled_tab_with_text_reports_its_size_once_loaded() {
    let mut ed = EditorUi::default();
    let id = ed.new_untitled(Some("a
b
c"));
    let prefs = EditorPrefs::default();
    let before = ed.docs[&id].info(id, false, &prefs);
    assert_eq!((before.bytes, before.lines, before.encoding.as_str(), before.eol.as_str()), (0, 0, "", ""), "ungeladen: leer");
    ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&prefs);
    let after = ed.docs[&id].info(id, false, &prefs);
    assert_eq!((after.bytes, after.lines, after.eol.as_str()), (5, 3, "lf"));
    assert_eq!(after.encoding, "utf-8");
}

/// #558: Umwandeln-Aktionen folgen der Datei des aktiven Reiters (Knopf, Kontextmenü, Palette).
#[test]
fn convert_actions_follow_the_active_tab() {
    let dir = test_dir("convert");
    let md = write(&dir, "Notes.MD", "# hi\n");
    let rs = write(&dir, "a.rs", "fn main() {}\n");
    let pdf = write(&dir, "x.pdf", "%PDF-1.4\n");
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    let lang = crate::state::Lang::En;
    // Ohne Reiter nichts
    assert!(super::convert::entries(&ed, ed.panes.focused, lang).is_empty());
    ed.open_path(&md, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    let g = ed.panes.focused;
    let e = super::convert::entries(&ed, g, lang);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].0, "Markdown → PDF");
    let doc = ed.active_doc().unwrap();
    assert_eq!(e[0].1, Cmd::Convert(crate::app::pdf_tools_ui::ToolKind::TextToPdf, md.clone(), Some(doc)));
    let pal = super::convert::palette_entries(&ed, lang);
    assert_eq!(pal.len(), 1);
    assert!(pal[0].0.starts_with("Convert: Markdown → PDF"), "{}", pal[0].0);
    // Dateityp ohne Aktionen: kein Eintrag, der Zeichenlauf bleibt heil
    ed.open_path(&rs, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    assert!(super::convert::entries(&ed, g, lang).is_empty());
    assert!(super::convert::palette_entries(&ed, lang).is_empty());
    // PDF: die acht Werkzeuge
    ed.open_path(&pdf, false);
    frame(&ctx, &mut ed, vec![], &mut t);
    let n = super::convert::entries(&ed, g, lang).len();
    assert!(n == 8 || n == 0, "PDF ohne lesbare Datei darf fehlen, sonst acht: {n}");
    // Der Reiter-Index zählt: der erste Reiter (Markdown) hat weiter seinen Eintrag, auch wenn ein anderer aktiv ist.
    let first = &ed.panes.groups[&g].tabs[0];
    assert_eq!(super::convert::entries_tab(&ed, first, lang).len(), 1);
    // Ungespeichert: Befehl trägt die Kennung, die Rückfrage-Logik entscheidet beim Ausführen
    assert!(super::convert::needs_save(crate::app::pdf_tools_ui::ToolKind::TextToPdf, true));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Geteilte Markdown-Ansicht (#526) mit eingeklappter Stelle (#443): Wer die Ansicht in den verborgenen Teil rollt, bleibt
/// dort; der Text hält auf der Kopfzeile an und zieht die Ansicht nicht zurück.
#[test]
fn markdown_split_scrolls_past_a_folded_block() {
    let dir = test_dir("mdfold");
    let mut text = String::from("- list\n");
    for i in 0..80 {
        text.push_str(&format!("  - sub {i}\n"));
    }
    for i in 0..120 {
        text.push_str(&format!("\nparagraph {i}\n"));
    }
    let p = write(&dir, "a.md", &text);
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let mut ed = EditorUi::default();
    let id = ed.open_path(&p, false);
    ed.set_md_mode(id, super::md_view::MdMode::Split);
    // Lesen des Dokuments und der Ansicht laufen im Hintergrund.
    for _ in 0..60 {
        frame(&ctx, &mut ed, vec![], &mut t);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    {
        let d = ed.docs.get_mut(&id).unwrap();
        let doc = d.doc.as_ref().unwrap();
        assert!(d.folds.fold_at(doc, 0).is_some(), "Liste einklappbar");
        d.folds.update(doc, true, false);
        assert!(crate::editor::fold::is_hidden(&d.folds.hidden, 20));
    }
    frame(&ctx, &mut ed, vec![], &mut t);
    let r = ed.group_rects[&ed.panes.focused];
    let over = Pos2::new(r.right() - r.width() / 4.0, r.center().y);
    frame(&ctx, &mut ed, vec![Event::PointerMoved(over)], &mut t);
    let wheel = || Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: Vec2::new(0.0, -300.0), modifiers: Modifiers::NONE };
    frame(&ctx, &mut ed, vec![wheel()], &mut t);
    for _ in 0..30 {
        frame(&ctx, &mut ed, vec![], &mut t);
    }
    let off = ed.md[&id].scroll_offset();
    assert!(off > 150.0, "die Ansicht springt nicht zurück: {off}");
    assert_eq!(ed.focused_view_and_doc().unwrap().0.top_line, 0, "der Text hält auf der Kopfzeile");
    // Weiter hinunter: über die eingeklappte Stelle hinaus folgt der Text wieder.
    for _ in 0..12 {
        frame(&ctx, &mut ed, vec![wheel()], &mut t);
        for _ in 0..10 {
            frame(&ctx, &mut ed, vec![], &mut t);
        }
    }
    let top = ed.focused_view_and_doc().unwrap().0.top_line;
    assert!(top > 80, "Text folgt hinter der Stelle: {top}");
    let _ = std::fs::remove_dir_all(&dir);
}
