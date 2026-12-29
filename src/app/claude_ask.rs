//! macOS (#415): question before *Start Claude here* from Finder.
//!
//! macOS runs Quick Actions in a service process that belongs neither to the user nor to a session, so the hub cannot tell
//! it from a process an agent detached (`orphan`). Such a caller still never starts Claude by itself: the user decides in
//! this window. Only a click starts Claude (never Enter, not in the first second, so nothing typed or clicked by chance
//! counts), one question at a time, and Claude gets the options of an agent's session (never `bypassPermissions`). The
//! rules for profiles stay (`ctxmenu::launch_refusal`), and nothing changes for the agent interface (MCP).

use super::*;
use crate::ctxmenu::Origin;

/// Time before the button can be clicked.
const WAIT: std::time::Duration = std::time::Duration::from_secs(1);

pub(super) struct ClaudeAsk {
    folder: String,
    since: Instant,
}

impl ClaudeAsk {
    pub(super) fn new(folder: String) -> ClaudeAsk {
        ClaudeAsk { folder, since: Instant::now() }
    }
}

/// Ask instead of refusing? Only on macOS (the other systems can attribute their context menu), only with Claude mode on
/// and while no other question is open (a second call must not swap the folder under the pointer).
pub(super) fn ask_instead(mac: bool, claude_mode: bool, open: bool) -> bool {
    mac && claude_mode && !open
}

/// Folder of the new session as shown in the question; `None` = there is no such folder. No control characters: the name
/// must not be able to change what the question says.
pub(super) fn ask_folder(path: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    let dir = if p.is_file() { p.parent()? } else { p };
    let s = dir.to_string_lossy().to_string();
    (dir.is_absolute() && dir.is_dir() && !s.chars().any(|c| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))).then_some(s)
}

/// Draw the question: `Some(true)` = start, `Some(false)` = cancel. Esc and Enter are consumed here; only Esc has an effect.
fn ask_window(ctx: &egui::Context, folder: &str, ready: bool, lang: Lang) -> Option<bool> {
    let esc = ctx.input_mut(|i| {
        i.consume_key(Modifiers::NONE, Key::Enter);
        i.consume_key(Modifiers::NONE, Key::Escape)
    });
    let (mut go, mut cancel) = (false, esc);
    style::movable(ctx, Id::new("claude_ask"), egui::Window::new(lang.t("Claude hier starten?", "Start Claude here?")))
        .collapsible(false)
        .resizable(false)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.label(lang.t("Claude Code in diesem Ordner starten:", "Start Claude Code in this folder:"));
            ui.add(egui::Label::new(RichText::new(folder).monospace()).wrap());
            ui.add_space(S1);
            ui.label(
                RichText::new(lang.t(
                    "Aus dem Finder kommt diese Frage immer: macOS verrät nicht, wer den Eintrag gestartet hat. Hast du gerade nicht „Claude hier starten“ gewählt, brich ab – dann hat ein anderes Programm gefragt.",
                    "From Finder this question always appears: macOS does not tell who started the entry. If you did not just choose “Start Claude here”, cancel – another program asked.",
                ))
                .small()
                .color(style::dim(ui)),
            );
            ui.add_space(S2);
            ui.horizontal(|ui| {
                go = ui.add_enabled(ready, egui::Button::new(lang.t("Claude starten", "Start Claude"))).clicked();
                let c = ui.button(lang.t("Abbrechen", "Cancel"));
                c.request_focus();
                cancel |= c.clicked();
            });
        });
    if cancel {
        Some(false)
    } else {
        go.then_some(true)
    }
}

impl App {
    /// Question open in the main window? Then no terminal keeps the keyboard.
    pub(super) fn claude_ask_here(&self) -> bool {
        self.claude_ask.is_some() && self.wins.cur == 0
    }

    /// Per frame, in the main window.
    pub(super) fn claude_ask_ui(&mut self, ctx: &egui::Context) {
        let Some(ask) = &self.claude_ask else { return };
        let ready = ask.since.elapsed() >= WAIT;
        if !ready {
            ctx.request_repaint_after(WAIT.saturating_sub(ask.since.elapsed()));
        }
        let folder = ask.folder.clone();
        let Some(go) = ask_window(ctx, &folder, ready, self.settings.language) else { return };
        self.claude_ask = None;
        // The project may have changed meanwhile: check its default profile again (as for a terminal, Claude is confirmed).
        let origin = Origin { session: None, orphan: true };
        if go && !self.launch_refused(origin, false, None, "Claude", &folder) {
            self.open_folder_as(ctx, &folder, true, None, None, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One frame with these events; the window's position is remembered in the context.
    fn frame(ctx: &egui::Context, ready: bool, events: Vec<egui::Event>) -> Option<bool> {
        let mut out = None;
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))), events, ..Default::default() };
        let _ = ctx.run(input, |ctx| out = ask_window(ctx, "/Users/x/proj", ready, Lang::En));
        out
    }

    fn key(key: Key) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
    }

    /// Clicks on a grid over the whole screen: every answer that a click can give.
    fn clicks(ready: bool) -> Vec<bool> {
        let mut found = vec![];
        for y in (0..600).step_by(10) {
            for x in (0..900).step_by(20) {
                let ctx = egui::Context::default();
                let pos = Pos2::new(x as f32, y as f32);
                let b = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
                for ev in [vec![], vec![], vec![egui::Event::PointerMoved(pos)], vec![b(true)], vec![b(false)]] {
                    if let Some(r) = frame(&ctx, ready, ev) {
                        if !found.contains(&r) {
                            found.push(r);
                        }
                    }
                }
            }
        }
        found.sort();
        found
    }

    #[test]
    fn only_a_click_after_the_wait_starts_claude() {
        let ctx = egui::Context::default();
        frame(&ctx, true, vec![]);
        for _ in 0..3 {
            assert_eq!(frame(&ctx, true, vec![key(Key::Enter)]), None, "Enter never starts");
        }
        assert_eq!(frame(&ctx, true, vec![key(Key::Escape)]), Some(false));
        assert_eq!(clicks(false), [false], "before the wait only Cancel works");
        assert_eq!(clicks(true), [false, true]);
    }

    #[test]
    fn asks_only_on_macos_and_one_at_a_time() {
        assert!(ask_instead(true, true, false));
        assert!(!ask_instead(false, true, false), "Windows/Linux keep refusing");
        assert!(!ask_instead(true, false, false), "Claude mode off");
        assert!(!ask_instead(true, true, true), "a question is open");
    }

    #[test]
    fn only_real_folders_are_asked_for() {
        let d = std::env::temp_dir().join(format!("pd-claude-ask-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a.txt");
        std::fs::write(&f, "").unwrap();
        let s = d.to_string_lossy().to_string();
        assert_eq!(ask_folder(&s).as_deref(), Some(s.as_str()));
        assert_eq!(ask_folder(&f.to_string_lossy()).as_deref(), Some(s.as_str()), "a file: its folder");
        assert_eq!(ask_folder(&d.join("missing").to_string_lossy()), None);
        assert_eq!(ask_folder("."), None);
        if cfg!(unix) {
            for name in ["a\nb", "a\u{202e}b"] {
                let odd = d.join(name);
                std::fs::create_dir_all(&odd).unwrap();
                assert_eq!(ask_folder(&odd.to_string_lossy()), None, "{name:?}");
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
