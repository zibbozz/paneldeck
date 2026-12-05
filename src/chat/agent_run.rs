//! Agentenmodus zur Laufzeit (#328): Lauf beginnen, Zeit und Grenzen, Erinnerung an offene To-dos, Schleifen-Schutz,
//! Sperre vor jeder Anfrage, Neustart („Agent-Lauf unterbrochen“) und die Subagenten eines Chats. Die Daten stehen in
//! [`super::agent_mode`]; hier die Methoden auf [`ChatState`]. Den Hub (Anfragen, Ausführung, Speichern) erreicht nur
//! [`super::driver`].

use super::agent_mode::{self, AgentLimits, AgentRun, ChatMode, LoopGuard, RunState, SubStatus, SubType, SubagentInfo};
use super::session::{CallState, ChatState, Decision};
use super::store::{ChatEvent, ChatFile, ChatMsg, Role, ToolCall};
use super::tools::ToolResult;
use crate::state::{self, ChatMeta};
use std::sync::mpsc::SyncSender;
use std::time::Instant;

/// Laufzeit-Zustand des Agentenmodus eines Chats (nicht gespeichert; der gespeicherte Stand ist `ChatFile::agent_run`).
#[derive(Default)]
pub struct AgentRt {
    /// Warum der Agentenmodus gerade nicht geht (setzt der Hub je Bild; `None` = geht). Schalter ausgegraut mit Grund.
    pub gate: Option<String>,
    /// llama.cpp unter 64K je Platz: Text des Knopfs „Kontext auf 64K“ (mit Mehrbedarf an Speicher).
    pub gate_64k: Option<String>,
    /// Höchstzahl der Werkzeugaufrufe je Aufgabe (`agent_max_steps` des Modells; setzt der Hub, für die Anzeige).
    pub max_steps: u32,
    /// Fenster der letzten Aufrufe (Schleifen-Schutz).
    pub guard: LoopGuard,
    /// Letzte Zeitmessung (aktive Zeit ohne Warten auf Freigaben).
    pub tick: Option<Instant>,
    /// Subagenten dieses Chats (laufende, wartende und fertige dieser Sitzung).
    pub subs: Vec<SubRun>,
    /// Angehalten an einer Grenze der Aufgabe: „Weiter“ gibt noch einmal so viel frei.
    pub limit_pause: bool,
}

/// Stand eines Subagenten zur Laufzeit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubPhase {
    /// Wartet auf einen freien Platz (nacheinander bzw. höchstens N gleichzeitig).
    Queued,
    Running,
    /// Fertig; der Bericht ging an den Hauptagenten.
    Finished,
}

/// Ein Subagent: eigener Chat-Zustand (frischer Kontext), Antwortkanal für den wartenden `run_subagent`-Aufruf.
pub struct SubRun {
    pub n: u32,
    pub kind: SubType,
    pub chat: Box<ChatState>,
    pub reply: Option<SyncSender<ToolResult>>,
    pub phase: SubPhase,
    /// llama.cpp-Platz (`id_slot`), solange er läuft.
    pub slot: Option<i32>,
    /// Modell des Subagenten.
    pub meta: ChatMeta,
    /// Aufgabe samt genannten Dateien (erste Nachricht).
    pub task: String,
    /// Hinweis zum Modell (z. B. „anderes Modell nicht möglich – das des Chats“).
    pub note: Option<String>,
    /// Tokens, die schon in den Lauf des Hauptagenten gezählt sind.
    counted: u64,
}

impl SubRun {
    /// Wartet ein Aufruf dieses Subagenten auf Freigabe?
    pub fn awaiting_approval(&self) -> bool {
        self.phase == SubPhase::Running && self.chat.awaiting_approval()
    }
    /// Letzter Schritt (für die Zeile im Chat): letzter Werkzeugaufruf bzw. „antwortet“.
    pub fn last_step(&self) -> Option<String> {
        let m = self.chat.messages().iter().rev().find(|m| m.role == Role::Assistant && !m.tool_calls.is_empty())?;
        let c = m.tool_calls.last()?;
        Some(match super::agent::target(c, state::lang()) {
            Some(t) => format!("{} {t}", c.name),
            None => c.name.clone(),
        })
    }
}

impl ChatState {
    /// Steht der Chat im Agentenmodus?
    pub fn agent_on(&self) -> bool {
        self.file.mode == ChatMode::Agent
    }

    /// Modus umschalten (Schalter *Chat | Agent*). Nicht während einer Runde. `true`, wenn er sich geändert hat.
    pub fn set_mode(&mut self, mode: ChatMode) -> bool {
        if self.file.mode == mode || self.busy() {
            return false;
        }
        self.file.mode = mode;
        self.touch();
        true
    }

    /// Schalter „Im Projektordner ohne Nachfrage“.
    pub fn set_auto_edit(&mut self, on: bool) {
        if self.file.auto_edit != on {
            self.file.auto_edit = on;
            self.touch();
        }
    }

    /// Grenzen je Aufgabe (gelten für den laufenden und die nächsten Läufe).
    pub fn set_limits(&mut self, limits: AgentLimits) {
        let run = self.file.agent_run.get_or_insert_with(|| AgentRun { state: RunState::Done, grants: 1, ..AgentRun::default() });
        if run.limits != limits {
            run.limits = limits;
            self.touch();
        }
    }

    /// Grenzen je Aufgabe (des letzten bzw. laufenden Laufs).
    pub fn limits(&self) -> AgentLimits {
        self.file.agent_run.as_ref().map(|r| r.limits).unwrap_or_default()
    }

    /// Neue Aufgabe im Agentenmodus (beim Senden): Lauf beginnen, Grenzen bleiben.
    pub(super) fn agent_run_begin(&mut self) {
        if !self.agent_on() {
            return;
        }
        let limits = self.limits();
        self.file.agent_run = Some(AgentRun::start(limits, false));
        self.agent.guard.reset();
        self.agent.tick = None;
        self.agent.limit_pause = false;
    }

    /// Der Lauf kam über MCP (`send_chat_message`): dann fragt jedes Schreiben nach.
    pub fn mark_run_mcp(&mut self) {
        if let Some(r) = self.file.agent_run.as_mut().filter(|r| r.state.open()) {
            r.mcp = true;
            self.touch();
        }
    }

    /// Kam der laufende Lauf über MCP?
    pub fn run_from_mcp(&self) -> bool {
        self.file.agent_run.as_ref().is_some_and(|r| r.mcp && r.state.open())
    }

    /// Je Bild (Hub): aktive Zeit messen (ohne Warten auf Freigaben und Antworten des Nutzers), Schritte übernehmen.
    pub fn agent_tick(&mut self) {
        let now = Instant::now();
        let active = self.busy() && !self.awaiting_approval() && !self.awaiting_answer() && !self.paused;
        let last = self.agent.tick.replace(now);
        let (steps, grants) = (self.steps, self.grants);
        let Some(run) = self.file.agent_run.as_mut().filter(|r| r.state == RunState::Running) else { return };
        if active {
            if let Some(t) = last {
                run.active_ms += now.duration_since(t).as_millis() as u64;
            }
        }
        if run.steps != steps || run.grants != grants {
            run.steps = steps;
            run.grants = grants;
            self.touch();
        }
    }

    /// Tokens einer Antwort zählen (Statistik), Subagenten eingeschlossen.
    pub(super) fn agent_count_tokens(&mut self, n: u64) {
        if let Some(run) = self.file.agent_run.as_mut().filter(|r| r.state.open()) {
            run.tokens += n;
        }
    }

    /// Vor jedem Schritt: Grenze der Aufgabe erreicht? Dann anhalten (mit „Weiter“). `true` = angehalten.
    pub(super) fn agent_limit_check(&mut self) -> bool {
        let Some(run) = self.file.agent_run.as_ref().filter(|r| r.state == RunState::Running && self.agent_on()) else { return false };
        let Some(reason) = run.limit_reached() else { return false };
        self.agent.limit_pause = true;
        self.agent_pause(reason);
        true
    }

    /// Anhalten mit Grund (Sperre, Grenze, Schleife) – Lauf bleibt offen, „Weiter“ macht weiter.
    pub(super) fn agent_pause(&mut self, reason: String) {
        if let Some(run) = self.file.agent_run.as_mut().filter(|r| r.state.open()) {
            run.state = RunState::Paused;
            run.pause_reason = Some(reason.clone());
        }
        self.paused = true;
        self.pause_note = Some(reason);
        self.touch();
    }

    /// Die Anfrage darf nicht starten (unter 64K, keine Werkzeuge): anhalten; „Weiter“ startet sie erneut, wenn die
    /// Bedingungen wieder gelten. Der Chat bleibt im Agentenmodus.
    pub(super) fn agent_blocked(&mut self, reason: String) {
        self.next_request = true;
        self.step_executed = true;
        self.agent_pause(reason);
    }

    /// „Weiter“: Schleifen-Fenster neu, Grenze noch einmal freigegeben, Lauf wieder „läuft“.
    pub(super) fn agent_resumed(&mut self) {
        self.agent.guard.reset();
        let limit = std::mem::take(&mut self.agent.limit_pause);
        if let Some(run) = self.file.agent_run.as_mut().filter(|r| r.state.open()) {
            run.state = RunState::Running;
            run.pause_reason = None;
            if limit {
                // Noch einmal so viel ab jetzt.
                if let Some(t) = run.limits.tokens {
                    run.limits.tokens = Some(run.tokens.max(t).saturating_add(t));
                }
                if let Some(m) = run.limits.minutes {
                    let used = (run.active_ms / 60_000) as u32;
                    run.limits.minutes = Some(used.max(m).saturating_add(m));
                }
            }
        }
        self.agent.tick = None;
    }

    /// Die Antwort endete nur mit Text: Ende des Laufs – außer es gibt offene To-dos und die eine Erinnerung ist noch
    /// nicht gesendet; dann bekommt das Modell sie und die Runde geht weiter.
    pub(super) fn agent_round_ended(&mut self) {
        if !self.agent_on() {
            return;
        }
        let Some(run) = self.file.agent_run.as_ref().filter(|r| r.state.open()) else { return };
        if !run.reminded && !self.has_error() {
            if let Some(text) = agent_mode::reminder_text(&self.file.todos) {
                let mut m = ChatMsg::new(Role::System, text.clone());
                m.event = Some(ChatEvent { kind: agent_mode::REMINDER_EVENT.into(), command: text, state: "reminder".into(), ..ChatEvent::default() });
                let at = self.file.messages.len();
                self.file.messages.push(m);
                if let Some(r) = self.file.agent_run.as_mut() {
                    r.reminded = true;
                }
                self.next_request = true;
                self.step_executed = true;
                self.follow = true;
                self.changed_from = self.changed_from.min(at);
                self.touch();
                return;
            }
        }
        if let Some(r) = self.file.agent_run.as_mut() {
            r.state = RunState::Done;
            r.pause_reason = None;
        }
        self.touch();
    }

    /// Die Antwort brach mit einem Fehler ab: der Lauf wartet („Wiederholen“ macht weiter).
    pub(super) fn agent_error(&mut self, e: &str) {
        if let Some(run) = self.file.agent_run.as_mut().filter(|r| r.state == RunState::Running && self.file.mode == ChatMode::Agent) {
            run.state = RunState::Paused;
            run.pause_reason = Some(crate::mcp::short(e, 300));
        }
    }

    /// Weiter nach einem Fehler (Wiederholen, Neu erzeugen): der Lauf läuft wieder.
    pub(super) fn agent_retry(&mut self) {
        if let Some(run) = self.file.agent_run.as_mut().filter(|r| r.state == RunState::Paused) {
            run.state = RunState::Running;
            run.pause_reason = None;
        }
    }

    /// Stopp im Chat: der Lauf endet, alle Subagenten halten an.
    pub(super) fn agent_stopped(&mut self) {
        for i in 0..self.agent.subs.len() {
            if self.agent.subs[i].phase != SubPhase::Finished {
                self.finish_sub(i, Some(SubStatus::Stopped));
            }
        }
        if let Some(run) = self.file.agent_run.as_mut().filter(|r| r.state.open()) {
            run.state = RunState::Stopped;
            run.pause_reason = None;
            self.touch();
        }
    }

    /// Nach dem Laden: ein offener Lauf ist „unterbrochen“ (läuft nie von selbst weiter), laufende Subagenten gelten
    /// als angehalten.
    pub(super) fn agent_restore(&mut self) {
        let mut changed = false;
        if let Some(run) = self.file.agent_run.as_mut().filter(|r| matches!(r.state, RunState::Running | RunState::Paused)) {
            run.state = RunState::Interrupted;
            changed = true;
        }
        for s in self.file.subagents.iter_mut().filter(|s| s.status == SubStatus::Running) {
            s.status = SubStatus::Stopped;
            changed = true;
        }
        if changed {
            self.touch();
        }
    }

    /// Ist der Lauf nach einem Neustart unterbrochen (Hinweis „Fortsetzen / Beenden“)?
    pub fn run_interrupted(&self) -> bool {
        self.file.agent_run.as_ref().is_some_and(|r| r.state == RunState::Interrupted)
    }

    /// „Fortsetzen“ nach einem Neustart: Schritte und Freigaben wie gespeichert, die nächste Anfrage startet.
    pub fn resume_interrupted(&mut self) -> bool {
        if !self.run_interrupted() || self.busy() {
            return false;
        }
        let Some(run) = self.file.agent_run.as_mut() else { return false };
        run.state = RunState::Running;
        run.pause_reason = None;
        self.steps = run.steps;
        self.grants = run.grants.max(1);
        self.paused = false;
        self.pause_note = None;
        self.queue_request();
        self.agent.tick = None;
        self.touch();
        true
    }

    /// Anhalten von außen (`stop_chat`, #328): laufende bzw. angehaltene Runde samt Subagenten beenden, einen nach einem
    /// Neustart unterbrochenen Lauf beenden. `true`, wenn etwas lief.
    pub fn stop_run(&mut self) -> bool {
        if self.busy() || self.paused {
            self.stop();
            self.paused = false;
            self.pause_note = None;
            self.touch();
            return true;
        }
        self.end_interrupted()
    }

    /// „Beenden“ nach einem Neustart.
    pub fn end_interrupted(&mut self) -> bool {
        let Some(run) = self.file.agent_run.as_mut().filter(|r| r.state == RunState::Interrupted) else { return false };
        run.state = RunState::Stopped;
        self.touch();
        true
    }

    // ---------- Subagenten ----------

    /// Wartet ein Aufruf eines Subagenten auf Freigabe?
    pub fn sub_awaiting_approval(&self) -> bool {
        self.agent.subs.iter().any(SubRun::awaiting_approval)
    }

    /// Subagent `n`.
    pub fn sub(&self, n: u32) -> Option<&SubRun> {
        self.agent.subs.iter().find(|s| s.n == n)
    }

    /// Subagent zu einem `run_subagent`-Aufruf anlegen (wartet auf seinen Platz). `reply` bekommt den Bericht.
    pub fn spawn_sub(&mut self, call: &ToolCall, reply: SyncSender<ToolResult>, meta: ChatMeta, note: Option<String>, parent_id: u64) -> Result<u32, String> {
        let (kind, task, files) = agent_mode::parse_args(&call.arguments)?;
        let n = self.file.subagents.iter().map(|s| s.n).max().unwrap_or(0) + 1;
        let first = agent_mode::sub_task_message(&task, &files);
        let file = ChatFile { mode: ChatMode::Agent, parent: Some(parent_id), always_allow: self.file.always_allow.clone(), agent_run: Some(AgentRun::start(AgentLimits::default(), self.run_from_mcp())), ..ChatFile::default() };
        let mut chat = ChatState::new(file, None);
        chat.call_prefix = Some(format!("s{n}_"));
        chat.file_checks_inline = self.file_checks_inline;
        self.file.subagents.push(SubagentInfo { n, kind, task, model: meta.model.clone(), status: SubStatus::Running, file: agent_mode::sub_file_name(parent_id, n), call_id: call.id.clone(), ..SubagentInfo::default() });
        self.agent.subs.push(SubRun { n, kind, chat: Box::new(chat), reply: Some(reply), phase: SubPhase::Queued, slot: None, meta, task: first, note, counted: 0 });
        self.touch();
        Ok(n)
    }

    /// Weitere `run_subagent`-Aufrufe direkt hinter dem ersten (derselben Antwort) gleich mit starten, damit sie zusammen
    /// laufen: sie zählen als Schritte und warten mit eigenem Kanal. Gibt (Kennung, Aufruf) zurück.
    pub fn take_following_subagent_calls(&mut self, policy: &super::tools::ToolPolicy) -> Vec<ToolCall> {
        let mut out = Vec::new();
        let limit = policy.cfg.agent_steps().saturating_mul(self.grants);
        for k in 1..self.calls.len() {
            let p = &self.calls[k];
            if p.call.name != agent_mode::RUN_SUBAGENT || p.state != CallState::Queued || self.steps >= limit {
                break;
            }
            if policy.check(&p.call).is_err() {
                break;
            }
            self.steps += 1;
            self.calls[k].state = CallState::Running;
            out.push(self.calls[k].call.clone());
        }
        if !out.is_empty() {
            self.touch();
        }
        out
    }

    /// Ergebnis-Kanal eines schon gestarteten (laufenden) Aufrufs setzen.
    pub fn attach_call(&mut self, call_id: &str, rx: std::sync::mpsc::Receiver<ToolResult>) {
        if let Some(p) = self.calls.iter_mut().find(|p| p.call.id == call_id && p.state == CallState::Running) {
            p.set_rx(rx);
        }
    }

    /// Subagent beenden: Bericht bauen (letzte Antwort, Status, Schritte, geänderte Dateien, Tokens), an den wartenden
    /// Aufruf schicken, im Chat vermerken. `status = None`: aus seinem Zustand (fertig, Fehler, Höchstzahl).
    pub fn finish_sub(&mut self, i: usize, status: Option<SubStatus>) {
        let Some(s) = self.agent.subs.get_mut(i) else { return };
        if s.phase == SubPhase::Finished {
            return;
        }
        if status == Some(SubStatus::Stopped) {
            s.chat.stop();
        }
        let status = status.unwrap_or_else(|| {
            if s.chat.has_error() {
                SubStatus::Error
            } else if s.chat.paused {
                SubStatus::Limit
            } else {
                SubStatus::Done
            }
        });
        let msgs = s.chat.messages();
        let last = msgs.iter().rev().find(|m| m.role == Role::Assistant && (!m.content.trim().is_empty() || m.error.is_some()));
        let mut report = last.map(|m| if m.content.trim().is_empty() { m.error.clone().unwrap_or_default() } else { m.content.clone() }).unwrap_or_default();
        if status == SubStatus::Limit {
            if let Some(n) = &s.chat.pause_note {
                report = format!("{report}\n[stopped: {n}]");
            } else {
                report = format!("{report}\n[stopped: step limit reached]");
            }
        }
        let steps = s.chat.steps;
        let tokens = s.chat.file.agent_run.as_ref().map_or(0, |r| r.tokens);
        let files_changed = agent_mode::files_changed(msgs);
        s.phase = SubPhase::Finished;
        s.slot = None;
        if let Some(r) = s.chat.file.agent_run.as_mut() {
            r.state = if status == SubStatus::Stopped { RunState::Stopped } else { RunState::Done };
        }
        s.chat.paused = false;
        s.chat.touch();
        let n = s.n;
        let reply = s.reply.take();
        let Some(info) = self.file.subagents.iter_mut().find(|x| x.n == n) else { return };
        info.status = status;
        info.report = agent_mode::cap_report(&report);
        info.steps = steps;
        info.tokens = tokens;
        info.files_changed = files_changed;
        let json = agent_mode::report_json(info);
        if let Some(tx) = reply {
            let _ = tx.try_send(Ok(json));
        }
        self.touch();
    }

    /// Eigener Stopp eines Subagenten (Knopf an seinem Block): sein Bericht geht mit Status `stopped` an den Hauptagenten.
    pub fn stop_sub(&mut self, n: u32) -> bool {
        let Some(i) = self.agent.subs.iter().position(|s| s.n == n && s.phase != SubPhase::Finished) else { return false };
        self.finish_sub(i, Some(SubStatus::Stopped));
        true
    }

    /// Ist Subagent `i` fertig (gestartet, Runde zu Ende oder angehalten)?
    pub fn sub_done(&self, i: usize) -> bool {
        let Some(s) = self.agent.subs.get(i) else { return false };
        s.phase == SubPhase::Running && !s.chat.messages().is_empty() && !s.chat.streaming() && (s.chat.paused || !s.chat.busy()) && !s.chat.events_pending()
    }

    /// Tokens der Subagenten in den Lauf des Hauptagenten übernehmen (nach jeder Antwort).
    pub fn count_sub_tokens(&mut self) {
        let mut add = 0;
        for s in &mut self.agent.subs {
            let t = s.chat.file.agent_run.as_ref().map_or(0, |r| r.tokens);
            if t > s.counted {
                add += t - s.counted;
                s.counted = t;
            }
        }
        if add > 0 {
            self.agent_count_tokens(add);
        }
    }

    /// Entscheidung zu einem wartenden Aufruf eines Subagenten (Freigaben erscheinen im Chat des Hauptagenten). „Immer“
    /// gilt auch für den Hauptagenten (seine dauerhaften Freigaben gelten für die Subagenten).
    pub(super) fn decide_sub(&mut self, call_id: &str, d: Decision) -> bool {
        let Some(s) = self.agent.subs.iter_mut().find(|s| s.phase == SubPhase::Running && s.chat.pending_approval().is_some_and(|c| c.id == call_id)) else { return false };
        let before = s.chat.file.always_allow.len();
        if !s.chat.decide(call_id, d) {
            return false;
        }
        let new: Vec<_> = s.chat.file.always_allow[before..].to_vec();
        for r in new {
            if !self.file.always_allow.contains(&r) {
                self.file.always_allow.push(r);
            }
        }
        self.touch();
        true
    }

    /// Aufruf eines Subagenten, der auf Freigabe wartet: (Nummer, Art, Aufruf).
    pub fn sub_pending_approval(&self) -> Option<(u32, SubType, &ToolCall)> {
        self.agent.subs.iter().filter(|s| s.phase == SubPhase::Running).find_map(|s| s.chat.pending_approval().map(|c| (s.n, s.kind, c)))
    }

    /// Verläufe der Subagenten (nach dem Laden des Chats): fertige Subagenten zum Aufklappen.
    pub fn load_subs(&mut self, files: Vec<(u32, ChatFile)>) {
        for (n, f) in files {
            let Some(info) = self.file.subagents.iter().find(|s| s.n == n) else { continue };
            if self.agent.subs.iter().any(|s| s.n == n) {
                continue;
            }
            let (kind, model) = (info.kind, info.model.clone());
            let chat = ChatState::new(f, None);
            chat.mark_saved();
            self.agent.subs.push(SubRun { n, kind, chat: Box::new(chat), reply: None, phase: SubPhase::Finished, slot: None, meta: ChatMeta { server: String::new(), model }, task: String::new(), note: None, counted: u64::MAX });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::agent_mode::{AgentLimits, ChatMode, RunState};
    use crate::chat::store::{ChatTodo, TodoStatus};

    fn agent_chat() -> ChatState {
        ChatState::new(ChatFile { mode: ChatMode::Agent, ..ChatFile::default() }, None)
    }

    #[test]
    fn a_restart_interrupts_an_open_run_and_stops_running_subagents() {
        let mut f = ChatFile { mode: ChatMode::Agent, agent_run: Some(AgentRun::start(AgentLimits::default(), false)), ..ChatFile::default() };
        f.subagents.push(SubagentInfo { n: 1, status: SubStatus::Running, ..SubagentInfo::default() });
        let mut c = ChatState::new(f, None);
        assert!(c.run_interrupted() && c.file.subagents[0].status == SubStatus::Stopped);
        assert!(!c.busy(), "läuft nie von selbst weiter");
        c.file.agent_run.as_mut().unwrap().steps = 7;
        assert!(c.resume_interrupted());
        assert_eq!((c.steps, c.file.agent_run.as_ref().unwrap().state), (7, RunState::Running));
        assert!(c.busy(), "Fortsetzen startet die nächste Anfrage");
        let mut c = ChatState::new(ChatFile { mode: ChatMode::Agent, agent_run: Some(AgentRun::start(AgentLimits::default(), false)), ..ChatFile::default() }, None);
        assert!(c.end_interrupted() && c.file.agent_run.as_ref().unwrap().state == RunState::Stopped);
    }

    #[test]
    fn a_text_answer_ends_the_run_unless_todos_are_open_then_one_reminder() {
        let mut c = agent_chat();
        c.agent_run_begin();
        c.file.todos = vec![ChatTodo { content: "write tests".into(), status: TodoStatus::InProgress }, ChatTodo { content: "done".into(), status: TodoStatus::Completed }];
        c.agent_round_ended();
        let last = c.messages().last().unwrap();
        assert!(last.event.as_ref().is_some_and(|e| e.kind == agent_mode::REMINDER_EVENT) && last.content.contains("write tests") && !last.content.contains("done;"));
        assert!(c.busy(), "nach der Erinnerung geht die Runde weiter");
        c.next_request = false;
        c.agent_round_ended();
        assert_eq!(c.file.agent_run.as_ref().unwrap().state, RunState::Done, "höchstens eine Erinnerung");
        // Ohne offene To-dos endet der Lauf gleich.
        let mut c = agent_chat();
        c.agent_run_begin();
        c.agent_round_ended();
        assert_eq!(c.file.agent_run.as_ref().unwrap().state, RunState::Done);
    }

    #[test]
    fn limits_pause_and_continue_grants_them_again() {
        let mut c = agent_chat();
        c.set_limits(AgentLimits { tokens: Some(100), minutes: None });
        c.agent_run_begin();
        assert!(!c.agent_limit_check());
        c.agent_count_tokens(150);
        assert!(c.agent_limit_check() && c.paused && c.pause_note.as_deref().is_some_and(|n| n.contains("100")));
        assert_eq!(c.file.agent_run.as_ref().unwrap().state, RunState::Paused);
        assert!(c.resume());
        assert!(!c.agent_limit_check(), "Weiter gibt die Grenze noch einmal frei");
        assert_eq!(c.limits().tokens, Some(250));
    }
}
