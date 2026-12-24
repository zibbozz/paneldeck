//! Kennungen der Prompt-Warteschlange für Agenten (#460, Detail 25): `queue_prompt` liefert `queue_id`,
//! `cancel_queued` nimmt einen eigenen wartenden Eintrag wieder heraus, `get_session`/`list_sessions` zeigen die
//! Einträge mit `queue_id`, `state` (`waiting`/`sent`) und `by_you`.
//!
//! Die Kennungen leben **nur im Speicher**: `state.json` speichert die Warteschlange weiter als Liste von Texten
//! (`SessionMeta::queue`, öffentliches Datenformat). Die Oberfläche bearbeitet, tauscht und löscht Einträge direkt in
//! dieser Liste; [`QueueTags::sync`] gleicht die Kennungen danach über die Texte ab (gleiche Stelle und gleicher Text,
//! sonst der erste freie gleiche Text; an gleicher Stelle bearbeitet → Kennung bleibt, gehört dann aber dem Nutzer).
//!
//! Texte bekommt ein Agent nur für seine eigenen Einträge zu sehen; was der Nutzer (oder eine Vorlage) eingereiht hat,
//! zeigt nur Kennung und Zustand. Kein egui.

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

/// Wie viele schon gesendete Einträge je Sitzung sichtbar bleiben (`state: "sent"`).
pub const SENT_KEEP: usize = 10;

/// Wer einen Eintrag eingereiht hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueBy {
    /// Nutzer, Vorlage oder Start-Prompt der Oberfläche (auch: ein vom Nutzer bearbeiteter Eintrag).
    User,
    /// Ein Agent (`caller` wie in `mcp_call`: Sitzung des Agenten bzw. Chat; `None` = externer Agent ohne Sitzung).
    Agent(Option<u64>),
}

/// Ein Eintrag mit Kennung.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub id: u64,
    pub by: QueueBy,
    text: String,
}

/// Was beim Herausnehmen schiefging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelError {
    /// Kennung unbekannt (nie vergeben, vom Nutzer gelöscht oder zu lange her).
    NotFound,
    /// Eintrag eines anderen (Nutzer oder anderer Agent).
    NotOwn,
    /// Schon an die Sitzung gegangen.
    AlreadySent,
}

/// Kennungen der Warteschlange einer Sitzung (parallel zu `SessionMeta::queue`).
#[derive(Clone, Debug, Default)]
pub struct QueueTags {
    waiting: Vec<Tag>,
    sent: VecDeque<Tag>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

impl QueueTags {
    /// Kennungen an die Texte der Warteschlange anpassen (nach Änderungen der Oberfläche oder beim Start).
    pub fn sync(&mut self, queue: &[String]) {
        if self.waiting.len() == queue.len() && self.waiting.iter().zip(queue).all(|(t, q)| t.text == *q) {
            return;
        }
        let mut old: Vec<Option<Tag>> = std::mem::take(&mut self.waiting).into_iter().map(Some).collect();
        let mut out: Vec<Option<Tag>> = vec![None; queue.len()];
        // 1. gleiche Stelle, gleicher Text
        for (i, q) in queue.iter().enumerate() {
            if old.get(i).and_then(|o| o.as_ref()).is_some_and(|o| o.text == *q) {
                out[i] = old[i].take();
            }
        }
        // 2. verschoben: erster freier Eintrag mit gleichem Text
        for (i, q) in queue.iter().enumerate() {
            if out[i].is_none() {
                if let Some(j) = old.iter().position(|o| o.as_ref().is_some_and(|o| o.text == *q)) {
                    out[i] = old[j].take();
                }
            }
        }
        // 3. an gleicher Stelle bearbeitet (gleiche Länge): Kennung bleibt, der Text ist jetzt der des Nutzers.
        let same_len = old.len() == queue.len();
        for (i, q) in queue.iter().enumerate() {
            if out[i].is_none() {
                let tag = match old.get_mut(i).and_then(Option::take).filter(|_| same_len) {
                    Some(t) => Tag { id: t.id, by: QueueBy::User, text: q.clone() },
                    None => Tag { id: next_id(), by: QueueBy::User, text: q.clone() },
                };
                out[i] = Some(tag);
            }
        }
        self.waiting = out.into_iter().flatten().collect();
    }

    /// Neuer Eintrag am Ende (der Text steht schon am Ende der Warteschlange). Liefert die Kennung.
    pub fn push_last(&mut self, by: QueueBy, text: &str) -> u64 {
        let id = next_id();
        self.waiting.push(Tag { id, by, text: text.to_string() });
        id
    }

    /// Der vorderste Eintrag gehört `by` (Start-Prompt von `create_session`). Liefert seine Kennung.
    pub fn claim_front(&mut self, queue: &[String], by: QueueBy) -> Option<u64> {
        self.sync(queue);
        let t = self.waiting.first_mut()?;
        t.by = by;
        Some(t.id)
    }

    /// Wartet ein Prompt eines Agenten (#461, beim Sperren einer Sitzung)?
    pub fn agent_waiting(&mut self, queue: &[String]) -> bool {
        self.sync(queue);
        self.waiting.iter().any(|t| matches!(t.by, QueueBy::Agent(_)))
    }

    /// Vordersten Eintrag zum Senden herausnehmen (vor `queue.remove(0)`).
    pub fn take_front(&mut self, queue: &[String]) -> Option<Tag> {
        self.sync(queue);
        (!self.waiting.is_empty()).then(|| self.waiting.remove(0))
    }

    /// Senden ging nicht: Eintrag wieder nach vorn.
    pub fn put_front(&mut self, tag: Tag) {
        self.waiting.insert(0, tag);
    }

    /// Eintrag ist an die Sitzung gegangen.
    pub fn mark_sent(&mut self, tag: Tag) {
        self.sent.push_back(tag);
        while self.sent.len() > SENT_KEEP {
            self.sent.pop_front();
        }
    }

    /// Zuletzt an die Sitzung gegangener Eintrag (#461, `get_events`).
    pub fn last_sent(&self) -> Option<(u64, QueueBy)> {
        self.sent.back().map(|t| (t.id, t.by))
    }

    /// Eigenen wartenden Eintrag herausnehmen (auch aus `queue`). Liefert die neue Länge der Warteschlange.
    pub fn cancel(&mut self, queue: &mut Vec<String>, id: u64, by: QueueBy) -> Result<usize, CancelError> {
        self.sync(queue);
        if let Some(pos) = self.waiting.iter().position(|t| t.id == id) {
            if self.waiting[pos].by != by {
                return Err(CancelError::NotOwn);
            }
            self.waiting.remove(pos);
            queue.remove(pos);
            return Ok(queue.len());
        }
        match self.sent.iter().find(|t| t.id == id) {
            Some(t) if t.by == by => Err(CancelError::AlreadySent),
            Some(_) => Err(CancelError::NotOwn),
            None => Err(CancelError::NotFound),
        }
    }

    /// Einträge für Agenten: zuerst die zuletzt gesendeten (älteste zuerst), dann die wartenden in Reihenfolge.
    /// `text` nur bei eigenen Einträgen und nur mit `with_text` (nie Texte des Nutzers oder anderer Agenten).
    pub fn view(&self, by: QueueBy, with_text: bool) -> Vec<Value> {
        let one = |t: &Tag, state: &str| {
            let mine = t.by == by && matches!(by, QueueBy::Agent(_));
            let mut v = json!({"queue_id": t.id, "state": state, "by_you": mine});
            if mine && with_text {
                v["text"] = Value::String(t.text.clone());
            }
            v
        };
        self.sent.iter().map(|t| one(t, "sent")).chain(self.waiting.iter().map(|t| one(t, "waiting"))).collect()
    }

    /// Kennungen der wartenden Einträge (Tests, Protokoll).
    #[cfg(test)]
    pub fn waiting_ids(&self) -> Vec<u64> {
        self.waiting.iter().map(|t| t.id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    const ME: QueueBy = QueueBy::Agent(Some(7));
    const OTHER: QueueBy = QueueBy::Agent(None);

    #[test]
    fn push_cancel_and_ownership() {
        let mut queue = q(&["user text"]);
        let mut t = QueueTags::default();
        t.sync(&queue);
        queue.push("mine".into());
        let id = t.push_last(ME, "mine");
        queue.push("other".into());
        let other = t.push_last(OTHER, "other");
        let user = t.waiting_ids()[0];
        assert_eq!(t.cancel(&mut queue, user, ME), Err(CancelError::NotOwn), "Eintrag des Nutzers");
        assert_eq!(t.cancel(&mut queue, other, ME), Err(CancelError::NotOwn), "Eintrag eines anderen Agenten");
        assert_eq!(t.cancel(&mut queue, 999_999_999, ME), Err(CancelError::NotFound));
        assert_eq!(t.cancel(&mut queue, id, ME), Ok(2));
        assert_eq!(queue, q(&["user text", "other"]));
        assert_eq!(t.cancel(&mut queue, id, ME), Err(CancelError::NotFound), "schon heraus");
    }

    #[test]
    fn sent_entries_stay_visible_and_cannot_be_cancelled() {
        let mut queue = q(&[]);
        let mut t = QueueTags::default();
        queue.push("a".into());
        let id = t.push_last(ME, "a");
        let tag = t.take_front(&queue).unwrap();
        queue.remove(0);
        t.mark_sent(tag);
        assert_eq!(t.cancel(&mut queue, id, ME), Err(CancelError::AlreadySent));
        assert_eq!(t.cancel(&mut queue, id, OTHER), Err(CancelError::NotOwn));
        let v = t.view(ME, true);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0]["state"], "sent");
        assert_eq!(v[0]["by_you"], true);
        assert_eq!(v[0]["text"], "a");
        for i in 0..(SENT_KEEP + 5) {
            let s = format!("x{i}");
            queue.push(s.clone());
            t.push_last(ME, &s);
            let tag = t.take_front(&queue).unwrap();
            queue.remove(0);
            t.mark_sent(tag);
        }
        assert_eq!(t.view(ME, false).len(), SENT_KEEP, "nur die letzten gesendeten");
    }

    #[test]
    fn failed_send_puts_the_entry_back() {
        let queue = q(&["a", "b"]);
        let mut t = QueueTags::default();
        t.sync(&queue);
        let ids = t.waiting_ids();
        let tag = t.take_front(&queue).unwrap();
        t.put_front(tag);
        assert_eq!(t.waiting_ids(), ids);
    }

    #[test]
    fn texts_only_for_own_entries() {
        let mut queue = q(&["secret of the user"]);
        let mut t = QueueTags::default();
        t.sync(&queue);
        queue.push("mine".into());
        t.push_last(ME, "mine");
        queue.push("theirs".into());
        t.push_last(OTHER, "theirs");
        let v = t.view(ME, true);
        assert_eq!(v.len(), 3);
        assert_eq!((v[0]["by_you"].as_bool(), v[0].get("text")), (Some(false), None));
        assert_eq!(v[1]["text"], "mine");
        assert_eq!(v[2].get("text"), None);
        let all = serde_json::to_string(&t.view(OTHER, true)).unwrap();
        assert!(!all.contains("secret") && !all.contains("mine") && all.contains("theirs"));
        assert!(!serde_json::to_string(&t.view(ME, false)).unwrap().contains("mine"), "ohne with_text keine Texte");
        // Nutzer (kein Agent) sieht nie by_you
        assert!(t.view(QueueBy::User, true).iter().all(|e| e["by_you"] == false && e.get("text").is_none()));
    }

    #[test]
    fn sync_follows_ui_edits() {
        let mut queue = q(&["a", "b", "c"]);
        let mut t = QueueTags::default();
        t.sync(&queue);
        let ids = t.waiting_ids();
        // tauschen
        queue.swap(0, 1);
        t.sync(&queue);
        assert_eq!(t.waiting_ids(), vec![ids[1], ids[0], ids[2]]);
        // löschen
        queue.remove(1);
        t.sync(&queue);
        assert_eq!(t.waiting_ids(), vec![ids[1], ids[2]]);
        // gleiche Texte: Reihenfolge bleibt stabil
        let mut queue = q(&["x", "x"]);
        let mut t = QueueTags::default();
        t.sync(&queue);
        let ids = t.waiting_ids();
        t.sync(&queue);
        assert_eq!(t.waiting_ids(), ids);
        // an Ort und Stelle bearbeitet: Kennung bleibt, gehört aber dem Nutzer (Text wird nie gezeigt)
        let mut queue2 = q(&["mine"]);
        let mut t2 = QueueTags::default();
        let id = t2.push_last(ME, "mine");
        queue2[0] = "edited by the user".into();
        t2.sync(&queue2);
        assert_eq!(t2.waiting_ids(), vec![id]);
        assert_eq!(t2.cancel(&mut queue2, id, ME), Err(CancelError::NotOwn));
        assert!(t2.view(ME, true)[0].get("text").is_none());
        // geleert
        queue.clear();
        t.sync(&queue);
        assert!(t.waiting_ids().is_empty());
    }

    #[test]
    fn claim_front_marks_the_start_prompt() {
        let queue = q(&["start", "later"]);
        let mut t = QueueTags::default();
        let id = t.claim_front(&queue, ME).unwrap();
        assert_eq!(t.waiting_ids()[0], id);
        let v = t.view(ME, true);
        assert_eq!((v[0]["by_you"].as_bool(), v[0]["text"].as_str()), (Some(true), Some("start")));
        assert_eq!(v[1]["by_you"], false);
        assert!(QueueTags::default().claim_front(&[], ME).is_none());
    }
}
