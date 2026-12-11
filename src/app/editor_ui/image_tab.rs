//! Bild-Reiter des Editors (#522, 3.11.0): Bilder nur ansehen – zoomen (Mausrad, Plus/Minus, Doppelklick), verschieben
//! (Ziehen), die Ansicht drehen (90°-Schritte; die Datei bleibt, wie sie ist), Animationen abspielen, Belichtung bei
//! HDR/OpenEXR, Seiten/Größen von TIFF und ICO wählen, Infos und EXIF zeigen. Gelesen wird im Hintergrund
//! (`crate::imageview`); gezeichnet werden nur die sichtbaren Kacheln der passenden Vorschaustufe.
//!
//! Ein Bild-Reiter hat kein Dokument: `panes::Tab::image` trägt seine Kennung (zugleich `Tab::doc`, damit Reiter-Logik
//! wie Teilen, Ziehen und Schließen unverändert funktioniert); der Zustand liegt in `EditorUi::images`.

use super::view::Cmd;
use crate::imageview::{self, Content, Error, Format, Loaded, Pyramid};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Align2, Color32, ColorImage, FontId, Id, Key, Pos2, Rect, Sense, Shape, Stroke, TextureHandle, TextureOptions, Ui, Vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TOOLBAR_H: f32 = 28.0;
const INFO_H: f32 = 22.0;
const PAGES_W: f32 = 170.0;
const PANEL_W: f32 = 300.0;
/// Höchstens so viele Kacheln werden je Bild neu angelegt (der Rest folgt im nächsten Bild).
const TILES_PER_FRAME: usize = 6;
/// So viele Kacheln bleiben als Texturen im Speicher.
const MAX_TILES: usize = 48;
/// Kleinster und größter Maßstab (Bildschirmpixel je Bildpixel).
const MIN_ZOOM: f32 = 0.01;
const MAX_ZOOM: f32 = 64.0;
/// Ab diesem Maßstab zeigt die Ansicht harte Pixel (statt weich zu glätten).
const NEAREST_FROM: f32 = 3.0;

/// Maßstab: einpassen oder fester Wert.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Zoom {
    Fit,
    Scale(f32),
}

type TileKey = (usize, u32, u32, bool);

struct SvgJob {
    rx: Receiver<Result<(u32, u32, Vec<u8>, f32), Error>>,
}

/// Zustand eines Bild-Reiters.
pub(super) struct ImageTab {
    pub path: PathBuf,
    /// Verlangte Seite/Größe (TIFF, ICO).
    page: usize,
    started: bool,
    rx: Option<Receiver<Result<Loaded, Error>>>,
    loaded: Option<Loaded>,
    error: Option<Error>,
    /// Stand der Datei (Größe, Änderungszeit), zuletzt geprüft.
    stamp: Option<(u64, Option<std::time::SystemTime>)>,
    stamp_checked: Instant,
    // Ansicht
    zoom: Zoom,
    pan: Vec2,
    rot: u8,
    // Kacheln
    tiles: HashMap<TileKey, (TextureHandle, u64)>,
    tick: u64,
    checker: Option<TextureHandle>,
    // Animation
    playing: bool,
    frame: usize,
    frame_at: Instant,
    speed: f32,
    frame_tex: Option<(usize, TextureHandle)>,
    // HDR
    ev: f32,
    ev_changed: Option<Instant>,
    hdr_pyr: Option<Pyramid>,
    hdr_shown_ev: f32,
    hdr_job: Option<(f32, Receiver<Pyramid>)>,
    // SVG
    svg_tex: Option<(TextureHandle, f32)>,
    svg_job: Option<SvgJob>,
    // Infofenster
    info_open: bool,
    gps_shown: bool,
}

impl ImageTab {
    pub fn new(path: PathBuf) -> Self {
        ImageTab {
            path,
            page: 0,
            started: false,
            rx: None,
            loaded: None,
            error: None,
            stamp: None,
            stamp_checked: Instant::now(),
            zoom: Zoom::Fit,
            pan: Vec2::ZERO,
            rot: 0,
            tiles: HashMap::new(),
            tick: 0,
            checker: None,
            playing: true,
            frame: 0,
            frame_at: Instant::now(),
            speed: 1.0,
            frame_tex: None,
            ev: 0.0,
            ev_changed: None,
            hdr_pyr: None,
            hdr_shown_ev: 0.0,
            hdr_job: None,
            svg_tex: None,
            svg_job: None,
            info_open: false,
            gps_shown: false,
        }
    }

    /// Dateiname für die Reiterleiste.
    pub fn title(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| self.path.to_string_lossy().to_string())
    }

    /// Format und Größe, sobald geladen (für `editor_list`).
    pub fn summary(&self) -> Option<(&'static str, u32, u32)> {
        self.loaded.as_ref().map(|l| (l.format.name(), l.info.w, l.info.h))
    }

    /// Fehlertext, falls das Laden gescheitert ist.
    pub fn error_text(&self, lang: Lang) -> Option<String> {
        self.error.as_ref().map(|e| e.text(lang))
    }

    fn file_stamp(path: &Path) -> Option<(u64, Option<std::time::SystemTime>)> {
        let m = std::fs::metadata(path).ok()?;
        Some((m.len(), m.modified().ok()))
    }

    fn start(&mut self, ctx: &egui::Context, memory: u64) {
        self.started = true;
        self.stamp = Self::file_stamp(&self.path);
        self.stamp_checked = Instant::now();
        let (tx, rx) = channel();
        let (path, page, c) = (self.path.clone(), self.page, ctx.clone());
        self.rx = Some(rx);
        std::thread::spawn(move || {
            let r = imageview::open(&path, page, memory);
            let _ = tx.send(r);
            c.request_repaint();
        });
    }

    /// Neu lesen (Knopf, geänderte Datei); die Ansicht bleibt.
    pub fn reload(&mut self) {
        self.started = false;
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        match rx.try_recv() {
            Ok(Ok(l)) => {
                self.rx = None;
                self.error = None;
                self.tiles.clear();
                self.frame_tex = None;
                self.svg_tex = None;
                self.svg_job = None;
                self.hdr_pyr = None;
                self.hdr_job = None;
                self.frame = self.frame.min(match &l.content {
                    Content::Anim { frames, .. } => frames.len().saturating_sub(1),
                    _ => 0,
                });
                self.frame_at = Instant::now();
                self.page = l.page;
                self.loaded = Some(l);
                ctx.request_repaint();
            }
            Ok(Err(e)) => {
                self.rx = None;
                self.loaded = None;
                self.error = Some(e);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                self.error = Some(Error::Io("loading stopped".into()));
            }
        }
    }

    /// Natürliche Größe des Bildes (Pixel bzw. SVG-Einheiten).
    fn natural(&self) -> Option<(f32, f32)> {
        let l = self.loaded.as_ref()?;
        Some(match &l.content {
            Content::Svg(d) => d.size(),
            _ => (l.info.w as f32, l.info.h as f32),
        })
    }

    fn rotated(&self) -> Option<(f32, f32)> {
        let (w, h) = self.natural()?;
        Some(if self.rot % 2 == 1 { (h, w) } else { (w, h) })
    }

    fn fit_scale(&self, avail: Vec2) -> f32 {
        let Some((rw, rh)) = self.rotated() else { return 1.0 };
        let s = (avail.x / rw.max(1.0)).min(avail.y / rh.max(1.0));
        let vector = matches!(self.loaded.as_ref().map(|l| &l.content), Some(Content::Svg(_)));
        let s = if vector { s } else { s.min(1.0) };
        s.clamp(MIN_ZOOM, MAX_ZOOM)
    }

    fn scale(&self, avail: Vec2) -> f32 {
        match self.zoom {
            Zoom::Fit => self.fit_scale(avail),
            Zoom::Scale(s) => s,
        }
    }

    fn set_scale(&mut self, s: f32) {
        self.zoom = Zoom::Scale(s.clamp(MIN_ZOOM, MAX_ZOOM));
    }

    fn rotate(&mut self, right: bool) {
        self.rot = if right { (self.rot + 1) % 4 } else { (self.rot + 3) % 4 };
        self.pan = Vec2::ZERO;
    }

    fn touch_tile(&mut self, key: TileKey) -> bool {
        self.tick += 1;
        let t = self.tick;
        if let Some(e) = self.tiles.get_mut(&key) {
            e.1 = t;
            true
        } else {
            false
        }
    }

    fn evict(&mut self) {
        while self.tiles.len() > MAX_TILES {
            let Some(old) = self.tiles.iter().min_by_key(|(_, (_, t))| *t).map(|(k, _)| *k) else { break };
            self.tiles.remove(&old);
        }
    }
}

/// Eingaben, die der Aufrufer liefert.
pub(super) struct ImageCx {
    pub lang: Lang,
    pub id: Id,
    pub memory: u64,
    pub request_focus: bool,
}

#[derive(Default)]
pub(super) struct ImageOut {
    pub clicked: bool,
    pub focused: bool,
}

fn rot_vec(d: Vec2, rot: u8) -> Vec2 {
    match rot % 4 {
        0 => d,
        1 => Vec2::new(-d.y, d.x),
        2 => Vec2::new(-d.x, -d.y),
        _ => Vec2::new(d.y, -d.x),
    }
}

/// Eckpunkte (links oben, rechts oben, rechts unten, links unten) des Teilrechtecks `src` (Bildpixel) auf dem Schirm.
fn quad_corners(src: Rect, nat: (f32, f32), center: Pos2, scale: f32, rot: u8) -> [Pos2; 4] {
    let c = Vec2::new(nat.0 / 2.0, nat.1 / 2.0);
    let map = |p: Pos2| center + rot_vec(p.to_vec2() - c, rot) * scale;
    let pts = [map(src.left_top()), map(src.right_top()), map(src.right_bottom()), map(src.left_bottom())];
    // Bei Vierteldrehungen ist das Ergebnis achsenparallel: auf (links oben, rechts oben, …) bringen.
    let min = Pos2::new(pts.iter().map(|p| p.x).fold(f32::MAX, f32::min), pts.iter().map(|p| p.y).fold(f32::MAX, f32::min));
    let max = Pos2::new(pts.iter().map(|p| p.x).fold(f32::MIN, f32::max), pts.iter().map(|p| p.y).fold(f32::MIN, f32::max));
    [min, Pos2::new(max.x, min.y), max, Pos2::new(min.x, max.y)]
}

/// Textur-Ecken (links oben, rechts oben, rechts unten, links unten), die zu den Bildschirmecken gehören, wenn die Ansicht
/// `rot` Vierteldrehungen im Uhrzeigersinn hat.
fn uv_for(rot: u8, uv: Rect) -> [Pos2; 4] {
    let tex = [uv.left_top(), uv.right_top(), uv.right_bottom(), uv.left_bottom()];
    let r = (rot % 4) as usize;
    [tex[(4 - r) % 4], tex[(5 - r) % 4], tex[(6 - r) % 4], tex[(7 - r) % 4]]
}

fn push_quad(painter: &egui::Painter, tex: egui::TextureId, corners: [Pos2; 4], uvs: [Pos2; 4]) {
    let mut mesh = egui::Mesh::with_texture(tex);
    for (p, uv) in corners.into_iter().zip(uvs) {
        mesh.vertices.push(egui::epaint::Vertex { pos: p, uv, color: Color32::WHITE });
    }
    mesh.indices.extend([0, 1, 2, 0, 2, 3]);
    painter.add(Shape::mesh(mesh));
}

fn load_color(ctx: &egui::Context, name: String, w: u32, h: u32, rgba: &[u8], nearest: bool) -> TextureHandle {
    let img = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba);
    let opts = if nearest { TextureOptions::NEAREST } else { TextureOptions::LINEAR };
    ctx.load_texture(name, img, opts)
}

fn checker_tex(ctx: &egui::Context) -> TextureHandle {
    let (a, b) = (60u8, 80u8);
    let mut px = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16 {
        for x in 0..16 {
            let v = if (x / 8 + y / 8) % 2 == 0 { a } else { b };
            px.extend([v, v, v, 255]);
        }
    }
    let img = ColorImage::from_rgba_unmultiplied([16, 16], &px);
    ctx.load_texture("image_checker", img, TextureOptions { wrap_mode: egui::TextureWrapMode::Repeat, ..TextureOptions::NEAREST })
}

fn human(n: u64) -> String {
    if n >= 10 << 20 {
        format!("{} MB", n >> 20)
    } else if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / 1_048_576.0)
    } else if n >= 1024 {
        format!("{} KB", n >> 10)
    } else {
        format!("{n} B")
    }
}

/// Reiter zeichnen. `rect` ist die ganze Fläche unter der Reiterleiste.
pub(super) fn show(ui: &mut Ui, rect: Rect, it: &mut ImageTab, cx: &ImageCx, cmds: &mut Vec<Cmd>) -> ImageOut {
    let mut out = ImageOut::default();
    let lang = cx.lang;
    let ctx = ui.ctx().clone();
    let u = style::ui();
    if !it.started && it.rx.is_none() {
        it.start(&ctx, cx.memory);
    }
    it.poll(&ctx);
    // Geänderte Datei erkennen (nur lokal, höchstens einmal je Sekunde).
    if it.rx.is_none() && it.started && it.stamp_checked.elapsed() > Duration::from_millis(1000) && !crate::pathfmt::is_remote(&it.path.to_string_lossy()) && !crate::wsl::is_wsl_unc(&it.path.to_string_lossy()) {
        it.stamp_checked = Instant::now();
        let now = ImageTab::file_stamp(&it.path);
        if now.is_some() && now != it.stamp {
            it.start(&ctx, cx.memory);
        }
    }
    if it.rx.is_none() && it.started {
        ctx.request_repaint_after(Duration::from_millis(1000));
    }
    let bar = Rect::from_min_size(rect.min, Vec2::new(rect.width(), TOOLBAR_H));
    let info = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - INFO_H), rect.max);
    let mut main = Rect::from_min_max(Pos2::new(rect.left(), bar.bottom()), Pos2::new(rect.right(), info.top()));
    ui.painter().rect_filled(rect, 0.0, u.window_bg);
    toolbar(ui, bar, it, cx, cmds);
    // Seitenleiste (TIFF-Seiten, ICO-Größen)
    let pages: Vec<imageview::Page> = it.loaded.as_ref().map(|l| l.pages.clone()).unwrap_or_default();
    if pages.len() > 1 && main.width() > PAGES_W + 120.0 {
        let pr = Rect::from_min_size(main.min, Vec2::new(PAGES_W, main.height()));
        main.min.x += PAGES_W;
        pages_panel(ui, pr, it, &pages, cx);
    }
    if it.info_open && main.width() > PANEL_W + 160.0 {
        let pr = Rect::from_min_max(Pos2::new(main.right() - PANEL_W, main.top()), main.max);
        main.max.x -= PANEL_W;
        info_panel(ui, pr, it, lang);
    }
    // Zeichenfläche
    let resp = ui.interact(main, cx.id, Sense::click_and_drag());
    if cx.request_focus {
        resp.request_focus();
    }
    if resp.clicked() || resp.drag_started() || resp.double_clicked() {
        resp.request_focus();
        out.clicked = true;
    }
    out.focused = resp.has_focus();
    let painter = ui.painter().with_clip_rect(main);
    if it.loaded.is_none() {
        let msg = match &it.error {
            Some(e) => e.text(lang),
            None => lang.t("Bild wird geladen …", "Loading image …").to_string(),
        };
        let col = if it.error.is_some() { u.warning } else { style::dim(ui) };
        painter.text(main.center() - Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, msg, FontId::proportional(13.0), col);
        if let Some(e) = &it.error
            && e.offer_text()
        {
            let r = Rect::from_center_size(main.center() + Vec2::new(0.0, 16.0), Vec2::new(160.0, 24.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::top_down(egui::Align::Center)));
            if child.button(lang.t("Als Text öffnen", "Open as text")).clicked() {
                cmds.push(Cmd::OpenAsText(it.path.clone()));
            }
        }
        status_bar(ui, info, it, 1.0, lang);
        return out;
    }
    // Eingaben: Zoom, Verschieben, Tasten
    let avail = main.size();
    let old_scale = it.scale(avail);
    let hover = resp.hovered() || resp.has_focus();
    if hover {
        let (scroll, pinch, ptr) = ui.input(|i| (i.raw_scroll_delta.y, i.zoom_delta(), i.pointer.hover_pos()));
        let mut k = pinch;
        if scroll != 0.0 {
            k *= (scroll * 0.0025).exp();
        }
        if (k - 1.0).abs() > 1e-4 {
            let ns = (old_scale * k).clamp(MIN_ZOOM, MAX_ZOOM);
            let m = ptr.unwrap_or(main.center());
            let base = main.center() + it.pan;
            let kk = ns / old_scale;
            let newc = m - (m - base) * kk;
            it.pan = newc - main.center();
            it.set_scale(ns);
        }
    }
    if resp.dragged() {
        it.pan += resp.drag_delta();
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        if it.zoom == Zoom::Fit {
            it.zoom = Zoom::Scale(old_scale);
        }
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    if resp.double_clicked() {
        if it.zoom == Zoom::Fit {
            let m = resp.interact_pointer_pos().unwrap_or(main.center());
            let base = main.center() + it.pan;
            let kk = 1.0 / old_scale;
            it.pan = (m - (m - base) * kk) - main.center();
            it.set_scale(1.0);
        } else {
            it.zoom = Zoom::Fit;
            it.pan = Vec2::ZERO;
        }
    }
    if hover {
        let key = |m: egui::Modifiers, k: Key| ui.input_mut(|i| i.consume_key(m, k));
        if key(egui::Modifiers::NONE, Key::Plus) || key(egui::Modifiers::NONE, Key::Equals) || key(egui::Modifiers::CTRL, Key::Plus) || key(egui::Modifiers::CTRL, Key::Equals) {
            it.set_scale(old_scale * 1.25);
        }
        if key(egui::Modifiers::NONE, Key::Minus) || key(egui::Modifiers::CTRL, Key::Minus) {
            it.set_scale(old_scale / 1.25);
        }
        if key(egui::Modifiers::NONE, Key::Num0) || key(egui::Modifiers::CTRL, Key::Num0) {
            it.zoom = Zoom::Fit;
            it.pan = Vec2::ZERO;
        }
        if key(egui::Modifiers::NONE, Key::Num1) {
            it.set_scale(1.0);
            it.pan = Vec2::ZERO;
        }
        if key(egui::Modifiers::NONE, Key::R) {
            it.rotate(true);
        }
        if key(egui::Modifiers::SHIFT, Key::R) {
            it.rotate(false);
        }
        if key(egui::Modifiers::NONE, Key::Space) {
            it.playing = !it.playing;
            it.frame_at = Instant::now();
        }
        let step = 40.0;
        for (k, d) in [(Key::ArrowLeft, Vec2::new(step, 0.0)), (Key::ArrowRight, Vec2::new(-step, 0.0)), (Key::ArrowUp, Vec2::new(0.0, step)), (Key::ArrowDown, Vec2::new(0.0, -step))] {
            if key(egui::Modifiers::NONE, k) {
                it.pan += d;
                if it.zoom == Zoom::Fit {
                    it.zoom = Zoom::Scale(old_scale);
                }
            }
        }
    }
    let scale = it.scale(avail);
    // Verschiebung begrenzen: ein Stück des Bildes bleibt sichtbar.
    if let Some((rw, rh)) = it.rotated() {
        let (sw, sh) = (rw * scale, rh * scale);
        let keep = 48.0;
        let lim = Vec2::new(((sw + avail.x) / 2.0 - keep).max(0.0), ((sh + avail.y) / 2.0 - keep).max(0.0));
        it.pan = Vec2::new(it.pan.x.clamp(-lim.x, lim.x), it.pan.y.clamp(-lim.y, lim.y));
        if it.zoom == Zoom::Fit {
            it.pan = Vec2::ZERO;
        }
    }
    draw(ui, &painter, main, it, scale, cx);
    status_bar(ui, info, it, scale, lang);
    out
}

fn toolbar(ui: &mut Ui, bar: Rect, it: &mut ImageTab, cx: &ImageCx, cmds: &mut Vec<Cmd>) {
    let lang = cx.lang;
    let u = style::ui();
    ui.painter().rect_filled(bar, 0.0, u.surface.gamma_multiply(0.6));
    ui.painter().line_segment([bar.left_bottom(), bar.right_bottom()], Stroke::new(1.0_f32, u.border));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(Vec2::new(8.0, 3.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let ui = &mut child;
    let cur = match it.zoom {
        Zoom::Scale(s) => s,
        Zoom::Fit => 1.0,
    };
    if ui.small_button(lang.t("Einpassen", "Fit")).on_hover_text("0").clicked() {
        it.zoom = Zoom::Fit;
        it.pan = Vec2::ZERO;
    }
    if ui.small_button("100 %").on_hover_text("1").clicked() {
        it.set_scale(1.0);
        it.pan = Vec2::ZERO;
    }
    if ui.small_button("−").on_hover_text("−").clicked() {
        it.set_scale(cur / 1.25);
    }
    if ui.small_button("+").on_hover_text("+").clicked() {
        it.set_scale(cur * 1.25);
    }
    ui.separator();
    if ui.small_button("↺").on_hover_text(lang.t("Ansicht nach links drehen (Umschalt+R)", "Rotate view left (Shift+R)")).clicked() {
        it.rotate(false);
    }
    if ui.small_button("↻").on_hover_text(lang.t("Ansicht nach rechts drehen (R)", "Rotate view right (R)")).clicked() {
        it.rotate(true);
    }
    // Animation
    if let Some(Content::Anim { frames, .. }) = it.loaded.as_ref().map(|l| &l.content) {
        let n = frames.len();
        ui.separator();
        if ui.small_button(if it.playing { lang.t("Pause", "Pause") } else { lang.t("Abspielen", "Play") }).on_hover_text("Space").clicked() {
            it.playing = !it.playing;
            it.frame_at = Instant::now();
        }
        if ui.small_button("◀").on_hover_text(lang.t("Voriges Einzelbild", "Previous frame")).clicked() {
            it.playing = false;
            it.frame = (it.frame + n - 1) % n;
        }
        if ui.small_button("▶").on_hover_text(lang.t("Nächstes Einzelbild", "Next frame")).clicked() {
            it.playing = false;
            it.frame = (it.frame + 1) % n;
        }
        ui.label(egui::RichText::new(format!("{}/{n}", it.frame + 1)).small());
        egui::ComboBox::from_id_salt("img_speed").width(60.0).selected_text(format!("{}×", it.speed)).show_ui(ui, |ui| {
            for s in [0.25f32, 0.5, 1.0, 2.0, 4.0] {
                ui.selectable_value(&mut it.speed, s, format!("{s}×"));
            }
        });
    }
    // Belichtung (nur Ansicht)
    if matches!(it.loaded.as_ref().map(|l| &l.content), Some(Content::Hdr(_))) {
        ui.separator();
        ui.label(egui::RichText::new(lang.t("Belichtung", "Exposure")).small());
        let before = it.ev;
        ui.add(egui::Slider::new(&mut it.ev, -8.0..=8.0).step_by(0.1).suffix(" EV").fixed_decimals(1));
        if (before - it.ev).abs() > f32::EPSILON {
            it.ev_changed = Some(Instant::now());
        }
        if ui.small_button("0").clicked() {
            it.ev = 0.0;
            it.ev_changed = Some(Instant::now());
        }
    }
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.small_button(lang.t("Infos", "Info")).on_hover_text(lang.t("Größe, EXIF, Bild-KI-Parameter", "Size, EXIF, image AI parameters")).clicked() {
            it.info_open = !it.info_open;
        }
        if ui.small_button(lang.t("Neu laden", "Reload")).clicked() {
            it.reload();
        }
        if matches!(it.loaded.as_ref().map(|l| l.format), Some(Format::Svg)) && ui.small_button(lang.t("Als Text öffnen", "Open as text")).clicked() {
            cmds.push(Cmd::OpenAsText(it.path.clone()));
        }
    });
}

fn pages_panel(ui: &mut Ui, r: Rect, it: &mut ImageTab, pages: &[imageview::Page], cx: &ImageCx) {
    let u = style::ui();
    ui.painter().rect_filled(r, 0.0, u.surface.gamma_multiply(0.5));
    ui.painter().line_segment([r.right_top(), r.right_bottom()], Stroke::new(1.0_f32, u.border));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink(4.0)).layout(egui::Layout::top_down(egui::Align::Min)));
    egui::ScrollArea::vertical().id_salt(("img_pages", cx.id)).show(&mut child, |ui| {
        let mut pick = None;
        for (i, p) in pages.iter().enumerate() {
            let sel = i == it.page;
            if ui.selectable_label(sel, &p.label).clicked() && !sel {
                pick = Some(i);
            }
        }
        if let Some(i) = pick {
            it.page = i;
            it.started = false;
            it.zoom = Zoom::Fit;
            it.pan = Vec2::ZERO;
        }
    });
}

fn info_panel(ui: &mut Ui, r: Rect, it: &mut ImageTab, lang: Lang) {
    let u = style::ui();
    ui.painter().rect_filled(r, 0.0, u.surface.gamma_multiply(0.5));
    ui.painter().line_segment([r.left_top(), r.left_bottom()], Stroke::new(1.0_f32, u.border));
    let Some(l) = it.loaded.as_ref() else { return };
    let info = l.info.clone();
    let path = it.path.clone();
    let mut gps_shown = it.gps_shown;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink(8.0)).layout(egui::Layout::top_down(egui::Align::Min)));
    egui::ScrollArea::vertical().id_salt("img_info_scroll").auto_shrink([false, false]).show(&mut child, |ui| {
        ui.set_width(PANEL_W - 24.0);
        let row = |ui: &mut Ui, k: &str, v: String| {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(k).small().color(style::dim(ui)));
                ui.add(egui::Label::new(egui::RichText::new(v).small()).selectable(true));
            });
        };
        row(ui, lang.t("Datei", "File"), path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        row(ui, lang.t("Ordner", "Folder"), path.parent().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        row(ui, lang.t("Format", "Format"), info.format.to_string());
        row(ui, lang.t("Größe", "Size"), format!("{} × {} px", info.w, info.h));
        row(ui, lang.t("Dateigröße", "File size"), human(info.file_bytes));
        if !info.color.is_empty() {
            row(ui, lang.t("Farbart", "Colour"), info.color.clone());
        }
        for n in &info.notes {
            ui.label(egui::RichText::new(n).small().color(u.warning));
        }
        if !info.exif.is_empty() {
            ui.add_space(6.0);
            ui.label(egui::RichText::new("EXIF").strong());
            for (k, v) in &info.exif {
                row(ui, k, v.clone());
            }
        }
        if let Some(g) = &info.gps {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(lang.t("Aufnahmeort (GPS)", "Location (GPS)")).strong());
            if gps_shown {
                row(ui, lang.t("Position", "Position"), g.clone());
                ui.label(egui::RichText::new(lang.t("Wird nie an Agenten weitergegeben.", "Never passed on to agents.")).small().color(style::dim(ui)));
            } else if ui.small_button(lang.t("Standort anzeigen", "Show location")).clicked() {
                gps_shown = true;
            }
        }
        for (k, t) in &info.texts {
            ui.add_space(6.0);
            let title = match k.as_str() {
                "parameters" | "paneldeck" | "prompt" | "workflow" => format!("{} – {k}", lang.t("Bild-KI", "Image AI")),
                _ => k.clone(),
            };
            ui.label(egui::RichText::new(title).strong());
            ui.add(egui::Label::new(egui::RichText::new(t).small().monospace()).selectable(true));
            if ui.small_button(lang.t("Kopieren", "Copy")).clicked() {
                ui.ctx().copy_text(t.clone());
            }
        }
    });
    it.gps_shown = gps_shown;
}

fn status_bar(ui: &mut Ui, r: Rect, it: &ImageTab, scale: f32, lang: Lang) {
    let u = style::ui();
    ui.painter().rect_filled(r, 0.0, u.surface);
    ui.painter().line_segment([r.left_top(), r.right_top()], Stroke::new(1.0_f32, u.border));
    let text = match &it.loaded {
        Some(l) => {
            let mut s = format!("{} × {} px · {} · {}", l.info.w, l.info.h, l.info.format, human(l.info.file_bytes));
            s += &format!(" · {}%", (scale * 100.0).round());
            if it.rot != 0 {
                s += &format!(" · {}°", u32::from(it.rot) * 90);
            }
            if it.rx.is_some() {
                s += &format!(" · {}", lang.t("lädt …", "loading …"));
            }
            s
        }
        None => it.path.to_string_lossy().to_string(),
    };
    ui.painter().text(r.left_center() + Vec2::new(8.0, 0.0), Align2::LEFT_CENTER, text, FontId::proportional(11.5), style::dim(ui));
}

fn draw(ui: &mut Ui, painter: &egui::Painter, main: Rect, it: &mut ImageTab, scale: f32, cx: &ImageCx) {
    let ctx = ui.ctx().clone();
    let Some(nat) = it.natural() else { return };
    let center = main.center() + it.pan;
    let nearest = scale >= NEAREST_FROM;
    let whole = quad_corners(Rect::from_min_size(Pos2::ZERO, Vec2::new(nat.0, nat.1)), nat, center, scale, it.rot);
    let area = Rect::from_min_max(whole[0], whole[2]);
    // Schachbrett hinter dem Bild (zeigt Durchsichtiges)
    let vis = area.intersect(main);
    if vis.width() > 0.0 && vis.height() > 0.0 {
        let ck = it.checker.get_or_insert_with(|| checker_tex(&ctx)).id();
        let uv = Rect::from_min_max(Pos2::new((vis.left() - area.left()) / 16.0, (vis.top() - area.top()) / 16.0), Pos2::new((vis.right() - area.left()) / 16.0, (vis.bottom() - area.top()) / 16.0));
        push_quad(painter, ck, [vis.left_top(), vis.right_top(), vis.right_bottom(), vis.left_bottom()], [uv.left_top(), uv.right_top(), uv.right_bottom(), uv.left_bottom()]);
    }
    let kind = match it.loaded.as_ref().map(|l| &l.content) {
        Some(Content::Still(_)) => 0,
        Some(Content::Anim { .. }) => 1,
        Some(Content::Hdr(_)) => 2,
        Some(Content::Svg(_)) => 3,
        None => return,
    };
    match kind {
        0 => {
            let pyr = match it.loaded.as_ref().map(|l| &l.content) {
                Some(Content::Still(p)) => Arc::clone(p),
                _ => return,
            };
            draw_pyramid(&ctx, painter, main, it, &pyr, nat, center, scale, nearest);
        }
        2 => {
            hdr_tick(&ctx, it);
            if let Some(pyr) = it.hdr_pyr.take() {
                draw_pyramid(&ctx, painter, main, it, &pyr, nat, center, scale, nearest);
                it.hdr_pyr = Some(pyr);
            }
        }
        1 => draw_anim(&ctx, painter, it, whole),
        _ => draw_svg(&ctx, painter, it, whole, scale, cx),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_pyramid(ctx: &egui::Context, painter: &egui::Painter, main: Rect, it: &mut ImageTab, pyr: &Pyramid, nat: (f32, f32), center: Pos2, scale: f32, nearest: bool) {
    let ppp = ctx.pixels_per_point();
    let level = pyr.level_for_scale(scale * ppp);
    let l = &pyr.levels[level];
    let (cols, rows) = pyr.grid(level);
    let (sx, sy) = (nat.0 / l.w as f32, nat.1 / l.h as f32);
    let tile = imageview::pyramid::TILE;
    let pad = 1u32;
    let mut made = 0;
    let mut missing = false;
    for ty in 0..rows {
        for tx in 0..cols {
            let (x0, y0) = ((tx * tile) as f32, (ty * tile) as f32);
            let (w, h) = (((l.w - tx * tile).min(tile)) as f32, ((l.h - ty * tile).min(tile)) as f32);
            let src = Rect::from_min_size(Pos2::new(x0 * sx, y0 * sy), Vec2::new(w * sx, h * sy));
            let corners = quad_corners(src, nat, center, scale, it.rot);
            let screen = Rect::from_min_max(corners[0], corners[2]);
            if !screen.intersects(main) {
                continue;
            }
            let key: TileKey = (level, tx, ty, nearest);
            if !it.touch_tile(key) {
                if made >= TILES_PER_FRAME {
                    missing = true;
                    continue;
                }
                let (tw, th, bytes) = pyr.tile(level, tx, ty, pad);
                let tex = load_color(ctx, format!("img_tile_{level}_{tx}_{ty}"), tw, th, &bytes, nearest);
                it.tick += 1;
                it.tiles.insert(key, (tex, it.tick));
                made += 1;
            }
            let Some((tex, _)) = it.tiles.get(&key) else { continue };
            let (tw, th) = (w + 2.0 * pad as f32, h + 2.0 * pad as f32);
            let uv = Rect::from_min_max(Pos2::new(pad as f32 / tw, pad as f32 / th), Pos2::new((tw - pad as f32) / tw, (th - pad as f32) / th));
            push_quad(painter, tex.id(), corners, uv_for(it.rot, uv));
        }
    }
    if missing {
        ctx.request_repaint();
    }
    it.evict();
}

fn draw_anim(ctx: &egui::Context, painter: &egui::Painter, it: &mut ImageTab, whole: [Pos2; 4]) {
    let (w, h, n) = match it.loaded.as_ref().map(|l| &l.content) {
        Some(Content::Anim { w, h, frames, .. }) => (*w, *h, frames.len()),
        _ => return,
    };
    // Weiterschalten
    if it.playing && n > 1 {
        let delay = match it.loaded.as_ref().map(|l| &l.content) {
            Some(Content::Anim { frames, .. }) => frames[it.frame.min(n - 1)].delay_ms,
            _ => 100,
        };
        let wait = Duration::from_millis((delay as f32 / it.speed.max(0.01)) as u64);
        let now = Instant::now();
        if now.duration_since(it.frame_at) >= wait {
            it.frame = (it.frame + 1) % n;
            it.frame_at = now;
        }
        ctx.request_repaint_after(wait.saturating_sub(now.duration_since(it.frame_at)).max(Duration::from_millis(5)));
    }
    let f = it.frame.min(n - 1);
    if it.frame_tex.as_ref().map(|(i, _)| *i) != Some(f) {
        let rgba = match it.loaded.as_ref().map(|l| &l.content) {
            Some(Content::Anim { frames, .. }) => frames[f].rgba.clone(),
            _ => return,
        };
        let max_side = ctx.input(|i| i.max_texture_side) as u32;
        let tex = if w.max(h) <= max_side {
            load_color(ctx, format!("img_frame_{f}"), w, h, &rgba, false)
        } else {
            // Zu groß für die Grafikkarte: verkleinert zeigen.
            let k = max_side as f32 / w.max(h) as f32;
            let (nw, nh) = (((w as f32 * k) as u32).max(1), ((h as f32 * k) as u32).max(1));
            match image::RgbaImage::from_raw(w, h, (*rgba).clone()) {
                Some(img) => {
                    let small = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
                    load_color(ctx, format!("img_frame_{f}"), nw, nh, small.as_raw(), false)
                }
                None => return,
            }
        };
        it.frame_tex = Some((f, tex));
    }
    if let Some((_, tex)) = &it.frame_tex {
        push_quad(painter, tex.id(), whole, uv_for(it.rot, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))));
    }
}

fn hdr_tick(ctx: &egui::Context, it: &mut ImageTab) {
    if let Some((ev, rx)) = &it.hdr_job {
        if let Ok(p) = rx.try_recv() {
            it.hdr_shown_ev = *ev;
            it.hdr_pyr = Some(p);
            it.tiles.clear();
            it.hdr_job = None;
        } else {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }
    let want = it.ev;
    let settled = it.ev_changed.is_none_or(|t| t.elapsed() > Duration::from_millis(150));
    if it.hdr_job.is_none() && (it.hdr_pyr.is_none() || ((want - it.hdr_shown_ev).abs() > 1e-3 && settled)) {
        let Some(Content::Hdr(img)) = it.loaded.as_ref().map(|l| &l.content) else { return };
        let img = Arc::clone(img);
        let (tx, rx) = channel();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let p = imageview::decode::render_hdr(&img, want);
            let _ = tx.send(p);
            c.request_repaint();
        });
        it.hdr_job = Some((want, rx));
    } else if !settled {
        ctx.request_repaint_after(Duration::from_millis(60));
    }
}

fn draw_svg(ctx: &egui::Context, painter: &egui::Painter, it: &mut ImageTab, whole: [Pos2; 4], scale: f32, cx: &ImageCx) {
    let Some(Content::Svg(doc)) = it.loaded.as_ref().map(|l| &l.content) else { return };
    let doc = Arc::clone(doc);
    let want = scale * ctx.pixels_per_point();
    if let Some(job) = &it.svg_job {
        match job.rx.try_recv() {
            Ok(Ok((w, h, rgba, used))) => {
                let tex = load_color(ctx, "img_svg".to_string(), w, h, &rgba, false);
                it.svg_tex = Some((tex, used));
                it.svg_job = None;
            }
            Ok(Err(_)) => it.svg_job = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(50)),
            Err(_) => it.svg_job = None,
        }
    }
    // Neu zeichnen, wenn der Maßstab deutlich vom gezeichneten abweicht (größer: schärfer, kleiner: weniger Speicher).
    let stale = match &it.svg_tex {
        None => true,
        Some((_, used)) => want > *used * 1.05 || want < *used * 0.5,
    };
    if stale && it.svg_job.is_none() {
        let (tx, rx) = channel();
        let (c, mem) = (ctx.clone(), cx.memory);
        let max_side = (ctx.input(|i| i.max_texture_side) as u32).min(8192);
        // Etwas größer als nötig, damit kleine Zoomschritte keine Neuzeichnung auslösen.
        let target = (want * 1.25).max(0.05);
        std::thread::spawn(move || {
            let _ = tx.send(doc.render(target, max_side, mem));
            c.request_repaint();
        });
        it.svg_job = Some(SvgJob { rx });
    }
    if let Some((tex, _)) = &it.svg_tex {
        push_quad(painter, tex.id(), whole, uv_for(it.rot, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uv_follows_rotation() {
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        let u0 = uv_for(0, uv);
        assert_eq!((u0[0], u0[2]), (Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)));
        // Eine Vierteldrehung nach rechts: links oben der Bildschirmfläche zeigt die linke untere Ecke der Textur.
        let u1 = uv_for(1, uv);
        assert_eq!(u1[0], Pos2::new(0.0, 1.0));
        assert_eq!(u1[1], Pos2::new(0.0, 0.0));
        let u2 = uv_for(2, uv);
        assert_eq!(u2[0], Pos2::new(1.0, 1.0));
        let u3 = uv_for(3, uv);
        assert_eq!(u3[0], Pos2::new(1.0, 0.0));
    }

    #[test]
    fn rotated_quad_swaps_extent() {
        let nat = (200.0, 100.0);
        let all = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0));
        let q0 = quad_corners(all, nat, Pos2::new(500.0, 400.0), 2.0, 0);
        assert_eq!((q0[2].x - q0[0].x, q0[2].y - q0[0].y), (400.0, 200.0));
        let q1 = quad_corners(all, nat, Pos2::new(500.0, 400.0), 2.0, 1);
        assert_eq!((q1[2].x - q1[0].x, q1[2].y - q1[0].y), (200.0, 400.0));
        assert_eq!(Rect::from_min_max(q1[0], q1[2]).center(), Pos2::new(500.0, 400.0));
    }

    #[test]
    fn rotation_is_clockwise_on_screen() {
        assert_eq!(rot_vec(Vec2::new(1.0, 0.0), 1), Vec2::new(0.0, 1.0));
        assert_eq!(rot_vec(Vec2::new(1.0, 0.0), 2), Vec2::new(-1.0, 0.0));
        assert_eq!(rot_vec(Vec2::new(1.0, 0.0), 3), Vec2::new(0.0, -1.0));
    }

    #[test]
    fn zoom_and_rotation_state() {
        let mut it = ImageTab::new(PathBuf::from("a.png"));
        assert_eq!(it.natural(), None);
        it.set_scale(1000.0);
        assert_eq!(it.zoom, Zoom::Scale(MAX_ZOOM));
        it.rotate(true);
        it.rotate(true);
        it.rotate(false);
        assert_eq!(it.rot, 1);
    }
}
