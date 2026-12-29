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

/// Eine Zeile des Aufrufprotokolls mit dem Knopf rechts: Der Knopf wird zuerst rechts angeordnet und bleibt immer ganz
/// sichtbar; der Text links bekommt den Rest der Breite und wird bei Bedarf mit „…“ gekürzt (ganzer Text als Tooltip).
/// Vorher stand beides in einer Zeile ohne Umbruch – bei langen Einträgen lag der Knopf rechts außerhalb (bei der
/// Standardbreite des Einstellungsfensters abgeschnitten). Liefert (Text, Knopf).
pub(super) fn log_row(ui: &mut egui::Ui, line: RichText, b: &Btn) -> (egui::Response, egui::Response) {
    egui::containers::Sides::new().shrink_left().truncate().show(
        ui,
        |ui| ui.add(egui::Label::new(line)),
        |ui| {
            let r = ui.add_enabled(b.enabled, egui::Button::new(RichText::new(b.label).small()));
            if b.enabled { r.on_hover_text(&b.tip) } else { r.on_disabled_hover_text(&b.tip) }
        },
    )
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

    /// Abschluss-Durchgang: Der Knopf einer langen Zeile liegt immer ganz in der Breite (auch „Rückgängig gemacht“) und
    /// überlappt den Text nicht – im Rollbereich wie im Aufrufprotokoll, bei Standard- und schmaler Breite.
    #[test]
    fn undo_button_of_a_long_row_stays_fully_visible() {
        let long = format!("12s  run_app_command #7  {}", "tickets.type.update {\"project\":\"PAN\",\"name\":\"x\"} ".repeat(12));
        for width in [916.0, 640.0, 360.0] {
            for (lang, check) in [(Lang::De, Check::Ready), (Lang::De, Check::Undone), (Lang::En, Check::Stale)] {
                let ctx = egui::Context::default();
                let mut seen = None;
                for i in 0..3 {
                    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0))), time: Some(i as f64 * 0.05), ..Default::default() };
                    let _ = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let outer = ui.max_rect();
                            egui::ScrollArea::vertical().id_salt("log").show(ui, |ui| {
                                let b = button(lang, check, None);
                                let (text, btn) = log_row(ui, RichText::new(long.clone()).small().monospace(), &b);
                                seen = Some((outer, text.rect, btn.rect));
                            });
                        });
                    });
                }
                let (outer, text, btn) = seen.unwrap();
                assert!(btn.width() > 10.0 && btn.right() <= outer.right() + 0.5 && btn.left() >= outer.left(), "{width} {check:?}: {btn:?} in {outer:?}");
                assert!(text.right() <= btn.left(), "{width} {check:?}: Text {text:?} überlappt Knopf {btn:?}");
                assert!(text.width() > 0.0, "{width}: Text sichtbar");
            }
        }
    }
}
