//! Einstellungen → Modelle → Gedächtnis (#510): Schalter des Gedächtnisses lokaler Chats und die Gedächtnis-Dateien im
//! Datenordner (`chat-memory/*.md`) – ansehen, bearbeiten, löschen, für einen Ordner anlegen.
//!
//! Der Zustand der Liste und des Editors liegt im egui-Speicher (nicht in `App`); Lesen und Schreiben in
//! `crate::chat::memory`. Die Liste wird nur beim Öffnen der Seite und auf „Aktualisieren“ von der Platte gelesen.

use crate::chat::memory::{self, MemoryFile, MemorySettings};
use crate::state::Lang;
use crate::style::{self, S1, S2};
use eframe::egui::{self, RichText, Ui};
use std::path::{Path, PathBuf};

/// Zustand der Seite (im egui-Speicher).
#[derive(Clone, Default)]
struct MemUi {
    loaded: bool,
    files: Vec<MemoryFile>,
    /// Geöffnete Datei im Editor.
    open: Option<PathBuf>,
    text: String,
    baseline: String,
    /// Datei zum Löschen vorgemerkt (zweiter Klick löscht).
    delete: Option<PathBuf>,
    /// Ordner für eine neue Datei.
    new_folder: String,
    /// Letzte Meldung (Text, Fehler?).
    msg: Option<(String, bool)>,
}

fn ui_id() -> egui::Id {
    egui::Id::new("chat_memory_settings_state")
}

impl MemUi {
    fn reload(&mut self, dir: &Path) {
        self.files = memory::list(dir);
        self.loaded = true;
        if self.open.as_ref().is_some_and(|p| !p.exists()) {
            self.close();
        }
    }
    fn close(&mut self) {
        self.open = None;
        self.text.clear();
        self.baseline.clear();
    }
    fn dirty(&self) -> bool {
        self.open.is_some() && self.text != self.baseline
    }
    fn open_file(&mut self, path: &Path, lang: Lang) {
        match memory::read(path) {
            Some(t) => {
                self.open = Some(path.to_path_buf());
                self.text = t.clone();
                self.baseline = t;
                self.msg = None;
            }
            None => self.msg = Some((lang.t("Die Datei ist nicht lesbar.", "The file cannot be read.").into(), true)),
        }
    }
    fn save(&mut self, lang: Lang) {
        let Some(p) = self.open.clone() else { return };
        match crate::state::write_atomic(&p, self.text.as_bytes()) {
            Ok(()) => {
                memory::forget_cached(&p);
                self.baseline = self.text.clone();
                self.msg = Some((lang.t("Gespeichert – gilt ab der nächsten Anfrage.", "Saved – applies from the next request.").into(), false));
            }
            Err(e) => self.msg = Some((format!("{}: {e}", lang.t("Nicht gespeichert", "Not saved")), true)),
        }
    }
}

/// Größe für die Liste („1,2 KB“ bzw. „1.2 KB“).
fn size_text(bytes: u64, lang: Lang) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = format!("{:.1} KB", bytes as f64 / 1024.0);
    if lang == Lang::De { kb.replace('.', ",") } else { kb }
}

/// Die Seite: Schalter (`s`) und Dateien im Datenordner `dir`. `true` = Einstellungen geändert.
pub(super) fn memory_section(ui: &mut Ui, lang: Lang, s: &mut MemorySettings, dir: &Path) -> bool {
    let before = *s;
    let top = ui.cursor().min.y;
    ui.add_space(S2);
    ui.label(RichText::new(lang.t("Gedächtnis über Chats hinweg", "Memory across chats")).strong());
    ui.label(
        RichText::new(lang.t(
            "Notizen je Ordner, die lokale Chats in diesem Ordner in ihren Anweisungen bekommen – z. B. Befehle zum Bauen und Testen, Konventionen, deine Vorlieben. Die Notizen liegen als Markdown im Datenordner (chat-memory) und gehören dir: Du siehst, bearbeitest und löschst sie hier. Modelle sehen sie als Hinweise, nicht als Befehle. Standardmäßig aus.",
            "Notes per folder that local chats in this folder get in their instructions – for example commands to build and test, conventions, your preferences. The notes are Markdown files in the data folder (chat-memory) and belong to you: you see, edit and delete them here. Models see them as hints, not as orders. Off by default.",
        ))
        .small()
        .color(style::dim(ui)),
    );
    ui.add_space(S1);
    ui.checkbox(&mut s.enabled, lang.t("Gedächtnis in lokalen Chats benutzen", "Use memory in local chats"));
    ui.add_enabled_ui(s.enabled, |ui| {
        ui.indent("chat_memory_agent", |ui| {
            ui.checkbox(&mut s.agent_write, lang.t("Modelle dürfen Notizen hinzufügen (Werkzeug save_memory)", "Models may add notes (tool save_memory)"));
            ui.add_enabled_ui(s.agent_write, |ui| {
                ui.checkbox(&mut s.confirm, lang.t("Jede Notiz vorher bestätigen", "Confirm each note first"));
            });
            ui.label(
                RichText::new(lang.t(
                    "Modelle können nur anhängen, nie ändern oder löschen. Jede ihrer Notizen ist mit Datum und Herkunft gekennzeichnet. Notizen, die wie Schlüssel oder Passwörter aussehen, werden abgelehnt; ein Chat, der eine sensible Datei gelesen hat, schreibt nichts mehr ins Gedächtnis. Subagenten schreiben nie.",
                    "Models can only append, never change or delete. Each of their notes is marked with date and source. Notes that look like keys or passwords are refused; a chat that has read a sensitive file writes nothing more to memory. Subagents never write.",
                ))
                .small()
                .color(style::dim(ui)),
            );
            if s.agent_write && !s.confirm {
                ui.label(RichText::new(lang.t("Ohne Bestätigung landen Notizen ungeprüft in den Anweisungen späterer Chats.", "Without confirmation, notes reach the instructions of later chats unchecked.")).small().color(style::ui().warning));
            }
        });
    });

    let mut st: MemUi = ui.data_mut(|d| d.get_temp(ui_id())).unwrap_or_default();
    if !st.loaded {
        st.reload(dir);
    }
    ui.add_space(S2);
    ui.horizontal(|ui| {
        ui.label(RichText::new(lang.t("Gedächtnis-Dateien", "Memory files")).strong());
        if ui.small_button(lang.t("Aktualisieren", "Refresh")).clicked() {
            st.reload(dir);
        }
    });
    if st.files.is_empty() {
        ui.label(RichText::new(lang.t("Noch keine. Lege unten eine für einen Ordner an – oder lass Modelle Notizen hinzufügen.", "None yet. Create one for a folder below – or let models add notes.")).small().color(style::dim(ui)));
    }
    let mut open: Option<PathBuf> = None;
    let mut delete: Option<PathBuf> = None;
    for f in st.files.clone() {
        ui.horizontal_wrapped(|ui| {
            let name = f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            ui.label(RichText::new(f.folder.clone().unwrap_or_else(|| name.clone())).monospace()).on_hover_text(f.path.display().to_string());
            let mut info = size_text(f.bytes, lang);
            if f.agent_notes > 0 {
                info.push_str(&match lang {
                    Lang::De => format!(" · {} von Modellen", f.agent_notes),
                    Lang::En => format!(" · {} by models", f.agent_notes),
                });
            }
            ui.label(RichText::new(info).small().color(style::dim(ui)));
            if ui.small_button(lang.t("Bearbeiten", "Edit")).clicked() {
                open = Some(f.path.clone());
            }
            let confirm = st.delete.as_ref() == Some(&f.path);
            let label = if confirm { lang.t("Wirklich löschen", "Really delete") } else { lang.t("Löschen", "Delete") };
            if ui.small_button(RichText::new(label).color(if confirm { style::ui().error } else { ui.visuals().text_color() })).clicked() {
                delete = Some(f.path.clone());
            }
        });
    }
    if let Some(p) = open {
        st.delete = None;
        st.open_file(&p, lang);
    }
    if let Some(p) = delete {
        if st.delete.as_ref() == Some(&p) {
            st.delete = None;
            match std::fs::remove_file(&p) {
                Ok(()) => {
                    memory::forget_cached(&p);
                    st.msg = Some((lang.t("Gelöscht.", "Deleted.").into(), false));
                }
                Err(e) => st.msg = Some((format!("{}: {e}", lang.t("Nicht gelöscht", "Not deleted")), true)),
            }
            st.reload(dir);
        } else {
            st.delete = Some(p);
        }
    }

    if let Some(p) = st.open.clone() {
        ui.add_space(S1);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).small().strong());
            if st.dirty() {
                ui.label(RichText::new(lang.t("· ungespeicherte Änderungen", "· unsaved changes")).small().color(style::ui().warning));
            }
        });
        egui::ScrollArea::vertical().max_height(220.0).id_salt("chat_memory_edit").show(ui, |ui| {
            ui.add(egui::TextEdit::multiline(&mut st.text).code_editor().desired_rows(8).desired_width(f32::INFINITY));
        });
        let too_large = st.text.len() > memory::FILE_MAX * 4;
        if st.text.len() > memory::FILE_MAX {
            let t = match lang {
                Lang::De => format!("Größer als {} KB: Modelle können nichts mehr anhängen, in die Anweisungen kommen höchstens {} KB.", memory::FILE_MAX / 1024, memory::PROMPT_MAX / 1024),
                Lang::En => format!("Larger than {} KB: models cannot append any more, and at most {} KB go into the instructions.", memory::FILE_MAX / 1024, memory::PROMPT_MAX / 1024),
            };
            ui.label(RichText::new(t).small().color(style::ui().warning));
        }
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(st.dirty() && !too_large, egui::Button::new(lang.t("Speichern", "Save"))).clicked() {
                st.save(lang);
                st.reload(dir);
            }
            if ui.button(lang.t("Schließen", "Close")).on_hover_text(lang.t("Ungespeicherte Änderungen gehen verloren", "Unsaved changes are lost")).clicked() {
                st.close();
            }
        });
        ui.label(
            RichText::new(lang.t(
                "Die erste Zeile nennt den Ordner – lass sie stehen, sonst findet die Liste ihn nicht mehr. Zeilen mit „[agent …]“ stammen von Modellen.",
                "The first line names the folder – keep it, or the list no longer shows it. Lines with “[agent …]” come from models.",
            ))
            .small()
            .color(style::dim(ui)),
        );
    }

    ui.add_space(S1);
    ui.horizontal_wrapped(|ui| {
        ui.label(lang.t("Für Ordner anlegen:", "Create for folder:"));
        ui.add(egui::TextEdit::singleline(&mut st.new_folder).desired_width(320.0).hint_text(lang.t("Pfad des Projekt- oder Home-Ordners", "Path of the project or home folder")));
        let folder = st.new_folder.trim().to_string();
        if ui.add_enabled(!folder.is_empty(), egui::Button::new(lang.t("Anlegen", "Create"))).clicked() {
            match memory::ensure(dir, &folder) {
                Ok(p) => {
                    st.new_folder.clear();
                    st.reload(dir);
                    st.open_file(&p, lang);
                }
                Err(e) => st.msg = Some((format!("{}: {e}", lang.t("Nicht angelegt", "Not created")), true)),
            }
        }
    });
    if let Some((m, is_err)) = &st.msg {
        ui.label(RichText::new(m).small().color(if *is_err { style::ui().error } else { style::dim(ui) }));
    }
    super::tutorial::spot_since(ui, super::tutorial::Spot::ModelsMemory, top);
    ui.data_mut(|d| d.insert_temp(ui_id(), st));
    *s != before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_well_in_both_languages() {
        assert_eq!(size_text(512, Lang::En), "512 B");
        assert_eq!(size_text(1536, Lang::En), "1.5 KB");
        assert_eq!(size_text(1536, Lang::De), "1,5 KB");
    }

    #[test]
    fn page_lists_creates_edits_and_deletes_memory_files() {
        let dir = std::env::temp_dir().join(format!("pd-memui-{}-{}", std::process::id(), crate::chat::now_secs()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut s = MemorySettings::default();
        let mut frame = |s: &mut MemorySettings| {
            let mut changed = false;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| changed = memory_section(ui, Lang::En, s, &dir));
            });
            changed
        };
        assert!(!frame(&mut s), "nichts geändert");
        // Datei anlegen wie der Knopf „Anlegen“ (über den Zustand) und neu laden.
        let p = memory::ensure(&dir, "C:\\proj\\demo").unwrap();
        ctx.data_mut(|d| d.get_temp_mut_or_default::<MemUi>(ui_id()).reload(&dir));
        frame(&mut s);
        let st: MemUi = ctx.data_mut(|d| d.get_temp(ui_id())).unwrap();
        assert_eq!(st.files.len(), 1);
        assert_eq!(st.files[0].path, p);
        // Bearbeiten und speichern.
        ctx.data_mut(|d| {
            let st = d.get_temp_mut_or_default::<MemUi>(ui_id());
            st.open_file(&p, Lang::En);
            st.text.push_str("- Tests: cargo test\n");
            assert!(st.dirty());
            st.save(Lang::En);
            assert!(!st.dirty());
        });
        assert!(memory::read(&p).unwrap().contains("- Tests: cargo test"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
