//! Begrenzter Leser für den Kopf von GGUF-Dateien (#404, ohne eigenes Crate).
//!
//! Aufbau (https://github.com/ggml-org/ggml/blob/master/docs/gguf.md, Version 2 und 3, Little Endian): `GGUF`,
//! `u32 version`, `u64 tensor_count`, `u64 kv_count`, dann die Schlüssel-Wert-Paare (Schlüssel = `u64` Länge + UTF-8,
//! `u32` Typ, Wert). Gelesen werden nur die Schlüssel, die die Modellliste braucht; alles andere (auch die großen
//! Listen des Tokenizers mit 150 000 Einträgen) wird ohne Speicher übersprungen. Harte Grenzen: höchstens
//! [`Limits::max_bytes`] Kopf, Zeichenketten bis [`Limits::max_string`], höchstens [`Limits::max_kv`] Paare und
//! [`Limits::max_array`] Elemente je Liste, Verschachtelung bis [`Limits::max_depth`]. Alles kommt nur aus der Datei
//! selbst, nie aus dem Netz.

use std::io::{BufReader, Read, Seek};
use std::path::Path;

/// Grenzen beim Lesen.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// So weit darf der Kopf in die Datei reichen (Bytes ab dem Anfang).
    pub max_bytes: u64,
    /// Längste Zeichenkette, die gelesen wird (die Chat-Vorlage ist oft 5–20 KB); längere werden übersprungen.
    pub max_string: u64,
    pub max_kv: u64,
    pub max_array: u64,
    pub max_depth: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_bytes: 64 << 20, max_string: 1 << 20, max_kv: 100_000, max_array: 1 << 26, max_depth: 4 }
    }
}

/// Fehler beim Lesen (technisch; die Oberfläche zeigt nur „keine GGUF-Datei“ bzw. „beschädigt“).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GgufError {
    /// Kein `GGUF` am Anfang.
    NotGguf,
    /// Version, die der Leser nicht kennt (1 hatte 32-Bit-Längen).
    Version(u32),
    /// Kopf größer als erlaubt, zu viele Paare/Elemente oder zu tief verschachtelt.
    TooLarge(&'static str),
    /// Unbekannter Werttyp oder abgeschnittene Datei.
    Malformed(String),
    Io(String),
}

impl std::fmt::Display for GgufError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GgufError::NotGguf => write!(f, "not a GGUF file"),
            GgufError::Version(v) => write!(f, "unsupported GGUF version {v}"),
            GgufError::TooLarge(w) => write!(f, "GGUF header too large ({w})"),
            GgufError::Malformed(m) => write!(f, "malformed GGUF header: {m}"),
            GgufError::Io(m) => write!(f, "{m}"),
        }
    }
}

/// Empfohlene Sampling-Werte des Modells (`general.sampling.*`, falls die Datei sie nennt).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sampling {
    pub temp: Option<f64>,
    pub top_k: Option<u64>,
    pub top_p: Option<f64>,
    pub min_p: Option<f64>,
    pub repeat_penalty: Option<f64>,
}

/// Was der Kopf über das Modell verrät.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GgufInfo {
    pub version: u32,
    pub tensor_count: u64,
    pub kv_count: u64,
    pub arch: String,
    pub name: Option<String>,
    pub basename: Option<String>,
    /// z. B. `8B`, `0.5B`, `8x7B`.
    pub size_label: Option<String>,
    /// `general.file_type` (Quantisierung, siehe [`quant_name`]).
    pub file_type: Option<u64>,
    pub license: Option<String>,
    pub license_name: Option<String>,
    /// Trainierte Kontextlänge (`<arch>.context_length`).
    pub context_length: Option<u64>,
    pub block_count: Option<u64>,
    pub embedding_length: Option<u64>,
    pub head_count: Option<u64>,
    pub head_count_kv: Option<u64>,
    pub key_length: Option<u64>,
    pub value_length: Option<u64>,
    /// Anzahl der Experten eines MoE-Modells (`<arch>.expert_count`, #409); `None` bzw. 0/1 = kein MoE.
    pub expert_count: Option<u64>,
    /// `tokenizer.chat_template` vorhanden?
    pub has_chat_template: bool,
    /// Die Vorlage behandelt Werkzeuge (`tools`/`tool_calls` kommen darin vor).
    pub template_tools: bool,
    /// Teil `split_no` (0-basiert) von `split_count`, falls die Datei geteilt ist.
    pub split_no: Option<u64>,
    pub split_count: Option<u64>,
    pub sampling: Sampling,
    /// Bild-Projektor (`general.architecture = clip`) mit Bild- bzw. Ton-Teil.
    pub clip_vision: Option<bool>,
    pub clip_audio: Option<bool>,
    /// Die Datei nennt alle drei FIM-Tokens (Präfix, Suffix, Mitte – `tokenizer.ggml.fim_pre/suf/mid_token_id` bzw. die
    /// älteren `prefix/suffix/middle_token_id`) für die KI-Inline-Vervollständigung (#397). `false` heißt nicht „kein
    /// FIM“: llama.cpp erkennt FIM-Tokens auch am Text des Vokabulars.
    pub fim_tokens: bool,
}

impl GgufInfo {
    /// Mixture-of-Experts-Modell (mehr als ein Experte)?
    pub fn is_moe(&self) -> bool {
        self.expert_count.is_some_and(|n| n > 1)
    }

    /// Ein Projektor (`mmproj`) statt eines Chat-Modells?
    pub fn is_projector(&self) -> bool {
        self.arch == "clip" || self.clip_vision.is_some() || self.clip_audio.is_some()
    }

    /// Bezeichnung der Quantisierung (`Q4_K_M` …), falls bekannt.
    pub fn quant(&self) -> Option<&'static str> {
        self.file_type.and_then(quant_name)
    }
}

/// Name einer `general.file_type` (`LlamaFileType` in `gguf-py/gguf/constants.py` von llama.cpp).
pub fn quant_name(t: u64) -> Option<&'static str> {
    Some(match t {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        36 => "TQ1_0",
        37 => "TQ2_0",
        38 => "MXFP4_MOE",
        39 => "NVFP4",
        40 => "Q1_0",
        41 => "Q2_0",
        42 => "F8_E4M3",
        _ => return None,
    })
}

/// Quantisierung aus dem Dateinamen (`…-Q4_K_M.gguf`, `….q8_0.gguf`), wenn der Kopf keine nennt.
pub fn quant_from_name(name: &str) -> Option<String> {
    let up = name.to_ascii_uppercase();
    let bytes = up.as_bytes();
    let known = ["IQ1_S", "IQ1_M", "IQ2_XXS", "IQ2_XS", "IQ2_S", "IQ2_M", "IQ3_XXS", "IQ3_XS", "IQ3_S", "IQ3_M", "IQ4_NL", "IQ4_XS", "Q2_K_S", "Q2_K", "Q3_K_S", "Q3_K_M", "Q3_K_L", "Q4_K_S", "Q4_K_M", "Q4_0", "Q4_1", "Q5_K_S", "Q5_K_M", "Q5_0", "Q5_1", "Q6_K", "Q8_0", "BF16", "F16", "F32", "MXFP4"];
    let mut best: Option<&str> = None;
    for k in known {
        let mut from = 0;
        while let Some(i) = up[from..].find(k).map(|i| i + from) {
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let end = i + k.len();
            let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if before_ok && after_ok && best.is_none_or(|b| k.len() > b.len()) {
                best = Some(k);
            }
            from = i + 1;
        }
    }
    best.map(str::to_string)
}

/// Größenangabe aus dem Dateinamen (`Llama-3.1-8B-Instruct` → `8B`, `qwen2.5-0.5b` → `0.5B`, `8x7B`).
pub fn size_from_name(name: &str) -> Option<String> {
    let number = |s: &str| !s.is_empty() && !s.starts_with('.') && !s.ends_with('.') && s.bytes().all(|b| b.is_ascii_digit() || b == b'.') && s.bytes().filter(|b| *b == b'.').count() <= 1;
    for tok in name.split(['-', '_', ' ']) {
        let (num, unit) = match tok.char_indices().last() {
            Some((i, c)) if matches!(c, 'b' | 'B' | 'm' | 'M') => (&tok[..i], c.to_ascii_uppercase()),
            _ => continue,
        };
        // Mischung von Experten: `8x7B`
        let ok = match num.split_once(['x', 'X']) {
            Some((n, e)) => !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && number(e),
            None => number(num),
        };
        if ok {
            return Some(format!("{}{unit}", num.replace('X', "x")));
        }
    }
    None
}

/// Kopf einer Datei lesen.
pub fn read_file(path: &Path, lim: Limits) -> Result<GgufInfo, GgufError> {
    let f = std::fs::File::open(path).map_err(|e| GgufError::Io(e.to_string()))?;
    read(BufReader::with_capacity(64 * 1024, f), lim)
}

/// Werttypen (gguf.md: 0 UINT8 … 12 FLOAT64).
const T_U8: u32 = 0;
const T_I8: u32 = 1;
const T_U16: u32 = 2;
const T_I16: u32 = 3;
const T_U32: u32 = 4;
const T_I32: u32 = 5;
const T_F32: u32 = 6;
const T_BOOL: u32 = 7;
const T_STRING: u32 = 8;
const T_ARRAY: u32 = 9;
const T_U64: u32 = 10;
const T_I64: u32 = 11;
const T_F64: u32 = 12;

/// Gelesener Wert (nur die Formen, die der Leser behält).
#[derive(Debug)]
enum Val {
    U(u64),
    I(i64),
    F(f64),
    B(bool),
    /// Zeichenkette (`None` = länger als erlaubt, übersprungen).
    S(Option<String>),
    /// Liste (übersprungen).
    Skipped,
}

impl Val {
    fn as_u64(&self) -> Option<u64> {
        match *self {
            Val::U(u) => Some(u),
            Val::I(i) if i >= 0 => Some(i as u64),
            _ => None,
        }
    }
    fn as_f64(&self) -> Option<f64> {
        match *self {
            Val::F(f) if f.is_finite() => Some(f),
            Val::U(u) => Some(u as f64),
            Val::I(i) => Some(i as f64),
            _ => None,
        }
    }
    fn into_string(self) -> Option<String> {
        match self {
            Val::S(s) => s,
            _ => None,
        }
    }
}

struct Rd<R: Read + Seek> {
    r: R,
    pos: u64,
    lim: Limits,
}

impl<R: Read + Seek> Rd<R> {
    fn need(&self, n: u64) -> Result<(), GgufError> {
        if self.pos.saturating_add(n) > self.lim.max_bytes {
            return Err(GgufError::TooLarge("header"));
        }
        Ok(())
    }

    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], GgufError> {
        self.need(N as u64)?;
        let mut b = [0u8; N];
        self.r.read_exact(&mut b).map_err(|e| GgufError::Malformed(format!("truncated ({e})")))?;
        self.pos += N as u64;
        Ok(b)
    }

    fn u32(&mut self) -> Result<u32, GgufError> {
        Ok(u32::from_le_bytes(self.bytes::<4>()?))
    }

    fn u64(&mut self) -> Result<u64, GgufError> {
        Ok(u64::from_le_bytes(self.bytes::<8>()?))
    }

    fn skip(&mut self, n: u64) -> Result<(), GgufError> {
        self.need(n)?;
        let off = i64::try_from(n).map_err(|_| GgufError::TooLarge("skip"))?;
        self.r.seek_relative(off).map_err(|e| GgufError::Io(e.to_string()))?;
        self.pos += n;
        Ok(())
    }

    /// Zeichenkette lesen (`None` = länger als `max_string`, übersprungen).
    fn string(&mut self) -> Result<Option<String>, GgufError> {
        let len = self.u64()?;
        if len > self.lim.max_string {
            self.skip(len)?;
            return Ok(None);
        }
        self.need(len)?;
        let mut buf = vec![0u8; len as usize];
        self.r.read_exact(&mut buf).map_err(|e| GgufError::Malformed(format!("truncated string ({e})")))?;
        self.pos += len;
        Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
    }

    fn scalar_size(t: u32) -> Option<u64> {
        Some(match t {
            T_U8 | T_I8 | T_BOOL => 1,
            T_U16 | T_I16 => 2,
            T_U32 | T_I32 | T_F32 => 4,
            T_U64 | T_I64 | T_F64 => 8,
            _ => return None,
        })
    }

    fn value(&mut self, t: u32, depth: u32) -> Result<Val, GgufError> {
        Ok(match t {
            T_U8 => Val::U(self.bytes::<1>()?[0] as u64),
            T_I8 => Val::I(self.bytes::<1>()?[0] as i8 as i64),
            T_U16 => Val::U(u16::from_le_bytes(self.bytes::<2>()?) as u64),
            T_I16 => Val::I(i16::from_le_bytes(self.bytes::<2>()?) as i64),
            T_U32 => Val::U(self.u32()? as u64),
            T_I32 => Val::I(i32::from_le_bytes(self.bytes::<4>()?) as i64),
            T_F32 => Val::F(f32::from_le_bytes(self.bytes::<4>()?) as f64),
            T_BOOL => Val::B(self.bytes::<1>()?[0] != 0),
            T_STRING => Val::S(self.string()?),
            T_U64 => Val::U(self.u64()?),
            T_I64 => Val::I(i64::from_le_bytes(self.bytes::<8>()?)),
            T_F64 => Val::F(f64::from_le_bytes(self.bytes::<8>()?)),
            T_ARRAY => {
                if depth >= self.lim.max_depth {
                    return Err(GgufError::TooLarge("nesting"));
                }
                let et = self.u32()?;
                let n = self.u64()?;
                if n > self.lim.max_array {
                    return Err(GgufError::TooLarge("array"));
                }
                if let Some(sz) = Self::scalar_size(et) {
                    self.skip(n.checked_mul(sz).ok_or(GgufError::TooLarge("array"))?)?;
                } else if et == T_STRING {
                    for _ in 0..n {
                        let len = self.u64()?;
                        self.skip(len)?;
                    }
                } else if et == T_ARRAY {
                    for _ in 0..n {
                        self.value(T_ARRAY, depth + 1)?;
                    }
                } else {
                    return Err(GgufError::Malformed(format!("unknown array element type {et}")));
                }
                Val::Skipped
            }
            other => return Err(GgufError::Malformed(format!("unknown value type {other}"))),
        })
    }
}

/// Kopf aus einem Datenstrom lesen (Tests: aus dem Speicher).
pub fn read<R: Read + Seek>(r: R, lim: Limits) -> Result<GgufInfo, GgufError> {
    let mut rd = Rd { r, pos: 0, lim };
    let magic = rd.bytes::<4>().map_err(|_| GgufError::NotGguf)?;
    if &magic != b"GGUF" {
        return Err(GgufError::NotGguf);
    }
    let version = rd.u32()?;
    if !(2..=3).contains(&version) {
        return Err(GgufError::Version(version));
    }
    let tensor_count = rd.u64()?;
    let kv_count = rd.u64()?;
    if kv_count > lim.max_kv {
        return Err(GgufError::TooLarge("kv count"));
    }
    let mut info = GgufInfo { version, tensor_count, kv_count, ..Default::default() };
    // Schlüssel mit Architektur-Vorsatz (`llama.context_length`); die Architektur kann später kommen.
    let mut arch_keys: Vec<(String, Val)> = Vec::new();
    // FIM-Tokens: Bit 0 = Präfix, 1 = Suffix, 2 = Mitte.
    let mut fim = 0u8;
    const ARCH_SUFFIXES: [&str; 8] = [".context_length", ".block_count", ".embedding_length", ".attention.head_count", ".attention.head_count_kv", ".attention.key_length", ".attention.value_length", ".expert_count"];
    for _ in 0..kv_count {
        let key = rd.string()?.ok_or(GgufError::TooLarge("key"))?;
        let t = rd.u32()?;
        let v = rd.value(t, 0)?;
        match key.as_str() {
            "general.architecture" => info.arch = v.into_string().unwrap_or_default(),
            "general.name" => info.name = v.into_string(),
            "general.basename" => info.basename = v.into_string(),
            "general.size_label" => info.size_label = v.into_string(),
            "general.file_type" => info.file_type = v.as_u64(),
            "general.license" => info.license = v.into_string(),
            "general.license.name" => info.license_name = v.into_string(),
            "general.sampling.temp" => info.sampling.temp = v.as_f64(),
            "general.sampling.top_k" => info.sampling.top_k = v.as_u64(),
            "general.sampling.top_p" => info.sampling.top_p = v.as_f64(),
            "general.sampling.min_p" => info.sampling.min_p = v.as_f64(),
            "general.sampling.penalty_repeat" => info.sampling.repeat_penalty = v.as_f64(),
            "split.no" => info.split_no = v.as_u64(),
            "split.count" => info.split_count = v.as_u64(),
            "clip.has_vision_encoder" => info.clip_vision = Some(matches!(v, Val::B(true))),
            "clip.has_audio_encoder" => info.clip_audio = Some(matches!(v, Val::B(true))),
            "tokenizer.chat_template" => {
                info.has_chat_template = true;
                if let Val::S(Some(s)) = &v {
                    info.template_tools = s.contains("tools") || s.contains("tool_call");
                } else {
                    // Zu lang zum Lesen: vorhanden, Werkzeug-Fähigkeit unbekannt (eher ja bei so langen Vorlagen).
                    info.template_tools = true;
                }
            }
            "tokenizer.ggml.fim_pre_token_id" | "tokenizer.ggml.prefix_token_id" if v.as_u64().is_some() => fim |= 1,
            "tokenizer.ggml.fim_suf_token_id" | "tokenizer.ggml.suffix_token_id" if v.as_u64().is_some() => fim |= 2,
            "tokenizer.ggml.fim_mid_token_id" | "tokenizer.ggml.middle_token_id" if v.as_u64().is_some() => fim |= 4,
            k if ARCH_SUFFIXES.iter().any(|s| k.ends_with(s)) => arch_keys.push((key, v)),
            _ => {}
        }
    }
    info.fim_tokens = fim == 7;
    let get = |suffix: &str| arch_keys.iter().find(|(k, _)| *k == format!("{}{suffix}", info.arch)).and_then(|(_, v)| v.as_u64());
    info.context_length = get(".context_length");
    info.block_count = get(".block_count");
    info.embedding_length = get(".embedding_length");
    info.head_count = get(".attention.head_count");
    info.head_count_kv = get(".attention.head_count_kv");
    info.key_length = get(".attention.key_length");
    info.value_length = get(".attention.value_length");
    info.expert_count = get(".expert_count");
    Ok(info)
}

/// Teil einer geteilten Datei nach dem Namen (`…-00001-of-00003.gguf` → `(1, 3)`).
pub fn split_part(file_name: &str) -> Option<(u32, u32)> {
    let stem = file_name.strip_suffix(".gguf").or_else(|| file_name.strip_suffix(".GGUF"))?;
    let (rest, total) = stem.rsplit_once("-of-")?;
    let (_, no) = rest.rsplit_once('-')?;
    if no.len() != 5 || total.len() != 5 || !no.bytes().all(|b| b.is_ascii_digit()) || !total.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((no.parse().ok()?, total.parse().ok()?))
}

/// Anzeigename aus dem Dateinamen: ohne `.gguf` und ohne `-00001-of-00003`.
pub fn model_stem(file_name: &str) -> String {
    let stem = file_name.strip_suffix(".gguf").or_else(|| file_name.strip_suffix(".GGUF")).unwrap_or(file_name);
    if split_part(file_name).is_some() {
        if let Some((rest, _)) = stem.rsplit_once("-of-") {
            if let Some((base, _)) = rest.rsplit_once('-') {
                return base.to_string();
            }
        }
    }
    stem.to_string()
}

/// Sieht der Dateiname nach einem Projektor aus (`mmproj-…`, `…-mmproj-f16.gguf`)?
pub fn is_projector_name(file_name: &str) -> bool {
    file_name.to_ascii_lowercase().contains("mmproj")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    /// Baut einen GGUF-Kopf zum Testen.
    #[derive(Default)]
    pub struct Builder {
        kv: Vec<u8>,
        n: u64,
    }

    impl Builder {
        fn key(&mut self, k: &str, t: u32) {
            self.kv.extend((k.len() as u64).to_le_bytes());
            self.kv.extend(k.as_bytes());
            self.kv.extend(t.to_le_bytes());
            self.n += 1;
        }
        pub fn str(mut self, k: &str, v: &str) -> Self {
            self.key(k, T_STRING);
            self.kv.extend((v.len() as u64).to_le_bytes());
            self.kv.extend(v.as_bytes());
            self
        }
        pub fn u32(mut self, k: &str, v: u32) -> Self {
            self.key(k, T_U32);
            self.kv.extend(v.to_le_bytes());
            self
        }
        pub fn f32(mut self, k: &str, v: f32) -> Self {
            self.key(k, T_F32);
            self.kv.extend(v.to_le_bytes());
            self
        }
        pub fn bool(mut self, k: &str, v: bool) -> Self {
            self.key(k, T_BOOL);
            self.kv.push(v as u8);
            self
        }
        pub fn strings(mut self, k: &str, items: &[&str]) -> Self {
            self.key(k, T_ARRAY);
            self.kv.extend(T_STRING.to_le_bytes());
            self.kv.extend((items.len() as u64).to_le_bytes());
            for s in items {
                self.kv.extend((s.len() as u64).to_le_bytes());
                self.kv.extend(s.as_bytes());
            }
            self
        }
        pub fn floats(mut self, k: &str, n: u64) -> Self {
            self.key(k, T_ARRAY);
            self.kv.extend(T_F32.to_le_bytes());
            self.kv.extend(n.to_le_bytes());
            for i in 0..n {
                self.kv.extend((i as f32).to_le_bytes());
            }
            self
        }
        pub fn build(self) -> Vec<u8> {
            let mut out = b"GGUF".to_vec();
            out.extend(3u32.to_le_bytes());
            out.extend(291u64.to_le_bytes());
            out.extend(self.n.to_le_bytes());
            out.extend(self.kv);
            // Tensor-Infos und Daten folgen; für den Leser egal.
            out.extend([0u8; 32]);
            out
        }
    }

    /// Kopf eines typischen Chat-Modells.
    pub fn llama_header() -> Vec<u8> {
        Builder::default()
            .str("general.architecture", "llama")
            .str("general.name", "Llama 3.1 8B Instruct")
            .str("general.size_label", "8B")
            .str("general.license", "llama3.1")
            .u32("general.file_type", 15)
            .strings("tokenizer.ggml.tokens", &["a", "b", "<|eot|>"])
            .floats("tokenizer.ggml.scores", 3)
            .u32("llama.context_length", 131072)
            .u32("llama.block_count", 32)
            .u32("llama.embedding_length", 4096)
            .u32("llama.attention.head_count", 32)
            .u32("llama.attention.head_count_kv", 8)
            .str("tokenizer.chat_template", "{% for m in messages %}{% if tools %}x{% endif %}{% endfor %}")
            .f32("general.sampling.temp", 0.6)
            .u32("general.sampling.top_k", 20)
            .build()
    }

    #[test]
    fn reads_the_keys_the_model_list_needs_and_skips_the_rest() {
        let i = read(Cursor::new(llama_header()), Limits::default()).unwrap();
        assert_eq!((i.version, i.tensor_count, i.arch.as_str()), (3, 291, "llama"));
        assert_eq!((i.size_label.as_deref(), i.quant(), i.license.as_deref()), (Some("8B"), Some("Q4_K_M"), Some("llama3.1")));
        assert_eq!((i.context_length, i.block_count, i.embedding_length, i.head_count, i.head_count_kv), (Some(131072), Some(32), Some(4096), Some(32), Some(8)));
        assert!(i.has_chat_template && i.template_tools && !i.is_projector());
        assert!((i.sampling.temp.unwrap() - 0.6).abs() < 1e-6);
        assert_eq!(i.sampling.top_k, Some(20));
        assert_eq!(i.sampling.top_p, None);
    }

    #[test]
    fn the_expert_count_marks_moe_models() {
        let h = Builder::default().str("general.architecture", "qwen3moe").u32("qwen3moe.block_count", 48).u32("qwen3moe.expert_count", 128).build();
        let i = read(Cursor::new(h), Limits::default()).unwrap();
        assert_eq!(i.expert_count, Some(128));
        assert!(i.is_moe());
        let i = read(Cursor::new(llama_header()), Limits::default()).unwrap();
        assert!(i.expert_count.is_none() && !i.is_moe(), "dichtes Modell");
    }

    #[test]
    fn fim_tokens_need_all_three_ids() {
        assert!(!read(Cursor::new(llama_header()), Limits::default()).unwrap().fim_tokens, "Chat-Modell ohne FIM-Tokens");
        let h = Builder::default().str("general.architecture", "qwen2").u32("tokenizer.ggml.fim_pre_token_id", 1).u32("tokenizer.ggml.fim_suf_token_id", 2).u32("tokenizer.ggml.fim_mid_token_id", 3).build();
        assert!(read(Cursor::new(h), Limits::default()).unwrap().fim_tokens);
        let h = Builder::default().str("general.architecture", "llama").u32("tokenizer.ggml.prefix_token_id", 1).u32("tokenizer.ggml.suffix_token_id", 2).u32("tokenizer.ggml.middle_token_id", 3).build();
        assert!(read(Cursor::new(h), Limits::default()).unwrap().fim_tokens, "ältere Schlüssel (Code Llama)");
        let h = Builder::default().str("general.architecture", "qwen2").u32("tokenizer.ggml.fim_pre_token_id", 1).u32("tokenizer.ggml.fim_suf_token_id", 2).build();
        assert!(!read(Cursor::new(h), Limits::default()).unwrap().fim_tokens, "Mitte fehlt");
    }

    #[test]
    fn projectors_and_splits_are_recognised() {
        let h = Builder::default().str("general.architecture", "clip").bool("clip.has_vision_encoder", true).build();
        let i = read(Cursor::new(h), Limits::default()).unwrap();
        assert!(i.is_projector() && i.clip_vision == Some(true));
        let h = Builder::default().str("general.architecture", "qwen2").u32("split.no", 0).u32("split.count", 3).build();
        let i = read(Cursor::new(h), Limits::default()).unwrap();
        assert_eq!((i.split_no, i.split_count), (Some(0), Some(3)));
        assert_eq!(split_part("Qwen3-235B-Q4_K_M-00001-of-00003.gguf"), Some((1, 3)));
        assert_eq!(split_part("model-2-of-3.gguf"), None);
        assert_eq!(model_stem("Qwen3-235B-Q4_K_M-00001-of-00003.gguf"), "Qwen3-235B-Q4_K_M");
        assert_eq!(model_stem("llama-8b.gguf"), "llama-8b");
        assert!(is_projector_name("mmproj-model-f16.gguf") && is_projector_name("gemma-3-mmproj.gguf") && !is_projector_name("gemma-3.gguf"));
    }

    #[test]
    fn limits_are_enforced() {
        // nicht GGUF / falsche Version
        assert_eq!(read(Cursor::new(b"GGML0000".to_vec()), Limits::default()), Err(GgufError::NotGguf));
        assert_eq!(read(Cursor::new(b"GG".to_vec()), Limits::default()), Err(GgufError::NotGguf));
        let mut v1 = b"GGUF".to_vec();
        v1.extend(1u32.to_le_bytes());
        assert_eq!(read(Cursor::new(v1), Limits::default()), Err(GgufError::Version(1)));
        // Kopf größer als erlaubt
        let lim = Limits { max_bytes: 200, ..Limits::default() };
        assert_eq!(read(Cursor::new(llama_header()), lim), Err(GgufError::TooLarge("header")));
        // zu viele Elemente
        let lim = Limits { max_array: 2, ..Limits::default() };
        assert_eq!(read(Cursor::new(llama_header()), lim), Err(GgufError::TooLarge("array")));
        // abgeschnitten
        let h = llama_header();
        assert!(matches!(read(Cursor::new(h[..120].to_vec()), Limits::default()), Err(GgufError::Malformed(_))));
        // unbekannter Typ
        let mut bad = Builder::default().build();
        bad.truncate(24);
        bad[16..24].copy_from_slice(&1u64.to_le_bytes());
        bad.extend(1u64.to_le_bytes());
        bad.push(b'k');
        bad.extend(99u32.to_le_bytes());
        assert!(matches!(read(Cursor::new(bad), Limits::default()), Err(GgufError::Malformed(_))));
        // riesige Längenangabe einer Zeichenkette: übersprungen bzw. „zu groß“, nie ein riesiger Puffer
        let mut huge = Builder::default().build();
        huge.truncate(24);
        huge[16..24].copy_from_slice(&1u64.to_le_bytes());
        huge.extend((u64::MAX / 2).to_le_bytes());
        assert!(matches!(read(Cursor::new(huge), Limits::default()), Err(GgufError::TooLarge(_))));
        // lange Chat-Vorlage: vorhanden, ohne gelesen zu werden
        let long = "x".repeat(300);
        let h = Builder::default().str("general.architecture", "llama").str("tokenizer.chat_template", &long).build();
        let i = read(Cursor::new(h), Limits { max_string: 100, ..Limits::default() }).unwrap();
        assert!(i.has_chat_template && i.template_tools);
    }

    #[test]
    fn names_give_quant_and_size_when_the_header_does_not() {
        assert_eq!(quant_from_name("Meta-Llama-3.1-8B-Instruct-Q4_K_M.gguf").as_deref(), Some("Q4_K_M"));
        assert_eq!(quant_from_name("qwen2.5-coder-7b-instruct-q8_0.gguf").as_deref(), Some("Q8_0"));
        assert_eq!(quant_from_name("model-IQ2_XXS.gguf").as_deref(), Some("IQ2_XXS"));
        assert_eq!(quant_from_name("model.gguf"), None);
        assert_eq!(size_from_name("Meta-Llama-3.1-8B-Instruct-Q4_K_M").as_deref(), Some("8B"));
        assert_eq!(size_from_name("qwen2.5-0.5b-instruct").as_deref(), Some("0.5B"));
        assert_eq!(size_from_name("Mixtral-8x7B-v0.1").as_deref(), Some("8x7B"));
        assert_eq!(size_from_name("SmolLM2-135M-Instruct").as_deref(), Some("135M"));
        assert_eq!(size_from_name("model-Q4_K_M"), None);
        assert_eq!(size_from_name("model"), None);
        assert_eq!(quant_name(15), Some("Q4_K_M"));
        assert_eq!(quant_name(1000), None);
    }
}
