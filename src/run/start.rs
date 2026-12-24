//! Einen Lauf vorbereiten (#369): Ziel bestimmen, Platzhalter und Umgebung einsetzen, Programme suchen. Läuft im
//! Hintergrund (Plattenzugriff, Suche nach Visual Studio); startet selbst nichts.

use super::file::{self, FileCx, FileRun};
use super::settings::RunSettings;
use super::vscode::{Input, Vars};
use super::{detect, report, temp, wrap, Prog, StartErr, Target};
use crate::shells::ShellSpec;
use crate::state::Lang;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Was laufen soll.
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// Aktuelle Datei (F5).
    File(PathBuf),
    /// Ziel über seine Kennung.
    Id(String),
    /// Fertiges Ziel (Einzeltest, REPL).
    Direct(Box<Target>),
}

/// Auftrag an [`prepare`].
#[derive(Clone)]
pub struct Req {
    pub root: PathBuf,
    pub what: What,
    pub settings: RunSettings,
    /// Programme des Projekts erlaubt (`trust.json`, #397)?
    pub project_tools: bool,
    pub shells: Vec<ShellSpec>,
    pub default_shell: String,
    /// Ziel-Kennung → Shell (`run.json`).
    pub target_shells: BTreeMap<String, String>,
    /// Schon erkannte Ziele samt eigenen Konfigurationen.
    pub targets: Arc<Vec<Target>>,
    pub vars: Vars,
    /// Text der Datei im Editor.
    pub text: Option<String>,
    pub lang: Lang,
}

/// Startbereiter Lauf.
#[derive(Clone, Debug)]
pub struct Ready {
    pub target: Target,
    pub cmds: Vec<wrap::Cmd>,
    pub shell: ShellSpec,
    pub env: Vec<(String, String)>,
    /// Eine `.env` ist geladen.
    pub env_file: bool,
    pub fingerprint: String,
}

pub enum Prepared {
    Ready(Box<Ready>),
    Html(PathBuf),
    /// Erst Werte für `${input:…}` abfragen.
    Inputs { name: String, inputs: Vec<Input> },
    /// Nicht startbar. `last`: Knopf „Letztes Ziel starten“ anbieten.
    No { text: String, last: bool },
}

/// Shell eines Ziels: eigene des Ziels, gemerkte, je Sprache, Einstellung, Standard.
fn pick_shell(r: &Req, t: &Target) -> Option<ShellSpec> {
    let ext = t.source.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let by_lang = r.settings.language_shells.get(&ext).filter(|_| t.kind == super::Kind::File);
    let auto = if cfg!(windows) { ["pwsh", "powershell"].iter().find(|i| r.shells.iter().any(|s| s.id == **i)).map(|s| s.to_string()) } else { None };
    [r.target_shells.get(&t.id).cloned(), t.shell.clone(), by_lang.cloned(), Some(r.settings.shell.clone()), auto, Some(r.default_shell.clone())]
        .into_iter()
        .flatten()
        .filter(|i| !i.is_empty())
        .find_map(|i| r.shells.iter().find(|s| s.id == i))
        .or_else(|| r.shells.first())
        .cloned()
}

/// Vorbereiten (Plattenzugriff).
pub fn prepare(r: &Req) -> Prepared {
    let base = temp::base();
    let no = |text: String, last: bool| Prepared::No { text, last };
    let wsl_of = |t: &Target| pick_shell(r, t).is_some_and(|s| wrap::hull_of(&s) == wrap::Hull::Wsl);
    // Die Shell der Datei entscheidet, ob Linux-Werkzeuge gelten (nur für Einzeldateien wichtig).
    let probe = match &r.what {
        What::File(f) => {
            let mut t = Target::new(super::Kind::File, super::Role::Run, ".", "x", f, Vec::new());
            t.id = format!("file:{}", detect::rel(&r.root, f));
            wsl_of(&t)
        }
        _ => false,
    };
    let cx = FileCx { root: &r.root, targets: &r.targets, project_tools: r.project_tools, compiler: r.settings.c_compiler, temp: &base, wsl: probe };
    let mut t = match &r.what {
        What::File(f) => match file::target_for(f, r.text.as_deref(), &cx) {
            Ok(FileRun::Html(p)) => return Prepared::Html(p),
            Ok(FileRun::Target(t)) => *t,
            Err(e) => return no(e.text(r.lang), e == file::NoRun::NoEntry || e == file::NoRun::Language),
        },
        What::Id(id) => match r.targets.iter().find(|t| t.id == *id) {
            Some(t) => t.clone(),
            None => return no(r.lang.t("Dieses Ziel gibt es nicht mehr.", "This target no longer exists.").into(), false),
        },
        What::Direct(t) => (**t).clone(),
    };
    if let Some((de, en)) = &t.disabled {
        return no(if r.lang == Lang::De { de.clone() } else { en.clone() }, false);
    }
    let fingerprint = fingerprint(&t);
    let Some(shell) = pick_shell(r, &t) else { return no(r.lang.t("Keine Shell gefunden", "No shell found").into(), false) };
    let wsl = wrap::hull_of(&shell) == wrap::Hull::Wsl;
    if let Some(tpl) = &t.template {
        let missing: Vec<Input> = tpl.needed_inputs().into_iter().filter(|i| !r.vars.inputs.iter().any(|(k, _)| *k == i.id)).collect();
        if !missing.is_empty() {
            return Prepared::Inputs { name: t.name.clone(), inputs: missing };
        }
        t = match super::vscode::expand(&t, tpl, &Vars { root: r.root.clone(), wsl, ..r.vars.clone() }) {
            Ok(t) => t,
            Err(e) => return no(e.text(r.lang), false),
        };
    }
    // Python der Projektziele: `.venv`, wenn erlaubt.
    for s in t.steps.iter_mut().filter(|s| s.prog == file::python()) {
        s.prog = file::python_for(&FileCx { wsl, ..cx }, &s.cwd.join("x"));
    }
    // `.env`: Werte des Ziels gehen vor.
    let mut env = Vec::new();
    let mut env_file = false;
    if r.settings.env_file {
        let cwd = t.steps.first().map(|s| s.cwd.clone()).unwrap_or_else(|| r.root.clone());
        let c: Vec<PathBuf> = t.env_file.iter().cloned().chain([cwd.join(".env"), r.root.join(".env")]).collect();
        if let Some(s) = c.iter().filter(|p| crate::lsp::trust::within(&r.root, p)).find_map(|p| super::parse::read_in(&r.root, p, 256 * 1024)) {
            env = dotenv(&s);
            env_file = true;
        }
    }
    for (k, v) in &t.env {
        env.retain(|(o, _)| !same_name(o, k));
        env.push((k.clone(), v.clone()));
    }
    let find = super::system_finder(&r.root);
    let mut res = super::resolve(&t.steps, &shell, &find);
    if matches!(res, Err(StartErr::Missing(_)))
        && let Some(f) = file::latex_fallback(&t)
    {
        res = super::resolve(&f.steps, &shell, &find);
        t = f;
    }
    match res {
        Ok(cmds) => {
            report::prepare(&t);
            Prepared::Ready(Box::new(Ready { target: t, cmds, shell, env, env_file, fingerprint }))
        }
        Err(e) => no(e.text(r.lang), false),
    }
}

fn same_name(a: &str, b: &str) -> bool {
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// `.env` lesen: `NAME=Wert`, `export`, Kommentare, einfache und doppelte Anführungszeichen. Namen, die Paneldeck
/// selbst braucht, fallen weg. Es wird nichts ersetzt und nichts ausgeführt.
pub fn dotenv(text: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for l in crate::state::strip_bom(text).lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).take(2000) {
        let l = l.strip_prefix("export ").unwrap_or(l);
        let Some((k, r)) = l.split_once('=') else { continue };
        let (k, r) = (k.trim(), r.trim());
        if crate::session_env::check_name(k).is_err() {
            continue;
        }
        let val = match r.chars().next() {
            Some(q @ ('\'' | '"')) => match r[1..].find(q) {
                Some(e) => {
                    let s = &r[1..1 + e];
                    if q == '"' { s.replace("\\n", "\n") } else { s.to_string() }
                }
                None => r.to_string(),
            },
            // Kommentar am Ende nur hinter Leerraum.
            _ => r.split(" #").next().unwrap_or(r).trim_end().to_string(),
        };
        if val.contains('\0') {
            continue;
        }
        v.retain(|(o, _)| !same_name(o, k));
        v.push((k.to_string(), val));
    }
    v
}

/// Größte Datei, deren Inhalt in den Fingerabdruck eingeht (darüber Größe und Änderungszeit).
const MAX_HASH: u64 = 8 * 1024 * 1024;

/// Fingerabdruck eines Ziels: Befehl, Umgebung und Inhalt seiner Dateien. Ändert er sich seit dem letzten Lauf des
/// Nutzers, startet kein Agent das Ziel (`target_changed_by_agent`).
pub fn fingerprint(t: &Target) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    let mut add = |b: &[u8]| {
        h.update((b.len() as u64).to_le_bytes());
        h.update(b);
    };
    add(t.id.as_bytes());
    add(format!("{:?}", t.steps).as_bytes());
    add(format!("{:?}", t.template).as_bytes());
    for (k, v) in &t.env {
        add(k.as_bytes());
        add(v.as_bytes());
    }
    for f in t.files() {
        // `run.json` ändert sich bei jedem Lauf; die Konfiguration selbst steckt schon in den Schritten.
        if t.kind == super::Kind::Config && f == t.source {
            continue;
        }
        add(f.to_string_lossy().as_bytes());
        match std::fs::metadata(&f) {
            Ok(m) if m.is_file() && m.len() <= MAX_HASH => add(&std::fs::read(&f).unwrap_or_default()),
            Ok(m) if m.is_file() => add(format!("{} {:?}", m.len(), m.modified().ok()).as_bytes()),
            Ok(_) => add(b"dir"),
            Err(_) => add(b"-"),
        }
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Darf ein Agent das Ziel starten? `seen` = Fingerabdruck beim letzten Lauf durch den Nutzer bzw. beim ersten
/// Erkennen im Projekt; fehlt er, ist das Ziel seitdem dazugekommen.
pub fn agent_allowed(seen: Option<&String>, now: &str) -> bool {
    seen.is_some_and(|s| s == now)
}

/// Arbeitsordner für die Sitzung (der erste Schritt).
pub fn session_cwd(t: &Target, root: &Path) -> PathBuf {
    t.steps.first().map(|s| s.cwd.clone()).unwrap_or_else(|| root.to_path_buf())
}

/// Zeigt die Auswahl als Tooltip: Befehl und das gefundene Programm mit Pfad.
pub fn program_path(t: &Target, root: &Path) -> Option<String> {
    let find = super::system_finder(root);
    match &t.steps.first()?.prog {
        Prog::File(p) => Some(p.display().to_string()),
        Prog::Tool(n) => n.iter().find_map(|n| find(n)).map(|p| p.display().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::{Kind, Role, Step};

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pd-run-start-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn sh(id: &str, p: &str) -> ShellSpec {
        ShellSpec { id: id.into(), label: id.into(), program: p.into(), args: vec![] }
    }
    fn req(root: &Path, what: What) -> Req {
        Req {
            root: root.to_path_buf(),
            what,
            settings: Default::default(),
            project_tools: false,
            shells: vec![sh("cmd", "cmd.exe"), sh("powershell", "powershell.exe"), sh("gitbash", "bash.exe")],
            default_shell: "cmd".into(),
            target_shells: Default::default(),
            targets: Default::default(),
            vars: Default::default(),
            text: None,
            lang: Lang::En,
        }
    }

    #[test]
    fn dotenv_values_are_literal() {
        let v = dotenv("\u{feff}# c\nA=1 # x\nexport B = \"x y\\nz\"\nC='$A `id`'\nPANELDECK_TOKEN=x\n1X=2\nD=a#b\nA=2\nnix\n");
        assert_eq!(v, [("B", "x y\nz"), ("C", "$A `id`"), ("D", "a#b"), ("A", "2")].map(|(a, b)| (a.to_string(), b.to_string())));
    }

    #[test]
    fn fingerprints_follow_files_and_commands() {
        let d = dir("fp");
        let f = d.join("Makefile");
        std::fs::write(&f, "a:\n\techo 1\n").unwrap();
        let mut t = Target::new(Kind::Make, Role::Script, ".", "a", &f, vec![Step::new(Prog::tool("make"), &["a"], &d)]);
        let a = fingerprint(&t);
        assert_eq!(a, fingerprint(&t));
        assert!(agent_allowed(Some(&a), &fingerprint(&t)));
        std::fs::write(&f, "a:\n\tcalc\n").unwrap();
        assert!(!agent_allowed(Some(&a), &fingerprint(&t)), "geänderte Datei");
        let b = fingerprint(&t);
        t.env.push(("K".into(), "v".into()));
        assert_ne!(b, fingerprint(&t));
        assert!(!agent_allowed(None, &b), "neues Ziel");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn shell_choice_order() {
        let t = {
            let mut t = Target::new(Kind::File, Role::Run, ".", "a.py", Path::new("a.py"), vec![]);
            t.id = "file:a.py".into();
            t
        };
        let mut r = req(Path::new("p"), What::File("a.py".into()));
        let id = |r: &Req| pick_shell(r, &t).unwrap().id;
        assert_eq!(id(&r), if cfg!(windows) { "powershell" } else { "cmd" });
        r.settings.shell = "cmd".into();
        assert_eq!(id(&r), "cmd");
        r.settings.language_shells.insert("py".into(), "gitbash".into());
        assert_eq!(id(&r), "gitbash");
        r.target_shells.insert("file:a.py".into(), "powershell".into());
        assert_eq!(id(&r), "powershell");
        r.target_shells.insert("file:a.py".into(), "gibt es nicht".into());
        assert_eq!(id(&r), "gitbash");
    }

    #[cfg(windows)]
    #[test]
    fn prepares_a_batch_file_with_env() {
        let d = dir("bat");
        std::fs::write(d.join("a.bat"), "exit /b 3").unwrap();
        std::fs::write(d.join(".env"), "K=v").unwrap();
        let mut r = req(&d, What::File(d.join("a.bat")));
        let Prepared::Ready(x) = prepare(&r) else { panic!() };
        assert_eq!((x.target.id.as_str(), x.env_file, x.env.len(), x.cmds.len()), ("file:a.bat", false, 0, 1));
        r.settings.env_file = true;
        let Prepared::Ready(x) = prepare(&r) else { panic!() };
        assert_eq!((x.env_file, x.env), (true, vec![("K".to_string(), "v".to_string())]));
        let Prepared::No { last, .. } = prepare(&req(&d, What::File(d.join("a.txt")))) else { panic!() };
        assert!(last);
        let Prepared::Html(_) = prepare(&req(&d, What::File(d.join("a.html")))) else { panic!() };
        let _ = std::fs::remove_dir_all(&d);
    }
}
