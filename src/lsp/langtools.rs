//! Formatierer und Linter über den Adapter von `paneldeck-ls` (#368). Kein egui.
//!
//! - **Werkzeuge des Pakets** (`kind` formatter/linter) und **installierte Compiler** (ISCC, makensis, Au3Check, Tidy –
//!   nicht im Paket, gefunden an ihren Standardorten oder über den eigenen Pfad je Werkzeug) laufen nur, wenn der Nutzer
//!   sie einschaltet (`editor.smart.langpack.enabled`, Standard leer).
//! - **Eigene Werkzeug-Definitionen**: `tool-definitions.json` im Datenordner (**öffentliches Datenformat**, siehe
//!   `docs/*/editor.md`; nur additiv ändern): `{"format": 1, "tools": [{name, kind, command, args, languages, output,
//!   regex, stdin, columns, on_save, timeout_secs, exit_ok, enabled}]}`. Sie laufen wie alles im Smart-Modus nur in
//!   vertrauenswürdigen Ordnern.
//! - **Regel-Browser**: Einstellungen je Projekt nur im Datenordner (`langtools/<hash>.json`); daraus erzeugte
//!   Konfigurationen (`langtools/<hash>/…`) gehen mit `--config` (bzw. dem Schalter des Werkzeugs) an das Werkzeug –
//!   aber nur, wenn das Projekt keine eigene Konfiguration hat. Mit eigener Konfiguration zeigt der Browser deren Regeln
//!   nur lesend.

use super::langpack::{Kind, Pack, PackSettings};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Dateiname der eigenen Werkzeug-Definitionen im Datenordner.
pub const DEFS_FILE: &str = "tool-definitions.json";
/// Ordner für Regeln und erzeugte Konfigurationen je Projekt.
pub const RULES_DIR: &str = "langtools";

/// Vorgaben im Adapter je Werkzeug des Pakets (ein Werkzeug kann prüfen und formatieren).
pub fn presets_of(tool: &str) -> &'static [&'static str] {
    match tool {
        "prettier" => &["prettier"],
        "ruff" => &["ruff", "ruff-format"],
        "shellcheck" => &["shellcheck"],
        "shfmt" => &["shfmt"],
        "biome" => &["biome"],
        "phpstan" => &["phpstan"],
        "phpcs" => &["phpcs"],
        "php-cs-fixer" => &["php-cs-fixer"],
        "mago" => &["mago", "mago-fmt"],
        "sqruff" => &["sqruff", "sqruff-fix"],
        "stylelint" => &["stylelint"],
        "htmlhint" => &["htmlhint"],
        "checkmake" => &["checkmake"],
        "pasfmt" => &["pasfmt"],
        "iscc" => &["iscc"],
        "makensis" => &["makensis"],
        "au3check" => &["au3check"],
        "tidy" => &["tidy"],
        _ => &[],
    }
}

/// Sprachen der Vorgaben (wie in `paneldeck-ls`), für „deckt diese Sprache ab“.
fn preset_languages(preset: &str) -> &'static [&'static str] {
    match preset {
        "prettier" => &["javascript", "typescript", "tsx", "json", "css", "scss", "less", "html", "markdown", "yaml", "vue", "graphql"],
        "ruff" | "ruff-format" => &["python"],
        "shellcheck" | "shfmt" => &["shell"],
        "biome" => &["javascript", "typescript", "tsx", "json", "css"],
        "phpstan" | "phpcs" | "php-cs-fixer" | "mago" | "mago-fmt" => &["php"],
        "sqruff" | "sqruff-fix" => &["sql"],
        "stylelint" => &["css", "scss", "less"],
        "htmlhint" => &["html"],
        "iscc" => &["innosetup"],
        "makensis" => &["nsis"],
        "au3check" | "tidy" => &["autoit"],
        "checkmake" => &["makefile"],
        "pasfmt" => &["pascal"],
        _ => &[],
    }
}

/// Installierte Programme außerhalb des Pakets: (Werkzeug, Unterpfade unter „Programme“, Beschreibung DE/EN).
pub const SYSTEM_TOOLS: &[(&str, &[&str], &str, &str)] = &[
    ("iscc", &["Inno Setup 6\\ISCC.exe", "Inno Setup 5\\ISCC.exe"], "Inno-Setup-Compiler (Ausgabe als Diagnosen beim Speichern; führt dabei Befehle des Skripts aus, z. B. #expr Exec)", "Inno Setup compiler (output as diagnostics on save; runs commands of the script, e.g. #expr Exec)"),
    ("makensis", &["NSIS\\makensis.exe"], "NSIS-Compiler (Ausgabe als Diagnosen beim Speichern; führt dabei Befehle des Skripts aus: !system, !execute)", "NSIS compiler (output as diagnostics on save; runs commands of the script: !system, !execute)"),
    ("au3check", &["AutoIt3\\Au3Check.exe"], "AutoIt-Syntaxprüfung (beim Speichern)", "AutoIt syntax check (on save)"),
    ("tidy", &["AutoIt3\\SciTE\\Tidy\\Tidy.exe"], "AutoIt Tidy (Formatieren)", "AutoIt Tidy (formatting)"),
];

/// Installiertes Programm finden (eigener Pfad je Werkzeug geht vor). Plattenzugriff: nur im Hilfsthread.
pub fn find_system_tool(name: &str, tool_paths: &BTreeMap<String, PathBuf>) -> Option<PathBuf> {
    if let Some(p) = tool_paths.get(name) {
        return Some(p.clone());
    }
    let (_, subs, _, _) = SYSTEM_TOOLS.iter().find(|(n, _, _, _)| *n == name)?;
    for v in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Some(base) = std::env::var_os(v) else { continue };
        for s in *subs {
            let p = PathBuf::from(&base).join(s);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Eine eigene Werkzeug-Definition (öffentliches Format).
#[derive(Clone, Debug, PartialEq)]
pub struct OwnTool {
    pub raw: Value,
    pub name: String,
    pub enabled: bool,
}

/// Prüft eine eigene Definition; Fehlertext für die Einstellungen.
pub fn check_own(v: &Value) -> Result<OwnTool, String> {
    let name = v["name"].as_str().filter(|n| !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))).ok_or("name: letters, digits, - _ . (1–64)")?;
    match v["kind"].as_str() {
        Some("linter" | "formatter") => {}
        _ => return Err(format!("{name}: kind must be \"linter\" or \"formatter\"")),
    }
    let cmd = v["command"].as_str().ok_or_else(|| format!("{name}: command missing"))?;
    if !Path::new(cmd).is_absolute() {
        return Err(format!("{name}: command must be an absolute path"));
    }
    if v["languages"].as_array().is_none_or(|a| a.is_empty()) {
        return Err(format!("{name}: languages missing"));
    }
    let out = v["output"].as_str().unwrap_or("");
    let ok_out = ["sarif", "checkstyle", "rdjson", "regex", "text", "file", "json:phpstan", "json:phpcs", "json:stylelint", "json:lsp"];
    if !ok_out.contains(&out) {
        return Err(format!("{name}: output must be one of {}", ok_out.join(", ")));
    }
    if out == "regex" {
        let r = v["regex"].as_str().ok_or_else(|| format!("{name}: regex missing"))?;
        let re = regex::Regex::new(r).map_err(|e| format!("{name}: {e}"))?;
        let names: Vec<&str> = re.capture_names().flatten().collect();
        if !names.contains(&"line") || !names.contains(&"message") {
            return Err(format!("{name}: regex needs the groups line and message"));
        }
    }
    if v["kind"] == "formatter" && !matches!(out, "text" | "file") {
        return Err(format!("{name}: a formatter needs output text or file"));
    }
    Ok(OwnTool { raw: v.clone(), name: name.to_string(), enabled: v["enabled"].as_bool() != Some(false) })
}

/// `tool-definitions.json` lesen: gültige Definitionen und Fehler (unbekannte Felder bleiben in `raw`).
pub fn load_own(data: &Path) -> (Vec<OwnTool>, Vec<String>) {
    let Ok(b) = std::fs::read(data.join(DEFS_FILE)) else { return (Vec::new(), Vec::new()) };
    let Some(v) = std::str::from_utf8(&b).ok().and_then(|s| serde_json::from_str::<Value>(crate::state::strip_bom(s)).ok()) else {
        return (Vec::new(), vec![format!("{DEFS_FILE}: invalid JSON")]);
    };
    if v["format"].as_u64() != Some(1) {
        return (Vec::new(), vec![format!("{DEFS_FILE}: format must be 1")]);
    }
    let (mut ok, mut errs) = (Vec::new(), Vec::new());
    for t in v["tools"].as_array().into_iter().flatten().take(64) {
        match check_own(t) {
            Ok(o) => ok.push(o),
            Err(e) => errs.push(e),
        }
    }
    (ok, errs)
}

pub fn save_own(data: &Path, tools: &[Value]) -> std::io::Result<()> {
    let v = json!({"format": 1, "tools": tools});
    let tmp = data.join(format!("{DEFS_FILE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap_or_default())?;
    std::fs::rename(tmp, data.join(DEFS_FILE))
}

/// Sprachen, die eingeschaltete Werkzeuge abdecken (für den zusätzlichen Adapter-Server).
static ADAPTER_LANGS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Erzeugte Konfiguration je (Projektwurzel, Werkzeug), gefunden im Hintergrund.
static ROOT_CONFIGS: Mutex<Option<HashMap<PathBuf, BTreeMap<String, PathBuf>>>> = Mutex::new(None);

pub fn adapter_languages() -> BTreeSet<String> {
    ADAPTER_LANGS.lock().map(|g| g.clone()).unwrap_or_default()
}

/// Werkzeuge für `initializationOptions.tools` (ohne Konfigurationen je Projekt, die setzt [`for_root`]).
/// `system` = gefundene installierte Programme (Name → Pfad, im Hilfsthread ermittelt).
pub fn adapter_tools(s: &PackSettings, pack: Option<&Pack>, own: &[OwnTool], system: &BTreeMap<String, PathBuf>) -> (Value, BTreeSet<String>) {
    let mut out = Vec::new();
    let mut langs: BTreeSet<String> = BTreeSet::new();
    for name in &s.enabled {
        let (program, prefix): (PathBuf, Vec<String>) = if let Some(t) = pack.and_then(|p| p.tool(name)).filter(|t| matches!(t.kind, Kind::Formatter | Kind::Linter)) {
            let Some((prog, args)) = pack.unwrap().command(t, "", s.tool_paths.get(name).map(PathBuf::as_path), &s.tool_paths) else { continue };
            (prog, args)
        } else if let Some(p) = system.get(name) {
            (p.clone(), Vec::new())
        } else {
            continue;
        };
        for preset in presets_of(name) {
            langs.extend(preset_languages(preset).iter().map(|l| l.to_string()));
            out.push(json!({"name": if *preset == name.as_str() { name.clone() } else { preset.to_string() }, "preset": preset, "program": program, "prefix": prefix}));
        }
    }
    for o in own.iter().filter(|o| o.enabled) {
        let v = &o.raw;
        langs.extend(v["languages"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string));
        let mut e = json!({"name": format!("own:{}", o.name), "kind": v["kind"], "program": v["command"], "args": v["args"], "languages": v["languages"], "output": v["output"], "stdin": v["stdin"], "columns": v["columns"], "on_save": v["on_save"]});
        for k in ["regex", "timeout_secs", "exit_ok"] {
            if !v[k].is_null() {
                e[k] = v[k].clone();
            }
        }
        out.push(e);
    }
    (Value::Array(out), langs)
}

pub fn set_adapter_languages(langs: BTreeSet<String>) {
    if let Ok(mut g) = ADAPTER_LANGS.lock()
        && *g != langs
    {
        *g = langs;
    }
}

/// Konfigurationen je Projekt in die Werkzeug-Liste einsetzen (beim Start eines Servers für `root`).
pub fn for_root(mut init: Value, root: &Path) -> Value {
    let map = ROOT_CONFIGS.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(root).cloned())).unwrap_or_default();
    if let Some(tools) = init.get_mut("tools").and_then(Value::as_array_mut) {
        for t in tools {
            let base = t["preset"].as_str().map(|p| p.trim_end_matches("-fmt").trim_end_matches("-fix").trim_end_matches("-format").to_string());
            if let Some(c) = base.and_then(|b| map.get(&b)) {
                t["config"] = json!(c);
            }
        }
    }
    init
}

// ---------------------------------------------------------------------------------------------------------------
// Regel-Browser

/// Stufe einer Regel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warning,
    Hint,
    Off,
}

impl Level {
    pub fn id(self) -> &'static str {
        match self {
            Level::Error => "error",
            Level::Warning => "warning",
            Level::Hint => "hint",
            Level::Off => "off",
        }
    }
    pub fn parse(s: &str) -> Option<Level> {
        Some(match s {
            "error" => Level::Error,
            "warning" => Level::Warning,
            "hint" => Level::Hint,
            "off" => Level::Off,
            _ => return None,
        })
    }
    pub const ALL: [Level; 4] = [Level::Error, Level::Warning, Level::Hint, Level::Off];
}

/// Werkzeuge mit Regel-Liste (Entscheidung zu #368) und die Dateien, an denen eine eigene Konfiguration des Projekts
/// erkannt wird.
pub const RULE_TOOLS: &[(&str, &[&str])] = &[
    ("ruff", &["ruff.toml", ".ruff.toml", "pyproject.toml"]),
    ("biome", &["biome.json", "biome.jsonc"]),
    ("shellcheck", &[".shellcheckrc", "shellcheckrc"]),
    ("sqruff", &[".sqruff", ".sqlfluff"]),
    ("mago", &["mago.toml"]),
    ("phpcs", &["phpcs.xml", ".phpcs.xml", "phpcs.xml.dist", ".phpcs.xml.dist"]),
    ("phpstan", &["phpstan.neon", "phpstan.neon.dist", "phpstan.dist.neon"]),
    ("checkmake", &["checkmake.ini"]),
    ("clang-tidy", &[".clang-tidy"]),
];

/// Einstellungen eines Projekts (`langtools/<hash>.json`, intern): je Werkzeug Stufe je Regel (fehlt = Vorgabe des
/// Werkzeugs) und bei PHPStan die Stufe (`level` 0–10).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectRules {
    pub root: PathBuf,
    pub tools: BTreeMap<String, ToolRules>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolRules {
    pub rules: BTreeMap<String, Level>,
    pub level: Option<u8>,
}

/// Kennung eines Projektordners (FNV-1a über den kleingeschriebenen Pfad).
pub fn root_hash(root: &Path) -> String {
    let s = root.to_string_lossy().to_lowercase();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

impl ProjectRules {
    pub fn path(data: &Path, root: &Path) -> PathBuf {
        data.join(RULES_DIR).join(format!("{}.json", root_hash(root)))
    }

    pub fn load(data: &Path, root: &Path) -> ProjectRules {
        let mut p = ProjectRules { root: root.to_path_buf(), ..ProjectRules::default() };
        let Some(v) = std::fs::read(Self::path(data, root)).ok().and_then(|b| String::from_utf8(b).ok()).and_then(|s| serde_json::from_str::<Value>(crate::state::strip_bom(&s)).ok()) else { return p };
        for (tool, t) in v["tools"].as_object().into_iter().flatten() {
            let rules = t["rules"].as_object().map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), Level::parse(v.as_str()?)?))).take(5000).collect()).unwrap_or_default();
            p.tools.insert(tool.clone(), ToolRules { rules, level: t["level"].as_u64().map(|l| l.min(10) as u8) });
        }
        p
    }

    pub fn to_value(&self) -> Value {
        json!({
            "format": 1,
            "root": self.root.to_string_lossy(),
            "tools": self.tools.iter().map(|(k, t)| (k.clone(), json!({"rules": t.rules.iter().map(|(r, l)| (r.clone(), json!(l.id()))).collect::<serde_json::Map<_, _>>(), "level": t.level}))).collect::<serde_json::Map<_, _>>(),
        })
    }

    /// Speichern und die Konfigurationen für Werkzeuge ohne eigene Projekt-Konfiguration erzeugen.
    pub fn save(&self, data: &Path) -> std::io::Result<()> {
        let dir = data.join(RULES_DIR);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(Self::path(data, &self.root), serde_json::to_vec_pretty(&self.to_value()).unwrap_or_default())?;
        let cdir = dir.join(root_hash(&self.root));
        for (tool, t) in &self.tools {
            if project_config(&self.root, tool).is_some() {
                continue;
            }
            if let Some((file, text)) = generate(tool, t) {
                std::fs::create_dir_all(&cdir)?;
                std::fs::write(cdir.join(file), text)?;
            }
        }
        Ok(())
    }
}

/// Eigene Konfiguration des Projekts für ein Werkzeug (erste gefundene Datei), sonst `None`.
pub fn project_config(root: &Path, tool: &str) -> Option<PathBuf> {
    let (_, files) = RULE_TOOLS.iter().find(|(t, _)| *t == tool)?;
    files.iter().map(|f| root.join(f)).find(|p| {
        p.is_file() && (!p.ends_with("pyproject.toml") || std::fs::read_to_string(p).is_ok_and(|s| s.contains("[tool.ruff")))
    })
}

/// Erzeugte Konfiguration (Dateiname, Inhalt) aus den Regeln; `None`, wenn nichts eingestellt ist.
pub fn generate(tool: &str, t: &ToolRules) -> Option<(&'static str, String)> {
    let by = |l: Level| t.rules.iter().filter(move |(_, v)| **v == l).map(|(k, _)| k.clone()).collect::<Vec<_>>();
    if t.rules.is_empty() && t.level.is_none() {
        return None;
    }
    let q = |v: &[String]| v.iter().map(|r| format!("\"{}\"", r.replace('"', ""))).collect::<Vec<_>>().join(", ");
    Some(match tool {
        "ruff" => {
            let on: Vec<String> = t.rules.iter().filter(|(_, l)| **l != Level::Off).map(|(k, _)| k.clone()).collect();
            ("ruff.toml", format!("# Paneldeck (Regel-Browser)\n[lint]\nextend-select = [{}]\nignore = [{}]\n", q(&on), q(&by(Level::Off))))
        }
        "biome" => {
            let mut rules = serde_json::Map::new();
            for (k, l) in &t.rules {
                // Biome: "gruppe/regel" → {"gruppe": {"regel": "error"|"warn"|"info"|"off"}}
                let (g, r) = k.split_once('/').unwrap_or(("style", k));
                let val = match l {
                    Level::Error => "error",
                    Level::Warning => "warn",
                    Level::Hint => "info",
                    Level::Off => "off",
                };
                rules.entry(g.to_string()).or_insert_with(|| json!({}))[r] = json!(val);
            }
            ("biome.json", serde_json::to_string_pretty(&json!({"linter": {"rules": rules}})).unwrap_or_default())
        }
        "shellcheck" => ("shellcheckrc", format!("# Paneldeck (Regel-Browser)\n{}", by(Level::Off).iter().map(|r| format!("disable={r}\n")).collect::<String>())),
        "sqruff" => ("sqruff.cfg", format!("[sqruff]\nexclude_rules = {}\n", by(Level::Off).join(","))),
        "mago" => ("mago.toml", format!("[linter.rules]\n{}", t.rules.iter().map(|(k, l)| format!("{k} = {{ level = \"{}\" }}\n", match l { Level::Error => "error", Level::Warning => "warning", Level::Hint => "help", Level::Off => "off" })).collect::<String>())),
        "phpcs" => {
            let mut x = String::from("<?xml version=\"1.0\"?>\n<ruleset name=\"Paneldeck\">\n  <rule ref=\"PSR12\"/>\n");
            for r in by(Level::Off) {
                x.push_str(&format!("  <rule ref=\"{}\"><severity>0</severity></rule>\n", r.replace(['"', '<', '>', '&'], "")));
            }
            for r in by(Level::Error) {
                x.push_str(&format!("  <rule ref=\"{}\"><type>error</type></rule>\n", r.replace(['"', '<', '>', '&'], "")));
            }
            for r in by(Level::Warning).iter().chain(by(Level::Hint).iter()) {
                x.push_str(&format!("  <rule ref=\"{}\"><type>warning</type></rule>\n", r.replace(['"', '<', '>', '&'], "")));
            }
            x.push_str("</ruleset>\n");
            ("phpcs.xml", x)
        }
        "phpstan" => ("phpstan.neon", format!("parameters:\n    level: {}\n", t.level.unwrap_or(1))),
        "checkmake" => ("checkmake.ini", by(Level::Off).iter().map(|r| format!("[{r}]\ndisabled = true\n\n")).collect()),
        "clang-tidy" => ("clang-tidy.yaml", format!("Checks: '{}'\n", t.rules.iter().map(|(k, l)| if *l == Level::Off { format!("-{k}") } else { k.clone() }).collect::<Vec<_>>().join(","))),
        _ => return None,
    })
}

/// Im Hintergrund (Server-Suche je Projekt): erzeugte Konfigurationen dieses Projekts merken – nur für Werkzeuge ohne
/// eigene Konfiguration im Projekt.
pub fn scan_root(data: &Path, root: &Path) {
    let rules = ProjectRules::load(data, root);
    let cdir = data.join(RULES_DIR).join(root_hash(root));
    let mut m = BTreeMap::new();
    for (tool, t) in &rules.tools {
        if project_config(root, tool).is_some() {
            continue;
        }
        if let Some((file, _)) = generate(tool, t) {
            let p = cdir.join(file);
            if p.is_file() {
                m.insert(tool.clone(), p);
            }
        }
    }
    if let Ok(mut g) = ROOT_CONFIGS.lock() {
        g.get_or_insert_with(HashMap::new).insert(root.to_path_buf(), m);
    }
}

/// Regel-Liste eines Werkzeugs aus seiner Ausgabe (`--list-rules` u. ä.), sonst die mitgelieferte Kurzliste.
pub fn list_rules_command(tool: &str) -> Option<&'static [&'static str]> {
    Some(match tool {
        "ruff" => &["rule", "--all", "--output-format", "json"],
        "sqruff" => &["rules"],
        "mago" => &["lint", "--list-rules"],
        "phpcs" => &["-e"],
        "checkmake" => &["--list-rules"],
        "clang-tidy" => &["--list-checks", "--checks=*"],
        _ => return None,
    })
}

/// Regel-Kennungen aus der Ausgabe von [`list_rules_command`].
pub fn parse_rule_list(tool: &str, out: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    match tool {
        "ruff" => {
            if let Ok(Value::Array(a)) = serde_json::from_str::<Value>(out) {
                v = a.iter().filter_map(|r| Some((r["code"].as_str()?.to_string(), r["name"].as_str().unwrap_or("").to_string()))).collect();
            }
        }
        "clang-tidy" => v = out.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("Enabled")).map(|l| (l.to_string(), String::new())).collect(),
        "phpcs" => v = out.lines().map(str::trim).filter(|l| l.contains('.') && !l.contains(' ')).map(|l| (l.to_string(), String::new())).collect(),
        _ => {
            // „KENNUNG  Beschreibung“ bzw. „kennung: Beschreibung“ je Zeile
            let re = regex::Regex::new(r"^\s*([A-Za-z][A-Za-z0-9_.\-/]*[A-Za-z0-9])\s*[:|]?\s+(.*)$").unwrap();
            for l in out.lines() {
                if let Some(c) = re.captures(l)
                    && !c[1].eq_ignore_ascii_case("name")
                    && !c[1].eq_ignore_ascii_case("rule")
                {
                    v.push((c[1].to_string(), c[2].trim().to_string()));
                }
            }
        }
    }
    v.sort();
    v.dedup_by(|a, b| a.0 == b.0);
    v.truncate(5000);
    v
}

/// Mitgelieferte Kurzlisten (wenn das Werkzeug die Liste nicht liefert): die gängigsten Regeln.
pub fn bundled_rules(tool: &str) -> &'static [(&'static str, &'static str)] {
    match tool {
        "ruff" => &[("E501", "line-too-long"), ("F401", "unused-import"), ("F841", "unused-variable"), ("E711", "none-comparison"), ("B006", "mutable-argument-default"), ("I001", "unsorted-imports"), ("UP", "pyupgrade"), ("SIM", "flake8-simplify")],
        "biome" => &[("style/useConst", "use const"), ("suspicious/noExplicitAny", "no explicit any"), ("correctness/noUnusedVariables", "no unused variables"), ("complexity/noForEach", "prefer for…of"), ("suspicious/noDoubleEquals", "require ===")],
        "shellcheck" => &[("SC2086", "Double quote to prevent globbing and word splitting"), ("SC2046", "Quote to prevent word splitting"), ("SC2034", "Variable appears unused"), ("SC2155", "Declare and assign separately"), ("SC2164", "Use cd … || exit")],
        "sqruff" => &[("LT01", "layout.spacing"), ("LT02", "layout.indent"), ("CP01", "capitalisation.keywords"), ("AL01", "aliasing.table"), ("ST06", "structure.column_order")],
        "mago" => &[("no-empty", "no empty blocks"), ("no-unused-variable", "unused variables"), ("strict-types", "declare(strict_types=1)"), ("no-else-clause", "avoid else")],
        "phpcs" => &[("Generic.Files.LineLength", "line length"), ("PSR12.Files.FileHeader", "file header"), ("Squiz.Commenting.FunctionComment", "function comments"), ("PSR1.Methods.CamelCapsMethodName", "camelCase methods")],
        "checkmake" => &[("minphony", "required phony targets"), ("phonydeclared", "targets should be PHONY"), ("maxbodylength", "recipe length"), ("timestampexpanded", "timestamp expansion")],
        "clang-tidy" => &[("bugprone-*", "bug-prone code"), ("modernize-*", "modern C++"), ("performance-*", "performance"), ("readability-*", "readability"), ("cppcoreguidelines-*", "C++ Core Guidelines")],
        _ => &[],
    }
}

/// Regeln einer eigenen Projekt-Konfiguration (nur lesend im Browser): ausgewählte bzw. abgeschaltete Kennungen.
pub fn read_project_rules(tool: &str, text: &str) -> Vec<(String, String)> {
    let re = match tool {
        "ruff" => r#""([A-Z]+[0-9]*)""#,
        "shellcheck" => r"disable=([A-Z0-9,]+)",
        "phpcs" => r#"ref="([^"]+)""#,
        "biome" => r#""([a-zA-Z]+)"\s*:\s*"(?:error|warn|info|off)""#,
        "mago" | "checkmake" | "sqruff" => r"(?m)^\s*([a-z][a-z0-9_\-]*)\s*=",
        "clang-tidy" => r"([a-z][a-z0-9\-]*-\*?[a-z0-9\-*]*)",
        "phpstan" => r"level:\s*(\d+)",
        _ => return Vec::new(),
    };
    let re = regex::Regex::new(re).unwrap();
    let mut v: Vec<(String, String)> = re.captures_iter(text).flat_map(|c| c[1].split(',').map(|s| (s.to_string(), String::new())).collect::<Vec<_>>()).collect();
    v.sort();
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_definitions_are_checked() {
        let abs = if cfg!(windows) { "C:\\tools\\lint.exe" } else { "/usr/bin/lint" };
        let ok = json!({"name": "mylint", "kind": "linter", "command": abs, "args": ["${file}"], "languages": ["lua"], "output": "regex", "regex": "^(?P<line>\\d+): (?P<message>.*)$", "x_future": 1});
        let o = check_own(&ok).unwrap();
        assert!(o.enabled);
        assert_eq!(o.raw["x_future"], 1, "unbekannte Felder bleiben erhalten");
        for (bad, why) in [
            (json!({"name": "a b", "kind": "linter", "command": abs, "languages": ["x"], "output": "sarif"}), "name"),
            (json!({"name": "a", "kind": "fixer", "command": abs, "languages": ["x"], "output": "sarif"}), "kind"),
            (json!({"name": "a", "kind": "linter", "command": "lint.exe", "languages": ["x"], "output": "sarif"}), "absolute"),
            (json!({"name": "a", "kind": "linter", "command": abs, "languages": [], "output": "sarif"}), "languages"),
            (json!({"name": "a", "kind": "linter", "command": abs, "languages": ["x"], "output": "xml"}), "output"),
            (json!({"name": "a", "kind": "linter", "command": abs, "languages": ["x"], "output": "regex", "regex": "(?P<line>\\d+)"}), "groups"),
            (json!({"name": "a", "kind": "formatter", "command": abs, "languages": ["x"], "output": "sarif"}), "formatter"),
        ] {
            let e = check_own(&bad).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        }
        let dir = std::env::temp_dir().join(format!("pd-owndefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        save_own(&dir, &[ok.clone(), json!({"name": "off", "kind": "formatter", "command": abs, "languages": ["lua"], "output": "text", "enabled": false}), json!({"name": "x"})]).unwrap();
        let (tools, errs) = load_own(&dir);
        assert_eq!((tools.len(), errs.len()), (2, 1));
        assert!(!tools[1].enabled);
        // nur eingeschaltete gehen an paneldeck-ls, mit Präfix own:
        let (v, langs) = adapter_tools(&PackSettings::default(), None, &tools, &BTreeMap::new());
        assert_eq!(v.as_array().unwrap().len(), 1);
        assert_eq!(v[0]["name"], "own:mylint");
        assert_eq!(v[0]["program"], abs);
        assert!(langs.contains("lua"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pack_and_system_tools_only_when_enabled() {
        let d = std::env::temp_dir().join(format!("pd-adapter-{}", std::process::id()));
        for (n, k) in [("node", "runtime"), ("prettier", "formatter"), ("mago", "linter")] {
            std::fs::create_dir_all(d.join("tools").join(n)).unwrap();
            let rt = if n == "prettier" { "node" } else { "none" };
            std::fs::write(d.join("tools").join(n).join("tool.json"), serde_json::to_vec(&json!({"format": 1, "name": n, "kind": k, "command": format!("{n}.exe"), "runtime": rt})).unwrap()).unwrap();
        }
        let pack = Pack::load(&d);
        let mut s = PackSettings::default();
        assert_eq!(adapter_tools(&s, Some(&pack), &[], &BTreeMap::new()).0, json!([]), "Standard: nichts eingeschaltet");
        s.enabled = ["prettier".to_string(), "mago".to_string(), "iscc".to_string()].into();
        let sys: BTreeMap<String, PathBuf> = [("iscc".to_string(), PathBuf::from("C:/Inno/ISCC.exe"))].into();
        let (v, langs) = adapter_tools(&s, Some(&pack), &[], &sys);
        let names: Vec<&str> = v.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["iscc", "mago", "mago-fmt", "prettier"]);
        assert!(v[3]["program"].as_str().unwrap().ends_with("node.exe"));
        assert!(v[3]["prefix"][0].as_str().unwrap().ends_with("prettier.exe"));
        assert!(langs.contains("php") && langs.contains("typescript") && langs.contains("innosetup"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rule_browser_configs_only_without_project_config() {
        let data = std::env::temp_dir().join(format!("pd-rules-data-{}", std::process::id()));
        let root = std::env::temp_dir().join(format!("pd-rules-root-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut r = ProjectRules { root: root.clone(), ..Default::default() };
        r.tools.insert("ruff".into(), ToolRules { rules: [("E501".to_string(), Level::Off), ("B006".to_string(), Level::Error)].into(), level: None });
        r.tools.insert("phpstan".into(), ToolRules { rules: BTreeMap::new(), level: Some(5) });
        r.tools.insert("mago".into(), ToolRules { rules: [("no-empty".to_string(), Level::Warning)].into(), level: None });
        std::fs::write(root.join("mago.toml"), "[linter]\n").unwrap();
        r.save(&data).unwrap();
        assert_eq!(ProjectRules::load(&data, &root), r);
        let cdir = data.join(RULES_DIR).join(root_hash(&root));
        let ruff = std::fs::read_to_string(cdir.join("ruff.toml")).unwrap();
        assert!(ruff.contains("extend-select = [\"B006\"]") && ruff.contains("ignore = [\"E501\"]"), "{ruff}");
        assert!(std::fs::read_to_string(cdir.join("phpstan.neon")).unwrap().contains("level: 5"));
        assert!(!cdir.join("mago.toml").exists(), "Projekt hat eigene Konfiguration");
        scan_root(&data, &root);
        let init = for_root(json!({"tools": [{"name": "phpstan", "preset": "phpstan"}, {"name": "mago-fmt", "preset": "mago-fmt"}]}), &root);
        assert!(init["tools"][0]["config"].as_str().unwrap().ends_with("phpstan.neon"));
        assert!(init["tools"][1].get("config").is_none());
        assert_eq!(read_project_rules("mago", "[linter.rules]\nno-empty = { level = \"off\" }\n"), vec![("no-empty".to_string(), String::new())]);
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rule_lists_from_tool_output() {
        let l = parse_rule_list("ruff", r#"[{"code": "E501", "name": "line-too-long"}, {"code": "F401", "name": "unused-import"}]"#);
        assert_eq!(l[0], ("E501".to_string(), "line-too-long".to_string()));
        let l = parse_rule_list("sqruff", "Rule  Description\nLT01: Inappropriate spacing\nCP01 | Keywords case\n");
        assert_eq!(l.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), vec!["CP01", "LT01"]);
        assert!(!bundled_rules("ruff").is_empty() && RULE_TOOLS.iter().all(|(t, _)| !bundled_rules(t).is_empty() || *t == "phpstan"));
    }
}
