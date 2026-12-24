//! Aufruf- und Typhierarchie (#439, 3.13.0): Reiter *Hierarchie* im linken Bereich neben der Gliederung.
//! *Aufrufhierarchie* (Umschalt+Alt+H) zeigt die Aufrufe des Symbols am Cursor (Aufrufer bzw. Aufgerufene),
//! *Typhierarchie* (ohne Kürzel) seine Typen (Ober- bzw. Untertypen). Die Wurzel bleibt stehen; die erste Ebene kommt sofort, tiefere beim Aufklappen. Zyklen
//! sind mit ↻ markiert und nicht aufklappbar, höchstens [`MAX_NODES`] Einträge. Einträge außerhalb des Projekts sind
//! gedimmt, aber aufklappbar. Aufrufstellen stehen als Unterzeilen mit Vorschau darunter. Ein Klick springt über den
//! Verlauf (Alt+← zurück). Die letzten zehn Wurzeln bleiben als Verlauf.
//!
//! Je Art läuft höchstens eine Anfrage (eine neue derselben Art bräche die offene ab); weitere Aufklappwünsche warten.

use super::EditorUi;
use super::smart::State;
use super::smart_outline::{kind_name, kind_tag, kind_tok};
use super::view::Cmd;
use crate::lsp::client::{Feature, Reply};
use crate::lsp::features::FeatureKind;
use crate::lsp::proto::{Encoding, Span};
use crate::lsp::view_features::HierItem;
use crate::lsp::{self};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, RichText, Sense, Ui, Vec2};
use std::collections::HashMap;
use std::path::PathBuf;

/// Höchstzahl Einträge des Baums.
pub(crate) const MAX_NODES: usize = 500;
/// Länge des Verlaufs der Wurzeln.
const HISTORY: usize = 10;
/// Größte Datei, deren Zeilen für die Vorschau gelesen werden.
const PREVIEW_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Wurzel einer Hierarchie.
#[derive(Clone, Debug)]
pub(crate) struct Root {
    pub item: HierItem,
    /// Typhierarchie (sonst Aufrufe).
    pub types: bool,
    pub key: lsp::Key,
    /// Dokument, aus dem gefragt wurde (Stand für Folgeanfragen).
    pub uri: String,
    pub enc: Encoding,
}

/// Ein Eintrag des Baums.
#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub item: HierItem,
    /// Aufrufstellen (Datei: `site_uri`).
    pub sites: Vec<Span>,
    pub site_path: Option<PathBuf>,
    pub parent: Option<usize>,
    pub depth: usize,
    /// `None` = noch nicht gefragt.
    pub children: Option<Vec<usize>>,
    pub expanded: bool,
    /// Steht schon weiter oben im Pfad (↻, nicht aufklappbar).
    pub cycle: bool,
    pub loading: bool,
}

#[derive(Default)]
pub(crate) struct Hier {
    /// Verlauf der Wurzeln (neueste zuletzt) und die gezeigte.
    pub roots: Vec<Root>,
    pub cur: usize,
    /// Richtung: `false` = Aufrufer/Obertypen, `true` = Aufgerufene/Untertypen.
    pub down: bool,
    pub nodes: Vec<Node>,
    /// Offene Anfrage: (Ticket, Art, Knoten; `None` = Vorbereitung), Server.
    pending: Option<(u64, FeatureKind, Option<usize>, lsp::Key)>,
    /// Vorbereitung: Typen? und Adresse des Dokuments.
    preparing: Option<(bool, String)>,
    /// Wartende Aufklappwünsche.
    queue: Vec<usize>,
    pub cut: bool,
    pub note: Option<String>,
    /// Zeilen für die Vorschau der Aufrufstellen je Datei (nur kleine, lokale Dateien).
    preview: HashMap<PathBuf, Option<Vec<String>>>,
}

/// Gleiche Stelle (Zyklus): Adresse und Name.
fn same(a: &HierItem, b: &HierItem) -> bool {
    a.loc.uri == b.loc.uri && a.loc.selection == b.loc.selection && a.name == b.name
}

/// Art der Kinder-Anfrage.
fn child_kind(types: bool, down: bool) -> FeatureKind {
    match (types, down) {
        (false, false) => FeatureKind::CallIncoming,
        (false, true) => FeatureKind::CallOutgoing,
        (true, false) => FeatureKind::TypeSupertypes,
        (true, true) => FeatureKind::TypeSubtypes,
    }
}

impl Hier {
    pub fn root(&self) -> Option<&Root> {
        self.roots.get(self.cur)
    }

    /// Baum zur gezeigten Wurzel neu anlegen (Richtung gewechselt, Neu laden, anderer Eintrag im Verlauf).
    fn rebuild(&mut self) {
        self.nodes.clear();
        self.queue.clear();
        self.cut = false;
        self.note = None;
        if let Some(r) = self.root() {
            let item = r.item.clone();
            self.nodes.push(Node { item, sites: Vec::new(), site_path: None, parent: None, depth: 0, children: None, expanded: true, cycle: false, loading: false });
            self.queue.push(0);
        }
    }

    /// Kinder eines Knotens einsortieren (Zyklen markieren, Grenze beachten).
    fn add_children(&mut self, at: usize, list: Vec<(HierItem, Vec<Span>)>, types: bool, down: bool) {
        let mut kids = Vec::new();
        let depth = self.nodes[at].depth + 1;
        for (item, sites) in list {
            if self.nodes.len() >= MAX_NODES {
                self.cut = true;
                break;
            }
            // Ahnen prüfen
            let mut cycle = false;
            let mut p = Some(at);
            while let Some(i) = p {
                if same(&self.nodes[i].item, &item) {
                    cycle = true;
                    break;
                }
                p = self.nodes[i].parent;
            }
            // Aufrufer: Stellen in der Datei des Aufrufers; Aufgerufene: in der Datei des Knotens darüber.
            let site_path = if types { None } else if down { self.nodes[at].item.loc.path.clone() } else { item.loc.path.clone() };
            let idx = self.nodes.len();
            self.nodes.push(Node { item, sites, site_path, parent: Some(at), depth, children: None, expanded: false, cycle, loading: false });
            kids.push(idx);
        }
        self.nodes[at].children = Some(kids);
        self.nodes[at].loading = false;
    }

    /// Sichtbare Zeilen: Knoten, und je aufgeklapptem Knoten seine Aufrufstellen (`Some(k)`).
    pub fn rows(&self) -> Vec<(usize, Option<usize>)> {
        let mut out = Vec::new();
        fn walk(h: &Hier, i: usize, out: &mut Vec<(usize, Option<usize>)>) {
            out.push((i, None));
            let n = &h.nodes[i];
            if !n.expanded {
                return;
            }
            for k in 0..n.sites.len() {
                out.push((i, Some(k)));
            }
            for c in n.children.iter().flatten() {
                walk(h, *c, out);
            }
        }
        if !self.nodes.is_empty() {
            walk(self, 0, &mut out);
        }
        out
    }

    fn preview_line(&mut self, path: &PathBuf, line: usize, docs: &std::collections::BTreeMap<u64, super::doc::DocEntry>) -> Option<String> {
        // Offenes Dokument: dessen Text (auch ungespeichert)
        let key = super::doc::path_key(path);
        if let Some(d) = docs.values().find(|d| d.path.as_deref().is_some_and(|p| super::doc::path_key(p) == key)).and_then(|d| d.doc.as_ref()) {
            return (line < d.len_lines()).then(|| d.line_string(line).trim().chars().take(120).collect());
        }
        let lines = self.preview.entry(path.clone()).or_insert_with(|| {
            if super::doc::is_wsl_path(path) || std::fs::metadata(path).map(|m| m.len() > PREVIEW_MAX_BYTES).unwrap_or(true) {
                return None;
            }
            std::fs::read_to_string(path).ok().map(|t| t.lines().map(|l| l.trim().chars().take(120).collect()).collect())
        });
        lines.as_ref().and_then(|l| l.get(line).cloned())
    }
}

impl EditorUi {
    /// Hierarchie am Cursor der Gruppe öffnen (Aufrufe bzw. Typen). Liefert einen Hinweis, wenn es nicht
    /// geht.
    pub(crate) fn hier_open(&mut self, g: u64, types: bool, lang: Lang) -> Option<String> {
        let doc = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).filter(|t| t.diff.is_none()).map(|t| t.doc)?;
        let st = self.smart.state_of(doc);
        if !matches!(st, State::Running(_)) {
            return Some(super::smart_outline::why_not(&st, lang));
        }
        if let Some(why) = self.hier_unsupported(doc, types, lang) {
            return Some(why);
        }
        self.smart_sync(doc);
        let (key, uri, pos, _) = self.smart_pos(doc, g)?;
        let ticket = self.smart_ticket();
        let c = self.smart.servers.client(&key)?;
        let kind = if types { FeatureKind::TypeHierarchyPrepare } else { FeatureKind::CallHierarchyPrepare };
        if !c.hierarchy_prepare(&uri, pos, types, ticket) {
            return Some(lang.t("Der Sprachserver kann das nicht.", "The language server does not support this.").to_string());
        }
        self.smart.hier.pending = Some((ticket, kind, None, key));
        self.smart.hier.preparing = Some((types, uri));
        self.smart.hier.note = None;
        self.tree_open = true;
        self.smart.outline.tab = super::smart_outline::LeftTab::Hierarchy;
        None
    }

    /// Grund, warum die Hierarchie dieser Art für das Dokument nicht geht (Server ohne die Fähigkeit).
    pub(crate) fn hier_unsupported(&self, doc: u64, types: bool, lang: Lang) -> Option<String> {
        let (key, ..) = self.smart_doc_info(doc)?;
        let c = self.smart.servers.entries.get(&key).and_then(|e| e.client.as_ref())?;
        let kind = if types { FeatureKind::TypeHierarchyPrepare } else { FeatureKind::CallHierarchyPrepare };
        // Noch beim Start: Fähigkeiten unbekannt, nicht ablehnen.
        if matches!(c.state, crate::lsp::client::State::Starting) || c.supports(kind) {
            return None;
        }
        let name = self.smart.servers.entries.get(&key).map(|e| e.server.clone()).unwrap_or_else(|| lang.t("Der Sprachserver", "The language server").to_string());
        Some(if types {
            format!("{name} {}", lang.t("unterstützt keine Typhierarchie.", "does not support type hierarchy."))
        } else {
            format!("{name} {}", lang.t("unterstützt keine Aufrufhierarchie.", "does not support call hierarchy."))
        })
    }

    /// Je Bild: wartende Aufklappwünsche stellen.
    pub(super) fn hier_tick(&mut self) -> bool {
        let h = &self.smart.hier;
        if h.pending.is_some() {
            return true;
        }
        let Some(root) = h.root().cloned() else { return false };
        let Some(&at) = h.queue.first() else { return false };
        self.smart.hier.queue.remove(0);
        if at >= self.smart.hier.nodes.len() || self.smart.hier.nodes[at].children.is_some() || self.smart.hier.nodes[at].cycle {
            return true;
        }
        let kind = child_kind(root.types, self.smart.hier.down);
        let item = self.smart.hier.nodes[at].item.raw.clone();
        let ticket = self.smart_ticket();
        let Some(c) = self.smart.servers.client(&root.key) else { return false };
        if c.hierarchy_children(kind, &root.uri, &item, ticket) {
            self.smart.hier.nodes[at].loading = true;
            self.smart.hier.pending = Some((ticket, kind, Some(at), root.key.clone()));
        } else {
            self.smart.hier.nodes[at].children = Some(Vec::new());
        }
        true
    }

    /// Antwort einsortieren; `false` = gehört nicht hierher.
    pub(super) fn hier_reply(&mut self, r: &Reply) -> bool {
        let ticket = match r {
            Reply::Feature { ticket, .. } | Reply::Failed { ticket, .. } => *ticket,
            _ => return false,
        };
        if !self.smart.hier.pending.as_ref().is_some_and(|p| p.0 == ticket) {
            return false;
        }
        let Some((_, kind, at, key)) = self.smart.hier.pending.take() else { return true };
        let result = match r {
            Reply::Feature { result, .. } => Some(result),
            _ => None,
        };
        let t = crate::state::t;
        match at {
            None => {
                let (types, uri) = self.smart.hier.preparing.take().unwrap_or_default();
                let items = match result {
                    Some(Feature::HierItems(v)) => v.clone(),
                    _ => Vec::new(),
                };
                let Some(item) = items.into_iter().next() else {
                    self.set_hint(t("Kein Symbol am Cursor.", "No symbol at the cursor.").to_string());
                    return true;
                };
                let enc = self.smart.servers.client(&key).map(|c| c.caps.encoding).unwrap_or(Encoding::Utf16);
                let _ = kind;
                let h = &mut self.smart.hier;
                h.roots.retain(|x| !(x.types == types && same(&x.item, &item)));
                h.roots.push(Root { item, types, key, uri, enc });
                if h.roots.len() > HISTORY {
                    h.roots.remove(0);
                }
                h.cur = h.roots.len() - 1;
                h.rebuild();
            }
            Some(i) => {
                let types = self.smart.hier.root().is_some_and(|r| r.types);
                let down = self.smart.hier.down;
                if i >= self.smart.hier.nodes.len() {
                    return true;
                }
                let list: Vec<(HierItem, Vec<Span>)> = match result {
                    Some(Feature::HierItems(v)) => v.iter().cloned().map(|x| (x, Vec::new())).collect(),
                    Some(Feature::Calls(v)) => v.clone(),
                    _ => {
                        self.smart.hier.note = Some(t("Keine Antwort des Sprachservers.", "No answer from the language server.").to_string());
                        Vec::new()
                    }
                };
                self.smart.hier.add_children(i, list, types, down);
            }
        }
        true
    }

    /// Zu einem Eintrag bzw. einer Aufrufstelle springen (Verlauf: Alt+← zurück).
    fn hier_goto(&mut self, node: usize, site: Option<usize>) {
        let Some(root) = self.smart.hier.root().cloned() else { return };
        let Some(n) = self.smart.hier.nodes.get(node).cloned() else { return };
        let mut loc = n.item.loc.clone();
        if let Some(k) = site
            && let Some(sp) = n.sites.get(k)
        {
            if let Some(p) = n.site_path.clone() {
                loc.path = Some(p);
            }
            loc.selection = *sp;
            loc.range = *sp;
        }
        self.jump_to(&loc, root.enc);
        self.want_focus = true;
    }
}

/// Hinweis im leeren Reiter, mit dem eingestellten Kürzel der Aufrufhierarchie (falls belegt).
fn empty_hint(prefs: &super::EditorPrefs, lang: Lang) -> String {
    let key = super::menu::key(prefs, lang, "ed_call_hierarchy");
    let key = if key.is_empty() { String::new() } else { format!(" ({key})") };
    match lang {
        Lang::De => format!("Aufrufe{key} oder Typen des Symbols am Cursor zeigen – auch im Kontextmenü des Texts und in der Befehlspalette (Smart-Modus)."),
        Lang::En => format!("Show the calls{key} or types of the symbol at the cursor – also in the context menu of the text and in the command palette (smart mode)."),
    }
}

/// Reiter *Hierarchie*: Kopf (Art, Richtung, Neu laden, Verlauf) und der Baum.
pub(super) fn panel(ui: &mut Ui, ed: &mut EditorUi, prefs: &super::EditorPrefs, lang: Lang, cmds: &mut Vec<Cmd>) {
    crate::app::tutorial::spot_rect(ui, crate::app::tutorial::Spot::EditorHierarchy, ui.available_rect_before_wrap());
    let dim = style::dim(ui);
    let doc = ed.outline_doc();
    let type_why = doc.and_then(|d| if matches!(ed.smart.state_of(d), State::Running(_)) { ed.hier_unsupported(d, true, lang) } else { None });
    let Some(root) = ed.smart.hier.root().cloned() else {
        let msg = if ed.smart.hier.pending.is_some() {
            lang.t("Lädt …", "Loading …").to_string()
        } else {
            empty_hint(prefs, lang)
        };
        ui.add(egui::Label::new(RichText::new(msg).small().color(dim)).wrap());
        if let Some(g) = Some(ed.panes.focused) {
            ui.horizontal(|ui| {
                if ui.small_button(lang.t("Aufrufe", "Calls")).clicked() {
                    cmds.push(Cmd::Hierarchy(g, false));
                }
                let r = ui.add_enabled(type_why.is_none(), egui::Button::new(lang.t("Typen", "Types")).small());
                let r = match &type_why {
                    Some(w) => r.on_disabled_hover_text(w),
                    None => r,
                };
                if r.clicked() {
                    cmds.push(Cmd::Hierarchy(g, true));
                }
            });
        }
        return;
    };
    let mut rebuild = false;
    ui.horizontal(|ui| {
        let (a, b) = if root.types { (lang.t("Obertypen", "Supertypes"), lang.t("Untertypen", "Subtypes")) } else { (lang.t("Aufrufer", "Callers"), lang.t("Aufgerufene", "Callees")) };
        if ui.selectable_label(!ed.smart.hier.down, a).clicked() && ed.smart.hier.down {
            ed.smart.hier.down = false;
            rebuild = true;
        }
        if ui.selectable_label(ed.smart.hier.down, b).clicked() && !ed.smart.hier.down {
            ed.smart.hier.down = true;
            rebuild = true;
        }
        if ui.small_button("⟳").on_hover_text(lang.t("Neu laden", "Reload")).clicked() {
            rebuild = true;
        }
        if ed.smart.hier.roots.len() > 1 {
            egui::ComboBox::from_id_salt("ed_hier_history").selected_text(lang.t("Verlauf", "History")).width(70.0).show_ui(ui, |ui| {
                for i in (0..ed.smart.hier.roots.len()).rev() {
                    let r = &ed.smart.hier.roots[i];
                    let label = format!("{} {}", if r.types { "T" } else { "ƒ" }, r.item.name);
                    if ui.selectable_label(i == ed.smart.hier.cur, label).clicked() && i != ed.smart.hier.cur {
                        ed.smart.hier.cur = i;
                        rebuild = true;
                    }
                }
            });
        }
    });
    if rebuild {
        if let Some((t, _, Some(_), key)) = ed.smart.hier.pending.take()
            && let Some(c) = ed.smart.servers.client(&key)
        {
            c.cancel_ticket(t);
        }
        ed.smart.hier.rebuild();
    }
    if let Some(n) = &ed.smart.hier.note {
        ui.label(RichText::new(n).small().color(dim));
    }
    let rows = ed.smart.hier.rows();
    let row_h = ui.text_style_height(&egui::TextStyle::Small) + 4.0;
    let pal = super::text::code_palette(&style::ui());
    let mut toggle: Option<usize> = None;
    let mut goto: Option<(usize, Option<usize>)> = None;
    egui::ScrollArea::vertical().id_salt("ed_hier_scroll").auto_shrink([false, false]).show_rows(ui, row_h, rows.len(), |ui, range| {
        for k in range {
            let (i, site) = rows[k];
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            if resp.hovered() {
                ui.painter().rect_filled(rect, 2.0, ui.visuals().widgets.hovered.weak_bg_fill);
            }
            let node = ed.smart.hier.nodes[i].clone();
            let indent = 6.0 + node.depth as f32 * 14.0;
            let font = egui::FontId::proportional(12.0);
            let outside = !node.item.loc.inside_root;
            let col = if outside { dim.gamma_multiply(0.8) } else { ui.visuals().text_color() };
            match site {
                None => {
                    let arrow = if node.cycle {
                        "↻"
                    } else if node.loading {
                        "…"
                    } else if node.children.as_ref().is_some_and(|c| c.is_empty()) && node.sites.is_empty() {
                        " "
                    } else if node.expanded {
                        "▾"
                    } else {
                        "▸"
                    };
                    let ar = egui::Rect::from_min_size(egui::pos2(rect.left() + indent - 4.0, rect.top()), Vec2::new(14.0, row_h));
                    ui.painter().text(ar.center(), egui::Align2::CENTER_CENTER, arrow, font.clone(), dim);
                    ui.painter().text(egui::pos2(ar.right() + 8.0, rect.center().y), egui::Align2::CENTER_CENTER, kind_tag(node.item.kind), egui::FontId::monospace(10.0), pal[kind_tok(node.item.kind).index()]);
                    let mut label = node.item.name.clone();
                    if let Some(p) = node.item.loc.path.as_ref().and_then(|p| p.file_name()) {
                        label.push_str(&format!("  {}", p.to_string_lossy()));
                    }
                    ui.painter().with_clip_rect(rect).text(egui::pos2(ar.right() + 20.0, rect.center().y), egui::Align2::LEFT_CENTER, label, font, col);
                    let pointer_on_arrow = resp.hover_pos().is_some_and(|p| ar.expand(2.0).contains(p));
                    let tip = format!("{} · {}{}{}", kind_name(node.item.kind, lang), node.item.name, node.item.detail.as_ref().map(|d| format!("\n{d}")).unwrap_or_default(), node.item.loc.path.as_ref().map(|p| format!("\n{}", p.to_string_lossy())).unwrap_or_default());
                    let tip = if node.cycle { format!("{tip}\n{}", lang.t("Steht schon weiter oben (Zyklus).", "Already above (cycle).")) } else { tip };
                    let resp = resp.on_hover_text(tip);
                    if resp.clicked() {
                        if pointer_on_arrow && !node.cycle && i != 0 {
                            toggle = Some(i);
                        } else {
                            goto = Some((i, None));
                        }
                    }
                    if resp.double_clicked() && !node.cycle && i != 0 {
                        toggle = Some(i);
                    }
                }
                Some(s) => {
                    let line = node.sites[s].start.line as usize;
                    let text = node.site_path.clone().and_then(|p| ed.smart.hier.preview_line(&p, line, &ed.docs)).unwrap_or_default();
                    let label = format!("{}: {}", line + 1, text);
                    ui.painter().with_clip_rect(rect).text(egui::pos2(rect.left() + indent + 22.0, rect.center().y), egui::Align2::LEFT_CENTER, label, egui::FontId::monospace(11.0), dim);
                    if resp.on_hover_text(lang.t("Aufrufstelle – Klick springt hin", "Call site – click to jump")).clicked() {
                        goto = Some((i, Some(s)));
                    }
                }
            }
        }
    });
    if ed.smart.hier.cut {
        ui.label(RichText::new(lang.t("Gekürzt: höchstens 500 Einträge.", "Shortened: at most 500 entries.")).small().color(dim));
    }
    if let Some(i) = toggle {
        let n = &mut ed.smart.hier.nodes[i];
        n.expanded = !n.expanded;
        if n.expanded && n.children.is_none() {
            ed.smart.hier.queue.push(i);
        }
    }
    if let Some((i, s)) = goto {
        ed.hier_goto(i, s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::features::{Location, SymbolKind};
    use crate::lsp::proto::Pos;
    use serde_json::Value;

    fn item(name: &str, line: u32) -> HierItem {
        let sp = Span { start: Pos { line, character: 0 }, end: Pos { line, character: 3 } };
        HierItem { name: name.into(), kind: SymbolKind::Function, detail: None, deprecated: false, loc: Location { uri: "file:///a.rs".into(), path: None, inside_root: true, range: sp, selection: sp, origin: None }, raw: Value::Null }
    }

    #[test]
    fn cycles_are_marked_the_limit_holds_and_rows_follow_expansion() {
        let mut h = Hier::default();
        h.nodes.push(Node { item: item("a", 0), sites: Vec::new(), site_path: None, parent: None, depth: 0, children: None, expanded: true, cycle: false, loading: false });
        let s = Span { start: Pos { line: 5, character: 1 }, end: Pos { line: 5, character: 2 } };
        h.add_children(0, vec![(item("b", 3), vec![s, s]), (item("a", 0), vec![])], false, false);
        assert_eq!(h.nodes[0].children.as_deref(), Some(&[1, 2][..]));
        assert!(!h.nodes[1].cycle && h.nodes[2].cycle, "a ruft sich über b selbst: ↻");
        // Zeilen: Wurzel, b (zu), a↻
        assert_eq!(h.rows(), vec![(0, None), (1, None), (2, None)]);
        h.nodes[1].expanded = true;
        assert_eq!(h.rows(), vec![(0, None), (1, None), (1, Some(0)), (1, Some(1)), (2, None)], "Aufrufstellen unter dem Eintrag");
        // Grenze
        let many: Vec<(HierItem, Vec<Span>)> = (0..MAX_NODES as u32 + 10).map(|i| (item(&format!("x{i}"), i + 10), Vec::new())).collect();
        h.add_children(1, many, false, false);
        assert_eq!(h.nodes.len(), MAX_NODES);
        assert!(h.cut);
        assert_eq!(child_kind(false, false), FeatureKind::CallIncoming);
        assert_eq!(child_kind(true, true), FeatureKind::TypeSubtypes);
    }
}
