//! Ausführen per Klick und Tests (#369) im Editor: ▶ mit Ziel-Auswahl in der Reiterleiste, Anzeige des letzten Laufs in
//! der Statusleiste, Bereich „Tests“, Fehler der Läufe in der Problemliste. Zeichnet nur den Stand, den die App je Bild
//! hinterlegt ([`RunView`]); Klicks gehen als [`RunCmd`] zurück (`run_ui::run_cmd`).

use super::view::Cmd;
use super::EditorUi;
use crate::run::matchers::{Problem, Severity};
use crate::run::tests_tree::{Case, Status};
use crate::run::{duration_text, Kind, Outcome, Role, Target};
use crate::state::Lang;
use crate::style::{self, Icon};
use eframe::egui::{self, Color32, Id, RichText, Sense, Ui, Vec2};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Befehle rund um Läufe.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RunCmd {
    /// Aktuelle Datei (F5).
    File,
    /// Auswahl bzw. Zeile in die REPL (Strg+F5).
    Selection,
    /// Ziel über seine Kennung.
    Target(String),
    /// Zuletzt gestartetes Ziel.
    Last,
    /// Lauf stoppen bzw. neu starten (`None` = der aktuelle).
    Stop(Option<u64>),
    Restart(Option<u64>),
    /// Terminal eines Laufs zeigen.
    Show(u64),
    CloseFinished,
    /// Ziele neu erkennen.
    Scan,
    ToggleTests,
    RefreshTests,
    TestAtCursor,
    /// Einzelner Test: Ziel, Suite, Name.
    Test(String, String, String),
    RerunFailed(String),
    /// „Mit Werkzeug ermitteln“.
    List(String),
    /// Datei an einer Zeile (ab 1) öffnen.
    Open(PathBuf, u32),
    /// Datei aus einem Testbericht (Ziel, Datei wie dort genannt, Zeile).
    Goto(String, String, u32),
    /// Shell eines Ziels bzw. einer Sprache (`None` = Standard).
    Shell(String, Option<String>),
    LanguageShell(String, Option<String>),
    Configs,
    KeepAsProcess(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowState {
    Running,
    Stopping,
    Done(Outcome),
}

/// Ein Lauf für die Statusleiste.
#[derive(Clone, Debug)]
pub(crate) struct RunRow {
    pub run: u64,
    pub session: u64,
    pub label: String,
    pub state: RowState,
    pub ms: u64,
}

/// Fehler aus der Ausgabe eines Laufs.
#[derive(Clone, Debug)]
pub(crate) struct ProblemRow {
    pub source: String,
    pub file: PathBuf,
    pub problem: Problem,
}

/// Tests eines Test-Ziels.
#[derive(Clone, Debug)]
pub(crate) struct TestGroup {
    pub target: String,
    pub label: String,
    pub cases: Vec<Case>,
    pub loading: bool,
    pub can_list: bool,
}

/// Stand für die Anzeige.
#[derive(Default)]
pub(crate) struct RunView {
    pub root: Option<PathBuf>,
    pub targets: Arc<Vec<Target>>,
    /// Gefundenes Programm mit Pfad je Ziel.
    pub programs: Arc<BTreeMap<String, String>>,
    /// Paket der aktuellen Datei (steht in der Auswahl oben).
    pub package: Option<String>,
    pub scanning: bool,
    pub truncated: bool,
    pub trusted: bool,
    pub last: String,
    pub rows: Vec<RunRow>,
    pub problems: Vec<ProblemRow>,
    /// Letztes Ergebnis je Ziel: erfolgreich, Dauer.
    pub marks: HashMap<String, (bool, u64)>,
    pub shells: Vec<(String, String)>,
    pub target_shells: BTreeMap<String, String>,
    pub language_shells: BTreeMap<String, String>,
    pub tests_open: bool,
    pub tests: Vec<TestGroup>,
    /// Problemliste: nur Smart-Modus (1), nur Läufe (2), alles (0).
    pub problem_filter: u8,
    /// Hinweis „Letztes Ziel ausführen“ in der Statusleiste.
    pub offer_last: bool,
    filter: String,
    test_filter: String,
    closed: HashSet<String>,
    sel: Option<(String, String, String)>,
}

impl EditorUi {
    pub(in crate::app) fn editor_root_ref(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Datei des aktiven Text-Reiters.
    pub(in crate::app) fn active_run_file(&self) -> Option<PathBuf> {
        self.docs.get(&self.active_file_doc()?)?.path.clone()
    }

    pub(in crate::app) fn active_run_text(&self) -> Option<String> {
        self.docs.get(&self.active_file_doc()?)?.text()
    }

    /// Zeile des Cursors (ab 1) und Auswahl.
    pub(in crate::app) fn run_cursor(&self) -> Option<(u32, Option<String>)> {
        self.active_file_doc()?;
        let (v, d) = self.focused_view_and_doc()?;
        let doc = d.doc.as_ref()?;
        let line = v.sels.as_ref().map_or(0, |s| doc.char_to_line(s.primary().head.min(doc.len_chars())));
        Some((line as u32 + 1, v.selected_text(d)))
    }

    pub(in crate::app) fn run_selection_or_line(&self) -> Option<String> {
        let (line, sel) = self.run_cursor()?;
        let (_, d) = self.focused_view_and_doc()?;
        sel.or_else(|| Some(d.doc.as_ref()?.line_string(line as usize - 1)))
    }

    /// Ungespeicherte Dateien unter `root`: Kennung und ob ein Agent sie geändert hat.
    pub(in crate::app) fn run_dirty_docs(&self, root: &Path) -> Vec<(u64, bool)> {
        self.docs.iter().filter(|(_, d)| d.dirty() && d.path.as_ref().is_some_and(|p| crate::lsp::trust::within(root, p))).map(|(id, d)| (*id, d.agent_edited)).collect()
    }

    pub(in crate::app) fn run_hint(&mut self, t: &str) {
        self.set_hint(t.to_string());
    }
}

/// Gibt es für den aktiven Reiter der Teilung etwas auszuführen?
pub(super) fn has_button(ed: &EditorUi, g: u64) -> bool {
    use crate::app::tutorial::{wants, Spot};
    if ed.panes.focused == g && (wants(Spot::EditorRun) || wants(Spot::EditorRunMenu)) {
        return true;
    }
    let Some(t) = ed.panes.groups.get(&g).and_then(|grp| grp.active_tab()) else { return false };
    if t.image.is_some() || t.diff.is_some() {
        return false;
    }
    let Some(p) = ed.docs.get(&t.doc).and_then(|d| d.path.as_ref()) else { return false };
    crate::run::file::runnable(p) || (ed.panes.focused == g && !ed.run.targets.is_empty())
}

/// ▶ und ▾ in der Reiterleiste. `focused`: Teilung mit dem Fokus (für das Tutorial).
pub(super) fn buttons(ui: &mut Ui, ed: &mut EditorUi, g: u64, focused: bool, lang: Lang, cmds: &mut Vec<Cmd>) {
    use crate::app::tutorial::{Spot, TutMark};
    let menu = style::icon_btn_small(ui, Icon::Down, lang.t("Ziele, Tests und Konfigurationen", "Targets, tests and configurations"));
    let menu = if focused { menu.spot(Spot::EditorRunMenu) } else { menu };
    if menu.clicked() {
        cmds.push(Cmd::FocusGroup(g));
        cmds.push(Cmd::Run(RunCmd::Scan));
    }
    egui::Popup::menu(&menu).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| target_menu(ui, ed, lang, cmds));
    let play = style::icon_btn_small(ui, Icon::Play, lang.t("Aktuelle Datei ausführen (F5)", "Run current file (F5)"));
    let play = if focused { play.spot(Spot::EditorRun) } else { play };
    if play.clicked() {
        cmds.push(Cmd::FocusGroup(g));
        cmds.push(Cmd::Run(RunCmd::File));
    }
}

/// Reihenfolge und Überschrift der Pakete: das der aktuellen Datei zuerst, dann die Wurzel, dann alphabetisch.
fn groups(targets: &[Target], package: Option<&str>) -> Vec<String> {
    let mut v: Vec<String> = targets.iter().map(|t| t.group.clone()).collect();
    v.sort();
    v.dedup();
    v.sort_by_key(|g| (package != Some(g.as_str()), g != "."));
    v
}

fn target_menu(ui: &mut Ui, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    ui.set_min_width(320.0);
    ui.set_max_width(460.0);
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    let u = style::ui();
    let mut run = |ui: &mut Ui, c: RunCmd, close: bool| {
        cmds.push(Cmd::Run(c));
        if close {
            ui.close();
        }
    };
    let ext = ed.active_run_file().and_then(|p| p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()));
    let v = &mut ed.run;
    ui.horizontal(|ui| {
        if ui.button(lang.t("Aktuelle Datei", "Current file")).on_hover_text("F5").clicked() {
            run(ui, RunCmd::File, true);
        }
        if ui.button(lang.t("Test am Cursor", "Test at cursor")).clicked() {
            run(ui, RunCmd::TestAtCursor, true);
        }
        let last = v.targets.iter().find(|t| t.id == v.last);
        if let Some(t) = last
            && ui.button(format!("↻ {}", crate::mcp::short(&t.label(), 30))).on_hover_text(lang.t("Letztes Ziel ausführen", "Run last target")).clicked()
        {
            run(ui, RunCmd::Last, true);
        }
    });
    ui.separator();
    if v.targets.len() > 12 {
        ui.add(egui::TextEdit::singleline(&mut v.filter).hint_text(lang.t("Ziele filtern", "Filter targets")).desired_width(f32::INFINITY));
    }
    if !v.trusted && v.root.is_some() {
        ui.label(RichText::new(lang.t("Ordner noch nicht vertraut: Beim ersten Start fragt Paneldeck nach.", "Folder not trusted yet: Paneldeck asks on the first start.")).small().color(u.warning));
    }
    let f = v.filter.to_lowercase();
    egui::ScrollArea::vertical().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
        if v.targets.is_empty() {
            let t = if v.scanning { lang.t("Ziele werden erkannt …", "Detecting targets …") } else { lang.t("Keine Projektziele gefunden.", "No project targets found.") };
            ui.label(RichText::new(t).small().color(style::dim(ui)));
        }
        for g in groups(&v.targets, v.package.as_deref()) {
            let hit: Vec<&Target> = v.targets.iter().filter(|t| t.group == g && (f.is_empty() || t.label().to_lowercase().contains(&f) || t.kind.id().contains(&f))).collect();
            if hit.is_empty() {
                continue;
            }
            let head = if g == "." { lang.t("Projekt", "Project").to_string() } else { g.clone() };
            ui.label(RichText::new(head).small().strong().color(style::dim(ui)));
            for t in hit {
                let mark = match v.marks.get(&t.id) {
                    Some((true, _)) => "✓",
                    Some((false, _)) => "✗",
                    None => "▶",
                };
                let r = ui.add_enabled(t.disabled.is_none(), egui::Button::new(format!("{mark} {}  ·  {}", t.name, kind_label(t, lang))).frame(false).min_size(Vec2::new(ui.available_width(), 20.0)));
                let mut tip = crate::mcp::short(&t.command_text(), 300);
                if let Some(p) = v.programs.get(&t.id) {
                    tip.push_str(&format!("\n{p}"));
                }
                if let Some((_, ms)) = v.marks.get(&t.id) {
                    tip.push_str(&format!("\n{}: {}", lang.t("Letzter Lauf", "Last run"), duration_text(*ms)));
                }
                tip.push_str(&format!("\n{}\n{}", t.source.display(), lang.t("Rechtsklick: Shell, ermitteln, als Prozess behalten", "Right-click: shell, detect, keep as process")));
                let r = r.on_hover_text(tip);
                let r = match &t.disabled {
                    Some((de, en)) => r.on_disabled_hover_text(if lang == Lang::De { de } else { en }),
                    None => r,
                };
                if r.clicked() {
                    run(ui, RunCmd::Target(t.id.clone()), true);
                }
                r.context_menu(|ui| {
                    ui.menu_button(lang.t("Shell für dieses Ziel", "Shell for this target"), |ui| {
                        if let Some(s) = shell_items(ui, &v.shells, v.target_shells.get(&t.id), lang) {
                            run(ui, RunCmd::Shell(t.id.clone(), s), true);
                        }
                    });
                    if crate::run::listing::command(t).is_some()
                        && ui.button(lang.t("Mit Werkzeug ermitteln", "Detect with tool")).on_hover_text(lang.t("Startet das Werkzeug zum Auflisten – das führt Code des Projekts aus.", "Starts the tool to list everything – this executes project code.")).clicked()
                    {
                        run(ui, RunCmd::List(t.id.clone()), true);
                    }
                    if ui.button(lang.t("Als Prozess behalten …", "Keep as process …")).clicked() {
                        run(ui, RunCmd::KeepAsProcess(t.id.clone()), true);
                    }
                });
            }
        }
        if v.truncated {
            ui.label(RichText::new(lang.t("Sehr großes Projekt: Die Liste ist unvollständig.", "Very large project: the list is incomplete.")).small().color(u.warning));
        }
    });
    ui.separator();
    if let Some(e) = &ext {
        ui.menu_button(format!("{} .{e}", lang.t("Shell für", "Shell for")), |ui| {
            if let Some(s) = shell_items(ui, &v.shells, v.language_shells.get(e), lang) {
                run(ui, RunCmd::LanguageShell(e.clone(), s), true);
            }
        });
    }
    for (t, c) in [
        (lang.t("Bereich „Tests“", "Tests panel"), RunCmd::ToggleTests),
        (lang.t("Eigene Konfigurationen …", "Own configurations …"), RunCmd::Configs),
        (lang.t("Fertige Läufe schließen", "Close finished runs"), RunCmd::CloseFinished),
    ] {
        if ui.button(t).clicked() {
            run(ui, c, true);
        }
    }
}

/// Shell-Auswahl; `Some(None)` = Standard.
fn shell_items(ui: &mut Ui, shells: &[(String, String)], cur: Option<&String>, lang: Lang) -> Option<Option<String>> {
    let mut out = None;
    if ui.selectable_label(cur.is_none(), lang.t("Standard", "Default")).clicked() {
        out = Some(None);
    }
    for (id, l) in shells {
        if ui.selectable_label(cur == Some(id), l).clicked() {
            out = Some(Some(id.clone()));
        }
    }
    out
}

fn kind_label(t: &Target, lang: Lang) -> String {
    let k = match t.kind {
        Kind::Config => lang.t("eigene", "own"),
        Kind::VsTask => "tasks.json",
        Kind::VsLaunch => "launch.json",
        k => k.id(),
    };
    let r = match t.role {
        Role::Run => return k.to_string(),
        Role::Build => lang.t("Bauen", "build"),
        Role::Test => lang.t("Tests", "tests"),
        Role::Script => lang.t("Skript", "script"),
    };
    format!("{k}, {r}")
}

/// Neuester Lauf in der Statusleiste: Klick zeigt das Terminal, ■ stoppt, ↻ startet neu.
pub(super) fn status(ui: &mut Ui, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    if ed.hint.is_none() {
        ed.run.offer_last = false;
    }
    if ed.run.offer_last && ui.small_button(lang.t("Letztes Ziel ausführen", "Run last target")).clicked() {
        ed.run.offer_last = false;
        cmds.push(Cmd::Run(RunCmd::Last));
    }
    let running = ed.run.rows.iter().filter(|r| matches!(r.state, RowState::Running | RowState::Stopping)).count();
    // Der neueste laufende, sonst der neueste.
    let Some(r) = ed.run.rows.iter().find(|r| matches!(r.state, RowState::Running | RowState::Stopping)).or(ed.run.rows.first()) else { return };
    let u = style::ui();
    ui.add_space(style::S3);
    let name = crate::mcp::short(&r.label, 40);
    let (t, c) = match r.state {
        RowState::Running => (format!("▶ {name} {}", duration_text(r.ms / 1000 * 1000)), u.info),
        RowState::Stopping => (format!("■ {name} {}", lang.t("stoppt …", "stopping …")), u.warning),
        RowState::Done(o) if o.ok() => (format!("✓ {name} {}", duration_text(r.ms)), u.success),
        RowState::Done(Outcome::Done(Some(e))) => (format!("✗ {name} ({e}) {}", duration_text(r.ms)), u.danger),
        RowState::Done(Outcome::Done(None)) => (format!("✗ {name} {}", duration_text(r.ms)), u.danger),
        RowState::Done(Outcome::Stopped) => (format!("■ {name} {}", lang.t("gestoppt", "stopped")), style::dim(ui)),
        RowState::Done(Outcome::Lost) => (format!("■ {name} {}", lang.t("beendet", "ended")), style::dim(ui)),
    };
    let t = if running > 1 { format!("{t} (+{})", running - 1) } else { t };
    if ui.add(egui::Button::new(RichText::new(t).small().color(c)).frame(false)).on_hover_text(lang.t("Terminal des Laufs zeigen", "Show the run's terminal")).clicked() {
        cmds.push(Cmd::Run(RunCmd::Show(r.session)));
    }
    if matches!(r.state, RowState::Done(_)) {
        if ui.add(egui::Button::new(RichText::new("↻").small()).frame(false)).on_hover_text(lang.t("Neu starten (Strg+Umschalt+F5)", "Restart (Ctrl+Shift+F5)")).clicked() {
            cmds.push(Cmd::Run(RunCmd::Restart(Some(r.run))));
        }
    } else {
        let tip = if r.state == RowState::Stopping { lang.t("Sofort beenden", "End immediately") } else { lang.t("Stoppen (Umschalt+F5)", "Stop (Shift+F5)") };
        if ui.add(egui::Button::new(RichText::new("■").small().color(u.danger)).frame(false)).on_hover_text(tip).clicked() {
            cmds.push(Cmd::Run(RunCmd::Stop(Some(r.run))));
        }
    }
}

/// Fehler der Läufe in der Problemliste.
pub(super) fn problem_rows(ui: &mut Ui, ed: &EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let u = style::ui();
    for (i, p) in ed.run.problems.iter().enumerate().take(2000) {
        let (icon, c) = match p.problem.severity {
            Severity::Error => ("✖", u.diag_error),
            Severity::Warning => ("⚠", u.diag_warning),
        };
        let name = p.file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let r = ui.horizontal(|ui| {
            ui.label(RichText::new(icon).color(c));
            let pos = if p.problem.col > 0 { format!("{name}:{}:{}", p.problem.line, p.problem.col) } else { format!("{name}:{}", p.problem.line) };
            ui.label(RichText::new(pos).small().color(style::dim(ui)));
            ui.label(RichText::new(p.problem.message.lines().next().unwrap_or("").chars().take(200).collect::<String>()).small());
            ui.label(RichText::new(format!("{}: {}", lang.t("Lauf", "Run"), p.source)).small().color(style::dim(ui)));
        });
        if ui.interact(r.response.rect, Id::new(("ed_run_problem", i)), Sense::click()).on_hover_text(format!("{}\n{}", p.problem.message, p.file.display())).clicked() {
            cmds.push(Cmd::Run(RunCmd::Open(p.file.clone(), p.problem.line)));
        }
    }
}

/// Filter der Problemliste (nur, wenn es Fehler aus Läufen gibt).
pub(super) fn problem_filter(ui: &mut Ui, ed: &mut EditorUi, lang: Lang) {
    if ed.run.problems.is_empty() {
        ed.run.problem_filter = 0;
        return;
    }
    for (i, t) in [lang.t("Alle", "All"), "Smart", lang.t("Läufe", "Runs")].iter().enumerate() {
        if ui.selectable_label(ed.run.problem_filter == i as u8, RichText::new(*t).small()).clicked() {
            ed.run.problem_filter = i as u8;
        }
    }
}

// ---- Bereich „Tests“

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Group(usize),
    Suite(usize, String),
    Case(usize, usize),
}

/// Zeilen des Baums: Ziel, Suite, Tests; eingeklappte und nicht passende fehlen.
fn rows(tests: &[TestGroup], closed: &HashSet<String>, filter: &str) -> Vec<Row> {
    let f = filter.to_lowercase();
    let mut v = Vec::new();
    for (g, t) in tests.iter().enumerate() {
        v.push(Row::Group(g));
        if closed.contains(&t.target) {
            continue;
        }
        let mut order: Vec<usize> = (0..t.cases.len()).filter(|i| f.is_empty() || t.cases[*i].name.to_lowercase().contains(&f) || t.cases[*i].suite.to_lowercase().contains(&f)).collect();
        order.sort_by(|a, b| t.cases[*a].suite.cmp(&t.cases[*b].suite));
        let mut last: Option<&str> = None;
        for i in order {
            let s = t.cases[i].suite.as_str();
            if last != Some(s) {
                last = Some(s);
                if !s.is_empty() {
                    v.push(Row::Suite(g, s.to_string()));
                }
            }
            if s.is_empty() || !closed.contains(&suite_key(&t.target, s)) {
                v.push(Row::Case(g, i));
            }
        }
    }
    v
}

fn suite_key(target: &str, suite: &str) -> String {
    format!("{target}\n{suite}")
}

fn status_mark(s: Status) -> (&'static str, Color32) {
    let u = style::ui();
    match s {
        Status::Passed => ("✓", u.success),
        Status::Failed => ("✗", u.danger),
        Status::Skipped => ("–", u.warning),
        Status::Unknown => ("○", Color32::from_gray(130)),
    }
}

pub(super) fn tests_panel(ui: &mut Ui, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let v = &mut ed.run;
    let n = |s: Status| v.tests.iter().flat_map(|g| &g.cases).filter(|c| c.status == s).count();
    let (ok, bad, skip, unk) = (n(Status::Passed), n(Status::Failed), n(Status::Skipped), n(Status::Unknown));
    let mut run = |c: RunCmd| cmds.push(Cmd::Run(c));
    ui.horizontal(|ui| {
        ui.label(RichText::new("Tests").strong());
        for (s, n) in [(Status::Passed, ok), (Status::Failed, bad), (Status::Skipped, skip), (Status::Unknown, unk)] {
            if n > 0 {
                let (m, c) = status_mark(s);
                let tip = match s {
                    Status::Passed => lang.t("bestanden", "passed"),
                    Status::Failed => lang.t("fehlgeschlagen", "failed"),
                    Status::Skipped => lang.t("übersprungen", "skipped"),
                    Status::Unknown => lang.t("ungeprüft (statisch gefunden)", "unverified (found statically)"),
                };
                ui.label(RichText::new(format!("{m} {n}")).small().color(c)).on_hover_text(tip);
            }
        }
        ui.add(egui::TextEdit::singleline(&mut v.test_filter).hint_text(lang.t("Tests filtern", "Filter tests")).desired_width(160.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("✕").on_hover_text(lang.t("Schließen", "Close")).clicked() {
                run(RunCmd::ToggleTests);
            }
            if ui.small_button(lang.t("Neu suchen", "Search again")).on_hover_text(lang.t("Tests statisch neu suchen", "Search for tests statically again")).clicked() {
                run(RunCmd::RefreshTests);
            }
        });
    });
    if v.tests.is_empty() {
        let t = if v.scanning { lang.t("Ziele werden erkannt …", "Detecting targets …") } else { lang.t("Kein Test-Ziel in diesem Ordner erkannt.", "No test target detected in this folder.") };
        ui.label(RichText::new(t).small().color(style::dim(ui)));
        return;
    }
    let list = rows(&v.tests, &v.closed, &v.test_filter);
    let sel = v.sel.as_ref().and_then(|(t, s, n)| v.tests.iter().find(|g| g.target == *t)?.cases.iter().find(|c| c.suite == *s && c.name == *n)).cloned();
    let detail = sel.as_ref().is_some_and(|c| !c.message.is_empty() || !c.output.is_empty());
    let full = ui.available_size();
    ui.horizontal_top(|ui| {
        let w = if detail { full.x * 0.5 } else { full.x };
        ui.allocate_ui(Vec2::new(w, full.y), |ui| {
            egui::ScrollArea::vertical().id_salt("ed_tests_tree").auto_shrink([false, false]).show_rows(ui, 18.0, list.len(), |ui, range| {
                for row in &list[range] {
                    test_row(ui, v, row, lang, &mut run);
                }
            });
        });
        if detail && let Some(c) = &sel {
            ui.separator();
            egui::ScrollArea::both().id_salt("ed_tests_detail").auto_shrink([false, false]).show(ui, |ui| {
                ui.label(RichText::new(&c.name).strong());
                for t in [&c.message, &c.output] {
                    if !t.is_empty() {
                        ui.add(egui::Label::new(RichText::new(t.as_str()).monospace().small()).selectable(true));
                    }
                }
            });
        }
    });
}

fn test_row(ui: &mut Ui, v: &mut RunView, row: &Row, lang: Lang, run: &mut dyn FnMut(RunCmd)) {
    let mut toggle = None;
    match row {
        Row::Group(g) => {
            let t = &v.tests[*g];
            ui.horizontal(|ui| {
                let open = !v.closed.contains(&t.target);
                if ui.add(egui::Button::new(RichText::new(format!("{} {}", if open { "▾" } else { "▸" }, t.label)).strong()).frame(false)).clicked() {
                    toggle = Some(t.target.clone());
                }
                if ui.small_button(lang.t("▶ Alle", "▶ All")).clicked() {
                    run(RunCmd::Target(t.target.clone()));
                }
                if t.cases.iter().any(|c| c.status == Status::Failed) && ui.small_button(lang.t("Fehlgeschlagene wiederholen", "Rerun failed")).clicked() {
                    run(RunCmd::RerunFailed(t.target.clone()));
                }
                if t.loading {
                    ui.spinner();
                } else if t.can_list && ui.small_button(lang.t("Mit Werkzeug ermitteln", "Detect with tool")).on_hover_text(lang.t("Startet das Werkzeug zum Auflisten – das führt Code des Projekts aus.", "Starts the tool to list everything – this executes project code.")).clicked() {
                    run(RunCmd::List(t.target.clone()));
                }
            });
        }
        Row::Suite(g, s) => {
            let k = suite_key(&v.tests[*g].target, s);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                let open = !v.closed.contains(&k);
                if ui.add(egui::Button::new(RichText::new(format!("{} {s}", if open { "▾" } else { "▸" })).small()).frame(false)).clicked() {
                    toggle = Some(k);
                }
            });
        }
        Row::Case(g, i) => {
            let t = &v.tests[*g];
            let c = &t.cases[*i];
            let me = (t.target.clone(), c.suite.clone(), c.name.clone());
            let (m, col) = status_mark(c.status);
            let mut clicked = false;
            ui.horizontal(|ui| {
                ui.add_space(26.0);
                ui.label(RichText::new(m).color(col));
                if ui.add(egui::Button::new(RichText::new("▶").small()).frame(false)).on_hover_text(lang.t("Nur diesen Test ausführen", "Run only this test")).clicked() {
                    run(RunCmd::Test(me.0.clone(), me.1.clone(), me.2.clone()));
                }
                let ms = c.ms.map(|m| format!("  {}", duration_text(m))).unwrap_or_default();
                clicked = ui.selectable_label(v.sel.as_ref() == Some(&me), RichText::new(format!("{}{ms}", c.name)).small()).clicked();
            });
            if clicked {
                if let (Some(f), Some(l)) = (&c.file, c.line) {
                    run(RunCmd::Goto(me.0.clone(), f.clone(), l));
                }
                v.sel = Some(me);
            }
        }
    }
    if let Some(k) = toggle
        && !v.closed.remove(&k)
    {
        v.closed.insert(k);
    }
}

/// Einträge der Befehls-Palette (nur im Editor-Reiter): (Text, Kürzel-Kennung, Befehl).
pub(super) fn palette_entries(ed: &EditorUi, lang: Lang) -> Vec<(String, &'static str, Cmd)> {
    let mut v: Vec<(String, &'static str, Cmd)> = [
        (lang.t("Aktuelle Datei ausführen", "Run current file"), "ed_run_file", RunCmd::File),
        (lang.t("Auswahl oder Zeile in der REPL ausführen", "Run selection or line in the REPL"), "ed_run_selection", RunCmd::Selection),
        (lang.t("Letztes Ziel ausführen", "Run last target"), "ed_run_target", RunCmd::Last),
        (lang.t("Lauf stoppen", "Stop run"), "ed_run_stop", RunCmd::Stop(None)),
        (lang.t("Lauf neu starten", "Restart run"), "ed_run_restart", RunCmd::Restart(None)),
        (lang.t("Test am Cursor ausführen", "Run test at cursor"), "ed_run_test", RunCmd::TestAtCursor),
        (lang.t("Bereich „Tests“ ein/aus", "Toggle tests panel"), "ed_tests", RunCmd::ToggleTests),
        (lang.t("Eigene Lauf-Konfigurationen …", "Own run configurations …"), "", RunCmd::Configs),
        (lang.t("Fertige Läufe schließen", "Close finished runs"), "", RunCmd::CloseFinished),
    ]
    .into_iter()
    .map(|(t, k, c)| (t.to_string(), k, Cmd::Run(c)))
    .collect();
    v.extend(ed.run.targets.iter().filter(|t| t.disabled.is_none()).take(200).map(|t| (format!("▶ {}  ·  {}", t.label(), kind_label(t, lang)), "", Cmd::Run(RunCmd::Target(t.id.clone())))));
    v
}

/// Tasten des Editors → Befehl.
pub(super) const KEYS: &[(&str, RunCmd)] = &[
    ("ed_run_file", RunCmd::File),
    ("ed_run_selection", RunCmd::Selection),
    ("ed_run_stop", RunCmd::Stop(None)),
    ("ed_run_restart", RunCmd::Restart(None)),
    ("ed_run_target", RunCmd::Last),
    ("ed_run_test", RunCmd::TestAtCursor),
    ("ed_tests", RunCmd::ToggleTests),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn t(group: &str, name: &str) -> Target {
        Target::new(Kind::Cargo, Role::Test, group, name, Path::new("x"), vec![])
    }
    fn c(suite: &str, name: &str) -> Case {
        Case { suite: suite.into(), name: name.into(), ..Default::default() }
    }

    #[test]
    fn the_package_of_the_file_comes_first() {
        let v = [t("b", "1"), t(".", "2"), t("a", "3"), t("b", "4")];
        assert_eq!(groups(&v, Some("b")), ["b", ".", "a"]);
        assert_eq!(groups(&v, None), [".", "a", "b"]);
    }

    #[test]
    fn tree_rows_follow_folding_and_filter() {
        let g = TestGroup { target: "t".into(), label: "t".into(), cases: vec![c("s", "a"), c("", "b"), c("s", "c")], loading: false, can_list: false };
        let all = rows(std::slice::from_ref(&g), &HashSet::new(), "");
        assert_eq!(all, [Row::Group(0), Row::Case(0, 1), Row::Suite(0, "s".into()), Row::Case(0, 0), Row::Case(0, 2)]);
        assert_eq!(rows(std::slice::from_ref(&g), &HashSet::from([suite_key("t", "s")]), "").len(), 3);
        assert_eq!(rows(std::slice::from_ref(&g), &HashSet::from(["t".to_string()]), "").len(), 1);
        assert_eq!(rows(&[g], &HashSet::new(), "C"), [Row::Group(0), Row::Suite(0, "s".into()), Row::Case(0, 2)]);
    }

    #[test]
    fn every_key_has_a_default_entry() {
        for (id, _) in KEYS {
            assert!(crate::keys::DEFAULTS.iter().any(|d| d.0 == *id), "{id}");
        }
    }
}
