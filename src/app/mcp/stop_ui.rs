//! Not-Aus in der Oberfläche (#462): Knopf neben dem MCP-Status in der Fensterleiste, Zeilen in den Einstellungen. Anhalten
//! wirkt sofort und ohne Rückfrage; aufheben kann es nur der Nutzer hier (`App::set_agents_stopped`).

use super::*;

impl App {
    /// Knopf „Agenten anhalten“ bzw. „Fortsetzen“ links von `right`; liefert die rechte Kante für den nächsten Knopf.
    pub(super) fn stop_title_button(&mut self, ui: &egui::Ui, right: f32, min_left: f32) -> f32 {
        let lang = self.settings.language;
        let on = self.settings.agents_stopped;
        let label = if on { lang.t("Agenten angehalten · fortsetzen", "Agents stopped · resume") } else { "" };
        let col = crate::style::ui().danger;
        let g = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(12.5), col);
        let w = if on { g.size().x + 34.0 } else { 26.0 };
        if right - w < min_left && !on {
            return right;
        }
        let r = Rect::from_min_size(Pos2::new(right - w, ui.max_rect().top() + 4.0), Vec2::new(w, super::super::titlebar::BAR_HEIGHT - 8.0));
        let key = self.binding_text("stop_agents");
        let tip = if on {
            lang.t("Not-Aus ist an: Agenten und Chats können nur lesen. Klicken hebt ihn auf.", "Emergency stop is on: agents and chats can only read. Click to release it.").to_string()
        } else {
            let t = lang.t("Agenten anhalten (Not-Aus): alles Schreibende von Agenten und Chats wird sofort abgelehnt, Wartendes endet.", "Stop agents (emergency stop): everything agents and chats write is refused at once, waiting calls end.");
            if key.is_empty() { t.to_string() } else { format!("{t}\n{key}") }
        };
        let resp = super::super::titlebar::title_button(ui, r, Id::new("titlebar_stop_agents"), &tip, on);
        let c = Pos2::new(r.left() + 13.0, r.center().y);
        if on {
            // Dreieck = fortsetzen
            ui.painter().add(egui::Shape::convex_polygon(vec![c + Vec2::new(-3.5, -5.0), c + Vec2::new(-3.5, 5.0), c + Vec2::new(5.0, 0.0)], col, egui::Stroke::NONE));
            ui.painter().galley(Pos2::new(r.left() + 24.0, r.center().y - g.size().y / 2.0), g, col);
        } else {
            let col = if resp.hovered() { col } else { crate::style::dim(ui) };
            ui.painter().rect_filled(Rect::from_center_size(c, Vec2::splat(9.0)), 2.0, col);
        }
        if resp.clicked() {
            self.set_agents_stopped(!on);
        }
        r.left() - 4.0
    }

    /// Einstellungen → Agenten → Zugriff: Not-Aus und Grenzen je Agent.
    pub(in crate::app) fn stop_settings_ui(&mut self, ui: &mut egui::Ui, cx: &super::super::settings_items::RowCx) -> bool {
        use super::super::settings_items::srow;
        let lang = cx.lang;
        let mut dirty = false;
        let top = ui.cursor().top();
        srow(ui, cx, "agents_stopped", |ui| {
            let mut on = self.settings.agents_stopped;
            if crate::style::toggle(ui, &mut on).changed() {
                self.set_agents_stopped(on);
            }
        });
        srow(ui, cx, "agent_limit_writes", |ui| {
            let off = lang.t("aus", "off");
            dirty |= ui
                .add(egui::DragValue::new(&mut self.settings.agent_limit_writes).range(0..=10_000).speed(0.5).custom_formatter(|n, _| if n < 1.0 { off.to_string() } else { format!("{n:.0}") }))
                .changed();
        });
        srow(ui, cx, "agent_limit_sessions", |ui| {
            let off = lang.t("aus", "off");
            dirty |= ui
                .add(egui::DragValue::new(&mut self.settings.agent_limit_sessions).range(0..=1_000).speed(0.2).custom_formatter(|n, _| if n < 1.0 { off.to_string() } else { format!("{n:.0}") }))
                .changed();
        });
        super::super::tutorial::spot_since(ui, super::super::tutorial::Spot::McpStop, top);
        dirty
    }
}
