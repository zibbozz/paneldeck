//! Unterschriftsbilder für PDFs (#523): gezeichnet, aus einem Bild (Hintergrund wird durchsichtig) oder getippt.
//! Gespeichert im Datenordner unter `pdf-signatures/` (PNG bzw. Text). Agenten sehen sie nie: es gibt kein Werkzeug,
//! das sie liest, und eingefügt werden sie nur per Klick des Nutzers.

use std::path::{Path, PathBuf};

pub(crate) const DIR: &str = "pdf-signatures";
/// Höchstens so viele gespeicherte Unterschriften.
pub(crate) const MAX_SIGS: usize = 20;
/// Längste Seite eines gespeicherten Bilds.
pub(crate) const MAX_SIDE: u32 = 1200;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SigKind {
    Image { rgba: Vec<u8>, width: u32, height: u32 },
    Typed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sig {
    pub file: PathBuf,
    pub kind: SigKind,
}

/// Gespeicherte Unterschriften (älteste zuerst).
pub(crate) fn list(dir: &Path) -> Vec<Sig> {
    let d = dir.join(DIR);
    let Ok(rd) = std::fs::read_dir(&d) else { return Vec::new() };
    let mut files: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file()).collect();
    files.sort();
    let mut out = Vec::new();
    for f in files.into_iter().take(MAX_SIGS * 2) {
        let ext = f.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if std::fs::metadata(&f).is_ok_and(|m| m.len() > 8 * 1024 * 1024) {
            continue;
        }
        let kind = match ext.as_str() {
            "png" => match image::open(&f) {
                Ok(img) => {
                    let img = img.to_rgba8();
                    if img.width() > 4096 || img.height() > 4096 {
                        continue;
                    }
                    SigKind::Image { width: img.width(), height: img.height(), rgba: img.into_raw() }
                }
                Err(_) => continue,
            },
            "txt" => match std::fs::read_to_string(&f) {
                Ok(t) => {
                    let t: String = crate::state::strip_bom(&t).trim().chars().filter(|c| !c.is_control()).take(80).collect();
                    if t.is_empty() {
                        continue;
                    }
                    SigKind::Typed(t)
                }
                Err(_) => continue,
            },
            _ => continue,
        };
        out.push(Sig { file: f, kind });
    }
    out
}

fn new_name(dir: &Path, ext: &str) -> Result<PathBuf, String> {
    let d = dir.join(DIR);
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    if list(dir).len() >= MAX_SIGS {
        return Err(format!("max. {MAX_SIGS}"));
    }
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    for n in 0..100 {
        let p = d.join(format!("sig-{ts}-{n}.{ext}"));
        if !p.exists() {
            return Ok(p);
        }
    }
    Err("no free name".into())
}

/// Bild speichern (RGBA mit Transparenz).
pub(crate) fn save_image(dir: &Path, rgba: &[u8], w: u32, h: u32) -> Result<PathBuf, String> {
    if w == 0 || h == 0 || rgba.len() != (w as usize) * (h as usize) * 4 {
        return Err("invalid image".into());
    }
    let p = new_name(dir, "png")?;
    let mut buf = Vec::new();
    image::RgbaImage::from_raw(w, h, rgba.to_vec())
        .ok_or("invalid image")?
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    crate::state::write_atomic(&p, &buf).map_err(|e| e.to_string())?;
    Ok(p)
}

pub(crate) fn save_typed(dir: &Path, text: &str) -> Result<PathBuf, String> {
    let t: String = text.trim().chars().filter(|c| !c.is_control()).take(80).collect();
    if t.is_empty() {
        return Err("empty".into());
    }
    let p = new_name(dir, "txt")?;
    crate::state::write_atomic(&p, t.as_bytes()).map_err(|e| e.to_string())?;
    Ok(p)
}

/// Nur Dateien im Unterschriften-Ordner löschen.
pub(crate) fn delete(dir: &Path, file: &Path) -> Result<(), String> {
    let base = dir.join(DIR);
    if file.parent() != Some(base.as_path()) {
        return Err("not a signature file".into());
    }
    std::fs::remove_file(file).map_err(|e| e.to_string())
}

/// Striche (Punkte in 0..w, 0..h) als schwarze Linie in ein durchsichtiges Bild zeichnen.
pub(crate) fn rasterize(strokes: &[Vec<(f32, f32)>], w: u32, h: u32, thick: f32) -> Vec<u8> {
    let mut px = vec![0u8; (w as usize) * (h as usize) * 4];
    let r = (thick / 2.0).max(0.5);
    let mut dot = |cx: f32, cy: f32| {
        let (x0, x1) = ((cx - r - 1.0).floor().max(0.0) as i64, (cx + r + 1.0).ceil().min(w as f32 - 1.0) as i64);
        let (y0, y1) = ((cy - r - 1.0).floor().max(0.0) as i64, (cy + r + 1.0).ceil().min(h as f32 - 1.0) as i64);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let a = ((r + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u8;
                let i = ((y as usize) * (w as usize) + x as usize) * 4;
                if a > px[i + 3] {
                    px[i..i + 3].copy_from_slice(&[20, 20, 60]);
                    px[i + 3] = a;
                }
            }
        }
    };
    for s in strokes {
        let mut prev: Option<(f32, f32)> = None;
        for &(x, y) in s {
            match prev {
                Some((px0, py0)) => {
                    let n = (((x - px0).powi(2) + (y - py0).powi(2)).sqrt() / (r * 0.5).max(0.5)).ceil().min(4000.0) as usize;
                    for k in 1..=n.max(1) {
                        let t = k as f32 / n.max(1) as f32;
                        dot(px0 + (x - px0) * t, py0 + (y - py0) * t);
                    }
                }
                None => dot(x, y),
            }
            prev = Some((x, y));
        }
    }
    px
}

/// Auf den sichtbaren Teil zuschneiden (mit etwas Rand). `None`, wenn alles durchsichtig ist.
pub(crate) fn trim(rgba: &[u8], w: u32, h: u32) -> Option<(Vec<u8>, u32, u32)> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for y in 0..h {
        for x in 0..w {
            if rgba[((y * w + x) * 4 + 3) as usize] > 8 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    if x0 == u32::MAX {
        return None;
    }
    let pad = 4;
    let (x0, y0) = (x0.saturating_sub(pad), y0.saturating_sub(pad));
    let (x1, y1) = ((x1 + pad).min(w - 1), (y1 + pad).min(h - 1));
    let (nw, nh) = (x1 - x0 + 1, y1 - y0 + 1);
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for y in y0..=y1 {
        let s = ((y * w + x0) * 4) as usize;
        out.extend_from_slice(&rgba[s..s + (nw * 4) as usize]);
    }
    Some((out, nw, nh))
}

/// Bilddatei laden: verkleinern, heller Hintergrund wird durchsichtig, zuschneiden.
pub(crate) fn import_image(path: &Path) -> Result<(Vec<u8>, u32, u32), String> {
    if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > 32 * 1024 * 1024 {
        return Err("image too large".into());
    }
    let reader = image::ImageReader::open(path).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?;
    let (w, h) = reader.into_dimensions().map_err(|e| e.to_string())?;
    if (w as u64) * (h as u64) > 100_000_000 {
        return Err("image too large".into());
    }
    let img = image::open(path).map_err(|e| e.to_string())?;
    let img = if img.width() > MAX_SIDE || img.height() > MAX_SIDE { img.thumbnail(MAX_SIDE, MAX_SIDE) } else { img };
    let mut rgba = img.to_rgba8();
    clear_background(&mut rgba);
    let (w, h) = (rgba.width(), rgba.height());
    trim(rgba.as_raw(), w, h).ok_or_else(|| "image is empty".to_string())
}

/// Helle, kaum farbige Pixel werden durchsichtig (weiches Ausblenden zwischen 75 % und 90 % Helligkeit).
pub(crate) fn clear_background(img: &mut image::RgbaImage) {
    for p in img.pixels_mut() {
        let [r, g, b, a] = p.0;
        let (mx, mn) = (r.max(g).max(b) as f32, r.min(g).min(b) as f32);
        let light = (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) / 255.0;
        if mx - mn < 40.0 {
            let keep = ((0.90 - light) / 0.15).clamp(0.0, 1.0);
            p.0[3] = (a as f32 * keep) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterize_and_trim() {
        let px = rasterize(&[vec![(10.0, 10.0), (90.0, 10.0)]], 100, 40, 3.0);
        let alpha = |x: u32, y: u32| px[((y * 100 + x) * 4 + 3) as usize];
        assert!(alpha(50, 10) > 200);
        assert_eq!(alpha(50, 30), 0);
        let (t, w, h) = trim(&px, 100, 40).unwrap();
        assert!(w < 100 && h < 20 && t.len() == (w * h * 4) as usize);
        assert!(trim(&[0u8; 16], 2, 2).is_none());
    }

    #[test]
    fn background_becomes_transparent() {
        let mut img = image::RgbaImage::from_pixel(4, 1, image::Rgba([255, 255, 255, 255]));
        img.put_pixel(1, 0, image::Rgba([10, 10, 10, 255]));
        img.put_pixel(2, 0, image::Rgba([255, 0, 0, 255]));
        clear_background(&mut img);
        assert_eq!(img.get_pixel(0, 0).0[3], 0, "weiß → durchsichtig");
        assert_eq!(img.get_pixel(1, 0).0[3], 255, "Tinte bleibt");
        assert_eq!(img.get_pixel(2, 0).0[3], 255, "Farbe bleibt");
    }

    #[test]
    fn store_list_delete() {
        let dir = std::env::temp_dir().join(format!("pd-pdf-sig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let px = rasterize(&[vec![(2.0, 2.0), (20.0, 8.0)]], 24, 12, 2.0);
        let a = save_image(&dir, &px, 24, 12).unwrap();
        save_typed(&dir, "  Ann Example\u{7} ").unwrap();
        let l = list(&dir);
        assert_eq!(l.len(), 2);
        assert!(l.iter().any(|s| s.kind == SigKind::Typed("Ann Example".into())));
        assert!(l.iter().any(|s| matches!(&s.kind, SigKind::Image { width: 24, height: 12, .. })));
        assert!(delete(&dir, &dir.join("other.txt")).is_err(), "nur im Unterschriften-Ordner");
        delete(&dir, &a).unwrap();
        assert_eq!(list(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
