//! Rasterformate lesen (#522): Einzelbilder, Animationen, ICO-Größen, TIFF-Seiten, HDR/OpenEXR. Alles blockierend –
//! im Hilfsthread aufrufen. Die Speichergrenze wird vor dem Dekodieren aus der Größe im Kopf geprüft.

use super::{Content, Error, Format, Frame, HdrImage, Info, Loaded, Page, Pyramid};
use image::{DynamicImage, ImageDecoder};
use std::io::Cursor;
use std::sync::Arc;

fn broken(e: impl std::fmt::Display) -> Error {
    Error::Broken(e.to_string())
}

/// Passt ein Bild aus `w`×`h` Pixeln zu je `bpp` Byte (Spitze beim Umwandeln eingerechnet: doppelt) in die Grenze?
pub fn check_size(w: u32, h: u32, bpp: u64, memory: u64) -> Result<(), Error> {
    if w == 0 || h == 0 {
        return Err(Error::Broken(crate::state::t("Das Bild hat keine Größe.", "The image has no size.").to_string()));
    }
    let need = u64::from(w) * u64::from(h) * bpp * 2 + u64::from(w) * u64::from(h);
    if need > memory { Err(Error::TooBig { need, limit: memory }) } else { Ok(()) }
}

fn limits(memory: u64) -> image::Limits {
    let mut l = image::Limits::default();
    l.max_alloc = Some(memory);
    l.max_image_width = None;
    l.max_image_height = None;
    l
}

/// Text zur Farbart.
pub fn color_text(ct: image::ColorType) -> String {
    use image::ColorType as C;
    let (kind, bits) = match ct {
        C::L8 => ("Gray", 8),
        C::La8 => ("Gray + alpha", 8),
        C::Rgb8 => ("RGB", 8),
        C::Rgba8 => ("RGBA", 8),
        C::L16 => ("Gray", 16),
        C::La16 => ("Gray + alpha", 16),
        C::Rgb16 => ("RGB", 16),
        C::Rgba16 => ("RGBA", 16),
        C::Rgb32F => ("RGB", 32),
        C::Rgba32F => ("RGBA", 32),
        _ => ("?", 0),
    };
    if bits == 32 { format!("{kind} float") } else { format!("{kind} {bits} bit") }
}

pub fn open(bytes: &[u8], format: Format, page: usize, memory: u64) -> Result<Loaded, Error> {
    match format {
        Format::Ico => open_ico(bytes, page, memory),
        Format::Tiff => open_tiff(bytes, page, memory),
        Format::Hdr | Format::Exr => open_hdr(bytes, format, memory),
        Format::Gif | Format::Png | Format::WebP => open_maybe_anim(bytes, format, memory),
        _ => open_still(bytes, format, memory),
    }
}

fn loaded_still(format: Format, w: u32, h: u32, rgba: Vec<u8>, color: String, pages: Vec<Page>, page: usize) -> Loaded {
    Loaded { format, info: Info { w, h, color, ..Default::default() }, pages, page, content: Content::Still(Arc::new(Pyramid::build(w, h, rgba))) }
}

/// Einzelbild mit dem Dekoder der `image`-Crate (EXIF-Ausrichtung wird angewendet).
fn open_still(bytes: &[u8], format: Format, memory: u64) -> Result<Loaded, Error> {
    let fmt = format.image_format().ok_or(Error::Unsupported)?;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), fmt);
    reader.limits(limits(memory));
    let mut dec = reader.into_decoder().map_err(broken)?;
    let (w, h) = dec.dimensions();
    let ct = dec.color_type();
    check_size(w, h, 4, memory)?;
    let orient = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(dec).map_err(broken)?;
    img.apply_orientation(orient);
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(loaded_still(format, w, h, rgba.into_raw(), color_text(ct), Vec::new(), 0))
}

fn delay_ms(d: image::Delay) -> u32 {
    let (n, dn) = d.numer_denom_ms();
    let ms = if dn == 0 { 0 } else { n / dn };
    // Wie Browser: 0 und winzige Werte gelten als 100 ms.
    if ms <= 10 { 100 } else { ms }
}

fn collect_frames(frames: image::Frames<'_>, w: u32, h: u32, memory: u64) -> Result<(Vec<Frame>, bool), Error> {
    let per = u64::from(w) * u64::from(h) * 4;
    let mut out: Vec<Frame> = Vec::new();
    let mut used = 0u64;
    let mut truncated = false;
    for f in frames {
        let f = f.map_err(broken)?;
        if used + per > memory / 2 {
            truncated = true;
            break;
        }
        let delay = delay_ms(f.delay());
        let (left, top) = (f.left(), f.top());
        let buf = f.into_buffer();
        let buf = if buf.dimensions() == (w, h) {
            buf
        } else {
            // Teilbild auf die Fläche des ersten Bildes legen.
            let mut canvas = image::RgbaImage::new(w, h);
            image::imageops::overlay(&mut canvas, &buf, i64::from(left), i64::from(top));
            canvas
        };
        used += per;
        out.push(Frame { rgba: Arc::new(buf.into_raw()), delay_ms: delay });
    }
    Ok((out, truncated))
}

/// GIF, PNG und WebP: Animation, wenn die Datei mehrere Bilder hat, sonst Einzelbild.
fn open_maybe_anim(bytes: &[u8], format: Format, memory: u64) -> Result<Loaded, Error> {
    use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
    use image::AnimationDecoder;
    let anim: Option<(u32, u32, image::ColorType, Result<(Vec<Frame>, bool), Error>)> = match format {
        Format::Gif => {
            let dec = GifDecoder::new(Cursor::new(bytes)).map_err(broken)?;
            let (w, h) = dec.dimensions();
            check_size(w, h, 4, memory)?;
            let ct = dec.color_type();
            Some((w, h, ct, collect_frames(dec.into_frames(), w, h, memory)))
        }
        Format::Png => {
            let dec = PngDecoder::new(Cursor::new(bytes)).map_err(broken)?;
            if dec.is_apng().map_err(broken)? {
                let (w, h) = dec.dimensions();
                check_size(w, h, 4, memory)?;
                let ct = dec.color_type();
                let a = dec.apng().map_err(broken)?;
                Some((w, h, ct, collect_frames(a.into_frames(), w, h, memory)))
            } else {
                None
            }
        }
        Format::WebP => {
            let dec = WebPDecoder::new(Cursor::new(bytes)).map_err(broken)?;
            if dec.has_animation() {
                let (w, h) = dec.dimensions();
                check_size(w, h, 4, memory)?;
                let ct = dec.color_type();
                Some((w, h, ct, collect_frames(dec.into_frames(), w, h, memory)))
            } else {
                None
            }
        }
        _ => None,
    };
    let Some((w, h, ct, frames)) = anim else { return open_still(bytes, format, memory) };
    let (frames, truncated) = frames?;
    match frames.len() {
        0 => Err(Error::Broken(crate::state::t("Keine Bilder in der Datei.", "No frames in the file.").to_string())),
        1 => {
            let f = frames.into_iter().next().expect("ein Bild");
            let rgba = Arc::try_unwrap(f.rgba).unwrap_or_else(|a| (*a).clone());
            Ok(loaded_still(format, w, h, rgba, color_text(ct), Vec::new(), 0))
        }
        n => {
            let mut info = Info { w, h, color: color_text(ct), ..Default::default() };
            info.notes.push(format!("{n} {}", crate::state::t("Einzelbilder", "frames")));
            if truncated {
                info.notes.push(crate::state::t("Animation wegen der Speichergrenze abgeschnitten.", "Animation cut short because of the memory limit.").to_string());
            }
            Ok(Loaded { format, info, pages: Vec::new(), page: 0, content: Content::Anim { w, h, frames, truncated } })
        }
    }
}

fn open_hdr(bytes: &[u8], format: Format, memory: u64) -> Result<Loaded, Error> {
    let fmt = format.image_format().ok_or(Error::Unsupported)?;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), fmt);
    reader.limits(limits(memory));
    let dec = reader.into_decoder().map_err(broken)?;
    let (w, h) = dec.dimensions();
    let ct = dec.color_type();
    check_size(w, h, 16, memory)?;
    let img = DynamicImage::from_decoder(dec).map_err(broken)?;
    let f = img.into_rgba32f();
    let (w, h) = f.dimensions();
    let hdr = HdrImage { w, h, rgba: f.into_raw() };
    let info = Info { w, h, color: color_text(ct), ..Default::default() };
    Ok(Loaded { format, info, pages: Vec::new(), page: 0, content: Content::Hdr(Arc::new(hdr)) })
}

/// Fließkommabild mit Belichtung `ev` (Blenden, 0 = unverändert) in 8 Bit sRGB wandeln.
pub fn render_hdr(h: &HdrImage, ev: f32) -> Pyramid {
    let gain = 2f32.powf(ev);
    let enc = |v: f32| -> u8 {
        let v = (v * gain).clamp(0.0, 1.0);
        let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        (s * 255.0 + 0.5) as u8
    };
    let mut out = Vec::with_capacity(h.rgba.len());
    for px in h.rgba.chunks_exact(4) {
        out.extend([enc(px[0]), enc(px[1]), enc(px[2]), (px[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8]);
    }
    Pyramid::build(h.w, h.h, out)
}

// ---------------------------------------------------------------------------------------------------------------- ICO

/// Ein Eintrag des ICO-Verzeichnisses.
#[derive(Clone, Debug, PartialEq)]
pub struct IcoEntry {
    pub w: u32,
    pub h: u32,
    pub bpp: u16,
    /// Die 16 Bytes des Eintrags und die Bilddaten.
    pub head: [u8; 16],
    pub data: std::ops::Range<usize>,
}

/// Verzeichnis lesen; größte Bilder zuerst. Kaputte Einträge (Bereich außerhalb der Datei) werden ausgelassen.
pub fn ico_entries(b: &[u8]) -> Vec<IcoEntry> {
    if b.len() < 6 {
        return Vec::new();
    }
    let n = u16::from_le_bytes([b[4], b[5]]) as usize;
    let mut v = Vec::new();
    for i in 0..n {
        let at = 6 + i * 16;
        let Some(e) = b.get(at..at + 16) else { break };
        let size = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let off = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
        let Some(end) = off.checked_add(size) else { continue };
        if size == 0 || end > b.len() {
            continue;
        }
        let w = if e[0] == 0 { 256 } else { u32::from(e[0]) };
        let h = if e[1] == 0 { 256 } else { u32::from(e[1]) };
        let bpp = u16::from_le_bytes([e[6], e[7]]);
        let mut head = [0u8; 16];
        head.copy_from_slice(e);
        v.push(IcoEntry { w, h, bpp, head, data: off..end });
    }
    v.sort_by(|a, b| (b.w * b.h, b.bpp).cmp(&(a.w * a.h, a.bpp)));
    v
}

/// Eine Datei mit genau diesem einen Eintrag (damit der Dekoder der `image`-Crate sie lesen kann; Cursor-Dateien
/// werden zu Symbolen).
pub fn ico_single(b: &[u8], e: &IcoEntry) -> Vec<u8> {
    let mut f = vec![0, 0, 1, 0, 1, 0];
    let mut head = e.head;
    head[12..16].copy_from_slice(&22u32.to_le_bytes());
    f.extend(head);
    f.extend(&b[e.data.clone()]);
    f
}

fn open_ico(bytes: &[u8], page: usize, memory: u64) -> Result<Loaded, Error> {
    let entries = ico_entries(bytes);
    if entries.is_empty() {
        return Err(Error::Broken(crate::state::t("Kein Bild im Symbol.", "No image in the icon.").to_string()));
    }
    let pages: Vec<Page> = entries.iter().map(|e| Page { label: if e.bpp > 0 { format!("{}×{} · {} bit", e.w, e.h, e.bpp) } else { format!("{}×{}", e.w, e.h) }, w: e.w, h: e.h }).collect();
    let page = page.min(entries.len() - 1);
    check_size(entries[page].w, entries[page].h, 4, memory)?;
    let file = ico_single(bytes, &entries[page]);
    let img = image::load_from_memory_with_format(&file, image::ImageFormat::Ico).map_err(broken)?;
    let ct = img.color();
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(loaded_still(Format::Ico, w, h, rgba.into_raw(), color_text(ct), pages, page))
}

// --------------------------------------------------------------------------------------------------------------- TIFF

fn open_tiff(bytes: &[u8], page: usize, memory: u64) -> Result<Loaded, Error> {
    match tiff_page(bytes, page, memory) {
        Ok(l) => Ok(l),
        // Farbart, die der eigene Weg nicht kennt: erste Seite mit dem Dekoder der `image`-Crate.
        Err(Error::Unsupported) => open_still(bytes, Format::Tiff, memory),
        Err(e) => Err(e),
    }
}

fn tiff_page(bytes: &[u8], page: usize, memory: u64) -> Result<Loaded, Error> {
    use tiff::decoder::{Decoder, DecodingResult};
    use tiff::ColorType as T;
    let mut dec = Decoder::new(Cursor::new(bytes)).map_err(broken)?;
    // Seiten zählen (nur die Verzeichnisse lesen).
    let mut pages: Vec<Page> = Vec::new();
    let mut i = 0usize;
    loop {
        let (w, h) = dec.dimensions().map_err(broken)?;
        pages.push(Page { label: format!("{} · {w}×{h}", i + 1), w, h });
        if pages.len() >= 4096 || !dec.more_images() {
            break;
        }
        dec.next_image().map_err(broken)?;
        i += 1;
    }
    let page = page.min(pages.len() - 1);
    dec.seek_to_image(page).map_err(broken)?;
    let (w, h) = dec.dimensions().map_err(broken)?;
    check_size(w, h, 8, memory)?;
    let ct = dec.colortype().map_err(broken)?;
    let palette = if matches!(ct, T::Palette(_)) { dec.get_tag_u16_vec(tiff::tags::Tag::ColorMap).ok() } else { None };
    let data = dec.read_image().map_err(broken)?;
    // Auf 8 Bit je Kanal bringen.
    let to8: Vec<u8> = match data {
        DecodingResult::U8(v) => v,
        DecodingResult::U16(v) => v.into_iter().map(|x| (x >> 8) as u8).collect(),
        _ => return Err(Error::Unsupported),
    };
    let n = (w as usize) * (h as usize);
    let mut rgba = Vec::with_capacity(n * 4);
    let color;
    match ct {
        T::Gray(b) if to8.len() >= n => {
            color = format!("Gray {b} bit");
            for &g in &to8[..n] {
                rgba.extend([g, g, g, 255]);
            }
        }
        T::GrayA(b) if to8.len() >= n * 2 => {
            color = format!("Gray + alpha {b} bit");
            for p in to8.chunks_exact(2).take(n) {
                rgba.extend([p[0], p[0], p[0], p[1]]);
            }
        }
        T::RGB(b) if to8.len() >= n * 3 => {
            color = format!("RGB {b} bit");
            for p in to8.chunks_exact(3).take(n) {
                rgba.extend([p[0], p[1], p[2], 255]);
            }
        }
        T::RGBA(b) if to8.len() >= n * 4 => {
            color = format!("RGBA {b} bit");
            rgba = to8;
            rgba.truncate(n * 4);
        }
        T::CMYK(b) if to8.len() >= n * 4 => {
            color = format!("CMYK {b} bit");
            for p in to8.chunks_exact(4).take(n) {
                let k = 255 - u32::from(p[3]);
                let c = |v: u8| ((255 - u32::from(v)) * k / 255) as u8;
                rgba.extend([c(p[0]), c(p[1]), c(p[2]), 255]);
            }
        }
        T::Palette(b) if to8.len() >= n && palette.is_some() => {
            color = format!("Palette {b} bit");
            let pal = palette.unwrap_or_default();
            let cnt = pal.len() / 3;
            for &ix in &to8[..n] {
                let ix = ix as usize;
                if ix < cnt {
                    rgba.extend([(pal[ix] >> 8) as u8, (pal[cnt + ix] >> 8) as u8, (pal[2 * cnt + ix] >> 8) as u8, 255]);
                } else {
                    rgba.extend([0, 0, 0, 255]);
                }
            }
        }
        _ => return Err(Error::Unsupported),
    }
    let pages = if pages.len() > 1 { pages } else { Vec::new() };
    Ok(loaded_still(Format::Tiff, w, h, rgba, color, pages, page))
}
