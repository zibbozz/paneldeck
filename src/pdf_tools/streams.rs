//! Bild-Ströme sicher lesen: Flate mit Größengrenze ([`super::MAX_STREAM`]) und PNG-Prädiktoren, Bildeigenschaften,
//! Umwandeln in `image`-Bilder. Gemeinsam für „Bilder herausziehen“ und „Komprimieren“.

use super::MAX_STREAM;
use lopdf::{Dictionary, Document, Object, Stream};

/// Filter eines Stroms als Namensliste.
pub fn filters(dict: &Dictionary) -> Vec<Vec<u8>> {
    match dict.get(b"Filter") {
        Ok(Object::Name(n)) => vec![n.clone()],
        Ok(Object::Array(a)) => a.iter().filter_map(|o| o.as_name().ok().map(|n| n.to_vec())).collect(),
        _ => Vec::new(),
    }
}

fn int(doc: &Document, dict: &Dictionary, key: &[u8]) -> Option<i64> {
    let o = dict.get(key).ok()?;
    let o = match o {
        Object::Reference(id) => doc.get_object(*id).ok()?,
        o => o,
    };
    o.as_i64().ok()
}

/// Flate entpacken (mit Grenze) und PNG-Prädiktoren aufheben. `None` = nicht unterstützt (andere Filter, TIFF-Prädiktor).
pub fn flate_decode(doc: &Document, st: &Stream) -> Option<Vec<u8>> {
    let f = filters(&st.dict);
    let data = if f.is_empty() {
        st.content.clone()
    } else if f.len() == 1 && (f[0] == b"FlateDecode" || f[0] == b"Fl") {
        miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&st.content, MAX_STREAM).ok()?
    } else {
        return None;
    };
    let parms = match st.dict.get(b"DecodeParms") {
        Ok(Object::Dictionary(d)) => Some(d.clone()),
        Ok(Object::Reference(id)) => doc.get_dictionary(*id).ok().cloned(),
        Ok(Object::Array(a)) => a.first().and_then(|o| o.as_dict().ok()).cloned(),
        _ => None,
    };
    let Some(p) = parms else { return Some(data) };
    let pred = int(doc, &p, b"Predictor").unwrap_or(1);
    if pred == 1 {
        return Some(data);
    }
    if pred < 10 {
        return None;
    }
    let colors = int(doc, &p, b"Colors").unwrap_or(1).clamp(1, 4) as usize;
    let bpc = int(doc, &p, b"BitsPerComponent").unwrap_or(8).clamp(1, 16) as usize;
    let columns = int(doc, &p, b"Columns").unwrap_or(1).clamp(1, 1 << 20) as usize;
    png_unpredict(&data, colors, bpc, columns)
}

/// PNG-Zeilenfilter (None/Sub/Up/Average/Paeth) aufheben.
pub fn png_unpredict(data: &[u8], colors: usize, bpc: usize, columns: usize) -> Option<Vec<u8>> {
    let bpp = (colors * bpc).div_ceil(8).max(1);
    let row = (colors * bpc * columns).div_ceil(8);
    let mut out = Vec::with_capacity(data.len());
    let mut prev = vec![0u8; row];
    for chunk in data.chunks(row + 1) {
        if chunk.len() < row + 1 {
            break;
        }
        let ft = chunk[0];
        let mut cur = chunk[1..].to_vec();
        for i in 0..row {
            let a = if i >= bpp { cur[i - bpp] as i16 } else { 0 };
            let b = prev[i] as i16;
            let c = if i >= bpp { prev[i - bpp] as i16 } else { 0 };
            let add = match ft {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a + b) / 2,
                4 => {
                    let p = a + b - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                    if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
                }
                _ => return None,
            };
            cur[i] = cur[i].wrapping_add(add as u8);
        }
        out.extend_from_slice(&cur);
        prev = cur;
    }
    Some(out)
}

/// Farbraum eines Bildes, soweit wir ihn umwandeln können.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    Gray,
    Rgb,
    Cmyk,
}

/// Farbraum (DeviceGray/RGB/CMYK, CalGray/CalRGB, ICCBased mit N = 1/3/4); `None` = Indexed, Separation …
pub fn color_space(doc: &Document, dict: &Dictionary) -> Option<Space> {
    let cs = dict.get(b"ColorSpace").ok()?;
    let cs = match cs {
        Object::Reference(id) => doc.get_object(*id).ok()?,
        o => o,
    };
    match cs {
        Object::Name(n) => match n.as_slice() {
            b"DeviceGray" | b"CalGray" | b"G" => Some(Space::Gray),
            b"DeviceRGB" | b"CalRGB" | b"RGB" => Some(Space::Rgb),
            b"DeviceCMYK" | b"CMYK" => Some(Space::Cmyk),
            _ => None,
        },
        Object::Array(a) => {
            let kind = a.first()?.as_name().ok()?;
            match kind {
                b"CalGray" => Some(Space::Gray),
                b"CalRGB" => Some(Space::Rgb),
                b"ICCBased" => {
                    let s = match a.get(1)? {
                        Object::Reference(id) => doc.get_object(*id).ok()?.as_stream().ok()?,
                        _ => return None,
                    };
                    match int(doc, &s.dict, b"N")? {
                        1 => Some(Space::Gray),
                        3 => Some(Space::Rgb),
                        4 => Some(Space::Cmyk),
                        _ => None,
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Bild-XObject als `image`-Bild (8 Bit Grau/RGB, Flate oder unkomprimiert; JPEG über den JPEG-Decoder).
/// `None` = Format/Farbraum ohne Decoder (JBIG2, JPX, CCITT, Indexed, 16 Bit …) oder zu groß.
pub fn decode_image(doc: &Document, st: &Stream) -> Option<image::DynamicImage> {
    let d = &st.dict;
    if d.get(b"ImageMask").ok().and_then(|o| o.as_bool().ok()) == Some(true) || d.has(b"Decode") {
        return None;
    }
    let w = int(doc, d, b"Width")?;
    let h = int(doc, d, b"Height")?;
    if w <= 0 || h <= 0 || (w as u64) * (h as u64) > super::MAX_PIXELS {
        return None;
    }
    let (w, h) = (w as u32, h as u32);
    let f = filters(d);
    if f.len() == 1 && (f[0] == b"DCTDecode" || f[0] == b"DCT") {
        let mut r = image::ImageReader::with_format(std::io::Cursor::new(&st.content), image::ImageFormat::Jpeg);
        let mut l = image::Limits::default();
        l.max_alloc = Some(super::MAX_PIXELS * 4);
        r.limits(l);
        let img = r.decode().ok()?;
        return (img.width() == w && img.height() == h).then_some(img);
    }
    if int(doc, d, b"BitsPerComponent").unwrap_or(8) != 8 {
        return None;
    }
    let space = color_space(doc, d)?;
    let raw = flate_decode(doc, st)?;
    let px = w as usize * h as usize;
    match space {
        Space::Gray if raw.len() >= px => image::GrayImage::from_raw(w, h, raw[..px].to_vec()).map(image::DynamicImage::ImageLuma8),
        Space::Rgb if raw.len() >= px * 3 => image::RgbImage::from_raw(w, h, raw[..px * 3].to_vec()).map(image::DynamicImage::ImageRgb8),
        _ => None,
    }
}
