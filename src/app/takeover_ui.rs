//! Startdialog „Paneldeck-Daten an einem anderen Ort gefunden“ (#472). Erscheint genau beim ersten Start mit frischem
//! Datenordner (ohne Profil, `takeover::ASK` aus `main.rs`), wenn die Brotkrume oder die Standardorte einen anderen
//! Datenordner mit Daten kennen (portable Kopie, Linux/macOS, stilles Setup, `--data-dir`). Übernehmen heißt KOPIEREN:
//! `full_backup::Store::prepare_takeover` kopiert die Daten in den eigenen Datenordner (vorher wird dessen Inhalt
//! gesichert), danach startet Paneldeck neu und spielt die Kopie ein, bevor etwas geladen wird. Das Original bleibt.
//! *Nicht übernehmen* schließt; da der Datenordner danach nicht mehr frisch ist, fragt Paneldeck nicht wieder.

use super::*;
use crate::full_backup::{BackupInfo, Store};
use crate::takeover::Candidate;
use std::sync::mpsc::Receiver;

#[derive(Default)]
pub(super) struct TakeoverUi {
    started: bool,
    rx: Option<Receiver<Vec<Candidate>>>,
    cands: Vec<Candidate>,
    pick: usize,
    prep_rx: Option<Receiver<Result<Option<BackupInfo>, String>>>,
    error: Option<String>,
}

impl TakeoverUi {
    /// Dialog sichtbar (Terminals geben den Fokus ab).
    pub(super) fn open(&self) -> bool {
        !self.cands.is_empty()
    }
}

/// Zeile unter dem Pfad: letzte Änderung, Größe, Version (EN/DE).
pub(super) fn detail_line(c: &Candidate, time: &str, size: &str, lang: Lang) -> String {
    let mut parts = vec![format!("{} {time}", lang.t("Zuletzt geändert", "Last change")), size.to_string()];
    if !c.version.is_empty() {
        parts.push(format!("Paneldeck {}", c.version));
    }
    parts.join(" · ")
}

impl App {
    /// Pro Bild im Hauptfenster: beim ersten Mal suchen (im Hintergrund), dann ggf. fragen.
    pub(super) fn takeover_ui(&mut self, ctx: &egui::Context) {
        if !self.takeover.started {
            self.takeover.started = true;
            if crate::takeover::ASK.get().copied().unwrap_or(false) {
                let (tx, rx) = std::sync::mpsc::channel();
                let own = self.dir.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(crate::takeover::find_for(&own));
                });
                self.takeover.rx = Some(rx);
            }
        }
        if let Some(rx) = &self.takeover.rx {
            match rx.try_recv() {
                Ok(c) => {
                    self.takeover.cands = c;
                    self.takeover.pick = 0;
                    self.takeover.rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(200)),
                Err(_) => self.takeover.rx = None,
            }
        }
        // Nicht über dem Dialog „Daten nicht geladen“ (#470): der kommt zuerst.
        if self.takeover.cands.is_empty() || !self.data_issues.is_empty() {
            return;
        }
        let lang = self.settings.language;
        if let Some(rx) = &self.takeover.prep_rx {
            match rx.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(200)),
                Err(_) => self.takeover.prep_rx = None,
                Ok(Err(e)) => {
                    self.takeover.prep_rx = None;
                    self.takeover.error = Some(format!("{}: {e}", lang.t("Übernahme fehlgeschlagen – nichts geändert", "Taking over failed – nothing changed")));
                }
                Ok(Ok(_)) => {
                    self.takeover.prep_rx = None;
                    if let Err(e) = self.restart_for_restore() {
                        self.takeover.error = Some(format!(
                            "{}: {e}",
                            lang.t("Neustart fehlgeschlagen – bitte Paneldeck selbst neu starten, die Übernahme läuft dann beim Start", "Restart failed – please restart Paneldeck yourself, the takeover then runs at start")
                        ));
                    }
                }
            }
        }
        let working = self.takeover.prep_rx.is_some();
        let (mut go, mut close) = (false, false);
        let rows: Vec<(String, String)> = self
            .takeover
            .cands
            .iter()
            .map(|c| {
                let time = c.modified.map(|t| self.fmt_time(chrono::DateTime::<chrono::Local>::from(t).naive_local())).unwrap_or_else(|| "–".into());
                (c.path.display().to_string(), detail_line(c, &time, &Self::fmt_size(c.size), lang))
            })
            .collect();
        crate::style::modal(egui::Id::new("takeover_dialog")).show(ctx, |ui| {
            ui.set_width(600.0);
            ui.label(RichText::new(lang.t("Paneldeck-Daten an einem anderen Ort gefunden", "Paneldeck data found in another place")).heading());
            ui.add_space(6.0);
            ui.label(lang.t(
                "Dieser Datenordner ist neu. Paneldeck hat Daten einer früheren Installation oder eines anderen Ordners gefunden. Übernehmen heißt kopieren: Das Original bleibt unverändert.",
                "This data folder is new. Paneldeck found data from an earlier installation or another folder. Taking over means copying: the original stays unchanged.",
            ));
            ui.add_space(8.0);
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for (i, (path, detail)) in rows.iter().enumerate() {
                    ui.add_enabled_ui(!working, |ui| {
                        ui.radio_value(&mut self.takeover.pick, i, RichText::new(path).monospace());
                    });
                    ui.indent(("takeover_row", i), |ui| {
                        ui.label(RichText::new(detail).small().color(style::dim(ui)));
                    });
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new(format!("{} {}", lang.t("Ziel:", "Target:"), self.dir.display())).small().color(style::dim(ui)));
            ui.label(RichText::new(lang.t(
                "Paneldeck sichert zuerst den aktuellen Stand dieses Ordners, kopiert dann die Daten und startet neu.",
                "Paneldeck first backs up the current state of this folder, then copies the data and restarts.",
            )).small().color(style::dim(ui)));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(!working, egui::Button::new(lang.t("Übernehmen (kopieren) und neu starten", "Take over (copy) and restart"))).clicked() {
                    go = true;
                }
                if ui.add_enabled(!working, egui::Button::new(lang.t("Nicht übernehmen", "Do not take over"))).clicked() {
                    close = true;
                }
                if working {
                    ui.spinner();
                    ui.label(RichText::new(lang.t("Daten werden kopiert …", "Copying data …")).small());
                }
            });
            if let Some(e) = &self.takeover.error {
                ui.colored_label(Color32::LIGHT_RED, e);
            }
        });
        if go {
            let mut cfg = self.settings.data_backup.clone();
            cfg.sanitize();
            match (Store::for_app(&self.dir, &cfg), self.takeover.cands.get(self.takeover.pick).map(|c| c.path.clone())) {
                (Some(st), Some(src)) => {
                    // Den aktuellen Stand auf die Platte (er wird vor dem Ersetzen gesichert).
                    self.save_all();
                    self.takeover.error = None;
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(st.prepare_takeover(&src));
                    });
                    self.takeover.prep_rx = Some(rx);
                }
                _ => self.takeover.error = Some(lang.t("Kein Sicherungsordner bestimmbar.", "No backup folder could be determined.").into()),
            }
        }
        if close && !working {
            self.takeover.cands.clear();
            self.takeover.error = None;
            self.want_focus = Some(self.focused);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_line_in_both_languages() {
        let c = Candidate { path: "x".into(), version: "3.4.1".into(), modified: None, size: 0 };
        assert_eq!(detail_line(&c, "2026-12-01 10:00", "3 KB", Lang::En), "Last change 2026-12-01 10:00 · 3 KB · Paneldeck 3.4.1");
        let c = Candidate { version: String::new(), ..c };
        assert_eq!(detail_line(&c, "01.12.2026 10:00", "3 KB", Lang::De), "Zuletzt geändert 01.12.2026 10:00 · 3 KB");
    }
}
