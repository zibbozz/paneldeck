//! Local AI → Bilder, zweite Welle (#484): ControlNet des Auftrags, Text-Encoder für Flux/SD3 (unter „Erweitert“) und die
//! Stufenkette nach dem Erzeugen – Hochskalieren, Hires-Durchgang, Details nachbessern – mit eigenen Werten und eigenem
//! ControlNet je Stufe, Vorlagen (speichern, anwenden, löschen, als JSON importieren und exportieren) und dem Fenster
//! „Bereiche ziehen“ für die Detail-Stufe (Bereiche immer von Hand).
//!
//! Die Arbeit macht `crate::imagegen` (`chain`, `control`, `encoders`, Runner); hier stehen nur Oberfläche und Zustand.
//! Modelle wählt die Oberfläche nur aus den Modellordnern; der Runner prüft das beim Ausführen noch einmal (eine
//! importierte Vorlage lädt nie einen beliebigen Pfad).

use super::images::file_name;
use super::thumbs::{self, Src, Thumbs};
use super::*;
use crate::imagegen::chain::{self, Chain, ChainError, DetailStage, HiresStage, Region, Stage, Template, Templates, UpscaleStage};
use crate::imagegen::control::{Control, Preprocess};
use crate::imagegen::encoders;
use crate::imagegen::layout::Category;
use crate::imagegen::meta::{Encoder, Family};
use crate::imagegen::params::{self, Mode, ParamError};
use crate::imagegen::queue::State;
use crate::imagegen::scan::{self, Found};
use std::path::{Path, PathBuf};

/// Kleinste Seite eines gezogenen Bereichs (Pixel des Eingangsbildes der Stufe).
const MIN_REGION: u32 = 8;

/// Zustand der Kette in der Ansicht „Bilder“ (gehört zu `ImgUi`).
#[derive(Default)]
pub(crate) struct ChainUi {
    /// Vorlagen aus `chain-templates.json` (einmal geladen, nach jeder Änderung gespeichert).
    templates: Option<Templates>,
    load_error: Option<String>,
    /// Name im Feld „Als Vorlage speichern“.
    save_name: String,
    notice: Option<(String, bool)>,
    regions: Option<RegionEdit>,
    /// Umbenennungen durch Agenten in diesem Lauf (#527): (gesetzter Name, voriger Name genau) – nur diese Gegenwerte
    /// dürfen den Namensprüfungen ausweichen (Gegenbefehl `undo`).
    pub(super) agent_renamed: Vec<(String, String)>,
}

/// Fenster „Bereiche ziehen“ einer Detail-Stufe.
struct RegionEdit {
    stage: usize,
    /// Bild zur Orientierung (Eingabebild bzw. das zuletzt erzeugte); `None` = leere Fläche.
    image: Option<PathBuf>,
    /// Größe des Eingangsbildes der Stufe (die Bereiche gelten in diesen Pixeln).
    size: [u32; 2],
    regions: Vec<Region>,
    /// Laufendes Ziehen: Anfang und aktuelle Stelle in Bildpixeln.
    drag: Option<(Pos2, Pos2)>,
}

/// (Pfad, Name) aller nutzbaren Dateien einer Art.
fn files(found: &Found, cat: Category) -> Vec<(String, String)> {
    found.of(cat).filter(|f| f.usable()).map(|f| (f.path.to_string_lossy().to_string(), f.name())).collect()
}

fn name_of(list: &[(String, String)], path: &str) -> String {
    list.iter().find(|(p, _)| p == path).map(|(_, n)| n.clone()).unwrap_or_else(|| file_name(path))
}

/// Name einer Stufe.
pub(crate) fn stage_title(s: &Stage, lang: Lang) -> &'static str {
    match s {
        Stage::Upscale(_) => lang.t("Hochskalieren", "Upscale"),
        Stage::Hires(_) => lang.t("Hires-Durchgang", "Hires pass"),
        Stage::Detail(_) => lang.t("Details nachbessern", "Detail fix"),
    }
}

fn set_enabled(s: &mut Stage, on: bool) {
    match s {
        Stage::Upscale(u) => u.enabled = on,
        Stage::Hires(h) => h.enabled = on,
        Stage::Detail(d) => d.enabled = on,
    }
}

/// Fortschritt einer Stufe der Kette lesbar machen: `chain 2/3 hires (1/4)` → „Stufe 2/3: Hires-Durchgang (1/4)“.
pub(crate) fn chain_stage_label(stage: &str, lang: Lang) -> Option<String> {
    let rest = stage.strip_prefix("chain ")?;
    let (nm, rest) = rest.split_once(' ')?;
    let (kind, extra) = match rest.split_once(' ') {
        Some((k, e)) => (k, Some(e)),
        None => (rest, None),
    };
    let what = match kind {
        "upscale" => lang.t("Hochskalieren", "Upscale"),
        "hires" => lang.t("Hires-Durchgang", "Hires pass"),
        "detail" => lang.t("Details nachbessern", "Detail fix"),
        _ => return None,
    };
    let word = lang.t("Stufe", "Stage");
    Some(match extra {
        Some(e) => format!("{word} {nm}: {what} {e}"),
        None => format!("{word} {nm}: {what}"),
    })
}

/// Größe des Eingangsbildes der Stufe `i` (die Hochskalier-Stufen davor ändern sie).
pub(crate) fn stage_input_size(chain: &Chain, i: usize, w: u32, h: u32) -> (u32, u32) {
    Chain { stages: chain.stages[..i.min(chain.stages.len())].to_vec() }.output_size(w, h)
}

/// Rechteck aus zwei Punkten (Bildpixel), auf das Bild begrenzt; `None`, wenn eine Seite kleiner als [`MIN_REGION`] ist.
pub(crate) fn region_from(a: Pos2, b: Pos2, size: [u32; 2]) -> Option<Region> {
    let (w, h) = (size[0] as f32, size[1] as f32);
    let x0 = a.x.min(b.x).clamp(0.0, w);
    let y0 = a.y.min(b.y).clamp(0.0, h);
    let x1 = a.x.max(b.x).clamp(0.0, w);
    let y1 = a.y.max(b.y).clamp(0.0, h);
    let r = Region { x: x0.round() as u32, y: y0.round() as u32, w: (x1 - x0).round() as u32, h: (y1 - y0).round() as u32 };
    (r.w >= MIN_REGION && r.h >= MIN_REGION).then_some(r)
}

/// Felder eines ControlNet: Modell, Vorverarbeitung (keine / Canny mit Schwellen), Stärke 0–2, Steuerbild. `stage`: in
/// einer Kette darf das Steuerbild leer bleiben – dann ist das Bild der Stufe selbst die Vorlage.
fn control_fields(ui: &mut Ui, salt: &str, c: &mut Control, nets: &[(String, String)], stage: bool, thumbs: &mut Thumbs, lang: Lang) {
    let meta = meta_col(ui);
    egui::Grid::new(("img_cn_grid", salt)).num_columns(2).spacing(Vec2::new(10.0, 6.0)).show(ui, |ui| {
        ui.label(lang.t("Modell", "Model"));
        let cur = if c.model.is_empty() { lang.t("– wählen –", "– choose –").to_string() } else { name_of(nets, &c.model) };
        egui::ComboBox::from_id_salt(("img_cn_model", salt)).selected_text(cur).width(200.0).show_ui(ui, |ui| {
            for (p, n) in nets {
                ui.selectable_value(&mut c.model, p.clone(), n);
            }
        });
        ui.end_row();
        ui.label(lang.t("Vorverarbeitung", "Preprocess"));
        ui.horizontal(|ui| {
            let canny = matches!(c.preprocess, Preprocess::Canny { .. });
            if ui.selectable_label(!canny, lang.t("keine", "none")).on_hover_text(lang.t("Das Bild ist schon die Steuerkarte (Pose, Tiefe, Kanten …)", "The image already is the control map (pose, depth, edges …)")).clicked() {
                c.preprocess = Preprocess::None;
            }
            if ui.selectable_label(canny, "Canny").on_hover_text(lang.t("Kanten aus einem normalen Bild (eingebaut)", "Edges from a normal image (built in)")).clicked() && !canny {
                c.preprocess = Preprocess::parse("canny").unwrap_or_default();
            }
        });
        ui.end_row();
        if let Preprocess::Canny { low, high } = &mut c.preprocess {
            ui.label(lang.t("Schwellen", "Thresholds"));
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(low).range(0..=255));
                ui.label("–");
                ui.add(egui::DragValue::new(high).range(0..=255));
            });
            ui.end_row();
        }
        ui.label(lang.t("Stärke", "Strength"));
        ui.add(egui::Slider::new(&mut c.strength, 0.0..=2.0).step_by(0.05));
        ui.end_row();
    });
    if nets.is_empty() {
        ui.label(RichText::new(lang.t("Keine ControlNet-Modelle im Ordner models\\controlnet.", "No ControlNet models in the models\\controlnet folder.")).small().color(meta));
    }
    ui.horizontal(|ui| {
        ui.label(lang.t("Steuerbild", "Control image"));
        let shown = if c.image.is_empty() {
            if stage { lang.t("das Bild der Stufe", "the stage's own image") } else { lang.t("keins", "none") }.to_string()
        } else {
            file_name(&c.image)
        };
        ui.add(egui::Label::new(RichText::new(shown).color(meta)).truncate()).on_hover_text(&c.image);
    });
    ui.horizontal(|ui| {
        if ui.small_button(lang.t("Bild wählen …", "Choose image …")).clicked() {
            let start = Path::new(&c.image).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
            if let Some(p) = crate::platform::notify::pick_images(&start).into_iter().next() {
                c.image = p.to_string_lossy().to_string();
            }
        }
        if !c.image.is_empty() && ui.small_button(lang.t("Leeren", "Clear")).clicked() {
            c.image.clear();
        }
    });
    if !c.image.is_empty() {
        let path = PathBuf::from(&c.image);
        if let Some(t) = thumbs.get(ui.ctx(), &format!("cn:{}", c.image), 256, || Src::File(path)) {
            let s = thumbs::fit(t.size_vec2(), Vec2::new(ui.available_width().min(200.0), 120.0), 1.0);
            ui.add(egui::Image::new((t.id(), s)));
        }
    }
}

/// Optionales ControlNet einer Stufe (Haken + Felder).
fn stage_control(ui: &mut Ui, salt: &str, c: &mut Option<Control>, nets: &[(String, String)], thumbs: &mut Thumbs, lang: Lang) {
    let mut on = c.is_some();
    if ui.checkbox(&mut on, lang.t("ControlNet für diese Stufe", "ControlNet for this stage")).changed() {
        *c = on.then(|| Control { model: nets.first().map(|n| n.0.clone()).unwrap_or_default(), ..Default::default() });
    }
    if let Some(c) = c.as_mut() {
        ui.indent(("img_stage_cn", salt), |ui| control_fields(ui, salt, c, nets, true, thumbs, lang));
    }
}

/// Optionaler Text (Haken „eigener …“ + Feld).
fn own_text(ui: &mut Ui, label: &str, v: &mut Option<String>, rows: usize) {
    let mut on = v.is_some();
    if ui.checkbox(&mut on, label).changed() {
        *v = on.then(String::new);
    }
    if let Some(t) = v.as_mut() {
        ui.add(egui::TextEdit::multiline(t).desired_rows(rows).desired_width(f32::INFINITY));
    }
}

fn upscale_fields(ui: &mut Ui, i: usize, u: &mut UpscaleStage, ups: &[(String, String)], input: (u32, u32), lang: Lang) {
    egui::Grid::new(("img_up_grid", i)).num_columns(2).spacing(Vec2::new(10.0, 6.0)).show(ui, |ui| {
        ui.label(lang.t("Modell", "Model"));
        let cur = if u.model.is_empty() { lang.t("nur Lanczos", "Lanczos only").to_string() } else { name_of(ups, &u.model) };
        egui::ComboBox::from_id_salt(("img_up_model", i)).selected_text(cur).width(200.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut u.model, String::new(), lang.t("nur Lanczos", "Lanczos only"));
            for (p, n) in ups {
                ui.selectable_value(&mut u.model, p.clone(), n);
            }
        });
        ui.end_row();
        ui.label(lang.t("Faktor", "Factor"));
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut u.factor).range(1.0..=8.0).speed(0.05).max_decimals(2).suffix(" ×"));
            let (w, h) = chain::scaled(input.0, input.1, u.factor);
            ui.label(RichText::new(format!("{} × {} → {w} × {h}", input.0, input.1)).small().color(meta_col(ui)));
        });
        ui.end_row();
        if !u.model.is_empty() {
            ui.label(lang.t("ESRGAN-Durchläufe", "ESRGAN passes"));
            ui.add(egui::DragValue::new(&mut u.repeats).range(1..=4));
            ui.end_row();
        }
    });
    if ups.is_empty() {
        ui.label(RichText::new(lang.t("Ohne ESRGAN-Modell (Ordner models\\upscale) rechnet Lanczos.", "Without an ESRGAN model (models\\upscale folder) Lanczos does the work.")).small().color(meta_col(ui)));
    }
}

fn hires_fields(ui: &mut Ui, i: usize, h: &mut HiresStage, ckpts: &[(String, String)], nets: &[(String, String)], thumbs: &mut Thumbs, lang: Lang) {
    let same = lang.t("wie der Auftrag", "same as the job");
    egui::Grid::new(("img_hires_grid", i)).num_columns(2).spacing(Vec2::new(10.0, 6.0)).show(ui, |ui| {
        ui.label(lang.t("Modell", "Model"));
        let cur = if h.model.is_empty() { same.to_string() } else { name_of(ckpts, &h.model) };
        egui::ComboBox::from_id_salt(("img_hires_model", i)).selected_text(cur).width(200.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut h.model, String::new(), same);
            for (p, n) in ckpts {
                ui.selectable_value(&mut h.model, p.clone(), n);
            }
        });
        ui.end_row();
        ui.label(lang.t("Stärke", "Strength"));
        ui.add(egui::Slider::new(&mut h.strength, 0.05..=1.0).step_by(0.05));
        ui.end_row();
        ui.label(lang.t("Schritte", "Steps")).on_hover_text(lang.t("0 = wie der Auftrag", "0 = same as the job"));
        ui.add(egui::DragValue::new(&mut h.steps).range(0..=params::MAX_STEPS));
        ui.end_row();
        ui.label("Sampler");
        let cur = h.sampler.clone().unwrap_or_else(|| same.to_string());
        egui::ComboBox::from_id_salt(("img_hires_sampler", i)).selected_text(cur).show_ui(ui, |ui| {
            ui.selectable_value(&mut h.sampler, None, same);
            for s in params::samplers() {
                ui.selectable_value(&mut h.sampler, Some(s.to_string()), s);
            }
        });
        ui.end_row();
        ui.label("CFG");
        ui.horizontal(|ui| {
            let mut own = h.cfg.is_some();
            if ui.checkbox(&mut own, "").on_hover_text(lang.t("Eigener CFG-Wert", "Own CFG value")).changed() {
                h.cfg = own.then_some(5.0);
            }
            match h.cfg.as_mut() {
                Some(c) => {
                    ui.add(egui::DragValue::new(c).range(0.0..=30.0).speed(0.1).max_decimals(1));
                }
                None => {
                    ui.label(RichText::new(same).color(meta_col(ui)));
                }
            }
        });
        ui.end_row();
        ui.label(lang.t("Kachel", "Tile")).on_hover_text(lang.t("0 = automatisch: bis 1536 Pixel ein Stück, sonst Kacheln in der Größe der Modellfamilie", "0 = automatic: one piece up to 1536 pixels, else tiles of the model family's size"));
        ui.add(egui::DragValue::new(&mut h.tile).range(0..=2048).speed(8.0));
        ui.end_row();
        ui.label(lang.t("Überlappung", "Overlap"));
        ui.add(egui::DragValue::new(&mut h.overlap).range(16..=512).speed(4.0).suffix(" px"));
        ui.end_row();
    });
    own_text(ui, lang.t("Eigener Prompt", "Own prompt"), &mut h.prompt, 2);
    stage_control(ui, &format!("hires{i}"), &mut h.control, nets, thumbs, lang);
}

/// `true` = „Bereiche ziehen …“ wurde geklickt.
fn detail_fields(ui: &mut Ui, i: usize, d: &mut DetailStage, nets: &[(String, String)], thumbs: &mut Thumbs, input: (u32, u32), lang: Lang) -> bool {
    let mut open = false;
    ui.horizontal_wrapped(|ui| {
        let n = d.regions.len();
        ui.label(match lang {
            Lang::De => format!("{n} Bereich{} (auf {} × {})", if n == 1 { "" } else { "e" }, input.0, input.1),
            Lang::En => format!("{n} region{} (on {} × {})", if n == 1 { "" } else { "s" }, input.0, input.1),
        });
        if ui.button(lang.t("Bereiche ziehen …", "Draw regions …")).clicked() {
            open = true;
        }
        if n > 0 && ui.small_button(lang.t("Leeren", "Clear")).clicked() {
            d.regions.clear();
        }
    });
    if d.regions.is_empty() {
        ui.label(RichText::new(lang.t("Ohne Bereich ändert die Stufe nichts.", "Without a region the stage changes nothing.")).small().color(meta_col(ui)));
    }
    egui::Grid::new(("img_detail_grid", i)).num_columns(2).spacing(Vec2::new(10.0, 6.0)).show(ui, |ui| {
        ui.label(lang.t("Stärke", "Strength"));
        ui.add(egui::Slider::new(&mut d.strength, 0.05..=1.0).step_by(0.05));
        ui.end_row();
        ui.label(lang.t("Rand", "Padding")).on_hover_text(lang.t("Zusammenhang um den Bereich, den das Modell mit sieht", "Context around the region that the model sees too"));
        ui.add(egui::DragValue::new(&mut d.padding).range(0..=512).suffix(" px"));
        ui.end_row();
        ui.label(lang.t("Weiche Kante", "Soft edge"));
        ui.add(egui::DragValue::new(&mut d.feather).range(0..=256).suffix(" px"));
        ui.end_row();
        ui.label(lang.t("Rechengröße", "Render size")).on_hover_text(lang.t("Längere Seite beim Neumalen; 0 = Standard der Modellfamilie", "Longer side while painting again; 0 = the model family's default"));
        ui.add(egui::DragValue::new(&mut d.size).range(0..=2048).speed(8.0));
        ui.end_row();
        ui.label(lang.t("Schritte", "Steps")).on_hover_text(lang.t("0 = wie der Auftrag", "0 = same as the job"));
        ui.add(egui::DragValue::new(&mut d.steps).range(0..=params::MAX_STEPS));
        ui.end_row();
    });
    own_text(ui, lang.t("Eigener Prompt", "Own prompt"), &mut d.prompt, 2);
    own_text(ui, lang.t("Eigener Negativ-Prompt", "Own negative prompt"), &mut d.negative, 1);
    stage_control(ui, &format!("detail{i}"), &mut d.control, nets, thumbs, lang);
    open
}

/// Was mit einer Stufe passieren soll (nach dem Zeichnen ausgeführt).
enum StageAct {
    Up,
    Down,
    Remove,
    Regions,
}

impl App {
    /// Abschnitt „ControlNet“ für den Auftrag selbst (Text → Bild, Bild → Bild, Inpainting).
    pub(super) fn img_control_section(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let found = self.img.found.clone();
        let nets = files(&found, Category::ControlNet);
        let on = self.img.form.control.is_some();
        let title = if on { format!("ControlNet · {}", lang.t("an", "on")) } else { "ControlNet".to_string() };
        let r = egui::CollapsingHeader::new(title).id_salt("img_cn").default_open(false).show(ui, |ui| {
            ui.label(RichText::new(lang.t("Ein Steuerbild gibt Umriss, Pose oder Tiefe vor. Das Modell lädt mit dem Bildmodell.", "A control image sets outline, pose or depth. The model loads together with the image model.")).small().color(meta_col(ui)));
            let mut use_it = on;
            if ui.checkbox(&mut use_it, lang.t("ControlNet verwenden", "Use ControlNet")).changed() {
                self.img.form.control = use_it.then(|| Control { model: nets.first().map(|n| n.0.clone()).unwrap_or_default(), ..Default::default() });
            }
            let img = &mut self.img;
            if let Some(c) = img.form.control.as_mut() {
                control_fields(ui, "job", c, &nets, false, &mut img.thumbs, lang);
            }
        });
        tutorial::spot_rect(ui, Spot::LocalAiControlNet, r.header_response.rect);
    }

    /// Text-Encoder (unter „Erweitert“): nur für Flux/SD3-Dateien ohne eigene, für Z-Image, FLUX.2, Chroma und Qwen Image
    /// bzw. wenn schon welche gewählt sind.
    pub(super) fn img_encoder_rows(&mut self, ui: &mut Ui, fam: Family) {
        let lang = self.settings.language;
        let meta = meta_col(ui);
        let needed = encoders::needed(fam);
        let chosen = !self.img.form.encoders.is_empty();
        if needed.is_empty() && !chosen {
            return;
        }
        let info = scan::info_now(Path::new(&self.img.form.model)).and_then(|r| r.ok());
        ui.add_space(S1);
        ui.label(RichText::new(lang.t("Text-Encoder", "Text encoders")).strong());
        if info.as_ref().is_some_and(|i| i.complete) && !chosen {
            ui.label(RichText::new(lang.t("Das Modell enthält seine Text-Encoder.", "The model contains its text encoders.")).small().color(meta));
            return;
        }
        let found = self.img.found.clone();
        let encs = files(&found, Category::TextEncoder);
        let kind_of = |p: &Path| scan::info_now(p).and_then(|r| r.ok()).and_then(|i| i.encoder);
        let picked = encoders::pick(fam, &self.img.form.encoders, &found, &kind_of);
        let list: Vec<Encoder> = if needed.is_empty() { vec![Encoder::ClipL, Encoder::ClipG, Encoder::T5xxl, Encoder::Llm] } else { needed.to_vec() };
        egui::Grid::new("img_enc_grid").num_columns(2).spacing(Vec2::new(10.0, 6.0)).show(ui, |ui| {
            for e in list {
                ui.label(e.as_str());
                let auto = match picked.iter().find(|(x, _)| *x == e) {
                    Some((_, p)) => format!("{} {}", lang.t("automatisch:", "automatic:"), file_name(&p.to_string_lossy())),
                    None => lang.t("automatisch – fehlt", "automatic – missing").to_string(),
                };
                let enc = &mut self.img.form.encoders;
                let slot = match e {
                    Encoder::ClipL => &mut enc.clip_l,
                    Encoder::ClipG => &mut enc.clip_g,
                    Encoder::T5xxl => &mut enc.t5xxl,
                    Encoder::Llm => &mut enc.llm,
                };
                let cur = if slot.is_empty() { auto.clone() } else { name_of(&encs, slot) };
                egui::ComboBox::from_id_salt(("img_enc", e.as_str())).selected_text(cur).width(220.0).show_ui(ui, |ui| {
                    ui.selectable_value(slot, String::new(), auto.as_str());
                    for (p, n) in &encs {
                        ui.selectable_value(slot, p.clone(), n);
                    }
                });
                ui.end_row();
            }
        });
        let miss = encoders::missing(fam, &picked);
        if !miss.is_empty() {
            ui.label(RichText::new(encoders::missing_text(fam, &miss, lang)).small().color(style::ui().warning));
        }
    }

    fn chain_templates(&mut self) -> &mut Templates {
        if self.img.chain.templates.is_none() {
            match Templates::load(&self.dir) {
                Ok(t) => self.img.chain.templates = Some(t),
                Err(e) => {
                    self.img.chain.load_error = Some(e);
                    self.img.chain.templates = Some(Templates::default());
                }
            }
        }
        self.img.chain.templates.get_or_insert_with(Templates::default)
    }

    fn chain_save_templates(&mut self) {
        let lang = self.settings.language;
        if self.img.chain.load_error.is_some() {
            // Eine unlesbare (z. B. neuere) Datei nie überschreiben.
            self.img.chain.notice = Some((lang.t("chain-templates.json ist nicht lesbar – Vorlagen werden nicht gespeichert.", "chain-templates.json cannot be read – templates are not saved.").into(), true));
            return;
        }
        let dir = self.dir.clone();
        if let Err(e) = self.chain_templates().save(&dir) {
            self.img.chain.notice = Some((format!("{} {e}", lang.t("Vorlagen nicht gespeichert:", "Templates not saved:")), true));
        }
    }

    /// Vorlagen für App-Befehle von Agenten (#527): `Err` = `chain-templates.json` ist nicht lesbar (z. B. eine neuere
    /// Version) – dann ändert und speichert niemand etwas.
    pub(super) fn chain_templates_checked(&mut self) -> Result<&mut Templates, String> {
        self.chain_templates();
        if let Some(e) = self.img.chain.load_error.clone() {
            return Err(e);
        }
        Ok(self.img.chain.templates.get_or_insert_with(Templates::default))
    }

    /// Vorlagen speichern (App-Befehle, #527); `Err` mit dem Grund. Eine unlesbare Datei wird nie überschrieben.
    pub(super) fn chain_templates_store(&mut self) -> Result<(), String> {
        if let Some(e) = self.img.chain.load_error.clone() {
            return Err(e);
        }
        let dir = self.dir.clone();
        self.chain_templates().save(&dir)
    }

    /// Eine Vorlage wurde umbenannt: das Feld „Als Vorlage speichern“ zeigt sie unter dem neuen Namen.
    pub(super) fn chain_template_renamed(&mut self, old: &str, new: &str) {
        if self.img.chain.save_name.trim().eq_ignore_ascii_case(old) {
            self.img.chain.save_name = new.to_string();
        }
    }

    /// Abschnitt „Stufen nach dem Erzeugen“ (Kette).
    pub(super) fn img_chain_section(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let n = self.img.form.chain.as_ref().map_or(0, |c| c.stages.len());
        let base = lang.t("Stufen nach dem Erzeugen", "Stages after generating");
        let title = if n > 0 { format!("{base} ({n})") } else { base.to_string() };
        let r = egui::CollapsingHeader::new(title).id_salt("img_chain").default_open(false).show(ui, |ui| self.img_chain_body(ui));
        tutorial::spot_rect(ui, Spot::LocalAiImageChain, r.header_response.rect);
    }

    fn img_chain_body(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        ui.label(RichText::new(lang.t("Jedes Bild läuft der Reihe nach durch die eingeschalteten Stufen; in die Galerie kommt nur das Ergebnis.", "Each image runs through the switched-on stages in order; only the result goes to the gallery.")).small().color(meta_col(ui)));
        self.img_chain_templates_row(ui);
        let found = self.img.found.clone();
        let ups = files(&found, Category::Upscale);
        let ckpts: Vec<(String, String)> = found.checkpoints().iter().filter(|f| f.usable()).map(|f| (f.path.to_string_lossy().to_string(), f.name())).collect();
        let nets = files(&found, Category::ControlNet);
        let errs: Vec<ChainError> = self.img.errors.iter().filter_map(|e| if let ParamError::Chain(c) = e { Some(c.clone()) } else { None }).collect();
        let (w0, h0) = (self.img.form.width, self.img.form.height);
        let mut act: Option<(usize, StageAct)> = None;
        let img = &mut self.img;
        let chain = img.form.chain.get_or_insert_with(Chain::default);
        let total = chain.stages.len();
        for i in 0..total {
            let input = stage_input_size(chain, i, w0, h0);
            egui::Frame::group(ui.style()).inner_margin(Margin::same(8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let s = &mut chain.stages[i];
                    let mut en = s.enabled();
                    if ui.checkbox(&mut en, "").on_hover_text(lang.t("Stufe an/aus", "Stage on/off")).changed() {
                        set_enabled(s, en);
                    }
                    ui.label(RichText::new(format!("{}. {}", i + 1, stage_title(s, lang))).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("✕").on_hover_text(lang.t("Stufe entfernen", "Remove stage")).clicked() {
                            act = Some((i, StageAct::Remove));
                        }
                        if ui.add_enabled(i + 1 < total, egui::Button::new("↓").small()).on_hover_text(lang.t("Nach unten", "Move down")).clicked() {
                            act = Some((i, StageAct::Down));
                        }
                        if ui.add_enabled(i > 0, egui::Button::new("↑").small()).on_hover_text(lang.t("Nach oben", "Move up")).clicked() {
                            act = Some((i, StageAct::Up));
                        }
                    });
                });
                match &mut chain.stages[i] {
                    Stage::Upscale(u) => upscale_fields(ui, i, u, &ups, input, lang),
                    Stage::Hires(h) => hires_fields(ui, i, h, &ckpts, &nets, &mut img.thumbs, lang),
                    Stage::Detail(d) => {
                        if detail_fields(ui, i, d, &nets, &mut img.thumbs, input, lang) {
                            act = Some((i, StageAct::Regions));
                        }
                    }
                }
                for e in errs.iter().filter(|e| e.stage() == i + 1) {
                    ui.label(RichText::new(e.text(lang)).small().color(style::ui().error));
                }
            });
            ui.add_space(4.0);
        }
        for e in errs.iter().filter(|e| e.stage() == 0) {
            ui.label(RichText::new(e.text(lang)).small().color(style::ui().error));
        }
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(total < chain::MAX_STAGES, |ui| {
                ui.menu_button(lang.t("＋ Stufe ▾", "＋ Stage ▾"), |ui| {
                    if ui.button(lang.t("Hochskalieren", "Upscale")).clicked() {
                        chain.stages.push(Stage::Upscale(UpscaleStage { model: ups.first().map(|u| u.0.clone()).unwrap_or_default(), ..Default::default() }));
                        ui.close();
                    }
                    if ui.button(lang.t("Hires-Durchgang", "Hires pass")).clicked() {
                        chain.stages.push(Stage::Hires(HiresStage::default()));
                        ui.close();
                    }
                    if ui.button(lang.t("Details nachbessern", "Detail fix")).clicked() {
                        chain.stages.push(Stage::Detail(DetailStage::default()));
                        ui.close();
                    }
                });
            });
            if chain.is_active() {
                let (w, h) = chain.output_size(w0, h0);
                ui.label(RichText::new(format!("{} {w} × {h}", lang.t("Ergebnis:", "Result:"))).small().color(meta_col(ui)));
            }
        });
        match act {
            Some((i, StageAct::Up)) if i > 0 => chain.stages.swap(i, i - 1),
            Some((i, StageAct::Down)) if i + 1 < chain.stages.len() => chain.stages.swap(i, i + 1),
            Some((i, StageAct::Remove)) if i < chain.stages.len() => {
                chain.stages.remove(i);
            }
            _ => {}
        }
        if chain.stages.is_empty() {
            img.form.chain = None;
        }
        if let Some((i, StageAct::Regions)) = act {
            self.img_open_regions(i);
        }
    }

    /// Vorlagen: anwenden, speichern, löschen, importieren, exportieren.
    fn img_chain_templates_row(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let names: Vec<String> = self.chain_templates().templates.iter().map(|t| t.name.clone()).collect();
        let has_chain = self.img.form.chain.as_ref().is_some_and(|c| !c.stages.is_empty());
        enum Do {
            Apply(String),
            Save(String),
            Delete(String),
            Import,
            Export,
        }
        let mut todo: Option<Do> = None;
        ui.horizontal_wrapped(|ui| {
            ui.menu_button(lang.t("Vorlage ▾", "Template ▾"), |ui| {
                ui.set_min_width(240.0);
                if names.is_empty() {
                    ui.label(RichText::new(lang.t("Noch keine Vorlagen.", "No templates yet.")).color(meta_col(ui)));
                }
                for n in &names {
                    if ui.button(n).on_hover_text(lang.t("Kette übernehmen", "Use this chain")).clicked() {
                        todo = Some(Do::Apply(n.clone()));
                        ui.close();
                    }
                }
                ui.separator();
                ui.label(RichText::new(lang.t("Als Vorlage speichern", "Save as template")).small().color(meta_col(ui)));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.img.chain.save_name).hint_text(lang.t("Name", "Name")).desired_width(150.0));
                    let ok = has_chain && !self.img.chain.save_name.trim().is_empty();
                    if ui.add_enabled(ok, egui::Button::new(lang.t("Speichern", "Save"))).clicked() {
                        todo = Some(Do::Save(self.img.chain.save_name.trim().to_string()));
                        ui.close();
                    }
                });
                ui.separator();
                if ui.button(lang.t("Importieren …", "Import …")).clicked() {
                    todo = Some(Do::Import);
                    ui.close();
                }
                if ui.add_enabled(has_chain, egui::Button::new(lang.t("Exportieren …", "Export …"))).clicked() {
                    todo = Some(Do::Export);
                    ui.close();
                }
                if !names.is_empty() {
                    ui.menu_button(lang.t("Löschen", "Delete"), |ui| {
                        for n in &names {
                            if ui.button(n).clicked() {
                                todo = Some(Do::Delete(n.clone()));
                                ui.close();
                            }
                        }
                    });
                }
            });
        });
        if let Some(e) = self.img.chain.load_error.clone() {
            ui.label(RichText::new(format!("chain-templates.json: {e}")).small().color(style::ui().error));
        }
        match todo {
            Some(Do::Apply(n)) => {
                let c = self.chain_templates().get(&n).map(|t| t.chain.clone());
                if let Some(c) = c {
                    self.img.form.chain = Some(c);
                    self.img.chain.save_name = n;
                    self.img.errors.retain(|e| !matches!(e, ParamError::Chain(_)));
                }
            }
            Some(Do::Save(n)) => {
                let Some(chain) = self.img.form.chain.clone() else { return };
                let r = self.chain_templates().put(Template { name: n.clone(), chain });
                match r {
                    Ok(()) => {
                        self.chain_save_templates();
                        if self.img.chain.notice.is_none() {
                            self.img.chain.notice = Some((format!("{} {n}", lang.t("Vorlage gespeichert:", "Template saved:")), false));
                        }
                    }
                    Err(e) => self.img.chain.notice = Some((e, true)),
                }
            }
            Some(Do::Delete(n)) => {
                if self.chain_templates().remove(&n) {
                    self.chain_save_templates();
                }
            }
            Some(Do::Import) => {
                let Some(p) = crate::platform::notify::pick_json("") else { return };
                let r = std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|t| chain::import(&t));
                match r {
                    Ok(t) => {
                        let name = t.name.clone();
                        self.img.form.chain = Some(t.chain.clone());
                        self.img.chain.save_name = name.clone();
                        match self.chain_templates().put(t) {
                            Ok(()) => {
                                self.chain_save_templates();
                                if self.img.chain.notice.is_none() {
                                    self.img.chain.notice = Some((format!("{} {name}", lang.t("Vorlage importiert:", "Template imported:")), false));
                                }
                            }
                            Err(e) => self.img.chain.notice = Some((e, true)),
                        }
                    }
                    Err(e) => self.img.chain.notice = Some((format!("{} {e}", lang.t("Import fehlgeschlagen:", "Import failed:")), true)),
                }
            }
            Some(Do::Export) => {
                let Some(chain) = self.img.form.chain.clone() else { return };
                let name = if self.img.chain.save_name.trim().is_empty() { "chain".to_string() } else { self.img.chain.save_name.trim().to_string() };
                let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
                let Some(p) = crate::platform::notify::save_json(&format!("{safe}.json")) else { return };
                let text = chain::export(&Template { name, chain });
                self.img.chain.notice = Some(match std::fs::write(&p, text) {
                    Ok(()) => (format!("{} {}", lang.t("Exportiert:", "Exported:"), p.display()), false),
                    Err(e) => (format!("{} {e}", lang.t("Export fehlgeschlagen:", "Export failed:")), true),
                });
            }
            None => {}
        }
        if let Some((t, err)) = self.img.chain.notice.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(t).small().color(if err { style::ui().error } else { meta_col(ui) }));
                if ui.small_button("✕").clicked() {
                    self.img.chain.notice = None;
                }
            });
        }
    }

    /// Bild zur Orientierung beim Ziehen der Bereiche: das Eingabebild (Bild → Bild, Inpainting), sonst das zuletzt
    /// erzeugte eigene Bild.
    fn img_reference_image(&mut self) -> Option<PathBuf> {
        if matches!(self.img.form.mode, Mode::Img2img | Mode::Inpaint) && !self.img.form.init_image.is_empty() {
            return Some(PathBuf::from(&self.img.form.init_image));
        }
        let id = crate::imagegen::runner::runner().view().done.iter().rev().find(|j| j.state == State::Done && j.origin.is_user()).and_then(|j| j.images.first().cloned())?;
        let g = self.img_gallery()?;
        let img = g.get(&id)?;
        Some(g.path_of(&img))
    }

    fn img_open_regions(&mut self, stage: usize) {
        let (w0, h0) = (self.img.form.width, self.img.form.height);
        let Some(chain) = self.img.form.chain.as_ref() else { return };
        let Some(Stage::Detail(d)) = chain.stages.get(stage) else { return };
        let regions = d.regions.clone();
        let (w, h) = stage_input_size(chain, stage, w0, h0);
        let image = self.img_reference_image();
        self.img.chain.regions = Some(RegionEdit { stage, image, size: [w, h], regions, drag: None });
    }

    /// Fenster „Bereiche ziehen“ (Detail-Stufe): Rechtecke mit der Maus ziehen, ✕ entfernt einen.
    pub(super) fn img_regions_window(&mut self, ctx: &egui::Context) {
        let lang = self.settings.language;
        let Some(image) = self.img.chain.regions.as_ref().map(|r| r.image.clone()) else { return };
        let tex = image.and_then(|p| {
            let key = format!("reg:{}", p.display());
            self.img.thumbs.get(ctx, &key, 1024, || Src::File(p))
        });
        let (mut apply, mut close) = (false, false);
        let Some(ed) = self.img.chain.regions.as_mut() else { return };
        let m = egui::Modal::new(Id::new("img_regions_modal")).show(ctx, |ui| {
            ui.set_max_width(760.0);
            ui.label(RichText::new(lang.t("Bereiche ziehen", "Draw regions")).size(16.0).strong());
            ui.label(RichText::new(match lang {
                Lang::De => format!("Ziehe Rechtecke um Gesichter oder Details. Jeder Bereich wird größer neu gemalt und weich zurückgesetzt. Die Bereiche gelten auf dem Eingangsbild der Stufe ({} × {}).", ed.size[0], ed.size[1]),
                Lang::En => format!("Drag rectangles around faces or details. Each region is painted again larger and pasted back softly. The regions apply to the stage's input image ({} × {}).", ed.size[0], ed.size[1]),
            }).small().color(meta_col(ui)));
            if ed.image.is_none() {
                ui.label(RichText::new(lang.t("Noch kein Bild zur Orientierung – erzeuge erst eins oder wähle ein Eingabebild.", "No image to orient by yet – generate one first or choose an input image.")).small().color(meta_col(ui)));
            }
            let img_size = Vec2::new(ed.size[0].max(1) as f32, ed.size[1].max(1) as f32);
            let shown = thumbs::fit(img_size, Vec2::new(720.0, 520.0), 4.0);
            let (rect, resp) = ui.allocate_exact_size(shown, Sense::drag());
            let p = ui.painter_at(rect);
            match &tex {
                Some(t) => {
                    p.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                None => {
                    p.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
                }
            }
            let scale = rect.width() / img_size.x;
            let to_img = |q: Pos2| Pos2::new(((q.x - rect.min.x) / scale).clamp(0.0, img_size.x), ((q.y - rect.min.y) / scale).clamp(0.0, img_size.y));
            let to_scr = |r: &Region| Rect::from_min_size(rect.min + Vec2::new(r.x as f32, r.y as f32) * scale, Vec2::new(r.w as f32, r.h as f32) * scale);
            if resp.drag_started() {
                if let Some(q) = resp.interact_pointer_pos() {
                    let a = to_img(q);
                    ed.drag = Some((a, a));
                }
            } else if resp.dragged() {
                if let (Some(q), Some(d)) = (resp.interact_pointer_pos(), ed.drag.as_mut()) {
                    d.1 = to_img(q);
                }
            }
            if resp.drag_stopped() {
                if let Some((a, b)) = ed.drag.take() {
                    if let Some(r) = region_from(a, b, ed.size).filter(|_| ed.regions.len() < chain::MAX_REGIONS) {
                        ed.regions.push(r);
                    }
                }
            }
            let accent = style::accent();
            for (k, r) in ed.regions.iter().enumerate() {
                let s = to_scr(r);
                p.rect_stroke(s, 2.0, egui::Stroke::new(2.0_f32, accent), egui::StrokeKind::Inside);
                p.text(s.min + Vec2::new(4.0, 2.0), egui::Align2::LEFT_TOP, (k + 1).to_string(), FontId::proportional(13.0), accent);
            }
            if let Some((a, b)) = ed.drag {
                let s = Rect::from_two_pos(rect.min + a.to_vec2() * scale, rect.min + b.to_vec2() * scale);
                p.rect_stroke(s, 2.0, egui::Stroke::new(1.5_f32, Color32::WHITE), egui::StrokeKind::Inside);
            }
            ui.add_space(S1);
            let mut remove = None;
            ui.horizontal_wrapped(|ui| {
                for (k, r) in ed.regions.iter().enumerate() {
                    ui.label(RichText::new(format!("{}: {}, {} · {} × {}", k + 1, r.x, r.y, r.w, r.h)).small());
                    if ui.small_button("✕").on_hover_text(lang.t("Bereich entfernen", "Remove region")).clicked() {
                        remove = Some(k);
                    }
                    ui.add_space(S1);
                }
            });
            if let Some(k) = remove {
                ed.regions.remove(k);
            }
            if ed.regions.len() >= chain::MAX_REGIONS {
                ui.label(RichText::new(match lang {
                    Lang::De => format!("Höchstens {} Bereiche.", chain::MAX_REGIONS),
                    Lang::En => format!("At most {} regions.", chain::MAX_REGIONS),
                }).small().color(style::ui().warning));
            }
            ui.add_space(S2);
            ui.horizontal(|ui| {
                if primary_button(ui, lang.t("Übernehmen", "Apply"), true).clicked() {
                    apply = true;
                }
                if ui.button(lang.t("Alle entfernen", "Remove all")).clicked() {
                    ed.regions.clear();
                }
                if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                    close = true;
                }
            });
        });
        if m.should_close() {
            close = true;
        }
        if apply {
            if let Some(ed) = self.img.chain.regions.take() {
                if let Some(Stage::Detail(d)) = self.img.form.chain.as_mut().and_then(|c| c.stages.get_mut(ed.stage)) {
                    d.regions = ed.regions;
                }
            }
        } else if close {
            self.img.chain.regions = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_progress_reads_well_in_both_languages() {
        assert_eq!(chain_stage_label("chain 2/3 hires (1/4)", Lang::En).as_deref(), Some("Stage 2/3: Hires pass (1/4)"));
        assert_eq!(chain_stage_label("chain 1/1 upscale", Lang::De).as_deref(), Some("Stufe 1/1: Hochskalieren"));
        assert_eq!(chain_stage_label("chain 3/3 detail (2/2)", Lang::De).as_deref(), Some("Stufe 3/3: Details nachbessern (2/2)"));
        assert!(chain_stage_label("sampling", Lang::En).is_none());
        assert!(chain_stage_label("chain 1/2 other", Lang::En).is_none());
    }

    #[test]
    fn stage_inputs_follow_the_upscales_before_them() {
        let c = Chain { stages: vec![Stage::Upscale(UpscaleStage { factor: 2.0, ..Default::default() }), Stage::Detail(DetailStage::default()), Stage::Upscale(UpscaleStage { factor: 1.5, enabled: false, ..Default::default() }), Stage::Hires(HiresStage::default())] };
        assert_eq!(stage_input_size(&c, 0, 512, 768), (512, 768));
        assert_eq!(stage_input_size(&c, 1, 512, 768), (1024, 1536));
        assert_eq!(stage_input_size(&c, 3, 512, 768), (1024, 1536), "ausgeschaltete Stufen zählen nicht");
        assert_eq!(stage_input_size(&c, 99, 512, 768), (1024, 1536));
    }

    #[test]
    fn drawn_regions_are_clamped_ordered_and_not_too_small() {
        let size = [512, 512];
        assert_eq!(region_from(Pos2::new(100.0, 200.0), Pos2::new(40.0, 120.0), size), Some(Region { x: 40, y: 120, w: 60, h: 80 }));
        assert_eq!(region_from(Pos2::new(500.0, 500.0), Pos2::new(600.0, 700.0), size), Some(Region { x: 500, y: 500, w: 12, h: 12 }));
        assert_eq!(region_from(Pos2::new(10.0, 10.0), Pos2::new(14.0, 80.0), size), None, "zu schmal");
        assert_eq!(region_from(Pos2::new(-5.0, -5.0), Pos2::new(20.0, 20.0), size), Some(Region { x: 0, y: 0, w: 20, h: 20 }));
    }

    #[test]
    fn every_stage_has_a_title_in_both_languages() {
        for s in [Stage::Upscale(Default::default()), Stage::Hires(Default::default()), Stage::Detail(Default::default())] {
            assert_ne!(stage_title(&s, Lang::De), stage_title(&s, Lang::En));
        }
    }
}
