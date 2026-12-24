//! Rückgängig in der Oberfläche für Schema-Änderungen von Agenten (#545, 3.12.0).
//!
//! Zu jeder Änderung über `run_app_command`, die `undo` liefert, hält die Oberfläche einen [`SchemaUndo`]: die Gegenbefehle
//! und einen **Fingerabdruck** der betroffenen Elemente direkt nach der Änderung. Rückgängig läuft erst, wenn der Fingerabdruck
//! noch stimmt (das Element wurde seither nicht erneut geändert – weder vom Nutzer noch von einem Agenten); sonst würde es
//! die spätere Änderung überschreiben. Die Gegenbefehle laufen **als Nutzer** (ohne Sicht eines Agenten, keine Stufenprüfung
//! gegen ihn), atomar (SAVEPOINT: alles oder nichts).
//!
//! * Anlegen hat kein Rückgängig (Agenten löschen nichts; löschen kann nur der Nutzer von Hand): `created = true`.
//! * Der Eintrag lebt im Aufrufprotokoll der Sitzung (nur im Speicher, nicht in `mcp-log.jsonl`): kein neues Datenformat.

use super::*;
use crate::planning::quick::actions as qa;
use crate::planning::{fields as fl, link_types as lt, projects as pj, statuses as st, types as ty, workflow as wf};

/// Ein Gegenbefehl: Kennung und Argumente wie in der Antwort an den Agenten (`undo`).
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub command: String,
    pub args: Value,
}

/// Was ein Fingerabdruck umfasst.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Projekt (Name, Beschreibung, Farbe, Schalter), seine Status und die Reihenfolge der Typen.
    Project(i64),
    /// Typ mit Feldern, Workflow, Übergängen, Eltern-Typen und Quick Actions.
    Type(i64),
    /// Alle Verknüpfungstypen (global).
    LinkTypes,
    /// Struktur eines Projekts (#554 A: Versionen, Meilensteine, Sprints mit Tickets, Boards, Dashboards, gespeicherte
    /// Filter, Arten der Arbeit); `None` = globale Dashboards und Filter.
    Structure(Option<i64>),
    /// Nicht eingrenzbar: das ganze Schema.
    All,
}

/// Eine rückgängig zu machende (oder nicht rückgängig zu machende) Änderung eines Agenten.
#[derive(Debug, Clone, PartialEq)]
pub struct SchemaUndo {
    /// Befehl des Agenten (z. B. `tickets.type.update`).
    pub command: String,
    /// Kurztext der Änderung (wie im Hinweis, ohne Quelle).
    pub text: String,
    /// Gegenbefehle; leer bei `created`.
    pub steps: Vec<Step>,
    /// Neu angelegt: kein Rückgängig (Agenten löschen nichts).
    pub created: bool,
    /// Hinweis zu einem teilweisen Rückgängig (z. B. neu vergebene Kennungen von Auswahlwerten).
    pub note: Option<String>,
    /// Fingerabdrücke direkt nach der Änderung.
    pub after: Vec<(Scope, String)>,
    /// Schon rückgängig gemacht.
    pub undone: bool,
}

/// Ob und warum Rückgängig geht.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Ready,
    Undone,
    /// Angelegt: kein Rückgängig.
    Created,
    /// Das Element wurde seither erneut geändert (oder gibt es nicht mehr).
    Stale,
}

fn scope_of(conn: &Connection, s: &Step) -> Scope {
    let a = &s.args;
    let int = |k: &str| a.get(k).and_then(Value::as_i64);
    if s.command.starts_with("tickets.link_type.") {
        return Scope::LinkTypes;
    }
    if let Some(sc) = structure_scope(conn, s) {
        return sc;
    }
    if let Some(t) = int("type") {
        return Scope::Type(t);
    }
    if let Some(f) = int("field") {
        return fl::get_field(conn, f).map(|f| Scope::Type(f.type_id)).unwrap_or(Scope::All);
    }
    if let Some(i) = int("status") {
        return st::get_status(conn, i).map(|s| Scope::Project(s.project_id)).unwrap_or(Scope::All);
    }
    if let Some(i) = int("quick_action") {
        return qa::get_quick_action(conn, i).map(|q| Scope::Type(q.type_id)).unwrap_or(Scope::All);
    }
    match a.get("project") {
        Some(Value::String(k)) => pj::project_by_key(conn, k).map(|p| Scope::Project(p.id)).unwrap_or(Scope::All),
        Some(v) if v.is_i64() => Scope::Project(v.as_i64().unwrap_or(0)),
        _ => Scope::All,
    }
}

/// Gehört der Schritt zur Struktur (#554 A)? Dann deren Bereich; nicht bestimmbar = [`Scope::All`].
fn structure_scope(conn: &Connection, s: &Step) -> Option<Scope> {
    const KINDS: [(&str, &str); 7] = [
        ("version", "versions"),
        ("milestone", "milestones"),
        ("sprint", "sprints"),
        ("board", "boards"),
        ("dashboard", "dashboards"),
        ("filter", "saved_filters"),
        ("work_kind", "work_kinds"),
    ];
    let kind = s.command.strip_prefix("tickets.")?.split('.').next()?;
    let table = KINDS.iter().find(|(k, _)| *k == kind)?.1;
    let a = &s.args;
    let owner = |table: &str, id: i64| -> Option<Option<i64>> { conn.query_row(&format!("SELECT project_id FROM {table} WHERE id = ?1"), [id], |r| r.get::<_, Option<i64>>(0)).ok() };
    if let Some(id) = a.get(kind).and_then(Value::as_i64) {
        return Some(owner(table, id).map(Scope::Structure).unwrap_or(Scope::All));
    }
    if let Some(Value::String(k)) = a.get("project") {
        return Some(pj::project_by_key(conn, k).map(|p| Scope::Structure(Some(p.id))).unwrap_or(Scope::All));
    }
    // Tickets aus dem Backlog zurück: das Projekt des ersten Schlüssels (alle Schlüssel eines Aufrufs liegen in einem Projekt
    // oder werden über ihren jeweiligen Schritt erfasst).
    if let Some(key) = a.get("tickets").and_then(Value::as_array).and_then(|l| l.first()).and_then(Value::as_str) {
        let prefix = key.rsplit_once('-').map(|(p, _)| p).unwrap_or(key);
        return Some(pj::project_by_key(conn, prefix).map(|p| Scope::Structure(Some(p.id))).unwrap_or(Scope::All));
    }
    // Globale Dashboards/Filter (Reihenfolge ohne Projekt)
    Some(if matches!(kind, "dashboard" | "filter") { Scope::Structure(None) } else { Scope::All })
}

/// Zeilen einer Abfrage als Text (alle Spalten), für den Fingerabdruck.
fn dump(conn: &Connection, sql: &str, owner: Option<i64>) -> Option<String> {
    let mut st = conn.prepare(sql).ok()?;
    let n = st.column_count();
    let row = |r: &rusqlite::Row| -> rusqlite::Result<String> { Ok((0..n).map(|i| format!("{:?}", r.get::<_, rusqlite::types::Value>(i).ok())).collect::<Vec<_>>().join(",")) };
    let rows: Vec<String> = match owner {
        Some(p) => st.query_map([p], row).ok()?.collect::<Result<_, _>>().ok()?,
        None => st.query_map([], row).ok()?.collect::<Result<_, _>>().ok()?,
    };
    Some(rows.join(";"))
}

fn structure_part(conn: &Connection, project: Option<i64>) -> Option<String> {
    let mut out = format!("S{project:?}|");
    match project {
        Some(p) => {
            for sql in [
                "SELECT * FROM versions WHERE project_id = ?1 ORDER BY id",
                "SELECT * FROM milestones WHERE project_id = ?1 ORDER BY id",
                "SELECT * FROM sprints WHERE project_id = ?1 ORDER BY id",
                "SELECT st.* FROM sprint_tickets st JOIN sprints s ON s.id = st.sprint_id WHERE s.project_id = ?1 ORDER BY st.rowid",
                "SELECT * FROM boards WHERE project_id = ?1 ORDER BY id",
                "SELECT * FROM dashboards WHERE project_id = ?1 ORDER BY id",
                "SELECT * FROM saved_filters WHERE project_id = ?1 ORDER BY id",
                "SELECT * FROM work_kinds WHERE project_id = ?1 ORDER BY id",
            ] {
                out.push_str(&dump(conn, sql, Some(p))?);
                out.push('|');
            }
            out.push_str(&dump(conn, "SELECT key, value FROM meta WHERE key LIKE 'release_imported:%' ORDER BY key", None)?);
        }
        None => {
            out.push_str(&dump(conn, "SELECT * FROM dashboards WHERE project_id IS NULL ORDER BY id", None)?);
            out.push('|');
            out.push_str(&dump(conn, "SELECT * FROM saved_filters WHERE project_id IS NULL ORDER BY id", None)?);
        }
    }
    Some(out)
}

fn project_part(conn: &Connection, id: i64) -> Option<String> {
    let p = pj::get_project(conn, id).ok()?;
    let statuses = st::list_statuses(conn, id).ok()?;
    let order: Vec<i64> = ty::list_types(conn, id).ok()?.iter().map(|t| t.id).collect();
    Some(format!("P{id}|{}|{}|{}|{}|{}|{statuses:?}|{order:?}", p.name, p.description, p.color, p.use_sprints, p.use_versions))
}

fn type_part(conn: &Connection, id: i64) -> Option<String> {
    let t = ty::get_type(conn, id).ok()?;
    let fields = fl::list_fields(conn, id).ok()?;
    let quick = qa::list_quick_actions(conn, id).ok()?;
    let parents = ty::parents_of(conn, id).ok()?;
    let statuses = wf::workflow_statuses(conn, id).ok()?;
    // Übergänge ohne Kennungen: Rückgängig legt sie neu an (neue Kennungen), ohne dass sich etwas geändert hätte.
    let trs: Vec<String> = wf::list_transitions(conn, id).ok()?.iter().map(|x| serde_json::to_string(&x.def).unwrap_or_default()).collect();
    Some(format!("T{id}|{:?}|{:?}|{}|{}|{}|{fields:?}|{quick:?}|{parents:?}|{statuses:?}|{trs:?}", t.name, t.icon, t.color, t.workflow, t.system))
}

fn links_part(conn: &Connection) -> Option<String> {
    Some(format!("L|{:?}", lt::list_link_types(conn).ok()?))
}

/// Fingerabdruck eines Bereichs; `None`, wenn das Element nicht mehr da ist.
pub fn snapshot(conn: &Connection, scope: Scope) -> Option<String> {
    match scope {
        Scope::Project(id) => project_part(conn, id),
        Scope::Type(id) => type_part(conn, id),
        Scope::LinkTypes => links_part(conn),
        Scope::Structure(p) => structure_part(conn, p),
        Scope::All => {
            let mut out = links_part(conn)?;
            out.push_str(&structure_part(conn, None)?);
            for p in pj::list_projects(conn).ok()? {
                out.push_str(&project_part(conn, p.id)?);
                out.push_str(&structure_part(conn, Some(p.id))?);
                for t in ty::list_types(conn, p.id).ok()? {
                    out.push_str(&type_part(conn, t.id)?);
                }
            }
            Some(out)
        }
    }
}

/// Aus der Antwort einer Änderung (`result`, gerade ausgeführt) den Eintrag bauen. `None` = nichts zu merken (Lesen, keine
/// Änderung).
pub fn record(conn: &Connection, command: &str, result: &Value, text: &str) -> Option<SchemaUndo> {
    // Nur das Ticket-Schema (#550): Fingerabdrücke und Ausführung (Expertenmodus) passen nur dort; Todo-Liste und Kalender
    // bekommen keinen Eintrag (sonst fiele die Veraltet-Prüfung auf das ganze Schema zurück und würde Nutzeränderungen überschreiben).
    if command.split('.').next() != Some(crate::commands::AREA_TICKETS) {
        return None;
    }
    let undo = result.get("undo")?;
    let note = result.get("undo_note").and_then(Value::as_str).map(str::to_string);
    let base = |created: bool, steps: Vec<Step>, after: Vec<(Scope, String)>, note: Option<String>| SchemaUndo { command: command.to_string(), text: text.to_string(), steps, created, note, after, undone: false };
    match undo {
        Value::Null => note.is_some().then(|| base(true, Vec::new(), Vec::new(), None)),
        Value::Array(list) => {
            let steps: Vec<Step> = list
                .iter()
                .filter_map(|s| Some(Step { command: s.get("command")?.as_str()?.to_string(), args: s.get("args").cloned().unwrap_or(Value::Null) }))
                .collect();
            if steps.is_empty() || steps.len() != list.len() {
                return None;
            }
            let mut scopes: Vec<Scope> = Vec::new();
            for s in &steps {
                let sc = scope_of(conn, s);
                if !scopes.contains(&sc) {
                    scopes.push(sc);
                }
            }
            let after: Vec<(Scope, String)> = scopes.into_iter().filter_map(|sc| snapshot(conn, sc).map(|s| (sc, s))).collect();
            Some(base(false, steps, after, note))
        }
        _ => None,
    }
}

/// Geht Rückgängig jetzt?
pub fn check(conn: &Connection, u: &SchemaUndo) -> Check {
    if u.undone {
        return Check::Undone;
    }
    if u.created || u.steps.is_empty() {
        return Check::Created;
    }
    if u.after.is_empty() || u.after.iter().any(|(sc, snap)| snapshot(conn, *sc).as_deref() != Some(snap.as_str())) {
        return Check::Stale;
    }
    Check::Ready
}

/// Gegenbefehle als Nutzer ausführen (atomar). Bei Erfolg ist der Eintrag als rückgängig gemacht markiert; bei einem Fehler
/// bleibt alles wie vorher und die Meldung kommt zurück.
pub fn apply(conn: &Connection, lang: Lang, u: &mut SchemaUndo) -> Result<(), String> {
    match check(conn, u) {
        Check::Ready => {}
        Check::Undone => return Err(lang.t("Schon rückgängig gemacht.", "Already undone.").to_string()),
        Check::Created => return Err(lang.t("Neu Angelegtes kann nur von Hand gelöscht werden.", "Newly created items can only be deleted by hand.").to_string()),
        Check::Stale => return Err(lang.t("Seither erneut geändert – Rückgängig würde die spätere Änderung überschreiben.", "Changed again since – undo would overwrite the later change.").to_string()),
    }
    // Als Nutzer: keine Sicht eines Agenten (`view: None`), Quelle Oberfläche, Expertenmodus nicht nötig zu prüfen.
    let ctx = Ctx { conn, lang, source: Source::ui(), now: chrono::Local::now().naive_local(), view: None, need: Default::default() };
    conn.execute_batch("SAVEPOINT schema_undo").map_err(|e| e.to_string())?;
    for s in &u.steps {
        if let Err(e) = run_app_command(&ctx, &json!({"command": s.command, "args": s.args}), true) {
            let _ = conn.execute_batch("ROLLBACK TO schema_undo; RELEASE schema_undo");
            return Err(e.message);
        }
    }
    conn.execute_batch("RELEASE schema_undo").map_err(|e| e.to_string())?;
    u.undone = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planning::tickets::fixture::Fx;
    use chrono::NaiveDate;

    fn ctx(f: &Fx) -> Ctx<'_> {
        Ctx { conn: &f.c, lang: Lang::En, source: Source::agent("Builder"), now: NaiveDate::from_ymd_opt(2026, 12, 13).unwrap().and_hms_opt(12, 0, 0).unwrap(), view: None, need: Default::default() }
    }

    /// Befehl wie ein Agent ausführen und den Eintrag der Oberfläche daraus bauen.
    fn change(f: &Fx, command: &str, args: Value) -> (Done, Option<SchemaUndo>) {
        let d = run_app_command(&ctx(f), &json!({"command": command, "args": args}), true).unwrap_or_else(|e| panic!("{command}: {e:?}"));
        let text = d.change.as_ref().map(|c| c.text.clone()).unwrap_or_default();
        let r = record(&f.c, command, &d.result, &text);
        (d, r)
    }

    fn type_name(f: &Fx, id: i64) -> Option<String> {
        ty::get_type(&f.c, id).unwrap().name
    }

    #[test]
    fn undo_restores_the_state_before_the_change() {
        let f = Fx::new();
        let t = f.task;
        let before = ty::get_type(&f.c, t).unwrap();
        let (_, u) = change(&f, "tickets.type.update", json!({"type": t, "name": "Research", "color": "#112233"}));
        let mut u = u.expect("Änderung hat einen Eintrag");
        assert!(!u.created && !u.undone && !u.steps.is_empty());
        assert_eq!(type_name(&f, t).as_deref(), Some("Research"));
        assert_eq!(check(&f.c, &u), Check::Ready);
        apply(&f.c, Lang::En, &mut u).unwrap();
        assert!(u.undone);
        let after = ty::get_type(&f.c, t).unwrap();
        assert_eq!((after.name, after.color), (before.name, before.color));
        assert_eq!(check(&f.c, &u), Check::Undone);
        assert!(apply(&f.c, Lang::En, &mut u).is_err(), "nicht zweimal");
    }

    #[test]
    fn multi_step_undo_restores_workflow_and_transitions() {
        let f = Fx::new();
        let t = f.task;
        let defs = |f: &Fx| wf::list_transitions(&f.c, t).unwrap().into_iter().map(|x| x.def).collect::<Vec<_>>();
        let before = defs(&f);
        let (_, u) = change(&f, "tickets.workflow.allow_all", json!({"type": t}));
        let mut u = u.unwrap();
        assert_ne!(defs(&f), before);
        apply(&f.c, Lang::En, &mut u).unwrap();
        assert_eq!(defs(&f), before, "Übergänge sind wieder wie vorher (neue Kennungen sind egal)");
    }

    #[test]
    fn stale_undo_is_refused_and_changes_nothing() {
        let f = Fx::new();
        let t = f.task;
        let orig = type_name(&f, t);
        let (_, u1) = change(&f, "tickets.type.update", json!({"type": t, "name": "First"}));
        let (_, u2) = change(&f, "tickets.type.update", json!({"type": t, "name": "Second"}));
        let (mut u1, mut u2) = (u1.unwrap(), u2.unwrap());
        // Die ältere Änderung würde die neuere überschreiben.
        assert_eq!(check(&f.c, &u1), Check::Stale);
        assert!(apply(&f.c, Lang::En, &mut u1).is_err());
        assert!(!u1.undone);
        assert_eq!(type_name(&f, t).as_deref(), Some("Second"));
        // Neueste zuerst: danach geht auch die ältere.
        apply(&f.c, Lang::En, &mut u2).unwrap();
        assert_eq!(type_name(&f, t).as_deref(), Some("First"));
        assert_eq!(check(&f.c, &u1), Check::Ready);
        apply(&f.c, Lang::En, &mut u1).unwrap();
        assert_eq!(type_name(&f, t), orig);
        // Ändert der Nutzer das Element von Hand, ist ein Rückgängig ebenfalls gesperrt.
        let (_, u3) = change(&f, "tickets.type.update", json!({"type": t, "name": "Third"}));
        let mut u3 = u3.unwrap();
        ty::update_type(&f.c, t, &ty::UpdateType { name: Some("By hand".into()), ..Default::default() }).unwrap();
        assert_eq!(check(&f.c, &u3), Check::Stale);
        assert!(apply(&f.c, Lang::En, &mut u3).is_err());
        assert_eq!(type_name(&f, t).as_deref(), Some("By hand"));
    }

    #[test]
    fn other_elements_do_not_make_an_undo_stale() {
        let f = Fx::new();
        let types = ty::list_types(&f.c, f.project).unwrap();
        let (a, b) = (types[0].id, types.iter().find(|t| t.id != types[0].id).unwrap().id);
        let (_, ua) = change(&f, "tickets.type.update", json!({"type": a, "name": "Alpha"}));
        let _ = change(&f, "tickets.type.update", json!({"type": b, "name": "Beta"}));
        assert_eq!(check(&f.c, &ua.unwrap()), Check::Ready, "ein anderer Typ stört nicht");
    }

    #[test]
    fn creating_has_no_undo() {
        let f = Fx::new();
        let (d, u) = change(&f, "tickets.type.create", json!({"project": pj::get_project(&f.c, f.project).unwrap().key, "name": "Spike"}));
        assert!(d.result["undo"].is_null());
        let mut u = u.expect("Anlegen steht trotzdem in der Liste");
        assert!(u.created && u.steps.is_empty());
        assert_eq!(check(&f.c, &u), Check::Created);
        let e = apply(&f.c, Lang::En, &mut u).unwrap_err();
        assert!(e.contains("by hand"), "{e}");
        assert!(!u.undone);
    }

    #[test]
    fn reads_and_no_ops_leave_no_entry() {
        let f = Fx::new();
        let key = pj::get_project(&f.c, f.project).unwrap().key;
        let (_, u) = change(&f, "tickets.schema.get", json!({"project": key}));
        assert!(u.is_none());
        // Workflow ist schon an: nichts geändert, kein Gegenbefehl, kein Eintrag.
        let (_, u) = change(&f, "tickets.workflow.enable", json!({"type": f.task}));
        assert!(u.is_none());
        assert!(record(&f.c, "x", &json!({"undo": 5}), "t").is_none());
    }

    #[test]
    fn link_type_and_status_scopes_are_checked() {
        let f = Fx::new();
        let lts = lt::list_link_types(&f.c).unwrap();
        let l = lts.iter().find(|l| !l.system).or(lts.first()).map(|l| l.id);
        let s = st::list_statuses(&f.c, f.project).unwrap()[0].id;
        let (_, us) = change(&f, "tickets.status.update", json!({"status": s, "name": "Renamed"}));
        let mut us = us.unwrap();
        assert!(matches!(us.after[0].0, Scope::Project(_)));
        apply(&f.c, Lang::En, &mut us).unwrap();
        if let Some(l) = l {
            let (_, ul) = change(&f, "tickets.link_type.update", json!({"link_type": l, "name_out": "feeds"}));
            if let Some(ul) = ul {
                assert_eq!(ul.after[0].0, Scope::LinkTypes);
                assert_eq!(check(&f.c, &ul), Check::Ready);
            }
        }
    }

    #[test]
    fn failing_step_rolls_everything_back() {
        let f = Fx::new();
        let t = f.task;
        let (_, u) = change(&f, "tickets.type.update", json!({"type": t, "name": "Changed"}));
        let mut u = u.unwrap();
        // Zweiter Schritt ist ungültig: der erste (gültige) darf nicht stehen bleiben.
        u.steps.push(Step { command: "tickets.type.update".into(), args: json!({"type": 999_999, "name": "x"}) });
        let e = apply(&f.c, Lang::En, &mut u);
        assert!(e.is_err());
        assert!(!u.undone);
        assert_eq!(type_name(&f, t).as_deref(), Some("Changed"));
    }

    /// #550: Befehle außerhalb des Ticket-Schemas (Todo-Liste, Kalender) bekommen keinen Eintrag, auch wenn sie `undo` liefern.
    #[test]
    fn only_ticket_schema_commands_get_an_entry() {
        let f = Fx::new();
        let undo = json!({"changed": true, "undo": [{"command": "todo.card.update", "args": {"card": 1, "title": "x"}}]});
        assert!(record(&f.c, "todo.card.update", &undo, "t").is_none());
        let undo = json!({"changed": true, "undo": [{"command": "calendar.clock.update", "args": {"clock": 1, "label": "x"}}]});
        assert!(record(&f.c, "calendar.clock.update", &undo, "t").is_none());
        let created = json!({"undo": null, "undo_note": "n"});
        assert!(record(&f.c, "calendar.clock.create", &created, "t").is_none());
        assert!(record(&f.c, "tickets.status.create", &created, "t").is_some_and(|u| u.created));
    }
}
