//! Die Werkzeug-Schleife eines Chats pro Bild weiterführen – unabhängig von der App, damit sich die Verdrahtung mit
//! einem Ersatz-Hub testen lässt. Die App setzt [`ChatToolHost`] um (Ausführung über den MCP-Ausführer mit dem Chat
//! als Aufrufer, nächste Anfrage über das Backend des Hubs).

use super::agent;
use super::agent_mode::{AgentRole, SubType, RUN_SUBAGENT};
use super::agent_run::SubPhase;
use super::session::{ChatState, ToolStep};
use super::store::{ChatFile, ToolCall};
use super::tools::{ToolPolicy, ToolResult};
use crate::state::ChatMeta;
use std::sync::mpsc::{Receiver, sync_channel};

/// Was die Werkzeug-Schleife vom Hub braucht.
pub trait ChatToolHost {
    /// Zustand des Chats `id` (`None`, wenn es ihn nicht mehr gibt).
    fn chat(&mut self, id: u64) -> Option<&mut ChatState>;
    /// Was für die Werkzeuge dieses Chats gerade gilt (Einstellungen des Modells, Expertenmodus).
    fn policy(&self, id: u64) -> ToolPolicy;
    /// Werkzeug ausführen, mit dem Chat `chat` als Aufrufer; das Ergebnis kommt sofort oder später über den Kanal.
    fn execute(&mut self, chat: u64, call: &ToolCall) -> Receiver<ToolResult>;
    /// Nächste Anfrage des Chats an das Modell starten (nach [`ToolStep::Request`]).
    fn request(&mut self, id: u64);
    /// Anzeigename einer Sitzung (für die Freigabe-Zeile), `None` wenn unbekannt.
    fn session_name(&self, id: u64) -> Option<String>;
    /// Sprache der Oberfläche (für die Freigabe-Zeile).
    fn lang(&self) -> crate::state::Lang {
        crate::state::Lang::En
    }
    /// Agentenmodus (#328): Anfrage von Subagent `n` des Chats `id` starten (erste Nachricht bzw. nächste Anfrage).
    fn request_sub(&mut self, _id: u64, _n: u32) {}
    /// Modell für einen neuen Subagenten dieser Art (und ein Hinweis, wenn das gewünschte nicht geht).
    fn sub_meta(&self, _id: u64, _kind: SubType) -> (ChatMeta, Option<String>) {
        (ChatMeta::default(), None)
    }
    /// Wie viele Subagenten gleichzeitig laufen (1 = nacheinander) und ob sie an llama.cpp-Plätze gebunden werden.
    fn sub_parallel(&self, _id: u64) -> (usize, bool) {
        (1, false)
    }
    /// Verlauf von Subagent `n` speichern (`chats/<id>.sub-<n>.json`).
    fn save_sub(&mut self, _id: u64, _n: u32, _file: &ChatFile) {}
}

/// Aufruf ausführen: über den Hub, Aufrufer ist der Chat (auch für Subagenten). Die Wissensdatenbank (#458) läuft dort
/// wie im Chat – nur lesend, privat und Projekte nach der Sicht des Chats. Hooks „nachher“ des Nutzers (#511) laufen nach
/// einem gelungenen Aufruf, bevor das Ergebnis ankommt (`hooks::wrap_post`).
fn execute(host: &mut dyn ChatToolHost, id: u64, call: &ToolCall, policy: &ToolPolicy) -> Receiver<ToolResult> {
    let rx = host.execute(id, call);
    super::hooks::wrap_post(rx, &policy.agent.hooks, &call.name, &call.arguments, policy.agent.hook_roots())
}

/// `run_subagent` (#328): Subagent(en) anlegen. Direkt folgende `run_subagent`-Aufrufe derselben Antwort starten mit,
/// damit sie zusammen laufen; jeder wartende Aufruf bekommt den Bericht seines Subagenten.
fn start_subagents(host: &mut dyn ChatToolHost, id: u64, call: &ToolCall, policy: &ToolPolicy) {
    let mut calls = vec![call.clone()];
    if let Some(c) = host.chat(id) {
        calls.extend(c.take_following_subagent_calls(policy));
    }
    for (k, call) in calls.iter().enumerate() {
        let (tx, rx) = sync_channel(1);
        let kind = super::agent_mode::parse_args(&call.arguments).map(|a| a.0).unwrap_or_default();
        let (meta, note) = host.sub_meta(id, kind);
        let Some(c) = host.chat(id) else { return };
        if k == 0 {
            c.tool_started(rx);
        } else {
            c.attach_call(&call.id, rx);
        }
        if let Err(e) = c.spawn_sub(call, tx.clone(), meta, note, id) {
            let _ = tx.try_send(Err(("bad_args".into(), e)));
        }
    }
}

/// Was die Freigabe-Zeile des wartenden Aufrufs noch braucht: (Aufruf, Ziel fehlt, Vorschau aus der Prüfung).
type PendingLabel = (ToolCall, bool, Option<(String, super::agent::files::Preview)>);

fn pending_label(c: &ChatState) -> Option<PendingLabel> {
    let call = c.pending_approval()?.clone();
    let need_label = c.approval_target.is_none();
    let need_preview = c.approval_preview.as_ref().is_none_or(|(cid, _)| *cid != call.id);
    let stored = if need_preview { c.pending_file_preview() } else { None };
    (need_label || need_preview).then_some((call, need_label, stored))
}

/// Subagenten des Chats `id` ein Stück weiterführen (#328): wartende starten, soweit Plätze frei sind; laufende wie
/// einen Chat führen (mit den Werkzeugen ihrer Art, Aufrufer = der Chat des Hauptagenten); fertige berichten.
pub fn drive_subs(host: &mut dyn ChatToolHost, id: u64) -> Driven {
    let mut out = Driven::default();
    if host.chat(id).is_none_or(|c| c.agent.subs.iter().all(|s| s.phase == SubPhase::Finished)) {
        return out;
    }
    // Grenze der Aufgabe erreicht (Subagenten zählen mit): laufende und wartende Subagenten enden mit `limit`.
    if let Some(c) = host.chat(id) {
        if c.file.agent_run.as_ref().is_some_and(|r| r.limit_reached().is_some()) {
            for i in 0..c.agent.subs.len() {
                if c.agent.subs[i].phase != SubPhase::Finished {
                    c.finish_sub(i, Some(super::agent_mode::SubStatus::Limit));
                }
            }
            out.changed = true;
            return out;
        }
    }
    let (limit, bind) = host.sub_parallel(id);
    loop {
        let Some(c) = host.chat(id) else { return out };
        let running: Vec<Option<i32>> = c.agent.subs.iter().filter(|s| s.phase == SubPhase::Running).map(|s| s.slot).collect();
        if running.len() >= limit.max(1) {
            break;
        }
        let Some(i) = c.agent.subs.iter().position(|s| s.phase == SubPhase::Queued) else { break };
        // Platz 0 bleibt beim Hauptagenten.
        let slot = bind.then(|| (1..=limit as i32).find(|s| !running.contains(&Some(*s)))).flatten();
        let s = &mut c.agent.subs[i];
        s.phase = SubPhase::Running;
        s.slot = slot;
        let n = s.n;
        host.request_sub(id, n);
        out.changed = true;
    }
    let base = host.policy(id);
    let count = host.chat(id).map_or(0, |c| c.agent.subs.len());
    for i in 0..count {
        let Some(c) = host.chat(id) else { return out };
        if c.agent.subs[i].phase != SubPhase::Running {
            continue;
        }
        let (n, kind) = (c.agent.subs[i].n, c.agent.subs[i].kind);
        // Die dauerhaften Freigaben des Hauptagenten gelten auch für seine Subagenten.
        let rules = c.file.always_allow.clone();
        let sc = &mut c.agent.subs[i].chat;
        sc.file.always_allow = rules;
        out.changed |= sc.poll().changed;
        sc.agent_tick();
        let role = AgentRole::Sub(kind);
        let policy = base.clone().with_agent_role(Some(role), base.auto_edit);
        for _ in 0..STEPS_PER_FRAME {
            let Some(c) = host.chat(id) else { return out };
            let sc = &mut c.agent.subs[i].chat;
            out.changed |= sc.poll_tools();
            let before = sc.rev();
            let step = sc.tool_step(&policy);
            out.changed |= sc.rev() != before;
            match step {
                ToolStep::Idle => {
                    // Freigabe-Zeile im Chat des Hauptagenten: Ziel und Vorschau wie bei ihm.
                    if let Some((call, need_label, stored)) = host.chat(id).and_then(|c| pending_label(&c.agent.subs[i].chat)) {
                        let lang = host.lang();
                        let label = need_label.then(|| if agent::is_local(&call) { agent::target(&call, lang) } else { target_label(&call, |s| host.session_name(s), lang) }).flatten();
                        if let Some(c) = host.chat(id) {
                            let sc = &mut c.agent.subs[i].chat;
                            if need_label {
                                sc.approval_target = label;
                            }
                            if let Some(p) = stored.filter(|(cid, _)| *cid == call.id) {
                                sc.approval_preview = Some(p);
                            }
                        }
                    }
                    break;
                }

                ToolStep::Execute(call) => {
                    let rx = execute(host, id, &call, &policy);
                    if let Some(c) = host.chat(id) {
                        c.agent.subs[i].chat.tool_started(rx);
                    }
                    out.changed = true;
                }
                ToolStep::Request => {
                    host.request_sub(id, n);
                    out.changed = true;
                    break;
                }
            }
        }
        let Some(c) = host.chat(id) else { return out };
        // Las der Subagent eine sensible Datei, schreibt auch der Hauptagent nichts mehr ins Gedächtnis (#510): ihr
        // Inhalt kann in seinem Bericht stehen.
        if c.agent.subs[i].chat.file.memory_blocked && !c.file.memory_blocked {
            c.file.memory_blocked = true;
            c.touch();
        }
        c.count_sub_tokens();
        if c.sub_done(i) {
            c.finish_sub(i, None);
            out.changed = true;
        }
        let s = &c.agent.subs[i];
        if s.chat.dirty() {
            let f = s.chat.file_for_save().into_owned();
            s.chat.mark_saved();
            host.save_sub(id, n, &f);
        }
    }
    out
}

/// Höchstens so viele Schritte je Bild (sofort fertige Werkzeuge laufen nacheinander, ohne das Bild lange aufzuhalten).
pub const STEPS_PER_FRAME: usize = 16;

/// Ergebnis von [`drive`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Driven {
    /// Verlauf oder Zustand haben sich geändert (speichern, neu zeichnen).
    pub changed: bool,
    /// Es gäbe noch mehr zu tun (Grenze je Bild erreicht): bald neu zeichnen.
    pub more: bool,
}

/// Ziel eines Aufrufs für die Freigabe-Zeile: `session 4 "build"` bzw. `Sitzung 4 "build"` (nur die Nummer bei
/// unbekanntem Namen).
pub fn target_label(call: &ToolCall, name: impl Fn(u64) -> Option<String>, lang: crate::state::Lang) -> Option<String> {
    let id = call.arguments.get("session").and_then(|s| s.as_u64())?;
    let word = lang.t("Sitzung", "session");
    Some(match name(id) {
        Some(n) if !n.trim().is_empty() => format!("{word} {id} {:?}", crate::mcp::short(n.trim(), 60)),
        _ => format!("{word} {id}"),
    })
}

/// Werkzeug-Schleife des Chats `id` ein Stück weiterführen (nur im Hauptdurchgang aufrufen): Ergebnisse abholen,
/// nächsten Aufruf prüfen und ausführen, nach dem letzten Ergebnis die nächste Anfrage starten.
pub fn drive(host: &mut dyn ChatToolHost, id: u64) -> Driven {
    let mut out = Driven::default();
    // Agentenmodus (#328): Zeit des Laufs, dann die Subagenten (der Hauptagent wartet auf ihre Berichte).
    if let Some(c) = host.chat(id) {
        if c.agent_on() {
            c.agent_tick();
        }
    }
    let subs = drive_subs(host, id);
    out.changed |= subs.changed;
    // Wartende Nachrichten von Paneldeck (#355) brauchen den nächsten Schritt, auch wenn die Antwort schon fertig ist.
    if host.chat(id).is_none_or(|c| c.calls.is_empty() && !c.busy() && !c.events_pending()) {
        return out;
    }
    let policy = host.policy(id);
    for _ in 0..STEPS_PER_FRAME {
        let Some(c) = host.chat(id) else { return out };
        out.changed |= c.poll_tools();
        let before = c.rev();
        let step = c.tool_step(&policy);
        out.changed |= c.rev() != before;
        match step {
            ToolStep::Idle => {
                // Freigabe-Zeile: Ziel mit Namen und – bei edit_file/write_file – die Diff-Vorschau. Die Vorschau stammt aus
                // der Prüfung im Hintergrund (`agent::file_check`, Review 3.2.0): hier liest nichts von der Platte.
                let pending = host.chat(id).and_then(|c| {
                    let call = c.pending_approval()?.clone();
                    let need_label = c.approval_target.is_none();
                    let need_preview = c.approval_preview.as_ref().is_none_or(|(cid, _)| *cid != call.id);
                    let stored = if need_preview { c.pending_file_preview() } else { None };
                    (need_label || need_preview).then_some((call, need_label, stored))
                });
                if let Some((call, need_label, stored)) = pending {
                    let lang = host.lang();
                    let label = need_label.then(|| if agent::is_local(&call) { agent::target(&call, lang) } else { target_label(&call, |s| host.session_name(s), lang) }).flatten();
                    let preview = stored.filter(|(cid, _)| *cid == call.id);
                    if let Some(c) = host.chat(id) {
                        if need_label {
                            c.approval_target = label;
                        }
                        if preview.is_some() {
                            c.approval_preview = preview;
                        }
                    }
                }
                return out;
            }
            // Subagenten (#328): der Aufruf wartet, bis der Bericht kommt.
            ToolStep::Execute(call) if call.name == RUN_SUBAGENT => {
                start_subagents(host, id, &call, &policy);
                out.changed = true;
                out.more = true;
                return out;
            }
            ToolStep::Execute(call) => {
                let rx = execute(host, id, &call, &policy);
                if let Some(c) = host.chat(id) {
                    c.tool_started(rx);
                }
                out.changed = true;
            }

            ToolStep::Request => {
                host.request(id);
                out.changed = true;
                return out;
            }
        }
    }
    out.more = true;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::backend::{ChatBackend, Repaint, TurnContext, TurnEvent, TurnHandle};
    use crate::chat::session::{ChatStatus, Decision};
    use crate::chat::store::{ChatFile, ChatMsg, Role, ToolStatus};
    use crate::llm::config::LlmModel;
    use crate::mcp::McpLevel;
    use crate::state::ChatMeta;
    use std::collections::HashMap;
    use std::sync::mpsc::{sync_channel, SyncSender};
    use std::sync::{Arc, Mutex};

    /// Drehbuch-Backend: je Anfrage die nächste Ereignisliste (die letzte wiederholt sich).
    struct Script(Mutex<Vec<Vec<TurnEvent>>>);

    impl ChatBackend for Script {
        fn start(&self, _: &ChatMeta, _: &[ChatMsg], _: &TurnContext, _: Repaint) -> TurnHandle {
            let (h, tx, _) = TurnHandle::pair();
            let mut v = self.0.lock().unwrap();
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

    /// Ersatz-Hub: ein Chat, Werkzeuge antworten sofort oder erst auf Abruf („später“, wie `run_command`).
    struct Fake {
        chats: HashMap<u64, ChatState>,
        cfg: LlmModel,
        backend: Script,
        /// (Aufrufer, Werkzeug, Argumente) jedes ausgeführten Aufrufs.
        executed: Vec<(u64, String, serde_json::Value)>,
        /// Werkzeuge, deren Ergebnis erst später kommt; der Sender wartet hier.
        later: Vec<&'static str>,
        waiting: Vec<SyncSender<ToolResult>>,
        agent: crate::chat::agent::AgentEnv,
    }

    impl Fake {
        fn new(cfg: LlmModel, turns: Vec<Vec<TurnEvent>>) -> Fake {
            Fake { chats: HashMap::new(), cfg, backend: Script(Mutex::new(turns)), executed: Vec::new(), later: Vec::new(), waiting: Vec::new(), agent: Default::default() }
        }
        fn send(&mut self, id: u64, text: &str) {
            let c = self.chats.entry(id).or_insert_with(|| ChatState::new(ChatFile::default(), None));
            c.draft = text.into();
            assert!(c.send(&self.backend, &ChatMeta::default(), &TurnContext::default(), Arc::new(|| {})));
        }
        /// Ein Bild: Antwort abholen, Schleife weiterführen.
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
        fn chat_ref(&self, id: u64) -> &ChatState {
            &self.chats[&id]
        }
    }

    impl ChatToolHost for Fake {
        fn chat(&mut self, id: u64) -> Option<&mut ChatState> {
            self.chats.get_mut(&id)
        }
        fn policy(&self, _: u64) -> ToolPolicy {
            ToolPolicy::new(self.cfg.clone(), None, false).with_agent(self.agent.clone())
        }
        fn execute(&mut self, chat: u64, call: &ToolCall) -> Receiver<ToolResult> {
            self.executed.push((chat, call.name.clone(), call.arguments.clone()));
            let (tx, rx) = sync_channel(1);
            if self.later.contains(&call.name.as_str()) {
                self.waiting.push(tx);
            } else {
                tx.send(Ok(serde_json::json!({"ok": true}))).unwrap();
            }
            rx
        }
        fn request(&mut self, id: u64) {
            let c = self.chats.get_mut(&id).unwrap();
            c.next_request(&self.backend, &ChatMeta::default(), &TurnContext::default(), Arc::new(|| {}));
        }
        fn session_name(&self, id: u64) -> Option<String> {
            (id == 4).then(|| "build".to_string())
        }
    }

    fn cfg(level: McpLevel, max_steps: u32) -> LlmModel {
        LlmModel { level, max_steps, level_chosen: true, ..LlmModel::named("m") }
    }

    #[test]
    fn executes_with_the_chat_as_caller_and_asks_again() {
        let mut h = Fake::new(cfg(McpLevel::Read, 10), vec![vec![tc("a", "list_sessions", serde_json::json!({})), TurnEvent::Done], vec![TurnEvent::Delta("none".into()), TurnEvent::Done]]);
        h.send(7, "q");
        h.frames(7, 5);
        assert_eq!(h.executed, [(7, "list_sessions".to_string(), serde_json::json!({}))], "Aufrufer = der Chat");
        let roles: Vec<Role> = h.chat_ref(7).messages().iter().map(|m| m.role).collect();
        assert_eq!(roles, [Role::User, Role::Assistant, Role::Tool, Role::Assistant]);
        assert_eq!(h.chat_ref(7).status(), ChatStatus::Ready);
    }

    #[test]
    fn later_results_are_picked_up_in_a_later_frame() {
        let mut h = Fake::new(cfg(McpLevel::Control, 10), vec![vec![tc("a", "wait_for_status", serde_json::json!({"session": 2, "status": ["ready"]})), TurnEvent::Done], vec![TurnEvent::Delta("ok".into()), TurnEvent::Done]]);
        h.later = vec!["wait_for_status"];
        h.send(1, "wait");
        h.frames(1, 3);
        assert!(h.chat_ref(1).tool_running(), "wartet ohne Freigabe (NO_APPROVAL)");
        assert_eq!(h.chat_ref(1).status(), ChatStatus::Working);
        h.waiting.pop().unwrap().send(Ok(serde_json::json!({"status": "ready", "matched": true}))).unwrap();
        h.frames(1, 3);
        let m = h.chat_ref(1).messages();
        assert_eq!(m[2].status, Some(ToolStatus::Ok));
        assert!(m[2].content.contains("matched"));
        assert_eq!(m.last().unwrap().content, "ok");
    }

    #[test]
    fn approval_sets_the_status_and_the_target_label() {
        let mut h = Fake::new(cfg(McpLevel::Control, 10), vec![vec![tc("w", "send_text", serde_json::json!({"session": 4, "text": "dir"})), TurnEvent::Done], vec![TurnEvent::Delta("done".into()), TurnEvent::Done]]);
        h.send(3, "type");
        h.frames(3, 3);
        assert!(h.executed.is_empty());
        assert_eq!(h.chat_ref(3).status(), ChatStatus::Approval, "Freigabe → approval (braucht dich)");
        assert_eq!(h.chat_ref(3).approval_target.as_deref(), Some("session 4 \"build\""));
        // Veraltete Entscheidung (andere Kennung) wird ignoriert
        assert!(!h.chats.get_mut(&3).unwrap().decide("other", Decision::Allow));
        assert!(h.chats.get_mut(&3).unwrap().decide("w", Decision::Allow));
        h.frames(3, 4);
        assert_eq!(h.executed.len(), 1);
        assert_eq!(h.executed[0].0, 3);
        assert_eq!(h.chat_ref(3).status(), ChatStatus::Ready);
    }

    #[test]
    fn rejected_calls_count_and_the_round_stops() {
        // Das Modell ruft immer wieder ein unbekanntes Werkzeug auf: früher eine Endlosschleife. Seit #340 hält schon der
        // Schleifen-Schutz an (dreimal derselbe fehlerhafte Aufruf), vor der Höchstzahl 4.
        let mut h = Fake::new(cfg(McpLevel::Read, 4), vec![vec![tc("x", "no_such_tool", serde_json::json!({})), TurnEvent::Done]]);
        h.send(1, "loop");
        h.frames(1, 50);
        let c = h.chat_ref(1);
        assert!(c.paused && c.loop_stop, "angehalten");
        assert_eq!(c.steps, crate::chat::session::LOOP_LIMIT);
        assert!(h.executed.is_empty());
        assert_eq!(c.status(), ChatStatus::Ready);
    }

    #[test]
    fn agent_edits_wait_with_a_diff_preview_and_reads_run_freely() {
        let (d, env) = crate::chat::agent::paths::tests::tmp_root("driver");
        std::fs::write(d.join("a.txt"), "one\ntwo\n").unwrap();
        let mut h = Fake::new(
            cfg(McpLevel::Control, 10),
            vec![
                vec![tc("r", "read_file", serde_json::json!({"path": "a.txt"})), tc("e", "edit_file", serde_json::json!({"path": "a.txt", "old_string": "two", "new_string": "2"})), TurnEvent::Done],
                vec![TurnEvent::Delta("ok".into()), TurnEvent::Done],
            ],
        );
        h.agent = env;
        h.send(5, "edit");
        h.frames(5, 4);
        assert_eq!(h.executed.iter().map(|e| e.1.as_str()).collect::<Vec<_>>(), ["read_file"], "Lesen ohne Freigabe");
        let c = h.chat_ref(5);
        assert_eq!(c.status(), ChatStatus::Approval);
        assert_eq!(c.approval_target.as_deref(), Some("a.txt"));
        let (id, p) = c.approval_preview.clone().expect("Diff-Vorschau");
        assert_eq!(id, "e");
        let diff = p.diff.unwrap();
        assert_eq!((diff.added, diff.removed, p.path.as_str()), (1, 1, "a.txt"));
        assert!(h.chats.get_mut(&5).unwrap().decide("e", Decision::Allow));
        assert!(h.chat_ref(5).approval_preview.is_none(), "nach der Entscheidung weg");
        h.frames(5, 4);
        assert_eq!(h.executed.len(), 2);
        assert_eq!(h.chat_ref(5).status(), ChatStatus::Ready);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn target_label_without_name_or_session() {
        let call = |a: serde_json::Value| ToolCall { id: "c".into(), name: "send_text".into(), arguments: a };
        use crate::state::Lang;
        assert_eq!(target_label(&call(serde_json::json!({"session": 9})), |_| None, Lang::En).as_deref(), Some("session 9"));
        assert_eq!(target_label(&call(serde_json::json!({"text": "x"})), |_| Some("n".into()), Lang::En), None);
        // In der deutschen Oberfläche deutsch – auch das Ziel von `run_command` (Terminal des Chats).
        assert_eq!(target_label(&call(serde_json::json!({"session": 4})), |_| Some("build".into()), Lang::De).as_deref(), Some("Sitzung 4 \"build\""));
        let rc = ToolCall { id: "r".into(), name: "run_command".into(), arguments: serde_json::json!({"command": "cargo test"}) };
        assert_eq!(agent::target(&rc, Lang::De).as_deref(), Some("Chat-Terminal"));
        assert_eq!(agent::target(&rc, Lang::En).as_deref(), Some("chat terminal"));
    }
}
