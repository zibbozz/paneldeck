//! Bausteine für Erscheinungsbilder (`/AP`): Form-XObjects, Standardschriften (Helvetica in WinAnsi, ZapfDingbats für
//! Häkchen), das AcroForm-Wörterbuch. Eigene Ressourcen heißen `PdHelv`/`PdZaDb`, damit sie nie mit Schriften des
//! Dokuments (andere Kodierung) verwechselt werden.

use super::model::{catalog_id, dict_of, dict_of_mut, deref};
use super::strings::{literal, num, to_winansi};
use super::PdfError;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

pub const HELV: &[u8] = b"PdHelv";
pub const ZADB: &[u8] = b"PdZaDb";

/// Farbe RGB 0..1.
pub type Rgb = [f32; 3];

pub fn rgb_fill(c: Rgb) -> String {
    format!("{} {} {} rg", num(c[0]), num(c[1]), num(c[2]))
}

pub fn rgb_stroke(c: Rgb) -> String {
    format!("{} {} {} RG", num(c[0]), num(c[1]), num(c[2]))
}

/// Form-XObject mit `/BBox [0 0 w h]` anlegen.
pub fn form_xobject(doc: &mut Document, w: f32, h: f32, resources: Dictionary, content: Vec<u8>) -> ObjectId {
    let mut d = Dictionary::new();
    d.set("Type", Object::Name(b"XObject".to_vec()));
    d.set("Subtype", Object::Name(b"Form".to_vec()));
    d.set("FormType", 1);
    d.set("BBox", Object::Array(vec![0.into(), 0.into(), Object::Real(w.max(0.0)), Object::Real(h.max(0.0))]));
    d.set("Resources", Object::Dictionary(resources));
    doc.add_object(Stream::new(d, content))
}

/// Schrift-Objekt mit diesem Basisnamen suchen bzw. anlegen (Type1, Standard-14).
fn std_font(doc: &mut Document, base: &[u8], winansi: bool) -> ObjectId {
    let found = doc.objects.iter().find_map(|(id, o)| {
        let d = o.as_dict().ok()?;
        (d.get(b"Type").ok()?.as_name().ok()? == b"Font"
            && d.get(b"Subtype").ok()?.as_name().ok()? == b"Type1"
            && d.get(b"BaseFont").ok()?.as_name().ok()? == base
            && (!winansi || d.get(b"Encoding").ok().and_then(|e| e.as_name().ok()) == Some(b"WinAnsiEncoding")))
        .then_some(*id)
    });
    if let Some(id) = found {
        return id;
    }
    let mut d = Dictionary::new();
    d.set("Type", Object::Name(b"Font".to_vec()));
    d.set("Subtype", Object::Name(b"Type1".to_vec()));
    d.set("BaseFont", Object::Name(base.to_vec()));
    if winansi {
        d.set("Encoding", Object::Name(b"WinAnsiEncoding".to_vec()));
    }
    doc.add_object(d)
}

pub fn helv(doc: &mut Document) -> ObjectId {
    std_font(doc, b"Helvetica", true)
}

pub fn zadb(doc: &mut Document) -> ObjectId {
    std_font(doc, b"ZapfDingbats", false)
}

/// Ressourcen mit `/Font << /PdHelv … /PdZaDb … >>` (nur die gewünschten).
pub fn font_resources(doc: &mut Document, with_helv: bool, with_zadb: bool) -> Dictionary {
    let mut fonts = Dictionary::new();
    if with_helv {
        fonts.set(HELV, Object::Reference(helv(doc)));
    }
    if with_zadb {
        fonts.set(ZADB, Object::Reference(zadb(doc)));
    }
    let mut r = Dictionary::new();
    r.set("Font", Object::Dictionary(fonts));
    r
}

/// AcroForm-Wörterbuch des Katalogs als eigenes Objekt (wird angelegt bzw. aus einem direkten Wörterbuch gemacht) –
/// mit `/Fields`, `/DR` (unsere Schriften) und `/DA`.
pub fn ensure_acroform(doc: &mut Document) -> Result<ObjectId, PdfError> {
    let cat = catalog_id(doc).ok_or_else(|| PdfError::Parse("no catalog".into()))?;
    let existing = dict_of(doc, cat).and_then(|c| c.get(b"AcroForm").ok()).cloned();
    let id = match existing {
        Some(Object::Reference(id)) if dict_of(doc, id).is_some() => id,
        Some(Object::Dictionary(d)) => {
            let id = doc.add_object(d);
            dict_of_mut(doc, cat).ok_or_else(|| PdfError::Parse("no catalog".into()))?.set("AcroForm", Object::Reference(id));
            id
        }
        _ => {
            let mut d = Dictionary::new();
            d.set("Fields", Object::Array(Vec::new()));
            let id = doc.add_object(d);
            dict_of_mut(doc, cat).ok_or_else(|| PdfError::Parse("no catalog".into()))?.set("AcroForm", Object::Reference(id));
            id
        }
    };
    let h = helv(doc);
    let z = zadb(doc);
    // /DR /Font um unsere Schriften ergänzen (auch wenn /DR oder /Font indirekt sind)
    let dr_obj = dict_of(doc, id).and_then(|a| a.get(b"DR").ok()).cloned();
    let mut dr = match &dr_obj {
        Some(o) => deref(doc, o).as_dict().cloned().unwrap_or_default(),
        None => Dictionary::new(),
    };
    let mut fonts = match dr.get(b"Font").ok() {
        Some(o) => deref(doc, o).as_dict().cloned().unwrap_or_default(),
        None => Dictionary::new(),
    };
    fonts.set(HELV, Object::Reference(h));
    fonts.set(ZADB, Object::Reference(z));
    if !fonts.has(b"Helv") {
        fonts.set("Helv", Object::Reference(h));
    }
    if !fonts.has(b"ZaDb") {
        fonts.set("ZaDb", Object::Reference(z));
    }
    match dr.get(b"Font").ok().cloned() {
        Some(Object::Reference(fid)) => {
            if let Some(o) = doc.objects.get_mut(&fid) {
                *o = Object::Dictionary(fonts);
            }
        }
        _ => dr.set("Font", Object::Dictionary(fonts)),
    }
    match dr_obj {
        Some(Object::Reference(did)) => {
            if let Some(o) = doc.objects.get_mut(&did) {
                *o = Object::Dictionary(dr);
            }
        }
        _ => {
            if let Some(a) = dict_of_mut(doc, id) {
                a.set("DR", Object::Dictionary(dr));
            }
        }
    }
    if let Some(a) = dict_of_mut(doc, id) {
        if !a.has(b"Fields") {
            a.set("Fields", Object::Array(Vec::new()));
        }
        if !a.has(b"DA") {
            a.set("DA", Object::String(b"/Helv 0 Tf 0 g".to_vec(), lopdf::StringFormat::Literal));
        }
    }
    Ok(id)
}

/// Einzeiliger Text als Inhaltsstrom-Stück (`BT … ET`) in Helvetica, linke untere Grundlinie bei (x, y).
pub fn text_run(text: &str, size: f32, x: f32, y: f32) -> Vec<u8> {
    let (bytes, _) = to_winansi(text);
    let mut s = format!("BT /PdHelv {} Tf {} {} Td ", num(size), num(x), num(y)).into_bytes();
    s.extend_from_slice(&literal(&bytes));
    s.extend_from_slice(b" Tj ET\n");
    s
}

/// Ellipse als Pfad (vier Bézier-Kurven) im Rechteck.
pub fn ellipse_path(x0: f32, y0: f32, x1: f32, y1: f32) -> String {
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let (rx, ry) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
    let k = 0.552_284_8;
    let (ox, oy) = (rx * k, ry * k);
    let n = num;
    format!(
        "{} {} m {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c h",
        n(cx + rx),
        n(cy),
        n(cx + rx),
        n(cy + oy),
        n(cx + ox),
        n(cy + ry),
        n(cx),
        n(cy + ry),
        n(cx - ox),
        n(cy + ry),
        n(cx - rx),
        n(cy + oy),
        n(cx - rx),
        n(cy),
        n(cx - rx),
        n(cy - oy),
        n(cx - ox),
        n(cy - ry),
        n(cx),
        n(cy - ry),
        n(cx + ox),
        n(cy - ry),
        n(cx + rx),
        n(cy - oy),
        n(cx + rx),
        n(cy)
    )
}

/// `/AP << /N ref >>` an einem Widget/Annotation setzen.
pub fn set_normal_ap(doc: &mut Document, annot: ObjectId, n: Object) {
    if let Some(d) = dict_of_mut(doc, annot) {
        let mut ap = Dictionary::new();
        ap.set("N", n);
        d.set("AP", Object::Dictionary(ap));
    }
}
