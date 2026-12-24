//! Welle 2 der Agenten-Schnittstelle (#461, 3.14.0): Verteilung der neuen Werkzeuge ([`mcp::wave2::TOOLS`]) auf ihre
//! Module. Stufe, Projekt und Zielsitzung sind vorher geprüft (`mcp_access_gate`); Hands-off, eigene Sitzung, Kette und
//! Administrator-Sitzungen prüft `mcp_target(…, true)` im jeweiligen Werkzeug.

use super::*;

impl App {
    pub(super) fn mcp_wave2(&mut self, ctx: &egui::Context, tool: &str, args: &Value, caller: Option<u64>, how: &'static str, reply: &SyncSender<R>) -> Out {
        match tool {
            "get_events" => self.mcp_get_events(args, reply, tool, caller, how),
            "restore_report" => Out::Now(Ok(self.mcp_restore_report(caller, how))),
            "ack_restart" => Out::Now(Ok(self.mcp_ack_restart(caller, how))),
            "create_process" => Out::Now(self.mcp_create_process(args, caller, how)),
            "ask_user" => self.mcp_ask_user(args, reply, tool, caller, how),
            "restart_session" => Out::Now(self.mcp_restart_session(ctx, args, caller)),
            "claude_action" => Out::Now(self.mcp_claude_action(args, caller)),
            "set_session_meta" => Out::Now(self.mcp_set_session_meta(args, caller)),
            "read_claude_transcript" => self.mcp_read_transcript(ctx, args, reply, tool, caller, how),
            _ => Out::Now(Err(er("not_found", tr("Unbekanntes Werkzeug", "Unknown tool")))),
        }
    }
}

/// Sicherheitsregeln der Welle 2, je Werkzeug (die Regeln selbst prüfen `handsoff`, `owner`, `access` und `procs`).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{tool_scope, ToolScope};

    const SESSION_WRITERS: [&str; 3] = ["claude_action", "restart_session", "set_session_meta"];

    /// Rumpf der Funktion `name` bis zur nächsten Funktion.
    fn body<'a>(src: &'a str, name: &str) -> &'a str {
        let start = src.find(&format!("fn {name}(")).unwrap_or_else(|| panic!("{name} fehlt"));
        let rest = &src[start + 3..];
        &rest[..rest.find("\n    pub(super) fn ").unwrap_or(rest.len())]
    }

    /// Stufe: Lesen reicht nur für lesende Werkzeuge; der Hub weist alle anderen mit `gate` ab.
    #[test]
    fn levels_are_fixed_per_tool() {
        for t in mcp::wave2::TOOLS {
            let reads = ["get_events", "ack_restart", "restore_report", "read_claude_transcript"].contains(t);
            let need = mcp::call_level(t, &json!({})).unwrap();
            assert_eq!(need, if reads { McpLevel::Read } else { McpLevel::Control }, "{t}");
            assert_eq!(crate::access::gate(McpLevel::Read, need).is_ok(), reads, "{t}");
            assert!(crate::access::gate(McpLevel::Off, need).is_err(), "gesperrtes Projekt: {t}");
        }
    }

    /// Projektsperre: Werkzeuge mit `session` prüft der Hub am Projekt der Sitzung, die übrigen filtern selbst.
    #[test]
    fn project_locks_apply_to_every_tool() {
        for t in mcp::wave2::TOOLS {
            let session = SESSION_WRITERS.contains(t) || *t == "read_claude_transcript";
            assert_eq!(tool_scope(t, &json!({"session": 1})), if session { ToolScope::Session } else { ToolScope::Own }, "{t}");
        }
    }

    /// Eigene Sitzung, Kette, Administrator, Hands-off (`mcp_target(…, true)`) und offene Freigabe (`mcp_check_writable`):
    /// vor jeder Wirkung, in jedem schreibenden Sitzungs-Werkzeug; Neustart und Angaben nur in eigenen Sitzungen.
    #[test]
    fn every_writing_session_tool_checks_target_and_approval_first() {
        let src = include_str!("session_tools.rs");
        for t in SESSION_WRITERS {
            let b = body(src, &format!("mcp_{t}"));
            let first = b.split_once('{').unwrap().1.trim_start();
            assert!(first.starts_with("let id = self.mcp_target(args, caller, true)?;"), "{t}");
            let check = b.find("self.mcp_check_writable(id)?").unwrap_or_else(|| panic!("{t}: Freigabe nicht geprüft"));
            for effect in ["write_raw(", "self.apply(", "spawn_into(", "entries.get_mut(", "save_state("] {
                assert!(b.find(effect).is_none_or(|i| i > check), "{t}: {effect} vor der Prüfung");
            }
            if t != "claude_action" {
                assert!(b.find("!self.mcp_owns(id, caller)").is_some_and(|i| i < check), "{t}: Besitz");
            }
        }
        // Lesen: nur eigene Sitzungen (oder Schalter des Nutzers), Pfad nur aus den Hooks, Inhalt gekennzeichnet.
        let b = body(src, "mcp_read_transcript");
        assert!(b.contains("!self.mcp_owns(id, caller) && !self.settings.agent_transcripts_any") && b.contains("e.meta.transcript") && b.contains("\"untrusted\": true"));
    }

    /// Kein Werkzeug nimmt Programme, Argumente, Ordner oder Variablen vom Agenten an.
    #[test]
    fn no_tool_takes_a_program_or_path() {
        for t in mcp::wave2::tools() {
            for k in t.schema["properties"].as_object().unwrap().keys() {
                assert!(!["command", "program", "args", "path", "file", "cwd", "folder", "env", "shell", "settings", "keys", "text"].contains(&k.as_str()), "{}: {k}", t.name);
            }
        }
    }
}
