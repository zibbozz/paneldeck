//! Bild erweitern (Outpainting) und Masken-Komfort (#484, Entscheidung 17).
//!
//! - [`extend`]: Leinwand an den gewählten Seiten vergrößern; der neue Rand wird aus den Randpixeln gestreckt und stark
//!   weichgezeichnet (als Ausgangspunkt fürs Inpainting), dazu eine Maske: weiß im neuen Bereich und auf `overlap`
//!   Pixeln ins Bild hinein weich auslaufend. Gerechnet wird danach mit dem vorhandenen Inpainting.
//! - [`invert`], [`feather`]: Maske umkehren bzw. ihren Rand weich machen.
//! - [`bbox`] und [`plan_masked`]: „Nur maskierter Bereich“ – den Ausschnitt um die Maske größer rechnen und mit der Maske
//!   zurücksetzen (wie die Stufe „Details nachbessern“).

use super::chain::tiles::{self, Rect};
use image::{GrayImage, Luma, RgbaImage};

/// Ränder, um die das Bild wächst (Pixel).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Margins {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

impl Margins {
    pub fn is_empty(&self) -> bool {
        self.left + self.right + self.top + self.bottom == 0
    }
}

/// Größe der neuen Leinwand (auf Vielfache von 8 aufgerundet; der Rest kommt rechts bzw. unten dazu).
pub fn new_size(w: u32, h: u32, m: Margins) -> (u32, u32) {
    ((w + m.left + m.right).div_ceil(8) * 8, (h + m.top + m.bottom).div_ceil(8) * 8)
}

/// Leinwand vergrößern: (neues Bild, Maske). `Err`, wenn das Ergebnis größer als `max_side` würde.
pub fn extend(img: &RgbaImage, m: Margins, overlap: u32, max_side: u32) -> Result<(RgbaImage, GrayImage), String> {
    let (w, h) = img.dimensions();
    let (nw, nh) = new_size(w, h, m);
    if nw > max_side || nh > max_side {
        return Err(format!("{nw}×{nh} > {max_side}"));
    }
    // Ränder aus den Randpixeln gestreckt …
    let stretched = RgbaImage::from_fn(nw, nh, |x, y| {
        let sx = (x as i64 - m.left as i64).clamp(0, w as i64 - 1) as u32;
        let sy = (y as i64 - m.top as i64).clamp(0, h as i64 - 1) as u32;
        *img.get_pixel(sx, sy)
    });
    // … und weichgezeichnet (nur außerhalb des Bildes übernommen)
    let sigma = (m.left.max(m.right).max(m.top).max(m.bottom) as f32 / 6.0).clamp(2.0, 48.0);
    let soft = image::imageops::blur(&stretched, sigma);
    let inside = |x: u32, y: u32| x >= m.left && x < m.left + w && y >= m.top && y < m.top + h;
    let out = RgbaImage::from_fn(nw, nh, |x, y| if inside(x, y) { *img.get_pixel(x - m.left, y - m.top) } else { *soft.get_pixel(x, y) });
    // Maske: neuer Bereich weiß; an erweiterten Seiten `overlap` Pixel ins Bild hinein auslaufend
    let right_extra = nw - w - m.left;
    let bottom_extra = nh - h - m.top;
    let mask = GrayImage::from_fn(nw, nh, |x, y| {
        if !inside(x, y) {
            return Luma([255]);
        }
        let (ix, iy) = (x - m.left, y - m.top);
        let mut d = u32::MAX;
        if m.left > 0 {
            d = d.min(ix);
        }
        if right_extra > 0 {
            d = d.min(w - 1 - ix);
        }
        if m.top > 0 {
            d = d.min(iy);
        }
        if bottom_extra > 0 {
            d = d.min(h - 1 - iy);
        }
        if overlap == 0 || d >= overlap {
            Luma([0])
        } else {
            Luma([(255.0 * (1.0 - d as f32 / overlap as f32)).round() as u8])
        }
    });
    Ok((out, mask))
}

/// Maske umkehren (weiß ↔ schwarz).
pub fn invert(mask: &GrayImage) -> GrayImage {
    GrayImage::from_fn(mask.width(), mask.height(), |x, y| Luma([255 - mask.get_pixel(x, y).0[0]]))
}

/// Weicher Rand: Gaußsche Unschärfe mit Radius `r` Pixel (0 = unverändert).
pub fn feather(mask: &GrayImage, r: u32) -> GrayImage {
    if r == 0 {
        return mask.clone();
    }
    image::imageops::blur(mask, r as f32 / 2.0)
}

/// Kleinstes Rechteck um alle Pixel über `threshold`; `None` = leere Maske.
pub fn bbox(mask: &GrayImage, threshold: u8) -> Option<Rect> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0u32, 0u32);
    for (x, y, p) in mask.enumerate_pixels() {
        if p.0[0] > threshold {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    (x0 != u32::MAX).then(|| Rect { x: x0, y: y0, w: x1 - x0 + 1, h: y1 - y0 + 1 })
}

/// Plan für „Nur maskierter Bereich“: Ausschnitt `outer` (Maske mit Rand `pad`, an den Bildrand geschoben) und die
/// Rechengröße (`size` = längste Seite, Vielfache von 8, höchstens `max_side`). `None` = leere Maske.
pub fn plan_masked(mask: &GrayImage, pad: u32, size: u32, max_side: u32) -> Option<(Rect, u32, u32)> {
    let inner = bbox(mask, 8)?;
    let outer = tiles::padded(inner, pad, mask.width(), mask.height());
    let s = size as f32 / outer.w.max(outer.h) as f32;
    let r8 = |v: u32| (((v as f32 * s) / 8.0).round() as u32 * 8).clamp(64, max_side);
    Some((outer, r8(outer.w), r8(outer.h)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn extending_keeps_the_image_and_masks_the_new_area() {
        let img = RgbaImage::from_pixel(40, 32, Rgba([200, 10, 10, 255]));
        let m = Margins { left: 16, right: 0, top: 0, bottom: 5 };
        assert_eq!(new_size(40, 32, m), (56, 40), "auf Vielfache von 8");
        let (out, mask) = extend(&img, m, 8, 4096).unwrap();
        assert_eq!((out.dimensions(), mask.dimensions()), ((56, 40), (56, 40)));
        assert_eq!(*out.get_pixel(30, 10), Rgba([200, 10, 10, 255]), "Bild bleibt");
        assert!((195..=205).contains(&out.get_pixel(2, 10).0[0]), "Rand aus den Randpixeln");
        assert_eq!(mask.get_pixel(2, 10).0[0], 255, "neu links");
        assert_eq!(mask.get_pixel(30, 39).0[0], 255, "neu unten");
        assert_eq!(mask.get_pixel(16 + 20, 10).0[0], 0, "Mitte bleibt");
        assert!(mask.get_pixel(16 + 2, 10).0[0] > 150 && mask.get_pixel(16 + 2, 10).0[0] < 255, "weicher Übergang links");
        assert_eq!(mask.get_pixel(16 + 39, 10).0[0], 0, "rechts nicht erweitert: keine Überlappung");
        assert!(extend(&img, Margins { right: 5000, ..m }, 8, 4096).is_err());
        assert!(Margins::default().is_empty() && !m.is_empty());
    }

    #[test]
    fn masks_invert_feather_and_give_their_box() {
        let mut mk = GrayImage::new(64, 64);
        for y in 20..30 {
            for x in 10..20 {
                mk.put_pixel(x, y, Luma([255]));
            }
        }
        assert_eq!(bbox(&mk, 8), Some(Rect { x: 10, y: 20, w: 10, h: 10 }));
        assert_eq!(bbox(&GrayImage::new(4, 4), 8), None);
        let inv = invert(&mk);
        assert_eq!((inv.get_pixel(0, 0).0[0], inv.get_pixel(15, 25).0[0]), (255, 0));
        let f = feather(&mk, 6);
        let edge = f.get_pixel(9, 25).0[0];
        assert!(edge > 0 && edge < 255, "weicher Rand: {edge}");
        assert_eq!(feather(&mk, 0), mk);
        let (outer, w, h) = plan_masked(&mk, 8, 512, 4096).unwrap();
        assert!(outer.x <= 2 && outer.y <= 12 && outer.x + outer.w >= 28 && outer.y + outer.h >= 38, "{outer:?}");
        assert_eq!((w % 8, h % 8), (0, 0));
        assert!(w.max(h) >= 504 && w.max(h) <= 520, "{w}×{h}");
        assert!(plan_masked(&GrayImage::new(8, 8), 8, 512, 4096).is_none());
    }
}
