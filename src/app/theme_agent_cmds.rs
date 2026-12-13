//! App-Befehle des Bereichs `themes` (#527, 3.12.0; Registry `crate::commands::themes`). `run_app_command` steht in
//! `access::OWN_TOOLS`: die Prüfung vor der Ausführung greift hier nicht, deshalb prüft jeder Befehl selbst:
//!
//! * **Stufe:** Verwalten im Bereich „Allgemein“ (Themes gelten für die ganze App). Die Momentaufnahme kommt aus
//!   `access_for` – Chats und von Chats abgeleitete Sitzungen bekommen nie mehr als Steuern (`manage_level`).
//! * **Nicht, solange der Nutzer an Themes arbeitet** (Editor, Umbenennen, Löschen, Datei-Arbeit im Hintergrund): `busy`.
//! * **Farben nur an eigenen Kopien:** `themes.color.set` ändert nur Themes, die ein Agent in diesem Lauf mit
//!   `themes.theme.copy` angelegt hat und deren Datei seitdem nur Agenten geschrieben haben ([`AgentThemes`]: im Speicher,
//!   je Datei mit Fingerabdruck des Inhalts; kein neues Feld im öffentlichen Format `themes/*.json`). Hat der Nutzer die
//!   Kopie gelöscht, bearbeitet oder liegt unter dem Dateinamen inzwischen ein anderes Theme, gilt sie nicht mehr als eigene.
//! * **Lesbarkeit:** Eine Farbänderung darf keinen Hinweis der Regeln [`GUARDED`] (unabhängig davon, ob der Nutzer sie
//!   ausgeschaltet hat) neu erzeugen oder verschlechtern – verglichen mit dem Stand beim Anlegen der Kopie (dem Theme, das
//!   der Nutzer schon hatte; `checks::measures`). Damit bleibt jeder angenommene Stand mindestens so lesbar wie die
//!   Vorlage, und der Gegenbefehl (`undo`) geht immer durch. Ein Agent soll keine Freigabe-Frage oder Warnung unsichtbar
//!   machen können.
//! * Schreiben nur über `theme::file::write` (bewahrt unbekannte Inhalte neuerer Versionen), danach `reload_themes`.
//! * Jede Änderung: Hinweis mit dem Agenten als Quelle, Antwort mit `undo` (Gegenbefehle) – beim Anlegen `undo: null`
//!   mit Hinweis (löschen darf nur der Nutzer). Ein Gegenbefehl stellt genau den vorigen Wert wieder her, auch einen
//!   Namen, den ein Agent selbst so nicht setzen dürfte (Formatzeichen, über 80 Zeichen), oder ein gewähltes Theme, das es
//!   nicht mehr gibt – aber nur genau diesen Wert und nur, solange niemand anders etwas geändert hat.
//! * Kopien: höchstens [`MAX_COPIES`] je Lauf; nur Bilder, auf die das Theme verweist (gemessen und gelesen dieselben,
//!   höchstens [`MAX_COPY_BYTES`]); nur unter einem Dateinamen, zu dem es weder Datei noch Bilderordner gibt (ein übrig
//!   gebliebener Ordner gehört vielleicht dem Nutzer – nie aufräumen, nie mitbenutzen).

use super::*;
use crate::access::{self as acc, Area};
use crate::commands::{names, themes as tcmd};
use crate::mcp::McpLevel;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

type R = Result<Value, (String, String)>;

/// Längster Theme-Name (wie der Editor).
const MAX_NAME: usize = 80;
/// Höchstens so viele Farben je Aufruf.
pub(super) const MAX_COLORS: usize = 64;
/// Bilder eines Hintergrunds kopiert ein Agent nur bis zu dieser Größe (läuft in der UI-Schleife); größere kopiert der
/// Nutzer selbst (Duplizieren im Hintergrund).
const MAX_COPY_BYTES: u64 = 32 * 1024 * 1024;
/// Höchstens so viele Kopien legen Agenten je Paneldeck-Lauf an.
const MAX_COPIES: usize = 20;
/// Regeln der Design-Prüfung, die eine Farbänderung eines Agenten nicht neu verletzen darf.
pub(super) const GUARDED: [Rule; 4] = [Rule::Contrast, Rule::Distinct, Rule::Status, Rule::Terminal];

/// Kennzahlen der geschützten Hinweise eines Themes: (Regel, Schlüssel, Wert; größer = besser).
pub(super) type Baseline = Vec<(Rule, String, f64)>;

/// Was Paneldeck sich zu Themes merkt, die Agenten angelegt, umbenannt oder gewählt haben – nur im Speicher (#527).
#[derive(Default)]
pub(super) struct AgentThemes {
    marks: HashMap<PathBuf, Mark>,
    /// Kopien in diesem Lauf (höchstens [`MAX_COPIES`]).
    copies: usize,
    /// Letzter Wechsel durch einen Agenten: (gewählt, vorher gespeicherter Wert genau).
    switched: Option<(String, String)>,
}

/// Eine Theme-Datei, die zuletzt ein Agent geschrieben hat.
struct Mark {
    /// SHA-256 des Inhalts nach dem Schreiben – stimmt er nicht mehr, hat jemand anders die Datei geändert.
    print: [u8; 32],
    /// Nur Kopien eines Agenten: Stand der Design-Prüfung beim Anlegen.
    baseline: Option<Baseline>,
    /// Nach einem Umbenennen: (gesetzter Name, voriger Name genau).
    renamed: Option<(String, String)>,
}

/// Fingerabdruck einer Theme-Datei (keine echte Datei oder über 4 MB: `None`).
fn print_of(path: &Path) -> Option<[u8; 32]> {
    use sha2::Digest;
    let m = std::fs::symlink_metadata(path).ok()?;
    if !m.is_file() || m.len() > 4 * 1024 * 1024 {
        return None;
    }
    Some(sha2::Sha256::digest(std::fs::read(path).ok()?).into())
}

impl AgentThemes {
    /// Merkzeichen von `path`, nur wenn die Datei seit dem letzten Schreiben durch einen Agenten unverändert ist.
    fn current(&self, path: &Path) -> Option<&Mark> {
        self.marks.get(path).filter(|m| print_of(path) == Some(m.print))
    }

    /// Stand beim Anlegen, wenn `path` eine unveränderte Kopie eines Agenten ist.
    fn copy_baseline(&self, path: &Path) -> Option<&Baseline> {
        self.current(path).and_then(|m| m.baseline.as_ref())
    }

    /// Darf `requested` als genauer Gegenwert eines Umbenennens durch einen Agenten gesetzt werden?
    fn name_restorable(&self, path: &Path, current: &str, requested: &str) -> bool {
        self.current(path).and_then(|m| m.renamed.as_ref()).is_some_and(|(set, prev)| set == current && prev == requested)
    }

    /// Bisherige Angaben zu `path` (vor dem Schreiben abfragen): Stand beim Anlegen, letztes Umbenennen.
    fn prior(&self, path: &Path) -> (Option<Baseline>, Option<(String, String)>) {
        self.current(path).map(|m| (m.baseline.clone(), m.renamed.clone())).unwrap_or_default()
    }

    /// Ein Agent hat `path` geschrieben: Fingerabdruck des neuen Inhalts merken.
    fn wrote(&mut self, path: &Path, baseline: Option<Baseline>, renamed: Option<(String, String)>) {
        match print_of(path) {
            Some(print) => self.marks.insert(path.to_path_buf(), Mark { print, baseline, renamed }),
            None => self.marks.remove(path),
        };
    }

    /// Der Nutzer hat das Theme gelöscht: vergessen.
    pub(super) fn forget(&mut self, path: &Path) {
        self.marks.remove(path);
    }
}

/// Kennzahlen der geschützten Hinweise.
pub(super) fn baseline(t: &Theme) -> Baseline {
    guarded_hints(t).iter().flat_map(|h| checks::measures(t, h).into_iter().map(move |(k, v)| (h.rule, k, v))).collect()
}

/// Freie Datei für eine Kopie: weder `<name>.json` noch der Bilderordner `<name>/` gibt es schon.
fn free_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let taken = |p: &Path| std::fs::symlink_metadata(p).is_ok() || crate::theme::background::folder_of(p).is_none_or(|f| std::fs::symlink_metadata(f).is_ok());
    let first = file::file_for(dir, name);
    if !taken(&first) {
        return Some(first);
    }
    let stem = first.file_stem()?.to_str()?.to_string();
    (2..1000).map(|i| dir.join(format!("{stem}-{i}.json"))).find(|p| !taken(p))
}

fn de() -> bool {
    crate::state::lang() == Lang::De
}

fn tr(de: &'static str, en: &'static str) -> &'static str {
    crate::state::t(de, en)
}

fn er(code: &str, msg: impl Into<String>) -> (String, String) {
    (code.to_string(), msg.into())
}

fn bad(de_msg: String, en_msg: String) -> (String, String) {
    crate::mcp::errors::er("bad_args", "bad_args", if de() { de_msg } else { en_msg })
}

fn text<'a>(a: &'a Value, k: &str) -> &'a str {
    a.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("")
}

fn no_theme(name: &str) -> (String, String) {
    let n = crate::mcp::short(name, 60);
    er("not_found", if de() { format!("Kein Theme „{n}“ (siehe theme_list)") } else { format!("No theme “{n}” (see theme_list)") })
}

fn undo(command: &str, args: Value) -> Value {
    json!([{"command": command, "args": args}])
}

/// Theme nach genauem Namen (wie `theme_get`).
pub(super) fn find<'a>(themes: &'a [Theme], name: &str) -> Result<&'a Theme, (String, String)> {
    let n = name.trim();
    themes.iter().find(|t| t.name == n).ok_or_else(|| no_theme(n))
}

/// Name des tatsächlich verwendeten Themes (das gewählte, sonst das erste – wie `App::theme`).
pub(super) fn effective(themes: &[Theme], chosen: &str) -> String {
    themes.iter().find(|t| t.name == chosen).or(themes.first()).map(|t| t.name.clone()).unwrap_or_default()
}

/// Ist `name` eine Terminalfarbe (`fg`, `bg`, `cursor`, `selection`, `ansi0`–`ansi15`)?
fn terminal_name(name: &str) -> bool {
    if matches!(name, "fg" | "bg" | "cursor" | "selection") {
        return true;
    }
    match name.strip_prefix("ansi") {
        Some(n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && (n == "0" || !n.starts_with('0')) => n.parse::<usize>().is_ok_and(|i| i < 16),
        _ => false,
    }
}

/// Hinweise der geschützten Regeln ([`GUARDED`]) als (Regel, Farben).
fn guarded_hints(t: &Theme) -> Vec<checks::Hint> {
    checks::run_with(t, None, |r| GUARDED.contains(&r))
}

/// Farben `colors` auf eine Kopie von `t` anwenden (rein). Liefert das neue Theme und die Gegenwerte für `undo`
/// (vorheriger Wert je Name; `null` = abgeleitet). Lehnt unbekannte Namen, falsche Werte, Verweise im Kreis und jeden
/// Hinweis der geschützten Regeln ab, den es in `base` (Stand beim Anlegen der Kopie) nicht oder nur besser gab – dann
/// ändert sich nichts.
pub(super) fn apply_colors(t: &Theme, colors: &Map<String, Value>, base: &Baseline) -> Result<(Theme, Map<String, Value>), (String, String)> {
    if colors.is_empty() {
        return Err(bad("colors ist leer".into(), "colors is empty".into()));
    }
    if colors.len() > MAX_COLORS {
        return Err(bad(format!("colors: höchstens {MAX_COLORS} Einträge"), format!("colors: at most {MAX_COLORS} entries")));
    }
    let mut next = t.clone();
    let mut back = Map::new();
    for (k, v) in colors {
        let shown = crate::mcp::short(k, 40);
        if terminal_name(k) {
            let c = v.as_str().filter(|s| s.trim().len() == 7).and_then(parse_hex);
            let Some(c) = c else {
                return Err(bad(format!("{shown}: Terminalfarben sind #RRGGBB"), format!("{shown}: terminal colours take #RRGGBB")));
            };
            let old = tokens::terminal_color(t, k).map(|o| to_hex(o.to_opaque())).unwrap_or_default();
            theme::set_color(&mut next, k, c);
            back.insert(k.clone(), json!(old));
        } else if tokens::is_ui(k) {
            match v {
                Value::Null => {
                    next.ui.remove(k.as_str());
                }
                Value::String(s) => match Spec::parse(s) {
                    Ok(spec) => {
                        next.ui.insert(k.clone(), spec);
                    }
                    Err(_) => {
                        let sv = crate::mcp::short(s, 24);
                        return Err(bad(
                            format!("{shown}: „{sv}“ ist kein Wert (#RRGGBB, #RRGGBBAA, @name, @name/NN oder null)"),
                            format!("{shown}: “{sv}” is not a value (#RRGGBB, #RRGGBBAA, @name, @name/NN or null)"),
                        ));
                    }
                },
                _ => return Err(bad(format!("{shown}: Text oder null"), format!("{shown}: string or null"))),
            }
            back.insert(k.clone(), t.ui.get(k.as_str()).map(|s| json!(s.to_text())).unwrap_or(Value::Null));
        } else {
            return Err(bad(format!("Unbekannte Farbe „{shown}“ (siehe theme_get: terminal, colors)"), format!("Unknown colour “{shown}” (see theme_get: terminal, colors)")));
        }
    }
    if let Some(c) = tokens::find_cycle(&next) {
        return Err(bad(format!("Verweise im Kreis: {}", c.join(" → ")), format!("Links form a loop: {}", c.join(" → "))));
    }
    // Jede Teilprüfung eines Hinweises muss es beim Anlegen schon gegeben haben, mit mindestens so schlechtem Wert.
    let known = |r: Rule, k: &str, v: f64| base.iter().any(|(br, bk, bv)| *br == r && bk == k && v >= *bv - 1e-9);
    let lang = crate::state::lang();
    let new: Vec<String> = guarded_hints(&next)
        .into_iter()
        .filter(|h| checks::measures(&next, h).iter().any(|(k, v)| !known(h.rule, k, *v)))
        .map(|h| format!("{}: {}", h.rule.label(lang), h.msg.get(lang)))
        .take(3)
        .collect();
    if !new.is_empty() {
        return Err(bad(
            format!("Nicht geändert – danach wäre etwas schlecht lesbar oder nicht unterscheidbar: {}", new.join(" · ")),
            format!("Not changed – afterwards something would be hard to read or to tell apart: {}", new.join(" · ")),
        ));
    }
    Ok((next, back))
}

/// Name einer Kopie: angegeben (geprüft) oder der Name der Vorlage ohne Steuer-/Formatzeichen, gekürzt, mit Nummer.
fn copy_name(given: &str, source: &str, taken: &[String]) -> Result<String, (String, String)> {
    if given.is_empty() {
        let base: String = source.chars().filter(|c| !names::bad_char(*c)).take(MAX_NAME - 6).collect();
        let base = if base.trim().is_empty() { "Theme" } else { base.trim() };
        return names::clean_name(&file::unique_name(base, taken), "name", MAX_NAME);
    }
    names::clean_name(given, "name", MAX_NAME)
}

/// Größe der Hintergrundbilder eines gespeicherten Themes (ohne sie zu lesen) – dieselben Dateien, die
/// `bg_files::existing_files` liest.
fn background_bytes(t: &Theme) -> u64 {
    let (Some(b), Some(src)) = (&t.background, &t.source) else { return 0 };
    b.files().into_iter().filter_map(|n| crate::theme::background::resolve_file(src, n)).filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum()
}

impl App {
    /// Hinweis „Agent …: …“ (Quelle wie bei Tickets), Name des Agenten entschärft.
    pub(in crate::app) fn area_change_toast(&mut self, caller: Option<u64>, change: &str) {
        let who = caller
            .and_then(|id| self.entries.get(&id).map(|e| (id, e.display_name().to_string())))
            .map(|(id, name)| if name.trim().is_empty() { format!("#{id}") } else { crate::app::mcp::access_gate::toast_name(&name) })
            .unwrap_or_default();
        let lang = crate::state::lang();
        let text = crate::mcp::short(&format!("{}: {change}", crate::planning::history::Source::agent(&who).label(lang)), 140);
        self.push_toast(text, ToastKind::Info, None);
    }

    /// Stufe im Bereich „Allgemein“ prüfen (bei gesperrtem Bereich einmal der Hinweis „Freigeben …“).
    pub(in crate::app) fn general_gate(&mut self, need: McpLevel, caller: Option<u64>, how: &str) -> Result<(), (String, String)> {
        let (m, who) = self.access_for(caller, how);
        let r = acc::gate(m.general(who), need);
        if r.as_ref().is_err_and(|(code, _)| code == acc::LOCKED_CODE) {
            self.access_hint(caller, how, Area::General);
        }
        r
    }

    /// Bereich `themes` (Registry `commands::themes`).
    pub(in crate::app) fn mcp_cmd_themes(&mut self, args: &Value, caller: Option<u64>, how: &str) -> R {
        let call = crate::commands::resolve(args, self.plan.expert)?;
        let Some(op) = tcmd::op(call.command.id) else { return Err(er("not_found", tr("Unbekannter Befehl", "Unknown command"))) };
        let a = &call.args;
        self.general_gate(call.command.level, caller, how)?;
        if self.theme_ui.any_open() || self.theme_ui.job.is_some() {
            return Err(er(
                "busy",
                tr(
                    "Der Nutzer bearbeitet gerade Themes (Editor, Umbenennen oder Löschen offen, oder eine Datei-Arbeit läuft) – erst danach erneut versuchen.",
                    "The user is working on themes right now (editor, rename or delete open, or a file task running) – try again afterwards.",
                ),
            ));
        }
        let id = call.command.id;
        let shown = |s: &str| crate::app::mcp::access_gate::toast_name(s);
        match op {
            tcmd::Op::Activate => {
                // Gegenbefehl: genau der vorher gespeicherte Wert, auch wenn es dieses Theme nicht mehr gibt.
                let raw = a.get("theme").and_then(Value::as_str).unwrap_or("");
                let old = self.settings.theme.clone();
                let restore = self.theme_ui.agent.switched.as_ref().is_some_and(|(set, prev)| *set == old && prev == raw);
                let new = if restore { raw.to_string() } else { find(&self.themes, raw)?.name.clone() };
                if new == old {
                    return Ok(json!({"ok": true, "theme": new, "unchanged": true}));
                }
                self.settings.theme = new.clone();
                crate::state::save_json(&self.dir.join("settings.json"), &self.settings);
                self.theme_ui.agent.switched = Some((new.clone(), old.clone()));
                let now = effective(&self.themes, &new);
                self.area_change_toast(caller, &format!("{} {}", tr("Theme gewechselt:", "Theme switched:"), shown(&now)));
                Ok(json!({"ok": true, "theme": now, "undo": undo(id, json!({"theme": old}))}))
            }
            tcmd::Op::Copy => {
                let src = find(&self.themes, text(a, "theme"))?.clone();
                if self.theme_ui.agent.copies >= MAX_COPIES {
                    return Err(er(
                        "too_large",
                        if de() { format!("Agenten legen höchstens {MAX_COPIES} Theme-Kopien je Paneldeck-Lauf an.") } else { format!("Agents create at most {MAX_COPIES} theme copies per Paneldeck run.") },
                    ));
                }
                let name = copy_name(text(a, "name"), &src.name, &self.theme_names())?;
                if let Some(e) = self.theme_name_error(&name, None, None) {
                    return Err(bad(e.clone(), e));
                }
                if background_bytes(&src) > MAX_COPY_BYTES {
                    return Err(bad(
                        "Die Hintergrundbilder dieses Themes sind zu groß zum Kopieren durch einen Agenten (über 32 MB) – der Nutzer kann es in Paneldeck duplizieren.".into(),
                        "The background images of this theme are too large for an agent to copy (over 32 MB) – the user can duplicate it in Paneldeck.".into(),
                    ));
                }
                let mut t = src.clone();
                t.name = name.clone();
                t.builtin = false;
                let Some(path) = free_path(&self.themes_dir(), &name) else {
                    return Err(er("internal", tr("Theme nicht angelegt: kein freier Dateiname", "Theme not created: no free file name")));
                };
                // Nur die Bilder, auf die das Theme verweist (dieselben wie bei der Größenprüfung oben).
                let files = crate::theme::bg_files::existing_files(&src);
                let res = crate::theme::bg_files::write_files(&path, &files).and_then(|_| file::write(&path, &t).map_err(|e| e.to_string()));
                if let Err(e) = res {
                    // Der Ordner war vorher nicht da – nur Eigenes wird entfernt.
                    crate::theme::bg_files::remove_folder(&path);
                    return Err(er("internal", format!("{} {e}", tr("Theme nicht angelegt:", "Theme not created:"))));
                }
                self.reload_themes();
                self.theme_ui.agent.copies += 1;
                self.theme_ui.agent.wrote(&path, Some(baseline(&t)), None);
                self.area_change_toast(caller, &format!("{} {}", tr("Theme angelegt:", "Theme created:"), shown(&name)));
                Ok(json!({
                    "ok": true,
                    "theme": name,
                    "undo": Value::Null,
                    "undo_note": tr("Agenten löschen nie – entfernen kann es nur der Nutzer (Einstellungen → Darstellung → Theme).", "Agents never delete – only the user can remove it (Settings → Appearance → Theme)."),
                }))
            }
            tcmd::Op::Rename => {
                let t = find(&self.themes, text(a, "theme"))?.clone();
                if t.builtin || t.source.is_none() {
                    return Err(bad("Eingebaute Themes lassen sich nicht umbenennen (themes.theme.copy legt eine Kopie an)".into(), "Built-in themes cannot be renamed (themes.theme.copy makes a copy)".into()));
                }
                let Some(path) = t.source.clone() else { return Err(no_theme(&t.name)) };
                // Gegenbefehl: genau der vorige Name (auch mit Formatzeichen oder über 80 Zeichen), nur diesen.
                let raw = a.get("name").and_then(Value::as_str).unwrap_or("");
                let restore = self.theme_ui.agent.name_restorable(&path, &t.name, raw);
                let new = if restore { raw.to_string() } else { names::clean_name(raw, "name", MAX_NAME)? };
                if new == t.name {
                    return Ok(json!({"ok": true, "theme": new, "unchanged": true}));
                }
                if let Some(e) = self.theme_name_error(&new, Some(path.as_path()), restore.then_some(new.as_str())) {
                    return Err(bad(e.clone(), e));
                }
                let (kept, _) = self.theme_ui.agent.prior(&path);
                if restore {
                    let mut t2 = t.clone();
                    t2.name = new.clone();
                    file::write(&path, &t2).map_err(|e| er("internal", format!("{} {e}", tr("Speichern fehlgeschlagen:", "Saving failed:"))))?;
                    self.reload_themes();
                    self.theme_renamed(&t.name, &new);
                } else {
                    self.theme_rename(&t.name, &new).map_err(|e| er("internal", e))?;
                }
                crate::state::save_json(&self.dir.join("settings.json"), &self.settings);
                self.theme_ui.agent.wrote(&path, kept, Some((new.clone(), t.name.clone())));
                self.area_change_toast(caller, &format!("{} {} → {}", tr("Theme umbenannt:", "Theme renamed:"), shown(&t.name), shown(&new)));
                Ok(json!({"ok": true, "theme": new, "undo": undo(id, json!({"theme": new, "name": t.name}))}))
            }
            tcmd::Op::Colors => {
                let t = find(&self.themes, text(a, "theme"))?.clone();
                let base = t.source.as_deref().filter(|_| !t.builtin).and_then(|p| self.theme_ui.agent.copy_baseline(p)).cloned();
                let Some(base) = base else {
                    return Err(crate::mcp::errors::er(
                        "forbidden",
                        "forbidden",
                        tr(
                            "Farben setzen Agenten nur an Themes, die ein Agent in diesem Paneldeck-Lauf mit themes.theme.copy angelegt hat – Themes des Nutzers und eingebaute bleiben unverändert.",
                            "Agents only set colours of themes an agent created with themes.theme.copy in this Paneldeck run – the user's and built-in themes stay unchanged.",
                        ),
                    ));
                };
                let Some(colors) = a.get("colors").and_then(Value::as_object) else { return Err(bad("colors fehlt".into(), "colors is missing".into())) };
                let (next, back) = apply_colors(&t, colors, &base)?;
                let Some(path) = t.source.clone() else { return Err(no_theme(&t.name)) };
                let (_, renamed) = self.theme_ui.agent.prior(&path);
                file::write(&path, &next).map_err(|e| er("internal", format!("{} {e}", tr("Speichern fehlgeschlagen:", "Saving failed:"))))?;
                self.reload_themes();
                self.theme_ui.agent.wrote(&path, Some(base), renamed);
                self.area_change_toast(caller, &format!("{} {} ({})", tr("Theme-Farben geändert:", "Theme colours changed:"), shown(&t.name), colors.len()));
                Ok(json!({"ok": true, "theme": t.name, "changed": colors.len(), "undo": undo(id, json!({"theme": t.name, "colors": back}))}))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Theme {
        crate::theme::all().into_iter().find(|t| t.name == "One Dark").unwrap_or_else(|| crate::theme::all().remove(0))
    }

    #[test]
    fn terminal_names_are_exact() {
        for n in ["fg", "bg", "cursor", "selection", "ansi0", "ansi9", "ansi15"] {
            assert!(terminal_name(n), "{n}");
        }
        for n in ["ansi16", "ansi", "ansi01", "ansi-1", "ansi+1", "Fg", "window_bg"] {
            assert!(!terminal_name(n), "{n}");
        }
    }

    #[test]
    fn colors_apply_and_undo_restores_exactly() {
        let t = base();
        let tok = "link";
        let fresh = |c: &Theme| guarded_hints(c).len();
        // Kleine, unauffällige Änderung (Farbe des Cursors) geht durch.
        let mut m = Map::new();
        m.insert("cursor".into(), json!("#ffcc66"));
        m.insert(tok.into(), Value::Null);
        let (next, back) = apply_colors(&t, &m, &baseline(&t)).unwrap();
        assert_eq!(next.cursor, Color32::from_rgb(0xff, 0xcc, 0x66));
        assert!(!next.ui.contains_key(tok));
        assert_eq!(back["cursor"], json!(to_hex(t.cursor.to_opaque())));
        // Gegenbefehl stellt den vorigen Stand genau wieder her (Verweise/abgeleitet eingeschlossen).
        let (again, _) = apply_colors(&next, &back, &baseline(&t)).unwrap();
        assert_eq!((again.cursor, again.ui.get(tok)), (t.cursor, t.ui.get(tok)));
        assert_eq!(fresh(&again), fresh(&t));
    }

    #[test]
    fn unreadable_changes_are_refused() {
        let t = base();
        // Text in der Farbe des Hintergrunds: Kontrast bricht → abgelehnt, nichts geändert.
        let bg = to_hex(crate::theme::tokens::resolve(&t, "window_bg").to_opaque());
        let mut m = Map::new();
        m.insert("text".into(), json!(bg));
        let e = apply_colors(&t, &m, &baseline(&t)).unwrap_err();
        assert_eq!(e.0, "bad_args", "{e:?}");
        // Terminal: Vordergrund = Hintergrund.
        let mut m = Map::new();
        m.insert("fg".into(), json!(to_hex(t.bg.to_opaque())));
        assert!(apply_colors(&t, &m, &baseline(&t)).is_err());
    }

    #[test]
    fn bad_names_and_values_are_refused() {
        let t = base();
        for (k, v) in [
            ("nope", json!("#ffffff")),
            ("fg", json!("#fff")),
            ("fg", json!("#ffffff80")),
            ("fg", Value::Null),
            ("ansi16", json!("#ffffff")),
            ("text", json!("red")),
            ("text", json!(5)),
            ("text", json!("@nope")),
            ("text", json!("@text/101")),
        ] {
            let mut m = Map::new();
            m.insert(k.into(), v.clone());
            assert_eq!(apply_colors(&t, &m, &baseline(&t)).unwrap_err().0, "bad_args", "{k} {v}");
        }
        assert!(apply_colors(&t, &Map::new(), &baseline(&t)).is_err());
        let many: Map<String, Value> = (0..=MAX_COLORS).map(|i| (format!("x{i}"), json!("#000000"))).collect();
        assert!(apply_colors(&t, &many, &baseline(&t)).is_err());
    }

    #[test]
    fn link_loops_are_refused() {
        let t = base();
        let ui: Vec<&str> = crate::theme::tokens::UI_TOKENS.iter().map(|k| k.name).take(2).collect();
        let mut m = Map::new();
        m.insert(ui[0].into(), json!(format!("@{}", ui[1])));
        m.insert(ui[1].into(), json!(format!("@{}", ui[0])));
        assert_eq!(apply_colors(&t, &m, &baseline(&t)).unwrap_err().0, "bad_args");
    }

    #[test]
    fn find_and_effective_follow_theme_get() {
        let all = crate::theme::all();
        let first = all[0].name.clone();
        assert_eq!(find(&all, &format!("  {first} ")).unwrap().name, first);
        assert_eq!(find(&all, "Gibt es nicht").unwrap_err().0, "not_found");
        assert_eq!(effective(&all, "Gibt es nicht"), first);
        assert_eq!(effective(&all, &all[1].name), all[1].name);
    }

    #[test]
    fn copy_names_are_checked() {
        let taken = vec!["One Dark".to_string()];
        assert_eq!(copy_name("", "One Dark", &taken).unwrap(), "One Dark (2)");
        assert_eq!(copy_name(" Mein ", "One Dark", &taken).unwrap(), "Mein");
        assert!(copy_name("a\u{202e}b", "One Dark", &taken).is_err());
        assert!(copy_name(&"x".repeat(81), "One Dark", &taken).is_err());
        // Ohne Namen: Formatzeichen aus dem Namen der Vorlage fallen weg, lange Namen werden gekürzt.
        assert_eq!(copy_name("", "Mein\u{202e} Theme\u{200d}", &taken).unwrap(), "Mein Theme");
        assert!(copy_name("", &"y".repeat(120), &taken).unwrap().chars().count() <= MAX_NAME);
        assert_eq!(copy_name("", "\u{2066}", &taken).unwrap(), "Theme");
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("paneldeck-test-themecmds-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn light_theme_hints_never_get_worse() {
        let t = crate::theme::all().into_iter().find(|t| !t.dark).expect("helles Theme");
        let base = baseline(&t);
        // Das helle Theme hat schon Kontrast-Hinweise: die dürfen nicht schlechter werden (Paar aus deckenden Farben).
        let opaque = |n: &str| crate::theme::tokens::resolve(&t, n).a() == 255;
        let (rule, key, _) = base
            .iter()
            .find(|(r, k, _)| *r == Rule::Contrast && k.split('/').all(|n| opaque(n)) && crate::theme::tokens::is_ui(k.split('/').next().unwrap_or("")))
            .expect("vorhandener Hinweis")
            .clone();
        assert_eq!(rule, Rule::Contrast);
        let tok = key.split('/').next().unwrap().to_string();
        let under = key.split('/').nth(1).unwrap().to_string();
        let bg = to_hex(crate::theme::tokens::resolve(&t, &under).to_opaque());
        let mut m = Map::new();
        m.insert(tok.clone(), json!(bg));
        assert_eq!(apply_colors(&t, &m, &base).unwrap_err().0, "bad_args", "{tok} = Hintergrund");
        // Etwas schlechter ist auch schlechter: Helligkeit ein wenig zum Hintergrund hin.
        let worse = crate::style::mix(crate::theme::tokens::resolve(&t, &tok).to_opaque(), crate::theme::tokens::resolve(&t, &under).to_opaque(), 0.3);
        let mut m = Map::new();
        m.insert(tok.clone(), json!(to_hex(worse)));
        assert!(apply_colors(&t, &m, &base).is_err(), "{tok} schlechter");
        // Unverändert gesetzt (gleicher Wert) geht durch; der Gegenbefehl einer angenommenen Änderung immer.
        let mut m = Map::new();
        m.insert("cursor".into(), json!(to_hex(t.cursor.to_opaque())));
        assert!(apply_colors(&t, &m, &base).is_ok());
        let mut m = Map::new();
        m.insert(tok.clone(), json!("#000000"));
        if let Ok((next, back)) = apply_colors(&t, &m, &base) {
            let (again, _) = apply_colors(&next, &back, &base).expect("Gegenbefehl");
            assert_eq!(baseline(&again), base);
        }
    }

    #[test]
    fn agent_marks_go_stale_when_someone_else_writes() {
        let d = temp_dir("marks");
        let p = d.join("foo.json");
        let t = base();
        file::write(&p, &t).unwrap();
        let mut a = AgentThemes::default();
        a.wrote(&p, Some(baseline(&t)), Some(("Neu".into(), "Alt\u{200d}".into())));
        assert!(a.copy_baseline(&p).is_some());
        assert!(a.name_restorable(&p, "Neu", "Alt\u{200d}"));
        assert!(!a.name_restorable(&p, "Neu", "Alt"), "nur genau der vorige Name");
        // Der Nutzer speichert die Datei (oder legt unter demselben Namen ein anderes Theme an): nicht mehr eigen.
        let mut other = t.clone();
        other.name = "Vom Nutzer".into();
        file::write(&p, &other).unwrap();
        assert!(a.copy_baseline(&p).is_none());
        assert!(!a.name_restorable(&p, "Neu", "Alt\u{200d}"));
        // Gelöscht: vergessen.
        file::write(&p, &t).unwrap();
        a.wrote(&p, Some(baseline(&t)), None);
        a.forget(&p);
        assert!(a.copy_baseline(&p).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn copies_never_reuse_a_leftover_folder() {
        let d = temp_dir("free");
        assert_eq!(free_path(&d, "Foo"), Some(d.join("foo.json")));
        // Übrig gebliebener Bilderordner (vielleicht mit Bildern des Nutzers): nie mitbenutzen.
        std::fs::create_dir_all(d.join("foo")).unwrap();
        std::fs::write(d.join("foo").join("bild.png"), b"x").unwrap();
        assert_eq!(free_path(&d, "Foo"), Some(d.join("foo-2.json")));
        std::fs::write(d.join("foo-2.json"), b"{}").unwrap();
        assert_eq!(free_path(&d, "Foo"), Some(d.join("foo-3.json")));
        assert!(d.join("foo").join("bild.png").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
