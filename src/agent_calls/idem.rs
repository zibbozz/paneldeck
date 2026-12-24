//! `idempotency_key` (#462, Entscheidung 4): derselbe Schlüssel mit denselben Argumenten führt eine Änderung nur einmal aus.
//! Nur im Speicher, je Agent, 10 Minuten, höchstens 1000 Einträge. Gemerkt werden ein Prüfwert der Argumente und die
//! Antwort, große Antworten nur als „ausgelassen“ – nie die Argumente selbst.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const PARAM: &str = "idempotency_key";
pub const MAX_KEY: usize = 64;
pub const KEEP: Duration = Duration::from_secs(600);
pub const MAX_ENTRIES: usize = 1000;
/// Größere Antworten werden nicht aufgehoben.
pub const MAX_RESULT: usize = 64 * 1024;

type R = Result<Value, (String, String)>;

/// Argumente in fester Reihenfolge als Text (Prüfwert, Bestätigungen).
pub fn canonical(v: &Value) -> String {
    fn go(v: &Value, out: &mut String) {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                out.push('{');
                for k in keys {
                    out.push_str(&Value::String(k.clone()).to_string());
                    out.push(':');
                    go(&m[k], out);
                    out.push(',');
                }
                out.push('}');
            }
            Value::Array(a) => {
                out.push('[');
                for x in a {
                    go(x, out);
                    out.push(',');
                }
                out.push(']');
            }
            _ => out.push_str(&v.to_string()),
        }
    }
    let mut s = String::new();
    go(v, &mut s);
    s
}

/// Prüfwert eines Aufrufs (Werkzeug und normalisierte Argumente ohne Umschlag).
pub fn digest(tool: &str, args: &Value) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(tool.as_bytes());
    h.update([0]);
    h.update(canonical(args).as_bytes());
    h.finalize().into()
}

/// Schlüssel aus den Argumenten prüfen.
pub fn key_of(v: &Value) -> Result<Option<String>, (String, String)> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) if !s.trim().is_empty() && s.chars().count() <= MAX_KEY && !s.chars().any(char::is_control) => Ok(Some(s.trim().to_string())),
        _ => Err(("bad_args".into(), crate::state::t("idempotency_key: Text mit 1 bis 64 Zeichen", "idempotency_key: a string of 1 to 64 characters").into())),
    }
}

enum State {
    Running,
    Done(R),
}

struct Entry {
    digest: [u8; 32],
    at: Instant,
    state: State,
}

#[derive(Default)]
pub struct Store {
    map: HashMap<(String, String), Entry>,
}

/// Was mit dem Aufruf geschieht.
#[derive(Debug, PartialEq)]
pub enum Begin {
    /// Ausführen, danach [`Store::finish`].
    Run,
    /// Alte Antwort.
    Replay(R),
    /// Derselbe Aufruf läuft noch.
    Busy,
    /// Schlüssel schon mit anderen Argumenten benutzt.
    Mismatch,
}

impl Store {
    pub fn begin(&mut self, agent: &str, key: &str, digest: [u8; 32], now: Instant) -> Begin {
        self.map.retain(|_, e| now.saturating_duration_since(e.at) < KEEP);
        let k = (agent.to_string(), key.to_string());
        if let Some(e) = self.map.get(&k) {
            return match &e.state {
                _ if e.digest != digest => Begin::Mismatch,
                State::Running => Begin::Busy,
                State::Done(r) => Begin::Replay(replayed(r.clone())),
            };
        }
        if self.map.len() >= MAX_ENTRIES {
            // Der älteste fertige Eintrag weicht; laufende bleiben.
            if let Some(old) = self.map.iter().filter(|(_, e)| matches!(e.state, State::Done(_))).min_by_key(|(_, e)| e.at).map(|(k, _)| k.clone()) {
                self.map.remove(&old);
            }
        }
        self.map.insert(k, Entry { digest, at: now, state: State::Running });
        Begin::Run
    }

    /// Ergebnis merken. Ein Fehler, nach dem sicher nichts geändert ist, gibt den Schlüssel wieder frei; bei unklarer
    /// Wirkung (`timeout`, `cancelled`, `internal`, `io`) bleibt er belegt, damit nichts doppelt läuft.
    pub fn finish(&mut self, agent: &str, key: &str, r: &R, now: Instant) {
        let k = (agent.to_string(), key.to_string());
        let unclear = |c: &str| ["timeout", "cancelled", "internal", "io"].contains(&c);
        let keep = match r {
            Ok(v) if v.to_string().len() > MAX_RESULT => Ok(json!({"result_omitted": true, "note": crate::state::t("Der Aufruf war erfolgreich; seine Antwort war zu groß zum Aufheben.", "The call succeeded; its response was too large to keep.")})),
            Err((c, _)) if !unclear(c) => {
                self.map.remove(&k);
                return;
            }
            r => r.clone(),
        };
        if let Some(e) = self.map.get_mut(&k) {
            e.state = State::Done(keep);
            e.at = now;
        }
    }
}

fn replayed(r: R) -> R {
    r.map(|mut v| {
        if let Some(o) = v.as_object_mut() {
            o.insert("replayed".into(), json!(true));
            v
        } else {
            json!({"result": v, "replayed": true})
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeated_call_runs_once_and_replays_the_answer() {
        let (mut s, now) = (Store::default(), Instant::now());
        let d = digest("create_ticket", &json!({"b": 1, "a": [1, 2]}));
        assert_eq!(d, digest("create_ticket", &json!({"a": [1, 2], "b": 1})), "Reihenfolge der Felder egal");
        assert_eq!(s.begin("A", "k", d, now), Begin::Run);
        assert_eq!(s.begin("A", "k", d, now), Begin::Busy);
        s.finish("A", "k", &Ok(json!({"ticket": "PAN-1"})), now);
        assert_eq!(s.begin("A", "k", d, now), Begin::Replay(Ok(json!({"ticket": "PAN-1", "replayed": true}))));
        assert_eq!(s.begin("A", "k", digest("create_ticket", &json!({"a": [2, 1], "b": 1})), now), Begin::Mismatch);
        assert_eq!(s.begin("A", "k", digest("update_ticket", &json!({"b": 1, "a": [1, 2]})), now), Begin::Mismatch, "anderes Werkzeug");
        // anderer Agent, andere Welt
        assert_eq!(s.begin("B", "k", d, now), Begin::Run);
        assert_eq!(s.begin("A", "k", d, now + KEEP), Begin::Run, "abgelaufen");
    }

    #[test]
    fn errors_free_the_key_unless_the_effect_is_unclear() {
        let (mut s, now) = (Store::default(), Instant::now());
        let d = digest("t", &json!({}));
        for (code, again) in [("bad_args", true), ("forbidden", true), ("timeout", false), ("cancelled", false), ("internal", false)] {
            assert_eq!(s.begin("A", code, d, now), Begin::Run);
            s.finish("A", code, &Err((code.into(), "m".into())), now);
            assert_eq!(s.begin("A", code, d, now) == Begin::Run, again, "{code}");
        }
    }

    #[test]
    fn size_and_number_are_limited() {
        let (mut s, now) = (Store::default(), Instant::now());
        let d = digest("t", &json!({}));
        for i in 0..MAX_ENTRIES + 5 {
            assert_eq!(s.begin("A", &i.to_string(), d, now + Duration::from_millis(i as u64)), Begin::Run);
            s.finish("A", &i.to_string(), &Ok(json!({"i": i})), now + Duration::from_millis(i as u64));
        }
        assert_eq!(s.map.len(), MAX_ENTRIES);
        s.begin("A", "big", d, now);
        s.finish("A", "big", &Ok(json!({"text": "x".repeat(MAX_RESULT)})), now);
        assert!(matches!(s.begin("A", "big", d, now), Begin::Replay(Ok(v)) if v["result_omitted"] == true && v.get("text").is_none()));
        assert!(key_of(&json!("x".repeat(65))).is_err() && key_of(&json!(5)).is_err() && key_of(&json!(" ")).is_err());
        assert_eq!(key_of(&json!(" a ")), Ok(Some("a".into())));
    }
}
