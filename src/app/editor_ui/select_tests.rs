//! Tests der Maus-Auswahl im Editor (#448): Ziehen markiert, Doppelklick ein Wort, Dreifachklick eine Zeile,
//! Umschalt+Klick erweitert – auch wenn der Mauszeiger schon vor dem Drücken im Textfeld war und mit mehreren Bildern
//! zwischen den Ereignissen.

use super::doc::DocEntry;
use super::text::{self, TextCx, View};
use super::EditorPrefs;
use crate::editor::Document;
use eframe::egui::{self, Event, FontId, Id, Modifiers, PointerButton, Pos2, Rect, Vec2};

const FONT: f32 = 14.0;

struct S {
    ctx: egui::Context,
    t: f64,
    d: DocEntry,
    view: View,
    rect: Rect,
    prefs: EditorPrefs,
    mods: Modifiers,
}

impl S {
    fn new(text: &str) -> S {
        let mut d = DocEntry::untitled(1, None);
        d.doc = Some(Document::from_text(text));
        let mut s = S { ctx: egui::Context::default(), t: 0.0, d, view: View::default(), rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 400.0)), prefs: EditorPrefs::default(), mods: Modifiers::NONE };
        s.frame(vec![]);
        s.frame(vec![]);
        s
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.t += 0.05;
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(4000.0, 1000.0))), time: Some(self.t), events, modifiers: self.mods, ..Default::default() };
        let th = crate::theme::all()[0].clone();
        let (d, view, prefs, rect) = (&mut self.d, &mut self.view, &self.prefs, self.rect);
        let _ = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                let cx = TextCx { id: Id::new("sel_text"), font: FontId::monospace(FONT), theme: &th, prefs, wrap: false, minimap: false, request_focus: false, find: None, lang: crate::state::Lang::En, marks: None, popup_line: None, diags: None, bulb: None, smart_menu: None, ghost: None, link: None, occurrences: None, swatches: None, extras: Default::default() };
                text::show(ui, rect, d, view, &cx);
            });
        });
    }

    fn metrics(&self) -> (f32, f32) {
        let f = FontId::monospace(FONT);
        self.ctx.fonts_mut(|x| (x.glyph_width(&f, 'M').max(1.0), x.row_height(&f)))
    }

    /// Mitte des Zeichens `col` in Zeile `line` (Zeilennummern links davon).
    fn at(&self, line: usize, col: usize) -> Pos2 {
        let (cw, rh) = self.metrics();
        let digits = self.d.doc.as_ref().unwrap().len_lines().to_string().len().max(3) as f32;
        let gutter_w = (digits + 1.5) * cw + 8.0;
        Pos2::new(gutter_w + 6.0 + col as f32 * cw, 2.0 + (line as f32 + 0.5) * rh)
    }

    fn mv(&mut self, p: Pos2) {
        self.frame(vec![Event::PointerMoved(p)]);
    }

    fn down(&mut self, p: Pos2) {
        let m = self.mods;
        self.frame(vec![Event::PointerMoved(p), Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: m }]);
    }

    fn up(&mut self, p: Pos2) {
        let m = self.mods;
        self.frame(vec![Event::PointerMoved(p), Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: false, modifiers: m }]);
    }

    fn click(&mut self, p: Pos2) {
        self.down(p);
        self.up(p);
    }

    fn sel(&self) -> (usize, usize) {
        let s = self.view.sels.as_ref().expect("Auswahl").primary();
        (s.anchor, s.head)
    }

    fn selected_text(&self) -> String {
        let (a, h) = self.sel();
        let t = self.d.doc.as_ref().unwrap().text();
        t.chars().skip(a.min(h)).take(a.max(h) - a.min(h)).collect()
    }
}

const TEXT: &str = "alpha beta gamma\nsecond line here\nthird\n";

#[test]
fn dragging_with_the_left_button_selects() {
    let mut s = S::new(TEXT);
    let a = s.at(0, 2);
    let b = s.at(1, 6);
    s.mv(a);
    s.down(a);
    // Ziehen über mehrere Bilder, auch mit Bildern ohne neue Ereignisse.
    for k in 1..=5 {
        let p = a + (b - a) * (k as f32 / 5.0);
        s.mv(p);
    }
    s.frame(vec![]);
    s.up(b);
    assert_eq!(s.selected_text(), "pha beta gamma\nsecond");
}

#[test]
fn dragging_works_when_the_press_and_the_move_come_in_one_frame() {
    let mut s = S::new(TEXT);
    let a = s.at(0, 0);
    let b = s.at(0, 5);
    s.frame(vec![Event::PointerMoved(a), Event::PointerButton { pos: a, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }, Event::PointerMoved(b)]);
    s.frame(vec![]);
    s.up(b);
    assert_eq!(s.selected_text(), "alpha");
}

#[test]
fn double_click_selects_a_word_and_triple_click_a_line() {
    let mut s = S::new(TEXT);
    let p = s.at(0, 8);
    s.click(p);
    s.click(p);
    assert_eq!(s.selected_text(), "beta");
    s.click(p);
    assert_eq!(s.selected_text(), "alpha beta gamma\n");
}

#[test]
fn shift_click_extends_the_selection() {
    let mut s = S::new(TEXT);
    let a = s.at(0, 2);
    s.click(a);
    s.mods = Modifiers::SHIFT;
    let b = s.at(1, 3);
    s.click(b);
    s.mods = Modifiers::NONE;
    assert_eq!(s.selected_text(), "pha beta gamma\nsec");
}

#[test]
fn dragging_after_a_double_click_extends_by_words() {
    let mut s = S::new(TEXT);
    let p = s.at(0, 8);
    s.click(p);
    s.down(p);
    let q = s.at(0, 13);
    s.mv(q);
    s.up(q);
    assert_eq!(s.selected_text(), "beta gamma");
}
