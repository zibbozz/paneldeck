//! Anmerkungen anlegen, auflisten, löschen (Entscheidung D: Notiz, Freitext, Hervorheben, Unter-/Durchstreichen,
//! Wellenlinie, Rechteck, Kreis, Linie, Pfeil, Freihand, Stempel, Link; dazu Bild-Stempel für Unterschriften). Jede
//! Anmerkung bekommt ein eigenes Erscheinungsbild, damit sie in jedem Programm gleich aussieht. Autor (`/T`) aus den
//! Einstellungen, Standard leer.

use super::ap::{self, Rgb};
use super::model::{self, PdfRect, dict_of, dict_of_mut, get, get_name, get_rect, norm_rect};
use super::strings::{num, object_text, text_object};
use super::{PdfError, forms};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use std::collections::HashSet;

/// Punkt in Seitenkoordinaten.
pub type Pt = (f32, f32);

/// Ziel eines neuen Links.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkDest {
    /// Seite ab 0.
    Page(usize),
    Uri(String),
}

/// Art einer neuen Anmerkung.
#[derive(Clone, Debug, PartialEq)]
pub enum AnnotKind {
    /// Notiz (Symbol oben links im Rechteck, Text im Popup).
    Note,
    /// Text direkt auf der Seite (Schriftgröße in Punkten).
    FreeText { size: f32 },
    /// Textmarkierungen: je Zeile ein Rechteck (unten links, oben rechts).
    Highlight { lines: Vec<PdfRect> },
    Underline { lines: Vec<PdfRect> },
    StrikeOut { lines: Vec<PdfRect> },
    Squiggly { lines: Vec<PdfRect> },
    Square,
    Circle,
    Line { from: Pt, to: Pt },
    Arrow { from: Pt, to: Pt },
    /// Freihand: Striche aus Punkten.
    Ink { strokes: Vec<Vec<Pt>> },
    /// Stempel mit Text (z. B. „GENEHMIGT“).
    Stamp { text: String },
    Link { dest: LinkDest },
    /// Bild (z. B. Unterschrift) als Stempel: RGBA, Breite, Höhe.
    Image { rgba: Vec<u8>, width: u32, height: u32 },
    /// Getippte Unterschrift: Text in Helvetica-Oblique ohne Rahmen (Stempel).
    Typed { text: String },
}

impl AnnotKind {
    pub fn subtype(&self) -> &'static [u8] {
        match self {
            AnnotKind::Note => b"Text",
            AnnotKind::FreeText { .. } => b"FreeText",
            AnnotKind::Highlight { .. } => b"Highlight",
            AnnotKind::Underline { .. } => b"Underline",
            AnnotKind::StrikeOut { .. } => b"StrikeOut",
            AnnotKind::Squiggly { .. } => b"Squiggly",
            AnnotKind::Square => b"Square",
            AnnotKind::Circle => b"Circle",
            AnnotKind::Line { .. } | AnnotKind::Arrow { .. } => b"Line",
            AnnotKind::Ink { .. } => b"Ink",
            AnnotKind::Stamp { .. } | AnnotKind::Image { .. } | AnnotKind::Typed { .. } => b"Stamp",
            AnnotKind::Link { .. } => b"Link",
        }
    }
}

/// Neue Anmerkung.
#[derive(Clone, Debug, PartialEq)]
pub struct NewAnnot {
    /// Seite ab 0.
    pub page: usize,
    /// Rechteck (bei Markierungen/Linie/Freihand wird es aus den Punkten berechnet, wenn leer).
    pub rect: PdfRect,
    pub kind: AnnotKind,
    pub color: Rgb,
    /// Autor (`/T`); leer = ohne.
    pub author: String,
    /// Text (`/Contents`): Notiz, Freitext, Kommentar zu einer Markierung.
    pub contents: String,
    /// Strichstärke in Punkten (Formen, Linien, Freihand).
    pub width: f32,
}

/// Höchstwerte gegen Riesen-Eingaben (Agenten, Freihand).
pub const MAX_INK_POINTS: usize = 20_000;
pub const MAX_LINES: usize = 1_000;
pub const MAX_IMAGE_PIXELS: u64 = 4096 * 4096;

/// Eine vorhandene Anmerkung (ohne Widgets und Popups).
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotInfo {
    /// Objektnummer (nur indirekte Anmerkungen lassen sich löschen).
    pub id: Option<ObjectId>,
    pub page: usize,
    /// `Text`, `Highlight`, `Link`, …
    pub subtype: String,
    pub rect: PdfRect,
    pub contents: String,
    pub author: String,
}

/// Alle Anmerkungen außer Formular-Widgets und Popups.
pub fn list(doc: &Document, pages: &[model::PageInfo]) -> Vec<AnnotInfo> {
    let mut out = Vec::new();
    for (pi, p) in pages.iter().enumerate() {
        for (id, a) in model::page_annots(doc, p.id) {
            let st = get_name(doc, a, b"Subtype").unwrap_or(b"");
            if st == b"Widget" || st == b"Popup" {
                continue;
            }
            out.push(AnnotInfo {
                id,
                page: pi,
                subtype: String::from_utf8_lossy(st).into_owned(),
                rect: get_rect(doc, a, b"Rect").unwrap_or([0.0; 4]),
                contents: get(doc, a, b"Contents").and_then(object_text).unwrap_or_default(),
                author: get(doc, a, b"T").and_then(object_text).unwrap_or_default(),
            });
        }
    }
    out
}

/// Datum im PDF-Format (`D:JJJJMMTTHHmmSS`, UTC).
pub fn pdf_date_now() -> String {
    let now = chrono::Utc::now();
    format!("D:{}Z", now.format("%Y%m%d%H%M%S"))
}

fn rect_obj(r: PdfRect) -> Object {
    Object::Array(r.iter().map(|v| Object::Real(*v)).collect())
}

fn color_obj(c: Rgb) -> Object {
    Object::Array(c.iter().map(|v| Object::Real(v.clamp(0.0, 1.0))).collect())
}

fn bounds(points: impl Iterator<Item = Pt>, pad: f32) -> Option<PdfRect> {
    let mut r: Option<PdfRect> = None;
    for (x, y) in points {
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        r = Some(match r {
            None => [x, y, x, y],
            Some(b) => [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)],
        });
    }
    r.map(|b| [b[0] - pad, b[1] - pad, b[2] + pad, b[3] + pad])
}

/// Form-XObject, dessen BBox das Rechteck in Seitenkoordinaten ist (Zeichnen direkt in Seitenkoordinaten).
fn ap_in_page(doc: &mut Document, r: PdfRect, resources: Dictionary, content: Vec<u8>) -> ObjectId {
    let mut d = Dictionary::new();
    d.set("Type", Object::Name(b"XObject".to_vec()));
    d.set("Subtype", Object::Name(b"Form".to_vec()));
    d.set("BBox", rect_obj(r));
    d.set("Resources", Object::Dictionary(resources));
    doc.add_object(Stream::new(d, content))
}

fn gs_resources(bm: Option<&str>, ca: Option<f32>) -> Dictionary {
    let mut gs = Dictionary::new();
    gs.set("Type", Object::Name(b"ExtGState".to_vec()));
    if let Some(bm) = bm {
        gs.set("BM", Object::Name(bm.as_bytes().to_vec()));
    }
    if let Some(ca) = ca {
        gs.set("CA", Object::Real(ca));
        gs.set("ca", Object::Real(ca));
    }
    let mut gsd = Dictionary::new();
    gsd.set("PdGS", Object::Dictionary(gs));
    let mut r = Dictionary::new();
    r.set("ExtGState", Object::Dictionary(gsd));
    r
}

fn quad_points(lines: &[PdfRect]) -> Object {
    let mut v = Vec::with_capacity(lines.len() * 8);
    for l in lines {
        let l = norm_rect(*l);
        // oben links, oben rechts, unten links, unten rechts (übliche Reihenfolge)
        for (x, y) in [(l[0], l[3]), (l[2], l[3]), (l[0], l[1]), (l[2], l[1])] {
            v.push(Object::Real(x));
            v.push(Object::Real(y));
        }
    }
    Object::Array(v)
}

/// Anmerkung anlegen; liefert ihre Objektnummer.
pub fn add(doc: &mut Document, na: &NewAnnot) -> Result<ObjectId, PdfError> {
    let pages = model::pages(doc);
    let page = pages.get(na.page).ok_or_else(|| PdfError::NotFound(format!("page {}", na.page + 1)))?.clone();
    let width = if na.width.is_finite() { na.width.clamp(0.25, 20.0) } else { 1.0 };
    let c = na.color;
    let mut d = Dictionary::new();
    d.set("Type", Object::Name(b"Annot".to_vec()));
    d.set("Subtype", Object::Name(na.kind.subtype().to_vec()));
    d.set("F", 4);
    d.set("P", Object::Reference(page.id));
    d.set("M", Object::String(pdf_date_now().into_bytes(), StringFormat::Literal));
    d.set("NM", text_object(&format!("paneldeck-{:016x}", unique())));
    let author = na.author.trim();
    if !author.is_empty() {
        d.set("T", text_object(author));
    }
    let contents: String = na.contents.chars().take(super::MAX_TEXT_CHARS).collect();
    if !contents.is_empty() {
        d.set("Contents", text_object(&contents));
    }
    if !matches!(na.kind, AnnotKind::Link { .. } | AnnotKind::Image { .. }) {
        d.set("C", color_obj(c));
    }
    let mut res = Dictionary::new();
    let mut content = String::new();
    let rect: PdfRect;
    match &na.kind {
        AnnotKind::Highlight { lines } | AnnotKind::Underline { lines } | AnnotKind::StrikeOut { lines } | AnnotKind::Squiggly { lines } => {
            if lines.is_empty() || lines.len() > MAX_LINES {
                return Err(PdfError::Invalid("lines".into()));
            }
            let lines: Vec<PdfRect> = lines.iter().map(|l| norm_rect(*l)).collect();
            rect = bounds(lines.iter().flat_map(|l| [(l[0], l[1]), (l[2], l[3])]), 1.0).unwrap_or(na.rect);
            d.set("QuadPoints", quad_points(&lines));
            match &na.kind {
                AnnotKind::Highlight { .. } => {
                    res = gs_resources(Some("Multiply"), None);
                    content.push_str(&format!("/PdGS gs {}\n", ap::rgb_fill(c)));
                    for l in &lines {
                        content.push_str(&format!("{} {} {} {} re f\n", num(l[0]), num(l[1]), num(l[2] - l[0]), num(l[3] - l[1])));
                    }
                }
                AnnotKind::Underline { .. } | AnnotKind::StrikeOut { .. } => {
                    let strike = matches!(na.kind, AnnotKind::StrikeOut { .. });
                    for l in &lines {
                        let h = l[3] - l[1];
                        let lw = (h * 0.07).max(0.5);
                        let y = if strike { l[1] + h * 0.42 } else { l[1] + lw };
                        content.push_str(&format!("{} {} w {} {} m {} {} l S\n", ap::rgb_stroke(c), num(lw), num(l[0]), num(y), num(l[2]), num(y)));
                    }
                }
                _ => {
                    for l in &lines {
                        let h = l[3] - l[1];
                        let a = (h * 0.08).max(0.6);
                        let step = a * 2.0;
                        content.push_str(&format!("{} {} w ", ap::rgb_stroke(c), num(a * 0.6)));
                        let mut x = l[0];
                        let mut up = false;
                        content.push_str(&format!("{} {} m ", num(x), num(l[1] + a)));
                        while x < l[2] {
                            x = (x + step).min(l[2]);
                            up = !up;
                            content.push_str(&format!("{} {} l ", num(x), num(l[1] + if up { a * 2.0 } else { a })));
                        }
                        content.push_str("S\n");
                    }
                }
            }
        }
        AnnotKind::Square | AnnotKind::Circle => {
            rect = norm_rect(na.rect);
            if rect[2] - rect[0] < 2.0 || rect[3] - rect[1] < 2.0 {
                return Err(PdfError::Invalid("rect too small".into()));
            }
            let h = width / 2.0;
            let mut bs = Dictionary::new();
            bs.set("W", Object::Real(width));
            d.set("BS", Object::Dictionary(bs));
            content.push_str(&format!("{} {} w ", ap::rgb_stroke(c), num(width)));
            if matches!(na.kind, AnnotKind::Square) {
                content.push_str(&format!("{} {} {} {} re S\n", num(rect[0] + h), num(rect[1] + h), num(rect[2] - rect[0] - width), num(rect[3] - rect[1] - width)));
            } else {
                content.push_str(&format!("{} S\n", ap::ellipse_path(rect[0] + h, rect[1] + h, rect[2] - h, rect[3] - h)));
            }
        }
        AnnotKind::Line { from, to } | AnnotKind::Arrow { from, to } => {
            let arrow = matches!(na.kind, AnnotKind::Arrow { .. });
            let head = (width * 4.0).max(6.0);
            rect = bounds([*from, *to].into_iter(), head + width).ok_or_else(|| PdfError::Invalid("points".into()))?;
            d.set("L", Object::Array(vec![Object::Real(from.0), Object::Real(from.1), Object::Real(to.0), Object::Real(to.1)]));
            let mut bs = Dictionary::new();
            bs.set("W", Object::Real(width));
            d.set("BS", Object::Dictionary(bs));
            if arrow {
                d.set("LE", Object::Array(vec![Object::Name(b"None".to_vec()), Object::Name(b"OpenArrow".to_vec())]));
            }
            content.push_str(&format!("{} {} w 1 J 1 j {} {} m {} {} l S\n", ap::rgb_stroke(c), num(width), num(from.0), num(from.1), num(to.0), num(to.1)));
            if arrow {
                let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                let len = (dx * dx + dy * dy).sqrt().max(0.001);
                let (ux, uy) = (dx / len, dy / len);
                let (bx, by) = (to.0 - ux * head, to.1 - uy * head);
                let (px, py) = (-uy * head * 0.5, ux * head * 0.5);
                content.push_str(&format!("{} {} m {} {} l {} {} l S\n", num(bx + px), num(by + py), num(to.0), num(to.1), num(bx - px), num(by - py)));
            }
        }
        AnnotKind::Ink { strokes } => {
            let n: usize = strokes.iter().map(Vec::len).sum();
            if n == 0 || n > MAX_INK_POINTS {
                return Err(PdfError::Invalid("ink points".into()));
            }
            rect = bounds(strokes.iter().flatten().copied(), width + 1.0).ok_or_else(|| PdfError::Invalid("points".into()))?;
            d.set("InkList", Object::Array(strokes.iter().map(|s| Object::Array(s.iter().flat_map(|(x, y)| [Object::Real(*x), Object::Real(*y)]).collect())).collect()));
            let mut bs = Dictionary::new();
            bs.set("W", Object::Real(width));
            d.set("BS", Object::Dictionary(bs));
            content.push_str(&format!("{} {} w 1 J 1 j\n", ap::rgb_stroke(c), num(width)));
            for s in strokes {
                for (i, (x, y)) in s.iter().enumerate() {
                    content.push_str(&format!("{} {} {} ", num(*x), num(*y), if i == 0 { "m" } else { "l" }));
                }
                if s.len() == 1 {
                    content.push_str(&format!("{} {} l ", num(s[0].0 + 0.01), num(s[0].1)));
                }
                content.push_str("S\n");
            }
        }
        AnnotKind::Note => {
            let r = norm_rect(na.rect);
            // Symbol 20×20 oben links
            rect = [r[0], r[3] - 20.0, r[0] + 20.0, r[3]];
            d.set("Name", Object::Name(b"Comment".to_vec()));
            d.set("Open", false);
            content.push_str(&format!(
                "{} 0.3 G 0.8 w 1 4 18 14 re B 4 4 m 4 0 l 8 4 l f 0.3 g 4 13 m 15 13 l 4 10 m 15 10 l 4 7 m 12 7 l S\n",
                ap::rgb_fill(c)
            ));
            // In Seitenkoordinaten verschieben
            content = format!("q 1 0 0 1 {} {} cm\n{content}Q\n", num(rect[0]), num(rect[1]));
        }
        AnnotKind::FreeText { size } => {
            rect = norm_rect(na.rect);
            if rect[2] - rect[0] < 4.0 || rect[3] - rect[1] < 4.0 {
                return Err(PdfError::Invalid("rect too small".into()));
            }
            let size = if size.is_finite() { size.clamp(4.0, 144.0) } else { 12.0 };
            d.set("DA", Object::String(format!("/Helv {} Tf {}", num(size), ap::rgb_fill(c)).into_bytes(), StringFormat::Literal));
            d.remove(b"C");
            res = ap::font_resources(doc, true, false);
            content.push_str(&format!("q {} {} {} {} re W n {}\n", num(rect[0]), num(rect[1]), num(rect[2] - rect[0]), num(rect[3] - rect[1]), ap::rgb_fill(c)));
            let mut y = rect[3] - 2.0 - size;
            let mut body = Vec::new();
            for line in forms::wrap_lines(&contents, size, rect[2] - rect[0] - 4.0) {
                if y < rect[1] - size {
                    break;
                }
                body.extend_from_slice(&ap::text_run(&line, size, rect[0] + 2.0, y));
                y -= size * 1.2;
            }
            let mut bytes = content.into_bytes();
            bytes.extend_from_slice(&body);
            bytes.extend_from_slice(b"Q\n");
            let xo = ap_in_page(doc, rect, res, bytes);
            return finish(doc, d, rect, Some(Object::Reference(xo)), page.id);
        }
        AnnotKind::Stamp { text } => {
            rect = norm_rect(na.rect);
            if rect[2] - rect[0] < 8.0 || rect[3] - rect[1] < 8.0 {
                return Err(PdfError::Invalid("rect too small".into()));
            }
            let text: String = text.trim().chars().take(60).collect();
            d.set("Name", Object::Name(b"Draft".to_vec()));
            res = ap::font_resources(doc, true, false);
            let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);
            let size = (h * 0.5).min(w / (text.chars().count().max(1) as f32 * 0.62)).clamp(4.0, 72.0);
            let mut bytes = format!("{} 2 w {} {} {} {} re S {}\n", ap::rgb_stroke(c), num(rect[0] + 1.0), num(rect[1] + 1.0), num(w - 2.0), num(h - 2.0), ap::rgb_fill(c)).into_bytes();
            let tw = super::strings::helvetica_width(&super::strings::to_winansi(&text).0) / 1000.0 * size;
            bytes.extend_from_slice(&ap::text_run(&text, size, rect[0] + (w - tw) / 2.0, rect[1] + (h - size * 0.7) / 2.0));
            if contents.is_empty() {
                d.set("Contents", text_object(&text));
            }
            let xo = ap_in_page(doc, rect, res, bytes);
            return finish(doc, d, rect, Some(Object::Reference(xo)), page.id);
        }
        AnnotKind::Typed { text } => {
            rect = norm_rect(na.rect);
            if rect[2] - rect[0] < 8.0 || rect[3] - rect[1] < 8.0 {
                return Err(PdfError::Invalid("rect too small".into()));
            }
            let text: String = text.trim().chars().filter(|c| !c.is_control()).take(80).collect();
            if text.is_empty() {
                return Err(PdfError::Invalid("empty signature text".into()));
            }
            d.set("Name", Object::Name(b"Signature".to_vec()));
            let mut font = Dictionary::new();
            font.set("Type", Object::Name(b"Font".to_vec()));
            font.set("Subtype", Object::Name(b"Type1".to_vec()));
            font.set("BaseFont", Object::Name(b"Helvetica-Oblique".to_vec()));
            font.set("Encoding", Object::Name(b"WinAnsiEncoding".to_vec()));
            let fid = doc.add_object(font);
            let mut fonts = Dictionary::new();
            fonts.set(ap::HELV, Object::Reference(fid));
            res = Dictionary::new();
            res.set("Font", Object::Dictionary(fonts));
            let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);
            let raw = super::strings::helvetica_width(&super::strings::to_winansi(&text).0) / 1000.0;
            let size = (h * 0.7).min(w * 0.95 / raw.max(0.01)).clamp(4.0, 96.0);
            let mut bytes = format!("{}
", ap::rgb_fill(c)).into_bytes();
            bytes.extend_from_slice(&ap::text_run(&text, size, rect[0] + (w - raw * size) / 2.0, rect[1] + (h - size * 0.7) / 2.0));
            if contents.is_empty() {
                d.set("Contents", text_object(&text));
            }
            let xo = ap_in_page(doc, rect, res, bytes);
            return finish(doc, d, rect, Some(Object::Reference(xo)), page.id);
        }
        AnnotKind::Link { dest } => {
            rect = norm_rect(na.rect);
            d.set("Border", Object::Array(vec![0.into(), 0.into(), 0.into()]));
            match dest {
                LinkDest::Page(i) => {
                    let target = pages.get(*i).ok_or_else(|| PdfError::NotFound(format!("page {}", i + 1)))?;
                    d.set("Dest", Object::Array(vec![Object::Reference(target.id), Object::Name(b"XYZ".to_vec()), Object::Null, Object::Real(target.crop[3]), Object::Null]));
                }
                LinkDest::Uri(u) => {
                    let u = u.trim();
                    if u.is_empty() || u.len() > 4096 || u.chars().any(char::is_control) {
                        return Err(PdfError::Invalid("uri".into()));
                    }
                    let mut a = Dictionary::new();
                    a.set("S", Object::Name(b"URI".to_vec()));
                    a.set("URI", Object::String(u.as_bytes().to_vec(), StringFormat::Literal));
                    d.set("A", Object::Dictionary(a));
                }
            }
            return finish(doc, d, rect, None, page.id);
        }
        AnnotKind::Image { rgba, width: iw, height: ih } => {
            rect = norm_rect(na.rect);
            let px = *iw as u64 * *ih as u64;
            if *iw == 0 || *ih == 0 || px > MAX_IMAGE_PIXELS || rgba.len() as u64 != px * 4 {
                return Err(PdfError::Invalid("image".into()));
            }
            let img = image_xobject(doc, rgba, *iw, *ih);
            let mut xo = Dictionary::new();
            xo.set("PdImg", Object::Reference(img));
            res.set("XObject", Object::Dictionary(xo));
            content = format!("q {} 0 0 {} {} {} cm /PdImg Do Q\n", num(rect[2] - rect[0]), num(rect[3] - rect[1]), num(rect[0]), num(rect[1]));
            d.set("Name", Object::Name(b"Signature".to_vec()));
        }
    }
    let xo = ap_in_page(doc, rect, res, content.into_bytes());
    finish(doc, d, rect, Some(Object::Reference(xo)), page.id)
}

fn finish(doc: &mut Document, mut d: Dictionary, rect: PdfRect, ap_n: Option<Object>, page: ObjectId) -> Result<ObjectId, PdfError> {
    d.set("Rect", rect_obj(rect));
    if let Some(n) = ap_n {
        let mut apd = Dictionary::new();
        apd.set("N", n);
        d.set("AP", Object::Dictionary(apd));
    }
    let id = doc.add_object(Object::Dictionary(d));
    forms::add_to_annots(doc, page, id)?;
    Ok(id)
}

/// Fortlaufende Kennung für `/NM` (Zeit + Zähler).
fn unique() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    t ^ N.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// RGBA als Bild-XObject (RGB, Alpha als `/SMask`, beides Flate).
pub fn image_xobject(doc: &mut Document, rgba: &[u8], w: u32, h: u32) -> ObjectId {
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    let mut alpha = Vec::with_capacity((w * h) as usize);
    let mut opaque = true;
    for px in rgba.chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
        alpha.push(px[3]);
        opaque &= px[3] == 255;
    }
    let mk = |data: &[u8], cs: &[u8]| {
        let mut d = Dictionary::new();
        d.set("Type", Object::Name(b"XObject".to_vec()));
        d.set("Subtype", Object::Name(b"Image".to_vec()));
        d.set("Width", w as i64);
        d.set("Height", h as i64);
        d.set("ColorSpace", Object::Name(cs.to_vec()));
        d.set("BitsPerComponent", 8);
        d.set("Filter", Object::Name(b"FlateDecode".to_vec()));
        Stream::new(d, miniz_oxide::deflate::compress_to_vec_zlib(data, 6)).with_compression(false)
    };
    let mut img = mk(&rgb, b"DeviceRGB");
    if !opaque {
        let sm = doc.add_object(mk(&alpha, b"DeviceGray"));
        img.dict.set("SMask", Object::Reference(sm));
    }
    doc.add_object(img)
}

/// Anmerkung löschen (samt Popup). Formular-Widgets nicht (dafür [`forms::remove_field`]).
pub fn delete(doc: &mut Document, id: ObjectId) -> Result<(), PdfError> {
    let d = dict_of(doc, id).ok_or_else(|| PdfError::NotFound(format!("annotation {} {}", id.0, id.1)))?;
    if get_name(doc, d, b"Subtype") == Some(b"Widget") {
        return Err(PdfError::Invalid("form field widget".into()));
    }
    let mut gone = HashSet::from([id]);
    if let Some(p) = d.get(b"Popup").ok().and_then(|o| o.as_reference().ok()) {
        gone.insert(p);
    }
    remove_refs(doc, &gone);
    Ok(())
}

/// Verweise auf diese Objekte aus `/Annots` aller Seiten, aus `/Fields` und aus `/Kids` von Feldern entfernen und die
/// Objekte selbst löschen (beim Speichern fallen sie damit sicher weg).
pub fn remove_refs(doc: &mut Document, gone: &HashSet<ObjectId>) {
    let is_gone = |o: &Object| matches!(o, Object::Reference(r) if gone.contains(r));
    let pages = model::pages(doc);
    for p in &pages {
        let annots = dict_of(doc, p.id).and_then(|d| d.get(b"Annots").ok()).cloned();
        match annots {
            Some(Object::Reference(aid)) => {
                if let Some(Object::Array(v)) = doc.objects.get_mut(&aid) {
                    v.retain(|o| !is_gone(o));
                }
            }
            Some(Object::Array(mut v)) => {
                v.retain(|o| !is_gone(o));
                if let Some(d) = dict_of_mut(doc, p.id) {
                    d.set("Annots", Object::Array(v));
                }
            }
            _ => {}
        }
    }
    // Felder: /Fields und /Kids (auch indirekte Arrays)
    let mut arrays: Vec<ObjectId> = Vec::new();
    for (id, o) in doc.objects.iter_mut() {
        let d = match o {
            Object::Dictionary(d) => d,
            _ => continue,
        };
        for key in [b"Fields".as_slice(), b"Kids"] {
            match d.get_mut(key) {
                Ok(Object::Array(v)) => v.retain(|o| !is_gone(o)),
                Ok(Object::Reference(r)) => arrays.push(*r),
                _ => {}
            }
        }
        let _ = id;
    }
    for a in arrays {
        if let Some(Object::Array(v)) = doc.objects.get_mut(&a) {
            v.retain(|o| !is_gone(o));
        }
    }
    for g in gone {
        doc.objects.remove(g);
    }
}
