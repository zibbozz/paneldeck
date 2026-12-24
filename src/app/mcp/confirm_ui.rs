//! `request_confirmation` (#462): der Aufruf und die Karte für den Nutzer. Die Karte ist nicht modal, nimmt nie den Fokus,
//! keine Taste löst sie aus, und die Knöpfe reagieren erst nach einer Sekunde. Den Schritt beschreibt Paneldeck
//! (`agent_calls::confirm::describe`).

use super::*;
use crate::agent_calls::{self, confirm, idem};
use eframe::egui::{Align2, CornerRadius, Margin, RichText, Sense, Stroke};

/// So lange nach dem Erscheinen reagieren die Knöpfe noch nicht.
const ARM: Duration = Duration::from_secs(1);
const SHOWN_MAX: usize = 3;
/// Höchstens so viele Aufrufe warten gleichzeitig (Plätze des Hubs, `mcp::MAX_ACTIVE`).
const WAITING_MAX: usize = 4;
const REASON_CHARS: usize = 200;

fn random_id() -> Option<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).ok()?;
    Some(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn status_json(s: &confirm::Status) -> Value {
    match s {
        confirm::Status::Granted { id, left } => json!({
            "result": "granted",
            "confirmation_id": id,
            "valid_ms": left.as_millis() as u64,
            "note": tr("Jetzt das Werkzeug mit genau diesen Argumenten und confirmation_id aufrufen.", "Now call the tool with exactly these arguments and confirmation_id."),
        }),
        confirm::Status::Denied { left } => json!({
            "result": "denied",
            "retry_after_ms": left.as_millis() as u64,
            "note": tr("Der Nutzer hat abgelehnt: den Schritt nicht ausführen, auch nicht auf anderem Weg.", "The user declined: do not do this step, not in another way either."),
        }),
        confirm::Status::Open => json!({
            "result": "timeout",
            "question_open": true,
            "note": tr("Noch keine Entscheidung; die Frage bleibt offen. Später mit denselben Angaben noch einmal aufrufen.", "No decision yet; the question stays open. Call again later with the same tool and arguments."),
        }),
        confirm::Status::Gone => json!({"result": "timeout", "question_open": false}),
    }
}

impl App {
    /// `request_confirmation {tool, arguments, reason?, timeout_secs?}`.
    pub(super) fn mcp_request_confirmation(&mut self, ctx: &egui::Context, args: &Value, caller: Option<u64>, how: &'static str, reply: &SyncSender<R>) -> Out {
        let run = |app: &mut App| -> Result<(String, [u8; 32]), (String, String)> {
            let agent = app.mcp.own.cur_agent.clone().ok_or_else(envelope::no_agent)?;
            let tool = args.get("tool").and_then(Value::as_str).map(str::trim).unwrap_or("");
            let given = args.get("arguments").filter(|a| a.is_object()).ok_or_else(|| er("bad_args", tr("arguments: Objekt mit genau den Argumenten des geplanten Aufrufs", "arguments: an object with exactly the arguments of the planned call")))?;
            let Some(n) = agent_calls::aliases::for_tool(tool, given) else {
                return Err(er("bad_args", tr("tool: Name eines Werkzeugs aus tools/list", "tool: the name of a tool from tools/list")));
            };
            // Dieselbe Form wie beim späteren Aufruf: normalisiert, Kurznamen übersetzt, ohne Umschlag.
            let mut call = Value::Object(n.args);
            app.mcp_resolve_handle(&mut call)?;
            let (_, call) = agent_calls::open(tool, &call)?;
            if tool == confirm::NAME || !agent_calls::limits::writes(mcp::call_level(tool, &call)) {
                return Err(er("bad_args", tr("Nur für Werkzeuge, die etwas ändern.", "Only for tools that change something.")));
            }
            // Nur fragen, was der Agent auch dürfte: Stufe, Regeln und Zugriff wie beim Aufruf selbst.
            app.deferred_access(tool, &call, caller, how)?;
            app.mcp_access_gate(tool, &call, caller, how)?;
            let (key, digest, now) = (envelope::agent_key(&agent), idem::digest(tool, &call), Instant::now());
            if app.mcp.w3.env.confirm.status(&key, &digest, now) == confirm::Status::Gone {
                let names = |id: u64| app.entries.get(&id).map(|e| e.display_name());
                let rows = confirm::describe(&call, &names);
                let who = app.ask_who(&agent, app.settings.language);
                let reason = args.get("reason").and_then(Value::as_str).unwrap_or("");
                let reason = crate::hooks::compact_text(&crate::hooks::untrusted_text(reason, REASON_CHARS));
                if !app.mcp.w3.env.confirm.open(&key, who, tool, rows, reason, digest, now) {
                    return Err(er(
                        "busy",
                        tr("Zu viele offene Fragen dieses Agenten – erst auf die Entscheidung des Nutzers warten.", "Too many open questions of this agent – wait for the user's decision first."),
                    ));
                }
            }
            Ok((key, digest))
        };
        let (agent, digest) = match run(self) {
            Ok(x) => x,
            Err(e) => return Out::Now(Err(e)),
        };
        ctx.request_repaint();
        let s = self.mcp.w3.env.confirm.status(&agent, &digest, Instant::now());
        let waiting = self.mcp.pending.iter().filter(|p| p.tool == confirm::NAME).count();
        if s != confirm::Status::Open || waiting >= WAITING_MAX {
            return Out::Now(Ok(status_json(&s)));
        }
        let secs = args.get("timeout_secs").and_then(Value::as_u64).unwrap_or(confirm::DEFAULT_WAIT).clamp(1, mcp::MAX_WAIT_SECS);
        self.wave3_wait(ctx, reply, confirm::NAME, args, caller, how, Duration::from_secs(secs), wave3::Step::Confirm { agent, digest })
    }

    /// Wartendes `request_confirmation`.
    pub(super) fn confirm_check(&self, agent: &str, digest: &[u8; 32], late: bool) -> Option<R> {
        let s = self.mcp.w3.env.confirm.status(agent, digest, Instant::now());
        (late || s != confirm::Status::Open).then(|| Ok(status_json(&s)))
    }

    /// Karten „Agent bittet um Bestätigung“, unter den Besitz-Fragen (`owner::ownership_ui`).
    pub(in crate::app) fn confirm_ui(&mut self, ctx: &egui::Context) {
        // Fragen geschlossener Sitzungen verschwinden.
        let ids: HashSet<String> = self.entries.keys().map(|id| format!("session:{id}")).collect();
        self.mcp.w3.env.confirm.retain_agents(|a| !a.starts_with("session:") || ids.contains(a));
        if self.mcp.w3.env.confirm.asks.is_empty() {
            return;
        }
        let lang = self.settings.language;
        let now = Instant::now();
        let shown: Vec<confirm::Ask> = self.mcp.w3.env.confirm.asks.iter().take(SHOWN_MAX).cloned().collect();
        let more = self.mcp.w3.env.confirm.asks.len().saturating_sub(shown.len());
        let mut decision: Option<(u64, bool)> = None;
        let mut y = self.mcp.w3.env.cards_y.max(super::super::titlebar::BAR_HEIGHT + 10.0);
        for a in &shown {
            let armed = now.duration_since(a.opened) >= ARM;
            let area = egui::Area::new(egui::Id::new(("confirm-ask", a.token))).anchor(Align2::RIGHT_TOP, egui::Vec2::new(-12.0, y)).order(egui::Order::Foreground).interactable(true);
            let out = area.show(ctx, |ui| {
                let vis = ui.visuals().clone();
                egui::Frame::new()
                    .fill(vis.window_fill)
                    .stroke(Stroke::new(1.0_f32, crate::style::ui().warning))
                    .corner_radius(CornerRadius::same(8))
                    .shadow(vis.popup_shadow)
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_max_width(380.0);
                        ui.set_min_width(320.0);
                        ui.label(RichText::new(lang.t("Ein Agent bittet um Bestätigung", "An agent asks for confirmation")).strong());
                        ui.add_space(4.0);
                        ui.add(egui::Label::new(format!("{} {}", lang.t("Wer (von Paneldeck ermittelt):", "Who (determined by Paneldeck):"), a.who)).wrap());
                        ui.add(egui::Label::new(format!("{} {}", lang.t("Geplanter Aufruf:", "Planned call:"), a.tool)).wrap());
                        egui::ScrollArea::vertical().id_salt(("confirm-args", a.token)).max_height(180.0).show(ui, |ui| {
                            for (k, v) in &a.rows {
                                ui.add(egui::Label::new(RichText::new(format!("{k}: {v}")).monospace().size(12.0)).wrap());
                            }
                        });
                        if !a.reason.is_empty() {
                            let label = lang.t("Grund (Angabe des Agenten):", "Reason (stated by the agent):");
                            ui.add(egui::Label::new(RichText::new(format!("{label} {}", a.reason)).small().italics().color(vis.weak_text_color())).wrap());
                        }
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(lang.t("Zulassen gilt einmal, 5 Minuten und nur für genau diesen Aufruf. Alle anderen Regeln bleiben.", "Allow counts once, for 5 minutes and only for exactly this call. All other rules stay."))
                                    .small()
                                    .color(vis.weak_text_color()),
                            )
                            .wrap(),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            // Nicht fokussierbar: keine Taste löst sie aus, kein Fokus.
                            let allow = ui.add_enabled(armed, egui::Button::new(lang.t("Zulassen", "Allow")).sense(Sense::CLICK));
                            let deny = ui.add_enabled(armed, egui::Button::new(lang.t("Ablehnen", "Deny")).sense(Sense::CLICK));
                            if armed && allow.clicked_by(egui::PointerButton::Primary) {
                                decision = Some((a.token, true));
                            } else if armed && deny.clicked_by(egui::PointerButton::Primary) {
                                decision = Some((a.token, false));
                            }
                        });
                    })
                    .response
                    .rect
            });
            y += out.inner.height() + 8.0;
            if !armed {
                ctx.request_repaint_after(ARM / 4);
            }
        }
        if more > 0 {
            egui::Area::new(egui::Id::new("confirm-ask-more")).anchor(Align2::RIGHT_TOP, egui::Vec2::new(-12.0, y)).order(egui::Order::Foreground).interactable(false).show(ctx, |ui| {
                ui.label(RichText::new(format!("+{more} {}", lang.t("weitere Bestätigungen", "more confirmations"))).small());
            });
        }
        if let Some((token, allow)) = decision {
            // Ohne Zufall keine Zusage.
            let id = random_id();
            self.mcp.w3.env.confirm.decide(token, allow && id.is_some(), id.unwrap_or_default(), Instant::now());
            ctx.request_repaint();
        }
    }
}
