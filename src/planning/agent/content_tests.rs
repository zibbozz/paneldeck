//! Tests der Werkzeuge für Ticket-Inhalt (#554 Teil B, `content.rs`).

use super::*;
use crate::access::{AccessMap, AgentAccess, AreaLevel, Caller, TicketAccess};
use crate::planning::fields::{FieldOptions, NewField};
use crate::planning::sprints::releases::{create_milestone, create_version, NewRelease};
use crate::planning::sprints::sprint::{create_sprint, NewSprint};
use crate::planning::tickets::fixture::Fx;
use chrono::NaiveDate;

fn now() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 11, 14).unwrap().and_hms_opt(12, 0, 0).unwrap()
}

fn ctx(f: &Fx) -> Ctx<'_> {
    Ctx { conn: &f.c, lang: Lang::En, source: Source::agent("Importer"), now: now(), view: None, need: Default::default() }
}

fn ok(f: &Fx, tool: &str, v: Value) -> Done {
    call(&ctx(f), tool, &v, true).unwrap_or_else(|e| panic!("{tool}: {e:?}"))
}

fn fail(f: &Fx, tool: &str, v: Value) -> ToolError {
    call(&ctx(f), tool, &v, true).expect_err(tool)
}

/// PAN mit Versionen, Meilensteinen und Sprints; Story hat externe Kennung (mit Link-Vorlage), Version und Meilenstein.
fn setup() -> Fx {
    let f = Fx::new();
    f.c.execute("UPDATE projects SET use_versions = 1, use_sprints = 1 WHERE id = ?1", [f.project]).unwrap();
    let mut n = NewField::new(f.story, "Tracker", crate::planning::fields::FieldKind::Text);
    n.options = FieldOptions { external_id: Some(true), url_template: Some("https://tracker.example/i/{id}".into()), ..Default::default() };
    crate::planning::fields::create_field(&f.c, &n).unwrap();
    f.add_field(f.story, "Fix version", FieldKind::Version, FieldOptions::default(), false);
    f.add_field(f.story, "Goal", FieldKind::Milestone, FieldOptions::default(), false);
    create_version(&f.c, &NewRelease { project_id: f.project, name: "1.0".into(), description: String::new(), due_date: None }).unwrap();
    create_milestone(&f.c, &NewRelease { project_id: f.project, name: "Beta".into(), description: String::new(), due_date: None }).unwrap();
    create_sprint(&f.c, &NewSprint::new(f.project, "Sprint 1"), &Default::default()).unwrap();
    // URL-Verknüpfungen brauchen einen eigenen Typ (Standardinhalte haben keinen)
    let url = crate::planning::link_types::NewLinkType { name_out: "see".into(), name_in: None, symmetric: false, target_kind: TargetKind::Url };
    crate::planning::link_types::create_link_type(&f.c, &url).unwrap();
    f
}

/// Sicht eines Agenten mit Stufe Steuern auf PAN (über Seitenleisten-Projekt 1); `may_delete` = Schalter „Löschen“.
fn control_view(f: &Fx, may_delete: bool) -> crate::access::AgentView {
    let mut m = AccessMap { global: crate::mcp::McpLevel::Control, general: AgentAccess::AS_BEFORE, ..Default::default() };
    m.projects.insert(1, AgentAccess { level: AreaLevel::Control, for_all: false });
    m.tickets.insert(f.project, TicketAccess { link: Some(1), own: AgentAccess::LOCKED, system: false });
    m.view(Caller::Home(1), false, may_delete)
}

fn count(f: &Fx, sql: &str) -> i64 {
    f.c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn sprint_of(f: &Fx, key: &str) -> Option<i64> {
    crate::planning::sprints::sprint::sprint_of(&f.c, ticket_by_key(&f.c, key).unwrap().id)
}

#[test]
fn create_ticket_imports_status_dates_release_sprint_and_external_id() {
    let f = setup();
    let d = ok(
        &f,
        "create_ticket",
        json!({"project": "PAN", "type": "User Story", "title": "Old bug", "status": "Done", "created_at": "2024-03-01", "resolved_at": "2024-03-05T10:00",
               "version": "1.0", "milestone": "Beta", "sprint": "Sprint 1", "external_id": " 559 ", "labels": ["import"]}),
    );
    let t = &d.result["ticket"];
    assert_eq!(t["status"], "Done");
    assert_eq!(t["created_at"], "2024-03-01T00:00:00");
    assert_eq!((t["imported"].as_bool(), t["resolved_at"].as_str()), (Some(true), Some("2024-03-05T10:00:00")));
    assert_eq!((t["external_id"].as_str(), t["external_url"].as_str()), (Some("559"), Some("https://tracker.example/i/559")));
    assert_eq!(t["labels"], json!(["import"]));
    let key = t["key"].as_str().unwrap().to_string();
    assert!(sprint_of(&f, &key).is_some());
    let fields = t["fields"].as_array().unwrap();
    assert!(fields.iter().any(|x| x["kind"] == "external_id" && x["value"] == "559"));
    assert!(fields.iter().any(|x| x["kind"] == "version" && !x["value"].is_null()));
    // Verlauf: Agent als Quelle, Statuswechsel und Import-Eintrag
    let g = ok(&f, "get_ticket", json!({"ticket": key, "history": true}));
    let h = g.result["history_paged"]["entries"].as_array().unwrap();
    assert!(h.iter().any(|e| e["source"] == "import" && e["by"] == "agent"));
    assert!(h.iter().any(|e| e["field"] == "status" && e["by"] == "agent"));
    // Suche über die externe Kennung (Schlüssel und Feldname)
    ok(&f, "create_ticket", json!({"project": "PAN", "type": "User Story", "title": "Hyphen", "external_id": "OLD-77"}));
    for q in ["external_id = \"559\"", "Tracker = 559", "\"External ID\" ~ 559", "external_id = OLD-77"] {
        let r = ok(&f, "search_tickets", json!({"project": "PAN", "query": q}));
        assert_eq!(r.result["tickets"].as_array().map(|a| a.len()), Some(1), "{q}: {}", r.result);
    }
}

#[test]
fn import_dates_and_initial_status_are_checked() {
    let f = setup();
    let base = |extra: Value| {
        let mut v = json!({"project": "PAN", "type": "User Story", "title": "x"});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    assert_eq!(fail(&f, "create_ticket", base(json!({"created_at": "2027-01-01"}))).code, "bad_args", "Zukunft");
    assert_eq!(fail(&f, "create_ticket", base(json!({"resolved_at": "2024-01-01"}))).code, "bad_args", "ohne created_at");
    assert_eq!(fail(&f, "create_ticket", base(json!({"created_at": "2024-02-01", "resolved_at": "2024-01-01", "status": "Done"}))).code, "bad_args", "vor created_at");
    assert_eq!(fail(&f, "create_ticket", base(json!({"created_at": "2024-01-01", "resolved_at": "2024-02-01"}))).code, "bad_args", "nicht erledigt");
    assert_eq!(fail(&f, "create_ticket", base(json!({"status": "Nope"}))).code, "not_found");
    assert_eq!(fail(&f, "create_ticket", base(json!({"sprint": "Nope"}))).code, "not_found");
    let n = count(&f, "SELECT COUNT(*) FROM tickets");
    assert_eq!(fail(&f, "create_ticket", base(json!({"sprint": "Nope", "status": "Done"}))).code, "not_found");
    assert_eq!(count(&f, "SELECT COUNT(*) FROM tickets"), n, "alles zurückgenommen");
    f.c.execute("UPDATE projects SET use_versions = 0 WHERE id = ?1", [f.project]).unwrap();
    assert_eq!(fail(&f, "create_ticket", base(json!({"version": "1.0"}))).code, "feature_disabled");
}

#[test]
fn external_ids_are_unique_per_project_and_need_a_field() {
    let f = setup();
    ok(&f, "create_ticket", json!({"project": "PAN", "type": "User Story", "title": "a", "external_id": "ABC-1"}));
    let e = fail(&f, "create_ticket", json!({"project": "PAN", "type": "User Story", "title": "b", "external_id": "abc-1"}));
    assert_eq!(e.code, "conflict");
    assert!(e.details.as_ref().unwrap()["existing"].as_str().is_some(), "sichtbar: Schlüssel genannt");
    let e = fail(&f, "create_ticket", json!({"project": "PAN", "type": "Epic", "title": "c", "external_id": "x"}));
    assert_eq!(e.code, "bad_args");
    assert!(e.message.contains("the ticket type has no External ID field; add one first (project settings or tickets.field.create kind external_id)"), "{}", e.message);
    assert_eq!(fail(&f, "create_ticket", json!({"project": "PAN", "type": "User Story", "title": "d", "external_id": "x".repeat(101)})).code, "too_large");
    assert_eq!(fail(&f, "create_ticket", json!({"project": "PAN", "type": "User Story", "title": "d", "external_id": "a\u{202e}b"})).code, "invalid_value");
}

#[test]
fn a_private_owner_of_an_external_id_is_not_named() {
    let f = setup();
    let d = ok(&f, "create_ticket", json!({"project": "PAN", "type": "User Story", "title": "secret", "external_id": "77"}));
    let id = ticket_by_key(&f.c, d.result["ticket"]["key"].as_str().unwrap()).unwrap().id;
    crate::planning::access::set_ticket_private(&f.c, id, true, &Source::ui()).unwrap();
    let view = control_view(&f, true);
    let c = Ctx { view: Some(&view), ..ctx(&f) };
    let e = call(&c, "create_ticket", &json!({"project": "PAN", "type": "User Story", "title": "x", "external_id": "77"}), true).unwrap_err();
    assert_eq!(e.code, "conflict");
    assert!(e.details.as_ref().is_none_or(|d| d.get("existing").is_none()) && !e.message.contains("PAN-"), "{e:?}");
}

#[test]
fn create_tickets_items_can_do_everything_create_ticket_can() {
    let f = setup();
    let d = ok(
        &f,
        "create_tickets",
        json!({"project": "PAN", "items": [
            {"ref": "epic", "type": "Epic", "title": "Import", "links": [{"to_ticket": "s2", "type": "relates"}]},
            {"ref": "s1", "type": "User Story", "title": "One", "parent": "epic", "status": "Done", "created_at": "2024-01-02", "resolved_at": "2024-01-03",
             "version": "1.0", "milestone": "Beta", "sprint": "Sprint 1", "external_id": "E-1", "labels": ["a"], "description": "Text", "due": "2026-12-01",
             "comments": [{"body": "Old comment", "original_author": "Jane Doe", "original_date": "2024-01-02T09:00"}, {"body": "plain"}]},
            {"ref": "s2", "type": "User Story", "title": "Two", "parent": "epic", "links": [{"url": "https://example.org/x", "type": "see"}]}
        ]}),
    );
    let ch = d.change.as_ref().unwrap();
    assert!(ch.text.contains("created 3 tickets"), "{}", ch.text);
    let keys: Vec<String> = d.result["tickets"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap().to_string()).collect();
    assert_eq!(d.result["tickets"][1]["ref"], "s1");
    let s1 = ok(&f, "get_ticket", json!({"ticket": keys[1]})).result;
    assert_eq!((s1["parent"].as_str(), s1["status"].as_str(), s1["imported"].as_bool()), (Some(keys[0].as_str()), Some("Done"), Some(true)));
    assert_eq!((s1["external_id"].as_str(), s1["labels"].clone(), s1["due"].as_str()), (Some("E-1"), json!(["a"]), Some("2026-12-01")));
    let c = &s1["comments"][0];
    assert_eq!((c["original_author"].as_str(), c["original_date"].as_str(), c["origin"].as_str()), (Some("Jane Doe"), Some("2024-01-02T09:00:00"), Some("agent")));
    assert!(sprint_of(&f, &keys[1]).is_some());
    let epic = ok(&f, "get_ticket", json!({"ticket": keys[0]})).result;
    assert!(epic["links"].as_array().unwrap().iter().any(|l| l["target"] == json!(keys[2])), "Verknüpfung über ref");
    let s2 = ok(&f, "get_ticket", json!({"ticket": keys[2]})).result;
    assert!(s2["links"].as_array().unwrap().iter().any(|l| l["kind"] == "url"));
}

#[test]
fn create_tickets_is_all_or_nothing_and_names_the_item() {
    let f = setup();
    let before = count(&f, "SELECT COUNT(*) FROM tickets");
    let comments = count(&f, "SELECT COUNT(*) FROM comments");
    let e = fail(
        &f,
        "create_tickets",
        json!({"project": "PAN", "items": [
            {"ref": "a", "type": "Epic", "title": "ok", "comments": [{"body": "c"}]},
            {"ref": "b", "type": "User Story", "title": "ok", "parent": "a"},
            {"ref": "c", "type": "User Story", "title": "bad", "status": "Nope"}
        ]}),
    );
    assert_eq!(e.code, "not_found");
    assert_eq!((e.details.as_ref().unwrap()["index"].as_i64(), e.details.as_ref().unwrap()["ref"].as_str()), (Some(2), Some("c")));
    assert!(e.message.starts_with("items[2] (ref c)"), "{}", e.message);
    assert_eq!(count(&f, "SELECT COUNT(*) FROM tickets"), before);
    assert_eq!(count(&f, "SELECT COUNT(*) FROM comments"), comments);
    // Platzhalter: nur auf frühere Elemente als Eltern, nie wie ein Schlüssel, nicht doppelt
    let e = fail(&f, "create_tickets", json!({"project": "PAN", "items": [{"type": "User Story", "title": "x", "parent": "later"}, {"ref": "later", "type": "Epic", "title": "y"}]}));
    assert_eq!((e.code, e.details.unwrap()["index"].as_i64()), ("not_found", Some(0)));
    assert_eq!(fail(&f, "create_tickets", json!({"project": "PAN", "items": [{"ref": "PAN-9", "type": "Epic", "title": "y"}]})).code, "bad_args");
    assert_eq!(fail(&f, "create_tickets", json!({"project": "PAN", "items": [{"ref": "a", "type": "Epic", "title": "y"}, {"ref": "a", "type": "Epic", "title": "z"}]})).code, "bad_args");
    let many: Vec<Value> = (0..101).map(|i| json!({"type": "Epic", "title": format!("t{i}")})).collect();
    assert_eq!(fail(&f, "create_tickets", json!({"project": "PAN", "items": many})).code, "too_large");
    assert_eq!(fail(&f, "create_tickets", json!({"project": "PAN", "items": []})).code, "bad_args");
    // Originalautor: keine täuschenden Zeichen, Datum nicht in der Zukunft
    let e = fail(&f, "create_tickets", json!({"project": "PAN", "items": [{"type": "Epic", "title": "y", "comments": [{"body": "b", "original_author": "evil\u{202e}gpj"}]}]}));
    assert_eq!(e.code, "bad_args");
    assert_eq!(count(&f, "SELECT COUNT(*) FROM tickets"), before);
}

#[test]
fn add_comment_keeps_the_original_author_and_date() {
    let f = setup();
    let t = f.mk(f.story, "x");
    ok(&f, "add_comment", json!({"ticket": t.key(), "body": "hi", "original_author": "  Bob  ", "original_date": "2023-05-06"}));
    let g = ok(&f, "get_ticket", json!({"ticket": t.key()})).result;
    assert_eq!((g["comments"][0]["original_author"].as_str(), g["comments"][0]["original_date"].as_str()), (Some("Bob"), Some("2023-05-06T00:00:00")));
    assert_eq!(fail(&f, "add_comment", json!({"ticket": t.key(), "body": "hi", "original_date": "2030-01-01"})).code, "bad_args");
    assert_eq!(fail(&f, "add_comment", json!({"ticket": t.key(), "body": "hi", "original_author": "x".repeat(101)})).code, "too_large");
    assert_eq!(fail(&f, "add_comment", json!({"ticket": t.key(), "body": "hi", "original_author": "a\u{1b}[31mb"})).code, "bad_args");
}

#[test]
fn update_ticket_sets_parent_rank_release_sprint_and_external_id() {
    let f = setup();
    let epic = f.mk(f.epic, "E");
    let a = f.mk(f.story, "A");
    let b = f.mk(f.story, "B");
    let c = f.mk(f.story, "C");
    ok(&f, "update_ticket", json!({"ticket": a.key(), "parent": epic.key(), "version": "1.0", "sprint": "Sprint 1", "external_id": "X1"}));
    let g = ok(&f, "get_ticket", json!({"ticket": a.key()})).result;
    assert_eq!((g["parent"].as_str(), g["external_id"].as_str()), (Some(epic.key().as_str()), Some("X1")));
    assert!(sprint_of(&f, &a.key()).is_some());
    ok(&f, "update_ticket", json!({"ticket": a.key(), "parent": null, "version": null, "sprint": "backlog", "external_id": null}));
    let g = ok(&f, "get_ticket", json!({"ticket": a.key()})).result;
    assert!(g["parent"].is_null() && g["external_id"].is_null() && sprint_of(&f, &a.key()).is_none());
    // Rang: C vor A, dann A hinter C
    let order = || -> Vec<i64> {
        let mut st = f.c.prepare("SELECT id FROM tickets WHERE project_id = ?1 ORDER BY rank, id").unwrap();
        st.query_map([f.project], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    ok(&f, "update_ticket", json!({"ticket": c.key(), "rank_before": a.key()}));
    let o = order();
    assert!(o.iter().position(|x| *x == c.id) < o.iter().position(|x| *x == a.id));
    ok(&f, "update_ticket", json!({"ticket": a.key(), "rank_after": b.key()}));
    let o = order();
    assert_eq!(o.iter().position(|x| *x == a.id), o.iter().position(|x| *x == b.id).map(|p| p + 1));
    assert_eq!(fail(&f, "update_ticket", json!({"ticket": a.key(), "rank_before": b.key(), "rank_after": c.key()})).code, "bad_args");
    assert_eq!(fail(&f, "update_ticket", json!({"ticket": a.key(), "status_map": {}})).code, "bad_args");
    assert_eq!(fail(&f, "update_ticket", json!({"ticket": a.key(), "parent": a.key()})).code, "hierarchy_violation");
}

#[test]
fn type_changes_keep_data_and_map_the_status() {
    let f = setup();
    let t = f.mk(f.story, "S");
    ok(&f, "transition_ticket", json!({"ticket": t.key(), "status": "In Progress"}));
    // Ohne Wert in Feldern ohne Entsprechung: Wechsel mit status_map
    let dev = crate::planning::types::get_type(&f.c, f.task).unwrap().display(Lang::En);
    let story = crate::planning::types::get_type(&f.c, f.story).unwrap().display(Lang::En);
    ok(&f, "update_ticket", json!({"ticket": t.key(), "type": dev, "status_map": {"In Progress": "Done"}}));
    let g = ok(&f, "get_ticket", json!({"ticket": t.key()})).result;
    assert_eq!((g["type"].as_str(), g["status"].as_str()), (Some(dev.as_str()), Some("Done")));
    // Wert ohne Entsprechung: abgelehnt, nichts geändert
    let s = f.mk(f.story, "S2");
    ok(&f, "update_ticket", json!({"ticket": s.key(), "external_id": "K9"}));
    let e = fail(&f, "update_ticket", json!({"ticket": s.key(), "type": dev}));
    assert_eq!(e.code, "bad_args");
    assert!(e.details.unwrap()["lost_fields"].as_array().unwrap().iter().any(|x| x == "Tracker"));
    assert_eq!(ok(&f, "get_ticket", json!({"ticket": s.key()})).result["type"], json!(story));
}

#[test]
fn clone_ticket_copies_subtasks_links_and_comments_on_request() {
    let f = setup();
    let epic = f.mk(f.epic, "E");
    let s = f.child(&epic, f.story, "child");
    let other = f.mk(f.story, "other");
    ok(&f, "update_ticket", json!({"ticket": s.key(), "external_id": "C1"}));
    ok(&f, "link_ticket", json!({"ticket": epic.key(), "to_ticket": other.key()}));
    ok(&f, "add_comment", json!({"ticket": epic.key(), "body": "note", "original_author": "Al"}));
    let plain = ok(&f, "clone_ticket", json!({"ticket": epic.key()})).result;
    assert_eq!(plain["children_copied"], 0);
    let k = plain["ticket"]["key"].as_str().unwrap().to_string();
    let g = ok(&f, "get_ticket", json!({"ticket": k})).result;
    assert!(g["links"].as_array().unwrap().is_empty() && g["comments"].as_array().unwrap().is_empty());
    let full = ok(&f, "clone_ticket", json!({"ticket": epic.key(), "with_subtasks": true, "with_links": true, "with_comments": true, "title_suffix": ""})).result;
    assert_eq!((full["children_copied"].as_i64(), full["ticket"]["title"].as_str()), (Some(1), Some("E")));
    let g = ok(&f, "get_ticket", json!({"ticket": full["ticket"]["key"]})).result;
    assert_eq!(g["links"].as_array().unwrap().len(), 1);
    assert_eq!(g["comments"][0]["original_author"], "Al");
    // die externe Kennung des Kindes wird nie mitkopiert
    assert_eq!(count(&f, "SELECT COUNT(*) FROM ticket_values v JOIN fields x ON x.id = v.field_id WHERE x.key = 'external_id'"), 1);
}

#[test]
fn unlink_ticket_by_id_or_target_and_undo_restores_it() {
    let f = setup();
    let a = f.mk(f.story, "A");
    let b = f.mk(f.story, "B");
    let id = ok(&f, "link_ticket", json!({"ticket": a.key(), "to_ticket": b.key()})).result["link_id"].as_i64().unwrap();
    let d = ok(&f, "unlink_ticket", json!({"ticket": a.key(), "link": id}));
    assert_eq!(count(&f, "SELECT COUNT(*) FROM links"), 0);
    let undo = d.result["undo"].clone();
    assert_eq!(undo["tool"], "link_ticket");
    ok(&f, undo["tool"].as_str().unwrap(), undo["arguments"].clone());
    assert_eq!(count(&f, "SELECT COUNT(*) FROM links"), 1);
    // über Typ und Ziel, auch von der anderen Seite (symmetrisch)
    ok(&f, "unlink_ticket", json!({"ticket": b.key(), "type": "relates", "to_ticket": a.key()}));
    assert_eq!(count(&f, "SELECT COUNT(*) FROM links"), 0);
    assert_eq!(fail(&f, "unlink_ticket", json!({"ticket": a.key(), "link": 999})).code, "not_found");
    assert_eq!(fail(&f, "unlink_ticket", json!({"ticket": a.key(), "link": 1, "url": "x"})).code, "bad_args");
}

#[test]
fn agents_change_and_delete_only_agent_time_entries() {
    let f = setup();
    let t = f.mk(f.story, "T");
    let mine = ok(&f, "log_time", json!({"ticket": t.key(), "duration": "1h", "comment": "work"})).result["entry"]["id"].as_i64().unwrap();
    let user = crate::planning::time_entries::log_time(&f.c, t.id, "2h", None, None, "", now(), &Source::ui()).unwrap().0;
    let d = ok(&f, "update_time_entry", json!({"entry": mine, "duration": "45m"}));
    assert_eq!(d.result["entry"]["minutes"], 45);
    assert_eq!(d.result["entry"]["origin"], "agent");
    let e1 = fail(&f, "update_time_entry", json!({"entry": user, "duration": "1m"}));
    let e2 = fail(&f, "update_time_entry", json!({"entry": 99999, "duration": "1m"}));
    assert_eq!((e1.code, e2.code), ("not_found", "not_found"));
    assert_eq!(e1.message.replace(&user.to_string(), "N"), e2.message.replace("99999", "N"), "kein Orakel");
    // Löschen: nur mit Schalter (Sicht), Antwort mit undo
    let view = control_view(&f, false);
    let c = Ctx { view: Some(&view), ..ctx(&f) };
    assert_eq!(call(&c, "delete_time_entry", &json!({"entry": mine}), true).unwrap_err().code, "forbidden");
    let d = ok(&f, "delete_time_entry", json!({"entry": mine}));
    assert_eq!(d.result["undo"]["tool"], "log_time");
    assert_eq!(d.result["undo"]["arguments"]["duration"], "45m");
    assert_eq!(fail(&f, "delete_time_entry", json!({"entry": user})).code, "not_found");
    assert_eq!(count(&f, "SELECT COUNT(*) FROM time_entries"), 1);
}

#[test]
fn restore_ticket_takes_tickets_out_of_the_trash() {
    let f = setup();
    let t = f.mk(f.story, "T");
    crate::planning::access::trash_ticket(&f.c, t.id, &Source::ui()).unwrap();
    let view = control_view(&f, false);
    let c = Ctx { view: Some(&view), ..ctx(&f) };
    assert_eq!(call(&c, "get_ticket", &json!({"ticket": t.key()}), true).unwrap_err().code, "not_found", "Papierkorb: für Agenten unsichtbar");
    ok(&f, "restore_ticket", json!({"ticket": t.key()}));
    assert!(call(&c, "get_ticket", &json!({"ticket": t.key()}), true).is_ok(), "wieder sichtbar");
    crate::planning::access::trash_ticket(&f.c, t.id, &Source::ui()).unwrap();
    ok(&f, "restore_ticket", json!({"ticket": t.key()}));
    assert!(ok(&f, "get_ticket", json!({"ticket": t.key()})).result["key"].is_string());
    assert_eq!(fail(&f, "restore_ticket", json!({"ticket": t.key()})).code, "bad_args", "nicht im Papierkorb");
    assert_eq!(fail(&f, "restore_ticket", json!({"ticket": "PAN-999"})).code, "not_found");
}

#[test]
fn history_pages_are_newest_first() {
    let f = setup();
    let t = f.mk(f.story, "T");
    for i in 0..7 {
        ok(&f, "update_ticket", json!({"ticket": t.key(), "title": format!("T{i}")}));
    }
    let p1 = ok(&f, "get_ticket", json!({"ticket": t.key(), "history": true, "history_limit": 3})).result["history_paged"].clone();
    let (total, pages) = (p1["total"].as_i64().unwrap(), p1["pages"].as_i64().unwrap());
    assert!(total >= 7 && pages == (total + 2) / 3 && p1["page"] == 1, "{p1}");
    assert!(p1["entries"][0]["change"].as_str().unwrap().contains("T6"), "neueste zuerst: {p1}");
    let last = ok(&f, "get_ticket", json!({"ticket": t.key(), "history": true, "history_limit": 3, "history_page": pages})).result["history_paged"].clone();
    assert_eq!(last["entries"].as_array().unwrap().len() as i64, total - 3 * (pages - 1));
    assert_eq!(fail(&f, "get_ticket", json!({"ticket": t.key(), "history_page": 2})).code, "bad_args");
}

#[test]
fn field_create_knows_the_external_id_kind() {
    let f = Fx::new();
    let c = ctx(&f);
    let r = super::schema_cmds::run_app_command(&c, &json!({"command": "tickets.field.create", "args": {"type": f.epic, "name": "Jira", "kind": "external_id", "url_template": "https://j.example/{id}"}}), true).unwrap();
    assert_eq!(r.result["field"]["kind"], "external_id");
    let e = super::schema_cmds::run_app_command(&c, &json!({"command": "tickets.field.create", "args": {"type": f.epic, "name": "Jira 2", "kind": "external_id"}}), true).unwrap_err();
    assert_ne!(e.code, "", "nur eine je Typ");
    let e = super::schema_cmds::run_app_command(&c, &json!({"command": "tickets.field.create", "args": {"type": f.story, "name": "J", "kind": "external_id", "url_template": "javascript:{id}"}}), true).unwrap_err();
    assert_ne!(e.code, "");
    ok(&f, "create_ticket", json!({"project": "PAN", "type": "Epic", "title": "x", "external_id": "J-1"}));
}

/// Sicht mit festen Stufen je Ticket-Projekt (ohne Umweg über Seitenleisten-Projekte).
fn levels(projects: &[(i64, crate::mcp::McpLevel)]) -> crate::access::AgentView {
    crate::access::AgentView { projects: projects.iter().copied().collect(), ..Default::default() }
}

#[test]
fn unlink_ticket_needs_control_where_the_link_starts() {
    // Review #554: Steuern in PAN, Lesen in OTH; der Nutzer legte OTH-1 → PAN-1 an. Über PAN-1 darf der Agent sie nicht lösen.
    use crate::mcp::McpLevel;
    let f = setup();
    let oth = f.other_project("OTH");
    let a = f.mk(f.story, "A");
    let b = ok(&f, "create_ticket", json!({"project": "OTH", "type": "User Story", "title": "B"})).result["ticket"]["key"].as_str().unwrap().to_string();
    let id = ok(&f, "link_ticket", json!({"ticket": b, "to_ticket": a.key()})).result["link_id"].as_i64().unwrap();
    let read_in_oth = levels(&[(f.project, McpLevel::Control), (oth, McpLevel::Read)]);
    let c = Ctx { view: Some(&read_in_oth), ..ctx(&f) };
    for v in [json!({"ticket": a.key(), "link": id}), json!({"ticket": a.key(), "type": "relates", "to_ticket": b})] {
        assert_eq!(call(&c, "unlink_ticket", &v, true).unwrap_err().code, "forbidden", "{v}");
    }
    assert_eq!(count(&f, "SELECT COUNT(*) FROM links"), 1, "nichts gelöst");
    // Eine Verknüpfung, die von PAN-1 ausgeht, löst er auch mit Lesen am Ziel
    let own = ok(&f, "link_ticket", json!({"ticket": a.key(), "to_ticket": b, "type": "blocks"})).result["link_id"].as_i64().unwrap();
    assert!(call(&c, "unlink_ticket", &json!({"ticket": a.key(), "link": own}), true).is_ok());
    // Mit Steuern auch in OTH: erlaubt
    let control = levels(&[(f.project, McpLevel::Control), (oth, McpLevel::Control)]);
    let c = Ctx { view: Some(&control), ..ctx(&f) };
    assert!(call(&c, "unlink_ticket", &json!({"ticket": a.key(), "link": id}), true).is_ok());
    assert_eq!(count(&f, "SELECT COUNT(*) FROM links"), 0);
}

#[test]
fn a_type_change_can_fill_a_required_field_of_the_target_type() {
    // Review #554: ohne Werte gegen den Zieltyp schlug ein Wechsel auf einen Typ mit Pflichtfeld immer fehl.
    let f = setup();
    let must = f.add_field(f.task, "Component", FieldKind::Text, FieldOptions::default(), true);
    let t = f.mk(f.story, "S");
    let dev = crate::planning::types::get_type(&f.c, f.task).unwrap().display(Lang::En);
    let e = fail(&f, "update_ticket", json!({"ticket": t.key(), "type": dev}));
    assert_eq!(e.code, "required_missing");
    let d = ok(&f, "update_ticket", json!({"ticket": t.key(), "type": dev, "title": "S2", "fields": {"Component": "core"}, "description": "Text"}));
    assert_eq!(d.result["changed"], true);
    let g = ok(&f, "get_ticket", json!({"ticket": t.key()})).result;
    assert_eq!((g["type"].as_str(), g["title"].as_str(), g["description"].as_str()), (Some(dev.as_str()), Some("S2"), Some("Text")));
    let stored = crate::planning::values::get_value(&f.c, t.id, &must).unwrap();
    assert_eq!(stored, Some(json!("core")));
    // ein Feld, das nur der alte Typ hat, ist beim Wechsel unbekannt
    let s = f.mk(f.story, "S3");
    assert_eq!(fail(&f, "update_ticket", json!({"ticket": s.key(), "type": dev, "fields": {"Tracker": "x", "Component": "c"}})).code, "bad_args");
}

#[test]
fn restore_ticket_is_no_oracle_and_leaves_the_todo_list_alone() {
    use crate::mcp::McpLevel;
    let f = setup();
    let t = f.mk(f.story, "T");
    crate::planning::access::trash_ticket(&f.c, t.id, &Source::ui()).unwrap();
    let same = |e: ToolError, key: &str| e.message.replace(key, "K");
    // Lesen: ein Ticket im Papierkorb antwortet wie ein unbekanntes
    let read = levels(&[(f.project, McpLevel::Read)]);
    let c = Ctx { view: Some(&read), ..ctx(&f) };
    let trashed = call(&c, "restore_ticket", &json!({"ticket": t.key()}), true).unwrap_err();
    let unknown = call(&c, "restore_ticket", &json!({"ticket": "PAN-999"}), true).unwrap_err();
    assert_eq!((trashed.code, unknown.code), ("not_found", "not_found"));
    assert_eq!(same(trashed, &t.key()), same(unknown, "PAN-999"), "kein Orakel");
    // ein sichtbares Ticket darf forbidden sagen
    let v = f.mk(f.story, "V");
    assert_eq!(call(&c, "restore_ticket", &json!({"ticket": v.key()}), true).unwrap_err().code, "forbidden");
    // Steuern, aber privat: ebenfalls wie unbekannt
    let p = f.mk(f.story, "P");
    crate::planning::access::set_ticket_private(&f.c, p.id, true, &Source::ui()).unwrap();
    crate::planning::access::trash_ticket(&f.c, p.id, &Source::ui()).unwrap();
    let control = levels(&[(f.project, McpLevel::Control)]);
    let c = Ctx { view: Some(&control), ..ctx(&f) };
    let private = call(&c, "restore_ticket", &json!({"ticket": p.key()}), true).unwrap_err();
    let unknown = call(&c, "restore_ticket", &json!({"ticket": "PAN-999"}), true).unwrap_err();
    assert_eq!(private.code, "not_found");
    assert_eq!(same(private, &p.key()), same(unknown, "PAN-999"));
    assert!(call(&c, "restore_ticket", &json!({"ticket": t.key()}), true).is_ok(), "Steuern: geht");
    // System-Projekt (Todo-Liste): schreibgeschützt wie bei delete_ticket
    let (pid, tid) = crate::planning::todo_bridge::todo_project(&f.c).unwrap();
    f.c.execute("INSERT INTO tickets (project_id, number, type_id, title, created_at, updated_at) VALUES (?1, 1, ?2, 'card', '2026-01-01T00:00:00', '2026-01-01T00:00:00')", rusqlite::params![pid, tid]).unwrap();
    let id = f.c.last_insert_rowid();
    crate::planning::access::trash_ticket(&f.c, id, &Source::ui()).unwrap();
    let key = crate::planning::tickets::get_ticket(&f.c, id).unwrap().key();
    assert_eq!(fail(&f, "restore_ticket", json!({"ticket": key})).code, "forbidden");
    assert!(crate::planning::tickets::get_ticket(&f.c, id).unwrap().trashed, "bleibt im Papierkorb");
}

#[test]
fn create_tickets_checks_every_item_before_writing() {
    // Review #554: Grenzen und Form von comments/links aller Elemente vor der Datenbank-Arbeit
    let f = setup();
    let before = count(&f, "SELECT COUNT(*) FROM tickets");
    let links: Vec<Value> = (0..21).map(|i| json!({"url": format!("https://example.org/{i}"), "type": "see"})).collect();
    let e = fail(&f, "create_tickets", json!({"project": "PAN", "items": [{"type": "Nope", "title": "a"}, {"type": "Epic", "title": "b", "links": links}]}));
    assert_eq!((e.code, e.details.as_ref().unwrap()["index"].as_i64()), ("too_large", Some(1)), "{e:?}");
    let e = fail(&f, "create_tickets", json!({"project": "PAN", "items": [{"type": "Nope", "title": "a"}, {"type": "Epic", "title": "b", "comments": [{"body": "x", "author": "y"}]}]}));
    assert_eq!((e.code, e.details.as_ref().unwrap()["index"].as_i64()), ("bad_args", Some(1)), "{e:?}");
    let e = fail(&f, "create_tickets", json!({"project": "PAN", "items": [{"type": "Nope", "title": "a"}, {"type": "Epic", "title": "b", "links": ["x"]}]}));
    assert_eq!(e.details.as_ref().unwrap()["index"].as_i64(), Some(1));
    assert_eq!(count(&f, "SELECT COUNT(*) FROM tickets"), before);
}

#[test]
fn the_german_ref_hint_suggests_a_valid_ref() {
    let f = setup();
    let c = Ctx { lang: Lang::De, ..ctx(&f) };
    let e = call(&c, "create_tickets", &json!({"project": "PAN", "items": [{"ref": "PAN-9", "type": "Epic", "title": "y"}]}), true).unwrap_err();
    assert!(e.message.contains("„item_1“"), "{}", e.message);
}

/// Fund 9 (Review #554 A): `export_project` gibt Tickets und Kommentare mit derselben Import-Herkunft aus wie `get_ticket`
/// (`imported`, `imported_at`, `resolved_at`, `external_id`/`external_url`; Kommentare `original_author`/`original_date`).
#[test]
fn export_project_keeps_the_import_provenance() {
    let f = setup();
    let d = ok(
        &f,
        "create_ticket",
        json!({"project": "PAN", "type": "User Story", "title": "Old", "status": "Done", "created_at": "2024-03-01", "resolved_at": "2024-03-05", "external_id": "OLD-1"}),
    );
    let key = d.result["ticket"]["key"].as_str().unwrap().to_string();
    ok(&f, "add_comment", json!({"ticket": key, "body": "from Jira", "original_author": "Jane", "original_date": "2023-05-06"}));
    let g = ok(&f, "get_ticket", json!({"ticket": key})).result;
    let ex = ok(&f, "export_project", json!({"project": "PAN", "include": ["tickets", "comments"]})).result;
    let t = ex["tickets"].as_array().unwrap().iter().find(|t| t["key"] == key.as_str()).unwrap().clone();
    for k in ["imported", "imported_at", "resolved_at", "external_id", "external_url", "created_at"] {
        assert_eq!(t[k], g[k], "{k}");
    }
    assert_eq!((t["imported"].as_bool(), t["resolved_at"].as_str(), t["external_id"].as_str()), (Some(true), Some("2024-03-05T00:00:00"), Some("OLD-1")));
    assert_eq!(t["comments"], g["comments"]);
    assert_eq!((t["comments"][0]["original_author"].as_str(), t["comments"][0]["original_date"].as_str()), (Some("Jane"), Some("2023-05-06T00:00:00")));
    // Nur Kommentare: Schlüssel und Kommentare (mit Herkunft), keine Ticketfelder
    let ex = ok(&f, "export_project", json!({"project": "PAN", "include": ["comments"]})).result;
    let t = ex["tickets"].as_array().unwrap().iter().find(|t| t["key"] == key.as_str()).unwrap().clone();
    assert!(t.get("title").is_none() && t["comments"][0]["original_author"] == "Jane", "{t}");
}
