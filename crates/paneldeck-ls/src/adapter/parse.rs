//! Ausgaben externer Werkzeuge → Diagnosen: SARIF, JSON (PHPStan, PHPCS, stylelint, sqruff), Checkstyle-XML, rdjson
//! (reviewdog, auch zeilenweise rdjsonl) und reguläre Ausdrücke mit benannten Gruppen (errorformat-Ersatz).
//! Positionen kommen als (Zeile, Spalte) ab 1 in der Einheit des Werkzeugs; [`to_span`] rechnet sie in Byte-Versätze
//! des Dokuments um. Diagnosen für andere Dateien als die geprüfte fallen weg.

use crate::core::{Diag, Group, Severity};
use crate::text::{Doc, Span};
use regex::Regex;
use serde_json::Value;

/// Einheit der Spalten eines Werkzeugs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Columns {
    /// Bytes (UTF-8).
    Utf8,
    Utf16,
    /// Unicode-Zeichen.
    Chars,
    /// Sichtbare Spalte, Tab = 8 (ShellCheck & Co.).
    Tab8,
}

impl Columns {
    pub fn parse(s: &str) -> Columns {
        match s {
            "utf8" | "bytes" => Columns::Utf8,
            "utf16" => Columns::Utf16,
            "tab8" => Columns::Tab8,
            _ => Columns::Chars,
        }
    }
}

/// Ein Fund vor dem Umrechnen.
#[derive(Clone, Debug, PartialEq)]
pub struct Raw {
    pub file: Option<String>,
    pub line: usize,
    pub col: Option<usize>,
    pub end_line: Option<usize>,
    pub end_col: Option<usize>,
    pub severity: Severity,
    pub code: Option<String>,
    pub message: String,
}

pub fn severity(s: &str) -> Severity {
    match s.to_ascii_lowercase().as_str() {
        "error" | "err" | "e" | "fatal" | "failure" => Severity::Error,
        "info" | "information" | "note" | "i" => Severity::Information,
        "hint" | "style" | "convention" | "refactor" | "none" => Severity::Hint,
        _ => Severity::Warning,
    }
}

/// Byte-Versatz zu (Zeile ab 1, Spalte ab 1 in `cols`).
pub fn offset(doc: &Doc, line: usize, col: usize, cols: Columns) -> usize {
    let n = line.saturating_sub(1);
    if n >= doc.line_count() {
        return doc.text.len();
    }
    let start = doc.line_start(n);
    let text = doc.line(n);
    let want = col.saturating_sub(1);
    let mut acc = 0usize;
    for (i, c) in text.char_indices() {
        if acc >= want {
            return start + i;
        }
        acc += match cols {
            Columns::Utf8 => c.len_utf8(),
            Columns::Utf16 => c.len_utf16(),
            Columns::Chars => 1,
            Columns::Tab8 => {
                if c == '\t' {
                    8 - acc % 8
                } else {
                    1
                }
            }
        };
    }
    start + text.len()
}

/// Fund → Bereich im Dokument; ohne Spalte die ganze Zeile (ohne Einrückung).
pub fn to_span(doc: &Doc, r: &Raw, cols: Columns) -> Span {
    let n = r.line.max(1) - 1;
    match r.col {
        Some(c) => {
            let s = offset(doc, r.line.max(1), c.max(1), cols);
            let e = match (r.end_line, r.end_col) {
                (Some(el), Some(ec)) if (el, ec) > (r.line, c) => offset(doc, el, ec, cols),
                _ => doc.word_at(s, &crate::text::ident_char).map(|w| w.end).unwrap_or(s + doc.text[s..].chars().next().map(|c| c.len_utf8()).unwrap_or(0)).min(doc.line_start(n) + doc.line(n).len()).max(s),
            };
            Span::new(s, e)
        }
        None => {
            let t = doc.line(n);
            let s = doc.line_start(n) + (t.len() - t.trim_start().len());
            Span::new(s, doc.line_start(n) + t.trim_end().len().max(t.len() - t.trim_start().len()))
        }
    }
}

/// Gehört der Fund zur geprüften Datei? (ohne Angabe: ja; sonst gleicher Dateiname bzw. gleicher Pfad)
pub fn same_file(found: Option<&str>, path: &str, alias: Option<&str>) -> bool {
    let Some(f) = found else { return true };
    let norm = |s: &str| {
        let s = s.strip_prefix("file:///").unwrap_or(s).replace("%20", " ").replace('\\', "/");
        let s = s.trim_start_matches("./").to_string();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    let (f, p) = (norm(f), norm(path));
    if f == "-" || f == "<stdin>" || f == "stdin" || f == p || p.ends_with(&format!("/{f}")) {
        return true;
    }
    alias.is_some_and(|a| {
        let a = norm(a);
        f == a || a.ends_with(&format!("/{f}"))
    })
}

pub fn into_diags(doc: &Doc, tool: &str, raws: Vec<Raw>, cols: Columns, path: &str, alias: Option<&str>) -> Vec<Diag> {
    raws.into_iter()
        .filter(|r| same_file(r.file.as_deref(), path, alias))
        .take(2000)
        .map(|r| {
            let span = to_span(doc, &r, cols);
            let message = match &r.code {
                Some(c) if !c.is_empty() => format!("{} [{c}]", r.message.trim()),
                _ => r.message.trim().to_string(),
            };
            Diag { span, severity: r.severity, code: "tool", message, group: Group::Check, source: tool.to_string() }
        })
        .collect()
}

fn num(v: &Value) -> Option<usize> {
    v.as_u64().map(|n| n as usize).or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

pub fn sarif(text: &str) -> Result<Vec<Raw>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("sarif: {e}"))?;
    let mut out = Vec::new();
    for run in v["runs"].as_array().into_iter().flatten() {
        for r in run["results"].as_array().into_iter().flatten() {
            let loc = &r["locations"][0]["physicalLocation"];
            let reg = &loc["region"];
            out.push(Raw {
                file: loc["artifactLocation"]["uri"].as_str().map(str::to_string),
                line: num(&reg["startLine"]).unwrap_or(1),
                col: num(&reg["startColumn"]),
                end_line: num(&reg["endLine"]),
                end_col: num(&reg["endColumn"]),
                severity: severity(r["level"].as_str().unwrap_or("warning")),
                code: r["ruleId"].as_str().map(str::to_string),
                message: r["message"]["text"].as_str().unwrap_or("").to_string(),
            });
        }
    }
    Ok(out)
}

/// JSON-Ausgaben bekannter Werkzeuge.
pub fn json(preset: &str, text: &str) -> Result<Vec<Raw>, String> {
    // manche Werkzeuge schreiben Text vor das JSON
    let start = text.find(['{', '[']).ok_or("json: no JSON in the output")?;
    let v: Value = serde_json::from_str(text[start..].trim()).map_err(|e| format!("json: {e}"))?;
    let mut out = Vec::new();
    match preset {
        // {"files": {"<pfad>": {"messages": [{"message", "line", "identifier"}]}}, "errors": ["…"]}
        "phpstan" => {
            for (file, f) in v["files"].as_object().into_iter().flatten() {
                for m in f["messages"].as_array().into_iter().flatten() {
                    out.push(Raw { file: Some(file.clone()), line: num(&m["line"]).unwrap_or(1), col: None, end_line: None, end_col: None, severity: Severity::Error, code: m["identifier"].as_str().map(str::to_string), message: m["message"].as_str().unwrap_or("").to_string() });
                }
            }
            for e in v["errors"].as_array().into_iter().flatten() {
                if let Some(s) = e.as_str() {
                    out.push(Raw { file: None, line: 1, col: None, end_line: None, end_col: None, severity: Severity::Error, code: Some("phpstan".into()), message: s.to_string() });
                }
            }
        }
        // {"files": {"<pfad>": {"messages": [{"message", "source", "type": "ERROR", "line", "column"}]}}}
        "phpcs" => {
            for (file, f) in v["files"].as_object().into_iter().flatten() {
                for m in f["messages"].as_array().into_iter().flatten() {
                    out.push(Raw { file: Some(file.clone()), line: num(&m["line"]).unwrap_or(1), col: num(&m["column"]), end_line: None, end_col: None, severity: severity(m["type"].as_str().unwrap_or("warning")), code: m["source"].as_str().map(str::to_string), message: m["message"].as_str().unwrap_or("").to_string() });
                }
            }
        }
        // [{"source": "<pfad>", "warnings": [{"line", "column", "endLine", "endColumn", "rule", "severity", "text"}]}]
        "stylelint" => {
            for f in v.as_array().into_iter().flatten() {
                for w in f["warnings"].as_array().into_iter().flatten() {
                    let text = w["text"].as_str().unwrap_or("");
                    // stylelint hängt „(regel)“ an den Text
                    let rule = w["rule"].as_str().unwrap_or("");
                    let msg = text.strip_suffix(&format!(" ({rule})")).unwrap_or(text);
                    out.push(Raw { file: f["source"].as_str().map(str::to_string), line: num(&w["line"]).unwrap_or(1), col: num(&w["column"]), end_line: num(&w["endLine"]), end_col: num(&w["endColumn"]), severity: severity(w["severity"].as_str().unwrap_or("warning")), code: Some(rule.to_string()).filter(|r| !r.is_empty()), message: msg.to_string() });
                }
            }
        }
        // {"<pfad>": [{"range": {"start": {"line", "character"}, "end": …}, "message", "severity", "source"}]} (LSP-artig, 0-basiert)
        "lsp" => {
            for (file, list) in v.as_object().into_iter().flatten() {
                for d in list.as_array().into_iter().flatten() {
                    let r = &d["range"];
                    out.push(Raw {
                        file: Some(file.clone()),
                        line: num(&r["start"]["line"]).unwrap_or(0) + 1,
                        col: num(&r["start"]["character"]).map(|c| c + 1),
                        end_line: num(&r["end"]["line"]).map(|l| l + 1),
                        end_col: num(&r["end"]["character"]).map(|c| c + 1),
                        severity: match d["severity"].as_u64() {
                            Some(1) => Severity::Error,
                            Some(3) => Severity::Information,
                            Some(4) => Severity::Hint,
                            Some(_) => Severity::Warning,
                            None => severity(d["severity"].as_str().unwrap_or("warning")),
                        },
                        code: d["code"].as_str().map(str::to_string).or_else(|| d["source"].as_str().map(str::to_string)),
                        message: d["message"].as_str().unwrap_or("").to_string(),
                    });
                }
            }
        }
        // ruff: [{"code", "message", "location": {"row", "column"}, "end_location", "filename"}]
        "ruff" => {
            for d in v.as_array().into_iter().flatten() {
                out.push(Raw { file: d["filename"].as_str().map(str::to_string), line: num(&d["location"]["row"]).unwrap_or(1), col: num(&d["location"]["column"]), end_line: num(&d["end_location"]["row"]), end_col: num(&d["end_location"]["column"]), severity: if d["code"].is_null() { Severity::Error } else { Severity::Warning }, code: d["code"].as_str().map(str::to_string), message: d["message"].as_str().unwrap_or("").to_string() });
            }
        }
        // shellcheck -f json1: {"comments": [{"file", "line", "endLine", "column", "endColumn", "level", "code", "message"}]}
        "shellcheck" => {
            for d in v["comments"].as_array().into_iter().flatten() {
                out.push(Raw { file: d["file"].as_str().map(str::to_string), line: num(&d["line"]).unwrap_or(1), col: num(&d["column"]), end_line: num(&d["endLine"]), end_col: num(&d["endColumn"]), severity: severity(d["level"].as_str().unwrap_or("warning")), code: num(&d["code"]).map(|c| format!("SC{c}")), message: d["message"].as_str().unwrap_or("").to_string() });
            }
        }
        other => return Err(format!("json: unknown preset {other}")),
    }
    Ok(out)
}

fn xml_unescape(s: &str) -> String {
    let mut out = s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'");
    // &#10; &#x41;
    let re = Regex::new(r"&#(x?)([0-9A-Fa-f]+);").unwrap();
    out = re.replace_all(&out, |c: &regex::Captures| u32::from_str_radix(&c[2], if c[1].is_empty() { 10 } else { 16 }).ok().and_then(char::from_u32).map(String::from).unwrap_or_default()).to_string();
    out.replace("&amp;", "&")
}

fn attrs(tag: &str) -> Vec<(String, String)> {
    let re = Regex::new(r#"([A-Za-z_:][-A-Za-z0-9_:.]*)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap();
    re.captures_iter(tag).map(|c| (c[1].to_string(), xml_unescape(c.get(2).or(c.get(3)).map(|m| m.as_str()).unwrap_or("")))).collect()
}

/// `<checkstyle><file name="…"><error line="" column="" severity="" message="" source=""/></file></checkstyle>`
pub fn checkstyle(text: &str) -> Result<Vec<Raw>, String> {
    if !text.contains("<checkstyle") {
        return Err("checkstyle: no <checkstyle> element".into());
    }
    let tag = Regex::new(r"<(/?)(file|error)\b([^>]*)>").unwrap();
    let mut file: Option<String> = None;
    let mut out = Vec::new();
    for c in tag.captures_iter(text) {
        let a = attrs(&c[3]);
        let get = |k: &str| a.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        match (&c[1], &c[2]) {
            ("", "file") => file = get("name"),
            ("/", "file") => file = None,
            ("", "error") => out.push(Raw {
                file: file.clone(),
                line: get("line").and_then(|l| l.parse().ok()).unwrap_or(1),
                col: get("column").and_then(|l| l.parse().ok()),
                end_line: None,
                end_col: None,
                severity: severity(&get("severity").unwrap_or_default()),
                code: get("source"),
                message: get("message").unwrap_or_default(),
            }),
            _ => {}
        }
    }
    Ok(out)
}

/// reviewdog rdjson (`{"diagnostics": […]}`) oder rdjsonl (ein Objekt je Zeile).
pub fn rdjson(text: &str) -> Result<Vec<Raw>, String> {
    let one = |d: &Value| -> Raw {
        let r = &d["location"]["range"];
        Raw {
            file: d["location"]["path"].as_str().map(str::to_string),
            line: num(&r["start"]["line"]).unwrap_or(1),
            col: num(&r["start"]["column"]),
            end_line: num(&r["end"]["line"]),
            end_col: num(&r["end"]["column"]),
            severity: severity(d["severity"].as_str().unwrap_or("warning")),
            code: d["code"]["value"].as_str().map(str::to_string),
            message: d["message"].as_str().unwrap_or("").to_string(),
        }
    };
    let t = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t)
        && v.get("diagnostics").is_some()
    {
        return Ok(v["diagnostics"].as_array().into_iter().flatten().map(one).collect());
    }
    let mut out = Vec::new();
    for l in t.lines().filter(|l| !l.trim().is_empty()) {
        let v: Value = serde_json::from_str(l).map_err(|e| format!("rdjsonl: {e}"))?;
        out.push(one(&v));
    }
    Ok(out)
}

/// Regulärer Ausdruck mit benannten Gruppen `file`, `line`, `col`, `endline`, `endcol`, `severity`, `code`,
/// `message`; eine Zeile der Ausgabe je Fund. `default_sev` gilt ohne Gruppe `severity`.
pub fn regex(pattern: &str, text: &str, default_sev: Severity) -> Result<Vec<Raw>, String> {
    let re = Regex::new(pattern).map_err(|e| format!("regex: {e}"))?;
    if re.capture_names().flatten().all(|n| n != "message") || re.capture_names().flatten().all(|n| n != "line") {
        return Err("regex: needs the groups line and message".into());
    }
    let mut out = Vec::new();
    for l in text.lines() {
        let Some(c) = re.captures(l) else { continue };
        let g = |n: &str| c.name(n).map(|m| m.as_str().to_string());
        let Some(line) = g("line").and_then(|s| s.parse().ok()) else { continue };
        out.push(Raw {
            file: g("file"),
            line,
            col: g("col").and_then(|s| s.parse().ok()),
            end_line: g("endline").and_then(|s| s.parse().ok()),
            end_col: g("endcol").and_then(|s| s.parse().ok()),
            severity: g("severity").map(|s| severity(&s)).unwrap_or(default_sev),
            code: g("code"),
            message: g("message").unwrap_or_default(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name)).unwrap()
    }

    #[test]
    fn columns_in_every_unit() {
        let d = Doc::new("u", 1, "\tä😀x = 1\n".into());
        let x = d.text.find('x').unwrap();
        assert_eq!(offset(&d, 1, 1 + 1 + 2 + 4 + 1 - 1, Columns::Utf8), x - 1 + 1);
        assert_eq!(offset(&d, 1, 5, Columns::Utf16), x);
        assert_eq!(offset(&d, 1, 4, Columns::Chars), x);
        assert_eq!(offset(&d, 1, 11, Columns::Tab8), x, "Tab = 8, dann ä, 😀");
        assert_eq!(offset(&d, 9, 1, Columns::Chars), d.text.len());
        let r = Raw { file: None, line: 1, col: None, end_line: None, end_col: None, severity: Severity::Error, code: None, message: String::new() };
        let sp = to_span(&d, &r, Columns::Chars);
        assert_eq!(&d.text[sp.start..sp.end], "ä😀x = 1", "ohne Spalte: Zeile ohne Einrückung");
    }

    #[test]
    fn same_file_rules() {
        assert!(same_file(None, "C:/p/a.php", None));
        assert!(same_file(Some("C:\\P\\a.php"), "c:/p/a.php", None) == cfg!(windows));
        assert!(same_file(Some("src/a.php"), "C:/p/src/a.php", None));
        assert!(!same_file(Some("C:/p/b.php"), "C:/p/a.php", None));
        assert!(same_file(Some("C:/p/.a.paneldeck-1.php"), "C:/p/a.php", Some("C:/p/.a.paneldeck-1.php")), "Temp-Datei");
        assert!(same_file(Some("-"), "C:/p/a.php", None));
    }

    #[test]
    fn sarif_fixture() {
        let r = sarif(&fixture("sarif.json")).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].line, r[0].col, r[0].end_col, r[0].severity), (3, Some(5), Some(9), Severity::Error));
        assert_eq!(r[0].code.as_deref(), Some("no-unused"));
        assert_eq!(r[1].severity, Severity::Information);
    }

    #[test]
    fn json_fixtures() {
        let r = json("phpstan", &fixture("phpstan.json")).unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].line, r[0].code.as_deref()), (12, Some("variable.undefined")));
        assert_eq!(r[2].message, "Ignored error pattern was not matched.");
        let r = json("phpcs", &fixture("phpcs.json")).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].line, r[0].col, r[0].severity), (2, Some(1), Severity::Error));
        assert_eq!(r[1].severity, Severity::Warning);
        let r = json("stylelint", &fixture("stylelint.json")).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].message, "Unexpected unknown property \"colr\"");
        assert_eq!(r[0].code.as_deref(), Some("property-no-unknown"));
        let r = json("ruff", r#"[{"code": "F401", "message": "`os` imported but unused", "location": {"row": 1, "column": 8}, "end_location": {"row": 1, "column": 10}, "filename": "C:/p/a.py"}]"#).unwrap();
        assert_eq!((r[0].line, r[0].col, r[0].end_col, r[0].code.as_deref()), (1, Some(8), Some(10), Some("F401")));
        let r = json("shellcheck", r#"{"comments": [{"file": "-", "line": 3, "endLine": 3, "column": 6, "endColumn": 8, "level": "info", "code": 2086, "message": "Double quote"}]}"#).unwrap();
        assert_eq!((r[0].severity, r[0].code.as_deref()), (Severity::Information, Some("SC2086")));
        assert!(json("nope", "{}").is_err());
        assert!(json("phpstan", "kein json").is_err());
    }

    #[test]
    fn checkstyle_fixture() {
        let r = checkstyle(&fixture("checkstyle.xml")).unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].file.as_deref(), Some("C:\\proj\\a.php"));
        assert_eq!(r[0].message, "Expected \"<?php\" & something");
        assert_eq!((r[1].line, r[1].col, r[1].severity), (7, Some(3), Severity::Warning));
        assert_eq!(r[2].file.as_deref(), Some("C:\\proj\\b.php"));
        assert!(checkstyle("nothing").is_err());
    }

    #[test]
    fn rdjson_fixtures() {
        let r = rdjson(&fixture("rdjson.json")).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].line, r[0].col, r[0].code.as_deref()), (4, Some(2), Some("SC2086")));
        let r = rdjson(&fixture("rdjsonl.txt")).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(r[1].severity, Severity::Information);
    }

    #[test]
    fn regex_fixtures_for_compilers() {
        // Au3Check: "C:\x.au3"(12,5) : error: …
        let au3 = r#"^"(?P<file>[^"]+)"\((?P<line>\d+),(?P<col>\d+)\)\s*:\s*(?P<severity>error|warning):\s*(?P<message>.*)$"#;
        let r = regex(au3, &fixture("au3check.txt"), Severity::Warning).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].line, r[0].col, r[0].severity), (5, Some(11), Severity::Error));
        // ISCC: Error on line 12 in C:\x.iss: …
        let iscc = r"^Error on line (?P<line>\d+) in (?P<file>.+?): (?P<message>.*)$";
        let r = regex(iscc, &fixture("iscc.txt"), Severity::Error).unwrap();
        assert_eq!((r.len(), r[0].line), (1, 12));
        assert!(regex("(?P<x>.)", "a", Severity::Error).is_err(), "Gruppen line/message nötig");
        assert!(regex("(", "a", Severity::Error).is_err());
    }
}
