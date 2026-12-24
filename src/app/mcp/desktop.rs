//! Desktop-Benachrichtigung für Agenten (#461, 3.14.0; Schalter `agent_desktop_notify`, Standard aus).
//!
//! Nur, wenn kein Fenster von Paneldeck im Vordergrund ist. Titel „Paneldeck · <Wer>“ (vom Hub ermittelt), Text fest; den
//! Text des Agenten nur mit dem Unterschalter `agent_desktop_notify_text`. Höchstens eine je Minute und Agent und
//! [`PER_HOUR`] je Stunde insgesamt – darüber still (die Frage steht weiter im Fenster).

use super::*;

/// Abstand zweier Benachrichtigungen desselben Agenten.
const PER_AGENT: Duration = Duration::from_secs(60);
/// Höchstens so viele je Stunde, für alle Agenten zusammen.
const PER_HOUR: usize = 10;
/// Länge des Agententextes.
const TEXT_CHARS: usize = 160;

/// Worum es geht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum DesktopNote {
    /// Eine Frage wartet (`ask_user`).
    Question,
}

/// Zeitpunkte der letzten Benachrichtigungen.
#[derive(Default)]
pub(in crate::app) struct Limits {
    last: HashMap<owner::AgentId, Instant>,
    hour: VecDeque<Instant>,
}

impl Limits {
    /// Darf jetzt eine gezeigt werden? Zählt sie dann.
    fn allow(&mut self, agent: &owner::AgentId, now: Instant) -> bool {
        self.last.retain(|_, t| now.saturating_duration_since(*t) < PER_AGENT);
        while self.hour.front().is_some_and(|t| now.saturating_duration_since(*t) >= Duration::from_secs(3600)) {
            self.hour.pop_front();
        }
        if self.last.contains_key(agent) || self.hour.len() >= PER_HOUR {
            return false;
        }
        self.last.insert(agent.clone(), now);
        self.hour.push_back(now);
        true
    }
}

/// Text der Benachrichtigung: fest, mit Schalter dazu der entschärfte Text des Agenten.
fn body(kind: DesktopNote, lang: Lang, agent_text: Option<&str>) -> String {
    let base = match kind {
        DesktopNote::Question => lang.t("Frage wartet", "A question is waiting"),
    };
    match agent_text.map(|t| crate::hooks::compact_text(&crate::hooks::untrusted_text(t, TEXT_CHARS))).filter(|t| !t.is_empty()) {
        Some(t) => format!("{base}: {t}"),
        None => base.to_string(),
    }
}

impl App {
    /// Zeigt die Benachrichtigung, wenn Schalter, Vordergrund und Grenzen es erlauben. `true` = gezeigt.
    pub(super) fn desktop_note(&mut self, kind: DesktopNote, agent: &owner::AgentId, text: &str) -> bool {
        if !self.settings.agent_desktop_notify || self.seen_focus().0 || !self.mcp.desktop.allow(agent, Instant::now()) {
            return false;
        }
        let lang = self.settings.language;
        let title = format!("Paneldeck · {}", self.ask_who(agent, lang));
        let body = body(kind, lang, self.settings.agent_desktop_notify_text.then_some(text));
        crate::platform::notify::toast(&title, &body, false);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_per_minute_and_agent_and_ten_per_hour() {
        let mut l = Limits::default();
        let t = Instant::now();
        let a = owner::AgentId::Session(1);
        assert!(l.allow(&a, t));
        assert!(!l.allow(&a, t + Duration::from_secs(59)));
        assert!(l.allow(&owner::AgentId::Session(2), t + Duration::from_secs(1)), "andere Agenten zählen für sich");
        assert!(l.allow(&a, t + Duration::from_secs(61)));
        for i in 0..7 {
            assert!(l.allow(&owner::AgentId::Session(10 + i), t + Duration::from_secs(70)));
        }
        assert!(!l.allow(&owner::AgentId::Session(99), t + Duration::from_secs(80)), "zehn je Stunde");
        assert!(l.allow(&owner::AgentId::Session(99), t + Duration::from_secs(3700)));
    }

    #[test]
    fn the_agents_text_only_appears_with_the_switch() {
        for lang in [Lang::De, Lang::En] {
            assert!(!body(DesktopNote::Question, lang, None).contains("secret"));
            let b = body(DesktopNote::Question, lang, Some("secret\n\u{1b}[31m"));
            assert!(b.contains("secret") && !b.contains('\u{1b}') && !b.contains('\n'), "{b}");
        }
    }
}
