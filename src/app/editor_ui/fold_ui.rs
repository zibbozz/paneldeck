//! Faltung im Textfeld (#443, 3.13.0): Pfeile im Rand, Platzhalter hinter eingeklappten Kopfzeilen, „Berührung klappt
//! auf“ (jede Änderung, die verborgenen Text trifft, klappt den Bereich vorher auf) und die Befehle (am Cursor, alle,
//! rekursiv, Kommentare, Importe).
//!
//! Die Bereiche und eingeklappten Stellen stehen je Dokument in [`crate::editor::fold::FoldState`] (`DocEntry::folds`);
//! das Textfeld überspringt die verborgenen Zeilen über [`super::text::Geo::hidden`].

use super::doc::Op;
use super::text::{Geo, Row};
use crate::editor::fold::{self, FoldKind, FoldRange};
use crate::editor::text as et;
use crate::editor::{Document, Selection, Selections};
use crate::editor_svc::settings::FoldArrows;
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, Vec2};
use std::collections::BTreeSet;

/// Befehle der Faltung (Palette, Menü, Kürzel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FoldCmd {
    /// Strg+Minus: innerste offene Stelle am Cursor.
    Fold,
    /// Strg+Plus: eingeklappte Stelle am Cursor öffnen.
    Unfold,
    /// Strg+Umschalt+Minus / Plus.
    FoldAll,
    UnfoldAll,
    /// Stelle am Cursor samt allen inneren.
    FoldRecursive,
    FoldComments,
    FoldImports,
}

impl FoldCmd {
    pub(crate) const ALL: [FoldCmd; 7] = [FoldCmd::Fold, FoldCmd::Unfold, FoldCmd::FoldAll, FoldCmd::UnfoldAll, FoldCmd::FoldRecursive, FoldCmd::FoldComments, FoldCmd::FoldImports];

    pub(crate) fn label(self, lang: Lang) -> &'static str {
        match self {
            FoldCmd::Fold => lang.t("Einklappen", "Fold"),
            FoldCmd::Unfold => lang.t("Aufklappen", "Unfold"),
            FoldCmd::FoldAll => lang.t("Alle einklappen", "Fold all"),
            FoldCmd::UnfoldAll => lang.t("Alle aufklappen", "Unfold all"),
            FoldCmd::FoldRecursive => lang.t("Rekursiv einklappen", "Fold recursively"),
            FoldCmd::FoldComments => lang.t("Kommentare einklappen", "Fold comments"),
            FoldCmd::FoldImports => lang.t("Importe einklappen", "Fold imports"),
        }
    }

    /// Kennung des Kürzels (`keys::DEFAULTS`).
    pub(crate) fn key_id(self) -> &'static str {
        match self {
            FoldCmd::Fold => "ed_fold",
            FoldCmd::Unfold => "ed_unfold",
            FoldCmd::FoldAll => "ed_fold_all",
            FoldCmd::UnfoldAll => "ed_unfold_all",
            FoldCmd::FoldRecursive => "ed_fold_recursive",
            FoldCmd::FoldComments => "ed_fold_comments",
            FoldCmd::FoldImports => "ed_fold_imports",
        }
    }

    pub(crate) fn from_key_id(id: &str) -> Option<FoldCmd> {
        let base = id.strip_suffix("_alt").unwrap_or(id);
        FoldCmd::ALL.into_iter().find(|c| c.key_id() == base)
    }
}

/// Befehl auf das Dokument anwenden; `line` = Zeile des Hauptcursors. Liefert, ob sich etwas geändert hat.
pub(crate) fn run(folds: &mut fold::FoldState, doc: &Document, line: usize, cmd: FoldCmd) -> bool {
    match cmd {
        FoldCmd::Fold => folds.fold_at(doc, line).is_some(),
        FoldCmd::Unfold => folds.unfold_at(doc, line),
        FoldCmd::FoldAll => folds.fold_all(doc, None),
        FoldCmd::UnfoldAll => {
            // Gemerkte Falten, die noch auf den Sprachserver warten, kommen danach nicht mehr.
            let waiting = folds.forget_saved();
            folds.unfold_all(doc) || waiting
        }
        FoldCmd::FoldRecursive => folds.fold_recursive(doc, line),
        FoldCmd::FoldComments => folds.fold_all(doc, Some(FoldKind::Comment)),
        FoldCmd::FoldImports => folds.fold_all(doc, Some(FoldKind::Imports)),
    }
}

/// Verborgene Zeile, in der der Cursor der Auswahl `s` steht. Endet eine Auswahl am Anfang der ersten Zeile hinter einer
/// Kopfzeile (ganze Kopfzeile markiert), gehört ihr Ende noch zur Kopfzeile und steht nicht im verborgenen Text.
pub(super) fn hidden_head(doc: &Document, s: &Selection, hidden: &[(usize, usize)]) -> Option<usize> {
    let head = s.head.min(doc.len_chars());
    let line = doc.char_to_line(head);
    let (first, _) = fold::span_of(hidden, line)?;
    let whole_header = !s.is_empty() && s.head == s.end() && line == first && doc.line_to_char(line) == head;
    (!whole_header).then_some(line)
}

/// Cursor, die nach dem Einklappen in verborgenem Text stünden, an das Ende ihrer Kopfzeile setzen.
pub(crate) fn lift_cursors(doc: &Document, sels: &mut Selections, hidden: &[(usize, usize)]) {
    if hidden.is_empty() {
        return;
    }
    sels.transform(|s| match hidden_head(doc, &s, hidden).and_then(|l| fold::span_of(hidden, l)) {
        Some((a, _)) => Selection::cursor(et::line_end(doc.rope(), a.saturating_sub(1))),
        None => s,
    });
}

/// Zeilen, die eine Eingabe berührt (`None` = keine Änderung am Text). Rücktaste/Entf zählen das Zeichen davor bzw.
/// danach mit (Entf am Ende der Kopfzeile zieht die verborgene Zeile heran), Zeilenbefehle ganze Zeilen samt Nachbarzeile
/// beim Verschieben; wird eine ganze Zeile gelöscht, zählt die danach mit (ihre Falte hätte sonst keine Kopfzeile mehr).
pub(super) fn op_lines(doc: &Document, sels: &Selections, op: &Op) -> Option<(usize, usize)> {
    let len = doc.len_chars();
    let (mut lo, mut hi) = (usize::MAX, 0usize);
    let line = |p: usize| doc.char_to_line(p.min(len));
    for s in sels.iter() {
        let (a, b) = (s.start(), s.end());
        let (l0, l1) = match op {
            Op::Type(_) | Op::Paste(_) | Op::PasteFromClipboard | Op::Newline => (line(a), line(b)),
            Op::Backspace(_) if s.is_empty() => (line(a.saturating_sub(1)), line(a)),
            Op::Delete(_) if s.is_empty() => (line(a), line((b + 1).min(len))),
            Op::Backspace(_) | Op::Delete(_) | Op::Indent | Op::Outdent | Op::ToggleComment(_) => (line(a), line(b)),
            Op::Cut if !s.is_empty() => (line(a), line(b)),
            Op::Cut | Op::DeleteLine => (line(a), line(b) + 1),
            Op::MoveLines(down) => {
                let (x, y) = (line(a), line(b));
                if *down { (x, y + 1) } else { (x.saturating_sub(1), y) }
            }
            // Rückgängig/Wiederholen ändern Text, den die Falten über das Protokoll mitnehmen; Auswahlbefehle ändern nichts.
            _ => return None,
        };
        lo = lo.min(l0);
        hi = hi.max(l1);
    }
    (lo != usize::MAX).then_some((lo, hi))
}

/// Vor einem Befehl aus Menü, Kontextmenü oder Palette: trifft er verborgenen Text, die Stelle aufklappen (wie
/// [`touch_unfold`] bei der Tastatur). `sels` muss zum Stand des Dokuments passen.
pub(super) fn unfold_for(folds: &mut fold::FoldState, doc: &Document, sels: &Selections, op: &Op) -> bool {
    folds.follow(doc);
    if folds.hidden.is_empty() {
        return false;
    }
    op_lines(doc, sels, op).is_some_and(|(lo, hi)| folds.unfold_lines(doc, lo, hi))
}

/// Vor den Eingaben eines Bildes: Änderungen, die verborgenen Text treffen, klappen die Stelle vorher auf; Cursor in
/// verborgenem Text (Suchtreffer, Gehe zu, Agent) ebenso. Liefert, ob etwas aufgeklappt wurde.
pub(super) fn touch_unfold(ui: &egui::Ui, doc: &Document, sels: Option<&Selections>, folds: &mut fold::FoldState, focused: bool, page: usize) -> bool {
    if folds.hidden.is_empty() {
        return false;
    }
    let Some(sels) = sels else { return false };
    let mut sels = sels.clone();
    doc.sync(&mut sels);
    let mut changed = false;
    // Cursor in verborgenem Text
    let heads: Vec<usize> = sels.iter().filter_map(|s| hidden_head(doc, s, &folds.hidden)).collect();
    for l in heads {
        changed |= folds.unfold_lines(doc, l, l);
    }
    if !focused {
        return changed;
    }
    let events = ui.input(|i| i.events.clone());
    for e in events {
        let op = match e {
            egui::Event::Text(t) => Some(Op::Type(t)),
            egui::Event::Ime(egui::ImeEvent::Commit(t)) => Some(Op::Type(t)),
            egui::Event::Paste(t) => Some(Op::Paste(t)),
            egui::Event::Cut => Some(Op::Cut),
            egui::Event::Key { key, pressed: true, modifiers, .. } => match super::text::key_op(key, modifiers, page) {
                Some(super::text::KeyAct::Op(op)) => Some(op),
                _ => None,
            },
            _ => None,
        };
        if let Some(op) = op
            && let Some((lo, hi)) = op_lines(doc, &sels, &op)
        {
            changed |= folds.unfold_lines(doc, lo, hi);
        }
    }
    changed
}

/// Breite der Pfeil-Spalte (0 = keine).
pub(super) fn arrow_width(mode: FoldArrows, has_ranges: bool, cw: f32) -> f32 {
    if mode == FoldArrows::Never || !has_ranges { 0.0 } else { (cw * 1.4).max(10.0) }
}

/// Was im Rand und hinter den Kopfzeilen zu sehen ist (je Bild einmal ermittelt).
pub(super) struct Frame {
    pub collapsed: std::sync::Arc<BTreeSet<usize>>,
    pub ranges: std::sync::Arc<Vec<FoldRange>>,
}

impl Frame {
    pub fn new(folds: &fold::FoldState) -> Frame {
        Frame { collapsed: folds.collapsed(), ranges: folds.ranges.clone() }
    }

    fn range_at(&self, line: usize) -> Option<&FoldRange> {
        fold::range_at(&self.ranges, line)
    }
}

/// Text des Platzhalters: `collapsedText` des Servers oder „⋯ 12 Zeilen“.
pub(super) fn placeholder_text(r: &FoldRange, lang: Lang) -> String {
    match &r.text {
        Some(t) => t.clone(),
        None => format!("⋯ {} {}", r.hidden(), if r.hidden() == 1 { lang.t("Zeile", "line") } else { lang.t("Zeilen", "lines") }),
    }
}

/// Flächen der Platzhalter: (Kopfzeile, Fläche, Text) hinter dem Ende der letzten Bildschirmzeile jeder eingeklappten
/// Kopfzeile.
pub(super) fn placeholders(ui: &egui::Ui, doc: &Document, g: &Geo, rows: &[Row], f: &Frame, scroll: f32, font: &FontId, lang: Lang) -> Vec<(usize, Rect, String)> {
    let mut out = Vec::new();
    if f.collapsed.is_empty() {
        return out;
    }
    let small = FontId::new(font.size * 0.85, font.family.clone());
    for r in rows {
        if r.end != doc.line_len(r.line) || !f.collapsed.contains(&r.line) {
            continue;
        }
        let Some(range) = f.range_at(r.line) else { continue };
        let text = placeholder_text(range, lang);
        let w = ui.fonts_mut(|fo| fo.layout_no_wrap(text.clone(), small.clone(), Color32::WHITE).size().x) + 10.0;
        // Hinter einem Inlay-Hinweis am Zeilenende (#441).
        let v = super::text::vcol(doc, r.line, r.end, g.tab) + g.inlays.as_ref().map_or(0, |m| m.tail(r.line, r.end));
        let x = g.x_of(r, v, scroll) + g.cw * 0.6;
        out.push((r.line, Rect::from_min_size(Pos2::new(x, r.y + 1.0), Vec2::new(w, g.row_h - 2.0)), text));
    }
    out
}

pub(super) fn paint_placeholders(p: &egui::Painter, list: &[(usize, Rect, String)], font: &FontId, hover: Option<Pos2>) {
    let u = style::ui();
    let small = FontId::new(font.size * 0.85, font.family.clone());
    for (_, r, t) in list {
        let hot = hover.is_some_and(|h| r.contains(h));
        p.rect_filled(*r, 3.0, if hot { u.hover_bg } else { u.hover_bg.gamma_multiply(0.6) });
        p.rect_stroke(*r, 3.0, Stroke::new(1.0_f32, u.border.gamma_multiply(0.8)), egui::StrokeKind::Inside);
        p.text(r.center(), Align2::CENTER_CENTER, t, small.clone(), u.text_dim);
    }
}

/// Kopfzeile unter einem Klick in die Pfeil-Spalte (rechts davon beginnt der Streifen der Änderungsmarken).
pub(super) fn arrow_hit(g: &Geo, rows: &[Row], f: &Frame, p: Pos2) -> Option<usize> {
    if g.arrows.width() <= 0.0 || p.x < g.arrows.left() - 1.0 || p.x > g.arrows.right() {
        return None;
    }
    let r = rows.iter().rev().find(|r| p.y >= r.y && p.y < r.y + g.row_h)?;
    let line = r.line;
    f.range_at(line).map(|_| line)
}

/// Pfeile: eingeklappte immer, offene je nach Einstellung (immer bzw. mit der Maus über dem Rand).
pub(super) fn paint_arrows(p: &egui::Painter, g: &Geo, rows: &[Row], f: &Frame, mode: FoldArrows, gutter_hover: bool) {
    if g.arrows.width() <= 0.0 {
        return;
    }
    let u = style::ui();
    let s = (g.arrows.width() * 0.32).clamp(3.0, 6.0);
    for r in rows.iter().filter(|r| r.first) {
        if f.range_at(r.line).is_none() {
            continue;
        }
        let closed = f.collapsed.contains(&r.line);
        if !closed && !(mode == FoldArrows::Always || gutter_hover) {
            continue;
        }
        let c = Pos2::new(g.arrows.center().x, r.y + g.row_h / 2.0);
        let col = if closed { u.text } else { u.text_dim };
        let pts = if closed { vec![Pos2::new(c.x - s * 0.5, c.y - s), Pos2::new(c.x + s * 0.7, c.y), Pos2::new(c.x - s * 0.5, c.y + s)] } else { vec![Pos2::new(c.x - s, c.y - s * 0.5), Pos2::new(c.x + s, c.y - s * 0.5), Pos2::new(c.x, c.y + s * 0.7)] };
        p.add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
    }
}

/// Haftende Zeilen (#440): Kopfzeilen der Blöcke (keine Kommentare/Importe), in denen die erste Zeile unter dem
/// Stapel liegt – von außen nach innen, höchstens `max`. Der Stapel deckt Zeilen zu; deshalb wird die Zeile unter ihm
/// geprüft, bis die Höhe stimmt.
pub(super) fn sticky_lines(ranges: &[FoldRange], rows: &[Row], max: usize) -> Vec<usize> {
    let max = max.clamp(1, 10);
    let headers = |probe: usize| -> Vec<usize> { ranges.iter().filter(|r| matches!(r.kind, FoldKind::Block | FoldKind::Region) && r.start < probe && r.end >= probe).map(|r| r.start).take(max).collect() };
    if rows.is_empty() {
        return Vec::new();
    }
    let mut n = 0;
    let mut prev: Vec<usize> = Vec::new();
    for _ in 0..=max {
        let list = headers(rows[n.min(rows.len() - 1)].line);
        if list.len() <= n {
            // Kürzer als der Stapel davor: den längeren behalten (mehr Zusammenhang, kein Flackern).
            return if list.len() < n { prev } else { list };
        }
        n = list.len();
        prev = list;
    }
    prev
}

impl super::EditorUi {
    /// Befehl der Faltung auf den aktiven Reiter der Teilung `g` (Kürzel, Menü, Palette). Liefert einen Hinweis, wenn
    /// nichts zu tun war.
    pub(crate) fn fold_cmd(&mut self, g: u64, cmd: FoldCmd, prefs: &super::EditorPrefs, lang: Lang) -> Option<String> {
        if !prefs.folding {
            return Some(lang.t("Faltung ist aus (Einstellungen → Editor → Allgemein).", "Folding is off (Settings → Editor → General).").to_string());
        }
        let idx = self.panes.groups.get(&g).map(|grp| grp.active)?;
        let doc_id = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).map(|t| t.doc)?;
        // Gespeicherte Falten warten auch hier auf die Bereiche des Sprachservers.
        let expect_server = self.fold_server_expected(doc_id, prefs);
        let (Some(view), Some(d)) = self.view_doc_mut(g, idx) else { return None };
        if d.is_large(prefs) {
            return Some(lang.t("Große Datei: Faltung ist hier aus.", "Large file: folding is off here.").to_string());
        }
        let doc = d.doc.as_ref()?;
        view.sync(doc);
        let head = view.sels.as_ref().map(|s| s.primary().head).unwrap_or(0);
        let line = doc.char_to_line(head.min(doc.len_chars()));
        d.folds.update_now(doc, expect_server);
        let changed = run(&mut d.folds, doc, line, cmd);
        view.reveal = true;
        self.lift_all_views(doc_id);
        (!changed).then(|| match cmd {
            FoldCmd::FoldComments => lang.t("Keine Kommentare zum Einklappen", "No comments to fold"),
            FoldCmd::FoldImports => lang.t("Keine Importe zum Einklappen", "No imports to fold"),
            FoldCmd::Unfold | FoldCmd::UnfoldAll => lang.t("Nichts eingeklappt", "Nothing folded"),
            _ => lang.t("Hier gibt es nichts zum Einklappen", "Nothing to fold here"),
        }.to_string())
    }

    /// Nach dem Einklappen: die Cursor aller Ansichten des Dokuments aus dem verborgenen Text heben (die Faltung gilt für
    /// alle; ein Cursor darin würde die Stelle im nächsten Bild wieder aufklappen).
    pub(super) fn lift_all_views(&mut self, doc_id: u64) {
        let Some((doc, hidden)) = self.docs.get(&doc_id).and_then(|d| Some((d.doc.as_ref()?, d.folds.hidden.as_slice()))) else { return };
        if hidden.is_empty() {
            return;
        }
        for t in self.panes.groups.values_mut().flat_map(|grp| grp.tabs.iter_mut()).filter(|t| t.doc == doc_id && t.diff.is_none() && t.image.is_none()) {
            if let Some(s) = t.view.sels.as_mut() {
                doc.sync(s);
                lift_cursors(doc, s, hidden);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touching_hidden_text_is_detected_for_delete_backspace_and_line_moves() {
        let doc = Document::from_text("fn x() {\n    a\n}\nb\n");
        let at = |p: usize| doc.new_selections(p);
        // Entf am Ende der Kopfzeile trifft Zeile 1
        assert_eq!(op_lines(&doc, &at(8), &Op::Delete(false)), Some((0, 1)));
        // Rücktaste am Anfang der schließenden Zeile trifft Zeile 1
        assert_eq!(op_lines(&doc, &at(15), &Op::Backspace(false)), Some((1, 2)));
        // Tippen in der Kopfzeile trifft nur sie
        assert_eq!(op_lines(&doc, &at(3), &Op::Type("x".into())), Some((0, 0)));
        // Zeile nach unten verschieben: auch die Zeile darunter
        assert_eq!(op_lines(&doc, &at(0), &Op::MoveLines(true)), Some((0, 1)));
        assert_eq!(op_lines(&doc, &at(0), &Op::SelectAll), None);
    }

    #[test]
    fn fold_commands_and_keys() {
        assert_eq!(FoldCmd::from_key_id("ed_unfold_alt"), Some(FoldCmd::Unfold));
        assert_eq!(FoldCmd::from_key_id("ed_fold_all"), Some(FoldCmd::FoldAll));
        assert_eq!(FoldCmd::from_key_id("ed_x"), None);
        let doc = Document::from_text("fn x() {\n    a\n    b\n}\n");
        let mut f = fold::FoldState::default();
        f.update(&doc, true, false);
        assert!(run(&mut f, &doc, 1, FoldCmd::Fold));
        let mut s = doc.new_selections(12);
        lift_cursors(&doc, &mut s, &f.hidden);
        assert_eq!(s.primary().head, 8, "Cursor ans Ende der Kopfzeile");
        assert!(run(&mut f, &doc, 0, FoldCmd::UnfoldAll));
    }

    #[test]
    fn sticky_lines_show_the_enclosing_headers_outside_in() {
        let ranges = vec![FoldRange::new(0, 8, FoldKind::Block), FoldRange::new(1, 1, FoldKind::Comment), FoldRange::new(2, 6, FoldKind::Block), FoldRange::new(3, 5, FoldKind::Block)];
        let rows = |top: usize| -> Vec<Row> { (top..top + 10).map(|l| Row { line: l, start: 0, end: 0, vstart: 0, y: 0.0, first: true }).collect() };
        assert!(sticky_lines(&ranges, &rows(0), 5).is_empty(), "oben: nichts");
        // Oberste Zeile 1 (Kommentar): Stapel [0] deckt Zeile 1, darunter Zeile 2 → nur 0 (2 beginnt dort)
        assert_eq!(sticky_lines(&ranges, &rows(1), 5), vec![0]);
        // Oberste Zeile 3: [0, 2] decken 3 und 4; unter dem Stapel Zeile 5 → [0, 2, 3]
        assert_eq!(sticky_lines(&ranges, &rows(3), 5), vec![0, 2, 3]);
        assert_eq!(sticky_lines(&ranges, &rows(3), 1), vec![0], "Höchstzahl");
        assert!(sticky_lines(&ranges, &rows(9), 5).is_empty(), "nach dem Block");
    }
}
