//! Ausführen per Klick und Tests (#369): Kern ohne egui.
//!
//! * [`Target`] beschreibt ein Lauf-Ziel als Folge von Schritten aus Programm und einzelnen Argumenten – nie als fertige
//!   Befehlszeile. [`resolve`] sucht die Programme und rechnet Pfade für die gewählte Shell um, [`wrap`] macht daraus
//!   die Kommandozeile der Sitzung (die eine Quoting-Schicht).
//! * [`detect`] und [`vscode`] lesen Projektdateien rein statisch; sie starten nie etwas.
//! * [`file`] bestimmt das Ziel der aktuellen Datei (F5).
//! * [`tests_tree`], [`report`] und [`console`] werten Tests aus, [`matchers`] Compiler-Ausgaben.
//! * [`store`] merkt Einstellungen je Projekt (intern, `run.json`).
//!
//! Die Oberfläche und die Sitzungen liegen in `app::run_ui`, die Agenten-Schnittstelle in `app::mcp::run`.

pub mod console;
pub mod detect;
pub mod file;
pub mod html_server;
pub mod listing;
pub mod matchers;
pub mod parse;
pub mod repl;
pub mod report;
pub mod settings;
pub mod start;
pub mod store;
pub mod temp;
pub mod tests_tree;
pub mod toolchain;
pub mod vscode;
pub mod wrap;

use crate::shells::ShellSpec;
use crate::state::Lang;
use std::path::{Path, PathBuf};

/// Programm eines Schritts.
#[derive(Clone, Debug, PartialEq)]
pub enum Prog {
    /// Name, über den PATH gesucht (nie im Projekt); mehrere = der erste vorhandene.
    Tool(Vec<String>),
    /// Feste Datei (Hülle des Projekts wie `gradlew`, Interpreter aus `.venv`, übersetztes Programm).
    File(PathBuf),
}

impl Prog {
    pub fn tool(n: &str) -> Prog {
        Prog::Tool(vec![n.to_string()])
    }
}

/// Argument eines Schritts. Pfade bleiben getrennt, damit sie für WSL und Git Bash umgerechnet werden.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Text(String),
    Path(PathBuf),
    /// Text direkt vor einem Pfad (`--junitxml=` + Pfad).
    Pre(String, PathBuf),
}

impl From<&str> for Arg {
    fn from(s: &str) -> Arg {
        Arg::Text(s.to_string())
    }
}
impl From<String> for Arg {
    fn from(s: String) -> Arg {
        Arg::Text(s)
    }
}
impl From<PathBuf> for Arg {
    fn from(p: PathBuf) -> Arg {
        Arg::Path(p)
    }
}

/// Ein Schritt; mehrere laufen nacheinander bis zum ersten Fehler.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub prog: Prog,
    pub args: Vec<Arg>,
    pub cwd: PathBuf,
}

impl Step {
    pub fn new(prog: Prog, args: &[&str], cwd: &Path) -> Step {
        Step { prog, args: args.iter().map(|a| Arg::from(*a)).collect(), cwd: cwd.to_path_buf() }
    }
}

/// Art eines Ziels (Teil der Kennung).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    File,
    Cargo,
    Npm,
    Dotnet,
    Go,
    Maven,
    Gradle,
    Cmake,
    Make,
    Composer,
    Rake,
    Just,
    Taskfile,
    Deno,
    Python,
    VsTask,
    VsLaunch,
    Docker,
    Config,
}

impl Kind {
    pub fn id(self) -> &'static str {
        match self {
            Kind::File => "file",
            Kind::Cargo => "cargo",
            Kind::Npm => "npm",
            Kind::Dotnet => "dotnet",
            Kind::Go => "go",
            Kind::Maven => "maven",
            Kind::Gradle => "gradle",
            Kind::Cmake => "cmake",
            Kind::Make => "make",
            Kind::Composer => "composer",
            Kind::Rake => "rake",
            Kind::Just => "just",
            Kind::Taskfile => "task",
            Kind::Deno => "deno",
            Kind::Python => "python",
            Kind::VsTask => "vscode-task",
            Kind::VsLaunch => "vscode-launch",
            Kind::Docker => "docker",
            Kind::Config => "config",
        }
    }
}

/// Rolle eines Ziels (Gruppen der Auswahl, Bereich „Tests“).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Run,
    Build,
    Test,
    Script,
}

impl Role {
    pub fn id(self) -> &'static str {
        match self {
            Role::Run => "run",
            Role::Build => "build",
            Role::Test => "test",
            Role::Script => "script",
        }
    }
}

/// Testwerkzeug eines Test-Ziels: bestimmt Berichts-Schalter, Einzeltest und Auswertung.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TestTool {
    Cargo,
    Go,
    Pytest,
    Vitest,
    Jest,
    Dotnet,
    Phpunit,
    Maven,
    Gradle,
    Ctest,
}

/// Was nach einem erfolgreichen Lauf geschieht.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum After {
    #[default]
    Nothing,
    /// Datei im Editor öffnen (PDF aus LaTeX).
    Open(PathBuf),
    /// Ordner im Dateimanager zeigen (Installer).
    Reveal(PathBuf),
}

/// Ein Lauf-Ziel.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// Stabile Kennung `<art>:<ordner relativ zur Wurzel oder .>:<name>`.
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub role: Role,
    /// Paket/Ordner für die Gruppierung (relativ zur Wurzel, `.` = Wurzel).
    pub group: String,
    /// Datei, aus der das Ziel stammt (Manifest bzw. die Datei selbst).
    pub source: PathBuf,
    /// Weitere Dateien, deren Änderung durch einen Agenten eine Rückfrage auslöst.
    pub also: Vec<PathBuf>,
    pub steps: Vec<Step>,
    /// Umgebung des Ziels (Lauf-Konfiguration, VS Code). Werte erscheinen nie in Protokollen, Antworten oder der
    /// Befehlszeile.
    pub env: Vec<(String, String)>,
    /// `.env`-Datei, die dazu geladen würde (nur mit dem Schalter).
    pub env_file: Option<PathBuf>,
    pub test: Option<TestTool>,
    pub after: After,
    /// Eigene Shell dieses Ziels (Kennung).
    pub shell: Option<String>,
    /// Nicht startbar: Grund (Deutsch, Englisch).
    pub disabled: Option<(String, String)>,
    /// Schritte mit Platzhaltern (VS Code, eigene Konfiguration); `steps` ist dann nur die Vorschau.
    pub template: Option<vscode::Template>,
}

impl Target {
    pub fn new(kind: Kind, role: Role, group: &str, name: &str, source: &Path, steps: Vec<Step>) -> Target {
        Target {
            id: format!("{}:{group}:{name}", kind.id()),
            name: name.to_string(),
            kind,
            role,
            group: group.to_string(),
            source: source.to_path_buf(),
            also: Vec::new(),
            steps,
            env: Vec::new(),
            env_file: None,
            test: None,
            after: After::Nothing,
            shell: None,
            disabled: None,
            template: None,
        }
    }

    /// Anzeigename samt Paket (`app: dev`).
    pub fn label(&self) -> String {
        if self.group == "." || self.group.is_empty() || self.kind == Kind::File { self.name.clone() } else { format!("{} ({})", self.name, self.group) }
    }

    /// Dateien, deren Änderung durch einen Agenten zählt: Quelle, weitere und Pfad-Argumente (das Skript selbst).
    pub fn files(&self) -> Vec<PathBuf> {
        let mut v = vec![self.source.clone()];
        v.extend(self.also.iter().cloned());
        for s in &self.steps {
            if let Prog::File(p) = &s.prog {
                v.push(p.clone());
            }
            v.extend(s.args.iter().filter_map(|a| if let Arg::Path(p) = a { Some(p.clone()) } else { None }));
        }
        v.extend(self.env_file.iter().cloned());
        v
    }

    /// Befehl zum Anzeigen (ohne Umgebung), z. B. `cargo run --bin x`.
    pub fn command_text(&self) -> String {
        let one = |s: &Step| {
            let prog = match &s.prog {
                Prog::Tool(n) => n.first().cloned().unwrap_or_default(),
                Prog::File(p) => p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            };
            let args = s
                .args
                .iter()
                .map(|a| match a {
                    Arg::Text(t) => t.clone(),
                    Arg::Path(p) => p.strip_prefix(&s.cwd).unwrap_or(p).to_string_lossy().to_string(),
                    Arg::Pre(t, p) => format!("{t}{}", p.display()),
                })
                .collect();
            wrap::show(&wrap::Cmd { program: prog, args, cwd: String::new() })
        };
        self.steps.iter().map(one).collect::<Vec<_>>().join(" && ")
    }
}

/// Name eines Ziels aus einer Projektdatei: nichts, was wie ein Schalter aussieht oder Steuerzeichen enthält.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.chars().count() <= 200 && !n.starts_with('-') && !n.chars().any(|c| c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
}

/// Warum ein Ziel nicht gestartet wurde.
#[derive(Clone, Debug, PartialEq)]
pub enum StartErr {
    /// Kein Programm mit einem dieser Namen gefunden.
    Missing(Vec<String>),
    Path(crate::targetpath::PathErr),
}

impl StartErr {
    pub fn text(&self, lang: Lang) -> String {
        match self {
            StartErr::Missing(n) => {
                let mut t = format!("{}: {}", lang.t("Programm nicht gefunden", "Program not found"), n.join(" / "));
                if let Some(h) = n.first().and_then(|n| toolchain::install_hint(n, lang)) {
                    t.push_str(&format!(". {h}"));
                }
                t
            }
            StartErr::Path(e) => e.message(lang),
        }
    }
}

/// Sucht ein Programm: `None` = nicht vorhanden. In der App über `lsp::servers::find` (nie aus dem Projekt, ohne
/// Store-Platzhalter), im Test eine Liste.
pub type Finder<'a> = &'a dyn Fn(&str) -> Option<PathBuf>;

/// Programmsuche dieses Rechners für die Projektwurzel `root` (Plattenzugriff).
pub fn system_finder(root: &Path) -> impl Fn(&str) -> Option<PathBuf> + '_ {
    let env = crate::lsp::servers::Env::system(Some(root));
    move |n: &str| {
        if n.is_empty() || n.contains(['/', '\\']) {
            return None;
        }
        crate::lsp::servers::find(n, &[], &env).map(|l| l.found).or_else(|| toolchain::known_place(n))
    }
}

/// Schritte für die Shell auflösen: Programme zu absoluten Pfaden (in WSL bleiben Namen, die Login-Shell sucht sie),
/// Pfade in die Schreibweise der Shell.
pub fn resolve(steps: &[Step], shell: &ShellSpec, find: Finder) -> Result<Vec<wrap::Cmd>, StartErr> {
    use crate::targetpath::PathKind;
    let hull = wrap::hull_of(shell);
    let kind = PathKind::of(shell);
    let path = |p: &Path| -> Result<String, StartErr> {
        let s = p.to_string_lossy().to_string();
        match hull {
            // Git Bash gibt Argumente auch an Windows-Programme weiter: `C:/x` verstehen beide.
            wrap::Hull::Msys => Ok(s.replace('\\', "/")),
            _ => kind.to_target(&s).map_err(StartErr::Path),
        }
    };
    let mut out = Vec::new();
    for st in steps {
        let program = match &st.prog {
            // Linux: Python heißt dort `python3`.
            Prog::Tool(names) if hull == wrap::Hull::Wsl => names.iter().find(|n| *n == "python3").or(names.first()).cloned().unwrap_or_default(),
            Prog::Tool(names) => {
                let p = names.iter().find_map(|n| find(n)).ok_or_else(|| StartErr::Missing(names.clone()))?;
                path(&unwrap_batch(hull, p))?
            }
            Prog::File(p) => path(&unwrap_batch(hull, p.clone()))?,
        };
        let mut args = Vec::new();
        for a in &st.args {
            args.push(match a {
                Arg::Text(t) => t.clone(),
                Arg::Path(p) => path(p)?,
                Arg::Pre(t, p) => format!("{t}{}", path(p)?),
            });
        }
        out.push(wrap::Cmd { program, args, cwd: path(&st.cwd)? });
    }
    Ok(out)
}

/// Git Bash: neben `npm.cmd` liegt meist das Shell-Skript `npm` – das nehmen (`.cmd` lässt sich dort nicht sicher
/// aufrufen).
fn unwrap_batch(hull: wrap::Hull, p: PathBuf) -> PathBuf {
    if matches!(hull, wrap::Hull::Msys | wrap::Hull::Wsl) && wrap::is_batch(&p.to_string_lossy()) {
        let sh = p.with_extension("");
        if sh.is_file() {
            return sh;
        }
    }
    p
}

/// Ergebnis eines Laufs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Beendet; `None` = Exit-Code unbekannt.
    Done(Option<i32>),
    /// Vom Nutzer oder einem Agenten gestoppt.
    Stopped,
    /// Die Sitzung ging zu Ende bzw. wurde geschlossen, bevor das Ziel fertig war.
    Lost,
}

impl Outcome {
    pub fn ok(self) -> bool {
        self == Outcome::Done(Some(0))
    }
    /// Wert von `status` in MCP-Antworten.
    pub fn id(self) -> &'static str {
        match self {
            Outcome::Done(Some(0)) => "succeeded",
            Outcome::Done(_) => "failed",
            Outcome::Stopped => "stopped",
            Outcome::Lost => "lost",
        }
    }
    pub fn mark(self) -> &'static str {
        match self {
            Outcome::Done(Some(0)) => "✓",
            _ => "✗",
        }
    }
}

/// Dauer für die Anzeige (`850 ms`, `12.3 s`, `4:05 min`).
pub fn duration_text(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms} ms"),
        1000..=59_999 => format!("{}.{} s", ms / 1000, ms % 1000 / 100),
        _ => format!("{}:{:02} min", ms / 60_000, ms % 60_000 / 1000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(id: &str, program: &str) -> ShellSpec {
        ShellSpec { id: id.into(), label: id.into(), program: program.into(), args: vec![] }
    }

    #[test]
    fn labels_ids_and_command_text() {
        let root = Path::new(if cfg!(windows) { r"C:\p" } else { "/p" });
        let t = Target::new(Kind::Cargo, Role::Run, "crates/a", "x", &root.join("Cargo.toml"), vec![Step { prog: Prog::tool("cargo"), args: vec!["run".into(), "a b".into(), root.join("s.txt").into()], cwd: root.into() }]);
        assert_eq!(t.id, "cargo:crates/a:x");
        assert_eq!(t.label(), "x (crates/a)");
        assert_eq!(t.command_text(), "cargo run \"a b\" s.txt");
        assert_eq!(t.files(), vec![root.join("Cargo.toml"), root.join("s.txt")]);
    }

    #[test]
    fn names_that_look_like_options_are_refused() {
        assert!(valid_name("build:prod") && valid_name("a b"));
        for n in ["", "--help", "-x", "a\nb", "a\u{202E}b"] {
            assert!(!valid_name(n), "{n:?}");
        }
    }

    #[test]
    fn durations_and_outcomes() {
        assert_eq!((duration_text(850), duration_text(12_345), duration_text(245_000)), ("850 ms".to_string(), "12.3 s".to_string(), "4:05 min".to_string()));
        assert_eq!((Outcome::Done(Some(0)).id(), Outcome::Done(None).id(), Outcome::Stopped.mark()), ("succeeded", "failed", "✗"));
    }

    #[cfg(windows)]
    #[test]
    fn resolves_programs_and_paths_per_shell() {
        let find = |n: &str| (n == "node").then(|| PathBuf::from(r"C:\nodejs\node.exe"));
        let st = [Step { prog: Prog::Tool(vec!["nope".into(), "node".into()]), args: vec![PathBuf::from(r"C:\p\a b.js").into(), Arg::Pre("--o=".into(), PathBuf::from(r"C:\t"))], cwd: r"C:\p".into() }];
        let r = |id: &str, p: &str| resolve(&st, &sh(id, p), &find).unwrap().remove(0);
        assert_eq!(r("powershell", "powershell.exe"), wrap::Cmd { program: r"C:\nodejs\node.exe".into(), args: vec![r"C:\p\a b.js".into(), r"--o=C:\t".into()], cwd: r"C:\p".into() });
        assert_eq!(r("gitbash", r"C:\Git\bin\bash.exe").args, vec!["C:/p/a b.js".to_string(), "--o=C:/t".into()]);
        let w = r("wsl:PdNoSuch", "wsl.exe");
        assert_eq!((w.program.as_str(), w.args[0].as_str(), w.cwd.as_str()), ("nope", "/mnt/c/p/a b.js", "/mnt/c/p"));
        let missing = [Step::new(Prog::tool("zzz"), &[], Path::new(r"C:\p"))];
        assert_eq!(resolve(&missing, &sh("cmd", "cmd.exe"), &find), Err(StartErr::Missing(vec!["zzz".into()])));
    }
}
