//! Anbindung an PDFium (`pdfium-render`): Rasterung für [`PageRasterizer`] und Zeichen mit Rechtecken für die Suche
//! ([`find`](super::find)). Die Bibliothek lädt nur die eine Lade-Stelle der PDF-Werkzeuge
//! ([`crate::pdf_tools::render::load`], absoluter Pfad, einmal je Prozess); hier wird die fertig gebundene
//! [`Pdfium`]-Instanz übergeben.

use pdfium_render::prelude::*;

use super::find::CharBox;
use super::geom::Rect;
use super::{Bitmap, PageRasterizer};

/// Rastert über PDFium. Das vorbereitete Dokument liegt nur im Speicher.
pub struct PdfiumRasterizer<'a> {
    pdfium: &'a Pdfium,
    doc: Option<PdfDocument<'a>>,
}

impl<'a> PdfiumRasterizer<'a> {
    pub fn new(pdfium: &'a Pdfium) -> PdfiumRasterizer<'a> {
        PdfiumRasterizer { pdfium, doc: None }
    }
}

impl PageRasterizer for PdfiumRasterizer<'_> {
    fn load(&mut self, pdf: &[u8]) -> Result<(), String> {
        let d = self.pdfium.load_pdf_from_byte_vec(pdf.to_vec(), None).map_err(|e| format!("PDFium: {e}"))?;
        self.doc = Some(d);
        Ok(())
    }

    fn render(&mut self, index: u32, width: u32, height: u32) -> Result<Bitmap, String> {
        let doc = self.doc.as_ref().ok_or("kein Dokument geladen")?;
        let page = doc.pages().get(index as PdfPageIndex).map_err(|e| format!("PDFium: {e}"))?;
        // Feste Größe: PDFium bildet die angezeigte Seite (CropBox, /Rotate) auf genau diese Fläche ab.
        let cfg = PdfRenderConfig::new()
            .set_fixed_size(width as Pixels, height as Pixels)
            .set_clear_color(PdfColor::WHITE)
            .render_form_data(true)
            .render_annotations(true);
        let bmp = page.render_with_config(&cfg).map_err(|e| format!("PDFium: {e}"))?;
        if bmp.width() as u32 != width || bmp.height() as u32 != height {
            return Err("PDFium lieferte eine andere Bildgröße".into());
        }
        let rgba = bmp.as_rgba_bytes();
        if rgba.len() != width as usize * height as usize * 4 {
            return Err("PDFium-Bild hat eine unerwartete Länge".into());
        }
        let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
        for p in rgba.as_chunks::<4>().0 {
            // Auf Weiß zusammensetzen (der Hintergrund ist schon weiß, Alpha sollte 255 sein).
            let a = p[3] as u32;
            for c in &p[..3] {
                rgb.push(((*c as u32 * a + 255 * (255 - a)) / 255) as u8);
            }
        }
        Ok(Bitmap { width, height, rgb })
    }
}

/// Zeichen einer Seite in Lesereihenfolge mit Rechteck (Benutzerraum) – Grundlage für Suche, Muster und Textauswahl.
pub fn page_chars(page: &PdfPage<'_>) -> Result<Vec<CharBox>, String> {
    let text = page.text().map_err(|e| format!("PDFium: {e}"))?;
    let mut out = Vec::new();
    for c in text.chars().iter() {
        let Some(ch) = c.unicode_char() else { continue };
        let rect = match c.loose_bounds() {
            Ok(b) => Rect::new(b.left().value, b.bottom().value, b.right().value, b.top().value),
            Err(_) => Rect::new(0.0, 0.0, 0.0, 0.0),
        };
        out.push(CharBox { ch, rect });
    }
    Ok(out)
}
