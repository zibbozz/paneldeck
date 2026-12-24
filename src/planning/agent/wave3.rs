//! Tickets und Zeiten für Agenten, Welle 3 (#462, 3.18.0): `bulk_update_tickets`, `list_time_entries` und die Vorschau
//! `dry_run` der schreibenden Werkzeuge.
//!
//! * `bulk_update_tickets`: bis zu 100 Tickets (Schlüssel oder Abfrage), dieselben Änderungen für alle, auf Wunsch ein
//!   Übergang. Ganz oder gar nicht: Geht es bei einem Ticket nicht, ändert sich keins, und die Antwort nennt die Fehler
//!   aller Tickets. Ein Erfolg ist **eine** Aktion im Verlauf (eine `batch`-Nummer) und ein Schritt „Rückgängig“.
//! * `dry_run`: das Werkzeug läuft in einem SAVEPOINT, der immer zurückgenommen wird – Prüfungen und Folgen sind damit genau
//!   die echten, und Datenbank, Verlauf und Zähler bleiben, wie sie waren.

use super::content::{content_values, in_tx, sp, sprint_target};
use super::*;
use crate::mcp::McpLevel;
use crate::planning::history::history_since;
use crate::planning::ops::TicketOp;
use crate::planning::projects::get_project;
use crate::planning::sprints::membership::{move_tickets_to_backlog_tracked, move_tickets_to_sprint_tracked};
use crate::planning::tickets::set_parent;
use crate::planning::time_entries::get_time_entry;
use chrono::NaiveDate;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

pub const BULK: &str = "bulk_update_tickets";
pub const LIST_TIME: &str = "list_time_entries";
/// Höchstens so viele Tickets je `bulk_update_tickets`.
pub const MAX_TICKETS: usize = 100;
/// Längster Zeitraum von `list_time_entries` in Tagen und Höchstzahl der Einträge je Seite.
pub const MAX_DAYS: i64 = 92;
pub const MAX_ENTRIES: i64 = 200;
/// Höchstens so viele Änderungen nennt eine Vorschau einzeln.
const MAX_CHANGES: usize = 200;

/// Werkzeuge mit `dry_run` (alle schreibenden für Tickets und Zeiten).
pub const DRY_RUN: [&str; 16] = [
    "create_ticket",
    "create_tickets",
    "update_ticket",
    "transition_ticket",
    "add_comment",
    "update_comment",
    "delete_comment",
    "delete_ticket",
    "restore_ticket",
    "clone_ticket",
    "link_ticket",
    "unlink_ticket",
    "log_time",
    "update_time_entry",
    "delete_time_entry",
    BULK,
];

const CHANGE_PARAMS: [&str; 9] = ["fields", "description", "due", "labels", "parent", "version", "milestone", "sprint", "title"];

fn db<T>(ctx: &Ctx, r: rusqlite::Result<T>) -> Result<T, ToolError> {
    r.map_err(|e| ticket_err(ctx.lang, e.into()))
}

fn last_history(ctx: &Ctx) -> Result<i64, ToolError> {
    db(ctx, ctx.conn.query_row("SELECT COALESCE(MAX(id), 0) FROM history", [], |r| r.get(0)))
}

// ------------------------------------------------------------------ dry_run

/// `dry_run` aus den Argumenten nehmen: (Vorschau?, übrige Argumente). Ein Werkzeug ohne Vorschau lehnt `true` ab, statt zu
/// schreiben.
pub(super) fn take_dry_run<'v>(ctx: &Ctx, tool: &str, v: &'v Value) -> Result<(bool, Cow<'v, Value>), ToolError> {
    let on = match v.get("dry_run") {
        None => return Ok((false, Cow::Borrowed(v))),
        Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ctx.bad("dry_run muss true oder false sein", "dry_run must be true or false")),
    };
    if !DRY_RUN.contains(&tool) {
        if on {
            return Err(ctx.bad("Dieses Werkzeug kennt dry_run nicht – nichts wurde ausgeführt.", "This tool has no dry_run – nothing was executed."));
        }
        return Ok((false, Cow::Borrowed(v)));
    }
    let mut rest = v.clone();
    if let Some(m) = rest.as_object_mut() {
        m.remove("dry_run");
    }
    Ok((on, Cow::Owned(rest)))
}

/// `f` ausführen, beschreiben und immer zurücknehmen.
pub(super) fn preview(ctx: &Ctx, f: impl FnOnce() -> R) -> R {
    db(ctx, ctx.conn.execute_batch("SAVEPOINT agent_dry_run"))?;
    let out = (|| {
        let before = last_history(ctx)?;
        let done = f()?;
        let entries = tk(ctx, history_since(ctx.conn, before, None))?;
        let visible: Vec<_> = entries.iter().filter(|e| scope::history_visible(ctx, e)).collect();
        let changes: Vec<Value> = visible
            .iter()
            .take(MAX_CHANGES)
            .map(|e| json!({"ticket": get_ticket(ctx.conn, e.ticket_id).ok().map(|t| t.key()), "field": e.field.as_column(), "change": scope::history_change(ctx, e)}))
            .collect();
        read(json!({
            "dry_run": true,
            "would_change": done.change.is_some(),
            "summary": done.change.as_ref().map(|c| c.text.clone()),
            "changes": changes,
            "changes_truncated": visible.len() > MAX_CHANGES,
            "preview": done.result,
            "note": format!(
                "{} {}",
                ctx.tx("Nichts wurde geändert. Kennungen neuer Einträge in preview sind nicht vergeben.", "Nothing was changed. Ids of new entries in preview are not assigned."),
                untrusted(ctx.lang)
            ),
        }))
    })();
    // Auch bei einem Fehler: nichts bleibt.
    let undone = ctx.conn.execute_batch("ROLLBACK TO agent_dry_run; RELEASE agent_dry_run");
    db(ctx, undone)?;
    out
}

// ------------------------------------------------------------------ bulk_update_tickets

/// Tickets des Aufrufs: Liste von Schlüsseln (ohne Doppelte) oder Abfrage.
fn bulk_keys(ctx: &Ctx, a: &Args) -> Result<Vec<String>, ToolError> {
    let too_many = |n: String| ctx.err("too_large", format!("{n} Tickets – höchstens {MAX_TICKETS} je Aufruf, nichts wurde geändert"), format!("{n} tickets – at most {MAX_TICKETS} per call, nothing was changed"));
    match (a.has("tickets"), a.has("query")) {
        (true, true) | (false, false) => Err(ctx.bad("Entweder tickets (Liste von Schlüsseln) oder query (Abfrage) angeben", "Give either tickets (a list of keys) or query")),
        (true, false) => {
            if let Some(Value::Array(x)) = a.get("tickets")
                && x.len() > MAX_TICKETS
            {
                return Err(too_many(x.len().to_string()));
            }
            let mut seen = HashSet::new();
            let list: Vec<String> = a.str_list("tickets", MAX_TICKETS, 64)?.into_iter().map(|k| k.trim().to_uppercase()).filter(|k| !k.is_empty() && seen.insert(k.clone())).collect();
            if list.is_empty() {
                return Err(ctx.bad("tickets ist leer", "tickets is empty"));
            }
            Ok(list)
        }
        (false, true) => {
            let q = a.req_str("query", crate::planning::search::MAX_QUERY_CHARS)?;
            let page = query::run(ctx, None, &q, MAX_TICKETS as i64, 0, false)?.result;
            let total = page["total"].as_u64().unwrap_or(0) as usize;
            if total > MAX_TICKETS {
                return Err(too_many(total.to_string()));
            }
            Ok(page["tickets"].as_array().into_iter().flatten().filter_map(|t| t["key"].as_str().map(str::to_string)).collect())
        }
    }
}

/// Die Änderungen an einem Ticket; liefert die Operationen (leer = nichts geändert).
fn bulk_one(ctx: &Ctx, key: &str, changes: Option<&Value>, transition: Option<&Value>) -> Result<Vec<TicketOp>, ToolError> {
    let t = ticket_by_key_need(ctx, key, McpLevel::Control)?;
    let p = pl(ctx, get_project(ctx.conn, t.project_id))?;
    content::system_check(ctx, &p)?;
    let mut ops = Vec::new();
    if let Some(c) = changes {
        let a = args(ctx, c, &CHANGE_PARAMS)?;
        if a.has("title") {
            return Err(ctx.bad("title gibt es hier nicht (jedes Ticket hat seinen eigenen)", "title is not available here (every ticket has its own)"));
        }
        let fields = pl(ctx, list_fields(ctx.conn, t.type_id))?;
        let mut values = parse_fields(ctx, &a, &fields)?;
        builtin_args(ctx, &a, &fields, &mut values)?;
        content_values(ctx, &a, &p, &fields, &mut values)?;
        if !values.is_empty() {
            ops.extend(tk(ctx, update_ticket(ctx.conn, t.id, &TicketUpdate { title: None, values }, &ctx.source))?);
        }
        if a.has("parent") {
            let parent = match a.opt_str("parent", 64)?.filter(|k| !k.trim().is_empty()) {
                Some(k) => Some(ticket_by_key_need(ctx, k.trim(), McpLevel::Read)?.id),
                None => None,
            };
            ops.extend(tk(ctx, set_parent(ctx.conn, t.id, parent, &ctx.source))?);
        }
        if a.has("sprint") {
            let change = match sprint_target(ctx, &a, &p)? {
                Some(s) => sp(ctx, move_tickets_to_sprint_tracked(ctx.conn, s, &[t.id]))?.1,
                None => sp(ctx, move_tickets_to_backlog_tracked(ctx.conn, &[t.id]))?.1,
            };
            ops.extend(change.map(TicketOp::Sprint));
        }
    }
    if let Some(tr) = transition {
        let a = args(ctx, tr, &["status", "fields"])?;
        let target = content::find_status(ctx, t.project_id, &a.req_str("status", MAX_NAME_CHARS)?)?;
        let fields = pl(ctx, list_fields(ctx.conn, t.type_id))?;
        let values = parse_fields(ctx, &a, &fields)?;
        ops.extend(tk(ctx, transition_ticket(ctx.conn, t.id, target.id, &values, &ctx.source))?);
    }
    Ok(ops)
}

pub(super) fn bulk_update_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &["tickets", "query", "changes", "transition", "dry_run"])?;
    let object = |k: &str| match a.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(o @ Value::Object(m)) if !m.is_empty() => Ok(Some(o)),
        Some(_) => Err(ctx.bad(format!("{k} muss ein nicht leeres Objekt sein"), format!("{k} must be a non-empty object"))),
    };
    let (changes, transition) = (object("changes")?, object("transition")?);
    if changes.is_none() && transition.is_none() {
        return Err(ctx.bad("Nichts zu ändern: changes und/oder transition angeben", "Nothing to change: give changes and/or transition"));
    }
    // Form der Änderungen einmal vorab: ein Tippfehler meldet sich nicht hundertmal.
    if let Some(c) = changes {
        args(ctx, c, &CHANGE_PARAMS)?;
    }
    if let Some(t) = transition {
        args(ctx, t, &["status", "fields"])?;
    }
    let keys = bulk_keys(ctx, &a)?;
    let (ops, changed, batch) = in_tx(ctx, || {
        let before = last_history(ctx)?;
        let mut ops = Vec::new();
        let mut changed = Vec::new();
        let mut errors: Vec<(String, ToolError)> = Vec::new();
        for key in &keys {
            // Je Ticket ein eigener Schritt: nach einem Fehler werden die übrigen trotzdem geprüft.
            match in_tx(ctx, || bulk_one(ctx, key, changes, transition)) {
                Ok(o) => {
                    if !o.is_empty() {
                        changed.push(key.clone());
                    }
                    ops.extend(o);
                }
                Err(e) => errors.push((key.clone(), e)),
            }
        }
        if let Some((key, first)) = errors.first() {
            let n = errors.len();
            let list: Vec<Value> = errors.iter().map(|(k, e)| json!({"ticket": k, "code": e.code, "message": crate::mcp::errors::strip(&e.message), "details": e.details})).collect();
            return Err(ToolError {
                code: first.code,
                message: ctx.tx(
                    format!("Nichts geändert: {n} von {} Tickets lassen sich nicht ändern. {key}: {}", keys.len(), first.message),
                    format!("Nothing was changed: {n} of {} tickets cannot be changed. {key}: {}", keys.len(), first.message),
                ),
                details: Some(json!({"errors": list})),
            });
        }
        // Eine Aktion im Verlauf: alle Einträge dieses Aufrufs bekommen dieselbe Nummer.
        let batch: Option<i64> = db(ctx, ctx.conn.query_row("SELECT MIN(batch) FROM history WHERE id > ?1", [before], |r| r.get(0)))?;
        if let Some(b) = batch {
            db(ctx, ctx.conn.execute("UPDATE history SET batch = ?1 WHERE id > ?2", [b, before]))?;
        }
        Ok((ops, changed, batch))
    })?;
    let done: HashSet<&String> = changed.iter().collect();
    let result = json!({
        "changed": changed.len(),
        "unchanged": keys.len() - changed.len(),
        "tickets": keys.iter().map(|k| json!({"ticket": k, "changed": done.contains(k)})).collect::<Vec<_>>(),
        "batch": batch,
    });
    if changed.is_empty() {
        return read(result);
    }
    let n = changed.len();
    let mut d = wrote(result, ctx.tx(format!("{n} Tickets geändert"), format!("updated {n} tickets")), changed.first().cloned())?;
    if let Some(c) = d.change.as_mut() {
        c.undo = TicketOp::combine(ops);
    }
    Ok(d)
}

// ------------------------------------------------------------------ list_time_entries

pub(super) fn list_time_tool(ctx: &Ctx, v: &Value) -> R {
    let a = args(ctx, v, &["from", "to", "project", "ticket", "work_kind", "limit", "offset"])?;
    let day = |k: &str| -> Result<NaiveDate, ToolError> {
        let s = a.req_str(k, 32)?;
        match StartInput::parse(&s) {
            Some(StartInput::Date(d)) => Ok(d),
            _ => Err(ctx.bad(format!("{k}: Datum JJJJ-MM-TT"), format!("{k}: date YYYY-MM-DD"))),
        }
    };
    let (from, to) = (day("from")?, day("to")?);
    if to < from {
        return Err(ctx.bad("to liegt vor from", "to is before from"));
    }
    if (to - from).num_days() >= MAX_DAYS {
        return Err(ctx.err("too_large", format!("Höchstens {MAX_DAYS} Tage je Aufruf"), format!("At most {MAX_DAYS} days per call")));
    }
    let limit = a.opt_int("limit", 1, MAX_ENTRIES)?.unwrap_or(50);
    let offset = a.opt_int("offset", 0, i64::from(i32::MAX))?.unwrap_or(0);
    let project = if a.has("project") { Some(project_arg(ctx, &a, "project")?.id) } else { None };
    let ticket = if a.has("ticket") { Some(ticket_arg(ctx, &a, "ticket")?.id) } else { None };
    let kind = a.opt_str("work_kind", MAX_NAME_CHARS)?.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
    let rows: Vec<(i64, i64)> = db(ctx, (|| {
        let mut st = ctx.conn.prepare(
            "SELECT e.id, e.ticket_id FROM time_entries e JOIN tickets t ON t.id = e.ticket_id
             WHERE substr(e.start, 1, 10) BETWEEN ?1 AND ?2 AND (?3 IS NULL OR t.project_id = ?3) AND (?4 IS NULL OR e.ticket_id = ?4)
             ORDER BY e.start, e.id",
        )?;
        st.query_map(rusqlite::params![from.format("%Y-%m-%d").to_string(), to.format("%Y-%m-%d").to_string(), project, ticket], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    })())?;
    // Sichtbarkeit je Ticket einmal bestimmen; Arten der Arbeit je Projekt.
    let mut tickets: HashMap<i64, Option<Ticket>> = HashMap::new();
    let mut kinds: HashMap<i64, Vec<super::super::work_kinds::WorkKind>> = HashMap::new();
    let mut by_day: BTreeMap<String, u64> = BTreeMap::new();
    let mut by_ticket: BTreeMap<(String, i64), u64> = BTreeMap::new();
    let (mut total, mut minutes) = (0i64, 0u64);
    let mut out = Vec::new();
    let mut kind_known = kind.is_none();
    for (id, tid) in rows {
        let Some(t) = tickets.entry(tid).or_insert_with(|| get_ticket(ctx.conn, tid).ok().filter(|t| ctx.ticket_visible(t))) else { continue };
        if !kinds.contains_key(&t.project_id) {
            kinds.insert(t.project_id, pl(ctx, list_work_kinds(ctx.conn, t.project_id))?);
        }
        let ks = &kinds[&t.project_id];
        let e = tk(ctx, get_time_entry(ctx.conn, id))?;
        if let Some(k) = &kind {
            let hit = find_named(ks, k, |w| w.id, |w| w.key.as_deref(), |w| w.name.as_deref()).map(|w| w.id);
            kind_known |= hit.is_some();
            if hit.is_none() || e.work_kind_id != hit {
                continue;
            }
        }
        *by_day.entry(e.start.get(..10).unwrap_or("").to_string()).or_default() += u64::from(e.minutes);
        *by_ticket.entry((t.key(), t.id)).or_default() += u64::from(e.minutes);
        minutes += u64::from(e.minutes);
        if total >= offset && total < offset + limit {
            let mut j = time_entry_json(ctx, &e, ks);
            j["ticket"] = json!(t.key());
            out.push(j);
        }
        total += 1;
    }
    let text = |m: u64| duration_text(ctx, u32::try_from(m).unwrap_or(u32::MAX));
    let next = offset + out.len() as i64;
    let mut result = json!({
        "from": from.to_string(),
        "to": to.to_string(),
        "entries": out,
        "total": total,
        "limit": limit,
        "offset": offset,
        "next_offset": (next < total && next > offset).then_some(next),
        "total_minutes": minutes,
        "total_duration": text(minutes),
        "by_day": by_day.iter().map(|(d, m)| json!({"day": d, "minutes": m, "duration": text(*m)})).collect::<Vec<_>>(),
        "by_ticket": by_ticket.iter().take(MAX_ENTRIES as usize).map(|((k, _), m)| json!({"ticket": k, "minutes": m, "duration": text(*m)})).collect::<Vec<_>>(),
        "by_ticket_truncated": by_ticket.len() > MAX_ENTRIES as usize,
        "note": untrusted(ctx.lang),
    });
    if !kind_known && total == 0 {
        result["hint"] = json!(ctx.tx("Diese Art der Arbeit gibt es in den gefundenen Projekten nicht (siehe get_project).", "This kind of work does not exist in the projects found (see get_project)."));
    }
    read(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{AccessMap, AgentAccess, AreaLevel, Caller, TicketAccess};
    use crate::planning::history::history_of;
    use crate::planning::tickets::fixture::Fx;
    use crate::planning::time_entries::log_time;

    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 11, 14).unwrap().and_hms_opt(12, 0, 0).unwrap()
    }

    fn ctx(f: &Fx) -> Ctx<'_> {
        Ctx { conn: &f.c, lang: Lang::En, source: Source::agent("Builder"), now: now(), view: None, need: Default::default() }
    }

    fn ok(f: &Fx, tool: &str, v: Value) -> Done {
        call(&ctx(f), tool, &v, true).unwrap_or_else(|e| panic!("{tool}: {e:?}"))
    }

    fn fail(f: &Fx, tool: &str, v: Value) -> ToolError {
        call(&ctx(f), tool, &v, true).expect_err(tool)
    }

    /// Inhalt aller Tabellen, die ein Aufruf ändern könnte (auch Zähler).
    fn dump(f: &Fx) -> String {
        let mut out = String::new();
        let tables: Vec<String> = f.c.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        for t in tables {
            let Ok(mut st) = f.c.prepare(&format!("SELECT * FROM \"{t}\"")) else { continue };
            let n = st.column_count();
            let rows: Vec<String> = st.query_map([], |r| Ok((0..n).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join("|"))).unwrap().map(Result::unwrap).collect();
            out.push_str(&format!("{t}\n{}\n", rows.join("\n")));
        }
        out
    }

    fn view(f: &Fx, level: AreaLevel) -> crate::access::AgentView {
        let mut m = AccessMap { global: McpLevel::Control, general: AgentAccess::AS_BEFORE, ..Default::default() };
        m.projects.insert(1, AgentAccess { level, for_all: false });
        m.tickets.insert(f.project, TicketAccess { link: Some(1), own: AgentAccess::LOCKED, system: false });
        m.view(Caller::Home(1), false, false)
    }

    #[test]
    fn bulk_is_one_action_and_one_undo_step() {
        let f = Fx::new();
        let (a, b) = (f.mk(f.task, "A"), f.mk(f.task, "B"));
        let before = history_of(&f.c, a.id).unwrap().len();
        let d = ok(&f, BULK, json!({"tickets": [a.key(), b.key(), a.key().to_lowercase()], "changes": {"labels": ["bulk"], "due": "2026-12-01"}}));
        assert_eq!((d.result["changed"].as_u64(), d.result["unchanged"].as_u64()), (Some(2), Some(0)), "{}", d.result);
        let batches: HashSet<i64> = [a.id, b.id].iter().flat_map(|i| history_of(&f.c, *i).unwrap().into_iter().skip(before).map(|e| e.batch)).collect();
        assert_eq!(batches.len(), 1, "eine Nummer für alles");
        // Rückgängig nimmt alles zurück
        use crate::undo::Op;
        let undo = d.change.unwrap().undo.expect("ein Schritt");
        undo.inverse().apply(&f.c).unwrap();
        for t in [&a, &b] {
            let r = ok(&f, "get_ticket", json!({"ticket": t.key()})).result;
            assert!(r["ticket"]["due"].is_null() && r["ticket"]["labels"].as_array().is_none_or(|l| l.is_empty()), "{r}");
        }
        // noch einmal dasselbe: nichts geändert, kein Hinweis
        ok(&f, BULK, json!({"tickets": [a.key()], "changes": {"due": "2026-12-01"}}));
        let d = ok(&f, BULK, json!({"tickets": [a.key()], "changes": {"due": "2026-12-01"}}));
        assert!(d.change.is_none() && d.result["changed"] == 0);
    }

    #[test]
    fn bulk_changes_all_or_nothing_and_lists_every_error() {
        let f = Fx::new();
        let (a, b) = (f.mk(f.task, "A"), f.mk(f.task, "B"));
        let before = dump(&f);
        let e = fail(&f, BULK, json!({"tickets": [a.key(), "PAN-998", b.key(), "PAN-999"], "changes": {"due": "2026-12-01"}}));
        assert_eq!(e.code, "not_found");
        let errs = e.details.unwrap()["errors"].as_array().unwrap().clone();
        assert_eq!(errs.iter().map(|x| x["ticket"].as_str().unwrap()).collect::<Vec<_>>(), ["PAN-998", "PAN-999"]);
        assert_eq!(dump(&f), before, "nichts geändert");
        for (bad, code) in [
            (json!({"tickets": [a.key()]}), "bad_args"),
            (json!({"changes": {"due": null}}), "bad_args"),
            (json!({"tickets": [a.key()], "query": "x", "changes": {"due": null}}), "bad_args"),
            (json!({"tickets": [], "changes": {"due": null}}), "bad_args"),
            (json!({"tickets": [a.key()], "changes": {"nope": 1}}), "bad_args"),
            (json!({"tickets": [a.key()], "changes": {"title": "x"}}), "bad_args"),
            (json!({"tickets": vec![a.key(); 101], "changes": {"due": null}}), "too_large"),
        ] {
            assert_eq!(fail(&f, BULK, bad.clone()).code, code, "{bad}");
        }
        assert_eq!(dump(&f), before);
    }

    #[test]
    fn bulk_needs_control_in_every_project() {
        let f = Fx::new();
        let a = f.mk(f.task, "A");
        for (level, code) in [(AreaLevel::Read, "forbidden"), (AreaLevel::Off, "not_found")] {
            let v = view(&f, level);
            let c = Ctx { view: Some(&v), ..ctx(&f) };
            let got = call(&c, BULK, &json!({"tickets": [a.key()], "changes": {"due": "2026-12-01"}}), true).unwrap_err();
            assert!(got.code == code || got.code == crate::access::LOCKED_CODE, "{level:?}: {got:?}");
        }
        let v = view(&f, AreaLevel::Control);
        let c = Ctx { view: Some(&v), ..ctx(&f) };
        assert!(call(&c, BULK, &json!({"tickets": [a.key()], "changes": {"due": "2026-12-01"}}), true).is_ok());
    }

    #[test]
    fn bulk_takes_a_query_and_a_transition() {
        let f = Fx::new();
        f.mk(f.task, "Login one");
        f.mk(f.task, "Login two");
        f.mk(f.task, "Other");
        let statuses = ok(&f, "get_project", json!({"project": "PAN"})).result;
        assert!(statuses.is_object());
        let d = ok(&f, BULK, json!({"query": "text ~ \"Login\"", "changes": {"due": "2026-12-24"}}));
        assert_eq!(d.result["changed"], 2, "{}", d.result);
        let e = fail(&f, BULK, json!({"query": "text ~ \"Login\"", "transition": {"status": "no such status"}}));
        assert_eq!((e.code, e.details.unwrap()["errors"].as_array().unwrap().len()), ("not_found", 2));
    }

    /// `dry_run` ändert weder Datenbank noch Verlauf noch Zähler – für jedes Werkzeug, das es anbietet.
    #[test]
    fn dry_run_leaves_no_trace_in_any_table() {
        let f = Fx::new();
        let (a, b) = (f.mk(f.task, "A"), f.mk(f.task, "B"));
        let entry = ok(&f, "log_time", json!({"ticket": a.key(), "duration": "1h"})).result["entry"]["id"].clone();
        let comment = ok(&f, "add_comment", json!({"ticket": a.key(), "body": "c"})).result["comment"]["id"].clone();
        let link = ok(&f, "link_ticket", json!({"ticket": a.key(), "to_ticket": b.key()})).result["link_id"].clone();
        let gone = f.mk(f.task, "gone");
        ok(&f, "delete_ticket", json!({"ticket": gone.key()}));
        let before = dump(&f);
        let calls = [
            ("create_ticket", json!({"project": "PAN", "type": "task", "title": "N"})),
            ("create_tickets", json!({"project": "PAN", "items": [{"type": "task", "title": "N"}]})),
            ("update_ticket", json!({"ticket": a.key(), "title": "Z"})),
            ("add_comment", json!({"ticket": a.key(), "body": "x"})),
            ("update_comment", json!({"comment": comment, "body": "y"})),
            ("delete_comment", json!({"comment": comment})),
            ("delete_ticket", json!({"ticket": b.key()})),
            ("restore_ticket", json!({"ticket": gone.key()})),
            ("clone_ticket", json!({"ticket": a.key()})),
            ("link_ticket", json!({"ticket": b.key(), "to_ticket": a.key(), "type": "blocks"})),
            ("unlink_ticket", json!({"ticket": a.key(), "link": link})),
            ("log_time", json!({"ticket": a.key(), "duration": "2h"})),
            ("update_time_entry", json!({"entry": entry, "duration": "3h"})),
            ("delete_time_entry", json!({"entry": entry})),
            (BULK, json!({"tickets": [a.key(), b.key()], "changes": {"due": "2026-12-01"}})),
        ];
        for (tool, mut v) in calls {
            assert!(DRY_RUN.contains(&tool), "{tool}");
            v["dry_run"] = json!(true);
            let d = ok(&f, tool, v);
            assert!(d.change.is_none(), "{tool}: kein Hinweis an den Nutzer");
            assert_eq!((d.result["dry_run"].as_bool(), d.result["would_change"].as_bool()), (Some(true), Some(true)), "{tool}: {}", d.result);
            assert_eq!(dump(&f), before, "{tool}: Spuren in der Datenbank");
        }
        // Fehler einer Vorschau hinterlassen auch nichts; ohne Vorschau gilt der Aufruf
        assert_eq!(fail(&f, "log_time", json!({"ticket": a.key(), "duration": "0", "dry_run": true})).code, "bad_args");
        assert_eq!(fail(&f, "update_ticket", json!({"ticket": a.key(), "title": "Z", "dry_run": "yes"})).code, "bad_args");
        assert_eq!(fail(&f, "search_tickets", json!({"dry_run": true})).code, "bad_args");
        assert_eq!(dump(&f), before);
        ok(&f, "update_ticket", json!({"ticket": a.key(), "title": "Z", "dry_run": false}));
        assert_ne!(dump(&f), before);
    }

    #[test]
    fn dry_run_names_the_changes() {
        let f = Fx::new();
        let a = f.mk(f.task, "A");
        let r = ok(&f, "update_ticket", json!({"ticket": a.key(), "title": "New title", "dry_run": true})).result;
        let c = r["changes"].as_array().unwrap();
        assert!(c.len() == 1 && c[0]["ticket"] == a.key() && c[0]["change"].as_str().unwrap().contains("New title"), "{r}");
        let r = ok(&f, "update_ticket", json!({"ticket": a.key(), "title": "A", "dry_run": true})).result;
        assert_eq!(r["would_change"], false);
    }

    #[test]
    fn time_list_has_totals_paging_and_only_visible_tickets() {
        let f = Fx::new();
        let (a, b) = (f.mk(f.task, "A"), f.mk(f.task, "B"));
        let at = |d: u32| Some(StartInput::Date(NaiveDate::from_ymd_opt(2026, 11, d).unwrap()));
        log_time(&f.c, a.id, "1h", at(2), None, "", now(), &Source::ui()).unwrap();
        log_time(&f.c, b.id, "30m", at(2), None, "", now(), &Source::agent("x")).unwrap();
        log_time(&f.c, a.id, "2h", at(5), None, "", now(), &Source::ui()).unwrap();
        log_time(&f.c, a.id, "4h", at(20), None, "", now(), &Source::ui()).unwrap();
        let range = |mut v: Value| {
            v["from"] = json!("2026-11-01");
            v["to"] = json!("2026-11-10");
            v
        };
        let r = ok(&f, LIST_TIME, range(json!({}))).result;
        assert_eq!((r["total"].as_i64(), r["total_minutes"].as_i64()), (Some(3), Some(210)));
        assert_eq!(r["by_day"].as_array().unwrap().iter().map(|d| d["minutes"].as_i64().unwrap()).collect::<Vec<_>>(), [90, 120]);
        assert_eq!(r["by_ticket"].as_array().unwrap().len(), 2);
        assert_eq!(r["entries"].as_array().unwrap().iter().map(|e| e["origin"].as_str().unwrap()).collect::<Vec<_>>(), ["user", "agent", "user"]);
        // Seiten: Summen gelten für alles
        let p = ok(&f, LIST_TIME, range(json!({"limit": 2}))).result;
        assert_eq!((p["entries"].as_array().unwrap().len(), p["next_offset"].as_i64(), p["total_minutes"].as_i64()), (2, Some(2), Some(210)));
        let p = ok(&f, LIST_TIME, range(json!({"limit": 2, "offset": 2}))).result;
        assert!(p["entries"].as_array().unwrap().len() == 1 && p["next_offset"].is_null());
        assert_eq!(ok(&f, LIST_TIME, range(json!({"ticket": b.key()}))).result["total_minutes"], 30);
        // gesperrtes Projekt: weder Einträge noch Summen
        let v = view(&f, AreaLevel::Off);
        let c = Ctx { view: Some(&v), ..ctx(&f) };
        let r = call(&c, LIST_TIME, &range(json!({})), true).unwrap().result;
        assert_eq!((r["total"].as_i64(), r["total_minutes"].as_i64(), r["by_ticket"].as_array().unwrap().len()), (Some(0), Some(0), 0));
        for (bad, code) in [
            (json!({"from": "2026-11-10", "to": "2026-11-01"}), "bad_args"),
            (json!({"from": "2026-01-01", "to": "2026-11-01"}), "too_large"),
            (json!({"from": "x", "to": "2026-11-01"}), "bad_args"),
            (json!({"from": "2026-11-01"}), "bad_args"),
            (json!({"from": "2026-11-01", "to": "2026-11-02", "limit": 201}), "bad_args"),
        ] {
            assert_eq!(fail(&f, LIST_TIME, bad.clone()).code, code, "{bad}");
        }
    }

    #[test]
    fn user_entries_change_only_with_the_switch_and_are_never_deleted() {
        let f = Fx::new();
        let a = f.mk(f.task, "A");
        let id = log_time(&f.c, a.id, "2h", None, None, "", now(), &Source::ui()).unwrap().0;
        let edit = json!({"entry": id, "duration": "1h"});
        let mut v = view(&f, AreaLevel::Control);
        v.may_delete = true;
        assert!(!v.may_change_times, "Standard aus");
        assert_eq!(call(&Ctx { view: Some(&v), ..ctx(&f) }, "update_time_entry", &edit, true).unwrap_err().code, "not_found");
        v.may_change_times = true;
        let c = Ctx { view: Some(&v), ..ctx(&f) };
        let d = call(&c, "update_time_entry", &edit, true).unwrap();
        assert_eq!((d.result["entry"]["minutes"].as_i64(), d.result["entry"]["origin"].as_str()), (Some(60), Some("user")));
        assert!(d.change.unwrap().undo.is_some());
        assert_eq!(call(&c, "delete_time_entry", &json!({"entry": id}), true).unwrap_err().code, "not_found", "löschen nie");
        // Lesen reicht nicht
        let mut r = view(&f, AreaLevel::Read);
        r.may_change_times = true;
        assert_eq!(call(&Ctx { view: Some(&r), ..ctx(&f) }, "update_time_entry", &edit, true).unwrap_err().code, "forbidden");
    }
}
