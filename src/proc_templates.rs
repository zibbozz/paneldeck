//! Prozess-Vorlagen (#461, 3.14.0): ein Eintrag der Prozessliste, den der Nutzer als Vorlage gespeichert hat. Agenten
//! legen mit `create_process` nur daraus Prozesse an – und nur, wenn der Nutzer „für Agenten“ angehakt hat; Befehl, Ordner,
//! Shell und Variablen kommen immer aus der Vorlage. Kein egui.
//!
//! **Datei:** oberste Ebene von `processes.json`, Feld `templates` (Liste). Ältere Versionen kennen es nicht, behalten es
//! aber als unbekanntes Feld und starten nichts daraus. Nicht in `templates.json`: Dort lädt eine ältere Version jeden
//! Eintrag als Sitzungs-Vorlage und schriebe ihn beschädigt zurück.

use crate::procs::{Autostart, FileMeta, ProcDef};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const FIELD: &str = "templates";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProcTemplate {
    pub name: String,
    /// Dürfen Agenten daraus Prozesse anlegen (`create_process`)? Fehlt oder falscher Typ = nein.
    #[serde(default, skip_serializing_if = "is_false", deserialize_with = "strict_true")]
    pub for_agents: bool,
    /// Der gespeicherte Eintrag (Befehl, Ordner, Shell, Variablen, Bereitschaft …).
    pub process: ProcDef,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn strict_true<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(Value::deserialize(d)? == Value::Bool(true))
}

/// Vorlagen aus den unbekannten Feldern der Datei; Unlesbares wird übergangen (und von [`put`] erhalten).
pub fn list(meta: &FileMeta) -> Vec<ProcTemplate> {
    meta.extra.get(FIELD).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect()).unwrap_or_default()
}

/// Name wie eine vorhandene Vorlage (ohne Groß-/Kleinschreibung, Ränder egal).
fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

pub fn find<'a>(list: &'a [ProcTemplate], name: &str) -> Option<&'a ProcTemplate> {
    list.iter().find(|t| same(&t.name, name))
}

/// Liste zurückschreiben. Einträge, die sich nicht lesen ließen (aus einer neueren Version), bleiben stehen.
pub fn put(meta: &mut FileMeta, list: &[ProcTemplate]) {
    let old = meta.extra.get(FIELD).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut out: Vec<Value> = list.iter().filter_map(|t| serde_json::to_value(t).ok()).collect();
    out.extend(old.into_iter().filter(|v| serde_json::from_value::<ProcTemplate>(v.clone()).is_err()));
    if out.is_empty() {
        meta.extra.remove(FIELD);
    } else {
        meta.extra.insert(FIELD.into(), Value::Array(out));
    }
}

/// Vorlage aus einem Eintrag: ohne Kennung, Projekt, Autostart und Herkunft. „Für Agenten“ ist aus.
pub fn of(d: &ProcDef, name: &str) -> ProcTemplate {
    let mut p = d.clone();
    p.id = 0;
    p.project = 0;
    p.autostart = Autostart::Never;
    p.created_by = None;
    ProcTemplate { name: name.trim().to_string(), for_agents: false, process: p }
}

/// Neuer Eintrag aus einer Vorlage. Autostart bleibt aus: Ein vom Agenten angelegter Prozess startet nie von selbst.
pub fn instance(t: &ProcTemplate, id: u64, name: &str, project: u64) -> ProcDef {
    let mut d = t.process.clone();
    d.id = id;
    d.name = name.trim().to_string();
    d.project = project;
    d.autostart = Autostart::Never;
    d.created_by = None;
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def() -> ProcDef {
        ProcDef { cwd: "C:\\work".into(), project: 4, autostart: Autostart::Paneldeck, created_by: Some(crate::state::AgentOwner::Session(3)), ..ProcDef::new(7, "API", "npm run dev") }
    }

    #[test]
    fn a_template_keeps_the_command_but_not_the_origin() {
        let t = of(&def(), " API ");
        assert_eq!((t.name.as_str(), t.for_agents), ("API", false), "Agenten dürfen erst nach dem Häkchen");
        assert_eq!((t.process.id, t.process.project, t.process.autostart, t.process.created_by.clone()), (0, 0, Autostart::Never, None));
        let d = instance(&t, 9, " Web ", 2);
        assert_eq!((d.id, d.name.as_str(), d.command.as_str(), d.cwd.as_str(), d.project, d.autostart), (9, "Web", "npm run dev", "C:\\work", 2, Autostart::Never));
    }

    #[test]
    fn templates_live_in_processes_json_and_survive_older_versions() {
        let mut meta = FileMeta::default();
        put(&mut meta, &[ProcTemplate { for_agents: true, ..of(&def(), "API") }]);
        let text = crate::procs::to_json_with(&[ProcDef::new(1, "x", "y")], &meta.extra).to_string();
        // Laden und Speichern wie eine Version, die das Feld nicht kennt: unbekannte Felder bleiben erhalten.
        let p = crate::procs::parse_file(&text);
        assert!(!p.bad && p.list.len() == 1, "die Vorlage ist kein Prozess");
        let again = FileMeta { extra: p.extra, locked: None };
        assert_eq!(list(&again), list(&meta));
        assert!(list(&again)[0].for_agents);
        put(&mut meta, &[]);
        assert!(meta.extra.is_empty());
    }

    #[test]
    fn broken_entries_are_kept_and_never_offered() {
        let mut meta = FileMeta::default();
        meta.extra.insert("templates".into(), serde_json::json!([{"name": "neu", "process": 5}, {"name": "ok", "for_agents": "yes", "process": {"id": 0, "name": "a", "command": "b"}}]));
        let l = list(&meta);
        assert_eq!(l.len(), 1);
        assert!(!l[0].for_agents, "falscher Typ zählt nie als Erlaubnis");
        put(&mut meta, &l);
        assert_eq!(meta.extra["templates"].as_array().unwrap().len(), 2);
        assert!(find(&l, " OK ").is_some() && find(&l, "neu").is_none());
    }
}
