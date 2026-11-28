//! LSP-Protokolltests: startet die gebaute `paneldeck-ls.exe` über stdio und spricht mit ihr wie ein Editor.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

pub struct Ls {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    next: i64,
    /// Nachrichten, die beim Warten auf eine Antwort kamen (Benachrichtigungen).
    pub notes: Vec<Value>,
    last_init: Value,
}

impl Ls {
    pub fn start(args: &[&str], init: Value) -> Ls {
        let mut child = Command::new(env!("CARGO_BIN_EXE_paneldeck-ls")).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("start");
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut r = BufReader::new(out);
            loop {
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let l = line.trim_end();
                    if l.is_empty() {
                        break;
                    }
                    if let Some(v) = l.strip_prefix("Content-Length: ") {
                        len = v.parse().unwrap();
                    }
                }
                let mut buf = vec![0; len];
                if r.read_exact(&mut buf).is_err() {
                    return;
                }
                if tx.send(serde_json::from_slice(&buf).unwrap()).is_err() {
                    return;
                }
            }
        });
        let mut ls = Ls { child, stdin, rx, next: 1, notes: Vec::new(), last_init: Value::Null };
        let r = ls.request("initialize", json!({"processId": null, "rootUri": "file:///C:/proj", "capabilities": {"general": {"positionEncodings": ["utf-16"]}}, "initializationOptions": init}));
        assert_eq!(r["result"]["serverInfo"]["name"], "paneldeck-ls", "{r}");
        ls.notify("initialized", json!({}));
        ls.last_init = r["result"].clone();
        ls
    }

    fn send(&mut self, v: Value) {
        let s = v.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{}", s.len(), s).unwrap();
        self.stdin.flush().unwrap();
    }

    pub fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let m = self.rx.recv_timeout(Duration::from_secs(20)).expect("Antwort");
            if m["id"] == id {
                return m;
            }
            self.notes.push(m);
        }
    }

    /// Nächste Benachrichtigung `method` (auch schon empfangene).
    pub fn wait_note(&mut self, method: &str) -> Value {
        if let Some(i) = self.notes.iter().position(|n| n["method"] == method) {
            return self.notes.remove(i);
        }
        loop {
            let m = self.rx.recv_timeout(Duration::from_secs(20)).expect("Benachrichtigung");
            if m["method"] == method {
                return m;
            }
            self.notes.push(m);
        }
    }

    pub fn open(&mut self, uri: &str, lang: &str, text: &str) -> Value {
        self.notify("textDocument/didOpen", json!({"textDocument": {"uri": uri, "languageId": lang, "version": 1, "text": text}}));
        self.wait_note("textDocument/publishDiagnostics")
    }

    pub fn shutdown(mut self) {
        let r = self.request("shutdown", Value::Null);
        assert!(r.get("error").is_none());
        self.notify("exit", Value::Null);
        let status = self.child.wait().unwrap();
        assert!(status.success());
    }
}

// `last_init` als Feld außerhalb der Struktur-Definition oben wäre unschön – hier als Erweiterung.
impl Ls {
    #[allow(dead_code)]
    pub fn caps(&self) -> &Value {
        &self.last_init["capabilities"]
    }
}

#[test]
fn help_and_version_in_both_languages() {
    let out = Command::new(env!("CARGO_BIN_EXE_paneldeck-ls")).args(["--help", "--lang", "de"]).output().unwrap();
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(s.contains("Aufruf:") && s.contains("batch") && s.contains("pascal"), "{s}");
    let out = Command::new(env!("CARGO_BIN_EXE_paneldeck-ls")).args(["--lang=en", "--help"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("Usage:"));
    let out = Command::new(env!("CARGO_BIN_EXE_paneldeck-ls")).arg("--version").output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("paneldeck-ls "));
    let out = Command::new(env!("CARGO_BIN_EXE_paneldeck-ls")).arg("cobol").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "unbekannte Sprache");
}

#[test]
fn batch_over_the_wire() {
    let mut ls = Ls::start(&["batch"], json!({"lang": "en"}));
    let caps = ls.caps().clone();
    assert_eq!(caps["positionEncoding"], "utf-16");
    assert_eq!(caps["documentSymbolProvider"], true);
    assert_eq!(caps["renameProvider"]["prepareProvider"], true);
    let uri = "file:///C:/proj/a.bat";
    let d = ls.open(uri, "batch", "@echo off\r\ncall :sub\r\ngoto nirgends\r\n:sub\r\necho x\r\n");
    let diags = d["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 1, "{d}");
    assert_eq!(diags[0]["code"], "missing-label");
    assert_eq!(d["params"]["version"], 1);
    let sy = ls.request("textDocument/documentSymbol", json!({"textDocument": {"uri": uri}}));
    assert_eq!(sy["result"][0]["name"], ":sub");
    let def = ls.request("textDocument/definition", json!({"textDocument": {"uri": uri}, "position": {"line": 1, "character": 7}}));
    assert_eq!(def["result"][0]["range"]["start"], json!({"line": 3, "character": 1}));
    let refs = ls.request("textDocument/references", json!({"textDocument": {"uri": uri}, "position": {"line": 3, "character": 2}, "context": {"includeDeclaration": false}}));
    assert_eq!(refs["result"].as_array().unwrap().len(), 1);
    let pr = ls.request("textDocument/prepareRename", json!({"textDocument": {"uri": uri}, "position": {"line": 3, "character": 2}}));
    assert_eq!(pr["result"]["placeholder"], "sub");
    let rn = ls.request("textDocument/rename", json!({"textDocument": {"uri": uri}, "position": {"line": 3, "character": 2}, "newName": "neu"}));
    assert_eq!(rn["result"]["changes"][uri].as_array().unwrap().len(), 2);
    let bad = ls.request("textDocument/rename", json!({"textDocument": {"uri": uri}, "position": {"line": 3, "character": 2}, "newName": "a&b"}));
    assert!(bad.get("error").is_some());
    let hv = ls.request("textDocument/hover", json!({"textDocument": {"uri": uri}, "position": {"line": 4, "character": 1}}));
    assert!(hv["result"]["contents"]["value"].as_str().unwrap().contains("ECHO"));
    // Änderung (inkrementell): Marke ergänzen → Warnung weg
    ls.notify("textDocument/didChange", json!({"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"range": {"start": {"line": 5, "character": 0}, "end": {"line": 5, "character": 0}}, "text": ":nirgends\r\n"}]}));
    let d = ls.wait_note("textDocument/publishDiagnostics");
    assert_eq!(d["params"]["version"], 2);
    assert_eq!(d["params"]["diagnostics"], json!([]), "{d}");
    let c = ls.request("textDocument/completion", json!({"textDocument": {"uri": uri}, "position": {"line": 2, "character": 5}}));
    let labels: Vec<&str> = c["result"]["items"].as_array().unwrap().iter().filter_map(|i| i["label"].as_str()).collect();
    assert!(labels.contains(&"sub") && labels.contains(&"nirgends"), "{labels:?}");
    // unbekanntes Dokument, unbekannte Methode
    let x = ls.request("textDocument/hover", json!({"textDocument": {"uri": "file:///C:/proj/x.bat"}, "position": {"line": 0, "character": 0}}));
    assert!(x["result"].is_null());
    let x = ls.request("paneldeck/unknown", json!({}));
    assert_eq!(x["error"]["code"], -32601);
    ls.notify("textDocument/didClose", json!({"textDocument": {"uri": uri}}));
    let d = ls.wait_note("textDocument/publishDiagnostics");
    assert_eq!(d["params"]["diagnostics"], json!([]));
    ls.shutdown();
}

#[test]
fn every_language_starts_and_answers() {
    for (cmd, lang, text) in [
        ("ini", "ini", "[a]\nk=v\n"),
        ("makefile", "makefile", "all:\n\techo hi\n"),
        ("innosetup", "innosetup", "[Setup]\nAppName=x\n"),
        ("vbscript", "vb", "Sub A()\nEnd Sub\n"),
        ("vbnet", "vb", "Module M\nEnd Module\n"),
        ("vb", "vb", "Sub A()\nEnd Sub\n"),
        ("autoit", "autoit", "Func A()\nEndFunc\n"),
        ("pascal", "pascal", "program P;\nbegin\nend.\n"),
        ("delphi", "pascal", "program P;\nbegin\nend.\n"),
    ] {
        let mut ls = Ls::start(&[cmd], json!({}));
        let uri = format!("file:///C:/proj/x.{lang}");
        let d = ls.open(&uri, lang, text);
        assert_eq!(d["params"]["diagnostics"], json!([]), "{cmd}: {d}");
        let sy = ls.request("textDocument/documentSymbol", json!({"textDocument": {"uri": uri}}));
        assert!(!sy["result"].as_array().unwrap().is_empty(), "{cmd}: {sy}");
        ls.shutdown();
    }
}

#[test]
fn ini_formatting_and_makefile_lens_over_the_wire() {
    let mut ls = Ls::start(&["ini"], json!({}));
    assert_eq!(ls.caps()["documentFormattingProvider"], true);
    let uri = "file:///C:/proj/a.ini";
    ls.open(uri, "ini", "[a]\nx=1\nlang=2\n");
    let f = ls.request("textDocument/formatting", json!({"textDocument": {"uri": uri}, "options": {"tabSize": 4, "insertSpaces": true}}));
    let edits = f["result"].as_array().unwrap();
    assert_eq!(edits.len(), 1, "{f}");
    assert_eq!(edits[0]["newText"], "x    = 1\nlang = 2\n");
    ls.shutdown();
    let mut ls = Ls::start(&["makefile"], json!({"lang": "de"}));
    let uri = "file:///C:/proj/Makefile";
    ls.open(uri, "makefile", "build:\n\tcargo build\n");
    let l = ls.request("textDocument/codeLens", json!({"textDocument": {"uri": uri}}));
    assert_eq!(l["result"][0]["command"]["command"], "paneldeck.runMakeTarget");
    assert_eq!(l["result"][0]["command"]["title"], "▶ Ausführen");
    assert_eq!(l["result"][0]["command"]["arguments"][0]["target"], "build");
    ls.shutdown();
}

#[test]
fn style_checks_are_off_unless_switched_on() {
    let text = "echo hi\r\n";
    let mut ls = Ls::start(&["batch"], json!({}));
    assert_eq!(ls.open("file:///C:/proj/a.bat", "batch", text)["params"]["diagnostics"], json!([]));
    ls.shutdown();
    let mut ls = Ls::start(&["batch"], json!({"style": true}));
    let d = ls.open("file:///C:/proj/a.bat", "batch", text);
    assert_eq!(d["params"]["diagnostics"][0]["code"], "echo-off");
    ls.shutdown();
}

/// Adapter über das Protokoll: `paneldeck-ls tools` mit einem unechten Linter und Formatierer (Windows: `cmd /c type`).
#[cfg(windows)]
#[test]
fn adapter_tools_over_the_wire() {
    let dir = std::env::temp_dir().join(format!("pdls-proto-tools-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.php");
    std::fs::write(&file, "<?php\necho 1;\n").unwrap();
    let report = dir.join("report.xml");
    std::fs::write(&report, format!("<checkstyle><file name=\"{}\"><error line=\"2\" column=\"1\" severity=\"warning\" message=\"echo found\" source=\"demo.echo\"/></file></checkstyle>", file.display())).unwrap();
    let formatted = dir.join("formatted.txt");
    std::fs::write(&formatted, "<?php\necho 2;\n").unwrap();
    let cmd = std::env::var("ComSpec").unwrap();
    let tools = json!([
        {"name": "fakelint", "kind": "linter", "program": cmd, "prefix": ["/d", "/c", "type", report.to_string_lossy()], "languages": ["php"], "output": "checkstyle", "exit_ok": [0]},
        {"name": "fakefmt", "kind": "formatter", "program": cmd, "prefix": ["/d", "/c", "type", formatted.to_string_lossy()], "languages": ["php"], "output": "text", "stdin": true, "exit_ok": [0]}
    ]);
    let mut ls = Ls::start(&["tools"], json!({"tools": tools}));
    assert_eq!(ls.caps()["documentFormattingProvider"], true);
    assert!(ls.caps().get("completionProvider").is_none(), "nur der Adapter");
    let uri = paneldeck_uri(&file);
    // erst die eigene (leere) Meldung, dann die des Linters
    let _ = ls.open(&uri, "php", "<?php\necho 1;\n");
    let d = ls.wait_note("textDocument/publishDiagnostics");
    assert_eq!(d["params"]["diagnostics"][0]["source"], "fakelint", "{d}");
    assert_eq!(d["params"]["diagnostics"][0]["message"], "echo found [demo.echo]");
    let f = ls.request("textDocument/formatting", json!({"textDocument": {"uri": uri}, "options": {"tabSize": 4, "insertSpaces": true}}));
    assert_eq!(f["result"][0]["newText"].as_str().unwrap().replace("\r\n", "\n"), "echo 2;\n", "{f}");
    ls.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

fn paneldeck_uri(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file:///");
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(b as char),
            b':' if out.len() <= 10 => out.push(':'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
