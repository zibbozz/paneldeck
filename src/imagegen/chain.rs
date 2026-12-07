//! Stufen-Ketten (#484): nach dem Erzeugen läuft jedes Bild durch frei kombinierbare Stufen, jede einzeln an/aus:
//!
//! * **Hochskalieren** – ESRGAN-Modell über `sd-cli` (optional), danach Lanczos auf den genauen Faktor,
//! * **Hires-Durchgang** – img2img mit niedriger Stärke, optional mit eigenem Modell, Sampler und Schritten; große Bilder
//!   in Kacheln (Überlappung, weich überblendet),
//! * **Details nachbessern** – Bereiche (von Hand oder später von einem Erkennungsmodell) ausschneiden, mit Rand größer
//!   rechnen (Inpaint), weich zurücksetzen.
//!
//! Jede Stufe kann ein eigenes ControlNet haben. Ketten lassen sich als Vorlagen speichern (`chain-templates.json`,
//! Version 1) und als JSON-Datei austauschen (`{"paneldeck_image_chain": 1, "name": …, "chain": …}`). Modellpfade in
//! Ketten gelten nur, wenn die Datei in einem Modellordner liegt (prüft der Runner) – eine fremde Vorlage kann nie ein
//! beliebiges Programm oder einen beliebigen Pfad laden.
//!
//! Kachel-Planung und Überblendung stehen in [`tiles`].

use super::control::Control;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Datei der Vorlagen im Datenordner.
pub const FILE: &str = "chain-templates.json";
/// Kennung einer exportierten Kette.
pub const EXPORT_KEY: &str = "paneldeck_image_chain";
pub const VERSION: u32 = 1;
pub const MAX_STAGES: usize = 8;
pub const MAX_REGIONS: usize = 16;
pub const MAX_TEMPLATES: usize = 200;
/// Größte Kantenlänge eines Ergebnisses der Kette.
pub const MAX_OUTPUT_SIDE: u32 = 8192;

fn yes() -> bool {
    true
}

/// Eine Kette.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chain {
    pub stages: Vec<Stage>,
}

/// Eine Stufe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum Stage {
    Upscale(UpscaleStage),
    Hires(HiresStage),
    Detail(DetailStage),
}

/// Hochskalieren.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpscaleStage {
    pub enabled: bool,
    /// ESRGAN-Modell (vollständiger Pfad, Ordner `upscale`); leer = nur Lanczos.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Faktor gegenüber dem Eingangsbild (1–8); das Ergebnis wird auf ein Vielfaches von 8 gerundet.
    pub factor: f32,
    /// Wie oft das ESRGAN-Modell läuft (1–4).
    pub repeats: u32,
}

impl Default for UpscaleStage {
    fn default() -> Self {
        UpscaleStage { enabled: true, model: String::new(), factor: 2.0, repeats: 1 }
    }
}

/// Hires-Durchgang (img2img mit niedriger Stärke).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HiresStage {
    pub enabled: bool,
    /// Eigenes Bildmodell (vollständiger Pfad); leer = das Modell des Auftrags.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Stärke 0,05–1 (Standard 0,35).
    pub strength: f32,
    /// Schritte (0 = wie der Auftrag).
    pub steps: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampler: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduler: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cfg: Option<f32>,
    /// Eigener Prompt (sonst der des Auftrags).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Kachelgröße (0 = automatisch: eine Kachel bis [`tiles::AUTO_SINGLE`] Pixel Kantenlänge, sonst die Standardgröße
    /// der Modellfamilie).
    pub tile: u32,
    /// Überlappung benachbarter Kacheln in Pixeln (16–512).
    pub overlap: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control: Option<Control>,
}

impl Default for HiresStage {
    fn default() -> Self {
        HiresStage { enabled: true, model: String::new(), strength: 0.35, steps: 0, sampler: None, scheduler: None, cfg: None, prompt: None, tile: 0, overlap: 64, control: None }
    }
}

/// Ein Bereich in Pixeln des Eingangsbildes der Stufe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Details nachbessern.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DetailStage {
    pub enabled: bool,
    /// Bereiche von Hand.
    pub regions: Vec<Region>,
    /// Erkennungsmodell (Ordner `detect`) für automatische Bereiche – die Erkennung selbst ist noch nicht eingebaut
    /// (ONNX-Laufzeit offen, siehe #484); mit Modell und ohne Bereiche endet die Stufe mit einer Meldung.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detector: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub negative: Option<String>,
    /// Stärke 0,05–1 (Standard 0,4).
    pub strength: f32,
    /// Rand um den Bereich in Pixeln (Zusammenhang für das Modell).
    pub padding: u32,
    /// Weiche Kante beim Zurücksetzen in Pixeln.
    pub feather: u32,
    /// Rechengröße der längeren Seite (0 = Standard der Modellfamilie).
    pub size: u32,
    /// Schritte (0 = wie der Auftrag).
    pub steps: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control: Option<Control>,
}

impl Default for DetailStage {
    fn default() -> Self {
        DetailStage { enabled: true, regions: Vec::new(), detector: String::new(), prompt: None, negative: None, strength: 0.4, padding: 32, feather: 16, size: 0, steps: 0, control: None }
    }
}

impl Stage {
    pub fn enabled(&self) -> bool {
        match self {
            Stage::Upscale(s) => s.enabled,
            Stage::Hires(s) => s.enabled,
            Stage::Detail(s) => s.enabled,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Stage::Upscale(_) => "upscale",
            Stage::Hires(_) => "hires",
            Stage::Detail(_) => "detail",
        }
    }

    pub fn control(&self) -> Option<&Control> {
        match self {
            Stage::Upscale(_) => None,
            Stage::Hires(s) => s.control.as_ref(),
            Stage::Detail(s) => s.control.as_ref(),
        }
    }

    /// Alle Pfadfelder der Stufe: Modelle mit ihrer Art, Steuerbilder mit `None`.
    fn paths_mut(&mut self, f: &mut dyn FnMut(Option<super::layout::Category>, &mut String)) {
        use super::layout::Category;
        let control = match self {
            Stage::Upscale(u) => {
                f(Some(Category::Upscale), &mut u.model);
                None
            }
            Stage::Hires(h) => {
                f(Some(Category::Checkpoint), &mut h.model);
                h.control.as_mut()
            }
            Stage::Detail(d) => {
                f(Some(Category::Detect), &mut d.detector);
                d.control.as_mut()
            }
        };
        if let Some(c) = control {
            f(Some(Category::ControlNet), &mut c.model);
            f(None, &mut c.image);
        }
    }
}

/// Was an einer Stufe nicht stimmt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChainError {
    TooManyStages,
    Factor(usize),
    Repeats(usize),
    Strength(usize),
    Steps(usize),
    Overlap(usize),
    Tile(usize),
    Regions(usize),
    EmptyRegion(usize),
    ControlModel(usize),
    ControlStrength(usize),
    Cfg(usize),
}

impl ChainError {
    /// Nummer der Stufe (1-basiert; 0 = die ganze Kette).
    pub fn stage(&self) -> usize {
        match self {
            ChainError::TooManyStages => 0,
            ChainError::Factor(i) | ChainError::Repeats(i) | ChainError::Strength(i) | ChainError::Steps(i) | ChainError::Overlap(i) | ChainError::Tile(i) | ChainError::Regions(i) | ChainError::EmptyRegion(i) | ChainError::ControlModel(i) | ChainError::ControlStrength(i) | ChainError::Cfg(i) => i + 1,
        }
    }

    pub fn text(&self, lang: crate::state::Lang) -> String {
        let de = lang == crate::state::Lang::De;
        let what: String = match self {
            ChainError::TooManyStages => return if de { format!("Höchstens {MAX_STAGES} Stufen.") } else { format!("At most {MAX_STAGES} stages.") },
            ChainError::Factor(_) => lang.t("Faktor: 1–8.", "Factor: 1–8.").into(),
            ChainError::Repeats(_) => lang.t("Wiederholungen: 1–4.", "Repeats: 1–4.").into(),
            ChainError::Strength(_) => lang.t("Stärke: 0,05–1.", "Strength: 0.05–1.").into(),
            ChainError::Steps(_) => lang.t("Schritte: 0–150.", "Steps: 0–150.").into(),
            ChainError::Overlap(_) => lang.t("Überlappung: 16–512 Pixel, kleiner als die halbe Kachel.", "Overlap: 16–512 pixels, less than half a tile.").into(),
            ChainError::Tile(_) => lang.t("Kachel: 0 (automatisch) oder 256–2048, durch 8 teilbar.", "Tile: 0 (automatic) or 256–2048, divisible by 8.").into(),
            ChainError::Regions(_) => if de { format!("Höchstens {MAX_REGIONS} Bereiche.") } else { format!("At most {MAX_REGIONS} regions.") },
            ChainError::EmptyRegion(_) => lang.t("Ein Bereich ist leer.", "A region is empty.").into(),
            ChainError::ControlModel(_) => lang.t("Kein ControlNet-Modell gewählt.", "No ControlNet model selected.").into(),
            ChainError::ControlStrength(_) => lang.t("ControlNet-Stärke: 0–2.", "ControlNet strength: 0–2.").into(),
            ChainError::Cfg(_) => "CFG: 0–30.".into(),
        };
        let n = self.stage();
        match lang {
            crate::state::Lang::De => format!("Stufe {n}: {what}"),
            crate::state::Lang::En => format!("Stage {n}: {what}"),
        }
    }
}

impl Chain {
    /// Stufen, die laufen.
    pub fn active(&self) -> impl Iterator<Item = &Stage> {
        self.stages.iter().filter(|s| s.enabled())
    }

    pub fn is_active(&self) -> bool {
        self.active().next().is_some()
    }

    /// Alle Fehler (ausgeschaltete Stufen werden auch geprüft – sie sollen beim Einschalten gültig sein).
    pub fn validate(&self) -> Vec<ChainError> {
        let mut e = Vec::new();
        if self.stages.len() > MAX_STAGES {
            e.push(ChainError::TooManyStages);
        }
        let strength = |s: f32| s.is_finite() && (0.05..=1.0).contains(&s);
        let control = |c: &Option<Control>, i: usize, e: &mut Vec<ChainError>| {
            if let Some(c) = c {
                if c.model.trim().is_empty() {
                    e.push(ChainError::ControlModel(i));
                }
                if !c.strength_ok() {
                    e.push(ChainError::ControlStrength(i));
                }
            }
        };
        for (i, s) in self.stages.iter().enumerate() {
            match s {
                Stage::Upscale(u) => {
                    if !u.factor.is_finite() || !(1.0..=8.0).contains(&u.factor) {
                        e.push(ChainError::Factor(i));
                    }
                    if !(1..=4).contains(&u.repeats) {
                        e.push(ChainError::Repeats(i));
                    }
                }
                Stage::Hires(h) => {
                    if !strength(h.strength) {
                        e.push(ChainError::Strength(i));
                    }
                    if h.steps > super::params::MAX_STEPS {
                        e.push(ChainError::Steps(i));
                    }
                    if h.tile != 0 && (!(256..=2048).contains(&h.tile) || h.tile % 8 != 0) {
                        e.push(ChainError::Tile(i));
                    }
                    if !(16..=512).contains(&h.overlap) || (h.tile != 0 && h.overlap * 2 >= h.tile) {
                        e.push(ChainError::Overlap(i));
                    }
                    if h.cfg.is_some_and(|c| !c.is_finite() || !(0.0..=30.0).contains(&c)) {
                        e.push(ChainError::Cfg(i));
                    }
                    control(&h.control, i, &mut e);
                }
                Stage::Detail(d) => {
                    if !strength(d.strength) {
                        e.push(ChainError::Strength(i));
                    }
                    if d.steps > super::params::MAX_STEPS {
                        e.push(ChainError::Steps(i));
                    }
                    if d.regions.len() > MAX_REGIONS {
                        e.push(ChainError::Regions(i));
                    }
                    if d.regions.iter().any(|r| r.w == 0 || r.h == 0) {
                        e.push(ChainError::EmptyRegion(i));
                    }
                    control(&d.control, i, &mut e);
                }
            }
        }
        e
    }

    /// Alle Modellpfade der Kette mit ihrer Art (für die Prüfung „liegt in einem Modellordner“).
    pub fn model_paths(&self) -> Vec<(super::layout::Category, String)> {
        use super::layout::Category;
        let mut v = Vec::new();
        for s in &self.stages {
            match s {
                Stage::Upscale(u) if !u.model.trim().is_empty() => v.push((Category::Upscale, u.model.clone())),
                Stage::Hires(h) if !h.model.trim().is_empty() => v.push((Category::Checkpoint, h.model.clone())),
                _ => {}
            }
            if let Some(c) = s.control() {
                v.push((Category::ControlNet, c.model.clone()));
            }
        }
        v
    }

    /// Alle Pfadfelder der Kette (Modelle mit ihrer Art, Steuerbilder mit `None`) – zum Anonymisieren und zum Abbilden
    /// fremder Daten auf die Dateien dieses Rechners.
    pub fn paths_mut(&mut self, mut f: impl FnMut(Option<super::layout::Category>, &mut String)) {
        for s in &mut self.stages {
            s.paths_mut(&mut f);
        }
    }

    /// Größe des Ergebnisses für ein Eingangsbild (nur Hochskalieren ändert sie).
    pub fn output_size(&self, w: u32, h: u32) -> (u32, u32) {
        self.active().fold((w, h), |(w, h), s| match s {
            Stage::Upscale(u) => scaled(w, h, u.factor),
            _ => (w, h),
        })
    }
}

/// `w`×`h` mal `f`, auf ein Vielfaches von 8 gerundet (mindestens 8, höchstens [`MAX_OUTPUT_SIDE`]).
pub fn scaled(w: u32, h: u32, f: f32) -> (u32, u32) {
    let s = |v: u32| (((v as f32 * f) / 8.0).round() as u32 * 8).clamp(8, MAX_OUTPUT_SIDE);
    (s(w), s(h))
}

// ---------------------------------------------------------------------------------------------------------------
// Vorlagen

/// Eine gespeicherte Kette.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Template {
    pub name: String,
    pub chain: Chain,
}

/// Inhalt von `chain-templates.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Templates {
    pub version: u32,
    #[serde(default)]
    pub templates: Vec<Template>,
}

impl Default for Templates {
    fn default() -> Self {
        Templates { version: VERSION, templates: Vec::new() }
    }
}

fn clean_name(n: &str) -> String {
    n.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(80).collect()
}

impl Templates {
    /// Lesen; fehlt die Datei = leer. Unlesbare Einträge fallen weg, eine neuere Version wird nicht gelesen (`Err`).
    pub fn load(data_dir: &Path) -> Result<Templates, String> {
        let p = data_dir.join(FILE);
        let text = match std::fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Templates::default()),
            Err(e) => return Err(e.to_string()),
        };
        Templates::parse(crate::state::strip_bom(&text))
    }

    pub fn parse(text: &str) -> Result<Templates, String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let version = v.get("version").and_then(|x| x.as_u64()).unwrap_or(0);
        if version != u64::from(VERSION) {
            return Err(format!("chain-templates.json: version {version} (expected {VERSION})"));
        }
        let mut out = Templates::default();
        for t in v.get("templates").and_then(|x| x.as_array()).into_iter().flatten() {
            if let Ok(mut t) = serde_json::from_value::<Template>(t.clone()) {
                t.name = clean_name(&t.name);
                if !t.name.is_empty() && out.templates.len() < MAX_TEMPLATES && !out.templates.iter().any(|x| x.name.eq_ignore_ascii_case(&t.name)) {
                    out.templates.push(t);
                }
            }
        }
        Ok(out)
    }

    /// Schreiben (atomar über eine temporäre Datei).
    pub fn save(&self, data_dir: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let p = data_dir.join(FILE);
        let tmp = data_dir.join(format!("{FILE}.tmp"));
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
    }

    pub fn get(&self, name: &str) -> Option<&Template> {
        self.templates.iter().find(|t| t.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Anlegen oder ersetzen (gleicher Name ohne Groß-/Kleinschreibung).
    pub fn put(&mut self, t: Template) -> Result<(), String> {
        let name = clean_name(&t.name);
        if name.is_empty() {
            return Err("empty name".into());
        }
        let t = Template { name, chain: t.chain };
        match self.templates.iter().position(|x| x.name.eq_ignore_ascii_case(&t.name)) {
            Some(i) => self.templates[i] = t,
            None if self.templates.len() >= MAX_TEMPLATES => return Err(format!("at most {MAX_TEMPLATES} templates")),
            None => self.templates.push(t),
        }
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let n = self.templates.len();
        self.templates.retain(|t| !t.name.eq_ignore_ascii_case(name.trim()));
        n != self.templates.len()
    }
}

/// Vorlage als austauschbares JSON.
pub fn export(t: &Template) -> String {
    serde_json::to_string_pretty(&serde_json::json!({ EXPORT_KEY: VERSION, "name": t.name, "chain": t.chain })).unwrap_or_default()
}

/// Exportierte Vorlage lesen und prüfen. Modellpfade bleiben, wie sie sind; ob sie auf diesem Rechner gelten (in einem
/// Modellordner liegen), prüft der Runner beim Ausführen. Steuerbilder einer fremden Vorlage werden entfernt (nie einen
/// Pfad aus fremden Daten lesen); die Stufe nimmt dann ihr eigenes Bild als Vorlage.
pub fn import(text: &str) -> Result<Template, String> {
    let v: serde_json::Value = serde_json::from_str(crate::state::strip_bom(text)).map_err(|e| e.to_string())?;
    match v.get(EXPORT_KEY).and_then(|x| x.as_u64()) {
        Some(n) if n == u64::from(VERSION) => {}
        Some(n) => return Err(format!("{EXPORT_KEY}: version {n} (expected {VERSION})")),
        None => return Err(format!("not a Paneldeck image chain ({EXPORT_KEY} missing)")),
    }
    let mut chain: Chain = serde_json::from_value(v.get("chain").cloned().unwrap_or_default()).map_err(|e| e.to_string())?;
    chain.paths_mut(|cat, p| {
        if cat.is_none() {
            p.clear();
        }
    });
    let errors = chain.validate();
    if let Some(e) = errors.first() {
        return Err(e.text(crate::state::Lang::En));
    }
    let name = clean_name(v.get("name").and_then(|x| x.as_str()).unwrap_or(""));
    Ok(Template { name: if name.is_empty() { "Imported".into() } else { name }, chain })
}

// ---------------------------------------------------------------------------------------------------------------
// Kacheln und Überblenden

pub mod tiles {
    use image::{Rgba, RgbaImage};

    /// Bis zu dieser Kantenlänge läuft der Hires-Durchgang mit `tile = 0` in einem Stück.
    pub const AUTO_SINGLE: u32 = 1536;

    /// Ein Rechteck im Bild.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Rect {
        pub x: u32,
        pub y: u32,
        pub w: u32,
        pub h: u32,
    }

    /// Startpunkte entlang einer Achse: Kacheln der Länge `tile` mit mindestens `overlap` Überlappung, die letzte bündig
    /// am Rand. Ist die Achse nicht länger als eine Kachel, eine Kachel über alles.
    fn starts(len: u32, tile: u32, overlap: u32) -> Vec<u32> {
        if len <= tile {
            return vec![0];
        }
        let step = tile.saturating_sub(overlap).max(8);
        let n = (len - tile).div_ceil(step) + 1;
        (0..n).map(|i| if i + 1 == n { len - tile } else { (i * (len - tile) / (n - 1)) / 8 * 8 }).collect()
    }

    /// Kacheln für ein `w`×`h`-Bild. Kachelseiten sind Vielfache von 8 (das Bild hat solche Maße).
    pub fn plan(w: u32, h: u32, tile: u32, overlap: u32) -> Vec<Rect> {
        let (tw, th) = (tile.min(w), tile.min(h));
        let mut v = Vec::new();
        for y in starts(h, th, overlap) {
            for x in starts(w, tw, overlap) {
                v.push(Rect { x, y, w: tw, h: th });
            }
        }
        v
    }

    /// Gewicht eines Pixels (0–1) für weiches Überblenden: an Rändern, die an andere Kacheln stoßen, linear über
    /// `feather` Pixel ansteigend, an den Bildrändern voll.
    fn weight(x: u32, y: u32, r: Rect, img_w: u32, img_h: u32, feather: u32) -> f32 {
        if feather == 0 {
            return 1.0;
        }
        let f = feather as f32;
        let mut wgt = 1.0f32;
        let ramp = |d: u32| ((d as f32 + 0.5) / f).min(1.0);
        if r.x > 0 {
            wgt = wgt.min(ramp(x));
        }
        if r.y > 0 {
            wgt = wgt.min(ramp(y));
        }
        if r.x + r.w < img_w {
            wgt = wgt.min(ramp(r.w - 1 - x));
        }
        if r.y + r.h < img_h {
            wgt = wgt.min(ramp(r.h - 1 - y));
        }
        wgt.max(1e-4)
    }

    /// Sammelt Kacheln und mischt sie gewichtet.
    pub struct Blender {
        w: u32,
        h: u32,
        acc: Vec<f32>,
        sum: Vec<f32>,
    }

    impl Blender {
        pub fn new(w: u32, h: u32) -> Blender {
            Blender { w, h, acc: vec![0.0; (w * h * 4) as usize], sum: vec![0.0; (w * h) as usize] }
        }

        /// Kachel `tile` (Größe wie `r`) an ihre Stelle mischen.
        pub fn add(&mut self, tile: &RgbaImage, r: Rect, feather: u32) {
            for y in 0..r.h.min(tile.height()) {
                for x in 0..r.w.min(tile.width()) {
                    let (gx, gy) = (r.x + x, r.y + y);
                    if gx >= self.w || gy >= self.h {
                        continue;
                    }
                    let wgt = weight(x, y, r, self.w, self.h, feather);
                    let i = (gy * self.w + gx) as usize;
                    let p = tile.get_pixel(x, y).0;
                    for c in 0..4 {
                        self.acc[i * 4 + c] += f32::from(p[c]) * wgt;
                    }
                    self.sum[i] += wgt;
                }
            }
        }

        /// Ergebnis; Pixel ohne Kachel kommen aus `base`.
        pub fn finish(self, base: &RgbaImage) -> RgbaImage {
            RgbaImage::from_fn(self.w, self.h, |x, y| {
                let i = (y * self.w + x) as usize;
                if self.sum[i] <= 0.0 {
                    return *base.get_pixel(x.min(base.width() - 1), y.min(base.height() - 1));
                }
                let s = self.sum[i];
                Rgba([0, 1, 2, 3].map(|c| (self.acc[i * 4 + c] / s).round().clamp(0.0, 255.0) as u8))
            })
        }
    }

    /// Bereich mit Rand `pad`, an den Bildrand geschoben und auf Vielfache von 8 gebracht (soweit das Bild reicht).
    pub fn padded(r: Rect, pad: u32, img_w: u32, img_h: u32) -> Rect {
        let x0 = r.x.saturating_sub(pad);
        let y0 = r.y.saturating_sub(pad);
        let x1 = (r.x + r.w + pad).min(img_w);
        let y1 = (r.y + r.h + pad).min(img_h);
        let round = |a: u32, b: u32, max: u32| -> (u32, u32) {
            let len = (b - a).div_ceil(8) * 8;
            let len = len.min(max / 8 * 8).max(8.min(max));
            let start = a.min(max - len);
            (start, len)
        };
        let (x, w) = round(x0, x1, img_w);
        let (y, h) = round(y0, y1, img_h);
        Rect { x, y, w, h }
    }

    /// Maske für Inpaint in der Größe `outer` (weiß = neu malen): der innere Bereich `inner` (Bildkoordinaten) weiß, nach
    /// außen über `feather` Pixel weich auslaufend.
    pub fn region_mask(outer: Rect, inner: Rect, feather: u32) -> image::GrayImage {
        image::GrayImage::from_fn(outer.w, outer.h, |x, y| {
            let (gx, gy) = ((outer.x + x) as i64, (outer.y + y) as i64);
            let dx = (inner.x as i64 - gx).max(gx - (inner.x + inner.w) as i64 + 1).max(0);
            let dy = (inner.y as i64 - gy).max(gy - (inner.y + inner.h) as i64 + 1).max(0);
            let d = dx.max(dy) as f32;
            let v = if d == 0.0 {
                1.0
            } else if feather == 0 {
                0.0
            } else {
                (1.0 - d / feather as f32).max(0.0)
            };
            image::Luma([(v * 255.0).round() as u8])
        })
    }

    /// `patch` (Größe `at`) mit der Maske `mask` (gleiche Größe, 255 = ganz `patch`) in `dst` setzen.
    pub fn paste_masked(dst: &mut RgbaImage, patch: &RgbaImage, mask: &image::GrayImage, at: Rect) {
        for y in 0..at.h.min(patch.height()).min(mask.height()) {
            for x in 0..at.w.min(patch.width()).min(mask.width()) {
                let (gx, gy) = (at.x + x, at.y + y);
                if gx >= dst.width() || gy >= dst.height() {
                    continue;
                }
                let a = f32::from(mask.get_pixel(x, y).0[0]) / 255.0;
                if a <= 0.0 {
                    continue;
                }
                let s = patch.get_pixel(x, y).0;
                let d = dst.get_pixel_mut(gx, gy);
                for c in 0..3 {
                    d.0[c] = (f32::from(s[c]) * a + f32::from(d.0[c]) * (1.0 - a)).round() as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tiles::*;
    use super::*;
    use crate::state::Lang;
    use image::{Rgba, RgbaImage};

    fn sample() -> Chain {
        Chain {
            stages: vec![
                Stage::Upscale(UpscaleStage { model: "/m/upscale/4x.safetensors".into(), factor: 1.5, ..Default::default() }),
                Stage::Hires(HiresStage { control: Some(Control { model: "/m/controlnet/tile.safetensors".into(), ..Default::default() }), ..Default::default() }),
                Stage::Detail(DetailStage { regions: vec![Region { x: 10, y: 10, w: 40, h: 40 }], enabled: false, ..Default::default() }),
            ],
        }
    }

    #[test]
    fn chains_round_trip_validate_and_name_their_models() {
        let c = sample();
        assert!(c.validate().is_empty(), "{:?}", c.validate());
        let j = serde_json::to_value(&c).unwrap();
        assert_eq!(j["stages"][0]["stage"], "upscale");
        assert_eq!(j["stages"][1]["control"]["strength"].as_f64().map(|x| (x * 10.0).round()), Some(9.0));
        assert_eq!(serde_json::from_value::<Chain>(j).unwrap(), c);
        // fehlende Felder = Standard
        let s: Chain = serde_json::from_value(serde_json::json!({"stages": [{"stage": "hires"}, {"stage": "upscale", "factor": 4}]})).unwrap();
        assert_eq!(s.stages[0], Stage::Hires(HiresStage::default()));
        assert_eq!(s.output_size(512, 768), (2048, 3072));
        assert_eq!(c.output_size(512, 512), (768, 768));
        assert_eq!(c.active().count(), 2, "ausgeschaltete Stufe läuft nicht");
        assert_eq!(c.model_paths().len(), 2);
        // Fehler je Stufe
        let bad = Chain {
            stages: vec![
                Stage::Upscale(UpscaleStage { factor: 9.0, repeats: 0, ..Default::default() }),
                Stage::Hires(HiresStage { strength: 0.0, tile: 300, overlap: 8, cfg: Some(f32::NAN), control: Some(Control { strength: 3.0, ..Default::default() }), ..Default::default() }),
                Stage::Detail(DetailStage { regions: vec![Region::default()], ..Default::default() }),
            ],
        };
        let e = bad.validate();
        assert_eq!(e, vec![ChainError::Factor(0), ChainError::Repeats(0), ChainError::Strength(1), ChainError::Tile(1), ChainError::Overlap(1), ChainError::Cfg(1), ChainError::ControlModel(1), ChainError::ControlStrength(1), ChainError::EmptyRegion(2)]);
        assert_eq!(e[0].text(Lang::En), "Stage 1: Factor: 1–8.");
        assert!(e[2].text(Lang::De).starts_with("Stufe 2: "));
        assert_eq!(scaled(100, 100, 1.0), (104, 104));
    }

    #[test]
    fn templates_are_saved_exported_and_imported() {
        let dir = std::env::temp_dir().join(format!("pd-img-chain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(Templates::load(&dir).unwrap(), Templates::default(), "fehlt = leer");
        let mut t = Templates::default();
        t.put(Template { name: " Hires x2 \n".into(), chain: sample() }).unwrap();
        t.put(Template { name: "hires X2".into(), chain: Chain::default() }).unwrap();
        assert_eq!(t.templates.len(), 1, "gleicher Name ersetzt");
        assert!(t.put(Template { name: "  ".into(), chain: Chain::default() }).is_err());
        t.put(Template { name: "Detail".into(), chain: sample() }).unwrap();
        t.save(&dir).unwrap();
        let back = Templates::load(&dir).unwrap();
        assert_eq!(back, t);
        assert_eq!(back.get("detail").map(|x| x.name.as_str()), Some("Detail"));
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(text.contains("\"version\": 1"));
        std::fs::write(dir.join(FILE), "{\"version\": 2, \"templates\": []}").unwrap();
        assert!(Templates::load(&dir).is_err(), "neuere Fassung nicht überschreiben");
        assert!(t.remove("DETAIL") && !t.remove("DETAIL"));
        // Austausch
        let ex = export(&Template { name: "Share".into(), chain: sample() });
        assert!(ex.contains("\"paneldeck_image_chain\": 1"));
        let im = import(&ex).unwrap();
        assert_eq!((im.name.as_str(), im.chain.clone()), ("Share", sample()));
        assert!(import("{\"chain\": {}}").unwrap_err().contains("missing"));
        assert!(import("{\"paneldeck_image_chain\": 2}").unwrap_err().contains("version 2"));
        assert!(import("{\"paneldeck_image_chain\": 1, \"chain\": {\"stages\": [{\"stage\": \"upscale\", \"factor\": 20}]}}").unwrap_err().contains("Stage 1"));
        assert!(import("{\"paneldeck_image_chain\": 1, \"chain\": {\"stages\": [{\"stage\": \"warp\"}]}}").is_err(), "unbekannte Stufe");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tiles_cover_the_image_and_blend_without_seams() {
        let p = plan(2048, 1024, 1024, 64);
        assert_eq!(p.len(), 3 * 1, "{p:?}");
        assert_eq!((p[0].x, p.last().unwrap().x + p.last().unwrap().w), (0, 2048));
        for w in p.windows(2) {
            assert!(w[0].x + w[0].w >= w[1].x + 64, "Überlappung {w:?}");
            assert_eq!(w[1].x % 8, 0);
        }
        assert_eq!(plan(512, 512, 1024, 64), vec![Rect { x: 0, y: 0, w: 512, h: 512 }], "kleines Bild = eine Kachel");
        // jede Stelle bedeckt
        for (w, h, t) in [(3000, 1700, 768), (1032, 1032, 1024)] {
            let pl = plan(w, h, t, 64);
            for (x, y) in [(0, 0), (w - 1, h - 1), (w / 2, h / 3)] {
                assert!(pl.iter().any(|r| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h), "{w}x{h} {x},{y}");
            }
        }
        // zwei gleichfarbige Kacheln ergeben überall dieselbe Farbe (keine Kante in der Überlappung)
        let base = RgbaImage::from_pixel(64, 32, Rgba([0, 0, 0, 255]));
        let mut b = Blender::new(64, 32);
        for r in plan(64, 32, 40, 16) {
            b.add(&RgbaImage::from_pixel(r.w, r.h, Rgba([200, 100, 50, 255])), r, 16);
        }
        let out = b.finish(&base);
        assert!(out.pixels().all(|p| p.0 == [200, 100, 50, 255]));
        // verschiedenfarbige: in der Überlappung gemischt
        let pl = plan(64, 32, 40, 16);
        let mut b = Blender::new(64, 32);
        b.add(&RgbaImage::from_pixel(40, 32, Rgba([0, 0, 0, 255])), pl[0], 16);
        b.add(&RgbaImage::from_pixel(40, 32, Rgba([255, 255, 255, 255])), pl[1], 16);
        let out = b.finish(&base);
        assert_eq!(out.get_pixel(0, 0).0[0], 0);
        assert_eq!(out.get_pixel(63, 0).0[0], 255);
        let mid = out.get_pixel(32, 0).0[0];
        assert!(mid > 20 && mid < 235, "{mid}");
    }

    #[test]
    fn regions_get_padding_a_soft_mask_and_are_pasted_back() {
        let r = padded(Rect { x: 10, y: 10, w: 20, h: 20 }, 16, 100, 60);
        assert_eq!((r.x, r.y), (0, 0));
        assert!(r.w % 8 == 0 && r.h % 8 == 0 && r.w >= 46 && r.h >= 46, "{r:?}");
        let edge = padded(Rect { x: 90, y: 50, w: 10, h: 10 }, 16, 100, 60);
        assert!(edge.x + edge.w <= 100 && edge.y + edge.h <= 60, "{edge:?}");
        let inner = Rect { x: 10, y: 10, w: 20, h: 20 };
        let m = region_mask(r, inner, 8);
        assert_eq!(m.get_pixel(15, 15).0[0], 255);
        assert_eq!(m.get_pixel(r.w - 1, r.h - 1).0[0], 0);
        let soft = m.get_pixel(33, 15).0[0];
        assert!(soft > 0 && soft < 255, "{soft}");
        let mut dst = RgbaImage::from_pixel(100, 60, Rgba([0, 0, 0, 255]));
        paste_masked(&mut dst, &RgbaImage::from_pixel(r.w, r.h, Rgba([255, 255, 255, 255])), &m, r);
        assert_eq!(dst.get_pixel(15, 15).0[0], 255);
        assert_eq!(dst.get_pixel(60, 50).0[0], 0, "außerhalb unverändert");
    }
}
