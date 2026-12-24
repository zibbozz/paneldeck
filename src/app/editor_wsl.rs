//! WSL-Dateien im Editor für Agenten (#462): Verbindung zwischen `editor_svc::wsl_tools` (Regeln) und den Dokumenten des
//! Editors. Laden und Schreiben laufen im Hintergrund (#392); gewartet wird in `app/mcp/wave3.rs`.

use super::editor_services::BridgeHost;
use super::App;
use crate::editor_svc::wsl_path::Target;
use crate::editor_svc::{tools, wsl_tools};
use serde_json::Value;
use std::path::Path;

type E = (String, String);

impl App {
    /// Geht `editor_open` bzw. `editor_save` in eine Distribution? Prüft Schalter und gesperrte Ordner.
    pub(super) fn editor_wsl_plan(&mut self, args: &Value, hidden: &[String], save: bool) -> Result<Option<Target>, E> {
        let settings = self.settings.editor.clone();
        let host = BridgeHost { app: self, hidden: hidden.to_vec(), window: 0 };
        if save { wsl_tools::save_plan(&host, &settings, args) } else { wsl_tools::open_plan(&host, &settings, args) }
    }

    /// Dokument eines `editor_save`-Aufrufs.
    pub(super) fn editor_wsl_doc(&mut self, args: &Value, hidden: &[String]) -> Result<u64, E> {
        use tools::EditorHost;
        let host = BridgeHost { app: self, hidden: hidden.to_vec(), window: 0 };
        tools::resolve(&host.docs(), args).map(|d| d.id)
    }

    pub(super) fn editor_wsl_open(&mut self, args: &Value, hidden: Vec<String>, window: u64, checked: &Target) -> Result<Value, E> {
        let settings = self.settings.editor.clone();
        let mut host = BridgeHost { app: self, hidden, window };
        wsl_tools::open_finish(&mut host, &settings, args, checked)
    }

    pub(super) fn editor_wsl_save(&mut self, args: &Value, hidden: Vec<String>, planned: &Target, checked: &Target) -> Result<Value, E> {
        let settings = self.settings.editor.clone();
        // Nur für diesen geprüften Aufruf; jeder andere Weg eines Agenten bleibt in `editor_save_with` gesperrt.
        self.agent_wsl_save = true;
        let r = {
            let mut host = BridgeHost { app: self, hidden, window: 0 };
            wsl_tools::save_finish(&mut host, &settings, args, planned, checked)
        };
        self.agent_wsl_save = false;
        r
    }

    /// Antwort von `editor_open`, sobald die Datei geladen ist.
    pub(super) fn editor_opened_reply(&mut self, doc: u64, already: bool, hidden: Vec<String>) -> Result<Value, E> {
        let host = BridgeHost { app: self, hidden, window: 0 };
        tools::opened(&host, doc, already)
    }

    /// Geladen? `None` = nicht mehr offen, `Err` = Laden gescheitert.
    pub(super) fn editor_load_state(&mut self, doc: u64) -> Option<Result<bool, String>> {
        self.editor_ensure_loaded(doc);
        let d = self.ed.docs.get(&doc)?;
        Some(match &d.load_error {
            Some(e) => Err(e.clone()),
            None => Ok(!d.is_loading() && (d.doc.is_some() || d.pdf.is_some())),
        })
    }

    /// Schreibt der Editor das Dokument gerade im Hintergrund?
    pub(super) fn editor_disk_busy(&self, doc: u64) -> bool {
        self.ed.docs.get(&doc).is_some_and(|d| d.disk_busy())
    }

    /// Geprüfte WSL-Datei in einem Reiter öffnen, ohne die Platte im UI-Thread anzufassen (wie `editor_open`).
    pub(super) fn editor_open_wsl_agent(&mut self, path: &Path, show: Option<u64>) -> u64 {
        let known = self.ed.doc_for_path(path).is_some();
        self.ed.agent_opening = true;
        let id = self.ed.open_path(path, false);
        self.ed.agent_opening = false;
        let owner = self.editor_agent_owner();
        let prefs = self.editor_prefs();
        if let Some(d) = self.ed.docs.get_mut(&id) {
            d.ensure_loaded(&prefs);
            if !known {
                d.opened_by_agent = true;
                d.agent_owner = owner;
            }
        }
        if let Some(w) = show {
            self.set_mode_in(w, super::titlebar::Mode::Editor);
        }
        id
    }
}
