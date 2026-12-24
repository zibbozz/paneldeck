//! Seitenweise Listen (#462, Entscheidung 14): `limit`/`offset` für lange Listen, dazu `total` und `next_offset` in der
//! Antwort. Ohne beide Angaben bleibt die Antwort genau wie bisher. Geschnitten wird die fertige (gefilterte) Antwort –
//! `total` zählt also nur, was der Agent sieht.

use crate::state::t;
use serde_json::{json, Value};

/// Werkzeug → Feld mit der Liste.
pub const PAGED: &[(&str, &str)] = &[
    ("list_sessions", "sessions"),
    ("list_processes", "processes"),
    ("list_projects", "projects"),
    ("list_templates", "templates"),
    ("editor_list", "docs"),
    ("search_history", "results"),
    ("list_models", "servers"),
    ("theme_list", "themes"),
];
pub const PARAMS: [&str; 2] = ["limit", "offset"];
pub const MAX_LIMIT: u64 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    pub key: &'static str,
    pub limit: Option<u64>,
    pub offset: u64,
}

pub fn key_of(tool: &str) -> Option<&'static str> {
    PAGED.iter().find(|(n, _)| *n == tool).map(|(_, k)| *k)
}

/// Seitenangabe des Aufrufs; `Ok(None)` = keine (Antwort wie bisher).
pub fn of_call(tool: &str, args: &Value) -> Result<Option<Page>, (String, String)> {
    let Some(key) = key_of(tool) else { return Ok(None) };
    let num = |k: &str, min: u64| match args.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().filter(|n| *n >= min).map(Some).ok_or_else(|| ("bad_args".to_string(), format!("{k}: {} {min}", t("ganze Zahl ab", "integer from")))),
    };
    let (limit, offset) = (num("limit", 1)?, num("offset", 0)?);
    Ok((limit.is_some() || offset.is_some()).then_some(Page { key, limit: limit.map(|l| l.min(MAX_LIMIT)), offset: offset.unwrap_or(0) }))
}

pub fn apply(p: Page, v: &mut Value) {
    let Some(list) = v.get_mut(p.key).and_then(Value::as_array_mut) else { return };
    let total = list.len() as u64;
    let from = p.offset.min(total);
    let to = p.limit.map_or(total, |l| (from + l).min(total));
    *list = list.drain(from as usize..to as usize).collect();
    v["total"] = json!(total);
    v["offset"] = json!(p.offset);
    v["next_offset"] = if to < total { json!(to) } else { Value::Null };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_cover_the_list_exactly_once() {
        let all = json!({"sessions": [1, 2, 3, 4, 5], "note": "n"});
        let (mut got, mut offset) = (Vec::new(), 0);
        loop {
            let mut v = all.clone();
            apply(of_call("list_sessions", &json!({"limit": 2, "offset": offset})).unwrap().unwrap(), &mut v);
            assert_eq!((v["total"].as_u64(), v["note"].as_str()), (Some(5), Some("n")));
            got.extend(v["sessions"].as_array().unwrap().clone());
            match v["next_offset"].as_u64() {
                Some(n) => offset = n,
                None => break,
            }
        }
        assert_eq!(json!(got), all["sessions"]);
        let mut v = all.clone();
        apply(Page { key: "sessions", limit: None, offset: 9 }, &mut v);
        assert!(v["sessions"].as_array().unwrap().is_empty() && v["next_offset"].is_null());
    }

    #[test]
    fn without_paging_nothing_changes() {
        assert_eq!(of_call("list_sessions", &json!({"include_exited": true})), Ok(None));
        assert_eq!(of_call("read_terminal", &json!({"limit": 1})), Ok(None));
        for bad in [json!({"limit": 0}), json!({"limit": "x"}), json!({"offset": -1})] {
            assert_eq!(of_call("list_models", &bad).unwrap_err().0, "bad_args", "{bad}");
        }
        assert_eq!(of_call("theme_list", &json!({"limit": 99999})).unwrap().unwrap().limit, Some(MAX_LIMIT));
    }
}
