//! Smart-Modus, Gliederung (#397, 3.5.0): der Reiter *Gliederung* im linken Bereich des Editors (umschaltbar
//! *Dateien*/*Gliederung*) und die Sprungliste mit Suche (Strg+R, belegbar). Beide zeigen die Symbole des aktiven
//! Dokuments vom Sprachserver (`textDocument/documentSymbol`, verschachtelt oder flach), mit Art-Kürzel, folgen auf
//! Wunsch dem Cursor und lassen sich filtern (unscharf). Ein Klick springt über den Verlauf von
//! [`super::smart_nav`], Alt+← kommt also zurück.
//!
//! Angefragt wird erst, wenn die Gliederung sichtbar ist (Reiter bzw. Sprungliste) und nach der Tipp-Pause des Smart-Modus
//! (nicht je Taste); eine veraltete Anfrage wird abgebrochen. Solange der Server noch startet, wartet sie; war die Antwort
//! leer, gescheitert oder kam sie, während der Server noch arbeitete (`$/progress`), fragt sie zum selben Stand einmal
//! nach (nach 2 s und wenn der Server ruht). Ohne Smart-Modus keine Anfrage, nur ein Hinweis mit dem
//! Grund.

use super::EditorUi;
use super::smart::State;
use super::view::Cmd;
use crate::editor::syntax::Tok;
use crate::lsp::client::{Feature, Reply};
use crate::lsp::features::{FeatureKind, Symbol, SymbolKind};
use crate::lsp::proto::{Pos, Span};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Align2, Id, Key, Modifiers, RichText, Sense, Ui, Vec2};
use std::collections::HashMap;
use std::time::Instant;

/// Höchstzahl Zeilen einer Gliederung (der Rest wird abgeschnitten).
const MAX_ROWS: usize = 5000;
/// Höchstzahl Treffer der Sprungliste.
const JUMP_MAX: usize = 300;
/// Sichtbare Zeilen der Sprungliste.
const JUMP_ROWS: usize = 12;

/// Umschalter im linken Bereich.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LeftTab {
    #[default]
    Files,
    Outline,
    /// Aufruf- und Typhierarchie (#439).
    Hierarchy,
}

/// Eine Zeile der (abgeflachten) Gliederung.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub depth: usize,
    pub name: String,
    pub detail: Option<String>,
    pub kind: SymbolKind,
    pub deprecated: bool,
    /// Ganzer Bereich und Name (Kodierung des Servers).
    pub range: Span,
    pub selection: Span,
    /// Umgebende Zeile (verschachtelte Gliederung).
    pub parent: Option<usize>,
    /// `SymbolInformation`: umgebendes Symbol (flache Liste).
    pub container: Option<String>,
}

/// Ergebnis der letzten Anfrage zu einem Dokument.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Status {
    #[default]
    Ok,
    Failed,
    Unsupported,
}

#[derive(Default)]
struct DocOutline {
    /// Stand des Dokuments (`sent_rev`), zu dem die Zeilen gehören.
    rev: u64,
    rows: Vec<Row>,
    cut: bool,
    status: Status,
    /// Einmal nachfragen (gleicher Stand), ab diesem Zeitpunkt und sobald der Server nicht mehr arbeitet: die Antwort war
    /// leer, gescheitert oder kam, während der Server noch indexierte (`$/progress`).
    recheck: Option<Instant>,
}

struct Pending {
    ticket: u64,
    doc: u64,
    rev: u64,
    key: crate::lsp::Key,
    /// Ist schon die Nachfrage (danach nicht noch einmal).
    again: bool,
}

/// Nach so langer Zeit fragt die Gliederung einmal nach (leere/gescheiterte bzw. frühe Antwort).
const RECHECK_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

/// Soll nach dieser Antwort einmal nachgefragt werden? Leer, gescheitert oder während der Server noch arbeitete – außer
/// die Antwort war schon die Nachfrage (Klicktest 3.5.0: beim ersten Öffnen fehlten Funktionen bis zum Tippen).
fn wants_recheck(status: Status, empty: bool, busy: bool, again: bool) -> bool {
    !again && (status == Status::Failed || empty || busy)
}

/// Offene Sprungliste (Strg+R).
pub(crate) struct Jump {
    pub group: u64,
    pub doc: u64,
    pub query: String,
    pub selected: usize,
    focus: bool,
    /// Auswahl hat sich geändert: in den Blick rollen.
    scroll: bool,
    /// Brotkrümel (#440): nur die Geschwister dieses Symbols (gleiche umgebende Zeile), vorgewählt.
    pub siblings_of: Option<usize>,
}

pub(crate) struct Outline {
    pub tab: LeftTab,
    pub filter: String,
    /// Dem Cursor folgen (Einstellung `outline_follow`).
    pub follow: bool,
    docs: HashMap<u64, DocOutline>,
    pending: Option<Pending>,
    pub jump: Option<Jump>,
    /// Im letzten Bild gezeichnet (Panel oder Sprungliste): erst dann wird angefragt.
    pub(super) seen: bool,
    /// Zeile, zu der zuletzt gerollt wurde: (Dokument, Zeile).
    scrolled: Option<(u64, usize)>,
}

impl Default for Outline {
    fn default() -> Self {
        Outline { tab: LeftTab::Files, filter: String::new(), follow: true, docs: HashMap::new(), pending: None, jump: None, seen: false, scrolled: None }
    }
}

// ------------------------------------------------------------------------------------------------ reine Teile

/// Verschachtelte (oder flache) Symbole in der Reihenfolge des Dokuments abflachen (höchstens [`MAX_ROWS`]).
pub(crate) fn flatten(items: &[Symbol]) -> Vec<Row> {
    fn walk(items: &[Symbol], depth: usize, parent: Option<usize>, out: &mut Vec<Row>) {
        for s in items {
            if out.len() >= MAX_ROWS {
                return;
            }
            let me = out.len();
            out.push(Row { depth, name: s.name.clone(), detail: s.detail.clone(), kind: s.kind, deprecated: s.deprecated, range: s.range, selection: s.selection, parent, container: s.container.clone() });
            walk(&s.children, depth + 1, Some(me), out);
        }
    }
    let mut out = Vec::new();
    walk(items, 0, None, &mut out);
    out
}

/// Innerste Zeile, deren Bereich die Position enthält (die tiefste, bei gleicher Tiefe die später beginnende).
pub(crate) fn innermost(rows: &[Row], pos: Pos) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, r) in rows.iter().enumerate() {
        if r.range.start <= pos && pos <= r.range.end {
            let better = match best {
                None => true,
                Some(b) => (r.depth, r.range.start) >= (rows[b].depth, rows[b].range.start),
            };
            if better {
                best = Some(i);
            }
        }
    }
    best
}

/// Unscharfe Übereinstimmung (Buchstaben des Suchtexts in dieser Reihenfolge, Groß/klein egal, Leerraum im Suchtext
/// ignoriert): Punkte, höher = besser; `None` = passt nicht. Leerer Suchtext passt auf alles.
pub(crate) fn fuzzy(query: &str, hay: &str) -> Option<i32> {
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    let q: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).map(low).collect();
    if q.is_empty() {
        return Some(0);
    }
    let h: Vec<char> = hay.chars().collect();
    let hl: Vec<char> = h.iter().map(|c| low(*c)).collect();
    let mut score = 0i32;
    let mut pos = 0usize;
    let mut prev: Option<usize> = None;
    for qc in &q {
        let i = (pos..hl.len()).find(|i| hl[*i] == *qc)?;
        score += 10;
        if prev.is_some_and(|p| p + 1 == i) {
            score += 15;
        }
        if i == 0 || !h[i - 1].is_alphanumeric() || (h[i - 1].is_lowercase() && h[i].is_uppercase()) {
            score += 10;
        }
        score -= ((i - pos) as i32).min(5);
        prev = Some(i);
        pos = i + 1;
    }
    // Zusammenhängender Treffer und Treffer am Anfang sind besser; kurze Namen vor langen.
    let joined: String = q.iter().collect();
    let hay_low: String = hl.iter().collect();
    if let Some(at) = hay_low.find(&joined) {
        score += 30;
        if at == 0 {
            score += 20;
        }
    }
    Some(score - (h.len() as i32) / 8)
}

/// Indizes der sichtbaren Zeilen im linken Bereich: ohne Filter alle, sonst die Treffer samt ihrer Eltern (in der
/// Reihenfolge des Dokuments).
pub(crate) fn visible(rows: &[Row], filter: &str) -> Vec<usize> {
    if filter.trim().is_empty() {
        return (0..rows.len()).collect();
    }
    let mut keep = vec![false; rows.len()];
    for (i, r) in rows.iter().enumerate() {
        if fuzzy(filter, &r.name).is_some() {
            let mut at = Some(i);
            while let Some(k) = at {
                if keep[k] {
                    break;
                }
                keep[k] = true;
                at = rows[k].parent;
            }
        }
    }
    keep.iter().enumerate().filter(|(_, k)| **k).map(|(i, _)| i).collect()
}

/// Sprungliste der Brotkrümel (#440): nur Symbole mit derselben umgebenden Zeile wie `row`, sonst wie [`jump_items`].
pub(crate) fn sibling_items(rows: &[Row], row: usize, query: &str) -> Vec<usize> {
    let Some(parent) = rows.get(row).map(|r| r.parent) else { return jump_items(rows, query) };
    jump_items(rows, query).into_iter().filter(|i| rows[*i].parent == parent).collect()
}

/// Treffer der Sprungliste: ohne Suchtext in der Reihenfolge des Dokuments, sonst nach Punkten.
pub(crate) fn jump_items(rows: &[Row], query: &str) -> Vec<usize> {
    let mut v: Vec<(usize, i32)> = rows.iter().enumerate().filter_map(|(i, r)| fuzzy(query, &r.name).map(|s| (i, s))).collect();
    if !query.trim().is_empty() {
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    }
    v.truncate(JUMP_MAX);
    v.into_iter().map(|(i, _)| i).collect()
}

/// Umgebung einer Zeile als Text („Klasse › Methode“ bzw. der Container der flachen Liste).
pub(crate) fn path_of(rows: &[Row], i: usize) -> String {
    let mut names: Vec<&str> = Vec::new();
    let mut at = rows.get(i).and_then(|r| r.parent);
    while let Some(k) = at {
        names.push(rows[k].name.as_str());
        at = rows[k].parent;
        if names.len() > 20 {
            break;
        }
    }
    if names.is_empty() {
        return rows.get(i).and_then(|r| r.container.clone()).unwrap_or_default();
    }
    names.reverse();
    names.join(" › ")
}

/// Kurzes Kürzel der Art (ASCII, damit es in jeder Schrift steht).
pub(crate) fn kind_tag(k: SymbolKind) -> &'static str {
    use SymbolKind::*;
    match k {
        File => "F",
        Module => "M",
        Namespace => "N",
        Package => "P",
        Class => "C",
        Method => "m",
        Property => "p",
        Field => "f",
        Constructor => "c",
        Enum => "E",
        Interface => "I",
        Function => "fn",
        Variable => "v",
        Constant => "K",
        String => "s",
        Number => "#",
        Boolean => "b",
        Array => "[]",
        Object => "{}",
        Key => "k",
        Null => "0",
        EnumMember => "e",
        Struct => "S",
        Event => "ev",
        Operator => "+",
        TypeParameter => "T",
    }
}

/// Name der Art für den Tooltip.
pub(crate) fn kind_name(k: SymbolKind, lang: Lang) -> &'static str {
    use SymbolKind::*;
    match k {
        File => lang.t("Datei", "File"),
        Module => lang.t("Modul", "Module"),
        Namespace => lang.t("Namensraum", "Namespace"),
        Package => lang.t("Paket", "Package"),
        Class => lang.t("Klasse", "Class"),
        Method => lang.t("Methode", "Method"),
        Property => lang.t("Eigenschaft", "Property"),
        Field => lang.t("Feld", "Field"),
        Constructor => lang.t("Konstruktor", "Constructor"),
        Enum => "Enum",
        Interface => lang.t("Schnittstelle", "Interface"),
        Function => lang.t("Funktion", "Function"),
        Variable => lang.t("Variable", "Variable"),
        Constant => lang.t("Konstante", "Constant"),
        String => lang.t("Zeichenkette", "String"),
        Number => lang.t("Zahl", "Number"),
        Boolean => lang.t("Wahrheitswert", "Boolean"),
        Array => lang.t("Liste", "Array"),
        Object => lang.t("Objekt", "Object"),
        Key => lang.t("Schlüssel", "Key"),
        Null => "Null",
        EnumMember => lang.t("Enum-Wert", "Enum member"),
        Struct => "Struct",
        Event => lang.t("Ereignis", "Event"),
        Operator => lang.t("Operator", "Operator"),
        TypeParameter => lang.t("Typparameter", "Type parameter"),
    }
}

/// Farbklasse des Kürzels (aus den Farben des Themes für den Code).
pub(crate) fn kind_tok(k: SymbolKind) -> Tok {
    use SymbolKind::*;
    match k {
        Function | Method | Constructor | Event | Operator => Tok::Function,
        Class | Interface | Struct | Enum | TypeParameter | Module | Namespace | Package | File => Tok::Type,
        Constant | EnumMember | Number | Boolean | Null | String => Tok::Constant,
        Variable | Field | Property | Key | Array | Object => Tok::Variable,
    }
}

/// Warum es keine Gliederung gibt (Hinweis statt Liste).
pub(crate) fn why_not(st: &State, lang: Lang) -> String {
    let t = |de: &'static str, en: &'static str| lang.t(de, en).to_string();
    match st {
        State::Running(_) => String::new(),
        State::Off => t("Die Gliederung kommt vom Sprachserver: Stelle den Modus der Datei in der Statusleiste auf „Smart“.", "The outline comes from the language server: set the file's mode to “Smart” in the status bar."),
        State::NeedsTrust(_) | State::NotNow(_) => t("Der Smart-Modus startet erst, wenn du dem Projektordner vertraust (Hinweisleiste über dem Text).", "Smart mode only starts once you trust the project folder (bar above the text)."),
        State::NoServer => t("Für diese Sprache gibt es keinen Sprachserver (Statusleiste zeigt, wie man einen einrichtet).", "There is no language server for this language (the status bar shows how to set one up)."),
        State::TooLarge => t("Die Datei ist für den Smart-Modus zu groß.", "The file is too large for smart mode."),
        State::Unsupported => t("Smart-Modus gibt es nur für gespeicherte Dateien, nicht für Netzwerkpfade.", "Smart mode needs a saved file, not a network path."),
        State::Resolving => t("Der Server wird gesucht …", "Looking for the server …"),
        State::CrashedOff(_) => t("Der Sprachserver ist zu oft abgestürzt (Hinweisleiste: Erneut versuchen).", "The language server crashed too often (bar: Retry)."),
        State::Stopped(_) => t("Der Sprachserver ist beendet (Statusleiste, Fenster „Language Server“).", "The language server has stopped (status bar, “Language Server” window)."),
    }
}

// ------------------------------------------------------------------------------------------------ Zustand

impl EditorUi {
    /// Aktives Dokument der fokussierten Gruppe (kein Vergleich).
    pub(super) fn outline_doc(&self) -> Option<u64> {
        self.panes.groups.get(&self.panes.focused).and_then(|g| g.active_tab()).filter(|t| t.diff.is_none()).map(|t| t.doc)
    }

    /// Cursor des aktiven Reiters als Position in der Kodierung des Servers.
    fn outline_cursor(&self, doc: u64) -> Option<Pos> {
        let t = self.panes.groups.get(&self.panes.focused)?.active_tab().filter(|t| t.doc == doc)?;
        let d = self.docs.get(&doc)?.doc.as_ref()?;
        let mut sels = t.view.sels.clone()?;
        d.sync(&mut sels);
        let head = sels.primary().head.min(d.len_chars());
        self.smart_lsp_pos(doc, head).map(|(_, _, p)| p)
    }

    /// Zeilen der Gliederung eines Dokuments (leer, solange noch keine Antwort kam).
    pub(crate) fn outline_rows(&self, doc: u64) -> &[Row] {
        self.smart.outline.docs.get(&doc).map(|d| d.rows.as_slice()).unwrap_or(&[])
    }

    /// Je Bild (aus `smart_tick`, nach dem Senden der Änderungen): Gliederung anfragen, wenn sie sichtbar ist und der
    /// Server das Dokument nach der Tipp-Pause in einem neuen Stand kennt; Veraltetes abbrechen. Liefert „bald neu
    /// zeichnen“.
    pub(super) fn outline_tick(&mut self, now: Instant, settings: &crate::lsp::SmartSettings) -> bool {
        self.smart.outline.follow = settings.outline_follow;
        let alive: Vec<u64> = self.docs.keys().copied().collect();
        self.smart.outline.docs.retain(|id, _| alive.contains(id));
        if let Some(j) = &self.smart.outline.jump
            && !alive.contains(&j.doc)
        {
            self.smart.outline.jump = None;
        }
        let wanted = std::mem::take(&mut self.smart.outline.seen);
        let doc = if let Some(j) = &self.smart.outline.jump { Some(j.doc) } else { self.outline_doc() };
        let info = doc.and_then(|d| self.smart_doc_info(d).map(|i| (d, i)));
        // Veraltete Anfrage (anderes Dokument oder neuerer Stand, Ansicht verlassen) abbrechen.
        if let Some(p) = &self.smart.outline.pending {
            let fresh = wanted && info.as_ref().is_some_and(|(d, (_, _, _, rev))| *d == p.doc && *rev == p.rev);
            if !fresh {
                let (key, ticket) = (p.key.clone(), p.ticket);
                if let Some(c) = self.smart.servers.client(&key) {
                    c.cancel_ticket(ticket);
                }
                self.smart.outline.pending = None;
            }
        }
        let Some((doc, (key, uri, _, rev))) = info else { return false };
        if !wanted || !matches!(self.smart.state_of(doc), State::Running(_)) {
            return false;
        }
        if self.smart.outline.pending.is_some() {
            return true;
        }
        let mut again = false;
        if let Some(d) = self.smart.outline.docs.get(&doc).filter(|d| d.rev == rev) {
            // Gleicher Stand: höchstens die eine Nachfrage, nach der Wartezeit und wenn der Server nicht mehr arbeitet
            // (ein laufender Server lässt die Oberfläche ohnehin alle 250 ms nachsehen).
            let Some(at) = d.recheck else { return false };
            let busy = self.smart.servers.client(&key).is_none_or(|c| c.progress.is_some());
            if now < at || busy {
                return false;
            }
            again = true;
        }
        match self.smart_edited_at(doc) {
            Some(at) if now.duration_since(at) < settings.typing_pause() => return true,
            None => return false,
            _ => {}
        }
        let ticket = self.smart_ticket();
        let Some(c) = self.smart.servers.client(&key) else { return false };
        // Klicktest 3.5.0: Der Server startet noch (`initialize` läuft) – die Fähigkeiten sind noch nicht bekannt; nicht
        // „bietet keine Gliederung“ merken, sondern warten.
        if c.state == crate::lsp::client::State::Starting {
            return false;
        }
        let entry = self.smart.outline.docs.entry(doc).or_default();
        entry.recheck = None;
        if !c.supports(FeatureKind::DocumentSymbol) {
            entry.rev = rev;
            entry.status = Status::Unsupported;
            entry.rows.clear();
            return false;
        }
        if c.document_symbols(&uri, ticket) {
            self.smart.outline.pending = Some(Pending { ticket, doc, rev, key, again });
            true
        } else {
            entry.rev = rev;
            entry.status = Status::Failed;
            if !again {
                entry.recheck = Some(now + RECHECK_AFTER);
            }
            false
        }
    }

    /// Antwort einsortieren (aus [`EditorUi::smart_tick`]); `false` = gehört nicht hierher.
    pub(super) fn outline_reply(&mut self, r: &Reply) -> bool {
        let (ticket, result) = match r {
            Reply::Feature { ticket, kind: FeatureKind::DocumentSymbol, result, .. } => (*ticket, Some(result)),
            Reply::Failed { ticket, .. } => (*ticket, None),
            _ => return false,
        };
        if !self.smart.outline.pending.as_ref().is_some_and(|p| p.ticket == ticket) {
            // Eine abgebrochene oder überholte Gliederung wird verworfen; fremde Fehler gehören anderen.
            return matches!(r, Reply::Feature { .. });
        }
        let Some(p) = self.smart.outline.pending.take() else { return true };
        let busy = self.smart.servers.client(&p.key).is_some_and(|c| c.progress.is_some());
        let e = self.smart.outline.docs.entry(p.doc).or_default();
        e.rev = p.rev;
        match result {
            Some(Feature::Symbols { items, cut }) => {
                let rows = flatten(items);
                // Die Nachfrage ersetzt eine volle Liste nicht durch eine leere.
                if !(p.again && rows.is_empty() && !e.rows.is_empty()) {
                    e.rows = rows;
                    e.cut = *cut || e.rows.len() >= MAX_ROWS;
                }
                e.status = Status::Ok;
            }
            _ if p.again && e.status == Status::Ok => {}
            _ => e.status = Status::Failed,
        }
        e.recheck = wants_recheck(e.status, e.rows.is_empty(), busy, p.again).then(|| Instant::now() + RECHECK_AFTER);
        true
    }

    /// Zur Zeile `row` der Gliederung von `doc` springen (Verlauf: Alt+← kommt zurück).
    pub(crate) fn outline_goto(&mut self, doc: u64, row: usize) {
        let Some(pos) = self.outline_rows(doc).get(row).map(|r| r.selection.start) else { return };
        let Some(enc) = self.smart_doc_encoding(doc) else { return };
        self.jump_in_doc(doc, pos, enc);
        self.want_focus = true;
    }

    /// Sprungliste öffnen (Strg+R). Liefert einen Hinweis, wenn es nicht geht.
    pub(crate) fn outline_jump_open(&mut self, g: u64, lang: Lang) -> Option<String> {
        let doc = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).filter(|t| t.diff.is_none()).map(|t| t.doc)?;
        let st = self.smart.state_of(doc);
        if !matches!(st, State::Running(_)) {
            return Some(why_not(&st, lang));
        }
        self.symbols_close();
        self.smart.outline.jump = Some(Jump { group: g, doc, query: String::new(), selected: 0, focus: true, scroll: true, siblings_of: None });
        self.smart.outline.seen = true;
        None
    }

    /// Sprungliste mit den Geschwistern von Symbol `row` öffnen (Brotkrümel, #440); das Symbol ist vorgewählt.
    pub(crate) fn outline_jump_siblings(&mut self, g: u64, row: usize, lang: Lang) -> Option<String> {
        let hint = self.outline_jump_open(g, lang);
        if let Some(j) = self.smart.outline.jump.as_mut() {
            j.siblings_of = Some(row);
            let rows = self.smart.outline.docs.get(&j.doc).map(|d| d.rows.as_slice()).unwrap_or(&[]);
            j.selected = sibling_items(rows, row, "").iter().position(|i| *i == row).unwrap_or(0);
        }
        hint
    }
}

// ------------------------------------------------------------------------------------------------ Oberfläche

/// Umschalter *Dateien*/*Gliederung* über dem linken Bereich.
pub(super) fn tabs(ui: &mut Ui, ed: &mut EditorUi, lang: Lang) {
    ui.horizontal(|ui| {
        for (tab, de, en) in [(LeftTab::Files, "Dateien", "Files"), (LeftTab::Outline, "Gliederung", "Outline"), (LeftTab::Hierarchy, "Hierarchie", "Hierarchy")] {
            let on = ed.smart.outline.tab == tab;
            if ui.selectable_label(on, lang.t(de, en)).clicked() {
                ed.smart.outline.tab = tab;
            }
        }
    });
    ui.add_space(style::S1);
}

/// Reiter *Gliederung*: Filterfeld und die Symbole des aktiven Dokuments.
pub(super) fn panel(ui: &mut Ui, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    crate::app::tutorial::spot_rect(ui, crate::app::tutorial::Spot::EditorOutline, ui.available_rect_before_wrap());
    ed.smart.outline.seen = true;
    let dim = style::dim(ui);
    let Some(doc) = ed.outline_doc() else {
        ui.label(RichText::new(lang.t("Keine Datei offen.", "No file open.")).small().color(dim));
        return;
    };
    let st = ed.smart.state_of(doc);
    if !matches!(st, State::Running(_)) {
        ui.add(egui::Label::new(RichText::new(why_not(&st, lang)).small().color(dim)).wrap());
        return;
    }
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 26.0).max(60.0);
        ui.add(egui::TextEdit::singleline(&mut ed.smart.outline.filter).hint_text(lang.t("Filter …", "Filter …")).desired_width(w));
        if !ed.smart.outline.filter.is_empty() && ui.small_button("✕").on_hover_text(lang.t("Filter löschen", "Clear filter")).clicked() {
            ed.smart.outline.filter.clear();
        }
    });
    let status = ed.smart.outline.docs.get(&doc).map(|d| d.status).unwrap_or_default();
    let has_rows = !ed.outline_rows(doc).is_empty();
    let waiting = ed.smart.outline.pending.is_some() || ed.smart.outline.docs.get(&doc).is_none();
    if !has_rows {
        ui.add_space(style::S1);
        let msg = match (status, waiting) {
            (Status::Unsupported, _) => lang.t("Der Sprachserver bietet keine Gliederung an.", "The language server offers no outline."),
            (Status::Failed, false) => lang.t("Keine Antwort des Sprachservers.", "No answer from the language server."),
            (_, true) => lang.t("Lädt …", "Loading …"),
            _ => lang.t("Keine Symbole in dieser Datei.", "No symbols in this file."),
        };
        ui.label(RichText::new(msg).small().color(dim));
        return;
    }
    let rows: Vec<Row> = ed.outline_rows(doc).to_vec();
    let vis = visible(&rows, &ed.smart.outline.filter);
    let follow = ed.smart.outline.follow;
    let current = if follow { ed.outline_cursor(doc).and_then(|p| innermost(&rows, p)) } else { None };
    // Zur Zeile des Cursors rollen, wenn sie wechselt.
    let row_h = ui.text_style_height(&egui::TextStyle::Small) + 4.0;
    let step = row_h + ui.spacing().item_spacing.y;
    let target = current.filter(|c| ed.smart.outline.scrolled != Some((doc, *c))).and_then(|c| vis.iter().position(|v| *v == c).map(|p| (c, p)));
    let mut goto: Option<usize> = None;
    let mut area = egui::ScrollArea::vertical().id_salt("ed_outline_scroll").auto_shrink([false, false]);
    if let Some((_, p)) = target {
        area = area.vertical_scroll_offset((p as f32 * step - ui.available_height() * 0.4).max(0.0));
    }
    let pal = super::text::code_palette(&style::ui());
    area.show_rows(ui, row_h, vis.len(), |ui, range| {
        for k in range {
            let i = vis[k];
            let r = &rows[i];
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            if Some(i) == current {
                ui.painter().rect_filled(rect, 2.0, style::ui().selection_bg.gamma_multiply(0.6));
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, 2.0, ui.visuals().widgets.hovered.weak_bg_fill);
            }
            row_paint(ui, rect, r, pal[kind_tok(r.kind).index()], dim);
            let tip = row_tip(&rows, i, lang);
            if resp.on_hover_text(tip).clicked() {
                goto = Some(i);
            }
        }
    });
    if let Some((c, _)) = target {
        ed.smart.outline.scrolled = Some((doc, c));
    }
    if ed.smart.outline.docs.get(&doc).is_some_and(|d| d.cut) {
        ui.label(RichText::new(lang.t("Gekürzt: sehr viele Symbole.", "Shortened: very many symbols.")).small().color(dim));
    }
    if let Some(i) = goto {
        cmds.push(Cmd::OutlineGoto(doc, i));
    }
}

/// Tooltip einer Zeile: Art, Umgebung, Detail.
fn row_tip(rows: &[Row], i: usize, lang: Lang) -> String {
    let r = &rows[i];
    let mut t = kind_name(r.kind, lang).to_string();
    let p = path_of(rows, i);
    if !p.is_empty() {
        t.push_str(&format!(" · {p}"));
    }
    if let Some(d) = r.detail.as_ref().filter(|d| !d.is_empty()) {
        t.push_str(&format!("\n{d}"));
    }
    if r.deprecated {
        t.push_str(&format!("\n{}", lang.t("veraltet", "deprecated")));
    }
    t
}

/// Zeile zeichnen: Einzug, Kürzel der Art in der Farbe der Klasse, Name, Detail gedämpft.
pub(super) fn row_paint(ui: &Ui, rect: egui::Rect, r: &Row, tag_color: egui::Color32, dim: egui::Color32) {
    let p = ui.painter().with_clip_rect(rect);
    let font = egui::TextStyle::Small.resolve(ui.style());
    let mono = egui::TextStyle::Monospace.resolve(ui.style());
    let text = ui.visuals().text_color();
    let x0 = rect.left() + 4.0 + (r.depth.min(12) as f32) * 12.0;
    let mid = rect.center().y;
    let tag = p.text(egui::pos2(x0, mid), Align2::LEFT_CENTER, kind_tag(r.kind), egui::FontId::new(font.size, mono.family.clone()), tag_color);
    let g = p.layout_no_wrap(r.name.clone(), font.clone(), text);
    let nx = tag.right() + 6.0;
    let name_rect = egui::Rect::from_min_size(egui::pos2(nx, mid - g.size().y / 2.0), g.size());
    p.galley(name_rect.min, g, text);
    if r.deprecated {
        p.line_segment([egui::pos2(name_rect.left(), mid), egui::pos2(name_rect.right(), mid)], egui::Stroke::new(1.0_f32, text));
    }
    if let Some(d) = r.detail.as_ref().filter(|d| !d.is_empty()) {
        p.text(egui::pos2(name_rect.right() + 8.0, mid), Align2::LEFT_CENTER, d.chars().take(80).collect::<String>(), font, dim);
    }
}

/// Sprungliste mit Suche (Strg+R): Eingabefeld, Treffer, Pfeile/Enter/Esc. Als freies Fenster über dem Editor.
pub(super) fn jump_popup(ctx: &egui::Context, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let Some(j) = ed.smart.outline.jump.as_ref() else { return };
    let (doc, group) = (j.doc, j.group);
    ed.smart.outline.seen = true;
    let rows: Vec<Row> = ed.outline_rows(doc).to_vec();
    let waiting = ed.smart.outline.pending.is_some() || ed.smart.outline.docs.get(&doc).is_none();
    let status = ed.smart.outline.docs.get(&doc).map(|d| d.status).unwrap_or_default();
    let query_before = ed.smart.outline.jump.as_ref().map(|j| j.query.clone()).unwrap_or_default();
    let siblings = ed.smart.outline.jump.as_ref().and_then(|j| j.siblings_of);
    let items = match siblings {
        Some(r) => sibling_items(&rows, r, &query_before),
        None => jump_items(&rows, &query_before),
    };
    // Tasten vor dem Eingabefeld verbrauchen, damit das Feld sie nicht als Cursorbewegung nimmt.
    let (down, up, page_down, page_up, enter) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::PageDown),
            i.consume_key(Modifiers::NONE, Key::PageUp),
            i.consume_key(Modifiers::NONE, Key::Enter),
        )
    });
    let mut chosen: Option<usize> = None;
    let mut clicked_row: Option<usize> = None;
    let id = style::salted(Id::new(("ed_outline_jump", group)));
    let field = id.with("field");
    let mut query = query_before.clone();
    let mut selected = ed.smart.outline.jump.as_ref().map(|j| j.selected).unwrap_or(0);
    let (focus, scroll) = ed.smart.outline.jump.as_ref().map(|j| (j.focus, j.scroll)).unwrap_or_default();
    let n = items.len();
    if n > 0 {
        if down {
            selected = (selected + 1).min(n - 1);
        }
        if up {
            selected = selected.saturating_sub(1);
        }
        if page_down {
            selected = (selected + JUMP_ROWS).min(n - 1);
        }
        if page_up {
            selected = selected.saturating_sub(JUMP_ROWS);
        }
    }
    selected = selected.min(n.saturating_sub(1));
    if enter && n > 0 {
        chosen = Some(items[selected]);
    }
    let pal = super::text::code_palette(&style::ui());
    let dim = ctx.style().visuals.weak_text_color();
    let moved = down || up || page_down || page_up;
    let r = egui::Area::new(id).order(egui::Order::Foreground).anchor(Align2::CENTER_TOP, Vec2::new(0.0, 90.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new(lang.t("Gehe zu Symbol", "Go to symbol")).small().strong());
            let te = ui.add(egui::TextEdit::singleline(&mut query).id(field).hint_text(lang.t("Name eingeben …", "Type a name …")).desired_width(f32::INFINITY));
            if focus {
                te.request_focus();
            }
            let h = ui.text_style_height(&egui::TextStyle::Small) + 6.0;
            if n == 0 {
                let msg = match (status, waiting) {
                    (Status::Unsupported, _) => lang.t("Der Sprachserver bietet keine Gliederung an.", "The language server offers no outline."),
                    (Status::Failed, false) => lang.t("Keine Antwort des Sprachservers.", "No answer from the language server."),
                    (_, true) => lang.t("Lädt …", "Loading …"),
                    _ if !query.trim().is_empty() => lang.t("Kein Treffer.", "No match."),
                    _ => lang.t("Keine Symbole in dieser Datei.", "No symbols in this file."),
                };
                ui.label(RichText::new(msg).small().color(dim));
                return;
            }
            let mut area = egui::ScrollArea::vertical().id_salt("ed_outline_jump_scroll").max_height(h * JUMP_ROWS as f32).auto_shrink([false, true]);
            if moved || scroll {
                let step = h + ui.spacing().item_spacing.y;
                area = area.vertical_scroll_offset((selected as f32 * step - h * (JUMP_ROWS as f32 / 2.0)).max(0.0));
            }
            area.show_rows(ui, h, n, |ui, range| {
                for k in range {
                    let i = items[k];
                    let r = &rows[i];
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::click());
                    if k == selected {
                        ui.painter().rect_filled(rect, 2.0, style::ui().selection_bg.gamma_multiply(0.7));
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 2.0, ui.visuals().widgets.hovered.weak_bg_fill);
                    }
                    let mut shown = r.clone();
                    shown.depth = 0;
                    let path = path_of(&rows, i);
                    if !path.is_empty() {
                        shown.detail = Some(path);
                    }
                    row_paint(ui, rect, &shown, pal[kind_tok(r.kind).index()], dim);
                    if resp.clicked() {
                        clicked_row = Some(i);
                    }
                }
            });
        });
    });
    if let Some(i) = clicked_row {
        chosen = Some(i);
    }
    // Klick daneben schließt.
    let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !r.response.rect.contains(p)));
    if let Some(jm) = ed.smart.outline.jump.as_mut() {
        if query != jm.query {
            jm.query = query;
            jm.selected = 0;
            jm.scroll = true;
        } else {
            jm.selected = selected;
            jm.scroll = false;
        }
        jm.focus = false;
    }
    if let Some(i) = chosen {
        cmds.push(Cmd::OutlineJumpClose);
        cmds.push(Cmd::OutlineGoto(doc, i));
    } else if outside {
        cmds.push(Cmd::OutlineJumpClose);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::features::parse_symbols;
    use serde_json::json;

    fn sp(l0: u32, c0: u32, l1: u32, c1: u32) -> Span {
        Span { start: Pos { line: l0, character: c0 }, end: Pos { line: l1, character: c1 } }
    }

    fn sample() -> Vec<Row> {
        let v = json!([
            {"name": "Server", "kind": 5, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 20, "character": 1}}, "selectionRange": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 12}}, "children": [
                {"name": "start", "kind": 6, "detail": "()", "range": {"start": {"line": 2, "character": 4}, "end": {"line": 8, "character": 5}}, "selectionRange": {"start": {"line": 2, "character": 8}, "end": {"line": 2, "character": 13}}},
                {"name": "stop", "kind": 6, "range": {"start": {"line": 10, "character": 4}, "end": {"line": 12, "character": 5}}, "selectionRange": {"start": {"line": 10, "character": 8}, "end": {"line": 10, "character": 12}}}
            ]},
            {"name": "main", "kind": 12, "range": {"start": {"line": 22, "character": 0}, "end": {"line": 30, "character": 1}}, "selectionRange": {"start": {"line": 22, "character": 3}, "end": {"line": 22, "character": 7}}}
        ]);
        flatten(&parse_symbols(&v).0)
    }

    #[test]
    fn nested_symbols_flatten_depth_first_with_parents() {
        let rows = sample();
        assert_eq!(rows.iter().map(|r| (r.name.as_str(), r.depth, r.parent)).collect::<Vec<_>>(), vec![("Server", 0, None), ("start", 1, Some(0)), ("stop", 1, Some(0)), ("main", 0, None)]);
        assert_eq!(rows[1].detail.as_deref(), Some("()"));
        assert_eq!(path_of(&rows, 1), "Server");
        assert_eq!(path_of(&rows, 0), "");
    }

    #[test]
    fn flat_symbol_information_keeps_its_container() {
        let v = json!([{"name": "f", "kind": 12, "containerName": "mod_a", "location": {"uri": "file:///c:/p/a.c", "range": {"start": {"line": 1, "character": 0}, "end": {"line": 3, "character": 1}}}}]);
        let rows = flatten(&parse_symbols(&v).0);
        assert_eq!((rows.len(), rows[0].depth, path_of(&rows, 0).as_str()), (1, 0, "mod_a"));
    }

    #[test]
    fn flattening_is_capped() {
        let one = Symbol { name: "x".into(), detail: None, kind: SymbolKind::Function, deprecated: false, range: sp(0, 0, 0, 1), selection: sp(0, 0, 0, 1), container: None, uri: None, children: vec![] };
        let many = vec![one; MAX_ROWS + 50];
        assert_eq!(flatten(&many).len(), MAX_ROWS);
    }

    #[test]
    fn the_cursor_picks_the_innermost_symbol() {
        let rows = sample();
        let at = |l: u32, c: u32| innermost(&rows, Pos { line: l, character: c }).map(|i| rows[i].name.as_str());
        assert_eq!(at(3, 0), Some("start"));
        assert_eq!(at(9, 0), Some("Server"), "zwischen den Methoden: die Klasse");
        assert_eq!(at(11, 2), Some("stop"));
        assert_eq!(at(25, 0), Some("main"));
        assert_eq!(at(21, 0), None, "zwischen den Symbolen");
        assert_eq!(at(8, 5), Some("start"), "Ende zählt mit");
    }

    #[test]
    fn nested_flat_lists_pick_the_later_start() {
        let mk = |n: &str, r: Span| Row { depth: 0, name: n.into(), detail: None, kind: SymbolKind::Function, deprecated: false, range: r, selection: r, parent: None, container: None };
        let rows = vec![mk("outer", sp(0, 0, 10, 0)), mk("inner", sp(2, 0, 4, 0))];
        assert_eq!(innermost(&rows, Pos { line: 3, character: 0 }), Some(1));
    }

    #[test]
    fn fuzzy_matching_ignores_case_and_space_and_ranks_sensibly() {
        assert_eq!(fuzzy("", "anything"), Some(0));
        assert!(fuzzy("srv", "Server").is_some());
        assert!(fuzzy("SERVER", "server").is_some());
        assert_eq!(fuzzy("xyz", "Server"), None);
        assert_eq!(fuzzy("rs", "Server"), None, "nach dem r kommt kein s mehr");
        assert_eq!(fuzzy("sr", "Server"), Some(fuzzy("s r", "Server").unwrap()), "Leerraum zählt nicht");
        // zusammenhängend und am Anfang schlägt verstreut
        assert!(fuzzy("sta", "start").unwrap() > fuzzy("sta", "s_t_a_x").unwrap());
        assert!(fuzzy("stop", "stop").unwrap() > fuzzy("stop", "a_long_stopping_name").unwrap());
        // Reihenfolge der Buchstaben zählt
        assert_eq!(fuzzy("ba", "ab"), None);
        assert!(fuzzy("ä", "Äpfel").is_some());
    }

    #[test]
    fn the_filter_keeps_matches_with_their_parents() {
        let rows = sample();
        assert_eq!(visible(&rows, ""), vec![0, 1, 2, 3]);
        assert_eq!(visible(&rows, "stop"), vec![0, 2], "Treffer samt Elternteil");
        assert_eq!(visible(&rows, "main"), vec![3]);
        assert_eq!(visible(&rows, "zzz"), Vec::<usize>::new());
        assert_eq!(visible(&rows, "  "), vec![0, 1, 2, 3], "nur Leerraum = kein Filter");
    }

    #[test]
    fn the_jump_list_is_in_document_order_without_a_query_and_ranked_with_one() {
        let rows = sample();
        assert_eq!(jump_items(&rows, ""), vec![0, 1, 2, 3]);
        assert_eq!(jump_items(&rows, "st"), vec![1, 2], "„Server“ hat kein t");
        assert_eq!(jump_items(&rows, "sv"), vec![0], "unscharf");
        assert_eq!(jump_items(&rows, "mai"), vec![3]);
        assert_eq!(jump_items(&rows, "stop")[0], 2);
        let big: Vec<Row> = (0..JUMP_MAX + 40).map(|i| Row { depth: 0, name: format!("n{i}"), detail: None, kind: SymbolKind::Variable, deprecated: false, range: sp(i as u32, 0, i as u32, 1), selection: sp(i as u32, 0, i as u32, 1), parent: None, container: None }).collect();
        assert_eq!(jump_items(&big, "").len(), JUMP_MAX);
    }

    #[test]
    fn every_kind_has_a_tag_a_name_and_a_colour_class() {
        for n in 1..=26 {
            let k = SymbolKind::from_num(n);
            assert!(!kind_tag(k).is_empty(), "{k:?}");
            assert!(!kind_name(k, Lang::De).is_empty() && !kind_name(k, Lang::En).is_empty());
            let _ = kind_tok(k);
        }
        assert_eq!(kind_tag(SymbolKind::Function), "fn");
        assert_eq!(kind_tok(SymbolKind::Class), Tok::Type);
        assert_eq!(kind_name(SymbolKind::Method, Lang::De), "Methode");
        assert_eq!(kind_name(SymbolKind::Method, Lang::En), "Method");
    }

    #[test]
    fn every_non_running_state_explains_itself_in_both_languages() {
        let states = [
            State::Off,
            State::NeedsTrust("p".into()),
            State::NotNow("p".into()),
            State::NoServer,
            State::TooLarge,
            State::Unsupported,
            State::Resolving,
            State::CrashedOff("rust".into()),
            State::Stopped("x".into()),
        ];
        for s in states {
            let (de, en) = (why_not(&s, Lang::De), why_not(&s, Lang::En));
            assert!(!de.is_empty() && !en.is_empty() && de != en, "{s:?}");
        }
        assert_eq!(why_not(&State::Running((String::new(), std::path::PathBuf::new())), Lang::En), "");
    }

    #[test]
    fn without_smart_mode_nothing_is_requested_and_the_jump_list_explains() {
        let mut ed = EditorUi::default();
        let a = ed.new_untitled(Some("fn a() {}\n"));
        ed.docs.get_mut(&a).unwrap().ensure_loaded(&super::super::EditorPrefs::default());
        let g = ed.panes.focused;
        ed.smart.outline.seen = true;
        assert!(!ed.outline_tick(Instant::now(), &crate::lsp::SmartSettings::default()));
        assert!(ed.smart.outline.pending.is_none());
        let hint = ed.outline_jump_open(g, Lang::En).expect("Hinweis");
        assert!(hint.contains("Smart"), "{hint}");
        assert!(ed.smart.outline.jump.is_none());
    }

    /// Ende zu Ende mit dem Ersatz-Server (`examples/fake_lsp.rs`): erst nach der Tipp-Pause, einmal je Stand, nur wenn
    /// sichtbar; Sprung über den Verlauf. Ohne den Ersatz-Server übersprungen.
    #[test]
    fn outline_is_requested_after_the_pause_once_per_revision_and_jumps_through_history() {
        use super::super::EditorPrefs;
        use crate::lsp::{self, servers};
        use std::time::Duration;
        let Some(exe) = crate::lsp::client::tests::fake_server_exe() else {
            eprintln!("fake_lsp fehlt – übersprungen");
            return;
        };
        let dir = crate::lsp::client::tests::temp_root().join(format!("pd-smart-outline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let proj = dir.join("proj");
        std::fs::create_dir_all(proj.join(".git")).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[package]
").unwrap();
        std::fs::write(proj.join("main.rs"), "fn main() {}
fn other() {}
").unwrap();
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let mut ed = EditorUi::default();
        ed.smart.test_resolve = Some(servers::Launch { program: exe.clone(), args: vec![], found: exe, rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None });
        ed.smart_trust(&proj, &data).unwrap();
        let prefs = EditorPrefs::default();
        let mut settings = lsp::SmartSettings::default();
        settings.typing_pause_ms = 300;
        let id = ed.open_path(&proj.join("main.rs"), false);
        ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&prefs);
        ed.set_doc_mode(id, Some(crate::editor::syntax::Mode::Smart));
        let t0 = Instant::now();
        let tick = |ed: &mut EditorUi, seen: bool| {
            ed.smart.outline.seen = seen;
            ed.smart_tick(&prefs, &settings, &data);
            std::thread::sleep(Duration::from_millis(10));
        };
        while !matches!(ed.smart.state_of(id), State::Running(_)) || ed.smart_doc_info(id).is_none() {
            tick(&mut ed, false);
            assert!(t0.elapsed() < Duration::from_secs(60), "Server läuft nicht");
        }
        // unsichtbar: keine Anfrage
        for _ in 0..30 {
            tick(&mut ed, false);
        }
        assert!(ed.outline_rows(id).is_empty() && ed.smart.outline.pending.is_none());
        // sichtbar: Gliederung kommt (Name main, verschachtelt, Detail = Zahl der Anfragen)
        let t1 = Instant::now();
        while ed.outline_rows(id).is_empty() {
            tick(&mut ed, true);
            assert!(t1.elapsed() < Duration::from_secs(60), "keine Gliederung");
        }
        let rows = ed.outline_rows(id).to_vec();
        assert_eq!((rows.len(), rows[0].name.as_str(), rows[1].name.as_str(), rows[1].depth, rows[0].detail.as_deref()), (2, "main", "inner", 1, Some("1")));
        // Sprung zu `inner` (Spalte 10), Verlauf: Alt+← kommt zurück
        ed.outline_goto(id, 1);
        assert_eq!(ed.here().map(|p| (p.line, p.col)), Some((0, 10)));
        assert!(ed.nav_step(true));
        assert_eq!(ed.here().map(|p| (p.line, p.col)), Some((0, 0)));
        // unverändert: keine zweite Anfrage
        for _ in 0..30 {
            tick(&mut ed, true);
        }
        assert_eq!(ed.outline_rows(id)[0].detail.as_deref(), Some("1"), "einmal je Stand");
        assert!(ed.smart.outline.docs[&id].recheck.is_none(), "volle Antwort ohne laufende Arbeit: keine Nachfrage");
        // Nachfrage (Klicktest 3.5.0: leere bzw. frühe Antwort): genau einmal zum selben Stand
        ed.smart.outline.docs.get_mut(&id).unwrap().recheck = Some(Instant::now());
        let t3 = Instant::now();
        while ed.outline_rows(id)[0].detail.as_deref() != Some("2") {
            tick(&mut ed, true);
            assert!(t3.elapsed() < Duration::from_secs(60), "keine Nachfrage");
        }
        assert!(ed.smart.outline.docs[&id].recheck.is_none(), "nur einmal");
        for _ in 0..30 {
            tick(&mut ed, true);
        }
        assert_eq!(ed.outline_rows(id)[0].detail.as_deref(), Some("2"), "danach nicht noch einmal");
        // Änderung: erst nach der Pause neu (nie sofort), dann mit der Zahl 3
        {
            let e = ed.docs.get_mut(&id).unwrap();
            let d = e.doc.as_mut().unwrap();
            let mut sels = d.new_selections(0);
            d.insert_text(&mut sels, "// x
", crate::editor::history::EditOrigin::User);
        }
        let t2 = Instant::now();
        tick(&mut ed, true);
        assert_eq!(ed.outline_rows(id)[0].detail.as_deref(), Some("2"), "sofort nach dem Tippen keine neue Anfrage");
        while ed.outline_rows(id)[0].detail.as_deref() != Some("3") {
            tick(&mut ed, true);
            assert!(t2.elapsed() < Duration::from_secs(60), "keine neue Gliederung");
        }
        assert!(t2.elapsed() >= Duration::from_millis(250), "nach der Tipp-Pause: {:?}", t2.elapsed());
        // Sprungliste öffnen
        let g = ed.panes.focused;
        assert_eq!(ed.outline_jump_open(g, Lang::En), None);
        assert_eq!(ed.smart.outline.jump.as_ref().map(|j| j.doc), Some(id));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn outline_tab_defaults_to_files_and_follow_to_on() {
        let o = Outline::default();
        assert_eq!((o.tab, o.follow, o.filter.as_str()), (LeftTab::Files, true, ""));
    }

    /// Klicktest 3.5.0: Beim ersten Öffnen kam die Gliederung zu früh (Server startete noch bzw. indexierte) und wurde
    /// zum selben Stand nie wieder angefragt.
    #[test]
    fn early_empty_or_failed_answers_are_asked_again_once() {
        assert!(!wants_recheck(Status::Ok, false, false, false), "volle Antwort, Server ruhig");
        assert!(wants_recheck(Status::Ok, true, false, false), "leer");
        assert!(wants_recheck(Status::Failed, false, false, false), "gescheitert");
        assert!(wants_recheck(Status::Ok, false, true, false), "während `$/progress`");
        assert!(!wants_recheck(Status::Ok, true, true, true), "die Nachfrage selbst fragt nicht noch einmal");
        assert!(!wants_recheck(Status::Failed, true, false, true));
    }
}
