//! Dienste des Editor-Reiters (#54, 3.0.0), ohne egui und ohne App:
//!
//! * [`settings`]: *Einstellungen → Editor* (`settings.json` `editor`, öffentliches Datenformat, nur additiv).
//! * [`agent_path`]: welche Pfade ein Agent öffnen darf (lokal, nie Netzwerk-/UNC-Pfade oder Geräte).
//! * [`tools`]: die MCP-Werkzeuge `editor_list`, `editor_read`, `editor_open`, `editor_edit`, `editor_save` als reine
//!   Logik gegen die Schnittstelle [`tools::EditorHost`] (die Oberfläche setzt sie um, Tests mit einem Ersatz).
//! * [`format_job`]: ein Formatier-Lauf (JSON/XML, #381) im Hintergrund mit Fortschritt und Abbruch; liefert Änderungen
//!   als einen Rückgängig-Schritt (Menüleiste, Kürzel, Palette, MCP `format_file`).
//! * [`find`]: Suche in Dateien des geöffneten Ordners (Hintergrund-Thread, abbrechbar, gedeckelt; `.gitignore`).
//! * [`git_base`]: Stände einer Datei in git (HEAD, Index, Commits) für Vergleich und Änderungsmarken (#385, nur lokal).
//! * [`ai`]: KI-Inline-Vervollständigung (#397): Einstellungen `editor.ai`, Kontext kürzen, Vorschläge zuschneiden,
//!   ausgeschlossene Dateien (Muster und `.gitignore`).
//! * [`views`]: Einstellungen der Ansichten (Bild #522, Markdown #526).
//! * [`watch`]: Änderungen geöffneter Dateien auf der Platte erkennen (Abfrage von Größe/Zeitstempel im Hintergrund).
//!
//! Der Kern des Editors (Dokument, Bearbeiten, Speichern, Hot-Exit) liegt in `crate::editor`, die Oberfläche in `app`.

pub mod agent_path;
pub mod ai;
pub mod find;
pub mod find_replace;
pub mod format_job;
pub mod git_base;
pub mod pdf_tools;
pub mod settings;
pub mod tools;
pub mod views;
pub mod watch;
pub mod wsl_path;
pub mod wsl_tools;
