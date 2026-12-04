//! Smart-Modus, Auswahl erweitern und verkleinern (#435, 3.5.1): Schritt für Schritt von innen nach außen (Wort →
//! Ausdruck → Anweisung → Block → Funktion …), wie Strg+W / Strg+Umschalt+W in JetBrains. Die Stufen liefert der Sprachserver
//! (`textDocument/selectionRange`); Verkleinern geht den Stapel der erweiterten Stufen zurück bis zur ursprünglichen Auswahl.
//!
//! Mehrere Cursor: nur der Hauptcursor macht mit, die übrigen bleiben, wie sie sind (überlappt die erweiterte Auswahl
//! einen anderen Cursor, verschmelzen beide wie überall im Editor). Die Kette wird einmal gefragt und dann für die
//! weiteren Schritte wiederverwendet, solange Text und Auswahl unverändert zu ihr passen – jede andere Änderung (Tippen,
//! Cursor bewegt) verwirft sie, der nächste Schritt fragt neu.

use super::EditorUi;
use super::smart::State;
use crate::editor::selection::Selection;
use crate::editor::text as et;
use crate::lsp::client::{Feature, Reply};
use crate::lsp::features::FeatureKind;
use crate::lsp::proto::{Encoding, Pos};
use crate::state::Lang;
use std::ops::Range;

/// Gefragte, noch nicht beantwortete Kette.
struct Asked {
    ticket: u64,
    doc: u64,
    group: u64,
    /// Stand des Dokuments und Hauptauswahl (Anker, Kopf) beim Fragen: stimmt beides bei der Antwort nicht mehr, wird sie
    /// verworfen.
    rev: u64,
    before: (usize, usize),
}

/// Die Stufen zu einer Stelle und wie weit sie angewendet sind.
struct Chain {
    doc: u64,
    rev: u64,
    /// Auswahl, von der aus die Kette gefragt wurde.
    start: Range<usize>,
    /// Stufen von innen nach außen (jede umschließt die vorige und die Ausgangsauswahl, keine ist gleich).
    ranges: Vec<Range<usize>>,
    /// Zuletzt angewendete Stufe (`None` = alle zurückgenommen).
    idx: Option<usize>,
    /// Auswahl (Anker, Kopf) vor jeder angewendeten Stufe; `before.len()` = Zahl der angewendeten Stufen.
    before: Vec<(usize, usize)>,
}

impl Chain {
    /// Der Bereich, den die Auswahl haben muss, damit die Kette noch gilt.
    fn expected(&self) -> Range<usize> {
        self.idx.map(|i| self.ranges[i].clone()).unwrap_or_else(|| self.start.clone())
    }
}

#[derive(Default)]
pub(crate) struct SelectState {
    chain: Option<Chain>,
    asked: Option<Asked>,
}

#[cfg(test)]
impl SelectState {
    /// Gibt es eine Kette bzw. eine offene Anfrage? (Tests)
    pub(super) fn has_chain(&self) -> bool {
        self.chain.is_some()
    }

    pub(super) fn is_waiting(&self) -> bool {
        self.asked.is_some()
    }
}

// ------------------------------------------------------------------------------------------------ reine Teile

/// Stufen aus der Antwort: nur die, die die Ausgangsauswahl ganz umschließen und größer sind als sie (von innen nach
/// außen, jede umschließt die vorige).
pub(crate) fn usable_steps(spans: &[Range<usize>], start: &Range<usize>) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in spans {
        if r.start > start.start || r.end < start.end || r == start {
            continue;
        }
        if out.last().is_some_and(|p| r == p || r.start > p.start || r.end < p.end) {
            continue;
        }
        out.push(r.clone());
    }
    out
}

/// Zeichenindex einer LSP-Position (hinter dem Ende einer Zeile = ihr Ende, hinter dem Ende der Datei = deren Ende).
pub(crate) fn char_at(doc: &crate::editor::document::Document, enc: Encoding, p: Pos) -> usize {
    let line = (p.line as usize).min(doc.len_lines().saturating_sub(1));
    let col = enc.char_of(doc.line_string(line).trim_end_matches(['\n', '\r']), p.character);
    et::linecol_to_pos(doc.rope(), et::LineCol::new(line, col)).min(doc.len_chars())
}

// ------------------------------------------------------------------------------------------------ Zustand

impl EditorUi {
    /// Stand des Dokuments und Hauptauswahl (Anker, Kopf) der aktiven Ansicht der Gruppe `g`.
    fn select_current(&mut self, g: u64) -> Option<(u64, u64, (usize, usize))> {
        let idx = self.panes.groups.get(&g)?.active;
        let doc = self.panes.groups.get(&g)?.tabs.get(idx).filter(|t| t.diff.is_none())?.doc;
        let (Some(view), Some(e)) = self.view_doc_mut(g, idx) else { return None };
        let d = e.doc.as_ref()?;
        let mut sels = view.sels.clone()?;
        d.sync(&mut sels);
        let p = sels.primary();
        Some((doc, d.revision(), (p.anchor, p.head)))
    }

    /// Hauptauswahl der aktiven Ansicht von `g` auf (Anker, Kopf) setzen und in den Blick rollen.
    fn select_apply(&mut self, g: u64, sel: (usize, usize)) -> bool {
        let Some(idx) = self.panes.groups.get(&g).map(|grp| grp.active) else { return false };
        let (Some(view), Some(e)) = self.view_doc_mut(g, idx) else { return false };
        let Some(d) = e.doc.as_ref() else { return false };
        let Some(mut sels) = view.sels.clone() else { return false };
        d.sync(&mut sels);
        let len = d.len_chars();
        sels.set_primary(Selection::new(sel.0.min(len), sel.1.min(len)));
        view.sels = Some(sels);
        view.reveal = true;
        self.want_focus = true;
        true
    }

    fn select_not_smart(lang: Lang) -> String {
        lang.t("Auswahl erweitern gibt es im Smart-Modus (Statusleiste).", "Extend selection works in smart mode (status bar).").to_string()
    }

    /// Kann der Server der Gruppe die Auswahlstufen? `Err` = Grund (für Menü und Hinweis).
    pub(crate) fn select_why_not(&self, g: u64, lang: Lang) -> Option<String> {
        let Some(doc) = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).filter(|t| t.diff.is_none()).map(|t| t.doc) else {
            return Some(Self::select_not_smart(lang));
        };
        if !matches!(self.smart.state_of(doc), State::Running(_)) {
            return Some(Self::select_not_smart(lang));
        }
        let c = self.smart_doc_info(doc).and_then(|(k, ..)| self.smart.servers.entries.get(&k)).and_then(|e| e.client.as_ref());
        match c {
            Some(c) if c.supports(FeatureKind::SelectionRange) => None,
            Some(c) if c.state == crate::lsp::client::State::Starting => Some(lang.t("Der Sprachserver startet noch – gleich noch einmal versuchen.", "The language server is still starting – try again in a moment.").to_string()),
            _ => Some(lang.t("Der Sprachserver kann die Auswahl nicht erweitern.", "The language server cannot extend the selection.").to_string()),
        }
    }

    /// Auswahl um eine Stufe erweitern. Liefert einen Hinweis, wenn es nicht geht (oder keine größere Stufe da ist).
    pub(crate) fn smart_extend_selection(&mut self, g: u64, lang: Lang) -> Option<String> {
        if let Some(why) = self.select_why_not(g, lang) {
            return Some(why);
        }
        let (doc, rev, cur) = self.select_current(g)?;
        let cur_range = cur.0.min(cur.1)..cur.0.max(cur.1);
        // Die Kette der letzten Anfrage weiterlaufen lassen, solange alles noch zu ihr passt.
        if let Some(ch) = self.smart.select.chain.as_mut() {
            if ch.doc == doc && ch.rev == rev && ch.expected() == cur_range {
                let next = ch.idx.map_or(0, |i| i + 1);
                let Some(r) = ch.ranges.get(next).cloned() else {
                    return Some(lang.t("Keine größere Auswahl.", "No larger selection.").to_string());
                };
                ch.before.push(cur);
                ch.idx = Some(next);
                self.select_apply(g, (r.start, r.end));
                return None;
            }
            self.smart.select.chain = None;
        }
        // Neu fragen: erst den aktuellen Text zum Server, dann die Stelle des Kopfes.
        self.smart_sync(doc)?;
        let (key, uri, pos, _) = self.smart_pos(doc, g)?;
        let ticket = self.smart_ticket();
        let ok = self.smart.servers.client(&key).is_some_and(|c| c.selection_ranges(&uri, pos, ticket));
        if !ok {
            return Some(lang.t("Der Sprachserver kann die Auswahl nicht erweitern.", "The language server cannot extend the selection.").to_string());
        }
        self.smart.select.asked = Some(Asked { ticket, doc, group: g, rev, before: cur });
        None
    }

    /// Auswahl um eine Stufe verkleinern (zurück zur Auswahl vor der letzten Erweiterung). Liefert einen Hinweis, wenn
    /// nichts zu verkleinern ist.
    pub(crate) fn smart_shrink_selection(&mut self, g: u64, lang: Lang) -> Option<String> {
        let none = || Some(lang.t("Nichts zu verkleinern.", "Nothing to shrink.").to_string());
        let Some((doc, rev, cur)) = self.select_current(g) else { return none() };
        let cur_range = cur.0.min(cur.1)..cur.0.max(cur.1);
        let Some(ch) = self.smart.select.chain.as_mut() else { return none() };
        if ch.doc != doc || ch.rev != rev || ch.expected() != cur_range {
            self.smart.select.chain = None;
            return none();
        }
        if ch.idx.is_none() {
            return none();
        }
        let Some(prev) = ch.before.pop() else { return none() };
        ch.idx = ch.idx.and_then(|i| i.checked_sub(1));
        self.select_apply(g, prev);
        None
    }

    /// Antwort einsortieren (aus [`EditorUi::smart_tick`]); `false` = gehört nicht hierher.
    pub(super) fn select_reply(&mut self, r: &Reply) -> bool {
        let (ticket, result, ours) = match r {
            Reply::Feature { ticket, kind, result, .. } => (*ticket, Some(result), *kind == FeatureKind::SelectionRange),
            Reply::Failed { ticket, .. } => (*ticket, None, false),
            _ => return false,
        };
        if !self.smart.select.asked.as_ref().is_some_and(|a| a.ticket == ticket) {
            return ours;
        }
        let Some(a) = self.smart.select.asked.take() else { return true };
        let lang = crate::state::lang();
        let Some(Feature::SelectionRanges(spans)) = result else {
            self.set_hint(lang.t("Keine Antwort des Sprachservers.", "No answer from the language server.").to_string());
            return true;
        };
        // Hat sich inzwischen etwas geändert (Tippen, Cursor, anderer Reiter), passt die Antwort nicht mehr.
        let Some((doc, rev, cur)) = self.select_current(a.group) else { return true };
        if doc != a.doc || rev != a.rev || cur != a.before {
            return true;
        }
        let enc = self.smart_doc_encoding(doc).unwrap_or_default();
        let Some(d) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()) else { return true };
        let chars: Vec<Range<usize>> = spans.iter().map(|s| char_at(d, enc, s.start)..char_at(d, enc, s.end)).collect();
        let start = cur.0.min(cur.1)..cur.0.max(cur.1);
        let ranges = usable_steps(&chars, &start);
        let Some(first) = ranges.first().cloned() else {
            self.set_hint(lang.t("Keine größere Auswahl.", "No larger selection.").to_string());
            return true;
        };
        self.smart.select.chain = Some(Chain { doc, rev, start, ranges, idx: Some(0), before: vec![cur] });
        self.select_apply(a.group, (first.start, first.end));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_larger_enclosing_steps_are_used_innermost_first() {
        let spans = vec![4..4, 3..7, 3..7, 0..12, 5..9, 0..13];
        // Von einem Cursor bei 4 aus: gleich große Stufe (4..4) fällt weg, doppelte und nicht umschließende auch.
        assert_eq!(usable_steps(&spans, &(4..4)), vec![3..7, 0..12, 0..13]);
        // Von der Auswahl 3..7 aus: nur größere.
        assert_eq!(usable_steps(&spans, &(3..7)), vec![0..12, 0..13]);
        // Eine Auswahl, die keine Stufe umschließt: nichts.
        assert!(usable_steps(&spans, &(0..20)).is_empty());
        assert!(usable_steps(&[], &(1..2)).is_empty());
    }

    #[test]
    fn positions_are_clamped_and_use_the_servers_encoding() {
        let mut ed = EditorUi::default();
        let a = ed.new_untitled(Some("a😀b\nxyz\n"));
        ed.docs.get_mut(&a).unwrap().ensure_loaded(&super::super::EditorPrefs::default());
        let d = ed.docs.get(&a).unwrap().doc.as_ref().unwrap();
        // UTF-16: „😀“ zählt 2 Einheiten: Spalte 3 = vor „b“ = Zeichen 2.
        assert_eq!(char_at(d, Encoding::Utf16, Pos { line: 0, character: 3 }), 2);
        assert_eq!(char_at(d, Encoding::Utf32, Pos { line: 0, character: 3 }), 3);
        assert_eq!(char_at(d, Encoding::Utf16, Pos { line: 1, character: 99 }), 7, "hinter dem Zeilenende = Zeilenende");
        assert_eq!(char_at(d, Encoding::Utf16, Pos { line: 99, character: 0 }), d.len_chars(), "hinter der Datei = Ende");
    }

    #[test]
    fn without_smart_mode_nothing_is_asked_and_the_hint_says_why() {
        let mut ed = EditorUi::default();
        let a = ed.new_untitled(Some("fn a() {}\n"));
        ed.docs.get_mut(&a).unwrap().ensure_loaded(&super::super::EditorPrefs::default());
        let g = ed.panes.focused;
        let h = ed.smart_extend_selection(g, Lang::En).expect("Hinweis");
        assert!(h.contains("smart mode"), "{h}");
        assert!(ed.smart.select.asked.is_none());
        assert_eq!(ed.smart_shrink_selection(g, Lang::En).as_deref(), Some("Nothing to shrink."));
    }
}
