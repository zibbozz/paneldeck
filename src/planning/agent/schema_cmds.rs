//! Befehle des Ticket-Schemas für Agenten (#527, 3.12.0) über `run_app_command` (Registry: `crate::commands`).
//!
//! * Lesen (`tickets.schema.get`) mit Stufe Lesen im Projekt; alles andere ändert Struktur und braucht **Verwalten** im
//!   Projekt (Verknüpfungstypen sind global: Verwalten in „Allgemein“). Gesperrte Projekte bleiben gesperrt; über Kennungen
//!   angesprochene Elemente eines für den Agenten unsichtbaren Projekts gibt es für ihn nicht (`not_found`, kein Orakel).
//! * Alles läuft über die Funktionen der Datenschicht (dieselben Prüfungen wie in der Oberfläche).
//! * **Nie:** löschen (Typen, Felder, Status, Verknüpfungstypen, Quick Actions, Projekte – dafür gibt es keinen Papierkorb),
//!   Werte verwerfen (Workflow aus nur ohne belegte Status, entfernte Auswahlwerte nur unbenutzt), Projektschlüssel,
//!   Arbeitsordner oder Agenten-Zugriff ändern, Quick Actions, die Sitzungen starten (sie starten Terminals/Claude außerhalb
//!   der Rechte des Agenten).
//! * Jede Änderung liefert einen Hinweis mit dem Agenten als Quelle (Toast, Aufrufprotokoll); Änderungen an Bestehendem
//!   liefern `undo` (Befehle, die den vorigen Stand wiederherstellen).

use super::*;
use crate::commands::{self, Command};
use crate::mcp::McpLevel;
use crate::planning::quick::actions as qa;
use crate::planning::quick::params::{ActionKind, ActionParams};
use crate::planning::quick::QuickError;
use crate::planning::{fields as fl, link_types as lt, projects as pj, statuses as st, types as ty, workflow as wf};

/// Höchstzahl Einträge in Listen (Reihenfolgen, Übergänge).
const MAX_LIST: usize = 500;

fn static_code(code: &str) -> &'static str {
    match code {
        "bad_args" => "bad_args",
        "forbidden" => "forbidden",
        "not_found" => "not_found",
        "wrong_mode" => "wrong_mode",
        "project_locked" => crate::access::LOCKED_CODE,
        _ => "internal",
    }
}

fn from_pair(e: (String, String)) -> ToolError {
    ToolError { code: static_code(&e.0), message: e.1, details: None }
}

/// `run_app_command` für den Bereich der Tickets: vorprüfen (`commands::resolve`), Stufe setzen, ausführen.
pub fn run_app_command(ctx: &Ctx, v: &Value, expert: bool) -> R {
    let call = commands::resolve(v, expert).map_err(from_pair)?;
    // Einfache Todo-Liste (#527): eigener Bereich auf derselben Datenbank (`todo_cmds`).
    if call.command.area == commands::todo::AREA {
        return super::todo_cmds::run(ctx, call.command, &call.args, expert);
    }
    if call.command.area != commands::AREA_TICKETS {
        return Err(ctx.err("not_found", "Unbekannter Befehl", "Unknown command"));
    }
    ctx.need.set(call.command.level);
    match dispatch(ctx, call.command, &call.args) {
        Some(r) => r,
        None => Err(ctx.err("not_found", "Unbekannter Befehl", "Unknown command")),
    }
}

/// Ausführung je Befehl; `None` = kein Ticket-Befehl.
fn dispatch(ctx: &Ctx, cmd: &Command, v: &Value) -> Option<R> {
    Some(match cmd.id {
        "tickets.schema.get" => schema_get(ctx, cmd, v),
        "tickets.project.create" => project_create(ctx, v),
        "tickets.project.update" => project_update(ctx, cmd, v),
        "tickets.type.create" => type_create(ctx, cmd, v),
        "tickets.type.update" => type_update(ctx, cmd, v),
        "tickets.type.reorder" => type_reorder(ctx, cmd, v),
        "tickets.type.set_parents" => type_parents(ctx, cmd, v),
        "tickets.field.create" => field_create(ctx, cmd, v),
        "tickets.field.update" => field_update(ctx, cmd, v),
        "tickets.field.reorder" => field_reorder(ctx, cmd, v),
        "tickets.status.create" => status_create(ctx, cmd, v),
        "tickets.status.update" => status_update(ctx, cmd, v),
        "tickets.status.reorder" => status_reorder(ctx, cmd, v),
        "tickets.workflow.enable" => workflow_switch(ctx, cmd, v, true),
        "tickets.workflow.disable" => workflow_switch(ctx, cmd, v, false),
        "tickets.workflow.set_statuses" => workflow_statuses(ctx, cmd, v),
        "tickets.workflow.set_transition" => transition_set(ctx, cmd, v),
        "tickets.workflow.remove_transition" => transition_remove(ctx, cmd, v),
        "tickets.workflow.replace_transitions" => transitions_replace(ctx, cmd, v),
        "tickets.workflow.allow_all" => transitions_allow_all(ctx, cmd, v),
        "tickets.link_type.create" => link_type_create(ctx, cmd, v),
        "tickets.link_type.update" => link_type_update(ctx, cmd, v),
        "tickets.link_type.reorder" => link_type_reorder(ctx, cmd, v),
        "tickets.quick_action.create" => quick_create(ctx, cmd, v),
        "tickets.quick_action.update" => quick_update(ctx, cmd, v),
        "tickets.quick_action.reorder" => quick_reorder(ctx, cmd, v),
        "tickets.quick_action.duplicate" => quick_duplicate(ctx, cmd, v),
        // #554 A: Struktur (Versionen, Sprints, Boards, Dashboards, Filter, Arten der Arbeit)
        _ => return super::structure_cmds::dispatch(ctx, cmd, v),
    })
}

// ------------------------------------------------------------------ Hilfen

fn names(cmd: &Command) -> Vec<&'static str> {
    cmd.params.iter().map(|p| p.name).collect()
}

fn gate(have: McpLevel, need: McpLevel) -> Result<(), ToolError> {
    crate::access::gate(have, need).map_err(|e| ToolError { code: if e.0 == crate::access::LOCKED_CODE { crate::access::LOCKED_CODE } else { "forbidden" }, message: e.1, details: None })
}

/// Art eines über eine Kennung angesprochenen Schema-Elements (für die einheitliche `not_found`-Meldung).
#[derive(Clone, Copy)]
enum Elem {
    Type,
    Field,
    Status,
    Quick,
}

/// `not_found` für eine Kennung – derselbe Wortlaut, ob es sie nicht gibt oder ob sie in einem gesperrten bzw. für
/// Agenten unsichtbaren Projekt liegt (kein Existenz-Orakel, Entscheidung 14).
fn no_such(ctx: &Ctx, kind: Elem, id: i64) -> ToolError {
    let (de, en) = match kind {
        Elem::Type => ("Tickettyp", "ticket type"),
        Elem::Field => ("Feld", "field"),
        Elem::Status => ("Status", "status"),
        Elem::Quick => ("Quick Action", "quick action"),
    };
    ctx.err("not_found", format!("{de} {id} gibt es nicht (siehe tickets.schema.get)"), format!("There is no {en} {id} (see tickets.schema.get)"))
}

/// Projekt eines über eine Kennung angesprochenen Elements: unsichtbar = `not_found` wie bei einer unbekannten
/// Kennung (nennt nichts), sonst Stufe prüfen.
fn need_in(ctx: &Ctx, project: i64, kind: Elem, id: i64) -> Result<(), ToolError> {
    if ctx.view.is_some() && ctx.level_in(project) == McpLevel::Off {
        return Err(no_such(ctx, kind, id));
    }
    ctx.check_project(project, ctx.need.get())
}

/// Stufe in „Allgemein“ (globale Verknüpfungstypen).
fn need_general(ctx: &Ctx) -> Result<(), ToolError> {
    let have = ctx.view.map(|v| v.general).unwrap_or(McpLevel::Manage);
    gate(have, ctx.need.get())
}

fn quick_err(ctx: &Ctx, e: QuickError) -> ToolError {
    match e {
        QuickError::Plan(p) => ticket_err(ctx.lang, p.into()),
        other => ToolError { code: "bad_args", message: other.message(ctx.lang), details: None },
    }
}

fn qk<T>(ctx: &Ctx, r: Result<T, QuickError>) -> Result<T, ToolError> {
    r.map_err(|e| quick_err(ctx, e))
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

fn undo1(command: &str, args: Value) -> Value {
    json!([{"command": command, "args": args}])
}

fn created_note(ctx: &Ctx) -> String {
    ctx.tx("Neu angelegt: Rückgängig nur durch den Nutzer (Agenten löschen nichts).", "Newly created: only the user can undo it (agents never delete).")
}

fn get_type(ctx: &Ctx, a: &Args) -> Result<ty::TicketType, ToolError> {
    let id = req_int(a, "type")?;
    let t = match ty::get_type(ctx.conn, id) {
        Err(PlanError::NotFound) => return Err(no_such(ctx, Elem::Type, id)),
        r => pl(ctx, r)?,
    };
    need_in(ctx, t.project_id, Elem::Type, id)?;
    Ok(t)
}

fn project_key(ctx: &Ctx, id: i64) -> Option<String> {
    pj::get_project(ctx.conn, id).ok().map(|p| p.key)
}

fn ordered_ids(ctx: &Ctx, sql: &str, owner: i64) -> Vec<i64> {
    let Ok(mut s) = ctx.conn.prepare(sql) else { return Vec::new() };
    s.query_map([owner], |r| r.get::<_, i64>(0)).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
}

fn category(ctx: &Ctx, s: &str) -> Result<st::StatusCategory, ToolError> {
    match s.trim().to_ascii_lowercase().as_str() {
        "todo" => Ok(st::StatusCategory::Todo),
        "progress" | "in_progress" => Ok(st::StatusCategory::Progress),
        "done" => Ok(st::StatusCategory::Done),
        o => Err(ctx.bad(format!("category „{o}“ gibt es nicht (todo, progress, done)"), format!("There is no category “{o}” (todo, progress, done)"))),
    }
}

// ------------------------------------------------------------------ Lesen

fn quick_json(q: &qa::QuickAction, lang: Lang) -> Value {
    let mut params: Value = serde_json::from_str(&q.params.to_json()).unwrap_or_else(|_| json!({}));
    if let Some(o) = params.as_object_mut() {
        o.remove("version");
    }
    json!({"id": q.id, "key": q.key, "name": q.display(lang), "action": q.kind().as_str(), "params": params, "invalid": q.invalid, "position": q.position})
}

fn schema_get(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let s = pl(ctx, super::super::summary::project_summary(ctx.conn, p.id))?;
    let types: Vec<Value> = s
        .types
        .iter()
        .map(|t| {
            let quick = qa::list_quick_actions(ctx.conn, t.ticket_type.id).unwrap_or_default();
            json!({
                "id": t.ticket_type.id,
                "key": t.ticket_type.key,
                "name": t.ticket_type.display(ctx.lang),
                "icon": t.ticket_type.icon,
                "color": t.ticket_type.color,
                "workflow": t.ticket_type.workflow,
                "system": t.ticket_type.system,
                "parents": t.parents,
                "workflow_statuses": t.workflow_statuses,
                "transitions": t.transitions.iter().map(|tr| serde_json::to_value(&tr.def).unwrap_or(Value::Null)).collect::<Vec<_>>(),
                "fields": t.fields.iter().map(|f| json!({
                    "id": f.id,
                    "key": f.key,
                    "name": f.display(ctx.lang),
                    "kind": f.kind_name(),
                    "url_template": f.options.url_template,
                    "required": f.required,
                    "default": f.default_value,
                    "help": f.help,
                    "section": f.section,
                    "show_on_card": f.show_on_card,
                    "builtin": f.builtin,
                    "fixed": f.is_fixed(),
                    "options": serde_json::to_value(&f.options).unwrap_or(Value::Null),
                })).collect::<Vec<_>>(),
                "quick_actions": quick.iter().map(|q| quick_json(q, ctx.lang)).collect::<Vec<_>>(),
            })
        })
        .collect();
    let links: Vec<Value> = pl(ctx, lt::list_link_types(ctx.conn))?
        .iter()
        .map(|l| {
            let (out, inn) = l.names(ctx.lang);
            json!({"id": l.id, "key": l.key, "name_out": out, "name_in": inn, "symmetric": l.symmetric, "system": l.system, "target_kind": l.target_kind.as_str(), "position": l.position})
        })
        .collect();
    let level = ctx.view.map(|v| v.ticket_level(p.id).as_str());
    read(json!({
        "project": {"id": p.id, "key": p.key, "name": p.display(ctx.lang), "description": p.description, "color": p.color, "use_sprints": p.use_sprints, "use_versions": p.use_versions, "system": p.system, "agent_level": level},
        "statuses": s.statuses.iter().map(|x| json!({"id": x.id, "key": x.key, "name": x.display(ctx.lang), "color": x.color, "category": x.category.as_str(), "position": x.position})).collect::<Vec<_>>(),
        "types": types,
        "link_types": links,
        "field_kinds": fl::FieldKind::ALL.iter().filter(|k| **k != fl::FieldKind::Labels).map(|k| k.as_str()).collect::<Vec<_>>(),
        "icons": crate::planning::icons::ICONS,
        "note": ctx.tx(
            format!("Struktur ändern (tickets.type.*, tickets.field.* …) braucht die Stufe Verwalten in diesem Projekt. {}", untrusted(ctx.lang)),
            format!("Changing structure (tickets.type.*, tickets.field.* …) needs the level Manage in this project. {}", untrusted(ctx.lang)),
        ),
    }))
}

// ------------------------------------------------------------------ Projekte

fn project_create(ctx: &Ctx, v: &Value) -> R {
    // Wie `create_project` (Schalter „Projekte anlegen“, Heimatprojekt), zusätzlich Verwalten im Heimatprojekt.
    if let Some(view) = ctx.view.filter(|view| view.home.is_some()) {
        gate(view.home_level, McpLevel::Manage)?;
    }
    let mut done = super::scope::create_project_tool(ctx, v)?;
    if let Some(o) = done.result.as_object_mut() {
        o.insert("undo".into(), Value::Null);
        o.insert("undo_note".into(), json!(created_note(ctx)));
    }
    Ok(done)
}

fn project_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let u = pj::UpdateProject {
        name: a.opt_str("name", MAX_NAME_CHARS)?,
        description: a.opt_str("description", 2_000)?,
        color: a.opt_str("color", 16)?,
        use_sprints: a.opt_bool("use_sprints")?,
        use_versions: a.opt_bool("use_versions")?,
        ..Default::default()
    };
    let mut old = Map::new();
    old.insert("project".into(), json!(p.key));
    if u.name.is_some() {
        old.insert("name".into(), json!(p.name));
    }
    if u.description.is_some() {
        old.insert("description".into(), json!(p.description));
    }
    if u.color.is_some() {
        old.insert("color".into(), json!(p.color));
    }
    if u.use_sprints.is_some() {
        old.insert("use_sprints".into(), json!(p.use_sprints));
    }
    if u.use_versions.is_some() {
        old.insert("use_versions".into(), json!(p.use_versions));
    }
    pl(ctx, pj::update_project(ctx.conn, p.id, &u))?;
    let n = pl(ctx, pj::get_project(ctx.conn, p.id))?;
    wrote(
        json!({"project": {"key": n.key, "name": n.display(ctx.lang), "description": n.description, "color": n.color, "use_sprints": n.use_sprints, "use_versions": n.use_versions}, "undo": undo1("tickets.project.update", Value::Object(old))}),
        ctx.tx(format!("Projekt {} geändert", n.key), format!("changed project {}", n.key)),
        Some(n.key),
    )
}

// ------------------------------------------------------------------ Tickettypen

fn type_create(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let n = ty::NewType {
        project_id: p.id,
        key: None,
        name: Some(a.req_str("name", MAX_NAME_CHARS)?),
        icon: a.opt_str("icon", 100)?,
        color: a.opt_str("color", 16)?.unwrap_or_else(|| "#58A6E6".to_string()),
        workflow: a.opt_bool("workflow")?.unwrap_or(true),
    };
    let id = pl(ctx, ty::create_type(ctx.conn, &n))?;
    let t = pl(ctx, ty::get_type(ctx.conn, id))?;
    wrote(
        json!({"type": {"id": t.id, "name": t.display(ctx.lang), "icon": t.icon, "color": t.color, "workflow": t.workflow}, "undo": Value::Null, "undo_note": created_note(ctx)}),
        ctx.tx(format!("Tickettyp {} in {} angelegt", quoted(ctx, &t.display(ctx.lang)), p.key), format!("created ticket type {} in {}", quoted(ctx, &t.display(ctx.lang)), p.key)),
        Some(p.key),
    )
}

fn type_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let icon = if a.has("icon") { Some(a.opt_str("icon", 100)?) } else { None };
    let u = ty::UpdateType { name: a.opt_str("name", MAX_NAME_CHARS)?, icon: icon.clone(), color: a.opt_str("color", 16)? };
    let mut old = Map::new();
    old.insert("type".into(), json!(t.id));
    if u.name.is_some() {
        old.insert("name".into(), json!(t.name.clone().unwrap_or_default()));
    }
    if icon.is_some() {
        old.insert("icon".into(), json!(t.icon));
    }
    if u.color.is_some() {
        old.insert("color".into(), json!(t.color));
    }
    pl(ctx, ty::update_type(ctx.conn, t.id, &u))?;
    let n = pl(ctx, ty::get_type(ctx.conn, t.id))?;
    wrote(
        json!({"type": {"id": n.id, "name": n.display(ctx.lang), "icon": n.icon, "color": n.color}, "undo": undo1("tickets.type.update", Value::Object(old))}),
        ctx.tx(format!("Tickettyp {} geändert", quoted(ctx, &n.display(ctx.lang))), format!("changed ticket type {}", quoted(ctx, &n.display(ctx.lang)))),
        project_key(ctx, n.project_id),
    )
}

fn type_reorder(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let ids = int_list(&a, "types")?;
    let before = ordered_ids(ctx, "SELECT id FROM ticket_types WHERE project_id = ?1 ORDER BY position, id", p.id);
    pl(ctx, ty::reorder_types(ctx.conn, p.id, &ids))?;
    wrote(
        json!({"types": ids, "undo": undo1("tickets.type.reorder", json!({"project": p.key, "types": before}))}),
        ctx.tx(format!("Reihenfolge der Tickettypen in {} geändert", p.key), format!("reordered the ticket types of {}", p.key)),
        Some(p.key),
    )
}

fn type_parents(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let ids = int_list(&a, "parents")?;
    let before = pl(ctx, ty::parents_of(ctx.conn, t.id))?;
    pl(ctx, ty::set_parents(ctx.conn, t.id, &ids))?;
    let now = pl(ctx, ty::parents_of(ctx.conn, t.id))?;
    wrote(
        json!({"type": t.id, "parents": now, "undo": undo1("tickets.type.set_parents", json!({"type": t.id, "parents": before}))}),
        ctx.tx(format!("Eltern-Typen von {} geändert", quoted(ctx, &t.display(ctx.lang))), format!("changed the parent types of {}", quoted(ctx, &t.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

// ------------------------------------------------------------------ Felder

fn get_field(ctx: &Ctx, a: &Args) -> Result<fl::Field, ToolError> {
    let id = req_int(a, "field")?;
    let f = match fl::get_field(ctx.conn, id) {
        Err(PlanError::NotFound) => return Err(no_such(ctx, Elem::Field, id)),
        r => pl(ctx, r)?,
    };
    let t = pl(ctx, ty::get_type(ctx.conn, f.type_id))?;
    need_in(ctx, t.project_id, Elem::Field, id)?;
    Ok(f)
}

fn field_create(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let kind_s = a.req_str("kind", 32)?;
    // #554: „external_id“ ist ein Textfeld mit Markierung (Speicherform siehe `fields::FieldOptions::external_id`)
    let external = kind_s.eq_ignore_ascii_case(fl::EXTERNAL_ID_KEY);
    let kind = match if external { Some(fl::FieldKind::Text) } else { fl::FieldKind::parse(&kind_s.to_ascii_lowercase()) } {
        Some(fl::FieldKind::Labels) | None => {
            let mut all: Vec<&str> = fl::FieldKind::ALL.iter().filter(|k| **k != fl::FieldKind::Labels).map(|k| k.as_str()).collect();
            all.push(fl::EXTERNAL_ID_KEY);
            return Err(ctx.bad(format!("kind „{kind_s}“ gibt es nicht ({})", all.join(", ")), format!("There is no kind “{kind_s}” ({})", all.join(", "))));
        }
        Some(k) => k,
    };
    let mut n = fl::NewField::new(t.id, &a.req_str("name", MAX_NAME_CHARS)?, kind);
    if let Some(o) = a.get("options") {
        n.options = from_json(ctx, "options", o)?;
    }
    if external {
        n.options.external_id = Some(true);
        n.options.url_template = a.opt_str("url_template", fl::MAX_URL_TEMPLATE_CHARS)?.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    } else if a.get("url_template").is_some() {
        return Err(ctx.bad("url_template gehört nur zu kind external_id", "url_template only goes with kind external_id"));
    }
    n.required = a.opt_bool("required")?.unwrap_or(false);
    n.default_value = a.get("default").cloned();
    n.help = a.opt_str("help", 1_000)?.unwrap_or_default();
    n.section = a.opt_str("section", MAX_NAME_CHARS)?.unwrap_or_default();
    n.show_on_card = a.opt_bool("show_on_card")?.unwrap_or(false);
    let id = pl(ctx, fl::create_field(ctx.conn, &n))?;
    let f = pl(ctx, fl::get_field(ctx.conn, id))?;
    wrote(
        json!({"field": {"id": f.id, "type": t.id, "name": f.display(ctx.lang), "kind": f.kind_name(), "options": serde_json::to_value(&f.options).unwrap_or(Value::Null)}, "undo": Value::Null, "undo_note": created_note(ctx)}),
        ctx.tx(format!("Feld {} an {} angelegt", quoted(ctx, &f.display(ctx.lang)), quoted(ctx, &t.display(ctx.lang))), format!("added field {} to {}", quoted(ctx, &f.display(ctx.lang)), quoted(ctx, &t.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

fn field_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let f = get_field(ctx, &a)?;
    let u = fl::UpdateField {
        name: a.opt_str("name", MAX_NAME_CHARS)?,
        options: match a.get("options") {
            Some(o) => Some(from_json(ctx, "options", o)?),
            None => None,
        },
        required: a.opt_bool("required")?,
        default_value: if a.has("default") { Some(a.get("default").cloned()) } else { None },
        help: a.opt_str("help", 1_000)?,
        section: a.opt_str("section", MAX_NAME_CHARS)?,
        show_on_card: a.opt_bool("show_on_card")?,
    };
    let mut old = Map::new();
    old.insert("field".into(), json!(f.id));
    if u.name.is_some() {
        old.insert("name".into(), json!(f.name.clone().unwrap_or_default()));
    }
    if u.options.is_some() {
        old.insert("options".into(), serde_json::to_value(&f.options).unwrap_or(Value::Null));
    }
    if u.required.is_some() {
        old.insert("required".into(), json!(f.required));
    }
    if u.default_value.is_some() {
        old.insert("default".into(), f.default_value.clone().unwrap_or(Value::Null));
    }
    if u.help.is_some() {
        old.insert("help".into(), json!(f.help));
    }
    if u.section.is_some() {
        old.insert("section".into(), json!(f.section));
    }
    if u.show_on_card.is_some() {
        old.insert("show_on_card".into(), json!(f.show_on_card));
    }
    pl(ctx, fl::update_field(ctx.conn, f.id, &u))?;
    let n = pl(ctx, fl::get_field(ctx.conn, f.id))?;
    let t = pl(ctx, ty::get_type(ctx.conn, n.type_id))?;
    wrote(
        json!({"field": {"id": n.id, "name": n.display(ctx.lang), "kind": n.kind_name(), "required": n.required, "options": serde_json::to_value(&n.options).unwrap_or(Value::Null)}, "undo": undo1("tickets.field.update", Value::Object(old)), "undo_partial": u.options.is_some(), "undo_note": if u.options.is_some() { Some(ctx.tx("Neu vergebene Kennungen von Auswahlwerten kommen beim Rückgängig nicht zurück.", "Ids of option values given out anew do not come back with undo.")) } else { None }}),
        ctx.tx(format!("Feld {} geändert", quoted(ctx, &n.display(ctx.lang))), format!("changed field {}", quoted(ctx, &n.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

fn field_reorder(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let ids = int_list(&a, "fields")?;
    let before = ordered_ids(ctx, "SELECT id FROM fields WHERE type_id = ?1 ORDER BY position, id", t.id);
    pl(ctx, fl::reorder_fields(ctx.conn, t.id, &ids))?;
    wrote(
        json!({"type": t.id, "fields": ids, "undo": undo1("tickets.field.reorder", json!({"type": t.id, "fields": before}))}),
        ctx.tx(format!("Reihenfolge der Felder von {} geändert", quoted(ctx, &t.display(ctx.lang))), format!("reordered the fields of {}", quoted(ctx, &t.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

// ------------------------------------------------------------------ Status

fn get_status(ctx: &Ctx, a: &Args) -> Result<st::Status, ToolError> {
    let id = req_int(a, "status")?;
    let s = match st::get_status(ctx.conn, id) {
        Err(PlanError::NotFound) => return Err(no_such(ctx, Elem::Status, id)),
        r => pl(ctx, r)?,
    };
    need_in(ctx, s.project_id, Elem::Status, id)?;
    Ok(s)
}

fn status_create(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let n = st::NewStatus {
        project_id: p.id,
        key: None,
        name: Some(a.req_str("name", MAX_NAME_CHARS)?),
        color: a.opt_str("color", 16)?.unwrap_or_else(|| "#97A3B0".to_string()),
        category: category(ctx, &a.req_str("category", 32)?)?,
    };
    let id = pl(ctx, st::create_status(ctx.conn, &n))?;
    let s = pl(ctx, st::get_status(ctx.conn, id))?;
    wrote(
        json!({"status": {"id": s.id, "name": s.display(ctx.lang), "category": s.category.as_str(), "color": s.color}, "undo": Value::Null, "undo_note": created_note(ctx)}),
        ctx.tx(format!("Status {} in {} angelegt", quoted(ctx, &s.display(ctx.lang)), p.key), format!("created status {} in {}", quoted(ctx, &s.display(ctx.lang)), p.key)),
        Some(p.key),
    )
}

fn status_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let s = get_status(ctx, &a)?;
    let u = st::UpdateStatus {
        name: a.opt_str("name", MAX_NAME_CHARS)?,
        color: a.opt_str("color", 16)?,
        category: match a.opt_str("category", 32)? {
            Some(c) => Some(category(ctx, &c)?),
            None => None,
        },
    };
    let mut old = Map::new();
    old.insert("status".into(), json!(s.id));
    if u.name.is_some() {
        old.insert("name".into(), json!(s.name.clone().unwrap_or_default()));
    }
    if u.color.is_some() {
        old.insert("color".into(), json!(s.color));
    }
    if u.category.is_some() {
        old.insert("category".into(), json!(s.category.as_str()));
    }
    pl(ctx, st::update_status(ctx.conn, s.id, &u))?;
    let n = pl(ctx, st::get_status(ctx.conn, s.id))?;
    wrote(
        json!({"status": {"id": n.id, "name": n.display(ctx.lang), "category": n.category.as_str(), "color": n.color}, "undo": undo1("tickets.status.update", Value::Object(old))}),
        ctx.tx(format!("Status {} geändert", quoted(ctx, &n.display(ctx.lang))), format!("changed status {}", quoted(ctx, &n.display(ctx.lang)))),
        project_key(ctx, n.project_id),
    )
}

fn status_reorder(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let p = project_arg(ctx, &a, "project")?;
    let ids = int_list(&a, "statuses")?;
    let before = ordered_ids(ctx, "SELECT id FROM statuses WHERE project_id = ?1 ORDER BY position, id", p.id);
    pl(ctx, st::reorder_statuses(ctx.conn, p.id, &ids))?;
    wrote(
        json!({"statuses": ids, "undo": undo1("tickets.status.reorder", json!({"project": p.key, "statuses": before}))}),
        ctx.tx(format!("Reihenfolge der Status in {} geändert", p.key), format!("reordered the statuses of {}", p.key)),
        Some(p.key),
    )
}

// ------------------------------------------------------------------ Workflows

fn transitions_json(ctx: &Ctx, type_id: i64) -> Result<Vec<Value>, ToolError> {
    Ok(pl(ctx, wf::list_transitions(ctx.conn, type_id))?.iter().map(|t| serde_json::to_value(&t.def).unwrap_or(Value::Null)).collect())
}

fn workflow_switch(ctx: &Ctx, cmd: &Command, v: &Value, on: bool) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let (statuses, transitions) = (pl(ctx, wf::workflow_statuses(ctx.conn, t.id))?, transitions_json(ctx, t.id)?);
    // Nie Werte verwerfen: belegte Status lassen das Ausschalten scheitern (`discard_values` = false).
    pl(ctx, wf::set_workflow(ctx.conn, t.id, on, false))?;
    let undo = if on {
        undo1("tickets.workflow.disable", json!({"type": t.id}))
    } else {
        json!([
            {"command": "tickets.workflow.enable", "args": {"type": t.id}},
            {"command": "tickets.workflow.set_statuses", "args": {"type": t.id, "statuses": statuses}},
            {"command": "tickets.workflow.replace_transitions", "args": {"type": t.id, "transitions": transitions}},
        ])
    };
    let name = quoted(ctx, &t.display(ctx.lang));
    wrote(
        json!({"type": t.id, "workflow": on, "undo": if t.workflow == on { Value::Null } else { undo }}),
        if on { ctx.tx(format!("Workflow von {name} eingeschaltet"), format!("switched on the workflow of {name}")) } else { ctx.tx(format!("Workflow von {name} ausgeschaltet"), format!("switched off the workflow of {name}")) },
        project_key(ctx, t.project_id),
    )
}

fn workflow_statuses(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let ids = int_list(&a, "statuses")?;
    let (before, transitions) = (pl(ctx, wf::workflow_statuses(ctx.conn, t.id))?, transitions_json(ctx, t.id)?);
    pl(ctx, wf::set_workflow_statuses(ctx.conn, t.id, &ids))?;
    wrote(
        json!({"type": t.id, "statuses": ids, "undo": [
            {"command": "tickets.workflow.set_statuses", "args": {"type": t.id, "statuses": before}},
            {"command": "tickets.workflow.replace_transitions", "args": {"type": t.id, "transitions": transitions}},
        ]}),
        ctx.tx(format!("Status des Workflows von {} gewählt", quoted(ctx, &t.display(ctx.lang))), format!("chose the workflow statuses of {}", quoted(ctx, &t.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

fn transition_def(ctx: &Ctx, a: &Args) -> Result<wf::TransitionDef, ToolError> {
    Ok(wf::TransitionDef {
        from_status_id: req_int(a, "from")?,
        to_status_id: req_int(a, "to")?,
        required_fields: int_list(a, "required_fields")?,
        conditions: match a.get("conditions") {
            Some(c) => from_json(ctx, "conditions", c)?,
            None => Vec::new(),
        },
        set_values: match a.get("set_values") {
            Some(c) => from_json(ctx, "set_values", c)?,
            None => Vec::new(),
        },
    })
}

fn transition_set(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let d = transition_def(ctx, &a)?;
    let before = pl(ctx, wf::get_transition(ctx.conn, t.id, d.from_status_id, d.to_status_id))?;
    let had_any = !pl(ctx, wf::list_transitions(ctx.conn, t.id))?.is_empty();
    pl(ctx, wf::set_transition(ctx.conn, t.id, &d))?;
    let undo = match before {
        Some(old) => {
            let mut args = serde_json::to_value(&old.def).unwrap_or(json!({}));
            if let Some(o) = args.as_object_mut() {
                o.insert("type".into(), json!(t.id));
                if let Some(f) = o.remove("from_status_id") {
                    o.insert("from".into(), f);
                }
                if let Some(f) = o.remove("to_status_id") {
                    o.insert("to".into(), f);
                }
            }
            undo1("tickets.workflow.set_transition", args)
        }
        None if had_any => undo1("tickets.workflow.remove_transition", json!({"type": t.id, "from": d.from_status_id, "to": d.to_status_id})),
        // Vorher ohne Übergänge (alles erlaubt): wieder leeren.
        None => undo1("tickets.workflow.replace_transitions", json!({"type": t.id, "transitions": []})),
    };
    wrote(
        json!({"type": t.id, "transition": serde_json::to_value(&d).unwrap_or(Value::Null), "undo": undo}),
        ctx.tx(format!("Übergang im Workflow von {} gesetzt", quoted(ctx, &t.display(ctx.lang))), format!("set a transition in the workflow of {}", quoted(ctx, &t.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

fn transition_remove(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let (from, to) = (req_int(&a, "from")?, req_int(&a, "to")?);
    let before = transitions_json(ctx, t.id)?;
    pl(ctx, wf::remove_transition(ctx.conn, t.id, from, to))?;
    wrote(
        json!({"type": t.id, "removed": {"from": from, "to": to}, "undo": undo1("tickets.workflow.replace_transitions", json!({"type": t.id, "transitions": before}))}),
        ctx.tx(format!("Übergang im Workflow von {} entfernt", quoted(ctx, &t.display(ctx.lang))), format!("removed a transition from the workflow of {}", quoted(ctx, &t.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

fn transitions_replace(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let list = a.get("transitions").cloned().unwrap_or_else(|| json!([]));
    if list.as_array().is_some_and(|l| l.len() > MAX_LIST) {
        return Err(ctx.err("too_large", format!("transitions: höchstens {MAX_LIST} Einträge"), format!("transitions: at most {MAX_LIST} entries")));
    }
    let defs: Vec<wf::TransitionDef> = from_json(ctx, "transitions", &list)?;
    let before = transitions_json(ctx, t.id)?;
    pl(ctx, wf::replace_transitions(ctx.conn, t.id, &defs))?;
    wrote(
        json!({"type": t.id, "transitions": defs.len(), "undo": undo1("tickets.workflow.replace_transitions", json!({"type": t.id, "transitions": before}))}),
        ctx.tx(format!("Übergänge des Workflows von {} ersetzt", quoted(ctx, &t.display(ctx.lang))), format!("replaced the transitions of {}", quoted(ctx, &t.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

fn transitions_allow_all(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let before = transitions_json(ctx, t.id)?;
    pl(ctx, wf::allow_all_transitions(ctx.conn, t.id))?;
    wrote(
        json!({"type": t.id, "undo": undo1("tickets.workflow.replace_transitions", json!({"type": t.id, "transitions": before}))}),
        ctx.tx(format!("Alle Übergänge im Workflow von {} erlaubt", quoted(ctx, &t.display(ctx.lang))), format!("allowed all transitions in the workflow of {}", quoted(ctx, &t.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

// ------------------------------------------------------------------ Verknüpfungstypen (global)

fn link_type_create(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    need_general(ctx)?;
    let kind = match a.opt_str("target_kind", 16)?.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("ticket") => lt::TargetKind::Ticket,
        Some("url") => lt::TargetKind::Url,
        Some("branch") => lt::TargetKind::Branch,
        Some(o) => return Err(ctx.bad(format!("target_kind „{o}“ gibt es nicht (ticket, url, branch)"), format!("There is no target_kind “{o}” (ticket, url, branch)"))),
    };
    let n = lt::NewLinkType { name_out: a.req_str("name_out", MAX_NAME_CHARS)?, name_in: a.opt_str("name_in", MAX_NAME_CHARS)?, symmetric: a.opt_bool("symmetric")?.unwrap_or(false), target_kind: kind };
    let id = pl(ctx, lt::create_link_type(ctx.conn, &n))?;
    let l = pl(ctx, lt::get_link_type(ctx.conn, id))?;
    let (out, inn) = l.names(ctx.lang);
    wrote(
        json!({"link_type": {"id": l.id, "name_out": out, "name_in": inn, "symmetric": l.symmetric, "target_kind": l.target_kind.as_str()}, "undo": Value::Null, "undo_note": created_note(ctx)}),
        ctx.tx(format!("Verknüpfungstyp {} angelegt", quoted(ctx, &out)), format!("created link type {}", quoted(ctx, &out))),
        None,
    )
}

fn link_type_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    need_general(ctx)?;
    let id = req_int(&a, "link_type")?;
    let cur = pl(ctx, lt::get_link_type(ctx.conn, id))?;
    let u = lt::UpdateLinkType { name_out: a.opt_str("name_out", MAX_NAME_CHARS)?, name_in: a.opt_str("name_in", MAX_NAME_CHARS)?, symmetric: a.opt_bool("symmetric")? };
    let mut old = Map::new();
    old.insert("link_type".into(), json!(id));
    if u.name_out.is_some() {
        old.insert("name_out".into(), json!(cur.name_out.clone().unwrap_or_default()));
    }
    if u.name_in.is_some() || u.symmetric.is_some() {
        old.insert("name_in".into(), json!(cur.name_in.clone().unwrap_or_default()));
    }
    if u.symmetric.is_some() {
        old.insert("symmetric".into(), json!(cur.symmetric));
    }
    pl(ctx, lt::update_link_type(ctx.conn, id, &u))?;
    let l = pl(ctx, lt::get_link_type(ctx.conn, id))?;
    let (out, inn) = l.names(ctx.lang);
    wrote(
        json!({"link_type": {"id": l.id, "name_out": out, "name_in": inn, "symmetric": l.symmetric}, "undo": undo1("tickets.link_type.update", Value::Object(old))}),
        ctx.tx(format!("Verknüpfungstyp {} geändert", quoted(ctx, &out)), format!("changed link type {}", quoted(ctx, &out))),
        None,
    )
}

fn link_type_reorder(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    need_general(ctx)?;
    let ids = int_list(&a, "link_types")?;
    let before: Vec<i64> = pl(ctx, lt::list_link_types(ctx.conn))?.iter().map(|l| l.id).collect();
    pl(ctx, lt::reorder_link_types(ctx.conn, &ids))?;
    wrote(json!({"link_types": ids, "undo": undo1("tickets.link_type.reorder", json!({"link_types": before}))}), ctx.tx("Reihenfolge der Verknüpfungstypen geändert", "reordered the link types"), None)
}

// ------------------------------------------------------------------ Quick Actions

fn starts_sessions(ctx: &Ctx) -> ToolError {
    ToolError {
        code: "forbidden",
        message: crate::mcp::errors::tag(
            "never_for_agents",
            ctx.tx(
                "Quick Actions, die Sitzungen starten, legen und ändern Agenten nie (sie starten Terminals oder Claude) – nur der Nutzer.",
                "Agents never create or change quick actions that start sessions (they start terminals or Claude) – only the user does.",
            ),
        ),
        details: None,
    }
}

fn action_params(ctx: &Ctx, kind: ActionKind, v: &Value) -> Result<ActionParams, ToolError> {
    if kind == ActionKind::StartSession {
        return Err(starts_sessions(ctx));
    }
    let text = serde_json::to_string(v).unwrap_or_default();
    if text.len() > 64 * 1024 {
        return Err(ctx.err("too_large", "params ist zu groß", "params is too large"));
    }
    ActionParams::from_json(kind, &text).map_err(|e| quick_err(ctx, e))
}

fn get_quick(ctx: &Ctx, a: &Args) -> Result<(qa::QuickAction, ty::TicketType), ToolError> {
    let id = req_int(a, "quick_action")?;
    let q = match qa::get_quick_action(ctx.conn, id) {
        Err(QuickError::Plan(PlanError::NotFound)) => return Err(no_such(ctx, Elem::Quick, id)),
        r => qk(ctx, r)?,
    };
    let t = pl(ctx, ty::get_type(ctx.conn, q.type_id))?;
    need_in(ctx, t.project_id, Elem::Quick, id)?;
    Ok((q, t))
}

fn quick_create(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let kind_s = a.req_str("action", 32)?;
    let kind = match ActionKind::parse(kind_s.trim()) {
        Some(k) => k,
        None => return Err(ctx.bad(format!("action „{kind_s}“ gibt es nicht (create_ticket, change_status)"), format!("There is no action “{kind_s}” (create_ticket, change_status)"))),
    };
    let params = action_params(ctx, kind, a.get("params").unwrap_or(&json!({})))?;
    let n = qa::NewQuickAction::new(t.id, &a.req_str("name", MAX_NAME_CHARS)?, params);
    let id = qk(ctx, qa::create_quick_action(ctx.conn, &n))?;
    let q = qk(ctx, qa::get_quick_action(ctx.conn, id))?;
    wrote(
        json!({"quick_action": quick_json(&q, ctx.lang), "undo": Value::Null, "undo_note": created_note(ctx)}),
        ctx.tx(format!("Quick Action {} an {} angelegt", quoted(ctx, &q.display(ctx.lang)), quoted(ctx, &t.display(ctx.lang))), format!("added quick action {} to {}", quoted(ctx, &q.display(ctx.lang)), quoted(ctx, &t.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

fn quick_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let (q, t) = get_quick(ctx, &a)?;
    // Auch eine bestehende Aktion, die Sitzungen startet, ändert kein Agent (nicht einmal der Name).
    if q.kind() == ActionKind::StartSession {
        return Err(starts_sessions(ctx));
    }
    let params = match a.get("params") {
        Some(p) => Some(action_params(ctx, q.kind(), p)?),
        None => None,
    };
    let mut old = Map::new();
    old.insert("quick_action".into(), json!(q.id));
    let name = a.opt_str("name", MAX_NAME_CHARS)?;
    if name.is_some() {
        old.insert("name".into(), json!(q.name.clone().unwrap_or_default()));
    }
    if params.is_some() {
        old.insert("params".into(), quick_json(&q, ctx.lang)["params"].clone());
    }
    qk(ctx, qa::update_quick_action(ctx.conn, q.id, &qa::UpdateQuickAction { name, params }))?;
    let n = qk(ctx, qa::get_quick_action(ctx.conn, q.id))?;
    wrote(
        json!({"quick_action": quick_json(&n, ctx.lang), "undo": undo1("tickets.quick_action.update", Value::Object(old))}),
        ctx.tx(format!("Quick Action {} geändert", quoted(ctx, &n.display(ctx.lang))), format!("changed quick action {}", quoted(ctx, &n.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

fn quick_reorder(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let t = get_type(ctx, &a)?;
    let ids = int_list(&a, "quick_actions")?;
    let before: Vec<i64> = qk(ctx, qa::list_quick_actions(ctx.conn, t.id))?.iter().map(|q| q.id).collect();
    qk(ctx, qa::reorder_quick_actions(ctx.conn, t.id, &ids))?;
    wrote(
        json!({"type": t.id, "quick_actions": ids, "undo": undo1("tickets.quick_action.reorder", json!({"type": t.id, "quick_actions": before}))}),
        ctx.tx(format!("Reihenfolge der Quick Actions von {} geändert", quoted(ctx, &t.display(ctx.lang))), format!("reordered the quick actions of {}", quoted(ctx, &t.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

fn quick_duplicate(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let (q, t) = get_quick(ctx, &a)?;
    if q.kind() == ActionKind::StartSession {
        return Err(starts_sessions(ctx));
    }
    let id = qk(ctx, qa::duplicate_quick_action(ctx.conn, q.id, ctx.lang))?;
    let n = qk(ctx, qa::get_quick_action(ctx.conn, id))?;
    wrote(
        json!({"quick_action": quick_json(&n, ctx.lang), "undo": Value::Null, "undo_note": created_note(ctx)}),
        ctx.tx(format!("Quick Action {} kopiert", quoted(ctx, &q.display(ctx.lang))), format!("duplicated quick action {}", quoted(ctx, &q.display(ctx.lang)))),
        project_key(ctx, t.project_id),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{AccessMap, AgentAccess, AgentView, AreaLevel, Caller, TicketAccess};
    use crate::planning::tickets::fixture::Fx;
    use chrono::NaiveDate;

    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 12).unwrap().and_hms_opt(12, 0, 0).unwrap()
    }

    fn with<'a>(f: &'a Fx, view: Option<&'a AgentView>) -> Ctx<'a> {
        Ctx { conn: &f.c, lang: Lang::En, source: Source::agent("Builder"), now: now(), view, need: Default::default() }
    }

    /// PAN (verknüpft mit Seitenleisten-Projekt 1 auf `pan`), SEC (eigenes Ticket-Projekt, gesperrt), Allgemein auf `general`.
    fn view(f: &Fx, sec: i64, global: McpLevel, pan: AreaLevel, general: AreaLevel) -> AgentView {
        let mut m = AccessMap { global, general: AgentAccess { level: general, for_all: true }, ..Default::default() };
        m.projects.insert(1, AgentAccess { level: pan, for_all: false });
        m.tickets.insert(f.project, TicketAccess { link: Some(1), own: AgentAccess::LOCKED, system: false });
        m.tickets.insert(sec, TicketAccess { link: None, own: AgentAccess::LOCKED, system: false });
        m.view(Caller::Home(1), true, false)
    }

    fn setup() -> (Fx, i64, String) {
        let f = Fx::new();
        let mut np = pj::NewProject::new("SEC", "Secret", "#aa0000");
        np.with_defaults = true;
        let sec = pj::create_project(&f.c, &np).unwrap();
        let key = pj::get_project(&f.c, f.project).unwrap().key;
        (f, sec, key)
    }

    fn run(ctx: &Ctx, command: &str, args: Value) -> R {
        run_app_command(ctx, &json!({"command": command, "args": args}), true)
    }

    fn reason(e: &ToolError) -> Option<&str> {
        crate::mcp::errors::split(&e.message).0
    }

    #[test]
    fn every_ticket_command_is_dispatched() {
        let (f, _, _) = setup();
        let ctx = with(&f, None);
        for c in commands::all().filter(|c| c.area == commands::AREA_TICKETS) {
            assert!(dispatch(&ctx, c, &json!({})).is_some(), "keine Ausführung für {}", c.id);
        }
    }

    #[test]
    fn manage_builds_a_schema_and_undo_restores_it() {
        let (f, sec, pan) = setup();
        let v = view(&f, sec, McpLevel::Manage, AreaLevel::Manage, AreaLevel::Manage);
        let ctx = with(&f, Some(&v));
        // Status, Typ, Feld, Workflow, Übergang, Verknüpfungstyp, Quick Action anlegen.
        let s1 = run(&ctx, "tickets.status.create", json!({"project": pan, "name": "Review", "category": "progress"})).unwrap();
        assert!(s1.change.is_some());
        let review = s1.result["status"]["id"].as_i64().unwrap();
        let t = run(&ctx, "tickets.type.create", json!({"project": pan, "name": "Spike", "color": "#4FB8A8"})).unwrap();
        let spike = t.result["type"]["id"].as_i64().unwrap();
        assert!(t.result["undo"].is_null());
        let fld = run(&ctx, "tickets.field.create", json!({"type": spike, "name": "Risk", "kind": "dropdown", "options": {"values": [{"name": "low"}, {"name": "high"}]}})).unwrap();
        let risk = fld.result["field"]["id"].as_i64().unwrap();
        let all_status: Vec<i64> = st::list_statuses(&f.c, f.project).unwrap().iter().map(|s| s.id).collect();
        run(&ctx, "tickets.workflow.set_statuses", json!({"type": spike, "statuses": all_status})).unwrap();
        let first = all_status[0];
        run(&ctx, "tickets.workflow.set_transition", json!({"type": spike, "from": first, "to": review, "required_fields": [risk]})).unwrap();
        let link = run(&ctx, "tickets.link_type.create", json!({"name_out": "feeds", "name_in": "is fed by"})).unwrap();
        assert!(link.result["link_type"]["id"].as_i64().is_some());
        let quick = run(&ctx, "tickets.quick_action.create", json!({"type": spike, "name": "To review", "action": "change_status", "params": {"to_status_id": review}})).unwrap();
        assert_eq!(quick.result["quick_action"]["action"], json!("change_status"));
        // Lesen zeigt alles mit Kennungen.
        let s = run(&ctx, "tickets.schema.get", json!({"project": pan})).unwrap();
        assert!(s.change.is_none());
        let sj = s.result["types"].as_array().unwrap().iter().find(|t| t["id"] == json!(spike)).unwrap().clone();
        assert!(sj["fields"].as_array().unwrap().iter().any(|f| f["id"] == json!(risk) && f["kind"] == "dropdown"));
        assert_eq!(sj["transitions"][0]["required_fields"], json!([risk]));
        assert_eq!(sj["quick_actions"][0]["params"]["to_status_id"], json!(review));
        // Ändern liefert `undo`; das Rückgängig stellt den vorigen Stand her.
        let u = run(&ctx, "tickets.type.update", json!({"type": spike, "name": "Research", "icon": null})).unwrap();
        assert_eq!(ty::get_type(&f.c, spike).unwrap().name.as_deref(), Some("Research"));
        for step in u.result["undo"].as_array().unwrap() {
            run(&ctx, step["command"].as_str().unwrap(), step["args"].clone()).unwrap();
        }
        assert_eq!(ty::get_type(&f.c, spike).unwrap().name.as_deref(), Some("Spike"));
        let before = wf::list_transitions(&f.c, spike).unwrap();
        let u = run(&ctx, "tickets.workflow.allow_all", json!({"type": spike})).unwrap();
        assert!(wf::list_transitions(&f.c, spike).unwrap().len() > before.len());
        for step in u.result["undo"].as_array().unwrap() {
            run(&ctx, step["command"].as_str().unwrap(), step["args"].clone()).unwrap();
        }
        // Gegenbefehl legt die Übergänge neu an (neue Kennungen): verglichen werden die Definitionen.
        let defs = |v: Vec<wf::Transition>| v.into_iter().map(|t| t.def).collect::<Vec<_>>();
        assert_eq!(defs(wf::list_transitions(&f.c, spike).unwrap()), defs(before));
        let u = run(&ctx, "tickets.status.update", json!({"status": review, "name": "QA", "category": "done"})).unwrap();
        for step in u.result["undo"].as_array().unwrap() {
            run(&ctx, step["command"].as_str().unwrap(), step["args"].clone()).unwrap();
        }
        let r = st::get_status(&f.c, review).unwrap();
        assert_eq!((r.name.as_deref(), r.category), (Some("Review"), st::StatusCategory::Progress));
        // Projekt ändern: nie Schlüssel oder Arbeitsordner.
        for bad in [json!({"project": pan, "key": "NEW"}), json!({"project": pan, "work_dir": "C:\\x"})] {
            assert_eq!(run(&ctx, "tickets.project.update", bad).unwrap_err().code, "bad_args");
        }
        let u = run(&ctx, "tickets.project.update", json!({"project": pan, "name": "Renamed", "use_sprints": true})).unwrap();
        assert_eq!(u.result["undo"][0]["args"]["project"], json!(pan));
    }

    #[test]
    fn control_is_not_enough_and_locked_projects_stay_invisible() {
        let (f, sec, pan) = setup();
        let sec_key = pj::get_project(&f.c, sec).unwrap().key;
        let sec_type = ty::list_types(&f.c, sec).unwrap().into_iter().find(|t| !t.system).unwrap().id;
        let pan_type = ty::list_types(&f.c, f.project).unwrap().into_iter().find(|t| !t.system).unwrap().id;
        // Global Verwalten, Projekt nur „wie global“ = Steuern: lesen ja, ändern nein.
        let v = view(&f, sec, McpLevel::Manage, AreaLevel::Global, AreaLevel::Global);
        let ctx = with(&f, Some(&v));
        assert!(run(&ctx, "tickets.schema.get", json!({"project": pan})).is_ok());
        let e = run(&ctx, "tickets.type.create", json!({"project": pan, "name": "X"})).unwrap_err();
        assert_eq!((e.code, reason(&e)), ("forbidden", Some("manage_level")));
        let e = run(&ctx, "tickets.type.update", json!({"type": pan_type, "name": "X"})).unwrap_err();
        assert_eq!((e.code, reason(&e)), ("forbidden", Some("manage_level")));
        let e = run(&ctx, "tickets.link_type.create", json!({"name_out": "x", "name_in": "y"})).unwrap_err();
        assert_eq!((e.code, reason(&e)), ("forbidden", Some("manage_level")), "global: Verwalten in Allgemein nötig");
        // Gesperrtes Projekt: über den Schlüssel gesperrt, über Kennungen unsichtbar (kein Orakel), auch mit Verwalten sonst.
        let v = view(&f, sec, McpLevel::Manage, AreaLevel::Manage, AreaLevel::Manage);
        let ctx = with(&f, Some(&v));
        assert_eq!(run(&ctx, "tickets.schema.get", json!({"project": sec_key})).unwrap_err().code, crate::access::LOCKED_CODE);
        assert_eq!(run(&ctx, "tickets.type.update", json!({"type": sec_type, "name": "X"})).unwrap_err().code, "not_found");
        assert_eq!(run(&ctx, "tickets.type.update", json!({"type": 999_999, "name": "X"})).unwrap_err().code, "not_found");
        // Nur lesen im Projekt: kein Verwalten, auch wenn global Verwalten.
        let v = view(&f, sec, McpLevel::Manage, AreaLevel::Read, AreaLevel::Read);
        let ctx = with(&f, Some(&v));
        assert_eq!(run(&ctx, "tickets.status.create", json!({"project": pan, "name": "X", "category": "todo"})).unwrap_err().code, "forbidden");
        // Global nur Steuern: Verwalten im Projekt wirkt nicht (Obergrenze).
        let v = view(&f, sec, McpLevel::Control, AreaLevel::Manage, AreaLevel::Manage);
        let ctx = with(&f, Some(&v));
        assert_eq!(run(&ctx, "tickets.status.create", json!({"project": pan, "name": "X", "category": "todo"})).unwrap_err().code, "forbidden");
    }

    /// Review #544: Kennung im gesperrten Projekt und unbekannte Kennung liefern dieselbe Meldung (nur die Zahl ist anders).
    #[test]
    fn locked_and_missing_ids_give_the_same_answer() {
        let (f, sec, _) = setup();
        let sec_type = ty::list_types(&f.c, sec).unwrap().into_iter().find(|t| !t.system).unwrap().id;
        let sec_field = ty::list_types(&f.c, sec).unwrap().into_iter().flat_map(|t| fl::list_fields(&f.c, t.id).unwrap()).next().expect("Feld in SEC").id;
        let sec_status = st::list_statuses(&f.c, sec).unwrap()[0].id;
        // Quick Action im gesperrten Projekt legt der Nutzer an (ohne Sicht).
        let plain = with(&f, None);
        let sec_quick = run(&plain, "tickets.quick_action.create", json!({"type": sec_type, "name": "Done", "action": "change_status", "params": {"to_status_id": sec_status}})).unwrap().result["quick_action"]["id"].as_i64().unwrap();
        let v = view(&f, sec, McpLevel::Manage, AreaLevel::Manage, AreaLevel::Manage);
        let ctx = with(&f, Some(&v));
        let missing = 987_654_i64;
        for (command, key, id, extra) in [
            ("tickets.type.update", "type", sec_type, json!({"name": "X"})),
            ("tickets.field.update", "field", sec_field, json!({"name": "X"})),
            ("tickets.status.update", "status", sec_status, json!({"name": "X"})),
            ("tickets.quick_action.update", "quick_action", sec_quick, json!({"name": "X"})),
            ("tickets.quick_action.duplicate", "quick_action", sec_quick, json!({})),
        ] {
            let call = |i: i64| {
                let mut a = extra.clone();
                a[key] = json!(i);
                run(&ctx, command, a).unwrap_err()
            };
            let (hidden, gone) = (call(id), call(missing));
            assert_eq!((hidden.code, gone.code), ("not_found", "not_found"), "{command}");
            assert_eq!(hidden.message.replace(&id.to_string(), "#"), gone.message.replace(&missing.to_string(), "#"), "{command}: Orakel");
            assert!(hidden.details.is_none() && gone.details.is_none(), "{command}");
        }
    }

    #[test]
    fn never_delete_discard_or_start_sessions() {
        let (f, sec, pan) = setup();
        let v = view(&f, sec, McpLevel::Manage, AreaLevel::Manage, AreaLevel::Manage);
        let ctx = with(&f, Some(&v));
        let pan_type = f.task;
        // Löschen gibt es nicht (als Befehl verboten, nicht nur unbekannt).
        for id in ["tickets.type.delete", "tickets.field.delete", "tickets.status.delete", "tickets.project.delete", "tickets.quick_action.delete", "tickets.link_type.delete", "tickets.project.set_access", "tickets.ticket.set_private", "settings.set"] {
            let e = run(&ctx, id, json!({})).unwrap_err();
            assert_eq!((e.code, reason(&e)), ("forbidden", Some("never_for_agents")), "{id}");
        }
        // Quick Actions, die Sitzungen starten: nie.
        let e = run(&ctx, "tickets.quick_action.create", json!({"type": pan_type, "name": "Go", "action": "start_session", "params": {"claude": true}})).unwrap_err();
        assert_eq!((e.code, reason(&e)), ("forbidden", Some("never_for_agents")));
        let own = qa::create_quick_action(&f.c, &qa::NewQuickAction::new(pan_type, "Start", ActionParams::empty(ActionKind::StartSession))).unwrap();
        for (cmd, args) in [("tickets.quick_action.update", json!({"quick_action": own, "name": "x"})), ("tickets.quick_action.duplicate", json!({"quick_action": own}))] {
            let e = run(&ctx, cmd, args).unwrap_err();
            assert_eq!((e.code, reason(&e)), ("forbidden", Some("never_for_agents")), "{cmd}");
        }
        // Workflow aus, solange Tickets einen Status haben: abgelehnt, nichts verworfen.
        crate::planning::tickets::create_ticket(&f.c, &crate::planning::tickets::NewTicket::new(f.project, pan_type, "x"), &Source::ui()).unwrap();
        assert!(run(&ctx, "tickets.workflow.disable", json!({"type": pan_type})).is_err());
        assert!(ty::get_type(&f.c, pan_type).unwrap().workflow);
        assert!(!wf::workflow_statuses(&f.c, pan_type).unwrap().is_empty(), "nichts verworfen");
        // Ein Projekt im Schalter-Pfad bleibt unverändert lesbar.
        assert!(run(&ctx, "tickets.schema.get", json!({"project": pan})).is_ok());
    }

    #[test]
    fn project_create_needs_manage_and_the_switch() {
        let (f, sec, _) = setup();
        // Verwalten im Heimatprojekt, aber Schalter aus (view(..) setzt may_create_projects = true; hier aus).
        let mut v = view(&f, sec, McpLevel::Manage, AreaLevel::Manage, AreaLevel::Manage);
        v.may_create_projects = false;
        let e = run(&with(&f, Some(&v)), "tickets.project.create", json!({"key": "NEWP", "name": "New"})).unwrap_err();
        assert_eq!(e.code, "forbidden");
        // Schalter an, Heimatprojekt nur Steuern: Verwalten fehlt.
        let mut v = view(&f, sec, McpLevel::Manage, AreaLevel::Control, AreaLevel::Manage);
        v.may_create_projects = true;
        let e = run(&with(&f, Some(&v)), "tickets.project.create", json!({"key": "NEWP", "name": "New"})).unwrap_err();
        assert_eq!((e.code, reason(&e)), ("forbidden", Some("manage_level")));
        // Beides: angelegt, verknüpft mit dem Heimatprojekt.
        let mut v = view(&f, sec, McpLevel::Manage, AreaLevel::Manage, AreaLevel::Manage);
        v.may_create_projects = true;
        let d = run(&with(&f, Some(&v)), "tickets.project.create", json!({"key": "NEWP", "name": "New"})).unwrap();
        assert_eq!(d.result["linked_to_your_project"], json!(true));
    }
}
