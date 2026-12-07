//! Geometrie fürs Schwärzen: Rechtecke im PDF-Benutzerraum (y nach oben) und ihre Lage im gerasterten Seitenbild
//! (Ursprung oben links, y nach unten) – mit CropBox, Seitendrehung (`/Rotate`) und `/UserUnit`.

use lopdf::{Document, Object, ObjectId};

/// Rechteck im PDF-Benutzerraum (Punkt, 1/72 Zoll), immer normalisiert (`x0 <= x1`, `y0 <= y1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    pub fn new(ax: f32, ay: f32, bx: f32, by: f32) -> Rect {
        Rect { x0: ax.min(bx), y0: ay.min(by), x1: ax.max(bx), y1: ay.max(by) }
    }

    pub fn width(&self) -> f32 {
        self.x1 - self.x0
    }

    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }

    pub fn is_empty(&self) -> bool {
        !(self.width() > 0.0 && self.height() > 0.0)
    }

    pub fn is_finite(&self) -> bool {
        self.x0.is_finite() && self.y0.is_finite() && self.x1.is_finite() && self.y1.is_finite()
    }

    pub fn intersects(&self, o: &Rect) -> bool {
        self.x0 < o.x1 && o.x0 < self.x1 && self.y0 < o.y1 && o.y0 < self.y1
    }

    pub fn intersection(&self, o: &Rect) -> Rect {
        Rect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }

    pub fn union(&self, o: &Rect) -> Rect {
        Rect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }

    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }

    /// Rechteck aus einem PDF-Array `[a b c d]` (Zahlen, beliebige Ecken).
    pub fn from_pdf(doc: &Document, obj: &Object) -> Option<Rect> {
        let arr = deref(doc, obj).as_array().ok()?;
        if arr.len() != 4 {
            return None;
        }
        let mut v = [0f32; 4];
        for (i, o) in arr.iter().enumerate() {
            v[i] = number(deref(doc, o))?;
        }
        let r = Rect::new(v[0], v[1], v[2], v[3]);
        r.is_finite().then_some(r)
    }

    pub fn to_pdf(&self) -> Object {
        Object::Array(vec![self.x0.into(), self.y0.into(), self.x1.into(), self.y1.into()])
    }
}

/// Zahl (Ganzzahl oder Gleitkomma) aus einem PDF-Objekt.
pub fn number(o: &Object) -> Option<f32> {
    match o {
        Object::Integer(i) => Some(*i as f32),
        Object::Real(r) => Some(*r),
        _ => None,
    }
}

/// Folgt einer Referenz (eine Stufe, Ketten bis 8 Stufen); unbekannte Referenz → `Null`.
pub fn deref<'a>(doc: &'a Document, mut o: &'a Object) -> &'a Object {
    for _ in 0..8 {
        match o {
            Object::Reference(id) => match doc.get_object(*id) {
                Ok(t) => o = t,
                Err(_) => return &Object::Null,
            },
            _ => return o,
        }
    }
    &Object::Null
}

/// Sichtbare Geometrie einer Seite: CropBox (geschnitten mit der MediaBox), Drehung und `/UserUnit`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageGeom {
    pub media: Rect,
    pub crop: Rect,
    /// 0, 90, 180 oder 270 (im Uhrzeigersinn, wie `/Rotate`).
    pub rotate: u16,
    pub user_unit: f32,
}

/// Geerbtes Seitenattribut (`/Resources`, `/MediaBox`, `/CropBox`, `/Rotate`) über die `/Parent`-Kette.
pub fn inherited<'a>(doc: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut id = page;
    for _ in 0..64 {
        let dict = doc.get_dictionary(id).ok()?;
        if let Ok(v) = dict.get(key) {
            return Some(v);
        }
        id = dict.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

impl PageGeom {
    pub fn of(doc: &Document, page: ObjectId) -> PageGeom {
        let letter = Rect::new(0.0, 0.0, 612.0, 792.0);
        let media = inherited(doc, page, b"MediaBox")
            .and_then(|o| Rect::from_pdf(doc, o))
            .filter(|r| !r.is_empty())
            .unwrap_or(letter);
        let crop = inherited(doc, page, b"CropBox")
            .and_then(|o| Rect::from_pdf(doc, o))
            .map(|c| c.intersection(&media))
            .filter(|r| !r.is_empty())
            .unwrap_or(media);
        let rot = inherited(doc, page, b"Rotate").and_then(|o| number(deref(doc, o))).unwrap_or(0.0) as i64;
        let rot = rot.rem_euclid(360);
        let rotate = if rot % 90 == 0 { rot as u16 } else { 0 };
        let user_unit = doc
            .get_dictionary(page)
            .ok()
            .and_then(|d| d.get(b"UserUnit").ok())
            .and_then(|o| number(deref(doc, o)))
            .filter(|u| u.is_finite() && *u > 0.0 && *u <= 75_000.0)
            .unwrap_or(1.0);
        PageGeom { media, crop, rotate, user_unit }
    }

    /// Angezeigte Größe in Punkt (nach Drehung, mit `/UserUnit`).
    pub fn display_size_pt(&self) -> (f32, f32) {
        let (w, h) = (self.crop.width() * self.user_unit, self.crop.height() * self.user_unit);
        if self.rotate % 180 == 90 { (h, w) } else { (w, h) }
    }

    /// Pixelgröße des Seitenbilds bei `dpi`.
    pub fn pixel_size(&self, dpi: u32) -> (u32, u32) {
        let (w, h) = self.display_size_pt();
        let s = dpi as f32 / 72.0;
        (((w * s).round() as u32).max(1), ((h * s).round() as u32).max(1))
    }

    /// Punkt im Benutzerraum → Bildkoordinaten (Ursprung oben links, y nach unten) für ein Bild der Größe
    /// `size` (Pixel), das die ganze angezeigte Seite zeigt.
    pub fn to_image(&self, x: f32, y: f32, size: (u32, u32)) -> (f32, f32) {
        let (cw, ch) = (self.crop.width(), self.crop.height());
        let (u, v) = (x - self.crop.x0, y - self.crop.y0);
        // Ungedrehte Anzeige: (u, ch - v); danach im Uhrzeigersinn drehen.
        let (px, py, dw, dh) = match self.rotate {
            90 => (v, u, ch, cw),
            180 => (cw - u, v, cw, ch),
            270 => (ch - v, cw - u, ch, cw),
            _ => (u, ch - v, cw, ch),
        };
        (px * size.0 as f32 / dw, py * size.1 as f32 / dh)
    }

    /// Rechteck im Benutzerraum → ganzzahliges Pixelrechteck `(x0, y0, x1, y1)` (x1/y1 exklusiv), nach außen gerundet
    /// plus `pad` Pixel Rand, auf das Bild beschnitten. `None`, wenn es außerhalb liegt.
    pub fn to_pixels(&self, r: &Rect, size: (u32, u32), pad: u32) -> Option<(u32, u32, u32, u32)> {
        let (ax, ay) = self.to_image(r.x0, r.y0, size);
        let (bx, by) = self.to_image(r.x1, r.y1, size);
        let (x0, x1) = (ax.min(bx).floor() - pad as f32, ax.max(bx).ceil() + pad as f32);
        let (y0, y1) = (ay.min(by).floor() - pad as f32, ay.max(by).ceil() + pad as f32);
        let clamp = |v: f32, max: u32| v.max(0.0).min(max as f32) as u32;
        let (x0, x1, y0, y1) = (clamp(x0, size.0), clamp(x1, size.0), clamp(y0, size.1), clamp(y1, size.1));
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }

    /// Umkehrung von [`to_image`](Self::to_image): Bildpunkt → Benutzerraum (für OCR-Wörter auf gerasterten Seiten).
    pub fn image_to_page_pt(&self, px: f32, py: f32, size: (u32, u32)) -> (f32, f32) {
        // Die neue Bildseite hat MediaBox [0 0 W H] (angezeigte Größe in Punkt) ohne Drehung.
        let (w, h) = self.display_size_pt();
        (px * w / size.0 as f32, h - py * h / size.1 as f32)
    }
}
