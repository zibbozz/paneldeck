//! Bereinigtes Kopieren nicht betroffener Seiten in das neue Dokument (sie bleiben Text/Vektor).
//!
//! Grundsatz: **lieber rastern als etwas übersehen.** Alles, was hier nicht sicher verstanden wird (Inline-Bilder,
//! unbekannte Filter, JPEG 2000, nicht auswertbare Ebenen-Ausdrücke, unausgeglichene Abschnitte …), liefert `Err` –
//! die Seite wird dann wie eine geschwärzte Seite als Bild neu erzeugt.
//!
//! Beim Kopieren gehen verloren: versteckte Ebenen (Inhalt in ausgeblendeten `/OC`-Abschnitten und ausgeblendete
//! XObjects), Eigenschaftslisten von markiertem Inhalt (`/ActualText`, `/Alt`, `/E`, `/Lang`, MCIDs), Kommentare im
//! Inhaltsstrom, nicht benutzte Ressourcen (z. B. nie gezeichnete Bilder), Metadaten (`/Metadata`, `/PieceInfo`),
//! Anmerkungen (Formularfelder werden vorher flach in den Seiteninhalt gezeichnet, Signaturfelder nicht),
//! EXIF/XMP/IPTC/Kommentare in JPEG-Bildern.

use std::collections::{BTreeSet, HashMap, HashSet};

use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

use super::geom::{deref, inherited, number, PageGeom, Rect};

/// Schlüssel, die beim Kopieren nie mitgenommen werden (Metadaten, Aktionen, Struktur, Ebenen, Anhänge, Anmerkungen).
const DROP_KEYS: &[&[u8]] = &[
    b"Metadata",
    b"PieceInfo",
    b"OC",
    b"AA",
    b"JS",
    b"JavaScript",
    b"StructParent",
    b"StructParents",
    b"OPI",
    b"Alternates",
    b"Thumb",
    b"Annots",
    b"URI",
    b"Parent",
    b"EmbeddedFiles",
    b"EF",
    b"ActualText",
    b"Alt",
    b"LastModified",
];

/// Höchste Verschachtelung von Form-XObjects bzw. Objekten.
const MAX_DEPTH: usize = 24;

/// Ebenen-Konfiguration des Quelldokuments (Standardansicht `/OCProperties /D`).
pub struct OcConfig {
    present: bool,
    base_on: bool,
    on: HashSet<ObjectId>,
    off: HashSet<ObjectId>,
}

impl OcConfig {
    pub fn of(doc: &Document) -> OcConfig {
        let mut c = OcConfig { present: false, base_on: true, on: HashSet::new(), off: HashSet::new() };
        let Ok(cat) = doc.catalog() else { return c };
        let Ok(props) = cat.get(b"OCProperties") else { return c };
        c.present = true;
        let Some(d) = deref(doc, props).as_dict().ok().and_then(|p| p.get(b"D").ok()).map(|d| deref(doc, d)) else {
            return c;
        };
        let Ok(d) = d.as_dict() else { return c };
        if let Ok(b) = d.get(b"BaseState").and_then(|o| o.as_name()) {
            c.base_on = b != b"OFF";
        }
        let ids = |key: &[u8]| -> HashSet<ObjectId> {
            d.get(key)
                .ok()
                .map(|o| deref(doc, o))
                .and_then(|o| o.as_array().ok())
                .map(|a| a.iter().filter_map(|x| x.as_reference().ok()).collect())
                .unwrap_or_default()
        };
        c.on = ids(b"ON");
        c.off = ids(b"OFF");
        c
    }

    /// Gibt es überhaupt Ebenen im Dokument?
    pub fn present(&self) -> bool {
        self.present
    }

    fn ocg_on(&self, id: Option<ObjectId>) -> bool {
        if !self.present {
            return true;
        }
        match id {
            Some(id) if self.off.contains(&id) => false,
            Some(id) if self.on.contains(&id) => true,
            _ => self.base_on,
        }
    }

    /// Sichtbarkeit einer Ebene (OCG) oder Ebenen-Bedingung (OCMD) in der Standardansicht. `Err`, wenn das nicht sicher
    /// auswertbar ist (Sichtbarkeitsausdruck `/VE`, unbekannter Typ).
    pub fn visible(&self, doc: &Document, obj: &Object) -> Result<bool, String> {
        let (id, dict) = match obj {
            Object::Reference(id) => (Some(*id), doc.get_dictionary(*id).map_err(|_| "Ebene fehlt".to_string())?),
            Object::Dictionary(d) => (None, d),
            _ => return Err("Ebene ungültig".into()),
        };
        match dict.get_type().unwrap_or(b"") {
            b"OCG" => Ok(self.ocg_on(id)),
            b"OCMD" => {
                if dict.has(b"VE") {
                    return Err("Ebenen-Ausdruck (/VE)".into());
                }
                let ids: Vec<Option<ObjectId>> = match dict.get(b"OCGs") {
                    Ok(Object::Reference(r)) => match doc.get_object(*r) {
                        Ok(Object::Array(a)) => a.iter().map(|x| x.as_reference().ok()).collect(),
                        _ => vec![Some(*r)],
                    },
                    Ok(Object::Array(a)) => a.iter().map(|x| x.as_reference().ok()).collect(),
                    Ok(Object::Null) | Err(_) => return Ok(true),
                    Ok(_) => return Err("Ebenen-Bedingung ungültig".into()),
                };
                if ids.is_empty() {
                    return Ok(true);
                }
                let states: Vec<bool> = ids.into_iter().map(|i| self.ocg_on(i)).collect();
                Ok(match dict.get(b"P").and_then(|p| p.as_name()).unwrap_or(b"AnyOn") {
                    b"AllOn" => states.iter().all(|s| *s),
                    b"AnyOff" => states.iter().any(|s| !*s),
                    b"AllOff" => states.iter().all(|s| !*s),
                    _ => states.iter().any(|s| *s),
                })
            }
            _ => Err("Ebene unbekannten Typs".into()),
        }
    }
}

/// Benutzte Ressourcen-Namen eines Inhaltsstroms.
#[derive(Default)]
struct Used {
    font: BTreeSet<Vec<u8>>,
    xobject: BTreeSet<Vec<u8>>,
    extgstate: BTreeSet<Vec<u8>>,
    shading: BTreeSet<Vec<u8>>,
    pattern: BTreeSet<Vec<u8>>,
}

/// Was beim Kopieren der Seiten weggefallen ist (für den Bericht).
#[derive(Default, Debug, Clone)]
pub struct CopyNotes {
    pub flattened_fields: usize,
    pub skipped_signature_fields: usize,
    pub fields_without_appearance: usize,
}

/// Kopiert Seiten bereinigt aus `src` in `dst`.
pub struct Copier<'a> {
    pub src: &'a Document,
    pub dst: Document,
    pub notes: CopyNotes,
    oc: OcConfig,
    generic: HashMap<ObjectId, ObjectId>,
    forms: HashMap<ObjectId, ObjectId>,
    images: HashMap<ObjectId, ObjectId>,
    /// Standard-Ressourcen der Formularfelder (`/AcroForm /DR`) für Erscheinungsbilder ohne eigene Ressourcen.
    form_dr: Dictionary,
}

/// Klartext eines Stroms; `Err` bei Filtern, die lopdf nicht dekodiert.
pub fn plain(s: &Stream) -> Result<Vec<u8>, String> {
    match s.dict.get(b"Filter") {
        Err(_) => Ok(s.content.clone()),
        Ok(Object::Array(a)) if a.is_empty() => Ok(s.content.clone()),
        Ok(_) => s.decompressed_content().map_err(|e| format!("Strom nicht dekodierbar ({e})")),
    }
}

fn name_of(o: Option<&Object>) -> Option<Vec<u8>> {
    o.and_then(|o| o.as_name().ok()).map(|n| n.to_vec())
}

impl<'a> Copier<'a> {
    pub fn new(src: &'a Document, dst: Document) -> Copier<'a> {
        let form_dr = src
            .catalog()
            .ok()
            .and_then(|c| c.get(b"AcroForm").ok())
            .and_then(|a| deref(src, a).as_dict().ok())
            .and_then(|a| a.get(b"DR").ok())
            .and_then(|d| deref(src, d).as_dict().ok())
            .cloned()
            .unwrap_or_default();
        Copier {
            src,
            dst,
            notes: CopyNotes::default(),
            oc: OcConfig::of(src),
            generic: HashMap::new(),
            forms: HashMap::new(),
            images: HashMap::new(),
            form_dr,
        }
    }

    /// Kopiert eine Seite. Ergebnis: neues Seitenverzeichnis ohne `/Parent`. Bei `Err` ist `dst` unverändert (alle
    /// bis dahin angelegten Objekte werden zurückgenommen) – die Seite muss dann gerastert werden.
    pub fn copy_page(&mut self, page_id: ObjectId) -> Result<Dictionary, String> {
        let mark = self.dst.max_id;
        let r = self.copy_page_inner(page_id);
        if r.is_err() {
            self.rollback(mark);
        }
        r
    }

    fn rollback(&mut self, mark: u32) {
        self.dst.objects.retain(|id, _| id.0 <= mark);
        self.dst.max_id = mark;
        self.generic.retain(|_, v| v.0 <= mark);
        self.forms.retain(|_, v| v.0 <= mark);
        self.images.retain(|_, v| v.0 <= mark);
    }

    fn copy_page_inner(&mut self, page_id: ObjectId) -> Result<Dictionary, String> {
        let src = self.src;
        let page = src.get_dictionary(page_id).map_err(|_| "Seite fehlt".to_string())?;
        let res: Dictionary = inherited(src, page_id, b"Resources")
            .and_then(|o| deref(src, o).as_dict().ok())
            .cloned()
            .unwrap_or_default();

        let content_ids = src.get_page_contents(page_id);
        if content_ids.is_empty() && page.has(b"Contents") && !matches!(page.get(b"Contents"), Ok(Object::Null)) {
            return Err("Seiteninhalt nicht lesbar".into());
        }
        let mut data = Vec::new();
        for cid in content_ids {
            let s = src.get_object(cid).and_then(|o| o.as_stream()).map_err(|_| "Inhaltsstrom fehlt".to_string())?;
            data.extend(plain(s)?);
            data.push(b'\n');
        }
        let ops = Content::decode_strict(&data).map_err(|_| "Seiteninhalt nicht vollständig lesbar".to_string())?.operations;
        let (ops, used) = self.filter(ops, &res, 0)?;
        let mut nres = self.copy_resources(&res, &used, 0)?;

        let mut all = Vec::with_capacity(ops.len() + 2);
        all.push(Operation::new("q", vec![]));
        all.extend(ops);
        all.push(Operation::new("Q", vec![]));
        let flats = self.flatten_widgets(page, &mut all)?;
        if !flats.is_empty() {
            let mut xo = match nres.get(b"XObject") {
                Ok(Object::Dictionary(d)) => d.clone(),
                _ => Dictionary::new(),
            };
            for (name, id) in flats {
                xo.set(name, Object::Reference(id));
            }
            nres.set("XObject", Object::Dictionary(xo));
        }
        let encoded = Content { operations: all }.encode().map_err(|e| format!("Inhalt: {e}"))?;
        let mut cs = Stream::new(Dictionary::new(), encoded);
        let _ = cs.compress();
        let content_id = self.dst.add_object(cs);

        let geom = PageGeom::of(src, page_id);
        let mut nd = Dictionary::new();
        nd.set("Type", Object::Name(b"Page".to_vec()));
        nd.set("MediaBox", geom.media.to_pdf());
        if geom.crop != geom.media {
            nd.set("CropBox", geom.crop.to_pdf());
        }
        if geom.rotate != 0 {
            nd.set("Rotate", Object::Integer(geom.rotate as i64));
        }
        if geom.user_unit != 1.0 {
            nd.set("UserUnit", Object::Real(geom.user_unit));
        }
        if let Ok(g) = page.get(b"Group") {
            let g = self.copy_generic(g, 0)?;
            nd.set("Group", g);
        }
        nd.set("Resources", Object::Dictionary(nres));
        nd.set("Contents", Object::Reference(content_id));
        Ok(nd)
    }

    /// Filtert einen Inhaltsstrom: versteckte Ebenen weg, Eigenschaftslisten weg, benutzte Ressourcen sammeln.
    fn filter(&mut self, ops: Vec<Operation>, res: &Dictionary, depth: usize) -> Result<(Vec<Operation>, Used), String> {
        let mut out = Vec::with_capacity(ops.len());
        let mut used = Used::default();
        // Je offenem markiertem Abschnitt: ist er (oder ein äußerer) versteckt?
        let mut stack: Vec<bool> = Vec::new();
        // Gleichgewicht von q/Q und BT/ET innerhalb eines versteckten Abschnitts.
        let (mut hq, mut hbt) = (0i32, 0i32);
        for op in ops {
            let hidden = stack.last().copied().unwrap_or(false);
            match op.operator.as_str() {
                "BI" | "ID" | "EI" => return Err("Inline-Bild im Seiteninhalt".into()),
                "BMC" => {
                    stack.push(hidden);
                    if !hidden {
                        out.push(op);
                    }
                }
                "BDC" => {
                    let tag = name_of(op.operands.first()).unwrap_or_else(|| b"Span".to_vec());
                    let h = hidden || (tag == b"OC" && !self.prop_visible(op.operands.get(1), res)?);
                    stack.push(h);
                    if !h {
                        out.push(Operation::new("BMC", vec![Object::Name(tag)]));
                    }
                }
                "EMC" => {
                    let h = stack.pop().ok_or("EMC ohne Anfang")?;
                    let parent_hidden = stack.last().copied().unwrap_or(false);
                    if !h {
                        out.push(op);
                    } else if !parent_hidden {
                        if hq != 0 || hbt != 0 {
                            return Err("versteckte Ebene nicht sauber abgeschlossen".into());
                        }
                        (hq, hbt) = (0, 0);
                    }
                }
                "MP" if !hidden => out.push(op),
                "DP" if !hidden => {
                    let tag = name_of(op.operands.first()).unwrap_or_else(|| b"Span".to_vec());
                    out.push(Operation::new("MP", vec![Object::Name(tag)]));
                }
                "PS" => {}
                o if hidden => match o {
                    "q" => hq += 1,
                    "Q" => hq -= 1,
                    "BT" => hbt += 1,
                    "ET" => hbt -= 1,
                    _ => {}
                },
                "Do" => {
                    let Some(name) = name_of(op.operands.first()) else { continue };
                    if self.keep_xobject(res, &name)? {
                        used.xobject.insert(name);
                        out.push(op);
                    }
                }
                "Tf" => {
                    if let Some(n) = name_of(op.operands.first()) {
                        used.font.insert(n);
                    }
                    out.push(op);
                }
                "gs" => {
                    if let Some(n) = name_of(op.operands.first()) {
                        used.extgstate.insert(n);
                    }
                    out.push(op);
                }
                "sh" => {
                    if let Some(n) = name_of(op.operands.first()) {
                        used.shading.insert(n);
                    }
                    out.push(op);
                }
                "scn" | "SCN" => {
                    if let Some(n) = name_of(op.operands.last()) {
                        used.pattern.insert(n);
                    }
                    out.push(op);
                }
                _ => out.push(op),
            }
        }
        if stack.iter().any(|h| *h) && (hq != 0 || hbt != 0) {
            return Err("versteckte Ebene nicht sauber abgeschlossen".into());
        }
        let _ = depth;
        Ok((out, used))
    }

    /// Sichtbarkeit eines `/OC`-Abschnitts (Operand Name → `/Properties` oder direktes Verzeichnis).
    fn prop_visible(&self, operand: Option<&Object>, res: &Dictionary) -> Result<bool, String> {
        let src = self.src;
        match operand {
            Some(Object::Name(n)) => {
                let props = res.get(b"Properties").map(|p| deref(src, p)).map_err(|_| "Ebenen-Eigenschaften fehlen".to_string())?;
                let entry = props.as_dict().ok().and_then(|p| p.get(n).ok()).ok_or("Ebene fehlt")?;
                self.oc.visible(src, entry)
            }
            Some(o @ Object::Dictionary(_)) => self.oc.visible(src, o),
            _ => Err("Ebenen-Abschnitt ohne Angabe".into()),
        }
    }

    /// Wird `/name Do` behalten? Nein bei fehlenden, PostScript- oder in der Standardansicht ausgeblendeten XObjects.
    fn keep_xobject(&self, res: &Dictionary, name: &[u8]) -> Result<bool, String> {
        let src = self.src;
        let Some(xo) = res.get(b"XObject").ok().map(|x| deref(src, x)).and_then(|x| x.as_dict().ok()) else {
            return Ok(false);
        };
        let Some(s) = xo.get(name).ok().map(|o| deref(src, o)).and_then(|o| o.as_stream().ok()) else {
            return Ok(false);
        };
        match s.dict.get(b"Subtype").and_then(|o| o.as_name()).unwrap_or(b"") {
            b"Image" | b"Form" => {}
            _ => return Ok(false),
        }
        match s.dict.get(b"OC") {
            Ok(oc) => self.oc.visible(src, oc),
            Err(_) => Ok(true),
        }
    }

    fn copy_resources(&mut self, res: &Dictionary, used: &Used, depth: usize) -> Result<Dictionary, String> {
        let src = self.src;
        let mut out = Dictionary::new();
        let cats: [(&[u8], &BTreeSet<Vec<u8>>); 5] = [
            (b"Font", &used.font),
            (b"XObject", &used.xobject),
            (b"ExtGState", &used.extgstate),
            (b"Shading", &used.shading),
            (b"Pattern", &used.pattern),
        ];
        for (cat, names) in cats {
            if names.is_empty() {
                continue;
            }
            let Some(cd) = res.get(cat).ok().map(|o| deref(src, o)).and_then(|o| o.as_dict().ok()) else { continue };
            let mut nd = Dictionary::new();
            for n in names {
                let Ok(v) = cd.get(n) else { continue };
                let c = if cat == b"XObject" { self.copy_xobject(v, res, depth)? } else { self.copy_generic(v, 0)? };
                nd.set(n.clone(), c);
            }
            out.set(cat.to_vec(), Object::Dictionary(nd));
        }
        if let Ok(cs) = res.get(b"ColorSpace") {
            let c = self.copy_generic(cs, 0)?;
            out.set("ColorSpace", c);
        }
        Ok(out)
    }

    fn copy_xobject(&mut self, o: &Object, inherited_res: &Dictionary, depth: usize) -> Result<Object, String> {
        let src = self.src;
        let id = o.as_reference().ok();
        let s = deref(src, o).as_stream().map_err(|_| "XObject ungültig".to_string())?;
        let nid = match s.dict.get(b"Subtype").and_then(|o| o.as_name()).unwrap_or(b"") {
            b"Image" => self.copy_image(id, s, 0)?,
            b"Form" => self.copy_form(id, s, inherited_res, depth + 1)?,
            _ => return Err("XObject unbekannten Typs".into()),
        };
        Ok(Object::Reference(nid))
    }

    /// Form-XObject: Inhalt wie eine Seite filtern, Ressourcen ausdünnen, Verzeichnis auf das Nötige beschränken.
    fn copy_form(&mut self, id: Option<ObjectId>, s: &Stream, inherited_res: &Dictionary, depth: usize) -> Result<ObjectId, String> {
        if depth > MAX_DEPTH {
            return Err("Form-XObjects zu tief verschachtelt".into());
        }
        let src = self.src;
        let own = s.dict.get(b"Resources").ok().map(|r| deref(src, r)).and_then(|r| r.as_dict().ok()).cloned();
        if let (Some(id), true) = (id, own.is_some())
            && let Some(n) = self.forms.get(&id)
        {
            return Ok(*n);
        }
        let res = own.clone().unwrap_or_else(|| inherited_res.clone());
        let ops = Content::decode_strict(&plain(s)?).map_err(|_| "Form-Inhalt nicht vollständig lesbar".to_string())?.operations;
        let (ops, used) = self.filter(ops, &res, depth)?;
        let nres = self.copy_resources(&res, &used, depth)?;
        let mut d = Dictionary::new();
        d.set("Type", Object::Name(b"XObject".to_vec()));
        d.set("Subtype", Object::Name(b"Form".to_vec()));
        let bbox = s.dict.get(b"BBox").ok().and_then(|b| Rect::from_pdf(src, b)).ok_or("Form ohne BBox")?;
        d.set("BBox", bbox.to_pdf());
        if let Some(m) = s.dict.get(b"Matrix").ok().and_then(|m| matrix(src, m)) {
            d.set("Matrix", Object::Array(m.iter().map(|v| Object::Real(*v)).collect()));
        }
        if let Ok(g) = s.dict.get(b"Group") {
            let g = self.copy_generic(g, 0)?;
            d.set("Group", g);
        }
        d.set("Resources", Object::Dictionary(nres));
        let encoded = Content { operations: ops }.encode().map_err(|e| format!("Form-Inhalt: {e}"))?;
        let mut ns = Stream::new(d, encoded);
        let _ = ns.compress();
        let nid = self.dst.add_object(ns);
        if let (Some(id), true) = (id, own.is_some()) {
            self.forms.insert(id, nid);
        }
        Ok(nid)
    }

    /// Bild-XObject: nur Bildschlüssel, Masken mitkopieren, Metadaten aus JPEG-Daten entfernen.
    fn copy_image(&mut self, id: Option<ObjectId>, s: &Stream, depth: usize) -> Result<ObjectId, String> {
        if depth > 4 {
            return Err("Bildmasken zu tief verschachtelt".into());
        }
        if let Some(n) = id.and_then(|i| self.images.get(&i)) {
            return Ok(*n);
        }
        let src = self.src;
        let filters: Vec<Vec<u8>> = match s.dict.get(b"Filter").map(|f| deref(src, f)) {
            Ok(Object::Name(n)) => vec![n.clone()],
            Ok(Object::Array(a)) => a.iter().filter_map(|x| x.as_name().ok().map(|n| n.to_vec())).collect(),
            _ => vec![],
        };
        let content = if filters.iter().any(|f| f == b"JPXDecode") {
            return Err("JPEG-2000-Bild (kann Metadaten tragen)".into());
        } else if filters.iter().any(|f| f == b"DCTDecode" || f == b"DCT") {
            if filters.len() != 1 {
                return Err("JPEG-Bild mit weiteren Filtern".into());
            }
            strip_jpeg_metadata(&s.content).ok_or("JPEG-Bild nicht lesbar")?
        } else {
            s.content.clone()
        };
        let mut d = Dictionary::new();
        for (k, v) in s.dict.iter() {
            let k = k.as_slice();
            match k {
                b"Type" | b"Subtype" | b"Width" | b"Height" | b"BitsPerComponent" | b"Filter" | b"Decode" | b"ImageMask"
                | b"Interpolate" | b"Intent" | b"SMaskInData" | b"Matte" => {
                    let c = self.copy_generic(v, 0)?;
                    d.set(k.to_vec(), c);
                }
                b"ColorSpace" | b"DecodeParms" => {
                    let c = self.copy_generic(v, 0)?;
                    d.set(k.to_vec(), c);
                }
                b"SMask" | b"Mask" => match deref(src, v) {
                    Object::Stream(ms) => {
                        let mid = self.copy_image(v.as_reference().ok(), ms, depth + 1)?;
                        d.set(k.to_vec(), Object::Reference(mid));
                    }
                    Object::Array(_) => {
                        let c = self.copy_generic(v, 0)?;
                        d.set(k.to_vec(), c);
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        let ns = Stream::new(d, content).with_compression(false);
        let nid = self.dst.add_object(ns);
        if let Some(id) = id {
            self.images.insert(id, nid);
        }
        Ok(nid)
    }

    /// Allgemeine Tiefenkopie (Schriften, Farbräume, Grafikzustände, Muster, Schattierungen) ohne `DROP_KEYS`.
    pub fn copy_generic(&mut self, o: &Object, depth: usize) -> Result<Object, String> {
        if depth > 64 {
            return Err("Objekte zu tief verschachtelt".into());
        }
        let src = self.src;
        Ok(match o {
            Object::Reference(id) => {
                if let Some(n) = self.generic.get(id) {
                    return Ok(Object::Reference(*n));
                }
                let Ok(target) = src.get_object(*id) else { return Ok(Object::Null) };
                if let Object::Stream(s) = target
                    && s.dict.get(b"Subtype").and_then(|o| o.as_name()).ok() == Some(b"Image")
                {
                    return Ok(Object::Reference(self.copy_image(Some(*id), s, 0)?));
                }
                let nid = self.dst.new_object_id();
                self.generic.insert(*id, nid);
                let c = self.copy_generic(target, depth + 1)?;
                self.dst.objects.insert(nid, c);
                Object::Reference(nid)
            }
            Object::Dictionary(d) => Object::Dictionary(self.copy_dict(d, depth)?),
            Object::Array(a) => {
                let mut v = Vec::with_capacity(a.len());
                for x in a {
                    v.push(self.copy_generic(x, depth + 1)?);
                }
                Object::Array(v)
            }
            Object::Stream(s) => {
                if s.dict.get(b"Subtype").and_then(|o| o.as_name()).ok() == Some(b"Image") {
                    return Ok(Object::Reference(self.copy_image(None, s, 0)?));
                }
                let d = self.copy_dict(&s.dict, depth)?;
                Object::Stream(Stream::new(d, s.content.clone()).with_compression(false))
            }
            other => other.clone(),
        })
    }

    fn copy_dict(&mut self, d: &Dictionary, depth: usize) -> Result<Dictionary, String> {
        let mut nd = Dictionary::new();
        for (k, v) in d.iter() {
            if DROP_KEYS.contains(&k.as_slice()) || k.as_slice() == b"Length" {
                continue;
            }
            let c = self.copy_generic(v, depth + 1)?;
            nd.set(k.clone(), c);
        }
        Ok(nd)
    }

    /// Formularfelder (Widgets) flach in den Seiteninhalt zeichnen (Erscheinungsbild `/AP /N`), wie ein Betrachter sie
    /// zeigt. Ausgeblendete Felder und Signaturfelder nicht. Liefert die neuen XObject-Namen.
    fn flatten_widgets(&mut self, page: &Dictionary, out: &mut Vec<Operation>) -> Result<Vec<(Vec<u8>, ObjectId)>, String> {
        let src = self.src;
        let mut names = Vec::new();
        let Some(annots) = page.get(b"Annots").ok().map(|a| deref(src, a)).and_then(|a| a.as_array().ok()) else {
            return Ok(names);
        };
        let dr = self.form_dr.clone();
        for (i, a) in annots.iter().enumerate() {
            let Ok(ad) = deref(src, a).as_dict() else { continue };
            if ad.get(b"Subtype").and_then(|o| o.as_name()).ok() != Some(b"Widget") {
                continue;
            }
            let flags = ad.get(b"F").ok().and_then(|f| deref(src, f).as_i64().ok()).unwrap_or(0);
            if flags & (2 | 32) != 0 {
                continue;
            }
            if field_type(src, ad).as_deref() == Some(b"Sig") {
                self.notes.skipped_signature_fields += 1;
                continue;
            }
            if let Ok(oc) = ad.get(b"OC")
                && !self.oc.visible(src, oc)?
            {
                continue;
            }
            let Some(rect) = ad.get(b"Rect").ok().and_then(|r| Rect::from_pdf(src, r)).filter(|r| !r.is_empty()) else {
                continue;
            };
            let Some((ap_id, ap)) = appearance(src, ad) else {
                self.notes.fields_without_appearance += 1;
                continue;
            };
            let Some(bbox) = ap.dict.get(b"BBox").ok().and_then(|b| Rect::from_pdf(src, b)) else { continue };
            let m = ap.dict.get(b"Matrix").ok().and_then(|m| matrix(src, m)).unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
            let t = transform_rect(&bbox, &m);
            if t.is_empty() {
                continue;
            }
            let (sx, sy) = (rect.width() / t.width(), rect.height() / t.height());
            let (tx, ty) = (rect.x0 - t.x0 * sx, rect.y0 - t.y0 * sy);
            let fid = self.copy_form(ap_id, ap, &dr, 1)?;
            let name = format!("PDFlat{i}").into_bytes();
            out.push(Operation::new("q", vec![]));
            out.push(Operation::new(
                "cm",
                vec![Object::Real(sx), 0.into(), 0.into(), Object::Real(sy), Object::Real(tx), Object::Real(ty)],
            ));
            out.push(Operation::new("Do", vec![Object::Name(name.clone())]));
            out.push(Operation::new("Q", vec![]));
            names.push((name, fid));
            self.notes.flattened_fields += 1;
        }
        Ok(names)
    }
}

/// Feldtyp (`/FT`) eines Widgets, auch geerbt über `/Parent`.
pub fn field_type(doc: &Document, d: &Dictionary) -> Option<Vec<u8>> {
    let mut cur = d;
    for _ in 0..32 {
        if let Ok(ft) = cur.get(b"FT") {
            return deref(doc, ft).as_name().ok().map(|n| n.to_vec());
        }
        cur = deref(doc, cur.get(b"Parent").ok()?).as_dict().ok()?;
    }
    None
}

/// Normales Erscheinungsbild eines Widgets (`/AP /N`, bei Zuständen der aus `/AS`).
fn appearance<'a>(doc: &'a Document, ad: &'a Dictionary) -> Option<(Option<ObjectId>, &'a Stream)> {
    let ap = deref(doc, ad.get(b"AP").ok()?).as_dict().ok()?;
    let n = ap.get(b"N").ok()?;
    match deref(doc, n) {
        Object::Stream(s) => Some((n.as_reference().ok(), s)),
        Object::Dictionary(states) => {
            let st = ad.get(b"AS").ok()?.as_name().ok()?;
            let e = states.get(st).ok()?;
            let s = deref(doc, e).as_stream().ok()?;
            Some((e.as_reference().ok(), s))
        }
        _ => None,
    }
}

fn matrix(doc: &Document, o: &Object) -> Option<[f32; 6]> {
    let a = deref(doc, o).as_array().ok()?;
    if a.len() != 6 {
        return None;
    }
    let mut m = [0f32; 6];
    for (i, x) in a.iter().enumerate() {
        m[i] = number(deref(doc, x))?;
    }
    m.iter().all(|v| v.is_finite()).then_some(m)
}

fn transform_rect(r: &Rect, m: &[f32; 6]) -> Rect {
    let p = |x: f32, y: f32| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
    let pts = [p(r.x0, r.y0), p(r.x1, r.y0), p(r.x0, r.y1), p(r.x1, r.y1)];
    let mut out = Rect::new(pts[0].0, pts[0].1, pts[0].0, pts[0].1);
    for (x, y) in pts {
        out = out.union(&Rect::new(x, y, x, y));
    }
    out
}

/// Entfernt aus einem JPEG alle Segmente, die Metadaten tragen können (APP1 EXIF/XMP, APP3–APP13 inkl. IPTC/Photoshop,
/// APP15, Kommentare), und behält JFIF (APP0), ICC-Profil (APP2 „ICC_PROFILE“) und Adobe (APP14, nötig für die
/// Farbumrechnung). Die Bilddaten selbst bleiben byte-gleich (verlustfrei). `None`, wenn die Datei nicht als JPEG lesbar ist.
pub fn strip_jpeg_metadata(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut out = vec![0xFF, 0xD8];
    let mut i = 2;
    loop {
        // Füllbytes 0xFF überspringen.
        while i < data.len() && data[i] == 0xFF && data.get(i + 1) == Some(&0xFF) {
            i += 1;
        }
        if i + 1 >= data.len() || data[i] != 0xFF {
            return None;
        }
        let marker = data[i + 1];
        match marker {
            0xD8 | 0x01 | 0xD0..=0xD7 => {
                out.extend_from_slice(&data[i..i + 2]);
                i += 2;
                continue;
            }
            0xD9 => {
                out.extend_from_slice(&data[i..i + 2]);
                return Some(out);
            }
            _ => {}
        }
        if i + 4 > data.len() {
            return None;
        }
        let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
        if len < 2 || i + 2 + len > data.len() {
            return None;
        }
        let seg = &data[i..i + 2 + len];
        let payload = &seg[4..];
        let keep = match marker {
            0xE0 => true,
            0xE2 => payload.starts_with(b"ICC_PROFILE\0"),
            0xEE => payload.starts_with(b"Adobe"),
            0xE1 | 0xE3..=0xED | 0xEF | 0xFE => false,
            _ => true,
        };
        if keep {
            out.extend_from_slice(seg);
        }
        i += 2 + len;
        if marker == 0xDA {
            // Ab Start of Scan: komprimierte Daten bis zum Ende unverändert (Metadaten-Segmente stehen davor; danach
            // folgen bei progressiven Bildern weitere Tabellen/Scans, die keine APPn-Segmente enthalten dürfen).
            let rest = &data[i..];
            if contains_meta_marker(rest) {
                return None;
            }
            out.extend_from_slice(rest);
            return Some(out);
        }
    }
}

/// Stehen nach dem ersten Scan noch APP1/APP13/Kommentar-Segmente (unüblich, aber möglich)? Dann lieber rastern.
fn contains_meta_marker(rest: &[u8]) -> bool {
    rest.windows(2).any(|w| w[0] == 0xFF && matches!(w[1], 0xE1 | 0xE3..=0xED | 0xEF | 0xFE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_metadata_is_stripped() {
        // SOI, APP0 JFIF, APP1 Exif mit Text, COM, SOS + Daten, EOI.
        let mut j = vec![0xFF, 0xD8];
        j.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x07, b'J', b'F', b'I', b'F', 0]);
        let exif = b"Exif\0\0GeheimeKamera";
        j.extend_from_slice(&[0xFF, 0xE1]);
        j.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        j.extend_from_slice(exif);
        j.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x08, b'K', b'o', b'm', b'm', b'i', b't']);
        j.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02, 0x12, 0x34, 0x56]);
        j.extend_from_slice(&[0xFF, 0xD9]);
        let s = strip_jpeg_metadata(&j).unwrap();
        assert!(!s.windows(6).any(|w| w == b"Geheim"));
        assert!(!s.windows(4).any(|w| w == b"Komm"));
        assert!(s.windows(4).any(|w| w == b"JFIF"));
        assert!(s.ends_with(&[0x12, 0x34, 0x56, 0xFF, 0xD9]));
        assert!(strip_jpeg_metadata(b"kein jpeg").is_none());
    }
}
