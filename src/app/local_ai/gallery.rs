//! Local AI → Galerie (#483, Design #482 Entscheidung 20): Raster der erzeugten Bilder, rechts die Detailspalte (großes
//! Bild, Parameter, Favorit, Schlagwörter, „Parameter übernehmen“, an img2img/Inpainting/Hochskalieren schicken), ab zwei
//! gewählten Bildern eine Aktionsleiste (Vergleichen, Favorit, Papierkorb). Suche über Prompt, Modell und Schlagwort,
//! Filter Favoriten, Papierkorb mit Wiederherstellen und endgültigem Löschen, „Nicht-Favoriten älter als N Tage löschen“
//! (fragt vorher). Daten: `crate::imagegen::gallery` (`gallery.db`, PNG-Dateien in `gallery\JJJJ-MM\`).

use super::thumbs::{self, Src};
use super::*;
use crate::imagegen::gallery::{Image, Query};
use crate::imagegen::params::Mode;
use crate::imagegen::queue::{AddError, Origin, Placement};
use super::images::adopt;

/// Kantenlänge einer Zelle im Raster.
const CELL: f32 = 150.0;
/// So viele Bilder lädt eine Seite.
const PAGE: usize = 200;

/// Vergleich zweier Bilder.
#[derive(Clone, Debug)]
pub(crate) struct Compare {
    a: String,
    b: String,
    slider: bool,
    pos: f32,
}

/// „Bild beschreiben“ läuft (#484).
#[derive(Debug)]
struct Describing {
    id: String,
    result: std::sync::Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Debug)]
pub(crate) struct GalleryState {
    pub(crate) query: String,
    pub(crate) favourites: bool,
    pub(crate) trash: bool,
    pub(crate) tag: Option<String>,
    results: Vec<Image>,
    total: usize,
    limit: usize,
    /// Wann zuletzt gesucht wurde (Suche, Filter, fertige Aufträge).
    sig: Option<(String, bool, bool, Option<String>, usize, u64)>,
    pub(crate) dirty: bool,
    pub(crate) selected: Vec<String>,
    pub(crate) focus: Option<String>,
    tag_input: String,
    compare: Option<Compare>,
    cleanup_days: u32,
    confirm_cleanup: Option<Vec<String>>,
    confirm_empty: bool,
    notice: Option<(String, bool)>,
    describing: Option<Describing>,
    /// Letzte Beschreibung: (Bild, Text des Modells – nicht vertrauenswürdig).
    described: Option<(String, String)>,
}

impl Default for GalleryState {
    fn default() -> Self {
        GalleryState {
            query: String::new(),
            favourites: false,
            trash: false,
            tag: None,
            results: Vec::new(),
            total: 0,
            limit: PAGE,
            sig: None,
            dirty: true,
            selected: Vec::new(),
            focus: None,
            tag_input: String::new(),
            compare: None,
            cleanup_days: 30,
            confirm_cleanup: None,
            confirm_empty: false,
            notice: None,
            describing: None,
            described: None,
        }
    }
}

impl GalleryState {
    /// Bild `id` zeigen (Klick auf ein Bild im Chat, #484): Filter zurücknehmen, Bild auswählen und im Fokus haben.
    pub(crate) fn show(&mut self, id: &str) {
        self.query.clear();
        self.tag = None;
        self.favourites = false;
        self.trash = false;
        self.selected = vec![id.to_string()];
        self.focus = Some(id.to_string());
        self.dirty = true;
    }
}

/// Auswahl nach einem Klick: allein, Strg = umschalten, Umschalt = Bereich ab dem Fokus.
pub(crate) fn click_select(sel: &mut Vec<String>, order: &[String], focus: Option<&str>, id: &str, ctrl: bool, shift: bool) {
    if shift {
        if let (Some(a), Some(b)) = (focus.and_then(|f| order.iter().position(|x| x == f)), order.iter().position(|x| x == id)) {
            let (lo, hi) = (a.min(b), a.max(b));
            for x in &order[lo..=hi] {
                if !sel.contains(x) {
                    sel.push(x.clone());
                }
            }
            return;
        }
    }
    if ctrl {
        if let Some(i) = sel.iter().position(|x| x == id) {
            sel.remove(i);
        } else {
            sel.push(id.to_string());
        }
        return;
    }
    *sel = vec![id.to_string()];
}

/// Datum eines Bildes (Ortszeit).
fn date_of(t: u64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(t as i64, 0).single().map(|d| d.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl App {
    /// Suche ausführen, wenn sich Suche, Filter oder die fertigen Aufträge geändert haben.
    fn gal_refresh(&mut self) {
        let done_sig = crate::imagegen::runner::runner().view().done.iter().map(|j| j.id).max().unwrap_or(0);
        let g = &self.img.gal;
        let sig = (g.query.clone(), g.favourites, g.trash, g.tag.clone(), g.limit, done_sig);
        if !self.img.gal.dirty && self.img.gal.sig.as_ref() == Some(&sig) {
            return;
        }
        let q = Query { text: sig.0.clone(), tag: sig.3.clone(), favourites: sig.1, trash: sig.2, limit: sig.4, ..Default::default() };
        let (results, total) = match self.img_gallery() {
            Some(gal) => (gal.search(&q), gal.count(&q)),
            None => (Vec::new(), 0),
        };
        let st = &mut self.img.gal;
        st.results = results;
        st.total = total;
        st.sig = Some(sig);
        st.dirty = false;
        let ids: Vec<String> = st.results.iter().map(|i| i.id.clone()).collect();
        st.selected.retain(|s| ids.contains(s));
        if st.focus.as_ref().is_some_and(|f| !ids.contains(f)) {
            st.focus = st.selected.first().cloned();
        }
    }

    /// Ergebnis einer Änderung an der Galerie melden (Fehler als Hinweis) und neu suchen.
    fn gal_after(&mut self, r: Result<usize, String>) {
        if let Err(e) = r {
            self.img.gal.notice = Some((e, true));
        }
        self.img.gal.dirty = true;
    }

    pub(super) fn local_ai_gallery(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let ctx = ui.ctx().clone();
        self.img_poll(&ctx);
        self.img_drop(&ctx);
        tutorial::spot_rect(ui, Spot::LocalAiGallery, ui.max_rect());
        if self.img_gallery().is_none() {
            let e = self.img_gallery_error().unwrap_or_default();
            empty_state(ui, "layout-grid", lang.t("Galerie nicht verfügbar", "Gallery not available"), &e);
            return;
        }
        self.gal_refresh();
        if self.img.gal.compare.is_some() {
            self.gal_compare(ui);
            return;
        }
        self.gal_toolbar(ui);
        let narrow = ctx.content_rect().width() < ONE_COLUMN;
        let show_detail = self.img.gal.focus.is_some() && (!narrow || self.local_ai.detail);
        if show_detail && !narrow {
            egui::SidePanel::right(style::salted(Id::new("gal_detail")))
                .resizable(true)
                .default_width(340.0)
                .width_range(280.0..=560.0)
                .frame(egui::Frame::new().fill(list_fill(ui)).inner_margin(Margin::symmetric(12, 10)))
                .show_inside(ui, |ui| {
                    egui::ScrollArea::vertical().id_salt("gal_detail_scroll").auto_shrink([false, false]).show(ui, |ui| self.gal_detail(ui));
                });
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(Margin::symmetric(12, 8))).show_inside(ui, |ui| {
            if narrow && show_detail {
                if back_button(ui, lang) {
                    self.local_ai.detail = false;
                }
                egui::ScrollArea::vertical().id_salt("gal_detail_one").auto_shrink([false, false]).show(ui, |ui| self.gal_detail(ui));
                return;
            }
            self.gal_grid(ui);
        });
    }

    /// Suche, Filter, Aktionsleiste und Rückfragen.
    fn gal_toolbar(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        egui::TopBottomPanel::top(style::salted(Id::new("gal_bar"))).frame(egui::Frame::new().inner_margin(Margin::symmetric(14, 8))).show_inside(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let focus = std::mem::take(&mut self.local_ai.focus_search);
                let r = ui.add(egui::TextEdit::singleline(&mut self.img.gal.query).hint_text(lang.t("Prompt, Modell oder Schlagwort", "Prompt, model or tag")).desired_width(240.0));
                if focus {
                    r.request_focus();
                }
                ui.add_space(S1);
                if style::tab(ui, lang.t("Alle", "All"), !self.img.gal.favourites && !self.img.gal.trash).clicked() {
                    self.img.gal.favourites = false;
                    self.img.gal.trash = false;
                }
                if style::tab(ui, lang.t("★ Favoriten", "★ Favourites"), self.img.gal.favourites).clicked() {
                    self.img.gal.favourites = true;
                    self.img.gal.trash = false;
                }
                if style::tab(ui, lang.t("Papierkorb", "Recycle bin"), self.img.gal.trash).clicked() {
                    self.img.gal.trash = true;
                    self.img.gal.favourites = false;
                    self.img.gal.selected.clear();
                }
                let tags = self.img_gallery().map(|g| g.all_tags()).unwrap_or_default();
                if !tags.is_empty() {
                    let cur = self.img.gal.tag.clone().unwrap_or_else(|| lang.t("Schlagwort", "Tag").into());
                    egui::ComboBox::from_id_salt("gal_tag").selected_text(cur).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.img.gal.tag, None, lang.t("alle", "all"));
                        for (t, n) in &tags {
                            ui.selectable_value(&mut self.img.gal.tag, Some(t.clone()), format!("{t} ({n})"));
                        }
                    });
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.img.gal.trash {
                        if ui.add_enabled(self.img.gal.total > 0, egui::Button::new(lang.t("Papierkorb leeren …", "Empty recycle bin …"))).clicked() {
                            self.img.gal.confirm_empty = true;
                        }
                    } else {
                        ui.menu_button(lang.t("Aufräumen …", "Clean up …"), |ui| {
                            ui.horizontal(|ui| {
                                ui.label(lang.t("Nicht-Favoriten älter als", "Non-favourites older than"));
                                ui.add(egui::DragValue::new(&mut self.img.gal.cleanup_days).range(1..=3650));
                                ui.label(lang.t("Tage", "days"));
                            });
                            if ui.button(lang.t("In den Papierkorb …", "Move to the recycle bin …")).clicked() {
                                let days = self.img.gal.cleanup_days;
                                let ids = self.img_gallery().map(|g| g.cleanup_candidates(days, now_secs())).unwrap_or_default();
                                self.img.gal.confirm_cleanup = Some(ids);
                                ui.close();
                            }
                        });
                    }
                    let n = self.img.gal.total;
                    ui.label(RichText::new(match lang {
                        Lang::De => format!("{n} Bild{}", if n == 1 { "" } else { "er" }),
                        Lang::En => format!("{n} image{}", if n == 1 { "" } else { "s" }),
                    }).small().color(meta_col(ui)));
                });
            });
            // Aktionsleiste ab zwei gewählten Bildern (Entscheidung 20)
            let sel = self.img.gal.selected.clone();
            if sel.len() >= 2 {
                ui.add_space(S1);
                egui::Frame::new().fill(style::accent().gamma_multiply(0.12)).corner_radius(6.0).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(match lang {
                            Lang::De => format!("{} gewählt", sel.len()),
                            Lang::En => format!("{} selected", sel.len()),
                        }).strong());
                        if ui.add_enabled(sel.len() == 2, egui::Button::new(lang.t("Vergleichen", "Compare"))).on_disabled_hover_text(lang.t("Genau zwei Bilder wählen", "Select exactly two images")).clicked() {
                            self.img.gal.compare = Some(Compare { a: sel[0].clone(), b: sel[1].clone(), slider: false, pos: 0.5 });
                        }
                        if self.img.gal.trash {
                            if ui.button(lang.t("Wiederherstellen", "Restore")).clicked() {
                                let r = self.img_gallery().map(|g| g.restore(&sel)).unwrap_or(Ok(0));
                                self.gal_after(r);
                            }
                        } else {
                            if ui.button(lang.t("★ Favorit", "★ Favourite")).clicked() {
                                let r = self.img_gallery().map(|g| sel.iter().try_fold(0, |n, id| g.set_favourite(id, true).map(|b| n + usize::from(b)))).unwrap_or(Ok(0));
                                self.gal_after(r);
                            }
                            if ui.button(lang.t("In den Papierkorb", "Move to recycle bin")).clicked() {
                                let r = self.img_gallery().map(|g| g.trash(&sel, now_secs())).unwrap_or(Ok(0));
                                self.gal_after(r);
                            }
                        }
                        if ui.button(lang.t("Auswahl aufheben", "Clear selection")).clicked() {
                            self.img.gal.selected.clear();
                        }
                    });
                });
            }
            if let Some(ids) = self.img.gal.confirm_cleanup.clone() {
                ui.add_space(S1);
                ui.horizontal_wrapped(|ui| {
                    let n = ids.len();
                    if n == 0 {
                        ui.label(lang.t("Keine passenden Bilder.", "No matching images."));
                        if ui.button("OK").clicked() {
                            self.img.gal.confirm_cleanup = None;
                        }
                        return;
                    }
                    ui.label(RichText::new(match lang {
                        Lang::De => format!("{n} Bilder (keine Favoriten, älter als {} Tage) in den Papierkorb verschieben?", self.img.gal.cleanup_days),
                        Lang::En => format!("Move {n} images (no favourites, older than {} days) to the recycle bin?", self.img.gal.cleanup_days),
                    }).color(style::ui().warning));
                    if ui.button(lang.t("Verschieben", "Move")).clicked() {
                        let r = self.img_gallery().map(|g| g.trash(&ids, now_secs())).unwrap_or(Ok(0));
                        self.gal_after(r);
                        self.img.gal.confirm_cleanup = None;
                    }
                    if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                        self.img.gal.confirm_cleanup = None;
                    }
                });
            }
            if self.img.gal.confirm_empty {
                ui.add_space(S1);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(lang.t("Alle Bilder im Papierkorb endgültig löschen (auch die Dateien)?", "Delete all images in the recycle bin for good (the files too)?")).color(style::ui().warning));
                    if ui.button(lang.t("Endgültig löschen", "Delete for good")).clicked() {
                        let r = self.img_gallery().map(|g| g.empty_trash(now_secs(), None)).unwrap_or(Ok(0));
                        self.gal_after(r);
                        self.img.thumbs.forget_prefix("g:");
                        self.img.gal.confirm_empty = false;
                    }
                    if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                        self.img.gal.confirm_empty = false;
                    }
                });
            }
            if let Some((t, err)) = self.img.gal.notice.clone() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(t).small().color(if err { style::ui().error } else { meta_col(ui) }));
                    if ui.small_button("✕").clicked() {
                        self.img.gal.notice = None;
                    }
                });
            }
        });
    }

    /// Raster der Bilder.
    fn gal_grid(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let ctx = ui.ctx().clone();
        if self.img.gal.results.is_empty() {
            let (title, text) = if self.img.gal.trash {
                (lang.t("Papierkorb ist leer", "The recycle bin is empty"), lang.t("Gelöschte Bilder liegen hier, bis du sie endgültig löschst.", "Deleted images stay here until you delete them for good."))
            } else if !self.img.gal.query.trim().is_empty() || self.img.gal.favourites || self.img.gal.tag.is_some() {
                (lang.t("Nichts gefunden", "Nothing found"), lang.t("Andere Suche oder Filter versuchen.", "Try another search or filter."))
            } else {
                (lang.t("Noch keine Bilder", "No images yet"), lang.t("Erzeugte Bilder erscheinen hier. Ein Bild hierher ziehen übernimmt seine Parameter (auch aus A1111).", "Generated images appear here. Dropping an image here takes over its parameters (also from A1111)."))
            };
            empty_state(ui, "layout-grid", title, text);
            return;
        }
        let order: Vec<String> = self.img.gal.results.iter().map(|i| i.id.clone()).collect();
        let dir = self.img_gallery().map(|g| g.dir().to_path_buf()).unwrap_or_default();
        let mods = ctx.input(|i| i.modifiers);
        let mut clicked: Option<String> = None;
        let mut fav_toggle: Option<(String, bool)> = None;
        egui::ScrollArea::vertical().id_salt("gal_grid").auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                let results = self.img.gal.results.clone();
                for img in &results {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(CELL), Sense::click());
                    let sel = self.img.gal.selected.contains(&img.id);
                    let p = ui.painter().clone();
                    p.rect_filled(rect, 6.0, ui.visuals().extreme_bg_color);
                    if ui.is_rect_visible(rect) {
                        let key = format!("g:{}", img.id);
                        let path = img.file.split('/').fold(dir.clone(), |p, s| p.join(s));
                        if let Some(t) = self.img.thumbs.get(&ctx, &key, 256, || Src::File(path)) {
                            let s = thumbs::fit(t.size_vec2(), rect.size() - Vec2::splat(8.0), 4.0);
                            let r = Rect::from_center_size(rect.center(), s);
                            p.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                        } else if self.img.thumbs.failed(&key) {
                            p.text(rect.center(), egui::Align2::CENTER_CENTER, lang.t("Datei fehlt", "file missing"), FontId::proportional(11.0), style::ui().error);
                        }
                    }
                    if sel {
                        p.rect_stroke(rect, 6.0, egui::Stroke::new(3.0_f32, style::accent()), egui::StrokeKind::Inside);
                    } else if resp.hovered() {
                        p.rect_stroke(rect, 6.0, egui::Stroke::new(1.0_f32, ui.visuals().widgets.hovered.bg_stroke.color), egui::StrokeKind::Inside);
                    }
                    // Stern oben rechts (Favorit umschalten)
                    let star = Rect::from_min_size(Pos2::new(rect.max.x - 26.0, rect.min.y + 4.0), Vec2::splat(22.0));
                    let star_resp = ui.interact(star, Id::new(("gal_star", img.id.as_str())), Sense::click());
                    if img.favourite || resp.hovered() || star_resp.hovered() {
                        p.circle_filled(star.center(), 10.0, Color32::from_black_alpha(140));
                        p.text(star.center(), egui::Align2::CENTER_CENTER, if img.favourite { "★" } else { "☆" }, FontId::proportional(14.0), if img.favourite { style::ui().warning } else { Color32::WHITE });
                    }
                    if star_resp.on_hover_text(lang.t("Favorit", "Favourite")).clicked() && !self.img.gal.trash {
                        fav_toggle = Some((img.id.clone(), !img.favourite));
                    } else if resp.clicked() {
                        clicked = Some(img.id.clone());
                    }
                    if resp.double_clicked() {
                        self.local_ai.detail = true;
                    }
                    resp.on_hover_text(crate::mcp::short(&img.prompt, 200));
                }
            });
            if self.img.gal.total > self.img.gal.results.len() {
                ui.add_space(S2);
                if ui.button(lang.t("Mehr laden", "Load more")).clicked() {
                    self.img.gal.limit += PAGE;
                }
            }
        });
        if let Some((id, on)) = fav_toggle {
            let r = self.img_gallery().map(|g| g.set_favourite(&id, on).map(usize::from)).unwrap_or(Ok(0));
            self.gal_after(r);
        }
        if let Some(id) = clicked {
            let focus = self.img.gal.focus.clone();
            click_select(&mut self.img.gal.selected, &order, focus.as_deref(), &id, mods.command, mods.shift);
            if !mods.shift {
                self.img.gal.focus = Some(id);
            }
            self.local_ai.detail = true;
        }
    }

    /// Detailspalte des Bildes im Fokus.
    fn gal_detail(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let ctx = ui.ctx().clone();
        let Some(id) = self.img.gal.focus.clone() else { return };
        let Some((img, path)) = self.img_gallery().and_then(|g| g.get(&id).map(|i| {
            let p = g.path_of(&i);
            (i, p)
        })) else {
            self.img.gal.focus = None;
            return;
        };
        let meta = meta_col(ui);
        let key = format!("g:big:{id}");
        let p2 = path.clone();
        match self.img.thumbs.get(&ctx, &key, 1024, || Src::File(p2)) {
            Some(t) => {
                let s = thumbs::fit(t.size_vec2(), Vec2::new(ui.available_width(), 420.0), 1.0);
                ui.vertical_centered(|ui| ui.add(egui::Image::new((t.id(), s))));
            }
            None if self.img.thumbs.failed(&key) => {
                ui.label(RichText::new(lang.t("Die Datei fehlt oder ist nicht lesbar.", "The file is missing or cannot be read.")).color(style::ui().error));
            }
            None => {
                ui.spinner();
            }
        }
        ui.add_space(S2);
        ui.horizontal_wrapped(|ui| {
            if !self.img.gal.trash {
                let label = if img.favourite { lang.t("★ Favorit", "★ Favourite") } else { lang.t("☆ Favorit", "☆ Favourite") };
                if ui.button(label).clicked() {
                    let r = self.img_gallery().map(|g| g.set_favourite(&id, !img.favourite).map(usize::from)).unwrap_or(Ok(0));
                    self.gal_after(r);
                }
            }
            if ui.button(lang.t("Datei öffnen", "Open file")).clicked() {
                crate::platform::open::launch(&path.to_string_lossy());
            }
            if ui.button(lang.t("Im Ordner zeigen", "Show in folder")).clicked() {
                crate::platform::open::show_in_file_manager(&path.to_string_lossy(), false);
            }
            if ui.button(lang.t("Ohne Metadaten exportieren …", "Export without metadata …")).on_hover_text(lang.t("Speichert eine Kopie ohne Textblöcke (Prompt, Parameter) im PNG", "Saves a copy without the text blocks (prompt, parameters) in the PNG")).clicked() {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "image.png".into());
                if let Some(target) = crate::platform::notify::save_any(None, &name) {
                    let r = export_without_metadata(&path, &target);
                    self.img.gal.notice = Some(match r {
                        Ok(()) => (format!("{} {}", lang.t("Gespeichert:", "Saved:"), target.display()), false),
                        Err(e) => (e, true),
                    });
                }
            }
        });
        ui.add_space(S1);
        if !self.img.gal.trash {
            ui.horizontal_wrapped(|ui| {
                if primary_button(ui, lang.t("Parameter übernehmen", "Take parameters"), true).on_hover_text(lang.t("Alle Werte in die Ansicht „Bilder“ übernehmen", "Copy all values into the “Images” view")).clicked() {
                    if let Some(p) = self.img.gallery_params(&id) {
                        self.img_take(p, None, None, true);
                    }
                }
                let file = path.to_string_lossy().to_string();
                if ui.button(lang.t("Neuer Seed", "New seed")).on_hover_text(lang.t("Gleiche Parameter, neuer Zufalls-Seed: sofort in die Warteschlange", "Same parameters, new random seed: queued right away")).clicked() {
                    self.gal_new_seed(&id);
                }
                if ui.button(lang.t("Als Eingabebild", "As input image")).on_hover_text(lang.t("Das Bild als Eingabe für img2img nehmen, die aktuellen Einstellungen bleiben", "Use the image as input for img2img, the current settings stay")).clicked() {
                    self.img.form.mode = Mode::Img2img;
                    self.img.form.init_image = file.clone();
                    self.img.form.mask_image.clear();
                    self.local_ai.view = View::Images;
                    self.local_ai.detail = false;
                }
                self.gal_describe_button(ui, &id, &path);
                for (m, de, en) in [(Mode::Img2img, "An img2img", "To img2img"), (Mode::Inpaint, "An Inpainting", "To inpainting"), (Mode::Upscale, "Hochskalieren", "Upscale")] {
                    if ui.button(lang.t(de, en)).clicked() {
                        if m == Mode::Upscale {
                            self.img.form.mode = Mode::Upscale;
                            self.img.form.init_image = file.clone();
                            self.local_ai.view = View::Images;
                            self.local_ai.detail = false;
                        } else if let Some(p) = self.img.gallery_params(&id) {
                            self.img_take(p, Some(m), Some(file.clone()), true);
                        }
                    }
                }
            });
        }
        self.gal_described(ui, &id);
        ui.add_space(S2);
        let row = |ui: &mut Ui, k: &str, v: String| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(k).small().color(meta));
                ui.add(egui::Label::new(RichText::new(v).small()).selectable(true));
            });
        };
        ui.label(RichText::new(lang.t("Prompt", "Prompt")).small().strong());
        ui.add(egui::Label::new(img.prompt.as_str()).selectable(true).wrap());
        if !img.negative.trim().is_empty() {
            ui.label(RichText::new(lang.t("Negativ-Prompt", "Negative prompt")).small().strong());
            ui.add(egui::Label::new(RichText::new(img.negative.as_str()).color(meta)).selectable(true).wrap());
        }
        ui.add_space(S1);
        row(ui, lang.t("Modell", "Model"), if img.model.is_empty() { "–".into() } else { img.model.clone() });
        row(ui, "Seed", img.seed.to_string());
        row(ui, lang.t("Größe", "Size"), format!("{} × {}", img.width, img.height));
        row(ui, lang.t("Erzeugt", "Created"), date_of(img.created));
        let origin = if img.origin == "agent" { format!("{} {}", lang.t("Agent", "agent"), img.origin_label) } else { lang.t("du", "you").to_string() };
        row(ui, lang.t("Von", "By"), origin.trim().to_string());
        if let Some(p) = self.img.gallery_params(&id).map(|p| p.params) {
            let mut parts = vec![format!("{} {}", lang.t("Schritte", "steps"), p.steps), format!("CFG {}", p.cfg)];
            if let Some(s) = &p.sampler {
                parts.push(s.clone());
            }
            if !p.loras.is_empty() {
                parts.push(p.loras.iter().map(|l| format!("{} {}", crate::imagegen::params::lora_name(&l.rel), l.strength)).collect::<Vec<_>>().join(", "));
            }
            row(ui, lang.t("Werte", "Values"), parts.join(" · "));
        }
        ui.add_space(S2);
        // Schlagwörter
        ui.label(RichText::new(lang.t("Schlagwörter", "Tags")).small().strong());
        let mut remove_tag = None;
        ui.horizontal_wrapped(|ui| {
            for t in &img.tags {
                if ui.small_button(format!("{t} ✕")).on_hover_text(lang.t("Schlagwort entfernen", "Remove tag")).clicked() {
                    remove_tag = Some(t.clone());
                }
            }
        });
        if let Some(t) = remove_tag {
            let r = self.img_gallery().map(|g| g.remove_tag(&id, &t).map(usize::from)).unwrap_or(Ok(0));
            self.gal_after(r);
        }
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.img.gal.tag_input).hint_text(lang.t("Neues Schlagwort", "New tag")).desired_width(160.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (ui.button(lang.t("Hinzufügen", "Add")).clicked() || enter) && !self.img.gal.tag_input.trim().is_empty() {
                let t = std::mem::take(&mut self.img.gal.tag_input);
                let r = self.img_gallery().map(|g| g.add_tag(&id, &t).map(usize::from)).unwrap_or(Ok(0));
                self.gal_after(r);
            }
        });
        ui.add_space(S3);
        ui.horizontal_wrapped(|ui| {
            if self.img.gal.trash {
                if ui.button(lang.t("Wiederherstellen", "Restore")).clicked() {
                    let r = self.img_gallery().map(|g| g.restore(std::slice::from_ref(&id))).unwrap_or(Ok(0));
                    self.gal_after(r);
                }
                if ui.button(RichText::new(lang.t("Endgültig löschen", "Delete for good")).color(style::ui().error)).clicked() {
                    let r = self.img_gallery().map(|g| g.purge(std::slice::from_ref(&id))).unwrap_or(Ok(0));
                    self.img.thumbs.forget_prefix(&format!("g:{id}"));
                    self.img.thumbs.forget_prefix(&format!("g:big:{id}"));
                    self.gal_after(r);
                }
            } else if ui.button(lang.t("In den Papierkorb", "Move to recycle bin")).clicked() {
                let r = self.img_gallery().map(|g| g.trash(std::slice::from_ref(&id), now_secs())).unwrap_or(Ok(0));
                self.gal_after(r);
            }
        });
    }

    /// Zwei Bilder nebeneinander oder mit Schieberegler vergleichen.
    fn gal_compare(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let ctx = ui.ctx().clone();
        let Some(mut c) = self.img.gal.compare.clone() else { return };
        let paths: Vec<Option<(Image, std::path::PathBuf)>> = [&c.a, &c.b].iter().map(|id| self.img_gallery().and_then(|g| g.get(id).map(|i| {
            let p = g.path_of(&i);
            (i, p)
        }))).collect();
        let mut close = false;
        egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(Margin::symmetric(14, 10))).show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button(lang.t("← Zurück", "← Back")).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    close = true;
                }
                if style::tab(ui, lang.t("Nebeneinander", "Side by side"), !c.slider).clicked() {
                    c.slider = false;
                }
                if style::tab(ui, lang.t("Schieberegler", "Slider"), c.slider).clicked() {
                    c.slider = true;
                }
            });
            ui.add_space(S2);
            let texs: Vec<Option<egui::TextureHandle>> = paths
                .iter()
                .zip([&c.a, &c.b])
                .map(|(p, id)| p.as_ref().and_then(|(_, path)| {
                    let path = path.clone();
                    self.img.thumbs.get(&ctx, &format!("g:big:{id}"), 1024, || Src::File(path))
                }))
                .collect();
            let room = Vec2::new(ui.available_width(), ui.available_height() - 40.0);
            if c.slider {
                if let (Some(a), Some(b)) = (&texs[0], &texs[1]) {
                    let s = thumbs::fit(a.size_vec2(), room, 4.0);
                    let (rect, resp) = ui.allocate_exact_size(s, Sense::drag());
                    if let Some(pos) = resp.interact_pointer_pos() {
                        c.pos = ((pos.x - rect.min.x) / rect.width().max(1.0)).clamp(0.0, 1.0);
                    }
                    let p = ui.painter_at(rect);
                    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                    p.image(a.id(), rect, uv, Color32::WHITE);
                    let x = rect.min.x + rect.width() * c.pos;
                    let right = Rect::from_min_max(Pos2::new(x, rect.min.y), rect.max);
                    p.with_clip_rect(right).image(b.id(), rect, uv, Color32::WHITE);
                    p.line_segment([Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)], egui::Stroke::new(2.0_f32, Color32::WHITE));
                    if resp.hovered() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    }
                } else {
                    ui.spinner();
                }
            } else {
                let half = Vec2::new((room.x - 12.0) / 2.0, room.y);
                ui.horizontal_top(|ui| {
                    for t in &texs {
                        match t {
                            Some(t) => {
                                let s = thumbs::fit(t.size_vec2(), half, 4.0);
                                ui.add(egui::Image::new((t.id(), s)));
                            }
                            None => {
                                ui.spinner();
                            }
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                for p in paths.iter().flatten() {
                    ui.label(RichText::new(format!("seed {} · {}", p.0.seed, crate::mcp::short(&p.0.prompt, 60))).small().color(meta_col(ui)));
                    ui.add_space(S3);
                }
            });
        });
        self.img.gal.compare = if close { None } else { Some(c) };
    }
}

/// Kopie eines Galerie-Bildes ohne Textblöcke schreiben (nie über die Quelle).
pub(crate) fn export_without_metadata(src: &std::path::Path, target: &std::path::Path) -> Result<(), String> {
    if crate::launch::norm_path(&src.to_string_lossy()) == crate::launch::norm_path(&target.to_string_lossy()) {
        return Err("The target is the source file.".into());
    }
    let bytes = std::fs::read(src).map_err(|e| e.to_string())?;
    let bare = crate::imagegen::png::without_texts(&bytes).ok_or("Not a valid PNG file.")?;
    std::fs::write(target, bare).map_err(|e| e.to_string())
}

impl App {
    /// „Neuer Seed“: die Parameter des Bildes mit zufälligem Seed sofort einreihen (hinten).
    /// „Bild beschreiben“ (#484): mit dem ersten geladenen Sprachmodell, das Bilder lesen kann (llama.cpp mit mmproj).
    fn gal_describe_button(&mut self, ui: &mut Ui, id: &str, path: &std::path::Path) {
        let lang = self.settings.language;
        if let Some(d) = &self.img.gal.describing {
            let got = d.result.lock().unwrap_or_else(|e| e.into_inner()).take();
            match got {
                Some(r) => {
                    let did = d.id.clone();
                    self.img.gal.describing = None;
                    match r {
                        Ok(t) if !t.trim().is_empty() => self.img.gal.described = Some((did, t)),
                        Ok(_) => {}
                        Err(e) => self.img.gal.notice = Some((format!("{} {e}", lang.t("Beschreiben fehlgeschlagen:", "Describing failed:")), true)),
                    }
                }
                None => {
                    ui.spinner();
                    if ui.small_button(lang.t("Abbrechen", "Cancel")).clicked() {
                        d.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                        self.img.gal.describing = None;
                    }
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
                    return;
                }
            }
        }
        let loaded = crate::imagegen::memory::loaded_llms();
        let r = ui.add_enabled(!loaded.is_empty(), egui::Button::new(lang.t("Bild beschreiben", "Describe image")));
        let r = if loaded.is_empty() {
            r.on_disabled_hover_text(lang.t("Lade zuerst ein Sprachmodell mit Bildverständnis (mit mmproj, Ansicht Modelle).", "Load a language model that understands images first (with mmproj, Models view)."))
        } else {
            r.on_hover_text(lang.t("Das geladene Sprachmodell beschreibt das Bild als Prompt – lokal, nichts verlässt den Rechner.", "The loaded language model describes the image as a prompt – locally, nothing leaves the computer."))
        };
        if r.clicked() {
            let servers = &self.settings.llm_servers.list;
            let target = loaded.into_iter().filter_map(|l| crate::knowledge::models::resolve(servers, &l.server, &l.model, lang)).find(|t| t.vision() != Some(false));
            let Some(target) = target else {
                self.img.gal.notice = Some((lang.t("Kein geladenes Sprachmodell kann Bilder lesen (llama.cpp braucht dafür eine mmproj-Datei).", "No loaded language model can read images (llama.cpp needs an mmproj file for that).").into(), true));
                return;
            };
            let result = std::sync::Arc::new(std::sync::Mutex::new(None));
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (out, c2, ctx, path) = (result.clone(), cancel.clone(), ui.ctx().clone(), path.to_path_buf());
            std::thread::spawn(move || {
                let (sys, user) = crate::imagegen::styles::describe_request();
                let r = crate::imagegen::styles::describe_image(&path, 1024)
                    .and_then(|png| crate::knowledge::models::complete(&target, &sys, &user, Some(("image/png", &png)), 300, &c2, lang))
                    .map(|t| crate::imagegen::styles::clean_improved(&t).chars().take(4000).collect::<String>());
                *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                ctx.request_repaint();
            });
            self.img.gal.describing = Some(Describing { id: id.to_string(), result, cancel });
            self.img.gal.described = None;
        }
    }

    /// Ergebnis von „Bild beschreiben“ (nur Text; als Prompt erst auf Klick).
    fn gal_described(&mut self, ui: &mut Ui, id: &str) {
        let lang = self.settings.language;
        let Some((did, text)) = self.img.gal.described.clone() else { return };
        if did != id {
            return;
        }
        ui.add_space(S1);
        egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(6.0).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.label(RichText::new(lang.t("Beschreibung (vom Sprachmodell)", "Description (by the language model)")).small().strong());
            ui.add(egui::Label::new(text.as_str()).selectable(true).wrap());
            ui.horizontal(|ui| {
                if ui.button(lang.t("Als Prompt übernehmen", "Use as prompt")).clicked() {
                    self.img.form.prompt = text.clone();
                    self.local_ai.view = View::Images;
                    self.local_ai.detail = false;
                }
                if ui.button(lang.t("Kopieren", "Copy")).clicked() {
                    ui.ctx().copy_text(text.clone());
                }
                if ui.small_button("✕").clicked() {
                    self.img.gal.described = None;
                }
            });
        });
    }

    fn gal_new_seed(&mut self, id: &str) {
        let lang = self.settings.language;
        let Some(parsed) = self.img.gallery_params(id) else { return };
        let own = self.img_own_dirs();
        let (mut p, _) = adopt(&self.img.found, parsed, "", &own);
        p.seed = -1;
        let notice = if p.model.is_empty() && p.mode != Mode::Upscale {
            (lang.t("Das Modell dieses Bildes wurde nicht gefunden.", "The model of this image was not found.").to_string(), true)
        } else {
            match crate::imagegen::runner::runner().submit(p, Origin::User, Placement::Back) {
                Ok(_) => (lang.t("In die Warteschlange gestellt.", "Queued.").to_string(), false),
                Err(AddError::Full) => (lang.t("Die Warteschlange ist voll.", "The queue is full.").to_string(), true),
                Err(AddError::Invalid(e)) => (e.first().map(|e| e.text(lang)).unwrap_or_default(), true),
            }
        };
        self.img.gal.notice = Some(notice);
    }
}

impl super::images::ImgUi {
    /// Gespeicherte Parameter eines Galerie-Bildes als übernehmbare Werte (Seed und Modellname dabei).
    pub(crate) fn gallery_params(&self, id: &str) -> Option<crate::imagegen::params::Parsed> {
        let g = self.gallery_ref()?;
        let img = g.get(id)?;
        let p = g.params_of(id)?;
        Some(crate::imagegen::params::Parsed { lora_names: Vec::new(), seed: Some(img.seed), model_name: (!img.model.is_empty()).then(|| img.model.clone()), params: p })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_follows_click_ctrl_and_shift() {
        let order: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        let mut sel = Vec::new();
        click_select(&mut sel, &order, None, "b", false, false);
        assert_eq!(sel, vec!["b"]);
        click_select(&mut sel, &order, Some("b"), "d", true, false);
        assert_eq!(sel, vec!["b", "d"]);
        click_select(&mut sel, &order, Some("b"), "b", true, false);
        assert_eq!(sel, vec!["d"], "Strg-Klick nimmt wieder heraus");
        click_select(&mut sel, &order, Some("a"), "c", false, true);
        assert_eq!(sel, vec!["d", "a", "b", "c"], "Umschalt wählt den Bereich dazu");
        click_select(&mut sel, &order, Some("a"), "c", false, false);
        assert_eq!(sel, vec!["c"]);
    }
}
