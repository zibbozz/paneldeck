//! Brotkrümel (#440, 3.12.0): schmale Leiste über dem Text jeder Teilung mit Ordner › Datei › Symbolen am Cursor.
//! Der Pfad steht immer da (relativ zum geöffneten Ordner); die Symbole nur im Smart-Modus – aus derselben Anfrage
//! `textDocument/documentSymbol` wie die Gliederung ([`super::smart_outline`], nach der Tipp-Pause). Ein Klick auf ein
//! Symbol öffnet die Sprungliste (Strg+R) mit seinen Geschwistern, ein Klick auf Ordner oder Datei eine Liste des
//! Ordnerinhalts (Ordner öffnen sich darin, Dateien als Reiter). Nicht im Vergleichs-Reiter, nicht in großen Dateien.

use super::EditorUi;
use super::smart::State;
use super::smart_outline::{Row, kind_tag, kind_tok};
use super::view::Cmd;
use crate::lsp::proto::Pos;
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Align2, FontId, Id, Key, Modifiers, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::path::{Path, PathBuf};

/// Höhe der Leiste.
pub(super) const BAR_H: f32 = 20.0;
/// Höchstzahl Einträge der Ordnerliste.
const DIR_MAX: usize = 500;
/// Höchstzahl gezeigter Symbole (die innersten bleiben).
const SYMBOLS_MAX: usize = 6;

/// Offene Ordnerliste einer Teilung.
pub(crate) struct DirPopup {
    pub group: u64,
    pub dir: PathBuf,
    /// Aktuelle Datei (hervorgehoben).
    pub current: Option<PathBuf>,
    /// Linke untere Ecke des Krümels.
    pub anchor: Pos2,
    pub selected: usize,
    /// Einträge (Ordner zuerst), einmal je Ordner gelesen.
    entries: Vec<(PathBuf, bool)>,
    read_for: Option<PathBuf>,
    error: Option<String>,
}

/// Ein Krümel.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Crumb {
    /// Ordner (Liste seines Inhalts).
    Dir(PathBuf),
    /// Datei (Liste des Ordners mit ihr hervorgehoben).
    File(PathBuf),
    /// Unbenannte Datei (kein Klick).
    Untitled(String),
    /// Symbol: Zeile der Gliederung.
    Symbol(usize),
}

/// Pfad-Krümel: Ordner relativ zum geöffneten Ordner (außerhalb: die letzten drei Ordner) und die Datei.
pub(super) fn path_crumbs(path: &Path, root: Option<&Path>) -> Vec<Crumb> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let inside = root.is_some_and(|r| path.starts_with(r));
    let mut p = path.parent();
    while let Some(d) = p {
        if d.as_os_str().is_empty() {
            break;
        }
        dirs.push(d.to_path_buf());
        if inside && root.is_some_and(|r| d == r) {
            break;
        }
        if !inside && dirs.len() >= 3 {
            break;
        }
        p = d.parent();
    }
    dirs.reverse();
    let mut v: Vec<Crumb> = dirs.into_iter().map(Crumb::Dir).collect();
    v.push(Crumb::File(path.to_path_buf()));
    v
}

/// Symbole am Cursor von außen nach innen (enthaltende Bereiche; flache Listen über die Bereiche).
pub(super) fn symbol_chain(rows: &[Row], pos: Pos) -> Vec<usize> {
    let mut v: Vec<usize> = rows.iter().enumerate().filter(|(_, r)| r.range.start <= pos && pos <= r.range.end).map(|(i, _)| i).collect();
    v.sort_by(|a, b| (rows[*a].range.start, std::cmp::Reverse(rows[*a].range.end), rows[*a].depth).cmp(&(rows[*b].range.start, std::cmp::Reverse(rows[*b].range.end), rows[*b].depth)));
    if v.len() > SYMBOLS_MAX {
        v.drain(..v.len() - SYMBOLS_MAX);
    }
    v
}

fn crumb_label(c: &Crumb, rows: &[Row]) -> String {
    match c {
        Crumb::Dir(p) | Crumb::File(p) => p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string_lossy().to_string()),
        Crumb::Untitled(s) => s.clone(),
        Crumb::Symbol(i) => rows.get(*i).map(|r| r.name.clone()).unwrap_or_default(),
    }
}

impl EditorUi {
    /// Krümel der Teilung `g` (aktiver Reiter `doc`).
    fn crumbs_of(&mut self, g: u64, doc: u64, focused: bool) -> (Vec<Crumb>, Vec<Row>) {
        let Some(d) = self.docs.get(&doc) else { return (Vec::new(), Vec::new()) };
        let mut v = match &d.path {
            Some(p) => path_crumbs(p, self.root.as_deref()),
            None => vec![Crumb::Untitled(d.title(Lang::En))],
        };
        if !matches!(self.smart.state_of(doc), State::Running(_)) {
            return (v, Vec::new());
        }
        // Gemeinsame Anfrage mit der Gliederung: im fokussierten Reiter anstoßen.
        if focused {
            self.smart.outline.seen = true;
        }
        let rows = self.outline_rows(doc).to_vec();
        let head = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).and_then(|t| t.view.sels.as_ref().map(|s| s.primary().head));
        if let Some(h) = head
            && let Some(dd) = self.docs.get(&doc).and_then(|e| e.doc.as_ref())
            && let Some((_, _, pos)) = self.smart_lsp_pos(doc, h.min(dd.len_chars()))
        {
            v.extend(symbol_chain(&rows, pos).into_iter().map(Crumb::Symbol));
        }
        (v, rows)
    }

    /// Ordnerliste öffnen (Klick auf einen Ordner- oder Datei-Krümel bzw. *Brotkrümel fokussieren*).
    pub(super) fn crumbs_open_dir(&mut self, g: u64, dir: PathBuf, current: Option<PathBuf>, anchor: Pos2) {
        self.crumb_popup = Some(DirPopup { group: g, dir, current, anchor, selected: 0, entries: Vec::new(), read_for: None, error: None });
    }

    /// *Brotkrümel fokussieren* (ohne Standardkürzel): im Smart-Modus die Geschwister des innersten Symbols, sonst der
    /// Ordner der Datei.
    pub(crate) fn crumbs_focus(&mut self, g: u64, lang: Lang) -> Option<String> {
        let doc = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).filter(|t| t.diff.is_none()).map(|t| t.doc)?;
        let focused = self.panes.focused == g;
        let (crumbs, _) = self.crumbs_of(g, doc, focused);
        let anchor = self.crumb_rects.get(&g).map(|r| r.left_bottom()).unwrap_or_else(|| self.group_rects.get(&g).map(|r| r.left_top() + Vec2::new(8.0, 60.0)).unwrap_or(Pos2::ZERO));
        match crumbs.last() {
            Some(Crumb::Symbol(i)) => self.outline_jump_siblings(g, *i, lang),
            Some(Crumb::File(p)) => {
                let dir = p.parent()?.to_path_buf();
                self.crumbs_open_dir(g, dir, Some(p.clone()), anchor);
                None
            }
            _ => Some(lang.t("Keine Brotkrümel für diese Datei.", "No breadcrumbs for this file.").to_string()),
        }
    }
}

/// Leiste zeichnen; Klicks werden zu Befehlen bzw. öffnen die Ordnerliste.
pub(super) fn bar(ui: &mut Ui, rect: Rect, g: u64, doc: u64, ed: &mut EditorUi, focused: bool, lang: Lang, cmds: &mut Vec<Cmd>) {
    ed.crumb_rects.insert(g, rect);
    let (crumbs, rows) = ed.crumbs_of(g, doc, focused);
    let u = style::ui();
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, u.surface);
    p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, u.border.gamma_multiply(0.6)));
    let font = FontId::proportional(12.0);
    let pal = super::text::code_palette(&u);
    let mut x = rect.left() + 8.0;
    let sep_w = 14.0;
    let n = crumbs.len();
    // Zu schmal: vorne kürzen (die Symbole am Ende zählen mehr).
    let widths: Vec<f32> = crumbs.iter().map(|c| ui.fonts_mut(|f| f.layout_no_wrap(crumb_label(c, &rows), font.clone(), u.text).size().x) + if matches!(c, Crumb::Symbol(_)) { 16.0 } else { 0.0 }).collect();
    let mut first = 0;
    while first + 1 < n && widths[first..].iter().sum::<f32>() + sep_w * (n - first) as f32 + 24.0 > rect.width() {
        first += 1;
    }
    if first > 0 {
        p.text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, "…", font.clone(), u.text_dim);
        x += 12.0;
    }
    for (k, c) in crumbs.iter().enumerate().skip(first) {
        if k > first {
            p.text(Pos2::new(x + sep_w / 2.0, rect.center().y), Align2::CENTER_CENTER, "›", font.clone(), u.text_dim);
            x += sep_w;
        }
        let w = widths[k];
        let r = Rect::from_min_size(Pos2::new(x - 3.0, rect.top() + 1.0), Vec2::new(w + 6.0, rect.height() - 2.0));
        let resp = ui.interact(r, Id::new(("ed_crumb", g, k)), if matches!(c, Crumb::Untitled(_)) { Sense::hover() } else { Sense::click() });
        if resp.hovered() && !matches!(c, Crumb::Untitled(_)) {
            p.rect_filled(r, 3.0, u.hover_bg);
        }
        let last = k + 1 == n;
        let col = if last { u.text } else { u.text_dim };
        let mut tx = x;
        if let Crumb::Symbol(i) = c
            && let Some(row) = rows.get(*i)
        {
            p.text(Pos2::new(tx + 6.0, rect.center().y), Align2::CENTER_CENTER, kind_tag(row.kind), FontId::monospace(10.0), pal[kind_tok(row.kind).index()]);
            tx += 16.0;
        }
        p.text(Pos2::new(tx, rect.center().y), Align2::LEFT_CENTER, crumb_label(c, &rows), font.clone(), col);
        if resp.clicked() {
            match c {
                Crumb::Dir(d) => ed.crumbs_open_dir(g, d.clone(), None, r.left_bottom()),
                Crumb::File(f) => {
                    if let Some(d) = f.parent() {
                        ed.crumbs_open_dir(g, d.to_path_buf(), Some(f.clone()), r.left_bottom());
                    }
                }
                Crumb::Symbol(i) => cmds.push(Cmd::CrumbSymbol(g, *i)),
                Crumb::Untitled(_) => {}
            }
        }
        if let Crumb::Dir(d) | Crumb::File(d) = c {
            resp.on_hover_text(d.to_string_lossy().to_string());
        } else if let Crumb::Symbol(i) = c
            && let Some(row) = rows.get(*i)
        {
            resp.on_hover_text(format!("{} · {}", super::smart_outline::kind_name(row.kind, lang), row.name));
        }
        x += w + 2.0;
        if x > rect.right() {
            break;
        }
    }
}

/// Ordnerliste (über allem, unter dem Krümel): Pfeile, Eingabe, Esc; Ordner öffnen sich darin, `..` geht hinauf.
pub(super) fn dir_popup(ctx: &egui::Context, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let Some(pp) = ed.crumb_popup.as_mut() else { return };
    if pp.read_for.as_ref() != Some(&pp.dir) {
        pp.read_for = Some(pp.dir.clone());
        pp.entries.clear();
        pp.error = None;
        // WSL-Ordner (#392) nie im UI-Thread lesen (könnte die VM starten).
        if super::doc::is_wsl_path(&pp.dir) {
            pp.error = Some(lang.t("WSL-Ordner: bitte den Ordnerbaum benutzen.", "WSL folder: please use the folder tree.").to_string());
        } else {
            match std::fs::read_dir(&pp.dir) {
                Ok(rd) => {
                    let mut v: Vec<(PathBuf, bool)> = rd.filter_map(|e| e.ok()).map(|e| (e.path(), e.file_type().is_ok_and(|t| t.is_dir()))).take(DIR_MAX).collect();
                    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.file_name().map(|n| n.to_string_lossy().to_lowercase()).cmp(&b.0.file_name().map(|n| n.to_string_lossy().to_lowercase()))));
                    if pp.dir.parent().is_some() {
                        v.insert(0, (pp.dir.parent().map(Path::to_path_buf).unwrap_or_default(), true));
                    }
                    pp.selected = pp.current.as_ref().and_then(|c| v.iter().position(|(p, _)| p == c)).unwrap_or(0);
                    pp.entries = v;
                }
                Err(e) => pp.error = Some(e.to_string()),
            }
        }
    }
    let n = pp.entries.len();
    let (down, up, enter, esc) = ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::Enter), i.consume_key(Modifiers::NONE, Key::Escape)));
    if n > 0 {
        if down {
            pp.selected = (pp.selected + 1).min(n - 1);
        }
        if up {
            pp.selected = pp.selected.saturating_sub(1);
        }
    }
    let mut pick: Option<usize> = enter.then_some(pp.selected).filter(|_| n > 0);
    let has_up = pp.dir.parent().is_some();
    let id = Id::new(("ed_crumb_dir", pp.group));
    let resp = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(pp.anchor).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(220.0);
            ui.label(RichText::new(pp.dir.to_string_lossy().to_string()).small().weak());
            if let Some(e) = &pp.error {
                ui.label(RichText::new(e).small());
                return;
            }
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (k, (path, is_dir)) in pp.entries.iter().enumerate() {
                    let name = if k == 0 && has_up { "..".to_string() } else { path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default() };
                    let label = if *is_dir { format!("📁 {name}") } else { name };
                    let cur = pp.current.as_ref() == Some(path);
                    let r = ui.selectable_label(k == pp.selected || cur, if cur { RichText::new(label).strong() } else { RichText::new(label) });
                    if k == pp.selected && (down || up) {
                        r.scroll_to_me(None);
                    }
                    if r.clicked() {
                        pick = Some(k);
                    }
                }
            });
        });
    });
    let clicked_outside = ctx.input(|i| i.pointer.any_pressed()) && !resp.response.contains_pointer() && pick.is_none();
    if esc || clicked_outside {
        ed.crumb_popup = None;
        ed.want_focus = true;
        return;
    }
    if let Some(k) = pick
        && let Some((path, is_dir)) = pp.entries.get(k).cloned()
    {
        if is_dir {
            pp.dir = path;
            pp.current = None;
            pp.selected = 0;
        } else {
            ed.crumb_popup = None;
            cmds.push(Cmd::OpenPath(path, false));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::features::SymbolKind;
    use crate::lsp::proto::Span;

    fn pos(l: u32, c: u32) -> Pos {
        Pos { line: l, character: c }
    }

    #[test]
    fn path_crumbs_are_relative_to_the_root_or_the_last_three_folders() {
        let root = Path::new("C:/p");
        let c = path_crumbs(Path::new("C:/p/src/app/x.rs"), Some(root));
        assert_eq!(c, vec![Crumb::Dir("C:/p".into()), Crumb::Dir("C:/p/src".into()), Crumb::Dir("C:/p/src/app".into()), Crumb::File("C:/p/src/app/x.rs".into())]);
        let o = path_crumbs(Path::new("D:/a/b/c/d/e.txt"), Some(root));
        assert_eq!(o.len(), 4, "außerhalb: drei Ordner und die Datei");
        assert_eq!(o[0], Crumb::Dir("D:/a/b".into()));
    }

    #[test]
    fn symbols_at_the_cursor_go_from_outside_in() {
        let row = |name: &str, depth: usize, parent: Option<usize>, a: u32, b: u32| Row { depth, name: name.into(), detail: None, kind: SymbolKind::Function, deprecated: false, range: Span { start: pos(a, 0), end: pos(b, 0) }, selection: Span { start: pos(a, 0), end: pos(a, 1) }, parent, container: None };
        let rows = vec![row("impl", 0, None, 0, 20), row("a", 1, Some(0), 1, 5), row("b", 1, Some(0), 6, 10), row("inner", 2, Some(2), 7, 8)];
        assert_eq!(symbol_chain(&rows, pos(7, 3)), vec![0, 2, 3]);
        assert_eq!(symbol_chain(&rows, pos(30, 0)), Vec::<usize>::new());
        // Flache Liste (alle Tiefe 0): über die Bereiche
        let flat: Vec<Row> = rows.iter().cloned().map(|mut r| {
            r.depth = 0;
            r.parent = None;
            r
        }).collect();
        assert_eq!(symbol_chain(&flat, pos(7, 3)), vec![0, 2, 3]);
        // Geschwister für die Sprungliste
        assert_eq!(super::super::smart_outline::sibling_items(&rows, 1, ""), vec![1, 2]);
    }
}
