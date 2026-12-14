//! Struktur der Ticket-Projekte für Agenten (#554 Teil A, 3.12.0) über `run_app_command`: Versionen, Meilensteine,
//! Sprints, Boards, Dashboards, gespeicherte Filter und Arten der Arbeit (Registry: `crate::commands::tickets`).
//!
//! * Stufen wie beim Ticket-Schema (#527): Struktur ändern = **Verwalten** im Projekt (globale Dashboards in „Allgemein“);
//!   Inhalt (Tickets in Sprints verschieben, gespeicherte Filter) = **Steuern**; Listen/Lesen = **Lesen**.
//! * Kein Existenz-Orakel: Elemente, die über eine Kennung angesprochen werden und in einem für den Agenten unsichtbaren
//!   Projekt liegen (oder global sind, während „Allgemein“ aus ist), gibt es für ihn nicht – dieselbe `not_found`-Meldung
//!   wie bei einer unbekannten Kennung.
//! * Alles läuft über die Datenschicht (dieselben Prüfungen wie im Fenster). **Nie:** löschen (`*.delete` steht unter
//!   `commands::NEVER`), Werte verwerfen.
//! * Namen, Titel und Beschreibungen ohne Steuer- oder täuschende Zeichen (`commands::names::has_bad_char`; Beschreibungen,
//!   Ziele und Abfragen dürfen Zeilenumbrüche enthalten), Listen begrenzt.
//! * Jede Änderung liefert `undo` (Gegenbefehle) – Neu-Angelegtes `undo: null` mit `undo_note`; Starten/Abschließen eines
//!   Sprints `undo: null` mit `no_undo` (nicht umkehrbar wie im Fenster).

use super::sprints::sprint_err;
use super::*;
use crate::commands::Command;
use crate::mcp::McpLevel;
use crate::planning::projects::get_project;
use crate::planning::sprints::releases::{self as rel, NewRelease, Release, ReleaseKind, UpdateRelease};
use crate::planning::sprints::sprint::{self as spr, Leftover, NewSprint, Sprint, SprintState, UpdateSprint};
use crate::planning::sprints::{parse_date, project_calendar, SprintError};
use crate::planning::views::boards::{self as bd, Board, BoardConfig};
use crate::planning::views::dashboards::{self as dsh, Dashboard, Layout, TileKind};
use crate::planning::views::filters::{self as flt, SavedFilter};
use crate::planning::views::ViewError;
use crate::planning::work_kinds as wk;
use chrono::{Datelike, NaiveDate};

/// Höchstzahl Tickets je `add_tickets`/`remove_tickets`.
pub const MAX_TICKETS: usize = 100;
/// Höchstzahl Einträge in Reihenfolge-Listen.
const MAX_LIST: usize = 500;
/// Längste Beschreibung eines Boards (wie die Datenschicht) und Längenbegrenzung der Eingaben.
const MAX_DESC: usize = 2_000;

/// Ausführung je Befehl; `None` = kein Befehl dieser Datei.
pub(super) fn dispatch(ctx: &Ctx, cmd: &Command, v: &Value) -> Option<R> {
    let id = cmd.id;
    Some(match id {
        "tickets.version.create" | "tickets.milestone.create" => rel_create(ctx, cmd, v),
        "tickets.version.update" | "tickets.milestone.update" => rel_update(ctx, cmd, v),
        "tickets.version.release" | "tickets.milestone.reach" => rel_done(ctx, cmd, v, true),
        "tickets.version.reopen" | "tickets.milestone.reopen" => rel_done(ctx, cmd, v, false),
        "tickets.version.reorder" | "tickets.milestone.reorder" => rel_reorder(ctx, cmd, v),
        "tickets.sprint.create" => sprint_create(ctx, cmd, v),
        "tickets.sprint.update" => sprint_update(ctx, cmd, v),
        "tickets.sprint.start" => sprint_start(ctx, cmd, v),
        "tickets.sprint.complete" => sprint_complete(ctx, cmd, v),
        "tickets.sprint.add_tickets" => sprint_add(ctx, cmd, v),
        "tickets.sprint.remove_tickets" => sprint_remove(ctx, cmd, v),
        "tickets.board.list" => board_list(ctx, cmd, v),
        "tickets.board.get" => board_get(ctx, cmd, v),
        "tickets.board.create" => board_create(ctx, cmd, v),
        "tickets.board.update" => board_update(ctx, cmd, v),
        "tickets.board.reorder" => board_reorder(ctx, cmd, v),
        "tickets.dashboard.list" => dash_list(ctx, cmd, v),
        "tickets.dashboard.get" => dash_get(ctx, cmd, v),
        "tickets.dashboard.create" => dash_create(ctx, cmd, v),
        "tickets.dashboard.update" => dash_update(ctx, cmd, v),
        "tickets.dashboard.reorder" => dash_reorder(ctx, cmd, v),
        "tickets.filter.list" => filter_list(ctx, cmd, v),
        "tickets.filter.get" => filter_get(ctx, cmd, v),
        "tickets.filter.create" => filter_create(ctx, cmd, v),
        "tickets.filter.update" => filter_update(ctx, cmd, v),
        "tickets.work_kind.create" => kind_create(ctx, cmd, v),
        "tickets.work_kind.update" => kind_update(ctx, cmd, v),
        "tickets.work_kind.reorder" => kind_reorder(ctx, cmd, v),
        _ => return None,
    })
}

// ------------------------------------------------------------------ Hilfen

fn names(cmd: &Command) -> Vec<&'static str> {
    cmd.params.iter().map(|p| p.name).collect()
}

fn gate(have: McpLevel, need: McpLevel) -> Result<(), ToolError> {
    crate::access::gate(have, need).map_err(|e| ToolError { code: if e.0 == crate::access::LOCKED_CODE { crate::access::LOCKED_CODE } else { "forbidden" }, message: e.1, details: None })
}

fn sp<T>(ctx: &Ctx, r: Result<T, SprintError>) -> Result<T, ToolError> {
    r.map_err(|e| sprint_err(ctx.lang, e))
}

/// Fehler der Ansichts-Schicht (Boards, Dashboards, Filter) mit festem Code.
fn view_err(ctx: &Ctx, e: ViewError) -> ToolError {
    let code = match &e {
        ViewError::Plan(PlanError::NotFound) => "not_found",
        ViewError::Plan(PlanError::Db(_)) => "db_error",
        ViewError::Plan(PlanError::SystemProtected) => "forbidden",
        _ => "bad_args",
    };
    ToolError { code, message: e.message(ctx.lang), details: None }
}

fn vw<T>(ctx: &Ctx, r: Result<T, ViewError>) -> Result<T, ToolError> {
    r.map_err(|e| view_err(ctx, e))
}

/// Art eines über eine Kennung angesprochenen Elements (für die einheitliche `not_found`-Meldung).
#[derive(Clone, Copy)]
enum What {
    Version,
    Milestone,
    Sprint,
    Board,
    Dashboard,
    Filter,
    WorkKind,
}

/// `not_found` für eine Kennung – derselbe Wortlaut, ob es sie nicht gibt oder ob sie für den Agenten unsichtbar ist.
fn no_such(ctx: &Ctx, w: What, id: i64) -> ToolError {
    let (de, en, list) = match w {
        What::Version => ("Version", "version", "list_versions"),
        What::Milestone => ("Meilenstein", "milestone", "list_versions"),
        What::Sprint => ("Sprint", "sprint", "list_sprints"),
        What::Board => ("Board", "board", "tickets.board.list"),
        What::Dashboard => ("Dashboard", "dashboard", "tickets.dashboard.list"),
        What::Filter => ("Gespeicherten Filter", "saved filter", "tickets.filter.list"),
        What::WorkKind => ("Art der Arbeit", "kind of work", "get_project"),
    };
    ctx.err("not_found", format!("{de} {id} gibt es nicht (siehe {list})"), format!("There is no {en} {id} (see {list})"))
}

/// Stufe im Bereich eines Elements prüfen: Projekt (`Some`) oder „Allgemein“ (`None`, globale Dashboards/Filter).
/// Unsichtbar = `not_found` wie eine unbekannte Kennung.
fn need_at(ctx: &Ctx, project: Option<i64>, w: What, id: i64) -> Result<(), ToolError> {
    match project {
        Some(p) => {
            if ctx.view.is_some() && ctx.level_in(p) == McpLevel::Off {
                return Err(no_such(ctx, w, id));
            }
            ctx.check_project(p, ctx.need.get())
        }
        None => {
            let have = general(ctx);
            if have == McpLevel::Off {
                return Err(no_such(ctx, w, id));
            }
            gate(have, ctx.need.get())
        }
    }
}

/// Stufe in „Allgemein“ (ohne Sicht: alles).
fn general(ctx: &Ctx) -> McpLevel {
    ctx.view.map(|v| v.general).unwrap_or(McpLevel::Manage)
}

/// Bereich aus dem optionalen `project`: das Projekt (Stufe geprüft) oder global („Allgemein“, Stufe geprüft).
fn scope_arg(ctx: &Ctx, a: &Args) -> Result<Option<Project>, ToolError> {
    if a.get("project").is_some() {
        return Ok(Some(project_arg(ctx, a, "project")?));
    }
    gate(general(ctx), ctx.need.get())?;
    Ok(None)
}

fn req_int(a: &Args, k: &str) -> Result<i64, ToolError> {
    a.opt_int(k, 1, i64::MAX)?.ok_or_else(|| a.ctx.bad(format!("{k} fehlt"), format!("{k} is missing")))
}

fn int_list(a: &Args, k: &str) -> Result<Vec<i64>, ToolError> {
    let Some(v) = a.get(k) else { return Ok(Vec::new()) };
    let arr = v.as_array().ok_or_else(|| a.ctx.bad(format!("{k} muss eine Liste von Zahlen sein"), format!("{k} must be a list of integers")))?;
    if arr.len() > MAX_LIST {
        return Err(a.ctx.err("too_large", format!("{k}: höchstens {MAX_LIST} Einträge"), format!("{k}: at most {MAX_LIST} entries")));
    }
    arr.iter().map(|x| x.as_i64().ok_or_else(|| a.ctx.bad(format!("{k}: nur ganze Zahlen"), format!("{k}: integers only")))).collect()
}

fn from_json<T: serde::de::DeserializeOwned>(ctx: &Ctx, k: &str, v: &Value) -> Result<T, ToolError> {
    serde_json::from_value(v.clone()).map_err(|e| ctx.bad(format!("{k} ist ungültig: {e}"), format!("{k} is invalid: {e}")))
}

fn bad_chars(ctx: &Ctx, k: &str) -> ToolError {
    ctx.bad(format!("{k} enthält Steuer- oder unsichtbare Zeichen"), format!("{k} contains control or invisible characters"))
}

/// Ein Name/Titel (einzeilig) ohne Steuer- oder täuschende Zeichen.
fn check_name(ctx: &Ctx, k: &str, s: &str) -> Result<(), ToolError> {
    if crate::commands::names::has_bad_char(s) { Err(bad_chars(ctx, k)) } else { Ok(()) }
}

/// Ein mehrzeiliger Text (Beschreibung, Ziel, Abfrage): Zeilenumbrüche und Tabulatoren erlaubt, sonst wie [`check_name`].
fn check_text(ctx: &Ctx, k: &str, s: &str) -> Result<(), ToolError> {
    let flat: String = s.chars().filter(|c| !matches!(c, '\n' | '\r' | '\t')).collect();
    check_name(ctx, k, &flat)
}

fn opt_name(a: &Args, k: &str) -> Result<Option<String>, ToolError> {
    let s = a.opt_str(k, MAX_NAME_CHARS)?;
    if let Some(s) = &s {
        check_name(a.ctx, k, s)?;
    }
    Ok(s)
}

fn req_name(a: &Args, k: &str) -> Result<String, ToolError> {
    let s = a.req_str(k, MAX_NAME_CHARS)?;
    check_name(a.ctx, k, &s)?;
    Ok(s)
}

fn opt_text(a: &Args, k: &str, max: usize) -> Result<Option<String>, ToolError> {
    let s = a.opt_str(k, max)?;
    if let Some(s) = &s {
        check_text(a.ctx, k, s)?;
    }
    Ok(s)
}

/// Datum `JJJJ-MM-TT` (optional).
fn opt_date(a: &Args, k: &str) -> Result<Option<NaiveDate>, ToolError> {
    match a.opt_str(k, 32)? {
        None => Ok(None),
        Some(s) => parse_date(&s).map(Some).map_err(|_| a.ctx.bad(format!("{k}: Datum als JJJJ-MM-TT"), format!("{k}: date as YYYY-MM-DD"))),
    }
}

fn date_json(d: Option<NaiveDate>) -> Value {
    json!(d.map(|d| d.format("%Y-%m-%d").to_string()))
}

/// Zeitpunkt aus einem Import: `JJJJ-MM-TT` oder mit Uhrzeit, nicht in der Zukunft. Ergebnis im Format der Datenbank.
fn past_time(ctx: &Ctx, k: &str, s: &str) -> Result<String, ToolError> {
    let t = s.trim();
    let parsed = NaiveDate::parse_from_str(t, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .or_else(|| ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"].iter().find_map(|f| chrono::NaiveDateTime::parse_from_str(t, f).ok()));
    let Some(dt) = parsed.filter(|d| d.year() >= 1970) else {
        return Err(ctx.bad(format!("{k}: JJJJ-MM-TT oder JJJJ-MM-TTTHH:MM[:SS]"), format!("{k}: YYYY-MM-DD or YYYY-MM-DDTHH:MM[:SS]")));
    };
    if dt > ctx.now {
        return Err(ctx.bad(format!("{k} muss in der Vergangenheit liegen"), format!("{k} must lie in the past")));
    }
    Ok(dt.format("%Y-%m-%dT%H:%M:%S").to_string())
}

fn undo1(command: &str, args: Value) -> Value {
    json!([{"command": command, "args": args}])
}

fn created_note(ctx: &Ctx) -> String {
    ctx.tx("Neu angelegt: Rückgängig nur durch den Nutzer (Agenten löschen nichts).", "Newly created: only the user can undo it (agents never delete).")
}

fn project_key(ctx: &Ctx, id: i64) -> Option<String> {
    get_project(ctx.conn, id).ok().map(|p| p.key)
}

fn ordered_ids(ctx: &Ctx, sql: &str, owner: Option<i64>) -> Vec<i64> {
    let Ok(mut s) = ctx.conn.prepare(sql) else { return Vec::new() };
    let rows = match owner {
        Some(o) => s.query_map([o], |r| r.get::<_, i64>(0)).map(|rows| rows.filter_map(Result::ok).collect()),
        None => s.query_map([], |r| r.get::<_, i64>(0)).map(|rows| rows.filter_map(Result::ok).collect()),
    };
    rows.unwrap_or_default()
}

// ------------------------------------------------------------------ Versionen und Meilensteine

fn rel_kind(cmd: &Command) -> ReleaseKind {
    if cmd.id.starts_with("tickets.milestone.") { ReleaseKind::Milestone } else { ReleaseKind::Version }
}

/// Parameter-/Befehlswort der Art.
fn rel_word(kind: ReleaseKind) -> &'static str {
    match kind {
        ReleaseKind::Version => "version",
        ReleaseKind::Milestone => "milestone",
    }
}

fn rel_what(kind: ReleaseKind) -> What {
    match kind {
        ReleaseKind::Version => What::Version,
        ReleaseKind::Milestone => What::Milestone,
    }
}

fn get_rel(ctx: &Ctx, a: &Args, kind: ReleaseKind) -> Result<Release, ToolError> {
    let id = req_int(a, rel_word(kind))?;
    let r = match rel::get_release(ctx.conn, kind, id) {
        Err(e) if e.is_not_found() => return Err(no_such(ctx, rel_what(kind), id)),
        r => sp(ctx, r)?,
    };
    need_at(ctx, Some(r.project_id), rel_what(kind), id)?;
    Ok(r)
}

fn rel_json(ctx: &Ctx, r: &Release) -> Value {
    let done_key = match r.kind {
        ReleaseKind::Version => "released",
        ReleaseKind::Milestone => "reached",
    };
    let mut j = json!({
        "id": r.id,
        "project": project_key(ctx, r.project_id),
        "name": r.name,
        "description": r.description,
        "due": date_json(r.due_date),
        "done_at": r.done_at,
        "done_at_imported": r.done && rel::release_done_imported(ctx.conn, r.kind, r.id),
        "position": r.position,
    });
    j[done_key] = json!(r.done);
    j
}

fn rel_label(ctx: &Ctx, r: &Release) -> String {
    format!("{} {}", r.kind.label(ctx.lang), quoted(ctx, &r.name))
}

fn rel_create(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let kind = rel_kind(cmd);
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let n = NewRelease { project_id: p.id, name: req_name(&a, "name")?, description: opt_text(&a, "description", MAX_DESC)?.unwrap_or_default(), due_date: opt_date(&a, "due")? };
    let id = sp(ctx, rel::create_release(ctx.conn, kind, &n))?;
    let r = sp(ctx, rel::get_release(ctx.conn, kind, id))?;
    wrote(
        json!({rel_word(kind): rel_json(ctx, &r), "undo": Value::Null, "undo_note": created_note(ctx)}),
        ctx.tx(format!("{} in {} angelegt", rel_label(ctx, &r), p.key), format!("created {} in {}", rel_label(ctx, &r).to_lowercase(), p.key)),
        Some(p.key),
    )
}

fn rel_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let kind = rel_kind(cmd);
    let a = args(ctx, v, &names(cmd))?;
    let r = get_rel(ctx, &a, kind)?;
    let u = UpdateRelease {
        name: opt_name(&a, "name")?,
        description: opt_text(&a, "description", MAX_DESC)?,
        due_date: if a.has("due") { Some(opt_date(&a, "due")?) } else { None },
    };
    let mut old = Map::new();
    old.insert(rel_word(kind).into(), json!(r.id));
    if u.name.is_some() {
        old.insert("name".into(), json!(r.name));
    }
    if u.description.is_some() {
        old.insert("description".into(), json!(r.description));
    }
    if u.due_date.is_some() {
        old.insert("due".into(), date_json(r.due_date));
    }
    sp(ctx, rel::update_release(ctx.conn, kind, r.id, &u))?;
    let n = sp(ctx, rel::get_release(ctx.conn, kind, r.id))?;
    wrote(
        json!({rel_word(kind): rel_json(ctx, &n), "undo": undo1(cmd.id, Value::Object(old))}),
        ctx.tx(format!("{} geändert", rel_label(ctx, &n)), format!("changed {}", rel_label(ctx, &n).to_lowercase())),
        project_key(ctx, n.project_id),
    )
}

/// Erschienen/erreicht setzen (optional mit Zeitpunkt aus einem Import) oder wieder öffnen.
fn rel_done(ctx: &Ctx, cmd: &Command, v: &Value, done: bool) -> R {
    let kind = rel_kind(cmd);
    let a = args(ctx, v, &names(cmd))?;
    let r = get_rel(ctx, &a, kind)?;
    let (at_key, set_cmd, open_cmd) = match kind {
        ReleaseKind::Version => ("released_at", "tickets.version.release", "tickets.version.reopen"),
        ReleaseKind::Milestone => ("reached_at", "tickets.milestone.reach", "tickets.milestone.reopen"),
    };
    let at = match a.opt_str(at_key, 32)? {
        Some(s) if done => Some(past_time(ctx, at_key, &s)?),
        _ => None,
    };
    sp(ctx, rel::set_release_done_at(ctx.conn, kind, r.id, done, at.as_deref()))?;
    let n = sp(ctx, rel::get_release(ctx.conn, kind, r.id))?;
    let word = rel_word(kind);
    // Gegenbefehl: vorher offen → wieder öffnen; vorher fertig → mit dem alten Zeitpunkt (der dann als importiert gilt).
    let (undo, partial) = match (r.done, &r.done_at) {
        (false, _) if n.done => (undo1(open_cmd, json!({word: r.id})), false),
        (true, Some(old)) if n.done_at.as_ref() != Some(old) || !n.done => (undo1(set_cmd, json!({word: r.id, at_key: old})), true),
        _ => (json!([]), false),
    };
    let text = match (done, at.is_some()) {
        (true, true) => ctx.tx(format!("{}: {} (importiert)", rel_label(ctx, &n), kind.done_label(true, Lang::De)), format!("{}: {} (imported)", rel_label(ctx, &n), kind.done_label(true, Lang::En).to_lowercase())),
        _ => ctx.tx(format!("{}: {}", rel_label(ctx, &n), kind.done_label(n.done, Lang::De)), format!("{}: {}", rel_label(ctx, &n), kind.done_label(n.done, Lang::En).to_lowercase())),
    };
    wrote(
        json!({
            word: rel_json(ctx, &n),
            "undo": undo,
            "undo_partial": partial,
            "undo_note": if partial { Some(ctx.tx("Der alte Zeitpunkt kommt zurück, gilt danach aber als importiert.", "The old time comes back but counts as imported afterwards.")) } else { None },
        }),
        text,
        project_key(ctx, n.project_id),
    )
}

fn rel_reorder(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let kind = rel_kind(cmd);
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let list_key = match kind {
        ReleaseKind::Version => "versions",
        ReleaseKind::Milestone => "milestones",
    };
    let ids = int_list(&a, list_key)?;
    let before = ordered_ids(ctx, &format!("SELECT id FROM {list_key} WHERE project_id = ?1 ORDER BY position, id"), Some(p.id));
    sp(ctx, rel::reorder_releases(ctx.conn, kind, p.id, &ids))?;
    wrote(
        json!({list_key: ids, "undo": undo1(cmd.id, json!({"project": p.key, list_key: before}))}),
        ctx.tx(format!("Reihenfolge ({}) in {} geändert", kind.label(Lang::De), p.key), format!("reordered the {list_key} of {}", p.key)),
        Some(p.key),
    )
}

// ------------------------------------------------------------------ Sprints

fn get_sp(ctx: &Ctx, a: &Args) -> Result<Sprint, ToolError> {
    let id = req_int(a, "sprint")?;
    let s = match spr::get_sprint(ctx.conn, id) {
        Err(e) if e.is_not_found() => return Err(no_such(ctx, What::Sprint, id)),
        r => sp(ctx, r)?,
    };
    need_at(ctx, Some(s.project_id), What::Sprint, id)?;
    Ok(s)
}

fn sprint_json(ctx: &Ctx, s: &Sprint) -> Value {
    json!({
        "id": s.id,
        "project": project_key(ctx, s.project_id),
        "name": s.name,
        "goal": s.goal,
        "start": date_json(s.start_date),
        "end": date_json(s.end_date),
        "days": s.default_days,
        "state": s.state.as_str(),
        "started_at": s.started_at,
        "completed_at": s.completed_at,
    })
}

fn sprint_label(ctx: &Ctx, s: &Sprint) -> String {
    format!("Sprint {}", quoted(ctx, &s.name))
}

fn days_arg(a: &Args) -> Result<Option<u32>, ToolError> {
    Ok(a.opt_int("days", 0, 100_000)?.map(|d| d as u32))
}

fn sprint_create(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let n = NewSprint {
        project_id: p.id,
        name: req_name(&a, "name")?,
        goal: opt_text(&a, "goal", MAX_DESC)?.unwrap_or_default(),
        start: opt_date(&a, "start")?,
        end: opt_date(&a, "end")?,
        default_days: days_arg(&a)?,
    };
    let id = sp(ctx, spr::create_sprint(ctx.conn, &n, &project_calendar(ctx.conn, p.id)))?;
    let s = sp(ctx, spr::get_sprint(ctx.conn, id))?;
    wrote(
        json!({"sprint": sprint_json(ctx, &s), "undo": Value::Null, "undo_note": created_note(ctx)}),
        ctx.tx(format!("{} in {} angelegt", sprint_label(ctx, &s), p.key), format!("created {} in {}", sprint_label(ctx, &s).to_lowercase(), p.key)),
        Some(p.key),
    )
}

fn sprint_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let s = get_sp(ctx, &a)?;
    let u = UpdateSprint {
        name: opt_name(&a, "name")?,
        goal: opt_text(&a, "goal", MAX_DESC)?,
        start: if a.has("start") { Some(opt_date(&a, "start")?) } else { None },
        end: if a.has("end") { Some(opt_date(&a, "end")?) } else { None },
        default_days: days_arg(&a)?,
    };
    let mut old = Map::new();
    old.insert("sprint".into(), json!(s.id));
    if u.name.is_some() {
        old.insert("name".into(), json!(s.name));
    }
    if u.goal.is_some() {
        old.insert("goal".into(), json!(s.goal));
    }
    if u.start.is_some() {
        old.insert("start".into(), date_json(s.start_date));
    }
    if u.end.is_some() {
        old.insert("end".into(), date_json(s.end_date));
    }
    if u.default_days.is_some() {
        old.insert("days".into(), json!(s.default_days));
    }
    sp(ctx, spr::update_sprint(ctx.conn, s.id, &u))?;
    let n = sp(ctx, spr::get_sprint(ctx.conn, s.id))?;
    wrote(
        json!({"sprint": sprint_json(ctx, &n), "undo": undo1(cmd.id, Value::Object(old))}),
        ctx.tx(format!("{} geändert", sprint_label(ctx, &n)), format!("changed {}", sprint_label(ctx, &n).to_lowercase())),
        project_key(ctx, n.project_id),
    )
}

fn no_undo(ctx: &Ctx) -> String {
    ctx.tx("Starten und Abschließen lassen sich nicht rückgängig machen (wie im Fenster).", "Starting and completing cannot be undone (as in the window).")
}

fn sprint_start(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let s = get_sp(ctx, &a)?;
    let n = sp(ctx, spr::start_sprint(ctx.conn, s.id, &project_calendar(ctx.conn, s.project_id)))?;
    wrote(
        json!({"sprint": sprint_json(ctx, &n), "undo": Value::Null, "no_undo": no_undo(ctx)}),
        ctx.tx(format!("{} gestartet", sprint_label(ctx, &n)), format!("started {}", sprint_label(ctx, &n).to_lowercase())),
        project_key(ctx, n.project_id),
    )
}

/// Ziel der offenen Tickets: `backlog`, `next` (geplanter Sprint mit dem frühesten Start, wie die Vorgabe im Fenster) oder
/// eine Sprint-Kennung.
fn leftover_arg(ctx: &Ctx, a: &Args, s: &Sprint) -> Result<Leftover, ToolError> {
    match a.get("move_open_to") {
        Some(Value::String(t)) if t.trim().eq_ignore_ascii_case("backlog") => Ok(Leftover::ToBacklog),
        Some(Value::String(t)) if t.trim().eq_ignore_ascii_case("next") => {
            let planned: Vec<Sprint> = sp(ctx, spr::list_sprints(ctx.conn, s.project_id))?.into_iter().filter(|x| x.state == SprintState::Planned && x.id != s.id).collect();
            planned.iter().min_by_key(|x| (x.start_date.is_none(), x.start_date, x.id)).map(|x| Leftover::ToSprint(x.id)).ok_or_else(|| {
                ctx.bad("Es gibt keinen geplanten Sprint – move_open_to \"backlog\" oder erst einen Sprint anlegen", "There is no planned sprint – use move_open_to \"backlog\" or create a sprint first")
            })
        }
        Some(Value::Number(n)) if n.as_i64().is_some_and(|i| i > 0) => {
            let id = n.as_i64().unwrap_or(0);
            match spr::get_sprint(ctx.conn, id) {
                Ok(t) if t.project_id == s.project_id => Ok(Leftover::ToSprint(t.id)),
                // Fremdes Projekt oder unbekannt: dieselbe Meldung (kein Orakel)
                _ => Err(no_such(ctx, What::Sprint, id)),
            }
        }
        _ => Err(ctx.bad("move_open_to: \"backlog\", \"next\" oder eine Sprint-Kennung", "move_open_to: \"backlog\", \"next\" or a sprint id")),
    }
}

/// Schlüssel der Tickets, die der Agent sieht (private fehlen), und die Zahl der übrigen.
fn visible_keys(ctx: &Ctx, ids: &[i64]) -> (Vec<String>, usize) {
    let mut keys = Vec::new();
    let mut hidden = 0;
    for id in ids {
        match get_ticket(ctx.conn, *id) {
            Ok(t) if ctx.ticket_visible(&t) => keys.push(t.key()),
            _ => hidden += 1,
        }
    }
    (keys, hidden)
}

fn sprint_complete(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let s = get_sp(ctx, &a)?;
    let leftover = leftover_arg(ctx, &a, &s)?;
    let res = sp(ctx, spr::complete_sprint(ctx.conn, s.id, leftover))?;
    let (done, done_hidden) = visible_keys(ctx, &res.done);
    let (open, open_hidden) = visible_keys(ctx, &res.leftover);
    let to = match leftover {
        Leftover::ToBacklog => json!("backlog"),
        Leftover::ToSprint(id) => json!(id),
    };
    wrote(
        json!({
            "sprint": sprint_json(ctx, &res.sprint),
            "done": done,
            "open": open,
            "open_moved_to": to,
            // Private Tickets nennt die Antwort nicht (#386), sie zählen nur.
            "other_tickets": done_hidden + open_hidden,
            "undo": Value::Null,
            "no_undo": no_undo(ctx),
        }),
        ctx.tx(format!("{} abgeschlossen ({} erledigt, {} offen)", sprint_label(ctx, &res.sprint), res.done.len(), res.leftover.len()), format!("completed {} ({} done, {} open)", sprint_label(ctx, &res.sprint).to_lowercase(), res.done.len(), res.leftover.len())),
        project_key(ctx, res.sprint.project_id),
    )
}

/// Tickets aus `tickets` (Liste von Schlüsseln, höchstens [`MAX_TICKETS`]) mit Stufe Steuern im Projekt.
fn tickets_arg(ctx: &Ctx, a: &Args) -> Result<Vec<Ticket>, ToolError> {
    let keys = match a.get("tickets") {
        Some(Value::Array(list)) => list,
        _ => return Err(ctx.bad("tickets: Liste von Ticket-Schlüsseln", "tickets: a list of ticket keys")),
    };
    if keys.is_empty() {
        return Err(ctx.bad("tickets ist leer", "tickets is empty"));
    }
    if keys.len() > MAX_TICKETS {
        return Err(ctx.err("too_large", format!("tickets: höchstens {MAX_TICKETS} je Aufruf"), format!("tickets: at most {MAX_TICKETS} per call")));
    }
    let mut out: Vec<Ticket> = Vec::new();
    for k in keys {
        let Some(key) = k.as_str().filter(|s| s.chars().count() <= 64) else {
            return Err(ctx.bad("tickets: nur Ticket-Schlüssel (Texte)", "tickets: ticket keys (strings) only"));
        };
        let t = ticket_by_key_need(ctx, key.trim(), McpLevel::Control)?;
        if !out.iter().any(|x| x.id == t.id) {
            out.push(t);
        }
    }
    Ok(out)
}

/// Gegenbefehle für Zugehörigkeiten: je früherem offenen Sprint zurück dorthin, ohne Sprint zurück ins Backlog.
fn membership_undo(prev: &[(String, Option<i64>)]) -> Value {
    let mut groups: Vec<(Option<i64>, Vec<String>)> = Vec::new();
    for (key, s) in prev {
        match groups.iter_mut().find(|(g, _)| g == s) {
            Some((_, keys)) => keys.push(key.clone()),
            None => groups.push((*s, vec![key.clone()])),
        }
    }
    Value::Array(
        groups
            .into_iter()
            .map(|(s, keys)| match s {
                Some(id) => json!({"command": "tickets.sprint.add_tickets", "args": {"sprint": id, "tickets": keys}}),
                None => json!({"command": "tickets.sprint.remove_tickets", "args": {"tickets": keys}}),
            })
            .collect(),
    )
}

fn membership_note(ctx: &Ctx) -> String {
    ctx.tx(
        "Rückgängig verschiebt die Tickets zurück; in einem aktiven Sprint zählt das als Umfangsänderung (Burndown, Bericht).",
        "Undo moves the tickets back; in an active sprint that counts as a scope change (burndown, report).",
    )
}

fn sprint_add(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let s = get_sp(ctx, &a)?;
    let tickets = tickets_arg(ctx, &a)?;
    let prev: Vec<(String, Option<i64>)> = tickets.iter().map(|t| (t.key(), spr::sprint_of(ctx.conn, t.id))).collect();
    let ids: Vec<i64> = tickets.iter().map(|t| t.id).collect();
    let moved = sp(ctx, spr::move_tickets_to_sprint(ctx.conn, s.id, &ids))?;
    let changed: Vec<(String, Option<i64>)> = prev.into_iter().filter(|(_, p)| *p != Some(s.id)).collect();
    wrote(
        json!({
            "sprint": s.id,
            "moved": moved,
            "tickets": tickets.iter().map(|t| t.key()).collect::<Vec<_>>(),
            "undo": membership_undo(&changed),
            "undo_partial": true,
            "undo_note": membership_note(ctx),
        }),
        ctx.tx(format!("{moved} Ticket(s) in {} verschoben", sprint_label(ctx, &s)), format!("moved {moved} ticket(s) into {}", sprint_label(ctx, &s).to_lowercase())),
        tickets.first().map(|t| t.key()),
    )
}

fn sprint_remove(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let tickets = tickets_arg(ctx, &a)?;
    let prev: Vec<(String, Option<i64>)> = tickets.iter().map(|t| (t.key(), spr::sprint_of(ctx.conn, t.id))).collect();
    let ids: Vec<i64> = tickets.iter().map(|t| t.id).collect();
    let moved = sp(ctx, spr::move_tickets_to_backlog(ctx.conn, &ids))?;
    let changed: Vec<(String, Option<i64>)> = prev.into_iter().filter(|(_, p)| p.is_some()).collect();
    wrote(
        json!({
            "moved": moved,
            "tickets": tickets.iter().map(|t| t.key()).collect::<Vec<_>>(),
            "undo": membership_undo(&changed),
            "undo_partial": true,
            "undo_note": membership_note(ctx),
        }),
        ctx.tx(format!("{moved} Ticket(s) ins Backlog verschoben"), format!("moved {moved} ticket(s) to the backlog")),
        tickets.first().map(|t| t.key()),
    )
}

// ------------------------------------------------------------------ Boards

fn get_bd(ctx: &Ctx, a: &Args) -> Result<Board, ToolError> {
    let id = req_int(a, "board")?;
    let b = match bd::get_board(ctx.conn, id) {
        Err(ViewError::Plan(PlanError::NotFound)) => return Err(no_such(ctx, What::Board, id)),
        r => vw(ctx, r)?,
    };
    need_at(ctx, Some(b.project_id), What::Board, id)?;
    Ok(b)
}

fn board_json(ctx: &Ctx, b: &Board) -> Value {
    json!({
        "id": b.id,
        "project": project_key(ctx, b.project_id),
        "name": b.name,
        "description": b.description,
        "position": b.position,
        "config": serde_json::to_value(&b.config).unwrap_or(Value::Null),
    })
}

/// Konfiguration eines Boards vom Agenten: Titel ohne täuschende Zeichen, der Quell-Filter muss für ihn sichtbar sein.
fn config_arg(ctx: &Ctx, a: &Args) -> Result<Option<BoardConfig>, ToolError> {
    let Some(v) = a.get("config") else { return Ok(None) };
    let cfg: BoardConfig = from_json(ctx, "config", v)?;
    for c in &cfg.columns {
        check_name(ctx, "config.columns.title", &c.title)?;
    }
    if let Some(f) = cfg.source_filter_id {
        let saved = flt::get_filter(ctx.conn, f).map_err(|_| no_such(ctx, What::Filter, f))?;
        let prev = ctx.need.replace(McpLevel::Read);
        let r = need_at(ctx, saved.project_id, What::Filter, f);
        ctx.need.set(prev);
        r?;
    }
    Ok(Some(cfg))
}

fn board_list(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let list = vw(ctx, bd::list_boards(ctx.conn, p.id))?;
    read(json!({"project": p.key, "boards": list.iter().map(|b| board_json(ctx, b)).collect::<Vec<_>>(), "note": untrusted(ctx.lang)}))
}

fn board_get(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let b = get_bd(ctx, &a)?;
    read(json!({"board": board_json(ctx, &b), "note": untrusted(ctx.lang)}))
}

fn board_create(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let name = req_name(&a, "name")?;
    let description = opt_text(&a, "description", MAX_DESC)?.unwrap_or_default();
    let config = match config_arg(ctx, &a)? {
        Some(c) => c,
        None => vw(ctx, bd::default_board_for(ctx.conn, p.id, ctx.lang))?.config,
    };
    let id = vw(ctx, bd::create_board(ctx.conn, &bd::NewBoard { project_id: p.id, name, description, config }))?;
    let b = vw(ctx, bd::get_board(ctx.conn, id))?;
    wrote(
        json!({"board": board_json(ctx, &b), "undo": Value::Null, "undo_note": created_note(ctx)}),
        ctx.tx(format!("Board {} in {} angelegt", quoted(ctx, &b.name), p.key), format!("created board {} in {}", quoted(ctx, &b.name), p.key)),
        Some(p.key),
    )
}

fn board_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let b = get_bd(ctx, &a)?;
    let u = bd::UpdateBoard { name: opt_name(&a, "name")?, description: opt_text(&a, "description", MAX_DESC)?, config: config_arg(ctx, &a)? };
    let mut old = Map::new();
    old.insert("board".into(), json!(b.id));
    if u.name.is_some() {
        old.insert("name".into(), json!(b.name));
    }
    if u.description.is_some() {
        old.insert("description".into(), json!(b.description));
    }
    if u.config.is_some() {
        old.insert("config".into(), serde_json::to_value(&b.config).unwrap_or(Value::Null));
    }
    vw(ctx, bd::update_board(ctx.conn, b.id, &u))?;
    let n = vw(ctx, bd::get_board(ctx.conn, b.id))?;
    wrote(
        json!({"board": board_json(ctx, &n), "undo": undo1(cmd.id, Value::Object(old))}),
        ctx.tx(format!("Board {} geändert", quoted(ctx, &n.name)), format!("changed board {}", quoted(ctx, &n.name))),
        project_key(ctx, n.project_id),
    )
}

fn board_reorder(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let ids = int_list(&a, "boards")?;
    let before = ordered_ids(ctx, "SELECT id FROM boards WHERE project_id = ?1 ORDER BY position, id", Some(p.id));
    vw(ctx, bd::reorder_boards(ctx.conn, p.id, &ids))?;
    wrote(
        json!({"boards": ids, "undo": undo1(cmd.id, json!({"project": p.key, "boards": before}))}),
        ctx.tx(format!("Reihenfolge der Boards in {} geändert", p.key), format!("reordered the boards of {}", p.key)),
        Some(p.key),
    )
}

// ------------------------------------------------------------------ Dashboards

fn tile_project(k: &TileKind<i64>) -> Option<i64> {
    match k {
        TileKind::Sprint { project_id } | TileKind::Burndown { project_id } | TileKind::TimeTracking { project_id, .. } => *project_id,
        _ => None,
    }
}

fn get_dash(ctx: &Ctx, a: &Args) -> Result<Dashboard, ToolError> {
    let id = req_int(a, "dashboard")?;
    let d = match dsh::get_dashboard(ctx.conn, id) {
        Err(ViewError::Plan(PlanError::NotFound)) => return Err(no_such(ctx, What::Dashboard, id)),
        r => vw(ctx, r)?,
    };
    need_at(ctx, d.project_id, What::Dashboard, id)?;
    Ok(d)
}

/// Hat das Layout Kacheln mit einem Projekt, das der Agent nicht sieht?
fn hidden_tiles(ctx: &Ctx, l: &Layout) -> bool {
    ctx.view.is_some() && l.tiles.iter().filter_map(|t| tile_project(&t.kind)).any(|p| !ctx.project_visible(p))
}

fn dash_json(ctx: &Ctx, d: &Dashboard) -> Value {
    // Projekte, die der Agent nicht sieht, nennt die Antwort nicht (die Kachel zeigt dann `project_id: null`).
    let mut layout = d.layout.clone();
    let hidden = hidden_tiles(ctx, &layout);
    if hidden {
        for t in &mut layout.tiles {
            if let TileKind::Sprint { project_id } | TileKind::Burndown { project_id } | TileKind::TimeTracking { project_id, .. } = &mut t.kind {
                if project_id.is_some_and(|p| !ctx.project_visible(p)) {
                    *project_id = None;
                }
            }
        }
    }
    json!({
        "id": d.id,
        "name": d.name,
        "scope": d.scope.as_str(),
        "project": d.project_id.and_then(|p| project_key(ctx, p)),
        "position": d.position,
        "default": d.is_default,
        "layout": serde_json::to_value(&layout).unwrap_or(Value::Null),
        "layout_editable": !hidden,
    })
}

/// Layout vom Agenten: Titel ohne täuschende Zeichen, Kachel-Projekte müssen für ihn sichtbar sein (sonst dieselbe Meldung
/// wie bei einem unbekannten Projekt – kein Orakel).
fn layout_arg(ctx: &Ctx, a: &Args) -> Result<Option<Layout>, ToolError> {
    let Some(v) = a.get("layout") else { return Ok(None) };
    let l: Layout = from_json(ctx, "layout", v)?;
    for t in &l.tiles {
        if let TileKind::Search { title, columns, jql } = &t.kind {
            check_name(ctx, "layout.tiles.title", title)?;
            check_text(ctx, "layout.tiles.jql", jql)?;
            for c in columns {
                check_name(ctx, "layout.tiles.columns", c)?;
            }
        }
        if let TileKind::Counts { jql, .. } = &t.kind {
            check_text(ctx, "layout.tiles.jql", jql)?;
        }
        if let Some(p) = tile_project(&t.kind) {
            if ctx.view.is_some() && !ctx.project_visible(p) {
                return Err(view_err(ctx, ViewError::TileProject { tile: t.id }));
            }
        }
    }
    Ok(Some(l))
}

fn dash_list(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let scope = scope_arg(ctx, &a)?;
    let list = vw(ctx, dsh::list_dashboards(ctx.conn, scope.as_ref().map(|p| p.id)))?;
    read(json!({"project": scope.map(|p| p.key), "dashboards": list.iter().map(|d| dash_json(ctx, d)).collect::<Vec<_>>(), "note": untrusted(ctx.lang)}))
}

fn dash_get(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let d = get_dash(ctx, &a)?;
    read(json!({"dashboard": dash_json(ctx, &d), "note": untrusted(ctx.lang)}))
}

fn dash_where(ctx: &Ctx, d: &Dashboard) -> Option<String> {
    d.project_id.and_then(|p| project_key(ctx, p))
}

fn dash_create(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let scope = scope_arg(ctx, &a)?;
    let name = req_name(&a, "name")?;
    let layout = layout_arg(ctx, &a)?;
    let id = vw(ctx, dsh::create_dashboard(ctx.conn, &dsh::NewDashboard { name, project_id: scope.as_ref().map(|p| p.id), layout }))?;
    let d = vw(ctx, dsh::get_dashboard(ctx.conn, id))?;
    let place = scope.as_ref().map(|p| p.key.clone());
    wrote(
        json!({"dashboard": dash_json(ctx, &d), "undo": Value::Null, "undo_note": created_note(ctx)}),
        match &place {
            Some(k) => ctx.tx(format!("Dashboard {} in {k} angelegt", quoted(ctx, &d.name)), format!("created dashboard {} in {k}", quoted(ctx, &d.name))),
            None => ctx.tx(format!("Globales Dashboard {} angelegt", quoted(ctx, &d.name)), format!("created global dashboard {}", quoted(ctx, &d.name))),
        },
        place,
    )
}

fn dash_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let d = get_dash(ctx, &a)?;
    let layout = layout_arg(ctx, &a)?;
    if layout.is_some() && hidden_tiles(ctx, &d.layout) {
        return Err(ctx.err(
            "forbidden",
            "Das Dashboard hat Kacheln von Projekten, die du nicht siehst – sein Layout ändert nur der Nutzer.",
            "The dashboard has tiles of projects you cannot see – only the user changes its layout.",
        ));
    }
    let u = dsh::UpdateDashboard { name: opt_name(&a, "name")?, layout };
    let mut old = Map::new();
    old.insert("dashboard".into(), json!(d.id));
    if u.name.is_some() {
        old.insert("name".into(), json!(d.name));
    }
    if u.layout.is_some() {
        old.insert("layout".into(), serde_json::to_value(&d.layout).unwrap_or(Value::Null));
    }
    vw(ctx, dsh::update_dashboard(ctx.conn, d.id, &u))?;
    let n = vw(ctx, dsh::get_dashboard(ctx.conn, d.id))?;
    wrote(
        json!({"dashboard": dash_json(ctx, &n), "undo": undo1(cmd.id, Value::Object(old))}),
        ctx.tx(format!("Dashboard {} geändert", quoted(ctx, &n.name)), format!("changed dashboard {}", quoted(ctx, &n.name))),
        dash_where(ctx, &n),
    )
}

fn dash_reorder(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let scope = scope_arg(ctx, &a)?;
    let ids = int_list(&a, "dashboards")?;
    let pid = scope.as_ref().map(|p| p.id);
    let before = match pid {
        Some(p) => ordered_ids(ctx, "SELECT id FROM dashboards WHERE project_id = ?1 ORDER BY position, id", Some(p)),
        None => ordered_ids(ctx, "SELECT id FROM dashboards WHERE project_id IS NULL ORDER BY position, id", None),
    };
    vw(ctx, dsh::reorder_dashboards(ctx.conn, pid, &ids))?;
    let mut undo_args = json!({"dashboards": before});
    if let Some(p) = &scope {
        undo_args["project"] = json!(p.key);
    }
    let place = scope.map(|p| p.key);
    wrote(
        json!({"dashboards": ids, "undo": undo1(cmd.id, undo_args)}),
        match &place {
            Some(k) => ctx.tx(format!("Reihenfolge der Dashboards in {k} geändert"), format!("reordered the dashboards of {k}")),
            None => ctx.tx("Reihenfolge der globalen Dashboards geändert", "reordered the global dashboards"),
        },
        place,
    )
}

// ------------------------------------------------------------------ Gespeicherte Filter

fn get_flt(ctx: &Ctx, a: &Args) -> Result<SavedFilter, ToolError> {
    let id = req_int(a, "filter")?;
    let f = match flt::get_filter(ctx.conn, id) {
        Err(ViewError::Plan(PlanError::NotFound)) => return Err(no_such(ctx, What::Filter, id)),
        r => vw(ctx, r)?,
    };
    need_at(ctx, f.project_id, What::Filter, id)?;
    Ok(f)
}

pub(super) fn filter_json(ctx: &Ctx, f: &SavedFilter) -> Value {
    json!({"id": f.id, "name": f.name, "jql": f.jql, "project": f.project_id.and_then(|p| project_key(ctx, p)), "scope": if f.project_id.is_some() { "project" } else { "global" }, "position": f.position})
}

/// Prüft die Abfrage wie `search_tickets` (Sicht des Agenten: nur Namen erreichbarer Projekte).
fn check_jql(ctx: &Ctx, project: Option<i64>, jql: &str) -> Result<(), ToolError> {
    check_text(ctx, "jql", jql)?;
    let scope = match project {
        Some(p) => crate::planning::search::Scope::Project(p),
        None => crate::planning::search::Scope::All,
    };
    let mut sctx = crate::planning::search::Ctx::new(&ctx.now.format("%Y-%m-%d").to_string(), ctx.lang);
    if let Some(view) = ctx.view {
        sctx = sctx.for_agent(view.project_ids());
    }
    crate::planning::search::prepare(ctx.conn, &sctx, scope, jql).map(|_| ()).map_err(|e| super::query::search_err(ctx.lang, e))
}

fn filter_list(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = if a.get("project").is_some() { Some(project_arg(ctx, &a, "project")?) } else { None };
    let mut list: Vec<SavedFilter> = match &p {
        Some(p) => vw(ctx, flt::list_filters(ctx.conn, Some(p.id)))?,
        None => Vec::new(),
    };
    // Globale Filter nur mit „Allgemein“ ab Lesen (ohne Projekt: sonst die übliche Ablehnung).
    if p.is_none() {
        gate(general(ctx), McpLevel::Read)?;
    }
    if general(ctx) >= McpLevel::Read {
        list.extend(vw(ctx, flt::list_filters(ctx.conn, None))?);
    }
    read(json!({"project": p.map(|p| p.key), "filters": list.iter().map(|f| filter_json(ctx, f)).collect::<Vec<_>>(), "note": untrusted(ctx.lang)}))
}

fn filter_get(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let f = get_flt(ctx, &a)?;
    read(json!({"filter": filter_json(ctx, &f), "note": untrusted(ctx.lang)}))
}

fn filter_create(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let scope = scope_arg(ctx, &a)?;
    let name = req_name(&a, "name")?;
    let jql = a.req_str("jql", crate::planning::search::MAX_QUERY_CHARS)?;
    let pid = scope.as_ref().map(|p| p.id);
    check_jql(ctx, pid, &jql)?;
    let id = vw(ctx, flt::create_filter(ctx.conn, &flt::NewFilter { project_id: pid, name, jql }))?;
    let f = vw(ctx, flt::get_filter(ctx.conn, id))?;
    let place = scope.map(|p| p.key);
    wrote(
        json!({"filter": filter_json(ctx, &f), "undo": Value::Null, "undo_note": created_note(ctx)}),
        match &place {
            Some(k) => ctx.tx(format!("Filter {} in {k} gespeichert", quoted(ctx, &f.name)), format!("saved filter {} in {k}", quoted(ctx, &f.name))),
            None => ctx.tx(format!("Globalen Filter {} gespeichert", quoted(ctx, &f.name)), format!("saved global filter {}", quoted(ctx, &f.name))),
        },
        place,
    )
}

fn filter_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let f = get_flt(ctx, &a)?;
    let jql = a.opt_str("jql", crate::planning::search::MAX_QUERY_CHARS)?;
    if let Some(q) = &jql {
        check_jql(ctx, f.project_id, q)?;
    }
    let u = flt::UpdateFilter { name: opt_name(&a, "name")?, jql };
    let mut old = Map::new();
    old.insert("filter".into(), json!(f.id));
    if u.name.is_some() {
        old.insert("name".into(), json!(f.name));
    }
    if u.jql.is_some() {
        old.insert("jql".into(), json!(f.jql));
    }
    vw(ctx, flt::update_filter(ctx.conn, f.id, &u))?;
    let n = vw(ctx, flt::get_filter(ctx.conn, f.id))?;
    wrote(
        json!({"filter": filter_json(ctx, &n), "undo": undo1(cmd.id, Value::Object(old))}),
        ctx.tx(format!("Filter {} geändert", quoted(ctx, &n.name)), format!("changed filter {}", quoted(ctx, &n.name))),
        n.project_id.and_then(|p| project_key(ctx, p)),
    )
}

// ------------------------------------------------------------------ Arten der Arbeit

fn kind_create(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let name = req_name(&a, "name")?;
    let id = pl(ctx, wk::create_work_kind(ctx.conn, p.id, None, Some(&name)))?;
    let k = pl(ctx, wk::get_work_kind(ctx.conn, id))?;
    wrote(
        json!({"work_kind": {"id": k.id, "name": k.display(ctx.lang), "position": k.position}, "undo": Value::Null, "undo_note": created_note(ctx)}),
        ctx.tx(format!("Art der Arbeit {} in {} angelegt", quoted(ctx, &k.display(ctx.lang)), p.key), format!("created kind of work {} in {}", quoted(ctx, &k.display(ctx.lang)), p.key)),
        Some(p.key),
    )
}

fn kind_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let id = req_int(&a, "work_kind")?;
    let k = match wk::get_work_kind(ctx.conn, id) {
        Err(PlanError::NotFound) => return Err(no_such(ctx, What::WorkKind, id)),
        r => pl(ctx, r)?,
    };
    need_at(ctx, Some(k.project_id), What::WorkKind, id)?;
    // Leerer Name: zurück zum eingebauten Namen (nur Einträge der Standardliste; sonst Fehler der Datenschicht).
    let name = a.opt_str("name", MAX_NAME_CHARS)?.unwrap_or_default();
    check_name(ctx, "name", &name)?;
    pl(ctx, wk::rename_work_kind(ctx.conn, k.id, &name))?;
    let n = pl(ctx, wk::get_work_kind(ctx.conn, k.id))?;
    wrote(
        json!({"work_kind": {"id": n.id, "name": n.display(ctx.lang), "position": n.position}, "undo": undo1(cmd.id, json!({"work_kind": k.id, "name": k.name.clone().unwrap_or_default()}))}),
        ctx.tx(format!("Art der Arbeit {} geändert", quoted(ctx, &n.display(ctx.lang))), format!("changed kind of work {}", quoted(ctx, &n.display(ctx.lang)))),
        project_key(ctx, n.project_id),
    )
}

fn kind_reorder(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let ids = int_list(&a, "work_kinds")?;
    let before = ordered_ids(ctx, "SELECT id FROM work_kinds WHERE project_id = ?1 ORDER BY position, id", Some(p.id));
    pl(ctx, wk::reorder_work_kinds(ctx.conn, p.id, &ids))?;
    wrote(
        json!({"work_kinds": ids, "undo": undo1(cmd.id, json!({"project": p.key, "work_kinds": before}))}),
        ctx.tx(format!("Reihenfolge der Arten der Arbeit in {} geändert", p.key), format!("reordered the kinds of work of {}", p.key)),
        Some(p.key),
    )
}

// ------------------------------------------------------------------ search_tickets {filter}

/// Gespeicherter Filter für `search_tickets {filter}`: Kennung oder Name. Mit `project` die Filter des Projekts und die
/// globalen, ohne nur die globalen. Unsichtbare (gesperrtes Projekt, „Allgemein“ aus) und unbekannte: `not_found`.
pub(super) fn filter_arg(ctx: &Ctx, project: Option<&Project>, v: &Value) -> Result<SavedFilter, ToolError> {
    let by_id = |id: i64| -> Result<SavedFilter, ToolError> {
        let f = flt::get_filter(ctx.conn, id).map_err(|_| no_such(ctx, What::Filter, id))?;
        if project.is_some_and(|p| f.project_id.is_some_and(|fp| fp != p.id)) {
            return Err(no_such(ctx, What::Filter, id));
        }
        need_at(ctx, f.project_id, What::Filter, id)?;
        Ok(f)
    };
    match v {
        Value::Number(n) => by_id(n.as_i64().filter(|i| *i > 0).ok_or_else(|| ctx.bad("filter: Kennung oder Name", "filter: id or name"))?),
        Value::String(s) => {
            let name = s.trim();
            if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
                return Err(ctx.bad("filter: Kennung oder Name", "filter: id or name"));
            }
            let mut list: Vec<SavedFilter> = match project {
                Some(p) => vw(ctx, flt::list_filters(ctx.conn, Some(p.id)))?,
                None => Vec::new(),
            };
            if general(ctx) >= McpLevel::Read {
                list.extend(vw(ctx, flt::list_filters(ctx.conn, None))?);
            }
            let want = name.to_lowercase();
            if let Some(f) = list.iter().find(|f| f.name.to_lowercase() == want) {
                return Ok(f.clone());
            }
            match name.parse::<i64>() {
                Ok(id) => by_id(id),
                Err(_) => Err(not_found_in(ctx, "Den gespeicherten Filter", "saved filter", name, list.iter().map(|f| f.name.clone()).collect())),
            }
        }
        _ => Err(ctx.bad("filter: Kennung oder Name", "filter: id or name")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{AccessMap, AgentAccess, AgentView, AreaLevel, Caller, TicketAccess};
    use crate::planning::tickets::fixture::Fx;

    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 12).unwrap().and_hms_opt(12, 0, 0).unwrap()
    }

    fn with<'a>(f: &'a Fx, view: Option<&'a AgentView>) -> Ctx<'a> {
        Ctx { conn: &f.c, lang: Lang::En, source: Source::agent("Builder"), now: now(), view, need: Default::default() }
    }

    /// PAN (über Seitenleisten-Projekt 1 auf `pan`), SEC gesperrt, „Allgemein“ auf `general`.
    fn view(f: &Fx, sec: i64, pan: AreaLevel, general: AreaLevel) -> AgentView {
        let mut m = AccessMap { global: McpLevel::Manage, general: AgentAccess { level: general, for_all: true }, ..Default::default() };
        m.projects.insert(1, AgentAccess { level: pan, for_all: false });
        m.tickets.insert(f.project, TicketAccess { link: Some(1), own: AgentAccess::LOCKED, system: false });
        m.tickets.insert(sec, TicketAccess { link: None, own: AgentAccess::LOCKED, system: false });
        m.view(Caller::Home(1), true, false)
    }

    /// PAN und SEC mit Sprints und Versionen.
    fn setup() -> (Fx, i64) {
        let f = Fx::new();
        let sec = f.other_project("SEC");
        f.c.execute("UPDATE projects SET use_sprints = 1, use_versions = 1", []).unwrap();
        (f, sec)
    }

    fn run(ctx: &Ctx, command: &str, args: Value) -> R {
        super::super::schema_cmds::run_app_command(ctx, &json!({"command": command, "args": args}), true)
    }

    fn ok(ctx: &Ctx, command: &str, args: Value) -> Value {
        run(ctx, command, args).unwrap_or_else(|e| panic!("{command}: {} {}", e.code, e.message)).result
    }

    fn undo_all(ctx: &Ctx, r: &Value) {
        for s in r["undo"].as_array().unwrap() {
            ok(ctx, s["command"].as_str().unwrap(), s["args"].clone());
        }
    }

    #[test]
    fn every_structure_command_is_dispatched() {
        let (f, _) = setup();
        let ctx = with(&f, None);
        for c in crate::commands::all().filter(|c| c.area == crate::commands::AREA_TICKETS) {
            let structure = ["version", "milestone", "sprint", "board", "dashboard", "filter", "work_kind"].iter().any(|k| c.id.starts_with(&format!("tickets.{k}.")));
            if structure {
                assert!(dispatch(&ctx, c, &json!({})).is_some(), "keine Ausführung für {}", c.id);
            }
        }
    }

    #[test]
    fn versions_need_the_switch_manage_and_undo_restores() {
        let (f, sec) = setup();
        let v = view(&f, sec, AreaLevel::Manage, AreaLevel::Off);
        let ctx = with(&f, Some(&v));
        let r = ok(&ctx, "tickets.version.create", json!({"project": "PAN", "name": "1.0", "due": "2027-01-31"}));
        assert!(r["undo"].is_null() && r["undo_note"].is_string());
        let id = r["version"]["id"].as_i64().unwrap();
        let u = ok(&ctx, "tickets.version.update", json!({"version": id, "name": "1.0.0", "due": null}));
        assert_eq!(u["version"]["due"], Value::Null);
        undo_all(&ctx, &u);
        let back = rel::get_release(&f.c, ReleaseKind::Version, id).unwrap();
        assert_eq!((back.name.as_str(), back.due_date.map(|d| d.to_string())), ("1.0", Some("2027-01-31".into())));
        // Steuern reicht nicht
        let low = view(&f, sec, AreaLevel::Control, AreaLevel::Off);
        let e = run(&with(&f, Some(&low)), "tickets.version.create", json!({"project": "PAN", "name": "2.0"})).unwrap_err();
        assert_eq!(e.code, "forbidden");
        // Schalter aus: klare Meldung
        f.c.execute("UPDATE projects SET use_versions = 0 WHERE id = ?1", [f.project]).unwrap();
        let e = run(&ctx, "tickets.milestone.create", json!({"project": "PAN", "name": "M1"})).unwrap_err();
        assert_eq!(e.code, "feature_disabled");
    }

    #[test]
    fn released_at_is_imported_past_only_and_undone() {
        let (f, _) = setup();
        let ctx = with(&f, None);
        let id = ok(&ctx, "tickets.milestone.create", json!({"project": "PAN", "name": "M17"}))["milestone"]["id"].as_i64().unwrap();
        let e = run(&ctx, "tickets.milestone.reach", json!({"milestone": id, "reached_at": "2026-12-13"})).unwrap_err();
        assert_eq!(e.code, "bad_args");
        let r = ok(&ctx, "tickets.milestone.reach", json!({"milestone": id, "reached_at": "2026-11-30T09:15"}));
        assert_eq!(r["milestone"]["done_at"], json!("2026-11-30T09:15:00"));
        assert_eq!((r["milestone"]["reached"].clone(), r["milestone"]["done_at_imported"].clone()), (json!(true), json!(true)));
        assert_eq!(r["undo"][0]["command"], json!("tickets.milestone.reopen"));
        undo_all(&ctx, &r);
        let m = rel::get_release(&f.c, ReleaseKind::Milestone, id).unwrap();
        assert!(!m.done && !rel::release_done_imported(&f.c, ReleaseKind::Milestone, id));
        // Ohne Zeitpunkt: jetzt, nicht importiert
        let r = ok(&ctx, "tickets.milestone.reach", json!({"milestone": id}));
        assert_eq!(r["milestone"]["done_at_imported"], json!(false));
    }

    #[test]
    fn hidden_and_unknown_ids_look_the_same() {
        let (f, sec) = setup();
        let admin = with(&f, None);
        let hidden = ok(&admin, "tickets.version.create", json!({"project": "SEC", "name": "x"}))["version"]["id"].as_i64().unwrap();
        let hb = ok(&admin, "tickets.board.create", json!({"project": "SEC", "name": "Hidden board"}))["board"]["id"].as_i64().unwrap();
        let v = view(&f, sec, AreaLevel::Manage, AreaLevel::Off);
        let ctx = with(&f, Some(&v));
        let args = |key: &str, id: i64| if key == "version" { json!({key: id, "name": "y"}) } else { json!({key: id}) };
        for (cmd, key, id) in [("tickets.version.update", "version", hidden), ("tickets.board.get", "board", hb)] {
            let a = run(&ctx, cmd, args(key, id)).unwrap_err();
            let b = run(&ctx, cmd, args(key, 99_999)).unwrap_err();
            assert_eq!((a.code, b.code), ("not_found", "not_found"), "{cmd}");
            assert_eq!(a.message.replace(&id.to_string(), "N"), b.message.replace("99999", "N"), "{cmd}");
        }
        // Globale Dashboards/Filter mit „Allgemein“ aus: ebenso unsichtbar
        let gd = ok(&admin, "tickets.dashboard.create", json!({"name": "Global"}))["dashboard"]["id"].as_i64().unwrap();
        let e = run(&ctx, "tickets.dashboard.get", json!({"dashboard": gd})).unwrap_err();
        assert_eq!(e.code, "not_found");
    }

    #[test]
    fn sprint_flow_like_the_window() {
        let (f, sec) = setup();
        let a = f.mk(f.story, "A");
        let b = f.mk(f.story, "B");
        let v = view(&f, sec, AreaLevel::Manage, AreaLevel::Off);
        let ctx = with(&f, Some(&v));
        let s1 = ok(&ctx, "tickets.sprint.create", json!({"project": "PAN", "name": "Sprint 1", "start": "2026-12-14", "days": 10}))["sprint"]["id"].as_i64().unwrap();
        let s2 = ok(&ctx, "tickets.sprint.create", json!({"project": "PAN", "name": "Sprint 2"}))["sprint"]["id"].as_i64().unwrap();
        let add = ok(&ctx, "tickets.sprint.add_tickets", json!({"sprint": s1, "tickets": [a.key(), b.key()]}));
        assert_eq!(add["moved"], json!(2));
        assert_eq!(add["undo"][0]["command"], json!("tickets.sprint.remove_tickets"));
        // Steuern genügt für Zugehörigkeiten, nicht zum Starten
        let ctl = view(&f, sec, AreaLevel::Control, AreaLevel::Off);
        let c2 = with(&f, Some(&ctl));
        ok(&c2, "tickets.sprint.remove_tickets", json!({"tickets": [b.key()]}));
        assert_eq!(run(&c2, "tickets.sprint.start", json!({"sprint": s1})).unwrap_err().code, "forbidden");
        let st = ok(&ctx, "tickets.sprint.start", json!({"sprint": s1}));
        assert_eq!(st["sprint"]["state"], json!("active"));
        assert!(st["undo"].is_null() && st["no_undo"].is_string());
        let e = run(&ctx, "tickets.sprint.complete", json!({"sprint": s1})).unwrap_err();
        assert_eq!(e.code, "bad_args");
        let done = ok(&ctx, "tickets.sprint.complete", json!({"sprint": s1, "move_open_to": "next"}));
        assert_eq!(done["open_moved_to"], json!(s2));
        assert_eq!(done["open"], json!([a.key()]));
        assert_eq!(spr::sprint_of(&f.c, a.id), Some(s2));
    }

    #[test]
    fn boards_filters_and_kinds_roundtrip() {
        let (f, sec) = setup();
        let v = view(&f, sec, AreaLevel::Manage, AreaLevel::Read);
        let ctx = with(&f, Some(&v));
        let b = ok(&ctx, "tickets.board.create", json!({"project": "PAN", "name": "Team"}));
        let id = b["board"]["id"].as_i64().unwrap();
        assert!(!b["board"]["config"]["columns"].as_array().unwrap().is_empty());
        let u = ok(&ctx, "tickets.board.update", json!({"board": id, "name": "Team board"}));
        undo_all(&ctx, &u);
        assert_eq!(bd::get_board(&f.c, id).unwrap().name, "Team");
        let e = run(&ctx, "tickets.board.create", json!({"project": "PAN", "name": "Evil\u{202e}"})).unwrap_err();
        assert_eq!(e.code, "bad_args");
        // gespeicherter Filter: Abfrage wird geprüft
        let e = run(&ctx, "tickets.filter.create", json!({"project": "PAN", "name": "Bad", "jql": "status = "})).unwrap_err();
        assert_eq!(e.code, "invalid_query");
        let fl = ok(&ctx, "tickets.filter.create", json!({"project": "PAN", "name": "Open", "jql": "statusCategory != done"}));
        assert_eq!(fl["filter"]["scope"], json!("project"));
        // global nur mit „Allgemein“ Steuern
        assert_eq!(run(&ctx, "tickets.filter.create", json!({"name": "G", "jql": ""})).unwrap_err().code, "forbidden");
        let k = ok(&ctx, "tickets.work_kind.create", json!({"project": "PAN", "name": "Review"}));
        let kid = k["work_kind"]["id"].as_i64().unwrap();
        let u = ok(&ctx, "tickets.work_kind.update", json!({"work_kind": kid, "name": "Code review"}));
        undo_all(&ctx, &u);
        assert_eq!(wk::get_work_kind(&f.c, kid).unwrap().name.as_deref(), Some("Review"));
        let before = ordered_ids(&ctx, "SELECT id FROM work_kinds WHERE project_id = ?1 ORDER BY position, id", Some(f.project));
        let mut rev = before.clone();
        rev.reverse();
        let r = ok(&ctx, "tickets.work_kind.reorder", json!({"project": "PAN", "work_kinds": rev}));
        undo_all(&ctx, &r);
        assert_eq!(ordered_ids(&ctx, "SELECT id FROM work_kinds WHERE project_id = ?1 ORDER BY position, id", Some(f.project)), before);
    }

    /// Die Frage aus NosSPP: `milestone = "M17" AND statusCategory != done`, dazu `version = …` und `get_board {version}` –
    /// Werte über den echten Schreibweg (update_ticket), Felder mit eigenen Namen (der generische Schlüssel greift).
    #[test]
    fn milestone_and_version_keys_match_real_values() {
        use crate::planning::fields::{FieldKind, FieldOptions};
        let (f, sec) = setup();
        f.add_field(f.story, "Fix version", FieldKind::Version, FieldOptions::default(), false);
        f.add_field(f.story, "Target milestone", FieldKind::Milestone, FieldOptions::default(), false);
        let a = f.mk(f.story, "Alpha");
        let b = f.mk(f.story, "Beta");
        let admin = with(&f, None);
        let m = ok(&admin, "tickets.milestone.create", json!({"project": "PAN", "name": "M17"}))["milestone"]["id"].as_i64().unwrap();
        let v1 = ok(&admin, "tickets.version.create", json!({"project": "PAN", "name": "1.0"}))["version"]["id"].as_i64().unwrap();
        ok(&admin, "tickets.milestone.create", json!({"project": "PAN", "name": "M18"}));
        let view = view(&f, sec, AreaLevel::Control, AreaLevel::Off);
        let ctx = with(&f, Some(&view));
        let call = |tool: &str, args: Value| super::super::call(&ctx, tool, &args, true).unwrap_or_else(|e| panic!("{tool}: {} {}", e.code, e.message)).result;
        call("update_ticket", json!({"ticket": a.key(), "fields": {"Fix version": v1, "Target milestone": m}}));
        let keys = |r: &Value| r["tickets"].as_array().unwrap().iter().filter_map(|t| t["key"].as_str().map(str::to_string)).collect::<Vec<_>>();
        assert_eq!(keys(&call("search_tickets", json!({"project": "PAN", "query": "milestone = \"M17\" AND statusCategory != done"}))), vec![a.key()]);
        assert_eq!(keys(&call("search_tickets", json!({"project": "PAN", "query": "version = \"1.0\""}))), vec![a.key()]);
        assert_eq!(keys(&call("search_tickets", json!({"project": "PAN", "query": "milestone = M18"}))), Vec::<String>::new());
        let board = call("get_board", json!({"project": "PAN", "version": "1.0"}));
        let on_board: Vec<String> = board["columns"].as_array().unwrap().iter().flat_map(|c| c["tickets"].as_array().unwrap().iter().filter_map(|t| t["key"].as_str().map(str::to_string))).collect();
        assert_eq!(on_board, vec![a.key()], "{} darf nicht auf dem Board stehen", b.key());
    }

    #[test]
    fn dashboards_never_leak_hidden_projects() {
        let (f, sec) = setup();
        let admin = with(&f, None);
        let layout = json!({"version": 1, "tiles": [{"id": 1, "x": 0, "y": 0, "w": 6, "h": 8, "kind": "sprint", "config": {"project_id": sec}}]});
        let d = ok(&admin, "tickets.dashboard.create", json!({"name": "Mixed", "project": "PAN", "layout": layout}))["dashboard"]["id"].as_i64().unwrap();
        let v = view(&f, sec, AreaLevel::Manage, AreaLevel::Off);
        let ctx = with(&f, Some(&v));
        let g = ok(&ctx, "tickets.dashboard.get", json!({"dashboard": d}));
        assert_eq!(g["dashboard"]["layout_editable"], json!(false));
        assert!(!g.to_string().contains(&format!("\"project_id\":{sec}")));
        let e = run(&ctx, "tickets.dashboard.update", json!({"dashboard": d, "layout": {"version": 1, "tiles": []}})).unwrap_err();
        assert_eq!(e.code, "forbidden");
        ok(&ctx, "tickets.dashboard.update", json!({"dashboard": d, "name": "Renamed"}));
        // Neues Layout mit verstecktem Projekt: wie ein unbekanntes Projekt
        let e = run(&ctx, "tickets.dashboard.create", json!({"name": "X", "project": "PAN", "layout": layout})).unwrap_err();
        assert_eq!(e.code, "bad_args");
    }

    #[test]
    fn search_with_saved_filter_and_new_keys() {
        let (f, sec) = setup();
        let a = f.mk(f.story, "Alpha");
        let b = f.mk(f.story, "Beta");
        f.c.execute("UPDATE tickets SET status_id = ?1 WHERE id = ?2", [f.done, b.id]).unwrap();
        let v = view(&f, sec, AreaLevel::Control, AreaLevel::Off);
        let ctx = with(&f, Some(&v));
        ok(&ctx, "tickets.filter.create", json!({"project": "PAN", "name": "Open work", "jql": "statusCategory != done ORDER BY key"}));
        let r = super::super::call(&ctx, "search_tickets", &json!({"project": "PAN", "filter": "open work", "query": "summary ~ Alpha"}), true).unwrap();
        let keys: Vec<&str> = r.result["tickets"].as_array().unwrap().iter().filter_map(|t| t["key"].as_str()).collect();
        assert_eq!(keys, vec![a.key().as_str()]);
        let e = super::super::call(&ctx, "search_tickets", &json!({"project": "PAN", "filter": "nope"}), true).unwrap_err();
        assert_eq!(e.code, "not_found");
        let e = super::super::call(&ctx, "search_tickets", &json!({"project": "PAN", "filter": "open work", "status": "Done"}), true).unwrap_err();
        assert_eq!(e.code, "bad_args");
        // Vorrang: (Filter mit OR) UND Abfrage – ein offenes Epic darf bei statusCategory = done nicht erscheinen
        let epic = f.mk(f.epic, "Open epic");
        ok(&ctx, "tickets.filter.create", json!({"project": "PAN", "name": "Epics or stories", "jql": "type = Epic OR type = \"User story\""}));
        let r = super::super::call(&ctx, "search_tickets", &json!({"project": "PAN", "filter": "Epics or stories", "query": "statusCategory = done"}), true).unwrap();
        let keys: Vec<&str> = r.result["tickets"].as_array().unwrap().iter().filter_map(|t| t["key"].as_str()).collect();
        assert_eq!(keys, vec![b.key().as_str()], "{}", epic.key());
        let combined = super::super::structure_read::combine_with_filter(&ctx, None, "type = Epic OR status = \"In Progress\"", Some("sprint = activeSprint() ORDER BY key DESC")).unwrap();
        let q = crate::query::parse(&combined).unwrap();
        assert!(matches!(q.filter, Some(crate::query::Expr::And(ref v)) if v.len() == 2), "{combined}");
        assert!(combined.contains("\"In Progress\"") && combined.contains("activeSprint()") && combined.contains("DESC"), "{combined}");
        // Meilenstein als Schlüssel
        let r = super::super::call(&ctx, "search_tickets", &json!({"project": "PAN", "query": "milestone is EMPTY AND statusCategory = done"}), true).unwrap();
        assert_eq!(r.result["tickets"].as_array().unwrap().len(), 1);
    }
}
