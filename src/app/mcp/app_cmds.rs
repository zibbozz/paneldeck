//! App-Befehle der Bereiche `sessions` und `processes` (#527, 3.12.0; Registry `crate::commands::sessions` bzw.
//! `crate::commands::processes`). `run_app_command` steht in `access::OWN_TOOLS`: die Prüfung vor der Ausführung
//! (`mcp_access_gate`) greift hier nicht, deshalb prüft jeder Befehl Ziel und Stufe selbst:
//!
//! * Sitzungen, Ordner, Projekte: Stufe des Seitenleisten-Projekts; Prozesse: Projekt des Prozesses (ohne Projekt
//!   „Allgemein“); Vorlagen: „Allgemein“. Die Momentaufnahme kommt aus `access_for` – Chats und von Chats abgeleitete
//!   Sitzungen bekommen so nie mehr als Steuern (Verwalten scheitert mit `manage_level`).
//! * **Kein Existenz-Orakel:** Eine Sitzung, ein Prozess oder ein Projekt, das der Agent nicht sieht, ergibt genau dieselbe
//!   `not_found`-Meldung wie eine unbekannte Kennung bzw. ein unbekannter Name.
//! * Sitzung als Ziel (`session`): nie die Agenten-Kette, nie Administrator-Sitzungen, nichts bei offener Freigabe-Frage.
//! * **Nie:** löschen, Ordner-Vorgaben für neue Sitzungen (Arbeitsordner, Profil), Programmstart-Einstellungen von
//!   Prozessen (Befehl, Ordner, Shell, Variablen, automatischer Start), Vorlagen speichern oder starten.
//! * Jede Änderung: Hinweis mit dem Agenten als Quelle, gespeichert, Antwort mit `undo` (Gegenbefehle) – beim Anlegen
//!   `undo: null` mit Hinweis (löschen darf nur der Nutzer).

use super::*;
use crate::access::{self as acc, AccessMap, Area, Caller};
use crate::commands::{processes as pcmd, sessions as scmd};
use crate::procs;
use crate::state::Project;

/// Längste Namen (Projekt, Vorlage, Prozess) und Ordnernamen.
const MAX_NAME: usize = 80;
const MAX_TAGS: usize = 20;
const MAX_TAG_CHARS: usize = 40;
const MAX_GROUP: usize = 60;

fn bad(de_msg: String, en_msg: String) -> (String, String) {
    er("bad_args", if de() { de_msg } else { en_msg })
}

fn missing(what: &str) -> (String, String) {
    bad(format!("{what} fehlt"), format!("{what} is missing"))
}

fn text<'a>(a: &'a Value, k: &str) -> &'a str {
    a.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("")
}

/// Name prüfen: nicht leer, höchstens [`MAX_NAME`] Zeichen, eine Zeile.
fn clean_name(s: &str, what: &str) -> Result<String, (String, String)> {
    let n = s.trim();
    if n.is_empty() {
        return Err(missing(what));
    }
    if n.chars().count() > MAX_NAME || n.chars().any(char::is_control) {
        return Err(bad(format!("{what}: höchstens {MAX_NAME} Zeichen, eine Zeile"), format!("{what}: at most {MAX_NAME} characters, one line")));
    }
    Ok(n.to_string())
}

/// `#RRGGBB` → RGB.
pub(in crate::app) fn parse_color(s: &str) -> Result<[u8; 3], (String, String)> {
    let h = s.trim().strip_prefix('#').unwrap_or("");
    match (h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| u32::from_str_radix(h, 16).ok()).flatten() {
        Some(v) => Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8]),
        None => Err(bad(format!("Farbe „{}“ ist kein #RRGGBB", mcp::short(s, 20)), format!("Colour “{}” is not #RRGGBB", mcp::short(s, 20)))),
    }
}

/// Stufe eines Seitenleisten-Projekts; Projekt 0 = „Allgemein“ (Prozesse ohne Projekt).
pub(in crate::app) fn area_level(m: &AccessMap, who: Caller, project: u64) -> McpLevel {
    if project == 0 { m.general(who) } else { m.sidebar(who, project) }
}

fn area_of(project: u64) -> Area {
    if project == 0 { Area::General } else { Area::Project(project) }
}

/// `not_found` für ein Projekt – gleich, ob es fehlt oder für den Agenten gesperrt ist (kein Orakel).
fn no_project(name: &str) -> (String, String) {
    let n = mcp::short(name, 60);
    er("not_found", if de() { format!("Kein Projekt „{n}“ (siehe whoami.access.projects)") } else { format!("No project “{n}” (see whoami.access.projects)") })
}

/// `not_found` für eine Sitzung – derselbe Wortlaut wie `mcp_target`, auch für unsichtbare Sitzungen.
fn no_session(id: &Value) -> (String, String) {
    er("not_found", if de() { format!("Keine Sitzung mit id {id} (siehe list_sessions)") } else { format!("No session with id {id} (see list_sessions)") })
}

fn no_folder(path: &str) -> (String, String) {
    let p = mcp::short(path, 80);
    er("not_found", if de() { format!("Keinen Ordner „{p}“ in diesem Projekt (siehe sessions.folder.list)") } else { format!("No folder “{p}” in this project (see sessions.folder.list)") })
}

/// Projekt aus `project` (Name ohne Groß-/Kleinschreibung oder Kennung); ohne Angabe `default`. Ein Projekt, das der
/// Agent nicht sieht, ist für ihn unbekannt (`not_found`, dieselbe Meldung).
pub(in crate::app) fn pick_project(projects: &[Project], m: &AccessMap, who: Caller, given: &str, default: u64) -> Result<u64, (String, String)> {
    if given.is_empty() {
        return Ok(default);
    }
    let found = projects.iter().find(|p| p.id.to_string() == given).or_else(|| projects.iter().find(|p| p.name.trim().eq_ignore_ascii_case(given)));
    match found {
        Some(p) if m.sidebar(who, p.id) > McpLevel::Off => Ok(p.id),
        _ => Err(no_project(given)),
    }
}

/// Ordnerpfad aus den Argumenten: bereinigt, muss im Projekt existieren.
fn existing_folder(p: &Project, raw: &str) -> Result<String, (String, String)> {
    let path = state::clean_folder_path(raw);
    if path.is_empty() || p.folder(&path).is_none() {
        return Err(no_folder(raw));
    }
    Ok(path)
}

fn join(parent: &str, leaf: &str) -> String {
    if parent.is_empty() { leaf.to_string() } else { format!("{parent}/{leaf}") }
}

/// Neuer Ordner (samt übergeordneten). Liefert den bereinigten Pfad.
pub(in crate::app) fn folder_create(p: &mut Project, raw: &str) -> Result<String, (String, String)> {
    let depth = raw.replace('\\', "/").split('/').filter(|s| !s.trim().is_empty()).count();
    if depth > state::MAX_FOLDER_DEPTH {
        return Err(bad(format!("Höchstens {} Ordnerebenen", state::MAX_FOLDER_DEPTH), format!("At most {} folder levels", state::MAX_FOLDER_DEPTH)));
    }
    let path = state::clean_folder_path(raw);
    if path.is_empty() {
        return Err(missing("path"));
    }
    if p.folder(&path).is_some() {
        return Err(bad(format!("Den Ordner „{path}“ gibt es schon"), format!("The folder “{path}” already exists")));
    }
    p.ensure_folder(&path);
    Ok(path)
}

/// Ordner `old` in `new` umbenennen bzw. verschieben (mit Unterordnern). Fehler, wenn das Ziel existiert oder im Ordner
/// selbst liegt.
fn folder_rename_to(p: &mut Project, old: &str, new: &str) -> Result<(), (String, String)> {
    if new == old {
        return Err(bad("Der Ordner heißt bzw. liegt schon so".into(), "The folder already has this name and place".into()));
    }
    if state::folder_within(new, old) {
        return Err(bad("Ein Ordner kann nicht in sich selbst liegen".into(), "A folder cannot be inside itself".into()));
    }
    if !p.rename_folder(old, new) {
        return Err(bad(format!("Den Ordner „{new}“ gibt es schon"), format!("The folder “{new}” already exists")));
    }
    Ok(())
}

/// Umbenennen: neuer Name des Ordners selbst (bleibt im übergeordneten Ordner). Liefert den neuen Pfad.
pub(in crate::app) fn folder_rename(p: &mut Project, old: &str, name: &str) -> Result<String, (String, String)> {
    let leaf = name.trim();
    if leaf.is_empty() {
        return Err(missing("name"));
    }
    if leaf.contains(['/', '\\']) || state::clean_folder_path(leaf) != leaf {
        return Err(bad("name ist der Name des Ordners selbst (ohne /, höchstens 60 Zeichen) – verschieben mit sessions.folder.move".into(), "name is the folder's own name (no /, at most 60 characters) – move it with sessions.folder.move".into()));
    }
    let new = join(state::folder_parent(old), leaf);
    folder_rename_to(p, old, &new)?;
    Ok(new)
}

/// Verschieben in `parent` (bestehender Ordner, leer = oberste Ebene). Liefert den neuen Pfad.
pub(in crate::app) fn folder_move(p: &mut Project, old: &str, parent_raw: &str) -> Result<String, (String, String)> {
    let parent = if parent_raw.trim().is_empty() { String::new() } else { existing_folder(p, parent_raw)? };
    let new = join(&parent, state::folder_leaf(old));
    if !parent.is_empty() && state::folder_within(&parent, old) {
        return Err(bad("Ein Ordner kann nicht in sich selbst liegen".into(), "A folder cannot be inside itself".into()));
    }
    if new.split('/').count() + p.folders.iter().filter(|f| state::folder_within(&f.path, old)).map(|f| f.path.split('/').count() - old.split('/').count()).max().unwrap_or(0) > state::MAX_FOLDER_DEPTH {
        return Err(bad(format!("Höchstens {} Ordnerebenen", state::MAX_FOLDER_DEPTH), format!("At most {} folder levels", state::MAX_FOLDER_DEPTH)));
    }
    folder_rename_to(p, old, &new)?;
    Ok(new)
}

/// Ordner einer Sitzung nach dem Umbenennen/Verschieben von `old` nach `new` (`None` = nicht betroffen).
pub(in crate::app) fn moved_group(group: &str, old: &str, new: &str) -> Option<String> {
    (!group.is_empty() && state::folder_within(group, old)).then(|| format!("{new}{}", &group[old.len()..]))
}

/// Tags aus einem Text mit Kommas.
pub(in crate::app) fn parse_tags(s: &str) -> Result<Vec<String>, (String, String)> {
    let list: Vec<String> = s.split(',').map(str::to_string).collect();
    let tags = crate::templates::TplItem::clean_tags(&list);
    if tags.len() > MAX_TAGS || tags.iter().any(|t| t.chars().count() > MAX_TAG_CHARS || t.chars().any(char::is_control)) {
        return Err(bad(format!("Höchstens {MAX_TAGS} Tags mit je höchstens {MAX_TAG_CHARS} Zeichen"), format!("At most {MAX_TAGS} tags of at most {MAX_TAG_CHARS} characters each")));
    }
    Ok(tags)
}

/// Prozess umbenennen (`id` sichtbar geprüft). Liefert den alten Namen.
pub(in crate::app) fn proc_rename(defs: &mut [procs::ProcDef], id: u64, name: &str) -> Result<String, (String, String)> {
    let name = clean_name(name, "name")?;
    if defs.iter().any(|d| d.id != id && d.name.trim().eq_ignore_ascii_case(&name)) {
        return Err(bad(format!("Einen Prozess „{name}“ gibt es schon"), format!("There is already a process “{name}”")));
    }
    let d = defs.iter_mut().find(|d| d.id == id).ok_or_else(|| er("not_found", tr("Prozess nicht gefunden", "Process not found")))?;
    Ok(std::mem::replace(&mut d.name, name))
}

/// Gruppe (leer = keine) und Reihenfolge eines Prozesses. Liefert (alte Gruppe, alte Reihenfolge).
pub(in crate::app) fn proc_set_group(defs: &mut [procs::ProcDef], id: u64, group: &str, order: Option<i64>) -> Result<(String, i64), (String, String)> {
    let group = group.trim();
    if group.chars().count() > MAX_GROUP || group.chars().any(char::is_control) {
        return Err(bad(format!("group: höchstens {MAX_GROUP} Zeichen, eine Zeile"), format!("group: at most {MAX_GROUP} characters, one line")));
    }
    if order.is_some_and(|o| !(-999..=999).contains(&o)) {
        return Err(bad("order: -999 bis 999".into(), "order: -999 to 999".into()));
    }
    let d = defs.iter_mut().find(|d| d.id == id).ok_or_else(|| er("not_found", tr("Prozess nicht gefunden", "Process not found")))?;
    let old = (std::mem::replace(&mut d.group, group.to_string()), d.order);
    if let Some(o) = order {
        d.order = o;
    }
    Ok(old)
}

fn undo(command: &str, args: Value) -> Value {
    json!([{"command": command, "args": args}])
}

/// Antwort auf eine Änderung: Ergebnis, Hinweistext für den Nutzer.
struct Done {
    result: Value,
    change: String,
}

/// Antwort beim Anlegen: Löschen darf nur der Nutzer.
fn created(mut v: Value) -> Value {
    v["undo"] = Value::Null;
    v["undo_note"] = json!(tr("Agenten löschen nie – entfernen kann es nur der Nutzer.", "Agents never delete – only the user can remove it."));
    v
}

impl App {
    /// Standardprojekt eines Aufrufs: das der eigenen Sitzung, sonst das im Hauptfenster gezeigte.
    fn cmd_home(&self, who: Caller) -> u64 {
        match who {
            Caller::Home(p) => p,
            Caller::External => self.active_project,
        }
    }

    /// Stufe im Bereich prüfen; bei einem gesperrten Bereich einmal der Hinweis „Freigeben …“.
    fn cmd_gate(&mut self, have: McpLevel, need: McpLevel, project: u64, caller: Option<u64>, how: &str) -> Result<(), (String, String)> {
        let r = acc::gate(have, need);
        if r.as_ref().is_err_and(|(code, _)| code == acc::LOCKED_CODE) {
            self.access_hint(caller, how, area_of(project));
        }
        r
    }

    /// Sitzung als Ziel: sichtbar (sonst dieselbe Meldung wie unbekannt), Stufe ihres Projekts, nie die Agenten-Kette, nie
    /// Administrator-Sitzungen, nichts bei offener Freigabe-Frage. Liefert (Sitzung, Projekt).
    fn cmd_session(&mut self, m: &AccessMap, who: Caller, a: &Value, need: McpLevel, caller: Option<u64>, how: &str) -> Result<(u64, u64), (String, String)> {
        let raw = a.get("session").cloned().unwrap_or(Value::Null);
        let Some((id, project)) = raw.as_u64().and_then(|id| self.entries.get(&id).map(|e| (id, e.meta.project))) else { return Err(no_session(&raw)) };
        let have = m.sidebar(who, project);
        if have == McpLevel::Off {
            return Err(no_session(&raw));
        }
        self.cmd_gate(have, need, project, caller, how)?;
        if let Some(e) = self.chain_blocked(caller, id) {
            return Err(e);
        }
        if self.session_admin(id) {
            return Err(er("admin_profile", tr("Diese Sitzung läuft als Administrator – Agenten ändern sie nie (nur der Nutzer).", "This session runs as administrator – agents never change it (only the user does).")));
        }
        self.mcp_check_writable(id)?;
        Ok((id, project))
    }

    /// Hinweis „Agent …: …“ (Quelle wie bei Tickets) und speichern.
    fn cmd_changed(&mut self, caller: Option<u64>, change: &str) {
        let who = caller
            .and_then(|id| self.entries.get(&id).map(|e| (id, e.display_name().to_string())))
            .map(|(id, name)| if name.trim().is_empty() { format!("#{id}") } else { access_gate::toast_name(&name) })
            .unwrap_or_default();
        let lang = state::lang();
        let text = mcp::short(&format!("{}: {change}", Source::agent(&who).label(lang)), 140);
        self.push_toast(text, super::toasts::ToastKind::Info, None);
    }

    /// Bereich `sessions` (Registry `commands::sessions`).
    pub(super) fn mcp_cmd_sessions(&mut self, args: &Value, caller: Option<u64>, how: &str) -> R {
        let call = crate::commands::resolve(args, self.plan.expert)?;
        let Some(op) = scmd::op(call.command.id) else { return Err(er("not_found", tr("Unbekannter Befehl", "Unknown command"))) };
        let need = call.command.level;
        let a = &call.args;
        let (m, who) = self.access_for(caller, how);
        let id_str = call.command.id;
        // Ordner und Projekt: Zielprojekt wählen und prüfen.
        let project = |app: &mut App| -> Result<u64, (String, String)> {
            let pid = pick_project(&app.projects, &m, who, text(a, "project"), app.cmd_home(who))?;
            app.cmd_gate(m.sidebar(who, pid), need, pid, caller, how)?;
            if !app.projects.iter().any(|p| p.id == pid) {
                return Err(no_project(&pid.to_string()));
            }
            Ok(pid)
        };
        let proj = |app: &App, pid: u64| -> usize { app.projects.iter().position(|p| p.id == pid).unwrap_or(0) };
        let shown = |s: &str| access_gate::toast_name(s);
        let done: Done = match op {
            scmd::Op::FolderList => {
                let pid = project(self)?;
                let p = &self.projects[proj(self, pid)];
                let mut ids: Vec<(&u64, &Entry)> = self.entries.iter().filter(|(_, e)| e.meta.project == pid).collect();
                ids.sort_by_key(|(id, _)| **id);
                let folders: Vec<Value> = p
                    .folders
                    .iter()
                    .map(|f| {
                        let s: Vec<u64> = ids.iter().filter(|(_, e)| e.meta.group == f.path).map(|(id, _)| **id).collect();
                        json!({"path": f.path, "color": f.color.map(crate::palette::hex_of), "collapsed": f.collapsed, "sessions": s})
                    })
                    .collect();
                let top: Vec<u64> = ids.iter().filter(|(_, e)| e.meta.group.is_empty()).map(|(id, _)| **id).collect();
                return Ok(json!({"project": {"id": p.id, "name": p.name}, "tree_view": p.tree_view, "folders": folders, "top_level": top}));
            }
            scmd::Op::FolderCreate => {
                let pid = project(self)?;
                let i = proj(self, pid);
                let path = folder_create(&mut self.projects[i], text(a, "path"))?;
                Done { result: created(json!({"ok": true, "folder": path})), change: format!("{} {}", tr("Ordner angelegt:", "Folder created:"), shown(&path)) }
            }
            scmd::Op::FolderRename | scmd::Op::FolderMove => {
                let pid = project(self)?;
                let i = proj(self, pid);
                let old = existing_folder(&self.projects[i], text(a, "folder"))?;
                let new = if op == scmd::Op::FolderRename { folder_rename(&mut self.projects[i], &old, text(a, "name"))? } else { folder_move(&mut self.projects[i], &old, text(a, "parent"))? };
                for e in self.entries.values_mut().filter(|e| e.meta.project == pid) {
                    if let Some(g) = moved_group(&e.meta.group, &old, &new) {
                        e.meta.group = g;
                    }
                }
                let back = if op == scmd::Op::FolderRename {
                    undo(id_str, json!({"project": pid.to_string(), "folder": new, "name": state::folder_leaf(&old)}))
                } else {
                    undo(id_str, json!({"project": pid.to_string(), "folder": new, "parent": state::folder_parent(&old)}))
                };
                let verb = if op == scmd::Op::FolderRename { tr("Ordner umbenannt:", "Folder renamed:") } else { tr("Ordner verschoben:", "Folder moved:") };
                Done { result: json!({"ok": true, "folder": new, "undo": back}), change: format!("{verb} {} → {}", shown(&old), shown(&new)) }
            }
            scmd::Op::FolderColor => {
                let pid = project(self)?;
                let i = proj(self, pid);
                let path = existing_folder(&self.projects[i], text(a, "folder"))?;
                let color = match a.get("color") {
                    None => return Err(missing("color")),
                    Some(Value::Null) => None,
                    Some(v) => Some(parse_color(v.as_str().unwrap_or(""))?),
                };
                let f = self.projects[i].folders.iter_mut().find(|f| f.path == path).ok_or_else(|| no_folder(&path))?;
                let old = std::mem::replace(&mut f.color, color);
                Done {
                    result: json!({"ok": true, "folder": path, "undo": undo(id_str, json!({"project": pid.to_string(), "folder": path, "color": old.map(crate::palette::hex_of)}))}),
                    change: format!("{} {}", tr("Ordnerfarbe geändert:", "Folder colour changed:"), shown(&path)),
                }
            }
            scmd::Op::SessionMove => {
                let (id, pid) = self.cmd_session(&m, who, a, need, caller, how)?;
                let raw = text(a, "folder");
                let i = proj(self, pid);
                let folder = if raw.is_empty() { String::new() } else { existing_folder(&self.projects[i], raw)? };
                let e = self.entries.get_mut(&id).ok_or_else(|| no_session(&json!(id)))?;
                let old = std::mem::replace(&mut e.meta.group, folder.clone());
                let name = shown(&e.display_name());
                Done {
                    result: json!({"ok": true, "session": id, "folder": folder, "undo": undo(id_str, json!({"session": id, "folder": old}))}),
                    change: format!("{} {name} → {}", tr("Sitzung einsortiert:", "Session moved:"), if folder.is_empty() { tr("(oberste Ebene)", "(top level)").to_string() } else { shown(&folder) }),
                }
            }
            scmd::Op::SessionColor => {
                let color = parse_color(text(a, "color"))?;
                let (id, _) = self.cmd_session(&m, who, a, need, caller, how)?;
                let e = self.entries.get_mut(&id).ok_or_else(|| no_session(&json!(id)))?;
                let old = std::mem::replace(&mut e.meta.color, color);
                let name = shown(&e.display_name());
                Done {
                    result: json!({"ok": true, "session": id, "color": crate::palette::hex_of(color), "undo": undo(id_str, json!({"session": id, "color": crate::palette::hex_of(old)}))}),
                    change: format!("{} {name}", tr("Sitzungsfarbe geändert:", "Session colour changed:")),
                }
            }
            scmd::Op::SessionTags => {
                let tags = parse_tags(text(a, "tags"))?;
                let (id, _) = self.cmd_session(&m, who, a, need, caller, how)?;
                let e = self.entries.get_mut(&id).ok_or_else(|| no_session(&json!(id)))?;
                let old = std::mem::replace(&mut e.meta.tags, tags.clone());
                let name = shown(&e.display_name());
                Done {
                    result: json!({"ok": true, "session": id, "tags": tags, "undo": undo(id_str, json!({"session": id, "tags": old.join(", ")}))}),
                    change: format!("{} {name}", tr("Tags der Sitzung geändert:", "Session tags changed:")),
                }
            }
            scmd::Op::ProjectRename => {
                let pid = project(self)?;
                let name = clean_name(text(a, "name"), "name")?;
                if self.projects.iter().any(|p| p.id != pid && p.name.trim().eq_ignore_ascii_case(&name)) {
                    // Auch ein für den Agenten unsichtbares Projekt kann den Namen haben – die Meldung nennt es nicht.
                    return Err(bad("Diesen Namen hat schon ein anderes Projekt".into(), "Another project already has this name".into()));
                }
                let i = proj(self, pid);
                let old = std::mem::replace(&mut self.projects[i].name, name.clone());
                Done {
                    result: json!({"ok": true, "project": {"id": pid, "name": name}, "undo": undo(id_str, json!({"project": pid.to_string(), "name": old}))}),
                    change: format!("{} {} → {}", tr("Projekt umbenannt:", "Project renamed:"), shown(&old), shown(&name)),
                }
            }
            scmd::Op::TemplateRename => {
                // Vorlagen sind global: Bereich „Allgemein“.
                self.cmd_gate(m.general(who), need, 0, caller, how)?;
                let given = text(a, "template");
                let Some((i, _)) = crate::templates::find(&self.templates, given) else {
                    let n = mcp::short(given, 60);
                    return Err(er("not_found", if de() { format!("Keine Vorlage „{n}“ (siehe list_templates)") } else { format!("No template “{n}” (see list_templates)") }));
                };
                let name = clean_name(text(a, "name"), "name")?;
                if self.templates.iter().enumerate().any(|(j, t)| j != i && t.name.trim().eq_ignore_ascii_case(&name)) {
                    return Err(bad(format!("Eine Vorlage „{name}“ gibt es schon"), format!("There is already a template “{name}”")));
                }
                let old = std::mem::replace(&mut self.templates[i].name, name.clone());
                crate::templates::save(&self.dir, &self.templates);
                Done {
                    result: json!({"ok": true, "template": name, "undo": undo(id_str, json!({"template": name, "name": old}))}),
                    change: format!("{} {} → {}", tr("Vorlage umbenannt:", "Template renamed:"), shown(&old), shown(&name)),
                }
            }
        };
        self.save_state();
        self.cmd_changed(caller, &done.change);
        Ok(done.result)
    }

    /// Bereich `processes` (Registry `commands::processes`): nur Einträge, die der Agent sieht (sonst dieselbe Meldung wie
    /// unbekannt), Stufe im Projekt des Prozesses (ohne Projekt „Allgemein“).
    pub(super) fn mcp_cmd_processes(&mut self, args: &Value, caller: Option<u64>, how: &str) -> R {
        let call = crate::commands::resolve(args, self.plan.expert)?;
        let Some(op) = pcmd::op(call.command.id) else { return Err(er("not_found", tr("Unbekannter Befehl", "Unknown command"))) };
        let need = call.command.level;
        let a = &call.args;
        let (m, who) = self.access_for(caller, how);
        let visible: Vec<procs::ProcDef> = self.procs.defs.iter().filter(|d| area_level(&m, who, d.project) > McpLevel::Off).cloned().collect();
        let key = a.get("process").cloned().unwrap_or(Value::Null);
        let Some(d) = procs::find(&visible, &key) else { return Err(access_gate::proc_not_found(&visible, &key.to_string(), false)) };
        let (id, project) = (d.id, d.project);
        self.cmd_gate(area_level(&m, who, project), need, project, caller, how)?;
        if let Some(why) = self.procs.save_blocked() {
            return Err(er("internal", why.to_string()));
        }
        let before = self.procs.defs.clone();
        let (result, change) = match op {
            pcmd::Op::Rename => {
                let old = proc_rename(&mut self.procs.defs, id, text(a, "name"))?;
                let name = text(a, "name").to_string();
                (
                    json!({"ok": true, "process": id, "name": name, "undo": undo(call.command.id, json!({"process": id, "name": old}))}),
                    format!("{} {} → {}", tr("Prozess umbenannt:", "Process renamed:"), access_gate::toast_name(&old), access_gate::toast_name(&name)),
                )
            }
            pcmd::Op::SetGroup => {
                let order = a.get("order").and_then(Value::as_i64);
                let (old_group, old_order) = proc_set_group(&mut self.procs.defs, id, text(a, "group"), order)?;
                let d = self.procs.defs.iter().find(|d| d.id == id).cloned().ok_or_else(|| er("not_found", tr("Prozess nicht gefunden", "Process not found")))?;
                (
                    json!({"ok": true, "process": id, "group": d.group, "order": d.order, "undo": undo(call.command.id, json!({"process": id, "group": old_group, "order": old_order}))}),
                    format!("{} {} → {}", tr("Prozess-Gruppe geändert:", "Process group changed:"), access_gate::toast_name(&d.name), if d.group.is_empty() { tr("(keine)", "(none)").to_string() } else { access_gate::toast_name(&d.group) }),
                )
            }
        };
        if let Err(e) = self.procs.save_to(&self.dir) {
            // Nicht gespeichert: nichts geändert lassen.
            self.procs.defs = before;
            return Err(er("internal", format!("{} {e}", tr("Prozessliste nicht gespeichert:", "Process list not saved:"))));
        }
        self.cmd_changed(caller, &change);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{AgentAccess, AreaLevel};

    fn project(id: u64, name: &str, folders: &[&str]) -> Project {
        let mut p = Project { id, name: name.into(), ..Project::default() };
        for f in folders {
            p.ensure_folder(f);
        }
        p
    }

    /// 1 = wie global, 2 = gesperrt, 3 = Verwalten, 4 = Lesen; Allgemein wie global.
    fn map(global: McpLevel) -> AccessMap {
        let mut m = AccessMap { global, general: AgentAccess::AS_BEFORE, ..Default::default() };
        m.projects.insert(1, AgentAccess::AS_BEFORE);
        m.projects.insert(2, AgentAccess::LOCKED);
        m.projects.insert(3, AgentAccess { level: AreaLevel::Manage, for_all: true });
        m.projects.insert(4, AgentAccess { level: AreaLevel::Read, for_all: true });
        m
    }

    fn projects() -> Vec<Project> {
        vec![project(1, "Alpha", &["a/b"]), project(2, "Secret", &["x"]), project(3, "Gamma", &[]), project(4, "Delta", &[])]
    }

    /// Kein Existenz-Orakel: ein gesperrtes Projekt (Name oder Kennung) ergibt dieselbe Meldung wie ein unbekanntes.
    #[test]
    fn locked_and_unknown_projects_give_the_same_answer() {
        let (ps, m) = (projects(), map(McpLevel::Manage));
        let who = Caller::External;
        assert_eq!(pick_project(&ps, &m, who, "alpha", 9), Ok(1));
        assert_eq!(pick_project(&ps, &m, who, "3", 9), Ok(3));
        assert_eq!(pick_project(&ps, &m, who, "", 9), Ok(9), "ohne Angabe: Standard (Stufe prüft der Aufrufer)");
        let locked = pick_project(&ps, &m, who, "Secret", 9).unwrap_err();
        let unknown = pick_project(&ps, &m, who, "Nope", 9).unwrap_err();
        assert_eq!(locked.0, "not_found");
        assert_eq!(locked, no_project("Secret"));
        assert_eq!(unknown, no_project("Nope"));
        // Dieselbe Meldung (nur der genannte Name unterscheidet sich) auch über die Kennung.
        assert_eq!(pick_project(&ps, &m, who, "2", 9).unwrap_err(), no_project("2"));
        assert_eq!(pick_project(&ps, &m, who, "99", 9).unwrap_err(), no_project("99"));
    }

    /// Verwalten nur, wo der Nutzer es ausdrücklich gesetzt hat; „wie global“ deckelt bei Steuern, Lesen bleibt Lesen,
    /// Chats (bzw. von Chats abgeleitete Sitzungen) haben höchstens Steuern.
    #[test]
    fn manage_needs_an_explicit_manage_area() {
        let m = map(McpLevel::Manage);
        let who = Caller::External;
        assert!(acc::gate(area_level(&m, who, 3), McpLevel::Manage).is_ok());
        let e = acc::gate(area_level(&m, who, 1), McpLevel::Manage).unwrap_err();
        assert_eq!((e.0.as_str(), mcp::errors::split(&e.1).0), ("forbidden", Some("manage_level")));
        assert!(acc::gate(area_level(&m, who, 1), McpLevel::Control).is_ok());
        assert_eq!(acc::gate(area_level(&m, who, 4), McpLevel::Control).unwrap_err().0, "forbidden");
        assert_eq!(acc::gate(area_level(&m, who, 2), McpLevel::Read).unwrap_err().0, acc::LOCKED_CODE);
        // Prozesse ohne Projekt und Vorlagen: „Allgemein“ (hier wie global → nie Verwalten).
        assert_eq!(mcp::errors::split(&acc::gate(area_level(&m, who, 0), McpLevel::Manage).unwrap_err().1).0, Some("manage_level"));
        // Chat-Deckel: dieselbe Karte mit Obergrenze Steuern.
        let capped = map(access_gate::cap_for_chats(McpLevel::Manage, true));
        assert_eq!(mcp::errors::split(&acc::gate(area_level(&capped, who, 3), McpLevel::Manage).unwrap_err().1).0, Some("manage_level"));
        // Globale Stufe Steuern: auch ein Verwalten-Projekt gibt nur Steuern.
        assert!(acc::gate(area_level(&map(McpLevel::Control), who, 3), McpLevel::Manage).is_err());
    }

    #[test]
    fn folders_are_created_renamed_and_moved_with_their_sessions() {
        let mut p = project(1, "Alpha", &["a/b", "c"]);
        assert_eq!(folder_create(&mut p, " x\\y/ "), Ok("x/y".to_string()));
        assert!(p.folder("x").is_some() && p.folder("x/y").is_some());
        assert_eq!(folder_create(&mut p, "x/y").unwrap_err().0, "bad_args", "gibt es schon");
        assert_eq!(folder_create(&mut p, "  ").unwrap_err().0, "bad_args");
        assert_eq!(folder_create(&mut p, "1/2/3/4/5/6/7/8/9").unwrap_err().0, "bad_args", "zu tief");
        // Umbenennen bleibt im Elternordner, Unterordner wandern mit.
        assert_eq!(folder_rename(&mut p, "a", "z"), Ok("z".to_string()));
        assert!(p.folder("z/b").is_some() && p.folder("a").is_none());
        assert_eq!(folder_rename(&mut p, "z/b", "q"), Ok("z/q".to_string()));
        assert_eq!(folder_rename(&mut p, "z/q", "c/d").unwrap_err().0, "bad_args", "kein / im Namen");
        assert_eq!(folder_rename(&mut p, "z", "c").unwrap_err().0, "bad_args", "Name vergeben");
        // Verschieben: in einen bestehenden Ordner, nie in sich selbst.
        assert_eq!(folder_move(&mut p, "z", "c"), Ok("c/z".to_string()));
        assert!(p.folder("c/z/q").is_some());
        assert_eq!(folder_move(&mut p, "c", "c/z").unwrap_err().0, "bad_args");
        assert_eq!(folder_move(&mut p, "c/z", "nope").unwrap_err().0, "not_found");
        assert_eq!(folder_move(&mut p, "c/z", ""), Ok("z".to_string()));
        assert_eq!(folder_move(&mut p, "z", "").unwrap_err().0, "bad_args", "liegt schon dort");
        // Sitzungen folgen.
        assert_eq!(moved_group("c/z/q", "c/z", "z").as_deref(), Some("z/q"));
        assert_eq!(moved_group("c/zz", "c/z", "z"), None);
        assert_eq!(moved_group("", "c/z", "z"), None);
        assert_eq!(existing_folder(&p, "nope").unwrap_err().0, "not_found");
    }

    #[test]
    fn colours_tags_and_names_are_checked() {
        assert_eq!(parse_color("#61afEF"), Ok([0x61, 0xaf, 0xef]));
        for bad_c in ["61afef", "#61afe", "#61afeg", "", "#61afef0"] {
            assert_eq!(parse_color(bad_c).unwrap_err().0, "bad_args", "{bad_c}");
        }
        assert_eq!(parse_tags(" a, #b ,A,, c "), Ok(vec!["a".to_string(), "b".to_string(), "c".to_string()]));
        assert_eq!(parse_tags(""), Ok(Vec::new()));
        assert!(parse_tags(&(0..21).map(|i| format!("t{i}")).collect::<Vec<_>>().join(",")).is_err());
        assert!(clean_name("x\ny", "name").is_err());
        assert!(clean_name(&"x".repeat(81), "name").is_err());
    }

    #[test]
    fn processes_are_renamed_and_grouped_but_nothing_else_changes() {
        let mut defs = vec![procs::ProcDef::new(1, "api", "npm run api"), procs::ProcDef::new(2, "web", "npm run dev")];
        let before = defs.clone();
        assert_eq!(proc_rename(&mut defs, 1, " backend "), Ok("api".to_string()));
        assert_eq!(defs[0].name, "backend");
        assert_eq!(proc_rename(&mut defs, 1, "WEB").unwrap_err().0, "bad_args", "Name vergeben");
        assert_eq!(proc_rename(&mut defs, 1, "").unwrap_err().0, "bad_args");
        assert_eq!(proc_set_group(&mut defs, 2, "stack", Some(2)), Ok((String::new(), 0)));
        assert_eq!((defs[1].group.as_str(), defs[1].order), ("stack", 2));
        assert_eq!(proc_set_group(&mut defs, 2, "", None), Ok(("stack".to_string(), 2)));
        assert_eq!((defs[1].group.as_str(), defs[1].order), ("", 2), "ohne order bleibt die Reihenfolge");
        assert_eq!(proc_set_group(&mut defs, 2, "x", Some(1000)).unwrap_err().0, "bad_args");
        // Befehl, Ordner, Shell, Variablen und automatischer Start bleiben unberührt.
        for (a, b) in defs.iter().zip(&before) {
            assert_eq!((&a.command, &a.cwd, &a.shell, &a.env, a.autostart, a.project), (&b.command, &b.cwd, &b.shell, &b.env, b.autostart, b.project));
        }
    }
}
