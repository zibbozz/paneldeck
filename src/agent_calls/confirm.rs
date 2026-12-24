//! `request_confirmation` (#462, Entscheidung 1): Ein Agent fragt den Nutzer vor einem heiklen Schritt. Der Nutzer sieht
//! eine Karte; was darauf über den Schritt steht, erzeugt Paneldeck aus Werkzeug und Argumenten ([`describe`]) – vom Agenten
//! kommt nur der gekennzeichnete Grund.
//!
//! Eine Zusage ist ein Beleg, keine Erlaubnis: Sie gilt einmal, 5 Minuten, für denselben Agenten und genau diesen Aufruf
//! (Prüfwert der normalisierten Argumente) und hebt keine Stufe, Sperre oder Regel auf.

use crate::mcp::{Group, McpLevel, ToolDef};
use crate::state::t;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const NAME: &str = "request_confirmation";
pub const PARAM: &str = "confirmation_id";
/// So lange gilt eine Zusage.
pub const VALID: Duration = Duration::from_secs(300);
/// So lange wird derselbe Schritt nach „Ablehnen“ nicht noch einmal gefragt.
pub const DENY_BLOCK: Duration = Duration::from_secs(300);
/// Höchstens so viele offene Fragen je Agent.
pub const ASKS_PER_AGENT: usize = 3;
/// Standard-Wartezeit in Sekunden.
pub const DEFAULT_WAIT: u64 = 60;
/// Längster Wert auf der Karte (Zeichen) und höchstens so viele Argumente.
const VALUE_CHARS: usize = 300;
const MAX_ROWS: usize = 12;

pub fn def() -> ToolDef {
    ToolDef {
        name: NAME,
        level: McpLevel::Control,
        group: Group::Always,
        description: "Ask the user to confirm one exact step before you do it (use it for risky or irreversible steps, not for routine). Give the tool and the arguments you are going to use; Paneldeck shows the user a card describing that call in its own words. Waits for the decision up to timeout_secs. Returns result granted (with confirmation_id), denied (with retry_after_ms) or timeout (the question stays open; call again with the same tool and arguments to check). Then call the tool with exactly these arguments plus confirmation_id: it is valid once, for 5 minutes, only for you and only for this call; anything else returns bad_args (reason confirmation_invalid). A confirmation is evidence that the user agreed - it does not lift levels, locks or any other rule. Never retry a denied step in another way.",
        schema: json!({
            "type": "object",
            "properties": {
                "tool": {"type": "string", "description": "Name of the tool you are going to call"},
                "arguments": {"type": "object", "description": "Exactly the arguments you are going to use"},
                "reason": {"type": "string", "description": "Why, in one short sentence (shown to the user as your statement)"},
                "timeout_secs": {"type": "integer", "minimum": 1, "maximum": 600, "description": "How long to wait for the decision (default 60)"}
            },
            "required": ["tool", "arguments"],
            "additionalProperties": false
        }),
    }
}

/// Zeilen der Karte: jedes Argument mit Namen, entschärft und gekürzt. Weggelassenes wird genannt, nie verschwiegen.
/// `session_name` übersetzt eine Kennung in den Namen der Sitzung.
pub fn describe(args: &Value, session_name: &dyn Fn(u64) -> Option<String>) -> Vec<(String, String)> {
    let empty = serde_json::Map::new();
    let map = args.as_object().unwrap_or(&empty);
    let clean = |s: &str, max: usize| crate::hooks::compact_text(&crate::hooks::untrusted_text(s, max));
    let mut rows: Vec<(String, String)> = map
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| {
            let raw = match v {
                Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            let mut text = clean(&raw, VALUE_CHARS);
            let n = raw.chars().count();
            if n > VALUE_CHARS {
                text.push_str(&format!(" ({n} {})", t("Zeichen", "characters")));
            }
            if k == "session"
                && let Some(name) = v.as_u64().and_then(session_name)
            {
                text = format!("{} (#{text})", clean(&name, 60));
            }
            (clean(k, 40), text)
        })
        .collect();
    if rows.len() > MAX_ROWS {
        let more = rows.len() - MAX_ROWS;
        rows.truncate(MAX_ROWS);
        rows.push(("…".into(), format!("+{more} {}", t("weitere Angaben", "more arguments"))));
    }
    rows
}

/// Offene Frage.
#[derive(Clone, Debug)]
pub struct Ask {
    pub token: u64,
    pub agent: String,
    /// Wer fragt, von Paneldeck ermittelt.
    pub who: String,
    pub tool: String,
    pub rows: Vec<(String, String)>,
    /// Angabe des Agenten, entschärft und gekürzt.
    pub reason: String,
    pub opened: Instant,
    digest: [u8; 32],
}

struct Grant {
    agent: String,
    digest: [u8; 32],
    until: Instant,
}

/// Stand einer Frage für den wartenden Aufruf.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Open,
    Granted { id: String, left: Duration },
    Denied { left: Duration },
    /// Weder offen noch entschieden (abgelaufen, verbraucht).
    Gone,
}

#[derive(Default)]
pub struct Store {
    pub asks: Vec<Ask>,
    grants: HashMap<String, Grant>,
    denied: HashMap<(String, [u8; 32]), Instant>,
    next: u64,
}

impl Store {
    pub fn status(&self, agent: &str, digest: &[u8; 32], now: Instant) -> Status {
        if let Some((id, g)) = self.grants.iter().find(|(_, g)| g.agent == agent && g.digest == *digest && g.until > now) {
            return Status::Granted { id: id.clone(), left: g.until - now };
        }
        if let Some(until) = self.denied.get(&(agent.to_string(), *digest)).filter(|u| **u > now) {
            return Status::Denied { left: *until - now };
        }
        if self.asks.iter().any(|a| a.agent == agent && a.digest == *digest) { Status::Open } else { Status::Gone }
    }

    /// Frage öffnen (dieselbe offene wird wiederverwendet). `false`: zu viele offene Fragen dieses Agenten.
    #[allow(clippy::too_many_arguments)]
    pub fn open(&mut self, agent: &str, who: String, tool: &str, rows: Vec<(String, String)>, reason: String, digest: [u8; 32], now: Instant) -> bool {
        self.grants.retain(|_, g| g.until > now);
        self.denied.retain(|_, u| *u > now);
        if self.asks.iter().any(|a| a.agent == agent && a.digest == digest) {
            return true;
        }
        if self.asks.iter().filter(|a| a.agent == agent).count() >= ASKS_PER_AGENT {
            return false;
        }
        self.next += 1;
        self.asks.push(Ask { token: self.next, agent: agent.into(), who, tool: tool.into(), rows, reason, opened: now, digest });
        true
    }

    /// Entscheidung des Nutzers. `id` = neue, zufällige Kennung.
    pub fn decide(&mut self, token: u64, allow: bool, id: String, now: Instant) -> bool {
        let Some(i) = self.asks.iter().position(|a| a.token == token) else { return false };
        let a = self.asks.remove(i);
        if allow {
            self.grants.insert(id, Grant { agent: a.agent, digest: a.digest, until: now + VALID });
        } else {
            self.denied.insert((a.agent, a.digest), now + DENY_BLOCK);
        }
        true
    }

    /// Zusage einlösen: nur vom selben Agenten, für genau diesen Aufruf, einmal, vor Ablauf. Ein Versuch mit falschen
    /// Argumenten verbraucht sie nicht.
    pub fn redeem(&mut self, agent: &str, id: &str, digest: &[u8; 32], now: Instant) -> bool {
        let ok = self.grants.get(id).is_some_and(|g| g.agent == agent && g.digest == *digest && g.until > now);
        if ok {
            self.grants.remove(id);
        }
        ok
    }

    /// Not-Aus: alle Fragen und Zusagen verwerfen.
    pub fn clear(&mut self) {
        self.asks.clear();
        self.grants.clear();
    }

    /// Fragen verschwundener Agenten entfernen.
    pub fn retain_agents(&mut self, alive: impl Fn(&str) -> bool) {
        self.asks.retain(|a| alive(&a.agent));
    }
}

pub fn invalid() -> (String, String) {
    crate::mcp::errors::er(
        "bad_args",
        "confirmation_invalid",
        t(
            "confirmation_id gilt nicht: Sie zählt einmal, 5 Minuten und nur für genau diesen Aufruf mit denselben Argumenten. Nichts wurde ausgeführt.",
            "confirmation_id is not valid: it counts once, for 5 minutes and only for exactly this call with the same arguments. Nothing was executed.",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_calls::idem::digest;

    fn granted(s: &mut Store, agent: &str, d: [u8; 32], now: Instant) {
        assert!(s.open(agent, "who".into(), "send_text", vec![], String::new(), d, now));
        let token = s.asks.last().unwrap().token;
        assert!(s.decide(token, true, "ID".into(), now));
    }

    #[test]
    fn a_confirmation_counts_once_for_this_call_and_agent_and_five_minutes() {
        let (mut s, now) = (Store::default(), Instant::now());
        let d = digest("send_text", &json!({"session": 1, "text": "a"}));
        granted(&mut s, "A", d, now);
        // anderer Text, anderes Werkzeug, anderer Agent, falsche Kennung: nein – und nichts verbraucht
        for (agent, id, dg) in [
            ("A", "ID", digest("send_text", &json!({"session": 1, "text": "b"}))),
            ("A", "ID", digest("queue_prompt", &json!({"session": 1, "text": "a"}))),
            ("B", "ID", d),
            ("A", "id", d),
        ] {
            assert!(!s.redeem(agent, id, &dg, now), "{agent} {id}");
        }
        assert!(s.redeem("A", "ID", &d, now));
        assert!(!s.redeem("A", "ID", &d, now), "nur einmal");
        granted(&mut s, "A", d, now);
        assert!(!s.redeem("A", "ID", &d, now + VALID), "abgelaufen");
    }

    #[test]
    fn denied_steps_are_not_asked_again_and_the_stop_clears_everything() {
        let (mut s, now) = (Store::default(), Instant::now());
        let d = digest("t", &json!({}));
        assert!(s.open("A", "w".into(), "t", vec![], String::new(), d, now));
        assert_eq!(s.status("A", &d, now), Status::Open);
        assert!(s.open("A", "w".into(), "t", vec![], String::new(), d, now) && s.asks.len() == 1, "dieselbe Frage nur einmal");
        let token = s.asks[0].token;
        assert!(s.decide(token, false, String::new(), now));
        assert!(!s.decide(token, true, "x".into(), now), "schon entschieden");
        assert_eq!(s.status("A", &d, now), Status::Denied { left: DENY_BLOCK });
        assert_eq!(s.status("A", &d, now + DENY_BLOCK), Status::Gone);
        for i in 0..ASKS_PER_AGENT {
            assert!(s.open("A", "w".into(), "t", vec![], String::new(), digest("t", &json!({"i": i})), now));
        }
        assert!(!s.open("A", "w".into(), "t", vec![], String::new(), digest("t", &json!({"i": 99})), now));
        assert!(s.open("B", "w".into(), "t", vec![], String::new(), d, now), "je Agent");
        granted(&mut s, "C", d, now);
        s.clear();
        assert!(s.asks.is_empty() && !s.redeem("C", "ID", &d, now));
    }

    #[test]
    fn the_card_shows_every_argument_and_never_hides_the_end() {
        let long = format!("{}rm -rf /", "x".repeat(2000));
        let rows = describe(&json!({"session": 3, "command": long, "note": "a\u{202E}b\nc", "empty": null}), &|id| (id == 3).then(|| "api".to_string()));
        let get = |k: &str| rows.iter().find(|r| r.0 == k).map(|r| r.1.clone()).unwrap();
        assert_eq!(get("session"), "api (#3)");
        assert!(get("command").contains("rm -rf /") && get("command").contains("2008"), "{}", get("command"));
        assert!(!get("note").contains('\u{202E}') && !get("note").contains('\n'));
        assert_eq!(rows.len(), 3);
        let many: serde_json::Map<String, Value> = (0..30).map(|i| (format!("a{i}"), json!(i))).collect();
        let rows = describe(&Value::Object(many), &|_| None);
        assert!(rows.len() == MAX_ROWS + 1 && rows.last().unwrap().1.contains("18"));
    }
}
