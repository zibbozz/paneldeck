//! Parameter eines Bildauftrags (#483): Basisfelder (Prompt, Negativ-Prompt, Größe, Schritte, CFG, Seed, Anzahl) und
//! „Erweitert“ (Sampler, Scheduler, Clip-Skip, VAE, LoRAs, Tiling). Prüfung mit Meldung je Feld, Anfrage an sd-server
//! (`POST /sdcpp/v1/img_gen`), A1111-kompatibler Infotext (`parameters`) zum Schreiben und Lesen – damit lassen sich auch
//! Bilder aus A1111 hineinziehen und ihre Parameter übernehmen.
//!
//! Gespeichert (PNG-Block `paneldeck`, Galerie, „Werte je Modell“) wird [`GenParams`] als JSON; alle Felder sind
//! optional und tolerant (fehlend = Standard), damit ältere und neuere Fassungen sich lesen.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Größte Kantenlänge (sd-server prüft selbst noch einmal).
pub const MAX_SIDE: u32 = 4096;
pub const MIN_SIDE: u32 = 64;
pub const MAX_STEPS: u32 = 150;
pub const MAX_BATCH: u32 = 8;
pub const MAX_VARIANTS: u32 = 16;
pub const MAX_LORAS: usize = 16;
/// Längster Prompt in Zeichen.
pub const MAX_PROMPT: usize = 20_000;

/// Art des Auftrags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Txt2img,
    Img2img,
    Inpaint,
    /// Ein vorhandenes Bild mit einem ESRGAN-Modell vergrößern (läuft über `sd-cli -M upscale`).
    Upscale,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Txt2img => "txt2img",
            Mode::Img2img => "img2img",
            Mode::Inpaint => "inpaint",
            Mode::Upscale => "upscale",
        }
    }

    pub fn label(self, lang: crate::state::Lang) -> &'static str {
        match self {
            Mode::Txt2img => lang.t("Text → Bild", "Text → image"),
            Mode::Img2img => "img2img",
            Mode::Inpaint => "Inpaint",
            Mode::Upscale => lang.t("Hochskalieren", "Upscale"),
        }
    }

    /// Braucht ein Eingabebild.
    pub fn needs_image(self) -> bool {
        self != Mode::Txt2img
    }
}

/// Eine LoRA mit Stärke. `rel` = Pfad relativ zum LoRA-Ordner (mit `/`), wie ihn die Suche liefert.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoraRef {
    pub rel: String,
    #[serde(default = "one")]
    pub strength: f32,
}

fn one() -> f32 {
    1.0
}

/// Alle Parameter eines Auftrags.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GenParams {
    pub mode: Mode,
    /// Bildmodell: vollständiger Pfad der Datei (leer bei `Upscale`).
    pub model: String,
    pub prompt: String,
    pub negative: String,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub cfg: f32,
    /// Feste Zahl oder -1 = zufällig (wird vor dem Start festgelegt und gespeichert).
    pub seed: i64,
    /// Bilder je Durchgang (sd.cpp `batch_count`).
    pub batch: u32,
    /// Durchgänge mit fortlaufendem Seed („N Varianten“).
    pub variants: u32,
    // --- Erweitert
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampler: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduler: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip_skip: Option<i32>,
    /// Eigenes VAE: vollständiger Pfad (leer = das im Modell); geht beim Start an sd-server (`--vae`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub vae: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub loras: Vec<LoraRef>,
    /// VAE in Kacheln rechnen (weniger Speicher bei großen Bildern).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tiling: bool,
    /// Flux: eingebaute Führung (distilled guidance).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guidance: Option<f32>,
    // --- img2img / Inpaint / Hochskalieren
    /// Stärke der Veränderung bei img2img/Inpaint (0–1).
    pub strength: f32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub init_image: String,
    /// Maske (weiß = neu malen) bei Inpaint.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mask_image: String,
    /// ESRGAN-Modell (vollständiger Pfad) für `Upscale`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub upscaler: String,
    /// Wie oft das ESRGAN-Modell läuft (1–4).
    pub upscale_repeats: u32,
    // --- Welle 2 (#484)
    /// Eigene Text-Encoder (Flux/SD3 ohne eigene; leer = automatisch aus dem Ordner `text_encoders`).
    #[serde(skip_serializing_if = "super::encoders::Encoders::is_empty")]
    pub encoders: super::encoders::Encoders,
    /// ControlNet für die Erzeugung.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control: Option<super::control::Control>,
    /// Stufen nach dem Erzeugen (Hochskalieren, Hires-Durchgang, Details).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain: Option<super::chain::Chain>,
}

impl Default for GenParams {
    fn default() -> Self {
        GenParams {
            mode: Mode::Txt2img,
            model: String::new(),
            prompt: String::new(),
            negative: String::new(),
            width: 512,
            height: 512,
            steps: 20,
            cfg: 7.0,
            seed: -1,
            batch: 1,
            variants: 1,
            sampler: None,
            scheduler: None,
            clip_skip: None,
            vae: String::new(),
            loras: Vec::new(),
            tiling: false,
            guidance: None,
            strength: 0.75,
            init_image: String::new(),
            mask_image: String::new(),
            upscaler: String::new(),
            upscale_repeats: 1,
            encoders: Default::default(),
            control: None,
            chain: None,
        }
    }
}

/// Ein ungültiges Feld (für die rote Umrandung samt Text unter dem Feld).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamError {
    NoModel,
    NoPrompt,
    PromptTooLong,
    Size,
    Steps,
    Cfg,
    Batch,
    Variants,
    Strength,
    NoInitImage,
    NoMask,
    NoUpscaler,
    Repeats,
    Loras,
    LoraStrength(String),
    /// ControlNet ohne Modell bzw. ohne Steuerbild (#484).
    NoControlModel,
    NoControlImage,
    ControlStrength,
    /// Fehler einer Stufe der Kette (#484).
    Chain(super::chain::ChainError),
}

impl ParamError {
    /// Feld, zu dem die Meldung gehört (Schlüssel wie in [`GenParams`]).
    pub fn field(&self) -> &'static str {
        match self {
            ParamError::NoModel => "model",
            ParamError::NoPrompt | ParamError::PromptTooLong => "prompt",
            ParamError::Size => "size",
            ParamError::Steps => "steps",
            ParamError::Cfg => "cfg",
            ParamError::Batch => "batch",
            ParamError::Variants => "variants",
            ParamError::Strength => "strength",
            ParamError::NoInitImage => "init_image",
            ParamError::NoMask => "mask_image",
            ParamError::NoUpscaler => "upscaler",
            ParamError::Repeats => "upscale_repeats",
            ParamError::Loras | ParamError::LoraStrength(_) => "loras",
            ParamError::NoControlModel | ParamError::NoControlImage | ParamError::ControlStrength => "control",
            ParamError::Chain(_) => "chain",
        }
    }

    pub fn text(&self, lang: crate::state::Lang) -> String {
        use crate::state::Lang;
        match (self, lang) {
            (ParamError::NoModel, _) => lang.t("Kein Bildmodell gewählt.", "No image model selected.").into(),
            (ParamError::NoPrompt, _) => lang.t("Der Prompt ist leer.", "The prompt is empty.").into(),
            (ParamError::PromptTooLong, Lang::De) => format!("Der Prompt ist länger als {MAX_PROMPT} Zeichen."),
            (ParamError::PromptTooLong, Lang::En) => format!("The prompt is longer than {MAX_PROMPT} characters."),
            (ParamError::Size, Lang::De) => format!("Breite und Höhe: {MIN_SIDE}–{MAX_SIDE}, durch 8 teilbar."),
            (ParamError::Size, Lang::En) => format!("Width and height: {MIN_SIDE}–{MAX_SIDE}, divisible by 8."),
            (ParamError::Steps, Lang::De) => format!("Schritte: 1–{MAX_STEPS}."),
            (ParamError::Steps, Lang::En) => format!("Steps: 1–{MAX_STEPS}."),
            (ParamError::Cfg, _) => lang.t("CFG: 0–30.", "CFG: 0–30.").into(),
            (ParamError::Batch, Lang::De) => format!("Bilder je Durchgang: 1–{MAX_BATCH}."),
            (ParamError::Batch, Lang::En) => format!("Images per run: 1–{MAX_BATCH}."),
            (ParamError::Variants, Lang::De) => format!("Varianten: 1–{MAX_VARIANTS}."),
            (ParamError::Variants, Lang::En) => format!("Variants: 1–{MAX_VARIANTS}."),
            (ParamError::Strength, _) => lang.t("Stärke: 0–1.", "Strength: 0–1.").into(),
            (ParamError::NoInitImage, _) => lang.t("Kein Eingabebild gewählt.", "No input image selected.").into(),
            (ParamError::NoMask, _) => lang.t("Keine Maske gemalt.", "No mask painted.").into(),
            (ParamError::NoUpscaler, _) => lang.t("Kein Modell zum Hochskalieren gewählt.", "No upscaling model selected.").into(),
            (ParamError::Repeats, _) => lang.t("Wiederholungen: 1–4.", "Repeats: 1–4.").into(),
            (ParamError::Loras, Lang::De) => format!("Höchstens {MAX_LORAS} LoRAs."),
            (ParamError::Loras, Lang::En) => format!("At most {MAX_LORAS} LoRAs."),
            (ParamError::LoraStrength(n), Lang::De) => format!("Stärke der LoRA „{n}“: −4 bis 4."),
            (ParamError::LoraStrength(n), Lang::En) => format!("Strength of the LoRA “{n}”: −4 to 4."),
            (ParamError::NoControlModel, _) => lang.t("Kein ControlNet-Modell gewählt.", "No ControlNet model selected.").into(),
            (ParamError::NoControlImage, _) => lang.t("Kein Steuerbild für ControlNet gewählt.", "No control image selected for ControlNet.").into(),
            (ParamError::ControlStrength, _) => lang.t("ControlNet-Stärke: 0–2.", "ControlNet strength: 0–2.").into(),
            (ParamError::Chain(c), _) => c.text(lang),
        }
    }
}

impl GenParams {
    /// Standardwerte für eine Modellfamilie (Größe, Schritte, CFG).
    pub fn for_family(model: &str, f: super::meta::Family) -> GenParams {
        let (w, h) = f.sizes()[0];
        let (steps, cfg) = f.defaults();
        GenParams { model: model.into(), width: w, height: h, steps, cfg, guidance: (f == super::meta::Family::Flux).then_some(3.5), ..Default::default() }
    }

    /// Alle Fehler (leer = in Ordnung).
    pub fn validate(&self) -> Vec<ParamError> {
        let mut e = Vec::new();
        if self.mode == Mode::Upscale {
            if self.init_image.trim().is_empty() {
                e.push(ParamError::NoInitImage);
            }
            if self.upscaler.trim().is_empty() {
                e.push(ParamError::NoUpscaler);
            }
            if !(1..=4).contains(&self.upscale_repeats) {
                e.push(ParamError::Repeats);
            }
            return e;
        }
        if self.model.trim().is_empty() {
            e.push(ParamError::NoModel);
        }
        if self.prompt.trim().is_empty() {
            e.push(ParamError::NoPrompt);
        } else if self.prompt.chars().count() > MAX_PROMPT || self.negative.chars().count() > MAX_PROMPT {
            e.push(ParamError::PromptTooLong);
        }
        let side = |v: u32| (MIN_SIDE..=MAX_SIDE).contains(&v) && v % 8 == 0;
        if !side(self.width) || !side(self.height) {
            e.push(ParamError::Size);
        }
        if !(1..=MAX_STEPS).contains(&self.steps) {
            e.push(ParamError::Steps);
        }
        if !self.cfg.is_finite() || !(0.0..=30.0).contains(&self.cfg) {
            e.push(ParamError::Cfg);
        }
        if !(1..=MAX_BATCH).contains(&self.batch) {
            e.push(ParamError::Batch);
        }
        if !(1..=MAX_VARIANTS).contains(&self.variants) {
            e.push(ParamError::Variants);
        }
        if matches!(self.mode, Mode::Img2img | Mode::Inpaint) {
            if !self.strength.is_finite() || !(0.0..=1.0).contains(&self.strength) {
                e.push(ParamError::Strength);
            }
            if self.init_image.trim().is_empty() {
                e.push(ParamError::NoInitImage);
            }
        }
        if self.mode == Mode::Inpaint && self.mask_image.trim().is_empty() {
            e.push(ParamError::NoMask);
        }
        if self.loras.len() > MAX_LORAS {
            e.push(ParamError::Loras);
        }
        for l in &self.loras {
            if !l.strength.is_finite() || !(-4.0..=4.0).contains(&l.strength) {
                e.push(ParamError::LoraStrength(lora_name(&l.rel)));
            }
        }
        if let Some(c) = &self.control {
            if c.model.trim().is_empty() {
                e.push(ParamError::NoControlModel);
            }
            if c.image.trim().is_empty() {
                e.push(ParamError::NoControlImage);
            }
            if !c.strength_ok() {
                e.push(ParamError::ControlStrength);
            }
        }
        if let Some(ch) = &self.chain {
            e.extend(ch.validate().into_iter().map(ParamError::Chain));
        }
        e
    }

    /// Steuerbild (PNG, Base64) in die Anfrage setzen (#484, `control_image`, `control_strength`).
    pub fn apply_control(&self, req: &mut Value, control: Option<(&super::control::Control, &str)>) {
        if let Some((c, b64)) = control {
            req["control_image"] = json!(b64);
            req["control_strength"] = json!(r3(c.strength));
        }
    }

    /// Bilder des ganzen Auftrags.
    pub fn total_images(&self) -> u32 {
        if self.mode == Mode::Upscale {
            1
        } else {
            self.batch.max(1) * self.variants.max(1)
        }
    }

    /// Anfrage an sd-server für einen Durchgang mit festem `seed`. Bilder (Eingabe, Maske) als Base64 (PNG);
    /// `preview_every` = alle so viele Schritte eine Vorschau (0 = keine).
    pub fn request(&self, seed: i64, init_b64: Option<&str>, mask_b64: Option<&str>, preview_every: u32) -> Value {
        let mut sample = json!({
            "sample_steps": self.steps,
            "guidance": { "txt_cfg": r3(self.cfg) },
        });
        if let Some(s) = &self.sampler {
            sample["sample_method"] = json!(s);
        }
        if let Some(s) = &self.scheduler {
            sample["scheduler"] = json!(s);
        }
        if let Some(g) = self.guidance {
            sample["guidance"]["distilled_guidance"] = json!(r3(g));
        }
        let mut r = json!({
            "prompt": self.prompt,
            "negative_prompt": self.negative,
            "width": self.width,
            "height": self.height,
            "seed": seed,
            "batch_count": self.batch.max(1),
            "sample_params": sample,
            "lora": self.loras.iter().map(|l| json!({"path": l.rel, "multiplier": r3(l.strength)})).collect::<Vec<_>>(),
            "vae_tiling_params": { "enabled": self.tiling },
            // Paneldeck schreibt seine eigenen Textblöcke (A1111 + JSON) in die Datei.
            "embed_image_metadata": false,
            "output_format": "png",
            "preview": if preview_every > 0 { "proj" } else { "none" },
            "preview_interval": preview_every.max(1),
        });
        if let Some(c) = self.clip_skip {
            r["clip_skip"] = json!(c);
        }
        if matches!(self.mode, Mode::Img2img | Mode::Inpaint) {
            r["strength"] = json!(r3(self.strength));
            r["init_image"] = json!(init_b64);
        }
        if self.mode == Mode::Inpaint {
            r["mask_image"] = json!(mask_b64);
        }
        r
    }

    /// A1111-Infotext (`parameters`): Prompt (LoRAs als `<lora:name:stärke>` angehängt), `Negative prompt: …`, dann eine
    /// Zeile mit `Schlüssel: Wert`-Paaren.
    pub fn infotext(&self, seed: i64, model_name: &str) -> String {
        let mut prompt = self.prompt.clone();
        for l in &self.loras {
            prompt.push_str(&format!(" <lora:{}:{}>", lora_name(&l.rel), fmt_num(l.strength)));
        }
        let mut s = prompt;
        if !self.negative.is_empty() {
            s.push_str("\nNegative prompt: ");
            s.push_str(&self.negative);
        }
        let mut kv: Vec<(String, String)> = vec![("Steps".into(), self.steps.to_string())];
        if let Some(x) = &self.sampler {
            kv.push(("Sampler".into(), sampler_to_a1111(x)));
        }
        if let Some(x) = &self.scheduler {
            kv.push(("Schedule type".into(), scheduler_to_a1111(x)));
        }
        kv.push(("CFG scale".into(), fmt_num(self.cfg)));
        if let Some(g) = self.guidance {
            kv.push(("Distilled CFG Scale".into(), fmt_num(g)));
        }
        kv.push(("Seed".into(), seed.to_string()));
        kv.push(("Size".into(), format!("{}x{}", self.width, self.height)));
        if !model_name.is_empty() {
            kv.push(("Model".into(), model_name.into()));
        }
        if matches!(self.mode, Mode::Img2img | Mode::Inpaint) {
            kv.push(("Denoising strength".into(), fmt_num(self.strength)));
        }
        if let Some(c) = self.clip_skip {
            kv.push(("Clip skip".into(), c.abs().to_string()));
        }
        if !self.vae.is_empty() {
            kv.push(("VAE".into(), file_name(&self.vae)));
        }
        if self.tiling {
            kv.push(("Tiling".into(), "True".into()));
        }
        if self.batch > 1 {
            kv.push(("Batch size".into(), self.batch.to_string()));
        }
        // #484: ControlNet und Kette (vollständig nur im JSON-Block; hier die Angaben, die A1111 kennt)
        if let Some(c) = &self.control {
            kv.push(("ControlNet 0".into(), format!("Module: {}, Model: {}, Weight: {}", c.preprocess.as_str(), lora_name(&c.model), fmt_num(c.strength))));
        }
        if let Some(ch) = &self.chain {
            let (w, h) = ch.output_size(self.width, self.height);
            if (w, h) != (self.width, self.height) {
                kv.push(("Hires resize".into(), format!("{w}x{h}")));
            }
            for s in ch.active() {
                match s {
                    super::chain::Stage::Upscale(u) if !u.model.is_empty() => kv.push(("Hires upscaler".into(), lora_name(&u.model))),
                    super::chain::Stage::Hires(hs) => {
                        kv.push(("Hires steps".into(), hs.steps.to_string()));
                        kv.push(("Hires denoising strength".into(), fmt_num(hs.strength)));
                    }
                    super::chain::Stage::Detail(d) => kv.push(("ADetailer denoising strength".into(), fmt_num(d.strength))),
                    _ => {}
                }
            }
        }
        kv.push(("Version".into(), format!("Paneldeck {}", env!("CARGO_PKG_VERSION"))));
        let line = kv.into_iter().map(|(k, v)| format!("{k}: {}", quote_value(&v))).collect::<Vec<_>>().join(", ");
        s.push('\n');
        s.push_str(&line);
        s
    }
}

/// Anzeigename einer LoRA (Dateiname ohne Endung).
pub fn lora_name(rel: &str) -> String {
    let f = rel.rsplit(['/', '\\']).next().unwrap_or(rel);
    f.rsplit_once('.').map(|(a, _)| a).unwrap_or(f).to_string()
}

fn file_name(p: &str) -> String {
    p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()
}

/// Auf drei Stellen gerundet als f64 (f32 wäre in JSON 0.800000011920929 statt 0.8).
fn r3(x: f32) -> f64 {
    (f64::from(x) * 1000.0).round() / 1000.0
}

fn fmt_num(x: f32) -> String {
    let s = format!("{x:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" { "0".into() } else { s.into() }
}

/// Werte mit Komma, Doppelpunkt oder Anführungszeichen in A1111-Art einfassen.
fn quote_value(v: &str) -> String {
    if v.contains([',', ':', '"', '\n']) {
        serde_json::to_string(v).unwrap_or_default()
    } else {
        v.into()
    }
}

/// Sampler-Namen sd.cpp ↔ A1111.
const SAMPLERS: &[(&str, &str)] = &[
    ("euler_a", "Euler a"),
    ("euler", "Euler"),
    ("heun", "Heun"),
    ("dpm2", "DPM2"),
    ("dpm++2s_a", "DPM++ 2S a"),
    ("dpm++2m", "DPM++ 2M"),
    ("dpm++2mv2", "DPM++ 2M v2"),
    ("ipndm", "iPNDM"),
    ("ipndm_v", "iPNDM_V"),
    ("lcm", "LCM"),
    ("ddim_trailing", "DDIM"),
    ("tcd", "TCD"),
];

const SCHEDULERS: &[(&str, &str)] = &[("discrete", "Automatic"), ("karras", "Karras"), ("exponential", "Exponential"), ("ays", "Align Your Steps"), ("gits", "GITS"), ("sgm_uniform", "SGM Uniform"), ("simple", "Simple"), ("smoothstep", "Smoothstep")];

pub fn sampler_to_a1111(s: &str) -> String {
    SAMPLERS.iter().find(|(a, _)| *a == s).map(|(_, b)| b.to_string()).unwrap_or_else(|| s.into())
}

/// A1111-Namen auf sd.cpp abbilden; A1111 hängt teils den Scheduler an („DPM++ 2M Karras“).
pub fn sampler_from_a1111(s: &str) -> (Option<String>, Option<String>) {
    let s = s.trim();
    let mut name = s;
    let mut sched = None;
    for (a, b) in SCHEDULERS {
        if *b != "Automatic" {
            if let Some(x) = s.strip_suffix(b).map(str::trim_end).filter(|x| !x.is_empty()) {
                name = x;
                sched = Some(a.to_string());
                break;
            }
        }
    }
    let samp = SAMPLERS.iter().find(|(a, b)| b.eq_ignore_ascii_case(name) || a.eq_ignore_ascii_case(name)).map(|(a, _)| a.to_string());
    (samp, sched)
}

pub fn scheduler_to_a1111(s: &str) -> String {
    SCHEDULERS.iter().find(|(a, _)| *a == s).map(|(_, b)| b.to_string()).unwrap_or_else(|| s.into())
}

pub fn scheduler_from_a1111(s: &str) -> Option<String> {
    SCHEDULERS.iter().find(|(a, b)| b.eq_ignore_ascii_case(s.trim()) || a.eq_ignore_ascii_case(s.trim())).map(|(a, _)| a.to_string())
}

/// Bekannte sd.cpp-Sampler (für die Auswahl; sd-server meldet seine eigenen unter `capabilities`).
pub fn samplers() -> impl Iterator<Item = &'static str> {
    SAMPLERS.iter().map(|(a, _)| *a)
}

pub fn schedulers() -> impl Iterator<Item = &'static str> {
    SCHEDULERS.iter().map(|(a, _)| *a)
}

/// Aus einem Infotext übernommene Werte (Modellname und Seed getrennt, weil sie keine Felder von [`GenParams`] sind
/// bzw. das Modell erst auf eine Datei abgebildet werden muss).
#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
    pub params: GenParams,
    pub seed: Option<i64>,
    pub model_name: Option<String>,
    /// Name der LoRAs aus `<lora:name:stärke>` (auf Dateien abbilden: [`super::scan`]).
    pub lora_names: Vec<(String, f32)>,
}

/// A1111-Infotext lesen. Unbekannte Schlüssel werden ignoriert; ohne Zeile mit `Steps:` gilt alles als Prompt.
pub fn parse_infotext(text: &str) -> Parsed {
    let text = text.replace("\r\n", "\n");
    let lines: Vec<&str> = text.lines().collect();
    let kv_at = lines.iter().rposition(|l| l.trim_start().starts_with("Steps:") || (l.contains("Steps: ") && l.contains("Seed: ")));
    let (head, kv_line) = match kv_at {
        Some(i) => (&lines[..i], Some(lines[i])),
        None => (&lines[..], None),
    };
    let mut prompt = Vec::new();
    let mut negative = Vec::new();
    let mut in_neg = false;
    for l in head {
        if let Some(rest) = l.strip_prefix("Negative prompt:") {
            in_neg = true;
            negative.push(rest.trim_start());
        } else if in_neg {
            negative.push(*l);
        } else {
            prompt.push(*l);
        }
    }
    let (prompt, lora_names) = strip_loras(prompt.join("\n").trim());
    let mut p = GenParams { prompt, negative: negative.join("\n").trim().to_string(), ..Default::default() };
    let mut seed = None;
    let mut model_name = None;
    if let Some(line) = kv_line {
        for (k, v) in split_kv(line) {
            match k.as_str() {
                "Steps" => p.steps = v.parse().unwrap_or(p.steps),
                "Sampler" => {
                    let (s, sc) = sampler_from_a1111(&v);
                    p.sampler = s;
                    if sc.is_some() {
                        p.scheduler = sc;
                    }
                }
                "Schedule type" => p.scheduler = scheduler_from_a1111(&v).or(p.scheduler.take()),
                "CFG scale" => p.cfg = v.parse().unwrap_or(p.cfg),
                "Distilled CFG Scale" => p.guidance = v.parse().ok(),
                "Seed" => seed = v.parse().ok(),
                "Size" => {
                    if let Some((w, h)) = v.split_once('x') {
                        if let (Ok(w), Ok(h)) = (w.trim().parse(), h.trim().parse()) {
                            p.width = w;
                            p.height = h;
                        }
                    }
                }
                "Model" => model_name = Some(v),
                "Denoising strength" => {
                    if let Ok(s) = v.parse() {
                        p.strength = s;
                        p.mode = Mode::Img2img;
                    }
                }
                "Clip skip" => p.clip_skip = v.parse::<i32>().ok().map(|c| c.abs()),
                "Tiling" => p.tiling = v.eq_ignore_ascii_case("true"),
                "Batch size" => p.batch = v.parse().unwrap_or(1),
                _ => {}
            }
        }
    }
    p.loras = lora_names.iter().map(|(n, s)| LoraRef { rel: n.clone(), strength: *s }).collect();
    Parsed { params: p, seed, model_name, lora_names }
}

/// `<lora:name:stärke>` aus dem Prompt entfernen.
fn strip_loras(prompt: &str) -> (String, Vec<(String, f32)>) {
    let mut out = String::new();
    let mut loras = Vec::new();
    let mut rest = prompt;
    while let Some(i) = rest.find("<lora:") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 6..];
        match after.find('>') {
            Some(j) => {
                let inner = &after[..j];
                let mut parts = inner.splitn(3, ':');
                let name = parts.next().unwrap_or("").trim().to_string();
                let s = parts.next().and_then(|x| x.trim().parse().ok()).unwrap_or(1.0);
                if !name.is_empty() {
                    loras.push((name, s));
                }
                rest = &after[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    let cleaned = out.split_whitespace().collect::<Vec<_>>().join(" ");
    // Zeilenumbrüche im Prompt erhalten, nur die durch das Entfernen entstandenen Lücken schließen
    let cleaned = if prompt.contains('\n') { out.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n").trim().to_string() } else { cleaned };
    (cleaned, loras)
}

/// `a: 1, b: "x, y", c: 3` zerlegen (Werte in Anführungszeichen als JSON-Text).
fn split_kv(line: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i] == b' ' || b[i] == b',') {
            i += 1;
        }
        let Some(colon) = line[i..].find(':') else { break };
        let key = line[i..i + colon].trim().to_string();
        i += colon + 1;
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
        let val = if i < b.len() && b[i] == b'"' {
            // bis zum schließenden Anführungszeichen (mit \-Escapes)
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                if b[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            let raw = &line[i..(j + 1).min(line.len())];
            i = j + 1;
            serde_json::from_str::<String>(raw).unwrap_or_else(|_| raw.trim_matches('"').to_string())
        } else {
            let end = line[i..].find(", ").map(|e| i + e).unwrap_or(line.len());
            let v = line[i..end].trim().to_string();
            i = end;
            v
        };
        if !key.is_empty() {
            out.push((key, val));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Lang;

    fn base() -> GenParams {
        GenParams { model: "C:/m/sd15.safetensors".into(), prompt: "a cat".into(), ..Default::default() }
    }

    #[test]
    fn validation_reports_each_field() {
        assert!(base().validate().is_empty());
        let p = GenParams { width: 500, steps: 0, cfg: f32::NAN, batch: 9, variants: 0, prompt: " ".into(), model: String::new(), ..Default::default() };
        let f: Vec<&str> = p.validate().iter().map(ParamError::field).collect();
        assert_eq!(f, vec!["model", "prompt", "size", "steps", "cfg", "batch", "variants"]);
        let i = GenParams { mode: Mode::Inpaint, strength: 1.5, loras: vec![LoraRef { rel: "a/b.safetensors".into(), strength: 9.0 }], ..base() };
        assert_eq!(i.validate(), vec![ParamError::Strength, ParamError::NoInitImage, ParamError::NoMask, ParamError::LoraStrength("b".into())]);
        // #484: ControlNet und Kette werden mitgeprüft
        let c = GenParams { control: Some(crate::imagegen::control::Control { strength: 5.0, ..Default::default() }), chain: Some(crate::imagegen::chain::Chain { stages: vec![crate::imagegen::chain::Stage::Upscale(crate::imagegen::chain::UpscaleStage { factor: 0.5, ..Default::default() })] }), ..base() };
        assert_eq!(c.validate(), vec![ParamError::NoControlModel, ParamError::NoControlImage, ParamError::ControlStrength, ParamError::Chain(crate::imagegen::chain::ChainError::Factor(0))]);
        assert_eq!(c.validate().last().map(ParamError::field), Some("chain"));
        assert!(ParamError::Chain(crate::imagegen::chain::ChainError::Factor(0)).text(Lang::De).starts_with("Stufe 1"));
        let old: GenParams = serde_json::from_value(json!({"prompt": "x"})).unwrap();
        assert!(old.control.is_none() && old.chain.is_none() && old.encoders.is_empty(), "ältere Fassungen lesen sich");
        assert!(serde_json::to_value(base()).unwrap().get("chain").is_none());
        let u = GenParams { mode: Mode::Upscale, upscale_repeats: 5, ..Default::default() };
        assert_eq!(u.validate(), vec![ParamError::NoInitImage, ParamError::NoUpscaler, ParamError::Repeats], "Hochskalieren braucht kein Modell und keinen Prompt");
        for e in [ParamError::NoModel, ParamError::Size, ParamError::LoraStrength("x".into()), ParamError::PromptTooLong] {
            assert_ne!(e.text(Lang::De), e.text(Lang::En));
        }
        assert_eq!(GenParams { batch: 2, variants: 3, ..base() }.total_images(), 6);
        let f = GenParams::for_family("m", super::super::meta::Family::Sdxl);
        assert_eq!((f.width, f.height, f.steps), (1024, 1024, 25));
        assert_eq!(GenParams::for_family("m", super::super::meta::Family::Flux).guidance, Some(3.5));
    }

    #[test]
    fn the_request_matches_the_sd_server_schema() {
        let p = GenParams { sampler: Some("euler_a".into()), clip_skip: Some(2), loras: vec![LoraRef { rel: "sub/x.safetensors".into(), strength: 0.8 }], mode: Mode::Inpaint, init_image: "i.png".into(), mask_image: "m.png".into(), tiling: true, ..base() };
        let r = p.request(42, Some("AAA"), Some("BBB"), 5);
        assert_eq!(r["seed"], 42);
        assert_eq!(r["sample_params"]["sample_method"], "euler_a");
        assert!(r["sample_params"].get("scheduler").is_none(), "nicht gesetzt = Standard des Servers");
        assert_eq!(r["sample_params"]["guidance"]["txt_cfg"], 7.0);
        assert_eq!(r["lora"], json!([{"path": "sub/x.safetensors", "multiplier": 0.8}]));
        assert_eq!((r["init_image"].as_str(), r["mask_image"].as_str(), r["strength"].as_f64()), (Some("AAA"), Some("BBB"), Some(0.75)));
        assert_eq!((r["preview"].as_str(), r["preview_interval"].as_u64()), (Some("proj"), Some(5)));
        assert_eq!(r["embed_image_metadata"], false);
        assert_eq!(r["vae_tiling_params"]["enabled"], true);
        let t = base().request(1, None, None, 0);
        assert!(t.get("init_image").is_none() && t.get("mask_image").is_none() && t["preview"] == "none");
        // #484: ControlNet in der Anfrage
        let c = crate::imagegen::control::Control { model: "/m/controlnet/canny.safetensors".into(), image: "/x/a.png".into(), strength: 0.5, ..Default::default() };
        let mut r = base().request(1, None, None, 0);
        base().apply_control(&mut r, Some((&c, "CCC")));
        assert_eq!((r["control_image"].as_str(), r["control_strength"].as_f64()), (Some("CCC"), Some(0.5)));
        let mut r2 = base().request(1, None, None, 0);
        base().apply_control(&mut r2, None);
        assert!(r2.get("control_image").is_none());
    }

    #[test]
    fn infotext_round_trips_and_reads_a1111_images() {
        let p = GenParams {
            prompt: "a cat, sitting".into(),
            negative: "blurry".into(),
            sampler: Some("dpm++2m".into()),
            scheduler: Some("karras".into()),
            clip_skip: Some(2),
            loras: vec![LoraRef { rel: "styles/ink.safetensors".into(), strength: 0.6 }],
            width: 768,
            height: 512,
            ..base()
        };
        let t = p.infotext(1234, "sd15");
        assert!(t.starts_with("a cat, sitting <lora:ink:0.6>\nNegative prompt: blurry\nSteps: 20, Sampler: DPM++ 2M, Schedule type: Karras, CFG scale: 7, Seed: 1234, Size: 768x512, Model: sd15, Clip skip: 2, Version: Paneldeck "), "{t}");
        let back = parse_infotext(&t);
        assert_eq!(back.seed, Some(1234));
        assert_eq!(back.model_name.as_deref(), Some("sd15"));
        assert_eq!(back.lora_names, vec![("ink".to_string(), 0.6)]);
        assert_eq!((back.params.prompt.as_str(), back.params.negative.as_str()), ("a cat, sitting", "blurry"));
        assert_eq!((back.params.sampler.as_deref(), back.params.scheduler.as_deref(), back.params.clip_skip), (Some("dpm++2m"), Some("karras"), Some(2)));
        assert_eq!((back.params.width, back.params.height, back.params.steps, back.params.cfg), (768, 512, 20, 7.0));
        // echtes A1111-Format (Sampler mit angehängtem Scheduler, Werte in Anführungszeichen, mehrzeiliger Prompt)
        let a = "masterpiece,\nbest quality <lora:detail:0.5>\nNegative prompt: lowres,\nbad hands\nSteps: 30, Sampler: DPM++ 2M Karras, CFG scale: 6.5, Seed: 987654321, Size: 832x1216, Model hash: 31e35c80fc, Model: sd_xl_base_1.0, Denoising strength: 0.4, Lora hashes: \"detail: abc123, other: def\", Version: v1.10.1";
        let x = parse_infotext(a);
        assert_eq!(x.params.prompt, "masterpiece,\nbest quality");
        assert_eq!(x.params.negative, "lowres,\nbad hands");
        assert_eq!((x.params.sampler.as_deref(), x.params.scheduler.as_deref()), (Some("dpm++2m"), Some("karras")));
        assert_eq!((x.params.steps, x.params.cfg, x.seed, x.params.width, x.params.height), (30, 6.5, Some(987654321), 832, 1216));
        assert_eq!((x.params.mode, x.params.strength), (Mode::Img2img, 0.4));
        assert_eq!(x.model_name.as_deref(), Some("sd_xl_base_1.0"));
        assert_eq!(x.lora_names, vec![("detail".to_string(), 0.5)]);
        // nur Text: alles Prompt
        let y = parse_infotext("just a prompt");
        assert_eq!((y.params.prompt.as_str(), y.seed), ("just a prompt", None));
        // Rundweg als JSON (tolerant: fehlende Felder = Standard)
        let j = serde_json::to_value(&p).unwrap();
        assert_eq!(serde_json::from_value::<GenParams>(j).unwrap(), p);
        let partial: GenParams = serde_json::from_value(json!({"prompt": "x", "mode": "img2img", "unknown": 1})).unwrap();
        assert_eq!((partial.prompt.as_str(), partial.mode, partial.steps), ("x", Mode::Img2img, 20));
    }
}
