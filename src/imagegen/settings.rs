//! `settings.json` → `image_gen` (#483, seit 3.10.0). Alles optional, je Wert tolerant (Unlesbares = Standard); geschrieben
//! wird nur, was vom Standard abweicht – ein Standard-Eintrag fehlt ganz in der Datei.
//!
//! ```json
//! "image_gen": {
//!   "program": "C:\\sd\\sd-server.exe",   // eigener sd-server (sd-cli daneben); leer = Komponente, dann PATH
//!   "build": "vulkan",                     // cpu (Standard) | vulkan | cuda (nur Windows)
//!   "idle_minutes": 10,                    // Leerlauf bis zum Entladen: 0 = aus, 1–60, fehlt = 10
//!   "models_dir": "D:\\models",            // Ort des Modellordners; leer = <Datenordner>\models
//!   "extra_dirs": ["D:\\webui\\models"],   // weitere Modellordner, die der Nutzer selbst hinzufügt (gleicher Aufbau)
//!   "memory_check": false,                 // Speicherkonflikt mit Sprachmodellen nicht prüfen (Standard: prüfen)
//!   "reload_llm": false,                   // vorübergehend entladenes Sprachmodell danach nicht wieder laden (Standard: laden)
//!   "backup_gallery": true,                // Galerie-Bilder in die Vollsicherung (Standard: nein; gallery.db immer)
//!   "notify_done": true,                   // Systembenachrichtigung, wenn ein Bildauftrag fertig ist (Standard: nein)
//!   "wildcards": true                      // Wildcards/dynamische Prompts in eigenen Aufträgen (#484; Standard: nein)
//! }
//! ```

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Leerlauf bis zum Entladen, wenn nichts eingestellt ist (Entscheidung #483).
pub const IDLE_DEFAULT: u32 = 10;
/// Größter einstellbarer Leerlauf in Minuten.
pub const IDLE_MAX: u32 = 60;
/// Höchstens so viele weitere Modellordner.
pub const MAX_EXTRA_DIRS: usize = 16;
/// Längster Ordnerpfad in Zeichen (längere Einträge fallen weg).
pub const MAX_DIR_LEN: usize = 1024;

/// Build-Wahl für stable-diffusion.cpp (#482: Standard CPU, klein → groß). CUDA gibt es nur unter Windows; ein fehlender
/// Build fällt mit Hinweis auf CPU zurück ([`super::program::Note`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Build {
    #[default]
    Cpu,
    Vulkan,
    Cuda,
}

impl Build {
    pub const ALL: [Build; 3] = [Build::Cpu, Build::Vulkan, Build::Cuda];

    pub fn as_str(self) -> &'static str {
        match self {
            Build::Cpu => "cpu",
            Build::Vulkan => "vulkan",
            Build::Cuda => "cuda",
        }
    }

    pub fn parse(s: &str) -> Option<Build> {
        Build::ALL.into_iter().find(|b| b.as_str().eq_ignore_ascii_case(s.trim()))
    }

    /// Wirksame Wahl auf diesem System: CUDA außerhalb von Windows = CPU.
    pub fn effective(self) -> Build {
        if self == Build::Cuda && !cfg!(windows) {
            Build::Cpu
        } else {
            self
        }
    }

    pub fn label(self, lang: crate::state::Lang) -> &'static str {
        match self {
            Build::Cpu => lang.t("CPU", "CPU"),
            Build::Vulkan => lang.t("Vulkan (Grafikkarte)", "Vulkan (graphics card)"),
            Build::Cuda => lang.t("CUDA (NVIDIA)", "CUDA (NVIDIA)"),
        }
    }

    /// Rechnet dieser Build auf der Grafikkarte?
    pub fn gpu(self) -> bool {
        self != Build::Cpu
    }
}

impl Serialize for Build {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Build {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Build, D::Error> {
        let v = Value::deserialize(d)?;
        Ok(v.as_str().and_then(Build::parse).unwrap_or_default())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImageGenSettings {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub program: String,
    #[serde(skip_serializing_if = "is_cpu")]
    pub build: Build,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_minutes: Option<u32>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub models_dir: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra_dirs: Vec<String>,
    #[serde(skip_serializing_if = "is_true")]
    pub memory_check: bool,
    /// Nach „Sprachmodell vorübergehend entladen“ das Sprachmodell wieder laden, sobald die Warteschlange leer ist.
    #[serde(skip_serializing_if = "is_true")]
    pub reload_llm: bool,
    /// Bilder der Galerie in die Vollsicherung aufnehmen (die Datenbank `gallery.db` immer).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub backup_gallery: bool,
    /// Agenten (MCP und Chats) dürfen Bilder erzeugen und ihre eigenen Bilder lesen (#484, Welle 2). Eingreifend, darum
    /// standardmäßig aus; ohne den Schalter liefern die Bild-Werkzeuge `forbidden` (Grund `switch_off`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub agents: bool,
    /// Systembenachrichtigung, wenn ein Bildauftrag fertig ist (Standard aus).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub notify_done: bool,
    /// Wildcards und dynamische Prompts (`__name__`, `{a|b}`; #484). Standard aus: sonst änderten Klammern in
    /// bestehenden Prompts ihre Bedeutung.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub wildcards: bool,
}

fn is_cpu(b: &Build) -> bool {
    *b == Build::Cpu
}

fn is_true(b: &bool) -> bool {
    *b
}

impl Default for ImageGenSettings {
    fn default() -> Self {
        ImageGenSettings { program: String::new(), build: Build::Cpu, idle_minutes: None, models_dir: String::new(), extra_dirs: Vec::new(), memory_check: true, reload_llm: true, backup_gallery: false, agents: false, notify_done: false, wildcards: false }
    }
}

impl ImageGenSettings {
    pub fn from_value(v: &Value) -> ImageGenSettings {
        let d = ImageGenSettings::default();
        let Some(o) = v.as_object() else { return d };
        let text = |k: &str| o.get(k).and_then(Value::as_str).map(|s| s.trim().to_string()).unwrap_or_default();
        let mut s = ImageGenSettings {
            program: text("program"),
            build: o.get("build").and_then(Value::as_str).and_then(Build::parse).unwrap_or_default(),
            idle_minutes: o.get("idle_minutes").and_then(Value::as_u64).map(|n| n.min(u64::from(IDLE_MAX)) as u32),
            models_dir: text("models_dir"),
            extra_dirs: o.get("extra_dirs").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).collect()).unwrap_or_default(),
            // Nur ein echtes `false` schaltet aus.
            memory_check: o.get("memory_check").and_then(Value::as_bool).unwrap_or(true),
            reload_llm: o.get("reload_llm").and_then(Value::as_bool).unwrap_or(true),
            // Nur ein echtes `true` schaltet ein.
            backup_gallery: o.get("backup_gallery").and_then(Value::as_bool).unwrap_or(false),
            agents: o.get("agents").and_then(Value::as_bool).unwrap_or(false),
            notify_done: o.get("notify_done").and_then(Value::as_bool).unwrap_or(false),
            wildcards: o.get("wildcards").and_then(Value::as_bool).unwrap_or(false),
        };
        s.sanitize();
        s
    }

    /// `deserialize_with` für `Settings::image_gen`.
    pub fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ImageGenSettings, D::Error> {
        let v = Value::deserialize(d)?;
        Ok(ImageGenSettings::from_value(&v))
    }

    pub fn is_default(&self) -> bool {
        *self == ImageGenSettings::default()
    }

    /// Werte in ihre Grenzen setzen: Leerlauf 0–60, doppelte und leere Ordner weg (ohne Groß-/Kleinschreibung unter
    /// Windows), höchstens [`MAX_EXTRA_DIRS`], kein weiterer Ordner gleich dem Modellordner.
    pub fn sanitize(&mut self) {
        if let Some(n) = self.idle_minutes.as_mut() {
            *n = (*n).min(IDLE_MAX);
        }
        // Review 3.10.0: überlange Pfade verwerfen und erst kürzen, dann Duplikate prüfen (die Prüfung ist quadratisch)
        if self.models_dir.chars().count() > MAX_DIR_LEN {
            self.models_dir.clear();
        }
        self.extra_dirs.retain(|d| d.chars().count() <= MAX_DIR_LEN);
        self.extra_dirs.truncate(MAX_EXTRA_DIRS * 4);
        let norm = |s: &str| crate::launch::norm_path(s.trim());
        let main = norm(&self.models_dir);
        let mut seen: Vec<String> = Vec::new();
        self.extra_dirs.retain(|d| {
            let n = norm(d);
            if d.trim().is_empty() || seen.contains(&n) || (!main.is_empty() && n == main) {
                return false;
            }
            seen.push(n);
            true
        });
        self.extra_dirs.truncate(MAX_EXTRA_DIRS);
        for d in &mut self.extra_dirs {
            *d = d.trim().to_string();
        }
    }

    /// Wirksamer Leerlauf (`None` = nie entladen).
    pub fn idle(&self) -> Option<Duration> {
        let m = self.idle_minutes.unwrap_or(IDLE_DEFAULT);
        (m > 0).then(|| Duration::from_secs(u64::from(m) * 60))
    }

    /// Wurzel des Modellordners: eingestellter Ort (nur ein vollständiger Pfad) oder `<Datenordner>\models`.
    pub fn models_root(&self, data_dir: &Path) -> PathBuf {
        let own = self.models_dir.trim();
        if !own.is_empty() && Path::new(own).is_absolute() {
            return PathBuf::from(own);
        }
        data_dir.join(super::layout::DIR)
    }

    /// Alle Wurzeln in Suchreihenfolge: der Modellordner, dann die weiteren (nur vollständige Pfade).
    pub fn roots(&self, data_dir: &Path) -> Vec<PathBuf> {
        let mut v = vec![self.models_root(data_dir)];
        v.extend(self.extra_dirs.iter().map(PathBuf::from).filter(|p| p.is_absolute()));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn settings_are_lenient_and_only_non_defaults_are_written() {
        let d = ImageGenSettings::default();
        assert_eq!(serde_json::to_value(&d).unwrap(), json!({}));
        assert_eq!(d.build, Build::Cpu, "#482: CPU ist der Standard");
        assert_eq!(d.idle(), Some(Duration::from_secs(600)), "Standard 10 min");
        assert!(d.memory_check);
        let s = ImageGenSettings::from_value(&json!({"program": " C:\\sd\\sd-server.exe ", "build": "VULKAN", "idle_minutes": 500, "models_dir": 7, "extra_dirs": ["D:\\a", "d:\\A", "", 3, "D:\\b"], "memory_check": "no"}));
        assert_eq!(s.program, r"C:\sd\sd-server.exe");
        assert_eq!(s.build, Build::Vulkan);
        assert_eq!(s.idle_minutes, Some(IDLE_MAX), "höchstens 60");
        assert_eq!(s.models_dir, "");
        if cfg!(windows) {
            assert_eq!(s.extra_dirs, vec![r"D:\a".to_string(), r"D:\b".to_string()], "doppelt ohne Groß-/Kleinschreibung");
        }
        assert!(s.memory_check, "nur ein echtes false schaltet aus");
        // Review 3.10.0: überlange Pfade fallen weg, viele Einträge werden erst gekürzt, dann geprüft
        let long = format!("D:\\{}", "x".repeat(MAX_DIR_LEN));
        let many: Vec<String> = (0..10_000).map(|i| format!("D:\\d{i}")).collect();
        let s = ImageGenSettings::from_value(&json!({"models_dir": long, "extra_dirs": [long, "D:\\ok"]}));
        assert_eq!((s.models_dir.as_str(), s.extra_dirs.clone()), ("", vec![r"D:\ok".to_string()]));
        let s = ImageGenSettings::from_value(&json!({"extra_dirs": many}));
        assert_eq!(s.extra_dirs.len(), MAX_EXTRA_DIRS);
        assert_eq!(s.extra_dirs[0], r"D:\d0");
        assert_eq!(ImageGenSettings::from_value(&json!({"idle_minutes": 0})).idle(), None, "0 = nie entladen");
        assert_eq!(ImageGenSettings::from_value(&json!({"build": "rocm"})).build, Build::Cpu, "Unbekanntes = CPU");
        assert_eq!(ImageGenSettings::from_value(&json!("x")), d);
        // Rundweg
        let s = ImageGenSettings { build: Build::Cuda, idle_minutes: Some(0), memory_check: false, reload_llm: false, backup_gallery: true, notify_done: true, ..Default::default() };
        let j = serde_json::to_value(&s).unwrap();
        assert_eq!(j, json!({"build": "cuda", "idle_minutes": 0, "memory_check": false, "reload_llm": false, "backup_gallery": true, "notify_done": true}));
        assert!(!ImageGenSettings::from_value(&json!({"notify_done": 1})).notify_done);
        assert!(!ImageGenSettings::from_value(&json!({"backup_gallery": "yes"})).backup_gallery, "nur ein echtes true");
        // #484: Agenten standardmäßig aus, nur ein echtes true schaltet ein
        assert!(!d.agents && !ImageGenSettings::from_value(&json!({"agents": 1})).agents);
        let a = ImageGenSettings { agents: true, ..Default::default() };
        assert_eq!(serde_json::to_value(&a).unwrap(), json!({"agents": true}));
        assert_eq!(ImageGenSettings::from_value(&json!({"agents": true})), a);
        // Wildcards: Standard aus, nur ein echtes true
        assert!(!d.wildcards && !ImageGenSettings::from_value(&json!({"wildcards": "yes"})).wildcards && ImageGenSettings::from_value(&json!({"wildcards": true})).wildcards);
        assert_eq!(ImageGenSettings::from_value(&j), s);
        assert_eq!(Build::Cuda.effective(), if cfg!(windows) { Build::Cuda } else { Build::Cpu });
    }

    #[test]
    fn the_models_root_defaults_to_the_data_folder_and_accepts_only_complete_paths() {
        let data = std::env::temp_dir().join("pd-data");
        let s = ImageGenSettings::default();
        assert_eq!(s.models_root(&data), data.join("models"));
        let rel = ImageGenSettings { models_dir: "models2".into(), ..Default::default() };
        assert_eq!(rel.models_root(&data), data.join("models"), "relativ = Standard");
        let abs = std::env::temp_dir().join("elsewhere");
        let own = ImageGenSettings { models_dir: abs.display().to_string(), extra_dirs: vec!["rel".into(), data.join("x").display().to_string()], ..Default::default() };
        assert_eq!(own.roots(&data), vec![abs, data.join("x")]);
    }
}
