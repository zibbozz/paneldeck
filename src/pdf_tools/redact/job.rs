//! Schwärzen im Helferprozess (#524): Vorschau (Treffer suchen, zum Abhaken) und Schwärzen selbst. Beides sind
//! Werkzeuge des Auftrags ([`crate::pdf_tools::job::Tool::RedactFind`] / [`Tool::Redact`](crate::pdf_tools::job::Tool::Redact))
//! und laufen wie alle PDF-Werkzeuge im Helferprozess (Grenzen, Speichergrenze, Abbruch).
//!
//! PDFium kommt aus der einen Lade-Stelle [`crate::pdf_tools::render`]; die OCR-Textebene der gerasterten Seiten aus
//! [`crate::pdf_tools::ocr`] (ocrs oder Tesseract) über den Adapter [`OcrAdapter`].

use super::pdfium::{page_chars, PdfiumRasterizer};
use super::{find, Area, Bitmap, Bookmark, OcrWord, PageGeom, PageOcr, Query, Rect, RedactJob, RedactReport, DPI_DEFAULT};
use crate::pdf_tools::ocr::{self, OcrEngine, OcrOpts};
use crate::pdf_tools::render::{self, PageRenderer};
use crate::pdf_tools::{parse_pages, tr, Password, Result, ToolError};
use pdfium_render::prelude::{Pdfium, PdfPageIndex};

/// Höchstens so viele Treffer in der Vorschau (die Meldung an die Oberfläche bleibt so klein).
pub const MAX_HITS: usize = 2000;
/// Höchstens so viele Suchen je Vorschau.
pub const MAX_QUERIES: usize = 50;
/// Höchstens so viele Flächen je Auftrag.
pub const MAX_AREAS: usize = 20_000;

/// Was die Vorschau suchen soll.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FindOpts {
    pub queries: Vec<Query>,
}

/// Ein Treffer der Vorschau (Seite 0-basiert, Rechtecke im PDF-Benutzerraum, eins je Zeile).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PreviewHit {
    pub page: u32,
    /// Index der Suche in [`FindOpts::queries`].
    pub query: usize,
    pub text: String,
    pub rects: Vec<Rect>,
}

/// Ergebnis der Vorschau.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Preview {
    pub pages: u32,
    pub hits: Vec<PreviewHit>,
    /// Mehr als [`MAX_HITS`] Treffer – die Liste ist gekürzt.
    pub truncated: bool,
    /// Lesezeichen der Quelle für die Prüfliste (in Baumreihenfolge).
    pub bookmarks: Vec<Bookmark>,
}

/// Auftrag „Schwärzen“.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RedactOpts {
    /// Flächen aus der Vorschau (abgehakte Treffer).
    pub areas: Vec<Area>,
    /// Ganze Seiten schwärzen (Bereich wie `1-3,5`), leer = keine.
    pub full_pages: String,
    /// Geschwärzte Begriffe für die Selbstprüfung (Texte der abgehakten Treffer).
    pub terms: Vec<String>,
    pub dpi: u32,
    /// Je Lesezeichen der Vorschau: behalten?
    pub keep_bookmarks: Vec<bool>,
    /// Unsichtbare Textebene auf den gerasterten Seiten (ohne geschwärzte Wörter).
    pub ocr: Option<OcrOpts>,
}

impl Default for RedactOpts {
    fn default() -> Self {
        RedactOpts { areas: Vec::new(), full_pages: String::new(), terms: Vec::new(), dpi: DPI_DEFAULT, keep_bookmarks: Vec::new(), ocr: None }
    }
}

fn pdfium_err(e: String) -> ToolError {
    ToolError(e)
}

/// Vorschau: alle Suchen auf allen Seiten (Zeichen und Rechtecke über PDFium) plus Lesezeichen.
pub fn preview(bytes: &[u8], password: Option<&Password>, pdfium: &Pdfium, opts: &FindOpts) -> Result<Preview> {
    if opts.queries.is_empty() {
        return crate::pdf_tools::err("Erst etwas zum Suchen angeben", "Enter something to search for first");
    }
    if opts.queries.len() > MAX_QUERIES {
        return Err(ToolError(format!("{} {MAX_QUERIES}", tr("Höchstens so viele Suchen:", "At most this many searches:"))));
    }
    let pw = password.filter(|p| !p.is_empty()).map(|p| p.as_str());
    let src = super::load(bytes, pw).map_err(|e| ToolError(e.to_string()))?;
    let n_pages = src.get_pages().len() as u32;
    let rdoc = render::open(pdfium, bytes, password)?;
    let mut out = Preview { pages: n_pages, ..Preview::default() };
    'pages: for index in 0..(rdoc.page_count() as u32).min(n_pages) {
        let page = rdoc.document().pages().get(index as PdfPageIndex).map_err(|e| ToolError(format!("PDFium: {e}")))?;
        let chars = page_chars(&page).map_err(pdfium_err)?;
        for (qi, q) in opts.queries.iter().enumerate() {
            for h in find::find(&chars, q).map_err(ToolError)? {
                if out.hits.len() >= MAX_HITS {
                    out.truncated = true;
                    break 'pages;
                }
                out.hits.push(PreviewHit { page: index, query: qi, text: h.text, rects: h.rects });
            }
        }
    }
    let mut terms: Vec<String> = out.hits.iter().map(|h| h.text.clone()).collect();
    terms.sort();
    terms.dedup();
    out.bookmarks = super::bookmarks(&src, &terms);
    Ok(out)
}

/// [`PageOcr`] über die OCR-Engines der PDF-Werkzeuge.
pub struct OcrAdapter(pub Box<dyn OcrEngine>);

impl PageOcr for OcrAdapter {
    fn recognize(&mut self, image: &Bitmap) -> std::result::Result<Vec<OcrWord>, String> {
        let img = image::RgbImage::from_raw(image.width, image.height, image.rgb.clone()).ok_or("OCR: image size")?;
        let lines = self.0.recognize(&image::DynamicImage::ImageRgb8(img)).map_err(|e| e.0)?;
        Ok(lines
            .into_iter()
            .flat_map(|l| l.words)
            .filter(|w| !w.text.trim().is_empty())
            .map(|w| OcrWord { text: w.text, x0: w.left, y0: w.top, x1: w.left + w.width, y1: w.top + w.height })
            .collect())
    }
}

/// Flächen eines Auftrags: abgehakte Treffer plus ganze Seiten.
pub fn areas(doc: &lopdf::Document, opts: &RedactOpts) -> Result<Vec<Area>> {
    let pages = doc.get_pages();
    let mut out = opts.areas.clone();
    if !opts.full_pages.trim().is_empty() {
        for n in parse_pages(&opts.full_pages, pages.len())? {
            let Some(pid) = pages.get(&(n as u32)) else { continue };
            out.push(Area { page: n as u32 - 1, rect: PageGeom::of(doc, *pid).crop });
        }
    }
    if out.is_empty() {
        return crate::pdf_tools::err("Nichts zum Schwärzen markiert", "Nothing marked for redaction");
    }
    if out.len() > MAX_AREAS {
        return Err(ToolError(format!("{} {MAX_AREAS}", tr("Höchstens so viele Flächen:", "At most this many areas:"))));
    }
    Ok(out)
}

/// Schwärzen: liefert die neue Datei, den Bericht (nur bei bestandener Selbstprüfung) und den Namen der OCR-Engine.
pub fn run(bytes: &[u8], password: Option<&Password>, pdfium: &Pdfium, opts: &RedactOpts) -> Result<(Vec<u8>, RedactReport, Option<String>)> {
    let pw = password.filter(|p| !p.is_empty()).map(|p| p.as_str());
    let src = super::load(bytes, pw).map_err(|e| ToolError(e.to_string()))?;
    let areas = areas(&src, opts)?;
    drop(src);
    let job = RedactJob { areas, terms: opts.terms.clone(), dpi: opts.dpi, keep_bookmarks: opts.keep_bookmarks.clone() };
    let mut raster = PdfiumRasterizer::new(pdfium);
    let mut adapter = match &opts.ocr {
        Some(o) => Some(OcrAdapter(ocr::engine(o)?)),
        None => None,
    };
    let name = adapter.as_ref().map(|a| a.0.name());
    let ocr_ref: Option<&mut dyn PageOcr> = adapter.as_mut().map(|a| a as &mut dyn PageOcr);
    let (out, report) = super::redact(bytes, pw, &job, &mut raster, ocr_ref).map_err(|e| ToolError(e.to_string()))?;
    Ok((out, report, name))
}

/// Bericht in Sätzen: (Nachricht, Hinweise).
pub fn describe(r: &RedactReport, ocr_name: Option<&str>) -> (String, Vec<String>) {
    let pages = |v: &[u32]| v.iter().map(|p| (p + 1).to_string()).collect::<Vec<_>>().join(", ");
    let msg = format!("{} {}", tr("Geschwärzt, als Bild neu erzeugt: Seite", "Redacted, re-created as an image: page"), pages(&r.rasterized));
    let mut notes = Vec::new();
    for w in &r.warnings {
        let place = match w.place {
            super::Place::Page(p) => format!("{} {}", tr("Seite", "page"), p + 1),
            super::Place::Bookmark => tr("einem behaltenen Lesezeichen", "a kept bookmark"),
        };
        notes.push(format!("⚠ {} „{}“ {} {place} {}", tr("Achtung:", "Caution:"), w.term, tr("steht noch auf", "still appears on"), tr("(nicht markiert)", "(not marked)")));
    }
    for (p, why) in &r.fallback {
        notes.push(format!("{} {}: {why}", tr("Ebenfalls gerastert (nicht sicher übernehmbar): Seite", "Also rasterized (could not be copied safely): page"), p + 1));
    }
    for (p, dpi) in &r.reduced_dpi {
        notes.push(format!("{} {}: {dpi} dpi", tr("Auflösung verringert (sehr große Seite): Seite", "Resolution reduced (very large page): page"), p + 1));
    }
    let rm = &r.removed;
    let mut gone = Vec::new();
    if rm.annotations > 0 {
        gone.push(format!("{} {}", rm.annotations, tr("Anmerkung(en)", "annotation(s)")));
    }
    for (on, de, en) in [
        (rm.form_fields, "Formularfelder (flach übernommen)", "form fields (flattened)"),
        (rm.signatures, "Signaturen", "signatures"),
        (rm.attachments, "Anhänge", "attachments"),
        (rm.javascript, "JavaScript", "JavaScript"),
        (rm.metadata, "Metadaten", "metadata"),
        (rm.layers, "Ebenen", "layers"),
        (rm.structure, "Struktur (Tags)", "structure (tags)"),
        (rm.was_encrypted, "Verschlüsselung", "encryption"),
    ] {
        if on {
            gone.push(tr(de, en));
        }
    }
    if rm.old_revisions > 0 {
        gone.push(format!("{} {}", rm.old_revisions, tr("alte(r) Stand/Stände", "old revision(s)")));
    }
    if rm.bookmarks_dropped > 0 {
        gone.push(format!("{} {}", rm.bookmarks_dropped, tr("Lesezeichen", "bookmark(s)")));
    }
    if !gone.is_empty() {
        notes.push(format!("{} {}", tr("Entfernt:", "Removed:"), gone.join(", ")));
    }
    if r.fields_without_appearance > 0 {
        notes.push(format!("{} {}", r.fields_without_appearance, tr("Formularfeld(er) ohne Erscheinungsbild – ihr Wert fehlt im Ergebnis", "form field(s) without appearance – their value is missing in the result")));
    }
    if let Some(n) = ocr_name {
        notes.push(format!("{}: {n}", tr("Textebene der gerasterten Seiten", "Text layer of the rasterized pages")));
    }
    notes.extend(r.notes.iter().cloned());
    (msg, notes)
}
