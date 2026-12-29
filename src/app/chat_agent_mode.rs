//! Agentenmodus der lokalen Chats im Hub (#328): Sperre unter 64K, Angaben für die Anfrage (`AgentTurn`), Subagenten
//! (Modell, gleichzeitig oder nacheinander, llama.cpp-Plätze, Verläufe `chats/<id>.sub-<n>.json`) und „Kontext auf 64K“.

use super::App;
use eframe::egui;
use crate::chat::agent_mode::{self, AgentRole, GateReason, SubType};
use crate::chat::backend::AgentTurn;
use crate::chat::{self as chatmod, ChatState};
use crate::llm::ServerKind;
use crate::llm::config::LlmServer;
use crate::llm::llamacpp::manager as lm;
use crate::state::ChatMeta;

/// Kontext je Anfrage für den Agentenmodus: llama.cpp – je Platz des laufenden Servers (`/props`), sonst `-c / -np`;
/// Ollama – das `num_ctx` des Agentenmodus; OpenAI-kompatibel – eigene oder erkannte Länge.
pub(super) fn request_ctx(s: &LlmServer, model: &str) -> Option<u32> {
    if s.kind == ServerKind::LlamaCpp {
        if let Some(n) = lm::manager().status(&lm::Key::new(&s.id, model)).filter(|x| x.phase.active()).and_then(|x| x.n_ctx) {
            return Some(n);
        }
    }
    s.agent_context(model)
}

/// Darf der Agentenmodus mit diesem Modell laufen?
pub(super) fn gate_of(s: Option<&LlmServer>, model: &str) -> Result<(), GateReason> {
    let Some(s) = s else { return Err(GateReason::NoServer) };
    agent_mode::gate(s.tools_supported(model), request_ctx(s, model), s.kind == ServerKind::LlamaCpp)
}

/// Plätze (`-np`) des llama.cpp-Modells (1 ohne Angabe).
fn llama_slots(s: &LlmServer, model: &str) -> u32 {
    s.model_cfg(model).llamacpp.and_then(|o| o.parallel).unwrap_or(1).max(1)
}

/// Kontext für „Kontext auf 64K“: 64K je Platz (`-c` = 64K × Plätze), nie weniger als bisher.
pub(super) fn context_64k(s: &LlmServer, model: &str) -> u32 {
    let slots = llama_slots(s, model);
    (agent_mode::MIN_CONTEXT * slots).max(s.llama_ctx_now(model))
}

/// Mehrbedarf an Speicher für den KV-Cache bei „Kontext auf 64K“ (aus dem GGUF-Kopf; `None` = unbekannt).
pub(super) fn context_64k_extra(s: &LlmServer, model: &str) -> Option<u64> {
    let info = crate::llm::llamacpp::file_info_now(s, model)?;
    let o = s.model_cfg(model).llamacpp.unwrap_or_default();
    let (k, v) = (o.cache_type_k.as_deref(), o.cache_type_v.as_deref());
    let now = s.llama_ctx_now(model);
    let new = context_64k(s, model);
    Some(crate::llm::llamacpp::memory::kv_bytes(&info, new, k, v)?.saturating_sub(crate::llm::llamacpp::memory::kv_bytes(&info, now, k, v)?))
}

/// Text des Knopfs „Kontext auf 64K“: neuer Wert von `-c` und der Mehrbedarf an Speicher (wenn bekannt).
fn button_64k(s: &LlmServer, model: &str, lang: crate::state::Lang) -> String {
    let ctx = context_64k(s, model);
    let extra = context_64k_extra(s, model).map(|b| format!(", +{}", crate::llm::llamacpp::memory::gb(b, lang))).unwrap_or_default();
    format!("{} (-c {}{extra})", lang.t("Kontext auf 64K", "Set context to 64K"), agent_mode::ctx_label(ctx))
}

impl App {
    /// Server des Chats `id` und sein Modell.
    fn chat_server(&self, id: u64) -> Option<(&LlmServer, ChatMeta)> {
        let meta = self.entries.get(&id)?.meta.chat.clone()?;
        let s = self.settings.llm_servers.list.iter().find(|s| s.id == meta.server)?;
        Some((s, meta))
    }

    /// Sperre des Agentenmodus für den Chat `id` (Schalter ausgegraut mit Grund; vor jeder Anfrage geprüft).
    pub(super) fn chat_agent_gate(&self, id: u64) -> Result<(), GateReason> {
        match self.chat_server(id) {
            Some((s, meta)) => gate_of(Some(s), &meta.model),
            None => Err(GateReason::NoServer),
        }
    }

    /// Sperre und Knopf „Kontext auf 64K“ des Chats `id` nachführen (je Bild; ohne Platte).
    pub(super) fn chat_agent_refresh_gate(&mut self, id: u64) {
        let lang = self.settings.language;
        let (gate, b64) = match self.chat_server(id) {
            Some((s, m)) => match gate_of(Some(s), &m.model) {
                Ok(()) => (None, None),
                Err(r) => {
                    let b = matches!(r, GateReason::LlamaContext(_)).then(|| button_64k(s, &m.model, lang));
                    (Some(r.text(lang)), b)
                }
            },
            None => (Some(GateReason::NoServer.text(lang)), None),
        };
        let max_steps = self.chat_server(id).map_or(agent_mode::DEFAULT_MAX_STEPS, |(s, m)| s.model_cfg(&m.model).agent_steps());
        if let Some(c) = self.entries.get_mut(&id).and_then(|e| e.chat.as_mut()) {
            c.agent.gate = gate;
            c.agent.gate_64k = b64;
            c.agent.max_steps = max_steps;
        }
    }

    /// „Kontext auf 64K“: `-c` dauerhaft auf 64K je Platz; ein laufender Server startet neu, sobald nichts mehr antwortet.
    pub(super) fn chat_agent_set_64k(&mut self, id: u64) {
        let Some((s, meta)) = self.chat_server(id) else { return };
        if s.kind != ServerKind::LlamaCpp {
            return;
        }
        let ctx = context_64k(s, &meta.model);
        let server = s.id.clone();
        let lang = self.settings.language;
        let Some(s) = self.settings.llm_servers.list.iter_mut().find(|s| s.id == server) else { return };
        let mut cfg = s.model_cfg(&meta.model);
        cfg.context_length = Some(ctx);
        s.set_model_cfg(cfg);
        if let Ok(spec) = crate::llm::llamacpp::spec_for(s, &meta.model, lang) {
            lm::manager().restart_soon(&lm::Key::new(&server, &meta.model), spec);
        }
        crate::state::save_json(&self.dir.join("settings.json"), &self.settings);
    }

    /// Angaben des Agentenmodus für die Anfrage des Chats `id` (`None` = Chat-Modus). `sub` = Subagent (Art, Modell,
    /// Platz), sonst der Hauptagent.
    pub(super) fn chat_agent_turn(&self, id: u64, sub: Option<(SubType, &ChatMeta, Option<i32>)>) -> Option<AgentTurn> {
        let c = self.entries.get(&id)?.chat.as_ref()?;
        if !c.agent_on() {
            return None;
        }
        let lang = self.settings.language;
        let (role, block, slot) = match sub {
            Some((kind, meta, slot)) => {
                let s = self.settings.llm_servers.list.iter().find(|s| s.id == meta.server);
                (AgentRole::Sub(kind), gate_of(s, &meta.model).err().map(|r| r.text(lang)), slot)
            }
            None => {
                // Platz 0 gehört dem Hauptagenten, wenn Subagenten auf den anderen Plätzen laufen können.
                let slot = self.chat_server(id).filter(|(s, _)| s.kind == ServerKind::LlamaCpp).and_then(|(s, m)| agent_mode::main_slot(self.chat_sub_parallel_of(s, &m.model)));
                (AgentRole::Main, self.chat_agent_gate(id).err().map(|r| r.text(lang)), slot)
            }
        };
        let max_steps = self.chat_server(id).map_or(agent_mode::DEFAULT_MAX_STEPS, |(s, m)| s.model_cfg(&m.model).agent_steps());
        Some(AgentTurn {
            role,
            template: agent_mode::prompt_cached(&self.dir),
            max_steps,
            claude_md: self.settings.chat_agent.claude_md,
            block,
            slot,
            // Über MCP gestartete Läufe fragen immer.
            auto_edit: c.file.auto_edit && !c.run_from_mcp(),
        })
    }

    /// Rolle und „Im Projektordner ohne Nachfrage“ für die Werkzeug-Prüfung des Chats `id` (ohne Platte, je Bild).
    pub(super) fn chat_agent_role(&self, id: u64) -> (Option<AgentRole>, bool) {
        match self.entries.get(&id).and_then(|e| e.chat.as_ref()).filter(|c| c.agent_on()) {
            Some(c) => (Some(AgentRole::Main), c.file.auto_edit && !c.run_from_mcp()),
            None => (None, false),
        }
    }

    /// Wie viele Subagenten mit diesem Modell gleichzeitig laufen (llama.cpp mit ≥ 64K je Platz, sonst 1).
    fn chat_sub_parallel_of(&self, s: &LlmServer, model: &str) -> usize {
        if s.kind != ServerKind::LlamaCpp {
            return 1;
        }
        agent_mode::parallel_limit(Some(llama_slots(s, model)), request_ctx(s, model), self.settings.chat_agent.parallel)
    }

    /// (gleichzeitig, an Plätze binden) für die Subagenten des Chats `id`.
    pub(super) fn chat_sub_parallel(&self, id: u64) -> (usize, bool) {
        match self.chat_server(id) {
            Some((s, m)) => {
                let n = self.chat_sub_parallel_of(s, &m.model);
                (n, n > 1)
            }
            None => (1, false),
        }
    }

    /// Modell eines neuen Subagenten: das der Einstellung für seine Art, wenn es geht (llama.cpp: `max_loaded ≥ 2`, keine
    /// Speicher-Warnung; immer: ≥ 64K und Werkzeuge), sonst das des Chats (mit Hinweis).
    pub(super) fn chat_sub_meta(&self, id: u64, kind: SubType) -> (ChatMeta, Option<String>) {
        let Some((s, meta)) = self.chat_server(id) else { return (ChatMeta::default(), None) };
        let Some(want) = self.settings.chat_agent.model_for(kind).filter(|m| *m != meta.model) else { return (meta, None) };
        let lang = self.settings.language;
        let why = if s.info(want).is_none() && s.model_cfg(want).llamacpp.is_none() {
            Some(lang.t("Modell nicht auf dem Server des Chats", "model not on the chat's server"))
        } else if s.kind == ServerKind::LlamaCpp && s.llamacpp.max_loaded() < 2 {
            Some(lang.t("llama.cpp lädt nur ein Modell zur Zeit", "llama.cpp loads only one model at a time"))
        } else if s.kind == ServerKind::LlamaCpp && lm::manager().status(&lm::Key::new(&s.id, want)).is_some_and(|x| matches!(x.phase, lm::Phase::MemoryWarning(_))) {
            Some(lang.t("Speicher-Warnung", "memory warning"))
        } else if gate_of(Some(s), want).is_err() {
            Some(lang.t("braucht Werkzeuge und mindestens 64K Kontext", "needs tools and at least 64K context"))
        } else {
            None
        };
        match why {
            None => (ChatMeta { server: meta.server.clone(), model: want.to_string() }, None),
            Some(w) => {
                let note = match lang {
                    crate::state::Lang::De => format!("{want} nicht möglich ({w}) – das Modell des Chats"),
                    crate::state::Lang::En => format!("{want} not possible ({w}) – the chat's model"),
                };
                (meta, Some(note))
            }
        }
    }

    /// Anfrage von Subagent `n` des Chats `id`: erste Nachricht (die Aufgabe) bzw. die nächste Anfrage seiner Runde.
    pub(super) fn chat_request_sub(&mut self, ctx: &egui::Context, id: u64, n: u32) {
        let Some(sub) = self.entries.get(&id).and_then(|e| e.chat.as_ref()).and_then(|c| c.sub(n)) else { return };
        let (kind, meta) = (sub.kind, sub.meta.clone());
        // Ein Platz nur auf demselben Server-Prozess (dasselbe Modell wie der Chat).
        let same = self.entries.get(&id).and_then(|e| e.meta.chat.as_ref()).is_some_and(|m| *m == meta);
        let slot = sub.slot.filter(|_| same);
        let mut tcx = self.turn_context(id);
        tcx.agent_mode = self.chat_agent_turn(id, Some((kind, &meta, slot)));
        tcx.plan = None;
        // Wissensdatenbank (#458): nur Explore und Plan dürfen sie lesen – General bekommt weder beigelegte Auszüge noch
        // den Hinweis auf die Such-Werkzeuge.
        if !kind.may_search_knowledge() {
            tcx.knowledge = None;
        }
        let backend = self.chat_backend.clone();
        let rctx = ctx.clone();
        let repaint: chatmod::Repaint = std::sync::Arc::new(move || rctx.request_repaint());
        let Some(c) = self.entries.get_mut(&id).and_then(|e| e.chat.as_mut()) else { return };
        let mcp = c.run_from_mcp();
        let Some(s) = c.agent.subs.iter_mut().find(|s| s.n == n) else { return };
        if s.chat.messages().is_empty() {
            let task = s.task.clone();
            s.chat.send_text(&task, backend.as_ref(), &meta, &tcx, repaint);
            if mcp {
                s.chat.mark_run_mcp();
            }
        } else {
            s.chat.next_request(backend.as_ref(), &meta, &tcx, repaint);
        }
    }

    /// Verlauf eines Subagenten speichern.
    pub(super) fn chat_save_sub(&self, id: u64, n: u32, file: &chatmod::ChatFile) {
        let _ = chatmod::store::save(&chatmod::store::sub_path(&self.dir, id, n), file);
    }

    /// Verläufe der Subagenten eines geladenen Chats (zum Aufklappen der Blöcke).
    pub(super) fn load_chat_subs(dir: &std::path::Path, id: u64, chat: &mut ChatState) {
        let ns: Vec<u32> = chat.file.subagents.iter().map(|s| s.n).collect();
        let files: Vec<(u32, chatmod::ChatFile)> = ns.into_iter().filter_map(|n| {
            let p = chatmod::store::sub_path(dir, id, n);
            p.exists().then(|| (n, chatmod::store::load(&p).0))
        }).collect();
        chat.load_subs(files);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::config::LlmModel;

    #[test]
    fn the_gate_uses_the_context_per_request_of_each_server_kind() {
        let mut s = LlmServer { kind: ServerKind::OpenAi, ..LlmServer::default() };
        s.set_model_cfg(LlmModel { context_length: Some(32768), ..LlmModel::named("m") });
        assert_eq!(gate_of(Some(&s), "m"), Err(GateReason::TooSmall(32768)));
        s.set_model_cfg(LlmModel { context_length: Some(65536), ..LlmModel::named("m") });
        assert_eq!(gate_of(Some(&s), "m"), Ok(()));
        assert_eq!(gate_of(Some(&s), "unknown"), Err(GateReason::UnknownContext), "unbekannt = gesperrt");
        assert_eq!(gate_of(None, "m"), Err(GateReason::NoServer));
    }
}
