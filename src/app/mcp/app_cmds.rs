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
// Steuer- und täuschende Zeichen (Bidi, unsichtbare Trenner …) nie in Namen, Ordnern, Tags und Gruppen von Agenten (sie
// könnten die Anzeige umdrehen oder einen anderen Namen vortäuschen): eine Prüfung für alle Bereiche.
use crate::commands::names::has_bad_char;
use crate::procs;
use crate::state::Project;

/// Längste Namen (Projekt, Vorlage, Prozess).
const MAX_NAME: usize = 80;
/// Längster Name eines Ordners (eine Ebene; wie `state::clean_folder_path`).
const MAX_FOLDER_NAME: usize = 60;
/// Höchstens so viele Ordner legt ein Agent in einem Projekt an (der Nutzer selbst ist nicht begrenzt).
pub(in crate::app) const MAX_FOLDERS: usize = 200;
const MAX_TAGS: usize = 20;
const MAX_TAG_CHARS: usize = 40;
const MAX_GROUP: usize = 60;

fn no_format_chars(what: &str) -> (String, String) {
    bad(format!("{what}: keine Steuer- oder Formatzeichen (z. B. Schreibrichtung)"), format!("{what}: no control or format characters (e.g. text direction)"))
}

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
    if has_bad_char(n) {
        return Err(no_format_chars(what));
    }
    if n.chars().count() > MAX_NAME {
        return Err(bad(format!("{what}: höchstens {MAX_NAME} Zeichen"), format!("{what}: at most {MAX_NAME} characters")));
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
    // Erst auf die sichtbaren beschränken, dann suchen: ein unsichtbares Projekt gleichen Namens verdeckt kein sichtbares.
    let seen: Vec<&Project> = projects.iter().filter(|p| m.sidebar(who, p.id) > McpLevel::Off).collect();
    seen.iter().find(|p| p.id.to_string() == given).or_else(|| seen.iter().find(|p| p.name.trim().eq_ignore_ascii_case(given))).map(|p| p.id).ok_or_else(|| no_project(given))
}

/// Neuer Name für Projekt `pid`: nur gegen Projekte geprüft, die der Agent sieht (kein Orakel; Projektnamen müssen nicht
/// eindeutig sein – ein unsichtbares gleichen Namens bleibt unerwähnt).
pub(in crate::app) fn project_name_free(projects: &[Project], m: &AccessMap, who: Caller, pid: u64, name: &str) -> Result<(), (String, String)> {
    if projects.iter().any(|p| p.id != pid && m.sidebar(who, p.id) > McpLevel::Off && p.name.trim().eq_ignore_ascii_case(name.trim())) {
        return Err(bad("Diesen Namen hat schon ein anderes Projekt".into(), "Another project already has this name".into()));
    }
    Ok(())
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
    if has_bad_char(raw) {
        return Err(no_format_chars("path"));
    }
    let parts: Vec<&str> = raw.split(['/', '\\']).map(str::trim).filter(|s| !s.is_empty()).collect();
    if parts.len() > state::MAX_FOLDER_DEPTH {
        return Err(bad(format!("Höchstens {} Ordnerebenen", state::MAX_FOLDER_DEPTH), format!("At most {} folder levels", state::MAX_FOLDER_DEPTH)));
    }
    if parts.iter().any(|s| s.chars().count() > MAX_FOLDER_NAME) {
        return Err(bad(format!("Ordnernamen: höchstens {MAX_FOLDER_NAME} Zeichen je Ebene"), format!("Folder names: at most {MAX_FOLDER_NAME} characters per level")));
    }
    let path = state::clean_folder_path(raw);
    if path.is_empty() {
        return Err(missing("path"));
    }
    if p.folder(&path).is_some() {
        return Err(bad(format!("Den Ordner „{path}“ gibt es schon"), format!("The folder “{path}” already exists")));
    }
    // Neu entstehen der Ordner und fehlende übergeordnete.
    let new = (1..=parts.len()).filter(|n| p.folder(&parts[..*n].join("/")).is_none()).count();
    if p.folders.len() + new > MAX_FOLDERS {
        return Err(bad(format!("Höchstens {MAX_FOLDERS} Ordner je Projekt"), format!("At most {MAX_FOLDERS} folders per project")));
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
    if has_bad_char(leaf) {
        return Err(no_format_chars("name"));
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
    if has_bad_char(s) {
        return Err(no_format_chars("tags"));
    }
    let list: Vec<String> = s.split(',').map(str::to_string).collect();
    let tags = crate::templates::TplItem::clean_tags(&list);
    if tags.len() > MAX_TAGS || tags.iter().any(|t| t.chars().count() > MAX_TAG_CHARS) {
        return Err(bad(format!("Höchstens {MAX_TAGS} Tags mit je höchstens {MAX_TAG_CHARS} Zeichen"), format!("At most {MAX_TAGS} tags of at most {MAX_TAG_CHARS} characters each")));
    }
    Ok(tags)
}

/// Prozess umbenennen (`id` sichtbar geprüft). Namensgleichheit nur gegen Prozesse, die der Agent sieht (`seen`) – ein
/// unsichtbarer gleichen Namens bleibt unerwähnt (kein Orakel; Namen müssen in der Prozessliste nicht eindeutig sein).
/// Liefert den alten Namen.
pub(in crate::app) fn proc_rename(defs: &mut [procs::ProcDef], id: u64, name: &str, seen: &dyn Fn(&procs::ProcDef) -> bool) -> Result<String, (String, String)> {
    let name = clean_name(name, "name")?;
    if defs.iter().any(|d| d.id != id && seen(d) && d.name.trim().eq_ignore_ascii_case(&name)) {
        return Err(bad(format!("Einen Prozess „{name}“ gibt es schon"), format!("There is already a process “{name}”")));
    }
    let d = defs.iter_mut().find(|d| d.id == id).ok_or_else(|| er("not_found", tr("Prozess nicht gefunden", "Process not found")))?;
    Ok(std::mem::replace(&mut d.name, name))
}

/// Gruppe (leer = keine) und Reihenfolge eines Prozesses. Liefert (alte Gruppe, alte Reihenfolge).
pub(in crate::app) fn proc_set_group(defs: &mut [procs::ProcDef], id: u64, group: &str, order: Option<i64>) -> Result<(String, i64), (String, String)> {
    let group = group.trim();
    if has_bad_char(group) {
        return Err(no_format_chars("group"));
    }
    if group.chars().count() > MAX_GROUP {
        return Err(bad(format!("group: höchstens {MAX_GROUP} Zeichen"), format!("group: at most {MAX_GROUP} characters")));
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

/// Prozessliste ändern und speichern – an einer Kopie: scheitert die Änderung oder das Speichern, bleibt die Liste des
/// Aufrufers unverändert (`internal` mit dem Grund). Liefert die neue Liste und das Ergebnis der Änderung.
pub(in crate::app) fn change_procs<T>(
    defs: &[procs::ProcDef],
    change: impl FnOnce(&mut [procs::ProcDef]) -> Result<T, (String, String)>,
    save: impl FnOnce(&[procs::ProcDef]) -> std::io::Result<()>,
) -> Result<(Vec<procs::ProcDef>, T), (String, String)> {
    let mut next = defs.to_vec();
    let out = change(&mut next)?;
    save(&next).map_err(|e| er("internal", format!("{} {e}", tr("Prozessliste nicht gespeichert:", "Process list not saved:"))))?;
    Ok((next, out))
}

fn admin_error() -> (String, String) {
    er("admin_profile", tr("Diese Sitzung läuft als Administrator – Agenten ändern sie nie (nur der Nutzer).", "This session runs as administrator – agents never change it (only the user does)."))
}

/// Was eine Sitzung als Ziel ausschließt: die Agenten-Kette des Aufrufers (bzw. ein nicht zuzuordnender Absender),
/// eine Administrator-Sitzung, eine offene Freigabe-Frage – dieselben Prüfungen wie `chain_blocked`, `session_admin`
/// und `mcp_check_writable`. `admin` = läuft die Sitzung als Administrator (Profil eingerechnet).
pub(in crate::app) fn target_blocker(entries: &BTreeMap<u64, Entry>, unattributable: bool, caller: Option<u64>, id: u64, admin: &dyn Fn(&Entry) -> bool) -> Option<(String, String)> {
    let e = entries.get(&id)?;
    chain_blocked_in(entries, unattributable, caller, id)
        .or_else(|| admin(e).then(admin_error))
        .or_else(|| handsoff::check(entries, id).err())
        .or_else(|| writable_check(e).err())
}

/// Sitzung als Ziel (`session`): sichtbar (sonst dieselbe Meldung wie unbekannt), Stufe ihres Projekts, dann
/// [`target_blocker`]. Liefert (Sitzung, Projekt).
#[allow(clippy::too_many_arguments)]
pub(in crate::app) fn check_target(
    entries: &BTreeMap<u64, Entry>,
    m: &AccessMap,
    who: Caller,
    raw: &Value,
    need: McpLevel,
    unattributable: bool,
    caller: Option<u64>,
    admin: &dyn Fn(&Entry) -> bool,
) -> Result<(u64, u64), (String, String)> {
    let Some((id, project)) = raw.as_u64().and_then(|id| entries.get(&id).map(|e| (id, e.meta.project))) else { return Err(no_session(raw)) };
    let have = m.sidebar(who, project);
    if have == McpLevel::Off {
        return Err(no_session(raw));
    }
    acc::gate(have, need)?;
    target_blocker(entries, unattributable, caller, id, admin).map_or(Ok((id, project)), Err)
}

/// Ordner `folder` (samt Unterordnern) im Projekt umbenennen/verschieben nur, wenn keine Sitzung darin als Ziel
/// ausgeschlossen ist (Agenten-Kette, Administrator, offene Freigabe-Frage) – sonst änderte der Agent über den Ordner
/// deren Einsortierung.
pub(in crate::app) fn subtree_blocker(entries: &BTreeMap<u64, Entry>, unattributable: bool, caller: Option<u64>, project: u64, folder: &str, admin: &dyn Fn(&Entry) -> bool) -> Result<(), (String, String)> {
    let inside = entries.iter().filter(|(_, e)| e.meta.project == project && !e.meta.group.is_empty() && state::folder_within(&e.meta.group, folder));
    for (id, _) in inside {
        if let Some((code, msg)) = target_blocker(entries, unattributable, caller, *id, admin) {
            return Err((code, format!("{msg} {}", if de() { format!("(Sitzung {id} im Ordner)") } else { format!("(session {id} in the folder)") })));
        }
    }
    Ok(())
}

/// Vorlage `given` umbenennen. Solange ein Vorlagen-Editor, eine Start-Rückfrage oder der Vorlagen-Dialog offen ist
/// (`dialog_open`), nie (`busy`): beides findet seine Vorlage sonst womöglich unter dem neuen Namen. Liefert (alt, neu).
pub(in crate::app) fn template_rename(list: &mut [crate::templates::Template], given: &str, name: &str, dialog_open: bool) -> Result<(String, String), (String, String)> {
    if dialog_open {
        return Err(er("busy", tr("Im Hub ist gerade ein Vorlagen-Editor oder eine Start-Rückfrage offen – Vorlagen umbenennen geht erst, wenn der Nutzer sie geschlossen hat.", "A template editor or start confirmation is open in the hub – templates can be renamed once the user has closed it.")));
    }
    let Some((i, _)) = crate::templates::find(list, given) else {
        let n = mcp::short(given, 60);
        return Err(er("not_found", if de() { format!("Keine Vorlage „{n}“ (siehe list_templates)") } else { format!("No template “{n}” (see list_templates)") }));
    };
    let name = clean_name(name, "name")?;
    if list.iter().enumerate().any(|(j, t)| j != i && t.name.trim().eq_ignore_ascii_case(&name)) {
        return Err(bad(format!("Eine Vorlage „{name}“ gibt es schon"), format!("There is already a template “{name}”")));
    }
    let old = std::mem::replace(&mut list[i].name, name.clone());
    Ok((old, name))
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

    /// Stufe `have` im Bereich `area` gegen `need` prüfen (`acc::gate`: `project_locked` bzw. `manage_level`); bei einem
    /// gesperrten Bereich einmal der Hinweis „Freigeben …“. Gemeinsame Hilfe der App-Befehle aller Bereiche.
    pub(in crate::app) fn cmd_gate(&mut self, have: McpLevel, need: McpLevel, area: Area, caller: Option<u64>, how: &str) -> Result<(), (String, String)> {
        let r = acc::gate(have, need);
        if r.as_ref().is_err_and(|(code, _)| code == acc::LOCKED_CODE) {
            self.access_hint(caller, how, area);
        }
        r
    }

    /// [`App::cmd_gate`] im Bereich „Allgemein“ mit der Momentaufnahme aus `access_for` (Chats und `chat_rooted`-Sitzungen
    /// höchstens Steuern).
    pub(in crate::app) fn general_gate(&mut self, need: McpLevel, caller: Option<u64>, how: &str) -> Result<(), (String, String)> {
        let (m, who) = self.access_for(caller, how);
        self.cmd_gate(m.general(who), need, Area::General, caller, how)
    }

    /// Läuft die Sitzung als Administrator (Profil eingerechnet, wie `session_admin`)?
    fn admin_of(&self, e: &Entry) -> bool {
        e.meta.runs_as_admin(self.profile(e.meta.profile))
    }

    /// Sitzung als Ziel ([`check_target`]): sichtbar, Stufe ihres Projekts, nie die Agenten-Kette, nie
    /// Administrator-Sitzungen, nichts bei offener Freigabe-Frage. Liefert (Sitzung, Projekt).
    fn cmd_session(&self, m: &AccessMap, who: Caller, a: &Value, need: McpLevel, caller: Option<u64>) -> Result<(u64, u64), (String, String)> {
        let raw = a.get("session").cloned().unwrap_or(Value::Null);
        check_target(&self.entries, m, who, &raw, need, self.mcp.unattributable, caller, &|e| self.admin_of(e))
    }

    /// Hinweis „Agent …: …“ (Quelle wie bei Tickets; Name des Agenten entschärft) – gemeinsame Hilfe der App-Befehle aller
    /// Bereiche.
    pub(in crate::app) fn cmd_changed(&mut self, caller: Option<u64>, change: &str) {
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
            app.cmd_gate(m.sidebar(who, pid), need, area_of(pid), caller, how)?;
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
                // Wie S5: nicht, wenn im Teilbaum eine Sitzung liegt, die kein Agent als Ziel haben darf.
                subtree_blocker(&self.entries, self.mcp.unattributable, caller, pid, &old, &|e| self.admin_of(e))?;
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
                let (id, pid) = self.cmd_session(&m, who, a, need, caller)?;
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
                let (id, _) = self.cmd_session(&m, who, a, need, caller)?;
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
                let (id, _) = self.cmd_session(&m, who, a, need, caller)?;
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
                project_name_free(&self.projects, &m, who, pid, &name)?;
                let i = proj(self, pid);
                let old = std::mem::replace(&mut self.projects[i].name, name.clone());
                Done {
                    result: json!({"ok": true, "project": {"id": pid, "name": name}, "undo": undo(id_str, json!({"project": pid.to_string(), "name": old}))}),
                    change: format!("{} {} → {}", tr("Projekt umbenannt:", "Project renamed:"), shown(&old), shown(&name)),
                }
            }
            scmd::Op::TemplateRename => {
                // Vorlagen sind global: Bereich „Allgemein“.
                self.cmd_gate(m.general(who), need, Area::General, caller, how)?;
                let open = self.template_dialog_open();
                let (old, name) = template_rename(&mut self.templates, text(a, "template"), text(a, "name"), open)?;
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
        self.cmd_gate(area_level(&m, who, project), need, area_of(project), caller, how)?;
        if let Some(why) = self.procs.save_blocked() {
            return Err(er("internal", why.to_string()));
        }
        let seen: Vec<u64> = visible.iter().map(|d| d.id).collect();
        let save = |defs: &[procs::ProcDef]| self.procs.save_defs(&self.dir, defs);
        // An einer Kopie: scheitert das Speichern, bleibt die Liste unverändert.
        let (next, (result, change)) = match op {
            pcmd::Op::Rename => change_procs(
                &self.procs.defs,
                |defs| {
                    let old = proc_rename(defs, id, text(a, "name"), &|d| seen.contains(&d.id))?;
                    let name = text(a, "name").to_string();
                    Ok((
                        json!({"ok": true, "process": id, "name": name, "undo": undo(call.command.id, json!({"process": id, "name": old}))}),
                        format!("{} {} → {}", tr("Prozess umbenannt:", "Process renamed:"), access_gate::toast_name(&old), access_gate::toast_name(&name)),
                    ))
                },
                save,
            )?,
            pcmd::Op::SetGroup => change_procs(
                &self.procs.defs,
                |defs| {
                    let order = a.get("order").and_then(Value::as_i64);
                    let (old_group, old_order) = proc_set_group(defs, id, text(a, "group"), order)?;
                    let d = defs.iter().find(|d| d.id == id).cloned().ok_or_else(|| er("not_found", tr("Prozess nicht gefunden", "Process not found")))?;
                    Ok((
                        json!({"ok": true, "process": id, "group": d.group, "order": d.order, "undo": undo(call.command.id, json!({"process": id, "group": old_group, "order": old_order}))}),
                        format!("{} {} → {}", tr("Prozess-Gruppe geändert:", "Process group changed:"), access_gate::toast_name(&d.name), if d.group.is_empty() { tr("(keine)", "(none)").to_string() } else { access_gate::toast_name(&d.group) }),
                    ))
                },
                save,
            )?,
        };
        self.procs.defs = next;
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
        assert_eq!(proc_rename(&mut defs, 1, " backend ", &|_| true), Ok("api".to_string()));
        assert_eq!(defs[0].name, "backend");
        assert_eq!(proc_rename(&mut defs, 1, "WEB", &|_| true).unwrap_err().0, "bad_args", "Name vergeben");
        assert_eq!(proc_rename(&mut defs, 1, "", &|_| true).unwrap_err().0, "bad_args");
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

    /// #527 Review: Namensgleichheit nur gegen Sichtbares – ein versteckter Prozess bzw. ein gesperrtes Projekt gleichen
    /// Namens verrät sich nicht; ein unsichtbares Projekt gleichen Namens verdeckt kein sichtbares.
    #[test]
    fn name_clashes_only_count_what_the_agent_sees() {
        let mut defs = vec![procs::ProcDef::new(1, "api", "x"), procs::ProcDef::new(2, "secret-job", "y"), procs::ProcDef::new(3, "web", "z")];
        let seen = |d: &procs::ProcDef| d.id != 2;
        assert_eq!(proc_rename(&mut defs, 1, "Secret-Job", &seen), Ok("api".to_string()), "versteckter Name ist kein Hindernis");
        assert_eq!(proc_rename(&mut defs, 1, "WEB", &seen).unwrap_err().0, "bad_args", "sichtbarer Name bleibt vergeben");
        let (ps, m) = (projects(), map(McpLevel::Manage));
        let who = Caller::External;
        assert_eq!(project_name_free(&ps, &m, who, 1, "secret"), Ok(()), "gesperrtes Projekt zählt nicht");
        assert_eq!(project_name_free(&ps, &m, who, 1, " gamma ").unwrap_err().0, "bad_args");
        assert_eq!(project_name_free(&ps, &m, who, 3, "Gamma"), Ok(()), "eigener Name");
        // Gesperrtes Projekt vor einem sichtbaren gleichen Namens: gefunden wird das sichtbare.
        let ps = vec![project(2, "Twin", &[]), project(1, "Twin", &[])];
        assert_eq!(pick_project(&ps, &m, who, "twin", 9), Ok(1));
    }

    /// #527 Review: Steuer- und Formatzeichen (Bidi, unsichtbare Trenner) nie in Namen, Ordnern, Tags, Gruppen; Längen und
    /// Ordnerzahl begrenzt.
    #[test]
    fn control_and_format_characters_and_sizes_are_refused() {
        for c in ['\u{202e}', '\u{2066}', '\u{2069}', '\u{200b}', '\u{feff}', '\u{2028}', '\u{00ad}', '\u{e0041}', '\u{1b}', '\u{85}'] {
            assert!(crate::commands::names::bad_char(c), "{:04x}", c as u32);
            let s = format!("a{c}b");
            assert_eq!(clean_name(&s, "name").unwrap_err().0, "bad_args");
            assert_eq!(parse_tags(&s).unwrap_err().0, "bad_args");
            assert_eq!(proc_set_group(&mut [procs::ProcDef::new(1, "p", "x")], 1, &s, None).unwrap_err().0, "bad_args");
            let mut p = project(1, "Alpha", &["a"]);
            assert_eq!(folder_create(&mut p, &format!("x/{s}")).unwrap_err().0, "bad_args");
            assert_eq!(folder_rename(&mut p, "a", &s).unwrap_err().0, "bad_args");
            assert_eq!(p.folders.len(), 1, "nichts angelegt");
        }
        for c in ['ä', 'é', '日', '😀', '-', ' '] {
            assert!(!crate::commands::names::has_bad_char(&c.to_string()), "{c}");
        }
        let mut p = project(1, "Alpha", &[]);
        assert_eq!(folder_create(&mut p, &"x".repeat(61)).unwrap_err().0, "bad_args", "Ordnername zu lang");
        assert!(folder_create(&mut p, &"x".repeat(60)).is_ok());
        for i in 1..MAX_FOLDERS {
            p.ensure_folder(&format!("f{i}"));
        }
        assert_eq!(p.folders.len(), MAX_FOLDERS);
        assert_eq!(folder_create(&mut p, "one-more").unwrap_err().0, "bad_args", "Obergrenze");
        p.folders.pop();
        assert_eq!(folder_create(&mut p, "new/child").unwrap_err().0, "bad_args", "zwei neue Ordner passen nicht mehr");
        assert!(folder_create(&mut p, "new").is_ok());
        assert!(proc_set_group(&mut [procs::ProcDef::new(1, "p", "x")], 1, &"g".repeat(61), None).is_err());
        assert!(parse_tags(&"t".repeat(41)).is_err());
    }

    fn entry(id: u64, project: u64, group: &str) -> Entry {
        Entry::new(SessionMeta { id, project, group: group.into(), ..SessionMeta::default() })
    }

    /// Sitzungen: 1 frei (Projekt 1, Ordner a/b), 2 = Vorfahr des Aufrufers 9, 3 = Administrator, 4 = Chat mit offener
    /// Freigabe-Frage, 5 im gesperrten Projekt 2, 6 im Lese-Projekt 4; 9 = Aufrufer (Kette [2]).
    fn entries() -> BTreeMap<u64, Entry> {
        let mut m = BTreeMap::new();
        m.insert(1, entry(1, 1, "a/b"));
        m.insert(2, entry(2, 1, "a"));
        let mut admin = entry(3, 1, "c");
        admin.meta.admin = true;
        m.insert(3, admin);
        let mut ask = entry(4, 1, "d");
        ask.meta.kind = SessionKind::Chat;
        ask.status = ClaudeStatus::Permission;
        m.insert(4, ask);
        m.insert(5, entry(5, 2, ""));
        m.insert(6, entry(6, 4, ""));
        let mut caller = entry(9, 1, "");
        caller.meta.agent_chain = vec![2];
        m.insert(9, caller);
        m
    }

    fn admin(e: &Entry) -> bool {
        e.meta.runs_as_admin(None)
    }

    fn reason(e: &(String, String)) -> (String, Option<String>) {
        (e.0.clone(), mcp::errors::split(&e.1).0.map(str::to_string))
    }

    /// Ziel-Sitzung (`sessions.session.*`): Kette, Administrator, offene Freigabe-Frage, gesperrtes Projekt (= unbekannt),
    /// Stufe.
    #[test]
    fn session_targets_are_checked_like_writes() {
        let (es, m) = (entries(), map(McpLevel::Manage));
        let who = Caller::External;
        let check = |id: Value, need| check_target(&es, &m, who, &id, need, false, Some(9), &admin);
        assert_eq!(check(json!(1), McpLevel::Control), Ok((1, 1)));
        assert_eq!(check(json!(9), McpLevel::Control), Ok((9, 1)), "die eigene Sitzung färben/taggen ist erlaubt (S5)");
        assert_eq!(reason(&check(json!(2), McpLevel::Control).unwrap_err()), ("forbidden".into(), Some("agent_chain".into())));
        assert_eq!(check(json!(3), McpLevel::Control).unwrap_err().0, "admin_profile");
        assert_eq!(check(json!(4), McpLevel::Control).unwrap_err().0, "permission_pending");
        // Gesperrtes Projekt: dieselbe Antwort wie eine unbekannte Sitzung.
        assert_eq!(check(json!(5), McpLevel::Control).unwrap_err(), no_session(&json!(5)));
        assert_eq!(check(json!(77), McpLevel::Control).unwrap_err(), no_session(&json!(77)));
        assert_eq!(check(json!("1"), McpLevel::Control).unwrap_err().0, "not_found");
        assert_eq!(check(json!(6), McpLevel::Control).unwrap_err().0, "forbidden", "Lese-Projekt");
        assert_eq!(reason(&check(json!(1), McpLevel::Manage).unwrap_err()).1.as_deref(), Some("manage_level"), "wie global → kein Verwalten");
        // Nicht zuzuordnender Absender: nie in eine Sitzung einer Kette.
        assert!(check_target(&es, &m, who, &json!(2), McpLevel::Control, true, None, &admin).is_err());
    }

    /// Ordner umbenennen/verschieben: nicht, wenn im Teilbaum eine ausgeschlossene Sitzung liegt.
    #[test]
    fn folders_with_protected_sessions_stay_where_they_are() {
        let es = entries();
        let block = |folder: &str| subtree_blocker(&es, false, Some(9), 1, folder, &admin);
        assert_eq!(reason(&block("a").unwrap_err()), ("forbidden".into(), Some("agent_chain".into())), "Vorfahr liegt in a");
        assert!(block("a/b").is_ok(), "nur die freie Sitzung 1");
        assert_eq!(block("c").unwrap_err().0, "admin_profile");
        assert_eq!(block("d").unwrap_err().0, "permission_pending");
        assert!(block("e").is_ok(), "leerer Ordner");
        assert!(subtree_blocker(&es, false, Some(9), 2, "a", &admin).is_ok(), "anderes Projekt");
        assert!(block("a").unwrap_err().1.contains('2'), "nennt die Sitzung");
    }

    /// Vorlage umbenennen: nie bei offenem Editor/offener Rückfrage (`busy`), sonst wie bisher.
    #[test]
    fn templates_are_not_renamed_while_a_template_dialog_is_open() {
        use crate::templates::{Template, TplItem};
        let mut list = vec![Template::terminal("A", TplItem::default()), Template::terminal("C", TplItem::default())];
        let before = list.clone();
        assert_eq!(template_rename(&mut list, "A", "A-alt", true).unwrap_err().0, "busy");
        assert_eq!(list, before, "nichts geändert");
        assert_eq!(template_rename(&mut list, "a", "A-alt", false), Ok(("A".into(), "A-alt".into())));
        assert_eq!(template_rename(&mut list, "C", "a-ALT", false).unwrap_err().0, "bad_args", "Name vergeben");
        assert_eq!(template_rename(&mut list, "nope", "x", false).unwrap_err().0, "not_found");
        assert_eq!(template_rename(&mut list, "C", "x\u{202e}y", false).unwrap_err().0, "bad_args");
    }

    /// Prozessliste: scheitert das Speichern (oder die Änderung), bleibt die Liste unverändert.
    #[test]
    fn the_process_list_is_kept_when_saving_fails() {
        let defs = vec![procs::ProcDef::new(1, "api", "x")];
        let rename = |d: &mut [procs::ProcDef]| proc_rename(d, 1, "backend", &|_| true);
        let e = change_procs(&defs, rename, |_| Err(std::io::Error::other("disk full"))).unwrap_err();
        assert_eq!(e.0, "internal");
        assert!(e.1.contains("disk full"));
        assert_eq!(defs[0].name, "api");
        let e = change_procs(&defs, |d| proc_rename(d, 1, "", &|_| true), |_| panic!("ohne gültige Änderung wird nicht gespeichert")).unwrap_err();
        assert_eq!(e.0, "bad_args");
        let mut saved = Vec::new();
        let (next, old) = change_procs(&defs, rename, |d| {
            saved = d.to_vec();
            Ok(())
        })
        .unwrap();
        assert_eq!((old.as_str(), next[0].name.as_str(), saved[0].name.as_str()), ("api", "backend", "backend"));
    }
}
