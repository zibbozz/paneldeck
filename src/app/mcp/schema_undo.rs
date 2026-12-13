//! Knopf „Rückgängig“ im Aufrufprotokoll für Schema-Änderungen von Agenten (#545, 3.12.0). Die Logik (Gegenbefehle,
//! Fingerabdruck, Ausführung als Nutzer) steht in `crate::planning::agent::schema_undo`; hier nur Zustand je Eintrag,
//! Beschriftung, Hinweistexte und das Ausführen in der UI-Schleife.

use super::*;
use crate::planning::agent::schema_undo::{self as su, Check};

/// Beschriftung, Aktivierung und Hinweis des Knopfs für einen Eintrag.
pub(super) struct Btn {
    pub label: &'static str,
    pub enabled: bool,
    pub tip: String,
}

pub(super) fn button(lang: Lang, check: Check, note: Option<&str>) -> Btn {
    let (label, enabled, mut tip) = match check {
        Check::Ready => (
            lang.t("Rückgängig", "Undo"),
            true,
            lang.t(
                "Stellt den Stand vor der Änderung des Agenten wieder her. Läuft als du, nicht als Agent. Die Liste gilt nur bis zum Neustart von Paneldeck.",
                "Restores the state from before the agent's change. Runs as you, not as the agent. The list lasts only until Paneldeck restarts.",
            )
            .to_string(),
        ),
        Check::Undone => (lang.t("Rückgängig gemacht", "Undone"), false, lang.t("Diese Änderung ist schon rückgängig gemacht.", "This change has already been undone.").to_string()),
        Check::Created => (
            lang.t("Rückgängig", "Undo"),
            false,
            lang.t(
                "Neu Angelegtes hat kein Rückgängig: Agenten löschen nichts. Wenn du es nicht brauchst, lösche es von Hand.",
                "Newly created items have no undo: agents never delete anything. If you do not need it, delete it by hand.",
            )
            .to_string(),
        ),
        Check::Stale => (
            lang.t("Rückgängig", "Undo"),
            false,
            lang.t(
                "Nicht mehr möglich: Dasselbe Element wurde seither erneut geändert (von dir oder einem Agenten). Rückgängig würde diese spätere Änderung überschreiben. Mache zuerst die neuere Änderung rückgängig.",
                "No longer possible: the same item was changed again since (by you or an agent). Undo would overwrite that later change. Undo the newer change first.",
            )
            .to_string(),
        ),
    };
    if let (true, Some(n)) = (enabled, note) {
        tip.push('\n');
        tip.push_str(n);
    }
    Btn { label, enabled, tip }
}

impl App {
    /// Zustand des Knopfs je Protokolleintrag (`None` = keine Schema-Änderung).
    pub(super) fn schema_undo_checks(&self) -> Vec<Option<Check>> {
        let conn = self.db.as_ref().map(|d| &d.conn);
        self.mcp.log.iter().map(|e| e.undo.as_ref().map(|u| conn.map(|c| su::check(c, u)).unwrap_or(Check::Stale))).collect()
    }

    /// Gegenbefehle des Eintrags `idx` (im Aufrufprotokoll) als Nutzer ausführen.
    pub(super) fn schema_undo_run(&mut self, idx: usize) {
        let lang = state::lang();
        let Some(db) = self.db.as_ref() else {
            return;
        };
        let Some(u) = self.mcp.log.get_mut(idx).and_then(|e| e.undo.as_mut()) else {
            return;
        };
        match su::apply(&db.conn, lang, u) {
            Ok(()) => {
                let text = mcp::short(&format!("{}: {}", lang.t("Rückgängig gemacht", "Undone"), u.text), 140);
                self.push_toast(text, super::super::toasts::ToastKind::Info, None);
                self.tasks.invalidate();
                self.plan.invalidate();
                self.wins.data_gen += 1;
            }
            Err(e) => {
                let text = mcp::short(&format!("{}: {e}", lang.t("Rückgängig nicht möglich", "Undo not possible")), 200);
                self.push_toast(text, super::super::toasts::ToastKind::Warning, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_states_and_texts_are_bilingual() {
        for lang in [Lang::De, Lang::En] {
            let ready = button(lang, Check::Ready, Some("NOTE"));
            assert!(ready.enabled && ready.tip.ends_with("NOTE"));
            for c in [Check::Undone, Check::Created, Check::Stale] {
                let b = button(lang, c, Some("NOTE"));
                assert!(!b.enabled && !b.tip.contains("NOTE") && !b.tip.is_empty() && !b.label.is_empty(), "{c:?}");
            }
        }
        assert!(button(Lang::En, Check::Created, None).tip.contains("never delete"));
        assert!(button(Lang::De, Check::Created, None).tip.contains("löschen"));
        assert!(button(Lang::En, Check::Stale, None).tip.contains("changed again"));
        assert_eq!(button(Lang::En, Check::Undone, None).label, "Undone");
    }
}
