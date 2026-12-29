//! Komplett-Sicherung in der Oberfläche (#468/#471): Hintergrund-Faden starten und mit den Einstellungen abgleichen,
//! Block *Komplett-Sicherung* auf *Einstellungen → Daten & Sicherung → Sicherung*, Liste mit *Wiederherstellen …* und
//! *Ordner öffnen* auf *… → Wiederherstellen*, Rückfrage und Neustart. Die Arbeit selbst macht `crate::full_backup`.
//!
//! Andere Stellen (z. B. der Startdialog „Daten unlesbar“, #470) öffnen die Liste mit [`App::open_full_restore`].

use super::*;
use crate::full_backup::{self, BackupInfo, DataBackupSettings, Store};
use std::sync::mpsc::Receiver;

#[derive(Default)]
pub(super) struct FullBackupUi {
    sched: Option<full_backup::Scheduler>,
    /// Einstellungen, mit denen der Faden zuletzt abgeglichen wurde.
    seen: Option<DataBackupSettings>,
    store: Option<Store>,
    list: Option<Vec<BackupInfo>>,
    list_rx: Option<Receiver<Vec<BackupInfo>>>,
    msg: Option<String>,
    /// Offene Rückfrage „Wiederherstellen?“.
    pub(super) confirm: Option<BackupInfo>,
    /// Sicherung des aktuellen Stands läuft (danach Neustart).
    prep_rx: Option<Receiver<Result<BackupInfo, String>>>,
    error: Option<String>,
}

impl App {
    /// *Einstellungen → Daten & Sicherung → Wiederherstellen* öffnen (Liste der Komplett-Sicherungen oben).
    pub(super) fn open_full_restore(&mut self) {
        self.fullbk.list = None;
        self.open_settings(super::settings_nav::Page::DataRestore);
    }

    /// Pro Bild (Hauptdurchlauf): Faden starten bzw. Einstellungen weitergeben, Ergebnisse abholen, nach der Sicherung vor
    /// einer Wiederherstellung neu starten.
    pub(super) fn full_backup_tick(&mut self, ctx: &egui::Context) {
        let lang = self.settings.language;
        if self.fullbk.seen.as_ref() != Some(&self.settings.data_backup) {
            let mut cfg = self.settings.data_backup.clone();
            cfg.sanitize();
            self.fullbk.seen = Some(self.settings.data_backup.clone());
            let store = Store::for_app(&self.dir, &cfg);
            if store != self.fullbk.store {
                self.fullbk.list = None;
            }
            self.fullbk.store = store.clone();
            match (store, &self.fullbk.sched) {
                (Some(st), Some(s)) => s.set(st, cfg),
                (Some(st), None) => self.fullbk.sched = Some(full_backup::Scheduler::start(st, cfg)),
                (None, _) => self.fullbk.sched = None,
            }
        }
        while let Some(ev) = self.fullbk.sched.as_ref().and_then(|s| s.try_recv()) {
            self.fullbk.list = None;
            self.fullbk.msg = Some(match ev {
                full_backup::Event::Created(b) => format!("{} {}", lang.t("Komplett-Sicherung angelegt:", "Full backup created:"), b.name()),
                full_backup::Event::Failed(e) => format!("{}: {e}", lang.t("Komplett-Sicherung fehlgeschlagen", "Full backup failed")),
            });
        }
        if let Some(rx) = &self.fullbk.list_rx {
            match rx.try_recv() {
                Ok(l) => {
                    self.fullbk.list = Some(l);
                    self.fullbk.list_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(200)),
                Err(_) => self.fullbk.list_rx = None,
            }
        }
        let Some(rx) = &self.fullbk.prep_rx else { return };
        match rx.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(200)),
            Err(_) => self.fullbk.prep_rx = None,
            Ok(Err(e)) => {
                self.fullbk.prep_rx = None;
                self.fullbk.error = Some(format!("{}: {e}", lang.t("Sicherung des aktuellen Stands fehlgeschlagen – nichts geändert", "Backing up the current state failed – nothing changed")));
            }
            Ok(Ok(_)) => {
                self.fullbk.prep_rx = None;
                // Der Marker steht; die Wiederherstellung läuft beim nächsten Start vor allem anderen.
                if let Err(e) = self.restart_for_restore() {
                    self.fullbk.error = Some(format!(
                        "{}: {e}",
                        lang.t("Neustart fehlgeschlagen – bitte Paneldeck selbst neu starten, die Wiederherstellung läuft dann beim Start", "Restart failed – please restart Paneldeck yourself, the restore then runs at start")
                    ));
                }
            }
        }
    }

    /// Nach einem gesetzten Marker (Wiederherstellung, Übernahme #472) neu starten: kehrt nur im Fehlerfall zurück.
    pub(super) fn restart_for_restore(&mut self) -> Result<(), String> {
        update::install::spawn_restart(&self.exe, false)?;
        crate::platform::chrome::shutdown();
        self.tray = None;
        std::process::exit(0);
    }

    /// Block *Komplett-Sicherung* auf *Einstellungen → Daten & Sicherung → Sicherung*.
    pub(super) fn full_backup_settings(&mut self, ui: &mut Ui, cx: &super::settings_items::RowCx) {
        use super::settings_items::{block, note};
        let lang = cx.lang;
        let top = ui.cursor().min.y;
        let root = full_backup::root_for(&self.settings.data_backup);
        let folder = self.fullbk.store.as_ref().map(Store::folder);
        let busy = self.fullbk.sched.as_ref().is_some_and(|s| s.busy());
        let mut changed = false;
        block(ui, cx, "full_backup", true, |ui| {
            let s = &mut self.settings.data_backup;
            changed |= ui.checkbox(&mut s.enabled, lang.t("Automatisch sichern", "Back up automatically")).changed();
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("Abstand", "Interval"));
                changed |= ui.add_enabled(s.enabled, egui::DragValue::new(&mut s.interval_hours).range(full_backup::INTERVAL_RANGE.0..=full_backup::INTERVAL_RANGE.1).suffix(" h")).changed();
                ui.add_space(S2);
                ui.label(lang.t("Behalten", "Keep"));
                changed |= ui.add(egui::DragValue::new(&mut s.keep).range(full_backup::KEEP_RANGE.0..=full_backup::KEEP_RANGE.1)).changed();
            });
            let dim = style::dim(ui);
            let shown = folder.clone().or(root.clone()).map(|p| p.display().to_string()).unwrap_or_else(|| lang.t("(kein Ordner)", "(no folder)").into());
            ui.label(RichText::new(shown).small().color(dim));
            ui.horizontal_wrapped(|ui| {
                if ui.button(lang.t("Ordner wählen …", "Choose folder …")).clicked() {
                    if let Some(p) = notify::pick_folder(&root.as_ref().map(|r| r.display().to_string()).unwrap_or_default()) {
                        s.dir = p;
                        changed = true;
                    }
                }
                if ui.add_enabled(!s.dir.is_empty(), egui::Button::new(lang.t("Standardordner", "Default folder"))).clicked() {
                    s.dir.clear();
                    changed = true;
                }
                if ui.add_enabled(folder.is_some(), egui::Button::new(lang.t("Ordner öffnen", "Open folder"))).clicked() {
                    if let Some(f) = &folder {
                        let _ = std::fs::create_dir_all(f);
                        crate::platform::open::folder(f);
                    }
                }
                let btn = ui.add_enabled(!busy && self.fullbk.sched.is_some(), egui::Button::new(lang.t("Jetzt sichern", "Back up now")));
                if btn.clicked() {
                    if let Some(s) = &self.fullbk.sched {
                        s.back_up_now();
                    }
                }
                if busy {
                    ui.spinner();
                }
            });
        });
        if changed {
            self.settings.data_backup.sanitize();
        }
        if let Some(m) = &self.fullbk.msg {
            note(ui, cx, m);
        }
        tutorial::spot_since(ui, Spot::DataFullBackup, top);
    }

    /// Liste der Komplett-Sicherungen auf *Einstellungen → Daten & Sicherung → Wiederherstellen*.
    pub(super) fn full_backup_list(&mut self, ui: &mut Ui, cx: &super::settings_items::RowCx) {
        let lang = cx.lang;
        let top = ui.cursor().min.y;
        if self.fullbk.list.is_none() && self.fullbk.list_rx.is_none() {
            if let Some(st) = &self.fullbk.store {
                self.fullbk.list_rx = Some(full_backup::list_async(st.clone()));
            }
        }
        let list = self.fullbk.list.clone();
        let mut ask = None;
        let mut refresh = false;
        super::settings_items::block(ui, cx, "full_backups_list", true, |ui| {
            let dim = style::dim(ui);
            match &list {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(lang.t("Sicherungen werden gelesen …", "Reading backups …")).small().color(dim));
                    });
                }
                Some(l) if l.is_empty() => {
                    ui.label(RichText::new(lang.t("Noch keine Komplett-Sicherungen.", "No full backups yet.")).small().color(dim));
                }
                Some(l) => {
                    egui::ScrollArea::vertical().max_height(260.0).id_salt("full_backups").show(ui, |ui| {
                        egui::Grid::new("full_backups_grid").num_columns(5).spacing([S3, S1]).show(ui, |ui| {
                            for b in l {
                                ui.label(self.fmt_time(b.time));
                                ui.label(RichText::new(b.kind.label(lang)).small().color(dim));
                                let ver = b.version.as_ref().map(|v| format!("v{v}")).unwrap_or_else(|| "–".into());
                                ui.label(RichText::new(ver).small().color(dim));
                                ui.label(RichText::new(Self::fmt_size(b.size)).small().color(dim));
                                ui.horizontal(|ui| {
                                    if ui.small_button(lang.t("Wiederherstellen …", "Restore …")).clicked() {
                                        ask = Some(b.clone());
                                    }
                                    if ui.small_button(lang.t("Ordner öffnen", "Open folder")).on_hover_text(b.path.display().to_string()).clicked() {
                                        crate::platform::open::folder(&b.path);
                                    }
                                });
                                ui.end_row();
                            }
                        });
                    });
                }
            }
            refresh = ui.small_button(lang.t("Aktualisieren", "Refresh")).clicked();
        });
        if refresh {
            self.fullbk.list = None;
        }
        tutorial::spot_since(ui, Spot::DataFullRestore, top);
        if let Some(b) = ask {
            self.fullbk.confirm = Some(b);
            self.fullbk.error = None;
        }
    }

    /// Rückfrage „Komplett-Sicherung wiederherstellen“ (gezeichnet dort, wo auch die Rückfrage der Datenbank erscheint).
    pub(super) fn full_restore_dialog(&mut self, ctx: &egui::Context) {
        let Some(b) = self.fullbk.confirm.clone() else { return };
        let lang = self.settings.language;
        let working = self.fullbk.prep_rx.is_some();
        let (mut go, mut close) = (false, false);
        style::movable(ctx, Id::new("full_restore_dialog"), egui::Window::new(lang.t("Komplett-Sicherung wiederherstellen", "Restore full backup")))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.label(RichText::new(format!("{} · {}", self.fmt_time(b.time), b.kind.label(lang))).strong());
                ui.label(RichText::new(b.path.display().to_string()).small().color(style::dim(ui)));
                ui.add_space(S2);
                ui.label(lang.t(
                    "Zuerst wird der aktuelle Stand gesichert („Vor Wiederherstellung“). Dann startet Paneldeck neu und ersetzt den Inhalt des Datenordners durch diese Sicherung, bevor etwas geladen wird. backups/, profiles/ und andere laufende Instanzen bleiben unberührt. Programme in Terminals enden dabei sofort.",
                    "The current state is backed up first (“Before restore”). Paneldeck then restarts and replaces the content of the data folder with this backup before anything is loaded. backups/, profiles/ and other running instances stay untouched. Programs running in terminals end at once.",
                ));
                ui.add_space(S2);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!working, egui::Button::new(lang.t("Wiederherstellen und neu starten", "Restore and restart"))).clicked() {
                        go = true;
                    }
                    if ui.add_enabled(!working, egui::Button::new(lang.t("Abbrechen", "Cancel"))).clicked() {
                        close = true;
                    }
                    if working {
                        ui.spinner();
                        ui.label(RichText::new(lang.t("Aktueller Stand wird gesichert …", "Backing up the current state …")).small());
                    }
                });
                if let Some(e) = &self.fullbk.error {
                    ui.colored_label(Color32::LIGHT_RED, e);
                }
            });
        if go {
            match self.fullbk.store.clone() {
                Some(st) => {
                    // Den neuesten Stand auf die Platte, dann im Hintergrund sichern und vormerken.
                    self.save_all();
                    self.fullbk.error = None;
                    let (tx, rx) = std::sync::mpsc::channel();
                    let target = b.path.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(st.prepare_restore(&target));
                    });
                    self.fullbk.prep_rx = Some(rx);
                }
                None => self.fullbk.error = Some(lang.t("Kein Sicherungsordner bestimmbar.", "No backup folder could be determined.").into()),
            }
        }
        if !working && (close || ctx.input(|i| i.key_pressed(Key::Escape))) {
            self.fullbk.confirm = None;
            self.fullbk.error = None;
        }
    }
}

