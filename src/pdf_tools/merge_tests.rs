//! Tests für PDFs zusammenfügen (#524): Reihenfolge, Seitenzahl, Lesezeichen, defekte und verschlüsselte Dateien, nie
//! überschreiben, dieselbe Datei zweimal, Formularfelder, signierte PDFs, MCP.

use super::convert::pdf_text::{self, PdfTextOpts};
use super::job::{self, Event, FileReport, Job, Tool};
use super::merge::{self, MergeError, MergeOpts};
use super::protect::{self, ProtectOpts, Rights};
use super::*;
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::path::PathBuf;

fn tmp(name: &str) -> PathBuf {
    let mut b = [0u8; 6];
    getrandom::fill(&mut b).unwrap();
    let d = std::env::temp_dir().join(format!("pd-pdfmerge-{name}-{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Test-PDF: Seiten mit Text; Ressourcen und MediaBox nur am Seitenbaum (geerbt). Optional ein Textfeld `field` auf
/// Seite 1, Lesezeichen je Seite („<Text>“) plus eines mit dem benannten Ziel `kap` (→ letzte Seite), ein Link auf Seite
/// 1 mit demselben benannten Ziel, und eine digitale Signatur (nur die Struktur, kein gültiger Inhalt).
struct Spec<'a> {
    pages: &'a [&'a str],
    field: Option<&'a str>,
    outline: bool,
    signed: bool,
}

fn make_pdf(s: &Spec) -> Vec<u8> {
    let mut doc = Document::with_version("1.6");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let mut kids = Vec::new();
    let mut page_ids = Vec::new();
    for t in s.pages {
        let c = doc.add_object(Stream::new(dictionary! {}, format!("BT /F1 12 Tf 72 720 Td ({t}) Tj ET\n").into_bytes()));
        let p = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id, "Contents" => c });
        kids.push(Object::Reference(p));
        page_ids.push(p);
    }
    let n = kids.len() as i64;
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => kids, "Count" => n,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        }),
    );
    let mut catalog = dictionary! { "Type" => "Catalog", "Pages" => pages_id };
    let first = page_ids[0];
    let last = *page_ids.last().unwrap();
    let mut fields = Vec::new();
    if let Some(name) = s.field {
        let w = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx", "T" => Object::string_literal(name), "V" => Object::string_literal("Wert"),
            "Rect" => vec![72.into(), 600.into(), 272.into(), 620.into()], "P" => first,
        });
        fields.push(Object::Reference(w));
    }
    if s.signed {
        let sig = doc.add_object(dictionary! { "Type" => "Sig", "Filter" => "Adobe.PPKLite", "ByteRange" => vec![0.into(), 10.into(), 20.into(), 30.into()], "Contents" => Object::String(vec![0; 8], lopdf::StringFormat::Hexadecimal) });
        let f = doc.add_object(dictionary! { "Type" => "Annot", "Subtype" => "Widget", "FT" => "Sig", "T" => Object::string_literal("Signatur"), "V" => sig, "Rect" => vec![0.into(), 0.into(), 0.into(), 0.into()], "P" => first });
        fields.push(Object::Reference(f));
    }
    let mut annots: Vec<Object> = fields.clone();
    if s.outline {
        // Benanntes Ziel `kap` im Namensbaum → letzte Seite
        let dests = doc.add_object(dictionary! { "Names" => vec![Object::string_literal("kap"), vec![Object::Reference(last), "Fit".into()].into()] });
        catalog.set("Names", dictionary! { "Dests" => dests });
        let link = doc.add_object(dictionary! { "Type" => "Annot", "Subtype" => "Link", "Rect" => vec![0.into(), 0.into(), 50.into(), 50.into()], "Dest" => Object::string_literal("kap") });
        annots.push(Object::Reference(link));
        let root = doc.new_object_id();
        let mut items = Vec::new();
        for (i, t) in s.pages.iter().enumerate() {
            items.push(doc.add_object(dictionary! { "Title" => Object::string_literal(*t), "Parent" => root, "Dest" => vec![Object::Reference(page_ids[i]), "Fit".into()] }));
        }
        items.push(doc.add_object(dictionary! { "Title" => Object::string_literal("Kapitel"), "Parent" => root, "Dest" => Object::string_literal("kap") }));
        for i in 0..items.len() {
            let d = doc.get_dictionary_mut(items[i]).unwrap();
            if i > 0 {
                d.set("Prev", items[i - 1]);
            }
            if i + 1 < items.len() {
                d.set("Next", items[i + 1]);
            }
        }
        doc.objects.insert(root, Object::Dictionary(dictionary! { "Type" => "Outlines", "First" => items[0], "Last" => *items.last().unwrap(), "Count" => items.len() as i64 }));
        catalog.set("Outlines", root);
    }
    if !annots.is_empty() {
        doc.get_dictionary_mut(first).unwrap().set("Annots", annots);
    }
    if !fields.is_empty() {
        let mut form = dictionary! { "Fields" => fields, "DA" => Object::string_literal("/Helv 0 Tf 0 g"), "NeedAppearances" => true };
        if s.signed {
            form.set("SigFlags", 3);
        }
        catalog.set("AcroForm", form);
    }
    let cat = doc.add_object(catalog);
    doc.trailer.set("Root", cat);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn plain(pages: &[&str]) -> Vec<u8> {
    make_pdf(&Spec { pages, field: None, outline: false, signed: false })
}

fn run_merge(inputs: &[(&str, Vec<u8>)], opts: &MergeOpts) -> std::result::Result<merge::Merged, MergeError> {
    merge::merge(inputs.len(), &mut |i| Ok((inputs[i].0.to_string(), inputs[i].1.clone())), opts)
}

fn page_texts(bytes: &[u8]) -> Vec<String> {
    let l = load_pdf(bytes, None).unwrap();
    let n = l.doc.get_pages().len();
    (1..=n).map(|p| pdf_text::to_text(&l.doc, &PdfTextOpts { pages: p.to_string(), page_breaks: false }).unwrap().trim().to_string()).collect()
}

fn dict<'a>(doc: &'a Document, o: &'a Object) -> &'a Dictionary {
    match o {
        Object::Reference(id) => doc.get_dictionary(*id).unwrap(),
        Object::Dictionary(d) => d,
        _ => panic!("kein Wörterbuch: {o:?}"),
    }
}

/// Kinder eines Lesezeichens bzw. der Wurzel: (Nummer, Titel).
fn children(doc: &Document, parent: &Dictionary) -> Vec<(ObjectId, String)> {
    let mut v = Vec::new();
    let mut cur = parent.get(b"First").and_then(Object::as_reference).ok();
    while let Some(id) = cur {
        let d = doc.get_dictionary(id).unwrap();
        assert_eq!(d.get(b"Parent").unwrap().as_reference().unwrap(), parent_id(doc, parent), "Parent");
        v.push((id, String::from_utf8_lossy(d.get(b"Title").unwrap().as_str().unwrap()).into_owned()));
        cur = d.get(b"Next").and_then(Object::as_reference).ok();
        assert!(v.len() < 100);
    }
    v
}

fn parent_id(doc: &Document, parent: &Dictionary) -> ObjectId {
    *doc.objects.iter().find(|(_, o)| o.as_dict().is_ok_and(|d| std::ptr::eq(d, parent))).map(|(id, _)| id).unwrap()
}

fn outline_root(doc: &Document) -> &Dictionary {
    dict(doc, doc.catalog().unwrap().get(b"Outlines").unwrap())
}

fn dest_page(doc: &Document, item: ObjectId) -> ObjectId {
    let d = doc.get_dictionary(item).unwrap();
    d.get(b"Dest").unwrap().as_array().unwrap()[0].as_reference().unwrap()
}

#[test]
fn merge_keeps_the_chosen_order_and_all_pages() {
    let a = plain(&["A1", "A2"]);
    let b = plain(&["B1"]);
    let c = plain(&["C1", "C2", "C3"]);
    let m = run_merge(&[("b", b), ("c", c), ("a", a)], &MergeOpts::default()).unwrap();
    assert_eq!(m.pages, 6);
    assert_eq!(page_texts(&m.bytes), ["B1", "C1", "C2", "C3", "A1", "A2"]);
    // flacher Seitenbaum: geerbte Ressourcen und MediaBox stehen jetzt an jeder Seite
    let doc = load_pdf(&m.bytes, None).unwrap().doc;
    for (_, p) in doc.get_pages() {
        let d = doc.get_dictionary(p).unwrap();
        assert!(d.has(b"Resources") && d.has(b"MediaBox"), "{d:?}");
        let parent = d.get(b"Parent").unwrap().as_reference().unwrap();
        assert_eq!(doc.get_dictionary(parent).unwrap().get(b"Count").unwrap().as_i64().unwrap(), 6);
    }
    // keine alten Kataloge oder Seitenbäume übrig
    let catalogs = doc.objects.values().filter(|o| o.as_dict().is_ok_and(|d| d.has_type(b"Catalog"))).count();
    assert_eq!(catalogs, 1);
    let trees = doc.objects.values().filter(|o| o.as_dict().is_ok_and(|d| d.has_type(b"Pages"))).count();
    assert_eq!(trees, 1);
    // weniger als zwei Dateien geht nicht
    assert!(matches!(run_merge(&[("a", plain(&["x"]))], &MergeOpts::default()), Err(MergeError::Other(_))));
}

#[test]
fn merge_bookmarks_per_file_and_resolved_named_destinations() {
    let a = make_pdf(&Spec { pages: &["A1", "A2"], field: None, outline: true, signed: false });
    let b = make_pdf(&Spec { pages: &["B1", "B2", "B3"], field: None, outline: true, signed: false });
    let m = run_merge(&[("erste", a.clone()), ("zweite", b.clone())], &MergeOpts { bookmarks: true }).unwrap();
    let doc = load_pdf(&m.bytes, None).unwrap().doc;
    let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
    assert_eq!(pages.len(), 5);
    assert_eq!(doc.catalog().unwrap().get(b"PageMode").unwrap().as_name().unwrap(), b"UseOutlines");
    let root = outline_root(&doc);
    let top = children(&doc, root);
    assert_eq!(top.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), ["erste", "zweite"]);
    // Lesezeichen je Datei springt auf deren erste Seite, darunter die eigenen Lesezeichen
    assert_eq!(dest_page(&doc, top[0].0), pages[0]);
    assert_eq!(dest_page(&doc, top[1].0), pages[2]);
    let second = doc.get_dictionary(top[1].0).unwrap();
    let kids = children(&doc, second);
    assert_eq!(kids.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), ["B1", "B2", "B3", "Kapitel"]);
    assert_eq!(dest_page(&doc, kids[1].0), pages[3]);
    // Benanntes Ziel `kap` gibt es in beiden Dateien: je Datei auf die eigene letzte Seite aufgelöst
    assert_eq!(dest_page(&doc, kids[3].0), pages[4]);
    let first_kids = children(&doc, doc.get_dictionary(top[0].0).unwrap());
    assert_eq!(dest_page(&doc, first_kids[2].0), pages[1]);
    // Link auf Seite 1 der zweiten Datei ebenso
    let annots = doc.get_dictionary(pages[2]).unwrap().get(b"Annots").unwrap().as_array().unwrap();
    let link = annots.iter().map(|a| doc.get_dictionary(a.as_reference().unwrap()).unwrap()).find(|d| d.get(b"Subtype").and_then(Object::as_name).ok() == Some(&b"Link"[..])).unwrap();
    assert_eq!(link.get(b"Dest").unwrap().as_array().unwrap()[0].as_reference().unwrap(), pages[4]);

    // ohne „Lesezeichen je Datei“: die vorhandenen hintereinander
    let m = run_merge(&[("erste", a), ("zweite", b)], &MergeOpts { bookmarks: false }).unwrap();
    let doc = load_pdf(&m.bytes, None).unwrap().doc;
    let top = children(&doc, outline_root(&doc));
    assert_eq!(top.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), ["A1", "A2", "Kapitel", "B1", "B2", "B3", "Kapitel"]);
    assert!(doc.catalog().unwrap().get(b"PageMode").is_err());
    // ohne Lesezeichen in den Eingaben und ohne Option: kein Outlines-Eintrag
    let m = run_merge(&[("x", plain(&["X"])), ("y", plain(&["Y"]))], &MergeOpts { bookmarks: false }).unwrap();
    assert!(load_pdf(&m.bytes, None).unwrap().doc.catalog().unwrap().get(b"Outlines").is_err());
}

#[test]
fn merge_reports_broken_and_protected_files_and_writes_nothing() {
    let good = plain(&["G"]);
    let broken = b"%PDF-1.7\nkaputt kaputt\n%%EOF".to_vec();
    let not_pdf = b"hallo".to_vec();
    let Err(MergeError::Files(list)) = run_merge(&[("g", good.clone()), ("k", broken), ("n", not_pdf)], &MergeOpts::default()) else { panic!("Fehler je Datei erwartet") };
    assert_eq!(list.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [1, 2]);
    assert!(list.iter().all(|(_, m)| !m.is_empty()));

    // Passwortschutz und Rechte-Sperre: klare Meldung, auf „Entsperren“ verwiesen
    let mut l = load_pdf(&good, None).unwrap();
    let (locked, _) = protect::protect(&mut l.doc, &ProtectOpts { user_password: Password::new("pw"), owner_password: Password::new("chef"), rights: Rights::default() }).unwrap();
    let mut l = load_pdf(&good, None).unwrap();
    let (perms, _) = protect::protect(&mut l.doc, &ProtectOpts { user_password: Password::default(), owner_password: Password::new("chef"), rights: Rights { copy: false, ..Default::default() } }).unwrap();
    let Err(MergeError::Files(list)) = run_merge(&[("pw", locked.clone()), ("g", good.clone()), ("r", perms)], &MergeOpts::default()) else { panic!() };
    assert_eq!(list.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [0, 2]);
    for (_, m) in &list {
        let m = m.to_lowercase();
        assert!(m.contains("entsperren") || m.contains("unlock"), "{m}");
    }
    assert!(list[0].1.to_lowercase().contains("passw"), "{}", list[0].1);

    // Als Auftrag: Bericht je fehlerhafter Datei, keine Ausgabe
    let d = tmp("broken");
    let (pg, pl) = (d.join("gut.pdf"), d.join("geschützt.pdf"));
    std::fs::write(&pg, &good).unwrap();
    std::fs::write(&pl, &locked).unwrap();
    let job = Job { tool: Tool::Merge { opts: MergeOpts::default() }, inputs: vec![pg.clone(), pl.clone()], output: OutputOpts::default(), password: None, lang: "de".into(), pdfium: None };
    let mut ev = Vec::new();
    job::run_job(&job, &mut |e| ev.push(e));
    let files: Vec<FileReport> = ev.iter().filter_map(|e| if let Event::File(f) = e { Some(f.clone()) } else { None }).collect();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].input, pl);
    assert!(!files[0].ok && files[0].outputs.is_empty());
    assert!(matches!(ev.last(), Some(Event::Done { ok: 0, failed: 1 })));
    let mut names: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["geschützt.pdf", "gut.pdf"], "keine (halbe) Ausgabe, keine Temp-Datei");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn merge_job_never_overwrites() {
    let d = tmp("noover");
    let (a, b) = (d.join("a.pdf"), d.join("b.pdf"));
    std::fs::write(&a, plain(&["A"])).unwrap();
    std::fs::write(&b, plain(&["B"])).unwrap();
    let a_before = std::fs::read(&a).unwrap();
    // Standardname `<erste>-zusammengefügt.pdf` bzw. `-merged.pdf`, auch mit gesetztem „Überschreiben“
    let job = Job { tool: Tool::Merge { opts: MergeOpts::default() }, inputs: vec![a.clone(), b.clone()], output: OutputOpts { overwrite: true, ..Default::default() }, password: None, lang: "en".into(), pdfium: None };
    let run = || {
        let mut ev = Vec::new();
        job::run_job(&job, &mut |e| ev.push(e));
        let f = ev.iter().find_map(|e| if let Event::File(f) = e { Some(f.clone()) } else { None }).unwrap();
        assert!(f.ok, "{f:?}");
        f.outputs[0].clone()
    };
    let o1 = run();
    let name = o1.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name == "a-merged.pdf" || name == "a-zusammengefügt.pdf", "{name}");
    assert_eq!(o1.parent().unwrap(), d.as_path());
    let first = std::fs::read(&o1).unwrap();
    let o2 = run();
    assert_ne!(o1, o2);
    assert!(o2.to_string_lossy().ends_with(" (2).pdf"), "{}", o2.display());
    assert_eq!(std::fs::read(&o1).unwrap(), first, "die erste Ausgabe bleibt");
    assert_eq!(std::fs::read(&a).unwrap(), a_before, "die Quelle bleibt");
    // Anhang leer → Standard (nie die Quelle selbst); Zielordner wählbar
    let out = d.join("ziel");
    let job = Job { tool: Tool::Merge { opts: MergeOpts::default() }, inputs: vec![b.clone(), a.clone()], output: OutputOpts { dir: Some(out.clone()), suffix: "-alles".into(), overwrite: true }, password: None, lang: "en".into(), pdfium: None };
    let mut ev = Vec::new();
    job::run_job(&job, &mut |e| ev.push(e));
    assert!(out.join("b-alles.pdf").exists(), "{ev:?}");
    assert_eq!(page_texts(&std::fs::read(out.join("b-alles.pdf")).unwrap()), ["B", "A"]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn merge_same_file_twice_renames_form_fields() {
    let a = make_pdf(&Spec { pages: &["A1", "A2"], field: Some("Name"), outline: true, signed: false });
    let m = run_merge(&[("a", a.clone()), ("a", a)], &MergeOpts::default()).unwrap();
    assert_eq!(m.pages, 4);
    assert_eq!(page_texts(&m.bytes), ["A1", "A2", "A1", "A2"]);
    assert!(m.notes.iter().any(|n| n.starts_with("1 ")), "{:?}", m.notes);
    let doc = load_pdf(&m.bytes, None).unwrap().doc;
    let form = dict(&doc, doc.catalog().unwrap().get(b"AcroForm").unwrap());
    assert!(form.get(b"NeedAppearances").unwrap().as_bool().unwrap());
    let names: Vec<Vec<u8>> = form.get(b"Fields").unwrap().as_array().unwrap().iter().map(|f| dict(&doc, f).get(b"T").unwrap().as_str().unwrap().to_vec()).collect();
    assert_eq!(names, [b"Name".to_vec(), b"Name_2".to_vec()]);
    // die Widgets hängen an verschiedenen Seiten, jedes Lesezeichen „a“ springt auf seine eigene erste Seite
    let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
    let top = children(&doc, outline_root(&doc));
    assert_eq!((dest_page(&doc, top[0].0), dest_page(&doc, top[1].0)), (pages[0], pages[2]));
    // Agenten: dieselbe Datei zweimal ist beim Zusammenfügen erlaubt
    let abs = if cfg!(windows) { "C:\\daten\\a.pdf" } else { "/daten/a.pdf" };
    assert!(super::agent::plan(&serde_json::json!({"tool": "merge", "files": [abs, abs]}), None).is_ok());
}

#[test]
fn merge_notes_signatures_and_dropped_parts() {
    let s = make_pdf(&Spec { pages: &["S"], field: None, outline: false, signed: true });
    let mut other = load_pdf(&plain(&["P"]), None).unwrap().doc;
    // Tags und Seitenbeschriftungen kommen nicht mit
    let st = other.add_object(dictionary! { "Type" => "StructTreeRoot" });
    other.catalog_mut().unwrap().set("StructTreeRoot", st);
    other.catalog_mut().unwrap().set("PageLabels", dictionary! { "Nums" => vec![Object::Integer(0), Object::Dictionary(dictionary! { "S" => "r" })] });
    let other = save_pdf(&mut other, false).unwrap();
    let m = run_merge(&[("vertrag", s), ("anhang", other)], &MergeOpts::default()).unwrap();
    assert_eq!(m.notes.len(), 2, "{:?}", m.notes);
    let n0 = m.notes[0].to_lowercase();
    assert!(n0.contains("vertrag") && n0.contains("signatur"), "{:?}", m.notes);
    assert!(m.notes[1].contains("Tags") || m.notes[1].contains("tags"), "{:?}", m.notes);
    let doc = load_pdf(&m.bytes, None).unwrap().doc;
    let cat = doc.catalog().unwrap();
    assert!(cat.get(b"StructTreeRoot").is_err() && cat.get(b"PageLabels").is_err());
    // Signaturfeld bleibt (ohne SigFlags), Ergebnis lädt
    assert!(dict(&doc, cat.get(b"AcroForm").unwrap()).get(b"SigFlags").is_err());
}

#[test]
fn merge_agent_plan() {
    use super::agent::{self, plan};
    use serde_json::json;
    let abs = if cfg!(windows) { "C:\\daten\\a.pdf" } else { "/daten/a.pdf" };
    let abs2 = if cfg!(windows) { "C:\\daten\\b.pdf" } else { "/daten/b.pdf" };
    let txt = if cfg!(windows) { "C:\\daten\\b.txt" } else { "/daten/b.txt" };
    assert!(agent::TOOLS.contains(&"merge") && !agent::REFUSED.contains(&"merge"));
    let code = |v: serde_json::Value| plan(&v, None).unwrap_err().0;
    assert_eq!(code(json!({"tool": "merge", "files": [abs]})), "bad_args", "mindestens zwei");
    assert_eq!(code(json!({"tool": "merge", "files": [abs, txt]})), "bad_args", "nur PDFs");
    assert_eq!(code(json!({"tool": "merge", "files": [abs, abs2], "password": "x"})), "forbidden");
    assert_eq!(code(json!({"tool": "merge", "files": [abs, abs2], "bookmarks": "ja"})), "bad_args");
    let p = plan(&json!({"tool": "merge", "files": [abs2, abs], "bookmarks": false}), None).unwrap();
    assert_eq!(p.job.tool, Tool::Merge { opts: MergeOpts { bookmarks: false } });
    assert_eq!(p.job.inputs, vec![PathBuf::from(abs2), PathBuf::from(abs)], "Reihenfolge bleibt");
    assert!(p.job.tool.allowed_for_agent());
    assert!(!p.job.output.overwrite && p.job.output.dir.is_none() && p.job.password.is_none());
    assert!(p.job.output.suffix == "-merged" || p.job.output.suffix == "-zusammengefügt");
    let p = plan(&json!({"tool": "merge", "files": [abs, abs2]}), None).unwrap();
    assert_eq!(p.job.tool, Tool::Merge { opts: MergeOpts { bookmarks: true } });
    // Auftrag ohne Optionen im JSON (älterer Helfer/Absender): Lesezeichen an
    let o: MergeOpts = serde_json::from_str("{}").unwrap();
    assert!(o.bookmarks);
}
