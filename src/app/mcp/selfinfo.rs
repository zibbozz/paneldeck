//! Selbstbeschreibung der Agenten-Schnittstelle (#460, Detail 9–12): `get_server_info`, `get_capabilities`,
//! `get_instructions`, `help`, `find_tool`. Nur Lesen, nie Pfade, Ports, Token oder Werte von Einstellungen (nur
//! an/aus und Zahlen). Leitfaden und Suche liegen rein in `mcp::guide`; hier kommt dazu, was der Aufrufer gerade darf.

use super::*;
use crate::mcp::{guide, Group, ToolDef};

/// Sprache der Leitfaden-Texte als Kürzel.
fn lang_code(l: state::Lang) -> &'static str {
    if l == state::Lang::De { "de" } else { "en" }
}

fn mode_name(g: Group) -> &'static str {
    match g {
        Group::Always => "always",
        Group::Simple => "simple",
        Group::Expert => "expert",
    }
}

/// Kurzbeschreibung eines Werkzeugs in `lang` (sonst der erste Satz der Beschreibung).
fn short_of(def: &ToolDef, lang: state::Lang) -> String {
    match mcp::sysprompt::short_desc(def.name) {
        Some((de, en)) => (if lang == state::Lang::De { de } else { en }).to_string(),
        None => guide::first_sentence(def.description),
    }
}

/// Text-Argument (fehlt/null → `None`; anderer Typ → `bad_args`).
fn opt_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, (String, String)> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(er("bad_args", if de() { format!("{key} muss ein Text sein") } else { format!("{key} must be a string") })),
    }
}

impl App {
    /// Höchste Stufe, die der Aufrufer in irgendeinem erreichbaren Bereich hat (global bzw. beim Chat die Stufe des
    /// Modells als Obergrenze).
    fn selfinfo_top_level(&self, caller: Option<u64>, how: &str) -> McpLevel {
        let (m, who) = self.access_for(caller, how);
        let mut top = m.general(who);
        for p in &self.projects {
            top = top.max(m.sidebar(who, p.id));
        }
        if how != "chat" {
            top = top.min(self.settings.mcp_level);
        }
        top
    }

    /// Kann der Aufrufer das Werkzeug jetzt nutzen? Sonst der Grund: `interface_off`, `level`, `mode`, `switch_off`
    /// (ein Schalter des Nutzers) oder `not_available` (z. B. kein offenes Dokument im Editor). Ziel-Bereiche einzelner
    /// Aufrufe (Projekt gesperrt) prüft erst der Aufruf selbst.
    fn selfinfo_available(&self, def: &ToolDef, top: McpLevel, how: &str) -> (bool, Option<&'static str>) {
        if how != "chat" && self.settings.mcp_level == McpLevel::Off {
            return (false, Some("interface_off"));
        }
        if def.level > top {
            return (false, Some("level"));
        }
        if !def.group.available(self.plan.expert) {
            return (false, Some("mode"));
        }
        let bits = crate::editor_svc::settings::AGENT_SWITCHES.load(std::sync::atomic::Ordering::Relaxed);
        if let Some((code, _)) = crate::editor_svc::tools::chat_blocked(def.name, bits) {
            return (false, Some(if code == "forbidden" { "switch_off" } else { "not_available" }));
        }
        let off = match def.name {
            "create_project" => !self.settings.agent_create_projects,
            "delete_ticket" | "delete_comment" => !self.settings.agent_delete,
            _ => false,
        };
        if off {
            return (false, Some("switch_off"));
        }
        (true, None)
    }

    pub(super) fn mcp_server_info(&self) -> Value {
        let boot = mcp::hub_boot();
        json!({
            "name": "paneldeck",
            "version": env!("CARGO_PKG_VERSION"),
            "protocol_versions": mcp::PROTOCOL_VERSIONS,
            "boot_id": boot.id,
            "boot_time": boot.time,
            "prompt_lang": lang_code(self.settings.mcp_prompt_lang),
            "platform": std::env::consts::OS,
            "level": access_gate::level_name(self.settings.mcp_level),
            "tool_count": mcp::tools().len(),
        })
    }

    pub(super) fn mcp_capabilities(&self, caller: Option<u64>, how: &str) -> Value {
        let ed = crate::editor_svc::settings::AGENT_SWITCHES.load(std::sync::atomic::Ordering::Relaxed);
        let servers = &self.settings.llm_servers.list;
        json!({
            "level": access_gate::level_name(self.settings.mcp_level),
            "access": self.access_json(caller, how),
            "mode": if self.plan.expert { "expert" } else { "simple" },
            "switches": {
                "close_any_session": self.settings.mcp_close_any,
                "session_env": self.settings.mcp_session_env,
                "create_projects": self.settings.agent_create_projects,
                "delete": self.settings.agent_delete,
                "editor_open": ed & 1 != 0,
                "editor_edit": ed & 2 != 0,
                "editor_save": ed & 4 != 0,
                "editor_format": ed & crate::editor_svc::settings::FORMAT != 0,
            },
            "limits": {
                "max_concurrent_calls": mcp::MAX_ACTIVE,
                "max_wait_secs": mcp::MAX_WAIT_SECS,
                "max_text_bytes": mcp::MAX_TEXT_BYTES,
                "max_terminal_lines": 2000,
                "progress_interval_secs": mcp::PROGRESS_EVERY.as_secs(),
            },
            "features": {
                "claude_mode": self.settings.claude_mode,
                "shell_integration": self.settings.shell_integration,
                "wsl": self.shells.iter().any(crate::shells::is_wsl),
                "llama_cpp": servers.iter().any(|s| s.kind == crate::llm::ServerKind::LlamaCpp),
                "chats": !servers.is_empty(),
            },
        })
    }

    /// Ein Thema oder (ohne `topic`) die Regeln und die Themenliste.
    pub(super) fn mcp_instructions(&self, topic: Option<&str>) -> R {
        let lang = self.settings.mcp_prompt_lang;
        let list: Vec<Value> = guide::TOPICS.iter().map(|t| json!({"name": t.name, "title": t.title(lang)})).collect();
        let Some(name) = topic.map(str::trim).filter(|t| !t.is_empty()) else {
            return Ok(json!({"lang": lang_code(lang), "rules": guide::TOPICS[0].text(lang), "topics": list}));
        };
        let Some(t) = guide::topic(name) else {
            let msg = if de() {
                format!("Unbekanntes Thema {} (Themen: {})", mcp::short(name, 40), guide::topic_names().join(", "))
            } else {
                format!("Unknown topic {} (topics: {})", mcp::short(name, 40), guide::topic_names().join(", "))
            };
            return Err(mcp::errors::er("not_found", "unknown_topic", msg));
        };
        Ok(json!({"lang": lang_code(lang), "topic": t.name, "title": t.title(lang), "text": t.text(lang), "tools": t.tools}))
    }

    pub(super) fn mcp_help(&self, args: &Value, caller: Option<u64>, how: &str) -> R {
        let (tool, topic) = (opt_str(args, "tool")?, opt_str(args, "topic")?);
        match (tool, topic) {
            (Some(_), Some(_)) => Err(er("bad_args", tr("Entweder tool oder topic angeben, nicht beides.", "Give either tool or topic, not both."))),
            (None, topic) => self.mcp_instructions(topic),
            (Some(name), None) => {
                let lang = self.settings.mcp_prompt_lang;
                let all = mcp::tools();
                let Some(def) = all.iter().find(|d| d.name == name.trim()) else {
                    let msg = format!("{} {} ({})", tr("Unbekanntes Werkzeug", "Unknown tool"), mcp::short(name, 64), tr("find_tool sucht nach Stichwörtern", "find_tool searches by keyword"));
                    return Err(mcp::errors::er("not_found", "unknown_tool", msg));
                };
                let (ok, reason) = self.selfinfo_available(def, self.selfinfo_top_level(caller, how), how);
                let topics: Vec<&str> = guide::TOPICS.iter().filter(|t| t.tools.contains(&def.name)).map(|t| t.name).collect();
                Ok(json!({
                    "tool": def.name,
                    "level": access_gate::level_name(def.level),
                    "mode": mode_name(def.group),
                    "available_now": ok,
                    "reason": reason,
                    "short": short_of(def, lang),
                    "description": def.description,
                    "input_schema": def.schema,
                    "topics": topics,
                }))
            }
        }
    }

    pub(super) fn mcp_find_tool(&self, args: &Value, caller: Option<u64>, how: &str) -> R {
        let query = opt_str(args, "query")?.map(str::trim).unwrap_or("");
        if query.is_empty() {
            return Err(er("bad_args", tr("query (Text mit Stichwörtern) fehlt", "query (text with keywords) is missing")));
        }
        let limit = match args.get("limit") {
            None | Some(Value::Null) => 10,
            Some(v) => match v.as_u64() {
                Some(n @ 1..=50) => n as usize,
                _ => return Err(er("bad_args", tr("limit muss eine Zahl von 1 bis 50 sein", "limit must be a number from 1 to 50"))),
            },
        };
        let schema = match args.get("include_schema") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(er("bad_args", tr("include_schema muss true oder false sein", "include_schema must be true or false"))),
        };
        let lang = self.settings.mcp_prompt_lang;
        let all = mcp::tools();
        let top = self.selfinfo_top_level(caller, how);
        let hits: Vec<Value> = guide::search(&all, query, limit)
            .into_iter()
            .map(|h| {
                let def = &all[h.index];
                let (ok, reason) = self.selfinfo_available(def, top, how);
                let mut v = json!({
                    "name": def.name,
                    "level": access_gate::level_name(def.level),
                    "mode": mode_name(def.group),
                    "available_now": ok,
                    "reason": reason,
                    "short": short_of(def, lang),
                });
                if schema {
                    v["input_schema"] = def.schema.clone();
                }
                v
            })
            .collect();
        Ok(json!({"query": query, "count": hits.len(), "tools": hits}))
    }
}
