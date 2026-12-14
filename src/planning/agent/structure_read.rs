//! Lesende Werkzeuge der Struktur (#554 Teil A, 3.12.0, Stufe Lesen, Expertenmodus): `get_board` (Spalten mit Karten in
//! Board-Reihenfolge, optional nur ein Sprint oder eine Version), `export_project` (Schema, Tickets, Kommentare, Links als
//! JSON, seitenweise) und die Verbindung eines gespeicherten Filters mit einer Abfrage für `search_tickets {filter}`.
//!
//! * Sicht des Agenten (#386): nur erreichbare Projekte, nie private Tickets oder Tickets im Papierkorb; Links nur zu
//!   sichtbaren Zielen.
//! * Grenzen: Karten je Spalte und Tickets je Seite höchstens `MAX_LIMIT` bzw. [`EXPORT_MAX_LIMIT`], Kommentare je Ticket
//!   höchstens [`EXPORT_COMMENTS`], Zeitlimit der Abfragen wie bei `search_tickets`.

use super::*;
use crate::planning::search::{board_view_of, BoardPaging, BoardRestrict};
use crate::planning::sprints::releases::{list_milestones, list_versions};
use crate::planning::sprints::sprint::list_sprints;
use crate::planning::views::boards::{default_board_for, list_boards, Board};

/// Tickets je Seite von `export_project` (Standard und Höchstwert).
pub const EXPORT_LIMIT: i64 = 50;
pub const EXPORT_MAX_LIMIT: i64 = 100;
/// Kommentare je Ticket im Export (die ältesten zuerst; `comments_total` nennt alle).
pub const EXPORT_COMMENTS: usize = 200;
/// Bestandteile des Exports.
const INCLUDE: [&str; 4] = ["schema", "tickets", "comments", "links"];

fn search_ctx(ctx: &Ctx) -> crate::planning::search::Ctx {
    let mut s = crate::planning::search::Ctx::new(&ctx.now.format("%Y-%m-%d").to_string(), ctx.lang).with_timeout(super::query::QUERY_TIMEOUT);
    if let Some(view) = ctx.view {
        s = s.for_agent(view.project_ids());
    }
    s
}

// ------------------------------------------------------------------ get_board

/// Ein Eintrag aus Kennung (Zahl) oder Name (ohne Groß-/Kleinschreibung).
fn pick<'a, T>(ctx: &Ctx, v: &Value, items: &'a [T], id: impl Fn(&T) -> i64, name: impl Fn(&T) -> &str, what: (&str, &str)) -> Result<&'a T, ToolError> {
    let found = match v {
        Value::Number(n) => n.as_i64().and_then(|i| items.iter().find(|t| id(t) == i)),
        Value::String(s) => {
            let want = s.trim().to_lowercase();
            items.iter().find(|t| name(t).to_lowercase() == want).or_else(|| want.parse::<i64>().ok().and_then(|i| items.iter().find(|t| id(t) == i)))
        }
        _ => return Err(ctx.bad(format!("{} muss eine Kennung oder ein Name sein", what.0), format!("{} must be an id or a name", what.1))),
    };
    let needle = match v {
        Value::String(s) => short(s, 64),
        other => other.to_string(),
    };
    found.ok_or_else(|| not_found_in(ctx, what.0, what.1, &needle, items.iter().map(|t| name(t).to_string()).take(LIST_LIMIT).collect()))
}

pub(super) fn get_board_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &["project", "board", "sprint", "version", "limit", "offset"])?;
    let p = project_arg(ctx, &a, "project")?;
    let boards = list_boards(ctx.conn, p.id).map_err(|e| ctx.err("db_error", e.message(Lang::De), e.message(Lang::En)))?;
    let board: Board = match a.get("board") {
        Some(b) => pick(ctx, b, &boards, |x| x.id, |x| x.name.as_str(), ("Das Board", "board"))?.clone(),
        None => match boards.first() {
            Some(b) => b.clone(),
            // Projekt ohne gespeichertes Board: das Standard-Board des Fensters (nur im Speicher, nichts wird angelegt)
            None => {
                let n = default_board_for(ctx.conn, p.id, ctx.lang).map_err(|e| ctx.err("bad_args", e.message(Lang::De), e.message(Lang::En)))?;
                Board { id: 0, project_id: p.id, name: n.name, description: n.description, position: 0, config: n.config }
            }
        },
    };
    // Quelle des Boards: ein gespeicherter Filter, dessen Abfrage der Agent nicht sehen darf (A20) – die Fehlermeldung der
    // Abfrage nennte sonst, was er nicht sieht. Meldung ohne Namen.
    if let Some(f) = board.config.source_filter_id {
        let jql = crate::planning::views::filters::get_filter(ctx.conn, f).map(|f| f.jql).unwrap_or_default();
        if super::structure_cmds::jql_hidden(ctx, Some(p.id), &jql) {
            return Err(ctx.err(
                "forbidden",
                "Die Quelle des Boards (gespeicherter Filter) nennt etwas, das du nicht siehst – das Board liest nur der Nutzer.",
                "The board's source (saved filter) names something you cannot see – only the user can read this board.",
            ));
        }
    }
    if a.get("sprint").is_some() && a.get("version").is_some() {
        return Err(ctx.bad("sprint und version lassen sich nicht verbinden", "sprint and version cannot be combined"));
    }
    let restrict = if let Some(s) = a.get("sprint") {
        let list = list_sprints(ctx.conn, p.id).map_err(|e| super::sprints::sprint_err(ctx.lang, e))?;
        Some(BoardRestrict::Sprint(pick(ctx, s, &list, |x| x.id, |x| x.name.as_str(), ("Der Sprint", "sprint"))?.id))
    } else if let Some(r) = a.get("version") {
        let list = list_versions(ctx.conn, p.id).map_err(|e| super::sprints::sprint_err(ctx.lang, e))?;
        Some(BoardRestrict::Version(pick(ctx, r, &list, |x| x.id, |x| x.name.as_str(), ("Die Version", "version"))?.id))
    } else {
        None
    };
    let (limit, offset) = a.paging()?;
    let paging = BoardPaging { per_column: limit, offsets: vec![offset; board.config.columns.len()] };
    let view = board_view_of(ctx.conn, &board, &search_ctx(ctx), &paging, restrict).map_err(|e| super::query::search_err(ctx.lang, e))?;
    let statuses = pl(ctx, list_statuses(ctx.conn, p.id))?;
    let columns: Vec<Value> = view
        .columns
        .iter()
        .map(|c| {
            json!({
                "index": c.index,
                "title": c.title,
                "statuses": c.status_ids.iter().filter_map(|id| statuses.iter().find(|s| s.id == *id)).map(|s| status_name(ctx, s)).collect::<Vec<_>>(),
                "total": c.total,
                "offset": c.offset,
                "has_more": c.has_more(),
                "tickets": c.tickets.iter().map(|t| json!({"key": t.key, "title": t.title, "type": t.type_name, "status": t.status_name})).collect::<Vec<_>>(),
            })
        })
        .collect();
    read(json!({
        "project": p.key,
        "board": {"id": if board.id > 0 { json!(board.id) } else { Value::Null }, "name": board.name, "saved": board.id > 0},
        "sprint": match restrict { Some(BoardRestrict::Sprint(id)) => json!(id), _ => Value::Null },
        "version": match restrict { Some(BoardRestrict::Version(id)) => json!(id), _ => Value::Null },
        "columns": columns,
        "limit": limit,
        "offset": offset,
        "note": untrusted(ctx.lang),
    }))
}

// ------------------------------------------------------------------ export_project

pub(super) fn export_project_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &["project", "page", "limit", "include", "include_archived"])?;
    let p = project_arg(ctx, &a, "project")?;
    let include = a.str_list("include", INCLUDE.len(), 16)?;
    if let Some(bad) = include.iter().find(|i| !INCLUDE.contains(&i.as_str())) {
        return Err(ctx.bad(format!("include: „{bad}“ gibt es nicht ({})", INCLUDE.join(", ")), format!("include: there is no “{bad}” ({})", INCLUDE.join(", "))));
    }
    let has = |k: &str| include.is_empty() || include.iter().any(|i| i == k);
    let limit = a.opt_int("limit", 1, EXPORT_MAX_LIMIT)?.unwrap_or(EXPORT_LIMIT);
    let page = a.opt_int("page", 1, 1_000_000)?.unwrap_or(1);
    let mut out = json!({"project": p.key, "page": page, "limit": limit});
    if page == 1 && has("schema") {
        let mut schema = get_project_tool(ctx, &json!({"project": p.key}))?.result;
        if let Some(o) = schema.as_object_mut() {
            o.remove("note");
        }
        if p.use_versions {
            // Wie list_versions: Zeitpunkt aus einem Import (I18) und Zähler (`progress`, ohne private Tickets)
            let rel = |r: &crate::planning::sprints::Release| -> Result<Value, ToolError> {
                Ok(json!({
                    "id": r.id,
                    "name": r.name,
                    "description": r.description,
                    "due": r.due_date.map(|d| d.to_string()),
                    "done": r.done,
                    "done_at": r.done_at,
                    "done_at_imported": r.done && crate::planning::sprints::releases::release_done_imported(ctx.conn, r.kind, r.id),
                    "progress": super::sprints::release_counts(ctx, r)?,
                }))
            };
            schema["versions"] = Value::Array(list_versions(ctx.conn, p.id).unwrap_or_default().iter().map(rel).collect::<Result<_, _>>()?);
            schema["milestones"] = Value::Array(list_milestones(ctx.conn, p.id).unwrap_or_default().iter().map(rel).collect::<Result<_, _>>()?);
        }
        if p.use_sprints {
            schema["sprints"] = Value::Array(
                list_sprints(ctx.conn, p.id)
                    .unwrap_or_default()
                    .iter()
                    .map(|s| json!({"id": s.id, "name": s.name, "goal": s.goal, "start": s.start_date.map(|d| d.to_string()), "end": s.end_date.map(|d| d.to_string()), "state": s.state.as_str()}))
                    .collect(),
            );
        }
        out["schema"] = schema;
    }
    let f = TicketFilter {
        order: TicketOrder::NumberAsc,
        limit: Some(limit),
        offset: (page - 1).saturating_mul(limit),
        include_archived: a.opt_bool("include_archived")?.unwrap_or(false),
        only_projects: ctx.view.map(|v| v.project_ids()),
        // Private Tickets gehören nie in einen Export für Agenten (#386).
        hide_private: true,
        ..Default::default()
    };
    let list = tk(ctx, list_tickets(ctx.conn, Some(p.id), &f))?;
    let pages = (list.total + limit - 1) / limit;
    out["tickets_total"] = json!(list.total);
    out["pages"] = json!(pages);
    out["next_page"] = if page < pages { json!(page + 1) } else { Value::Null };
    if has("tickets") || has("comments") || has("links") {
        let mut tickets = Vec::with_capacity(list.items.len());
        for t in list.items.iter().filter(|t| ctx.ticket_visible(t)) {
            let mut j = if has("tickets") { with_fields(ctx, t)? } else { json!({"key": t.key()}) };
            if let Some(o) = j.as_object_mut() {
                o.remove("note");
            }
            if has("comments") {
                let comments = tk(ctx, comments_of(ctx.conn, t.id))?;
                j["comments"] = Value::Array(comments.iter().take(EXPORT_COMMENTS).map(|c| json!({"id": c.id, "body": clip(&c.body), "origin": c.origin.as_str(), "created_at": c.created_at, "updated_at": c.updated_at})).collect());
                j["comments_total"] = json!(comments.len());
            }
            if has("links") {
                let links: Vec<crate::planning::links::LinkView> = tk(ctx, links_of(ctx.conn, t.id, ctx.lang))?.into_iter().filter(|l| scope::link_visible(ctx, l)).collect();
                j["links"] = Value::Array(links.iter().take(LIST_LIMIT).map(|l| link_json(ctx, l)).collect());
                j["links_total"] = json!(links.len());
            }
            tickets.push(j);
        }
        out["tickets"] = Value::Array(tickets);
    }
    out["note"] = json!(ctx.tx(
        format!("Seitenweise: page 1 bis pages; private Tickets fehlen. {}", untrusted(ctx.lang)),
        format!("Paged: page 1 to pages; private tickets are left out. {}", untrusted(ctx.lang)),
    ));
    read(out)
}

// ------------------------------------------------------------------ search_tickets {filter}

/// Verbindet die Abfrage eines gespeicherten Filters mit der des Agenten: Bedingungen mit UND, Sortierung aus der Abfrage
/// des Agenten (ohne eigene die des Filters). Die Abfrage des Agenten wird vorher für sich geprüft (Fehlerstellen beziehen
/// sich auf seinen Text).
pub(super) fn combine_with_filter(ctx: &Ctx, project: Option<&Project>, filter_jql: &str, query: Option<&str>) -> Result<String, ToolError> {
    let Some(q) = query.filter(|q| !q.trim().is_empty()) else { return Ok(filter_jql.to_string()) };
    let scope = match project {
        Some(p) => crate::planning::search::Scope::Project(p.id),
        None => crate::planning::search::Scope::All,
    };
    crate::planning::search::prepare(ctx.conn, &search_ctx(ctx), scope, q).map_err(|e| super::query::search_err(ctx.lang, e))?;
    let uq = crate::query::parse(q).map_err(|_| ctx.err("invalid_query", "Die Abfrage ist ungültig", "The query is invalid"))?;
    let fq = crate::query::parse(filter_jql).map_err(|_| ctx.err("invalid_query", "Der gespeicherte Filter ist ungültig (im Fenster prüfen)", "The saved filter is invalid (check it in the window)"))?;
    let filter = match (fq.filter, uq.filter) {
        (Some(a), Some(b)) => Some(crate::query::Expr::And(vec![a, b])),
        (a, b) => a.or(b),
    };
    let order = if uq.order.is_empty() { fq.order } else { uq.order };
    Ok(crate::query::Query { filter, order }.to_string())
}
