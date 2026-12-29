//! MCP `pdf_tool` (#524): Prüfungen des Hubs und Start im Hilfsthread. Argumente, Regeln und Antwort stehen rein in
//! `pdf_tools::agent`; hier kommt dazu, was nur der Hub weiß: Datenordner, gesperrte und nur lesbare Projekte, der
//! Ordner der ocrs-Modelle und der Abbruch durch den Aufrufer. Die Stufe *Steuern* („Allgemein“) prüft der Hub vorher
//! wie bei jedem Werkzeug.

use super::*;
use crate::pdf_tools::agent::{self as pdf_agent, AgentError};

impl App {
    /// Ordner der Projekte, die der Agent nur lesen darf: dort schreibt `pdf_tool` nichts daneben.
    fn read_only_folders(&self, caller: Option<u64>, how: &str) -> Vec<String> {
        let (m, who) = self.access_for(caller, how);
        let ro: HashSet<u64> = self.projects.iter().filter(|p| m.sidebar(who, p.id) == McpLevel::Read).map(|p| p.id).collect();
        let mut out: Vec<String> = self.projects.iter().filter(|p| ro.contains(&p.id)).map(|p| p.folder.clone()).collect();
        out.extend(self.entries.values().filter(|e| ro.contains(&e.meta.project)).map(|e| e.cwd_now()));
        out.retain(|f| !f.trim().is_empty());
        out
    }

    /// `pdf_tool` starten: prüfen, dann im Hilfsthread laufen lassen (Antwort in einem späteren Bild).
    pub(super) fn mcp_pdf_tool(&mut self, ctx: &egui::Context, args: &Value, caller: Option<u64>, how: &'static str, reply: &SyncSender<R>, tool: &str) -> Out {
        let models = crate::pdf_tools::ocr_models::dir(&self.settings.image_gen.models_root(&self.dir));
        let mut plan = match pdf_agent::plan(args, Some(models)) {
            Ok(p) => p,
            Err(e) => return Out::Now(Err(e)),
        };
        // Aus einem Chat (Security-Review 3.11.0 N6): dieselben Ordner-, Sperr- und Sensibel-Regeln wie die
        // Datei-Werkzeuge des Chats; danach gelten die Regeln unten zusätzlich.
        if how == "chat"
            && let Some(chat) = caller
        {
            let env = self.agent_env(chat);
            let memory_blocked = self.entries.get(&chat).and_then(|e| e.chat.as_ref()).is_some_and(|c| c.file.memory_blocked);
            match crate::chat::tools::pdf_tool_paths(&plan.job.inputs, &env, memory_blocked) {
                Ok(p) => plan.job.inputs = p,
                Err(e) => return Out::Now(Err(e)),
            }
        }
        let locked = self.locked_folders(caller, how);
        let read_only = self.read_only_folders(caller, how);
        let data = self.dir.clone();
        let blocked = |p: &std::path::Path| -> Option<AgentError> {
            if crate::save_actions::is_inside(p, &data) || crate::save_actions::is_inside(&crate::save_actions::copy::normalize(p), &data) {
                return Some(er("forbidden", tr("Dateien im Datenordner von Paneldeck sind für Agenten tabu.", "Files in Paneldeck's data folder are off limits for agents.")));
            }
            if access_gate::path_hidden(p, &locked) {
                return Some(crate::access::locked_error());
            }
            if access_gate::path_hidden(p, &read_only) {
                return Some(mcp::errors::er("forbidden", "project_level", tr("Dieses Projekt ist für dich nur lesbar – pdf_tool schreibt neue Dateien neben die Quelle.", "This project is read-only for you – pdf_tool writes new files next to the source.")));
            }
            None
        };
        if let Err(e) = pdf_agent::check_inputs(&mut plan.job, &blocked) {
            return Out::Now(Err(e));
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let cancel = self.mcp.cur_cancel.clone();
        let ctx2 = ctx.clone();
        let timeout = plan.timeout;
        std::thread::spawn(move || {
            let r = pdf_agent::run_blocking(&plan.job, timeout, cancel.as_deref());
            let _ = tx.send(r);
            ctx2.request_repaint();
        });
        self.mcp.pending.push(PendingMcp {
            reply: reply.clone(),
            tool: tool.to_string(),
            args: args.clone(),
            caller,
            how,
            session: 0,
            // Der Hilfsthread bricht selbst nach `timeout` ab; die Frist hier ist nur die Sicherung.
            deadline: Instant::now() + timeout + Duration::from_secs(30),
            req: self.mcp.cur_req.clone(),
            cancel: self.mcp.cur_cancel.clone(),
            kind: Pend::Job { rx },
        });
        ctx.request_repaint_after(Duration::from_millis(100));
        Out::Later
    }
}
