//! PDF-Reiter zeichnen (#523): Werkzeugleiste, Hinweisleisten, Seitenleiste (Miniaturen, Inhaltsverzeichnis, Felder,
//! Anmerkungen), fortlaufende Seiten mit Formularfeldern, Suche, Textauswahl und den Werkzeugen für Anmerkungen.
//! Kleine Fenster (Ausfüllen, Link öffnen, neues Feld, Unterschrift) liegen in `pdf_dialogs.rs`.

use super::pdf_tab::{Drag, Find, Layout, MARGIN, PdfTab, Popup, Side, THUMB_W, Tool, layout, page_at, zoom_step};
use crate::pdf::annots::{self, AnnotKind, NewAnnot};
use crate::pdf::forms::{self, FieldKind, FillValue};
use crate::pdf::model::{PageInfo, PdfRect, Target};
use crate::pdf::viewstate::Zoom;
use crate::pdf::{geom, textsel};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Align2, Color32, FontId, Id, Key, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::path::Path;

const BAR_H: f32 = 30.0;
const BANNER_H: f32 = 24.0;
const SIDE_W: f32 = THUMB_W + 34.0;

pub(super) struct PdfCx<'a> {
    pub lang: Lang,
    pub author: &'a str,
    pub focused: bool,
    pub dir: &'a Path,
    pub id: Id,
}

#[derive(Default)]
pub(super) struct PdfOut {
    /// In die Gruppe geklickt (Fokus).
    pub clicked: bool,
}

/// Farben der Werkzeugleiste.
pub(super) const COLORS: [[f32; 3]; 6] = [[1.0, 0.85, 0.0], [0.2, 0.8, 0.3], [0.25, 0.55, 1.0], [0.95, 0.25, 0.25], [0.6, 0.3, 0.9], [0.0, 0.0, 0.0]];

fn c32(c: [f32; 3]) -> Color32 {
    Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8)
}

/// Seite ohne Strukturdaten (nur ansehen): Größe aus der Ansicht.
fn page_info(tab: &PdfTab, p: usize) -> PageInfo {
    tab.pages.get(p).cloned().unwrap_or_else(|| {
        let (w, h) = tab.sizes.get(p).copied().unwrap_or((595.0, 842.0));
        PageInfo { id: (0, 0), media: [0.0, 0.0, w, h], crop: [0.0, 0.0, w, h], rotate: 0 }
    })
}

/// Seitenrechteck (PDF-Koordinaten) → Bildschirm.
fn to_screen(info: &PageInfo, page_rect: Rect, scale: f32, r: PdfRect) -> Rect {
    let v = geom::rect_to_view(info, r);
    Rect::from_min_max(page_rect.min + Vec2::new(v[0], v[1]) * scale, page_rect.min + Vec2::new(v[2], v[3]) * scale)
}

/// Bildschirm → PDF-Koordinaten.
fn to_pdf(info: &PageInfo, page_rect: Rect, scale: f32, pos: Pos2) -> (f32, f32) {
    let v = (pos - page_rect.min) / scale;
    geom::to_page(info, v.x, v.y)
}

fn rect_pdf(a: (f32, f32), b: (f32, f32)) -> PdfRect {
    [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)]
}

/// Rechteck um einen Punkt (Klick ohne Ziehen).
fn around(p: (f32, f32), w: f32, h: f32) -> PdfRect {
    [p.0 - w / 2.0, p.1 - h / 2.0, p.0 + w / 2.0, p.1 + h / 2.0]
}

pub(super) fn show(ui: &mut Ui, rect: Rect, tab: &mut PdfTab, cx: &PdfCx) -> PdfOut {
    let mut out = PdfOut::default();
    let ctx = ui.ctx().clone();
    if tab.poll(&ctx) {
        ctx.request_repaint();
    }
    if !matches!(tab.engine, super::pdf_tab::EngineState::Ready(_) | super::pdf_tab::EngineState::Failed(_)) {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
    let lang = cx.lang;
    let mut body = rect;
    // Werkzeugleiste
    let bar = Rect::from_min_size(body.min, Vec2::new(body.width(), BAR_H));
    toolbar(ui, bar, tab, cx);
    body.min.y = bar.bottom();
    // Hinweisleisten
    let mut banners: Vec<(String, Color32)> = Vec::new();
    if tab.signed > 0 {
        banners.push((
            lang.t(
                "Signiertes PDF: Bearbeiten ist möglich, gespeichert wird aber nur als neue Datei – die Signatur des Originals bleibt gültig.",
                "Signed PDF: you can edit, but changes are saved only as a new file – the original's signature stays valid.",
            )
            .to_string(),
            Color32::from_rgb(200, 140, 0),
        ));
    }
    match &tab.blocked {
        Some(super::pdf_tab::Blocked::Encrypted) => banners.push((lang.t("Verschlüsselt: nur ansehen (Bearbeiten verschlüsselter PDFs folgt mit den PDF-Werkzeugen).", "Encrypted: view only (editing encrypted PDFs comes with the PDF tools).").to_string(), style::dim(ui))),
        Some(super::pdf_tab::Blocked::Parse(e)) => banners.push((format!("{}: {e}", lang.t("Struktur nicht lesbar – nur ansehen", "Structure not readable – view only")), style::dim(ui))),
        None => {}
    }
    if let super::pdf_tab::EngineState::Failed(e) = &tab.engine {
        banners.push((format!("{} ({e})", lang.t("Seiten können nicht angezeigt werden: PDFium fehlt oder passt nicht zum Pin", "Pages cannot be shown: PDFium is missing or does not match the pin")), Color32::from_rgb(200, 80, 80)));
    }
    if tab.history.dropped {
        banners.push((lang.t("Ältere Schritte zum Rückgängigmachen wurden verworfen (200 MB je Reiter).", "Older undo steps were dropped (200 MB per tab).").to_string(), style::dim(ui)));
    }
    for (text, col) in banners {
        let r = Rect::from_min_size(body.min, Vec2::new(body.width(), BANNER_H));
        ui.painter().rect_filled(r, 0.0, col.gamma_multiply(0.18));
        ui.painter().text(r.left_center() + Vec2::new(8.0, 0.0), Align2::LEFT_CENTER, text, FontId::proportional(12.0), ui.visuals().text_color());
        body.min.y = r.bottom();
    }
    if tab.find.is_some() {
        let r = Rect::from_min_size(body.min, Vec2::new(body.width(), BAR_H));
        find_bar(ui, r, tab, cx);
        body.min.y = r.bottom();
    }
    if let Some(h) = tab.hint.clone() {
        let r = Rect::from_min_size(Pos2::new(body.left(), body.bottom() - 22.0), Vec2::new(body.width(), 22.0));
        let resp = ui.interact(r, cx.id.with("hint"), Sense::click());
        ui.painter().rect_filled(r, 0.0, ui.visuals().extreme_bg_color);
        ui.painter().text(r.left_center() + Vec2::new(8.0, 0.0), Align2::LEFT_CENTER, h, FontId::proportional(12.0), ui.visuals().text_color());
        if resp.clicked() {
            tab.hint = None;
        }
        body.max.y = r.top();
    }
    if tab.need_password {
        password_box(ui, body, tab, cx);
        return out;
    }
    // Seitenleiste
    if let Some(side) = tab.side {
        let sr = Rect::from_min_size(body.min, Vec2::new(SIDE_W.min(body.width() * 0.5), body.height()));
        sidebar(ui, sr, side, tab, cx);
        body.min.x = sr.right() + 1.0;
        ui.painter().vline(sr.right(), sr.y_range(), Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color));
    }
    if pages(ui, body, tab, cx) {
        out.clicked = true;
    }
    if cx.focused {
        keys(ui, tab, cx);
    }
    super::pdf_dialogs::popups(ui, tab, cx);
    out
}

fn password_box(ui: &mut Ui, body: Rect, tab: &mut PdfTab, cx: &PdfCx) {
    let lang = cx.lang;
    let r = Rect::from_center_size(body.center(), Vec2::new(360.0, 130.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
        ui.vertical(|ui| {
            ui.label(egui::RichText::new(lang.t("Dieses PDF ist durch ein Passwort geschützt.", "This PDF is protected by a password.")).strong());
            ui.label(egui::RichText::new(lang.t("Das Passwort bleibt nur im Speicher und wird nie an Agenten gegeben.", "The password stays in memory only and is never given to agents.")).small().color(style::dim(ui)));
            let te = ui.add(egui::TextEdit::singleline(&mut tab.pw_input).password(true).desired_width(300.0).id(cx.id.with("pw")));
            if cx.focused && !te.has_focus() && tab.pw_input.is_empty() {
                te.request_focus();
            }
            if tab.pw_wrong {
                ui.colored_label(Color32::from_rgb(220, 80, 80), lang.t("Falsches Passwort.", "Wrong password."));
            }
            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.button(lang.t("Öffnen", "Open")).clicked() || enter {
                tab.submit_password();
            }
        });
    });
}

fn toolbar(ui: &mut Ui, bar: Rect, tab: &mut PdfTab, cx: &PdfCx) {
    let lang = cx.lang;
    ui.painter().rect_filled(bar, 0.0, ui.visuals().faint_bg_color);
    let n = tab.page_count();
    ui.scope_builder(egui::UiBuilder::new().max_rect(bar.shrink2(Vec2::new(6.0, 2.0))).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let side_label = lang.t("Seitenleiste", "Sidebar");
        if ui.selectable_label(tab.side.is_some(), "☰").on_hover_text(side_label).clicked() {
            tab.side = if tab.side.is_some() { None } else { Some(Side::Thumbs) };
            tab.view_dirty = true;
        }
        // Seite
        ui.label(format!("{} / {n}", tab.current + 1));
        let goto_id = cx.id.with("goto");
        let mut s: String = ui.data_mut(|d| d.get_temp::<String>(goto_id)).unwrap_or_default();
        let r = ui.add(egui::TextEdit::singleline(&mut s).desired_width(36.0).hint_text("#").id(goto_id.with("te")));
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            if let Ok(p) = s.trim().parse::<usize>()
                && p >= 1
                && p <= n
            {
                tab.jump(p - 1, None);
            }
            s.clear();
        }
        ui.data_mut(|d| d.insert_temp(goto_id, s));
        ui.separator();
        // Zoom
        let cur = current_factor(tab);
        if ui.small_button("−").on_hover_text(crate::keys::shown(lang.t("Verkleinern (Strg+−)", "Zoom out (Ctrl+−)"))).clicked() {
            tab.zoom = Zoom::Factor(zoom_step(cur, false));
            tab.view_dirty = true;
        }
        ui.label(format!("{:.0} %", cur * 100.0));
        if ui.small_button("+").on_hover_text(crate::keys::shown(lang.t("Vergrößern (Strg++)", "Zoom in (Ctrl++)"))).clicked() {
            tab.zoom = Zoom::Factor(zoom_step(cur, true));
            tab.view_dirty = true;
        }
        if ui.selectable_label(tab.zoom == Zoom::FitWidth, "↔").on_hover_text(lang.t("Seitenbreite", "Fit width")).clicked() {
            tab.zoom = Zoom::FitWidth;
            tab.view_dirty = true;
        }
        if ui.selectable_label(tab.zoom == Zoom::FitPage, "▣").on_hover_text(lang.t("Ganze Seite", "Fit page")).clicked() {
            tab.zoom = Zoom::FitPage;
            tab.view_dirty = true;
        }
        ui.separator();
        // Werkzeug
        let editable = tab.editable();
        ui.add_enabled_ui(editable, |ui| {
            egui::ComboBox::from_id_salt(cx.id.with("tool")).selected_text(tab.tool.label(lang)).width(120.0).show_ui(ui, |ui| {
                for t in Tool::ALL {
                    ui.selectable_value(&mut tab.tool, t, t.label(lang));
                }
            });
            for c in super::pdf_view::COLORS {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                ui.painter().rect_filled(r.shrink(2.0), 3.0, c32(c));
                if tab.color == c {
                    ui.painter().rect_stroke(r, 3.0, Stroke::new(1.5_f32, ui.visuals().text_color()), StrokeKind::Inside);
                }
                if resp.on_hover_text(lang.t("Farbe", "Color")).clicked() {
                    tab.color = c;
                }
            }
        });
        if !editable && tab.tool != Tool::Select {
            tab.tool = Tool::Select;
        }
        ui.separator();
        let undo_tip = tab.history.undo_label().map(|l| format!("{} ({l})", lang.t("Rückgängig", "Undo"))).unwrap_or_else(|| lang.t("Rückgängig", "Undo").to_string());
        if ui.add_enabled(tab.history.can_undo(), egui::Button::new("↶").small()).on_hover_text(undo_tip).clicked() {
            tab.undo(lang);
        }
        let redo_tip = tab.history.redo_label().map(|l| format!("{} ({l})", lang.t("Wiederholen", "Redo"))).unwrap_or_else(|| lang.t("Wiederholen", "Redo").to_string());
        if ui.add_enabled(tab.history.can_redo(), egui::Button::new("↷").small()).on_hover_text(redo_tip).clicked() {
            tab.redo(lang);
        }
        if ui.selectable_label(tab.find.is_some(), "🔍").on_hover_text(crate::keys::shown(lang.t("Suchen (Strg+F)", "Find (Ctrl+F)"))).clicked() {
            toggle_find(tab);
        }
        ui.checkbox(&mut tab.show_fields, lang.t("Felder", "Fields")).on_hover_text(lang.t("Formularfelder hervorheben", "Highlight form fields"));
    });
}

fn toggle_find(tab: &mut PdfTab) {
    if tab.find.is_some() {
        tab.find = None;
    } else {
        let q = tab.selected_text().filter(|s| s.len() < 200 && !s.contains('\n')).unwrap_or_default();
        tab.find = Some(Find { query: q, case: false, hits: Vec::new(), cur: 0, stale: true, focus: true });
    }
}

/// Wirksamer Zoomfaktor (100 % = 1).
fn current_factor(tab: &PdfTab) -> f32 {
    match tab.zoom {
        Zoom::Factor(f) => f,
        z => layout(&tab.sizes, z, tab.avail, tab.current).scale * 0.75,
    }
}

fn find_bar(ui: &mut Ui, r: Rect, tab: &mut PdfTab, cx: &PdfCx) {
    let lang = cx.lang;
    tab.run_find();
    let mut jump: Option<(usize, usize)> = None;
    let mut close = false;
    ui.painter().rect_filled(r, 0.0, ui.visuals().faint_bg_color);
    ui.scope_builder(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(6.0, 2.0))).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        let Some(f) = tab.find.as_mut() else { return };
        let te = ui.add(egui::TextEdit::singleline(&mut f.query).desired_width(220.0).hint_text(lang.t("Suchen …", "Find …")).id(cx.id.with("find")));
        if std::mem::take(&mut f.focus) {
            te.request_focus();
        }
        if te.changed() {
            f.stale = true;
            f.cur = 0;
        }
        if ui.checkbox(&mut f.case, "Aa").on_hover_text(lang.t("Groß-/Kleinschreibung", "Match case")).changed() {
            f.stale = true;
        }
        let n = f.hits.len();
        ui.label(if n == 0 { lang.t("keine Treffer", "no matches").to_string() } else { format!("{} / {n}", f.cur + 1) });
        let enter = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let back = enter && ui.input(|i| i.modifiers.shift);
        if (ui.small_button("▲").clicked() || back) && n > 0 {
            f.cur = (f.cur + n - 1) % n;
            jump = Some((f.hits[f.cur].0, f.hits[f.cur].1.start));
        } else if (ui.small_button("▼").clicked() || enter) && n > 0 {
            if enter {
                f.cur = (f.cur + 1) % n;
            }
            jump = Some((f.hits[f.cur].0, f.hits[f.cur].1.start));
        }
        if enter {
            te.request_focus();
        }
        if f.stale {
            ui.spinner();
        }
        if ui.small_button("✕").clicked() {
            close = true;
        }
    });
    if close {
        tab.find = None;
    }
    if let Some((p, ch)) = jump {
        let top = tab.chars.get(&p).and_then(|c| c.get(ch)).map(|c| c.rect[3] + 40.0);
        tab.jump(p, top);
    }
}

fn sidebar(ui: &mut Ui, r: Rect, side: Side, tab: &mut PdfTab, cx: &PdfCx) {
    let lang = cx.lang;
    ui.scope_builder(egui::UiBuilder::new().max_rect(r.shrink(4.0)).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
        ui.horizontal(|ui| {
            for (s, label, tip) in [
                (Side::Thumbs, "▦", lang.t("Seiten", "Pages")),
                (Side::Outline, "≡", lang.t("Inhaltsverzeichnis", "Outline")),
                (Side::Fields, "▭", lang.t("Formularfelder", "Form fields")),
                (Side::Annots, "✎", lang.t("Anmerkungen", "Annotations")),
            ] {
                if ui.selectable_label(side == s, label).on_hover_text(tip).clicked() {
                    tab.side = Some(s);
                    tab.view_dirty = true;
                }
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().id_salt(cx.id.with(("side", side as u8))).auto_shrink([false, false]).show(ui, |ui| match side {
            Side::Thumbs => thumbs(ui, tab, cx),
            Side::Outline => {
                if tab.outline.is_empty() {
                    ui.label(egui::RichText::new(lang.t("Kein Inhaltsverzeichnis", "No outline")).color(style::dim(ui)));
                }
                let mut go: Option<Target> = None;
                for o in &tab.outline {
                    ui.horizontal(|ui| {
                        ui.add_space(o.depth.min(8) as f32 * 10.0);
                        let resp = ui.add(egui::Label::new(egui::RichText::new(&o.title).size(12.0)).truncate().sense(Sense::click()));
                        if resp.clicked()
                            && let Some(t) = &o.target
                        {
                            go = Some(t.clone());
                        }
                    });
                }
                if let Some(t) = go {
                    follow(tab, t);
                }
            }
            Side::Fields => {
                if tab.fields.is_empty() {
                    ui.label(egui::RichText::new(lang.t("Keine Formularfelder", "No form fields")).color(style::dim(ui)));
                }
                let mut go = None;
                for f in &tab.fields {
                    let v = f.value.join(", ");
                    let text = format!("{} · {}{}", f.name, if f.date { "date" } else { f.kind.id() }, if v.is_empty() { String::new() } else { format!(" = {v}") });
                    if ui.add(egui::Label::new(egui::RichText::new(text).size(12.0)).truncate().sense(Sense::click())).clicked() {
                        go = f.widgets.first().and_then(|w| w.page.map(|p| (p, w.rect[3] + 40.0)));
                    }
                }
                if let Some((p, top)) = go {
                    tab.jump(p, Some(top));
                }
            }
            Side::Annots => {
                if tab.annots.is_empty() {
                    ui.label(egui::RichText::new(lang.t("Keine Anmerkungen", "No annotations")).color(style::dim(ui)));
                }
                let mut go = None;
                let mut del = None;
                for a in &tab.annots {
                    ui.horizontal(|ui| {
                        let text = format!("{} · {}{}", a.page + 1, a.subtype, if a.contents.is_empty() { String::new() } else { format!(": {}", a.contents.chars().take(40).collect::<String>()) });
                        let sel = a.id.is_some() && tab.sel_annot == a.id;
                        if ui.add(egui::Label::new(egui::RichText::new(text).size(12.0).strong_if(sel)).truncate().sense(Sense::click())).clicked() {
                            go = Some((a.page, a.rect[3] + 40.0, a.id));
                        }
                        if tab.editable() && a.id.is_some() && ui.small_button("🗑").on_hover_text(lang.t("Löschen", "Delete")).clicked() {
                            del = a.id;
                        }
                    });
                }
                if let Some((p, top, id)) = go {
                    tab.sel_annot = id;
                    tab.jump(p, Some(top));
                }
                if let Some(id) = del {
                    delete_annot(tab, id, lang);
                }
            }
        });
    });
}

trait StrongIf {
    fn strong_if(self, on: bool) -> Self;
}

impl StrongIf for egui::RichText {
    fn strong_if(self, on: bool) -> Self {
        if on { self.strong() } else { self }
    }
}

fn delete_annot(tab: &mut PdfTab, id: lopdf::ObjectId, lang: Lang) {
    if let Err(e) = tab.apply(lang.t("Anmerkung löschen", "Delete annotation"), |d| annots::delete(d, id)) {
        tab.hint = Some(e.to_string());
    }
    tab.sel_annot = None;
}

fn thumbs(ui: &mut Ui, tab: &mut PdfTab, cx: &PdfCx) {
    let lang = cx.lang;
    let ppp = ui.ctx().pixels_per_point();
    let n = tab.page_count();
    let clip = ui.clip_rect();
    let mut go = None;
    let mut op: Option<PageOp> = None;
    for p in 0..n {
        let (w, h) = tab.sizes[p];
        let th = THUMB_W * h / w.max(1.0);
        let (r, resp) = ui.allocate_exact_size(Vec2::new(THUMB_W + 8.0, th + 18.0), Sense::click());
        if !clip.intersects(r) {
            continue;
        }
        let img = Rect::from_min_size(r.min + Vec2::new(4.0, 2.0), Vec2::new(THUMB_W, th));
        ui.painter().rect_filled(img, 0.0, Color32::WHITE);
        tab.want_render(p, (THUMB_W * ppp) as u32, true);
        if let Some(t) = tab.tex.get(&(p, true)).or_else(|| tab.tex.get(&(p, false))) {
            ui.painter().image(t.tex.id(), img, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        let cur = p == tab.current || tab.thumb_sel == Some(p);
        ui.painter().rect_stroke(img, 0.0, Stroke::new(if cur { 2.0 } else { 1.0_f32 }, if cur { style::accent() } else { ui.visuals().widgets.noninteractive.bg_stroke.color }), StrokeKind::Outside);
        ui.painter().text(Pos2::new(img.center().x, img.bottom() + 8.0), Align2::CENTER_CENTER, format!("{}", p + 1), FontId::proportional(11.0), style::dim(ui));
        if resp.clicked() {
            go = Some(p);
        }
        resp.context_menu(|ui| {
            tab.thumb_sel = Some(p);
            let ed = tab.editable();
            ui.add_enabled_ui(ed, |ui| {
                if ui.button(lang.t("Nach links drehen", "Rotate left")).clicked() {
                    op = Some(PageOp::Rotate(p, -90));
                    ui.close();
                }
                if ui.button(lang.t("Nach rechts drehen", "Rotate right")).clicked() {
                    op = Some(PageOp::Rotate(p, 90));
                    ui.close();
                }
                if ui.add_enabled(p > 0, egui::Button::new(lang.t("Nach oben", "Move up"))).clicked() {
                    op = Some(PageOp::Move(p, p - 1));
                    ui.close();
                }
                if ui.add_enabled(p + 1 < n, egui::Button::new(lang.t("Nach unten", "Move down"))).clicked() {
                    op = Some(PageOp::Move(p, p + 2));
                    ui.close();
                }
                if ui.button(lang.t("PDF dahinter einfügen …", "Insert PDF after …")).clicked() {
                    op = Some(PageOp::Insert(p + 1));
                    ui.close();
                }
                if ui.add_enabled(n > 1, egui::Button::new(lang.t("Seite löschen", "Delete page"))).clicked() {
                    op = Some(PageOp::Delete(p));
                    ui.close();
                }
            });
            if ui.add_enabled(tab.doc.is_some(), egui::Button::new(lang.t("Als PDF speichern …", "Save as PDF …"))).clicked() {
                op = Some(PageOp::Extract(p));
                ui.close();
            }
        });
    }
    if let Some(p) = go {
        tab.thumb_sel = Some(p);
        tab.jump(p, None);
    }
    if let Some(op) = op {
        page_op(tab, op, lang);
    }
}

enum PageOp {
    Rotate(usize, i32),
    /// Seite an die Stelle vor `to` (alte Zählung).
    Move(usize, usize),
    Delete(usize),
    Insert(usize),
    Extract(usize),
}

fn page_op(tab: &mut PdfTab, op: PageOp, lang: Lang) {
    let r = match op {
        PageOp::Rotate(p, d) => tab.apply(lang.t("Seite drehen", "Rotate page"), |doc| crate::pdf::pages::rotate(doc, &[p], d)),
        PageOp::Move(p, to) => tab.apply(lang.t("Seite verschieben", "Move page"), |doc| crate::pdf::pages::move_pages(doc, &[p], to)),
        PageOp::Delete(p) => tab.apply(lang.t("Seite löschen", "Delete page"), |doc| crate::pdf::pages::delete(doc, &[p])),
        PageOp::Insert(at) => {
            let start = tab.path.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
            let Some(f) = crate::platform::notify::pick_file(&start) else { return };
            match std::fs::metadata(&f) {
                Ok(m) if m.len() > crate::pdf::MAX_FILE_BYTES => Err(crate::pdf::PdfError::TooLarge),
                Ok(_) => match std::fs::read(&f) {
                    Ok(bytes) => tab.apply(lang.t("Seiten einfügen", "Insert pages"), |doc| crate::pdf::pages::insert_from(doc, &bytes, None, at).map(|_| ())),
                    Err(e) => Err(crate::pdf::PdfError::Io(e.to_string())),
                },
                Err(e) => Err(crate::pdf::PdfError::Io(e.to_string())),
            }
        }
        PageOp::Extract(p) => {
            let Some(doc) = &tab.doc else { return };
            let stem = tab.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "page".into());
            let Some(dest) = crate::platform::notify::save_any(tab.path.parent(), &format!("{stem}-{}.pdf", p + 1)) else { return };
            if tab.is_own_path(&dest) {
                tab.hint = Some(lang.t("Nicht über die geöffnete Datei speichern.", "Do not save over the open file.").to_string());
                return;
            }
            crate::pdf::pages::extract(doc, &[p]).and_then(|b| crate::pdf::save::write_file(&dest, &b)).map(|_| {
                tab.hint = Some(format!("{}: {}", lang.t("Gespeichert", "Saved"), dest.display()));
            })
        }
    };
    if let Err(e) = r {
        tab.hint = Some(e.to_string());
    }
}

/// Link/Lesezeichen folgen: im Dokument direkt, sonst erst nach Bestätigung.
pub(super) fn follow(tab: &mut PdfTab, t: Target) {
    match t {
        Target::Page { index, top } => tab.jump(index, top),
        Target::Named(n) => {
            let last = tab.page_count().saturating_sub(1);
            let p = match n.as_str() {
                "NextPage" => (tab.current + 1).min(last),
                "PrevPage" => tab.current.saturating_sub(1),
                "FirstPage" => 0,
                "LastPage" => last,
                _ => return,
            };
            tab.jump(p, None);
        }
        other => tab.popup = Some(Popup::OpenLink(other)),
    }
}

/// Seiten zeichnen und bedienen. Liefert true bei einem Klick (Fokus).
fn pages(ui: &mut Ui, area: Rect, tab: &mut PdfTab, cx: &PdfCx) -> bool {
    let lang = cx.lang;
    let ppp = ui.ctx().pixels_per_point();
    tab.avail = area.size();
    let l = layout(&tab.sizes, tab.zoom, area.size(), tab.current);
    if let Some((p, f)) = tab.restore.take() {
        if p < tab.page_count() {
            tab.scroll.y = l.tops[p] - MARGIN + f * tab.sizes[p].1 * l.scale;
            tab.current = p;
        } else if tab.page_count() == 0 {
            tab.restore = Some((p, f));
        }
    }
    let resp = ui.interact(area, cx.id.with("pages"), Sense::click_and_drag());
    // Rad: blättern, Strg+Rad: Zoom
    if resp.hovered() {
        let (delta, zoom, ctrl) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers.command));
        if ctrl && zoom != 1.0 {
            let f = (current_factor(tab) * zoom).clamp(crate::pdf::viewstate::MIN_ZOOM, crate::pdf::viewstate::MAX_ZOOM);
            let anchor = tab.scroll.y / l.total.y.max(1.0);
            tab.zoom = Zoom::Factor(f);
            let l2 = layout(&tab.sizes, tab.zoom, area.size(), tab.current);
            tab.scroll.y = anchor * l2.total.y;
            tab.view_dirty = true;
        } else if delta != Vec2::ZERO {
            tab.scroll -= delta;
            tab.view_dirty = true;
        }
    }
    let l = layout(&tab.sizes, tab.zoom, area.size(), tab.current);
    tab.scroll.y = tab.scroll.y.clamp(0.0, (l.total.y - area.height()).max(0.0));
    tab.scroll.x = tab.scroll.x.clamp(0.0, (l.total.x - area.width()).max(0.0));
    let painter = ui.painter_at(area);
    painter.rect_filled(area, 0.0, ui.visuals().extreme_bg_color);
    let n = tab.page_count();
    if n == 0 {
        let msg = match &tab.engine {
            super::pdf_tab::EngineState::Failed(_) => lang.t("Keine Seiten anzeigbar.", "No pages to show."),
            _ => lang.t("Wird geladen …", "Loading …"),
        };
        painter.text(area.center(), Align2::CENTER_CENTER, msg, FontId::proportional(13.0), style::dim(ui));
        return resp.clicked();
    }
    let first = page_at(&l, tab.scroll.y);
    let bottom = tab.scroll.y + area.height();
    let mut shown: Vec<(usize, Rect)> = Vec::new();
    let x0 = area.left() - tab.scroll.x;
    for p in first..n {
        let top = l.tops[p];
        if top > bottom {
            break;
        }
        let (w, h) = (tab.sizes[p].0 * l.scale, tab.sizes[p].1 * l.scale);
        let x = if l.total.x <= area.width() { area.left() + (area.width() - w) / 2.0 } else { x0 + (l.total.x - w) / 2.0 };
        let pr = Rect::from_min_size(Pos2::new(x, area.top() + top - tab.scroll.y), Vec2::new(w, h));
        shown.push((p, pr));
    }
    let mid = tab.scroll.y + area.height() * 0.3;
    let cur = page_at(&l, mid).min(n - 1);
    if cur != tab.current {
        tab.current = cur;
    }
    for &(p, pr) in &shown {
        painter.rect_filled(pr.translate(Vec2::new(2.0, 2.0)), 0.0, Color32::from_black_alpha(60));
        painter.rect_filled(pr, 0.0, Color32::WHITE);
        tab.want_render(p, (pr.width() * ppp).round() as u32, false);
        tab.want_text(p);
        if let Some(t) = tab.tex.get(&(p, false)).or_else(|| tab.tex.get(&(p, true))) {
            painter.image(t.tex.id(), pr, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        } else {
            painter.text(pr.center(), Align2::CENTER_CENTER, format!("{} {}", lang.t("Seite", "Page"), p + 1), FontId::proportional(13.0), Color32::GRAY);
        }
    }
    let visible = shown.first().map(|s| s.0).unwrap_or(0)..shown.last().map(|s| s.0 + 1).unwrap_or(0);
    tab.trim_textures(visible);
    overlays(&painter, tab, &shown, &l);
    interact(ui, &resp, tab, &shown, &l, cx);
    store_view(ui, tab, &l, cx);
    resp.clicked() || resp.drag_started()
}

/// Formularfelder, Treffer, Auswahl, gewählte Anmerkung, Ziehen.
fn overlays(painter: &egui::Painter, tab: &PdfTab, shown: &[(usize, Rect)], l: &Layout) {
    let field_fill = Color32::from_rgba_unmultiplied(60, 120, 255, 28);
    let field_line = Color32::from_rgba_unmultiplied(60, 120, 255, 120);
    for &(p, pr) in shown {
        let info = page_info(tab, p);
        if tab.show_fields {
            for f in &tab.fields {
                for w in f.widgets.iter().filter(|w| w.page == Some(p)) {
                    let r = to_screen(&info, pr, l.scale, w.rect);
                    let (fill, line) = if f.signed || f.read_only() { (Color32::from_black_alpha(10), Color32::from_black_alpha(60)) } else { (field_fill, field_line) };
                    painter.rect_filled(r, 1.0, fill);
                    painter.rect_stroke(r, 1.0, Stroke::new(1.0_f32, line), StrokeKind::Inside);
                    if f.required() && f.value.is_empty() {
                        painter.rect_stroke(r, 1.0, Stroke::new(1.5_f32, Color32::from_rgb(220, 60, 60)), StrokeKind::Outside);
                    }
                }
            }
        }
        if let Some(f) = &tab.find
            && let Some(chars) = tab.chars.get(&p)
        {
            for (i, (hp, range)) in f.hits.iter().enumerate() {
                if *hp != p {
                    continue;
                }
                let col = if i == f.cur { Color32::from_rgba_unmultiplied(255, 140, 0, 110) } else { Color32::from_rgba_unmultiplied(255, 220, 0, 90) };
                for lr in textsel::line_rects(chars, range.clone()) {
                    painter.rect_filled(to_screen(&info, pr, l.scale, lr), 0.0, col);
                }
            }
        }
        if let Some((sp, a, b)) = tab.sel
            && sp == p
            && let Some(chars) = tab.chars.get(&p)
        {
            let r = a.min(b)..a.max(b).min(chars.len());
            for lr in textsel::line_rects(chars, r) {
                painter.rect_filled(to_screen(&info, pr, l.scale, lr), 0.0, Color32::from_rgba_unmultiplied(60, 120, 255, 80));
            }
        }
        if let Some(id) = tab.sel_annot
            && let Some(a) = tab.annots.iter().find(|a| a.id == Some(id) && a.page == p)
        {
            painter.rect_stroke(to_screen(&info, pr, l.scale, a.rect).expand(2.0), 2.0, Stroke::new(1.5_f32, style::accent()), StrokeKind::Outside);
        }
        if let Some(d) = &tab.drag
            && d.page == p
            && !tab.tool.marks_text()
        {
            let s = |v: (f32, f32)| pr.min + Vec2::new(v.0, v.1) * l.scale;
            let col = c32(tab.color);
            match tab.tool {
                Tool::Ink => {
                    let pts: Vec<Pos2> = d.ink.iter().map(|v| s(*v)).collect();
                    painter.add(egui::Shape::line(pts, Stroke::new(2.0_f32, col)));
                }
                Tool::Line | Tool::Arrow => {
                    painter.line_segment([s(d.from), s(d.to)], Stroke::new(2.0_f32, col));
                }
                Tool::Circle => {
                    let r = Rect::from_two_pos(s(d.from), s(d.to));
                    painter.add(egui::Shape::ellipse_stroke(r.center(), r.size() / 2.0, Stroke::new(2.0_f32, col)));
                }
                _ => {
                    painter.rect_stroke(Rect::from_two_pos(s(d.from), s(d.to)), 0.0, Stroke::new(1.5_f32, col), StrokeKind::Inside);
                }
            }
        }
    }
}

/// Was liegt unter dem Zeiger?
enum Hit {
    Field(String, usize),
    Link(Target),
    Annot(lopdf::ObjectId),
    None,
}

fn hit_test(tab: &PdfTab, p: usize, pt: (f32, f32)) -> Hit {
    let inside = |r: PdfRect| pt.0 >= r[0] && pt.0 <= r[2] && pt.1 >= r[1] && pt.1 <= r[3];
    for f in &tab.fields {
        for (i, w) in f.widgets.iter().enumerate() {
            if w.page == Some(p) && inside(w.rect) {
                return Hit::Field(f.name.clone(), i);
            }
        }
    }
    for k in &tab.links {
        if k.page == p && inside(k.rect) {
            return Hit::Link(k.target.clone());
        }
    }
    for a in tab.annots.iter().rev() {
        if a.page == p && a.subtype != "Link" && inside(a.rect) {
            if let Some(id) = a.id {
                return Hit::Annot(id);
            }
        }
    }
    Hit::None
}

fn interact(ui: &mut Ui, resp: &egui::Response, tab: &mut PdfTab, shown: &[(usize, Rect)], l: &Layout, cx: &PdfCx) {
    let lang = cx.lang;
    let Some(pos) = resp.interact_pointer_pos().or_else(|| resp.hover_pos()) else { return };
    let page_under = shown.iter().find(|(_, r)| r.contains(pos)).copied();
    // Zeiger
    if let Some((p, pr)) = page_under {
        let info = page_info(tab, p);
        let pt = to_pdf(&info, pr, l.scale, pos);
        if tab.tool == Tool::Select {
            match hit_test(tab, p, pt) {
                Hit::Field(..) | Hit::Link(_) => ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand),
                _ => {
                    if tab.chars.get(&p).is_some_and(|c| textsel::hit(c, pt.0, pt.1, 2.0).is_some()) {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                    }
                }
            }
            if let Hit::Link(t) = hit_test(tab, p, pt) {
                let tip = match &t {
                    Target::Page { index, .. } => format!("{} {}", lang.t("Seite", "Page"), index + 1),
                    Target::Uri(u) => u.clone(),
                    Target::File(f) => f.clone(),
                    Target::Named(n) | Target::Other(n) => n.clone(),
                };
                resp.clone().on_hover_text_at_pointer(tip);
            }
        } else {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
    }
    let view_pt = |pr: Rect, pos: Pos2| -> (f32, f32) {
        let v = (pos - pr.min) / l.scale;
        (v.x.clamp(0.0, pr.width() / l.scale), v.y.clamp(0.0, pr.height() / l.scale))
    };
    if resp.drag_started()
        && let Some((p, pr)) = page_under
    {
        let v = view_pt(pr, pos);
        tab.drag = Some(Drag { page: p, from: v, to: v, ink: vec![v] });
        tab.popup = None;
        if tab.tool.marks_text() {
            let info = page_info(tab, p);
            let pt = to_pdf(&info, pr, l.scale, pos);
            let c = tab.chars.get(&p).and_then(|c| textsel::caret_at(c, pt.0, pt.1));
            tab.sel = c.map(|c| (p, c, c));
        }
    }
    if resp.dragged()
        && let Some(d) = tab.drag.as_mut()
        && let Some((_, pr)) = shown.iter().find(|(p, _)| *p == d.page).copied()
    {
        let v = view_pt(pr, pos);
        d.to = v;
        if tab.tool == Tool::Ink && d.ink.last().is_none_or(|q| (q.0 - v.0).abs() + (q.1 - v.1).abs() > 1.5) && d.ink.len() < annots::MAX_INK_POINTS {
            d.ink.push(v);
        }
        let page = d.page;
        if tab.tool.marks_text() {
            let info = page_info(tab, page);
            let pt = to_pdf(&info, pr, l.scale, pos);
            if let Some(c) = tab.chars.get(&page).and_then(|c| textsel::caret_at(c, pt.0, pt.1))
                && let Some(s) = tab.sel.as_mut()
                && s.0 == page
            {
                s.2 = c;
            }
        }
        // am Rand weiterblättern
        let area = resp.rect;
        if pos.y > area.bottom() - 20.0 {
            tab.scroll.y += 12.0;
        } else if pos.y < area.top() + 20.0 {
            tab.scroll.y -= 12.0;
        }
    }
    if resp.drag_stopped()
        && let Some(d) = tab.drag.take()
        && let Some((_, pr)) = shown.iter().find(|(p, _)| *p == d.page).copied()
    {
        let moved = (d.from.0 - d.to.0).abs() + (d.from.1 - d.to.1).abs() > 3.0;
        if moved {
            finish_drag(tab, d, pr, l, cx);
        } else if let Some((p, pr)) = page_under {
            click(ui, tab, p, pr, pos, l, cx);
        }
        return;
    }
    if resp.clicked()
        && let Some((p, pr)) = page_under
    {
        tab.drag = None;
        click(ui, tab, p, pr, pos, l, cx);
    }
}

/// Neue Anmerkung mit den Werten der Werkzeugleiste.
fn new_annot(tab: &PdfTab, page: usize, rect: PdfRect, kind: AnnotKind, cx: &PdfCx) -> NewAnnot {
    NewAnnot { page, rect, kind, color: tab.color, author: cx.author.to_string(), contents: String::new(), width: 2.0 }
}

fn add_annot(tab: &mut PdfTab, na: NewAnnot, lang: Lang) {
    let label = format!("{}: {}", lang.t("Anmerkung", "Annotation"), String::from_utf8_lossy(na.kind.subtype()));
    match tab.apply(&label, |d| annots::add(d, &na)) {
        Ok(id) => tab.sel_annot = Some(id),
        Err(e) => tab.hint = Some(e.to_string()),
    }
}

fn finish_drag(tab: &mut PdfTab, d: Drag, pr: Rect, l: &Layout, cx: &PdfCx) {
    let lang = cx.lang;
    let info = page_info(tab, d.page);
    let to_pt = |v: (f32, f32)| geom::to_page(&info, v.0, v.1);
    let (a, b) = (to_pt(d.from), to_pt(d.to));
    let rect = rect_pdf(a, b);
    let _ = (pr, l);
    match tab.tool {
        Tool::Select => {}
        Tool::Highlight | Tool::Underline | Tool::StrikeOut | Tool::Squiggly => {
            let Some((p, x, y)) = tab.sel else { return };
            let Some(chars) = tab.chars.get(&p) else { return };
            let lines = textsel::line_rects(chars, x.min(y)..x.max(y).min(chars.len()));
            if lines.is_empty() {
                return;
            }
            let kind = match tab.tool {
                Tool::Highlight => AnnotKind::Highlight { lines },
                Tool::Underline => AnnotKind::Underline { lines },
                Tool::StrikeOut => AnnotKind::StrikeOut { lines },
                _ => AnnotKind::Squiggly { lines },
            };
            let mut na = new_annot(tab, p, [0.0; 4], kind, cx);
            na.contents = tab.selected_text().unwrap_or_default().chars().take(500).collect();
            add_annot(tab, na, lang);
            tab.sel = None;
        }
        Tool::Square => add_annot(tab, new_annot(tab, d.page, rect, AnnotKind::Square, cx), lang),
        Tool::Circle => add_annot(tab, new_annot(tab, d.page, rect, AnnotKind::Circle, cx), lang),
        Tool::Line => add_annot(tab, new_annot(tab, d.page, [0.0; 4], AnnotKind::Line { from: a, to: b }, cx), lang),
        Tool::Arrow => add_annot(tab, new_annot(tab, d.page, [0.0; 4], AnnotKind::Arrow { from: a, to: b }, cx), lang),
        Tool::Ink => {
            let pts: Vec<(f32, f32)> = d.ink.iter().map(|v| to_pt(*v)).collect();
            add_annot(tab, new_annot(tab, d.page, [0.0; 4], AnnotKind::Ink { strokes: vec![pts] }, cx), lang);
        }
        Tool::Note | Tool::FreeText | Tool::Stamp => tab.popup = Some(Popup::AnnotText { tool: tab.tool, page: d.page, rect, text: if tab.tool == Tool::Stamp { lang.t("GENEHMIGT", "APPROVED").to_string() } else { String::new() } }),
        Tool::Link => tab.popup = Some(Popup::LinkTarget { page: d.page, rect, input: String::new() }),
        Tool::Signature => tab.popup = Some(Popup::Signature { page: d.page, rect: Some(rect) }),
        Tool::Field => tab.popup = Some(Popup::NewField { page: d.page, rect, name: next_field_name(tab), kind: 0, options: String::new(), required: false }),
    }
}

fn next_field_name(tab: &PdfTab) -> String {
    (1..).map(|i| format!("field{i}")).find(|n| !tab.fields.iter().any(|f| &f.name == n)).unwrap_or_default()
}

fn click(ui: &mut Ui, tab: &mut PdfTab, p: usize, pr: Rect, pos: Pos2, l: &Layout, cx: &PdfCx) {
    let lang = cx.lang;
    let info = page_info(tab, p);
    let pt = to_pdf(&info, pr, l.scale, pos);
    match tab.tool {
        Tool::Select => {
            tab.sel = None;
            match hit_test(tab, p, pt) {
                Hit::Field(name, wi) => click_field(tab, &name, wi, &info, pr, l, lang),
                Hit::Link(t) => follow(tab, t),
                Hit::Annot(id) => tab.sel_annot = Some(id),
                Hit::None => tab.sel_annot = None,
            }
        }
        Tool::Note => tab.popup = Some(Popup::AnnotText { tool: Tool::Note, page: p, rect: [pt.0, pt.1 - 20.0, pt.0 + 20.0, pt.1], text: String::new() }),
        Tool::FreeText => tab.popup = Some(Popup::AnnotText { tool: Tool::FreeText, page: p, rect: [pt.0, pt.1 - 40.0, pt.0 + 200.0, pt.1], text: String::new() }),
        Tool::Stamp => tab.popup = Some(Popup::AnnotText { tool: Tool::Stamp, page: p, rect: around(pt, 160.0, 44.0), text: lang.t("GENEHMIGT", "APPROVED").to_string() }),
        Tool::Signature => tab.popup = Some(Popup::Signature { page: p, rect: Some(around(pt, 180.0, 60.0)) }),
        Tool::Field => tab.popup = Some(Popup::NewField { page: p, rect: [pt.0, pt.1 - 22.0, pt.0 + 160.0, pt.1], name: next_field_name(tab), kind: 0, options: String::new(), required: false }),
        Tool::Link => tab.popup = Some(Popup::LinkTarget { page: p, rect: around(pt, 120.0, 20.0), input: String::new() }),
        _ => {}
    }
    let _ = ui;
}

fn click_field(tab: &mut PdfTab, name: &str, wi: usize, info: &PageInfo, pr: Rect, l: &Layout, lang: Lang) {
    let Some(f) = tab.fields.iter().find(|f| f.name == name).cloned() else { return };
    if !tab.editable() {
        tab.hint = Some(lang.t("Nur ansehen: Felder lassen sich hier nicht ausfüllen.", "View only: fields cannot be filled here.").to_string());
        return;
    }
    if f.signed {
        tab.hint = Some(lang.t("Signaturfeld ist schon signiert.", "Signature field is already signed.").to_string());
        return;
    }
    if f.read_only() {
        tab.hint = Some(lang.t("Feld ist schreibgeschützt.", "Field is read-only.").to_string());
        return;
    }
    let w = &f.widgets[wi.min(f.widgets.len() - 1)];
    let sr = to_screen(info, pr, l.scale, w.rect);
    let label = format!("{}: {}", lang.t("Feld ausfüllen", "Fill field"), f.name);
    let r = match f.kind {
        FieldKind::Check => Some(tab.apply(&label, |d| forms::fill(d, name, FillValue::Check(f.value.is_empty())))),
        FieldKind::Radio => w.on_state.clone().map(|s| tab.apply(&label, |d| forms::fill(d, name, FillValue::Radio(s)))),
        FieldKind::Text => {
            tab.popup = Some(Popup::FillText { field: f.name.clone(), value: f.value.first().cloned().unwrap_or_default(), multiline: f.multiline(), at: sr.left_top(), width: sr.width().max(160.0) });
            None
        }
        FieldKind::Combo | FieldKind::List => {
            tab.popup = Some(Popup::FillChoice {
                field: f.name.clone(),
                options: f.options.clone(),
                selected: f.value.clone(),
                multi: f.multi_select(),
                editable: f.editable_combo(),
                text: f.value.first().cloned().unwrap_or_default(),
                at: sr.left_bottom(),
            });
            None
        }
        FieldKind::Signature => {
            tab.popup = Some(Popup::Signature { page: w.page.unwrap_or(0), rect: Some(w.rect) });
            None
        }
        FieldKind::Push => None,
    };
    if let Some(Err(e)) = r {
        tab.hint = Some(e.to_string());
    }
}

fn keys(ui: &mut Ui, tab: &mut PdfTab, cx: &PdfCx) {
    let lang = cx.lang;
    let typing = ui.ctx().wants_keyboard_input();
    let take = |m: Modifiers, k: Key| ui.input_mut(|i| i.consume_key(m, k));
    let ctrl = Modifiers::COMMAND;
    if take(ctrl, Key::F) {
        if tab.find.is_none() {
            toggle_find(tab);
        } else if let Some(f) = &mut tab.find {
            f.focus = true;
        }
    }
    if take(Modifiers::NONE, Key::Escape) {
        if tab.popup.is_some() {
            tab.popup = None;
        } else if tab.find.is_some() {
            tab.find = None;
        } else if tab.tool != Tool::Select {
            tab.tool = Tool::Select;
        } else {
            tab.sel = None;
            tab.sel_annot = None;
        }
    }
    if typing {
        return;
    }
    if take(ctrl, Key::Z) {
        tab.undo(lang);
    }
    if take(ctrl, Key::Y) || take(ctrl | Modifiers::SHIFT, Key::Z) {
        tab.redo(lang);
    }
    if take(ctrl, Key::C)
        && let Some(s) = tab.selected_text()
    {
        ui.ctx().copy_text(s);
    }
    if (take(Modifiers::NONE, Key::Delete) || take(Modifiers::NONE, Key::Backspace))
        && let Some(id) = tab.sel_annot
        && tab.editable()
    {
        delete_annot(tab, id, lang);
    }
    let page_h = tab.avail.y * 0.9;
    if take(Modifiers::NONE, Key::PageDown) || take(Modifiers::NONE, Key::Space) {
        tab.scroll.y += page_h;
    }
    if take(Modifiers::NONE, Key::PageUp) || take(Modifiers::SHIFT, Key::Space) {
        tab.scroll.y -= page_h;
    }
    if take(Modifiers::NONE, Key::ArrowDown) {
        tab.scroll.y += 40.0;
    }
    if take(Modifiers::NONE, Key::ArrowUp) {
        tab.scroll.y -= 40.0;
    }
    if take(ctrl, Key::Home) || take(Modifiers::NONE, Key::Home) {
        tab.jump(0, None);
    }
    if take(ctrl, Key::End) || take(Modifiers::NONE, Key::End) {
        tab.jump(tab.page_count().saturating_sub(1), None);
    }
    let cur = current_factor(tab);
    if take(ctrl, Key::Plus) || take(ctrl, Key::Equals) {
        tab.zoom = Zoom::Factor(zoom_step(cur, true));
    }
    if take(ctrl, Key::Minus) {
        tab.zoom = Zoom::Factor(zoom_step(cur, false));
    }
    if take(ctrl, Key::Num0) {
        tab.zoom = Zoom::FitWidth;
    }
}

/// Ansicht merken (höchstens alle 2 s).
fn store_view(ui: &Ui, tab: &mut PdfTab, l: &Layout, cx: &PdfCx) {
    if !tab.view_dirty {
        return;
    }
    let now = ui.input(|i| i.time);
    let key = cx.id.with("view-stored");
    let last: f64 = ui.data(|d| d.get_temp(key)).unwrap_or(0.0);
    if now - last < 2.0 {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(2100));
        return;
    }
    ui.data_mut(|d| d.insert_temp(key, now));
    tab.view_dirty = false;
    crate::pdf::viewstate::store(cx.dir, &tab.path, tab.view_state(l));
}
