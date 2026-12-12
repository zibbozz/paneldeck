//! Komprimieren (Entscheidung F): Stufen *Verlustfrei*, *Bildschirm* (96 dpi / JPEG 60), *Standard* (150 / 75) und
//! *Druck* (300 / 85). Verlustfrei: gleiche Ströme zusammenlegen, Unbenutztes entfernen, unkomprimierte Ströme packen,
//! Objekt- und XRef-Ströme. Mit Bildern: Bild-XObjects (8 Bit Grau/RGB, Flate oder JPEG) auf die Ziel-Auflösung ihrer
//! größten Platzierung verkleinern und als JPEG neu kodieren – nur, wenn das Bild dadurch kleiner wird.
//! Ist das ganze Ergebnis nicht kleiner, bleibt das Original (der Aufrufer schreibt dann nichts).

use super::streams::{color_space, decode_image, filters, flate_decode, Space};
use super::{Result, MAX_STREAM};
use lopdf::{Document, Object, ObjectId};
use std::collections::HashMap;

/// Stufe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum Level {
    Lossless,
    Screen,
    Standard,
    Print,
}

impl Level {
    pub const ALL: [Level; 4] = [Level::Lossless, Level::Screen, Level::Standard, Level::Print];

    /// Ziel-Auflösung und JPEG-Qualität (`None` = ohne Bilder).
    pub fn params(self) -> Option<(f32, u8)> {
        match self {
            Level::Lossless => None,
            Level::Screen => Some((96.0, 60)),
            Level::Standard => Some((150.0, 75)),
            Level::Print => Some((300.0, 85)),
        }
    }

    pub fn label(self, de: bool) -> &'static str {
        match (self, de) {
            (Level::Lossless, true) => "Verlustfrei",
            (Level::Lossless, false) => "Lossless",
            (Level::Screen, true) => "Bildschirm (96 dpi)",
            (Level::Screen, false) => "Screen (96 dpi)",
            (Level::Standard, true) => "Standard (150 dpi)",
            (Level::Standard, false) => "Standard (150 dpi)",
            (Level::Print, true) => "Druck (300 dpi)",
            (Level::Print, false) => "Print (300 dpi)",
        }
    }
}

/// Ergebnis.
pub struct Compressed {
    pub bytes: Vec<u8>,
    pub images_recoded: usize,
    pub streams_merged: usize,
}

pub type Matrix = [f32; 6];
pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `m × n` (PDF-Reihenfolge: erst `m`, dann `n`).
pub fn mul(m: &Matrix, n: &Matrix) -> Matrix {
    [
        m[0] * n[0] + m[1] * n[2],
        m[0] * n[1] + m[1] * n[3],
        m[2] * n[0] + m[3] * n[2],
        m[2] * n[1] + m[3] * n[3],
        m[4] * n[0] + m[5] * n[2] + n[4],
        m[4] * n[1] + m[5] * n[3] + n[5],
    ]
}

/// Komprimieren. `doc` wird verändert.
pub fn compress(doc: &mut Document, level: Level) -> Result<Compressed> {
    let mut images_recoded = 0;
    if let Some((dpi, q)) = level.params() {
        let placed = placements(doc);
        // Alphakanäle und Masken anderer Bilder bleiben, wie sie sind
        let masks: std::collections::HashSet<ObjectId> = doc
            .objects
            .values()
            .filter_map(|o| o.as_stream().ok())
            .flat_map(|s| [s.dict.get(b"SMask"), s.dict.get(b"Mask")])
            .filter_map(|o| o.ok().and_then(|o| o.as_reference().ok()))
            .collect();
        let ids: Vec<ObjectId> = doc.objects.iter().filter(|(id, o)| is_image(o) && !masks.contains(id)).map(|(id, _)| *id).collect();
        for id in ids {
            if recode_image(doc, id, placed.get(&id).copied(), dpi, q) {
                images_recoded += 1;
            }
        }
    }
    let streams_merged = dedupe_streams(doc);
    doc.prune_objects();
    doc.compress();
    let bytes = super::save_pdf(doc, true)?;
    Ok(Compressed { bytes, images_recoded, streams_merged })
}

fn is_image(o: &Object) -> bool {
    o.as_stream().is_ok_and(|s| s.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Image"))
}

/// Größte Platzierung (Breite, Höhe in Punkt) je Bild-Objekt über alle Seiten (inkl. Formular-XObjects).
pub fn placements(doc: &Document) -> HashMap<ObjectId, (f32, f32)> {
    let mut out: HashMap<ObjectId, (f32, f32)> = HashMap::new();
    for (_, pid) in doc.get_pages() {
        for (id, m) in image_draws(doc, pid) {
            let w = (m[0] * m[0] + m[1] * m[1]).sqrt();
            let h = (m[2] * m[2] + m[3] * m[3]).sqrt();
            let e = out.entry(id).or_insert((0.0, 0.0));
            e.0 = e.0.max(w);
            e.1 = e.1.max(h);
        }
    }
    out
}

/// Alle Bild-Aufrufe (`Do`) einer Seite mit ihrer Matrix (Einheitsquadrat des Bildes → Seitenkoordinaten).
pub fn image_draws(doc: &Document, pid: ObjectId) -> Vec<(ObjectId, Matrix)> {
    let mut out = Vec::new();
    let Ok(content) = doc.get_page_content(pid) else { return out };
    if content.len() > MAX_STREAM {
        return out;
    }
    let res = page_resources(doc, pid);
    walk(doc, &content, &res, IDENTITY, 0, &mut out);
    out
}

/// Ressourcen einer Seite (geerbte zuerst, eigene überschreiben).
pub(crate) fn page_resources(doc: &Document, pid: ObjectId) -> lopdf::Dictionary {
    let mut d = lopdf::Dictionary::new();
    if let Ok((own, inherited)) = doc.get_page_resources(pid) {
        for id in inherited.iter().rev() {
            if let Ok(r) = doc.get_dictionary(*id) {
                merge(&mut d, r);
            }
        }
        if let Some(r) = own {
            merge(&mut d, r);
        }
    }
    d
}

fn merge(into: &mut lopdf::Dictionary, from: &lopdf::Dictionary) {
    for (k, v) in from.iter() {
        into.set(k.clone(), v.clone());
    }
}

fn xobjects<'a>(doc: &'a Document, res: &'a lopdf::Dictionary) -> Option<&'a lopdf::Dictionary> {
    match res.get(b"XObject").ok()? {
        Object::Dictionary(d) => Some(d),
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        _ => None,
    }
}

fn nums(ops: &[Object]) -> Option<Matrix> {
    if ops.len() != 6 {
        return None;
    }
    let mut m = [0.0f32; 6];
    for (i, o) in ops.iter().enumerate() {
        m[i] = match o {
            Object::Integer(v) => *v as f32,
            Object::Real(v) => *v,
            _ => return None,
        };
    }
    Some(m)
}

fn walk(doc: &Document, content: &[u8], res: &lopdf::Dictionary, base: Matrix, depth: usize, out: &mut Vec<(ObjectId, Matrix)>) {
    if depth > 8 {
        return;
    }
    let Ok(c) = lopdf::content::Content::decode(content) else { return };
    let mut stack: Vec<Matrix> = Vec::new();
    let mut ctm = base;
    for op in c.operations {
        match op.operator.as_str() {
            "q" => {
                if stack.len() < 256 {
                    stack.push(ctm);
                }
            }
            "Q" => ctm = stack.pop().unwrap_or(base),
            "cm" => {
                if let Some(m) = nums(&op.operands) {
                    ctm = mul(&m, &ctm);
                }
            }
            "Do" => {
                let Some(name) = op.operands.first().and_then(|o| o.as_name().ok()) else { continue };
                let Some(Object::Reference(id)) = xobjects(doc, res).and_then(|x| x.get(name).ok()) else { continue };
                let Ok(st) = doc.get_object(*id).and_then(Object::as_stream) else { continue };
                match st.dict.get(b"Subtype").and_then(Object::as_name) {
                    Ok(b"Image") => {
                        if out.len() < 100_000 {
                            out.push((*id, ctm));
                        }
                    }
                    Ok(b"Form") => {
                        let fm = st.dict.get(b"Matrix").ok().and_then(|m| m.as_array().ok()).and_then(|a| nums(a)).unwrap_or(IDENTITY);
                        let sub_res = match st.dict.get(b"Resources") {
                            Ok(Object::Dictionary(d)) => d.clone(),
                            Ok(Object::Reference(r)) => doc.get_dictionary(*r).cloned().unwrap_or_default(),
                            _ => res.clone(),
                        };
                        if let Some(data) = flate_decode(doc, st) {
                            walk(doc, &data, &sub_res, mul(&fm, &ctm), depth + 1, out);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// Ein Bild verkleinern/neu kodieren. `true`, wenn ersetzt.
fn recode_image(doc: &mut Document, id: ObjectId, placed: Option<(f32, f32)>, dpi: f32, quality: u8) -> bool {
    let (img, old_len, space) = {
        let Ok(st) = doc.get_object(id).and_then(Object::as_stream) else { return false };
        let f = filters(&st.dict);
        if f.len() > 1 {
            return false;
        }
        let space = color_space(doc, &st.dict);
        if !matches!(space, Some(Space::Gray) | Some(Space::Rgb)) {
            return false;
        }
        let Some(img) = decode_image(doc, st) else { return false };
        (img, st.content.len(), space)
    };
    let (w, h) = (img.width(), img.height());
    let mut target = (w, h);
    if let Some((pw, ph)) = placed.filter(|(a, b)| *a > 0.5 && *b > 0.5) {
        let need_w = (pw / 72.0 * dpi).ceil();
        let need_h = (ph / 72.0 * dpi).ceil();
        let s = (need_w / w as f32).max(need_h / h as f32);
        if s < 0.8 {
            target = (((w as f32 * s).round() as u32).max(1), ((h as f32 * s).round() as u32).max(1));
        }
    }
    let img = if target != (w, h) { img.resize_exact(target.0, target.1, image::imageops::FilterType::Triangle) } else { img };
    let gray = space == Some(Space::Gray);
    let mut buf = std::io::Cursor::new(Vec::new());
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    let ok = if gray { enc.encode_image(&img.to_luma8()).is_ok() } else { enc.encode_image(&img.to_rgb8()).is_ok() };
    if !ok {
        return false;
    }
    let data = buf.into_inner();
    if data.len() >= old_len {
        return false;
    }
    let Ok(st) = doc.get_object_mut(id).and_then(Object::as_stream_mut) else { return false };
    st.dict.set("Filter", Object::Name(b"DCTDecode".to_vec()));
    st.dict.remove(b"DecodeParms");
    st.dict.set("Width", target.0 as i64);
    st.dict.set("Height", target.1 as i64);
    st.dict.set("BitsPerComponent", 8);
    st.set_content(data);
    st.allows_compression = false;
    true
}

/// Gleiche Ströme (Wörterbuch + Inhalt) zusammenlegen; Verweise umbiegen. Liefert die Zahl entfernter Doppel.
pub fn dedupe_streams(doc: &mut Document) -> usize {
    use std::hash::{Hash, Hasher};
    let mut seen: HashMap<u64, Vec<ObjectId>> = HashMap::new();
    let mut map: HashMap<ObjectId, ObjectId> = HashMap::new();
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        let Some(Object::Stream(st)) = doc.objects.get(&id) else { continue };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        format!("{:?}", st.dict).hash(&mut h);
        st.content.hash(&mut h);
        let key = h.finish();
        let bucket = seen.entry(key).or_default();
        let mut dup_of = None;
        for other in bucket.iter() {
            if let (Some(Object::Stream(a)), Some(Object::Stream(b))) = (doc.objects.get(other), doc.objects.get(&id)) {
                if a.content == b.content && format!("{:?}", a.dict) == format!("{:?}", b.dict) {
                    dup_of = Some(*other);
                    break;
                }
            }
        }
        match dup_of {
            Some(o) => {
                map.insert(id, o);
            }
            None => bucket.push(id),
        }
    }
    if map.is_empty() {
        return 0;
    }
    fn fix(o: &mut Object, map: &HashMap<ObjectId, ObjectId>) {
        match o {
            Object::Reference(id) => {
                if let Some(n) = map.get(id) {
                    *id = *n;
                }
            }
            Object::Array(a) => a.iter_mut().for_each(|x| fix(x, map)),
            Object::Dictionary(d) => d.iter_mut().for_each(|(_, x)| fix(x, map)),
            Object::Stream(s) => s.dict.iter_mut().for_each(|(_, x)| fix(x, map)),
            _ => {}
        }
    }
    for o in doc.objects.values_mut() {
        fix(o, &map);
    }
    for (_, v) in doc.trailer.iter_mut() {
        fix(v, &map);
    }
    for id in map.keys() {
        doc.objects.remove(id);
    }
    map.len()
}
