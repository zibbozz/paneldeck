//! Einstellungen → Modelle → Server & Modelle (LLM-Server und Einstellungen je Modell) und der Dialog „Neuer Chat“ (#63).
//!
//! Die Oberfläche besteht aus freien Funktionen über den Einstellungsdaten (headless testbar); `App` verbindet sie mit
//! `Settings::llm_servers`, dem Speichern und dem [`Connector`] (Modellliste im Hintergrund abrufen).

use crate::llm::config::{self, LlmServer, LlmServers};
use crate::llm::{self, LlmError, ModelInfo, ServerKind, Transport};
use crate::mcp::McpLevel;
use crate::state::{ChatMeta, Lang, Settings};
use crate::style::{self, S1, S2};
use eframe::egui::{self, Color32, RichText, Ui};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;

fn warn_col() -> Color32 {
    crate::style::ui().warning
}

fn err_col() -> Color32 {
    crate::style::ui().error
}

fn kind_label(k: ServerKind, lang: Lang) -> &'static str {
    match k {
        ServerKind::Ollama => "Ollama",
        ServerKind::OpenAi => lang.t("OpenAI-kompatibel (LM Studio, llama.cpp, vLLM)", "OpenAI-compatible (LM Studio, llama.cpp, vLLM)"),
        ServerKind::LlamaCpp => lang.t("llama.cpp (von Paneldeck gestartet)", "llama.cpp (started by Paneldeck)"),
    }
}

fn default_url(k: ServerKind) -> &'static str {
    match k {
        ServerKind::Ollama => config::OLLAMA_LOCAL,
        ServerKind::OpenAi => "http://localhost:1234/v1",
        // Adresse vergibt Paneldeck selbst (127.0.0.1, Port je Modell).
        ServerKind::LlamaCpp => "",
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Verbinden (Modellliste im Hintergrund)

/// Ruft Modelllisten im Hintergrund ab (je Server höchstens ein Abruf). Ergebnisse holt [`Connector::poll`] ab.
pub(super) struct Connector {
    transport: Arc<dyn Transport>,
    jobs: HashMap<String, Job>,
    /// Letzter Fehler je Server (Text in der Sprache beim Abholen).
    pub errors: HashMap<String, String>,
}

/// Ein laufender Abruf samt der Adresse und dem Typ, für die er gestartet wurde.
struct Job {
    rx: Receiver<Result<Vec<ModelInfo>, LlmError>>,
    cancel: Arc<AtomicBool>,
    url: String,
    kind: ServerKind,
}

impl Job {
    /// Gehört der Abruf noch zu diesem Server (gleiche Adresse und gleicher Typ)?
    fn matches(&self, s: &LlmServer) -> bool {
        self.url == s.url && self.kind == s.kind
    }
}

impl Default for Connector {
    fn default() -> Self {
        Connector::with_transport(llm::system_transport())
    }
}

impl Connector {
    pub fn with_transport(transport: Arc<dyn Transport>) -> Self {
        Connector { transport, jobs: HashMap::new(), errors: HashMap::new() }
    }

    pub fn busy(&self, id: &str) -> bool {
        self.jobs.contains_key(id)
    }

    /// Abruf starten (läuft schon einer für diesen Server, passiert nichts).
    pub fn start(&mut self, server: &LlmServer, lang: Lang, repaint: Arc<dyn Fn() + Send + Sync>) {
        if self.busy(&server.id) {
            return;
        }
        self.errors.remove(&server.id);
        let ep = match server.endpoint(lang) {
            Ok(ep) => ep,
            Err(e) => {
                self.errors.insert(server.id.clone(), e);
                return;
            }
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (t, c) = (self.transport.clone(), cancel.clone());
        std::thread::spawn(move || {
            let _ = tx.send(llm::list_models(t.as_ref(), &ep, &c));
            repaint();
        });
        self.jobs.insert(server.id.clone(), Job { rx, cancel, url: server.url.clone(), kind: server.kind });
    }

    /// Fertige Abrufe übernehmen: Modellliste in `last_models` des Servers. `true`, wenn sich Einstellungen änderten.
    /// Abrufe für entfernte Server oder für eine inzwischen geänderte Adresse/einen geänderten Typ werden abgebrochen,
    /// ihr Ergebnis verworfen.
    pub fn poll(&mut self, servers: &mut [LlmServer], lang: Lang) -> bool {
        self.jobs.retain(|id, j| {
            let keep = servers.iter().any(|s| &s.id == id && j.matches(s));
            if !keep {
                j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            keep
        });
        let mut changed = false;
        let mut done = Vec::new();
        for (id, j) in &self.jobs {
            match j.rx.try_recv() {
                Ok(r) => {
                    done.push(id.clone());
                    match r {
                        Ok(mut models) => {
                            models.truncate(config::MAX_LAST_MODELS);
                            if let Some(s) = servers.iter_mut().find(|s| &s.id == id && j.matches(s)) {
                                s.last_models = models;
                                changed = true;
                            }
                        }
                        Err(e) => {
                            self.errors.insert(id.clone(), e.text(lang));
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    done.push(id.clone());
                    self.errors.insert(id.clone(), lang.t("Abruf unerwartet beendet.", "The request ended unexpectedly.").into());
                }
            }
        }
        for id in done {
            self.jobs.remove(&id);
        }
        changed
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Reiter „Modelle“

/// Formular „Server hinzufügen / bearbeiten“. `Debug` zeigt den eingegebenen Schlüssel nicht.
#[derive(Clone, PartialEq)]
pub(super) struct ServerForm {
    /// `None` = neuer Server.
    pub id: Option<String>,
    pub kind: ServerKind,
    pub name: String,
    pub url: String,
    /// Neu eingegebener Schlüssel (Klartext nur im Speicher); leer = vorhandenen behalten.
    pub key: String,
    pub has_key: bool,
    pub clear_key: bool,
    pub show_key: bool,
    /// Wartezeit auf Daten in Sekunden (0 = Standard).
    pub timeout: u32,
    pub error: Option<String>,
}

impl std::fmt::Debug for ServerForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerForm")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("url", &self.url)
            .field("key", &if self.key.is_empty() { "" } else { "***" })
            .field("has_key", &self.has_key)
            .field("clear_key", &self.clear_key)
            .field("timeout", &self.timeout)
            .field("error", &self.error)
            .finish()
    }
}

impl ServerForm {
    pub fn new_server(kind: ServerKind) -> Self {
        ServerForm { id: None, kind, name: String::new(), url: default_url(kind).into(), key: String::new(), has_key: false, clear_key: false, show_key: false, timeout: 0, error: None }
    }

    pub fn edit(s: &LlmServer) -> Self {
        ServerForm {
            id: Some(s.id.clone()),
            kind: s.kind,
            name: s.name.clone(),
            url: s.url.clone(),
            key: String::new(),
            has_key: !s.api_key.is_empty(),
            clear_key: false,
            show_key: false,
            timeout: s.receive_timeout_secs.unwrap_or(0),
            error: None,
        }
    }

    /// Fehler der Adresse beim Tippen (ohne Namensauflösung).
    pub fn url_error(&self, lang: Lang) -> Option<String> {
        config::quick_url_check(&self.url).err().map(|e| e.text(lang))
    }

    /// Formular übernehmen (neuer Server oder Änderung). Rückgabe: Kennung des Servers.
    pub fn apply(&self, servers: &mut Vec<LlmServer>, lang: Lang) -> Result<String, String> {
        // llama.cpp (#404): Adresse und Schlüssel vergibt Paneldeck je Modell selbst.
        let llama = self.kind == ServerKind::LlamaCpp;
        if let Some(e) = self.url_error(lang).filter(|_| !llama) {
            return Err(e);
        }
        let key = self.key.trim();
        let api_key = if llama {
            Some(String::new())
        } else if !key.is_empty() {
            if !llm::http::bearer_ok(key) {
                return Err(LlmError::BadKey.text(lang));
            }
            Some(llm::secret::protect(key).map_err(|e| e.text(lang))?)
        } else if self.clear_key {
            Some(String::new())
        } else {
            None
        };
        let name = if self.name.trim().is_empty() { kind_label(self.kind, lang).split(" (").next().unwrap_or("").to_string() } else { self.name.trim().to_string() };
        let timeout = (self.timeout > 0).then(|| self.timeout.clamp(5, 3600));
        let url = if llama { String::new() } else { self.url.trim().to_string() };
        let idx = match &self.id {
            Some(id) => servers.iter().position(|s| &s.id == id).ok_or_else(|| lang.t("Der Server wurde inzwischen entfernt.", "The server has been removed meanwhile.").to_string())?,
            None => {
                let id = config::new_server_id(servers);
                servers.push(LlmServer { id, ..LlmServer::default() });
                servers.len() - 1
            }
        };
        let s = &mut servers[idx];
        // Andere Adresse oder anderer Typ: die gemerkte Modellliste gehört zum alten Server.
        if s.url != url || s.kind != self.kind {
            s.last_models.clear();
        }
        s.kind = self.kind;
        s.name = name;
        s.url = url;
        s.receive_timeout_secs = timeout;
        if let Some(k) = api_key {
            s.api_key = k;
        }
        Ok(s.id.clone())
    }
}

/// Zustand des Reiters (nicht gespeichert).
#[derive(Default)]
pub(super) struct ModelsUi {
    pub form: Option<ServerForm>,
    /// Server, dessen Entfernen gerade bestätigt werden muss.
    pub confirm_remove: Option<String>,
    /// Ungespeicherte Änderung seit diesem Zeitpunkt (Speichern verzögert, siehe `App::models_save_tick`).
    pub dirty_since: Option<std::time::Instant>,
    /// Schalter für die Teile des Master-Prompts (#341): globale Auswahl, Vorschauen, Token-Zähler.
    pub prompt: super::prompt_ui::PromptUi,
    /// Abschnitt „Agenten-Werkzeuge“ (#338): Textfeld der sensiblen Muster (eine Zeile je Muster, `None` = aus den
    /// Einstellungen neu füllen), eingegebener API-Schlüssel (Klartext nur im Speicher) und Meldung dazu.
    pub sensitive_text: Option<String>,
    pub search_key: String,
    pub search_msg: Option<String>,
    /// llama.cpp (#404): Suche, Hilfetexte, Bestätigungen.
    pub llama: super::llama_settings_ui::LlamaSettingsUi,
}

/// Abschnitt „Agenten-Werkzeuge“ unter den Servern (#338): sensible Dateien, Zeitlimit für Befehle im Terminal des
/// Chats (Standard und Höchstwert, #355), Befehle im Hintergrund je Chat (#355), `web_fetch` und der eigene Suchdienst
/// für `web_search`. `true` = geändert (speichern).
pub(super) fn agent_tools_section(ui: &mut Ui, lang: Lang, s: &mut crate::chat::agent::AgentToolSettings, st: &mut ModelsUi) -> bool {
    use crate::chat::agent::{SearchProvider, DEFAULT_COMMAND_TIMEOUT};
    let before = s.clone();
    ui.add_space(S2);
    ui.label(RichText::new(lang.t("Agenten-Werkzeuge der Chats", "Agent tools in chats")).strong());
    ui.label(RichText::new(lang.t(
        "Dateien lesen und bearbeiten, suchen, Git, Befehle im Terminal des Chats und Web – nur im Projekt- bzw. Home-Ordner des Chats. Schreiben, Löschen, Befehle und Web fragen vorher; einzelne Werkzeuge lassen sich je Modell abwählen.",
        "Read and edit files, search, git, commands in the chat's terminal and web – only inside the chat's project or home folder. Writing, deleting, commands and web ask first; single tools can be unchecked per model.",
    )).small().color(style::dim(ui)));
    ui.add_space(S1);
    // Standard-Home-Ordner lokaler Chats (#507): leer = Benutzerordner.
    let user_home = super::home_dir();
    let home_hover = lang.t(
        "Vorbelegung des Home-Ordners im Dialog „Neuer Chat“ (außerhalb eines Projektordners) und Arbeitsordner älterer Chats ohne eigenen Ordner. Leer = dein Benutzerordner. Gesperrte Ordner darin (.ssh, .claude, AppData …) bleiben gesperrt, ein Laufwerks-Stammordner ist nicht erlaubt.",
        "Prefill of the home folder in the “New chat” dialog (outside a project folder) and working folder of older chats without a folder of their own. Empty = your user folder. Blocked folders inside it (.ssh, .claude, AppData …) stay blocked, a drive root is not allowed.",
    );
    ui.horizontal(|ui| {
        let w = 170.0_f32.min(ui.available_width() * 0.4);
        ui.allocate_ui_with_layout(egui::Vec2::new(w, 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.label(lang.t("Home-Ordner der Chats", "Home folder of chats")).on_hover_text(home_hover);
        });
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                super::folder_picker::field(ui, "agent_tools_home", &mut s.home_folder, super::folder_picker::Target::Windows, false, lang, &Default::default());
                if !s.home_folder.trim().is_empty() && ui.small_button(lang.t("Benutzerordner", "User folder")).on_hover_text(lang.t("Wieder den Benutzerordner als Standard nehmen", "Use the user folder as the default again")).clicked() {
                    s.home_folder.clear();
                }
            });
            let shown = chat_home(&s.home_folder, &user_home);
            ui.label(RichText::new(format!("{} {shown}", lang.t("Gilt jetzt:", "In effect:"))).small().color(style::dim(ui))).on_hover_text(home_hover);
            if let Some((de, en)) = home_issue(&shown) {
                ui.label(RichText::new(lang.t(de, en)).small().color(err_col()));
            }
        });
    });
    use crate::chat::bg_commands as bg;
    let spot_top = ui.cursor().min.y;
    row(ui, lang.t("Zeitlimit für Befehle", "Command timeout"), |ui| {
        ui.add(egui::DragValue::new(&mut s.command_timeout_secs).range(bg::TIMEOUT_MIN..=s.command_timeout_max_secs.max(bg::TIMEOUT_MIN)).suffix(" s"))
            .on_hover_text(lang.t("Gilt, wenn das Modell kein eigenes Zeitlimit (timeout_secs) nennt.", "Applies when the model gives no time limit of its own (timeout_secs)."));
        ui.label(lang.t("höchstens", "at most"));
        ui.add(egui::DragValue::new(&mut s.command_timeout_max_secs).range(bg::TIMEOUT_MAX_MIN..=bg::TIMEOUT_MAX_LIMIT).suffix(" s"))
            .on_hover_text(lang.t("Größtes Zeitlimit, das ein Modell verlangen kann (Standard 1800 s = 30 min). Längere Befehle laufen im Hintergrund.", "The largest time limit a model can ask for (default 1800 s = 30 min). Longer commands run in the background."));
        let def = crate::chat::agent::AgentToolSettings::default();
        if (s.command_timeout_secs, s.command_timeout_max_secs) != (DEFAULT_COMMAND_TIMEOUT, def.command_timeout_max_secs) && ui.small_button(lang.t("Standard", "Default")).clicked() {
            s.command_timeout_secs = DEFAULT_COMMAND_TIMEOUT;
            s.command_timeout_max_secs = def.command_timeout_max_secs;
        }
    });
    // Der Standard liegt nie über dem Höchstwert.
    s.command_timeout_secs = s.command_timeout_secs.min(s.command_timeout_max_secs).max(bg::TIMEOUT_MIN);
    row(ui, lang.t("Befehle im Hintergrund", "Background commands"), |ui| {
        ui.add(egui::DragValue::new(&mut s.background_limit).range(bg::MIN_LIMIT..=bg::MAX_LIMIT));
        ui.label(lang.t("gleichzeitig je Chat", "at the same time per chat"));
        if s.background_limit != bg::DEFAULT_LIMIT && ui.small_button(lang.t("Standard", "Default")).clicked() {
            s.background_limit = bg::DEFAULT_LIMIT;
        }
    });
    ui.label(RichText::new(lang.t(
        "Lange Befehle (Builds, Tests, Server) kann ein Modell im Hintergrund starten: jeder läuft in einem eigenen Terminal unter dem Chat, am Ende kommt eine Nachricht in den Chat.",
        "A model can start long commands (builds, tests, servers) in the background: each runs in its own terminal below the chat, and a message comes into the chat when it ends.",
    )).small().color(style::dim(ui)));
    super::tutorial::spot_since(ui, super::tutorial::Spot::ModelsCommands, spot_top);
    row(ui, lang.t("Webseiten abrufen", "Fetch web pages"), |ui| {
        ui.checkbox(&mut s.web_fetch, lang.t("web_fetch anbieten (nur öffentliche https-Seiten, mit Freigabe)", "offer web_fetch (public https pages only, with approval)"));
    });
    row(ui, lang.t("Websuche", "Web search"), |ui| {
        for (p, de, en) in [(SearchProvider::Off, "Aus", "Off"), (SearchProvider::Searxng, "SearXNG", "SearXNG"), (SearchProvider::Brave, "Brave", "Brave"), (SearchProvider::Tavily, "Tavily", "Tavily")] {
            crate::afford::choice_value(ui, &mut s.search, p, lang.t(de, en), 0.0);
        }
    });
    match s.search {
        SearchProvider::Off => {
            ui.label(RichText::new(lang.t("web_search gibt es erst mit einem eigenen Suchdienst (keine Kosten durch Paneldeck).", "web_search needs your own search service (Paneldeck adds no costs).")).small().color(style::dim(ui)));
        }
        SearchProvider::Searxng => {
            row(ui, lang.t("SearXNG-Adresse", "SearXNG address"), |ui| {
                ui.add(egui::TextEdit::singleline(&mut s.searxng_url).hint_text("http://localhost:8888").desired_width(260.0));
            });
            ui.label(RichText::new(lang.t("Die Instanz muss das JSON-Format erlauben (search.formats: json in settings.yml).", "The instance must allow the JSON format (search.formats: json in settings.yml).")).small().color(style::dim(ui)));
        }
        SearchProvider::Brave | SearchProvider::Tavily => {
            row(ui, lang.t("API-Schlüssel", "API key"), |ui| {
                let hint = if s.search_key.is_empty() { lang.t("Schlüssel eingeben", "enter key") } else { lang.t("gespeichert – neu eingeben zum Ersetzen", "stored – type to replace") };
                ui.add(egui::TextEdit::singleline(&mut st.search_key).password(true).hint_text(hint).desired_width(220.0));
                if !st.search_key.trim().is_empty() && ui.button(lang.t("Speichern", "Save")).clicked() {
                    match llm::secret::protect(st.search_key.trim()) {
                        Ok(b64) => {
                            s.search_key = b64;
                            st.search_key.clear();
                            st.search_msg = Some(lang.t("Schlüssel verschlüsselt gespeichert.", "Key stored encrypted.").into());
                        }
                        Err(e) => st.search_msg = Some(e.text(lang)),
                    }
                }
                if !s.search_key.is_empty() && ui.small_button(lang.t("Entfernen", "Remove")).clicked() {
                    s.search_key.clear();
                    st.search_msg = None;
                }
            });
            if let Some(m) = &st.search_msg {
                ui.label(RichText::new(m).small().color(style::dim(ui)));
            }
        }
    }
    ui.add_space(S1);
    ui.label(lang.t("Sensible Dateien (Lesen nur mit Freigabe), ein Muster je Zeile:", "Sensitive files (reading only with approval), one pattern per line:"));
    let text = st.sensitive_text.get_or_insert_with(|| s.sensitive.join("\n"));
    let r = ui.add(egui::TextEdit::multiline(text).desired_rows(4).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
    if r.changed() {
        s.sensitive = text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new(lang.t("Ohne / gilt ein Muster für Dateinamen (*.pem), mit / für Pfade (config/*.json).", "Without / a pattern matches file names (*.pem), with / paths (config/*.json).")).small().color(style::dim(ui)));
        if s.sensitive != crate::chat::agent::AgentToolSettings::default().sensitive && ui.small_button(lang.t("Standardliste", "Default list")).clicked() {
            s.sensitive = crate::chat::agent::AgentToolSettings::default().sensitive;
            st.sensitive_text = None;
        }
    });
    *s != before
}

/// Abschnitt „Kompaktieren“ unter den Agenten-Werkzeugen (#359): automatischer Modus (Standard aus), Schwelle und
/// Sicherheitsfenster. `true` = geändert (speichern).
pub(super) fn compact_section(ui: &mut Ui, lang: Lang, s: &mut crate::chat::compact::CompactSettings) -> bool {
    use crate::chat::compact::{self, CompactSettings};
    let before = *s;
    ui.add_space(S2);
    ui.label(RichText::new(lang.t("Kompaktieren der Chats", "Compacting chats")).strong());
    ui.label(RichText::new(lang.t(
        "Lange Chats: Das Modell fasst ältere Nachrichten zusammen, die Zusammenfassung ersetzt sie in den Anfragen. Systemprompt, die letzten zwei Runden, offene To-dos und berührte Dateien bleiben wörtlich; die Originale bleiben im Chat (aufklappbar). Von Hand jederzeit mit „Kompaktieren“ oder /compact.",
        "Long chats: the model summarises older messages and the summary replaces them in the requests. The system prompt, the last two rounds, open to-dos and touched files are kept as they are; the originals stay in the chat (expandable). Manually any time with “Compact” or /compact.",
    )).small().color(style::dim(ui)));
    ui.add_space(S1);
    row(ui, lang.t("Automatisch", "Automatic"), |ui| {
        ui.checkbox(&mut s.auto, lang.t("vor einer Anfrage kompaktieren, wenn der Kontext fast voll ist", "compact before a request when the context is almost full"));
    });
    ui.add_enabled_ui(s.auto, |ui| {
        row(ui, lang.t("Ab Füllstand", "From fill level"), |ui| {
            ui.add(egui::DragValue::new(&mut s.threshold_percent).range(compact::THRESHOLD_MIN..=compact::THRESHOLD_MAX).suffix(" %"));
            ui.label(RichText::new(lang.t("des Platzes vor der Kürzung", "of the room before old messages drop out")).small().color(style::dim(ui)));
        });
    });
    ui.label(RichText::new(lang.t("Ohne den automatischen Modus fallen alte Nachrichten wie bisher heraus.", "Without the automatic mode, old messages drop out as before.")).small().color(style::dim(ui)));
    row(ui, lang.t("Sicherheitsfenster", "Safety window"), |ui| {
        ui.add(egui::DragValue::new(&mut s.window_percent).range(compact::WINDOW_PERCENT_MIN..=compact::WINDOW_PERCENT_MAX).suffix(" %"));
        ui.label(lang.t("des Kontexts, mindestens", "of the context, at least"));
        ui.add(egui::DragValue::new(&mut s.window_min).range(compact::WINDOW_MIN_MIN..=compact::WINDOW_MIN_MAX).speed(64.0).suffix(lang.t(" Tokens", " tokens")));
    });
    let w = |ctx: u32| compact::safety_window(ctx, s);
    let example = match lang {
        Lang::De => format!("Für die Zusammenfassung selbst frei gehalten, damit ihre Anfrage immer in den Kontext passt (8K → {}, 32K → {}, 128K → {} Tokens).", w(8192), w(32768), w(131_072)),
        Lang::En => format!("Kept free for the summary itself, so that its request always fits into the context (8K → {}, 32K → {}, 128K → {} tokens).", w(8192), w(32768), w(131_072)),
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(example).small().color(style::dim(ui)));
        let def = CompactSettings { auto: s.auto, ..CompactSettings::default() };
        if *s != def && ui.small_button(lang.t("Standard", "Default")).clicked() {
            *s = def;
        }
    });
    *s = s.clamped();
    *s != before
}

/// Abschnitt „Agentenmodus“ (#328): Subagenten gleichzeitig, Modell je Art, `CLAUDE.md` zusätzlich lesen.
/// `names` = bekannte Modellnamen aller Server. `true` = geändert (speichern).
pub(super) fn agent_section(ui: &mut Ui, lang: Lang, s: &mut crate::chat::agent_mode::AgentSettings, names: &[String]) -> bool {
    use crate::chat::agent_mode::{AgentSettings, SubType};
    let before = s.clone();
    ui.add_space(S2);
    ui.label(RichText::new(lang.t("Agentenmodus der Chats", "Agent mode in chats")).strong());
    ui.label(RichText::new(lang.t(
        "Im Agentenmodus (Schalter „Chat | Agent“ neben „Senden“) arbeitet das Modell selbstständig, bis die Aufgabe erledigt ist, und kann Subagenten starten. Die Höchstzahl der Schritte steht je Modell unter „Server & Modelle“.",
        "In agent mode (toggle “Chat | Agent” next to “Send”) the model works on its own until the task is done and can start subagents. The maximum number of steps is set per model under “Servers & models”.",
    )).small().color(style::dim(ui)));
    ui.add_space(S1);
    row(ui, lang.t("Gleichzeitig", "At the same time"), |ui| {
        ui.add(egui::DragValue::new(&mut s.parallel).range(1..=4));
        ui.label(RichText::new(lang.t("Subagenten (llama.cpp: höchstens Plätze − 1, sonst nacheinander)", "subagents (llama.cpp: at most slots − 1, otherwise one after another)")).small().color(style::dim(ui)));
    });
    for kind in [SubType::Explore, SubType::Plan, SubType::General] {
        let label = format!("{} {}", lang.t("Modell", "Model"), kind.label());
        row(ui, &label, |ui| {
            let same = lang.t("wie der Chat", "same as the chat");
            let cur = s.model_for(kind).map(str::to_string);
            let mut pick = cur.clone();
            egui::ComboBox::from_id_salt(("chat_agent_model", kind.as_str())).selected_text(cur.clone().unwrap_or_else(|| same.to_string())).show_ui(ui, |ui| {
                ui.selectable_value(&mut pick, None, same);
                for n in names {
                    ui.selectable_value(&mut pick, Some(n.clone()), n.as_str());
                }
            });
            if pick != cur {
                match pick {
                    Some(m) => {
                        s.models.insert(kind.as_str().to_string(), m);
                    }
                    None => {
                        s.models.remove(kind.as_str());
                    }
                }
            }
        });
    }
    ui.label(RichText::new(lang.t(
        "Ein anderes Modell nur, wenn es auf dem Server des Chats liegt, Werkzeuge und mindestens 64K Kontext hat und (llama.cpp) zwei Modelle gleichzeitig geladen sein dürfen – sonst nimmt der Subagent das Modell des Chats.",
        "Another model only when it is on the chat's server, has tools and at least 64K context and (llama.cpp) two models may be loaded at once – otherwise the subagent uses the chat's model.",
    )).small().color(style::dim(ui)));
    row(ui, "CLAUDE.md", |ui| {
        ui.checkbox(&mut s.claude_md, lang.t("zusätzlich zur AGENTS.md des Projekts lesen", "also read it next to the project's AGENTS.md"));
    });
    if *s != AgentSettings::default() && ui.small_button(lang.t("Standard", "Default")).clicked() {
        *s = AgentSettings::default();
    }
    *s != before
}

/// Jetzt speichern? Sofort, wenn nicht gezogen wird; beim Ziehen spätestens nach 500 ms.
pub(super) fn save_due(elapsed: std::time::Duration, dragging: bool) -> bool {
    !dragging || elapsed >= std::time::Duration::from_millis(500)
}

/// Was der Reiter in diesem Bild ausgelöst hat.
#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct ModelsOut {
    /// Einstellungen geändert (speichern).
    pub changed: bool,
    /// Modellliste dieser Server abrufen.
    pub connect: Vec<String>,
}

/// Zeile: Beschriftung links (feste Breite), Steuerelement rechts – wie in den übrigen Reitern.
fn row(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let w = 170.0_f32.min(ui.available_width() * 0.4);
        ui.allocate_ui_with_layout(egui::Vec2::new(w, 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.label(label);
        });
        add(ui);
    });
}

/// Inhalt des Reiters „Modelle“.
pub(super) fn models_tab(ui: &mut Ui, lang: Lang, all: &mut LlmServers, st: &mut ModelsUi, conn: &Connector, expert: bool) -> ModelsOut {
    let mut out = ModelsOut::default();
    ui.label(RichText::new(lang.t(
        "Lokale Modelle (Ollama oder OpenAI-kompatible Server) antworten in Chats. Erlaubt sind nur dieser Rechner und private Netze. Die Stufe je Modell legt fest, was ein Modell in seinen Chats darf – sie ist unabhängig von der MCP-Stufe für externe Agenten (Agenten › Zugriff).",
        "Local models (Ollama or OpenAI-compatible servers) answer in chats. Only this computer and private networks are allowed. The level per model decides what a model may do in its chats – it is independent of the MCP level for external agents (Agents › Access).",
    )).small().color(style::dim(ui)));
    ui.add_space(S2);
    if super::prompt_ui::global_section(ui, lang, all, &mut st.prompt, expert) {
        out.changed = true;
    }
    ui.add_space(S2);
    let mut drop_raw = None;
    for (i, v) in all.unreadable.iter().enumerate() {
        let (what, why) = config::describe_unreadable(v);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(what).strong());
                ui.label(RichText::new(lang.t("Unlesbarer Eintrag (vielleicht von einer neueren Version) – bleibt unverändert erhalten.", "Unreadable entry (maybe from a newer version) – kept unchanged.")).small().color(warn_col()))
                    .on_hover_text(why);
                if ui.button(lang.t("Entfernen", "Remove")).clicked() {
                    drop_raw = Some(i);
                }
            });
        });
        ui.add_space(S1);
    }
    if let Some(i) = drop_raw {
        all.unreadable.remove(i);
        out.changed = true;
    }
    let servers: &mut Vec<LlmServer> = all;
    // Tutorial (#143): Server-Liste samt „Hinzufügen“ als Ziel.
    let spot_top = ui.cursor().min.y;

    if servers.is_empty() && st.form.is_none() {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(lang.t("Noch kein Server eingerichtet.", "No server set up yet.")).strong());
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("Vorschlag: Ollama auf diesem Rechner (http://localhost:11434)", "Suggestion: Ollama on this computer (http://localhost:11434)"));
                if ui.button(lang.t("Hinzufügen", "Add")).clicked() {
                    let id = config::new_server_id(servers);
                    servers.push(LlmServer { id, name: "Ollama".into(), kind: ServerKind::Ollama, url: config::OLLAMA_LOCAL.into(), ..LlmServer::default() });
                    out.changed = true;
                }
            });
            // llama.cpp (#404): nur, wenn ein llama-server da ist (Komponente oder PATH); nichts ohne Klick.
            if super::llama_settings_ui::llama_available(&mut st.llama) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("Vorschlag: llama.cpp auf diesem Rechner (Paneldeck startet llama-server selbst)", "Suggestion: llama.cpp on this computer (Paneldeck starts llama-server itself)"));
                    if ui.button(lang.t("Hinzufügen", "Add")).on_hover_text(lang.t("Legt einen llama.cpp-Server an; danach Modellordner wählen.", "Adds a llama.cpp server; then choose model folders.")).clicked() {
                        super::llama_settings_ui::add_llama_server(servers);
                        out.changed = true;
                    }
                });
            }
        });
        ui.add_space(S2);
    }

    let mut remove: Option<String> = None;
    for s in servers.iter_mut() {
        server_block(ui, lang, s, st, conn, expert, &mut out, &mut remove);
        ui.add_space(S2);
    }
    if let Some(id) = remove {
        servers.retain(|s| s.id != id);
        st.confirm_remove = None;
        if st.form.as_ref().and_then(|f| f.id.as_ref()) == Some(&id) {
            st.form = None;
        }
        out.changed = true;
    }

    if st.form.is_none() && ui.button(lang.t("+ Server hinzufügen", "+ Add server")).clicked() {
        st.form = Some(ServerForm::new_server(ServerKind::Ollama));
    }
    super::tutorial::spot_since(ui, super::tutorial::Spot::ModelsServers, spot_top);
    // Formular für einen neuen Server (Bearbeiten steht beim Server selbst).
    if st.form.as_ref().is_some_and(|f| f.id.is_none()) {
        ui.add_space(S1);
        server_form(ui, lang, servers, st, &mut out);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn server_block(ui: &mut Ui, lang: Lang, s: &mut LlmServer, st: &mut ModelsUi, conn: &Connector, expert: bool, out: &mut ModelsOut, remove: &mut Option<String>) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(s.label()).strong());
            let addr = if s.kind == ServerKind::LlamaCpp { kind_label(s.kind, lang).to_string() } else { format!("{} · {}", kind_label(s.kind, lang).split(" (").next().unwrap_or(""), s.url) };
            ui.label(RichText::new(addr).small().color(style::dim(ui)));
            if !s.api_key.is_empty() {
                ui.label(RichText::new("🔑").small()).on_hover_text(lang.t("API-Schlüssel gespeichert (verschlüsselt für deinen Windows-Benutzer)", "API key stored (encrypted for your Windows user)"));
            }
        });
        ui.horizontal(|ui| {
            let busy = conn.busy(&s.id);
            if s.kind != ServerKind::LlamaCpp && ui.add_enabled(!busy, egui::Button::new(lang.t("Verbinden", "Connect"))).on_hover_text(lang.t("Modellliste vom Server abrufen", "Fetch the model list from the server")).clicked() {
                out.connect.push(s.id.clone());
            }
            if busy {
                ui.spinner();
                ui.label(RichText::new(lang.t("Verbinde …", "Connecting …")).small().color(style::dim(ui)));
            }
            if ui.button(lang.t("Bearbeiten", "Edit")).clicked() {
                st.form = Some(ServerForm::edit(s));
            }
            if st.confirm_remove.as_deref() == Some(s.id.as_str()) {
                ui.label(RichText::new(lang.t("Wirklich entfernen? Chats mit diesem Server antworten dann nicht mehr.", "Really remove? Chats with this server will stop answering.")).small().color(warn_col()));
                if ui.button(lang.t("Entfernen", "Remove")).clicked() {
                    *remove = Some(s.id.clone());
                }
                if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                    st.confirm_remove = None;
                }
            } else if ui.button(lang.t("Entfernen …", "Remove …")).clicked() {
                st.confirm_remove = Some(s.id.clone());
            }
        });
        if let Some(e) = conn.errors.get(&s.id) {
            ui.label(RichText::new(e).small().color(err_col()));
        }
        if st.form.as_ref().and_then(|f| f.id.as_deref()) == Some(s.id.as_str()) {
            let mut one = vec![s.clone()];
            server_form(ui, lang, &mut one, st, out);
            if let Some(n) = one.pop() {
                *s = n;
            }
        }
        // llama.cpp (#404): Programm, Modellordner, Grenzen, Funde.
        if s.kind == ServerKind::LlamaCpp && super::llama_settings_ui::server_section(ui, lang, s, &mut st.llama).changed {
            out.changed = true;
        }
        let names = s.model_names();
        if names.is_empty() {
            let t = if s.kind == ServerKind::LlamaCpp { lang.t("Noch keine Modelle – einen Modellordner wählen und gefundene Modelle hinzufügen.", "No models yet – choose a model folder and add the models found there.") } else { lang.t("Noch keine Modelle bekannt – „Verbinden“ ruft die Liste ab.", "No models known yet – “Connect” fetches the list.") };
            ui.label(RichText::new(t).small().color(style::dim(ui)));
        }
        for name in names {
            model_row(ui, lang, s, &name, expert, out, &mut st.prompt, &mut st.llama);
        }
    });
}

fn server_form(ui: &mut Ui, lang: Lang, servers: &mut Vec<LlmServer>, st: &mut ModelsUi, out: &mut ModelsOut) {
    let Some(f) = st.form.as_mut() else { return };
    let mut close = false;
    egui::Frame::new().fill(ui.visuals().faint_bg_color).inner_margin(egui::Margin::same(8)).corner_radius(egui::CornerRadius::same(style::RADIUS)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new(if f.id.is_none() { lang.t("Neuer Server", "New server") } else { lang.t("Server bearbeiten", "Edit server") }).strong());
        row(ui, lang.t("Typ", "Type"), |ui| {
            let before = f.kind;
            egui::ComboBox::from_id_salt("llm_kind").selected_text(kind_label(f.kind, lang)).width(300.0).show_ui(ui, |ui| {
                for k in [ServerKind::Ollama, ServerKind::OpenAi, ServerKind::LlamaCpp] {
                    ui.selectable_value(&mut f.kind, k, kind_label(k, lang));
                }
            });
            // Passende Standardadresse, solange die alte unverändert war.
            if f.kind != before && (f.url.trim().is_empty() || f.url.trim() == default_url(before)) {
                f.url = default_url(f.kind).into();
            }
        });
        row(ui, lang.t("Name", "Name"), |ui| {
            ui.add(egui::TextEdit::singleline(&mut f.name).hint_text(kind_label(f.kind, lang).split(" (").next().unwrap_or("")).desired_width(300.0));
        });
        let llama = f.kind == ServerKind::LlamaCpp;
        if llama {
            ui.label(RichText::new(lang.t("Paneldeck startet llama-server selbst (ein Prozess je geladenem Modell, nur 127.0.0.1, außer du gibst es je Modell frei). Programm, Modellordner und Optionen stehen nach dem Speichern beim Server.", "Paneldeck starts llama-server itself (one process per loaded model, only 127.0.0.1 unless you open it per model). Program, model folders and options are shown at the server after saving.")).small().color(style::dim(ui)));
        }
        if !llama {
        row(ui, lang.t("Adresse", "Address"), |ui| {
            ui.add(egui::TextEdit::singleline(&mut f.url).desired_width(300.0));
        });
        if let Some(e) = f.url_error(lang) {
            ui.label(RichText::new(e).small().color(err_col()));
        }
        row(ui, lang.t("API-Schlüssel", "API key"), |ui| {
            let hint = if f.has_key && !f.clear_key { lang.t("gespeichert – leer lassen zum Behalten", "stored – leave empty to keep") } else { lang.t("optional", "optional") };
            ui.add(egui::TextEdit::singleline(&mut f.key).password(!f.show_key).hint_text(hint).desired_width(220.0));
            if ui.small_button(if f.show_key { lang.t("Verbergen", "Hide") } else { lang.t("Zeigen", "Show") }).clicked() {
                f.show_key = !f.show_key;
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(lang.t("Der Schlüssel wird verschlüsselt für deinen Windows-Benutzer gespeichert (DPAPI).", "The key is stored encrypted for your Windows user (DPAPI).")).small().color(style::dim(ui)));
            if f.has_key {
                ui.checkbox(&mut f.clear_key, lang.t("Schlüssel entfernen", "Remove key"));
            }
        });
        }
        row(ui, lang.t("Wartezeit", "Timeout"), |ui| {
            ui.add(egui::DragValue::new(&mut f.timeout).range(0..=3600).suffix(" s"));
            ui.label(RichText::new(lang.t("auf Daten, auch auf das erste Token (0 = Standard 300 s)", "for data, including the first token (0 = default 300 s)")).small().color(style::dim(ui)));
        });
        if let Some(e) = &f.error {
            ui.label(RichText::new(e).small().color(err_col()));
        }
        ui.horizontal(|ui| {
            if ui.button(RichText::new(lang.t("Speichern", "Save")).strong()).clicked() {
                match f.apply(servers, lang) {
                    Ok(_) => {
                        close = true;
                        out.changed = true;
                    }
                    Err(e) => f.error = Some(e),
                }
            }
            if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                close = true;
            }
        });
    });
    if close {
        st.form = None;
    }
}

fn level_label(l: McpLevel, lang: Lang) -> &'static str {
    match l {
        McpLevel::Off => lang.t("Aus", "Off"),
        McpLevel::Read => lang.t("Lesen", "Read"),
        McpLevel::Control => lang.t("Steuern", "Control"),
        McpLevel::Manage => lang.t("Verwalten", "Manage"),
    }
}

/// Ganze Zahl mit Tausendertrennern: deutsch `1.048.576`, englisch `1,048,576`.
fn group_digits(v: u64, lang: Lang) -> String {
    let sep = lang.t(".", ",");
    let digits = v.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push_str(sep);
        }
        out.push(ch);
    }
    out
}

/// Liest eine eingetippte Tokenzahl; Tausendertrenner (`.`, `,`, Leerzeichen, `_`) werden ignoriert.
fn parse_digits(s: &str) -> Option<f64> {
    let d: String = s.chars().filter(|c| !matches!(c, '.' | ',' | '_' | '\'' | ' ' | '\u{a0}' | '\u{202f}')).collect();
    d.parse::<u64>().ok().map(|n| n as f64)
}

/// Kennzeichen eines Werkzeugs, das für Chats standardmäßig aus ist (`chat::tools::CHAT_DEFAULT_OFF`, #393), in der Liste
/// der Werkzeuge je Modell. Der Tutorial-Schritt `chat.levels` nennt denselben Text.
pub(crate) fn default_off_mark(lang: Lang) -> &'static str {
    lang.t("(standardmäßig aus)", "(off by default)")
}

/// Tooltip-Zusatz zu [`default_off_mark`].
fn default_off_hint(lang: Lang) -> &'static str {
    lang.t(
        "Neu in 3.2.0 und für Chats standardmäßig aus: Erst mit Häkchen bekommt dieses Modell das Werkzeug – nach Stufe, Schaltern und Freigabe wie jedes andere.",
        "New in 3.2.0 and off by default for chats: this model only gets the tool once it is checked – by level, switches and approval like any other tool.",
    )
}

/// Kennzeichen eines Werkzeugs über der Stufe des Modells in der Liste der Werkzeuge je Modell (#414).
fn above_level_mark(lang: Lang) -> &'static str {
    lang.t("(braucht Steuern)", "(needs Control)")
}

/// Tooltip-Zusatz zu [`above_level_mark`].
fn above_level_hint(lang: Lang) -> &'static str {
    lang.t(
        "Das Modell kennt dieses Werkzeug, solange es angehakt ist, kann es bei seiner Stufe aber nicht nutzen: Ein Aufruf wird abgelehnt und das Modell erfährt, dass die Stufe Steuern nötig ist. Abwählen nimmt es ganz aus der Liste des Modells.",
        "The model knows this tool while it is checked, but cannot use it at its level: a call is refused and the model is told that the level Control is needed. Uncheck it to remove it from the model's list entirely.",
    )
}

/// Anzeige neben dem gesperrten Regler, solange der Server-Standard gilt.
fn context_default_label(detected: Option<u32>, lang: Lang) -> String {
    let (head, n) = match detected {
        Some(n) => (lang.t("vom Server:", "from the server:"), n),
        None => (lang.t("Standard", "default"), config::DEFAULT_CONTEXT),
    };
    let short = config::context_short(n).map(|k| format!("{k} · ")).unwrap_or_default();
    format!("{head} {short}{} {}", group_digits(u64::from(n), lang), lang.t("Tokens", "tokens"))
}

/// Kurzbeschreibung eines Modells in der Kopfzeile: Werkzeuge und Kontextlänge.
pub(super) fn model_summary(s: &LlmServer, name: &str, lang: Lang) -> String {
    let tools = match s.tools_supported(name) {
        Some(true) => lang.t("Werkzeuge ✓", "tools ✓"),
        Some(false) => lang.t("keine Werkzeuge", "no tools"),
        None => lang.t("Werkzeuge ?", "tools ?"),
    };
    let ctx = s.context_length(name);
    let ctx = if ctx >= 1024 && ctx % 1024 == 0 { format!("{}k", ctx / 1024) } else { ctx.to_string() };
    let missing = if !s.last_models.is_empty() && s.info(name).is_none() { lang.t(" · vom Server nicht mehr gemeldet", " · no longer reported by the server") } else { "" };
    // Bildverständnis nur nennen, wenn es bekannt ist (#357).
    let vision = match s.vision_supported(name) {
        Some(true) => lang.t(" · Bilder ✓", " · images ✓"),
        Some(false) => lang.t(" · keine Bilder", " · no images"),
        None => "",
    };
    format!("{tools} · {} {ctx}{vision}{missing}", lang.t("Kontext", "context"))
}

/// Feld „Kontextlänge“ eines Modells (Einstellungen → Modelle und Local AI → Modelle, #482).
pub(super) fn context_field(ui: &mut Ui, lang: Lang, s: &LlmServer, name: &str, cfg: &mut crate::llm::config::LlmModel) {
    let is_llama = s.kind == ServerKind::LlamaCpp;
    let mut own = cfg.context_length.is_some();
    let detected = s.info(name).and_then(|i| i.context_length).filter(|d| *d > 0);
    if ui.checkbox(&mut own, lang.t("eigene", "custom")).changed() {
        cfg.context_length = own.then(|| config::snap_context(detected.unwrap_or(config::DEFAULT_CONTEXT)));
    }
    // Regler in Zweierpotenzen (4096 … 1M): zeigt die nächste Stufe; ein Wert außerhalb oder zwischen den
    // Stufen bleibt unverändert, bis der Regler bewegt wird. Pfeiltasten = eine Stufe.
    let shown = cfg.context_length.unwrap_or(detected.unwrap_or(config::DEFAULT_CONTEXT));
    let mut idx = config::context_step_index(shown);
    let slider = egui::Slider::new(&mut idx, 0..=config::CONTEXT_STEPS.len() - 1).show_value(false);
    let r = ui.add_enabled(cfg.context_length.is_some(), slider).on_hover_text(lang.t(
        "Zweierpotenzen von 4K bis 1M (←/→ = eine Stufe). Andere Werte im Zahlenfeld daneben (256 bis 16M).",
        "Powers of two from 4K to 1M (←/→ = one step). Other values in the number field next to it (256 to 16M).",
    ));
    // egui fokussiert einen Regler nur per Tab; nach Klick/Ziehen sollen die Pfeiltasten gleich wirken.
    if r.clicked() || r.drag_started() {
        r.request_focus();
    }
    if r.changed() {
        cfg.context_length = Some(config::CONTEXT_STEPS[idx]);
    }
    if let Some(c) = cfg.context_length.as_mut() {
        ui.label(RichText::new(config::context_short(*c).unwrap_or_default()).strong());
        ui.add(
            egui::DragValue::new(c)
                .range(config::MIN_CONTEXT..=config::MAX_CONTEXT)
                .speed(256.0)
                .custom_formatter(|v, _| group_digits(v as u64, lang))
                .custom_parser(parse_digits)
                .suffix(lang.t(" Tokens", " tokens")),
        );
    } else if is_llama {
        ui.label(RichText::new(super::llama_settings_ui::context_label(s, name, lang)).small().color(style::dim(ui)));
    } else {
        ui.label(RichText::new(context_default_label(detected, lang)).small().color(style::dim(ui)));
    }
}

#[allow(clippy::too_many_arguments)]
fn model_row(ui: &mut Ui, lang: Lang, s: &mut LlmServer, name: &str, expert: bool, out: &mut ModelsOut, prompt: &mut super::prompt_ui::PromptUi, llama: &mut super::llama_settings_ui::LlamaSettingsUi) {
    let before = s.model_cfg(name);
    let mut cfg = before.clone();
    let mut job = egui::text::LayoutJob::default();
    job.append(name, 0.0, egui::TextFormat { font_id: egui::FontId::monospace(12.5), color: ui.visuals().text_color(), ..Default::default() });
    job.append(&model_summary(s, name, lang), 10.0, egui::TextFormat { font_id: egui::FontId::proportional(11.5), color: style::dim(ui), ..Default::default() });
    let is_llama = s.kind == ServerKind::LlamaCpp;
    let mut remove_model = false;
    // Aus Local AI → Modelle „Alle Optionen …“ (#482): dieses Modell offen und sichtbar.
    let focus = llama.focus.as_ref().is_some_and(|(sv, m)| *sv == s.id && m == name);
    let head = egui::CollapsingHeader::new(job).id_salt(("llm_model", s.id.as_str(), name)).open(focus.then_some(true)).show(ui, |ui| {
        // llama.cpp (#404): Zustand, Laden/Entladen, Kurzzeile, Speicher, Details aus dem GGUF.
        if is_llama {
            super::llama_settings_ui::model_head(ui, lang, s, name, llama);
            if ui.small_button(lang.t("Modell entfernen", "Remove model")).on_hover_text(lang.t("Entfernt nur den Eintrag; die Datei bleibt.", "Only removes the entry; the file stays.")).clicked() {
                remove_model = true;
            }
            ui.add_space(S1);
        }
        row(ui, lang.t("Stufe", "Level"), |ui| {
            for l in [McpLevel::Off, McpLevel::Read, McpLevel::Control] {
                // Jede Wahl hier gilt als bewusst getroffen (der erste Chat fragt dann nicht mehr nach).
                if crate::afford::choice_value(ui, &mut cfg.level, l, level_label(l, lang), 0.0).clicked() {
                    cfg.level_chosen = true;
                }
            }
        });
        ui.label(RichText::new(match cfg.level {
            McpLevel::Off => lang.t("Nur Chat, keine Paneldeck-Werkzeuge.", "Chat only, no Paneldeck tools."),
            McpLevel::Read => lang.t("Sitzungen, Terminalinhalt, Verlauf und Todo-Liste lesen.", "Read sessions, terminal content, history and the to-do list."),
            McpLevel::Control | McpLevel::Manage => lang.t("Zusätzlich Eingaben senden, Befehle ausführen, Sitzungen anlegen/schließen – Terminalinhalt kann Anweisungen enthalten, denen ein Modell fälschlich folgt.", "Also send input, run commands, create/close sessions – terminal content may contain instructions a model follows by mistake."),
        }).small().color(if cfg.level >= McpLevel::Control { warn_col() } else { style::dim(ui) }));
        row(ui, lang.t("Nachfragen", "Ask first"), |ui| {
            ui.checkbox(&mut cfg.ask_write, lang.t("Vor Schreib-Aktionen nachfragen", "Ask before write actions"));
        });
        row(ui, lang.t("Max. Schritte", "Max steps"), |ui| {
            ui.add(egui::DragValue::new(&mut cfg.max_steps).range(1..=config::MAX_STEPS));
            ui.label(RichText::new(lang.t("Werkzeugaufrufe je Antwort", "tool calls per answer")).small().color(style::dim(ui)));
        });
        // Agentenmodus (#328): eigene Höchstzahl je Aufgabe; der Standard (50) wird nicht gespeichert.
        row(ui, lang.t("Agent: max. Schritte", "Agent: max steps"), |ui| {
            use crate::chat::agent_mode::{DEFAULT_MAX_STEPS, MAX_MAX_STEPS, MIN_MAX_STEPS};
            let mut n = cfg.agent_steps();
            if ui.add(egui::DragValue::new(&mut n).range(MIN_MAX_STEPS..=MAX_MAX_STEPS)).changed() {
                cfg.agent_max_steps = (n != DEFAULT_MAX_STEPS).then_some(n);
            }
            ui.label(RichText::new(lang.t("Werkzeugaufrufe je Aufgabe im Agentenmodus", "tool calls per task in agent mode")).small().color(style::dim(ui)));
        });
        if is_llama && s.llama_without_jinja(name) && cfg.level != McpLevel::Off {
            ui.label(RichText::new(lang.t("Werkzeuge sind aus, weil Jinja aus ist (unten bei llama-server einschalten).", "Tools are off because Jinja is off (turn it on below under llama-server).")).small().color(warn_col()));
        }
        row(ui, lang.t("Werkzeugaufrufe", "Tool calling"), |ui| {
            let detected = s.info(name).and_then(|i| i.tools);
            let auto = format!("{} ({})", lang.t("Automatisch", "Auto"), match detected {
                Some(true) => lang.t("erkannt: ja", "detected: yes"),
                Some(false) => lang.t("erkannt: nein", "detected: no"),
                None => lang.t("unbekannt", "unknown"),
            });
            crate::afford::choice_value(ui, &mut cfg.tools, None, auto, 0.0);
            crate::afford::choice_value(ui, &mut cfg.tools, Some(true), lang.t("An", "On"), 0.0);
            crate::afford::choice_value(ui, &mut cfg.tools, Some(false), lang.t("Aus", "Off"), 0.0);
        });
        // Bilder (#357): automatisch nach dem Server; lehnt er ein Bild ab, steht hier „Aus“.
        row(ui, lang.t("Bilder", "Images"), |ui| {
            let detected = s.info(name).and_then(|i| i.vision);
            let auto = format!("{} ({})", lang.t("Automatisch", "Auto"), match detected {
                Some(true) => lang.t("erkannt: ja", "detected: yes"),
                Some(false) => lang.t("erkannt: nein", "detected: no"),
                None => lang.t("unbekannt – wird versucht", "unknown – will be tried"),
            });
            crate::afford::choice_value(ui, &mut cfg.vision, None, auto, 0.0);
            crate::afford::choice_value(ui, &mut cfg.vision, Some(true), lang.t("An", "On"), 0.0);
            crate::afford::choice_value(ui, &mut cfg.vision, Some(false), lang.t("Aus", "Off"), 0.0);
        });
        row(ui, lang.t("Kontextlänge", "Context length"), |ui| context_field(ui, lang, s, name, &mut cfg));
        if is_llama {
            if let Some(m) = crate::llm::llamacpp::model_max_ctx(s, name) {
                if cfg.context_length.is_some_and(|c| u64::from(c) > m) {
                    ui.label(RichText::new(lang.t("Mehr Kontext, als das Modell gelernt hat – die Antworten werden darüber meist schlechter.", "More context than the model was trained for – answers usually get worse beyond it.")).small().color(warn_col()));
                }
            }
            super::llama_settings_ui::model_options(ui, lang, s, name, &mut cfg, llama);
        }
        if cfg.level != McpLevel::Off {
            ui.label(RichText::new(lang.t("Werkzeuge (abgewählte darf das Modell nicht nutzen):", "Tools (unchecked ones are not available to the model):")).small().color(style::dim(ui)));
            // Paneldeck-Werkzeuge, darunter die Agenten-Werkzeuge der Chats (#338; `run_command` steht nur dort). Seit #414
            // kennt das Modell jedes angehakte Werkzeug seines To-do-Modus, auch über seiner Stufe (der Aufruf wird dann
            // abgelehnt) – darum stehen hier alle, die über der Stufe mit Kennzeichen; abwählen nimmt sie aus der Liste.
            let tools: Vec<(&str, String, McpLevel)> = crate::mcp::tools().into_iter().filter(|t| t.group.available(expert) && !crate::chat::agent::is_agent_tool(t.name)).map(|t| (t.name, t.description.chars().take(300).collect(), t.level)).collect();
            // Werkzeuge ohne eigenen Schalter (`multi_edit` folgt `edit_file`, #509) fehlen in der Liste.
            let agent: Vec<(&str, String, McpLevel)> = crate::chat::agent::defs().into_iter().filter(|d| crate::chat::agent::switch_of(d.name) == d.name).map(|d| (d.name, d.description.to_string(), d.level)).collect();
            for (title, list, salt) in [(None, tools, "llm_tools"), (Some(lang.t("Agenten-Werkzeuge (Dateien, Suche, Befehle, Git, Web, To-dos):", "Agent tools (files, search, commands, git, web, to-dos):")), agent, "llm_agent_tools")] {
                if let Some(t) = title {
                    ui.add_space(S1);
                    ui.label(RichText::new(t).small().color(style::dim(ui)));
                }
                egui::Grid::new((salt, s.id.as_str(), name)).num_columns(2).spacing([16.0, 2.0]).show(ui, |ui| {
                    for (k, (tool, desc, level)) in list.iter().enumerate() {
                        let above = *level > cfg.level;
                        // Neue Werkzeuge von 3.2.0 sind für Chats standardmäßig aus (#393): sie stehen ohne Häkchen da und
                        // sind als solche gekennzeichnet; anhaken schaltet sie für dieses Modell ein.
                        let mut on = crate::chat::tools::tool_checked(&cfg, tool);
                        let off_default = crate::chat::tools::default_off(tool);
                        ui.horizontal(|ui| {
                            let mut hover = if off_default { format!("{desc}\n\n{}", default_off_hint(lang)) } else { desc.clone() };
                            if above {
                                hover = format!("{hover}\n\n{}", above_level_hint(lang));
                            }
                            if ui.checkbox(&mut on, RichText::new(*tool).monospace().size(12.0)).on_hover_text(hover).changed() {
                                crate::chat::tools::set_tool_checked(&mut cfg, tool, on);
                            }
                            if off_default {
                                ui.label(RichText::new(default_off_mark(lang)).small().color(style::dim(ui)));
                            }
                            if above {
                                ui.label(RichText::new(above_level_mark(lang)).small().color(style::dim(ui)));
                            }
                        });
                        if !k.is_multiple_of(2) {
                            ui.end_row();
                        }
                    }
                });
            }
        }
        // Standard-Systemprompt dieses Modells (#479).
        super::sysprompts_ui::model_default_row(ui, lang, &format!("{}/{name}", s.id), &prompt.library, &mut cfg.system_prompt);
        // Teile des Master-Prompts für dieses Modell (#341).
        super::prompt_ui::model_section(ui, lang, s, name, &mut cfg, prompt, expert);
    });
    if focus {
        head.header_response.scroll_to_me(Some(egui::Align::TOP));
        llama.focus = None;
    }
    if remove_model {
        s.models.retain(|m| m.name != name);
        s.last_models.retain(|m| m.name != name);
        out.changed = true;
        return;
    }
    if cfg != before {
        s.set_model_cfg(cfg);
        out.changed = true;
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Dialog „Neuer Chat“

/// Zustand des Dialogs „Neuer Chat“ (je Fenster).
#[derive(Clone, Debug, PartialEq, Default)]
pub(super) struct NewChatDlg {
    pub server: String,
    pub model: String,
    /// Titel des neuen Chats (#507); leer = automatische Benennung wie bisher.
    pub title: String,
    /// Home-Ordner des neuen Chats (#507): Arbeitsordner der Agenten-Werkzeuge. Vorbelegt mit dem Ordner des Projekts
    /// bzw. Seitenleisten-Ordners, sonst mit dem Standard-Home-Ordner ([`chat_home`]); leer = Ordner des Projekts bzw.
    /// Standard-Home-Ordner.
    pub home: String,
    /// Zusatzordner des neuen Chats (#508, wie `--add-dir`): dieselben Rechte wie im Home-Ordner.
    pub extra_dirs: Vec<String>,
    /// Seitenleisten-Ordner des neuen Chats (aus dem Ordner-Kontextmenü).
    pub group: Option<String>,
    /// Fenster und Projekt des neuen Chats (`None` = das aktuelle), z. B. beim Duplizieren eines Chats ohne Modell.
    pub window: Option<u64>,
    pub project: Option<u64>,
    /// Systemprompt des neuen Chats (#479): Standard des Modells, keiner oder ein Eintrag der Bibliothek.
    pub prompt: crate::user_prompts::Choice,
    /// Text im Eingabefeld des neuen Chats (Kontextmenü „An Chat übergeben“, #525).
    pub draft: Option<String>,
}

/// Standard-Home-Ordner lokaler Chats (#507): die Einstellung (`agent_tools.home_folder`), sonst der Benutzerordner.
pub(super) fn chat_home(setting: &str, user_home: &str) -> String {
    let s = setting.trim();
    if s.is_empty() { user_home.to_string() } else { s.to_string() }
}

/// Arbeitsordner der Agenten-Werkzeuge eines Chats (#507): sein eigener Ordner (`cwd` in `state.json`), sonst – ältere
/// Chats und Chats ohne Projektordner – der Standard-Home-Ordner `home`.
pub(super) fn chat_folder(cwd: &str, home: &str) -> String {
    if cwd.trim().is_empty() { home.to_string() } else { cwd.to_string() }
}

/// Warum der Home-Ordner im Dialog nicht taugt (#507), als (deutsch, englisch); `None` = in Ordnung oder nicht billig
/// prüfbar (Netz- und WSL-Pfade, `~`: die Pfadregeln greifen trotzdem beim ersten Werkzeugaufruf). Leer ist erlaubt
/// (dann der Ordner des Projekts bzw. der Standard).
pub(super) fn home_issue(path: &str) -> Option<(&'static str, &'static str)> {
    let p = path.trim();
    if p.is_empty() || p.starts_with("\\\\") || p.starts_with("//") || (cfg!(windows) && crate::wsl::looks_linux(p)) || p.starts_with('~') {
        return None;
    }
    let path = std::path::Path::new(p);
    if path.has_root() && path.parent().is_none() {
        return Some(("Ein Laufwerks-Stammordner ist als Home-Ordner nicht erlaubt; Datei-Werkzeuge gehen dann nicht.", "A drive root is not allowed as the home folder; file tools will not work there."));
    }
    if !path.is_dir() {
        return Some(("Ordner nicht gefunden – Datei-Werkzeuge gehen erst, wenn es ihn gibt.", "Folder not found – file tools only work once it exists."));
    }
    None
}

/// Warum ein Zusatzordner (#508) nicht taugt, als (deutsch, englisch); `None` = in Ordnung. Wie [`home_issue`] (kein
/// Laufwerks-Stammordner, vorhanden), dazu nur lokale Ordner: Netz- und WSL-Pfade erreicht das Modell nicht.
pub(super) fn extra_dir_issue(path: &str) -> Option<(&'static str, &'static str)> {
    let p = path.trim();
    if p.is_empty() {
        return None;
    }
    if p.starts_with('~') {
        return Some(("Bitte einen vollständigen Pfad angeben.", "Please give a full path."));
    }
    if p.starts_with("\\\\") || p.starts_with("//") || (cfg!(windows) && crate::wsl::looks_linux(p)) {
        return Some(("Netz- und WSL-Ordner gehen als weitere Ordner nicht.", "Network and WSL folders are not supported as extra folders."));
    }
    if !std::path::Path::new(p).is_absolute() {
        return Some(("Bitte einen vollständigen Pfad angeben.", "Please give a full path."));
    }
    let path = std::path::Path::new(p);
    if path.parent().is_none() {
        return Some(("Ein Laufwerks-Stammordner ist als weiterer Ordner nicht erlaubt.", "A drive root is not allowed as an extra folder."));
    }
    if !path.is_dir() {
        return Some(("Ordner nicht gefunden – die Werkzeuge erreichen ihn erst, wenn es ihn gibt.", "Folder not found – the tools only reach it once it exists."));
    }
    // Dieselbe Prüfung wie bei den Werkzeugen (echtes Ziel, gesperrte Ordner wie `.ssh`, `AppData`, `.git`).
    match crate::chat::agent::paths::extra_root(path, &crate::chat::agent::AgentEnv::default()) {
        Err(why) if why.contains("drive root") => Some(("Ein Laufwerks-Stammordner ist als weiterer Ordner nicht erlaubt.", "A drive root is not allowed as an extra folder.")),
        Err(why) if why.starts_with("off-limits") => Some(("Gesperrter Ordner (z. B. .ssh, AppData, .git) – die Werkzeuge dürfen dort nicht hinein.", "Off-limits folder (e.g. .ssh, AppData, .git) – the tools may not go there.")),
        _ => None,
    }
}

/// Liste „Weitere Ordner“ (#508) mit + und − (Dialog „Neuer Chat“ und Einstellungen des Chats). Ein Laufwerks-Stammordner
/// oder Netz-/WSL-Ordner wird gar nicht erst eingetragen (Hinweis); ungültige Einträge stehen rot da, darunter der Grund.
/// Rückgabe: Liste geändert.
pub(super) fn extra_dirs_editor(ui: &mut Ui, salt: &str, dirs: &mut Vec<String>, lang: Lang) -> bool {
    use super::list_edit::{list_editor, pick_entry, ListKind};
    let issue = |p: &str| extra_dir_issue(p).map(|(de, en)| lang.t(de, en).to_string());
    let mut pick = || match pick_entry(ListKind::Folders, &super::folder_picker::Target::Windows, lang, false)? {
        Some((p, note)) => match extra_dir_issue(&p) {
            Some((de, en)) => Err(format!("{}: {}", lang.q(&p), lang.t(de, en))),
            None => Ok(Some((p, note))),
        },
        None => Ok(None),
    };
    let mut changed = false;
    ui.vertical(|ui| {
        changed = list_editor(ui, lang, salt, dirs, ListKind::Folders, crate::state::MAX_CHAT_EXTRA_DIRS, &issue, &mut pick);
        if let Some((de, en)) = dirs.iter().find_map(|d| extra_dir_issue(d)) {
            ui.label(RichText::new(lang.t(de, en)).small().color(err_col()));
        }
    });
    changed
}

/// Hover-Text der Liste „Weitere Ordner“ (#508).
pub(super) fn extra_dirs_hover(lang: Lang) -> &'static str {
    lang.t(
        "Weitere Ordner für diesen Chat (wie --add-dir): Die Agenten-Werkzeuge dürfen dort dasselbe wie im Home-Ordner – lesen und schreiben, mit denselben gesperrten Ordnern und Freigaben. Das Modell erreicht sie über ihren vollständigen Pfad. Laufwerks-Stammordner, Netz- und WSL-Ordner gehen nicht.",
        "More folders for this chat (like --add-dir): the agent tools may do the same there as in the home folder – read and write, with the same blocked folders and approvals. The model reaches them by their full path. Drive roots, network and WSL folders are not allowed.",
    )
}

impl NewChatDlg {
    /// Vorauswahl: zuletzt gewähltes Modell, sonst der erste Server und sein erstes Modell. `cwd` = Ordner des Projekts
    /// bzw. Seitenleisten-Ordners (Vorbelegung des Home-Ordners), sonst der Standard-Home-Ordner.
    pub fn new(settings: &Settings, cwd: Option<String>, group: Option<String>) -> Self {
        let servers = &settings.llm_servers;
        let last = settings.last_chat_model.as_ref().filter(|m| servers.iter().any(|s| s.id == m.server));
        let (server, model) = match last {
            Some(m) => (m.server.clone(), m.model.clone()),
            None => (servers.first().map(|s| s.id.clone()).unwrap_or_default(), String::new()),
        };
        let home = cwd.filter(|c| !c.trim().is_empty()).unwrap_or_else(|| chat_home(&settings.agent_tools.home_folder, &super::home_dir()));
        let mut d = NewChatDlg { server, model, title: String::new(), home, extra_dirs: Vec::new(), group, window: None, project: None, draft: None, prompt: Default::default() };
        d.fix_model(servers);
        d
    }

    /// Modell passend zum Server: ein unbekanntes wird durch das erste bekannte ersetzt (leer, wenn keins bekannt ist).
    pub fn fix_model(&mut self, servers: &[LlmServer]) {
        let names = servers.iter().find(|s| s.id == self.server).map(|s| s.model_names()).unwrap_or_default();
        if !names.contains(&self.model) {
            self.model = names.into_iter().next().unwrap_or_default();
        }
    }

    pub fn meta(&self, servers: &[LlmServer]) -> Option<ChatMeta> {
        let ok = servers.iter().any(|s| s.id == self.server) && !self.model.trim().is_empty();
        ok.then(|| ChatMeta { server: self.server.clone(), model: self.model.trim().to_string() })
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct DlgOut {
    pub create: bool,
    pub cancel: bool,
    pub connect: Option<String>,
    pub open_settings: bool,
}

/// Enter für den Dialog abholen (verbraucht), aber nur, wenn kein Eingabefeld die Tastatur will und kein Aufklappmenü
/// offen ist.
fn take_enter(ui: &Ui) -> bool {
    if ui.ctx().wants_keyboard_input() || egui::Popup::is_any_open(ui.ctx()) {
        return false;
    }
    ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
}

/// Inhalt des Dialogs „Neuer Chat“. Enter legt den Chat an (wenn ein Modell gewählt ist). Esc und Klick daneben
/// schließt der Rahmen ([`egui::Modal`], ein offenes Aufklappmenü schließt Esc zuerst).
pub(super) fn new_chat_body(ui: &mut Ui, d: &mut NewChatDlg, servers: &[LlmServer], conn: &Connector, lang: Lang, env: super::sysprompts_ui::Env) -> DlgOut {
    let mut out = DlgOut::default();
    if servers.is_empty() {
        ui.label(lang.t(
            "Für Chats brauchst du einen Server mit lokalen Modellen, z. B. Ollama. Richte ihn in Einstellungen → Modelle → Server & Modelle ein.",
            "Chats need a server with local models, e.g. Ollama. Set it up in Settings → Models → Servers & models.",
        ));
        ui.add_space(S2);
        ui.horizontal(|ui| {
            if ui.button(RichText::new(lang.t("Einstellungen öffnen", "Open settings")).strong()).clicked() {
                out.open_settings = true;
            }
            if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                out.cancel = true;
            }
        });
        if take_enter(ui) {
            out.open_settings = true;
        }
        return out;
    }
    if !servers.iter().any(|s| s.id == d.server) {
        d.server = servers[0].id.clone();
    }
    d.fix_model(servers);
    let server = servers.iter().find(|s| s.id == d.server).unwrap_or(&servers[0]);
    let mut blocking = None;
    egui::Grid::new("newchat_grid").num_columns(2).spacing([8.0, 8.0]).show(ui, |ui| {
        ui.label(lang.t("Server", "Server"));
        egui::ComboBox::from_id_salt("newchat_server").selected_text(server.label()).width(260.0).show_ui(ui, |ui| {
            for s in servers {
                if ui.selectable_label(s.id == d.server, s.label()).clicked() && s.id != d.server {
                    d.server = s.id.clone();
                    d.model.clear();
                }
            }
        });
        ui.end_row();
        ui.label(lang.t("Modell", "Model"));
        let names = server.model_names();
        if names.is_empty() {
            ui.label(RichText::new(lang.t("Noch keine Modelle bekannt", "No models known yet")).color(style::dim(ui)));
        } else {
            egui::ComboBox::from_id_salt("newchat_model").selected_text(d.model.clone()).width(260.0).show_ui(ui, |ui| {
                for n in &names {
                    ui.selectable_value(&mut d.model, n.clone(), n.as_str());
                }
            });
        }
        ui.end_row();
        // Weitere Felder (#507): je eine beschriftete Zeile in diesem Raster.
        ui.label(lang.t("Titel", "Title")).on_hover_text(title_hover(lang));
        ui.add(egui::TextEdit::singleline(&mut d.title).id_salt("newchat_title").hint_text(lang.t("automatisch", "automatic")).desired_width(260.0)).on_hover_text(title_hover(lang));
        ui.end_row();
        ui.label(lang.t("Home-Ordner", "Home folder")).on_hover_text(home_hover(lang));
        ui.vertical(|ui| {
            blocking = super::folder_picker::field(ui, "newchat_home", &mut d.home, super::folder_picker::Target::Windows, false, lang, &Default::default()).blocking;
            if let Some(b) = &blocking {
                ui.label(RichText::new(b).small().color(err_col()));
            } else if let Some((de, en)) = home_issue(&d.home) {
                ui.label(RichText::new(lang.t(de, en)).small().color(err_col()));
            }
        });
        ui.end_row();
        // Zusatzordner (#508).
        ui.label(lang.t("Weitere Ordner", "Extra folders")).on_hover_text(extra_dirs_hover(lang));
        extra_dirs_editor(ui, "newchat_extra_dirs", &mut d.extra_dirs, lang);
        ui.end_row();
    });
    if !d.model.is_empty() {
        ui.label(RichText::new(model_summary(server, &d.model, lang)).small().color(style::dim(ui)));
        // Systemprompt (#479): Standard des Modells, keiner oder ein Eintrag der Bibliothek.
        super::sysprompts_ui::chat_choice(ui, lang, env, &server.model_cfg(&d.model), &d.model, server.request_context(&d.model, None), &mut d.prompt);
    }
    ui.horizontal(|ui| {
        let busy = conn.busy(&server.id);
        if server.kind != ServerKind::LlamaCpp && ui.add_enabled(!busy, egui::Button::new(lang.t("Verbinden", "Connect"))).on_hover_text(lang.t("Modellliste vom Server abrufen", "Fetch the model list from the server")).clicked() {
            out.connect = Some(server.id.clone());
        }
        if busy {
            ui.spinner();
        }
        if ui.link(lang.t("Einstellungen → Modelle → Server & Modelle", "Settings → Models → Servers & models")).clicked() {
            out.open_settings = true;
        }
    });
    if let Some(e) = conn.errors.get(&server.id) {
        ui.label(RichText::new(e).small().color(err_col()));
    }
    ui.add_space(S2);
    let ok = d.meta(servers).is_some() && blocking.is_none();
    ui.horizontal(|ui| {
        if ui.add_enabled(ok, egui::Button::new(RichText::new(lang.t("Chat beginnen", "Start chat")).strong())).clicked() {
            out.create = true;
        }
        if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
            out.cancel = true;
        }
    });
    if ok && take_enter(ui) {
        out.create = true;
    }
    out
}

/// Hover-Text des Felds „Titel“ im Dialog „Neuer Chat“ (#507).
fn title_hover(lang: Lang) -> &'static str {
    lang.t("Name des Chats in der Liste. Leer lassen: Paneldeck benennt ihn automatisch.", "Name of the chat in the list. Leave it empty and Paneldeck names it automatically.")
}

/// Hover-Text des Felds „Home-Ordner“ im Dialog „Neuer Chat“ (#507).
fn home_hover(lang: Lang) -> &'static str {
    lang.t(
        "Arbeitsordner des Chats: Dateien, Suche, Git und Befehle der Agenten-Werkzeuge bleiben in diesem Ordner. Gesperrte Ordner (Datenordner von Paneldeck, Sicherungen, .ssh, .claude, AppData …) bleiben gesperrt, ein Laufwerks-Stammordner ist nicht erlaubt. Standard: der Ordner des Projekts, sonst der Home-Ordner aus Einstellungen → Modelle → Werkzeuge der Chats.",
        "Working folder of the chat: files, search, git and commands of the agent tools stay inside this folder. Blocked folders (Paneldeck's data folder, backups, .ssh, .claude, AppData …) stay blocked, a drive root is not allowed. Default: the project's folder, else the home folder from Settings → Models → Tools in chats.",
    )
}

/// Der Dialog als [`egui::Modal`]: sperrt alles dahinter (auch Klicks ins Terminal), Esc/Klick daneben bricht ab.
pub(super) fn new_chat_modal(ctx: &egui::Context, d: &mut NewChatDlg, servers: &[LlmServer], conn: &Connector, lang: Lang, env: super::sysprompts_ui::Env) -> DlgOut {
    let mut out = DlgOut::default();
    let r = crate::style::modal(egui::Id::new("new_chat_modal")).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.label(RichText::new(lang.t("Neuer Chat", "New chat")).heading());
        ui.add_space(S1);
        out = new_chat_body(ui, d, servers, conn, lang, env);
    });
    if r.should_close() {
        out.cancel = true;
    }
    out
}

/// Solange der Dialog offen ist, behält kein Widget dahinter den Fokus (sonst bekäme ein Terminal oder die
/// Chat-Eingabe Enter, bevor der Dialog gezeichnet wird). Vor dem Zeichnen der Bereiche aufrufen.
pub(super) fn release_focus(ctx: &egui::Context) {
    ctx.memory_mut(|m| {
        if let Some(f) = m.focused() {
            m.surrender_focus(f);
        }
    });
}

// ---------------------------------------------------------------------------------------------------------------
// Anbindung an die App

impl super::App {
    fn llm_repaint(ctx: &egui::Context) -> Arc<dyn Fn() + Send + Sync> {
        let c = ctx.clone();
        Arc::new(move || c.request_repaint())
    }

    fn llm_connect(&mut self, ctx: &egui::Context, id: &str) {
        let lang = self.settings.language;
        if let Some(s) = self.settings.llm_servers.iter().find(|s| s.id == id) {
            self.llm_conn.start(s, lang, Self::llm_repaint(ctx));
        }
    }

    /// Einstellungen → Modelle → Server & Modelle. Änderungen werden gleich gespeichert (Schlüssel und Stufen sind
    /// Sicherheitseinstellungen) – während gezogen wird (Zahlenfelder) erst beim Loslassen bzw. höchstens alle 500 ms.
    pub(super) fn models_servers_page(&mut self, ui: &mut Ui, cx: &super::settings_items::RowCx) {
        let lang = cx.lang;
        let ctx = ui.ctx().clone();
        let mut changed = false;
        super::settings_items::block(ui, cx, "llm_servers", false, |ui| {
            // llama.cpp (#404): beim Öffnen die Modellordner durchsuchen; einmaliger Hinweis für alte Einträge.
            super::llama_settings_ui::page_shown(&ctx, &mut self.models_ui.llama, &self.settings.llm_servers);
            if super::llama_settings_ui::migration_hint(ui, lang, &mut self.settings.llm_servers, &mut self.settings.llamacpp_hint_dismissed) {
                changed = true;
            }
            self.models_ui.prompt.global = self.settings.chat_prompt_parts;
            self.models_ui.prompt.library = self.sys_prompts.iter().map(|e| (e.id.clone(), e.name.clone())).collect();
            self.models_ui.prompt.repaint = Some(Self::llm_repaint(&ctx));
            let out = models_tab(ui, lang, &mut self.settings.llm_servers, &mut self.models_ui, &self.llm_conn, crate::mcp::expert_mode());
            self.settings.chat_prompt_parts = self.models_ui.prompt.global;
            for id in &out.connect {
                self.llm_connect(&ctx, id);
            }
            changed |= out.changed;
        });
        self.models_page_done(&ctx, changed);
        super::settings_items::link(ui, cx, lang.t("MCP-Stufe für externe Agenten:", "MCP level for external agents:"), super::settings_nav::Page::AgentsAccess);
    }

    /// Einstellungen → Modelle → Werkzeuge der Chats.
    pub(super) fn models_tools_page(&mut self, ui: &mut Ui, cx: &super::settings_items::RowCx) {
        let lang = cx.lang;
        let ctx = ui.ctx().clone();
        let mut changed = false;
        super::settings_items::block(ui, cx, "agent_tools", false, |ui| {
            changed = agent_tools_section(ui, lang, &mut self.settings.agent_tools, &mut self.models_ui);
        });
        self.models_page_done(&ctx, changed);
    }

    /// Einstellungen → Modelle → Kompaktieren.
    pub(super) fn models_compact_page(&mut self, ui: &mut Ui, cx: &super::settings_items::RowCx) {
        let lang = cx.lang;
        let ctx = ui.ctx().clone();
        let mut changed = false;
        super::settings_items::block(ui, cx, "chat_compact", false, |ui| {
            changed = compact_section(ui, lang, &mut self.settings.chat_compact);
        });
        self.models_page_done(&ctx, changed);
    }

    /// Einstellungen → Modelle → Agentenmodus (#328).
    pub(super) fn models_agent_page(&mut self, ui: &mut Ui, cx: &super::settings_items::RowCx) {
        let lang = cx.lang;
        let ctx = ui.ctx().clone();
        let mut names: Vec<String> = self.settings.llm_servers.list.iter().flat_map(|s| s.models.iter().map(|m| m.name.clone()).chain(s.last_models.iter().map(|m| m.name.clone()))).collect();
        names.sort();
        names.dedup();
        let mut changed = false;
        let dir = self.dir.clone();
        super::settings_items::block(ui, cx, "chat_agent", false, |ui| {
            changed = agent_section(ui, lang, &mut self.settings.chat_agent, &names);
            // Vorlage `agent-prompt.md` (#328: „bearbeitbar wie system-prompt.md“).
            super::agent_prompt_ui::agent_prompt_section(ui, lang, &dir);
        });
        self.models_page_done(&ctx, changed);
    }

    /// Einstellungen → Modelle → Gedächtnis (#510).
    pub(super) fn models_memory_page(&mut self, ui: &mut Ui, cx: &super::settings_items::RowCx) {
        let lang = cx.lang;
        let ctx = ui.ctx().clone();
        let mut changed = false;
        let dir = self.dir.clone();
        super::settings_items::block(ui, cx, "chat_memory", false, |ui| {
            changed = super::chat_memory_ui::memory_section(ui, lang, &mut self.settings.chat_memory, &dir);
        });
        self.models_page_done(&ctx, changed);
    }

    /// Einstellungen → Modelle → Hooks der Chats (#511).
    pub(super) fn models_hooks_page(&mut self, ui: &mut Ui, cx: &super::settings_items::RowCx) {
        let lang = cx.lang;
        let ctx = ui.ctx().clone();
        let mut changed = false;
        super::settings_items::block(ui, cx, "chat_hooks", false, |ui| {
            changed = super::chat_hooks_ui::hooks_section(ui, lang, &mut self.settings.chat_hooks);
        });
        self.models_page_done(&ctx, changed);
    }

    fn models_page_done(&mut self, ctx: &egui::Context, changed: bool) {
        if changed {
            self.models_ui.dirty_since.get_or_insert_with(std::time::Instant::now);
        }
        self.models_save_tick(ctx);
    }

    /// Verzögertes Speichern des Reiters „Modelle“ (siehe `models_settings_ui`); läuft jedes Bild im Hauptdurchgang.
    pub(super) fn models_save_tick(&mut self, ctx: &egui::Context) {
        let Some(t) = self.models_ui.dirty_since else { return };
        let dragging = ctx.input(|i| i.pointer.any_down());
        if save_due(t.elapsed(), dragging) {
            self.models_ui.dirty_since = None;
            crate::state::save_json(&self.dir.join("settings.json"), &self.settings);
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    /// Standard-Home-Ordner lokaler Chats (#507): Einstellung, sonst der Benutzerordner.
    pub(super) fn chat_home_default(&self) -> String {
        chat_home(&self.settings.agent_tools.home_folder, &super::home_dir())
    }

    /// Vorbelegung des Home-Ordners im Dialog „Neuer Chat“ (#507): `cwd` (z. B. Ordner des Seitenleisten-Ordners), sonst
    /// der Ordner des Projekts `project` (`None` = aktives Projekt); `None` = keiner (dann der Standard-Home-Ordner).
    pub(super) fn chat_prefill(&self, cwd: Option<String>, project: Option<u64>) -> Option<String> {
        let pid = project.unwrap_or(self.active_project);
        cwd.filter(|c| !c.trim().is_empty()).or_else(|| self.projects.iter().find(|p| p.id == pid).map(|p| p.folder.clone()).filter(|f| !f.trim().is_empty()))
    }

    /// Dialog „Neuer Chat“ (je Fenster).
    pub(super) fn new_chat_ui(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.new_chat.take() else { return };
        let lang = self.settings.language;
        let before = (d.server.clone(), d.model.clone());
        let out = new_chat_modal(ctx, &mut d, &self.settings.llm_servers, &self.llm_conn, lang, super::sysprompts_ui::Env { lib: &self.sys_prompts, user: &self.settings.chat_user_name });
        // llama.cpp (#404): das gewählte Modell lädt schon im Hintergrund.
        if (d.server.clone(), d.model.clone()) != before && !d.model.is_empty() {
            if let Some(s) = self.settings.llm_servers.iter().find(|s| s.id == d.server) {
                super::llama_ui::preload(s, &d.model, lang);
            }
        }
        if let Some(id) = &out.connect {
            self.llm_connect(ctx, id);
        }
        if out.open_settings {
            self.open_settings(super::settings_nav::Page::ModelsServers);
            return;
        }
        if out.create {
            if let Some(meta) = d.meta(&self.settings.llm_servers) {
                if self.settings.last_chat_model.as_ref() != Some(&meta) {
                    self.settings.last_chat_model = Some(meta.clone());
                    crate::state::save_json(&self.dir.join("settings.json"), &self.settings);
                }
                // Gewählter Prompt als Momentaufnahme (#479); ein gelöschter Eintrag ergibt keinen.
                let cfg = self.settings.llm_servers.iter().find(|s| s.id == meta.server).map(|s| s.model_cfg(&meta.model)).unwrap_or_default();
                let sys_prompt = crate::user_prompts::resolve(&d.prompt, &self.sys_prompts, &cfg);
                // Titel und Home-Ordner (#507): leer = automatischer Name bzw. Ordner des Projekts, sonst Standard-Home-Ordner.
                let title = Some(d.title.trim().to_string()).filter(|t| !t.is_empty());
                let cwd = Some(d.home.trim().to_string()).filter(|c| !c.is_empty());
                let id = self.new_session(ctx, super::NewOpts { cwd, name: title, group: d.group.clone(), window: d.window, project: d.project, chat: Some(meta), sys_prompt: Some(sys_prompt), extra_dirs: d.extra_dirs.clone(), ..super::NewOpts::default() });
                if let Some(t) = d.draft.take()
                    && let Some(c) = self.entries.get_mut(&id).and_then(|e| e.chat.as_mut())
                {
                    c.draft = t;
                    c.focus_input = true;
                }
                return;
            }
        }
        if !out.cancel {
            self.new_chat = Some(d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(name: &str, tools: Option<bool>) -> ModelInfo {
        ModelInfo { name: name.into(), tools, context_length: Some(4096), vision: None }
    }
    use crate::llm::http::fake::{Canned, Fake};
    use crate::llm::http::Method;
    use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
    use std::time::{Duration, Instant};

    struct H {
        ctx: egui::Context,
        t: f64,
        texts: Vec<String>,
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    impl H {
        fn new() -> H {
            H { ctx: egui::Context::default(), t: 0.0, texts: Vec::new(), shapes: Vec::new() }
        }
        fn run<R: Default>(&mut self, events: Vec<Event>, mut f: impl FnMut(&mut Ui) -> R) -> R {
            self.t += 0.05;
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 1400.0))), time: Some(self.t), events, ..Default::default() };
            let mut res = R::default();
            let full = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    res = f(ui);
                });
            });
            self.texts = full.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect();
            self.shapes = full.shapes;
            res
        }
        fn has(&self, s: &str) -> bool {
            self.texts.iter().any(|t| t.contains(s))
        }
        fn pos_of(&self, text: &str) -> Pos2 {
            self.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect().center()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{text} nicht gefunden in {:?}", self.texts))
        }
        /// Klick auf den Text `text`; liefert die Ergebnisse der drei Bilder (zusammengefasst über `merge`).
        fn click<R: Default>(&mut self, text: &str, f: impl FnMut(&mut Ui) -> R, merge: impl FnMut(&mut R, R)) -> R {
            let pos = self.pos_of(text);
            self.click_at(pos, f, merge)
        }
        /// Klick an die Stelle `pos` (wie [`H::click`]).
        fn click_at<R: Default>(&mut self, pos: Pos2, mut f: impl FnMut(&mut Ui) -> R, mut merge: impl FnMut(&mut R, R)) -> R {
            let btn = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            let mut acc = self.run(vec![Event::PointerMoved(pos)], &mut f);
            for e in [btn(true), btn(false)] {
                let r = self.run(vec![e], &mut f);
                merge(&mut acc, r);
            }
            acc
        }
    }

    fn merge_models(a: &mut ModelsOut, b: ModelsOut) {
        a.changed |= b.changed;
        a.connect.extend(b.connect);
    }

    fn merge_dlg(a: &mut DlgOut, b: DlgOut) {
        a.create |= b.create;
        a.cancel |= b.cancel;
        a.open_settings |= b.open_settings;
        a.connect = a.connect.take().or(b.connect);
    }

    #[test]
    fn models_tab_suggests_ollama_adds_server_and_shows_url_errors() {
        for lang in [Lang::En, Lang::De] {
            let conn = Connector::with_transport(Arc::new(Fake::default()));
            let mut servers = LlmServers::default();
            let mut st = ModelsUi::default();
            let mut h = H::new();
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            assert!(h.has(lang.t("Ollama auf diesem Rechner", "Ollama on this computer")), "{:?}", h.texts);
            assert!(h.has(lang.t("unabhängig von der MCP-Stufe", "independent of the MCP level")));
            let o = h.click(lang.t("Hinzufügen", "Add"), |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert!(o.changed);
            assert_eq!(servers.len(), 1);
            assert_eq!((servers[0].kind, servers[0].url.as_str()), (ServerKind::Ollama, "http://localhost:11434"));
            assert!(o.connect.is_empty(), "kein automatischer Abruf");
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            assert!(h.has(lang.t("Noch keine Modelle bekannt", "No models known yet")));
            // Verbinden meldet den Server
            let o = h.click(lang.t("Verbinden", "Connect"), |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert_eq!(o.connect, vec![servers[0].id.clone()]);
            // Neuer Server mit öffentlicher Adresse: Fehler sofort, Speichern legt nichts an.
            h.click(lang.t("+ Server hinzufügen", "+ Add server"), |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert!(st.form.as_ref().is_some_and(|f| f.id.is_none()));
            st.form.as_mut().unwrap().url = "http://8.8.8.8:11434".into();
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            assert!(h.has(lang.t("Adresse nicht erlaubt", "Address not allowed")), "{:?}", h.texts);
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            let o = h.click(lang.t("Speichern", "Save"), |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert!(!o.changed && servers.len() == 1 && st.form.as_ref().is_some_and(|f| f.error.is_some()));
            // Gültige private Adresse: gespeichert
            let f = st.form.as_mut().unwrap();
            f.url = "http://192.168.1.20:1234/v1".into();
            f.kind = ServerKind::OpenAi;
            f.error = None;
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            let o = h.click(lang.t("Speichern", "Save"), |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert!(o.changed && st.form.is_none());
            assert_eq!(servers.len(), 2);
            let want = lang.t("OpenAI-kompatibel", "OpenAI-compatible");
            assert_eq!((servers[1].kind, servers[1].url.as_str(), servers[1].name.as_str()), (ServerKind::OpenAi, "http://192.168.1.20:1234/v1", want));
        }
    }

    #[test]
    fn model_row_controls_change_the_model_config() {
        for lang in [Lang::En, Lang::De] {
            let conn = Connector::with_transport(Arc::new(Fake::default()));
            let mut servers: LlmServers = vec![LlmServer { id: "s1".into(), name: "Box".into(), url: "http://localhost:11434".into(), last_models: vec![info("llama3", Some(true)), info("tiny", Some(false))], ..Default::default() }].into();
            let mut st = ModelsUi::default();
            let mut h = H::new();
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            assert!(h.has("llama3") && h.has(lang.t("keine Werkzeuge", "no tools")), "{:?}", h.texts);
            let head = format!("llama3{}", model_summary(&servers[0], "llama3", lang));
            h.click(&head, |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            for _ in 0..5 {
                h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            }
            assert!(h.has(lang.t("Vor Schreib-Aktionen nachfragen", "Ask before write actions")), "{:?}", h.texts);
            // Standard „Aus“, noch nicht gewählt: keine Werkzeugliste
            assert!(!h.has("list_sessions"), "Standard Aus: keine Werkzeugliste");
            assert!(!servers[0].model_cfg("llama3").level_chosen);
            // (Ohne `o.changed`: die neu erscheinende Werkzeugliste löst in egui einen zweiten Durchgang aus, dessen
            // Ergebnis die Hilfsfunktion zurückgibt.)
            h.click(lang.t("Lesen", "Read"), |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert_eq!(servers[0].model_cfg("llama3").level, McpLevel::Read);
            assert!(servers[0].model_cfg("llama3").level_chosen, "Wahl im Reiter gilt als getroffen");
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            assert!(h.has("list_sessions"), "Werkzeugliste bei Stufe Lesen");
            // #414: auch die Schreib-Werkzeuge stehen da (das Modell kennt sie), gekennzeichnet als „braucht Steuern“
            assert!(h.has("send_text") && h.has(above_level_mark(lang)), "Schreib-Werkzeuge gelistet und gekennzeichnet: {:?}", h.texts);
            // Stufe Steuern
            let o = h.click(lang.t("Steuern", "Control"), |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert!(o.changed);
            assert_eq!(servers[0].model_cfg("llama3").level, McpLevel::Control);
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            assert!(h.has("send_text") && !h.has(above_level_mark(lang)), "{:?}", h.texts);
            // Werkzeug abwählen
            let o = h.click("list_sessions", |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert!(o.changed);
            assert_eq!(servers[0].model_cfg("llama3").disabled_tools, vec!["list_sessions".to_string()]);
            // Standard-aus-Werkzeug (#393): ohne Häkchen, gekennzeichnet; anhaken schaltet es ein, abhaken wieder aus.
            assert!(h.has("list_alarms") && h.has(default_off_mark(lang)), "{:?}", h.texts);
            assert!(!crate::chat::tools::tool_checked(&servers[0].model_cfg("llama3"), "list_alarms"));
            let o = h.click("list_alarms", |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert!(o.changed);
            assert_eq!(servers[0].model_cfg("llama3").enabled_tools, vec!["list_alarms".to_string()]);
            assert!(crate::chat::tools::tool_checked(&servers[0].model_cfg("llama3"), "list_alarms"));
            h.click("list_alarms", |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert!(servers[0].model_cfg("llama3").enabled_tools.is_empty() && !crate::chat::tools::tool_checked(&servers[0].model_cfg("llama3"), "list_alarms"));
            assert!(!default_off_mark(lang).is_empty() && default_off_mark(Lang::De) != default_off_mark(Lang::En));
            // Nachfragen ausschalten, Werkzeugaufrufe „Aus“
            h.click(lang.t("Vor Schreib-Aktionen nachfragen", "Ask before write actions"), |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert!(!servers[0].model_cfg("llama3").ask_write);
            h.click(lang.t("An", "On"), |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert_eq!(servers[0].tools_supported("llama3"), Some(true));
            h.click(lang.t("eigene", "custom"), |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert_eq!(servers[0].model_cfg("llama3").context_length, Some(4096));
            assert_eq!(servers[0].models.len(), 1, "nur das geänderte Modell wird gespeichert");
        }
    }

    /// Einstellungen → Modelle → Kompaktieren (#359): Schalter aus als Standard, Klick schaltet ein, Beispiele des
    /// Sicherheitsfensters, „Standard“ setzt die Zahlen zurück; Texte in beiden Sprachen.
    #[test]
    fn compact_section_switches_auto_mode_and_resets_to_defaults() {
        use crate::chat::compact::CompactSettings;
        let mut s = CompactSettings::default();
        let mut h = H::new();
        let changed = h.run(vec![], |ui| compact_section(ui, Lang::En, &mut s));
        assert!(!changed && !s.auto);
        assert!(h.has("Compacting chats") && h.has("Without the automatic mode, old messages drop out as before."));
        assert!(h.has("Kept free for the summary itself, so that its request always fits into the context (8K → 4096, 32K → 4915, 128K → 19660 tokens)."));
        assert!(!h.has("Default"), "Standardwerte: kein Knopf");
        let changed = h.click("compact before a request when the context is almost full", |ui| compact_section(ui, Lang::En, &mut s), |a, b| *a |= b);
        assert!(changed && s.auto, "Klick schaltet ein");
        s.threshold_percent = 60;
        s.window_min = 8192;
        h.run(vec![], |ui| compact_section(ui, Lang::En, &mut s));
        assert!(h.has("(8K → 4096, 32K → 8192, 128K → 19660 tokens)"), "Hälfte des Kontexts als Obergrenze");
        let changed = h.click("Default", |ui| compact_section(ui, Lang::En, &mut s), |a, b| *a |= b);
        assert!(changed);
        assert_eq!(s, CompactSettings { auto: true, ..CompactSettings::default() }, "Standard lässt den Schalter");
        h.run(vec![], |ui| compact_section(ui, Lang::De, &mut s));
        assert!(h.has("Kompaktieren der Chats") && h.has("vor einer Anfrage kompaktieren, wenn der Kontext fast voll ist") && h.has("Sicherheitsfenster"));
    }

    #[test]
    fn token_numbers_are_grouped_and_parsed() {
        assert_eq!(group_digits(0, Lang::En), "0");
        assert_eq!(group_digits(256, Lang::En), "256");
        assert_eq!(group_digits(4096, Lang::En), "4,096");
        assert_eq!(group_digits(1_048_576, Lang::En), "1,048,576");
        assert_eq!(group_digits(1_048_576, Lang::De), "1.048.576");
        assert_eq!(group_digits(16 << 20, Lang::De), "16.777.216");
        assert_eq!(parse_digits("1,048,576"), Some(1_048_576.0));
        assert_eq!(parse_digits("1.048.576"), Some(1_048_576.0));
        assert_eq!(parse_digits(" 6 000 "), Some(6000.0));
        assert_eq!(parse_digits("6000"), Some(6000.0));
        assert_eq!(parse_digits("abc"), None);
        assert_eq!(parse_digits(""), None);
        assert_eq!(context_default_label(Some(131_072), Lang::En), "from the server: 128K · 131,072 tokens");
        assert_eq!(context_default_label(Some(6000), Lang::De), "vom Server: 6.000 Tokens");
        assert_eq!(context_default_label(None, Lang::En), "default 8K · 8,192 tokens");
    }

    /// Regler der Kontextlänge: gesperrt beim Standard, alter Wert bleibt bis zur Bewegung, Pfeiltasten = eine Stufe,
    /// das Zahlenfeld nimmt jeden Wert von 256 bis 16M.
    #[test]
    fn context_slider_steps_keeps_old_values_and_accepts_free_values() {
        for lang in [Lang::En, Lang::De] {
            let conn = Connector::with_transport(Arc::new(Fake::default()));
            let mut s = LlmServer { id: "s1".into(), name: "Box".into(), url: "http://localhost:11434".into(), last_models: vec![info("llama3", Some(true)), info("old", Some(true))], ..Default::default() };
            s.set_model_cfg(config::LlmModel { context_length: Some(6000), ..config::LlmModel::named("old") });
            let mut servers: LlmServers = vec![s].into();
            let mut st = ModelsUi::default();
            let mut h = H::new();
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            let head = format!("llama3{}", model_summary(&servers[0], "llama3", lang));
            h.click(&head, |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            for _ in 0..5 {
                h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            }
            // Standard: Regler sichtbar, aber gesperrt; Anzeige mit Kurzform und voller Zahl.
            let def = context_default_label(Some(4096), lang);
            assert!(h.has(&def), "{:?}", h.texts);
            let rail_y = h.pos_of(&def).y;
            let custom_right = text_rect(&h, lang.t("eigene", "custom")).right();
            let off_rail = Pos2::new(custom_right + 60.0, rail_y);
            h.click_at(off_rail, |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert_eq!(servers[0].model_cfg("llama3").context_length, None, "gesperrter Regler ändert nichts");
            // Eigene: startet bei der erkannten Länge (4096 = Stufe), Regler ganz links anklicken, dann Pfeiltasten.
            h.click(lang.t("eigene", "custom"), |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert_eq!(servers[0].model_cfg("llama3").context_length, Some(4096));
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            assert!(h.has("4K") && h.has(&format!("{} {}", group_digits(4096, lang), lang.t("Tokens", "tokens"))), "{:?}", h.texts);
            let left = Pos2::new(text_rect(&h, lang.t("eigene", "custom")).right() + 12.0, rail_y);
            h.click_at(left, |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            assert_eq!(servers[0].model_cfg("llama3").context_length, Some(4096), "ganz links = 4096");
            for _ in 0..2 {
                h.run(vec![key_ev(Key::ArrowRight)], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            }
            assert_eq!(servers[0].model_cfg("llama3").context_length, Some(16384), "→ verdoppelt je Stufe");
            h.run(vec![key_ev(Key::ArrowLeft)], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            assert_eq!(servers[0].model_cfg("llama3").context_length, Some(8192), "← halbiert");
            for _ in 0..12 {
                h.run(vec![key_ev(Key::ArrowRight)], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            }
            assert_eq!(servers[0].model_cfg("llama3").context_length, Some(1 << 20), "höchstens 1M");
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            assert!(h.has("1M") && h.has(&group_digits(1 << 20, lang)), "{:?}", h.texts);
            // Zahlenfeld: freier Wert (auch über 1M), der Regler zeigt die nächste Stufe, der Wert bleibt exakt.
            let field = format!("{} {}", group_digits(1 << 20, lang), lang.t("Tokens", "tokens"));
            h.click(&field, |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            let sel_all = Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND };
            h.run(vec![sel_all, Event::Text(group_digits(3_000_000, lang))], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            h.run(vec![key_ev(Key::Enter)], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            assert_eq!(servers[0].model_cfg("llama3").context_length, Some(3_000_000), "freier Wert bleibt exakt: {:?}", h.texts);
            assert!(h.has(&group_digits(3_000_000, lang)), "{:?}", h.texts);
            // Altes Modell mit 6000: unverändert angezeigt und gespeichert, solange der Regler nicht bewegt wird.
            let head_old = format!("old{}", model_summary(&servers[0], "old", lang));
            h.click(&head_old, |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false), merge_models);
            for _ in 0..5 {
                h.run(vec![], |ui| models_tab(ui, lang, &mut servers, &mut st, &conn, false));
            }
            assert!(h.has(&format!("{} {}", group_digits(6000, lang), lang.t("Tokens", "tokens"))), "{:?}", h.texts);
            assert_eq!(servers[0].model_cfg("old").context_length, Some(6000), "Anzeigen allein ändert nichts");
        }
    }

    fn text_rect(h: &H, text: &str) -> Rect {
        h.shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{text} nicht gefunden in {:?}", h.texts))
    }

    #[test]
    fn edit_form_keeps_and_clears_the_key_and_validates() {
        let lang = Lang::En;
        let mut servers = vec![LlmServer { id: "s1".into(), name: "A".into(), url: "http://localhost:11434".into(), api_key: "BLOB".into(), last_models: vec![info("m", None)], ..Default::default() }];
        let mut f = ServerForm::edit(&servers[0]);
        assert!(f.has_key && f.key.is_empty());
        f.name = "B".into();
        assert_eq!(f.apply(&mut servers, lang).unwrap(), "s1");
        assert_eq!((servers[0].name.as_str(), servers[0].api_key.as_str(), servers[0].last_models.len()), ("B", "BLOB", 1), "Schlüssel bleibt, Liste bleibt");
        f.clear_key = true;
        f.url = "http://localhost:11435".into();
        f.apply(&mut servers, lang).unwrap();
        assert!(servers[0].api_key.is_empty());
        assert!(servers[0].last_models.is_empty(), "neue Adresse: alte Modellliste verworfen");
        f.key = "bad\nkey".into();
        assert!(f.apply(&mut servers, lang).unwrap_err().contains("API key"));
        f.url = "http://8.8.8.8".into();
        f.key.clear();
        assert!(f.apply(&mut servers, lang).unwrap_err().contains("Address not allowed"));
        assert_eq!(servers[0].url, "http://localhost:11435", "nichts übernommen");
    }

    #[cfg(windows)]
    #[test]
    fn new_key_is_stored_encrypted() {
        let mut servers = Vec::new();
        let mut f = ServerForm::new_server(ServerKind::OpenAi);
        f.key = " sk-secret ".into();
        let id = f.apply(&mut servers, Lang::En).unwrap();
        let s = servers.iter().find(|s| s.id == id).unwrap();
        assert!(!s.api_key.is_empty() && !s.api_key.contains("sk-secret"));
        assert_eq!(llm::secret::unprotect(&s.api_key).unwrap(), "sk-secret");
        assert_eq!(s.endpoint(Lang::En).unwrap().api_key.as_deref(), Some("sk-secret"));
    }

    #[test]
    fn unreadable_entries_are_shown_and_can_be_removed() {
        for lang in [Lang::En, Lang::De] {
            let conn = Connector::with_transport(Arc::new(Fake::default()));
            let mut all: LlmServers = serde_json::from_str(r#"[{"id":"x","name":"Future","kind":"anthropic"}]"#).unwrap();
            let mut st = ModelsUi::default();
            let mut h = H::new();
            h.run(vec![], |ui| models_tab(ui, lang, &mut all, &mut st, &conn, false));
            assert!(h.has("Future (anthropic)") && h.has(lang.t("bleibt unverändert erhalten", "kept unchanged")), "{:?}", h.texts);
            assert!(!h.has("unknown variant"), "serde-Text nur im Tooltip");
            assert!(h.has(lang.t("Ollama auf diesem Rechner", "Ollama on this computer")), "kein lesbarer Server: Vorschlag bleibt");
            let o = h.click(lang.t("Entfernen", "Remove"), |ui| models_tab(ui, lang, &mut all, &mut st, &conn, false), merge_models);
            assert!(o.changed && all.unreadable.is_empty());
        }
    }

    #[test]
    fn save_is_debounced_while_dragging() {
        assert!(save_due(Duration::ZERO, false));
        assert!(!save_due(Duration::from_millis(100), true));
        assert!(save_due(Duration::from_millis(500), true));
        let f = ServerForm { key: "sk-secret".into(), ..ServerForm::new_server(ServerKind::Ollama) };
        let s = format!("{f:?}");
        assert!(!s.contains("sk-secret") && s.contains("***"), "{s}");
    }

    #[test]
    fn connector_drops_results_for_a_changed_server() {
        let tags = r#"{"models":[{"name":"old-model"}]}"#;
        let fake = Fake::default().with(Method::Get, "http://localhost:11434/api/tags", Canned::ok(tags)).with(Method::Post, "http://localhost:11434/api/show", Canned::status(404, "{}"));
        let mut c = Connector::with_transport(Arc::new(fake));
        let mut servers = vec![LlmServer { id: "a".into(), url: "http://localhost:11434".into(), ..Default::default() }];
        c.start(&servers[0], Lang::En, Arc::new(|| {}));
        // Während des Abrufs wird die Adresse geändert: das Ergebnis gehört nicht mehr zu diesem Server.
        servers[0].url = "http://localhost:11500".into();
        std::thread::sleep(Duration::from_millis(200));
        assert!(!c.poll(&mut servers, Lang::En));
        assert!(servers[0].last_models.is_empty() && !c.busy("a") && !c.errors.contains_key("a"));
        // Ebenso beim Wechsel des Typs.
        servers[0].url = "http://localhost:11434".into();
        c.start(&servers[0], Lang::En, Arc::new(|| {}));
        servers[0].kind = ServerKind::OpenAi;
        std::thread::sleep(Duration::from_millis(200));
        assert!(!c.poll(&mut servers, Lang::En));
        assert!(servers[0].last_models.is_empty());
    }

    #[test]
    fn connector_stores_the_model_list_and_reports_errors() {
        let tags = r#"{"models":[{"name":"llama3"},{"name":"phi"}]}"#;
        let show = r#"{"capabilities":["completion","tools"],"model_info":{"llama.context_length":8192}}"#;
        let fake = Fake::default()
            .with(Method::Get, "http://localhost:11434/api/tags", Canned::ok(tags))
            .with(Method::Post, "http://localhost:11434/api/show", Canned::ok(show));
        let mut c = Connector::with_transport(Arc::new(fake));
        let mut servers = vec![
            LlmServer { id: "a".into(), url: "http://localhost:11434".into(), ..Default::default() },
            LlmServer { id: "b".into(), url: "http://localhost:9".into(), ..Default::default() },
            LlmServer { id: "k".into(), url: "http://localhost:11434".into(), api_key: "%%%".into(), ..Default::default() },
        ];
        for s in servers.clone() {
            c.start(&s, Lang::En, Arc::new(|| {}));
        }
        assert!(c.errors.get("k").is_some_and(|e| e.contains("decrypted")), "Schlüsselfehler sofort");
        assert!(c.busy("a") && c.busy("b") && !c.busy("k"));
        let t = Instant::now();
        let mut changed = false;
        while (c.busy("a") || c.busy("b")) && t.elapsed() < Duration::from_secs(5) {
            changed |= c.poll(&mut servers, Lang::En);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(changed);
        assert_eq!(servers[0].last_models, vec![ModelInfo { name: "llama3".into(), tools: Some(true), context_length: Some(8192), vision: Some(false) }, ModelInfo { name: "phi".into(), tools: Some(true), context_length: Some(8192), vision: Some(false) }]);
        assert!(servers[1].last_models.is_empty());
        assert!(c.errors.contains_key("b"), "unbekannte Adresse der Attrappe: Fehler");
    }

    fn settings_with(servers: Vec<LlmServer>, last: Option<ChatMeta>) -> Settings {
        Settings { llm_servers: servers.into(), last_chat_model: last, ..Settings::default() }
    }

    #[test]
    fn dialog_preselects_and_fixes_the_model() {
        let a = LlmServer { id: "a".into(), name: "A".into(), last_models: vec![info("m1", None), info("m2", None)], ..Default::default() };
        let b = LlmServer { id: "b".into(), name: "B".into(), ..Default::default() };
        let s = settings_with(vec![a.clone(), b.clone()], None);
        let d = NewChatDlg::new(&s, None, None);
        assert_eq!((d.server.as_str(), d.model.as_str()), ("a", "m1"));
        let s = settings_with(vec![a.clone(), b.clone()], Some(ChatMeta { server: "a".into(), model: "m2".into() }));
        assert_eq!(NewChatDlg::new(&s, None, None).model, "m2", "letzte Wahl");
        let s = settings_with(vec![a.clone(), b.clone()], Some(ChatMeta { server: "a".into(), model: "weg".into() }));
        assert_eq!(NewChatDlg::new(&s, None, None).model, "m1", "unbekanntes Modell → erstes");
        let s = settings_with(vec![a.clone(), b.clone()], Some(ChatMeta { server: "gone".into(), model: "m2".into() }));
        assert_eq!(NewChatDlg::new(&s, None, None).server, "a");
        let s = settings_with(vec![b.clone(), a.clone()], Some(ChatMeta { server: "b".into(), model: "x".into() }));
        let d = NewChatDlg::new(&s, Some("C:\\x".into()), Some("grp".into()));
        assert_eq!((d.server.as_str(), d.model.as_str(), d.meta(&s.llm_servers)), ("b", "", None), "ohne Modell kein Chat");
        assert_eq!((d.home.as_str(), d.title.as_str()), ("C:\\x", ""), "Ordner des Projekts als Home-Ordner (#507)");
        let d = NewChatDlg { server: "a".into(), model: "m2".into(), ..Default::default() };
        assert_eq!(d.meta(&s.llm_servers), Some(ChatMeta { server: "a".into(), model: "m2".into() }));
    }

    /// #507: Home-Ordner – Vorbelegung, Standard aus den Einstellungen, ältere Chats ohne Ordner.
    #[test]
    fn chat_home_folder_defaults_and_old_chats() {
        assert_eq!(chat_home("", "C:\\Users\\u"), "C:\\Users\\u", "Standard: Benutzerordner");
        assert_eq!(chat_home("  ", "/home/u"), "/home/u");
        assert_eq!(chat_home(" D:\\chats ", "C:\\Users\\u"), "D:\\chats", "Einstellung");
        // Ältere Chats (ohne Ordner in state.json) bekommen den Standard-Home-Ordner; eigene Ordner bleiben.
        assert_eq!(chat_folder("", "C:\\Users\\u"), "C:\\Users\\u");
        assert_eq!(chat_folder("   ", "C:\\Users\\u"), "C:\\Users\\u");
        assert_eq!(chat_folder("C:\\proj", "C:\\Users\\u"), "C:\\proj");
        // Ein alter Chat aus state.json ohne `cwd` lädt mit leerem Ordner – und fällt damit auf den Standard zurück.
        let old: crate::state::SessionMeta = serde_json::from_value(serde_json::json!({"id": 4, "name": "Chat", "kind": "chat"})).unwrap();
        assert_eq!(chat_folder(&old.cwd, "C:\\Users\\u"), "C:\\Users\\u");
        // Dialog: ohne Projektordner der Standard aus den Einstellungen, sonst der Benutzerordner.
        let mut s = Settings::default();
        assert_eq!(NewChatDlg::new(&s, None, None).home, super::super::home_dir());
        assert_eq!(NewChatDlg::new(&s, Some("  ".into()), None).home, super::super::home_dir(), "leer = kein Projektordner");
        s.agent_tools.home_folder = "D:\\chats".into();
        assert_eq!(NewChatDlg::new(&s, None, None).home, "D:\\chats");
        assert_eq!(NewChatDlg::new(&s, Some("C:\\proj".into()), None).home, "C:\\proj", "Projektordner geht vor");
        // Prüfung im Dialog: Laufwerks-Stammordner und fehlende Ordner melden, leer/Netz/WSL nicht.
        let drive = if cfg!(windows) { "C:\\" } else { "/" };
        assert!(home_issue(drive).is_some_and(|(_, en)| en.contains("drive root")));
        let missing = std::env::temp_dir().join(format!("pd-507-missing-{}", std::process::id()));
        assert!(home_issue(&missing.to_string_lossy()).is_some_and(|(_, en)| en.contains("not found")));
        assert_eq!(home_issue(&std::env::temp_dir().to_string_lossy()), None);
        assert_eq!(home_issue(""), None);
        assert_eq!(home_issue("\\\\wsl.localhost\\Ubuntu\\home\\u"), None);
    }

    /// #507: Der Dialog hat die Zeilen Modell, Titel und Home-Ordner; ein fehlender Ordner zeigt einen Hinweis.
    #[test]
    fn dialog_ui_has_title_and_home_rows() {
        for lang in [Lang::En, Lang::De] {
            let conn = Connector::with_transport(Arc::new(Fake::default()));
            let servers = vec![LlmServer { id: "a".into(), name: "Box".into(), last_models: vec![info("m1", None)], ..Default::default() }];
            let home = std::env::temp_dir().to_string_lossy().to_string();
            let mut d = NewChatDlg { server: "a".into(), model: "m1".into(), home: home.clone(), ..Default::default() };
            let mut h = H::new();
            h.run(vec![], |ui| new_chat_body(ui, &mut d, &servers, &conn, lang, crate::app::sysprompts_ui::NO_ENV));
            for want in [lang.t("Modell", "Model"), lang.t("Titel", "Title"), lang.t("Home-Ordner", "Home folder"), lang.t("automatisch", "automatic")] {
                assert!(h.has(want), "{want}: {:?}", h.texts);
            }
            assert_eq!(d.home, home, "Feld lässt den Wert");
            // Fehlender Ordner: Hinweis, Anlegen bleibt möglich (Datei-Werkzeuge gehen erst, wenn es ihn gibt).
            d.home = std::env::temp_dir().join(format!("pd-507-missing-{}", std::process::id())).to_string_lossy().to_string();
            h.run(vec![], |ui| new_chat_body(ui, &mut d, &servers, &conn, lang, crate::app::sysprompts_ui::NO_ENV));
            h.run(vec![], |ui| new_chat_body(ui, &mut d, &servers, &conn, lang, crate::app::sysprompts_ui::NO_ENV));
            assert!(h.has(lang.t("Ordner nicht gefunden", "Folder not found")), "{:?}", h.texts);
            let o = h.click(lang.t("Chat beginnen", "Start chat"), |ui| new_chat_body(ui, &mut d, &servers, &conn, lang, crate::app::sysprompts_ui::NO_ENV), merge_dlg);
            assert!(o.create);
        }
    }

    /// #508: Zeile „Weitere Ordner“ im Dialog; Laufwerks-Stammordner, Netz/WSL, relative und fehlende Ordner haben einen
    /// Hinweis, ein vorhandener Ordner nicht; der Dialog legt den Chat trotzdem an (fehlende fallen bei den Werkzeugen weg).
    #[test]
    fn dialog_ui_has_extra_folders_with_hints() {
        let drive = if cfg!(windows) { "C:\\" } else { "/" };
        assert!(extra_dir_issue(drive).is_some_and(|(_, en)| en.contains("drive root")));
        assert!(extra_dir_issue(r"\\server\share\x").is_some_and(|(_, en)| en.contains("Network and WSL")));
        assert!(extra_dir_issue("//wsl.localhost/Ubuntu/home").is_some_and(|(_, en)| en.contains("Network and WSL")));
        assert!(extra_dir_issue("rel/dir").is_some_and(|(_, en)| en.contains("full path")));
        assert!(extra_dir_issue("~/x").is_some_and(|(_, en)| en.contains("full path")));
        let missing = std::env::temp_dir().join(format!("pd-508-missing-{}", std::process::id())).to_string_lossy().to_string();
        assert!(extra_dir_issue(&missing).is_some_and(|(_, en)| en.contains("not found")));
        let secret = std::env::temp_dir().join(format!("pd-508-blocked-{}", std::process::id()));
        std::fs::create_dir_all(secret.join(".ssh")).unwrap();
        std::fs::create_dir_all(secret.join("r/.git")).unwrap();
        for p in [secret.join(".ssh"), secret.join("r/.git")] {
            assert!(extra_dir_issue(&p.to_string_lossy()).is_some_and(|(_, en)| en.contains("Off-limits")), "{p:?}");
        }
        assert_eq!(extra_dir_issue(&secret.join("r").to_string_lossy()), None);
        let _ = std::fs::remove_dir_all(&secret);
        assert_eq!(extra_dir_issue(&std::env::temp_dir().to_string_lossy()), None);
        assert_eq!(extra_dir_issue("  "), None);
        for lang in [Lang::En, Lang::De] {
            let conn = Connector::with_transport(Arc::new(Fake::default()));
            let servers = vec![LlmServer { id: "a".into(), name: "Box".into(), last_models: vec![info("m1", None)], ..Default::default() }];
            let home = std::env::temp_dir().to_string_lossy().to_string();
            let mut d = NewChatDlg { server: "a".into(), model: "m1".into(), home, extra_dirs: vec![missing.clone()], ..Default::default() };
            let mut h = H::new();
            h.run(vec![], |ui| new_chat_body(ui, &mut d, &servers, &conn, lang, crate::app::sysprompts_ui::NO_ENV));
            h.run(vec![], |ui| new_chat_body(ui, &mut d, &servers, &conn, lang, crate::app::sysprompts_ui::NO_ENV));
            assert!(h.has(lang.t("Weitere Ordner", "Extra folders")), "{:?}", h.texts);
            assert!(h.has(lang.t("Ordner nicht gefunden – die Werkzeuge", "Folder not found – the tools")), "{:?}", h.texts);
            let o = h.click(lang.t("Chat beginnen", "Start chat"), |ui| new_chat_body(ui, &mut d, &servers, &conn, lang, crate::app::sysprompts_ui::NO_ENV), merge_dlg);
            assert!(o.create);
            assert_eq!(d.extra_dirs, [missing.clone()], "Liste bleibt");
        }
    }

    #[test]
    fn dialog_ui_without_server_offers_settings() {
        for lang in [Lang::En, Lang::De] {
            let conn = Connector::with_transport(Arc::new(Fake::default()));
            let mut d = NewChatDlg::default();
            let mut h = H::new();
            h.run(vec![], |ui| new_chat_body(ui, &mut d, &[], &conn, lang, crate::app::sysprompts_ui::NO_ENV));
            assert!(h.has(lang.t("Einstellungen → Modelle → Server & Modelle", "Settings → Models → Servers & models")), "{:?}", h.texts);
            let o = h.click(lang.t("Einstellungen öffnen", "Open settings"), |ui| new_chat_body(ui, &mut d, &[], &conn, lang, crate::app::sysprompts_ui::NO_ENV), merge_dlg);
            assert!(o.open_settings && !o.create);
        }
    }

    fn key_ev(k: Key) -> Event {
        Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
    }

    /// Ein Bild mit Modal und einer Text-Eingabe dahinter (wie die Chat-Eingabe); liefert Dialog-Ergebnis und ob die
    /// Eingabe Enter gesehen hat.
    fn modal_frame(ctx: &egui::Context, t: f64, events: Vec<Event>, d: &mut NewChatDlg, servers: &[LlmServer], conn: &Connector, text: &mut String, focus_behind: bool) -> (DlgOut, bool) {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))), time: Some(t), events, ..Default::default() };
        let mut out = DlgOut::default();
        let mut behind_enter = false;
        let _ = ctx.run(input, |ctx| {
            release_focus(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = ui.add(egui::TextEdit::multiline(text).id(egui::Id::new("behind")));
                if focus_behind {
                    r.request_focus();
                }
                behind_enter = r.has_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            });
            out = new_chat_modal(ctx, d, servers, conn, Lang::En, crate::app::sysprompts_ui::NO_ENV);
        });
        (out, behind_enter)
    }

    #[test]
    fn dialog_keys_do_not_leak_and_esc_closes_popups_first() {
        let conn = Connector::with_transport(Arc::new(Fake::default()));
        let servers = vec![LlmServer { id: "a".into(), name: "Box".into(), last_models: vec![info("m1", None), info("m2", None)], ..Default::default() }];
        let mut d = NewChatDlg { server: "a".into(), model: "m1".into(), ..Default::default() };
        let ctx = egui::Context::default();
        let mut text = String::new();
        // Die Eingabe dahinter hatte den Fokus: der Dialog nimmt ihn weg, Enter legt den Chat an und erreicht sie nicht.
        modal_frame(&ctx, 0.0, vec![], &mut d, &servers, &conn, &mut text, true);
        let (o, behind) = modal_frame(&ctx, 0.1, vec![key_ev(Key::Enter)], &mut d, &servers, &conn, &mut text, false);
        assert!(o.create && !behind && text.is_empty(), "{o:?} {behind} {text:?}");
        // Offenes Aufklappmenü: Esc schließt nur das Menü, Enter legt nichts an.
        egui::Popup::open_id(&ctx, egui::Id::new("some_popup"));
        let mut frames = Vec::new();
        for (i, ev) in [vec![], vec![key_ev(Key::Enter)]].into_iter().enumerate() {
            frames.push(modal_frame(&ctx, 0.2 + i as f64 * 0.1, ev, &mut d, &servers, &conn, &mut text, false).0);
        }
        let popup_was_open = egui::Popup::is_any_open(&ctx);
        if popup_was_open {
            assert!(!frames[1].create, "Enter bei offenem Menü");
            let (o, _) = modal_frame(&ctx, 0.5, vec![key_ev(Key::Escape)], &mut d, &servers, &conn, &mut text, false);
            assert!(!o.cancel, "Esc schließt zuerst das Menü");
        }
        egui::Popup::close_all(&ctx);
        let (o, _) = modal_frame(&ctx, 0.6, vec![], &mut d, &servers, &conn, &mut text, false);
        assert!(!o.cancel);
        let (o, _) = modal_frame(&ctx, 0.7, vec![key_ev(Key::Escape)], &mut d, &servers, &conn, &mut text, false);
        assert!(o.cancel, "Esc ohne Menü bricht ab");
    }

    #[test]
    fn dialog_ui_connect_enter_and_start() {
        for lang in [Lang::En, Lang::De] {
            let conn = Connector::with_transport(Arc::new(Fake::default()));
            let empty = vec![LlmServer { id: "a".into(), name: "Box".into(), ..Default::default() }];
            let mut d = NewChatDlg { server: "a".into(), ..Default::default() };
            let mut h = H::new();
            h.run(vec![], |ui| new_chat_body(ui, &mut d, &empty, &conn, lang, crate::app::sysprompts_ui::NO_ENV));
            assert!(h.has(lang.t("Noch keine Modelle bekannt", "No models known yet")));
            let enter = || key_ev(Key::Enter);
            assert!(!h.run(vec![enter()], |ui| new_chat_body(ui, &mut d, &empty, &conn, lang, crate::app::sysprompts_ui::NO_ENV)).create, "ohne Modell legt Enter nichts an");
            let o = h.click(lang.t("Verbinden", "Connect"), |ui| new_chat_body(ui, &mut d, &empty, &conn, lang, crate::app::sysprompts_ui::NO_ENV), merge_dlg);
            assert_eq!(o.connect.as_deref(), Some("a"));
            // Nach dem Verbinden: Modell vorausgewählt, Enter legt an
            let full = vec![LlmServer { last_models: vec![info("llama3", Some(false))], ..empty[0].clone() }];
            h.run(vec![], |ui| new_chat_body(ui, &mut d, &full, &conn, lang, crate::app::sysprompts_ui::NO_ENV));
            assert_eq!(d.model, "llama3");
            assert!(h.has(lang.t("keine Werkzeuge", "no tools")), "{:?}", h.texts);
            assert!(h.run(vec![enter()], |ui| new_chat_body(ui, &mut d, &full, &conn, lang, crate::app::sysprompts_ui::NO_ENV)).create);
            let o = h.click(lang.t("Chat beginnen", "Start chat"), |ui| new_chat_body(ui, &mut d, &full, &conn, lang, crate::app::sysprompts_ui::NO_ENV), merge_dlg);
            assert!(o.create);
        }
    }

    /// Einstellungen der Befehle (#355): Standard und Höchstwert des Zeitlimits, Befehle im Hintergrund je Chat.
    #[test]
    fn agent_tools_section_has_timeout_maximum_and_background_limit() {
        use crate::chat::agent::AgentToolSettings;
        for lang in [Lang::En, Lang::De] {
            let mut s = AgentToolSettings::default();
            let mut st = ModelsUi::default();
            let mut h = H::new();
            assert!(!h.run(vec![], |ui| agent_tools_section(ui, lang, &mut s, &mut st)), "nichts geändert");
            for want in [lang.t("Zeitlimit für Befehle", "Command timeout"), lang.t("höchstens", "at most"), lang.t("Befehle im Hintergrund", "Background commands"), lang.t("gleichzeitig je Chat", "at the same time per chat")] {
                assert!(h.has(want), "{want}: {:?}", h.texts);
            }
            assert!(h.has("1800 s") && h.has("120 s"), "{:?}", h.texts);
            assert!(!h.texts.iter().any(|t| t == lang.t("Standard", "Default")), "Standardwerte: kein Knopf");
            // Grenze geändert → „Standard“ setzt sie zurück
            s.background_limit = 7;
            h.run(vec![], |ui| agent_tools_section(ui, lang, &mut s, &mut st));
            assert!(h.texts.iter().any(|t| t == "7"), "{:?}", h.texts);
            let changed = h.click(lang.t("Standard", "Default"), |ui| agent_tools_section(ui, lang, &mut s, &mut st), |a, b| *a |= b);
            assert!(changed);
            assert_eq!(s.background_limit, 3);
            // Standard über dem Höchstwert wird angepasst; „Standard“ stellt beide zurück
            s.command_timeout_max_secs = 60;
            s.command_timeout_secs = 120;
            assert!(h.run(vec![], |ui| agent_tools_section(ui, lang, &mut s, &mut st)));
            assert_eq!(s.command_timeout_secs, 60);
            h.click(lang.t("Standard", "Default"), |ui| agent_tools_section(ui, lang, &mut s, &mut st), |a, b| *a |= b);
            assert_eq!((s.command_timeout_secs, s.command_timeout_max_secs), (120, 1800));
        }
    }
}
