//! Local AI → Prompts → Bildstile (#483, Entscheidung 13): Bibliothek der Bildstile mit demselben Aufbau wie die
//! Systemprompts – links die Liste, rechts der Editor mit ausdrücklichem Speichern (Marke „ungespeicherte Änderungen“,
//! Strg+S, Verwerfen). Import: eigenes JSON oder A1111-`styles.csv`; Export als JSON. Gespeichert in `image-styles.json`.

use super::*;
use crate::imagegen::styles::{self, Library, Style};

/// Bearbeiteter Stil (`orig` = Name beim Öffnen; `None` = neu).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StyleEdit {
    pub(crate) orig: Option<String>,
    pub(crate) name: String,
    pub(crate) prompt: String,
    pub(crate) negative: String,
}

impl StyleEdit {
    fn of(s: &Style) -> StyleEdit {
        StyleEdit { orig: Some(s.name.clone()), name: s.name.clone(), prompt: s.prompt.clone(), negative: s.negative.clone() }
    }

    /// Weicht der Editor vom gespeicherten Stand ab?
    pub(crate) fn dirty(&self, lib: &Library) -> bool {
        match self.orig.as_deref().and_then(|n| lib.get(n)) {
            Some(s) => s.name != self.name.trim() || s.prompt != self.prompt.trim() || s.negative != self.negative.trim(),
            None => !(self.name.trim().is_empty() && self.prompt.trim().is_empty() && self.negative.trim().is_empty()),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct StylesState {
    pub(crate) edit: Option<StyleEdit>,
    query: String,
    notice: Option<(String, bool)>,
    /// Wechsel zu diesem Stil (`Some(None)` = neuer) wartet auf „Speichern/Verwerfen“.
    confirm_switch: Option<Option<String>>,
    confirm_delete: bool,
}

/// Editor speichern: prüft Name und Inhalt, benennt um (alter Name fällt weg). `Err` = Hinweis für den Nutzer.
pub(crate) fn save_edit(lib: &mut Library, e: &mut StyleEdit, lang: Lang) -> Result<(), String> {
    let name = e.name.trim().to_string();
    if name.is_empty() {
        return Err(lang.t("Der Stil braucht einen Namen.", "The style needs a name.").into());
    }
    if e.prompt.trim().is_empty() && e.negative.trim().is_empty() {
        return Err(lang.t("Prompt oder Negativ-Prompt ausfüllen.", "Fill in the prompt or the negative prompt.").into());
    }
    let renamed = e.orig.as_deref().is_some_and(|o| !o.eq_ignore_ascii_case(&name));
    if (e.orig.is_none() || renamed) && lib.get(&name).is_some() {
        return Err(lang.t("Ein Stil mit diesem Namen existiert schon.", "A style with this name already exists.").into());
    }
    let s = Style { name: name.clone(), prompt: e.prompt.trim().to_string(), negative: e.negative.trim().to_string() };
    let pos = e.orig.as_deref().and_then(|o| lib.styles.iter().position(|x| x.name.eq_ignore_ascii_case(o)));
    if let Some(o) = e.orig.clone().filter(|_| renamed) {
        lib.remove(&o);
    }
    if !lib.add(s) {
        return Err(match lang {
            Lang::De => format!("Nicht gespeichert (höchstens {} Stile).", styles::MAX_STYLES),
            Lang::En => format!("Not saved (at most {} styles).", styles::MAX_STYLES),
        });
    }
    // Umbenannt: an der alten Stelle bleiben.
    if let (true, Some(p)) = (renamed, pos) {
        if let Some(i) = lib.styles.iter().position(|x| x.name == name) {
            let s = lib.styles.remove(i);
            lib.styles.insert(p.min(lib.styles.len()), s);
        }
    }
    if let Some(s) = lib.get(&name) {
        *e = StyleEdit::of(s);
    }
    Ok(())
}

fn matches(s: &Style, q: &str) -> bool {
    let q = q.trim().to_lowercase();
    q.is_empty() || s.name.to_lowercase().contains(&q) || s.prompt.to_lowercase().contains(&q) || s.negative.to_lowercase().contains(&q)
}

impl App {
    fn styles_open(&mut self, target: Option<String>) {
        let e = match target.as_deref().and_then(|n| self.img.styles.get(n)) {
            Some(s) => StyleEdit::of(s),
            None => StyleEdit::default(),
        };
        self.img.st.edit = Some(e);
        self.img.st.confirm_delete = false;
    }

    /// Wechsel mit Rückfrage bei ungespeicherten Änderungen.
    fn styles_switch(&mut self, target: Option<String>) {
        if self.img.st.edit.as_ref().is_some_and(|e| e.dirty(&self.img.styles)) {
            self.img.st.confirm_switch = Some(target);
        } else {
            self.styles_open(target);
            self.local_ai.detail = true;
        }
    }

    fn styles_save(&mut self) -> bool {
        let lang = self.settings.language;
        let Some(mut e) = self.img.st.edit.clone() else { return false };
        match save_edit(&mut self.img.styles, &mut e, lang) {
            Ok(()) => {
                self.img.st.edit = Some(e);
                self.styles_persist();
                true
            }
            Err(m) => {
                self.img.st.notice = Some((m, true));
                false
            }
        }
    }

    fn styles_persist(&mut self) {
        let lang = self.settings.language;
        if let Err(e) = self.img.styles.save(&self.dir) {
            self.img.st.notice = Some((format!("{} {e}", lang.t("Nicht gespeichert:", "Not saved:")), true));
        }
    }

    fn styles_import(&mut self) {
        let lang = self.settings.language;
        let files = crate::platform::notify::pick_styles();
        if files.is_empty() {
            return;
        }
        let (mut added, mut skipped, mut failed) = (0, 0, Vec::new());
        for f in files {
            let r = std::fs::read(&f).map_err(|e| e.to_string()).and_then(|b| self.img.styles.import(&String::from_utf8_lossy(&b)));
            match r {
                Ok((a, s)) => {
                    added += a;
                    skipped += s;
                }
                Err(e) => failed.push(format!("{}: {e}", f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())),
            }
        }
        if added > 0 {
            self.styles_persist();
        }
        let mut msg = match lang {
            Lang::De => format!("{added} Stil(e) importiert, {skipped} gleiche übersprungen."),
            Lang::En => format!("Imported {added} style(s), skipped {skipped} identical."),
        };
        if !failed.is_empty() {
            msg.push_str(&format!(" {} {}", lang.t("Nicht lesbar:", "Not readable:"), failed.join("; ")));
        }
        self.img.st.notice = Some((msg, !failed.is_empty()));
    }

    fn styles_export(&mut self) {
        let lang = self.settings.language;
        let Some(p) = crate::platform::notify::save_json(styles::FILE) else { return };
        let msg = match crate::state::write_atomic(&p, self.img.styles.to_json().as_bytes()) {
            Ok(()) => (format!("{} {}", lang.t("Exportiert:", "Exported:"), p.display()), false),
            Err(e) => (format!("{} {e}", lang.t("Export fehlgeschlagen:", "Export failed:")), true),
        };
        self.img.st.notice = Some(msg);
    }

    /// Die Bibliothek der Bildstile (Umschalter oben wie bei den Systemprompts).
    pub(super) fn image_styles_view(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let ctx = ui.ctx().clone();
        self.img_poll(&ctx);
        let narrow = ctx.content_rect().width() < ONE_COLUMN;
        if ctx.input_mut(|i| consume_key_exact(i, Modifiers::COMMAND, Key::S, false)) && self.img.st.edit.is_some() {
            self.styles_save();
        }
        let bar = egui::TopBottomPanel::top(style::salted(Id::new("img_styles_bar"))).frame(egui::Frame::new().inner_margin(Margin::symmetric(14, 8))).show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                if primary_button(ui, lang.t("＋ Neuer Stil", "＋ New style"), true).clicked() {
                    self.styles_switch(None);
                }
                if ui.button(lang.t("Importieren …", "Import …")).on_hover_text(lang.t("JSON-Export von Paneldeck oder styles.csv aus A1111", "Paneldeck JSON export or styles.csv from A1111")).clicked() {
                    self.styles_import();
                }
                if ui.add_enabled(!self.img.styles.styles.is_empty(), egui::Button::new(lang.t("Alle exportieren …", "Export all …"))).clicked() {
                    self.styles_export();
                }
                ui.add_space(S2);
                if style::tab(ui, lang.t("Systemprompts", "System prompts"), false).clicked() {
                    self.local_ai.styles = false;
                    self.local_ai.detail = false;
                }
                style::tab(ui, lang.t("Bildstile", "Image styles"), true);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.img.st.query).hint_text(lang.t("Suchen", "Search")).desired_width(200.0));
                });
            });
            if let Some((msg, err)) = self.img.st.notice.clone() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(msg).small().color(if err { style::ui().error } else { meta_col(ui) }));
                    if ui.small_button("✕").clicked() {
                        self.img.st.notice = None;
                    }
                });
            }
            if let Some(target) = self.img.st.confirm_switch.clone() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(lang.t("Der Stil hat ungespeicherte Änderungen.", "The style has unsaved changes.")).color(style::ui().warning));
                    if ui.button(lang.t("Speichern", "Save")).clicked() {
                        if self.styles_save() {
                            self.styles_open(target.clone());
                        }
                        self.img.st.confirm_switch = None;
                    }
                    if ui.button(lang.t("Verwerfen", "Discard")).clicked() {
                        self.styles_open(target.clone());
                        self.img.st.confirm_switch = None;
                    }
                    if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                        self.img.st.confirm_switch = None;
                    }
                });
            }
        });
        tutorial::spot_rect(ui, Spot::LocalAiImageStyles, bar.response.rect);
        if self.img.styles.styles.is_empty() && self.img.st.edit.is_none() {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show_inside(ui, |ui| {
                empty_state_with(ui, "palette", lang.t("Noch keine Bildstile", "No image styles yet"), lang.t(
                    "Ein Bildstil ergänzt Prompt und Negativ-Prompt – etwa „Ölgemälde, warme Farben“. {prompt} im Stil markiert, wo dein Prompt eingesetzt wird.",
                    "An image style adds to the prompt and negative prompt – for example “oil painting, warm colours”. {prompt} in the style marks where your prompt goes.",
                ), |ui| {
                    if primary_button(ui, lang.t("Neuer Stil", "New style"), true).clicked() {
                        self.styles_open(None);
                        self.local_ai.detail = true;
                    }
                    if ui.button(lang.t("Importieren …", "Import …")).clicked() {
                        self.styles_import();
                    }
                });
            });
            return;
        }
        let show_list = !narrow || !self.local_ai.detail;
        if show_list {
            let mut pick = None;
            let list = |ui: &mut Ui, lib: &Library, st: &StylesState, pick: &mut Option<String>| {
                egui::ScrollArea::vertical().id_salt("img_styles_rows").auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for s in lib.styles.iter().filter(|s| matches(s, &st.query)) {
                        let sel = st.edit.as_ref().and_then(|e| e.orig.as_deref()) == Some(s.name.as_str());
                        let meta = crate::mcp::short(if s.prompt.is_empty() { &s.negative } else { &s.prompt }, 80);
                        if list_row(ui, ("img_style_row", s.name.as_str()), sel, "palette", &s.name, &meta, None, false).clicked() {
                            *pick = Some(s.name.clone());
                        }
                    }
                });
            };
            if narrow {
                egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(Margin::symmetric(10, 10))).show_inside(ui, |ui| list(ui, &self.img.styles, &self.img.st, &mut pick));
                if let Some(n) = pick {
                    self.styles_switch(Some(n));
                }
                return;
            }
            egui::SidePanel::left(style::salted(Id::new("img_styles_list")))
                .resizable(true)
                .default_width(380.0)
                .width_range(280.0..=520.0)
                .frame(egui::Frame::new().fill(list_fill(ui)).inner_margin(Margin::symmetric(10, 10)))
                .show_inside(ui, |ui| list(ui, &self.img.styles, &self.img.st, &mut pick));
            if let Some(n) = pick {
                self.styles_switch(Some(n));
            }
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(Margin::symmetric(16, 10))).show_inside(ui, |ui| {
            if narrow && back_button(ui, lang) {
                self.local_ai.detail = false;
                return;
            }
            self.styles_editor(ui);
        });
    }

    fn styles_editor(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let meta = meta_col(ui);
        let Some(mut e) = self.img.st.edit.clone() else {
            empty_state(ui, "palette", lang.t("Kein Stil gewählt", "No style selected"), lang.t("Links einen Stil wählen oder „＋ Neuer Stil“.", "Choose a style on the left or “＋ New style”."));
            return;
        };
        let dirty = e.dirty(&self.img.styles);
        ui.horizontal(|ui| {
            ui.label(RichText::new(if e.orig.is_none() { lang.t("Neuer Stil", "New style") } else { lang.t("Stil bearbeiten", "Edit style") }).size(15.0).strong());
            if dirty {
                ui.label(RichText::new(lang.t("ungespeicherte Änderungen", "unsaved changes")).small().color(style::ui().warning));
            }
        });
        ui.add_space(S2);
        ui.label(RichText::new(lang.t("Name", "Name")).small().color(meta));
        ui.add(egui::TextEdit::singleline(&mut e.name).char_limit(styles::MAX_NAME).desired_width(f32::INFINITY));
        ui.add_space(S1);
        ui.label(RichText::new(lang.t("Prompt-Teil ({prompt} = dein Prompt; ohne: wird angehängt)", "Prompt part ({prompt} = your prompt; without it: appended)")).small().color(meta));
        ui.add(egui::TextEdit::multiline(&mut e.prompt).char_limit(styles::MAX_TEXT).desired_rows(5).desired_width(f32::INFINITY));
        ui.add_space(S1);
        ui.label(RichText::new(lang.t("Negativ-Teil", "Negative part")).small().color(meta));
        ui.add(egui::TextEdit::multiline(&mut e.negative).char_limit(styles::MAX_TEXT).desired_rows(3).desired_width(f32::INFINITY));
        ui.add_space(S2);
        let (p, n) = Style { name: String::new(), prompt: e.prompt.clone(), negative: e.negative.clone() }.apply(lang.t("eine Katze", "a cat"), "");
        ui.label(RichText::new(format!("{} {p}", lang.t("Beispiel:", "Example:"))).small().color(meta));
        if !n.is_empty() {
            ui.label(RichText::new(format!("{} {n}", lang.t("Negativ:", "Negative:"))).small().color(meta));
        }
        ui.add_space(S3);
        let mut save = false;
        let mut discard = false;
        let mut delete = false;
        ui.horizontal(|ui| {
            if primary_button(ui, lang.t("Speichern", "Save"), dirty).on_hover_text(crate::keys::shown(lang.t("Strg+S", "Ctrl+S"))).clicked() {
                save = true;
            }
            if ui.add_enabled(dirty, egui::Button::new(lang.t("Verwerfen", "Discard"))).clicked() {
                discard = true;
            }
            if e.orig.is_some() {
                ui.add_space(S3);
                if self.img.st.confirm_delete {
                    ui.label(RichText::new(lang.t("Wirklich löschen?", "Really delete?")).color(style::ui().warning));
                    if ui.button(lang.t("Löschen", "Delete")).clicked() {
                        delete = true;
                    }
                    if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                        self.img.st.confirm_delete = false;
                    }
                } else if ui.button(lang.t("Löschen …", "Delete …")).clicked() {
                    self.img.st.confirm_delete = true;
                }
            }
        });
        let orig = e.orig.clone();
        self.img.st.edit = Some(e);
        if save {
            self.styles_save();
        } else if discard {
            self.styles_open(orig);
        } else if delete {
            if let Some(o) = orig {
                self.img.styles.remove(&o);
                self.styles_persist();
            }
            self.img.st.edit = None;
            self.img.st.confirm_delete = false;
            self.local_ai.detail = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib() -> Library {
        let mut l = Library::default();
        l.add(Style { name: "Oil".into(), prompt: "oil painting".into(), negative: String::new() });
        l.add(Style { name: "Neon".into(), prompt: "neon, {prompt}".into(), negative: "blurry".into() });
        l
    }

    #[test]
    fn saving_checks_names_and_keeps_the_place_when_renaming() {
        let mut l = lib();
        let mut e = StyleEdit { orig: None, name: "  ".into(), prompt: "x".into(), negative: String::new() };
        assert!(save_edit(&mut l, &mut e, Lang::En).is_err(), "Name fehlt");
        e.name = "oil".into();
        assert!(save_edit(&mut l, &mut e, Lang::En).is_err(), "Name schon vergeben (ohne Groß/klein)");
        e.name = "Sketch".into();
        e.prompt = String::new();
        assert!(save_edit(&mut l, &mut e, Lang::En).is_err(), "kein Inhalt");
        let mut e = StyleEdit::of(l.get("Oil").unwrap());
        assert!(!e.dirty(&l));
        e.name = "Oil paint".into();
        assert!(e.dirty(&l));
        save_edit(&mut l, &mut e, Lang::En).unwrap();
        assert_eq!(l.styles.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["Oil paint", "Neon"]);
        assert_eq!(e.orig.as_deref(), Some("Oil paint"));
        assert!(!e.dirty(&l));
    }

    #[test]
    fn style_search_looks_at_name_and_texts() {
        let l = lib();
        assert!(matches(&l.styles[1], "BLUR"));
        assert!(matches(&l.styles[0], ""));
        assert!(!matches(&l.styles[0], "neon"));
    }
}
