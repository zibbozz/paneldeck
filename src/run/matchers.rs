//! Problem-Matcher (#369): Fehler und Warnungen aus der Ausgabe von Compilern und Werkzeugen – rustc, gcc/clang,
//! MSVC/MSBuild, tsc, Go, Python, LaTeX, Inno Setup, NSIS. Reine Textauswertung, startet nichts.

use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Höchstzahl Probleme je Lauf.
pub const MAX_PROBLEMS: usize = 500;
const MAX_MESSAGE: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// Wie in der Ausgabe (relativ oder absolut).
    pub file: String,
    /// 1-basiert.
    pub line: u32,
    /// 1-basiert, 0 = unbekannt.
    pub col: u32,
    pub severity: Severity,
    pub message: String,
}

macro_rules! re {
    ($n:ident, $s:expr) => {
        static $n: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).expect("fester Ausdruck"));
    };
}
re!(GNU, r"^\s*((?:[A-Za-z]:)?[^:\s][^:]*?):(\d+)(?::(\d+))?:\s+(?:fatal )?(error|warning)(?:\[[^\]]*\])?:?\s+(.*)$");
re!(MS, r"^\s*(?:\d+>)?\s*((?:[A-Za-z]:)?[^:(]+)\((\d+)(?:,(\d+))?(?:,\d+,\d+)?\)\s*:\s+(?:fatal )?(error|warning)\s+([A-Za-z]+\d*\s*:\s*.*)$");
re!(TSC, r"^((?:[A-Za-z]:)?[^:]+):(\d+):(\d+) - (error|warning) (TS\d+: .*)$");
re!(RUST_HEAD, r"^(error|warning)(?:\[[A-Z]\d+\])?: (.*)$");
re!(RUST_AT, r"^\s*--> ((?:[A-Za-z]:)?[^:]+):(\d+):(\d+)$");
re!(GO, r"^((?:[A-Za-z]:)?[^:\s]+\.go):(\d+)(?::(\d+))?: (.*)$");
re!(TEX, r"^((?:[A-Za-z]:)?[^:]+\.(?:tex|sty|cls|bib)):(\d+): (.*)$");
re!(PY_AT, r#"^\s*File "([^"<]+)", line (\d+)"#);
re!(PY_END, r"^([A-Za-z_][\w.]*(?:Error|Exception|Warning|Interrupt|Exit|Iteration|Stop)\b.*)$");
re!(ISCC, r"^Error on line (\d+) in (.+?\.[A-Za-z0-9]+): (.*)$");
re!(NSIS, r#"^Error in script "([^"]+)" on line (\d+)"#);
re!(LOC, r#"((?:[A-Za-z]:)?[^\s:()"'<>]*[^\s:()"'<>.]\.[A-Za-z][A-Za-z0-9]{0,5})(?::line (\d+)|:(\d+)|\((\d+)|", line (\d+))"#);

/// Fehler und Warnungen aus den Zeilen eines Laufs (ohne Doppelte, in Reihenfolge).
pub fn parse(lines: &[String]) -> Vec<Problem> {
    let mut v: Vec<Problem> = Vec::new();
    let mut add = |p: Problem| {
        if v.len() < MAX_PROBLEMS && p.line > 0 && !v.contains(&p) {
            v.push(p);
        }
    };
    let msg = |s: &str| super::report::clean(s.trim()).chars().take(MAX_MESSAGE).collect::<String>();
    let num = |c: Option<regex::Match>| c.and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
    let sev = |s: &str| if s == "warning" { Severity::Warning } else { Severity::Error };
    let mut rust: Option<(Severity, String)> = None;
    let mut py: Option<(String, u32)> = None;
    let mut prev = String::new();
    for l in lines {
        let l = l.trim_end();
        if l.len() > 4000 {
            continue;
        }
        if let Some(c) = RUST_AT.captures(l) {
            if let Some((s, m)) = rust.take() {
                add(Problem { file: c[1].to_string(), line: num(c.get(2)), col: num(c.get(3)), severity: s, message: m });
            }
        } else if let Some(c) = TSC.captures(l) {
            add(Problem { file: c[1].to_string(), line: num(c.get(2)), col: num(c.get(3)), severity: sev(&c[4]), message: msg(&c[5]) });
        } else if let Some(c) = ISCC.captures(l) {
            add(Problem { file: c[2].to_string(), line: num(c.get(1)), col: 0, severity: Severity::Error, message: msg(&c[3]) });
        } else if let Some(c) = NSIS.captures(l) {
            // Die Meldung steht in der Zeile davor.
            add(Problem { file: c[1].to_string(), line: num(c.get(2)), col: 0, severity: Severity::Error, message: msg(if prev.is_empty() { l } else { &prev }) });
        } else if let Some(c) = MS.captures(l).or_else(|| GNU.captures(l)) {
            add(Problem { file: c[1].trim().to_string(), line: num(c.get(2)), col: num(c.get(3)), severity: sev(&c[4]), message: msg(&c[5]) });
        } else if let Some(c) = GO.captures(l) {
            add(Problem { file: c[1].to_string(), line: num(c.get(2)), col: num(c.get(3)), severity: Severity::Error, message: msg(&c[4]) });
        } else if let Some(c) = TEX.captures(l) {
            add(Problem { file: c[1].to_string(), line: num(c.get(2)), col: 0, severity: Severity::Error, message: msg(&c[3]) });
        } else if let Some(c) = PY_AT.captures(l) {
            // Letzte Stelle außerhalb der Bibliotheken.
            if py.is_none() || !is_library(&c[1]) {
                py = Some((c[1].to_string(), num(c.get(2))));
            }
        } else if py.is_some()
            && let Some(c) = PY_END.captures(l)
        {
            if let Some((f, n)) = py.take() {
                add(Problem { file: f, line: n, col: 0, severity: Severity::Error, message: msg(&c[1]) });
            }
        } else if let Some(c) = RUST_HEAD.captures(l) {
            rust = Some((sev(&c[1]), msg(&c[2])));
        }
        if !l.trim().is_empty() {
            prev = l.to_string();
        }
    }
    v
}

fn is_library(f: &str) -> bool {
    let f = f.replace('\\', "/");
    ["/node_modules/", "/site-packages/", "/rustc/", "/lib/python", "/.cargo/registry/", "node:internal"].iter().any(|x| f.contains(x)) || f.to_lowercase().contains("/python3") && f.contains("/Lib/")
}

/// Erste Stelle (Datei, Zeile) in einem Text, möglichst nicht in einer Bibliothek.
pub fn first_location(text: &str) -> Option<(String, u32)> {
    let mut fallback = None;
    for l in text.lines().take(400) {
        if l.len() > 4000 {
            continue;
        }
        for c in LOC.captures_iter(l) {
            let Some(n) = (2..=5).find_map(|i| c.get(i)).and_then(|m| m.as_str().parse::<u32>().ok()).filter(|n| *n > 0) else { continue };
            let f = c[1].trim_start_matches("file:///").to_string();
            // `example.com:80`, Zeitangaben: eine Datei hat hier immer einen Ordner oder eine bekannte Endung.
            if l[..c.get(1).map_or(0, |m| m.start())].ends_with("//") {
                continue;
            }
            if is_library(&f) {
                fallback.get_or_insert((f, n));
            } else {
                return Some((f, n));
            }
        }
    }
    fallback
}

/// Datei aus einer Ausgabe im Projekt finden: absolut, relativ zum Arbeitsordner oder zur Wurzel – nur vorhandene
/// Dateien unter `root` (Plattenzugriff).
pub fn locate(file: &str, cwd: &Path, root: &Path) -> Option<PathBuf> {
    if file.chars().any(char::is_control) || file.starts_with("\\\\") || file.starts_with("//") {
        return None;
    }
    let p = Path::new(file);
    let c: Vec<PathBuf> = if p.is_absolute() { vec![p.to_path_buf()] } else { vec![cwd.join(p), root.join(p)] };
    c.into_iter().map(|p| crate::lsp::trust::normalize_lexical(&p)).find(|p| crate::lsp::trust::within(root, p) && p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(s: &str) -> Problem {
        let v = parse(&s.lines().map(str::to_string).collect::<Vec<_>>());
        assert_eq!(v.len(), 1, "{s}: {v:?}");
        v[0].clone()
    }
    fn p(f: &str, line: u32, col: u32, severity: Severity, m: &str) -> Problem {
        Problem { file: f.into(), line, col, severity, message: m.into() }
    }

    #[test]
    fn known_formats() {
        use Severity::*;
        assert_eq!(one("error[E0425]: cannot find value `x`\n  --> src\\main.rs:3:5\n   |"), p("src\\main.rs", 3, 5, Error, "cannot find value `x`"));
        assert_eq!(one("warning: unused variable: `y`\n --> src/a.rs:1:2"), p("src/a.rs", 1, 2, Warning, "unused variable: `y`"));
        assert_eq!(one("C:\\p\\a.c:4:10: fatal error: x.h: No such file"), p("C:\\p\\a.c", 4, 10, Error, "x.h: No such file"));
        assert_eq!(one("a.c:4:1: warning: w [-Wall]"), p("a.c", 4, 1, Warning, "w [-Wall]"));
        assert_eq!(one("C:\\p\\a.cpp(12): error C2065: 'x': undeclared identifier"), p("C:\\p\\a.cpp", 12, 0, Error, "C2065: 'x': undeclared identifier"));
        assert_eq!(one("Program.cs(3,7): error CS1002: ; expected [C:\\p\\a.csproj]"), p("Program.cs", 3, 7, Error, "CS1002: ; expected [C:\\p\\a.csproj]"));
        assert_eq!(one("src/a.ts(1,2): error TS2322: Type"), p("src/a.ts", 1, 2, Error, "TS2322: Type"));
        assert_eq!(one("src/a.ts:1:2 - error TS2322: Type"), p("src/a.ts", 1, 2, Error, "TS2322: Type"));
        assert_eq!(one("./x.go:3:4: undefined: y"), p("./x.go", 3, 4, Error, "undefined: y"));
        assert_eq!(one("./a.tex:12: Undefined control sequence."), p("./a.tex", 12, 0, Error, "Undefined control sequence."));
        assert_eq!(one("Error on line 9 in C:\\p\\s.iss: Unknown directive"), p("C:\\p\\s.iss", 9, 0, Error, "Unknown directive"));
        assert_eq!(one("Invalid command: Foo\nError in script \"s.nsi\" on line 5 -- aborting"), p("s.nsi", 5, 0, Error, "Invalid command: Foo"));
        assert_eq!(one("Traceback (most recent call last):\n  File \"a.py\", line 3, in <module>\n    f()\n  File \"C:\\Python313\\Lib\\json.py\", line 9, in f\nValueError: bad"), p("a.py", 3, 0, Error, "ValueError: bad"));
        assert!(parse(&["12:30:15: all good".into(), "http://x:80/ error".into(), "error: aborting".into()]).is_empty());
    }

    #[test]
    fn repeated_problems_count_once_and_are_limited() {
        let l: Vec<String> = (0..2000).map(|i| format!("a.c:{}:1: error: e", i / 2 + 1)).collect();
        assert_eq!(parse(&l).len(), MAX_PROBLEMS);
        assert_eq!(parse(&["a.c:1:1: error: e".into(), "a.c:1:1: error: e".into()]).len(), 1);
    }

    #[test]
    fn locations_prefer_project_files() {
        assert_eq!(first_location("at f (/p/node_modules/x/i.js:1:2)\n at g (/p/src/a.js:7:1)"), Some(("/p/src/a.js".into(), 7)));
        assert_eq!(first_location("at N.C.Bad() in C:\\p\\C.cs:line 12"), Some(("C:\\p\\C.cs".into(), 12)));
        assert_eq!(first_location("File \"a.py\", line 3, in x"), Some(("a.py".into(), 3)));
        assert_eq!(first_location("see http://example.com:80/x"), None);
        assert_eq!(first_location("nichts"), None);
    }

    #[test]
    fn located_files_stay_in_the_project() {
        let d = std::env::temp_dir().join(format!("pd-run-loc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("p").join("s")).unwrap();
        std::fs::write(d.join("p").join("s").join("a.c"), "").unwrap();
        std::fs::write(d.join("b.c"), "").unwrap();
        let root = d.join("p");
        assert_eq!(locate("a.c", &root.join("s"), &root), Some(root.join("s").join("a.c")));
        assert_eq!(locate("s/a.c", &root.join("s"), &root).map(|p| p.is_file()), Some(true));
        assert_eq!(locate("../b.c", &root, &root), None);
        assert_eq!(locate("\\\\srv\\x\\a.c", &root, &root), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
