//! Agenten-Schnittstelle, Welle 3 (#462): Ausführung in der UI-Schleife. Alles, was wartet, ist ein [`Step`] in
//! `Pend::Wave3`; `poll_mcp` ruft je Bild [`App::wave3_step`] auf.
//!
//! WSL-Dateien im Editor: Regeln → Prüfung auf der Linux-Seite im Hilfsthread → Stufe, Zugriff und Regeln erneut am
//! aufgelösten Pfad → öffnen bzw. speichern (beides im Hintergrund) → Antwort, wenn die Datei geladen bzw. geschrieben ist.

use super::*;
use crate::agent_calls::respath;
use crate::editor_svc::wsl_path::{self, Target};
use std::sync::mpsc::{Receiver, TryRecvError};

/// Frist für Prüfung, Laden und Schreiben in WSL (die Brücke wartet 30 s).
const WSL_TIMEOUT: Duration = Duration::from_secs(28);

type Checked = Result<Target, (String, String)>;

/// Wartender Schritt eines Aufrufs.
pub(super) enum Step {
    /// Prüfung auf der Linux-Seite läuft; `save`: für `editor_save`, sonst `editor_open`.
    WslCheck { rx: Receiver<Checked>, planned: Target, save: bool },
    /// Datei lädt; `reply` = Antwort von `editor_open`, bis auf die Angaben zum Inhalt.
    WslLoad { doc: u64, already: bool },
    /// Datei wird geschrieben.
    WslSave { doc: u64, reply: Value },
    /// Arbeit im Hilfsthread, deren Ergebnis die Antwort ist.
    Job { rx: Receiver<R> },
    /// `health_check`: Prüfungen der Platte laufen.
    Health { rx: Receiver<(Value, Value, Instant)> },
    /// `request_confirmation`: wartet auf den Nutzer (die Frage bleibt nach der Frist offen).
    Confirm { agent: String, digest: [u8; 32] },
}

/// Zustand der Welle 3 in `McpState`.
#[derive(Default)]
pub(in crate::app) struct State {
    /// Fertige Hintergrund-Speicherungen von WSL-Dokumenten, auf die ein Aufruf wartet.
    saves: HashMap<u64, Option<Result<(), String>>>,
    /// Regeln für alle Aufrufe (`envelope`): Schlüssel, Grenzen, Bestätigungen, Folgen von Befehlen.
    pub(super) env: envelope::Envelopes,
}

impl State {
    /// Ein Dokument in WSL wurde geschrieben (oder nicht); merkt es nur, wenn ein Aufruf darauf wartet.
    pub(in crate::app) fn wsl_saved(&mut self, doc: u64, r: Result<(), String>) {
        if let Some(slot) = self.saves.get_mut(&doc) {
            *slot = Some(r);
        }
    }
}

/// `dry_run` gesetzt?
pub(super) fn is_dry(args: &Value) -> bool {
    args.get("dry_run") == Some(&Value::Bool(true))
}

fn timeout_error() -> (String, String) {
    er("timeout", tr("WSL hat nicht rechtzeitig geantwortet.", "WSL did not answer in time."))
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn wave3_wait(&mut self, ctx: &egui::Context, reply: &SyncSender<R>, tool: &str, args: &Value, caller: Option<u64>, how: &'static str, wait: Duration, step: Step) -> Out {
        self.mcp.pending.push(PendingMcp { reply: reply.clone(), tool: tool.to_string(), args: args.clone(), caller, how, session: 0, deadline: Instant::now() + wait, req: self.mcp.cur_req.clone(), cancel: self.mcp.cur_cancel.clone(), kind: Pend::Wave3(Box::new(step)) });
        ctx.request_repaint_after(Duration::from_millis(50));
        Out::Later
    }

    /// Betrifft der Aufruf eine Datei in WSL (nach dem Text allein)?
    pub(super) fn wave3_is_wsl(&self, tool: &str, args: &Value) -> bool {
        if tool == "editor_save" {
            let want = args.get("doc").and_then(|d| d.as_u64().or_else(|| d.as_str().and_then(|s| s.trim().parse().ok())));
            let named = args.get("doc").and_then(Value::as_str).unwrap_or("");
            return crate::wsl::is_wsl_unc(named) || self.editor_list().into_iter().any(|d| Some(d.id) == want && d.path.is_some_and(|p| crate::wsl::is_wsl_unc(&p.to_string_lossy())));
        }
        let distro = args.get("distro").is_some_and(|d| d.as_str().is_none_or(|s| !s.trim().is_empty()) && !d.is_null());
        distro || args.get("path").and_then(Value::as_str).is_some_and(crate::wsl::is_wsl_unc)
    }

    /// `editor_open`/`editor_save` für eine Datei in WSL? `None` = nein, der gewöhnliche Weg gilt.
    pub(super) fn mcp_editor_wsl(&mut self, ctx: &egui::Context, tool: &str, args: &Value, caller: Option<u64>, how: &'static str, reply: &SyncSender<R>) -> Option<Out> {
        let save = match tool {
            "editor_open" => false,
            "editor_save" => true,
            _ => return None,
        };
        let hidden = match self.editor_unlocked(args, caller, how) {
            Ok(h) => h,
            Err(e) => return Some(Out::Now(Err(e))),
        };
        let planned = match self.editor_wsl_plan(args, &hidden, save) {
            Ok(None) => return None,
            Ok(Some(t)) => t,
            Err(e) => return Some(Out::Now(Err(e))),
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let (t, c) = (planned.clone(), ctx.clone());
        let started = std::thread::Builder::new().name("mcp-wsl-path".into()).spawn(move || {
            let _ = tx.send(wsl_path::check(&t, &wsl_path::Real));
            c.request_repaint();
        });
        if started.is_err() {
            return Some(Out::Now(Err(er("internal", "thread"))));
        }
        Some(self.wave3_wait(ctx, reply, tool, args, caller, how, WSL_TIMEOUT, Step::WslCheck { rx, planned, save }))
    }

    /// Einen wartenden Schritt weiterführen: `Some` = fertig.
    pub(super) fn wave3_step(&mut self, ctx: &egui::Context, p: &mut PendingMcp) -> Option<R> {
        let Pend::Wave3(step) = &mut p.kind else { return Some(Err(er("internal", "step"))) };
        let late = Instant::now() >= p.deadline;
        match step.as_mut() {
            Step::WslCheck { rx, planned, save } => {
                let checked = match rx.try_recv() {
                    Ok(r) => r,
                    Err(TryRecvError::Empty) if !late => return None,
                    Err(TryRecvError::Empty) => return Some(Err(timeout_error())),
                    Err(TryRecvError::Disconnected) => return Some(Err(er("internal", "thread"))),
                };
                let (planned, save) = (planned.clone(), *save);
                match self.wsl_checked(ctx, p, checked, planned, save) {
                    Ok(next) => {
                        p.kind = Pend::Wave3(Box::new(next));
                        ctx.request_repaint_after(Duration::from_millis(50));
                        None
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            Step::WslLoad { doc, already } => {
                let (doc, already) = (*doc, *already);
                match self.editor_load_state(doc) {
                    None => Some(Err(er("not_found", tr("Das Dokument ist nicht mehr offen.", "The document is no longer open.")))),
                    Some(Err(e)) => Some(Err(er("internal", e))),
                    Some(Ok(false)) if late => Some(Err(timeout_error())),
                    Some(Ok(false)) => {
                        ctx.request_repaint_after(Duration::from_millis(50));
                        None
                    }
                    // Zugriff neu prüfen: das Projekt kann inzwischen gesperrt sein.
                    Some(Ok(true)) => Some(self.wave3_regate(p).and_then(|hidden| self.editor_opened_reply(doc, already, hidden))),
                }
            }
            Step::Job { rx } => match rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) if !late => None,
                Err(TryRecvError::Empty) => Some(Err(er("timeout", tr("Das hat zu lange gedauert.", "This took too long.")))),
                Err(TryRecvError::Disconnected) => Some(Err(er("internal", "thread"))),
            },
            Step::Health { rx } => match rx.try_recv() {
                Ok(d) => Some(Ok(self.health_json(Some(d)))),
                Err(TryRecvError::Empty) if !late => None,
                Err(_) => Some(Ok(self.health_json(None))),
            },
            Step::Confirm { agent, digest } => {
                let r = self.confirm_check(agent, digest, late)?;
                // Stufe und Zugriff können sich geändert haben; dann keine Zusage herausgeben.
                Some(self.deferred_access(&p.tool, &p.args, p.caller, p.how).and(r))
            }
            Step::WslSave { doc, reply } => {
                let doc = *doc;
                match self.mcp.w3.saves.get(&doc) {
                    Some(Some(_)) => {
                        let r = self.mcp.w3.saves.remove(&doc).flatten().unwrap_or(Ok(()));
                        let reply = reply.take();
                        Some(r.map(|_| reply).map_err(|e| er("internal", e)))
                    }
                    _ if late => {
                        self.mcp.w3.saves.remove(&doc);
                        Some(Err(timeout_error()))
                    }
                    _ => {
                        ctx.request_repaint_after(Duration::from_millis(50));
                        None
                    }
                }
            }
        }
    }

    /// Stufe und Zugriff nach dem Warten erneut prüfen; liefert die gesperrten Ordner.
    fn wave3_regate(&mut self, p: &PendingMcp) -> Result<Vec<String>, (String, String)> {
        self.deferred_access(&p.tool, &p.args, p.caller, p.how)?;
        self.mcp_access_gate(&p.tool, &p.args, p.caller, p.how)?;
        self.editor_unlocked(&p.args, p.caller, p.how)
    }

    /// Prüfung in WSL ist fertig: erneut prüfen, dann öffnen bzw. speichern.
    fn wsl_checked(&mut self, ctx: &egui::Context, p: &PendingMcp, checked: Checked, planned: Target, save: bool) -> Result<Step, (String, String)> {
        let checked = checked?;
        let hidden = self.wave3_regate(p)?;
        ctx.request_repaint();
        if save {
            let doc = self.editor_wsl_doc(&p.args, &hidden)?;
            if self.mcp.w3.saves.contains_key(&doc) {
                return Err(er("busy", tr("Das Dokument wird gerade gespeichert.", "The document is being saved right now.")));
            }
            self.mcp.w3.saves.insert(doc, None);
            let r = self.editor_wsl_save(&p.args, hidden, &planned, &checked);
            if r.is_err() || !self.editor_disk_busy(doc) {
                self.mcp.w3.saves.remove(&doc);
            }
            let reply = r?;
            // Schon fertig (z. B. nichts zu schreiben): als erledigt merken.
            self.mcp.w3.saves.entry(doc).or_insert(Some(Ok(())));
            return Ok(Step::WslSave { doc, reply });
        }
        let window = self.mcp_window(&p.args, p.caller)?;
        let v = self.editor_wsl_open(&p.args, hidden, window, &checked)?;
        let doc = v["doc"].as_u64().ok_or_else(|| er("internal", "doc"))?;
        Ok(Step::WslLoad { doc, already: v["already_open"] == true })
    }

    /// `resolve_path`: Umrechnung sofort, `exists` im Hilfsthread.
    pub(super) fn mcp_resolve_path(&mut self, ctx: &egui::Context, args: &Value, caller: Option<u64>, how: &'static str, reply: &SyncSender<R>) -> Out {
        let run = || -> Result<(respath::Resolved, bool), (String, String)> {
            let text = |k: &str| match args.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.as_str())),
                Some(_) => Err(er("bad_args", if de() { format!("{k} muss ein Text sein") } else { format!("{k} must be a string") })),
            };
            let exists = match args.get("exists") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err(er("bad_args", tr("exists muss true oder false sein", "exists must be true or false"))),
            };
            let base = match args.get("session").filter(|s| !s.is_null()) {
                None => None,
                Some(s) => {
                    let e = s.as_u64().and_then(|id| self.entries.get(&id)).ok_or_else(|| er("not_found", tr("Unbekannte Sitzung", "Unknown session")))?;
                    use crate::targetpath::PathKind;
                    let kind = match &e.live {
                        Some(s) => PathKind::of(&s.spec),
                        None => PathKind::of_id(if e.is_chat() { "" } else { e.eff_shell() }),
                    };
                    Some(respath::Base { kind, cwd: e.cwd_now() })
                }
            };
            let r = respath::resolve(text("path")?.unwrap_or(""), base.as_ref(), text("distro")?, &crate::targetpath::Cached)?;
            if exists {
                respath::can_check(&r)?;
                // Ordner gesperrter Projekte: kein Nachsehen.
                if access_gate::path_hidden(std::path::Path::new(&r.native), &self.locked_folders(caller, how)) {
                    return Err(crate::access::locked_error());
                }
            }
            Ok((r, exists))
        };
        let (r, exists) = match run() {
            Ok(x) => x,
            Err(e) => return Out::Now(Err(e)),
        };
        if !exists {
            return Out::Now(Ok(r.json()));
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let c = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(respath::add_exists(r.json(), &r.native));
            c.request_repaint();
        });
        self.mcp.pending.push(PendingMcp { reply: reply.clone(), tool: respath::NAME.to_string(), args: args.clone(), caller, how, session: 0, deadline: Instant::now() + Duration::from_secs(20), req: self.mcp.cur_req.clone(), cancel: self.mcp.cur_cancel.clone(), kind: Pend::Job { rx } });
        ctx.request_repaint_after(Duration::from_millis(50));
        Out::Later
    }
}
