//! Seiten verwalten über `lopdf`: drehen, löschen, umordnen, aus einem anderen PDF einfügen, herauslösen. Der Seitenbaum
//! wird dabei flach neu gebaut (geerbte Attribute wandern auf die Seiten). Gelöschte Seiten verschwinden vollständig:
//! Formularfelder darauf werden entfernt, Verweise (Lesezeichen, Links, benannte Ziele) zeigen ins Leere, und beim
//! Speichern fällt alles Unerreichbare weg ([`super::save`]).

use super::model::{self, catalog_id, deref, dict_of, dict_of_mut};
use super::{PdfError, annots, forms};
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::{HashMap, HashSet};

/// Geerbte Seitenattribute (Resources, MediaBox, CropBox, Rotate) auf jede Seite schreiben.
fn materialize_inherited(doc: &mut Document, pages: &[ObjectId]) {
    const KEYS: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];
    for &p in pages {
        let mut found: Vec<(&[u8], Object)> = Vec::new();
        let Some(d) = dict_of(doc, p) else { continue };
        let mut missing: Vec<&[u8]> = KEYS.iter().copied().filter(|k| !d.has(k)).collect();
        let mut cur = d.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        let mut seen = HashSet::new();
        while let Some(pid) = cur {
            if missing.is_empty() || !seen.insert(pid) || seen.len() > super::MAX_TREE_DEPTH {
                break;
            }
            let Some(pd) = dict_of(doc, pid) else { break };
            missing.retain(|k| match pd.get(k) {
                Ok(v) => {
                    found.push((k, v.clone()));
                    false
                }
                Err(_) => true,
            });
            cur = pd.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        }
        if let Some(d) = dict_of_mut(doc, p) {
            for (k, v) in found {
                d.set(k.to_vec(), v);
            }
            if !d.has(b"MediaBox") {
                d.set("MediaBox", Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]));
            }
        }
    }
}

/// Wurzel des Seitenbaums.
fn pages_root(doc: &Document) -> Result<ObjectId, PdfError> {
    let cat = catalog_id(doc).and_then(|id| dict_of(doc, id)).ok_or_else(|| PdfError::Parse("no catalog".into()))?;
    cat.get(b"Pages").ok().and_then(|o| o.as_reference().ok()).ok_or_else(|| PdfError::Parse("no page tree".into()))
}

/// Seitenbaum flach mit genau diesen Seiten in dieser Reihenfolge neu bauen.
pub fn set_order(doc: &mut Document, order: &[ObjectId]) -> Result<(), PdfError> {
    let all: Vec<ObjectId> = model::pages(doc).iter().map(|p| p.id).collect();
    materialize_inherited(doc, &all);
    let root = pages_root(doc)?;
    let mut rd = Dictionary::new();
    rd.set("Type", Object::Name(b"Pages".to_vec()));
    rd.set("Kids", Object::Array(order.iter().map(|id| Object::Reference(*id)).collect()));
    rd.set("Count", order.len() as i64);
    doc.objects.insert(root, Object::Dictionary(rd));
    for id in order {
        if let Some(d) = dict_of_mut(doc, *id) {
            d.set("Parent", Object::Reference(root));
            d.set("Type", Object::Name(b"Page".to_vec()));
        }
    }
    Ok(())
}

/// Seiten drehen (um `delta` Grad, Vielfaches von 90, im Uhrzeigersinn).
pub fn rotate(doc: &mut Document, indices: &[usize], delta: i32) -> Result<(), PdfError> {
    let pages = model::pages(doc);
    for &i in indices {
        let p = pages.get(i).ok_or_else(|| PdfError::NotFound(format!("page {}", i + 1)))?;
        let r = model::norm_rotate(p.rotate as i64 + delta as i64);
        dict_of_mut(doc, p.id).ok_or_else(|| PdfError::NotFound(format!("page {}", i + 1)))?.set("Rotate", r as i64);
    }
    Ok(())
}

/// Seiten verschieben: `from` (ab 0) kommen vor die Seite, die jetzt an Stelle `to` steht (bzw. ans Ende).
pub fn move_pages(doc: &mut Document, from: &[usize], to: usize) -> Result<(), PdfError> {
    let ids: Vec<ObjectId> = model::pages(doc).iter().map(|p| p.id).collect();
    let n = ids.len();
    let set: HashSet<usize> = from.iter().copied().filter(|i| *i < n).collect();
    if set.is_empty() {
        return Err(PdfError::Invalid("no pages".into()));
    }
    let moving: Vec<ObjectId> = (0..n).filter(|i| set.contains(i)).map(|i| ids[i]).collect();
    let before = (0..to.min(n)).filter(|i| !set.contains(i)).count();
    let mut rest: Vec<ObjectId> = (0..n).filter(|i| !set.contains(i)).map(|i| ids[i]).collect();
    let tail = rest.split_off(before);
    rest.extend(moving);
    rest.extend(tail);
    set_order(doc, &rest)
}

/// Seiten löschen (mindestens eine Seite muss bleiben).
pub fn delete(doc: &mut Document, indices: &[usize]) -> Result<(), PdfError> {
    let pages = model::pages(doc);
    let del: HashSet<usize> = indices.iter().copied().filter(|i| *i < pages.len()).collect();
    if del.is_empty() {
        return Err(PdfError::Invalid("no pages".into()));
    }
    if del.len() >= pages.len() {
        return Err(PdfError::Invalid("at least one page must remain".into()));
    }
    let dead: HashSet<ObjectId> = pages.iter().enumerate().filter(|(i, _)| del.contains(i)).map(|(_, p)| p.id).collect();
    // Anmerkungen/Widgets der gelöschten Seiten
    let mut gone: HashSet<ObjectId> = HashSet::new();
    let mut dead_annots: HashSet<ObjectId> = HashSet::new();
    for p in pages.iter().filter(|p| dead.contains(&p.id)) {
        for (id, _) in model::page_annots(doc, p.id) {
            if let Some(id) = id {
                dead_annots.insert(id);
            }
        }
    }
    for f in forms::fields_with(doc, &pages) {
        let on_dead: Vec<ObjectId> = f.widgets.iter().filter(|w| dead_annots.contains(&w.id) || w.page.is_some_and(|i| del.contains(&i))).map(|w| w.id).collect();
        if on_dead.is_empty() {
            continue;
        }
        gone.extend(on_dead.iter().copied());
        if on_dead.len() == f.widgets.len() {
            gone.insert(f.id);
        }
    }
    gone.extend(dead_annots.iter().copied());
    let keep: Vec<ObjectId> = pages.iter().filter(|p| !dead.contains(&p.id)).map(|p| p.id).collect();
    set_order(doc, &keep)?;
    annots::remove_refs(doc, &gone);
    // Alle übrigen Verweise auf gelöschte Seiten/Anmerkungen ins Leere (Ziele, Lesezeichen, /P)
    let mut all_dead = dead.clone();
    all_dead.extend(gone.iter().copied());
    null_refs(doc, &all_dead);
    for d in &dead {
        doc.objects.remove(d);
    }
    Ok(())
}

/// Verweise auf diese Objekte überall durch `null` ersetzen (Tiefe begrenzt).
fn null_refs(doc: &mut Document, ids: &HashSet<ObjectId>) {
    fn walk(o: &mut Object, ids: &HashSet<ObjectId>, depth: usize) {
        if depth > 64 {
            return;
        }
        match o {
            Object::Reference(r) if ids.contains(r) => *o = Object::Null,
            Object::Array(v) => v.iter_mut().for_each(|x| walk(x, ids, depth + 1)),
            Object::Dictionary(d) => d.iter_mut().for_each(|(_, x)| walk(x, ids, depth + 1)),
            Object::Stream(s) => s.dict.iter_mut().for_each(|(_, x)| walk(x, ids, depth + 1)),
            _ => {}
        }
    }
    for (id, o) in doc.objects.iter_mut() {
        if !ids.contains(id) {
            walk(o, ids, 0);
        }
    }
}

/// Seiten eines anderen PDFs einfügen (vor Seite `at`, ab 0; `at` ≥ Seitenzahl = ans Ende). Formularfelder kommen mit
/// (gleichnamige werden umbenannt), Lesezeichen des anderen PDFs nicht. Liefert die Zahl der eingefügten Seiten.
pub fn insert_from(doc: &mut Document, other_bytes: &[u8], password: Option<&str>, at: usize) -> Result<usize, PdfError> {
    let mut other = model::load(other_bytes, password)?;
    if model::is_encrypted(&other) && other.encryption_state.is_none() {
        return Err(PdfError::Encrypted);
    }
    let other_pages: Vec<ObjectId> = model::pages(&other).iter().map(|p| p.id).collect();
    if other_pages.is_empty() {
        return Err(PdfError::Invalid("no pages".into()));
    }
    materialize_inherited(&mut other, &other_pages);
    // Felder des anderen Dokuments (Wurzeln) und Namen, die es bei uns schon gibt
    let ours: HashSet<String> = forms::fields(doc).iter().map(|f| f.name.split('.').next().unwrap_or("").to_string()).collect();
    let other_roots: Vec<ObjectId> = forms::acroform(&other)
        .and_then(|a| model::get(&other, a, b"Fields"))
        .and_then(|o| o.as_array().ok())
        .map(|v| v.iter().filter_map(|o| o.as_reference().ok()).collect())
        .unwrap_or_default();
    for r in &other_roots {
        let name = dict_of(&other, *r).and_then(|d| model::get(&other, d, b"T")).and_then(super::strings::object_text);
        if let Some(n) = name
            && ours.contains(&n)
        {
            let mut k = 2;
            let mut new = format!("{n}_{k}");
            while ours.contains(&new) {
                k += 1;
                new = format!("{n}_{k}");
            }
            if let Some(d) = dict_of_mut(&mut other, *r) {
                d.set("T", super::strings::text_object(&new));
            }
        }
    }
    // Objekte umnummern und übernehmen
    let start = doc.max_id + 1;
    let mut map: HashMap<ObjectId, ObjectId> = HashMap::new();
    for (i, id) in other.objects.keys().enumerate() {
        map.insert(*id, (start + i as u32, 0));
    }
    fn remap(o: &mut Object, map: &HashMap<ObjectId, ObjectId>, depth: usize) {
        if depth > 64 {
            return;
        }
        match o {
            Object::Reference(r) => {
                *o = map.get(r).map(|n| Object::Reference(*n)).unwrap_or(Object::Null);
            }
            Object::Array(v) => v.iter_mut().for_each(|x| remap(x, map, depth + 1)),
            Object::Dictionary(d) => d.iter_mut().for_each(|(_, x)| remap(x, map, depth + 1)),
            Object::Stream(s) => s.dict.iter_mut().for_each(|(_, x)| remap(x, map, depth + 1)),
            _ => {}
        }
    }
    let objects = std::mem::take(&mut other.objects);
    for (id, mut o) in objects {
        remap(&mut o, &map, 0);
        doc.objects.insert(map[&id], o);
    }
    doc.max_id = doc.max_id.max(start + map.len() as u32);
    let new_pages: Vec<ObjectId> = other_pages.iter().filter_map(|p| map.get(p).copied()).collect();
    let mut order: Vec<ObjectId> = model::pages(doc).iter().map(|p| p.id).collect();
    let at = at.min(order.len());
    let tail = order.split_off(at);
    order.extend(new_pages.iter().copied());
    order.extend(tail);
    set_order(doc, &order)?;
    if !other_roots.is_empty() {
        let af = super::ap::ensure_acroform(doc)?;
        let add: Vec<Object> = other_roots.iter().filter_map(|r| map.get(r)).map(|r| Object::Reference(*r)).collect();
        let fields_ref = dict_of(doc, af).and_then(|a| a.get(b"Fields").ok()).cloned();
        match fields_ref {
            Some(Object::Reference(fid)) => {
                if let Some(Object::Array(v)) = doc.objects.get_mut(&fid) {
                    v.extend(add);
                }
            }
            _ => {
                if let Some(a) = dict_of_mut(doc, af) {
                    match a.get_mut(b"Fields") {
                        Ok(Object::Array(v)) => v.extend(add),
                        _ => a.set("Fields", Object::Array(add)),
                    }
                }
            }
        }
        let _ = deref;
    }
    Ok(new_pages.len())
}

/// Neues Dokument nur mit diesen Seiten (ab 0, in dieser Reihenfolge) – zum Herauslösen. Liefert fertige Bytes.
pub fn extract(doc: &Document, indices: &[usize]) -> Result<Vec<u8>, PdfError> {
    let mut copy = doc.clone();
    let pages = model::pages(&copy);
    let keep: Vec<usize> = indices.iter().copied().filter(|i| *i < pages.len()).collect();
    if keep.is_empty() {
        return Err(PdfError::Invalid("no pages".into()));
    }
    let del: Vec<usize> = (0..pages.len()).filter(|i| !keep.contains(i)).collect();
    if !del.is_empty() {
        delete(&mut copy, &del)?;
    }
    // gewünschte Reihenfolge
    let now: Vec<ObjectId> = model::pages(&copy).iter().map(|p| p.id).collect();
    let mut sorted = keep.clone();
    sorted.sort_unstable();
    sorted.dedup();
    let order: Vec<ObjectId> = keep.iter().filter_map(|k| sorted.iter().position(|s| s == k)).filter_map(|i| now.get(i).copied()).collect();
    set_order(&mut copy, &order)?;
    super::save::finalize(&mut copy)
}
