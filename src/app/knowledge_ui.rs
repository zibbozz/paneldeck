//! Wissensdatenbank in der App (#458): Liste der Datenbanken, Hintergrund-Faden, Verwaltungsansicht, MCP- und
//! Chat-Anbindung.
//!
//! **Ansicht:** [`App::knowledge_view`] zeichnet die Verwaltung in ein gegebenes `Ui`. In 3.8.0 stand sie in einem Fenster
//! (Bücher-Knopf der Seitenleiste, Entscheidung 21); seit 3.9.0 ist sie die Ansicht „Wissen“ im Reiter „Local AI“ (#482
//! Entscheidung 15), mit Liste (300 pt) und Detail. Gefiltert wird nach Projekt mit den Projekt-Pillen der Seitenleiste,
//! beginnend beim aktiven Projekt (Entscheidung 16).

// App-Befehle des Bereichs `knowledge` (#527): anlegen, umbenennen, Optionen, Warteschlange.
mod app_cmds;

use super::{style, App};
use crate::knowledge::api::{self, Allowed, ChatKnowledge, ChatMode, Ctx};
use crate::knowledge::registry::{self, BaseInfo, Registry};
use crate::knowledge::search::Mode;
use crate::knowledge::store::JobKind;
use crate::knowledge::worker::{self, BaseCfg, Cmd, Config, Worker};
use crate::knowledge::ModelRef;
use crate::llm::ServerKind;
use crate::state::Lang;
use eframe::egui::{self, Color32, RichText, Ui};
use serde_json::Value;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

type Er = (String, String);

/// Zustand in der App (nicht gespeichert; die Liste steht in `knowledge/bases.json`).
#[derive(Default)]
pub(super) struct KbUi {
    /// Fenster offen.
    pub open: bool,
    reg: Option<Registry>,
    worker: Option<Worker>,
    /// Kennzeichen der zuletzt an den Faden gegebenen Einstellungen.
    cfg_sig: String,
    cfg_at: Option<Instant>,
    status: worker::Status,
    status_gen: u64,
    selected: Option<String>,
    /// Projekt-Filter: `None` = „Allgemein“, sonst Projekt. `filter_set` = schon beim Öffnen auf das aktive Projekt gesetzt.
    filter: Option<u64>,
    filter_set: bool,
    new_name: String,
    rename: String,
    query: String,
    /// 0 = Hybrid, 1 = Volltext, 2 = Vektoren.
    mode: u8,
    results: Vec<api::BaseHit>,
    used: Option<Mode>,
    search_rx: Option<Receiver<Result<api::Found, Er>>>,
    search_err: Option<String>,
    passage: Option<Value>,
    passage_rx: Option<Receiver<Result<Value, Er>>>,
    ask_delete: Option<String>,
    /// Neu aufbauen bestätigen: Datenbank, geschätzte Sekunden.
    ask_rebuild: Option<(String, u64)>,
    /// Hinweis zum Urheberrecht vor dem Einschalten (Entscheidung 24).
    ask_notice: bool,
    /// Fläche der Ansicht (für abgelegte Dateien; die Terminals bekommen sie dann nicht).
    pub drop_rect: Option<egui::Rect>,
}

fn mode_of(m: u8) -> Mode {
    match m {
        1 => Mode::Fulltext,
        2 => Mode::Vector,
        _ => Mode::Hybrid,
    }
}

fn job_label(k: JobKind, lang: Lang) -> &'static str {
    match k {
        JobKind::Vision => lang.t("Bilder", "Images"),
        JobKind::Embed => lang.t("Einbettungen", "Embeddings"),
        JobKind::Extras => lang.t("Stichwörter/Fragen", "Keywords/questions"),
        JobKind::Summary => lang.t("Zusammenfassungen", "Summaries"),
    }
}

/// Dauer lesbar (geschätzt).
fn duration_text(secs: u64, lang: Lang) -> String {
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs.div_ceil(60)),
        _ => match lang {
            Lang::De => format!("{:.1} Std.", secs as f32 / 3600.0),
            Lang::En => format!("{:.1} h", secs as f32 / 3600.0),
        },
    }
}

impl App {
    fn kb_reg(&mut self) -> &mut Registry {
        if self.kb.reg.is_none() {
            let r = Registry::load(&self.dir);
            let empty = Registry::default();
            registry::publish(if self.settings.knowledge.enabled { &r } else { &empty });
            self.kb.reg = Some(r);
        }
        self.kb.reg.as_mut().expect("loaded")
    }

    fn kb_save_reg(&mut self) {
        let dir = self.dir.clone();
        let on = self.settings.knowledge.enabled;
        let r = self.kb_reg().clone();
        if let Err(e) = r.save(&dir) {
            self.notify_text(format!("{}: {e}", self.settings.language.t("Wissensdatenbank", "Knowledge base")));
        }
        let empty = Registry::default();
        registry::publish(if on { &r } else { &empty });
        self.kb.cfg_sig.clear();
    }

    fn kb_save_settings(&mut self) {
        crate::state::save_json(&self.dir.join("settings.json"), &self.settings);
        self.kb.cfg_sig.clear();
    }

    /// Einbettungsmodell aus den Einstellungen (Ziel und Kennzeichen); `None` = keins oder nicht erreichbar.
    fn kb_embedding(&self) -> Option<(crate::knowledge::embed::Target, String)> {
        let cfg = self.settings.knowledge.embedding()?;
        let t = crate::knowledge::embed::resolve(cfg, &self.settings.llm_servers.list, self.settings.language).ok()?;
        Some((t, cfg.signature()))
    }

    /// Text- und Bildmodell einer Datenbank (Standard: das zuletzt gewählte Chat-Modell, Entscheidung 13).
    fn kb_models(&self, b: &BaseInfo) -> BaseCfg {
        let lang = self.settings.language;
        let servers = &self.settings.llm_servers.list;
        let last = self.settings.last_chat_model.as_ref().map(|m| ModelRef { server: m.server.clone(), model: m.model.clone() });
        let text_ref = b.text_model.clone().or(last);
        let vision_ref = b.vision_model.clone().or_else(|| text_ref.clone());
        let resolve = |r: &Option<ModelRef>| r.as_ref().and_then(|r| crate::knowledge::models::resolve(servers, &r.server, &r.model, lang));
        BaseCfg { info: b.clone(), text: resolve(&text_ref), vision: resolve(&vision_ref) }
    }

    /// Jedes Bild: Faden starten/beenden, Einstellungen weitergeben (höchstens einmal je Sekunde neu berechnet).
    pub(super) fn knowledge_poll(&mut self, ctx: &egui::Context) {
        let on = self.settings.knowledge.enabled;
        if !on {
            if let Some(w) = self.kb.worker.take() {
                w.stop();
                registry::publish(&Registry::default());
            }
            return;
        }
        if self.kb.worker.is_none() {
            let c = ctx.clone();
            self.kb.worker = Some(Worker::start(&self.dir, Arc::new(move || c.request_repaint())));
            self.kb.cfg_sig.clear();
            let r = self.kb_reg().clone();
            registry::publish(&r);
        }
        if self.kb.cfg_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) || self.kb.cfg_sig.is_empty() {
            self.kb.cfg_at = Some(Instant::now());
            let reg = self.kb_reg().clone();
            let sig = format!(
                "{}|{}|{}|{:?}|{}",
                serde_json::to_string(&self.settings.knowledge).unwrap_or_default(),
                serde_json::to_string(&reg).unwrap_or_default(),
                serde_json::to_string(&self.settings.llm_servers.list).unwrap_or_default(),
                self.settings.last_chat_model.as_ref().map(|m| (&m.server, &m.model)),
                self.settings.language.t("de", "en"),
            );
            if sig != self.kb.cfg_sig {
                self.kb.cfg_sig = sig;
                let cfg = Config {
                    bases: reg.bases.iter().map(|b| self.kb_models(b)).collect(),
                    embedding: self.kb_embedding(),
                    paused: self.settings.knowledge.paused,
                    enabled: true,
                    lang: Some(self.settings.language),
                };
                if let Some(w) = &self.kb.worker {
                    w.configure(cfg);
                }
            }
        }
        if let Some(w) = &self.kb.worker {
            let g = w.generation();
            if g != self.kb.status_gen {
                self.kb.status_gen = g;
                self.kb.status = w.status();
            }
        }
        if let Some(rx) = &self.kb.search_rx {
            if let Ok(r) = rx.try_recv() {
                self.kb.search_rx = None;
                match r {
                    Ok(f) => {
                        self.kb.results = f.hits;
                        self.kb.used = f.mode_used;
                        self.kb.search_err = None;
                    }
                    Err((_, e)) => {
                        self.kb.results.clear();
                        self.kb.search_err = Some(e);
                    }
                }
            }
        }
        if let Some(rx) = &self.kb.passage_rx {
            if let Ok(r) = rx.try_recv() {
                self.kb.passage_rx = None;
                self.kb.passage = Some(r.unwrap_or_else(|(_, e)| serde_json::json!({"error": e})));
            }
        }
    }

    fn kb_send(&self, cmd: Cmd) {
        if let Some(w) = &self.kb.worker {
            w.send(cmd);
        }
    }

    /// Sicht eines Aufrufers (MCP, Chat, lokaler Agenten-Modus #328). `chosen` = im eigenen Chat gewählte Datenbank.
    pub(super) fn knowledge_ctx(&mut self, caller: Option<u64>, how: &str, chosen: Option<(&str, bool)>) -> Ctx {
        let reg = self.kb_reg().clone();
        let (m, who) = self.access_for(caller, how);
        let level_of = |p: Option<u64>| match p {
            Some(p) => m.sidebar(who, p),
            None => m.general(who),
        };
        let names = |id: u64| self.projects.iter().find(|p| p.id == id).map(|p| p.name.clone());
        let bases = api::visible(&reg.bases, &level_of, &names, chosen);
        Ctx { data: self.dir.clone(), bases, embedding: self.kb_embedding(), lang: self.settings.language, cancel: Arc::new(AtomicBool::new(false)) }
    }

    /// Sicht für ein MCP-Werkzeug (`how` = `mcp` oder `chat`): ausgeschaltet = `knowledge_off`. Ein Chat sieht zusätzlich
    /// die für ihn gewählte Datenbank – private Dokumente nur, wenn kein Agent die Runde ausgelöst hat (sonst könnte ein
    /// Agent sie über den Chat lesen).
    pub(super) fn knowledge_ctx_for(&mut self, caller: Option<u64>, how: &str) -> Result<Ctx, Er> {
        if !self.settings.knowledge.enabled {
            return Err((
                crate::knowledge::agent::OFF_CODE.into(),
                self.settings.language.t("Die Wissensdatenbank ist ausgeschaltet (Einstellungen → Modelle → Wissensdatenbank).", "The knowledge base is switched off (Settings → Models → Knowledge base).").into(),
            ));
        }
        let chosen = caller.filter(|_| how == "chat").and_then(|c| self.chat_knowledge(c)).map(|k| (k.base, super::taint::ancestors(&self.entries, caller).is_empty()));
        Ok(self.knowledge_ctx(caller, how, chosen.as_ref().map(|(b, p)| (b.as_str(), *p))))
    }

    fn chat_knowledge(&self, chat: u64) -> Option<ChatKnowledge> {
        self.entries.get(&chat).and_then(|e| e.chat.as_ref()).and_then(|c| c.file.knowledge.clone())
    }

    /// Hat die Unterhaltung eine Datenbank im Werkzeug-Modus (`AgentEnv::knowledge`)?
    pub(in crate::app) fn knowledge_tool_mode(&self, chat: u64) -> bool {
        self.settings.knowledge.enabled && self.chat_knowledge(chat).is_some_and(|k| k.mode == ChatMode::Tool)
    }

    /// Agentenmodus (#328; Entscheidung zu #458 vom 2026-12-04): Hauptagent, Explore und Plan dürfen die Wissensdatenbank
    /// nur lesend durchsuchen (`AgentEnv::knowledge_agent`). Angeboten wird das nur, wenn der Chat im Agentenmodus ist,
    /// die Wissensdatenbank eingeschaltet ist und der Chat mindestens eine Datenbank sehen darf – dieselbe Sicht wie bei der
    /// Ausführung ([`App::knowledge_ctx_for`]): eine private Datenbank nur, wenn sie im eigenen Chat gewählt ist (ihre
    /// privaten Dokumente nur ohne auslösenden Agenten), sonst je nach Zugriff auf das Projekt.
    pub(in crate::app) fn knowledge_for_agent(&self, chat: u64) -> bool {
        if !self.settings.knowledge.enabled || !self.entries.get(&chat).and_then(|e| e.chat.as_ref()).is_some_and(|c| c.agent_on()) {
            return false;
        }
        let Some(reg) = self.kb.reg.as_ref() else { return false };
        if reg.bases.is_empty() {
            return false;
        }
        let chosen = self.chat_knowledge(chat).map(|k| (k.base, super::taint::ancestors(&self.entries, Some(chat)).is_empty()));
        let (m, who) = self.access_for(Some(chat), "chat");
        let level_of = |p: Option<u64>| match p {
            Some(p) => m.sidebar(who, p),
            None => m.general(who),
        };
        !api::visible(&reg.bases, &level_of, &|_| None, chosen.as_ref().map(|(b, p)| (b.as_str(), *p))).is_empty()
    }

    /// Wissensdatenbank für die nächste Antwort des Chats.
    pub(super) fn knowledge_turn(&self, chat: u64) -> Option<api::TurnKnowledge> {
        if !self.settings.knowledge.enabled {
            return None;
        }
        let k = self.chat_knowledge(chat)?;
        let reg = self.kb.reg.as_ref()?;
        let info = reg.get(&k.base)?;
        let private_ok = super::taint::ancestors(&self.entries, Some(chat)).is_empty();
        let (m, who) = self.access_for(Some(chat), "chat");
        let level_of = |p: Option<u64>| match p {
            Some(p) => m.sidebar(who, p),
            None => m.general(who),
        };
        let names = |id: u64| self.projects.iter().find(|p| p.id == id).map(|p| p.name.clone());
        let bases = api::visible(&reg.bases, &level_of, &names, Some((&k.base, private_ok)));
        let base = bases.iter().find(|b| b.id == k.base)?.clone();
        let ctx = Ctx { data: self.dir.clone(), bases, embedding: self.kb_embedding(), lang: self.settings.language, cancel: Arc::new(AtomicBool::new(false)) };
        Some(api::TurnKnowledge { ctx, base, mode: k.mode, auto_chunks: self.settings.knowledge.auto_chunks as usize, chunk_tokens: info.chunk_tokens as usize })
    }

    /// Wahl im Kopf des Chats übernehmen und speichern.
    pub(super) fn knowledge_chat_select(&mut self, chat: u64, sel: Option<ChatKnowledge>) {
        if let Some(c) = self.entries.get_mut(&chat).and_then(|e| e.chat.as_mut()) {
            c.file.knowledge = sel;
        }
        self.save_chat(chat);
    }

    /// Abschnitt öffnen (Quellenliste im Chat, Treffer der Suche).
    pub(super) fn knowledge_open_passage(&mut self, ctx: &egui::Context, base: &str, chunk: i64) {
        self.kb.open = true;
        self.kb.selected = Some(base.to_string());
        let all = self.kb_own_ctx();
        let (tx, rx) = std::sync::mpsc::channel();
        let (b, c2) = (base.to_string(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(api::read(&all, &b, chunk, 1));
            c2.request_repaint();
        });
        self.kb.passage = None;
        self.kb.passage_rx = Some(rx);
    }

    /// Sicht der eigenen Oberfläche: alle Datenbanken samt privater Dokumente.
    fn kb_own_ctx(&mut self) -> Ctx {
        let reg = self.kb_reg().clone();
        let names = |id: u64| self.projects.iter().find(|p| p.id == id).map(|p| p.name.clone());
        let bases = reg.bases.iter().map(|b| Allowed { id: b.id.clone(), name: b.name.clone(), project: b.project, project_name: b.project.and_then(names), include_private: true }).collect();
        Ctx { data: self.dir.clone(), bases, embedding: self.kb_embedding(), lang: self.settings.language, cancel: Arc::new(AtomicBool::new(false)) }
    }

    /// Sprungwunsch (`KbUi::open`: Einstellungen, Textstelle aus einem Chat) einlösen: seit 3.9.0 zeigt Local AI → Wissen
    /// die Verwaltung (#482 Entscheidung 15) statt eines eigenen Fensters. Läuft jedes Bild vor dem Zeichnen; die
    /// Ablagefläche gilt nur, solange die Ansicht gezeichnet wird.
    pub(super) fn knowledge_goto(&mut self) {
        self.kb.drop_rect = None;
        if self.kb.open {
            self.kb.open = false;
            self.local_ai_goto(super::local_ai::View::Knowledge);
        }
    }

    /// Zahl an der Pille „Wissen“ (#482): Fortschritt in Prozent, solange im Hintergrund indexiert wird (sonst nichts).
    pub(super) fn knowledge_badge(&self) -> Option<String> {
        if !self.settings.knowledge.enabled {
            return None;
        }
        let st = &self.kb.status;
        let busy: Vec<&worker::BaseStatus> = st.bases.values().filter(|b| b.open_total() > 0).collect();
        if busy.is_empty() && st.importing == 0 && st.current.is_none() {
            return None;
        }
        let (done, all) = busy.iter().fold((0i64, 0i64), |(d, a), b| (d + b.vectors, a + b.chunks));
        Some(badge_percent(done, all))
    }

    /// Local AI → Wissen (#482): links Projekt-Pillen, „Neue Wissensbasis“ und die Datenbanken (300 pt), rechts die gewählte.
    /// Schmale Fenster (< 820 pt): erst die Liste, dann die Datenbank mit „← Zurück“.
    pub(super) fn knowledge_view(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        self.kb.drop_rect = Some(ui.max_rect());
        super::tutorial::spot_rect(ui, super::tutorial::Spot::LocalAiKnowledge, ui.max_rect());
        if !self.settings.knowledge.enabled {
            egui::ScrollArea::vertical().id_salt("kb_off").auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(24.0);
                self.kb_off_view(ui);
            });
            return;
        }
        if !self.kb.filter_set {
            self.kb.filter_set = true;
            self.kb.filter = Some(self.active_project);
        }
        // Abgelegte Dateien: in die gewählte Datenbank.
        let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| {
            let over = i.pointer.hover_pos().is_some_and(|p| ui.max_rect().contains(p));
            if over { i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect() } else { Vec::new() }
        });
        if !dropped.is_empty() {
            match self.kb.selected.clone() {
                Some(b) => self.kb_send(Cmd::Import { base: b, paths: dropped }),
                None => self.notify_text(lang.t("Erst eine Wissensdatenbank wählen oder anlegen.", "Choose or create a knowledge base first.").into()),
            }
        }
        let reg = self.kb_reg().clone();
        let shown: Vec<BaseInfo> = reg.bases.iter().filter(|b| b.project == self.kb.filter).cloned().collect();
        if self.kb.selected.as_ref().is_some_and(|s| !shown.iter().any(|b| &b.id == s)) {
            self.kb.selected = None;
        }
        if self.kb.selected.is_none() {
            self.kb.selected = shown.first().map(|b| b.id.clone());
        }
        let narrow = ui.ctx().content_rect().width() < super::local_ai::ONE_COLUMN;
        let show_list = !narrow || !self.local_ai.detail;
        let show_detail = !narrow || self.local_ai.detail;
        if show_list {
            let list = |ui: &mut Ui, app: &mut App| app.kb_list_column(ui, &shown);
            if narrow {
                list(ui, self);
            } else {
                let fill = super::local_ai::list_fill(ui);
                egui::SidePanel::left(style::salted(egui::Id::new("kb_list")))
                    .resizable(true)
                    .default_width(300.0)
                    .width_range(260.0..=460.0)
                    .frame(egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(10, 10)))
                    .show_inside(ui, |ui| super::panels::fixed_body(ui, |ui| list(ui, self)));
            }
        }
        if show_detail {
            egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(16, 10))).show_inside(ui, |ui| {
                if narrow && super::local_ai::back_button(ui, lang) {
                    self.local_ai.detail = false;
                }
                egui::ScrollArea::vertical().id_salt("kb_main").auto_shrink([false, false]).show(ui, |ui| match self.kb.selected.clone().and_then(|id| reg.get(&id).cloned()) {
                    Some(b) => self.kb_base_view(ui, b),
                    None => {
                        let project = match self.kb.filter {
                            Some(id) => self.projects.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_default(),
                            None => lang.t("Allgemein", "General").to_string(),
                        };
                        let title = match lang {
                            Lang::De => format!("Keine Wissensbasis in {project}"),
                            Lang::En => format!("No knowledge base in {project}"),
                        };
                        super::local_ai::empty_state(ui, "library", &title, lang.t(
                            "Lege links eine Wissensbasis an und ziehe Dateien hierher (PDF, EPUB, TXT, Markdown, JPG, PNG). Alles bleibt auf diesem Rechner.",
                            "Create a knowledge base on the left and drop files here (PDF, EPUB, TXT, Markdown, JPG, PNG). Everything stays on this computer.",
                        ));
                    }
                });
            });
        }
        self.kb_dialogs(ui);
    }

    /// Linke Spalte der Ansicht „Wissen“: Projekt-Pillen, neue Datenbank, Liste, Hintergrund.
    fn kb_list_column(&mut self, ui: &mut Ui, shown: &[BaseInfo]) {
        let lang = self.settings.language;
        self.kb_project_pills(ui);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 70.0).max(80.0);
            ui.add(egui::TextEdit::singleline(&mut self.kb.new_name).hint_text(lang.t("Name der neuen Wissensbasis", "Name of the new knowledge base")).desired_width(w));
            let ok = !registry::clean_name(&self.kb.new_name).is_empty();
            if ui
                .add_enabled(ok, egui::Button::new(lang.t("Anlegen", "Create")))
                .on_hover_text(lang.t("Neue Wissensbasis im gewählten Bereich; das Projekt lässt sich danach ändern.", "New knowledge base in the chosen area; the project can be changed afterwards."))
                .on_disabled_hover_text(lang.t("Erst einen Namen eingeben.", "Enter a name first."))
                .clicked()
            {
                let name = std::mem::take(&mut self.kb.new_name);
                let created = self.kb_reg().add(&name);
                self.kb.created_hook(&created);
                // Gehört gleich zum gewählten Bereich (Entscheidung 16: Pillen wie in der Seitenleiste).
                let project = self.kb.filter;
                if project.is_some() {
                    if let Some(b) = self.kb_reg().bases.iter_mut().find(|b| b.id == created) {
                        b.project = project;
                    }
                }
                self.kb_save_reg();
                self.kb.selected = Some(created);
                self.local_ai.detail = true;
            }
        });
        ui.add_space(8.0);
        egui::ScrollArea::vertical().id_salt("kb_bases").auto_shrink([false, false]).max_height((ui.available_height() - 110.0).max(80.0)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            if shown.is_empty() {
                ui.label(RichText::new(lang.t("Keine Wissensbasis in diesem Bereich.", "No knowledge base in this area.")).color(super::local_ai::meta_col(ui)));
            }
            for b in shown {
                let st = self.kb.status.bases.get(&b.id);
                let docs = st.map(|s| s.docs.len()).unwrap_or(0);
                let chunks = st.map(|s| s.chunks).unwrap_or(0);
                let open = st.map(|s| s.open_total()).unwrap_or(0);
                let error = st.and_then(|s| s.error.clone());
                let sel = self.kb.selected.as_deref() == Some(b.id.as_str());
                let meta = match lang {
                    Lang::De => format!("{docs} Dokumente · {chunks} Abschnitte"),
                    Lang::En => format!("{docs} documents · {chunks} chunks"),
                };
                let (status, col) = if error.is_some() {
                    (lang.t("Fehler", "error").to_string(), style::ui().error)
                } else if open > 0 && self.settings.knowledge.paused {
                    (lang.t("angehalten", "paused").to_string(), style::ui().warning)
                } else if open > 0 {
                    (format!("{} {}", lang.t("indexiert", "indexing"), badge_percent(st.map_or(0, |s| s.vectors), chunks)), style::accent())
                } else {
                    (lang.t("bereit", "ready").to_string(), style::ui().success)
                };
                let r = super::local_ai::list_row(ui, ("kb_row", b.id.as_str()), sel, "library", &b.name, &meta, Some((&status, col)), b.private);
                if r.clicked() {
                    self.kb.selected = Some(b.id.clone());
                    self.kb.results.clear();
                    self.kb.passage = None;
                    self.local_ai.detail = true;
                }
            }
        });
        ui.add_space(8.0);
        self.kb_queue_box(ui);
    }

    /// Ausgeschaltet: Erklärung und Einschalten (mit dem einmaligen Hinweis zum Urheberrecht).
    fn kb_off_view(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        ui.label(lang.t(
            "Die Wissensdatenbank macht Bücher und Dokumente (PDF, EPUB, TXT, Markdown, Bilder) für deine lokalen Modelle und – auf Wunsch – für Agenten durchsuchbar. Alles bleibt auf diesem Rechner; Originale werden nur verknüpft, nie kopiert.",
            "The knowledge base makes books and documents (PDF, EPUB, TXT, Markdown, images) searchable for your local models and – if you want – for agents. Everything stays on this computer; originals are only referenced, never copied.",
        ));
        ui.add_space(6.0);
        if ui.button(lang.t("Wissensdatenbank einschalten …", "Switch on the knowledge base …")).clicked() {
            if self.settings.knowledge.notice_seen {
                self.settings.knowledge.enabled = true;
                self.kb_save_settings();
            } else {
                self.kb.ask_notice = true;
            }
        }
        self.kb_dialogs(ui);
    }

    /// Projekt-Pillen wie in der Seitenleiste, dazu „Allgemein“.
    fn kb_project_pills(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let reg = self.kb_reg().clone();
        let count = |p: Option<u64>| reg.bases.iter().filter(|b| b.project == p).count();
        let projects: Vec<(u64, String, [u8; 3])> = self.projects.iter().map(|p| (p.id, p.name.clone(), p.color)).collect();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::new(4.0, 4.0);
            // „Allgemein“ zuerst (#482 Entwurf §4.4), dann die Projekte wie in der Seitenleiste.
            if style::pill_ex(ui, lang.t("Allgemein", "General"), Some(count(None)), style::dim(ui), self.kb.filter.is_none(), false).clicked() {
                self.kb.filter = None;
            }
            for (id, name, c) in projects {
                if style::pill_ex(ui, &name, Some(count(Some(id))), Color32::from_rgb(c[0], c[1], c[2]), self.kb.filter == Some(id), false).clicked() {
                    self.kb.filter = Some(id);
                }
            }
        });
    }

    /// Fortschritt, Pause, Abbrechen.
    fn kb_queue_box(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let st = self.kb.status.clone();
        ui.label(RichText::new(lang.t("Hintergrund", "Background")).strong());
        match &st.current {
            Some((b, what)) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(format!("{what} ({b})")).small());
                });
            }
            None => {
                ui.label(RichText::new(lang.t("Nichts zu tun.", "Nothing to do.")).small().color(style::dim(ui)));
            }
        }
        let paused = self.settings.knowledge.paused;
        let label = if paused { lang.t("Fortsetzen", "Resume") } else { lang.t("Pausieren", "Pause") };
        if ui.button(label).on_hover_text(lang.t("Hält die langsamen Schritte an (Bilder, Einbettungen, Extras). Die Volltextsuche geht immer; die Warteschlange bleibt auch nach einem Neustart erhalten.", "Holds the slow steps (images, embeddings, extras). Full-text search always works; the queue survives a restart.")).clicked() {
            self.settings.knowledge.paused = !paused;
            self.kb_save_settings();
        }
        if let Some((b, e)) = &st.last_error {
            ui.label(RichText::new(format!("{b}: {e}")).small().color(style::ui().warning));
        }
    }

    fn kb_base_view(&mut self, ui: &mut Ui, b: BaseInfo) {
        let lang = self.settings.language;
        let st = self.kb.status.bases.get(&b.id).cloned().unwrap_or_default();
        let mut info = b.clone();
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.heading(&b.name);
            ui.label(RichText::new(format!("{} · {} {} · {:.1} MB", b.id, st.chunks, lang.t("Abschnitte", "chunks"), st.size as f64 / 1_048_576.0)).small().color(style::dim(ui)));
        });
        // Import
        ui.horizontal(|ui| {
            if ui.button(lang.t("Dateien hinzufügen …", "Add files …")).clicked() {
                let paths = crate::platform::notify::pick_documents(crate::knowledge::extract::Kind::EXTENSIONS);
                if !paths.is_empty() {
                    self.kb_send(Cmd::Import { base: b.id.clone(), paths });
                }
            }
            ui.label(RichText::new(lang.t("oder hierher ziehen · PDF, EPUB, TXT, MD, JPG, PNG", "or drop them here · PDF, EPUB, TXT, MD, JPG, PNG")).small().color(style::dim(ui)));
        });
        // Warteschlange dieser Datenbank
        let open: Vec<String> = st.open.iter().filter(|(_, n)| *n > 0).map(|(k, n)| format!("{} {n}", job_label(*k, lang))).collect();
        ui.horizontal_wrapped(|ui| {
            if open.is_empty() {
                ui.label(RichText::new(lang.t("Keine offenen Schritte.", "No pending steps.")).small().color(style::dim(ui)));
            } else {
                ui.label(RichText::new(format!("{}: {}", lang.t("Offen", "Pending"), open.join(" · "))).small());
                if ui.small_button(lang.t("Abbrechen", "Cancel")).on_hover_text(lang.t("Leert die Warteschlange dieser Datenbank (Volltext bleibt).", "Empties the queue of this base (full text stays).")).clicked() {
                    self.kb_send(Cmd::CancelBase { base: b.id.clone() });
                }
            }
            if st.failed > 0 {
                ui.label(RichText::new(format!("{} {}", st.failed, lang.t("fehlgeschlagen", "failed"))).small().color(style::ui().warning));
                if ui.small_button(lang.t("Erneut versuchen", "Retry")).clicked() {
                    self.kb_send(Cmd::RetryFailed { base: b.id.clone() });
                }
            }
        });
        // Einbettungen passend zum eingestellten Modell? (Entscheidung 12: erst fragen, dann neu aufbauen)
        let cur = self.settings.knowledge.embedding().map(|e| e.signature()).unwrap_or_default();
        if !cur.is_empty() && !st.embed_sig.is_empty() && st.embed_sig != cur {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(lang.t("Die Vektoren stammen von einem anderen Einbettungsmodell – die Vektorsuche ist hier aus.", "The vectors come from another embedding model – vector search is off here.")).small().color(style::ui().warning));
                if ui.small_button(lang.t("Neu aufbauen …", "Rebuild …")).clicked() {
                    let secs = worker::rebuild_estimate(st.chunks, self.kb.status.secs_per_embedding);
                    self.kb.ask_rebuild = Some((b.id.clone(), secs));
                }
            });
        } else if cur.is_empty() {
            ui.label(RichText::new(lang.t("Ohne Einbettungsmodell nur Volltextsuche (Einstellungen → Modelle → Wissensdatenbank).", "Without an embedding model only full-text search (Settings → Models → Knowledge base).")).small().color(style::dim(ui)));
        } else if st.chunks > 0 {
            ui.label(RichText::new(format!("{}: {}/{}", lang.t("Vektoren", "Vectors"), st.vectors, st.chunks)).small().color(style::dim(ui)));
        }
        ui.separator();
        // Dokumente
        ui.label(RichText::new(lang.t("Dokumente", "Documents")).strong());
        if st.docs.is_empty() {
            ui.label(RichText::new(lang.t("Noch keine.", "None yet.")).small().color(style::dim(ui)));
        }
        egui::Grid::new(("kb_docs", &b.id)).striped(true).num_columns(5).show(ui, |ui| {
            for d in &st.docs {
                let title = crate::knowledge::clean_text(&d.title, 80);
                ui.label(title).on_hover_text(&d.path);
                let mut meta = vec![d.kind.to_uppercase()];
                if let Some(p) = d.pages {
                    meta.push(format!("{p} {}", lang.t("S.", "p.")));
                }
                meta.push(format!("{} {}", d.chunks, lang.t("Abschn.", "chunks")));
                ui.label(RichText::new(meta.join(" · ")).small());
                let status = match d.status.as_str() {
                    "ready" if d.images_skipped > 0 => RichText::new(format!("{} ({} {})", lang.t("bereit", "ready"), d.images_skipped, lang.t("Bilder übersprungen", "images skipped"))).small().color(style::ui().warning),
                    "ready" => RichText::new(lang.t("bereit", "ready")).small(),
                    "importing" => RichText::new(lang.t("wird gelesen …", "reading …")).small(),
                    _ => RichText::new(format!("{}: {}", lang.t("Fehler", "Error"), d.error.clone().unwrap_or_default())).small().color(style::ui().warning),
                };
                ui.label(status).on_hover_text(lang.t("Übersprungene Bilder: kein Modell mit Bildverständnis, Format ohne Decoder (JBIG2, CCITT, JPEG 2000) oder zu groß.", "Skipped images: no model with vision, a format without a decoder (JBIG2, CCITT, JPEG 2000) or too large."));
                let mut private = d.private;
                if ui.checkbox(&mut private, lang.t("privat", "private")).on_hover_text(lang.t("Für Agenten über MCP unsichtbar, im eigenen Chat nutzbar.", "Invisible to agents over MCP, usable in your own chat.")).changed() {
                    self.kb_send(Cmd::SetDocPrivate { base: b.id.clone(), doc: d.id, private });
                }
                ui.horizontal(|ui| {
                    if ui.small_button("↻").on_hover_text(lang.t("Neu einlesen", "Read again")).clicked() {
                        self.kb_send(Cmd::Reimport { base: b.id.clone(), doc: d.id });
                    }
                    if ui.small_button("✕").on_hover_text(lang.t("Aus der Datenbank entfernen (die Datei bleibt)", "Remove from the base (the file stays)")).clicked() {
                        self.kb_send(Cmd::RemoveDoc { base: b.id.clone(), doc: d.id });
                    }
                });
                ui.end_row();
            }
        });
        ui.separator();
        // Suche
        ui.label(RichText::new(lang.t("Suchen", "Search")).strong());
        let go = ui
            .horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.kb.query).hint_text(lang.t("Frage oder Stichwörter", "Question or keywords")).desired_width(320.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                egui::ComboBox::from_id_salt(("kb_mode", &b.id)).selected_text(mode_of(self.kb.mode).as_str()).show_ui(ui, |ui| {
                    for (i, m) in [Mode::Hybrid, Mode::Fulltext, Mode::Vector].into_iter().enumerate() {
                        ui.selectable_value(&mut self.kb.mode, i as u8, m.as_str());
                    }
                });
                ui.button(lang.t("Suchen", "Search")).clicked() || enter
            })
            .inner;
        if go && !self.kb.query.trim().is_empty() {
            let all = self.kb_own_ctx();
            let (tx, rx) = std::sync::mpsc::channel();
            let (q, mode, base, c2) = (self.kb.query.clone(), mode_of(self.kb.mode), b.id.clone(), ui.ctx().clone());
            std::thread::spawn(move || {
                let _ = tx.send(api::search(&all, &q, mode, 10, Some(&base), None));
                c2.request_repaint();
            });
            self.kb.search_rx = Some(rx);
        }
        if self.kb.search_rx.is_some() {
            ui.spinner();
        }
        if let Some(e) = &self.kb.search_err {
            ui.label(RichText::new(e).small().color(style::ui().warning));
        }
        if let Some(m) = self.kb.used.filter(|_| !self.kb.results.is_empty()) {
            ui.label(RichText::new(format!("{} {}", self.kb.results.len(), m.as_str())).small().color(style::dim(ui)));
        }
        let mut open_chunk = None;
        for h in &self.kb.results {
            ui.group(|ui| {
                ui.set_width(ui.available_width());
                if ui.link(h.citation(lang == Lang::De)).clicked() {
                    open_chunk = Some(h.hit.chunk.id);
                }
                let snippet: String = h.hit.chunk.text.chars().take(320).collect();
                ui.label(RichText::new(crate::knowledge::clean_text(&snippet, 400)).small());
            });
        }
        if let Some(c) = open_chunk {
            let ctx = ui.ctx().clone();
            self.knowledge_open_passage(&ctx, &b.id, c);
        }
        if let Some(p) = &self.kb.passage {
            ui.separator();
            ui.label(RichText::new(lang.t("Textstelle", "Passage")).strong());
            if let Some(e) = p.get("error").and_then(Value::as_str) {
                ui.label(RichText::new(e).color(style::ui().warning));
            } else {
                ui.label(RichText::new(p["citation"].as_str().unwrap_or("")).strong());
                for part in p["before"].as_array().into_iter().flatten() {
                    ui.label(RichText::new(part["text"].as_str().unwrap_or("")).small().color(style::dim(ui)));
                }
                ui.label(p["chunk"]["text"].as_str().unwrap_or(""));
                for part in p["after"].as_array().into_iter().flatten() {
                    ui.label(RichText::new(part["text"].as_str().unwrap_or("")).small().color(style::dim(ui)));
                }
                if let Some(s) = p["chapter_summary"].as_str() {
                    ui.label(RichText::new(format!("{}: {s}", lang.t("Kapitel", "Chapter"))).small().italics());
                }
            }
            if ui.small_button(lang.t("Schließen", "Close")).clicked() {
                self.kb.passage = None;
            }
        }
        ui.separator();
        // Einstellungen der Datenbank
        egui::CollapsingHeader::new(lang.t("Einstellungen dieser Datenbank", "Settings of this base")).id_salt(("kb_cfg", &b.id)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(lang.t("Name", "Name"));
                if self.kb.rename.is_empty() {
                    self.kb.rename = b.name.clone();
                }
                ui.text_edit_singleline(&mut self.kb.rename);
                let n = registry::clean_name(&self.kb.rename);
                if ui.add_enabled(!n.is_empty() && n != b.name, egui::Button::new(lang.t("Umbenennen", "Rename"))).clicked() {
                    info.name = n;
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label(lang.t("Projekt", "Project"));
                let cur = info.project.and_then(|p| self.projects.iter().find(|x| x.id == p)).map(|p| p.name.clone()).unwrap_or_else(|| lang.t("Allgemein", "General").into());
                egui::ComboBox::from_id_salt(("kb_project", &b.id)).selected_text(cur).show_ui(ui, |ui| {
                    changed |= ui.selectable_value(&mut info.project, None, lang.t("Allgemein", "General")).changed();
                    for p in &self.projects {
                        changed |= ui.selectable_value(&mut info.project, Some(p.id), &p.name).changed();
                    }
                });
            })
            .response
            .on_hover_text(lang.t("Agenten sehen die Datenbank nur mit Zugriff auf dieses Projekt.", "Agents only see the base with access to this project."));
            changed |= ui.checkbox(&mut info.private, lang.t("Privat (für Agenten über MCP unsichtbar, im eigenen Chat nutzbar)", "Private (invisible to agents over MCP, usable in your own chat)")).changed();
            changed |= ui.checkbox(&mut info.backup, lang.t("In die Komplett-Sicherung aufnehmen (Originale werden nie kopiert)", "Include in the full backup (originals are never copied)")).changed();
            ui.add_space(4.0);
            ui.label(RichText::new(lang.t("Für neue Importe:", "For new imports:")).small().color(style::dim(ui)));
            changed |= ui.add(egui::Slider::new(&mut info.chunk_tokens, registry::CHUNK_TOKENS_RANGE.0..=registry::CHUNK_TOKENS_RANGE.1).text(lang.t("Tokens je Abschnitt", "tokens per chunk"))).changed();
            changed |= ui.add(egui::Slider::new(&mut info.overlap_percent, registry::OVERLAP_RANGE.0..=registry::OVERLAP_RANGE.1).text(lang.t("% Überlappung", "% overlap"))).changed();
            changed |= ui.add(egui::Slider::new(&mut info.questions, registry::QUESTIONS_RANGE.0..=registry::QUESTIONS_RANGE.1).text(lang.t("erzeugte Fragen je Abschnitt", "generated questions per chunk"))).changed();
            changed |= ui.checkbox(&mut info.keywords, lang.t("Stichwörter erzeugen", "Generate keywords")).changed();
            changed |= ui.checkbox(&mut info.summaries, lang.t("Kapitel zusammenfassen", "Summarise chapters")).changed();
            changed |= self.kb_model_pick(ui, &b.id, "text", lang.t("Textmodell für Extras", "Text model for extras"), &mut info.text_model);
            changed |= self.kb_model_pick(ui, &b.id, "vision", lang.t("Modell für Bilder", "Model for images"), &mut info.vision_model);
            ui.label(RichText::new(lang.t("Ohne Modell mit Bildverständnis werden Bilder übersprungen und markiert.", "Without a model with vision, images are skipped and marked.")).small().color(style::dim(ui)));
            if ui.button(lang.t("Fehlende Extras nachholen", "Generate missing extras")).clicked() {
                self.kb_send(Cmd::QueueExtras { base: b.id.clone() });
            }
            ui.add_space(6.0);
            if ui.button(RichText::new(lang.t("Datenbank löschen …", "Delete base …")).color(style::ui().warning)).clicked() {
                self.kb.ask_delete = Some(b.id.clone());
            }
        });
        if changed && info != b {
            info.sanitize();
            if let Some(x) = self.kb_reg().get_mut(&b.id) {
                *x = info;
            }
            self.kb.rename.clear();
            self.kb_save_reg();
        }
    }

    /// Modell wählen (`None` = Standard: das zuletzt gewählte Chat-Modell bzw. das Textmodell).
    fn kb_model_pick(&self, ui: &mut Ui, base: &str, which: &str, label: &str, value: &mut Option<ModelRef>) -> bool {
        let lang = self.settings.language;
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(label);
            let cur = value.as_ref().map(|m| m.model.clone()).unwrap_or_else(|| lang.t("Standard", "Default").into());
            egui::ComboBox::from_id_salt(("kb_model", base, which)).selected_text(cur).show_ui(ui, |ui| {
                changed |= ui.selectable_value(value, None, lang.t("Standard", "Default")).changed();
                for s in self.settings.llm_servers.list.iter() {
                    for m in &s.models {
                        let r = Some(ModelRef { server: s.id.clone(), model: m.name.clone() });
                        changed |= ui.selectable_value(value, r, format!("{} · {}", m.name, s.name)).changed();
                    }
                }
            });
        });
        changed
    }

    /// Rückfragen: Hinweis zum Urheberrecht, Löschen, Neu aufbauen.
    fn kb_dialogs(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let ctx = ui.ctx().clone();
        if self.kb.ask_notice {
            let mut close = false;
            egui::Modal::new(egui::Id::new("kb_notice")).show(&ctx, |ui| {
                ui.set_max_width(460.0);
                ui.heading(lang.t("Hinweis zum Urheberrecht", "Copyright notice"));
                ui.label(lang.t(
                    "Importiere nur Bücher und Dokumente, die du nutzen darfst. Die Wissensdatenbank speichert Text und Auszüge auf diesem Rechner; die Originale bleiben, wo sie sind. Gib geschützte Inhalte nicht über Agenten oder Chats weiter, wenn dir das nicht erlaubt ist.",
                    "Only import books and documents you are allowed to use. The knowledge base stores text and excerpts on this computer; the originals stay where they are. Do not pass protected content on through agents or chats unless you are allowed to.",
                ));
                ui.horizontal(|ui| {
                    if ui.button(lang.t("Verstanden, einschalten", "Understood, switch on")).clicked() {
                        self.settings.knowledge.notice_seen = true;
                        self.settings.knowledge.enabled = true;
                        close = true;
                    }
                    if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                        close = true;
                    }
                });
            });
            if close {
                self.kb.ask_notice = false;
                self.kb_save_settings();
                let r = self.kb_reg().clone();
                let empty = Registry::default();
                registry::publish(if self.settings.knowledge.enabled { &r } else { &empty });
            }
        }
        if let Some(id) = self.kb.ask_delete.clone() {
            let name = self.kb_reg().get(&id).map(|b| b.name.clone()).unwrap_or_default();
            let mut close = false;
            egui::Modal::new(egui::Id::new("kb_delete")).show(&ctx, |ui| {
                ui.heading(lang.t("Datenbank löschen?", "Delete knowledge base?"));
                ui.label(match lang {
                    Lang::De => format!("„{name}“ mit allen Abschnitten, Vektoren und Zusammenfassungen löschen? Die Originaldateien bleiben."),
                    Lang::En => format!("Delete “{name}” with all chunks, vectors and summaries? The original files stay."),
                });
                ui.horizontal(|ui| {
                    if ui.button(RichText::new(lang.t("Löschen", "Delete")).color(style::ui().warning)).clicked() {
                        self.kb_send(Cmd::DeleteBase { base: id.clone() });
                        self.kb_reg().bases.retain(|b| b.id != id);
                        self.kb_save_reg();
                        self.kb.selected = None;
                        close = true;
                    }
                    if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                        close = true;
                    }
                });
            });
            if close {
                self.kb.ask_delete = None;
            }
        }
        if let Some((id, secs)) = self.kb.ask_rebuild.clone() {
            let mut close = false;
            egui::Modal::new(egui::Id::new("kb_rebuild")).show(&ctx, |ui| {
                ui.heading(lang.t("Neu aufbauen?", "Rebuild?"));
                ui.label(match lang {
                    Lang::De => format!("Alle Vektoren dieser Datenbank werden mit dem neuen Einbettungsmodell neu berechnet. Geschätzte Dauer: etwa {}. Die Volltextsuche geht währenddessen weiter.", duration_text(secs, lang)),
                    Lang::En => format!("All vectors of this base are computed again with the new embedding model. Estimated time: about {}. Full-text search keeps working meanwhile.", duration_text(secs, lang)),
                });
                ui.horizontal(|ui| {
                    if ui.button(lang.t("Neu aufbauen", "Rebuild")).clicked() {
                        self.kb_send(Cmd::Rebuild { base: id.clone() });
                        close = true;
                    }
                    if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                        close = true;
                    }
                });
            });
            if close {
                self.kb.ask_rebuild = None;
            }
        }
    }

    /// Einstellungsseite *Modelle → Wissensdatenbank* (und derselbe Block in der Ansicht).
    pub(super) fn knowledge_settings_page(&mut self, ui: &mut Ui, cx: &super::settings_items::RowCx) {
        let lang = self.settings.language;
        let mut changed = false;
        super::settings_items::block(ui, cx, "knowledge", false, |ui| {
            let mut on = self.settings.knowledge.enabled;
            if ui.checkbox(&mut on, lang.t("Wissensdatenbank einschalten", "Switch on the knowledge base")).changed() {
                if on && !self.settings.knowledge.notice_seen {
                    self.kb.ask_notice = true;
                } else {
                    self.settings.knowledge.enabled = on;
                    changed = true;
                }
            }
            ui.label(RichText::new(lang.t("Bücher und Dokumente durchsuchbar für Chats und Agenten – offline. Verwalten im Reiter „Local AI“ → Wissen.", "Books and documents searchable for chats and agents – offline. Manage them in the “Local AI” tab → Knowledge.")).small().color(style::dim(ui)));
            if ui.button(lang.t("In Local AI öffnen", "Open in Local AI")).clicked() {
                self.kb.open = true;
            }
            ui.add_space(8.0);
            ui.label(RichText::new(lang.t("Einbettungsmodell (für die Vektorsuche)", "Embedding model (for vector search)")).strong());
            let mut emb = self.settings.knowledge.embedding.clone().unwrap_or_default();
            let before = emb.clone();
            let servers = self.settings.llm_servers.list.clone();
            let cur = servers.iter().find(|s| s.id == emb.server).map(|s| s.name.clone()).unwrap_or_else(|| lang.t("Keins (nur Volltext)", "None (full text only)").into());
            egui::ComboBox::from_id_salt("kb_embed_server").selected_text(cur).show_ui(ui, |ui| {
                ui.selectable_value(&mut emb.server, String::new(), lang.t("Keins (nur Volltext)", "None (full text only)"));
                for s in &servers {
                    ui.selectable_value(&mut emb.server, s.id.clone(), &s.name);
                }
            });
            if let Some(s) = servers.iter().find(|s| s.id == emb.server) {
                if s.kind == ServerKind::LlamaCpp {
                    emb.model.clear();
                    ui.horizontal(|ui| {
                        let shown = if emb.file.is_empty() { lang.t("keine Datei", "no file").to_string() } else { emb.display() };
                        ui.label(shown).on_hover_text(&emb.file);
                        if ui.button(lang.t("GGUF-Datei wählen …", "Choose GGUF file …")).clicked() {
                            if let Some(p) = crate::platform::notify::pick_gguf() {
                                emb.file = p.to_string_lossy().to_string();
                            }
                        }
                    });
                    ui.label(RichText::new(lang.t("Vorschlag: bge-m3 (mehrsprachig). Paneldeck startet dafür eine eigene llama.cpp-Instanz mit --embedding; sie zählt bei „Höchstens geladen“ mit. Nichts wird heruntergeladen.", "Suggestion: bge-m3 (multilingual). Paneldeck starts its own llama.cpp instance with --embedding for it; it counts towards “At most loaded”. Nothing is downloaded.")).small().color(style::dim(ui)));
                } else {
                    emb.file.clear();
                    ui.horizontal(|ui| {
                        ui.label(lang.t("Modell", "Model"));
                        ui.add(egui::TextEdit::singleline(&mut emb.model).hint_text("bge-m3").desired_width(200.0));
                    });
                    ui.label(RichText::new(lang.t("Vorschlag: bge-m3 (mehrsprachig). Nur lokale Server oder Server im eigenen Netz.", "Suggestion: bge-m3 (multilingual). Only local servers or servers on your own network.")).small().color(style::dim(ui)));
                }
            }
            if emb != before {
                // Unvollständig (Server gewählt, Modell fehlt) bleibt stehen; genutzt wird es erst vollständig (`embedding()`).
                self.settings.knowledge.embedding = (!emb.server.is_empty()).then_some(emb);
                changed = true;
            }
            ui.add_space(8.0);
            let mut n = self.settings.knowledge.auto_chunks;
            if ui.add(egui::Slider::new(&mut n, crate::knowledge::settings::AUTO_CHUNKS_RANGE.0..=crate::knowledge::settings::AUTO_CHUNKS_RANGE.1).text(lang.t("Abschnitte je Frage im Chat (automatisch)", "chunks per question in chats (automatic)"))).changed() {
                self.settings.knowledge.auto_chunks = n;
                changed = true;
            }
        });
        if changed {
            self.kb_save_settings();
        }
        if !(self.mode == super::titlebar::Mode::LocalAi && self.local_ai.view == super::local_ai::View::Knowledge) {
            // Rückfrage zum Urheberrecht auch auf der Einstellungsseite (sonst zeichnet sie die Ansicht „Wissen“).
            self.kb_dialogs(ui);
        }
    }
}

/// Fortschritt „38 %“ (fertige Vektoren von allen Abschnitten); ohne Abschnitte „0 %“.
fn badge_percent(done: i64, all: i64) -> String {
    let p = if all <= 0 { 0 } else { (done.clamp(0, all) * 100 / all) as u8 };
    format!("{p} %")
}

impl KbUi {
    /// Nach dem Anlegen: Eingaben zurücksetzen.
    fn created_hook(&mut self, _id: &str) {
        self.rename.clear();
        self.results.clear();
        self.passage = None;
    }
}
