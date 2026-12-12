//! Angaben eines Bildmodells nur aus seiner Datei (#483): Kopf von `.safetensors` (8 Bytes Länge + JSON) bzw. `.gguf`
//! (Schlüssel-Wert-Paare und Tensor-Liste) – nie die Gewichte, nie etwas aus dem Netz. Daraus: Art (Checkpoint, LoRA,
//! VAE, ESRGAN, Embedding), Modellfamilie (SD 1.x, SD 2.x, SDXL, SD3, Flux), vorherrschender Datentyp/Quantisierung und
//! ob ein Checkpoint vollständig ist (Text-Encoder und VAE enthalten).
//!
//! Begrenzt gelesen: Kopf höchstens [`MAX_HEADER`], höchstens [`MAX_TENSORS`] Tensoren, Texte höchstens 1 MiB.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub const MAX_HEADER: u64 = 64 << 20;
pub const MAX_TENSORS: u64 = 200_000;
const MAX_STR: u64 = 1 << 20;

/// Dateiformat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Safetensors,
    Gguf,
    /// Erkennungsmodell (#484, nur im Ordner `detect`): wird gelistet, Paneldeck liest keinen Kopf daraus.
    Onnx,
}

impl Format {
    /// Nach der Endung; `None` = kein unterstütztes Format.
    pub fn of(path: &Path) -> Option<Format> {
        let e = path.extension()?.to_string_lossy().to_ascii_lowercase();
        match e.as_str() {
            "safetensors" => Some(Format::Safetensors),
            "gguf" => Some(Format::Gguf),
            "onnx" => Some(Format::Onnx),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Format::Safetensors => "safetensors",
            Format::Gguf => "gguf",
            Format::Onnx => "onnx",
        }
    }
}

/// Endungen von Pickle-Dateien, die Paneldeck ablehnt (sie können beim Laden Code ausführen).
pub const PICKLE_EXT: [&str; 4] = ["ckpt", "pt", "pth", "bin"];

pub fn is_pickle(path: &Path) -> bool {
    path.extension().is_some_and(|e| PICKLE_EXT.iter().any(|p| e.eq_ignore_ascii_case(p)))
}

/// Modellfamilie (für Größenvorgaben und Standardwerte).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Family {
    Sd1,
    Sd2,
    Sdxl,
    Sd3,
    Flux,
    /// Z-Image (Turbo) – Diffusionsmodell mit Qwen3 als Text-Encoder (`--llm`, #484 Entscheidung 14).
    ZImage,
    /// FLUX.2 (klein) – eigene Architektur, Qwen3 als Text-Encoder (`--llm`).
    Flux2,
    /// Chroma – Flux-Abkömmling ohne CLIP-L, nur T5-XXL.
    Chroma,
    /// Qwen Image – Qwen2.5-VL als Text-Encoder (`--llm`), `flow_shift` 3.
    QwenImage,
    #[default]
    Unknown,
}

impl Family {
    pub fn as_str(self) -> &'static str {
        match self {
            Family::Sd1 => "sd1",
            Family::Sd2 => "sd2",
            Family::Sdxl => "sdxl",
            Family::Sd3 => "sd3",
            Family::Flux => "flux",
            Family::ZImage => "z_image",
            Family::Flux2 => "flux2",
            Family::Chroma => "chroma",
            Family::QwenImage => "qwen_image",
            Family::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Family {
        [Family::Sd1, Family::Sd2, Family::Sdxl, Family::Sd3, Family::Flux, Family::ZImage, Family::Flux2, Family::Chroma, Family::QwenImage].into_iter().find(|f| f.as_str() == s).unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            Family::Sd1 => "SD 1.x",
            Family::Sd2 => "SD 2.x",
            Family::Sdxl => "SDXL",
            Family::Sd3 => "SD3",
            Family::Flux => "Flux",
            Family::ZImage => "Z-Image",
            Family::Flux2 => "FLUX.2",
            Family::Chroma => "Chroma",
            Family::QwenImage => "Qwen Image",
            Family::Unknown => "?",
        }
    }

    /// Größenvorgaben (Breite, Höhe); die erste ist der Standard.
    pub fn sizes(self) -> &'static [(u32, u32)] {
        match self {
            Family::Sd1 | Family::Unknown => &[(512, 512), (512, 768), (768, 512), (640, 640), (768, 768)],
            Family::Sd2 => &[(768, 768), (512, 512), (768, 1024), (1024, 768)],
            Family::Sdxl | Family::Sd3 | Family::Flux | Family::ZImage | Family::Flux2 | Family::Chroma => &[(1024, 1024), (896, 1152), (1152, 896), (832, 1216), (1216, 832), (768, 1344), (1344, 768)],
            // Qwen Image ist auf etwa 1328² trainiert (Seitenverhältnisse laut Modellkarte, auf Vielfache von 8 gerundet).
            Family::QwenImage => &[(1328, 1328), (1664, 928), (928, 1664), (1472, 1104), (1104, 1472), (1024, 1024)],
        }
    }

    /// Standard für Schritte und CFG.
    pub fn defaults(self) -> (u32, f32) {
        match self {
            Family::Sd1 | Family::Sd2 | Family::Unknown => (20, 7.0),
            Family::Sdxl => (25, 6.0),
            Family::Sd3 => (28, 4.5),
            // Flux rechnet ohne CFG (1.0) mit eingebauter Führung (distilled guidance 3.5).
            Family::Flux => (20, 1.0),
            // Wenig-Schritt-Modelle (destilliert): ohne CFG.
            Family::ZImage => (8, 1.0),
            Family::Flux2 => (4, 1.0),
            Family::Chroma => (26, 4.0),
            Family::QwenImage => (20, 2.5),
        }
    }
}

/// Art einer Modelldatei (aus den Tensor-Namen, nicht aus dem Ordner).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Diffusionsmodell; `complete` in [`Info`] sagt, ob Text-Encoder und VAE enthalten sind.
    Checkpoint,
    Lora,
    Vae,
    Upscaler,
    Embedding,
    /// Einzelner Text-Encoder (#484); welcher steht in [`Info::encoder`].
    TextEncoder,
    /// ControlNet (#484).
    ControlNet,
    /// Erkennungsmodell für das automatische Nachbessern (#484: `.onnx` oder YOLOv8 als `.safetensors`).
    Detector,
    #[default]
    Unknown,
}

/// Welcher Text-Encoder (#484): Flux braucht `clip_l` + `t5xxl`, SD3 `clip_l` + `clip_g` + `t5xxl`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Encoder {
    ClipL,
    ClipG,
    T5xxl,
    /// Sprachmodell als Text-Encoder (`--llm`): Qwen3 für Z-Image und FLUX.2 klein, Qwen2.5-VL für Qwen Image.
    Llm,
}

impl Encoder {
    pub fn as_str(self) -> &'static str {
        match self {
            Encoder::ClipL => "clip_l",
            Encoder::ClipG => "clip_g",
            Encoder::T5xxl => "t5xxl",
            Encoder::Llm => "llm",
        }
    }
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Checkpoint => "checkpoint",
            Kind::Lora => "lora",
            Kind::Vae => "vae",
            Kind::Upscaler => "upscaler",
            Kind::Embedding => "embedding",
            Kind::TextEncoder => "text_encoder",
            Kind::ControlNet => "controlnet",
            Kind::Detector => "detector",
            Kind::Unknown => "unknown",
        }
    }
}

/// Was der Kopf verrät.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub format: Option<Format>,
    pub kind: Kind,
    pub family: Family,
    /// Text-Encoder und VAE stecken mit in der Datei (ein „ganzer“ Checkpoint, startbar mit `-m`).
    pub complete: bool,
    pub tensor_count: u64,
    /// Vorherrschender Datentyp nach Größe (`F16`, `BF16`, `Q8_0`, `Q4_K` …).
    pub dtype: Option<String>,
    /// Ausgewählte Metadaten (`modelspec.title`, `ss_base_model_version`, `general.name` …), höchstens 32 Einträge.
    pub metadata: BTreeMap<String, String>,
    /// Bei [`Kind::TextEncoder`]: welcher (#484).
    pub encoder: Option<Encoder>,
}

/// Fehler beim Lesen des Kopfes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MetaError {
    Io(String),
    /// Kein gültiger Kopf (falsches Format, abgeschnitten, zu groß).
    Invalid(String),
    Unsupported,
}

impl MetaError {
    pub fn text(&self, lang: crate::state::Lang) -> String {
        match self {
            MetaError::Io(e) => format!("{}: {e}", lang.t("Datei nicht lesbar", "file not readable")),
            MetaError::Invalid(e) => format!("{}: {e}", lang.t("kein gültiger Modellkopf", "not a valid model header")),
            MetaError::Unsupported => lang.t("Format nicht unterstützt (nur .safetensors und .gguf, Erkennungsmodelle auch .onnx)", "format not supported (only .safetensors and .gguf, detection models also .onnx)").into(),
        }
    }
}

fn inv(s: &str) -> MetaError {
    MetaError::Invalid(s.into())
}

/// Ein Tensor: Name, Datentyp, Anzahl Elemente.
#[derive(Clone, Debug, PartialEq)]
pub struct Tensor {
    pub name: String,
    pub dtype: String,
    pub elements: u64,
}

/// Kopf einer Datei lesen.
pub fn read_file(path: &Path) -> Result<Info, MetaError> {
    let fmt = Format::of(path).ok_or(MetaError::Unsupported)?;
    let f = std::fs::File::open(path).map_err(|e| MetaError::Io(e.to_string()))?;
    let r = std::io::BufReader::new(f);
    let (tensors, meta) = match fmt {
        Format::Safetensors => read_safetensors(r)?,
        Format::Gguf => read_gguf(r)?,
        // ONNX wird nie geöffnet (kein Laufzeitsystem in Paneldeck, #484): nur als Erkennungsmodell gelistet.
        Format::Onnx => return Ok(Info { format: Some(fmt), kind: Kind::Detector, ..Default::default() }),
    };
    let mut info = classify(&tensors, &meta);
    info.format = Some(fmt);
    Ok(info)
}

/// `.safetensors`: `u64` Länge (LE), dann JSON `{name: {dtype, shape, data_offsets}, "__metadata__": {…}}`.
pub fn read_safetensors<R: Read>(mut r: R) -> Result<(Vec<Tensor>, BTreeMap<String, String>), MetaError> {
    let mut len = [0u8; 8];
    r.read_exact(&mut len).map_err(|_| inv("too short"))?;
    let n = u64::from_le_bytes(len);
    if n < 2 || n > MAX_HEADER {
        return Err(inv("header length"));
    }
    let mut buf = Vec::with_capacity(n as usize);
    r.take(n).read_to_end(&mut buf).map_err(|e| MetaError::Io(e.to_string()))?;
    if buf.len() as u64 != n {
        return Err(inv("truncated"));
    }
    let v: serde_json::Value = serde_json::from_slice(&buf).map_err(|e| MetaError::Invalid(e.to_string()))?;
    let o = v.as_object().ok_or_else(|| inv("not an object"))?;
    let mut tensors = Vec::new();
    let mut meta = BTreeMap::new();
    for (k, x) in o {
        if k == "__metadata__" {
            if let Some(m) = x.as_object() {
                for (mk, mv) in m {
                    if let Some(s) = mv.as_str() {
                        meta.insert(mk.clone(), s.chars().take(2000).collect());
                    }
                }
            }
            continue;
        }
        let dtype = x["dtype"].as_str().unwrap_or("?").to_ascii_uppercase();
        let elements = x["shape"].as_array().map(|a| a.iter().filter_map(|d| d.as_u64()).product::<u64>()).unwrap_or(0);
        tensors.push(Tensor { name: k.clone(), dtype, elements });
        if tensors.len() as u64 > MAX_TENSORS {
            return Err(inv("too many tensors"));
        }
    }
    Ok((tensors, meta))
}

struct Rd<R: Read + Seek>(R);

impl<R: Read + Seek> Rd<R> {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], MetaError> {
        let mut b = [0u8; N];
        self.0.read_exact(&mut b).map_err(|_| inv("truncated"))?;
        Ok(b)
    }
    fn u32(&mut self) -> Result<u32, MetaError> {
        Ok(u32::from_le_bytes(self.bytes::<4>()?))
    }
    fn u64(&mut self) -> Result<u64, MetaError> {
        Ok(u64::from_le_bytes(self.bytes::<8>()?))
    }
    fn string(&mut self) -> Result<String, MetaError> {
        let n = self.u64()?;
        if n > MAX_STR {
            return Err(inv("string too long"));
        }
        let mut b = vec![0u8; n as usize];
        self.0.read_exact(&mut b).map_err(|_| inv("truncated"))?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
    fn skip(&mut self, n: u64) -> Result<(), MetaError> {
        self.0.seek(SeekFrom::Current(i64::try_from(n).map_err(|_| inv("size"))?)).map_err(|_| inv("truncated"))?;
        Ok(())
    }
    /// Wert eines Typs lesen; Texte werden zurückgegeben, alles andere übersprungen.
    fn value(&mut self, t: u32, depth: u8) -> Result<Option<String>, MetaError> {
        let fixed = |t: u32| -> Option<u64> {
            match t {
                0 | 1 | 7 => Some(1),
                2 | 3 => Some(2),
                4..=6 => Some(4),
                10..=12 => Some(8),
                _ => None,
            }
        };
        match t {
            8 => Ok(Some(self.string()?)),
            9 => {
                if depth > 2 {
                    return Err(inv("nested arrays"));
                }
                let it = self.u32()?;
                let n = self.u64()?;
                if let Some(sz) = fixed(it) {
                    self.skip(n.checked_mul(sz).ok_or_else(|| inv("size"))?)?;
                } else {
                    if n > 10_000_000 {
                        return Err(inv("array too long"));
                    }
                    for _ in 0..n {
                        self.value(it, depth + 1)?;
                    }
                }
                Ok(None)
            }
            t => match fixed(t) {
                Some(sz) => {
                    self.skip(sz)?;
                    Ok(None)
                }
                None => Err(inv("value type")),
            },
        }
    }
}

/// Name eines ggml-Datentyps.
pub fn ggml_type(t: u32) -> String {
    match t {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        6 => "Q5_0",
        7 => "Q5_1",
        8 => "Q8_0",
        9 => "Q8_1",
        10 => "Q2_K",
        11 => "Q3_K",
        12 => "Q4_K",
        13 => "Q5_K",
        14 => "Q6_K",
        15 => "Q8_K",
        30 => "BF16",
        _ => return format!("T{t}"),
    }
    .into()
}

/// `.gguf`: Kopf, Schlüssel-Wert-Paare (nur Texte gemerkt), Tensor-Liste (Name, Maße, Typ).
pub fn read_gguf<R: Read + Seek>(r: R) -> Result<(Vec<Tensor>, BTreeMap<String, String>), MetaError> {
    let mut rd = Rd(r);
    if &rd.bytes::<4>()? != b"GGUF" {
        return Err(inv("magic"));
    }
    let version = rd.u32()?;
    if !(2..=3).contains(&version) {
        return Err(inv("version"));
    }
    let tensor_count = rd.u64()?;
    let kv_count = rd.u64()?;
    if tensor_count > MAX_TENSORS || kv_count > 100_000 {
        return Err(inv("counts"));
    }
    let mut meta = BTreeMap::new();
    for _ in 0..kv_count {
        let k = rd.string()?;
        let t = rd.u32()?;
        if let Some(s) = rd.value(t, 0)? {
            if meta.len() < 64 && !k.starts_with("tokenizer.") {
                meta.insert(k, s.chars().take(2000).collect());
            }
        }
    }
    let mut tensors = Vec::with_capacity(tensor_count as usize);
    for _ in 0..tensor_count {
        let name = rd.string()?;
        let nd = rd.u32()?;
        if nd > 8 {
            return Err(inv("dimensions"));
        }
        let mut elements: u64 = 1;
        for _ in 0..nd {
            elements = elements.saturating_mul(rd.u64()?);
        }
        let t = rd.u32()?;
        let _offset = rd.u64()?;
        tensors.push(Tensor { name, dtype: ggml_type(t), elements });
    }
    Ok((tensors, meta))
}

/// Bytes je Element eines Datentyps (Blöcke samt Skalierung) – für den vorherrschenden Typ und die Umwandlung.
pub fn bytes_per_element(dtype: &str) -> f64 {
    match dtype {
        "F64" | "I64" => 8.0,
        "F32" | "I32" => 4.0,
        "F16" | "BF16" | "I16" => 2.0,
        "F8_E4M3" | "F8_E5M2" | "I8" | "U8" | "BOOL" => 1.0,
        "Q8_0" => 34.0 / 32.0,
        "Q5_0" => 22.0 / 32.0,
        "Q5_1" => 24.0 / 32.0,
        "Q4_0" => 18.0 / 32.0,
        "Q4_1" => 20.0 / 32.0,
        "Q2_K" => 84.0 / 256.0,
        "Q3_K" => 110.0 / 256.0,
        "Q4_K" => 144.0 / 256.0,
        "Q5_K" => 176.0 / 256.0,
        "Q6_K" => 210.0 / 256.0,
        _ => 2.0,
    }
}

/// Art, Familie und Vollständigkeit aus den Tensor-Namen und Metadaten.
pub fn classify(tensors: &[Tensor], meta: &BTreeMap<String, String>) -> Info {
    let has = |pat: &str| tensors.iter().any(|t| t.name.contains(pat));
    let n = tensors.len() as u64;
    let lora = has("lora_up") || has("lora_down") || has("lora_A.") || has("lora_B.") || has(".lora.") || tensors.iter().any(|t| t.name.starts_with("lora_unet_") || t.name.starts_with("lora_te"));
    // Z-Image (#484): Lumina-artiger Aufbau ohne die Blöcke der anderen Familien
    let diffusion = has("double_blocks.") || has("joint_blocks.") || has("diffusion_model.") || has("input_blocks.") || has("transformer_blocks.") || has("cap_embedder.") || has("noise_refiner.");
    let vae_parts = has("encoder.down") && has("decoder.up");
    let text_enc = has("cond_stage_model.") || has("conditioner.embedders") || has("text_encoders.") || has("text_model.encoder");
    let vae_in = has("first_stage_model.") || has("vae.");
    let esrgan = has("conv_first.weight") || (has("model.0.weight") && has("model.1.sub.")) || (has("body.0.") && has("conv_last"));
    let embedding = !lora && !diffusion && (has("emb_params") || tensors.iter().any(|t| t.name == "clip_l" || t.name == "clip_g")) && n <= 4;
    // ControlNet (#484): eigene Eingangsstufe für das Steuerbild; enthält sonst dieselben Blöcke wie ein UNet.
    let controlnet = !lora && (has("input_hint_block.") || has("controlnet_cond_embedding") || has("control_model.") || has("controlnet_blocks.") || has("controlnet_x_embedder"));
    // YOLOv8 als .safetensors (sd.cpp-Erkennung): Verteilungsschicht `dfl` des Kopfes.
    let detector = !lora && !diffusion && has(".dfl.") && has("model.0.");
    let encoder = if lora || diffusion || controlnet { None } else { encoder_of(tensors) };
    let kind = if lora {
        Kind::Lora
    } else if controlnet {
        Kind::ControlNet
    } else if diffusion {
        Kind::Checkpoint
    } else if embedding {
        Kind::Embedding
    } else if esrgan {
        Kind::Upscaler
    } else if vae_parts {
        Kind::Vae
    } else if detector {
        Kind::Detector
    } else if encoder.is_some() {
        Kind::TextEncoder
    } else {
        Kind::Unknown
    };
    let family = family_of(tensors, meta, kind);
    // vorherrschender Datentyp: nach Bytes, nur Tensoren mit mehr als 1024 Elementen (Normen und Bias sind oft F32)
    let mut by: BTreeMap<&str, f64> = BTreeMap::new();
    for t in tensors.iter().filter(|t| t.elements > 1024) {
        *by.entry(t.dtype.as_str()).or_default() += t.elements as f64 * bytes_per_element(&t.dtype);
    }
    let dtype = by.iter().max_by(|a, b| a.1.total_cmp(b.1)).map(|(k, _)| k.to_string());
    let keep = ["modelspec.title", "modelspec.architecture", "modelspec.description", "ss_base_model_version", "ss_output_name", "ss_sd_model_name", "general.name", "general.architecture"];
    let metadata = meta.iter().filter(|(k, _)| keep.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).take(32).collect();
    Info { format: None, kind, family, complete: kind == Kind::Checkpoint && text_enc && vae_in, tensor_count: n, dtype, metadata, encoder: encoder.filter(|_| kind == Kind::TextEncoder) }
}

/// Einzelner Text-Encoder (#484) nach Tensor-Namen und Breite: CLIP-L (768) bzw. CLIP-G (1280) über die Token-Einbettung
/// (49408 Einträge), T5 über seine Blöcke, ein Sprachmodell über `model.layers`/`blk.`.
fn encoder_of(tensors: &[Tensor]) -> Option<Encoder> {
    let has = |pat: &str| tensors.iter().any(|t| t.name.contains(pat));
    if has("encoder.block.") || has("enc.blk.") || (has("shared.weight") && has("encoder.final_layer_norm")) {
        return Some(Encoder::T5xxl);
    }
    if let Some(t) = tensors.iter().find(|t| t.name.ends_with("token_embedding.weight") && (t.name.contains("text_model") || t.name.starts_with("token_embedding"))) {
        return match t.elements / 49408 {
            768 => Some(Encoder::ClipL),
            1280 => Some(Encoder::ClipG),
            _ => None,
        };
    }
    if has("model.embed_tokens.") || (has("token_embd.weight") && has("blk.0.")) {
        return Some(Encoder::Llm);
    }
    None
}

fn family_of(tensors: &[Tensor], meta: &BTreeMap<String, String>, kind: Kind) -> Family {
    let has = |pat: &str| tensors.iter().any(|t| t.name.contains(pat));
    // Angaben der Trainer (modelspec, kohya) zuerst – bei LoRAs sind die Tensor-Namen mehrdeutig.
    for k in ["modelspec.architecture", "ss_base_model_version", "general.architecture"] {
        if let Some(v) = meta.get(k).map(|v| v.to_ascii_lowercase()) {
            // neuere Familien (#484) vor den älteren – „flux2“ enthält „flux“
            if v.contains("z-image") || v.contains("z_image") || v.contains("zimage") || v.contains("lumina") {
                return Family::ZImage;
            }
            if v.contains("flux2") || v.contains("flux.2") || v.contains("flux-2") {
                return Family::Flux2;
            }
            if v.contains("chroma") {
                return Family::Chroma;
            }
            if v.contains("qwen_image") || v.contains("qwen-image") || v.contains("qwenimage") {
                return Family::QwenImage;
            }
            if v.contains("xl") {
                return Family::Sdxl;
            }
            if v.contains("flux") {
                return Family::Flux;
            }
            if v.contains("sd3") || v.contains("-v3") || v.contains("stable-diffusion-3") {
                return Family::Sd3;
            }
            if v.contains("v2") || v.contains("sd_2") || v.contains("v2-") {
                return Family::Sd2;
            }
            if v.contains("v1") || v.contains("sd_1") {
                return Family::Sd1;
            }
        }
    }
    // #484: Erkennung nach den Tensor-Namen, wie sie stable-diffusion.cpp nutzt (vor Flux, das teils dieselben Blöcke hat)
    if has("cap_embedder.") || (has("noise_refiner.") && has("context_refiner.")) {
        return Family::ZImage;
    }
    if has("double_stream_modulation_img") || has("single_stream_modulation") {
        return Family::Flux2;
    }
    if has("distilled_guidance_layer.") {
        return Family::Chroma;
    }
    // Qwen Image: `transformer_blocks.N.img_mod.1.*` (Flux hat dagegen `double_blocks.N.img_mod.lin.*`)
    if !has("double_blocks.") && (has("img_mod.1.") || (has("txt_norm.") && has("transformer_blocks."))) {
        return Family::QwenImage;
    }
    if has("double_blocks.") || has("single_blocks.") || has("single_transformer_blocks.") || (kind == Kind::ControlNet && has("controlnet_x_embedder")) {
        return Family::Flux;
    }
    if has("joint_blocks.") {
        return Family::Sd3;
    }
    if has("conditioner.embedders.1") || has("label_emb.0.0") || has("lora_te2_") || has("add_embedding.linear") {
        return Family::Sdxl;
    }
    if has("cond_stage_model.model.") {
        return Family::Sd2;
    }
    if has("cond_stage_model.transformer") || has("input_blocks.") || (kind == Kind::Lora && (has("lora_unet_down_blocks") || has("lora_unet_input_blocks"))) {
        return Family::Sd1;
    }
    Family::Unknown
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Kopf einer `.safetensors`-Datei aus (Name, Datentyp, Form) und Metadaten.
    pub(crate) fn safetensors(tensors: &[(&str, &str, &[u64])], meta: &[(&str, &str)]) -> Vec<u8> {
        let mut o = serde_json::Map::new();
        let mut off = 0u64;
        for (n, d, s) in tensors {
            let len: u64 = s.iter().product::<u64>() * 2;
            o.insert(n.to_string(), serde_json::json!({"dtype": d, "shape": s, "data_offsets": [off, off + len]}));
            off += len;
        }
        if !meta.is_empty() {
            o.insert("__metadata__".into(), serde_json::Value::Object(meta.iter().map(|(k, v)| (k.to_string(), serde_json::Value::String(v.to_string()))).collect()));
        }
        let h = serde_json::to_vec(&o).unwrap();
        let mut out = (h.len() as u64).to_le_bytes().to_vec();
        out.extend(h);
        out
    }

    /// Kopf einer `.gguf`-Datei mit einem Text-Paar und Tensoren (Name, Typ, Maße).
    pub(crate) fn gguf(kv: &[(&str, &str)], tensors: &[(&str, u32, &[u64])]) -> Vec<u8> {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend((tensors.len() as u64).to_le_bytes());
        b.extend((kv.len() as u64 + 1).to_le_bytes());
        let s = |b: &mut Vec<u8>, t: &str| {
            b.extend((t.len() as u64).to_le_bytes());
            b.extend(t.as_bytes());
        };
        // ein Array aus u32 (wird übersprungen)
        s(&mut b, "x.ints");
        b.extend(9u32.to_le_bytes());
        b.extend(4u32.to_le_bytes());
        b.extend(3u64.to_le_bytes());
        for i in 0..3u32 {
            b.extend(i.to_le_bytes());
        }
        for (k, v) in kv {
            s(&mut b, k);
            b.extend(8u32.to_le_bytes());
            s(&mut b, v);
        }
        for (n, t, dims) in tensors {
            s(&mut b, n);
            b.extend((dims.len() as u32).to_le_bytes());
            for d in *dims {
                b.extend(d.to_le_bytes());
            }
            b.extend(t.to_le_bytes());
            b.extend(0u64.to_le_bytes());
        }
        b
    }

    pub(crate) fn sd15_checkpoint() -> Vec<u8> {
        safetensors(
            &[
                ("model.diffusion_model.input_blocks.0.0.weight", "F16", &[320, 4, 3, 3]),
                ("cond_stage_model.transformer.text_model.embeddings.token_embedding.weight", "F16", &[49408, 768]),
                ("first_stage_model.encoder.down.0.block.0.conv1.weight", "F16", &[128, 128, 3, 3]),
                ("first_stage_model.decoder.up.0.block.0.conv1.weight", "F16", &[128, 128, 3, 3]),
                ("model.diffusion_model.out.0.bias", "F32", &[320]),
            ],
            &[],
        )
    }

    fn info(bytes: &[u8]) -> Info {
        let (t, m) = read_safetensors(bytes).unwrap();
        classify(&t, &m)
    }

    #[test]
    fn families_and_kinds_come_from_the_tensor_names() {
        let i = info(&sd15_checkpoint());
        assert_eq!((i.kind, i.family, i.complete, i.dtype.as_deref()), (Kind::Checkpoint, Family::Sd1, true, Some("F16")));
        let xl = safetensors(&[("conditioner.embedders.1.model.ln_final.weight", "F16", &[1280, 1280]), ("model.diffusion_model.label_emb.0.0.weight", "F16", &[1280, 2816])], &[]);
        assert_eq!((info(&xl).kind, info(&xl).family, info(&xl).complete), (Kind::Checkpoint, Family::Sdxl, false));
        let flux = safetensors(&[("double_blocks.0.img_attn.proj.weight", "BF16", &[3072, 3072]), ("single_blocks.0.linear1.weight", "BF16", &[21504, 3072])], &[]);
        assert_eq!((info(&flux).kind, info(&flux).family, info(&flux).dtype.as_deref()), (Kind::Checkpoint, Family::Flux, Some("BF16")));
        let sd3 = safetensors(&[("model.diffusion_model.joint_blocks.0.x_block.attn.qkv.weight", "F16", &[4608, 1536])], &[]);
        assert_eq!(info(&sd3).family, Family::Sd3);
        let sd2 = safetensors(&[("cond_stage_model.model.transformer.resblocks.0.attn.in_proj_weight", "F16", &[3072, 1024]), ("model.diffusion_model.input_blocks.0.0.weight", "F16", &[320, 4, 3, 3])], &[]);
        assert_eq!(info(&sd2).family, Family::Sd2);
        // LoRA: Familie aus den Metadaten der Trainer, sonst aus den Namen
        let l = safetensors(&[("lora_unet_down_blocks_0_attentions_0_proj_in.lora_down.weight", "F16", &[4, 320])], &[("ss_base_model_version", "sdxl_base_v1-0")]);
        assert_eq!((info(&l).kind, info(&l).family), (Kind::Lora, Family::Sdxl));
        let l1 = safetensors(&[("lora_unet_down_blocks_0_attentions_0_proj_in.lora_down.weight", "F16", &[4, 320])], &[]);
        assert_eq!((info(&l1).kind, info(&l1).family), (Kind::Lora, Family::Sd1));
        let l2 = safetensors(&[("lora_te2_text_model_encoder_layers_0_mlp_fc1.lora_up.weight", "F16", &[5120, 4])], &[("modelspec.architecture", "stable-diffusion-xl-v1-base/lora")]);
        assert_eq!(info(&l2).family, Family::Sdxl);
        let vae = safetensors(&[("encoder.down.0.block.0.conv1.weight", "F32", &[128, 128, 3, 3]), ("decoder.up.0.block.0.conv1.weight", "F32", &[128, 128, 3, 3])], &[]);
        assert_eq!(info(&vae).kind, Kind::Vae);
        let esr = safetensors(&[("conv_first.weight", "F32", &[64, 3, 3, 3]), ("body.0.rdb1.conv1.weight", "F32", &[32, 64, 3, 3])], &[]);
        assert_eq!(info(&esr).kind, Kind::Upscaler);
        let emb = safetensors(&[("emb_params", "F32", &[8, 768])], &[]);
        assert_eq!(info(&emb).kind, Kind::Embedding);
        // #484: Text-Encoder, ControlNet, Erkennung
        let cl = safetensors(&[("text_model.embeddings.token_embedding.weight", "F16", &[49408, 768]), ("text_model.encoder.layers.0.mlp.fc1.weight", "F16", &[3072, 768])], &[]);
        assert_eq!((info(&cl).kind, info(&cl).encoder, info(&cl).complete), (Kind::TextEncoder, Some(Encoder::ClipL), false));
        let cg = safetensors(&[("text_model.embeddings.token_embedding.weight", "F16", &[49408, 1280])], &[]);
        assert_eq!(info(&cg).encoder, Some(Encoder::ClipG));
        let t5 = safetensors(&[("encoder.block.0.layer.0.SelfAttention.q.weight", "F16", &[4096, 4096]), ("shared.weight", "F16", &[32128, 4096])], &[]);
        assert_eq!((info(&t5).kind, info(&t5).encoder), (Kind::TextEncoder, Some(Encoder::T5xxl)));
        let cn = safetensors(&[("control_model.input_hint_block.0.weight", "F16", &[16, 3, 3, 3]), ("control_model.input_blocks.0.0.weight", "F16", &[320, 4, 3, 3])], &[]);
        assert_eq!((info(&cn).kind, info(&cn).family, info(&cn).encoder), (Kind::ControlNet, Family::Sd1, None));
        let yolo = safetensors(&[("model.0.conv.weight", "F16", &[16, 3, 3, 3]), ("model.22.dfl.conv.weight", "F16", &[1, 16, 1, 1])], &[]);
        assert_eq!(info(&yolo).kind, Kind::Detector);
        assert_eq!(Format::of(Path::new("face.onnx")), Some(Format::Onnx));
        let i = info(&safetensors(&[("x", "F16", &[1])], &[("modelspec.title", "My model"), ("other", "y")]));
        assert_eq!((i.kind, i.metadata.len(), i.metadata.get("modelspec.title").map(String::as_str)), (Kind::Unknown, 1, Some("My model")));
    }

    #[test]
    fn newer_families_are_told_apart_from_flux() {
        // #484 Entscheidung 14: Z-Image, FLUX.2, Chroma, Qwen Image (Tensor-Namen wie in stable-diffusion.cpp)
        let z = safetensors(&[("model.diffusion_model.cap_embedder.0.weight", "BF16", &[2560]), ("model.diffusion_model.layers.0.attention.qkv.weight", "BF16", &[11520, 3840])], &[]);
        assert_eq!((info(&z).kind, info(&z).family, info(&z).complete), (Kind::Checkpoint, Family::ZImage, false));
        let z2 = safetensors(&[("noise_refiner.0.attention.qkv.weight", "BF16", &[11520, 3840]), ("context_refiner.0.attention.qkv.weight", "BF16", &[11520, 3840])], &[]);
        assert_eq!((info(&z2).kind, info(&z2).family), (Kind::Checkpoint, Family::ZImage));
        let f2 = safetensors(&[("double_blocks.0.img_attn.qkv.weight", "BF16", &[9216, 3072]), ("double_stream_modulation_img.lin.weight", "BF16", &[18432, 3072])], &[]);
        assert_eq!(info(&f2).family, Family::Flux2);
        let chroma = safetensors(&[("double_blocks.0.img_attn.qkv.weight", "BF16", &[9216, 3072]), ("distilled_guidance_layer.in_proj.weight", "BF16", &[5120, 64])], &[]);
        assert_eq!(info(&chroma).family, Family::Chroma);
        let qwen = safetensors(&[("transformer_blocks.0.img_mod.1.weight", "BF16", &[18432, 3072]), ("txt_norm.weight", "BF16", &[3584])], &[]);
        assert_eq!((info(&qwen).kind, info(&qwen).family), (Kind::Checkpoint, Family::QwenImage));
        // Flux bleibt Flux (img_mod.lin in double_blocks ist kein Qwen Image)
        let flux = safetensors(&[("double_blocks.0.img_mod.lin.weight", "BF16", &[18432, 3072]), ("double_blocks.0.txt_mod.lin.weight", "BF16", &[18432, 3072])], &[]);
        assert_eq!(info(&flux).family, Family::Flux);
        // GGUF/LoRA-Metadaten: „flux2“ vor „flux“
        let l = safetensors(&[("lora_unet_x.lora_down.weight", "F16", &[4, 8])], &[("modelspec.architecture", "flux.2-klein/lora")]);
        assert_eq!(info(&l).family, Family::Flux2);
        for f in [Family::ZImage, Family::Flux2, Family::Chroma, Family::QwenImage] {
            assert_eq!(Family::parse(f.as_str()), f);
            assert!(f.sizes().iter().all(|(w, h)| w % 8 == 0 && h % 8 == 0));
        }
        assert_eq!(Family::ZImage.defaults(), (8, 1.0));
    }

    #[test]
    fn broken_headers_are_errors_not_panics() {
        assert!(read_safetensors(&b"\x01"[..]).is_err());
        assert!(read_safetensors(&u64::MAX.to_le_bytes()[..]).is_err(), "zu groß");
        let mut b = 100u64.to_le_bytes().to_vec();
        b.extend(b"{}");
        assert!(read_safetensors(&b[..]).is_err(), "abgeschnitten");
        let mut b = 2u64.to_le_bytes().to_vec();
        b.extend(b"[]");
        assert!(read_safetensors(&b[..]).is_err(), "kein Objekt");
        assert!(read_gguf(std::io::Cursor::new(b"GGUX".to_vec())).is_err());
        let g = gguf(&[], &[("a", 1, &[4])]);
        assert!(read_gguf(std::io::Cursor::new(g[..g.len() - 3].to_vec())).is_err());
        for n in 0..40 {
            let _ = read_gguf(std::io::Cursor::new(gguf(&[("general.name", "x")], &[("t", 8, &[2, 2])])[..n].to_vec()));
        }
    }

    #[test]
    fn gguf_tensors_and_texts_are_read() {
        let g = gguf(&[("general.name", "flux1-schnell"), ("tokenizer.ggml.model", "gpt2")], &[("double_blocks.0.img_attn.proj.weight", 12, &[3072, 3072]), ("single_blocks.0.norm.scale", 0, &[128])]);
        let (t, m) = read_gguf(std::io::Cursor::new(g)).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].dtype.as_str(), t[0].elements), ("Q4_K", 3072 * 3072));
        assert_eq!(m.get("general.name").map(String::as_str), Some("flux1-schnell"));
        assert!(!m.contains_key("tokenizer.ggml.model"), "Tokenizer-Listen werden nicht gemerkt");
        let i = classify(&t, &m);
        assert_eq!((i.kind, i.family, i.dtype.as_deref()), (Kind::Checkpoint, Family::Flux, Some("Q4_K")));
        assert_eq!(Format::of(Path::new("a.GGUF")), Some(Format::Gguf));
        assert!(is_pickle(Path::new("x.ckpt")) && is_pickle(Path::new("x.PTH")) && !is_pickle(Path::new("x.safetensors")));
    }
}
