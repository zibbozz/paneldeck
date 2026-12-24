//! *Einstellungen → Editor → Allgemein → Als Standardprogramm* (#464, 3.15.0): Zeile, Dialog mit den Endungen, Zustand
//! je Endung und die Rückfrage vor sehr großen Dateien. Die Logik steht ohne egui in `crate::filetypes`.
//!
//! In das System geschrieben wird nur auf Klick (Haken, Schalter, „Eintragen“, „Zurückholen“) bzw. beim Sprachwechsel
//! für die Einträge, die schon dieser Instanz gehören (Typnamen). Beim Start wird nie geschrieben.

use super::settings_items::{note, srow, RowCx, GUTTER};
use super::*;
use crate::editor::syntax::languages::LANGUAGES;
use crate::filetypes::{self, sys, State};
use crate::links::ClickFrom;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct FileTypesUi {
    /// Zustand je angehakter Endung, beim Öffnen der Seite gelesen.
    states: BTreeMap<String, State>,
    /// Bild, in dem die Zeile zuletzt gezeichnet wurde (eine Lücke = Seite neu geöffnet → neu lesen).
    seen_pass: Option<u64>,
    dialog: bool,
    instructions: bool,
    search: String,
    custom: String,
    error: Option<String>,
    /// Sprache, in der die Typnamen zuletzt galten.
    lang: Option<Lang>,
    /// Sehr große Dateien aus einem anderen Programm, die auf „Trotzdem öffnen?“ warten.
    pub(super) huge: Vec<(PathBuf, ClickFrom)>,
}

/// Was im Dialog angeklickt wurde (nach dem Zeichnen ausgeführt).
enum Act {
    Tick(String, bool),
    TickAll(Vec<String>, bool),
    TakeBack(String),
    AddCustom,
}

impl App {
    fn file_types_refresh(&mut self) {
        self.editor_svc.ft.states = sys::states(&self.settings.editor.file_types.extensions);
    }

    fn file_types_report(&mut self, r: Result<(), String>) {
        if let Err(e) = r {
            self.notify_text(format!("{} {e}", state::t("Dateitypen ließen sich nicht ändern:", "Could not change the file types:")));
        }
        self.file_types_refresh();
    }

    /// Schalter: an trägt die gemerkte Liste ein, aus entfernt die eigenen Einträge (die Liste bleibt).
    fn file_types_switch(&mut self, on: bool) {
        self.settings.editor.file_types.on = on;
        let list = self.settings.editor.file_types.extensions.clone();
        let r = if on { sys::register(&list, self.settings.language) } else { sys::unregister_mine(&list) };
        self.file_types_report(r);
    }

    fn file_types_tick(&mut self, exts: &[String], tick: bool) {
        let lang = self.settings.language;
        let ft = &mut self.settings.editor.file_types;
        let on = ft.on;
        let mut changed = Vec::new();
        for e in exts {
            if tick {
                match ft.add(e) {
                    Ok(e) => changed.push(e),
                    Err(why) => self.editor_svc.ft.error = Some(why.message(lang).to_string()),
                }
            } else if ft.contains(e) {
                ft.remove(e);
                changed.push(e.clone());
            }
        }
        let r = match (on, tick) {
            _ if changed.is_empty() => Ok(()),
            (false, _) => Ok(()),
            (true, true) => sys::register(&changed, lang),
            (true, false) => sys::unregister_mine(&changed),
        };
        self.file_types_report(r);
    }

    /// Die Zeile auf der Seite *Editor → Allgemein*.
    pub(super) fn file_types_row(&mut self, ui: &mut Ui, cx: &RowCx) {
        let lang = cx.lang;
        let pass = ui.ctx().cumulative_pass_nr();
        if self.editor_svc.ft.seen_pass.is_none_or(|p| pass > p + 2) {
            self.file_types_refresh();
            self.editor_svc.ft.instructions = false;
        }
        self.editor_svc.ft.seen_pass = Some(pass);
        let top = ui.cursor().min.y;
        srow(ui, cx, "file_types", |ui| {
            if sys::WRITABLE {
                let mut on = self.settings.editor.file_types.on;
                if style::toggle(ui, &mut on).changed() {
                    self.file_types_switch(on);
                }
                let n = self.settings.editor.file_types.extensions.len();
                ui.label(RichText::new(if lang == Lang::De { format!("{n} Endungen") } else { format!("{n} extensions") }).color(style::dim(ui)));
                if ui.button(lang.t("Endungen wählen …", "Choose extensions …")).clicked() {
                    self.editor_svc.ft.dialog = true;
                    self.editor_svc.ft.error = None;
                    self.file_types_refresh();
                }
            }
            if cfg!(windows) {
                if ui.button(lang.t("Standard-Apps", "Default apps")).on_hover_text(lang.t("Windows-Einstellungen öffnen; dort bestätigst du Paneldeck als Standard.", "Open the Windows settings; confirm Paneldeck as default there.")).clicked() {
                    crate::platform::open::launch("ms-settings:defaultapps?registeredAppUser=Paneldeck");
                }
            } else if ui.button(lang.t("Anleitung", "Instructions")).clicked() {
                self.editor_svc.ft.instructions = !self.editor_svc.ft.instructions;
            }
        });
        super::tutorial::spot_since(ui, super::tutorial::Spot::EditorFileTypes, top);
        if self.editor_svc.ft.instructions {
            note(ui, cx, instructions(lang));
        }
        let ft = &self.settings.editor.file_types;
        let drift = ft.on && ft.extensions.iter().any(|e| self.editor_svc.ft.states.get(e).is_some_and(|s| *s != State::Mine));
        if drift && cx.plain() {
            let mut fix = false;
            ui.horizontal_wrapped(|ui| {
                ui.add_space(GUTTER);
                ui.label(RichText::new(lang.t("Nicht alle angehakten Endungen sind für dieses Paneldeck eingetragen.", "Not all ticked extensions are registered for this Paneldeck.")).small().color(crate::style::ui().warning));
                fix = ui.small_button(lang.t("Für dieses Paneldeck eintragen", "Register for this Paneldeck")).clicked();
            });
            if fix {
                let list = self.settings.editor.file_types.extensions.clone();
                let r = sys::register(&list, self.settings.language);
                self.file_types_report(r);
            }
        }
        if self.editor_svc.ft.dialog {
            self.file_types_dialog(ui.ctx(), lang);
        }
    }

    fn file_types_dialog(&mut self, ctx: &egui::Context, lang: Lang) {
        let mut open = true;
        let mut acts = Vec::new();
        let ft = self.settings.editor.file_types.clone();
        let ui_state = &mut self.editor_svc.ft;
        egui::Window::new(lang.t("Endungen für den Editor", "Extensions for the editor")).id(egui::Id::new("file_types_dialog")).open(&mut open).collapsible(false).default_width(560.0).default_height(460.0).show(ctx, |ui| {
            ui.add(egui::TextEdit::singleline(&mut ui_state.search).hint_text(lang.t("Sprache oder Endung suchen", "Search language or extension")).desired_width(f32::INFINITY));
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut ui_state.custom).hint_text(lang.t("eigene Endung, z. B. log", "own extension, e.g. log")).desired_width(200.0).char_limit(40));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button(lang.t("Hinzufügen", "Add")).clicked() || enter {
                    acts.push(Act::AddCustom);
                }
            });
            if let Some(e) = &ui_state.error {
                ui.label(RichText::new(e).small().color(crate::style::ui().warning));
            }
            if !ft.on {
                ui.label(RichText::new(lang.t("Die Einstellung ist aus: Die Haken werden gemerkt, aber nichts wird eingetragen.", "The setting is off: ticks are remembered, nothing is registered.")).small().color(style::dim(ui)));
            }
            ui.separator();
            let q = ui_state.search.trim().trim_start_matches('.').to_lowercase();
            let states = &ui_state.states;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let row = |ui: &mut Ui, e: &str, acts: &mut Vec<Act>| {
                    let mut v = ft.contains(e);
                    let blocked = filetypes::blocked(e);
                    let r = ui.add_enabled(!blocked, egui::Checkbox::new(&mut v, format!(".{e}")));
                    if blocked {
                        r.on_disabled_hover_text(filetypes::Refused::Blocked.message(lang));
                        return;
                    }
                    if r.changed() {
                        acts.push(Act::Tick(e.to_string(), v));
                    }
                    if v && filetypes::is_script(e) {
                        ui.label(RichText::new(lang.t("Doppelklick führt nicht mehr aus", "Double click no longer runs it")).small().color(crate::style::ui().warning));
                    }
                    if !(v && ft.on) {
                        return;
                    }
                    match states.get(e) {
                        Some(State::Other(cmd)) => {
                            ui.label(RichText::new(lang.t("→ anderes Paneldeck", "→ other Paneldeck")).small().color(crate::style::ui().warning)).on_hover_text(cmd);
                            if ui.small_button(lang.t("Zurückholen", "Take back")).clicked() {
                                acts.push(Act::TakeBack(e.to_string()));
                            }
                        }
                        Some(State::OldPath(cmd)) => {
                            ui.label(RichText::new(lang.t("alter Pfad", "old path")).small().color(crate::style::ui().warning)).on_hover_text(cmd);
                        }
                        Some(State::Missing) => {
                            ui.label(RichText::new(lang.t("fehlt", "missing")).small().color(crate::style::ui().warning));
                        }
                        Some(State::Mine) => {
                            ui.label(RichText::new("✔").small().color(style::dim(ui))).on_hover_text(lang.t("für dieses Paneldeck eingetragen", "registered for this Paneldeck"));
                        }
                        None => {}
                    }
                };
                for l in LANGUAGES {
                    let by_name = q.is_empty() || l.name.to_lowercase().contains(&q);
                    let exts: Vec<&str> = l.exts.iter().copied().filter(|e| by_name || e.contains(q.as_str())).collect();
                    if exts.is_empty() {
                        continue;
                    }
                    let allowed: Vec<String> = l.exts.iter().filter(|e| !filetypes::blocked(e)).map(|e| e.to_string()).collect();
                    let mut all = !allowed.is_empty() && allowed.iter().all(|e| ft.contains(e));
                    if ui.checkbox(&mut all, RichText::new(l.name).strong()).changed() {
                        acts.push(Act::TickAll(allowed, all));
                    }
                    ui.indent(l.id, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for e in exts {
                                row(ui, e, &mut acts);
                            }
                        });
                    });
                }
                let own: Vec<&String> = ft.extensions.iter().filter(|e| !LANGUAGES.iter().any(|l| l.exts.contains(&e.as_str())) && e.contains(q.as_str())).collect();
                if !own.is_empty() {
                    ui.label(RichText::new(lang.t("Eigene Endungen", "Own extensions")).strong());
                    ui.horizontal_wrapped(|ui| {
                        for e in own {
                            row(ui, e, &mut acts);
                        }
                    });
                }
            });
        });
        if !open {
            self.editor_svc.ft.dialog = false;
        }
        for a in acts {
            self.editor_svc.ft.error = None;
            match a {
                Act::Tick(e, v) => self.file_types_tick(&[e], v),
                Act::TickAll(list, v) => self.file_types_tick(&list, v),
                Act::TakeBack(e) => {
                    let r = sys::register(&[e], self.settings.language);
                    self.file_types_report(r);
                }
                Act::AddCustom => {
                    let raw = std::mem::take(&mut self.editor_svc.ft.custom);
                    if !raw.trim().is_empty() {
                        self.file_types_tick(&[raw.clone()], true);
                        if self.editor_svc.ft.error.is_some() {
                            self.editor_svc.ft.custom = raw;
                        }
                    }
                }
            }
        }
    }

    /// Sehr große Datei von außen (`--edit`): erst nachfragen. `true` = zurückgestellt.
    pub(super) fn file_types_hold_huge(&mut self, path: &Path, from: ClickFrom) -> bool {
        if crate::wsl::is_wsl_unc(&path.to_string_lossy()) || !std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > filetypes::ASK_ABOVE_BYTES) {
            return false;
        }
        let huge = &mut self.editor_svc.ft.huge;
        if !huge.iter().any(|(p, _)| p == path) {
            huge.push((path.to_path_buf(), from));
        }
        true
    }

    /// Je Bild im Hauptfenster: Sprachwechsel und Rückfrage „Trotzdem öffnen?“.
    pub(super) fn poll_file_types(&mut self, ctx: &egui::Context) {
        let lang = self.settings.language;
        if self.editor_svc.ft.lang.replace(lang).is_some_and(|old| old != lang) && self.settings.editor.file_types.on {
            // Nur die eigenen Einträge neu schreiben; nie etwas übernehmen.
            let states = sys::states(&self.settings.editor.file_types.extensions);
            let mine: Vec<String> = states.into_iter().filter(|(_, s)| *s == State::Mine).map(|(e, _)| e).collect();
            let r = sys::register(&mine, lang);
            self.file_types_report(r);
        }
        let Some((path, from)) = self.editor_svc.ft.huge.first().cloned() else { return };
        let mb = std::fs::metadata(&path).map(|m| m.len() >> 20).unwrap_or(0);
        let mut answer = None;
        egui::Window::new(lang.t("Sehr große Datei", "Very large file")).id(egui::Id::new("huge_file")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_TOP, [0.0, 80.0]).show(ctx, |ui| {
            ui.label(path.display().to_string());
            ui.label(if lang == Lang::De { format!("{mb} MB. Trotzdem öffnen?") } else { format!("{mb} MB. Open anyway?") });
            ui.horizontal(|ui| {
                if ui.button(lang.t("Trotzdem öffnen", "Open anyway")).clicked() {
                    answer = Some(true);
                }
                if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                    answer = Some(false);
                }
            });
        });
        if let Some(yes) = answer {
            self.editor_svc.ft.huge.remove(0);
            if yes {
                if let Err(e) = self.editor_bridge_open(ctx, &path, from) {
                    self.notify_text(format!("{} {}: {e}", state::t("Datei ließ sich nicht im Editor öffnen:", "Could not open the file in the editor:"), path.display()));
                }
            }
        }
    }
}

/// Anleitung, wo es keinen Dialog zum Öffnen gibt.
fn instructions(lang: Lang) -> &'static str {
    if cfg!(target_os = "macos") {
        lang.t(
            "Im Finder eine Datei markieren → Informationen (⌘I) → „Öffnen mit“ → Paneldeck wählen → „Alle ändern …“. Paneldeck steht dort für Text, Quellcode, Markdown, JSON, YAML, XML und Skripte zur Wahl.",
            "In Finder select a file → Get Info (⌘I) → “Open with” → choose Paneldeck → “Change All …”. Paneldeck is offered there for text, source code, Markdown, JSON, YAML, XML and scripts.",
        )
    } else {
        lang.t(
            "GNOME (Dateien): Rechtsklick → Eigenschaften → „Öffnen mit“ → Paneldeck. KDE: Systemeinstellungen → Dateizuordnungen. Xfce: Rechtsklick → „Mit anderer Anwendung öffnen“ → als Standard verwenden. Paneldeck setzt den Standard nie selbst.",
            "GNOME (Files): right-click → Properties → “Open With” → Paneldeck. KDE: System Settings → File Associations. Xfce: right-click → “Open With Other Application” → use as default. Paneldeck never sets the default itself.",
        )
    }
}
