//! PDF-Reiter (#523) im Programm: Speichern (nur der Nutzer; immer ganze Datei, atomar; signierte PDFs nur als neue
//! Datei) und Beenden mit ungespeicherten PDFs (Hot Exit sichert PDFs nicht – also fragen).

use super::CloseAsk;
use crate::save_actions::SaveOrigin;
use std::path::PathBuf;

impl super::super::App {
    /// Ist das Dokument ein PDF-Reiter?
    pub(crate) fn pdf_doc(&self, id: u64) -> bool {
        self.ed.docs.get(&id).is_some_and(|d| d.pdf.is_some())
    }

    /// Datei schreiben und den Reiter auf den neuen Pfad setzen.
    fn pdf_write(&mut self, id: u64, path: PathBuf) -> Result<(), String> {
        let lang = self.settings.language;
        let d = self.ed.docs.get_mut(&id).ok_or_else(|| lang.t("Kein solches Dokument", "No such document").to_string())?;
        let t = d.pdf.as_deref_mut().ok_or_else(|| "no PDF".to_string())?;
        t.save_to(&path, lang)?;
        d.path = Some(path.clone());
        d.agent_edited = false;
        super::persist::push_recent(&mut self.ed.recent_files, &path.to_string_lossy());
        Ok(())
    }

    /// Ziel per Dialog wählen; signierte PDFs nie über das Original.
    fn pdf_pick_target(&mut self, id: u64) -> Option<PathBuf> {
        let lang = self.settings.language;
        let t = self.ed.docs.get(&id)?.pdf.as_deref()?;
        let stem = t.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "document".into());
        let name = if t.signed > 0 { format!("{stem}-{}.pdf", lang.t("bearbeitet", "edited")) } else { format!("{stem}.pdf") };
        let start = t.path.parent().map(|p| p.to_path_buf());
        let signed = t.signed > 0;
        let p = crate::platform::notify::save_any(start.as_deref(), &name)?;
        if signed && self.ed.docs.get(&id).and_then(|d| d.pdf.as_deref()).is_some_and(|t| t.is_own_path(&p)) {
            self.notify_text(lang.t("Signiertes PDF: bitte einen neuen Dateinamen wählen – das Original bleibt unverändert.", "Signed PDF: please choose a new file name – the original stays unchanged.").to_string());
            return None;
        }
        Some(p)
    }

    /// Strg+S bzw. *Speichern unter* für einen PDF-Reiter.
    pub(crate) fn pdf_cmd_save(&mut self, id: u64, as_new: bool) {
        let lang = self.settings.language;
        let Some(t) = self.ed.docs.get(&id).and_then(|d| d.pdf.as_deref()) else { return };
        let must_new = as_new || (t.signed > 0 && t.dirty());
        let own = t.path.clone();
        let target = if must_new {
            if !as_new {
                self.ed.set_hint(lang.t("Signiertes PDF: Änderungen werden als neue Datei gespeichert.", "Signed PDF: changes are saved as a new file.").to_string());
            }
            match self.pdf_pick_target(id) {
                Some(p) => p,
                None => return,
            }
        } else {
            own
        };
        match self.pdf_write(id, target.clone()) {
            Ok(()) => {
                let name = target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                self.ed.set_hint(format!("{name}: {}", lang.t("gespeichert", "saved")));
            }
            Err(e) => self.notify_text(e),
        }
    }

    /// Zweig für PDFs in `editor_save_with` (Schließen-Frage, *Alle speichern*, Dialog). `None` = kein PDF.
    pub(crate) fn pdf_save_with(&mut self, id: u64, path: Option<PathBuf>, origin: SaveOrigin) -> Option<Result<(), String>> {
        let lang = self.settings.language;
        let t = self.ed.docs.get(&id)?.pdf.as_deref()?;
        match origin {
            // Nur der Nutzer speichert PDFs (Entscheidung zu den Agenten-Rechten).
            SaveOrigin::Agent => return Some(Err(lang.t("Agenten speichern keine PDFs – das macht der Nutzer.", "Agents do not save PDFs – the user does.").to_string())),
            SaveOrigin::Autosave => return Some(Ok(())),
            _ => {}
        }
        let mut target = path.unwrap_or_else(|| t.path.clone());
        if t.signed > 0 && t.dirty() && t.is_own_path(&target) {
            match self.pdf_pick_target(id) {
                Some(p) => target = p,
                None => return Some(Err(lang.t("Nicht gespeichert.", "Not saved.").to_string())),
            }
        }
        Some(self.pdf_write(id, target))
    }

    /// Zustand eines offenen PDFs für Agenten (#523; lädt den Reiter bei Bedarf). `None` = kein PDF.
    pub(crate) fn editor_pdf_state(&mut self, id: u64) -> Option<crate::editor_svc::pdf_tools::PdfState> {
        self.editor_ensure_loaded(id);
        self.ed.docs.get(&id)?.pdf.as_deref().map(|t| t.agent_state())
    }

    /// Änderung eines Agenten an einem PDF (#523): ein Rückgängig-Schritt, ungespeichert, als „vom Agenten“ markiert
    /// (Hinweisleiste wie bei Text). Scheitert sie, bleibt der alte Stand.
    pub(crate) fn editor_pdf_apply(&mut self, id: u64, label: &str, edit: crate::editor_svc::pdf_tools::PdfEdit) -> Result<serde_json::Value, crate::pdf::PdfError> {
        let d = self.ed.docs.get_mut(&id).ok_or_else(|| crate::pdf::PdfError::NotFound("document".into()))?;
        let t = d.pdf.as_deref_mut().ok_or_else(|| crate::pdf::PdfError::NotFound("pdf".into()))?;
        let v = t.apply(label, edit)?;
        t.hint = Some(label.to_string());
        d.agent_edited = true;
        d.agent_note_dismissed = false;
        Ok(v)
    }

    /// Text-Lauf eines offenen PDFs für `pdf_read` (#523).
    pub(crate) fn editor_pdf_text_job(&mut self, id: u64) -> Option<crate::editor_svc::pdf_tools::TextJob> {
        self.ed.docs.get(&id)?.pdf.as_deref()?.text_job()
    }

    /// Beenden mit ungespeicherten PDFs: Schließen anhalten und für diese Reiter fragen (Speichern/Verwerfen); danach
    /// beendet der Nutzer erneut. Liefert true, wenn angehalten wurde.
    pub(in crate::app) fn pdf_quit_guard(&mut self, ctx: &eframe::egui::Context) -> bool {
        if self.ed.close_ask.is_some() {
            let dirty_open = self.ed.docs.values().any(|d| d.pdf.as_deref().is_some_and(|t| t.dirty()));
            if dirty_open {
                ctx.send_viewport_cmd(eframe::egui::ViewportCommand::CancelClose);
                return true;
            }
            return false;
        }
        let mut tabs: Vec<(u64, u64)> = Vec::new();
        for (id, d) in &self.ed.docs {
            if d.pdf.as_deref().is_some_and(|t| t.dirty())
                && let Some((g, _)) = self.ed.panes.tabs_of(*id).first()
            {
                tabs.push((*g, *id));
            }
        }
        if tabs.is_empty() {
            return false;
        }
        ctx.send_viewport_cmd(eframe::egui::ViewportCommand::CancelClose);
        if self.in_tray {
            self.from_tray(ctx);
        }
        self.set_mode(super::super::titlebar::Mode::Editor);
        let lang = self.settings.language;
        self.ed.set_hint(lang.t("Ungespeicherte PDFs: speichern oder verwerfen, dann Paneldeck erneut beenden.", "Unsaved PDFs: save or discard, then quit Paneldeck again.").to_string());
        let dir = self.dir.clone();
        self.ed.close_ask = Some(CloseAsk::new(tabs));
        self.editor_close_step(&dir);
        true
    }
}
