//! Angaben aus der Bilddatei (#522): EXIF (kamadak-exif) und Textblöcke von PNG-Dateien (Bild-KI-Parameter wie
//! `parameters` von A1111, `prompt`/`workflow` von ComfyUI und der Block `paneldeck`). Die GPS-Position steht getrennt
//! in [`super::Info::gps`]: die Oberfläche zeigt sie nur nach einem Klick, und Agenten bekommen sie nie.

use super::{Format, Info};

/// Höchstens so viele EXIF-Felder werden übernommen.
const MAX_FIELDS: usize = 300;
/// Längster Feldwert (Zeichen).
const MAX_VALUE: usize = 400;
/// Längster Textblock, der angezeigt wird (Zeichen).
const MAX_TEXT_CHARS: usize = 60_000;

/// EXIF und Textblöcke in `info` eintragen. Fehler sind kein Problem: dann fehlen die Angaben einfach.
pub fn fill(info: &mut Info, bytes: &[u8], format: Format) {
    if matches!(format, Format::Jpeg | Format::Tiff | Format::WebP | Format::Png) {
        let (fields, gps) = exif_fields(bytes);
        info.exif = fields;
        info.gps = gps;
    }
    if format == Format::Png {
        info.texts = png_texts(bytes);
    }
}

/// Alle EXIF-Felder (ohne GPS) und, falls vorhanden, die GPS-Position als „48.13720, 11.57550“.
pub fn exif_fields(bytes: &[u8]) -> (Vec<(String, String)>, Option<String>) {
    let Ok(ex) = exif::Reader::new().read_from_container(&mut std::io::Cursor::new(bytes)) else { return (Vec::new(), None) };
    let mut out = Vec::new();
    for f in ex.fields() {
        if f.ifd_num != exif::In::PRIMARY || out.len() >= MAX_FIELDS {
            continue;
        }
        if matches!(f.tag.context(), exif::Context::Gps) {
            continue;
        }
        let mut v = f.display_value().with_unit(&ex).to_string();
        if v.chars().count() > MAX_VALUE {
            v = v.chars().take(MAX_VALUE).collect::<String>() + "…";
        }
        // Binärdaten und Vorschaubilder nicht anzeigen.
        if v.is_empty() || v.starts_with("[") && v.len() > 64 {
            continue;
        }
        out.push((f.tag.to_string(), v));
    }
    (out, gps(&ex))
}

fn gps(ex: &exif::Exif) -> Option<String> {
    let coord = |tag: exif::Tag, rtag: exif::Tag| -> Option<f64> {
        let f = ex.get_field(tag, exif::In::PRIMARY)?;
        let exif::Value::Rational(v) = &f.value else { return None };
        if v.len() < 3 || v.iter().take(3).any(|r| r.denom == 0) {
            return None;
        }
        let deg = v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0;
        let r = ex.get_field(rtag, exif::In::PRIMARY).map(|f| f.display_value().to_string()).unwrap_or_default();
        Some(if r.contains('S') || r.contains('W') { -deg } else { deg })
    };
    let lat = coord(exif::Tag::GPSLatitude, exif::Tag::GPSLatitudeRef)?;
    let lon = coord(exif::Tag::GPSLongitude, exif::Tag::GPSLongitudeRef)?;
    (lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0 && lon.abs() <= 180.0).then(|| format!("{lat:.5}, {lon:.5}"))
}

/// Textblöcke einer PNG-Datei (Schlüssel, Text), die Bild-KI-Blöcke zuerst; lange Texte werden gekürzt.
pub fn png_texts(bytes: &[u8]) -> Vec<(String, String)> {
    let mut v = crate::imagegen::png::texts(bytes);
    for (_, t) in v.iter_mut() {
        if t.chars().count() > MAX_TEXT_CHARS {
            *t = t.chars().take(MAX_TEXT_CHARS).collect::<String>() + "…";
        }
    }
    let rank = |k: &str| match k {
        "parameters" => 0,
        "paneldeck" => 1,
        "prompt" => 2,
        "workflow" => 3,
        _ => 4,
    };
    v.sort_by_key(|(k, _)| rank(k));
    v.truncate(40);
    v
}
