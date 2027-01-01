//! Tests der Faltung (#443), der haftenden Zeilen (#440) und der Ordnerliste der Brotkrümel ohne Fenster: Klicks,
//! Tastatur und Befehle gegen den gezeichneten Editor.

use super::doc::{DocEntry, Op};
use super::fold_ui::FoldCmd;
use super::smart_marks::{InlayEntry, Inlays};
use super::smart_view::LensEntry;
use super::text::{self, Extras, TextCx, TextOut, View};
use super::view::{self, Cmd};
use super::*;
use crate::editor::{Document, Selection};
use crate::lsp::view_features::LensKind;
use crate::state::Lang;
use eframe::egui::{self, Event, FontId, Id, Key, Modifiers, PointerButton, Pos2, Rect, Shape, Vec2};
use std::sync::Arc;
use std::time::{Duration, Instant};

const FONT: f32 = 14.0;
const SIZE: Vec2 = Vec2::new(800.0, 400.0);

/// Ein Textfeld ohne Editor drumherum.
struct S {
    ctx: egui::Context,
    t: f64,
    d: DocEntry,
    view: View,
    prefs: EditorPrefs,
    lens: Option<Arc<super::smart_view::LensMap>>,
    inlays: Option<Arc<Inlays>>,
    shapes: Vec<egui::epaint::ClippedShape>,
}

impl S {
    fn new(text: &str) -> S {
        let mut d = DocEntry::untitled(1, None);
        d.doc = Some(Document::from_text(text));
        let mut s = S { ctx: egui::Context::default(), t: 0.0, d, view: View::default(), prefs: EditorPrefs::default(), lens: None, inlays: None, shapes: Vec::new() };
        s.frame_focus(vec![], true);
        s.frame(vec![]);
        s
    }

    fn frame(&mut self, events: Vec<Event>) -> TextOut {
        self.frame_focus(events, false)
    }

    fn frame_focus(&mut self, events: Vec<Event>, request_focus: bool) -> TextOut {
        self.t += 0.5;
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 1000.0))), time: Some(self.t), events, focused: true, ..Default::default() };
        let th = crate::theme::all()[0].clone();
        let (d, view, prefs) = (&mut self.d, &mut self.view, &self.prefs);
        let (lens, inlays) = (&self.lens, &self.inlays);
        let mut out = TextOut::default();
        let full = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                let extras = Extras { lens: lens.clone(), inlays: inlays.clone(), ..Default::default() };
                let cx = TextCx { id: Id::new("fold_text"), font: FontId::monospace(FONT), theme: &th, prefs, wrap: false, minimap: false, request_focus, find: None, lang: Lang::En, marks: None, popup_line: None, diags: None, bulb: None, smart_menu: None, ghost: None, link: None, occurrences: None, swatches: None, extras };
                out = text::show(ui, Rect::from_min_size(Pos2::ZERO, SIZE), d, view, &cx);
            });
        });
        self.shapes = full.shapes;
        out
    }

    fn metrics(&self) -> (f32, f32) {
        let f = FontId::monospace(FONT);
        self.ctx.fonts_mut(|x| (x.glyph_width(&f, 'M').max(1.0), x.row_height(&f)))
    }

    /// Rechter Rand der Zeilennummern (samt Pfeil-Spalte).
    fn gutter(&self) -> f32 {
        let cw = self.metrics().0;
        let digits = self.doc().len_lines().to_string().len().max(3) as f32;
        (digits + 1.5) * cw + 8.0 + super::fold_ui::arrow_width(self.prefs.fold_arrows, self.prefs.folding, cw)
    }

    /// Mitte der Bildschirmzeile `row` vor Spalte `col`.
    fn at(&self, row: usize, col: usize) -> Pos2 {
        let (cw, rh) = self.metrics();
        Pos2::new(self.gutter() + 6.0 + col as f32 * cw, 2.0 + (row as f32 + 0.5) * rh)
    }

    fn click(&mut self, p: Pos2, b: PointerButton) -> TextOut {
        self.frame(vec![Event::PointerMoved(p)]);
        let e = |pressed| Event::PointerButton { pos: p, button: b, pressed, modifiers: Modifiers::NONE };
        let out = self.frame(vec![e(true)]);
        self.frame(vec![e(false)]);
        out
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
    }

    fn doc(&self) -> &Document {
        self.d.doc.as_ref().unwrap()
    }

    fn set_sel(&mut self, anchor: usize, head: usize) {
        self.view.sels.as_mut().unwrap().set_primary(Selection::new(anchor, head));
    }

    fn fold(&mut self, line: usize) {
        let d = &mut self.d;
        assert!(d.folds.toggle(d.doc.as_ref().unwrap(), line));
    }

    fn hidden(&self) -> Vec<(usize, usize)> {
        self.d.folds.hidden.to_vec()
    }
}

fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(Rect, Rect, String)> {
    fn walk(s: &Shape, clip: Rect, out: &mut Vec<(Rect, Rect, String)>) {
        match s {
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, clip, out)),
            Shape::Text(t) => out.push((t.visual_bounding_rect(), clip, t.galley.text().to_string())),
            _ => {}
        }
    }
    let mut out = Vec::new();
    shapes.iter().for_each(|c| walk(&c.shape, c.clip_rect, &mut out));
    out
}

const CODE: &str = "fn x() {\n    a\n    b\n}\nlast\n";

/// 60 Zeilen: `mod m {`, darin ab Zeile 1 eine Funktion, deren Rumpf bis Zeile 57 reicht.
fn nested() -> String {
    let body: String = (2..58).map(|i| format!("        line{i}\n")).collect();
    format!("mod m {{\n    fn f() {{\n{body}    }}\n}}\n")
}

#[test]
fn a_selected_header_line_stays_folded_until_hidden_text_is_touched() {
    let mut s = S::new(CODE);
    s.fold(0);
    // Ganze Kopfzeile markiert: das Ende der Auswahl liegt am Anfang der ersten verborgenen Zeile.
    s.set_sel(0, 9);
    s.frame(vec![]);
    assert_eq!(s.hidden(), vec![(1, 2)], "nur markiert");
    assert_eq!(s.view.sels.as_ref().unwrap().primary().head, 9);
    // Löschen träfe die Kopfzeile samt Umbruch: erst aufklappen.
    s.key(Key::Delete, Modifiers::NONE);
    s.frame(vec![]);
    assert_eq!(s.doc().text(), "    a\n    b\n}\nlast\n");
    assert!(s.hidden().is_empty());
}

#[test]
fn arrow_keys_on_a_selected_header_and_esc_never_enter_hidden_text() {
    let mut s = S::new(CODE);
    s.fold(0);
    s.set_sel(0, 9);
    s.key(Key::ArrowRight, Modifiers::NONE);
    s.frame(vec![]);
    assert_eq!(s.hidden(), vec![(1, 2)]);
    assert_eq!(s.doc().char_to_line(s.view.sels.as_ref().unwrap().primary().head), 3);
}

#[test]
fn an_enter_above_moves_the_fold_within_the_same_frame() {
    let mut s = S::new(&format!("top\n{CODE}"));
    s.fold(1);
    s.set_sel(0, 0);
    s.key(Key::Enter, Modifiers::NONE);
    assert_eq!(s.hidden(), vec![(3, 4)]);
    // Gezeichnet wird schon richtig: die Kopfzeile ist zu sehen, der verborgene Text nicht.
    let shown = texts(&s.shapes).into_iter().map(|t| t.2).collect::<Vec<_>>().join("\n");
    assert!(shown.contains("last") && !shown.contains("    b"), "{shown}");
}

#[test]
fn ime_input_into_hidden_text_unfolds_it() {
    let mut s = S::new(CODE);
    s.fold(0);
    // Auswahl bis in den verborgenen Text, deren Kopf davor steht.
    s.set_sel(12, 2);
    s.frame(vec![Event::Ime(egui::ImeEvent::Enabled), Event::Ime(egui::ImeEvent::Commit("ä".into()))]);
    assert!(s.hidden().is_empty());
}

/// Mehrere Tasten in einem langsamen Bild: jede Änderung zählt gegen die Auswahl, die die Tasten davor hinterlassen.
#[test]
fn several_keys_in_one_frame_unfold_what_the_last_one_changes() {
    let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let mut s = S::new(CODE);
    s.fold(0);
    s.set_sel(0, 0);
    s.frame(vec![key(Key::End, Modifiers::NONE), key(Key::Delete, Modifiers::NONE)]);
    assert!(s.hidden().is_empty());
    assert_eq!(s.doc().text(), "fn x() {    a\n    b\n}\nlast\n");
    // Auswahl bis in die Zeile hinter der Falte, dann tippen.
    let mut s = S::new(&format!("{CODE}{CODE}"));
    s.fold(0);
    s.fold(5);
    s.set_sel(3, 3);
    s.frame(vec![key(Key::ArrowDown, Modifiers::SHIFT), Event::Text("y".into()), key(Key::End, Modifiers::NONE), Event::Text("z".into())]);
    assert_eq!(s.doc().text(), format!("fn yz\nlast\n{CODE}"));
    assert_eq!(s.hidden(), vec![(3, 4)], "die andere Falte bleibt zu");
}

#[test]
fn sticky_lines_never_cover_the_cursor_line() {
    let mut s = S::new(&nested());
    s.prefs.sticky_lines = true;
    let pos = s.doc().line_to_char(40);
    s.set_sel(pos, pos);
    s.view.reveal = true;
    s.frame(vec![]);
    s.frame(vec![]);
    // Hinauf bis unter den Stapel und weiter.
    for _ in 0..25 {
        s.key(Key::ArrowUp, Modifiers::NONE);
        let line = s.doc().char_to_line(s.view.sels.as_ref().unwrap().primary().head);
        let (_, rh) = s.metrics();
        let name = format!("line{line}");
        let y = texts(&s.shapes).into_iter().filter(|t| t.2.trim() == name).map(|t| t.0.center().y).next().unwrap_or_else(|| panic!("{name} ist nicht zu sehen"));
        assert!(y > 2.0 + 2.0 * rh, "{name} liegt unter den haftenden Zeilen (y = {y})");
    }
}

#[test]
fn a_press_on_the_sticky_lines_does_not_reach_what_is_below() {
    let mut s = S::new(&nested());
    s.prefs.sticky_lines = true;
    s.prefs.multi.middle = true;
    s.view.top_line = 30;
    s.frame(vec![]);
    let before = s.view.sels.as_ref().unwrap().primary().head;
    // Mittlere Taste auf dem Stapel: kein Cursor im verdeckten Text.
    s.click(s.at(0, 3), PointerButton::Middle);
    assert_eq!(s.view.sels.as_ref().unwrap().primary().head, before);
    // Linke Taste: Sprung zur Kopfzeile.
    s.click(s.at(1, 3), PointerButton::Primary);
    assert_eq!(s.doc().char_to_line(s.view.sels.as_ref().unwrap().primary().head), 1);
    // Die Maus über dem Stapel meldet kein Zeichen darunter (Hover, Strg+Klick).
    s.view.top_line = 30;
    let out = s.frame(vec![Event::PointerMoved(s.at(0, 3))]);
    assert!(out.pointer_char.is_none() && out.pointer_under.is_none());
    let out = s.frame(vec![Event::PointerMoved(s.at(6, 9))]);
    assert!(out.pointer_char.is_some());
}

#[test]
fn sticky_lines_show_their_inlay_hints() {
    let mut s = S::new(&nested());
    s.prefs.sticky_lines = true;
    let mut m = Inlays::default();
    m.lines.insert(0, vec![InlayEntry { col: 5, text: ": Hint".into(), width: 6, tooltip: None, target: None }]);
    s.inlays = Some(Arc::new(m));
    s.view.top_line = 30;
    s.frame(vec![]);
    assert!(texts(&s.shapes).iter().any(|t| t.2 == ": Hint"));
}

#[test]
fn without_word_wrap_the_end_of_a_line_with_inlay_hints_can_be_reached() {
    let mut s = S::new(&format!("{}\nshort\n", "x".repeat(200)));
    let hint = |col: usize, text: &str| InlayEntry { col, text: text.into(), width: text.len(), tooltip: None, target: None };
    let mut m = Inlays::default();
    m.lines.insert(0, vec![hint(3, &"h".repeat(30)), hint(200, ": End")]);
    s.inlays = Some(Arc::new(m));
    s.view.scroll_x = 1e6;
    s.frame(vec![]);
    let all = texts(&s.shapes);
    let (r, clip, _) = all.iter().find(|t| t.2 == ": End").expect("Hinweis am Zeilenende");
    assert!(clip.x_range().contains(r.left()) && clip.x_range().contains(r.right()), "{r:?} nicht in {clip:?}");
    // Ohne Hinweise reicht der Bildlauf nur bis zum Ende des Texts.
    let with = s.view.scroll_x;
    s.inlays = None;
    s.frame(vec![]);
    let cw = s.metrics().0;
    assert!((with - s.view.scroll_x - 35.0 * cw).abs() < 1.0, "{with} {}", s.view.scroll_x);
}

#[test]
fn page_up_and_down_count_the_code_lens_rows() {
    let text: String = (0..100).map(|i| format!("l{i}\n")).collect();
    let mut s = S::new(&text);
    let line = |s: &S| s.doc().char_to_line(s.view.sels.as_ref().unwrap().primary().head);
    s.key(Key::PageDown, Modifiers::NONE);
    let page = line(&s);
    assert!(page > 5);
    s.key(Key::PageUp, Modifiers::NONE);
    assert_eq!(line(&s), 0);
    // Über jeder Zeile steht eine Lens: eine Seite sind halb so viele Zeilen.
    s.lens = Some(Arc::new((0..100).map(|l| (l, vec![LensEntry { title: "1 usage".into(), kind: LensKind::References, at: 0 }])).collect()));
    s.key(Key::PageDown, Modifiers::NONE);
    assert_eq!(line(&s), page / 2);
    s.key(Key::PageUp, Modifiers::NONE);
    assert_eq!(line(&s), 0);
    // Einzelne Schritte bleiben einzelne Schritte.
    s.key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(line(&s), 1);
}

#[test]
fn a_click_next_to_a_lens_belongs_to_the_symbol_below() {
    let mut s = S::new("one\ntwo\nthree\n");
    s.prefs.folding = false;
    s.lens = Some(Arc::new([(1, vec![LensEntry { title: "1 usage".into(), kind: LensKind::References, at: 4 }])].into_iter().collect()));
    s.frame(vec![]);
    // Bildschirmzeile 1 ist die Lens-Zeile über „two“, weit rechts vom Eintrag.
    s.click(s.at(1, 60), PointerButton::Primary);
    assert_eq!(s.doc().char_to_line(s.view.sels.as_ref().unwrap().primary().head), 1);
    s.click(s.at(0, 60), PointerButton::Primary);
    assert_eq!(s.doc().char_to_line(s.view.sels.as_ref().unwrap().primary().head), 0);
}

#[test]
fn the_fold_arrow_ends_where_the_change_marks_begin() {
    let mut s = S::new(CODE);
    let y = s.at(0, 0).y;
    let out = s.click(Pos2::new(s.gutter() + 0.8, y), PointerButton::Primary);
    assert!(s.hidden().is_empty() && !out.folded, "rechts der Pfeile");
    let out = s.click(Pos2::new(s.gutter() - 1.0, y), PointerButton::Primary);
    assert!(out.folded);
    assert_eq!(s.hidden(), vec![(1, 2)]);
}

// ---------------------------------------------------------------------------------------- ganzer Editor

struct E {
    dir: PathBuf,
    ed: EditorUi,
    ctx: egui::Context,
    t: f64,
    prefs: EditorPrefs,
    shapes: Vec<egui::epaint::ClippedShape>,
}

impl Drop for E {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl E {
    fn new(name: &str, files: &[(&str, &str)]) -> E {
        let base = std::env::var("PANELDECK_TEST_ROOT").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        let dir = base.join(format!("pd-edfold-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (f, body) in files {
            std::fs::write(dir.join(f), body).unwrap();
        }
        let mut ed = EditorUi::default();
        ed.open_path(&dir.join(files[0].0), false);
        ed.want_focus = true;
        let mut e = E { dir, ed, ctx: egui::Context::default(), t: 0.0, prefs: EditorPrefs::default(), shapes: Vec::new() };
        e.frame(vec![]);
        e.frame(vec![]);
        e
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<Cmd> {
        self.t += 0.05;
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))), time: Some(self.t), events, focused: true, ..Default::default() };
        let mut cmds = Vec::new();
        let th = crate::theme::all()[0].clone();
        let full = self.ctx.run(input, |ctx| view::draw(ctx, &mut self.ed, &th, &self.prefs, Lang::En, &mut cmds));
        self.shapes = full.shapes;
        cmds
    }

    fn doc_id(&self) -> u64 {
        self.ed.panes.groups[&self.ed.panes.focused].active_tab().unwrap().doc
    }

    fn hidden(&self) -> Vec<(usize, usize)> {
        self.ed.docs[&self.doc_id()].folds.hidden.to_vec()
    }

    fn cmd(&mut self, c: FoldCmd) -> Option<String> {
        self.ed.fold_cmd(self.ed.panes.focused, c, &self.prefs, Lang::En)
    }

    fn sel(&mut self, g: u64, anchor: usize, head: usize) {
        self.ed.panes.groups.get_mut(&g).unwrap().active_tab_mut().unwrap().view.sels.as_mut().unwrap().set_primary(Selection::new(anchor, head));
    }

    /// Bilder zeichnen, bis die Ordnerliste gelesen ist.
    fn read_popup(&mut self) {
        let t = Instant::now();
        while self.ed.crumb_popup.as_ref().is_some_and(|p| p.is_loading()) {
            assert!(t.elapsed() < Duration::from_secs(20), "Ordnerliste wurde nie fertig");
            std::thread::sleep(Duration::from_millis(5));
            self.frame(vec![]);
        }
    }
}

fn key(key: Key) -> Vec<Event> {
    vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]
}

#[test]
fn the_folder_list_of_the_breadcrumbs_opens_shows_the_file_and_navigates() {
    let names: Vec<String> = (0..80).map(|i| format!("f{i:02}.txt")).collect();
    let mut files: Vec<(&str, &str)> = vec![("f70.txt", "x\n")];
    files.extend(names.iter().filter(|n| *n != "f70.txt").map(|n| (n.as_str(), "x\n")));
    let mut e = E::new("crumbs", &files);
    let g = e.ed.panes.focused;
    assert_eq!(e.ed.crumbs_focus(g, Lang::En), None);
    e.frame(vec![]);
    assert!(e.ed.crumb_popup.is_some(), "ohne offene Sprungliste zu sehen");
    e.read_popup();
    for _ in 0..6 {
        e.frame(vec![]);
    }
    // Die Liste nutzt ihre Höhe, auch wenn vorher nur „wird gelesen“ dastand.
    let rows = texts(&e.shapes).into_iter().filter(|(r, clip, t)| t.starts_with('f') && t.ends_with(".txt") && r.left() < 400.0 && clip.contains(r.center())).count();
    assert!(rows > 10, "nur {rows} Einträge zu sehen");
    // Die vorgewählte Datei ist in den Blick gerollt.
    let list: Vec<_> = texts(&e.shapes).into_iter().filter(|(_, _, t)| t == "f70.txt").collect();
    assert!(list.iter().any(|(r, clip, _)| r.top() > 80.0 && clip.contains(r.center())), "{list:?}");
    // Pfeil und Eingabe öffnen die nächste Datei.
    e.frame(key(Key::ArrowDown));
    let cmds = e.frame(key(Key::Enter));
    let p = e.dir.join("f71.txt");
    assert!(cmds.iter().any(|c| matches!(c, Cmd::OpenPath(x, false) if *x == p)));
    assert!(e.ed.crumb_popup.is_none());
}

#[test]
fn a_fold_command_keeps_the_fold_when_another_split_has_its_cursor_inside() {
    let mut e = E::new("splits", &[("a.rs", CODE)]);
    let a = e.ed.panes.focused;
    let b = e.ed.panes.split(a, crate::layout::Dir::Horizontal).unwrap();
    e.frame(vec![]);
    e.frame(vec![]);
    e.sel(a, 0, 0);
    e.sel(b, 12, 12);
    e.ed.panes.focused = a;
    assert_eq!(e.cmd(FoldCmd::Fold), None);
    for g in [a, b, a] {
        e.ed.panes.focused = g;
        e.ed.want_focus = true;
        e.frame(vec![]);
        e.frame(vec![]);
        assert_eq!(e.hidden(), vec![(1, 2)]);
    }
    let other = e.ed.panes.groups[&b].active_tab().unwrap().view.sels.as_ref().unwrap().primary().head;
    assert_eq!(other, 8, "Cursor der anderen Teilung am Ende der Kopfzeile");
    // Beide Teilungen zeigen das Dokument: gemeldet werden die Zeilen beider.
    assert!(e.ed.smart.view.visible.contains_key(&e.doc_id()));
}

#[test]
fn visible_lines_of_several_splits_are_joined() {
    assert_eq!(view::merge_visible(None, (3, 9), false), (3, 9));
    assert_eq!(view::merge_visible(Some((100, 140)), (3, 40), false), (3, 140));
    // Zu weit auseinander: die fokussierte Teilung zählt.
    assert_eq!(view::merge_visible(Some((90_000, 90_040)), (3, 40), false), (90_000, 90_040));
    assert_eq!(view::merge_visible(Some((90_000, 90_040)), (3, 40), true), (3, 40));
}

#[test]
fn fold_commands_say_why_nothing_happens_in_a_large_file() {
    let mut e = E::new("large", &[("a.rs", CODE)]);
    e.prefs.large_file_bytes = 5;
    assert!(e.cmd(FoldCmd::FoldAll).unwrap().contains("Large file"));
    assert!(e.hidden().is_empty());
    e.prefs.large_file_bytes = EditorPrefs::default().large_file_bytes;
    assert_eq!(e.cmd(FoldCmd::FoldAll), None);
    assert_eq!(e.hidden(), vec![(1, 2)]);
}

#[test]
fn switching_folding_off_and_on_brings_the_folds_back() {
    for sticky in [true, false] {
        let mut e = E::new(if sticky { "toggle1" } else { "toggle2" }, &[("a.rs", CODE)]);
        e.prefs.sticky_lines = sticky;
        e.ed.loaded = true;
        e.cmd(FoldCmd::Fold);
        e.frame(vec![]);
        e.prefs.folding = false;
        e.frame(vec![]);
        assert!(e.hidden().is_empty());
        // Speichern bei ausgeschalteter Faltung überschreibt den gemerkten Stand nicht.
        e.ed.save(&e.dir);
        e.prefs.folding = true;
        e.frame(vec![]);
        e.frame(vec![]);
        assert_eq!(e.hidden(), vec![(1, 2)], "haftende Zeilen: {sticky}");
    }
}

#[test]
fn a_menu_command_unfolds_what_it_changes() {
    let mut e = E::new("menu", &[("a.rs", CODE)]);
    let g = e.ed.panes.focused;
    e.cmd(FoldCmd::Fold);
    e.sel(g, 2, 2);
    // Zeile löschen: die Kopfzeile verschwände, ihr Rumpf bliebe ohne Kopf verborgen.
    e.ed.menu_edit_op(&e.ctx, g, Op::DeleteLine);
    assert!(e.hidden().is_empty());
    assert!(e.ed.docs[&e.doc_id()].text().unwrap().starts_with("    a\n"));
}

#[test]
fn replacing_and_reverting_unfold_what_they_change() {
    let mut e = E::new("replace", &[("a.rs", &format!("{CODE}fn y() {{\n    c\n    d\n}}\n"))]);
    let g = e.ed.panes.focused;
    let id = e.doc_id();
    e.cmd(FoldCmd::FoldAll);
    assert_eq!(e.hidden(), vec![(1, 2), (6, 7)]);
    // Änderung an einer Stelle (so setzt eine Änderungsmarke zurück)
    let d = e.ed.docs.get_mut(&id).unwrap();
    let at = d.doc.as_ref().unwrap().line_to_char(7) + 4;
    assert!(d.apply_user_edit(crate::editor::TextEdit::new(at..at + 1, "D")));
    assert_eq!(e.hidden(), vec![(1, 2)]);
    e.cmd(FoldCmd::FoldAll);
    // *Alle ersetzen* über die Leiste
    let mut f = super::find::FindBar::default();
    (f.query, f.replacement, f.replace_mode, f.visible) = ("b".into(), "B".into(), true, true);
    let click = |e: &mut E, f: &mut super::find::FindBar, events: Vec<Event>| {
        e.t += 0.05;
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))), time: Some(e.t), events, focused: true, ..Default::default() };
        let ed = &mut e.ed;
        e.ctx
            .run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let view = &mut ed.panes.groups.get_mut(&g).unwrap().active_tab_mut().unwrap().view;
                    super::find::show_bar(ui, Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 80.0)), f, view, ed.docs.get_mut(&id).unwrap(), Lang::En);
                });
            })
            .shapes
    };
    let shapes = click(&mut e, &mut f, vec![]);
    let p = texts(&shapes).into_iter().find(|t| t.2 == "Replace all").expect("Knopf").0.center();
    let b = |pressed| Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    click(&mut e, &mut f, vec![Event::PointerMoved(p)]);
    click(&mut e, &mut f, vec![b(true)]);
    click(&mut e, &mut f, vec![b(false)]);
    assert!(e.ed.docs[&id].text().unwrap().contains("    B\n"));
    assert_eq!(e.hidden(), vec![(6, 7)], "nur die Falte mit dem Treffer geht auf");
}

#[test]
fn typing_while_the_folder_list_is_open_does_not_reach_the_file() {
    let mut e = E::new("crumbkeys", &[("a.rs", CODE), ("b.rs", "x\n")]);
    let g = e.ed.panes.focused;
    let text = |e: &E| e.ed.docs[&e.doc_id()].text().unwrap();
    e.frame(vec![Event::Text("q".into())]);
    assert_eq!(text(&e), format!("q{CODE}"), "die Tastatur steht im Text");
    e.ed.crumbs_focus(g, Lang::En);
    for _ in 0..2 {
        let mut ev = vec![Event::Text("w".into()), Event::Paste("v".into()), Event::Cut];
        ev.extend(key(Key::Backspace));
        ev.extend(key(Key::Delete));
        e.frame(ev);
        e.read_popup();
    }
    assert!(e.ed.crumb_popup.is_some());
    assert_eq!(text(&e), format!("q{CODE}"));
    // Danach wieder in die Datei.
    e.frame(key(Key::Escape));
    e.frame(vec![]);
    e.frame(vec![Event::Text("r".into())]);
    assert_eq!(text(&e), format!("qr{CODE}"));
}

#[test]
fn a_double_click_on_a_folder_opens_it_once_and_keeps_the_list() {
    let mut e = E::new("crumbdouble", &[("a.rs", CODE)]);
    for i in 0..15 {
        std::fs::create_dir(e.dir.join(format!("s{i:02}"))).unwrap();
    }
    std::fs::create_dir(e.dir.join("s10").join("inner")).unwrap();
    e.ed.crumbs_focus(e.ed.panes.focused, Lang::En);
    e.frame(vec![]);
    e.read_popup();
    for _ in 0..6 {
        e.frame(vec![]);
    }
    let p = texts(&e.shapes).into_iter().find(|t| t.2.ends_with(" s10")).expect("Ordner in der Liste").0.center();
    let b = |pressed| vec![Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }];
    e.frame(vec![Event::PointerMoved(p)]);
    for pressed in [true, false, true, false] {
        e.frame(b(pressed));
    }
    e.read_popup();
    e.frame(vec![]);
    assert_eq!(e.ed.crumb_popup.as_ref().expect("bleibt offen").dir, e.dir.join("s10"));
    // Später zählt ein Klick daneben wieder.
    for _ in 0..8 {
        e.frame(vec![]);
    }
    let far = Pos2::new(1100.0, 700.0);
    e.frame(vec![Event::PointerMoved(far)]);
    e.frame(vec![Event::PointerButton { pos: far, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]);
    assert!(e.ed.crumb_popup.is_none());
}

#[test]
fn an_unnamed_file_has_a_breadcrumb_in_the_language_of_the_user() {
    let d = DocEntry::untitled(1, None);
    let mut ed = EditorUi::default();
    ed.docs.insert(7, d);
    assert_eq!(ed.crumb_names(7, Lang::De), vec!["Unbenannt-1"]);
    assert_eq!(ed.crumb_names(7, Lang::En), vec!["Untitled-1"]);
}
