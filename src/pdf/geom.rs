//! Umrechnung zwischen Seitenkoordinaten (PDF-Punkte, Ursprung unten links, y nach oben) und der Ansicht (Punkte der
//! angezeigten Seite, Ursprung oben links, y nach unten) – mit CropBox und Drehung (`/Rotate`, im Uhrzeigersinn).
//! PDFium rendert genau diese Ansicht (CropBox, gedreht).

use super::model::{PageInfo, PdfRect, norm_rect};

/// Punkt der Seite → Punkt der Ansicht (ohne Zoom; mal Maßstab = Pixel).
pub fn to_view(p: &PageInfo, x: f32, y: f32) -> (f32, f32) {
    let c = p.crop;
    let (cw, ch) = (c[2] - c[0], c[3] - c[1]);
    let (ux, uy) = (x - c[0], c[3] - y);
    match p.rotate {
        90 => (ch - uy, ux),
        180 => (cw - ux, ch - uy),
        270 => (uy, cw - ux),
        _ => (ux, uy),
    }
}

/// Punkt der Ansicht → Punkt der Seite (Umkehrung von [`to_view`]).
pub fn to_page(p: &PageInfo, vx: f32, vy: f32) -> (f32, f32) {
    let c = p.crop;
    let (cw, ch) = (c[2] - c[0], c[3] - c[1]);
    let (ux, uy) = match p.rotate {
        90 => (vy, ch - vx),
        180 => (cw - vx, ch - vy),
        270 => (cw - vy, vx),
        _ => (vx, vy),
    };
    (ux + c[0], c[3] - uy)
}

/// Rechteck der Seite → Rechteck der Ansicht `[left, top, right, bottom]`.
pub fn rect_to_view(p: &PageInfo, r: PdfRect) -> [f32; 4] {
    let (a, b) = to_view(p, r[0], r[1]);
    let (c, d) = to_view(p, r[2], r[3]);
    [a.min(c), b.min(d), a.max(c), b.max(d)]
}

/// Rechteck der Ansicht → Rechteck der Seite (normalisiert).
pub fn rect_to_page(p: &PageInfo, v: [f32; 4]) -> PdfRect {
    let (a, b) = to_page(p, v[0], v[1]);
    let (c, d) = to_page(p, v[2], v[3]);
    norm_rect([a, b, c, d])
}
