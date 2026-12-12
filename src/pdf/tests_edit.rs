//! Tests: Anmerkungen und Seiten verwalten (ohne PDFium).

use super::annots::{self, AnnotKind, LinkDest, NewAnnot};
use super::forms::{self, FillValue};
use super::model::{self, Target};
use super::{pages, save, testpdf};
use lopdf::Object;

fn reload(b: &[u8]) -> lopdf::Document {
    model::load(b, None).unwrap()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Inhalt aller Ströme (entpackt, falls möglich) – für „ist der Text wirklich weg?“.
fn all_stream_bytes(d: &lopdf::Document) -> Vec<u8> {
    let mut v = Vec::new();
    for o in d.objects.values() {
        if let Object::Stream(s) = o {
            v.extend(s.decompressed_content().unwrap_or_else(|_| s.content.clone()));
        }
    }
    v
}

fn base(n: usize) -> lopdf::Document {
    let mut b = testpdf::doc(n);
    let bytes = b.bytes();
    reload(&bytes)
}

fn na(page: usize, kind: AnnotKind) -> NewAnnot {
    NewAnnot { page, rect: [100.0, 100.0, 200.0, 160.0], kind, color: [1.0, 0.8, 0.0], author: "Ann".into(), contents: "hi (there)".into(), width: 2.0 }
}

#[test]
fn every_annotation_kind_is_created_with_appearance() {
    let mut d = base(1);
    let kinds = vec![
        AnnotKind::Note,
        AnnotKind::FreeText { size: 12.0 },
        AnnotKind::Highlight { lines: vec![[100.0, 700.0, 300.0, 714.0], [100.0, 680.0, 200.0, 694.0]] },
        AnnotKind::Underline { lines: vec![[100.0, 700.0, 300.0, 714.0]] },
        AnnotKind::StrikeOut { lines: vec![[100.0, 700.0, 300.0, 714.0]] },
        AnnotKind::Squiggly { lines: vec![[100.0, 700.0, 300.0, 714.0]] },
        AnnotKind::Square,
        AnnotKind::Circle,
        AnnotKind::Line { from: (10.0, 10.0), to: (200.0, 300.0) },
        AnnotKind::Arrow { from: (10.0, 10.0), to: (200.0, 300.0) },
        AnnotKind::Ink { strokes: vec![vec![(10.0, 10.0), (20.0, 30.0), (40.0, 35.0)], vec![(50.0, 50.0)]] },
        AnnotKind::Stamp { text: "APPROVED".into() },
        AnnotKind::Link { dest: LinkDest::Uri("https://example.org".into()) },
        AnnotKind::Image { rgba: vec![0, 0, 0, 0, 255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 255], width: 2, height: 2 },
        AnnotKind::Typed { text: "Ann Example".into() },
    ];
    for k in kinds {
        annots::add(&mut d, &na(0, k.clone())).unwrap_or_else(|e| panic!("{k:?}: {e}"));
    }
    let out = save::finalize(&mut d).unwrap();
    let d2 = reload(&out);
    let pages = model::pages(&d2);
    let list = annots::list(&d2, &pages);
    let st: Vec<&str> = list.iter().map(|a| a.subtype.as_str()).collect();
    assert_eq!(st, vec!["Text", "FreeText", "Highlight", "Underline", "StrikeOut", "Squiggly", "Square", "Circle", "Line", "Line", "Ink", "Stamp", "Link", "Stamp", "Stamp"]);
    for (id, a) in model::page_annots(&d2, pages[0].id) {
        let sub = a.get(b"Subtype").unwrap().as_name().unwrap();
        if sub != b"Link" {
            assert!(a.has(b"AP"), "{} ohne Erscheinungsbild", String::from_utf8_lossy(sub));
        }
        assert!(id.is_some());
    }
    assert!(list.iter().all(|a| a.author == "Ann"));
    assert_eq!(list[0].contents, "hi (there)");
    // Link-Ziel lesbar
    assert!(model::links(&d2, &pages).iter().any(|l| l.target == Target::Uri("https://example.org".into())));
}

#[test]
fn empty_author_is_not_written() {
    let mut d = base(1);
    let mut a = na(0, AnnotKind::Square);
    a.author = "  ".into();
    let id = annots::add(&mut d, &a).unwrap();
    assert!(!d.get_dictionary(id).unwrap().has(b"T"));
}

#[test]
fn annotation_limits() {
    let mut d = base(1);
    assert!(annots::add(&mut d, &na(5, AnnotKind::Square)).is_err(), "Seite fehlt");
    assert!(annots::add(&mut d, &na(0, AnnotKind::Highlight { lines: vec![] })).is_err());
    assert!(annots::add(&mut d, &na(0, AnnotKind::Ink { strokes: vec![vec![(0.0, 0.0); annots::MAX_INK_POINTS + 1]] })).is_err());
    assert!(annots::add(&mut d, &na(0, AnnotKind::Image { rgba: vec![0; 3], width: 1, height: 1 })).is_err(), "Puffer passt nicht");
    assert!(annots::add(&mut d, &na(0, AnnotKind::Link { dest: LinkDest::Uri("a\nb".into()) })).is_err());
    let mut tiny = na(0, AnnotKind::Square);
    tiny.rect = [0.0, 0.0, 1.0, 1.0];
    assert!(annots::add(&mut d, &tiny).is_err());
}

#[test]
fn deleting_an_annotation_removes_it_from_the_file() {
    let mut d = base(1);
    let mut a = na(0, AnnotKind::FreeText { size: 10.0 });
    a.contents = "DELETEME-TEXT".into();
    let id = annots::add(&mut d, &a).unwrap();
    annots::add(&mut d, &na(0, AnnotKind::Square)).unwrap();
    annots::delete(&mut d, id).unwrap();
    let out = save::finalize(&mut d).unwrap();
    assert!(!contains(&out, b"DELETEME-TEXT"));
    let d2 = reload(&out);
    assert_eq!(annots::list(&d2, &model::pages(&d2)).len(), 1);
}

#[test]
fn widgets_are_not_deleted_as_annotations() {
    let mut b = testpdf::doc(1);
    let w = b.text_field(0, "f", [0.0, 0.0, 50.0, 20.0], 0);
    let bytes = b.bytes();
    let mut d = reload(&bytes);
    assert!(annots::delete(&mut d, w).is_err());
    forms::remove_field(&mut d, "f").unwrap();
    assert!(forms::fields(&d).is_empty());
}

#[test]
fn rotate_and_move_pages() {
    let mut d = base(4);
    pages::rotate(&mut d, &[1], 90).unwrap();
    pages::rotate(&mut d, &[1], 270).unwrap();
    pages::rotate(&mut d, &[2], -90).unwrap();
    let p = model::pages(&d);
    assert_eq!((p[1].rotate, p[2].rotate), (0, 270));
    let ids: Vec<_> = p.iter().map(|x| x.id).collect();
    // Seite 4 nach vorn
    pages::move_pages(&mut d, &[3], 0).unwrap();
    let now: Vec<_> = model::pages(&d).iter().map(|x| x.id).collect();
    assert_eq!(now, vec![ids[3], ids[0], ids[1], ids[2]]);
    // Seiten 1+2 (jetzt Index 0,1) ans Ende
    pages::move_pages(&mut d, &[0, 1], 99).unwrap();
    let now2: Vec<_> = model::pages(&d).iter().map(|x| x.id).collect();
    assert_eq!(now2, vec![ids[1], ids[2], ids[3], ids[0]]);
    // geerbte MediaBox bleibt nach dem Umbau erhalten
    let out = save::finalize(&mut d).unwrap();
    let d2 = reload(&out);
    assert!(model::pages(&d2).iter().all(|p| p.media == [0.0, 0.0, 595.0, 842.0]));
    // Ressourcen (Schrift) wurden mitgenommen
    let first = model::pages(&d2)[0].id;
    assert!(d2.get_dictionary(first).unwrap().has(b"Resources"));
}

#[test]
fn deleted_pages_vanish_completely() {
    let mut b = testpdf::doc(3);
    b.text_field(1, "onpage2", [10.0, 10.0, 100.0, 30.0], 0);
    b.text_field(0, "onpage1", [10.0, 10.0, 100.0, 30.0], 0);
    b.outline(&[("to page 2", 0, 1), ("to page 3", 0, 2)]);
    let target = b.pages[1];
    b.link(0, [0.0, 0.0, 10.0, 10.0], None, Some(Object::Array(vec![Object::Reference(target), Object::Name(b"Fit".to_vec())])));
    let bytes = b.bytes();
    let mut d = reload(&bytes);
    forms::fill(&mut d, "onpage2", FillValue::Text("SECRET-ON-2".into())).unwrap();
    assert!(pages::delete(&mut d, &[0, 1, 2]).is_err(), "eine Seite muss bleiben");
    pages::delete(&mut d, &[1]).unwrap();
    let out = save::finalize(&mut d).unwrap();
    let d2 = reload(&out);
    assert_eq!(model::pages(&d2).len(), 2);
    let all = all_stream_bytes(&d2);
    assert!(!contains(&all, b"MARKER-2"), "Seiteninhalt weg");
    assert!(contains(&all, b"MARKER-3"));
    assert!(!contains(&out, b"SECRET-ON-2"), "Feldwert der Seite weg");
    let names: Vec<String> = forms::fields(&d2).into_iter().map(|f| f.name).collect();
    assert_eq!(names, vec!["onpage1"]);
    // Lesezeichen bleibt (ohne Ziel), das andere zeigt jetzt auf Index 1
    let o = model::outline(&d2, &model::pages(&d2));
    assert_eq!(o.len(), 2);
    assert_eq!(o[0].target, None);
    assert_eq!(o[1].target, Some(Target::Page { index: 1, top: None }));
}

#[test]
fn insert_pages_from_other_pdf_with_fields() {
    let mut a = testpdf::doc(2);
    a.text_field(0, "name", [10.0, 10.0, 100.0, 30.0], 0);
    let a_bytes = a.bytes();
    let mut d = reload(&a_bytes);
    let mut other = testpdf::doc(2);
    other.text_field(0, "name", [10.0, 10.0, 100.0, 30.0], 0);
    let other_bytes = other.bytes();
    let n = pages::insert_from(&mut d, &other_bytes, None, 1).unwrap();
    assert_eq!(n, 2);
    let out = save::finalize(&mut d).unwrap();
    let d2 = reload(&out);
    let p = model::pages(&d2);
    assert_eq!(p.len(), 4);
    // Reihenfolge: A1, B1, B2, A2 – Inhalt prüfen über die Ströme der Seiten
    let content = |i: usize| String::from_utf8_lossy(&d2.get_page_content(p[i].id).unwrap()).into_owned();
    assert!(content(0).contains("MARKER-1"));
    assert!(content(1).contains("MARKER-1"));
    assert!(content(2).contains("MARKER-2"));
    assert!(content(3).contains("MARKER-2"));
    let names: Vec<String> = forms::fields(&d2).into_iter().map(|f| f.name).collect();
    assert_eq!(names, vec!["name", "name_2"], "gleichnamiges Feld umbenannt");
    assert!(pages::insert_from(&mut d2.clone(), b"not a pdf", None, 0).is_err());
}

#[test]
fn extract_pages_builds_a_new_document() {
    let mut b = testpdf::doc(4);
    let bytes = b.bytes();
    let d = reload(&bytes);
    let out = pages::extract(&d, &[3, 1]).unwrap();
    let d2 = reload(&out);
    let p = model::pages(&d2);
    assert_eq!(p.len(), 2);
    assert!(String::from_utf8_lossy(&d2.get_page_content(p[0].id).unwrap()).contains("MARKER-4"));
    assert!(String::from_utf8_lossy(&d2.get_page_content(p[1].id).unwrap()).contains("MARKER-2"));
    assert!(!contains(&all_stream_bytes(&d2), b"MARKER-1"));
    // Original unverändert
    assert_eq!(model::pages(&d).len(), 4);
    assert!(pages::extract(&d, &[]).is_err());
}
