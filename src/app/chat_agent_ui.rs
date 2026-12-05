//! Agentenmodus im Chat (#328): Schalter *Chat | Agent* neben *Senden*, Kopfzeile mit Fortschritt („Schritt 12/50 ·
//! 3 Dateien geändert · 4:12 · ■ Stopp“), Schalter „Im Projektordner ohne Nachfrage“, Grenzen je Aufgabe, ein Block je
//! Subagent (mit seinen Freigaben, „Subagent 2 (Explore)“), Hinweis nach einem Neustart und die Statistik je Antwort.

use super::chat_ui::ChatOut;
use crate::chat::agent_mode::{self, AgentLimits, ChatMode, MsgStats, RunState, SubStatus};
use crate::chat::agent_run::SubPhase;
use crate::chat::ChatState;
use crate::state::Lang;
use crate::style::{self, S1};
use eframe::egui::{self, CornerRadius, Margin, Rect, RichText, Stroke, Ui, UiBuilder, Vec2};

/// Breite des Schalters *Chat | Agent*.
pub(super) const MODE_W: f32 = 112.0;

/// Schalter *Chat | Agent* (je Chat gespeichert). Unter 64K bzw. ohne Werkzeuge ausgegraut mit Grund; bei llama.cpp
/// öffnet *Agent* dann ein Menü mit „Kontext auf 64K“.
pub(super) fn mode_toggle(ui: &mut Ui, rect: Rect, chat: &mut ChatState, lang: Lang, out: &mut ChatOut) {
    let agent = chat.agent_on();
    let busy = chat.busy();
    let accent = style::ui().accent;
    ui.scope_builder(UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let h = rect.height();
        let chat_b = egui::Button::new(RichText::new("Chat").small()).selected(!agent).min_size(Vec2::new(46.0, h));
        let tip_chat = lang.t("Chat-Modus: das Modell antwortet und nutzt Werkzeuge nach seinen Einstellungen.", "Chat mode: the model answers and uses tools according to its settings.");
        if ui.add_enabled(!busy, chat_b).on_hover_text(tip_chat).on_disabled_hover_text(lang.t("Nicht während einer Antwort.", "Not during an answer.")).clicked() {
            chat.set_mode(ChatMode::Chat);
        }
        let text = if agent { RichText::new(lang.t("Agent ✓", "Agent ✓")).small().strong().color(ui.visuals().strong_text_color()) } else { RichText::new("Agent").small() };
        let tip_agent = lang.t(
            "Agentenmodus: das Modell arbeitet selbstständig an der Aufgabe (To-dos, Subagenten), bis sie fertig ist oder eine Grenze erreicht.",
            "Agent mode: the model works on the task on its own (to-dos, subagents) until it is done or reaches a limit.",
        );
        match (&chat.agent.gate, &chat.agent.gate_64k) {
            // Gesperrt und nicht an: llama.cpp mit Knopf „Kontext auf 64K“ im Menü, sonst ausgegraut mit Grund.
            (Some(why), Some(b64)) if !agent => {
                let (why, b64) = (why.clone(), b64.clone());
                let r = ui.add_enabled_ui(!busy, |ui| {
                    ui.menu_button(RichText::new("Agent").small().color(style::dim(ui)), |ui| {
                        ui.set_max_width(320.0);
                        ui.label(RichText::new(&why).small());
                        ui.add_space(S1);
                        if ui.button(&b64).on_hover_text(lang.t("Stellt -c dauerhaft um; ein laufender Server startet neu, sobald er nichts mehr beantwortet.", "Changes -c for good; a running server restarts once it is not answering anything.")).clicked() {
                            out.agent_64k = true;
                            ui.close();
                        }
                    })
                });
                r.response.on_hover_text(why);
            }
            (Some(why), _) if !agent => {
                let b = egui::Button::new(text).min_size(Vec2::new(MODE_W - 46.0, h));
                ui.add_enabled(false, b).on_disabled_hover_text(why.as_str());
            }
            _ => {
                let mut b = egui::Button::new(text).selected(agent).min_size(Vec2::new(MODE_W - 46.0, h));
                if agent {
                    b = b.fill(accent.gamma_multiply(0.45)).stroke(Stroke::new(1.0_f32, accent));
                }
                if ui.add_enabled(!busy, b).on_hover_text(tip_agent).clicked() {
                    chat.set_mode(ChatMode::Agent);
                }
            }
        }
    });
}

/// Kopfzeile im Agentenmodus: Fortschritt des Laufs (mit Stopp), „Im Projektordner ohne Nachfrage“, Grenzen.
pub(super) fn head(ui: &mut Ui, session: u64, chat: &mut ChatState, lang: Lang, out: &mut ChatOut) {
    if !chat.agent_on() {
        return;
    }
    if let Some(run) = chat.file.agent_run.as_ref().filter(|r| r.state == RunState::Running || (r.state == RunState::Paused && chat.busy())) {
        let changed = changed_files(chat);
        let mut parts = vec![match lang {
            Lang::De => format!("Schritt {}/{}", chat.steps, step_limit(chat)),
            Lang::En => format!("Step {}/{}", chat.steps, step_limit(chat)),
        }];
        if changed > 0 {
            parts.push(match (lang, changed) {
                (Lang::De, 1) => "1 Datei geändert".into(),
                (Lang::De, n) => format!("{n} Dateien geändert"),
                (Lang::En, 1) => "1 file changed".into(),
                (Lang::En, n) => format!("{n} files changed"),
            });
        }
        parts.push(clock(run.active_ms));
        ui.label(RichText::new(parts.join(" · ")).small().color(style::dim(ui))).on_hover_text(run.usage_text());
        if chat.busy() && ui.small_button(RichText::new(lang.t("■ Stopp", "■ Stop"))).on_hover_text(lang.t("Lauf beenden (hält auch alle Subagenten an)", "End the run (also stops all subagents)")).clicked() {
            out.stop = true;
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    }
    let mut auto = chat.file.auto_edit;
    let r = ui.checkbox(&mut auto, RichText::new(lang.t("ohne Nachfrage", "no asking")).small()).on_hover_text(lang.t(
        "Im Projektordner ohne Nachfrage: Bearbeiten, Schreiben und Verschieben im Projektordner laufen ohne Freigabe (nach der Pfad-Prüfung; nie bei sensiblen Dateien). Über MCP gestartete Läufe fragen immer.",
        "No asking inside the project folder: edit, write and move inside the project folder run without approval (after the path check; never for sensitive files). Runs started over MCP always ask.",
    ));
    if r.changed() {
        chat.set_auto_edit(auto);
    }
    limits_menu(ui, session, chat, lang);
}

/// Local AI (#482 Entscheidung 7): rechter Teil der To-do-Leiste im Agentenmodus – Schalter „Im Projektordner ohne
/// Nachfrage“ (Standard aus) und die Grenzen. Fortschritt und Stopp stehen in der Statuszeile ([`status_line`]).
pub(super) fn strip_right(ui: &mut Ui, session: u64, chat: &mut ChatState, lang: Lang) {
    if !chat.agent_on() {
        return;
    }
    limits_menu(ui, session, chat, lang);
    let mut auto = chat.file.auto_edit;
    let r = ui.checkbox(&mut auto, RichText::new(lang.t("Im Projektordner ohne Nachfrage", "Inside the project folder without asking")).small()).on_hover_text(lang.t(
        "Bearbeiten, Schreiben und Verschieben im Projektordner laufen ohne Freigabe (nach der Pfad-Prüfung; nie bei sensiblen Dateien). Über MCP gestartete Läufe fragen immer.",
        "Edit, write and move inside the project folder run without approval (after the path check; never for sensitive files). Runs started over MCP always ask.",
    ));
    if r.changed() {
        chat.set_auto_edit(auto);
    }
}

/// Gibt es eine Statuszeile (Agentenmodus mit Lauf: läuft, angehalten oder unterbrochen)?
pub(super) fn has_status(chat: &ChatState) -> bool {
    chat.agent_on() && chat.file.agent_run.as_ref().is_some_and(|r| matches!(r.state, RunState::Running | RunState::Paused | RunState::Interrupted))
}

/// Statuszeile über der Eingabe (#482 Entscheidung 7): „Agent · Schritt 12/50 · 3 Dateien geändert · 4:12 · 41,2K Tokens ·
/// <Zustand>“, rechts Stopp. Angehalten bzw. unterbrochen: „Weiter“ steht wie bisher im Verlauf.
pub(super) fn status_line(ui: &mut Ui, rect: Rect, chat: &ChatState, lang: Lang, out: &mut ChatOut) {
    let Some(run) = chat.file.agent_run.as_ref() else { return };
    let fill = style::ui().surface;
    ui.painter().rect_filled(rect, 0.0, fill);
    let state = if chat.status() == crate::chat::session::ChatStatus::Approval {
        lang.t("wartet auf deine Freigabe", "waiting for your approval")
    } else {
        match run.state {
            RunState::Paused => lang.t("angehalten", "paused"),
            RunState::Interrupted => lang.t("unterbrochen", "interrupted"),
            _ if chat.busy() => lang.t("arbeitet", "working"),
            _ => lang.t("bereit", "ready"),
        }
    };
    let changed = changed_files(chat);
    let text = run_status_text(lang, chat.steps, step_limit(chat), changed, &clock(run.active_ms), run.tokens, state);
    let running = chat.busy() && run.state == RunState::Running;
    ui.scope_builder(UiBuilder::new().max_rect(rect.shrink2(Vec2::new(10.0, 3.0))).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        ui.add(egui::Label::new(RichText::new(text).small().color(ui.visuals().text_color().gamma_multiply(0.7))).truncate()).on_hover_text(run.usage_text());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if running && ui.add(egui::Button::new(RichText::new(lang.t("■ Stopp", "■ Stop")).small()).min_size(Vec2::new(70.0, 24.0))).on_hover_text(lang.t("Lauf beenden (hält auch alle Subagenten an)", "End the run (also stops all subagents)")).clicked() {
                out.stop = true;
            }
        });
    });
    if running {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    }
}

/// Text der Statuszeile (ohne Oberfläche, testbar).
pub(super) fn run_status_text(lang: Lang, steps: u32, limit: u32, changed: usize, clock: &str, tokens: u64, state: &str) -> String {
    let mut parts = vec!["Agent".to_string(), match lang {
        Lang::De => format!("Schritt {steps}/{limit}"),
        Lang::En => format!("Step {steps}/{limit}"),
    }];
    if changed > 0 {
        parts.push(match (lang, changed) {
            (Lang::De, 1) => "1 Datei geändert".into(),
            (Lang::De, n) => format!("{n} Dateien geändert"),
            (Lang::En, 1) => "1 file changed".into(),
            (Lang::En, n) => format!("{n} files changed"),
        });
    }
    parts.push(clock.to_string());
    if tokens > 0 {
        parts.push(format!("{} {}", crate::usage::fmt_tokens(tokens), lang.t("Tokens", "tokens")));
    }
    parts.push(state.to_string());
    parts.join(" · ")
}

/// Menü „Grenzen“: höchstens N Tokens (Subagenten eingeschlossen) und M Minuten (ohne Warten auf Freigaben) je Aufgabe.
fn limits_menu(ui: &mut Ui, session: u64, chat: &mut ChatState, lang: Lang) {
    let l = chat.limits();
    let label = if l.is_empty() { lang.t("Grenzen", "Limits").to_string() } else { format!("{} ✓", lang.t("Grenzen", "Limits")) };
    ui.push_id(("agent_limits", session), |ui| {
        ui.menu_button(RichText::new(label).small(), |ui| {
            ui.label(RichText::new(lang.t("Je Aufgabe; erreicht → angehalten mit „Weiter“.", "Per task; reached → paused with Continue.")).small().color(style::dim(ui)));
            let mut next = l;
            let mut on_t = l.tokens.is_some();
            let mut t = l.tokens.unwrap_or(200_000);
            ui.horizontal(|ui| {
                ui.checkbox(&mut on_t, lang.t("Tokens", "Tokens"));
                ui.add_enabled(on_t, egui::DragValue::new(&mut t).range(1_000..=100_000_000).speed(1000.0));
            });
            next.tokens = on_t.then_some(t);
            let mut on_m = l.minutes.is_some();
            let mut m = l.minutes.unwrap_or(30);
            ui.horizontal(|ui| {
                ui.checkbox(&mut on_m, lang.t("Minuten", "Minutes"));
                ui.add_enabled(on_m, egui::DragValue::new(&mut m).range(1..=1440));
            });
            next.minutes = on_m.then_some(m);
            if next != l {
                chat.set_limits(AgentLimits { tokens: next.tokens, minutes: next.minutes });
            }
        });
    });
}

/// Höchstzahl der Schritte des laufenden Laufs (`agent_max_steps` × Freigaben).
fn step_limit(chat: &ChatState) -> u32 {
    chat.file.agent_run.as_ref().map_or(1, |r| r.grants.max(1)) * chat.agent.max_steps.max(1)
}

/// Geänderte Dateien seit der letzten Nachricht des Nutzers.
fn changed_files(chat: &ChatState) -> usize {
    let msgs = chat.messages();
    let from = crate::chat::logic::last_user(msgs).unwrap_or(0);
    agent_mode::files_changed(&msgs[from..]).len()
}

/// `4:12` bzw. `1:02:03`.
pub(super) fn clock(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// Was unter dem Verlauf zum Agentenmodus steht (ohne den Chat zu borgen, vor dem Zeichnen gesammelt).
pub(super) struct AgentView {
    interrupted: bool,
    subs: Vec<SubView>,
    approval: Option<SubApproval>,
}

struct SubView {
    n: u32,
    title: String,
    status: SubStatus,
    running: bool,
    queued: bool,
    task: String,
    last_step: Option<String>,
    report: String,
    note: Option<String>,
    steps: u32,
    tokens: u64,
    files: Vec<String>,
}

struct SubApproval {
    title: String,
    call_id: String,
    name: String,
    args: serde_json::Value,
    target: Option<String>,
    preview: Option<crate::chat::agent::files::Preview>,
}

/// „Subagent 2 (Explore)“.
pub(super) fn sub_title(n: u32, kind: agent_mode::SubType) -> String {
    format!("Subagent {n} ({})", kind.label())
}

/// Daten für [`panel`] (nur im Agentenmodus bzw. mit Subagenten).
pub(super) fn view(chat: &ChatState) -> Option<AgentView> {
    let interrupted = chat.run_interrupted();
    if !interrupted && chat.file.subagents.is_empty() {
        return None;
    }
    // Nur die Subagenten des letzten Laufs (seit der letzten Nachricht des Nutzers) als Blöcke; frühere stehen im Verlauf.
    let calls: std::collections::HashSet<&str> = {
        let msgs = chat.messages();
        let from = crate::chat::logic::last_user(msgs).unwrap_or(0);
        msgs[from..].iter().flat_map(|m| m.tool_calls.iter().map(|c| c.id.as_str())).collect()
    };
    let subs = chat
        .file
        .subagents
        .iter()
        .filter(|s| calls.contains(s.call_id.as_str()) || s.status == SubStatus::Running)
        .map(|s| {
            let rt = chat.sub(s.n);
            SubView {
                n: s.n,
                title: sub_title(s.n, s.kind),
                status: s.status,
                running: rt.is_some_and(|r| r.phase == SubPhase::Running),
                queued: rt.is_some_and(|r| r.phase == SubPhase::Queued),
                task: s.task.clone(),
                last_step: rt.and_then(|r| r.last_step()),
                report: s.report.clone(),
                note: rt.and_then(|r| r.note.clone()),
                steps: rt.filter(|r| r.phase != SubPhase::Finished).map_or(s.steps, |r| r.chat.steps),
                tokens: s.tokens,
                files: s.files_changed.clone(),
            }
        })
        .collect();
    let approval = chat.sub_pending_approval().map(|(n, kind, call)| {
        let sc = chat.sub(n).map(|s| &s.chat);
        SubApproval {
            title: sub_title(n, kind),
            call_id: call.id.clone(),
            name: call.name.clone(),
            args: call.arguments.clone(),
            target: sc.and_then(|c| c.approval_target.clone()),
            preview: sc.and_then(|c| c.approval_preview.clone()).filter(|(id, _)| *id == call.id).map(|(_, p)| p),
        }
    });
    Some(AgentView { interrupted, subs, approval })
}

fn status_text(s: &SubView, lang: Lang) -> String {
    if s.queued {
        return lang.t("wartet", "queued").into();
    }
    match (s.status, lang) {
        (SubStatus::Running, Lang::De) => "läuft".into(),
        (SubStatus::Running, Lang::En) => "running".into(),
        (SubStatus::Done, Lang::De) => "fertig".into(),
        (SubStatus::Done, Lang::En) => "done".into(),
        (SubStatus::Stopped, Lang::De) => "angehalten".into(),
        (SubStatus::Stopped, Lang::En) => "stopped".into(),
        (SubStatus::Error, Lang::De) => "Fehler".into(),
        (SubStatus::Error, Lang::En) => "error".into(),
        (SubStatus::Limit, Lang::De) => "Grenze erreicht".into(),
        (SubStatus::Limit, Lang::En) => "limit reached".into(),
    }
}

/// Was der Nutzer unter dem Verlauf bedient hat.
#[derive(Default)]
pub(super) struct PanelOut {
    pub resume: bool,
    pub end: bool,
    pub stop_sub: Option<u32>,
}

/// Unter dem Verlauf: Hinweis nach einem Neustart, Freigabe-Frage eines Subagenten, ein aufklappbarer Block je Subagent.
pub(super) fn panel(ui: &mut Ui, session: u64, v: &AgentView, lang: Lang, out: &mut ChatOut) -> PanelOut {
    let mut po = PanelOut::default();
    let warn = style::ui().warning;
    if v.interrupted {
        egui::Frame::new().fill(warn.gamma_multiply(0.14)).stroke(Stroke::new(1.0_f32, warn.gamma_multiply(0.6))).corner_radius(CornerRadius::same(style::RADIUS)).inner_margin(Margin::same(8)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(lang.t("Agent-Lauf unterbrochen (Paneldeck wurde beendet).", "Agent run interrupted (Paneldeck was closed).")).strong());
                if ui.button(lang.t("Fortsetzen", "Resume")).clicked() {
                    po.resume = true;
                }
                if ui.button(lang.t("Beenden", "End")).clicked() {
                    po.end = true;
                }
            });
        });
        ui.add_space(S1);
    }
    if let Some(a) = &v.approval {
        ui.label(RichText::new(&a.title).small().strong().color(warn));
        super::chat_ui::approval(ui, egui::Id::new(("agent_sub_approval", session, &a.call_id)), &a.call_id, &a.name, &a.args, a.target.as_deref(), a.preview.as_ref(), lang, out);
        ui.add_space(S1);
    }
    for s in &v.subs {
        let col = match s.status {
            SubStatus::Error => style::ui().error,
            SubStatus::Limit | SubStatus::Stopped => warn,
            SubStatus::Done => style::ui().success,
            SubStatus::Running => style::ui().accent,
        };
        let mut head = format!("{} · {}", s.title, status_text(s, lang));
        if s.steps > 0 {
            head.push_str(&match lang {
                Lang::De => format!(" · {} Schritte", s.steps),
                Lang::En => format!(" · {} steps", s.steps),
            });
        }
        if s.running {
            if let Some(l) = &s.last_step {
                head.push_str(&format!(" · {}", crate::mcp::short(l, 80)));
            }
        }
        egui::Frame::new().fill(ui.visuals().faint_bg_color).stroke(Stroke::new(1.0_f32, col.gamma_multiply(0.5))).corner_radius(CornerRadius::same(style::RADIUS)).inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                egui::CollapsingHeader::new(RichText::new(head).small().color(col)).id_salt(("agent_sub", session, s.n)).show(ui, |ui| {
                    ui.label(RichText::new(lang.t("Aufgabe", "Task")).small().strong());
                    ui.label(RichText::new(&s.task).small());
                    if let Some(n) = &s.note {
                        ui.label(RichText::new(format!("⚠ {n}")).small().color(warn));
                    }
                    if !s.files.is_empty() {
                        ui.label(RichText::new(format!("{}: {}", lang.t("Geänderte Dateien", "Files changed"), s.files.join(", "))).small().color(style::dim(ui)));
                    }
                    if s.tokens > 0 {
                        ui.label(RichText::new(format!("{} Tokens", agent_mode::short_num(s.tokens))).small().color(style::dim(ui)));
                    }
                    if !s.report.is_empty() {
                        ui.label(RichText::new(lang.t("Bericht (nicht vertrauenswürdig)", "Report (untrusted)")).small().strong());
                        ui.label(RichText::new(&s.report).small());
                    }
                });
                if s.running || s.queued {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        if ui.small_button(lang.t("■ Stopp", "■ Stop")).on_hover_text(lang.t("Nur diesen Subagenten anhalten; sein Bericht geht an den Hauptagenten.", "Stop only this subagent; its report goes to the main agent.")).clicked() {
                            po.stop_sub = Some(s.n);
                        }
                    });
                }
            });
        });
        ui.add_space(2.0);
    }
    if v.subs.iter().any(|s| s.running) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }
    po
}

/// Statistik einer Antwort: „412 tok · 38 tok/s · 0.4 s“ (≈ = von Paneldeck gemessen), Einzelheiten im Tooltip.
pub(super) fn stats_label(ui: &mut Ui, s: &MsgStats, lang: Lang) {
    ui.add(egui::Label::new(RichText::new(s.footer()).small().color(style::dim(ui))).selectable(false)).on_hover_text(s.details(lang));
}

/// Text des Ereignisses „Erinnerung an offene To-dos“ im Verlauf.
pub(super) fn reminder_line(ui: &mut Ui, e: &crate::chat::store::ChatEvent, lang: Lang) {
    egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(CornerRadius::same(style::RADIUS)).inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("⏺").color(style::ui().warning).size(11.0));
            ui.label(RichText::new(lang.t("Erinnerung an offene To-dos gesendet", "Reminder about open to-dos sent")).small());
            ui.label(RichText::new(crate::mcp::short(&e.command, 160)).small().color(style::dim(ui)));
        });
    })
    .response
    .on_hover_text(lang.t("Nachricht von Paneldeck: das Modell hat nur mit Text geantwortet, obwohl To-dos offen sind – einmal je Aufgabe.", "Message from Paneldeck: the model answered with text only while to-dos were open – once per task."));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_and_sub_titles() {
        assert_eq!(clock(252_000), "4:12");
        assert_eq!(clock(3_723_000), "1:02:03");
        assert_eq!(sub_title(2, agent_mode::SubType::Explore), "Subagent 2 (Explore)");
    }
}
