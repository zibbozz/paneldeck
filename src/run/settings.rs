//! Einstellungen „Ausführen“ (#369): `settings.json` → `editor.run`. Alles Eingreifende ist Standard aus.

use super::toolchain::CCompiler;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunSettings {
    /// Shell der Läufe; leer = PowerShell unter Windows, sonst die Standard-Shell.
    pub shell: String,
    /// Shell je Sprache (Dateiendung ohne Punkt → Kennung) für „aktuelle Datei“.
    pub language_shells: BTreeMap<String, String>,
    /// Nach dem Start zum Terminal des Laufs wechseln.
    pub show_terminal: bool,
    /// Beendete Läufe desselben Ziels beim nächsten Start schließen.
    pub keep_last: bool,
    /// Meldung (Toast) nach jedem Lauf.
    pub toast: bool,
    /// Fehler aus der Ausgabe in die Problemliste.
    pub matchers: bool,
    /// `.env` des Ziels bzw. des Projekts laden.
    pub env_file: bool,
    /// HTML über einen kleinen Server auf 127.0.0.1 zeigen statt als Datei.
    pub html_server: bool,
    pub c_compiler: CCompiler,
    /// Agenten dürfen Ziele starten, die eine `.env` laden.
    pub agent_env_file: bool,
}

impl RunSettings {
    /// Tolerant lesen: ein falscher Wert kostet nur sein Feld.
    pub fn from_value(v: Option<&Value>) -> RunSettings {
        let Some(o) = v.and_then(Value::as_object) else { return RunSettings::default() };
        let flag = |k: &str| o.get(k).and_then(Value::as_bool) == Some(true);
        let id = |v: &Value| v.as_str().map(|s| s.trim().chars().filter(|c| !c.is_control()).take(100).collect::<String>());
        RunSettings {
            shell: o.get("shell").and_then(id).unwrap_or_default(),
            language_shells: o
                .get("language_shells")
                .and_then(Value::as_object)
                .map(|m| m.iter().filter_map(|(k, v)| Some((k.to_ascii_lowercase(), id(v)?))).filter(|(k, v)| !k.is_empty() && k.len() <= 20 && k.chars().all(char::is_alphanumeric) && !v.is_empty()).take(100).collect())
                .unwrap_or_default(),
            show_terminal: flag("show_terminal"),
            keep_last: flag("keep_last"),
            toast: flag("toast"),
            matchers: flag("matchers"),
            env_file: flag("env_file"),
            html_server: flag("html_server"),
            c_compiler: o.get("c_compiler").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
            agent_env_file: flag("agent_env_file"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_are_off_and_reading_is_tolerant() {
        let d = RunSettings::default();
        assert!(!(d.show_terminal || d.keep_last || d.toast || d.matchers || d.env_file || d.html_server || d.agent_env_file));
        assert_eq!(RunSettings::from_value(None), d);
        let s = RunSettings::from_value(Some(&json!({"matchers": true, "toast": "ja", "c_compiler": "nope", "shell": 3, "language_shells": {"PY": "cmd", "x y": "cmd", "js": 1}})));
        assert_eq!(s, RunSettings { matchers: true, language_shells: [("py".to_string(), "cmd".to_string())].into(), ..Default::default() });
        assert_eq!(RunSettings::from_value(Some(&serde_json::to_value(&s).unwrap())), s);
    }
}
