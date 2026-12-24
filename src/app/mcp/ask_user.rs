//! `ask_user` für externe Agenten (#461, 3.14.0): Ein Agent stellt dem Nutzer bis zu 4 Fragen mit festen Antworten.
//!
//! * Dieselben Argumente wie `ask_user` der Chats (`chat::ask`), dasselbe Formular (`chat_ask_ui`).
//! * Die Karte ist nicht modal, nimmt nie den Fokus und reagiert nur auf die Maus: Keine Taste sendet sie ab. Die
//!   Knöpfe sind erst nach [`owner::ARM`] scharf. „Wer“ ermittelt Paneldeck, nie der Agent.
//! * Höchstens eine offene Frage je Agent. Nach `timeout_secs` antwortet der Aufruf `timeout` mit `ask_id`; die Frage bleibt
//!   offen, die Antwort meldet das Ereignis `ask_answered`, und `ask_user {ask_id}` holt sie ab.
//! * Beantworten kann nur der Nutzer im Fenster – es gibt keinen Weg über die Schnittstelle.
//! * Nicht für Chats (sie haben ihr eigenes `ask_user`, `chat::tools::NOT_FOR_CHATS`).

use super::*;
use crate::chat::ask::{self, AskForm, AskReply};
use crate::access::{Area, Caller};
use app_cmds::area_level;
use owner::AgentId;

/// Höchstens so viele offene Fragen aller Agenten.
const OPEN_MAX: usize = 10;
/// So lange bleibt eine Antwort abrufbar.
const KEEP: Duration = Duration::from_secs(30 * 60);
/// Takt der Aufräumrunde.
const SWEEP: Duration = Duration::from_secs(5);

struct UserAsk {
    id: String,
    agent: AgentId,
    form: AskForm,
    opened: Instant,
}

struct Done {
    agent: AgentId,
    result: Value,
    at: Instant,
}

/// Offene Fragen und Antworten (in `McpState`).
#[derive(Default)]
pub(in crate::app) struct Asks {
    open: Vec<UserAsk>,
    done: HashMap<String, Done>,
    next: u64,
    swept: Option<Instant>,
}

/// Stand einer Frage für ihren Agenten; eine fremde Kennung gilt wie eine unbekannte.
#[derive(Debug, PartialEq)]
enum State {
    Unknown,
    Open,
    Done(Value),
}

impl Asks {
    fn state(&self, id: &str, agent: &AgentId) -> State {
        if let Some(d) = self.done.get(id).filter(|d| d.agent == *agent) {
            return State::Done(d.result.clone());
        }
        if self.open.iter().any(|a| a.id == id && a.agent == *agent) { State::Open } else { State::Unknown }
    }

    fn of_agent(&self, agent: &AgentId) -> Option<&str> {
        self.open.iter().find(|a| a.agent == *agent).map(|a| a.id.as_str())
    }

    fn add(&mut self, agent: AgentId, questions: Vec<ask::AskQuestion>, fixes: Vec<String>, now: Instant) -> String {
        self.next += 1;
        let id = format!("ask-{}", self.next);
        self.open.push(UserAsk { id: id.clone(), agent, form: AskForm::new(id.clone(), questions, fixes, None), opened: now });
        id
    }

    /// Der Nutzer hat geantwortet (oder abgebrochen). `None`, wenn „Absenden“ noch nicht geht oder es die Frage nicht gibt.
    fn answer(&mut self, id: &str, r: AskReply, now: Instant) -> Option<AgentId> {
        let i = self.open.iter().position(|a| a.id == id)?;
        if r == AskReply::Submit && !self.open[i].form.complete() {
            return None;
        }
        let a = self.open.remove(i);
        let mut result = match r {
            AskReply::Submit => a.form.result(),
            AskReply::Cancel => AskForm::cancel_result(),
        };
        result["status"] = json!(if r == AskReply::Submit { "answered" } else { "declined" });
        result["ask_id"] = json!(id);
        self.done.insert(id.to_string(), Done { agent: a.agent.clone(), result, at: now });
        Some(a.agent)
    }

    fn withdraw(&mut self, id: &str, agent: &AgentId) -> bool {
        let n = self.open.len();
        self.open.retain(|a| !(a.id == id && a.agent == *agent));
        n != self.open.len()
    }

    /// Fragen verschwundener Agenten und alte Antworten entfernen.
    fn sweep(&mut self, now: Instant, alive: impl Fn(&AgentId) -> bool) {
        self.open.retain(|a| alive(&a.agent));
        self.done.retain(|_, d| now.saturating_duration_since(d.at) < KEEP);
    }
}

/// Alle Texte der Argumente entschärfen (Steuer- und täuschende Zeichen), bevor sie im Fenster erscheinen.
fn clean(v: &Value) -> Value {
    match v {
        Value::String(s) => json!(crate::hooks::compact_text(&crate::hooks::untrusted_text(s, 4000))),
        Value::Array(a) => Value::Array(a.iter().map(clean).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), clean(x))).collect()),
        x => x.clone(),
    }
}

impl App {
    pub(super) fn mcp_ask_user(&mut self, args: &Value, reply: &SyncSender<R>, tool: &str, caller: Option<u64>, how: &'static str) -> Out {
        let started = Instant::now();
        let prepared = (|| -> Result<(String, AgentId, u64), R> {
            let agent = self.mcp.own.cur_agent.clone().ok_or_else(|| Err(owner::no_identity()))?;
            // Stufe Steuern auch im Heimatprojekt des Agenten (global hat der Hub sie schon geprüft).
            let (m, who) = self.access_for(caller, how);
            if let Caller::Home(p) = who {
                self.cmd_gate(area_level(&m, who, p), McpLevel::Control, Area::Project(p), caller, how).map_err(Err)?;
            }
            let wait = match args.get("timeout_secs") {
                None | Some(Value::Null) => mcp::ASK_USER_DEFAULT_SECS,
                Some(v) => v.as_u64().ok_or_else(|| Err(er("bad_args", tr("timeout_secs: ganze Zahl (0–600)", "timeout_secs: integer (0–600)"))))?.min(mcp::MAX_WAIT_SECS),
            };
            if let Some(id) = args.get("ask_id").and_then(Value::as_str) {
                return match self.mcp.asks.state(id, &agent) {
                    State::Done(v) => Err(Ok(v)),
                    State::Unknown => Err(Err(mcp::errors::er("not_found", "unknown_ask", tr("Diese Frage gibt es nicht (mehr).", "There is no such question (any more).")))),
                    State::Open if args.get("withdraw").and_then(Value::as_bool) == Some(true) => {
                        self.mcp.asks.withdraw(id, &agent);
                        Err(Ok(json!({"status": "withdrawn", "ask_id": id})))
                    }
                    State::Open => Ok((id.to_string(), agent, wait)),
                };
            }
            if let Some(open) = self.mcp.asks.of_agent(&agent) {
                return Err(Err(mcp::errors::er(
                    "busy",
                    "question_open",
                    if de() { format!("Du hast schon eine offene Frage ({open}) – warte mit ask_user und ask_id darauf oder zieh sie mit withdraw: true zurück.") } else { format!("You already have an open question ({open}) – wait for it with ask_user and ask_id, or withdraw it with withdraw: true.") },
                )));
            }
            if self.mcp.asks.open.len() >= OPEN_MAX {
                return Err(Err(mcp::errors::er("busy", "question_open", tr("Es warten schon zu viele Fragen von Agenten auf den Nutzer.", "Too many agent questions already wait for the user."))));
            }
            let (questions, fixes) = ask::parse(&clean(args)).map_err(|(c, m)| Err(er(&c, m)))?;
            let first = questions.first().map(|q| q.question.clone()).unwrap_or_default();
            let id = self.mcp.asks.add(agent.clone(), questions, fixes, started);
            self.desktop_note(desktop::DesktopNote::Question, &agent, &first);
            Ok((id, agent, wait))
        })();
        let (id, agent, wait) = match prepared {
            Ok(p) => p,
            Err(r) => return Out::Now(r),
        };
        if wait == 0 || self.long_waits() >= events::LONG_WAITS_MAX {
            return Out::Now(Ok(still_open(&id)));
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
            kind: Pend::AskUser { id, agent },
        });
        Out::Later
    }

    /// Wartender Aufruf: beantwortet, zurückgezogen oder Frist um (die Frage bleibt dann offen).
    pub(super) fn ask_user_check(&self, p: &PendingMcp, id: &str, agent: &AgentId) -> Option<R> {
        match self.mcp.asks.state(id, agent) {
            State::Done(v) => Some(Ok(v)),
            State::Unknown => Some(Ok(json!({"status": "withdrawn", "ask_id": id}))),
            State::Open => (Instant::now() >= p.deadline).then(|| Ok(still_open(id))),
        }
    }

    /// Je Bild (`poll_mcp`), gebremst: Fragen beendeter Agenten verschwinden.
    pub(super) fn asks_tick(&mut self) {
        let now = Instant::now();
        if self.mcp.asks.swept.is_some_and(|t| now.duration_since(t) < SWEEP) || (self.mcp.asks.open.is_empty() && self.mcp.asks.done.is_empty()) {
            return;
        }
        self.mcp.asks.swept = Some(now);
        let entries = &self.entries;
        self.mcp.asks.sweep(now, |a| match a {
            AgentId::Session(s) => entries.contains_key(s),
            AgentId::Bridge(b) => owner::bridge_alive(&b.key, b.pid),
        });
    }

    /// Karte der ältesten Frage, unter den Besitz-Fragen (`top`). Nur die Maus bedient sie.
    pub(in crate::app) fn ask_user_ui(&mut self, ctx: &egui::Context, top: f32) {
        let lang = self.settings.language;
        let more = self.mcp.asks.open.len().saturating_sub(1);
        let Some(agent) = self.mcp.asks.open.first().map(|a| a.agent.clone()) else { return };
        let who = self.ask_who(&agent, lang);
        let Some(a) = self.mcp.asks.open.first_mut() else { return };
        let armed = a.opened.elapsed() >= owner::ARM;
        let id = a.id.clone();
        let max_h = (ctx.content_rect().height() - top - 24.0).max(160.0);
        let mut reply = None;
        egui::Area::new(Id::new(("agent-ask", &id))).anchor(Align2::RIGHT_TOP, Vec2::new(-12.0, top)).order(egui::Order::Foreground).interactable(true).show(ctx, |ui| {
            let vis = ui.visuals().clone();
            egui::Frame::new().fill(vis.window_fill).stroke(Stroke::new(1.0_f32, style::ui().warning)).corner_radius(CornerRadius::same(8)).shadow(vis.popup_shadow).inner_margin(Margin::same(12)).show(ui, |ui| {
                ui.set_width(400.0);
                ui.label(RichText::new(lang.t("Ein Agent fragt dich", "An agent asks you")).strong());
                ui.add(egui::Label::new(format!("{} {who}", lang.t("Wer (von Paneldeck ermittelt):", "Who (determined by Paneldeck):"))).wrap());
                ui.add(
                    egui::Label::new(
                        RichText::new(lang.t(
                            "Fragen und Antworten hat der Agent geschrieben. Gib hier keine Passwörter ein.",
                            "The agent wrote the questions and answers. Do not enter passwords here.",
                        ))
                        .small()
                        .color(vis.weak_text_color()),
                    )
                    .wrap(),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical().id_salt("agent_ask").max_height((max_h - 90.0).max(80.0)).show(ui, |ui| {
                    ui.add_enabled_ui(armed, |ui| {
                        reply = crate::app::chat_ask_ui::agent_form(ui, &mut a.form, lang);
                    });
                });
                if more > 0 {
                    ui.label(RichText::new(if lang == Lang::De { format!("+{more} weitere Fragen von Agenten") } else { format!("+{more} more questions from agents") }).small());
                }
            });
        });
        if !armed {
            ctx.request_repaint_after(owner::ARM / 4);
        }
        // Eine Taste (Enter oder Leertaste auf einem Knopf mit Fokus) sendet nie: nur ein Mausklick in diesem Bild.
        let Some(r) = reply.filter(|_| armed && ctx.input(|i| i.pointer.primary_released())) else { return };
        if let Some(agent) = self.mcp.asks.answer(&id, r, Instant::now()) {
            self.mcp.events.push("ask_answered", events::Scope::Agent(agent), json!({"ask_id": id, "answered": r == AskReply::Submit}));
            ctx.request_repaint();
        }
    }
}

fn still_open(id: &str) -> Value {
    json!({
        "status": "timeout",
        "ask_id": id,
        "question_open": true,
        "note": tr(
            "Der Nutzer hat noch nicht geantwortet; die Frage bleibt offen. get_events meldet ask_answered, ask_user mit ask_id holt die Antwort.",
            "The user has not answered yet; the question stays open. get_events reports ask_answered, ask_user with ask_id fetches the answer."
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn questions() -> Vec<ask::AskQuestion> {
        ask::parse(&json!({"questions": [{"question": "Which?", "options": ["a", "b"]}]})).unwrap().0
    }

    #[test]
    fn answers_belong_to_the_agent_that_asked() {
        let (a, b, now) = (AgentId::Session(1), AgentId::Session(2), Instant::now());
        let mut s = Asks::default();
        let id = s.add(a.clone(), questions(), vec![], now);
        assert_eq!(s.of_agent(&a), Some(id.as_str()));
        assert_eq!(s.of_agent(&b), None);
        assert_eq!((s.state(&id, &a), s.state(&id, &b)), (State::Open, State::Unknown), "fremde Fragen gelten als unbekannt");
        assert!(!s.withdraw(&id, &b));
        assert_eq!(s.answer(&id, AskReply::Submit, now), None, "unvollständig");
        s.open[0].form.toggle(0, 1);
        assert_eq!(s.answer(&id, AskReply::Submit, now), Some(a.clone()));
        let State::Done(v) = s.state(&id, &a) else { panic!() };
        assert_eq!((v["status"].as_str(), v["answers"][0]["selected"][0].as_str()), (Some("answered"), Some("b")));
        assert_eq!(s.state(&id, &b), State::Unknown);
        assert_eq!(s.answer(&id, AskReply::Cancel, now), None, "nur einmal");
        s.sweep(now + KEEP, |_| true);
        assert_eq!(s.state(&id, &a), State::Unknown);
    }

    #[test]
    fn questions_of_vanished_agents_disappear_and_declining_is_an_answer() {
        let (a, now) = (AgentId::Session(1), Instant::now());
        let mut s = Asks::default();
        let id = s.add(a.clone(), questions(), vec![], now);
        assert_eq!(s.answer(&id, AskReply::Cancel, now), Some(a.clone()));
        assert!(matches!(s.state(&id, &a), State::Done(v) if v["status"] == "declined"));
        let id = s.add(a.clone(), questions(), vec![], now);
        s.sweep(now, |x| *x != a);
        assert_eq!(s.state(&id, &a), State::Unknown);
    }

    #[test]
    fn texts_are_cleaned_before_they_are_shown() {
        let v = clean(&json!({"questions": [{"question": "a\u{1b}[31m\u{202e}b", "options": ["x\ny", {"label": "z\u{7}"}]}], "timeout_secs": 5}));
        let t = v.to_string();
        assert!(!t.contains("\\u001b") && !t.contains('\u{202e}') && !t.contains("\\u0007") && !t.contains("\\n"), "{t}");
        assert_eq!(v["timeout_secs"], 5);
    }
}
