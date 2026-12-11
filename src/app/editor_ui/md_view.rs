//! Markdown-Ansicht im Editor (#526, 3.11.0): Umschalter **Text | Ansicht | Geteilt** über Markdown-Dateien, die Ansicht
//! (GitHub-Markdown über `crate::markdown::gfm`, gezeichnet mit `crate::markdown::render_ext`), mitlaufendes Scrollen im
//! geteilten Modus und *Als HTML exportieren …* (`crate::markdown::html`).
//!
//! * Der Modus gilt je Datei und wird gemerkt (`editor-state.json` → `md_modes`); neue Dateien starten mit der Einstellung
//!   *Markdown-Ansicht* (Standard: Text).
//! * Bilder: lokale Dateien werden verkleinert im Hintergrund gelesen (Bildansicht, #522); Bilder aus dem Internet,
//!   Netz-/UNC- und WSL-Pfade nie (Platzhalter mit Grund).
//! * Links: `#anker` springt in der Ansicht, relative Pfade öffnen die Datei im Editor, Web-Links erst nach Rückfrage.

use super::view::Cmd;
pub(super) use crate::editor_svc::views::MdMode;
use crate::editor_svc::views::ViewSettings;
use crate::markdown::{self, Doc, ImageSlot, RenderExt, RenderOpts};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Align2, FontId, Id, Rect, Stroke, TextureHandle, TextureOptions, Ui, Vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

/// Höhe der Umschaltleiste.
pub(super) const BAR_H: f32 = 24.0;
/// Größere Dateien zeigt die Ansicht nicht (nur Text).
pub(super) const MAX_VIEW_BYTES: usize = 4 << 20;
/// Ab dieser Größe wird im Hintergrund gelesen.
const BG_PARSE_BYTES: usize = 128 << 10;
/// Längste Seite eines Bildes in der Ansicht (Pixel).
const IMG_MAX_SIDE: u32 = 2048;
/// So viele Bilder bleiben je Dokument als Textur.
const IMG_CACHE: usize = 64;

enum Img {
    Loading(Receiver<Result<(u32, u32, Vec<u8>), String>>),
    Ready(TextureHandle, Vec2, u64),
    Failed(String),
}

/// Zustand der Ansicht eines Dokuments.
#[derive(Default)]
pub(super) struct MdState {
    /// Modus dieses Dokuments (`None` = gemerkt je Pfad bzw. aus den Einstellungen).
    pub mode: Option<MdMode>,
    /// Gelesener Stand (Revision des Dokuments).
    parsed: Option<(u64, Arc<Doc>)>,
    job: Option<(u64, Receiver<Doc>)>,
    /// Lage der Blöcke im letzten Bild (relativ zum Anfang des Inhalts) und Inhaltshöhe – für das Scrollen.
    tops: Vec<f32>,
    anchors: Vec<(String, f32)>,
    content_h: f32,
    /// Bildlauf der Ansicht im letzten Bild und der, den der Text verlangt hat.
    offset: f32,
    want_offset: Option<f32>,
    /// Oberste Textzeile, zu der zuletzt abgeglichen wurde.
    synced_line: Option<f32>,
    /// Web-Link, der auf Bestätigung wartet.
    ask_url: Option<String>,
    images: HashMap<PathBuf, Img>,
    tick: u64,
}

/// Eingaben des Aufrufers.
pub(super) struct MdCx<'a> {
    pub lang: Lang,
    pub id: Id,
    /// Ordner der Datei (für relative Bilder und Links).
    pub base: Option<&'a Path>,
    pub views: &'a ViewSettings,
    pub memory: u64,
}

/// Was die Ansicht verlangt.
#[derive(Default)]
pub(super) struct MdOut {
    /// Der Nutzer hat die Ansicht gescrollt: diese Quellzeile (ab 0, mit Bruchteil) nach oben bringen.
    pub top_line: Option<f32>,
    pub clicked: bool,
}

/// Ist das Dokument Markdown (nach der Sprache des Editors)?
pub(super) fn is_markdown(lang: Option<&str>) -> bool {
    lang == Some("markdown")
}

/// Leiste mit *Text | Ansicht | Geteilt* und *HTML exportieren …*. Liefert den neuen Modus, wenn er geändert wurde.
pub(super) fn mode_bar(ui: &mut Ui, rect: Rect, mode: MdMode, doc: u64, lang: Lang, cmds: &mut Vec<Cmd>) -> Option<MdMode> {
    let u = style::ui();
    ui.painter().rect_filled(rect, 0.0, u.surface.gamma_multiply(0.6));
    ui.painter().line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, u.border));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(8.0, 2.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let ui = &mut child;
    let mut pick = None;
    for (m, label) in [(MdMode::Text, lang.t("Text", "Text")), (MdMode::View, lang.t("Ansicht", "View")), (MdMode::Split, lang.t("Geteilt", "Split"))] {
        if ui.selectable_label(mode == m, egui::RichText::new(label).small()).clicked() && mode != m {
            pick = Some(m);
        }
    }
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui
            .small_button(lang.t("Als HTML exportieren …", "Export as HTML …"))
            .on_hover_text(lang.t("Einzelne HTML-Seite ohne Internetzugriff und ohne Skripte", "Single HTML page without internet access and without scripts"))
            .clicked()
        {
            cmds.push(Cmd::MdExportHtml(doc));
        }
    });
    pick
}

impl MdState {
    /// Gelesenen Stand holen bzw. das Lesen anstoßen. `text` wird nur bei Bedarf geholt.
    fn doc(&mut self, ctx: &egui::Context, revision: u64, text: impl FnOnce() -> String, o: markdown::gfm::GfmOpts) -> Option<Arc<Doc>> {
        if let Some((rev, rx)) = &self.job {
            if let Ok(d) = rx.try_recv() {
                self.parsed = Some((*rev, Arc::new(d)));
                self.job = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        let fresh = self.parsed.as_ref().is_some_and(|(r, _)| *r == revision);
        let running = self.job.as_ref().is_some_and(|(r, _)| *r == revision);
        if !fresh && !running {
            let t = text();
            if t.len() < BG_PARSE_BYTES {
                self.parsed = Some((revision, Arc::new(markdown::gfm::parse(&t, &o))));
            } else {
                let (tx, rx) = channel();
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(markdown::gfm::parse(&t, &o));
                    c.request_repaint();
                });
                self.job = Some((revision, rx));
            }
        }
        self.parsed.as_ref().map(|(_, d)| Arc::clone(d))
    }

    /// Bildlauf (Offset der Ansicht) zu einer Quellzeile (ab 0, Bruchteil erlaubt).
    fn offset_for_line(&self, doc: &Doc, line: f32) -> Option<f32> {
        line_to_offset(&doc.lines, &self.tops, self.content_h, line)
    }
}

/// Quellzeile (ab 0) → Offset im Inhalt: zwischen den Oberkanten der Blöcke wird linear verteilt.
pub(super) fn line_to_offset(lines: &[(usize, usize)], tops: &[f32], content_h: f32, line: f32) -> Option<f32> {
    if lines.is_empty() || tops.len() != lines.len() {
        return None;
    }
    let l1 = line + 1.0;
    let i = match lines.iter().rposition(|(a, _)| *a as f32 <= l1) {
        Some(i) => i,
        None => return Some(0.0),
    };
    let (a, _) = lines[i];
    let next_line = lines.get(i + 1).map(|(n, _)| *n as f32).unwrap_or(lines[i].1 as f32 + 1.0);
    let next_top = tops.get(i + 1).copied().unwrap_or(content_h);
    let span = (next_line - a as f32).max(1.0);
    let k = ((l1 - a as f32) / span).clamp(0.0, 1.0);
    Some(tops[i] + (next_top - tops[i]) * k)
}

/// Offset im Inhalt → Quellzeile (ab 0): Umkehrung von [`line_to_offset`].
pub(super) fn offset_to_line(lines: &[(usize, usize)], tops: &[f32], content_h: f32, off: f32) -> Option<f32> {
    if lines.is_empty() || tops.len() != lines.len() {
        return None;
    }
    let i = tops.iter().rposition(|t| *t <= off).unwrap_or(0);
    let (a, _) = lines[i];
    let next_line = lines.get(i + 1).map(|(n, _)| *n as f32).unwrap_or(lines[i].1 as f32 + 1.0);
    let next_top = tops.get(i + 1).copied().unwrap_or(content_h);
    let h = (next_top - tops[i]).max(1.0);
    let k = ((off - tops[i]) / h).clamp(0.0, 1.0);
    Some((a as f32 + (next_line - a as f32) * k - 1.0).max(0.0))
}

/// Erweiterung der Darstellung: Bilder, gefärbte Codeblöcke.
struct Ext<'a> {
    images: &'a mut HashMap<PathBuf, Img>,
    tick: &'a mut u64,
    base: Option<&'a Path>,
    memory: u64,
    ctx: egui::Context,
}

impl RenderExt for Ext<'_> {
    fn image(&mut self, _ui: &Ui, url: &str) -> ImageSlot {
        let path = match markdown::html::resolve_image(self.base, url) {
            Ok(p) => p,
            Err(why) => return ImageSlot::Placeholder(why),
        };
        *self.tick += 1;
        let tick = *self.tick;
        if !self.images.contains_key(&path) {
            if self.images.len() >= IMG_CACHE {
                // Ältestes fertiges Bild vergessen.
                if let Some(old) = self.images.iter().filter_map(|(k, v)| if let Img::Ready(_, _, t) = v { Some((k.clone(), *t)) } else { None }).min_by_key(|(_, t)| *t).map(|(k, _)| k) {
                    self.images.remove(&old);
                }
            }
            let (tx, rx) = channel();
            let (p, mem, c) = (path.clone(), self.memory, self.ctx.clone());
            std::thread::spawn(move || {
                let r = crate::imageview::thumbnail(&p, IMG_MAX_SIDE, mem).map_err(|e| e.text(crate::state::lang()));
                let _ = tx.send(r);
                c.request_repaint();
            });
            self.images.insert(path.clone(), Img::Loading(rx));
        }
        let entry = self.images.get_mut(&path).expect("eben eingetragen");
        if let Img::Loading(rx) = entry {
            match rx.try_recv() {
                Ok(Ok((w, h, rgba))) => {
                    let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    let tex = self.ctx.load_texture(format!("md_img_{}", path.display()), img, TextureOptions::LINEAR);
                    let ppp = self.ctx.pixels_per_point().max(0.5);
                    *entry = Img::Ready(tex, Vec2::new(w as f32, h as f32) / ppp, tick);
                }
                Ok(Err(e)) => *entry = Img::Failed(e),
                Err(std::sync::mpsc::TryRecvError::Empty) => return ImageSlot::Loading,
                Err(_) => *entry = Img::Failed("?".into()),
            }
        }
        match entry {
            Img::Ready(tex, size, t) => {
                *t = tick;
                ImageSlot::Ready(tex.id(), *size)
            }
            Img::Failed(e) => ImageSlot::Placeholder(e.clone()),
            Img::Loading(_) => ImageSlot::Loading,
        }
    }

    fn code_block(&mut self, ui: &mut Ui, info: &str, code: &str) -> bool {
        super::smart_md::code_block(ui, info, code);
        true
    }
}

/// Zu großes Dokument für die Ansicht?
pub(super) fn too_large(bytes: usize) -> bool {
    bytes > MAX_VIEW_BYTES
}

/// Die Ansicht zeichnen. `text_top`: oberste Textzeile des Text-Teils (geteilter Modus), für das mitlaufende Scrollen.
#[allow(clippy::too_many_arguments)]
pub(super) fn show(ui: &mut Ui, rect: Rect, st: &mut MdState, revision: u64, bytes: usize, text: impl FnOnce() -> String, text_top: Option<f32>, cx: &MdCx, cmds: &mut Vec<Cmd>) -> MdOut {
    let mut out = MdOut::default();
    let lang = cx.lang;
    let u = style::ui();
    ui.painter().rect_filled(rect, 0.0, u.window_bg);
    if too_large(bytes) {
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, lang.t("Die Datei ist zu groß für die Markdown-Ansicht (über 4 MB).", "The file is too large for the Markdown view (over 4 MB)."), FontId::proportional(13.0), style::dim(ui));
        return out;
    }
    let opts = markdown::gfm::GfmOpts { emoji: cx.views.md_emoji, math: cx.views.md_math, mermaid: cx.views.md_mermaid };
    let Some(doc) = st.doc(ui.ctx(), revision, text, opts) else {
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, lang.t("Wird gelesen …", "Reading …"), FontId::proportional(13.0), style::dim(ui));
        return out;
    };
    let mut area = rect;
    // Rückfrage vor einem Web-Link
    if let Some(url) = st.ask_url.clone() {
        let bar = Rect::from_min_size(area.min, Vec2::new(area.width(), 28.0));
        area.min.y += 28.0;
        ui.painter().rect_filled(bar, 0.0, u.surface);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(Vec2::new(8.0, 3.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        child.label(egui::RichText::new(lang.t("Im Browser öffnen?", "Open in the browser?")).small());
        child.add(egui::Label::new(egui::RichText::new(&url).small().monospace()).truncate());
        if child.small_button(lang.t("Öffnen", "Open")).clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(&url));
            st.ask_url = None;
        }
        if child.small_button(lang.t("Abbrechen", "Cancel")).clicked() {
            st.ask_url = None;
        }
    }
    // Text → Ansicht: neuer Bildlauf, wenn sich die oberste Textzeile geändert hat.
    if let Some(l) = text_top
        && st.synced_line.is_none_or(|s| (s - l).abs() > 0.01)
    {
        st.synced_line = Some(l);
        st.want_offset = st.offset_for_line(&doc, l);
    }
    let mut sa = egui::ScrollArea::vertical().id_salt(cx.id).auto_shrink([false, false]);
    if let Some(o) = st.want_offset.take() {
        sa = sa.vertical_scroll_offset(o.max(0.0));
    }
    let forced = text_top.is_some();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
    let r = sa.show(&mut child, |ui| {
        egui::Frame::new().inner_margin(egui::Margin { left: 18, right: 18, top: 12, bottom: 24 }).show(ui, |ui| {
            ui.set_max_width((area.width() - 36.0).clamp(80.0, 920.0));
            let start = ui.cursor().top();
            let ropts = RenderOpts { local_links: true, copy_button: Some(lang.t("Kopieren", "Copy")), ..RenderOpts::default() };
            let mut ext = Ext { images: &mut st.images, tick: &mut st.tick, base: cx.base, memory: cx.memory, ctx: ui.ctx().clone() };
            let o = markdown::render_ext(ui, &doc, &ropts, &mut ext);
            st.tops = o.block_tops.iter().map(|t| t - start).collect();
            st.anchors = o.anchors.iter().map(|(a, t)| (a.clone(), t - start)).collect();
            st.content_h = ui.cursor().top() - start;
            (o.clicked_url, o.clicked_link)
        })
        .inner
    });
    let (url, link) = r.inner;
    let new_off = r.state.offset.y;
    if (new_off - st.offset).abs() > 0.5 && forced && r.inner_rect.contains(ui.ctx().pointer_hover_pos().unwrap_or_default()) {
        // Der Nutzer scrollt die Ansicht: Text folgt.
        out.top_line = offset_to_line(&doc.lines, &st.tops, st.content_h, new_off);
        if let Some(l) = out.top_line {
            // Der Text scrollt nur zeilenweise: so abgleichen, dass die Ansicht nicht zurückspringt.
            st.synced_line = Some(l.floor());
        }
    }
    st.offset = new_off;
    if let Some(u) = url {
        st.ask_url = Some(u);
    }
    if let Some(l) = link {
        match resolve_link(cx.base, &l) {
            LinkTarget::Anchor(a) => {
                if let Some((_, y)) = st.anchors.iter().find(|(n, _)| *n == a) {
                    st.want_offset = Some(*y);
                    ui.ctx().request_repaint();
                }
            }
            LinkTarget::File(p) => cmds.push(Cmd::OpenPath(p, false)),
            LinkTarget::Refused(why) => cmds.push(Cmd::Hint(why)),
        }
    }
    if ui.rect_contains_pointer(rect) && ui.input(|i| i.pointer.any_pressed()) {
        out.clicked = true;
    }
    out
}

/// So viele Dateien merkt sich der Modus der Markdown-Ansicht.
const MD_MODES_MAX: usize = 500;

impl super::EditorUi {
    /// Modus der Markdown-Ansicht: gewählt, sonst gemerkt je Pfad, sonst die Einstellung.
    pub(super) fn md_mode(&self, doc: u64, views: &ViewSettings) -> MdMode {
        if let Some(m) = self.md.get(&doc).and_then(|s| s.mode) {
            return m;
        }
        if let Some(p) = self.docs.get(&doc).and_then(|d| d.path.as_ref()) {
            let k = p.to_string_lossy();
            if let Some(m) = self.md_modes.iter().rev().find(|(x, _)| *x == k).and_then(|(_, m)| MdMode::from_id(m)) {
                return m;
            }
        }
        views.md_mode
    }

    /// Modus wählen (gilt für das Dokument und wird für seine Datei gemerkt).
    pub(super) fn set_md_mode(&mut self, doc: u64, mode: MdMode) {
        self.md.entry(doc).or_default().mode = Some(mode);
        if let Some(p) = self.docs.get(&doc).and_then(|d| d.path.as_ref()) {
            let k = p.to_string_lossy().to_string();
            self.md_modes.retain(|(x, _)| *x != k);
            self.md_modes.push((k, mode.id().to_string()));
            let over = self.md_modes.len().saturating_sub(MD_MODES_MAX);
            self.md_modes.drain(..over);
        }
    }

    /// *Als HTML exportieren …*: Speichern-Dialog, dann die Seite schreiben. Liefert den Hinweis für die Statusleiste
    /// (`None` = abgebrochen).
    pub(super) fn md_export_html(&mut self, doc: u64, views: &ViewSettings, lang: Lang) -> Option<String> {
        let d = self.docs.get(&doc)?;
        let text = d.text()?;
        let path = d.path.clone();
        let stem = path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "markdown".into());
        let dir = path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf);
        let target = crate::platform::notify::save_any(dir.as_deref(), &format!("{stem}.html"))?;
        if path.as_ref().is_some_and(|p| *p == target) {
            return Some(lang.t("Die Markdown-Datei selbst wird nicht überschrieben.", "The Markdown file itself is not overwritten.").to_string());
        }
        let opts = markdown::gfm::GfmOpts { emoji: views.md_emoji, math: views.md_math, mermaid: views.md_mermaid };
        let parsed = markdown::gfm::parse(&text, &opts);
        let base = dir.filter(|p| !crate::pathfmt::is_remote(&p.to_string_lossy()));
        let html = markdown::html::export(&parsed, &markdown::html::HtmlOpts { title: stem, base: base.as_deref(), svg: None });
        Some(match crate::state::write_atomic(&target, html.as_bytes()) {
            Ok(()) => format!("{}: {}", lang.t("Als HTML exportiert", "Exported as HTML"), target.display()),
            Err(e) => format!("{}: {e}", lang.t("Export fehlgeschlagen", "Export failed")),
        })
    }
}

/// Ziel eines lokalen Links der Ansicht.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum LinkTarget {
    /// Anker im selben Dokument (ohne `#`).
    Anchor(String),
    /// Datei im Editor öffnen (Anker in einer anderen Datei werden nicht angesprungen).
    File(PathBuf),
    /// Nicht erlaubt (Netzpfad, fehlender Ordner …) – Hinweis für den Nutzer.
    Refused(String),
}

/// Lokalen Link auflösen (relativ zum Ordner der Datei).
pub(super) fn resolve_link(base: Option<&Path>, url: &str) -> LinkTarget {
    let u = url.trim();
    if let Some(a) = u.strip_prefix('#') {
        return LinkTarget::Anchor(markdown::html::percent_decode(a).to_lowercase());
    }
    match markdown::html::resolve_image(base, u) {
        Ok(p) => LinkTarget::File(p),
        Err(why) => LinkTarget::Refused(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_and_offset_mapping_round_trips() {
        let lines = [(1, 1), (3, 5), (7, 7)];
        let tops = [0.0, 40.0, 200.0];
        assert_eq!(line_to_offset(&lines, &tops, 260.0, 0.0), Some(0.0));
        assert_eq!(line_to_offset(&lines, &tops, 260.0, 2.0), Some(40.0));
        // Zeile 5 (ab 0: 4) liegt halb zwischen Block 2 (Zeile 3) und Block 3 (Zeile 7)
        assert_eq!(line_to_offset(&lines, &tops, 260.0, 4.0), Some(120.0));
        assert_eq!(line_to_offset(&lines, &tops, 260.0, 6.0), Some(200.0));
        assert_eq!(line_to_offset(&lines, &tops, 260.0, 7.0), Some(260.0));
        for l in [0.0f32, 2.0, 3.0, 4.0, 6.0] {
            let o = line_to_offset(&lines, &tops, 260.0, l).unwrap();
            let back = offset_to_line(&lines, &tops, 260.0, o).unwrap();
            assert!((back - l).abs() < 0.01, "{l} → {o} → {back}");
        }
        assert_eq!(line_to_offset(&[], &[], 0.0, 3.0), None);
        assert_eq!(line_to_offset(&lines, &tops[..2], 0.0, 3.0), None, "Stand passt nicht");
    }

    #[test]
    fn links_resolve_locally_only() {
        let base = Path::new(if cfg!(windows) { r"C:\docs" } else { "/docs" });
        assert_eq!(resolve_link(Some(base), "#Setup%20Guide"), LinkTarget::Anchor("setup guide".into()));
        assert_eq!(resolve_link(Some(base), "b/c.md#x"), LinkTarget::File(base.join("b/c.md")));
        assert!(matches!(resolve_link(Some(base), "\\\\srv\\x.md"), LinkTarget::Refused(_)));
        assert!(matches!(resolve_link(None, "a.md"), LinkTarget::Refused(_)));
        assert!(is_markdown(Some("markdown")) && !is_markdown(Some("rust")) && !is_markdown(None));
    }
}
