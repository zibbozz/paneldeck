//! Smart-Modus des Editors (#367, 3.3.0): Language-Server-Client mit Vervollständigen und Diagnosen, Server aus dem
//! PATH oder einem eigenen Pfad je Sprache, Projektwurzel, Grenzen, Absturz-Behandlung und vertrauenswürdige Ordner.
//! Kein egui – die Oberfläche (`app::editor_ui::smart`) fragt [`Servers::tick`] je Bild ab.
//!
//! Aufbau: [`proto`] (Rahmen, JSON-RPC, die nötigen LSP-Typen), [`client`] (ein Server: Prozess, Fäden, Dokumente),
//! [`servers`] (eingebaute Liste, PATH-Suche), [`project`] (Server des Projekts in vertrauenswürdigen Ordnern, ab
//! 3.5.0), [`trust`] (`trust.json`), [`features`] (Anfragen und Ergebnisse ab
//! 3.5.0), [`edit`] (Bearbeitungen des Servers prüfen und im Puffer anwenden), [`formatting`] (wer formatiert, Warten
//! mit Frist), hier die Einstellungen
//! ([`SmartSettings`], `settings.json` → `editor.smart`) und die Verwaltung aller Server ([`Servers`]).
//!
//! 3.5.0 (#397), erst die Protokoll-Schicht: Hover, Signaturhilfe, Gehe zu Definition/Deklaration/Typ/Implementierung,
//! Verweise, Umbenennen, Code-Aktionen, Formatieren über den Server, Gliederung. Oberfläche: Navigation, Hover,
//! Signaturhilfe, Umbenennen, Quick-Fixes, Formatieren (`app::editor_ui::smart_nav`/`smart_info`/`smart_edit`).
//! MCP `get_diagnostics`/`fix_all` und `format_file` über den Server: [`fixall`] (Auswahl), Ausführung in
//! `app::editor_ui::smart_agent`. Weiterhin nicht: Befehle des Servers ausführen.

pub mod client;
pub mod edit;
pub mod features;
pub mod fixall;
pub mod formatting;
pub mod langpack;
pub mod langtools;
pub mod project;
pub mod proto;
pub mod servers;
pub mod trust;
pub mod view_features;
#[cfg(test)]
mod probe;

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Grenzen und Schalter (`settings.json` → `editor.smart`, öffentliches Datenformat ab 3.3.0, nur additiv; alle
/// Felder optional, unlesbare Werte = Standard).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartSettings {
    /// Höchstzahl gleichzeitig laufender Server (der am längsten unbenutzte endet), Standard 6.
    pub max_servers: u32,
    /// Zeitgrenze einer Vervollständigung (ms), Standard 5000.
    pub completion_timeout_ms: u32,
    /// Diagnosen je Datei, Standard 1000.
    pub max_diagnostics: u32,
    /// Größte Nachricht eines Servers (MB), Standard 64.
    pub max_message_mb: u32,
    /// Smart-Modus nur bis zu dieser Dateigröße (MB), Standard 5; darüber Syntax-Modus mit Hinweis.
    pub max_file_mb: u32,
    /// Vervollständigung öffnet sich von selbst (nach Auslösezeichen und 2 Wortzeichen), Standard an.
    pub auto_complete: bool,
    /// Mitschnitt der Nachrichten im Protokoll (nur im Speicher), Standard aus.
    pub trace: bool,
    /// Hover nach einer Ruhe der Maus (#397), Standard an …
    pub hover: bool,
    /// … nach so vielen ms, Standard 300.
    pub hover_delay_ms: u32,
    /// Größe des Hover-Popups (#427, ab 3.5.1): Breite und Höhe der Fläche in Punkten, vom Nutzer mit der Maus
    /// gezogen. Standard 560 × 320 (= die bisherige Obergrenze, das Popup schrumpft dann wie früher auf den Inhalt).
    pub hover_width: u32,
    pub hover_height: u32,
    /// Signaturhilfe öffnet sich nach den Auslösezeichen des Servers (#397), Standard an.
    pub signature_auto: bool,
    /// Strg+Klick und F12 auf der Deklaration zeigen deren Verwendungen (#429), Standard an; aus = sie springen
    /// wie bisher nur zur Definition.
    pub go_to_usages: bool,
    /// Die Gliederung im linken Bereich folgt dem Cursor (hebt das Symbol hervor und rollt hin, #397), Standard an.
    pub outline_follow: bool,
    /// Ein Server ohne offenes Dokument endet nach so vielen Minuten, Standard 10 (Grenze aus dem Issue).
    pub idle_minutes: u32,
    /// Tipp-Pause, nach der Diagnosen wieder gezeigt werden (ms), Standard 500.
    pub typing_pause_ms: u32,
    /// Nach so vielen Abstürzen …, Standard 3 …
    pub crash_max: u32,
    /// … innerhalb so vieler Minuten ist der Smart-Modus für die Sprache bis zum Neustart aus (Hinweis mit *Erneut
    /// versuchen* und *Protokoll zeigen*), Standard 5.
    pub crash_window_minutes: u32,
    /// Argumente des eigenen Servers je Sprache.
    pub own_args: BTreeMap<String, Vec<String>>,
    /// `initializationOptions` je Sprache (beliebiges JSON, nur über `settings.json`).
    pub init_options: BTreeMap<String, Value>,
    /// Eigener Server je Sprache (absoluter Pfad, ohne Argumente).
    pub own_paths: BTreeMap<String, PathBuf>,
    /// Abgewählte eingebaute Server je Sprache (Kennungen aus [`servers::known`]).
    pub disabled: BTreeMap<String, Vec<String>>,
    /// Glühbirne der Quick-Fixes am Rand (#397), Standard an …
    pub quick_fix_bulb: bool,
    /// … Code-Aktionen nach so vielen ms Ruhe des Cursors, Standard 250.
    pub code_action_delay_ms: u32,
    /// Beim Speichern höchstens so lange auf das Formatieren des Servers warten (ms), Standard 1000; danach wird
    /// unformatiert gespeichert (Hinweis).
    pub format_save_wait_ms: u32,
    /// Vorkommen des Symbols am Cursor hervorheben (`textDocument/documentHighlight`, #434), Standard an.
    pub document_highlight: bool,
    /// Start- und End-Tag gemeinsam umbenennen (`textDocument/linkedEditingRange`, #436), Standard an.
    pub linked_editing: bool,
    /// Der Server formatiert beim Tippen (`textDocument/onTypeFormatting`, #436), Standard aus (greift in den Text ein).
    pub on_type_formatting: bool,
    /// Farbkästchen vor Farbwerten und Farbwähler (`textDocument/documentColor`, #437), Standard an.
    pub color_preview: bool,
    /// Formatierer je Sprache (`auto` = Server, außer JSON/XML; `server`; `builtin`). Fehlt = `auto`.
    pub formatter: BTreeMap<String, formatting::Formatter>,
    /// Sprachpaket (#368): eigener Pfad je Werkzeug, eingeschaltete Formatierer/Linter, Stilprüfungen.
    pub langpack: langpack::PackSettings,
    /// Code-Lens über Symbolen (#438, 3.13.0), Standard aus; nur Verweise/Implementierungen, nie Befehle des Servers.
    pub code_lens: bool,
    /// Inlay-Hinweise (#441, 3.13.0), Standard aus; Unterschalter Typen und Parameternamen (Standard an).
    pub inlay_hints: bool,
    pub inlay_types: bool,
    pub inlay_params: bool,
    /// Farben des Sprachservers (semantische Tokens, #442, 3.13.0), Standard an; Sprachen ohne Serverfarben.
    pub semantic_colors: bool,
    pub semantic_off: Vec<String>,
    /// Emmet (#444, 3.5.1): Tab expandiert eine Abkürzung vor dem Cursor (nur Smart-Modus, nur mit dem Server aus dem
    /// Sprachpaket); Standard aus.
    pub emmet: bool,
}

pub const MAX_SERVERS_RANGE: (u32, u32) = (1, 32);
pub const COMPLETION_TIMEOUT_RANGE: (u32, u32) = (500, 60_000);
pub const MAX_DIAGNOSTICS_RANGE: (u32, u32) = (10, 100_000);
pub const MAX_MESSAGE_MB_RANGE: (u32, u32) = (1, 1024);
pub const MAX_FILE_MB_RANGE: (u32, u32) = (1, 1024);
pub const IDLE_MINUTES_RANGE: (u32, u32) = (1, 1440);
pub const TYPING_PAUSE_RANGE: (u32, u32) = (50, 10_000);
pub const CRASH_MAX_RANGE: (u32, u32) = (1, 100);
pub const CRASH_WINDOW_RANGE: (u32, u32) = (1, 1440);
pub const HOVER_DELAY_RANGE: (u32, u32) = (100, 3000);
pub const HOVER_WIDTH_RANGE: (u32, u32) = (200, 2000);
pub const HOVER_HEIGHT_RANGE: (u32, u32) = (80, 1500);
/// Standardgröße des Hover-Popups (#427).
pub const HOVER_WIDTH_DEFAULT: u32 = 560;
pub const HOVER_HEIGHT_DEFAULT: u32 = 320;
pub const CODE_ACTION_DELAY_RANGE: (u32, u32) = (100, 3000);
pub const FORMAT_SAVE_WAIT_RANGE: (u32, u32) = (100, 10_000);

impl Default for SmartSettings {
    fn default() -> Self {
        SmartSettings {
            max_servers: 6,
            completion_timeout_ms: 5000,
            max_diagnostics: 1000,
            max_message_mb: 64,
            max_file_mb: 5,
            auto_complete: true,
            trace: false,
            hover: true,
            hover_delay_ms: 300,
            hover_width: HOVER_WIDTH_DEFAULT,
            hover_height: HOVER_HEIGHT_DEFAULT,
            signature_auto: true,
            go_to_usages: true,
            outline_follow: true,
            idle_minutes: 10,
            typing_pause_ms: 500,
            crash_max: 3,
            crash_window_minutes: 5,
            own_args: BTreeMap::new(),
            init_options: BTreeMap::new(),
            own_paths: BTreeMap::new(),
            disabled: BTreeMap::new(),
            quick_fix_bulb: true,
            code_action_delay_ms: 250,
            format_save_wait_ms: 1000,
            document_highlight: true,
            linked_editing: true,
            on_type_formatting: false,
            color_preview: true,
            code_lens: false,
            inlay_hints: false,
            inlay_types: true,
            inlay_params: true,
            semantic_colors: true,
            semantic_off: Vec::new(),
            formatter: BTreeMap::new(),
            langpack: langpack::PackSettings::default(),
            emmet: false,
        }
    }
}

impl SmartSettings {
    pub fn from_value(v: Option<&Value>) -> SmartSettings {
        let d = SmartSettings::default();
        let Some(o) = v.and_then(Value::as_object) else { return d };
        let num = |k: &str, def: u32, (lo, hi): (u32, u32)| o.get(k).and_then(Value::as_u64).map(|n| n.clamp(lo as u64, hi as u64) as u32).unwrap_or(def);
        SmartSettings {
            max_servers: num("max_servers", d.max_servers, MAX_SERVERS_RANGE),
            completion_timeout_ms: num("completion_timeout_ms", d.completion_timeout_ms, COMPLETION_TIMEOUT_RANGE),
            max_diagnostics: num("max_diagnostics", d.max_diagnostics, MAX_DIAGNOSTICS_RANGE),
            max_message_mb: num("max_message_mb", d.max_message_mb, MAX_MESSAGE_MB_RANGE),
            max_file_mb: num("max_file_mb", d.max_file_mb, MAX_FILE_MB_RANGE),
            auto_complete: o.get("auto_complete").and_then(Value::as_bool) != Some(false),
            trace: o.get("trace").and_then(Value::as_bool) == Some(true),
            hover: o.get("hover").and_then(Value::as_bool) != Some(false),
            hover_delay_ms: num("hover_delay_ms", d.hover_delay_ms, HOVER_DELAY_RANGE),
            hover_width: num("hover_width", d.hover_width, HOVER_WIDTH_RANGE),
            hover_height: num("hover_height", d.hover_height, HOVER_HEIGHT_RANGE),
            signature_auto: o.get("signature_auto").and_then(Value::as_bool) != Some(false),
            go_to_usages: o.get("go_to_usages").and_then(Value::as_bool) != Some(false),
            outline_follow: o.get("outline_follow").and_then(Value::as_bool) != Some(false),
            idle_minutes: num("idle_minutes", d.idle_minutes, IDLE_MINUTES_RANGE),
            typing_pause_ms: num("typing_pause_ms", d.typing_pause_ms, TYPING_PAUSE_RANGE),
            crash_max: num("crash_max", d.crash_max, CRASH_MAX_RANGE),
            crash_window_minutes: num("crash_window_minutes", d.crash_window_minutes, CRASH_WINDOW_RANGE),
            own_args: o
                .get("own_args")
                .and_then(Value::as_object)
                .map(|m| m.iter().filter_map(|(k, v)| Some((k.chars().take(100).collect::<String>(), v.as_array()?.iter().filter_map(Value::as_str).map(|s| s.chars().take(1000).collect()).take(50).collect()))).take(200).collect())
                .unwrap_or_default(),
            init_options: o.get("init_options").and_then(Value::as_object).map(|m| m.iter().filter(|(_, v)| v.to_string().len() <= 64 * 1024).map(|(k, v)| (k.chars().take(100).collect::<String>(), v.clone())).take(200).collect()).unwrap_or_default(),
            own_paths: o
                .get("own_paths")
                .and_then(Value::as_object)
                .map(|m| m.iter().filter_map(|(k, v)| Some((k.chars().take(100).collect::<String>(), PathBuf::from(v.as_str()?)))).filter(|(_, p)| p.is_absolute()).take(200).collect())
                .unwrap_or_default(),
            disabled: o
                .get("disabled")
                .and_then(Value::as_object)
                .map(|m| m.iter().filter_map(|(k, v)| Some((k.chars().take(100).collect::<String>(), v.as_array()?.iter().filter_map(Value::as_str).map(str::to_string).take(50).collect()))).take(200).collect())
                .unwrap_or_default(),
            quick_fix_bulb: o.get("quick_fix_bulb").and_then(Value::as_bool) != Some(false),
            code_action_delay_ms: num("code_action_delay_ms", d.code_action_delay_ms, CODE_ACTION_DELAY_RANGE),
            format_save_wait_ms: num("format_save_wait_ms", d.format_save_wait_ms, FORMAT_SAVE_WAIT_RANGE),
            document_highlight: o.get("document_highlight").and_then(Value::as_bool) != Some(false),
            linked_editing: o.get("linked_editing").and_then(Value::as_bool) != Some(false),
            on_type_formatting: o.get("on_type_formatting").and_then(Value::as_bool) == Some(true),
            color_preview: o.get("color_preview").and_then(Value::as_bool) != Some(false),
            // `auto` wird nicht gespeichert (fehlt = `auto`); unbekannte Werte fallen weg.
            formatter: o
                .get("formatter")
                .and_then(Value::as_object)
                .map(|m| m.iter().filter_map(|(k, v)| Some((k.chars().take(100).collect::<String>(), formatting::Formatter::from_id(v.as_str()?)?))).filter(|(_, f)| *f != formatting::Formatter::Auto).take(200).collect())
                .unwrap_or_default(),
            langpack: langpack::PackSettings::from_value(o.get("langpack")),
            // 3.13.0: Code-Lens und Inlay-Hinweise nur mit ausdrücklichem `true`; Unterschalter und Serverfarben an,
            // außer ausdrücklich `false`.
            code_lens: o.get("code_lens").and_then(Value::as_bool) == Some(true),
            inlay_hints: o.get("inlay_hints").and_then(Value::as_bool) == Some(true),
            inlay_types: o.get("inlay_types").and_then(Value::as_bool) != Some(false),
            inlay_params: o.get("inlay_params").and_then(Value::as_bool) != Some(false),
            semantic_colors: o.get("semantic_colors").and_then(Value::as_bool) != Some(false),
            semantic_off: o.get("semantic_off").and_then(Value::as_array).map(|a| {
                let mut v: Vec<String> = a.iter().filter_map(Value::as_str).map(|l| l.trim().chars().take(100).collect::<String>()).filter(|l| !l.is_empty()).take(200).collect();
                v.sort();
                v.dedup();
                v
            }).unwrap_or_default(),
            // nur ein ausdrückliches `true` schaltet Emmet ein
            emmet: o.get("emmet").and_then(Value::as_bool) == Some(true),
        }
    }

    pub fn to_value(&self) -> Value {
        json!({
            "max_servers": self.max_servers,
            "completion_timeout_ms": self.completion_timeout_ms,
            "max_diagnostics": self.max_diagnostics,
            "max_message_mb": self.max_message_mb,
            "max_file_mb": self.max_file_mb,
            "auto_complete": self.auto_complete,
            "trace": self.trace,
            "hover": self.hover,
            "hover_delay_ms": self.hover_delay_ms,
            "hover_width": self.hover_width,
            "hover_height": self.hover_height,
            "signature_auto": self.signature_auto,
            "go_to_usages": self.go_to_usages,
            "outline_follow": self.outline_follow,
            "idle_minutes": self.idle_minutes,
            "typing_pause_ms": self.typing_pause_ms,
            "crash_max": self.crash_max,
            "crash_window_minutes": self.crash_window_minutes,
            "own_args": self.own_args.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<serde_json::Map<_, _>>(),
            "init_options": self.init_options.iter().map(|(k, v)| (k.clone(), v.clone())).collect::<serde_json::Map<_, _>>(),
            "own_paths": self.own_paths.iter().map(|(k, v)| (k.clone(), Value::String(v.to_string_lossy().to_string()))).collect::<serde_json::Map<_, _>>(),
            "disabled": self.disabled.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<serde_json::Map<_, _>>(),
            "quick_fix_bulb": self.quick_fix_bulb,
            "code_action_delay_ms": self.code_action_delay_ms,
            "format_save_wait_ms": self.format_save_wait_ms,
            "document_highlight": self.document_highlight,
            "linked_editing": self.linked_editing,
            "on_type_formatting": self.on_type_formatting,
            "color_preview": self.color_preview,
            "formatter": self.formatter.iter().filter(|(_, f)| **f != formatting::Formatter::Auto).map(|(k, f)| (k.clone(), Value::String(f.id().into()))).collect::<serde_json::Map<_, _>>(),
            "langpack": self.langpack.to_value(),
            "code_lens": self.code_lens,
            "inlay_hints": self.inlay_hints,
            "inlay_types": self.inlay_types,
            "inlay_params": self.inlay_params,
            "semantic_colors": self.semantic_colors,
            "semantic_off": self.semantic_off,
            "emmet": self.emmet,
        })
    }

    pub fn client_limits(&self) -> client::ClientLimits {
        client::ClientLimits {
            max_message: self.max_message_mb as usize * 1024 * 1024,
            completion_timeout: Duration::from_millis(self.completion_timeout_ms as u64),
            max_diagnostics: self.max_diagnostics as usize,
            trace: self.trace,
            init_timeout: client::INIT_TIMEOUT,
            request_timeout: client::REQUEST_TIMEOUT.max(Duration::from_millis(self.completion_timeout_ms as u64)),
        }
    }

    pub fn max_file_bytes(&self) -> u64 {
        self.max_file_mb as u64 * 1024 * 1024
    }

    fn inlay_switches(&self) -> InlaySwitches {
        (self.inlay_hints, self.inlay_types, self.inlay_params)
    }

    pub fn typing_pause(&self) -> Duration {
        Duration::from_millis(self.typing_pause_ms as u64)
    }

    pub fn idle(&self) -> Duration {
        Duration::from_secs(self.idle_minutes as u64 * 60)
    }

    /// Formatierer einer Sprache (fehlt = `auto`).
    pub fn formatter_for(&self, lang: &str) -> formatting::Formatter {
        self.formatter.get(lang).copied().unwrap_or_default()
    }

    pub fn crash_window(&self) -> Duration {
        Duration::from_secs(self.crash_window_minutes as u64 * 60)
    }
}

impl serde::Serialize for SmartSettings {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(s)
    }
}

impl<'de> serde::Deserialize<'de> for SmartSettings {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<SmartSettings, D::Error> {
        let v = Value::deserialize(d)?;
        Ok(SmartSettings::from_value(Some(&v)))
    }
}


/// Voreinstellungen für Inlay-Hinweise (#441) als `initializationOptions` – nur bei eingeschalteten Hinweisen und nur
/// für Server, die sie sonst nicht liefern.
pub fn inlay_preset(server: &str, s: &SmartSettings) -> Option<Value> {
    if !s.inlay_hints {
        return None;
    }
    let (t, p) = (s.inlay_types, s.inlay_params);
    Some(match server {
        "typescript-language-server" => json!({"preferences": {
            "includeInlayParameterNameHints": if p { "literals" } else { "none" },
            "includeInlayFunctionParameterTypeHints": t,
            "includeInlayVariableTypeHints": t,
            "includeInlayPropertyDeclarationTypeHints": t,
            "includeInlayFunctionLikeReturnTypeHints": t,
            "includeInlayEnumMemberValueHints": t
        }}),
        "gopls" => json!({"hints": {"assignVariableTypes": t, "compositeLiteralFields": p, "compositeLiteralTypes": t, "constantValues": t, "functionTypeParameters": t, "parameterNames": p, "rangeVariableTypes": t}}),
        "lua-language-server" => json!({"Lua": {"hint": {"enable": true, "paramName": if p { "Literal" } else { "Disable" }, "paramType": t, "setType": t}}}),
        _ => return None,
    })
}

/// `initializationOptions` eines Servers beim Start.
fn start_options(server: &str, lang: &str, root: &Path, settings: &SmartSettings) -> Option<Value> {
    // paneldeck-ls (#368): Sprache der Texte, Stilprüfungen, Werkzeuge des Adapters; eigene init_options gehen darüber.
    let init = match (server, langpack::ls_options(), settings.init_options.get(lang).cloned()) {
        (servers::PANELDECK_LS | servers::PANELDECK_LS_TOOLS, Some(base), own) => {
            // erzeugte Konfigurationen des Regel-Browsers für dieses Projekt
            let mut base = langtools::for_root(base, root);
            if let (Some(b), Some(Value::Object(o))) = (base.as_object_mut(), own) {
                b.extend(o);
            }
            Some(base)
        }
        (_, _, own) => own,
    };
    // Inlay-Hinweise (#441): Voreinstellungen für Server, die sie sonst nicht liefern – nur wenn eingeschaltet; eigene
    // init_options gewinnen.
    inlay_preset(server, settings).map(|mut base| {
        if let (Some(b), Some(Value::Object(o))) = (base.as_object_mut(), init.clone()) {
            merge_json(b, o);
        }
        base
    }).or(init)
}

/// Schalter der Inlay-Hinweise (#441): an, Typen, Parameternamen.
type InlaySwitches = (bool, bool, bool);

/// So lange müssen die Schalter stillstehen, bevor Server dafür neu starten (Hin- und Herschalten zählt einmal).
const INLAY_SETTLE: Duration = Duration::from_secs(1);

/// `o` tief in `b` übernehmen (`o` gewinnt).
fn merge_json(b: &mut serde_json::Map<String, Value>, o: serde_json::Map<String, Value>) {
    for (k, v) in o {
        match (b.get_mut(&k), v) {
            (Some(Value::Object(bo)), Value::Object(vo)) => merge_json(bo, vo),
            (_, v) => {
                b.insert(k, v);
            }
        }
    }
}

/// Schlüssel eines Servers: Sprache des Servers (Kennung) und Projektwurzel.
pub type Key = (String, PathBuf);

/// Ein Eintrag der Verwaltung.
pub struct Entry {
    pub server: String,
    pub language: String,
    pub root: PathBuf,
    pub launch: servers::Launch,
    pub client: Option<client::Client>,
    /// Vom Nutzer angehalten bzw. Start gescheitert (Grund).
    pub stopped: Option<String>,
    /// Absturz schon gezählt (der beendete Client wartet auf den Neustart).
    counted: bool,
    /// Sprache und Schalter der Inlay-Hinweise beim Start ([`Servers::settle_inlay`]).
    started: (String, InlaySwitches),
}

impl Entry {
    pub fn status(&self) -> String {
        match (&self.stopped, &self.client) {
            (Some(why), _) => why.clone(),
            (None, Some(c)) => match &c.state {
                client::State::Starting => "starting".into(),
                client::State::Ready => c.progress.clone().map(|p| format!("ready · {p}")).unwrap_or_else(|| "ready".into()),
                client::State::Exited(w) => format!("exited ({w})"),
            },
            (None, None) => "not running".into(),
        }
    }
}

/// Alle Language Server.
#[derive(Default)]
pub struct Servers {
    pub entries: BTreeMap<Key, Entry>,
    /// Abstürze je Sprache (Zeitpunkte, für die Absturz-Regel).
    crashes: BTreeMap<String, Vec<Instant>>,
    /// Sprachen, für die der Smart-Modus in dieser Sitzung aus ist (zu oft abgestürzt).
    pub off: std::collections::BTreeSet<String>,
    /// Schalter der Inlay-Hinweise und seit wann sie so stehen.
    inlay_seen: Option<(InlaySwitches, Instant)>,
    /// Offene Anfragen beendeter Server ([`Servers::take_lost`]).
    lost: Vec<client::Reply>,
}

/// Ergebnis von [`Servers::ensure`].
#[derive(Debug, PartialEq)]
pub enum Ensure {
    Running(Key),
    /// Für die Sprache gibt es keinen Server (weder im PATH noch eigener Pfad).
    NoServer,
    /// Angehalten bzw. Start gescheitert.
    Stopped(String),
    /// Zu oft abgestürzt: für die Sprache in dieser Sitzung aus (Hinweis mit *Erneut versuchen*).
    CrashedOff,
    /// Start gescheitert (Fehlertext).
    Failed(String),
}

impl Servers {
    /// Server für eine Datei sicherstellen (startet ihn bei Bedarf). `resolve` sucht den Server (Tests ersetzbar).
    pub fn ensure(&mut self, lang: &str, root: &Path, settings: &SmartSettings, resolve: &dyn Fn(&str) -> Option<(String, servers::Launch)>) -> Ensure {
        self.ensure_at(lang, root, settings, resolve, langpack::swapping())
    }

    /// Wie [`Servers::ensure`]; `swapping` = das Sprachpaket wird gerade ersetzt (W1): dann startet nichts (die Server wurden vorher
    /// beendet), die Datei wartet mit einem Hinweis, und der nächste Durchgang danach startet wieder normal.
    fn ensure_at(&mut self, lang: &str, root: &Path, settings: &SmartSettings, resolve: &dyn Fn(&str) -> Option<(String, servers::Launch)>, swapping: bool) -> Ensure {
        if self.off.contains(lang) {
            return Ensure::CrashedOff;
        }
        if swapping {
            return Ensure::Stopped(crate::state::t("Das Sprachpaket wird gerade ersetzt …", "The language pack is being replaced …").into());
        }
        let Some((server, launch)) = resolve(lang) else { return Ensure::NoServer };
        let key: Key = (server.clone(), root.to_path_buf());
        let now = Instant::now();
        if let Some(e) = self.entries.get_mut(&key) {
            if let Some(why) = &e.stopped {
                return Ensure::Stopped(why.clone());
            }
            match e.client.as_ref().map(|c| &c.state) {
                Some(client::State::Exited(_)) => {
                    // Abgestürzt: zählen; nach `crash_max` Abstürzen im Zeitfenster ist die Sprache aus.
                    if !e.counted {
                        e.counted = true;
                        let list = self.crashes.entry(lang.to_string()).or_default();
                        list.retain(|t| now.duration_since(*t) < settings.crash_window());
                        list.push(now);
                        if list.len() as u32 >= settings.crash_max {
                            self.off.insert(lang.to_string());
                            return Ensure::CrashedOff;
                        }
                    }
                }
                Some(_) => return Ensure::Running(key),
                None => {}
            }
        }
        self.make_room(settings.max_servers as usize, &key);
        let e = self.entries.entry(key.clone()).or_insert_with(|| Entry { server, language: lang.to_string(), root: root.to_path_buf(), launch: launch.clone(), client: None, stopped: None, counted: false, started: Default::default() });
        e.launch = launch;
        e.counted = false;
        e.started = (lang.to_string(), settings.inlay_switches());
        if let Some(why) = e.launch.invalid.clone() {
            e.stopped = Some(why.clone());
            return Ensure::Failed(why);
        }
        let lsp_root = e.launch.lsp_root.clone().map(PathBuf::from).unwrap_or_else(|| root.to_path_buf());
        let cwd = if e.launch.lsp_root.is_some() { std::env::temp_dir() } else { root.to_path_buf() };
        let init = start_options(&e.server, lang, root, settings);
        match client::Client::spawn(&e.launch.program, &e.launch.args, e.launch.raw_tail.as_deref(), &cwd, &lsp_root, settings.client_limits(), init) {
            Ok(mut c) => {
                // Grenze für Bearbeitungen des Servers (#397): seine Projektwurzel, unter WSL als Linux-Pfad.
                c.scope = Some(edit::EditScope::for_server(&e.root, &e.launch));
                e.client = Some(c);
                Ensure::Running(key)
            }
            Err(err) => {
                let msg = if e.launch.rustup_proxy { format!("{err} (rustup: rustup component add rust-analyzer)") } else { err };
                e.stopped = Some(msg.clone());
                Ensure::Failed(msg)
            }
        }
    }

    /// Höchstzahl einhalten: der am längsten unbenutzte laufende Server (außer `keep`) endet.
    fn make_room(&mut self, max: usize, keep: &Key) {
        loop {
            let running: Vec<(&Key, Instant)> = self.entries.iter().filter(|(k, e)| *k != keep && e.client.as_ref().is_some_and(|c| !matches!(c.state, client::State::Exited(_)))).map(|(k, e)| (k, e.client.as_ref().map(|c| c.last_used).unwrap_or_else(Instant::now))).collect();
            if running.len() < max {
                return;
            }
            let Some(oldest) = running.iter().min_by_key(|(_, t)| *t).map(|(k, _)| (*k).clone()) else { return };
            if let Some(e) = self.entries.get_mut(&oldest) {
                if let Some(mut c) = e.client.take() {
                    self.lost.extend(c.take_unanswered());
                    c.stop();
                }
                e.stopped = None;
            }
        }
    }

    /// Ergebnisse, die mit beendeten Servern verloren gingen: je Anfrage ein [`client::Reply::Failed`].
    pub fn take_lost(&mut self) -> Vec<client::Reply> {
        std::mem::take(&mut self.lost)
    }

    pub fn client(&mut self, key: &Key) -> Option<&mut client::Client> {
        self.entries.get_mut(key).and_then(|e| e.client.as_mut())
    }

    /// Je Bild (#441, Entscheidung 2027-01-01): hat ein Schalter der Inlay-Hinweise die Startoptionen laufender Server
    /// geändert, starten genau diese neu, aber erst, wenn die Schalter kurz stillstehen. Anders als bei *Neu starten* bleiben
    /// Absturz-Zählung und „zu oft abgestürzt“ der Sprache, wie sie sind. Liefert, ob noch gewartet wird.
    pub fn settle_inlay(&mut self, settings: &SmartSettings, now: Instant) -> bool {
        let want = settings.inlay_switches();
        let since = match self.inlay_seen {
            Some((w, at)) if w == want => at,
            _ => {
                self.inlay_seen = Some((want, now));
                now
            }
        };
        let behind = |e: &Entry| e.started.1 != want && e.client.as_ref().is_some_and(|c| !matches!(c.state, client::State::Exited(_)));
        if !self.entries.values().any(behind) {
            return false;
        }
        if now.saturating_duration_since(since) < INLAY_SETTLE {
            return true;
        }
        let mut old = settings.clone();
        for e in self.entries.values_mut().filter(|e| behind(e)) {
            (old.inlay_hints, old.inlay_types, old.inlay_params) = e.started.1;
            if start_options(&e.server, &e.started.0, &e.root, &old) == start_options(&e.server, &e.started.0, &e.root, settings) {
                // Für diesen Server dasselbe (er hat keine Voreinstellung, oder eigene init_options legen alles fest).
                e.started.1 = want;
            } else if let Some(mut c) = e.client.take() {
                self.lost.extend(c.take_unanswered());
                c.stop();
            }
        }
        false
    }

    /// Tests der Oberfläche: einen fertigen Client eintragen, ohne einen Prozess zu starten.
    #[cfg(test)]
    pub(crate) fn test_insert(&mut self, key: Key, client: client::Client) {
        let launch = servers::Launch { program: PathBuf::new(), args: vec![], found: PathBuf::new(), rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None };
        self.entries.insert(key.clone(), Entry { server: key.0, language: "rust".into(), root: key.1, launch, client: Some(client), stopped: None, counted: false, started: ("rust".into(), (false, true, true)) });
    }

    /// Je Bild alle Server abfragen; liefert, ob sich etwas getan hat.
    pub fn tick(&mut self) -> bool {
        let mut any = false;
        for e in self.entries.values_mut() {
            if let Some(c) = e.client.as_mut() {
                any |= c.poll();
            }
        }
        any
    }

    /// Server anhalten (bleibt aus, bis neu gestartet wird).
    pub fn stop(&mut self, key: &Key) {
        if let Some(e) = self.entries.get_mut(key) {
            if let Some(mut c) = e.client.take() {
                self.lost.extend(c.take_unanswered());
                c.stop();
            }
            e.stopped = Some(crate::state::t("angehalten", "stopped").to_string());
        }
    }

    /// Neu starten (setzt die Absturz-Zählung der Sprache zurück); der nächste [`Servers::ensure`] startet ihn.
    pub fn restart(&mut self, key: &Key) {
        if let Some(e) = self.entries.get_mut(key) {
            if let Some(mut c) = e.client.take() {
                self.lost.extend(c.take_unanswered());
                c.stop();
            }
            e.stopped = None;
            let lang = e.language.clone();
            self.retry(&lang);
        }
    }

    /// *Erneut versuchen* nach der Absturz-Regel: Sprache wieder an, Zählung zurück.
    pub fn retry(&mut self, lang: &str) {
        self.off.remove(lang);
        self.crashes.remove(lang);
    }

    /// Server ohne offenes Dokument enden nach `idle` (Grenze aus dem Issue: 10 min).
    pub fn end_idle(&mut self, idle: Duration) {
        let now = Instant::now();
        let idle_keys: Vec<Key> = self.entries.iter().filter(|(_, e)| e.client.as_ref().is_some_and(|c| c.open_docs() == 0 && !matches!(c.state, client::State::Exited(_)) && now.duration_since(c.last_used) >= idle)).map(|(k, _)| k.clone()).collect();
        for k in idle_keys {
            if let Some(mut e) = self.entries.remove(&k)
                && let Some(mut c) = e.client.take()
            {
                self.lost.extend(c.take_unanswered());
                c.stop();
            }
        }
    }

    /// Server einer Sprache (für *Protokoll zeigen*).
    pub fn key_of_language(&self, lang: &str) -> Option<Key> {
        self.entries.iter().find(|(_, e)| e.language == lang).map(|(k, _)| k.clone())
    }

    /// Alle Server für Dateien unter `folder` beenden (Vertrauen entzogen).
    pub fn stop_under(&mut self, folder: &Path, trust: &trust::Trust) {
        let keys: Vec<Key> = self.entries.keys().filter(|(_, root)| !trust.trusted(root)).cloned().collect();
        let _ = folder;
        for k in keys {
            if let Some(mut e) = self.entries.remove(&k)
                && let Some(mut c) = e.client.take()
            {
                self.lost.extend(c.take_unanswered());
                c.stop();
            }
        }
    }

    /// Alle Server beenden (vor dem Ersetzen des Sprachpakets beim Update, #368: laufende Programme sperren ihre
    /// Dateien). Liefert je Server den Faden, der ihn beendet (endet nach höchstens etwa einer Sekunde): wer danach
    /// Dateien des Pakets ersetzt, wartet darauf (W1; nicht im UI-Thread). Neu starten sie, sobald keine
    /// [`langpack::SwapGuard`] mehr lebt.
    pub fn stop_all(&mut self) -> Vec<std::thread::JoinHandle<()>> {
        let mut out = Vec::new();
        for (_, mut e) in std::mem::take(&mut self.entries) {
            if let Some(mut c) = e.client.take() {
                self.lost.extend(c.take_unanswered());
                out.extend(c.stop_handle());
            }
        }
        out
    }

    /// Alle Server mit Projektwurzel in `folder` beenden (#397: Antwort zu den Servern des Projekts geändert – beim
    /// nächsten Bild startet der Server neu aus der dann gültigen Quelle). Liefert die Zahl.
    pub fn stop_in(&mut self, folder: &Path) -> usize {
        let keys: Vec<Key> = self.entries.keys().filter(|(_, root)| trust::within(folder, root)).cloned().collect();
        for k in &keys {
            if let Some(mut e) = self.entries.remove(k)
                && let Some(mut c) = e.client.take()
            {
                self.lost.extend(c.take_unanswered());
                c.stop();
            }
        }
        keys.len()
    }

    pub fn running(&self) -> usize {
        self.entries.values().filter(|e| e.client.as_ref().is_some_and(|c| !matches!(c.state, client::State::Exited(_)))).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #441 (Entscheidung 2027-01-01): Umlegen der Inlay-Schalter startet nur Server neu, deren Startoptionen sich dadurch
    /// ändern, und erst, wenn die Schalter stillstehen.
    #[test]
    fn inlay_switches_restart_only_servers_whose_start_options_change() {
        const GO: &str = "gopls";
        let mut s = Servers::default();
        let key = |n: &str| (n.to_string(), PathBuf::from("p"));
        let insert = |s: &mut Servers, n: &str, lang: &str, sw: InlaySwitches| {
            s.test_insert(key(n), client::tests::scripted(|_| Some(vec![])));
            let e = s.entries.get_mut(&key(n)).unwrap();
            e.language = lang.into();
            e.started = (lang.into(), sw);
        };
        let all = [(GO, "go"), ("typescript-language-server", "typescript"), ("lua-language-server", "lua"), ("rust-analyzer", "rust"), ("pylsp", "python")];
        let mut set = SmartSettings::default();
        let off = set.inlay_switches();
        all.iter().for_each(|(n, l)| insert(&mut s, n, l, off));
        let runs = |s: &Servers| -> Vec<bool> { all.iter().map(|(n, _)| s.entries[&key(n)].client.is_some()).collect() };
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        assert!(!s.settle_inlay(&set, at(0)));
        // Hin und Her: nichts startet neu, der letzte Stand ist der alte.
        for i in 0..11 {
            set.inlay_hints = i % 2 == 0;
            s.settle_inlay(&set, at(100 + i * 300));
        }
        set.inlay_hints = false;
        assert!(!s.settle_inlay(&set, at(9_000)) && !s.settle_inlay(&set, at(20_000)));
        assert_eq!(runs(&s), vec![true; 5]);
        // Unterschalter bei ausgeschalteten Hinweisen: ohne Wirkung
        set.inlay_types = false;
        s.settle_inlay(&set, at(21_000));
        s.settle_inlay(&set, at(23_000));
        assert_eq!(runs(&s), vec![true; 5]);
        // An: nach der Ruhe genau die drei mit Voreinstellung; Absturzzählung und abgeschaltete Sprachen bleiben
        set.inlay_types = true;
        set.inlay_hints = true;
        s.crashes.insert("go".into(), vec![t0]);
        s.off.insert("lua".into());
        assert!(s.settle_inlay(&set, at(30_000)) && s.settle_inlay(&set, at(30_900)), "wartet");
        assert_eq!(runs(&s), vec![true; 5]);
        s.settle_inlay(&set, at(31_100));
        assert_eq!(runs(&s), vec![false, false, false, true, true]);
        assert!(s.entries[&key(GO)].stopped.is_none() && s.crashes.contains_key("go") && s.off.contains("lua"));
        // Mit den neuen Schaltern gestartet: kein weiterer Neustart; ein Unterschalter ändert die Optionen wieder
        insert(&mut s, GO, "go", set.inlay_switches());
        assert!(!s.settle_inlay(&set, at(40_000)));
        assert!(runs(&s)[0]);
        set.inlay_params = false;
        s.settle_inlay(&set, at(50_000));
        s.settle_inlay(&set, at(51_100));
        assert!(!runs(&s)[0]);
        // Eigene init_options legen alles fest: gleich, also kein Neustart. Angehaltene bleiben angehalten.
        insert(&mut s, GO, "go", set.inlay_switches());
        insert(&mut s, "lua-language-server", "lua", set.inlay_switches());
        s.stop(&key("lua-language-server"));
        set.init_options.insert("go".into(), inlay_preset(GO, &set).unwrap());
        set.inlay_params = true;
        s.settle_inlay(&set, at(60_000));
        s.settle_inlay(&set, at(61_100));
        assert!(runs(&s)[0]);
        assert!(s.entries[&key("lua-language-server")].stopped.is_some());
    }

    #[test]
    fn go_to_usages_is_optional_default_on_and_round_trips() {
        assert!(SmartSettings::default().go_to_usages);
        assert!(SmartSettings::from_value(None).go_to_usages, "fehlt = an (abwärtskompatibel)");
        assert!(SmartSettings::from_value(Some(&json!({"hover": false}))).go_to_usages);
        assert!(SmartSettings::from_value(Some(&json!({"go_to_usages": "x"}))).go_to_usages, "unlesbar = Standard");
        let off = SmartSettings::from_value(Some(&json!({"go_to_usages": false})));
        assert!(!off.go_to_usages);
        assert_eq!(SmartSettings::from_value(Some(&off.to_value())), off);
        assert_eq!(off.to_value()["go_to_usages"], json!(false));
    }

    #[test]
    fn settings_are_lenient_clamped_and_round_trip() {
        let d = SmartSettings::from_value(None);
        assert_eq!(d, SmartSettings::default());
        assert_eq!((d.max_servers, d.completion_timeout_ms, d.max_diagnostics, d.max_message_mb, d.max_file_mb, d.auto_complete, d.trace), (6, 5000, 1000, 64, 5, true, false));
        let s = SmartSettings::from_value(Some(&json!({"max_servers": 999, "completion_timeout_ms": "x", "max_file_mb": 0, "auto_complete": false, "trace": 1, "own_paths": {"powershell": "C:\\tools\\pses.exe", "bad": "relative"}, "disabled": {"python": ["pylsp", 3]}})));
        assert_eq!(s.max_servers, MAX_SERVERS_RANGE.1);
        assert_eq!(s.completion_timeout_ms, 5000);
        assert_eq!(s.max_file_mb, 1);
        assert!(!s.auto_complete && !s.trace);
        if cfg!(windows) {
            assert_eq!(s.own_paths.len(), 1);
        }
        assert_eq!(s.disabled["python"], vec!["pylsp".to_string()]);
        assert_eq!(SmartSettings::from_value(Some(&s.to_value())), s);
        // Grenzen aus dem Issue, alle einstellbar
        assert_eq!((d.idle_minutes, d.typing_pause_ms, d.crash_max, d.crash_window_minutes), (10, 500, 3, 5));
        // Inlay-Voreinstellungen (#441): nur eingeschaltet, eigene Werte gewinnen
        let mut on = SmartSettings { inlay_hints: true, inlay_params: false, ..SmartSettings::default() };
        assert!(inlay_preset("gopls", &SmartSettings::default()).is_none());
        assert!(inlay_preset("rust-analyzer", &on).is_none());
        assert_eq!(inlay_preset("gopls", &on).unwrap()["hints"]["parameterNames"], false);
        on.inlay_params = true;
        let mut b = inlay_preset("typescript-language-server", &on).unwrap().as_object().cloned().unwrap();
        merge_json(&mut b, json!({"preferences": {"includeInlayVariableTypeHints": false}}).as_object().cloned().unwrap());
        assert_eq!((b["preferences"]["includeInlayVariableTypeHints"].clone(), b["preferences"]["includeInlayParameterNameHints"].clone()), (json!(false), json!("literals")));
        let t = SmartSettings::from_value(Some(&json!({"idle_minutes": 0, "typing_pause_ms": 99999, "crash_max": 2, "crash_window_minutes": 7, "own_args": {"c": ["--log=error"]}, "init_options": {"rust": {"check": {"command": "clippy"}}}})));
        assert_eq!((t.idle_minutes, t.typing_pause_ms, t.crash_max, t.crash_window_minutes), (1, TYPING_PAUSE_RANGE.1, 2, 7));
        assert_eq!(t.own_args["c"], vec!["--log=error".to_string()]);
        assert_eq!(SmartSettings::from_value(Some(&t.to_value())), t);
        // #397: Hover und Signaturhilfe standardmäßig an, Ruhezeit begrenzt
        assert!(d.hover && d.signature_auto && d.outline_follow && d.hover_delay_ms == 300);
        let h = SmartSettings::from_value(Some(&json!({"hover": false, "hover_delay_ms": 5, "signature_auto": false})));
        assert!(!h.hover && !h.signature_auto && h.hover_delay_ms == HOVER_DELAY_RANGE.0);
        assert!(!SmartSettings::from_value(Some(&json!({"outline_follow": false}))).outline_follow);
        assert_eq!(SmartSettings::from_value(Some(&h.to_value())), h);
        // #427 (3.5.1): Größe des Hover-Popups – alte Dateien ohne die Felder = bisherige Größe, Werte begrenzt, Rundreise
        assert_eq!((d.hover_width, d.hover_height), (560, 320));
        let old = SmartSettings::from_value(Some(&json!({"hover": true, "hover_delay_ms": 300})));
        assert_eq!((old.hover_width, old.hover_height), (HOVER_WIDTH_DEFAULT, HOVER_HEIGHT_DEFAULT));
        let big = SmartSettings::from_value(Some(&json!({"hover_width": 99999, "hover_height": 1})));
        assert_eq!((big.hover_width, big.hover_height), (HOVER_WIDTH_RANGE.1, HOVER_HEIGHT_RANGE.0));
        let bad = SmartSettings::from_value(Some(&json!({"hover_width": "breit", "hover_height": -5})));
        assert_eq!((bad.hover_width, bad.hover_height), (HOVER_WIDTH_DEFAULT, HOVER_HEIGHT_DEFAULT));
        let own = SmartSettings::from_value(Some(&json!({"hover_width": 700, "hover_height": 450})));
        assert_eq!(SmartSettings::from_value(Some(&own.to_value())), own);
        assert_eq!((own.to_value()["hover_width"].as_u64(), own.to_value()["hover_height"].as_u64()), (Some(700), Some(450)));
        // #397: Glühbirne an, Code-Aktionen nach 250 ms, beim Speichern höchstens 1 s warten, Formatierer je Sprache
        assert!(d.quick_fix_bulb && d.code_action_delay_ms == 250 && d.format_save_wait_ms == 1000 && d.formatter.is_empty());
        let f = SmartSettings::from_value(Some(&json!({"quick_fix_bulb": false, "code_action_delay_ms": 1, "format_save_wait_ms": 999_999, "formatter": {"json": "server", "rust": "builtin", "go": "auto", "xml": "prettier", "c": 3}})));
        assert!(!f.quick_fix_bulb && f.code_action_delay_ms == CODE_ACTION_DELAY_RANGE.0 && f.format_save_wait_ms == FORMAT_SAVE_WAIT_RANGE.1);
        // 3.5.1 (#434, #436, #437): Hervorheben, Tags und Farben an, Formatieren beim Tippen aus; nur additiv
        assert!(d.document_highlight && d.linked_editing && !d.on_type_formatting && d.color_preview);
        let n = SmartSettings::from_value(Some(&json!({"document_highlight": false, "linked_editing": false, "on_type_formatting": true, "color_preview": false})));
        assert!(!n.document_highlight && !n.linked_editing && n.on_type_formatting && !n.color_preview);
        assert_eq!(SmartSettings::from_value(Some(&n.to_value())), n, "Rundreise");
        assert!(!SmartSettings::from_value(Some(&json!({"on_type_formatting": "yes"}))).on_type_formatting, "nur ein ausdrückliches true schaltet ein");
        assert_eq!(f.formatter.len(), 2, "auto und unbekannte Werte fallen weg: {:?}", f.formatter);
        assert_eq!((f.formatter_for("json"), f.formatter_for("rust"), f.formatter_for("go")), (formatting::Formatter::Server, formatting::Formatter::Builtin, formatting::Formatter::Auto));
        assert_eq!(SmartSettings::from_value(Some(&f.to_value())), f);
        // 3.13.0: Code-Lens und Inlay-Hinweise aus, Unterschalter und Serverfarben an; Rundreise, Liste bereinigt
        assert!(!d.code_lens && !d.inlay_hints && d.inlay_types && d.inlay_params && d.semantic_colors && d.semantic_off.is_empty());
        let v = SmartSettings::from_value(Some(&json!({"code_lens": true, "inlay_hints": true, "inlay_types": false, "inlay_params": "x", "semantic_colors": false, "semantic_off": ["rust", " rust ", "", 3, "go"]})));
        assert!(v.code_lens && v.inlay_hints && !v.inlay_types && v.inlay_params && !v.semantic_colors);
        assert_eq!(v.semantic_off, vec!["go".to_string(), "rust".to_string()]);
        assert_eq!(SmartSettings::from_value(Some(&v.to_value())), v);
        assert!(!SmartSettings::from_value(Some(&json!({"code_lens": 1}))).code_lens);
        // #444: Emmet standardmäßig aus; nur ein ausdrückliches `true` schaltet es ein
        assert!(!d.emmet);
        for off in [json!({}), json!({"emmet": false}), json!({"emmet": 1}), json!({"emmet": "true"}), json!({"emmet": null})] {
            assert!(!SmartSettings::from_value(Some(&off)).emmet, "{off}");
        }
        let on = SmartSettings::from_value(Some(&json!({"emmet": true})));
        assert!(on.emmet);
        assert_eq!(SmartSettings::from_value(Some(&on.to_value())), on);
    }

    #[test]
    fn missing_servers_and_failed_starts_are_reported() {
        let mut sv = Servers::default();
        let set = SmartSettings::default();
        assert_eq!(sv.ensure("rust", Path::new("C:/p"), &set, &|_| None), Ensure::NoServer);
        let bad = servers::Launch { program: PathBuf::from(r"C:\does\not\exist\srv.exe"), args: vec![], found: PathBuf::from("x"), rustup_proxy: true, lsp_root: None, raw_tail: None, invalid: None };
        let r = sv.ensure("rust", &std::env::temp_dir(), &set, &|_| Some(("rust-analyzer".into(), bad.clone())));
        assert!(matches!(&r, Ensure::Failed(m) if m.contains("rustup component add")), "{r:?}");
        // danach angehalten, kein Dauerversuch
        assert!(matches!(sv.ensure("rust", &std::env::temp_dir(), &set, &|_| Some(("rust-analyzer".into(), bad.clone()))), Ensure::Stopped(_)));
        assert_eq!(sv.running(), 0);
    }

    /// W1: Während das Sprachpaket ersetzt wird, startet kein Server (auch keiner, den es noch nicht gab); danach wieder normal.
    #[test]
    fn no_server_starts_while_the_pack_is_swapped() {
        let mut sv = Servers::default();
        let set = SmartSettings::default();
        let bad = servers::Launch { program: PathBuf::from(r"C:\does\not\exist\srv.exe"), args: vec![], found: PathBuf::from("x"), rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None };
        let res = |_: &str| Some(("pylsp".to_string(), bad.clone()));
        let r = sv.ensure_at("python", &std::env::temp_dir(), &set, &res, true);
        assert!(matches!(&r, Ensure::Stopped(m) if m.contains("language pack") || m.contains("Sprachpaket")), "{r:?}");
        assert!(sv.entries.is_empty(), "nichts angelegt, nichts gestartet");
        // nach dem Tausch: normaler Startversuch (hier scheitert er am fehlenden Programm)
        assert!(matches!(sv.ensure_at("python", &std::env::temp_dir(), &set, &res, false), Ensure::Failed(_)));
        assert_eq!(sv.entries.len(), 1);
        // (die echte Sperre, langpack::SwapGuard, ist global: hier nicht setzen, sonst stört sie parallel laufende Tests)
    }

    /// Absturz-Regel (#367): nach `crash_max` Abstürzen im Zeitfenster ist die Sprache aus, *Erneut versuchen* hebt es
    /// auf; Leerlauf beendet Server ohne offenes Dokument.
    #[cfg(windows)]
    #[test]
    fn three_crashes_turn_the_language_off_and_retry_and_idle_work() {
        let cmd = servers::Launch { program: PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into())), args: vec!["/c".into(), "exit".into(), "1".into()], found: PathBuf::from("cmd"), rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None };
        let mut sv = Servers::default();
        let set = SmartSettings::default();
        let dir = std::env::temp_dir();
        let res = |_: &str| Some(("crashy".to_string(), cmd.clone()));
        let mut off = false;
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(20) {
            match sv.ensure("python", &dir, &set, &res) {
                Ensure::CrashedOff => {
                    off = true;
                    break;
                }
                Ensure::Running(_) => {}
                r => panic!("{r:?}"),
            }
            sv.tick();
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(off, "nach drei Abstürzen aus");
        assert!(sv.off.contains("python"));
        assert_eq!(sv.ensure("python", &dir, &set, &res), Ensure::CrashedOff, "bleibt aus");
        assert!(matches!(sv.ensure("rust", &dir, &set, &|_| None), Ensure::NoServer), "andere Sprachen nicht betroffen");
        sv.retry("python");
        assert!(matches!(sv.ensure("python", &dir, &set, &res), Ensure::Running(_)), "Erneut versuchen");
        // Leerlauf: ohne offenes Dokument nach der Zeit beendet
        sv.end_idle(Duration::ZERO);
        assert!(sv.entries.is_empty());
    }

    #[test]
    fn wsl_servers_start_inside_the_distribution_without_a_shell() {
        let a = crate::wsl::server_args("Ubuntu", "/home/u/proj", "/home/u/.cargo/bin/rust-analyzer", &[]).unwrap();
        assert_eq!(a, ["-d", "Ubuntu", "--cd", "/home/u/proj", "--exec", "/home/u/.cargo/bin/rust-analyzer"]);
        assert!(crate::wsl::server_args("Ubuntu", "relative", "/x", &[]).is_none());
        assert!(crate::wsl::server_args("-x", "/p", "/x", &[]).is_none() && crate::wsl::server_args("a/b", "/p", "/x", &[]).is_none(), "keine Option, kein Pfad als Distribution");
        assert!(crate::wsl::server_args("Ubuntu", "/p", "x", &[]).is_none(), "Programm absolut");
        let w = crate::wsl::which_args("Ubuntu", "gopls");
        assert_eq!(w.last().map(String::as_str), Some("gopls"), "Name als eigenes Argument");
        assert!(!w.iter().any(|x| x.contains("gopls") && x.contains("command")), "nie in der Shell-Zeichenkette");
        assert!(!crate::wsl::valid_program_name("-rf") && !crate::wsl::valid_program_name("a;b") && crate::wsl::valid_program_name("vscode-json-language-server"));
        assert_eq!(crate::wsl::find_program("Ubuntu", "gopls"), None, "in Tests nie ein echtes wsl.exe");
    }
}
