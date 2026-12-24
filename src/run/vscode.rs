//! `.vscode/tasks.json` und `launch.json` (#369) sowie die Platzhalter `${…}` (auch für eigene Lauf-Konfigurationen).
//!
//! Aufgaben: `command`/`args`/`options`, Abschnitte `windows`/`linux`/`osx`, `dependsOn` der Reihe nach, `${input:…}`
//! mit `promptString`/`pickString`. Start-Konfigurationen laufen ohne Debugger: node, python/debugpy, go, coreclr.
//! Alles andere bleibt sichtbar, aber gesperrt, mit Grund.

use super::parse::{jsonc, read_in, MAX_MANIFEST};
use super::{valid_name, Arg, Kind, Prog, Role, Step, Target};
use crate::quote::{quote_if_needed, Kind as Quote};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Schritt mit unersetzten Platzhaltern.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Raw {
    /// `type: shell`: `command` ist eine Zeile für die Shell, sonst ein Programm.
    pub shell: bool,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub env: Vec<(String, String)>,
    /// `options.shell.executable`
    pub shell_exe: Option<String>,
}

/// Abfrage `${input:id}`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Input {
    pub id: String,
    pub description: String,
    pub default: String,
    /// `pickString`: (Anzeige, Wert); leer = Texteingabe.
    pub options: Vec<(String, String)>,
    pub password: bool,
}

/// Schritte und Abfragen eines Ziels mit Platzhaltern.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Template {
    pub steps: Vec<Raw>,
    pub inputs: Vec<Input>,
}

impl Template {
    /// Abfragen, die wirklich vorkommen, in der Reihenfolge ihres Auftretens.
    pub fn needed_inputs(&self) -> Vec<Input> {
        let mut v: Vec<Input> = Vec::new();
        for s in &self.steps {
            for t in s.args.iter().chain([&s.command]).chain(s.cwd.iter()).chain(s.env.iter().map(|e| &e.1)) {
                for id in placeholders(t).iter().filter_map(|p| p.strip_prefix("input:")) {
                    if !v.iter().any(|i| i.id == id)
                        && let Some(i) = self.inputs.iter().find(|i| i.id == id)
                    {
                        v.push(i.clone());
                    }
                }
            }
        }
        v
    }
}

/// Werte für die Platzhalter.
#[derive(Clone, Default)]
pub struct Vars {
    pub root: PathBuf,
    pub file: Option<PathBuf>,
    pub line: Option<u32>,
    pub selection: Option<String>,
    pub inputs: Vec<(String, String)>,
    /// Lauf in WSL (Shell-Zeilen gehen an `sh`).
    pub wsl: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VarErr {
    /// Platzhalter, den Paneldeck nicht kennt.
    Unknown(String),
    /// `${file}` ohne offene Datei.
    NoFile,
    MissingInput(String),
    /// Ein eingesetzter Wert enthält Zeichen, die die Shell auswerten würde.
    Unsafe(String),
}

impl VarErr {
    pub fn text(&self, lang: crate::state::Lang) -> String {
        match self {
            VarErr::Unknown(v) => format!("{} ${{{v}}}", lang.t("Nicht unterstützter Platzhalter:", "Unsupported placeholder:")),
            VarErr::NoFile => lang.t("Das Ziel braucht eine offene Datei.", "The target needs an open file.").into(),
            VarErr::MissingInput(v) => format!("{} ${{input:{v}}}", lang.t("Eingabe fehlt:", "Input missing:")),
            VarErr::Unsafe(v) => format!("{} ${{{v}}}", lang.t("Der Wert enthält Zeichen, die die Shell auswerten würde (in „args“ statt „command“ setzen):", "The value contains characters the shell would interpret (put it into “args” instead of “command”):")),
        }
    }
}

/// Namen aller `${…}` in einem Text.
fn placeholders(t: &str) -> Vec<String> {
    let mut v = Vec::new();
    let mut r = t;
    while let Some(i) = r.find("${") {
        let Some(e) = r[i..].find('}') else { break };
        v.push(r[i + 2..i + e].to_string());
        r = &r[i + e + 1..];
    }
    v
}

fn value(name: &str, x: &Vars) -> Result<String, VarErr> {
    let s = |p: &Path| p.to_string_lossy().to_string();
    let base = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let file = || x.file.as_deref().ok_or(VarErr::NoFile);
    let relative = |p: &Path| p.strip_prefix(&x.root).map(s).unwrap_or_else(|_| s(p));
    Ok(match name {
        "workspaceFolder" | "workspaceRoot" | "cwd" => s(&x.root),
        "workspaceFolderBasename" => base(&x.root),
        "file" => s(file()?),
        "fileBasename" => base(file()?),
        "fileBasenameNoExtension" => file()?.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        "fileDirname" => file()?.parent().map(s).unwrap_or_default(),
        "fileExtname" => file()?.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default(),
        "relativeFile" => relative(file()?),
        "relativeFileDirname" => file()?.parent().map(|p| if p == x.root { ".".into() } else { relative(p) }).unwrap_or_default(),
        "lineNumber" => x.line.ok_or(VarErr::NoFile)?.to_string(),
        "selectedText" => x.selection.clone().unwrap_or_default(),
        "pathSeparator" | "/" => std::path::MAIN_SEPARATOR.to_string(),
        "userHome" => crate::chat::agent::paths::home_dir().map(|p| s(&p)).unwrap_or_default(),
        _ => {
            if let Some(n) = name.strip_prefix("env:") {
                // Paneldecks eigene Variablen (Token) nie herausgeben.
                if crate::session_env::is_protected(n) {
                    return Err(VarErr::Unknown(name.to_string()));
                }
                return Ok(std::env::var(n).unwrap_or_default());
            }
            if let Some(n) = name.strip_prefix("input:") {
                return x.inputs.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone()).ok_or_else(|| VarErr::MissingInput(n.to_string()));
            }
            return Err(VarErr::Unknown(name.to_string()));
        }
    })
}

/// Platzhalter ersetzen. `shell_text`: das Ergebnis wertet eine Shell aus – Werte mit Sonderzeichen werden abgelehnt.
fn subst(t: &str, x: &Vars, shell_text: bool) -> Result<String, VarErr> {
    let mut out = String::with_capacity(t.len());
    let mut r = t;
    while let Some(i) = r.find("${") {
        let Some(e) = r[i..].find('}') else { break };
        out.push_str(&r[..i]);
        let name = &r[i + 2..i + e];
        let v = value(name, x)?;
        if shell_text && !v.chars().all(|c| c.is_alphanumeric() || " ._-/\\:+,=~@".contains(c)) {
            return Err(VarErr::Unsafe(name.to_string()));
        }
        out.push_str(&v);
        r = &r[i + e + 1..];
    }
    out.push_str(r);
    Ok(out)
}

/// Ziel mit eingesetzten Werten. Ohne Vorlage unverändert.
pub fn expand(t: &Target, tpl: &Template, x: &Vars) -> Result<Target, VarErr> {
    let mut n = t.clone();
    n.steps.clear();
    n.env.clear();
    for r in &tpl.steps {
        let cwd = match &r.cwd {
            Some(c) => {
                let p = PathBuf::from(subst(c, x, false)?);
                if p.is_absolute() { p } else { x.root.join(p) }
            }
            None => x.root.clone(),
        };
        let args = r.args.iter().map(|a| subst(a, x, false)).collect::<Result<Vec<_>, _>>()?;
        for (k, v) in &r.env {
            let v = subst(v, x, false)?;
            n.env.retain(|(o, _)| o != k);
            n.env.push((k.clone(), v));
        }
        if r.shell {
            n.steps.push(shell_step(&subst(&r.command, x, true)?, &args, &cwd, r.shell_exe.as_deref(), x.wsl));
        } else {
            let c = subst(&r.command, x, false)?;
            let prog = if c.contains(['/', '\\']) {
                let p = PathBuf::from(&c);
                Prog::File(if p.is_absolute() { p } else { cwd.join(p) })
            } else {
                Prog::Tool(vec![c])
            };
            n.steps.push(Step { prog, args: args.into_iter().map(Arg::from).collect(), cwd });
        }
    }
    Ok(n)
}

/// Shell-Zeile als ein Argument der Shell; `args` einzeln gequotet angehängt.
fn shell_step(line: &str, args: &[String], cwd: &Path, exe: Option<&str>, wsl: bool) -> Step {
    let stem = exe.map(|e| e.rsplit(['/', '\\']).next().unwrap_or(e).trim_end_matches(".exe").to_ascii_lowercase()).filter(|_| !wsl);
    let ps = match stem.as_deref() {
        Some("pwsh" | "powershell") => true,
        Some(_) => false,
        None => cfg!(windows) && !wsl,
    };
    let q = if ps { Quote::Pwsh } else { Quote::Posix };
    let mut l = line.to_string();
    for a in args {
        l.push(' ');
        l.push_str(&quote_if_needed(q, a));
    }
    let (prog, args) = if ps {
        let names = match stem.as_deref() {
            Some(s) => vec![s.to_string()],
            None => vec!["pwsh".into(), "powershell".into()],
        };
        l.push_str("; if($null -ne $LASTEXITCODE){exit $LASTEXITCODE}");
        (Prog::Tool(names), vec!["-NoLogo".into(), "-Command".into(), l.into()])
    } else {
        (Prog::Tool(vec![stem.unwrap_or_else(|| "sh".into())]), vec!["-c".into(), l.into()])
    };
    Step { prog, args, cwd: cwd.to_path_buf() }
}

const PLATFORM: &str = if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "osx"
} else {
    "linux"
};

fn text(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

/// `command` und Einträge von `args`: Text oder `{value, quoting}`.
fn word(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Object(_) => v.get("value").and_then(|x| match x {
            Value::Array(a) => Some(a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
            x => word(x),
        }),
        _ => None,
    }
}

fn env_of(v: Option<&Value>) -> Vec<(String, String)> {
    v.and_then(Value::as_object).into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), word(v)?))).filter(|(k, _)| crate::session_env::check_name(k).is_ok()).collect()
}

/// Eine Aufgabe samt Plattform-Abschnitt und globalen Vorgaben; Fehler = Grund (Deutsch, Englisch).
fn raw_task(t: &Value, global: &Value) -> Result<Option<Raw>, (String, String)> {
    // Spezielleres gewinnt: Plattform der Aufgabe, Aufgabe, Plattform der Datei, Datei.
    let layers = [t.get(PLATFORM), Some(t), global.get(PLATFORM), Some(global)];
    let pick = |k: &str| layers.iter().flatten().find_map(|l| l.get(k)).cloned();
    let opt = |k: &str| layers.iter().flatten().find_map(|l| l.get("options").and_then(|o| o.get(k))).cloned();
    let ty = pick("type").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| "process".into());
    let cwd = opt("cwd").and_then(|v| v.as_str().map(str::to_string));
    let env = env_of(opt("env").as_ref());
    let args = |v: Option<Value>| v.and_then(|v| v.as_array().cloned()).unwrap_or_default().iter().filter_map(word).collect::<Vec<_>>();
    match ty.as_str() {
        "shell" | "process" => {
            let Some(command) = pick("command").as_ref().and_then(word).filter(|c| !c.trim().is_empty()) else {
                return if t.get("dependsOn").is_some() { Ok(None) } else { Err(("Die Aufgabe hat keinen Befehl.".into(), "The task has no command.".into())) };
            };
            let shell_exe = opt("shell").and_then(|s| text(&s, "executable"));
            if ty == "shell" && shell_exe.as_deref().is_some_and(|e| e.to_ascii_lowercase().trim_end_matches(".exe").ends_with("cmd")) {
                return Err(("Shell-Aufgaben mit cmd werden nicht unterstützt (Typ „process“ oder PowerShell verwenden).".into(), "Shell tasks with cmd are not supported (use type “process” or PowerShell).".into()));
            }
            Ok(Some(Raw { shell: ty == "shell", command, args: args(pick("args")), cwd, env, shell_exe }))
        }
        "npm" => {
            let Some(s) = text(t, "script").filter(|s| valid_name(s)) else { return Err(("Das Skript fehlt.".into(), "The script is missing.".into())) };
            Ok(Some(Raw { command: "npm".into(), args: vec!["run".into(), s], cwd: text(t, "path").or(cwd), env, ..Default::default() }))
        }
        "cargo" => {
            let mut a: Vec<String> = pick("command").as_ref().and_then(word).into_iter().collect();
            a.extend(args(pick("args")));
            Ok(Some(Raw { command: "cargo".into(), args: a, cwd, env, ..Default::default() }))
        }
        o => Err((format!("Aufgabentyp „{o}“ kommt von einer VS-Code-Erweiterung."), format!("Task type “{o}” comes from a VS Code extension."))),
    }
}

fn label(t: &Value) -> Option<String> {
    text(t, "label").or_else(|| text(t, "taskName")).or_else(|| Some(format!("npm: {}", text(t, "script")?)))
}

/// Schritte einer Aufgabe samt `dependsOn` (der Reihe nach, jede nur einmal).
fn chain(name: &str, all: &[Value], global: &Value, open: &mut Vec<String>, done: &mut Vec<String>, out: &mut Vec<Raw>) -> Result<(), (String, String)> {
    if done.iter().any(|d| d == name) {
        return Ok(());
    }
    if open.iter().any(|d| d == name) || open.len() > 50 {
        return Err((format!("„dependsOn“ dreht sich im Kreis ({name})."), format!("“dependsOn” is circular ({name}).")));
    }
    let Some(t) = all.iter().find(|t| label(t).as_deref() == Some(name)) else {
        return Err((format!("Die Aufgabe „{name}“ gibt es nicht."), format!("There is no task “{name}”.")));
    };
    open.push(name.to_string());
    let deps: Vec<String> = match t.get("dependsOn") {
        Some(Value::Array(a)) => a.iter().filter_map(word).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    };
    for d in &deps {
        chain(d, all, global, open, done, out)?;
    }
    out.extend(raw_task(t, global)?);
    open.pop();
    done.push(name.to_string());
    Ok(())
}

fn inputs(v: &Value) -> Vec<Input> {
    let mut out = Vec::new();
    for i in v.get("inputs").and_then(Value::as_array).into_iter().flatten() {
        let ty = text(i, "type").unwrap_or_default();
        let Some(id) = text(i, "id") else { continue };
        let options: Vec<(String, String)> = i
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|o| match o {
                Value::Object(_) => Some((text(o, "label")?, text(o, "value")?)),
                o => word(o).map(|w| (w.clone(), w)),
            })
            .collect();
        if ty == "promptString" || (ty == "pickString" && !options.is_empty()) {
            out.push(Input { id, description: text(i, "description").unwrap_or_default(), default: text(i, "default").unwrap_or_default(), options: if ty == "pickString" { options } else { Vec::new() }, password: i.get("password").and_then(Value::as_bool) == Some(true) });
        }
    }
    out
}

/// Vorschau der Schritte (Platzhalter bleiben stehen).
pub fn preview(steps: &[Raw], root: &Path) -> Vec<Step> {
    steps
        .iter()
        .map(|r| {
            let mut words = vec![];
            let prog = if r.shell {
                let mut it = r.command.split_whitespace();
                let p = it.next().unwrap_or("").to_string();
                words.extend(it.map(Arg::from));
                p
            } else {
                r.command.clone()
            };
            words.extend(r.args.iter().cloned().map(Arg::from));
            Step { prog: Prog::Tool(vec![prog]), args: words, cwd: root.to_path_buf() }
        })
        .collect()
}

/// Bekannte Platzhalter? Sonst der erste unbekannte.
fn unknown_placeholder(tpl: &Template) -> Option<String> {
    let known = ["workspaceFolder", "workspaceRoot", "cwd", "workspaceFolderBasename", "file", "fileBasename", "fileBasenameNoExtension", "fileDirname", "fileExtname", "relativeFile", "relativeFileDirname", "lineNumber", "selectedText", "pathSeparator", "/", "userHome"];
    tpl.steps.iter().flat_map(|s| s.args.iter().chain([&s.command]).chain(s.cwd.iter()).chain(s.env.iter().map(|e| &e.1))).flat_map(|t| placeholders(t)).find(|p| {
        !(known.contains(&p.as_str()) || p.strip_prefix("env:").is_some_and(|n| !crate::session_env::is_protected(n)) || p.strip_prefix("input:").is_some_and(|n| tpl.inputs.iter().any(|i| i.id == n)))
    })
}

fn finish(mut t: Target, r: Result<Template, (String, String)>, root: &Path) -> Target {
    match r {
        Ok(tpl) => {
            t.steps = preview(&tpl.steps, root);
            if let Some(p) = unknown_placeholder(&tpl) {
                t.disabled = Some((format!("Nicht unterstützter Platzhalter: ${{{p}}}"), format!("Unsupported placeholder: ${{{p}}}")));
            }
            t.template = Some(tpl);
        }
        Err(e) => t.disabled = Some(e),
    }
    t
}

/// Ziele aus `.vscode/` der Wurzel.
pub fn scan(root: &Path) -> Vec<Target> {
    let dir = root.join(".vscode");
    let read = |n: &str| read_in(root, &dir.join(n), MAX_MANIFEST).and_then(|s| jsonc(&s)).map(|v| (dir.join(n), v));
    let mut out = Vec::new();
    let tasks = read("tasks.json");
    let mut list: Vec<Value> = Vec::new();
    if let Some((src, v)) = &tasks {
        list = v.get("tasks").and_then(Value::as_array).cloned().unwrap_or_default();
        for t in &list {
            let Some(name) = label(t).filter(|n| valid_name(n)) else { continue };
            if t.get("hide").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let group = match t.get("group") {
                Some(Value::String(s)) => s.clone(),
                Some(g) => text(g, "kind").unwrap_or_default(),
                None => String::new(),
            };
            let role = match group.as_str() {
                "build" => Role::Build,
                "test" => Role::Test,
                _ => Role::Script,
            };
            let mut steps = Vec::new();
            let r = chain(&name, &list, v, &mut Vec::new(), &mut Vec::new(), &mut steps).map(|_| Template { steps, inputs: inputs(v) });
            out.push(finish(Target::new(Kind::VsTask, role, ".", &name, src, Vec::new()), r, root));
        }
    }
    if let Some((src, v)) = read("launch.json") {
        for c in v.get("configurations").and_then(Value::as_array).into_iter().flatten() {
            let Some(name) = text(c, "name").filter(|n| valid_name(n)) else { continue };
            let mut steps = Vec::new();
            let r = launch(c).and_then(|raw| {
                if let Some(p) = text(c, "preLaunchTask") {
                    let global = tasks.as_ref().map(|t| t.1.clone()).unwrap_or_default();
                    chain(&p, &list, &global, &mut Vec::new(), &mut Vec::new(), &mut steps)?;
                }
                steps.push(raw);
                let mut i = inputs(&v);
                i.extend(tasks.iter().flat_map(|t| inputs(&t.1)));
                Ok(Template { steps, inputs: i })
            });
            let mut t = finish(Target::new(Kind::VsLaunch, Role::Run, ".", &name, &src, Vec::new()), r, root);
            t.env_file = text(c, "envFile").map(|f| f.replace("${workspaceFolder}", &root.to_string_lossy())).filter(|f| !f.contains("${")).map(PathBuf::from);
            t.also = tasks.iter().map(|t| t.0.clone()).collect();
            out.push(t);
        }
    }
    out
}

/// Start-Konfiguration ohne Debugger.
fn launch(c: &Value) -> Result<Raw, (String, String)> {
    let c = &{
        // Plattform-Abschnitt darüberlegen.
        let mut m = c.clone();
        if let (Some(o), Some(p)) = (m.as_object_mut(), c.get(PLATFORM).and_then(Value::as_object)) {
            o.extend(p.clone());
        }
        m
    };
    if text(c, "request").as_deref() != Some("launch") {
        return Err(("Nur „request“: „launch“ lässt sich ohne Debugger starten.".into(), "Only “request”: “launch” can be started without a debugger.".into()));
    }
    let args: Vec<String> = match c.get("args") {
        None => Vec::new(),
        Some(Value::Array(a)) => a.iter().filter_map(word).collect(),
        Some(_) => return Err(("„args“ muss eine Liste sein.".into(), "“args” must be a list.".into())),
    };
    let program = text(c, "program");
    let need = || program.clone().ok_or_else(|| ("„program“ fehlt.".to_string(), "“program” is missing.".to_string()));
    let ty = text(c, "type").unwrap_or_default();
    let (command, mut a): (String, Vec<String>) = match ty.as_str() {
        "node" | "pwa-node" => {
            let mut a: Vec<String> = c.get("runtimeArgs").and_then(Value::as_array).into_iter().flatten().filter_map(word).collect();
            let exe = text(c, "runtimeExecutable");
            match (&program, &exe) {
                (Some(p), _) => a.push(p.clone()),
                (None, Some(_)) => {}
                (None, None) => {
                    need()?;
                }
            }
            (exe.unwrap_or_else(|| "node".into()), a)
        }
        "python" | "debugpy" => {
            let py = text(c, "python").unwrap_or_else(|| if cfg!(windows) { "python".into() } else { "python3".into() });
            match text(c, "module") {
                Some(m) => (py, vec!["-m".into(), m]),
                None => (py, vec![need()?]),
            }
        }
        "go" => ("go".into(), vec!["run".into(), need()?]),
        "coreclr" => {
            let p = need()?;
            if p.to_ascii_lowercase().ends_with(".dll") { ("dotnet".into(), vec![p]) } else { (p, vec![]) }
        }
        o => return Err((format!("Typ „{o}“ braucht den Debugger einer VS-Code-Erweiterung."), format!("Type “{o}” needs the debugger of a VS Code extension."))),
    };
    a.extend(args);
    Ok(Raw { shell: false, command, args: a, cwd: text(c, "cwd"), env: env_of(c.get("env")), shell_exe: None })
}

#[cfg(test)]
#[path = "vscode_tests.rs"]
mod tests;
