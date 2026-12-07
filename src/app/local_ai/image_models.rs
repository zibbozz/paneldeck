//! Bildmodelle in Local AI → Modelle (#482 Entscheidungen 11, 12; #483): eigene Gruppe „Bildmodelle“ unter den
//! Servern, Filter „Bild“, rechts Familie, Art, Format, Größe, Pfad, „In Bilder verwenden“, „Jetzt entladen“ und
//! „In GGUF umwandeln“ (sd-cli, Platzbedarf vorher). Dazu die Einstellungsseite Modelle › Bilderzeugung.
//! Ab 3.11.0 (#484) stehen auch Text-Encoder und ControlNets in der Liste; die Einstellungsseite hat den Schalter
//! „Agenten dürfen Bilder erzeugen“ (`image_gen.agents`, Standard aus).

use super::images::{family_of, Convert};
use super::*;
use crate::imagegen::cli::{self, Quant};
use crate::imagegen::layout::Category;
use crate::imagegen::scan::ModelFile;
use crate::imagegen::settings::{Build, IDLE_DEFAULT, IDLE_MAX, MAX_EXTRA_DIRS};
use crate::imagegen::{program, server};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

/// Kennung der Gruppe „Bildmodelle“ in der Auswahl der Ansicht (`LocalAiUi::model` = (IMAGE_SERVER, Pfad)).
pub(crate) const IMAGE_SERVER: &str = "\u{1}imagegen";

/// Arten, die als Bildmodelle in der Liste stehen (die Sprachmodelle im Ordner `llm` nicht).
const LISTED: [Category; 7] = [Category::Checkpoint, Category::Lora, Category::Vae, Category::Upscale, Category::Embedding, Category::TextEncoder, Category::ControlNet];

pub(crate) fn category_label(c: Category, lang: Lang) -> &'static str {
    match c {
        Category::Checkpoint => lang.t("Bildmodell", "Image model"),
        Category::Lora => "LoRA",
        Category::Vae => "VAE",
        Category::Upscale => lang.t("Hochskalierer", "Upscaler"),
        Category::Embedding => "Embedding",
        Category::Llm => lang.t("Sprachmodell", "Language model"),
        Category::TextEncoder => lang.t("Text-Encoder", "Text encoder"),
        Category::ControlNet => "ControlNet",
        Category::Detect => lang.t("Erkennung", "Detection"),
    }
}

/// Passt das Bildmodell zu Filter und Suche? `loaded`: ein sd-server hat es gerade geladen.
pub(crate) fn image_shown(filter: ModelFilter, query: &str, f: &ModelFile, loaded: bool) -> bool {
    let q = query.trim().to_lowercase();
    if !q.is_empty() && !f.name().to_lowercase().contains(&q) && !f.rel.to_lowercase().contains(&q) {
        return false;
    }
    LISTED.contains(&f.category)
        && match filter {
            ModelFilter::All | ModelFilter::Image => true,
            ModelFilter::Loaded => loaded,
            ModelFilter::Language | ModelFilter::Embedding => false,
        }
}

/// Lädt ein sd-server gerade diese Datei?
fn is_loaded(path: &Path) -> bool {
    server::manager().loaded_spec().is_some_and(|s| crate::launch::norm_path(&s.model.display().to_string()) == crate::launch::norm_path(&path.display().to_string()))
}

impl App {
    /// Gruppe „Bildmodelle“ in der Modellliste; `true`, wenn etwas gezeigt wurde.
    pub(super) fn image_model_rows(&mut self, ui: &mut Ui, pick: &mut Option<(String, String)>) -> bool {
        let lang = self.settings.language;
        let found = self.img.found.clone();
        let filter = self.local_ai.model_filter;
        let query = self.local_ai.model_query.clone();
        let files: Vec<&ModelFile> = found.files.iter().filter(|f| image_shown(filter, &query, f, is_loaded(&f.path))).collect();
        if files.is_empty() {
            if filter == ModelFilter::Image {
                let root = self.settings.image_gen.models_root(&self.dir);
                ui.add_space(S3);
                ui.label(RichText::new(match lang {
                    Lang::De => format!("Noch keine Bildmodelle. Lege Dateien in {} (checkpoints, loras, vae, upscale, embeddings, text_encoders, controlnet). Paneldeck lädt nichts herunter.", root.display()),
                    Lang::En => format!("No image models yet. Put files into {} (checkpoints, loras, vae, upscale, embeddings, text_encoders, controlnet). Paneldeck downloads nothing.", root.display()),
                }).small().color(meta_col(ui)));
                if ui.small_button(lang.t("Ordner öffnen", "Open folder")).clicked() {
                    let _ = crate::imagegen::layout::ensure(&root);
                    crate::platform::open::folder(&root);
                }
                return true;
            }
            return false;
        }
        ui.add_space(S1);
        ui.label(RichText::new(format!("{} · stable-diffusion.cpp", lang.t("BILDMODELLE", "IMAGE MODELS"))).small().color(meta_col(ui)));
        for c in LISTED {
            for f in files.iter().filter(|f| f.category == c) {
                let path = f.path.to_string_lossy().to_string();
                let mut meta = vec![category_label(f.category, lang).to_string()];
                if f.category == Category::Checkpoint {
                    let fam = family_of(&path);
                    if fam != crate::imagegen::meta::Family::Unknown {
                        meta.push(fam.label().to_string());
                    }
                }
                if let Some(fm) = f.format {
                    meta.push(fm.as_str().to_string());
                }
                meta.push(crate::llm::llamacpp::memory::gb(f.size, lang));
                // In der Zeile nur das kurze Wort (die volle Begründung ragte links aus der Liste über den Namen, Klicktest
                // 3.10.0); die Erklärung steht in der Detailspalte.
                let status = if f.refused.is_some() {
                    Some((lang.t("abgelehnt", "refused"), style::ui().error))
                } else if is_loaded(&f.path) {
                    Some((lang.t("geladen", "loaded"), style::ui().success))
                } else {
                    None
                };
                let sel = self.local_ai.model.as_ref().is_some_and(|(a, b)| a == IMAGE_SERVER && *b == path);
                let icon = match f.category {
                    Category::Checkpoint => "image",
                    Category::Upscale => "maximize",
                    Category::ControlNet => "scan-line",
                    Category::TextEncoder => "type",
                    _ => "layers",
                };
                if list_row(ui, ("ai_img_model", path.as_str()), sel, icon, &f.name(), &meta.join(" · "), status, false).clicked() {
                    *pick = Some((IMAGE_SERVER.to_string(), path.clone()));
                }
            }
        }
        true
    }

    /// Rechte Spalte für ein Bildmodell.
    pub(super) fn image_model_detail(&mut self, ui: &mut Ui, path: &str) {
        let lang = self.settings.language;
        let meta = meta_col(ui);
        let found = self.img.found.clone();
        let Some(f) = found.find(Path::new(path)).cloned() else {
            ui.label(RichText::new(lang.t("Die Datei ist nicht mehr da.", "The file is gone.")).color(meta));
            return;
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(f.name()).size(17.0).strong());
            ui.label(RichText::new(category_label(f.category, lang)).small().color(meta));
        });
        ui.add_space(S1);
        let info = crate::imagegen::scan::info_now(&f.path);
        egui::Grid::new("img_model_facts").num_columns(2).spacing(Vec2::new(12.0, 4.0)).show(ui, |ui| {
            let mut row = |k: &str, v: String| {
                ui.label(RichText::new(k).small().color(meta));
                ui.add(egui::Label::new(RichText::new(v).small()).selectable(true));
                ui.end_row();
            };
            row(lang.t("Datei", "File"), f.path.display().to_string());
            row(lang.t("Größe", "Size"), crate::llm::llamacpp::memory::gb(f.size, lang));
            row(lang.t("Format", "Format"), f.format.map(|x| x.as_str().to_string()).unwrap_or_else(|| "–".into()));
            match &info {
                Some(Ok(i)) => {
                    row(lang.t("Familie", "Family"), i.family.label().to_string());
                    row(lang.t("Art", "Kind"), i.kind.as_str().to_string());
                    if let Some(d) = &i.dtype {
                        row(lang.t("Datentyp", "Data type"), d.clone());
                    }
                    if f.category == Category::Checkpoint {
                        row(lang.t("Vollständig", "Complete"), if i.complete { lang.t("ja (Text-Encoder und VAE enthalten)", "yes (text encoder and VAE inside)") } else { lang.t("nein (nur das Diffusionsmodell)", "no (diffusion model only)") }.to_string());
                    }
                }
                Some(Err(e)) => row(lang.t("Kopf", "Header"), e.text(lang)),
                None => row(lang.t("Kopf", "Header"), lang.t("wird gelesen …", "reading …").to_string()),
            }
        });
        if info.is_none() {
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
        if let Some(r) = &f.refused {
            ui.add_space(S2);
            ui.label(RichText::new(r.text(lang)).color(style::ui().error));
            ui.label(RichText::new(lang.t(
                "Paneldeck lädt keine Pickle-Dateien (.ckpt, .pt, .pth, .bin): Sie können beim Laden Code ausführen. Nimm die .safetensors- oder .gguf-Fassung des Modells.",
                "Paneldeck does not load pickle files (.ckpt, .pt, .pth, .bin): they can run code while loading. Use the .safetensors or .gguf version of the model.",
            )).small().color(meta));
            if f.root == 0 && f.category == Category::Embedding {
                ui.label(RichText::new(lang.t(
                    "Solange sie im Ordner embeddings liegt, bekommt sd-server diesen Ordner gar nicht – Embeddings per Name sind dann aus.",
                    "As long as it lies in the embeddings folder, sd-server does not get this folder at all – embeddings by name are off then.",
                )).small().color(style::ui().warning));
            }
            return;
        }
        ui.add_space(S2);
        ui.horizontal_wrapped(|ui| {
            if f.category == Category::Checkpoint && primary_button(ui, lang.t("In Bilder verwenden", "Use in Images"), f.usable()).clicked() {
                self.img_pick_model(path.to_string());
                self.local_ai.view = View::Images;
                self.local_ai.detail = false;
            }
            if f.category == Category::Upscale && ui.button(lang.t("Zum Hochskalieren verwenden", "Use for upscaling")).clicked() {
                self.img.form.mode = crate::imagegen::params::Mode::Upscale;
                self.img.form.upscaler = path.to_string();
                self.local_ai.view = View::Images;
                self.local_ai.detail = false;
            }
            // ControlNet (#484): für den nächsten Auftrag wählen (Steuerbild wählt der Nutzer in „Bilder“).
            if f.category == Category::ControlNet && ui.button(lang.t("Als ControlNet verwenden", "Use as ControlNet")).clicked() {
                let c = self.img.form.control.get_or_insert_with(Default::default);
                c.model = path.to_string();
                if self.img.form.mode == crate::imagegen::params::Mode::Upscale {
                    self.img.form.mode = crate::imagegen::params::Mode::Txt2img;
                }
                self.local_ai.view = View::Images;
                self.local_ai.detail = false;
            }
            if is_loaded(&f.path) && ui.button(lang.t("Jetzt entladen", "Unload now")).clicked() {
                server::manager().unload_now(crate::llm::llamacpp::manager::StopReason::User);
            }
            if ui.button(lang.t("Im Ordner zeigen", "Show in folder")).clicked() {
                crate::platform::open::show_in_file_manager(&f.path.to_string_lossy(), false);
            }
        });
        // In GGUF umwandeln (nur safetensors-Checkpoints): weniger Speicher, schnelleres Laden.
        let is_st = f.format.is_some_and(|x| x.as_str().eq_ignore_ascii_case("safetensors"));
        if f.category == Category::Checkpoint && is_st {
            ui.add_space(S3);
            ui.label(RichText::new(lang.t("In GGUF umwandeln", "Convert to GGUF")).strong());
            ui.label(RichText::new(lang.t("sd-cli schreibt eine kleinere .gguf-Datei neben das Original; das Original bleibt.", "sd-cli writes a smaller .gguf file next to the original; the original stays.")).small().color(meta));
            ui.horizontal(|ui| {
                for q in Quant::ALL {
                    ui.selectable_value(&mut self.img.convert_quant, q, q.label(lang));
                }
            });
            let q = self.img.convert_quant;
            let dtype = info.as_ref().and_then(|r| r.as_ref().ok()).and_then(|i| i.dtype.clone());
            let (need, free) = cli::convert_space(&f.path, dtype.as_deref(), q);
            let gb = |b: u64| crate::llm::llamacpp::memory::gb(b, lang);
            let enough = free.is_none_or(|fr| fr >= need);
            ui.label(RichText::new(match (lang, free) {
                (Lang::De, Some(fr)) => format!("Braucht etwa {} auf dem Laufwerk, frei sind {}.", gb(need), gb(fr)),
                (Lang::En, Some(fr)) => format!("Needs about {} on the drive, {} are free.", gb(need), gb(fr)),
                (Lang::De, None) => format!("Braucht etwa {} auf dem Laufwerk.", gb(need)),
                (Lang::En, None) => format!("Needs about {} on the drive.", gb(need)),
            }).small().color(if enough { meta } else { style::ui().error }));
            match &self.img.convert {
                Some(c) => {
                    let (done, total) = *c.progress.lock().unwrap_or_else(|e| e.into_inner());
                    let frac = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                    ui.horizontal(|ui| {
                        ui.add(egui::ProgressBar::new(frac).desired_width(240.0).text(format!("{} {}", lang.t("Wandle um:", "Converting:"), c.source.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())));
                        if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                            c.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    });
                }
                None => {
                    if ui.add_enabled(enough, egui::Button::new(lang.t("Umwandeln", "Convert"))).clicked() {
                        self.img_convert(&f.path, q);
                    }
                }
            }
        }
    }

    /// sd-cli im Hintergrund starten (ein Lauf zur Zeit); das Ergebnis holt `imagegen_tick`.
    fn img_convert(&mut self, source: &Path, q: Quant) {
        let lang = self.settings.language;
        let prog = match program::resolve_system(&self.settings.image_gen.program, self.settings.image_gen.build, false) {
            Ok(p) => p,
            Err(e) => {
                self.push_toast(e.text(lang), toasts::ToastKind::Error, None);
                return;
            }
        };
        let Some(cli_path) = prog.cli.clone() else {
            self.push_toast(lang.t("sd-cli fehlt neben sd-server – Umwandeln geht nicht.", "sd-cli is missing next to sd-server – converting is not possible.").into(), toasts::ToastKind::Error, None);
            return;
        };
        let target = cli::convert_target(source, q);
        let args = cli::convert_args(source, &target, q);
        let work = self.dir.join(crate::imagegen::runner::WORK_DIR).join("convert");
        let progress = Arc::new(Mutex::new((0u32, 0u32)));
        let result: Arc<Mutex<Option<Result<(), String>>>> = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let (p2, r2, c2, t2) = (progress.clone(), result.clone(), cancel.clone(), target.clone());
        let spawned = std::thread::Builder::new().name("imggen-convert".into()).spawn(move || {
            let sink: Arc<dyn Fn(u32, u32) + Send + Sync> = Arc::new(move |d, t| *p2.lock().unwrap_or_else(|e| e.into_inner()) = (d, t));
            let r = cli::run(&cli_path, &args, &work, &t2, &c2, sink).map_err(|e| e.text(lang));
            *r2.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        });
        if spawned.is_ok() {
            self.img.convert = Some(Convert { source: source.to_path_buf(), target, progress, result, cancel });
        }
    }

    /// Einstellungen → Modelle → Bilderzeugung.
    pub(in crate::app) fn image_gen_settings_page(&mut self, ui: &mut Ui, cx: &super::super::settings_items::RowCx) {
        let lang = self.settings.language;
        let mut s = self.settings.image_gen.clone();
        let dim = meta_col(ui);
        super::super::settings_items::block(ui, cx, "image_gen", false, |ui| {
            ui.label(RichText::new(lang.t(
                "Bilder erzeugt stable-diffusion.cpp (sd-server) auf diesem Rechner – offline. Heruntergeladen wird nur auf Klick: stable-diffusion.cpp selbst bzw. das CUDA-Paket für Bilder, nie Modelle. Erzeugen im Reiter „Local AI“ → Bilder.",
                "Images are generated by stable-diffusion.cpp (sd-server) on this computer – offline. Downloads happen only on a click: stable-diffusion.cpp itself or the CUDA pack for images, never models. Generate them in the “Local AI” tab → Images.",
            )).small().color(dim));
            ui.add_space(S2);
            // Programm
            ui.label(RichText::new(lang.t("Programm", "Program")).strong());
            ui.horizontal(|ui| {
                ui.label(lang.t("Build", "Build"));
                egui::ComboBox::from_id_salt("img_build").selected_text(s.build.label(lang)).show_ui(ui, |ui| {
                    for b in Build::ALL {
                        ui.selectable_value(&mut s.build, b, b.label(lang));
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label(lang.t("Eigener Pfad zu sd-server", "Own path to sd-server"));
                ui.add(egui::TextEdit::singleline(&mut s.program).hint_text(lang.t("leer = mitgeliefert, dann PATH", "empty = bundled, then PATH")).desired_width(300.0));
                if ui.button(lang.t("Wählen …", "Choose …")).clicked() {
                    if let Some(p) = crate::platform::notify::pick_file(&s.program) {
                        s.program = p.to_string_lossy().to_string();
                    }
                }
            });
            match program::resolve_system(&s.program, s.build, false) {
                Ok(p) => {
                    let mut t = format!("{} {} ({})", lang.t("Gefunden:", "Found:"), p.server.display(), p.origin.label(lang));
                    if !p.variant.is_empty() {
                        t.push_str(&format!(" · {}", p.variant));
                    }
                    if p.cli.is_none() {
                        t.push_str(lang.t(" · sd-cli fehlt (Hochskalieren und Umwandeln gehen nicht)", " · sd-cli missing (upscaling and converting do not work)"));
                    }
                    ui.label(RichText::new(t).small().color(dim));
                    if let Some(n) = &p.note {
                        ui.label(RichText::new(n.text(lang)).small().color(style::ui().warning));
                    }
                }
                Err(e) => {
                    ui.label(RichText::new(e.text(lang)).small().color(style::ui().warning));
                }
            }
            // Komponente: Stand, „stable-diffusion.cpp installieren/aktualisieren“, „CUDA für Bilder installieren“ (#483)
            self.sd_component_ui(ui, s.build, true);
            ui.add_space(S2);
            // Leerlauf
            ui.label(RichText::new(lang.t("Speicher", "Memory")).strong());
            ui.horizontal(|ui| {
                let mut on = s.idle_minutes != Some(0);
                if ui.checkbox(&mut on, lang.t("Bildmodell im Leerlauf entladen nach", "Unload the image model when idle after")).changed() {
                    s.idle_minutes = if on { None } else { Some(0) };
                }
                let mut m = s.idle_minutes.filter(|m| *m > 0).unwrap_or(IDLE_DEFAULT);
                if ui.add_enabled(on, egui::DragValue::new(&mut m).range(1..=IDLE_MAX)).changed() {
                    s.idle_minutes = Some(m);
                }
                ui.label(lang.t("Minuten", "minutes"));
            });
            ui.checkbox(&mut s.memory_check, lang.t("Vor dem Laden prüfen, ob Grafik- und Arbeitsspeicher reichen (mit Rückfrage bei geladenem Sprachmodell)", "Check before loading whether graphics memory and RAM are enough (asks when a language model is loaded)"));
            ui.add_enabled_ui(s.memory_check, |ui| {
                ui.checkbox(&mut s.reload_llm, lang.t("Vorübergehend entladene Sprachmodelle wieder laden, wenn die Warteschlange leer ist", "Reload temporarily unloaded language models when the queue is empty"));
            });
            ui.add_space(S2);
            // Ordner
            ui.label(RichText::new(lang.t("Modellordner", "Model folders")).strong());
            let own = s.models_root(&self.dir);
            ui.horizontal(|ui| {
                ui.label(lang.t("Eigener Ordner", "Own folder"));
                ui.add(egui::TextEdit::singleline(&mut s.models_dir).hint_text(own.display().to_string()).desired_width(300.0));
                if ui.button(lang.t("Wählen …", "Choose …")).clicked() {
                    if let Some(p) = crate::platform::notify::pick_folder(&own.to_string_lossy()) {
                        s.models_dir = p;
                    }
                }
                if ui.button(lang.t("Öffnen", "Open")).clicked() {
                    let _ = crate::imagegen::layout::ensure(&own);
                    crate::platform::open::folder(&own);
                }
            });
            ui.label(RichText::new(lang.t("Paneldeck legt darin checkpoints, loras, vae, upscale, embeddings, text_encoders, controlnet und detect an.", "Paneldeck creates checkpoints, loras, vae, upscale, embeddings, text_encoders, controlnet and detect inside it.")).small().color(dim));
            ui.label(lang.t("Weitere Ordner (nur lesen, z. B. von ComfyUI oder A1111)", "More folders (read only, e.g. from ComfyUI or A1111)"));
            let mut remove = None;
            for (i, d) in s.extra_dirs.iter().enumerate() {
                ui.horizontal(|ui| {
                    let missing = !Path::new(d).is_dir();
                    ui.label(RichText::new(d).color(if missing { style::ui().warning } else { ui.visuals().text_color() })).on_hover_text(if missing { lang.t("Ordner fehlt", "Folder missing") } else { "" });
                    if ui.small_button("✕").clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                s.extra_dirs.remove(i);
            }
            if ui.add_enabled(s.extra_dirs.len() < MAX_EXTRA_DIRS, egui::Button::new(lang.t("＋ Ordner hinzufügen …", "＋ Add folder …"))).clicked() {
                if let Some(p) = crate::platform::notify::pick_folder("") {
                    if !s.extra_dirs.contains(&p) {
                        s.extra_dirs.push(p);
                    }
                }
            }
            ui.add_space(S2);
            // Agenten (#484): eingreifend, darum standardmäßig aus; gilt für externe Agenten (MCP) und lokale Chats.
            ui.label(RichText::new(lang.t("Agenten", "Agents")).strong());
            let r = ui.checkbox(&mut s.agents, lang.t("Agenten dürfen Bilder erzeugen", "Agents may generate images"));
            tutorial::spot_rect(ui, Spot::ImageGenAgents, r.rect);
            ui.label(RichText::new(lang.t(
                "Gilt für externe Agenten (MCP, Stufe Steuern) und für lokale Chats, bei denen die Bild-Werkzeuge angehakt sind (Einstellungen → Modelle). Ihre Aufträge stehen hinter deinen; ihre Bilder tragen in der Galerie die Herkunft „Agent“. Agenten sehen nur Bilder von Agenten und löschen nie etwas.",
                "Applies to external agents (MCP, level Control) and to local chats with the image tools ticked (Settings → Models). Their jobs queue behind yours; their images carry the origin “agent” in the gallery. Agents only see images of agents and never delete anything.",
            )).small().color(dim));
            ui.add_space(S2);
            ui.label(RichText::new(lang.t("Benachrichtigung", "Notification")).strong());
            ui.checkbox(&mut s.notify_done, lang.t("Systembenachrichtigung, wenn ein Bildauftrag fertig ist", "System notification when an image job is finished"));
            ui.add_space(S2);
            // Wildcards (#484): Standard aus – sonst bekämen Klammern in bestehenden Prompts eine neue Bedeutung
            ui.label(RichText::new(lang.t("Prompts", "Prompts")).strong());
            ui.checkbox(&mut s.wildcards, lang.t("Wildcards und dynamische Prompts (__name__, {a|b})", "Wildcards and dynamic prompts (__name__, {a|b})"));
            let wdir = self.dir.join(crate::imagegen::wildcards::DIR);
            ui.label(RichText::new(match lang {
                Lang::De => format!("{{rot|grün}} wählt je Durchgang eine Möglichkeit, __farbe__ eine Zeile aus {}{}farbe.txt. Der Zufall hängt am Seed; ins Bild kommt der aufgelöste Prompt, die Vorlage daneben.", wdir.display(), std::path::MAIN_SEPARATOR),
                Lang::En => format!("{{red|green}} picks one option per pass, __color__ a line from {}{}color.txt. The choice follows the seed; the image stores the expanded prompt and the template next to it.", wdir.display(), std::path::MAIN_SEPARATOR),
            }).small().color(dim));
            ui.add_space(S2);
            ui.label(RichText::new(lang.t("Galerie", "Gallery")).strong());
            ui.checkbox(&mut s.backup_gallery, lang.t("Bilder der Galerie in die Vollsicherung aufnehmen (die Datenbank immer)", "Include gallery images in the full backup (the database always)"));
            ui.label(RichText::new(match lang {
                Lang::De => format!("Bilder liegen in {}.", self.dir.join(crate::imagegen::gallery::DIR).display()),
                Lang::En => format!("Images are stored in {}.", self.dir.join(crate::imagegen::gallery::DIR).display()),
            }).small().color(dim));
        });
        s.sanitize();
        if s != self.settings.image_gen {
            self.settings.image_gen = s;
            crate::state::save_json(&self.dir.join("settings.json"), &self.settings);
            self.img.force_rescan();
        }
    }
}

impl App {
    /// stable-diffusion.cpp als Komponente (#483, Entscheidungen 13 und 19): Knöpfe „stable-diffusion.cpp installieren“ bzw.
    /// „… aktualisieren“ (eingebaute Pins, alle Plattformen) und „CUDA für Bilder installieren“ (nur Windows, nur mit Build
    /// CUDA). `detailed` = Einstellungsseite: auch den installierten Stand zeigen; in Local AI → Bilder erscheint nur, was zu
    /// tun ist (und „installieren“ nur ohne eigenen Pfad zu sd-server). Der Stand wird höchstens alle 10 s gelesen.
    pub(in crate::app) fn sd_component_ui(&mut self, ui: &mut Ui, build: Build, detailed: bool) {
        use crate::app::update::{cuda_pack_sd, sdcpp};
        let lang = self.settings.language;
        let fin = sdcpp::job().finished().wrapping_add(cuda_pack_sd::job().finished());
        let stale = self.img.sd_comp.as_ref().is_none_or(|(t, f, _)| *f != fin || t.elapsed() >= std::time::Duration::from_secs(10));
        if stale {
            let inst = program::installed();
            if inst.base_missing() {
                // fehlt (wieder): der Knopf statt der alten Erfolgsmeldung
                sdcpp::job().reset_done();
            }
            if inst.pack.is_none() {
                cuda_pack_sd::job().reset_done();
            }
            self.img.sd_comp = Some((std::time::Instant::now(), fin, inst));
        }
        let inst = self.img.sd_comp.as_ref().map(|(_, _, i)| i.clone()).unwrap_or_default();
        let pinned = sdcpp::pins().map(|p| p.build).unwrap_or_default();
        let mut st = sdcpp::status(&inst, &pinned);
        let own = !self.settings.image_gen.program.trim().is_empty();
        if !detailed && own && st == sdcpp::Status::Missing {
            st = sdcpp::Status::Current;
        }
        if detailed {
            let dim = meta_col(ui);
            let mut t = match (&inst.build, inst.variants.is_empty()) {
                (_, true) => lang.t("Komponente stable-diffusion.cpp: nicht installiert", "Component stable-diffusion.cpp: not installed").to_string(),
                (Some(b), false) => format!("{} {b} ({})", lang.t("Komponente stable-diffusion.cpp:", "Component stable-diffusion.cpp:"), inst.variants.join(", ")),
                (None, false) => format!("{} ({})", lang.t("Komponente stable-diffusion.cpp:", "Component stable-diffusion.cpp:"), inst.variants.join(", ")),
            };
            if let Some(p) = &inst.pack {
                t.push_str(&match lang {
                    Lang::De => format!(" · CUDA-Paket für Bilder: CUDA {}", p.cuda_version),
                    Lang::En => format!(" · CUDA pack for images: CUDA {}", p.cuda_version),
                });
            }
            ui.label(RichText::new(t).small().color(dim));
        }
        sdcpp::install_ui(ui, lang, &st);
        cuda_pack_sd::install_ui(ui, lang, inst.pack.is_none() && build.effective() == Build::Cuda);
    }
}

/// Farbe zum Zustand eines sd-server (mit Wort im Tooltip, nie nur Farbe).
fn phase_color(p: &server::Phase) -> Color32 {
    match p {
        server::Phase::Ready => style::ui().success,
        server::Phase::Starting | server::Phase::Loading | server::Phase::Stopping => style::ui().warning,
        server::Phase::Failed | server::Phase::Crashed => style::danger_soft(),
        server::Phase::Stopped(_) => Color32::from_gray(130),
    }
}

impl App {
    /// sd-server als Zeilen der Prozessliste (unter den llama.cpp-Servern): Stoppen = Bildmodell entladen.
    pub(in crate::app) fn sdcpp_proc_rows(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        for st in server::manager().snapshot() {
            let w = ui.available_width();
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(rect, style::RADIUS as f32, ui.visuals().widgets.hovered.bg_fill.gamma_multiply(0.6));
            }
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(6.0, 1.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
            child.spacing_mut().item_spacing.x = 0.0;
            let mut clicked_btn = false;
            if st.phase.active() && st.phase != server::Phase::Stopping && style::icon_btn_small(&mut child, SIcon::Stop, lang.t("Stoppen (entlädt das Bildmodell)", "Stop (unloads the image model)")).clicked() {
                server::manager().stop(st.no, crate::llm::llamacpp::manager::StopReason::User);
                clicked_btn = true;
            }
            child.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let (dr, _) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
                ui.painter().circle_filled(dr.center(), 4.0, phase_color(&st.phase));
                ui.add(egui::Label::new(RichText::new(st.process_name())).truncate().selectable(false));
            });
            let mut tip = format!("{} · {}\n{}", st.process_name(), st.phase.label(lang), lang.t("Von Paneldeck gestarteter sd-server (Bilderzeugung)", "sd-server started by Paneldeck (image generation)"));
            if let Some(m) = &st.message {
                tip.push_str(&format!("\n{m}"));
            }
            if let Some(left) = st.idle_left {
                tip.push_str(&format!("\n{} {}", lang.t("Entlädt im Leerlauf in", "Unloads when idle in"), super::images::fmt_dur(left)));
            }
            if let Some((lines, _)) = server::manager().log_tail(st.no, 6) {
                if !lines.is_empty() {
                    tip.push_str("\n\n");
                    tip.push_str(&lines.join("\n"));
                }
            }
            let resp = resp.on_hover_text(tip);
            if resp.clicked() && !clicked_btn {
                self.set_mode(titlebar::Mode::LocalAi);
                self.local_ai.view = View::Images;
            }
            resp.context_menu(|ui| {
                if st.phase.active() && ui.button(lang.t("Stoppen", "Stop")).clicked() {
                    server::manager().stop(st.no, crate::llm::llamacpp::manager::StopReason::User);
                    ui.close();
                }
                if ui.button(lang.t("Local AI → Bilder öffnen", "Open Local AI → Images")).clicked() {
                    self.set_mode(titlebar::Mode::LocalAi);
                    self.local_ai.view = View::Images;
                    ui.close();
                }
                if !st.phase.active() {
                    ui.separator();
                    if ui.button(lang.t("Entfernen", "Remove")).clicked() {
                        server::manager().remove(st.no);
                        ui.close();
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(cat: Category, name: &str) -> ModelFile {
        ModelFile { path: std::path::PathBuf::from(format!("C:/m/{name}")), category: cat, root: 0, rel: name.into(), size: 1, modified: None, format: crate::imagegen::meta::Format::of(Path::new(name)), refused: None }
    }

    #[test]
    fn image_models_follow_the_filters() {
        let ck = file(Category::Checkpoint, "sdxl.safetensors");
        assert!(image_shown(ModelFilter::All, "", &ck, false));
        assert!(image_shown(ModelFilter::Image, "SDX", &ck, false), "Suche ohne Groß/Klein");
        assert!(!image_shown(ModelFilter::Language, "", &ck, false));
        assert!(!image_shown(ModelFilter::Embedding, "", &ck, false), "Einbettung = Sprach-Einbettungen, nicht Textual Inversion");
        assert!(!image_shown(ModelFilter::Loaded, "", &ck, false));
        assert!(image_shown(ModelFilter::Loaded, "", &ck, true));
        assert!(!image_shown(ModelFilter::All, "", &file(Category::Llm, "qwen.gguf"), false), "Sprachmodelle im Ordner llm nicht doppelt");
        assert!(image_shown(ModelFilter::Image, "", &file(Category::Lora, "detail.safetensors"), false));
        for c in LISTED {
            assert!(!category_label(c, Lang::De).is_empty() && !category_label(c, Lang::En).is_empty());
        }
    }
}
