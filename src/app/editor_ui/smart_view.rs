//! Anfragen der Editor-Ansicht an den Sprachserver (3.13.0) je gezeigtem Dokument nach der Tipp-Pause: Faltbereiche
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
use std::time::{Duration, Instant};
use super::smart_marks::{InlayEntry, Inlays, ModBits, SemMap, SemSpan};
use crate::lsp::view_features::{InlayHint, SemTokens};

/// Ab dieser Größe fragt Paneldeck semantische Tokens nur für den sichtbaren Bereich (#442).
const SEM_RANGE_BYTES: usize = 1024 * 1024;
/// Zusätzliche Zeilen über und unter dem sichtbaren Bereich (Hinweise, Tokens im Bereich).
const MARGIN_LINES: usize = 60;
/// Mindestabstand zwischen zwei Anfragen zum selben Stand, wenn der Server um neues Fragen bittet (`…/refresh`); bittet
/// er danach gleich wieder, verdoppelt sich der Abstand bis [`REFRESH_MAX`].
const REFRESH_EVERY: Duration = Duration::from_secs(2);
const REFRESH_MAX: Duration = Duration::from_secs(30);
/// Nach so langer Zeit wird nach einem Fehler (oder einer Antwort, während der Server noch arbeitete) einmal nachgefragt.
const RECHECK_AFTER: Duration = Duration::from_secs(2);
/// So lange warten gemerkte Falten auf einen Server, der gesucht wird oder startet.
const FOLD_WAIT: Duration = Duration::from_secs(10);

/// Abstand nach der `n`-ten Bitte in Folge.
fn refresh_wait(n: u32) -> Duration {
    (REFRESH_EVERY * (1 << n.min(4))).min(REFRESH_MAX)
}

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
    /// Stand, zu dem der Server die Liste geliefert hat: nur zu ihm wird aufgelöst.
    list_rev: u64,
    items: Vec<CodeLens>,
    starts: Vec<usize>,
    /// Je Eintrag Titel und Art der vorigen Liste an derselben Stelle: gezeigt, bis er aufgelöst (oder gescheitert) ist.
    carry: Vec<Option<(String, LensKind)>>,
    /// Zeilen → Lenses zum Zeichnen (nur aufgelöste mit bekannter Art).
    shown: Arc<LensMap>,
    shown_rev: Option<u64>,
    /// Offene Auflösung: (Ticket, Server, Index, Stand der Liste).
    resolving: Option<(u64, lsp::Key, usize, u64)>,
    /// Bei der Auflösung gescheitert (nicht noch einmal).
    failed: std::collections::HashSet<usize>,
}

impl DocLens {
    /// Titel und Art des Eintrags `i` zum Zeigen: die eigenen, solange er nicht aufgelöst ist die der vorigen Liste.
    fn title(&self, i: usize) -> Option<(String, LensKind)> {
        let it = &self.items[i];
        match (&it.title, it.kind) {
            (Some(t), Some(k)) => Some((t.clone(), k)),
            (None, _) if it.raw.is_some() && !self.failed.contains(&i) => self.carry.get(i).cloned().flatten(),
            _ => None,
        }
    }
}

/// Stelle je Lens: Zeile und die wievielte Lens dieser Zeile.
fn lens_places(d: &crate::editor::Document, starts: &[usize]) -> Vec<(usize, usize)> {
    let len = d.len_chars();
    let mut seen: HashMap<usize, usize> = HashMap::new();
    starts
        .iter()
        .map(|s| {
            let line = d.char_to_line((*s).min(len));
            let n = seen.entry(line).or_default();
            *n += 1;
            (line, *n - 1)
        })
        .collect()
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
    /// Bitten des Servers um neues Fragen ([`lsp::client::Client::refreshes`]) bei der letzten Anfrage.
    refreshes: u64,
    /// Letzte Anfrage bzw. Antwort (Abstand) und Zahl der Bitten in Folge.
    at: Option<Instant>,
    burst: u32,
    /// Lauf des Servers ([`lsp::client::Client::id`]), der gefragt wurde.
    client: Option<u64>,
    /// Einmal nachfragen (Zeitpunkt); `again` = die letzte Anfrage war schon die Nachfrage.
    recheck: Option<Instant>,
    again: bool,
}

/// Warum gefragt wird.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    /// Neuer Stand oder anderer Bereich.
    New,
    /// Der Server hat darum gebeten.
    Refresh,
    /// Nachfrage nach einem Fehler.
    Recheck,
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
    /// Seit wann gemerkte Falten auf den Server warten.
    fold_wait: HashMap<u64, Instant>,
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
    /// Kommen vom Sprachserver dieses Dokuments noch Faltbereiche (#443)? Dann warten gespeicherte Falten darauf – auch,
    /// solange er gesucht wird oder startet, aber höchstens [`FOLD_WAIT`]. Danach kommen sie aus dem Text; was dort keinen
    /// Bereich hat, bleibt gemerkt, bis der Server antwortet oder feststeht, dass keiner kommt.
    pub(super) fn fold_server_expected(&mut self, doc: u64, prefs: &super::EditorPrefs) -> bool {
        let smart = self.docs.get_mut(&doc).is_some_and(|e| e.mode(prefs) == crate::editor::syntax::Mode::Smart);
        let open = smart
            && match self.smart.state_of(doc) {
                // `Off` trotz Smart-Modus: `smart_tick` hat das Dokument noch nicht gesehen.
                State::Off | State::Resolving => true,
                State::Running(key) => self.smart.servers.client(&key).is_none_or(|c| match c.state {
                    lsp::client::State::Starting => true,
                    _ => c.supports(FeatureKind::FoldingRange),
                }),
                _ => false,
            };
        if !open {
            self.smart.view.fold_wait.remove(&doc);
        }
        let late = open && self.smart.view.fold_wait.entry(doc).or_insert_with(Instant::now).elapsed() >= FOLD_WAIT;
        if let Some(e) = self.docs.get_mut(&doc) {
            e.folds.late_server = late;
        }
        open && !late
    }

    /// Je Bild (aus [`EditorUi::smart_tick`]): Anfragen stellen und veraltete verwerfen. Liefert, ob bald neu gezeichnet
    /// werden soll.
    pub(super) fn view_tick(&mut self, prefs: &super::EditorPrefs, settings: &lsp::SmartSettings, now: Instant) -> bool {
        let pause = settings.typing_pause();
        let mut shown: Vec<u64> = self.panes.groups.values().filter_map(|g| g.active_tab()).filter(|t| t.diff.is_none()).map(|t| t.doc).collect();
        shown.sort_unstable();
        shown.dedup();
        let mut busy = false;
        // `Resolving` (der Server wird gerade gesucht, z. B. vor einem Neustart) räumt nichts ab: das Gezeigte wandert mit.
        let gone_state = |s: &State| !matches!(s, State::Running(_) | State::Resolving);
        // Server weg (angehalten, abgestürzt, Smart-Modus aus): zurück zu den Bereichen aus dem Text – in allen Dokumenten,
        // auch in verdeckten Reitern (Review 3.13.0).
        for (id, e) in self.docs.iter_mut() {
            if e.folds.has_server()
                && gone_state(&self.smart.state_of(*id))
                && let Some(doc) = e.doc.as_ref()
            {
                e.folds.set_server(doc, doc.revision(), None);
            }
        }
        for w in Which::ALL {
            let on = match w {
                Which::Folds => prefs.folding,
                Which::Lens => settings.code_lens,
                Which::Inlay => settings.inlay_hints && (settings.inlay_types || settings.inlay_params),
                Which::Sem => settings.semantic_colors,
            };
            // Nicht (mehr) gezeigt, kein Smart-Modus oder ausgeschaltet: Anfrage abbrechen, Zustand weg.
            let all: Vec<(u64, Option<Req>)> = self.smart.view.table(w).iter().map(|(d, t)| (*d, t.req.clone())).collect();
            let gone: Vec<(u64, Option<Req>)> = all.into_iter().filter(|(d, _)| !on || !shown.contains(d) || gone_state(&self.smart.state_of(*d))).collect();
            for (d, r) in gone {
                if let Some(r) = r
                    && let Some(c) = self.smart.servers.client(&r.key)
                {
                    c.cancel_ticket(r.ticket);
                }
                self.smart.view.table(w).remove(&d);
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
                if w == Which::Sem && !settings.semantic_off.is_empty() && self.docs.get_mut(&doc).and_then(|e| e.language(prefs)).is_some_and(|lang| settings.semantic_off.iter().any(|l| crate::editor::syntax::languages::name_means(l, &lang))) {
                    self.smart.view.sem.remove(&doc);
                    // Wieder erlaubt: neu fragen.
                    self.smart.view.sem_req.remove(&doc);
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
        self.smart.view.fold_wait.retain(|id, _| docs.contains_key(id));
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
        // Der Server ist neu gestartet (gleicher Schlüssel): von vorn fragen; Gezeigtes bleibt bis zur Antwort, aber Kennungen
        // und Lenses des alten Laufs gelten beim neuen nicht.
        let client = self.smart.servers.client(&key).map(|c| c.id);
        if let Some(t) = self.smart.view.table(w).get_mut(&doc).filter(|t| t.client.is_some() && t.client != client) {
            *t = Track::default();
            match w {
                Which::Sem => {
                    if let Some(x) = self.smart.view.sem.get_mut(&doc) {
                        x.result_id = None;
                    }
                }
                Which::Lens => {
                    if let Some(l) = self.smart.view.lens.get_mut(&doc) {
                        l.list_rev = u64::MAX;
                        l.resolving = None;
                    }
                }
                _ => {}
            }
        }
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
        // Zum selben Stand nur noch einmal, wenn der Server darum bittet oder die letzte Antwort nichts taugte. Bis dahin
        // bleibt das Gezeigte stehen; ein eigenes Neuzeichnen braucht das nicht (bei laufendem Server alle 250 ms).
        let why = if t_asked == Some(rev) && covered {
            let Some(why) = self.view_again(w, doc, &key, now) else { return false };
            why
        } else {
            Why::New
        };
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
        let refreshes = self.smart.servers.client(&key).map_or(0, |c| c.refreshes(w.kind()));
        let t = self.smart.view.table(w).entry(doc).or_default();
        t.burst = match (why, t.at) {
            (Why::New, _) if t.asked != Some(rev) => 0,
            (Why::Refresh, Some(at)) if now.saturating_duration_since(at) < refresh_wait(t.burst) * 2 => t.burst + 1,
            (Why::Refresh, _) => 0,
            _ => t.burst,
        };
        t.client = client;
        t.refreshes = refreshes;
        t.at = Some(now);
        t.again = why == Why::Recheck;
        t.recheck = None;
        t.asked = Some(rev);
        t.lines = if ranged { want } else { None };
        if ok {
            t.req = Some(Req { ticket, key, doc, rev });
        }
        ok
    }

    /// Ist zum selben Stand noch einmal zu fragen? Viele Bitten des Servers fallen zu einer Anfrage zusammen, mit
    /// wachsendem Abstand (geschwätzige Server).
    fn view_again(&mut self, w: Which, doc: u64, key: &lsp::Key, now: Instant) -> Option<Why> {
        let (count, busy) = self.smart.servers.client(key).map(|c| (c.refreshes(w.kind()), c.progress.is_some()))?;
        let t = self.smart.view.table(w).get(&doc)?;
        if !busy && t.recheck.is_some_and(|at| now >= at) {
            return Some(Why::Recheck);
        }
        let rested = t.at.is_none_or(|at| now.saturating_duration_since(at) >= refresh_wait(t.burst));
        (count != t.refreshes && rested).then_some(Why::Refresh)
    }

    /// Antwort einsortieren (aus [`EditorUi::smart_tick`]); `false` = gehört nicht hierher.
    pub(super) fn view_reply(&mut self, r: &Reply, now: Instant) -> bool {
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
                Some(Feature::CodeLensResolved(Some(res))) if rev == l.list_rev && idx < l.items.len() => {
                    let range = l.items[idx].range;
                    l.items[idx] = CodeLens { range, ..res.clone() };
                    l.shown_rev = None;
                }
                _ => {
                    l.failed.insert(idx);
                    l.shown_rev = None;
                }
            }
            return true;
        }
        for w in Which::ALL {
            let Some(doc) = self.smart.view.table(w).iter().find(|(_, t)| t.req.as_ref().is_some_and(|q| q.ticket == ticket)).map(|(d, _)| *d) else { continue };
            let q = self.smart.view.table(w).get_mut(&doc).and_then(|t| t.req.take()).expect("geprüft");
            let busy = self.smart.servers.client(&q.key).is_some_and(|c| c.progress.is_some());
            let mut usable = result.is_some();
            match (w, result) {
                (Which::Folds, Some(Feature::FoldingRanges(list))) => self.take_folds(&q, list),
                (Which::Lens, Some(Feature::CodeLens(list))) => self.take_lens(&q, list),
                (Which::Lens, _) => {}
                (Which::Inlay, Some(Feature::InlayHints(list))) => self.take_inlays(&q, list),
                (Which::Inlay, _) => {}
                (Which::Sem, Some(Feature::SemTokens(Some(t)))) => usable = self.take_sem(&q, t),
                (Which::Sem, _) => {
                    // Unlesbar oder Fehler: nächstes Mal vollständig fragen.
                    usable = false;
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
            // Fehler, unbrauchbare Änderungsliste oder eine Antwort, während der Server noch arbeitete: einmal nachfragen.
            if let Some(t) = self.smart.view.table(w).get_mut(&doc) {
                t.at = Some(now);
                t.recheck = (!t.again && (!usable || busy)).then(|| now + RECHECK_AFTER);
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
        // Sehr lange Zeilen zeigen keine Hinweise (`view_inlays`): dort auch nichts umrechnen.
        let pos: Vec<lsp::proto::Pos> = list.iter().map(|h| h.pos).collect();
        let at = super::smart::positions_to_chars(d, &pos, enc, super::text::LONG_LINE);
        let (hints, starts) = list.iter().zip(at).filter_map(|(h, at)| Some((h.clone(), at?))).unzip();
        self.smart.view.inlay.insert(q.doc, DocInlay { rev: q.rev, hints, starts, enc, ..Default::default() });
    }

    /// `false` = die Antwort passt nicht zu den Daten davor (Änderungsliste): noch einmal vollständig fragen.
    fn take_sem(&mut self, q: &Req, t: &SemTokens) -> bool {
        let Some(enc) = self.smart_doc_encoding(q.doc) else { return true };
        let Some((key, ..)) = self.smart_doc_info(q.doc) else { return true };
        let Some((types, mods)) = self.smart.servers.client(&key).map(|c| (c.caps.sem_types.clone(), c.caps.sem_mods.clone())) else { return true };
        let entry = self.smart.view.sem.entry(q.doc).or_default();
        // Rohdaten nachführen (auch wenn der Text inzwischen weiter ist: die nächste Änderungsliste baut darauf auf).
        let data = match (&t.data, &t.edits) {
            (Some(d), _) => d.clone(),
            (None, Some(e)) => match lsp::view_features::apply_sem_edits(&entry.data, e) {
                Some(d) => d,
                None => {
                    entry.result_id = None;
                    return false;
                }
            },
            _ => return true,
        };
        let ranged = q.rev != 0 && self.smart.view.sem_req.get(&q.doc).is_some_and(|t| t.lines.is_some());
        let entry = self.smart.view.sem.entry(q.doc).or_default();
        entry.result_id = if ranged { None } else { t.result_id.clone() };
        entry.data = if ranged { Vec::new() } else { data.clone() };
        let Some(d) = self.docs.get(&q.doc).and_then(|e| e.doc.as_ref()) else { return true };
        if d.revision() != q.rev {
            return true;
        }
        let bits = ModBits::from_legend(&mods);
        let n = d.len_lines();
        let (mut ends, mut looks) = (Vec::new(), Vec::new());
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
            ends.push(lsp::proto::Pos { line: tok.line, character: tok.start });
            ends.push(lsp::proto::Pos { line: tok.line, character: tok.start.saturating_add(tok.len) });
            looks.push((style, deprecated));
        }
        // Sehr lange Zeilen bekommen keine Farben des Servers (wie keine Hinweise): eine 1-MB-Zeile mit Zehntausenden
        // Tokens hielte sonst die Oberfläche auf.
        let at = super::smart::positions_to_chars(d, &ends, enc, super::text::LONG_LINE);
        let spans = at.chunks_exact(2).zip(looks).filter_map(|(r, (style, deprecated))| Some((r[0]?, r[1]?, style, deprecated))).filter(|s| s.1 > s.0).collect();
        let entry = self.smart.view.sem.entry(q.doc).or_default();
        entry.rev = q.rev;
        entry.spans = spans;
        entry.shown_rev = None;
        true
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
        let pos: Vec<lsp::proto::Pos> = list.iter().map(|l| l.range.start.min(l.range.end)).collect();
        let starts: Vec<usize> = super::smart::positions_to_chars(d, &pos, enc, usize::MAX).into_iter().flatten().collect();
        // Titel der vorigen Liste an derselben Stelle (Zeile, Reihenfolge) bleiben stehen, bis neu aufgelöst ist – sonst
        // flackern die Zeilen nach jeder Änderung.
        let mut titles: HashMap<(usize, usize), (String, LensKind)> = HashMap::new();
        if let Some(mut old) = self.smart.view.lens.remove(&q.doc) {
            if old.rev == q.rev || d.map_positions(old.rev, &mut old.starts, crate::editor::Assoc::After) {
                titles = lens_places(d, &old.starts).into_iter().enumerate().filter_map(|(i, p)| Some((p, old.title(i)?))).collect();
            }
            if let Some((t, key, ..)) = old.resolving
                && let Some(c) = self.smart.servers.client(&key)
            {
                c.cancel_ticket(t);
            }
        }
        let carry = lens_places(d, &starts).iter().map(|p| titles.remove(p)).collect();
        self.smart.view.lens.insert(q.doc, DocLens { rev: q.rev, list_rev: q.rev, items: list.to_vec(), starts, carry, ..Default::default() });
    }

    /// Je Bild: eine Lens im sichtbaren Bereich auflösen (eine nach der anderen; Befehle werden nie ausgeführt).
    fn lens_resolve_tick(&mut self, shown: &[u64]) -> bool {
        let mut busy = false;
        for &doc in shown {
            let Some((lo, hi)) = self.smart.view.visible.get(&doc).copied() else { continue };
            let Some(l) = self.smart.view.lens.get_mut(&doc) else { continue };
            if let Some((t, key, ..)) = &l.resolving {
                if self.smart.servers.client(key).is_some_and(|c| c.expects(*t)) {
                    busy = true;
                    continue;
                }
                // Abgelöst, die Antwort kommt nie: neu fragen.
                l.resolving = None;
            }
            let Some(d) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()) else { continue };
            // Nur zum Stand der Liste (sonst passt die Lens nicht mehr zum Text des Servers; `rev` wandert mit).
            if d.revision() != l.list_rev {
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
            // Eine neue Auflösung bräche die offene ab: je Server nur eine (zwei Dokumente nebeneinander).
            if self.smart.view.lens.values().any(|l| l.resolving.as_ref().is_some_and(|q| q.1 == key)) {
                busy = true;
                continue;
            }
            let ticket = self.smart_ticket();
            let Some(c) = self.smart.servers.client(&key) else { continue };
            if !c.supports(FeatureKind::CodeLensResolve) {
                // Ohne Auflösung bleiben Lenses ohne Befehl unsichtbar.
                if let Some(l) = self.smart.view.lens.get_mut(&doc) {
                    l.failed.extend(0..l.items.len());
                    l.shown_rev = None;
                }
                continue;
            }
            let ok = c.code_lens_resolve(&uri, &raw, ticket);
            if let Some(l) = self.smart.view.lens.get_mut(&doc) {
                if ok {
                    let rev = l.list_rev;
                    l.resolving = Some((ticket, key, idx, rev));
                    busy = true;
                } else {
                    l.failed.insert(idx);
                    l.shown_rev = None;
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
            for (i, start) in l.starts.iter().enumerate() {
                if let Some((title, kind)) = l.title(i) {
                    let at = (*start).min(len);
                    m.entry(d.char_to_line(at)).or_default().push(LensEntry { title, kind, at });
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

/// Ersatz-Server im selben Prozess und künstliche Uhr für die Anfragen der Editor-Ansicht (auch `smart_hier`).
#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::lsp::client::tests::{scripted, temp_root};
    use crate::lsp::proto;
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use std::sync::Mutex;

    pub struct Fake {
        pub ed: EditorUi,
        /// Dokument `a.rs`.
        pub id: u64,
        pub key: lsp::Key,
        /// Alles, was der Server bekam.
        pub seen: Arc<Mutex<Vec<Value>>>,
        pub prefs: super::super::EditorPrefs,
        pub settings: lsp::SmartSettings,
        pub dir: PathBuf,
        /// Vorsprung der künstlichen Uhr.
        ahead: Duration,
    }

    /// `answer` liefert je Anfrage die Nachrichten des Servers (`None` = Server endet); `initialize` ist schon beantwortet.
    pub fn fake(name: &str, text: &str, caps: Value, mut answer: impl FnMut(&Value) -> Option<Vec<Value>> + Send + 'static) -> Fake {
        let dir = temp_root().join(format!("pd-view-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        let client = scripted(move |m| {
            seen2.lock().unwrap().push(m.clone());
            if m["method"] == "initialize" {
                return Some(vec![proto::response(&m["id"], json!({"capabilities": caps}))]);
            }
            answer(m)
        });
        let key: lsp::Key = ("fake".into(), dir.clone());
        let mut f = Fake { ed: EditorUi::default(), id: 0, key, seen, prefs: Default::default(), settings: lsp::SmartSettings::default(), dir, ahead: Duration::ZERO };
        f.ed.smart.servers.test_insert(f.key.clone(), client);
        f.id = f.open("a.rs", text);
        f.until("Server bereit", |f| f.client().state == lsp::client::State::Ready);
        f
    }

    impl Fake {
        pub fn client(&mut self) -> &mut lsp::client::Client {
            self.ed.smart.servers.client(&self.key).unwrap()
        }

        /// Datei anlegen, öffnen (neuer aktiver Reiter) und beim Server anmelden.
        pub fn open(&mut self, name: &str, text: &str) -> u64 {
            let p = self.dir.join(name);
            std::fs::write(&p, text).unwrap();
            let id = self.ed.open_path(&p, false);
            self.ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&self.prefs);
            let uri = proto::path_to_uri(&p.to_string_lossy());
            self.client().open(&uri, "rust", text);
            let sent_rev = self.doc(id).revision();
            self.ed.smart.docs.insert(id, super::super::smart::DocLsp { key: self.key.clone(), uri, sent_rev, edited_at: Instant::now() - Duration::from_secs(60), encoding: proto::Encoding::Utf16 });
            self.ed.smart.state.insert(id, State::Running(self.key.clone()));
            id
        }

        pub fn doc(&self, id: u64) -> &crate::editor::Document {
            self.ed.docs[&id].doc.as_ref().unwrap()
        }

        /// Text einfügen; `send` schickt den neuen Stand an den Server.
        pub fn insert(&mut self, id: u64, at: usize, text: &str) {
            assert!(self.ed.docs.get_mut(&id).unwrap().apply_user_edit(crate::editor::TextEdit::insert(at, text)));
        }

        pub fn send(&mut self, id: u64) {
            let (rev, text) = (self.doc(id).revision(), self.doc(id).text());
            let uri = self.ed.smart.docs[&id].uri.clone();
            self.client().change(&uri, &text);
            self.ed.smart.docs.get_mut(&id).unwrap().sent_rev = rev;
        }

        /// Ein Bild: Server abfragen, Antworten einsortieren, neu fragen.
        pub fn step(&mut self) {
            let now = Instant::now() + self.ahead;
            self.ed.smart.servers.tick();
            let replies = self.ed.smart.servers.client(&self.key).map(|c| c.take_replies()).unwrap_or_default();
            for r in &replies {
                let _ = self.ed.view_reply(r, now) || self.ed.hier_reply(r);
            }
            self.ed.view_tick(&self.prefs, &self.settings, now);
            self.ed.hier_tick();
        }

        pub fn until(&mut self, what: &str, done: impl Fn(&mut Fake) -> bool) {
            let t0 = Instant::now();
            while !done(self) {
                self.step();
                assert!(t0.elapsed() < Duration::from_secs(20), "Zeitüberschreitung: {what}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        /// Keine Anfrage der Ansicht mehr offen.
        pub fn idle(&mut self) {
            self.step();
            self.until("Ruhe", |f| {
                let v = &mut f.ed.smart.view;
                Which::ALL.iter().all(|w| v.table(*w).values().all(|t| t.req.is_none())) && v.lens.values().all(|l| l.resolving.is_none())
            });
            self.step();
        }

        pub fn forward(&mut self, d: Duration) {
            self.ahead += d;
        }

        pub fn count(&self, method: &str) -> usize {
            self.seen.lock().unwrap().iter().filter(|m| m["method"] == method).count()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const FULL: &str = "textDocument/semanticTokens/full";
    const DELTA: &str = "textDocument/semanticTokens/full/delta";

    fn sem_caps(delta: bool) -> Value {
        json!({"textDocumentSync": 1, "semanticTokensProvider": {"legend": {"tokenTypes": ["type", "parameter"], "tokenModifiers": []}, "full": {"delta": delta}}})
    }

    fn refresh(what: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": "r", "method": format!("workspace/{what}/refresh"), "params": null})
    }

    fn range(line: u32, a: u32, b: u32) -> Value {
        json!({"start": {"line": line, "character": a}, "end": {"line": line, "character": b}})
    }

    /// Review 3.13.0 (8): der Server bittet um neues Fragen – zum selben Stand wird neu gefragt, aber gebremst; die alten
    /// Farben bleiben bis zur neuen Antwort stehen.
    #[test]
    fn a_chatty_server_is_asked_again_with_growing_pauses() {
        let mut f = fake("chatty", "abc def\n", sem_caps(false), |m| {
            Some(match m["method"].as_str() {
                // Nach jeder Antwort bittet er zehnmal um neues Fragen.
                Some(FULL) => std::iter::once(proto::response(&m["id"], json!({"data": [0, 0, 3, 0, 0]}))).chain((0..10).map(|_| refresh("semanticTokens"))).collect(),
                _ => vec![],
            })
        });
        let id = f.id;
        let asked = |f: &mut Fake, n: u64| {
            f.until("Bitten angekommen", |f| f.client().refreshes(FeatureKind::SemanticFull) == n * 10);
            f.idle();
        };
        f.idle();
        asked(&mut f, 1);
        assert_eq!(f.count(FULL), 1, "nicht sofort noch einmal");
        assert!(f.ed.view_sem(id).is_some());
        f.forward(Duration::from_millis(2100));
        asked(&mut f, 2);
        assert_eq!(f.count(FULL), 2, "zehn Bitten, eine Anfrage");
        f.forward(Duration::from_millis(2100));
        f.idle();
        assert_eq!(f.count(FULL), 2, "gleich wieder: der Abstand wächst");
        assert!(f.ed.view_sem(id).is_some(), "Farben bleiben stehen");
        let mut n = 2;
        for _ in 0..600 {
            f.forward(Duration::from_millis(500));
            f.step();
            if f.count(FULL) > n || f.ed.smart.view.sem_req[&id].req.is_some() {
                n += 1;
                asked(&mut f, n as u64);
            }
        }
        assert!((8..=16).contains(&n), "fünf Minuten: {n} Anfragen");
        // Neuer Text: wieder sofort
        f.insert(id, 0, " ");
        f.send(id);
        f.step();
        asked(&mut f, n as u64 + 1);
        assert_eq!(f.count(FULL), n + 1);
    }

    /// *Sprachen ohne Serverfarben*: gemeint ist die Sprache der Datei (`rust`), nicht der Name des Servers.
    #[test]
    fn languages_without_server_colours_are_matched_by_the_language_of_the_file() {
        let mut f = fake("off", "abc def\n", sem_caps(false), |m| {
            Some(match m["method"].as_str() {
                Some(FULL) => vec![proto::response(&m["id"], json!({"data": [0, 0, 3, 0, 0]}))],
                _ => vec![],
            })
        });
        let id = f.id;
        f.settings.semantic_off = vec!["go".into(), "fake".into()];
        f.idle();
        assert!(f.ed.view_sem(id).is_some(), "andere Sprachen und Servernamen zählen nicht");
        f.settings.semantic_off = vec!["rs".into()];
        f.idle();
        assert!(f.ed.view_sem(id).is_none());
        f.settings.semantic_off.clear();
        f.idle();
        assert!(f.ed.view_sem(id).is_some(), "ohne Änderung am Text wieder da");
    }

    /// Review 3.13.0 (8): nach einem Fehler genau eine Nachfrage.
    #[test]
    fn a_failed_answer_is_asked_again_once() {
        let mut f = fake("failed", "abc def\n", sem_caps(false), |m| {
            Some(match m["method"].as_str() {
                Some(FULL) => vec![proto::error_response(&m["id"], -32801, "content modified")],
                _ => vec![],
            })
        });
        f.idle();
        assert_eq!(f.count(FULL), 1);
        f.forward(Duration::from_millis(2100));
        f.idle();
        assert_eq!(f.count(FULL), 2, "Nachfrage");
        for _ in 0..20 {
            f.forward(Duration::from_secs(10));
            f.idle();
        }
        assert_eq!(f.count(FULL), 2, "nicht endlos");
    }

    /// Review 3.13.0 (2, 8): eine unmögliche Änderungsliste (Überlauf) beendet nichts, danach wird vollständig gefragt.
    #[test]
    fn an_impossible_token_delta_falls_back_to_a_full_request() {
        let mut f = fake("delta", "abc def\n", sem_caps(true), |m| {
            Some(match m["method"].as_str() {
                Some(FULL) => vec![proto::response(&m["id"], json!({"resultId": "1", "data": [0, 0, 3, 0, 0]}))],
                Some(DELTA) => vec![proto::response(&m["id"], json!({"resultId": "2", "edits": [{"start": u64::MAX, "deleteCount": 1, "data": []}]}))],
                _ => vec![],
            })
        });
        let id = f.id;
        f.idle();
        f.insert(id, 7, "x");
        f.send(id);
        f.idle();
        assert_eq!((f.count(FULL), f.count(DELTA)), (1, 1));
        assert!(f.ed.view_sem(id).is_some(), "die alten Farben wandern mit");
        f.forward(Duration::from_millis(2100));
        f.idle();
        assert_eq!((f.count(FULL), f.count(DELTA)), (2, 1));
    }

    /// Nach einem Neustart des Servers (gleicher Schlüssel, gleicher Stand des Texts) wird neu gefragt – Tokens ganz, nicht als
    /// Änderung zu einer Kennung, die der neue Lauf nicht kennt.
    #[test]
    fn a_restarted_server_is_asked_from_scratch() {
        let answer = |m: &Value| {
            Some(match m["method"].as_str() {
                Some("initialize") => vec![proto::response(&m["id"], json!({"capabilities": sem_caps(true)}))],
                Some(FULL) => vec![proto::response(&m["id"], json!({"resultId": "1", "data": [0, 0, 3, 0, 0]}))],
                _ => vec![],
            })
        };
        let mut f = fake("restart", "abc def\n", sem_caps(true), answer);
        let id = f.id;
        f.idle();
        assert_eq!(f.count(FULL), 1);
        let seen = f.seen.clone();
        let uri = f.ed.smart.docs[&id].uri.clone();
        f.ed.smart.servers.test_insert(f.key.clone(), scripted(move |m| {
            seen.lock().unwrap().push(m.clone());
            answer(m)
        }));
        f.client().open(&uri, "rust", "abc def\n");
        f.until("Server bereit", |f| f.client().state == lsp::client::State::Ready);
        f.idle();
        assert_eq!((f.count(FULL), f.count(DELTA)), (2, 0));
        assert!(f.ed.view_sem(id).is_some());
    }

    /// Zweitprüfung 3.13.0: Gemerkte Falten, deren Kopfzeile nur der Server kennt, überstehen Suche und Start des Servers,
    /// auch einen langsamen; ohne Server kommen sie aus dem Text.
    #[test]
    fn saved_folds_wait_for_a_starting_server_and_the_store_is_kept() {
        use super::super::fold_store::{FILE, Store};
        let caps = json!({"textDocumentSync": 1, "foldingRangeProvider": true});
        let text = "a\nb\nc\nd\nfn x() {\n    1\n    2\n}\n";
        let mut f = fake("foldstart", text, json!({"textDocumentSync": 1}), |_| Some(vec![]));
        let id = f.id;
        f.ed.set_doc_mode(id, Some(crate::editor::syntax::Mode::Smart));
        let path = f.ed.docs[&id].path.clone().unwrap();
        let saved = vec![(0, crate::editor::fold::header_hash("a")), (4, crate::editor::fold::header_hash("fn x() {"))];
        f.ed.fold_store.borrow_mut().set(&path, saved.clone());
        // Wie ein Bild der Ansicht
        let frame = |f: &mut Fake| {
            let wait = f.ed.fold_server_expected(id, &f.prefs);
            f.ed.fold_seed(id, true);
            let e = f.ed.docs.get_mut(&id).unwrap();
            e.folds.update(e.doc.as_ref().unwrap(), true, wait);
            f.ed.fold_seed(id, true);
            (wait, e_hidden(f, id), f.ed.fold_store.borrow().get(&path))
        };
        fn e_hidden(f: &Fake, id: u64) -> Vec<(usize, usize)> {
            f.ed.docs[&id].folds.hidden.to_vec()
        }
        // Noch nie gesehen, dann in der Suche, dann startend (antwortet auf `initialize` erst mit dem Tor)
        let run = f.ed.smart.state.remove(&id).unwrap();
        assert_eq!(frame(&mut f), (true, vec![], saved.clone()));
        f.ed.smart.state.insert(id, State::Resolving);
        assert_eq!(frame(&mut f), (true, vec![], saved.clone()));
        let gate = Arc::new(Mutex::new(false));
        let gate2 = gate.clone();
        f.ed.smart.servers.test_insert(f.key.clone(), scripted(move |m| {
            while !*gate2.lock().unwrap() {
                std::thread::sleep(Duration::from_millis(1));
            }
            Some(match m["method"].as_str() {
                Some("initialize") => vec![proto::response(&m["id"], json!({"capabilities": caps}))],
                Some("textDocument/foldingRange") => vec![proto::response(&m["id"], json!([{"startLine": 0, "endLine": 2}, {"startLine": 4, "endLine": 6}]))],
                _ => vec![],
            })
        }));
        let uri = f.ed.smart.docs[&id].uri.clone();
        f.client().open(&uri, "rust", text);
        f.ed.smart.state.insert(id, run);
        for _ in 0..3 {
            f.step();
            assert_eq!(frame(&mut f), (true, vec![], saved.clone()));
        }
        // App schließen während des Wartens
        f.ed.loaded = true;
        f.ed.save(&f.dir);
        assert_eq!(Store::load(&f.dir).get(&path), saved, "{FILE}");
        // Zu lange: die Falte aus dem Text kommt, die andere bleibt gemerkt
        let t = f.ed.smart.view.fold_wait.get_mut(&id).unwrap();
        *t = t.checked_sub(FOLD_WAIT).unwrap();
        assert_eq!(frame(&mut f), (false, vec![(5, 6)], saved.clone()));
        f.ed.save(&f.dir);
        assert_eq!(Store::load(&f.dir).get(&path), saved);
        // Der Server wird doch noch fertig
        *gate.lock().unwrap() = true;
        f.until("Server bereit", |f| f.client().state == lsp::client::State::Ready);
        f.until("Bereiche", |f| f.ed.docs[&f.id].folds.has_server());
        let (_, hidden, store) = frame(&mut f);
        assert_eq!((hidden, store), (vec![(1, 2), (5, 6)], saved.clone()));
        // Kein Server: nur was im Text einen Bereich hat
        f.ed.docs.get_mut(&id).unwrap().folds = Default::default();
        f.ed.smart.state.insert(id, State::NoServer);
        frame(&mut f);
        assert_eq!(frame(&mut f), (false, vec![(5, 6)], saved[1..].to_vec()));
    }

    /// Review 3.13.0 (3): Zehntausende Tokens und Hinweise in einer riesigen Zeile halten die Oberfläche nicht auf; dort
    /// zeigt Paneldeck beides nicht, in den übrigen Zeilen schon.
    #[test]
    fn very_long_lines_get_no_tokens_or_hints_and_stay_fast() {
        let long = "ab ".repeat(700_000);
        let text = format!("abc\n{long}\nabc\n");
        let mut caps = sem_caps(false);
        caps["inlayHintProvider"] = json!(true);
        let mut f = fake("long", &text, caps, |m| {
            Some(match m["method"].as_str() {
                Some(FULL | "textDocument/semanticTokens/range") => {
                    let mut d = vec![0, 0, 3, 0, 0, 1, 0, 2, 0, 0];
                    (0..50_000).for_each(|_| d.extend([0, 3, 2, 0, 0]));
                    d.extend([1, 0, 3, 1, 0]);
                    vec![proto::response(&m["id"], json!({"data": d}))]
                }
                Some("textDocument/inlayHint") => {
                    let hint = |line: u32, c: u32| json!({"position": {"line": line, "character": c}, "label": format!("h{line}"), "kind": 1});
                    let list: Vec<Value> = (0..4000).map(|i| hint(1, i * 500)).chain([hint(2, 3), hint(0, 1)]).collect();
                    vec![proto::response(&m["id"], json!(list))]
                }
                _ => vec![],
            })
        });
        let id = f.id;
        f.settings.inlay_hints = true;
        // Über 1 MB nur der sichtbare Bereich: Tokens über die volle Anfrage gibt es dann nicht, darum hier direkt.
        f.ed.smart.view.visible.insert(id, (0, 3));
        f.idle();
        let mut data = vec![0, 0, 3, 0, 0, 1, 0, 2, 0, 0];
        (0..50_000).for_each(|_| data.extend([0, 3, 2, 0, 0]));
        data.extend([1, 0, 3, 1, 0]);
        let q = Req { ticket: 0, key: f.key.clone(), doc: id, rev: f.doc(id).revision() };
        let t0 = Instant::now();
        assert!(f.ed.take_sem(&q, &SemTokens { result_id: None, data: Some(data), edits: None }));
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
        let m = f.ed.view_sem(id).unwrap();
        assert_eq!(m.keys().copied().collect::<Vec<_>>(), vec![0, 2]);
        assert_eq!((m[&2][0].start, m[&2][0].end), (0, 3));
        // Hinweise: Text und Stelle gehören weiter zusammen.
        let h = f.ed.view_inlays(id, true, true).unwrap();
        let got: Vec<(usize, usize, bool)> = h.lines.iter().map(|(l, v)| (*l, v[0].col, v[0].text.contains(&format!("h{l}")))).collect();
        assert_eq!(got, vec![(0, 1, true), (2, 3, true)]);
    }

    fn titles(f: &mut Fake) -> Vec<(usize, String)> {
        let id = f.id;
        f.ed.view_lens(id).map(|m| m.iter().flat_map(|(l, v)| v.iter().map(|e| (*l, e.title.clone())).collect::<Vec<_>>()).collect()).unwrap_or_default()
    }

    /// Review 3.13.0 (9): nach einer Änderung bleiben die alten Titel stehen, bis neu aufgelöst ist; alte Lenses werden nie
    /// gegen den neuen Text aufgelöst; gescheiterte verschwinden.
    #[test]
    fn lens_titles_stay_until_resolved_again_and_old_lenses_are_not_resolved() {
        const RESOLVE: &str = "codeLens/resolve";
        // Der Server antwortet auf `resolve` erst, wenn der Test es zulässt.
        let gate = Arc::new(Mutex::new(0u32));
        let gate2 = gate.clone();
        let mut lists = 0;
        let caps = json!({"textDocumentSync": 1, "codeLensProvider": {"resolveProvider": true}});
        let mut f = fake("lens", "fn a() {}\nfn b() {}\n", caps, move |m| {
            Some(match m["method"].as_str() {
                Some("textDocument/codeLens") => {
                    lists += 1;
                    let at = lists - 1;
                    vec![proto::response(&m["id"], json!([{"range": range(at, 3, 4), "data": "a"}, {"range": range(at + 1, 3, 4), "data": "b"}]))]
                }
                Some(RESOLVE) => {
                    while *gate2.lock().unwrap() == 0 {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    *gate2.lock().unwrap() -= 1;
                    if lists > 1 && m["params"]["data"] == "b" {
                        vec![proto::error_response(&m["id"], -32603, "nein")]
                    } else {
                        vec![proto::response(&m["id"], json!({"range": m["params"]["range"], "command": {"title": format!("{} refs {lists}", m["params"]["data"].as_str().unwrap()), "command": "editor.action.showReferences"}}))]
                    }
                }
                _ => vec![],
            })
        });
        let id = f.id;
        f.settings.code_lens = true;
        f.ed.smart.view.visible.insert(id, (0, 3));
        *gate.lock().unwrap() = 2;
        f.idle();
        f.until("beide aufgelöst", |f| titles(f).len() == 2);
        assert_eq!(titles(&mut f), vec![(0, "a refs 1".into()), (1, "b refs 1".into())]);
        // Der Server wird kurz gesucht: Titel bleiben.
        let run = f.ed.smart.state.insert(id, State::Resolving).unwrap();
        f.step();
        assert_eq!(titles(&mut f).len(), 2);
        f.ed.smart.state.insert(id, run);
        // Tippen: Titel wandern mit; solange der Server den alten Stand hat, wird nichts aufgelöst.
        f.ed.smart.view.lens.get_mut(&id).unwrap().items[1] = CodeLens { title: None, kind: None, raw: Some(json!({"data": "alt"})), ..f.ed.smart.view.lens[&id].items[1].clone() };
        f.insert(id, 0, "\n");
        for _ in 0..5 {
            let _ = titles(&mut f);
            f.step();
        }
        assert_eq!(f.count(RESOLVE), 2, "keine alte Lens zum neuen Text");
        f.ed.smart.view.lens.get_mut(&id).unwrap().items[1].title = Some("b refs 1".into());
        f.ed.smart.view.lens.get_mut(&id).unwrap().items[1].kind = Some(LensKind::References);
        f.ed.smart.view.lens.get_mut(&id).unwrap().shown_rev = None;
        assert_eq!(titles(&mut f), vec![(1, "a refs 1".into()), (2, "b refs 1".into())]);
        // Neue Liste, noch nichts aufgelöst: die alten Titel stehen weiter da.
        f.send(id);
        f.until("neue Liste", |f| f.ed.smart.view.lens[&f.id].list_rev == f.doc(f.id).revision());
        assert_eq!(titles(&mut f), vec![(1, "a refs 1".into()), (2, "b refs 1".into())]);
        // Eine nach der anderen: a ist neu, b steht noch alt; dann scheitert b und verschwindet.
        *gate.lock().unwrap() = 1;
        f.until("a aufgelöst", |f| titles(f).first().is_some_and(|t| t.1 == "a refs 2"));
        assert_eq!(titles(&mut f)[1], (2, "b refs 1".into()));
        *gate.lock().unwrap() = 1;
        f.until("b gescheitert", |f| titles(f).len() == 1);
        *gate.lock().unwrap() = 100;
    }

    /// Zwei Dokumente nebeneinander am selben Server: die Auflösung des einen bricht die des anderen nicht ab.
    #[test]
    fn lenses_of_two_shown_documents_are_all_resolved() {
        let caps = json!({"textDocumentSync": 1, "codeLensProvider": {"resolveProvider": true}});
        let mut f = fake("lens2", "fn a() {}\n", caps, |m| {
            Some(match m["method"].as_str() {
                Some("textDocument/codeLens") => vec![proto::response(&m["id"], json!([{"range": range(0, 3, 4), "data": 1}]))],
                Some("codeLens/resolve") => vec![proto::response(&m["id"], json!({"range": range(0, 3, 4), "command": {"title": "1 reference", "command": "editor.action.showReferences"}}))],
                _ => vec![],
            })
        });
        f.settings.code_lens = true;
        let a = f.id;
        let g = f.ed.panes.focused;
        let b = f.open("b.rs", "fn b() {}\n");
        let i = f.ed.panes.groups[&g].tabs.iter().position(|t| t.doc == b).unwrap();
        super::super::app_cmds::split_tab(&mut f.ed.panes, g, i, crate::layout::Dir::Horizontal).unwrap();
        // Links a, rechts b
        let left = f.ed.panes.groups.get_mut(&g).unwrap();
        left.active = left.tabs.iter().position(|t| t.doc == a).unwrap();
        f.until("beide", |f| {
            for d in [a, b] {
                f.ed.smart.view.visible.insert(d, (0, 2));
            }
            [a, b].iter().all(|d| f.ed.view_lens(*d).is_some())
        });
    }

    /// Review 3.13.0 (18): endet der Server, gelten auch in verdeckten Reitern wieder die Bereiche aus dem Text.
    #[test]
    fn server_folds_end_with_the_server_in_hidden_tabs_too() {
        let caps = json!({"textDocumentSync": 1, "foldingRangeProvider": true});
        let mut f = fake("folds", "a\nb\nc\nd\n", caps, |m| {
            Some(match m["method"].as_str() {
                Some("textDocument/foldingRange") => vec![proto::response(&m["id"], json!([{"startLine": 0, "endLine": 2}]))],
                _ => vec![],
            })
        });
        let a = f.id;
        f.idle();
        assert!(f.ed.docs[&a].folds.has_server());
        let b = f.open("b.rs", "x\ny\nz\n");
        f.idle();
        assert!(f.ed.docs[&a].folds.has_server() && f.ed.docs[&b].folds.has_server(), "verdeckt, Server läuft: Bereiche bleiben");
        // Der Server wird gerade (wieder) gesucht: nichts fällt weg.
        for d in [a, b] {
            f.ed.smart.state.insert(d, State::Resolving);
        }
        f.step();
        assert!(f.ed.docs[&a].folds.has_server() && f.ed.docs[&b].folds.has_server(), "Resolving");
        for d in [a, b] {
            f.ed.smart.state.insert(d, State::Stopped("angehalten".into()));
        }
        f.step();
        assert!(!f.ed.docs[&b].folds.has_server(), "gezeigt");
        assert!(!f.ed.docs[&a].folds.has_server(), "verdeckt");
        assert_eq!(super::super::fold_store::FILE, crate::cleanup::EDITOR_FOLDS, "Aufräumen kennt die Datei");
    }
}
