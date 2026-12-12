//! Bilder → PDF (Entscheidung E): Seite = Bildgröße (aus der Auflösung der Datei) oder Papierformat mit Rand,
//! Ausrichtung automatisch, Bild eingepasst. JPEG wird unverändert übernommen (keine Neukodierung), andere Formate
//! verlustfrei (Flate, Transparenz als `SMask`). Die EXIF-Drehung wird über die Platzierung angewandt, nicht über die Pixel.

use super::super::{err, set_info, tr, Result, ToolError, MAX_PIXELS};
use super::PageSize;
use image::metadata::Orientation;
use image::ImageDecoder;
use lopdf::{dictionary, Document, Object, Stream};
use std::io::Cursor;

/// Seitengröße.
#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub enum ImagePage {
    /// Seite = Bildgröße bei der Auflösung der Datei.
    Image,
    /// Papierformat mit Rand, Bild eingepasst.
    Paper(PageSize),
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct ImagesOpts {
    pub page: ImagePage,
    /// `None` = automatisch (quer, wenn das Bild breiter als hoch ist).
    pub landscape: Option<bool>,
    /// Rand in Millimetern (nur Papierformat).
    pub margin_mm: f32,
    /// Auflösung, wenn die Datei keine angibt.
    pub default_dpi: f32,
}

impl Default for ImagesOpts {
    fn default() -> Self {
        ImagesOpts { page: ImagePage::Image, landscape: None, margin_mm: 10.0, default_dpi: 96.0 }
    }
}

/// Endungen, die Bilder → PDF annimmt.
pub const EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "bmp", "webp"];

/// Ein vorbereitetes Bild.
struct Prepared {
    /// Bild-XObject (und ggf. SMask) – noch nicht im Dokument.
    stream: Stream,
    smask: Option<Stream>,
    /// Pixel wie gespeichert.
    w: u32,
    h: u32,
    orient: Orientation,
    dpi: Option<(f32, f32)>,
}

fn limits() -> image::Limits {
    let mut l = image::Limits::default();
    l.max_image_width = Some(60_000);
    l.max_image_height = Some(60_000);
    l.max_alloc = Some(MAX_PIXELS * 4);
    l
}

/// Bilder zu einem PDF zusammenfassen (Reihenfolge wie übergeben). `name` nur für Fehlermeldungen.
pub fn images_to_pdf(images: &[(String, Vec<u8>)], o: &ImagesOpts) -> Result<(Vec<u8>, Vec<String>)> {
    if images.is_empty() {
        return err("Keine Bilder gewählt", "No images selected");
    }
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    let notes = Vec::new();
    for (name, bytes) in images {
        let p = prepare(bytes).map_err(|e| ToolError(format!("{name}: {e}")))?;
        let (dw, dh) = if swaps(p.orient) { (p.h, p.w) } else { (p.w, p.h) };
        let (dpi_x, dpi_y) = p.dpi.unwrap_or((o.default_dpi, o.default_dpi));
        let (dpi_x, dpi_y) = if swaps(p.orient) { (dpi_y, dpi_x) } else { (dpi_x, dpi_y) };
        let (pw, ph, x, y, iw, ih) = match o.page {
            ImagePage::Image => {
                let mut w = dw as f32 * 72.0 / dpi_x.clamp(1.0, 10_000.0);
                let mut h = dh as f32 * 72.0 / dpi_y.clamp(1.0, 10_000.0);
                // PDF-Grenzen: 3 … 14400 Punkt je Seite (größer wird verkleinert)
                let k = (14_400.0 / w.max(h)).min(1.0);
                w *= k;
                h *= k;
                let k = (3.0 / w.min(h)).max(1.0);
                (w * k, h * k, 0.0, 0.0, w * k, h * k)
            }
            ImagePage::Paper(size) => {
                let (mut pw, mut ph) = size.points();
                let land = o.landscape.unwrap_or(dw > dh);
                if land {
                    std::mem::swap(&mut pw, &mut ph);
                }
                let m = (o.margin_mm.clamp(0.0, 50.0) * 72.0 / 25.4).min(pw / 3.0).min(ph / 3.0);
                let (aw, ah) = (pw - 2.0 * m, ph - 2.0 * m);
                let s = (aw / dw as f32).min(ah / dh as f32);
                let (iw, ih) = (dw as f32 * s, dh as f32 * s);
                (pw, ph, (pw - iw) / 2.0, (ph - ih) / 2.0, iw, ih)
            }
        };
        let mut st = p.stream;
        if let Some(mask) = p.smask {
            let mid = doc.add_object(mask);
            st.dict.set("SMask", mid);
        }
        let img_id = doc.add_object(st);
        let [a, b, c, d, e, f] = orientation_matrix(p.orient);
        let content = format!("q {iw:.4} 0 0 {ih:.4} {x:.4} {y:.4} cm {a} {b} {c} {d} {e} {f} cm /Im0 Do Q\n");
        let cid = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), Object::Real(pw), Object::Real(ph)],
            "Contents" => cid,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img_id } },
        };
        kids.push(Object::Reference(doc.add_object(page)));
    }
    let count = kids.len() as i64;
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    set_info(&mut doc, None);
    Ok((super::super::save_pdf(&mut doc, false)?, notes))
}

/// Vertauscht die Drehung Breite und Höhe?
fn swaps(o: Orientation) -> bool {
    matches!(o, Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH)
}

/// Matrix im Einheitsquadrat (PDF, y nach oben), die das gespeicherte Bild in die richtige Lage bringt.
pub fn orientation_matrix(o: Orientation) -> [i32; 6] {
    match o {
        Orientation::NoTransforms => [1, 0, 0, 1, 0, 0],
        Orientation::FlipHorizontal => [-1, 0, 0, 1, 1, 0],
        Orientation::Rotate180 => [-1, 0, 0, -1, 1, 1],
        Orientation::FlipVertical => [1, 0, 0, -1, 0, 1],
        // 90° im Uhrzeigersinn: (u, v) → (v, 1 − u)
        Orientation::Rotate90 => [0, -1, 1, 0, 0, 1],
        // 270° im Uhrzeigersinn: (u, v) → (1 − v, u)
        Orientation::Rotate270 => [0, 1, -1, 0, 1, 0],
        // EXIF 5 (90° + waagrecht spiegeln = Transponieren, Bildpunkt (x, y) → (y, x)):
        // Spiegeln an der Diagonale oben links–unten rechts: (u, v) → (1 − v, 1 − u)
        Orientation::Rotate90FlipH => [0, -1, -1, 0, 1, 1],
        // EXIF 7 (270° + waagrecht spiegeln): Spiegeln an der Diagonale oben rechts–unten links: (u, v) → (v, u)
        Orientation::Rotate270FlipH => [0, 1, 1, 0, 0, 0],
    }
}

fn prepare(bytes: &[u8]) -> Result<Prepared> {
    let fmt = image::guess_format(bytes).map_err(|_| ToolError(tr("Unbekanntes Bildformat", "Unknown image format")))?;
    if fmt == image::ImageFormat::Jpeg {
        if let Some(p) = jpeg_passthrough(bytes)? {
            return Ok(p);
        }
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), fmt);
    reader.limits(limits());
    let mut dec = reader.into_decoder().map_err(img_err)?;
    let orient = dec.orientation().unwrap_or(Orientation::NoTransforms);
    let img = image::DynamicImage::from_decoder(dec).map_err(img_err)?;
    let dpi = if fmt == image::ImageFormat::Png { png_dpi(bytes) } else { None };
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return err("Leeres Bild", "Empty image");
    }
    let has_alpha = img.color().has_alpha();
    let gray = !img.color().has_color();
    let (data, cs) = if gray { (img.to_luma8().into_raw(), "DeviceGray") } else { (img.to_rgb8().into_raw(), "DeviceRGB") };
    let mut stream = Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "ColorSpace" => cs, "BitsPerComponent" => 8 },
        data,
    );
    let _ = stream.compress();
    let smask = if has_alpha {
        let alpha: Vec<u8> = img.to_rgba8().pixels().map(|p| p.0[3]).collect();
        if alpha.iter().all(|&a| a == 255) {
            None
        } else {
            let mut m = Stream::new(
                dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 },
                alpha,
            );
            let _ = m.compress();
            Some(m)
        }
    } else {
        None
    };
    Ok(Prepared { stream, smask, w, h, orient, dpi })
}

fn img_err(e: image::ImageError) -> ToolError {
    ToolError(format!("{}: {e}", tr("Bild nicht lesbar", "Image cannot be read")))
}

/// JPEG unverändert übernehmen (Graustufen oder RGB, 8 Bit). CMYK/YCCK → `None` (wird neu kodiert).
fn jpeg_passthrough(bytes: &[u8]) -> Result<Option<Prepared>> {
    let Some(info) = jpeg_info(bytes) else { return err("JPEG nicht lesbar", "JPEG cannot be read") };
    if info.bits != 8 || !(info.components == 1 || info.components == 3) {
        return Ok(None);
    }
    if info.w == 0 || info.h == 0 || info.w as u64 * info.h as u64 > MAX_PIXELS {
        return err("Bild zu groß oder leer", "Image too large or empty");
    }
    let orient = image::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes)).ok().and_then(|mut d| d.orientation().ok()).unwrap_or(Orientation::NoTransforms);
    let cs = if info.components == 1 { "DeviceGray" } else { "DeviceRGB" };
    let stream = Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => info.w as i64, "Height" => info.h as i64,
            "ColorSpace" => cs, "BitsPerComponent" => 8, "Filter" => "DCTDecode",
        },
        bytes.to_vec(),
    )
    .with_compression(false);
    Ok(Some(Prepared { stream, smask: None, w: info.w, h: info.h, orient, dpi: info.dpi }))
}

/// Eckdaten eines JPEG aus den Markern.
pub struct JpegInfo {
    pub w: u32,
    pub h: u32,
    pub components: u8,
    pub bits: u8,
    pub dpi: Option<(f32, f32)>,
}

pub fn jpeg_info(b: &[u8]) -> Option<JpegInfo> {
    if !b.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut i = 2;
    let mut dpi = None;
    while i + 4 <= b.len() {
        if b[i] != 0xff {
            i += 1;
            continue;
        }
        let m = b[i + 1];
        if m == 0xff {
            i += 1;
            continue;
        }
        if (0xd0..=0xd9).contains(&m) || m == 0x01 {
            i += 2;
            continue;
        }
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        let seg = b.get(i + 4..i + 2 + len)?;
        match m {
            // APP0 JFIF: Einheit + Dichte
            0xe0 if seg.starts_with(b"JFIF\0") && seg.len() >= 12 => {
                let unit = seg[7];
                let (x, y) = (u16::from_be_bytes([seg[8], seg[9]]) as f32, u16::from_be_bytes([seg[10], seg[11]]) as f32);
                if x > 0.0 && y > 0.0 {
                    dpi = match unit {
                        1 => Some((x, y)),
                        2 => Some((x * 2.54, y * 2.54)),
                        _ => None,
                    };
                }
            }
            // SOF0–SOF15 außer DHT (C4), JPG (C8), DAC (CC)
            0xc0..=0xcf if m != 0xc4 && m != 0xc8 && m != 0xcc => {
                if seg.len() < 6 {
                    return None;
                }
                return Some(JpegInfo { bits: seg[0], h: u16::from_be_bytes([seg[1], seg[2]]) as u32, w: u16::from_be_bytes([seg[3], seg[4]]) as u32, components: seg[5], dpi });
            }
            _ => {}
        }
        i += 2 + len;
    }
    None
}

/// Auflösung aus dem PNG-Block `pHYs` (Einheit Meter).
pub fn png_dpi(b: &[u8]) -> Option<(f32, f32)> {
    let mut i = 8;
    while i + 12 <= b.len() {
        let len = u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize;
        let kind = &b[i + 4..i + 8];
        if kind == b"pHYs" && len == 9 {
            let d = b.get(i + 8..i + 17)?;
            let (x, y) = (u32::from_be_bytes([d[0], d[1], d[2], d[3]]) as f32, u32::from_be_bytes([d[4], d[5], d[6], d[7]]) as f32);
            return (d[8] == 1 && x > 0.0 && y > 0.0).then_some((x * 0.0254, y * 0.0254));
        }
        if kind == b"IDAT" || kind == b"IEND" {
            return None;
        }
        i += 12 + len;
    }
    None
}
