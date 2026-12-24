//! „Mit Werkzeug ermitteln“ (#369): Tests oder Aufgaben vom Werkzeug selbst auflisten lassen. Das führt Projektcode aus
//! (Build-Skripte, `conftest.py`, Gradle-Skripte): nur nach Klick und nur in vertrauenswürdigen Ordnern – das prüft
//! der Aufrufer. Läuft im Hintergrund ohne Fenster, mit den Offline-Schaltern der Werkzeuge und Zeitlimit.

use super::tests_tree::Case;
use super::{Finder, Kind, Prog, Role, Step, Target, TestTool};
use std::path::Path;
use std::time::Duration;

pub const LIMIT: Duration = Duration::from_secs(180);

#[derive(Clone, Debug, PartialEq)]
pub enum Listed {
    Tests(Vec<Case>),
    /// Aufgabennamen (Gradle, Rake).
    Tasks(Vec<Target>),
}

/// Auflist-Befehl eines Ziels: Schritt und zusätzliche Umgebung; `None` = nicht unterstützt.
pub fn command(t: &Target) -> Option<(Step, Vec<(&'static str, &'static str)>)> {
    let base = t.steps.first()?;
    let step = |args: &[&str]| Step::new(base.prog.clone(), args, &base.cwd);
    Some(match (t.test, t.kind) {
        (Some(TestTool::Cargo), _) => (step(&["test", "--offline", "--", "--list", "--format", "terse"]), vec![]),
        (Some(TestTool::Pytest), _) => (step(&["-m", "pytest", "--collect-only", "-q"]), vec![]),
        (Some(TestTool::Go), _) => (step(&["test", "-list", ".", "./..."]), vec![("GOPROXY", "off")]),
        (Some(TestTool::Dotnet), _) => {
            let mut s = step(&["test"]);
            s.args.extend(base.args.get(1).cloned());
            s.args.extend(["--list-tests".into(), "--no-restore".into(), "--nologo".into()]);
            (s, vec![("DOTNET_CLI_TELEMETRY_OPTOUT", "1"), ("DOTNET_CLI_UI_LANGUAGE", "en")])
        }
        (_, Kind::Gradle) => (step(&["tasks", "--all", "--offline", "--console=plain", "-q"]), vec![]),
        (_, Kind::Rake) => (step(&["-AT"]), vec![]),
        _ => return None,
    })
}

/// Ausgabe auswerten.
pub fn parse(t: &Target, out: &str) -> Listed {
    let lines = || out.lines().map(str::trim_end);
    let case = |suite: &str, name: &str| Case { suite: suite.into(), name: name.into(), ..Default::default() };
    let names: Vec<&str> = match t.kind {
        Kind::Gradle if t.test.is_none() || t.test == Some(TestTool::Gradle) => lines().filter_map(|l| l.split(" - ").next()).map(str::trim).filter(|n| !n.is_empty() && !n.contains(' ') && n.chars().all(|c| c.is_alphanumeric() || "_-:".contains(c)) && !n.starts_with('-')).collect(),
        Kind::Rake => lines().filter_map(|l| l.strip_prefix("rake ")).filter_map(|l| l.split([' ', '[']).next()).collect(),
        _ => Vec::new(),
    };
    if matches!(t.kind, Kind::Gradle | Kind::Rake) {
        let Some(base) = t.steps.first() else { return Listed::Tasks(Vec::new()) };
        return Listed::Tasks(names.into_iter().filter(|n| super::valid_name(n)).map(|n| Target::new(t.kind, Role::Script, &t.group, n, &t.source, vec![Step::new(base.prog.clone(), &[n], &base.cwd)])).collect());
    }
    Listed::Tests(match t.test {
        Some(TestTool::Cargo) => lines().filter_map(|l| l.strip_suffix(": test")).map(|n| case("", n)).collect(),
        Some(TestTool::Pytest) => lines()
            .filter(|l| l.contains("::") && !l.starts_with(' '))
            .filter_map(|l| {
                // `pfad::Klasse::test[param]`: Parameter dürfen `::` enthalten.
                let head = l.find('[').unwrap_or(l.len());
                let i = l[..head].rfind("::")?;
                let suite = l[..i].replacen(".py", "", 1).replace("::", ".").replace(['/', '\\'], ".");
                Some(Case { file: l.split("::").next().map(str::to_string), ..case(&suite, &l[i + 2..]) })
            })
            .collect(),
        Some(TestTool::Go) => lines().filter(|l| l.starts_with("Test")).map(|n| case("", n)).collect(),
        Some(TestTool::Dotnet) => lines()
            .filter(|l| l.starts_with("    "))
            .map(str::trim)
            .filter(|l| l.contains('.'))
            .map(|l| {
                let head = l.find('(').unwrap_or(l.len());
                match l[..head].rfind('.') {
                    Some(i) => case(&l[..i], &l[i + 1..]),
                    None => case("", l),
                }
            })
            .collect(),
        _ => Vec::new(),
    })
}

/// Auflisten (blockiert bis [`LIMIT`]). `None` = nicht unterstützt, Programm fehlt, Fehler oder Zeitlimit.
pub fn run(t: &Target, find: Finder, root: &Path) -> Option<Listed> {
    let (s, env) = command(t)?;
    let prog = match &s.prog {
        Prog::File(p) => p.clone(),
        Prog::Tool(n) => n.iter().find_map(|n| find(n))?,
    };
    if !s.cwd.starts_with(root) {
        return None;
    }
    let mut c = std::process::Command::new(prog);
    for a in &s.args {
        match a {
            super::Arg::Text(t) => c.arg(t),
            super::Arg::Path(p) => c.arg(p),
            super::Arg::Pre(t, p) => c.arg(format!("{t}{}", p.display())),
        };
    }
    c.current_dir(&s.cwd).envs(env).env("NoDefaultCurrentDirectoryInExePath", "1");
    // Paneldecks eigene Variablen (Token) gehen das Projekt nichts an.
    for (k, _) in std::env::vars().filter(|(k, _)| crate::session_env::is_protected(k)) {
        c.env_remove(k);
    }
    crate::platform::process::hide_window(&mut c);
    let out = super::toolchain::output_bytes_within(c, LIMIT)?;
    Some(parse(t, &String::from_utf8_lossy(&out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(kind: Kind, tool: Option<TestTool>) -> Target {
        let mut t = Target::new(kind, Role::Test, ".", "x", Path::new("p/m"), vec![Step::new(Prog::tool("x"), &["test", "A.csproj"], Path::new("p"))]);
        t.test = tool;
        t
    }

    #[test]
    fn commands_are_offline() {
        let text = |k, x| {
            let mut n = t(k, x);
            n.steps = vec![command(&n).unwrap().0];
            n.command_text()
        };
        assert!(text(Kind::Cargo, Some(TestTool::Cargo)).contains("--offline"));
        assert!(text(Kind::Gradle, None).contains("--offline"));
        assert!(text(Kind::Dotnet, Some(TestTool::Dotnet)).contains("A.csproj --list-tests --no-restore"));
        assert_eq!(command(&t(Kind::Go, Some(TestTool::Go))).unwrap().1, vec![("GOPROXY", "off")]);
        assert!(command(&t(Kind::Make, None)).is_none());
    }

    #[test]
    fn output_is_parsed() {
        let names = |l: Listed| match l {
            Listed::Tests(v) => v.iter().map(|c| format!("{}|{}", c.suite, c.name)).collect::<Vec<_>>(),
            Listed::Tasks(v) => v.iter().map(|t| t.command_text()).collect(),
        };
        assert_eq!(names(parse(&t(Kind::Cargo, Some(TestTool::Cargo)), "a::b: test\nc: benchmark\n")), ["|a::b"]);
        assert_eq!(names(parse(&t(Kind::Python, Some(TestTool::Pytest)), "tests/test_a.py::TestX::test_b[a::b]\n\n1 test collected")), ["tests.test_a.TestX|test_b[a::b]"]);
        assert_eq!(names(parse(&t(Kind::Go, Some(TestTool::Go)), "TestA\nok  \tx\t0.1s\n")), ["|TestA"]);
        assert_eq!(names(parse(&t(Kind::Dotnet, Some(TestTool::Dotnet)), "The following Tests are available:\n    N.C.M(a: 1.5)\n")), ["N.C|M(a: 1.5)"]);
        assert_eq!(names(parse(&t(Kind::Gradle, None), "Build tasks\n-----------\nassemble - Assembles\napp:run\n")), ["x assemble", "x app:run"]);
        assert_eq!(names(parse(&t(Kind::Rake, None), "rake db:mig[x]  # y\n")), ["x db:mig"]);
    }
}
