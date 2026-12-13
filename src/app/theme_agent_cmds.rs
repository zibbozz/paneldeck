//! App-Befehle des Bereichs `themes` (#527, 3.12.0; Registry `crate::commands::themes`). `run_app_command` steht in
//! `access::OWN_TOOLS`: die Prüfung vor der Ausführung greift hier nicht, deshalb prüft jeder Befehl selbst:
//!
//! * **Stufe:** Verwalten im Bereich „Allgemein“ (Themes gelten für die ganze App). Die Momentaufnahme kommt aus
//!   `access_for` – Chats und von Chats abgeleitete Sitzungen bekommen nie mehr als Steuern (`manage_level`).
//! * **Nicht, solange der Nutzer an Themes arbeitet** (Editor, Umbenennen, Löschen, Datei-Arbeit im Hintergrund): `busy`.
//! * **Farben nur an eigenen Kopien:** `themes.color.set` ändert nur Themes, die ein Agent in diesem Lauf mit
//!   `themes.theme.copy` angelegt hat (Merkliste im Speicher, nach Datei; kein neues Feld im öffentlichen Format
//!   `themes/*.json`). Eine Änderung, nach der Text unlesbar wird oder Zustände/Statusfarben nicht mehr unterscheidbar
//!   sind (neue Hinweise der Design-Prüfung, Regeln [`GUARDED`] – unabhängig davon, ob der Nutzer sie ausgeschaltet hat),
//!   wird abgelehnt: ein Agent soll keine Freigabe-Frage oder Warnung unsichtbar machen können.
//! * Schreiben nur über `theme::file::write` (bewahrt unbekannte Inhalte neuerer Versionen), danach `reload_themes`.
//! * Jede Änderung: Hinweis mit dem Agenten als Quelle, Antwort mit `undo` (Gegenbefehle) – beim Anlegen `undo: null`
//!   mit Hinweis (löschen darf nur der Nutzer).

use super::*;
use crate::access::{self as acc, Area};
use crate::commands::{names, themes as tcmd};
use crate::mcp::McpLevel;
use serde_json::{json, Map, Value};

type R = Result<Value, (String, String)>;

/// Längster Theme-Name (wie der Editor).
const MAX_NAME: usize = 80;
/// Höchstens so viele Farben je Aufruf.
pub(super) const MAX_COLORS: usize = 64;
/// Bilder eines Hintergrunds kopiert ein Agent nur bis zu dieser Größe (läuft in der UI-Schleife); größere kopiert der
/// Nutzer selbst (Duplizieren im Hintergrund).
const MAX_COPY_BYTES: u64 = 32 * 1024 * 1024;
/// Regeln der Design-Prüfung, die eine Farbänderung eines Agenten nicht neu verletzen darf.
pub(super) const GUARDED: [Rule; 4] = [Rule::Contrast, Rule::Distinct, Rule::Status, Rule::Terminal];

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
/// (vorheriger Wert je Name; `null` = abgeleitet). Lehnt unbekannte Namen, falsche Werte, Verweise im Kreis und neue
/// Hinweise der geschützten Regeln ab – dann ändert sich nichts.
pub(super) fn apply_colors(t: &Theme, colors: &Map<String, Value>) -> Result<(Theme, Map<String, Value>), (String, String)> {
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
    let before: Vec<(Rule, Vec<&str>)> = guarded_hints(t).into_iter().map(|h| (h.rule, h.tokens)).collect();
    let lang = crate::state::lang();
    let new: Vec<String> = guarded_hints(&next).into_iter().filter(|h| !before.contains(&(h.rule, h.tokens.clone()))).map(|h| format!("{}: {}", h.rule.label(lang), h.msg.get(lang))).take(3).collect();
    if !new.is_empty() {
        return Err(bad(
            format!("Nicht geändert – danach wäre etwas schlecht lesbar oder nicht unterscheidbar: {}", new.join(" · ")),
            format!("Not changed – afterwards something would be hard to read or to tell apart: {}", new.join(" · ")),
        ));
    }
    Ok((next, back))
}

/// Name einer Kopie: angegeben (geprüft) oder der Name der Vorlage mit Nummer.
fn copy_name(given: &str, source: &str, taken: &[String]) -> Result<String, (String, String)> {
    if given.is_empty() {
        return Ok(file::unique_name(source, taken));
    }
    names::clean_name(given, "name", MAX_NAME)
}

/// Größe der Hintergrundbilder eines gespeicherten Themes (ohne sie zu lesen).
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
                let new = find(&self.themes, text(a, "theme"))?.name.clone();
                let old = effective(&self.themes, &self.settings.theme);
                if new == old {
                    return Ok(json!({"ok": true, "theme": new, "unchanged": true}));
                }
                self.settings.theme = new.clone();
                crate::state::save_json(&self.dir.join("settings.json"), &self.settings);
                self.area_change_toast(caller, &format!("{} {}", tr("Theme gewechselt:", "Theme switched:"), shown(&new)));
                Ok(json!({"ok": true, "theme": new, "undo": undo(id, json!({"theme": old}))}))
            }
            tcmd::Op::Copy => {
                let src = find(&self.themes, text(a, "theme"))?.clone();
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
                let path = file::file_for(&self.themes_dir(), &name);
                crate::theme::bg_files::clear_stale(&path);
                let res = match &src.source {
                    Some(from) => crate::theme::bg_files::copy_folder(from, &path),
                    None => Ok(()),
                }
                .and_then(|_| file::write(&path, &t).map_err(|e| e.to_string()));
                if let Err(e) = res {
                    return Err(er("internal", format!("{} {e}", tr("Theme nicht angelegt:", "Theme not created:"))));
                }
                self.reload_themes();
                self.theme_ui.agent_made.insert(path);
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
                let new = names::clean_name(text(a, "name"), "name", MAX_NAME)?;
                if new == t.name {
                    return Ok(json!({"ok": true, "theme": new, "unchanged": true}));
                }
                if let Some(e) = self.theme_name_error(&new, t.source.as_deref(), None) {
                    return Err(bad(e.clone(), e));
                }
                self.theme_rename(&t.name, &new).map_err(|e| er("internal", e))?;
                crate::state::save_json(&self.dir.join("settings.json"), &self.settings);
                self.area_change_toast(caller, &format!("{} {} → {}", tr("Theme umbenannt:", "Theme renamed:"), shown(&t.name), shown(&new)));
                Ok(json!({"ok": true, "theme": new, "undo": undo(id, json!({"theme": new, "name": t.name}))}))
            }
            tcmd::Op::Colors => {
                let t = find(&self.themes, text(a, "theme"))?.clone();
                let mine = t.source.as_ref().is_some_and(|p| self.theme_ui.agent_made.contains(p));
                if !mine || t.builtin {
                    return Err(crate::mcp::errors::er(
                        "forbidden",
                        "forbidden",
                        tr(
                            "Farben setzen Agenten nur an Themes, die ein Agent in diesem Paneldeck-Lauf mit themes.theme.copy angelegt hat – Themes des Nutzers und eingebaute bleiben unverändert.",
                            "Agents only set colours of themes an agent created with themes.theme.copy in this Paneldeck run – the user's and built-in themes stay unchanged.",
                        ),
                    ));
                }
                let Some(colors) = a.get("colors").and_then(Value::as_object) else { return Err(bad("colors fehlt".into(), "colors is missing".into())) };
                let (next, back) = apply_colors(&t, colors)?;
                let Some(path) = t.source.clone() else { return Err(no_theme(&t.name)) };
                file::write(&path, &next).map_err(|e| er("internal", format!("{} {e}", tr("Speichern fehlgeschlagen:", "Saving failed:"))))?;
                self.reload_themes();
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
        let (next, back) = apply_colors(&t, &m).unwrap();
        assert_eq!(next.cursor, Color32::from_rgb(0xff, 0xcc, 0x66));
        assert!(!next.ui.contains_key(tok));
        assert_eq!(back["cursor"], json!(to_hex(t.cursor.to_opaque())));
        // Gegenbefehl stellt den vorigen Stand genau wieder her (Verweise/abgeleitet eingeschlossen).
        let (again, _) = apply_colors(&next, &back).unwrap();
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
        let e = apply_colors(&t, &m).unwrap_err();
        assert_eq!(e.0, "bad_args", "{e:?}");
        // Terminal: Vordergrund = Hintergrund.
        let mut m = Map::new();
        m.insert("fg".into(), json!(to_hex(t.bg.to_opaque())));
        assert!(apply_colors(&t, &m).is_err());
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
            assert_eq!(apply_colors(&t, &m).unwrap_err().0, "bad_args", "{k} {v}");
        }
        assert!(apply_colors(&t, &Map::new()).is_err());
        let many: Map<String, Value> = (0..=MAX_COLORS).map(|i| (format!("x{i}"), json!("#000000"))).collect();
        assert!(apply_colors(&t, &many).is_err());
    }

    #[test]
    fn link_loops_are_refused() {
        let t = base();
        let ui: Vec<&str> = crate::theme::tokens::UI_TOKENS.iter().map(|k| k.name).take(2).collect();
        let mut m = Map::new();
        m.insert(ui[0].into(), json!(format!("@{}", ui[1])));
        m.insert(ui[1].into(), json!(format!("@{}", ui[0])));
        assert_eq!(apply_colors(&t, &m).unwrap_err().0, "bad_args");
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
    }
}
