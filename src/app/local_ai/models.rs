//! Local AI → Modelle (#482 Entscheidungen 9–12): oben das Speicherband je Gerät, links die Modelle nach Server
//! gruppiert mit Filter (Alle · Geladen · Sprache · Einbettung · Bild; Bildmodelle seit 3.10.0 in `image_models`), rechts
//! das gewählte Modell:
//! Laden/Entladen, die Speicher-Vorschau (#409) mit Empfehlung, die vier meistgenutzten Startfelder, der
//! Standard-Systemprompt und „Alle Optionen …“ (Einstellungen → Modelle, bei diesem Modell aufgeklappt).
//!
//! Geändert wird dieselbe Einstellung wie in den Einstellungen (`LlmServer::set_model_cfg`), gespeichert verzögert wie
//! dort (`App::models_save_tick`).

use super::*;
use crate::llm::config::LlmServer;
use crate::llm::llamacpp::{self as lc, fit::Verdict, manager as lm};
use crate::llm::ServerKind;

/// Art eines Modells für den Filter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Language,
    Embedding,
}

/// Einbettungsmodell? Das der Wissensdatenbank (#458) oder eines mit „embed“ im Namen.
pub(crate) fn kind_of(s: &LlmServer, name: &str, kb: Option<&crate::knowledge::settings::EmbeddingCfg>) -> Kind {
    let file = s.model_cfg(name).llamacpp.map(|o| o.file).unwrap_or_default();
    let of_kb = kb.is_some_and(|k| k.server == s.id && ((!k.model.is_empty() && k.model == name) || (!k.file.is_empty() && k.file == file)));
    if of_kb || name.to_lowercase().contains("embed") { Kind::Embedding } else { Kind::Language }
}

/// Passt das Modell zu Filter und Suche?
pub(crate) fn model_shown(filter: ModelFilter, query: &str, name: &str, kind: Kind, loaded: bool) -> bool {
    let q = query.trim().to_lowercase();
    if !q.is_empty() && !name.to_lowercase().contains(&q) {
        return false;
    }
    match filter {
        ModelFilter::All => true,
        ModelFilter::Loaded => loaded,
        ModelFilter::Language => kind == Kind::Language,
        ModelFilter::Embedding => kind == Kind::Embedding,
        // Bildmodelle stehen in einer eigenen Gruppe (`image_models`).
        ModelFilter::Image => false,
    }
}

/// Wort für die grobe Speicherschätzung (nie nur Farbe).
fn fit_word(v: Verdict, lang: Lang) -> (&'static str, Color32) {
    match v {
        Verdict::Ok => (lang.t("passt", "fits"), style::ui().success),
        Verdict::Tight => (lang.t("knapp", "tight"), style::ui().warning),
        Verdict::No => (lang.t("passt nicht", "does not fit"), style::ui().error),
    }
}

/// Grobe Schätzung (liest den GGUF-Kopf): höchstens alle 5 s je Modell, sonst aus dem Zwischenspeicher.
fn fit_cached(ctx: &egui::Context, s: &LlmServer, name: &str) -> Option<Verdict> {
    let id = Id::new(("ai_fit", s.id.as_str(), name));
    let now = ctx.input(|i| i.time);
    if let Some((t, v)) = ctx.data(|d| d.get_temp::<(f64, u8)>(id)) {
        if now - t < 5.0 {
            return match v {
                1 => Some(Verdict::Ok),
                2 => Some(Verdict::Tight),
                3 => Some(Verdict::No),
                _ => None,
            };
        }
    }
    let v = lc::approx_for(s, name, None).map(|a| a.verdict);
    let code = match v {
        Some(Verdict::Ok) => 1u8,
        Some(Verdict::Tight) => 2,
        Some(Verdict::No) => 3,
        None => 0,
    };
    ctx.data_mut(|d| d.insert_temp(id, (now, code)));
    v
}

impl App {
    pub(super) fn local_ai_models(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        tutorial::spot_rect(ui, Spot::LocalAiModels, ui.max_rect());
        // Bildmodelle (#483) werden im Hintergrund gesucht.
        let ctx = ui.ctx().clone();
        self.img_poll(&ctx);
        if self.settings.llm_servers.is_empty() && self.img.found.files.is_empty() {
            let mut add = false;
            let mut settings = false;
            egui::ScrollArea::vertical().id_salt("ai_models_empty").show(ui, |ui| {
                empty_state_with(ui, "box", lang.t("Noch kein Modellserver", "No model server yet"), lang.t(
                    "llama.cpp startet Modelle (GGUF-Dateien) direkt aus Paneldeck; Ollama und OpenAI-kompatible Server auf diesem Rechner gehen auch.",
                    "llama.cpp starts models (GGUF files) right from Paneldeck; Ollama and OpenAI-compatible servers on this computer work too.",
                ), |ui| {
                    add = primary_button(ui, lang.t("llama.cpp-Server anlegen", "Add llama.cpp server"), true).clicked();
                    settings = ui.button(lang.t("Andere Server …", "Other servers …")).clicked();
                });
            });
            if add {
                super::llama_settings_ui::add_llama_server(&mut self.settings.llm_servers);
                self.models_ui.dirty_since.get_or_insert_with(Instant::now);
            }
            if settings {
                self.open_settings(settings_nav::Page::ModelsServers);
            }
            return;
        }
        self.memory_band(ui);
        let narrow = ui.ctx().content_rect().width() < ONE_COLUMN;
        let kb = self.settings.knowledge.embedding.clone();
        let loaded: Vec<lm::Key> = lm::manager().snapshot().into_iter().filter(|s| s.phase.active()).map(|s| s.key).collect();
        // Auswahl prüfen: gibt es das Modell noch? Sonst das erste.
        let found = self.img.found.clone();
        let exists = |sel: &(String, String)| {
            if sel.0 == super::image_models::IMAGE_SERVER {
                return found.find(std::path::Path::new(&sel.1)).is_some();
            }
            self.settings.llm_servers.iter().any(|s| s.id == sel.0 && s.model_names().contains(&sel.1))
        };
        if !self.local_ai.model.as_ref().is_some_and(exists) {
            self.local_ai.model = self.settings.llm_servers.iter().find_map(|s| s.model_names().into_iter().next().map(|m| (s.id.clone(), m))).or_else(|| {
                found.checkpoints().first().map(|f| (super::image_models::IMAGE_SERVER.to_string(), f.path.to_string_lossy().to_string()))
            });
        }
        let show_list = !narrow || !self.local_ai.detail;
        let show_detail = !narrow || self.local_ai.detail;
        if show_list {
            let list = |ui: &mut Ui, app: &mut App| app.model_list(ui, kb.as_ref(), &loaded);
            if narrow {
                list(ui, self);
            } else {
                egui::SidePanel::left(style::salted(Id::new("ai_model_list")))
                    .resizable(true)
                    .default_width(400.0)
                    .width_range(300.0..=560.0)
                    .frame(egui::Frame::new().fill(list_fill(ui)).inner_margin(Margin::symmetric(10, 10)))
                    .show_inside(ui, |ui| super::panels::fixed_body(ui, |ui| list(ui, self)));
            }
        }
        if show_detail {
            egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(Margin::symmetric(16, 10))).show_inside(ui, |ui| {
                if narrow && back_button(ui, lang) {
                    self.local_ai.detail = false;
                }
                egui::ScrollArea::vertical().id_salt("ai_model_detail").auto_shrink([false, false]).show(ui, |ui| match self.local_ai.model.clone() {
                    Some((sid, path)) if sid == super::image_models::IMAGE_SERVER => self.image_model_detail(ui, &path),
                    Some((sid, name)) => self.model_detail(ui, &sid, &name),
                    None => empty_state(ui, "box", lang.t("Kein Modell gewählt", "No model selected"), lang.t(
                        "Die Server haben noch keine Modelle. llama.cpp: Modellordner in den Einstellungen wählen; Ollama: „ollama pull“.",
                        "The servers have no models yet. llama.cpp: choose model folders in Settings; Ollama: “ollama pull”.",
                    )),
                });
            });
        }
        self.models_save_tick(ui.ctx());
    }

    /// Speicherband (Entscheidung 9): je GPU und RAM ein Balken mit „frei“.
    fn memory_band(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let snap = self.ai_meter.tick(ui.ctx(), &self.settings.llm_servers);
        let parts = meter::parts(&snap, lang);
        if parts.is_empty() {
            return;
        }
        egui::TopBottomPanel::top(style::salted(Id::new("ai_mem_band"))).frame(egui::Frame::new().inner_margin(Margin::symmetric(14, 8))).show_inside(ui, |ui| {
            let r = ui.horizontal(|ui| {
                let devices: Vec<(String, u64, u64)> = snap.gpus.iter().map(|g| (g.name.clone(), g.total, g.free)).chain(snap.ram_total.map(|t| (lang.t("Arbeitsspeicher", "Memory").to_string(), t, snap.ram_free.unwrap_or(0)))).collect();
                for (name, total, free) in devices {
                    ui.vertical(|ui| {
                        ui.set_width(220.0);
                        ui.label(RichText::new(crate::mcp::short(&name, 34)).small().strong());
                        let (r, _) = ui.allocate_exact_size(Vec2::new(200.0, 6.0), Sense::hover());
                        let share = if total == 0 { 0.0 } else { 1.0 - free as f32 / total as f32 };
                        ui.painter().rect_filled(r, 3.0, ui.visuals().widgets.noninteractive.bg_stroke.color);
                        let col = if share >= 0.9 { style::ui().warning } else { style::accent() };
                        ui.painter().rect_filled(Rect::from_min_size(r.min, Vec2::new((200.0 * share).max(2.0), 6.0)), 3.0, col);
                        let text = match lang {
                            Lang::De => format!("{} frei von {}", crate::llm::llamacpp::memory::gb(free, lang), crate::llm::llamacpp::memory::gb(total, lang)),
                            Lang::En => format!("{} free of {}", crate::llm::llamacpp::memory::gb(free, lang), crate::llm::llamacpp::memory::gb(total, lang)),
                        };
                        ui.label(RichText::new(text).small().color(meta_col(ui)));
                    });
                    ui.add_space(S3);
                }
            });
            let _ = r;
        });
    }

    /// Linke Spalte: Suche, Filter, Modelle nach Server.
    fn model_list(&mut self, ui: &mut Ui, kb: Option<&crate::knowledge::settings::EmbeddingCfg>, loaded: &[lm::Key]) {
        let lang = self.settings.language;
        let focus = std::mem::take(&mut self.local_ai.focus_search);
        let r = ui.add(egui::TextEdit::singleline(&mut self.local_ai.model_query).hint_text(lang.t("Modelle suchen", "Search models")).desired_width(f32::INFINITY));
        if focus {
            r.request_focus();
        }
        ui.add_space(S1);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            for (f, de, en) in [(ModelFilter::All, "Alle", "All"), (ModelFilter::Loaded, "Geladen", "Loaded"), (ModelFilter::Language, "Sprache", "Language"), (ModelFilter::Embedding, "Einbettung", "Embedding"), (ModelFilter::Image, "Bild", "Image")] {
                if style::tab(ui, lang.t(de, en), self.local_ai.model_filter == f).clicked() {
                    self.local_ai.model_filter = f;
                }
            }
        });
        ui.add_space(S2);
        let ctx = ui.ctx().clone();
        let mut pick: Option<(String, String)> = None;
        let r = egui::ScrollArea::vertical().id_salt("ai_model_rows").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let mut any = false;
            for s in self.settings.llm_servers.iter() {
                let names: Vec<String> = s
                    .model_names()
                    .into_iter()
                    .filter(|n| model_shown(self.local_ai.model_filter, &self.local_ai.model_query, n, kind_of(s, n, kb), loaded.iter().any(|k| k.server == s.id && &k.model == n)))
                    .collect();
                if names.is_empty() {
                    continue;
                }
                any = true;
                let kind = match s.kind {
                    ServerKind::LlamaCpp => "llama.cpp",
                    ServerKind::Ollama => "Ollama",
                    ServerKind::OpenAi => lang.t("OpenAI-kompatibel", "OpenAI-compatible"),
                };
                ui.add_space(S1);
                ui.label(RichText::new(format!("{} · {kind}", s.label().to_uppercase())).small().color(meta_col(ui)));
                for n in names {
                    let key = lm::Key::new(&s.id, &n);
                    let st = lm::manager().status(&key).filter(|x| x.phase.active());
                    let (word, col) = match &st {
                        Some(x) => (x.phase.label(lang), super::llama_ui::status_color(&x.phase)),
                        None if s.kind == ServerKind::LlamaCpp => match fit_cached(&ctx, s, &n) {
                            Some(v) => {
                                let (w, c) = fit_word(v, lang);
                                (w.to_string(), c)
                            }
                            None => (String::new(), meta_col(ui)),
                        },
                        None => (String::new(), meta_col(ui)),
                    };
                    let meta = super::models_ui::model_summary(s, &n, lang);
                    let sel = self.local_ai.model.as_ref().is_some_and(|(a, b)| *a == s.id && *b == n);
                    let icon = if kind_of(s, &n, kb) == Kind::Embedding { "library" } else { "box" };
                    let r = list_row(ui, ("ai_model", s.id.as_str(), n.as_str()), sel, icon, &n, &meta, (!word.is_empty()).then_some((word.as_str(), col)), false);
                    if r.clicked() {
                        pick = Some((s.id.clone(), n.clone()));
                    }
                }
            }
            // Bildmodelle als eigene Gruppe (Entscheidung 12).
            if self.image_model_rows(ui, &mut pick) {
                any = true;
            }
            if !any {
                ui.add_space(S3);
                ui.label(RichText::new(lang.t("Keine Modelle für diesen Filter.", "No models for this filter.")).color(meta_col(ui)));
            }
        });
        let _ = r;
        if let Some(p) = pick {
            self.local_ai.model = Some(p);
            self.local_ai.detail = true;
        }
    }

    /// Rechte Spalte: das gewählte Modell.
    fn model_detail(&mut self, ui: &mut Ui, sid: &str, name: &str) {
        let lang = self.settings.language;
        let Some(si) = self.settings.llm_servers.iter().position(|s| s.id == sid) else { return };
        let lib: Vec<(String, String)> = self.sys_prompts.iter().map(|e| (e.id.clone(), e.name.clone())).collect();
        let s = self.settings.llm_servers[si].clone();
        let before = s.model_cfg(name);
        let mut cfg = before.clone();
        let is_llama = s.kind == ServerKind::LlamaCpp;
        let r = ui.horizontal(|ui| {
            ui.label(RichText::new(name).size(17.0).strong());
            ui.label(RichText::new(s.label()).small().color(meta_col(ui)));
        });
        let _ = r;
        ui.label(RichText::new(super::models_ui::model_summary(&s, name, lang)).small().color(meta_col(ui)));
        ui.add_space(S2);
        if is_llama {
            // Zustand, Laden/Entladen/Neu starten, Kurzzeile, GGUF-Details (wie in den Einstellungen).
            super::llama_settings_ui::model_head(ui, lang, &s, name, &mut self.models_ui.llama);
        } else {
            ui.horizontal(|ui| {
                let tip = lang.t(
                    "Laden und Entladen steuert dieser Server selbst (Ollama lädt beim ersten Senden). Paneldeck lädt nur llama.cpp-Modelle.",
                    "This server loads and unloads by itself (Ollama loads on the first send). Paneldeck only loads llama.cpp models.",
                );
                ui.add_enabled(false, egui::Button::new(lang.t("Laden", "Load"))).on_disabled_hover_text(tip);
                ui.add_enabled(false, egui::Button::new(lang.t("Entladen", "Unload"))).on_disabled_hover_text(tip);
            });
        }
        ui.add_space(S2);
        if is_llama {
            if let Some(o) = cfg.llamacpp.as_mut() {
                ui.label(RichText::new(lang.t("Speicher", "Memory")).strong());
                super::llama_fit_ui::panel(ui, lang, &s, name, o, &mut cfg.context_length, &mut self.models_ui.llama);
                ui.add_space(S2);
            }
        }
        ui.label(RichText::new(lang.t("Startwerte", "Start values")).strong());
        ui.horizontal(|ui| {
            ui.label(lang.t("Kontextlänge", "Context length"));
            super::models_ui::context_field(ui, lang, &s, name, &mut cfg);
        });
        if is_llama {
            super::llama_settings_ui::start_fields(ui, lang, &s, name, &mut cfg, &mut self.models_ui.llama);
        }
        ui.add_space(S2);
        super::sysprompts_ui::model_default_row(ui, lang, &format!("ai/{sid}/{name}"), &lib, &mut cfg.system_prompt);
        if is_llama {
            if let Some(st) = lm::manager().status(&lm::Key::new(sid, name)).filter(|x| x.phase.active()) {
                ui.add_space(S1);
                let mut parts = vec![format!("llamacpp-{}", st.no)];
                if let Some(p) = st.port {
                    parts.push(format!("{} {p}", lang.t("Port", "port")));
                }
                if !st.variant.is_empty() {
                    parts.push(st.variant.clone());
                }
                if st.ctx > 0 {
                    parts.push(format!("{} {}", lang.t("Kontext", "context"), st.ctx));
                }
                ui.label(RichText::new(parts.join(" · ")).small().monospace().color(meta_col(ui)));
            }
        }
        ui.add_space(S3);
        if ui.button(lang.t("Alle Optionen …", "All options …")).on_hover_text(lang.t("Einstellungen → Modelle, bei diesem Modell aufgeklappt", "Settings → Models, opened at this model")).clicked() {
            self.models_ui.llama.focus = Some((sid.to_string(), name.to_string()));
            self.open_settings(settings_nav::Page::ModelsServers);
        }
        if cfg != before {
            self.settings.llm_servers[si].set_model_cfg(cfg);
            self.models_ui.dirty_since.get_or_insert_with(Instant::now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_filter_and_search() {
        assert!(model_shown(ModelFilter::All, "", "qwen3", Kind::Language, false));
        assert!(!model_shown(ModelFilter::Loaded, "", "qwen3", Kind::Language, false));
        assert!(model_shown(ModelFilter::Loaded, "", "qwen3", Kind::Language, true));
        assert!(!model_shown(ModelFilter::Embedding, "", "qwen3", Kind::Language, true));
        assert!(model_shown(ModelFilter::Embedding, "BGE", "bge-m3", Kind::Embedding, false), "Suche ohne Groß/Klein");
        assert!(!model_shown(ModelFilter::All, "llama", "qwen3", Kind::Language, false));
        assert!(!model_shown(ModelFilter::Image, "", "qwen3", Kind::Language, true), "Bild zeigt nur Bildmodelle");
    }

    #[test]
    fn embedding_models_are_recognised() {
        let s = LlmServer { id: "s1".into(), ..LlmServer::default() };
        assert_eq!(kind_of(&s, "nomic-embed-text", None), Kind::Embedding);
        assert_eq!(kind_of(&s, "qwen3:8b", None), Kind::Language);
        let kb = crate::knowledge::settings::EmbeddingCfg { server: "s1".into(), model: "bge-m3".into(), file: String::new() };
        assert_eq!(kind_of(&s, "bge-m3", Some(&kb)), Kind::Embedding);
        let other = crate::knowledge::settings::EmbeddingCfg { server: "s2".into(), ..kb };
        assert_eq!(kind_of(&s, "bge-m3", Some(&other)), Kind::Language);
    }
}
