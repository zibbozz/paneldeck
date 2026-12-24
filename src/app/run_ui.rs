//! Ausführen per Klick und Tests (#369) in der App: Aufträge vorbereiten (Hintergrund), je Lauf eine Terminal-Sitzung
//! in der Gruppe „Läufe“, Ende erkennen, Ergebnisse auswerten, Stopp und Neustart, Rückfragen. Logik ohne egui:
//! `crate::run`; Leiste, Auswahl und Bereich „Tests“ im Editor: `editor_ui::run_view`; Agenten: `mcp::run`.

use super::editor_ui::run_view::{ProblemRow, RowState, RunCmd, RunRow, TestGroup};
use super::*;
use crate::run::matchers::Problem;
use crate::run::repl::Repl;
use crate::run::start::{self, Prepared, Ready, Req, What};
use crate::run::store::{Config, Last, Store};
use crate::run::tests_tree::{self, Case, Results};
use crate::run::vscode::{Input, Vars};
use crate::run::{console, detect, duration_text, html_server, listing, matchers, report, temp, wrap, After, Outcome, Role, Target};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::SystemTime;

/// Was die Shell einer neuen Sitzung einmalig ausführt (`NewOpts::run`). Nie gespeichert, nie protokolliert.
pub(super) struct RunLaunch {
    pub cmds: Vec<wrap::Cmd>,
    pub token: String,
    pub env: Vec<(String, String)>,
}

/// So lange nach Strg+C, dann enden die Prozesse unter der Shell.
const STOP_GRACE: Duration = Duration::from_secs(5);
/// Ausgewertete Zeilen je Lauf (die letzten).
const MAX_LINES: u64 = 20_000;
/// So viele beendete Läufe bleiben für die Anzeige und `run_status`.
const MAX_RUNS: usize = 100;

/// Wer einen Lauf auslöst.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum By {
    User,
    /// Agent (Sitzung bzw. `None` = außerhalb von Paneldeck).
    Agent(Option<u64>),
}

/// Ein Lauf.
pub(super) struct RunRec {
    pub id: u64,
    pub session: u64,
    /// Projekt der Sitzung (für den Zugriff der Agenten, auch wenn sie schon geschlossen ist).
    pub project: u64,
    pub root: PathBuf,
    pub target: Target,
    what: What,
    inputs: Vec<(String, String)>,
    pub label: String,
    token: String,
    started: Instant,
    started_at: SystemTime,
    pub outcome: Option<Outcome>,
    pub ms: u64,
    stop_at: Option<Instant>,
    killed: bool,
    restart: bool,
    pub by: By,
    /// Ganzer Test-Lauf (ersetzt den Baum) statt einzelner Tests.
    all: bool,
    pub results: Option<Results>,
    pub problems: Vec<(PathBuf, Problem)>,
    /// Die Auswertung läuft noch.
    pub parsing: bool,
    /// REPL: zählt nicht als Lauf mit Ergebnis.
    repl: bool,
}

impl RunRec {
    pub(super) fn stopping(&self) -> bool {
        self.stop_at.is_some() && self.outcome.is_none()
    }
    pub(super) fn elapsed_ms(&self) -> u64 {
        if self.outcome.is_none() { self.started.elapsed().as_millis() as u64 } else { self.ms }
    }
    pub(super) fn is_repl(&self) -> bool {
        self.repl
    }
}

/// Erkannte Ziele einer Wurzel.
#[derive(Default)]
struct RootState {
    targets: Arc<Vec<Target>>,
    programs: Arc<BTreeMap<String, String>>,
    prints: BTreeMap<String, String>,
    truncated: bool,
    at: Option<Instant>,
    loading: bool,
    /// Schon einmal für den Nutzer erkannt (legt den bekannten Stand der Ziele fest).
    user: bool,
    /// Vom Werkzeug ermittelte Ziele je Manifest, gültig bis es sich ändert.
    listed: HashMap<PathBuf, (Option<SystemTime>, Vec<Target>)>,
}

pub(super) struct ScanState<'a> {
    pub at: Instant,
    pub targets: &'a [Target],
    pub prints: &'a BTreeMap<String, String>,
    pub programs: &'a BTreeMap<String, String>,
    pub truncated: bool,
}

/// Laufender Auftrag.
struct Start {
    root: PathBuf,
    what: What,
    inputs: Vec<(String, String)>,
    by: By,
    all: bool,
    /// Schon entschieden: trotz laufendem Lauf daneben starten.
    parallel: bool,
    repl: Option<(Repl, String)>,
}

/// Geprüfter und vorbereiteter Auftrag eines Agenten; erst `run_agent_spawn` legt die Sitzung an.
pub(super) struct AgentReady(Box<Ready>, Box<Start>);

/// Ergebnis eines Auftrags für einen Agenten: Fehler als (Code, Grund, Meldung).
pub(super) type AgentStart = Result<AgentReady, (&'static str, &'static str, String)>;

enum Msg {
    Scanned { root: PathBuf, targets: Vec<Target>, truncated: bool, prints: BTreeMap<String, String>, programs: BTreeMap<String, String>, by_user: bool },
    Prepared { start: u64, p: Box<Prepared> },
    Parsed { run: u64, results: Option<Results>, problems: Vec<(PathBuf, Problem)> },
    Discovered { root: PathBuf, target: String, cases: Vec<Case> },
    Listed { root: PathBuf, target: String, out: Option<listing::Listed> },
}

/// Offene Rückfrage (immer nur eine).
enum Ask {
    Trust { folder: PathBuf, start: Box<Start>, what: String },
    /// Das Ziel läuft schon.
    Running { ready: Box<Ready>, start: Box<Start>, run: u64 },
    Inputs { name: String, fields: Vec<(Input, String)>, start: Box<Start> },
    /// Eigene Konfigurationen eines Projekts.
    Configs { root: PathBuf, list: Vec<ConfigEdit>, sel: usize },
}

/// Eine Konfiguration als Textfelder.
#[derive(Clone, Default)]
struct ConfigEdit {
    c: Config,
    args: String,
    env: String,
}

impl ConfigEdit {
    fn new(c: Config) -> Self {
        ConfigEdit { args: c.args.join("\n"), env: c.env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n"), c }
    }
    fn done(mut self) -> Config {
        self.c.name = self.c.name.trim().to_string();
        self.c.command = self.c.command.trim().to_string();
        self.c.args = self.args.lines().map(str::to_string).filter(|l| !l.is_empty()).collect();
        self.c.env = self.env.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim().to_string(), v.to_string())).filter(|(k, _)| crate::session_env::check_name(k).is_ok()).collect();
        self.c
    }
}

#[derive(Default)]
pub(super) struct RunUi {
    store: Option<Store>,
    roots: HashMap<PathBuf, RootState>,
    chan: Option<(Sender<Msg>, Receiver<Msg>)>,
    starts: HashMap<u64, Start>,
    /// Antworten für Agenten (`run_target` wartet darauf).
    agent_done: HashMap<u64, AgentStart>,
    pub runs: Vec<RunRec>,
    next: u64,
    ask: Option<Ask>,
    tests: HashMap<(PathBuf, String), Vec<Case>>,
    test_loading: HashSet<(PathBuf, String)>,
    repls: HashMap<(PathBuf, Repl), (u64, Option<(String, Instant)>)>,
    server: Option<html_server::Server>,
    /// Alte Temp-Ordner sind in diesem Programmlauf schon aufgeräumt.
    cleaned: bool,
}

impl RunUi {
    fn tx(&mut self) -> Sender<Msg> {
        self.chan.get_or_insert_with(channel).0.clone()
    }
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
    fn store(&mut self, dir: &Path) -> &mut Store {
        self.store.get_or_insert_with(|| Store::load(dir))
    }
    pub(super) fn run(&self, id: u64) -> Option<&RunRec> {
        self.runs.iter().find(|r| r.id == id)
    }
    pub(super) fn targets(&self, root: &Path) -> Option<&Arc<Vec<Target>>> {
        self.roots.get(root).filter(|r| r.at.is_some()).map(|r| &r.targets)
    }
    /// Stand der Erkennung für `list_run_targets`: fertig seit, Fingerabdrücke, Programme, gekürzt.
    pub(super) fn scan_state(&self, root: &Path) -> Option<ScanState<'_>> {
        let r = self.roots.get(root)?;
        Some(ScanState { at: r.at?, targets: &r.targets, prints: &r.prints, programs: &r.programs, truncated: r.truncated })
    }
    pub(super) fn seen(&self, root: &Path, target: &str) -> Option<&String> {
        self.store.as_ref()?.project(root)?.seen.get(target)
    }
    pub(super) fn last(&self, root: &Path, target: &str) -> Option<&Last> {
        self.store.as_ref()?.project(root)?.results.get(target)
    }
}

/// Zeitstempel eines Manifests (für „gilt, bis es sich ändert“).
fn stamp(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl App {
    // ---- Wurzel, Vertrauen, Erkennung

    /// Projektwurzel für Läufe: der geöffnete Ordner, wenn die aktive Datei darin liegt, sonst der Ordner der Datei.
    pub(super) fn run_root(&self) -> Option<PathBuf> {
        let file = self.ed.active_run_file();
        match (&self.ed.editor_root_ref(), file) {
            (Some(r), Some(f)) if crate::lsp::trust::within(r, &f) => Some(r.to_path_buf()),
            (Some(r), None) => Some(r.to_path_buf()),
            (_, Some(f)) => f.parent().map(Path::to_path_buf),
            (None, None) => None,
        }
    }

    pub(super) fn run_trusted(&mut self, root: &Path) -> bool {
        let dir = self.dir.clone();
        self.ed.smart.trust(&dir).trusted(root)
    }

    /// Ziele im Hintergrund neu erkennen (statisch, startet nichts); höchstens alle zwei Sekunden.
    pub(super) fn run_scan(&mut self, ctx: &egui::Context, root: &Path) {
        self.run_scan_by(ctx, root, true);
    }

    /// `by_user` = false: im Auftrag eines Agenten – legt nie fest, welche Ziele als bekannt gelten.
    pub(super) fn run_scan_by(&mut self, ctx: &egui::Context, root: &Path, by_user: bool) {
        let tx = self.run.tx();
        let st = self.run.roots.entry(root.to_path_buf()).or_default();
        if st.loading || st.at.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        st.loading = true;
        let job = self.run_scan_job(root, by_user);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        });
    }

    /// Erkennung als Auftrag für einen Hintergrund-Faden: Projektdateien, ermittelte Ziele, eigene Konfigurationen.
    fn run_scan_job(&mut self, root: &Path, by_user: bool) -> impl FnOnce() -> Msg + Send + 'static {
        let dir = self.dir.clone();
        let configs: Vec<Config> = self.run.store(&dir).project(root).map(|p| p.configs.clone()).unwrap_or_default();
        let listed = self.run.roots.get(root).map(|r| r.listed.clone()).unwrap_or_default();
        let root = root.to_path_buf();
        move || {
            let s = detect::scan(&root, &temp::base());
            let mut targets = s.targets;
            for (src, (at, v)) in &listed {
                if stamp(src) == *at {
                    for t in v {
                        if !targets.iter().any(|x| x.id == t.id) {
                            targets.push(t.clone());
                        }
                    }
                }
            }
            targets.extend(configs.iter().map(|c| c.target(&root, &dir)));
            let prints = targets.iter().map(|t| (t.id.clone(), start::fingerprint(t))).collect();
            // Programm mit Pfad; je Werkzeug nur einmal suchen.
            let mut found: HashMap<String, Option<String>> = HashMap::new();
            let programs = targets
                .iter()
                .filter_map(|t| {
                    let k = format!("{:?}", t.steps.first()?.prog);
                    let p = found.entry(k).or_insert_with(|| start::program_path(t, &root)).clone()?;
                    Some((t.id.clone(), p))
                })
                .collect();
            Msg::Scanned { root, targets, truncated: s.truncated, prints, programs, by_user }
        }
    }

    fn run_scanned(&mut self, root: PathBuf, targets: Vec<Target>, truncated: bool, prints: BTreeMap<String, String>, programs: BTreeMap<String, String>, by_user: bool) {
        let st = self.run.roots.entry(root.clone()).or_default();
        st.targets = Arc::new(targets);
        st.programs = Arc::new(programs);
        st.prints = prints.clone();
        st.truncated = truncated;
        st.loading = false;
        st.user |= by_user;
        st.at = Some(Instant::now());
        // Öffnet der Nutzer das Projekt zum ersten Mal im Editor, gelten seine Ziele als bekannt; später neue oder geänderte
        // erst nach einem Lauf durch den Nutzer.
        let dir = self.dir.clone();
        let store = self.run.store(&dir);
        if by_user && !store.project(&root).is_some_and(|p| p.scanned) && !prints.is_empty() {
            let p = store.project_mut(&root, crate::app::update::now_unix());
            p.scanned = true;
            for (k, v) in prints {
                p.seen.entry(k).or_insert(v);
            }
            store.save(&dir);
        }
    }

    // ---- Start

    /// Geänderte Dateien des Projekts vor einem Lauf des Nutzers speichern – außer ungeprüften Änderungen von Agenten.
    fn run_save_docs(&mut self, root: &Path) {
        let lang = self.settings.language;
        for (id, by_agent) in self.ed.run_dirty_docs(root) {
            if by_agent {
                self.ed.run_hint(lang.t("Von einem Agenten geänderte Dateien wurden nicht gespeichert – der Lauf nutzt den Stand auf der Platte.", "Files changed by an agent were not saved – the run uses the state on disk."));
                continue;
            }
            if let Err(e) = self.editor_save_with(id, None, crate::save_actions::SaveOrigin::User) {
                self.notify_text(e);
            }
        }
    }

    /// Auftrag des Nutzers: speichern, Vertrauen prüfen, vorbereiten.
    fn run_user(&mut self, ctx: &egui::Context, root: PathBuf, what: What, all: bool) {
        self.run_begin(ctx, Start { root, what, inputs: Vec::new(), by: By::User, all, parallel: false, repl: None });
    }

    fn run_begin(&mut self, ctx: &egui::Context, s: Start) -> u64 {
        if s.by == By::User {
            self.run_save_docs(&s.root);
            if !self.run_trusted(&s.root) {
                let what = self.run_what_text(&s);
                self.run.ask = Some(Ask::Trust { folder: s.root.clone(), start: Box::new(s), what });
                return 0;
            }
        }
        let id = self.run.id();
        let dir = self.dir.clone();
        let project_tools = self.ed.smart.trust(&dir).project_answer(&s.root) == Some(true);
        let target_shells = self.run.store(&dir).project(&s.root).map(|p| p.shells.clone()).unwrap_or_default();
        let (line, selection) = self.ed.run_cursor().unwrap_or_default();
        let by_user = s.by == By::User;
        let mut req = Req {
            root: s.root.clone(),
            what: s.what.clone(),
            settings: self.settings.editor.run.clone(),
            project_tools,
            shells: self.shells.clone(),
            default_shell: self.settings.default_shell.clone(),
            target_shells,
            targets: Default::default(),
            // Ein Lauf eines Agenten sieht weder Auswahl noch offene Datei des Nutzers.
            vars: Vars { root: s.root.clone(), file: self.ed.active_run_file().filter(|_| by_user), line: by_user.then_some(line).filter(|l| *l > 0), selection: selection.filter(|_| by_user), inputs: s.inputs.clone(), wsl: false },
            text: self.ed.active_run_text().filter(|_| by_user),
            lang: self.settings.language,
        };
        let scan = self.run_scan_job(&s.root, by_user);
        let tx = self.run.tx();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let msg = scan();
            if let Msg::Scanned { targets, .. } = &msg {
                req.targets = Arc::new(targets.clone());
            }
            let _ = tx.send(msg);
            let p = Box::new(start::prepare(&req));
            let _ = tx.send(Msg::Prepared { start: id, p });
            ctx.request_repaint();
        });
        self.run.starts.insert(id, s);
        id
    }

    /// Was würde ausgeführt (Vertrauens-Rückfrage)?
    fn run_what_text(&self, s: &Start) -> String {
        match &s.what {
            What::File(f) => f.display().to_string(),
            What::Direct(t) => t.command_text(),
            What::Id(id) => self.run.targets(&s.root).and_then(|v| v.iter().find(|t| t.id == *id)).map(|t| t.command_text()).unwrap_or_else(|| id.clone()),
        }
    }

    /// Auftrag eines Agenten (`run_target`): Vertrauen und Ziel prüft vorher `mcp::run`. Liefert die Nummer des
    /// Auftrags; das Ergebnis holt [`App::run_agent_result`].
    pub(super) fn run_agent(&mut self, ctx: &egui::Context, root: PathBuf, target: &str, caller: Option<u64>) -> u64 {
        self.run_begin(ctx, Start { root, what: What::Id(target.to_string()), inputs: Vec::new(), by: By::Agent(caller), all: true, parallel: false, repl: None })
    }

    pub(super) fn run_agent_result(&mut self, start: u64) -> Option<AgentStart> {
        self.run.agent_done.remove(&start)
    }

    /// Auftrag eines Agenten verwerfen (Frist, Abbruch): danach entsteht keine Sitzung mehr.
    pub(super) fn run_agent_cancel(&mut self, start: u64) {
        self.run.starts.remove(&start);
        self.run.agent_done.remove(&start);
    }

    fn run_prepared(&mut self, ctx: &egui::Context, id: u64, p: Prepared) {
        let Some(s) = self.run.starts.remove(&id) else { return };
        let lang = self.settings.language;
        if let By::Agent(_) = s.by {
            let r = self.run_prepared_agent(s, p);
            self.run.agent_done.insert(id, r);
            return;
        }
        match p {
            Prepared::No { text, last } => {
                let mut t = text;
                if last && self.run_last_target(&s.root).is_some() {
                    t = format!("{t} {}", lang.t("„Letztes Ziel ausführen“ steht im Menü neben ▶.", "“Run last target” is in the menu next to ▶."));
                    self.ed.run.offer_last = true;
                }
                self.ed.run_hint(&t);
            }
            Prepared::Html(f) => self.run_html(&s.root, &f),
            Prepared::Inputs { name, inputs } => {
                let fields = inputs.into_iter().map(|i| { let v = if i.default.is_empty() { i.options.first().map(|o| o.1.clone()).unwrap_or_default() } else { i.default.clone() }; (i, v) }).collect();
                self.run.ask = Some(Ask::Inputs { name, fields, start: Box::new(s) });
            }
            Prepared::Ready(r) => {
                let busy = self.run.runs.iter().find(|x| x.outcome.is_none() && !x.repl && x.root == s.root && x.target.id == r.target.id).map(|x| x.id);
                match busy {
                    Some(run) if !s.parallel && s.repl.is_none() => self.run.ask = Some(Ask::Running { ready: r, start: Box::new(s), run }),
                    _ => {
                        if let Err(e) = self.run_spawn(ctx, *r, s) {
                            self.push_toast(e, toasts::ToastKind::Error, None);
                        }
                    }
                }
            }
        }
    }

    /// Vorbereiteten Auftrag eines Agenten starten: neue Sitzung und Nummer des Laufs. Rechte prüft der Aufrufer
    /// unmittelbar davor noch einmal.
    pub(super) fn run_agent_spawn(&mut self, ctx: &egui::Context, r: AgentReady) -> Result<u64, String> {
        self.run_spawn(ctx, *r.0, *r.1)
    }

    fn run_prepared_agent(&mut self, s: Start, p: Prepared) -> AgentStart {
        let tr = state::t;
        let r = match p {
            Prepared::Ready(r) => *r,
            Prepared::No { text, .. } => return Err(("bad_args", "target_unavailable", text)),
            Prepared::Html(_) => return Err(("bad_args", "target_unavailable", tr("HTML-Dateien öffnet nur der Nutzer.", "Only the user opens HTML files.").into())),
            Prepared::Inputs { .. } => return Err(("bad_args", "target_unavailable", tr("Das Ziel fragt Eingaben ab – nur der Nutzer kann es starten.", "The target asks for input – only the user can start it.").into())),
        };
        // Vertrauen kann der Nutzer inzwischen entzogen haben.
        if !self.run_trusted(&s.root) {
            return Err(("forbidden", "untrusted_folder", tr("Dem Ordner wird nicht vertraut.", "The folder is not trusted.").into()));
        }
        if !start::agent_allowed(self.run.seen(&s.root, &r.target.id), &r.fingerprint) {
            return Err((
                "forbidden",
                "target_changed_by_agent",
                tr(
                    "Das Ziel oder eine seiner Dateien ist neu oder hat sich seit dem letzten Lauf durch den Nutzer geändert. Bitte den Nutzer, es einmal selbst zu starten (▶ im Editor).",
                    "The target or one of its files is new or has changed since the user's last run. Ask the user to start it once (▶ in the editor).",
                )
                .into(),
            ));
        }
        if r.env_file && !self.settings.editor.run.agent_env_file {
            return Err(("forbidden", "switch_off", tr("Das Ziel lädt eine .env-Datei; das ist für Agenten ausgeschaltet.", "The target loads a .env file; this is switched off for agents.").into()));
        }
        if let Some(x) = self.run.runs.iter().find(|x| x.outcome.is_none() && x.root == s.root && x.target.id == r.target.id) {
            return Err(("busy", "already_running", format!("{} (run {})", tr("Das Ziel läuft schon.", "The target is already running."), x.id)));
        }
        Ok(AgentReady(Box::new(r), Box::new(s)))
    }

    /// Projekt von Paneldeck, zu dessen Ordner die Wurzel gehört (das tiefste), sonst das aktive.
    fn run_project(&self, root: &Path) -> Option<u64> {
        self.projects.iter().filter(|p| !p.folder.trim().is_empty() && crate::lsp::trust::within(Path::new(&p.folder), root)).max_by_key(|p| p.folder.len()).map(|p| p.id)
    }

    /// Sitzung anlegen und den Lauf eintragen.
    fn run_spawn(&mut self, ctx: &egui::Context, r: Ready, s: Start) -> Result<u64, String> {
        let lang = self.settings.language;
        let cfg = self.settings.editor.run.clone();
        if cfg.keep_last {
            self.run_close_finished(Some((&s.root, &r.target.id)));
        }
        let token = wrap::new_token();
        let label = r.target.label();
        let what = match &s.what {
            // Neu starten soll dasselbe Ziel neu vorbereiten, nicht die eingesetzten Werte.
            What::Direct(t) => What::Direct(t.clone()),
            w => w.clone(),
        };
        let launch = RunLaunch { cmds: r.cmds, token: token.clone(), env: r.env };
        let started_at = SystemTime::now();
        let session = self.new_session(
            ctx,
            NewOpts {
                shell_id: Some(r.shell.id.clone()),
                cwd: Some(start::session_cwd(&r.target, &s.root).to_string_lossy().to_string()),
                name: Some(format!("▶ {}", crate::mcp::short(&label, 60))),
                profile: Some(0),
                group: Some(lang.t("Läufe", "Runs").to_string()),
                quiet: true,
                project: self.run_project(&s.root),
                run: Some(Box::new(launch)),
                ..Default::default()
            },
        );
        if let Some(e) = self.entries.get(&session).and_then(|e| e.error.clone()) {
            self.close_session(session);
            return Err(e);
        }
        let id = self.run.id();
        let repl = s.repl.is_some();
        if let Some((k, text)) = s.repl {
            self.run.repls.insert((s.root.clone(), k), (session, Some((text, Instant::now()))));
        }
        if s.by == By::User && !repl {
            let dir = self.dir.clone();
            let p = self.run.store(&dir).project_mut(&s.root, crate::app::update::now_unix());
            // Einzelne Tests ändern den Fingerabdruck des Ziels nicht, an dem Agenten gemessen werden.
            p.seen.insert(r.target.id.clone(), r.fingerprint);
            if let What::Id(i) = &what {
                p.last_target = i.clone();
            }
            self.run.store(&dir).save(&dir);
        }
        if !repl {
            // Fehler des vorigen Laufs desselben Ziels gelten nicht mehr.
            for x in self.run.runs.iter_mut().filter(|x| x.root == s.root && x.target.id == r.target.id) {
                x.problems.clear();
            }
        }
        self.run.runs.push(RunRec {
            id,
            session,
            project: self.entries.get(&session).map(|e| e.meta.project).unwrap_or_default(),
            root: s.root,
            target: r.target,
            what,
            inputs: s.inputs,
            label,
            token,
            started: Instant::now(),
            started_at,
            outcome: None,
            ms: 0,
            stop_at: None,
            killed: false,
            restart: false,
            by: s.by,
            all: s.all,
            results: None,
            problems: Vec::new(),
            parsing: false,
            repl,
        });
        while self.run.runs.len() > MAX_RUNS {
            let Some(i) = self.run.runs.iter().position(|x| x.outcome.is_some()) else { break };
            self.run.runs.remove(i);
        }
        self.run_event("run_started", id);
        if cfg.show_terminal && s.by == By::User {
            self.run_show(session);
        }
        Ok(id)
    }

    /// Anschlussstelle für `get_events` (3.14.0, #461): `run_started`, `run_finished`, `tests_finished`.
    fn run_event(&mut self, _kind: &'static str, _run: u64) {}

    /// Terminal eines Laufs zeigen.
    fn run_show(&mut self, session: u64) {
        let Some(project) = self.entries.get(&session).map(|e| e.meta.project) else { return };
        self.set_mode(titlebar::Mode::Terminals);
        self.switch_project(project);
        self.activate(session);
    }

    fn run_html(&mut self, root: &Path, file: &Path) {
        let lang = self.settings.language;
        let mut target = file.to_string_lossy().to_string();
        if self.settings.editor.run.html_server {
            if !self.run.server.as_ref().is_some_and(|s| s.running() && s.root == root) {
                self.run.server = match html_server::Server::start(root, html_server::IDLE) {
                    Ok(s) => Some(s),
                    Err(e) => {
                        self.push_toast(format!("{}: {e}", lang.t("Der HTML-Server startet nicht", "The HTML server does not start")), toasts::ToastKind::Error, None);
                        return;
                    }
                };
            }
            if let Some(u) = self.run.server.as_ref().and_then(|s| s.url(file)) {
                target = u;
            }
        }
        if !crate::platform::open::launch(&target) {
            self.push_toast(lang.t("Der Browser ließ sich nicht öffnen.", "The browser could not be opened.").into(), toasts::ToastKind::Error, None);
        }
    }

    fn run_last_target(&mut self, root: &Path) -> Option<String> {
        let dir = self.dir.clone();
        self.run.store(&dir).project(root).map(|p| p.last_target.clone()).filter(|t| !t.is_empty())
    }

    // ---- Stopp und Neustart

    /// Laufenden Lauf stoppen: Strg+C, nach fünf Sekunden (oder beim zweiten Mal) der Prozessbaum unter der Shell.
    pub(super) fn run_stop(&mut self, id: u64) -> bool {
        let Some(r) = self.run.runs.iter_mut().find(|r| r.id == id && r.outcome.is_none()) else { return false };
        let Some(s) = self.entries.get(&r.session).and_then(|e| e.live.as_ref()) else { return false };
        match r.stop_at {
            None => {
                r.stop_at = Some(Instant::now());
                let k = crate::vtkeys::KeyPress::new(Key::C, Modifiers::CTRL);
                let out = crate::vtkeys::encode_key(&k, s.key_mode());
                s.write_raw(if out.bytes.is_empty() { b"\x03" } else { &out.bytes });
            }
            Some(_) => run_kill(r, s),
        }
        true
    }

    /// Der Lauf, den Stopp und Neustart meinen: der neueste laufende (Stopp) bzw. der neueste der Wurzel.
    fn run_current(&self, running: bool) -> Option<u64> {
        let root = self.run_root();
        let hit = |r: &&RunRec| !r.repl && (!running || r.outcome.is_none());
        self.run.runs.iter().rev().filter(hit).find(|r| Some(&r.root) == root.as_ref()).or_else(|| self.run.runs.iter().rev().find(hit)).map(|r| r.id)
    }

    fn run_restart(&mut self, ctx: &egui::Context, id: u64) {
        let Some(r) = self.run.runs.iter_mut().find(|r| r.id == id) else { return };
        if r.outcome.is_none() {
            r.restart = true;
            if r.stop_at.is_none() {
                self.run_stop(id);
            }
            return;
        }
        let s = Start { root: r.root.clone(), what: r.what.clone(), inputs: r.inputs.clone(), by: By::User, all: r.all, parallel: false, repl: None };
        self.run_begin(ctx, s);
    }

    /// Beendete Läufe schließen (alle oder nur die eines Ziels). Laufende Prozesse schließt das nie.
    fn run_close_finished(&mut self, only: Option<(&Path, &str)>) {
        let v: Vec<u64> = self.run.runs.iter().filter(|r| r.outcome.is_some() && only.is_none_or(|(p, t)| r.root == p && r.target.id == t)).map(|r| r.session).collect();
        for s in v {
            // Ein Terminal, in dem der Nutzer inzwischen etwas anderes gestartet hat, bleibt.
            if self.entries.get(&s).is_some_and(|e| e.exited() || !e.live.as_ref().is_some_and(|l| l.job_has_leftovers())) {
                self.close_session(s);
            }
        }
    }

    // ---- je Bild

    pub(super) fn poll_runs(&mut self, ctx: &egui::Context) {
        if !std::mem::replace(&mut self.run.cleaned, true) {
            std::thread::spawn(|| temp::clean(&temp::base(), SystemTime::now(), temp::MAX_AGE));
        }
        let msgs: Vec<Msg> = self.run.chan.as_ref().map(|c| c.1.try_iter().collect()).unwrap_or_default();
        for m in msgs {
            match m {
                Msg::Scanned { root, targets, truncated, prints, programs, by_user } => self.run_scanned(root, targets, truncated, prints, programs, by_user),
                Msg::Prepared { start, p } => self.run_prepared(ctx, start, *p),
                Msg::Parsed { run, results, problems } => self.run_parsed(run, results, problems),
                Msg::Discovered { root, target, mut cases } => {
                    let dir = self.dir.clone();
                    if let Some(p) = self.run.store(&dir).project(&root) {
                        p.apply_tests(&target, &mut cases);
                    }
                    let k = (root, target);
                    self.run.test_loading.remove(&k);
                    self.run.tests.insert(k, cases);
                }
                Msg::Listed { root, target, out } => self.run_listed(ctx, root, target, out),
            }
        }
        let mut done: Vec<(u64, Outcome, u64)> = Vec::new();
        for r in self.run.runs.iter_mut().filter(|r| r.outcome.is_none()) {
            let Some(s) = self.entries.get(&r.session).and_then(|e| e.live.as_ref()) else {
                done.push((r.id, Outcome::Lost, 0));
                continue;
            };
            let end = {
                let st = s.shell_state.lock().unwrap_or_else(|e| e.into_inner());
                run_ended(&r.token, st.run_exit.as_ref(), st.prompt_seq, r.stop_at.is_some()).map(|(o, l)| (o, l.unwrap_or(u64::MAX)))
            };
            if let Some((o, l)) = end {
                done.push((r.id, o, if l == u64::MAX { s.abs_cursor_line() } else { l }));
            } else if s.has_exited() {
                done.push((r.id, if r.stop_at.is_some() { Outcome::Stopped } else { Outcome::Lost }, s.abs_cursor_line()));
            } else if let Some(t) = r.stop_at {
                if t.elapsed() > STOP_GRACE && !r.killed {
                    run_kill(r, s);
                }
                // Ohne Shell-Integration und ohne Meldung der Hülle: nach dem Beenden gilt der Lauf als gestoppt.
                if r.killed && t.elapsed() > STOP_GRACE * 2 {
                    done.push((r.id, Outcome::Stopped, s.abs_cursor_line()));
                }
            }
        }
        for (id, o, line) in done {
            self.run_finished(ctx, id, o, line);
        }
        self.run_poll_repls();
        if self.run.runs.iter().any(|r| r.outcome.is_none()) || !self.run.starts.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn run_finished(&mut self, ctx: &egui::Context, id: u64, o: Outcome, line: u64) {
        let matchers_on = self.settings.editor.run.matchers;
        let toast = self.settings.editor.run.toast;
        let lang = self.settings.language;
        let tx = self.run.tx();
        let Some(r) = self.run.runs.iter_mut().find(|r| r.id == id) else { return };
        r.outcome = Some(o);
        r.ms = r.started.elapsed().as_millis() as u64;
        let (session, restart, repl, by) = (r.session, r.restart, r.repl, r.by);
        let want = (r.target.test.is_some() || matchers_on) && o != Outcome::Lost && !repl;
        r.parsing = want;
        if let Some(e) = self.entries.get_mut(&session) {
            e.meta.name = format!("{} {}", e.meta.name, o.mark());
        }
        if want {
            let lines = self.entries.get(&session).and_then(|e| e.live.as_ref()).map(|s| s.text_abs(line.saturating_sub(MAX_LINES), line)).unwrap_or_default();
            let (target, root, at) = (r.target.clone(), r.root.clone(), r.started_at);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let results = target.test.and_then(|tool| report::read(&target, at).or_else(|| console::parse(tool, &lines)));
                let cwd = start::session_cwd(&target, &root);
                let problems = if matchers_on { matchers::parse(&lines).into_iter().filter_map(|p| Some((matchers::locate(&p.file, &cwd, &root)?, p))).collect() } else { Vec::new() };
                let _ = tx.send(Msg::Parsed { run: id, results, problems });
                ctx.request_repaint();
            });
        }
        if repl {
            return;
        }
        let (root, tid, after, label, ms) = (r.root.clone(), r.target.id.clone(), r.target.after.clone(), r.label.clone(), r.ms);
        let exit = if let Outcome::Done(e) = o { e } else { None };
        let dir = self.dir.clone();
        self.run.store(&dir).project_mut(&root, crate::app::update::now_unix()).results.insert(tid, Last { status: o.id().into(), exit, ms, at: crate::app::update::now_unix() });
        self.run.store(&dir).save(&dir);
        self.run_event("run_finished", id);
        if toast {
            let t = match o {
                Outcome::Done(Some(0)) => format!("✓ {label} ({})", duration_text(ms)),
                Outcome::Done(Some(c)) => format!("✗ {label}: {} {c} ({})", lang.t("Exit-Code", "exit code"), duration_text(ms)),
                Outcome::Done(None) => format!("✗ {label} ({})", duration_text(ms)),
                Outcome::Stopped => format!("{label}: {}", lang.t("gestoppt", "stopped")),
                Outcome::Lost => format!("{label}: {}", lang.t("Sitzung geschlossen", "session closed")),
            };
            self.push_toast(t, if o.ok() || o == Outcome::Stopped { toasts::ToastKind::Info } else { toasts::ToastKind::Warning }, None);
        }
        if o.ok() && by == By::User {
            match after {
                After::Nothing => {}
                After::Open(p) if p.is_file() => {
                    crate::platform::open::launch(&p.to_string_lossy());
                }
                After::Reveal(p) if p.is_dir() => crate::platform::open::folder(&p),
                _ => {}
            }
        }
        if restart {
            if let Some(r) = self.run.runs.iter_mut().find(|r| r.id == id) {
                r.restart = false;
            }
            self.run_restart(ctx, id);
        }
    }

    fn run_parsed(&mut self, run: u64, results: Option<Results>, problems: Vec<(PathBuf, Problem)>) {
        let dir = self.dir.clone();
        let Some(r) = self.run.runs.iter_mut().find(|r| r.id == run) else { return };
        r.parsing = false;
        r.problems = problems;
        r.results = results;
        let Some(res) = r.results.clone() else { return };
        // `<ziel>#<test>` gehört zum Baum des Ziels.
        let tid = r.target.id.split('#').next().unwrap_or_default().to_string();
        let k = (r.root.clone(), tid.clone());
        let all = r.all && !res.cases.is_empty() && matches!(r.outcome, Some(Outcome::Done(_)));
        let tree = self.run.tests.entry(k.clone()).or_default();
        // Stellen aus der statischen Suche behalten: Berichte nennen sie nicht immer.
        let old = std::mem::take(tree);
        *tree = old.clone();
        tests_tree::merge(tree, &res, all);
        for c in tree.iter_mut().filter(|c| c.line.is_none()) {
            if let Some(o) = old.iter().find(|o| o.name == c.name && o.line.is_some()) {
                (c.file, c.line) = (o.file.clone(), o.line);
            }
        }
        let marks = tree.clone();
        self.run.store(&dir).project_mut(&k.0, crate::app::update::now_unix()).set_tests(&tid, &marks);
        self.run.store(&dir).save(&dir);
        self.run_event("tests_finished", run);
    }

    // ---- Tests

    /// Tests eines Ziels statisch suchen (Hintergrund), wenn noch keine da sind.
    fn run_discover(&mut self, ctx: &egui::Context, root: &Path, again: bool) {
        let Some(v) = self.run.targets(root).cloned() else { return };
        for t in v.iter().filter(|t| t.role == Role::Test && t.test.is_some()) {
            let k = (root.to_path_buf(), t.id.clone());
            if (self.run.tests.contains_key(&k) && !again) || !self.run.test_loading.insert(k) {
                continue;
            }
            let (tx, t, root, ctx) = (self.run.tx(), t.clone(), root.to_path_buf(), ctx.clone());
            std::thread::spawn(move || {
                let cases = tests_tree::discover(&root, &t);
                let _ = tx.send(Msg::Discovered { root, target: t.id, cases });
                ctx.request_repaint();
            });
        }
    }

    /// „Mit Werkzeug ermitteln“ – führt Projektcode aus: nur auf Klick und nur in vertrauten Ordnern.
    fn run_list_with_tool(&mut self, ctx: &egui::Context, root: PathBuf, target: String) {
        let lang = self.settings.language;
        if !self.run_trusted(&root) {
            self.ed.run_hint(lang.t("Dafür muss dem Ordner vertraut werden (einmal ▶ drücken).", "The folder must be trusted for this (press ▶ once)."));
            return;
        }
        let Some(t) = self.run.targets(&root).and_then(|v| v.iter().find(|t| t.id == target)).cloned() else { return };
        let k = (root.clone(), target.clone());
        if !self.run.test_loading.insert(k) {
            return;
        }
        let (tx, ctx) = (self.run.tx(), ctx.clone());
        std::thread::spawn(move || {
            let out = listing::run(&t, &crate::run::system_finder(&root), &root);
            let _ = tx.send(Msg::Listed { root, target, out });
            ctx.request_repaint();
        });
    }

    fn run_listed(&mut self, ctx: &egui::Context, root: PathBuf, target: String, out: Option<listing::Listed>) {
        let lang = self.settings.language;
        let k = (root.clone(), target.clone());
        self.run.test_loading.remove(&k);
        match out {
            None => self.ed.run_hint(lang.t("Das Werkzeug konnte nichts auflisten (fehlt, Fehler oder Zeitlimit).", "The tool could not list anything (missing, error or time limit).")),
            Some(listing::Listed::Tests(mut v)) => {
                // Stand und Stellen der schon bekannten Tests behalten.
                let old = self.run.tests.remove(&k).unwrap_or_default();
                for c in v.iter_mut() {
                    if let Some(o) = old.iter().find(|o| o.name == c.name && (o.suite == c.suite || o.suite.is_empty() || c.suite.is_empty())) {
                        *c = Case { suite: c.suite.clone(), ..o.clone() };
                    }
                }
                self.run.tests.insert(k, v);
            }
            Some(listing::Listed::Tasks(v)) => {
                let Some(src) = v.first().map(|t| t.source.clone()) else {
                    self.ed.run_hint(lang.t("Das Werkzeug hat keine Aufgaben gemeldet.", "The tool reported no tasks."));
                    return;
                };
                if let Some(st) = self.run.roots.get_mut(&root) {
                    st.listed.insert(src.clone(), (stamp(&src), v));
                    st.at = None;
                }
                self.run_scan(ctx, &root);
            }
        }
    }

    fn run_cases(&mut self, ctx: &egui::Context, root: PathBuf, target: &str, pick: impl Fn(&Case) -> bool) {
        let lang = self.settings.language;
        let Some(t) = self.run.targets(&root).and_then(|v| v.iter().find(|t| t.id == target)).cloned() else { return };
        let cases: Vec<Case> = self.run.tests.get(&(root.clone(), target.to_string())).map(|v| v.iter().filter(|c| pick(c)).cloned().collect()).unwrap_or_default();
        match tests_tree::only(&t, &cases.iter().collect::<Vec<_>>()) {
            Some(n) => self.run_user(ctx, root, What::Direct(Box::new(n)), false),
            None => self.ed.run_hint(lang.t("Diese Auswahl lässt sich nicht einzeln starten.", "This selection cannot be started on its own.")),
        }
    }

    /// Test am Cursor: Name aus der statischen Suche in der offenen Datei.
    fn run_test_at_cursor(&mut self, ctx: &egui::Context) {
        let lang = self.settings.language;
        let (Some(root), Some(file), Some(text), Some((line, _))) = (self.run_root(), self.ed.active_run_file(), self.ed.active_run_text(), self.ed.run_cursor()) else { return };
        let Some(v) = self.run.targets(&root).cloned() else {
            self.run_scan(ctx, &root);
            self.ed.run_hint(lang.t("Ziele werden noch erkannt – gleich noch einmal versuchen.", "Targets are still being detected – try again in a moment."));
            return;
        };
        // Das Test-Ziel mit dem tiefsten Ordner über der Datei.
        let hit = v
            .iter()
            .filter(|t| t.role == Role::Test && t.test.is_some())
            .filter_map(|t| Some((t, t.source.parent()?)))
            .filter(|(_, d)| crate::lsp::trust::within(d, &file))
            .max_by_key(|(_, d)| d.components().count())
            .and_then(|(t, d)| {
                let cases = tests_tree::find_in(t.test?, &detect::rel(d, &file), &text);
                let c = tests_tree::at_line(&cases, line)?.clone();
                tests_tree::only(t, &[&c])
            });
        match hit {
            Some(t) => self.run_user(ctx, root, What::Direct(Box::new(t)), false),
            None => self.ed.run_hint(lang.t("Am Cursor steht kein Test, den Paneldeck kennt.", "There is no test at the cursor that Paneldeck knows.")),
        }
    }

    // ---- REPL

    fn run_selection(&mut self, ctx: &egui::Context) {
        let (Some(root), Some(file)) = (self.run_root(), self.ed.active_run_file()) else { return };
        let Some(k) = Repl::of_file(&file) else {
            self.run_user(ctx, root, What::File(file), true);
            return;
        };
        let Some(text) = self.ed.run_selection_or_line() else { return };
        let text = k.prepare(&text);
        if text.trim().is_empty() {
            return;
        }
        let key = (root.clone(), k);
        if let Some((s, _)) = self.run.repls.get(&key)
            && self.run.runs.iter().any(|r| r.session == *s && r.outcome.is_none())
            && let Some(l) = self.entries.get(s).and_then(|e| e.live.as_ref())
        {
            send_repl(l, &text);
            return;
        }
        let dir = self.dir.clone();
        let project_tools = self.ed.smart.trust(&dir).project_answer(&root) == Some(true);
        let base = temp::base();
        let cx = crate::run::file::FileCx { root: &root, targets: &[], project_tools, compiler: Default::default(), temp: &base, wsl: false };
        let t = k.target(&root, crate::run::file::python_for(&cx, &file));
        self.run_begin(ctx, Start { root, what: What::Direct(Box::new(t)), inputs: Vec::new(), by: By::User, all: false, parallel: true, repl: Some((k, text)) });
    }

    /// Wartenden Text senden, sobald die REPL ruhig ist (ihr Prompt steht).
    fn run_poll_repls(&mut self) {
        for (s, wait) in self.run.repls.values_mut() {
            let Some((text, since)) = wait.as_ref() else { continue };
            let Some(l) = self.entries.get(s).and_then(|e| e.live.as_ref()) else {
                *wait = None;
                continue;
            };
            let quiet = l.output_stamp() > 0 && l.quiet_for() > Duration::from_millis(700) && since.elapsed() > Duration::from_millis(1500);
            if quiet || since.elapsed() > Duration::from_secs(20) {
                send_repl(l, text);
                *wait = None;
            }
        }
    }

    // ---- Befehle aus Leiste, Palette, Tasten, Bereich „Tests“

    pub(super) fn run_cmd(&mut self, ctx: &egui::Context, c: RunCmd) {
        let lang = self.settings.language;
        let dir = self.dir.clone();
        let root = self.run_root();
        match c {
            RunCmd::File => match (root, self.ed.active_run_file()) {
                (Some(r), Some(f)) => self.run_user(ctx, r, What::File(f), true),
                _ => self.ed.run_hint(lang.t("Die Datei erst speichern.", "Save the file first.")),
            },
            RunCmd::Selection => self.run_selection(ctx),
            RunCmd::Target(id) => {
                if let Some(r) = root {
                    self.run_user(ctx, r, What::Id(id), true);
                }
            }
            RunCmd::Last => {
                if let Some(r) = root {
                    match self.run_last_target(&r) {
                        Some(id) => self.run_user(ctx, r, What::Id(id), true),
                        None => self.ed.run_hint(lang.t("Noch kein Ziel gestartet.", "No target started yet.")),
                    }
                }
            }
            RunCmd::Stop(id) => {
                if let Some(id) = id.or_else(|| self.run_current(true)) {
                    self.run_stop(id);
                }
            }
            RunCmd::Restart(id) => match id.or_else(|| self.run_current(false)) {
                Some(id) => self.run_restart(ctx, id),
                None => self.ed.run_hint(lang.t("Noch nichts gestartet.", "Nothing started yet.")),
            },
            RunCmd::Show(s) => self.run_show(s),
            RunCmd::CloseFinished => self.run_close_finished(None),
            RunCmd::Scan => {
                if let Some(r) = root {
                    self.run_scan(ctx, &r);
                }
            }
            RunCmd::ToggleTests => {
                self.ed.run.tests_open = !self.ed.run.tests_open;
                if self.ed.run.tests_open
                    && let Some(r) = root
                {
                    self.run_scan(ctx, &r);
                }
            }
            RunCmd::RefreshTests => {
                if let Some(r) = root {
                    self.run_discover(ctx, &r, true);
                }
            }
            RunCmd::TestAtCursor => self.run_test_at_cursor(ctx),
            RunCmd::Test(t, suite, name) => {
                if let Some(r) = root {
                    self.run_cases(ctx, r, &t, |c| c.suite == suite && c.name == name);
                }
            }
            RunCmd::RerunFailed(t) => {
                if let Some(r) = root {
                    self.run_cases(ctx, r, &t, |c| c.status == tests_tree::Status::Failed);
                }
            }
            RunCmd::List(t) => {
                if let Some(r) = root {
                    self.run_list_with_tool(ctx, r, t);
                }
            }
            RunCmd::Open(f, line) => {
                if let Err(e) = self.editor_open_at(&f, line.saturating_sub(1) as usize, 0) {
                    self.notify_text(e);
                }
            }
            RunCmd::Goto(target, file, line) => {
                let Some(r) = root else { return };
                let Some(d) = self.run.targets(&r).and_then(|v| v.iter().find(|t| t.id == target)).and_then(|t| t.source.parent().map(Path::to_path_buf)) else { return };
                match matchers::locate(&file, &d, &r) {
                    Some(p) => self.run_cmd(ctx, RunCmd::Open(p, line)),
                    None => self.ed.run_hint(lang.t("Die Datei liegt nicht im Projekt.", "The file is not in the project.")),
                }
            }
            RunCmd::Shell(target, shell) => {
                if let Some(r) = root {
                    let p = self.run.store(&dir).project_mut(&r, crate::app::update::now_unix());
                    match shell {
                        Some(s) => p.shells.insert(target, s),
                        None => p.shells.remove(&target),
                    };
                    self.run.store(&dir).save(&dir);
                }
            }
            RunCmd::LanguageShell(ext, shell) => {
                match shell {
                    Some(s) => self.settings.editor.run.language_shells.insert(ext, s),
                    None => self.settings.editor.run.language_shells.remove(&ext),
                };
            }
            RunCmd::Configs => {
                if let Some(root) = root {
                    let list: Vec<ConfigEdit> = self.run.store(&dir).project(&root).map(|p| p.configs.iter().cloned().map(ConfigEdit::new).collect()).unwrap_or_default();
                    self.run.ask = Some(Ask::Configs { root, list, sel: 0 });
                }
            }
            RunCmd::KeepAsProcess(id) => {
                let Some(r) = root else { return };
                let Some(t) = self.run.targets(&r).and_then(|v| v.iter().find(|t| t.id == id)).cloned() else { return };
                self.run_keep_as_process(&r, &t);
            }
        }
    }

    /// Ziel als Eintrag der Prozessliste: öffnet den Dialog vorbelegt, gespeichert wird erst dort.
    fn run_keep_as_process(&mut self, root: &Path, t: &Target) {
        let mut d = crate::procs::ProcDef::new(0, &t.name, &t.command_text());
        d.cwd = start::session_cwd(t, root).to_string_lossy().to_string();
        d.project = self.run_project(root).unwrap_or(0);
        self.proc_edit_new(d);
    }

    /// Stand für Leiste, Statusleiste und Bereich „Tests“ (vor dem Zeichnen des Editors).
    pub(super) fn run_publish_view(&mut self, ctx: &egui::Context) {
        let root = self.run_root();
        if let Some(r) = &root {
            // Einmal von selbst (statisch), danach beim Öffnen der Auswahl und bei jedem Start.
            if self.run.roots.get(r).is_none_or(|s| !s.user && !s.loading) {
                self.run_scan(ctx, r);
            }
            if self.ed.run.tests_open {
                self.run_discover(ctx, r, false);
            }
        }
        let dir = self.dir.clone();
        let trusted = root.as_ref().is_some_and(|r| self.run_trusted(r));
        let file = self.ed.active_run_file();
        let tests_open = self.ed.run.tests_open;
        self.run.store(&dir);
        let run = &self.run;
        let v = &mut self.ed.run;
        v.trusted = trusted;
        v.shells = self.shells.iter().map(|s| (s.id.clone(), s.label.clone())).collect();
        v.language_shells = self.settings.editor.run.language_shells.clone();
        v.rows = run
            .runs
            .iter()
            .rev()
            .filter(|r| !r.repl && self.entries.contains_key(&r.session))
            .take(20)
            .map(|r| RunRow {
                run: r.id,
                session: r.session,
                label: r.label.clone(),
                state: match r.outcome {
                    None if r.stop_at.is_some() => RowState::Stopping,
                    None => RowState::Running,
                    Some(o) => RowState::Done(o),
                },
                ms: if r.outcome.is_none() { r.started.elapsed().as_millis() as u64 } else { r.ms },
            })
            .collect();
        v.problems = run
            .runs
            .iter()
            .filter(|r| Some(&r.root) == root.as_ref())
            .flat_map(|r| r.problems.iter().map(|(f, p)| ProblemRow { source: r.label.clone(), file: f.clone(), problem: p.clone() }))
            .collect();
        v.last = root.as_ref().and_then(|r| run.store.as_ref()?.project(r)).map(|p| p.last_target.clone()).unwrap_or_default();
        let st = root.as_ref().and_then(|r| run.roots.get(r));
        v.scanning = st.is_some_and(|s| s.loading);
        v.truncated = st.is_some_and(|s| s.truncated);
        v.targets = st.map(|s| s.targets.clone()).unwrap_or_default();
        v.programs = st.map(|s| s.programs.clone()).unwrap_or_default();
        v.target_shells = root.as_ref().and_then(|r| run.store.as_ref()?.project(r)).map(|p| p.shells.clone()).unwrap_or_default();
        v.marks = root.as_ref().and_then(|r| run.store.as_ref()?.project(r)).map(|p| p.results.iter().map(|(k, l)| (k.clone(), (l.status == "succeeded", l.ms))).collect()).unwrap_or_default();
        v.package = match (&root, &file) {
            (Some(r), Some(f)) => detect::package_of(r, &v.targets, f),
            _ => None,
        };
        if tests_open {
            let key = |t: &Target| (root.clone().unwrap_or_default(), t.id.clone());
            v.tests = v
                .targets
                .iter()
                .filter(|t| t.role == Role::Test && t.test.is_some())
                .map(|t| TestGroup { target: t.id.clone(), label: t.label(), cases: run.tests.get(&key(t)).cloned().unwrap_or_default(), loading: run.test_loading.contains(&key(t)), can_list: listing::command(t).is_some() })
                .collect();
        }
        v.root = root;
    }

    // ---- Rückfragen

    pub(super) fn run_dialogs_ui(&mut self, ctx: &egui::Context) {
        let Some(ask) = self.run.ask.take() else { return };
        let lang = self.settings.language;
        let id = |s: &str| Id::new(("run_ask", s.to_string()));
        match ask {
            Ask::Trust { folder, start, what } => {
                let mut choice: Option<Option<PathBuf>> = None;
                let unc = folder.to_string_lossy().starts_with("\\\\");
                let r = style::modal(id("trust")).show(ctx, |ui| {
                    ui.set_max_width(520.0);
                    ui.heading(lang.t("Diesem Ordner vertrauen?", "Trust this folder?"));
                    ui.add_space(style::S2);
                    ui.label(lang.t("Ein Lauf führt Code aus diesem Projekt mit deinen Rechten aus. Ausgeführt würde:", "A run executes code of this project with your rights. This would be executed:"));
                    ui.monospace(crate::mcp::short(&what, 400));
                    ui.add_space(style::S1);
                    ui.label(lang.t("Das Vertrauen gilt für den Ordner samt Unterordnern, auch für den Smart-Modus. Entziehen: Einstellungen → Editor.", "The trust applies to the folder and its subfolders, also for smart mode. Revoke it in Settings → Editor."));
                    ui.label(RichText::new(folder.display().to_string()).strong());
                    ui.add_space(style::S3);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(lang.t("Vertrauen und ausführen", "Trust and run")).clicked() {
                            choice = Some(Some(folder.clone()));
                        }
                        if !unc && ui.button(lang.t("Übergeordneten Ordner vertrauen …", "Trust parent folder …")).clicked()
                            && let Some(p) = crate::platform::notify::pick_folder(&folder.parent().unwrap_or(&folder).to_string_lossy())
                        {
                            choice = Some(Some(PathBuf::from(p)));
                        }
                        if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                            choice = Some(None);
                        }
                    });
                });
                if r.should_close() && choice.is_none() {
                    choice = Some(None);
                }
                match choice {
                    None => self.run.ask = Some(Ask::Trust { folder, start, what }),
                    Some(None) => {}
                    Some(Some(p)) => {
                        let dir = self.dir.clone();
                        match self.ed.smart_trust(&p, &dir) {
                            Err(e) => self.notify_text(e),
                            Ok(()) if self.run_trusted(&folder) => {
                                self.run_begin(ctx, *start);
                            }
                            Ok(()) => self.notify_text(lang.t("Der gewählte Ordner enthält das Projekt nicht.", "The chosen folder does not contain the project.").into()),
                        }
                    }
                }
            }
            Ask::Running { ready, start, run } => {
                let mut choice = None;
                let r = style::modal(id("running")).show(ctx, |ui| {
                    ui.set_max_width(460.0);
                    ui.heading(lang.t("Das Ziel läuft schon", "The target is already running"));
                    ui.add_space(style::S2);
                    ui.label(ready.target.label());
                    ui.add_space(style::S3);
                    ui.horizontal_wrapped(|ui| {
                        for (i, t) in [lang.t("Stoppen & neu starten", "Stop & restart"), lang.t("Parallel ausführen", "Run in parallel"), lang.t("Abbrechen", "Cancel")].iter().enumerate() {
                            if ui.button(*t).clicked() {
                                choice = Some(i);
                            }
                        }
                    });
                });
                match choice.or(r.should_close().then_some(2)) {
                    None => self.run.ask = Some(Ask::Running { ready, start, run }),
                    Some(0) => self.run_restart(ctx, run),
                    Some(1) => {
                        if let Err(e) = self.run_spawn(ctx, *ready, *start) {
                            self.push_toast(e, toasts::ToastKind::Error, None);
                        }
                    }
                    Some(_) => {}
                }
            }
            Ask::Inputs { name, mut fields, mut start } => {
                let mut choice = None;
                let r = style::modal(id("inputs")).show(ctx, |ui| {
                    ui.set_max_width(460.0);
                    ui.heading(format!("{} {}", lang.t("Eingaben für", "Input for"), crate::mcp::short(&name, 60)));
                    ui.add_space(style::S2);
                    for (n, (i, v)) in fields.iter_mut().enumerate() {
                        ui.label(if i.description.is_empty() { &i.id } else { &i.description });
                        if i.options.is_empty() {
                            ui.add(egui::TextEdit::singleline(v).password(i.password).desired_width(420.0));
                        } else {
                            let shown = i.options.iter().find(|o| o.1 == *v).map(|o| o.0.clone()).unwrap_or_default();
                            egui::ComboBox::from_id_salt(("run_input", n)).selected_text(shown).width(300.0).show_ui(ui, |ui| {
                                for (l, o) in &i.options {
                                    ui.selectable_value(v, o.clone(), l);
                                }
                            });
                        }
                        ui.add_space(style::S1);
                    }
                    ui.add_space(style::S2);
                    ui.horizontal(|ui| {
                        if ui.button(lang.t("Ausführen", "Run")).clicked() {
                            choice = Some(true);
                        }
                        if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                            choice = Some(false);
                        }
                    });
                });
                match choice.or(r.should_close().then_some(false)) {
                    None => self.run.ask = Some(Ask::Inputs { name, fields, start }),
                    Some(true) => {
                        start.inputs = fields.into_iter().map(|(i, v)| (i.id, v)).collect();
                        self.run_begin(ctx, *start);
                    }
                    Some(false) => {}
                }
            }
            Ask::Configs { root, mut list, mut sel } => {
                let mut choice = None;
                let shells: Vec<(String, String)> = self.shells.iter().map(|s| (s.id.clone(), s.label.clone())).collect();
                let r = style::modal(id("configs")).show(ctx, |ui| {
                    ui.set_max_width(620.0);
                    ui.heading(lang.t("Eigene Lauf-Konfigurationen", "Own run configurations"));
                    ui.label(RichText::new(root.display().to_string()).small());
                    ui.label(RichText::new(lang.t("Nur im Datenordner von Paneldeck gespeichert, nie im Projekt. Platzhalter: ${file}, ${workspaceFolder}, ${env:NAME}.", "Stored only in Paneldeck's data folder, never in the project. Placeholders: ${file}, ${workspaceFolder}, ${env:NAME}.")).small());
                    ui.add_space(style::S2);
                    ui.horizontal_wrapped(|ui| {
                        for (i, c) in list.iter().enumerate() {
                            let n = if c.c.name.trim().is_empty() { lang.t("(ohne Name)", "(no name)") } else { &c.c.name };
                            if ui.selectable_label(sel == i, n).clicked() {
                                sel = i;
                            }
                        }
                        if ui.button(lang.t("+ Neu", "+ New")).clicked() {
                            list.push(ConfigEdit::default());
                            sel = list.len() - 1;
                        }
                    });
                    ui.add_space(style::S2);
                    let mut remove = false;
                    if let Some(c) = list.get_mut(sel) {
                        egui::Grid::new("run_cfg").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                            ui.label(lang.t("Name", "Name"));
                            ui.add(egui::TextEdit::singleline(&mut c.c.name).desired_width(420.0));
                            ui.end_row();
                            ui.label(lang.t("Programm", "Program"));
                            ui.add(egui::TextEdit::singleline(&mut c.c.command).hint_text("npm").desired_width(420.0));
                            ui.end_row();
                            ui.label(lang.t("Argumente (je Zeile eins)", "Arguments (one per line)"));
                            ui.add(egui::TextEdit::multiline(&mut c.args).desired_rows(3).desired_width(420.0));
                            ui.end_row();
                            ui.label(lang.t("Umgebung (NAME=Wert, Klartext)", "Environment (NAME=value, plain text)"));
                            ui.add(egui::TextEdit::multiline(&mut c.env).desired_rows(2).desired_width(420.0));
                            ui.end_row();
                            ui.label(lang.t("Ordner", "Folder"));
                            ui.add(egui::TextEdit::singleline(&mut c.c.cwd).hint_text("${workspaceFolder}").desired_width(420.0));
                            ui.end_row();
                            ui.label("Shell");
                            let std = lang.t("Standard", "Default");
                            egui::ComboBox::from_id_salt("run_cfg_shell").selected_text(shells.iter().find(|s| s.0 == c.c.shell).map_or(std, |s| s.1.as_str())).show_ui(ui, |ui| {
                                ui.selectable_value(&mut c.c.shell, String::new(), std);
                                for (i, l) in &shells {
                                    ui.selectable_value(&mut c.c.shell, i.clone(), l);
                                }
                            });
                            ui.end_row();
                        });
                        remove = ui.button(lang.t("Konfiguration entfernen", "Remove configuration")).clicked();
                    }
                    if remove {
                        list.remove(sel);
                        sel = sel.saturating_sub(1);
                    }
                    ui.add_space(style::S3);
                    ui.horizontal(|ui| {
                        if ui.button(lang.t("Speichern", "Save")).clicked() {
                            choice = Some(true);
                        }
                        if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                            choice = Some(false);
                        }
                    });
                });
                match choice.or(r.should_close().then_some(false)) {
                    None => self.run.ask = Some(Ask::Configs { root, list, sel }),
                    Some(true) => {
                        let mut v: Vec<Config> = Vec::new();
                        for c in list.into_iter().map(ConfigEdit::done).filter(|c| crate::run::valid_name(&c.name)) {
                            // Gleiche Namen ergäben gleiche Kennungen.
                            v.retain(|x| x.name != c.name);
                            v.push(c);
                        }
                        let dir = self.dir.clone();
                        self.run.store(&dir).project_mut(&root, crate::app::update::now_unix()).configs = v;
                        self.run.store(&dir).save(&dir);
                        if let Some(s) = self.run.roots.get_mut(&root) {
                            s.at = None;
                        }
                        self.run_scan(ctx, &root);
                    }
                    Some(false) => {}
                }
            }
        }
    }
}

// ---- Einstellungen → Editor → Ausführen & Tests

impl App {
    pub(super) fn editor_run_page(&mut self, ui: &mut Ui, cx: &super::settings_items::RowCx) {
        use super::settings_items::{note, srow};
        let lang = cx.lang;
        let shells: Vec<(String, String)> = self.shells.iter().map(|s| (s.id.clone(), s.label.clone())).collect();
        let r = &mut self.settings.editor.run;
        srow(ui, cx, "run_shell", |ui| {
            let std = lang.t("Automatisch", "Automatic");
            egui::ComboBox::from_id_salt("run_shell").selected_text(shells.iter().find(|s| s.0 == r.shell).map_or(std, |s| s.1.as_str())).show_ui(ui, |ui| {
                ui.selectable_value(&mut r.shell, String::new(), std);
                for (id, l) in &shells {
                    ui.selectable_value(&mut r.shell, id.clone(), l);
                }
            });
        });
        srow(ui, cx, "run_language_shells", |ui| {
            let mut gone = None;
            if r.language_shells.is_empty() {
                ui.label(RichText::new(lang.t("keine", "none")).color(style::dim(ui)));
            }
            for (e, s) in &r.language_shells {
                let l = shells.iter().find(|x| x.0 == *s).map_or(s.as_str(), |x| x.1.as_str());
                if ui.button(format!(".{e}: {l}  ✕")).on_hover_text(lang.t("Entfernen", "Remove")).clicked() {
                    gone = Some(e.clone());
                }
            }
            if let Some(e) = gone {
                r.language_shells.remove(&e);
            }
        });
        for (id, v) in [
            ("run_show_terminal", &mut r.show_terminal),
            ("run_keep_last", &mut r.keep_last),
            ("run_toast", &mut r.toast),
            ("run_matchers", &mut r.matchers),
            ("run_env_file", &mut r.env_file),
            ("run_html_server", &mut r.html_server),
        ] {
            srow(ui, cx, id, |ui| {
                style::toggle(ui, v);
            });
        }
        srow(ui, cx, "run_c_compiler", |ui| {
            use crate::run::toolchain::CCompiler;
            egui::ComboBox::from_id_salt("run_c_compiler").selected_text(r.c_compiler.label(lang)).show_ui(ui, |ui| {
                for c in CCompiler::ALL {
                    ui.selectable_value(&mut r.c_compiler, c, c.label(lang));
                }
            });
        });
        note(
            ui,
            cx,
            lang.t(
                "Beim ersten Lauf in einem Ordner fragt Paneldeck, ob du ihm vertraust – ein Lauf führt Code des Projekts mit deinen Rechten aus. Dasselbe Vertrauen gilt für den Smart-Modus; entziehen kannst du es dort.",
                "At the first run in a folder Paneldeck asks whether you trust it – a run executes code of the project with your rights. The same trust applies to smart mode; you can revoke it there.",
            ),
        );
    }
}

/// Ist der Lauf mit diesem Kennzeichen zu Ende? Die Meldung der Hülle zählt nur mit dem eigenen Kennzeichen (ein
/// Programm kann die Sequenz ausgeben, kennt es aber nicht). Kommt der Prompt ohne Meldung, hat der Nutzer die Hülle
/// abgebrochen. Liefert das Ergebnis und die Zeile der Meldung.
fn run_ended(token: &str, exit: Option<&crate::terminal::RunExit>, prompts: u64, stopping: bool) -> Option<(Outcome, Option<u64>)> {
    if let Some(x) = exit.filter(|x| x.token == token) {
        return Some((if stopping { Outcome::Stopped } else { Outcome::Done(x.exit) }, Some(x.line)));
    }
    (prompts > 0).then_some((Outcome::Stopped, None))
}

/// Prozesse unter der Shell beenden; wo das nicht geht (WSL, ohne Job), die ganze Sitzung.
fn run_kill(r: &mut RunRec, s: &Session) {
    r.killed = true;
    if !s.end_children() || s.shell_pid().is_none() {
        s.kill_tree();
    }
}

fn send_repl(s: &Session, text: &str) {
    s.paste_now(text);
    s.write_raw(b"\r");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_of_a_run() {
        let x = |t: &str, e| crate::terminal::RunExit { token: t.into(), exit: e, line: 7 };
        assert_eq!(run_ended("a", None, 0, false), None);
        assert_eq!(run_ended("a", Some(&x("b", Some(0))), 0, false), None, "fremdes Kennzeichen");
        assert_eq!(run_ended("a", Some(&x("a", Some(3))), 1, false), Some((Outcome::Done(Some(3)), Some(7))));
        assert_eq!(run_ended("a", Some(&x("a", Some(1))), 1, true), Some((Outcome::Stopped, Some(7))));
        assert_eq!(run_ended("a", None, 1, false), Some((Outcome::Stopped, None)));
    }

    #[test]
    fn configuration_fields_round_trip() {
        let c = Config { name: " n ".into(), command: "x".into(), ..Default::default() };
        let mut e = ConfigEdit::new(c);
        e.args = "a b\n\n--c".into();
        e.env = "K=v=1\nPANELDECK_X=1\nnix".into();
        let c = e.done();
        assert_eq!((c.name.as_str(), c.args.clone(), c.env.len(), c.env["K"].as_str()), ("n", vec!["a b".to_string(), "--c".into()], 1, "v=1"));
    }
}
