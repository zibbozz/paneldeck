//! Nachsichtige Eingaben (#462, Entscheidung 15): feste Zweitnamen, camelCase und Werte als Text werden in die Form des
//! Schemas gebracht. Läuft im Hub **vor** Stufe, Projekt und Rechten – danach gibt es nur noch die normalisierte Form, ein
//! Zweitname umgeht also keine Prüfung. Es wird nie geraten: nur Felder der obersten Ebene, nur wenn der richtige Name im
//! Schema steht und nicht schon angegeben ist. Nichts wird zusätzlich abgelehnt; was danach unbekannt bleibt, nennt
//! `ignored_args`.

use serde_json::{json, Map, Value};

/// Feste Zweitnamen (nach der Umwandlung in snake_case) → Name im Schema.
const ALIASES: &[(&str, &str)] = &[
    ("session_id", "session"),
    ("session_ids", "sessions"),
    ("terminal_id", "session"),
    ("process_id", "process"),
    ("ticket_id", "ticket"),
    ("ticket_key", "ticket"),
    ("issue", "ticket"),
    ("project_key", "project"),
    ("project_id", "project"),
    ("file", "path"),
    ("file_path", "path"),
    ("filename", "path"),
    ("doc_id", "doc"),
    ("document", "doc"),
    ("cmd", "command"),
    ("timeout", "timeout_secs"),
    ("timeout_seconds", "timeout_secs"),
    ("message", "text"),
    ("window", "window_id"),
];

#[derive(Debug, Default, PartialEq)]
pub struct Normalized {
    pub args: Map<String, Value>,
    /// (angegeben, verwendet) – auch, wenn nur der Wert umgewandelt wurde (dann zweimal derselbe Name).
    pub changed: Vec<(String, String)>,
    pub ignored: Vec<String>,
}

impl Normalized {
    /// Angaben `normalized` und `ignored_args` an ein Ergebnis hängen (nur Objekte; vorhandene Felder bleiben).
    pub fn report(&self, result: &mut Value) {
        let Some(o) = result.as_object_mut() else { return };
        if !self.changed.is_empty() && !o.contains_key("normalized") {
            let list: Vec<Value> = self.changed.iter().map(|(from, to)| json!({"given": crate::mcp::short(from, 64), "used": to})).collect();
            o.insert("normalized".into(), Value::Array(list));
        }
        if !self.ignored.is_empty() && !o.contains_key("ignored_args") {
            o.insert("ignored_args".into(), json!(self.ignored.iter().take(20).map(|k| crate::mcp::short(k, 64)).collect::<Vec<_>>()));
        }
    }
}

/// `sessionId`, `Session-Id` → `session_id`.
fn snake(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    let mut lower = false;
    for c in s.trim().chars() {
        if c == '-' || c == ' ' {
            out.push('_');
            lower = false;
        } else if c.is_ascii_uppercase() {
            if lower {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
            lower = false;
        } else {
            lower = c.is_ascii_lowercase() || c.is_ascii_digit();
            out.push(c);
        }
    }
    out
}

/// Nimmt das Schema-Feld den Typ `want` (allein oder in einer Liste) an?
fn takes(prop: &Value, want: &str) -> bool {
    match prop.get("type") {
        Some(Value::String(t)) => t == want,
        Some(Value::Array(a)) => a.iter().any(|t| t == want),
        _ => false,
    }
}

/// Wert in den Typ des Schemas bringen; `None` = passt schon oder lässt sich nicht eindeutig umwandeln.
fn coerce(prop: &Value, v: &Value) -> Option<Value> {
    match v {
        Value::String(s) if !takes(prop, "string") => {
            let s = s.trim();
            if takes(prop, "boolean") {
                return match s.to_ascii_lowercase().as_str() {
                    "true" => Some(json!(true)),
                    "false" => Some(json!(false)),
                    _ => None,
                };
            }
            let digits = s.strip_prefix('-').unwrap_or(s);
            if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit() || c == '.') {
                return None;
            }
            if takes(prop, "integer")
                && let Ok(n) = s.parse::<i64>()
            {
                return Some(json!(n));
            }
            if takes(prop, "number") {
                return s.parse::<f64>().ok().filter(|f| f.is_finite()).map(|f| json!(f));
            }
            None
        }
        // 3.0 statt 3
        Value::Number(n) if takes(prop, "integer") && !takes(prop, "number") && n.as_i64().is_none() && n.as_u64().is_none() => {
            n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9.0e15).map(|f| json!(f as i64))
        }
        _ => None,
    }
}

/// Argumente nach dem Schema des Werkzeugs normalisieren.
pub fn normalize(schema: &Value, args: &Map<String, Value>) -> Normalized {
    let empty = Map::new();
    let props = schema.get("properties").and_then(Value::as_object).unwrap_or(&empty);
    let known = |k: &str| props.contains_key(k);
    let mut out = Normalized::default();
    // Zuerst alles mit richtigem Namen: ein Zweitname überschreibt es nie.
    for (k, v) in args.iter().filter(|(k, _)| known(k)) {
        out.args.insert(k.clone(), v.clone());
    }
    for (k, v) in args.iter().filter(|(k, _)| !known(k)) {
        let s = snake(k);
        let target = [Some(s.as_str()), ALIASES.iter().find(|(a, _)| *a == s).map(|(_, t)| *t)].into_iter().flatten().find(|t| known(t) && !out.args.contains_key(*t)).map(str::to_string);
        match target {
            Some(t) => {
                out.args.insert(t.clone(), v.clone());
                out.changed.push((k.clone(), t));
            }
            None => {
                // Unverändert weitergeben: Werkzeuge, die Unbekanntes ablehnen, tun das wie bisher.
                out.args.insert(k.clone(), v.clone());
                out.ignored.push(k.clone());
            }
        }
    }
    for (k, prop) in props {
        if let Some(n) = out.args.get(k).and_then(|v| coerce(prop, v)) {
            out.args.insert(k.clone(), n);
            if !out.changed.iter().any(|(_, t)| t == k) {
                out.changed.push((k.clone(), k.clone()));
            }
        }
    }
    out
}

/// Wie [`normalize`] für ein Werkzeug der Agenten-Schnittstelle, mit dem Umschlag; `None` = unbekanntes Werkzeug. Eine
/// Sitzung als Text bleibt Text (Kurzname oder Nummer, übersetzt `owner::resolve_handle_args`).
pub fn for_tool(tool: &str, args: &Value) -> Option<Normalized> {
    let map = args.as_object()?;
    let def = crate::mcp::tools().into_iter().find(|d| d.name == tool)?;
    Some(normalize(&super::external_schema(def.name, def.schema), map))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(tool: &str, v: Value) -> (Value, Normalized) {
        let n = for_tool(tool, &v).unwrap();
        (Value::Object(n.args.clone()), n)
    }

    #[test]
    fn aliases_and_types_become_the_schema_form() {
        let (a, n) = run("read_terminal", json!({"sessionId": 3, "lines": "50", "screen": "TRUE"}));
        assert_eq!(a, json!({"session": 3, "lines": 50, "screen": true}));
        assert_eq!(n.changed.len(), 3);
        assert!(n.ignored.is_empty());
        let mut r = json!({"text": "x"});
        n.report(&mut r);
        assert!(r["normalized"].as_array().unwrap().contains(&json!({"given": "sessionId", "used": "session"})), "{r}");
        assert!(r.get("ignored_args").is_none());
        // richtig geschrieben: nichts gemeldet
        let (a, n) = run("read_terminal", json!({"session": 3, "lines": 5}));
        assert!(a == json!({"session": 3, "lines": 5}) && n.changed.is_empty() && n.ignored.is_empty());
    }

    #[test]
    fn an_alias_never_replaces_or_hides_the_real_argument() {
        let (a, n) = run("send_text", json!({"session": 3, "session_id": 4, "text": "x"}));
        assert_eq!((a["session"].as_i64(), n.ignored.as_slice()), (Some(3), ["session_id".to_string()].as_slice()));
        // zwei Zweitnamen: nur einer gilt, der andere wird gemeldet
        let (a, n) = run("send_text", json!({"sessionId": 4, "session_id": 5, "text": "x"}));
        assert!(a["session"].is_number() && n.ignored.len() == 1);
    }

    #[test]
    fn nothing_is_guessed() {
        let (a, n) = run("read_terminal", json!({"session": 1, "lines": "many", "colour": 1}));
        assert_eq!((a["lines"].as_str(), n.ignored.as_slice()), (Some("many"), ["colour".to_string()].as_slice()));
        // Text bleibt Text, auch wenn er wie eine Zahl aussieht
        let (a, n) = run("send_text", json!({"session": 1, "text": "42"}));
        assert!(a["text"] == "42" && n.changed.is_empty());
        let (a, _) = run("read_terminal", json!({"session": 1.0, "lines": 1.5}));
        assert_eq!((a["session"].as_i64(), a["lines"].as_f64()), (Some(1), Some(1.5)));
        // eine Sitzung als Text kann ein Kurzname sein
        let (a, n) = run("read_terminal", json!({"session": "7", "limit": 1}));
        assert!(a["session"] == "7" && n.ignored == ["limit"]);
        let (a, n) = run("create_ticket", json!({"title": "x", "idempotencyKey": "k", "dryRun": "true"}));
        assert_eq!((a["idempotency_key"].as_str(), a["dry_run"].as_bool(), n.ignored.len()), (Some("k"), Some(true), 0));
        assert_eq!((snake("sessionId"), snake("Session-ID"), snake("timeout_secs")), ("session_id".into(), "session_id".into(), "timeout_secs".into()));
    }

    /// Ein Zweitname darf in keinem Schema selbst ein Feld sein, auf das er zeigt – und nie zwei Bedeutungen haben.
    #[test]
    fn the_table_is_unambiguous() {
        let mut seen = std::collections::HashSet::new();
        for (a, t) in ALIASES {
            assert!(seen.insert(*a), "{a} doppelt");
            assert!(a != t && *a == snake(a), "{a}");
        }
    }
}
