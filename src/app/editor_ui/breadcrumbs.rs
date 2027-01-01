//! Brotkrümel (#440, 3.13.0): schmale Leiste über dem Text jeder Teilung mit Ordner › Datei › Symbolen am Cursor.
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
use std::sync::mpsc::{Receiver, Sender, TryRecvError};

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
    /// Einträge (Ordner zuerst), einmal je Ordner gelesen – im Hilfsthread (Netzlaufwerke können lange brauchen).
    entries: Vec<(PathBuf, bool)>,
    read_for: Option<PathBuf>,
    loading: Option<Receiver<Listing>>,
    /// Verknüpfungen auf Ordner, die erst nach der Liste erkannt werden ([`read_listing`]).
    links: Option<Receiver<PathBuf>>,
    error: Option<String>,
    /// So viele Bilder lang den gewählten Eintrag noch in den Blick rollen (nach dem Lesen; das erste Bild misst nur).
    reveal: u8,
    /// Größe der zuletzt gezeigten Liste: „wird gelesen …“ behält sie.
    size: Vec2,
    /// Letzter Klick auf einen Ordner (Zeit, Fläche der Liste): Der zweite Klick eines Doppelklicks zählt dort nicht.
    nav: Option<(f64, Rect)>,
    /// Der laufende Klick ist so ein zweiter Klick.
    swallow: bool,
}

/// So lange nach dem Klick auf einen Ordner gilt ein weiterer Klick als Teil eines Doppelklicks (Sekunden).
const DOUBLE_CLICK: f64 = 0.35;

#[cfg(test)]
impl DirPopup {
    pub(super) fn is_loading(&self) -> bool {
        self.loading.is_some() || self.read_for.as_ref() != Some(&self.dir)
    }
}

/// Inhalt eines Ordners: (Pfad, ist ein Ordner), Ordner zuerst.
type Listing = Result<Vec<(PathBuf, bool)>, String>;

/// Ist der Eintrag ein Ordner? `None` = Verknüpfung, deren Ziel dafür gelesen werden müsste. Windows vermerkt das an der
/// Verknüpfung selbst (Junction, symbolischer Link), die Angabe kommt schon mit der Liste.
fn entry_is_dir(e: &std::fs::DirEntry) -> Option<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        Some(e.metadata().is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0))
    }
    #[cfg(not(windows))]
    {
        e.file_type().map_or(Some(false), |t| (!t.is_symlink()).then(|| t.is_dir()))
    }
}

/// Ordner lesen und dann (Hilfsthread) die Ziele der Verknüpfungen nachsehen: Ein nicht erreichbares Netzlaufwerk hält
/// die Liste nicht auf.
fn read_dir_job(dir: &Path, list: &Sender<Listing>, links: &Sender<PathBuf>, wake: impl Fn()) {
    let mut open = Vec::new();
    let _ = list.send(read_listing(dir, &mut open));
    wake();
    for p in open {
        if std::fs::metadata(&p).is_ok_and(|m| m.is_dir()) {
            if links.send(p).is_err() {
                return;
            }
            wake();
        }
    }
}

/// Inhalt von `dir`, ohne einer Verknüpfung zu folgen; solche, deren Art noch offen ist, kommen nach `open`.
fn read_listing(dir: &Path, open: &mut Vec<PathBuf>) -> Listing {
    let rd = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut v: Vec<(PathBuf, bool)> = rd
        .filter_map(|e| e.ok())
        .take(DIR_MAX)
        .map(|e| {
            let is_dir = entry_is_dir(&e);
            if is_dir.is_none() {
                open.push(e.path());
            }
            (e.path(), is_dir.unwrap_or(false))
        })
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.file_name().map(|n| n.to_string_lossy().to_lowercase()).cmp(&b.0.file_name().map(|n| n.to_string_lossy().to_lowercase()))));
    if let Some(up) = dir.parent() {
        v.insert(0, (up.to_path_buf(), true));
    }
    Ok(v)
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

/// Symbole der Krümel-Leiste: Zeile der Gliederung und ihr Eintrag.
type Symbols = Vec<(usize, Row)>;

fn symbol(rows: &[(usize, Row)], i: usize) -> Option<&Row> {
    rows.iter().find(|(k, _)| *k == i).map(|(_, r)| r)
}

fn crumb_label(c: &Crumb, rows: &[(usize, Row)]) -> String {
    match c {
        Crumb::Dir(p) | Crumb::File(p) => p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string_lossy().to_string()),
        Crumb::Untitled(s) => s.clone(),
        Crumb::Symbol(i) => symbol(rows, *i).map(|r| r.name.clone()).unwrap_or_default(),
    }
}

impl EditorUi {
    /// Krümel der Teilung `g` (aktiver Reiter `doc`).
    /// Zu Symbol-Krümeln gehören ihre Zeilen der Gliederung (nur diese werden kopiert, nicht die ganze Gliederung).
    fn crumbs_of(&mut self, g: u64, doc: u64, focused: bool, lang: Lang) -> (Vec<Crumb>, Symbols) {
        let Some(d) = self.docs.get(&doc) else { return (Vec::new(), Vec::new()) };
        let mut v = match &d.path {
            Some(p) => path_crumbs(p, self.root.as_deref()),
            None => vec![Crumb::Untitled(d.title(lang))],
        };
        if !matches!(self.smart.state_of(doc), State::Running(_)) {
            return (v, Vec::new());
        }
        // Gemeinsame Anfrage mit der Gliederung: im fokussierten Reiter anstoßen.
        if focused {
            self.smart.outline.seen = true;
        }
        let mut symbols = Symbols::new();
        let head = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).and_then(|t| t.view.sels.as_ref().map(|s| s.primary().head));
        if let Some(h) = head
            && let Some(dd) = self.docs.get(&doc).and_then(|e| e.doc.as_ref())
            && let Some((_, _, pos)) = self.smart_lsp_pos(doc, h.min(dd.len_chars()))
        {
            let rows = self.outline_rows(doc);
            for i in symbol_chain(rows, pos) {
                symbols.push((i, rows[i].clone()));
                v.push(Crumb::Symbol(i));
            }
        }
        (v, symbols)
    }

    /// Beschriftungen der Krümel (Tests).
    #[cfg(test)]
    pub(super) fn crumb_names(&mut self, doc: u64, lang: Lang) -> Vec<String> {
        let (c, rows) = self.crumbs_of(0, doc, false, lang);
        c.iter().map(|c| crumb_label(c, &rows)).collect()
    }

    /// Ordnerliste öffnen (Klick auf einen Ordner- oder Datei-Krümel bzw. *Brotkrümel fokussieren*).
    pub(super) fn crumbs_open_dir(&mut self, g: u64, dir: PathBuf, current: Option<PathBuf>, anchor: Pos2) {
        // Nur eine Liste zugleich (siehe `outline_jump_open`).
        self.smart.outline.jump = None;
        self.crumb_popup = Some(DirPopup { group: g, dir, current, anchor, selected: 0, entries: Vec::new(), read_for: None, loading: None, links: None, error: None, reveal: 0, size: Vec2::ZERO, nav: None, swallow: false });
    }

    /// *Brotkrümel fokussieren* (ohne Standardkürzel): im Smart-Modus die Geschwister des innersten Symbols, sonst der
    /// Ordner der Datei.
    pub(crate) fn crumbs_focus(&mut self, g: u64, lang: Lang) -> Option<String> {
        let doc = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).filter(|t| t.diff.is_none()).map(|t| t.doc)?;
        let focused = self.panes.focused == g;
        let (crumbs, _) = self.crumbs_of(g, doc, focused, lang);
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
    let (crumbs, rows) = ed.crumbs_of(g, doc, focused, lang);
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
            && let Some(row) = symbol(&rows, *i)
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
            && let Some(row) = symbol(&rows, *i)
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
        pp.loading = None;
        pp.links = None;
        pp.error = None;
        // WSL-Ordner (#392) nie im UI-Thread lesen (könnte die VM starten).
        if super::doc::is_wsl_path(&pp.dir) {
            pp.error = Some(lang.t("WSL-Ordner: bitte den Ordnerbaum benutzen.", "WSL folder: please use the folder tree.").to_string());
        } else {
            let (tx, rx) = std::sync::mpsc::channel();
            let (ltx, lrx) = std::sync::mpsc::channel();
            let (dir, ctx) = (pp.dir.clone(), ctx.clone());
            std::thread::spawn(move || read_dir_job(&dir, &tx, &ltx, || ctx.request_repaint()));
            pp.loading = Some(rx);
            pp.links = Some(lrx);
        }
    }
    match pp.loading.as_ref().map(|rx| rx.try_recv()) {
        None | Some(Err(TryRecvError::Empty)) => {}
        Some(r) => {
            pp.loading = None;
            match r.unwrap_or_else(|e| Err(e.to_string())) {
                Ok(v) => {
                    pp.selected = pp.current.as_ref().and_then(|c| v.iter().position(|(p, _)| p == c)).unwrap_or(0);
                    pp.entries = v;
                    pp.reveal = 4;
                }
                Err(e) => pp.error = Some(e),
            }
        }
    }
    if pp.loading.is_none()
        && let Some(rx) = &pp.links
    {
        for p in rx.try_iter() {
            if let Some(e) = pp.entries.iter_mut().find(|e| e.0 == p) {
                e.1 = true;
            }
        }
    }
    let (now, pressed, pointer) = ctx.input(|i| (i.time, i.pointer.any_pressed(), i.pointer.interact_pos()));
    if pressed {
        pp.swallow = pp.nav.is_some_and(|(t, r)| now - t < DOUBLE_CLICK && pointer.is_some_and(|p| r.contains(p)));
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
    let mut by_click = false;
    let mut pick: Option<usize> = enter.then_some(pp.selected).filter(|_| n > 0);
    // Steht die Tastatur im Text, gehört sie jetzt der Liste: Nichts Getipptes landet in der Datei.
    if ctx.memory(|m| m.focused()).is_some_and(|f| ed.panes.groups.keys().any(|g| super::view::text_id(*g) == f)) {
        ctx.input_mut(|i| {
            i.events.retain(|e| !matches!(e, egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Cut | egui::Event::Key { pressed: true, .. }));
            // Eine IME-Eingabe endet, fügt aber nichts ein.
            for e in &mut i.events {
                if let egui::Event::Ime(egui::ImeEvent::Commit(t)) = e {
                    t.clear();
                }
            }
        });
    }
    let has_up = pp.dir.parent().is_some();
    // Eigene Fläche je Ordner und für „wird gelesen“: egui gibt einer Fläche sonst nur ihre letzte Größe, und die Liste
    // bliebe so niedrig wie der Hinweis.
    let id = Id::new(("ed_crumb_dir", pp.group, &pp.dir, pp.loading.is_some()));
    let resp = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(pp.anchor).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(220.0);
            ui.label(RichText::new(pp.dir.to_string_lossy().to_string()).small().weak());
            if let Some(e) = &pp.error {
                ui.label(RichText::new(e).small());
                return;
            }
            if pp.loading.is_some() {
                // Höhe der vorigen Liste behalten (die Liste springt beim Öffnen eines Ordners nicht zusammen).
                ui.set_min_size(pp.size);
                ui.label(RichText::new(lang.t("wird gelesen …", "reading …")).small());
                return;
            }
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (k, (path, is_dir)) in pp.entries.iter().enumerate() {
                    let name = if k == 0 && has_up { "..".to_string() } else { path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default() };
                    let label = if *is_dir { format!("📁 {name}") } else { name };
                    let cur = pp.current.as_ref() == Some(path);
                    let r = ui.selectable_label(k == pp.selected || cur, if cur { RichText::new(label).strong() } else { RichText::new(label) });
                    if k == pp.selected && (down || up || pp.reveal > 0) {
                        // Nach dem Öffnen gleich an der Stelle stehen, nicht erst hinrollen.
                        let how = if pp.reveal > 0 { egui::style::ScrollAnimation::none() } else { ui.style().scroll_animation };
                        r.scroll_to_me_animation(None, how);
                    }
                    if r.clicked() && !pp.swallow {
                        pick = Some(k);
                        by_click = true;
                    }
                }
            });
            pp.size = ui.min_rect().size();
        });
    });
    if pp.reveal > 0 && pp.loading.is_none() {
        pp.reveal -= 1;
        ctx.request_repaint();
    }
    let clicked_outside = pressed && !pp.swallow && !resp.response.contains_pointer() && pick.is_none();
    if esc || clicked_outside {
        ed.crumb_popup = None;
        ed.want_focus = true;
        return;
    }
    if let Some(k) = pick
        && let Some((path, is_dir)) = pp.entries.get(k).cloned()
    {
        if is_dir {
            pp.nav = by_click.then_some((now, resp.response.rect));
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

    /// Eine Verknüpfung auf einen Ordner (Windows: Junction, sonst symbolischer Link) lässt sich öffnen.
    #[test]
    fn a_link_to_a_folder_counts_as_a_folder() {
        let base = std::env::var("PANELDECK_TEST_ROOT").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir()).join(format!("pd-crumblink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (dir, target) = (base.join("dir"), base.join("target"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        let link = dir.join("zlink");
        #[cfg(windows)]
        let made = std::process::Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(&link).arg(&target).output().is_ok_and(|o| o.status.success());
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&target, &link).is_ok();
        if made {
            let list = |dir: &Path| {
                let ((tx, rx), (ltx, lrx)) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
                read_dir_job(dir, &tx, &ltx, || ());
                (rx.recv().unwrap().unwrap(), lrx.try_iter().collect::<Vec<_>>())
            };
            let (v, late) = list(&dir);
            assert!(v.contains(&(base.clone(), true)) && v.contains(&(dir.join("a.txt"), false)) && v.len() == 3);
            if cfg!(windows) {
                assert_eq!((v[1].clone(), late.len()), ((link.clone(), true), 0), "sofort erkannt");
                // Ziel nicht erreichbar: Die Liste folgt dem Link nicht und kennt ihn trotzdem als Ordner.
                std::fs::remove_dir(&target).unwrap();
                assert!(list(&dir).0.contains(&(link.clone(), true)));
            } else {
                assert!(v.contains(&(link.clone(), false)));
                assert_eq!(late, vec![link.clone()], "nachträglich erkannt");
            }
            // Nur die Verknüpfung entfernen, nie ihren Inhalt.
            let _ = std::fs::remove_dir(&link).or_else(|_| std::fs::remove_file(&link));
        } else {
            eprintln!("Verknüpfung ließ sich nicht anlegen – übersprungen");
        }
        assert!(read_listing(&base.join("missing"), &mut Vec::new()).is_err());
        let _ = std::fs::remove_dir_all(&base);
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
