//! Eigene Systemprompts für lokale Chats (#479): die Bibliothek `system-prompts.json` im Datenordner, Import und Export,
//! die festen Platzhalter und das Zusammensetzen mit dem Master-Prompt.
//!
//! Öffentliches Datenformat (SemVer): `system-prompts.json` ist eine Liste von Einträgen (`id`, `name`, `text`,
//! `description`, `tags`, `created`, `updated`); die Exportdatei hat dieselben Einträge unter `prompts` plus einen Kopf
//! mit `format` und `version`. Alles wird tolerant gelesen: ein unlesbarer Eintrag fällt weg, fehlende Felder bekommen
//! Standardwerte, ältere Versionen ignorieren die Datei.
//!
//! Sicherheit: Der eigene Prompt steht nur vor dem Master-Prompt; die Durchsetzung der Regeln im Code (`chat::tools`)
//! bleibt unberührt. Agenten (MCP) können keinen Prompt setzen oder ändern.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Dateiname im Datenordner.
pub const FILE: &str = "system-prompts.json";
/// Kennung im Kopf der Exportdatei.
pub const FORMAT: &str = "paneldeck-system-prompts";
/// Version des Exportformats (höhere Versionen werden beim Import abgelehnt).
pub const FORMAT_VERSION: u32 = 1;
/// Höchstgröße des Textes eines Eintrags in Bytes (64 KB).
pub const MAX_BYTES: usize = 64 * 1024;
/// Ab diesem Anteil am Kontext des Modells warnt der Editor.
pub const WARN_SHARE: f32 = 0.25;
/// Namen der Platzhalter (feste Liste).
pub const PLACEHOLDERS: [&str; 8] = ["date", "time", "weekday", "os", "model", "project", "user", "char"];

/// Ein Eintrag der Bibliothek.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub text: String,
    pub description: String,
    #[serde(deserialize_with = "lenient_strings")]
    pub tags: Vec<String>,
    /// Unix-Sekunden.
    #[serde(deserialize_with = "lenient_u64")]
    pub created: u64,
    #[serde(deserialize_with = "lenient_u64")]
    pub updated: u64,
}

fn lenient_u64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(Value::deserialize(d)?.as_u64().unwrap_or(0))
}

fn lenient_strings<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default())
}

/// Der Prompt, den ein Chat verwendet: eine Momentaufnahme (Name und Text), damit der Chat unabhängig von späteren
/// Änderungen oder dem Löschen des Bibliothekseintrags bleibt.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatPrompt {
    pub id: String,
    pub name: String,
    pub text: String,
}

impl ChatPrompt {
    pub fn of(e: &Entry) -> ChatPrompt {
        ChatPrompt { id: e.id.clone(), name: e.name.clone(), text: e.text.clone() }
    }
}

/// Im Chat unlesbar gespeichert: kein eigener Prompt (der Chat bleibt benutzbar).
pub fn lenient_chat_prompt<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<ChatPrompt>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(serde_json::from_value::<ChatPrompt>(v).ok().filter(|p| !p.text.trim().is_empty()))
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Neue, in der Liste noch nicht vorhandene Kennung.
pub fn new_id(existing: &[Entry]) -> String {
    loop {
        let mut b = [0u8; 6];
        let n = if getrandom::fill(&mut b).is_ok() { u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], 0, 0]) } else { now_secs().wrapping_mul(2_654_435_761) };
        let id = format!("sp-{n:x}");
        if !existing.iter().any(|e| e.id == id) {
            return id;
        }
    }
}

/// Text auf `MAX_BYTES` kürzen (an einer Zeichengrenze).
pub fn clamp_text(s: &str) -> String {
    if s.len() <= MAX_BYTES {
        return s.to_string();
    }
    let mut end = MAX_BYTES;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Einträge bereinigen: Namen trimmen (leer → „Unbenannt“), Text kürzen, doppelte oder leere Kennungen ersetzen.
pub fn sanitize(list: &mut Vec<Entry>) {
    let mut seen = std::collections::HashSet::new();
    for i in 0..list.len() {
        let e = &mut list[i];
        e.name = e.name.trim().to_string();
        if e.name.is_empty() {
            e.name = crate::state::t("Unbenannt", "Untitled").to_string();
        }
        e.text = clamp_text(&e.text);
        e.tags = e.tags.iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        if e.id.trim().is_empty() || !seen.insert(e.id.clone()) {
            let id = new_id(list);
            list[i].id = id.clone();
            seen.insert(id);
        }
    }
}

/// Liste tolerant aus JSON lesen: ein Array oder ein Objekt mit `prompts`; unlesbare Einträge fallen weg. Rückgabe: die
/// Einträge und die Zahl der verworfenen.
fn entries_of(v: &Value) -> (Vec<Entry>, usize) {
    let arr = match v {
        Value::Array(a) => Some(a),
        Value::Object(o) => o.get("prompts").and_then(Value::as_array),
        _ => None,
    };
    let mut out = Vec::new();
    let mut skipped = 0;
    for x in arr.map(Vec::as_slice).unwrap_or_default() {
        match serde_json::from_value::<Entry>(x.clone()) {
            Ok(e) if !x.get("text").is_some_and(|t| t.as_str().is_some_and(|s| s.len() > MAX_BYTES)) => out.push(e),
            _ => skipped += 1,
        }
    }
    (out, skipped)
}

/// Bibliothek aus dem Datenordner laden (fehlt oder unlesbar: leer; Unlesbares legt `datafile` beiseite).
pub fn load(dir: &std::path::Path) -> Vec<Entry> {
    let v: Option<Value> = crate::state::load_json(&dir.join(FILE));
    let mut list = v.map(|v| entries_of(&v).0).unwrap_or_default();
    sanitize(&mut list);
    list
}

pub fn save(dir: &std::path::Path, list: &[Entry]) {
    crate::state::save_json(&dir.join(FILE), &list.to_vec());
}

// ---------------------------------------------------------------------------------------------------------------
// Export und Import

#[derive(Serialize)]
struct Export<'a> {
    format: &'a str,
    version: u32,
    exported: u64,
    prompts: &'a [Entry],
}

/// Exportdatei (Text) für die gegebenen Einträge.
pub fn export_json(entries: &[Entry]) -> String {
    serde_json::to_string_pretty(&Export { format: FORMAT, version: FORMAT_VERSION, exported: now_secs(), prompts: entries }).unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq)]
pub enum ImportError {
    /// Kein gültiges JSON.
    Invalid,
    /// Eine andere Art Datei (`format` stimmt nicht).
    Foreign,
    /// Neuere Formatversion, als diese Paneldeck-Version kennt.
    Newer(u32),
    /// Nichts Brauchbares darin.
    Empty,
    /// Textdatei größer als `MAX_BYTES`.
    TooLarge,
}

impl ImportError {
    pub fn text(&self, lang: crate::state::Lang) -> String {
        match self {
            ImportError::Invalid => lang.t("Die Datei ist kein gültiges JSON.", "The file is not valid JSON.").to_string(),
            ImportError::Foreign => lang.t("Das ist keine Paneldeck-Prompt-Datei.", "This is not a Paneldeck prompt file.").to_string(),
            ImportError::Newer(v) => match lang {
                crate::state::Lang::De => format!("Die Datei hat Formatversion {v}; diese Paneldeck-Version kennt nur bis {FORMAT_VERSION}. Bitte Paneldeck aktualisieren."),
                crate::state::Lang::En => format!("The file has format version {v}; this Paneldeck version only knows up to {FORMAT_VERSION}. Please update Paneldeck."),
            },
            ImportError::Empty => lang.t("Die Datei enthält keine Prompts.", "The file contains no prompts.").to_string(),
            ImportError::TooLarge => match lang {
                crate::state::Lang::De => format!("Die Datei ist größer als {} KB.", MAX_BYTES / 1024),
                crate::state::Lang::En => format!("The file is larger than {} KB.", MAX_BYTES / 1024),
            },
        }
    }
}

/// Ergebnis des Lesens einer Importdatei.
#[derive(Debug, PartialEq)]
pub struct Parsed {
    pub entries: Vec<Entry>,
    /// Einträge, die nicht lesbar oder zu groß waren.
    pub skipped: usize,
}

/// Importdatei lesen: `.json` (eigener Export oder eine bloße Liste) oder Text (`.txt`, `.md` …) als ein Eintrag mit dem
/// Dateinamen (ohne Endung) als Namen.
pub fn parse_import(text: &str, file_name: &str) -> Result<Parsed, ImportError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let path = std::path::Path::new(file_name);
    let is_json = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if !is_json {
        if text.len() > MAX_BYTES {
            return Err(ImportError::TooLarge);
        }
        if text.trim().is_empty() {
            return Err(ImportError::Empty);
        }
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").trim().to_string();
        let e = Entry { name, text: text.replace("\r\n", "\n"), ..Entry::default() };
        return Ok(Parsed { entries: vec![e], skipped: 0 });
    }
    let v: Value = serde_json::from_str(text).map_err(|_| ImportError::Invalid)?;
    if let Value::Object(o) = &v {
        match o.get("format").and_then(Value::as_str) {
            Some(f) if f != FORMAT => return Err(ImportError::Foreign),
            None => return Err(ImportError::Foreign),
            _ => {}
        }
        let ver = o.get("version").and_then(Value::as_u64).unwrap_or(1) as u32;
        if ver > FORMAT_VERSION {
            return Err(ImportError::Newer(ver));
        }
    }
    let (mut entries, skipped) = entries_of(&v);
    entries.retain(|e| !e.text.trim().is_empty());
    if entries.is_empty() {
        return Err(ImportError::Empty);
    }
    Ok(Parsed { entries, skipped })
}

/// Wie bei gleichem Namen verfahren wird.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clash {
    /// Neuer Name („Name (2)“).
    Rename,
    /// Den vorhandenen Eintrag behalten, den neuen weglassen.
    Skip,
    /// Den vorhandenen Eintrag ersetzen (Kennung bleibt).
    Replace,
}

/// Wie viele der neuen Einträge einen vorhandenen Namen tragen.
pub fn count_clashes(lib: &[Entry], incoming: &[Entry]) -> usize {
    incoming.iter().filter(|n| lib.iter().any(|e| same_name(&e.name, &n.name))).count()
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct MergeReport {
    pub added: usize,
    pub renamed: usize,
    pub replaced: usize,
    pub skipped: usize,
}

fn free_name(lib: &[Entry], name: &str) -> String {
    (2..).map(|n| format!("{name} ({n})")).find(|c| !lib.iter().any(|e| same_name(&e.name, c))).unwrap_or_else(|| name.to_string())
}

/// Eingelesene Einträge in die Bibliothek aufnehmen. Neue Einträge bekommen immer neue Kennungen.
pub fn merge(lib: &mut Vec<Entry>, incoming: Vec<Entry>, clash: Clash) -> MergeReport {
    let now = now_secs();
    let mut r = MergeReport::default();
    for mut n in incoming {
        n.text = clamp_text(&n.text);
        n.name = if n.name.trim().is_empty() { crate::state::t("Unbenannt", "Untitled").to_string() } else { n.name.trim().to_string() };
        let at = lib.iter().position(|e| same_name(&e.name, &n.name));
        match (at, clash) {
            (Some(_), Clash::Skip) => r.skipped += 1,
            (Some(i), Clash::Replace) => {
                let old = &lib[i];
                n.id = old.id.clone();
                n.created = old.created;
                n.updated = now;
                lib[i] = n;
                r.replaced += 1;
            }
            (at, _) => {
                if at.is_some() {
                    n.name = free_name(lib, &n.name);
                    r.renamed += 1;
                }
                n.id = new_id(lib);
                n.created = now;
                n.updated = now;
                lib.push(n);
                r.added += 1;
            }
        }
    }
    r
}

/// Kopie eines Eintrags („Name (Kopie)“) hinten anhängen; liefert den Index.
pub fn duplicate(lib: &mut Vec<Entry>, i: usize, lang: crate::state::Lang) -> Option<usize> {
    let src = lib.get(i)?.clone();
    let base = format!("{} ({})", src.name, lang.t("Kopie", "copy"));
    let name = if lib.iter().any(|e| same_name(&e.name, &base)) { free_name(lib, &base) } else { base };
    let now = now_secs();
    lib.push(Entry { id: new_id(lib), name, created: now, updated: now, ..src });
    Some(lib.len() - 1)
}

/// Suche: Name, Beschreibung, Tags und Text (ohne Unterscheidung von Groß- und Kleinschreibung).
pub fn matches(e: &Entry, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || e.name.to_lowercase().contains(&q) || e.description.to_lowercase().contains(&q) || e.text.to_lowercase().contains(&q) || e.tags.iter().any(|t| t.to_lowercase().contains(&q))
}

// ---------------------------------------------------------------------------------------------------------------
// Platzhalter

/// Werte für die Platzhalter.
#[derive(Clone, Debug, Default)]
pub struct Vars {
    pub date: String,
    pub time: String,
    pub weekday: String,
    pub os: String,
    pub model: String,
    pub project: String,
    pub user: String,
    pub char_name: String,
}

impl Vars {
    /// Werte für einen Zeitpunkt (Ortszeit des Rechners).
    pub fn at(dt: chrono::NaiveDateTime, model: &str, project: &str, user: &str, char_name: &str) -> Vars {
        use chrono::{Datelike, Timelike};
        let os = match std::env::consts::OS {
            "windows" => "Windows",
            "macos" => "macOS",
            "linux" => "Linux",
            o => o,
        };
        const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
        Vars {
            date: format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day()),
            time: format!("{:02}:{:02}", dt.hour(), dt.minute()),
            weekday: DAYS[dt.weekday().num_days_from_monday() as usize].to_string(),
            os: os.to_string(),
            model: model.to_string(),
            // Leer ergibt lesbare Sätze statt „Projekt: “.
            project: if project.trim().is_empty() { "none".into() } else { project.trim().to_string() },
            user: if user.trim().is_empty() { "user".into() } else { user.trim().to_string() },
            char_name: char_name.to_string(),
        }
    }

    pub fn now(model: &str, project: &str, user: &str, char_name: &str) -> Vars {
        Vars::at(chrono::Local::now().naive_local(), model, project, user, char_name)
    }

    fn get(&self, name: &str) -> Option<&str> {
        Some(match name {
            "date" => &self.date,
            "time" => &self.time,
            "weekday" => &self.weekday,
            "os" => &self.os,
            "model" => &self.model,
            "project" => &self.project,
            "user" => &self.user,
            "char" => &self.char_name,
            _ => return None,
        })
    }
}

/// Platzhalter `{{name}}` ersetzen (einmal, die Werte werden nicht erneut ausgewertet; Leerzeichen innen und
/// Groß-/Kleinschreibung egal). Unbekannte Platzhalter bleiben unverändert stehen.
pub fn replace_placeholders(text: &str, v: &Vars) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        match after.find("}}") {
            Some(j) => {
                let key = after[..j].trim().to_ascii_lowercase();
                match v.get(&key) {
                    Some(val) if !after[..j].contains('\n') => out.push_str(val),
                    _ => out.push_str(&rest[i..i + 2 + j + 2]),
                }
                rest = &after[j + 2..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Fertiger Systemprompt: der eigene Prompt (Platzhalter ersetzt) steht vor dem Master-Prompt.
pub fn compose(user: Option<&ChatPrompt>, v: &Vars, master: &str) -> String {
    match user {
        Some(p) if !p.text.trim().is_empty() => format!("{}\n\n{}", replace_placeholders(p.text.trim_end(), v).trim_end(), master),
        _ => master.to_string(),
    }
}

/// Geschätzte Tokens des Textes.
pub fn tokens(text: &str) -> usize {
    crate::llm::tokens::estimate_tokens(text)
}

/// Anteil der Tokens am Kontext (0 bei unbekanntem Kontext).
pub fn context_share(tokens: usize, ctx_len: u32) -> f32 {
    if ctx_len == 0 {
        0.0
    } else {
        tokens as f32 / ctx_len as f32
    }
}

/// Der Standard-Prompt eines Modells aus der Bibliothek (`None`: keiner gewählt oder der Eintrag ist gelöscht).
pub fn model_default(lib: &[Entry], cfg: &crate::llm::config::LlmModel) -> Option<ChatPrompt> {
    let id = cfg.system_prompt.as_deref()?;
    lib.iter().find(|e| e.id == id && !e.text.trim().is_empty()).map(ChatPrompt::of)
}

/// Wahl des Prompts für einen neuen Chat (Dialog „Neuer Chat“).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Choice {
    /// Der Standard des Modells.
    #[default]
    Default,
    /// Kein eigener Prompt.
    None,
    /// Ein Eintrag der Bibliothek (Kennung).
    Entry(String),
}

/// Der Prompt, den ein neuer Chat bekommt (Momentaufnahme). Ein gelöschter Eintrag ergibt keinen Prompt.
pub fn resolve(choice: &Choice, lib: &[Entry], cfg: &crate::llm::config::LlmModel) -> Option<ChatPrompt> {
    match choice {
        Choice::Default => model_default(lib, cfg),
        Choice::None => None,
        Choice::Entry(id) => lib.iter().find(|e| &e.id == id && !e.text.trim().is_empty()).map(ChatPrompt::of),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, text: &str) -> Entry {
        Entry { id: String::new(), name: name.into(), text: text.into(), ..Entry::default() }
    }

    fn vars() -> Vars {
        let dt = chrono::NaiveDate::from_ymd_opt(2026, 12, 4).unwrap().and_hms_opt(9, 5, 0).unwrap();
        Vars::at(dt, "qwen3:8b", "Paneldeck", "Sebastian", "Coder")
    }

    #[test]
    fn placeholders_are_replaced_and_unknown_stay() {
        let v = vars();
        let t = replace_placeholders("Hi {{user}}, {{date}} {{time}} ({{weekday}}) on {{os}} with {{model}} in {{project}} as {{char}}. {{unknown}} {{ DATE }} {{date", &v);
        assert!(t.starts_with("Hi Sebastian, 2026-12-04 09:05 (Friday) on "), "{t}");
        assert!(t.contains("with qwen3:8b in Paneldeck as Coder. {{unknown}} 2026-12-04 {{date"), "{t}");
        // Werte werden nicht erneut ausgewertet
        let mut v2 = vars();
        v2.user = "{{date}}".into();
        assert_eq!(replace_placeholders("{{user}}", &v2), "{{date}}");
        // leer: lesbare Ersatzwerte
        let e = Vars::at(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap(), "m", "", "", "");
        assert_eq!(replace_placeholders("{{project}}/{{user}}", &e), "none/user");
        assert_eq!(replace_placeholders("plain {single} text", &v), "plain {single} text");
    }

    #[test]
    fn all_listed_placeholders_are_known() {
        let v = vars();
        for p in PLACEHOLDERS {
            assert!(v.get(p).is_some(), "{p}");
        }
        assert!(v.get("nope").is_none());
    }

    #[test]
    fn user_prompt_comes_first_then_master() {
        let v = vars();
        let p = ChatPrompt { id: "a".into(), name: "Coder".into(), text: "You are {{char}}.\n".into() };
        let s = compose(Some(&p), &v, "MASTER");
        assert_eq!(s, "You are Coder.\n\nMASTER");
        assert_eq!(compose(None, &v, "MASTER"), "MASTER");
        let blank = ChatPrompt { text: "  \n".into(), ..p };
        assert_eq!(compose(Some(&blank), &v, "MASTER"), "MASTER");
    }

    #[test]
    fn library_loads_tolerantly() {
        let dir = std::env::temp_dir().join(format!("pd-sp-{}", now_secs() ^ std::process::id() as u64));
        std::fs::create_dir_all(&dir).unwrap();
        // fehlt: leer
        assert!(load(&dir).is_empty());
        // kaputter Eintrag, falsche Typen, fehlende Felder, doppelte Kennung, zu langer Name/Text, Zusatzfelder
        let big = "x".repeat(MAX_BYTES + 10);
        let raw = serde_json::json!([
            {"id": "a", "name": "  One ", "text": "t1", "future_field": 1, "tags": ["x", 5, " "]},
            "kaputt",
            {"id": "a", "name": "Two", "text": "t2", "created": "gestern"},
            {"id": "b", "name": "Big", "text": big},
            {"name": "", "text": "t3", "tags": "nein"},
        ]);
        std::fs::write(dir.join(FILE), raw.to_string()).unwrap();
        let l = load(&dir);
        assert_eq!(l.len(), 3, "{l:?}");
        assert_eq!((l[0].name.as_str(), l[0].tags.clone()), ("One", vec!["x".to_string()]));
        assert!(!l[2].name.is_empty() && l[2].text == "t3", "leerer Name bekommt einen Namen: {l:?}");
        assert!(l[0].id == "a" && l[1].id != "a" && l[2].id.starts_with("sp-"), "doppelte/leere Kennung neu: {l:?}");
        assert_eq!(l[1].created, 0, "unlesbare Zahl: 0");
        // Round trip
        save(&dir, &l);
        assert_eq!(load(&dir), l);
        // kein Array: leer, kein Absturz
        std::fs::write(dir.join(FILE), "{\"x\":1}").unwrap();
        assert!(load(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_import_round_trip() {
        let mut lib = Vec::new();
        merge(&mut lib, vec![Entry { description: "d".into(), tags: vec!["a".into(), "b".into()], ..e("A", "text a\nline 2 äöü 😀")}, e("B", "text b")], Clash::Rename);
        let json = export_json(&lib);
        let v: Value = serde_json::from_str(&json).unwrap();
        assert_eq!((v["format"].as_str(), v["version"].as_u64()), (Some(FORMAT), Some(1)));
        let p = parse_import(&json, "backup.json").unwrap();
        assert_eq!(p.skipped, 0);
        assert_eq!(p.entries, lib);
        // BOM tolerated, bare list accepted
        let bare = serde_json::to_string(&lib).unwrap();
        assert_eq!(parse_import(&format!("\u{feff}{bare}"), "x.JSON").unwrap().entries, lib);
    }

    #[test]
    fn import_rejects_foreign_newer_and_empty_files() {
        assert_eq!(parse_import("{ nope", "a.json"), Err(ImportError::Invalid));
        assert_eq!(parse_import(r#"{"format":"other","prompts":[]}"#, "a.json"), Err(ImportError::Foreign));
        assert_eq!(parse_import(r#"{"prompts":[{"name":"x","text":"y"}]}"#, "a.json"), Err(ImportError::Foreign));
        assert_eq!(parse_import(&format!(r#"{{"format":"{FORMAT}","version":2,"prompts":[]}}"#), "a.json"), Err(ImportError::Newer(2)));
        assert_eq!(parse_import(&format!(r#"{{"format":"{FORMAT}","version":1,"prompts":[{{"name":"leer","text":" "}}]}}"#), "a.json"), Err(ImportError::Empty));
        assert_eq!(parse_import("  ", "a.txt"), Err(ImportError::Empty));
        assert_eq!(parse_import(&"x".repeat(MAX_BYTES + 1), "a.md"), Err(ImportError::TooLarge));
        // einzelne kaputte/zu große Einträge werden gezählt
        let big = "y".repeat(MAX_BYTES + 1);
        let j = serde_json::json!({"format": FORMAT, "version": 1, "prompts": [{"name":"ok","text":"t"}, 7, {"name":"big","text": big}]}).to_string();
        let p = parse_import(&j, "a.json").unwrap();
        assert_eq!((p.entries.len(), p.skipped), (1, 2));
    }

    #[test]
    fn text_files_become_one_entry_named_after_the_file() {
        let p = parse_import("You are a pirate.\r\nArr.", "Pirate Mode.md").unwrap();
        assert_eq!(p.entries.len(), 1);
        assert_eq!((p.entries[0].name.as_str(), p.entries[0].text.as_str()), ("Pirate Mode", "You are a pirate.\nArr."));
    }

    #[test]
    fn name_clashes_rename_skip_or_replace() {
        let mut lib = Vec::new();
        merge(&mut lib, vec![e("Coder", "old")], Clash::Rename);
        let old_id = lib[0].id.clone();
        assert!(old_id.starts_with("sp-"));
        let inc = vec![e("coder", "new1"), e("Other", "o")];
        assert_eq!(count_clashes(&lib, &inc), 1, "ohne Beachtung der Groß-/Kleinschreibung");
        // Rename
        let mut a = lib.clone();
        let r = merge(&mut a, inc.clone(), Clash::Rename);
        assert_eq!((r.added, r.renamed, r.skipped, r.replaced), (2, 1, 0, 0));
        assert_eq!(a.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Coder", "coder (2)", "Other"]);
        assert!(a.iter().map(|x| &x.id).collect::<std::collections::HashSet<_>>().len() == 3, "neue Kennungen");
        // Skip
        let mut b = lib.clone();
        let r = merge(&mut b, inc.clone(), Clash::Skip);
        assert_eq!((r.added, r.skipped), (1, 1));
        assert_eq!(b[0].text, "old");
        // Replace: Kennung bleibt
        let mut c = lib.clone();
        let r = merge(&mut c, inc, Clash::Replace);
        assert_eq!((r.added, r.replaced), (1, 1));
        assert_eq!((c[0].id.as_str(), c[0].text.as_str(), c[0].name.as_str()), (old_id.as_str(), "new1", "coder"));
        // doppelte Namen innerhalb der Importdatei
        let mut d = Vec::new();
        let r = merge(&mut d, vec![e("X", "1"), e("X", "2"), e("X", "3")], Clash::Rename);
        assert_eq!((r.added, r.renamed), (3, 2));
        assert_eq!(d.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["X", "X (2)", "X (3)"]);
    }

    #[test]
    fn duplicate_search_and_limits() {
        let mut lib = Vec::new();
        merge(&mut lib, vec![Entry { tags: vec!["Review".into()], description: "Strict".into(), ..e("Coder", "Write tests")}], Clash::Rename);
        let i = duplicate(&mut lib, 0, crate::state::Lang::En).unwrap();
        assert_eq!(lib[i].name, "Coder (copy)");
        assert_ne!(lib[i].id, lib[0].id);
        let i2 = duplicate(&mut lib, 0, crate::state::Lang::En).unwrap();
        assert_eq!(lib[i2].name, "Coder (copy) (2)");
        for q in ["", "code", "TESTS", "review", "strict"] {
            assert!(matches(&lib[0], q), "{q}");
        }
        assert!(!matches(&lib[0], "zzz"));
        let long = "ä".repeat(MAX_BYTES);
        let c = clamp_text(&long);
        assert!(c.len() <= MAX_BYTES && c.chars().all(|ch| ch == 'ä'));
        assert!(tokens("hello world") > 0);
        assert_eq!(context_share(1000, 4000), 0.25);
        assert_eq!(context_share(10, 0), 0.0);
    }

    #[test]
    fn chat_prompt_reads_leniently_and_model_default_resolves() {
        #[derive(Deserialize)]
        struct W {
            #[serde(default, deserialize_with = "lenient_chat_prompt")]
            p: Option<ChatPrompt>,
        }
        let w: W = serde_json::from_str(r#"{"p": {"id":"a","name":"N","text":"T"}}"#).unwrap();
        assert_eq!(w.p.unwrap().text, "T");
        for bad in [r#"{"p": 5}"#, r#"{"p": {"text": 5}}"#, r#"{"p": {"text": " "}}"#, r#"{}"#] {
            assert!(serde_json::from_str::<W>(bad).unwrap().p.is_none(), "{bad}");
        }
        let mut lib = Vec::new();
        merge(&mut lib, vec![e("A", "text")], Clash::Rename);
        let mut cfg = crate::llm::config::LlmModel::named("m");
        assert!(model_default(&lib, &cfg).is_none());
        cfg.system_prompt = Some(lib[0].id.clone());
        assert_eq!(model_default(&lib, &cfg).unwrap().text, "text");
        cfg.system_prompt = Some("gone".into());
        assert!(model_default(&lib, &cfg).is_none(), "gelöschter Eintrag: kein Prompt");
        // Wahl im Dialog: Standard / keiner / Eintrag
        cfg.system_prompt = Some(lib[0].id.clone());
        assert_eq!(resolve(&Choice::Default, &lib, &cfg).unwrap().name, "A");
        assert!(resolve(&Choice::None, &lib, &cfg).is_none());
        merge(&mut lib, vec![e("B", "other")], Clash::Rename);
        assert_eq!(resolve(&Choice::Entry(lib[1].id.clone()), &lib, &cfg).unwrap().text, "other");
        assert!(resolve(&Choice::Entry("gone".into()), &lib, &cfg).is_none());
    }
}
