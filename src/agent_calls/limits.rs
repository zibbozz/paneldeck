//! Not-Aus und Grenzen je Agent (#462, Entscheidung 2).
//!
//! * **Not-Aus** ([`stopped`]): solange er an ist, lehnt Paneldeck jeden schreibenden Aufruf ab (`forbidden`/
//!   `emergency_stop`) – von Agenten über MCP und von Chats. Lesen bleibt. Nur der Nutzer schaltet ihn ein und aus; er
//!   steht in `settings.json` und übersteht deshalb einen Neustart.
//! * **Grenzen**: Schreibende Aufrufe je Minute und neue Sitzungen je Stunde, je Agent, gleitendes Fenster. Standard aus (0).

use crate::mcp::McpLevel;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Stand des Not-Aus für alle Threads (die Oberfläche schreibt ihn aus den Einstellungen).
static STOPPED: AtomicBool = AtomicBool::new(false);

pub fn set_stopped(on: bool) {
    STOPPED.store(on, Ordering::SeqCst);
}

pub fn stopped() -> bool {
    STOPPED.load(Ordering::SeqCst)
}

/// Ändert dieser Aufruf etwas (oder fragt er den Nutzer etwas)? Eine Vorschau (`dry_run`) gilt auch als schreibend. `level` = Stufe des Aufrufs
/// (`mcp::call_level`); unbekannt = schreibend.
pub fn writes(level: Option<McpLevel>) -> bool {
    level.is_none_or(|l| l >= McpLevel::Control)
}

/// Fehler des Not-Aus.
pub fn stop_error() -> (String, String) {
    crate::mcp::errors::er(
        "forbidden",
        "emergency_stop",
        crate::state::t(
            "Der Nutzer hat alle Agenten angehalten (Not-Aus): nur Lesen geht. Nur er hebt es auf – beende deine Arbeit und sag es ihm.",
            "The user stopped all agents (emergency stop): only reading works. Only the user releases it – stop working and tell them.",
        ),
    )
}

/// Prüfung eines Werkzeugaufrufs gegen den Not-Aus (rein).
pub fn check_stop(on: bool, level: Option<McpLevel>) -> Result<(), (String, String)> {
    if on && writes(level) { Err(stop_error()) } else { Ok(()) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Schreibende Aufrufe je Minute (0 = keine Grenze).
    pub writes_per_min: u32,
    /// Neue Sitzungen je Stunde (0 = keine Grenze).
    pub sessions_per_hour: u32,
}

#[derive(Default)]
pub struct Meter {
    writes: HashMap<String, VecDeque<Instant>>,
    sessions: HashMap<String, VecDeque<Instant>>,
}

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

/// Wie lange noch, bis wieder Platz ist; `None` = Platz.
fn blocked(q: Option<&VecDeque<Instant>>, max: u32, span: Duration, now: Instant) -> Option<Duration> {
    if max == 0 {
        return None;
    }
    let q = q?;
    let live: Vec<&Instant> = q.iter().filter(|t| now.saturating_duration_since(**t) < span).collect();
    // Der Aufruf passt, sobald höchstens `max - 1` übrig sind.
    let i = live.len().checked_sub(max as usize)?;
    Some(span - now.saturating_duration_since(*live[i]))
}

impl Meter {
    /// Einen schreibenden Aufruf zählen; `Err` = Grenze erreicht (nichts gezählt), mit der Wartezeit.
    pub fn take(&mut self, agent: &str, new_session: bool, l: Limits, now: Instant) -> Result<(), Duration> {
        let w = blocked(self.writes.get(agent), l.writes_per_min, MINUTE, now);
        let s = if new_session { blocked(self.sessions.get(agent), l.sessions_per_hour, HOUR, now) } else { None };
        if let Some(d) = w.max(s) {
            return Err(d);
        }
        let push = |m: &mut HashMap<String, VecDeque<Instant>>, span: Duration| {
            m.retain(|_, q| {
                q.retain(|t| now.saturating_duration_since(*t) < span);
                !q.is_empty()
            });
            m.entry(agent.to_string()).or_default().push_back(now);
        };
        if l.writes_per_min > 0 {
            push(&mut self.writes, MINUTE);
        }
        if new_session && l.sessions_per_hour > 0 {
            push(&mut self.sessions, HOUR);
        }
        Ok(())
    }
}

/// Legt dieser Aufruf eine Sitzung an?
pub fn creates_session(tool: &str) -> bool {
    matches!(tool, "create_session")
}

/// Fehler einer erreichten Grenze.
pub fn limit_error(wait: Duration) -> (String, String) {
    let ms = (wait.as_millis() as u64).max(1);
    let (code, msg) = crate::mcp::errors::er(
        "busy",
        "rate_limited",
        crate::state::t("Grenze für Agenten erreicht (Einstellungen → Agenten → Zugriff). Warte, dann noch einmal.", "Agent limit reached (Settings → Agents → Access). Wait, then try again."),
    );
    (code, crate::mcp::with_details(&msg, &serde_json::json!({"retry_after_ms": ms})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stop_blocks_everything_that_writes_and_nothing_that_reads() {
        for (l, blocked) in [(Some(McpLevel::Read), false), (Some(McpLevel::Control), true), (Some(McpLevel::Manage), true), (None, true)] {
            assert_eq!(check_stop(true, l).is_err(), blocked, "{l:?}");
            assert!(check_stop(false, l).is_ok());
        }
        let (code, msg) = stop_error();
        assert_eq!((code.as_str(), crate::mcp::errors::fields(&code, &msg, crate::state::Lang::En).reason.as_str()), ("forbidden", "emergency_stop"));
        // jedes Werkzeug der Schnittstelle ist eingeteilt; Beispiele beider Seiten
        for d in crate::mcp::tools() {
            assert_eq!(check_stop(true, Some(d.level)).is_err(), d.level >= McpLevel::Control, "{}", d.name);
        }
        for t in ["send_text", "run_command", "create_ticket", "request_ownership", "save_layout", "find_replace"] {
            assert!(check_stop(true, crate::mcp::tool_level(t)).is_err(), "{t}");
        }
    }

    #[test]
    fn limits_slide_per_agent() {
        let (mut m, t0) = (Meter::default(), Instant::now());
        let l = Limits { writes_per_min: 2, sessions_per_hour: 1 };
        assert!(m.take("A", false, l, t0).is_ok());
        assert!(m.take("A", false, l, t0 + Duration::from_secs(10)).is_ok());
        assert_eq!(m.take("A", false, l, t0 + Duration::from_secs(20)), Err(Duration::from_secs(40)));
        assert!(m.take("B", false, l, t0 + Duration::from_secs(20)).is_ok(), "je Agent");
        assert!(m.take("A", false, l, t0 + Duration::from_secs(60)).is_ok());
        assert!(m.take("C", true, l, t0).is_ok());
        assert_eq!(m.take("C", true, l, t0 + Duration::from_secs(600)), Err(Duration::from_secs(3000)));
        // eine Ablehnung zählt nicht mit
        assert!(m.take("C", false, l, t0 + Duration::from_secs(600)).is_ok());
        assert!(m.take("C", false, l, t0 + Duration::from_secs(600)).is_ok());
        let off = Limits { writes_per_min: 0, sessions_per_hour: 0 };
        for _ in 0..50 {
            assert!(m.take("D", true, off, t0).is_ok());
        }
    }
}
