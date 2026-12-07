//! PDF → Bilder (Entscheidung E): Seiten als PNG/JPEG rendern (72–600 dpi, Standard PNG 150 dpi, Seitenbereich) und
//! eingebettete Bilder herausziehen (JPEG/JPEG 2000 unverändert, sonst PNG).

use super::super::render::PageRenderer;
use super::super::streams::{decode_image, filters};
use super::super::{parse_pages, tr, Result, ToolError, MAX_PIXELS};
use lopdf::{Document, Object, ObjectId};
use std::collections::HashSet;

/// Bildformat der Ausgabe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum RasterFormat {
    Png,
    Jpeg,
}

impl RasterFormat {
    pub fn ext(self) -> &'static str {
        match self {
            RasterFormat::Png => "png",
            RasterFormat::Jpeg => "jpg",
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct RenderOpts {
    pub format: RasterFormat,
    /// 72–600.
    pub dpi: u32,
    /// JPEG-Qualität 1–100.
    pub quality: u8,
    /// Seitenbereich, leer = alle.
    pub pages: String,
}

impl Default for RenderOpts {
    fn default() -> Self {
        RenderOpts { format: RasterFormat::Png, dpi: 150, quality: 90, pages: String::new() }
    }
}

/// Größte Auflösung, damit eine Seite unter [`MAX_PIXELS`] bleibt.
pub fn safe_dpi(dpi: u32, w_pt: f32, h_pt: f32) -> u32 {
    let dpi = dpi.clamp(72, 600);
    let px = |d: u32| (w_pt as f64 / 72.0 * d as f64) * (h_pt as f64 / 72.0 * d as f64);
    if px(dpi) <= MAX_PIXELS as f64 {
        return dpi;
    }
    let k = (MAX_PIXELS as f64 / px(dpi)).sqrt();
    ((dpi as f64 * k).floor() as u32).max(10)
}

/// Bild kodieren.
pub fn encode(img: &image::RgbaImage, f: RasterFormat, quality: u8) -> Result<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    let r = match f {
        RasterFormat::Png => image::DynamicImage::ImageRgba8(img.clone()).write_to(&mut out, image::ImageFormat::Png),
        RasterFormat::Jpeg => {
            let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100)).encode_image(&rgb)
        }
    };
    r.map_err(|e| ToolError(format!("{}: {e}", tr("Bild nicht speicherbar", "Cannot encode image"))))?;
    Ok(out.into_inner())
}

/// Seiten rendern; `sink(seite, bytes)` speichert. Liefert Hinweise (z. B. gesenkte Auflösung).
pub fn render_pages(r: &mut dyn PageRenderer, o: &RenderOpts, sink: &mut dyn FnMut(usize, Vec<u8>) -> Result<()>) -> Result<Vec<String>> {
    let pages = parse_pages(&o.pages, r.page_count())?;
    let mut notes = Vec::new();
    for p in pages {
        let (w, h) = r.page_size(p - 1)?;
        let dpi = safe_dpi(o.dpi, w, h);
        if dpi < o.dpi.clamp(72, 600) {
            notes.push(format!("{} {p}: {dpi} dpi", tr("Seite zu groß, Auflösung gesenkt – Seite", "Page too large, resolution lowered – page")));
        }
        let img = r.render(p - 1, dpi as f32)?;
        sink(p, encode(&img, o.format, o.quality)?)?;
    }
    Ok(notes)
}

/// Ein herausgezogenes Bild.
pub struct Extracted {
    pub page: usize,
    pub index: usize,
    pub ext: &'static str,
    pub bytes: Vec<u8>,
}

/// Eingebettete Bilder herausziehen (jedes Bild-Objekt nur einmal). Liefert Bilder und Zahl der übersprungenen.
pub fn extract_images(doc: &Document, pages: &str) -> Result<(Vec<Extracted>, usize)> {
    let all = doc.get_pages();
    let sel = parse_pages(pages, all.len())?;
    let mut seen: HashSet<ObjectId> = HashSet::new();
    let mut out = Vec::new();
    let mut skipped = 0;
    let mut total_bytes = 0usize;
    for p in sel {
        let Some(&pid) = all.get(&(p as u32)) else { continue };
        let mut index = 0;
        for id in page_image_ids(doc, pid) {
            if !seen.insert(id) {
                continue;
            }
            let Ok(st) = doc.get_object(id).and_then(Object::as_stream) else { continue };
            let f = filters(&st.dict);
            let got: Option<(&'static str, Vec<u8>)> = if f.len() == 1 && (f[0] == b"DCTDecode" || f[0] == b"DCT") && st.content.starts_with(&[0xff, 0xd8]) {
                Some(("jpg", st.content.clone()))
            } else if f.len() == 1 && f[0] == b"JPXDecode" {
                Some(("jp2", st.content.clone()))
            } else {
                decode_image(doc, st).and_then(|img| {
                    let mut c = std::io::Cursor::new(Vec::new());
                    img.write_to(&mut c, image::ImageFormat::Png).ok().map(|_| ("png", c.into_inner()))
                })
            };
            match got {
                Some((ext, bytes)) => {
                    index += 1;
                    total_bytes += bytes.len();
                    if total_bytes > super::super::MAX_STREAM * 4 {
                        return super::super::err("Zu viele Bilddaten", "Too much image data");
                    }
                    out.push(Extracted { page: p, index, ext, bytes });
                }
                None => skipped += 1,
            }
        }
    }
    Ok((out, skipped))
}

/// Bild-XObjects einer Seite (auch in Formular-XObjects, Tiefe ≤ 8).
pub fn page_image_ids(doc: &Document, page: ObjectId) -> Vec<ObjectId> {
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    if let Ok((res, res_ids)) = doc.get_page_resources(page) {
        if let Some(r) = res {
            collect_images(doc, r, 0, &mut out, &mut visited);
        }
        for id in res_ids {
            if let Ok(r) = doc.get_dictionary(id) {
                collect_images(doc, r, 0, &mut out, &mut visited);
            }
        }
    }
    out
}

fn collect_images(doc: &Document, res: &lopdf::Dictionary, depth: usize, out: &mut Vec<ObjectId>, visited: &mut HashSet<ObjectId>) {
    if depth > 8 {
        return;
    }
    let xo = match res.get(b"XObject") {
        Ok(Object::Dictionary(d)) => d,
        Ok(Object::Reference(id)) => match doc.get_dictionary(*id) {
            Ok(d) => d,
            Err(_) => return,
        },
        _ => return,
    };
    for (_, v) in xo.iter() {
        let Object::Reference(id) = v else { continue };
        if !visited.insert(*id) {
            continue;
        }
        let Ok(st) = doc.get_object(*id).and_then(Object::as_stream) else { continue };
        match st.dict.get(b"Subtype").and_then(Object::as_name) {
            Ok(b"Image") => out.push(*id),
            Ok(b"Form") => {
                let sub = match st.dict.get(b"Resources") {
                    Ok(Object::Dictionary(d)) => Some(d),
                    Ok(Object::Reference(rid)) => doc.get_dictionary(*rid).ok(),
                    _ => None,
                };
                if let Some(r) = sub {
                    collect_images(doc, r, depth + 1, out, visited);
                }
            }
            _ => {}
        }
    }
}
