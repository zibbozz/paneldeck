//! Parameter eines Bildauftrags (#483): Basisfelder (Prompt, Negativ-Prompt, Größe, Schritte, CFG, Seed, Anzahl) und
//! „Erweitert“ (Sampler, Scheduler, Clip-Skip, VAE, LoRAs, Tiling). Prüfung mit Meldung je Feld, Anfrage an sd-server
//! (`POST /sdcpp/v1/img_gen`), A1111-kompatibler Infotext (`parameters`) zum Schreiben und Lesen – damit lassen sich auch
//! Bilder aus A1111 hineinziehen und ihre Parameter übernehmen.
//!
//! Gespeichert (PNG-Block `paneldeck`, Galerie, „Werte je Modell“) wird [`GenParams`] als JSON; alle Felder sind
//! optional und tolerant (fehlend = Standard), damit ältere und neuere Fassungen sich lesen.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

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
    /// Prompt vor dem Auflösen von Wildcards (#484): steht nur bei Bildern, deren `prompt` daraus aufgelöst wurde.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prompt_template: String,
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
    /// Verschiebung des Zeitplans bei Flow-Modellen (sd.cpp `flow_shift`; Qwen Image: 3). `None` = Vorgabe des Modells.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow_shift: Option<f32>,
    /// Speicher sparen: sd-server mit `--offload-to-cpu` starten (Gewichte im Arbeitsspeicher halten). Standard aus.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub offload_to_cpu: bool,
    /// Speicher sparen: `--max-vram <GB>` (Modell in Abschnitten rechnen, höchstens so viel Grafikspeicher). `None` = aus.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_vram_gb: Option<u32>,
    // --- img2img / Inpaint / Hochskalieren
    /// Stärke der Veränderung bei img2img/Inpaint (0–1).
    pub strength: f32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub init_image: String,
    /// Maske (weiß = neu malen) bei Inpaint.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mask_image: String,
    /// Inpaint „Nur maskierter Bereich“ (#484): Ausschnitt um die Maske mit diesem Rand (Pixel) in der Grundgröße des
    /// Modells rechnen und zurücksetzen. `None` = das ganze Bild.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub masked_only: Option<u32>,
    /// Vergleichsraster X/Y (#484): statt Varianten je Zelle ein Bild.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xy: Option<super::xy::Xy>,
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
            prompt_template: String::new(),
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
            flow_shift: None,
            offload_to_cpu: false,
            max_vram_gb: None,
            strength: 0.75,
            init_image: String::new(),
            mask_image: String::new(),
            masked_only: None,
            xy: None,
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
    /// `flow_shift` außerhalb 0–20 (#484).
    FlowShift,
    /// Rand von „Nur maskierter Bereich“ außerhalb 0–512 (#484).
    MaskPadding,
    /// Vergleichsraster ungültig (#484).
    Xy,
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
    /// Datei, die Paneldeck nie lädt (Pickle-Endung oder Gerätepfad; Review 3.10.0); Wert = Feld.
    RefusedFile(&'static str),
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
            ParamError::FlowShift => "flow_shift",
            ParamError::MaskPadding => "masked_only",
            ParamError::Xy => "xy",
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
            ParamError::RefusedFile(f) => *f,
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
            (ParamError::FlowShift, _) => lang.t("Flow-Verschiebung: 0–20.", "Flow shift: 0–20.").into(),
            (ParamError::MaskPadding, _) => lang.t("Rand um die Maske: 0–512 Pixel.", "Margin around the mask: 0–512 pixels.").into(),
            (ParamError::Xy, Lang::De) => format!(
                "Vergleichsraster: 1–{} Werte je Achse, höchstens {} Bilder, zwei verschiedene Parameter; Werte passend (Zahlen, Seed ≥ 0, Sampler-Namen), bei Prompt S/R steht der erste Wert im Prompt.",
                super::xy::MAX_VALUES,
                super::xy::MAX_CELLS
            ),
            (ParamError::Xy, Lang::En) => format!(
                "Comparison grid: 1–{} values per axis, at most {} images, two different parameters; matching values (numbers, seed ≥ 0, sampler names), for prompt S/R the first value is in the prompt.",
                super::xy::MAX_VALUES,
                super::xy::MAX_CELLS
            ),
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
            (ParamError::RefusedFile(_), _) => lang
                .t("Diese Datei lädt Paneldeck nicht (Pickle-Format .ckpt/.pt/.pth/.bin oder Gerätepfad).", "Paneldeck does not load this file (pickle format .ckpt/.pt/.pth/.bin or a device path).")
                .into(),
        }
    }
}

impl GenParams {
    /// Standardwerte für eine Modellfamilie (Größe, Schritte, CFG).
    pub fn for_family(model: &str, f: super::meta::Family) -> GenParams {
        let (w, h) = f.sizes()[0];
        let (steps, cfg) = f.defaults();
        GenParams { model: model.into(), width: w, height: h, steps, cfg, guidance: (f == super::meta::Family::Flux).then_some(3.5), flow_shift: (f == super::meta::Family::QwenImage).then_some(3.0), ..Default::default() }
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
            } else if refused_file(&self.upscaler) {
                e.push(ParamError::RefusedFile("upscaler"));
            }
            if !(1..=4).contains(&self.upscale_repeats) {
                e.push(ParamError::Repeats);
            }
            return e;
        }
        if self.model.trim().is_empty() {
            e.push(ParamError::NoModel);
        } else if refused_file(&self.model) {
            e.push(ParamError::RefusedFile("model"));
        }
        if refused_file(&self.vae) {
            e.push(ParamError::RefusedFile("vae"));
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
        if self.flow_shift.is_some_and(|v| !v.is_finite() || !(0.0..=20.0).contains(&v)) {
            e.push(ParamError::FlowShift);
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
        if self.masked_only.is_some_and(|p| p > 512) {
            e.push(ParamError::MaskPadding);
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
        if self.loras.iter().any(|l| !lora_rel_ok(&l.rel)) {
            e.push(ParamError::RefusedFile("loras"));
        }
        // #484: dieselbe Grenze für Text-Encoder, ControlNet und die Modelle der Kette
        if self.encoders.all().iter().any(|f| refused_file(f)) {
            e.push(ParamError::RefusedFile("encoders"));
        }
        if self.control.as_ref().is_some_and(|c| refused_file(&c.model) || refused_file(&c.image)) {
            e.push(ParamError::RefusedFile("control"));
        }
        if let Some(ch) = &self.chain {
            let mut refused = false;
            ch.clone().paths_mut(|_, v| refused |= refused_file(v));
            if refused {
                e.push(ParamError::RefusedFile("chain"));
            }
        }
        if let Some(xy) = &self.xy {
            for x in xy.validate(self) {
                if !e.contains(&x) {
                    e.push(x);
                }
            }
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

    /// Kopie für die Textblöcke im PNG: nur Dateinamen statt voller Pfade (kein Benutzername, kein Ordner des Rechners).
    /// LoRAs behalten nur den Dateinamen ohne Unterordner.
    pub fn anonymized(&self) -> GenParams {
        let mut p = self.clone();
        p.model = file_name(&p.model);
        p.vae = file_name(&p.vae);
        p.upscaler = file_name(&p.upscaler);
        p.init_image = file_name(&p.init_image);
        p.mask_image = file_name(&p.mask_image);
        for l in &mut p.loras {
            l.rel = file_name(&l.rel);
        }
        // #484: Text-Encoder, ControlNet und die Pfade der Kette ebenso
        for e in p.encoders.all_mut() {
            *e = file_name(e);
        }
        if let Some(c) = &mut p.control {
            c.model = file_name(&c.model);
            c.image = file_name(&c.image);
        }
        if let Some(ch) = &mut p.chain {
            ch.paths_mut(|_, v| *v = file_name(v));
        }
        p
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
        if let Some(s) = self.flow_shift {
            sample["flow_shift"] = json!(r3(s));
        }
        let mut r = json!({
            "prompt": without_lora_tags(&self.prompt),
            "negative_prompt": without_lora_tags(&self.negative),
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
        if self.offload_to_cpu {
            kv.push(("Offload to CPU".into(), "True".into()));
        }
        if let Some(g) = self.max_vram_gb {
            kv.push(("Max VRAM".into(), format!("{g} GB")));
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

pub fn file_name(p: &str) -> String {
    p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()
}

/// Netz- oder Gerätepfad (`\\server\…`, `//server/…`, `\\?\…`, `\\.\…`): schon die Frage „gibt es die Datei?“ kann einen
/// fremden Rechner erreichen (SMB, unter Windows mit Anmeldung über das Benutzerkonto).
pub fn is_remote_path(p: &str) -> bool {
    let t = p.trim().replace('/', "\\");
    t.starts_with(r"\\")
}

/// Gerätepfad (`\\?\…`, `\\.\…`, auch mit `/` geschrieben): nie für Dateien, die Paneldeck an sd-server/sd-cli gibt.
pub fn is_device_path(p: &str) -> bool {
    let t = p.trim().replace('/', "\\");
    t.starts_with(r"\\?\") || t.starts_with(r"\\.\")
}

/// Datei, die Paneldeck nie an sd-server/sd-cli gibt (Review 3.10.0): Pickle-Endung (`.ckpt`, `.pt`, `.pth`, `.bin`;
/// Groß-/Kleinschreibung egal) oder Gerätepfad. Leer = keine Datei.
pub fn refused_file(p: &str) -> bool {
    let t = p.trim();
    !t.is_empty() && (super::meta::is_pickle(Path::new(t)) || is_device_path(t))
}

/// LoRA-Kennung (relativ zum LoRA-Ordner, `/`-getrennt): kein absoluter Pfad, kein Laufwerk, kein `..`, keine
/// Pickle-Datei.
fn lora_rel_ok(rel: &str) -> bool {
    let r = rel.trim();
    !r.is_empty()
        && !r.starts_with(['/', '\\'])
        && !r.contains(':')
        && r.split(['/', '\\']).all(|s| !s.is_empty() && s != "..")
        && !super::meta::is_pickle(Path::new(r))
}

/// Darf diese Modelldatei geladen werden, ohne das Netz zu berühren? Lokale Pfade ja; ein Netzpfad nur, wenn er in einem
/// Modellordner liegt, den der Nutzer selbst eingetragen hat (`roots`), und kein `..` enthält. Ohne Dateizugriff.
pub fn remote_allowed(p: &str, roots: &[PathBuf]) -> bool {
    if !is_remote_path(p) {
        return true;
    }
    if is_device_path(p) || p.split(['/', '\\']).any(|s| s.trim() == "..") {
        return false;
    }
    let n = crate::launch::norm_path(p);
    roots.iter().map(|r| crate::launch::norm_path(&r.to_string_lossy())).any(|r| !r.is_empty() && n.strip_prefix(&r).is_some_and(|x| x.starts_with('\\')))
}

/// `<lora:…>`- und `<lyco:…>`-Angaben (Groß-/Kleinschreibung egal) aus dem Text entfernen, der an sd-server geht
/// (Review 3.10.0): sd-server wertet sie sonst selbst aus und lädt die Datei über ihren Namen – an Paneldecks Prüfung
/// vorbei, auch eine Pickle-Datei. LoRAs wählt man in Paneldecks LoRA-Liste. Unvollständige Angaben (ohne `>`) bleiben.
pub fn without_lora_tags(s: &str) -> String {
    // ASCII-Kleinschreibung ändert keine Byte-Positionen
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let hit = ["<lora:", "<lyco:"].iter().filter_map(|t| lower[i..].find(t)).min();
        let Some(j) = hit else { break };
        let start = i + j;
        let Some(k) = lower[start..].find('>') else { break };
        out.push_str(&s[i..start]);
        i = start + k + 1;
    }
    out.push_str(&s[i..]);
    out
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

/// Namen aus einer Liste der Fähigkeiten von sd-server (`capabilities.samplers`/`schedulers`): Text-Einträge oder
/// Objekte mit `name`/`id`. Leer, wenn die Liste fehlt.
pub fn names_from_caps(caps: &Value, key: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for x in caps[key].as_array().into_iter().flatten() {
        let n = x.as_str().or_else(|| x["name"].as_str()).or_else(|| x["id"].as_str());
        if let Some(n) = n.map(str::trim).filter(|n| !n.is_empty() && n.len() <= 64) {
            if !out.iter().any(|o| o == n) {
                out.push(n.to_string());
            }
        }
    }
    out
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
        // #484: Qwen Image mit flow_shift 3, Z-Image mit wenigen Schritten ohne CFG
        let q = GenParams::for_family("m", super::super::meta::Family::QwenImage);
        assert_eq!((q.flow_shift, q.width, q.guidance), (Some(3.0), 1328, None));
        assert_eq!(q.request(1, None, None, 0)["sample_params"]["flow_shift"], json!(3.0));
        assert!(GenParams::for_family("m", super::super::meta::Family::Sdxl).request(1, None, None, 0)["sample_params"].get("flow_shift").is_none());
        let z = GenParams::for_family("m", super::super::meta::Family::ZImage);
        assert_eq!((z.steps, z.cfg, z.flow_shift), (8, 1.0, None));
        assert!(GenParams { flow_shift: Some(25.0), ..q.clone() }.validate().contains(&ParamError::FlowShift));
    }

    #[test]
    fn pickle_files_device_paths_and_bad_lora_ids_are_refused() {
        // Review 3.10.0: Pickle-Endungen (Groß-/Kleinschreibung egal) und Gerätepfade nie, auch nicht über ein Bild
        let f = |p: GenParams| p.validate().iter().map(ParamError::field).collect::<Vec<_>>();
        assert_eq!(f(GenParams { model: r"D:\m\old.CKPT".into(), ..base() }), vec!["model"]);
        assert_eq!(f(GenParams { model: r"\\?\D:\m\x.safetensors".into(), ..base() }), vec!["model"]);
        assert_eq!(f(GenParams { model: "//./pipe/x.gguf".into(), ..base() }), vec!["model"]);
        assert_eq!(f(GenParams { vae: r"C:\v\vae.pt".into(), ..base() }), vec!["vae"]);
        assert_eq!(f(GenParams { mode: Mode::Upscale, init_image: "i.png".into(), upscaler: r"C:\u\4x.Pth".into(), ..Default::default() }), vec!["upscaler"]);
        for rel in ["x.ckpt", "../x.safetensors", "a/../../x.safetensors", "/abs/x.safetensors", r"\\host\s\x.safetensors", "C:x.safetensors", ""] {
            assert_eq!(f(GenParams { loras: vec![LoraRef { rel: rel.into(), strength: 1.0 }], ..base() }), vec!["loras"], "{rel}");
        }
        assert!(GenParams { vae: r"C:\v\vae.safetensors".into(), loras: vec![LoraRef { rel: "sub/x.safetensors".into(), strength: 1.0 }, LoraRef { rel: "detail".into(), strength: 1.0 }], ..base() }.validate().is_empty());
        assert_ne!(ParamError::RefusedFile("vae").text(Lang::De), ParamError::RefusedFile("vae").text(Lang::En));
        // Netzpfade nur in einem eingetragenen Modellordner, nie mit `..`
        let roots = vec![PathBuf::from(r"\\nas\models"), PathBuf::from(r"D:\models")];
        assert!(remote_allowed(r"D:\anything\x.safetensors", &roots), "lokal immer");
        assert!(remote_allowed(r"\\NAS\Models\checkpoints\x.safetensors", &roots));
        assert!(!remote_allowed(r"\\nas\models-evil\x.safetensors", &roots));
        assert!(!remote_allowed(r"\\attacker\share\x.safetensors", &roots));
        assert!(!remote_allowed("//attacker/share/x.safetensors", &roots));
        assert!(!remote_allowed(r"\\nas\models\..\..\attacker\x.safetensors", &roots));
        assert!(is_remote_path(r"\\host\s") && is_remote_path("//host/s") && !is_remote_path(r"C:\x") && !is_remote_path("/home/x"));
    }

    #[test]
    fn lora_tags_never_reach_sd_server() {
        // Review 3.10.0: sd-server würde `<lora:…>` selbst laden (auch Pickle-Dateien, auch mit `..` im Namen)
        assert_eq!(without_lora_tags("a cat <lora:evil:1> sitting <LyCo:../x:0.5>, <LORA:y>"), "a cat  sitting , ");
        assert_eq!(without_lora_tags("äö <lora:x:1>ü"), "äö ü");
        assert_eq!(without_lora_tags("open <lora:x"), "open <lora:x", "ohne > wertet sd-server nichts aus");
        assert_eq!(without_lora_tags("no tags"), "no tags");
        let p = GenParams { prompt: "a cat <lora:old:0.8>".into(), negative: "blurry <lora:bad:1>".into(), ..base() };
        let r = p.request(1, None, None, 0);
        assert_eq!((r["prompt"].as_str(), r["negative_prompt"].as_str()), (Some("a cat "), Some("blurry ")));
        assert_eq!(p.prompt, "a cat <lora:old:0.8>", "der eigene Text bleibt unverändert");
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

    #[test]
    fn anonymized_parameters_carry_no_local_paths() {
        let p = GenParams {
            model: r"C:\Users\someone\models\checkpoints\sd15.safetensors".into(),
            vae: "/home/someone/vae/v.safetensors".into(),
            init_image: r"C:\Users\someone\Pictures\in.png".into(),
            mask_image: r"C:\Users\someone\Pictures\mask.png".into(),
            upscaler: r"D:\x\4x.safetensors".into(),
            loras: vec![LoraRef { rel: "sub/dir/ink.safetensors".into(), strength: 0.5 }],
            ..base()
        };
        let a = p.anonymized();
        let j = serde_json::to_string(&a).unwrap();
        assert!(!j.contains("\\\\") && !j.contains('/') && !j.contains("someone"), "{j}");
        assert_eq!((a.model.as_str(), a.loras[0].rel.as_str()), ("sd15.safetensors", "ink.safetensors"));
        assert_eq!(lora_name(&a.loras[0].rel), "ink");
        // #484: Text-Encoder, ControlNet und Kette ebenso
        use super::super::chain::{Chain, HiresStage, Stage, UpscaleStage};
        use super::super::control::Control;
        let ctl = || Some(Control { model: r"C:\Users\someone\cn\canny.safetensors".into(), image: "/home/someone/pose.png".into(), ..Default::default() });
        let p = GenParams {
            encoders: super::super::encoders::Encoders { clip_l: r"C:\Users\someone\te\clip_l.safetensors".into(), t5xxl: "/home/someone/t5.gguf".into(), ..Default::default() },
            control: ctl(),
            chain: Some(Chain { stages: vec![Stage::Upscale(UpscaleStage { model: r"D:\someone\4x.safetensors".into(), ..Default::default() }), Stage::Hires(HiresStage { model: "/home/someone/xl.safetensors".into(), control: ctl(), ..Default::default() })] }),
            ..p
        };
        let a = p.anonymized();
        let j = serde_json::to_string(&a).unwrap();
        assert!(!j.contains("\\\\") && !j.contains('/') && !j.contains("someone"), "{j}");
        assert_eq!((a.encoders.clip_l.as_str(), a.control.as_ref().unwrap().image.as_str()), ("clip_l.safetensors", "pose.png"));
    }

    #[test]
    fn pickle_files_are_refused_in_encoders_control_and_chain() {
        use super::super::chain::{Chain, Stage, UpscaleStage};
        use super::super::control::Control;
        let field = |p: &GenParams| p.validate().iter().filter_map(|e| if let ParamError::RefusedFile(f) = e { Some(*f) } else { None }).collect::<Vec<_>>();
        let ok = base();
        assert!(field(&ok).is_empty());
        let p = GenParams { encoders: super::super::encoders::Encoders { t5xxl: "t5.pt".into(), ..Default::default() }, ..base() };
        assert_eq!(field(&p), vec!["encoders"]);
        let p = GenParams { control: Some(Control { model: "cn.pth".into(), image: "x.png".into(), ..Default::default() }), ..base() };
        assert_eq!(field(&p), vec!["control"]);
        let p = GenParams { chain: Some(Chain { stages: vec![Stage::Upscale(UpscaleStage { model: "4x.ckpt".into(), ..Default::default() })] }), ..base() };
        assert_eq!(field(&p), vec!["chain"]);
    }

    #[test]
    fn names_come_from_capabilities() {
        let c = json!({"samplers": ["euler", {"name": "res_2s"}, "euler", ""], "schedulers": [{"id": "beta"}]});
        assert_eq!(names_from_caps(&c, "samplers"), vec!["euler", "res_2s"]);
        assert_eq!(names_from_caps(&c, "schedulers"), vec!["beta"]);
        assert!(names_from_caps(&c, "x").is_empty());
    }
}
