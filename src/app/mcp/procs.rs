//! Prozess-Werkzeuge der Welle 2 (#461, 3.14.0): `create_process` (nur aus Vorlagen, die der Nutzer für Agenten
//! freigegeben hat), `stop_process` mit `remove` (nur eigene Einträge) und `wait_ready_secs`.
//!
//! Ein Agent bestimmt nie Befehl, Ordner, Shell oder Variablen – nur Vorlage, Name und Projekt. Ein von einem Agenten
//! angelegter Eintrag gehört ihm: starten, stoppen, neu starten und entfernen darf ihn sonst nur der Nutzer.

use super::app_cmds::{area_level, pick_project};
use super::*;
use crate::access::{Area, Caller};
use crate::app::proc_ready::Waited;
use crate::app::procs_ui::Cmd;
use crate::procs::{self, ProcDef};
use crate::proc_templates as tpl;
use crate::state::AgentOwner;

/// Höchstens so viele von Agenten angelegte Einträge zugleich.
const AGENT_PROCS_MAX: usize = 20;

fn not_yours() -> (String, String) {
    mcp::errors::er(
        "forbidden",
        "not_owner",
        tr(
            "Diesen Prozess hat ein anderer Agent oder der Nutzer angelegt – du darfst nur Einträge entfernen (und von Agenten angelegte nur steuern), die du selbst mit create_process angelegt hast.",
            "Another agent or the user created this process – you may only remove entries (and only control agent-created ones) that you created yourself with create_process.",
        ),
    )
}

/// Darf dieser Agent den Eintrag steuern? Einträge des Nutzers wie bisher (Stufe), Einträge von Agenten nur ihr Anleger.
fn may_control(created_by: Option<&AgentOwner>, owns: impl Fn(&AgentOwner) -> bool) -> bool {
    created_by.is_none_or(owns)
}

/// Name für einen neuen Eintrag: der verlangte oder der der Vorlage; frei unter den Einträgen, die der Agent sieht.
fn entry_name(args: &Value, template: &str, visible: &[ProcDef]) -> Result<String, (String, String)> {
    let given = match args.get("name") {
        None | Some(Value::Null) => template,
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim(),
        Some(_) => return Err(er("bad_args", tr("name muss ein nicht leerer Text sein", "name must be a non-empty string"))),
    };
    if given.chars().count() > 80 || given.chars().any(char::is_control) {
        return Err(er("bad_args", tr("name: höchstens 80 Zeichen, eine Zeile", "name: at most 80 characters, one line")));
    }
    Ok(procs::unique_name(given, visible))
}

impl App {
    /// Gehört ein von einem Agenten angelegter Eintrag dem Aufrufer?
    fn proc_owned(&self, o: &AgentOwner, caller: Option<u64>) -> bool {
        // Beendete Brücke: wie bei Sitzungen allen externen Agenten.
        let gone = matches!(o, AgentOwner::Bridge { key, pid } if !owner::bridge_alive(key, *pid));
        let o = if gone { &AgentOwner::External } else { o };
        owner::owns(o, caller, self.mcp.own.cur_agent.as_ref())
    }

    /// Darf der Aufrufer diesen Eintrag starten, stoppen, neu starten?
    pub(in crate::app) fn proc_owner_gate(&self, d: &ProcDef, caller: Option<u64>) -> Result<(), (String, String)> {
        if may_control(d.created_by.as_ref(), |o| self.proc_owned(o, caller)) { Ok(()) } else { Err(not_yours()) }
    }

    /// Vorlagen, aus denen Agenten Prozesse anlegen dürfen (`list_templates`) – nie Befehl oder Werte.
    pub(super) fn process_templates_json(&self, locked: &[String]) -> Vec<Value> {
        tpl::list(&self.procs.meta)
            .iter()
            .filter(|t| t.for_agents)
            .map(|t| {
                let p = &t.process;
                json!({
                    "name": t.name,
                    "shell": p.shell,
                    "folder": if access_gate::cwd_hidden(&p.cwd, locked) { Value::Null } else { json!(p.cwd) },
                    "variables": p.env_names(),
                    "reports_ready": p.has_ready(),
                })
            })
            .collect()
    }

    /// `create_process {template, name?, project?}`: Eintrag anlegen, nicht starten.
    pub(super) fn mcp_create_process(&mut self, args: &Value, caller: Option<u64>, how: &str) -> R {
        let list: Vec<tpl::ProcTemplate> = tpl::list(&self.procs.meta).into_iter().filter(|t| t.for_agents).collect();
        let key = args.get("template").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| er("bad_args", tr("template fehlt", "template is missing")))?;
        // Eine nicht freigegebene Vorlage gilt als unbekannt.
        let Some(t) = tpl::find(&list, key).cloned() else {
            let names = list.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ");
            let k = mcp::short(key, 60);
            return Err(er("not_found", if de() { format!("Keine für Agenten freigegebene Prozess-Vorlage „{k}“. Vorhanden: {names}") } else { format!("No process template “{k}” released for agents. Available: {names}") }));
        };
        let Some(owner) = self.mcp.own.cur_agent.as_ref().map(|a| a.owner()) else { return Err(owner::no_identity()) };
        let (m, who) = self.access_for(caller, how);
        let home = match who {
            Caller::Home(p) => p,
            Caller::External => self.active_project,
        };
        let given = match args.get("project") {
            None | Some(Value::Null) => String::new(),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::String(s)) => s.trim().to_string(),
            Some(_) => return Err(er("bad_args", tr("project: Name oder Kennung", "project: name or id"))),
        };
        let pid = pick_project(&self.projects, &m, who, &given, home)?;
        let area = if pid == 0 { Area::General } else { Area::Project(pid) };
        self.cmd_gate(area_level(&m, who, pid), McpLevel::Control, area, caller, how)?;
        if let Some(why) = self.procs.save_blocked() {
            return Err(er("internal", why.to_string()));
        }
        if self.procs.defs.iter().filter(|d| d.created_by.is_some()).count() >= AGENT_PROCS_MAX {
            return Err(er("busy", if de() { format!("Es gibt schon {AGENT_PROCS_MAX} von Agenten angelegte Prozesse – entferne eigene mit stop_process und remove: true.") } else { format!("There are already {AGENT_PROCS_MAX} processes created by agents – remove your own with stop_process and remove: true.") }));
        }
        let visible: Vec<ProcDef> = self.procs.defs.iter().filter(|d| self.process_level(&m, who, d.project) > McpLevel::Off).cloned().collect();
        let name = entry_name(args, &t.name, &visible)?;
        let id = procs::take_id(&self.procs.defs, &mut self.procs.meta);
        let d = ProcDef { created_by: Some(owner), ..tpl::instance(&t, id, &name, pid) };
        // An einer Kopie: scheitert das Speichern, bleibt die Liste unverändert.
        let mut next = self.procs.defs.clone();
        next.push(d.clone());
        self.procs.save_defs(&self.dir, &next).map_err(|e| er("io", e.to_string()))?;
        self.procs.defs = next;
        self.cmd_changed(caller, &format!("{} {}", tr("Prozess aus Vorlage angelegt:", "Process created from a template:"), access_gate::toast_name(&name)));
        Ok(json!({"ok": true, "process": self.proc_json(&d), "note": tr("Angelegt, nicht gestartet: start_process.", "Created, not started: use start_process.")}))
    }

    /// `stop_process` mit `remove: true`: eigenen Eintrag stoppen und aus der Liste nehmen.
    fn mcp_remove_process(&mut self, args: &Value, caller: Option<u64>, how: &str) -> R {
        let Some(key) = args.get("process").filter(|v| !v.is_null()).filter(|_| args.get("group").is_none_or(Value::is_null)) else {
            return Err(er("bad_args", tr("remove geht nur mit process, nicht mit group", "remove only works with process, not with group")));
        };
        let (m, who) = self.access_for(caller, how);
        let visible: Vec<ProcDef> = self.procs.defs.iter().filter(|d| self.process_level(&m, who, d.project) > McpLevel::Off).cloned().collect();
        let Some(d) = procs::find(&visible, key) else { return Err(access_gate::proc_not_found(&visible, &key.to_string(), false)) };
        crate::access::gate(self.process_level(&m, who, d.project), McpLevel::Control)?;
        if !d.created_by.as_ref().is_some_and(|o| self.proc_owned(o, caller)) {
            return Err(not_yours());
        }
        if let Some(why) = self.procs.save_blocked() {
            return Err(er("internal", why.to_string()));
        }
        self.procs.cmds.push(Cmd::Stop(d.id));
        self.procs.removing.insert(d.id);
        self.cmd_changed(caller, &format!("{} {}", tr("Prozess entfernt:", "Process removed:"), access_gate::toast_name(&d.name)));
        Ok(json!({"processes": [{"id": d.id, "name": d.name, "status": self.procs.status(d.id).as_str(), "removing": true}], "note": tr("Der Eintrag verschwindet, sobald der Prozess beendet ist.", "The entry disappears once the process has ended.")}))
    }

    /// Werkzeuge der Prozessliste mit `remove` und `wait_ready_secs`; sonst wie bisher.
    pub(super) fn mcp_procs_call(&mut self, ctx: &egui::Context, tool: &str, args: &Value, caller: Option<u64>, how: &'static str, reply: &SyncSender<R>) -> Out {
        if tool == "stop_process" && args.get("remove") == Some(&Value::Bool(true)) {
            ctx.request_repaint();
            return Out::Now(self.mcp_remove_process(args, caller, how));
        }
        let started = Instant::now();
        let restart = tool == "restart_process";
        let wait = if restart || tool == "start_process" { args.get("wait_ready_secs").and_then(Value::as_u64).unwrap_or(0).min(mcp::MAX_WAIT_SECS) } else { 0 };
        let before = self.proc_runs_now();
        let answer = match self.mcp_procs_scoped(ctx, tool, args, caller, how) {
            Ok(v) if wait > 0 => v,
            r => return Out::Now(r),
        };
        let targets = self.proc_ready_targets(&answer, &before, restart);
        if self.proc_ready_done(&targets) {
            return Out::Now(Ok(self.proc_ready_answer(answer, Duration::ZERO, false)));
        }
        if how != "chat" && self.long_waits() >= events::LONG_WAITS_MAX {
            let mut v = self.proc_ready_answer(answer, Duration::ZERO, true);
            v["wait_note"] = json!(events::too_many_waits());
            return Out::Now(Ok(v));
        }
        self.mcp.pending.push(PendingMcp {
            reply: reply.clone(),
            tool: tool.to_string(),
            args: args.clone(),
            caller,
            how,
            session: 0,
            deadline: started + Duration::from_secs(wait),
            req: self.mcp.cur_req.clone(),
            cancel: self.mcp.cur_cancel.clone(),
            kind: Pend::ProcReady { answer, targets, started },
        });
        ctx.request_repaint_after(Duration::from_millis(100));
        Out::Later
    }

    /// Wartendes `start_process`/`restart_process`: bereit, beendet oder Frist um. Ein inzwischen gesperrtes Projekt
    /// liefert nichts mehr.
    pub(super) fn proc_ready_check(&self, p: &PendingMcp, answer: &Value, targets: &[Waited], started: Instant) -> Option<R> {
        let late = Instant::now() >= p.deadline;
        let done = self.proc_ready_done(targets);
        if !done && !late {
            return None;
        }
        let (m, who) = self.access_for(p.caller, p.how);
        let hidden = targets.iter().any(|t| self.procs.defs.iter().find(|d| d.id == t.id).is_none_or(|d| self.process_level(&m, who, d.project) < McpLevel::Read));
        if hidden {
            return Some(Err(access_gate::proc_not_found(&[], "", false)));
        }
        Some(Ok(self.proc_ready_answer(answer.clone(), started.elapsed(), !done)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_control_user_entries_and_their_own_only() {
        assert!(may_control(None, |_| false), "Einträge des Nutzers wie bisher");
        let mine = AgentOwner::Session(4);
        let owns = |caller: Option<u64>| move |o: &AgentOwner| owner::owns(o, caller, None);
        assert!(may_control(Some(&mine), owns(Some(4))));
        assert!(!may_control(Some(&mine), owns(Some(5))), "Eintrag eines anderen Agenten");
        assert!(!may_control(Some(&mine), owns(None)));
        let (code, msg) = not_yours();
        assert_eq!((code.as_str(), mcp::errors::split(&msg).0), ("forbidden", Some("not_owner")));
    }

    #[test]
    fn names_are_checked_and_unique_among_visible_entries() {
        let seen = vec![ProcDef::new(1, "API", "x")];
        assert_eq!(entry_name(&json!({}), "API", &seen).unwrap(), "API #2");
        assert_eq!(entry_name(&json!({"name": " web "}), "API", &seen).unwrap(), "web");
        for bad in [json!({"name": ""}), json!({"name": 5}), json!({"name": "a\nb"}), json!({"name": "x".repeat(81)})] {
            assert_eq!(entry_name(&bad, "API", &seen).unwrap_err().0, "bad_args", "{bad}");
        }
    }

    /// Befehl, Ordner, Shell und Variablen kommen nie vom Agenten: Das Werkzeug kennt keinen solchen Parameter.
    #[test]
    fn the_tool_takes_no_command_folder_or_variables() {
        let t = mcp::tools().into_iter().find(|t| t.name == "create_process").unwrap();
        let mut keys: Vec<String> = t.schema["properties"].as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["name", "project", "template"]);
        assert_eq!(t.level, McpLevel::Control);
    }
}
