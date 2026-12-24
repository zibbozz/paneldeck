//! Fenster „Prozess-Vorlagen“ (#461, 3.14.0): Vorlagen umbenennen, für Agenten freigeben, daraus einen Prozess anlegen,
//! löschen. Datenformat: `crate::proc_templates`.

use super::*;
use crate::proc_templates as tpl;
use crate::procs;

/// Offenes Fenster.
#[derive(Default)]
pub(super) struct TplWindow {
    /// Bearbeitete Namen (Zeile → Text), bis das Feld den Fokus verliert.
    names: HashMap<usize, String>,
    /// Zeile, deren Löschen bestätigt werden muss.
    confirm: Option<usize>,
}

impl App {
    /// Kontextmenü „Als Vorlage speichern“: Vorlage anlegen und das Fenster zeigen.
    pub(super) fn proc_template_save(&mut self, d: &procs::ProcDef) {
        let mut list = tpl::list(&self.procs.meta);
        let taken: Vec<procs::ProcDef> = list.iter().map(|t| procs::ProcDef::new(0, &t.name, "")).collect();
        list.push(tpl::of(d, &procs::unique_name(&d.name, &taken)));
        tpl::put(&mut self.procs.meta, &list);
        self.procs_save();
        self.procs.templates = Some(TplWindow::default());
    }

    pub(super) fn proc_templates_ui(&mut self, ctx: &egui::Context) {
        let Some(mut w) = self.procs.templates.take() else { return };
        let lang = self.settings.language;
        let mut list = tpl::list(&self.procs.meta);
        let (mut close, mut changed) = (ctx.input(|i| i.key_pressed(Key::Escape)), false);
        let (mut remove, mut create) = (None, None);
        style::movable(ctx, Id::new("proc_templates"), egui::Window::new(lang.t("Prozess-Vorlagen", "Process templates"))).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.label(
                RichText::new(lang.t(
                    "Mit dem Häkchen „Für Agenten“ dürfen Agenten ab der Stufe Steuern aus der Vorlage einen Prozess anlegen und starten. Befehl, Ordner, Shell und Variablen legt immer die Vorlage fest.",
                    "With “For agents” ticked, agents from the level Control on may create and start a process from the template. The template always decides the command, folder, shell and variables.",
                ))
                .small()
                .color(style::dim(ui)),
            );
            ui.add_space(S2);
            if list.is_empty() {
                ui.label(lang.t("Noch keine Vorlagen. Rechtsklick auf einen Prozess → „Als Vorlage speichern“.", "No templates yet. Right-click a process → “Save as template”."));
            }
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                for i in 0..list.len() {
                    ui.push_id(i, |ui| {
                        ui.horizontal(|ui| {
                            let name = w.names.entry(i).or_insert_with(|| list[i].name.clone());
                            let r = ui.add(egui::TextEdit::singleline(name).desired_width(170.0));
                            if r.lost_focus() {
                                let n = w.names.remove(&i).unwrap_or_default();
                                let free = !list.iter().enumerate().any(|(j, t)| j != i && tpl::find(std::slice::from_ref(t), &n).is_some());
                                if !n.trim().is_empty() && free && n.trim() != list[i].name {
                                    list[i].name = n.trim().to_string();
                                    changed = true;
                                }
                            }
                            changed |= ui.checkbox(&mut list[i].for_agents, lang.t("Für Agenten", "For agents")).changed();
                            if ui.button(lang.t("Prozess anlegen", "Create process")).clicked() {
                                create = Some(i);
                            }
                            let ask = w.confirm == Some(i);
                            let label = if ask { lang.t("Wirklich löschen?", "Really delete?") } else { lang.t("Löschen …", "Delete …") };
                            if ui.button(RichText::new(label).color(style::danger_soft())).clicked() {
                                if ask {
                                    remove = Some(i);
                                } else {
                                    w.confirm = Some(i);
                                }
                            }
                        });
                        ui.add(egui::Label::new(RichText::new(&list[i].process.command).small().monospace().color(style::dim(ui))).truncate());
                        ui.add_space(S1);
                    });
                }
            });
            ui.add_space(S1);
            if ui.button(lang.t("Schließen", "Close")).clicked() {
                close = true;
            }
        });
        if let Some(i) = create {
            let id = procs::take_id(&self.procs.defs, &mut self.procs.meta);
            let name = procs::unique_name(&list[i].name, &self.procs.defs);
            self.procs.defs.push(tpl::instance(&list[i], id, &name, self.active_project));
            self.procs_save();
        }
        if let Some(i) = remove {
            list.remove(i);
            w = TplWindow::default();
            changed = true;
        }
        if changed {
            tpl::put(&mut self.procs.meta, &list);
            self.procs_save();
        }
        if !close {
            self.procs.templates = Some(w);
        }
    }
}
