//! Ersatz-Language-Server für die Tests des Smart-Modus (#367): spricht LSP über stdin/stdout, meldet eine Diagnose je
//! geöffnetem bzw. geändertem Dokument (an Zeile 1), vervollständigt mit zwei festen Vorschlägen und versucht einmal,
//! eine Datei zu ändern (`workspace/applyEdit` – Paneldeck muss das ablehnen). Ab 3.5.0 (#397) auch Umbenennen (mit
//! `prepareRename`; ein neuer Name, der mit `multi` beginnt, ändert zusätzlich `other.rs` im selben Ordner), Code-Aktionen
//! (ein Quick-Fix, ein Befehl, einer über `codeAction/resolve`) und Formatieren (fügt `// formatted` oben ein; Dateien
//! mit `slow` im Namen bekommen nie eine Antwort); für MCP `fix_all` `source.fixAll` (nur Dateien mit `fixall` im Namen)
//! und bevorzugte Quick-Fixes über `codeAction/resolve` (Dateien mit `lazy`). Kein Teil der veröffentlichten Programme, keine Kommandozeilen-Option
//! von Paneldeck; `cargo test` baut ihn als Beispiel. Mit dem Argument `--extra` (3.5.1, #434, #436, #437) meldet er zusätzlich
//! Vorkommen hervorheben (Zeile 1, Spalten 1–4 Schreiben und 7–10 Lesen), gekoppelte Bereiche (dieselben Spalten),
//! Formatieren beim Tippen nach `}` und `;` (fügt zwei Leerzeichen am Anfang ein) und eine Farbe (Zeile 2, Spalten 7–14)
//! mit der Schreibweise `#00ff00`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};

fn read(r: &mut impl BufRead) -> Option<String> {
    let mut len = 0usize;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let l = line.trim();
        if l.is_empty() {
            break;
        }
        if let Some(v) = l.strip_prefix("Content-Length:") {
            len = v.trim().parse().ok()?;
        }
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

fn write(w: &mut impl Write, body: &str) {
    let _ = write!(w, "Content-Length: {}\r\n\r\n{body}", body.len());
    let _ = w.flush();
}

/// Wert eines einfachen Feldes aus dem JSON-Text (genügt für die festen Nachrichten der Tests).
fn field<'a>(msg: &'a str, key: &str) -> Option<&'a str> {
    let i = msg.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = msg[i..].trim_start();
    if let Some(r) = rest.strip_prefix('"') {
        r.split('"').next()
    } else {
        rest.split([',', '}']).next().map(str::trim)
    }
}

fn main() {
    let stdin = std::io::stdin();
    let mut r = BufReader::new(stdin.lock());
    let mut out = std::io::stdout();
    let mut versions: HashMap<String, String> = HashMap::new();
    let mut last_uri = String::new();
    let mut open_uri = String::new();
    let mut symbol_requests = 0u32;
    let extra = std::env::args().any(|a| a == "--extra");
    let rng = |l0: u32, c0: u32, l1: u32, c1: u32| format!(r#"{{"start":{{"line":{l0},"character":{c0}}},"end":{{"line":{l1},"character":{c1}}}}}"#);
    while let Some(msg) = read(&mut r) {
        let method = field(&msg, "method").unwrap_or("");
        let id = field(&msg, "id").unwrap_or("0").to_string();
        match method {
            "initialize" => {
                let more = if extra { r#","documentHighlightProvider":true,"linkedEditingRangeProvider":true,"documentOnTypeFormattingProvider":{"firstTriggerCharacter":"}","moreTriggerCharacter":[";"]},"colorProvider":{}"# } else { "" };
                write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"capabilities":{{"textDocumentSync":1,"completionProvider":{{"triggerCharacters":["."]}},"renameProvider":{{"prepareProvider":true}},"codeActionProvider":{{"resolveProvider":true}},"documentFormattingProvider":true,"documentRangeFormattingProvider":true,"documentSymbolProvider":true,"workspaceSymbolProvider":true,"selectionRangeProvider":true{more}}}}}}}"#));
                write(&mut out, r#"{"jsonrpc":"2.0","id":"x1","method":"workspace/applyEdit","params":{"edit":{}}}"#);
            }
            "textDocument/didOpen" | "textDocument/didChange" => {
                let uri = field(&msg, "uri").unwrap_or("");
                let version = field(&msg, "version").unwrap_or("1");
                versions.insert(uri.to_string(), version.to_string());
                if method == "textDocument/didOpen" {
                    open_uri = uri.to_string();
                }
                write(&mut out, &format!(r#"{{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{{"uri":"{uri}","version":{version},"diagnostics":[{{"range":{{"start":{{"line":0,"character":0}},"end":{{"line":0,"character":3}}}},"severity":1,"message":"fake error","source":"fake"}}]}}}}"#));
            }
            // Emmet (#444): Dateien mit `emmet` im Namen bekommen die Abkürzung `ul>li` expandiert (Bereich von der Spalte
            // hinter `emmet` im Namen – `emmet2.html` = zwei Leerzeichen Einrückung – bis zum Cursor; davor ein Eintrag, der
            // die Abkürzung nicht ersetzt); Dateien mit `slowemmet` im Namen bekommen nie eine Antwort.
            "textDocument/completion" if field(&msg, "uri").unwrap_or("").contains("emmet") => {
                let uri = field(&msg, "uri").unwrap_or("");
                if !uri.contains("slowemmet") {
                    let name = uri.rsplit('/').next().unwrap_or("");
                    let start: u32 = name.trim_start_matches("emmet").chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0);
                    let line: u32 = field(&msg, "line").and_then(|s| s.parse().ok()).unwrap_or(0);
                    let ch: u32 = field(&msg, "character").and_then(|s| s.parse().ok()).unwrap_or(0);
                    let r = rng(line, start, line, ch);
                    write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"isIncomplete":true,"items":[{{"label":"address","detail":"Emmet Abbreviation","insertTextFormat":2,"textEdit":{{"range":{r},"newText":"<ul>\n\t<address>${{0}}</address>\n</ul>"}}}},{{"label":"ul>li","detail":"Emmet Abbreviation","insertTextFormat":2,"textEdit":{{"range":{r},"newText":"<ul>\n\t<li>${{1}}</li>\n\t<li>${{0}}</li>\n</ul>"}}}}]}}}}"#));
                }
            }
            "textDocument/completion" => {
                write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":[{{"label":"println","kind":3,"insertTextFormat":2,"insertText":"println!(\"$1\")$0"}},{{"label":"print","kind":3}}]}}"#));
            }
            "textDocument/prepareRename" => write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"range":{},"placeholder":"fn"}}}}"#, rng(0, 0, 0, 2))),
            "textDocument/rename" => {
                let uri = field(&msg, "uri").unwrap_or("").to_string();
                let name = field(&msg, "newName").unwrap_or("x").to_string();
                let v = versions.get(&uri).cloned().unwrap_or_else(|| "null".into());
                let mut parts = vec![format!(r#"{{"textDocument":{{"uri":"{uri}","version":{v}}},"edits":[{{"range":{},"newText":"{name}"}}]}}"#, rng(0, 0, 0, 2))];
                if name.starts_with("multi") {
                    let other = format!("{}/other.rs", uri.rsplit_once('/').map(|x| x.0).unwrap_or(""));
                    parts.push(format!(r#"{{"textDocument":{{"uri":"{other}","version":null}},"edits":[{{"range":{},"newText":"{name}"}}]}}"#, rng(0, 0, 0, 2)));
                }
                write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"documentChanges":[{}]}}}}"#, parts.join(",")));
            }
            // MCP `fix_all` (#397): `source.fixAll` nur für Dateien mit `fixall` im Namen (sonst keine Aktion); bei Dateien
            // mit `lazy` im Namen kommt der bevorzugte Quick-Fix erst über `codeAction/resolve`.
            "textDocument/codeAction" if msg.contains(r#""only":["source.fixAll"]"#) => {
                let uri = field(&msg, "uri").unwrap_or("").to_string();
                let body = if uri.contains("fixall") { format!(r#"[{{"title":"Fix all","kind":"source.fixAll","edit":{{"changes":{{"{uri}":[{{"range":{},"newText":"/* all */ "}}]}}}}}}]"#, rng(0, 0, 0, 0)) } else { "[]".to_string() };
                write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{body}}}"#));
            }
            "textDocument/codeAction" if field(&msg, "uri").unwrap_or("").contains("lazy") => {
                last_uri = field(&msg, "uri").unwrap_or("").to_string();
                write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":[{{"title":"Lazy","kind":"quickfix","isPreferred":true,"data":7}},{{"title":"Run","kind":"quickfix","isPreferred":true,"command":{{"title":"Run","command":"x.run"}}}}]}}"#));
            }
            "textDocument/codeAction" => {
                let uri = field(&msg, "uri").unwrap_or("").to_string();
                last_uri = uri.clone();
                write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":[{{"title":"Fix it","kind":"quickfix","isPreferred":true,"edit":{{"changes":{{"{uri}":[{{"range":{},"newText":"// "}}]}}}}}},{{"title":"Run","kind":"quickfix","command":{{"title":"Run","command":"x.run"}}}},{{"title":"Lazy","kind":"quickfix","data":7}}]}}"#, rng(0, 0, 0, 0)));
            }
            "codeAction/resolve" => {
                write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"title":"Lazy","kind":"quickfix","edit":{{"changes":{{"{last_uri}":[{{"range":{},"newText":"/* lazy */ "}}]}}}}}}}}"#, rng(0, 0, 0, 0)));
            }
            // Gliederung (#397): eine Funktion „main“ mit einer Variablen darin, je Anfrage gezählt (Name `main`, Detail = Zahl)
            "textDocument/documentSymbol" => {
                symbol_requests += 1;
                write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":[{{"name":"main","kind":12,"detail":"{symbol_requests}","range":{},"selectionRange":{},"children":[{{"name":"inner","kind":13,"range":{},"selectionRange":{}}}]}}]}}"#, rng(0, 0, 0, 12), rng(0, 3, 0, 7), rng(0, 10, 0, 11), rng(0, 10, 0, 11)));
            }
            // Projektsuche (#433): ein Treffer `<Suchtext>_fn` in `other.rs` (Zeile 1, „other“) neben der zuletzt geöffneten Datei,
            // Container `mod`; der Suchtext `none` findet nichts, `slow` bekommt nie eine Antwort.
            "workspace/symbol" => {
                let q = field(&msg, "query").unwrap_or("").to_string();
                if q == "slow" {
                    continue;
                }
                let other = format!("{}/other.rs", open_uri.rsplit_once('/').map(|x| x.0).unwrap_or(""));
                let body = if q == "none" { "[]".to_string() } else { format!(r#"[{{"name":"{q}_fn","kind":12,"location":{{"uri":"{other}","range":{}}},"containerName":"mod"}},{{"name":"{q}_type","kind":23,"location":{{"uri":"{other}"}}}}]"#, rng(0, 3, 0, 8)) };
                write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{body}}}"#));
            }
            // Auswahl erweitern (#435): immer dieselbe Kette – Name (3..7), Zeile (0..12), ganze Datei (bis Zeile 2).
            "textDocument/selectionRange" => {
                write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":[{{"range":{},"parent":{{"range":{},"parent":{{"range":{}}}}}}}]}}"#, rng(0, 3, 0, 7), rng(0, 0, 0, 12), rng(0, 0, 1, 0)));
            }
            "textDocument/formatting" | "textDocument/rangeFormatting" => {
                if !field(&msg, "uri").unwrap_or("").contains("slow") {
                    write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":[{{"range":{},"newText":"// formatted\n"}}]}}"#, rng(0, 0, 0, 0)));
                }
            }
            "textDocument/documentHighlight" if extra => write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":[{{"range":{},"kind":3}},{{"range":{},"kind":2}}]}}"#, rng(0, 1, 0, 4), rng(0, 7, 0, 10))),
            "textDocument/linkedEditingRange" if extra => write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"ranges":[{},{}]}}}}"#, rng(0, 1, 0, 4), rng(0, 7, 0, 10))),
            "textDocument/onTypeFormatting" if extra => write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":[{{"range":{},"newText":"  "}}]}}"#, rng(0, 0, 0, 0))),
            "textDocument/documentColor" if extra => write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":[{{"range":{},"color":{{"red":1.0,"green":0.5333333,"blue":0.0,"alpha":1.0}}}}]}}"#, rng(1, 7, 1, 14))),
            "textDocument/colorPresentation" if extra => write(&mut out, &format!(r##"{{"jsonrpc":"2.0","id":{id},"result":[{{"label":"#00ff00","textEdit":{{"range":{},"newText":"#00ff00"}}}}]}}"##, rng(1, 7, 1, 14))),
            "shutdown" => write(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":null}}"#)),
            "exit" => return,
            _ => {}
        }
    }
}
