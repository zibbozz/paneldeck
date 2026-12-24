//! Transkript einer Claude-Sitzung für Agenten lesen (`read_claude_transcript`, #461, 3.14.0). Kein egui.
//!
//! * Der Pfad kommt nur aus der Sitzung (`SessionMeta::transcript`, von den Hooks gemeldet), nie vom Aufrufer.
//! * Gelesen wird höchstens [`MAX_REGION`] je Aufruf, die Antwort bleibt unter [`MAX_CHARS`] Zeichen Text.
//! * Nachrichten als Text; Werkzeug-Aufrufe nur mit Name und Kurzfassung ihrer Eingabe; Werkzeug-Ergebnisse nur auf
//!   Wunsch und gekürzt; „Thinking“, Verwaltungszeilen und Unter-Agenten nie.
//! * Der Inhalt ist nicht vertrauenswürdig (Antwort des Werkzeugs sagt das).

use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Höchstens so viele Bytes der Datei je Aufruf.
pub const MAX_REGION: u64 = 4 * 1024 * 1024;
/// Höchstens so viele Zeichen Text in einer Antwort.
pub const MAX_CHARS: usize = 60_000;
/// Höchstens so viele Zeichen je Nachricht.
const MSG_CHARS: usize = 8_000;
/// Kurzfassung der Eingabe eines Werkzeugs.
const TOOL_CHARS: usize = 160;
/// Gekürztes Ergebnis eines Werkzeugs.
const RESULT_CHARS: usize = 1_000;
/// Nachrichten je Antwort.
pub const LIMIT_DEFAULT: usize = 20;
pub const LIMIT_MAX: usize = 100;

/// Stelle im Transkript: `Newer` liest ab dem Byte vorwärts, `Older` rückwärts bis dorthin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    /// Die neuesten Nachrichten.
    End,
    Newer(u64),
    Older(u64),
}

/// Kennung der Datei im Cursor (ein Cursor gilt nur für die Konversation, aus der er stammt).
fn file_key(path: &str) -> String {
    use crate::app::update::sha256;
    sha256::hex(&sha256::digest(path.as_bytes()))[..8].to_string()
}

pub fn cursor(path: &str, at: At) -> Option<String> {
    let (d, n) = match at {
        At::End => return None,
        At::Newer(n) => ('n', n),
        At::Older(n) => ('o', n),
    };
    Some(format!("pt1.{}.{d}{n:x}", file_key(path)))
}

/// Cursor lesen: `Ok(None)` = gehört zu einer anderen Konversation (veraltet), `Err` = unlesbar.
pub fn parse_cursor(path: &str, c: &str) -> Result<Option<At>, ()> {
    let mut parts = c.split('.');
    let (Some("pt1"), Some(key), Some(pos), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return Err(()) };
    let n = pos.get(1..).filter(|h| !h.is_empty() && h.len() <= 15).and_then(|h| u64::from_str_radix(h, 16).ok()).ok_or(())?;
    let at = match pos.as_bytes()[0] {
        b'n' => At::Newer(n),
        b'o' => At::Older(n),
        _ => return Err(()),
    };
    Ok((key == file_key(path)).then_some(at))
}

/// Text aus dem Transkript: ohne Steuer- und täuschende Zeichen (Zeilen bleiben), gekürzt. `true` = gekürzt.
fn clean(s: &str, max: usize) -> (String, bool) {
    let cut = s.trim().chars().count() > max;
    (crate::hooks::untrusted_text(s, max), cut)
}

/// Kurzfassung der Eingabe eines Werkzeugs: das eine Feld, das sagt, worum es geht.
fn tool_summary(input: &Value) -> String {
    let field = ["command", "file_path", "notebook_path", "path", "pattern", "query", "url", "skill", "description", "prompt"].iter().find_map(|k| input[*k].as_str());
    crate::hooks::compact_text(&crate::hooks::untrusted_text(field.unwrap_or(""), TOOL_CHARS))
}

fn result_text(b: &Value) -> String {
    match &b["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|x| x["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// Eine Zeile des Transkripts als Nachricht; `None` = nichts für den Leser.
fn message_of(v: &Value, results: bool) -> Option<Value> {
    if v["isSidechain"].as_bool() == Some(true) || v["isMeta"].as_bool() == Some(true) {
        return None;
    }
    let role = v["type"].as_str().filter(|t| matches!(*t, "user" | "assistant"))?;
    let content = &v["message"]["content"];
    let (mut text, mut tools, mut outs) = (String::new(), Vec::new(), Vec::new());
    let mut add = |t: &str| {
        if !t.trim().is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(t);
        }
    };
    match content {
        Value::String(s) => add(s),
        Value::Array(a) => {
            for b in a {
                match b["type"].as_str() {
                    Some("text") => add(b["text"].as_str().unwrap_or("")),
                    Some("tool_use") => tools.push(json!({"name": clean(b["name"].as_str().unwrap_or(""), 80).0, "summary": tool_summary(&b["input"])})),
                    Some("tool_result") if results => {
                        let (t, cut) = clean(&result_text(b), RESULT_CHARS);
                        outs.push(json!({"text": t, "truncated": cut, "error": b["is_error"].as_bool() == Some(true)}));
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    // Lokale Befehle (`/cost`, `!ls`) sind keine Nachrichten.
    if role == "user" && ["<local-command-", "<command-name>", "<command-message>", "<bash-input>", "<bash-stdout>", "<bash-stderr>"].iter().any(|p| text.trim_start().starts_with(p)) {
        return None;
    }
    if text.trim().is_empty() && tools.is_empty() && outs.is_empty() {
        return None;
    }
    let (text, cut) = clean(&text, MSG_CHARS);
    let mut m = json!({"role": role, "at": v["timestamp"].as_str().map(|t| t.chars().take(40).collect::<String>()), "text": text, "truncated": cut});
    if !tools.is_empty() {
        m["tools"] = json!(tools);
    }
    if !outs.is_empty() {
        m["results"] = json!(outs);
    }
    Some(m)
}

fn weight(m: &Value) -> usize {
    m.to_string().chars().count()
}

/// Ergebnis eines Lesevorgangs: Nachrichten (älteste zuerst) und die Stellen davor und danach.
#[derive(Debug)]
pub struct Page {
    pub messages: Vec<Value>,
    /// Hier geht es mit neueren Nachrichten weiter.
    pub newer: u64,
    /// Hier geht es mit älteren weiter; `None` = Anfang der Datei.
    pub older: Option<u64>,
    /// In dieser Richtung gibt es noch mehr.
    pub more: bool,
}

/// Liest höchstens `limit` Nachrichten. Nur vollständige Zeilen zählen (die letzte wird vielleicht gerade geschrieben).
pub fn read(path: &Path, at: At, limit: usize, results: bool) -> std::io::Result<Page> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let (start, end) = match at {
        At::End => (len.saturating_sub(MAX_REGION), len),
        At::Newer(n) => (n.min(len), n.min(len).saturating_add(MAX_REGION).min(len)),
        At::Older(n) => (n.min(len).saturating_sub(MAX_REGION), n.min(len)),
    };
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(end - start).read_to_end(&mut buf)?;
    let forward = matches!(at, At::Newer(_));
    // Zeilen mit ihrer Stelle; rückwärts beginnt der Bereich meist mitten in einer Zeile – die fällt weg.
    let mut lines: Vec<(u64, u64, &[u8])> = Vec::new();
    let mut pos = 0usize;
    if !forward && start > 0 {
        pos = buf.iter().position(|b| *b == b'\n').map_or(buf.len(), |i| i + 1);
    }
    let first = start + pos as u64;
    while let Some(i) = buf[pos..].iter().position(|b| *b == b'\n') {
        lines.push((start + pos as u64, start + (pos + i + 1) as u64, &buf[pos..pos + i]));
        pos += i + 1;
    }
    let done = start + pos as u64;
    let parse = |l: &[u8]| serde_json::from_slice::<Value>(l).ok().and_then(|v| message_of(&v, results));
    let (mut messages, mut chars) = (Vec::new(), 0usize);
    let limit = limit.clamp(1, LIMIT_MAX);
    if forward {
        let mut newer = done;
        let mut stopped = false;
        for (from, _, l) in &lines {
            let Some(m) = parse(l) else { continue };
            let w = weight(&m);
            if messages.len() == limit || (!messages.is_empty() && chars + w > MAX_CHARS) {
                newer = *from;
                stopped = true;
                break;
            }
            chars += w;
            messages.push(m);
        }
        // Eine einzige Zeile, die nicht in den Bereich passt: überspringen, sonst käme der Leser nie weiter.
        if lines.is_empty() && end < len {
            newer = end;
        }
        return Ok(Page { messages, newer, older: (start > 0).then_some(start), more: stopped || end < len });
    }
    let mut older = first;
    let mut stopped = false;
    for (_, to, l) in lines.iter().rev() {
        let Some(m) = parse(l) else { continue };
        let w = weight(&m);
        if messages.len() == limit || (!messages.is_empty() && chars + w > MAX_CHARS) {
            older = *to;
            stopped = true;
            break;
        }
        chars += w;
        messages.push(m);
    }
    messages.reverse();
    if lines.is_empty() && start > 0 {
        older = start;
    }
    let older = (stopped || start > 0).then_some(older).filter(|o| *o > 0);
    Ok(Page { messages, newer: if lines.is_empty() && at != At::End { end } else { done }, more: older.is_some(), older })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(tag: &str, lines: &[Value]) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("pd-transcript-{}-{tag}.jsonl", std::process::id()));
        std::fs::write(&p, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        p
    }

    fn user(t: &str) -> Value {
        json!({"type": "user", "timestamp": "2026-12-24T09:00:00Z", "message": {"content": t}})
    }

    fn texts(p: &Page) -> Vec<&str> {
        p.messages.iter().map(|m| m["text"].as_str().unwrap()).collect()
    }

    #[test]
    fn messages_show_text_and_short_tool_calls_only() {
        let long = "x".repeat(5000);
        let p = file(
            "kinds",
            &[
                user("hello"),
                json!({"type": "user", "isMeta": true, "message": {"content": "meta"}}),
                json!({"type": "assistant", "isSidechain": true, "message": {"content": "sub"}}),
                json!({"type": "assistant", "message": {"content": [{"type": "thinking", "thinking": "secret thought"}, {"type": "text", "text": "ok\u{1b}[31m"}, {"type": "tool_use", "name": "Bash", "input": {"command": format!("echo {long}"), "env": "TOKEN"}}]}}),
                json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": long.clone(), "is_error": true}]}}),
                user("<command-name>/cost</command-name>"),
                json!({"type": "summary", "summary": "s"}),
            ],
        );
        let r = read(&p, At::End, 20, false).unwrap();
        assert_eq!(r.messages.len(), 2, "{:?}", r.messages);
        let all = json!(r.messages).to_string();
        assert!(!all.contains("secret thought") && !all.contains("TOKEN") && !all.contains("\\u001b"), "{all}");
        assert!(r.messages[1]["tools"][0]["summary"].as_str().unwrap().chars().count() <= TOOL_CHARS + 1);
        assert!(r.older.is_none() && !r.more);
        let r = read(&p, At::End, 20, true).unwrap();
        assert_eq!(r.messages.len(), 3);
        assert_eq!((r.messages[2]["results"][0]["truncated"].as_bool(), r.messages[2]["results"][0]["error"].as_bool()), (Some(true), Some(true)));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn paging_reads_every_message_exactly_once_in_both_directions() {
        let lines: Vec<Value> = (0..25).map(|i| user(&format!("m{i}"))).collect();
        let p = file("pages", &lines);
        let want: Vec<String> = (0..25).map(|i| format!("m{i}")).collect();
        let (mut got, mut at) = (Vec::new(), At::Newer(0));
        loop {
            let r = read(&p, at, 10, false).unwrap();
            got.extend(texts(&r).iter().map(|s| s.to_string()));
            at = At::Newer(r.newer);
            if !r.more {
                break;
            }
        }
        assert_eq!(got, want);
        let r = read(&p, at, 10, false).unwrap();
        assert!(r.messages.is_empty() && !r.more, "nichts Neues");
        let (mut got, mut at) = (Vec::new(), At::End);
        loop {
            let r = read(&p, at, 10, false).unwrap();
            let mut page: Vec<String> = texts(&r).iter().map(|s| s.to_string()).collect();
            page.extend(got);
            got = page;
            match r.older {
                Some(o) => at = At::Older(o),
                None => break,
            }
        }
        assert_eq!(got, want);
        // Eine halb geschriebene Zeile zählt erst, wenn sie fertig ist.
        let full = std::fs::metadata(&p).unwrap().len();
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        let next = user("late").to_string();
        f.write_all(&next.as_bytes()[..10]).unwrap();
        let r = read(&p, At::Newer(full), 10, false).unwrap();
        assert!(r.messages.is_empty() && r.newer == full);
        f.write_all(&next.as_bytes()[10..]).unwrap();
        f.write_all(b"\n").unwrap();
        assert_eq!(texts(&read(&p, At::Newer(full), 10, false).unwrap()), ["late"]);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn the_answer_stays_bounded() {
        let lines: Vec<Value> = (0..60).map(|i| user(&format!("{i} {}", "y".repeat(20_000)))).collect();
        let p = file("bounded", &lines);
        let r = read(&p, At::End, LIMIT_MAX, false).unwrap();
        assert!(json!(r.messages).to_string().chars().count() <= MAX_CHARS + 1000);
        assert!(r.more && r.older.is_some());
        assert!(r.messages.last().unwrap()["text"].as_str().unwrap().starts_with("59 "), "die neueste zuerst gewählt");
        assert_eq!(r.messages[0]["truncated"], true);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn a_cursor_belongs_to_one_conversation() {
        for at in [At::Newer(0), At::Newer(4711), At::Older(255)] {
            let c = cursor("C:/a.jsonl", at).unwrap();
            assert_eq!(parse_cursor("C:/a.jsonl", &c), Ok(Some(at)));
            assert_eq!(parse_cursor("C:/b.jsonl", &c), Ok(None));
            assert!(!c.contains("a.jsonl"), "verrät keinen Pfad");
        }
        for bad in ["", "pt1", "pt1.x.", "pt1.aaaaaaaa.z1", "pt1.aaaaaaaa.nzz", "pt1.aaaaaaaa.n1.2", "pe1.aaaaaaaa.n1"] {
            assert_eq!(parse_cursor("C:/a.jsonl", bad), Err(()), "{bad}");
        }
    }
}
