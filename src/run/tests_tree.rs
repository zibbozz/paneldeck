//! Testbaum (#369): statisch gefundene Tests („ungeprüft“) und Ergebnisse, Einzeltest und „Fehlgeschlagene
//! wiederholen“ als neue Ziele mit richtig maskierten Testnamen.

use super::parse::read_in;
use super::{Arg, Target, TestTool};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Größte Quelldatei, in der nach Tests gesucht wird.
const MAX_SOURCE: u64 = 1024 * 1024;
const MAX_FILES: usize = 5000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Unknown,
    Passed,
    Failed,
    Skipped,
}

/// Ein Test. `suite`+`name` sind so, wie das Werkzeug sie nennt.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Case {
    pub suite: String,
    pub name: String,
    pub status: Status,
    pub message: String,
    pub output: String,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Results {
    pub cases: Vec<Case>,
    pub truncated: bool,
}

impl Results {
    /// (bestanden, fehlgeschlagen, übersprungen)
    pub fn counts(&self) -> (usize, usize, usize) {
        let n = |s| self.cases.iter().filter(|c| c.status == s).count();
        (n(Status::Passed), n(Status::Failed), n(Status::Skipped))
    }
    pub fn failed(&self) -> Vec<&Case> {
        self.cases.iter().filter(|c| c.status == Status::Failed).collect()
    }
}

/// Neue Ergebnisse in den Baum übernehmen. Ein ganzer Lauf (`all`) ersetzt ihn, ein Teil-Lauf ändert nur seine Tests.
pub fn merge(tree: &mut Vec<Case>, new: &Results, all: bool) {
    if all {
        *tree = new.cases.clone();
        return;
    }
    for c in &new.cases {
        match tree.iter_mut().find(|t| same(t, c)) {
            Some(t) => {
                let (file, line) = (t.file.clone(), t.line);
                *t = c.clone();
                t.file = t.file.take().or(file);
                t.line = t.line.or(line);
            }
            None => tree.push(c.clone()),
        }
    }
}

/// Derselbe Test? Die statische Suche kennt die Schreibweise der Suite nicht immer (leer = passt).
fn same(a: &Case, b: &Case) -> bool {
    a.name == b.name && (a.suite == b.suite || a.suite.is_empty() || b.suite.is_empty())
}

macro_rules! re {
    ($n:ident, $s:expr) => {
        static $n: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).expect("fester Ausdruck"));
    };
}
re!(RS_ATTR, r"^\s*#\[(?:[\w:]+::)?(?:test|rstest|test_case)\b");
re!(RS_FN, r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)");
re!(RS_MOD, r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*\{");
re!(PY_FN, r"^(\s*)(?:async\s+)?def\s+(test\w*)\s*\(");
re!(PY_CLASS, r"^(\s*)class\s+(Test\w*)");
re!(GO_FN, r"^func\s+(Test\w*)\s*\(");
re!(JS_CASE, r#"^\s*(describe|it|test|suite)(?:\.(?:only|skip|concurrent|todo))*\s*\(\s*(?:'((?:[^'\\]|\\.)*)'|"((?:[^"\\]|\\.)*)"|`([^`$]*)`)"#);
re!(CS_ATTR, r"^\s*\[(?:Fact|Theory|Test|TestMethod|TestCase|DataTestMethod)\b");
re!(JV_ATTR, r"^\s*@(?:Test|ParameterizedTest)\b");
re!(METHOD, r"^\s*(?:(?:public|private|internal|protected|static|async|final|fun|function|override|virtual)\s+)*(?:[\w<>\[\],.?]+\s+)?`?([\w ]+?)`?\s*\(");
re!(CLASS, r"^\s*(?:(?:public|internal|final|abstract|sealed|static|partial|open)\s+)*class\s+(\w+)");
re!(NS, r"^\s*(?:namespace|package)\s+([\w.\\]+)");
re!(PHP_FN, r"^\s*(?:(?:public|final|static)\s+)*function\s+(test\w*)\s*\(");

/// Tests in einer Quelldatei finden (nur Text). `rel` = Pfad relativ zum Ordner des Ziels, mit `/`.
pub fn find_in(tool: TestTool, rel: &str, text: &str) -> Vec<Case> {
    let mut v: Vec<Case> = Vec::new();
    let mut add = |suite: String, name: String, line: usize| v.push(Case { suite, name, file: Some(rel.to_string()), line: Some(line as u32 + 1), ..Default::default() });
    match tool {
        TestTool::Cargo => {
            // `src/a/b.rs` → `a::b`; Dateien unter `tests/` sind eigene Programme.
            let mut base: Vec<String> = match rel.strip_prefix("src/") {
                Some(r) if !r.starts_with("bin/") => r.trim_end_matches(".rs").split('/').map(str::to_string).collect(),
                _ => Vec::new(),
            };
            if base.last().is_some_and(|l| matches!(l.as_str(), "mod" | "lib" | "main")) {
                base.pop();
            }
            let mut mods: Vec<(i32, String)> = Vec::new();
            let (mut depth, mut armed) = (0i32, false);
            for (i, l) in text.lines().enumerate() {
                let code = l.split("//").next().unwrap_or("");
                if RS_ATTR.is_match(code) {
                    armed = true;
                }
                if let Some(c) = RS_MOD.captures(code) {
                    mods.push((depth, c[1].to_string()));
                } else if armed && let Some(c) = RS_FN.captures(code) {
                    let name = base.iter().cloned().chain(mods.iter().map(|m| m.1.clone())).chain([c[1].to_string()]).collect::<Vec<_>>().join("::");
                    add(String::new(), name, i);
                    armed = false;
                }
                for ch in code.chars() {
                    depth += (ch == '{') as i32 - (ch == '}') as i32;
                }
                mods.retain(|m| depth > m.0);
            }
        }
        TestTool::Pytest => {
            let module = rel.trim_end_matches(".py").replace('/', ".");
            let mut class: Option<(usize, String)> = None;
            for (i, l) in text.lines().enumerate() {
                if let Some(c) = PY_CLASS.captures(l) {
                    class = Some((c[1].len(), c[2].to_string()));
                } else if let Some(c) = PY_FN.captures(l) {
                    if class.as_ref().is_some_and(|k| c[1].len() <= k.0) {
                        class = None;
                    }
                    if c[1].is_empty() || class.is_some() {
                        add(class.as_ref().map_or(module.clone(), |k| format!("{module}.{}", k.1)), c[2].to_string(), i);
                    }
                }
            }
        }
        TestTool::Go => {
            for (i, l) in text.lines().enumerate() {
                if let Some(c) = GO_FN.captures(l).filter(|c| &c[1] != "TestMain") {
                    add(String::new(), c[1].to_string(), i);
                }
            }
        }
        TestTool::Vitest | TestTool::Jest => {
            // Verschachtelung nach der Einrückung der `describe`-Zeilen.
            let mut groups: Vec<(usize, String)> = Vec::new();
            for (i, l) in text.lines().enumerate() {
                let Some(c) = JS_CASE.captures(l) else { continue };
                let ind = l.len() - l.trim_start().len();
                let name = (2..=4).find_map(|n| c.get(n)).map(|m| m.as_str().replace("\\'", "'").replace("\\\"", "\"")).unwrap_or_default();
                groups.retain(|g| g.0 < ind);
                if matches!(&c[1], "describe" | "suite") {
                    groups.push((ind, name));
                } else {
                    let path: Vec<String> = groups.iter().map(|g| g.1.clone()).collect();
                    match tool {
                        // Vitest nennt im Bericht die Datei als Klasse und die Gruppen im Namen.
                        TestTool::Vitest => add(rel.to_string(), path.into_iter().chain([name]).collect::<Vec<_>>().join(" > "), i),
                        _ => add(path.join(" "), name, i),
                    }
                }
            }
        }
        TestTool::Dotnet | TestTool::Maven | TestTool::Gradle | TestTool::Phpunit => {
            let (mut ns, mut class, mut armed) = (String::new(), String::new(), false);
            for (i, l) in text.lines().enumerate() {
                if let Some(c) = NS.captures(l) {
                    ns = c[1].to_string();
                } else if let Some(c) = CLASS.captures(l) {
                    class = c[1].to_string();
                } else if tool == TestTool::Phpunit {
                    if let Some(c) = PHP_FN.captures(l) {
                        add(if ns.is_empty() { class.clone() } else { format!("{ns}\\{class}") }, c[1].to_string(), i);
                    }
                } else if CS_ATTR.is_match(l) || JV_ATTR.is_match(l) {
                    armed = true;
                } else if armed && !l.trim_start().starts_with(['[', '@', '/']) && let Some(c) = METHOD.captures(l) {
                    add(if ns.is_empty() { class.clone() } else { format!("{ns}.{class}") }, c[1].trim().to_string(), i);
                    armed = false;
                }
            }
        }
        TestTool::Ctest => {}
    }
    v
}

/// Gehört die Datei zu den Tests dieses Werkzeugs?
fn is_test_file(tool: TestTool, rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    match tool {
        TestTool::Cargo => name.ends_with(".rs"),
        TestTool::Pytest => name.ends_with(".py") && (name.starts_with("test_") || name.ends_with("_test.py")),
        TestTool::Go => name.ends_with("_test.go"),
        TestTool::Vitest | TestTool::Jest => [".test.", ".spec."].iter().any(|x| name.contains(x)) || rel.contains("__tests__/"),
        TestTool::Dotnet => name.ends_with(".cs") || name.ends_with(".fs") || name.ends_with(".vb"),
        TestTool::Maven | TestTool::Gradle => rel.contains("src/test/") && [".java", ".kt", ".groovy"].iter().any(|e| name.ends_with(e)),
        TestTool::Phpunit => name.ends_with("Test.php"),
        TestTool::Ctest => false,
    }
}

/// Alle Tests eines Ziels statisch suchen (Plattenzugriff, nur im Hintergrund). Beachtet `.gitignore`.
pub fn discover(root: &Path, t: &Target) -> Vec<Case> {
    let (Some(tool), Some(dir)) = (t.test, t.source.parent()) else { return Vec::new() };
    let mut v = Vec::new();
    let walk = ignore::WalkBuilder::new(dir).max_depth(Some(12)).follow_links(false).require_git(false).filter_entry(|e| e.depth() == 0 || !super::detect::skip_dir(&e.file_name().to_string_lossy()) || !e.file_type().is_some_and(|t| t.is_dir())).build();
    let mut files: Vec<PathBuf> = walk.flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file())).map(|e| e.into_path()).filter(|p| is_test_file(tool, &super::detect::rel(dir, p))).take(MAX_FILES).collect();
    files.sort();
    for f in files {
        let rel = super::detect::rel(dir, &f);
        // Ein Unterordner mit eigenem Manifest hat sein eigenes Ziel.
        if tool == TestTool::Cargo && f.ancestors().skip(1).take_while(|a| *a != dir).any(|a| a.join("Cargo.toml").is_file()) {
            continue;
        }
        if let Some(s) = read_in(root, &f, MAX_SOURCE) {
            v.extend(find_in(tool, &rel, &s));
        }
        if v.len() >= super::report::MAX_CASES {
            break;
        }
    }
    v
}

/// Test an der Cursorzeile (1-basiert): der letzte, der davor beginnt.
pub fn at_line(cases: &[Case], line: u32) -> Option<&Case> {
    cases.iter().filter(|c| c.line.is_some_and(|l| l <= line)).max_by_key(|c| c.line)
}

/// Text wörtlich in einem regulären Ausdruck (Go RE2, JavaScript, PCRE).
fn rx(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        if r"\.+*?()|[]{}^$/-#".contains(c) && !(c == '-' || c == '#') {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

/// Ziel, das nur diese Tests ausführt; `None`, wenn das Werkzeug es für einen der Namen nicht kann.
pub fn only(t: &Target, cases: &[&Case]) -> Option<Target> {
    let tool = t.test?;
    if cases.is_empty() || cases.iter().any(|c| c.name.is_empty() || c.name.chars().chain(c.suite.chars()).any(char::is_control)) {
        return None;
    }
    let mut n = t.clone();
    let args = &mut n.steps.last_mut()?.args;
    let uniq = |v: Vec<String>| {
        let mut seen = std::collections::BTreeSet::new();
        v.into_iter().filter(|x| seen.insert(x.clone())).collect::<Vec<_>>()
    };
    let alt = |v: Vec<String>| if v.len() == 1 { v[0].clone() } else { format!("({})", v.join("|")) };
    match tool {
        TestTool::Cargo => {
            // Doc-Tests nehmen denselben Filter, aber keinen genauen Namen mit Leerzeichen am Rand.
            args.extend([Arg::from("--"), "--exact".into()]);
            args.extend(uniq(cases.iter().map(|c| c.name.clone()).collect()).into_iter().map(Arg::from));
        }
        TestTool::Go => {
            // Untertests: `^A$/^b$`; mehrere über die gemeinsamen Haupttests.
            let run = match cases {
                [c] => c.name.split('/').map(|p| format!("^{}$", rx(p))).collect::<Vec<_>>().join("/"),
                _ => format!("^{}$", alt(uniq(cases.iter().map(|c| rx(c.name.split('/').next().unwrap_or(&c.name))).collect()))),
            };
            args.extend([Arg::from("-run"), run.into()]);
            // Ein einzelner Test: nur sein Paket.
            if let [c] = cases
                && let Some(d) = c.file.as_deref().filter(|f| f.contains('/') && !f.starts_with('/') && !f.contains(':')).and_then(|f| f.rsplit_once('/'))
                && let Some(p) = args.iter_mut().find(|a| **a == Arg::from("./..."))
            {
                *p = format!("./{}", d.0.trim_start_matches("./")).into();
            }
            // Pakete müssen hinter den Schaltern stehen.
            if let Some(i) = args.iter().position(|a| matches!(a, Arg::Text(s) if s.starts_with("./"))) {
                let p = args.remove(i);
                args.push(p);
            }
        }
        TestTool::Pytest => {
            for c in cases {
                let id = pytest_id(c)?;
                args.push(id.into());
            }
        }
        TestTool::Vitest | TestTool::Jest => {
            let files = uniq(cases.iter().filter_map(|c| if tool == TestTool::Vitest && !c.suite.is_empty() { Some(c.suite.clone()) } else { c.file.clone() }).collect());
            let names = uniq(
                cases
                    .iter()
                    .map(|c| {
                        // Voller Name: Gruppen und Test mit Leerzeichen.
                        let full = if tool == TestTool::Vitest { c.name.replace(" > ", " ") } else { format!("{} {}", c.suite, c.name).trim_start().to_string() };
                        format!("^{}$", rx(&full))
                    })
                    .collect(),
            );
            if files.iter().any(|f| f.starts_with('-')) {
                return None;
            }
            // Jest liest Dateien als Muster, Vitest als Teil des Pfads.
            args.extend(files.into_iter().map(|f| if tool == TestTool::Jest { Arg::from(rx(&f)) } else { Arg::from(f) }));
            args.extend([Arg::from("-t"), alt(names).into()]);
        }
        TestTool::Dotnet => {
            let esc = |s: &str| s.chars().flat_map(|c| if r"\()&|=!~".contains(c) { vec!['\\', c] } else { vec![c] }).collect::<String>();
            // Parameterfälle: über die Methode.
            let f = uniq(cases.iter().map(|c| format!("FullyQualifiedName={}", esc(&format!("{}{}{}", c.suite, if c.suite.is_empty() { "" } else { "." }, c.name.split('(').next().unwrap_or(&c.name))))).collect());
            args.extend([Arg::from("--filter"), f.join("|").into()]);
        }
        TestTool::Phpunit => {
            let f = uniq(cases.iter().map(|c| rx(c.name.split(" with data set").next().unwrap_or(&c.name))).collect());
            args.extend([Arg::from("--filter"), format!("/::{}( with data set .*)?$/", alt(f)).into()]);
        }
        TestTool::Maven => {
            let mut by: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
            for c in cases {
                by.entry(c.suite.as_str()).or_default().push(method(&c.name)?);
            }
            let s = by.into_iter().map(|(k, m)| format!("{k}#{}", uniq(m).join("+"))).collect::<Vec<_>>().join(",");
            args.push(format!("-Dtest={s}").into());
        }
        TestTool::Gradle => {
            for f in uniq(cases.iter().map(|c| method(&c.name).map(|m| format!("{}.{m}", c.suite))).collect::<Option<Vec<_>>>()?) {
                args.extend([Arg::from("--tests"), f.into()]);
            }
        }
        TestTool::Ctest => {
            let f = uniq(cases.iter().map(|c| rx(&c.name)).collect());
            args.extend([Arg::from("-R"), format!("^{}$", alt(f)).into()]);
        }
    }
    let label = match cases {
        [c] => c.name.clone(),
        _ => format!("{} ×{}", t.name, cases.len()),
    };
    n.id = format!("{}#{}", t.id, label);
    n.name = label;
    Some(n)
}

/// Methodenname ohne `()` und Parameter (JUnit 5: `name(int)[1]`).
fn method(n: &str) -> Option<String> {
    let m = n.split(['(', '[', '{']).next().unwrap_or(n).trim();
    (!m.is_empty() && !m.contains([',', '#', '+', '*', '"'])).then(|| m.to_string())
}

/// Node-ID `pfad::Klasse::test[param]`: aus der Datei, sonst aus dem Modulnamen im Bericht.
fn pytest_id(c: &Case) -> Option<String> {
    // `tests.test_a.TestX`: Klassen beginnen groß, der Rest ist der Pfad.
    let parts: Vec<&str> = c.suite.split('.').filter(|p| !p.is_empty()).collect();
    let n = parts.iter().position(|p| p.starts_with(char::is_uppercase)).unwrap_or(parts.len());
    let file = if n > 0 { format!("{}.py", parts[..n].join("/")) } else { c.file.clone()?.replace('\\', "/") };
    if file.starts_with('-') {
        return None;
    }
    Some([file].into_iter().chain(parts[n..].iter().map(|s| s.to_string())).chain([c.name.clone()]).collect::<Vec<_>>().join("::"))
}

#[cfg(test)]
#[path = "tests_tree_tests.rs"]
mod tests;
