//! Ticket-Inhalt für Agenten (#554 Teil B, 3.12.0): Anlegen mit Status/Datum/Version/Sprint/externer Kennung, Sammel-Anlegen
//! (`create_tickets`), Ändern von Eltern/Typ/Rang/Version/Sprint, Klonen, Verknüpfung lösen, eigene Zeiteinträge ändern/löschen,
//! Tickets aus dem Papierkorb holen und Kommentare mit Originalautor/-datum.
//!
//! * Jede Änderung läuft in einer Transaktion ([`in_tx`]): ein Fehler nimmt den ganzen Aufruf zurück (bei `create_tickets` alle
//!   Tickets, Kommentare und Verknüpfungen).
//! * Sicht wie überall (#386): private, gelöschte und Tickets gesperrter Projekte sind `not_found`; Zeiteinträge anderer
//!   (Nutzer) sind ebenfalls `not_found` – ohne Unterschied zu unbekannten Kennungen.
//! * Originalautor und -datum aus Fremdsystemen sind Freitext (nicht vertrauenswürdig), begrenzt und ohne täuschende Zeichen.
//! * Endgültiges Löschen bleibt dem Nutzer: `delete_time_entry` braucht den Schalter „Löschen“ und liefert `undo`.

use super::*;
use crate::mcp::McpLevel;
use crate::planning::access::{self as acc, Origin};
use crate::planning::clone_move::{change_type_preview, change_type_to_status, clone_ticket, copy_links_and_comments, CloneOptions};
use crate::planning::comments::add_comment_original;
use crate::planning::history::next_batch;
use crate::planning::links::{get_link, link_records_of, remove_link};
use crate::planning::projects::get_project;
use crate::planning::provenance::{self, parse_past, ISO, MAX_AUTHOR_CHARS};
use crate::planning::sprints::membership::{move_tickets_to_backlog_tracked, move_tickets_to_sprint_tracked};
use crate::planning::sprints::releases::{list_milestones, list_versions};
use crate::planning::sprints::sprint::{list_sprints, SprintState};
use crate::planning::sprints::SprintError;
use crate::planning::statuses::StatusCategory;
use crate::planning::tickets::{move_rank, raw_set_status, set_parent};
use crate::planning::time_entries::{delete_time_entry, edit_time_entry, get_time_entry, TimeEdit, TimeEntry};
use crate::planning::types::TicketType;
use crate::planning::workflow::workflow_statuses;
use chrono::NaiveDateTime;
use std::collections::{HashMap, HashSet};

/// Höchstens so viele Tickets je `create_tickets`.
pub const MAX_BATCH: usize = 100;
/// Höchstens so viele Kommentare je Element von `create_tickets`.
pub const MAX_ITEM_COMMENTS: usize = 50;
/// Höchstens so viele Verknüpfungen je Element von `create_tickets`.
pub const MAX_ITEM_LINKS: usize = 20;

/// Parameter von `create_ticket` (und eines Elements von `create_tickets` ohne `project`).
const CREATE_PARAMS: [&str; 15] =
    ["project", "type", "title", "parent", "fields", "description", "due", "labels", "status", "created_at", "resolved_at", "version", "milestone", "sprint", "external_id"];
const ITEM_PARAMS: [&str; 17] = [
    "type", "title", "parent", "fields", "description", "due", "labels", "status", "created_at", "resolved_at", "version", "milestone", "sprint", "external_id", "comments", "links", "ref",
];
/// Parameter eines Kommentars bzw. einer Verknüpfung in einem Element von `create_tickets`.
const COMMENT_PARAMS: [&str; 3] = ["body", "original_author", "original_date"];
const LINK_PARAMS: [&str; 5] = ["type", "to_ticket", "url", "branch", "repo"];
const UPDATE_PARAMS: [&str; 15] =
    ["ticket", "title", "fields", "description", "due", "labels", "parent", "type", "status_map", "rank_before", "rank_after", "version", "milestone", "sprint", "external_id"];
const UPDATE_CHANGES: [&str; 13] = ["title", "fields", "description", "due", "labels", "parent", "type", "rank_before", "rank_after", "version", "milestone", "sprint", "external_id"];

// ------------------------------------------------------------------ Hilfen

/// Führt `f` atomar aus: bei einem Fehler wird alles zurückgenommen (SAVEPOINT, verschachtelbar).
pub(super) fn in_tx<T>(ctx: &Ctx, f: impl FnOnce() -> Result<T, ToolError>) -> Result<T, ToolError> {
    ctx.conn.execute_batch("SAVEPOINT agent_content").map_err(|e| ticket_err(ctx.lang, e.into()))?;
    match f() {
        Ok(v) => {
            ctx.conn.execute_batch("RELEASE agent_content").map_err(|e| ticket_err(ctx.lang, e.into()))?;
            Ok(v)
        }
        Err(e) => {
            let _ = ctx.conn.execute_batch("ROLLBACK TO agent_content; RELEASE agent_content");
            Err(e)
        }
    }
}

pub(super) fn sp<T>(ctx: &Ctx, r: Result<T, SprintError>) -> Result<T, ToolError> {
    r.map_err(|e| super::sprints::sprint_err(ctx.lang, e))
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub(super) fn system_check(ctx: &Ctx, p: &Project) -> Result<(), ToolError> {
    if p.system {
        return Err(ctx.err("forbidden", "Das System-Projekt Todolist ist schreibgeschützt (add_todo gibt es nur im einfachen Modus).", "The system project Todolist is read-only (add_todo exists only in simple mode)."));
    }
    Ok(())
}

/// Ein Datum aus einem Fremdsystem (Vergangenheit oder jetzt).
fn past_arg(ctx: &Ctx, a: &Args, k: &str) -> Result<Option<NaiveDateTime>, ToolError> {
    let Some(s) = nonempty(a.opt_str(k, 64)?) else { return Ok(None) };
    let d = parse_past(&s).ok_or_else(|| ctx.bad(format!("{k}: JJJJ-MM-TT oder JJJJ-MM-TTTHH:MM[:SS]"), format!("{k}: use YYYY-MM-DD or YYYY-MM-DDTHH:MM[:SS]")))?;
    if d > ctx.now {
        return Err(ctx.bad(format!("{k} darf nicht in der Zukunft liegen"), format!("{k} must not be in the future")));
    }
    Ok(Some(d))
}

/// `original_author` (Freitext, begrenzt, ohne täuschende Zeichen) und `original_date` (Vergangenheit) eines Kommentars.
fn original_args(ctx: &Ctx, a: &Args) -> Result<(Option<String>, Option<String>), ToolError> {
    let author = nonempty(a.opt_str("original_author", MAX_AUTHOR_CHARS)?);
    if let Some(s) = &author {
        if s.chars().any(char::is_control) || crate::commands::names::has_bad_char(s) {
            return Err(ctx.bad("original_author enthält unzulässige Zeichen (Steuer- oder täuschende Zeichen)", "original_author contains characters that are not allowed (control or deceptive characters)"));
        }
    }
    let date = past_arg(ctx, a, "original_date")?.map(|d| d.format(ISO).to_string());
    Ok((author, date))
}

pub(super) fn find_status(ctx: &Ctx, project: i64, name: &str) -> Result<Status, ToolError> {
    let statuses = pl(ctx, list_statuses(ctx.conn, project))?;
    match find_named(&statuses, name, |s| s.id, |s| s.key.as_deref(), |s| s.name.as_deref()) {
        Some(s) => Ok(s.clone()),
        None => Err(not_found_in(ctx, "Der Status", "status", name, statuses.iter().map(|s| status_name(ctx, s)).collect())),
    }
}

/// Anfangsstatus (`status`): muss zum Workflow des Typs gehören; der Weg dorthin wird nicht geprüft.
fn status_arg(ctx: &Ctx, a: &Args, project: i64, ty: &TicketType) -> Result<Option<Status>, ToolError> {
    let Some(sn) = nonempty(a.opt_str("status", MAX_NAME_CHARS)?) else { return Ok(None) };
    let s = find_status(ctx, project, &sn)?;
    if !ty.workflow {
        return Err(ticket_err(ctx.lang, TicketError::NoWorkflow));
    }
    if !pl(ctx, workflow_statuses(ctx.conn, ty.id))?.contains(&s.id) {
        return Err(ticket_err(ctx.lang, TicketError::StatusNotInWorkflow));
    }
    Ok(Some(s))
}

/// `external_id`, `version` und `milestone` auf die Felder des Typs abbilden (`null` leert).
pub(super) fn content_values(ctx: &Ctx, a: &Args, p: &Project, fields: &[Field], values: &mut Vec<(i64, Value)>) -> Result<(), ToolError> {
    if a.has("external_id") {
        let Some(f) = fields.iter().find(|f| f.is_external_id()) else {
            return Err(ctx.bad(
                "Der Ticket-Typ hat kein Feld „Externe Kennung“; zuerst eines anlegen (Projekteinstellungen oder tickets.field.create mit kind external_id).",
                "the ticket type has no External ID field; add one first (project settings or tickets.field.create kind external_id)",
            ));
        };
        let v = match a.get("external_id") {
            None => Value::Null,
            Some(Value::String(s)) if s.trim().chars().count() > crate::planning::fields::MAX_EXTERNAL_ID_CHARS as usize => {
                return Err(ctx.err("too_large", "external_id ist zu lang (höchstens 100 Zeichen)", "external_id is too long (at most 100 characters)"));
            }
            Some(Value::String(s)) => Value::String(s.trim().to_string()),
            Some(Value::Number(n)) => Value::String(n.to_string()),
            Some(_) => return Err(ctx.bad("external_id muss ein Text oder null sein", "external_id must be a string or null")),
        };
        values.retain(|(i, _)| *i != f.id);
        values.push((f.id, v));
    }
    for (param, kind) in [("version", FieldKind::Version), ("milestone", FieldKind::Milestone)] {
        if !a.has(param) {
            continue;
        }
        if !p.use_versions {
            return Err(super::sprints::sprint_err(ctx.lang, SprintError::VersionsDisabled));
        }
        let cands: Vec<&Field> = fields.iter().filter(|f| f.kind == kind).collect();
        let f = match cands.as_slice() {
            [f] => *f,
            [] => return Err(ctx.bad(format!("Der Ticket-Typ hat kein Feld für {param}"), format!("the ticket type has no {param} field"))),
            _ => return Err(ctx.bad(format!("Der Ticket-Typ hat mehrere Felder für {param}: über fields setzen"), format!("the ticket type has several {param} fields: set the one you mean through fields"))),
        };
        let v = match a.get(param) {
            None => Value::Null,
            Some(x) => {
                let needle = match x {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => return Err(ctx.bad(format!("{param} muss ein Name, eine Kennung oder null sein"), format!("{param} must be a name, an id or null"))),
                };
                let list = sp(ctx, if kind == FieldKind::Version { list_versions(ctx.conn, p.id) } else { list_milestones(ctx.conn, p.id) })?;
                let lc = needle.to_lowercase();
                match list.iter().find(|r| r.name.to_lowercase() == lc).or_else(|| needle.parse::<i64>().ok().and_then(|i| list.iter().find(|r| r.id == i))) {
                    Some(r) => json!(r.id),
                    None => {
                        let names = list.iter().map(|r| r.name.clone()).collect();
                        return Err(if kind == FieldKind::Version { not_found_in(ctx, "Die Version", "version", &needle, names) } else { not_found_in(ctx, "Der Meilenstein", "milestone", &needle, names) });
                    }
                }
            }
        };
        values.retain(|(i, _)| *i != f.id);
        values.push((f.id, v));
    }
    Ok(())
}

/// `sprint`: Name oder Kennung eines offenen Sprints; `null` oder `"backlog"` = Backlog. Liefert, ob sich etwas bewegt hat.
fn sprint_assign(ctx: &Ctx, a: &Args, t: &Ticket, p: &Project) -> Result<bool, ToolError> {
    if !a.has("sprint") {
        return Ok(false);
    }
    let moved = match sprint_target(ctx, a, p)? {
        None => sp(ctx, move_tickets_to_backlog_tracked(ctx.conn, &[t.id]))?.0,
        Some(s) => sp(ctx, move_tickets_to_sprint_tracked(ctx.conn, s, &[t.id]))?.0,
    };
    Ok(moved > 0)
}

/// Ziel von `sprint`: Kennung eines offenen Sprints, `None` = Backlog.
pub(super) fn sprint_target(ctx: &Ctx, a: &Args, p: &Project) -> Result<Option<i64>, ToolError> {
    let needle = match a.get("sprint") {
        None => None,
        Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("backlog") => None,
        Some(Value::String(s)) => Some(s.trim().to_string()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(_) => return Err(ctx.bad("sprint muss ein Name, eine Kennung, \"backlog\" oder null sein", "sprint must be a name, an id, \"backlog\" or null")),
    };
    match needle {
        None => {
            if !p.use_sprints {
                return Err(super::sprints::sprint_err(ctx.lang, SprintError::SprintsDisabled));
            }
            Ok(None)
        }
        Some(n) => {
            let all = sp(ctx, list_sprints(ctx.conn, p.id))?;
            let open: Vec<_> = all.iter().filter(|s| s.state != SprintState::Completed).collect();
            let lc = n.to_lowercase();
            let Some(s) = all.iter().find(|s| s.name.to_lowercase() == lc).or_else(|| n.parse::<i64>().ok().and_then(|i| all.iter().find(|s| s.id == i))) else {
                return Err(not_found_in(ctx, "Der Sprint", "sprint", &n, open.iter().map(|s| s.name.clone()).collect()));
            };
            if s.state == SprintState::Completed {
                return Err(ctx.bad(format!("Der Sprint „{}“ ist abgeschlossen", s.name), format!("The sprint “{}” is completed", s.name)));
            }
            Ok(Some(s.id))
        }
    }
}

// ------------------------------------------------------------------ Anlegen

/// Legt ein Ticket mit allen Angaben von `create_ticket` an (ohne Transaktion – der Aufrufer). `refs` = Platzhalter früherer
/// Elemente von `create_tickets` (für `parent`).
fn create_one(ctx: &Ctx, a: &Args, p: &Project, refs: &HashMap<String, i64>) -> Result<Ticket, ToolError> {
    let types = pl(ctx, list_types(ctx.conn, p.id))?;
    let tn = a.req_str("type", MAX_NAME_CHARS)?;
    let Some(ty) = find_named(&types, &tn, |t| t.id, |t| t.key.as_deref(), |t| t.name.as_deref()) else {
        return Err(not_found_in(ctx, "Der Typ", "type", &tn, types.iter().map(|t| t.display(ctx.lang)).collect()));
    };
    let title = a.req_str("title", 1_000)?;
    let mut n = NewTicket::new(p.id, ty.id, &title);
    if let Some(k) = nonempty(a.opt_str("parent", 64)?) {
        n.parent_id = Some(match refs.get(&k) {
            Some(id) => *id,
            None => ticket_by_key_need(ctx, &k, McpLevel::Read)?.id,
        });
    }
    let fields = pl(ctx, list_fields(ctx.conn, ty.id))?;
    n.values = parse_fields(ctx, a, &fields)?;
    builtin_args(ctx, a, &fields, &mut n.values)?;
    content_values(ctx, a, p, &fields, &mut n.values)?;
    let status = status_arg(ctx, a, p.id, ty)?;
    let created = past_arg(ctx, a, "created_at")?;
    let resolved = past_arg(ctx, a, "resolved_at")?;
    if let Some(r) = resolved {
        match created {
            None => return Err(ctx.bad("resolved_at braucht created_at", "resolved_at needs created_at")),
            Some(c) if r < c => return Err(ctx.bad("resolved_at liegt vor created_at", "resolved_at is before created_at")),
            _ => {}
        }
    }
    let (t, _op) = tk(ctx, create_ticket(ctx.conn, &n, &ctx.source))?;
    if let Some(s) = &status {
        let batch = tk(ctx, next_batch(ctx.conn))?;
        tk(ctx, raw_set_status(ctx.conn, t.id, Some(s.id), &ctx.source, batch))?;
    }
    if let Some(c) = created {
        if resolved.is_some() {
            let done = tk(ctx, get_ticket(ctx.conn, t.id))?.status_id.and_then(|s| get_status(ctx.conn, s).ok()).is_some_and(|s| s.category == StatusCategory::Done);
            if !done {
                return Err(ctx.bad("resolved_at braucht einen erledigten Status (status mit der Kategorie Done)", "resolved_at needs a done status (a status of the category Done)"));
            }
        }
        let batch = tk(ctx, next_batch(ctx.conn))?;
        tk(ctx, provenance::mark_imported(ctx.conn, t.id, &c, resolved.as_ref(), &ctx.source, batch))?;
    }
    sprint_assign(ctx, a, &t, p)?;
    tk(ctx, get_ticket(ctx.conn, t.id))
}

pub(super) fn create_ticket_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &CREATE_PARAMS)?;
    let p = project_arg(ctx, &a, "project")?;
    system_check(ctx, &p)?;
    let t = in_tx(ctx, || create_one(ctx, &a, &p, &HashMap::new()))?;
    let text = ctx.tx(format!("{} angelegt: {}", t.key(), quoted(ctx, &t.title)), format!("created {}: {}", t.key(), quoted(ctx, &t.title)));
    wrote(json!({"ticket": with_fields(ctx, &t)?}), text, Some(t.key()))
}

/// Fehler eines Elements von `create_tickets`: Index (und Platzhalter) in Meldung und `details`.
fn item_err(ctx: &Ctx, i: usize, rf: Option<&str>, mut e: ToolError) -> ToolError {
    let at = match rf {
        Some(r) => format!("items[{i}] (ref {r})"),
        None => format!("items[{i}]"),
    };
    e.message = format!("{at}: {}", e.message);
    let mut d = match e.details.take() {
        Some(Value::Object(m)) => m,
        Some(other) => {
            let mut m = Map::new();
            m.insert("detail".into(), other);
            m
        }
        None => Map::new(),
    };
    d.insert("index".into(), json!(i));
    if let Some(r) = rf {
        d.insert("ref".into(), json!(r));
    }
    e.details = Some(Value::Object(d));
    let _ = ctx;
    e
}

/// Platzhalter `ref`: 1–64 Zeichen aus Buchstaben, Ziffern, `_ . : -`; darf nicht wie ein Ticket-Schlüssel aussehen.
fn ref_arg(ctx: &Ctx, a: &Args) -> Result<Option<String>, ToolError> {
    let Some(r) = nonempty(a.opt_str("ref", 64)?) else { return Ok(None) };
    if !r.chars().all(|c| c.is_ascii_alphanumeric() || "_.:-".contains(c)) {
        return Err(ctx.bad("ref: nur Buchstaben, Ziffern und _ . : -", "ref: only letters, digits and _ . : -"));
    }
    let looks_like_key = r.split_once('-').is_some_and(|(p, n)| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric()) && p.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    if looks_like_key {
        return Err(ctx.bad("ref darf nicht wie ein Ticket-Schlüssel aussehen (z. B. „item_1“ statt „PAN-1“ wählen)", "ref must not look like a ticket key (use e.g. “item_1” instead of “PAN-1”)"));
    }
    Ok(Some(r))
}

/// Ziel einer Verknüpfung (`to_ticket` | `url` | `branch` mit `repo`); `to_ticket` darf ein Platzhalter sein.
fn link_target(ctx: &Ctx, a: &Args, refs: &HashMap<String, i64>) -> Result<(TargetKind, Target, String), ToolError> {
    let given = ["to_ticket", "url", "branch"].iter().filter(|k| a.get(k).is_some()).count();
    if given != 1 {
        return Err(ctx.bad("Genau eines von to_ticket, url oder branch angeben", "Give exactly one of to_ticket, url or branch"));
    }
    let r = if let Some(k) = nonempty(a.opt_str("to_ticket", 64)?) {
        match refs.get(&k) {
            Some(id) => (TargetKind::Ticket, Target::Ticket(*id), tk(ctx, get_ticket(ctx.conn, *id))?.key()),
            None => {
                let other = ticket_by_key_need(ctx, &k, McpLevel::Read)?;
                (TargetKind::Ticket, Target::Ticket(other.id), other.key())
            }
        }
    } else if let Some(u) = a.opt_str("url", 2_000)? {
        (TargetKind::Url, Target::Url(u.clone()), short(&u, 80))
    } else {
        let name = a.req_str("branch", MAX_NAME_CHARS)?;
        let repo = a.opt_str("repo", 500)?.unwrap_or_default();
        (TargetKind::Branch, Target::Branch { repo, name: name.clone() }, name)
    };
    if a.get("repo").is_some() && r.0 != TargetKind::Branch {
        return Err(ctx.bad("repo gehört nur zu branch", "repo only goes with branch"));
    }
    Ok(r)
}

fn obj_list<'v>(ctx: &Ctx, a: &'v Args, k: &str, max: usize) -> Result<Vec<&'v Value>, ToolError> {
    match a.get(k) {
        None => Ok(Vec::new()),
        Some(Value::Array(x)) if x.len() > max => Err(ctx.err("too_large", format!("{k}: höchstens {max} Einträge"), format!("{k}: at most {max} entries"))),
        Some(Value::Array(x)) if x.iter().all(Value::is_object) => Ok(x.iter().collect()),
        Some(_) => Err(ctx.bad(format!("{k} muss eine Liste von Objekten sein"), format!("{k} must be a list of objects"))),
    }
}

pub(super) fn create_tickets_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &["project", "items"])?;
    let p = project_arg(ctx, &a, "project")?;
    system_check(ctx, &p)?;
    let items = match a.get("items") {
        Some(Value::Array(x)) if !x.is_empty() => x,
        _ => return Err(ctx.bad("items muss eine nicht leere Liste sein", "items must be a non-empty list")),
    };
    if items.len() > MAX_BATCH {
        return Err(ctx.err("too_large", format!("items: höchstens {MAX_BATCH} Tickets je Aufruf"), format!("items: at most {MAX_BATCH} tickets per call")));
    }
    // Vorprüfung (Review #554): Form und Grenzen aller Elemente (Parameter, ref, Anzahl und Form von comments/links) in
    // einem Durchgang, bevor etwas in die Datenbank geht.
    let mut seen: HashSet<String> = HashSet::new();
    for (i, item) in items.iter().enumerate() {
        let ia = args(ctx, item, &ITEM_PARAMS).map_err(|e| item_err(ctx, i, None, e))?;
        let rf = ref_arg(ctx, &ia).map_err(|e| item_err(ctx, i, None, e))?;
        let at = |e: ToolError| item_err(ctx, i, rf.as_deref(), e);
        if rf.as_ref().is_some_and(|r| !seen.insert(r.clone())) {
            return Err(at(ctx.bad("Dieser ref kommt schon in einem früheren Element vor", "this ref is already used by an earlier item")));
        }
        for c in obj_list(ctx, &ia, "comments", MAX_ITEM_COMMENTS).map_err(at)? {
            args(ctx, c, &COMMENT_PARAMS).map_err(at)?;
        }
        for l in obj_list(ctx, &ia, "links", MAX_ITEM_LINKS).map_err(at)? {
            args(ctx, l, &LINK_PARAMS).map_err(at)?;
        }
    }
    let created: Vec<(Ticket, Option<String>)> = in_tx(ctx, || {
        let mut refs: HashMap<String, i64> = HashMap::new();
        let mut out: Vec<(Ticket, Option<String>)> = Vec::new();
        // 1. Durchgang: Tickets (Eltern nur auf frühere Elemente) und Kommentare
        for (i, item) in items.iter().enumerate() {
            let ia = args(ctx, item, &ITEM_PARAMS).map_err(|e| item_err(ctx, i, None, e))?;
            let rf = ref_arg(ctx, &ia).map_err(|e| item_err(ctx, i, None, e))?;
            let at = |e: ToolError| item_err(ctx, i, rf.as_deref(), e);
            let t = create_one(ctx, &ia, &p, &refs).map_err(at)?;
            for c in obj_list(ctx, &ia, "comments", MAX_ITEM_COMMENTS).map_err(at)? {
                let ca = args(ctx, c, &COMMENT_PARAMS).map_err(at)?;
                let body = ca.req_str("body", MAX_TEXT_CHARS).map_err(at)?;
                let (author, date) = original_args(ctx, &ca).map_err(at)?;
                tk(ctx, add_comment_original(ctx.conn, t.id, &body, author.as_deref(), date.as_deref(), &ctx.source)).map_err(at)?;
            }
            if let Some(r) = &rf {
                refs.insert(r.clone(), t.id);
            }
            out.push((t, rf));
        }
        // 2. Durchgang: Verknüpfungen (Platzhalter auf alle Elemente des Aufrufs)
        for (i, item) in items.iter().enumerate() {
            let ia = args(ctx, item, &ITEM_PARAMS).map_err(|e| item_err(ctx, i, None, e))?;
            let (t, rf) = &out[i];
            let at = |e: ToolError| item_err(ctx, i, rf.as_deref(), e);
            for l in obj_list(ctx, &ia, "links", MAX_ITEM_LINKS).map_err(at)? {
                let la = args(ctx, l, &LINK_PARAMS).map_err(at)?;
                let (kind, target, _shown) = link_target(ctx, &la, &refs).map_err(at)?;
                let lt = pick_link_type(ctx, la.opt_str("type", MAX_NAME_CHARS).map_err(at)?.as_deref(), kind).map_err(at)?;
                tk(ctx, add_link(ctx.conn, t.id, lt.id, target, &ctx.source)).map_err(at)?;
            }
        }
        Ok(out)
    })?;
    let keys: Vec<String> = created.iter().map(|(t, _)| t.key()).collect();
    let range = match (keys.first(), keys.last()) {
        (Some(f), Some(l)) if keys.len() > 1 => format!("{f} … {l}"),
        (Some(f), _) => f.clone(),
        _ => String::new(),
    };
    let n = created.len();
    wrote(
        json!({
            "project": p.key,
            "created": n,
            "tickets": created.iter().enumerate().map(|(i, (t, rf))| json!({"index": i, "key": t.key(), "id": t.id, "ref": rf, "title": t.title})).collect::<Vec<_>>(),
            "note": untrusted(ctx.lang),
        }),
        ctx.tx(format!("{n} Tickets in {} angelegt ({range})", p.key), format!("created {n} tickets in {} ({range})", p.key)),
        keys.first().cloned(),
    )
}

// ------------------------------------------------------------------ Ändern

/// `status_map` {alter Status: neuer Status}: der Eintrag für den aktuellen Status des Tickets (sonst `None` = Startstatus).
fn mapped_status(ctx: &Ctx, a: &Args, t: &Ticket) -> Result<Option<i64>, ToolError> {
    let Some(v) = a.get("status_map") else { return Ok(None) };
    let Some(m) = v.as_object() else {
        return Err(ctx.bad("status_map muss ein Objekt {alter Status: neuer Status} sein", "status_map must be an object {old status: new status}"));
    };
    let mut hit = None;
    for (old, new) in m {
        let from = find_status(ctx, t.project_id, old)?;
        let Some(new) = new.as_str() else {
            return Err(ctx.bad("status_map: die Werte sind Status-Namen", "status_map: the values are status names"));
        };
        let to = find_status(ctx, t.project_id, new)?;
        if Some(from.id) == t.status_id {
            hit = Some(to.id);
        }
    }
    Ok(hit)
}

/// Typwechsel im selben Projekt: keine verlorenen Werte, keine gelöste Hierarchie; Status über `status_map` oder Startstatus.
/// Bei einem Wechsel (`true`) sind `fields`, `description`/`due`/`labels`, `external_id`, `version` und `milestone` schon
/// gesetzt.
fn change_type(ctx: &Ctx, a: &Args, t: &Ticket, p: &Project) -> Result<bool, ToolError> {
    let Some(tn) = nonempty(a.opt_str("type", MAX_NAME_CHARS)?) else {
        if a.has("status_map") {
            return Err(ctx.bad("status_map gehört nur zu type", "status_map only goes with type"));
        }
        return Ok(false);
    };
    let types = pl(ctx, list_types(ctx.conn, t.project_id))?;
    let Some(ty) = find_named(&types, &tn, |t| t.id, |t| t.key.as_deref(), |t| t.name.as_deref()) else {
        return Err(not_found_in(ctx, "Der Typ", "type", &tn, types.iter().map(|t| t.display(ctx.lang)).collect()));
    };
    if ty.id == t.type_id {
        return Ok(false);
    }
    let pv = tk(ctx, change_type_preview(ctx.conn, t.id, ty.id))?;
    if !pv.lost.is_empty() {
        let names: Vec<String> = pv.lost.iter().map(|(f, _)| f.display(ctx.lang)).collect();
        return Err(ToolError {
            code: "bad_args",
            message: ctx.tx(
                format!("Der Typ {} hat keine Entsprechung für diese Felder mit Wert: {} (erst leeren oder einen anderen Typ wählen)", ctx.lang.q(&ty.display(ctx.lang)), names.join(", ")),
                format!("The type {} has no counterpart for these fields with a value: {} (clear them first or pick another type)", ctx.lang.q(&ty.display(ctx.lang)), names.join(", ")),
            ),
            details: Some(json!({"lost_fields": names})),
        });
    }
    if pv.parent_removed || !pv.detached_children.is_empty() {
        return Err(ToolError {
            code: "hierarchy_violation",
            message: ctx.tx(
                "Der Typwechsel würde das Eltern-Ticket oder Kind-Tickets lösen (Hierarchie-Regeln); zuerst parent ändern.",
                "The type change would detach the parent or child tickets (hierarchy rules); change parent first.",
            ),
            details: Some(json!({"parent_removed": pv.parent_removed, "detaches_children": !pv.detached_children.is_empty()})),
        });
    }
    // Werte des Aufrufs gegen die Felder des Zieltyps (Review #554): sie gehen in den Wechsel selbst, damit ein Pflichtfeld
    // des Zieltyps im selben Aufruf gefüllt werden kann (sonst schlüge der Wechsel immer mit `required_missing` fehl).
    let target = pl(ctx, list_fields(ctx.conn, ty.id))?;
    let mut values = parse_fields(ctx, a, &target)?;
    builtin_args(ctx, a, &target, &mut values)?;
    content_values(ctx, a, p, &target, &mut values)?;
    let status = mapped_status(ctx, a, t)?;
    tk(ctx, change_type_to_status(ctx.conn, t.id, ty.id, &values, status, &ctx.source))?;
    Ok(true)
}

/// `rank_before`/`rank_after`: Ticket desselben Projekts. Liefert die Kennung, vor die das Ticket rückt (`None` = ans Ende).
fn rank_target(ctx: &Ctx, a: &Args, t: &Ticket) -> Result<Option<Option<i64>>, ToolError> {
    let before = nonempty(a.opt_str("rank_before", 64)?);
    let after = nonempty(a.opt_str("rank_after", 64)?);
    let (key, is_before) = match (before, after) {
        (Some(_), Some(_)) => return Err(ctx.bad("Nur eines von rank_before oder rank_after angeben", "Give only one of rank_before or rank_after")),
        (Some(k), None) => (k, true),
        (None, Some(k)) => (k, false),
        (None, None) => return Ok(None),
    };
    let other = ticket_by_key_need(ctx, &key, McpLevel::Read)?;
    if other.project_id != t.project_id {
        return Err(ctx.bad("Der Rang gilt nur innerhalb eines Projekts", "Ranks only apply within one project"));
    }
    if other.id == t.id {
        return Ok(None);
    }
    if is_before {
        return Ok(Some(Some(other.id)));
    }
    let order: Vec<i64> = {
        let mut st = ctx.conn.prepare("SELECT id FROM tickets WHERE project_id = ?1 AND id <> ?2 ORDER BY rank, id").map_err(|e| ticket_err(ctx.lang, e.into()))?;
        let rows = st.query_map(rusqlite::params![t.project_id, t.id], |r| r.get(0)).map_err(|e| ticket_err(ctx.lang, e.into()))?;
        rows.collect::<Result<_, _>>().map_err(|e| ticket_err(ctx.lang, e.into()))?
    };
    let next = order.iter().position(|i| *i == other.id).and_then(|p| order.get(p + 1).copied());
    Ok(Some(next))
}

pub(super) fn update_ticket_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &UPDATE_PARAMS)?;
    let t = ticket_arg(ctx, &a, "ticket")?;
    if !UPDATE_CHANGES.iter().any(|k| a.has(k)) {
        return Err(ctx.bad(
            "Nichts zu ändern: title, description, due, labels, fields, parent, type, rank_before/rank_after, version, milestone, sprint oder external_id angeben",
            "Nothing to change: give title, description, due, labels, fields, parent, type, rank_before/rank_after, version, milestone, sprint or external_id",
        ));
    }
    let p = pl(ctx, get_project(ctx.conn, t.project_id))?;
    let changed = in_tx(ctx, || {
        let type_changed = change_type(ctx, &a, &t, &p)?;
        let mut changed = type_changed;
        let t = tk(ctx, get_ticket(ctx.conn, t.id))?;
        let title = match a.get("title") {
            Some(_) => Some(a.req_str("title", 1_000)?),
            None => None,
        };
        // nach einem Typwechsel sind die Werte schon gesetzt (change_type)
        let values = if type_changed {
            Vec::new()
        } else {
            let fields = pl(ctx, list_fields(ctx.conn, t.type_id))?;
            let mut values = parse_fields(ctx, &a, &fields)?;
            builtin_args(ctx, &a, &fields, &mut values)?;
            content_values(ctx, &a, &p, &fields, &mut values)?;
            values
        };
        if title.is_some() || !values.is_empty() {
            changed |= tk(ctx, update_ticket(ctx.conn, t.id, &TicketUpdate { title, values }, &ctx.source))?.is_some();
        }
        if a.has("parent") {
            let parent = match nonempty(a.opt_str("parent", 64)?) {
                Some(k) => Some(ticket_by_key_need(ctx, &k, McpLevel::Read)?.id),
                None => None,
            };
            changed |= tk(ctx, set_parent(ctx.conn, t.id, parent, &ctx.source))?.is_some();
        }
        if let Some(before) = rank_target(ctx, &a, &t)? {
            changed |= tk(ctx, move_rank(ctx.conn, t.id, before))?.is_some();
        }
        changed |= sprint_assign(ctx, &a, &t, &p)?;
        Ok(changed)
    })?;
    let t = tk(ctx, get_ticket(ctx.conn, t.id))?;
    let result = json!({"changed": changed, "ticket": with_fields(ctx, &t)?});
    if !changed {
        return read(result);
    }
    wrote(result, ctx.tx(format!("{} geändert", t.key()), format!("updated {}", t.key())), Some(t.key()))
}

// ------------------------------------------------------------------ Kommentare, Klonen, Verknüpfungen

pub(super) fn add_comment_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &["ticket", "body", "original_author", "original_date"])?;
    let t = ticket_arg(ctx, &a, "ticket")?;
    let body = a.req_str("body", MAX_TEXT_CHARS)?;
    let (author, date) = original_args(ctx, &a)?;
    let (id, _op) = tk(ctx, add_comment_original(ctx.conn, t.id, &body, author.as_deref(), date.as_deref(), &ctx.source))?;
    wrote(json!({"comment_id": id, "ticket": t.key()}), ctx.tx(format!("Kommentar an {}", t.key()), format!("commented on {}", t.key())), Some(t.key()))
}

pub(super) fn clone_ticket_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &["ticket", "with_subtasks", "with_links", "with_comments", "title_suffix"])?;
    let t = ticket_arg(ctx, &a, "ticket")?;
    system_check(ctx, &pl(ctx, get_project(ctx.conn, t.project_id))?)?;
    let mut o = CloneOptions::new(ctx.lang);
    o.include_children = a.opt_bool("with_subtasks")?.unwrap_or(false);
    o.skip_hidden_children = ctx.view.is_some();
    if a.has("title_suffix") {
        o.title_suffix = a.opt_str("title_suffix", 100)?.unwrap_or_default();
    }
    let (links, comments) = (a.opt_bool("with_links")?.unwrap_or(false), a.opt_bool("with_comments")?.unwrap_or(false));
    let keep = |target: &Target| match target {
        Target::Ticket(id) => get_ticket(ctx.conn, *id).is_ok_and(|x| ctx.ticket_visible(&x)),
        _ => true,
    };
    let nt = in_tx(ctx, || {
        let (nt, _op) = tk(ctx, clone_ticket(ctx.conn, t.id, &o, &ctx.source))?;
        tk(ctx, copy_links_and_comments(ctx.conn, t.id, nt.id, links, comments, &keep, &ctx.source))?;
        Ok(nt)
    })?;
    let children = tk(ctx, children_of(ctx.conn, nt.id))?.len();
    wrote(
        json!({"ticket": with_fields(ctx, &nt)?, "source_ticket": t.key(), "children_copied": children}),
        ctx.tx(format!("{} als {} geklont", t.key(), nt.key()), format!("cloned {} as {}", t.key(), nt.key())),
        Some(nt.key()),
    )
}

/// Der Aufruf, der eine gelöste Verknüpfung wiederherstellt.
fn link_undo(ctx: &Ctx, rec: &crate::planning::links::LinkRecord, lt: &LinkType) -> Value {
    let from = get_ticket(ctx.conn, rec.from_ticket_id).map(|t| t.key()).unwrap_or_default();
    let ty = lt.key.clone().unwrap_or_else(|| lt.names(Lang::En).0);
    match &rec.target {
        Target::Ticket(id) => json!({"tool": "link_ticket", "arguments": {"ticket": from, "type": ty, "to_ticket": get_ticket(ctx.conn, *id).map(|t| t.key()).unwrap_or_default()}}),
        Target::Url(u) => json!({"tool": "link_ticket", "arguments": {"ticket": from, "type": ty, "url": u}}),
        Target::Branch { repo, name } if repo.is_empty() => json!({"tool": "link_ticket", "arguments": {"ticket": from, "type": ty, "branch": name}}),
        Target::Branch { repo, name } => json!({"tool": "link_ticket", "arguments": {"ticket": from, "type": ty, "branch": name, "repo": repo}}),
        Target::Terminal(s) => json!({"tool": "link_terminal", "arguments": {"ticket": from, "session": parse_terminal_ref(s)}}),
    }
}

pub(super) fn unlink_ticket_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &["ticket", "link", "type", "to_ticket", "url", "branch", "repo"])?;
    let t = ticket_arg(ctx, &a, "ticket")?;
    let nf = || ctx.err("not_found", format!("Diese Verknüpfung gibt es an {} nicht", t.key()), format!("There is no such link on {}", t.key()));
    let rec = if let Some(id) = a.opt_int("link", 1, i64::MAX)? {
        if ["type", "to_ticket", "url", "branch", "repo"].iter().any(|k| a.has(k)) {
            return Err(ctx.bad("Entweder link (Kennung) oder type mit Ziel angeben, nicht beides", "Give either link (the id) or type with a target, not both"));
        }
        let rec = get_link(ctx.conn, id).map_err(|_| nf())?;
        if rec.from_ticket_id != t.id && rec.target != Target::Ticket(t.id) {
            return Err(nf());
        }
        rec
    } else {
        let (kind, target, _) = link_target(ctx, &a, &HashMap::new())?;
        let lt = pick_link_type(ctx, a.opt_str("type", MAX_NAME_CHARS)?.as_deref(), kind)?;
        let all = tk(ctx, link_records_of(ctx.conn, t.id))?;
        let hit = all.into_iter().find(|r| r.link_type_id == lt.id && ((r.from_ticket_id == t.id && r.target == target) || (lt.symmetric && Target::Ticket(r.from_ticket_id) == target && r.target == Target::Ticket(t.id))));
        hit.ok_or_else(nf)?
    };
    // Sicht: das andere Ende muss der Agent sehen (Ticket, Sitzung) – sonst wie unbekannt.
    let other_visible = |id: i64| get_ticket(ctx.conn, id).is_ok_and(|x| ctx.ticket_visible(&x));
    let visible = (rec.from_ticket_id == t.id || other_visible(rec.from_ticket_id))
        && match &rec.target {
            Target::Ticket(id) => *id == t.id || other_visible(*id),
            Target::Terminal(s) => scope::terminal_visible(ctx, s),
            _ => true,
        };
    if !visible {
        return Err(nf());
    }
    // Rechte (Review #554): eine Verknüpfung, die von einem anderen Ticket ausgeht, gehört zu dessen Projekt – lösen nur
    // mit Steuern auch dort (sonst könnte ein Agent mit Lesen in B die Verknüpfung B-1 → A-1 über A-1 löschen).
    if rec.from_ticket_id != t.id {
        let from = get_ticket(ctx.conn, rec.from_ticket_id).map_err(|_| nf())?;
        ctx.check_project(from.project_id, McpLevel::Control)?;
    }
    let lt = pl(ctx, crate::planning::link_types::get_link_type(ctx.conn, rec.link_type_id))?;
    let undo = link_undo(ctx, &rec, &lt);
    tk(ctx, remove_link(ctx.conn, rec.id, &ctx.source))?;
    let lname = lt.names(ctx.lang).0;
    wrote(
        json!({"removed": true, "link_id": rec.id, "ticket": t.key(), "type": lname, "undo": undo}),
        ctx.tx(format!("Verknüpfung an {} gelöst ({lname})", t.key()), format!("removed a link on {} ({lname})", t.key())),
        Some(t.key()),
    )
}

// ------------------------------------------------------------------ Zeiteinträge, Papierkorb

/// Zeiteintrag eines Agenten (Herkunft Agent, Ticket sichtbar, Steuern). Alles andere: dieselbe Meldung wie unbekannt.
/// `user_too`: mit dem Schalter „Agenten dürfen meine Zeiten ändern“ (#462) auch Einträge des Nutzers.
fn agent_entry(ctx: &Ctx, a: &Args, user_too: bool) -> Result<(TimeEntry, Ticket), ToolError> {
    let id = a.opt_int("entry", 1, i64::MAX)?.ok_or_else(|| ctx.bad("entry (Kennung des Zeiteintrags, siehe get_time_entries) fehlt", "entry (the time entry id, see get_time_entries) is missing"))?;
    let nf = || ctx.err("not_found", format!("Einen änderbaren Zeiteintrag {id} gibt es nicht (Agenten ändern nur von Agenten erfasste Einträge)"), format!("There is no time entry {id} you can change (agents change only entries logged by agents)"));
    let e = get_time_entry(ctx.conn, id).map_err(|_| nf())?;
    let t = get_ticket(ctx.conn, e.ticket_id).map_err(|_| nf())?;
    if !ctx.ticket_visible(&t) {
        return Err(nf());
    }
    match provenance::time_entry_origin(ctx.conn, id) {
        Ok(Some((Origin::Agent, _))) => {}
        Ok(_) if user_too && ctx.view.is_some_and(|v| v.may_change_times) => {}
        _ => return Err(nf()),
    }
    ctx.check_project(t.project_id, McpLevel::Control)?;
    Ok((e, t))
}

pub(super) fn update_time_entry_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &["entry", "duration", "start", "work_kind", "comment"])?;
    let (e, t) = agent_entry(ctx, &a, true)?;
    if !["duration", "start", "work_kind", "comment"].iter().any(|k| a.has(k)) {
        return Err(ctx.bad("Nichts zu ändern: duration, start, work_kind oder comment angeben", "Nothing to change: give duration, start, work_kind or comment"));
    }
    let duration = match a.get("duration") {
        None => None,
        Some(Value::String(s)) if s.chars().count() <= 64 => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(_) => return Err(ctx.bad("duration: z. B. „1h 30m“ (eine bloße Zahl sind Stunden)", "duration: e.g. “1h 30m” (a bare number means hours)")),
    };
    let start = match nonempty(a.opt_str("start", 64)?) {
        Some(s) => Some(StartInput::parse(&s).ok_or_else(|| ctx.bad("start: JJJJ-MM-TT oder JJJJ-MM-TTTHH:MM[:SS]", "start: YYYY-MM-DD or YYYY-MM-DDTHH:MM[:SS]"))?),
        None => None,
    };
    let kinds = pl(ctx, list_work_kinds(ctx.conn, t.project_id))?;
    let work_kind = if a.has("work_kind") {
        match nonempty(a.opt_str("work_kind", MAX_NAME_CHARS)?) {
            None => Some(None),
            Some(n) => match find_named(&kinds, &n, |k| k.id, |k| k.key.as_deref(), |k| k.name.as_deref()) {
                Some(k) => Some(Some(k.id)),
                None => return Err(not_found_in(ctx, "Die Art der Arbeit", "kind of work", &n, kinds.iter().map(|k| k.display(ctx.lang)).collect())),
            },
        }
    } else {
        None
    };
    let comment = if a.has("comment") { Some(a.opt_str("comment", 10_000)?.unwrap_or_default()) } else { None };
    let op = tk(ctx, edit_time_entry(ctx.conn, e.id, &TimeEdit { duration, start, work_kind, comment }, &ctx.source))?;
    let e = tk(ctx, get_time_entry(ctx.conn, e.id))?;
    let result = json!({"changed": op.is_some(), "entry": time_entry_json(ctx, &e, &kinds), "ticket": t.key()});
    if op.is_none() {
        return read(result);
    }
    let mut d = wrote(result, ctx.tx(format!("Zeiteintrag an {} geändert", t.key()), format!("changed a time entry on {}", t.key())), Some(t.key()))?;
    if let Some(c) = d.change.as_mut() {
        c.undo = op;
    }
    Ok(d)
}

pub(super) fn delete_time_entry_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &["entry"])?;
    scope::deletes_allowed(ctx)?;
    let (e, t) = agent_entry(ctx, &a, false)?;
    let kinds = pl(ctx, list_work_kinds(ctx.conn, t.project_id))?;
    let mut undo_args = json!({"ticket": t.key(), "duration": format!("{}m", e.minutes), "start": e.start});
    if let Some(k) = e.work_kind_id.and_then(|k| kinds.iter().find(|w| w.id == k)) {
        undo_args["work_kind"] = json!(k.key.clone().unwrap_or_else(|| k.display(Lang::En)));
    }
    if !e.comment.is_empty() {
        undo_args["comment"] = json!(e.comment);
    }
    tk(ctx, delete_time_entry(ctx.conn, e.id, &ctx.source))?;
    let mut d = wrote(
        json!({"deleted": true, "entry_id": e.id, "ticket": t.key(), "undo": {"tool": "log_time", "arguments": undo_args}}),
        ctx.tx(format!("Zeiteintrag an {} gelöscht", t.key()), format!("deleted a time entry on {}", t.key())),
        Some(t.key()),
    )?;
    // Der Nutzer kann es zurückholen (#462).
    if let Some(c) = d.change.as_mut() {
        c.undo = Some(crate::planning::ops::TicketOp::Time { entry: e, present: false, source: ctx.source.clone() });
    }
    Ok(d)
}

pub(super) fn restore_ticket_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &["ticket"])?;
    let key = a.req_str("ticket", 64)?;
    let nf = || ctx.err("not_found", format!("Ticket „{key}“ gibt es nicht"), format!("There is no ticket “{key}”"));
    let t = match ticket_by_key(ctx.conn, &key) {
        Ok(t) if ctx.view.is_some() && (t.private || !ctx.project_visible(t.project_id)) => return Err(nf()),
        Ok(t) => t,
        Err(e) if e.is_not_found() => return Err(nf()),
        Err(e) => return Err(ticket_err(ctx.lang, e)),
    };
    // Unter Steuern (Review #554): ein Ticket im Papierkorb antwortet wie ein unbekanntes – sonst verriete `forbidden`,
    // dass es den Schlüssel im Papierkorb gibt. Sichtbare Tickets dürfen `forbidden` sagen (der Agent sieht sie ohnehin).
    if ctx.level_in(t.project_id) < McpLevel::Control {
        if t.trashed {
            return Err(nf());
        }
        ctx.check_project(t.project_id, McpLevel::Control)?;
    }
    // Die Todo-Liste (System-Projekt) ist im Expertenmodus schreibgeschützt – wie bei delete_ticket.
    system_check(ctx, &pl(ctx, get_project(ctx.conn, t.project_id))?)?;
    if !t.trashed {
        return Err(ctx.bad(format!("{} liegt nicht im Papierkorb", t.key()), format!("{} is not in the trash", t.key())));
    }
    tk(ctx, acc::restore_ticket(ctx.conn, t.id, &ctx.source))?;
    let t = tk(ctx, get_ticket(ctx.conn, t.id))?;
    wrote(json!({"restored": true, "ticket": with_fields(ctx, &t)?}), ctx.tx(format!("{} aus dem Papierkorb geholt", t.key()), format!("restored {} from the trash", t.key())), Some(t.key()))
}

// ------------------------------------------------------------------ Ausgabe

/// Import-Angaben und externe Kennung eines Tickets für `ticket_json`.
pub(super) fn ticket_extra(ctx: &Ctx, t: &Ticket, out: &mut Value) {
    let info = provenance::import_info(ctx.conn, t.id).unwrap_or_default();
    out["imported"] = json!(info.imported());
    out["imported_at"] = json!(info.imported_at);
    out["resolved_at"] = json!(info.resolved_at);
    let ext = list_fields(ctx.conn, t.type_id).ok().and_then(|fs| fs.into_iter().find(|f| f.is_external_id()));
    let (id, url) = match ext.and_then(|f| crate::planning::values::get_value(ctx.conn, t.id, &f).ok().flatten().and_then(|v| v.as_str().map(str::to_string)).map(|v| (f, v))) {
        Some((f, v)) => (Some(v.clone()), crate::planning::fields::external_url(&f.options, &v)),
        None => (None, None),
    };
    out["external_id"] = json!(id);
    out["external_url"] = json!(url);
}

/// `get_ticket` mit `history: true`: Verlauf seitenweise (neueste zuerst), nach der Sicht gefiltert.
pub(super) fn history_page(ctx: &Ctx, entries: &[crate::planning::history::HistoryEntry], page: i64, limit: i64) -> Value {
    let total = entries.len() as i64;
    let pages = ((total + limit - 1) / limit).max(1);
    let items: Vec<Value> = entries
        .iter()
        .rev()
        .skip(((page - 1) * limit) as usize)
        .take(limit as usize)
        .map(|e| {
            let import = matches!(&e.field, crate::planning::history::HistoryField::Other(s) if s == "imported");
            json!({
                "id": e.id,
                "at": e.at,
                "source": if import { "import" } else { e.source.kind.as_str() },
                "by": e.source.kind.as_str(),
                "source_detail": e.source.detail,
                "field": e.field.as_column(),
                "change": short(&scope::history_change(ctx, e), 300),
            })
        })
        .collect();
    json!({"entries": items, "page": page, "pages": pages, "limit": limit, "total": total})
}
