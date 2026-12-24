//! Testergebnisse aus der Konsole (#369): `cargo test` und `go test -v` schreiben keinen Bericht.

use super::report::{clean, MAX_CASES};
use super::tests_tree::{Case, Results, Status};
use super::TestTool;

/// Ergebnisse aus den (logischen, nicht umgebrochenen) Zeilen eines Laufs; `None` = nichts erkannt.
pub fn parse(tool: TestTool, lines: &[String]) -> Option<Results> {
    let r = match tool {
        TestTool::Cargo => cargo(lines),
        TestTool::Go => go(lines),
        _ => return None,
    };
    (!r.cases.is_empty()).then_some(r)
}

fn cargo(lines: &[String]) -> Results {
    let mut r = Results::default();
    let mut suite = String::new();
    // `test x ... ` ohne Ergebnis: der Test schrieb selbst auf die Ausgabe, das Ergebnis steht später am Zeilenanfang.
    let mut open: Option<String> = None;
    let mut detail: Option<(usize, String)> = None;
    let status = |s: &str| match s {
        s if s == "ok" || s.starts_with("ok ") || s.starts_with("ok<") => Some(Status::Passed),
        s if s.starts_with("FAILED") => Some(Status::Failed),
        s if s.starts_with("ignored") => Some(Status::Skipped),
        _ => None,
    };
    for l in lines {
        let l = l.trim_end();
        let t = l.trim_start();
        if let Some((i, buf)) = detail.as_mut() {
            let end = t == "failures:" || (t.starts_with("---- ") && t.ends_with(" ----")) || t.starts_with("test result:");
            if !end {
                buf.push_str(l);
                buf.push('\n');
                continue;
            }
            let (i, buf) = (*i, std::mem::take(buf));
            finish(&mut r.cases[i], &buf);
            detail = None;
        }
        if let Some(n) = t.strip_prefix("---- ").and_then(|x| x.strip_suffix(" ----")) {
            let n = n.strip_suffix(" stdout").or_else(|| n.strip_suffix(" stderr")).unwrap_or(n);
            // Der Abschnitt gehört zum zuletzt gelaufenen Programm.
            if let Some(i) = r.cases.iter().rposition(|c| c.name == n && c.suite == suite) {
                detail = Some((i, String::new()));
            }
            continue;
        }
        if let Some(x) = t.strip_prefix("Running ").filter(|x| x.contains('(') && x.ends_with(')')) {
            suite = x.split(" (").next().unwrap_or("").trim_start_matches("unittests ").to_string();
            open = None;
            continue;
        }
        if let Some(x) = t.strip_prefix("Doc-tests ") {
            suite = format!("doc {x}");
            open = None;
            continue;
        }
        if let Some(x) = l.strip_prefix("test ")
            && let Some((name, res)) = x.split_once(" ... ").or_else(|| x.strip_suffix(" ...").map(|n| (n, "")))
        {
            let name = name.trim_end_matches(" - should panic").to_string();
            match status(res) {
                Some(s) => add(&mut r, &suite, name, s),
                None => open = Some(name),
            }
            continue;
        }
        if open.is_some()
            && let Some(s) = status(l).or_else(|| ["ok", "FAILED"].iter().find(|x| l.ends_with(**x)).and_then(|x| status(x)))
            && let Some(name) = open.take()
        {
            add(&mut r, &suite, name, s);
        }
    }
    if let Some((i, buf)) = detail {
        finish(&mut r.cases[i], &buf);
    }
    r
}

fn add(r: &mut Results, suite: &str, name: String, status: Status) {
    if r.cases.len() >= MAX_CASES {
        r.truncated = true;
        return;
    }
    r.cases.push(Case { suite: suite.to_string(), name: clean(&name), status, ..Default::default() });
}

fn finish(c: &mut Case, text: &str) {
    c.message = clean(text.trim());
    if let Some((f, l)) = super::matchers::first_location(&c.message) {
        (c.file, c.line) = (Some(f), Some(l));
    }
}

fn go(lines: &[String]) -> Results {
    let mut r = Results::default();
    // Tests seit der letzten Paketzeile: das Paket steht erst danach.
    let mut first = 0usize;
    let mut out: std::collections::HashMap<String, String> = Default::default();
    let mut cur = String::new();
    for l in lines {
        let l = l.trim_end();
        let t = l.trim_start();
        if let Some(n) = ["=== RUN ", "=== CONT ", "=== NAME "].iter().find_map(|p| t.strip_prefix(p)) {
            cur = n.trim().to_string();
            continue;
        }
        if t.starts_with("=== PAUSE") {
            continue;
        }
        let res = [("--- PASS: ", Status::Passed), ("--- FAIL: ", Status::Failed), ("--- SKIP: ", Status::Skipped)].into_iter().find_map(|(p, s)| t.strip_prefix(p).map(|x| (x, s)));
        if let Some((x, s)) = res {
            let (name, dur) = x.rsplit_once(" (").unwrap_or((x, ""));
            if r.cases.len() >= MAX_CASES {
                r.truncated = true;
                break;
            }
            r.cases.push(Case { name: clean(name), status: s, ms: dur.trim_end_matches("s)").parse::<f64>().ok().map(|d| (d * 1000.0) as u64), ..Default::default() });
            cur = name.to_string();
            continue;
        }
        let pkg = match t.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["ok" | "FAIL", p, ..] if !l.starts_with(' ') && *p != "FAIL" => Some(p.to_string()),
            _ => None,
        };
        if let Some(p) = pkg {
            for c in &mut r.cases[first..] {
                c.suite = p.clone();
                if c.status == Status::Failed
                    && let Some(m) = out.get(&c.name)
                {
                    let m = m.clone();
                    finish(c, &m);
                }
            }
            first = r.cases.len();
            out.clear();
            cur.clear();
            continue;
        }
        if !cur.is_empty() && !matches!(t, "PASS" | "FAIL") {
            let o = out.entry(cur.clone()).or_default();
            if o.len() < 64 * 1024 {
                o.push_str(t);
                o.push('\n');
            }
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    #[test]
    fn cargo_output() {
        let r = parse(
            TestTool::Cargo,
            &l("     Running unittests src/lib.rs (target/debug/deps/x-1.exe)\n\nrunning 4 tests\ntest a::ok ... ok\ntest a::bad ... FAILED\ntest a::noisy ... hello\nok\ntest b ... ignored, slow\n\nfailures:\n\n---- a::bad stdout ----\nthread 'a::bad' panicked at src/lib.rs:12:5:\nassertion failed\n\nfailures:\n    a::bad\n\ntest result: FAILED. 1 passed\n   Doc-tests x\ntest src/lib.rs - f (line 3) ... ok\n"),
        )
        .unwrap();
        assert_eq!(r.counts(), (3, 1, 1));
        let b = r.cases.iter().find(|c| c.name == "a::bad").unwrap();
        assert_eq!((b.suite.as_str(), b.file.as_deref(), b.line), ("src/lib.rs", Some("src/lib.rs"), Some(12)));
        assert!(b.message.ends_with("assertion failed"));
        assert_eq!(r.cases.last().unwrap().suite, "doc x");
        assert!(parse(TestTool::Cargo, &l("error: could not compile")).is_none());
    }

    #[test]
    fn go_output() {
        let r = parse(TestTool::Go, &l("=== RUN   TestA\n--- PASS: TestA (0.01s)\n=== RUN   TestB\n=== RUN   TestB/sub_x\n    b_test.go:9: nope\n--- FAIL: TestB (0.00s)\n    --- FAIL: TestB/sub_x (0.00s)\nFAIL\nFAIL\texample.com/x\t0.2s\n=== RUN   TestC\n--- SKIP: TestC (0.00s)\nPASS\nok  \texample.com/y\t0.1s")).unwrap();
        assert_eq!(r.counts(), (1, 2, 1));
        let s = r.cases.iter().find(|c| c.name == "TestB/sub_x").unwrap();
        assert_eq!((s.suite.as_str(), s.file.as_deref(), s.line), ("example.com/x", Some("b_test.go"), Some(9)));
        assert_eq!(r.cases.last().unwrap().suite, "example.com/y");
    }
}
