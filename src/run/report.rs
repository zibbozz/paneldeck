//! Testberichte lesen (#369): JUnit-XML, TRX (.NET) und Jest-JSON. Die Dateien schreibt fremder Code: feste
//! Größengrenzen, XML ohne DTD/Entities (`parse::XmlReader`), Texte ohne Steuerzeichen und gekürzt.

use super::parse::{attr, Xml, XmlReader};
use super::tests_tree::{Case, Results, Status};
use super::{Target, TestTool};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Größte Berichtsdatei.
pub const MAX_REPORT: u64 = 16 * 1024 * 1024;
/// Höchstzahl gelesener Dateien (Maven/Gradle schreiben eine je Klasse).
const MAX_FILES: usize = 2000;
pub const MAX_CASES: usize = 20_000;
/// Gespeicherte Meldung bzw. Ausgabe je Test.
const MAX_TEXT: usize = 16 * 1024;

/// Berichtsdatei eines Ziels: `<temp>/<hash des Manifests>/<werkzeug>.<endung>`.
pub fn out_file(temp: &Path, src: &Path, tag: &str, ext: &str) -> PathBuf {
    let tag: String = tag.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).take(60).collect();
    temp.join(super::temp::hash(src)).join(format!("{tag}.{ext}"))
}

/// Berichtsdatei, die in den Argumenten des Ziels steht.
pub fn file_of(t: &Target) -> Option<PathBuf> {
    use super::Arg;
    let args = &t.steps.last()?.args;
    match t.test? {
        TestTool::Pytest | TestTool::Vitest | TestTool::Jest => args.iter().rev().find_map(|a| if let Arg::Pre(_, p) = a { Some(p.clone()) } else { None }),
        TestTool::Phpunit | TestTool::Ctest => args.iter().rev().find_map(|a| if let Arg::Path(p) = a { Some(p.clone()) } else { None }),
        TestTool::Dotnet => {
            let dir = args.iter().rev().find_map(|a| if let Arg::Path(p) = a { Some(p.clone()) } else { None })?;
            let name = args.iter().find_map(|a| if let Arg::Text(s) = a { s.strip_prefix("trx;LogFileName=") } else { None })?;
            Some(dir.join(name))
        }
        TestTool::Cargo | TestTool::Go | TestTool::Maven | TestTool::Gradle => None,
    }
}

/// Vor dem Lauf: Ordner anlegen und einen alten Bericht löschen (sonst gälte er nach einem Abbruch als neu).
pub fn prepare(t: &Target) {
    if let Some(f) = file_of(t) {
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
            let _ = std::fs::write(d.join(".used"), b"");
        }
        let _ = std::fs::remove_file(&f);
    }
}

fn read_limited(p: &Path) -> Option<String> {
    use std::io::Read;
    let f = std::fs::File::open(p).ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.len() > MAX_REPORT {
        return None;
    }
    let mut b = Vec::new();
    f.take(MAX_REPORT).read_to_end(&mut b).ok()?;
    let s = String::from_utf8_lossy(&b);
    Some(crate::state::strip_bom(&s).to_string())
}

/// Ergebnisse eines beendeten Test-Laufs aus seinem Bericht; `None` = kein (lesbarer) Bericht.
pub fn read(t: &Target, started: SystemTime) -> Option<Results> {
    match t.test? {
        TestTool::Jest => jest(&read_limited(&file_of(t)?)?),
        TestTool::Dotnet => trx(&read_limited(&file_of(t)?)?),
        TestTool::Pytest | TestTool::Vitest | TestTool::Phpunit | TestTool::Ctest => junit(&read_limited(&file_of(t)?)?),
        TestTool::Maven => folder(&t.source.parent()?.join("target").join("surefire-reports"), started),
        TestTool::Gradle => folder(&t.source.parent()?.join("build").join("test-results"), started),
        TestTool::Cargo | TestTool::Go => None,
    }
}

/// Alle neuen `*.xml` in einem Berichtsordner (und seinen Unterordnern, eine Ebene).
fn folder(dir: &Path, started: SystemTime) -> Option<Results> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    dirs.extend(std::fs::read_dir(dir).ok()?.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).take(200));
    for d in dirs {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            // Dateisysteme runden die Zeit: zwei Sekunden Spielraum.
            let fresh = e.metadata().and_then(|m| m.modified()).is_ok_and(|m| m + std::time::Duration::from_secs(2) >= started);
            if fresh && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("xml")) && files.len() < MAX_FILES {
                files.push(p);
            }
        }
    }
    files.sort();
    let mut all = Results::default();
    let mut budget = MAX_REPORT * 4;
    for f in &files {
        let Some(s) = read_limited(f) else { continue };
        budget = budget.saturating_sub(s.len() as u64);
        if let Some(r) = junit(&s) {
            all.cases.extend(r.cases);
        }
        if budget == 0 || all.cases.len() >= MAX_CASES {
            all.truncated = true;
            break;
        }
    }
    all.cases.truncate(MAX_CASES);
    (!files.is_empty()).then_some(all)
}

/// Text aus einem Bericht: ohne ANSI-Farben und Steuerzeichen, gekürzt.
pub fn clean(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.trim_matches(['\n', '\r']).chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if it.peek() == Some(&'[') {
                it.next();
                while it.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
            }
            continue;
        }
        if c == '\n' || c == '\t' || !c.is_control() {
            out.push(c);
        }
        if out.len() >= MAX_TEXT {
            out.push('…');
            break;
        }
    }
    out
}

pub fn junit(xml: &str) -> Option<Results> {
    let mut r = Results::default();
    let mut suites: Vec<(String, Option<String>)> = Vec::new();
    let mut cur: Option<Case> = None;
    let mut inside: Vec<String> = Vec::new();
    let mut text = String::new();
    let mut seen_root = false;
    let mut x = XmlReader::new(xml);
    for e in x.by_ref() {
        match e {
            Xml::Start { name, attrs, empty } => {
                text.clear();
                match name.as_str() {
                    "testsuites" => seen_root = true,
                    "testsuite" => {
                        seen_root = true;
                        if !empty {
                            suites.push((attr(&attrs, "name").unwrap_or("").to_string(), attr(&attrs, "file").map(str::to_string)));
                        }
                    }
                    "testcase" => {
                        let suite = attr(&attrs, "classname").or_else(|| attr(&attrs, "class")).filter(|s| !s.is_empty()).map(str::to_string).or_else(|| suites.last().map(|s| s.0.clone())).unwrap_or_default();
                        let c = Case {
                            suite: clean(&suite),
                            name: clean(attr(&attrs, "name").unwrap_or("")),
                            // CTest schreibt nicht ausgeführte Tests als `status="notrun"/"disabled"`.
                            status: if matches!(attr(&attrs, "status"), Some("notrun" | "disabled")) { Status::Skipped } else { Status::Passed },
                            file: attr(&attrs, "file").map(str::to_string).or_else(|| suites.last().and_then(|s| s.1.clone())),
                            line: attr(&attrs, "line").and_then(|l| l.parse().ok()),
                            ms: attr(&attrs, "time").and_then(|t| t.replace(',', "").parse::<f64>().ok()).filter(|t| t.is_finite() && *t >= 0.0).map(|t| (t * 1000.0) as u64),
                            ..Default::default()
                        };
                        if empty {
                            push(&mut r, c);
                        } else {
                            cur = Some(c);
                        }
                    }
                    "failure" | "error" => {
                        if let Some(c) = cur.as_mut() {
                            c.status = Status::Failed;
                            c.message = clean(attr(&attrs, "message").unwrap_or(""));
                        }
                    }
                    "skipped" => {
                        if let Some(c) = cur.as_mut().filter(|c| c.status != Status::Failed) {
                            c.status = Status::Skipped;
                        }
                    }
                    _ => {}
                }
                if !empty {
                    inside.push(name);
                }
            }
            Xml::Text(t) => {
                if text.len() < MAX_TEXT * 2 {
                    text.push_str(&t);
                }
            }
            Xml::End(name) => {
                inside.pop();
                if let Some(c) = cur.as_mut() {
                    let t = clean(&text);
                    match name.as_str() {
                        "failure" | "error" if !t.trim().is_empty() => {
                            // Manche Werkzeuge wiederholen die Meldung im Text.
                            if c.message.is_empty() || t.contains(c.message.as_str()) {
                                c.message = t;
                            } else {
                                c.message = clean(&format!("{}\n{t}", c.message));
                            }
                        }
                        "system-out" | "system-err" if !t.trim().is_empty() => {
                            c.output = clean(&if c.output.is_empty() { t } else { format!("{}\n{t}", c.output) });
                        }
                        _ => {}
                    }
                }
                if name == "testcase"
                    && let Some(c) = cur.take()
                {
                    push(&mut r, c);
                }
                if name == "testsuite" {
                    suites.pop();
                }
                text.clear();
            }
        }
        if r.truncated {
            break;
        }
    }
    (seen_root && !x.failed()).then_some(r)
}

fn push(r: &mut Results, mut c: Case) {
    if r.cases.len() >= MAX_CASES {
        r.truncated = true;
        return;
    }
    if c.status == Status::Failed && c.line.is_none()
        && let Some((f, l)) = super::matchers::first_location(&c.message)
    {
        // Eine Datei aus dem Bericht bleibt; die Zeile gilt nur für dieselbe Datei.
        let same = c.file.as_deref().is_none_or(|o| same_file(o, &f));
        if same {
            c.file.get_or_insert(f);
            c.line = Some(l);
        }
    }
    r.cases.push(c);
}

fn same_file(a: &str, b: &str) -> bool {
    let n = |s: &str| s.rsplit(['/', '\\']).next().unwrap_or(s).to_lowercase();
    n(a) == n(b)
}

/// TRX (`dotnet test --logger trx`).
pub fn trx(xml: &str) -> Option<Results> {
    let mut r = Results::default();
    let mut cur: Option<Case> = None;
    let mut text = String::new();
    let mut root = false;
    let mut x = XmlReader::new(xml);
    for e in x.by_ref() {
        match e {
            Xml::Start { name, attrs, empty } => {
                text.clear();
                root |= name == "TestRun";
                if name == "UnitTestResult" {
                    let full = attr(&attrs, "testName").unwrap_or("");
                    // `Ns.Klasse.Methode(args)`: Punkt vor den Argumenten.
                    let head = full.find('(').unwrap_or(full.len());
                    let (suite, name) = match full[..head].rfind('.') {
                        Some(i) => (&full[..i], &full[i + 1..]),
                        None => ("", full),
                    };
                    let c = Case {
                        suite: clean(suite),
                        name: clean(name),
                        status: match attr(&attrs, "outcome").unwrap_or("") {
                            "Passed" | "PassedButRunAborted" | "Warning" => Status::Passed,
                            "NotExecuted" | "Inconclusive" | "NotRunnable" | "Pending" => Status::Skipped,
                            _ => Status::Failed,
                        },
                        ms: attr(&attrs, "duration").and_then(hms),
                        ..Default::default()
                    };
                    if empty {
                        push(&mut r, c);
                    } else {
                        cur = Some(c);
                    }
                }
            }
            Xml::Text(t) => {
                if text.len() < MAX_TEXT * 2 {
                    text.push_str(&t);
                }
            }
            Xml::End(name) => {
                if let Some(c) = cur.as_mut() {
                    match name.as_str() {
                        "Message" => c.message = clean(&text),
                        "StackTrace" => c.message = clean(&format!("{}\n{text}", c.message)),
                        "StdOut" => c.output = clean(&text),
                        _ => {}
                    }
                }
                if name == "UnitTestResult"
                    && let Some(c) = cur.take()
                {
                    push(&mut r, c);
                }
                text.clear();
            }
        }
    }
    (root && !x.failed()).then_some(r)
}

/// `hh:mm:ss.fffffff` → Millisekunden.
fn hms(s: &str) -> Option<u64> {
    let mut it = s.split(':');
    let (h, m, x): (u64, u64, f64) = (it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?);
    (h < 1000 && m < 60 && (0.0..61.0).contains(&x)).then(|| (h * 3600 + m * 60) * 1000 + (x * 1000.0) as u64)
}

/// Jest (`--json --outputFile`).
pub fn jest(json: &str) -> Option<Results> {
    let v: Value = serde_json::from_str(json).ok()?;
    let mut r = Results::default();
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    for f in v.get("testResults")?.as_array()? {
        let file = s(f, "name");
        let cases = f.get("assertionResults").and_then(Value::as_array).cloned().unwrap_or_default();
        if cases.is_empty() && s(f, "status") == "failed" {
            // Datei lud nicht (Syntaxfehler).
            push(&mut r, Case { suite: String::new(), name: file.rsplit(['/', '\\']).next().unwrap_or("").to_string(), status: Status::Failed, message: clean(&s(f, "message")), file: Some(file.clone()), ..Default::default() });
        }
        for a in &cases {
            let suite: Vec<&str> = a.get("ancestorTitles").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
            let msg: Vec<&str> = a.get("failureMessages").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
            push(
                &mut r,
                Case {
                    suite: clean(&suite.join(" ")),
                    name: clean(&s(a, "title")),
                    status: match s(a, "status").as_str() {
                        "passed" => Status::Passed,
                        "failed" => Status::Failed,
                        _ => Status::Skipped,
                    },
                    message: clean(&msg.join("\n")),
                    file: Some(file.clone()),
                    line: a.pointer("/location/line").and_then(Value::as_u64).map(|l| l as u32),
                    ms: a.get("duration").and_then(Value::as_u64),
                    ..Default::default()
                },
            );
        }
    }
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junit_pytest_vitest_and_ctest() {
        let r = junit(
            r#"<?xml version="1.0"?><testsuites><testsuite name="pytest">
            <testcase classname="tests.test_a.TestX" name="test_ok[1-a&amp;b]" time="0.012"/>
            <testcase classname="tests.test_a" name="test_bad" time="1.5"><failure message="assert 1 == 2">def test_bad():
tests/test_a.py:7: AssertionError
assert 1 == 2</failure><system-out>hi</system-out></testcase>
            <testcase name="s"><skipped/></testcase>
            <testcase name="n" status="notrun"/>
            </testsuite></testsuites>"#,
        )
        .unwrap();
        assert_eq!(r.counts(), (1, 1, 2));
        assert_eq!((r.cases[0].suite.as_str(), r.cases[0].name.as_str(), r.cases[0].ms), ("tests.test_a.TestX", "test_ok[1-a&b]", Some(12)));
        let b = &r.cases[1];
        assert_eq!((b.file.as_deref(), b.line, b.output.as_str()), (Some("tests/test_a.py"), Some(7), "hi"));
        assert!(b.message.contains("AssertionError"));
        assert_eq!(r.cases[2].suite, "pytest");
    }

    #[test]
    fn reports_with_a_dtd_or_broken_xml_are_refused() {
        assert!(junit("<!DOCTYPE a [<!ENTITY x \"y\">]><testsuite><testcase name=\"&x;\"/></testsuite>").is_none());
        assert!(junit("<testsuite><testcase name=\"a\"").is_none());
        assert!(junit("<html></html>").is_none());
        assert!(jest("{}").is_none() && trx("<a/>").is_none());
    }

    #[test]
    fn reports_over_the_limit_are_not_read() {
        let d = std::env::temp_dir().join(format!("pd-run-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = std::fs::File::create(d.join("big.xml")).unwrap();
        f.set_len(MAX_REPORT + 1).unwrap();
        assert!(read_limited(&d.join("big.xml")).is_none());
        assert_eq!(clean(&"x".repeat(MAX_TEXT * 2)).chars().count(), MAX_TEXT + 1);
        assert_eq!(clean("\x1b[31mrot\x1b[0m\x07!"), "rot!");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn trx_and_jest() {
        let r = trx(r#"<TestRun><Results><UnitTestResult testName="N.C.Ok(a: 1.5)" outcome="Passed" duration="00:00:01.2500000"/><UnitTestResult testName="N.C.Bad" outcome="Failed"><Output><ErrorInfo><Message>boom</Message><StackTrace>at N.C.Bad() in C:\p\C.cs:line 12</StackTrace></ErrorInfo></Output></UnitTestResult></Results></TestRun>"#).unwrap();
        assert_eq!((r.cases[0].suite.as_str(), r.cases[0].name.as_str(), r.cases[0].ms), ("N.C", "Ok(a: 1.5)", Some(1250)));
        assert_eq!((r.cases[1].file.as_deref(), r.cases[1].line), (Some(r"C:\p\C.cs"), Some(12)));
        let r = jest(r#"{"testResults":[{"name":"/p/a.test.js","status":"failed","assertionResults":[{"ancestorTitles":["A","b"],"title":"c","status":"failed","failureMessages":["Error: x\n at /p/a.test.js:3:9"],"duration":4},{"ancestorTitles":[],"title":"d","status":"pending","failureMessages":[]}]}]}"#).unwrap();
        assert_eq!((r.cases[0].suite.as_str(), r.cases[0].line, r.counts()), ("A b", Some(3), (0, 1, 1)));
    }
}
