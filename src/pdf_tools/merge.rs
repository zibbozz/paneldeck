//! PDFs zusammenfügen (#524): mehrere PDFs in der gewählten Reihenfolge zu **einer neuen** PDF.
//!
//! Vorgehen (nur lopdf, im Helferprozess):
//! - Jede Eingabe wird einzeln geladen und geprüft. Passwortgeschützte, nur mit Rechte-Sperre geschützte oder defekte
//!   Dateien ergeben je Datei eine klare Fehlermeldung – dann entsteht **keine** Ausgabe (nie eine halbe Datei).
//! - Die Objekte jeder Datei bekommen neue Nummern in einem gemeinsamen Nummernraum (Verweise ins Leere werden `null`);
//!   geerbte Seitenattribute (`Resources`, `MediaBox`, `CropBox`, `Rotate`) werden vorher an die Seiten geschrieben,
//!   weil der neue Seitenbaum flach ist.
//! - Lesezeichen: auf Wunsch eines je Datei (Dateiname, Sprung zur ersten Seite), die vorhandenen Lesezeichen der Datei
//!   darunter; sonst die vorhandenen hintereinander. Benannte Sprungziele (in Lesezeichen und Links) werden je Datei in
//!   feste Ziele aufgelöst, damit gleiche Namen aus verschiedenen Dateien nicht falsch springen.
//! - Formularfelder: gleiche vollständige Namen würden in einem PDF dasselbe Feld meinen (Werte gekoppelt). Ein Feld
//!   der obersten Ebene, dessen Name schon in einer früheren Datei vorkommt, wird darum umbenannt (`name_2`, …).
//! - Nicht übernommen: Tags (Strukturbaum), Dateianhänge, Seitenbeschriftungen, die Ebenen-Liste, Dokument-Skripte und
//!   Startaktionen, XMP-Metadaten. Der Bericht nennt, was davon in den Eingaben vorkam.
//! - Digitale Signaturen gelten im Ergebnis nicht mehr (die Originale bleiben unverändert) – Hinweis im Bericht.

use super::{load_pdf, set_info, text_string, tr, Protection, ToolError, MAX_PAGES};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, StringFormat};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Höchstens so viele Dateien je Auftrag.
pub const MAX_FILES: usize = 500;
/// Grenzen beim Durchlaufen fremder Strukturen (Lesezeichen, Namensbäume, Formularfelder).
const MAX_ITEMS: usize = 200_000;
const MAX_DEPTH: usize = 64;

/// Optionen.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct MergeOpts {
    /// Ein Lesezeichen je Datei (Dateiname → erste Seite), die vorhandenen Lesezeichen der Datei darunter.
    #[serde(default = "yes")]
    pub bookmarks: bool,
}

fn yes() -> bool {
    true
}

impl Default for MergeOpts {
    fn default() -> Self {
        MergeOpts { bookmarks: true }
    }
}

/// Ergebnis.
#[derive(Debug)]
pub struct Merged {
    pub bytes: Vec<u8>,
    pub pages: usize,
    pub notes: Vec<String>,
}

/// Fehler: einzelne Dateien (Index, Grund) oder der ganze Auftrag. In beiden Fällen entsteht keine Ausgabe.
#[derive(Debug)]
pub enum MergeError {
    Files(Vec<(usize, String)>),
    Other(ToolError),
}

impl From<ToolError> for MergeError {
    fn from(e: ToolError) -> Self {
        MergeError::Other(e)
    }
}

/// Eine geladene Eingabe, schon im gemeinsamen Nummernraum.
struct Part {
    name: String,
    objects: BTreeMap<ObjectId, Object>,
    pages: Vec<ObjectId>,
    catalog: Dictionary,
    signed: bool,
    /// Benannte Sprungziele der Datei (Name bzw. Text → festes Ziel).
    dests: HashMap<Vec<u8>, Object>,
}

/// `count` Dateien zusammenfügen; `next(i)` liefert Anzeigename (für das Lesezeichen) und Inhalt der i-ten Datei. Jede
/// Datei wird nur einmal gelesen und gleich verarbeitet (der Rohinhalt wird danach verworfen).
pub fn merge(count: usize, next: &mut dyn FnMut(usize) -> super::Result<(String, Vec<u8>)>, opts: &MergeOpts) -> Result<Merged, MergeError> {
    if count < 2 {
        return Err(ToolError(tr("Zum Zusammenfügen mindestens zwei PDFs wählen", "Select at least two PDFs to merge")).into());
    }
    if count > MAX_FILES {
        return Err(ToolError(format!("{} ({MAX_FILES})", tr("Zu viele Dateien", "Too many files"))).into());
    }
    let mut failed = Vec::new();
    let mut parts = Vec::new();
    // 1 = neuer Seitenbaum
    let mut next_id: u32 = 2;
    let mut total_pages = 0usize;
    let mut version = String::from("1.4");
    for i in 0..count {
        let loaded = next(i).and_then(|(name, bytes)| open(&bytes).map(|d| (name, d)));
        match loaded {
            Ok((name, doc)) => {
                if !failed.is_empty() {
                    // Es wird ohnehin nichts geschrieben – nur noch die übrigen Dateien prüfen.
                    continue;
                }
                total_pages += doc.get_pages().len();
                if total_pages > MAX_PAGES {
                    return Err(ToolError(format!("{} ({MAX_PAGES})", tr("Zusammen zu viele Seiten", "Too many pages in total"))).into());
                }
                if doc.version > version {
                    version = doc.version.clone();
                }
                parts.push(into_part(name, doc, &mut next_id)?);
            }
            Err(e) => {
                failed.push((i, e.0));
                parts.clear();
            }
        }
    }
    if !failed.is_empty() {
        return Err(MergeError::Files(failed));
    }
    Ok(build(parts, opts, next_id, version)?)
}

/// Eine Eingabe laden: nur ungeschützte PDFs (eine Rechte-Sperre würde sonst stillschweigend wegfallen).
fn open(bytes: &[u8]) -> super::Result<Document> {
    match load_pdf(bytes, None) {
        Ok(l) if l.protection == Protection::None => Ok(l.doc),
        Ok(_) => super::err(
            "Das PDF ist geschützt (Rechte-Sperre) – erst mit „Entsperren“ und dem Besitzer-Passwort entsperren",
            "The PDF is protected (permissions) – unlock it first with “Unlock” and the owner password",
        ),
        Err(e) => {
            let encrypted = match Document::load_mem(bytes) {
                Ok(d) => d.is_encrypted() || d.was_encrypted(),
                Err(lopdf::Error::InvalidPassword) => true,
                Err(_) => false,
            };
            if encrypted {
                super::err("Das PDF ist mit einem Passwort geschützt – erst mit „Entsperren“ entsperren", "The PDF is password-protected – unlock it first with “Unlock”")
            } else {
                Err(e)
            }
        }
    }
}

/// Objekt hinter Verweisen (höchstens ein paar Stufen).
fn deref<'a>(objects: &'a BTreeMap<ObjectId, Object>, mut o: &'a Object) -> Option<&'a Object> {
    for _ in 0..8 {
        match o {
            Object::Reference(id) => o = objects.get(id)?,
            _ => return Some(o),
        }
    }
    None
}

fn dict_at<'a>(objects: &'a BTreeMap<ObjectId, Object>, d: &'a Dictionary, key: &[u8]) -> Option<&'a Dictionary> {
    d.get(key).ok().and_then(|o| deref(objects, o)).and_then(|o| o.as_dict().ok())
}

/// Verweise auf neue Nummern umschreiben; unbekannte Ziele (und zu tief verschachteltes) werden `null`.
fn remap(o: &mut Object, map: &HashMap<ObjectId, ObjectId>, depth: usize) {
    if depth > 256 {
        *o = Object::Null;
        return;
    }
    match o {
        Object::Reference(id) => {
            *o = match map.get(id) {
                Some(n) => Object::Reference(*n),
                None => Object::Null,
            }
        }
        Object::Array(a) => a.iter_mut().for_each(|x| remap(x, map, depth + 1)),
        Object::Dictionary(d) => d.iter_mut().for_each(|(_, v)| remap(v, map, depth + 1)),
        Object::Stream(s) => s.dict.iter_mut().for_each(|(_, v)| remap(v, map, depth + 1)),
        _ => {}
    }
}

/// Geerbte Seitenattribute an die Seite selbst schreiben (der neue Seitenbaum ist flach).
fn inherit_page_attrs(doc: &mut Document, pages: &[ObjectId]) {
    const KEYS: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];
    for &p in pages {
        let mut add: Vec<(&[u8], Object)> = Vec::new();
        let Ok(page) = doc.get_dictionary(p) else { continue };
        for key in KEYS {
            if page.has(key) {
                continue;
            }
            let mut parent = page.get(b"Parent").and_then(Object::as_reference).ok();
            for _ in 0..MAX_DEPTH {
                let Some(pid) = parent else { break };
                let Ok(pd) = doc.get_dictionary(pid) else { break };
                if let Ok(v) = pd.get(key) {
                    add.push((key, v.clone()));
                    break;
                }
                parent = pd.get(b"Parent").and_then(Object::as_reference).ok();
            }
        }
        if !page.has(b"MediaBox") && !add.iter().any(|(k, _)| *k == b"MediaBox") {
            // Pflichtfeld; fehlt es ganz, nimmt jeder Reader Letter an.
            add.push((&b"MediaBox"[..], Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()])));
        }
        if let Ok(d) = doc.get_dictionary_mut(p) {
            for (k, v) in add {
                d.set(k.to_vec(), v);
            }
        }
    }
}

/// Trägt die Datei eine digitale Signatur?
fn is_signed(doc: &Document) -> bool {
    doc.objects.values().any(|o| {
        let Ok(d) = o.as_dict() else { return false };
        let name = |k: &[u8]| d.get(k).and_then(Object::as_name).ok();
        matches!(name(b"Type"), Some(b"Sig") | Some(b"DocTimeStamp")) || (name(b"FT") == Some(&b"Sig"[..]) && d.has(b"V"))
    })
}

fn into_part(name: String, mut doc: Document, next_id: &mut u32) -> super::Result<Part> {
    let pages: Vec<ObjectId> = doc.page_iter().collect();
    inherit_page_attrs(&mut doc, &pages);
    let signed = is_signed(&doc);
    let mut map = HashMap::with_capacity(doc.objects.len());
    for id in doc.objects.keys() {
        map.insert(*id, (*next_id, 0));
        *next_id = next_id.checked_add(1).ok_or_else(|| ToolError(tr("Zu viele PDF-Objekte", "Too many PDF objects")))?;
    }
    let mut objects = BTreeMap::new();
    for (id, mut o) in std::mem::take(&mut doc.objects) {
        remap(&mut o, &map, 0);
        objects.insert(map[&id], o);
    }
    let catalog = doc.trailer.get(b"Root").and_then(Object::as_reference).ok().and_then(|c| map.get(&c)).and_then(|c| objects.get(c)).and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
    let pages = pages.iter().filter_map(|p| map.get(p).copied()).collect();
    let dests = named_dests(&objects, &catalog);
    Ok(Part { name, objects, pages, catalog, signed, dests })
}

/// Benannte Ziele einer Datei: `/Dests` im Katalog (PDF 1.1) und der Namensbaum `/Names /Dests`.
fn named_dests(objects: &BTreeMap<ObjectId, Object>, catalog: &Dictionary) -> HashMap<Vec<u8>, Object> {
    let mut out = HashMap::new();
    if let Some(d) = dict_at(objects, catalog, b"Dests") {
        for (k, v) in d.iter().take(MAX_ITEMS) {
            if let Some(dest) = explicit_dest(objects, v) {
                out.entry(k.clone()).or_insert(dest);
            }
        }
    }
    if let Some(root) = dict_at(objects, catalog, b"Names").and_then(|n| dict_at(objects, n, b"Dests")) {
        let mut seen = HashSet::new();
        name_tree(objects, root, 0, &mut seen, &mut out);
    }
    out
}

fn name_tree(objects: &BTreeMap<ObjectId, Object>, node: &Dictionary, depth: usize, seen: &mut HashSet<ObjectId>, out: &mut HashMap<Vec<u8>, Object>) {
    if depth > MAX_DEPTH || out.len() >= MAX_ITEMS {
        return;
    }
    if let Some(names) = node.get(b"Names").ok().and_then(|o| deref(objects, o)).and_then(|o| o.as_array().ok()) {
        for pair in names.chunks(2) {
            if let [k, v] = pair
                && let Ok(k) = k.as_str()
                && let Some(dest) = explicit_dest(objects, v)
            {
                out.entry(k.to_vec()).or_insert(dest);
            }
        }
    }
    if let Some(kids) = node.get(b"Kids").ok().and_then(|o| deref(objects, o)).and_then(|o| o.as_array().ok()) {
        for k in kids {
            if let Ok(id) = k.as_reference()
                && seen.insert(id)
                && let Some(Ok(d)) = objects.get(&id).map(Object::as_dict)
            {
                name_tree(objects, d, depth + 1, seen, out);
            }
        }
    }
}

/// Wert eines benannten Ziels → festes Ziel (Feld): direkt ein Feld oder ein Wörterbuch mit `/D`.
fn explicit_dest(objects: &BTreeMap<ObjectId, Object>, v: &Object) -> Option<Object> {
    match deref(objects, v)? {
        a @ Object::Array(_) => Some(a.clone()),
        Object::Dictionary(d) => match deref(objects, d.get(b"D").ok()?)? {
            a @ Object::Array(_) => Some(a.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Benanntes Ziel in `d` (`/Dest` oder `/A` mit `/S /GoTo`) durch das feste Ziel der eigenen Datei ersetzen. Liefert
/// die Nummer eines Aktions-Objekts, das noch geprüft werden muss.
fn fix_dest(d: &mut Dictionary, dests: &HashMap<Vec<u8>, Object>) -> Option<ObjectId> {
    let lookup = |o: &Object| match o {
        Object::Name(n) | Object::String(n, _) => dests.get(n).cloned(),
        _ => None,
    };
    if let Some(x) = d.get(b"Dest").ok().and_then(lookup) {
        d.set("Dest", x);
    }
    match d.get_mut(b"A") {
        Ok(Object::Dictionary(a)) => {
            if a.get(b"S").and_then(Object::as_name).ok() == Some(&b"GoTo"[..])
                && let Some(x) = a.get(b"D").ok().and_then(lookup)
            {
                a.set("D", x);
            }
            None
        }
        Ok(Object::Reference(id)) => Some(*id),
        _ => None,
    }
}

fn fix_dest_at(objects: &mut BTreeMap<ObjectId, Object>, id: ObjectId, dests: &HashMap<Vec<u8>, Object>) {
    let mut next = Some(id);
    for _ in 0..4 {
        let Some(id) = next else { return };
        let Some(Object::Dictionary(d)) = objects.get_mut(&id) else { return };
        if d.get(b"S").and_then(Object::as_name).ok() == Some(&b"GoTo"[..]) {
            // Aktions-Objekt
            let x = match d.get(b"D") {
                Ok(Object::Name(n)) | Ok(Object::String(n, _)) => dests.get(n).cloned(),
                _ => None,
            };
            if let Some(x) = x {
                d.set("D", x);
            }
            return;
        }
        next = fix_dest(d, dests);
    }
}

/// Oberste Lesezeichen einer Datei (Kette `/First` → `/Next`).
fn outline_top(objects: &BTreeMap<ObjectId, Object>, catalog: &Dictionary) -> Vec<ObjectId> {
    let Some(root) = dict_at(objects, catalog, b"Outlines") else { return Vec::new() };
    chain(objects, root)
}

fn chain(objects: &BTreeMap<ObjectId, Object>, parent: &Dictionary) -> Vec<ObjectId> {
    let mut v = Vec::new();
    let mut seen = HashSet::new();
    let mut cur = parent.get(b"First").and_then(Object::as_reference).ok();
    while let Some(id) = cur {
        if !seen.insert(id) || v.len() >= MAX_ITEMS {
            break;
        }
        let Some(Ok(d)) = objects.get(&id).map(Object::as_dict) else { break };
        v.push(id);
        cur = d.get(b"Next").and_then(Object::as_reference).ok();
    }
    v
}

/// Alle Lesezeichen unterhalb von `top` (Tiefensuche, begrenzt): benannte Ziele auflösen.
fn fix_outline_dests(objects: &mut BTreeMap<ObjectId, Object>, top: &[ObjectId], dests: &HashMap<Vec<u8>, Object>) {
    let mut stack: Vec<(ObjectId, usize)> = top.iter().map(|&i| (i, 0)).collect();
    let mut seen = HashSet::new();
    while let Some((id, depth)) = stack.pop() {
        if !seen.insert(id) || seen.len() > MAX_ITEMS {
            continue;
        }
        let kids = match objects.get(&id).map(Object::as_dict) {
            Some(Ok(d)) if depth < MAX_DEPTH => chain(objects, d),
            _ => Vec::new(),
        };
        if !dests.is_empty() {
            fix_dest_at(objects, id, dests);
        }
        stack.extend(kids.into_iter().map(|k| (k, depth + 1)));
    }
}

/// Links auf den Seiten: benannte Ziele auflösen.
fn fix_annot_dests(objects: &mut BTreeMap<ObjectId, Object>, pages: &[ObjectId], dests: &HashMap<Vec<u8>, Object>) {
    if dests.is_empty() {
        return;
    }
    for p in pages {
        let annots: Vec<ObjectId> = match objects.get(p).map(Object::as_dict) {
            Some(Ok(d)) => d.get(b"Annots").ok().and_then(|o| deref(objects, o)).and_then(|o| o.as_array().ok()).map(|a| a.iter().filter_map(|x| x.as_reference().ok()).take(10_000).collect()).unwrap_or_default(),
            _ => Vec::new(),
        };
        for a in annots {
            fix_dest_at(objects, a, dests);
        }
    }
}

/// Geschwister verketten und unter `parent` hängen.
fn link(objects: &mut BTreeMap<ObjectId, Object>, items: &[ObjectId], parent: ObjectId) {
    for (i, id) in items.iter().enumerate() {
        if let Some(Object::Dictionary(d)) = objects.get_mut(id) {
            d.set("Parent", parent);
            match i.checked_sub(1).map(|j| items[j]) {
                Some(prev) => d.set("Prev", prev),
                None => {
                    d.remove(b"Prev");
                }
            }
            match items.get(i + 1) {
                Some(next) => d.set("Next", *next),
                None => {
                    d.remove(b"Next");
                }
            }
        }
    }
}

/// Neuer Name für ein Formularfeld der obersten Ebene, der weder in früheren Dateien noch in dieser vorkommt.
fn unique_field_name(t: &[u8], file_no: usize, taken: &HashSet<Vec<u8>>, this: &HashSet<Vec<u8>>) -> Vec<u8> {
    let utf16 = t.starts_with(&[0xfe, 0xff]);
    for n in 0..10_000 {
        let suffix = if n == 0 { format!("_{file_no}") } else { format!("_{file_no}_{n}") };
        let mut v = t.to_vec();
        if utf16 {
            v.extend(suffix.encode_utf16().flat_map(|u| u.to_be_bytes()));
        } else {
            v.extend(suffix.as_bytes());
        }
        if !taken.contains(&v) && !this.contains(&v) {
            return v;
        }
    }
    let mut v = t.to_vec();
    v.extend(format!("_{file_no}_{}", taken.len() + this.len()).as_bytes());
    v
}

/// Nur noch erreichbare Objekte behalten (alte Kataloge, Seitenbäume, Objektströme fallen weg).
fn prune(doc: &mut Document) {
    fn refs(o: &Object, out: &mut Vec<ObjectId>, depth: usize) {
        if depth > 256 {
            return;
        }
        match o {
            Object::Reference(id) => out.push(*id),
            Object::Array(a) => a.iter().for_each(|x| refs(x, out, depth + 1)),
            Object::Dictionary(d) => d.iter().for_each(|(_, v)| refs(v, out, depth + 1)),
            Object::Stream(s) => s.dict.iter().for_each(|(_, v)| refs(v, out, depth + 1)),
            _ => {}
        }
    }
    let mut stack = Vec::new();
    doc.trailer.iter().for_each(|(_, v)| refs(v, &mut stack, 0));
    let mut seen = HashSet::new();
    while let Some(id) = stack.pop() {
        if seen.insert(id)
            && let Some(o) = doc.objects.get(&id)
        {
            refs(o, &mut stack, 0);
        }
    }
    doc.objects.retain(|id, _| seen.contains(id));
}

/// Was aus den Katalogen nicht übernommen wird (für den Bericht).
fn dropped(objects: &BTreeMap<ObjectId, Object>, catalog: &Dictionary, out: &mut Vec<(&'static str, &'static str)>) {
    let mut add = |x: (&'static str, &'static str)| {
        if !out.contains(&x) {
            out.push(x);
        }
    };
    if catalog.has(b"StructTreeRoot") {
        add(("Tags (Barrierefreiheit)", "tags (accessibility)"));
    }
    let names = dict_at(objects, catalog, b"Names");
    if names.is_some_and(|n| n.has(b"EmbeddedFiles")) {
        add(("Dateianhänge", "file attachments"));
    }
    if catalog.has(b"PageLabels") {
        add(("Seitenbeschriftungen", "page labels"));
    }
    if catalog.has(b"OCProperties") {
        add(("Ebenen-Liste (alle Ebenen sichtbar)", "layer list (all layers visible)"));
    }
    if names.is_some_and(|n| n.has(b"JavaScript")) || catalog.has(b"OpenAction") || catalog.has(b"AA") {
        add(("Dokument-Skripte und Startaktionen", "document scripts and open actions"));
    }
}

fn build(parts: Vec<Part>, opts: &MergeOpts, next_id: u32, version: String) -> super::Result<Merged> {
    let mut doc = Document::with_version(version);
    doc.max_id = next_id.saturating_sub(1);
    let pages_root: ObjectId = (1, 0);
    let mut kids = Vec::new();
    let mut notes = Vec::new();
    // Formular
    let mut field_names: HashSet<Vec<u8>> = HashSet::new();
    let mut fields: Vec<Object> = Vec::new();
    let mut renamed = 0usize;
    let mut need_appearances = false;
    let mut dr: Option<Dictionary> = None;
    let mut da: Option<Object> = None;
    let mut signed = Vec::new();
    let mut not_taken = Vec::new();
    // je Datei: Name, erste Seite, oberste Lesezeichen
    let mut outline_parts: Vec<(String, Option<ObjectId>, Vec<ObjectId>)> = Vec::new();
    for (k, mut part) in parts.into_iter().enumerate() {
        doc.objects.append(&mut part.objects);
        for &p in &part.pages {
            if let Ok(d) = doc.get_dictionary_mut(p) {
                d.set("Parent", pages_root);
                kids.push(Object::Reference(p));
            }
        }
        if part.signed {
            signed.push(part.name.clone());
        }
        dropped(&doc.objects, &part.catalog, &mut not_taken);
        // Formularfelder
        if let Some(form) = dict_at(&doc.objects, &part.catalog, b"AcroForm").cloned() {
            need_appearances |= form.get(b"NeedAppearances").and_then(Object::as_bool).unwrap_or(false);
            if da.is_none()
                && let Ok(v) = form.get(b"DA")
            {
                da = Some(v.clone());
            }
            if let Some(d) = dict_at(&doc.objects, &form, b"DR").cloned() {
                merge_dr(&mut dr, d, &doc.objects);
            }
            let list: Vec<ObjectId> = form.get(b"Fields").ok().and_then(|o| deref(&doc.objects, o)).and_then(|o| o.as_array().ok()).map(|a| a.iter().filter_map(|x| x.as_reference().ok()).take(MAX_ITEMS).collect()).unwrap_or_default();
            let mut this = HashSet::new();
            for f in list {
                let Some(Object::Dictionary(d)) = doc.objects.get_mut(&f) else { continue };
                let t = d.get(b"T").and_then(Object::as_str).ok().map(<[u8]>::to_vec);
                if let Some(t) = t {
                    if field_names.contains(&t) {
                        let new = unique_field_name(&t, k + 1, &field_names, &this);
                        this.insert(new.clone());
                        d.set("T", Object::String(new, StringFormat::Literal));
                        renamed += 1;
                    } else {
                        this.insert(t);
                    }
                }
                fields.push(Object::Reference(f));
            }
            field_names.extend(this);
        }
        // Lesezeichen und Links: benannte Ziele der Datei auflösen
        let top = outline_top(&doc.objects, &part.catalog);
        fix_outline_dests(&mut doc.objects, &top, &part.dests);
        fix_annot_dests(&mut doc.objects, &part.pages, &part.dests);
        outline_parts.push((part.name, part.pages.first().copied(), top));
    }
    let page_count = kids.len();
    if page_count == 0 {
        return super::err("Die PDFs haben keine Seiten", "The PDFs have no pages");
    }
    doc.objects.insert(pages_root, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => page_count as i64 }));

    // Lesezeichen
    let root = doc.new_object_id();
    let mut items = Vec::new();
    if opts.bookmarks {
        for (name, first, top) in outline_parts {
            let id = doc.new_object_id();
            let mut d = dictionary! { "Title" => text_string(&name) };
            if let Some(first) = first {
                d.set("Dest", vec![Object::Reference(first), Object::Name(b"Fit".to_vec())]);
            }
            if let (Some(a), Some(b)) = (top.first(), top.last()) {
                d.set("First", *a);
                d.set("Last", *b);
                // geschlossen: die Lesezeichen der Datei erst beim Aufklappen
                d.set("Count", -(top.len() as i64));
            }
            doc.objects.insert(id, Object::Dictionary(d));
            link(&mut doc.objects, &top, id);
            items.push(id);
        }
    } else {
        items = outline_parts.into_iter().flat_map(|(_, _, top)| top).collect();
    }
    let mut catalog = dictionary! { "Type" => "Catalog", "Pages" => pages_root };
    if let (Some(a), Some(b)) = (items.first(), items.last()) {
        link(&mut doc.objects, &items, root);
        doc.objects.insert(root, Object::Dictionary(dictionary! { "Type" => "Outlines", "First" => *a, "Last" => *b, "Count" => items.len() as i64 }));
        catalog.set("Outlines", root);
        if opts.bookmarks {
            catalog.set("PageMode", "UseOutlines");
        }
    }
    if !fields.is_empty() {
        let mut form = dictionary! { "Fields" => fields };
        if need_appearances {
            form.set("NeedAppearances", true);
        }
        if let Some(dr) = dr {
            form.set("DR", dr);
        }
        if let Some(da) = da {
            form.set("DA", da);
        }
        catalog.set("AcroForm", form);
    }
    let cat = doc.add_object(catalog);
    doc.trailer.set("Root", cat);
    set_info(&mut doc, None);
    prune(&mut doc);
    let bytes = super::save_pdf(&mut doc, true)?;

    if renamed > 0 {
        notes.push(format!("{renamed} {}", tr("Formularfeld(er) wegen gleicher Namen umbenannt (Anhang _2, _3 …)", "form field(s) renamed because of equal names (suffix _2, _3 …)")));
    }
    if !signed.is_empty() {
        notes.push(format!(
            "{}: {} – {}",
            tr("Digital signiert", "Digitally signed"),
            signed.join(", "),
            tr("die Signaturen gelten im zusammengefügten PDF nicht mehr (die Originale bleiben gültig).", "the signatures are no longer valid in the merged PDF (the originals stay valid).")
        ));
    }
    if !not_taken.is_empty() {
        let list: Vec<String> = not_taken.iter().map(|(de, en)| tr(de, en)).collect();
        notes.push(format!("{}: {}", tr("Nicht übernommen", "Not carried over"), list.join(", ")));
    }
    Ok(Merged { bytes, pages: page_count, notes })
}

/// Standard-Ressourcen der Formulare zusammenführen: je Art (`Font` …) die Einträge der ersten Datei, die übrigen nur
/// mit neuen Namen.
fn merge_dr(dr: &mut Option<Dictionary>, add: Dictionary, objects: &BTreeMap<ObjectId, Object>) {
    let Some(base) = dr else {
        *dr = Some(add);
        return;
    };
    for (kind, v) in add.iter() {
        let Some(Object::Dictionary(src)) = deref(objects, v) else { continue };
        let mut target = match base.get(kind).ok().and_then(|o| deref(objects, o)) {
            Some(Object::Dictionary(d)) => d.clone(),
            _ => Dictionary::new(),
        };
        for (name, val) in src.iter() {
            if !target.has(name) {
                target.set(name.clone(), val.clone());
            }
        }
        base.set(kind.clone(), target);
    }
}
