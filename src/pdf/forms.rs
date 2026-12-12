//! Formularfelder (AcroForm): lesen, ausfüllen, anlegen – über `lopdf`, mit eigenem Erscheinungsbild je Widget und
//! `/NeedAppearances true` als Netz (Entscheidung D). Text in Helvetica/WinAnsi; Zeichen außerhalb davon bleiben im Wert
//! erhalten, das Erscheinungsbild zeigt sie als `?` (Hinweis an die Oberfläche: `FillReport::lossy`).
//! JavaScript in Feldern (Berechnen, Formatieren) wird nie ausgeführt.

use super::ap::{self, Rgb};
use super::model::{self, PdfRect, as_num, deref, dict_of, dict_of_mut, get, get_dict, get_name, get_rect, page_index};
use super::strings::{decode_text, fits_winansi, helvetica_width, literal, num, object_text, text_object, to_winansi};
use super::{MAX_FIELDS, MAX_TREE_DEPTH, PdfError};
use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat};
use std::collections::{HashMap, HashSet};

/// Bits in `/Ff`.
pub mod ff {
    pub const READ_ONLY: u32 = 1;
    pub const REQUIRED: u32 = 1 << 1;
    pub const MULTILINE: u32 = 1 << 12;
    pub const PASSWORD: u32 = 1 << 13;
    pub const NO_TOGGLE_OFF: u32 = 1 << 14;
    pub const RADIO: u32 = 1 << 15;
    pub const PUSH: u32 = 1 << 16;
    pub const COMBO: u32 = 1 << 17;
    pub const EDIT: u32 = 1 << 18;
    pub const MULTI_SELECT: u32 = 1 << 21;
    pub const COMB: u32 = 1 << 24;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Check,
    Radio,
    Combo,
    List,
    Signature,
    /// Schaltfläche ohne Wert (Aktionen werden nie ausgeführt).
    Push,
}

impl FieldKind {
    pub fn id(self) -> &'static str {
        match self {
            FieldKind::Text => "text",
            FieldKind::Check => "checkbox",
            FieldKind::Radio => "radio",
            FieldKind::Combo => "dropdown",
            FieldKind::List => "list",
            FieldKind::Signature => "signature",
            FieldKind::Push => "button",
        }
    }
}

/// Ein sichtbares Widget eines Felds.
#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    pub id: ObjectId,
    /// Seite (ab 0), falls bekannt.
    pub page: Option<usize>,
    pub rect: PdfRect,
    /// Zustand „an“ (Checkbox/Optionsfeld), z. B. `Yes`.
    pub on_state: Option<String>,
}

/// Ein Feld (Endknoten des Feldbaums).
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub id: ObjectId,
    /// Voller Name (`teil.teil`).
    pub name: String,
    pub kind: FieldKind,
    pub flags: u32,
    /// Text: der Wert; Checkbox/Optionsfeld: gewählter Zustand (leer = aus); Liste: gewählte Exportwerte.
    pub value: Vec<String>,
    /// Auswahl (Exportwert, Anzeige) für Dropdown/Liste; für Optionsfelder die Zustände der Widgets.
    pub options: Vec<(String, String)>,
    pub widgets: Vec<Widget>,
    pub tooltip: Option<String>,
    pub max_len: Option<usize>,
    /// Datumsfeld (Acrobat-Format `AFDate_*` erkannt).
    pub date: bool,
    /// Signaturfeld mit Signatur (`/V`).
    pub signed: bool,
}

impl Field {
    pub fn read_only(&self) -> bool {
        self.flags & ff::READ_ONLY != 0
    }
    pub fn required(&self) -> bool {
        self.flags & ff::REQUIRED != 0
    }
    pub fn multiline(&self) -> bool {
        self.flags & ff::MULTILINE != 0
    }
    pub fn password(&self) -> bool {
        self.flags & ff::PASSWORD != 0
    }
    pub fn multi_select(&self) -> bool {
        self.flags & ff::MULTI_SELECT != 0
    }
    pub fn editable_combo(&self) -> bool {
        self.flags & ff::EDIT != 0
    }
    /// Kann man es ausfüllen? (Signatur- und Schaltflächen nicht.)
    pub fn fillable(&self) -> bool {
        !self.read_only() && !matches!(self.kind, FieldKind::Signature | FieldKind::Push)
    }
}

/// Geerbte Feldattribute beim Abstieg.
#[derive(Clone, Default)]
struct Inh {
    name: String,
    ft: Option<Vec<u8>>,
    ff: Option<u32>,
    v: Option<Object>,
    da: Option<Vec<u8>>,
    q: Option<i64>,
    opt: Option<Object>,
}

/// AcroForm-Wörterbuch.
pub fn acroform(doc: &Document) -> Option<&Dictionary> {
    let cat = model::catalog_id(doc).and_then(|id| dict_of(doc, id))?;
    get_dict(doc, cat, b"AcroForm")
}

/// Zuordnung Annotation → Seite (über die `/Annots` der Seiten; `/P` ist oft falsch oder fehlt).
fn annot_pages(doc: &Document, pages: &[model::PageInfo]) -> HashMap<ObjectId, usize> {
    let mut m = HashMap::new();
    for (i, p) in pages.iter().enumerate() {
        for (id, _) in model::page_annots(doc, p.id) {
            if let Some(id) = id {
                m.entry(id).or_insert(i);
            }
        }
    }
    m
}

/// Alle Felder in Baumreihenfolge (höchstens [`MAX_FIELDS`]).
pub fn fields(doc: &Document) -> Vec<Field> {
    let pages = model::pages(doc);
    fields_with(doc, &pages)
}

pub fn fields_with(doc: &Document, pages: &[model::PageInfo]) -> Vec<Field> {
    let mut out = Vec::new();
    let Some(af) = acroform(doc) else { return out };
    let Some(roots) = get(doc, af, b"Fields").and_then(|o| o.as_array().ok()) else { return out };
    let on_page = annot_pages(doc, pages);
    let index = page_index(pages);
    let mut seen = HashSet::new();
    let mut stack: Vec<(ObjectId, Inh, usize)> = roots.iter().rev().filter_map(|o| o.as_reference().ok()).map(|id| (id, Inh::default(), 0)).collect();
    while let Some((id, inh, depth)) = stack.pop() {
        if out.len() >= MAX_FIELDS || depth > MAX_TREE_DEPTH || !seen.insert(id) {
            continue;
        }
        let Some(d) = dict_of(doc, id) else { continue };
        let part = get(doc, d, b"T").and_then(object_text);
        let name = match (&part, inh.name.is_empty()) {
            (Some(p), true) => p.clone(),
            (Some(p), false) => format!("{}.{}", inh.name, p),
            (None, _) => inh.name.clone(),
        };
        let here = Inh {
            name: name.clone(),
            ft: get_name(doc, d, b"FT").map(|n| n.to_vec()).or(inh.ft.clone()),
            ff: get(doc, d, b"Ff").and_then(|o| o.as_i64().ok()).map(|v| v as u32).or(inh.ff),
            v: get(doc, d, b"V").cloned().or(inh.v.clone()),
            da: get(doc, d, b"DA").and_then(|o| o.as_str().ok()).map(|s| s.to_vec()).or(inh.da.clone()),
            q: get(doc, d, b"Q").and_then(|o| o.as_i64().ok()).or(inh.q),
            opt: get(doc, d, b"Opt").cloned().or(inh.opt.clone()),
        };
        // Kinder: Felder (mit /T) oder Widgets (ohne /T)
        let kids: Vec<ObjectId> = get(doc, d, b"Kids").and_then(|o| o.as_array().ok()).map(|a| a.iter().filter_map(|k| k.as_reference().ok()).collect()).unwrap_or_default();
        let field_kids: Vec<ObjectId> = kids.iter().copied().filter(|k| dict_of(doc, *k).is_some_and(|kd| kd.has(b"T"))).collect();
        if !field_kids.is_empty() {
            for k in field_kids.into_iter().rev() {
                stack.push((k, here.clone(), depth + 1));
            }
            continue;
        }
        // Endfeld: Widgets sind die Kinder oder das Feld selbst
        let widget_ids: Vec<ObjectId> = if kids.is_empty() { vec![id] } else { kids };
        let mut widgets = Vec::new();
        for w in widget_ids {
            let Some(wd) = dict_of(doc, w) else { continue };
            let rect = get_rect(doc, wd, b"Rect").unwrap_or([0.0; 4]);
            let page = on_page.get(&w).copied().or_else(|| wd.get(b"P").ok().and_then(|p| p.as_reference().ok()).and_then(|p| index.get(&p).copied()));
            let on_state = on_state_of(doc, wd);
            widgets.push(Widget { id: w, page, rect, on_state });
        }
        let ffv = here.ff.unwrap_or(0);
        let kind = match here.ft.as_deref() {
            Some(b"Tx") => FieldKind::Text,
            Some(b"Ch") if ffv & ff::COMBO != 0 => FieldKind::Combo,
            Some(b"Ch") => FieldKind::List,
            Some(b"Sig") => FieldKind::Signature,
            Some(b"Btn") if ffv & ff::PUSH != 0 => FieldKind::Push,
            Some(b"Btn") if ffv & ff::RADIO != 0 => FieldKind::Radio,
            Some(b"Btn") => FieldKind::Check,
            _ => continue,
        };
        let opts = choice_options(doc, here.opt.as_ref());
        let options = match kind {
            FieldKind::Combo | FieldKind::List => opts,
            FieldKind::Radio | FieldKind::Check => {
                // Zustände der Widgets; mit /Opt (Exportwerte je Widget) als Anzeige
                let mut v: Vec<(String, String)> = Vec::new();
                for (i, w) in widgets.iter().enumerate() {
                    if let Some(s) = &w.on_state
                        && !v.iter().any(|(e, _)| e == s)
                    {
                        let shown = opts.get(i).map(|(e, _)| e.clone()).unwrap_or_else(|| s.clone());
                        v.push((s.clone(), shown));
                    }
                }
                v
            }
            _ => Vec::new(),
        };
        let value = match (&kind, here.v.as_ref().map(|o| deref(doc, o))) {
            (_, None) => Vec::new(),
            (FieldKind::Check | FieldKind::Radio, Some(Object::Name(n))) => {
                if n.as_slice() == b"Off" { Vec::new() } else { vec![String::from_utf8_lossy(n).into_owned()] }
            }
            (FieldKind::Signature, Some(_)) => Vec::new(),
            (_, Some(Object::Array(a))) => a.iter().filter_map(|o| object_text(deref(doc, o))).collect(),
            (_, Some(o)) => object_text(o).into_iter().collect(),
        };
        let signed = kind == FieldKind::Signature && here.v.as_ref().is_some_and(|v| matches!(deref(doc, v), Object::Dictionary(_)));
        let tooltip = get(doc, d, b"TU").and_then(object_text).filter(|s| !s.is_empty()).map(|s| s.chars().take(500).collect());
        let max_len = get(doc, d, b"MaxLen").and_then(|o| o.as_i64().ok()).filter(|n| *n > 0).map(|n| n as usize);
        let date = kind == FieldKind::Text && is_date_field(doc, d);
        out.push(Field { id, name, kind, flags: ffv, value, options, widgets, tooltip, max_len, date, signed });
    }
    out
}

/// Zustand „an“ eines Widgets: der Schlüssel in `/AP /N` (bzw. `/D`), der nicht `Off` ist.
fn on_state_of(doc: &Document, wd: &Dictionary) -> Option<String> {
    let apd = get_dict(doc, wd, b"AP")?;
    for key in [b"N".as_slice(), b"D"] {
        if let Some(Object::Dictionary(states)) = get(doc, apd, key) {
            for (k, _) in states.iter() {
                if k.as_slice() != b"Off" {
                    return Some(String::from_utf8_lossy(k).into_owned());
                }
            }
        }
    }
    None
}

/// `/Opt` einer Auswahl: Einträge `(export)` oder `[(export) (anzeige)]`.
fn choice_options(doc: &Document, opt: Option<&Object>) -> Vec<(String, String)> {
    let Some(Object::Array(a)) = opt.map(|o| deref(doc, o)) else { return Vec::new() };
    a.iter()
        .take(10_000)
        .filter_map(|o| match deref(doc, o) {
            Object::Array(pair) if pair.len() >= 2 => Some((object_text(deref(doc, &pair[0]))?, object_text(deref(doc, &pair[1]))?)),
            other => object_text(other).map(|s| (s.clone(), s)),
        })
        .collect()
}

/// Datumsfeld nach Acrobat-Art (`/AA /F` bzw. `/K` mit `AFDate_…`)?
fn is_date_field(doc: &Document, d: &Dictionary) -> bool {
    let Some(aa) = get_dict(doc, d, b"AA") else { return false };
    [b"F".as_slice(), b"K"].iter().any(|k| {
        get_dict(doc, aa, k).and_then(|a| get(doc, a, b"JS")).is_some_and(|js| match js {
            Object::String(s, _) => decode_text(s).contains("AFDate_"),
            Object::Stream(st) => String::from_utf8_lossy(&st.decompressed_content().unwrap_or_else(|_| st.content.clone())).contains("AFDate_"),
            _ => false,
        })
    })
}

/// Zahl der Signaturen (Signaturfelder mit Wert). > 0 = signiertes Dokument (Warnbanner, Speichern nur als neue Datei).
pub fn signature_count(doc: &Document) -> usize {
    fields(doc).iter().filter(|f| f.signed).count()
}

/// Neuer Wert eines Felds.
#[derive(Clone, Debug, PartialEq)]
pub enum FillValue {
    /// Text (Textfeld, editierbares Dropdown).
    Text(String),
    /// Checkbox an/aus.
    Check(bool),
    /// Optionsfeld: Zustand (Exportwert) oder leer = keins.
    Radio(String),
    /// Dropdown/Liste: gewählte Exportwerte (oder Anzeigetexte).
    Choice(Vec<String>),
}

/// Ergebnis des Ausfüllens.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FillReport {
    /// Zeichen, die Helvetica nicht kann, erscheinen als `?` (der Wert selbst ist vollständig).
    pub lossy: bool,
    /// Text wurde auf `/MaxLen` gekürzt.
    pub truncated: bool,
}

/// Feld nach Namen suchen.
pub fn find<'a>(fields: &'a [Field], name: &str) -> Option<&'a Field> {
    fields.iter().find(|f| f.name == name)
}

/// Wert setzen und Erscheinungsbilder neu erzeugen.
pub fn fill(doc: &mut Document, name: &str, value: FillValue) -> Result<FillReport, PdfError> {
    let all = fields(doc);
    let f = find(&all, name).cloned().ok_or_else(|| PdfError::NotFound(name.to_string()))?;
    if f.read_only() {
        return Err(PdfError::ReadOnly(name.to_string()));
    }
    let mut report = FillReport::default();
    let da = field_da(doc, f.id);
    match (f.kind, value) {
        (FieldKind::Text, FillValue::Text(t)) => {
            let mut t: String = t.chars().take(super::MAX_TEXT_CHARS).collect();
            if !f.multiline() {
                t = t.replace("\r\n", " ").replace(['\r', '\n'], " ");
            }
            if let Some(m) = f.max_len
                && t.chars().count() > m
            {
                t = t.chars().take(m).collect();
                report.truncated = true;
            }
            report.lossy = !fits_winansi(&t);
            set_field_value(doc, f.id, text_object(&t));
            for w in &f.widgets {
                let shown = if f.password() { "*".repeat(t.chars().count()) } else { t.clone() };
                text_ap(doc, w, &shown, &da, field_q(doc, f.id), f.multiline())?;
            }
        }
        (FieldKind::Check, FillValue::Check(on)) => {
            let state = f.widgets.iter().find_map(|w| w.on_state.clone()).unwrap_or_else(|| "Yes".into());
            let v = if on { state.clone() } else { "Off".into() };
            set_field_value(doc, f.id, Object::Name(v.as_bytes().to_vec()));
            for w in &f.widgets {
                ensure_check_ap(doc, w, false)?;
                let s = if on { w.on_state.clone().unwrap_or_else(|| state.clone()) } else { "Off".into() };
                set_as(doc, w.id, &s);
            }
        }
        (FieldKind::Radio, FillValue::Radio(choice)) | (FieldKind::Check, FillValue::Radio(choice)) => {
            let choice = if choice.is_empty() || choice == "Off" {
                String::new()
            } else {
                // Exportwert oder Anzeige zulassen
                f.options.iter().find(|(e, s)| *e == choice || *s == choice).map(|(e, _)| e.clone()).ok_or_else(|| PdfError::Invalid(choice.clone()))?
            };
            let v = if choice.is_empty() { "Off".to_string() } else { choice.clone() };
            set_field_value(doc, f.id, Object::Name(v.as_bytes().to_vec()));
            for w in &f.widgets {
                ensure_check_ap(doc, w, f.kind == FieldKind::Radio)?;
                let s = if !choice.is_empty() && w.on_state.as_deref() == Some(choice.as_str()) { choice.clone() } else { "Off".into() };
                set_as(doc, w.id, &s);
            }
        }
        (FieldKind::Combo | FieldKind::List, FillValue::Choice(sel)) => fill_choice(doc, &f, sel, &da, &mut report)?,
        (FieldKind::Combo | FieldKind::List, FillValue::Text(t)) => fill_choice(doc, &f, if t.is_empty() { Vec::new() } else { vec![t] }, &da, &mut report)?,
        (k, v) => return Err(PdfError::Invalid(format!("{} cannot take {:?}", k.id(), v))),
    }
    set_need_appearances(doc)?;
    Ok(report)
}

fn fill_choice(doc: &mut Document, f: &Field, sel: Vec<String>, da: &Da, report: &mut FillReport) -> Result<(), PdfError> {
    let mut chosen: Vec<String> = Vec::new();
    for s in sel {
        match f.options.iter().find(|(e, d)| *e == s || *d == s) {
            Some((e, _)) => chosen.push(e.clone()),
            None if f.kind == FieldKind::Combo && f.editable_combo() => chosen.push(s.chars().take(super::MAX_TEXT_CHARS).collect()),
            None => return Err(PdfError::Invalid(s)),
        }
    }
    chosen.dedup();
    if chosen.len() > 1 && !(f.kind == FieldKind::List && f.multi_select()) {
        return Err(PdfError::Invalid("only one value allowed".into()));
    }
    let v = match chosen.len() {
        0 => Object::Null,
        1 => text_object(&chosen[0]),
        _ => Object::Array(chosen.iter().map(|s| text_object(s)).collect()),
    };
    if matches!(v, Object::Null) {
        if let Some(d) = dict_of_mut(doc, f.id) {
            d.remove(b"V");
            d.remove(b"I");
        }
    } else {
        set_field_value(doc, f.id, v);
        let idx: Vec<Object> = chosen.iter().filter_map(|c| f.options.iter().position(|(e, _)| e == c)).map(|i| Object::Integer(i as i64)).collect();
        if let Some(d) = dict_of_mut(doc, f.id) {
            if idx.is_empty() {
                d.remove(b"I");
            } else {
                d.set("I", Object::Array(idx));
            }
        }
    }
    report.lossy = chosen.iter().any(|c| !fits_winansi(c));
    for w in &f.widgets {
        if f.kind == FieldKind::Combo {
            let shown = chosen.first().map(|c| f.options.iter().find(|(e, _)| e == c).map(|(_, d)| d.clone()).unwrap_or_else(|| c.clone())).unwrap_or_default();
            text_ap(doc, w, &shown, da, field_q(doc, f.id), false)?;
        } else {
            list_ap(doc, w, f, &chosen, da)?;
        }
    }
    Ok(())
}

fn set_field_value(doc: &mut Document, id: ObjectId, v: Object) {
    if let Some(d) = dict_of_mut(doc, id) {
        d.set("V", v);
    }
}

fn set_as(doc: &mut Document, w: ObjectId, state: &str) {
    if let Some(d) = dict_of_mut(doc, w) {
        d.set("AS", Object::Name(state.as_bytes().to_vec()));
    }
}

/// `/NeedAppearances true` im AcroForm.
pub fn set_need_appearances(doc: &mut Document) -> Result<(), PdfError> {
    let id = ap::ensure_acroform(doc)?;
    if let Some(a) = dict_of_mut(doc, id) {
        a.set("NeedAppearances", true);
    }
    Ok(())
}

/// Ausrichtung `/Q` (geerbt vom Feld oder AcroForm).
fn field_q(doc: &Document, id: ObjectId) -> i64 {
    let mut cur = Some(id);
    for _ in 0..MAX_TREE_DEPTH {
        let Some(d) = cur.and_then(|i| dict_of(doc, i)) else { break };
        if let Some(q) = get(doc, d, b"Q").and_then(|o| o.as_i64().ok()) {
            return q;
        }
        cur = d.get(b"Parent").ok().and_then(|p| p.as_reference().ok());
    }
    acroform(doc).and_then(|a| get(doc, a, b"Q")).and_then(|o| o.as_i64().ok()).unwrap_or(0)
}

/// Standard-Erscheinung `/DA`: Schriftgröße (0 = automatisch) und Farbe.
#[derive(Clone, Debug, PartialEq)]
pub struct Da {
    pub size: f32,
    pub color: Rgb,
}

/// `/DA` lesen (Feld, Eltern, AcroForm) und deuten: `/Name size Tf` und `g`/`rg`/`k`.
pub fn field_da(doc: &Document, id: ObjectId) -> Da {
    let mut s: Option<Vec<u8>> = None;
    let mut cur = Some(id);
    for _ in 0..MAX_TREE_DEPTH {
        let Some(d) = cur.and_then(|i| dict_of(doc, i)) else { break };
        if let Some(v) = get(doc, d, b"DA").and_then(|o| o.as_str().ok()) {
            s = Some(v.to_vec());
            break;
        }
        cur = d.get(b"Parent").ok().and_then(|p| p.as_reference().ok());
    }
    let s = s.or_else(|| acroform(doc).and_then(|a| get(doc, a, b"DA")).and_then(|o| o.as_str().ok()).map(|v| v.to_vec())).unwrap_or_default();
    parse_da(&String::from_utf8_lossy(&s))
}

pub fn parse_da(s: &str) -> Da {
    let toks: Vec<&str> = s.split_whitespace().collect();
    let mut da = Da { size: 0.0, color: [0.0; 3] };
    for (i, t) in toks.iter().enumerate() {
        let n = |k: usize| toks.get(i.wrapping_sub(k)).and_then(|v| v.parse::<f32>().ok());
        match *t {
            "Tf" => da.size = n(1).filter(|v| v.is_finite() && *v >= 0.0 && *v < 1000.0).unwrap_or(0.0),
            "g" => {
                let g = n(1).unwrap_or(0.0).clamp(0.0, 1.0);
                da.color = [g, g, g];
            }
            "rg" => da.color = [n(3).unwrap_or(0.0).clamp(0.0, 1.0), n(2).unwrap_or(0.0).clamp(0.0, 1.0), n(1).unwrap_or(0.0).clamp(0.0, 1.0)],
            "k" => {
                let (c, m, y, kk) = (n(4).unwrap_or(0.0), n(3).unwrap_or(0.0), n(2).unwrap_or(0.0), n(1).unwrap_or(0.0));
                da.color = [(1.0 - c) * (1.0 - kk), (1.0 - m) * (1.0 - kk), (1.0 - y) * (1.0 - kk)].map(|v| v.clamp(0.0, 1.0));
            }
            _ => {}
        }
    }
    da
}

/// Größe eines Widgets (Breite, Höhe), bei `/MK /R` 90/270 vertauscht.
fn widget_size(doc: &Document, w: &Widget) -> (f32, f32) {
    let (wd, ht) = (w.rect[2] - w.rect[0], w.rect[3] - w.rect[1]);
    let rot = dict_of(doc, w.id).and_then(|d| get_dict(doc, d, b"MK")).and_then(|mk| get(doc, mk, b"R")).and_then(as_num).unwrap_or(0.0) as i64;
    if model::norm_rotate(rot) % 180 == 90 { (ht.max(1.0), wd.max(1.0)) } else { (wd.max(1.0), ht.max(1.0)) }
}

/// Rahmen/Hintergrund aus `/MK` (`/BG`, `/BC`) als Inhaltsstrom.
fn mk_box(doc: &Document, w: &Widget, width: f32, height: f32) -> String {
    let mut s = String::new();
    let Some(mk) = dict_of(doc, w.id).and_then(|d| get_dict(doc, d, b"MK")) else { return s };
    let color = |key: &[u8]| -> Option<Rgb> {
        let a = get(doc, mk, key)?.as_array().ok()?;
        let v: Vec<f32> = a.iter().filter_map(|o| as_num(deref(doc, o))).collect();
        match v.len() {
            1 => Some([v[0]; 3]),
            3 => Some([v[0], v[1], v[2]]),
            4 => Some([(1.0 - v[0]) * (1.0 - v[3]), (1.0 - v[1]) * (1.0 - v[3]), (1.0 - v[2]) * (1.0 - v[3])]),
            _ => None,
        }
    };
    if let Some(bg) = color(b"BG") {
        s.push_str(&format!("{} 0 0 {} {} re f\n", ap::rgb_fill(bg), num(width), num(height)));
    }
    if let Some(bc) = color(b"BC") {
        s.push_str(&format!("{} 1 w 0.5 0.5 {} {} re S\n", ap::rgb_stroke(bc), num(width - 1.0), num(height - 1.0)));
    }
    s
}

/// Zeilen für ein mehrzeiliges Feld umbrechen (Wörter, sonst hart), Breite in Punkten.
pub fn wrap_lines(text: &str, size: f32, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let max = (width / size.max(1.0) * 1000.0).max(1.0);
    for para in text.split('\n') {
        let para = para.trim_end_matches('\r');
        let mut cur = String::new();
        for word in para.split(' ') {
            let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if helvetica_width(&to_winansi(&cand).0) <= max || cur.is_empty() && helvetica_width(&to_winansi(word).0) <= max {
                cur = cand;
                continue;
            }
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            // Wort länger als die Zeile: hart teilen
            let mut part = String::new();
            for c in word.chars() {
                let t = format!("{part}{c}");
                if helvetica_width(&to_winansi(&t).0) > max && !part.is_empty() {
                    lines.push(std::mem::take(&mut part));
                    part.push(c);
                } else {
                    part = t;
                }
            }
            cur = part;
        }
        lines.push(cur);
        if lines.len() > 2000 {
            break;
        }
    }
    lines
}

/// Erscheinungsbild eines Textfelds (bzw. Dropdowns) erzeugen und setzen.
fn text_ap(doc: &mut Document, w: &Widget, text: &str, da: &Da, q: i64, multiline: bool) -> Result<(), PdfError> {
    let (wd, ht) = widget_size(doc, w);
    let pad = 2.0;
    let mut c = mk_box(doc, w, wd, ht).into_bytes();
    c.extend_from_slice(format!("/Tx BMC q {} {} {} {} re W n {}\n", num(1.0), num(1.0), num(wd - 2.0), num(ht - 2.0), ap::rgb_fill(da.color)).as_bytes());
    if multiline {
        let size = if da.size > 0.0 { da.size } else { 10.0f32.min(ht - 2.0 * pad).max(4.0) };
        let lead = size * 1.15;
        let mut y = ht - pad - size;
        for line in wrap_lines(text, size, wd - 2.0 * pad) {
            if y < -size {
                break;
            }
            let x = align_x(&line, size, wd, pad, q);
            c.extend_from_slice(&ap::text_run(&line, size, x, y));
            y -= lead;
        }
    } else {
        let (bytes, _) = to_winansi(text);
        let mut size = if da.size > 0.0 { da.size } else { ((ht - 2.0 * pad) * 0.75).clamp(4.0, 12.0) };
        if da.size <= 0.0 {
            // automatisch: so groß wie möglich, aber in die Breite passend
            let tw = helvetica_width(&bytes) / 1000.0 * size;
            if tw > wd - 2.0 * pad && tw > 0.0 {
                size = (size * (wd - 2.0 * pad) / tw).max(4.0);
            }
        }
        let y = ((ht - size * 0.78) / 2.0).max(pad / 2.0);
        let x = align_x(text, size, wd, pad, q);
        let mut s = format!("BT /PdHelv {} Tf {} {} Td ", num(size), num(x), num(y)).into_bytes();
        s.extend_from_slice(&literal(&bytes));
        s.extend_from_slice(b" Tj ET\n");
        c.extend_from_slice(&s);
    }
    c.extend_from_slice(b"Q EMC\n");
    let res = ap::font_resources(doc, true, false);
    let xo = ap::form_xobject(doc, wd, ht, res, c);
    ap::set_normal_ap(doc, w.id, Object::Reference(xo));
    Ok(())
}

fn align_x(text: &str, size: f32, wd: f32, pad: f32, q: i64) -> f32 {
    let tw = helvetica_width(&to_winansi(text).0) / 1000.0 * size;
    match q {
        1 => ((wd - tw) / 2.0).max(pad),
        2 => (wd - pad - tw).max(pad),
        _ => pad,
    }
}

/// Erscheinungsbild einer Liste: Einträge, gewählte farbig hinterlegt.
fn list_ap(doc: &mut Document, w: &Widget, f: &Field, chosen: &[String], da: &Da) -> Result<(), PdfError> {
    let (wd, ht) = widget_size(doc, w);
    let size = if da.size > 0.0 { da.size } else { 10.0 };
    let lead = size * 1.2;
    let mut c = mk_box(doc, w, wd, ht).into_bytes();
    c.extend_from_slice(format!("/Tx BMC q 1 1 {} {} re W n\n", num(wd - 2.0), num(ht - 2.0)).as_bytes());
    let mut y = ht - 1.0;
    for (e, shown) in &f.options {
        if y < 0.0 {
            break;
        }
        let sel = chosen.contains(e);
        if sel {
            c.extend_from_slice(format!("0.6 0.75 0.95 rg 1 {} {} {} re f\n", num(y - lead), num(wd - 2.0), num(lead)).as_bytes());
        }
        c.extend_from_slice(format!("{}\n", ap::rgb_fill(da.color)).as_bytes());
        c.extend_from_slice(&ap::text_run(shown, size, 2.0, y - size));
        y -= lead;
    }
    c.extend_from_slice(b"Q EMC\n");
    let res = ap::font_resources(doc, true, false);
    let xo = ap::form_xobject(doc, wd, ht, res, c);
    ap::set_normal_ap(doc, w.id, Object::Reference(xo));
    Ok(())
}

/// Checkbox/Optionsfeld: fehlt das Erscheinungsbild für „an“/„aus“, eins erzeugen (Häkchen bzw. Punkt).
fn ensure_check_ap(doc: &mut Document, w: &Widget, radio: bool) -> Result<(), PdfError> {
    if w.on_state.is_some() {
        return Ok(());
    }
    let state = "Yes";
    let (on, off) = check_streams(doc, w, radio);
    if let Some(d) = dict_of_mut(doc, w.id) {
        let mut n = Dictionary::new();
        n.set(state, Object::Reference(on));
        n.set("Off", Object::Reference(off));
        let mut apd = Dictionary::new();
        apd.set("N", Object::Dictionary(n));
        d.set("AP", Object::Dictionary(apd));
    }
    Ok(())
}

/// Ströme „an“ und „aus“ für Checkbox (Häkchen aus ZapfDingbats) bzw. Optionsfeld (Punkt im Kreis).
fn check_streams(doc: &mut Document, w: &Widget, radio: bool) -> (ObjectId, ObjectId) {
    let (wd, ht) = widget_size(doc, w);
    let frame = mk_box(doc, w, wd, ht);
    let s = wd.min(ht);
    let off_c = if radio {
        format!("{frame}0 G 0.8 w {} S\n", ap::ellipse_path(0.5, 0.5, s - 0.5, s - 0.5))
    } else if frame.is_empty() {
        format!("0 G 0.8 w 0.4 0.4 {} {} re S\n", num(wd - 0.8), num(ht - 0.8))
    } else {
        frame.clone()
    };
    let on_c = if radio {
        let r = s * 0.25;
        format!("{off_c}0 g {} f\n", ap::ellipse_path(s / 2.0 - r, s / 2.0 - r, s / 2.0 + r, s / 2.0 + r))
    } else {
        let size = (ht * 0.8).max(4.0);
        format!("{off_c}0 g BT /PdZaDb {} Tf {} {} Td (4) Tj ET\n", num(size), num((wd - size * 0.846) / 2.0), num((ht - size * 0.7) / 2.0))
    };
    let res_on = ap::font_resources(doc, false, !radio);
    let on = ap::form_xobject(doc, wd, ht, res_on, on_c.into_bytes());
    let off = ap::form_xobject(doc, wd, ht, Dictionary::new(), off_c.into_bytes());
    (on, off)
}

/// Art eines neuen Felds (Entscheidung C: Text ein-/mehrzeilig, Checkbox, Optionsfeld-Gruppe, Dropdown, Liste, Datum,
/// Signaturfeld).
#[derive(Clone, Debug, PartialEq)]
pub enum NewKind {
    Text { multiline: bool },
    Check,
    /// Optionsfeld-Gruppe: Optionen untereinander im Rechteck, je Option ein Widget mit Beschriftung.
    Radio { options: Vec<String> },
    Combo { options: Vec<String>, editable: bool },
    List { options: Vec<String>, multi: bool },
    /// Textfeld mit Datumsformat `yyyy-mm-dd` (Acrobat-Standardaktionen `AFDate_*`; hier nie ausgeführt).
    Date,
    Signature,
}

/// Neues Feld.
#[derive(Clone, Debug, PartialEq)]
pub struct NewField {
    pub name: String,
    pub kind: NewKind,
    /// Seite ab 0.
    pub page: usize,
    pub rect: PdfRect,
    pub tooltip: Option<String>,
    pub required: bool,
}

/// Gültiger Feldname: nicht leer, ohne Punkt (Hierarchie), höchstens 200 Zeichen, keine Steuerzeichen.
pub fn valid_name(n: &str) -> bool {
    let n = n.trim();
    !n.is_empty() && n.chars().count() <= 200 && !n.contains('.') && !n.chars().any(char::is_control)
}

/// Feld anlegen (mit Widget(s) auf der Seite und Erscheinungsbild). Liefert das Feldobjekt.
pub fn add_field(doc: &mut Document, nf: &NewField) -> Result<ObjectId, PdfError> {
    let name = nf.name.trim().to_string();
    if !valid_name(&name) {
        return Err(PdfError::Invalid(format!("field name {name:?}")));
    }
    if fields(doc).iter().any(|f| f.name == name || f.name.starts_with(&format!("{name}."))) {
        return Err(PdfError::Invalid(format!("field {name:?} exists")));
    }
    let pages = model::pages(doc);
    let page = pages.get(nf.page).ok_or_else(|| PdfError::NotFound(format!("page {}", nf.page + 1)))?.clone();
    let rect = model::norm_rect(nf.rect);
    if rect[2] - rect[0] < 4.0 || rect[3] - rect[1] < 4.0 {
        return Err(PdfError::Invalid("field too small".into()));
    }
    let af = ap::ensure_acroform(doc)?;
    let mut fd = Dictionary::new();
    fd.set("T", text_object(&name));
    if let Some(t) = nf.tooltip.as_ref().filter(|t| !t.trim().is_empty()) {
        fd.set("TU", text_object(t));
    }
    let mut flags = if nf.required { ff::REQUIRED } else { 0 };
    let da = |size: &str| Object::String(format!("/Helv {size} Tf 0 g").into_bytes(), StringFormat::Literal);
    let mut widget_rects: Vec<(PdfRect, Option<String>)> = vec![(rect, None)];
    let mut options: Vec<String> = Vec::new();
    match &nf.kind {
        NewKind::Text { multiline } => {
            fd.set("FT", Object::Name(b"Tx".to_vec()));
            if *multiline {
                flags |= ff::MULTILINE;
            }
            fd.set("DA", da(if *multiline { "10" } else { "0" }));
        }
        NewKind::Date => {
            fd.set("FT", Object::Name(b"Tx".to_vec()));
            fd.set("DA", da("0"));
            let js = |s: &str| {
                let mut a = Dictionary::new();
                a.set("S", Object::Name(b"JavaScript".to_vec()));
                a.set("JS", Object::String(s.as_bytes().to_vec(), StringFormat::Literal));
                Object::Dictionary(a)
            };
            let mut aa = Dictionary::new();
            aa.set("F", js("AFDate_FormatEx(\"yyyy-mm-dd\");"));
            aa.set("K", js("AFDate_KeystrokeEx(\"yyyy-mm-dd\");"));
            fd.set("AA", Object::Dictionary(aa));
            if nf.tooltip.is_none() {
                fd.set("TU", text_object("yyyy-mm-dd"));
            }
        }
        NewKind::Check => {
            fd.set("FT", Object::Name(b"Btn".to_vec()));
            fd.set("V", Object::Name(b"Off".to_vec()));
            fd.set("DA", Object::String(b"/ZaDb 0 Tf 0 g".to_vec(), StringFormat::Literal));
        }
        NewKind::Radio { options: opts } => {
            let opts: Vec<String> = clean_options(opts);
            if opts.is_empty() {
                return Err(PdfError::Invalid("no options".into()));
            }
            fd.set("FT", Object::Name(b"Btn".to_vec()));
            flags |= ff::RADIO | ff::NO_TOGGLE_OFF;
            fd.set("V", Object::Name(b"Off".to_vec()));
            // Optionen untereinander, je Zeile gleich hoch
            let h = (rect[3] - rect[1]) / opts.len() as f32;
            widget_rects = opts.iter().enumerate().map(|(i, o)| ([rect[0], rect[3] - h * (i as f32 + 1.0), rect[2], rect[3] - h * i as f32], Some(o.clone()))).collect();
            options = opts;
        }
        NewKind::Combo { options: opts, editable } => {
            fd.set("FT", Object::Name(b"Ch".to_vec()));
            flags |= ff::COMBO | if *editable { ff::EDIT } else { 0 };
            options = clean_options(opts);
            fd.set("Opt", Object::Array(options.iter().map(|o| text_object(o)).collect()));
            fd.set("DA", da("0"));
        }
        NewKind::List { options: opts, multi } => {
            fd.set("FT", Object::Name(b"Ch".to_vec()));
            if *multi {
                flags |= ff::MULTI_SELECT;
            }
            options = clean_options(opts);
            fd.set("Opt", Object::Array(options.iter().map(|o| text_object(o)).collect()));
            fd.set("DA", da("10"));
        }
        NewKind::Signature => {
            fd.set("FT", Object::Name(b"Sig".to_vec()));
        }
    }
    if flags != 0 {
        fd.set("Ff", Object::Integer(flags as i64));
    }
    let field_id = doc.add_object(Object::Dictionary(Dictionary::new()));
    let mut widget_ids = Vec::new();
    let single = widget_rects.len() == 1 && !matches!(nf.kind, NewKind::Radio { .. });
    for (r, state) in &widget_rects {
        let mut wd = if single { fd.clone() } else { Dictionary::new() };
        wd.set("Type", Object::Name(b"Annot".to_vec()));
        wd.set("Subtype", Object::Name(b"Widget".to_vec()));
        wd.set("Rect", Object::Array(r.iter().map(|v| Object::Real(*v)).collect()));
        wd.set("F", 4);
        wd.set("P", Object::Reference(page.id));
        let mut mk = Dictionary::new();
        mk.set("BC", Object::Array(vec![Object::Real(0.45), Object::Real(0.45), Object::Real(0.45)]));
        if !matches!(nf.kind, NewKind::Radio { .. } | NewKind::Check) {
            mk.set("BG", Object::Array(vec![Object::Real(0.93), Object::Real(0.95), Object::Real(1.0)]));
        }
        wd.set("MK", Object::Dictionary(mk));
        if !single {
            wd.set("Parent", Object::Reference(field_id));
        }
        let wid = if single { field_id } else { doc.add_object(Object::Dictionary(Dictionary::new())) };
        if let Some(o) = doc.objects.get_mut(&wid) {
            *o = Object::Dictionary(wd);
        }
        widget_ids.push((wid, *r, state.clone()));
    }
    if !single {
        fd.set("Kids", Object::Array(widget_ids.iter().map(|(id, _, _)| Object::Reference(*id)).collect()));
        if let Some(o) = doc.objects.get_mut(&field_id) {
            *o = Object::Dictionary(fd);
        }
    }
    // Widgets in /Annots der Seite, Feld in /Fields
    for (wid, _, _) in &widget_ids {
        add_to_annots(doc, page.id, *wid)?;
    }
    if let Some(a) = dict_of_mut(doc, af) {
        match a.get_mut(b"Fields") {
            Ok(Object::Array(v)) => v.push(Object::Reference(field_id)),
            _ => a.set("Fields", Object::Array(vec![Object::Reference(field_id)])),
        }
    }
    // Fields könnte indirekt sein
    if let Some(Object::Reference(fid)) = dict_of(doc, af).and_then(|a| a.get(b"Fields").ok()).cloned()
        && let Some(Object::Array(v)) = doc.objects.get_mut(&fid)
    {
        v.push(Object::Reference(field_id));
    }
    // Erscheinungsbilder
    let daf = field_da(doc, field_id);
    for (wid, r, state) in &widget_ids {
        let w = Widget { id: *wid, page: Some(nf.page), rect: *r, on_state: None };
        match &nf.kind {
            NewKind::Check => {
                ensure_check_ap(doc, &w, false)?;
                set_as(doc, *wid, "Off");
            }
            NewKind::Radio { .. } => {
                let st = state.clone().unwrap_or_default();
                radio_ap_labeled(doc, &w, &st)?;
                set_as(doc, *wid, "Off");
            }
            NewKind::List { .. } => {
                let f = Field { id: field_id, name: name.clone(), kind: FieldKind::List, flags, value: vec![], options: options.iter().map(|o| (o.clone(), o.clone())).collect(), widgets: vec![], tooltip: None, max_len: None, date: false, signed: false };
                list_ap(doc, &w, &f, &[], &daf)?;
            }
            NewKind::Signature => signature_ap(doc, &w)?,
            _ => text_ap(doc, &w, "", &daf, 0, matches!(nf.kind, NewKind::Text { multiline: true }))?,
        }
    }
    set_need_appearances(doc)?;
    Ok(field_id)
}

/// Optionen bereinigen: getrimmt, ohne leere und doppelte, höchstens 500, ohne Punkte im Zustandsnamen-Sinn.
fn clean_options(v: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for o in v {
        let o: String = o.trim().chars().filter(|c| !c.is_control()).take(200).collect();
        if !o.is_empty() && !out.contains(&o) {
            out.push(o);
        }
        if out.len() >= 500 {
            break;
        }
    }
    out
}

/// Optionsfeld mit Kreis links und Beschriftung rechts (Zustand = Name der Option).
fn radio_ap_labeled(doc: &mut Document, w: &Widget, state: &str) -> Result<(), PdfError> {
    let (wd, ht) = widget_size(doc, w);
    let s = (ht - 2.0).min(14.0).max(4.0);
    let y0 = (ht - s) / 2.0;
    let circle = ap::ellipse_path(1.0, y0, 1.0 + s, y0 + s);
    let label = ap::text_run(state, (s * 0.8).max(4.0), s + 5.0, y0 + s * 0.2);
    let mut off = format!("0 G 0.8 w {circle} S\n0 g\n").into_bytes();
    off.extend_from_slice(&label);
    let r = s * 0.25;
    let mut on = off.clone();
    on.extend_from_slice(format!("0 g {} f\n", ap::ellipse_path(1.0 + s / 2.0 - r, y0 + s / 2.0 - r, 1.0 + s / 2.0 + r, y0 + s / 2.0 + r)).as_bytes());
    let res1 = ap::font_resources(doc, true, false);
    let res2 = ap::font_resources(doc, true, false);
    let on_id = ap::form_xobject(doc, wd, ht, res1, on);
    let off_id = ap::form_xobject(doc, wd, ht, res2, off);
    if let Some(d) = dict_of_mut(doc, w.id) {
        let mut n = Dictionary::new();
        n.set(state.as_bytes().to_vec(), Object::Reference(on_id));
        n.set("Off", Object::Reference(off_id));
        let mut apd = Dictionary::new();
        apd.set("N", Object::Dictionary(n));
        d.set("AP", Object::Dictionary(apd));
    }
    Ok(())
}

/// Leeres Signaturfeld: Rahmen und Linie.
fn signature_ap(doc: &mut Document, w: &Widget) -> Result<(), PdfError> {
    let (wd, ht) = widget_size(doc, w);
    let mut c = format!("0.97 0.97 0.9 rg 0 0 {} {} re f 0.45 G 0.8 w 0.4 0.4 {} {} re S 0.3 G 4 {} m {} {} l S\n", num(wd), num(ht), num(wd - 0.8), num(ht - 0.8), num(ht * 0.25), num(wd - 4.0), num(ht * 0.25)).into_bytes();
    c.extend_from_slice(b"0.5 g\n");
    c.extend_from_slice(&ap::text_run("Signature", (ht * 0.2).clamp(5.0, 9.0), 4.0, ht * 0.25 + 3.0));
    let res = ap::font_resources(doc, true, false);
    let xo = ap::form_xobject(doc, wd, ht, res, c);
    ap::set_normal_ap(doc, w.id, Object::Reference(xo));
    Ok(())
}

/// Annotation in `/Annots` der Seite eintragen (Array wird angelegt; indirektes Array wird geändert).
pub fn add_to_annots(doc: &mut Document, page: ObjectId, annot: ObjectId) -> Result<(), PdfError> {
    let annots = dict_of(doc, page).and_then(|p| p.get(b"Annots").ok()).cloned();
    match annots {
        Some(Object::Reference(aid)) => match doc.objects.get_mut(&aid) {
            Some(Object::Array(v)) => v.push(Object::Reference(annot)),
            _ => return Err(PdfError::Parse("Annots".into())),
        },
        Some(Object::Array(mut v)) => {
            v.push(Object::Reference(annot));
            dict_of_mut(doc, page).ok_or_else(|| PdfError::NotFound("page".into()))?.set("Annots", Object::Array(v));
        }
        _ => dict_of_mut(doc, page).ok_or_else(|| PdfError::NotFound("page".into()))?.set("Annots", Object::Array(vec![Object::Reference(annot)])),
    }
    Ok(())
}

/// Ein Feld samt Widgets entfernen (aus `/Fields`, Eltern-`/Kids` und den `/Annots` der Seiten).
pub fn remove_field(doc: &mut Document, name: &str) -> Result<(), PdfError> {
    let all = fields(doc);
    let f = find(&all, name).cloned().ok_or_else(|| PdfError::NotFound(name.to_string()))?;
    let mut gone: HashSet<ObjectId> = f.widgets.iter().map(|w| w.id).collect();
    gone.insert(f.id);
    super::annots::remove_refs(doc, &gone);
    Ok(())
}
