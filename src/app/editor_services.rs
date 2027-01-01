//! Dienste des Editor-Reiters in der App (#54): die Seiten *Einstellungen → Editor* (und *Agenten › Editor*), der Schalter
//! für den Explorer-Eintrag unter *Einstellungen → Allgemein → Windows-Integration*, die MCP-Werkzeuge `editor_*` (Ausführung im Hauptdurchlauf), das Beobachten offener
//! Dateien auf der Platte und die Warteschlange für `--edit`.
//!
//! Die eigentliche Logik steht ohne egui in `crate::editor_svc`. Die Verbindung zum Editor (Dokumente, Tabs) läuft
//! über die Schnittstelle `editor_svc::tools::EditorHost` und die kleinen Brücken-Funktionen am Ende dieser Datei
//! (Abschnitt „Brücke zum Editor“), die die Oberfläche des Editors bedient.

use super::*;
use super::settings_items::{block, link, note, srow, srow_hint, RowCx};
use super::settings_nav::Page;
use crate::editor_svc::settings::EditorSettings;
use crate::editor_svc::tools::{self, DocInfo, EditorHost, TextEdit};
use crate::editor_svc::watch::{DiskEvent, DiskWatch};
use crate::editor_svc::find;
use crate::links::ClickFrom;
use serde_json::Value;
use std::path::Path;

/// Zustand der Editor-Dienste in der App.
pub(super) struct EditorServices {
    /// Änderungen offener Dateien auf der Platte.
    pub watch: DiskWatch,
    /// Suche in Dateien (Modell des Ergebnis-Panels).
    pub find: find::Results,
    /// Dateien, die im Editor geöffnet werden sollen (`--edit` beim Start und von einer zweiten Instanz).
    /// Dazu: Das Fenster, das die Datei zeigt, nach vorn holen (Aufruf aus einem anderen Programm, nicht beim Start)?
    pub open_queue: Vec<(PathBuf, bool)>,
    /// Text des Feldes „Ausschlussmuster“, solange der Tab offen ist (gespeichert wird bereinigt).
    pub(super) excludes_buf: Option<String>,
    /// Zeilen der eigenen Sprach-Zuordnungen (Muster, Sprache), solange sie bearbeitet werden (#312).
    map_buf: Option<Vec<(String, String)>>,
    /// Fenster „In Dateien suchen“ offen und seine Eingaben.
    pub search_open: bool,
    pub search: super::editor_search_ui::SearchInput,
}

impl Default for EditorServices {
    fn default() -> Self {
        EditorServices { watch: DiskWatch::new(), find: find::Results::default(), open_queue: Vec::new(), excludes_buf: None, map_buf: None, search_open: false, search: Default::default() }
    }
}

impl EditorServices {
    /// Zwischenstand der eigenen Sprachzuordnungen verwerfen (Zurücksetzen).
    pub(super) fn reset_map_buf(&mut self) {
        self.map_buf = None;
    }

    /// Beim Start: `--edit <datei>` vormerken.
    pub fn from_cli() -> EditorServices {
        let mut s = EditorServices::default();
        if let Some(f) = &crate::cli::get().edit {
            s.open_queue.push((PathBuf::from(f), false));
        }
        s
    }
}

/// Zeilen der eigenen Sprach-Zuordnungen bereinigt als Einstellung (leere/ungültige Muster fallen weg; bei doppelten
/// Mustern gilt die letzte Zeile).
fn clean_map(rows: &[(String, String)]) -> std::collections::BTreeMap<String, String> {
    use crate::editor_svc::settings::{clean_id, clean_pattern};
    rows.iter().filter_map(|(p, l)| Some((clean_pattern(p)?, clean_id(l)?))).collect()
}

/// Schriftfamilie des Editors für egui (`FontFamily::Name("editor")`); immer vorhanden.
pub(super) const EDITOR_FAMILY: &str = "editor";

/// Familie „editor“ in die Schriften eintragen: leer oder gleich der Terminalschrift = die Liste der Terminalschrift;
/// sonst die gewählte Schrift (eingebaut oder installiert) vor den übrigen Festbreitenschriften.
pub(super) fn add_editor_family(fonts: &mut egui::FontDefinitions, choice: &str, terminal: &str) {
    let mut list = fonts.families.get(&egui::FontFamily::Monospace).cloned().unwrap_or_default();
    let key = match choice {
        "" => None,
        c if c == terminal => None,
        "Cascadia Mono" => fonts.font_data.keys().find(|k| k.to_lowercase().contains("cascadia")).cloned(),
        "Hack" => Some("Hack".to_string()).filter(|k| fonts.font_data.contains_key(k)),
        other => crate::sysfonts::load(other, false, false).filter(crate::sysfonts::is_monospace).map(|d| {
            fonts.font_data.insert("editor-regular".to_owned(), std::sync::Arc::new(egui::FontData { font: d.bytes.into(), index: d.index, tweak: Default::default() }));
            "editor-regular".to_string()
        }),
    };
    if let Some(k) = key {
        list.retain(|n| n != &k);
        list.insert(0, k);
    }
    fonts.families.insert(egui::FontFamily::Name(EDITOR_FAMILY.into()), list);
}

impl App {
    /// Je Bild (Hauptfenster): `--edit`-Warteschlange abarbeiten, offene Dateien auf Änderungen prüfen, Suche weiterführen.
    pub(super) fn poll_editor_services(&mut self, ctx: &egui::Context) {
        // Schalter für die Werkzeugliste der Chats (wie `mcp::LEVEL`).
        crate::editor_svc::settings::publish(&self.settings.editor, self.editor_probe().docs > 0);
        if self.wins.cur != 0 {
            return;
        }
        for (path, front) in std::mem::take(&mut self.editor_svc.open_queue) {
            // Kein angeklicktes Fenster: vom Hauptfenster aus (#574).
            let from = ClickFrom { window: 0, front };
            // Linux-Pfad beim Programmstart (`--edit /home/u/x`): in der WSL-Standard-Distribution (#392).
            let path = match self.cli_path(&path.to_string_lossy(), None) {
                Ok(p) => PathBuf::from(p),
                Err(e) => {
                    if front {
                        self.from_tray(ctx);
                    }
                    self.notify_text(format!("{} {}: {}", state::t("Datei ließ sich nicht im Editor öffnen:", "Could not open the file in the editor:"), path.display(), e.message(self.settings.language)));
                    continue;
                }
            };
            // WSL-Dateien laden im Hintergrund (#392), lokale wie bisher.
            let r = if crate::wsl::is_wsl_unc(&path.to_string_lossy()) { self.editor_open_user(ctx, &path, None, from).map(|_| ()) } else { self.editor_bridge_open(ctx, &path, from) };
            if let Err(e) = r {
                if front {
                    self.from_tray(ctx);
                }
                self.notify_text(format!("{} {}: {e}", state::t("Datei ließ sich nicht im Editor öffnen:", "Could not open the file in the editor:"), path.display()));
            }
        }
        // Strg+Klick auf einen Pfad im Terminal (#392): Textdatei im Editor an der Zeile.
        for crate::links::EditorRequest { path, line, from } in crate::links::take_editor_requests() {
            if let Err(e) = self.editor_open_user(ctx, Path::new(&path), line, from) {
                self.notify_text(format!("{} {path}: {e}", state::t("Datei ließ sich nicht im Editor öffnen:", "Could not open the file in the editor:")));
            }
        }
        self.ed.apply_pending_goto();
        if self.ed.pending_goto.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        // Speichern/Neu laden von WSL-Dateien im Hintergrund (#392).
        let lang = self.settings.language;
        let (done, busy) = self.ed.poll_disk_jobs(lang);
        for (id, title, r) in done {
            use super::editor_ui::DiskJobDone;
            match r {
                DiskJobDone::Saved => {
                    self.ed.set_hint(format!("{title}: {}", lang.t("gespeichert", "saved")));
                    // Aktionen beim Speichern (#383), Vergleiche und Marken (#385) erst jetzt – die Datei ist geschrieben.
                    self.sa_disk_job_done(id, true);
                    // Hot-Exit-Kopie erst jetzt löschen, anderer Reiter derselben Datei, Schließen fortsetzen.
                    self.editor_background_saved(id);
                }
                DiskJobDone::Reloaded(s) => {
                    self.ed.set_hint(format!("{title}: {}{}", lang.t("von der Platte neu geladen", "reloaded from disk"), if s.is_empty() { String::new() } else { format!(" ({s})") }));
                    self.ed.generation += 1;
                }
                DiskJobDone::Failed(e) => {
                    let extra = self.sa_disk_job_done(id, false);
                    let msg = match extra {
                        Some(x) => format!("{title}: {e} {x}"),
                        None => format!("{title}: {e}"),
                    };
                    // Hot-Exit-Kopie bleibt; eine wartende Schließen-Rückfrage zeigt den Fehler.
                    self.editor_background_save_failed(id, &msg);
                    self.notify_text(msg);
                }
                DiskJobDone::Conflict | DiskJobDone::Deleted | DiskJobDone::Unchanged => {}
            }
        }
        if busy {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let open = self.editor_bridge_paths();
        let c = ctx.clone();
        let events = self.editor_svc.watch.tick(Instant::now(), &open, move || c.request_repaint());
        for ev in events {
            self.editor_bridge_disk_event(ctx, ev);
        }
        if let Some(d) = self.editor_svc.watch.next_due(Instant::now(), !open.is_empty()) {
            ctx.request_repaint_after(d.max(Duration::from_millis(50)));
        }
        self.editor_search_window(ctx);
        if self.editor_svc.find.poll() || self.editor_svc.find.running() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// `paneldeck --edit <datei>` aus einer zweiten Instanz (`hooks::IpcCmd::Edit`).
    pub(super) fn editor_open_from_ipc(&mut self, path: String) {
        self.editor_svc.open_queue.push((PathBuf::from(path), true));
    }

    /// MCP-Werkzeuge `editor_*` (Stufe prüft der Hub bzw. die Werkzeug-Regeln des Chats; die Schalter prüft `tools`).
    /// `hidden` = Ordner der für den Agenten gesperrten Projekte (#386, Review 3.2.0): solche Dokumente sieht er nicht,
    /// solche Dateien öffnet er nicht. `window` = Paneldeck-Fenster, in dem gezeigt wird ([`App::agent_window`], #574).
    pub(super) fn mcp_editor(&mut self, ctx: &egui::Context, tool: &str, args: &Value, hidden: Vec<String>, window: u64) -> Result<Value, (String, String)> {
        let settings = self.settings.editor.clone();
        let mut host = BridgeHost { app: self, hidden, window };
        let r = tools::call(tool, &mut host, &settings, args);
        if r.is_ok() && matches!(tool, "editor_open" | "editor_edit" | "editor_save") {
            ctx.request_repaint();
        }
        r
    }

    /// MCP `pdf_read` (#523): Struktur jetzt, den Text (PDFium, mit Frist) im Hilfsthread – die Oberfläche wartet nie darauf.
    pub(super) fn mcp_pdf_read(&mut self, ctx: &egui::Context, args: &Value, hidden: Vec<String>) -> Result<std::sync::mpsc::Receiver<Result<Value, (String, String)>>, (String, String)> {
        let (plan, job) = {
            let mut host = BridgeHost { app: self, hidden, window: 0 };
            crate::editor_svc::pdf_tools::read_plan(&mut host, args)?
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let c = ctx.clone();
        std::thread::spawn(move || {
            let pages = plan.pages.clone();
            let texts = job.map(|j| j(pages));
            let _ = tx.send(Ok(crate::editor_svc::pdf_tools::read_finish(plan, texts)));
            c.request_repaint();
        });
        Ok(rx)
    }

    /// MCP `format_file` (#381) starten: Regeln prüfen (`tools::plan_format`; die Stufe nach `op` prüft der Hub bzw. die
    /// Werkzeug-Regeln des Chats), dann den Lauf im Hilfsthread. Liefert Lauf, Dokument und Befehl.
    pub(super) fn mcp_format_start(&mut self, ctx: &egui::Context, args: &Value, hidden: &[String]) -> Result<FormatStart, (String, String)> {
        let settings = self.settings.editor.clone();
        // Dokumente in Ordnern gesperrter Projekte gibt es für den Agenten nicht (Review 3.2.0: `BridgeHost::docs`),
        // Dateien im Datenordner ändert er nicht (Review 3.5.0: `BridgeHost::protected`).
        let (d, op) = {
            let host = BridgeHost { app: self, hidden: hidden.to_vec(), window: 0 };
            tools::plan_format(&host, &settings, args)?
        };
        // #397: `format` über den Sprachserver – dieselbe Wahl wie im Editor (Smart-Modus, Server formatiert; JSON/XML
        // bleiben eingebaut, außer die Sprache steht auf „Server“). Ohne Vorschau, die Antwort kommt später.
        if op == crate::editor::format::Op::Format {
            let prefs = self.editor_prefs();
            if self.ed.format_engine(d.id, &prefs, false) == crate::lsp::formatting::Engine::Server {
                return Ok(FormatStart::Server(self.ed.agent_format_start(d.id)?, d.id));
            }
        }
        let confirmed = args.get("remove_comments").and_then(Value::as_bool) == Some(true);
        let job = self.editor_start_agent_format(ctx, d.id, op, confirmed).map_err(|e| ("internal".to_string(), e))?;
        Ok(FormatStart::Builtin(job, d.id, op))
    }

    /// MCP `fix_all` (#397) starten: Regeln prüfen (`tools::plan_fix_all`; die Stufe prüft der Hub bzw. die Werkzeug-Regeln
    /// des Chats), dann die Anfragen an den Server. Liefert Lauf und Dokument.
    pub(super) fn mcp_fix_all_start(&mut self, args: &Value, hidden: Vec<String>) -> Result<(u64, u64), (String, String)> {
        let settings = self.settings.editor.clone();
        let d = {
            let host = BridgeHost { app: self, hidden, window: 0 };
            tools::plan_fix_all(&host, &settings, args)?
        };
        Ok((self.ed.agent_fix_all_start(d.id)?, d.id))
    }

    /// Fertigen Lauf von `format_file` (Server) bzw. `fix_all` anwenden und die Antwort bauen (#397). Der Aufrufer hat
    /// Stufe und Zugriff erneut geprüft; der Schalter wird hier noch einmal geprüft (er kann inzwischen aus sein).
    pub(super) fn mcp_smart_finish(&mut self, ctx: &egui::Context, tool: &str, job: u64, doc: u64) -> Result<Value, (String, String)> {
        if let Err(e) = tools::require_format(&self.settings.editor) {
            self.ed.agent_cancel(job);
            return Err(e);
        }
        let language = self.ed.agent_language(doc);
        let r = self.ed.agent_apply(job)?;
        if r.changed {
            ctx.request_repaint();
        }
        let after = self.editor_list().into_iter().map(doc_info).find(|d| d.id == doc).unwrap_or_default();
        Ok(if tool == "fix_all" {
            tools::fix_all_reply(&after, r.source.unwrap_or(tools::FixSource::None), &r.applied, &r.skipped, r.changed)
        } else {
            tools::server_format_reply(&after, r.changed, language.as_deref())
        })
    }

    /// Ergebnis von `format_file` anwenden (Herkunft Agent; ein inzwischen geändertes Dokument bleibt unverändert) und
    /// die Antwort bauen.
    pub(super) fn mcp_format_finish(&mut self, ctx: &egui::Context, doc: u64, op: crate::editor::format::Op, revision: u64, done: crate::editor_svc::format_job::Done) -> Result<Value, (String, String)> {
        use crate::editor_svc::format_job::Done;
        if let Done::Changed { edits, .. } = &done {
            match self.editor_apply_agent_format(doc, revision, edits.clone()) {
                Ok(()) => ctx.request_repaint(),
                Err(("conflict", _)) => {
                    return Err((
                        "conflict".into(),
                        state::t("Das Dokument wurde während des Formatierens geändert – nichts wurde übernommen. Bitte noch einmal aufrufen.", "The document changed while formatting – nothing was applied. Please call again.").into(),
                    ))
                }
                Err(("not_found", _)) => return Err(("not_found".into(), state::t("Das Dokument ist nicht mehr offen.", "The document is no longer open.").into())),
                Err(_) => return Err(("internal".into(), state::t("Die Änderung ließ sich nicht anwenden.", "The change could not be applied.").into())),
            }
        }
        let after = self.editor_list().into_iter().map(doc_info).find(|d| d.id == doc).unwrap_or_default();
        tools::format_reply(&after, op, &done)
    }

    /// *Einstellungen → Editor → Allgemein*.
    pub(super) fn editor_general_page(&mut self, ui: &mut Ui, cx: &RowCx) {
        let lang = cx.lang;
        let top = ui.cursor().min.y;
        srow(ui, cx, "editor_font", |ui| {
            let ed = &mut self.settings.editor;
            let term = self.settings.terminal_font.clone();
            let shown = if ed.font.is_empty() { format!("{} ({term})", lang.t("Terminalschrift", "Terminal font")) } else { ed.font.clone() };
            egui::ComboBox::from_id_salt("editor_font").selected_text(shown).height(360.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut ed.font, String::new(), format!("{} ({term})", lang.t("Terminalschrift", "Terminal font")));
                ui.separator();
                for (k, l) in [("Cascadia Mono", lang.t("Cascadia Mono (eingebaut)", "Cascadia Mono (built-in)")), ("Hack", lang.t("Hack (eingebaut)", "Hack (built-in)"))] {
                    ui.selectable_value(&mut ed.font, k.to_string(), l);
                }
                let installed = crate::sysfonts::monospace_families_cached();
                if !installed.is_empty() {
                    ui.separator();
                }
                for f in installed.iter().filter(|f| f.as_str() != "Cascadia Mono" && f.as_str() != "Hack") {
                    ui.selectable_value(&mut ed.font, f.clone(), f.as_str());
                }
            });
        });
        srow(ui, cx, "large_file_mb", |ui| {
            ui.add(egui::DragValue::new(&mut self.settings.editor.large_file_mb).range(crate::editor_svc::settings::LARGE_FILE_MB_RANGE.0..=crate::editor_svc::settings::LARGE_FILE_MB_RANGE.1).speed(1.0).suffix(" MB"));
        });
        srow(ui, cx, "image_view", |ui| {
            style::toggle(ui, &mut self.settings.editor.views.image_view);
        });
        srow(ui, cx, "image_memory_mb", |ui| {
            let auto = crate::imageview::default_memory_limit() >> 20;
            ui.add(egui::DragValue::new(&mut self.settings.editor.views.image_memory_mb).range(0..=crate::editor_svc::views::IMAGE_MEMORY_MB_RANGE.1).speed(16.0).suffix(" MB"));
            if self.settings.editor.views.image_memory_mb == 0 {
                ui.label(RichText::new(format!("= {auto} MB")).color(style::dim(ui)));
            }
        });
        srow(ui, cx, "md_mode", |ui| {
            use crate::editor_svc::views::MdMode;
            let lang = self.settings.language;
            let m = &mut self.settings.editor.views.md_mode;
            for (v, de, en) in [(MdMode::Text, "Text", "Text"), (MdMode::View, "Ansicht", "View"), (MdMode::Split, "Geteilt", "Split")] {
                ui.selectable_value(m, v, lang.t(de, en));
            }
        });
        srow(ui, cx, "md_emoji", |ui| {
            style::toggle(ui, &mut self.settings.editor.views.md_emoji);
        });
        srow(ui, cx, "md_math", |ui| {
            style::toggle(ui, &mut self.settings.editor.views.md_math);
        });
        srow(ui, cx, "md_mermaid", |ui| {
            style::toggle(ui, &mut self.settings.editor.views.md_mermaid);
        });
        srow(ui, cx, "autosave", |ui| {
            style::toggle(ui, &mut self.settings.editor.autosave);
        });
        let (lo, hi) = crate::editor_svc::settings::AUTOSAVE_MS_RANGE;
        srow(ui, cx, "autosave_delay", |ui| {
            let mut secs = self.settings.editor.autosave_delay_ms as f64 / 1000.0;
            let r = ui.add_enabled(self.settings.editor.autosave, egui::DragValue::new(&mut secs).range(lo as f64 / 1000.0..=hi as f64 / 1000.0).speed(0.1).max_decimals(1).suffix(" s"));
            if r.changed() {
                self.settings.editor.autosave_delay_ms = ((secs * 1000.0).round() as u32).clamp(lo, hi);
            }
        });
        srow(ui, cx, "menu_bar", |ui| {
            style::toggle(ui, &mut self.settings.editor.menu_bar);
        });
        // PDF im Editor (#523): Autor neuer Anmerkungen (Standard leer).
        let pdf_top = ui.cursor().min.y;
        srow(ui, cx, "pdf_author", |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.settings.editor.pdf.author).desired_width(200.0).char_limit(200));
        });
        super::tutorial::spot_since(ui, Spot::EditorPdf, pdf_top);
        // Faltung (#443): Standard an, Pfeile beim Darüberfahren.
        srow(ui, cx, "folding", |ui| {
            style::toggle(ui, &mut self.settings.editor.folding);
        });
        srow(ui, cx, "fold_arrows", |ui| {
            use crate::editor_svc::settings::FoldArrows;
            let label = |a: FoldArrows| match a {
                FoldArrows::Hover => lang.t("Beim Darüberfahren", "On hover"),
                FoldArrows::Always => lang.t("Immer", "Always"),
                FoldArrows::Never => lang.t("Nie", "Never"),
            };
            let ed = &mut self.settings.editor;
            ui.add_enabled_ui(ed.folding, |ui| {
                egui::ComboBox::from_id_salt("editor_fold_arrows").selected_text(label(ed.fold_arrows)).show_ui(ui, |ui| {
                    for a in [FoldArrows::Hover, FoldArrows::Always, FoldArrows::Never] {
                        ui.selectable_value(&mut ed.fold_arrows, a, label(a));
                    }
                });
            });
        });
        // Brotkrümel (Standard an) und haftende Zeilen (Standard aus, #440).
        srow(ui, cx, "breadcrumbs", |ui| {
            style::toggle(ui, &mut self.settings.editor.breadcrumbs);
        });
        srow(ui, cx, "sticky_lines", |ui| {
            style::toggle(ui, &mut self.settings.editor.sticky_lines);
        });
        srow(ui, cx, "sticky_max", |ui| {
            use crate::editor_svc::settings::STICKY_MAX_RANGE;
            let on = self.settings.editor.sticky_lines;
            ui.add_enabled(on, egui::DragValue::new(&mut self.settings.editor.sticky_max).range(STICKY_MAX_RANGE.0..=STICKY_MAX_RANGE.1).speed(0.1));
        });
        // Mehrere Cursor (#394): alles standardmäßig aus, Mausgesten mit eigenen Schaltern.
        let (next, all, soft) = (self.binding_text("ed_next_occurrence"), self.binding_text("ed_all_occurrences"), self.binding_text("ed_soft_undo"));
        let k = |s: &str| if s.is_empty() { lang.t("(kein Kürzel)", "(no shortcut)").to_string() } else { crate::keys::pretty(s, lang == crate::state::Lang::De) };
        let hint = if lang == crate::state::Lang::De {
            format!("Nächstes Vorkommen ({}), alle Vorkommen ({}), Cursor/Auswahl zurücknehmen ({}); Menü Auswahl und Palette", k(&next), k(&all), k(&soft))
        } else {
            format!("Next occurrence ({}), all occurrences ({}), undo cursor/selection change ({}); Selection menu and palette", k(&next), k(&all), k(&soft))
        };
        srow_hint(ui, cx, "multi_cursor", Some(&hint), |ui| {
            style::toggle(ui, &mut self.settings.editor.multi_cursor);
        });
        srow(ui, cx, "multi_cursor_alt_click", |ui| {
            style::toggle(ui, &mut self.settings.editor.multi_cursor_alt_click);
        });
        srow(ui, cx, "multi_cursor_middle", |ui| {
            style::toggle(ui, &mut self.settings.editor.multi_cursor_middle);
        });
        // Tutorial (#143): Ziel „Editor-Einstellungen“ liegt im Baum; hier nur der Inhalt der Seite.
        let _ = top;
        link(ui, cx, lang.t("Kontextmenü „In Paneldeck öffnen“:", "Context menu “Open in Paneldeck”:"), Page::GeneralContextMenu);
        link(ui, cx, lang.t("Was Agenten im Editor dürfen:", "What agents may do in the editor:"), Page::AgentsEditor);
    }

    /// *Einstellungen → Editor → Suche & Formatieren*: Hinweis zum Formatieren (#381, ohne eigene Einstellung – formatiert
    /// wird nie von allein) und die Suche in Dateien.
    pub(super) fn editor_search_format_page(&mut self, ui: &mut Ui, cx: &RowCx) {
        let lang = cx.lang;
        block(ui, cx, "format_info", true, |ui| {
            let (f, m, v) = (self.binding_text("ed_format"), self.binding_text("ed_minify"), self.binding_text("ed_validate"));
            let text = match lang {
                Lang::De => format!("Menü Format bzw. {f} (formatieren), {m} (minifizieren), {v} (prüfen); änderbar unter Tastenkürzel. Alles läuft lokal. Eingerückt wird nach .editorconfig bzw. der Einrückung der Datei."),
                Lang::En => format!("Format menu or {f} (format), {m} (minify), {v} (validate); changeable under Shortcuts. Everything runs locally. Indentation follows .editorconfig or the file's indentation."),
            };
            ui.label(RichText::new(text).small().color(style::dim(ui)));
            ui.label(RichText::new(lang.t("Formatiert wird nie von allein: nur auf Knopfdruck oder beim Speichern über eine Regel mit der Aktion Formatieren (Seite „Aktionen beim Speichern“; Menü Format → Beim Speichern formatieren …).", "Nothing is ever formatted automatically: only on demand, or on save through a rule with the Format action (page “Actions on save”; Format menu → Format on save …).")).small().color(style::dim(ui)));
        });
        link(ui, cx, lang.t("Regeln beim Speichern:", "Rules on save:"), Page::EditorOnSave);
        ui.add_space(S2);
        let top = ui.cursor().min.y;
        note(ui, cx, lang.t("Suche in Dateien", "Search in files"));
        srow(ui, cx, "search_include_ignored", |ui| {
            style::toggle(ui, &mut self.settings.editor.search_include_ignored);
        });
        block(ui, cx, "search_exclude", true, |ui| {
            ui.label(
                RichText::new(lang.t(
                    "Eines je Zeile, Syntax wie .gitignore (z. B. node_modules, *.min.js, dist/). Gilt immer, auch mit „Ignorierte einbeziehen“. Die Ordner .git, .hg und .svn werden nie durchsucht.",
                    "One per line, syntax as in .gitignore (e.g. node_modules, *.min.js, dist/). Always applies, also with “Include ignored”. The folders .git, .hg and .svn are never searched.",
                ))
                .small()
                .color(style::dim(ui)),
            );
            let buf = self.editor_svc.excludes_buf.get_or_insert_with(|| self.settings.editor.excludes_text());
            let r = ui.add(egui::TextEdit::multiline(buf).desired_rows(4).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace).hint_text("node_modules\n*.min.js"));
            if r.changed() {
                self.settings.editor.set_excludes_from_text(buf);
            }
            if r.lost_focus() {
                self.editor_svc.excludes_buf = Some(self.settings.editor.excludes_text());
            }
        });
        super::tutorial::spot_since(ui, Spot::EditorSearchSettings, top);
    }

    /// *Einstellungen → Editor → Smart-Modus* (#367); `initializationOptions` je Sprache nur über `settings.json`
    /// (`editor.smart.init_options`): Vervollständigen, Grenzen, Server je Sprache (eingebaute abwählen, eigener Pfad),
    /// vertrauenswürdige Ordner (entziehen beendet die Server dort sofort).
    pub(super) fn editor_smart_page(&mut self, ui: &mut Ui, cx: &RowCx) {
        use crate::lsp::{self, servers};
        let lang = cx.lang;
        note(ui, cx, lang.t(
            "Modus „Smart“ in der Statusleiste: Vervollständigen und Diagnosen von einem Sprachserver aus dem PATH oder einem eigenen Pfad – nur in vertrauenswürdigen Ordnern, nie aus dem Projektordner selbst.",
            "Mode “Smart” in the status bar: completion and diagnostics from a language server in PATH or an own path – only in trusted folders, never from the project folder itself.",
        ));
        let s = &mut self.settings.editor.smart;
        srow(ui, cx, "smart_auto_complete", |ui| {
            style::toggle(ui, &mut s.auto_complete);
        });
        // Vorkommen, Tags, Formatieren beim Tippen, Farben (#434, #436, #437)
        srow(ui, cx, "smart_highlight", |ui| {
            style::toggle(ui, &mut s.document_highlight);
        });
        srow(ui, cx, "smart_linked_editing", |ui| {
            style::toggle(ui, &mut s.linked_editing);
        });
        srow(ui, cx, "smart_on_type_formatting", |ui| {
            style::toggle(ui, &mut s.on_type_formatting);
        });
        srow(ui, cx, "smart_color_preview", |ui| {
            style::toggle(ui, &mut s.color_preview);
        });
        // Editor-Ansicht 3.13.0: Code-Lens (#438) und Inlay-Hinweise (#441) aus, Farben des Servers (#442) an.
        let top = ui.cursor().min.y;
        srow(ui, cx, "smart_code_lens", |ui| {
            style::toggle(ui, &mut s.code_lens);
        });
        super::tutorial::spot_since(ui, Spot::EditorCodeLens, top);
        let top = ui.cursor().min.y;
        srow(ui, cx, "smart_inlay_hints", |ui| {
            style::toggle(ui, &mut s.inlay_hints);
            ui.add_enabled_ui(s.inlay_hints, |ui| {
                ui.checkbox(&mut s.inlay_types, cx.lang.t("Typen", "Types"));
                ui.checkbox(&mut s.inlay_params, cx.lang.t("Parameternamen", "Parameter names"));
            });
        });
        super::tutorial::spot_since(ui, Spot::EditorInlayHints, top);
        let top = ui.cursor().min.y;
        srow(ui, cx, "smart_semantic_colors", |ui| {
            style::toggle(ui, &mut s.semantic_colors);
            ui.add_enabled_ui(s.semantic_colors, |ui| semantic_off_edit(ui, &mut s.semantic_off, cx.lang));
        });
        super::tutorial::spot_since(ui, Spot::EditorSemanticColors, top);
        srow(ui, cx, "smart_trace", |ui| {
            style::toggle(ui, &mut s.trace);
        });
        // Hover und Signaturhilfe (#397)
        srow(ui, cx, "smart_hover", |ui| {
            style::toggle(ui, &mut s.hover);
            ui.add_enabled(s.hover, egui::DragValue::new(&mut s.hover_delay_ms).range(lsp::HOVER_DELAY_RANGE.0..=lsp::HOVER_DELAY_RANGE.1).suffix(" ms"));
            // #427: Größe des Popups – gezogen wird am Popup selbst, hier nur zurücksetzen.
            let custom = (s.hover_width, s.hover_height) != (lsp::HOVER_WIDTH_DEFAULT, lsp::HOVER_HEIGHT_DEFAULT);
            if ui.add_enabled(custom, egui::Button::new(cx.lang.t("Standardgröße", "Default size")).small()).on_hover_text(cx.lang.t("Größe des Hover-Popups zurücksetzen (gezogen wird am Rand des Popups)", "Reset the size of the hover popup (drag its edge to resize)")).clicked() {
                s.hover_width = lsp::HOVER_WIDTH_DEFAULT;
                s.hover_height = lsp::HOVER_HEIGHT_DEFAULT;
            }
        });
        srow(ui, cx, "smart_signature", |ui| {
            style::toggle(ui, &mut s.signature_auto);
        });
        srow(ui, cx, "smart_go_to_usages", |ui| {
            style::toggle(ui, &mut s.go_to_usages);
        });
        // Quick-Fixes und Formatieren über den Server (#397)
        srow(ui, cx, "smart_outline_follow", |ui| {
            style::toggle(ui, &mut s.outline_follow);
        });
        srow(ui, cx, "smart_quick_fix", |ui| {
            style::toggle(ui, &mut s.quick_fix_bulb);
            ui.add_enabled(s.quick_fix_bulb, egui::DragValue::new(&mut s.code_action_delay_ms).range(lsp::CODE_ACTION_DELAY_RANGE.0..=lsp::CODE_ACTION_DELAY_RANGE.1).suffix(" ms"));
        });
        let emmet_top = ui.cursor().min.y;
        srow(ui, cx, "smart_emmet", |ui| {
            style::toggle(ui, &mut s.emmet);
        });
        super::tutorial::spot_since(ui, Spot::EditorEmmet, emmet_top);
        srow(ui, cx, "smart_format_wait", |ui| {
            ui.add(egui::DragValue::new(&mut s.format_save_wait_ms).range(lsp::FORMAT_SAVE_WAIT_RANGE.0..=lsp::FORMAT_SAVE_WAIT_RANGE.1).suffix(" ms"));
        });
        let num = |ui: &mut Ui, v: &mut u32, (lo, hi): (u32, u32), suffix: &str| {
            ui.add(egui::DragValue::new(v).range(lo..=hi).suffix(suffix.to_string()));
        };
        srow(ui, cx, "smart_max_servers", |ui| num(ui, &mut s.max_servers, lsp::MAX_SERVERS_RANGE, ""));
        srow(ui, cx, "smart_completion_timeout", |ui| num(ui, &mut s.completion_timeout_ms, lsp::COMPLETION_TIMEOUT_RANGE, " ms"));
        srow(ui, cx, "smart_max_diagnostics", |ui| num(ui, &mut s.max_diagnostics, lsp::MAX_DIAGNOSTICS_RANGE, ""));
        srow(ui, cx, "smart_max_message", |ui| num(ui, &mut s.max_message_mb, lsp::MAX_MESSAGE_MB_RANGE, " MB"));
        srow(ui, cx, "smart_max_file", |ui| num(ui, &mut s.max_file_mb, lsp::MAX_FILE_MB_RANGE, " MB"));
        srow(ui, cx, "smart_idle", |ui| num(ui, &mut s.idle_minutes, lsp::IDLE_MINUTES_RANGE, " min"));
        srow(ui, cx, "smart_typing_pause", |ui| num(ui, &mut s.typing_pause_ms, lsp::TYPING_PAUSE_RANGE, " ms"));
        srow(ui, cx, "smart_crash", |ui| {
            num(ui, &mut s.crash_max, lsp::CRASH_MAX_RANGE, "");
            ui.label(lang.t("in", "in"));
            num(ui, &mut s.crash_window_minutes, lsp::CRASH_WINDOW_RANGE, " min");
        });
        block(ui, cx, "smart_servers", false, |ui| {
            egui::CollapsingHeader::new(lang.t("Server je Sprache", "Servers per language")).id_salt("editor_smart_servers").show(ui, |ui| {
                ui.label(RichText::new(lang.t("Häkchen = eingebauter Server darf genutzt werden (der erste gefundene gewinnt); ein eigener Pfad (absolut, ohne Argumente) geht vor.", "Checked = the built-in server may be used (the first one found wins); an own path (absolute, without arguments) comes first.")).small().color(style::dim(ui)));
                egui::Grid::new("editor_smart_grid").num_columns(3).spacing([12.0, 4.0]).striped(true).show(ui, |ui| {
                    for l in crate::editor::syntax::languages::LANGUAGES.iter().filter(|l| !servers::known(l.id).is_empty() || servers::OWN_PATH_ONLY.contains(&l.id)) {
                        ui.label(l.name);
                        ui.horizontal(|ui| {
                            for k in servers::known(l.id) {
                                let dis = s.disabled.entry(l.id.to_string()).or_default();
                                let mut on = !dis.iter().any(|d| d == k.id);
                                if ui.checkbox(&mut on, k.id).changed() {
                                    if on {
                                        dis.retain(|d| d != k.id);
                                    } else {
                                        dis.push(k.id.to_string());
                                    }
                                }
                            }
                            if servers::known(l.id).is_empty() {
                                ui.label(RichText::new(lang.t("nur eigener Pfad", "own path only")).small().color(style::dim(ui)));
                            }
                        });
                        // Untereinander, damit die Tabelle auch im Einstellungsfenster (~900 px) nicht rechts übersteht.
                        // Beide Felder tippen in einen Puffer (solange sie den Fokus haben): „E“ ist noch kein absoluter
                        // Pfad, und ein Leerzeichen am Ende verschwände beim Zerlegen der Argumente (Klicktest 3.3.0).
                        ui.vertical(|ui| {
                            let shown = s.own_paths.get(l.id).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
                            if let Some(txt) = buffered_edit(ui, ("smart_own_path", l.id), shown, lang.t("eigener Pfad …", "own path …")) {
                                let p = std::path::PathBuf::from(txt.trim());
                                if txt.trim().is_empty() {
                                    s.own_paths.remove(l.id);
                                } else if p.is_absolute() {
                                    s.own_paths.insert(l.id.to_string(), p);
                                }
                            }
                            // Argumente durch Leerzeichen getrennt (ein Argument mit Leerzeichen: in "…").
                            let shown = s.own_args.get(l.id).map(|a| a.iter().map(|x| if x.contains(' ') { format!("\"{x}\"") } else { x.clone() }).collect::<Vec<_>>().join(" ")).unwrap_or_default();
                            if let Some(args) = buffered_edit(ui, ("smart_own_args", l.id), shown, lang.t("Argumente", "arguments")) {
                                let v = split_args(&args);
                                if v.is_empty() {
                                    s.own_args.remove(l.id);
                                } else {
                                    s.own_args.insert(l.id.to_string(), v);
                                }
                            }
                        });
                        ui.end_row();
                    }
                });
                s.disabled.retain(|_, v| !v.is_empty());
            });
        });
        // Formatierer je Sprache (#397): automatisch = Sprachserver, JSON/XML eingebaut.
        block(ui, cx, "smart_formatters", false, |ui| {
            use crate::lsp::formatting::Formatter;
            let name = |f: Formatter| match f {
                Formatter::Auto => lang.t("Automatisch", "Automatic"),
                Formatter::Server => lang.t("Sprachserver", "Language server"),
                Formatter::Builtin => lang.t("Eingebaut (nur JSON/XML)", "Built-in (JSON/XML only)"),
            };
            egui::CollapsingHeader::new(lang.t("Formatierer je Sprache", "Formatter per language")).id_salt("editor_smart_formatters").show(ui, |ui| {
                ui.label(RichText::new(lang.t("Automatisch: im Smart-Modus formatiert der Sprachserver, wenn er es kann; JSON und XML bleiben beim eingebauten Formatierer. „Sprachserver“ nimmt ihn auch für JSON/XML. Gilt für Alt+Umschalt+F und die Aktion „Formatieren“ beim Speichern.", "Automatic: in smart mode the language server formats when it can; JSON and XML stay with the built-in formatter. “Language server” uses it for JSON/XML too. Applies to Alt+Shift+F and the “Format” action on save.")).small().color(style::dim(ui)));
                egui::Grid::new("editor_smart_fmt_grid").num_columns(2).spacing([12.0, 4.0]).striped(true).show(ui, |ui| {
                    for l in crate::editor::syntax::languages::LANGUAGES.iter().filter(|l| !servers::known(l.id).is_empty() || servers::OWN_PATH_ONLY.contains(&l.id)) {
                        ui.label(l.name);
                        let mut cur = s.formatter_for(l.id);
                        egui::ComboBox::from_id_salt(("editor_smart_fmt", l.id)).selected_text(name(cur)).show_ui(ui, |ui| {
                            for f in Formatter::ALL {
                                ui.selectable_value(&mut cur, f, name(f));
                            }
                        });
                        if cur == Formatter::Auto {
                            s.formatter.remove(l.id);
                        } else {
                            s.formatter.insert(l.id.to_string(), cur);
                        }
                        ui.end_row();
                    }
                });
            });
        });
        let dir = self.dir.clone();
        let folders: Vec<std::path::PathBuf> = self.ed.smart.trust(&dir).folders().to_vec();
        block(ui, cx, "smart_trust", false, |ui| {
            egui::CollapsingHeader::new(format!("{} ({})", lang.t("Vertrauenswürdige Ordner", "Trusted folders"), folders.len())).id_salt("editor_smart_trust").show(ui, |ui| {
                if folders.is_empty() {
                    ui.label(RichText::new(lang.t("Noch keiner – die Hinweisleiste über einer Datei im Smart-Modus fragt.", "None yet – the bar above a file in smart mode asks.")).small().color(style::dim(ui)));
                }
                let mut revoke = None;
                for f in &folders {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(f.display().to_string()).small());
                        if ui.small_button(lang.t("Entziehen", "Revoke")).on_hover_text(lang.t("Server dort enden sofort", "Servers there stop at once")).clicked() {
                            revoke = Some(f.clone());
                        }
                    });
                }
                if let Some(f) = revoke
                    && let Err(e) = self.ed.smart_revoke(&f, &dir)
                {
                    self.ed.set_hint(e);
                }
            });
        });
        // Server des Projekts (#397): Antworten je Ordner, Entziehen nimmt sie sofort zurück.
        let answers: Vec<(std::path::PathBuf, bool)> = self.ed.smart.trust(&dir).project_answers().to_vec();
        let top = ui.cursor().min.y;
        block(ui, cx, "smart_project", false, |ui| {
            egui::CollapsingHeader::new(format!("{} ({})", lang.t("Server des Projekts", "Project servers"), answers.len())).id_salt("editor_smart_project").show(ui, |ui| {
                ui.label(RichText::new(lang.t(
                    "Bringt ein vertrauenswürdiger Ordner eigene Sprachserver mit (node_modules/.bin, .venv, vendor/bin), fragt eine Leiste über dem Text einmal je Ordner, ob die Projektversion verwendet wird. Reihenfolge: eigener Pfad > Projekt (wenn erlaubt) > Sprachpaket > PATH. Vor dem „Verwenden“ wird nichts aus dem Projekt gestartet.",
                    "When a trusted folder brings its own language servers (node_modules/.bin, .venv, vendor/bin), a bar above the text asks once per folder whether to use the project version. Order: own path > project (if allowed) > language pack > PATH. Nothing from the project is started before “Use”.",
                )).small().color(style::dim(ui)));
                if answers.is_empty() {
                    ui.label(RichText::new(lang.t("Noch keine Antwort.", "No answer yet.")).small().color(style::dim(ui)));
                }
                let mut forget = None;
                for (f, allow) in &answers {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(f.display().to_string()).small());
                        let what = if *allow { lang.t("Projektversion verwenden", "use the project version") } else { lang.t("nicht für diesen Ordner", "not for this folder") };
                        ui.label(RichText::new(format!("· {what}")).small().color(style::dim(ui)));
                        if ui.small_button(lang.t("Entziehen", "Revoke")).on_hover_text(lang.t("Server des Projekts enden sofort; die Leiste fragt wieder", "Project servers stop at once; the bar asks again")).clicked() {
                            forget = Some(f.clone());
                        }
                    });
                }
                if let Some(f) = forget
                    && let Err(e) = self.ed.smart_project_forget(&f, &dir)
                {
                    self.ed.set_hint(e);
                }
            });
        });
        super::tutorial::spot_since(ui, super::tutorial::Spot::EditorProjectServers, top);
    }

    /// *Einstellungen → Editor → Sprachen & Syntax* (#312): Standard-Modus, Modus je Sprache, eigene Zuordnungen.
    pub(super) fn editor_languages_page(&mut self, ui: &mut Ui, cx: &RowCx) {
        use crate::editor::syntax::{self, Mode};
        let lang = cx.lang;
        let mode_name = |m: Mode| match m {
            Mode::Text => lang.t("Text", "Text"),
            Mode::Syntax => lang.t("Syntax (Farben)", "Syntax (colours)"),
            Mode::Smart => lang.t("Smart (Sprachserver)", "Smart (language server)"),
        };
        note(ui, cx, lang.t(
            "Text = schlichter Editor, Syntax = Sprache erkennen und einfärben (Farben aus dem Theme). Die Statusleiste zeigt Modus und Sprache; beides lässt sich dort je Datei ändern. Smart = zusätzlich ein Sprachserver (Vervollständigen, Diagnosen) in vertrauenswürdigen Ordnern.",
            "Text = plain editor, Syntax = detect the language and colour it (colours from the theme). The status bar shows mode and language; both can be changed there per file. Smart = a language server on top (completion, diagnostics) in trusted folders.",
        ));
        srow(ui, cx, "default_mode", |ui| {
            let ed = &mut self.settings.editor;
            egui::ComboBox::from_id_salt("editor_default_mode").selected_text(mode_name(ed.default_mode)).show_ui(ui, |ui| {
                for m in Mode::ALL {
                    ui.selectable_value(&mut ed.default_mode, m, mode_name(m));
                }
            });
        });
        block(ui, cx, "language_modes", false, |ui| {
            egui::CollapsingHeader::new(lang.t("Modus je Sprache", "Mode per language")).id_salt("editor_lang_modes").show(ui, |ui| {
                let ed = &mut self.settings.editor;
                let dflt = format!("{} ({})", lang.t("Standard", "Default"), mode_name(ed.default_mode));
                egui::Grid::new("editor_lang_mode_grid").num_columns(3).spacing([12.0, 4.0]).striped(true).show(ui, |ui| {
                    for l in syntax::languages::LANGUAGES.iter().filter(|l| l.id != "plaintext") {
                        ui.label(l.name);
                        let cur = ed.language_modes.get(l.id).copied();
                        let mut sel = cur;
                        egui::ComboBox::from_id_salt(("editor_lang_mode", l.id)).width(150.0).selected_text(cur.map(|m| mode_name(m).to_string()).unwrap_or_else(|| dflt.clone())).show_ui(ui, |ui| {
                            ui.selectable_value(&mut sel, None, dflt.as_str());
                            for m in Mode::ALL {
                                ui.selectable_value(&mut sel, Some(m), mode_name(m));
                            }
                        });
                        if sel != cur {
                            match sel {
                                Some(m) => {
                                    ed.language_modes.insert(l.id.to_string(), m);
                                }
                                None => {
                                    ed.language_modes.remove(l.id);
                                }
                            }
                        }
                        let exts: Vec<String> = l.exts.iter().take(6).map(|e| format!(".{e}")).chain(l.names.iter().take(2).map(|n| n.to_string())).collect();
                        ui.label(RichText::new(exts.join(" ")).small().color(style::dim(ui)));
                        ui.end_row();
                    }
                });
                let others: Vec<String> = ed.language_modes.keys().filter(|k| syntax::languages::language(k).is_none()).cloned().collect();
                for k in others {
                    ui.horizontal(|ui| {
                        let name = syntax::language_name(&k).unwrap_or(&k).to_string();
                        ui.label(format!("{name}: {}", ed.language_modes.get(&k).map(|m| mode_name(*m)).unwrap_or("")));
                        if ui.small_button("✕").on_hover_text(lang.t("Einstellung entfernen", "Remove setting")).clicked() {
                            ed.language_modes.remove(&k);
                        }
                    });
                }
            });
        });
        block(ui, cx, "language_map", false, |ui| {
            egui::CollapsingHeader::new(lang.t("Eigene Zuordnungen", "Own mappings")).id_salt("editor_lang_map").show(ui, |ui| {
                ui.label(
                    RichText::new(lang.t(
                        "Gehen vor der eingebauten Erkennung. Muster: eine Endung (*.tpl oder .tpl) oder ein Dateiname (Jenkinsfile), ohne Groß/Klein.",
                        "Take precedence over the built-in detection. Pattern: an extension (*.tpl or .tpl) or a file name (Jenkinsfile), case-insensitive.",
                    ))
                    .small()
                    .color(style::dim(ui)),
                );
                let settings_rows: Vec<(String, String)> = self.settings.editor.language_map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                let buf = self.editor_svc.map_buf.get_or_insert_with(|| settings_rows.clone());
                if clean_map(buf) != self.settings.editor.language_map {
                    *buf = settings_rows;
                }
                let mut changed = false;
                let mut remove = None;
                for (i, (pat, id)) in buf.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        changed |= ui.add(egui::TextEdit::singleline(pat).desired_width(170.0).hint_text("*.tpl")).changed();
                        let shown = syntax::language_name(id).map(|n| super::editor_ui::lang_label(id, n, lang)).unwrap_or_else(|| id.clone());
                        egui::ComboBox::from_id_salt(("editor_lang_map_lang", i)).width(220.0).height(320.0).selected_text(shown).show_ui(ui, |ui| {
                            for l in syntax::all_languages() {
                                if ui.selectable_label(*id == l.id, super::editor_ui::lang_label(&l.id, &l.name, lang)).clicked() {
                                    *id = l.id.clone();
                                    changed = true;
                                }
                            }
                        });
                        if !syntax::languages::is_known(id) {
                            ui.label(RichText::new(lang.t("unbekannte Sprache", "unknown language")).small().color(style::ui().warning));
                        }
                        if ui.small_button("✕").on_hover_text(lang.t("Zuordnung entfernen", "Remove mapping")).clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    buf.remove(i);
                    changed = true;
                }
                if buf.len() < crate::editor_svc::settings::MAX_LANGUAGE_ENTRIES && ui.button(lang.t("+ Zuordnung", "+ Mapping")).clicked() {
                    buf.push((String::new(), "plaintext".to_string()));
                }
                if changed {
                    self.settings.editor.language_map = clean_map(buf);
                }
            });
        });
        link(ui, cx, lang.t("Sprachserver:", "Language servers:"), Page::EditorSmart);
        link(ui, cx, lang.t("Sprachpaket:", "Language pack:"), Page::EditorPack);
    }

    /// *Einstellungen → Editor → Vergleich* (#385): Marken am Rand (Standard aus) und ihre Grundlage, Vorgaben neuer
    /// Vergleichs-Reiter.
    pub(super) fn editor_compare_page(&mut self, ui: &mut Ui, cx: &RowCx) {
        use crate::editor_svc::settings::{DiffLayout, MarkerBase, DIFF_CONTEXT_RANGE};
        let lang = cx.lang;
        let (next, prev) = (self.binding_text("ed_next_change"), self.binding_text("ed_prev_change"));
        let ed = &mut self.settings.editor;
        srow(ui, cx, "change_markers", |ui| {
            style::toggle(ui, &mut ed.change_markers);
        });
        srow(ui, cx, "marker_base", |ui| {
            let label = |b: MarkerBase| match b {
                MarkerBase::Git => lang.t("git (Index und HEAD)", "git (index and HEAD)"),
                MarkerBase::Disk => lang.t("Gespeicherte Datei", "Saved file"),
            };
            ui.add_enabled_ui(ed.change_markers, |ui| {
                egui::ComboBox::from_id_salt("editor_marker_base").selected_text(label(ed.marker_base)).show_ui(ui, |ui| {
                    for b in [MarkerBase::Git, MarkerBase::Disk] {
                        ui.selectable_value(&mut ed.marker_base, b, label(b));
                    }
                });
            });
        });
        srow(ui, cx, "diff_layout", |ui| {
            let label = |l: DiffLayout| match l {
                DiffLayout::Auto => lang.t("Automatisch", "Automatic"),
                DiffLayout::Split => lang.t("Nebeneinander", "Side by side"),
                DiffLayout::Unified => lang.t("Untereinander", "Unified"),
            };
            egui::ComboBox::from_id_salt("editor_diff_layout").selected_text(label(ed.diff_layout)).show_ui(ui, |ui| {
                for l in [DiffLayout::Auto, DiffLayout::Split, DiffLayout::Unified] {
                    ui.selectable_value(&mut ed.diff_layout, l, label(l));
                }
            });
        });
        srow(ui, cx, "diff_context", |ui| {
            ui.add(egui::DragValue::new(&mut ed.diff_context).range(DIFF_CONTEXT_RANGE.0..=DIFF_CONTEXT_RANGE.1).speed(0.2));
        });
        srow(ui, cx, "diff_ignore_whitespace", |ui| {
            style::toggle(ui, &mut ed.diff_ignore_whitespace);
        });
        note(
            ui,
            cx,
            &if lang == Lang::De {
                format!("Nächste/vorige Änderung: {next} / {prev} (Seite Tastenkürzel). Vergleichen: Kontextmenü eines Reiters oder einer Datei im Ordnerbaum, Befehlspalette.")
            } else {
                format!("Next/previous change: {next} / {prev} (page Shortcuts). Compare: context menu of a tab or of a file in the folder tree, command palette.")
            },
        );
    }

    /// *Einstellungen → Agenten → Editor* (früher Abschnitt „Agenten“ der Editor-Einstellungen): die Schalter (Standard
    /// aus, nur bei Stufe Steuern wirksam).
    pub(super) fn editor_agents_page(&mut self, ui: &mut Ui, cx: &RowCx) {
        let lang = cx.lang;
        let top = ui.cursor().min.y;
        note(ui, cx, lang.t(
            "Lesen geht ab der Stufe „Nur lesen“ (editor_list, editor_read, format_file mit validate, get_diagnostics). Die Schalter gelten nur bei der Stufe „Steuern“ – für externe Agenten unter Agenten › Zugriff, für Chats die Stufe des Modells. Änderungen eines Agenten bleiben ungespeichert, sind als „vom Agenten“ markiert und lassen sich rückgängig machen.",
            "Reading works from level “Read only” (editor_list, editor_read, format_file with validate, get_diagnostics). The switches only apply at level “Control” – for external agents under Agents › Access, for chats the level of the model. Changes by an agent stay unsaved, are marked “by agent” and can be undone.",
        ));
        if self.settings.mcp_level < crate::mcp::McpLevel::Control && cx.plain() {
            ui.horizontal_wrapped(|ui| {
                ui.add_space(super::settings_items::GUTTER);
                ui.label(RichText::new(lang.t("Externe Agenten haben gerade nicht die Stufe „Steuern“ – die Schalter wirken für sie erst dann.", "External agents are not at level “Control” right now – the switches only take effect for them at that level.")).small().color(crate::style::ui().warning));
            });
        }
        let ed: &mut EditorSettings = &mut self.settings.editor;
        srow(ui, cx, "agent_open", |ui| {
            style::toggle(ui, &mut ed.agent_open);
        });
        srow(ui, cx, "agent_edit", |ui| {
            style::toggle(ui, &mut ed.agent_edit);
        });
        srow(ui, cx, "agent_save", |ui| {
            style::toggle(ui, &mut ed.agent_save);
        });
        srow(ui, cx, "agent_format", |ui| {
            style::toggle(ui, &mut ed.agent_format);
        });
        // #394: ab Stufe „Nur lesen“ (editor_read), Standard aus.
        srow(ui, cx, "agent_selections", |ui| {
            style::toggle(ui, &mut ed.agent_selections);
        });
        super::tutorial::spot_since(ui, Spot::EditorAgentSwitches, top);
        link(ui, cx, lang.t("Stufe der Agenten-Schnittstelle:", "Level of the agent interface:"), Page::AgentsAccess);
    }

    // ───────────────────────── Brücke zum Editor (Oberfläche des Editor-Reiters) ─────────────────────────
    //
    // Diese Funktionen verbinden die Dienste mit den Dokumenten des Editors (`app::editor_ui`, Schnittstelle dort).

    /// Datei in einem neuen Editor-Tab öffnen (offene Datei: nach vorn holen). Für `--edit` und das Explorer-Menü –
    /// eine Aktion des Nutzers, nie „von einem Agenten“.
    fn editor_bridge_open(&mut self, ctx: &egui::Context, path: &Path, from: ClickFrom) -> Result<(), String> {
        self.editor_open(path, None, false)?;
        self.show_editor_user(ctx, from);
        Ok(())
    }

    /// Pfade aller offenen Dokumente mit Datei (für das Beobachten der Platte). Vorher den Vergleichsstand der Dateien
    /// neu setzen, die der Editor selbst gelesen oder gespeichert hat (eigenes Schreiben ist keine fremde Änderung).
    fn editor_bridge_paths(&mut self) -> Vec<PathBuf> {
        for p in self.editor_take_touched() {
            self.editor_svc.watch.baseline(&p);
        }
        self.editor_open_paths()
    }

    /// Eine Datei hat sich auf der Platte geändert, ist verschwunden oder wieder da: der Editor entscheidet (still neu
    /// laden mit Hinweis, Infoleiste *Meine behalten* / *Von der Platte laden* / *Unterschied anzeigen*).
    fn editor_bridge_disk_event(&mut self, _ctx: &egui::Context, ev: DiskEvent) {
        self.editor_disk_changed(ev.path());
    }

    /// Einstellungen für den Editor (ersetzt die Vorgaben von `editor_prefs`).
    pub(super) fn editor_prefs_from_settings(&self) -> super::editor_ui::EditorPrefs {
        let e = &self.settings.editor;
        super::editor_ui::EditorPrefs {
            font_size: self.settings.font_size,
            large_file_bytes: e.large_file_bytes(),
            autosave: e.autosave.then(|| Duration::from_millis(e.autosave_delay_ms as u64)),
            syntax: super::editor_ui::SyntaxPrefs::from_settings(e),
            menu_bar: e.menu_bar,
            keys: super::editor_ui::MENU_KEYS.iter().map(|id| (id.to_string(), self.binding_raw(id))).collect(),
            markers: e.change_markers,
            marker_base: e.marker_base,
            diff_context: e.diff_context as usize,
            diff_layout: e.diff_layout,
            diff_ignore_ws: e.diff_ignore_whitespace,
            multi: super::editor_ui::MultiPrefs { on: e.multi_cursor, alt_click: e.multi_cursor_alt_click, middle: e.multi_cursor_middle },
            smart_auto: e.smart.auto_complete,
            smart_hover: e.smart.hover.then(|| std::time::Duration::from_millis(e.smart.hover_delay_ms as u64)),
            smart_hover_size: (e.smart.hover_width, e.smart.hover_height),
            smart_signature: e.smart.signature_auto,
            smart_usages: e.smart.go_to_usages,
            smart_bulb: e.smart.quick_fix_bulb.then(|| std::time::Duration::from_millis(e.smart.code_action_delay_ms as u64)),
            smart_format: super::editor_ui::SmartFormatPrefs { save_wait: std::time::Duration::from_millis(e.smart.format_save_wait_ms as u64), formatter: e.smart.formatter.clone() },
            smart_emmet: e.smart.emmet,
            pdf: e.pdf.clone(),
            views: e.views.clone(),
            folding: e.folding,
            fold_arrows: e.fold_arrows,
            breadcrumbs: e.breadcrumbs,
            sticky_lines: e.sticky_lines,
            sticky_max: e.sticky_max as usize,
            smart_code_lens: e.smart.code_lens,
            smart_inlay: e.smart.inlay_hints,
            smart_inlay_types: e.smart.inlay_types,
            smart_inlay_params: e.smart.inlay_params,
            smart_semantic: e.smart.semantic_colors,
        }
    }

    /// Fenster „In Dateien suchen“ (Strg+Umschalt+F im Editor-Reiter): Panel aus `editor_search_ui`, Treffer öffnen die
    /// Datei an der Fundstelle; F4 / Umschalt+F4 springen zum nächsten / vorigen Treffer.
    fn editor_search_window(&mut self, ctx: &egui::Context) {
        if self.mode != titlebar::Mode::Editor {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::F)) {
            self.editor_svc.search_open = true;
            self.editor_svc.search.focus = true;
        }
        let step = ctx.input_mut(|i| {
            if i.consume_key(Modifiers::SHIFT, Key::F4) {
                Some(false)
            } else if i.consume_key(Modifiers::NONE, Key::F4) {
                Some(true)
            } else {
                None
            }
        });
        let mut target = step.and_then(|f| self.editor_svc.find.step(f));
        if self.editor_svc.search_open {
            let lang = self.settings.language;
            let root = self.editor_root();
            let mut open = true;
            let settings = self.settings.editor.clone();
            let svc = &mut self.editor_svc;
            let mut action = None;
            let esc = !egui::Popup::is_any_open(ctx) && ctx.input(|i| i.key_pressed(Key::Escape));
            let win = find_files_window(ctx, lang).open(&mut open).show(ctx, |ui| {
                action = super::editor_search_ui::show(ui, lang, &mut svc.search, &mut svc.find, root.as_deref(), &settings);
            });
            if let Some(w) = win {
                // Esc schließt das Fenster, wenn es gemeint ist: im Suchfeld (siehe `PanelAction::Close`) oder mit dem
                // Zeiger über dem Fenster – nicht beim Tippen im Editor (dort hebt Esc die Auswahl auf).
                if esc && w.response.contains_pointer() {
                    open = false;
                }
                let _ = w.response.spot(Spot::EditorSearchFiles);
            }
            match action {
                Some(super::editor_search_ui::PanelAction::Open { path, line, col }) => target = Some((path, line, col)),
                Some(super::editor_search_ui::PanelAction::Close) => open = false,
                None => {}
            }
            if !open {
                self.editor_svc.search_open = false;
                self.editor_svc.find.cancel();
            }
        }
        if let Some((path, line, col)) = target {
            // Treffer: Zeile/Spalte ab 1, der Editor zählt ab 0.
            if let Err(e) = self.editor_open_at(&path, line.saturating_sub(1), col.saturating_sub(1)) {
                self.notify_text(format!("{}: {e}", path.display()));
            }
        }
    }
}

/// Fenster „In Dateien suchen“: nie größer als das Hauptfenster (Ränder, Suchfeld und Schalter bleiben sichtbar).
pub(super) fn find_files_window<'a>(ctx: &egui::Context, lang: Lang) -> egui::Window<'a> {
    style::fit_to_screen(ctx, style::movable(ctx, Id::new("editor_find_files"), egui::Window::new(lang.t("In Dateien suchen", "Search in files"))), [520.0, 420.0], [340.0, 200.0]).collapsible(false)
}

/// Gespeicherter Stand einer Datei für `editor_diff` (#385): `disk`, `head` oder `index` (lokales git, Zeitgrenze
/// [`crate::editor_svc::git_base::GIT_TIMEOUT`]). Blockiert – im Hilfsthread aufrufen.
fn read_base(path: &Path, enc: Option<crate::editor::TextEncoding>, base: &str, max: u64) -> Result<Option<String>, String> {
    use crate::editor_svc::git_base::{self, Blob, Rev};
    match base {
        "disk" => match std::fs::metadata(path) {
            Ok(m) if m.len() > max => Err(state::t("Die Datei auf der Platte ist zu groß.", "The file on disk is too large.").to_string()),
            Ok(_) => std::fs::read(path).map(|b| Some(crate::editor::encoding::decode(&b, enc).text)).map_err(|e| e.to_string()),
            Err(_) => Ok(None),
        },
        "head" | "index" => {
            let repo = git_base::locate(path).ok_or_else(|| state::t("Die Datei liegt in keinem git-Repository (oder git fehlt).", "The file is not in a git repository (or git is missing).").to_string())?;
            let rev = if base == "head" { Rev::Head } else { Rev::Index };
            match git_base::blobs(&repo, &[rev], max)?.into_iter().next() {
                Some(Blob::Bytes(b)) => Ok(Some(git_base::decode_like(&b, enc).text)),
                Some(Blob::TooLarge(_)) => Err(state::t("Der Stand in git ist zu groß.", "The state in git is too large.").to_string()),
                _ => Ok(None),
            }
        }
        _ => Err("disk, head, index".into()),
    }
}

impl App {
    /// `editor_diff` (#385) ohne die Oberfläche anzuhalten: Argumente und Texte jetzt, Lesen des Stands (git, Platte) und
    /// Vergleichen im Hilfsthread. Das Ergebnis kommt über den Kanal (der Hub wartet in `McpState::pending`).
    pub(super) fn mcp_editor_diff(&mut self, ctx: &egui::Context, args: &Value, hidden: Vec<String>) -> Result<std::sync::mpsc::Receiver<Result<Value, (String, String)>>, (String, String)> {
        let plan = {
            let mut host = BridgeHost { app: self, hidden, window: 0 };
            tools::diff_plan(&mut host, args)?
        };
        let path = plan.doc.path.clone();
        let enc = crate::editor::TextEncoding::from_id(&plan.doc.encoding);
        let max = self.settings.editor.large_file_bytes();
        let (tx, rx) = std::sync::mpsc::channel();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let base = match (&plan.base, &path) {
                (tools::DiffBase::Read(a), Some(p)) => read_base(p, enc, a, max),
                (tools::DiffBase::Read(_), None) => Err(state::t("Ein unbenannter Tab hat keinen gespeicherten Stand.", "An untitled tab has no saved state.").to_string()),
                (tools::DiffBase::Text(_), _) => Ok(None),
            };
            let _ = tx.send(tools::diff_finish(plan, base));
            c.request_repaint();
        });
        Ok(rx)
    }
}

/// Wie MCP `format_file` läuft (#397): eingebaut im Hilfsthread oder über den Sprachserver (Lauf in `smart_agent`).
pub(super) enum FormatStart {
    Builtin(crate::editor_svc::format_job::Job, u64, crate::editor::format::Op),
    /// Lauf, Dokument.
    Server(u64, u64),
}

/// Die App als `EditorHost` für die MCP-Werkzeuge (nur im Hauptdurchlauf).
struct BridgeHost<'a> {
    app: &'a mut App,
    /// Ordner der für den Agenten gesperrten Projekte (#386, Review 3.2.0).
    hidden: Vec<String>,
    /// Paneldeck-Fenster für `show` (nur `mcp_editor`; die übrigen Werkzeuge zeigen nichts).
    window: u64,
}

/// Liegt das Dokument im Ordner eines gesperrten Projekts (`hidden`)? Unbenannte Tabs nie.
fn doc_hidden(d: &DocInfo, hidden: &[String]) -> bool {
    d.path.as_deref().is_some_and(|p| super::mcp::access_gate::path_hidden(p, hidden))
}

fn doc_info(d: super::editor_ui::DocInfo) -> DocInfo {
    use crate::editor_svc::tools::DiskState;
    DocInfo {
        id: d.id,
        path: d.path,
        title: d.title,
        dirty: d.dirty,
        agent_edited: d.agent_edited,
        opened_by_agent: d.opened_by_agent,
        lines: d.lines,
        bytes: d.bytes as u64,
        encoding: d.encoding,
        eol: d.eol,
        large: d.large,
        read_only: d.read_only,
        disk: if d.disk_deleted {
            DiskState::Deleted
        } else if d.disk_changed {
            DiskState::Changed
        } else {
            DiskState::InSync
        },
        active: d.active,
        pdf: d.pdf,
    }
}

impl EditorHost for BridgeHost<'_> {
    fn docs(&self) -> Vec<DocInfo> {
        self.app.editor_list().into_iter().map(doc_info).filter(|d| !doc_hidden(d, &self.hidden)).collect()
    }

    fn text(&mut self, doc: u64) -> Option<String> {
        self.app.editor_text(doc)
    }

    fn open_file(&mut self, path: &Path, show: bool) -> Result<u64, String> {
        self.app.editor_open(path, show.then_some(self.window), true)
    }

    fn open_image(&mut self, path: &Path, show: bool) -> Option<Result<tools::ImageOpened, String>> {
        self.app.editor_open_image_agent(path, show.then_some(self.window))
    }

    fn images(&self) -> Vec<tools::ImageOpened> {
        self.app.editor_images().into_iter().filter(|i| !super::mcp::access_gate::path_hidden(&i.path, &self.hidden)).collect()
    }

    fn open_untitled(&mut self, text: &str, show: bool) -> Result<u64, String> {
        let id = self.app.editor_new(text, show.then_some(self.window), true);
        // #451: die Antwort (`bytes`, `lines`, `encoding`, `eol`) beschreibt den Stand nach dem Einfügen des Textes.
        self.app.editor_ensure_loaded(id);
        Ok(id)
    }

    fn apply_agent_edits(&mut self, doc: u64, edits: &[TextEdit]) -> Result<(), String> {
        self.app.editor_apply_agent_edit_bytes(doc, edits.iter().map(|e| (e.range.clone(), e.text.clone())).collect())
    }

    fn show(&mut self, doc: u64) {
        self.app.editor_focus(doc, self.window);
    }

    fn ensure_loaded(&mut self, doc: u64) {
        // #465: wiederhergestellte Tabs laden erst bei Bedarf (WSL-Dateien bleiben asynchron, siehe `editor_ensure_loaded`).
        self.app.editor_ensure_loaded(doc);
    }

    fn selections(&mut self, doc: u64) -> Option<Vec<((usize, usize), (usize, usize))>> {
        self.app.editor_selections(doc)
    }

    fn diagnostics(&mut self, doc: u64) -> crate::editor_svc::tools::SmartDiags {
        self.app.ed.agent_diagnostics(doc)
    }

    fn base_text(&mut self, doc: u64, base: &str) -> Result<Option<String>, String> {
        let info = self.app.editor_list().into_iter().find(|d| d.id == doc).ok_or_else(|| state::t("Das Dokument ist nicht mehr offen.", "The document is no longer open.").to_string())?;
        let path = info.path.ok_or_else(|| state::t("Ein unbenannter Tab hat keinen gespeicherten Stand.", "An untitled tab has no saved state.").to_string())?;
        read_base(&path, crate::editor::TextEncoding::from_id(&info.encoding), base, self.app.settings.editor.large_file_bytes())
    }

    fn save(&mut self, doc: u64) -> Result<(), String> {
        self.app.save_actions.last_report = None;
        let r = self.app.editor_save_doc(doc);
        // Eigenes Speichern: neuer Vergleichsstand, sonst meldete die Überwachung es als fremde Änderung.
        if r.is_ok()
            && let Some(p) = self.app.editor_list().into_iter().find(|d| d.id == doc).and_then(|d| d.path)
        {
            self.app.editor_svc.watch.baseline(&p);
        }
        r
    }

    fn save_actions_report(&mut self) -> Option<Value> {
        self.app.save_actions.last_report.take()
    }

    /// Datenordner (und der Ordner der laufenden Instanz bei Profilen) – nie für Agenten (#383).
    fn protected(&self, path: &Path) -> bool {
        crate::save_actions::is_inside(path, &self.app.dir) || crate::save_actions::is_inside(&crate::save_actions::copy::normalize(path), &self.app.dir)
    }

    fn hidden(&self, path: &Path) -> bool {
        super::mcp::access_gate::path_hidden(path, &self.hidden)
    }

    fn pdf_state(&mut self, doc: u64) -> Option<crate::editor_svc::pdf_tools::PdfState> {
        self.app.editor_pdf_state(doc)
    }

    fn pdf_apply(&mut self, doc: u64, label: &str, edit: crate::editor_svc::pdf_tools::PdfEdit) -> Result<Value, crate::pdf::PdfError> {
        self.app.editor_pdf_apply(doc, label, edit)
    }

    fn pdf_text_job(&mut self, doc: u64) -> Option<crate::editor_svc::pdf_tools::TextJob> {
        self.app.editor_pdf_text_job(doc)
    }
}

/// Einzeiliges Feld, das beim Tippen einen eigenen Puffer behält (egui-Speicher, solange es den Fokus hat) und den
/// Text bei jeder Änderung zurückgibt. Ohne Fokus zeigt es `shown` (den gespeicherten Wert) – so überlebt auch eine
/// Zwischeneingabe, die der Aufrufer (noch) nicht übernimmt.
pub(super) fn buffered_edit(ui: &mut Ui, key: (&str, &str), shown: String, hint: &str) -> Option<String> {
    let id = ui.make_persistent_id(key);
    let buf_id = id.with("buf");
    let focused = ui.memory(|m| m.has_focus(id));
    let mut buf = if focused { ui.data(|d| d.get_temp::<String>(buf_id)).unwrap_or(shown) } else { shown };
    let r = ui.add(egui::TextEdit::singleline(&mut buf).id(id).desired_width(220.0).hint_text(hint));
    let changed = r.changed().then(|| buf.clone());
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(buf_id, buf));
    } else {
        ui.data_mut(|d| d.remove_temp::<String>(buf_id));
    }
    changed
}

/// Feld „Sprachen ohne Serverfarben“ (#442): Komma, Semikolon oder Leerzeichen trennen; erkannt werden
/// auch Anzeigenamen und Kurznamen (`C++`, `bash`), Unbekanntes bleibt stehen und wird genannt. Beim Tippen bleibt der Text
/// stehen (sonst verschwände jedes Trennzeichen sofort), gespeichert wird die Liste sortiert und ohne Doppelte.
fn semantic_off_edit(ui: &mut Ui, list: &mut Vec<String>, lang: Lang) {
    if let Some(text) = buffered_edit(ui, ("smart_semantic_off", ""), list.join(", "), lang.t("Sprachen ohne Serverfarben, z. B. rust, go", "Languages without server colours, e.g. rust, go")) {
        *list = split_languages(&text);
    }
    let unknown: Vec<&str> = list.iter().filter(|l| crate::editor::syntax::languages::id_for_name(l).is_none()).map(|l| l.as_str()).collect();
    if !unknown.is_empty() {
        ui.label(RichText::new(format!("{} {}", lang.t("unbekannt:", "unknown:"), unknown.join(", "))).small().color(style::ui().warning));
    }
}

/// Sprachen aus einer Zeile: Komma und Semikolon trennen (nicht in Klammern), Leerzeichen nur, wenn das Stück kein Name
/// mit Leerzeichen ist (`Visual Basic`). Klein geschrieben, sortiert, ohne Doppelte.
fn split_languages(text: &str) -> Vec<String> {
    let mut depth = 0usize;
    let parts = text.split(|c: char| {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth == 0 && matches!(c, ',' | ';')
    });
    let mut v: Vec<String> = Vec::new();
    for p in parts.map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()) {
        if crate::editor::syntax::languages::id_for_name(&p).is_some() {
            v.push(p);
        } else {
            v.extend(p.split_whitespace().map(str::to_string));
        }
    }
    v.truncate(200);
    v.sort();
    v.dedup();
    v
}

/// Argumente aus einer Zeile (Leerzeichen trennen, `"…"` hält zusammen) – für den eigenen Server (#367).
pub(super) fn split_args(s: &str) -> Vec<String> {
    let mut v = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            ' ' | '\t' if !quoted => {
                if any || !cur.is_empty() {
                    v.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        v.push(cur);
    }
    v
}

#[cfg(test)]
mod smart_settings_tests {
    #[test]
    fn own_server_arguments_split_on_spaces_and_keep_quotes_together() {
        assert_eq!(super::split_args(r#"-NoLogo -File "C:\a b\x.ps1"  --stdio"#), vec!["-NoLogo", "-File", r"C:\a b\x.ps1", "--stdio"]);
        assert!(super::split_args("  ").is_empty());
        assert_eq!(super::split_args("\"\""), vec![String::new()]);
    }

    /// Review 3.13.0 (10): „rust, go“ lässt sich Zeichen für Zeichen tippen; gespeichert wird eine saubere Liste.
    #[test]
    fn several_languages_without_server_colours_can_be_typed() {
        use eframe::egui;
        let ctx = egui::Context::default();
        let mut list = vec!["python".to_string()];
        let frame = |list: &mut Vec<String>, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 100.0))), events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| super::semantic_off_edit(ui, list, crate::state::Lang::En));
            });
        };
        let key = |key: egui::Key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        frame(&mut list, vec![]);
        frame(&mut list, vec![key(egui::Key::Tab)]);
        frame(&mut list, vec![key(egui::Key::End)]);
        for c in ", Rust, go; go".chars() {
            frame(&mut list, vec![egui::Event::Text(c.to_string())]);
        }
        assert_eq!(list, vec!["go", "python", "rust"]);
        // Feld verlassen und wieder hinein: die Liste steht im Feld, Löschen geht auch.
        frame(&mut list, vec![key(egui::Key::Tab)]);
        frame(&mut list, vec![]);
        assert_eq!(list, vec!["go", "python", "rust"]);
    }

    /// Zweitprüfung 3.13.0: Anzeigenamen und Kurznamen wirken, Unbekanntes bleibt in der Liste und steht am Feld.
    #[test]
    fn language_names_are_understood_and_unknown_ones_are_named() {
        use crate::editor::syntax::languages::{id_for_name, name_means};
        use eframe::egui;
        for (typed, id) in [("C++", "cpp"), ("c#", "csharp"), ("Bash", "shell"), ("sh", "shell"), ("jsx", "tsx"), ("TypeScript", "typescript"), ("typescript", "tsx"), ("ts", "tsx"), ("js", "javascript"), ("py", "python"), ("rs", "rust"), ("golang", "go"), ("Visual Basic", "vb"), ("Shell (Bash)", "shell"), ("C", "c"), ("tex", "tex"), ("yml", "yaml")] {
            assert!(name_means(typed, id), "{typed} = {id}");
        }
        assert!(!name_means("tsx", "typescript") && !name_means("c", "cpp") && !name_means("javascript", "typescript") && !name_means("", "c"));
        assert!(id_for_name("haskell").is_some(), "auch die übrigen Grammatiken");
        assert_eq!(super::split_languages("C++ go; Visual Basic, Visual Basic (VB.NET, VBA, VBScript), quatsch"), vec!["c++", "go", "quatsch", "visual basic", "visual basic (vb.net, vba, vbscript)"]);
        let shown = |list: &mut Vec<String>| {
            fn walk(s: &egui::Shape, out: &mut String) {
                match s {
                    egui::Shape::Text(t) => out.push_str(&t.galley.job.text),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    _ => {}
                }
            }
            let ctx = egui::Context::default();
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 100.0))), ..Default::default() };
            let o = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| super::semantic_off_edit(ui, list, crate::state::Lang::En));
            });
            let mut out = String::new();
            o.shapes.iter().for_each(|s| walk(&s.shape, &mut out));
            out
        };
        let mut list = vec!["bash".to_string(), "c++".into()];
        assert!(!shown(&mut list).contains("unknown"));
        list.push("quatsch".into());
        assert!(shown(&mut list).contains("unknown: quatsch"));
        assert_eq!(list.len(), 3);
    }
}
