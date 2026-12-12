//! PDFs vergleichen (Entscheidung J): Text je Seite (mit Seitentrennern, damit der Diff-Reiter des Editors die
//! Stellen zeigt) und optisch (beide Seiten gleich groß rendern, Pixel mit Schwelle vergleichen, Unterschiede farbig).
//! Die interaktive Ansicht (nebeneinander, Überblenden) kommt mit der PDF-Ansicht (#523) dazu; hier entstehen der
//! Text beider Seiten, ein Unified-Diff und Differenzbilder.

use super::convert::pdf_text::page_lines;
use super::render::PageRenderer;
use super::{tr, Result};

#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct CompareOpts {
    /// Text vergleichen (Diff-Datei).
    pub text: bool,
    /// Optisch vergleichen (Differenzbilder; braucht PDFium).
    pub visual: bool,
    /// Auflösung für den optischen Vergleich.
    pub dpi: u32,
    /// Farbabstand (0–255), ab dem ein Bildpunkt als geändert gilt (gegen Kantenglättung).
    pub threshold: u8,
}

impl Default for CompareOpts {
    fn default() -> Self {
        CompareOpts { text: true, visual: false, dpi: 100, threshold: 48 }
    }
}

/// Seitentrenner im Vergleichstext.
pub fn page_marker(n: usize) -> String {
    format!("── {} {n} ──", tr("Seite", "Page"))
}

/// Text eines Dokuments mit Seitentrennern (für den Diff-Reiter).
pub fn doc_text(doc: &lopdf::Document) -> Result<Vec<String>> {
    let n = doc.get_pages().len();
    let pages: Vec<usize> = (1..=n).collect();
    let mut out = Vec::new();
    for (_, lines) in page_lines(doc, &pages)? {
        out.push(lines.into_iter().map(|l| l.text).collect::<Vec<_>>().join("\n"));
    }
    Ok(out)
}

/// Seitenweise Texte zu einem Text mit Trennern.
pub fn joined(pages: &[String]) -> String {
    let mut s = String::new();
    for (i, p) in pages.iter().enumerate() {
        s.push_str(&page_marker(i + 1));
        s.push('\n');
        s.push_str(p);
        if !p.ends_with('\n') {
            s.push('\n');
        }
    }
    s
}

/// Ergebnis des Textvergleichs.
pub struct TextDiff {
    /// Texte mit Seitenmarken (für den Vergleichs-Reiter des Editors beim Zusammenführen).
    #[allow(dead_code)]
    pub a: String,
    #[allow(dead_code)]
    pub b: String,
    /// Unified-Diff (leer = gleich).
    pub unified: String,
    /// Seiten (1-basiert, Zählung von A), deren Text sich unterscheidet; Seiten nur in B zählen mit ihrer Nummer in B.
    pub changed_pages: Vec<usize>,
    pub inserted: usize,
    pub deleted: usize,
}

/// Texte zweier Dokumente vergleichen.
pub fn text_diff(a_pages: &[String], b_pages: &[String], name_a: &str, name_b: &str) -> TextDiff {
    let a = joined(a_pages);
    let b = joined(b_pages);
    let diff = similar::TextDiff::from_lines(&a, &b);
    let (mut ins, mut del) = (0, 0);
    for c in diff.iter_all_changes() {
        match c.tag() {
            similar::ChangeTag::Insert => ins += 1,
            similar::ChangeTag::Delete => del += 1,
            similar::ChangeTag::Equal => {}
        }
    }
    let unified = if ins + del == 0 { String::new() } else { diff.unified_diff().context_radius(3).header(name_a, name_b).to_string() };
    let n = a_pages.len().max(b_pages.len());
    let changed_pages = (0..n).filter(|&i| a_pages.get(i) != b_pages.get(i)).map(|i| i + 1).collect();
    TextDiff { a, b, unified, changed_pages, inserted: ins, deleted: del }
}

/// Optischer Vergleich zweier gleich großer Bilder: Differenzbild (unverändert = blasses Original, nur in A = rot,
/// nur in B/anders = grün) und Anteil geänderter Bildpunkte.
pub fn visual_diff(a: &image::RgbaImage, b: &image::RgbaImage, threshold: u8) -> (image::RgbaImage, f32) {
    let w = a.width().max(b.width());
    let h = a.height().max(b.height());
    let white = image::Rgba([255, 255, 255, 255]);
    let mut out = image::RgbaImage::new(w, h);
    let mut changed = 0u64;
    for y in 0..h {
        for x in 0..w {
            let pa = if x < a.width() && y < a.height() { *a.get_pixel(x, y) } else { white };
            let pb = if x < b.width() && y < b.height() { *b.get_pixel(x, y) } else { white };
            let d = (0..3).map(|i| (pa.0[i] as i32 - pb.0[i] as i32).abs()).max().unwrap_or(0);
            let px = if d > threshold as i32 {
                changed += 1;
                let la = luma(pa);
                let lb = luma(pb);
                // dunkler in A (Inhalt entfernt) → rot; dunkler in B (Inhalt neu) → grün; sonst orange
                if la + 20 < lb {
                    image::Rgba([220, 40, 40, 255])
                } else if lb + 20 < la {
                    image::Rgba([30, 160, 60, 255])
                } else {
                    image::Rgba([230, 140, 20, 255])
                }
            } else {
                // unverändert: blass
                let l = luma(pa);
                let v = (200 + (l as u32 * 55 / 255)) as u8;
                image::Rgba([v, v, v, 255])
            };
            out.put_pixel(x, y, px);
        }
    }
    let total = (w as u64 * h as u64).max(1);
    (out, changed as f32 / total as f32)
}

fn luma(p: image::Rgba<u8>) -> i32 {
    (p.0[0] as i32 * 299 + p.0[1] as i32 * 587 + p.0[2] as i32 * 114) / 1000
}

/// Eine Seite des optischen Vergleichs.
pub struct PageDiff {
    pub page: usize,
    pub fraction: f32,
    pub image: Option<image::RgbaImage>,
}

/// Alle Seiten optisch vergleichen (Seiten ohne Gegenstück gelten als ganz geändert). Bilder nur bei Änderungen.
pub fn visual_compare(a: &mut dyn PageRenderer, b: &mut dyn PageRenderer, o: &CompareOpts) -> Result<Vec<PageDiff>> {
    let n = a.page_count().max(b.page_count());
    let mut out = Vec::new();
    for i in 0..n {
        if i >= a.page_count() || i >= b.page_count() {
            out.push(PageDiff { page: i + 1, fraction: 1.0, image: None });
            continue;
        }
        let (wa, ha) = a.page_size(i)?;
        let dpi = super::convert::pdf_images::safe_dpi(o.dpi, wa, ha) as f32;
        let ia = a.render(i, dpi)?;
        let mut ib = b.render(i, dpi)?;
        if ib.dimensions() != ia.dimensions() {
            ib = image::imageops::resize(&ib, ia.width(), ia.height(), image::imageops::FilterType::Triangle);
        }
        let (img, f) = visual_diff(&ia, &ib, o.threshold);
        out.push(PageDiff { page: i + 1, fraction: f, image: (f > 0.0).then_some(img) });
    }
    Ok(out)
}
