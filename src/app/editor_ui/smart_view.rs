//! Anfragen der Editor-Ansicht an den Sprachserver (3.12.0) je gezeigtem Dokument nach der Tipp-Pause: Faltbereiche
//! (#443), Code-Lens (#438; aufgelöst werden nur Lenses im sichtbaren Bereich, eine nach der anderen), Inlay-Hinweise
//! (#441; nur für den sichtbaren Bereich), semantische Tokens (#442; mit Änderungslisten, über 1 MB nur der sichtbare
//! Bereich). Antworten gelten nur für den Stand, zu dem gefragt wurde; eine Anfrage, die der Server nie beantwortet
//! (abgelöst), wird neu gestellt. Nichts davon ändert Text.

use super::EditorUi;
use super::smart::State;
use crate::editor::fold::{self, FoldKind, FoldRange};
use crate::lsp::{self, client::Feature, client::Reply, features::FeatureKind};
use crate::lsp::view_features::{CodeLens, LensKind};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Instant;
use super::smart_marks::{InlayEntry, Inlays, ModBits, SemMap, SemSpan};
use crate::lsp::view_features::{InlayHint, SemTokens};

/// Ab dieser Größe fragt Paneldeck semantische Tokens nur für den sichtbaren Bereich (#442).
const SEM_RANGE_BYTES: usize = 1024 * 1024;
/// Zusätzliche Zeilen über und unter dem sichtbaren Bereich (Hinweise, Tokens im Bereich).
const MARGIN_LINES: usize = 60;

/// Inlay-Hinweise eines Dokuments.
#[derive(Default)]
struct DocInlay {
    rev: u64,
    hints: Vec<InlayHint>,
    starts: Vec<usize>,
    enc: lsp::proto::Encoding,
    shown: Arc<Inlays>,
    shown_key: Option<(u64, bool, bool)>,
}

/// Semantische Tokens eines Dokuments.
#[derive(Default)]
struct DocSem {
    /// Rohdaten und Kennung der letzten vollständigen Antwort (für Änderungslisten).
    data: Vec<u32>,
    result_id: Option<String>,
    /// Stand der Bereiche (wandern mit Änderungen mit): (Anfang, Ende, Darstellung, veraltet).
    rev: u64,
    spans: Vec<(usize, usize, Option<super::smart_marks::SemStyle>, bool)>,
    shown: Arc<SemMap>,
    shown_rev: Option<u64>,
}

/// Eine Code-Lens zum Zeigen: Titel, Art, Stelle (Zeichen, Anfang des Bereichs).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LensEntry {
    pub title: String,
    pub kind: LensKind,
    pub at: usize,
}

/// Code-Lenses je Zeile (Zeile des Symbols; die Lens steht als eigene Zeile darüber).
pub(crate) type LensMap = BTreeMap<usize, Vec<LensEntry>>;

/// Code-Lenses eines Dokuments.
#[derive(Default)]
struct DocLens {
    /// Stand, zu dem `starts` gehören (wandern mit Änderungen mit).
    rev: u64,
    items: Vec<CodeLens>,
    starts: Vec<usize>,
    /// Zeilen → Lenses zum Zeichnen (nur aufgelöste mit bekannter Art).
    shown: Arc<LensMap>,
    shown_rev: Option<u64>,
    /// Offene Auflösung: (Ticket, Server, Index, Stand der Liste).
    resolving: Option<(u64, lsp::Key, usize, u64)>,
    /// Bei der Auflösung gescheitert (nicht noch einmal).
    failed: std::collections::HashSet<usize>,
}

/// Offene Anfrage: Ticket, Server, Dokument, Stand.
#[derive(Clone)]
struct Req {
    ticket: u64,
    key: lsp::Key,
    doc: u64,
    rev: u64,
}

/// Stand einer Anfrageart je Dokument.
#[derive(Default)]
struct Track {
    req: Option<Req>,
    /// Stand, zu dem zuletzt gefragt wurde (nicht noch einmal fragen).
    asked: Option<u64>,
    /// Gefragte Zeilen (Anfragen für einen Bereich): neu fragen, wenn der sichtbare Bereich hinausläuft.
    lines: Option<(usize, usize)>,
}

/// Welche Anfrage (je Art eine Tabelle).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Which {
    Folds,
    Lens,
    Inlay,
    Sem,
}

impl Which {
    const ALL: [Which; 4] = [Which::Folds, Which::Lens, Which::Inlay, Which::Sem];

    fn kind(self) -> FeatureKind {
        match self {
            Which::Folds => FeatureKind::FoldingRange,
            Which::Lens => FeatureKind::CodeLens,
            Which::Inlay => FeatureKind::InlayHint,
            Which::Sem => FeatureKind::SemanticFull,
        }
    }
}

#[derive(Default)]
pub(crate) struct ViewReqs {
    folds: HashMap<u64, Track>,
    lens_req: HashMap<u64, Track>,
    lens: HashMap<u64, DocLens>,
    inlay_req: HashMap<u64, Track>,
    inlay: HashMap<u64, DocInlay>,
    sem_req: HashMap<u64, Track>,
    sem: HashMap<u64, DocSem>,
    /// Sichtbare Zeilen je Dokument im letzten Bild (erste, letzte) – nur dort wird aufgelöst.
    pub visible: HashMap<u64, (usize, usize)>,
}

impl ViewReqs {
    fn table(&mut self, w: Which) -> &mut HashMap<u64, Track> {
        match w {
            Which::Folds => &mut self.folds,
            Which::Lens => &mut self.lens_req,
            Which::Inlay => &mut self.inlay_req,
            Which::Sem => &mut self.sem_req,
        }
    }
}

impl EditorUi {
    /// Liefert der Sprachserver dieses Dokuments Faltbereiche (#443)? Dann warten gespeicherte Falten auf seine Bereiche.
    pub(super) fn fold_server_expected(&self, doc: u64) -> bool {
        matches!(self.smart.state_of(doc), State::Running(_))
            && self.smart_doc_info(doc).is_some_and(|(key, ..)| self.smart.servers.entries.get(&key).and_then(|e| e.client.as_ref()).is_some_and(|c| c.supports(FeatureKind::FoldingRange)))
    }

    /// Je Bild (aus [`EditorUi::smart_tick`]): Anfragen stellen und veraltete verwerfen. Liefert, ob bald neu gezeichnet
    /// werden soll.
    pub(super) fn view_tick(&mut self, prefs: &super::EditorPrefs, settings: &lsp::SmartSettings, now: Instant) -> bool {
        let pause = settings.typing_pause();
        let mut shown: Vec<u64> = self.panes.groups.values().filter_map(|g| g.active_tab()).filter(|t| t.diff.is_none()).map(|t| t.doc).collect();
        shown.sort_unstable();
        shown.dedup();
        let mut busy = false;
        for w in Which::ALL {
            let on = match w {
                Which::Folds => prefs.folding,
                Which::Lens => settings.code_lens,
                Which::Inlay => settings.inlay_hints && (settings.inlay_types || settings.inlay_params),
                Which::Sem => settings.semantic_colors,
            };
            // Nicht (mehr) gezeigt, kein Smart-Modus oder ausgeschaltet: Anfrage abbrechen, Zustand weg.
            let all: Vec<(u64, Option<Req>)> = self.smart.view.table(w).iter().map(|(d, t)| (*d, t.req.clone())).collect();
            let gone: Vec<(u64, Option<Req>)> = all.into_iter().filter(|(d, _)| !on || !shown.contains(d) || !matches!(self.smart.state_of(*d), State::Running(_))).collect();
            for (d, r) in gone {
                if let Some(r) = r
                    && let Some(c) = self.smart.servers.client(&r.key)
                {
                    c.cancel_ticket(r.ticket);
                }
                self.smart.view.table(w).remove(&d);
                if w == Which::Folds
                    && let Some(e) = self.docs.get_mut(&d)
                    && let Some(doc) = e.doc.as_ref()
                    && e.folds.has_server()
                    && !matches!(self.smart.state_of(d), State::Running(_))
                {
                    // Server weg: zurück zu den Bereichen aus dem Text.
                    let rev = doc.revision();
                    e.folds.set_server(doc, rev, None);
                }
                if w == Which::Lens
                    && let Some(l) = self.smart.view.lens.remove(&d)
                    && let Some((t, key, ..)) = l.resolving
                    && let Some(c) = self.smart.servers.client(&key)
                {
                    c.cancel_ticket(t);
                }
                if w == Which::Inlay {
                    self.smart.view.inlay.remove(&d);
                }
                if w == Which::Sem {
                    self.smart.view.sem.remove(&d);
                }
            }
            if !on {
                match w {
                    Which::Inlay => self.smart.view.inlay.clear(),
                    Which::Sem => self.smart.view.sem.clear(),
                    _ => {}
                }
                continue;
            }
            for &doc in &shown {
                // Farben des Servers aus für diese Sprache (#442)
                if w == Which::Sem && self.smart_doc_info(doc).is_some_and(|(key, ..)| settings.semantic_off.iter().any(|l| l.eq_ignore_ascii_case(&key.0))) {
                    self.smart.view.sem.remove(&doc);
                    continue;
                }
                busy |= self.view_ask(w, doc, now, pause);
            }
        }
        if settings.code_lens {
            busy |= self.lens_resolve_tick(&shown);
        } else {
            self.smart.view.lens.clear();
        }
        let docs = &self.docs;
        for w in Which::ALL {
            self.smart.view.table(w).retain(|id, _| docs.contains_key(id));
        }
        self.smart.view.lens.retain(|id, _| docs.contains_key(id));
        self.smart.view.inlay.retain(|id, _| docs.contains_key(id));
        self.smart.view.sem.retain(|id, _| docs.contains_key(id));
        self.smart.view.visible.retain(|id, _| shown.contains(id));
        busy
    }

    fn view_ask(&mut self, w: Which, doc: u64, now: Instant, pause: std::time::Duration) -> bool {
        if !matches!(self.smart.state_of(doc), State::Running(_)) {
            return false;
        }
        let Some((rev, bytes, n_lines)) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| (d.revision(), d.len_bytes(), d.len_lines())) else { return false };
        let Some((key, uri, _, sent)) = self.smart_doc_info(doc) else { return false };
        // Bereich: Hinweise immer, Tokens über 1 MB – erst wenn das Bild seine Zeilen kennt.
        let ranged = w == Which::Inlay || (w == Which::Sem && bytes > SEM_RANGE_BYTES);
        let vis = self.smart.view.visible.get(&doc).copied();
        if ranged && vis.is_none() {
            return false;
        }
        let want = vis.map(|(a, b)| (a.saturating_sub(MARGIN_LINES), (b + MARGIN_LINES).min(n_lines.saturating_sub(1))));
        let lost = self.smart.view.table(w).get(&doc).and_then(|t| t.req.clone()).filter(|q| self.smart.servers.client(&key).is_none_or(|c| !c.expects(q.ticket)));
        if lost.is_some()
            && let Some(t) = self.smart.view.table(w).get_mut(&doc)
        {
            t.req = None;
            t.asked = None;
        }
        let t = self.smart.view.table(w).entry(doc).or_default();
        if t.req.is_some() {
            return true;
        }
        let (t_asked, t_lines) = (t.asked, t.lines);
        // Eine neue Anfrage derselben Art bricht die offene ab (`Client::feature`): je Art nur ein Dokument zugleich.
        if self.smart.view.table(w).values().any(|t| t.req.is_some()) {
            return true;
        }
        let covered = !ranged || t_lines.zip(vis).is_some_and(|((a, b), (va, vb))| a <= va && vb <= b);
        if t_asked == Some(rev) && covered {
            return false;
        }
        if sent != rev {
            return true;
        }
        // Nach der Tipp-Pause (beim Öffnen sofort).
        if let Some(at) = self.smart_edited_at(doc)
            && now.duration_since(at) < pause
        {
            return true;
        }
        let Some(c) = self.smart.servers.client(&key) else { return false };
        if !c.supports(w.kind()) {
            return false;
        }
        let ticket = self.smart_ticket();
        let Some(c) = self.smart.servers.client(&key) else { return false };
        let span = want.map(|(a, b)| lsp::proto::Span { start: lsp::proto::Pos { line: a as u32, character: 0 }, end: lsp::proto::Pos { line: b as u32 + 1, character: 0 } });
        let ok = match w {
            Which::Folds => c.folding_ranges(&uri, ticket),
            Which::Lens => c.code_lens(&uri, ticket),
            Which::Inlay => match span {
                Some(sp) => c.inlay_hints(&uri, sp, ticket),
                None => false,
            },
            Which::Sem => {
                if ranged && !c.supports(FeatureKind::SemanticRange) {
                    false
                } else {
                    let prev = if ranged { None } else { self.smart.view.sem.get(&doc).and_then(|x| x.result_id.clone()) };
                    let Some(c) = self.smart.servers.client(&key) else { return false };
                    c.semantic_tokens(&uri, prev.as_deref(), if ranged { span } else { None }, ticket)
                }
            }
        };
        let t = self.smart.view.table(w).entry(doc).or_default();
        t.asked = Some(rev);
        t.lines = if ranged { want } else { None };
        if ok {
            t.req = Some(Req { ticket, key, doc, rev });
        }
        ok
    }

    /// Antwort einsortieren (aus [`EditorUi::smart_tick`]); `false` = gehört nicht hierher.
    pub(super) fn view_reply(&mut self, r: &Reply) -> bool {
        let ticket = match r {
            Reply::Feature { ticket, .. } | Reply::Failed { ticket, .. } => *ticket,
            _ => return false,
        };
        let result = match r {
            Reply::Feature { result, .. } => Some(result),
            _ => None,
        };
        // Auflösung einer Code-Lens
        if let Some(doc) = self.smart.view.lens.iter().find(|(_, l)| l.resolving.as_ref().is_some_and(|q| q.0 == ticket)).map(|(d, _)| *d) {
            let Some(l) = self.smart.view.lens.get_mut(&doc) else { return true };
            let Some((_, _, idx, rev)) = l.resolving.take() else { return true };
            match result {
                Some(Feature::CodeLensResolved(Some(res))) if rev == l.rev && idx < l.items.len() => {
                    let range = l.items[idx].range;
                    l.items[idx] = CodeLens { range, ..res.clone() };
                    l.shown_rev = None;
                }
                _ => {
                    l.failed.insert(idx);
                }
            }
            return true;
        }
        for w in Which::ALL {
            let Some(doc) = self.smart.view.table(w).iter().find(|(_, t)| t.req.as_ref().is_some_and(|q| q.ticket == ticket)).map(|(d, _)| *d) else { continue };
            let q = self.smart.view.table(w).get_mut(&doc).and_then(|t| t.req.take()).expect("geprüft");
            match (w, result) {
                (Which::Folds, Some(Feature::FoldingRanges(list))) => self.take_folds(&q, list),
                (Which::Lens, Some(Feature::CodeLens(list))) => self.take_lens(&q, list),
                (Which::Lens, _) => {}
                (Which::Inlay, Some(Feature::InlayHints(list))) => self.take_inlays(&q, list),
                (Which::Inlay, _) => {}
                (Which::Sem, Some(Feature::SemTokens(Some(t)))) => self.take_sem(&q, t),
                (Which::Sem, _) => {
                    // Unlesbar oder Fehler: nächstes Mal vollständig fragen.
                    if let Some(x) = self.smart.view.sem.get_mut(&q.doc) {
                        x.result_id = None;
                    }
                }
                // Fehler: Bereiche aus dem Text (gespeicherte Falten warten nicht weiter).
                (Which::Folds, _) => {
                    if let Some(e) = self.docs.get_mut(&q.doc)
                        && let Some(d) = e.doc.as_ref()
                    {
                        e.folds.set_server(d, q.rev, None);
                    }
                }
            }
            return true;
        }
        false
    }

    fn take_inlays(&mut self, q: &Req, list: &[InlayHint]) {
        let Some(enc) = self.smart_doc_encoding(q.doc) else { return };
        let Some(d) = self.docs.get(&q.doc).and_then(|e| e.doc.as_ref()) else { return };
        if d.revision() != q.rev {
            return;
        }
        let starts: Vec<usize> = list.iter().map(|h| super::smart::span_to_chars(d, lsp::proto::Span { start: h.pos, end: h.pos }, enc).start).collect();
        self.smart.view.inlay.insert(q.doc, DocInlay { rev: q.rev, hints: list.to_vec(), starts, enc, ..Default::default() });
    }

    fn take_sem(&mut self, q: &Req, t: &SemTokens) {
        let Some(enc) = self.smart_doc_encoding(q.doc) else { return };
        let Some((key, ..)) = self.smart_doc_info(q.doc) else { return };
        let Some((types, mods)) = self.smart.servers.client(&key).map(|c| (c.caps.sem_types.clone(), c.caps.sem_mods.clone())) else { return };
        let entry = self.smart.view.sem.entry(q.doc).or_default();
        // Rohdaten nachführen (auch wenn der Text inzwischen weiter ist: die nächste Änderungsliste baut darauf auf).
        let data = match (&t.data, &t.edits) {
            (Some(d), _) => d.clone(),
            (None, Some(e)) => match lsp::view_features::apply_sem_edits(&entry.data, e) {
                Some(d) => d,
                None => {
                    entry.result_id = None;
                    return;
                }
            },
            _ => return,
        };
        let ranged = q.rev != 0 && self.smart.view.sem_req.get(&q.doc).is_some_and(|t| t.lines.is_some());
        let entry = self.smart.view.sem.entry(q.doc).or_default();
        entry.result_id = if ranged { None } else { t.result_id.clone() };
        entry.data = if ranged { Vec::new() } else { data.clone() };
        let Some(d) = self.docs.get(&q.doc).and_then(|e| e.doc.as_ref()) else { return };
        if d.revision() != q.rev {
            return;
        }
        let bits = ModBits::from_legend(&mods);
        let n = d.len_lines();
        let mut spans = Vec::new();
        for tok in lsp::view_features::decode_sem(&data) {
            if tok.line as usize >= n || tok.len == 0 {
                continue;
            }
            let kind = types.get(tok.kind as usize).and_then(|k| super::smart_marks::sem_style(k));
            let style = bits.style(kind, tok.mods);
            let deprecated = bits.deprecated != 0 && tok.mods & bits.deprecated != 0;
            if style.is_none() && !deprecated {
                continue;
            }
            let sp = lsp::proto::Span { start: lsp::proto::Pos { line: tok.line, character: tok.start }, end: lsp::proto::Pos { line: tok.line, character: tok.start.saturating_add(tok.len) } };
            let r = super::smart::span_to_chars(d, sp, enc);
            if r.end > r.start {
                spans.push((r.start, r.end, style, deprecated));
            }
        }
        let entry = self.smart.view.sem.entry(q.doc).or_default();
        entry.rev = q.rev;
        entry.spans = spans;
        entry.shown_rev = None;
    }

    /// Inlay-Hinweise zum Zeichnen (#441): je Zeile, mit dem Text mitgewandert; ohne sehr lange Zeilen.
    pub(super) fn view_inlays(&mut self, doc: u64, types: bool, params: bool) -> Option<Arc<Inlays>> {
        let d = self.docs.get(&doc)?.doc.as_ref()?;
        let l = self.smart.view.inlay.get_mut(&doc)?;
        let now = d.revision();
        if l.rev != now {
            if !d.map_positions(l.rev, &mut l.starts, crate::editor::Assoc::After) {
                self.smart.view.inlay.remove(&doc);
                return None;
            }
            l.rev = now;
        }
        if l.shown_key != Some((now, types, params)) {
            let len = d.len_chars();
            let mut m = Inlays { enc: l.enc, ..Default::default() };
            for (i, h) in l.hints.iter().enumerate() {
                let on = match h.kind {
                    Some(2) => params,
                    _ => types,
                };
                if !on {
                    continue;
                }
                let at = l.starts[i].min(len);
                let line = d.char_to_line(at);
                if d.line_len(line) >= super::text::LONG_LINE {
                    continue;
                }
                let text = super::smart_marks::inlay_text(&h.label, h.pad_left, h.pad_right);
                let width = text.chars().count();
                m.lines.entry(line).or_default().push(InlayEntry { col: at - d.line_to_char(line), text, width, tooltip: h.tooltip.clone(), target: h.target.clone() });
            }
            for v in m.lines.values_mut() {
                v.sort_by_key(|h| h.col);
            }
            l.shown = Arc::new(m);
            l.shown_key = Some((now, types, params));
        }
        (!l.shown.lines.is_empty()).then(|| l.shown.clone())
    }

    /// Farben des Servers zum Zeichnen (#442): je Zeile, mit dem Text mitgewandert.
    pub(super) fn view_sem(&mut self, doc: u64) -> Option<Arc<SemMap>> {
        let d = self.docs.get(&doc)?.doc.as_ref()?;
        let l = self.smart.view.sem.get_mut(&doc)?;
        let now = d.revision();
        if l.rev != now && !l.spans.is_empty() {
            let mut pos: Vec<usize> = l.spans.iter().flat_map(|s| [s.0, s.1]).collect();
            if !d.map_positions(l.rev, &mut pos, crate::editor::Assoc::After) {
                l.spans.clear();
                l.shown_rev = None;
                return None;
            }
            for (i, s) in l.spans.iter_mut().enumerate() {
                s.0 = pos[2 * i];
                s.1 = pos[2 * i + 1];
            }
            l.spans.retain(|s| s.1 > s.0);
            l.rev = now;
            l.shown_rev = None;
        }
        if l.shown_rev != Some(now) {
            let len = d.len_chars();
            let mut m = SemMap::new();
            for &(a, b, style, deprecated) in &l.spans {
                let a = a.min(len);
                let line = d.char_to_line(a);
                let ls = d.line_to_char(line);
                let end = b.min(ls + d.line_len(line));
                if end > a {
                    m.entry(line).or_default().push(SemSpan { start: a - ls, end: end - ls, style, deprecated });
                }
            }
            for v in m.values_mut() {
                v.sort_by_key(|s| s.start);
                // Überlappungen weg (der frühere Bereich gewinnt)
                let mut last = 0usize;
                v.retain_mut(|s| {
                    s.start = s.start.max(last);
                    if s.end <= s.start {
                        return false;
                    }
                    last = s.end;
                    true
                });
            }
            l.shown = Arc::new(m);
            l.shown_rev = Some(now);
        }
        (!l.shown.is_empty()).then(|| l.shown.clone())
    }

    fn take_lens(&mut self, q: &Req, list: &[CodeLens]) {
        let Some(enc) = self.smart_doc_encoding(q.doc) else { return };
        let Some(d) = self.docs.get(&q.doc).and_then(|e| e.doc.as_ref()) else { return };
        if d.revision() != q.rev {
            return;
        }
        let starts: Vec<usize> = list.iter().map(|l| super::smart::span_to_chars(d, l.range, enc).start).collect();
        if let Some(old) = self.smart.view.lens.get(&q.doc)
            && let Some((t, key, ..)) = old.resolving.clone()
            && let Some(c) = self.smart.servers.client(&key)
        {
            c.cancel_ticket(t);
        }
        self.smart.view.lens.insert(q.doc, DocLens { rev: q.rev, items: list.to_vec(), starts, ..Default::default() });
    }

    /// Je Bild: eine Lens im sichtbaren Bereich auflösen (eine nach der anderen; Befehle werden nie ausgeführt).
    fn lens_resolve_tick(&mut self, shown: &[u64]) -> bool {
        let mut busy = false;
        for &doc in shown {
            let Some((lo, hi)) = self.smart.view.visible.get(&doc).copied() else { continue };
            let Some(l) = self.smart.view.lens.get(&doc) else { continue };
            if l.resolving.is_some() {
                busy = true;
                continue;
            }
            let Some(d) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()) else { continue };
            // Nur zum Stand der Liste (sonst passt die Lens nicht mehr zum Text des Servers).
            if d.revision() != l.rev {
                continue;
            }
            let len = d.len_chars();
            let next = l.items.iter().enumerate().find(|(i, it)| it.raw.is_some() && !l.failed.contains(i) && {
                let line = d.char_to_line(l.starts[*i].min(len));
                line + 1 >= lo && line <= hi + 1
            });
            let Some((idx, it)) = next else { continue };
            let raw = it.raw.clone().unwrap_or_default();
            let Some((key, uri, _, _)) = self.smart_doc_info(doc) else { continue };
            let ticket = self.smart_ticket();
            let Some(c) = self.smart.servers.client(&key) else { continue };
            if !c.supports(FeatureKind::CodeLensResolve) {
                // Ohne Auflösung bleiben Lenses ohne Befehl unsichtbar.
                if let Some(l) = self.smart.view.lens.get_mut(&doc) {
                    l.failed.extend(0..l.items.len());
                }
                continue;
            }
            let ok = c.code_lens_resolve(&uri, &raw, ticket);
            if let Some(l) = self.smart.view.lens.get_mut(&doc) {
                if ok {
                    let rev = l.rev;
                    l.resolving = Some((ticket, key, idx, rev));
                    busy = true;
                } else {
                    l.failed.insert(idx);
                }
            }
        }
        busy
    }

    /// Code-Lenses zum Zeichnen (#438): je Zeile, mit dem Text mitgewandert.
    pub(super) fn view_lens(&mut self, doc: u64) -> Option<Arc<LensMap>> {
        let d = self.docs.get(&doc)?.doc.as_ref()?;
        let l = self.smart.view.lens.get_mut(&doc)?;
        let now = d.revision();
        if l.rev != now {
            // Stellen mitnehmen; reicht das Protokoll nicht, gelten sie nicht mehr.
            if !d.map_positions(l.rev, &mut l.starts, crate::editor::Assoc::After) {
                self.smart.view.lens.remove(&doc);
                return None;
            }
            l.rev = now;
            l.resolving = None;
            l.shown_rev = None;
        }
        if l.shown_rev != Some(now) {
            let len = d.len_chars();
            let mut m = LensMap::new();
            for (i, it) in l.items.iter().enumerate() {
                if let (Some(t), Some(k)) = (&it.title, it.kind) {
                    let at = l.starts[i].min(len);
                    m.entry(d.char_to_line(at)).or_default().push(LensEntry { title: t.clone(), kind: k, at });
                }
            }
            l.shown = Arc::new(m);
            l.shown_rev = Some(now);
        }
        (!l.shown.is_empty()).then(|| l.shown.clone())
    }

    fn take_folds(&mut self, q: &Req, list: &[lsp::view_features::FoldingRange]) {
        let Some(e) = self.docs.get_mut(&q.doc) else { return };
        let Some(d) = e.doc.as_ref() else { return };
        let ranges: Vec<FoldRange> = list
            .iter()
            .map(|r| FoldRange { start: r.start_line as usize, end: r.end_line as usize, kind: FoldKind::from_lsp(r.kind.as_deref()), text: r.collapsed_text.as_deref().and_then(fold::clean_collapsed_text) })
            .collect();
        // Leere Antwort: Bereiche aus dem Text (manche Server liefern für einzelne Dateien nichts).
        let ranges = (!ranges.is_empty()).then_some(ranges);
        e.folds.set_server(d, q.rev, ranges);
    }
}
