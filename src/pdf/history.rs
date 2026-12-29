//! Rückgängig/Wiederholen über Schnappschüsse (Entscheidung C): jeder Stand ist das vollständige PDF in Bytes. Höchstens
//! [`super::UNDO_BUDGET_BYTES`] je Reiter; reicht das nicht, fallen die ältesten Stände weg (`dropped` für den Hinweis).

use std::collections::VecDeque;
use std::sync::Arc;

pub type Snap = Arc<Vec<u8>>;

#[derive(Default)]
pub struct History {
    undo: VecDeque<(Snap, String)>,
    redo: Vec<(Snap, String)>,
    budget: usize,
    /// Ältere Stände sind wegen der Grenze weggefallen (Hinweis an den Nutzer).
    pub dropped: bool,
}

impl History {
    pub fn new(budget: usize) -> Self {
        History { budget, ..Default::default() }
    }

    fn bytes(&self) -> usize {
        self.undo.iter().chain(self.redo.iter()).map(|(s, _)| s.len()).sum()
    }

    /// Stand vor einer Änderung merken (`label`: was geändert wurde, für das Menü). Wiederholen verfällt.
    pub fn push(&mut self, before: Snap, label: impl Into<String>) {
        self.redo.clear();
        self.undo.push_back((before, label.into()));
        while self.bytes() > self.budget && self.undo.len() > 1 {
            self.undo.pop_front();
            self.dropped = true;
        }
        if self.bytes() > self.budget {
            // Ein einzelner Stand ist größer als die Grenze: keinen behalten.
            self.undo.clear();
            self.dropped = true;
        }
    }

    /// Einen Schritt zurück: liefert den vorigen Stand; `current` wandert nach „Wiederholen“.
    pub fn undo(&mut self, current: Snap) -> Option<(Snap, String)> {
        let (prev, label) = self.undo.pop_back()?;
        self.redo.push((current, label.clone()));
        Some((prev, label))
    }

    pub fn redo(&mut self, current: Snap) -> Option<(Snap, String)> {
        let (next, label) = self.redo.pop()?;
        self.undo.push_back((current, label.clone()));
        Some((next, label))
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.back().map(|(_, l)| l.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|(_, l)| l.as_str())
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}
