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
use crate::markdown::{self, Doc, ImageSlot, PicSlot, RenderExt, RenderOpts};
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
/// So viele Formeln/Diagramme bleiben je Dokument als Textur.
const PIC_CACHE: usize = 1200;
/// Längste Seite eines gezeichneten Diagramms (Pixel).
const PIC_MAX_SIDE: u32 = 4096;

/// Gezeichnete Formel bzw. gezeichnetes Diagramm: RGBA, Größe in Punkten, Tiefe unter der Grundlinie.
type PicResult = Result<(u32, u32, Vec<u8>, Vec2, f32), String>;

enum Pic {
    Loading(Receiver<PicResult>),
    Ready(TextureHandle, Vec2, f32, u64),
    Failed(String),
}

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
    /// Formeln und Diagramme (Schlüssel: Art, Quelltext, Größe, Farbe, Pixeldichte).
    pics: HashMap<u64, Pic>,
    tick: u64,
}

impl MdState {
    /// Der Text ist der Ansicht gefolgt und auf Zeile `line` stehen geblieben (Kopfzeile einer eingeklappten Stelle).
    pub(super) fn text_stopped_at(&mut self, line: f32) {
        self.synced_line = Some(line);
    }

    #[cfg(test)]
    pub(super) fn scroll_offset(&self) -> f32 {
        self.offset
    }
}

/// Eingaben des Aufrufers.
pub(super) struct MdCx<'a> {
    pub lang: Lang,
    /// Kennung des Dokuments (für die Sprachauswahl der Codeblöcke).
    pub doc: u64,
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

/// Kantenlänge der Modus-Knöpfe.
const MODE_BTN: f32 = 20.0;

/// Rechtecke der drei Modus-Knöpfe (Text, Ansicht, Geteilt) in der Leiste `bar`: quadratisch, vertikal mittig und nie höher
/// als die Leiste (1 px Luft oben und unten), links beginnend.
pub(super) fn mode_button_rects(bar: Rect) -> [Rect; 3] {
    let side = MODE_BTN.min((bar.height() - 2.0).max(1.0));
    let x0 = bar.left() + 8.0;
    std::array::from_fn(|i| Rect::from_center_size(egui::pos2(x0 + side / 2.0 + i as f32 * (side + 2.0), bar.center().y), Vec2::splat(side)))
}

/// Leiste mit *Text | Ansicht | Geteilt* und *HTML exportieren …*. Liefert den neuen Modus, wenn er geändert wurde.
pub(super) fn mode_bar(ui: &mut Ui, rect: Rect, mode: MdMode, doc: u64, lang: Lang, cmds: &mut Vec<Cmd>) -> Option<MdMode> {
    let u = style::ui();
    ui.painter().rect_filled(rect, 0.0, u.surface.gamma_multiply(0.6));
    ui.painter().line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, u.border));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(8.0, 2.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let ui = &mut child;
    let mut pick = None;
    // Symbol-Knöpfe mit Tooltip (#558): feste Rechtecke mittig in der Leiste, nie höher als die Leiste.
    let rects = mode_button_rects(rect);
    for ((m, icon, label), r) in [(MdMode::Text, style::Icon::Note, lang.t("Text", "Text")), (MdMode::View, style::Icon::Eye, lang.t("Ansicht", "View")), (MdMode::Split, style::Icon::SplitRight, lang.t("Geteilt", "Split"))].into_iter().zip(rects) {
        let resp = ui.interact(r, Id::new(("md_mode_btn", doc, label)), egui::Sense::click());
        let on = mode == m;
        let hover = resp.hovered();
        let v = ui.visuals();
        let (text, strong, hover_bg) = (v.text_color(), v.strong_text_color(), v.widgets.hovered.bg_fill);
        if hover {
            ui.painter().rect_filled(r, 5.0, hover_bg);
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if on {
            ui.painter().rect_filled(r, 5.0, style::accent().gamma_multiply(0.28));
        }
        let col = if on { style::accent() } else if hover { strong } else { text.gamma_multiply(0.78) };
        style::paint_icon(ui.painter(), icon, r.center(), col);
        if resp.on_hover_text(label).clicked() && !on {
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

/// Erweiterung der Darstellung: Bilder, Formeln, Diagramme, gefärbte Codeblöcke mit Sprachauswahl.
struct Ext<'a> {
    images: &'a mut HashMap<PathBuf, Img>,
    pics: &'a mut HashMap<u64, Pic>,
    tick: &'a mut u64,
    /// Codeblöcke dieses Durchlaufs (Infozeile, Code) – für die Sprachauswahl (der wievielte gleiche Block).
    code_seen: Vec<(String, u64)>,
    doc: u64,
    lang: Lang,
    cmds: &'a mut Vec<Cmd>,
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

    fn math(&mut self, ui: &Ui, tex: &str, display: bool, size: f32, color: egui::Color32) -> Option<PicSlot> {
        let ppp = ui.ctx().pixels_per_point();
        let key = pic_key(&("math", tex, display, size.to_bits(), color.to_array(), ppp.to_bits()));
        let (t, d) = (tex.to_string(), display);
        let rgb = [color.r(), color.g(), color.b()];
        Some(self.pic(ui, key, format!("md_math_{key:x}"), move || {
            let m = markdown::pictures::math_svg(&t, d, size, Some(rgb))?;
            let (w, h, rgba) = raster(&m.svg, ppp, false)?;
            Ok((w, h, rgba, Vec2::new(m.width, m.height), m.depth))
        }))
    }

    fn mermaid(&mut self, ui: &Ui, src: &str) -> Option<PicSlot> {
        let ppp = ui.ctx().pixels_per_point();
        let key = pic_key(&("mermaid", src, ppp.to_bits()));
        let s = src.to_string();
        Some(self.pic(ui, key, format!("md_mermaid_{key:x}"), move || {
            let svg = markdown::pictures::mermaid_svg_timeout(&s)?;
            let (w, h, rgba) = raster(&svg, ppp, true)?;
            Ok((w, h, rgba, Vec2::new(w as f32, h as f32) / ppp, 0.0))
        }))
    }

    fn code_block(&mut self, ui: &mut Ui, info: &str, code: &str) -> bool {
        // Der wievielte Block mit gleicher Infozeile und gleichem Inhalt (für das Zurückschreiben der Sprache)?
        let h = pic_key(&(info, code));
        let nth = self.code_seen.iter().filter(|(i, c)| i == info && *c == h).count();
        self.code_seen.push((info.to_string(), h));
        let current = super::smart_md::fence_word(info).unwrap_or_default();
        let lang = self.lang;
        ui.horizontal(|ui| {
            ui.add_space((ui.available_width() - 150.0).max(0.0));
            let label = if current.is_empty() { lang.t("Sprache …", "Language …").to_string() } else { current.clone() };
            egui::ComboBox::from_id_salt(("md_fence_lang", self.doc, h, nth)).selected_text(egui::RichText::new(label).small()).width(140.0).height(320.0).show_ui(ui, |ui| {
                let mut pick = None;
                if ui.selectable_label(current.is_empty(), lang.t("(keine)", "(none)")).clicked() {
                    pick = Some(String::new());
                }
                for l in crate::editor::syntax::languages::LANGUAGES.iter().filter(|l| l.id != "plaintext") {
                    if ui.selectable_label(current == l.id, l.name).on_hover_text(l.id).clicked() {
                        pick = Some(l.id.to_string());
                    }
                }
                if let Some(p) = pick
                    && p != current
                {
                    self.cmds.push(Cmd::MdFenceLang { doc: self.doc, info: info.to_string(), code: code.to_string(), nth, lang: p });
                }
            })
            .response
            .on_hover_text(lang.t("Sprache des Codeblocks (ändert den Quelltext)", "Language of the code block (changes the source)"))
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        });
        super::smart_md::code_block(ui, info, code);
        true
    }
}

impl Ext<'_> {
    /// Formel/Diagramm aus dem Speicher holen bzw. im Hintergrund zeichnen lassen.
    fn pic(&mut self, ui: &Ui, key: u64, name: String, work: impl FnOnce() -> PicResult + Send + 'static) -> PicSlot {
        *self.tick += 1;
        let tick = *self.tick;
        if !self.pics.contains_key(&key) {
            if self.pics.len() >= PIC_CACHE
                && let Some(old) = self.pics.iter().filter_map(|(k, v)| if let Pic::Ready(_, _, _, t) = v { Some((*k, *t)) } else { None }).min_by_key(|(_, t)| *t).map(|(k, _)| k)
            {
                self.pics.remove(&old);
            }
            let (tx, rx) = channel();
            let c = ui.ctx().clone();
            std::thread::spawn(move || {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| Err("?".into()));
                let _ = tx.send(r);
                c.request_repaint();
            });
            self.pics.insert(key, Pic::Loading(rx));
        }
        let entry = self.pics.get_mut(&key).expect("eben eingetragen");
        if let Pic::Loading(rx) = entry {
            match rx.try_recv() {
                Ok(Ok((w, h, rgba, size, depth))) => {
                    let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    let tex = ui.ctx().load_texture(name, img, TextureOptions::LINEAR);
                    *entry = Pic::Ready(tex, size, depth, tick);
                }
                Ok(Err(e)) => *entry = Pic::Failed(e),
                Err(std::sync::mpsc::TryRecvError::Empty) => return PicSlot::Loading,
                Err(_) => *entry = Pic::Failed("?".into()),
            }
        }
        match entry {
            Pic::Ready(tex, size, depth, t) => {
                *t = tick;
                PicSlot::Ready { tex: tex.id(), size: *size, depth: *depth }
            }
            Pic::Failed(e) => PicSlot::Failed(e.clone()),
            Pic::Loading(_) => PicSlot::Loading,
        }
    }
}

/// Schlüssel für den Speicher der Formeln/Diagramme.
fn pic_key(v: &impl std::hash::Hash) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// SVG in Pixel der Anzeige zeichnen (`ppp` = Pixel je Punkt); `card`: auf weißen Grund (Diagramme sind für hellen Grund
/// gestaltet und sollen auch im dunklen Thema lesbar sein).
fn raster(svg: &str, ppp: f32, card: bool) -> Result<(u32, u32, Vec<u8>), String> {
    let lang = crate::state::lang();
    let doc = crate::imageview::svg::parse_str(svg).map_err(|e| e.text(lang))?;
    let (w, h, mut rgba, _) = doc.render(ppp.max(0.5), PIC_MAX_SIDE, 256 << 20).map_err(|e| e.text(lang))?;
    if card {
        for p in rgba.chunks_exact_mut(4) {
            let a = u32::from(p[3]);
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * a + 255 * (255 - a)) / 255) as u8;
            }
            p[3] = 255;
        }
    }
    Ok((w, h, rgba))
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
            let ropts = RenderOpts { local_links: true, copy_button: Some(lang.t("Kopieren", "Copy")), selectable: Some(lang.t("Kopieren", "Copy")), ..RenderOpts::default() };
            let mut ext = Ext { images: &mut st.images, pics: &mut st.pics, tick: &mut st.tick, code_seen: Vec::new(), doc: cx.doc, lang, cmds: &mut *cmds, base: cx.base, memory: cx.memory, ctx: ui.ctx().clone() };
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

    /// *Als HTML exportieren …*: Speichern-Dialog, dann die Seite im Hintergrund schreiben (Formeln und Diagramme zu
    /// zeichnen kann dauern). Liefert einen Hinweis für die Statusleiste (`None` = abgebrochen); das Ergebnis meldet
    /// [`Self::poll_md_exports`].
    pub(super) fn md_export_html(&mut self, doc: u64, views: &ViewSettings, lang: Lang, ctx: &egui::Context) -> Option<String> {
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
        let base = dir.filter(|p| !crate::pathfmt::is_remote(&p.to_string_lossy()));
        let (tx, rx) = channel();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let parsed = markdown::gfm::parse(&text, &opts);
            let svg = |k: markdown::html::SvgKind, src: &str| export_svg(k, src);
            let html = markdown::html::export(&parsed, &markdown::html::HtmlOpts { title: stem, base: base.as_deref(), svg: Some(&svg) });
            let msg = match crate::state::write_atomic(&target, html.as_bytes()) {
                Ok(()) => format!("{}: {}", lang.t("Als HTML exportiert", "Exported as HTML"), target.display()),
                Err(e) => format!("{}: {e}", lang.t("Export fehlgeschlagen", "Export failed")),
            };
            let _ = tx.send(msg);
            c.request_repaint();
        });
        self.md_exports.push(rx);
        Some(lang.t("HTML wird erzeugt …", "Creating HTML …").to_string())
    }

    /// Sprachauswahl am Codeblock: die Sprache im Zaun des Quelltexts ersetzen (ein Rückgängig-Schritt). Liefert einen
    /// Hinweis, wenn das nicht geht.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn md_set_fence_lang(&mut self, doc: u64, info: &str, code: &str, nth: usize, new_lang: &str, lang: Lang) -> Option<String> {
        let d = self.docs.get_mut(&doc)?;
        let text = d.text()?;
        let Some((r, new)) = super::md_fence::set_fence_lang(&text, info, code, nth, new_lang) else {
            return Some(lang.t("Der Codeblock wurde im Text nicht gefunden.", "The code block was not found in the text.").to_string());
        };
        let a = text[..r.start].chars().count();
        let b = a + text[r].chars().count();
        d.apply_user_edit(crate::editor::TextEdit::new(a..b, new));
        None
    }

    /// Fertige HTML-Exporte melden (jedes Bild).
    pub(super) fn poll_md_exports(&mut self) {
        if self.md_exports.is_empty() {
            return;
        }
        let mut done = Vec::new();
        self.md_exports.retain(|rx| match rx.try_recv() {
            Ok(m) => {
                done.push(m);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        for m in done {
            self.set_hint(m);
        }
    }
}

/// Formel/Diagramm für den HTML-Export als SVG (Formeln in `currentColor`, im Fließtext auf die Grundlinie gesetzt).
/// `None` = Quelltext zeigen (Fehler oder Zeitgrenze).
pub(super) fn export_svg(kind: markdown::html::SvgKind, src: &str) -> Option<String> {
    use markdown::html::SvgKind as K;
    match kind {
        K::MathDisplay => markdown::pictures::math_svg(src, true, 18.0, None).ok().map(|m| m.svg),
        K::MathInline => {
            let m = markdown::pictures::math_svg(src, false, 16.0, None).ok()?;
            Some(m.svg.replacen("<svg", &format!("<svg style=\"vertical-align:-{:.1}px\"", m.depth), 1))
        }
        K::Mermaid => markdown::pictures::mermaid_svg_timeout(src).ok(),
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

    /// #558: Die Modus-Knöpfe liegen in jeder Leistenhöhe und -breite ganz innerhalb der Leiste, ragen nie über den
    /// unteren (oder oberen) Rand, sind vertikal zentriert und überlappen sich nicht.
    #[test]
    fn mode_buttons_stay_inside_the_bar() {
        for h in [10.0_f32, 14.0, 18.0, 22.0, BAR_H, 30.0, 48.0] {
            let bar = Rect::from_min_size(egui::pos2(40.0, 7.0), Vec2::new(300.0, h));
            let rs = mode_button_rects(bar);
            for r in rs {
                assert!(bar.contains_rect(r), "h={h}: {r:?} nicht in {bar:?}");
                assert!((r.center().y - bar.center().y).abs() < 0.01, "h={h}: nicht zentriert");
            }
            assert!(rs[0].right() <= rs[1].left() && rs[1].right() <= rs[2].left(), "h={h}: überlappen");
        }
        let r = mode_button_rects(Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(300.0, BAR_H)));
        assert_eq!(r[0].height(), MODE_BTN, "volle Größe in der normalen Leiste");
    }

    /// #558: Die Leiste zeichnet sich mit Symbol-Knöpfen ohne Text, und ein Klick auf „Ansicht“ liefert den Modus.
    #[test]
    fn mode_bar_icon_click_picks_the_mode() {
        let ctx = egui::Context::default();
        let bar = Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(400.0, BAR_H));
        let target = mode_button_rects(bar)[1].center();
        let mut picked = Vec::new();
        for (i, ev) in [vec![egui::Event::PointerMoved(target)], vec![egui::Event::PointerButton { pos: target, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }], vec![egui::Event::PointerButton { pos: target, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]].into_iter().enumerate() {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(400.0, 100.0))), time: Some(0.1 * (i as f64 + 1.0)), events: ev, ..Default::default() };
            let mut cmds = Vec::new();
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(m) = mode_bar(ui, bar, MdMode::Text, 1, Lang::En, &mut cmds) {
                        picked.push(m);
                    }
                });
            });
        }
        assert_eq!(picked, vec![MdMode::View]);
    }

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
