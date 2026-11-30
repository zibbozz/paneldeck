//! KI-Inline-Vervollständigung im Editor (#397, 3.5.0) ohne egui: Einstellungen (`settings.json` → `editor.ai`,
//! öffentliches Datenformat ab 3.5.0, nur additiv; alle Felder optional, unlesbare Werte = Standard), Kontext kürzen,
//! Vorschläge zuschneiden, wortweise annehmen und der Ausschluss von Dateien (Muster und `.gitignore`).
//!
//! Standardmäßig aus. Ein Vorschlag wird nur für Dateien erfragt, die nicht ausgeschlossen sind; ausgeschlossene Dateien
//! senden nie Inhalt. Der Ausschluss liest Dateien (`.gitignore`) und läuft darum im Faden der Anfrage, nie im UI-Thread.

use crate::llm::fim::FimApi;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Grenzen der Einstellungen.
pub const DELAY_RANGE: (u32, u32) = (100, 2000);
pub const BEFORE_RANGE: (u32, u32) = (50, 32_000);
pub const AFTER_RANGE: (u32, u32) = (0, 16_000);
pub const LINES_RANGE: (u32, u32) = (1, 100);
pub const TOKENS_RANGE: (u32, u32) = (8, 2048);
/// Höchstzahl Ausschlussmuster und bestätigter Server (Hinweis gesehen).
pub const MAX_PATTERNS: usize = 200;
pub const MAX_PATTERN_LEN: usize = 260;
pub const MAX_HINT_HOSTS: usize = 100;
/// Platz im Kontext für die FIM-Steuerzeichen des Modells.
pub const FIM_RESERVE: u32 = 64;

/// Standard-Ausschlüsse (Entscheidung im Issue: `.env`, `*.pem`, `*.key`, `id_*`; dazu `.env.*` wie `.env.local`;
/// Review 3.5.0: weitere übliche Schlüssel-, Zertifikats-, Passwort- und Zugangsdateien).
pub const DEFAULT_EXCLUDE: [&str; 16] = [
    ".env", ".env.*", "*.pem", "*.key", "id_*", "*.p12", "*.pfx", "*.kdbx", "*.asc", "*.gpg", ".npmrc", ".pypirc", ".netrc", "_netrc", "credentials*", "secrets.*",
];

/// Welcher Endpunkt: automatisch nach Server-Typ oder fest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ApiChoice {
    #[default]
    Auto,
    Fixed(FimApi),
}

impl ApiChoice {
    pub fn id(self) -> &'static str {
        match self {
            ApiChoice::Auto => "auto",
            ApiChoice::Fixed(a) => a.id(),
        }
    }

    pub fn from_id(s: &str) -> Option<ApiChoice> {
        if s.trim().eq_ignore_ascii_case("auto") {
            return Some(ApiChoice::Auto);
        }
        FimApi::from_id(s).map(ApiChoice::Fixed)
    }

    /// Endpunkt für einen Server dieses Typs.
    pub fn resolve(self, kind: crate::llm::ServerKind) -> FimApi {
        match self {
            ApiChoice::Auto => FimApi::for_kind(kind),
            ApiChoice::Fixed(a) => a,
        }
    }
}

impl serde::Serialize for ApiChoice {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.id())
    }
}

/// `settings.json` → `editor.ai`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiSettings {
    /// KI-Vervollständigung an (Standard aus).
    pub enabled: bool,
    /// Kennung des Servers aus `llm_servers` (leer = keiner gewählt).
    pub server: String,
    /// Modellname (leer = keiner gewählt).
    pub model: String,
    /// Endpunkt (Standard: automatisch nach Server-Typ).
    pub api: ApiChoice,
    /// Tipp-Pause bis zur Anfrage (ms), Standard 300.
    pub delay_ms: u32,
    /// Tokens vor dem Cursor (Standard 1500) und danach (Standard 500); höchstens so viel, wie das Modell fasst.
    pub before_tokens: u32,
    pub after_tokens: u32,
    /// Ein Vorschlag hat höchstens so viele Zeilen (Standard 8) …
    pub max_lines: u32,
    /// … und Tokens (Standard 128) …
    pub max_tokens: u32,
    /// … und endet an einer Leerzeile (Standard an).
    pub stop_at_empty_line: bool,
    /// Ausgeschlossene Dateien (gitignore-Syntax).
    pub exclude: Vec<String>,
    /// Dateien, die `.gitignore` ausschließt, ebenfalls ausschließen (Standard an).
    pub exclude_gitignored: bool,
    /// Server (Schema, Host, Port), für die der Hinweis „Dateiinhalt geht an …“ bestätigt wurde.
    pub hint_hosts: Vec<String>,
}

impl Default for AiSettings {
    fn default() -> Self {
        AiSettings {
            enabled: false,
            server: String::new(),
            model: String::new(),
            api: ApiChoice::Auto,
            delay_ms: 300,
            before_tokens: 1500,
            after_tokens: 500,
            max_lines: 8,
            max_tokens: 128,
            stop_at_empty_line: true,
            exclude: DEFAULT_EXCLUDE.iter().map(|s| s.to_string()).collect(),
            exclude_gitignored: true,
            hint_hosts: Vec::new(),
        }
    }
}

impl AiSettings {
    pub fn from_value(v: Option<&Value>) -> AiSettings {
        let d = AiSettings::default();
        let Some(o) = v.and_then(Value::as_object) else { return d };
        let num = |k: &str, def: u32, (lo, hi): (u32, u32)| o.get(k).and_then(Value::as_u64).map(|n| n.clamp(lo as u64, hi as u64) as u32).unwrap_or(def);
        let text = |k: &str| o.get(k).and_then(Value::as_str).map(|s| s.trim().chars().take(500).collect::<String>()).unwrap_or_default();
        let list = |k: &str, max: usize| o.get(k).and_then(Value::as_array).map(|a| clean_list(a.iter().filter_map(Value::as_str), max));
        AiSettings {
            // Nur ausdrückliches `true` schaltet ein.
            enabled: o.get("enabled").and_then(Value::as_bool) == Some(true),
            server: text("server"),
            model: text("model"),
            api: o.get("api").and_then(Value::as_str).and_then(ApiChoice::from_id).unwrap_or_default(),
            delay_ms: num("delay_ms", d.delay_ms, DELAY_RANGE),
            before_tokens: num("before_tokens", d.before_tokens, BEFORE_RANGE),
            after_tokens: num("after_tokens", d.after_tokens, AFTER_RANGE),
            max_lines: num("max_lines", d.max_lines, LINES_RANGE),
            max_tokens: num("max_tokens", d.max_tokens, TOKENS_RANGE),
            stop_at_empty_line: o.get("stop_at_empty_line").and_then(Value::as_bool) != Some(false),
            // Fehlt die Liste: Standard; eine leere Liste ist eine Entscheidung des Nutzers.
            exclude: list("exclude", MAX_PATTERNS).unwrap_or(d.exclude),
            // Aus nur bei ausdrücklichem `false` (Standard an: im Zweifel mehr ausschließen).
            exclude_gitignored: o.get("exclude_gitignored").and_then(Value::as_bool) != Some(false),
            hint_hosts: list("hint_hosts", MAX_HINT_HOSTS).unwrap_or_default(),
        }
    }

    pub fn to_value(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "server": self.server,
            "model": self.model,
            "api": self.api.id(),
            "delay_ms": self.delay_ms,
            "before_tokens": self.before_tokens,
            "after_tokens": self.after_tokens,
            "max_lines": self.max_lines,
            "max_tokens": self.max_tokens,
            "stop_at_empty_line": self.stop_at_empty_line,
            "exclude": self.exclude,
            "exclude_gitignored": self.exclude_gitignored,
            "hint_hosts": self.hint_hosts,
        })
    }

    /// Ausschlussmuster aus einem Textfeld (eines je Zeile).
    pub fn set_exclude_from_text(&mut self, text: &str) {
        self.exclude = clean_list(text.lines(), MAX_PATTERNS);
    }

    pub fn exclude_text(&self) -> String {
        self.exclude.join("\n")
    }

    /// Hinweis für diesen Server schon bestätigt?
    pub fn hint_seen(&self, origin: &str) -> bool {
        self.hint_hosts.iter().any(|h| h == origin)
    }

    /// Hinweis bestätigen (höchstens [`MAX_HINT_HOSTS`], die ältesten fallen weg).
    pub fn acknowledge(&mut self, origin: &str) {
        if origin.is_empty() || self.hint_seen(origin) {
            return;
        }
        self.hint_hosts.push(origin.to_string());
        if self.hint_hosts.len() > MAX_HINT_HOSTS {
            self.hint_hosts.remove(0);
        }
    }
}

impl serde::Serialize for AiSettings {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(s)
    }
}

impl<'de> serde::Deserialize<'de> for AiSettings {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<AiSettings, D::Error> {
        let v = Value::deserialize(d)?;
        Ok(AiSettings::from_value(Some(&v)))
    }
}

fn clean_list<'a>(it: impl Iterator<Item = &'a str>, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in it {
        let s = s.trim();
        if s.is_empty() || s.len() > MAX_PATTERN_LEN || out.iter().any(|o| o == s) {
            continue;
        }
        out.push(s.to_string());
        if out.len() == max {
            break;
        }
    }
    out
}

// ------------------------------------------------------------------------------------------------ Kontext

/// Tokens wie `llm::estimate_tokens` (ASCII / 3, sonst eines je Zeichen), schrittweise.
fn cost(ascii: usize, other: usize) -> usize {
    ascii.div_ceil(3) + other
}

/// Budgets für die Anfrage: (vor, nach, Antwort) in Tokens, zusammen mit [`FIM_RESERVE`] höchstens `ctx` (Kontextlänge
/// des Modells). Passt der Wunsch nicht, schrumpfen vor/nach im gleichen Verhältnis; die Antwort bekommt höchstens ein
/// Viertel des Kontexts.
pub fn budgets(before: u32, after: u32, max_tokens: u32, ctx: u32) -> (u32, u32, u32) {
    let ctx = ctx.max(256);
    let max = max_tokens.min(ctx / 4).max(1);
    let avail = ctx.saturating_sub(max + FIM_RESERVE);
    let want = before.saturating_add(after);
    if want <= avail {
        return (before, after, max);
    }
    let b = (avail as u64 * before as u64 / want.max(1) as u64) as u32;
    (b, avail - b, max)
}

/// `num_ctx` für Ollama: so groß wie nötig (Zweierpotenz ab 2048), höchstens die Länge des Modells.
pub fn ollama_ctx(before: u32, after: u32, max: u32, ctx: u32) -> u32 {
    (before + after + max + FIM_RESERVE).next_power_of_two().max(2048).min(ctx.max(256))
}

/// So viele Zeichen reichen sicher für `tokens` (ein ASCII-Zeichen kostet mindestens ein Drittel Token).
pub fn chars_for(tokens: u32) -> usize {
    tokens as usize * 3 + 3
}

/// Ende von `text` mit höchstens `budget` Tokens; beginnt an einem Zeilenanfang, wenn gekürzt wurde (und davon etwas
/// bleibt).
pub fn cut_before(text: &str, budget: u32) -> &str {
    let budget = budget as usize;
    let (mut a, mut o) = (0usize, 0usize);
    let mut start = text.len();
    for (i, c) in text.char_indices().rev() {
        if c.is_ascii() {
            a += 1;
        } else {
            o += 1;
        }
        if cost(a, o) > budget {
            break;
        }
        start = i;
    }
    if start == 0 || text.as_bytes().get(start - 1) == Some(&b'\n') {
        return &text[start..];
    }
    let part = &text[start..];
    match part.find('\n') {
        Some(n) if n + 1 < part.len() => &part[n + 1..],
        _ => part,
    }
}

/// Anfang von `text` mit höchstens `budget` Tokens; endet an einem Zeilenende, wenn gekürzt wurde (und davon etwas
/// bleibt).
pub fn cut_after(text: &str, budget: u32) -> &str {
    let budget = budget as usize;
    let (mut a, mut o) = (0usize, 0usize);
    let mut end = 0;
    for (i, c) in text.char_indices() {
        if c.is_ascii() {
            a += 1;
        } else {
            o += 1;
        }
        if cost(a, o) > budget {
            break;
        }
        end = i + c.len_utf8();
    }
    if end == text.len() || text.as_bytes().get(end) == Some(&b'\n') {
        return &text[..end];
    }
    let part = &text[..end];
    match part.rfind('\n') {
        Some(n) if n > 0 => &part[..=n],
        _ => part,
    }
}

/// Fragt die Vervollständigung von selbst? Nur, wenn hinter dem Cursor in der Zeile nichts steht außer Leerraum und
/// schließenden Zeichen (`)]}>"'\`;,:.`); das Kürzel fragt überall.
pub fn auto_position_ok(rest_of_line: &str) -> bool {
    rest_of_line.chars().all(|c| c.is_whitespace() || ")]}>\"'`;,:.".contains(c))
}

// ------------------------------------------------------------------------------------------------ Vorschlag

/// Grenzen eines Vorschlags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_lines: u32,
    pub max_tokens: u32,
    pub stop_at_empty_line: bool,
}

impl AiSettings {
    pub fn limits(&self) -> Limits {
        Limits { max_lines: self.max_lines, max_tokens: self.max_tokens, stop_at_empty_line: self.stop_at_empty_line }
    }
}

/// Rohen Vorschlag zuschneiden: Zeilenenden auf `\n`, Steuerzeichen (außer Tab) entfernt, Ende an einer Leerzeile,
/// höchstens `max_lines` Zeilen und `max_tokens` Tokens, Leerraum am Ende weg. Was der Text hinter dem Cursor schon
/// enthält, fällt am Ende weg (Rest der Zeile, z. B. `)`; eine letzte Zeile gleich der nächsten Zeile, z. B. `}`).
/// `None`, wenn nichts bleibt.
pub fn trim_suggestion(raw: &str, suffix: &str, l: Limits) -> Option<String> {
    let norm = raw.replace("\r\n", "\n").replace('\r', "\n");
    let clean: String = norm.chars().filter(|c| *c == '\n' || *c == '\t' || !c.is_control()).collect();
    let mut lines: Vec<&str> = clean.split('\n').collect();
    if l.stop_at_empty_line
        && let Some(i) = lines.iter().enumerate().skip(1).find(|(_, s)| s.trim().is_empty()).map(|(i, _)| i)
    {
        lines.truncate(i);
    }
    lines.truncate(l.max_lines.max(1) as usize);
    // Letzte Zeile gleich der nächsten Zeile hinter dem Cursor (meist die schließende Klammer): weglassen.
    let next = suffix.split('\n').nth(1).map(str::trim).unwrap_or("");
    if lines.len() > 1 && !next.is_empty() && lines.last().is_some_and(|s| s.trim() == next) {
        lines.pop();
    }
    let mut out = lines.join("\n").trim_end().to_string();
    // Token-Grenze
    let (mut a, mut o) = (0usize, 0usize);
    if let Some((cut, _)) = out.char_indices().find(|(_, c)| {
        if c.is_ascii() {
            a += 1;
        } else {
            o += 1;
        }
        cost(a, o) > l.max_tokens as usize
    }) {
        out.truncate(cut);
    }
    // Rest der Zeile hinter dem Cursor steht schon da.
    let rest = suffix.split('\n').next().unwrap_or("").trim();
    if !rest.is_empty() && !out.contains('\n') && out.trim_end().ends_with(rest) {
        let keep = out.trim_end().len() - rest.len();
        out.truncate(keep);
    }
    (!out.trim().is_empty()).then_some(out)
}

/// Länge (Bytes) des nächsten Worts eines Vorschlags für Strg+→: führender Leerraum mit dem Wort danach; ein
/// Zeilenumbruch samt Einrückung; sonst eine Folge von Satzzeichen.
pub fn next_word(s: &str) -> usize {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut it = s.char_indices().peekable();
    let mut end = 0;
    if s.starts_with('\n') {
        it.next();
        end = 1;
        while let Some(&(i, c)) = it.peek() {
            if c != ' ' && c != '\t' {
                break;
            }
            end = i + c.len_utf8();
            it.next();
        }
        return end;
    }
    while let Some(&(i, c)) = it.peek() {
        if c != ' ' && c != '\t' {
            break;
        }
        end = i + c.len_utf8();
        it.next();
    }
    let first = it.peek().map(|&(_, c)| c);
    match first {
        None => return s.len(),
        Some('\n') => return end.max(1).min(s.len()),
        Some(f) => {
            let class_word = word(f);
            while let Some(&(i, c)) = it.peek() {
                if c == '\n' || c == ' ' || c == '\t' || word(c) != class_word {
                    break;
                }
                end = i + c.len_utf8();
                it.next();
            }
        }
    }
    end.max(s.chars().next().map_or(0, char::len_utf8))
}

// ------------------------------------------------------------------------------------------------ Ausschluss

/// Oberster Ordner eines git-Repositorys über `path` (mit `.git` als Ordner oder Datei), höchstens 64 Ebenen.
pub fn repo_root(path: &Path) -> Option<PathBuf> {
    path.parent()?.ancestors().take(64).find(|d| d.join(".git").exists()).map(Path::to_path_buf)
}

fn builder(root: &Path) -> ignore::gitignore::GitignoreBuilder {
    let mut b = ignore::gitignore::GitignoreBuilder::new(root);
    // Windows unterscheidet keine Groß-/Kleinschreibung: `.ENV` ist auch `.env`.
    let _ = b.case_insensitive(cfg!(windows));
    b
}

/// Ignoriert/erlaubt `gi` den Pfad `rel` (relativ zu seinem Ordner)? `None` = sagt nichts.
fn verdict(gi: &ignore::gitignore::Gitignore, rel: &Path) -> Option<bool> {
    if rel.as_os_str().is_empty() || rel.has_root() {
        return None;
    }
    match gi.matched_path_or_any_parents(rel, false) {
        ignore::Match::Ignore(_) => Some(true),
        ignore::Match::Whitelist(_) => Some(false),
        ignore::Match::None => None,
    }
}

/// Passt ein eigenes Muster (gitignore-Syntax) auf die Datei? Muster ohne `/` treffen den Namen in jeder Tiefe, Muster
/// mit `/` gelten relativ zum Repository (sonst zum Ordner der Datei).
pub fn matches_patterns(path: &Path, patterns: &[String]) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let Some(parent) = path.parent() else { return false };
    let root = repo_root(path).unwrap_or_else(|| parent.to_path_buf());
    let mut b = builder(&root);
    for p in patterns {
        let _ = b.add_line(None, p);
    }
    let Ok(gi) = b.build() else { return false };
    let Ok(rel) = path.strip_prefix(&root) else { return false };
    verdict(&gi, rel) == Some(true)
}

/// Schließt `.gitignore` die Datei aus? Verschachtelte `.gitignore` (die tiefere gewinnt), `.git/info/exclude` und die
/// globale Datei aus `core.excludesFile`. Außerhalb eines Repositorys: nein.
pub fn gitignored(path: &Path) -> bool {
    let Some(root) = repo_root(path) else { return false };
    let Some(parent) = path.parent() else { return false };
    for dir in parent.ancestors() {
        let f = dir.join(".gitignore");
        if f.is_file() {
            let mut b = builder(dir);
            let _ = b.add(&f);
            if let (Ok(gi), Ok(rel)) = (b.build(), path.strip_prefix(dir))
                && let Some(v) = verdict(&gi, rel)
            {
                return v;
            }
        }
        if dir == root {
            break;
        }
    }
    let Ok(rel) = path.strip_prefix(&root) else { return false };
    let info = root.join(".git").join("info").join("exclude");
    if info.is_file() {
        let mut b = builder(&root);
        let _ = b.add(&info);
        if let Ok(gi) = b.build()
            && let Some(v) = verdict(&gi, rel)
        {
            return v;
        }
    }
    let (global, _) = builder(&root).build_global();
    verdict(&global, rel) == Some(true)
}

/// Ist die Datei von der KI-Vervollständigung ausgeschlossen (eigene Muster, bei `gitignore` auch `.gitignore`)?
pub fn excluded(path: &Path, patterns: &[String], gitignore: bool) -> bool {
    matches_patterns(path, patterns) || (gitignore && gitignored(path))
}

/// Liegt die Datei im Datenordner von Paneldeck (`data`)? Von dort wird nie etwas gesendet – unabhängig von den
/// Mustern (Review 3.5.0; wie bei Agenten, die dort nichts öffnen oder ändern).
pub fn in_data_folder(path: &Path, data: Option<&Path>) -> bool {
    data.is_some_and(|d| crate::save_actions::is_inside(path, d) || crate::save_actions::is_inside(&crate::save_actions::copy::normalize(path), d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off_and_documented() {
        let d = AiSettings::default();
        assert!(!d.enabled, "standardmäßig aus");
        assert_eq!((d.delay_ms, d.before_tokens, d.after_tokens, d.max_lines, d.max_tokens), (300, 1500, 500, 8, 128));
        assert!(d.stop_at_empty_line && d.exclude_gitignored);
        assert_eq!(d.exclude, DEFAULT_EXCLUDE);
        for p in [".env", ".env.*", "*.pem", "*.key", "id_*", "*.p12", "*.pfx", "*.kdbx", ".npmrc", ".pypirc", ".netrc", "credentials*", "secrets.*"] {
            assert!(d.exclude.iter().any(|x| x == p), "{p}");
        }
        assert_eq!(d.api, ApiChoice::Auto);
        let v = d.to_value();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["after_tokens", "api", "before_tokens", "delay_ms", "enabled", "exclude", "exclude_gitignored", "hint_hosts", "max_lines", "max_tokens", "model", "server", "stop_at_empty_line"]);
        assert_eq!(AiSettings::from_value(Some(&v)), d);
        assert_eq!(AiSettings::from_value(None), d);
    }

    #[test]
    fn reading_is_lenient_and_clamped() {
        let s = AiSettings::from_value(Some(&json!({
            "enabled": "yes", "server": " srv-1 ", "model": "qwen2.5-coder:1.5b", "api": "INFILL", "delay_ms": 5, "before_tokens": 999_999,
            "after_tokens": -1, "max_lines": 0, "max_tokens": "x", "stop_at_empty_line": 0, "exclude": ["*.pem", 3, " ", "*.pem", "secrets/"],
            "exclude_gitignored": false, "hint_hosts": ["http://10.0.0.2:11434"]
        })));
        assert!(!s.enabled, "nur true schaltet ein");
        assert_eq!((s.server.as_str(), s.model.as_str(), s.api), ("srv-1", "qwen2.5-coder:1.5b", ApiChoice::Fixed(FimApi::Infill)));
        assert_eq!((s.delay_ms, s.before_tokens, s.after_tokens, s.max_lines, s.max_tokens), (100, 32_000, 500, 1, 128));
        assert!(s.stop_at_empty_line, "falscher Typ = Standard");
        assert_eq!(s.exclude, ["*.pem", "secrets/"]);
        assert!(!s.exclude_gitignored);
        assert!(s.hint_seen("http://10.0.0.2:11434") && !s.hint_seen("http://10.0.0.3:11434"));
        let empty = AiSettings::from_value(Some(&json!({"exclude": []})));
        assert!(empty.exclude.is_empty(), "leere Liste ist eine Entscheidung");
        assert_eq!(AiSettings::from_value(Some(&json!({"api": "magic"}))).api, ApiChoice::Auto);
        assert_eq!(AiSettings::from_value(Some(&s.to_value())), s);
        assert!(AiSettings::from_value(Some(&json!({"enabled": true}))).enabled);
    }

    #[test]
    fn acknowledging_hosts() {
        let mut s = AiSettings::default();
        s.acknowledge("http://10.0.0.2:11434");
        s.acknowledge("http://10.0.0.2:11434");
        s.acknowledge("");
        assert_eq!(s.hint_hosts, ["http://10.0.0.2:11434"]);
        for i in 0..200 {
            s.acknowledge(&format!("http://10.0.0.{i}:1"));
        }
        assert_eq!(s.hint_hosts.len(), MAX_HINT_HOSTS);
        let mut t = AiSettings::default();
        t.set_exclude_from_text(".env\n\n *.pem \n.env");
        assert_eq!(t.exclude, [".env", "*.pem"]);
        assert_eq!(t.exclude_text(), ".env\n*.pem");
    }

    #[test]
    fn api_choice() {
        use crate::llm::ServerKind;
        assert_eq!(ApiChoice::Auto.resolve(ServerKind::Ollama), FimApi::Ollama);
        assert_eq!(ApiChoice::Auto.resolve(ServerKind::OpenAi), FimApi::OpenAi);
        assert_eq!(ApiChoice::Fixed(FimApi::Infill).resolve(ServerKind::OpenAi), FimApi::Infill);
        for c in [ApiChoice::Auto, ApiChoice::Fixed(FimApi::Ollama), ApiChoice::Fixed(FimApi::OpenAi), ApiChoice::Fixed(FimApi::Infill)] {
            assert_eq!(ApiChoice::from_id(c.id()), Some(c));
        }
    }

    #[test]
    fn budgets_follow_the_model_context() {
        assert_eq!(budgets(1500, 500, 128, 8192), (1500, 500, 128), "passt");
        // 2048 − 128 − 64 = 1856 für vor+nach, im Verhältnis 3:1
        assert_eq!(budgets(1500, 500, 128, 2048), (1392, 464, 128));
        // Antwort höchstens ein Viertel
        let (b, a, m) = budgets(1500, 500, 1024, 1024);
        assert_eq!(m, 256);
        assert_eq!(b + a, 1024 - 256 - FIM_RESERVE);
        assert_eq!(budgets(100, 0, 128, 8192), (100, 0, 128));
        let (b, a, _) = budgets(u32::MAX, u32::MAX, 128, 4096);
        assert!(b + a <= 4096, "kein Überlauf");
        assert_eq!(ollama_ctx(1500, 500, 128, 32768), 4096, "2192 → 4096");
        assert_eq!(ollama_ctx(100, 0, 16, 32768), 2048);
        assert_eq!(ollama_ctx(1500, 500, 128, 3000), 3000, "höchstens die Länge des Modells");
        assert!(chars_for(1500) >= 4500);
    }

    #[test]
    fn context_is_cut_by_tokens_at_line_boundaries() {
        let text = "line one\nline two\nline three\n    let x = ";
        assert_eq!(cut_before(text, 1000), text, "alles passt");
        // 10 Tokens ≈ 30 ASCII-Zeichen: der Schnitt fällt mitten in „line two“ → ab „line three“.
        assert_eq!(cut_before(text, 10), "line three\n    let x = ");
        // Sehr knapp: nur noch der Rest der Zeile (kein Zeilenanfang im Ausschnitt).
        assert_eq!(cut_before(text, 2), "t x = ");
        assert_eq!(cut_before("", 10), "");
        // Schnitt genau an einem Zeilenanfang bleibt.
        assert_eq!(cut_before("aaa\nbbb", 1), "bbb");
        // Nicht-ASCII kostet ein Token je Zeichen.
        assert_eq!(cut_before("ääää", 2), "ää");
        let after = ";\n}\n\nfn other() {}\n";
        assert_eq!(cut_after(after, 1000), after);
        assert_eq!(cut_after(after, 2), ";\n}\n\n", "6 Zeichen, bis zum letzten Zeilenende");
        assert_eq!(cut_after(after, 1), ";\n}", "Schnitt genau am Zeilenende");
        assert_eq!(cut_after("abcdefgh", 1), "abc");
        assert_eq!(cut_after("x", 0), "");
        assert_eq!(cut_after("€€€", 2), "€€");
    }

    #[test]
    fn automatic_requests_only_before_closing_characters() {
        assert!(auto_position_ok(""));
        assert!(auto_position_ok("   "));
        assert!(auto_position_ok(");"));
        assert!(auto_position_ok("\")]}"));
        assert!(!auto_position_ok("foo)"));
        assert!(!auto_position_ok(" + 1"));
    }

    fn lim() -> Limits {
        Limits { max_lines: 8, max_tokens: 128, stop_at_empty_line: true }
    }

    #[test]
    fn suggestions_stop_at_rules() {
        assert_eq!(trim_suggestion("a + b\r\n", "", lim()).as_deref(), Some("a + b"));
        assert_eq!(trim_suggestion("x\n    y\n\n    z", "", lim()).as_deref(), Some("x\n    y"), "endet an der Leerzeile");
        assert_eq!(trim_suggestion("x\n  \t\nz", "", lim()).as_deref(), Some("x"), "auch Leerzeichen-Zeile");
        assert_eq!(trim_suggestion("x\n\nz", "", Limits { stop_at_empty_line: false, ..lim() }).as_deref(), Some("x\n\nz"));
        assert_eq!(trim_suggestion("\n    body();\n}", "", lim()).as_deref(), Some("\n    body();\n}"), "beginnt mit Zeilenumbruch");
        assert_eq!(trim_suggestion("\n\nfoo", "", lim()), None, "nur Leerzeilen");
        let many: String = (0..20).map(|i| format!("l{i}\n")).collect();
        assert_eq!(trim_suggestion(&many, "", lim()).unwrap().lines().count(), 8, "höchstens 8 Zeilen");
        assert_eq!(trim_suggestion(&many, "", Limits { max_lines: 2, ..lim() }).as_deref(), Some("l0\nl1"));
        let long = "x".repeat(1000);
        assert_eq!(trim_suggestion(&long, "", lim()).unwrap().len(), 384, "128 Tokens ≈ 384 ASCII-Zeichen");
        assert_eq!(trim_suggestion("   ", "", lim()), None);
        assert_eq!(trim_suggestion("", "", lim()), None);
        // Steuerzeichen (z. B. Escape-Folgen) kommen nie in den Text.
        assert_eq!(trim_suggestion("a\u{1b}[31mb\tc", "", lim()).as_deref(), Some("a[31mb\tc"));
    }

    #[test]
    fn suggestions_drop_what_follows_the_cursor() {
        assert_eq!(trim_suggestion("a, b)", ")", lim()).as_deref(), Some("a, b"), "Rest der Zeile");
        assert_eq!(trim_suggestion("a, b);", ");\nnext", lim()).as_deref(), Some("a, b"));
        assert_eq!(trim_suggestion(")", ")", lim()), None, "nur der Rest: nichts");
        assert_eq!(trim_suggestion("\n    x = 1;\n}", "\n}\n", lim()).as_deref(), Some("\n    x = 1;"), "schließende Klammer steht schon da");
        assert_eq!(trim_suggestion("foo", "bar\n", lim()).as_deref(), Some("foo"));
    }

    #[test]
    fn accept_word_by_word() {
        let mut s = "    let total = a + b;";
        let mut parts = Vec::new();
        while !s.is_empty() {
            let n = next_word(s);
            assert!(n > 0 && s.is_char_boundary(n));
            parts.push(&s[..n]);
            s = &s[n..];
        }
        assert_eq!(parts, ["    let", " total", " =", " a", " +", " b", ";"]);
        assert_eq!(next_word("\n    body"), 5, "Zeilenumbruch mit Einrückung");
        assert_eq!(next_word("foo.bar()"), 3);
        assert_eq!(next_word(".bar()"), 1);
        assert_eq!(next_word("()"), 2);
        assert_eq!(next_word("äöü x"), "äöü".len());
        assert_eq!(next_word("   "), 3);
        assert_eq!(next_word("  \nx"), 2);
        assert_eq!(next_word(""), 0);
    }

    fn tmp(name: &str) -> PathBuf {
        let root = std::env::var_os("PANELDECK_TEST_ROOT").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let d = root.join("tmp").join(format!("ai-excl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn exclusion_by_patterns() {
        let d = tmp("pat");
        let pats: Vec<String> = DEFAULT_EXCLUDE.iter().map(|s| s.to_string()).collect();
        for (f, ex) in [
            (".env", true), (".env.local", true), ("server.pem", true), ("tls.key", true), ("id_rsa", true), ("id_ed25519.pub", true), ("main.rs", false), ("keys.rs", false), ("env.txt", false), ("sub/deep/.env", true),
            // Review 3.5.0
            ("cert.p12", true), ("cert.pfx", true), ("Passwords.kdbx", true), ("key.asc", true), ("backup.gpg", true), (".npmrc", true), (".pypirc", true), (".netrc", true), ("_netrc", true),
            ("credentials", true), ("credentials.json", true), ("sub/secrets.yaml", true), ("secret_sauce.rs", false), ("npmrc.md", false),
        ] {
            assert_eq!(matches_patterns(&d.join(f), &pats), ex, "{f}");
        }
        #[cfg(windows)]
        assert!(matches_patterns(&d.join("SERVER.PEM"), &pats), "Windows: ohne Groß-/Kleinschreibung");
        assert!(!matches_patterns(&d.join(".env"), &[]), "leere Liste schließt nichts aus");
        // Muster mit Pfad relativ zum Repository, Ausnahme mit `!`.
        std::fs::create_dir_all(d.join(".git")).unwrap();
        std::fs::create_dir_all(d.join("config")).unwrap();
        let p = vec!["config/*.json".to_string(), "secrets/".to_string(), "*.key".to_string(), "!public.key".to_string()];
        assert!(matches_patterns(&d.join("config").join("prod.json"), &p));
        assert!(!matches_patterns(&d.join("other").join("prod.json"), &p));
        assert!(matches_patterns(&d.join("secrets").join("a.txt"), &p), "Ordner-Muster trifft Dateien darin");
        assert!(!matches_patterns(&d.join("public.key"), &p));
        assert!(matches_patterns(&d.join("private.key"), &p));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn exclusion_by_gitignore() {
        let d = tmp("git");
        assert!(!gitignored(&d.join("build").join("x.rs")), "ohne Repository nichts");
        std::fs::create_dir_all(d.join(".git").join("info")).unwrap();
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join(".gitignore"), "build/\n*.log\nsecret.txt\n").unwrap();
        std::fs::write(d.join("sub").join(".gitignore"), "!keep.log\nlocal.cfg\n").unwrap();
        std::fs::write(d.join(".git").join("info").join("exclude"), "notes.md\n").unwrap();
        assert!(gitignored(&d.join("build").join("x.rs")));
        assert!(gitignored(&d.join("app.log")));
        assert!(gitignored(&d.join("secret.txt")));
        assert!(gitignored(&d.join("sub").join("local.cfg")), "verschachtelte .gitignore");
        assert!(!gitignored(&d.join("sub").join("keep.log")), "die tiefere Datei gewinnt (Ausnahme)");
        assert!(gitignored(&d.join("notes.md")), ".git/info/exclude");
        assert!(!gitignored(&d.join("src").join("main.rs")));
        assert!(excluded(&d.join("app.log"), &[], true));
        assert!(!excluded(&d.join("app.log"), &[], false), "Schalter aus");
        assert!(excluded(&d.join(".env"), &[".env".into()], false));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn data_folder_is_always_excluded() {
        let data = PathBuf::from(if cfg!(windows) { r"C:\pd\paneldeck-data" } else { "/pd/paneldeck-data" });
        assert!(in_data_folder(&data.join("settings.json"), Some(&data)));
        assert!(in_data_folder(&data.join("themes").join("x.json"), Some(&data)));
        assert!(!in_data_folder(&data.with_file_name("other").join("a.rs"), Some(&data)));
        assert!(!in_data_folder(&data.join("settings.json"), None));
    }
}
