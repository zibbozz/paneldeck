//! Smart-Modus, Symbol im Projekt suchen (#433, 3.5.1): ein Suchfeld wie *Navigate → Symbol* in JetBrains. Es fragt die
//! Sprachserver des Projekts (`workspace/symbol`; alle laufenden Server mit der Wurzel des aktiven Dokuments, die es
//! können), zeigt Art, Name, Umgebung und Datei und springt über den Verlauf von [`super::smart_nav`] zur Stelle –
//! Alt+← kommt also zurück.
//!
//! Gefragt wird nach einer kurzen Pause nach dem letzten Tastendruck ([`DEBOUNCE`]); eine neue Anfrage bricht die offene ab
//! (`$/cancelRequest`), ebenso das Schließen. Server ohne `workspaceSymbolProvider` werden nicht gefragt; kann keiner im
//! Projekt die Suche, öffnet sich das Feld nicht und ein Hinweis nennt den Grund (das Menü ist dann grau).

use super::EditorUi;
use super::smart::State;
use super::smart_outline::{Row, fuzzy, kind_tok, row_paint};
use super::view::Cmd;
use crate::lsp::Key;
use crate::lsp::client::{Feature, Reply};
use crate::lsp::features::{FeatureKind, WorkspaceSymbol};
use crate::lsp::proto::{Encoding, Span};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Align2, Id, Key as EKey, Modifiers, RichText, Sense, Vec2};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Pause nach dem letzten Tastendruck, bevor gefragt wird.
const DEBOUNCE: Duration = Duration::from_millis(150);
/// Höchstzahl Treffer in der Liste.
const MAX_HITS: usize = 300;
/// Sichtbare Zeilen der Liste.
const ROWS: usize = 12;

/// Ein Treffer samt Kodierung der Spalten seines Servers.
#[derive(Clone, Debug)]
pub(crate) struct Hit {
    pub sym: WorkspaceSymbol,
    pub enc: Encoding,
}

/// Was die Anfrage ergab, wenn es keine Treffer gibt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Note {
    /// Ein Server hat nicht (rechtzeitig) geantwortet.
    Failed,
}

/// Das offene Suchfeld.
pub(crate) struct Search {
    pub group: u64,
    /// Projektwurzel (die des Servers des aktiven Dokuments): nur Server mit dieser Wurzel werden gefragt.
    pub root: PathBuf,
    pub query: String,
    pub selected: usize,
    focus: bool,
    scroll: bool,
    /// Fällig: nach dieser Zeit wird mit dem aktuellen Suchtext gefragt.
    pub(super) due: Option<Instant>,
    /// Offene Anfragen: (Server, Ticket).
    pending: Vec<(Key, u64)>,
    /// Treffer je Server (die letzte Antwort; wird von der nächsten ersetzt).
    by_server: BTreeMap<Key, Vec<Hit>>,
    pub hits: Vec<Hit>,
    note: Option<Note>,
}

#[cfg(test)]
impl Search {
    /// Zahl der offenen Anfragen (Tests).
    pub(super) fn pending_count(&self) -> usize {
        self.pending.len()
    }
}

#[derive(Default)]
pub(crate) struct Symbols {
    pub search: Option<Search>,
}

/// Kann die Projektsuche mit dem Server dieser Wurzel laufen?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Support {
    Yes,
    /// Ein Server läuft, kann es aber nicht.
    No,
    /// Der Server startet noch (er kennt seine Fähigkeiten noch nicht).
    Starting,
}

// ------------------------------------------------------------------------------------------------ reine Teile

/// Treffer mehrerer Server zu einer Liste: ohne Doppelte (gleiche Datei, Stelle und Name), nach Punkten des Suchtexts
/// (Treffer, die der Suchtext unscharf nicht trifft – der Server fand sie über die Umgebung –, kommen zuletzt; sonst
/// bleibt die Reihenfolge des Servers).
pub(crate) fn merge(query: &str, per_server: &BTreeMap<Key, Vec<Hit>>) -> Vec<Hit> {
    let mut seen = std::collections::HashSet::new();
    let mut v: Vec<(i32, Hit)> = Vec::new();
    for hits in per_server.values() {
        for h in hits {
            let key = (h.sym.loc.path.clone(), h.sym.loc.selection.start, h.sym.name.clone());
            if !seen.insert(key) {
                continue;
            }
            let score = fuzzy(query, &h.sym.name).unwrap_or(i32::MIN);
            v.push((score, h.clone()));
        }
    }
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.truncate(MAX_HITS);
    v.into_iter().map(|(_, h)| h).collect()
}

/// Datei eines Treffers für die Anzeige: relativ zur Projektwurzel, sonst der volle Pfad.
pub(crate) fn shown_path(path: Option<&Path>, root: &Path) -> String {
    let Some(p) = path else { return String::new() };
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

/// Zeile der Liste für einen Treffer: Umgebung (falls bekannt) und Datei als Detail.
fn row_of(h: &Hit, root: &Path) -> Row {
    let file = shown_path(h.sym.loc.path.as_deref(), root);
    let detail = match &h.sym.container {
        Some(c) => format!("{c} · {file}"),
        None => file,
    };
    Row { depth: 0, name: h.sym.name.clone(), detail: Some(detail), kind: h.sym.kind, deprecated: h.sym.deprecated, range: Span::default(), selection: Span::default(), parent: None, container: None }
}

// ------------------------------------------------------------------------------------------------ Zustand

impl EditorUi {
    /// Können die Server dieser Wurzel die Projektsuche? Läuft keiner, ist es `Starting`.
    pub(crate) fn symbols_support(&self, root: &Path) -> Support {
        let mut any = false;
        for e in self.smart.servers.entries.values().filter(|e| e.root == root) {
            let Some(c) = e.client.as_ref() else { continue };
            any = true;
            if c.supports(FeatureKind::WorkspaceSymbol) {
                return Support::Yes;
            }
        }
        // Ein Server, der noch startet, kennt seine Fähigkeiten nicht: abwarten statt „kann nicht“ zu sagen.
        let starting = self.smart.servers.entries.values().filter(|e| e.root == root).filter_map(|e| e.client.as_ref()).any(|c| c.state == crate::lsp::client::State::Starting);
        if any && !starting { Support::No } else { Support::Starting }
    }

    /// Wurzel des Servers des aktiven Dokuments der Gruppe (nur im Smart-Modus).
    fn symbols_root(&self, g: u64) -> Result<PathBuf, Option<State>> {
        let doc = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).filter(|t| t.diff.is_none()).map(|t| t.doc).ok_or(None)?;
        let st = self.smart.state_of(doc);
        if !matches!(st, State::Running(_)) {
            return Err(Some(st));
        }
        self.smart_doc_info(doc).map(|(k, ..)| k.1).ok_or(None)
    }

    /// Grund, warum die Projektsuche für die Gruppe `g` nicht geht (für Menü und Hinweis); `None` = geht.
    pub(crate) fn symbols_why_not(&self, g: u64, lang: Lang) -> Option<String> {
        let root = match self.symbols_root(g) {
            Ok(r) => r,
            Err(_) => return Some(lang.t("Die Suche im Projekt gibt es im Smart-Modus (Statusleiste).", "Searching the project works in smart mode (status bar).").to_string()),
        };
        match self.symbols_support(&root) {
            Support::Yes => None,
            Support::No => Some(lang.t("Der Sprachserver kann keine Symbole im Projekt suchen.", "The language server cannot search symbols in the project.").to_string()),
            Support::Starting => Some(lang.t("Der Sprachserver startet noch – gleich noch einmal versuchen.", "The language server is still starting – try again in a moment.").to_string()),
        }
    }

    /// Suchfeld öffnen. Liefert einen Hinweis, wenn es nicht geht.
    pub(crate) fn symbols_open(&mut self, g: u64, lang: Lang) -> Option<String> {
        if let Some(why) = self.symbols_why_not(g, lang) {
            return Some(why);
        }
        let root = self.symbols_root(g).ok()?;
        self.smart.outline.jump = None;
        self.symbols_close();
        self.smart.symbols.search = Some(Search { group: g, root, query: String::new(), selected: 0, focus: true, scroll: true, due: None, pending: Vec::new(), by_server: BTreeMap::new(), hits: Vec::new(), note: None });
        None
    }

    /// Suchfeld schließen; offene Anfragen werden abgebrochen.
    pub(crate) fn symbols_close(&mut self) {
        let Some(s) = self.smart.symbols.search.take() else { return };
        for (key, _) in s.pending {
            if let Some(c) = self.smart.servers.client(&key) {
                c.cancel(FeatureKind::WorkspaceSymbol);
            }
        }
    }

    /// Zum Treffer `i` der Liste springen (Verlauf: Alt+← kommt zurück).
    pub(crate) fn symbols_goto(&mut self, i: usize) {
        let Some(hit) = self.smart.symbols.search.as_ref().and_then(|s| s.hits.get(i)).cloned() else { return };
        self.symbols_close();
        self.jump_to(&hit.sym.loc, hit.enc);
    }

    /// Je Bild (aus `smart_tick`): nach der Pause die Server fragen. Liefert „bald neu zeichnen“.
    pub(super) fn symbols_tick(&mut self, now: Instant) -> bool {
        let Some(s) = self.smart.symbols.search.as_mut() else { return false };
        if s.due.is_some_and(|d| now >= d) {
            s.due = None;
            self.symbols_ask();
        }
        self.smart.symbols.search.as_ref().is_some_and(|s| s.due.is_some() || !s.pending.is_empty())
    }

    /// Mit dem aktuellen Suchtext alle Server der Wurzel fragen, die es können.
    fn symbols_ask(&mut self) {
        let Some((root, query)) = self.smart.symbols.search.as_ref().map(|s| (s.root.clone(), s.query.trim().to_string())) else { return };
        let keys: Vec<Key> = self.smart.servers.entries.iter().filter(|(_, e)| e.root == root).filter(|(_, e)| e.client.as_ref().is_some_and(|c| c.supports(FeatureKind::WorkspaceSymbol))).map(|(k, _)| k.clone()).collect();
        let mut pending = Vec::new();
        for key in &keys {
            if query.is_empty() {
                if let Some(c) = self.smart.servers.client(key) {
                    c.cancel(FeatureKind::WorkspaceSymbol);
                }
                continue;
            }
            let ticket = self.smart_ticket();
            if self.smart.servers.client(key).is_some_and(|c| c.workspace_symbols(&query, ticket)) {
                pending.push((key.clone(), ticket));
            }
        }
        if let Some(s) = self.smart.symbols.search.as_mut() {
            s.pending = pending;
            if query.is_empty() {
                s.by_server.clear();
                s.hits.clear();
                s.note = None;
            }
        }
    }

    /// Antwort einsortieren (aus [`EditorUi::smart_tick`]); `false` = gehört nicht hierher.
    pub(super) fn symbols_reply(&mut self, r: &Reply) -> bool {
        let (ticket, result, ours) = match r {
            Reply::Feature { ticket, kind, result, .. } => (*ticket, Some(result), *kind == FeatureKind::WorkspaceSymbol),
            Reply::Failed { ticket, .. } => (*ticket, None, false),
            _ => return false,
        };
        let Some(i) = self.smart.symbols.search.as_ref().and_then(|s| s.pending.iter().position(|(_, t)| *t == ticket)) else {
            // Eine überholte oder abgebrochene Antwort der Projektsuche wird verworfen; fremde gehören anderen.
            return ours;
        };
        let key = self.smart.symbols.search.as_ref().map(|s| s.pending[i].0.clone()).unwrap_or_default();
        let enc = self.smart.servers.entries.get(&key).and_then(|e| e.client.as_ref()).map(|c| c.caps.encoding).unwrap_or_default();
        let Some(s) = self.smart.symbols.search.as_mut() else { return true };
        s.pending.remove(i);
        match result {
            Some(Feature::WorkspaceSymbols { items, .. }) => {
                s.by_server.insert(key, items.iter().cloned().map(|sym| Hit { sym, enc }).collect());
                s.note = None;
            }
            _ => s.note = Some(Note::Failed),
        }
        s.hits = merge(&s.query, &s.by_server);
        s.selected = s.selected.min(s.hits.len().saturating_sub(1));
        true
    }
}

// ------------------------------------------------------------------------------------------------ Oberfläche

/// Suchfeld mit Treffern (Pfeile, Eingabe, Esc), als freies Fenster über dem Editor.
pub(super) fn popup(ctx: &egui::Context, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let Some(s) = ed.smart.symbols.search.as_ref() else { return };
    let group = s.group;
    let (hits, root) = (s.hits.clone(), s.root.clone());
    let (waiting, note) = (s.due.is_some() || !s.pending.is_empty(), s.note);
    let (focus, scroll) = (s.focus, s.scroll);
    let mut selected = s.selected;
    let query_before = s.query.clone();
    let n = hits.len();
    // Tasten vor dem Eingabefeld verbrauchen, damit das Feld sie nicht als Cursorbewegung nimmt.
    let (down, up, page_down, page_up, enter) = ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, EKey::ArrowDown), i.consume_key(Modifiers::NONE, EKey::ArrowUp), i.consume_key(Modifiers::NONE, EKey::PageDown), i.consume_key(Modifiers::NONE, EKey::PageUp), i.consume_key(Modifiers::NONE, EKey::Enter)));
    if n > 0 {
        if down {
            selected = (selected + 1).min(n - 1);
        }
        if up {
            selected = selected.saturating_sub(1);
        }
        if page_down {
            selected = (selected + ROWS).min(n - 1);
        }
        if page_up {
            selected = selected.saturating_sub(ROWS);
        }
    }
    selected = selected.min(n.saturating_sub(1));
    let mut chosen: Option<usize> = (enter && n > 0).then_some(selected);
    let id = style::salted(Id::new(("ed_symbol_search", group)));
    let mut query = query_before.clone();
    let pal = super::text::code_palette(&style::ui());
    let dim = ctx.style().visuals.weak_text_color();
    let moved = down || up || page_down || page_up;
    let r = egui::Area::new(id).order(egui::Order::Foreground).anchor(Align2::CENTER_TOP, Vec2::new(0.0, 90.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_width(520.0);
            ui.label(RichText::new(lang.t("Symbol im Projekt suchen", "Go to symbol in project")).small().strong());
            let te = ui.add(egui::TextEdit::singleline(&mut query).id(id.with("field")).hint_text(lang.t("Name eingeben …", "Type a name …")).desired_width(f32::INFINITY));
            if focus {
                te.request_focus();
            }
            let h = ui.text_style_height(&egui::TextStyle::Small) + 6.0;
            if n == 0 {
                let msg = if query.trim().is_empty() {
                    lang.t("Tippe einen Namen: es wird in allen Dateien des Projekts gesucht.", "Type a name: all files of the project are searched.")
                } else if waiting {
                    lang.t("Sucht …", "Searching …")
                } else if note == Some(Note::Failed) {
                    lang.t("Keine Antwort des Sprachservers.", "No answer from the language server.")
                } else {
                    lang.t("Kein Treffer.", "No match.")
                };
                ui.label(RichText::new(msg).small().color(dim));
                return;
            }
            let mut area = egui::ScrollArea::vertical().id_salt("ed_symbol_search_scroll").max_height(h * ROWS as f32).auto_shrink([false, true]);
            if moved || scroll {
                let step = h + ui.spacing().item_spacing.y;
                area = area.vertical_scroll_offset((selected as f32 * step - h * (ROWS as f32 / 2.0)).max(0.0));
            }
            area.show_rows(ui, h, n, |ui, range| {
                for k in range {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::click());
                    if k == selected {
                        ui.painter().rect_filled(rect, 2.0, style::ui().selection_bg.gamma_multiply(0.7));
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 2.0, ui.visuals().widgets.hovered.weak_bg_fill);
                    }
                    let row = row_of(&hits[k], &root);
                    row_paint(ui, rect, &row, pal[kind_tok(row.kind).index()], dim);
                    if resp.clicked() {
                        chosen = Some(k);
                    }
                }
            });
        });
    });
    // Klick daneben schließt.
    let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !r.response.rect.contains(p)));
    if let Some(s) = ed.smart.symbols.search.as_mut() {
        if query != s.query {
            s.query = query;
            s.selected = 0;
            s.scroll = true;
            s.due = Some(Instant::now() + DEBOUNCE);
        } else {
            s.selected = selected;
            s.scroll = false;
        }
        s.focus = false;
    }
    if let Some(i) = chosen {
        cmds.push(Cmd::SymbolSearchGoto(i));
    } else if outside {
        cmds.push(Cmd::SymbolSearchClose);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::features::{Location, SymbolKind};
    use crate::lsp::proto::Pos;

    fn hit(name: &str, file: &str, line: u32, container: Option<&str>) -> Hit {
        let span = Span { start: Pos { line, character: 0 }, end: Pos { line, character: 3 } };
        let loc = Location { uri: format!("file:///p/{file}"), path: Some(PathBuf::from("/p").join(file)), inside_root: true, range: span, selection: span, origin: None };
        Hit { sym: WorkspaceSymbol { name: name.into(), kind: SymbolKind::Function, deprecated: false, container: container.map(str::to_string), loc }, enc: Encoding::Utf16 }
    }

    fn key(lang: &str) -> Key {
        (lang.to_string(), PathBuf::from("/p"))
    }

    #[test]
    fn hits_of_several_servers_are_merged_ranked_and_deduplicated() {
        let mut m = BTreeMap::new();
        m.insert(key("rust"), vec![hit("render_all", "a.rs", 1, None), hit("render", "a.rs", 5, Some("ui"))]);
        m.insert(key("ts"), vec![hit("render", "a.rs", 5, Some("ui")), hit("Render", "b.ts", 2, None)]);
        let v = merge("render", &m);
        assert_eq!(v.len(), 3, "der doppelte Treffer fällt weg");
        assert_eq!(v[0].sym.name, "render", "kurzer, genauer Name zuerst");
        // Ein Treffer, den der Suchtext unscharf nicht trifft (der Server fand ihn über die Umgebung), steht zuletzt.
        m.insert(key("go"), vec![hit("Unrelated", "c.go", 0, Some("render"))]);
        assert_eq!(merge("render", &m).last().map(|h| h.sym.name.as_str()), Some("Unrelated"));
    }

    #[test]
    fn the_list_is_capped() {
        let mut m = BTreeMap::new();
        m.insert(key("rust"), (0..MAX_HITS + 50).map(|i| hit(&format!("f{i}"), "a.rs", i as u32, None)).collect());
        assert_eq!(merge("f", &m).len(), MAX_HITS);
    }

    #[test]
    fn rows_show_container_and_file_relative_to_the_root() {
        let r = row_of(&hit("run", "src/main.rs", 3, Some("App")), Path::new("/p"));
        assert_eq!(r.name, "run");
        let d = r.detail.unwrap();
        assert!(d.starts_with("App · ") && d.contains("main.rs") && !d.contains("/p/") && !d.contains("\\p\\"), "{d}");
        assert_eq!(shown_path(None, Path::new("/p")), "");
        let outside = shown_path(Some(Path::new("/lib/x.rs")), Path::new("/p"));
        assert!(outside.contains("x.rs"), "{outside}");
    }

    #[test]
    fn without_smart_mode_the_search_does_not_open_and_says_why() {
        let mut ed = EditorUi::default();
        let a = ed.new_untitled(Some("fn a() {}\n"));
        let g = ed.panes.focused;
        assert!(ed.panes.groups[&g].active_tab().is_some_and(|t| t.doc == a));
        let hint = ed.symbols_open(g, Lang::En).expect("Hinweis");
        assert!(hint.contains("smart mode"), "{hint}");
        assert!(ed.smart.symbols.search.is_none());
        assert!(ed.symbols_why_not(g, Lang::De).is_some_and(|t| t.contains("Smart-Modus")));
    }
}
