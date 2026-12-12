//! Seiten rendern über PDFium (`pdfium-render`, Bibliothek zur Laufzeit). Gebraucht für PDF → Bilder, den optischen
//! Vergleich und OCR von Seiten, die kein einzelnes Scanbild sind.
//!
//! Die Bibliothek wird nur per **absolutem Pfad** geladen (nie über den Suchpfad, DLL-Hijacking). Standard ist die
//! Datei neben `paneldeck.exe` ([`default_library`]). Die SHA-256-Prüfung des gepinnten Builds übernimmt beim
//! Zusammenführen die gemeinsame PDFium-Schicht der PDF-Ansicht (#523); bis dahin prüft [`load`] nur, dass der Pfad
//! absolut ist und die Datei existiert. JavaScript führt das Rendern nie aus.
//!
//! Läuft im Helferprozess ([`super::worker`]): PDFium ist C++ und verarbeitet feindliche Dateien.

use super::{tr, Password, Result, ToolError, MAX_PIXELS};
use pdfium_render::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Eine Quelle für gerenderte Seiten (PDFium oder in Tests eine Attrappe).
pub trait PageRenderer {
    fn page_count(&self) -> usize;
    /// Größe der Seite in Punkt, wie angezeigt (nach Drehung).
    fn page_size(&self, index: usize) -> Result<(f32, f32)>;
    /// Seite (0-basiert) mit `dpi` rendern.
    fn render(&mut self, index: usize, dpi: f32) -> Result<image::RgbaImage>;
}

/// Standardort der PDFium-Bibliothek: neben dem Programm (`pdfium.dll`, `libpdfium.so`, `libpdfium.dylib`;
/// macOS-App: `Contents/Frameworks`).
pub fn default_library() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = Pdfium::pdfium_platform_library_name();
    let here = dir.join(&name);
    if here.is_file() {
        return Some(here);
    }
    #[cfg(target_os = "macos")]
    {
        let fw = dir.parent()?.join("Frameworks").join(&name);
        if fw.is_file() {
            return Some(fw);
        }
    }
    Some(here)
}

static PDFIUM: OnceLock<std::result::Result<Pdfium, String>> = OnceLock::new();

/// PDFium einmal je Prozess laden.
pub fn load(lib: &Path) -> Result<&'static Pdfium> {
    let r = PDFIUM.get_or_init(|| {
        if !lib.is_absolute() {
            return Err("PDFium: path is not absolute".into());
        }
        if !lib.is_file() {
            return Err(format!("PDFium not found: {}", lib.display()));
        }
        Pdfium::bind_to_library(lib).map(Pdfium::new).map_err(|e| format!("PDFium: {e:?}"))
    });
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
