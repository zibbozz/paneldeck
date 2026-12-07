//! Einstellungen für `llama-server` (#404): je Server (`llm_servers[].llamacpp`) und je Modell
//! (`llm_servers[].models[].llamacpp`), beide optional und additiv in `settings.json`. Es gibt **nur feste Felder** –
//! kein freies Argumentfeld. Gefährliche Optionen (`--tools`, `--agent`, `--mcp-*`, `--media-path`, `-hf`, URLs,
//! `--props`, `--lora`, `--slot-save-path`, `--connect`, `--rpc`, Web-Oberfläche …) gibt Paneldeck nie weiter; immer
//! dabei sind `--offline` und `--no-webui`. Die Umgebung des Kindprozesses wird von `LLAMA_*`, `HF_*` u. a. befreit
//! ([`scrub_env`]).
//!
//! ```json
//! { "kind": "llamacpp", "llamacpp": { "program": "", "model_dirs": ["D:\\models"], "max_loaded": 1, "idle_minutes": 10 },
//!   "models": [ { "name": "Llama-3.1-8B-Instruct-Q4_K_M", "context_length": 32768,
//!                 "llamacpp": { "file": "D:\\models\\Llama-3.1-8B-Instruct-Q4_K_M.gguf", "backend": "vulkan", "gpu_layers": "99",
//!                               "flash_attn": "on", "jinja": true } } ] }
//! ```
//!
//! Lesen ist je Feld tolerant (ein kaputtes Feld bekommt seinen Standard, der Rest bleibt); Standardwerte werden nicht
//! geschrieben.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Standard-Port von `llama-server` (geprüft an Build b12835: `--port PORT … (default: 9931)`).
pub const DEFAULT_PORT: u16 = 9931;
/// So viele Ports nach dem gewünschten werden probiert, wenn er belegt ist.
pub const PORT_TRIES: u16 = 100;
/// Standard-Kontext (`-c`), wenn der Nutzer keinen eigenen setzt (Entscheidung #404: 32K).
pub const DEFAULT_CTX: u32 = 32768;
/// Standard: so viele Modelle gleichzeitig geladen; höchstens [`MAX_LOADED`].
pub const DEFAULT_MAX_LOADED: u32 = 1;
pub const MAX_LOADED: u32 = 4;
/// Standard: nach so vielen Minuten ohne Anfrage entladen (0 = nie).
pub const DEFAULT_IDLE_MINUTES: u32 = 10;
pub const MAX_IDLE_MINUTES: u32 = 24 * 60;
/// Sicherheitsabstand für `llama-fit-params` (`-fitt`, MiB je Gerät): Standard und Grenzen (#409).
pub const DEFAULT_FIT_MARGIN_MIB: u32 = 1024;
pub const MIN_FIT_MARGIN_MIB: u32 = 256;
pub const MAX_FIT_MARGIN_MIB: u32 = 16384;
/// Stufen des Reglers für `-n` (höchstens so viele Tokens je Antwort).
pub const PREDICT_STEPS: [u32; 8] = [256, 512, 1024, 2048, 4096, 8192, 16384, 32768];
/// Erlaubte KV-Cache-Typen (`-ctk`/`-ctv`, laut `--help` von b12835).
pub const CACHE_TYPES: [&str; 10] = ["f16", "q8_0", "q4_0", "bf16", "f32", "q4_1", "q5_0", "q5_1", "iq4_nl", "f8_e4m3"];
/// Eingebaute Chat-Vorlagen (`--chat-template`, Liste aus `--help` von b12835; die tatsächlich vorhandenen liest
/// Paneldeck aus der Hilfe des gefundenen Programms).
pub const BUILTIN_TEMPLATES: &[&str] = &[
    "bailing", "bailing-think", "bailing2", "chatglm3", "chatglm4", "chatml", "command-r", "deepseek", "deepseek-ocr", "deepseek2", "deepseek3", "exaone-moe", "exaone3", "exaone4", "falcon3", "gemma", "gigachat", "glmedge", "gpt-oss", "granite", "granite-4.0", "granite-4.1", "grok-2", "hunyuan-dense", "hunyuan-moe", "hunyuan-vl", "kimi-k2", "llama2", "llama2-sys", "llama2-sys-bos", "llama2-sys-strip", "llama3", "llama4", "megrez", "minicpm", "mistral-v1", "mistral-v3", "mistral-v3-tekken", "mistral-v7", "mistral-v7-tekken", "monarch", "openchat", "orion", "pangu-embedded", "phi3", "phi4", "rwkv-world", "seed_oss", "smolvlm", "solar-open", "vicuna", "vicuna-orca", "yandex", "zephyr",
];
/// Sampling-Standards von llama.cpp (geprüft an `--help` von b12835).
pub const DEFAULT_TEMP: f32 = 0.8;
pub const DEFAULT_TOP_K: u32 = 40;
pub const DEFAULT_TOP_P: f32 = 0.95;
pub const DEFAULT_MIN_P: f32 = 0.05;
pub const DEFAULT_REPEAT_PENALTY: f32 = 1.0;

fn get<T: DeserializeOwned>(o: &serde_json::Map<String, Value>, k: &str, default: T) -> T {
    o.get(k).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or(default)
}

/// Welche Variante von llama.cpp ein Modell nutzt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum Backend {
    /// Wie die Build-Wahl des Servers ([`LlamaServerCfg::build`], Standard CPU; #482). Bis 3.8 hieß das „Automatisch“
    /// (Vulkan, wenn `--list-devices` ein Vulkan-Gerät meldete) – der gespeicherte Wert `auto` bleibt derselbe.
    #[default]
    Auto,
    Cpu,
    Vulkan,
    /// CUDA-Build: das CUDA-Paket (`llamacpp\cuda`, nur Windows, #482) oder ein selbst ausgepackter (`llamacpp\cuda13`
    /// bzw. `cuda12`).
    Cuda,
}

impl Backend {
    pub const ALL: [Backend; 4] = [Backend::Auto, Backend::Cpu, Backend::Vulkan, Backend::Cuda];

    pub fn as_str(self) -> &'static str {
        match self {
            Backend::Auto => "auto",
            Backend::Cpu => "cpu",
            Backend::Vulkan => "vulkan",
            Backend::Cuda => "cuda",
        }
    }

    pub fn parse(s: &str) -> Option<Backend> {
        Backend::ALL.into_iter().find(|b| b.as_str() == s)
    }

    pub fn is_auto(&self) -> bool {
        *self == Backend::Auto
    }

    /// Variante zur Build-Wahl des Servers (#482).
    pub fn from_build(b: crate::llm::gpu::Build) -> Backend {
        match b.effective() {
            crate::llm::gpu::Build::Cpu => Backend::Cpu,
            crate::llm::gpu::Build::Vulkan => Backend::Vulkan,
            crate::llm::gpu::Build::Cuda => Backend::Cuda,
        }
    }

    /// Wirksame Variante eines Modells: eigene, sonst („wie der Server“) die Build-Wahl des Servers (#482). CUDA außerhalb
    /// von Windows gibt es nicht (dann CPU).
    pub fn effective(self, build: crate::llm::gpu::Build) -> Backend {
        match self {
            Backend::Auto => Backend::from_build(build),
            Backend::Cuda if !cfg!(windows) => Backend::Cpu,
            b => b,
        }
    }
}

impl Serialize for Backend {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

/// Tolerant: Unbekanntes wird `auto`.
impl<'de> Deserialize<'de> for Backend {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Ok(v.as_str().and_then(Backend::parse).unwrap_or_default())
    }
}

/// `-ngl`: feste Zahl, `auto` oder `all`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuLayers {
    N(u32),
    Auto,
    All,
}

impl Default for GpuLayers {
    /// Entscheidung #404: 0 (nur CPU-Rechnung, Grafikspeicher nur auf Wunsch).
    fn default() -> Self {
        GpuLayers::N(0)
    }
}

impl GpuLayers {
    pub fn arg(self) -> String {
        match self {
            GpuLayers::N(n) => n.to_string(),
            GpuLayers::Auto => "auto".into(),
            GpuLayers::All => "all".into(),
        }
    }

    fn from_value(v: &Value) -> Option<GpuLayers> {
        match v {
            Value::Number(n) => n.as_u64().map(|n| GpuLayers::N(n.min(9999) as u32)),
            Value::String(s) => match s.trim() {
                "auto" => Some(GpuLayers::Auto),
                "all" => Some(GpuLayers::All),
                t => t.parse::<u32>().ok().map(|n| GpuLayers::N(n.min(9999))),
            },
            _ => None,
        }
    }
}

/// Experten (MoE) im Arbeitsspeicher (#409): `-ncmoe N` (die ersten N Schichten) oder `-cmoe` (alle). Fehlt der Wert,
/// rechnet `llama-fit-params` es aus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoeCpu {
    N(u32),
    All,
}

impl MoeCpu {
    fn from_value(v: &Value) -> Option<MoeCpu> {
        match v {
            Value::Number(n) => n.as_u64().map(|n| MoeCpu::N(n.min(9999) as u32)),
            Value::String(s) => match s.trim() {
                "all" => Some(MoeCpu::All),
                t => t.parse::<u32>().ok().map(|n| MoeCpu::N(n.min(9999))),
            },
            _ => None,
        }
    }
}

/// `-fa on|off|auto`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FlashAttn {
    /// Entscheidung #404: aus.
    #[default]
    Off,
    On,
    Auto,
}

impl FlashAttn {
    pub const ALL: [FlashAttn; 3] = [FlashAttn::Off, FlashAttn::On, FlashAttn::Auto];
    pub fn as_str(self) -> &'static str {
        match self {
            FlashAttn::Off => "off",
            FlashAttn::On => "on",
            FlashAttn::Auto => "auto",
        }
    }
    fn parse(s: &str) -> Option<FlashAttn> {
        FlashAttn::ALL.into_iter().find(|f| f.as_str() == s)
    }
}

/// Einstellungen eines Modells für `llama-server` (alles optional; `None`/leer = nicht übergeben bzw. Standard).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LlamaOpts {
    /// GGUF-Datei (bei geteilten Modellen der erste Teil).
    pub file: String,
    /// Bild-Projektor (`--mmproj`); leer = keiner. Nur ein Klick des Nutzers setzt ihn.
    pub mmproj: String,
    pub backend: Backend,
    pub gpu_layers: GpuLayers,
    pub flash_attn: FlashAttn,
    /// `--fit on|off` (Standard an).
    pub fit: bool,
    /// MoE-Experten im Arbeitsspeicher (`-ncmoe`/`-cmoe`); `None` = nicht übergeben (bei MoE-Modellen rechnet
    /// `llama-fit-params` es aus, #409).
    pub n_cpu_moe: Option<MoeCpu>,
    /// `-np` (Standard 1).
    pub parallel: Option<u32>,
    pub cache_type_k: Option<String>,
    pub cache_type_v: Option<String>,
    /// `-nkvo` (KV-Cache nicht in den Grafikspeicher).
    pub no_kv_offload: bool,
    /// `-n`: höchstens so viele Tokens je Antwort (`None` = nicht übergeben, llama.cpp: unbegrenzt).
    pub n_predict: Option<u32>,
    pub temp: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub min_p: Option<f32>,
    pub repeat_penalty: Option<f32>,
    /// `--jinja` (Standard aus: dann `--no-jinja`, das Modell bekommt keine Werkzeuge).
    pub jinja: bool,
    /// `--host 0.0.0.0` statt `127.0.0.1` (für alle im Netz erreichbar; nur nach Bestätigung).
    pub host_all: bool,
    /// Eigener Port (`None` = Standard von llama.cpp).
    pub port: Option<u16>,
    /// Genau diesen Port – belegt ist dann ein Fehler statt des nächsten freien.
    pub exact_port: bool,
    pub alias: String,
    /// API-Schlüssel als DPAPI-Blob (Base64, `llm::secret::protect`); leer = ohne.
    pub api_key: String,
    pub threads: Option<u32>,
    pub batch: Option<u32>,
    pub ubatch: Option<u32>,
    /// `--reasoning-budget` (-1 unbegrenzt, 0 = kein Nachdenken).
    pub reasoning_budget: Option<i32>,
    /// Eingebaute Chat-Vorlage (`--chat-template <name>`); leer = die aus der Datei.
    pub chat_template: String,
    /// Eigene Leerlaufzeit in Minuten (`None` = die des Servers, 0 = nie entladen).
    pub idle_minutes: Option<u32>,
    /// Einbettungs-Server (`--embedding`, #458): nur für die eigene Instanz der Wissensdatenbank, nie aus den
    /// Modell-Einstellungen.
    pub embedding: bool,
}

impl LlamaOpts {
    pub fn with_file(file: &str) -> Self {
        LlamaOpts { file: file.to_string(), fit: true, ..Default::default() }
    }

    /// Standardwerte (für „Standard“; Datei und Schlüssel bleiben).
    pub fn defaults_like(&self) -> Self {
        LlamaOpts { api_key: self.api_key.clone(), ..LlamaOpts::with_file(&self.file) }
    }

    pub fn sanitize(&mut self) {
        self.file = self.file.trim().to_string();
        self.mmproj = self.mmproj.trim().to_string();
        self.alias = self.alias.trim().chars().filter(|c| !c.is_control()).take(200).collect();
        self.parallel = self.parallel.map(|n| n.clamp(1, 64));
        self.n_predict = self.n_predict.filter(|n| *n > 0).map(|n| n.min(1 << 20));
        self.temp = self.temp.filter(|t| t.is_finite()).map(|t| t.clamp(0.0, 5.0));
        self.top_p = self.top_p.filter(|t| t.is_finite()).map(|t| t.clamp(0.0, 1.0));
        self.min_p = self.min_p.filter(|t| t.is_finite()).map(|t| t.clamp(0.0, 1.0));
        self.top_k = self.top_k.map(|k| k.min(100_000));
        self.repeat_penalty = self.repeat_penalty.filter(|t| t.is_finite()).map(|t| t.clamp(0.0, 5.0));
        self.cache_type_k = self.cache_type_k.take().filter(|t| CACHE_TYPES.contains(&t.as_str()));
        self.cache_type_v = self.cache_type_v.take().filter(|t| CACHE_TYPES.contains(&t.as_str()));
        self.port = self.port.filter(|p| *p > 0);
        self.threads = self.threads.filter(|n| *n > 0).map(|n| n.min(1024));
        self.batch = self.batch.filter(|n| *n > 0).map(|n| n.min(1 << 20));
        self.ubatch = self.ubatch.filter(|n| *n > 0).map(|n| n.min(1 << 20));
        self.reasoning_budget = self.reasoning_budget.map(|n| n.max(-1));
        // Nur Namen eingebauter Vorlagen (kein Jinja-Text, keine Datei).
        if !self.chat_template.is_empty() && !BUILTIN_TEMPLATES.contains(&self.chat_template.as_str()) {
            self.chat_template.clear();
        }
        self.idle_minutes = self.idle_minutes.map(|m| m.min(MAX_IDLE_MINUTES));
    }

    /// Stehen nur Standards (außer der Datei) drin?
    pub fn is_default(&self) -> bool {
        *self == self.defaults_like()
    }
}

impl Serialize for LlamaOpts {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(None)?;
        if !self.file.is_empty() {
            m.serialize_entry("file", &self.file)?;
        }
        if !self.mmproj.is_empty() {
            m.serialize_entry("mmproj", &self.mmproj)?;
        }
        if !self.backend.is_auto() {
            m.serialize_entry("backend", &self.backend)?;
        }
        if self.gpu_layers != GpuLayers::default() {
            m.serialize_entry("gpu_layers", &self.gpu_layers.arg())?;
        }
        if self.flash_attn != FlashAttn::default() {
            m.serialize_entry("flash_attn", self.flash_attn.as_str())?;
        }
        if !self.fit {
            m.serialize_entry("fit", &false)?;
        }
        match self.n_cpu_moe {
            Some(MoeCpu::N(n)) => m.serialize_entry("n_cpu_moe", &n)?,
            Some(MoeCpu::All) => m.serialize_entry("n_cpu_moe", "all")?,
            None => {}
        }
        macro_rules! opt {
            ($k:literal, $v:expr) => {
                if let Some(v) = &$v {
                    m.serialize_entry($k, v)?;
                }
            };
        }
        opt!("parallel", self.parallel);
        opt!("cache_type_k", self.cache_type_k);
        opt!("cache_type_v", self.cache_type_v);
        if self.no_kv_offload {
            m.serialize_entry("no_kv_offload", &true)?;
        }
        opt!("n_predict", self.n_predict);
        opt!("temp", self.temp);
        opt!("top_p", self.top_p);
        opt!("top_k", self.top_k);
        opt!("min_p", self.min_p);
        opt!("repeat_penalty", self.repeat_penalty);
        if self.jinja {
            m.serialize_entry("jinja", &true)?;
        }
        if self.host_all {
            m.serialize_entry("host_all", &true)?;
        }
        opt!("port", self.port);
        if self.exact_port {
            m.serialize_entry("exact_port", &true)?;
        }
        if !self.alias.is_empty() {
            m.serialize_entry("alias", &self.alias)?;
        }
        if !self.api_key.is_empty() {
            m.serialize_entry("api_key", &self.api_key)?;
        }
        opt!("threads", self.threads);
        opt!("batch", self.batch);
        opt!("ubatch", self.ubatch);
        opt!("reasoning_budget", self.reasoning_budget);
        if !self.chat_template.is_empty() {
            m.serialize_entry("chat_template", &self.chat_template)?;
        }
        opt!("idle_minutes", self.idle_minutes);
        m.end()
    }
}

/// Je Feld tolerant: ein unlesbares Feld bekommt seinen Standard. Sicherheitsrelevante Schalter (`host_all`) werden
/// nur von einem echten `true` eingeschaltet.
impl<'de> Deserialize<'de> for LlamaOpts {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let Some(o) = v.as_object() else { return Ok(LlamaOpts::with_file("")) };
        let mut x = LlamaOpts {
            file: get(o, "file", String::new()),
            mmproj: get(o, "mmproj", String::new()),
            backend: get(o, "backend", Backend::Auto),
            gpu_layers: o.get("gpu_layers").and_then(GpuLayers::from_value).unwrap_or_default(),
            flash_attn: o.get("flash_attn").and_then(|v| v.as_str()).and_then(FlashAttn::parse).unwrap_or_default(),
            fit: get(o, "fit", true),
            // nie aus den gespeicherten Einstellungen (nur die eigene Einbettungs-Instanz, #458)
            embedding: false,
            n_cpu_moe: o.get("n_cpu_moe").and_then(MoeCpu::from_value),
            parallel: get(o, "parallel", None),
            cache_type_k: get(o, "cache_type_k", None),
            cache_type_v: get(o, "cache_type_v", None),
            no_kv_offload: get(o, "no_kv_offload", false),
            n_predict: get(o, "n_predict", None),
            temp: get(o, "temp", None),
            top_p: get(o, "top_p", None),
            top_k: get(o, "top_k", None),
            min_p: get(o, "min_p", None),
            repeat_penalty: get(o, "repeat_penalty", None),
            jinja: get(o, "jinja", false),
            host_all: o.get("host_all") == Some(&Value::Bool(true)),
            port: get(o, "port", None),
            exact_port: get(o, "exact_port", false),
            alias: get(o, "alias", String::new()),
            api_key: get(o, "api_key", String::new()),
            threads: get(o, "threads", None),
            batch: get(o, "batch", None),
            ubatch: get(o, "ubatch", None),
            reasoning_budget: get(o, "reasoning_budget", None),
            chat_template: get(o, "chat_template", String::new()),
            idle_minutes: get(o, "idle_minutes", None),
        };
        x.sanitize();
        Ok(x)
    }
}

/// Einstellungen eines llama.cpp-Servers (Programm, Modellordner, Grenzen).
#[derive(Clone, Debug, PartialEq)]
pub struct LlamaServerCfg {
    /// Eigener Pfad zu `llama-server(.exe)`; leer = mitgelieferte Komponente, sonst PATH.
    pub program: String,
    /// Vom Nutzer gewählte Modellordner (samt Unterordnern durchsucht).
    pub model_dirs: Vec<String>,
    /// So viele Modelle gleichzeitig (1–4; `None` = 1).
    pub max_loaded: Option<u32>,
    /// Leerlaufzeit in Minuten (`None` = 10, 0 = nie).
    pub idle_minutes: Option<u32>,
    /// Sicherheitsabstand je Gerät für die genaue Speicher-Vorschau in MiB (`None` = 1024; 256–16384, #409).
    pub fit_margin_mib: Option<u32>,
    /// Genaue Speicher-Vorschau mit `llama-fit-params` (Standard an; nur `false` wird geschrieben, #409).
    pub fit_preview: bool,
    /// Vorschau rechnet nach 3 s Ruhe von selbst neu (Standard aus: nur auf „Neu berechnen“; nur `true` wird geschrieben, #515).
    pub fit_auto: bool,
    /// Build-Wahl (#482): CPU (Standard), Vulkan oder CUDA (nur Windows). Gilt für Modelle mit Variante „wie der Server“;
    /// fehlt der gewählte Build, startet der CPU-Build mit Hinweis. Nur geschrieben, wenn nicht CPU (`"build": "cuda"`).
    pub build: crate::llm::gpu::Build,
}

impl Default for LlamaServerCfg {
    fn default() -> Self {
        LlamaServerCfg { program: String::new(), model_dirs: Vec::new(), max_loaded: None, idle_minutes: None, fit_margin_mib: None, fit_preview: true, fit_auto: false, build: crate::llm::gpu::Build::default() }
    }
}

impl LlamaServerCfg {
    /// Sicherheitsabstand in MiB (gesetzt oder Standard, begrenzt).
    pub fn fit_margin(&self) -> u32 {
        self.fit_margin_mib.unwrap_or(DEFAULT_FIT_MARGIN_MIB).clamp(MIN_FIT_MARGIN_MIB, MAX_FIT_MARGIN_MIB)
    }

    pub fn max_loaded(&self) -> u32 {
        self.max_loaded.unwrap_or(DEFAULT_MAX_LOADED).clamp(1, MAX_LOADED)
    }

    pub fn idle_minutes(&self) -> u32 {
        self.idle_minutes.unwrap_or(DEFAULT_IDLE_MINUTES).min(MAX_IDLE_MINUTES)
    }

    pub fn sanitize(&mut self) {
        self.program = self.program.trim().to_string();
        let mut seen = std::collections::HashSet::new();
        self.model_dirs = std::mem::take(&mut self.model_dirs).into_iter().map(|d| d.trim().to_string()).filter(|d| !d.is_empty() && seen.insert(d.to_lowercase())).take(64).collect();
        self.max_loaded = self.max_loaded.map(|n| n.clamp(1, MAX_LOADED));
        self.idle_minutes = self.idle_minutes.map(|m| m.min(MAX_IDLE_MINUTES));
        self.fit_margin_mib = self.fit_margin_mib.map(|m| m.clamp(MIN_FIT_MARGIN_MIB, MAX_FIT_MARGIN_MIB)).filter(|m| *m != DEFAULT_FIT_MARGIN_MIB);
    }

    pub fn is_default(&self) -> bool {
        *self == LlamaServerCfg::default()
    }
}

impl Serialize for LlamaServerCfg {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(None)?;
        if !self.program.is_empty() {
            m.serialize_entry("program", &self.program)?;
        }
        if !self.model_dirs.is_empty() {
            m.serialize_entry("model_dirs", &self.model_dirs)?;
        }
        if let Some(n) = self.max_loaded {
            m.serialize_entry("max_loaded", &n)?;
        }
        if let Some(n) = self.idle_minutes {
            m.serialize_entry("idle_minutes", &n)?;
        }
        if let Some(n) = self.fit_margin_mib {
            m.serialize_entry("fit_margin_mib", &n)?;
        }
        if !self.fit_preview {
            m.serialize_entry("fit_preview", &false)?;
        }
        if self.fit_auto {
            m.serialize_entry("fit_auto", &true)?;
        }
        if self.build != crate::llm::gpu::Build::default() {
            m.serialize_entry("build", &self.build)?;
        }
        m.end()
    }
}

impl<'de> Deserialize<'de> for LlamaServerCfg {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let Some(o) = v.as_object() else { return Ok(LlamaServerCfg::default()) };
        let dirs: Vec<String> = o.get("model_dirs").and_then(|d| d.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let mut c = LlamaServerCfg { program: get(o, "program", String::new()), model_dirs: dirs, max_loaded: get(o, "max_loaded", None), idle_minutes: get(o, "idle_minutes", None), fit_margin_mib: get(o, "fit_margin_mib", None), fit_preview: get(o, "fit_preview", true), fit_auto: get(o, "fit_auto", false), build: get(o, "build", crate::llm::gpu::Build::default()) };
        c.sanitize();
        Ok(c)
    }
}

/// Was das gefundene Programm kann (aus `--help`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Features {
    pub flags: std::collections::BTreeSet<String>,
    /// `-fa` nimmt `on|off|auto` (neuere Builds); ältere kennen nur den Schalter `-fa`.
    pub fa_value: bool,
    /// Eingebaute Chat-Vorlagen laut Hilfe.
    pub templates: Vec<String>,
}

impl Features {
    pub fn has(&self, flag: &str) -> bool {
        self.flags.contains(flag)
    }
}

/// Liest die Optionen aus der Ausgabe von `llama-server --help`.
pub fn parse_help(text: &str) -> Features {
    let mut f = Features::default();
    let mut tpl = false;
    for line in text.lines() {
        let t = line.trim_start();
        // Kopf einer Option: beginnt mit `-`; alle Namen bis zur Beschreibung (zwei Leerzeichen).
        if line.starts_with('-') {
            tpl = false;
            // Spalten sind durch mindestens zwei Leerzeichen getrennt: Namen, solange die Spalte mit `-` beginnt.
            let head = line.split("  ").map(str::trim).filter(|c| !c.is_empty()).take_while(|c| c.starts_with('-')).collect::<Vec<_>>().join(" ");
            for tok in head.split([',', ' ']) {
                let tok = tok.trim();
                if tok.starts_with('-') && tok.len() > 1 && tok[1..].chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                    f.flags.insert(tok.to_string());
                }
            }
            if head.contains("--flash-attn") && head.contains("on|off") {
                f.fa_value = true;
            }
        }
        if t.contains("list of built-in templates:") {
            tpl = true;
            continue;
        }
        if tpl {
            if t.starts_with("(env:") || t.is_empty() {
                tpl = false;
                continue;
            }
            for name in t.split(',') {
                let n = name.trim();
                if !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) && !f.templates.iter().any(|x| x == n) {
                    f.templates.push(n.to_string());
                }
            }
        }
    }
    f
}

/// Wert für `--cors-origins` (laut `--help` von b12835: „special value 'localhost', only allow same-origin requests“).
pub const CORS_ORIGINS: &str = "localhost";

/// Optionen, ohne die Paneldeck `llama-server` nicht startet (Version zu alt).
pub const REQUIRED: [&str; 6] = ["--host", "--port", "--ctx-size", "--offline", "--log-colors", "--n-gpu-layers"];

/// Fehlende Pflicht-Optionen (leer = passt). Die Web-Oberfläche muss sich abschalten lassen.
pub fn missing_features(f: &Features) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = REQUIRED.iter().copied().filter(|r| !f.has(r)).collect();
    if !f.has("--no-webui") && !f.has("--no-ui") {
        v.push("--no-webui");
    }
    v
}

/// Alles, was für die Befehlszeile nötig ist.
#[derive(Clone, Debug)]
pub struct ArgInput<'a> {
    pub opts: &'a LlamaOpts,
    /// Kontext (`-c`), schon aufgelöst (eigene Angabe oder Standard).
    pub ctx: u32,
    pub port: u16,
    /// Mit CPU starten, auch wenn das Programm GPUs kann (`-dev none`).
    pub cpu_only: bool,
    /// Leerer Ordner für `--video-ffmpeg-dir` (leer = nicht übergeben): llama-server startet dann kein ffmpeg/ffprobe aus
    /// dem PATH.
    pub no_ffmpeg_dir: &'a str,
}

/// Argumente für `llama-server` aus den festen Feldern. Nie dabei: Schlüssel (geht über `LLAMA_API_KEY` in der
/// Umgebung, damit er nicht in der Prozessliste steht) und jede Option, die Dateien, Netz oder Werkzeuge öffnet.
pub fn build_args(input: &ArgInput, f: &Features) -> Vec<String> {
    let o = input.opts;
    let mut a: Vec<String> = Vec::new();
    let mut push = |k: &str, v: Option<String>| {
        a.push(k.to_string());
        if let Some(v) = v {
            a.push(v);
        }
    };
    push("-m", Some(o.file.clone()));
    if !o.mmproj.is_empty() {
        push("--mmproj", Some(o.mmproj.clone()));
    }
    push("--host", Some(if o.host_all { "0.0.0.0" } else { "127.0.0.1" }.into()));
    push("--port", Some(input.port.to_string()));
    push("--offline", None);
    if o.embedding {
        push("--embedding", None);
    }
    push(if f.has("--no-webui") { "--no-webui" } else { "--no-ui" }, None);
    push("--log-colors", Some("off".into()));
    // Prompts anderer Programme auf diesem Rechner nicht über `/slots` lesbar machen.
    if f.has("--no-slots") {
        push("--no-slots", None);
    }
    // CORS: llama-server erlaubt sonst jede Herkunft (`*`) samt Anmeldedaten – jede Webseite im Browser könnte das Modell
    // nutzen und `/props` (Modellpfad) lesen. `localhost` = nur Anfragen derselben Herkunft (Programme wie Paneldeck
    // schicken keine `Origin`-Kopfzeile und sind nicht betroffen). Kein verborgener API-Schlüssel (andere Programme des
    // Nutzers sollen den Port weiter nutzen können).
    if f.has("--cors-origins") {
        push("--cors-origins", Some(CORS_ORIGINS.into()));
    }
    if f.has("--no-cors-credentials") {
        push("--no-cors-credentials", None);
    }
    // Videos: kein ffmpeg/ffprobe aus dem PATH (leerer eigener Ordner).
    if f.has("--video-ffmpeg-dir") && !input.no_ffmpeg_dir.is_empty() {
        push("--video-ffmpeg-dir", Some(input.no_ffmpeg_dir.to_string()));
    }
    push("-c", Some(input.ctx.to_string()));
    push("-ngl", Some(if input.cpu_only { "0".into() } else { o.gpu_layers.arg() }));
    if input.cpu_only && f.has("--device") {
        push("-dev", Some("none".into()));
    }
    // MoE-Experten im Arbeitsspeicher (#409): nur, was das Programm kennt.
    match o.n_cpu_moe {
        Some(MoeCpu::All) if f.has("--cpu-moe") => push("-cmoe", None),
        Some(MoeCpu::N(n)) if f.has("--n-cpu-moe") => push("-ncmoe", Some(n.to_string())),
        _ => {}
    }
    if f.fa_value {
        push("-fa", Some(o.flash_attn.as_str().into()));
    } else if o.flash_attn == FlashAttn::On && f.has("--flash-attn") {
        push("-fa", None);
    }
    if f.has("--fit") {
        push("--fit", Some(if o.fit { "on" } else { "off" }.into()));
    }
    push("-np", Some(o.parallel.unwrap_or(1).to_string()));
    if let Some(t) = &o.cache_type_k {
        push("-ctk", Some(t.clone()));
    }
    if let Some(t) = &o.cache_type_v {
        push("-ctv", Some(t.clone()));
    }
    if o.no_kv_offload {
        push("-nkvo", None);
    }
    if let Some(n) = o.n_predict {
        push("-n", Some(n.to_string()));
    }
    // Sampling nur, wenn der Nutzer selbst einen Wert gesetzt hat.
    if let Some(v) = o.temp {
        push("--temp", Some(fmt_f(v)));
    }
    if let Some(v) = o.top_p {
        push("--top-p", Some(fmt_f(v)));
    }
    if let Some(v) = o.top_k {
        push("--top-k", Some(v.to_string()));
    }
    if let Some(v) = o.min_p {
        push("--min-p", Some(fmt_f(v)));
    }
    if let Some(v) = o.repeat_penalty {
        push("--repeat-penalty", Some(fmt_f(v)));
    }
    // Jinja: neuere Builds haben es standardmäßig an, ältere aus.
    if o.jinja {
        if f.has("--jinja") {
            push("--jinja", None);
        }
    } else if f.has("--no-jinja") {
        push("--no-jinja", None);
    }
    if !o.alias.is_empty() {
        push("-a", Some(o.alias.clone()));
    }
    if let Some(n) = o.threads {
        push("-t", Some(n.to_string()));
    }
    if let Some(n) = o.batch {
        push("-b", Some(n.to_string()));
    }
    if let Some(n) = o.ubatch {
        push("-ub", Some(n.to_string()));
    }
    if let Some(n) = o.reasoning_budget.filter(|_| f.has("--reasoning-budget")) {
        push("--reasoning-budget", Some(n.to_string()));
    }
    if !o.chat_template.is_empty() && f.has("--chat-template") && (f.templates.is_empty() || f.templates.iter().any(|t| *t == o.chat_template)) {
        push("--chat-template", Some(o.chat_template.clone()));
    }
    a
}

fn fmt_f(v: f32) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() { "0".into() } else { s.to_string() }
}

/// Optionen, die Paneldeck nie übergibt (Prüfung in den Tests: keine davon in [`build_args`]).
#[cfg(test)]
pub const FORBIDDEN: &[&str] = &[
    "--tools", "--agent", "-ag", "--ui-agent", "--mcp-servers-config", "--mcp-servers-json", "--ui-mcp-proxy", "--webui-mcp-proxy", "--media-path", "--media-allow-private-urls", "-hf", "-hfr", "--hf-repo", "-hff", "--hf-file", "-hft", "--hf-token", "-mu", "--model-url", "-mmu", "--mmproj-url", "--props", "--lora", "--lora-scaled", "--slot-save-path", "--connect", "--connect-code", "--rpc", "--path", "--api-key", "--api-key-file", "--metrics", "--allow-unauthenticated-tools", "--tools-runtime", "--cors-methods", "--cors-headers", "--cors-credentials", "--webui", "--ui", "--models-dir", "--models-preset", "--chat-template-file", "--log-file",
];

/// Ist diese Umgebungsvariable für den Kindprozess tabu? (`LLAMA_ARG_*` würde Optionen setzen, `LLAMA_API_KEY`
/// einen Schlüssel, `HF_*`/`HUGGINGFACE_*` Downloads und Tokens, `MTMD_*` Geräte.)
pub fn scrubbed_env(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    n.starts_with("LLAMA_") || n.starts_with("HF_") || n.starts_with("HUGGINGFACE_") || n.starts_with("MTMD_")
}

/// Namen der Variablen aus `vars`, die entfernt werden.
#[cfg(test)]
pub fn scrub_env<'a>(vars: impl Iterator<Item = &'a str>) -> Vec<String> {
    vars.filter(|n| scrubbed_env(n)).map(str::to_string).collect()
}

/// Woher der angezeigte Sampling-Wert kommt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Own,
    Model,
    LlamaCpp,
}

/// Wirksamer Wert eines Sampling-Felds: eigener > Empfehlung im GGUF > Standard von llama.cpp.
pub fn effective<T: Copy>(own: Option<T>, model: Option<T>, llama: T) -> (T, Source) {
    match (own, model) {
        (Some(v), _) => (v, Source::Own),
        (None, Some(m)) => (m, Source::Model),
        _ => (llama, Source::LlamaCpp),
    }
}

/// Kontext (`-c`), mit dem gestartet wird: eigene Angabe, sonst [`DEFAULT_CTX`] – höchstens so lang wie das Modell
/// trainiert ist (mehr kostet nur Speicher).
pub fn start_ctx(own: Option<u32>, model_max: Option<u64>) -> u32 {
    match own {
        Some(c) => c,
        None => model_max.map_or(DEFAULT_CTX, |m| DEFAULT_CTX.min(m.min(u32::MAX as u64) as u32).max(256)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOFF: &str = r"C:\data\llamacpp-work\no-ffmpeg";

    fn help() -> Features {
        parse_help(include_str!("testdata/help-b12835.txt"))
    }

    #[test]
    fn help_of_the_pinned_build_has_every_flag_paneldeck_needs() {
        let f = help();
        assert!(missing_features(&f).is_empty(), "{:?}", missing_features(&f));
        for k in ["--no-jinja", "--jinja", "--fit", "--no-slots", "--device", "-dev", "-ngl", "-fa", "--reasoning-budget", "--chat-template", "-ctk", "-nkvo", "--mmproj", "-a", "--no-webui", "--cors-origins", "--no-cors-credentials", "--video-ffmpeg-dir"] {
            assert!(f.has(k), "{k}");
        }
        assert!(f.fa_value);
        assert!(f.templates.iter().any(|t| t == "chatml") && f.templates.iter().any(|t| t == "zephyr"), "{:?}", f.templates);
        for t in &f.templates {
            assert!(BUILTIN_TEMPLATES.contains(&t.as_str()), "neue eingebaute Vorlage {t} in BUILTIN_TEMPLATES ergänzen");
        }
        // alter Build ohne die Pflicht-Optionen
        let old = parse_help("-m,    --model FNAME   model path\n--port PORT   port\n");
        assert!(missing_features(&old).contains(&"--offline"));
    }

    #[test]
    fn default_args_follow_the_decisions_and_never_contain_dangerous_options() {
        let f = help();
        let o = LlamaOpts::with_file(r"D:\m\model.gguf");
        let a = build_args(&ArgInput { opts: &o, ctx: 32768, port: 9931, cpu_only: false, no_ffmpeg_dir: NOFF }, &f);
        let s = a.join(" ");
        for want in ["-m D:\\m\\model.gguf", "--host 127.0.0.1", "--port 9931", "--offline", "--no-webui", "--log-colors off", "--no-slots", "-c 32768", "-ngl 0", "-fa off", "--fit on", "-np 1", "--no-jinja", "--cors-origins localhost", "--no-cors-credentials", "--video-ffmpeg-dir C:\\data\\llamacpp-work\\no-ffmpeg"] {
            assert!(s.contains(want), "{want} fehlt in {s}");
        }
        // CORS nur mit dem festen Wert (nie `*`).
        let i = a.iter().position(|x| x == "--cors-origins").unwrap();
        assert_eq!(a[i + 1], CORS_ORIGINS);
        for not in ["-ctk", "-ctv", "-nkvo", "--mmproj", "--temp", "--top-p", "--top-k", "--min-p", "--repeat-penalty", "-n ", "-a ", "-dev"] {
            assert!(!s.contains(not), "{not} in {s}");
        }
        // Alles eingeschaltet: trotzdem keine verbotene Option, kein Schlüssel.
        let o = LlamaOpts {
            mmproj: r"D:\m\mmproj.gguf".into(),
            gpu_layers: GpuLayers::All,
            flash_attn: FlashAttn::On,
            fit: false,
            parallel: Some(2),
            cache_type_k: Some("q8_0".into()),
            cache_type_v: Some("q4_0".into()),
            no_kv_offload: true,
            n_predict: Some(1024),
            temp: Some(0.25),
            top_p: Some(0.9),
            top_k: Some(30),
            min_p: Some(0.1),
            repeat_penalty: Some(1.1),
            jinja: true,
            host_all: true,
            port: Some(8000),
            alias: "my-model".into(),
            api_key: "BLOB".into(),
            threads: Some(8),
            batch: Some(1024),
            ubatch: Some(256),
            reasoning_budget: Some(0),
            chat_template: "chatml".into(),
            ..LlamaOpts::with_file(r"D:\m\model.gguf")
        };
        let a = build_args(&ArgInput { opts: &o, ctx: 8192, port: 8000, cpu_only: false, no_ffmpeg_dir: NOFF }, &f);
        let s = a.join(" ");
        for want in ["--mmproj D:\\m\\mmproj.gguf", "--host 0.0.0.0", "-ngl all", "-fa on", "--fit off", "-np 2", "-ctk q8_0", "-ctv q4_0", "-nkvo", "-n 1024", "--temp 0.25", "--top-p 0.9", "--top-k 30", "--min-p 0.1", "--repeat-penalty 1.1", "--jinja", "-a my-model", "-t 8", "-b 1024", "-ub 256", "--reasoning-budget 0", "--chat-template chatml"] {
            assert!(s.contains(want), "{want} fehlt in {s}");
        }
        assert!(!s.contains("--no-jinja") && !s.contains("BLOB"));
        for x in &a {
            assert!(!FORBIDDEN.contains(&x.as_str()), "verbotene Option {x}");
        }
        // CPU erzwingen
        let a = build_args(&ArgInput { opts: &o, ctx: 8192, port: 8000, cpu_only: true, no_ffmpeg_dir: "" }, &f);
        let s = a.join(" ");
        assert!(s.contains("-ngl 0") && s.contains("-dev none"), "{s}");
        assert!(!s.contains("--video-ffmpeg-dir") && s.contains("--cors-origins localhost"), "ohne leeren Ordner kein --video-ffmpeg-dir: {s}");
        // Alter Build: `-fa` nur als Schalter, kein `--fit`, Jinja standardmäßig aus.
        let old = parse_help("-m, --model F  x\n--host H  x\n--port P  x\n-c, --ctx-size N  x\n--offline  x\n--log-colors  x\n-ngl, --n-gpu-layers N  x\n-fa, --flash-attn  x\n--jinja  x\n--no-webui  x\n");
        let a = build_args(&ArgInput { opts: &LlamaOpts::with_file("m.gguf"), ctx: 4096, port: 1, cpu_only: false, no_ffmpeg_dir: "x" }, &old).join(" ");
        assert!(!a.contains("-fa") && !a.contains("--fit") && !a.contains("jinja") && !a.contains("--no-slots") && !a.contains("cors") && !a.contains("ffmpeg"), "nur Optionen, die das Programm kennt: {a}");
    }

    #[test]
    fn settings_are_optional_tolerant_and_defaults_are_not_written() {
        let o = LlamaOpts::with_file("x.gguf");
        assert_eq!(serde_json::to_value(&o).unwrap(), serde_json::json!({"file": "x.gguf"}));
        let back: LlamaOpts = serde_json::from_value(serde_json::json!({"file": "x.gguf"})).unwrap();
        assert_eq!(back, o);
        // kaputte Felder: Standard, der Rest bleibt
        let j = serde_json::json!({"file": "x.gguf", "backend": "warp", "gpu_layers": "lots", "flash_attn": 3, "port": "abc", "jinja": "yes", "host_all": "true", "cache_type_k": "q9", "chat_template": "{{ evil }}", "temp": 99, "parallel": 0, "idle_minutes": 0});
        let x: LlamaOpts = serde_json::from_value(j).unwrap();
        assert_eq!((x.backend, x.gpu_layers, x.flash_attn, x.port, x.jinja, x.host_all), (Backend::Auto, GpuLayers::N(0), FlashAttn::Off, None, false, false));
        assert_eq!((x.cache_type_k, x.chat_template.as_str(), x.temp, x.parallel, x.idle_minutes), (None, "", Some(5.0), Some(1), Some(0)));
        let full = LlamaOpts { backend: Backend::Vulkan, gpu_layers: GpuLayers::N(99), flash_attn: FlashAttn::Auto, jinja: true, host_all: true, idle_minutes: Some(0), ..LlamaOpts::with_file("y.gguf") };
        let j = serde_json::to_value(&full).unwrap();
        assert_eq!(j["gpu_layers"], "99");
        assert_eq!(serde_json::from_value::<LlamaOpts>(j).unwrap(), full);
        assert!(LlamaOpts::with_file("z").is_default() && !full.is_default());
        // Server
        let c: LlamaServerCfg = serde_json::from_value(serde_json::json!({"program": " C:\\llama\\llama-server.exe ", "model_dirs": ["D:\\m", "d:\\M", 5, ""], "max_loaded": 9, "idle_minutes": "x"})).unwrap();
        assert_eq!((c.program.as_str(), c.model_dirs.len(), c.max_loaded(), c.idle_minutes()), (r"C:\llama\llama-server.exe", 1, 4, 10));
        assert_eq!(serde_json::to_value(LlamaServerCfg::default()).unwrap(), serde_json::json!({}));
        // Build-Wahl (#482): Standard CPU (nicht geschrieben), Unbekanntes = CPU, andere Werte bleiben erhalten
        use crate::llm::gpu::Build;
        assert_eq!(c.build, Build::Cpu);
        for b in [Build::Vulkan, Build::Cuda] {
            let x = LlamaServerCfg { build: b, ..Default::default() };
            let j = serde_json::to_value(&x).unwrap();
            assert_eq!(j, serde_json::json!({ "build": b.as_str() }));
            assert_eq!(serde_json::from_value::<LlamaServerCfg>(j).unwrap().build, b);
        }
        assert_eq!(serde_json::from_value::<LlamaServerCfg>(serde_json::json!({"build": "rocm"})).unwrap().build, Build::Cpu);
        // Variante „wie der Server“ folgt der Build-Wahl, eine eigene Variante gilt
        assert_eq!(Backend::Auto.effective(Build::Cpu), Backend::Cpu);
        assert_eq!(Backend::Auto.effective(Build::Vulkan), Backend::Vulkan);
        assert_eq!(Backend::Auto.effective(Build::Cuda), if cfg!(windows) { Backend::Cuda } else { Backend::Cpu });
        assert_eq!(Backend::Vulkan.effective(Build::Cuda), Backend::Vulkan);
        assert_eq!(Backend::Cpu.effective(Build::Vulkan), Backend::Cpu);
        assert_eq!(Backend::Cuda.effective(Build::Cpu), if cfg!(windows) { Backend::Cuda } else { Backend::Cpu });
    }

    #[test]
    fn environment_is_scrubbed_and_sampling_shows_its_source() {
        let env = ["PATH", "LLAMA_ARG_TOOLS", "llama_arg_agent", "LLAMA_API_KEY", "HF_TOKEN", "HUGGINGFACE_HUB_CACHE", "LLAMA_CACHE", "MTMD_BACKEND_DEVICE", "CUDA_VISIBLE_DEVICES", "GGML_VK_VISIBLE_DEVICES"];
        let gone = scrub_env(env.iter().copied());
        assert_eq!(gone, ["LLAMA_ARG_TOOLS", "llama_arg_agent", "LLAMA_API_KEY", "HF_TOKEN", "HUGGINGFACE_HUB_CACHE", "LLAMA_CACHE", "MTMD_BACKEND_DEVICE"]);
        assert_eq!(effective(Some(0.2), Some(0.6), DEFAULT_TEMP), (0.2, Source::Own));
        assert_eq!(effective(None, Some(0.6), DEFAULT_TEMP), (0.6, Source::Model));
        assert_eq!(effective::<f32>(None, None, DEFAULT_TEMP), (0.8, Source::LlamaCpp));
        assert_eq!(start_ctx(None, None), 32768);
        assert_eq!(start_ctx(None, Some(8192)), 8192, "nie mehr als das Modell kann");
        assert_eq!(start_ctx(None, Some(131072)), 32768);
        assert_eq!(start_ctx(Some(65536), Some(8192)), 65536, "eigene Angabe gilt");
        assert_eq!(fmt_f(0.95), "0.95");
        assert_eq!(fmt_f(1.0), "1");
    }
}
