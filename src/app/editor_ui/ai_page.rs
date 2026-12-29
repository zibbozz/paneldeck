//! *Einstellungen → Editor → KI-Vervollständigung* (#397, 3.5.0): ein globaler Server samt Modell (aus der Liste der
//! LLM-Server, *Einstellungen → Modelle → Server & Modelle*), FIM-fähige Modelle markiert, *Testen* prüft FIM, Grenzen,
//! ausgeschlossene Dateien und die bestätigten Server. Abrufe laufen im Hintergrund. Auch llama.cpp-Server, die
//! Paneldeck selbst startet (#404): dieselbe Auswahl wie im Chat, FIM-Angabe aus dem GGUF-Kopf, *Testen* startet den
//! Server bei Bedarf.

use super::super::settings_items::{RowCx, block, link, note, srow, srow_hint};
use super::super::settings_nav::Page;
use crate::editor_svc::ai::{self, ApiChoice};
use crate::llm::fim::{self, FimApi, FimMark, FimModel, FimReply};
use crate::llm::{LlmError, ServerKind};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, RichText, Ui};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};

/// Hintergrund-Abrufe der Seite.
#[derive(Default)]
pub(crate) struct PageState {
    /// *Testen*: (Schlüssel Server/Modell/Endpunkt, Antwort bzw. Fehlertext, Abbruch).
    test: Option<(String, Receiver<Result<FimReply, String>>, Arc<AtomicBool>)>,
    /// Ergebnis des letzten Tests: (Schlüssel, Ok = Text des Vorschlags, Err = Fehlertext).
    pub test_result: Option<(String, Result<String, String>)>,
    /// Modellliste mit FIM-Angabe: (Server, Antwort, Abbruch).
    models: Option<(String, Receiver<Result<Vec<FimModel>, LlmError>>, Arc<AtomicBool>)>,
    /// FIM-Angaben je Server (nur zur Laufzeit).
    pub fim: HashMap<String, Vec<FimModel>>,
    pub models_error: Option<(String, String)>,
    /// Zwischenstand des Textfelds der Ausschlüsse.
    exclude_buf: Option<String>,
    /// Ungespeicherte Änderung (gespeichert, sobald keine Maustaste mehr gedrückt ist).
    dirty: bool,
}

impl PageState {
    /// Fertige Abrufe übernehmen (jedes Bild aus `ai_tick`).
    pub fn poll(&mut self, lang: Lang) {
        if let Some((key, rx, _)) = &self.test {
            match rx.try_recv() {
                Ok(r) => {
                    let key = key.clone();
                    self.test_result = Some((key, r.map(|x| x.text)));
                    self.test = None;
                }
                Err(TryRecvError::Disconnected) => self.test = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some((id, rx, _)) = &self.models {
            match rx.try_recv() {
                Ok(Ok(list)) => {
                    let id = id.clone();
                    self.fim.insert(id, list);
                    self.models = None;
                }
                Ok(Err(e)) => {
                    self.models_error = Some((id.clone(), e.text(lang)));
                    self.models = None;
                }
                Err(TryRecvError::Disconnected) => self.models = None,
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    fn busy(&self) -> bool {
        self.test.is_some() || self.models.is_some()
    }

    /// Text der Ausschlüsse wieder aus den Einstellungen nehmen (nach dem Zurücksetzen).
    pub fn reset_buffers(&mut self) {
        self.exclude_buf = None;
    }
}

impl Drop for PageState {
    fn drop(&mut self) {
        for c in [self.test.as_ref().map(|t| &t.2), self.models.as_ref().map(|m| &m.2)].into_iter().flatten() {
            c.store(true, Ordering::Relaxed);
        }
    }
}

/// Kurzzeichen der FIM-Angabe im Modellmenü.
fn mark_text(m: FimMark, lang: Lang) -> &'static str {
    match m {
        FimMark::Yes => "FIM ✓",
        FimMark::Likely => lang.t("FIM (am Namen erkannt)", "FIM (by name)"),
        FimMark::No => lang.t("kein FIM", "no FIM"),
        FimMark::Unknown => "",
    }
}

impl super::super::App {
    /// Seite *Editor → KI-Vervollständigung*. Änderungen werden gleich gespeichert (die Seite steuert, was das Netz
    /// sieht) – beim Ziehen eines Zahlenfelds erst beim Loslassen.
    pub(in crate::app) fn editor_ai_page(&mut self, ui: &mut Ui, cx: &RowCx) {
        let lang = cx.lang;
        let before = self.settings.editor.ai.clone();
        let shortcut = self.binding_text("ed_ai_complete");
        note(ui, cx, &crate::keys::shown(lang.t(
            "Standardmäßig aus. Schlägt nach einer Tipp-Pause Code hinter dem Cursor vor (grauer Text): Tab übernimmt alles, Strg+→ Wort für Wort, Esc verwirft. Gesendet wird nur ein Ausschnitt der aktuellen Datei, nur an den hier gewählten Server.",
            "Off by default. After a typing pause suggests code after the cursor (grey text): Tab accepts everything, Ctrl+→ word by word, Esc discards. Only an excerpt of the current file is sent, only to the server chosen here.",
        )));
        // Alle Server wie im Chat – auch llama.cpp, das Paneldeck selbst startet (#404; Adresse erst, wenn er bereit ist).
        let servers: Vec<_> = self.settings.llm_servers.list.clone();
        let llama_kind = lang.t("llama.cpp (von Paneldeck gestartet)", "llama.cpp (started by Paneldeck)");
        let mgr = self.ed.ai.mgr();
        let st = &mut self.ed.ai.page;
        let a = &mut self.settings.editor.ai;
        srow(ui, cx, "ai_enabled", |ui| {
            style::toggle(ui, &mut a.enabled);
        });
        // Server
        srow(ui, cx, "ai_server", |ui| {
            if servers.is_empty() {
                ui.label(RichText::new(lang.t("Noch kein Server eingetragen.", "No server yet.")).small().color(style::dim(ui)));
                return;
            }
            let cur = servers.iter().find(|s| s.id == a.server).map(|s| s.label().to_string()).unwrap_or_else(|| lang.t("– wählen –", "– choose –").to_string());
            egui::ComboBox::from_id_salt("ai_server").selected_text(cur).width(260.0).show_ui(ui, |ui| {
                for s in &servers {
                    let addr = if s.kind == ServerKind::LlamaCpp { llama_kind } else { s.url.as_str() };
                    if ui.selectable_label(a.server == s.id, format!("{} · {addr}", s.label())).clicked() && a.server != s.id {
                        a.server = s.id.clone();
                        a.model.clear();
                    }
                }
            });
        });
        let server = servers.iter().find(|s| s.id == a.server).cloned();
        link(ui, cx, lang.t("Server eintragen:", "Add servers:"), Page::ModelsServers);
        // Modell mit FIM-Markierung
        let fim_list = server.as_ref().and_then(|s| st.fim.get(&s.id)).cloned().unwrap_or_default();
        let llama = server.as_ref().filter(|s| s.kind == ServerKind::LlamaCpp);
        let mark_of = |name: &str| match llama {
            Some(s) => fim::llama_mark(s, name),
            None => fim_list.iter().find(|m| m.name == name).map(FimModel::mark).unwrap_or_else(|| fim::mark(None, name)),
        };
        let model_mark = (!a.model.is_empty()).then(|| mark_of(&a.model));
        let warn = model_mark.filter(|m| !m.capable()).map(|_| {
            lang.t(
                "Dieses Modell ist nicht als FIM-fähig bekannt – die Vorschläge können schlecht sein oder der Server lehnt ab. „Testen“ prüft es.",
                "This model is not known to support FIM – suggestions may be poor or the server may refuse. “Test” checks it.",
            )
        });
        srow_hint(ui, cx, "ai_model", warn, |ui| {
            let Some(s) = &server else {
                ui.label(RichText::new(lang.t("Erst einen Server wählen.", "Choose a server first.")).small().color(style::dim(ui)));
                return;
            };
            let mut names = s.model_names();
            for m in &fim_list {
                if !names.contains(&m.name) {
                    names.push(m.name.clone());
                }
            }
            let cur = if a.model.is_empty() { lang.t("– wählen –", "– choose –").to_string() } else { a.model.clone() };
            egui::ComboBox::from_id_salt("ai_model").selected_text(cur).width(260.0).show_ui(ui, |ui| {
                // FIM-fähige zuerst.
                let mut sorted: Vec<(String, FimMark)> = names.iter().map(|n| (n.clone(), mark_of(n))).collect();
                sorted.sort_by_key(|(_, m)| !m.capable());
                for (n, m) in sorted {
                    let t = mark_text(m, lang);
                    let label = if t.is_empty() { n.clone() } else { format!("{n}   {t}") };
                    if ui.selectable_label(a.model == n, label).clicked() {
                        a.model = n;
                    }
                }
            });
            let mut manual = a.model.clone();
            if ui.add(egui::TextEdit::singleline(&mut manual).desired_width(140.0).hint_text(lang.t("oder Name", "or name"))).changed() {
                a.model = manual.trim().to_string();
            }
            // llama.cpp (#404): die FIM-Angabe kommt aus der GGUF-Datei, ohne Abruf.
            let loading = st.models.is_some();
            if s.kind != ServerKind::LlamaCpp && ui.add_enabled(!loading, egui::Button::new(if loading { lang.t("lädt …", "loading …") } else { lang.t("FIM prüfen", "Check FIM") }))
                .on_hover_text(lang.t("Modelle des Servers abrufen und FIM-fähige markieren (Ollama: Fähigkeit „insert“)", "Fetch the server's models and mark FIM-capable ones (Ollama: capability “insert”)"))
                .clicked()
            {
                match s.endpoint(lang) {
                    Ok(ep) => {
                        let (tx, rx) = std::sync::mpsc::channel();
                        let cancel = Arc::new(AtomicBool::new(false));
                        let c = cancel.clone();
                        let ctx = ui.ctx().clone();
                        std::thread::spawn(move || {
                            let t = crate::llm::system_transport();
                            let _ = tx.send(fim::models(t.as_ref(), &ep, &c));
                            ctx.request_repaint();
                        });
                        st.models_error = None;
                        st.models = Some((s.id.clone(), rx, cancel));
                    }
                    Err(e) => st.models_error = Some((s.id.clone(), e)),
                }
            }
        });
        if let Some((id, e)) = &st.models_error
            && server.as_ref().is_some_and(|s| &s.id == id)
        {
            note(ui, cx, e);
        }
        if llama.is_some() {
            note(ui, cx, lang.t(
                "Paneldeck startet diesen llama.cpp-Server beim ersten Vorschlag bei Bedarf (bis er bereit ist, gibt es keine Vorschläge) und beendet ihn nach dem Leerlauf. Nutzt ein Chat dasselbe Modell, ist es derselbe Prozess; ein anderes Modell desselben Servers entlädt das des Chats, wenn nur eines gleichzeitig geladen sein darf.",
                "Paneldeck starts this llama.cpp server on demand with the first suggestion (no suggestions until it is ready) and ends it after the idle time. A chat with the same model shares the same process; another model of the same server unloads the chat's model if only one may be loaded at a time.",
            ));
        }
        // Endpunkt
        srow(ui, cx, "ai_api", |ui| {
            let auto = match &server {
                Some(s) => format!("{} – {}", lang.t("Automatisch", "Automatic"), FimApi::for_kind(s.kind).label()),
                None => lang.t("Automatisch", "Automatic").to_string(),
            };
            let label = |c: ApiChoice| match c {
                ApiChoice::Auto => auto.clone(),
                ApiChoice::Fixed(x) => x.label().to_string(),
            };
            egui::ComboBox::from_id_salt("ai_api").selected_text(label(a.api)).width(260.0).show_ui(ui, |ui| {
                for c in [ApiChoice::Auto, ApiChoice::Fixed(FimApi::Ollama), ApiChoice::Fixed(FimApi::OpenAi), ApiChoice::Fixed(FimApi::Infill)] {
                    if ui.selectable_label(a.api == c, label(c)).clicked() {
                        a.api = c;
                    }
                }
            });
        });
        // Testen
        let key = format!("{}|{}|{}", a.server, a.model, a.api.id());
        srow(ui, cx, "ai_test", |ui| {
            let running = st.test.is_some();
            let can = server.is_some() && !a.model.is_empty() && !running;
            if ui.add_enabled(can, egui::Button::new(if running { lang.t("prüft …", "testing …") } else { lang.t("Testen", "Test") })).clicked()
                && let Some(s) = &server
            {
                let (api, model) = (a.api.resolve(s.kind), a.model.clone());
                // llama.cpp (#404): Startangaben (entschlüsselt den Schlüssel); der Faden startet den Server bei Bedarf.
                let how = if s.kind == ServerKind::LlamaCpp { crate::llm::llamacpp::spec_for(s, &model, lang).map(Err) } else { s.endpoint(lang).map(Ok) };
                match how {
                    Ok(how) => {
                        let (tx, rx) = std::sync::mpsc::channel();
                        let cancel = Arc::new(AtomicBool::new(false));
                        let c = cancel.clone();
                        let ctx = ui.ctx().clone();
                        std::thread::spawn(move || {
                            let t = crate::llm::system_transport();
                            let r = match how {
                                Ok(ep) => fim::test(t.as_ref(), &ep, api, &model, &c).map_err(|e| fim::error_text(&e, &model, lang)),
                                Err(spec) => fim::test_managed(t.as_ref(), mgr, spec, api, &c, lang),
                            };
                            let _ = tx.send(r);
                            ctx.request_repaint();
                        });
                        st.test_result = None;
                        st.test = Some((key.clone(), rx, cancel));
                    }
                    Err(e) => st.test_result = Some((key.clone(), Err(e))),
                }
            }
            match &st.test_result {
                Some((k, Ok(text))) if *k == key => {
                    let shown: String = text.replace('\n', "⏎").chars().take(60).collect();
                    ui.label(RichText::new(format!("{} „{shown}“", lang.t("FIM geht:", "FIM works:"))).small().color(style::ui().success));
                }
                Some((k, Err(e))) if *k == key => {
                    ui.add(egui::Label::new(RichText::new(format!("{} {e}", lang.t("FIM geht nicht:", "FIM failed:"))).small().color(style::ui().error)).wrap());
                }
                _ => {}
            }
        });
        if let Some(s) = &server
            && s.kind != ServerKind::LlamaCpp
            && !fim::is_local(&s.url)
        {
            let host = fim::host_display(&s.url);
            let t = match lang {
                Lang::De => format!("Dateiinhalt geht an {host} – dieser Server läuft nicht auf diesem Rechner. Im Editor fragt einmal eine Leiste, bevor das erste Mal etwas gesendet wird."),
                Lang::En => format!("File content goes to {host} – this server does not run on this computer. In the editor a bar asks once before anything is sent for the first time."),
            };
            note(ui, cx, &t);
        }
        // Zeit und Größen
        let num = |ui: &mut Ui, v: &mut u32, (lo, hi): (u32, u32), suffix: &str| {
            ui.add(egui::DragValue::new(v).range(lo..=hi).suffix(suffix.to_string()));
        };
        srow(ui, cx, "ai_delay", |ui| num(ui, &mut a.delay_ms, ai::DELAY_RANGE, " ms"));
        // llama.cpp: der Kontext, mit dem Paneldeck den Server startet (je Platz).
        let ctx_len = server.as_ref().map(|s| if s.kind == ServerKind::LlamaCpp { s.request_context(&a.model, None) } else { s.context_length(&a.model) });
        let ctx_hint = ctx_len.map(|c| {
            let (b, f, m) = ai::budgets(a.before_tokens, a.after_tokens, a.max_tokens, c);
            match lang {
                Lang::De => format!("Kontext des Modells: {c} Tokens → gesendet höchstens {b} davor, {f} danach, Antwort {m}"),
                Lang::En => format!("Model context: {c} tokens → at most {b} before, {f} after, answer {m} are used"),
            }
        });
        srow_hint(ui, cx, "ai_context", ctx_hint.as_deref(), |ui| {
            ui.label(lang.t("davor", "before"));
            num(ui, &mut a.before_tokens, ai::BEFORE_RANGE, "");
            ui.label(lang.t("danach", "after"));
            num(ui, &mut a.after_tokens, ai::AFTER_RANGE, "");
        });
        srow(ui, cx, "ai_limits", |ui| {
            num(ui, &mut a.max_lines, ai::LINES_RANGE, lang.t(" Zeilen", " lines"));
            num(ui, &mut a.max_tokens, ai::TOKENS_RANGE, " Tokens");
            ui.checkbox(&mut a.stop_at_empty_line, lang.t("endet an einer Leerzeile", "ends at an empty line"));
        });
        srow(ui, cx, "ai_shortcut", |ui| {
            let t = if shortcut.is_empty() { lang.t("keins", "none").to_string() } else { shortcut.clone() };
            ui.label(RichText::new(t).monospace());
        });
        link(ui, cx, lang.t("Kürzel belegen:", "Assign the shortcut:"), Page::Shortcuts);
        // Ausschlüsse
        block(ui, cx, "ai_exclude", true, |ui| {
            ui.label(
                RichText::new(lang.t(
                    "Eines je Zeile, Syntax wie .gitignore. Aus ausgeschlossenen Dateien wird nie etwas gesendet, aus dem Datenordner von Paneldeck ebenfalls nie. Unbenannte Reiter (noch ohne Datei) haben keinen Pfad – für sie gilt kein Muster, ihr Text wird gesendet.",
                    "One per line, syntax as in .gitignore. Nothing is ever sent from excluded files, and never from Paneldeck's data folder. Untitled tabs (not yet saved to a file) have no path – no pattern applies to them, their text is sent.",
                ))
                .small()
                .color(style::dim(ui)),
            );
            let buf = st.exclude_buf.get_or_insert_with(|| a.exclude_text());
            let r = ui.add(egui::TextEdit::multiline(buf).desired_rows(5).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace).hint_text(".env\n*.pem"));
            if r.changed() {
                a.set_exclude_from_text(buf);
            }
            if r.lost_focus() {
                st.exclude_buf = Some(a.exclude_text());
            }
            ui.checkbox(&mut a.exclude_gitignored, lang.t("Dateien, die .gitignore ausschließt, ebenfalls", "Also files excluded by .gitignore"));
        });
        // Bestätigte Server
        block(ui, cx, "ai_hint_hosts", true, |ui| {
            if a.hint_hosts.is_empty() {
                ui.label(RichText::new(lang.t("Noch keiner.", "None yet.")).small().color(style::dim(ui)));
            }
            let mut remove = None;
            for (i, h) in a.hint_hosts.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(h).monospace());
                    if ui.small_button(lang.t("Vergessen", "Forget")).clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                a.hint_hosts.remove(i);
            }
        });
        if st.busy() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        }
        if self.settings.editor.ai != before {
            self.ed.ai.page.dirty = true;
        }
        if self.ed.ai.page.dirty && !ui.ctx().input(|i| i.pointer.any_down()) {
            self.ed.ai.page.dirty = false;
            crate::state::save_json(&self.dir.join("settings.json"), &self.settings);
        }
    }
}
