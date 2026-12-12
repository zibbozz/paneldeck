//! Tests des Schwärzens mit selbst erzeugten Test-PDFs (lopdf) und einer Ersatz-Rasterung (ohne PDFium).
//! Pflichtfälle aus der Recherche: Text unter der Fläche, Formularwert und Erscheinungsbild, Anmerkung/Popup,
//! Lesezeichen-Titel, Info/XMP, eingebettete Datei, JavaScript, ältere Stände, versteckte Ebene, Struktur/ActualText,
//! Bild mit EXIF, verschlüsselte Quelle, Signaturfeld, gedrehte Seite mit CropBox, Treffer auf anderen Seiten.

use std::collections::BTreeMap;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

use super::copy::plain;
use super::*;

/// Ersatz für PDFium: merkt sich das geladene Dokument, liefert eine einfarbige Seite.
struct StubRaster {
    loaded: Option<Vec<u8>>,
    fill: [u8; 3],
    calls: Vec<(u32, u32, u32)>,
}

impl StubRaster {
    fn new(fill: [u8; 3]) -> StubRaster {
        StubRaster { loaded: None, fill, calls: Vec::new() }
    }
}

impl PageRasterizer for StubRaster {
    fn load(&mut self, pdf: &[u8]) -> Result<(), String> {
        self.loaded = Some(pdf.to_vec());
        Ok(())
    }
    fn render(&mut self, index: u32, width: u32, height: u32) -> Result<Bitmap, String> {
        self.calls.push((index, width, height));
        Ok(Bitmap::new(width, height, self.fill))
    }
}

struct StubOcr(Vec<OcrWord>);

impl PageOcr for StubOcr {
    fn recognize(&mut self, _image: &Bitmap) -> Result<Vec<OcrWord>, String> {
        Ok(self.0.clone())
    }
}

fn s(t: &str) -> Object {
    Object::String(t.as_bytes().to_vec(), StringFormat::Literal)
}

fn n(t: &str) -> Object {
    Object::Name(t.as_bytes().to_vec())
}

fn dict(pairs: Vec<(&str, Object)>) -> Dictionary {
    let mut d = Dictionary::new();
    for (k, v) in pairs {
        d.set(k, v);
    }
    d
}

fn stream(d: Dictionary, content: &str) -> Stream {
    Stream::new(d, content.as_bytes().to_vec())
}

/// Kleines JPEG (8×8 grau) mit EXIF-Segment „Exifgeheim“.
fn jpeg_with_exif() -> Vec<u8> {
    let img = image::GrayImage::from_pixel(8, 8, image::Luma([128u8]));
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Jpeg).unwrap();
    let j = buf.into_inner();
    let payload = b"Exif\0\0Exifgeheim Kamera";
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(&j[2..]);
    out
}

struct Fixture {
    bytes: Vec<u8>,
    /// Inhaltsstrom von Seite 2 (für den alten Stand).
    p2_content: ObjectId,
}

/// Test-PDF mit drei Seiten und allem, was beim Schwärzen verschwinden muss.
fn fixture() -> Fixture {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dict(vec![("Type", n("Font")), ("Subtype", n("Type1")), ("BaseFont", n("Helvetica"))]));
    let ocg = doc.add_object(dict(vec![("Type", n("OCG")), ("Name", s("Ebenenname"))]));
    let ocg_on = doc.add_object(dict(vec![("Type", n("OCG")), ("Name", s("Sichtbare Ebene"))]));

    // Seite 1: Text unter der späteren Schwärzung, Formularfeld, Notiz mit Popup.
    let c1 = doc.add_object(stream(Dictionary::new(), "BT /F1 12 Tf 72 700 Td (Geheim Max Mustermann) Tj ET\nBT /F1 12 Tf 72 500 Td (Seite eins bleibt) Tj ET"));
    let ap1 = doc.add_object(stream(
        dict(vec![("Type", n("XObject")), ("Subtype", n("Form")), ("BBox", Rect::new(0.0, 0.0, 200.0, 20.0).to_pdf()), ("Resources", Object::Dictionary(dict(vec![("Font", Object::Dictionary(dict(vec![("F1", Object::Reference(font))])))])))]),
        "/Tx BMC BT /F1 10 Tf 2 5 Td (Formgeheim) Tj ET EMC",
    ));
    let p1 = doc.new_object_id();
    let field1 = doc.add_object(dict(vec![
        ("Type", n("Annot")),
        ("Subtype", n("Widget")),
        ("FT", n("Tx")),
        ("T", s("Name")),
        ("TU", s("Tooltipgeheim")),
        ("V", s("Formgeheim")),
        ("Rect", Rect::new(72.0, 600.0, 272.0, 620.0).to_pdf()),
        ("F", Object::Integer(4)),
        ("P", Object::Reference(p1)),
        ("AP", Object::Dictionary(dict(vec![("N", Object::Reference(ap1))]))),
        ("AA", Object::Dictionary(dict(vec![("K", Object::Dictionary(dict(vec![("S", n("JavaScript")), ("JS", s("feldJSgeheim()"))])))]))),
    ]));
    let popup = doc.new_object_id();
    let note = doc.add_object(dict(vec![
        ("Type", n("Annot")),
        ("Subtype", n("Text")),
        ("Contents", s("Notizgeheim")),
        ("T", s("Autorgeheim")),
        ("Rect", Rect::new(10.0, 10.0, 30.0, 30.0).to_pdf()),
        ("Popup", Object::Reference(popup)),
    ]));
    doc.objects.insert(popup, Object::Dictionary(dict(vec![("Type", n("Annot")), ("Subtype", n("Popup")), ("Parent", Object::Reference(note)), ("Rect", Rect::new(30.0, 30.0, 200.0, 100.0).to_pdf())])));
    doc.objects.insert(
        p1,
        Object::Dictionary(dict(vec![
            ("Type", n("Page")),
            ("Parent", Object::Reference(pages_id)),
            ("Contents", Object::Reference(c1)),
            ("Annots", Object::Array(vec![Object::Reference(field1), Object::Reference(note), Object::Reference(popup)])),
            ("StructParents", Object::Integer(0)),
            ("PieceInfo", Object::Dictionary(dict(vec![("App", Object::Dictionary(dict(vec![("Private", s("Pieceinfogeheim"))])))]))),
        ])),
    );

    // Seite 2: sichtbarer Text, versteckte Ebene, ActualText, ungenutztes XObject, JPEG mit EXIF, Formularfeld.
    let unused = doc.add_object(stream(dict(vec![("Type", n("XObject")), ("Subtype", n("Form")), ("BBox", Rect::new(0.0, 0.0, 10.0, 10.0).to_pdf())]), "BT /F1 9 Tf (Ungenutztgeheim) Tj ET"));
    let jpg = jpeg_with_exif();
    let img = doc.add_object(Stream::new(
        dict(vec![("Type", n("XObject")), ("Subtype", n("Image")), ("Width", Object::Integer(8)), ("Height", Object::Integer(8)), ("ColorSpace", n("DeviceGray")), ("BitsPerComponent", Object::Integer(8)), ("Filter", n("DCTDecode")), ("Metadata", Object::Reference(font))]),
        jpg,
    ).with_compression(false));
    let hidden_img = doc.add_object(stream(
        dict(vec![("Type", n("XObject")), ("Subtype", n("Form")), ("BBox", Rect::new(0.0, 0.0, 10.0, 10.0).to_pdf()), ("OC", Object::Reference(ocg))]),
        "BT /F1 9 Tf (Xobjektgeheim) Tj ET",
    ));
    let c2 = doc.add_object(stream(
        Dictionary::new(),
        "BT /F1 12 Tf 72 700 Td (Oeffentlich Seite zwei) Tj ET\n\
         /OC /oc1 BDC BT /F1 12 Tf 72 650 Td (Ebenengeheim) Tj ET EMC\n\
         /OC /oc2 BDC BT /F1 12 Tf 72 640 Td (Sichtbarebene) Tj ET EMC\n\
         /Span <</ActualText (Strukturgeheim) /Alt (Altgeheim)>> BDC BT /F1 12 Tf 72 600 Td (Kuerzel) Tj ET EMC\n\
         q 50 0 0 50 72 400 cm /Im1 Do Q\n\
         /Hid Do",
    ));
    let ap2 = doc.add_object(stream(
        dict(vec![("Type", n("XObject")), ("Subtype", n("Form")), ("BBox", Rect::new(0.0, 0.0, 100.0, 20.0).to_pdf()), ("Resources", Object::Dictionary(dict(vec![("Font", Object::Dictionary(dict(vec![("F1", Object::Reference(font))])))])))]),
        "BT /F1 10 Tf 2 5 Td (Feldanzeige) Tj ET",
    ));
    let p2 = doc.new_object_id();
    let field2 = doc.add_object(dict(vec![
        ("Type", n("Annot")),
        ("Subtype", n("Widget")),
        ("FT", n("Tx")),
        ("T", s("Ort")),
        ("TU", s("Tooltipgeheim2")),
        ("V", s("Feldanzeige")),
        ("Rect", Rect::new(300.0, 300.0, 400.0, 320.0).to_pdf()),
        ("P", Object::Reference(p2)),
        ("AP", Object::Dictionary(dict(vec![("N", Object::Reference(ap2))]))),
    ]));
    let link = doc.add_object(dict(vec![
        ("Type", n("Annot")),
        ("Subtype", n("Link")),
        ("Rect", Rect::new(0.0, 0.0, 10.0, 10.0).to_pdf()),
        ("A", Object::Dictionary(dict(vec![("S", n("URI")), ("URI", s("https://linkgeheim.example"))]))),
    ]));
    let res2 = dict(vec![
        ("Font", Object::Dictionary(dict(vec![("F1", Object::Reference(font))]))),
        ("XObject", Object::Dictionary(dict(vec![("Im1", Object::Reference(img)), ("Unused", Object::Reference(unused)), ("Hid", Object::Reference(hidden_img))]))),
        ("Properties", Object::Dictionary(dict(vec![("oc1", Object::Reference(ocg)), ("oc2", Object::Reference(ocg_on))]))),
    ]);
    doc.objects.insert(
        p2,
        Object::Dictionary(dict(vec![
            ("Type", n("Page")),
            ("Parent", Object::Reference(pages_id)),
            ("Contents", Object::Reference(c2)),
            ("Resources", Object::Dictionary(res2)),
            ("Annots", Object::Array(vec![Object::Reference(field2), Object::Reference(link)])),
            ("Thumb", Object::Reference(unused)),
        ])),
    );

    // Seite 3: derselbe Name noch einmal (soll als Warnung gemeldet werden).
    let c3 = doc.add_object(stream(Dictionary::new(), "BT /F1 12 Tf 72 700 Td (Kontakt Max Mustermann) Tj ET"));
    let p3 = doc.add_object(dict(vec![("Type", n("Page")), ("Parent", Object::Reference(pages_id)), ("Contents", Object::Reference(c3))]));

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dict(vec![
            ("Type", n("Pages")),
            ("Count", Object::Integer(3)),
            ("Kids", Object::Array(vec![Object::Reference(p1), Object::Reference(p2), Object::Reference(p3)])),
            ("MediaBox", Rect::new(0.0, 0.0, 612.0, 792.0).to_pdf()),
            ("Resources", Object::Dictionary(dict(vec![("Font", Object::Dictionary(dict(vec![("F1", Object::Reference(font))])))]))),
        ])),
    );

    // Lesezeichen: „Kapitel Max Mustermann“ → S. 1, „Einleitung“ → S. 2 mit Kind „Unterpunkt“ → S. 3.
    let outlines = doc.new_object_id();
    let (o1, o2, o3) = (doc.new_object_id(), doc.new_object_id(), doc.new_object_id());
    doc.objects.insert(o1, Object::Dictionary(dict(vec![("Title", s("Kapitel Max Mustermann")), ("Parent", Object::Reference(outlines)), ("Next", Object::Reference(o2)), ("Dest", Object::Array(vec![Object::Reference(p1), n("Fit")]))])));
    doc.objects.insert(o2, Object::Dictionary(dict(vec![("Title", s("Einleitung")), ("Parent", Object::Reference(outlines)), ("Prev", Object::Reference(o1)), ("First", Object::Reference(o3)), ("Last", Object::Reference(o3)), ("Count", Object::Integer(1)), ("A", Object::Dictionary(dict(vec![("S", n("GoTo")), ("D", Object::Array(vec![Object::Reference(p2), n("Fit")]))])))])));
    doc.objects.insert(o3, Object::Dictionary(dict(vec![("Title", s("Unterpunkt")), ("Parent", Object::Reference(o2)), ("Dest", Object::Array(vec![Object::Reference(p3), n("Fit")]))])));
    doc.objects.insert(outlines, Object::Dictionary(dict(vec![("Type", n("Outlines")), ("First", Object::Reference(o1)), ("Last", Object::Reference(o2)), ("Count", Object::Integer(2))])));

    let xmp = doc.add_object(stream(dict(vec![("Type", n("Metadata")), ("Subtype", n("XML"))]), "<x:xmpmeta><dc:creator>XMPgeheim</dc:creator></x:xmpmeta>"));
    let ef = doc.add_object(stream(dict(vec![("Type", n("EmbeddedFile"))]), "Anhanggeheim Inhalt"));
    let filespec = doc.add_object(dict(vec![("Type", n("Filespec")), ("F", s("anhang.txt")), ("EF", Object::Dictionary(dict(vec![("F", Object::Reference(ef))])))]));
    let js = doc.add_object(dict(vec![("S", n("JavaScript")), ("JS", s("app.alert('JSgeheim')"))]));
    let struct_root = doc.add_object(dict(vec![("Type", n("StructTreeRoot")), ("K", Object::Dictionary(dict(vec![("Type", n("StructElem")), ("S", n("Figure")), ("Alt", s("Altgeheim2"))])))]));
    let acroform = doc.add_object(dict(vec![("Fields", Object::Array(vec![Object::Reference(field1), Object::Reference(field2)])), ("DA", s("/Helv 0 Tf 0 g"))]));
    let catalog = doc.add_object(dict(vec![
        ("Type", n("Catalog")),
        ("Pages", Object::Reference(pages_id)),
        ("Outlines", Object::Reference(outlines)),
        ("Metadata", Object::Reference(xmp)),
        ("AcroForm", Object::Reference(acroform)),
        ("OpenAction", Object::Reference(js)),
        ("StructTreeRoot", Object::Reference(struct_root)),
        ("MarkInfo", Object::Dictionary(dict(vec![("Marked", Object::Boolean(true))]))),
        ("PageLabels", Object::Dictionary(dict(vec![("Nums", Object::Array(vec![Object::Integer(0), Object::Dictionary(dict(vec![("P", s("Labelgeheim"))]))]))]))),
        ("Lang", s("de-DE")),
        (
            "Names",
            Object::Dictionary(dict(vec![
                ("EmbeddedFiles", Object::Dictionary(dict(vec![("Names", Object::Array(vec![s("anhang.txt"), Object::Reference(filespec)]))]))),
                ("JavaScript", Object::Dictionary(dict(vec![("Names", Object::Array(vec![s("start"), Object::Reference(js)]))]))),
            ])),
        ),
        (
            "OCProperties",
            Object::Dictionary(dict(vec![
                ("OCGs", Object::Array(vec![Object::Reference(ocg), Object::Reference(ocg_on)])),
                ("D", Object::Dictionary(dict(vec![("OFF", Object::Array(vec![Object::Reference(ocg)]))]))),
            ])),
        ),
    ]));
    let info = doc.add_object(dict(vec![("Author", s("Max Mustermann")), ("Title", s("Geheimakte")), ("Producer", s("Testerzeuger"))]));
    doc.trailer.set("Root", Object::Reference(catalog));
    doc.trailer.set("Info", Object::Reference(info));
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    Fixture { bytes, p2_content: c2 }
}

/// Hängt einen inkrementellen Stand an: Objekt `id` bekommt neuen Inhalt; der alte bleibt in der Datei stehen.
fn append_revision(bytes: &[u8], id: ObjectId, new_stream: &str) -> Vec<u8> {
    let txt = String::from_utf8_lossy(bytes);
    let pos = txt.rfind("startxref").unwrap();
    let prev: usize = txt[pos + 9..].split_whitespace().next().unwrap().parse().unwrap();
    let doc = Document::load_mem(bytes).unwrap();
    let root = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let info = doc.trailer.get(b"Info").unwrap().as_reference().unwrap();
    let mut out = bytes.to_vec();
    out.extend_from_slice(b"\n");
    let off = out.len();
    out.extend_from_slice(format!("{} {} obj\n<< /Length {} >>\nstream\n{}\nendstream\nendobj\n", id.0, id.1, new_stream.len(), new_stream).as_bytes());
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 1\n0000000000 65535 f \n{} 1\n{:010} {:05} n \n", id.0, off, id.1).as_bytes());
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root {} 0 R /Info {} 0 R /Prev {} >>\nstartxref\n{}\n%%EOF\n", doc.max_id + 1, root.0, info.0, prev, xref).as_bytes());
    out
}

/// Alle Bytes der Datei plus jeder dekodierbare Strom – darin darf nichts Geheimes mehr stehen.
fn everything(bytes: &[u8]) -> Vec<u8> {
    let mut all = bytes.to_vec();
    let doc = Document::load_mem(bytes).unwrap();
    for o in doc.objects.values() {
        if let Object::Stream(st) = o
            && let Ok(p) = plain(st)
        {
            all.extend_from_slice(&p);
        }
    }
    all
}

fn has(hay: &[u8], needle: &str) -> bool {
    text::contains_ci(hay, needle.to_lowercase().as_bytes())
}

const SECRETS: &[&str] = &[
    "Formgeheim",
    "Tooltipgeheim",
    "feldJSgeheim",
    "Notizgeheim",
    "Autorgeheim",
    "Pieceinfogeheim",
    "Ebenengeheim",
    "Ebenenname",
    "Strukturgeheim",
    "Altgeheim",
    "Ungenutztgeheim",
    "Xobjektgeheim",
    "Exifgeheim",
    "linkgeheim",
    "XMPgeheim",
    "Anhanggeheim",
    "JSgeheim",
    "Labelgeheim",
    "Geheimakte",
    "Testerzeuger",
    "Altstandgeheim",
    "Kapitel",
];

fn job() -> RedactJob {
    RedactJob {
        areas: vec![Area { page: 0, rect: Rect::new(70.0, 695.0, 260.0, 715.0) }],
        terms: vec!["Geheim Max Mustermann".into(), "Mustermann".into(), "Geheim".into()],
        dpi: 150,
        keep_bookmarks: vec![false, true, true],
    }
}

#[test]
fn everything_hidden_is_removed() {
    let fx = fixture();
    // Alter Stand: Seite 2 hatte zuerst „Altstandgeheim“, danach wurde der Inhalt inkrementell ersetzt.
    let v1 = append_revision(&fx.bytes, fx.p2_content, "BT /F1 12 Tf 72 700 Td (Altstandgeheim) Tj ET");
    let final_c2 = String::from_utf8(plain(Document::load_mem(&fx.bytes).unwrap().get_object(fx.p2_content).unwrap().as_stream().unwrap()).unwrap()).unwrap();
    let src = append_revision(&v1, fx.p2_content, &final_c2);
    let all_src = everything(&src);
    for secret in SECRETS {
        assert!(has(&all_src, secret) || *secret == "Exifgeheim", "Testdatei soll {secret} enthalten");
    }
    assert!(has(&src, "Exifgeheim"));

    let mut raster = StubRaster::new([200, 200, 200]);
    let (out, report) = redact(&src, None, &job(), &mut raster, None).unwrap();

    let all = everything(&out);
    for secret in SECRETS {
        assert!(!has(&all, secret), "{secret} steht noch in der Ausgabe");
    }
    // Sichtbares bleibt: Text von Seite 2, sichtbare Ebene, Kürzel aus dem ActualText-Abschnitt, flaches Feld.
    for keep in ["Oeffentlich Seite zwei", "Sichtbarebene", "Kuerzel", "Feldanzeige", "Kontakt Max Mustermann"] {
        assert!(has(&all, keep), "{keep} fehlt in der Ausgabe");
    }
    assert!(!has(&all, "Seite eins bleibt"), "Seite 1 muss komplett Bild sein");
    assert_eq!(report.rasterized, vec![0]);
    assert!(report.fallback.is_empty(), "{:?}", report.fallback);
    assert_eq!(report.flattened_fields, 1);
    assert_eq!(report.removed.old_revisions, 2);
    assert!(report.removed.form_fields && report.removed.attachments && report.removed.javascript);
    assert!(report.removed.metadata && report.removed.layers && report.removed.structure);
    // Notiz, Popup und Link; Widgets zählen als Formularfelder.
    assert_eq!(report.removed.annotations, 3);
    assert_eq!(report.removed.bookmarks_dropped, 1);
    // „Mustermann“ steht noch auf Seite 3 → Warnung, keine Ausgabe-Sperre.
    assert!(report.warnings.contains(&TermHit { term: "Mustermann".into(), place: Place::Page(2) }), "{:?}", report.warnings);
    assert!(!report.warnings.iter().any(|w| w.place == Place::Page(0)));

    // Aufbau: ein Stand, kein Info, nur zwei Lesezeichen, drei Seiten, neue ID.
    assert_eq!(out.windows(5).filter(|w| *w == b"%%EOF").count(), 1);
    let doc = Document::load_mem(&out).unwrap();
    assert!(!doc.trailer.has(b"Info") && doc.trailer.has(b"ID"));
    assert_eq!(doc.get_pages().len(), 3);
    let marks = bookmarks(&doc, &[]);
    assert_eq!(marks.iter().map(|b| (b.title.as_str(), b.level, b.page)).collect::<Vec<_>>(), vec![("Einleitung", 0, Some(1)), ("Unterpunkt", 1, Some(2))]);
    let v = verify::verify(&out, &SECRETS.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &report.rasterized);
    assert!(v.ok() && v.warnings.is_empty(), "{v:?}");

    // Die Rasterung bekam eine bereinigte Kopie: nur das Formularfeld, kein JavaScript, keine Anhänge.
    let r = Document::load_mem(raster.loaded.as_ref().unwrap()).unwrap();
    let rall = everything(raster.loaded.as_ref().unwrap());
    for secret in ["Notizgeheim", "JSgeheim", "feldJSgeheim", "Anhanggeheim", "XMPgeheim", "Geheimakte"] {
        assert!(!has(&rall, secret), "{secret} in der Raster-Kopie");
    }
    let p1 = r.get_pages()[&1];
    assert_eq!(r.get_page_annotations(p1).unwrap().len(), 1);
    assert_eq!(raster.calls, vec![(0, 1275, 1650)]);
}

/// Bild der ersten gerasterten Seite dekodieren.
fn page_image(out: &[u8], page: u32) -> (u32, u32, usize, Vec<u8>) {
    let doc = Document::load_mem(out).unwrap();
    let pid = doc.get_pages()[&(page + 1)];
    let pd = doc.get_dictionary(pid).unwrap();
    let res = pd.get(b"Resources").unwrap().as_dict().unwrap();
    let xo = res.get(b"XObject").unwrap().as_dict().unwrap();
    let im = doc.get_object(xo.get(b"Im0").unwrap().as_reference().unwrap()).unwrap().as_stream().unwrap();
    let w = im.dict.get(b"Width").unwrap().as_i64().unwrap() as u32;
    let h = im.dict.get(b"Height").unwrap().as_i64().unwrap() as u32;
    let comps = if im.dict.get(b"ColorSpace").unwrap().as_name().unwrap() == b"DeviceGray" { 1 } else { 3 };
    (w, h, comps, plain(im).unwrap())
}

#[test]
fn areas_are_burnt_into_pixels() {
    let fx = fixture();
    let mut raster = StubRaster::new([255, 0, 0]);
    let mut j = job();
    j.dpi = 150;
    let (out, _) = redact(&fx.bytes, None, &j, &mut raster, None).unwrap();
    let (w, h, comps, px) = page_image(&out, 0);
    assert_eq!((w, h, comps), (1275, 1650, 3));
    let at = |x: u32, y: u32| px[((y * w + x) * 3) as usize..((y * w + x) * 3 + 3) as usize].to_vec();
    // Fläche x 70..260, y 695..715 pt → Pixel x 145..542, y (792-715)*150/72=160 .. (792-695)*150/72≈202.
    assert_eq!(at(300, 180), vec![0, 0, 0]);
    assert_eq!(at(146, 161), vec![0, 0, 0]);
    assert_eq!(at(600, 180), vec![255, 0, 0]);
    assert_eq!(at(300, 300), vec![255, 0, 0]);
    assert_eq!(at(140, 180), vec![255, 0, 0]);
}

#[test]
fn ocr_layer_skips_redacted_words() {
    let fx = fixture();
    let mut raster = StubRaster::new([255, 255, 255]);
    let mut ocr = StubOcr(vec![
        // In der Fläche (Pixel bei 150 dpi).
        OcrWord { text: "Geheimwort".into(), x0: 150.0, y0: 165.0, x1: 300.0, y1: 195.0 },
        OcrWord { text: "Sichtbar".into(), x0: 150.0, y0: 600.0, x1: 300.0, y1: 630.0 },
        // Außerhalb, aber mit geschwärztem Begriff.
        OcrWord { text: "Mustermann".into(), x0: 150.0, y0: 700.0, x1: 300.0, y1: 730.0 },
    ]);
    let (out, report) = redact(&fx.bytes, None, &job(), &mut raster, Some(&mut ocr)).unwrap();
    let all = everything(&out);
    assert!(has(&all, "Sichtbar"));
    assert!(!has(&all, "Geheimwort"));
    let doc = Document::load_mem(&out).unwrap();
    let pid = doc.get_pages()[&1];
    let content = String::from_utf8(doc.get_page_content(pid).unwrap()).unwrap();
    assert!(content.contains("3 Tr") && !content.contains("Mustermann"));
    assert_eq!(report.rasterized, vec![0]);
}

#[test]
fn inline_image_page_falls_back_to_raster() {
    let mut doc = Document::with_version("1.5");
    let pages = doc.new_object_id();
    let font = doc.add_object(dict(vec![("Type", n("Font")), ("Subtype", n("Type1")), ("BaseFont", n("Helvetica"))]));
    let c1 = doc.add_object(stream(Dictionary::new(), "BT /F1 12 Tf 72 700 Td (Erste Seite) Tj ET"));
    let c2 = doc.add_object(stream(Dictionary::new(), "BT /F1 12 Tf 72 700 Td (Inlinegeheim) Tj ET q 10 0 0 10 0 0 cm BI /W 1 /H 1 /CS /G /BPC 8 ID \x7f EI Q"));
    let p1 = doc.add_object(dict(vec![("Type", n("Page")), ("Parent", Object::Reference(pages)), ("Contents", Object::Reference(c1))]));
    let p2 = doc.add_object(dict(vec![("Type", n("Page")), ("Parent", Object::Reference(pages)), ("Contents", Object::Reference(c2))]));
    doc.objects.insert(pages, Object::Dictionary(dict(vec![("Type", n("Pages")), ("Count", Object::Integer(2)), ("Kids", Object::Array(vec![Object::Reference(p1), Object::Reference(p2)])), ("MediaBox", Rect::new(0.0, 0.0, 300.0, 300.0).to_pdf()), ("Resources", Object::Dictionary(dict(vec![("Font", Object::Dictionary(dict(vec![("F1", Object::Reference(font))])))])))])));
    let cat = doc.add_object(dict(vec![("Type", n("Catalog")), ("Pages", Object::Reference(pages))]));
    doc.trailer.set("Root", Object::Reference(cat));
    let mut src = Vec::new();
    doc.save_to(&mut src).unwrap();

    let mut raster = StubRaster::new([255, 255, 255]);
    let j = RedactJob { areas: vec![Area { page: 0, rect: Rect::new(70.0, 695.0, 200.0, 715.0) }], terms: vec!["Erste Seite".into()], dpi: 150, keep_bookmarks: vec![] };
    let (out, report) = redact(&src, None, &j, &mut raster, None).unwrap();
    assert_eq!(report.rasterized, vec![0, 1]);
    assert_eq!(report.fallback.len(), 1);
    assert_eq!(report.fallback[0].0, 1);
    assert!(!has(&everything(&out), "Inlinegeheim"));
    // Kein halb kopierter Rest der abgebrochenen Seite (Rücknahme + Aufräumen).
    let d = Document::load_mem(&out).unwrap();
    assert!(d.objects.values().all(|o| o.as_dict().map(|d| !d.has(b"BaseFont")).unwrap_or(true)));
}

#[test]
fn encrypted_source_needs_password() {
    use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
    use lopdf::{EncryptionState, EncryptionVersion, Permissions};
    use std::sync::Arc;
    let fx = fixture();
    let mut doc = Document::load_mem(&fx.bytes).unwrap();
    let key = [7u8; 32];
    let cf: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let v = EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), cf)]),
        file_encryption_key: &key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: "besitzer",
        user_password: "geheim123",
        permissions: Permissions::all(),
    };
    let state = EncryptionState::try_from(v).unwrap();
    doc.encrypt(&state).unwrap();
    let mut enc = Vec::new();
    doc.save_to(&mut enc).unwrap();
    assert!(!has(&enc, "Notizgeheim"));

    let mut raster = StubRaster::new([255, 255, 255]);
    assert!(matches!(redact(&enc, None, &job(), &mut raster, None), Err(RedactError::Open(_))));
    assert!(matches!(redact(&enc, Some("falsch"), &job(), &mut raster, None), Err(RedactError::Open(_))));
    let (out, report) = redact(&enc, Some("geheim123"), &job(), &mut raster, None).unwrap();
    assert!(report.removed.was_encrypted);
    let all = everything(&out);
    assert!(has(&all, "Oeffentlich Seite zwei"));
    assert!(!has(&all, "Notizgeheim") && !has(&all, "geheim123"));
    assert!(!Document::load_mem(&out).unwrap().trailer.has(b"Encrypt"));
}

#[test]
fn verify_rejects_unsafe_files() {
    let fx = fixture();
    let src = append_revision(&fx.bytes, fx.p2_content, "BT ET");
    let v = verify::verify(&src, &["Notizgeheim".into(), "Geheimakte".into()], &[0]);
    assert!(!v.ok());
    let all = v.errors.join("\n");
    for expect in ["Dateienden", "Trailer enthält /Info", "/Annots", "/AcroForm", "/Metadata", "/OCProperties", "„Notizgeheim“", "„Geheimakte“", "Katalog enthält"] {
        assert!(all.contains(expect), "{expect} fehlt in {all}");
    }
}

#[test]
fn job_is_validated() {
    let fx = fixture();
    let mut raster = StubRaster::new([255, 255, 255]);
    let mut j = job();
    j.dpi = 100;
    assert!(matches!(redact(&fx.bytes, None, &j, &mut raster, None), Err(RedactError::Job(_))));
    let mut j = job();
    j.areas[0].page = 9;
    assert!(matches!(redact(&fx.bytes, None, &j, &mut raster, None), Err(RedactError::Job(_))));
    let mut j = job();
    j.areas[0].rect = Rect::new(5.0, 5.0, 5.0, 9.0);
    assert!(matches!(redact(&fx.bytes, None, &j, &mut raster, None), Err(RedactError::Job(_))));
}

#[test]
fn bookmarks_list_with_terms() {
    let fx = fixture();
    let doc = Document::load_mem(&fx.bytes).unwrap();
    let b = bookmarks(&doc, &["mustermann".into()]);
    assert_eq!(b.len(), 3);
    assert_eq!((b[0].title.as_str(), b[0].page, b[0].contains_term), ("Kapitel Max Mustermann", Some(0), true));
    assert_eq!((b[1].title.as_str(), b[1].page, b[1].contains_term), ("Einleitung", Some(1), false));
    assert_eq!((b[2].title.as_str(), b[2].level), ("Unterpunkt", 1));
}

#[test]
fn geometry_rotation_and_crop() {
    let g = PageGeom { media: Rect::new(0.0, 0.0, 600.0, 800.0), crop: Rect::new(100.0, 100.0, 500.0, 700.0), rotate: 0, user_unit: 1.0 };
    assert_eq!(g.display_size_pt(), (400.0, 600.0));
    assert_eq!(g.pixel_size(144), (800, 1200));
    // Punkt oben links der CropBox → (0, 0).
    assert_eq!(g.to_image(100.0, 700.0, (800, 1200)), (0.0, 0.0));
    let g90 = PageGeom { rotate: 90, ..g };
    assert_eq!(g90.display_size_pt(), (600.0, 400.0));
    // Bei 90° landet die untere linke Ecke der CropBox oben links.
    assert_eq!(g90.to_image(100.0, 100.0, (600, 400)), (0.0, 0.0));
    assert_eq!(g90.to_image(500.0, 700.0, (600, 400)), (600.0, 400.0));
    let g180 = PageGeom { rotate: 180, ..g };
    assert_eq!(g180.to_image(100.0, 100.0, (400, 600)), (400.0, 0.0));
    let g270 = PageGeom { rotate: 270, ..g };
    assert_eq!(g270.to_image(100.0, 100.0, (600, 400)), (600.0, 400.0));
    // Rechteck außerhalb der CropBox wird beschnitten bzw. fällt weg.
    assert_eq!(g.to_pixels(&Rect::new(0.0, 0.0, 50.0, 50.0), (400, 600), 0), None);
    assert_eq!(g.to_pixels(&Rect::new(90.0, 650.0, 150.0, 710.0), (400, 600), 1), Some((0, 0, 51, 51)));
}

#[test]
fn rotated_cropped_page_is_redacted_in_place() {
    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let font = doc.add_object(dict(vec![("Type", n("Font")), ("Subtype", n("Type1")), ("BaseFont", n("Helvetica"))]));
    let c = doc.add_object(stream(Dictionary::new(), "BT /F1 12 Tf 150 150 Td (Gedrehtgeheim) Tj ET BT /F1 12 Tf 20 20 Td (Ausserhalbgeheim) Tj ET"));
    let p = doc.add_object(dict(vec![("Type", n("Page")), ("Parent", Object::Reference(pages)), ("Contents", Object::Reference(c)), ("Rotate", Object::Integer(90)), ("CropBox", Rect::new(100.0, 100.0, 500.0, 700.0).to_pdf())]));
    doc.objects.insert(pages, Object::Dictionary(dict(vec![("Type", n("Pages")), ("Count", Object::Integer(1)), ("Kids", Object::Array(vec![Object::Reference(p)])), ("MediaBox", Rect::new(0.0, 0.0, 600.0, 800.0).to_pdf()), ("Resources", Object::Dictionary(dict(vec![("Font", Object::Dictionary(dict(vec![("F1", Object::Reference(font))])))])))])));
    let cat = doc.add_object(dict(vec![("Type", n("Catalog")), ("Pages", Object::Reference(pages))]));
    doc.trailer.set("Root", Object::Reference(cat));
    let mut src = Vec::new();
    doc.save_to(&mut src).unwrap();
    let mut raster = StubRaster::new([255, 255, 255]);
    let j = RedactJob { areas: vec![Area { page: 0, rect: Rect::new(140.0, 140.0, 260.0, 170.0) }], terms: vec!["Gedrehtgeheim".into()], dpi: 150, keep_bookmarks: vec![] };
    let (out, _) = redact(&src, None, &j, &mut raster, None).unwrap();
    // Angezeigte Größe nach Drehung: 600 × 400 pt → 1250 × 833 px.
    assert_eq!(raster.calls, vec![(0, 1250, 833)]);
    let (w, h, comps, px) = page_image(&out, 0);
    assert_eq!((w, h, comps), (1250, 833, 1));
    // Fläche: Benutzerraum (140..260, 140..170) → angezeigt x = v-100 = 40..70 pt, y = u-100 = 40..160 pt.
    let at = |x: u32, y: u32| px[(y * w + x) as usize];
    assert_eq!(at((55.0 * 150.0 / 72.0) as u32, (100.0 * 150.0 / 72.0) as u32), 0);
    assert_eq!(at((200.0 * 150.0 / 72.0) as u32, (100.0 * 150.0 / 72.0) as u32), 255);
    let all = everything(&out);
    assert!(!has(&all, "Gedrehtgeheim") && !has(&all, "Ausserhalbgeheim"));
    let d = Document::load_mem(&out).unwrap();
    let pd = d.get_dictionary(d.get_pages()[&1]).unwrap();
    assert!(!pd.has(b"Rotate") && !pd.has(b"CropBox"));
}

#[test]
fn hidden_layer_with_unbalanced_state_falls_back() {
    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let ocg = doc.add_object(dict(vec![("Type", n("OCG")), ("Name", s("L"))]));
    let font = doc.add_object(dict(vec![("Type", n("Font")), ("Subtype", n("Type1")), ("BaseFont", n("Helvetica"))]));
    let c1 = doc.add_object(stream(Dictionary::new(), "BT /F1 12 Tf 72 700 Td (Eins) Tj ET"));
    // q öffnet im versteckten Abschnitt, Q schließt außerhalb → nicht sicher filterbar.
    let c2 = doc.add_object(stream(Dictionary::new(), "/OC /o BDC q BT /F1 12 Tf 72 650 Td (Unbalanciertgeheim) Tj ET EMC Q"));
    let res = dict(vec![("Font", Object::Dictionary(dict(vec![("F1", Object::Reference(font))]))), ("Properties", Object::Dictionary(dict(vec![("o", Object::Reference(ocg))])))]);
    let p1 = doc.add_object(dict(vec![("Type", n("Page")), ("Parent", Object::Reference(pages)), ("Contents", Object::Reference(c1)), ("Resources", Object::Dictionary(res.clone()))]));
    let p2 = doc.add_object(dict(vec![("Type", n("Page")), ("Parent", Object::Reference(pages)), ("Contents", Object::Reference(c2)), ("Resources", Object::Dictionary(res))]));
    doc.objects.insert(pages, Object::Dictionary(dict(vec![("Type", n("Pages")), ("Count", Object::Integer(2)), ("Kids", Object::Array(vec![Object::Reference(p1), Object::Reference(p2)])), ("MediaBox", Rect::new(0.0, 0.0, 200.0, 200.0).to_pdf())])));
    let cat = doc.add_object(dict(vec![
        ("Type", n("Catalog")),
        ("Pages", Object::Reference(pages)),
        ("OCProperties", Object::Dictionary(dict(vec![("OCGs", Object::Array(vec![Object::Reference(ocg)])), ("D", Object::Dictionary(dict(vec![("BaseState", n("OFF"))])))]))),
    ]));
    doc.trailer.set("Root", Object::Reference(cat));
    let mut src = Vec::new();
    doc.save_to(&mut src).unwrap();
    let mut raster = StubRaster::new([255, 255, 255]);
    let j = RedactJob { areas: vec![Area { page: 0, rect: Rect::new(70.0, 695.0, 120.0, 715.0) }], terms: vec![], dpi: 150, keep_bookmarks: vec![] };
    let (out, report) = redact(&src, None, &j, &mut raster, None).unwrap();
    assert_eq!(report.rasterized, vec![0, 1]);
    assert!(!has(&everything(&out), "Unbalanciertgeheim"));
}
