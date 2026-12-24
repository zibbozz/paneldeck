//! Ziel der aktuellen Datei (F5, #369): gehört die Datei zu einem Projektziel, läuft dieses, sonst die Datei selbst mit
//! ihrem Interpreter bzw. Compiler.

use super::toolchain::{self, CCompiler};
use super::{After, Arg, Kind, Prog, Role, Step, Target};
use std::path::{Path, PathBuf};

/// Angaben zum Projekt für die Auswahl.
pub struct FileCx<'a> {
    pub root: &'a Path,
    pub targets: &'a [Target],
    /// Der Nutzer erlaubt Programme des Projekts (`.venv`, `node_modules/.bin`, `vendor/bin`; `trust.json`).
    pub project_tools: bool,
    pub compiler: CCompiler,
    /// Basis der Temp-Ordner.
    pub temp: &'a Path,
    /// Läuft das Ziel in WSL (dann gelten Linux-Werkzeuge)?
    pub wsl: bool,
}

/// Was F5 mit der Datei tut.
#[derive(Clone, Debug, PartialEq)]
pub enum FileRun {
    Target(Box<Target>),
    /// Im Browser zeigen.
    Html(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoRun {
    /// Sprache ohne Ausführung.
    Language,
    /// Datei ohne Einstiegspunkt (Bibliothek, Modul).
    NoEntry,
    /// Nur unter Windows.
    WindowsOnly,
    /// Kein C/C++-Compiler gefunden.
    NoCompiler,
    Temp,
}

impl NoRun {
    pub fn text(self, lang: crate::state::Lang) -> String {
        match self {
            NoRun::Language => lang.t("Diese Datei lässt sich nicht ausführen.", "This file cannot be run.").into(),
            NoRun::NoEntry => lang.t("Diese Datei hat keinen Einstiegspunkt.", "This file has no entry point.").into(),
            NoRun::WindowsOnly => lang.t("Dieses Ziel gibt es nur unter Windows.", "This target exists on Windows only.").into(),
            NoRun::NoCompiler => {
                let n = if cfg!(windows) { "gcc" } else { "clang" };
                format!("{} {}", lang.t("Kein C/C++-Compiler gefunden.", "No C/C++ compiler found."), toolchain::install_hint(n, lang).unwrap_or_default()).trim_end().to_string()
            }
            NoRun::Temp => lang.t("Der Temp-Ordner lässt sich nicht anlegen.", "The temp folder cannot be created.").into(),
        }
    }
}

pub fn python() -> Prog {
    Prog::Tool(if cfg!(windows) { vec!["python".into(), "python3".into(), "py".into()] } else { vec!["python3".into(), "python".into()] })
}

/// Einfache Interpreter: (Endungen, Programme, feste Argumente davor).
const INTERPRETERS: &[(&[&str], &[&str], &[&str])] = &[
    (&["js", "mjs", "cjs", "ts", "mts", "cts"], &["node"], &[]),
    (&["tsx", "jsx"], &["bun", "deno"], &["run"]),
    (&["lua"], &["lua", "lua5.4", "lua54", "luajit"], &[]),
    (&["rb"], &["ruby"], &[]),
    (&["pl", "pm"], &["perl"], &[]),
    (&["php"], &["php"], &[]),
    (&["sh", "bash"], &["bash"], &[]),
    (&["zsh"], &["zsh"], &[]),
    (&["fish"], &["fish"], &[]),
    (&["r"], &["Rscript"], &[]),
    (&["jl"], &["julia"], &[]),
    (&["dart"], &["dart"], &["run"]),
    (&["groovy"], &["groovy"], &[]),
    (&["java"], &["java"], &[]),
    (&["ex", "exs"], &["elixir"], &[]),
    (&["zig"], &["zig"], &["run"]),
    (&["nim"], &["nim"], &["r"]),
    (&["hs"], &["runghc"], &[]),
    (&["swift"], &["swift"], &[]),
    (&["tcl"], &["tclsh"], &[]),
];

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

/// Lässt sich eine Datei dieser Endung grundsätzlich ausführen (für den Knopf in der Leiste, ohne Plattenzugriff)?
pub fn runnable(p: &Path) -> bool {
    let e = ext(p);
    INTERPRETERS.iter().any(|(x, ..)| x.contains(&e.as_str())) || matches!(e.as_str(), "py" | "pyw" | "rs" | "go" | "cs" | "c" | "cc" | "cpp" | "cxx" | "pas" | "ps1" | "bat" | "cmd" | "au3" | "html" | "htm" | "tex" | "iss" | "nsi")
}

/// Programm des Projekts, wenn erlaubt und vorhanden (echter Pfad in der Wurzel).
fn project_tool(cx: &FileCx, near: &Path, rels: &[PathBuf]) -> Option<PathBuf> {
    if !cx.project_tools || cx.wsl {
        return None;
    }
    let root = std::fs::canonicalize(cx.root).ok()?;
    let mut d = near.parent();
    while let Some(p) = d.filter(|p| p.starts_with(cx.root)) {
        for r in rels {
            let f = p.join(r);
            if std::fs::canonicalize(&f).is_ok_and(|c| c.is_file() && (c.starts_with(&root) || r.starts_with(".venv"))) {
                return Some(f);
            }
        }
        d = p.parent();
    }
    None
}

/// Python für Dateien und Tests: `.venv` des Projekts (wenn erlaubt), sonst der PATH.
pub fn python_for(cx: &FileCx, near: &Path) -> Prog {
    let rel = if cfg!(windows) { Path::new(".venv").join("Scripts").join("python.exe") } else { Path::new(".venv").join("bin").join("python") };
    project_tool(cx, near, &[rel]).map(Prog::File).unwrap_or_else(python)
}

/// Projektziel zur Datei: Cargo-Binary/Beispiel, `.csproj` darüber, Go-`main`-Paket.
fn project_target<'a>(cx: &FileCx<'a>, file: &Path) -> Option<Result<&'a Target, NoRun>> {
    let of = |k: Kind| cx.targets.iter().filter(move |t| t.kind == k);
    let dir_of = |t: &Target| t.source.parent().map(Path::to_path_buf).unwrap_or_default();
    // Nächstes Manifest dieser Art über der Datei.
    let nearest = |k: Kind| of(k).map(dir_of).filter(|d| file.starts_with(d)).max_by_key(|d| d.components().count());
    match ext(file).as_str() {
        "rs" => {
            let d = nearest(Kind::Cargo)?;
            let r = super::detect::rel(&d, file);
            let stem = file.file_stem()?.to_string_lossy().to_string();
            let folder = file.parent()?.file_name()?.to_string_lossy().to_string();
            let in_pkg = |t: &&Target| dir_of(t) == d;
            let by = |n: &str| of(Kind::Cargo).filter(in_pkg).find(|t| t.role == Role::Run && t.name == n);
            let hit = if r == "src/main.rs" {
                // Paketname = erstes Programm ohne eigene Datei unter src/bin
                of(Kind::Cargo).filter(in_pkg).find(|t| t.role == Role::Run && !t.name.starts_with("example ") && !d.join("src").join("bin").join(format!("{}.rs", t.name)).is_file() && !d.join("src").join("bin").join(&t.name).is_dir())
            } else if r.starts_with("src/bin/") {
                by(&stem).or_else(|| by(&folder))
            } else if r.starts_with("examples/") {
                by(&format!("example {stem}")).or_else(|| by(&format!("example {folder}")))
            } else {
                None
            };
            Some(hit.ok_or(NoRun::NoEntry))
        }
        "cs" => {
            let d = of(Kind::Dotnet).filter(|t| !t.name.contains(".sln")).map(dir_of).filter(|d| file.starts_with(d)).max_by_key(|d| d.components().count())?;
            Some(of(Kind::Dotnet).find(|t| t.role == Role::Run && dir_of(t) == d).ok_or(NoRun::NoEntry))
        }
        "go" => {
            let d = nearest(Kind::Go)?;
            let r = super::detect::rel(&d, file.parent()?);
            Some(of(Kind::Go).find(|t| t.role == Role::Run && dir_of(t) == d && t.steps[0].args.last() == Some(&Arg::Text(if r == "." { ".".into() } else { format!("./{r}") }))).ok_or(NoRun::NoEntry))
        }
        _ => None,
    }
}

/// Ziel für `file`. Plattenzugriff: nur im Hintergrund.
pub fn target_for(file: &Path, text_hint: Option<&str>, cx: &FileCx) -> Result<FileRun, NoRun> {
    if let Some(r) = project_target(cx, file) {
        return r.map(|t| FileRun::Target(Box::new(t.clone())));
    }
    let e = ext(file);
    let dir = file.parent().unwrap_or(cx.root).to_path_buf();
    let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let stem = file.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let group = super::detect::rel(cx.root, file);
    let make = |steps: Vec<Step>| {
        let mut t = Target::new(Kind::File, Role::Run, &group, &name, file, steps);
        t.id = format!("file:{group}");
        t
    };
    let one = |prog: Prog, args: Vec<Arg>| make(vec![Step { prog, args, cwd: dir.clone() }]);
    let done = |t: Target| Ok(FileRun::Target(Box::new(t)));
    let me = || Arg::Path(file.to_path_buf());
    let out_dir = || super::temp::dir_for(cx.temp, file).map_err(|_| NoRun::Temp);
    let exe = |d: &Path| d.join(if cfg!(windows) && !cx.wsl { format!("{stem}.exe") } else { stem.clone() });
    let win_only = cfg!(windows) && !cx.wsl;
    let source = || text_hint.map(str::to_string).or_else(|| std::fs::read_to_string(file).ok()).unwrap_or_default();
    match e.as_str() {
        "py" | "pyw" => done(one(python_for(cx, file), vec![me()])),
        "html" | "htm" => Ok(FileRun::Html(file.to_path_buf())),
        "ps1" => {
            // Eigener Prozess: `-File` reicht den Exit-Code des Skripts durch; die Richtlinie gilt nur für ihn.
            let ps = Prog::Tool(if cfg!(windows) { vec!["pwsh".into(), "powershell".into()] } else { vec!["pwsh".into()] });
            let mut a: Vec<Arg> = vec!["-NoLogo".into()];
            if win_only {
                a.extend([Arg::from("-ExecutionPolicy"), "RemoteSigned".into()]);
            }
            a.extend([Arg::from("-File"), me()]);
            done(one(ps, a))
        }
        "bat" | "cmd" | "au3" | "iss" | "nsi" if !win_only => Err(NoRun::WindowsOnly),
        "bat" | "cmd" => done(one(Prog::File(file.to_path_buf()), vec![])),
        "au3" => done(one(Prog::tool("autoit3"), vec!["/ErrorStdOut".into(), me()])),
        "iss" => {
            let mut t = one(Prog::tool("iscc"), vec![me()]);
            t.role = Role::Build;
            t.after = After::Reveal(iss_output(&source(), &dir));
            done(t)
        }
        "nsi" => {
            let mut t = one(Prog::tool("makensis"), vec![me()]);
            t.role = Role::Build;
            t.after = After::Reveal(nsis_output(&source(), &dir));
            done(t)
        }
        "tex" => {
            // latexmk (liest eine `latexmkrc` im Ordner selbst), sonst pdflatex; PDF neben der Datei.
            let mut t = one(Prog::tool("latexmk"), vec!["-pdf".into(), "-interaction=nonstopmode".into(), "-file-line-error".into(), name.as_str().into()]);
            t.role = Role::Build;
            t.after = After::Open(file.with_extension("pdf"));
            done(t)
        }
        "rs" => {
            if !source().contains("fn main") {
                return Err(NoRun::NoEntry);
            }
            let out = exe(&out_dir()?);
            done(make(vec![Step { prog: Prog::tool("rustc"), args: vec!["-g".into(), "-o".into(), out.clone().into(), me()], cwd: dir.clone() }, Step::new(Prog::File(out), &[], &dir)]))
        }
        "go" => {
            if super::detect::go_package(&source()) != Some("main") {
                return Err(NoRun::NoEntry);
            }
            done(one(Prog::tool("go"), vec!["run".into(), me()]))
        }
        "cs" => done(one(Prog::tool("dotnet"), vec!["run".into(), me()])),
        "pas" => {
            let d = out_dir()?;
            let out = exe(&d);
            done(make(vec![Step { prog: Prog::tool("fpc"), args: vec![Arg::Pre("-o".into(), out.clone()), Arg::Pre("-FU".into(), d), me()], cwd: dir.clone() }, Step::new(Prog::File(out), &[], &dir)]))
        }
        "c" | "cc" | "cpp" | "cxx" => {
            if !source().contains("main") {
                return Err(NoRun::NoEntry);
            }
            let d = out_dir()?;
            let out = exe(&d);
            let cpp = e != "c";
            let find = super::system_finder(cx.root);
            let (compile, env) = c_compile(cx, file, &d, &out, cpp, &find).ok_or(NoRun::NoCompiler)?;
            let mut t = make(vec![compile, Step::new(Prog::File(out), &[], &dir)]);
            t.env = env;
            done(t)
        }
        _ => {
            let Some((_, progs, pre)) = INTERPRETERS.iter().find(|(x, ..)| x.contains(&e.as_str())) else { return Err(NoRun::Language) };
            // TypeScript: `tsx` des Projekts, wenn erlaubt; sonst Node (ab 22.18 ohne Zusatz).
            let ts = matches!(e.as_str(), "ts" | "mts" | "cts" | "tsx");
            let local = Path::new("node_modules").join(".bin").join(if cfg!(windows) { "tsx.cmd" } else { "tsx" });
            if ts && let Some(p) = project_tool(cx, file, &[local]) {
                return done(one(Prog::File(p), vec![me()]));
            }
            let mut a: Vec<Arg> = pre.iter().map(|x| Arg::from(*x)).collect();
            a.push(me());
            done(one(Prog::Tool(progs.iter().map(|p| p.to_string()).collect()), a))
        }
    }
}

/// Übersetzungsschritt für eine einzelne C/C++-Datei und die Umgebung dazu.
fn c_compile(cx: &FileCx, file: &Path, dir: &Path, out: &Path, cpp: bool, find: super::Finder) -> Option<(Step, Vec<(String, String)>)> {
    let cwd = file.parent().unwrap_or(cx.root).to_path_buf();
    let gnu = |p: Prog| {
        let mut args: Vec<Arg> = vec!["-g".into(), "-Wall".into(), "-o".into(), out.to_path_buf().into(), file.to_path_buf().into()];
        if !cfg!(windows) || cx.wsl {
            args.push("-lm".into());
        }
        (Step { prog: p, args, cwd: cwd.clone() }, Vec::new())
    };
    let (clang, gcc) = if cpp { ("clang++", "g++") } else { ("clang", "gcc") };
    if cx.wsl {
        return Some(gnu(Prog::tool(if cx.compiler == CCompiler::Clang { clang } else { gcc })));
    }
    let order: &[CCompiler] = match cx.compiler {
        CCompiler::Auto => &[CCompiler::Msvc, CCompiler::Clang, CCompiler::Gcc],
        CCompiler::Msvc => &[CCompiler::Msvc],
        CCompiler::Clang => &[CCompiler::Clang],
        CCompiler::Gcc => &[CCompiler::Gcc],
    };
    for c in order {
        match c {
            CCompiler::Msvc => {
                if let Some(m) = toolchain::msvc() {
                    // `/Fo` mit Ordner braucht einen Trenner am Ende.
                    let obj = format!("{}\\{}.obj", dir.display(), out.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
                    let args: Vec<Arg> = vec!["/nologo".into(), "/EHsc".into(), "/W3".into(), "/utf-8".into(), Arg::Pre("/Fe:".into(), out.to_path_buf()), format!("/Fo:{obj}").into(), file.to_path_buf().into()];
                    return Some((Step { prog: Prog::File(m.cl), args, cwd }, m.env));
                }
            }
            CCompiler::Clang if find(clang).is_some() => return Some(gnu(Prog::tool(clang))),
            CCompiler::Gcc if find(gcc).is_some() => return Some(gnu(Prog::tool(gcc))),
            _ => {}
        }
    }
    None
}

/// Ausgabeordner eines Inno-Setup-Skripts (`OutputDir`, sonst `Output` neben dem Skript).
pub fn iss_output(text: &str, dir: &Path) -> PathBuf {
    let v = text.lines().map(str::trim).filter(|l| !l.starts_with(';')).filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim().eq_ignore_ascii_case("OutputDir")).map(|(_, v)| v.trim().trim_matches('"').to_string());
    match v {
        // Konstanten und Präprozessor lassen sich statisch nicht auflösen: der Ordner des Skripts.
        Some(v) if v.contains(['{', '#']) => dir.to_path_buf(),
        Some(v) if !v.is_empty() => dir.join(v),
        _ => dir.join("Output"),
    }
}

/// Ausgabeordner eines NSIS-Skripts (`OutFile`).
pub fn nsis_output(text: &str, dir: &Path) -> PathBuf {
    let v = text.lines().map(str::trim).find_map(|l| l.get(..8).filter(|k| k.eq_ignore_ascii_case("OutFile ")).map(|_| l[8..].trim().trim_matches('"').to_string()));
    match v {
        Some(v) if !v.contains('$') => dir.join(v).parent().map(Path::to_path_buf).unwrap_or_else(|| dir.to_path_buf()),
        _ => dir.to_path_buf(),
    }
}

/// `latexmk` fehlt: dieselbe Datei zweimal mit `pdflatex` (Verweise).
pub fn latex_fallback(t: &Target) -> Option<Target> {
    let s = t.steps.first().filter(|s| s.prog == Prog::tool("latexmk"))?;
    let step = Step { prog: Prog::tool("pdflatex"), args: vec!["-interaction=nonstopmode".into(), "-file-line-error".into(), s.args.last()?.clone()], cwd: s.cwd.clone() };
    let mut t = t.clone();
    t.steps = vec![step.clone(), step];
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct D(PathBuf);
    impl D {
        fn new(tag: &str) -> D {
            let d = std::env::temp_dir().join(format!("pd-run-file-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            D(d)
        }
        fn put(&self, p: &str, t: &str) -> PathBuf {
            let f = self.0.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(&f, t).unwrap();
            f
        }
        fn run(&self, f: &Path, project_tools: bool) -> Result<FileRun, NoRun> {
            let targets = super::super::detect::scan(&self.0, Path::new("T")).targets;
            target_for(f, None, &FileCx { root: &self.0, targets: &targets, project_tools, compiler: CCompiler::Gcc, temp: &self.0.join("tmp"), wsl: true })
        }
    }
    impl Drop for D {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn id(r: Result<FileRun, NoRun>) -> String {
        match r {
            Ok(FileRun::Target(t)) => t.id,
            o => format!("{o:?}"),
        }
    }

    #[test]
    fn a_file_of_a_project_target_runs_that_target() {
        let d = D::new("proj");
        d.put("Cargo.toml", "[package]\nname='app'");
        let main = d.put("src/main.rs", "");
        let bin = d.put("src/bin/two.rs", "");
        let ex = d.put("examples/e.rs", "");
        let lib = d.put("src/lib.rs", "");
        assert_eq!(id(d.run(&main, false)), "cargo:.:app");
        assert_eq!(id(d.run(&bin, false)), "cargo:.:two");
        assert_eq!(id(d.run(&ex, false)), "cargo:.:example e");
        assert_eq!(d.run(&lib, false), Err(NoRun::NoEntry));
        d.put("n/App.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType></PropertyGroup></Project>");
        let cs = d.put("n/sub/P.cs", "");
        assert_eq!(id(d.run(&cs, false)), "dotnet:n:App");
        d.put("g/go.mod", "module x");
        let go = d.put("g/cmd/a/main.go", "package main");
        let gl = d.put("g/l/l.go", "package l");
        assert_eq!(id(d.run(&go, false)), "go:g:cmd/a");
        assert_eq!(d.run(&gl, false), Err(NoRun::NoEntry));
    }

    #[test]
    fn single_files_use_their_interpreter_or_compiler() {
        let d = D::new("single");
        let t = |r: Result<FileRun, NoRun>| match r {
            Ok(FileRun::Target(t)) => t.command_text(),
            o => format!("{o:?}"),
        };
        assert_eq!(t(d.run(&d.put("a.js", ""), false)), "node a.js");
        assert_eq!(t(d.run(&d.put("a.dart", ""), false)), "dart run a.dart");
        let c = t(d.run(&d.put("a.c", "int main(){}"), false));
        assert!(c.starts_with("gcc -g -Wall -o ") && c.ends_with("a.c -lm && a"), "{c}");
        assert_eq!(d.run(&d.put("b.c", "int f(){}"), false), Err(NoRun::NoEntry));
        assert_eq!(d.run(&d.put("b.txt", ""), false), Err(NoRun::Language));
        assert_eq!(d.run(&d.put("b.bat", ""), false), Err(NoRun::WindowsOnly), "nicht in WSL");
        assert!(matches!(d.run(&d.put("i.html", ""), false), Ok(FileRun::Html(_))));
        assert!(runnable(Path::new("x.PY")) && !runnable(Path::new("x.md")));
    }

    #[test]
    fn project_interpreters_only_with_permission() {
        let d = D::new("venv");
        let py = d.put(if cfg!(windows) { ".venv/Scripts/python.exe" } else { ".venv/bin/python" }, "");
        let f = d.put("src/a.py", "");
        let cx = |ok| FileCx { root: Path::new(""), targets: &[], project_tools: ok, compiler: CCompiler::Auto, temp: Path::new(""), wsl: false };
        let with = |ok| python_for(&FileCx { root: &d.0, ..cx(ok) }, &f);
        assert_eq!(with(false), python());
        let Prog::File(p) = with(true) else { panic!() };
        assert_eq!(std::fs::canonicalize(p).unwrap(), std::fs::canonicalize(py).unwrap());
    }

    #[test]
    fn installer_and_latex_outputs() {
        let d = Path::new("d");
        assert_eq!(iss_output("; OutputDir=x\n[Setup]\nOutputDir = build\n", d), d.join("build"));
        assert_eq!(iss_output("[Setup]", d), d.join("Output"));
        assert_eq!(iss_output("OutputDir={#X}", d), d);
        assert_eq!(nsis_output("OutFile \"out\\s.exe\"\n".replace('\\', "/").as_str(), d), d.join("out"));
        assert_eq!(nsis_output("OutFile $X", d), d);
        let t = Target::new(Kind::File, Role::Build, ".", "a.tex", Path::new("a.tex"), vec![Step::new(Prog::tool("latexmk"), &["-pdf", "a.tex"], d)]);
        assert_eq!(latex_fallback(&t).unwrap().command_text(), "pdflatex -interaction=nonstopmode -file-line-error a.tex && pdflatex -interaction=nonstopmode -file-line-error a.tex");
    }
}
