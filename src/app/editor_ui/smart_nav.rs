//! Smart-Modus, Navigation (#397, 3.5.0): Gehe zu Definition (F12, Strg+Klick – öffnet die Datei bei Bedarf in einem
//! Reiter), Vorschau im Text (Alt+F12), alle Verweise in einer Liste unten (Umschalt+F12, wie die Problemliste),
//! zurück/vor (Alt+←/→ und die Maus-Seitentasten). Die Anfragen stellt [`crate::lsp::client::Client`]; hier nur, was
//! mit den Antworten geschieht. Dateien außerhalb des Projekts werden nur geöffnet (gelesen), nie geändert; Ziele ohne
//! erlaubten Pfad (Netzwerk, andere Schemata) springen nicht.

use super::EditorUi;
use super::smart::State;
use super::smart_link::{UsagesOutcome, points_at, usages_outcome};
use crate::lsp::client::{Feature, Reply};
use crate::lsp::features::{FeatureKind, Location};
use crate::lsp::proto::{Encoding, Pos};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

/// Höchstzahl der Orte im Verlauf zurück/vor.
const HISTORY: usize = 100;
/// Größte Datei, deren Zeilen für Vorschau und Verweisliste von der Platte gelesen werden.
const PREVIEW_BYTES: u64 = 4 * 1024 * 1024;
/// Zeilen der Vorschau.
pub(super) const PEEK_LINES: usize = 14;

/// Ein Ort im Verlauf.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Place {
    pub doc: u64,
    pub path: Option<PathBuf>,
    pub line: usize,
    pub col: usize,
}

/// Wozu eine Anfrage gestellt wurde.
#[derive(Clone, Debug)]
pub(super) enum Ask {
    /// Gehe zu Definition; `usages` (#429): steht der Cursor auf der Deklaration, zeigt es stattdessen die Verwendungen.
    Goto { peek: Option<(u64, u64)>, usages: Option<UsagesAsk> },
    /// Verweisliste; `usages`: Verwendungen einer Deklaration (eine = Sprung, mehrere = Liste mit Tastatur).
    References { title: String, usages: bool },
    /// Strg gedrückt über einem Wort (#428): kann Strg+Klick hier etwas tun?
    Link { word: std::ops::Range<usize>, pos: Pos, rev: u64, usages: bool },
}

/// Angaben für die Verwendungssuche nach „Gehe zu“ (#429).
#[derive(Clone, Debug)]
pub(super) struct UsagesAsk {
    pub key: crate::lsp::Key,
    pub uri: String,
    pub pos: Pos,
    pub title: String,
}

/// Ein Eintrag der Verweisliste.
#[derive(Clone, Debug)]
pub(crate) struct RefItem {
    pub loc: Location,
    pub title: String,
    /// Inhalt der Zeile (sobald gelesen).
    pub preview: Option<String>,
}

/// Verweisliste unten.
#[derive(Default)]
pub(crate) struct RefList {
    pub title: String,
    pub items: Vec<RefItem>,
    pub waiting: bool,
    pub enc: Encoding,
    /// Liste der Verwendungen (#429): Pfeiltasten, Eingabe öffnet, Esc schließt (bis ein Klick in den Text kommt).
    pub kbd: bool,
    /// Gewählter Eintrag (nur mit `kbd`).
    pub sel: usize,
    /// Die Ansicht soll zum gewählten Eintrag rollen.
    pub scroll: bool,
    /// Zeilen geschlossener Dateien im Hintergrund lesen: (Index, Zeile).
    rx: Option<mpsc::Receiver<Vec<(usize, String)>>>,
}

/// Vorschau einer Definition im Text.
pub(crate) struct Peek {
    pub group: u64,
    pub doc: u64,
    pub loc: Location,
    pub enc: Encoding,
    /// Erste Zeile der Ausschnitts (ab 0) und die Zeilen; `Err` = nicht lesbar.
    pub lines: Option<Result<(usize, Vec<String>), String>>,
    rx: Option<mpsc::Receiver<Result<(usize, Vec<String>), String>>>,
}

#[derive(Default)]
pub(crate) struct Nav {
    pub back: Vec<Place>,
    pub forward: Vec<Place>,
    pub(super) asked: HashMap<u64, (u64, Ask)>,
    /// Strg-Link (#428).
    pub link: super::smart_link::LinkState,
    /// Sprung, der auf das Laden des Dokuments wartet: (Dokument, Position, Kodierung).
    jump: Option<(u64, Pos, Encoding)>,
    pub refs: Option<RefList>,
    pub refs_open: bool,
    pub peek: Option<Peek>,
}

#[cfg(test)]
impl Nav {
    /// Wartet kein Sprung mehr auf das Laden seines Dokuments? (Tests)
    pub(super) fn jump_done(&self) -> bool {
        self.jump.is_none()
    }
}

/// Ausschnitt um `line` aus einem Text (Zeilen ab `first`).
fn excerpt(text: &str, line: usize) -> (usize, Vec<String>) {
    let first = line.saturating_sub(2);
    (first, text.lines().skip(first).take(PEEK_LINES).map(|l| l.chars().take(400).collect()).collect())
}

/// Datei im Hintergrund lesen (nie im UI-Thread; WSL-Dateien könnten die VM starten).
pub(super) fn read_lines_bg(path: PathBuf) -> Result<String, String> {
    let m = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if m.len() > PREVIEW_BYTES {
        return Err("too large".into());
    }
    let b = std::fs::read(&path).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}

impl EditorUi {
    /// Aktives Dokument der Gruppe im Smart-Modus (sonst Hinweis).
    fn smart_doc_of(&self, g: u64) -> Result<u64, &'static (&'static str, &'static str)> {
        const NOT: (&str, &str) = ("Gehe zu und Verweise gibt es im Smart-Modus (Statusleiste).", "Go to and references work in smart mode (status bar).");
        let d = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).filter(|t| t.diff.is_none()).map(|t| t.doc).ok_or(&NOT)?;
        if matches!(self.smart.state_of(d), State::Running(_)) { Ok(d) } else { Err(&NOT) }
    }

    /// Ort des Cursors der fokussierten Gruppe (für den Verlauf).
    pub(super) fn here(&self) -> Option<Place> {
        let t = self.panes.groups.get(&self.panes.focused)?.active_tab()?;
        let d = self.docs.get(&t.doc)?;
        let (line, col) = t.view.cursor_linecol(d);
        Some(Place { doc: t.doc, path: d.path.clone(), line, col })
    }

    /// Gehe zu (Definition/Deklaration/Typ/Implementierung); `peek` = Vorschau im Text statt Sprung. Liefert einen
    /// Hinweis, wenn es nicht geht.
    ///
    /// `usages` (#429, nur Definition ohne Vorschau): zeigt die Antwort auf die Stelle des Cursors selbst, steht er auf der
    /// Deklaration, und die Verwendungen kommen statt des Sprungs.
    pub(crate) fn smart_goto(&mut self, g: u64, kind: FeatureKind, peek: bool, usages: bool, lang: crate::state::Lang) -> Option<String> {
        let doc = match self.smart_doc_of(g) {
            Ok(d) => d,
            Err(t) => return Some(lang.t(t.0, t.1).to_string()),
        };
        let (key, uri, pos, head) = self.smart_pos(doc, g)?;
        let ask_usages = (usages && !peek && kind == FeatureKind::Definition).then(|| {
            let title = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| d.slice_string(crate::editor::text::word_range_at(d.rope(), head))).unwrap_or_default();
            UsagesAsk { key: key.clone(), uri: uri.clone(), pos, title: title.trim().to_string() }
        });
        let ticket = self.smart_ticket();
        let c = self.smart.servers.client(&key)?;
        if !c.goto(kind, &uri, pos, ticket) {
            return Some(lang.t("Der Sprachserver kann das nicht.", "The language server does not support this.").to_string());
        }
        self.smart.nav.asked.insert(ticket, (doc, Ask::Goto { peek: peek.then_some((g, doc)), usages: ask_usages }));
        None
    }

    /// Alle Verweise in der Liste unten.
    pub(crate) fn smart_references(&mut self, g: u64, lang: crate::state::Lang) -> Option<String> {
        let doc = match self.smart_doc_of(g) {
            Ok(d) => d,
            Err(t) => return Some(lang.t(t.0, t.1).to_string()),
        };
        let (key, uri, pos, head) = self.smart_pos(doc, g)?;
        let word = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| {
            let w = crate::editor::text::word_range_at(d.rope(), head);
            d.slice_string(w)
        });
        let ticket = self.smart_ticket();
        let c = self.smart.servers.client(&key)?;
        let enc = c.caps.encoding;
        if !c.references(&uri, pos, true, ticket) {
            return Some(lang.t("Der Sprachserver kann das nicht.", "The language server does not support this.").to_string());
        }
        let title = word.filter(|w| !w.trim().is_empty()).unwrap_or_default();
        self.smart.nav.asked.insert(ticket, (doc, Ask::References { title: title.clone(), usages: false }));
        self.smart.nav.refs = Some(RefList { title, items: Vec::new(), waiting: true, enc, ..Default::default() });
        self.smart.nav.refs_open = true;
        None
    }

    /// Verwendungen der Deklaration anfragen (#429); die Liste öffnet erst, wenn es mehrere gibt.
    fn request_usages(&mut self, doc: u64, u: UsagesAsk) {
        let t = crate::state::t;
        let ticket = self.smart_ticket();
        let enc = self.smart_encoding(doc);
        let asked = self.smart.servers.client(&u.key).is_some_and(|c| c.references(&u.uri, u.pos, false, ticket));
        if !asked {
            self.set_hint(t("Der Sprachserver kann das nicht.", "The language server does not support this.").to_string());
            return;
        }
        self.smart.nav.asked.insert(ticket, (doc, Ask::References { title: u.title.clone(), usages: true }));
        self.smart.nav.refs = Some(RefList { title: u.title, waiting: true, enc, ..Default::default() });
    }

    /// Eintrag der Verwendungsliste wählen (Pfeiltasten).
    pub(crate) fn refs_move(&mut self, down: bool) {
        if let Some(l) = self.smart.nav.refs.as_mut().filter(|l| l.kbd && !l.items.is_empty()) {
            l.sel = if down { (l.sel + 1).min(l.items.len() - 1) } else { l.sel.saturating_sub(1) };
            l.scroll = true;
        }
    }

    /// Verwendungsliste: ist sie für die Tastatur offen?
    pub(crate) fn refs_keyboard(&self) -> bool {
        self.smart.nav.refs_open && self.smart.nav.refs.as_ref().is_some_and(|l| l.kbd)
    }

    /// Gewählter Eintrag der Verwendungsliste.
    pub(crate) fn refs_selected(&self) -> Option<usize> {
        self.smart.nav.refs.as_ref().filter(|l| l.kbd).map(|l| l.sel)
    }

    /// Verweisliste schließen.
    pub(crate) fn refs_close(&mut self) {
        self.smart.nav.refs_open = false;
        if let Some(l) = self.smart.nav.refs.as_mut() {
            l.kbd = false;
        }
    }

    /// Die Tastatur gehört wieder dem Text (Klick hinein).
    pub(crate) fn refs_release_keyboard(&mut self) {
        if let Some(l) = self.smart.nav.refs.as_mut() {
            l.kbd = false;
        }
    }

    /// Antwort einsortieren (aus [`EditorUi::smart_tick`]); `false` = gehört nicht hierher.
    pub(super) fn nav_reply(&mut self, r: &Reply) -> bool {
        let t = crate::state::t;
        let (ticket, result) = match r {
            Reply::Feature { ticket, result, .. } => (*ticket, Some(result)),
            Reply::Failed { ticket, .. } => (*ticket, None),
            _ => return false,
        };
        let Some((doc, ask)) = self.smart.nav.asked.remove(&ticket) else { return false };
        if let Ask::Link { word, pos, rev, usages } = ask {
            self.link_reply(ticket, doc, word, pos, rev, usages, result);
            return true;
        }
        let enc = self.smart_encoding(doc);
        let locs: Vec<Location> = match result {
            Some(Feature::Locations(l)) => l.clone(),
            _ => Vec::new(),
        };
        match ask {
            Ask::Link { .. } => {}
            Ask::Goto { peek, usages } => {
                // #429: Die Antwort zeigt auf die Stelle selbst = Deklaration, also die Verwendungen statt des Sprungs.
                if let Some(u) = usages
                    && points_at(&locs, u.pos, |p| self.doc_for_path(p) == Some(doc))
                {
                    self.request_usages(doc, u);
                    return true;
                }
                let Some(first) = locs.iter().find(|l| l.path.is_some()).cloned() else {
                    let none = if result.is_none() { t("Keine Antwort des Sprachservers.", "No answer from the language server.") } else { t("Keine Definition gefunden.", "No definition found.") };
                    self.set_hint(none.to_string());
                    return true;
                };
                match peek {
                    Some((group, d)) => self.open_peek(group, d, first, enc),
                    None => {
                        self.jump_to(&first, enc);
                        if locs.len() > 1 {
                            self.set_hint(format!("{} {}", locs.len(), t("Ziele – das erste ist offen (Umschalt+F12 zeigt alle Verweise).", "targets – opened the first (Shift+F12 lists all references).")));
                        }
                    }
                }
            }
            Ask::References { title, usages } => {
                let items: Vec<RefItem> = locs.into_iter().map(|loc| RefItem { title: loc.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| loc.uri.clone()), loc, preview: None }).collect();
                if result.is_none() {
                    self.set_hint(t("Keine Antwort des Sprachservers.", "No answer from the language server.").to_string());
                }
                if usages {
                    // #429: eine Verwendung = Sprung, keine = Hinweis, mehrere = Liste für die Tastatur.
                    let openable: Vec<bool> = items.iter().map(|i| i.loc.path.is_some()).collect();
                    match usages_outcome(&openable) {
                        UsagesOutcome::None => {
                            self.smart.nav.refs = None;
                            if result.is_some() {
                                self.set_hint(format!("{} „{title}“.", t("Keine Verwendungen gefunden für", "No usages found for")));
                            }
                            return true;
                        }
                        UsagesOutcome::Jump(i) => {
                            self.smart.nav.refs = None;
                            self.jump_to(&items[i].loc, enc);
                            return true;
                        }
                        UsagesOutcome::List => {}
                    }
                }
                let mut list = RefList { title, items, waiting: false, enc, kbd: usages, scroll: usages, ..Default::default() };
                self.fill_previews(&mut list);
                self.smart.nav.refs = Some(list);
                if usages {
                    self.smart.nav.refs_open = true;
                }
            }
        }
        true
    }

    /// Kodierung der Spalten des Servers eines Dokuments.
    fn smart_encoding(&self, doc: u64) -> Encoding {
        self.smart_doc_encoding(doc).unwrap_or_default()
    }

    /// Zeilen der Verweise: offene Dokumente sofort, die übrigen im Hintergrund.
    fn fill_previews(&mut self, list: &mut RefList) {
        let mut todo: HashMap<PathBuf, Vec<(usize, usize)>> = HashMap::new();
        for (i, it) in list.items.iter_mut().enumerate() {
            let line = it.loc.range.start.line as usize;
            let Some(p) = it.loc.path.clone() else { continue };
            match self.doc_for_path(&p).and_then(|id| self.docs.get(&id)).and_then(|e| e.doc.as_ref()) {
                Some(d) if line < d.len_lines() => it.preview = Some(d.line_string(line).trim().chars().take(300).collect()),
                Some(_) => {}
                None => todo.entry(p).or_default().push((i, line)),
            }
        }
        if todo.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut out = Vec::new();
            for (p, wanted) in todo.into_iter().take(500) {
                if let Ok(t) = read_lines_bg(p) {
                    let lines: Vec<&str> = t.lines().collect();
                    for (i, l) in wanted {
                        if let Some(s) = lines.get(l) {
                            out.push((i, s.trim().chars().take(300).collect()));
                        }
                    }
                }
            }
            let _ = tx.send(out);
        });
        list.rx = Some(rx);
    }

    /// Vorschau öffnen: Zeilen aus dem offenen Dokument bzw. im Hintergrund von der Platte.
    fn open_peek(&mut self, group: u64, doc: u64, loc: Location, enc: Encoding) {
        let line = loc.range.start.line as usize;
        let path = loc.path.clone().unwrap_or_default();
        let open = self.doc_for_path(&path).and_then(|id| self.docs.get(&id)).and_then(|e| e.doc.as_ref()).map(|d| excerpt(&d.text(), line));
        let mut p = Peek { group, doc, loc, enc, lines: open.map(Ok), rx: None };
        if p.lines.is_none() {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(read_lines_bg(path).map(|t| excerpt(&t, line)));
            });
            p.rx = Some(rx);
        }
        self.smart.nav.peek = Some(p);
    }

    /// Zum Ziel springen (Datei bei Bedarf öffnen); der Ort davor kommt in den Verlauf.
    pub(crate) fn jump_to(&mut self, loc: &Location, enc: Encoding) {
        let Some(path) = loc.path.clone() else { return };
        if let Some(h) = self.here() {
            self.push_back(h);
        }
        let id = self.open_path(&path, false);
        self.smart.nav.jump = Some((id, loc.selection.start, enc));
        self.apply_nav_jump();
    }

    /// Im Dokument `doc` (aktiv in der fokussierten Gruppe) zur Position springen; der Ort davor kommt in den Verlauf,
    /// Alt+← kommt also zurück (Gliederung, #397).
    pub(crate) fn jump_in_doc(&mut self, doc: u64, pos: Pos, enc: Encoding) {
        if let Some(h) = self.here() {
            self.push_back(h);
        }
        self.smart.nav.jump = Some((doc, pos, enc));
        self.apply_nav_jump();
    }

    fn push_back(&mut self, p: Place) {
        let n = &mut self.smart.nav;
        if n.back.last() != Some(&p) {
            n.back.push(p);
        }
        if n.back.len() > HISTORY {
            n.back.remove(0);
        }
        n.forward.clear();
    }

    /// Wartenden Sprung ausführen, sobald das Dokument geladen ist (Spalte in der Kodierung des Servers).
    pub(super) fn apply_nav_jump(&mut self) {
        let Some((id, pos, enc)) = self.smart.nav.jump else { return };
        let Some(e) = self.docs.get(&id) else {
            self.smart.nav.jump = None;
            return;
        };
        if e.load_error.is_some() {
            self.smart.nav.jump = None;
            return;
        }
        let Some(d) = e.doc.as_ref() else { return };
        let line = (pos.line as usize).min(d.len_lines().saturating_sub(1));
        let col = enc.char_of(&d.line_string(line), pos.character);
        self.smart.nav.jump = None;
        self.goto_line(line, col);
    }

    /// Ort aus dem Verlauf zeigen.
    fn show_place(&mut self, p: &Place) {
        let id = if self.docs.contains_key(&p.doc) {
            self.show_doc(p.doc, false);
            p.doc
        } else if let Some(path) = &p.path {
            self.open_path(path, false)
        } else {
            return;
        };
        if self.docs.get(&id).is_some_and(|e| e.doc.is_some()) {
            self.goto_line(p.line, p.col);
        } else {
            self.pending_goto = Some((id, p.line));
        }
    }

    /// Zurück (`true`) bzw. vor im Verlauf. Liefert, ob es einen Ort gab.
    pub(crate) fn nav_step(&mut self, back: bool) -> bool {
        let next = if back { self.smart.nav.back.pop() } else { self.smart.nav.forward.pop() };
        let Some(p) = next else { return false };
        if let Some(h) = self.here() {
            if back { self.smart.nav.forward.push(h) } else { self.smart.nav.back.push(h) }
        }
        self.show_place(&p);
        true
    }

    /// Je Bild: Hintergrund-Lesen von Vorschau und Verweisliste übernehmen, wartenden Sprung. Liefert „bald neu
    /// zeichnen“.
    pub(super) fn nav_tick(&mut self) -> bool {
        let mut busy = false;
        self.apply_nav_jump();
        busy |= self.smart.nav.jump.is_some();
        busy |= self.smart.nav.link.inflight.is_some();
        if let Some(p) = self.smart.nav.peek.as_mut()
            && let Some(rx) = &p.rx
        {
            match rx.try_recv() {
                Ok(r) => {
                    p.lines = Some(r);
                    p.rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => busy = true,
                Err(mpsc::TryRecvError::Disconnected) => p.rx = None,
            }
        }
        if let Some(l) = self.smart.nav.refs.as_mut()
            && let Some(rx) = &l.rx
        {
            match rx.try_recv() {
                Ok(v) => {
                    for (i, s) in v {
                        if let Some(it) = l.items.get_mut(i) {
                            it.preview = Some(s);
                        }
                    }
                    l.rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => busy = true,
                Err(mpsc::TryRecvError::Disconnected) => l.rx = None,
            }
        }
        // Vorschau schließt, wenn ihr Dokument nicht mehr vorn ist.
        if let Some(p) = &self.smart.nav.peek
            && self.panes.groups.get(&p.group).and_then(|g| g.active_tab()).map(|t| t.doc) != Some(p.doc)
        {
            self.smart.nav.peek = None;
        }
        busy || self.smart.nav.refs.as_ref().is_some_and(|l| l.waiting)
    }

    /// Ziel der Vorschau als Reiter öffnen.
    pub(crate) fn peek_open(&mut self) {
        if let Some(p) = self.smart.nav.peek.take() {
            self.jump_to(&p.loc, p.enc);
        }
    }

    /// Eintrag der Verweisliste öffnen.
    pub(crate) fn reference_open(&mut self, i: usize) {
        let Some((loc, enc)) = self.smart.nav.refs.as_ref().and_then(|l| l.items.get(i).map(|it| (it.loc.clone(), l.enc))) else { return };
        // Nach dem Öffnen gehört die Tastatur wieder dem Text.
        self.refs_release_keyboard();
        self.jump_to(&loc, enc);
    }
}

/// Zeile, die die Vorschau hervorhebt (Index in den Zeilen der Vorschau).
pub(super) fn peek_mark(p: &Peek) -> Option<usize> {
    match &p.lines {
        Some(Ok((first, _))) => (p.loc.selection.start.line as usize).checked_sub(*first),
        _ => None,
    }
}

/// Anzeige eines Pfads in der Liste (Dateiname und Ordner).
pub(super) fn short_path(p: Option<&Path>) -> String {
    p.map(|p| p.display().to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts_start_two_lines_above_and_are_capped() {
        let t: String = (0..40).map(|i| format!("line {i}\n")).collect();
        let (first, lines) = excerpt(&t, 10);
        assert_eq!((first, lines.len(), lines[2].as_str()), (8, PEEK_LINES, "line 10"));
        assert_eq!(excerpt(&t, 0).0, 0);
        assert!(excerpt("x", 5).1.is_empty());
    }

    #[test]
    fn history_moves_back_and_forward_and_new_jumps_clear_forward() {
        let mut ed = EditorUi::default();
        let a = ed.new_untitled(Some("a\nb\nc\n"));
        ed.docs.get_mut(&a).unwrap().ensure_loaded(&super::super::EditorPrefs::default());
        ed.goto_line(2, 0);
        ed.push_back(Place { doc: a, path: None, line: 0, col: 0 });
        assert!(ed.nav_step(true));
        assert_eq!(ed.here().map(|p| p.line), Some(0));
        assert_eq!(ed.smart.nav.forward.len(), 1);
        assert!(ed.nav_step(false));
        assert_eq!(ed.here().map(|p| p.line), Some(2));
        assert!(!ed.nav_step(false), "nichts mehr vor");
        ed.smart.nav.forward.push(Place { doc: a, path: None, line: 1, col: 0 });
        ed.push_back(Place { doc: a, path: None, line: 1, col: 0 });
        assert!(ed.smart.nav.forward.is_empty(), "neuer Sprung löscht „vor“");
        for i in 0..(HISTORY + 20) {
            ed.push_back(Place { doc: a, path: None, line: i, col: 0 });
        }
        assert_eq!(ed.smart.nav.back.len(), HISTORY);
    }
}
