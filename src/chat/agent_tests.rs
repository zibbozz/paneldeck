//! Tests des Agentenmodus (#328) mit einem Drehbuch-Backend: Ende des Laufs, Erinnerung, Höchstzahl, Grenzen,
//! Schleifen-Schutz, Sperre unter 64K, Subagenten gleichzeitig und nacheinander (llama.cpp-Plätze), Freigaben der
//! Subagenten im Chat des Hauptagenten und „Im Projektordner ohne Nachfrage“.

use super::agent_mode::{AgentLimits, AgentRole, ChatMode, RunState, SubStatus, SubType};
use super::agent_run::SubPhase;
use super::backend::{AgentTurn, ChatBackend, Repaint, TurnContext, TurnEvent, TurnHandle};
use super::driver::{drive, ChatToolHost, Driven};
use super::session::{ChatState, ChatStatus, Decision};
use super::store::{ChatFile, ChatMsg, ToolCall};
use super::tools::{ToolPolicy, ToolResult};
use crate::llm::config::LlmModel;
use crate::mcp::McpLevel;
use crate::state::ChatMeta;
use std::collections::HashMap;
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Mutex};

/// Drehbuch je Rolle: der Hauptagent und die Subagenten haben je eine Liste (die letzte Antwort wiederholt sich).
struct RoleScript {
    main: Mutex<Vec<Vec<TurnEvent>>>,
    sub: Mutex<Vec<Vec<TurnEvent>>>,
    /// (Rolle, Platz) jeder Anfrage.
    log: Mutex<Vec<(Option<AgentRole>, Option<i32>)>>,
}

impl ChatBackend for RoleScript {
    fn start(&self, _: &ChatMeta, _: &[ChatMsg], cx: &TurnContext, _: Repaint) -> TurnHandle {
        let (h, tx, _) = TurnHandle::pair();
        let role = cx.agent_mode.as_ref().map(|a| a.role);
        self.log.lock().unwrap().push((role, cx.agent_mode.as_ref().and_then(|a| a.slot)));
        let list = if matches!(role, Some(AgentRole::Sub(_))) { &self.sub } else { &self.main };
        let mut v = list.lock().unwrap();
        let evs = if v.len() > 1 { v.remove(0) } else { v[0].clone() };
        for ev in evs {
            tx.send(ev).unwrap();
        }
        h
    }
}

fn tc(id: &str, name: &str, args: serde_json::Value) -> TurnEvent {
    TurnEvent::ToolCall(ToolCall { id: id.into(), name: name.into(), arguments: args })
}

fn text(t: &str) -> Vec<TurnEvent> {
    vec![TurnEvent::Delta(t.into()), TurnEvent::Done]
}

struct Hub {
    chats: HashMap<u64, ChatState>,
    cfg: LlmModel,
    backend: RoleScript,
    executed: Vec<(u64, String)>,
    /// (gleichzeitig, an Plätze binden).
    parallel: (usize, bool),
    /// Höchstzahl gleichzeitig laufender Subagenten beim Start eines Subagenten.
    max_running: usize,
    block: Option<String>,
    agent: crate::chat::agent::AgentEnv,
    saved: Vec<u32>,
}

impl Hub {
    fn new(max_steps: u32, main: Vec<Vec<TurnEvent>>, sub: Vec<Vec<TurnEvent>>) -> Hub {
        let cfg = LlmModel { level: McpLevel::Control, level_chosen: true, agent_max_steps: Some(max_steps), ..LlmModel::named("m") };
        Hub { chats: HashMap::new(), cfg, backend: RoleScript { main: Mutex::new(main), sub: Mutex::new(sub), log: Mutex::new(Vec::new()) }, executed: Vec::new(), parallel: (1, false), max_running: 0, block: None, agent: Default::default(), saved: Vec::new() }
    }
    fn turn(&self, id: u64) -> TurnContext {
        let c = &self.chats[&id];
        let agent_mode = c.agent_on().then(|| AgentTurn { block: self.block.clone(), auto_edit: c.file.auto_edit && !c.run_from_mcp(), slot: if self.parallel.1 { crate::chat::agent_mode::main_slot(self.parallel.0) } else { None }, ..AgentTurn::default() });
        TurnContext { agent_mode, agent: self.agent.clone(), ..TurnContext::default() }
    }
    fn send(&mut self, id: u64, msg: &str) {
        self.chats.entry(id).or_insert_with(|| ChatState::new(ChatFile { mode: ChatMode::Agent, ..ChatFile::default() }, None));
        let cx = self.turn(id);
        let c = self.chats.get_mut(&id).unwrap();
        c.draft = msg.into();
        assert!(c.send(&self.backend, &ChatMeta::default(), &cx, Arc::new(|| {})));
    }
    fn frame(&mut self, id: u64) -> Driven {
        if let Some(c) = self.chats.get_mut(&id) {
            c.poll();
        }
        drive(self, id)
    }
    fn frames(&mut self, id: u64, n: usize) {
        for _ in 0..n {
            self.frame(id);
        }
    }
    fn c(&self, id: u64) -> &ChatState {
        &self.chats[&id]
    }
    fn run(&self, id: u64) -> RunState {
        self.c(id).file.agent_run.as_ref().map(|r| r.state).unwrap_or_default()
    }
}

impl ChatToolHost for Hub {
    fn session_name(&self, _id: u64) -> Option<String> {
        None
    }
    fn chat(&mut self, id: u64) -> Option<&mut ChatState> {
        self.chats.get_mut(&id)
    }
    fn policy(&self, id: u64) -> ToolPolicy {
        let c = &self.chats[&id];
        let role = c.agent_on().then_some(AgentRole::Main);
        ToolPolicy::new(self.cfg.clone(), None, false).with_agent(self.agent.clone()).with_agent_role(role, c.file.auto_edit && !c.run_from_mcp())
    }
    fn execute(&mut self, chat: u64, call: &ToolCall) -> Receiver<ToolResult> {
        self.executed.push((chat, call.name.clone()));
        let (tx, rx) = sync_channel(1);
        tx.send(Ok(serde_json::json!({"ok": true}))).unwrap();
        rx
    }
    fn request(&mut self, id: u64) {
        let cx = self.turn(id);
        let c = self.chats.get_mut(&id).unwrap();
        c.next_request(&self.backend, &ChatMeta::default(), &cx, Arc::new(|| {}));
    }
    fn request_sub(&mut self, id: u64, n: u32) {
        let running = self.chats[&id].agent.subs.iter().filter(|s| s.phase == SubPhase::Running).count();
        self.max_running = self.max_running.max(running);
        let base = self.turn(id);
        let c = self.chats.get_mut(&id).unwrap();
        let s = c.agent.subs.iter_mut().find(|s| s.n == n).unwrap();
        let cx = TurnContext { agent_mode: Some(AgentTurn { role: AgentRole::Sub(s.kind), slot: s.slot, ..base.agent_mode.clone().unwrap_or_default() }), ..base };
        if s.chat.messages().is_empty() {
            let task = s.task.clone();
            s.chat.send_text(&task, &self.backend, &ChatMeta::default(), &cx, Arc::new(|| {}));
        } else {
            s.chat.next_request(&self.backend, &ChatMeta::default(), &cx, Arc::new(|| {}));
        }
    }
    fn sub_parallel(&self, _: u64) -> (usize, bool) {
        self.parallel
    }
    fn save_sub(&mut self, _: u64, n: u32, _: &ChatFile) {
        self.saved.push(n);
    }
}

#[test]
fn a_text_answer_ends_the_run_and_stats_are_stored() {
    let stats = super::agent_mode::MsgStats { prompt_tokens: Some(100), completion_tokens: Some(20), total_ms: 500, exact: true, ..Default::default() };
    let mut h = Hub::new(10, vec![vec![TurnEvent::Delta("done".into()), TurnEvent::Stats(stats.clone()), TurnEvent::Done]], vec![text("-")]);
    h.send(1, "task");
    h.frames(1, 3);
    assert_eq!(h.run(1), RunState::Done);
    assert_eq!(h.c(1).status(), ChatStatus::Ready);
    assert_eq!(h.c(1).messages().last().unwrap().stats.as_ref(), Some(&stats));
    assert_eq!(h.c(1).file.agent_run.as_ref().unwrap().tokens, 120, "Tokens des Laufs");
}

#[test]
fn open_todos_get_one_reminder_then_the_run_ends() {
    let mut h = Hub::new(10, vec![text("I stop here."), text("Still stopping.")], vec![text("-")]);
    h.send(1, "task");
    // Die To-do-Liste schreibt sonst `update_todos` im Hub; hier direkt.
    h.chats.get_mut(&1).unwrap().file.todos = vec![super::store::ChatTodo { content: "write the tests".into(), status: super::store::TodoStatus::InProgress }];
    h.frames(1, 8);
    let reminders = h.c(1).messages().iter().filter(|m| m.event.as_ref().is_some_and(|e| e.kind == super::agent_mode::REMINDER_EVENT)).count();
    assert_eq!(reminders, 1, "höchstens eine Erinnerung");
    assert_eq!(h.run(1), RunState::Done);
}

#[test]
fn the_step_limit_pauses_and_continue_grants_it_again() {
    let mut h = Hub::new(2, vec![vec![tc("a", "list_sessions", serde_json::json!({"n": 1})), TurnEvent::Done], vec![tc("b", "list_sessions", serde_json::json!({"n": 2})), TurnEvent::Done], vec![tc("c", "list_sessions", serde_json::json!({"n": 3})), TurnEvent::Done], text("done")], vec![text("-")]);
    h.send(1, "task");
    h.frames(1, 8);
    assert!(h.c(1).paused && h.c(1).steps == 2, "angehalten nach agent_max_steps");
    assert!(h.chats.get_mut(&1).unwrap().resume());
    h.frames(1, 8);
    assert_eq!(h.run(1), RunState::Done);
    assert_eq!(h.c(1).file.agent_run.as_ref().unwrap().grants, 2);
}

#[test]
fn the_same_call_three_times_in_ten_steps_pauses_as_a_loop() {
    let call = vec![tc("r", "list_sessions", serde_json::json!({})), TurnEvent::Done];
    let mut h = Hub::new(50, vec![call], vec![text("-")]);
    h.send(1, "task");
    h.frames(1, 20);
    let c = h.c(1);
    assert!(c.paused && c.loop_stop, "Schleife erkannt");
    assert_eq!(h.executed.len(), 3, "nach dem dritten gleichen Aufruf ist Schluss");
    assert_eq!(h.run(1), RunState::Paused);
    assert!(c.file.agent_run.as_ref().unwrap().pause_reason.as_deref().is_some_and(|r| r.contains("list_sessions")));
}

#[test]
fn a_token_limit_pauses_the_run_before_the_next_step() {
    let stats = super::agent_mode::MsgStats { prompt_tokens: Some(900), completion_tokens: Some(200), exact: true, ..Default::default() };
    let mut h = Hub::new(50, vec![vec![tc("a", "list_sessions", serde_json::json!({})), TurnEvent::Stats(stats), TurnEvent::Done], text("done")], vec![text("-")]);
    h.chats.insert(1, ChatState::new(ChatFile { mode: ChatMode::Agent, ..ChatFile::default() }, None));
    h.chats.get_mut(&1).unwrap().set_limits(AgentLimits { tokens: Some(1000), minutes: None });
    h.send(1, "task");
    h.frames(1, 6);
    assert!(h.c(1).paused, "Grenze erreicht");
    assert_eq!(h.run(1), RunState::Paused);
    assert!(h.executed.is_empty(), "vor dem Schritt angehalten");
    assert!(h.chats.get_mut(&1).unwrap().resume());
    h.frames(1, 6);
    assert_eq!(h.run(1), RunState::Done, "Weiter gibt die Grenze noch einmal frei");
}

#[test]
fn below_64k_no_request_starts_and_the_run_waits_with_the_reason() {
    let mut h = Hub::new(10, vec![text("never")], vec![text("-")]);
    h.block = Some("Agent mode needs at least 64K context per request".into());
    h.send(1, "task");
    h.frames(1, 3);
    assert!(h.backend.log.lock().unwrap().is_empty(), "keine Anfrage");
    assert!(h.c(1).paused && h.c(1).pause_note.as_deref().is_some_and(|n| n.contains("64K")));
    assert_eq!(h.c(1).file.mode, ChatMode::Agent, "bleibt im Agentenmodus");
    h.block = None;
    assert!(h.chats.get_mut(&1).unwrap().resume());
    h.frames(1, 4);
    assert_eq!(h.backend.log.lock().unwrap().len(), 1, "Weiter startet die Anfrage, sobald die Bedingungen gelten");
}

fn two_subagents() -> Vec<Vec<TurnEvent>> {
    vec![
        vec![tc("a", "run_subagent", serde_json::json!({"type": "explore", "task": "find the parser"})), tc("b", "run_subagent", serde_json::json!({"type": "plan", "task": "plan the fix"})), TurnEvent::Done],
        text("all done"),
    ]
}

#[test]
fn subagents_run_together_on_llama_slots_and_report_back() {
    let mut h = Hub::new(10, two_subagents(), vec![text("sub report")]);
    h.parallel = (2, true);
    h.send(1, "task");
    h.frames(1, 12);
    assert_eq!(h.max_running, 2, "beide liefen gleichzeitig");
    let subs = &h.c(1).file.subagents;
    assert_eq!(subs.len(), 2);
    assert!(subs.iter().all(|s| s.status == SubStatus::Done && s.report == "sub report"));
    assert_eq!((subs[0].kind, subs[1].kind), (SubType::Explore, SubType::Plan));
    let slots: Vec<Option<i32>> = h.backend.log.lock().unwrap().iter().filter(|(r, _)| matches!(r, Some(AgentRole::Sub(_)))).map(|(_, s)| *s).collect();
    assert!(slots.contains(&Some(1)) && slots.contains(&Some(2)), "Plätze 1 und 2, Platz 0 bleibt beim Hauptagenten: {slots:?}");
    assert!(!slots.contains(&Some(0)) && !slots.contains(&None), "Subagenten nie auf Platz 0: {slots:?}");
    let main: Vec<Option<i32>> = h.backend.log.lock().unwrap().iter().filter(|(r, _)| *r == Some(AgentRole::Main)).map(|(_, s)| *s).collect();
    assert!(!main.is_empty() && main.iter().all(|s| *s == Some(0)), "Hauptagent auf Platz 0: {main:?}");
    let results: Vec<&ChatMsg> = h.c(1).messages().iter().filter(|m| m.tool_name.as_deref() == Some("run_subagent")).collect();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|m| m.content.contains("sub report") && m.content.contains("untrusted")));
    assert_eq!(h.run(1), RunState::Done);
    assert_eq!(h.c(1).steps, 2, "jeder run_subagent-Aufruf ist ein Schritt");
    assert!(h.saved.contains(&1) && h.saved.contains(&2), "Verläufe gespeichert");
    assert!(h.c(1).agent.subs.iter().all(|s| s.phase == SubPhase::Finished));
}

#[test]
fn without_free_slots_subagents_run_one_after_another() {
    let mut h = Hub::new(10, two_subagents(), vec![text("sub report")]);
    h.parallel = (1, false);
    h.send(1, "task");
    h.frames(1, 16);
    assert_eq!(h.max_running, 1, "nacheinander");
    assert!(h.c(1).file.subagents.iter().all(|s| s.status == SubStatus::Done));
    let slots: Vec<Option<i32>> = h.backend.log.lock().unwrap().iter().filter(|(r, _)| matches!(r, Some(AgentRole::Sub(_)))).map(|(_, s)| *s).collect();
    assert!(slots.iter().all(Option::is_none), "ohne Plätze");
    assert_eq!(h.run(1), RunState::Done);
}

#[test]
fn explore_subagents_cannot_write_and_stop_in_the_parent_stops_them() {
    // Ein Explore-Subagent ruft edit_file auf: verboten (nur lesen), kein Ausführen.
    let (d, env) = crate::chat::agent::paths::tests::tmp_root("agent_explore");
    std::fs::write(d.join("a.txt"), "one\n").unwrap();
    let main = vec![vec![tc("a", "run_subagent", serde_json::json!({"type": "explore", "task": "look"})), TurnEvent::Done], text("ok")];
    let sub = vec![vec![tc("e", "edit_file", serde_json::json!({"path": "a.txt", "old_string": "one", "new_string": "1"})), TurnEvent::Done], text("cannot edit")];
    let mut h = Hub::new(10, main, sub);
    h.agent = env;
    h.send(1, "task");
    h.frames(1, 12);
    assert!(h.executed.iter().all(|(_, n)| n != "edit_file"), "Explore schreibt nie");
    assert_eq!(h.c(1).file.subagents[0].status, SubStatus::Done);
    // Stopp im Hauptagenten hält laufende Subagenten an.
    let main = vec![vec![tc("a", "run_subagent", serde_json::json!({"type": "general", "task": "work"})), TurnEvent::Done]];
    let sub = vec![vec![tc("w", "wait_for_status", serde_json::json!({"session": 9, "status": ["ready"]})), TurnEvent::Done]];
    let mut h = Hub::new(10, main, sub);
    h.send(2, "task");
    h.frames(2, 2);
    h.chats.get_mut(&2).unwrap().stop();
    assert!(h.c(2).file.subagents.iter().all(|s| s.status == SubStatus::Stopped));
    assert_eq!(h.run(2), RunState::Stopped);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn approvals_of_a_general_subagent_appear_in_the_parent_chat_and_auto_edit_skips_them() {
    let (d, env) = crate::chat::agent::paths::tests::tmp_root("agent_general");
    std::fs::write(d.join("a.txt"), "one\n").unwrap();
    let main = || vec![vec![tc("a", "run_subagent", serde_json::json!({"type": "general", "task": "edit a.txt"})), TurnEvent::Done], text("ok")];
    let sub = || vec![vec![tc("e", "edit_file", serde_json::json!({"path": "a.txt", "old_string": "one", "new_string": "1"})), TurnEvent::Done], text("edited")];
    let mut h = Hub::new(10, main(), sub());
    h.agent = env.clone();
    h.send(1, "task");
    h.frames(1, 6);
    assert_eq!(h.c(1).status(), ChatStatus::Approval, "die Freigabe-Frage des Subagenten hält den Chat an");
    let (n, kind, call) = h.c(1).sub_pending_approval().map(|(n, k, c)| (n, k, c.clone())).expect("Frage des Subagenten");
    assert_eq!((n, kind), (1, SubType::General));
    assert!(call.id.starts_with("s1_"), "eigene Kennung: {}", call.id);
    assert!(h.chats.get_mut(&1).unwrap().decide(&call.id, Decision::Allow));
    h.frames(1, 10);
    assert!(h.executed.iter().any(|(_, n)| n == "edit_file"));
    assert_eq!(h.run(1), RunState::Done);
    // „Im Projektordner ohne Nachfrage“: keine Frage – außer der Lauf kam über MCP.
    let mut h = Hub::new(10, main(), sub());
    h.agent = env.clone();
    h.chats.insert(1, ChatState::new(ChatFile { mode: ChatMode::Agent, auto_edit: true, ..ChatFile::default() }, None));
    h.send(1, "task");
    h.frames(1, 12);
    assert!(h.executed.iter().any(|(_, n)| n == "edit_file"), "ohne Nachfrage");
    assert_eq!(h.run(1), RunState::Done);
    let mut h = Hub::new(10, main(), sub());
    h.agent = env;
    h.chats.insert(1, ChatState::new(ChatFile { mode: ChatMode::Agent, auto_edit: true, ..ChatFile::default() }, None));
    h.send(1, "task");
    h.chats.get_mut(&1).unwrap().mark_run_mcp();
    h.frames(1, 6);
    assert_eq!(h.c(1).status(), ChatStatus::Approval, "über MCP gestartet: fragt immer");
    let _ = std::fs::remove_dir_all(&d);
}
