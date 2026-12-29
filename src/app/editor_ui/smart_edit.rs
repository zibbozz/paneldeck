//! Smart-Modus: Umbenennen (F2), Quick-Fixes (Glühbirne, Strg+.) und Formatieren über den Server (#397, 3.5.0).
//!
//! Die Anfragen stellt [`crate::lsp::client::Client`], geprüft werden die Bearbeitungen in [`crate::lsp::edit`]; hier
//! liegt, was mit den Antworten geschieht:
//! - **Umbenennen:** `prepareRename` (Bereich und Vorschlag im kleinen Eingabefeld), dann `rename`. Betrifft es nur die
//!   offene Datei, wird direkt angewendet (ein Rückgängig-Schritt), sonst zeigt eine Vorschau jede Änderung als Diff mit
//!   einem Häkchen je Datei.
//! - **Quick-Fixes:** nach einer Ruhe des Cursors (Standard 250 ms) fragt Paneldeck die Code-Aktionen der Cursorzeile
//!   (nur wenn dort eine Diagnose steht); hat der Server einen Quick-Fix, erscheint die Glühbirne am Rand. Klick, Strg+.
//!   oder das Kontextmenü zeigen die Aktionen; Aktionen mit einem Befehl des Servers bleiben ausgegraut (Paneldeck führt
//!   keine Befehle aus). `codeAction/resolve`, wenn der Server die Bearbeitung erst auf Nachfrage liefert.
//! - **Formatieren über den Server:** Alt+Umschalt+F zeigt die Änderungen erst in der Vorschau; beim Speichern
//!   ([`EditorUi::server_format_edits`]) wird höchstens die eingestellte Frist gewartet.
//!
//! Sicherheit (Entscheidungen zu #397, Teil 1 bleibt gültig): nur geprüfte Pläne; unmittelbar vor dem Anwenden prüft
//! [`crate::lsp::client::Client::check_plan`] die Stände erneut, offene Dateien müssen außerdem im Editor auf dem Stand
//! sein, den der Server kennt. Geschlossene Dateien werden in Reitern geöffnet und geändert, aber nicht gespeichert –
//! und nur, wenn die Datei auf der Platte seit dem Plan unverändert ist (gelesen im Hintergrund, nie im UI-Thread).
//! Datei-Operationen (anlegen, umbenennen, löschen) bleiben abgelehnt und stehen als abgelehnt in der Vorschau.

use super::smart::State;
use super::EditorUi;
use crate::editor::{DiffKind, DiffLine, EditOrigin, Selections};
use crate::lsp::client::{Feature, Reply};
use crate::lsp::edit::{self, EditPlan, PartKind, Refusal, Target, TextEdit};
use crate::lsp::features::{CodeAction, FeatureKind, FormatOptions, PrepareRename};
use crate::lsp::formatting::{self, Engine, FormatError};
use crate::lsp::proto::{Encoding, Pos, Span};
use crate::lsp::Key;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Größte geschlossene Datei, die für Vorschau und Prüfung gelesen wird.
const DISK_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Unveränderte Zeilen um jede Änderung in der Vorschau.
pub(super) const PREVIEW_CONTEXT: usize = 3;

fn t(de: &'static str, en: &'static str) -> &'static str {
    crate::state::t(de, en)
}

/// Wozu eine Anfrage gestellt wurde.
#[derive(Clone, Debug)]
enum Ask {
    Prepare,
    Rename { doc: u64, group: u64, name: String },
    Actions,
    Resolve { doc: u64, group: u64, rev: u64, title: String },
    Format { doc: u64, group: u64, rev: u64, selection: bool },
    /// Formatieren beim Speichern ohne Warten im UI-Thread ([`SaveFormat`]).
    SaveFormat { doc: u64, rev: u64 },
}

/// Formatieren beim Speichern über den Sprachserver, ohne die Oberfläche anzuhalten (Review 3.5.0): Bei Strg+S und
/// beim automatischen Speichern wird nur gefragt; geschrieben wird mit der Antwort bzw. nach der Frist
/// ([`EditorUi::save_formats_ready`] → `App::editor_tick`). Die Antwort gilt nur für den Stand beim Fragen – hat der
/// Nutzer inzwischen weitergetippt, wird unformatiert gespeichert (das Speichern geht nie verloren).
pub(crate) struct SaveFormat {
    ticket: u64,
    key: Key,
    /// Stand des Dokuments beim Fragen.
    rev: u64,
    deadline: Instant,
    pub path: Option<PathBuf>,
    pub origin: crate::save_actions::SaveOrigin,
    /// Änderungen als Zeichenbereiche im Text von `rev`; `None` = Anfrage läuft.
    result: Option<Result<Vec<crate::editor::TextEdit>, FormatError>>,
}

/// Kleines Eingabefeld beim Umbenennen (F2).
pub(crate) struct RenameBox {
    pub doc: u64,
    pub group: u64,
    /// Position beim Drücken von F2 (Kodierung des Servers) und Stand des Dokuments.
    pos: Pos,
    rev: u64,
    /// Bisheriger Name (Vorschlag des Servers bzw. Text im Bereich).
    pub old: String,
    pub text: String,
    /// `prepareRename` läuft noch.
    pub waiting: bool,
    /// Im nächsten Bild Fokus nehmen und alles markieren.
    pub focus: bool,
    ticket: u64,
}

#[cfg(test)]
impl RenameBox {
    /// Offenes Eingabefeld ohne Server (Tests: andere Popups schließen, sobald es offen ist).
    pub(crate) fn for_test(doc: u64, group: u64) -> Self {
        RenameBox { doc, group, pos: Pos { line: 0, character: 0 }, rev: 0, old: String::new(), text: String::new(), waiting: false, focus: false, ticket: 0 }
    }
}

/// Code-Aktionen der Cursorzeile.
pub(crate) struct Fixes {
    pub doc: u64,
    pub group: u64,
    pub line: usize,
    /// Stand des Dokuments beim Fragen.
    pub rev: u64,
    pub actions: Vec<CodeAction>,
    pub waiting: bool,
    /// Menü offen (Klick auf die Glühbirne, Strg+.); `at` = Punkt am Bildschirm (sonst am Cursor).
    pub menu: bool,
    pub at: Option<eframe::egui::Pos2>,
    ticket: u64,
}

impl Fixes {
    /// Hat der Server für eine Diagnose dieser Zeile einen Quick-Fix (Glühbirne)? Ausgegraute zählen mit.
    pub fn has_quick_fix(&self) -> bool {
        !self.waiting && self.actions.iter().any(is_quick_fix)
    }

    /// Mindestens einer davon anwendbar (die Glühbirne leuchtet dann voll).
    pub fn any_applicable(&self) -> bool {
        self.actions.iter().any(|a| is_quick_fix(a) && (a.applicable() || why_not(a).is_none()))
    }
}

/// Art `quickfix` bzw. `quickfix.…`.
pub(super) fn is_quick_fix(a: &CodeAction) -> bool {
    crate::lsp::fixall::is_quick_fix(a)
}

/// Warum eine Code-Aktion nicht geht (`None` = anwendbar oder über `codeAction/resolve` zu holen).
pub(super) fn why_not(a: &CodeAction) -> Option<String> {
    if let Some(r) = &a.disabled {
        return Some(if r.is_empty() { t("Vom Sprachserver abgeschaltet.", "Disabled by the language server.").to_string() } else { format!("{} {r}", t("Sprachserver:", "Language server:")) });
    }
    if a.command.is_some() {
        return Some(t("Führt einen Befehl des Sprachservers aus – Paneldeck führt keine Befehle von Servern aus.", "Runs a command of the language server – Paneldeck does not run server commands.").to_string());
    }
    match &a.edit {
        Some(Err(r)) => Some(refusal_text(r)),
        Some(Ok(p)) if !p.refused.is_empty() => Some(plan_refused_text(p)),
        Some(Ok(p)) if !p.applicable() => Some(t("Ändert nichts.", "Changes nothing.").to_string()),
        Some(Ok(_)) => None,
        None if a.resolvable => None,
        None => Some(t("Ändert nichts.", "Changes nothing.").to_string()),
    }
}

/// Text zu einer Ablehnung (stabiler Code in Klammern).
pub(super) fn refusal_text(r: &Refusal) -> String {
    let what = match r {
        Refusal::NotFile | Refusal::Remote | Refusal::BadPath => t("Ziel ist keine erlaubte lokale Datei", "the target is not an allowed local file"),
        Refusal::OutsideRoot => t("Datei außerhalb des Projekts", "file outside the project"),
        Refusal::VersionMismatch { .. } => t("Datei inzwischen geändert – bitte noch einmal", "file changed meanwhile – please try again"),
        Refusal::ResourceOperation => t("Dateien anlegen, umbenennen oder löschen lehnt Paneldeck ab", "Paneldeck refuses to create, rename or delete files"),
        Refusal::Overlap | Refusal::BadRange | Refusal::Duplicate | Refusal::Malformed => t("ungültige Antwort des Sprachservers", "invalid answer of the language server"),
        Refusal::TooLarge => t("zu viele Änderungen", "too many changes"),
        Refusal::NoScope => t("keine Projektwurzel", "no project root"),
    };
    format!("{} ({})", what, r.code())
}

/// Eigene Meldung samt Text des Servers (oft Englisch): der Servertext steht als Zitat dahinter, nicht mitten im Satz
/// (Klicktest 3.5.0: „Hier lässt sich nichts umbenennen: No references found at position“).
pub(super) fn with_server_text(msg: &str, server: &str) -> String {
    let server = server.trim();
    if server.is_empty() {
        return msg.to_string();
    }
    match crate::state::lang() {
        crate::state::Lang::De => format!("{msg} Sprachserver: „{server}“"),
        crate::state::Lang::En => format!("{msg} Language server: “{server}”"),
    }
}

fn plan_refused_text(p: &EditPlan) -> String {
    p.refused.first().map(|r| format!("{} {}", t("Abgelehnt:", "Refused:"), refusal_text(&r.reason))).unwrap_or_default()
}

/// Wozu eine Vorschau gezeigt wird.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PreviewKind {
    Rename(String),
    Action(String),
    Format { selection: bool },
}

/// Eine Datei der Vorschau.
pub(crate) struct PreviewFile {
    pub path: PathBuf,
    pub uri: String,
    /// Anwenden (Häkchen; nur bei mehreren Dateien abwählbar).
    pub on: bool,
    /// Offen im Editor und beim Server: Dokument, sein Stand und die Version beim Server zum Plan.
    pub doc: Option<u64>,
    rev: Option<u64>,
    version: Option<i64>,
    /// Geschlossene Datei: Inhalt auf der Platte zum Plan (im Hintergrund gelesen; `None` = noch nicht da).
    pub disk: Option<Result<Vec<u8>, String>>,
    pub edits: Vec<TextEdit>,
    /// Diff (sobald bekannt) bzw. warum nicht.
    pub lines: Option<Result<Vec<DiffLine>, String>>,
    /// (eingefügte, entfernte) Zeilen.
    pub summary: (usize, usize),
}

impl PreviewFile {
    pub fn closed(&self) -> bool {
        self.doc.is_none()
    }

    /// Fertig zum Anwenden (Diff da, ohne Fehler).
    pub fn ready(&self) -> bool {
        matches!(self.lines, Some(Ok(_)))
    }
}

/// Vorschau der Änderungen (mehrere Dateien, Ablehnungen, Formatieren über den Server).
pub(crate) struct Preview {
    pub kind: PreviewKind,
    /// Dokument und Teilung, aus denen sie kam.
    pub doc: u64,
    pub group: u64,
    key: Key,
    enc: Encoding,
    /// Geprüfter Plan (Umbenennen, Code-Aktion); beim Formatieren keiner.
    plan: Option<EditPlan>,
    pub files: Vec<PreviewFile>,
    /// Abgelehnte Teile: (Art, Adresse, Grund).
    pub refused: Vec<(PartKind, String, String)>,
    pub needs_confirmation: bool,
    rx: Option<mpsc::Receiver<Vec<(usize, Result<Vec<u8>, String>)>>>,
    apply_rx: Option<mpsc::Receiver<Vec<(usize, Result<Vec<u8>, String>)>>>,
    /// Einstellungen beim Klick auf *Anwenden* (zum Öffnen geschlossener Dateien).
    prefs: Option<super::EditorPrefs>,
    pub error: Option<String>,
}

impl Preview {
    /// Anwenden möglich: nichts abgelehnt, alle Dateien geprüft, mindestens eine gewählt, nicht schon dabei.
    pub fn can_apply(&self) -> bool {
        self.refused.is_empty() && self.files.iter().all(PreviewFile::ready) && self.files.iter().any(|f| f.on) && self.apply_rx.is_none()
    }

    pub fn applying(&self) -> bool {
        self.apply_rx.is_some()
    }

    pub fn loading(&self) -> bool {
        self.rx.is_some()
    }
}

/// Mehrere Dateien auf einmal geändert: Stand je Dokument danach (für „in allen Dateien rückgängig“).
#[derive(Clone, Debug)]
pub(crate) struct MultiUndo {
    pub docs: Vec<(u64, u64)>,
    pub label: String,
}

#[derive(Default)]
pub(crate) struct EditState {
    asked: HashMap<u64, Ask>,
    pub rename: Option<RenameBox>,
    pub fixes: Option<Fixes>,
    /// Cursor ruht: (Dokument, Zeile, Stand, seit).
    rest: Option<(u64, usize, u64, Instant)>,
    pub preview: Option<Preview>,
    pub last_multi: Option<MultiUndo>,
}

/// Text für die Vorschau und zum Vergleichen: ohne BOM, Zeilenenden als `\n`.
fn normalized(s: &str) -> String {
    s.strip_prefix('\u{feff}').unwrap_or(s).replace("\r\n", "\n").replace('\r', "\n")
}

/// Datei im Hintergrund lesen (Grenze [`DISK_MAX_BYTES`]).
fn read_disk(p: &std::path::Path) -> Result<Vec<u8>, String> {
    let m = std::fs::metadata(p).map_err(|e| e.to_string())?;
    if m.len() > DISK_MAX_BYTES {
        return Err("too large".into());
    }
    std::fs::read(p).map_err(|e| e.to_string())
}

/// Grenzen für geschlossene Dateien, die eine Bearbeitung des Servers öffnen würde (Review 3.5.0): Die Prüfung des
/// Plans ([`crate::lsp::edit`]) ist rein lexikalisch – hier zählt der **echte** Pfad (Verknüpfungen und Junctions
/// aufgelöst). `root` = Projektwurzel des Servers (nur lokal; `None` = nicht prüfen), `data` = Datenordner.
#[derive(Clone, Debug, Default)]
pub(super) struct RealBounds {
    pub root: Option<PathBuf>,
    pub data: Option<PathBuf>,
}

/// Liegt `p` wirklich unter der Wurzel und nicht im Datenordner (Hilfsthread: Plattenzugriffe)? `Err` = Grund.
pub(super) fn check_real(b: &RealBounds, p: &std::path::Path) -> Result<(), String> {
    let canon = std::fs::canonicalize(p).map_err(|e| e.to_string())?;
    if let Some(root) = &b.root {
        let r = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
        if canon == r || !canon.starts_with(&r) {
            return Err(t("liegt über eine Verknüpfung (Junction/Symlink) außerhalb des Projekts – wird nicht geändert.", "lies outside the project through a link (junction/symlink) – will not be changed.").to_string());
        }
    }
    if let Some(d) = b.data.as_ref().and_then(|d| std::fs::canonicalize(d).ok())
        && canon.starts_with(&d)
    {
        return Err(t("liegt im Datenordner von Paneldeck – wird nicht geändert.", "lies in Paneldeck's data folder – will not be changed.").to_string());
    }
    Ok(())
}

fn read_bg(list: Vec<(usize, PathBuf)>, bounds: RealBounds) -> mpsc::Receiver<Vec<(usize, Result<Vec<u8>, String>)>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(list.into_iter().map(|(i, p)| (i, check_real(&bounds, &p).and_then(|_| read_disk(&p)))).collect());
    });
    rx
}

/// Diff und Zahlen für eine Datei: Änderungen auf `before` anwenden (Positionen in `enc`).
fn diff_of(before: &str, edits: &[TextEdit], enc: Encoding) -> (Result<Vec<DiffLine>, String>, (usize, usize)) {
    match edit::apply(before, edits, enc) {
        Ok(after) => {
            let (a, b) = (normalized(before), normalized(&after));
            let s = crate::editor::diff_summary(&a, &b);
            (Ok(crate::editor::diff_lines(&a, &b, Some(PREVIEW_CONTEXT))), (s.inserted, s.deleted))
        }
        Err(r) => (Err(refusal_text(&r)), (0, 0)),
    }
}

/// `FormattingOptions` aus der Einrückung des Dokuments.
pub(super) fn format_options(doc: &crate::editor::Document) -> FormatOptions {
    let ind = doc.indent_settings();
    match ind.style {
        crate::editor::IndentStyle::Tabs => FormatOptions { tab_size: doc.tab_width().clamp(1, 64) as u32, insert_spaces: false, ..Default::default() },
        crate::editor::IndentStyle::Spaces(n) => FormatOptions { tab_size: (n as u32).clamp(1, 64), insert_spaces: true, ..Default::default() },
    }
}

impl EditorUi {
    /// Aktives Dokument der Gruppe, wenn es im Smart-Modus läuft.
    fn running_doc(&self, g: u64) -> Option<u64> {
        let d = self.panes.groups.get(&g)?.active_tab().filter(|t| t.diff.is_none())?.doc;
        matches!(self.smart.state_of(d), State::Running(_)).then_some(d)
    }

    pub(super) fn doc_rev(&self, doc: u64) -> Option<u64> {
        self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| d.revision())
    }

    /// Stand stimmt: das Dokument hat sich seit `rev` nicht geändert und der Server kennt genau diesen Stand.
    pub(super) fn in_sync(&self, doc: u64, rev: u64) -> bool {
        self.doc_rev(doc) == Some(rev) && self.smart_doc_info(doc).is_some_and(|(_, _, _, sent)| sent == rev)
    }

    // ------------------------------------------------------------------------------------------------ Umbenennen

    /// F2: Umbenennen am Cursor beginnen (Eingabefeld; mit `prepareRename`, wenn der Server es kann). Liefert einen
    /// Hinweis, wenn es nicht geht.
    pub(crate) fn smart_rename_start(&mut self, g: u64) -> Option<String> {
        let Some(doc) = self.running_doc(g) else { return Some(t("Umbenennen gibt es im Smart-Modus (Statusleiste).", "Rename works in smart mode (status bar).").to_string()) };
        let (key, uri, pos, head) = self.smart_pos(doc, g)?;
        let rev = self.doc_rev(doc)?;
        let word = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| d.slice_string(crate::editor::text::word_range_at(d.rope(), head))).unwrap_or_default();
        let ticket = self.smart_ticket();
        let c = self.smart.servers.client(&key)?;
        if !c.supports(FeatureKind::Rename) {
            return Some(t("Der Sprachserver kann nicht umbenennen.", "The language server cannot rename.").to_string());
        }
        let waiting = c.supports(FeatureKind::PrepareRename) && c.prepare_rename(&uri, pos, ticket);
        if !waiting && word.trim().is_empty() {
            return Some(t("Hier gibt es nichts umzubenennen.", "Nothing to rename here.").to_string());
        }
        if waiting {
            self.smart.edit.asked.insert(ticket, Ask::Prepare);
        }
        self.smart.edit.rename = Some(RenameBox { doc, group: g, pos, rev, old: word.clone(), text: word, waiting, focus: true, ticket });
        None
    }

    /// Eingabe bestätigt: `rename` an den Server.
    pub(crate) fn smart_rename_confirm(&mut self) -> Option<String> {
        let b = self.smart.edit.rename.take()?;
        let name = b.text.trim().to_string();
        if b.waiting || name.is_empty() || name == b.old {
            return None;
        }
        if self.doc_rev(b.doc) != Some(b.rev) {
            return Some(t("Die Datei wurde inzwischen geändert – bitte noch einmal F2.", "The file changed meanwhile – please press F2 again.").to_string());
        }
        let (key, uri, _, _) = self.smart_doc_info(b.doc)?;
        let ticket = self.smart_ticket();
        let c = self.smart.servers.client(&key)?;
        if !c.rename(&uri, b.pos, &name, ticket) {
            return Some(t("Dieser Name geht nicht (leer, mit Zeilenumbruch oder zu lang).", "This name does not work (empty, with a line break or too long).").to_string());
        }
        self.smart.edit.asked.insert(ticket, Ask::Rename { doc: b.doc, group: b.group, name });
        self.set_hint(t("Umbenennen …", "Renaming …").to_string());
        None
    }

    // ------------------------------------------------------------------------------------------------ Quick-Fixes

    /// Code-Aktionen für die Cursorzeile der Gruppe anfragen; `menu` = Menü öffnen, sobald sie da sind; `automatic` =
    /// ungefragt (Glühbirne).
    fn fix_request(&mut self, doc: u64, g: u64, menu: bool, automatic: bool) -> bool {
        let Some((key, uri, pos, head)) = self.smart_pos(doc, g) else { return false };
        let Some(d) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()) else { return false };
        let rev = d.revision();
        let line = d.char_to_line(head);
        // Auswahl (eine, nicht leer)?
        let sel = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).and_then(|t| t.view.sels.clone()).map(|mut s| {
            d.sync(&mut s);
            s
        });
        let sel = sel.filter(|s| !s.is_multi() && !s.primary().is_empty()).map(|s| s.primary().range());
        let line_len = {
            let s = d.line_string(line);
            s.trim_end_matches(['\n', '\r']).to_string()
        };
        let enc = self.smart_doc_encoding(doc).unwrap_or_default();
        let diags: Vec<crate::lsp::proto::Diagnostic> = self.smart.servers.entries.get(&key).and_then(|e| e.client.as_ref()).and_then(|c| c.diagnostics.get(&uri)).map(|fd| fd.items.iter().filter(|x| (x.range.start.line as usize) <= line && line <= x.range.end.line as usize).take(100).cloned().collect()).unwrap_or_default();
        let range = match sel {
            Some(r) => {
                let (Some((_, _, a)), Some((_, _, b))) = (self.smart_lsp_pos(doc, r.start), self.smart_lsp_pos(doc, r.end)) else { return false };
                Span { start: a, end: b }
            }
            None if !diags.is_empty() => Span { start: Pos { line: line as u32, character: 0 }, end: Pos { line: line as u32, character: enc.column_of(&line_len, usize::MAX) } },
            None => Span { start: pos, end: pos },
        };
        let ticket = self.smart_ticket();
        let Some(c) = self.smart.servers.client(&key) else { return false };
        if !c.code_actions(&uri, range, &diags, &[], automatic, ticket) {
            return false;
        }
        self.smart.edit.asked.insert(ticket, Ask::Actions);
        self.smart.edit.fixes = Some(Fixes { doc, group: g, line, rev, actions: Vec::new(), waiting: true, menu, at: None, ticket });
        true
    }

    /// Strg+. bzw. Klick auf die Glühbirne: Menü der Code-Aktionen am Cursor (fragt, wenn sie noch nicht da sind).
    pub(crate) fn smart_quick_fix(&mut self, g: u64, at: Option<eframe::egui::Pos2>) -> Option<String> {
        let Some(doc) = self.running_doc(g) else { return Some(t("Quick-Fixes gibt es im Smart-Modus (Statusleiste).", "Quick fixes work in smart mode (status bar).").to_string()) };
        let key = self.smart_doc_info(doc)?.0;
        if !self.smart.servers.client(&key).is_some_and(|c| c.supports(FeatureKind::CodeAction)) {
            return Some(t("Der Sprachserver hat keine Code-Aktionen.", "The language server has no code actions.").to_string());
        }
        let (line, rev) = self.cursor_line_rev(doc, g)?;
        if let Some(f) = self.smart.edit.fixes.as_mut()
            && f.doc == doc
            && f.group == g
            && f.line == line
            && f.rev == rev
        {
            f.menu = true;
            f.at = at;
            if !f.waiting && f.actions.is_empty() {
                f.menu = false;
                return Some(t("Hier gibt es keine Quick-Fixes.", "No quick fixes here.").to_string());
            }
            return None;
        }
        if !self.fix_request(doc, g, true, false) {
            return Some(t("Der Sprachserver hat keine Code-Aktionen.", "The language server has no code actions.").to_string());
        }
        if let Some(f) = self.smart.edit.fixes.as_mut() {
            f.at = at;
        }
        None
    }

    /// Kontextmenü geöffnet: Code-Aktionen der Cursorzeile holen (ohne das eigene Menü zu öffnen).
    pub(super) fn smart_context_opened(&mut self, g: u64) {
        let Some(doc) = self.running_doc(g) else { return };
        let Some((line, rev)) = self.cursor_line_rev(doc, g) else { return };
        if self.smart.edit.fixes.as_ref().is_some_and(|f| f.doc == doc && f.line == line && f.rev == rev) {
            return;
        }
        let key = self.smart_doc_info(doc).map(|x| x.0);
        if key.and_then(|k| self.smart.servers.entries.get(&k)).and_then(|e| e.client.as_ref()).is_some_and(|c| c.supports(FeatureKind::CodeAction)) {
            self.fix_request(doc, g, false, false);
        }
    }

    fn cursor_line_rev(&self, doc: u64, g: u64) -> Option<(usize, u64)> {
        let t = self.panes.groups.get(&g)?.active_tab()?;
        let d = self.docs.get(&doc)?.doc.as_ref()?;
        let mut s = t.view.sels.clone().unwrap_or_else(|| d.new_selections(0));
        d.sync(&mut s);
        Some((d.char_to_line(s.primary().head.min(d.len_chars())), d.revision()))
    }

    /// Einträge für Menü und Kontextmenü: (Titel, Grund für ausgegraut). `None` = keine Aktionen für diese Gruppe.
    pub(super) fn fix_entries(&self, g: u64, doc: u64) -> Option<(Vec<(String, Option<String>)>, bool)> {
        let f = self.smart.edit.fixes.as_ref().filter(|f| f.group == g && f.doc == doc)?;
        let (line, rev) = self.cursor_line_rev(doc, g)?;
        if f.line != line || f.rev != rev {
            return None;
        }
        Some((f.actions.iter().map(|a| (if a.preferred { format!("★ {}", a.title) } else { a.title.clone() }, why_not(a))).collect(), f.waiting))
    }

    /// Eine Code-Aktion gewählt (Index in den Aktionen der Cursorzeile).
    pub(crate) fn smart_fix_pick(&mut self, i: usize) -> Option<String> {
        let f = self.smart.edit.fixes.as_mut()?;
        f.menu = false;
        let (doc, g, rev) = (f.doc, f.group, f.rev);
        let a = f.actions.get(i)?.clone();
        if !self.in_sync(doc, rev) {
            self.smart.edit.fixes = None;
            return Some(t("Die Datei wurde inzwischen geändert – bitte noch einmal.", "The file changed meanwhile – please try again.").to_string());
        }
        if let Some(w) = why_not(&a) {
            return Some(w);
        }
        if a.applicable()
            && let Some(Ok(plan)) = a.edit.clone()
        {
            return self.take_plan(plan, doc, g, PreviewKind::Action(a.title.clone()));
        }
        // Bearbeitung erst über `codeAction/resolve`.
        let (key, uri, _, _) = self.smart_doc_info(doc)?;
        let ticket = self.smart_ticket();
        let c = self.smart.servers.client(&key)?;
        if !c.resolve_code_action(&uri, &a, ticket) {
            return Some(t("Der Sprachserver liefert die Änderung nicht.", "The language server does not provide the change.").to_string());
        }
        self.smart.edit.asked.insert(ticket, Ask::Resolve { doc, group: g, rev, title: a.title.clone() });
        None
    }

    /// Je Bild (aus `smart_tick`): Glühbirne (Code-Aktionen nach der Ruhe des Cursors), Eingabefeld und Menü schließen,
    /// wenn sie nicht mehr passen, Hintergrund-Lesen der Vorschau. Liefert „bald neu zeichnen“.
    pub(super) fn edit_tick(&mut self, prefs: &super::EditorPrefs, now: Instant) -> bool {
        let mut busy = self.preview_tick();
        // Eingabefeld: schließt, wenn sein Dokument nicht mehr vorn ist oder sich geändert hat.
        if let Some(b) = &self.smart.edit.rename {
            let front = self.panes.groups.get(&b.group).and_then(|g| g.active_tab()).map(|t| t.doc) == Some(b.doc);
            if !front || self.doc_rev(b.doc) != Some(b.rev) {
                self.smart.edit.rename = None;
            }
        }
        let g = self.panes.focused;
        let Some(doc) = self.running_doc(g) else {
            if self.smart.edit.fixes.as_ref().is_some_and(|f| f.group == g) {
                self.smart.edit.fixes = None;
            }
            return busy;
        };
        let Some((line, rev)) = self.cursor_line_rev(doc, g) else { return busy };
        if let Some(f) = &self.smart.edit.fixes {
            if f.doc == doc && f.group == g && f.line == line && f.rev == rev {
                return busy || f.waiting;
            }
            // Andere Zeile, anderer Stand: die alten Aktionen gelten nicht mehr.
            self.smart.edit.fixes = None;
        }
        let Some(delay) = prefs.smart_bulb else { return busy };
        // Nur, wenn auf der Cursorzeile eine Diagnose steht.
        let has_diag = self.smart.shown.get(&doc).is_some_and(|l| {
            self.docs.get(&doc).and_then(|e| e.doc.as_ref()).is_some_and(|d| l.iter().any(|s| s.line <= line && line <= d.char_to_line(s.range.end.min(d.len_chars()))))
        });
        if !has_diag {
            self.smart.edit.rest = None;
            return busy;
        }
        // Ein MCP-Lauf (#397, `smart_agent`) fragt gerade: die Glühbirne wartet, sonst bräche ihre Anfrage seine ab.
        if self.agent_running() {
            return true;
        }
        match self.smart.edit.rest {
            Some((d, l, r, since)) if d == doc && l == line && r == rev => {
                if now.duration_since(since) >= delay {
                    self.smart.edit.rest = Some((d, l, r, now + Duration::from_secs(3600)));
                    if self.fix_request(doc, g, false, true) {
                        busy = true;
                    }
                } else {
                    busy = true;
                }
            }
            _ => {
                self.smart.edit.rest = Some((doc, line, rev, now));
                busy = true;
            }
        }
        busy
    }

    // ------------------------------------------------------------------------------------------------ Formatieren

    /// Wer formatiert dieses Dokument (`selection`: nur einen Bereich)? Server, wenn die Datei im Smart-Modus ist und
    /// der Server formatiert – JSON/XML bleiben eingebaut, außer die Sprache steht auf „Server“.
    pub(crate) fn format_engine(&mut self, doc: u64, prefs: &super::EditorPrefs, selection: bool) -> Engine {
        let server = matches!(self.smart.state_of(doc), State::Running(_)) && self.smart_doc_info(doc).and_then(|(k, ..)| self.smart.servers.entries.get(&k)).and_then(|e| e.client.as_ref()).is_some_and(|c| formatting::supported(c, selection));
        let Some(e) = self.docs.get_mut(&doc) else { return Engine::Builtin };
        let lang = e.language(prefs);
        let builtin_kind = e.format_kind().is_some() || lang.as_deref().is_some_and(|l| l == "json" || l == "xml");
        let choice = lang.as_deref().and_then(|l| prefs.smart_format.formatter.get(l)).copied().unwrap_or_default();
        formatting::engine(choice, builtin_kind, server)
    }

    /// Wer formatiert das aktive Dokument der Gruppe (mit ihrer Auswahl, falls es genau eine nicht leere gibt)?
    pub(crate) fn format_engine_for_group(&mut self, g: u64, prefs: &super::EditorPrefs) -> Option<(u64, Engine)> {
        let t = self.panes.groups.get(&g)?.active_tab().filter(|t| t.diff.is_none())?;
        let (doc, sels) = (t.doc, t.view.sels.clone());
        let selection = match (self.docs.get(&doc).and_then(|e| e.doc.as_ref()), sels) {
            (Some(d), Some(mut s)) => {
                d.sync(&mut s);
                !s.is_multi() && !s.primary().is_empty()
            }
            _ => false,
        };
        Some((doc, self.format_engine(doc, prefs, selection)))
    }

    /// Alt+Umschalt+F über den Server: Anfrage stellen, die Antwort öffnet die Vorschau. Mit einer Auswahl nur sie
    /// (`rangeFormatting`). Liefert einen Hinweis.
    pub(crate) fn smart_format_start(&mut self, g: u64) -> Option<String> {
        let doc = self.running_doc(g)?;
        let sel = {
            let d = self.docs.get(&doc)?.doc.as_ref()?;
            self.panes.groups.get(&g)?.active_tab()?.view.sels.clone().and_then(|mut s| {
                d.sync(&mut s);
                (!s.is_multi() && !s.primary().is_empty()).then(|| s.primary().range())
            })
        };
        let (key, uri, _) = self.smart_sync(doc)?;
        let span = match &sel {
            Some(r) => Some(Span { start: self.smart_lsp_pos(doc, r.start)?.2, end: self.smart_lsp_pos(doc, r.end)?.2 }),
            None => None,
        };
        let opts = format_options(self.docs.get(&doc)?.doc.as_ref()?);
        let rev = self.doc_rev(doc)?;
        let ticket = self.smart_ticket();
        let c = self.smart.servers.client(&key)?;
        if !formatting::request(c, &uri, span, &opts, ticket) {
            return Some(if span.is_some() { t("Der Sprachserver kann keine Auswahl formatieren.", "The language server cannot format a selection.") } else { t("Der Sprachserver kann nicht formatieren.", "The language server cannot format.") }.to_string());
        }
        self.smart.edit.asked.insert(ticket, Ask::Format { doc, group: g, rev, selection: sel.is_some() });
        Some(t("Der Sprachserver formatiert …", "The language server is formatting …").to_string())
    }

    /// Ohne Oberfläche: das Dokument über seinen Server formatieren (ganz bzw. `range` in Zeichen) und höchstens
    /// `timeout` warten. Sendet vorher den aktuellen Text. Liefert die Änderungen als Zeichenbereiche im **jetzigen**
    /// Text (aufsteigend, ohne Überlappung; leer = schon formatiert) – angewendet wird vom Aufrufer (ein
    /// Rückgängig-Schritt, z. B. [`crate::editor::Document::apply_edits`] bzw. `DocEntry::apply_agent_edit`).
    /// Für das Speichern und später MCP `format_file`/`fix_all`.
    pub(crate) fn server_format_edits(&mut self, doc: u64, range: Option<Range<usize>>, timeout: Duration) -> Result<Vec<crate::editor::TextEdit>, FormatError> {
        let (key, uri, enc) = self.smart_sync(doc).ok_or(FormatError::Unsupported)?;
        let span = match &range {
            Some(r) => Some(Span { start: self.smart_lsp_pos(doc, r.start).ok_or(FormatError::Unsupported)?.2, end: self.smart_lsp_pos(doc, r.end).ok_or(FormatError::Unsupported)?.2 }),
            None => None,
        };
        let (opts, text) = {
            let d = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).ok_or(FormatError::Unsupported)?;
            (format_options(d), d.text())
        };
        let ticket = self.smart_ticket();
        let c = self.smart.servers.client(&key).ok_or(FormatError::Unsupported)?;
        let edits = formatting::format_blocking(c, &uri, span, &opts, ticket, timeout)?;
        let list = edit::char_edits(&text, &edits, enc).map_err(FormatError::Refused)?;
        Ok(list.into_iter().map(|(r, s)| crate::editor::TextEdit::new(r, s)).collect())
    }

    // ------------------------------------------------------------------------------------------------ Formatieren beim Speichern

    /// Formatieren beim Speichern anfragen, ohne zu warten ([`SaveFormat`]). `false` = geht nicht (kein laufender
    /// Server, kann nicht formatieren) – dann speichert der Aufrufer wie bisher (mit Warten bis zur Frist).
    pub(crate) fn save_format_start(&mut self, doc: u64, path: Option<PathBuf>, origin: crate::save_actions::SaveOrigin, wait: Duration) -> bool {
        let Some((key, uri, _)) = self.smart_sync(doc) else { return false };
        let Some((rev, opts)) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| (d.revision(), format_options(d))) else { return false };
        let ticket = self.smart_ticket();
        let Some(c) = self.smart.servers.client(&key) else { return false };
        if !formatting::supported(c, false) || !formatting::request(c, &uri, None, &opts, ticket) {
            return false;
        }
        self.smart.edit.asked.insert(ticket, Ask::SaveFormat { doc, rev });
        if let Some(old) = self.save_formats.insert(doc, SaveFormat { ticket, key, rev, deadline: Instant::now() + wait, path, origin, result: None }) {
            self.smart.edit.asked.remove(&old.ticket);
        }
        true
    }

    /// Wartet das Dokument auf das Formatieren beim Speichern (Anfrage noch offen)?
    pub(crate) fn save_format_waiting(&self, doc: u64) -> bool {
        self.save_formats.get(&doc).is_some_and(|s| s.result.is_none())
    }

    /// Liegt ein Ergebnis bereit (das nächste Speichern nimmt es)?
    pub(crate) fn save_format_ready(&self, doc: u64) -> bool {
        self.save_formats.get(&doc).is_some_and(|s| s.result.is_some())
    }

    fn save_format_reply(&mut self, r: &Reply, ticket: u64, doc: u64, rev: u64) {
        let result = match formatting::result_of(r) {
            Ok(edits) if self.in_sync(doc, rev) => {
                let enc = self.smart_doc_encoding(doc).unwrap_or_default();
                let text = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| d.text()).unwrap_or_default();
                edit::char_edits(&text, &edits, enc).map(|l| l.into_iter().map(|(r, s)| crate::editor::TextEdit::new(r, s)).collect()).map_err(FormatError::Refused)
            }
            Ok(_) => Err(FormatError::Refused(Refusal::VersionMismatch { expected: Some(rev as i64), current: self.doc_rev(doc).map(|x| x as i64) })),
            Err(e) => Err(e),
        };
        if let Some(s) = self.save_formats.get_mut(&doc).filter(|s| s.ticket == ticket && s.result.is_none()) {
            s.result = Some(result);
        }
    }

    /// Je Bild (`App::editor_tick`): Anfragen mit Antwort, nach der Frist (abgebrochen → `Timeout`) oder ohne Server
    /// mehr (→ `Unsupported`) sind fertig. Liefert (Dokument, Pfad, Auslöser) – der Aufrufer speichert jetzt; das
    /// Speichern nimmt das Ergebnis ([`EditorUi::save_format_take`]). Geschlossene Dokumente fallen weg.
    pub(crate) fn save_formats_ready(&mut self) -> Vec<(u64, Option<PathBuf>, crate::save_actions::SaveOrigin)> {
        let docs = &self.docs;
        self.save_formats.retain(|id, _| docs.contains_key(id));
        let now = Instant::now();
        let mut out = Vec::new();
        let ids: Vec<u64> = self.save_formats.keys().copied().collect();
        for id in ids {
            let Some(s) = self.save_formats.get(&id) else { continue };
            let (ticket, key, due) = (s.ticket, s.key.clone(), now >= s.deadline);
            if s.result.is_none() {
                let expects = self.smart.servers.client(&key).is_some_and(|c| c.expects(ticket));
                if expects && !due {
                    continue;
                }
                if let Some(c) = self.smart.servers.client(&key) {
                    c.cancel_ticket(ticket);
                }
                self.smart.edit.asked.remove(&ticket);
                if let Some(s) = self.save_formats.get_mut(&id) {
                    s.result = Some(Err(if expects { FormatError::Timeout } else { FormatError::Unsupported }));
                }
            }
            if let Some(s) = self.save_formats.get(&id) {
                out.push((id, s.path.clone(), s.origin));
            }
        }
        out
    }

    /// Ergebnis für das Speichern abholen (und den Eintrag entfernen). `None` = keins (oder die Anfrage lief noch – ein
    /// anderer Speicherweg wie *Schließen* wartet dann selbst; die Anfrage wird abgebrochen). Gilt nur für den Stand
    /// beim Fragen: sonst `Refused(VersionMismatch)` – gespeichert wird dann unformatiert.
    pub(super) fn save_format_take(&mut self, doc: u64) -> Option<Result<Vec<crate::editor::TextEdit>, FormatError>> {
        let s = self.save_formats.remove(&doc)?;
        let Some(result) = s.result else {
            if let Some(c) = self.smart.servers.client(&s.key) {
                c.cancel_ticket(s.ticket);
            }
            self.smart.edit.asked.remove(&s.ticket);
            return None;
        };
        let now = self.doc_rev(doc);
        if now != Some(s.rev) && result.is_ok() {
            return Some(Err(FormatError::Refused(Refusal::VersionMismatch { expected: Some(s.rev as i64), current: now.map(|x| x as i64) })));
        }
        Some(result)
    }

    // ------------------------------------------------------------------------------------------------ Antworten

    /// Antwort einsortieren (aus [`EditorUi::smart_tick`]); `false` = gehört nicht hierher.
    pub(super) fn edit_reply(&mut self, r: &Reply) -> bool {
        let ticket = match r {
            Reply::Feature { ticket, .. } | Reply::Failed { ticket, .. } => *ticket,
            _ => return false,
        };
        // Anfragen eines MCP-Laufs (#397, `smart_agent`).
        if self.agent_reply(ticket, r) {
            return true;
        }
        let Some(ask) = self.smart.edit.asked.remove(&ticket) else { return false };
        let failed = match r {
            Reply::Failed { message, .. } => Some(message.chars().take(300).collect::<String>()),
            _ => None,
        };
        let hint = match ask {
            Ask::Prepare => self.prepare_reply(ticket, r, failed),
            Ask::Rename { doc, group, name } => match (r, failed) {
                (_, Some(m)) => Some(with_server_text(t("Umbenennen ging nicht.", "Rename failed."), &m)),
                (Reply::Feature { result: Feature::Rename(Ok(p)), .. }, None) => self.take_plan(p.clone(), doc, group, PreviewKind::Rename(name)),
                (Reply::Feature { result: Feature::Rename(Err(why)), .. }, None) => Some(format!("{} {}", t("Umbenennen abgelehnt:", "Rename refused:"), refusal_text(why))),
                _ => None,
            },
            Ask::Actions => {
                let mut hint = None;
                if let Some(f) = self.smart.edit.fixes.as_mut()
                    && f.ticket == ticket
                {
                    f.waiting = false;
                    if let Reply::Feature { result: Feature::CodeActions(a), .. } = r {
                        f.actions = a.clone();
                    }
                    if f.menu && f.actions.is_empty() {
                        f.menu = false;
                        hint = Some(if failed.is_some() { t("Keine Antwort des Sprachservers.", "No answer from the language server.") } else { t("Hier gibt es keine Quick-Fixes.", "No quick fixes here.") }.to_string());
                    }
                }
                hint
            }
            Ask::Resolve { doc, group, rev, title } => match r {
                Reply::Feature { result: Feature::CodeActionResolved(Some(a)), .. } => match (why_not(a), a.edit.clone()) {
                    _ if !self.in_sync(doc, rev) => Some(t("Die Datei wurde inzwischen geändert – bitte noch einmal.", "The file changed meanwhile – please try again.").to_string()),
                    (None, Some(Ok(p))) if a.applicable() => self.take_plan(p, doc, group, PreviewKind::Action(title)),
                    (Some(w), _) => Some(w),
                    _ => Some(t("Der Sprachserver lieferte keine Änderung.", "The language server provided no change.").to_string()),
                },
                _ => Some(failed.map(|m| with_server_text(t("Die Aktion ging nicht.", "The action failed."), &m)).unwrap_or_else(|| t("Der Sprachserver lieferte keine Änderung.", "The language server provided no change.").to_string())),
            },
            Ask::Format { doc, group, rev, selection } => self.format_reply(r, doc, group, rev, selection),
            Ask::SaveFormat { doc, rev } => {
                self.save_format_reply(r, ticket, doc, rev);
                None
            }
        };
        if let Some(h) = hint {
            self.set_hint(h);
        }
        true
    }

    fn prepare_reply(&mut self, ticket: u64, r: &Reply, failed: Option<String>) -> Option<String> {
        let b = self.smart.edit.rename.as_mut().filter(|b| b.ticket == ticket)?;
        b.waiting = false;
        let doc = b.doc;
        let enc = self.smart_doc_encoding(doc).unwrap_or_default();
        match (r, failed) {
            (_, Some(m)) => {
                self.smart.edit.rename = None;
                Some(with_server_text(t("Hier lässt sich nichts umbenennen.", "Nothing can be renamed here."), &m))
            }
            (Reply::Feature { result: Feature::PrepareRename(PrepareRename::Range { range, placeholder }), .. }, None) => {
                let shown = match placeholder {
                    Some(p) => p.clone(),
                    None => self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| d.slice_string(super::smart::span_to_chars(d, *range, enc))).unwrap_or_default(),
                };
                if let Some(b) = self.smart.edit.rename.as_mut() {
                    b.old = shown.clone();
                    b.text = shown;
                    b.focus = true;
                }
                None
            }
            (Reply::Feature { result: Feature::PrepareRename(PrepareRename::DefaultBehavior), .. }, None) => None,
            _ => {
                self.smart.edit.rename = None;
                Some(t("Hier lässt sich nichts umbenennen.", "Nothing can be renamed here.").to_string())
            }
        }
    }

    fn format_reply(&mut self, r: &Reply, doc: u64, group: u64, rev: u64, selection: bool) -> Option<String> {
        let edits = match formatting::result_of(r) {
            Ok(e) => e,
            Err(FormatError::Refused(Refusal::VersionMismatch { .. })) => return Some(t("Das Dokument wurde während des Formatierens geändert – nichts wurde übernommen. Bitte noch einmal.", "The document changed while formatting – nothing was applied. Please try again.").to_string()),
            Err(FormatError::Timeout) => return Some(t("Der Sprachserver hat nicht rechtzeitig formatiert.", "The language server did not format in time.").to_string()),
            Err(FormatError::Failed(m)) => return Some(with_server_text(t("Formatieren ging nicht.", "Formatting failed."), &m)),
            Err(e) => return Some(format!("{} ({})", t("Formatieren ging nicht", "Formatting failed"), e.code())),
        };
        if !self.in_sync(doc, rev) {
            return Some(t("Das Dokument wurde während des Formatierens geändert – nichts wurde übernommen. Bitte noch einmal.", "The document changed while formatting – nothing was applied. Please try again.").to_string());
        }
        let (key, uri, enc, _) = self.smart_doc_info(doc)?;
        let before = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| d.text())?;
        let (lines, summary) = diff_of(&before, &edits, enc);
        if edits.is_empty() || (lines.is_ok() && summary == (0, 0) && edit::apply(&before, &edits, enc).as_deref() == Ok(before.as_str())) {
            return Some(t("Schon formatiert – nichts geändert.", "Already formatted – nothing changed.").to_string());
        }
        let version = self.smart.servers.entries.get(&key).and_then(|e| e.client.as_ref()).and_then(|c| c.version(&uri));
        let path = self.docs.get(&doc).and_then(|e| e.path.clone()).unwrap_or_default();
        let file = PreviewFile { path, uri, on: true, doc: Some(doc), rev: Some(rev), version, disk: None, edits, lines: Some(lines), summary };
        self.smart.edit.preview = Some(Preview { kind: PreviewKind::Format { selection }, doc, group, key, enc, plan: None, files: vec![file], refused: Vec::new(), needs_confirmation: false, rx: None, apply_rx: None, prefs: None, error: None });
        None
    }

    // ------------------------------------------------------------------------------------------------ Pläne anwenden

    /// Geprüften Plan übernehmen: nur das eigene Dokument (offen, ohne Ablehnung, ohne Bestätigung) → direkt als ein
    /// Rückgängig-Schritt; sonst die Vorschau. Liefert einen Hinweis.
    fn take_plan(&mut self, plan: EditPlan, doc: u64, group: u64, kind: PreviewKind) -> Option<String> {
        if plan.files.iter().all(|f| f.edits.is_empty()) && plan.refused.is_empty() {
            return Some(match kind {
                PreviewKind::Rename(_) => t("Nichts umzubenennen.", "Nothing to rename."),
                _ => t("Ändert nichts.", "Changes nothing."),
            }.to_string());
        }
        let (key, own_uri, enc, _) = self.smart_doc_info(doc)?;
        let only_own = plan.refused.is_empty() && !plan.needs_confirmation && plan.files.len() == 1 && matches!(&plan.files[0].target, Target::Open { uri, .. } if *uri == own_uri);
        if only_own {
            let c = self.smart.servers.client(&key)?;
            if let Err(e) = c.check_plan(&plan) {
                return Some(refusal_text(&e));
            }
            let rev = self.doc_rev(doc)?;
            if !self.in_sync(doc, rev) {
                return Some(t("Die Datei wurde inzwischen geändert – bitte noch einmal.", "The file changed meanwhile – please try again.").to_string());
            }
            return match self.apply_lsp_edits(doc, &plan.files[0].edits, enc) {
                Ok(true) => Some(match &kind {
                    PreviewKind::Rename(n) => format!("{} „{n}“ – {}", t("Umbenannt in", "Renamed to"), crate::keys::shown(t("Strg+Z macht es rückgängig.", "Ctrl+Z undoes it."))),
                    _ => crate::keys::shown(t("Quick-Fix angewendet – Strg+Z macht es rückgängig.", "Quick fix applied – Ctrl+Z undoes it.")),
                }),
                Ok(false) => Some(t("Ändert nichts.", "Changes nothing.").to_string()),
                Err(e) => Some(refusal_text(&e)),
            };
        }
        self.open_preview(plan, doc, group, key, enc, kind);
        None
    }

    /// Grenzen für geschlossene Dateien einer Bearbeitung des Servers `key` ([`RealBounds`]): seine lokale
    /// Projektwurzel (WSL nicht – dort löst der Server selbst auf) und der Datenordner.
    fn real_bounds(&self, key: &Key) -> RealBounds {
        let root = self.smart.servers.entries.get(key).and_then(|e| e.client.as_ref()).and_then(|c| c.scope.as_ref()).filter(|s| s.wsl.is_none()).map(|s| s.root.clone());
        RealBounds { root, data: self.smart.data_dir.clone() }
    }

    /// Vorschau zu einem Plan aufbauen: offene Dokumente sofort, geschlossene Dateien im Hintergrund lesen.
    fn open_preview(&mut self, plan: EditPlan, doc: u64, group: u64, key: Key, enc: Encoding, kind: PreviewKind) {
        let mut files = Vec::new();
        let mut todo = Vec::new();
        for (i, f) in plan.files.iter().enumerate() {
            let (open, version) = match &f.target {
                Target::Open { uri, version } => (self.smart_doc_by_uri(&key, uri), Some(*version)),
                Target::Closed => (None, None),
            };
            let mut pf = PreviewFile { path: f.path.clone(), uri: f.uri.clone(), on: true, doc: open, rev: None, version, disk: None, edits: f.edits.clone(), lines: None, summary: (0, 0) };
            match (open, version) {
                (Some(id), _) => {
                    if let Some(d) = self.docs.get(&id).and_then(|e| e.doc.as_ref()) {
                        pf.rev = Some(d.revision());
                        let (l, s) = diff_of(&d.text(), &f.edits, enc);
                        pf.lines = Some(l);
                        pf.summary = s;
                    }
                }
                // Beim Server offen, aber kein Dokument dazu (geschlossen inzwischen): nicht anwendbar.
                (None, Some(_)) => pf.lines = Some(Err(refusal_text(&Refusal::VersionMismatch { expected: version, current: None }))),
                (None, None) => todo.push((i, f.path.clone())),
            }
            files.push(pf);
        }
        let refused = plan.refused.iter().map(|r| (r.kind, match &r.new_uri { Some(n) => format!("{} → {n}", r.uri), None => r.uri.clone() }, refusal_text(&r.reason))).collect();
        let rx = (!todo.is_empty()).then(|| read_bg(todo, self.real_bounds(&key)));
        let needs_confirmation = plan.needs_confirmation;
        self.smart.edit.preview = Some(Preview { kind, doc, group, key, enc, plan: Some(plan), files, refused, needs_confirmation, rx, apply_rx: None, prefs: None, error: None });
    }

    /// Hintergrund-Lesen der Vorschau übernehmen (Inhalte geschlossener Dateien; beim Anwenden der erneute Blick auf
    /// die Platte). Liefert „bald neu zeichnen“.
    fn preview_tick(&mut self) -> bool {
        let Some(p) = self.smart.edit.preview.as_mut() else { return false };
        let mut busy = false;
        if let Some(rx) = &p.rx {
            match rx.try_recv() {
                Ok(v) => {
                    p.rx = None;
                    for (i, r) in v {
                        let Some(f) = p.files.get_mut(i) else { continue };
                        match &r {
                            Ok(b) => match std::str::from_utf8(b) {
                                Ok(s) => {
                                    let (l, sm) = diff_of(s, &f.edits, p.enc);
                                    f.lines = Some(l);
                                    f.summary = sm;
                                }
                                Err(_) => f.lines = Some(Err(t("Kein UTF-8 – wird nicht geändert.", "Not UTF-8 – will not be changed.").to_string())),
                            },
                            Err(e) => f.lines = Some(Err(format!("{} {e}", t("Nicht lesbar:", "Cannot read:")))),
                        }
                        f.disk = Some(r);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => busy = true,
                Err(mpsc::TryRecvError::Disconnected) => p.rx = None,
            }
        }
        if let Some(rx) = &p.apply_rx {
            match rx.try_recv() {
                Ok(v) => {
                    p.apply_rx = None;
                    self.preview_finish(v);
                }
                Err(mpsc::TryRecvError::Empty) => busy = true,
                Err(mpsc::TryRecvError::Disconnected) => p.apply_rx = None,
            }
        }
        busy
    }

    /// Stände prüfen (unmittelbar vor dem Anwenden): Plan beim Server, offene Dokumente unverändert und beim Server
    /// auf demselben Stand.
    fn preview_check(&self) -> Result<(), String> {
        let p = self.smart.edit.preview.as_ref().ok_or_else(String::new)?;
        let c = self.smart.servers.entries.get(&p.key).and_then(|e| e.client.as_ref()).ok_or_else(|| t("Der Sprachserver läuft nicht mehr.", "The language server is no longer running.").to_string())?;
        if let Some(plan) = &p.plan {
            c.check_plan(plan).map_err(|e| refusal_text(&e))?;
        }
        for f in p.files.iter().filter(|f| f.on) {
            if let Some(id) = f.doc {
                let now = c.versions().get(&f.uri).copied();
                let ok = f.rev.is_some_and(|r| self.in_sync(id, r)) && now == f.version;
                if !ok {
                    return Err(format!("{}: {}", f.path.display(), refusal_text(&Refusal::VersionMismatch { expected: f.version, current: now })));
                }
            }
        }
        Ok(())
    }

    /// *Anwenden* in der Vorschau: Stände prüfen, geschlossene Dateien im Hintergrund erneut lesen, dann anwenden.
    pub(crate) fn preview_apply(&mut self, prefs: &super::EditorPrefs) {
        let Some(p) = self.smart.edit.preview.as_mut() else { return };
        p.prefs = Some(prefs.clone());
        if !p.can_apply() {
            return;
        }
        if let Err(e) = self.preview_check() {
            if let Some(p) = self.smart.edit.preview.as_mut() {
                p.error = Some(e);
            }
            return;
        }
        let bounds = match self.smart.edit.preview.as_ref() {
            Some(p) => self.real_bounds(&p.key),
            None => return,
        };
        let Some(p) = self.smart.edit.preview.as_mut() else { return };
        let closed: Vec<(usize, PathBuf)> = p.files.iter().enumerate().filter(|(_, f)| f.on && f.closed()).map(|(i, f)| (i, f.path.clone())).collect();
        if closed.is_empty() {
            self.preview_finish(Vec::new());
        } else {
            p.error = None;
            p.apply_rx = Some(read_bg(closed, bounds));
        }
    }

    /// Anwenden nach dem erneuten Blick auf die Platte (`disk_now` je geschlossener Datei): alles prüfen, dann jedes
    /// Dokument als ein Rückgängig-Schritt ändern. Geschlossene Dateien öffnen sich in Reitern und bleiben ungespeichert.
    fn preview_finish(&mut self, disk_now: Vec<(usize, Result<Vec<u8>, String>)>) {
        let fail = |ed: &mut EditorUi, msg: String| {
            if let Some(p) = ed.smart.edit.preview.as_mut() {
                p.error = Some(msg);
            }
        };
        if let Err(e) = self.preview_check() {
            return fail(self, e);
        }
        let Some(p) = self.smart.edit.preview.as_ref() else { return };
        let enc = p.enc;
        let (origin, origin_group) = (p.doc, p.group);
        // Geschlossene Dateien: auf der Platte unverändert seit dem Plan?
        for (i, now) in &disk_now {
            let Some(f) = p.files.get(*i) else { continue };
            let same = matches!((&f.disk, now), (Some(Ok(a)), Ok(b)) if a == b);
            if !same {
                let msg = format!("{}: {}", f.path.display(), t("auf der Platte geändert seit der Vorschau – nichts wurde übernommen. Bitte noch einmal.", "changed on disk since the preview – nothing was applied. Please try again."));
                return fail(self, msg);
            }
        }
        let jobs: Vec<(PathBuf, Option<u64>, Option<Vec<u8>>, Vec<TextEdit>)> = p.files.iter().filter(|f| f.on).map(|f| (f.path.clone(), f.doc, f.disk.clone().and_then(Result::ok), f.edits.clone())).collect();
        let kind = p.kind.clone();
        let prefs = p.prefs.clone().unwrap_or_default();
        // Geschlossene Dateien öffnen (in Reitern) und prüfen: nicht verändert im Editor, Inhalt wie auf der Platte.
        let mut work: Vec<(u64, Vec<TextEdit>)> = Vec::new();
        for (path, doc, disk, edits) in jobs {
            let id = match doc {
                Some(id) => id,
                None => {
                    let id = self.open_path(&path, false);
                    if let Some(e) = self.docs.get_mut(&id) {
                        e.ensure_loaded_now(&prefs);
                    }
                    let Some(e) = self.docs.get(&id) else { continue };
                    let want = disk.as_deref().and_then(|b| std::str::from_utf8(b).ok()).map(normalized);
                    let have = e.text().map(|s| normalized(&s));
                    if e.dirty() || e.disk_conflict || want.is_none() || want != have {
                        let msg = format!("{}: {}", path.display(), t("im Editor anders als auf der Platte (ungespeicherte Änderungen?) – nichts wurde übernommen.", "differs in the editor from the disk (unsaved changes?) – nothing was applied."));
                        self.show_doc(origin, false);
                        return fail(self, msg);
                    }
                    id
                }
            };
            work.push((id, edits));
        }
        // Alle Bereiche gegen den jetzigen Text prüfen, bevor etwas geändert wird (alles oder nichts).
        for (id, edits) in &work {
            let text = self.docs.get(id).and_then(|e| e.text()).unwrap_or_default();
            if let Err(e) = edit::char_edits(&text, edits, enc) {
                let name = self.docs.get(id).and_then(|e| e.path.clone()).map(|p| p.display().to_string()).unwrap_or_default();
                self.show_doc(origin, false);
                return fail(self, format!("{name}: {}", refusal_text(&e)));
            }
        }
        let mut changed: Vec<(u64, u64)> = Vec::new();
        for (id, edits) in &work {
            if let Ok(true) = self.apply_lsp_edits(*id, edits, enc)
                && let Some(s) = self.docs.get(id).and_then(|e| e.doc.as_ref()).map(|d| d.state_id())
            {
                changed.push((*id, s));
            }
        }
        // Zurück zum Ausgangsdokument in seiner Teilung (geöffnete Dateien liegen als Reiter dahinter).
        if self.panes.groups.contains_key(&origin_group) {
            self.panes.focused = origin_group;
        }
        if self.docs.contains_key(&origin) {
            self.show_doc(origin, false);
        }
        self.smart.edit.preview = None;
        // Klicktest 3.5.0: Tastatur zurück in den Editor (Strg+Z wirkte sonst erst nach einem Klick in den Text).
        self.want_focus = true;
        let n = changed.len();
        let what = match &kind {
            PreviewKind::Rename(name) => format!("{} „{name}“", t("Umbenannt in", "Renamed to")),
            PreviewKind::Action(title) => format!("„{title}“"),
            PreviewKind::Format { .. } => t("Formatiert", "Formatted").to_string(),
        };
        let msg = if n > 1 {
            self.smart.edit.last_multi = Some(MultiUndo { docs: changed, label: what.clone() });
            match crate::state::lang() {
                crate::state::Lang::De => crate::keys::shown(&format!("{what} – {n} Dateien geändert, nicht gespeichert. Strg+Z je Datei oder im Kontextmenü „In allen Dateien rückgängig“.")),
                crate::state::Lang::En => crate::keys::shown(&format!("{what} – {n} files changed, not saved. Ctrl+Z per file, or “Undo in all files” in the context menu.")),
            }
        } else if n == 1 {
            format!("{what} – {}", crate::keys::shown(t("Strg+Z macht es rückgängig.", "Ctrl+Z undoes it.")))
        } else {
            t("Ändert nichts.", "Changes nothing.").to_string()
        };
        self.set_hint(msg);
    }

    /// Änderungen eines Servers (Positionen in `enc`) auf ein Dokument anwenden: ein Rückgängig-Schritt, die Cursor
    /// einer Ansicht, die es zeigt, folgen dem Text.
    fn apply_lsp_edits(&mut self, doc: u64, edits: &[TextEdit], enc: Encoding) -> Result<bool, Refusal> {
        self.apply_lsp_edits_joined(doc, edits, enc, false)
    }

    /// Wie [`EditorUi::apply_lsp_edits`]; `join` = ein Rückgängig-Schritt mit der Änderung davor (Formatieren beim
    /// Tippen: das getippte Zeichen und was der Server danach ändert, #436).
    pub(super) fn apply_lsp_edits_joined(&mut self, doc: u64, edits: &[TextEdit], enc: Encoding, join: bool) -> Result<bool, Refusal> {
        self.with_doc_sels(doc, |d, sels| {
            let r = edit::apply_to_document(d, sels, edits, enc, EditOrigin::User);
            let changed = matches!(r, Ok(true));
            if changed && join {
                d.join_undo_last(2);
            }
            (r, changed)
        })
        .unwrap_or(Err(Refusal::NoScope))
    }

    /// Das Dokument und die Auswahlen der Ansicht, die es zeigt (die fokussierte Gruppe zuerst, sonst die Auswahlen
    /// des Dokuments), für eine Änderung durch den Smart-Modus. `f` liefert sein Ergebnis und ob der Text geändert wurde
    /// (dann gilt es als Eingabe des Nutzers).
    pub(super) fn with_doc_sels<R>(&mut self, doc: u64, f: impl FnOnce(&mut crate::editor::Document, &mut Selections) -> (R, bool)) -> Option<R> {
        let at = self.panes.groups.get(&self.panes.focused).and_then(|g| g.find(doc)).map(|i| (self.panes.focused, i)).or_else(|| self.panes.tabs_of(doc).first().copied());
        let EditorUi { panes, docs, .. } = self;
        let view = at.and_then(|(g, i)| panes.groups.get_mut(&g).and_then(|grp| grp.tabs.get_mut(i))).map(|t| &mut t.view);
        let e = docs.get_mut(&doc)?;
        let super::doc::DocEntry { doc: d, scratch, .. } = e;
        let d = d.as_mut()?;
        let sels: &mut Selections = match view.and_then(|v| {
            v.reveal = true;
            v.sels.as_mut()
        }) {
            Some(s) => s,
            None => scratch,
        };
        d.sync(sels);
        let (r, changed) = f(d, sels);
        if changed {
            e.on_user_edit();
        }
        Some(r)
    }

    /// „In allen Dateien rückgängig“: die letzte Änderung über mehrere Dateien zurücknehmen – nur, wenn jede Datei noch
    /// genau auf dem Stand danach ist (sonst bleibt alles, wie es ist).
    pub(crate) fn smart_undo_multi(&mut self) -> String {
        let Some(m) = self.smart.edit.last_multi.clone() else { return t("Nichts rückgängig zu machen.", "Nothing to undo.").to_string() };
        if !self.multi_undo_ready() {
            return crate::keys::shown(t("Eine der Dateien wurde danach geändert oder geschlossen – bitte je Datei mit Strg+Z.", "One of the files was changed or closed afterwards – please undo per file with Ctrl+Z."));
        }
        for (id, _) in &m.docs {
            let at = self.panes.tabs_of(*id).first().copied();
            let EditorUi { panes, docs, .. } = self;
            let view = at.and_then(|(g, i)| panes.groups.get_mut(&g).and_then(|grp| grp.tabs.get_mut(i))).and_then(|t| t.view.sels.as_mut());
            let Some(super::doc::DocEntry { doc: Some(d), scratch, .. }) = docs.get_mut(id) else { continue };
            let sels: &mut Selections = match view {
                Some(s) => s,
                None => scratch,
            };
            d.undo(sels);
        }
        self.smart.edit.last_multi = None;
        format!("{} – {}", m.label, t("in allen Dateien rückgängig gemacht.", "undone in all files."))
    }

    /// Geht „In allen Dateien rückgängig“ noch?
    pub(super) fn multi_undo_ready(&self) -> bool {
        self.smart.edit.last_multi.as_ref().is_some_and(|m| m.docs.iter().all(|(id, s)| self.docs.get(id).and_then(|e| e.doc.as_ref()).is_some_and(|d| d.state_id() == *s)))
    }
}

/// Farbe einer Diff-Zeile in der Vorschau: (Zeichen, eingefügt).
pub(super) fn diff_mark(k: DiffKind) -> (&'static str, Option<bool>) {
    match k {
        DiffKind::Equal => (" ", None),
        DiffKind::Insert => ("+", Some(true)),
        DiffKind::Delete => ("−", Some(false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::edit::Refused;
    use serde_json::json;

    /// Review 3.5.0: geschlossene Dateien einer Server-Bearbeitung nur, wenn der echte Pfad im Projekt liegt (keine
    /// Junction hinaus) und nicht im Datenordner.
    #[test]
    fn closed_files_must_really_lie_in_the_project_and_not_in_the_data_folder() {
        let base = std::env::temp_dir().join(format!("pd-realpath-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (proj, outside, data) = (base.join("proj"), base.join("outside"), base.join("proj").join("paneldeck-data"));
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(proj.join("src").join("a.rs"), "a").unwrap();
        std::fs::write(outside.join("secret"), "s").unwrap();
        std::fs::write(data.join("settings.json"), "{}").unwrap();
        let b = RealBounds { root: Some(proj.clone()), data: Some(data.clone()) };
        assert_eq!(check_real(&b, &proj.join("src").join("a.rs")), Ok(()));
        assert!(check_real(&b, &proj.join("src").join("..").join("..").join("outside").join("secret")).is_err_and(|e| e.contains("project") || e.contains("Projekt")));
        assert!(check_real(&b, &data.join("settings.json")).is_err_and(|e| e.contains("data folder") || e.contains("Datenordner")));
        assert!(check_real(&b, &proj.join("missing.rs")).is_err(), "nicht da: nicht lesbar");
        // ohne Wurzel (WSL) nur der Datenordner
        let nb = RealBounds { root: None, data: Some(data.clone()) };
        assert_eq!(check_real(&nb, &outside.join("secret")), Ok(()));
        // Junction im Projekt, die hinaus zeigt (unter Windows ohne Adminrechte anlegbar)
        #[cfg(windows)]
        {
            let sys = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
            let ok = std::process::Command::new(sys.join("System32").join("cmd.exe")).args(["/d", "/c", "mklink", "/J"]).arg(proj.join("shared")).arg(&outside).output().is_ok_and(|o| o.status.success());
            if ok {
                assert!(proj.join("shared").join("secret").is_file());
                assert!(check_real(&b, &proj.join("shared").join("secret")).is_err_and(|e| e.contains("project") || e.contains("Projekt")));
                let _ = std::fs::remove_dir(proj.join("shared"));
            } else {
                eprintln!("mklink /J ging nicht – Junction-Teil übersprungen");
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    fn action(v: serde_json::Value, plan: Result<EditPlan, Refusal>) -> CodeAction {
        let mut p = |_: &serde_json::Value| plan.clone();
        crate::lsp::features::parse_code_action(&v, &mut p, true).unwrap()
    }

    #[test]
    fn code_actions_say_why_they_are_greyed_out() {
        let ok_plan = EditPlan { files: vec![], refused: vec![], needs_confirmation: false };
        let cmd = action(json!({"title": "Run", "command": "x.run"}), Ok(ok_plan.clone()));
        assert!(why_not(&cmd).is_some_and(|w| w.contains("command") || w.contains("Befehl")), "Befehle führt Paneldeck nie aus");
        let off = action(json!({"title": "Off", "disabled": {"reason": "nope"}}), Ok(ok_plan.clone()));
        assert!(why_not(&off).is_some_and(|w| w.contains("nope")));
        let lazy = action(json!({"title": "Lazy", "kind": "quickfix", "data": 1}), Ok(ok_plan.clone()));
        assert_eq!(why_not(&lazy), None, "über resolve zu holen");
        assert!(is_quick_fix(&lazy));
        let empty = action(json!({"title": "Empty", "kind": "quickfix.x", "edit": {"changes": {}}}), Ok(ok_plan.clone()));
        assert!(is_quick_fix(&empty) && why_not(&empty).is_some(), "ändert nichts");
        let res = EditPlan { refused: vec![Refused { kind: PartKind::Create, uri: "file:///c:/p/x".into(), new_uri: None, reason: Refusal::ResourceOperation }], ..ok_plan };
        let file_op = action(json!({"title": "Create", "kind": "refactor", "edit": {"changes": {}}}), Ok(res));
        assert!(why_not(&file_op).is_some_and(|w| w.contains("resource_operation")), "Datei-Operationen abgelehnt");
        assert!(!is_quick_fix(&file_op));
        let bad = action(json!({"title": "Bad", "edit": {"changes": {}}}), Err(Refusal::OutsideRoot));
        assert!(why_not(&bad).is_some_and(|w| w.contains("outside_root")));
        let f = Fixes { doc: 1, group: 1, line: 0, rev: 1, actions: vec![cmd.clone()], waiting: false, menu: false, at: None, ticket: 1 };
        assert!(!f.has_quick_fix(), "nur Quick-Fixes zeigen die Glühbirne");
        let f2 = Fixes { actions: vec![lazy, cmd], ..f };
        assert!(f2.has_quick_fix() && f2.any_applicable());
    }

    #[test]
    fn previews_normalize_line_endings_and_count_changes() {
        let te = |l: u32, a: u32, b: u32, s: &str| TextEdit { range: Span { start: Pos { line: l, character: a }, end: Pos { line: l, character: b } }, new_text: s.into() };
        let (lines, sum) = diff_of("\u{feff}fn a() {}\r\nfn b() {}\r\n", &[te(1, 3, 4, "beta")], Encoding::Utf16);
        let lines = lines.unwrap();
        assert_eq!(sum, (1, 1));
        assert!(lines.iter().any(|l| l.kind == DiffKind::Insert && l.text == "fn beta() {}"));
        assert!(lines.iter().all(|l| !l.text.contains('\r')));
        let (bad, _) = diff_of("abc", &[te(0, 0, 2, "x"), te(0, 1, 3, "y")], Encoding::Utf16);
        assert!(bad.is_err_and(|e| e.contains("overlap")));
        assert_eq!(normalized("\u{feff}a\r\nb\rc"), "a\nb\nc");
        let mut d = crate::editor::Document::from_text("x");
        let o = format_options(&d);
        assert!(o.tab_size >= 1);
        d.set_indent_settings(crate::editor::IndentSettings { style: crate::editor::IndentStyle::Tabs, tab_width: 8, source: Default::default() });
        assert!(!format_options(&d).insert_spaces);
    }
}
