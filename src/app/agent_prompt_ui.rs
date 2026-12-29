//! Einstellungen → Modelle → Agentenmodus, Abschnitt „Agenten-Prompt“ (#328): die Vorlage `agent-prompt.md` im
//! Datenordner ansehen und bearbeiten – wie `system-prompt.md` unter Agenten → Zugriff (Entscheidung zu #328: „eigene
//! Vorlage, bearbeitbar wie system-prompt.md, mit Platzhaltern“).
//!
//! Der Zustand des Editors liegt im egui-Speicher (nicht in `App`), Lesen und Schreiben in `crate::chat::agent_mode`.

use crate::chat::agent_mode::{self, DEFAULT_PROMPT, PROMPT_FILE, PROMPT_MAX_BYTES, PROMPT_PLACEHOLDERS};
use crate::state::Lang;
use crate::style::{self, S1, S2};
use eframe::egui::{self, RichText, Ui};
use std::path::Path;
use std::time::SystemTime;

/// Editor-Zustand (im egui-Speicher).
#[derive(Clone, Default)]
pub(super) struct AgentPromptEd {
    pub loaded: bool,
    /// Text im Editor.
    pub text: String,
    /// Stand der Datei bzw. des Standards (zum Erkennen ungespeicherter Änderungen).
    pub baseline: String,
    /// `true` = eigene Datei vorhanden und genutzt.
    pub custom: bool,
    /// Warnung beim Laden (nicht lesbar, zu groß), in der Sprache der Oberfläche.
    pub load_warning: Option<String>,
    /// Änderungszeit der Datei beim Laden (um Änderungen von außen zu bemerken).
    pub mtime: Option<SystemTime>,
    /// Letzte Meldung (Text, Fehler?).
    pub msg: Option<(String, bool)>,
    /// Die Datei wurde von außen geändert, während der Editor ungespeicherte Änderungen hat.
    pub changed_on_disk: bool,
}

fn mtime(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir.join(PROMPT_FILE)).and_then(|m| m.modified()).ok()
}

impl AgentPromptEd {
    pub fn dirty(&self) -> bool {
        self.text != self.baseline
    }

    /// Vorlage (neu) laden; ungespeicherte Änderungen gehen dabei verloren.
    pub fn load(&mut self, dir: &Path, lang: Lang) {
        let (text, custom, warning) = match agent_mode::read_custom_prompt(dir) {
            Ok(Some(t)) if t.len() > PROMPT_MAX_BYTES => {
                let w = match lang {
                    Lang::De => format!("{PROMPT_FILE} ist größer als {} KB – der Editor kann sie so nicht speichern.", PROMPT_MAX_BYTES / 1024),
                    Lang::En => format!("{PROMPT_FILE} is larger than {} KB – the editor cannot save it like this.", PROMPT_MAX_BYTES / 1024),
                };
                (t, true, Some(w))
            }
            Ok(Some(t)) => (t, true, None),
            Ok(None) => (DEFAULT_PROMPT.to_string(), false, None),
            Err(e) => {
                let w = match lang {
                    Lang::De => format!("{PROMPT_FILE} ist nicht lesbar ({e}); es gilt der eingebaute Standard."),
                    Lang::En => format!("{PROMPT_FILE} cannot be read ({e}); the built-in default applies."),
                };
                (DEFAULT_PROMPT.to_string(), false, Some(w))
            }
        };
        self.text = text.clone();
        self.baseline = text;
        self.custom = custom;
        self.load_warning = warning;
        self.mtime = mtime(dir);
        self.loaded = true;
        self.changed_on_disk = false;
    }

    /// Einmal pro Bild: erstes Laden und Änderungen der Datei von außen übernehmen. Mit ungespeicherten Änderungen wird nur
    /// vermerkt, dass sich die Datei geändert hat (Warnung), damit nichts still verloren geht.
    pub fn sync(&mut self, dir: &Path, lang: Lang) {
        if !self.loaded {
            return self.load(dir, lang);
        }
        if mtime(dir) != self.mtime {
            if self.dirty() {
                self.changed_on_disk = true;
            } else {
                self.load(dir, lang);
            }
        }
    }

    pub fn save(&mut self, dir: &Path, lang: Lang) {
        match agent_mode::save_prompt(dir, &self.text) {
            Ok(custom) => {
                self.load(dir, lang);
                let m = if custom {
                    lang.t("Gespeichert in agent-prompt.md; gilt ab der nächsten Anfrage.", "Saved to agent-prompt.md; applies from the next request.")
                } else {
                    lang.t("Leerer Text oder Standard: eingebaute Vorlage gilt wieder.", "Empty text or the default: the built-in template applies again.")
                };
                self.msg = Some((m.to_string(), false));
            }
            Err(e) => self.msg = Some((format!("{}: {e}", lang.t("Speichern fehlgeschlagen", "Saving failed")), true)),
        }
    }

    pub fn reset(&mut self, dir: &Path, lang: Lang) {
        match agent_mode::reset_prompt(dir) {
            Ok(backup) => {
                self.load(dir, lang);
                let m = if backup {
                    lang.t("Eingebaute Vorlage wiederhergestellt; deine Vorlage liegt als agent-prompt.md.bak im Datenordner.", "Built-in template restored; your template was kept as agent-prompt.md.bak in the data folder.")
                } else {
                    lang.t("Eingebaute Vorlage wiederhergestellt.", "Built-in template restored.")
                };
                self.msg = Some((m.to_string(), false));
            }
            Err(e) => self.msg = Some((format!("{}: {e}", lang.t("Zurücksetzen fehlgeschlagen", "Reset failed")), true)),
        }
    }
}

fn ed_id() -> egui::Id {
    egui::Id::new("agent_prompt_editor_state")
}

/// Der Abschnitt „Agenten-Prompt“ (unter den Einstellungen des Agentenmodus).
pub(super) fn agent_prompt_section(ui: &mut Ui, lang: Lang, dir: &Path) {
    let mut ed: AgentPromptEd = ui.data_mut(|d| d.get_temp(ed_id())).unwrap_or_default();
    ed.sync(dir, lang);
    let warn = style::ui().warning;
    let err = style::ui().error;
    let top = ui.cursor().min.y;

    ui.add_space(S2);
    ui.separator();
    ui.add_space(S1);
    ui.label(RichText::new(lang.t("Agenten-Prompt", "Agent prompt")).strong());
    ui.label(
        RichText::new(lang.t(
            "Der Teil des Systemprompts, den der Hauptagent im Agentenmodus bekommt (Subagenten haben eigene, feste Aufgaben). Gespeichert als agent-prompt.md im Datenordner; gilt ab der nächsten Anfrage.",
            "The part of the system prompt the main agent gets in agent mode (subagents have their own fixed tasks). Saved as agent-prompt.md in the data folder; applies from the next request.",
        ))
        .small()
        .color(style::dim(ui)),
    );
    ui.horizontal_wrapped(|ui| {
        let (src, col) = if ed.custom {
            (lang.t("Eigene Vorlage (agent-prompt.md im Datenordner)", "Custom template (agent-prompt.md in the data folder)"), style::ui().diff_rename)
        } else {
            (lang.t("Eingebaute Vorlage", "Built-in template"), style::dim(ui))
        };
        ui.label(RichText::new(src).small().strong().color(col));
        if ed.dirty() {
            ui.label(RichText::new(lang.t("· ungespeicherte Änderungen", "· unsaved changes")).small().color(warn));
        }
    });
    if let Some(w) = &ed.load_warning {
        ui.label(RichText::new(w).small().color(warn));
    }
    if ed.changed_on_disk {
        ui.label(
            RichText::new(lang.t(
                "agent-prompt.md wurde außerhalb von Paneldeck geändert. „Speichern“ überschreibt diese Änderungen, „Änderungen verwerfen“ lädt die Datei.",
                "agent-prompt.md was changed outside Paneldeck. “Save” overwrites those changes, “Discard changes” loads the file.",
            ))
            .small()
            .color(warn),
        );
    }
    egui::ScrollArea::vertical().max_height(220.0).id_salt("agent_prompt_edit").show(ui, |ui| {
        ui.add(egui::TextEdit::multiline(&mut ed.text).code_editor().desired_rows(8).desired_width(f32::INFINITY));
    });
    let too_large = ed.text.len() > PROMPT_MAX_BYTES;
    if too_large {
        let msg = match lang {
            Lang::De => format!("Zu groß: {} KB, höchstens {} KB – so lässt sich die Vorlage nicht speichern.", ed.text.len().div_ceil(1024), PROMPT_MAX_BYTES / 1024),
            Lang::En => format!("Too large: {} KB, at most {} KB – the template cannot be saved like this.", ed.text.len().div_ceil(1024), PROMPT_MAX_BYTES / 1024),
        };
        ui.label(RichText::new(msg).small().color(err));
    }
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(ed.dirty() && !too_large, egui::Button::new(lang.t("Speichern", "Save"))).on_hover_text(lang.t("Schreibt agent-prompt.md in den Datenordner", "Writes agent-prompt.md to the data folder")).clicked() {
            ed.save(dir, lang);
        }
        if ui.add_enabled(ed.dirty(), egui::Button::new(lang.t("Änderungen verwerfen", "Discard changes"))).clicked() {
            ed.load(dir, lang);
            ed.msg = None;
        }
        if ui
            .add_enabled(ed.custom || ed.dirty(), egui::Button::new(lang.t("Auf Standard zurücksetzen", "Reset to default")))
            .on_hover_text(lang.t("Benennt agent-prompt.md in agent-prompt.md.bak um (ersetzt eine ältere Sicherung); danach gilt wieder die eingebaute Vorlage", "Renames agent-prompt.md to agent-prompt.md.bak (replacing an older backup); the built-in template applies again"))
            .clicked()
        {
            ed.reset(dir, lang);
        }
    });
    ui.add_space(S1);
    ui.label(RichText::new(lang.t("Platzhalter", "Placeholders")).small().strong());
    for (ph, de, en) in placeholder_docs() {
        ui.horizontal(|ui| {
            ui.label(RichText::new(ph).small().monospace());
            ui.label(RichText::new(lang.t(de, en)).small().color(style::dim(ui)));
        });
    }
    if let Some((m, is_err)) = &ed.msg {
        ui.label(RichText::new(m).small().color(if *is_err { err } else { style::dim(ui) }));
    }
    super::tutorial::spot_since(ui, super::tutorial::Spot::ModelsAgentPrompt, top);
    ui.data_mut(|d| d.insert_temp(ed_id(), ed));
}

/// Platzhalter mit Erklärung (Reihenfolge wie [`PROMPT_PLACEHOLDERS`]).
fn placeholder_docs() -> [(&'static str, &'static str, &'static str); 4] {
    let docs = [
        ("Höchstzahl der Werkzeugaufrufe der Aufgabe (je Modell, Standard 50)", "Maximum tool calls for the task (per model, default 50)"),
        ("Name des Projekts des Chats (oder „-“)", "Name of the chat's project (or “-”)"),
        ("Projektordner des Chats (oder „-“)", "The chat's project folder (or “-”)"),
        ("Heutiges Datum (JJJJ-MM-TT)", "Today's date (YYYY-MM-DD)"),
    ];
    std::array::from_fn(|i| (PROMPT_PLACEHOLDERS[i], docs[i].0, docs[i].1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("pd-agent-prompt-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Editor (#328): ohne Datei der Standard; Speichern legt `agent-prompt.md` an und die nächste Anfrage nutzt sie;
    /// Zurücksetzen benennt sie in `.bak` um; leerer Text oder genau der Standard gelten als Standard.
    #[test]
    fn the_editor_saves_resets_and_falls_back_to_the_default() {
        let dir = tmp("ed");
        let mut ed = AgentPromptEd::default();
        ed.sync(&dir, Lang::En);
        assert!(!ed.custom && ed.text == DEFAULT_PROMPT && !ed.dirty());
        ed.text = "## Mine\nAt most {max_steps} calls in {folder}.".into();
        assert!(ed.dirty());
        ed.save(&dir, Lang::En);
        assert!(ed.custom && !ed.dirty() && ed.msg.as_ref().is_some_and(|m| !m.1), "{:?}", ed.msg);
        assert_eq!(std::fs::read_to_string(dir.join(PROMPT_FILE)).unwrap(), "## Mine\nAt most {max_steps} calls in {folder}.");
        assert_eq!(agent_mode::prompt_cached(&dir), "## Mine\nAt most {max_steps} calls in {folder}.", "gilt ab der nächsten Anfrage");
        ed.reset(&dir, Lang::De);
        assert!(!ed.custom && ed.text == DEFAULT_PROMPT && !dir.join(PROMPT_FILE).exists() && dir.join(agent_mode::PROMPT_BACKUP).exists());
        assert!(ed.msg.as_ref().is_some_and(|m| m.0.contains("agent-prompt.md.bak")));
        assert_eq!(agent_mode::prompt_cached(&dir), DEFAULT_PROMPT);
        // Leerer Text und genau der Standard: keine eigene Datei.
        for t in ["   ", DEFAULT_PROMPT] {
            std::fs::write(dir.join(PROMPT_FILE), "x").unwrap();
            ed.load(&dir, Lang::En);
            ed.text = t.into();
            ed.save(&dir, Lang::En);
            assert!(!ed.custom && !dir.join(PROMPT_FILE).exists(), "{t:?}");
        }
        // Zu groß: nicht gespeichert, Fehlermeldung.
        ed.text = "a".repeat(PROMPT_MAX_BYTES + 1);
        ed.save(&dir, Lang::En);
        assert!(ed.msg.as_ref().is_some_and(|m| m.1) && !dir.join(PROMPT_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_placeholder_of_the_template_is_explained() {
        let docs = placeholder_docs();
        for p in PROMPT_PLACEHOLDERS {
            assert!(DEFAULT_PROMPT.contains(p), "{p} steht im Standard");
            assert!(docs.iter().any(|(ph, de, en)| ph == p && !de.is_empty() && !en.is_empty()));
        }
        let filled = agent_mode::fill_prompt(DEFAULT_PROMPT, 7, "demo", "C:\\work");
        assert!(PROMPT_PLACEHOLDERS.iter().all(|p| !filled.contains(p)), "{filled}");
    }
}
