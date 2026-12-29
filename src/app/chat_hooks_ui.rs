//! Einstellungen → Modelle → Hooks der Chats (#511): Befehle des Nutzers vor und nach Werkzeugaufrufen lokaler Chats.
//!
//! Nur hier entstehen Hooks – nie durch Agenten oder MCP (Entscheidung „Nie für Agenten: … Sicherheitsfunktionen“).
//! Ausgeführt werden sie in `crate::chat::hooks`.

use crate::chat::hooks::{self, ChatHook, HookCwd, HookEvent, HookSettings};
use crate::state::Lang;
use crate::style::{self, S1, S2};
use eframe::egui::{self, RichText, Ui};

/// Fehler eines Hooks für die Oberfläche (zweisprachig; `None` = in Ordnung).
pub(super) fn problem_text(h: &ChatHook, lang: Lang) -> Option<String> {
    if h.command.trim().is_empty() {
        return Some(lang.t("Kein Befehl – der Hook läuft nicht.", "No command – the hook does not run.").into());
    }
    if h.command.chars().count() > hooks::COMMAND_MAX {
        return Some(match lang {
            Lang::De => format!("Befehl länger als {} Zeichen – der Hook läuft nicht.", hooks::COMMAND_MAX),
            Lang::En => format!("Command longer than {} characters – the hook does not run.", hooks::COMMAND_MAX),
        });
    }
    h.matches("x").err().map(|e| match lang {
        Lang::De => format!("Ungültiges Muster ({e}) – Aufrufe, für die er „vorher“ gelten könnte, werden blockiert."),
        Lang::En => format!("Invalid pattern ({e}) – calls it could apply to “before” are blocked."),
    })
}

/// Name eines Arbeitsordners in der Auswahl.
/// Breite der Auswahllisten (Ereignis, Arbeitsordner): so, dass auch „Vorher (PreToolUse)“ und „Neutraler Ordner“ in
/// der Liste lesbar bleiben (Klicktest 3.11.0: bei 916 px Fensterbreite abgeschnitten).
const HOOK_COMBO_W: f32 = 170.0;

/// Breite des Werkzeug-Filters: höchstens 200 px, bei schmalem Fenster nicht breiter als die Zeile (sie bricht sonst
/// um und schiebt die Auswahllisten an den Rand).
fn hook_matcher_width(available: f32) -> f32 {
    available.clamp(80.0, 200.0)
}

fn cwd_label(c: HookCwd, lang: Lang) -> &'static str {
    match c {
        HookCwd::Chat => lang.t("Chat-Ordner", "Chat folder"),
        HookCwd::Neutral => lang.t("Neutraler Ordner", "Neutral folder"),
    }
}

/// Warnung zum Arbeitsordner (Review 3.11.0, M4).
pub(super) fn chat_folder_warning(lang: Lang) -> &'static str {
    lang.t(
        "Achtung: Ein Hook im Chat-Ordner kann Code ausführen, den das Modell dort abgelegt hat – z. B. über .git/config (git), node_modules (npx), Build-Skripte oder Werkzeug-Konfigurationen. Hooks „vorher“ laufen sogar vor der Freigabe-Frage. Für Befehle, die keine Projektdateien brauchen, „Neutraler Ordner“ wählen.",
        "Warning: a hook in the chat folder can run code that the model put there – e.g. through .git/config (git), node_modules (npx), build scripts or tool configurations. “Before” hooks even run before the approval question. For commands that do not need project files, choose “Neutral folder”.",
    )
}

/// Die Seite. `true` = Einstellungen geändert.
pub(super) fn hooks_section(ui: &mut Ui, lang: Lang, s: &mut HookSettings) -> bool {
    let before = s.clone();
    let top = ui.cursor().min.y;
    ui.add_space(S2);
    ui.label(RichText::new(lang.t("Hooks der Chats", "Hooks in chats")).strong());
    ui.label(
        RichText::new(lang.t(
            "Eigene Befehle vor oder nach Werkzeugaufrufen lokaler Chats und Agenten, z. B. eine Datei nach dem Bearbeiten formatieren. Der Befehl läuft in der Shell des Systems im Ordner des Chats (oder je Hook in einem neutralen, leeren Ordner) und bekommt den Aufruf als JSON über die Standardeingabe (wie bei Claude Code: hook_event_name, tool_name, tool_input, cwd, file_path; nachher auch tool_response). Text des Modells landet nie in der Befehlszeile. Standardmäßig aus.",
            "Your own commands before or after tool calls of local chats and agents, for example to format a file after an edit. The command runs in the system shell in the chat's folder (or, per hook, in a neutral empty folder) and gets the call as JSON on standard input (as in Claude Code: hook_event_name, tool_name, tool_input, cwd, file_path; afterwards also tool_response). Text from the model never goes into the command line. Off by default.",
        ))
        .small()
        .color(style::dim(ui)),
    );
    ui.label(
        RichText::new(lang.t(
            "Vorher: Exit-Code 0 = weiter (die Freigabe-Frage kommt wie sonst), 2 = blockieren (stderr geht als Grund an das Modell); jeder andere Code, eine Zeitüberschreitung oder ein Startfehler blockiert ebenfalls. Nachher: Exit-Code 2 gibt stderr dem Modell als Rückmeldung. Ein Hook kann nur blockieren, nie etwas freigeben. Hooks, deren Befehl eine Datei im Ordner des Chats nennt, laufen nicht (das Modell könnte sie ändern) – lege Skripte außerhalb ab.",
            "Before: exit code 0 = go on (the approval question comes as usual), 2 = block (stderr goes to the model as the reason); any other code, a timeout or a start error blocks too. After: exit code 2 gives stderr to the model as feedback. A hook can only block, never approve anything. Hooks whose command names a file inside the chat's folder do not run (the model could change it) – keep scripts outside.",
        ))
        .small()
        .color(style::dim(ui)),
    );
    // Review 3.11.0, M4: Was ein Befehl aus dem Ordner des Chats lädt, kann das Modell vorher abgelegt haben.
    ui.label(RichText::new(chat_folder_warning(lang)).small().color(style::ui().warning));
    ui.add_space(S1);
    ui.checkbox(&mut s.enabled, lang.t("Hooks ausführen", "Run hooks"));
    let mut remove: Option<usize> = None;
    ui.add_enabled_ui(s.enabled, |ui| {
        for (i, h) in s.hooks.iter_mut().enumerate() {
            ui.add_space(S1);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut h.enabled, "");
                    egui::ComboBox::from_id_salt(("chat_hook_event", i))
                        .width(HOOK_COMBO_W)
                        .selected_text(match h.event {
                            HookEvent::PreToolUse => lang.t("Vorher", "Before"),
                            HookEvent::PostToolUse => lang.t("Nachher", "After"),
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut h.event, HookEvent::PreToolUse, lang.t("Vorher (PreToolUse)", "Before (PreToolUse)"));
                            ui.selectable_value(&mut h.event, HookEvent::PostToolUse, lang.t("Nachher (PostToolUse)", "After (PostToolUse)"));
                        });
                    ui.label(lang.t("Werkzeuge:", "Tools:"));
                    ui.add(egui::TextEdit::singleline(&mut h.matcher).desired_width(hook_matcher_width(ui.available_width())).hint_text(lang.t("leer = alle, z. B. edit_file|write_file", "empty = all, e.g. edit_file|write_file")));
                    ui.label(lang.t("Arbeitsordner:", "Working folder:"));
                    egui::ComboBox::from_id_salt(("chat_hook_cwd", i))
                        .width(HOOK_COMBO_W)
                        .selected_text(cwd_label(h.cwd, lang))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut h.cwd, HookCwd::Chat, cwd_label(HookCwd::Chat, lang));
                            ui.selectable_value(&mut h.cwd, HookCwd::Neutral, cwd_label(HookCwd::Neutral, lang));
                        })
                        .response
                        .on_hover_text(lang.t(
                            "Chat-Ordner: der Befehl läuft im Ordner des Chats und liest, was dort liegt (Konfiguration, aber auch vom Modell Abgelegtes). Neutraler Ordner: ein leerer, eigener Temp-Ordner je Lauf, danach gelöscht; cwd im JSON und PANELDECK_PROJECT_DIR nennen weiter den Ordner des Chats.",
                            "Chat folder: the command runs in the chat's folder and reads what is there (settings, but also what the model put there). Neutral folder: an empty temporary folder of its own for each run, deleted afterwards; cwd in the JSON and PANELDECK_PROJECT_DIR still name the chat's folder.",
                        ));
                    ui.label(lang.t("Zeitgrenze", "Time limit"));
                    ui.add(egui::DragValue::new(&mut h.timeout_secs).range(hooks::TIMEOUT_MIN..=hooks::TIMEOUT_MAX).suffix(" s"));
                    if ui.small_button(lang.t("Entfernen", "Remove")).clicked() {
                        remove = Some(i);
                    }
                });
                ui.add(egui::TextEdit::singleline(&mut h.command).desired_width(f32::INFINITY).code_editor().hint_text(lang.t("Befehl, z. B. C:\\tools\\format-hook.cmd", "Command, e.g. ~/tools/format-hook.sh")));
                if let Some(p) = problem_text(h, lang) {
                    ui.label(RichText::new(p).small().color(style::ui().error));
                }
            });
        }
        ui.add_space(S1);
        let full = s.hooks.len() >= hooks::MAX_HOOKS;
        let add = ui.add_enabled(!full, egui::Button::new(lang.t("+ Hook hinzufügen", "+ Add hook")));
        let add = if full {
            add.on_disabled_hover_text(match lang {
                Lang::De => format!("Höchstens {} Hooks", hooks::MAX_HOOKS),
                Lang::En => format!("At most {} hooks", hooks::MAX_HOOKS),
            })
        } else {
            add
        };
        if add.clicked() {
            s.hooks.push(ChatHook::default());
        }
    });
    if let Some(i) = remove {
        s.hooks.remove(i);
    }
    for h in &mut s.hooks {
        h.timeout_secs = h.timeout_secs.clamp(hooks::TIMEOUT_MIN, hooks::TIMEOUT_MAX);
    }
    if s.enabled && s.hooks.iter().any(|h| h.enabled) {
        ui.label(RichText::new(lang.t("Hooks laufen mit deinen Rechten – nur Befehle eintragen, denen du vertraust. Befehle, die Code aus dem Projekt laden (npm run, make, cargo build …), führen aus, was das Modell vorher ändern konnte.", "Hooks run with your rights – only enter commands you trust. Commands that load code from the project (npm run, make, cargo build …) run what the model could have changed before.")).small().color(style::ui().warning));
    }
    super::tutorial::spot_since(ui, super::tutorial::Spot::ModelsHooks, top);
    *s != before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problems_are_named_in_both_languages() {
        let mut h = ChatHook::default();
        assert!(problem_text(&h, Lang::En).unwrap().contains("No command"));
        assert!(problem_text(&h, Lang::De).unwrap().contains("Kein Befehl"));
        h.command = "fmt".into();
        assert_eq!(problem_text(&h, Lang::En), None);
        h.matcher = "edit_file|(".into();
        assert!(problem_text(&h, Lang::En).unwrap().starts_with("Invalid pattern"));
        h.matcher = String::new();
        h.command = "x".repeat(hooks::COMMAND_MAX + 1);
        assert!(problem_text(&h, Lang::De).unwrap().contains("länger als"));
    }

    /// M4 (Review 3.11.0): Warnung in beiden Sprachen; die Auswahl des Arbeitsordners hat beide Werte.
    #[test]
    fn chat_folder_warning_names_the_risk_in_both_languages() {
        assert!(chat_folder_warning(Lang::En).contains(".git/config") && chat_folder_warning(Lang::En).contains("before the approval"));
        assert!(chat_folder_warning(Lang::De).contains(".git/config") && chat_folder_warning(Lang::De).contains("vor der Freigabe"));
        assert_ne!(cwd_label(HookCwd::Chat, Lang::En), cwd_label(HookCwd::Neutral, Lang::En));
        assert_eq!(cwd_label(HookCwd::Neutral, Lang::De), "Neutraler Ordner");
    }

    #[test]
    fn page_draws_and_clamps_time_limits() {
        let ctx = egui::Context::default();
        let mut s = HookSettings { enabled: true, hooks: vec![ChatHook { command: "fmt".into(), timeout_secs: 999, ..ChatHook::default() }] };
        let mut changed = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| changed = hooks_section(ui, Lang::En, &mut s));
        });
        assert!(changed, "Zeitgrenze auf das Höchste gesetzt");
        assert_eq!(s.hooks[0].timeout_secs, hooks::TIMEOUT_MAX);
    }
}

#[cfg(test)]
mod width_tests {
    use super::*;

    #[test]
    fn matcher_width_bounds() {
        assert_eq!(hook_matcher_width(900.0), 200.0);
        assert_eq!(hook_matcher_width(120.0), 120.0);
        assert_eq!(hook_matcher_width(10.0), 80.0);
    }
}
