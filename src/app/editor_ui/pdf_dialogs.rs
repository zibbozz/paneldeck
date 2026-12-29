//! Kleine Fenster des PDF-Reiters (#523): Feld ausfüllen, Text einer Anmerkung, Link-Ziel, Link öffnen (erst nach
//! Bestätigung), neues Formularfeld, Unterschrift wählen/anlegen.

use super::pdf_sign::{self, Sig, SigKind};
use super::pdf_tab::{PdfTab, Popup, Tool};
use super::pdf_view::PdfCx;
use crate::pdf::annots::{self, AnnotKind, LinkDest, NewAnnot};
use crate::pdf::forms::{self, FillValue, NewField, NewKind};
use crate::pdf::model::{PdfRect, Target};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Align2, Color32, Key, Pos2, Rect, Sense, Stroke, TextureHandle, Ui, Vec2};
use std::cell::RefCell;

thread_local! {
    /// Gespeicherte Unterschriften mit Vorschau (nach Anlegen/Löschen neu gelesen).
    static SIGS: RefCell<Option<Vec<(Sig, Option<TextureHandle>)>>> = const { RefCell::new(None) };
}

fn sigs(ctx: &egui::Context, dir: &std::path::Path) -> Vec<(Sig, Option<TextureHandle>)> {
    SIGS.with(|s| {
        let mut s = s.borrow_mut();
        if s.is_none() {
            let list = pdf_sign::list(dir)
                .into_iter()
                .enumerate()
                .map(|(i, sig)| {
                    let tex = match &sig.kind {
                        SigKind::Image { rgba, width, height } => Some(ctx.load_texture(format!("pdf-sig-{i}"), egui::ColorImage::from_rgba_unmultiplied([*width as usize, *height as usize], rgba), egui::TextureOptions::LINEAR)),
                        SigKind::Typed(_) => None,
                    };
                    (sig, tex)
                })
                .collect();
            *s = Some(list);
        }
        s.clone().unwrap_or_default()
    })
}

fn sigs_changed() {
    SIGS.with(|s| *s.borrow_mut() = None);
}

fn window<'a>(cx: &PdfCx, key: &str, title: &'a str) -> egui::Window<'a> {
    egui::Window::new(title).id(cx.id.with(("pdf-dlg", key.to_string()))).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, Vec2::ZERO).order(egui::Order::Foreground)
}

pub(super) fn popups(ui: &mut Ui, tab: &mut PdfTab, cx: &PdfCx) {
    let Some(p) = tab.popup.take() else { return };
    let keep = match p {
        Popup::FillText { field, value, multiline, at, width } => fill_text(ui, tab, cx, field, value, multiline, at, width),
        Popup::FillChoice { field, options, selected, multi, editable, text, at } => fill_choice(ui, tab, cx, field, options, selected, multi, editable, text, at),
        Popup::AnnotText { tool, page, rect, text } => annot_text(ui, tab, cx, tool, page, rect, text),
        Popup::LinkTarget { page, rect, input } => link_target(ui, tab, cx, page, rect, input),
        Popup::OpenLink(t) => open_link(ui, cx, t),
        Popup::NewField { page, rect, name, kind, options, required } => new_field(ui, tab, cx, page, rect, name, kind, options, required),
        Popup::Signature { page, rect } => signature(ui, tab, cx, page, rect),
    };
    if tab.popup.is_none() {
        tab.popup = keep;
    }
}

fn report(tab: &mut PdfTab, r: Result<(), crate::pdf::PdfError>) {
    if let Err(e) = r {
        tab.hint = Some(e.to_string());
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_text(ui: &mut Ui, tab: &mut PdfTab, cx: &PdfCx, field: String, mut value: String, multiline: bool, at: Pos2, width: f32) -> Option<Popup> {
    let lang = cx.lang;
    let mut done: Option<bool> = None;
    egui::Area::new(cx.id.with("fill-text")).fixed_pos(at).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new(&field).small().color(style::dim(ui)));
            let te = if multiline {
                ui.add(egui::TextEdit::multiline(&mut value).desired_width(width).desired_rows(4).id(cx.id.with("fill-te")))
            } else {
                ui.add(egui::TextEdit::singleline(&mut value).desired_width(width).id(cx.id.with("fill-te")))
            };
            if !te.has_focus() && !te.lost_focus() {
                te.request_focus();
            }
            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter) && (!multiline || i.modifiers.command));
            ui.horizontal(|ui| {
                if ui.button(lang.t("Übernehmen", "Apply")).clicked() || enter {
                    done = Some(true);
                }
                if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                    done = Some(false);
                }
                if multiline {
                    ui.label(egui::RichText::new(crate::keys::shown(lang.t("Strg+Enter übernimmt", "Ctrl+Enter applies"))).small().color(style::dim(ui)));
                }
            });
        });
    });
    match done {
        Some(true) => {
            let label = format!("{}: {field}", lang.t("Feld ausfüllen", "Fill field"));
            let r = tab.apply(&label, |d| forms::fill(d, &field, FillValue::Text(value.clone())));
            match r {
                Ok(rep) if rep.lossy => tab.hint = Some(lang.t("Zeichen außerhalb von Latin-1: Der Wert ist gespeichert, das Erscheinungsbild zeigt „?“ (Betrachter bauen es neu auf).", "Characters outside Latin-1: the value is stored, the appearance shows “?” (viewers rebuild it).").to_string()),
                Ok(rep) if rep.truncated => tab.hint = Some(lang.t("Text auf die erlaubte Länge gekürzt.", "Text cut to the allowed length.").to_string()),
                Ok(_) => {}
                Err(e) => tab.hint = Some(e.to_string()),
            }
            None
        }
        Some(false) => None,
        None => Some(Popup::FillText { field, value, multiline, at, width }),
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_choice(ui: &mut Ui, tab: &mut PdfTab, cx: &PdfCx, field: String, options: Vec<(String, String)>, mut selected: Vec<String>, multi: bool, editable: bool, mut text: String, at: Pos2) -> Option<Popup> {
    let lang = cx.lang;
    let mut done: Option<bool> = None;
    egui::Area::new(cx.id.with("fill-choice")).fixed_pos(at).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_max_width(320.0);
            ui.label(egui::RichText::new(&field).small().color(style::dim(ui)));
            if editable {
                ui.add(egui::TextEdit::singleline(&mut text).hint_text(lang.t("eigener Wert", "own value")));
            }
            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                for (export, shown) in &options {
                    let on = selected.contains(export);
                    let label = if shown.is_empty() { export.as_str() } else { shown.as_str() };
                    if ui.selectable_label(on, label).clicked() {
                        if multi {
                            if on {
                                selected.retain(|s| s != export);
                            } else {
                                selected.push(export.clone());
                            }
                        } else {
                            selected = vec![export.clone()];
                            text = export.clone();
                            if !editable {
                                done = Some(true);
                            }
                        }
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.button(lang.t("Übernehmen", "Apply")).clicked() {
                    done = Some(true);
                }
                if ui.button(lang.t("Leeren", "Clear")).clicked() {
                    selected.clear();
                    text.clear();
                    done = Some(true);
                }
                if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                    done = Some(false);
                }
            });
        });
    });
    match done {
        Some(true) => {
            let value = if editable && !multi && !text.is_empty() && !options.iter().any(|o| o.0 == text) { FillValue::Text(text) } else { FillValue::Choice(selected) };
            let label = format!("{}: {field}", lang.t("Feld ausfüllen", "Fill field"));
            let r = tab.apply(&label, |d| forms::fill(d, &field, value).map(|_| ()));
            report(tab, r);
            None
        }
        Some(false) => None,
        None => Some(Popup::FillChoice { field, options, selected, multi, editable, text, at }),
    }
}

fn add(tab: &mut PdfTab, na: NewAnnot, lang: Lang) {
    let label = format!("{}: {}", lang.t("Anmerkung", "Annotation"), String::from_utf8_lossy(na.kind.subtype()));
    match tab.apply(&label, |d| annots::add(d, &na)) {
        Ok(id) => tab.sel_annot = Some(id),
        Err(e) => tab.hint = Some(e.to_string()),
    }
}

fn annot_text(ui: &mut Ui, tab: &mut PdfTab, cx: &PdfCx, tool: Tool, page: usize, rect: PdfRect, mut text: String) -> Option<Popup> {
    let lang = cx.lang;
    let mut done: Option<bool> = None;
    window(cx, "annot-text", tool.label(lang)).show(ui.ctx(), |ui| {
        let te = if tool == Tool::Stamp { ui.add(egui::TextEdit::singleline(&mut text).desired_width(280.0)) } else { ui.add(egui::TextEdit::multiline(&mut text).desired_width(320.0).desired_rows(4)) };
        if !te.has_focus() && !te.lost_focus() {
            te.request_focus();
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(!text.trim().is_empty(), egui::Button::new(lang.t("Einfügen", "Insert"))).clicked() {
                done = Some(true);
            }
            if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                done = Some(false);
            }
        });
    });
    match done {
        Some(true) => {
            let text: String = text.chars().take(crate::pdf::MAX_TEXT_CHARS).collect();
            let kind = match tool {
                Tool::Note => AnnotKind::Note,
                Tool::Stamp => AnnotKind::Stamp { text: text.clone() },
                _ => AnnotKind::FreeText { size: 12.0 },
            };
            let mut rect = rect;
            if tool == Tool::FreeText {
                // Höhe nach Zeilen (mindestens die gezogene)
                let lines = forms::wrap_lines(&text, 12.0, (rect[2] - rect[0] - 4.0).max(20.0)).len().max(1) as f32;
                rect[1] = rect[1].min(rect[3] - lines * 14.4 - 6.0);
            }
            let na = NewAnnot { page, rect, kind, color: tab.color, author: cx.author.to_string(), contents: if tool == Tool::Stamp { String::new() } else { text }, width: 1.0 };
            add(tab, na, lang);
            None
        }
        Some(false) => None,
        None => Some(Popup::AnnotText { tool, page, rect, text }),
    }
}

fn link_target(ui: &mut Ui, tab: &mut PdfTab, cx: &PdfCx, page: usize, rect: PdfRect, mut input: String) -> Option<Popup> {
    let lang = cx.lang;
    let mut done: Option<bool> = None;
    let n = tab.page_count();
    let dest = parse_link(&input, n);
    window(cx, "link", lang.t("Link einfügen", "Insert link")).show(ui.ctx(), |ui| {
        ui.label(lang.t("Seitenzahl oder Adresse (https://…, mailto:…):", "Page number or address (https://…, mailto:…):"));
        let te = ui.add(egui::TextEdit::singleline(&mut input).desired_width(320.0));
        if !te.has_focus() && !te.lost_focus() {
            te.request_focus();
        }
        let enter = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        ui.horizontal(|ui| {
            if ui.add_enabled(dest.is_some(), egui::Button::new(lang.t("Einfügen", "Insert"))).clicked() || (enter && dest.is_some()) {
                done = Some(true);
            }
            if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                done = Some(false);
            }
        });
    });
    match (done, dest) {
        (Some(true), Some(dest)) => {
            add(tab, NewAnnot { page, rect, kind: AnnotKind::Link { dest }, color: [0.0, 0.0, 1.0], author: cx.author.to_string(), contents: String::new(), width: 0.0 }, lang);
            None
        }
        (Some(_), _) => None,
        (None, _) => Some(Popup::LinkTarget { page, rect, input }),
    }
}

/// Eingabe des Link-Ziels: Seitenzahl (ab 1) oder Web-/Mail-Adresse.
pub(super) fn parse_link(s: &str, pages: usize) -> Option<LinkDest> {
    let s = s.trim();
    if let Ok(n) = s.trim_start_matches('#').parse::<usize>() {
        return (n >= 1 && n <= pages).then(|| LinkDest::Page(n - 1));
    }
    let lower = s.to_ascii_lowercase();
    let ok = (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")) && s.len() > 8 && s.len() <= 2000 && !s.chars().any(|c| c.is_control() || c.is_whitespace());
    ok.then(|| LinkDest::Uri(s.to_string()))
}

/// Darf ein Link nach Bestätigung im Browser geöffnet werden? Nur Web- und Mail-Adressen.
pub(super) fn openable(u: &str) -> bool {
    let l = u.trim().to_ascii_lowercase();
    (l.starts_with("https://") || l.starts_with("http://") || l.starts_with("mailto:")) && !u.chars().any(|c| c.is_control())
}

fn open_link(ui: &mut Ui, cx: &PdfCx, t: Target) -> Option<Popup> {
    let lang = cx.lang;
    let mut close = false;
    let (what, text) = match &t {
        Target::Uri(u) => (lang.t("Web-Link", "Web link"), u.clone()),
        Target::File(f) => (lang.t("Datei-Link", "File link"), f.clone()),
        Target::Other(o) | Target::Named(o) => (lang.t("Aktion", "Action"), o.clone()),
        Target::Page { index, .. } => (lang.t("Seite", "Page"), format!("{}", index + 1)),
    };
    window(cx, "open-link", lang.t("Link öffnen?", "Open link?")).show(ui.ctx(), |ui| {
        ui.set_max_width(460.0);
        ui.label(format!("{what}:"));
        let mut shown = text.clone();
        ui.add(egui::TextEdit::multiline(&mut shown).font(egui::TextStyle::Monospace).desired_rows(2).desired_width(440.0).interactive(true));
        match &t {
            Target::Uri(u) if openable(u) => {
                ui.label(egui::RichText::new(lang.t("Prüfe das Ziel – Links in PDFs können auf fremde Seiten führen.", "Check the target – links in PDFs can lead to unknown sites.")).small().color(style::dim(ui)));
            }
            Target::File(_) => {
                ui.label(egui::RichText::new(lang.t("Dateien und Programme aus einem PDF werden nie gestartet. Pfad kopieren und selbst öffnen.", "Files and programs from a PDF are never started. Copy the path and open it yourself.")).small().color(style::dim(ui)));
            }
            Target::Uri(_) => {
                ui.label(egui::RichText::new(lang.t("Nur Web- und Mail-Adressen lassen sich öffnen.", "Only web and mail addresses can be opened.")).small().color(style::dim(ui)));
            }
            _ => {
                ui.label(egui::RichText::new(lang.t("Aktionen aus PDFs (z. B. JavaScript) werden nie ausgeführt.", "Actions from PDFs (e.g. JavaScript) are never run.")).small().color(style::dim(ui)));
            }
        }
        ui.horizontal(|ui| {
            if let Target::Uri(u) = &t
                && openable(u)
                && ui.button(lang.t("Öffnen", "Open")).clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(u.trim()));
                close = true;
            }
            if ui.button(lang.t("Kopieren", "Copy")).clicked() {
                ui.ctx().copy_text(text.clone());
                close = true;
            }
            if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                close = true;
            }
        });
    });
    (!close).then_some(Popup::OpenLink(t))
}

const FIELD_KINDS: [(&str, &str); 8] = [("Text", "Text"), ("Text, mehrzeilig", "Text, multi-line"), ("Kontrollkästchen", "Checkbox"), ("Optionsfelder", "Radio group"), ("Dropdown", "Dropdown"), ("Liste", "List"), ("Datum", "Date"), ("Unterschrift", "Signature")];

/// Neues Feld aus der Auswahl des Dialogs.
pub(super) fn new_kind(kind: usize, options: &str) -> Option<NewKind> {
    let opts: Vec<String> = options.split([',', ';', '\n']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).take(200).collect();
    Some(match kind {
        0 => NewKind::Text { multiline: false },
        1 => NewKind::Text { multiline: true },
        2 => NewKind::Check,
        3 if opts.len() >= 2 => NewKind::Radio { options: opts },
        4 if !opts.is_empty() => NewKind::Combo { options: opts, editable: false },
        5 if !opts.is_empty() => NewKind::List { options: opts, multi: false },
        6 => NewKind::Date,
        7 => NewKind::Signature,
        _ => return None,
    })
}

#[allow(clippy::too_many_arguments)]
fn new_field(ui: &mut Ui, tab: &mut PdfTab, cx: &PdfCx, page: usize, rect: PdfRect, mut name: String, mut kind: usize, mut options: String, mut required: bool) -> Option<Popup> {
    let lang = cx.lang;
    let mut done: Option<bool> = None;
    let nk = new_kind(kind, &options);
    let name_ok = forms::valid_name(&name) && !tab.fields.iter().any(|f| f.name == name.trim());
    window(cx, "new-field", lang.t("Neues Formularfeld", "New form field")).show(ui.ctx(), |ui| {
        egui::Grid::new(cx.id.with("nf-grid")).num_columns(2).show(ui, |ui| {
            ui.label(lang.t("Name", "Name"));
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(220.0));
            ui.end_row();
            ui.label(lang.t("Art", "Type"));
            egui::ComboBox::from_id_salt(cx.id.with("nf-kind")).selected_text(lang.t(FIELD_KINDS[kind].0, FIELD_KINDS[kind].1)).show_ui(ui, |ui| {
                for (i, (de, en)) in FIELD_KINDS.iter().enumerate() {
                    ui.selectable_value(&mut kind, i, lang.t(de, en));
                }
            });
            ui.end_row();
            if (3..=5).contains(&kind) {
                ui.label(lang.t("Optionen", "Options"));
                ui.add(egui::TextEdit::singleline(&mut options).desired_width(220.0).hint_text(lang.t("durch Komma getrennt", "comma-separated")));
                ui.end_row();
            }
            ui.label("");
            ui.checkbox(&mut required, lang.t("Pflichtfeld", "Required"));
            ui.end_row();
        });
        if !name_ok {
            ui.colored_label(Color32::from_rgb(220, 80, 80), lang.t("Name fehlt, ist doppelt oder enthält einen Punkt.", "Name is missing, taken or contains a dot."));
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(name_ok && nk.is_some(), egui::Button::new(lang.t("Anlegen", "Create"))).clicked() {
                done = Some(true);
            }
            if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                done = Some(false);
            }
        });
    });
    match (done, nk) {
        (Some(true), Some(k)) => {
            let mut rect = rect;
            if let NewKind::Radio { options } = &k {
                // je Option eine Zeile
                let h = (options.len() as f32 * 18.0).max(rect[3] - rect[1]);
                rect[1] = rect[3] - h;
            }
            if matches!(k, NewKind::Check) {
                rect = [rect[0], rect[3] - 14.0, rect[0] + 14.0, rect[3]];
            }
            let nf = NewField { name: name.trim().to_string(), kind: k, page, rect, tooltip: None, required };
            let label = format!("{}: {}", lang.t("Feld anlegen", "Create field"), nf.name);
            let r = tab.apply(&label, |d| forms::add_field(d, &nf).map(|_| ()));
            report(tab, r);
            tab.tool = Tool::Select;
            None
        }
        (Some(_), _) => None,
        (None, _) => Some(Popup::NewField { page, rect, name, kind, options, required }),
    }
}

/// Rechteck an das Seitenverhältnis anpassen (zentriert, innerhalb von `r`).
pub(super) fn fit_rect(r: PdfRect, w: f32, h: f32) -> PdfRect {
    let (rw, rh) = (r[2] - r[0], r[3] - r[1]);
    let s = (rw / w.max(1.0)).min(rh / h.max(1.0));
    let (nw, nh) = (w * s, h * s);
    let (cx, cy) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    [cx - nw / 2.0, cy - nh / 2.0, cx + nw / 2.0, cy + nh / 2.0]
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SigMode {
    #[default]
    Saved,
    Draw,
    Typed,
}

fn signature(ui: &mut Ui, tab: &mut PdfTab, cx: &PdfCx, page: usize, rect: Option<PdfRect>) -> Option<Popup> {
    let lang = cx.lang;
    let ctx = ui.ctx().clone();
    let mode_id = cx.id.with("sig-mode");
    let strokes_id = cx.id.with("sig-strokes");
    let typed_id = cx.id.with("sig-typed");
    let mut mode: SigMode = ctx.data(|d| d.get_temp(mode_id)).unwrap_or_default();
    let mut strokes: Vec<Vec<(f32, f32)>> = ctx.data(|d| d.get_temp(strokes_id)).unwrap_or_default();
    let mut typed: String = ctx.data(|d| d.get_temp(typed_id)).unwrap_or_default();
    let list = sigs(&ctx, cx.dir);
    let mut close = false;
    let mut insert: Option<SigKind> = None;
    let mut msg: Option<String> = None;
    const CANVAS: Vec2 = Vec2::new(420.0, 150.0);
    window(cx, "signature", lang.t("Unterschrift", "Signature")).show(&ctx, |ui| {
        ui.label(egui::RichText::new(lang.t("Unterschriften liegen nur im Datenordner; Agenten sehen sie nie.", "Signatures stay in the data folder; agents never see them.")).small().color(style::dim(ui)));
        ui.horizontal(|ui| {
            ui.selectable_value(&mut mode, SigMode::Saved, lang.t("Gespeichert", "Saved"));
            ui.selectable_value(&mut mode, SigMode::Draw, lang.t("Zeichnen", "Draw"));
            ui.selectable_value(&mut mode, SigMode::Typed, lang.t("Tippen", "Type"));
            if ui.button(lang.t("Bild laden …", "Load image …")).clicked()
                && let Some(p) = crate::platform::notify::pick_file("")
            {
                match pdf_sign::import_image(&p).and_then(|(rgba, w, h)| pdf_sign::save_image(cx.dir, &rgba, w, h)) {
                    Ok(_) => {
                        sigs_changed();
                        mode = SigMode::Saved;
                    }
                    Err(e) => msg = Some(e),
                }
            }
        });
        ui.separator();
        match mode {
            SigMode::Saved => {
                if list.is_empty() {
                    ui.label(lang.t("Noch keine Unterschrift gespeichert – zeichnen, tippen oder ein Bild laden.", "No signature saved yet – draw, type or load an image."));
                }
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for (sig, tex) in &list {
                        ui.horizontal(|ui| {
                            match (&sig.kind, tex) {
                                (SigKind::Image { width, height, .. }, Some(t)) => {
                                    let h = 48.0;
                                    let w = (h * *width as f32 / (*height).max(1) as f32).min(260.0);
                                    let (r, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
                                    ui.painter().rect_filled(r, 2.0, Color32::WHITE);
                                    ui.painter().image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                }
                                (SigKind::Typed(t), _) => {
                                    ui.label(egui::RichText::new(t).italics().size(20.0));
                                }
                                _ => {}
                            }
                            if ui.add_enabled(tab.editable(), egui::Button::new(lang.t("Einfügen", "Insert"))).clicked() {
                                insert = Some(sig.kind.clone());
                            }
                            if ui.small_button("🗑").on_hover_text(lang.t("Löschen", "Delete")).clicked() {
                                match pdf_sign::delete(cx.dir, &sig.file) {
                                    Ok(()) => sigs_changed(),
                                    Err(e) => msg = Some(e),
                                }
                            }
                        });
                    }
                });
            }
            SigMode::Draw => {
                let (r, resp) = ui.allocate_exact_size(CANVAS, Sense::drag());
                ui.painter().rect_filled(r, 2.0, Color32::WHITE);
                ui.painter().hline(r.x_range().shrink(20.0), r.bottom() - 30.0, Stroke::new(1.0_f32, Color32::LIGHT_GRAY));
                if resp.drag_started() {
                    strokes.push(Vec::new());
                }
                if resp.dragged()
                    && let Some(p) = resp.interact_pointer_pos()
                    && let Some(s) = strokes.last_mut()
                    && s.len() < 5000
                {
                    let v = p - r.min;
                    s.push((v.x.clamp(0.0, CANVAS.x), v.y.clamp(0.0, CANVAS.y)));
                }
                for s in &strokes {
                    let pts: Vec<Pos2> = s.iter().map(|(x, y)| r.min + Vec2::new(*x, *y)).collect();
                    ui.painter().add(egui::Shape::line(pts, Stroke::new(2.5_f32, Color32::from_rgb(20, 20, 60))));
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(!strokes.is_empty(), egui::Button::new(lang.t("Speichern", "Save"))).clicked() {
                        // doppelte Auflösung für eine saubere Linie
                        let scaled: Vec<Vec<(f32, f32)>> = strokes.iter().map(|s| s.iter().map(|(x, y)| (x * 2.0, y * 2.0)).collect()).collect();
                        let (w, h) = ((CANVAS.x * 2.0) as u32, (CANVAS.y * 2.0) as u32);
                        let px = pdf_sign::rasterize(&scaled, w, h, 5.0);
                        match pdf_sign::trim(&px, w, h).ok_or_else(|| "empty".to_string()).and_then(|(t, w, h)| pdf_sign::save_image(cx.dir, &t, w, h)) {
                            Ok(_) => {
                                sigs_changed();
                                strokes.clear();
                                mode = SigMode::Saved;
                            }
                            Err(e) => msg = Some(e),
                        }
                    }
                    if ui.button(lang.t("Leeren", "Clear")).clicked() {
                        strokes.clear();
                    }
                });
            }
            SigMode::Typed => {
                ui.add(egui::TextEdit::singleline(&mut typed).desired_width(320.0).hint_text(lang.t("Name", "Name")));
                ui.label(egui::RichText::new(&typed).italics().size(24.0));
                if ui.add_enabled(!typed.trim().is_empty(), egui::Button::new(lang.t("Speichern", "Save"))).clicked() {
                    match pdf_sign::save_typed(cx.dir, &typed) {
                        Ok(_) => {
                            sigs_changed();
                            typed.clear();
                            mode = SigMode::Saved;
                        }
                        Err(e) => msg = Some(e),
                    }
                }
            }
        }
        ui.separator();
        if ui.button(lang.t("Schließen", "Close")).clicked() {
            close = true;
        }
    });
    ctx.data_mut(|d| {
        d.insert_temp(mode_id, mode);
        d.insert_temp(strokes_id, strokes);
        d.insert_temp(typed_id, typed);
    });
    if let Some(m) = msg {
        tab.hint = Some(m);
    }
    if let Some(kind) = insert {
        let base = rect.unwrap_or_else(|| {
            let (w, h) = tab.sizes.get(page).copied().unwrap_or((595.0, 842.0));
            [w / 2.0 - 90.0, h / 2.0 - 30.0, w / 2.0 + 90.0, h / 2.0 + 30.0]
        });
        let kind = match kind {
            SigKind::Image { rgba, width, height } => {
                let r = fit_rect(base, width as f32, height as f32);
                (r, AnnotKind::Image { rgba, width, height })
            }
            SigKind::Typed(t) => (base, AnnotKind::Typed { text: t }),
        };
        let na = NewAnnot { page, rect: kind.0, kind: kind.1, color: [0.08, 0.08, 0.25], author: cx.author.to_string(), contents: String::new(), width: 1.0 };
        let label = lang.t("Unterschrift einfügen", "Insert signature");
        match tab.apply(label, |d| annots::add(d, &na)) {
            Ok(id) => tab.sel_annot = Some(id),
            Err(e) => tab.hint = Some(e.to_string()),
        }
        tab.tool = Tool::Select;
        return None;
    }
    (!close).then_some(Popup::Signature { page, rect })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_input_is_strict() {
        assert_eq!(parse_link("3", 5), Some(LinkDest::Page(2)));
        assert_eq!(parse_link("#1", 5), Some(LinkDest::Page(0)));
        assert_eq!(parse_link("9", 5), None);
        assert_eq!(parse_link("0", 5), None);
        assert_eq!(parse_link("https://example.org/a", 1), Some(LinkDest::Uri("https://example.org/a".into())));
        assert_eq!(parse_link("javascript:alert(1)", 1), None);
        assert_eq!(parse_link("file:///c:/x.exe", 1), None);
        assert_eq!(parse_link("https://a b", 1), None);
        assert!(openable("HTTPS://x.org") && openable("mailto:a@b.c"));
        assert!(!openable("file:///etc/passwd") && !openable("javascript:x") && !openable("calc.exe"));
    }

    #[test]
    fn field_kinds_need_options() {
        assert_eq!(new_kind(0, ""), Some(NewKind::Text { multiline: false }));
        assert_eq!(new_kind(3, "a"), None, "Optionsfelder brauchen zwei Optionen");
        assert_eq!(new_kind(3, "a, b;c"), Some(NewKind::Radio { options: vec!["a".into(), "b".into(), "c".into()] }));
        assert_eq!(new_kind(4, ""), None);
        assert_eq!(new_kind(7, ""), Some(NewKind::Signature));
        assert_eq!(new_kind(99, ""), None);
    }

    #[test]
    fn fit_keeps_aspect() {
        let r = fit_rect([0.0, 0.0, 200.0, 100.0], 50.0, 50.0);
        assert_eq!(r, [50.0, 0.0, 150.0, 100.0]);
    }
}
