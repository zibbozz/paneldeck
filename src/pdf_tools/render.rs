//! Seiten rendern über PDFium (`pdfium-render`, Bibliothek zur Laufzeit). Gebraucht für PDF → Bilder, den optischen
//! Vergleich und OCR von Seiten, die kein einzelnes Scanbild sind.
//!
//! Geladen wird die Bibliothek nur über die gemeinsame Lade-Stelle der PDF-Ansicht ([`crate::pdf::engine::bind`], #523):
//! per **absolutem Pfad** aus dem Programmordner (nie über den Suchpfad, DLL-Hijacking) und nur mit dem SHA-256 des
//! gepinnten Builds (`tools/pdfium.json`). JavaScript führt das Rendern nie aus.
//!
//! Läuft im Helferprozess ([`super::worker`]): PDFium ist C++ und verarbeitet feindliche Dateien.

use super::{tr, Password, Result, ToolError, MAX_PIXELS};
use pdfium_render::prelude::*;
use std::path::Path;
use std::sync::OnceLock;

/// Eine Quelle für gerenderte Seiten (PDFium oder in Tests eine Attrappe).
pub trait PageRenderer {
    fn page_count(&self) -> usize;
    /// Größe der Seite in Punkt, wie angezeigt (nach Drehung).
    fn page_size(&self, index: usize) -> Result<(f32, f32)>;
    /// Seite (0-basiert) mit `dpi` rendern.
    fn render(&mut self, index: usize, dpi: f32) -> Result<image::RgbaImage>;
}

static PDFIUM: OnceLock<std::result::Result<Pdfium, String>> = OnceLock::new();

/// PDFium einmal je Prozess laden – über [`crate::pdf::engine::bind`] (Pin + SHA-256). `lib` = anderer Ort der
/// gepinnten Datei (gilt nur mit passendem Hash), `None` = Programmordner.
pub fn load(lib: Option<&Path>) -> Result<&'static Pdfium> {
    let r = PDFIUM.get_or_init(|| crate::pdf::engine::bind(lib).map_err(|s| format!("{s:?}")));
    r.as_ref().map_err(|e| ToolError(format!("{} ({e})", tr("PDFium ist nicht verfügbar", "PDFium is not available"))))
}

/// Ein mit PDFium geöffnetes Dokument.
pub struct PdfiumDoc<'a> {
    doc: PdfDocument<'a>,
}

/// Dokument öffnen (Passwort nur, wenn nötig).
pub fn open<'a>(p: &'a Pdfium, bytes: &'a [u8], password: Option<&Password>) -> Result<PdfiumDoc<'a>> {
    let pw = password.filter(|p| !p.is_empty()).map(|p| p.as_str());
    let doc = p.load_pdf_from_byte_slice(bytes, pw).map_err(|e| match e {
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => ToolError(tr("Falsches oder fehlendes Passwort", "Wrong or missing password")),
        e => ToolError(format!("{}: {e:?}", tr("PDF nicht lesbar", "PDF cannot be read"))),
    })?;
    Ok(PdfiumDoc { doc })
}

impl<'a> PdfiumDoc<'a> {
    /// Das PDFium-Dokument (Zeichen mit Rechtecken für die Schwärz-Vorschau, `redact::job`).
    pub fn document(&self) -> &PdfDocument<'a> {
        &self.doc
    }
}

impl PageRenderer for PdfiumDoc<'_> {
    fn page_count(&self) -> usize {
        self.doc.pages().len().max(0) as usize
    }

    fn page_size(&self, index: usize) -> Result<(f32, f32)> {
        let page = self.doc.pages().get(index as PdfPageIndex).map_err(|e| ToolError(format!("{e:?}")))?;
        Ok((page.width().value, page.height().value))
    }

    fn render(&mut self, index: usize, dpi: f32) -> Result<image::RgbaImage> {
        let page = self.doc.pages().get(index as PdfPageIndex).map_err(|e| ToolError(format!("{e:?}")))?;
        let w = (page.width().value / 72.0 * dpi).round().max(1.0);
        let h = (page.height().value / 72.0 * dpi).round().max(1.0);
        if (w as u64) * (h as u64) > MAX_PIXELS {
            return super::err("Seite zu groß zum Rendern", "Page too large to render");
        }
        let cfg = PdfRenderConfig::new().set_target_width(w as Pixels).set_maximum_height(h as Pixels + 1).render_form_data(true);
        let bmp = page.render_with_config(&cfg).map_err(|e| ToolError(format!("{}: {e:?}", tr("Rendern fehlgeschlagen", "Rendering failed"))))?;
        let img = bmp.as_image().map_err(|e| ToolError(format!("{}: {e:?}", tr("Rendern fehlgeschlagen", "Rendering failed"))))?;
        Ok(img.to_rgba8())
    }
}
