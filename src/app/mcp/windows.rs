//! Fenster für Agenten (#574): `window_id` in Aufrufen und Antworten und `list_windows`.
//!
//! Nach außen zählen Fenster ab 1 wie im Fenstertitel (1 = Hauptfenster), umgerechnet wird nur in `multiwin::public_id` und
//! `multiwin::from_public`. Ohne `window_id` gilt das Fenster, in dem der Agent läuft ([`App::agent_window`]). Das Fenster
//! ändert nie Projekt, Besitz oder Rechte; geprüft wird es vor jeder Wirkung.

use super::super::multiwin;
use super::*;

/// `window_id` eines Aufrufs als interne Nummer (0 = Hauptfenster); fehlt es oder ist es `null`: `None`.
/// Alles außer einer ganzen Zahl ab 1 ist `bad_args`.
fn window_arg(args: &Value) -> Result<Option<u64>, (String, String)> {
    match args.get("window_id") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => multiwin::from_public(v).map(Some).ok_or_else(|| {
            er(
                "bad_args",
                tr(
                    "window_id muss eine ganze Zahl ab 1 sein (die Nummer im Fenstertitel, 1 = Hauptfenster; siehe list_windows).",
                    "window_id must be an integer from 1 (the number in the window title, 1 = main window; see list_windows).",
                ),
            )
        }),
    }
}

/// Das gewünschte Fenster (interne Nummer) ist nicht offen.
fn window_not_found(window: u64) -> (String, String) {
    let n = multiwin::public_id(window);
    er(
        "window_not_found",
        if de() {
            format!("Kein offenes Fenster mit window_id {n} (siehe list_windows). Es wurde nichts angelegt oder geöffnet.")
        } else {
            format!("No open window with window_id {n} (see list_windows). Nothing was created or opened.")
        },
    )
}

impl App {
    /// Zielfenster eines Aufrufs: `window_id`, sonst das Fenster des Aufrufers. Vor jeder Wirkung aufrufen.
    pub(in crate::app) fn mcp_window(&self, args: &Value, caller: Option<u64>) -> Result<u64, (String, String)> {
        self.agent_window(window_arg(args)?, caller).map_err(window_not_found)
    }

    /// Fenster für einen neuen Chat: `window_id` wird geprüft, ändert aber nichts (siehe `multiwin::agent_chat_target`).
    pub(super) fn mcp_chat_window(&self, args: &Value, caller: Option<u64>) -> Result<u64, (String, String)> {
        self.agent_chat_window(window_arg(args)?, caller).map_err(window_not_found)
    }

    /// `window_id` des Fensters, in dem der Aufrufer läuft (bei einem Chat: das ihn zeigt); `None` außerhalb von Paneldeck.
    pub(super) fn own_window_id(&self, caller: Option<u64>) -> Option<u64> {
        let id = caller.filter(|c| self.entries.contains_key(c))?;
        self.agent_window(None, Some(id)).ok().map(multiwin::public_id)
    }

    /// `list_windows`. Nennt weder Titel noch Projekt eines Fensters: beide könnten Namen gesperrter Projekte oder privater
    /// Karten verraten. Reiter und Vordergrund sagen nichts über Inhalte.
    pub(super) fn mcp_list_windows(&self, caller: Option<u64>) -> Value {
        let own = self.own_window_id(caller);
        let windows: Vec<Value> = self
            .open_windows()
            .iter()
            .map(|w| {
                let id = multiwin::public_id(w.id);
                json!({
                    "window_id": id,
                    "main": w.id == 0,
                    "tab": multiwin::mode_key(w.mode),
                    "foreground": self.is_foreground(w.id),
                    "yours": own == Some(id),
                })
            })
            .collect();
        json!({ "windows": windows })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_id_is_an_integer_from_one_or_absent() {
        assert_eq!(window_arg(&json!({})), Ok(None));
        assert_eq!(window_arg(&json!({"window_id": null})), Ok(None));
        assert_eq!(window_arg(&json!({"window_id": 1})), Ok(Some(0)), "1 = Hauptfenster");
        assert_eq!(window_arg(&json!({"window_id": 3})), Ok(Some(2)));
        for bad in [json!(0), json!(-1), json!(1.5), json!("2"), json!(true), json!([1]), json!({"id": 1})] {
            let (code, msg) = window_arg(&json!({"window_id": bad})).unwrap_err();
            assert_eq!(code, "bad_args", "{bad}");
            assert!(msg.contains("window_id") && msg.contains("list_windows"), "{msg}");
        }
    }

    #[test]
    fn an_unknown_window_names_the_public_number_and_the_list() {
        let (code, msg) = window_not_found(4);
        assert_eq!(code, "window_not_found");
        assert!(msg.contains("window_id 5") && msg.contains("list_windows"), "{msg}");
        assert!(crate::mcp::errors::lookup("window_not_found", "window_not_found").is_some(), "Code steht in der Tabelle");
    }
}
