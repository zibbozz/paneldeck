//! Neustart von Paneldeck aus Sicht der Agenten (#461, 3.14.0): `restore_report` und `ack_restart`.
//!
//! Beim ersten Bild wird festgehalten, was zurückkam (Prompts in der Warteschlange, Besitz). Der Bericht nennt nur
//! Kennungen, Zustände und Zahlen, nie Terminaltext; was der Agent nicht sehen darf, fehlt.

use super::*;
use crate::state::{AgentOwner, BootRef};

/// Stand einer wiederhergestellten Sitzung beim Start.
#[derive(Clone, Debug, PartialEq)]
struct Came {
    queue_len: usize,
    ownership_kept: bool,
}

#[derive(Default)]
pub(in crate::app) struct Restart {
    /// Voriger Start laut `state.json` (`None` = erster Start oder Stand vor 3.14.0).
    prev: Option<BootRef>,
    /// Besitzer laut `state.json` (nur Sitzungen mit eigenem Eintrag).
    saved: HashMap<u64, AgentOwner>,
    came: HashMap<u64, Came>,
    noted: bool,
    /// Agenten, die den Neustart mit `ack_restart` als gesehen gemeldet haben.
    acked: HashSet<owner::AgentId>,
}

impl McpState {
    /// Beim Laden von `state.json`: voriger Start und gespeicherte Besitzer.
    pub(in crate::app) fn note_start(&mut self, prev: Option<BootRef>, owners: &[(u64, Option<AgentOwner>, Option<String>)]) {
        self.restart.prev = prev.filter(BootRef::valid);
        self.restart.saved = owners.iter().filter_map(|(id, o, _)| o.clone().map(|o| (*id, o))).collect();
    }
}

/// `claude` im Bericht.
fn claude_word(how: Option<&str>) -> &'static str {
    match how {
        Some("claude_resumed") => "resumed",
        Some("claude_new") => "new",
        _ => "none",
    }
}

/// Was ein Neustart immer verliert (Kennung und Erklärung).
fn lost() -> Vec<Value> {
    let v = [
        ("running_commands", tr("Programme und Befehle, die in Terminals liefen, sind beendet.", "Programs and commands that ran in terminals have ended.")),
        ("process_runs", tr("Prozesse der Prozessliste sind beendet; nur Einträge mit Autostart laufen neu.", "Processes of the process list have ended; only entries with autostart run again.")),
        ("waiting_calls", tr("Wartende Aufrufe wurden abgebrochen.", "Waiting calls were aborted.")),
        ("cursors", tr("Cursor aus früheren Antworten gelten nicht mehr (stale_cursor).", "Cursors of earlier answers are no longer valid (stale_cursor).")),
        ("queue_ids", tr("queue_id früherer Prompts gelten nicht mehr; die Prompts selbst bleiben in der Warteschlange.", "queue_id values of earlier prompts are no longer valid; the prompts themselves stay in the queue.")),
        ("questions", tr("Offene Fragen an den Nutzer (request_ownership, ask_user) sind weg.", "Open questions to the user (request_ownership, ask_user) are gone.")),
        ("events", tr("Ereignisse von get_events beginnen neu.", "Events of get_events start anew.")),
    ];
    v.into_iter().map(|(k, t)| json!({"what": k, "note": t})).collect()
}

impl App {
    /// Erstes Bild: festhalten, was zurückkam (nach dem Aufräumen des Besitzes in `mcp_owner_sweep`).
    pub(super) fn restart_tick(&mut self) {
        if self.mcp.restart.noted {
            return;
        }
        self.mcp.restart.noted = true;
        let came = self
            .entries
            .iter()
            .filter(|(_, e)| e.restored.is_some())
            .map(|(id, e)| {
                let kept = self.mcp.restart.saved.get(id).is_none_or(|o| *o == self.mcp_owner(*id));
                (*id, Came { queue_len: e.meta.queue.len(), ownership_kept: kept })
            })
            .collect();
        self.mcp.restart.came = came;
    }

    /// `restore_report`.
    pub(super) fn mcp_restore_report(&self, caller: Option<u64>, how: &str) -> Value {
        let boot = mcp::hub_boot();
        let r = &self.mcp.restart;
        let visible = self.visible_sessions(caller, how);
        let sessions: Vec<Value> = self
            .entries
            .iter()
            .filter(|(id, e)| visible.contains(id) && e.restored.is_some())
            .map(|(id, e)| {
                let as_ = e.restored.map(|x| x.how.as_str());
                let c = r.came.get(id);
                json!({
                    "session": id,
                    "handle": self.mcp.own.handle(*id),
                    "restored": as_ != Some("not_started"),
                    "restored_as": as_,
                    "claude": claude_word(as_),
                    "queue_len": c.map(|c| c.queue_len),
                    "ownership_kept": c.map(|c| c.ownership_kept),
                    "owner": self.owner_label(*id, &visible),
                    "you_own": self.mcp_owns(*id, caller),
                    "status": status_str(e),
                })
            })
            .collect();
        let (m, who) = self.access_for(caller, how);
        let processes: Vec<Value> = self
            .procs
            .defs
            .iter()
            .filter(|d| self.process_level(&m, who, d.project) >= McpLevel::Read)
            .map(|d| json!({"process": d.id, "status": self.procs.run_state(d.id).0, "autostart": d.autostart.as_str()}))
            .collect();
        let acknowledged = self.mcp.own.cur_agent.as_ref().is_some_and(|a| r.acked.contains(a));
        json!({
            "boot_id": boot.id,
            "boot_time": boot.time,
            "previous_boot": r.prev.as_ref().map(|p| json!({"boot_id": p.id, "boot_time": p.time})),
            "acknowledged": acknowledged,
            "sessions": sessions,
            "processes": processes,
            "lost": if r.prev.is_some() || !r.came.is_empty() { lost() } else { Vec::new() },
        })
    }

    /// `ack_restart`: den Neustart für diesen Agenten als gesehen merken und den Bericht liefern. Ein Agent ohne
    /// erkennbare Identität bekommt den Bericht mit `acknowledged: false`.
    pub(super) fn mcp_ack_restart(&mut self, caller: Option<u64>, how: &str) -> Value {
        if let Some(a) = self.mcp.own.cur_agent.clone() {
            self.mcp.restart.acked.insert(a);
        }
        self.mcp_restore_report(caller, how)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_is_reported_in_three_words() {
        assert_eq!(claude_word(Some("claude_resumed")), "resumed");
        assert_eq!(claude_word(Some("claude_new")), "new");
        for x in [None, Some("shell"), Some("chat"), Some("startup_command"), Some("not_started")] {
            assert_eq!(claude_word(x), "none");
        }
    }

    #[test]
    fn the_lost_list_names_codes() {
        let codes: Vec<String> = lost().iter().map(|v| v["what"].as_str().unwrap().to_string()).collect();
        for c in ["running_commands", "cursors", "queue_ids", "questions"] {
            assert!(codes.contains(&c.to_string()), "{c}");
        }
    }

    #[test]
    fn the_previous_start_is_optional_in_state_json() {
        let s: crate::state::SavedState = serde_json::from_str("{}").unwrap();
        assert!(s.last_boot.is_none());
        assert!(serde_json::to_value(&s).unwrap().get("last_boot").is_none(), "fehlt, solange es keinen gibt");
        let s: crate::state::SavedState = serde_json::from_str(r#"{"last_boot":{"id":"0123abcd","time":"2026-12-24T09:00:00.000+01:00"}}"#).unwrap();
        assert_eq!(s.last_boot.as_ref().map(|b| b.id.as_str()), Some("0123abcd"));
        // Falscher Typ: wie fehlend, der Rest der Datei lädt.
        let s: crate::state::SavedState = serde_json::from_str(r#"{"last_boot":7,"next_id":5}"#).unwrap();
        assert!(s.last_boot.is_none() && s.next_id == 5);
        let mut m = McpState::default();
        m.note_start(Some(BootRef { id: "x\ny".into(), time: String::new() }), &[]);
        assert!(m.restart.prev.is_none(), "ungültige Kennung nie weitergeben");
    }
}
