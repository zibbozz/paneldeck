//! Smart-Modus, 3.5.1: Vorkommen hervorheben (#434), HTML-Tags gemeinsam umbenennen und Formatieren beim Tippen (#436),
//! Farbvorschau mit Farbwähler (#437).
//!
//! Alle Anfragen laufen im Bildtakt asynchron (nie im Tipp-Pfad): Cursor-Anfragen (Vorkommen, gekoppelte Bereiche) erst
//! nach einer Ruhe des Cursors von 250 ms und nur für eine Zeichenfolge im Wort; Farben erst nach der Tipp-Pause, einmal
//! je Stand des Dokuments. Jedes Ergebnis gilt nur für den Stand (`revision`) und den Cursor, zu denen gefragt wurde –
//! sonst wird es verworfen. Server-Bearbeitungen (Formatieren beim Tippen, Farbschreibweise) gehen über
//! [`crate::lsp::edit`]; die gekoppelten Tag-Namen sind eigene Zeichenbereiche, die der Server nur nennt.

use super::smart::{span_to_chars, spans_to_chars, State};
use super::view::Cmd;
use super::EditorUi;
use crate::editor::{Document, EditOrigin};
use crate::lsp::client::{Feature, Reply};
use crate::lsp::features::{ColorPresentation, FeatureKind, HighlightKind, Rgba};
use crate::lsp::{self, proto};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Id, Pos2, RichText, Vec2};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Ruhe des Cursors, bevor Vorkommen und gekoppelte Bereiche gefragt werden (gedrosselt).
pub(super) const CURSOR_REST: Duration = Duration::from_millis(250);
/// Ruhe nach einer Änderung der Farbe im Farbwähler, bevor die Schreibweisen neu gefragt werden.
const PRESENTATION_REST: Duration = Duration::from_millis(150);
/// Längster Name eines gekoppelten Bereichs und längste Ersetzung einer Farbe (Zeichen).
const MAX_NAME: usize = 200;
/// Höchstzahl Änderungen und Zeichen einer Antwort des Formatierens beim Tippen.
const MAX_ON_TYPE_EDITS: usize = 1000;
const MAX_ON_TYPE_CHARS: usize = 64 * 1024;

/// Schalter (aus [`lsp::SmartSettings`], je Bild gesetzt).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Flags {
    pub highlight: bool,
    pub linked: bool,
    pub on_type: bool,
    pub colors: bool,
}

/// Offene Anfrage: Ticket, Server und der Stand, zu dem gefragt wurde.
#[derive(Clone, Debug)]
struct Req {
    ticket: u64,
    key: lsp::Key,
    doc: u64,
    rev: u64,
    head: usize,
}

/// Vorkommen im Dokument (Zeichenbereiche, nach Anfang sortiert) und ihre Art.
pub(crate) type Occurrences = Arc<Vec<(Range<usize>, HighlightKind)>>;

struct Hl {
    doc: u64,
    rev: u64,
    items: Occurrences,
}

/// Gekoppelte Bereiche (Start- und End-Tag), gültig für den Stand `rev`.
#[derive(Clone, Debug)]
pub(crate) struct Linked {
    pub doc: u64,
    pub rev: u64,
    /// Zeichenbereiche, aufsteigend, ohne Überlappung.
    pub ranges: Vec<Range<usize>>,
    /// Inhalt der Bereiche (alle gleich), solange nichts getippt wurde.
    pub name: String,
    pub pattern: Option<regex::Regex>,
}

impl Linked {
    /// Darf der Inhalt so aussehen (Muster des Servers, sonst Wortzeichen und `-` `_` `:` `.`)?
    fn name_ok(&self, s: &str) -> bool {
        s.chars().count() <= MAX_NAME
            && match &self.pattern {
                Some(re) => re.is_match(s),
                None => s.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')),
            }
    }
}

/// Was nach einer Eingabe in einem der gekoppelten Bereiche in den anderen zu ändern ist.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MirrorPlan {
    /// (Bereich nach der Eingabe, neuer Name).
    pub edits: Vec<(Range<usize>, String)>,
    /// Die Bereiche nach der Änderung.
    pub ranges: Vec<Range<usize>>,
    pub name: String,
}

/// Eingabe in einem gekoppelten Bereich auf die übrigen übertragen. `head` = Cursor nach der Eingabe, `delta` =
/// Änderung der Textlänge (Zeichen), `len` = Länge des Texts danach, `slice` liest Text. Der geänderte Bereich muss den
/// Cursor enthalten, die übrigen müssen (verschoben) noch den alten Namen tragen – sonst wurde woanders getippt und
/// nichts wird gekoppelt.
pub(crate) fn plan_mirror(l: &Linked, head: usize, delta: isize, len: usize, slice: &dyn Fn(Range<usize>) -> String) -> Option<MirrorPlan> {
    if delta == 0 {
        return None;
    }
    let shift = |x: usize| usize::try_from(x as isize + delta).ok();
    for (i, r) in l.ranges.iter().enumerate() {
        let Some(e_new) = shift(r.end) else { continue };
        if e_new < r.start || head < r.start || head > e_new || e_new > len {
            continue;
        }
        let new_name = slice(r.start..e_new);
        if !l.name_ok(&new_name) || new_name == l.name {
            return None;
        }
        // Lage der Bereiche nach der Eingabe: davor unverändert, der geänderte neu, danach verschoben.
        let mut now: Vec<Range<usize>> = Vec::with_capacity(l.ranges.len());
        for (k, q) in l.ranges.iter().enumerate() {
            now.push(match k.cmp(&i) {
                std::cmp::Ordering::Less => q.clone(),
                std::cmp::Ordering::Equal => r.start..e_new,
                std::cmp::Ordering::Greater => shift(q.start)?..shift(q.end)?,
            });
        }
        if now.iter().any(|q| q.end > len) {
            return None;
        }
        for (k, q) in now.iter().enumerate() {
            if k != i && slice(q.clone()) != l.name {
                return None;
            }
        }
        let want = new_name.chars().count();
        let mut edits = Vec::new();
        let mut ranges = Vec::with_capacity(now.len());
        let mut moved = 0isize;
        for (k, q) in now.iter().enumerate() {
            let start = usize::try_from(q.start as isize + moved).ok()?;
            ranges.push(start..start + want);
            if k != i {
                edits.push((q.clone(), new_name.clone()));
            }
            moved += want as isize - q.len() as isize;
        }
        return Some(MirrorPlan { edits, ranges, name: new_name });
    }
    None
}

/// Ein Farbwert im Text (Zeichenbereich, einzeilig) für das Farbkästchen.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Swatch {
    pub range: Range<usize>,
    pub color: Rgba,
    /// Bereich in der Kodierung des Servers (für `colorPresentation`).
    pub lsp: proto::Span,
}

#[derive(Default)]
struct Colors {
    /// Stand des Dokuments, zu dem `items` gehören.
    rev: Option<u64>,
    items: Arc<Vec<Swatch>>,
    req: Option<Req>,
    /// Stand, zu dem zuletzt gefragt wurde.
    asked: Option<u64>,
}

/// Offener Farbwähler.
pub(crate) struct Picker {
    pub doc: u64,
    pub group: u64,
    /// Stand des Dokuments beim Öffnen: ändert sich der Text, schließt der Farbwähler.
    pub rev: u64,
    pub range: Range<usize>,
    pub lsp: proto::Span,
    pub hsva: egui::ecolor::Hsva,
    /// Gewählte Farbe (sRGB, nicht vormultipliziert).
    pub shown: [u8; 4],
    /// Schreibweisen des Servers für die Farbe `presented`.
    pub presentations: Vec<ColorPresentation>,
    pub presented: Option<[u8; 4]>,
    asked: Option<[u8; 4]>,
    req: Option<(u64, lsp::Key, [u8; 4])>,
    changed_at: Instant,
    /// Unterkante des Farbkästchens (Anker des Fensters).
    pub at: Pos2,
}

/// Zustand der Funktionen aus 3.5.1.
#[derive(Default)]
pub(crate) struct Extra {
    pub flags: Flags,
    typing_pause: Duration,
    /// (Dokument, Stand, Cursor) und seit wann der Cursor dort ruht.
    watch: Option<((u64, u64, usize), Instant)>,
    hl: Option<Hl>,
    hl_req: Option<Req>,
    hl_asked: Option<(u64, u64, usize)>,
    pub linked: Option<Linked>,
    linked_req: Option<Req>,
    linked_asked: Option<(u64, u64, usize)>,
    on_type: Option<Req>,
    colors: HashMap<u64, Colors>,
    pub picker: Option<Picker>,
}

/// Fokussierte Ansicht: Gruppe, Dokument, Stand, Cursor.
struct Target {
    doc: u64,
    rev: u64,
    head: usize,
    /// Genau ein Cursor ohne Auswahl.
    single: bool,
}

/// Muster des Servers (`wordPattern`, JavaScript-Schreibweise) für den ganzen Namen; was die Rust-Syntax nicht kennt
/// (z. B. Lookarounds), ergibt `None` – dann gilt die Regel für Wortzeichen.
fn compile_pattern(p: &str) -> Option<regex::Regex> {
    regex::RegexBuilder::new(&format!("^(?:{p})$")).size_limit(1 << 20).build().ok()
}

/// Nach Anfang sortieren; überlappende Farbwerte: der erste bleibt.
fn keep_disjoint(items: &mut Vec<Swatch>) {
    items.sort_by_key(|s| s.range.start);
    let mut last = 0usize;
    items.retain(|s| {
        let keep = s.range.start >= last;
        if keep {
            last = s.range.end;
        }
        keep
    });
}

fn name_char(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
}

/// Steht der Cursor an einem Wort (davor oder dahinter ein Wortzeichen)?
fn word_at(d: &Document, head: usize) -> bool {
    d.char_at(head).is_some_and(crate::editor::text::is_word_char) || (head > 0 && d.char_at(head - 1).is_some_and(crate::editor::text::is_word_char))
}

/// Steht der Cursor in einem Tag-Namen (`<name`, `</name`, auch leer in `<>`)? Nur dann werden gekoppelte Bereiche gefragt.
fn in_tag_name(d: &Document, head: usize) -> bool {
    let mut s = head;
    while s > 0 && head - s <= MAX_NAME && name_char(d.char_at(s - 1)) {
        s -= 1;
    }
    let mut e = head;
    while e - head <= MAX_NAME && name_char(d.char_at(e)) {
        e += 1;
    }
    if head - s > MAX_NAME || e - head > MAX_NAME {
        return false;
    }
    (s > 0 && d.char_at(s - 1) == Some('<')) || (s > 1 && d.char_at(s - 1) == Some('/') && d.char_at(s - 2) == Some('<'))
}

fn within(list: impl IntoIterator<Item = Range<usize>>, head: usize) -> bool {
    list.into_iter().any(|r| head >= r.start && head <= r.end)
}

impl EditorUi {
    fn extra_target(&self) -> Option<Target> {
        self.extra_target_for(self.panes.focused)
    }

    fn extra_target_for(&self, g: u64) -> Option<Target> {
        let t = self.panes.groups.get(&g)?.active_tab()?;
        if t.diff.is_some() {
            return None;
        }
        let doc = t.doc;
        if !matches!(self.smart.state_of(doc), State::Running(_)) {
            return None;
        }
        let d = self.docs.get(&doc)?.doc.as_ref()?;
        let mut sels = t.view.sels.clone()?;
        d.sync(&mut sels);
        let p = sels.primary();
        Some(Target { doc, rev: d.revision(), head: p.head.min(d.len_chars()), single: !sels.is_multi() && p.is_empty() })
    }

    /// Kann der Server des Dokuments diese Anfrage?
    fn extra_supports(&mut self, doc: u64, kind: FeatureKind) -> bool {
        let Some((key, ..)) = self.smart_doc_info(doc) else { return false };
        self.smart.servers.client(&key).is_some_and(|c| c.supports(kind))
    }

    fn extra_cancel(&mut self, r: &Req) {
        if let Some(c) = self.smart.servers.client(&r.key) {
            c.cancel_ticket(r.ticket);
        }
    }

    /// Vorkommen des Symbols am Cursor für Dokument `doc` im Stand `rev` (zum Zeichnen).
    pub(super) fn extra_occurrences(&self, doc: u64, rev: u64) -> Option<Occurrences> {
        self.smart.ext.hl.as_ref().filter(|h| h.doc == doc && h.rev == rev).map(|h| h.items.clone())
    }

    /// Farbkästchen des Dokuments im Stand `rev` (zum Zeichnen).
    pub(super) fn extra_swatches(&self, doc: u64, rev: u64) -> Option<Arc<Vec<Swatch>>> {
        self.smart.ext.colors.get(&doc).filter(|c| c.rev == Some(rev) && !c.items.is_empty()).map(|c| c.items.clone())
    }

    /// Je Bild (aus [`EditorUi::smart_tick`], nach dem Einsortieren der Antworten): Schalter übernehmen, Anfragen
    /// stellen und veraltete verwerfen. Liefert, ob bald neu gezeichnet werden soll.
    pub(super) fn extra_tick(&mut self, settings: &lsp::SmartSettings, now: Instant) -> bool {
        self.smart.ext.flags = Flags { highlight: settings.document_highlight, linked: settings.linked_editing, on_type: settings.on_type_formatting, colors: settings.color_preview };
        self.smart.ext.typing_pause = settings.typing_pause();
        let mut busy = self.cursor_tick(now);
        busy |= self.color_tick(now);
        busy |= self.picker_tick(now);
        let x = &mut self.smart.ext;
        x.colors.retain(|id, _| self.docs.contains_key(id));
        busy
    }

    // ------------------------------------------------------------------------------------ Vorkommen, gekoppelte Bereiche

    fn cursor_tick(&mut self, now: Instant) -> bool {
        let flags = self.smart.ext.flags;
        let Some(t) = self.extra_target().filter(|t| t.single) else {
            let (a, b) = (self.smart.ext.hl_req.take(), self.smart.ext.linked_req.take());
            for r in a.iter().chain(b.iter()) {
                self.extra_cancel(r);
            }
            let x = &mut self.smart.ext;
            (x.hl, x.linked, x.watch) = (None, None, None);
            return false;
        };
        let here = (t.doc, t.rev, t.head);
        // Veraltetes verwerfen: anderer Stand, Cursor außerhalb der Treffer, Schalter aus.
        {
            let x = &mut self.smart.ext;
            if !flags.highlight || x.hl.as_ref().is_some_and(|h| h.doc != t.doc || h.rev != t.rev || !within(h.items.iter().map(|(r, _)| r.clone()), t.head)) {
                x.hl = None;
            }
            if !flags.linked || x.linked.as_ref().is_some_and(|l| l.doc != t.doc || l.rev != t.rev || !within(l.ranges.iter().cloned(), t.head)) {
                x.linked = None;
            }
        }
        let stale: Vec<Req> = {
            let x = &mut self.smart.ext;
            let mut v = Vec::new();
            if x.hl_req.as_ref().is_some_and(|q| (q.doc, q.rev, q.head) != here) {
                v.extend(x.hl_req.take());
            }
            if x.linked_req.as_ref().is_some_and(|q| (q.doc, q.rev, q.head) != here) {
                v.extend(x.linked_req.take());
            }
            v
        };
        for r in &stale {
            self.extra_cancel(r);
        }
        let Some((word, tag)) = self.docs.get(&t.doc).and_then(|e| e.doc.as_ref()).map(|d| (word_at(d, t.head), in_tag_name(d, t.head))) else { return false };
        let (hl_free, lk_free) = {
            let x = &self.smart.ext;
            (flags.highlight && x.hl.is_none() && x.hl_req.is_none() && word && x.hl_asked != Some(here), flags.linked && x.linked.is_none() && x.linked_req.is_none() && tag && x.linked_asked != Some(here))
        };
        let need_hl = hl_free && self.extra_supports(t.doc, FeatureKind::DocumentHighlight);
        let need_lk = lk_free && self.extra_supports(t.doc, FeatureKind::LinkedEditingRange);
        let waiting = self.smart.ext.hl_req.is_some() || self.smart.ext.linked_req.is_some();
        if !need_hl && !need_lk {
            return waiting;
        }
        // Ruhe des Cursors abwarten (gedrosselt: jede Bewegung startet die Zeit neu).
        match self.smart.ext.watch {
            Some((k, since)) if k == here => {
                if now.duration_since(since) < CURSOR_REST {
                    return true;
                }
            }
            _ => {
                self.smart.ext.watch = Some((here, now));
                return true;
            }
        }
        // Der Server muss den Text kennen, zu dem der Cursor gehört.
        self.smart_sync(t.doc);
        let Some((key, uri, pos)) = self.smart_lsp_pos(t.doc, t.head) else { return waiting };
        let (hl_ticket, lk_ticket) = (if need_hl { self.smart_ticket() } else { 0 }, if need_lk { self.smart_ticket() } else { 0 });
        let Some(c) = self.smart.servers.client(&key) else { return waiting };
        let req = |ticket: u64| Req { ticket, key: key.clone(), doc: t.doc, rev: t.rev, head: t.head };
        let (mut a, mut b) = (None, None);
        if need_hl && c.highlights(&uri, pos, hl_ticket) {
            a = Some(req(hl_ticket));
        }
        if need_lk && c.linked_editing(&uri, pos, lk_ticket) {
            b = Some(req(lk_ticket));
        }
        let x = &mut self.smart.ext;
        if need_hl {
            x.hl_asked = Some(here);
            x.hl_req = a;
        }
        if need_lk {
            x.linked_asked = Some(here);
            x.linked_req = b;
        }
        true
    }

    /// Antwort einsortieren (aus [`EditorUi::smart_tick`]); `false` = gehört nicht hierher.
    pub(super) fn extra_reply(&mut self, r: &Reply) -> bool {
        let ticket = match r {
            Reply::Feature { ticket, .. } | Reply::Failed { ticket, .. } => *ticket,
            _ => return false,
        };
        let result = match r {
            Reply::Feature { result, .. } => Some(result),
            _ => None,
        };
        let x = &mut self.smart.ext;
        // Paneldeck hat den Server beendet: an derselben Stelle den neuen fragen.
        if matches!(r, Reply::Failed { message, .. } if message == lsp::client::STOPPED) {
            if x.hl_req.as_ref().is_some_and(|q| q.ticket == ticket) {
                x.hl_asked = None;
            }
            if x.linked_req.as_ref().is_some_and(|q| q.ticket == ticket) {
                x.linked_asked = None;
            }
        }
        if x.hl_req.as_ref().is_some_and(|q| q.ticket == ticket) {
            let q = x.hl_req.take().expect("geprüft");
            if let Some(Feature::Highlights(list)) = result {
                self.take_highlights(&q, list);
            }
            return true;
        }
        if x.linked_req.as_ref().is_some_and(|q| q.ticket == ticket) {
            let q = x.linked_req.take().expect("geprüft");
            if let Some(Feature::LinkedEditing(Some(l))) = result {
                self.take_linked(&q, l);
            }
            return true;
        }
        if x.on_type.as_ref().is_some_and(|q| q.ticket == ticket) {
            let q = x.on_type.take().expect("geprüft");
            if let Some(Feature::OnTypeFormatting(Ok(edits))) = result {
                self.take_on_type(&q, edits);
            }
            return true;
        }
        if let Some(doc) = x.colors.iter().find(|(_, c)| c.req.as_ref().is_some_and(|q| q.ticket == ticket)).map(|(d, _)| *d) {
            let q = x.colors.get_mut(&doc).and_then(|c| c.req.take()).expect("geprüft");
            if let Some(Feature::Colors(list)) = result {
                self.take_colors(&q, list);
            }
            return true;
        }
        if let Some(p) = x.picker.as_mut()
            && p.req.as_ref().is_some_and(|q| q.0 == ticket)
        {
            let (_, _, bytes) = p.req.take().expect("geprüft");
            if let Some(Feature::ColorPresentations(list)) = result {
                p.presentations = list.clone();
                p.presented = Some(bytes);
            }
            return true;
        }
        false
    }

    fn take_highlights(&mut self, q: &Req, list: &[lsp::features::Highlight]) {
        let Some(enc) = self.smart_doc_encoding(q.doc) else { return };
        let Some(d) = self.docs.get(&q.doc).and_then(|e| e.doc.as_ref()) else { return };
        if d.revision() != q.rev {
            return;
        }
        let mut items: Vec<(Range<usize>, HighlightKind)> = spans_to_chars(d, list.iter().map(|h| h.range), enc).into_iter().zip(list.iter().map(|h| h.kind)).filter(|(r, _)| !r.is_empty() && r.len() <= MAX_NAME * 5).collect();
        items.sort_by_key(|(r, _)| (r.start, r.end));
        items.dedup_by(|a, b| a.0 == b.0);
        if items.is_empty() {
            return;
        }
        self.smart.ext.hl = Some(Hl { doc: q.doc, rev: q.rev, items: Arc::new(items) });
    }

    fn take_linked(&mut self, q: &Req, l: &lsp::features::LinkedRanges) {
        let Some(enc) = self.smart_doc_encoding(q.doc) else { return };
        let Some(d) = self.docs.get(&q.doc).and_then(|e| e.doc.as_ref()) else { return };
        if d.revision() != q.rev {
            return;
        }
        let mut ranges: Vec<Range<usize>> = l.ranges.iter().map(|s| span_to_chars(d, *s, enc)).collect();
        ranges.sort_by_key(|r| (r.start, r.end));
        // Einzeilige, kurze, nicht überlappende Bereiche mit gleichem Inhalt – sonst wird nichts gekoppelt.
        let ok = ranges.len() >= 2 && ranges.windows(2).all(|w| w[0].end <= w[1].start) && ranges.iter().all(|r| r.len() <= MAX_NAME && d.char_to_line(r.start) == d.char_to_line(r.end));
        let name = ranges.first().map(|r| d.slice_string(r.clone())).unwrap_or_default();
        if !ok || ranges.iter().any(|r| d.slice_string(r.clone()) != name) || !within(ranges.iter().cloned(), q.head) {
            return;
        }
        let pattern = l.word_pattern.as_deref().and_then(compile_pattern);
        let linked = Linked { doc: q.doc, rev: q.rev, ranges, name, pattern };
        // Das Muster des Servers muss den heutigen Namen zulassen (sonst gilt es nicht für diesen Fall).
        if linked.name_ok(&linked.name) {
            self.smart.ext.linked = Some(linked);
        }
    }

    // ------------------------------------------------------------------------------------ nach einer Eingabe

    /// Nach einer Eingabe im Textfeld der Gruppe `g` (`len_before` = Länge des Texts davor): gekoppelte Tag-Namen
    /// nachziehen (#436) und das Formatieren des Servers nach einem Auslösezeichen anfragen.
    pub(super) fn extra_after_edit(&mut self, doc: u64, g: u64, len_before: usize, typed: bool, newline: bool) {
        if typed {
            self.linked_mirror(doc, g, len_before);
        } else {
            self.smart.ext.linked = None;
        }
        self.on_type_request(doc, g, len_before, typed, newline);
    }

    fn linked_mirror(&mut self, doc: u64, g: u64, len_before: usize) {
        let Some(l) = self.smart.ext.linked.take() else { return };
        if !self.smart.ext.flags.linked || l.doc != doc {
            return;
        }
        let Some(t) = self.extra_target_for(g).filter(|t| t.single && t.doc == doc) else { return };
        let plan = {
            let Some(d) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()) else { return };
            let slice = |r: Range<usize>| d.slice_string(r);
            plan_mirror(&l, t.head, d.len_chars() as isize - len_before as isize, d.len_chars(), &slice)
        };
        let Some(plan) = plan else { return };
        let edits: Vec<crate::editor::TextEdit> = plan.edits.iter().map(|(r, s)| crate::editor::TextEdit::new(r.clone(), s.clone())).collect();
        // Ein Rückgängig-Schritt mit dem getippten Zeichen.
        let done = self.with_doc_sels(doc, |d, sels| {
            let ok = matches!(d.apply_edits(sels, edits, EditOrigin::User), Ok(true));
            if ok {
                d.join_undo_last(2);
            }
            (ok, ok)
        });
        if done != Some(true) {
            return;
        }
        let Some(rev) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| d.revision()) else { return };
        self.smart.ext.linked = Some(Linked { rev, ranges: plan.ranges, name: plan.name, ..l });
    }

    fn on_type_request(&mut self, doc: u64, g: u64, len_before: usize, typed: bool, newline: bool) {
        if !self.smart.ext.flags.on_type {
            return;
        }
        let Some(t) = self.extra_target_for(g).filter(|t| t.single && t.doc == doc) else { return };
        let Some(d) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()) else { return };
        // Genau das eben Eingefügte zählt: ein Zeichen hinter dem Cursor bzw. Enter.
        let inserted = d.len_chars() as isize - len_before as isize;
        let ch = if newline {
            Some('\n')
        } else if typed && inserted >= 1 && t.head > 0 {
            d.char_at(t.head - 1)
        } else {
            None
        };
        let Some(ch) = ch.filter(|_| inserted >= 1) else { return };
        let opts = super::smart_edit::format_options(d);
        let Some((key, ..)) = self.smart_doc_info(doc) else { return };
        let triggers = self.smart.servers.client(&key).filter(|c| c.supports(FeatureKind::OnTypeFormatting)).map(|c| c.caps.on_type_triggers.iter().any(|s| s.chars().next() == Some(ch)));
        if triggers != Some(true) {
            return;
        }
        // Der Server muss den getippten Stand kennen, bevor er formatiert.
        self.smart_sync(doc);
        let Some((key, uri, pos)) = self.smart_lsp_pos(doc, t.head) else { return };
        let ticket = self.smart_ticket();
        let Some(c) = self.smart.servers.client(&key) else { return };
        if c.on_type_formatting(&uri, pos, ch, &opts, ticket) {
            self.smart.ext.on_type = Some(Req { ticket, key, doc, rev: t.rev, head: t.head });
        }
    }

    /// Änderungen des Servers nach einem Auslösezeichen anwenden – nur wenn weder Text noch Cursor sich seitdem
    /// geändert haben und es ein einzelner Cursor ist; ein Rückgängig-Schritt mit dem getippten Zeichen.
    fn take_on_type(&mut self, q: &Req, edits: &[crate::lsp::edit::TextEdit]) {
        if self.extra_target().filter(|t| t.single && t.doc == q.doc && t.rev == q.rev && t.head == q.head).is_none() {
            return;
        }
        if edits.is_empty() || edits.len() > MAX_ON_TYPE_EDITS || edits.iter().map(|e| e.new_text.len()).sum::<usize>() > MAX_ON_TYPE_CHARS {
            return;
        }
        let Some(enc) = self.smart_doc_encoding(q.doc) else { return };
        let _ = self.apply_lsp_edits_joined(q.doc, edits, enc, true);
    }

    // ------------------------------------------------------------------------------------ Farben

    fn color_tick(&mut self, now: Instant) -> bool {
        let flags = self.smart.ext.flags;
        let mut shown: Vec<u64> = self.panes.groups.values().filter_map(|g| g.active_tab()).filter(|t| t.diff.is_none()).map(|t| t.doc).collect();
        shown.sort_unstable();
        shown.dedup();
        // Dokumente, die nicht (mehr) gezeigt werden oder nicht im Smart-Modus laufen: Zustand und Anfrage weg.
        let gone: Vec<(u64, Option<Req>)> = self.smart.ext.colors.iter().filter(|(d, _)| !flags.colors || !shown.contains(d) || !matches!(self.smart.state_of(**d), State::Running(_))).map(|(d, c)| (*d, c.req.clone())).collect();
        for (d, r) in gone {
            if let Some(r) = r {
                self.extra_cancel(&r);
            }
            self.smart.ext.colors.remove(&d);
        }
        if !flags.colors {
            return false;
        }
        let mut busy = false;
        for doc in shown {
            if !matches!(self.smart.state_of(doc), State::Running(_)) {
                continue;
            }
            let Some(rev) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| d.revision()) else { continue };
            let Some((key, uri, _, sent)) = self.smart_doc_info(doc) else { continue };
            // Eine Anfrage, die der Server nie beantwortet (von einer neueren derselben Art abgelöst): neu fragen.
            let lost = self.smart.ext.colors.get(&doc).and_then(|c| c.req.clone()).filter(|q| self.smart.servers.client(&key).is_none_or(|c| !c.expects(q.ticket)));
            if lost.is_some()
                && let Some(c) = self.smart.ext.colors.get_mut(&doc)
            {
                c.req = None;
                c.asked = None;
            }
            let c = self.smart.ext.colors.entry(doc).or_default();
            if c.rev == Some(rev) || c.req.is_some() || c.asked == Some(rev) {
                busy |= c.req.is_some();
                continue;
            }
            if sent != rev {
                busy = true;
                continue;
            }
            match self.smart_edited_at(doc) {
                Some(at) if now.duration_since(at) < self.smart.ext.typing_pause => {
                    busy = true;
                    continue;
                }
                None => continue,
                _ => {}
            }
            if !self.extra_supports(doc, FeatureKind::DocumentColor) {
                continue;
            }
            let ticket = self.smart_ticket();
            let Some(c) = self.smart.servers.client(&key) else { continue };
            if c.document_colors(&uri, ticket)
                && let Some(e) = self.smart.ext.colors.get_mut(&doc)
            {
                e.req = Some(Req { ticket, key, doc, rev, head: 0 });
                e.asked = Some(rev);
                busy = true;
            }
        }
        busy
    }

    fn take_colors(&mut self, q: &Req, list: &[lsp::features::ColorInfo]) {
        let Some(enc) = self.smart_doc_encoding(q.doc) else { return };
        let Some(d) = self.docs.get(&q.doc).and_then(|e| e.doc.as_ref()) else { return };
        if d.revision() != q.rev {
            return;
        }
        let list: Vec<_> = list.iter().filter(|c| c.range.start.line == c.range.end.line).collect();
        let mut items: Vec<Swatch> = spans_to_chars(d, list.iter().map(|c| c.range), enc)
            .into_iter()
            .zip(&list)
            .map(|(range, c)| Swatch { range, color: c.color, lsp: c.range })
            .filter(|s| !s.range.is_empty() && s.range.len() <= MAX_NAME)
            .collect();
        keep_disjoint(&mut items);
        if let Some(c) = self.smart.ext.colors.get_mut(&q.doc) {
            c.rev = Some(q.rev);
            c.items = Arc::new(items);
        }
    }

    /// Klick auf das Farbkästchen `index` der Gruppe `g` (`at` = Unterkante des Kästchens): Farbwähler öffnen.
    pub(crate) fn color_open(&mut self, g: u64, index: usize, at: Pos2) -> Option<String> {
        let t = self.extra_target_for(g)?;
        let sw = self.extra_swatches(t.doc, t.rev)?.get(index).cloned()?;
        let bytes = sw.color.bytes();
        // #466: Ein offenes Hover-Popup würde den Farbwähler verdecken.
        self.smart.info.hover = self.smart.info.hover.take().filter(|h| h.by_key);
        self.smart.ext.picker = Some(Picker {
            doc: t.doc,
            group: g,
            rev: t.rev,
            range: sw.range,
            lsp: sw.lsp,
            hsva: egui::ecolor::Hsva::from_srgba_unmultiplied(bytes),
            shown: bytes,
            presentations: Vec::new(),
            presented: None,
            asked: None,
            req: None,
            changed_at: Instant::now() - PRESENTATION_REST,
            at,
        });
        None
    }

    fn picker_tick(&mut self, now: Instant) -> bool {
        let Some(p) = self.smart.ext.picker.as_ref() else { return false };
        let (doc, g, rev) = (p.doc, p.group, p.rev);
        let still = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).is_some_and(|t| t.doc == doc && t.diff.is_none())
            && self.docs.get(&doc).and_then(|e| e.doc.as_ref()).is_some_and(|d| d.revision() == rev)
            && matches!(self.smart.state_of(doc), State::Running(_));
        if !still {
            self.smart.ext.picker = None;
            return false;
        }
        let p = self.smart.ext.picker.as_ref().expect("geprüft");
        if p.asked == Some(p.shown) || p.req.is_some() {
            return p.req.is_some();
        }
        if now.duration_since(p.changed_at) < PRESENTATION_REST {
            return true;
        }
        let (shown, lsp_range) = (p.shown, p.lsp);
        let Some((key, uri, _, _)) = self.smart_doc_info(doc) else { return false };
        let ticket = self.smart_ticket();
        let sent = self.smart.servers.client(&key).is_some_and(|c| c.color_presentations(&uri, Rgba::from_bytes(shown), lsp_range, ticket));
        if let Some(p) = self.smart.ext.picker.as_mut() {
            p.asked = Some(shown);
            if sent {
                p.req = Some((ticket, key, shown));
            }
        }
        sent
    }

    /// Schreibweise `i` des Farbwählers übernehmen: Text des Farbwerts ersetzen (ein Rückgängig-Schritt). Liefert einen
    /// Hinweis, wenn es nicht geht.
    pub(crate) fn color_apply(&mut self, i: usize) -> Option<String> {
        let t = crate::state::t;
        let p = self.smart.ext.picker.take()?;
        let Some(pres) = p.presentations.get(i).filter(|_| p.presented == Some(p.shown)).cloned() else { return Some(t("Die Schreibweise passt nicht mehr zur Farbe – bitte noch einmal.", "That notation no longer matches the colour – please try again.").to_string()) };
        let Some(enc) = self.smart_doc_encoding(p.doc) else { return None };
        let stale = !self.docs.get(&p.doc).and_then(|e| e.doc.as_ref()).is_some_and(|d| d.revision() == p.rev);
        if stale {
            return Some(t("Die Datei wurde inzwischen geändert – der Farbwähler ist geschlossen.", "The file changed meanwhile – the colour picker is closed.").to_string());
        }
        // Die Ersetzung des Servers muss im Farbwert liegen (einzeilig, nur dort); ohne Angabe gilt der Farbwert.
        let edit = match &pres.edit {
            Some(e) => {
                let Some(d) = self.docs.get(&p.doc).and_then(|e| e.doc.as_ref()) else { return None };
                let r = span_to_chars(d, e.range, enc);
                let one_line = d.char_to_line(r.start) == d.char_to_line(r.end);
                if !one_line || r.start < p.range.start || r.end > p.range.end || e.new_text.contains(['\n', '\r']) {
                    return Some(t("Der Server schlägt eine Änderung außerhalb des Farbwerts vor – abgelehnt.", "The server proposes a change outside the colour value – refused.").to_string());
                }
                e.clone()
            }
            None => crate::lsp::edit::TextEdit { range: p.lsp, new_text: pres.label.clone() },
        };
        match self.apply_lsp_edits_joined(p.doc, std::slice::from_ref(&edit), enc, false) {
            Ok(_) => {
                self.want_focus = true;
                None
            }
            Err(r) => Some(format!("{} {}", t("Farbe ersetzen abgelehnt:", "Replacing the colour refused:"), super::smart_edit::refusal_text(&r))),
        }
    }
}

// ---------------------------------------------------------------------------------------------- Oberfläche

/// Fenster des Farbwählers unter dem Farbkästchen: Farbfläche, Schieber und – sobald der Server sie nennt – die
/// Schreibweisen (ein Klick ersetzt den Farbwert). Esc oder ein Klick daneben schließt es.
pub(super) fn color_picker_popup(ui: &mut egui::Ui, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let Some(p) = ed.smart.ext.picker.as_mut() else { return };
    let id = style::salted(Id::new(("ed_color_picker", p.group)));
    let r = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(p.at + Vec2::new(0.0, 4.0)).constrain(true).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_max_width(260.0);
            ui.label(RichText::new(lang.t("Farbe", "Colour")).small().strong());
            if egui::color_picker::color_picker_hsva_2d(ui, &mut p.hsva, egui::color_picker::Alpha::OnlyBlend) {
                p.shown = p.hsva.to_srgba_unmultiplied();
                p.changed_at = Instant::now();
            }
            ui.separator();
            let current = p.presented == Some(p.shown);
            if p.presentations.is_empty() {
                let waiting = p.req.is_some() || p.asked != Some(p.shown);
                ui.horizontal(|ui| {
                    if waiting {
                        ui.spinner();
                    }
                    ui.label(RichText::new(if waiting { lang.t("Schreibweisen werden geladen …", "Loading notations …") } else { lang.t("Der Server nennt keine Schreibweise.", "The server offers no notation.") }).small().color(style::dim(ui)));
                });
            } else {
                for (i, pres) in p.presentations.iter().enumerate().take(12) {
                    let b = ui.add_enabled(current, egui::Button::new(RichText::new(&pres.label).monospace().small()).frame(false));
                    if b.clicked() {
                        cmds.push(Cmd::ColorApply(i));
                    }
                }
                if !current {
                    ui.label(RichText::new(lang.t("… aktualisiert", "… updating")).small().color(style::dim(ui)));
                }
            }
            ui.label(RichText::new(lang.t("Klick auf eine Schreibweise ersetzt den Wert · Esc schließt", "Click a notation to replace the value · Esc closes")).small().color(style::dim(ui)));
        });
    });
    let rect = r.response.rect;
    let (outside, esc) = ui.input(|i| (i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !rect.contains(q)), i.key_pressed(egui::Key::Escape)));
    if outside || esc {
        cmds.push(Cmd::ColorClose);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linked(ranges: &[Range<usize>], name: &str) -> Linked {
        Linked { doc: 1, rev: 1, ranges: ranges.to_vec(), name: name.to_string(), pattern: None }
    }

    fn slicer(text: &str) -> impl Fn(Range<usize>) -> String {
        let chars: Vec<char> = text.chars().collect();
        move |r: Range<usize>| chars.get(r).map(|s| s.iter().collect()).unwrap_or_default()
    }

    /// `<div></div>` mit dem Cursor hinter `div`: ein Zeichen ans Ende getippt.
    #[test]
    fn typing_in_the_start_tag_name_changes_the_end_tag() {
        // vorher `<div></div>`: Namen bei 1..4 und 7..10; nach dem Tippen von `s` hinter `div`: `<divs></div>`
        let l = linked(&[1..4, 7..10], "div");
        let text = "<divs></div>";
        let p = plan_mirror(&l, 5, 1, text.chars().count(), &slicer(text)).expect("Plan");
        assert_eq!(p.name, "divs");
        assert_eq!(p.edits, vec![(8..11, "divs".to_string())]);
        assert_eq!(p.ranges, vec![1..5, 8..12], "beide Bereiche haben danach die neue Länge");
        // Rückwärts: im End-Tag getippt (`</divs>` → der Bereich davor bleibt, kein Versatz)
        let t2 = "<div></divs>";
        let q = plan_mirror(&l, 11, 1, t2.chars().count(), &slicer(t2)).expect("Plan");
        assert_eq!((q.name.as_str(), q.edits.clone(), q.ranges.clone()), ("divs", vec![(1..4, "divs".to_string())], vec![1..5, 8..12]));
    }

    #[test]
    fn deleting_and_replacing_characters_are_mirrored_too() {
        let l = linked(&[1..4, 7..10], "div");
        // Rücktaste im Start-Tag: `<di></div>`
        let t = "<di></div>";
        let p = plan_mirror(&l, 3, -1, t.chars().count(), &slicer(t)).unwrap();
        assert_eq!((p.name.as_str(), p.edits, p.ranges), ("di", vec![(6..9, "di".to_string())], vec![1..3, 6..8]));
        // ganzer Name gelöscht: leer ist erlaubt, wenn das Muster es zulässt (Fragment)
        let t = "<></div>";
        let p = plan_mirror(&l, 1, -3, t.chars().count(), &slicer(t)).unwrap();
        assert_eq!(p.name, "");
    }

    #[test]
    fn nothing_is_mirrored_when_the_edit_was_elsewhere_or_the_name_would_break() {
        let l = linked(&[1..4, 7..10], "div");
        // Cursor außerhalb der Bereiche
        let t = "<div>x</div>";
        assert_eq!(plan_mirror(&l, 6, 1, t.chars().count(), &slicer(t)), None);
        // Leerzeichen am Ende des Namens (Attribute beginnen) ist kein Name mehr
        let t = "<div ></div>";
        assert_eq!(plan_mirror(&l, 5, 1, t.chars().count(), &slicer(t)), None);
        // keine Änderung der Länge: nichts zu tun
        assert_eq!(plan_mirror(&l, 4, 0, 12, &slicer("<div></div>")), None);
        // Der andere Bereich trägt nicht mehr den alten Namen (der Text davor wurde verschoben): verworfen
        let t = "<xdiv></div>";
        assert_eq!(plan_mirror(&l, 0, 1, t.chars().count(), &slicer(t)), None, "vor den Bereichen getippt");
        let stale = linked(&[1..4, 9..12], "div");
        let t = "<divs>a</div>";
        assert_eq!(plan_mirror(&stale, 5, 1, t.chars().count(), &slicer(t)), None, "zweiter Bereich liegt woanders");
        // Muster des Servers: nur Kleinbuchstaben
        let mut strict = linked(&[1..4, 7..10], "div");
        strict.pattern = regex::Regex::new("^(?:[a-z]+)$").ok();
        let t = "<divX></div>";
        assert_eq!(plan_mirror(&strict, 5, 1, t.chars().count(), &slicer(t)), None);
        let t = "<divs></div>";
        assert!(plan_mirror(&strict, 5, 1, t.chars().count(), &slicer(t)).is_some());
    }

    /// Das Muster, das tsgo für JSX nennt, und eines, das die Rust-Syntax nicht kennt.
    #[test]
    fn word_patterns_of_servers_are_compiled_or_ignored() {
        let re = compile_pattern(r"[a-zA-Z0-9:\-\._$]*").expect("tsgo-Muster");
        assert!(re.is_match("div") && re.is_match("My.Comp") && re.is_match("x-y:z") && re.is_match(""));
        assert!(!re.is_match("a b") && !re.is_match("a>"));
        assert!(compile_pattern("(?<=a)b").is_none() && compile_pattern("[").is_none());
        let mut l = linked(&[1..4, 7..10], "div");
        l.pattern = Some(re);
        let t = "<div.a></div>";
        assert_eq!(plan_mirror(&l, 6, 2, t.chars().count(), &slicer(t)).map(|p| p.name), Some("div.a".to_string()));
    }

    #[test]
    fn three_ranges_and_multibyte_names_shift_correctly() {
        // JSX-artig: drei Bereiche, Umlaute zählen als ein Zeichen
        let l = linked(&[1..3, 6..8, 12..14], "äö");
        let t = "<äöx>.<äö>.</äö>";
        let p = plan_mirror(&l, 4, 1, t.chars().count(), &slicer(t)).unwrap();
        assert_eq!(p.name, "äöx");
        assert_eq!(p.edits, vec![(7..9, "äöx".to_string()), (13..15, "äöx".to_string())]);
        assert_eq!(p.ranges, vec![1..4, 7..10, 14..17]);
    }

    #[test]
    fn tag_names_and_words_are_recognized_around_the_cursor() {
        let d = Document::from_text("<div class=\"x\"></div> a-b </>");
        assert!(in_tag_name(&d, 4), "hinter div");
        assert!(in_tag_name(&d, 2));
        assert!(!in_tag_name(&d, 8), "im Attribut");
        assert!(in_tag_name(&d, 18), "im End-Tag");
        assert!(in_tag_name(&d, 28), "leerer Name in </>");
        assert!(!in_tag_name(&d, 24), "Text zwischen Tags");
        assert!(word_at(&d, 4) && word_at(&d, 1) && !word_at(&d, 11));
    }

    #[test]
    fn overlapping_colour_values_are_dropped() {
        let sw = |r: Range<usize>| Swatch { range: r, color: Rgba::from_bytes([0, 0, 0, 255]), lsp: proto::Span::default() };
        let mut items = vec![sw(5..9), sw(0..3), sw(6..8), sw(9..12)];
        keep_disjoint(&mut items);
        assert_eq!(items.iter().map(|s| s.range.clone()).collect::<Vec<_>>(), vec![0..3, 5..9, 9..12], "sortiert, der erste Wert bleibt");
    }

    /// Ende zu Ende mit dem Ersatz-Server (`examples/fake_lsp.rs --extra`): Vorkommen und gekoppelte Bereiche nach der Ruhe
    /// des Cursors, Farbkästchen nach der Tipp-Pause, Tag-Namen gemeinsam, Formatieren beim Tippen und Farbwähler – jeweils
    /// als ein Rückgängig-Schritt. Ohne den Ersatz-Server übersprungen.
    #[test]
    fn highlights_tags_on_type_and_colours_work_end_to_end_with_the_fake_server() {
        use super::super::EditorPrefs;
        use crate::lsp::servers;
        let Some(exe) = crate::lsp::client::tests::fake_server_exe() else {
            eprintln!("fake_lsp fehlt – übersprungen");
            return;
        };
        let dir = crate::lsp::client::tests::temp_root().join(format!("pd-smart-extra-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let proj = dir.join("proj");
        std::fs::create_dir_all(proj.join(".git")).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[package]\n").unwrap();
        let file = proj.join("main.rs");
        let text0 = "<div></div>\ncolor: #ff8800;\n";
        std::fs::write(&file, text0).unwrap();
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let prefs = EditorPrefs::default();
        let mut settings = lsp::SmartSettings::default();
        settings.typing_pause_ms = 50;
        settings.on_type_formatting = true;
        let mut ed = EditorUi::default();
        ed.smart.test_resolve = Some(servers::Launch { program: exe.clone(), args: vec!["--extra".into()], found: exe, rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None });
        let id = ed.open_path(&file, false);
        ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&prefs);
        ed.set_doc_mode(id, Some(crate::editor::syntax::Mode::Smart));
        let root = lsp::trust::normalize(&proj);
        let t0 = Instant::now();
        while ed.smart.state_of(id) != State::NeedsTrust(root.clone()) {
            ed.smart_tick(&prefs, &settings, &data);
            assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", ed.smart.state_of(id));
            std::thread::sleep(Duration::from_millis(10));
        }
        ed.smart_trust(&root, &data).unwrap();
        let g = ed.panes.focused;
        let set_cursor = |ed: &mut EditorUi, at: usize| {
            let idx = ed.panes.groups[&g].active;
            let (Some(v), Some(e)) = ed.view_doc_mut(g, idx) else { panic!("Ansicht") };
            let d = e.doc.as_ref().unwrap();
            v.sync(d);
            v.sels = Some(d.new_selections(at));
        };
        let rev = |ed: &EditorUi| ed.docs[&id].doc.as_ref().unwrap().revision();
        // Cursor hinter `div` im Start-Tag
        set_cursor(&mut ed, 4);
        let t0 = Instant::now();
        loop {
            ed.smart_tick(&prefs, &settings, &data);
            let r = rev(&ed);
            if ed.extra_occurrences(id, r).is_some() && ed.smart.ext.linked.is_some() && ed.extra_swatches(id, r).is_some() {
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(10), "nichts angekommen: {:?} {:?}", ed.smart.state_of(id), ed.smart.ext.flags);
            std::thread::sleep(Duration::from_millis(20));
        }
        let r = rev(&ed);
        let occ = ed.extra_occurrences(id, r).unwrap();
        assert_eq!(occ.iter().map(|(a, k)| (a.clone(), *k)).collect::<Vec<_>>(), vec![(1..4, HighlightKind::Write), (7..10, HighlightKind::Read)]);
        let sw = ed.extra_swatches(id, r).unwrap();
        assert_eq!((sw.len(), sw[0].range.clone(), sw[0].color.bytes()), (1, 19..26, [255, 136, 0, 255]));
        assert_eq!(ed.extra_occurrences(id, r + 1), None, "gilt nur für den Stand, zu dem gefragt wurde");
        // Tag-Namen: ein `s` hinter `div` im Start-Tag ändert auch den End-Tag, ein Rückgängig-Schritt
        let len_before = ed.docs[&id].doc.as_ref().unwrap().len_chars();
        ed.with_doc_sels(id, |d, sels| ((d.type_text(sels, "s", EditOrigin::User)), true));
        ed.extra_after_edit(id, g, len_before, true, false);
        assert_eq!(ed.docs[&id].text().unwrap(), "<divs></divs>\ncolor: #ff8800;\n");
        let l = ed.smart.ext.linked.clone().expect("gekoppelte Bereiche bleiben");
        assert_eq!((l.ranges.clone(), l.name.as_str()), (vec![1..5, 8..12], "divs"));
        assert!(ed.docs.get_mut(&id).unwrap().undo_user());
        assert_eq!(ed.docs[&id].text().unwrap(), text0, "getipptes Zeichen und der End-Tag in einem Schritt zurück");
        // Eine Eingabe außerhalb der Bereiche koppelt nichts und verwirft den Zustand
        ed.smart.ext.linked = Some(Linked { doc: id, rev: rev(&ed), ranges: vec![1..4, 7..10], name: "div".into(), pattern: None });
        set_cursor(&mut ed, 11);
        let len_before = ed.docs[&id].doc.as_ref().unwrap().len_chars();
        ed.with_doc_sels(id, |d, sels| ((d.type_text(sels, "x", EditOrigin::User)), true));
        ed.extra_after_edit(id, g, len_before, true, false);
        assert!(ed.smart.ext.linked.is_none());
        assert_eq!(ed.docs[&id].text().unwrap(), "<div></div>x\ncolor: #ff8800;\n");
        assert!(ed.docs.get_mut(&id).unwrap().undo_user());
        // Formatieren beim Tippen: `}` am Zeilenende → der Server fügt zwei Leerzeichen am Anfang ein; ein Schritt
        set_cursor(&mut ed, 11);
        let len_before = ed.docs[&id].doc.as_ref().unwrap().len_chars();
        ed.with_doc_sels(id, |d, sels| ((d.type_text(sels, "}", EditOrigin::User)), true));
        ed.extra_after_edit(id, g, len_before, true, false);
        assert!(ed.smart.ext.on_type.is_some(), "angefragt");
        let t0 = Instant::now();
        while ed.docs[&id].text().unwrap() == "<div></div>}\ncolor: #ff8800;\n" {
            ed.smart_tick(&prefs, &settings, &data);
            assert!(t0.elapsed() < Duration::from_secs(10), "keine Antwort");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(ed.docs[&id].text().unwrap(), "  <div></div>}\ncolor: #ff8800;\n");
        assert!(ed.docs.get_mut(&id).unwrap().undo_user());
        assert_eq!(ed.docs[&id].text().unwrap(), text0, "das Zeichen und die Änderung des Servers in einem Schritt zurück");
        // Schalter aus: kein Anfrage nach `}`
        settings.on_type_formatting = false;
        ed.smart_tick(&prefs, &settings, &data);
        set_cursor(&mut ed, 11);
        let len_before = ed.docs[&id].doc.as_ref().unwrap().len_chars();
        ed.with_doc_sels(id, |d, sels| ((d.type_text(sels, "}", EditOrigin::User)), true));
        ed.extra_after_edit(id, g, len_before, true, false);
        assert!(ed.smart.ext.on_type.is_none());
        assert!(ed.docs.get_mut(&id).unwrap().undo_user());
        // Farbwähler: öffnen, Schreibweise des Servers abwarten, übernehmen, ein Rückgängig-Schritt
        let t0 = Instant::now();
        loop {
            ed.smart_tick(&prefs, &settings, &data);
            if ed.extra_swatches(id, rev(&ed)).is_some() {
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(10), "keine Farben");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(ed.color_open(g, 0, Pos2::new(10.0, 10.0)), None);
        assert!(ed.smart.ext.picker.is_some());
        let t0 = Instant::now();
        while ed.smart.ext.picker.as_ref().is_some_and(|p| p.presented.is_none()) {
            ed.smart_tick(&prefs, &settings, &data);
            assert!(t0.elapsed() < Duration::from_secs(10), "keine Schreibweise");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(ed.smart.ext.picker.as_ref().unwrap().presentations[0].label, "#00ff00");
        assert_eq!(ed.color_apply(0), None);
        assert!(ed.smart.ext.picker.is_none());
        assert_eq!(ed.docs[&id].text().unwrap(), "<div></div>\ncolor: #00ff00;\n");
        assert!(ed.docs.get_mut(&id).unwrap().undo_user());
        assert_eq!(ed.docs[&id].text().unwrap(), text0);
        // Ein Farbwähler schließt, sobald sich der Text ändert
        ed.smart_tick(&prefs, &settings, &data);
        let t0 = Instant::now();
        while ed.extra_swatches(id, rev(&ed)).is_none() {
            ed.smart_tick(&prefs, &settings, &data);
            assert!(t0.elapsed() < Duration::from_secs(10), "keine Farben");
            std::thread::sleep(Duration::from_millis(20));
        }
        ed.color_open(g, 0, Pos2::new(10.0, 10.0));
        set_cursor(&mut ed, 0);
        ed.with_doc_sels(id, |d, sels| ((d.type_text(sels, "y", EditOrigin::User)), true));
        ed.smart_tick(&prefs, &settings, &data);
        assert!(ed.smart.ext.picker.is_none(), "Text geändert: Farbwähler zu");
        ed.smart_revoke(&root, &data).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_flags_default_to_the_documented_values() {
        let s = lsp::SmartSettings::default();
        let f = Flags { highlight: s.document_highlight, linked: s.linked_editing, on_type: s.on_type_formatting, colors: s.color_preview };
        assert_eq!(f, Flags { highlight: true, linked: true, on_type: false, colors: true });
    }
}
