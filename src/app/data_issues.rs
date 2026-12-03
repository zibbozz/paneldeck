//! Startdialog „Daten nicht geladen“ (#470): zeigt jede Datendatei, die sich beim Start nicht laden ließ (`datafile`),
//! mit Grund und Ablageort des Originals. Knöpfe: *Letzte Sicherung wiederherstellen …* (öffnet *Einstellungen → Daten &
//! Sicherung → Wiederherstellen*), *Ordner öffnen* (Datenordner), *Mit Standard weiter* (schließt). Der Dialog schließt
//! nur über die Knöpfe (nicht über Esc oder einen Klick daneben), damit die Meldung nicht versehentlich verschwindet.
//! Kommen später neue Meldungen dazu (z. B. eine beim Aufräumen unlesbare Datei), erscheint er erneut.

use super::*;
use crate::datafile::Problem;

impl App {
    pub(super) fn data_issues_ui(&mut self, ctx: &egui::Context) {
        if crate::datafile::has_new() {
            self.data_issues.extend(crate::datafile::take_new());
        }
        if self.data_issues.is_empty() {
            return;
        }
        let lang = self.settings.language;
        let (mut restore, mut open_dir, mut close) = (false, false, false);
        crate::style::modal(egui::Id::new("data_issues")).show(ctx, |ui| {
            ui.set_width(580.0);
            ui.label(RichText::new(lang.t("Daten konnten nicht geladen werden", "Data could not be loaded")).heading());
            ui.add_space(6.0);
            ui.label(lang.t(
                "Paneldeck hat beim Start Dateien gefunden, die es nicht lesen konnte. Nichts wurde überschrieben: Die Originale liegen unverändert im Datenordner.",
                "Paneldeck found files at start that it could not read. Nothing was overwritten: the originals are unchanged in the data folder.",
            ));
            ui.add_space(8.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (i, p) in self.data_issues.iter().enumerate() {
                    if i > 0 {
                        ui.separator();
                    }
                    problem_row(ui, p, lang);
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .button(lang.t("Letzte Sicherung wiederherstellen …", "Restore last backup …"))
                    .on_hover_text(lang.t("Öffnet Einstellungen → Daten & Sicherung → Wiederherstellen.", "Opens Settings → Data & backup → Restore."))
                    .clicked()
                {
                    restore = true;
                }
                if crate::platform::open::FILE_MANAGER && ui.button(lang.t("Ordner öffnen", "Open folder")).clicked() {
                    open_dir = true;
                }
                let cont = ui.button(lang.t("Mit Standard weiter", "Continue with defaults"));
                if !ui.memory(|m| m.focused().is_some()) {
                    cont.request_focus();
                }
                if cont.clicked() {
                    close = true;
                }
            });
        });
        if open_dir {
            crate::platform::open::folder(&self.dir);
        }
        if restore {
            self.data_issues.clear();
            // Öffnet die Seite und liest die Liste der Komplett-Sicherungen neu ein.
            self.open_full_restore();
        } else if close {
            self.data_issues.clear();
            self.want_focus = Some(self.focused);
        }
    }
}

/// Eine Datei: Name, Grund, was mit dem Original geschah.
fn problem_row(ui: &mut Ui, p: &Problem, lang: Lang) {
    ui.label(RichText::new(p.file_name()).strong().monospace());
    ui.add(egui::Label::new(p.reason.text(lang)).wrap());
    let outcome = p.outcome(lang);
    if !outcome.is_empty() {
        ui.add(egui::Label::new(RichText::new(outcome).color(crate::style::dim(ui))).wrap());
    }
}
