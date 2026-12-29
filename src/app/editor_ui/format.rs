//! Formatieren im Editor (#381, 3.2.0): JSON/XML formatieren, minifizieren, prüfen, Schlüssel sortieren – aus der
//! Menüleiste, über Tastenkürzel und die Befehls-Palette und für Agenten (MCP `format_file`).
//!
//! Die Arbeit läuft im Hilfsthread ([`crate::editor_svc::format_job`]); hier liegt, was die Oberfläche dazu braucht:
//! laufende Läufe je Dokument (Fortschrittszeile mit *Abbrechen* in jeder Teilung, die das Dokument zeigt), das
//! Anwenden des Ergebnisses als **ein** Rückgängig-Schritt (nur wenn das Dokument unverändert ist; Cursor bleibt auf
//! seiner Zeile/Spalte), Meldungen (*Gültig*, Fehler mit Zeile/Spalte und *Gehe zu*), die Rückfrage vor *Minify* bei
//! JSONC (Kommentare fallen weg). Formatiert wird nie von allein: nur auf Knopfdruck oder über eine Regel mit der
//! Aktion *Formatieren* beim Speichern (#383, [`crate::save_actions::builtin::format_text`]).

use super::doc::DocEntry;
use super::view::Cmd;
use super::EditorUi;
use crate::editor::format::{FormatError, Kind, Op, Options};
use crate::editor::{EditOrigin, Selections};
use crate::editor_svc::format_job::{self, Done, Job, Request, Runner};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Id};
use std::collections::HashMap;
use std::sync::Arc;

/// Ergebnis von [`EditorUi::save_doc`].
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SavedDoc {
    /// Je eingebauter Aktion der Regeln: `Ok(None)`, `Ok(Some(hinweis))` (nichts geändert) oder `Err(fehler)`.
    pub builtins: Vec<(crate::save_actions::Builtin, Result<Option<String>, String>)>,
    /// WSL-Datei (#392): das Schreiben läuft noch im Hilfsthread. Das Ergebnis kommt über
    /// [`EditorUi::poll_disk_jobs`]; scheitert es, nimmt [`EditorUi::rollback_pending_save`] die Text-Aktionen zurück.
    pub pending: bool,
}

/// Was beim Scheitern eines Speicherns im Hintergrund (WSL, #392) zurückzunehmen ist.
#[derive(Clone)]
pub(crate) struct PendingSave {
    /// Stand nach den Aktionen beim Speichern (nur dann wird zurückgenommen – hat der Nutzer weitergetippt, nicht).
    after: u64,
    /// Die Aktionen beim Speichern haben den Text geändert (ein Rückgängig-Schritt).
    changed: bool,
    /// Zeilenenden und Kodierung vor dem Speichern.
    format: (crate::editor::FileFormat, bool),
}

/// Ein laufender Lauf des Nutzers.
pub(super) struct UiJob {
    pub job: Job,
    pub doc: u64,
    /// Teilung, aus der er gestartet wurde (deren Cursor zählt).
    pub group: u64,
    /// Auf einer Auswahl gestartet.
    pub selection: bool,
}

/// Meldung zu einem Dokument (Leiste über dem Text, bis zur nächsten Änderung oder *Ausblenden*).
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Note {
    /// Ungültig; Position 1-basiert im Dokument.
    Invalid(Kind, FormatError),
    Valid(Kind),
    /// Sonstiger Hinweis (schon formatiert, abgebrochen, geändert während des Laufs …).
    Info(String),
}

/// Rückfrage vor *Minify* von JSONC.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MinifyAsk {
    pub doc: u64,
    pub group: u64,
}

/// Zustand des Formatierens im Editor.
#[derive(Default)]
pub(crate) struct FmtState {
    pub(super) jobs: Vec<UiJob>,
    /// Meldung je Dokument mit dem Stand (`revision`), für den sie gilt.
    pub(super) notes: HashMap<u64, (Note, u64)>,
    /// Rückfragen vor *Minify* von JSONC, höchstens eine je Dokument (die erste wird gezeigt).
    pub(super) ask: Vec<MinifyAsk>,
    /// Eigener Formatierer (Tests: langsamer Ersatz für Fortschritt und *Abbrechen*); sonst der eingebaute.
    pub(super) runner: Option<Arc<Runner>>,
}

impl FmtState {
    pub(super) fn job_for(&self, doc: u64) -> Option<&UiJob> {
        self.jobs.iter().find(|j| j.doc == doc)
    }
}

/// Text eines Befehls für Menü und Palette.
pub(crate) fn op_label(op: Op, kind: Option<Kind>, selection: bool, lang: Lang) -> String {
    let what = kind.map(format_job::kind_name).map(|k| if k == "JSONC" { "JSON" } else { k });
    match (op, what) {
        (Op::Format, Some(k)) if selection => match lang {
            Lang::De => format!("Auswahl als {k} formatieren"),
            Lang::En => format!("Format selection as {k}"),
        },
        (Op::Format, Some(k)) => match lang {
            Lang::De => format!("{k} formatieren"),
            Lang::En => format!("Format {k}"),
        },
        (Op::Format, None) => lang.t("Formatieren", "Format").to_string(),
        (Op::Minify, _) => lang.t("Minifizieren", "Minify").to_string(),
        (Op::Validate, Some(k)) => match lang {
            Lang::De => format!("{k} prüfen"),
            Lang::En => format!("Validate {k}"),
        },
        (Op::Validate, None) => lang.t("Prüfen", "Validate").to_string(),
        (Op::SortKeys, _) => lang.t("JSON-Schlüssel sortieren", "Sort JSON keys").to_string(),
    }
}

/// Fortschrittstext („JSON formatieren … 42 %“).
fn progress_text(op: Op, p: f32, lang: Lang) -> String {
    let what = match op {
        Op::Format => lang.t("Formatiere", "Formatting"),
        Op::Minify => lang.t("Minifiziere", "Minifying"),
        Op::Validate => lang.t("Prüfe", "Validating"),
        Op::SortKeys => lang.t("Sortiere Schlüssel", "Sorting keys"),
    };
    format!("{what} … {} %", (p.clamp(0.0, 1.0) * 100.0).round() as u32)
}

/// Text einer Fehlermeldung (Meldung des Parsers bleibt englisch, Rahmen übersetzt).
pub(super) fn invalid_text(kind: Kind, e: &FormatError, lang: Lang) -> String {
    let k = format_job::kind_name(kind);
    match lang {
        Lang::De => format!("Ungültiges {k} in Zeile {}, Spalte {}: {} – nichts wurde geändert.", e.line, e.column, e.message),
        Lang::En => format!("Invalid {k} at line {}, column {}: {} – nothing was changed.", e.line, e.column, e.message),
    }
}

impl DocEntry {
    /// Art des Dokuments für Menüs (billig: Pfad, Textanfang, gewählte Sprache). `None` = weder JSON noch XML oder noch
    /// nicht gelesen.
    pub(super) fn format_kind(&self) -> Option<Kind> {
        let doc = self.doc.as_ref()?;
        format_job::quick_kind(self.path.as_deref(), doc.rope(), self.syntax.lang.as_deref())
    }

    /// Auftrag für einen Lauf über das ganze Dokument bzw. `range` (Zeichen).
    fn format_request(&self, op: Op, range: Option<std::ops::Range<usize>>, confirmed: bool) -> Option<(Request, u64)> {
        let doc = self.doc.as_ref()?;
        let rope = doc.rope().clone();
        let final_newline = rope.len_chars() > 0 && rope.char(rope.len_chars() - 1) == '\n';
        let opts = Options { indent: format_job::indent_of(&doc.indent_settings()), final_newline };
        let lang = self.syntax.lang.clone();
        Some((Request { op, path: self.path.clone(), lang, rope, range, opts, confirmed, diff_max: format_job::DIFF_MAX_BYTES }, doc.revision()))
    }

    /// Änderungen eines Laufs als einen Rückgängig-Schritt anwenden. `sels` = Cursor der Ansicht (sonst die eigenen);
    /// `whole` / ganzes Dokument: der Cursor bleibt auf seiner Zeile/Spalte, eine Auswahl umfasst danach den neuen Text.
    pub(super) fn apply_format(&mut self, sels: Option<&mut Selections>, edits: Vec<crate::editor::TextEdit>, selection: bool, origin: EditOrigin) -> Result<bool, String> {
        let DocEntry { doc, scratch, .. } = self;
        let Some(doc) = doc.as_mut() else { return Err("not loaded".into()) };
        let sels: &mut Selections = match sels {
            Some(s) => s,
            None => scratch,
        };
        doc.sync(sels);
        let head = crate::editor::text::pos_to_linecol(doc.rope(), sels.primary().head);
        let sel_range = edits.first().map(|e| (e.range.start, e.text.chars().count()));
        doc.break_undo_group();
        let changed = doc.apply_edits(sels, edits, origin).map_err(|e| e.to_string())?;
        doc.break_undo_group();
        if changed {
            if selection && let Some((start, n)) = sel_range {
                sels.set_primary(crate::editor::Selection::new(start, start + n));
                sels.collapse_to_primary();
            } else {
                let pos = crate::editor::text::linecol_to_pos(doc.rope(), head);
                *sels = doc.new_selections(pos);
            }
        }
        Ok(changed)
    }
}

impl EditorUi {
    /// Befehl für die aktive Ansicht der Teilung `g` starten (Menü, Kürzel, Palette). `confirmed`: *Minify* von JSONC ist
    /// bestätigt. `wake` weckt die Oberfläche (Fortschritt, Ende).
    pub(crate) fn start_format(&mut self, g: u64, op: Op, confirmed: bool, wake: impl Fn() + Send + Sync + 'static, lang: Lang) {
        let Some((doc_id, mut view_sels)) = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).map(|t| (t.doc, t.view.sels.clone())) else { return };
        if self.fmt.job_for(doc_id).is_some() {
            self.set_hint(lang.t("Das Formatieren läuft schon.", "Formatting is already running.").to_string());
            return;
        }
        let Some(d) = self.docs.get(&doc_id) else { return };
        let Some(doc) = d.doc.as_ref() else {
            self.set_hint(lang.t("Die Datei wird noch geladen.", "The file is still loading.").to_string());
            return;
        };
        // Eine Auswahl (nur eine) formatiert nur ihren Text; *Prüfen* prüft immer die ganze Datei.
        let range = view_sels.as_mut().filter(|_| op != Op::Validate).and_then(|s| {
            doc.sync(s);
            (!s.is_multi() && !s.primary().is_empty()).then(|| s.primary().range())
        });
        let selection = range.is_some();
        let Some((req, rev)) = d.format_request(op, range, confirmed) else { return };
        let runner = self.fmt.runner.clone().unwrap_or_else(|| Arc::new(format_job::builtin) as Arc<Runner>);
        let job = Job::start_with(req, rev, wake, runner);
        self.fmt.notes.remove(&doc_id);
        self.fmt.jobs.push(UiJob { job, doc: doc_id, group: g, selection });
    }

    /// Lauf eines Dokuments abbrechen (das Ergebnis kommt als „abgebrochen“).
    pub(super) fn cancel_format(&mut self, doc: u64) {
        if let Some(j) = self.fmt.job_for(doc) {
            j.job.cancel();
        }
    }

    /// Fertige Läufe abholen und anwenden (jedes Bild). Meldungen veralten mit der nächsten Änderung.
    pub(super) fn poll_formats(&mut self, lang: Lang) {
        let revs: HashMap<u64, u64> = self.docs.iter().filter_map(|(id, d)| d.doc.as_ref().map(|x| (*id, x.revision()))).collect();
        self.fmt.notes.retain(|id, (_, rev)| revs.get(id) == Some(rev));
        if self.fmt.jobs.is_empty() {
            return;
        }
        let jobs = std::mem::take(&mut self.fmt.jobs);
        for j in jobs {
            if !self.docs.contains_key(&j.doc) {
                j.job.cancel();
                continue;
            }
            match j.job.poll() {
                None => self.fmt.jobs.push(j),
                Some(done) => self.finish_format(j, done, lang),
            }
        }
    }

    fn note(&mut self, doc: u64, n: Note) {
        let rev = self.docs.get(&doc).and_then(|d| d.doc.as_ref()).map(|d| d.revision()).unwrap_or(0);
        self.fmt.notes.insert(doc, (n, rev));
    }

    fn finish_format(&mut self, j: UiJob, done: Done, lang: Lang) {
        let UiJob { job, doc, group, selection } = j;
        match done {
            Done::Changed { kind, edits, whole: _ } => {
                let rev = self.docs.get(&doc).and_then(|d| d.doc.as_ref()).map(|d| d.revision());
                if rev != Some(job.revision) {
                    self.note(doc, Note::Info(lang.t("Das Dokument wurde während des Formatierens geändert – nichts wurde übernommen. Bitte noch einmal.", "The document changed while formatting – nothing was applied. Please try again.").to_string()));
                    return;
                }
                // Cursor der Ansicht, aus der der Lauf kam (sonst irgendeine, die das Dokument zeigt).
                let at = self.panes.groups.get(&group).and_then(|g| g.find(doc)).map(|i| (group, i)).or_else(|| self.panes.tabs_of(doc).first().copied());
                let view = at.and_then(|(g, i)| self.panes.groups.get_mut(&g).and_then(|grp| grp.tabs.get_mut(i))).map(|t| &mut t.view);
                let Some(d) = self.docs.get_mut(&doc) else { return };
                let sels = view.and_then(|v| {
                    v.reveal = true;
                    v.sels.as_mut()
                });
                match d.apply_format(sels, edits, selection, EditOrigin::User) {
                    Ok(true) => {
                        d.on_user_edit();
                        let name = format_job::kind_name(kind);
                        let msg = match (job.op, lang) {
                            (Op::Minify, Lang::De) => crate::keys::shown(&format!("{name} minifiziert – Strg+Z macht es rückgängig.")),
                            (Op::Minify, Lang::En) => crate::keys::shown(&format!("{name} minified – Ctrl+Z undoes it.")),
                            (Op::SortKeys, Lang::De) => crate::keys::shown("Schlüssel sortiert – Strg+Z macht es rückgängig."),
                            (Op::SortKeys, Lang::En) => crate::keys::shown("Keys sorted – Ctrl+Z undoes it."),
                            (_, Lang::De) => crate::keys::shown(&format!("{name} formatiert – Strg+Z macht es rückgängig.")),
                            (_, Lang::En) => crate::keys::shown(&format!("{name} formatted – Ctrl+Z undoes it.")),
                        };
                        self.set_hint(crate::keys::shown(&msg));
                    }
                    Ok(false) => self.set_hint(lang.t("Schon formatiert.", "Already formatted.").to_string()),
                    Err(e) => self.note(doc, Note::Info(format!("{}: {e}", lang.t("Formatieren fehlgeschlagen", "Formatting failed")))),
                }
            }
            Done::Unchanged(_) => self.set_hint(lang.t("Schon so formatiert – nichts geändert.", "Already formatted – nothing changed.").to_string()),
            Done::Valid(k) => self.note(doc, Note::Valid(k)),
            Done::Invalid(k, e) => self.note(doc, Note::Invalid(k, e)),
            Done::NotSupported => self.note(doc, Note::Info(lang.t("Weder JSON noch XML.", "Not JSON or XML.").to_string())),
            Done::Unsupported(_) => self.note(doc, Note::Info(lang.t("Schlüssel sortieren gibt es nur für JSON.", "Sorting keys only works for JSON.").to_string())),
            Done::NeedsConfirm(_) => {
                if !self.fmt.ask.iter().any(|a| a.doc == doc) {
                    self.fmt.ask.push(MinifyAsk { doc, group });
                }
            }
            Done::Cancelled => self.set_hint(lang.t("Formatieren abgebrochen – nichts geändert.", "Formatting cancelled – nothing changed.").to_string()),
        }
    }

    /// Zur Fehlerstelle springen (1-basiert) – in der Teilung, die das Dokument zeigt (bevorzugt die fokussierte).
    pub(super) fn format_goto(&mut self, doc: u64, line: usize, col: usize) {
        let here = self.panes.groups.get(&self.panes.focused).and_then(|g| g.find(doc)).map(|i| (self.panes.focused, i));
        let Some((g, i)) = here.or_else(|| self.panes.tabs_of(doc).first().copied()) else { return };
        self.panes.focused = g;
        if let Some(grp) = self.panes.groups.get_mut(&g) {
            grp.active = i;
        }
        self.goto_line(line.saturating_sub(1), col.saturating_sub(1));
    }

    /// Lauf für einen Agenten (MCP `format_file`) starten: ganzes Dokument, keine Ansicht, nichts in der Oberfläche.
    /// Liefert den Lauf; angewendet wird mit [`EditorUi::apply_agent_format`].
    pub(crate) fn start_agent_format(&mut self, doc: u64, op: Op, confirmed: bool, prefs: &super::EditorPrefs, wake: impl Fn() + Send + Sync + 'static) -> Result<Job, String> {
        let d = self.docs.get_mut(&doc).ok_or_else(|| "no such document".to_string())?;
        d.ensure_loaded_now(prefs);
        if let Some(e) = &d.load_error {
            return Err(e.clone());
        }
        let (req, rev) = d.format_request(op, None, confirmed).ok_or_else(|| "not loaded".to_string())?;
        let runner = self.fmt.runner.clone().unwrap_or_else(|| Arc::new(format_job::builtin) as Arc<Runner>);
        Ok(Job::start_with(req, rev, wake, runner))
    }

    /// Ergebnis eines Agenten-Laufs anwenden (Herkunft Agent: markiert, ungespeichert, ein Rückgängig-Schritt). Ein
    /// inzwischen geändertes Dokument bleibt unverändert (`Err` mit Code `conflict`).
    pub(crate) fn apply_agent_format(&mut self, doc: u64, revision: u64, edits: Vec<crate::editor::TextEdit>) -> Result<(), (&'static str, &'static str)> {
        let d = self.docs.get_mut(&doc).ok_or(("not_found", "gone"))?;
        if d.doc.as_ref().map(|x| x.revision()) != Some(revision) {
            return Err(("conflict", "changed"));
        }
        let chars: Vec<(std::ops::Range<usize>, String)> = edits.into_iter().map(|e| (e.range, e.text)).collect();
        d.apply_agent_edit(chars, Lang::En).map_err(|_| ("internal", "edit"))
    }

    /// Reiter, dessen Cursor beim Zurücknehmen zählen (fokussierte Teilung, sonst irgendeiner).
    fn save_tab(&self, id: u64) -> Option<(u64, usize)> {
        self.panes.groups.get(&self.panes.focused).and_then(|g| g.find(id)).map(|i| (self.panes.focused, i)).or_else(|| self.panes.tabs_of(id).first().copied())
    }

    /// Das Schreiben eines Dokuments – der einzige Weg dorthin ist [`crate::app::App::editor_save_with`] (alle
    /// Speicherwege des Editors). Gespeichert wird der Text des Editors; formatiert wird **nie von allein**. Vor dem
    /// Schreiben laufen nur die eingebauten Aktionen der passenden Regeln (#383, `builtins` in Laufreihenfolge, auch
    /// *Formatieren*, wenn eine Regel es hat), zusammen **ein** Rückgängig-Schritt. Ohne Regeln (`builtins` leer, auch bei
    /// *Ohne Aktionen speichern*) bleibt der Text, wie er ist.
    ///
    /// Scheitert das Schreiben (schreibgeschützt, Zeichen passt nicht in die Kodierung, Platte), werden die Aktionen
    /// zurückgenommen – Text, Zeilenenden und Kodierung bleiben, wie sie waren. `Ok` mit dem Ergebnis je eingebauter Aktion.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn save_doc(&mut self, id: u64, path: Option<std::path::PathBuf>, builtins: &[crate::save_actions::Builtin], prefs: &super::EditorPrefs, lang: Lang, keep_lines: &[usize]) -> Result<SavedDoc, String> {
        let Some(d) = self.docs.get(&id) else { return Ok(SavedDoc::default()) };
        let Some(before) = d.doc.as_ref().map(|x| (x.state_id(), x.format_state())) else { return Ok(SavedDoc::default()) };
        let mut out = SavedDoc::default();
        if !builtins.is_empty() {
            let target = path.clone().or_else(|| self.docs.get(&id).and_then(|d| d.path.clone()));
            // #397: *Formatieren* über den Sprachserver, wenn die Datei im Smart-Modus ist und er formatiert (JSON/XML
            // bleiben eingebaut, außer die Sprache steht auf „Server“); die übrigen Aktionen laufen davor bzw. danach.
            let server = builtins.contains(&crate::save_actions::Builtin::Format) && self.format_engine(id, prefs, false) == crate::lsp::formatting::Engine::Server;
            let mut res = Vec::new();
            if server {
                use crate::save_actions::Builtin;
                let at = builtins.iter().position(|b| *b == Builtin::Format).unwrap_or(0);
                let post: Vec<Builtin> = builtins[at + 1..].iter().filter(|b| **b != Builtin::Format).cloned().collect();
                if let Some(d) = self.docs.get_mut(&id) {
                    res.extend(d.apply_save_builtins(&builtins[..at], target.as_deref(), prefs, lang, keep_lines));
                }
                let f = self.save_server_format(id, prefs, lang);
                res.push((Builtin::Format, f));
                if let Some(d) = self.docs.get_mut(&id) {
                    res.extend(d.apply_save_builtins(&post, target.as_deref(), prefs, lang, keep_lines));
                }
            } else {
                let Some(d) = self.docs.get_mut(&id) else { return Ok(out) };
                res = d.apply_save_builtins(builtins, target.as_deref(), prefs, lang, keep_lines);
            }
            // In der Reihenfolge der Regeln melden.
            out.builtins = builtins.iter().filter_map(|b| res.iter().position(|(x, _)| x == b).map(|i| res.swap_remove(i))).collect();
        }
        let Some(d) = self.docs.get_mut(&id) else { return Ok(out) };
        let changed = d.doc.as_ref().is_some_and(|x| x.state_id() != before.0);
        if changed && let Some(x) = d.doc.as_mut() {
            x.join_undo_since(before.0);
        }
        let after = d.doc.as_ref().map(|x| x.state_id()).unwrap_or(before.0);
        let wsl = path.as_deref().or(d.path.as_deref()).is_some_and(super::doc::is_wsl_path);
        match d.save(path, lang) {
            Ok(()) => {
                // WSL (#392): `Ok` heißt „gestartet“ – das Zurücknehmen bei einem Fehler folgt mit dem Ergebnis.
                if wsl && d.disk_busy() {
                    out.pending = true;
                    self.pending_saves.insert(id, PendingSave { after, changed, format: before.1 });
                }
                Ok(out)
            }
            Err(e) => {
                if changed {
                    self.undo_format(id);
                }
                if let Some(x) = self.docs.get_mut(&id).and_then(|d| d.doc.as_mut()) {
                    x.restore_format_state(before.1);
                }
                Err(e)
            }
        }
    }

    /// *Formatieren* beim Speichern über den Sprachserver (#397): höchstens die eingestellte Frist warten (Standard
    /// 1 s); ist der Server langsamer, bleibt der Text unformatiert und ein Hinweis erscheint. Wurde schon ohne Warten
    /// gefragt (Review 3.5.0, [`EditorUi::save_format_start`]), gilt dessen Ergebnis – auch „inzwischen geändert“.
    fn save_server_format(&mut self, id: u64, prefs: &super::EditorPrefs, lang: Lang) -> Result<Option<String>, String> {
        use crate::lsp::edit::Refusal;
        use crate::lsp::formatting::FormatError;
        let result = match self.save_format_take(id) {
            Some(r) => r,
            None => self.server_format_edits(id, None, prefs.smart_format.save_wait),
        };
        match result {
            Err(FormatError::Refused(Refusal::VersionMismatch { .. })) => {
                let h = lang.t("Das Dokument wurde während des Formatierens geändert – unformatiert gespeichert.", "The document changed while formatting – saved unformatted.").to_string();
                self.set_hint(h.clone());
                Ok(Some(h))
            }
            Ok(edits) if edits.is_empty() => Ok(None),
            Ok(edits) => {
                let at = self.save_tab(id);
                let EditorUi { panes, docs, .. } = self;
                let sels = at.and_then(|(g, i)| panes.groups.get_mut(&g).and_then(|grp| grp.tabs.get_mut(i))).and_then(|t| t.view.sels.as_mut());
                let d = docs.get_mut(&id).ok_or_else(|| "gone".to_string())?;
                d.apply_format(sels, edits, false, EditOrigin::User).map(|_| None)
            }
            Err(FormatError::Timeout) => {
                let h = match lang {
                    Lang::De => format!("Der Sprachserver hat nicht innerhalb von {} ms formatiert – unformatiert gespeichert.", prefs.smart_format.save_wait.as_millis()),
                    Lang::En => format!("The language server did not format within {} ms – saved unformatted.", prefs.smart_format.save_wait.as_millis()),
                };
                self.set_hint(h.clone());
                Ok(Some(h))
            }
            Err(e) => {
                let h = format!("{} ({})", lang.t("Der Sprachserver hat nicht formatiert – unformatiert gespeichert", "The language server did not format – saved unformatted"), e.code());
                self.set_hint(h.clone());
                Err(h)
            }
        }
    }

    /// Speichern im Hintergrund (WSL, #392) ist gescheitert: die Aktionen beim Speichern zurücknehmen wie beim
    /// Speichern im UI-Thread – aber nur, solange der Text noch der gespeicherte Stand ist (hat der Nutzer
    /// weitergetippt, bleibt alles, wie es ist). `true` = zurückgenommen (oder nichts zu tun).
    pub(crate) fn rollback_pending_save(&mut self, id: u64) -> bool {
        let Some(p) = self.pending_saves.remove(&id) else { return true };
        let Some(now) = self.docs.get(&id).and_then(|d| d.doc.as_ref()).map(|x| x.state_id()) else { return true };
        if now != p.after {
            return false;
        }
        if p.changed {
            self.undo_format(id);
        }
        if let Some(x) = self.docs.get_mut(&id).and_then(|d| d.doc.as_mut()) {
            x.restore_format_state(p.format);
        }
        true
    }

    /// Den letzten Schritt (die Aktionen beim Speichern) zurücknehmen.
    fn undo_format(&mut self, id: u64) {
        let at = self.save_tab(id);
        let EditorUi { panes, docs, .. } = self;
        let view = at.and_then(|(g, i)| panes.groups.get_mut(&g).and_then(|grp| grp.tabs.get_mut(i))).and_then(|t| t.view.sels.as_mut());
        let Some(d) = docs.get_mut(&id) else { return };
        let DocEntry { doc, scratch, .. } = d;
        let Some(doc) = doc.as_mut() else { return };
        let sels: &mut Selections = match view {
            Some(s) => s,
            None => scratch,
        };
        doc.undo(sels);
    }
}

// ------------------------------------------------------------------------------------------------ Zeichnen

/// Höhe der Fortschritts- und Meldungsleisten.
pub(super) const LINE_H: f32 = 30.0;

/// Fortschrittszeile eines laufenden Laufs: Text, Balken, *Abbrechen*.
/// `large`: große Datei – das Übernehmen am Ende hält den Editor kurz an (gemessen: etwa 1,5 s bei 200 MB).
pub(super) fn progress_line(ui: &mut egui::Ui, r: egui::Rect, doc: u64, j: &UiJob, large: bool, lang: Lang, cmds: &mut Vec<Cmd>) {
    let u = style::ui();
    let p = j.job.progress();
    ui.painter().rect_filled(r, 0.0, u.info.gamma_multiply(0.12));
    let bar = egui::Rect::from_min_max(egui::pos2(r.left(), r.bottom() - 3.0), egui::pos2(r.left() + r.width() * p.clamp(0.0, 1.0), r.bottom()));
    ui.painter().rect_filled(bar, 0.0, style::accent());
    let inner = r.shrink2(egui::vec2(10.0, 3.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::right_to_left(egui::Align::Center)));
    let ui = &mut child;
    let cancelling = j.job.cancelled();
    if ui.add_enabled(!cancelling, egui::Button::new(lang.t("Abbrechen", "Cancel")).small()).clicked() {
        cmds.push(Cmd::FormatCancel(doc));
    }
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.spinner();
        let mut text = if cancelling { lang.t("Wird abgebrochen …", "Cancelling …").to_string() } else { progress_text(j.job.op, p, lang) };
        if large && !cancelling && j.job.op != Op::Validate {
            text.push_str(lang.t(" – große Datei: das Übernehmen hält den Editor am Ende kurz an", " – large file: applying the result pauses the editor briefly at the end"));
        }
        ui.add(egui::Label::new(text).truncate());
    });
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
}

/// Meldungsleiste (gültig, ungültig mit *Gehe zu*, Hinweis).
pub(super) fn note_line(ui: &mut egui::Ui, r: egui::Rect, doc: u64, n: &Note, lang: Lang, cmds: &mut Vec<Cmd>) {
    let u = style::ui();
    let (col, text) = match n {
        Note::Invalid(k, e) => (u.error, invalid_text(*k, e, lang)),
        Note::Valid(k) => (
            u.success,
            match lang {
                Lang::De => format!("Gültiges {}.", format_job::kind_name(*k)),
                Lang::En => format!("Valid {}.", format_job::kind_name(*k)),
            },
        ),
        Note::Info(s) => (u.info, s.clone()),
    };
    ui.painter().rect_filled(r, 0.0, col.gamma_multiply(0.16));
    ui.painter().line_segment([r.left_bottom(), r.right_bottom()], egui::Stroke::new(1.0_f32, col.gamma_multiply(0.5)));
    ui.painter().circle_filled(egui::pos2(r.left() + 14.0, r.center().y), 3.5, col);
    let inner = r.shrink2(egui::vec2(10.0, 3.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::right_to_left(egui::Align::Center)));
    let ui = &mut child;
    if ui.small_button(lang.t("Ausblenden", "Dismiss")).clicked() {
        cmds.push(Cmd::FormatDismiss(doc));
    }
    if let Note::Invalid(_, e) = n
        && ui.small_button(lang.t("Gehe zu", "Go to")).on_hover_text(format!("{} {}, {} {}", lang.t("Zeile", "Line"), e.line, lang.t("Spalte", "column"), e.column)).clicked()
    {
        cmds.push(Cmd::FormatGoto(doc, e.line, e.column));
    }
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.add_space(14.0);
        ui.add(egui::Label::new(text.as_str()).truncate()).on_hover_text(text.as_str());
    });
}

/// Rückfrage vor *Minify* von JSONC (Kommentare fallen weg).
pub(super) fn dialogs(ctx: &egui::Context, ed: &EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let Some(ask) = ed.fmt.ask.first().copied() else { return };
    let name = ed.docs.get(&ask.doc).map(|d| d.title(lang)).unwrap_or_default();
    let mut choice = None;
    let r = style::modal(Id::new("ed_minify_ask")).show(ctx, |ui| {
        ui.set_max_width(440.0);
        ui.heading(lang.t("JSONC minifizieren?", "Minify JSONC?"));
        ui.add_space(style::S2);
        ui.label(format!("{} {}", lang.q(&name), crate::keys::shown(lang.t("enthält Kommentare (JSONC). Minifizieren entfernt sie; Strg+Z holt sie zurück.", "contains comments (JSONC). Minifying removes them; Ctrl+Z brings them back."))));
        ui.add_space(style::S3);
        ui.horizontal(|ui| {
            if ui.button(lang.t("Minifizieren", "Minify")).clicked() {
                choice = Some(true);
            }
            if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                choice = Some(false);
            }
        });
    });
    if r.should_close() && choice.is_none() {
        choice = Some(false);
    }
    if let Some(c) = choice {
        cmds.push(Cmd::MinifyConfirm(c));
    }
}
