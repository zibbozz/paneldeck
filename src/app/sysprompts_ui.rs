//! Systemprompts der Chats (#479): Einstellungen → Modelle → Systemprompts (Bibliothek mit Suchen, Anlegen, Bearbeiten,
//! Duplizieren, Löschen, Import und Export), die Auswahl im Dialog „Neuer Chat“ und der Standard je Modell.
//!
//! Freie Funktionen über den Daten (headless testbar); `App` verbindet sie mit `system-prompts.json` und dem Speichern.
//! Die Datei- und Rechenlogik steht in [`crate::user_prompts`].

use crate::llm::config::LlmServers;
use crate::state::Lang;
use crate::style::{self, S1, S2};
use crate::user_prompts::{self as up, Choice, Clash, Entry};
use eframe::egui::{self, Color32, RichText, Ui};
use std::collections::HashSet;

/// Was die Auswahl-Oberflächen von der Bibliothek brauchen.
#[derive(Clone, Copy)]
pub(super) struct Env<'a> {
    pub lib: &'a [Entry],
    /// Name für `{{user}}` (`Settings::chat_user_name`).
    pub user: &'a str,
}

/// Ohne Bibliothek (Tests).
#[cfg(test)]
pub(super) const NO_ENV: Env<'static> = Env { lib: &[], user: "" };

/// Was sich beim Zeichnen geändert hat.
#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Changed {
    pub lib: bool,
    pub settings: bool,
}

#[derive(Default)]
pub(super) struct State {
    query: String,
    checked: HashSet<String>,
    edit: Option<Edit>,
    confirm_delete: Option<String>,
    pending: Option<Pending>,
    /// Meldung (Text, Fehler?).
    notice: Option<(String, bool)>,
    /// Modell für Kontextanteil und Vorschau (Server, Modell); `None` = das erste bekannte.
    model: Option<(String, String)>,
    /// Local AI (#482): diesen Prompt zeigen (`Some(None)` = neuer), z. B. vom Chip im Kopf eines Chats.
    want: Option<Option<String>>,
    /// Local AI: Wechsel zu diesem Prompt wartet auf „Speichern / Verwerfen“ (ungespeicherte Änderungen).
    confirm_switch: Option<Option<String>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Edit {
    /// `None` = neuer Eintrag.
    id: Option<String>,
    name: String,
    description: String,
    tags: String,
    text: String,
}

impl Edit {
    fn new() -> Edit {
        Edit { id: None, name: String::new(), description: String::new(), tags: String::new(), text: String::new() }
    }

    fn of(e: &Entry) -> Edit {
        Edit { id: Some(e.id.clone()), name: e.name.clone(), description: e.description.clone(), tags: e.tags.join(", "), text: e.text.clone() }
    }

    fn tag_list(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.tags.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty() && seen.insert(t.to_lowercase())).collect()
    }
}

/// Importierte Einträge, die noch auf die Entscheidung bei gleichen Namen warten.
struct Pending {
    entries: Vec<Entry>,
    skipped: usize,
    clashes: usize,
}

fn warn_col() -> Color32 {
    style::ui().warning
}

fn err_col() -> Color32 {
    style::ui().error
}

/// Kontextlänge und Name des gewählten Modells (Standard: das erste bekannte).
fn model_ctx(servers: &LlmServers, pick: &Option<(String, String)>) -> (String, u32) {
    let chosen = pick.as_ref().and_then(|(s, m)| servers.iter().find(|x| &x.id == s).map(|x| (x, m.clone())));
    let first = || servers.iter().find_map(|s| s.model_names().into_iter().next().map(|m| (s, m)));
    match chosen.or_else(first) {
        Some((s, m)) => {
            let c = s.request_context(&m, None);
            (m, c)
        }
        None => (String::new(), crate::llm::config::DEFAULT_CONTEXT),
    }
}

fn kb(bytes: usize) -> String {
    format!("{:.1}", bytes as f64 / 1024.0)
}

/// Zähler unter dem Textfeld: Größe, geschätzte Tokens, Anteil am Kontext des Modells (Warnung ab 25 %).
fn counter_line(ui: &mut Ui, lang: Lang, text: &str, model: &str, ctx_len: u32) {
    let tokens = up::tokens(text);
    let share = up::context_share(tokens, ctx_len);
    let warn = share >= up::WARN_SHARE;
    let at_limit = text.len() >= up::MAX_BYTES;
    let model = if model.is_empty() { lang.t("Standardkontext", "default context").to_string() } else { model.to_string() };
    let s = match lang {
        Lang::De => format!("{} / {} KB · ~{tokens} Tokens · {:.0} % des Kontexts von {model} ({ctx_len})", kb(text.len()), up::MAX_BYTES / 1024, share * 100.0),
        Lang::En => format!("{} / {} KB · ~{tokens} tokens · {:.0}% of the context of {model} ({ctx_len})", kb(text.len()), up::MAX_BYTES / 1024, share * 100.0),
    };
    ui.label(RichText::new(s).small().color(if at_limit { err_col() } else if warn { warn_col() } else { style::dim(ui) }));
    if warn {
        ui.label(RichText::new(format!("⚠ {}", lang.t("Der Prompt belegt einen großen Teil des Kontexts; für das Gespräch bleibt weniger Platz.", "The prompt takes a large part of the context; less room is left for the conversation."))).small().color(warn_col()));
    }
}

/// Vorschau: der Text mit ersetzten Platzhaltern (unbekannte bleiben stehen).
fn preview(ui: &mut Ui, lang: Lang, salt: &str, text: &str, name: &str, model: &str, user: &str) {
    egui::CollapsingHeader::new(RichText::new(lang.t("Vorschau (Platzhalter ersetzt)", "Preview (placeholders replaced)")).small()).id_salt(("sp_preview", salt)).show(ui, |ui| {
        let v = up::Vars::now(model, lang.t("Beispielprojekt", "Example project"), user, name);
        egui::ScrollArea::vertical().max_height(200.0).id_salt(("sp_preview_scroll", salt)).show(ui, |ui| {
            ui.label(RichText::new(up::replace_placeholders(text, &v)).small().monospace());
        });
    });
}

fn placeholder_help(lang: Lang) -> String {
    let list = up::PLACEHOLDERS.iter().map(|p| format!("{{{{{p}}}}}")).collect::<Vec<_>>().join("  ");
    match lang {
        Lang::De => format!("Platzhalter (beim Senden ersetzt, unbekannte bleiben stehen): {list}"),
        Lang::En => format!("Placeholders (replaced when sending, unknown ones stay as they are): {list}"),
    }
}

/// Einstellungen → Modelle → Systemprompts.
pub(super) fn page(ui: &mut Ui, lang: Lang, lib: &mut Vec<Entry>, user: &mut String, servers: &LlmServers, st: &mut State) -> Changed {
    let mut ch = Changed::default();
    ui.label(RichText::new(lang.t(
        "Eigene Systemprompts für lokale Chats. Der gewählte Prompt steht vor den Anweisungen von Paneldeck (die Teile dort schaltest du unter „Server & Modelle“); die Sicherheitsregeln im Code bleiben davon unberührt. Einen Standard legst du je Modell fest, im Dialog „Neuer Chat“ kannst du ihn für einen Chat ändern. Externe Agenten können keinen Prompt setzen.",
        "Your own system prompts for local chats. The chosen prompt is placed in front of Paneldeck's instructions (you switch their parts under “Servers & models”); the safety rules in the code are not affected. You set a default per model; in the “New chat” dialog you can change it for one chat. External agents cannot set a prompt.",
    )).small().color(style::dim(ui)));
    ui.add_space(S1);
    ui.horizontal(|ui| {
        ui.label(lang.t("Dein Name für {{user}}", "Your name for {{user}}"));
        let before = user.clone();
        ui.add(egui::TextEdit::singleline(user).desired_width(180.0).hint_text(lang.t("leer = „user“", "empty = “user”")));
        if *user != before {
            ch.settings = true;
        }
    });
    ui.label(RichText::new(placeholder_help(lang)).small().color(style::dim(ui)));
    ui.add_space(S2);

    // Werkzeugleiste
    ui.horizontal_wrapped(|ui| {
        if ui.button(lang.t("Neu", "New")).clicked() {
            st.edit = Some(Edit::new());
        }
        if ui.button(lang.t("Importieren …", "Import …")).on_hover_text(lang.t("JSON-Export von Paneldeck oder Textdateien (.txt, .md; eine Datei = ein Prompt)", "Paneldeck JSON export or text files (.txt, .md; one file = one prompt)")).clicked() {
            import_files(lang, lib, st, &mut ch);
        }
        let n = st.checked.iter().filter(|id| lib.iter().any(|e| &e.id == *id)).count();
        if ui.add_enabled(n > 0, egui::Button::new(format!("{} ({n})", lang.t("Auswahl exportieren …", "Export selection …")))).clicked() {
            let sel: Vec<Entry> = lib.iter().filter(|e| st.checked.contains(&e.id)).cloned().collect();
            export_entries(lang, &sel, "system-prompts-selection.json", st);
        }
        if ui.add_enabled(!lib.is_empty(), egui::Button::new(lang.t("Alle exportieren …", "Export all …"))).clicked() {
            export_entries(lang, lib, "system-prompts.json", st);
        }
    });
    if let Some((msg, err)) = st.notice.clone() {
        ui.horizontal(|ui| {
            ui.label(RichText::new(msg).small().color(if err { err_col() } else { style::dim(ui) }));
            if ui.small_button("✕").clicked() {
                st.notice = None;
            }
        });
    }
    pending_ui(ui, lang, lib, st, &mut ch);

    ui.add_space(S1);
    ui.add(egui::TextEdit::singleline(&mut st.query).hint_text(lang.t("Suchen (Name, Beschreibung, Tags, Text)", "Search (name, description, tags, text)")).desired_width(f32::INFINITY));
    ui.add_space(S1);

    if lib.is_empty() {
        ui.label(RichText::new(lang.t("Noch keine Prompts. „Neu“ legt einen an, „Importieren“ liest Dateien.", "No prompts yet. “New” creates one, “Import” reads files.")).color(style::dim(ui)));
    }
    let mut dup = None;
    let mut del = None;
    let mut open = None;
    let mut exp = None;
    let query = st.query.clone();
    for (i, e) in lib.iter().enumerate().filter(|(_, e)| up::matches(e, &query)) {
        ui.horizontal(|ui| {
            let mut c = st.checked.contains(&e.id);
            if ui.checkbox(&mut c, "").on_hover_text(lang.t("Für „Auswahl exportieren“ markieren", "Mark for “Export selection”")).changed() {
                if c {
                    st.checked.insert(e.id.clone());
                } else {
                    st.checked.remove(&e.id);
                }
            }
            if ui.link(RichText::new(&e.name).strong()).on_hover_text(lang.t("Bearbeiten", "Edit")).clicked() {
                open = Some(i);
            }
            let tags = if e.tags.is_empty() { String::new() } else { format!(" · {}", e.tags.join(", ")) };
            ui.label(RichText::new(format!("~{} {}{tags}", up::tokens(&e.text), lang.t("Tokens", "tokens"))).small().color(style::dim(ui)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if st.confirm_delete.as_deref() == Some(e.id.as_str()) {
                    if ui.small_button(lang.t("Abbrechen", "Cancel")).clicked() {
                        st.confirm_delete = None;
                    }
                    if ui.small_button(RichText::new(lang.t("Wirklich löschen", "Really delete")).color(err_col())).clicked() {
                        del = Some(i);
                    }
                } else {
                    if ui.small_button(lang.t("Löschen", "Delete")).clicked() {
                        st.confirm_delete = Some(e.id.clone());
                    }
                    if ui.small_button(lang.t("Exportieren …", "Export …")).clicked() {
                        exp = Some(i);
                    }
                    if ui.small_button(lang.t("Duplizieren", "Duplicate")).clicked() {
                        dup = Some(i);
                    }
                    if ui.small_button(lang.t("Bearbeiten", "Edit")).clicked() {
                        open = Some(i);
                    }
                }
            });
        });
        if !e.description.trim().is_empty() {
            ui.label(RichText::new(&e.description).small().color(style::dim(ui)));
        }
    }
    if let Some(i) = open {
        st.edit = Some(Edit::of(&lib[i]));
    }
    if let Some(i) = exp {
        let name = format!("{}.json", file_safe(&lib[i].name));
        export_entries(lang, &lib[i..=i], &name, st);
    }
    if let Some(i) = dup {
        if let Some(j) = up::duplicate(lib, i, lang) {
            st.edit = Some(Edit::of(&lib[j]));
            ch.lib = true;
        }
    }
    if let Some(i) = del {
        let id = lib.remove(i).id;
        st.checked.remove(&id);
        st.confirm_delete = None;
        if st.edit.as_ref().and_then(|e| e.id.as_ref()) == Some(&id) {
            st.edit = None;
        }
        ch.lib = true;
    }
    edit_ui(ui, lang, lib, user, servers, st, &mut ch);
    ch
}

fn file_safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' }).collect();
    let s = s.trim().to_string();
    if s.is_empty() { "prompt".into() } else { s }
}

/// Der Editor für einen Eintrag.
fn edit_ui(ui: &mut Ui, lang: Lang, lib: &mut Vec<Entry>, user: &str, servers: &LlmServers, st: &mut State, ch: &mut Changed) {
    if st.edit.is_none() {
        return;
    }
    ui.add_space(S2);
    ui.separator();
    let (model, ctx_len) = model_ctx(servers, &st.model);
    let mut save = false;
    let mut cancel = false;
    let mut pick_model = None;
    let Some(e) = st.edit.as_mut() else { return };
    ui.label(RichText::new(if e.id.is_some() { lang.t("Prompt bearbeiten", "Edit prompt") } else { lang.t("Neuer Prompt", "New prompt") }).strong());
    egui::Grid::new("sp_edit_grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
        ui.label(lang.t("Name", "Name"));
        ui.add(egui::TextEdit::singleline(&mut e.name).desired_width(320.0));
        ui.end_row();
        ui.label(lang.t("Beschreibung", "Description"));
        ui.add(egui::TextEdit::singleline(&mut e.description).desired_width(320.0));
        ui.end_row();
        ui.label(lang.t("Tags", "Tags"));
        ui.add(egui::TextEdit::singleline(&mut e.tags).desired_width(320.0).hint_text(lang.t("durch Komma getrennt", "comma separated")));
        ui.end_row();
    });
    ui.add(egui::TextEdit::multiline(&mut e.text).desired_rows(10).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace).hint_text(lang.t("Systemprompt …", "System prompt …")));
    if e.text.len() > up::MAX_BYTES {
        e.text = up::clamp_text(&e.text);
    }
    counter_line(ui, lang, &e.text, &model, ctx_len);
    // Modell für die Rechnung
    let names: Vec<(String, String)> = servers.iter().flat_map(|s| s.model_names().into_iter().map(move |m| (s.id.clone(), m))).collect();
    if !names.is_empty() {
        ui.horizontal(|ui| {
            ui.label(RichText::new(lang.t("Kontext von", "Context of")).small());
            egui::ComboBox::from_id_salt("sp_model").selected_text(if model.is_empty() { "-".to_string() } else { model.clone() }).show_ui(ui, |ui| {
                for (s, m) in &names {
                    if ui.selectable_label(*m == model, m.as_str()).clicked() {
                        pick_model = Some((s.clone(), m.clone()));
                    }
                }
            });
        });
    }
    ui.label(RichText::new(placeholder_help(lang)).small().color(style::dim(ui)));
    preview(ui, lang, "edit", &e.text, &e.name, &model, user);
    let ok = !e.name.trim().is_empty() && !e.text.trim().is_empty();
    ui.horizontal(|ui| {
        if ui.add_enabled(ok, egui::Button::new(RichText::new(lang.t("Speichern", "Save")).strong())).clicked() {
            save = true;
        }
        if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
            cancel = true;
        }
        if !ok {
            ui.label(RichText::new(lang.t("Name und Text dürfen nicht leer sein.", "Name and text must not be empty.")).small().color(style::dim(ui)));
        }
    });
    if pick_model.is_some() {
        st.model = pick_model;
    }
    if cancel {
        st.edit = None;
    }
    if save {
        let Some(e) = st.edit.take() else { return };
        let now = up::now_secs();
        let tags = e.tag_list();
        match e.id.as_ref().and_then(|id| lib.iter().position(|x| &x.id == id)) {
            Some(i) => {
                lib[i].name = e.name.trim().to_string();
                lib[i].description = e.description.trim().to_string();
                lib[i].tags = tags;
                lib[i].text = e.text.clone();
                lib[i].updated = now;
            }
            None => {
                let id = up::new_id(lib);
                lib.push(Entry { id, name: e.name.trim().to_string(), description: e.description.trim().to_string(), tags, text: e.text.clone(), created: now, updated: now });
            }
        }
        ch.lib = true;
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Local AI → Prompts (#482 Entscheidungen 13, 14)

/// Was die Bibliothek in Local AI verlangt (außer gespeicherten Änderungen).
#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct LibraryOut {
    pub changed: Changed,
    /// Chip „Standard für …“ geklickt: dieses Modell (Server, Name) in „Modelle“ zeigen.
    pub goto_model: Option<(String, String)>,
    /// Umschalter „Bildstile“ geklickt (#483).
    pub to_styles: bool,
}

impl State {
    /// Diesen Prompt gleich zeigen (Chip im Kopf eines Chats).
    pub(super) fn want(&mut self, id: &str) {
        self.want = Some(Some(id.to_string()));
    }
}

/// Ungespeicherte Änderungen im Editor?
fn dirty(st: &State, lib: &[Entry]) -> bool {
    match st.edit.as_ref() {
        None => false,
        Some(e) => match e.id.as_ref().and_then(|id| lib.iter().find(|x| &x.id == id)) {
            Some(x) => *e != Edit::of(x),
            None => !(e.name.trim().is_empty() && e.text.trim().is_empty() && e.description.trim().is_empty() && e.tags.trim().is_empty()),
        },
    }
}

/// Modelle, die diesen Prompt als Standard haben (Server, Name).
fn used_by(servers: &LlmServers, id: &str) -> Vec<(String, String)> {
    servers.iter().flat_map(|s| s.models.iter().filter(|m| m.system_prompt.as_deref() == Some(id)).map(move |m| (s.id.clone(), m.name.clone()))).collect()
}

/// Wechsel zu `target` (`None` = neuer Prompt): mit ungespeicherten Änderungen erst fragen (Entscheidung 14).
fn switch_to(st: &mut State, lib: &[Entry], target: Option<String>) {
    if dirty(st, lib) && st.edit.as_ref().and_then(|e| e.id.clone()) != target {
        st.confirm_switch = Some(target);
        return;
    }
    open(st, lib, target);
}

fn open(st: &mut State, lib: &[Entry], target: Option<String>) {
    st.confirm_delete = None;
    st.edit = match target {
        Some(id) => lib.iter().find(|x| x.id == id).map(Edit::of),
        None => Some(Edit::new()),
    };
}

/// Speichert den Editor in die Bibliothek; `false` = Name oder Text fehlt.
fn save_edit(lib: &mut Vec<Entry>, st: &mut State) -> bool {
    let Some(e) = st.edit.as_mut() else { return false };
    if e.name.trim().is_empty() || e.text.trim().is_empty() {
        return false;
    }
    let now = up::now_secs();
    let tags = e.tag_list();
    match e.id.as_ref().and_then(|id| lib.iter().position(|x| &x.id == id)) {
        Some(i) => {
            lib[i].name = e.name.trim().to_string();
            lib[i].description = e.description.trim().to_string();
            lib[i].tags = tags;
            lib[i].text = e.text.clone();
            lib[i].updated = now;
            *e = Edit::of(&lib[i]);
        }
        None => {
            let id = up::new_id(lib);
            lib.push(Entry { id: id.clone(), name: e.name.trim().to_string(), description: e.description.trim().to_string(), tags, text: e.text.clone(), created: now, updated: now });
            *e = Edit::of(&lib[lib.len() - 1]);
        }
    }
    true
}

/// Local AI → Prompts: oben Werkzeugleiste mit Umschalter „Systemprompts | Bildstile“ (Bildstile ab 3.10.0), links die
/// Liste (380 pt), rechts der Editor mit ausdrücklichem Speichern (Marke „ungespeicherte Änderungen“, Strg+S, Verwerfen).
/// `narrow`: eine Spalte; `detail` = Editor statt Liste.
#[allow(clippy::too_many_arguments)]
pub(super) fn library_view(ui: &mut Ui, lang: Lang, lib: &mut Vec<Entry>, user: &str, servers: &LlmServers, st: &mut State, narrow: bool, detail: &mut bool) -> LibraryOut {
    let mut out = LibraryOut::default();
    if let Some(w) = st.want.take() {
        switch_to(st, lib, w);
        *detail = true;
    }
    // Werkzeugleiste
    let bar = egui::TopBottomPanel::top(crate::style::salted(egui::Id::new("sp_lib_bar"))).frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 8))).show_inside(ui, |ui| {
        ui.horizontal(|ui| {
            if super::local_ai::primary_button(ui, lang.t("＋ Neuer Prompt", "＋ New prompt"), true).clicked() {
                switch_to(st, lib, None);
                *detail = true;
            }
            if ui.button(lang.t("Importieren …", "Import …")).on_hover_text(lang.t("JSON-Export von Paneldeck oder Textdateien (.txt, .md; eine Datei = ein Prompt)", "Paneldeck JSON export or text files (.txt, .md; one file = one prompt)")).clicked() {
                import_files(lang, lib, st, &mut out.changed);
            }
            if ui.add_enabled(!lib.is_empty(), egui::Button::new(lang.t("Alle exportieren …", "Export all …"))).clicked() {
                export_entries(lang, lib, "system-prompts.json", st);
            }
            ui.add_space(S2);
            // Umschalter (Entscheidung 13); Bildstile seit 3.10.0 (#483).
            style::tab(ui, lang.t("Systemprompts", "System prompts"), true);
            let r = style::tab(ui, lang.t("Bildstile", "Image styles"), false).on_hover_text(lang.t("Stile für die Bilderzeugung: ergänzen Prompt und Negativ-Prompt", "Styles for image generation: they add to the prompt and negative prompt"));
            super::tutorial::spot_rect(ui, super::tutorial::Spot::LocalAiImageStyles, r.rect);
            if r.clicked() {
                out.to_styles = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(egui::TextEdit::singleline(&mut st.query).hint_text(lang.t("Suchen", "Search")).desired_width(200.0));
            });
        });
        if let Some((msg, err)) = st.notice.clone() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(msg).small().color(if err { err_col() } else { style::dim(ui) }));
                if ui.small_button("✕").clicked() {
                    st.notice = None;
                }
            });
        }
        pending_ui(ui, lang, lib, st, &mut out.changed);
    });
    super::tutorial::spot_rect(ui, super::tutorial::Spot::LocalAiPrompts, bar.response.rect);
    // Rückfrage beim Wechsel mit ungespeicherten Änderungen.
    if let Some(target) = st.confirm_switch.clone() {
        egui::TopBottomPanel::top(crate::style::salted(egui::Id::new("sp_lib_confirm"))).frame(egui::Frame::new().fill(warn_col().gamma_multiply(0.15)).inner_margin(egui::Margin::symmetric(14, 6))).show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(lang.t("Der Prompt hat ungespeicherte Änderungen.", "The prompt has unsaved changes.")).color(warn_col()));
                if ui.button(lang.t("Speichern", "Save")).clicked() {
                    if save_edit(lib, st) {
                        out.changed.lib = true;
                        open(st, lib, target.clone());
                    }
                    st.confirm_switch = None;
                }
                if ui.button(lang.t("Verwerfen", "Discard")).clicked() {
                    open(st, lib, target.clone());
                    st.confirm_switch = None;
                }
                if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                    st.confirm_switch = None;
                }
            });
        });
    }
    if lib.is_empty() && st.edit.is_none() {
        egui::CentralPanel::default().frame(egui::Frame::NONE).show_inside(ui, |ui| {
            super::local_ai::empty_state_with(ui, "scroll-text", lang.t("Noch keine Systemprompts", "No system prompts yet"), lang.t(
                "Ein Systemprompt steht vor den Anweisungen von Paneldeck – etwa „Antworte knapp, auf Deutsch“. Einen Standard legst du je Modell fest.",
                "A system prompt is placed in front of Paneldeck's instructions – for example “Answer briefly”. You set a default per model.",
            ), |ui| {
                if super::local_ai::primary_button(ui, lang.t("Neuer Prompt", "New prompt"), true).clicked() {
                    open(st, lib, None);
                    *detail = true;
                }
                if ui.button(lang.t("Importieren …", "Import …")).clicked() {
                    import_files(lang, lib, st, &mut out.changed);
                }
            });
        });
        return out;
    }
    let show_list = !narrow || !*detail;
    let show_edit = !narrow || *detail;
    if show_list {
        let mut list = |ui: &mut Ui| {
            let query = st.query.clone();
            let mut pick = None;
            egui::ScrollArea::vertical().id_salt("sp_lib_rows").auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for e in lib.iter().filter(|e| up::matches(e, &query)) {
                    let n = used_by(servers, &e.id).len();
                    let mut meta = match (lang, n) {
                        (_, 0) => String::new(),
                        (Lang::De, 1) => "Standard für 1 Modell".into(),
                        (Lang::De, n) => format!("Standard für {n} Modelle"),
                        (Lang::En, 1) => "default for 1 model".into(),
                        (Lang::En, n) => format!("default for {n} models"),
                    };
                    let extra = if e.description.trim().is_empty() { e.tags.join(", ") } else { e.description.clone() };
                    if !extra.is_empty() {
                        meta = if meta.is_empty() { extra } else { format!("{meta} · {extra}") };
                    }
                    let sel = st.edit.as_ref().and_then(|x| x.id.as_deref()) == Some(e.id.as_str());
                    if super::local_ai::list_row(ui, ("sp_row", e.id.as_str()), sel, "scroll-text", &e.name, &meta, None, false).clicked() {
                        pick = Some(e.id.clone());
                    }
                }
            });
            if let Some(id) = pick {
                switch_to(st, lib, Some(id));
                *detail = true;
            }
        };
        if narrow {
            egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 10))).show_inside(ui, |ui| list(ui));
            return out;
        }
        let fill = super::local_ai::list_fill(ui);
        egui::SidePanel::left(crate::style::salted(egui::Id::new("sp_lib_list")))
            .resizable(true)
            .default_width(380.0)
            .width_range(280.0..=520.0)
            .frame(egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(10, 10)))
            .show_inside(ui, |ui| super::panels::fixed_body(ui, |ui| list(ui)));
    }
    if show_edit {
        egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(16, 10))).show_inside(ui, |ui| {
            if narrow && super::local_ai::back_button(ui, lang) {
                *detail = false;
            }
            egui::ScrollArea::vertical().id_salt("sp_lib_edit").auto_shrink([false, false]).show(ui, |ui| library_editor(ui, lang, lib, user, servers, st, &mut out));
        });
    }
    out
}

/// Editor der Bibliothek (rechte Spalte).
fn library_editor(ui: &mut Ui, lang: Lang, lib: &mut Vec<Entry>, user: &str, servers: &LlmServers, st: &mut State, out: &mut LibraryOut) {
    let is_dirty = dirty(st, lib);
    let (model, ctx_len) = model_ctx(servers, &st.model);
    let Some(e) = st.edit.as_mut() else {
        ui.add_space(24.0);
        ui.label(RichText::new(lang.t("Links einen Prompt wählen oder „Neuer Prompt“.", "Choose a prompt on the left or “New prompt”.")).color(super::local_ai::meta_col(ui)));
        return;
    };
    let id = e.id.clone();
    ui.horizontal(|ui| {
        ui.label(RichText::new(if id.is_some() { e.name.clone() } else { lang.t("Neuer Prompt", "New prompt").to_string() }).size(17.0).strong());
        if is_dirty {
            let w = warn_col();
            ui.label(RichText::new(lang.t("ungespeicherte Änderungen", "unsaved changes")).small().color(w).background_color(w.gamma_multiply(0.15)));
        }
    });
    ui.add_space(S1);
    egui::Grid::new("sp_lib_grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
        ui.label(lang.t("Name", "Name"));
        ui.add(egui::TextEdit::singleline(&mut e.name).desired_width(360.0));
        ui.end_row();
        ui.label(lang.t("Beschreibung", "Description"));
        ui.add(egui::TextEdit::singleline(&mut e.description).desired_width(360.0));
        ui.end_row();
        ui.label(lang.t("Tags", "Tags"));
        ui.add(egui::TextEdit::singleline(&mut e.tags).desired_width(360.0).hint_text(lang.t("durch Komma getrennt", "comma separated")));
        ui.end_row();
    });
    ui.add(egui::TextEdit::multiline(&mut e.text).desired_rows(14).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace).hint_text(lang.t("Systemprompt …", "System prompt …")));
    if e.text.len() > up::MAX_BYTES {
        e.text = up::clamp_text(&e.text);
    }
    counter_line(ui, lang, &e.text, &model, ctx_len);
    ui.label(RichText::new(placeholder_help(lang)).small().color(style::dim(ui)));
    let ok = !e.name.trim().is_empty() && !e.text.trim().is_empty();
    let (text, name) = (e.text.clone(), e.name.clone());
    let key_save = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
    let mut save = false;
    let mut discard = false;
    let mut dup = false;
    let mut exp = false;
    let mut del = false;
    ui.add_space(S1);
    ui.horizontal(|ui| {
        let tip = if cfg!(target_os = "macos") { "Cmd+S" } else { "Ctrl+S" };
        if super::local_ai::primary_button(ui, lang.t("Speichern", "Save"), ok && is_dirty).on_hover_text(tip).clicked() {
            save = true;
        }
        if ui.add_enabled(is_dirty, egui::Button::new(lang.t("Änderungen verwerfen", "Discard changes"))).clicked() {
            discard = true;
        }
        if !ok {
            ui.label(RichText::new(lang.t("Name und Text dürfen nicht leer sein.", "Name and text must not be empty.")).small().color(style::dim(ui)));
        }
        if id.is_some() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if st.confirm_delete.as_deref() == id.as_deref() {
                    if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                        st.confirm_delete = None;
                    }
                    if ui.button(RichText::new(lang.t("Wirklich löschen", "Really delete")).color(err_col())).clicked() {
                        del = true;
                    }
                } else {
                    if ui.button(lang.t("Löschen …", "Delete …")).clicked() {
                        st.confirm_delete = id.clone();
                    }
                    exp = ui.button(lang.t("Exportieren …", "Export …")).clicked();
                    dup = ui.button(lang.t("Duplizieren", "Duplicate")).clicked();
                }
            });
        }
    });
    if (save || (key_save && ok)) && save_edit(lib, st) {
        out.changed.lib = true;
    }
    if discard {
        open(st, lib, id.clone());
    }
    if let Some(i) = id.as_ref().and_then(|id| lib.iter().position(|x| &x.id == id)) {
        if exp {
            let name = format!("{}.json", file_safe(&lib[i].name));
            export_entries(lang, &lib[i..=i], &name, st);
        }
        if dup {
            if let Some(j) = up::duplicate(lib, i, lang) {
                st.edit = Some(Edit::of(&lib[j]));
                out.changed.lib = true;
            }
        }
        if del {
            let gone = lib.remove(i).id;
            st.checked.remove(&gone);
            st.confirm_delete = None;
            st.edit = None;
            out.changed.lib = true;
            return;
        }
    }
    // Wer den Prompt als Standard nutzt (Chips → Modelle).
    if let Some(id) = &id {
        let users = used_by(servers, id);
        ui.add_space(S2);
        ui.label(RichText::new(lang.t("Standard für", "Used as default by")).small().strong());
        if users.is_empty() {
            ui.label(RichText::new(lang.t("Kein Modell. Den Standard legst du in „Modelle“ fest.", "No model. You set the default in “Models”.")).small().color(super::local_ai::meta_col(ui)));
        }
        ui.horizontal_wrapped(|ui| {
            for (s, m) in users {
                if ui.add(egui::Button::new(RichText::new(format!("▣ {m}")).small()).corner_radius(11.0)).on_hover_text(lang.t("In „Modelle“ zeigen", "Show in “Models”")).clicked() {
                    out.goto_model = Some((s, m));
                }
            }
        });
    }
    ui.add_space(S2);
    preview(ui, lang, "lib", &text, &name, &model, user);
}

// ---------------------------------------------------------------------------------------------------------------
// Import und Export

fn import_files(lang: Lang, lib: &mut Vec<Entry>, st: &mut State, ch: &mut Changed) {
    let files = crate::platform::notify::pick_prompt_files();
    if files.is_empty() {
        return;
    }
    import_paths(lang, lib, st, ch, &files);
}

/// Dateien einlesen: Gleiche Namen fragen nach (`Pending`), sonst gleich aufnehmen.
fn import_paths(lang: Lang, lib: &mut Vec<Entry>, st: &mut State, ch: &mut Changed, files: &[std::path::PathBuf]) {
    let mut entries = Vec::new();
    let mut skipped = 0;
    let mut errors = Vec::new();
    for f in files {
        let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        let text = match std::fs::read(f).map(String::from_utf8) {
            Ok(Ok(t)) => t,
            _ => {
                errors.push(format!("{name}: {}", lang.t("nicht lesbar (kein UTF-8)", "not readable (not UTF-8)")));
                continue;
            }
        };
        match up::parse_import(&text, &name) {
            Ok(p) => {
                skipped += p.skipped;
                entries.extend(p.entries);
            }
            Err(e) => errors.push(format!("{name}: {}", e.text(lang))),
        }
    }
    if entries.is_empty() {
        st.notice = Some((errors.join(" · "), true));
        return;
    }
    let clashes = up::count_clashes(lib, &entries) + entries.iter().enumerate().filter(|(i, n)| entries[..*i].iter().any(|o| o.name.trim().eq_ignore_ascii_case(n.name.trim()))).count();
    if clashes > 0 {
        st.pending = Some(Pending { entries, skipped, clashes });
        if !errors.is_empty() {
            st.notice = Some((errors.join(" · "), true));
        }
        return;
    }
    finish_import(lang, lib, st, ch, entries, skipped, Clash::Rename, errors);
}

#[allow(clippy::too_many_arguments)]
fn finish_import(lang: Lang, lib: &mut Vec<Entry>, st: &mut State, ch: &mut Changed, entries: Vec<Entry>, skipped: usize, clash: Clash, errors: Vec<String>) {
    let r = up::merge(lib, entries, clash);
    ch.lib |= r.added + r.replaced > 0;
    let mut msg = match lang {
        Lang::De => format!("Importiert: {} neu, {} ersetzt, {} übersprungen, {} umbenannt.", r.added - r.renamed, r.replaced, r.skipped + skipped, r.renamed),
        Lang::En => format!("Imported: {} new, {} replaced, {} skipped, {} renamed.", r.added - r.renamed, r.replaced, r.skipped + skipped, r.renamed),
    };
    if !errors.is_empty() {
        msg = format!("{msg} {}", errors.join(" · "));
    }
    st.notice = Some((msg, !errors.is_empty()));
}

/// Frage bei gleichen Namen: umbenennen, überspringen, ersetzen oder abbrechen.
fn pending_ui(ui: &mut Ui, lang: Lang, lib: &mut Vec<Entry>, st: &mut State, ch: &mut Changed) {
    let Some(p) = &st.pending else { return };
    let msg = match lang {
        Lang::De => format!("{} von {} Prompts haben einen Namen, den es schon gibt. Was soll passieren?", p.clashes, p.entries.len()),
        Lang::En => format!("{} of {} prompts have a name that already exists. What should happen?", p.clashes, p.entries.len()),
    };
    let mut choice = None;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(msg);
        ui.horizontal(|ui| {
            if ui.button(lang.t("Umbenennen (Name (2))", "Rename (Name (2))")).clicked() {
                choice = Some(Some(Clash::Rename));
            }
            if ui.button(lang.t("Überspringen", "Skip")).clicked() {
                choice = Some(Some(Clash::Skip));
            }
            if ui.button(lang.t("Ersetzen", "Replace")).clicked() {
                choice = Some(Some(Clash::Replace));
            }
            if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                choice = Some(None);
            }
        });
    });
    if let Some(c) = choice {
        if let Some(p) = st.pending.take() {
            if let Some(clash) = c {
                finish_import(lang, lib, st, ch, p.entries, p.skipped, clash, Vec::new());
            }
        }
    }
}

fn export_entries(lang: Lang, entries: &[Entry], default_name: &str, st: &mut State) {
    let Some(path) = crate::platform::notify::save_json(default_name) else { return };
    let text = up::export_json(entries);
    st.notice = Some(match std::fs::write(&path, text) {
        Ok(()) => (
            match lang {
                Lang::De => format!("{} Prompt(s) exportiert nach {}", entries.len(), path.display()),
                Lang::En => format!("{} prompt(s) exported to {}", entries.len(), path.display()),
            },
            false,
        ),
        Err(e) => (format!("{}: {e}", lang.t("Export fehlgeschlagen", "Export failed")), true),
    });
}

// ---------------------------------------------------------------------------------------------------------------
// Auswahl in Dialog und Modelleinstellungen

/// Auswahl des Prompts für einen neuen Chat (Dialog „Neuer Chat“) samt Vorschau.
pub(super) fn chat_choice(ui: &mut Ui, lang: Lang, env: Env, cfg: &crate::llm::config::LlmModel, model: &str, ctx_len: u32, choice: &mut Choice) {
    let default_name = up::model_default(env.lib, cfg).map(|p| p.name);
    let label_of = |c: &Choice| match c {
        Choice::Default => match &default_name {
            Some(n) => format!("{}: {n}", lang.t("Standard des Modells", "Model default")),
            None => lang.t("Standard des Modells (keiner)", "Model default (none)").to_string(),
        },
        Choice::None => lang.t("Kein eigener Prompt", "No own prompt").to_string(),
        Choice::Entry(id) => env.lib.iter().find(|e| &e.id == id).map_or_else(|| lang.t("(gelöscht)", "(deleted)").to_string(), |e| e.name.clone()),
    };
    ui.horizontal(|ui| {
        ui.label(lang.t("Systemprompt", "System prompt"));
        egui::ComboBox::from_id_salt("newchat_sysprompt").selected_text(label_of(choice)).width(260.0).show_ui(ui, |ui| {
            for c in [Choice::Default, Choice::None] {
                let l = label_of(&c);
                if ui.selectable_label(*choice == c, l).clicked() {
                    *choice = c;
                }
            }
            for e in env.lib {
                let c = Choice::Entry(e.id.clone());
                if ui.selectable_label(*choice == c, &e.name).clicked() {
                    *choice = c;
                }
            }
        });
    });
    if let Some(p) = up::resolve(choice, env.lib, cfg) {
        counter_line(ui, lang, &p.text, model, ctx_len);
        preview(ui, lang, "newchat", &p.text, &p.name, model, env.user);
    }
}

/// Standard-Prompt eines Modells in dessen Einstellungen: `None` = keiner, sonst die Kennung. `true` = geändert.
pub(super) fn model_default_row(ui: &mut Ui, lang: Lang, salt: &str, lib: &[(String, String)], current: &mut Option<String>) -> bool {
    let before = current.clone();
    let shown = match current.as_deref() {
        None => lang.t("Keiner", "None").to_string(),
        Some(id) => lib.iter().find(|(i, _)| i == id).map_or_else(|| lang.t("(gelöscht)", "(deleted)").to_string(), |(_, n)| n.clone()),
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(lang.t("Systemprompt (Standard)", "System prompt (default)")).small()).on_hover_text(lang.t(
            "Neue Chats mit diesem Modell bekommen diesen Prompt; im Dialog „Neuer Chat“ lässt er sich ändern. Die Prompts verwaltest du unter Einstellungen → Modelle → Systemprompts.",
            "New chats with this model get this prompt; the “New chat” dialog can change it. You manage the prompts under Settings → Models → System prompts.",
        ));
        egui::ComboBox::from_id_salt(("sp_model_default", salt)).selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(current.is_none(), lang.t("Keiner", "None")).clicked() {
                *current = None;
            }
            for (id, name) in lib {
                if ui.selectable_label(current.as_deref() == Some(id.as_str()), name).clicked() {
                    *current = Some(id.clone());
                }
            }
        });
    });
    *current != before
}

impl super::App {
    /// Einstellungen → Modelle → Systemprompts.
    pub(super) fn models_prompts_page(&mut self, ui: &mut Ui, cx: &super::settings_items::RowCx) {
        let lang = cx.lang;
        super::settings_items::block(ui, cx, "system_prompts", false, |ui| {
            let ch = page(ui, lang, &mut self.sys_prompts, &mut self.settings.chat_user_name, &self.settings.llm_servers, &mut self.sysprompt_ui);
            if ch.lib {
                up::save(&self.dir, &self.sys_prompts);
            }
            if ch.settings {
                self.models_ui.dirty_since.get_or_insert_with(std::time::Instant::now);
            }
        });
        self.models_save_tick(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Pos2, RawInput, Rect, Vec2};

    fn run<R: Default>(ctx: &egui::Context, t: &mut f64, mut f: impl FnMut(&mut Ui) -> R) -> (R, Vec<String>) {
        *t += 0.05;
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 1400.0))), time: Some(*t), ..Default::default() };
        let mut res = R::default();
        let full = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                res = f(ui);
            });
        });
        let texts = full.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect();
        (res, texts)
    }

    fn entry(name: &str, text: &str) -> Entry {
        Entry { id: format!("id-{name}"), name: name.into(), text: text.into(), ..Entry::default() }
    }

    #[test]
    fn page_renders_in_both_languages_and_lists_entries() {
        for lang in [Lang::En, Lang::De] {
            let ctx = egui::Context::default();
            let mut t = 0.0;
            let mut lib = vec![entry("Coder", "Write {{date}} tests"), entry("Poet", "Rhyme")];
            let mut user = String::new();
            let servers = LlmServers::default();
            let mut st = State::default();
            let (ch, texts) = run(&ctx, &mut t, |ui| page(ui, lang, &mut lib, &mut user, &servers, &mut st));
            assert_eq!(ch, Changed::default());
            for want in ["Coder", "Poet", lang.t("Neu", "New"), lang.t("Importieren …", "Import …")] {
                assert!(texts.iter().any(|x| x.contains(want)), "{want}: {texts:?}");
            }
            assert!(texts.iter().any(|x| x.contains("{{date}}")), "Platzhalterliste");
        }
    }

    #[test]
    fn pending_import_choices_apply() {
        let lang = Lang::En;
        let mut lib = vec![entry("A", "old")];
        let mut st = State::default();
        let mut ch = Changed::default();
        let dir = std::env::temp_dir().join(format!("pd-spui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("A.md");
        std::fs::write(&f, "new text").unwrap();
        let g = dir.join("G.txt");
        std::fs::write(&g, "fresh").unwrap();
        let bad = dir.join("x.json");
        std::fs::write(&bad, "{nope").unwrap();
        import_paths(lang, &mut lib, &mut st, &mut ch, &[f.clone(), g.clone(), bad]);
        let p = st.pending.as_ref().expect("Namensgleichheit fragt nach");
        assert_eq!((p.entries.len(), p.clashes), (2, 1));
        assert_eq!(lib.len(), 1, "noch nichts aufgenommen");
        let (e, entries, skipped) = (Vec::new(), st.pending.take().unwrap().entries, 0);
        finish_import(lang, &mut lib, &mut st, &mut ch, entries, skipped, Clash::Replace, e);
        assert!(ch.lib);
        assert_eq!(lib.iter().map(|e| (e.name.as_str(), e.text.as_str())).collect::<Vec<_>>(), [("A", "new text"), ("G", "fresh")]);
        assert_eq!(lib[0].id, "id-A", "Ersetzen behält die Kennung");
        assert!(st.notice.as_ref().unwrap().0.contains("1 new, 1 replaced"), "{:?}", st.notice);
        // ohne Namensgleichheit gleich aufgenommen
        let mut lib2 = Vec::new();
        let mut st2 = State::default();
        import_paths(lang, &mut lib2, &mut st2, &mut Changed::default(), &[g]);
        assert!(st2.pending.is_none() && lib2.len() == 1);
        // nur Fehler: Meldung, nichts aufgenommen
        let mut st3 = State::default();
        import_paths(lang, &mut lib2, &mut st3, &mut Changed::default(), &[dir.join("missing.md")]);
        assert!(st3.notice.as_ref().unwrap().1 && lib2.len() == 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_default_row_changes_the_choice() {
        let lib = vec![("a".to_string(), "Coder".to_string())];
        let mut cur = Some("gone".to_string());
        let ctx = egui::Context::default();
        let mut t = 0.0;
        let (_, texts) = run(&ctx, &mut t, |ui| model_default_row(ui, Lang::En, "s/m", &lib, &mut cur));
        assert!(texts.iter().any(|x| x.contains("(deleted)")), "{texts:?}");
        assert_eq!(cur.as_deref(), Some("gone"));
    }

    #[test]
    fn editor_tags_are_deduplicated() {
        let mut e = Edit::new();
        e.tags = " a, B ,a, ,b ".into();
        assert_eq!(e.tag_list(), ["a", "B"]);
    }
}
