//! Befehle der einfachen Todo-Liste für Agenten (#527, 3.12.0) über `run_app_command` (Registry: `crate::commands::todo`).
//!
//! * `todo.tag.list` (Lesen): Tags mit der Zahl der sichtbaren Karten; private Tags und Tags, die nur an für den Agenten
//!   unsichtbaren Karten hängen, fehlen.
//! * `todo.card.update`, `todo.card.move` (Steuern im Bereich der Karte, nur im einfachen Modus).
//! * `todo.tag.update` (Verwalten in „Allgemein“, nur im einfachen Modus): wirkt auf alle Karten mit dem Tag – deshalb nur
//!   für Tags, die an keiner für den Agenten unsichtbaren Karte hängen.
//! * Kein Existenz-Orakel: unbekannte, private und in gesperrten Bereichen liegende Karten bzw. Tags geben dieselbe
//!   `not_found`-Meldung (nur die Nummer unterscheidet sich).
//! * **Nie:** löschen, Tags zusammenführen, privat setzen, Karten in ein anderes Projekt verschieben. Private Tags kann ein
//!   Agent einer Karte nicht geben (sie würde privat und unsichtbar; der Name landet in `ignored_tags`).

use super::*;
use crate::commands::{self, Command};
use crate::mcp::McpLevel;
use std::collections::{HashMap, HashSet};

/// `run_app_command` für den Bereich `todo` (vorgeprüft von `commands::resolve`).
pub(super) fn run(ctx: &Ctx, cmd: &Command, v: &Value, expert: bool) -> R {
    ctx.need.set(cmd.level);
    match dispatch(ctx, cmd, v, expert) {
        Some(r) => r,
        None => Err(ctx.err("not_found", "Unbekannter Befehl", "Unknown command")),
    }
}

/// Ausführung je Befehl; `None` = kein Todo-Befehl.
fn dispatch(ctx: &Ctx, cmd: &Command, v: &Value, expert: bool) -> Option<R> {
    // Zweite Sicherung zu `commands::resolve`: ändernde Befehle nur im einfachen Modus.
    if commands::todo::simple_only(cmd) && expert && cmd.area == commands::todo::AREA {
        let e = ctx.err(
            "wrong_mode",
            "Der Expertenmodus ist an: Die einfache Todo-Liste ist für Agenten nur lesbar.",
            "Expert mode is on: the simple to-do list is read-only for agents.",
        );
        return Some(Err(ToolError { message: crate::mcp::errors::tag("expert_mode_on", &e.message), ..e }));
    }
    Some(match cmd.id {
        "todo.tag.list" => tag_list(ctx, cmd, v),
        "todo.card.update" => card_update(ctx, cmd, v),
        "todo.card.move" => card_move(ctx, cmd, v),
        "todo.tag.update" => tag_update(ctx, cmd, v),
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

/// Dieselbe Meldung für unbekannte, private und unsichtbare Karten (kein Orakel).
fn no_card(ctx: &Ctx, id: i64) -> ToolError {
    ctx.err("not_found", format!("Die Karte TODO-{id} gibt es nicht (siehe list_todos)"), format!("There is no card TODO-{id} (see list_todos)"))
}

/// Dieselbe Meldung für unbekannte, private und nicht änderbare Tags.
fn no_tag(ctx: &Ctx, id: i64) -> ToolError {
    ctx.err("not_found", format!("Den Tag {id} gibt es nicht (siehe todo.tag.list)"), format!("There is no tag {id} (see todo.tag.list)"))
}

/// Kennung > 0 (#550): keine Zahl oder ≤ 0 = `bad_args`, nie still auf 1 geklemmt (wie `todo_id`).
fn opt_id(a: &Args, k: &str) -> Result<Option<i64>, ToolError> {
    match a.get(k) {
        None => Ok(None),
        Some(v) => v.as_i64().filter(|n| *n > 0).map(Some).ok_or_else(|| a.ctx.bad(format!("{k} muss eine Kennung größer 0 sein"), format!("{k} must be an id greater than 0"))),
    }
}

fn req_id(a: &Args, k: &str) -> Result<i64, ToolError> {
    opt_id(a, k)?.ok_or_else(|| a.ctx.bad(format!("{k} fehlt"), format!("{k} is missing")))
}

/// Namen und Titel mit Steuer- oder Richtungszeichen (#550) werden abgelehnt statt entschärft gespeichert (eine Prüfung
/// für alle Bereiche: `commands::names::has_bad_char`).
fn plain(ctx: &Ctx, k: &str, s: &str) -> Result<(), ToolError> {
    if crate::commands::names::has_bad_char(s) {
        return Err(ctx.bad(format!("{k}: Steuer- oder Richtungszeichen sind nicht erlaubt"), format!("{k}: control or text-direction characters are not allowed")));
    }
    Ok(())
}

/// Neutrale Antwort, wenn ein Tag-Name nicht geht (#550): vergeben – auch von einem Tag, den der Agent nicht sieht.
fn name_taken(ctx: &Ctx, name: &str) -> ToolError {
    ctx.bad(format!("Der Name {} ist nicht verfügbar (siehe todo.tag.list)", quoted(ctx, name)), format!("The name {} is not available (see todo.tag.list)", quoted(ctx, name)))
}

/// Sieht der Agent die Karte (nicht privat, Bereich nicht gesperrt)? Ohne Sicht (Tests, intern) immer.
fn sees(ctx: &Ctx, it: &tasks::Item, tags: &[tasks::Tag]) -> bool {
    scope::card_visible(ctx, it, tags)
}

/// Karte für einen Befehl: unsichtbar = `not_found` wie unbekannt, dann die Stufe im Bereich der Karte (`need`).
fn card(ctx: &Ctx, id: i64, tags: &[tasks::Tag], need: McpLevel) -> Result<tasks::Item, ToolError> {
    let it = match tasks::get_item(ctx.conn, id) {
        Ok(it) => it,
        Err(TaskError::NotFound) => return Err(no_card(ctx, id)),
        Err(e) => return Err(task_err(ctx.lang, e)),
    };
    if !sees(ctx, &it, tags) {
        return Err(no_card(ctx, id));
    }
    if let Some(v) = ctx.view {
        gate(v.card_level(it.project), need)?;
    }
    Ok(it)
}

fn tag_names(it: &tasks::Item, tags: &[tasks::Tag]) -> Vec<String> {
    it.tags.iter().filter_map(|id| tags.iter().find(|t| t.id == *id)).map(|t| t.name.clone()).collect()
}

/// Tags, die an einer für den Agenten unsichtbaren Karte hängen (auch erledigte Karten zählen).
fn hidden_tag_ids(ctx: &Ctx, tags: &[tasks::Tag]) -> Result<HashSet<i64>, ToolError> {
    if ctx.view.is_none() {
        return Ok(HashSet::new());
    }
    let items = tasks::list_items(ctx.conn, &ItemFilter { show_done: true, tags: Vec::new() }).map_err(|e| task_err(ctx.lang, e))?;
    Ok(items.iter().filter(|i| !sees(ctx, i, tags)).flat_map(|i| i.tags.iter().copied()).collect())
}

/// Tags, die der Agent sieht (wie `todo.tag.list`): nicht privat und an einer sichtbaren Karte oder an keiner
/// unsichtbaren. `None` = keine Sicht (alle).
fn visible_tag_ids(ctx: &Ctx, tags: &[tasks::Tag]) -> Result<Option<HashSet<i64>>, ToolError> {
    if ctx.view.is_none() {
        return Ok(None);
    }
    let items = tasks::list_items(ctx.conn, &ItemFilter { show_done: true, tags: Vec::new() }).map_err(|e| task_err(ctx.lang, e))?;
    let (mut seen, mut hidden) = (HashSet::new(), HashSet::new());
    for it in &items {
        if sees(ctx, it, tags) { seen.extend(it.tags.iter().copied()) } else { hidden.extend(it.tags.iter().copied()) }
    }
    Ok(Some(tags.iter().filter(|t| !t.private && (seen.contains(&t.id) || !hidden.contains(&t.id))).map(|t| t.id).collect()))
}

fn is_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
}

fn card_result(ctx: &Ctx, id: i64) -> Result<Value, ToolError> {
    let item = tasks::get_item(ctx.conn, id).map_err(|e| task_err(ctx.lang, e))?;
    let tags = tasks::list_tags(ctx.conn).map_err(|e| task_err(ctx.lang, e))?;
    let th = tasks::due_thresholds(ctx.conn).map_err(|e| task_err(ctx.lang, e))?;
    Ok(todo_json(ctx, &item, &tags, &th))
}

// ------------------------------------------------------------------ Befehle

fn tag_list(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    args(ctx, v, &names(cmd))?;
    let tags = tasks::list_tags(ctx.conn).map_err(|e| task_err(ctx.lang, e))?;
    let items = tasks::list_items(ctx.conn, &ItemFilter { show_done: true, tags: Vec::new() }).map_err(|e| task_err(ctx.lang, e))?;
    let mut count: HashMap<i64, usize> = HashMap::new();
    let mut hidden: HashSet<i64> = HashSet::new();
    for it in &items {
        if sees(ctx, it, &tags) {
            for t in &it.tags {
                *count.entry(*t).or_default() += 1;
            }
        } else {
            hidden.extend(it.tags.iter().copied());
        }
    }
    let list: Vec<Value> = tags
        .iter()
        .filter(|t| ctx.view.is_none() || !t.private)
        .filter(|t| count.contains_key(&t.id) || !hidden.contains(&t.id))
        .map(|t| json!({"id": t.id, "name": t.name, "color": t.color, "cards": count.get(&t.id).copied().unwrap_or(0)}))
        .collect();
    read(json!({"tags": list, "total": list.len(), "note": untrusted(ctx.lang)}))
}

fn card_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let id = req_id(&a, "card")?;
    let all = tasks::list_tags(ctx.conn).map_err(|e| task_err(ctx.lang, e))?;
    let it = card(ctx, id, &all, ctx.need.get())?;
    let old_tags = tag_names(&it, &all);
    let title = a.opt_str("title", crate::planning::tickets::MAX_TITLE_CHARS)?;
    if let Some(t) = &title {
        plain(ctx, "title", t)?;
    }
    let title = title.unwrap_or_else(|| it.title.clone());
    let text = a.opt_str("text", MAX_TEXT_CHARS)?.unwrap_or_else(|| it.body.clone());
    let due = if a.has("due") { a.opt_str("due", 32)? } else { it.due.clone() };
    let mut ignored: Vec<String> = Vec::new();
    let tags = if a.has("tags") && a.get("tags").is_some() {
        if !a.get("tags").is_some_and(Value::is_array) {
            return Err(ctx.bad("tags muss eine Liste von Namen sein", "tags must be a list of names"));
        }
        let mut t = a.str_list("tags", MAX_TAGS, tasks::MAX_TAG_CHARS)?;
        for n in &t {
            plain(ctx, "tags", n)?;
        }
        // Private Tags (#386) und Tags, die der Agent nicht sieht (nur an unsichtbaren Karten, #550), gibt es für ihn
        // nicht: weglassen und nennen (wie bei add_todo) – nie anhängen und so aufdecken. Tags, die schon an dieser Karte
        // hängen, bleiben (die Karte ist sichtbar, also auch sie).
        if let Some(visible) = visible_tag_ids(ctx, &all)? {
            t.retain(|n| {
                let blocked = all.iter().any(|x| tasks::tag_key(&x.name) == tasks::tag_key(n) && !visible.contains(&x.id) && !it.tags.contains(&x.id));
                if blocked {
                    ignored.push(n.clone());
                }
                !blocked
            });
        }
        t
    } else {
        old_tags.clone()
    };
    let op = tasks::edit_item(ctx.conn, id, &title, &text, due.as_deref(), &tags).map_err(|e| task_err(ctx.lang, e))?;
    let mut result = json!({"changed": op.is_some(), "todo": card_result(ctx, id)?, "note": untrusted(ctx.lang)});
    if !ignored.is_empty() {
        result["ignored_tags"] = json!(ignored);
    }
    if op.is_none() {
        result["undo"] = Value::Null;
        return read(result);
    }
    result["undo"] = json!([{"command": "todo.card.update", "args": {"card": id, "title": it.title, "text": it.body, "due": it.due, "tags": old_tags}}]);
    wrote(result, ctx.tx(format!("Todo {} geändert", it.key()), format!("changed to-do {}", it.key())), Some(it.key()))
}

fn card_move(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    let id = req_id(&a, "card")?;
    let before = opt_id(&a, "before")?;
    let all = tasks::list_tags(ctx.conn).map_err(|e| task_err(ctx.lang, e))?;
    let it = card(ctx, id, &all, ctx.need.get())?;
    if before == Some(id) {
        return Err(ctx.bad("before ist die Karte selbst", "before is the card itself"));
    }
    // Die Zielkarte muss der Agent nur sehen (er ändert sie nicht).
    if let Some(b) = before {
        card(ctx, b, &all, McpLevel::Read)?;
    }
    // Rückgängig nennt als alten Platz die nächste für den Agenten sichtbare Karte darunter (`None` = Ende): stellt die
    // sichtbare Reihenfolge wieder her und verrät weder Kennung noch Dasein unsichtbarer Karten.
    let old = tasks::list_items(ctx.conn, &ItemFilter { show_done: true, tags: Vec::new() }).map_err(|e| task_err(ctx.lang, e))?;
    let from = old.iter().skip_while(|x| x.id != id).skip(1).find(|x| sees(ctx, x, &all)).map(|x| x.id);
    // Ob sich etwas ändert, entscheidet die sichtbare Reihenfolge (#550): bliebe sie gleich (etwa nur über unsichtbare
    // Karten hinweg), wird nichts geschrieben – `changed` verrät so nichts über unsichtbare Karten.
    let visible: Vec<i64> = old.iter().filter(|x| sees(ctx, x, &all)).map(|x| x.id).collect();
    let mut after: Vec<i64> = visible.iter().copied().filter(|x| *x != id).collect();
    let at = before.and_then(|b| after.iter().position(|x| *x == b)).unwrap_or(after.len());
    after.insert(at, id);
    if after == visible {
        return read(json!({"changed": false, "undo": null}));
    }
    let op = tasks::move_before(ctx.conn, id, before).map_err(|e| task_err(ctx.lang, e))?;
    if op.is_none() {
        return read(json!({"changed": false, "undo": null}));
    }
    let result = json!({"changed": true, "card": id, "undo": [{"command": "todo.card.move", "args": {"card": id, "before": from}}]});
    wrote(result, ctx.tx(format!("Todo {} verschoben", it.key()), format!("moved to-do {}", it.key())), Some(it.key()))
}

fn tag_update(ctx: &Ctx, cmd: &Command, v: &Value) -> R {
    let a = args(ctx, v, &names(cmd))?;
    // Tags gelten für alle Karten: Verwalten in „Allgemein“ (zuerst, damit die Antwort nichts über den Tag verrät).
    if let Some(view) = ctx.view {
        gate(view.card_general, ctx.need.get())?;
    }
    let id = req_id(&a, "tag")?;
    // Länger als ein Tag sein darf: ablehnen statt still kürzen (#550).
    let name = a.opt_str("name", tasks::MAX_TAG_CHARS)?;
    if let Some(n) = &name {
        plain(ctx, "name", n)?;
        if tasks::clean_tag(n).is_empty() {
            return Err(ctx.bad("name ist leer", "name is empty"));
        }
    }
    let color = a.opt_str("color", 16)?;
    if name.is_none() && color.is_none() {
        return Err(ctx.bad("name oder color fehlt", "name or color is missing"));
    }
    if let Some(c) = &color {
        if !is_color(c) {
            return Err(ctx.bad("color muss #RRGGBB sein", "color must be #RRGGBB"));
        }
    }
    let all = tasks::list_tags(ctx.conn).map_err(|e| task_err(ctx.lang, e))?;
    let Some(old) = all.iter().find(|t| t.id == id).cloned() else { return Err(no_tag(ctx, id)) };
    if ctx.view.is_some() && (old.private || hidden_tag_ids(ctx, &all)?.contains(&id)) {
        return Err(no_tag(ctx, id));
    }
    let mut changed = false;
    if let Some(n) = &name {
        // Vergeben (auch von einem privaten oder unsichtbaren Tag): dieselbe neutrale Antwort, nie „Tag existiert“.
        changed |= match tasks::rename_tag(ctx.conn, id, n) {
            Ok(op) => op.is_some(),
            Err(TaskError::TagExists(_)) => return Err(name_taken(ctx, n)),
            Err(e) => return Err(task_err(ctx.lang, e)),
        };
    }
    if let Some(c) = &color {
        changed |= tasks::set_tag_color(ctx.conn, id, &c.to_ascii_uppercase()).map_err(|e| task_err(ctx.lang, e))?.is_some();
    }
    let now = tasks::list_tags(ctx.conn).map_err(|e| task_err(ctx.lang, e))?.into_iter().find(|t| t.id == id).ok_or_else(|| no_tag(ctx, id))?;
    let mut result = json!({"changed": changed, "tag": {"id": now.id, "name": now.name, "color": now.color}, "note": untrusted(ctx.lang)});
    if !changed {
        result["undo"] = Value::Null;
        return read(result);
    }
    result["undo"] = json!([{"command": "todo.tag.update", "args": {"tag": id, "name": old.name, "color": old.color}}]);
    let shown = crate::hooks::untrusted_text(&now.name, 60);
    wrote(result, ctx.tx(format!("Tag {} geändert", quoted(ctx, &shown)), format!("changed tag {}", quoted(ctx, &shown))), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{AccessMap, AgentAccess, AgentView, AreaLevel, Caller};
    use crate::planning::tickets::fixture::Fx;
    use chrono::NaiveDate;

    fn with<'a>(f: &'a Fx, view: Option<&'a AgentView>) -> Ctx<'a> {
        Ctx { conn: &f.c, lang: Lang::En, source: Source::agent("Builder"), now: NaiveDate::from_ymd_opt(2026, 12, 12).unwrap().and_hms_opt(12, 0, 0).unwrap(), view, need: Default::default() }
    }

    /// Seitenleisten-Projekt 1 (Heimat) auf `home`, Projekt 2 gesperrt, „Allgemein“ auf `general`.
    fn view(global: McpLevel, home: AreaLevel, general: AreaLevel) -> AgentView {
        let mut m = AccessMap { global, general: AgentAccess { level: general, for_all: true }, ..Default::default() };
        m.projects.insert(1, AgentAccess { level: home, for_all: false });
        m.projects.insert(2, AgentAccess::LOCKED);
        m.view(Caller::Home(1), false, false)
    }

    fn card_in(f: &Fx, title: &str, project: Option<u64>, private: bool, tags: &[&str]) -> i64 {
        let meta = tasks::ItemMeta { project, private, ..Default::default() };
        let tags: Vec<String> = tags.iter().map(|s| s.to_string()).collect();
        tasks::create_item_ext(&f.c, title, "", None, &tags, &meta).unwrap().0.id
    }

    fn run_cmd(ctx: &Ctx, command: &str, args: Value, expert: bool) -> R {
        schema_cmds::run_app_command(ctx, &json!({"command": command, "args": args}), expert)
    }

    fn run(ctx: &Ctx, command: &str, args: Value) -> R {
        run_cmd(ctx, command, args, false)
    }

    fn reason(e: &ToolError) -> Option<&str> {
        crate::mcp::errors::split(&e.message).0
    }

    #[test]
    fn every_todo_command_is_dispatched() {
        let f = Fx::new();
        let ctx = with(&f, None);
        for c in commands::all().filter(|c| c.area == commands::todo::AREA) {
            assert!(dispatch(&ctx, c, &json!({}), false).is_some(), "keine Ausführung für {}", c.id);
        }
    }

    #[test]
    fn control_edits_and_moves_cards_and_undo_restores_them() {
        let f = Fx::new();
        let a = card_in(&f, "Alpha", Some(1), false, &["home"]);
        let b = card_in(&f, "Beta", Some(1), false, &[]);
        let v = view(McpLevel::Control, AreaLevel::Control, AreaLevel::Control);
        let ctx = with(&f, Some(&v));
        let d = run(&ctx, "todo.card.update", json!({"card": a, "title": "Alpha 2", "due": "2026-12-20", "tags": ["work"]})).unwrap();
        assert!(d.change.is_some());
        assert_eq!(d.result["todo"]["title"], "Alpha 2");
        assert_eq!(d.result["todo"]["tags"], json!(["work"]));
        assert_eq!(d.result["todo"]["due"], "2026-12-20");
        // Nur angegebene Felder ändern sich: Tags bleiben ohne `tags`.
        run(&ctx, "todo.card.update", json!({"card": a, "text": "more"})).unwrap();
        assert_eq!(tasks::get_item(&f.c, a).unwrap().tags.len(), 1);
        // Rückgängig über den genannten Gegenbefehl (zweiter Schritt zuerst).
        let u1 = d.result["undo"][0].clone();
        run(&ctx, u1["command"].as_str().unwrap(), u1["args"].clone()).unwrap();
        let it = tasks::get_item(&f.c, a).unwrap();
        assert_eq!((it.title.as_str(), it.due.clone(), it.body.as_str()), ("Alpha", None, ""));
        let tags = tasks::list_tags(&f.c).unwrap();
        assert_eq!(tag_names(&it, &tags), vec!["home".to_string()]);
        // Fälligkeit mit Uhrzeit: das gespeicherte Format geht als `undo` wieder hinein.
        run(&ctx, "todo.card.update", json!({"card": a, "due": "2026-12-20T18:30"})).unwrap();
        let d2 = run(&ctx, "todo.card.update", json!({"card": a, "due": "2026-12-21"})).unwrap();
        let u2 = d2.result["undo"][0].clone();
        run(&ctx, u2["command"].as_str().unwrap(), u2["args"].clone()).unwrap();
        assert_eq!(tasks::get_item(&f.c, a).unwrap().due.as_deref(), Some("2026-12-20T18:30"));
        // Verschieben und zurück.
        let order = || tasks::list_items(&f.c, &ItemFilter { show_done: true, tags: vec![] }).unwrap().iter().map(|i| i.id).collect::<Vec<_>>();
        let before = order();
        // Neue Karten stehen oben (b vor a): a vor b ziehen.
        let m = run(&ctx, "todo.card.move", json!({"card": a, "before": b})).unwrap();
        assert_ne!(order(), before);
        let u = m.result["undo"][0].clone();
        run(&ctx, "todo.card.move", u["args"].clone()).unwrap();
        assert_eq!(order(), before);
        // Nichts geändert: kein Hinweis.
        assert!(run(&ctx, "todo.card.update", json!({"card": a, "title": "Alpha"})).unwrap().change.is_none());
    }

    #[test]
    fn read_is_not_enough_and_expert_mode_is_read_only() {
        let f = Fx::new();
        let a = card_in(&f, "Alpha", Some(1), false, &[]);
        let v = view(McpLevel::Control, AreaLevel::Read, AreaLevel::Control);
        let ctx = with(&f, Some(&v));
        assert_eq!(run(&ctx, "todo.card.update", json!({"card": a, "title": "x"})).unwrap_err().code, "forbidden");
        let v = view(McpLevel::Control, AreaLevel::Control, AreaLevel::Control);
        let ctx = with(&f, Some(&v));
        let e = run_cmd(&ctx, "todo.card.update", json!({"card": a, "title": "x"}), true).unwrap_err();
        assert_eq!((e.code, reason(&e)), ("wrong_mode", Some("expert_mode_on")));
        let e = dispatch(&ctx, commands::find("todo.card.move").unwrap(), &json!({"card": a}), true).unwrap().unwrap_err();
        assert_eq!((e.code, reason(&e)), ("wrong_mode", Some("expert_mode_on")));
        // Lesen geht in beiden Modi.
        assert!(run_cmd(&ctx, "todo.tag.list", json!({}), true).is_ok());
        assert_eq!(tasks::get_item(&f.c, a).unwrap().title, "Alpha");
    }

    #[test]
    fn private_locked_and_missing_cards_give_the_same_answer() {
        let f = Fx::new();
        let mine = card_in(&f, "Mine", Some(1), false, &[]);
        let private = card_in(&f, "Secret", Some(1), true, &[]);
        let locked = card_in(&f, "Locked", Some(2), false, &[]);
        let tagged = card_in(&f, "Tagged", Some(1), false, &["diary"]);
        let diary = tasks::find_tag(&f.c, "diary").unwrap().unwrap().id;
        tasks::set_tag_private(&f.c, diary, true).unwrap();
        let v = view(McpLevel::Control, AreaLevel::Control, AreaLevel::Control);
        let ctx = with(&f, Some(&v));
        let msg = |id: i64| run(&ctx, "todo.card.update", json!({"card": id, "title": "x"})).unwrap_err();
        let missing = msg(9999);
        for id in [private, locked, tagged] {
            let e = msg(id);
            assert_eq!(e.code, "not_found", "{id}");
            assert_eq!(e.message.replace(&id.to_string(), "N"), missing.message.replace("9999", "N"), "{id}");
        }
        // Auch als Ziel eines Verschiebens: unsichtbar wie unbekannt.
        let e = run(&ctx, "todo.card.move", json!({"card": mine, "before": locked})).unwrap_err();
        assert_eq!(e.code, "not_found");
        // Ein privater Tag lässt sich nicht vergeben (die Karte würde privat).
        let d = run(&ctx, "todo.card.update", json!({"card": mine, "tags": ["Diary", "ok"]})).unwrap();
        assert_eq!(d.result["ignored_tags"], json!(["Diary"]));
        assert_eq!(d.result["todo"]["tags"], json!(["ok"]));
        assert!(!tasks::is_private(&tasks::get_item(&f.c, mine).unwrap(), &tasks::list_tags(&f.c).unwrap()));
        for id in [private, locked, tagged] {
            assert_ne!(tasks::get_item(&f.c, id).unwrap().title, "x");
        }
        // Verschieben über unsichtbare Karten hinweg: `undo` nennt die nächste sichtbare Karte, nie eine unsichtbare.
        let top = card_in(&f, "Top", Some(1), false, &[]);
        let m = run(&ctx, "todo.card.move", json!({"card": top})).unwrap();
        assert_eq!(m.result["undo"][0]["args"], json!({"card": top, "before": mine}));
        let text = m.result.to_string();
        for id in [private, locked, tagged] {
            assert!(!text.contains(&format!(":{id}")), "{text}");
        }
        run(&ctx, "todo.card.move", m.result["undo"][0]["args"].clone()).unwrap();
        let visible: Vec<i64> = tasks::list_items(&f.c, &ItemFilter { show_done: true, tags: vec![] }).unwrap().iter().map(|i| i.id).filter(|i| [top, mine].contains(i)).collect();
        assert_eq!(visible, vec![top, mine]);
    }

    #[test]
    fn tags_need_manage_in_general_and_stay_hidden_when_not_visible() {
        let f = Fx::new();
        card_in(&f, "Mine", Some(1), false, &["shared", "mine"]);
        card_in(&f, "Locked", Some(2), false, &["shared", "locked-only"]);
        card_in(&f, "Secret", Some(1), true, &["secret-only"]);
        card_in(&f, "Tagged", Some(1), false, &["diary"]);
        // Ein Tag ohne Karten (die Karte ist gelöscht).
        let gone = card_in(&f, "Gone", Some(1), false, &["unused"]);
        tasks::delete_item(&f.c, gone).unwrap();
        let diary = tasks::find_tag(&f.c, "diary").unwrap().unwrap().id;
        tasks::set_tag_private(&f.c, diary, true).unwrap();
        let id = |n: &str| tasks::find_tag(&f.c, n).unwrap().unwrap().id;
        let v = view(McpLevel::Manage, AreaLevel::Control, AreaLevel::Manage);
        let ctx = with(&f, Some(&v));
        let l = run(&ctx, "todo.tag.list", json!({})).unwrap();
        let names: Vec<&str> = l.result["tags"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"shared") && names.contains(&"mine") && names.contains(&"unused"), "{names:?}");
        assert!(!names.contains(&"locked-only") && !names.contains(&"secret-only") && !names.contains(&"diary"), "{names:?}");
        let shared = l.result["tags"].as_array().unwrap().iter().find(|t| t["name"] == "shared").unwrap();
        assert_eq!(shared["cards"], 1, "nur sichtbare Karten zählen");
        // Umbenennen: nur ohne unsichtbare Karten; private und unsichtbare Tags wie unbekannte.
        let missing = run(&ctx, "todo.tag.update", json!({"tag": 9999, "name": "x"})).unwrap_err();
        for n in ["shared", "locked-only", "secret-only", "diary"] {
            let e = run(&ctx, "todo.tag.update", json!({"tag": id(n), "name": "x"})).unwrap_err();
            assert_eq!(e.code, "not_found", "{n}");
            assert_eq!(e.message.replace(&id(n).to_string(), "N"), missing.message.replace("9999", "N"), "{n}");
        }
        let d = run(&ctx, "todo.tag.update", json!({"tag": id("mine"), "name": "Mine2", "color": "#aabbcc"})).unwrap();
        assert!(d.change.is_some());
        assert_eq!(d.result["tag"]["name"], "Mine2");
        let u = d.result["undo"][0].clone();
        run(&ctx, "todo.tag.update", u["args"].clone()).unwrap();
        let t = tasks::list_tags(&f.c).unwrap().into_iter().find(|t| t.id == id("mine")).unwrap();
        assert_eq!(t.name, "mine");
        // Vergebener Name: kein Zusammenführen.
        assert_eq!(run(&ctx, "todo.tag.update", json!({"tag": id("mine"), "name": "unused"})).unwrap_err().code, "bad_args");
        assert_eq!(run(&ctx, "todo.tag.update", json!({"tag": id("mine"), "color": "red"})).unwrap_err().code, "bad_args");
        // Steuern in „Allgemein“ reicht nicht; gesperrt bleibt gesperrt.
        let v = view(McpLevel::Manage, AreaLevel::Control, AreaLevel::Control);
        let ctx = with(&f, Some(&v));
        let e = run(&ctx, "todo.tag.update", json!({"tag": id("mine"), "name": "y"})).unwrap_err();
        assert_eq!((e.code, reason(&e)), ("forbidden", Some("manage_level")));
        let v = view(McpLevel::Manage, AreaLevel::Control, AreaLevel::Off);
        let ctx = with(&f, Some(&v));
        assert_eq!(run(&ctx, "todo.tag.update", json!({"tag": 9999, "name": "y"})).unwrap_err().code, crate::access::LOCKED_CODE);
        assert_eq!(tasks::list_tags(&f.c).unwrap().iter().filter(|t| t.name == "y").count(), 0);
    }

    /// #550: Kennungen ≤ 0 werden abgelehnt (nie still Karte 1), Steuer- und Richtungszeichen auch.
    #[test]
    fn ids_must_be_positive_and_names_plain() {
        let f = Fx::new();
        let a = card_in(&f, "Alpha", Some(1), false, &["t"]);
        let v = view(McpLevel::Manage, AreaLevel::Control, AreaLevel::Manage);
        let ctx = with(&f, Some(&v));
        for args in [json!({"card": 0, "title": "x"}), json!({"card": -1, "title": "x"}), json!({"card": "1", "title": "x"})] {
            assert_eq!(run(&ctx, "todo.card.update", args.clone()).unwrap_err().code, "bad_args", "{args}");
        }
        assert_eq!(run(&ctx, "todo.card.move", json!({"card": a, "before": 0})).unwrap_err().code, "bad_args");
        assert_eq!(run(&ctx, "todo.tag.update", json!({"tag": 0, "name": "x"})).unwrap_err().code, "bad_args");
        assert_eq!(tasks::get_item(&f.c, a).unwrap().title, "Alpha");
        for bad in ["evil\u{202e}gnp", "a\u{2066}b", "line\u{2028}two", "bell\u{7}", "two\nlines", "zw\u{200b}sp"] {
            assert_eq!(run(&ctx, "todo.card.update", json!({"card": a, "title": bad})).unwrap_err().code, "bad_args", "{bad:?}");
            assert_eq!(run(&ctx, "todo.card.update", json!({"card": a, "tags": [bad]})).unwrap_err().code, "bad_args", "{bad:?}");
            let t = tasks::find_tag(&f.c, "t").unwrap().unwrap().id;
            assert_eq!(run(&ctx, "todo.tag.update", json!({"tag": t, "name": bad})).unwrap_err().code, "bad_args", "{bad:?}");
        }
        // Tag-Namen über der Grenze: ablehnen statt still kürzen.
        let t = tasks::find_tag(&f.c, "t").unwrap().unwrap().id;
        let long = "x".repeat(tasks::MAX_TAG_CHARS + 1);
        assert_eq!(run(&ctx, "todo.tag.update", json!({"tag": t, "name": long})).unwrap_err().code, "too_large");
        assert_eq!(run(&ctx, "todo.card.update", json!({"card": a, "tags": ["y".repeat(tasks::MAX_TAG_CHARS + 1)]})).unwrap_err().code, "too_large");
        assert_eq!(tasks::find_tag(&f.c, "t").unwrap().unwrap().name, "t");
        assert!(run(&ctx, "todo.tag.update", json!({"tag": t, "name": "z".repeat(tasks::MAX_TAG_CHARS)})).is_ok());
    }

    /// #550: Namen privater oder unsichtbarer Tags verraten nichts – Umbenennen antwortet wie bei einem sichtbaren
    /// vergebenen Namen, Anhängen lässt sie weg (`ignored_tags`, wie private).
    #[test]
    fn hidden_tag_names_are_no_oracle() {
        let f = Fx::new();
        let mine = card_in(&f, "Mine", Some(1), false, &["visible", "own"]);
        card_in(&f, "Locked", Some(2), false, &["locked-only"]);
        card_in(&f, "Tagged", Some(1), false, &["diary"]);
        let diary = tasks::find_tag(&f.c, "diary").unwrap().unwrap().id;
        tasks::set_tag_private(&f.c, diary, true).unwrap();
        let v = view(McpLevel::Manage, AreaLevel::Control, AreaLevel::Manage);
        let ctx = with(&f, Some(&v));
        let own = tasks::find_tag(&f.c, "own").unwrap().unwrap().id;
        let msg = |n: &str| {
            let e = run(&ctx, "todo.tag.update", json!({"tag": own, "name": n})).unwrap_err();
            (e.code, e.message.replace(n, "N"))
        };
        let visible = msg("visible");
        assert_eq!(visible.0, "bad_args");
        assert_eq!(msg("locked-only"), visible);
        assert_eq!(msg("diary"), visible);
        assert_eq!(tasks::find_tag(&f.c, "own").unwrap().unwrap().id, own);
        // Anhängen: unsichtbarer und privater Tag fallen weg und werden genannt; der eigene bleibt.
        let d = run(&ctx, "todo.card.update", json!({"card": mine, "tags": ["own", "Locked-Only", "diary", "new"]})).unwrap();
        assert_eq!(d.result["ignored_tags"], json!(["Locked-Only", "diary"]));
        assert_eq!(d.result["todo"]["tags"], json!(["own", "new"]));
        let locked_only = tasks::find_tag(&f.c, "locked-only").unwrap().unwrap().id;
        assert!(!tasks::get_item(&f.c, mine).unwrap().tags.contains(&locked_only));
    }

    /// #550: `changed` folgt der sichtbaren Reihenfolge – über unsichtbare Karten hinweg wird nichts geschrieben.
    #[test]
    fn moving_past_hidden_cards_only_changes_nothing() {
        let f = Fx::new();
        let hidden = card_in(&f, "Locked", Some(2), false, &[]);
        let a = card_in(&f, "Alpha", Some(1), false, &[]);
        let v = view(McpLevel::Control, AreaLevel::Control, AreaLevel::Control);
        let ctx = with(&f, Some(&v));
        let order = || tasks::list_items(&f.c, &ItemFilter { show_done: true, tags: vec![] }).unwrap().iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(order(), vec![a, hidden]);
        let d = run(&ctx, "todo.card.move", json!({"card": a})).unwrap();
        assert_eq!(d.result, json!({"changed": false, "undo": null}));
        assert!(d.change.is_none());
        assert_eq!(order(), vec![a, hidden]);
    }
}
