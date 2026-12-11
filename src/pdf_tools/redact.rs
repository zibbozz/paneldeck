//! Schwärzen (#524, Entscheidungen „Großes Interview“ Punkt 4 und „Detail-Runde I“).
//!
//! Ablauf von [`redact`]:
//! 1. Quelle laden (bei Passwort-PDFs mit Passwort; das Passwort wird nie gespeichert oder protokolliert).
//! 2. [`prepare_for_render`] baut eine Kopie nur für die Rasterung: ohne JavaScript/Aktionen/Anhänge und ohne
//!    Anmerkungen außer Formularfeldern (Formulare werden flach mitgerastert, Anmerkungen fallen weg).
//! 3. Jede Seite mit Schwärzung wird über die PDF-Engine ([`PageRasterizer`], in der App PDFium) gerastert (300 dpi,
//!    150–600), die Schwärzungsflächen werden **in die Bildpunkte gebrannt** und die Seite als reines Bild neu angelegt;
//!    optional mit unsichtbarer OCR-Textebene ([`PageOcr`]) ohne Wörter aus den geschwärzten Flächen.
//! 4. Alle anderen Seiten werden bereinigt als Text/Vektor übernommen (`copy`); was dabei nicht sicher geht, wird
//!    ebenfalls gerastert.
//! 5. Das Ergebnis ist ein **komplett neues Dokument** (nie inkrementell, nie das Original verändert): kein Info-
//!    Verzeichnis, kein XMP, keine Anmerkungen, keine Formulare, keine Anhänge, kein JavaScript, keine Struktur, keine
//!    Ebenen, keine Seitenbeschriftungen, keine alten Stände, neue Datei-ID. Lesezeichen nur nach Prüfliste.
//! 6. [`verify::verify`] prüft das Ergebnis; bei Fehlern gibt es **keine** Ausgabe.

pub mod copy;
pub mod find;
pub mod geom;
pub mod pdfium;
pub mod text;
pub mod verify;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

use copy::Copier;
#[allow(unused_imports)] // Schnittstelle für Oberfläche/Helferprozess (#524).
pub use find::{CharBox, Hit, Pattern, Query};
pub use geom::{PageGeom, Rect};
use geom::deref;
use text::{decode_pdf_string, encode_pdf_text, norm};
#[allow(unused_imports)]
pub use verify::{Place, TermHit, VerifyReport};

/// Auflösung der gerasterten Seiten (Entscheidung: 300 dpi, einstellbar 150–600).
pub const DPI_DEFAULT: u32 = 300;
pub const DPI_MIN: u32 = 150;
pub const DPI_MAX: u32 = 600;
/// Höchstzahl Bildpunkte je gerasterter Seite (≈ 300 MB RGB). Größere Seiten (z. B. A0 bei 600 dpi) werden mit
/// entsprechend kleinerer Auflösung gerastert, mindestens 72 dpi.
pub const MAX_PIXELS: u64 = 100_000_000;

/// RGB-Bild (8 Bit je Kanal, Zeilen von oben nach unten, ohne Auffüllung).
#[derive(Clone, Debug, PartialEq)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Bitmap {
    pub fn new(width: u32, height: u32, fill: [u8; 3]) -> Bitmap {
        let n = width as usize * height as usize;
        let mut rgb = Vec::with_capacity(n * 3);
        for _ in 0..n {
            rgb.extend_from_slice(&fill);
        }
        Bitmap { width, height, rgb }
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let i = (y as usize * self.width as usize + x as usize) * 3;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    /// Füllt ein Pixelrechteck (x1/y1 exklusiv) schwarz.
    pub fn fill_black(&mut self, (x0, y0, x1, y1): (u32, u32, u32, u32)) {
        let (x1, y1) = (x1.min(self.width), y1.min(self.height));
        for y in y0..y1 {
            let row = y as usize * self.width as usize * 3;
            self.rgb[row + x0 as usize * 3..row + x1 as usize * 3].fill(0);
        }
    }
}

/// Rastert Seiten eines Dokuments (in der App PDFium, siehe [`pdfium`]).
pub trait PageRasterizer {
    /// Lädt das von [`prepare_for_render`] vorbereitete Dokument (nur im Speicher, nie auf die Platte).
    fn load(&mut self, pdf: &[u8]) -> Result<(), String>;
    /// Rastert Seite `index` (0-basiert) **vollständig** – sichtbarer Bereich (CropBox), Seitendrehung angewendet,
    /// Formularfelder gezeichnet, weißer Hintergrund – auf genau `width` × `height` Bildpunkte.
    fn render(&mut self, index: u32, width: u32, height: u32) -> Result<Bitmap, String>;
}

/// Ein erkanntes Wort (Bildkoordinaten, Ursprung oben links).
#[derive(Clone, Debug, PartialEq)]
pub struct OcrWord {
    pub text: String,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// Texterkennung für die optionale unsichtbare Textebene gerasterter Seiten (in der App `ocrs`, Teil 1 von #524).
pub trait PageOcr {
    fn recognize(&mut self, image: &Bitmap) -> Result<Vec<OcrWord>, String>;
}

/// Eine Schwärzungsfläche auf einer Seite (0-basiert) im PDF-Benutzerraum.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    pub page: u32,
    pub rect: Rect,
}

/// Ein Lesezeichen der Quelle für die Prüfliste.
#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub title: String,
    pub level: usize,
    /// Zielseite (0-basiert), wenn bestimmbar.
    pub page: Option<u32>,
    /// Enthält der Titel einen der geschwärzten Begriffe? (Vorschlag der Prüfliste: dann nicht behalten.)
    pub contains_term: bool,
}

/// Auftrag.
#[derive(Clone, Debug)]
pub struct RedactJob {
    pub areas: Vec<Area>,
    /// Geschwärzte Begriffe (Suchbegriffe, Treffer, Text unter den Flächen) für die Selbstprüfung.
    pub terms: Vec<String>,
    pub dpi: u32,
    /// Je Lesezeichen aus [`bookmarks`]: behalten? Fehlende Einträge = nicht behalten.
    pub keep_bookmarks: Vec<bool>,
}

impl Default for RedactJob {
    fn default() -> Self {
        RedactJob { areas: Vec::new(), terms: Vec::new(), dpi: DPI_DEFAULT, keep_bookmarks: Vec::new() }
    }
}

/// Was entfernt wurde (für den Bericht im Dialog).
#[derive(Clone, Debug, Default)]
pub struct Removed {
    pub annotations: usize,
    pub form_fields: bool,
    pub signatures: bool,
    pub attachments: bool,
    pub javascript: bool,
    pub metadata: bool,
    pub layers: bool,
    pub structure: bool,
    pub bookmarks_dropped: usize,
    /// Zahl älterer Stände (inkrementelle Speicherungen) der Quelle.
    pub old_revisions: usize,
    pub was_encrypted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RedactReport {
    /// Als Bild neu erzeugte Seiten (0-basiert), aufsteigend.
    pub rasterized: Vec<u32>,
    /// Seiten ohne Schwärzung, die trotzdem gerastert wurden, mit Grund.
    pub fallback: Vec<(u32, String)>,
    /// Seiten, deren Auflösung wegen der Größe gesenkt wurde (Seite, dpi).
    pub reduced_dpi: Vec<(u32, u32)>,
    pub removed: Removed,
    pub flattened_fields: usize,
    pub fields_without_appearance: usize,
    /// Begriffe, die noch auf übernommenen Seiten oder in Lesezeichen stehen.
    pub warnings: Vec<TermHit>,
    pub notes: Vec<String>,
}

#[derive(Debug)]
pub enum RedactError {
    /// Quelle nicht lesbar oder falsches Passwort.
    Open(String),
    /// Auftrag ungültig (Seite außerhalb, leere Fläche, Auflösung).
    Job(String),
    /// Rasterung oder OCR fehlgeschlagen.
    Render(String),
    /// Selbstprüfung fehlgeschlagen – es wird nichts geschrieben.
    Verify(Vec<String>),
    Write(String),
}

impl std::fmt::Display for RedactError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RedactError::Open(e) => write!(f, "PDF nicht lesbar: {e}"),
            RedactError::Job(e) => write!(f, "Auftrag ungültig: {e}"),
            RedactError::Render(e) => write!(f, "Rastern fehlgeschlagen: {e}"),
            RedactError::Verify(e) => write!(f, "Selbstprüfung fehlgeschlagen: {}", e.join("; ")),
            RedactError::Write(e) => write!(f, "Schreiben fehlgeschlagen: {e}"),
        }
    }
}

/// Lädt die Quelle (mit Passwort, falls nötig). Das Passwort verlässt diese Funktion nicht.
#[allow(deprecated)] // load_mem_with_options braucht eine eigene Optionen-Struktur; das Verhalten ist gleich.
pub fn load(source: &[u8], password: Option<&str>) -> Result<Document, RedactError> {
    let r = match password {
        Some(p) => Document::load_mem_with_password(source, p),
        None => Document::load_mem(source),
    };
    let doc = r.map_err(|e| RedactError::Open(e.to_string()))?;
    if doc.is_encrypted() {
        return Err(RedactError::Open("Passwort nötig".into()));
    }
    Ok(doc)
}

/// Standard-Dateiname der Ausgabe: `<name>-geschwärzt.pdf` bzw. `<name>-redacted.pdf` neben der Quelle; gibt es den
/// schon, wird `-2`, `-3` … angehängt (nie überschreiben).
pub fn output_path(source: &Path, german: bool) -> PathBuf {
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "dokument".into());
    let suffix = if german { "geschwärzt" } else { "redacted" };
    let dir = source.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut p = dir.join(format!("{stem}-{suffix}.pdf"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem}-{suffix}-{n}.pdf"));
        n += 1;
    }
    p
}

/// Kopie der Quelle nur für die Rasterung (bleibt im Speicher): ohne JavaScript, Aktionen, Anhänge, Ebenen-Wechsel per
/// Aktion und ohne Anmerkungen außer Formularfeldern (Signaturfelder ebenfalls weg) – so zeichnet die Engine die
/// Formulare flach mit, aber keine Kommentare, und kein Skript läuft.
pub fn prepare_for_render(doc: &Document) -> Result<Vec<u8>, String> {
    let mut d = doc.clone();
    let page_ids: Vec<ObjectId> = d.get_pages().values().copied().collect();
    for pid in page_ids {
        let annots: Vec<Object> = match d.get_dictionary(pid).ok().and_then(|p| p.get(b"Annots").ok()) {
            Some(a) => deref(&d, a).as_array().cloned().unwrap_or_default(),
            None => continue,
        };
        let keep: Vec<Object> = annots
            .into_iter()
            .filter(|a| {
                let Ok(ad) = deref(&d, a).as_dict() else { return false };
                ad.get(b"Subtype").and_then(|s| s.as_name()).ok() == Some(b"Widget")
                    && copy::field_type(&d, ad).as_deref() != Some(b"Sig")
            })
            .collect();
        if let Ok(p) = d.get_dictionary_mut(pid) {
            p.remove(b"AA");
            if keep.is_empty() {
                p.remove(b"Annots");
            } else {
                p.set("Annots", Object::Array(keep));
            }
        }
    }
    // Aktionen an Feldern (Berechnungen, Formatierung) entfernen.
    for o in d.objects.values_mut() {
        if let Ok(dict) = o.as_dict_mut() {
            dict.remove(b"AA");
            if dict.get(b"S").and_then(|s| s.as_name()).ok() == Some(b"JavaScript") {
                dict.remove(b"JS");
            }
        }
    }
    // XFA weg, damit die Engine die AcroForm-Erscheinungsbilder zeichnet.
    let af_ref = d.catalog().ok().and_then(|c| c.get(b"AcroForm").ok()).and_then(|a| a.as_reference().ok());
    if let Some(af) = af_ref
        && let Ok(afd) = d.get_dictionary_mut(af)
    {
        afd.remove(b"XFA");
    }
    if let Ok(cat) = d.catalog_mut() {
        for k in [&b"OpenAction"[..], b"AA", b"Names", b"Dests", b"Outlines", b"Metadata", b"StructTreeRoot", b"PageLabels"] {
            cat.remove(k);
        }
        if let Ok(Object::Dictionary(afd)) = cat.get_mut(b"AcroForm") {
            afd.remove(b"XFA");
        }
    }
    d.trailer.remove(b"Info");
    d.trailer.remove(b"Encrypt");
    d.prune_objects();
    let mut out = Vec::new();
    d.save_to(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Lesezeichen der Quelle in Baumreihenfolge (für die Prüfliste). `terms`: geschwärzte Begriffe – Titel, die einen
/// davon enthalten, werden markiert.
pub fn bookmarks(doc: &Document, terms: &[String]) -> Vec<Bookmark> {
    let mut out = Vec::new();
    let Some(first) = doc
        .catalog()
        .ok()
        .and_then(|c| c.get(b"Outlines").ok())
        .and_then(|o| deref(doc, o).as_dict().ok())
        .and_then(|o| o.get(b"First").ok())
        .and_then(|f| f.as_reference().ok())
    else {
        return out;
    };
    let page_index: BTreeMap<ObjectId, u32> = doc.get_pages().into_iter().map(|(n, id)| (id, n - 1)).collect();
    let terms_n: Vec<String> = text::prepare_terms(terms).into_iter().map(|(_, n)| n).collect();
    let mut seen = std::collections::HashSet::new();
    let mut stack: Vec<(ObjectId, usize)> = vec![(first, 0)];
    while let Some((id, level)) = stack.pop() {
        if !seen.insert(id) || out.len() >= 10_000 {
            continue;
        }
        let Ok(item) = doc.get_dictionary(id) else { continue };
        let title = item.get(b"Title").ok().map(|t| deref(doc, t)).and_then(|t| t.as_str().ok()).map(decode_pdf_string).unwrap_or_default();
        let page = bookmark_target(doc, item).and_then(|p| page_index.get(&p).copied());
        let tn = norm(&title);
        let contains_term = terms_n.iter().any(|t| tn.contains(t.as_str()));
        out.push(Bookmark { title, level, page, contains_term });
        // Erst Geschwister merken, dann Kinder (Stapel → Kinder kommen zuerst dran = Baumreihenfolge).
        if let Ok(next) = item.get(b"Next").and_then(|n| n.as_reference()) {
            stack.push((next, level));
        }
        if let Ok(child) = item.get(b"First").and_then(|n| n.as_reference()) {
            stack.push((child, level + 1));
        }
    }
    out
}

/// Zielseite eines Lesezeichens (`/Dest` oder `/A` mit `/GoTo`; benannte Ziele über `/Dests` bzw. `/Names /Dests`).
fn bookmark_target(doc: &Document, item: &Dictionary) -> Option<ObjectId> {
    let dest = match item.get(b"Dest") {
        Ok(d) => deref(doc, d).clone(),
        Err(_) => {
            let a = deref(doc, item.get(b"A").ok()?).as_dict().ok()?;
            if a.get(b"S").ok()?.as_name().ok()? != b"GoTo" {
                return None;
            }
            deref(doc, a.get(b"D").ok()?).clone()
        }
    };
    let arr = match dest {
        Object::Array(a) => a,
        Object::Name(n) => named_dest(doc, &n, true)?,
        Object::String(s, _) => named_dest(doc, &s, false)?,
        _ => return None,
    };
    arr.first()?.as_reference().ok()
}

fn named_dest(doc: &Document, name: &[u8], is_name: bool) -> Option<Vec<Object>> {
    let cat = doc.catalog().ok()?;
    let v = if is_name {
        let dests = deref(doc, cat.get(b"Dests").ok()?).as_dict().ok()?;
        deref(doc, dests.get(name).ok()?).clone()
    } else {
        let names = deref(doc, cat.get(b"Names").ok()?).as_dict().ok()?;
        let tree = deref(doc, names.get(b"Dests").ok()?);
        name_tree_lookup(doc, tree, name, 0)?
    };
    match v {
        Object::Array(a) => Some(a),
        Object::Dictionary(d) => deref(doc, d.get(b"D").ok()?).as_array().ok().cloned(),
        _ => None,
    }
}

fn name_tree_lookup(doc: &Document, node: &Object, key: &[u8], depth: usize) -> Option<Object> {
    if depth > 32 {
        return None;
    }
    let d = node.as_dict().ok()?;
    if let Ok(names) = d.get(b"Names").map(|n| deref(doc, n))
        && let Ok(a) = names.as_array()
    {
        for pair in a.chunks(2) {
            if let [k, v] = pair
                && deref(doc, k).as_str().ok() == Some(key)
            {
                return Some(deref(doc, v).clone());
            }
        }
    }
    if let Ok(kids) = d.get(b"Kids").map(|k| deref(doc, k))
        && let Ok(a) = kids.as_array()
    {
        for k in a {
            if let Some(v) = name_tree_lookup(doc, deref(doc, k), key, depth + 1) {
                return Some(v);
            }
        }
    }
    None
}

/// Inventar dessen, was die Quelle enthält und was wegfällt.
fn inventory(source: &[u8], doc: &Document) -> Removed {
    let cat = doc.catalog().ok();
    let has = |k: &[u8]| cat.map(|c| c.has(k)).unwrap_or(false);
    let names = cat.and_then(|c| c.get(b"Names").ok()).and_then(|n| deref(doc, n).as_dict().ok());
    let mut r = Removed {
        form_fields: has(b"AcroForm"),
        attachments: names.map(|n| n.has(b"EmbeddedFiles")).unwrap_or(false),
        javascript: names.map(|n| n.has(b"JavaScript")).unwrap_or(false) || has(b"OpenAction") || has(b"AA"),
        metadata: doc.trailer.has(b"Info") || has(b"Metadata"),
        layers: has(b"OCProperties"),
        structure: has(b"StructTreeRoot") || has(b"MarkInfo"),
        old_revisions: source.windows(9).filter(|w| *w == b"startxref").count().saturating_sub(1),
        was_encrypted: doc.was_encrypted(),
        ..Removed::default()
    };
    for pid in doc.get_pages().values() {
        if let Ok(a) = doc.get_dictionary(*pid).and_then(|p| p.get(b"Annots")) {
            for x in deref(doc, a).as_array().map(|v| v.as_slice()).unwrap_or(&[]) {
                let Ok(ad) = deref(doc, x).as_dict() else { continue };
                if ad.get(b"Subtype").and_then(|s| s.as_name()).ok() == Some(b"Widget") {
                    if copy::field_type(doc, ad).as_deref() == Some(b"Sig") {
                        r.signatures = true;
                    }
                } else {
                    r.annotations += 1;
                }
            }
        }
    }
    for o in doc.objects.values() {
        let d = match o {
            Object::Dictionary(d) => d,
            Object::Stream(s) => &s.dict,
            _ => continue,
        };
        match d.get(b"Type").and_then(|t| t.as_name()) {
            Ok(b"EmbeddedFile") | Ok(b"Filespec") => r.attachments = true,
            Ok(b"Metadata") => r.metadata = true,
            Ok(b"Sig") => r.signatures = true,
            _ => {}
        }
        if d.get(b"S").and_then(|s| s.as_name()).ok() == Some(b"JavaScript") {
            r.javascript = true;
        }
    }
    r
}

/// Schwärzt `source` und liefert die neue Datei (nur bei bestandener Selbstprüfung).
pub fn redact(
    source: &[u8],
    password: Option<&str>,
    job: &RedactJob,
    raster: &mut dyn PageRasterizer,
    mut ocr: Option<&mut dyn PageOcr>,
) -> Result<(Vec<u8>, RedactReport), RedactError> {
    if !(DPI_MIN..=DPI_MAX).contains(&job.dpi) {
        return Err(RedactError::Job(format!("Auflösung {} dpi (erlaubt {DPI_MIN}–{DPI_MAX})", job.dpi)));
    }
    let src = load(source, password)?;
    let pages = src.get_pages();
    let n_pages = pages.len() as u32;
    if n_pages == 0 {
        return Err(RedactError::Job("Dokument ohne Seiten".into()));
    }
    let mut areas: BTreeMap<u32, Vec<Rect>> = BTreeMap::new();
    for a in &job.areas {
        if a.page >= n_pages {
            return Err(RedactError::Job(format!("Seite {} gibt es nicht", a.page + 1)));
        }
        if a.rect.is_empty() || !a.rect.is_finite() {
            return Err(RedactError::Job(format!("leere Fläche auf Seite {}", a.page + 1)));
        }
        areas.entry(a.page).or_default().push(a.rect);
    }

    let mut report = RedactReport { removed: inventory(source, &src), ..RedactReport::default() };
    let render_doc = prepare_for_render(&src).map_err(RedactError::Render)?;
    let mut loaded = false;

    let mut dst = Document::with_version("1.7");
    let pages_id = dst.new_object_id();
    let mut copier = Copier::new(&src, dst);
    let mut kids: Vec<ObjectId> = Vec::new();
    let mut new_page_of: BTreeMap<u32, ObjectId> = BTreeMap::new();

    for (n, pid) in &pages {
        let index = n - 1;
        let rects = match areas.get(&index) {
            Some(rects) => rects.clone(),
            None => match copier.copy_page(*pid) {
                Ok(d) => {
                    let id = copier.dst.add_object(Object::Dictionary(d));
                    kids.push(id);
                    new_page_of.insert(index, id);
                    continue;
                }
                Err(reason) => {
                    report.fallback.push((index, reason));
                    Vec::new()
                }
            },
        };
        if !loaded {
            raster.load(&render_doc).map_err(RedactError::Render)?;
            loaded = true;
        }
        let geom = PageGeom::of(&src, *pid);
        let (w_pt, h_pt) = geom.display_size_pt();
        let mut dpi = job.dpi;
        let px = |d: u32| (w_pt as f64 * d as f64 / 72.0) * (h_pt as f64 * d as f64 / 72.0);
        while px(dpi) > MAX_PIXELS as f64 && dpi > 72 {
            dpi = (dpi * 9 / 10).max(72);
        }
        if px(dpi) > MAX_PIXELS as f64 {
            return Err(RedactError::Render(format!("Seite {} ist zu groß zum Rastern", index + 1)));
        }
        if dpi != job.dpi {
            report.reduced_dpi.push((index, dpi));
        }
        let size = geom.pixel_size(dpi);
        let mut img = raster.render(index, size.0, size.1).map_err(|e| RedactError::Render(format!("Seite {}: {e}", index + 1)))?;
        if (img.width, img.height) != size || img.rgb.len() != size.0 as usize * size.1 as usize * 3 {
            return Err(RedactError::Render(format!("Seite {}: Bildgröße passt nicht", index + 1)));
        }
        let mut px_rects = Vec::new();
        for r in &rects {
            if let Some(p) = geom.to_pixels(r, size, 1) {
                img.fill_black(p);
                px_rects.push(p);
            }
        }
        let words = match ocr.as_deref_mut() {
            Some(o) => o.recognize(&img).map_err(|e| RedactError::Render(format!("OCR Seite {}: {e}", index + 1)))?,
            None => Vec::new(),
        };
        let words = filter_ocr_words(words, &px_rects, &job.terms);
        let id = add_image_page(&mut copier.dst, &img, (w_pt, h_pt), &words);
        kids.push(id);
        new_page_of.insert(index, id);
        report.rasterized.push(index);
    }
    report.flattened_fields = copier.notes.flattened_fields;
    report.fields_without_appearance = copier.notes.fields_without_appearance;
    if copier.notes.skipped_signature_fields > 0 {
        report.removed.signatures = true;
    }
    let mut dst = copier.dst;

    // Seitenbaum.
    for k in &kids {
        if let Ok(Object::Dictionary(d)) = dst.get_object_mut(*k) {
            d.set("Parent", Object::Reference(pages_id));
        }
    }
    let mut pd = Dictionary::new();
    pd.set("Type", Object::Name(b"Pages".to_vec()));
    pd.set("Count", Object::Integer(kids.len() as i64));
    pd.set("Kids", Object::Array(kids.iter().map(|k| Object::Reference(*k)).collect()));
    dst.objects.insert(pages_id, Object::Dictionary(pd));

    // Lesezeichen nach Prüfliste.
    let marks = bookmarks(&src, &job.terms);
    let kept: Vec<&Bookmark> = marks.iter().enumerate().filter(|(i, _)| job.keep_bookmarks.get(*i).copied().unwrap_or(false)).map(|(_, b)| b).collect();
    report.removed.bookmarks_dropped = marks.len() - kept.len();
    let outlines = build_outlines(&mut dst, &kept, &new_page_of);

    let mut cat = Dictionary::new();
    cat.set("Type", Object::Name(b"Catalog".to_vec()));
    cat.set("Pages", Object::Reference(pages_id));
    if let Some(o) = outlines {
        cat.set("Outlines", Object::Reference(o));
        cat.set("PageMode", Object::Name(b"UseOutlines".to_vec()));
    }
    let cat_id = dst.add_object(Object::Dictionary(cat));
    dst.trailer = Dictionary::new();
    dst.trailer.set("Root", Object::Reference(cat_id));
    let file_id = random_id();
    dst.trailer.set(
        "ID",
        Object::Array(vec![
            Object::String(file_id.to_vec(), StringFormat::Hexadecimal),
            Object::String(file_id.to_vec(), StringFormat::Hexadecimal),
        ]),
    );
    dst.prune_objects();
    let mut out = Vec::new();
    dst.save_to(&mut out).map_err(|e| RedactError::Write(e.to_string()))?;

    let v = verify::verify(&out, &job.terms, &report.rasterized);
    if !v.ok() {
        return Err(RedactError::Verify(v.errors));
    }
    report.warnings = v.warnings;
    report.notes = v.notes;
    Ok((out, report))
}

fn random_id() -> [u8; 16] {
    let mut b = [0u8; 16];
    if getrandom::fill(&mut b).is_err() {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        b = t.to_le_bytes();
    }
    b
}

/// OCR-Wörter für die Textebene: keine Wörter, die eine Schwärzungsfläche berühren oder einen geschwärzten Begriff
/// enthalten.
fn filter_ocr_words(words: Vec<OcrWord>, px_rects: &[(u32, u32, u32, u32)], terms: &[String]) -> Vec<OcrWord> {
    let terms: Vec<String> = text::prepare_terms(terms).into_iter().map(|(_, n)| n).collect();
    words
        .into_iter()
        .filter(|w| {
            let r = Rect::new(w.x0, w.y0, w.x1, w.y1);
            !r.is_empty()
                && r.is_finite()
                && !w.text.trim().is_empty()
                && !px_rects.iter().any(|&(a, b, c, d)| r.intersects(&Rect::new(a as f32, b as f32, c as f32, d as f32)))
                && {
                    let n = norm(&w.text);
                    !terms.iter().any(|t| n.contains(t.as_str()) || (n.chars().count() >= 3 && t.contains(n.as_str())))
                }
        })
        .collect()
}

/// Legt eine reine Bildseite an (MediaBox = angezeigte Größe in Punkt, keine Drehung), optional mit unsichtbarer
/// Textebene (Helvetica, Darstellungsmodus 3).
fn add_image_page(dst: &mut Document, img: &Bitmap, (w_pt, h_pt): (f32, f32), words: &[OcrWord]) -> ObjectId {
    let gray = img.rgb.chunks_exact(3).all(|p| p[0] == p[1] && p[1] == p[2]);
    let (cs, samples): (&[u8], Vec<u8>) = if gray {
        (b"DeviceGray", img.rgb.chunks_exact(3).map(|p| p[0]).collect())
    } else {
        (b"DeviceRGB", img.rgb.clone())
    };
    let data = miniz_oxide::deflate::compress_to_vec_zlib(&samples, 6);
    let mut idict = Dictionary::new();
    idict.set("Type", Object::Name(b"XObject".to_vec()));
    idict.set("Subtype", Object::Name(b"Image".to_vec()));
    idict.set("Width", Object::Integer(img.width as i64));
    idict.set("Height", Object::Integer(img.height as i64));
    idict.set("ColorSpace", Object::Name(cs.to_vec()));
    idict.set("BitsPerComponent", Object::Integer(8));
    idict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
    let im = dst.add_object(Stream::new(idict, data).with_compression(false));

    let mut content = format!("q\n{w_pt:.4} 0 0 {h_pt:.4} 0 0 cm\n/Im0 Do\nQ\n");
    let mut res = Dictionary::new();
    let mut xo = Dictionary::new();
    xo.set("Im0", Object::Reference(im));
    res.set("XObject", Object::Dictionary(xo));
    if !words.is_empty() {
        let mut font = Dictionary::new();
        font.set("Type", Object::Name(b"Font".to_vec()));
        font.set("Subtype", Object::Name(b"Type1".to_vec()));
        font.set("BaseFont", Object::Name(b"Helvetica".to_vec()));
        font.set("Encoding", Object::Name(b"WinAnsiEncoding".to_vec()));
        let f = dst.add_object(Object::Dictionary(font));
        let mut fd = Dictionary::new();
        fd.set("F1", Object::Reference(f));
        res.set("Font", Object::Dictionary(fd));
        content.push_str("BT\n3 Tr\n");
        let (sx, sy) = (w_pt / img.width as f32, h_pt / img.height as f32);
        for w in words {
            let enc = win_ansi(&w.text);
            if enc.is_empty() {
                continue;
            }
            let size = ((w.y1 - w.y0) * sy).max(1.0);
            let width = (w.x1 - w.x0) * sx;
            // Helvetica ≈ 0,5 em je Zeichen; horizontal auf die Wortbreite strecken.
            let natural = 0.5 * size * enc.len() as f32;
            let tz = if natural > 0.0 { (100.0 * width / natural).clamp(10.0, 1000.0) } else { 100.0 };
            let (x, y) = (w.x0 * sx, h_pt - w.y1 * sy);
            content.push_str(&format!("/F1 {size:.2} Tf {tz:.1} Tz 1 0 0 1 {x:.2} {y:.2} Tm {} Tj\n", pdf_literal(&enc)));
        }
        content.push_str("ET\n");
    }
    let mut cs_stream = Stream::new(Dictionary::new(), content.into_bytes());
    let _ = cs_stream.compress();
    let c = dst.add_object(cs_stream);
    let mut page = Dictionary::new();
    page.set("Type", Object::Name(b"Page".to_vec()));
    page.set("MediaBox", Rect::new(0.0, 0.0, w_pt, h_pt).to_pdf());
    page.set("Resources", Object::Dictionary(res));
    page.set("Contents", Object::Reference(c));
    dst.add_object(Object::Dictionary(page))
}

/// Text → WinAnsi-Bytes (Zeichen außerhalb werden ausgelassen).
fn win_ansi(s: &str) -> Vec<u8> {
    s.chars()
        .filter_map(|c| match c as u32 {
            0x20..=0x7E | 0xA0..=0xFF => Some(c as u32 as u8),
            0x20AC => Some(0x80),
            0x201E => Some(0x84),
            0x2026 => Some(0x85),
            0x2013 => Some(0x96),
            0x2014 => Some(0x97),
            0x201C => Some(0x93),
            0x201D => Some(0x94),
            0x2018 => Some(0x91),
            0x2019 => Some(0x92),
            _ => None,
        })
        .collect()
}

/// Baut die Gliederung aus den behaltenen Lesezeichen (Ebenen bleiben, fehlende Eltern werden übersprungen).
fn build_outlines(dst: &mut Document, kept: &[&Bookmark], page_of: &BTreeMap<u32, ObjectId>) -> Option<ObjectId> {
    if kept.is_empty() {
        return None;
    }
    let root = dst.new_object_id();
    let ids: Vec<ObjectId> = kept.iter().map(|_| dst.new_object_id()).collect();
    // Eltern bestimmen: nächstes vorheriges Element mit kleinerer Ebene.
    let mut parent: Vec<Option<usize>> = vec![None; kept.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (i, b) in kept.iter().enumerate() {
        while let Some(&t) = stack.last() {
            if kept[t].level >= b.level {
                stack.pop();
            } else {
                break;
            }
        }
        parent[i] = stack.last().copied();
        stack.push(i);
    }
    let children = |p: Option<usize>| -> Vec<usize> { (0..kept.len()).filter(|i| parent[*i] == p).collect() };
    let mut dicts: Vec<Dictionary> = kept
        .iter()
        .map(|b| {
            let mut d = Dictionary::new();
            d.set("Title", Object::String(encode_pdf_text(&b.title), StringFormat::Literal));
            if let Some(p) = b.page.and_then(|p| page_of.get(&p)) {
                d.set("Dest", Object::Array(vec![Object::Reference(*p), Object::Name(b"Fit".to_vec())]));
            }
            d
        })
        .collect();
    let link = |dicts: &mut Vec<Dictionary>, kids: &[usize], parent_id: ObjectId| -> (ObjectId, ObjectId) {
        for (j, &k) in kids.iter().enumerate() {
            dicts[k].set("Parent", Object::Reference(parent_id));
            if j > 0 {
                dicts[k].set("Prev", Object::Reference(ids[kids[j - 1]]));
            }
            if j + 1 < kids.len() {
                dicts[k].set("Next", Object::Reference(ids[kids[j + 1]]));
            }
        }
        (ids[kids[0]], ids[*kids.last().unwrap()])
    };
    let top = children(None);
    let (f, l) = link(&mut dicts, &top, root);
    for i in 0..kept.len() {
        let kids = children(Some(i));
        if !kids.is_empty() {
            let (cf, cl) = link(&mut dicts, &kids, ids[i]);
            dicts[i].set("First", Object::Reference(cf));
            dicts[i].set("Last", Object::Reference(cl));
            dicts[i].set("Count", Object::Integer(-(kids.len() as i64)));
        }
    }
    for (i, d) in dicts.into_iter().enumerate() {
        dst.objects.insert(ids[i], Object::Dictionary(d));
    }
    let mut r = Dictionary::new();
    r.set("Type", Object::Name(b"Outlines".to_vec()));
    r.set("First", Object::Reference(f));
    r.set("Last", Object::Reference(l));
    r.set("Count", Object::Integer(top.len() as i64));
    dst.objects.insert(root, Object::Dictionary(r));
    Some(root)
}

/// PDF-Literalstring `( … )` mit Escapes; alles außerhalb von druckbarem ASCII als Oktal.
fn pdf_literal(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() + 2);
    s.push('(');
    for &c in b {
        match c {
            b'(' | b')' | b'\\' => {
                s.push('\\');
                s.push(c as char);
            }
            0x20..=0x7e => s.push(c as char),
            _ => s.push_str(&format!("\\{c:03o}")),
        }
    }
    s.push(')');
    s
}
