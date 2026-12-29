//! Selbstprüfung einer geschwärzten Datei: Aufbau (nie inkrementell, keine Metadaten/Anmerkungen/Formulare/Anhänge/
//! JavaScript/Struktur/Ebenen) und Suche nach Resten der geschwärzten Begriffe – in der Rohdatei, in jedem
//! dekodierten Strom, in allen Textstrings, in den Textoperatoren der Inhaltsströme und im extrahierten Seitentext.
//!
//! Funde auf Seiten, die als Text/Vektor übernommen wurden, und in behaltenen Lesezeichen sind **Warnungen** (der
//! Begriff steht dort sichtbar und wurde nicht markiert). Jeder andere Fund oder Aufbaufehler ist ein **Fehler** –
//! dann darf die Datei nicht gespeichert werden.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use lopdf::content::Content;
use lopdf::{Document, Object, ObjectId};

use super::copy::plain;
use super::text::{contains_ci, decode_pdf_string, norm, prepare_terms, raw_variants};

/// Wo ein Begriff gefunden wurde.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// Auf einer als Text übernommenen Seite (0-basiert).
    Page(u32),
    /// In einem behaltenen Lesezeichen.
    Bookmark,
}

/// Fund eines Begriffs, der den Nutzer warnt (Speichern bleibt erlaubt).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermHit {
    pub term: String,
    pub place: Place,
}

#[derive(Clone, Debug, Default)]
pub struct VerifyReport {
    /// Aufbaufehler oder Funde an Stellen, an denen nichts stehen darf → nicht speichern.
    pub errors: Vec<String>,
    /// Funde auf übernommenen Seiten oder in behaltenen Lesezeichen.
    pub warnings: Vec<TermHit>,
    /// Hinweise zur Prüfung selbst (z. B. Seitentext nicht extrahierbar → Warnungen evtl. unvollständig).
    pub notes: Vec<String>,
}

impl VerifyReport {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Schlüssel, die in einer geschwärzten Datei nirgends vorkommen dürfen.
const FORBIDDEN_KEYS: &[&[u8]] = &[
    b"Metadata",
    b"JavaScript",
    b"JS",
    b"EmbeddedFiles",
    b"EmbeddedFile",
    b"EF",
    b"AcroForm",
    b"Annots",
    b"OCProperties",
    b"OC",
    b"StructTreeRoot",
    b"StructParents",
    b"StructParent",
    b"MarkInfo",
    b"OpenAction",
    b"AA",
    b"PieceInfo",
    b"Thumb",
    b"ActualText",
    b"Alt",
    b"Names",
    b"Dests",
    b"PageLabels",
    b"URI",
    b"Launch",
    b"Encrypt",
    b"XFA",
    b"SigFlags",
    b"Perms",
    b"Collection",
    b"AF",
    b"DSS",
];

const FORBIDDEN_TYPES: &[&[u8]] = &[
    b"EmbeddedFile",
    b"Filespec",
    b"Annot",
    b"OCG",
    b"OCMD",
    b"StructTreeRoot",
    b"StructElem",
    b"Metadata",
    b"Sig",
    b"DocTimeStamp",
    b"Action",
];

const CATALOG_KEYS: &[&[u8]] = &[b"Type", b"Pages", b"Outlines", b"PageMode"];
const PAGE_KEYS: &[&[u8]] = &[
    b"Type", b"Parent", b"MediaBox", b"CropBox", b"Rotate", b"Resources", b"Contents", b"UserUnit", b"Group",
];

/// Prüft eine geschwärzte Datei. `raster_pages`: Seiten (0-basiert), die als Bild neu erzeugt wurden – dort darf kein
/// Begriff stehen (auch nicht in einer OCR-Textebene).
pub fn verify(bytes: &[u8], terms: &[String], raster_pages: &[u32]) -> VerifyReport {
    let mut rep = VerifyReport::default();
    let terms = prepare_terms(terms);

    // 1. Nie inkrementell: genau ein Dateiende, eine Querverweis-Position.
    let eofs = count(bytes, b"%%EOF");
    let sx = count(bytes, b"startxref");
    if eofs != 1 || sx != 1 {
        rep.errors.push(format!("Datei hat {eofs} Dateienden / {sx} Querverweis-Positionen (inkrementelle Stände?)"));
    }
    let doc = match Document::load_mem(bytes) {
        Ok(d) => d,
        Err(e) => {
            rep.errors.push(format!("Ergebnis nicht lesbar: {e}"));
            return rep;
        }
    };
    for k in [&b"Prev"[..], b"Info", b"Encrypt", b"XRefStm"] {
        if doc.trailer.has(k) {
            rep.errors.push(format!("Trailer enthält /{}", String::from_utf8_lossy(k)));
        }
    }

    // 2. Aufbau: Katalog, Seiten, verbotene Schlüssel und Typen überall.
    if let Ok(cat) = doc.catalog() {
        for (k, _) in cat.iter() {
            if !CATALOG_KEYS.contains(&k.as_slice()) {
                rep.errors.push(format!("Katalog enthält /{}", String::from_utf8_lossy(k)));
            }
        }
    } else {
        rep.errors.push("Katalog fehlt".into());
    }
    let pages = doc.get_pages();
    for (n, pid) in &pages {
        if let Ok(pd) = doc.get_dictionary(*pid) {
            for (k, _) in pd.iter() {
                if !PAGE_KEYS.contains(&k.as_slice()) {
                    rep.errors.push(format!("Seite {n} enthält /{}", String::from_utf8_lossy(k)));
                }
            }
        }
    }
    for (id, obj) in &doc.objects {
        check_keys(obj, *id, &mut rep.errors, 0);
    }

    if terms.is_empty() {
        return rep;
    }
    let raster: HashSet<u32> = raster_pages.iter().copied().collect();

    // 3. Wem gehört welches Objekt? (Seite → alles, was von ihr aus erreichbar ist, ohne /Parent.)
    let mut owners: BTreeMap<ObjectId, BTreeSet<u32>> = BTreeMap::new();
    for (n, pid) in &pages {
        let mut seen = HashSet::new();
        reach(&doc, &Object::Reference(*pid), &mut seen, 0);
        for id in seen {
            owners.entry(id).or_default().insert(n - 1);
        }
    }
    let outline_ids: HashSet<ObjectId> = doc
        .catalog()
        .ok()
        .and_then(|c| c.get(b"Outlines").ok())
        .map(|o| {
            let mut s = HashSet::new();
            reach(&doc, o, &mut s, 0);
            s
        })
        .unwrap_or_default();
    let content_ids: HashSet<ObjectId> = pages
        .values()
        .flat_map(|p| doc.get_page_contents(*p))
        .chain(doc.objects.iter().filter_map(|(id, o)| {
            let s = o.as_stream().ok()?;
            (s.dict.get(b"Subtype").and_then(|x| x.as_name()).ok() == Some(b"Form")).then_some(*id)
        }))
        .collect();

    let classify = |rep: &mut VerifyReport, term: &str, id: Option<ObjectId>, what: &str| {
        let pages_of = id.and_then(|i| owners.get(&i));
        let in_outline = id.map(|i| outline_ids.contains(&i)).unwrap_or(false);
        match pages_of {
            Some(ps) if !ps.is_empty() && ps.iter().all(|p| !raster.contains(p)) => {
                for p in ps {
                    push_warn(rep, term, Place::Page(*p));
                }
            }
            None if in_outline => push_warn(rep, term, Place::Bookmark),
            _ => rep.errors.push(format!(
                "„{term}“ gefunden in {what}{}",
                id.map(|i| format!(" (Objekt {} {})", i.0, i.1)).unwrap_or_default()
            )),
        }
    };

    // 4. Jedes Objekt: Textstrings, Ströme (dekodiert), Textoperatoren.
    for (id, obj) in &doc.objects {
        let mut strings = Vec::new();
        collect_strings(obj, &mut strings, 0);
        let joined: String = strings.iter().map(|s| decode_pdf_string(s)).collect::<Vec<_>>().join(" ");
        let joined_n = norm(&joined);
        let mut found: Vec<&str> = Vec::new();
        for (t, n) in &terms {
            if joined_n.contains(n.as_str()) || strings.iter().any(|s| raw_variants(t).iter().any(|v| contains_ci(s, v))) {
                found.push(t);
            }
        }
        if let Object::Stream(s) = obj {
            let is_image = s.dict.get(b"Subtype").and_then(|x| x.as_name()).ok() == Some(b"Image");
            if is_image {
                // Bildpunkte enthalten keinen Text; JPEG-Metadaten dürfen nicht mehr da sein.
                if s.dict.get(b"Filter").and_then(|f| f.as_name()).ok() == Some(b"DCTDecode") && jpeg_has_meta(&s.content) {
                    rep.errors.push(format!("JPEG-Metadaten in Bild (Objekt {} {})", id.0, id.1));
                }
            } else {
                match plain(s) {
                    Ok(data) => {
                        let text_ops = if content_ids.contains(id) { content_text(&data) } else { String::new() };
                        let text_n = norm(&text_ops);
                        for (t, n) in &terms {
                            let raw_hit = raw_variants(t).iter().any(|v| contains_ci(&data, v));
                            if (raw_hit || (!n.is_empty() && text_n.contains(n.as_str()))) && !found.contains(&t.as_str()) {
                                found.push(t);
                            }
                        }
                    }
                    Err(e) => {
                        // Selbst geschriebene Ströme sind Flate; fremde (Schriften) können andere Filter haben.
                        for (t, _) in &terms {
                            if raw_variants(t).iter().any(|v| contains_ci(&s.content, v)) && !found.contains(&t.as_str()) {
                                found.push(t);
                            }
                        }
                        let font_like = s.dict.has(b"Length1") || s.dict.has(b"Length2") || s.dict.get(b"Subtype").is_ok();
                        if !font_like {
                            rep.errors.push(format!("Strom nicht prüfbar (Objekt {} {}): {e}", id.0, id.1));
                        }
                    }
                }
            }
        }
        for t in found {
            classify(&mut rep, t, Some(*id), "der Datei");
        }
    }

    // 5. Extrahierter Seitentext (Schriftkodierungen, ToUnicode) – fängt, was roh nicht zu sehen ist.
    if let Some(texts) = page_texts(bytes) {
        for (i, txt) in texts.iter().enumerate() {
            let tn = norm(txt);
            for (t, n) in &terms {
                if tn.contains(n.as_str()) {
                    if raster.contains(&(i as u32)) {
                        rep.errors.push(format!("„{t}“ im Text der geschwärzten Seite {}", i + 1));
                    } else {
                        push_warn(&mut rep, t, Place::Page(i as u32));
                    }
                }
            }
        }
    } else {
        // Gerasterte Seiten bestehen nur aus selbst geschriebenen Strömen (oben roh geprüft); unsicher ist dann nur die
        // Vollständigkeit der Warnungen für übernommene Seiten.
        rep.notes.push("Seitentext nicht extrahierbar – Warnungen für übernommene Seiten evtl. unvollständig".into());
    }
    // 6. Gesamte Rohdatei (falls ein Begriff außerhalb aller Objekte steht, z. B. in Kommentaren).
    for (t, _) in &terms {
        if raw_variants(t).iter().any(|v| contains_ci(bytes, v))
            && !rep.warnings.iter().any(|w| w.term == *t)
            && !rep.errors.iter().any(|e| e.contains(&format!("„{t}“")))
        {
            rep.errors.push(format!("„{t}“ steht roh in der Datei"));
        }
    }
    rep
}

fn push_warn(rep: &mut VerifyReport, term: &str, place: Place) {
    let h = TermHit { term: term.to_string(), place };
    if !rep.warnings.contains(&h) {
        rep.warnings.push(h);
    }
}

fn count(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len()).filter(|w| *w == needle).count()
}

fn check_keys(o: &Object, id: ObjectId, errors: &mut Vec<String>, depth: usize) {
    if depth > 64 {
        return;
    }
    let dict = match o {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        Object::Array(a) => {
            for x in a {
                check_keys(x, id, errors, depth + 1);
            }
            None
        }
        _ => None,
    };
    let Some(d) = dict else { return };
    for (k, v) in d.iter() {
        if FORBIDDEN_KEYS.contains(&k.as_slice()) {
            errors.push(format!("/{} in Objekt {} {}", String::from_utf8_lossy(k), id.0, id.1));
        }
        if (k.as_slice() == b"Type" || k.as_slice() == b"S")
            && let Ok(n) = v.as_name()
            && (FORBIDDEN_TYPES.contains(&n) || matches!(n, b"JavaScript" | b"Launch" | b"URI" | b"SubmitForm" | b"ImportData" | b"GoToR" | b"GoToE"))
        {
            errors.push(format!("Typ /{} in Objekt {} {}", String::from_utf8_lossy(n), id.0, id.1));
        }
        if k.as_slice() == b"Subtype" && v.as_name().ok() == Some(b"XML") {
            errors.push(format!("XML-Strom in Objekt {} {}", id.0, id.1));
        }
        check_keys(v, id, errors, depth + 1);
    }
}

fn reach(doc: &Document, o: &Object, seen: &mut HashSet<ObjectId>, depth: usize) {
    if depth > 200 {
        return;
    }
    match o {
        Object::Reference(id) => {
            if seen.insert(*id)
                && let Ok(t) = doc.get_object(*id)
            {
                reach(doc, t, seen, depth + 1);
            }
        }
        Object::Array(a) => a.iter().for_each(|x| reach(doc, x, seen, depth + 1)),
        Object::Dictionary(d) => d.iter().filter(|(k, _)| k.as_slice() != b"Parent").for_each(|(_, v)| reach(doc, v, seen, depth + 1)),
        Object::Stream(s) => s.dict.iter().filter(|(k, _)| k.as_slice() != b"Parent").for_each(|(_, v)| reach(doc, v, seen, depth + 1)),
        _ => {}
    }
}

fn collect_strings<'a>(o: &'a Object, out: &mut Vec<&'a [u8]>, depth: usize) {
    if depth > 64 {
        return;
    }
    match o {
        Object::String(s, _) => out.push(s),
        Object::Name(n) => out.push(n),
        Object::Array(a) => a.iter().for_each(|x| collect_strings(x, out, depth + 1)),
        Object::Dictionary(d) => d.iter().for_each(|(_, v)| collect_strings(v, out, depth + 1)),
        Object::Stream(s) => s.dict.iter().for_each(|(_, v)| collect_strings(v, out, depth + 1)),
        _ => {}
    }
}

/// Text aus den Textoperatoren eines Inhaltsstroms (Strings von Tj/TJ/'/" je Textblock aneinandergehängt).
fn content_text(data: &[u8]) -> String {
    let Ok(c) = Content::decode(data) else { return String::from_utf8_lossy(data).into_owned() };
    let mut s = String::new();
    for op in c.operations {
        match op.operator.as_str() {
            "Tj" | "'" | "\"" | "TJ" => {
                for o in &op.operands {
                    match o {
                        Object::String(b, _) => s.push_str(&decode_pdf_string(b)),
                        Object::Array(a) => {
                            for x in a {
                                if let Object::String(b, _) = x {
                                    s.push_str(&decode_pdf_string(b));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "ET" => s.push(' '),
            _ => {}
        }
    }
    s
}

/// Seitentext über `pdf-extract` (beachtet Schriftkodierungen und ToUnicode). `None`, wenn das nicht gelingt.
fn page_texts(bytes: &[u8]) -> Option<Vec<String>> {
    let b = bytes.to_vec();
    std::panic::catch_unwind(move || pdf_extract::extract_text_from_mem_by_pages(&b).ok()).ok().flatten()
}

/// Hat ein JPEG noch Metadaten-Segmente (vor dem ersten Scan)?
fn jpeg_has_meta(data: &[u8]) -> bool {
    match super::copy::strip_jpeg_metadata(data) {
        Some(s) => s.len() != data.len(),
        None => true,
    }
}
