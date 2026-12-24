//! Abzeichen an der Sitzung (#461, 3.14.0): Seitenleiste und Kopfzeile zeigen, dass ein Agent die Sitzung besitzt
//! (Symbol, Tooltip mit Agent und seit wann), leuchten bei jedem Schreiben eines Agenten kurz auf und zeigen ein
//! Schloss, solange der Nutzer die Sitzung für Agenten gesperrt hat (Hands-off).
//!
//! Berechnet je Bild in `marks_tick` (`McpState::marks`), damit die Bereiche ohne Zugriff auf `App` zeichnen können.

use super::*;
use crate::state::AgentOwner;

/// So lange leuchtet das Abzeichen nach dem Schreiben eines Agenten.
const FLASH: Duration = Duration::from_millis(1500);

/// Abzeichen einer Sitzung.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::app) enum AgentMark {
    /// Für Agenten gesperrt.
    Lock,
    /// Ein Agent besitzt die Sitzung (`owner`, `since` = ms seit 1970, `None` = schon vor diesem Start) oder hat gerade
    /// hineingeschrieben (`flash` 1.0 → 0.0; `owner` leer = nur geschrieben).
    Agent { owner: Option<String>, since: Option<u64>, flash: f32 },
}

impl AgentMark {
    /// Zeile für den Tooltip.
    pub(in crate::app) fn tip(&self, lang: Lang) -> Option<String> {
        Some(match self {
            AgentMark::Lock => lang.t("Für Agenten gesperrt (Hands-off): Agenten dürfen nur lesen. Lösen: Rechtsklick auf die Sitzung.", "Locked for agents (hands-off): agents may only read. Unlock: right-click the session.").to_string(),
            AgentMark::Agent { owner: Some(o), since, .. } => {
                let mut t = format!("{} {o}", lang.t("Gehört dem Agenten:", "Owned by the agent:"));
                match since {
                    Some(ms) => t += &format!(" ({} {})", lang.t("seit", "since"), clock(*ms)),
                    None => t += lang.t(" (seit einem früheren Start)", " (since an earlier start)"),
                }
                t
            }
            AgentMark::Agent { .. } => lang.t("Ein Agent hat hier gerade geschrieben.", "An agent has just written here.").to_string(),
        })
    }

    /// Symbol um `c` zeichnen (Kante 16 px).
    pub(in crate::app) fn paint(&self, ui: &egui::Ui, c: egui::Pos2, weak: egui::Color32) {
        match self {
            AgentMark::Lock => style::paint_icon(ui.painter(), style::Icon::Lock, c, style::brand()),
            AgentMark::Agent { flash, .. } => {
                if *flash > 0.0 {
                    ui.painter().circle_filled(c, 9.0, style::accent().gamma_multiply(0.45 * flash));
                }
                let col = if *flash > 0.0 { style::accent() } else { weak };
                style::paint_icon(ui.painter(), style::Icon::Agent, c, col);
            }
        }
    }

    /// Dasselbe in der Kopfzeile eines Bereichs, mit eigenem Tooltip.
    pub(in crate::app) fn header(&self, ui: &mut egui::Ui, id: u64, c: egui::Pos2, weak: egui::Color32, lang: Lang) {
        self.paint(ui, c, weak);
        let r = egui::Rect::from_center_size(c, egui::Vec2::splat(16.0));
        let resp = ui.interact(r, egui::Id::new(("agent_mark", id)), egui::Sense::hover());
        if let Some(t) = self.tip(lang) {
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, t.clone()));
            resp.on_hover_text(t);
        }
    }
}

/// Uhrzeit (heute) bzw. Datum und Uhrzeit in Ortszeit.
fn clock(ms: u64) -> String {
    let iso = |ms: i64| crate::gitinfo::iso_local(ms);
    let (then, now) = (iso(ms as i64), iso(crate::gitinfo::now_ms()));
    match (then.get(..10), then.get(11..16)) {
        (Some(d), Some(t)) if now.starts_with(d) => t.to_string(),
        (Some(d), Some(t)) => format!("{d} {t}"),
        _ => then,
    }
}

/// Stärke des Aufleuchtens: 1.0 direkt nach dem Schreiben, 0.0 nach [`FLASH`].
fn flash(wrote: Option<Instant>, now: Instant) -> f32 {
    wrote.map_or(0.0, |t| (1.0 - now.saturating_duration_since(t).as_secs_f32() / FLASH.as_secs_f32()).clamp(0.0, 1.0))
}

impl App {
    /// Abzeichen einer Sitzung (`None` = nichts zu zeigen).
    pub(in crate::app) fn agent_mark(&self, id: u64) -> Option<AgentMark> {
        self.mcp.marks.get(&id).cloned()
    }

    /// Anzeigename eines Besitzers: Name der Sitzung mit Kennung, Kurzname der Brücke oder „externe Agenten“.
    pub(in crate::app) fn owner_name(&self, o: &AgentOwner) -> Option<String> {
        let lang = self.settings.language;
        match o {
            AgentOwner::Session(s) => Some(match self.entries.get(s) {
                Some(e) => format!("{} #{s}", lang.q(&e.display_name())),
                None => format!("#{s}"),
            }),
            AgentOwner::Bridge { key, .. } => Some(owner::ext_label(key)),
            AgentOwner::External => Some(lang.t("externe Agenten", "external agents").to_string()),
            AgentOwner::User | AgentOwner::Nobody => None,
        }
    }

    /// Ein Agent hat etwas an dieser Sitzung geändert: Abzeichen aufleuchten lassen.
    pub(super) fn mark_wrote(&mut self, id: u64) {
        self.mcp.wrote.insert(id, Instant::now());
    }

    /// Je Bild (`poll_mcp`): Abzeichen aller Sitzungen neu bestimmen.
    pub(super) fn marks_tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.mcp.wrote.retain(|_, t| now.saturating_duration_since(*t) < FLASH);
        if !self.mcp.wrote.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        let first = !self.mcp.marks_primed;
        self.mcp.marks_primed = true;
        let mut since = std::mem::take(&mut self.mcp.owner_since);
        since.retain(|id, _| self.entries.contains_key(id));
        let mut marks = HashMap::new();
        for (id, e) in &self.entries {
            let o = self.mcp_owner(*id);
            if since.get(id).is_none_or(|(old, _)| *old != o) {
                let at = (!first).then(|| crate::gitinfo::now_ms().max(0) as u64);
                since.insert(*id, (o.clone(), at));
            }
            let glow = flash(self.mcp.wrote.get(id).copied(), now);
            let mark = if e.meta.hands_off {
                Some(AgentMark::Lock)
            } else {
                match self.owner_name(&o) {
                    Some(n) => Some(AgentMark::Agent { owner: Some(n), since: since.get(id).and_then(|(_, at)| *at), flash: glow }),
                    None if glow > 0.0 => Some(AgentMark::Agent { owner: None, since: None, flash: glow }),
                    None => None,
                }
            };
            if let Some(m) = mark {
                marks.insert(*id, m);
            }
        }
        self.mcp.owner_since = since;
        self.mcp.marks = marks;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flash_fades_and_ends() {
        let t = Instant::now();
        assert_eq!(flash(None, t), 0.0);
        assert_eq!(flash(Some(t), t), 1.0);
        let half = flash(Some(t), t + FLASH / 2);
        assert!(half > 0.4 && half < 0.6, "{half}");
        assert_eq!(flash(Some(t), t + FLASH * 2), 0.0);
    }

    #[test]
    fn tooltips_name_the_owner_and_the_lock() {
        for lang in [Lang::De, Lang::En] {
            assert!(AgentMark::Lock.tip(lang).unwrap().contains("ands-off"));
            let m = AgentMark::Agent { owner: Some("ext-ab12".into()), since: None, flash: 0.0 };
            assert!(m.tip(lang).unwrap().contains("ext-ab12"));
            let only = AgentMark::Agent { owner: None, since: None, flash: 1.0 };
            assert!(only.tip(lang).is_some());
        }
    }
}
