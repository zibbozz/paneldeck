//! Sprachpaket (#368): Ordner `langpack\` neben `paneldeck.exe` mit `pack.json`, `LICENSES.txt` und je Werkzeug
//! `tools\<name>\tool.json` samt Dateien und LICENSE/NOTICE. Kein egui.
//!
//! `tool.json` (intern, keine öffentliche API; Entscheidung zu #368): `format` (1), `name`, `version`, `license` (SPDX),
//! `source_url`, `kind` (`server`/`formatter`/`linter`, dazu `runtime` für Node.js/PHP selbst), `languages`
//! (Sprach-Ids), `command` (relativ zum Werkzeug-Ordner, nie `..`/absolut), `args` (`${language}` = Sprach-Id),
//! `runtime` (`node`/`php`/`none`), `version_args`, `sha256` (der Hauptdatei), optional `shared` (Ordnername unter `langpack/shared/`, #420: `command` gilt dann dort, nicht im
//! Werkzeug-Ordner – mehrere Werkzeuge teilen eine Kopie). Eine geänderte Hauptdatei (anderer
//! SHA-256) ist nur eine Warnung („geändert“) – das Werkzeug wird trotzdem geladen (Werkzeuge sind ersetzbar).
//!
//! Reihenfolge der Server (`servers::resolve_full`): eigener Pfad je Sprache > Projekt (Haken für #397) > Sprachpaket
//! (eigener Pfad je Werkzeug geht vor dem Ordner im Paket) > PATH. Paneldeck lädt nie etwas herunter; das Paket kommt
//! über den Voll-Installer, das ZIP mit Sprachpaket oder das Selbst-Update.
//!
//! `pack.json` (intern): `format` ([`PACK_FORMAT`], Kompatibilität mit dieser App – nur dafür gibt es eine Warnung), `version`
//! (eigene Kennung des Pakets, z. B. `lp-1a2b…`, unabhängig von der Paneldeck-Version: ein unverändertes Paket bleibt über
//! Programm-Updates gleich), `size_bytes`, `tools`. Der eigene Server `paneldeck-ls` gehört seit 3.5.0 zum Grundpaket und liegt
//! neben `paneldeck.exe` ([`Pack::load_default`]); eine Kopie in `tools\paneldeck-ls\` (Vorabpakete von 3.5.0) gilt nur, wenn
//! neben der .exe keine liegt.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Name des Ordners neben der .exe.
pub const PACK_DIR: &str = "langpack";

/// Wird das Paket gerade ersetzt (Selbst-Update, #368/W1)? Solange starten keine Sprachserver (`Servers::ensure`).
static SWAPPING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn swapping() -> bool {
    SWAPPING.load(std::sync::atomic::Ordering::SeqCst) > 0
}

/// Startsperre für Sprachserver, solange der Wert lebt (wird beim Fallenlassen aufgehoben, auch nach einem Fehler).
pub struct SwapGuard(());

impl SwapGuard {
    #[allow(clippy::new_without_default)]
    pub fn new() -> SwapGuard {
        SWAPPING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        SwapGuard(())
    }
}

impl Drop for SwapGuard {
    fn drop(&mut self) {
        SWAPPING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}
/// Höchstens so viele Werkzeuge bzw. Bytes je `tool.json`.
const MAX_TOOLS: usize = 500;
const MAX_TOOL_JSON: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Server,
    Formatter,
    Linter,
    Runtime,
}

impl Kind {
    pub fn id(self) -> &'static str {
        match self {
            Kind::Server => "server",
            Kind::Formatter => "formatter",
            Kind::Linter => "linter",
            Kind::Runtime => "runtime",
        }
    }
    fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "server" => Kind::Server,
            "formatter" => Kind::Formatter,
            "linter" => Kind::Linter,
            "runtime" => Kind::Runtime,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runtime {
    None,
    Node,
    Php,
}

/// Ein Werkzeug des Pakets.
#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub dir: PathBuf,
    pub name: String,
    pub version: String,
    pub license: String,
    pub source_url: String,
    pub kind: Kind,
    pub languages: Vec<String>,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub runtime: Runtime,
    pub version_args: Vec<String>,
    pub sha256: Option<String>,
    /// Liegt im Programmordner (Grundpaket, `paneldeck-ls`), nicht im Sprachpaket.
    pub bundled: bool,
    /// Gemeinsamer Ordner `langpack\shared\<name>` (#420): mehrere Werkzeuge teilen eine installierte Kopie (z. B. die drei
    /// Server aus `vscode-langservers-extracted`); `command` ist dann relativ zu diesem Ordner statt zum Werkzeug-Ordner.
    pub shared: Option<PathBuf>,
}

impl Tool {
    /// Absoluter Pfad der Hauptdatei.
    pub fn main_file(&self) -> PathBuf {
        self.shared.as_deref().unwrap_or(&self.dir).join(&self.command)
    }

    pub fn for_language(&self, lang: &str) -> bool {
        self.languages.iter().any(|l| l == lang)
    }
}

/// Format von `pack.json`, das diese Version versteht (`tools/langpack.py` `PACK_FORMAT`).
pub const PACK_FORMAT: u32 = 1;
/// `paneldeck-ls` im Programmordner (Grundpaket, alle Release-Dateien unter Windows).
pub const LS_EXE: &str = if cfg!(windows) { "paneldeck-ls.exe" } else { "paneldeck-ls" };
/// Sprachen von `paneldeck-ls` (wie `servers::known`).
pub const LS_LANGUAGES: [&str; 7] = ["batch", "ini", "makefile", "innosetup", "vb", "autoit", "pascal"];

/// Inhalt von `pack.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub format: u32,
    /// Eigene Kennung des Pakets (ab 3.5.0 unabhängig von der Paneldeck-Version; Vorabpakete hatten hier die Programmversion).
    pub version: String,
    /// Größe ausgepackt (Bytes), vom Bau-Skript gemessen.
    pub size_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Pack {
    pub dir: PathBuf,
    /// `langpack\tools` gibt es.
    pub present: bool,
    pub manifest: Option<Manifest>,
    pub tools: Vec<Tool>,
    /// Unlesbare bzw. abgelehnte `tool.json` (Ordnername, Grund) – für die Einstellungen.
    pub problems: Vec<(String, String)>,
    /// Inhalt von `LICENSES.txt` (für *Info → Lizenzen*, höchstens 16 MB).
    pub licenses: Option<String>,
}

/// `langpack` neben der laufenden .exe.
pub fn default_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join(PACK_DIR))).unwrap_or_else(|| PathBuf::from(PACK_DIR))
}

/// Relativer Pfad ohne `..`, ohne Laufwerk/Wurzel, ohne `:` (keine Datenströme) und ohne Steuerzeichen.
/// `/` und `\` gelten auf allen Plattformen als Trenner: ein Paket ist plattformübergreifend, und `..\x` darf auch
/// unter Linux/macOS (wo `\` sonst ein gewöhnliches Zeichen im Dateinamen ist) nicht durchrutschen.
pub fn safe_relative(p: &str) -> Option<PathBuf> {
    if p.is_empty() || p.contains(':') || p.chars().any(|c| c.is_control()) || p.starts_with(['/', '\\']) {
        return None;
    }
    let parts: Vec<&str> = p.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if parts.is_empty() || parts.contains(&"..") {
        return None;
    }
    let pb: PathBuf = parts.iter().collect();
    pb.components().all(|c| matches!(c, Component::Normal(_))).then_some(pb)
}

fn safe_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) && !n.starts_with('.')
}

fn parse_json(b: &[u8]) -> Option<Value> {
    serde_json::from_str(crate::state::strip_bom(std::str::from_utf8(b).ok()?)).ok()
}

fn strings(v: &Value, max: usize) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_str).take(max).map(|s| s.chars().take(1000).collect()).collect()).unwrap_or_default()
}

/// Eine `tool.json` lesen und prüfen.
pub fn parse_tool(dir: &Path, v: &Value) -> Result<Tool, String> {
    if v["format"].as_u64() != Some(1) {
        return Err("format must be 1".into());
    }
    let name = v["name"].as_str().filter(|n| safe_name(n)).ok_or("bad name")?.to_string();
    let kind = v["kind"].as_str().and_then(Kind::parse).ok_or("bad kind")?;
    let command = v["command"].as_str().and_then(safe_relative).ok_or("command must be a relative path inside the tool folder")?;
    let runtime = match v["runtime"].as_str().unwrap_or("none") {
        "none" => Runtime::None,
        "node" => Runtime::Node,
        "php" => Runtime::Php,
        _ => return Err("bad runtime".into()),
    };
    // `shared`: Name eines Ordners unter `langpack\shared\` (Paketwurzel = zwei Ebenen über dem Werkzeug-Ordner)
    let shared = match v["shared"].as_str() {
        None => None,
        Some(n) if safe_name(n) => Some(dir.parent().and_then(Path::parent).ok_or("shared folder not found")?.join("shared").join(n)),
        Some(_) => return Err("bad shared folder name".into()),
    };
    let sha256 = v["sha256"].as_str().map(|s| s.to_ascii_lowercase()).filter(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()));
    Ok(Tool {
        dir: dir.to_path_buf(),
        name,
        version: v["version"].as_str().unwrap_or("").chars().take(64).collect(),
        license: v["license"].as_str().unwrap_or("").chars().take(200).collect(),
        source_url: v["source_url"].as_str().unwrap_or("").chars().take(500).collect(),
        kind,
        languages: strings(&v["languages"], 64),
        command,
        args: strings(&v["args"], 50),
        runtime,
        version_args: strings(&v["version_args"], 10),
        sha256,
        bundled: false,
        shared,
    })
}

impl Pack {
    /// Paket aus einem Ordner laden (Plattenzugriffe: nur im Hilfsthread aufrufen).
    pub fn load(dir: &Path) -> Pack {
        let mut p = Pack { dir: dir.to_path_buf(), ..Pack::default() };
        let tools_dir = dir.join("tools");
        let Ok(rd) = std::fs::read_dir(&tools_dir) else { return p };
        p.present = true;
        p.licenses = std::fs::metadata(dir.join("LICENSES.txt")).ok().filter(|m| m.len() <= 16 * 1024 * 1024).and_then(|_| std::fs::read(dir.join("LICENSES.txt")).ok()).map(|b| String::from_utf8_lossy(&b).to_string());
        if let Ok(b) = std::fs::read(dir.join("pack.json"))
            && let Some(v) = parse_json(&b)
        {
            p.manifest = Some(Manifest { format: v["format"].as_u64().unwrap_or(0) as u32, version: v["version"].as_str().unwrap_or("").to_string(), size_bytes: v["size_bytes"].as_u64() });
        }
        let mut dirs: Vec<PathBuf> = rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
        dirs.sort();
        for d in dirs.into_iter().take(MAX_TOOLS) {
            let folder = d.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let f = d.join("tool.json");
            let r = std::fs::metadata(&f)
                .map_err(|e| e.to_string())
                .and_then(|m| if m.len() > MAX_TOOL_JSON { Err("tool.json too large".to_string()) } else { std::fs::read(&f).map_err(|e| e.to_string()) })
                .and_then(|b| parse_json(&b).ok_or_else(|| "invalid JSON".to_string()))
                .and_then(|v| parse_tool(&d, &v));
            match r {
                Ok(t) if t.name == folder => p.tools.push(t),
                Ok(t) => p.problems.push((folder, format!("name \"{}\" differs from the folder", t.name))),
                Err(e) => p.problems.push((folder, e)),
            }
        }
        p
    }

    pub fn tool(&self, name: &str) -> Option<&Tool> {
        self.tools.iter().find(|t| t.name == name)
    }

    /// Server des Pakets für eine Sprache.
    pub fn servers_for<'a>(&'a self, lang: &'a str) -> impl Iterator<Item = &'a Tool> + 'a {
        self.tools.iter().filter(move |t| t.kind == Kind::Server && t.for_language(lang))
    }

    /// Paket in einem Format, das diese Version nicht kennt (oder ohne `pack.json`)? Dann Warnung in den Einstellungen;
    /// `Some(0)` = kein bzw. unlesbares `pack.json`. Die Paketkennung (`version`) spielt dafür keine Rolle (W4).
    pub fn format_mismatch(&self) -> Option<u32> {
        if !self.present {
            return None;
        }
        match &self.manifest {
            None => Some(0),
            Some(m) if m.format != PACK_FORMAT => Some(m.format),
            _ => None,
        }
    }

    /// Paket neben der laufenden .exe samt `paneldeck-ls` aus dem Programmordner (Plattenzugriffe: nur im Hilfsthread).
    pub fn load_default() -> Pack {
        let dir = default_dir();
        let mut p = Pack::load(&dir);
        if let Some(exe_dir) = dir.parent() {
            p.add_bundled_ls(exe_dir);
        }
        p
    }

    /// `paneldeck-ls` aus `exe_dir` (Grundpaket) einsetzen, falls die Datei dort liegt: ersetzt einen Eintrag aus dem Paket
    /// (Vorabpakete von 3.5.0 brachten ihn mit); fehlt sie, bleibt der Eintrag aus dem Paket (Rückfall). Ein Eintrag ohne
    /// `args` bekommt dabei die eingebauten (`${language}`): ohne Unterbefehl endet `paneldeck-ls` sofort.
    pub fn add_bundled_ls(&mut self, exe_dir: &Path) {
        let name = super::servers::PANELDECK_LS;
        if !exe_dir.join(LS_EXE).is_file() {
            for t in self.tools.iter_mut().filter(|t| t.name == name && t.kind == Kind::Server && t.args.is_empty()) {
                t.args = vec!["${language}".into()];
            }
            return;
        }
        self.tools.retain(|t| t.name != name);
        let t = Tool {
            dir: exe_dir.to_path_buf(),
            name: name.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            license: "MIT".into(),
            source_url: "https://github.com/zibbozz/paneldeck".into(),
            kind: Kind::Server,
            languages: LS_LANGUAGES.iter().map(|s| s.to_string()).collect(),
            command: PathBuf::from(LS_EXE),
            args: vec!["${language}".into()],
            runtime: Runtime::None,
            version_args: vec!["--version".into()],
            sha256: None,
            bundled: true,
            shared: None,
        };
        let pos = self.tools.partition_point(|x| x.name.as_str() < name);
        self.tools.insert(pos, t);
    }

    /// Programm einer Laufzeit (`tools\node\node.exe`, `tools\php\php.exe`), falls im Paket.
    pub fn runtime_program(&self, rt: Runtime, tool_paths: &BTreeMap<String, PathBuf>) -> Option<PathBuf> {
        let name = match rt {
            Runtime::None => return None,
            Runtime::Node => "node",
            Runtime::Php => "php",
        };
        if let Some(p) = tool_paths.get(name) {
            return Some(p.clone());
        }
        self.tools.iter().find(|t| t.name == name && t.kind == Kind::Runtime).map(Tool::main_file)
    }

    /// Start eines Werkzeugs: über die Laufzeit (`node.exe <skript> …`) bzw. direkt; `own` = eigener Pfad je Werkzeug
    /// (ersetzt die Hauptdatei). `None`, wenn die Laufzeit fehlt.
    pub fn command(&self, t: &Tool, lang: &str, own: Option<&Path>, tool_paths: &BTreeMap<String, PathBuf>) -> Option<(PathBuf, Vec<String>)> {
        let main = own.map(Path::to_path_buf).unwrap_or_else(|| t.main_file());
        let args: Vec<String> = t.args.iter().map(|a| a.replace("${language}", lang)).collect();
        match t.runtime {
            Runtime::None => Some((main, args)),
            rt => {
                let prog = self.runtime_program(rt, tool_paths)?;
                let mut v = Vec::new();
                if rt == Runtime::Php {
                    v.extend(php_runtime_args(&prog));
                }
                v.push(main.to_string_lossy().to_string());
                v.extend(args);
                Some((prog, v))
            }
        }
    }
}

/// Anfang der PHP-Befehlszeile (#445): `php.ini` des Pakets (`-c`), sonst `-n` (keine ini aus dem System) – dann mit
/// Erweiterungsordner `ext` neben `php.exe` und der Erweiterung `mbstring`, die phpactor braucht (die PHP-Runtime
/// von php.net bringt keine `php.ini` mit; ohne `-d extension=…` wäre mbstring nie geladen).
pub fn php_runtime_args(php: &Path) -> Vec<String> {
    let dir = php.parent().unwrap_or_else(|| Path::new("."));
    let ini = dir.join("php.ini");
    if ini.is_file() {
        return vec!["-c".into(), ini.to_string_lossy().to_string()];
    }
    let mut v = vec!["-n".to_string()];
    let ext = dir.join("ext");
    if ext.join("php_mbstring.dll").is_file() {
        v.push("-d".into());
        v.push(format!("extension_dir={}", ext.to_string_lossy()));
        v.push("-d".into());
        v.push("extension=mbstring".into());
    }
    v
}

/// Prüfsumme der Hauptdatei gegen `sha256` der `tool.json` (im Hilfsthread).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Integrity {
    /// Kein `sha256` angegeben.
    Unknown,
    Ok,
    /// Andere Prüfsumme: Warnung „geändert“, das Werkzeug läuft trotzdem.
    Modified,
    Missing,
}

pub fn verify(t: &Tool) -> Integrity {
    let Some(want) = &t.sha256 else { return Integrity::Unknown };
    match sha256_file(&t.main_file()) {
        None => Integrity::Missing,
        Some(h) if &h == want => Integrity::Ok,
        Some(_) => Integrity::Modified,
    }
}

pub fn sha256_file(p: &Path) -> Option<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = crate::app::update::sha256::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(h.finish().iter().map(|b| format!("{b:02x}")).collect())
}

/// *Version prüfen*: Programm mit `version_args` starten (ohne Fenster, Zeitgrenze 10 s), erste Zeile der Ausgabe.
pub fn check_version(program: &Path, args: &[String]) -> Result<String, String> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    // nie aus dem aktuellen Ordner (Projekt) starten
    cmd.current_dir(std::env::temp_dir());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > Duration::from_secs(10) => {
                let _ = child.kill();
                return Err("timeout".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    text.lines().map(str::trim).find(|l| !l.is_empty()).map(|l| l.chars().take(200).collect()).ok_or_else(|| "no output".into())
}

/// Einstellungen des Pakets (`settings.json` → `editor.smart.langpack`, optional, nur additiv): eigener Pfad je
/// Werkzeug, eingeschaltete Formatierer/Linter (Standard: keiner), Stilprüfungen von `paneldeck-ls` (Standard aus).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackSettings {
    pub tool_paths: BTreeMap<String, PathBuf>,
    pub enabled: BTreeSet<String>,
    pub style: bool,
}

impl PackSettings {
    pub fn from_value(v: Option<&Value>) -> PackSettings {
        let Some(o) = v.and_then(Value::as_object) else { return PackSettings::default() };
        PackSettings {
            tool_paths: o
                .get("tool_paths")
                .and_then(Value::as_object)
                .map(|m| m.iter().filter(|(k, _)| safe_name(k)).filter_map(|(k, v)| Some((k.clone(), PathBuf::from(v.as_str()?)))).filter(|(_, p)| p.is_absolute()).take(200).collect())
                .unwrap_or_default(),
            enabled: o.get("enabled").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter(|s| safe_name(s)).map(str::to_string).take(200).collect()).unwrap_or_default(),
            style: o.get("style").and_then(Value::as_bool) == Some(true),
        }
    }

    pub fn to_value(&self) -> Value {
        json!({
            "tool_paths": self.tool_paths.iter().map(|(k, v)| (k.clone(), Value::String(v.to_string_lossy().to_string()))).collect::<serde_json::Map<_, _>>(),
            "enabled": self.enabled.iter().collect::<Vec<_>>(),
            "style": self.style,
        })
    }
}

/// `initializationOptions` für `paneldeck-ls` (vom App-Durchlauf gesetzt, von `Servers::ensure` beim Start gelesen –
/// so bleibt die Schnittstelle von `ensure` unverändert).
static LS_OPTIONS: Mutex<Option<Value>> = Mutex::new(None);

pub fn set_ls_options(v: Value) {
    if let Ok(mut g) = LS_OPTIONS.lock()
        && g.as_ref() != Some(&v)
    {
        *g = Some(v);
    }
}

pub fn ls_options() -> Option<Value> {
    LS_OPTIONS.lock().ok().and_then(|g| g.clone())
}

/// `initializationOptions` für `paneldeck-ls` aus den Einstellungen und dem Paket: Sprache der Texte (`de`/`en`),
/// Stilprüfungen (Standard aus) und die eingeschalteten Werkzeuge des Adapters (Standard: keine).
pub fn ls_init(settings: &super::SmartSettings, pack: Option<&Pack>, lang: &str, own: &[super::langtools::OwnTool], system: &BTreeMap<String, PathBuf>) -> Value {
    let (tools, langs) = super::langtools::adapter_tools(&settings.langpack, pack, own, system);
    super::langtools::set_adapter_languages(langs);
    json!({"lang": lang, "style": settings.langpack.style, "typing_pause_ms": settings.typing_pause_ms, "tools": tools})
}

/// Hinweis für Werkzeuge, die eine installierte Laufzeit brauchen (nicht im Paket): `winget`-Befehl zum Kopieren.
pub fn toolchain_hint(server: &str) -> Option<(&'static str, &'static str)> {
    Some(match server {
        "jdtls" | "kotlin-language-server" => ("Java (JDK 21)", "winget install Microsoft.OpenJDK.21"),
        "csharp-ls" => (".NET SDK", "winget install Microsoft.DotNet.SDK.8"),
        "gopls" => ("Go", "winget install GoLang.Go"),
        "ruby-lsp" => ("Ruby", "winget install RubyInstallerTeam.RubyWithDevKit.3.3"),
        "perlnavigator" => ("Perl", "winget install StrawberryPerl.StrawberryPerl"),
        "pasls" => ("Free Pascal / Lazarus", "winget install Lazarus.Lazarus"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, v: Value) {
        std::fs::create_dir_all(dir.join("tools").join(name)).unwrap();
        std::fs::write(dir.join("tools").join(name).join("tool.json"), serde_json::to_vec(&v).unwrap()).unwrap();
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pd-langpack-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn php_command_line_loads_mbstring_without_ini() {
        // #445: ohne php.ini: -n, aber Erweiterungsordner und mbstring (wenn die DLL im Paket liegt)
        let d = std::env::temp_dir().join(format!("pd-php-args-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("ext")).unwrap();
        let php = d.join("php.exe");
        assert_eq!(php_runtime_args(&php), vec!["-n"], "ohne DLL nur -n");
        std::fs::write(d.join("ext").join("php_mbstring.dll"), b"x").unwrap();
        let a = php_runtime_args(&php);
        assert_eq!(a[0], "-n");
        assert!(a.contains(&"extension=mbstring".to_string()));
        assert!(a.iter().any(|x| x.starts_with("extension_dir=") && x.ends_with("ext")));
        // mit php.ini des Pakets: nur -c
        std::fs::write(d.join("php.ini"), b"").unwrap();
        let a = php_runtime_args(&php);
        assert_eq!(a[0], "-c");
        assert_eq!(a.len(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn shared_folder_serves_the_main_file_of_several_tools() {
        // #420: drei Server teilen eine installierte Kopie unter shared/<name>; jeder Eintrag zeigt nur auf sein Skript
        let d = tmp("shared");
        std::fs::write(d.join("pack.json"), br#"{"format":1,"version":"0.0.1"}"#).unwrap();
        let bin = d.join("shared").join("vsc").join("node_modules").join("vsc").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("css"), b"css").unwrap();
        std::fs::write(bin.join("json"), b"json").unwrap();
        let cmd = |n: &str| json!({"format": 1, "name": n, "kind": "server", "languages": [n], "command": format!("node_modules/vsc/bin/{}", &n[4..]), "args": ["--stdio"], "runtime": "node", "shared": "vsc", "sha256": "00".repeat(32)});
        write(&d, "vsc-css", cmd("vsc-css"));
        write(&d, "vsc-json", cmd("vsc-json"));
        write(&d, "bad", json!({"format": 1, "name": "bad", "kind": "server", "command": "x", "shared": "..", "sha256": "00".repeat(32)}));
        write(&d, "bad2", json!({"format": 1, "name": "bad2", "kind": "server", "command": "x", "shared": "a/b"}));
        write(&d, "node", json!({"format": 1, "name": "node", "kind": "runtime", "command": "node.exe"}));
        let p = Pack::load(&d);
        assert_eq!(p.problems.len(), 2, "{:?}", p.problems);
        let css = p.tool("vsc-css").unwrap();
        assert_eq!(css.main_file(), bin.join("css"));
        assert_eq!(p.tool("vsc-json").unwrap().main_file(), bin.join("json"));
        assert_eq!(css.dir, d.join("tools").join("vsc-css"));
        // Prüfsumme gilt der gemeinsamen Datei (hier: andere -> geändert), eine fehlende Datei ist „fehlt"
        assert_eq!(verify(css), Integrity::Modified);
        std::fs::remove_file(bin.join("css")).unwrap();
        assert_eq!(verify(css), Integrity::Missing);
        let (prog, args) = p.command(css, "vsc-css", None, &BTreeMap::new()).unwrap();
        assert_eq!(prog, d.join("tools").join("node").join("node.exe"));
        assert_eq!(args, vec![bin.join("css").to_string_lossy().to_string(), "--stdio".to_string()]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn loads_tools_and_rejects_unsafe_entries() {
        let d = tmp("load");
        std::fs::write(d.join("pack.json"), br#"{"format":1,"version":"0.0.1","size_bytes":123}"#).unwrap();
        write(&d, "paneldeck-ls", json!({"format": 1, "name": "paneldeck-ls", "version": "3.5.0", "license": "MIT", "source_url": "https://github.com/zibbozz/paneldeck", "kind": "server", "languages": ["batch", "ini"], "command": "paneldeck-ls.exe", "args": ["${language}"], "runtime": "none", "version_args": ["--version"], "sha256": "00".repeat(32)}));
        write(&d, "node", json!({"format": 1, "name": "node", "kind": "runtime", "command": "node.exe"}));
        write(&d, "prettier", json!({"format": 1, "name": "prettier", "kind": "formatter", "languages": ["typescript"], "command": "node_modules/prettier/bin/prettier.cjs", "runtime": "node"}));
        write(&d, "evil", json!({"format": 1, "name": "evil", "kind": "server", "command": "..\\..\\cmd.exe"}));
        write(&d, "abs", json!({"format": 1, "name": "abs", "kind": "server", "command": "C:\\Windows\\System32\\cmd.exe"}));
        write(&d, "ads", json!({"format": 1, "name": "ads", "kind": "server", "command": "x.exe:stream"}));
        write(&d, "other", json!({"format": 1, "name": "fremd", "kind": "server", "command": "x.exe"}));
        write(&d, "v2", json!({"format": 2, "name": "v2", "kind": "server", "command": "x.exe"}));
        std::fs::create_dir_all(d.join("tools").join("broken")).unwrap();
        std::fs::write(d.join("tools").join("broken").join("tool.json"), b"{nope").unwrap();
        let p = Pack::load(&d);
        assert!(p.present);
        assert_eq!(p.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["node", "paneldeck-ls", "prettier"]);
        assert_eq!(p.problems.len(), 6, "{:?}", p.problems);
        assert_eq!(p.manifest.as_ref().unwrap().size_bytes, Some(123));
        // nur das Format zählt, nicht die Paketkennung (früher: Programmversion)
        assert_eq!(p.format_mismatch(), None);
        assert_eq!(p.manifest.as_ref().unwrap().version, "0.0.1");
        assert!(!p.tool("paneldeck-ls").unwrap().bundled);
        let ls = p.tool("paneldeck-ls").unwrap();
        assert_eq!(p.servers_for("ini").count(), 1);
        let (prog, args) = p.command(ls, "ini", None, &BTreeMap::new()).unwrap();
        assert_eq!(prog, d.join("tools").join("paneldeck-ls").join("paneldeck-ls.exe"));
        assert_eq!(args, vec!["ini"]);
        // Laufzeit Node: node.exe <skript>
        let pr = p.tool("prettier").unwrap();
        let (prog, args) = p.command(pr, "typescript", None, &BTreeMap::new()).unwrap();
        assert_eq!(prog, d.join("tools").join("node").join("node.exe"));
        assert!(args[0].ends_with("prettier.cjs"));
        // eigener Pfad je Werkzeug ersetzt die Laufzeit bzw. Hauptdatei
        let own: BTreeMap<String, PathBuf> = [("node".to_string(), PathBuf::from(r"C:\n\node.exe"))].into();
        assert_eq!(p.command(pr, "x", None, &own).unwrap().0, PathBuf::from(r"C:\n\node.exe"));
        // geänderte Datei: Warnung, kein Ausschluss
        std::fs::write(ls.main_file(), b"x").unwrap();
        assert_eq!(verify(ls), Integrity::Modified);
        assert_eq!(verify(pr), Integrity::Unknown);
        let mut ls2 = ls.clone();
        ls2.sha256 = sha256_file(&ls.main_file());
        assert_eq!(verify(&ls2), Integrity::Ok);
        let _ = std::fs::remove_dir_all(&d);
        assert!(!Pack::load(&d).present);
    }

    #[test]
    fn settings_round_trip_and_defaults_off() {
        let d = PackSettings::default();
        assert!(d.enabled.is_empty() && !d.style, "Linter/Formatierer und Stilprüfungen standardmäßig aus");
        // Eigene Pfade müssen auf der jeweiligen Plattform absolut sein (`C:\…` ist es unter Linux/macOS nicht).
        let (abs, abs2) = if cfg!(windows) { (r"C:\n\node.exe", r"C:\y") } else { ("/n/node", "/y") };
        let v = json!({"tool_paths": {"node": abs, "rel": "x.exe", "../x": abs2}, "enabled": ["prettier", "a/b"], "style": true});
        let s = PackSettings::from_value(Some(&v));
        assert_eq!(s.tool_paths.len(), 1);
        assert_eq!(s.tool_paths["node"], PathBuf::from(abs));
        assert_eq!(s.enabled.iter().collect::<Vec<_>>(), vec!["prettier"]);
        assert_eq!(PackSettings::from_value(Some(&s.to_value())), s);
    }

    #[test]
    fn format_not_app_version_decides_the_warning() {
        let d = tmp("fmt");
        std::fs::create_dir_all(d.join("tools")).unwrap();
        let load = |pj: &[u8]| {
            std::fs::write(d.join("pack.json"), pj).unwrap();
            Pack::load(&d)
        };
        assert_eq!(load(br#"{"format":1,"version":"lp-0123456789abcdef"}"#).format_mismatch(), None);
        assert_eq!(load(br#"{"format":1,"version":"3.5.0"}"#).format_mismatch(), None, "Vorabpaket mit Programmversion: keine Warnung");
        assert_eq!(load(br#"{"format":2,"version":"lp-x"}"#).format_mismatch(), Some(2));
        assert_eq!(load(b"{kaputt").format_mismatch(), Some(0));
        std::fs::remove_file(d.join("pack.json")).unwrap();
        assert_eq!(Pack::load(&d).format_mismatch(), Some(0));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(Pack::load(&d).format_mismatch(), None, "kein Paket: keine Warnung");
    }

    #[test]
    fn bundled_ls_beside_the_exe_wins_over_the_pack() {
        let exe_dir = tmp("bundled");
        let pack_dir = exe_dir.join(PACK_DIR);
        write(&pack_dir, "paneldeck-ls", json!({"format": 1, "name": "paneldeck-ls", "version": "3.5.0", "kind": "server", "languages": ["batch"], "command": LS_EXE, "args": ["${language}"]}));
        write(&pack_dir, "node", json!({"format": 1, "name": "node", "kind": "runtime", "command": "node.exe"}));
        write(&pack_dir, "zz", json!({"format": 1, "name": "zz", "kind": "server", "languages": ["zz"], "command": "zz.exe"}));
        // ohne Datei neben der .exe: Rückfall auf das Paket (3.5-Vorabpakete)
        let mut p = Pack::load(&pack_dir);
        p.add_bundled_ls(&exe_dir);
        let ls = p.tool("paneldeck-ls").unwrap();
        assert!(!ls.bundled);
        assert_eq!(ls.main_file(), pack_dir.join("tools").join("paneldeck-ls").join(LS_EXE));
        // Rückfall mit `args: []` (Klicktest 3.5.0, Schein-tool.json): die eingebauten Argumente, sonst endet der Server sofort
        write(&pack_dir, "paneldeck-ls", json!({"format": 1, "name": "paneldeck-ls", "version": "3.5.0", "kind": "server", "languages": ["batch"], "command": LS_EXE, "args": []}));
        let mut p = Pack::load(&pack_dir);
        p.add_bundled_ls(&exe_dir);
        let ls = p.tool("paneldeck-ls").unwrap();
        assert_eq!(p.command(ls, "batch", None, &BTreeMap::new()).unwrap().1, vec!["batch".to_string()]);
        write(&pack_dir, "paneldeck-ls", json!({"format": 1, "name": "paneldeck-ls", "version": "3.5.0", "kind": "server", "languages": ["batch"], "command": LS_EXE, "args": ["${language}"]}));
        // mit Datei neben der .exe: die geht vor, genau ein Eintrag, Reihenfolge nach Namen bleibt
        std::fs::write(exe_dir.join(LS_EXE), b"MZ").unwrap();
        let mut p = Pack::load(&pack_dir);
        p.add_bundled_ls(&exe_dir);
        assert_eq!(p.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["node", "paneldeck-ls", "zz"]);
        let ls = p.tool("paneldeck-ls").unwrap();
        assert!(ls.bundled);
        assert_eq!(ls.main_file(), exe_dir.join(LS_EXE));
        assert_eq!(ls.languages, LS_LANGUAGES.map(String::from).to_vec());
        assert_eq!(p.servers_for("pascal").count(), 1);
        let (prog, args) = p.command(ls, "ini", None, &BTreeMap::new()).unwrap();
        assert_eq!((prog, args), (exe_dir.join(LS_EXE), vec!["ini".to_string()]));
        // ohne Sprachpaket: paneldeck-ls trotzdem da (Grundpaket), das Paket gilt weiter als nicht installiert
        std::fs::remove_dir_all(&pack_dir).unwrap();
        let mut p = Pack::load(&pack_dir);
        p.add_bundled_ls(&exe_dir);
        assert!(!p.present);
        assert!(p.tool("paneldeck-ls").is_some_and(|t| t.bundled));
        let _ = std::fs::remove_dir_all(&exe_dir);
    }

    #[test]
    fn safe_relative_paths() {
        assert!(safe_relative("bin/x.exe").is_some());
        // beide Trenner auf allen Plattformen
        assert_eq!(safe_relative(r"bin\x.exe"), Some(PathBuf::from("bin").join("x.exe")));
        assert_eq!(safe_relative("node_modules/a/b.cjs"), Some(PathBuf::from("node_modules").join("a").join("b.cjs")));
        for bad in ["", "..\\x", "a/../../x", "a\\..\\..\\x", "..", "/x", "\\x", "\\\\srv\\x", "./x", ".\\x", "C:x", "a:b", "a\u{1}", "/", "\\"] {
            assert!(safe_relative(bad).is_none(), "{bad}");
        }
    }
}
