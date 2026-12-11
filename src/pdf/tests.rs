//! Tests der PDF-Struktur (ohne PDFium): Seiten, Links, Inhaltsverzeichnis, Formulare, Speichern, Rückgängig, Text.

use super::forms::{self, FieldKind, FillValue};
use super::model::{self, Target};
use super::testpdf;
use super::*;
use lopdf::{Dictionary, Object, StringFormat};

fn reload(b: &[u8]) -> lopdf::Document {
    model::load(b, None).unwrap()
}

#[test]
fn sniff_finds_header_within_1024_bytes() {
    assert!(sniff(b"%PDF-1.7\n..."));
    let mut v = vec![b' '; 500];
    v.extend_from_slice(b"%PDF-1.4");
    assert!(sniff(&v), "Kopf darf nach Müll am Anfang stehen");
    let mut late = vec![b' '; 1030];
    late.extend_from_slice(b"%PDF-1.4");
    assert!(!sniff(&late));
    assert!(!sniff(b"hello"));
    assert!(has_pdf_extension(std::path::Path::new("a/B.PDF")));
}

#[test]
fn pages_inherit_mediabox_and_rotation() {
    let mut b = testpdf::doc(3);
    b.doc.get_dictionary_mut(b.pages[1]).unwrap().set("Rotate", 450);
    b.doc.get_dictionary_mut(b.pages[2]).unwrap().set("CropBox", Object::Array(vec![10.into(), 20.into(), 300.into(), 400.into()]));
    let bytes = b.bytes();
    let d = reload(&bytes);
    let p = model::pages(&d);
    assert_eq!(p.len(), 3);
    assert_eq!(p[0].media, [0.0, 0.0, 595.0, 842.0]);
    assert_eq!(p[1].rotate, 90, "450 → 90");
    assert_eq!(p[1].view_size(), (842.0, 595.0));
    assert_eq!(p[2].crop, [10.0, 20.0, 300.0, 400.0]);
}

#[test]
fn page_tree_cycle_is_cut() {
    let mut b = testpdf::doc(2);
    // Kids zeigt auf die Wurzel selbst
    if let Ok(Object::Array(k)) = b.doc.get_dictionary_mut(b.pages_root).unwrap().get_mut(b"Kids") {
        k.push(Object::Reference(b.pages_root));
    }
    let pages = model::pages(&b.doc);
    assert_eq!(pages.len(), 2);
}

#[test]
fn links_and_destinations() {
    let mut b = testpdf::doc(3);
    let mut uri = Dictionary::new();
    uri.set("S", Object::Name(b"URI".to_vec()));
    uri.set("URI", Object::String(b"https://example.org/x".to_vec(), StringFormat::Literal));
    b.link(0, [10.0, 10.0, 50.0, 30.0], Some(uri), None);
    b.link(0, [60.0, 10.0, 90.0, 30.0], None, Some(Object::Array(vec![Object::Reference(b.pages[2]), Object::Name(b"XYZ".to_vec()), 0.into(), 500.into(), Object::Null])));
    let mut launch = Dictionary::new();
    launch.set("S", Object::Name(b"Launch".to_vec()));
    launch.set("F", Object::String(b"calc.exe".to_vec(), StringFormat::Literal));
    b.link(1, [0.0, 0.0, 5.0, 5.0], Some(launch), None);
    let mut js = Dictionary::new();
    js.set("S", Object::Name(b"JavaScript".to_vec()));
    js.set("JS", Object::String(b"app.alert(1)".to_vec(), StringFormat::Literal));
    b.link(1, [5.0, 5.0, 9.0, 9.0], Some(js), None);
    // Benanntes Ziel über /Names /Dests
    let mut tree = Dictionary::new();
    tree.set("Names", Object::Array(vec![Object::String(b"chap2".to_vec(), StringFormat::Literal), Object::Array(vec![Object::Reference(b.pages[1]), Object::Name(b"Fit".to_vec())])]));
    let mut names = Dictionary::new();
    names.set("Dests", Object::Dictionary(tree));
    b.doc.get_dictionary_mut(b.catalog).unwrap().set("Names", Object::Dictionary(names));
    b.link(2, [0.0, 0.0, 9.0, 9.0], None, Some(Object::String(b"chap2".to_vec(), StringFormat::Literal)));
    let bytes = b.bytes();
    let d = reload(&bytes);
    let pages = model::pages(&d);
    let l = model::links(&d, &pages);
    assert_eq!(l.len(), 5);
    assert_eq!(l[0].target, Target::Uri("https://example.org/x".into()));
    assert_eq!(l[1].target, Target::Page { index: 2, top: Some(500.0) });
    assert_eq!(l[2].target, Target::File("calc.exe".into()), "Launch wird nur benannt");
    assert_eq!(l[3].target, Target::Other("JavaScript".into()));
    assert_eq!(l[4].target, Target::Page { index: 1, top: None });
}

#[test]
fn outline_is_flat_with_depth_and_survives_cycles() {
    let mut b = testpdf::doc(3);
    b.outline(&[("Intro", 0, 0), ("Part", 0, 1), ("Sub", 1, 2), ("End", 0, 2)]);
    let bytes = b.bytes();
    let d = reload(&bytes);
    let pages = model::pages(&d);
    let o = model::outline(&d, &pages);
    let t: Vec<(&str, usize)> = o.iter().map(|i| (i.title.as_str(), i.depth)).collect();
    assert_eq!(t, vec![("Intro", 0), ("Part", 0), ("Sub", 1), ("End", 0)]);
    assert_eq!(o[2].target, Some(Target::Page { index: 2, top: None }));
    // Zyklus: letzter zeigt auf ersten
    let mut d2 = d.clone();
    let root = model::catalog_id(&d2).and_then(|c| d2.get_dictionary(c).ok()?.get(b"Outlines").ok()?.as_reference().ok()).unwrap();
    let first = d2.get_dictionary(root).unwrap().get(b"First").unwrap().as_reference().unwrap();
    let last = o.len();
    let ids: Vec<_> = d2.objects.iter().filter(|(_, o)| o.as_dict().is_ok_and(|d| d.has(b"Title"))).map(|(id, _)| *id).collect();
    assert_eq!(ids.len(), last);
    for id in ids {
        if d2.get_dictionary(id).unwrap().get(b"Title").unwrap().as_str().unwrap() == b"End" {
            d2.get_dictionary_mut(id).unwrap().set("Next", Object::Reference(first));
        }
    }
    let o2 = model::outline(&d2, &pages);
    assert_eq!(o2.len(), 4, "Zyklus wird erkannt");
}

#[test]
fn fields_are_read_with_kinds_values_and_pages() {
    let mut b = testpdf::doc(2);
    b.text_field(0, "name", [100.0, 700.0, 300.0, 720.0], 0);
    b.text_field(1, "notes", [100.0, 500.0, 300.0, 600.0], 1 << 12);
    b.checkbox(0, "agree", [100.0, 650.0, 112.0, 662.0]);
    b.radio(1, "color", &["Red", "Green"]);
    b.choice(0, "country", &["DE", "AT", "CH"], true, false);
    b.choice(1, "langs", &["de", "en", "fr"], false, true);
    let bytes = b.bytes();
    let d = reload(&bytes);
    let f = forms::fields(&d);
    let kinds: Vec<(&str, FieldKind, Option<usize>)> = f.iter().map(|x| (x.name.as_str(), x.kind, x.widgets[0].page)).collect();
    assert_eq!(
        kinds,
        vec![
            ("name", FieldKind::Text, Some(0)),
            ("notes", FieldKind::Text, Some(1)),
            ("agree", FieldKind::Check, Some(0)),
            ("color", FieldKind::Radio, Some(1)),
            ("country", FieldKind::Combo, Some(0)),
            ("langs", FieldKind::List, Some(1)),
        ]
    );
    assert!(f[1].multiline());
    assert_eq!(f[2].options, vec![("On".to_string(), "On".to_string())]);
    assert_eq!(f[3].options.iter().map(|o| o.0.as_str()).collect::<Vec<_>>(), vec!["Red", "Green"]);
    assert_eq!(f[3].widgets.len(), 2);
    assert_eq!(f[4].options.len(), 3);
    assert!(f[5].multi_select());
}

#[test]
fn fill_text_sets_value_and_appearance() {
    let mut b = testpdf::doc(1);
    b.text_field(0, "name", [100.0, 700.0, 300.0, 720.0], 0);
    let bytes = b.bytes();
    let mut d = reload(&bytes);
    let r = forms::fill(&mut d, "name", FillValue::Text("Jürgen Müller (x)".into())).unwrap();
    assert!(!r.lossy, "Umlaute passen in WinAnsi");
    let out = save::finalize(&mut d).unwrap();
    let d2 = reload(&out);
    let f = forms::fields(&d2);
    assert_eq!(f[0].value, vec!["Jürgen Müller (x)".to_string()]);
    // Erscheinungsbild vorhanden, Text darin als WinAnsi mit maskierten Klammern
    let w = d2.get_dictionary(f[0].widgets[0].id).unwrap();
    let n = w.get(b"AP").unwrap().as_dict().unwrap().get(b"N").unwrap().as_reference().unwrap();
    let st = d2.get_object(n).unwrap().as_stream().unwrap();
    let c = st.decompressed_content().unwrap_or(st.content.clone());
    assert!(c.windows(4).any(|w| w == b"J\xfcrg"), "WinAnsi ü");
    assert!(c.windows(3).any(|w| w == b"\\(x"));
    let af = forms::acroform(&d2).unwrap();
    assert_eq!(af.get(b"NeedAppearances").unwrap(), &Object::Boolean(true));
}

#[test]
fn fill_reports_lossy_text_and_max_len() {
    let mut b = testpdf::doc(1);
    let id = b.text_field(0, "code", [100.0, 700.0, 300.0, 720.0], 0);
    b.doc.get_dictionary_mut(id).unwrap().set("MaxLen", 3);
    let bytes = b.bytes();
    let mut d = reload(&bytes);
    let r = forms::fill(&mut d, "code", FillValue::Text("日本語です".into())).unwrap();
    assert!(r.lossy && r.truncated);
    assert_eq!(forms::fields(&d)[0].value, vec!["日本語".to_string()]);
}

#[test]
fn fill_checkbox_radio_and_choices() {
    let mut b = testpdf::doc(1);
    b.checkbox(0, "agree", [100.0, 650.0, 112.0, 662.0]);
    b.radio(0, "color", &["Red", "Green"]);
    b.choice(0, "country", &["DE", "AT", "CH"], true, false);
    b.choice(0, "langs", &["de", "en", "fr"], false, true);
    let bytes = b.bytes();
    let mut d = reload(&bytes);
    forms::fill(&mut d, "agree", FillValue::Check(true)).unwrap();
    forms::fill(&mut d, "color", FillValue::Radio("Green".into())).unwrap();
    forms::fill(&mut d, "country", FillValue::Choice(vec!["AT".into()])).unwrap();
    forms::fill(&mut d, "langs", FillValue::Choice(vec!["de".into(), "fr".into()])).unwrap();
    assert!(forms::fill(&mut d, "country", FillValue::Choice(vec!["XX".into()])).is_err(), "unbekannte Option");
    assert!(forms::fill(&mut d, "color", FillValue::Radio("Blue".into())).is_err());
    assert!(forms::fill(&mut d, "nope", FillValue::Check(true)).is_err());
    let out = save::finalize(&mut d).unwrap();
    let d2 = reload(&out);
    let f = forms::fields(&d2);
    assert_eq!(f[0].value, vec!["On".to_string()]);
    assert_eq!(f[1].value, vec!["Green".to_string()]);
    assert_eq!(f[2].value, vec!["AT".to_string()]);
    assert_eq!(f[3].value, vec!["de".to_string(), "fr".to_string()]);
    // /AS der Widgets folgt dem Wert
    let as_of = |id| d2.get_dictionary(id).unwrap().get(b"AS").unwrap().as_name().unwrap().to_vec();
    assert_eq!(as_of(f[1].widgets[0].id), b"Off");
    assert_eq!(as_of(f[1].widgets[1].id), b"Green");
    // abwählen
    let mut d3 = d2.clone();
    forms::fill(&mut d3, "agree", FillValue::Check(false)).unwrap();
    assert!(forms::fields(&d3)[0].value.is_empty());
}

#[test]
fn read_only_fields_are_refused() {
    let mut b = testpdf::doc(1);
    b.text_field(0, "locked", [100.0, 700.0, 300.0, 720.0], 1);
    let bytes = b.bytes();
    let mut d = reload(&bytes);
    assert_eq!(forms::fill(&mut d, "locked", FillValue::Text("x".into())), Err(PdfError::ReadOnly("locked".into())));
}

#[test]
fn hierarchical_names_and_inherited_type() {
    let mut b = testpdf::doc(1);
    // Elternfeld "addr" mit Kind "city" (Typ geerbt)
    let parent = b.doc.new_object_id();
    let mut w = Dictionary::new();
    w.set("Type", Object::Name(b"Annot".to_vec()));
    w.set("Subtype", Object::Name(b"Widget".to_vec()));
    w.set("T", Object::String(b"city".to_vec(), StringFormat::Literal));
    w.set("Parent", Object::Reference(parent));
    w.set("Rect", Object::Array(vec![0.into(), 0.into(), 100.into(), 20.into()]));
    let wid = b.doc.add_object(w);
    let mut p = Dictionary::new();
    p.set("T", Object::String(b"addr".to_vec(), StringFormat::Literal));
    p.set("FT", Object::Name(b"Tx".to_vec()));
    p.set("Kids", Object::Array(vec![Object::Reference(wid)]));
    b.doc.objects.insert(parent, Object::Dictionary(p));
    b.text_field(0, "x", [0.0, 30.0, 50.0, 50.0], 0);
    let af = forms::acroform(&b.doc).map(|_| ()).is_some();
    assert!(af);
    let afid = b.doc.get_dictionary(b.catalog).unwrap().get(b"AcroForm").unwrap().as_reference().unwrap();
    if let Ok(Object::Array(v)) = b.doc.get_dictionary_mut(afid).unwrap().get_mut(b"Fields") {
        v.push(Object::Reference(parent));
    }
    let f = forms::fields(&b.doc);
    assert!(f.iter().any(|x| x.name == "addr.city" && x.kind == FieldKind::Text));
}

#[test]
fn create_all_field_kinds() {
    let mut b = testpdf::doc(2);
    let bytes = b.bytes();
    let mut d = reload(&bytes);
    let mk = |name: &str, kind: forms::NewKind, page: usize, y: f32| forms::NewField { name: name.into(), kind, page, rect: [72.0, y, 272.0, y + 40.0], tooltip: None, required: false };
    forms::add_field(&mut d, &mk("t1", forms::NewKind::Text { multiline: false }, 0, 700.0)).unwrap();
    forms::add_field(&mut d, &mk("t2", forms::NewKind::Text { multiline: true }, 0, 600.0)).unwrap();
    forms::add_field(&mut d, &mk("c", forms::NewKind::Check, 0, 550.0)).unwrap();
    forms::add_field(&mut d, &mk("r", forms::NewKind::Radio { options: vec!["Ja".into(), "Nein".into(), "Ja".into()] }, 1, 500.0)).unwrap();
    forms::add_field(&mut d, &mk("dd", forms::NewKind::Combo { options: vec!["A".into(), "B".into()], editable: false }, 1, 400.0)).unwrap();
    forms::add_field(&mut d, &mk("l", forms::NewKind::List { options: vec!["x".into(), "y".into()], multi: true }, 1, 300.0)).unwrap();
    forms::add_field(&mut d, &mk("when", forms::NewKind::Date, 1, 200.0)).unwrap();
    forms::add_field(&mut d, &mk("sig", forms::NewKind::Signature, 1, 100.0)).unwrap();
    assert!(forms::add_field(&mut d, &mk("t1", forms::NewKind::Check, 0, 0.0)).is_err(), "Name doppelt");
    assert!(forms::add_field(&mut d, &mk("a.b", forms::NewKind::Check, 0, 0.0)).is_err(), "Punkt im Namen");
    assert!(forms::add_field(&mut d, &mk("far", forms::NewKind::Check, 9, 0.0)).is_err(), "Seite fehlt");
    let out = save::finalize(&mut d).unwrap();
    let d2 = reload(&out);
    let f = forms::fields(&d2);
    let kinds: Vec<(&str, FieldKind)> = f.iter().map(|x| (x.name.as_str(), x.kind)).collect();
    assert_eq!(
        kinds,
        vec![
            ("t1", FieldKind::Text),
            ("t2", FieldKind::Text),
            ("c", FieldKind::Check),
            ("r", FieldKind::Radio),
            ("dd", FieldKind::Combo),
            ("l", FieldKind::List),
            ("when", FieldKind::Text),
            ("sig", FieldKind::Signature),
        ]
    );
    assert!(f[1].multiline());
    assert_eq!(f[3].widgets.len(), 2, "doppelte Option entfernt");
    assert_eq!(f[3].options.iter().map(|o| o.0.as_str()).collect::<Vec<_>>(), vec!["Ja", "Nein"]);
    assert!(f[6].date, "Datumsfeld erkannt");
    assert!(f.iter().all(|x| x.widgets.iter().all(|w| d2.get_dictionary(w.id).unwrap().has(b"AP"))), "jedes Widget hat ein Erscheinungsbild");
    assert_eq!(f[3].widgets[0].page, Some(1));
    // und ausfüllbar
    let mut d3 = d2.clone();
    forms::fill(&mut d3, "c", FillValue::Check(true)).unwrap();
    forms::fill(&mut d3, "r", FillValue::Radio("Nein".into())).unwrap();
    forms::fill(&mut d3, "when", FillValue::Text("2026-12-07".into())).unwrap();
    let f3 = forms::fields(&d3);
    assert_eq!(f3[2].value, vec!["Yes".to_string()]);
    assert_eq!(f3[3].value, vec!["Nein".to_string()]);
    // Signaturfeld ohne Wert: nicht signiert
    assert_eq!(forms::signature_count(&d3), 0);
}

#[test]
fn signed_documents_are_detected() {
    let mut b = testpdf::doc(1);
    let bytes = b.bytes();
    let mut d = reload(&bytes);
    let id = forms::add_field(&mut d, &forms::NewField { name: "Sig1".into(), kind: forms::NewKind::Signature, page: 0, rect: [10.0, 10.0, 200.0, 60.0], tooltip: None, required: false }).unwrap();
    let mut v = Dictionary::new();
    v.set("Type", Object::Name(b"Sig".to_vec()));
    v.set("Filter", Object::Name(b"Adobe.PPKLite".to_vec()));
    let vid = d.add_object(v);
    d.get_dictionary_mut(id).unwrap().set("V", Object::Reference(vid));
    assert_eq!(forms::signature_count(&d), 1);
    assert!(forms::fields(&d)[0].signed);
    assert!(!forms::fields(&d)[0].fillable());
}

#[test]
fn da_parsing() {
    let d = forms::parse_da("/Helv 11 Tf 0 0 1 rg");
    assert_eq!(d.size, 11.0);
    assert_eq!(d.color, [0.0, 0.0, 1.0]);
    let d = forms::parse_da("/F1 0 Tf 0.5 g");
    assert_eq!(d.size, 0.0);
    assert_eq!(d.color, [0.5; 3]);
    let d = forms::parse_da("garbage Tf");
    assert_eq!(d.size, 0.0);
}

#[test]
fn wrap_lines_breaks_words_and_long_words() {
    let l = forms::wrap_lines("aaa bbb ccc", 10.0, 40.0);
    assert!(l.len() >= 2);
    let l = forms::wrap_lines(&"x".repeat(50), 10.0, 30.0);
    assert!(l.len() > 3 && l.iter().all(|s| !s.is_empty()));
    assert_eq!(forms::wrap_lines("a\nb", 10.0, 500.0), vec!["a", "b"]);
}

#[test]
fn save_drops_old_revisions_and_unreachable_objects() {
    let mut b = testpdf::doc(1);
    let field = b.text_field(0, "secret", [100.0, 700.0, 300.0, 720.0], 0);
    b.doc.get_dictionary_mut(field).unwrap().set("V", Object::String(b"OLDSECRET-123".to_vec(), StringFormat::Literal));
    // Waise mit geheimem Inhalt (nicht erreichbar)
    b.doc.add_object(Object::String(b"ORPHAN-XYZ".to_vec(), StringFormat::Literal));
    let max = b.doc.max_id;
    let base = b.bytes();
    // Inkrement: Feldwert ersetzt (alter Wert bleibt im Original vor dem Inkrement stehen)
    let inc = testpdf::append_increment(&base, field, "<< /Type /Annot /Subtype /Widget /FT /Tx /T (secret) /Rect [100 700 300 720] /V (NEW) >>", b.catalog, max + 1);
    assert!(inc.windows(13).any(|w| w == b"OLDSECRET-123"));
    let mut d = reload(&inc);
    assert_eq!(forms::fields(&d)[0].value, vec!["NEW".to_string()]);
    let out = save::finalize(&mut d).unwrap();
    assert!(!out.windows(13).any(|w| w == b"OLDSECRET-123"), "alter Stand ist weg");
    assert!(!out.windows(10).any(|w| w == b"ORPHAN-XYZ"), "Unerreichbares ist weg");
    assert!(!String::from_utf8_lossy(&out).contains("/Prev"));
    assert_eq!(model::pages(&reload(&out)).len(), 1);
}

#[test]
fn atomic_write_replaces_file() {
    let dir = std::env::temp_dir().join(format!("pd-pdf-save-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("a.pdf");
    std::fs::write(&p, b"old").unwrap();
    save::write_file(&p, b"%PDF-new").unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), b"%PDF-new");
    let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name() != "a.pdf").collect();
    assert!(leftovers.is_empty(), "keine Temp-Dateien");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn encrypted_documents_cannot_be_saved_through_lopdf() {
    let mut b = testpdf::doc(1);
    b.doc.trailer.set("Encrypt", Object::Dictionary(Dictionary::new()));
    assert_eq!(save::finalize(&mut b.doc), Err(PdfError::Encrypted));
}

#[test]
fn history_respects_budget() {
    use std::sync::Arc;
    let mut h = history::History::new(250);
    let s = |n: usize| Arc::new(vec![0u8; n]);
    h.push(s(100), "a");
    h.push(s(100), "b");
    assert!(!h.dropped);
    h.push(s(100), "c");
    assert!(h.dropped, "ältester fällt weg");
    let (prev, label) = h.undo(s(10)).unwrap();
    assert_eq!((prev.len(), label.as_str()), (100, "c"));
    assert!(h.can_redo());
    let (next, _) = h.redo(s(100)).unwrap();
    assert_eq!(next.len(), 10);
    h.push(s(1), "d");
    assert!(!h.can_redo(), "neue Änderung verwirft Wiederholen");
    let mut big = history::History::new(50);
    big.push(s(100), "x");
    assert!(!big.can_undo() && big.dropped);
}

#[test]
fn text_selection_and_search() {
    use textsel::*;
    let mk = |s: &str, y: f32| -> Vec<TChar> { s.chars().enumerate().map(|(i, c)| TChar { c, rect: [i as f32 * 10.0, y, i as f32 * 10.0 + 9.0, y + 12.0] }).collect() };
    let mut chars = mk("Hello World", 700.0);
    chars.push(TChar { c: '\r', rect: [0.0; 4] });
    chars.push(TChar { c: '\n', rect: [0.0; 4] });
    chars.extend(mk("hello again", 680.0));
    assert_eq!(page_text(&chars), "Hello World\nhello again");
    let hits = search(&chars, "HELLO", false);
    assert_eq!(hits.len(), 2);
    assert!(search(&chars, "HELLO", true).is_empty());
    let w = search(&chars, "world hello", false);
    assert_eq!(w.len(), 1, "Leerraum passt auf Zeilenumbruch");
    assert_eq!(text_of(&chars, w[0].clone()), "World\nhello");
    assert_eq!(hit(&chars, 15.0, 705.0, 5.0), Some(1));
    assert_eq!(caret_at(&chars, 18.0, 705.0), Some(2));
    let rects = line_rects(&chars, 0..chars.len());
    assert_eq!(rects.len(), 2, "zwei Zeilen");
    assert!(search(&chars, "   ", false).is_empty());
}

#[test]
fn geometry_roundtrip_for_all_rotations() {
    for rot in [0, 90, 180, 270] {
        let p = model::PageInfo { id: (1, 0), media: [0.0, 0.0, 600.0, 800.0], crop: [50.0, 100.0, 550.0, 700.0], rotate: rot };
        for (x, y) in [(50.0, 100.0), (300.0, 400.0), (549.0, 699.0)] {
            let (vx, vy) = geom::to_view(&p, x, y);
            let (bx, by) = geom::to_page(&p, vx, vy);
            assert!((bx - x).abs() < 0.01 && (by - y).abs() < 0.01, "rot {rot}");
            let (w, h) = p.view_size();
            assert!(vx >= -0.01 && vx <= w + 0.01 && vy >= -0.01 && vy <= h + 0.01, "in der Ansicht");
        }
    }
    let p = model::PageInfo { id: (1, 0), media: [0.0, 0.0, 600.0, 800.0], crop: [0.0, 0.0, 600.0, 800.0], rotate: 0 };
    assert_eq!(geom::to_view(&p, 0.0, 800.0), (0.0, 0.0), "oben links");
    let p90 = model::PageInfo { rotate: 90, ..p };
    assert_eq!(geom::to_view(&p90, 0.0, 800.0), (800.0, 0.0), "oben links wandert nach oben rechts");
}

#[test]
fn strings_roundtrip() {
    use strings::*;
    assert_eq!(decode_text(&[0xFE, 0xFF, 0x00, 0x41, 0x00, 0xE4]), "Aä");
    assert_eq!(decode_text(b"\x80x"), "•x", "PDFDocEncoding");
    match text_object("abc") {
        Object::String(b, StringFormat::Literal) => assert_eq!(b, b"abc"),
        o => panic!("{o:?}"),
    }
    match text_object("Grüße") {
        Object::String(b, _) => assert_eq!(decode_text(&b), "Grüße"),
        o => panic!("{o:?}"),
    }
    assert_eq!(literal(b"a(b)\\"), b"(a\\(b\\)\\\\)".to_vec());
    assert_eq!(to_winansi("€ü"), (vec![0x80, 0xFC], false));
    assert!(to_winansi("中").1);
    assert_eq!(num(1.5), "1.5");
    assert_eq!(num(2.0), "2");
    assert_eq!(num(f32::NAN), "0");
}

#[test]
fn settings_are_lenient() {
    let s = PdfSettings::from_value(Some(&serde_json::json!({"author": "  Ann\u{7} ", "javascript": "yes"})));
    assert_eq!(s.author, "Ann");
    assert_eq!(PdfSettings::from_value(None), PdfSettings::default());
    // Kein JavaScript-Schalter (Entscheidung 3.11.0): ein alter Schlüssel ändert nichts und wird nicht geschrieben.
    let s = PdfSettings::from_value(Some(&serde_json::json!({"javascript": true})));
    assert_eq!(s, PdfSettings::default());
    assert!(!serde_json::to_string(&s).unwrap().contains("javascript"));
}

#[test]
fn engine_pin_parsing() {
    let ok = r#"{"build":"chromium/1","files":{"windows-x64":{"file":"pdfium.dll","sha256":"AB0000000000000000000000000000000000000000000000000000000000000c"}}}"#;
    let p = engine::parse_pin(ok, "windows-x64").unwrap();
    assert_eq!(p.file, "pdfium.dll");
    assert_eq!(p.sha256.len(), 64);
    assert!(p.sha256.chars().all(|c| !c.is_ascii_uppercase()));
    assert!(engine::parse_pin(ok, "linux-x64").is_none());
    let empty = r#"{"build":"b","files":{"windows-x64":{"file":"pdfium.dll","sha256":""}}}"#;
    assert!(engine::parse_pin(empty, "windows-x64").is_none(), "leerer Pin = nichts laden");
    let evil = r#"{"build":"b","files":{"windows-x64":{"file":"..\\x.dll","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}}}"#;
    assert!(engine::parse_pin(evil, "windows-x64").is_none(), "kein Pfad im Dateinamen");
    // Die mitgelieferte Datei ist gültiges JSON mit Einträgen für alle Plattformen
    let real: serde_json::Value = serde_json::from_str(include_str!("../../tools/pdfium.json")).unwrap();
    for p in ["windows-x64", "linux-x64", "macos-arm64"] {
        assert!(real["files"][p]["file"].is_string(), "{p}");
    }
}

#[test]
fn viewstate_roundtrip_and_cap() {
    let dir = std::env::temp_dir().join(format!("pd-pdf-view-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let f = std::path::Path::new("C:/x/a.pdf");
    viewstate::store(&dir, f, viewstate::View { page: 3, frac: 0.5, zoom: viewstate::Zoom::Factor(99.0), thumbs: false, at: 0 });
    let v = viewstate::load(&dir, f).unwrap();
    assert_eq!(v.page, 3);
    assert_eq!(v.zoom, viewstate::Zoom::Factor(viewstate::MAX_ZOOM), "begrenzt");
    assert!(!v.thumbs);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Mit echter PDFium-Bibliothek (nur von Hand: `PANELDECK_TEST_PDFIUM=<pfad>` und `--ignored`).
#[test]
#[ignore]
fn pdfium_renders_and_extracts_text() {
    let mut b = testpdf::doc(2);
    let bytes = std::sync::Arc::new(b.bytes());
    let t = engine::read_text_blocking(bytes.clone(), None, 0..2, std::time::Duration::from_secs(20)).unwrap();
    assert!(t[1].1.contains("MARKER-2"), "{t:?}");
    let (tx, rx) = engine::reply_channel();
    engine::send(engine::Req::Open { doc: 1, rev: 1, bytes, password: None }, &tx).unwrap();
    let _ = rx.recv().unwrap();
    engine::send(engine::Req::Render { doc: 1, rev: 1, page: 0, width: 200, annots: true, thumb: false }, &tx).unwrap();
    match rx.recv().unwrap() {
        engine::Resp::Rendered { width, height, rgba, .. } => {
            assert_eq!(width, 200);
            assert!(height > 250);
            assert_eq!(rgba.len(), (width * height * 4) as usize);
        }
        r => panic!("{r:?}"),
    }
}
