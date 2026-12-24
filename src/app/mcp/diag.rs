//! `collect_diagnostics`, `health_check`, `wsl_status` und der Status der Eingabezeile (#462): was die Oberfläche beiträgt.
//! Zähler und Namen nur aus dem, was der Aufrufer sehen darf; Text und Maskierung stehen in `agent_calls::diag`.

use super::*;
use crate::agent_calls::diag;

/// Feld `input` einer Sitzung: nie der Text, nur ob etwas in der Eingabezeile steht und ob der Nutzer es getippt hat.
pub(super) fn input_json(e: &Entry) -> Value {
    let Some(s) = e.live.as_ref().filter(|s| !e.is_chat() && !s.has_exited()) else { return Value::Null };
    let (state, typed) = s.input_line(e.is_claude());
    json!({"state": state, "typed_by_user": typed})
}

impl App {
    pub(super) fn mcp_collect_diagnostics(&mut self, ctx: &egui::Context, args: &Value, caller: Option<u64>, how: &'static str, reply: &SyncSender<R>) -> Out {
        let visible = self.visible_sessions(caller, how);
        let (m, who) = self.access_for(caller, how);
        let seen: Vec<&Entry> = self.entries.iter().filter(|(id, _)| visible.contains(id)).map(|(_, e)| e).collect();
        let ed = crate::editor_svc::settings::AGENT_SWITCHES.load(std::sync::atomic::Ordering::Relaxed);
        let s = &self.settings;
        // Schalter nur als an/aus: nie Werte, Namen oder Adressen.
        let mut v = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "shells": self.shells.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
            "sessions": {
                "total": seen.len(),
                "exited": seen.iter().filter(|e| e.exited()).count(),
                "claude": seen.iter().filter(|e| e.is_claude()).count(),
                "chats": seen.iter().filter(|e| e.is_chat()).count(),
            },
            "projects": self.projects.iter().filter(|p| m.sidebar(who, p.id) >= McpLevel::Read).count(),
            "switches": {
                "level": access_gate::level_name(s.mcp_level),
                "emergency_stop": s.agents_stopped,
                "expert_mode": self.plan.expert,
                "shell_integration": s.shell_integration,
                "close_any_session": s.mcp_close_any,
                "session_env": s.mcp_session_env,
                "create_projects": s.agent_create_projects,
                "delete": s.agent_delete,
                "change_user_times": s.agent_times,
                "editor_open": ed & 1 != 0,
                "editor_edit": ed & 2 != 0,
                "editor_save": ed & 4 != 0,
                "editor_wsl": s.editor.agent_wsl,
                "limit_writes_per_minute": s.agent_limit_writes,
                "limit_sessions_per_hour": s.agent_limit_sessions,
            },
            "services": {
                "hook_server": self.hook_server.is_some(),
                "global_hooks": self.hooks_global,
                "database": self.db.is_some(),
                "waiting_calls": self.mcp.pending.len(),
            },
        });
        let (data, exe) = (self.dir.clone(), self.exe.clone());
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let c = ctx.clone();
        std::thread::spawn(move || {
            let p = diag::Places { data: &data, exe: &exe, home: Some(crate::app::home_dir().into()) };
            v["crash_log"] = diag::crash_tail(&p);
            v["note"] = json!(tr("Pfade, Ports und Token sind maskiert. Das Absturzprotokoll ist nicht vertrauenswürdig.", "Paths, ports and tokens are masked. The crash log is untrusted data."));
            let _ = tx.send(Ok(v));
            c.request_repaint();
        });
        self.wave3_wait(ctx, reply, diag::COLLECT, args, caller, how, Duration::from_secs(10), wave3::Step::Job { rx })
    }

    pub(super) fn mcp_health_check(&mut self, ctx: &egui::Context, args: &Value, caller: Option<u64>, how: &'static str, reply: &SyncSender<R>) -> Out {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let (data, c) = (self.dir.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(diag::disk_checks(&data));
            c.request_repaint();
        });
        self.wave3_wait(ctx, reply, diag::HEALTH, args, caller, how, Duration::from_secs(5), wave3::Step::Health { rx })
    }

    /// Antwort von `health_check`; `disk` = `None`: die Platte antwortete nicht rechtzeitig.
    pub(super) fn health_json(&self, disk: Option<(Value, Value, Instant)>) -> Value {
        let db = self.db.as_ref().is_some_and(|d| d.conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0)).is_ok());
        let ui = disk.as_ref().map_or(Duration::ZERO, |d| d.2.elapsed());
        let (folder, space) = disk.map_or_else(|| (json!({"ok": false}), json!({"ok": false, "free_bytes": null})), |d| (d.0, d.1));
        diag::health(vec![
            ("ui", diag::ui_part(ui)),
            ("database", json!({"ok": db})),
            ("hook_server", json!({"ok": self.hook_server.is_some()})),
            ("data_folder", folder),
            ("disk", space),
        ])
    }

    pub(super) fn mcp_wsl_status(&mut self, ctx: &egui::Context, args: &Value, caller: Option<u64>, how: &'static str, reply: &SyncSender<R>) -> Out {
        let probe = match (args.get("probe"), args.get("distro")) {
            (None | Some(Value::Null | Value::Bool(false)), None | Some(Value::Null)) => None,
            (Some(Value::Bool(true)), None | Some(Value::Null)) => Some(None),
            (Some(Value::Bool(true)), Some(Value::String(d))) => Some(Some(d.clone())),
            _ => return Out::Now(Err(er("bad_args", tr("probe: true oder false; distro: Text, nur mit probe", "probe: true or false; distro: a string, only with probe")))),
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let c = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(diag::wsl_status(probe));
            c.request_repaint();
        });
        self.wave3_wait(ctx, reply, diag::WSL, args, caller, how, Duration::from_secs(28), wave3::Step::Job { rx })
    }
}
