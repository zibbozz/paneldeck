//! Local AI → Chats (#482 Entscheidungen 2, 5–8): links die Chat-Seitenleiste (Projekte, Filter, Chats, „Geladene
//! Modelle“), rechts ein Chat in einer Spalte von höchstens 880 pt mit eigenem Kopf (Modell, Systemprompt, Wissen als
//! Chips; Füllstand; eigenes Fenster; Menü).

use super::*;
use crate::llm::llamacpp::manager::{self as lm, StopReason};

impl App {
    pub(super) fn local_ai_chats(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let narrow = ui.ctx().content_rect().width() < ONE_COLUMN;
        // Gezeigter Chat: der gewählte, solange er zum Projekt (bzw. Filter) passt; sonst der erste der Liste.
        let ids = self.chat_ids();
        let cur = self.local_ai.chat.filter(|id| self.entries.get(id).is_some_and(|e| e.is_chat() && (ids.contains(id) || e.meta.project == self.active_project)));
        let cur = cur.or_else(|| ids.first().copied());
        if cur != self.local_ai.chat {
            self.local_ai.chat = cur;
        }
        let show_list = !narrow || !self.local_ai.detail || cur.is_none();
        let show_chat = !narrow || (self.local_ai.detail && cur.is_some());
        if show_list {
            if narrow {
                egui::CentralPanel::default().frame(egui::Frame::new().fill(list_fill(ui)).inner_margin(Margin::symmetric(10, 10))).show_inside(ui, |ui| {
                    self.local_ai_chat_list(ui, actions);
                });
            } else {
                let panel = egui::SidePanel::left(style::salted(Id::new("local_ai_side")))
                    .resizable(true)
                    .default_width(self.settings.sidebar_width)
                    .width_range(super::sidebar::SIDEBAR_WIDTHS)
                    .frame(egui::Frame::new().fill(list_fill(ui)).inner_margin(Margin::symmetric(10, 10)))
                    .show_inside(ui, |ui| super::panels::fixed_body(ui, |ui| self.local_ai_chat_list(ui, actions)));
                // Dieselbe Breite wie die Seitenleiste des Terminal Hubs (eine Einstellung).
                self.settings.sidebar_width = panel.response.rect.width();
            }
        }
        if show_chat {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show_inside(ui, |ui| match cur {
                Some(id) => self.local_ai_chat(ui, id, narrow, actions),
                None => self.local_ai_no_chat(ui, actions),
            });
        }
    }

    /// Seitenleiste der Chats.
    fn local_ai_chat_list(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let lang = self.settings.language;
        // Unten: „Geladene Modelle“ und die Version (Entscheidung 8).
        egui::TopBottomPanel::bottom(style::salted(Id::new("local_ai_loaded"))).frame(egui::Frame::NONE).show_separator_line(false).show_inside(ui, |ui| {
            ui.add_space(S1);
            self.loaded_models(ui);
            ui.add_space(S1);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(format!("Paneldeck {}", env!("CARGO_PKG_VERSION"))).small().color(meta_col(ui))).truncate());
                });
            });
        });
        let key = self.binding_text("new");
        let tip = if key.is_empty() { lang.t("Neuer Chat mit einem lokalen Modell", "New chat with a local model").to_string() } else { format!("{} ({key})", lang.t("Neuer Chat mit einem lokalen Modell", "New chat with a local model")) };
        let r = ui
            .add_sized([ui.available_width(), 30.0], egui::Button::new(RichText::new(format!("＋  {}", lang.t("Neuer Chat", "New chat"))).color(Color32::WHITE)).fill(style::ui().chat_send))
            .on_hover_text(tip);
        tutorial::spot_rect(ui, Spot::LocalAiNewChat, r.rect);
        if r.clicked() {
            actions.push(Action::NewChat);
        }
        ui.add_space(S2);
        self.project_bar(ui, actions);
        ui.add_space(S2);
        let focus = std::mem::take(&mut self.local_ai.focus_search);
        egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(CornerRadius::same(style::RADIUS)).inner_margin(Margin::symmetric(8, 3)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                style::paint_icon(ui.painter(), SIcon::Search, r.center(), meta_col(ui));
                let r = ui.add(egui::TextEdit::singleline(&mut self.local_ai.filter).frame(false).hint_text(lang.t("Filtern: Name, Modell oder #Tag", "Filter: name, model or #tag")).desired_width(ui.available_width()));
                if focus {
                    r.request_focus();
                }
            });
        });
        ui.add_space(S2);
        let mut groups: Vec<String> = self.entries.values().filter(|e| self.chat_match(e)).map(|e| e.meta.group.clone()).collect();
        groups.sort();
        groups.dedup();
        groups.sort_by_key(|g| !g.is_empty());
        egui::ScrollArea::vertical().id_salt("local_ai_chats").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if groups.is_empty() {
                ui.add_space(S3);
                ui.label(RichText::new(if self.local_ai.filter.trim().is_empty() {
                    lang.t("Noch keine Chats in diesem Projekt.", "No chats in this project yet.")
                } else {
                    lang.t("Keine Treffer.", "No matches.")
                }).color(meta_col(ui)));
            }
            for g in groups {
                let mut ids: Vec<u64> = self.entries.iter().filter(|(_, e)| e.meta.group == g && self.chat_match(e)).map(|(i, _)| *i).collect();
                ids.sort();
                if g.is_empty() {
                    for id in ids {
                        self.session_row(ui, id, actions);
                    }
                } else {
                    let title = RichText::new(format!("{}  {}", state::folder_leaf(&g).to_uppercase(), ids.len())).small().color(meta_col(ui));
                    let renaming = self.rename.as_ref().is_some_and(|(rid, _)| ids.contains(rid));
                    egui::CollapsingHeader::new(title).id_salt(("ai_grp", &g)).default_open(true).open(renaming.then_some(true)).show(ui, |ui| {
                        for id in ids {
                            self.session_row(ui, id, actions);
                        }
                    });
                }
            }
        });
    }

    /// „Geladene Modelle“ (Entscheidung 8): aufklappbar, je Modell Zustand und „Entladen“, darunter der Weg zu „Modelle“.
    fn loaded_models(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let list: Vec<lm::Status> = lm::manager().snapshot().into_iter().filter(|s| s.phase.active() && !crate::knowledge::embed::is_embedding_key(&s.key)).collect();
        let title = format!("{} ({})", lang.t("Geladene Modelle", "Loaded models"), list.len());
        let open = self.local_ai.loaded_open;
        let r = ui.add(egui::Button::new(RichText::new(format!("{} {title}", if open { "▾" } else { "▸" })).small().color(meta_col(ui))).frame(false));
        tutorial::spot_rect(ui, Spot::LocalAiLoaded, r.rect);
        if r.clicked() {
            self.local_ai.loaded_open = !open;
        }
        if !open {
            return;
        }
        if list.is_empty() {
            ui.label(RichText::new(lang.t("Kein Modell geladen. Es lädt beim ersten Senden.", "No model loaded. It loads when you first send.")).small().color(meta_col(ui)));
        }
        for st in &list {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, super::llama_ui::status_color(&st.phase));
                let server = self.settings.llm_servers.iter().find(|s| s.id == st.key.server).map(|s| s.label()).unwrap_or_default();
                let text = format!("{} · {}", st.key.model, st.phase.label(lang));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let busy = st.busy > 0;
                    let tip = if busy { lang.t("Antwortet gerade – erst nach der Antwort entladen", "Answering right now – unload after the answer") } else { lang.t("Entladen (gibt den Speicher frei)", "Unload (frees the memory)") };
                    if ui.add_enabled(!busy, egui::Button::new(RichText::new("⏻").size(13.0)).frame(false)).on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
                        lm::manager().stop(&st.key, StopReason::User);
                    }
                    let r = ui.add(egui::Label::new(RichText::new(text).small()).truncate().sense(Sense::click())).on_hover_text(format!("{server}\n{}", lang.t("In „Modelle“ zeigen", "Show in “Models”")));
                    if r.clicked() {
                        self.local_ai.model = Some((st.key.server.clone(), st.key.model.clone()));
                        self.local_ai.view = View::Models;
                        self.local_ai.detail = true;
                    }
                });
            });
        }
        if ui.add(egui::Label::new(RichText::new(lang.t("Alle in „Modelle“ zeigen →", "Show all in “Models” →")).small().color(style::ui().link)).sense(Sense::click())).clicked() {
            self.local_ai.view = View::Models;
            self.local_ai.model_filter = ModelFilter::Loaded;
            self.local_ai.detail = false;
        }
    }

    /// Kein Chat im Projekt (Entwurf §4.7).
    fn local_ai_no_chat(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let lang = self.settings.language;
        let project = self.projects.iter().find(|p| p.id == self.active_project).map(|p| p.name.clone()).unwrap_or_default();
        let title = match lang {
            Lang::De => format!("Noch keine lokalen Chats in {project}"),
            Lang::En => format!("No local chats in {project} yet"),
        };
        let no_server = self.settings.llm_servers.is_empty();
        let text = if no_server {
            lang.t(
                "Lege zuerst einen Modellserver an (llama.cpp, Ollama oder OpenAI-kompatibel). Alles läuft auf diesem Rechner.",
                "Add a model server first (llama.cpp, Ollama or OpenAI-compatible). Everything runs on this computer.",
            )
        } else {
            lang.t("Ein Chat spricht mit einem Modell auf diesem Rechner – nichts verlässt ihn.", "A chat talks to a model on this computer – nothing leaves it.")
        };
        egui::ScrollArea::vertical().id_salt("ai_no_chat").show(ui, |ui| {
            empty_state_with(ui, "messages-square", &title, text, |ui| {
                if no_server {
                    if primary_button(ui, lang.t("Modellserver anlegen …", "Add model server …"), true).clicked() {
                        actions.push(Action::OpenSettingsPage(settings_nav::Page::ModelsServers));
                    }
                } else if primary_button(ui, lang.t("Neuer Chat", "New chat"), true).clicked() {
                    actions.push(Action::NewChat);
                }
            });
        });
    }

    /// Ein Chat: Kopf und Verlauf in der 880-pt-Spalte.
    fn local_ai_chat(&mut self, ui: &mut Ui, id: u64, narrow: bool, actions: &mut Vec<Action>) {
        let lang = self.settings.language;
        let full = ui.max_rect();
        let col_w = full.width().min(CHAT_MAX_W);
        let x0 = full.center().x - col_w / 2.0;
        // Kopf: 48 hoch über die ganze Breite, Inhalt in der Spalte.
        let head = Rect::from_min_size(full.min, Vec2::new(full.width(), 48.0));
        ui.painter().line_segment([head.left_bottom(), head.right_bottom()], ui.visuals().widgets.noninteractive.bg_stroke);
        let body = Rect::from_min_max(Pos2::new(x0, head.max.y), Pos2::new(x0 + col_w, full.max.y));
        let Some(e) = self.entries.get(&id) else { return };
        let name = e.display_name();
        let status = e.status_label(lang);
        let status_c = e.status_color(ui.input(|i| i.time));
        let (server_id, model) = e.meta.chat.as_ref().map(|c| (c.server.clone(), c.model.clone())).unwrap_or_default();
        let server_label = self.settings.llm_servers.iter().find(|s| s.id == server_id).map(|s| s.label().to_string()).unwrap_or_else(|| lang.t("Server fehlt", "server missing").to_string());
        let sys = e.chat.as_ref().and_then(|c| c.file.system_prompt.clone());
        let mut out = chat_ui::ChatOut::default();
        let mut head_act: Option<Action> = None;
        ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_max(Pos2::new(full.min.x + 14.0, head.min.y), Pos2::new(full.max.x - 10.0, head.max.y))), |ui| {
            ui.horizontal_centered(|ui| {
                if narrow && back_button(ui, lang) {
                    self.local_ai.detail = false;
                }
                let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 4.5, status_c);
                let r = ui.add(egui::Label::new(RichText::new(&name).size(15.0).strong()).truncate().sense(Sense::click())).on_hover_text(format!("{name} · {status}\n{}", lang.t("Doppelklick: umbenennen", "Double-click: rename")));
                if r.double_clicked() {
                    head_act = Some(Action::StartRename(id));
                }
                ui.label(RichText::new(format!("#{id}")).small().color(meta_col(ui)));
                ui.add_space(S2);
                // Chips (Entscheidung 6): Modell → Modelle, Systemprompt → Prompts, Wissen (Auswahl wie bisher).
                let m = if model.is_empty() { lang.t("kein Modell", "no model").to_string() } else { model.clone() };
                if ui.add(egui::Button::new(RichText::new(format!("▣ {}", crate::mcp::short(&m, 32))).small()).corner_radius(11.0)).on_hover_text(format!("{server_label} · {m}\n{}", lang.t("In „Modelle“ zeigen (Speicher, Startwerte)", "Show in “Models” (memory, start values)"))).clicked() && !model.is_empty() {
                    self.local_ai.model = Some((server_id.clone(), model.clone()));
                    self.local_ai.view = View::Models;
                    self.local_ai.detail = true;
                }
                if let Some(p) = &sys {
                    if ui.add(egui::Button::new(RichText::new(format!("¶ {}", crate::mcp::short(&p.name, 28))).small()).corner_radius(11.0)).on_hover_text(lang.t("Systemprompt dieses Chats – in „Prompts“ bearbeiten", "System prompt of this chat – edit in “Prompts”")).clicked() {
                        self.sysprompt_ui.want(&p.id);
                        self.local_ai.view = View::Prompts;
                        self.local_ai.detail = true;
                    }
                }
                if let Some(chat) = self.entries.get(&id).and_then(|e| e.chat.as_ref()) {
                    chat_ui::knowledge_chip(ui, id, chat, lang, &mut out);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.menu_button("…", |ui| {
                        for (de, en, a) in [
                            // Einstellungen des Chats (u. a. weitere Ordner, #508).
                            ("Einstellungen …", "Settings …", Action::OpenSessionSettings(id)),
                            ("Umbenennen", "Rename", Action::StartRename(id)),
                            ("Tags …", "Tags …", Action::TagsPrompt(id)),
                            ("In eigenem Fenster öffnen", "Open in own window", Action::LocalAiWindow(id)),
                            ("ID kopieren", "Copy ID", Action::CopyId(id)),
                        ] {
                            if ui.button(lang.t(de, en)).clicked() {
                                head_act = Some(a);
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.button(RichText::new(lang.t("Chat schließen …", "Close chat …")).color(style::danger_soft())).clicked() {
                            head_act = Some(Action::RequestClose(id));
                            ui.close();
                        }
                    });
                    if style::icon_btn_small(ui, SIcon::Detach, &crate::keys::shown(lang.t("In eigenem Fenster öffnen (Strg+Klick in der Liste)", "Open in own window (Ctrl+click in the list)"))).clicked() {
                        head_act = Some(Action::LocalAiWindow(id));
                    }
                    if let Some(chat) = self.entries.get(&id).and_then(|e| e.chat.as_ref()) {
                        chat_ui::context_gauge(ui, id, chat, lang);
                    }
                });
            });
        });
        if let Some(a) = head_act {
            actions.push(a);
        }
        let grab = self.want_focus == Some(id);
        if grab {
            self.want_focus = None;
        }
        let Some(chat) = self.entries.get_mut(&id).and_then(|e| e.chat.as_mut()) else { return };
        let o = chat_ui::chat_body_with(ui, body, id, chat, &model, lang, grab, chat_ui::BodyOpts { local_ai: true, side: Some(Rect::from_min_max(Pos2::new(full.min.x, head.max.y), full.max)) });
        llama_ui::mark_shown(ui.ctx(), id);
        // Auswahl im Kopf (Wissen) und im Verlauf zusammen auswerten.
        let mut o = o;
        if out.knowledge.is_some() {
            o.knowledge = out.knowledge.take();
        }
        chat_out_actions(id, o, actions);
    }
}
