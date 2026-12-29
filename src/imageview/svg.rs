//! SVG in der Bildansicht (#522): resvg zeichnet das Bild im Maßstab der Ansicht neu (scharf bei jedem Zoom). Offline und
//! ohne Skripte; Bilder im SVG nur als eingebettete `data:`-Inhalte – keine Dateien, keine URLs (sonst könnte ein SVG
//! beliebige lokale Bilder einbinden).

use super::{Content, Error, Format, Info, Loaded, Page};
use std::sync::Arc;

/// Größte SVG-Datei, die gelesen wird.
pub const MAX_SVG_BYTES: usize = 64 << 20;

/// Ein gelesenes SVG-Dokument.
pub struct SvgDoc {
    tree: resvg::usvg::Tree,
}

impl SvgDoc {
    /// Größe in Bildpunkten (Breite, Höhe).
    pub fn size(&self) -> (f32, f32) {
        let s = self.tree.size();
        (s.width(), s.height())
    }

    /// Mit Maßstab `scale` (Bildpunkte je SVG-Einheit) in eine RGBA-Fläche zeichnen, nicht größer als `max_side` Pixel
    /// je Seite und `memory` Bytes. Liefert Breite, Höhe, RGBA (nicht vormultipliziert) und den wirklich benutzten Maßstab.
    pub fn render(&self, scale: f32, max_side: u32, memory: u64) -> Result<(u32, u32, Vec<u8>, f32), Error> {
        let (sw, sh) = self.size();
        let mut scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let longest = sw.max(sh).max(1.0);
        scale = scale.min(max_side as f32 / longest);
        // Speichergrenze: Pixel × 4 Byte × 2 (Zeichnen + Umwandeln).
        let max_px = (memory / 8).max(1) as f32;
        if sw * sh * scale * scale > max_px {
            scale = (max_px / (sw * sh).max(1.0)).sqrt();
        }
        let w = (sw * scale).ceil().max(1.0) as u32;
        let h = (sh * scale).ceil().max(1.0) as u32;
        let mut pm = resvg::tiny_skia::Pixmap::new(w, h).ok_or_else(|| Error::Broken(crate::state::t("Zeichenfläche zu groß.", "Drawing surface too large.").to_string()))?;
        let ts = resvg::tiny_skia::Transform::from_scale(w as f32 / sw, h as f32 / sh);
        resvg::render(&self.tree, ts, &mut pm.as_mut());
        // tiny-skia liefert vormultipliziertes RGBA.
        let mut rgba = pm.take();
        for p in rgba.chunks_exact_mut(4) {
            let a = u32::from(p[3]);
            if a != 0 && a != 255 {
                for c in &mut p[..3] {
                    *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        Ok((w, h, rgba, scale))
    }
}

fn options() -> resvg::usvg::Options<'static> {
    let mut o = resvg::usvg::Options::default();
    // Nur eingebettete data:-Bilder; Dateipfade und URLs werden nie aufgelöst.
    o.image_href_resolver = resvg::usvg::ImageHrefResolver { resolve_data: resvg::usvg::ImageHrefResolver::default_data_resolver(), resolve_string: Box::new(|_, _| None) };
    o.resources_dir = None;
    // Systemschriften für Text im SVG (offline); einmal je Programmlauf gelesen.
    o.fontdb = system_fonts();
    o
}

/// Systemschriften (einmal gelesen, danach geteilt – das Einlesen dauert einige hundert Millisekunden).
pub fn system_fonts() -> Arc<resvg::usvg::fontdb::Database> {
    static DB: std::sync::OnceLock<Arc<resvg::usvg::fontdb::Database>> = std::sync::OnceLock::new();
    Arc::clone(DB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    }))
}

/// SVG-Text lesen, den Paneldeck selbst erzeugt hat (Formeln, Mermaid-Diagramme der Markdown-Ansicht, #526) – dieselben
/// Regeln wie für Dateien: keine Dateien, keine URLs.
pub fn parse_str(svg: &str) -> Result<SvgDoc, Error> {
    if svg.len() > MAX_SVG_BYTES {
        return Err(Error::TooBig { need: svg.len() as u64, limit: MAX_SVG_BYTES as u64 });
    }
    let tree = resvg::usvg::Tree::from_str(svg, &options()).map_err(|e| Error::Broken(e.to_string()))?;
    Ok(SvgDoc { tree })
}

/// SVG aus Bytes lesen (kein Zeichnen).
pub fn open(bytes: &[u8], memory: u64) -> Result<Loaded, Error> {
    if bytes.len() > MAX_SVG_BYTES {
        return Err(Error::TooBig { need: bytes.len() as u64, limit: MAX_SVG_BYTES as u64 });
    }
    let tree = resvg::usvg::Tree::from_data(bytes, &options()).map_err(|e| Error::Broken(e.to_string()))?;
    let (w, h) = (tree.size().width(), tree.size().height());
    if !(w.is_finite() && h.is_finite()) || w < 1.0 || h < 1.0 {
        return Err(Error::Broken(crate::state::t("Das SVG hat keine Größe.", "The SVG has no size.").to_string()));
    }
    let _ = memory;
    let info = Info { w: w.round() as u32, h: h.round() as u32, color: "Vector".to_string(), ..Default::default() };
    Ok(Loaded { format: Format::Svg, info, pages: Vec::<Page>::new(), page: 0, content: Content::Svg(Arc::new(SvgDoc { tree })) })
}
