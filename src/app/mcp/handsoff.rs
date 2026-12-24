//! Hands-off-Sperre je Sitzung und Fokusschutz (#461, 3.14.0).
//!
//! * **Hands-off** (`SessionMeta::hands_off`): Der Nutzer sperrt eine Sitzung für jeden Schreibzugriff von Agenten –
//!   Text, Tasten, Befehle, Prompts, Platzieren, Umbenennen, Schließen, Neustart, Besitz, Verknüpfen. Lesen bleibt. Gilt für
//!   jeden Agenten, auch den Besitzer und Chats. Nur der Nutzer setzt und löst sie (Kontextmenü), nie ein Werkzeug.
//!   Geprüft im Hub: `mcp_target(.., write = true)`, `mcp_rename`, `mcp_focus`, `link_terminal`, `run_app_command`.
//! * **Fokusschutz** (`Settings::agent_focus_guard`): Hat der Nutzer gerade getippt (Standard: in den letzten 3 s),
//!   verdrängt keine Platzierung für einen Agenten seinen Bereich; `replace`/`solo` werden zu `split_right` und die Antwort
//!   sagt `adjusted: true`.

use super::*;
use crate::layout::Placement;
use std::sync::atomic::{AtomicU64, Ordering};

/// Grenzen der Zeit nach dem letzten Tastendruck (Sekunden).
pub(in crate::app) const GUARD_SECS: std::ops::RangeInclusive<u32> = 1..=30;

/// Letzter Tastendruck des Nutzers in irgendeinem Fenster (ms, `clock_ms`; 0 = noch keiner).
static LAST_TYPED: AtomicU64 = AtomicU64::new(0);

fn clock_ms() -> u64 {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Zählt ein Ereignis als Tippen? Tasten (auch Wiederholungen), Text, Einfügen und Eingabemethoden; keine Maus.
fn is_typing(e: &egui::Event) -> bool {
    matches!(e, egui::Event::Key { pressed: true, .. } | egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Ime(_))
}

/// Zu Beginn jedes Bilds eines Fensters: Hat der Nutzer darin getippt?
pub(in crate::app) fn note_typing(ctx: &egui::Context) {
    if ctx.input(|i| i.events.iter().any(is_typing)) {
        LAST_TYPED.store(clock_ms(), Ordering::Relaxed);
    }
}

/// Zeit seit dem letzten Tastendruck; `None` = in diesem Lauf noch keiner.
fn since_typed() -> Option<Duration> {
    match LAST_TYPED.load(Ordering::Relaxed) {
        0 => None,
        t => Some(Duration::from_millis(clock_ms().saturating_sub(t))),
    }
}

/// Platzierung nach dem Fokusschutz: (gilt, geändert). `displaces` = die Platzierung würde den Bereich des Nutzers
/// verdrängen; `secs` = eingestellte Zeit (auf [`GUARD_SECS`] begrenzt).
fn guarded(p: Placement, displaces: bool, typed: Option<Duration>, on: bool, secs: u32) -> (Placement, bool) {
    let recent = typed.is_some_and(|t| t < Duration::from_secs(secs.clamp(*GUARD_SECS.start(), *GUARD_SECS.end()) as u64));
    if on && recent && displaces && matches!(p, Placement::Replace | Placement::Solo) {
        (Placement::SplitRight, true)
    } else {
        (p, false)
    }
}

/// Fehler einer gesperrten Sitzung.
pub(in crate::app) fn hands_off_error() -> (String, String) {
    mcp::errors::er(
        "forbidden",
        "hands_off",
        tr(
            "Der Nutzer hat diese Sitzung für Agenten gesperrt (Hands-off): nur lesen, nicht schreiben, platzieren, umbenennen oder schließen.",
            "The user locked this session for agents (hands-off): read only – no writing, placing, renaming or closing.",
        ),
    )
}

/// Sperre einer Sitzung prüfen.
pub(in crate::app) fn check(entries: &BTreeMap<u64, Entry>, id: u64) -> Result<(), (String, String)> {
    if entries.get(&id).is_some_and(|e| e.meta.hands_off) {
        Err(hands_off_error())
    } else {
        Ok(())
    }
}

impl App {
    /// Sperre setzen oder lösen (nur aus dem Kontextmenü des Nutzers). Beim Sperren hält eine Warteschlange an, in der
    /// Prompts von Agenten warten – sonst schriebe sie nach dem Sperren weiter; der Nutzer sieht und startet sie selbst.
    pub(in crate::app) fn set_hands_off(&mut self, id: u64, on: bool) {
        let Some(e) = self.entries.get_mut(&id) else { return };
        if e.meta.hands_off == on {
            return;
        }
        e.meta.hands_off = on;
        let pause = on && !e.meta.queue_paused && e.queue_tags.agent_waiting(&e.meta.queue);
        if pause {
            e.meta.queue_paused = true;
        }
        self.save_state();
        if pause {
            let lang = self.settings.language;
            self.notify_text(lang.t("Warteschlange angehalten: Darin warten Prompts von Agenten.", "Queue paused: prompts from agents are waiting in it.").to_string());
        }
    }

    /// Verdrängt `p` für die Sitzung `id` den Bereich, in dem der Nutzer gerade arbeitet?
    fn displaces_user(&self, id: u64, p: Placement, caller: Option<u64>) -> bool {
        let Some(e) = self.entries.get(&id) else { return false };
        if e.is_chat() || self.detached.contains(&id) {
            return false;
        }
        // Anderes Fenster: dessen Layout und Fokus sind hier nicht bekannt – vorsichtshalber ja.
        if e.meta.window != self.wins.cur {
            return true;
        }
        if e.meta.project != self.active_project {
            return false;
        }
        let Some(l) = self.layout.as_ref().filter(|l| l.contains(self.focused)) else { return false };
        match p {
            Placement::Solo => id != self.focused,
            Placement::Replace => !l.contains(id) && crate::app::agent_anchor(Some(l), caller, self.focused) == self.focused,
            _ => false,
        }
    }

    /// Platzierung eines Agenten nach dem Fokusschutz: (gilt, geändert).
    pub(super) fn guard_placement(&self, id: u64, p: Placement, caller: Option<u64>) -> (Placement, bool) {
        guarded(p, self.displaces_user(id, p, caller), since_typed(), self.settings.agent_focus_guard, self.settings.agent_focus_guard_secs)
    }

    /// Schalter und Zeit des Fokusschutzes (*Agenten › Zugriff*).
    pub(super) fn focus_guard_rows(&mut self, ui: &mut egui::Ui, cx: &crate::app::settings_items::RowCx) {
        use crate::app::settings_items::srow;
        use crate::app::tutorial::{spot_since, Spot};
        let top = ui.cursor().min.y;
        srow(ui, cx, "agent_focus_guard", |ui| {
            style::toggle(ui, &mut self.settings.agent_focus_guard);
        });
        if self.settings.agent_focus_guard {
            srow(ui, cx, "agent_focus_guard_secs", |ui| {
                ui.add(egui::DragValue::new(&mut self.settings.agent_focus_guard_secs).range(GUARD_SECS).suffix(" s"));
            });
        }
        spot_since(ui, Spot::McpFocusGuard, top);
        // Übrige Schalter der Welle 2 (#461).
        srow(ui, cx, "agent_transcripts_any", |ui| {
            style::toggle(ui, &mut self.settings.agent_transcripts_any);
        });
        let top = ui.cursor().min.y;
        srow(ui, cx, "agent_desktop_notify", |ui| {
            style::toggle(ui, &mut self.settings.agent_desktop_notify);
        });
        spot_since(ui, Spot::McpAskUser, top);
        if self.settings.agent_desktop_notify {
            srow(ui, cx, "agent_desktop_notify_text", |ui| {
                style::toggle(ui, &mut self.settings.agent_desktop_notify_text);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::SessionMeta;

    #[test]
    fn hands_off_is_checked_per_session_and_names_its_reason() {
        let mut entries = BTreeMap::new();
        entries.insert(1, Entry::new(SessionMeta { id: 1, ..Default::default() }));
        entries.insert(2, Entry::new(SessionMeta { id: 2, hands_off: true, ..Default::default() }));
        assert!(check(&entries, 1).is_ok());
        assert!(check(&entries, 9).is_ok(), "unbekannt: meldet not_found an anderer Stelle");
        let (code, msg) = check(&entries, 2).unwrap_err();
        assert_eq!((code.as_str(), mcp::errors::split(&msg).0), ("forbidden", Some("hands_off")));
    }

    /// App-Befehle (`run_app_command`) prüfen die Sperre in derselben Zielprüfung wie Kette und Freigabe.
    #[test]
    fn app_commands_respect_hands_off() {
        let mut entries = BTreeMap::new();
        entries.insert(2, Entry::new(SessionMeta { id: 2, hands_off: true, ..Default::default() }));
        let (code, msg) = app_cmds::target_blocker(&entries, false, None, 2, &|_| false).unwrap();
        assert_eq!((code.as_str(), mcp::errors::split(&msg).0), ("forbidden", Some("hands_off")));
    }

    #[test]
    fn the_lock_survives_state_json_and_old_files_load_unlocked() {
        let m = SessionMeta { id: 3, hands_off: true, ..Default::default() };
        let j = serde_json::to_value(&m).unwrap();
        assert_eq!(j["hands_off"], true);
        assert!(serde_json::from_value::<SessionMeta>(j).unwrap().hands_off);
        let free = serde_json::to_value(SessionMeta { id: 3, ..Default::default() }).unwrap();
        assert!(free.get("hands_off").is_none(), "fehlt, solange nicht gesperrt");
        assert!(!serde_json::from_value::<SessionMeta>(free).unwrap().hands_off);
        // Falscher Typ: das Engere (gesperrt); null zählt als fehlend.
        assert!(serde_json::from_value::<SessionMeta>(json!({"id": 3, "hands_off": "x"})).unwrap().hands_off);
        assert!(!serde_json::from_value::<SessionMeta>(json!({"id": 3, "hands_off": null})).unwrap().hands_off);
    }

    #[test]
    fn typing_turns_replace_and_solo_into_a_split() {
        let now = Some(Duration::from_millis(500));
        for p in [Placement::Replace, Placement::Solo] {
            assert_eq!(guarded(p, true, now, true, 3), (Placement::SplitRight, true));
            assert_eq!(guarded(p, false, now, true, 3), (p, false), "verdrängt nichts");
            assert_eq!(guarded(p, true, now, false, 3), (p, false), "Schalter aus");
            assert_eq!(guarded(p, true, None, true, 3), (p, false), "nie getippt");
            assert_eq!(guarded(p, true, Some(Duration::from_secs(4)), true, 3), (p, false), "lange her");
        }
        for p in [Placement::SplitRight, Placement::SplitDown] {
            assert_eq!(guarded(p, true, now, true, 3), (p, false));
        }
        // Werte außerhalb 1–30 werden begrenzt.
        assert!(guarded(Placement::Solo, true, now, true, 0).1);
        assert!(!guarded(Placement::Solo, true, Some(Duration::from_secs(31)), true, 9999).1);
    }

    #[test]
    fn only_the_keyboard_counts_as_typing() {
        assert!(is_typing(&egui::Event::Text("a".into())));
        assert!(is_typing(&egui::Event::Paste("a".into())));
        assert!(!is_typing(&egui::Event::PointerMoved(egui::Pos2::ZERO)));
        assert!(!is_typing(&egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: false, repeat: false, modifiers: Default::default() }));
    }

    #[test]
    fn focus_guard_defaults_to_on_and_old_settings_load() {
        let s: crate::state::Settings = serde_json::from_str("{}").unwrap();
        assert!(s.agent_focus_guard && s.agent_focus_guard_secs == 3);
        let s: crate::state::Settings = serde_json::from_str(r#"{"agent_focus_guard":false,"agent_focus_guard_secs":10}"#).unwrap();
        assert!(!s.agent_focus_guard && s.agent_focus_guard_secs == 10);
    }
}
