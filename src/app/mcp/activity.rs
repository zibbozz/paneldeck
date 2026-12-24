//! Was Agenten gerade tun (#461, 3.14.0): Zahl und Liste am Stufen-Chip der Fensterleiste, Leiste unten im Fenster
//! (Schalter `agent_activity_bar`, Standard aus) und die Angaben „wer, worauf, geändert?“ im Aufrufprotokoll.
//!
//! * Das Etikett eines Agenten ermittelt der Hub: `session:<id>` (Terminal oder Chat), `ext-xxxx` (Brücke außerhalb) oder
//!   `external` (nicht zuzuordnen). Planung, Protokoll und Anzeige nutzen dasselbe.
//! * Ziele sind nur Art und Kennung, nie Inhalt.

use super::*;
use owner::AgentId;

/// So lange nach dem letzten Aufruf gilt ein Agent als aktiv.
const ACTIVE: Duration = Duration::from_secs(60);
/// So lange steht ein Agent in der Liste.
const LISTED: Duration = Duration::from_secs(15 * 60);
/// Höchstens so viele Agenten in der Liste.
const AGENTS_MAX: usize = 20;
/// Höhe der Leiste unten.
const BAR: f32 = 24.0;

/// Etikett eines Agenten (siehe oben).
pub(super) fn label(agent: Option<&AgentId>) -> String {
    match agent {
        Some(AgentId::Session(s)) => format!("session:{s}"),
        Some(AgentId::Bridge(b)) => owner::ext_label(&b.key),
        None => "external".into(),
    }
}

/// Ziel eines Aufrufs für Protokoll und Anzeige: Art und Kennung (aus den Argumenten, gekürzt).
pub(super) fn target_of(args: &Value) -> Option<Value> {
    for (key, kind) in [("session", "session"), ("process", "process"), ("ticket", "ticket"), ("doc", "document"), ("template", "template"), ("command", "command"), ("project", "project")] {
        // `command` ist nur bei App-Befehlen eine Kennung (`run_command` trägt dort den Befehl).
        if key == "command" && args.get("session").is_some() {
            continue;
        }
        match args.get(key) {
            Some(Value::Number(n)) => return Some(json!({"kind": kind, "id": n})),
            Some(Value::String(s)) if !s.is_empty() => return Some(json!({"kind": kind, "id": mcp::short(s, 64)})),
            _ => {}
        }
    }
    None
}

/// Kurztext eines Ziels (`session #3`, `ticket AB-12`).
fn target_text(t: Option<&Value>) -> String {
    let Some(t) = t else { return String::new() };
    let kind = t["kind"].as_str().unwrap_or_default();
    match &t["id"] {
        Value::Number(n) => format!("{kind} #{n}"),
        x => format!("{kind} {}", x.as_str().unwrap_or_default()),
    }
}

/// Hat der Aufruf etwas geändert? `None`, wenn Paneldeck es nicht weiß (Datei-Werkzeuge der Chats).
pub(super) fn changed(tool: &str, args: &Value, ok: bool) -> Option<bool> {
    /// Ab Steuern, ändern aber nichts, was dem Nutzer gehört.
    const ASKS: &[&str] = &["ask_user", "ack_restart", "request_ownership"];
    let level = mcp::call_level(tool, args)?;
    Some(ok && level >= McpLevel::Control && !ASKS.contains(&tool))
}

struct Seen {
    label: String,
    agent: Option<AgentId>,
    tool: String,
    target: Option<Value>,
    at: Instant,
}

/// Aktivität und Protokollfilter (in `McpState`).
#[derive(Default)]
pub(super) struct Activity {
    seen: Vec<Seen>,
    /// Agent je laufendem Aufruf (`request_id`), bis er beantwortet ist.
    calls: HashMap<String, Option<AgentId>>,
    pub(super) filter: LogFilter,
}

impl Activity {
    fn begin(&mut self, agent: Option<AgentId>, tool: &str, args: &Value, req: Option<&str>, now: Instant) {
        let l = label(agent.as_ref());
        self.seen.retain(|s| s.label != l && now.saturating_duration_since(s.at) < LISTED);
        self.seen.insert(0, Seen { label: l, agent: agent.clone(), tool: tool.to_string(), target: target_of(args), at: now });
        self.seen.truncate(AGENTS_MAX);
        if let Some(r) = req {
            self.calls.insert(r.to_string(), agent);
        }
    }

    /// Agenten mit einem Aufruf in den letzten [`ACTIVE`] oder einem wartenden Aufruf.
    fn active(&self, waiting: &[(String, String, Duration)], now: Instant) -> usize {
        self.seen.iter().filter(|s| now.saturating_duration_since(s.at) < ACTIVE || waiting.iter().any(|w| w.0 == s.label)).count()
    }
}

/// Filter der Protokollansicht.
#[derive(Default, Clone, PartialEq)]
pub(super) struct LogFilter {
    agent: Option<String>,
    session: Option<u64>,
    changes: bool,
}

impl LogFilter {
    pub(super) fn shows(&self, e: &LogEntry) -> bool {
        self.agent.as_ref().is_none_or(|a| e.agent.as_ref() == Some(a)) && self.session.is_none_or(|s| e.session == Some(s)) && (!self.changes || e.changed == Some(true))
    }
}

impl App {
    /// Ein Aufruf eines externen Agenten beginnt (`poll_mcp`, `cur_agent` ist gesetzt).
    pub(super) fn activity_begin(&mut self, tool: &str, args: &Value) {
        let (agent, req) = (self.mcp.own.cur_agent.clone(), self.mcp.cur_req.clone());
        self.mcp.activity.begin(agent, tool, args, req.as_deref(), Instant::now());
        if self.mcp.activity.calls.len() > 256 {
            let open: HashSet<&str> = self.mcp.pending.iter().filter_map(|p| p.req.as_deref()).collect();
            self.mcp.activity.calls.retain(|r, _| open.contains(r.as_str()));
        }
    }

    /// Etikett des Agenten eines fertigen Aufrufs für das Protokoll.
    pub(super) fn audit_agent(&mut self, caller: Option<u64>, how: &str, req: Option<&str>) -> String {
        if how == "chat" {
            return label(caller.map(AgentId::Session).as_ref());
        }
        let known = req.and_then(|r| self.mcp.activity.calls.remove(r));
        label(known.unwrap_or_else(|| self.mcp.own.cur_agent.clone()).as_ref())
    }

    /// Wartende Aufrufe externer Agenten: (Etikett, Werkzeug, Restzeit).
    fn agent_waits(&self) -> Vec<(String, String, Duration)> {
        let now = Instant::now();
        self.mcp
            .pending
            .iter()
            .filter(|p| p.how != "chat")
            .map(|p| {
                let a = p.req.as_ref().and_then(|r| self.mcp.activity.calls.get(r)).and_then(|a| a.as_ref());
                (label(a), p.tool.clone(), p.deadline.saturating_duration_since(now))
            })
            .collect()
    }

    /// Zahl der aktiven Agenten für den Chip.
    pub(super) fn active_agents(&self) -> usize {
        self.mcp.activity.active(&self.agent_waits(), Instant::now())
    }

    fn agent_name(&self, a: Option<&AgentId>, lang: Lang) -> String {
        match a {
            Some(a) => self.ask_who(a, lang),
            None => lang.t("Nicht zuzuordnender Agent", "Agent that cannot be attributed").to_string(),
        }
    }

    /// Inhalt der Liste am Stufen-Chip.
    pub(super) fn activity_list(&mut self, ui: &mut egui::Ui) {
        let lang = self.settings.language;
        let now = Instant::now();
        ui.set_max_width(420.0);
        ui.set_min_width(300.0);
        ui.label(RichText::new(lang.t("Agenten", "Agents")).strong());
        let waits = self.agent_waits();
        let mut show_log = None;
        if self.mcp.activity.seen.is_empty() {
            ui.label(RichText::new(lang.t("In den letzten 15 Minuten hat kein Agent etwas aufgerufen.", "No agent called anything in the last 15 minutes.")).color(style::dim(ui)));
        }
        egui::ScrollArea::vertical().id_salt("agent_activity").max_height(360.0).show(ui, |ui| {
            for s in self.mcp.activity.seen.iter().filter(|s| now.saturating_duration_since(s.at) < LISTED) {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(RichText::new(self.agent_name(s.agent.as_ref(), lang)).strong()).truncate());
                    if ui.small_button(lang.t("Protokoll", "Log")).clicked() {
                        show_log = Some(s.label.clone());
                    }
                });
                let t = target_text(s.target.as_ref());
                let ago = now.saturating_duration_since(s.at).as_secs();
                let when = if lang == Lang::De { format!("vor {ago} s") } else { format!("{ago} s ago") };
                ui.add(egui::Label::new(RichText::new(format!("{}  {t}  · {when}", s.tool)).small().monospace()).wrap());
                for (_, tool, left) in waits.iter().filter(|w| w.0 == s.label) {
                    let left = left.as_secs();
                    let text = if lang == Lang::De { format!("wartet: {tool} (noch höchstens {left} s)") } else { format!("waiting: {tool} (at most {left} s left)") };
                    ui.label(RichText::new(text).small().color(style::dim(ui)));
                }
            }
        });
        ui.separator();
        if ui.button(lang.t("Einstellungen der Agenten", "Agent settings")).clicked() {
            egui::Popup::close_all(ui.ctx());
            self.open_settings(super::super::settings_nav::Page::AgentsAccess);
        }
        if let Some(a) = show_log {
            self.mcp.activity.filter = LogFilter { agent: Some(a), ..Default::default() };
            egui::Popup::close_all(ui.ctx());
            self.open_settings(super::super::settings_nav::Page::AgentsLog);
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }

    /// Leiste unten im Hauptfenster (Schalter, Standard aus). Sie bleibt stehen, solange der Schalter an ist – sonst
    /// änderten die Terminals bei jedem Aufruf ihre Größe.
    pub(in crate::app) fn activity_bar(&mut self, ctx: &egui::Context) {
        if !self.settings.agent_activity_bar || self.settings.mcp_level == McpLevel::Off {
            return;
        }
        let lang = self.settings.language;
        let now = Instant::now();
        let waits = self.agent_waits();
        let parts: Vec<String> = self
            .mcp
            .activity
            .seen
            .iter()
            .filter(|s| now.saturating_duration_since(s.at) < ACTIVE || waits.iter().any(|w| w.0 == s.label))
            .take(4)
            .map(|s| format!("{}: {} {}", self.agent_name(s.agent.as_ref(), lang), s.tool, target_text(s.target.as_ref())).trim_end().to_string())
            .collect();
        let idle = parts.is_empty();
        let text = if idle { lang.t("Kein Agent aktiv", "No agent active").to_string() } else { parts.join("   ·   ") };
        egui::TopBottomPanel::bottom("agent_activity_bar").exact_height(BAR).resizable(false).show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                let t = RichText::new(text).small();
                ui.add(egui::Label::new(if idle { t.color(style::dim(ui)) } else { t }).truncate());
            });
        });
        if !idle {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    /// Filterzeile der Protokollansicht und Größe der Datei.
    pub(super) fn log_filter_ui(&mut self, ui: &mut egui::Ui, lang: Lang) {
        let mut agents: Vec<String> = self.mcp.log.iter().filter_map(|e| e.agent.clone()).collect();
        agents.sort();
        agents.dedup();
        let mut sessions: Vec<u64> = self.mcp.log.iter().filter_map(|e| e.session).collect();
        sessions.sort_unstable();
        sessions.dedup();
        let f = &mut self.mcp.activity.filter;
        ui.horizontal_wrapped(|ui| {
            let all = lang.t("alle Agenten", "all agents");
            egui::ComboBox::from_id_salt("mcp_log_agent").selected_text(f.agent.clone().unwrap_or_else(|| all.into())).show_ui(ui, |ui| {
                ui.selectable_value(&mut f.agent, None, all);
                for a in agents {
                    ui.selectable_value(&mut f.agent, Some(a.clone()), a);
                }
            });
            let all = lang.t("alle Sitzungen", "all sessions");
            egui::ComboBox::from_id_salt("mcp_log_session").selected_text(f.session.map_or(all.to_string(), |s| format!("#{s}"))).show_ui(ui, |ui| {
                ui.selectable_value(&mut f.session, None, all);
                for s in sessions {
                    ui.selectable_value(&mut f.session, Some(s), format!("#{s}"));
                }
            });
            ui.checkbox(&mut f.changes, lang.t("nur Änderungen", "changes only"));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_targets_and_changes() {
        assert_eq!(label(Some(&AgentId::Session(7))), "session:7");
        assert_eq!(label(Some(&AgentId::Bridge(owner::BridgeRef { key: "abcdef0123456789".into(), pid: 1 }))), "ext-abcd");
        assert_eq!(label(None), "external");
        assert_eq!(target_of(&json!({"session": 3, "text": "secret"})), Some(json!({"kind": "session", "id": 3})));
        assert_eq!(target_of(&json!({"session": 3, "command": "secret"})).unwrap()["kind"], "session");
        assert_eq!(target_of(&json!({"text": "secret"})), None);
        assert_eq!(changed("send_text", &json!({}), true), Some(true));
        assert_eq!(changed("send_text", &json!({}), false), Some(false), "ein abgelehnter Aufruf ändert nichts");
        assert_eq!(changed("list_sessions", &json!({}), true), Some(false));
        assert_eq!(changed("ask_user", &json!({}), true), Some(false));
        assert_eq!(changed("no_such_tool", &json!({}), true), None);
    }

    #[test]
    fn activity_counts_recent_and_waiting_agents() {
        let mut a = Activity::default();
        let t = Instant::now();
        a.begin(Some(AgentId::Session(1)), "read_terminal", &json!({"session": 2}), Some("r1"), t);
        a.begin(None, "whoami", &json!({}), None, t);
        a.begin(Some(AgentId::Session(1)), "send_text", &json!({"session": 2}), Some("r2"), t);
        assert_eq!((a.seen.len(), a.seen[0].tool.as_str()), (2, "send_text"), "je Agent eine Zeile, die neueste zuerst");
        assert_eq!(a.active(&[], t + Duration::from_secs(5)), 2);
        assert_eq!(a.active(&[], t + ACTIVE), 0);
        assert_eq!(a.active(&[("session:1".into(), "wait_for_status".into(), ACTIVE)], t + ACTIVE), 1);
    }

    #[test]
    fn the_log_filter_combines_agent_session_and_changes() {
        let e = LogEntry { agent: Some("ext-abcd".into()), session: Some(2), changed: Some(true), ..Default::default() };
        assert!(LogFilter::default().shows(&e));
        assert!(LogFilter { agent: Some("ext-abcd".into()), session: Some(2), changes: true }.shows(&e));
        assert!(!LogFilter { agent: Some("session:1".into()), ..Default::default() }.shows(&e));
        assert!(!LogFilter { session: Some(3), ..Default::default() }.shows(&e));
        assert!(!LogFilter { changes: true, ..Default::default() }.shows(&LogEntry::default()));
    }
}
