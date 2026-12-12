//! Warteschlange der Bildaufträge (#483, Design #482 Nr. 18): Aufträge laufen nacheinander. „Erzeugen“ (Strg+Eingabe)
//! stellt den Auftrag vor die eigenen wartenden Aufträge, „In Warteschlange“ (Strg+Umschalt+Eingabe) ans Ende der eigenen.
//! Aufträge von Agenten (Welle 2, #484) stehen immer hinter denen des Nutzers; Umsortieren hält diese Grenze ein.
//! Wartende lassen sich abbrechen (sofort weg) und verschieben; ein laufender Auftrag wird zum Abbruch markiert, den der
//! Runner an sd-server weitergibt. Die Warteschlange lässt sich anhalten (der laufende Auftrag läuft zu Ende).
//!
//! Reine Datenstruktur ohne Threads und Uhren (die Zeit kommt von außen), damit sie sich vollständig testen lässt.

use super::params::GenParams;
use std::sync::Arc;
use std::time::Duration;

/// Höchstens so viele wartende Aufträge.
pub const MAX_QUEUED: usize = 200;
/// So viele fertige Aufträge bleiben für die Anzeige („Heute fertig“).
pub const KEEP_DONE: usize = 100;

/// Wer den Auftrag gestellt hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    User,
    /// Ein Agent bzw. lokaler Chat (Welle 2); `label` = Anzeige („agent (<chat>)“), `caller` = Kennung der aufrufenden
    /// Sitzung bzw. des Chats (eindeutig; damit findet der Chat seinen Auftrag für Fortschritt und Vorschau).
    Agent { label: String, caller: Option<u64> },
}

impl Origin {
    pub fn is_user(&self) -> bool {
        *self == Origin::User
    }

    /// Wert in der Galerie (`origin`): `user` bzw. `agent`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Origin::User => "user",
            Origin::Agent { .. } => "agent",
        }
    }
}

/// Wohin ein neuer Auftrag kommt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// „Erzeugen“: vor die wartenden Aufträge derselben Herkunft.
    Front,
    /// „In Warteschlange“: ans Ende der Aufträge derselben Herkunft.
    Back,
}

/// Fortschritt des laufenden Auftrags (aus `GET /sdcpp/v1/jobs/{id}`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    /// Stufe von sd-server (`loading` = Paneldeck lädt das Modell, sonst `conditioning`, `sampling`, `vae_decode` …).
    pub stage: String,
    pub step: u32,
    pub total_steps: u32,
    /// Durchgang (1 … `variants`).
    pub variant: u32,
    pub variants: u32,
    /// Bild im Durchgang (1 … `batch`).
    pub image: u32,
    pub images: u32,
    /// Seit dem Start des Auftrags (ohne Wartezeit).
    pub elapsed: Duration,
    /// Seit dem Beginn der aktuellen Stufe.
    pub stage_elapsed: Duration,
    /// Letzte Vorschau (PNG) und ihr Schritt.
    pub preview: Option<Arc<Vec<u8>>>,
    pub preview_step: u32,
}

impl Progress {
    /// Geschätzte Restzeit aus der Sampling-Geschwindigkeit (nur während des Samplings bekannt).
    pub fn remaining(&self) -> Option<Duration> {
        if self.stage != "sampling" || self.step == 0 || self.total_steps == 0 {
            return None;
        }
        let per = self.stage_elapsed.as_secs_f64() / f64::from(self.step);
        let this = f64::from(self.total_steps.saturating_sub(self.step)) * per;
        // weitere Bilder dieses Durchgangs und weitere Durchgänge (gleiche Schrittzahl, ohne Laden)
        let images_left = self.images.saturating_sub(self.image.max(1)) + self.variants.saturating_sub(self.variant.max(1)) * self.images.max(1);
        let rest = f64::from(images_left) * f64::from(self.total_steps) * per;
        Some(Duration::from_secs_f64(this + rest))
    }

    /// Anteil des ganzen Auftrags (0–1) für den Balken.
    pub fn fraction(&self) -> f32 {
        let images = self.images.max(1) * self.variants.max(1);
        let done = (self.variant.max(1) - 1) * self.images.max(1) + self.image.max(1) - 1;
        let within = if self.total_steps > 0 { self.step as f32 / self.total_steps as f32 } else { 0.0 };
        ((done as f32 + within.min(1.0)) / images as f32).clamp(0.0, 1.0)
    }
}

/// Zustand eines Auftrags.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Queued,
    /// Wartet auf die Entscheidung bei einem Speicherkonflikt (Band über der Vorschau, #482 Nr. 19).
    NeedsDecision(super::memory::Conflict),
    Running,
    Done,
    Failed(String),
    Cancelled,
}

impl State {
    pub fn finished(&self) -> bool {
        matches!(self, State::Done | State::Failed(_) | State::Cancelled)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            State::Queued => "queued",
            State::NeedsDecision(_) => "needs_decision",
            State::Running => "running",
            State::Done => "done",
            State::Failed(_) => "failed",
            State::Cancelled => "cancelled",
        }
    }
}

/// Ein Auftrag.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: u64,
    pub origin: Origin,
    pub params: GenParams,
    pub state: State,
    /// Zeit des Einreihens (Unix-Sekunden, von außen).
    pub created: u64,
    pub progress: Progress,
    /// Abbruch angefordert (läuft noch bis zum nächsten Prüfpunkt von sd-server).
    pub cancel: bool,
    /// Kennungen der erzeugten Bilder in der Galerie.
    pub images: Vec<String>,
}

/// Die Warteschlange.
#[derive(Debug, Default)]
pub struct Queue {
    /// Wartende Aufträge in Reihenfolge (Nutzer vor Agenten).
    pending: Vec<Job>,
    running: Option<Job>,
    done: Vec<Job>,
    paused: bool,
    next_id: u64,
}

/// Warum ein Auftrag nicht eingereiht wurde.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddError {
    Full,
    Invalid(Vec<super::params::ParamError>),
}

impl Queue {
    pub fn new() -> Queue {
        Queue { next_id: 1, ..Default::default() }
    }

    /// Auftrag einreihen; liefert seine Kennung. Ungültige Parameter werden abgewiesen.
    pub fn add(&mut self, params: GenParams, origin: Origin, place: Placement, now: u64) -> Result<u64, AddError> {
        let errs = params.validate();
        if !errs.is_empty() {
            return Err(AddError::Invalid(errs));
        }
        if self.pending.len() >= MAX_QUEUED {
            return Err(AddError::Full);
        }
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        let user = origin.is_user();
        let job = Job { id, origin, params, state: State::Queued, created: now, progress: Progress::default(), cancel: false, images: Vec::new() };
        // Bereich derselben Herkunft: Nutzer = [0, erste Agenten-Stelle), Agenten = [erste Agenten-Stelle, Ende)
        let split = self.pending.iter().position(|j| !j.origin.is_user()).unwrap_or(self.pending.len());
        let at = match (user, place) {
            (true, Placement::Front) => 0,
            (true, Placement::Back) => split,
            (false, Placement::Front) => split,
            (false, Placement::Back) => self.pending.len(),
        };
        self.pending.insert(at, job);
        Ok(id)
    }

    /// Wartenden Auftrag eine Stelle nach vorn (`up`) bzw. hinten schieben – nur innerhalb derselben Herkunft.
    pub fn shift(&mut self, id: u64, up: bool) -> bool {
        let Some(i) = self.pending.iter().position(|j| j.id == id) else { return false };
        let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|&k| k < self.pending.len()) };
        let Some(j) = j else { return false };
        if self.pending[i].origin.is_user() != self.pending[j].origin.is_user() {
            return false;
        }
        self.pending.swap(i, j);
        true
    }

    /// Wartenden Auftrag an eine Stelle ziehen (Ziehen mit dem Griff); die Grenze Nutzer/Agenten gilt.
    pub fn move_to(&mut self, id: u64, index: usize) -> bool {
        let Some(i) = self.pending.iter().position(|j| j.id == id) else { return false };
        let user = self.pending[i].origin.is_user();
        let job = self.pending.remove(i);
        let split = self.pending.iter().position(|j| !j.origin.is_user()).unwrap_or(self.pending.len());
        let at = if user { index.min(split) } else { index.clamp(split, self.pending.len()) };
        self.pending.insert(at, job);
        at != i
    }

    /// Abbrechen: wartend = sofort entfernt (als abgebrochen bei den fertigen), laufend = Abbruch angefordert.
    pub fn cancel(&mut self, id: u64) -> bool {
        if let Some(i) = self.pending.iter().position(|j| j.id == id) {
            let mut j = self.pending.remove(i);
            j.state = State::Cancelled;
            self.push_done(j);
            return true;
        }
        match self.running.as_mut() {
            Some(r) if r.id == id && !r.cancel => {
                r.cancel = true;
                true
            }
            _ => false,
        }
    }

    /// Alle wartenden Aufträge einer Herkunft abbrechen (z. B. ein Agent wird gestoppt); liefert die Zahl.
    pub fn cancel_where(&mut self, pred: impl Fn(&Job) -> bool) -> usize {
        let ids: Vec<u64> = self.pending.iter().filter(|j| pred(j)).map(|j| j.id).collect();
        ids.iter().filter(|id| self.cancel(**id)).count()
    }

    pub fn set_paused(&mut self, on: bool) {
        self.paused = on;
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Nächsten Auftrag starten (`None`, wenn angehalten, einer läuft oder nichts wartet).
    pub fn start_next(&mut self) -> Option<Job> {
        if self.paused || self.running.is_some() || self.pending.is_empty() {
            return None;
        }
        let mut j = self.pending.remove(0);
        j.state = State::Running;
        self.running = Some(j.clone());
        Some(j)
    }

    pub fn running(&self) -> Option<&Job> {
        self.running.as_ref()
    }

    /// Fortschritt bzw. Zustand des laufenden Auftrags ändern (nur wenn `id` läuft).
    pub fn update_running(&mut self, id: u64, f: impl FnOnce(&mut Job)) -> bool {
        match self.running.as_mut() {
            Some(r) if r.id == id => {
                f(r);
                true
            }
            _ => false,
        }
    }

    /// Ist für den laufenden Auftrag ein Abbruch angefordert?
    pub fn cancel_requested(&self, id: u64) -> bool {
        self.running.as_ref().is_some_and(|r| r.id == id && r.cancel)
    }

    /// Laufenden Auftrag beenden.
    pub fn finish(&mut self, id: u64, state: State) -> bool {
        match self.running.take() {
            Some(mut r) if r.id == id => {
                r.state = state;
                self.push_done(r);
                true
            }
            other => {
                self.running = other;
                false
            }
        }
    }

    fn push_done(&mut self, j: Job) {
        self.done.insert(0, j);
        self.done.truncate(KEEP_DONE);
    }

    pub fn pending(&self) -> &[Job] {
        &self.pending
    }

    /// Fertige Aufträge, neueste zuerst.
    pub fn done(&self) -> &[Job] {
        &self.done
    }

    /// Stelle in der Warteschlange (1 = als Nächstes; 0 = läuft; `None` = nicht wartend).
    pub fn position(&self, id: u64) -> Option<usize> {
        if self.running.as_ref().is_some_and(|r| r.id == id) {
            return Some(0);
        }
        self.pending.iter().position(|j| j.id == id).map(|i| i + 1)
    }

    pub fn get(&self, id: u64) -> Option<&Job> {
        self.running.iter().chain(self.pending.iter()).chain(self.done.iter()).find(|j| j.id == id)
    }

    /// Zahl für das Abzeichen der Ansicht („Bilder 2/5“: laufend + wartend).
    pub fn active_count(&self) -> usize {
        self.pending.len() + usize::from(self.running.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(prompt: &str) -> GenParams {
        GenParams { model: "C:/m.safetensors".into(), prompt: prompt.into(), ..Default::default() }
    }

    fn order(q: &Queue) -> Vec<String> {
        q.pending().iter().map(|j| j.params.prompt.clone()).collect()
    }

    fn agent() -> Origin {
        Origin::Agent { label: "agent (chat)".into(), caller: None }
    }

    #[test]
    fn generate_goes_in_front_of_own_jobs_and_queue_to_their_end_agents_always_behind() {
        let mut q = Queue::new();
        q.add(p("u1"), Origin::User, Placement::Back, 1).unwrap();
        q.add(p("a1"), agent(), Placement::Back, 2).unwrap();
        q.add(p("u2"), Origin::User, Placement::Back, 3).unwrap();
        assert_eq!(order(&q), ["u1", "u2", "a1"], "„In Warteschlange“: ans Ende der eigenen, vor die Agenten");
        q.add(p("u0"), Origin::User, Placement::Front, 4).unwrap();
        assert_eq!(order(&q), ["u0", "u1", "u2", "a1"], "„Erzeugen“: vor die eigenen");
        q.add(p("a0"), agent(), Placement::Front, 5).unwrap();
        q.add(p("a2"), agent(), Placement::Back, 6).unwrap();
        assert_eq!(order(&q), ["u0", "u1", "u2", "a0", "a1", "a2"]);
        // läuft schon einer: „Erzeugen“ unterbricht ihn nicht
        let r = q.start_next().unwrap();
        assert_eq!((r.params.prompt.as_str(), r.state.clone()), ("u0", State::Running));
        assert!(q.start_next().is_none(), "nur einer gleichzeitig");
        q.add(p("u9"), Origin::User, Placement::Front, 7).unwrap();
        assert_eq!(order(&q)[0], "u9");
        assert_eq!(q.position(r.id), Some(0));
        assert_eq!(q.active_count(), 7);
        // ungültig bzw. voll
        assert!(matches!(q.add(GenParams::default(), Origin::User, Placement::Back, 8), Err(AddError::Invalid(_))));
    }

    #[test]
    fn reordering_keeps_the_user_agent_boundary() {
        let mut q = Queue::new();
        let u1 = q.add(p("u1"), Origin::User, Placement::Back, 1).unwrap();
        let u2 = q.add(p("u2"), Origin::User, Placement::Back, 1).unwrap();
        let a1 = q.add(p("a1"), agent(), Placement::Back, 1).unwrap();
        let a2 = q.add(p("a2"), agent(), Placement::Back, 1).unwrap();
        assert!(q.shift(u2, true));
        assert_eq!(order(&q), ["u2", "u1", "a1", "a2"]);
        assert!(!q.shift(u1, false), "Nutzer nie hinter einen Agenten");
        assert!(!q.shift(a1, true), "Agent nie vor den Nutzer");
        assert!(!q.shift(u2, true), "schon vorn");
        assert!(q.shift(a1, false));
        assert_eq!(order(&q), ["u2", "u1", "a2", "a1"]);
        assert!(q.move_to(a1, 0));
        assert_eq!(order(&q), ["u2", "u1", "a1", "a2"], "Ziehen nach vorn endet an der Grenze");
        assert!(q.move_to(u2, 99));
        assert_eq!(order(&q), ["u1", "u2", "a1", "a2"], "Ziehen nach hinten endet an der Grenze");
        assert!(!q.move_to(a2, 99), "bleibt, wo es ist");
        assert!(!q.shift(999, true));
    }

    #[test]
    fn cancel_pause_and_finish() {
        let mut q = Queue::new();
        let a = q.add(p("a"), Origin::User, Placement::Back, 1).unwrap();
        let b = q.add(p("b"), Origin::User, Placement::Back, 1).unwrap();
        let c = q.add(p("c"), agent(), Placement::Back, 1).unwrap();
        q.set_paused(true);
        assert!(q.start_next().is_none(), "angehalten");
        q.set_paused(false);
        let r = q.start_next().unwrap();
        assert_eq!(r.id, a);
        assert!(q.cancel(b), "wartend: sofort weg");
        assert_eq!(q.get(b).map(|j| j.state.clone()), Some(State::Cancelled));
        assert!(q.cancel(a), "laufend: Abbruch angefordert");
        assert!(q.cancel_requested(a));
        assert!(!q.cancel(a), "nur einmal");
        assert!(q.update_running(a, |j| j.progress.step = 3));
        assert!(!q.update_running(c, |_| {}));
        assert!(!q.finish(c, State::Done), "läuft nicht");
        assert!(q.finish(a, State::Cancelled));
        assert_eq!(q.done().iter().map(|j| j.id).collect::<Vec<_>>(), vec![a, b], "neueste zuerst");
        assert_eq!(q.cancel_where(|j| !j.origin.is_user()), 1);
        assert!(q.pending().is_empty() && q.running().is_none());
    }

    #[test]
    fn progress_gives_fraction_and_time_left() {
        let mut pr = Progress { stage: "sampling".into(), step: 5, total_steps: 20, variant: 1, variants: 2, image: 1, images: 1, stage_elapsed: Duration::from_secs(5), ..Default::default() };
        assert_eq!(pr.remaining(), Some(Duration::from_secs(15 + 20)), "Rest dieses Bildes + ein weiterer Durchgang");
        assert!((pr.fraction() - 0.125).abs() < 1e-6);
        pr.stage = "vae_decode".into();
        assert_eq!(pr.remaining(), None);
        assert_eq!(Progress::default().fraction(), 0.0);
    }
}
