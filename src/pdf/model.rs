//! Struktur eines PDFs über `lopdf`: Seiten mit geerbten Attributen, Links, Inhaltsverzeichnis, Ziele. Jeder Durchlauf
//! ist gegen Zyklen, zu tiefe Bäume und zu viele Einträge geschützt (fremde, feindliche Dateien).

use super::strings::{decode_text, object_text};
use super::{MAX_ANNOTS_PER_PAGE, MAX_OUTLINE_ITEMS, MAX_PAGES, MAX_TREE_DEPTH, PdfError};
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::{HashMap, HashSet};

/// Rechteck in Seitenkoordinaten (PDF-Punkte, y nach oben): `[x0, y0, x1, y1]`, normalisiert (x0 ≤ x1, y0 ≤ y1).
pub type PdfRect = [f32; 4];

/// Rechteck normalisieren; Unsinn (NaN/∞) wird 0.
pub fn norm_rect(r: [f32; 4]) -> PdfRect {
    let f = |v: f32| if v.is_finite() { v } else { 0.0 };
    let (a, b, c, d) = (f(r[0]), f(r[1]), f(r[2]), f(r[3]));
    [a.min(c), b.min(d), a.max(c), b.max(d)]
}

/// Objekt auflösen (Verweise folgen, höchstens 32 Schritte).
pub fn deref<'a>(doc: &'a Document, mut o: &'a Object) -> &'a Object {
    for _ in 0..32 {
        match o {
            Object::Reference(id) => match doc.objects.get(id) {
                Some(x) => o = x,
                None => return &Object::Null,
            },
            _ => return o,
        }
    }
    &Object::Null
}

/// Wert eines Schlüssels aufgelöst.
pub fn get<'a>(doc: &'a Document, d: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    d.get(key).ok().map(|o| deref(doc, o)).filter(|o| !matches!(o, Object::Null))
}

/// Wörterbuch eines Schlüssels (auch das eines Stroms).
pub fn get_dict<'a>(doc: &'a Document, d: &'a Dictionary, key: &[u8]) -> Option<&'a Dictionary> {
    match get(doc, d, key)? {
        Object::Dictionary(x) => Some(x),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

/// Name eines Schlüssels.
pub fn get_name<'a>(doc: &'a Document, d: &'a Dictionary, key: &[u8]) -> Option<&'a [u8]> {
    get(doc, d, key).and_then(|o| o.as_name().ok())
}

/// Zahl (ganz oder reell).
pub fn as_num(o: &Object) -> Option<f32> {
    match o {
        Object::Integer(i) => Some(*i as f32),
        Object::Real(r) => Some(*r),
        _ => None,
    }
}

/// Rechteck aus einem Array mit vier Zahlen.
pub fn get_rect(doc: &Document, d: &Dictionary, key: &[u8]) -> Option<PdfRect> {
    let a = get(doc, d, key)?.as_array().ok()?;
    if a.len() != 4 {
        return None;
    }
    let v: Vec<f32> = a.iter().filter_map(|o| as_num(deref(doc, o))).collect();
    (v.len() == 4).then(|| norm_rect([v[0], v[1], v[2], v[3]]))
}

/// Wörterbuch hinter einer Objektnummer (auch Strom-Wörterbuch).
pub fn dict_of(doc: &Document, id: ObjectId) -> Option<&Dictionary> {
    match doc.objects.get(&id)? {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

pub fn dict_of_mut(doc: &mut Document, id: ObjectId) -> Option<&mut Dictionary> {
    match doc.objects.get_mut(&id)? {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&mut s.dict),
        _ => None,
    }
}

/// Katalog (`/Root`).
pub fn catalog_id(doc: &Document) -> Option<ObjectId> {
    doc.trailer.get(b"Root").ok()?.as_reference().ok()
}

/// Eine Seite mit den Attributen, die sie (auch geerbt) hat.
#[derive(Clone, Debug, PartialEq)]
pub struct PageInfo {
    pub id: ObjectId,
    pub media: PdfRect,
    /// CropBox (sonst MediaBox), auf die MediaBox begrenzt – das zeigt PDFium.
    pub crop: PdfRect,
    /// 0, 90, 180 oder 270 (im Uhrzeigersinn).
    pub rotate: i32,
}

impl PageInfo {
    /// Größe in Punkten, wie angezeigt (gedreht).
    pub fn view_size(&self) -> (f32, f32) {
        let (w, h) = (self.crop[2] - self.crop[0], self.crop[3] - self.crop[1]);
        if self.rotate % 180 == 0 { (w.max(1.0), h.max(1.0)) } else { (h.max(1.0), w.max(1.0)) }
    }
}

/// Drehung auf 0/90/180/270 bringen.
pub fn norm_rotate(r: i64) -> i32 {
    (((r % 360) + 360) % 360 / 90 * 90) as i32
}

/// Seiten in Reihenfolge (Seitenbaum mit Vererbung von MediaBox, CropBox, Rotate). Zyklen und zu tiefe Bäume werden
/// abgeschnitten; höchstens [`MAX_PAGES`].
pub fn pages(doc: &Document) -> Vec<PageInfo> {
    let mut out = Vec::new();
    let Some(cat) = catalog_id(doc).and_then(|id| dict_of(doc, id)) else { return out };
    let Some(root) = cat.get(b"Pages").ok().and_then(|o| o.as_reference().ok()) else { return out };
    let mut seen = HashSet::new();
    #[derive(Clone)]
    struct Inh {
        media: Option<PdfRect>,
        crop: Option<PdfRect>,
        rotate: Option<i64>,
    }
    // Stapel statt Rekursion: (Knoten, geerbte Werte, Tiefe)
    let mut stack: Vec<(ObjectId, Inh, usize)> = vec![(root, Inh { media: None, crop: None, rotate: None }, 0)];
    while let Some((id, inh, depth)) = stack.pop() {
        if out.len() >= MAX_PAGES || depth > MAX_TREE_DEPTH || !seen.insert(id) {
            continue;
        }
        let Some(d) = dict_of(doc, id) else { continue };
        let here = Inh {
            media: get_rect(doc, d, b"MediaBox").or(inh.media),
            crop: get_rect(doc, d, b"CropBox").or(inh.crop),
            rotate: get(doc, d, b"Rotate").and_then(|o| o.as_i64().ok()).or(inh.rotate),
        };
        let is_pages = get_name(doc, d, b"Type") == Some(b"Pages") || (d.has(b"Kids") && get_name(doc, d, b"Type") != Some(b"Page"));
        if is_pages {
            if let Some(kids) = get(doc, d, b"Kids").and_then(|o| o.as_array().ok()) {
                for k in kids.iter().rev() {
                    if let Ok(kid) = k.as_reference() {
                        stack.push((kid, here.clone(), depth + 1));
                    }
                }
            }
        } else {
            let media = here.media.unwrap_or([0.0, 0.0, 612.0, 792.0]);
            let crop = here.crop.map(|c| intersect(c, media)).filter(|c| c[2] - c[0] > 0.5 && c[3] - c[1] > 0.5).unwrap_or(media);
            out.push(PageInfo { id, media, crop, rotate: norm_rotate(here.rotate.unwrap_or(0)) });
        }
    }
    out
}

fn intersect(a: PdfRect, b: PdfRect) -> PdfRect {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

/// Ziel eines Links oder Lesezeichens.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Seite im selben Dokument (ab 0), optional mit Höhe (y in Seitenkoordinaten, oben).
    Page { index: usize, top: Option<f32> },
    /// Web-Adresse (`/URI`) – öffnet nur nach Bestätigung.
    Uri(String),
    /// Datei (`/Launch`, `/GoToR`) – nur zeigen, nie starten; öffnen nur nach Bestätigung.
    File(String),
    /// Benannte Aktion zum Blättern (`NextPage`, `PrevPage`, `FirstPage`, `LastPage`).
    Named(String),
    /// Alles andere (JavaScript, Formular abschicken, …): wird nie ausgeführt, nur benannt.
    Other(String),
}

/// Link-Anmerkung auf einer Seite.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub page: usize,
    pub rect: PdfRect,
    pub target: Target,
}

/// Zuordnung Seitenobjekt → Index.
pub fn page_index(pages: &[PageInfo]) -> HashMap<ObjectId, usize> {
    pages.iter().enumerate().map(|(i, p)| (p.id, i)).collect()
}

/// Ziel (`/Dest` oder `/D`) auflösen: Array, Name oder String (benannte Ziele über `/Dests` bzw. `/Names /Dests`).
pub fn resolve_dest(doc: &Document, o: &Object, index: &HashMap<ObjectId, usize>) -> Option<Target> {
    let o = deref(doc, o);
    let arr = match o {
        Object::Array(a) => a.clone(),
        Object::Name(n) => named_dest(doc, n)?,
        Object::String(s, _) => named_dest(doc, s)?,
        Object::Dictionary(d) => return resolve_dest(doc, d.get(b"D").ok()?, index),
        _ => return None,
    };
    let first = arr.first()?;
    let idx = match first {
        Object::Reference(id) => *index.get(id)?,
        Object::Integer(i) if *i >= 0 => *i as usize,
        _ => return None,
    };
    if idx >= index.len().max(1) && !matches!(first, Object::Reference(_)) {
        return None;
    }
    // /XYZ left top zoom · /FitH top · /FitBH top
    let kind = arr.get(1).and_then(|k| k.as_name().ok()).unwrap_or(b"Fit");
    let top = match kind {
        b"XYZ" => arr.get(3).and_then(|v| as_num(deref(doc, v))),
        b"FitH" | b"FitBH" => arr.get(2).and_then(|v| as_num(deref(doc, v))),
        b"FitR" => arr.get(5).and_then(|v| as_num(deref(doc, v))),
        _ => None,
    };
    Some(Target::Page { index: idx, top })
}

/// Benanntes Ziel nachschlagen (Ergebnis: Ziel-Array).
fn named_dest(doc: &Document, name: &[u8]) -> Option<Vec<Object>> {
    let cat = catalog_id(doc).and_then(|id| dict_of(doc, id))?;
    // PDF 1.1: /Dests im Katalog
    if let Some(dests) = get_dict(doc, cat, b"Dests")
        && let Some(v) = dests.get(name).ok()
    {
        return match deref(doc, v) {
            Object::Array(a) => Some(a.clone()),
            Object::Dictionary(d) => get(doc, d, b"D")?.as_array().ok().cloned(),
            _ => None,
        };
    }
    // PDF 1.2+: Namensbaum /Names /Dests
    let names = get_dict(doc, cat, b"Names")?;
    let tree = get_dict(doc, names, b"Dests")?;
    let v = name_tree_lookup(doc, tree, name, 0, &mut 0)?;
    match deref(doc, v) {
        Object::Array(a) => Some(a.clone()),
        Object::Dictionary(d) => get(doc, d, b"D")?.as_array().ok().cloned(),
        _ => None,
    }
}

/// In einem Namensbaum suchen (Tiefe und Knotenzahl begrenzt).
fn name_tree_lookup<'a>(doc: &'a Document, node: &'a Dictionary, key: &[u8], depth: usize, visited: &mut usize) -> Option<&'a Object> {
    *visited += 1;
    if depth > MAX_TREE_DEPTH || *visited > 100_000 {
        return None;
    }
    if let Some(names) = get(doc, node, b"Names").and_then(|o| o.as_array().ok()) {
        for pair in names.chunks(2) {
            if let [k, v] = pair
                && let Object::String(s, _) = deref(doc, k)
                && s.as_slice() == key
            {
                return Some(v);
            }
        }
    }
    let kids = get(doc, node, b"Kids").and_then(|o| o.as_array().ok())?;
    for k in kids {
        if let Object::Dictionary(kd) = deref(doc, k) {
            // Grenzen prüfen, wenn vorhanden
            if let Some(lim) = get(doc, kd, b"Limits").and_then(|o| o.as_array().ok())
                && let (Some(Object::String(lo, _)), Some(Object::String(hi, _))) = (lim.first().map(|o| deref(doc, o)), lim.get(1).map(|o| deref(doc, o)))
                && (key < lo.as_slice() || key > hi.as_slice())
            {
                continue;
            }
            if let Some(v) = name_tree_lookup(doc, kd, key, depth + 1, visited) {
                return Some(v);
            }
        }
    }
    None
}

/// Dateiname aus einer Dateiangabe (String oder Wörterbuch mit `/UF` bzw. `/F`).
fn filespec(doc: &Document, o: &Object) -> Option<String> {
    match deref(doc, o) {
        Object::String(s, _) => Some(decode_text(s)),
        Object::Dictionary(d) => get(doc, d, b"UF").or_else(|| get(doc, d, b"F")).and_then(object_text),
        _ => None,
    }
}

/// Aktion (`/A`) deuten – nie ausführen.
pub fn action_target(doc: &Document, a: &Dictionary, index: &HashMap<ObjectId, usize>) -> Option<Target> {
    let s = get_name(doc, a, b"S")?;
    Some(match s {
        b"GoTo" => return resolve_dest(doc, a.get(b"D").ok()?, index),
        b"URI" => Target::Uri(get(doc, a, b"URI").and_then(|o| o.as_str().ok()).map(|b| String::from_utf8_lossy(b).chars().take(4096).collect())?),
        b"Launch" => Target::File(get(doc, a, b"F").and_then(|o| filespec(doc, o)).or_else(|| get_dict(doc, a, b"Win").and_then(|w| get(doc, w, b"F")).and_then(object_text)).unwrap_or_default()),
        b"GoToR" | b"GoToE" => Target::File(get(doc, a, b"F").and_then(|o| filespec(doc, o)).unwrap_or_default()),
        b"Named" => Target::Named(get_name(doc, a, b"N").map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default()),
        other => Target::Other(String::from_utf8_lossy(other).chars().take(64).collect()),
    })
}

/// Anmerkungen einer Seite (Objektnummer, falls indirekt, und Wörterbuch), höchstens [`MAX_ANNOTS_PER_PAGE`].
pub fn page_annots<'a>(doc: &'a Document, page: ObjectId) -> Vec<(Option<ObjectId>, &'a Dictionary)> {
    let Some(p) = dict_of(doc, page) else { return Vec::new() };
    let Some(arr) = get(doc, p, b"Annots").and_then(|o| o.as_array().ok()) else { return Vec::new() };
    arr.iter()
        .take(MAX_ANNOTS_PER_PAGE)
        .filter_map(|o| match o {
            Object::Reference(id) => dict_of(doc, *id).map(|d| (Some(*id), d)),
            Object::Dictionary(d) => Some((None, d)),
            _ => None,
        })
        .collect()
}

/// Alle Links (Link-Anmerkungen mit Ziel oder Aktion).
pub fn links(doc: &Document, pages: &[PageInfo]) -> Vec<Link> {
    let index = page_index(pages);
    let mut out = Vec::new();
    for (pi, p) in pages.iter().enumerate() {
        for (_, a) in page_annots(doc, p.id) {
            if get_name(doc, a, b"Subtype") != Some(b"Link") {
                continue;
            }
            let Some(rect) = get_rect(doc, a, b"Rect") else { continue };
            let target = if let Some(d) = a.get(b"Dest").ok() {
                resolve_dest(doc, d, &index)
            } else {
                get_dict(doc, a, b"A").and_then(|act| action_target(doc, act, &index))
            };
            if let Some(target) = target {
                out.push(Link { page: pi, rect, target });
            }
        }
    }
    out
}

/// Eintrag des Inhaltsverzeichnisses (flach, mit Tiefe).
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineItem {
    pub title: String,
    pub depth: usize,
    pub target: Option<Target>,
}

/// Inhaltsverzeichnis (`/Outlines`) flach in Lesereihenfolge.
pub fn outline(doc: &Document, pages: &[PageInfo]) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    let Some(cat) = catalog_id(doc).and_then(|id| dict_of(doc, id)) else { return out };
    let Some(root) = get_dict(doc, cat, b"Outlines") else { return out };
    let index = page_index(pages);
    let mut seen = HashSet::new();
    let first = root.get(b"First").ok().and_then(|o| o.as_reference().ok());
    // Stapel aus (nächster Knoten, Tiefe)
    let mut stack: Vec<(ObjectId, usize)> = first.map(|f| vec![(f, 0)]).unwrap_or_default();
    while let Some((id, depth)) = stack.pop() {
        if out.len() >= MAX_OUTLINE_ITEMS || depth > MAX_TREE_DEPTH || !seen.insert(id) {
            continue;
        }
        let Some(d) = dict_of(doc, id) else { continue };
        let title: String = get(doc, d, b"Title").and_then(object_text).unwrap_or_default().chars().filter(|c| !c.is_control()).take(500).collect();
        let target = if let Some(dest) = d.get(b"Dest").ok() { resolve_dest(doc, dest, &index) } else { get_dict(doc, d, b"A").and_then(|a| action_target(doc, a, &index)) };
        out.push(OutlineItem { title, depth, target });
        // zuerst die Geschwister auf den Stapel, dann die Kinder (die kommen so vorher dran)
        if let Some(next) = d.get(b"Next").ok().and_then(|o| o.as_reference().ok()) {
            stack.push((next, depth));
        }
        if let Some(child) = d.get(b"First").ok().and_then(|o| o.as_reference().ok()) {
            stack.push((child, depth + 1));
        }
    }
    out
}

/// Ist die Datei verschlüsselt (`/Encrypt` im Trailer)?
pub fn is_encrypted(doc: &Document) -> bool {
    doc.trailer.has(b"Encrypt") || doc.encryption_state.is_some()
}

/// `lopdf` öffnen: Größe prüfen, mit Passwort, verschlüsselte Dateien werden entschlüsselt gelesen.
pub fn load(bytes: &[u8], password: Option<&str>) -> Result<Document, PdfError> {
    if bytes.len() as u64 > super::MAX_FILE_BYTES {
        return Err(PdfError::TooLarge);
    }
    let r = match password {
        Some(p) => Document::load_mem_with_options(bytes, lopdf::LoadOptions::with_password(p)),
        None => Document::load_mem(bytes),
    };
    match r {
        Ok(d) => Ok(d),
        Err(lopdf::Error::Decryption(_)) | Err(lopdf::Error::InvalidPassword) => Err(PdfError::Password),
        Err(e) => {
            let s = e.to_string();
            if s.to_ascii_lowercase().contains("password") { Err(PdfError::Password) } else { Err(PdfError::Parse(s)) }
        }
    }
}

/// Dokument in Bytes (vollständig, nicht inkrementell). `lopdf` schreibt jedes Objekt neu; Objekt- und XRef-Ströme des
/// Originals fallen dabei weg.
pub fn to_bytes(doc: &mut Document) -> Result<Vec<u8>, PdfError> {
    let mut v = Vec::new();
    doc.save_to(&mut v).map_err(|e| PdfError::Io(e.to_string()))?;
    Ok(v)
}
