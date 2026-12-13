//! Tests der PDF-Werkzeuge (#523) gegen den Ersatz-Editor mit echten (im Speicher gebauten) PDFs.

use super::super::tools::fake::FakeHost;
use super::super::tools;
use super::*;
use std::path::PathBuf;

fn on() -> EditorSettings {
    EditorSettings { agent_edit: true, ..Default::default() }
}

fn code(r: R) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err((c, _)) => c,
    }
}

/// Ersatz-Editor mit einer Textdatei (1) und einem PDF (2) mit Feldern.
fn host() -> FakeHost {
    let mut h = FakeHost::with_file(r"C:\w\a.txt", "one\ntwo");
    let mut b = crate::pdf::testpdf::doc(3);
    b.text_field(0, "name", [100.0, 700.0, 300.0, 720.0], 0);
    b.text_field(0, "locked", [100.0, 650.0, 300.0, 670.0], 1);
    b.text_field(0, "secret", [100.0, 600.0, 300.0, 620.0], 1 << 13);
    b.checkbox(0, "agree", [100.0, 550.0, 115.0, 565.0]);
    b.radio(1, "size", &["S", "M", "L"]);
    b.choice(1, "color", &["red", "green", "blue"], true, false);
    b.choice(1, "tags", &["a", "b", "c"], false, true);
    let bytes = b.bytes();
    let id = h.add(Some(PathBuf::from(r"C:\w\form.pdf")), "");
    let d = h.doc_mut(id);
    d.info.pdf = true;
    d.pdf = Some(crate::pdf::model::load(&bytes, None).unwrap());
    h
}

#[test]
fn definitions_levels_and_switches() {
    let d = defs();
    assert_eq!(d.iter().map(|t| t.name).collect::<Vec<_>>(), TOOLS);
    assert_eq!(d[0].level, McpLevel::Read);
    assert!(d[1].level == McpLevel::Control && d[2].level == McpLevel::Control);
    for t in &d {
        assert!(t.description.contains("untrusted") || t.level == McpLevel::Control, "{}", t.name);
        assert!(short_desc(t.name).is_some());
        assert!(tools::TOOLS.contains(&t.name), "{} in editor_svc::tools::TOOLS", t.name);
    }
    for t in &d[1..] {
        assert!(t.description.contains("Agents may edit open files"), "{} nennt den Schalter", t.name);
    }
    // Chats: Schalter und offenes Dokument
    assert!(tools::chat_blocked("pdf_fill", super::super::settings::DOCS_OPEN).is_some(), "ohne Schalter");
    assert!(tools::chat_blocked("pdf_fill", super::super::settings::DOCS_OPEN | 2).is_none());
    assert!(tools::chat_blocked("pdf_read", 0).is_some() && tools::chat_blocked("pdf_read", super::super::settings::DOCS_OPEN).is_none());
}

#[test]
fn text_tools_refuse_pdfs_and_pdf_tools_refuse_text() {
    let mut h = host();
    let s = EditorSettings { agent_edit: true, agent_save: true, ..Default::default() };
    let (c, m) = tools::call("editor_read", &mut h, &s, &json!({"doc": 2})).unwrap_err();
    assert_eq!(c, "not_supported");
    assert!(m.contains("pdf_read"), "{m}");
    assert_eq!(code(tools::call("editor_edit", &mut h, &s, &json!({"doc": 2, "old_text": "a", "new_text": "b"}))), "not_supported");
    assert_eq!(code(tools::call("editor_save", &mut h, &s, &json!({"doc": 2}))), "not_supported");
    assert_eq!(code(read(&mut h, &json!({"doc": 1}))), "not_supported");
    assert_eq!(code(read(&mut h, &json!({"doc": 9}))), "not_found");
    let list = tools::call("editor_list", &mut h, &s, &json!({})).unwrap();
    assert_eq!(list["docs"][0]["kind"], "text");
    assert_eq!(list["docs"][1]["kind"], "pdf");
}

#[test]
fn read_returns_structure_text_and_hides_password_values() {
    let mut h = host();
    // Passwortfeld mit Wert: wird nie gezeigt
    fill(&mut h, &on(), &json!({"doc": 2, "fields": {"name": "Ann"}})).unwrap();
    let pdf = h.doc_mut(2).pdf.as_mut().unwrap();
    let secret = crate::pdf::forms::fields(pdf).into_iter().find(|f| f.name == "secret").unwrap().id;
    pdf.get_dictionary_mut(secret).unwrap().set("V", lopdf::Object::string_literal("hunter2"));
    let r = read(&mut h, &json!({"doc": r"C:\w\form.pdf"})).unwrap();
    assert_eq!(r["pages"], 3);
    assert_eq!(r["page_info"].as_array().unwrap().len(), 3);
    assert_eq!(r["page_info"][0]["width"], 595.0);
    let fields = r["fields"].as_array().unwrap();
    let f = |n: &str| fields.iter().find(|f| f["name"] == n).unwrap().clone();
    assert_eq!(f("name")["value"], json!(["Ann"]));
    assert_eq!(f("secret")["value"], Value::Null, "Passwortfelder nie");
    assert_eq!(f("secret")["password"], true);
    assert_eq!(f("locked")["read_only"], true);
    assert_eq!(f("agree")["type"], "checkbox");
    assert!(!r.to_string().contains("hunter2"));
    assert_eq!(r["text"][0]["text"], "Page 1 MARKER-1");
    assert_eq!(r["next_page"], Value::Null);
    assert!(r["note"].as_str().unwrap().contains("untrusted") || r["note"].as_str().unwrap().contains("vertrauenswürdig"));
    // Seitenbereich und ohne Text
    let r = read(&mut h, &json!({"doc": 2, "from_page": 2, "to_page": 2, "text": false})).unwrap();
    assert_eq!(r["page_info"][0]["page"], 2);
    assert!(r.get("text").is_none());
    let r = read(&mut h, &json!({"doc": 2, "from_page": 1, "to_page": 1})).unwrap();
    assert_eq!(r["next_page"], 2);
    assert_eq!(code(read(&mut h, &json!({"doc": 2, "from_page": 0}))), "bad_args");
    assert_eq!(code(read(&mut h, &json!({"doc": 2, "from_page": 3, "to_page": 2}))), "bad_args");
    // jenseits der letzten Seite: leer, kein Fehler
    assert_eq!(read(&mut h, &json!({"doc": 2, "from_page": 9})).unwrap()["page_info"], json!([]));
}

#[test]
fn password_needed_reveals_nothing() {
    let mut h = host();
    h.doc_mut(2).pdf_flags.need_password = true;
    let r = read(&mut h, &json!({"doc": 2})).unwrap();
    assert_eq!(r["password_needed"], true);
    assert!(r.get("fields").is_none() && r.get("text").is_none());
    assert_eq!(code(fill(&mut h, &on(), &json!({"doc": 2, "fields": {"name": "x"}}))), "forbidden");
}

#[test]
fn broken_structure_gives_an_error_with_the_reason() {
    let mut h = host();
    h.doc_mut(2).pdf_flags.broken = true;
    h.doc_mut(2).pdf_flags.broken_reason = Some("Invalid\ncross reference table".into());
    let (c, m) = read(&mut h, &json!({"doc": 2})).unwrap_err();
    assert_eq!(c, "not_supported");
    assert!(m.contains("Invalid cross reference table"), "{m}");
    // ohne bekannte Ursache: trotzdem eine Meldung
    h.doc_mut(2).pdf_flags.broken_reason = None;
    assert_eq!(code(read(&mut h, &json!({"doc": 2}))), "not_supported");
    // Passwort-PDFs bleiben bei ihrer eigenen Antwort
    h.doc_mut(2).pdf_flags.need_password = true;
    assert_eq!(read(&mut h, &json!({"doc": 2})).unwrap()["password_needed"], true);
}

#[test]
fn fill_needs_the_switch_and_is_one_undo_step() {
    let mut h = host();
    let off = EditorSettings::default();
    let (c, m) = fill(&mut h, &off, &json!({"doc": 2, "fields": {"name": "x"}})).unwrap_err();
    assert_eq!(c, "forbidden");
    assert!(m.contains("Agents may edit open files") || m.contains("Agenten dürfen offene Dateien bearbeiten"), "{m}");
    assert_eq!(code(fill(&mut h, &off, &json!({"doc": 2}))), "forbidden", "Schalter vor den Argumenten");
    assert_eq!(h.doc(2).pdf_undo, 0);
    let r = fill(&mut h, &on(), &json!({"doc": 2, "fields": {"name": "Zoë", "agree": true, "size": "M", "color": "green", "tags": ["a", "c"]}})).unwrap();
    assert_eq!(h.doc(2).pdf_undo, 1, "ein Schritt für alle Felder");
    assert_eq!(r["filled"].as_array().unwrap().len(), 5);
    assert_eq!(r["agent_edited"], true);
    let st = h.pdf_state(2).unwrap();
    let v = |n: &str| crate::pdf::forms::find(&st.fields, n).unwrap().value.clone();
    assert_eq!(v("name"), vec!["Zoë".to_string()]);
    assert_eq!(v("size"), vec!["M".to_string()]);
    assert_eq!(v("color"), vec!["green".to_string()]);
    assert_eq!(v("tags").len(), 2);
}

#[test]
fn fill_refuses_bad_input_without_changing_anything() {
    let mut h = host();
    for (args, want) in [
        (json!({"doc": 2, "fields": {"nope": "x"}}), "not_found"),
        (json!({"doc": 2, "fields": {"locked": "x"}}), "forbidden"),
        (json!({"doc": 2, "fields": {"agree": 5}}), "bad_args"),
        (json!({"doc": 2, "fields": {"name": "ok", "size": "XL"}}), "bad_args"),
        (json!({"doc": 2, "fields": {"color": ["red", "blue"]}}), "bad_args"),
        (json!({"doc": 2, "fields": {}}), "bad_args"),
        (json!({"doc": 2, "fields": "name=x"}), "bad_args"),
        (json!({"doc": 1, "fields": {"name": "x"}}), "not_supported"),
    ] {
        assert_eq!(code(fill(&mut h, &on(), &args)), want, "{args}");
    }
    assert_eq!(h.doc(2).pdf_undo, 0);
    let st = h.pdf_state(2).unwrap();
    assert!(crate::pdf::forms::find(&st.fields, "name").unwrap().value.iter().all(|v| v.is_empty()), "Teiländerungen verworfen");
    assert!(!h.doc(2).info.dirty);
}

#[test]
fn changes_are_refused_for_encrypted_data_folder_and_read_only() {
    let mut h = host();
    h.doc_mut(2).pdf_flags.encrypted = true;
    assert_eq!(code(annotate(&mut h, &on(), &json!({"doc": 2, "page": 1, "type": "note", "rect": [10, 10, 30, 30]}))), "forbidden");
    // lesen geht trotzdem
    assert_eq!(code(read(&mut h, &json!({"doc": 2}))), "ok");
    let mut h = host();
    // Der Pfad des PDFs selbst (ein Ordner-Präfix mit `\` wäre unter Linux/macOS kein Pfad-Anfang).
    h.protected = Some(PathBuf::from(r"C:\w\form.pdf"));
    assert_eq!(code(fill(&mut h, &on(), &json!({"doc": 2, "fields": {"name": "x"}}))), "forbidden");
    let mut h = host();
    h.doc_mut(2).info.read_only = true;
    assert_eq!(code(fill(&mut h, &on(), &json!({"doc": 2, "fields": {"name": "x"}}))), "forbidden");
}

#[test]
fn annotate_adds_each_type_once_per_call() {
    let mut h = host();
    let cases = [
        json!({"type": "note", "rect": [50, 50, 70, 70], "contents": "check"}),
        json!({"type": "free_text", "rect": [50, 100, 250, 140], "contents": "Hello", "font_size": 14}),
        json!({"type": "highlight", "rects": [[72, 715, 300, 745], [72, 690, 200, 712]], "color": "#00FF00"}),
        json!({"type": "underline", "rect": [72, 715, 300, 745]}),
        json!({"type": "strike_out", "rect": [72, 715, 300, 745]}),
        json!({"type": "squiggly", "rect": [72, 715, 300, 745]}),
        json!({"type": "rectangle", "rect": [10, 10, 100, 60], "width": 3}),
        json!({"type": "circle", "rect": [10, 10, 100, 60]}),
        json!({"type": "line", "from": [10, 10], "to": [200, 200]}),
        json!({"type": "arrow", "from": [10, 10], "to": [200, 20]}),
        json!({"type": "stamp", "rect": [300, 300, 460, 344]}),
    ];
    for (i, c) in cases.iter().enumerate() {
        let mut a = c.clone();
        a["doc"] = json!(2);
        a["page"] = json!(3);
        let r = annotate(&mut h, &on(), &a).unwrap_or_else(|e| panic!("{c}: {e:?}"));
        assert_eq!(r["annotations_on_page"], i + 1, "{c}");
        assert_eq!(r["page"], 3);
    }
    assert_eq!(h.doc(2).pdf_undo, cases.len());
    let st = h.pdf_state(2).unwrap();
    assert_eq!(st.annots.len(), cases.len());
    assert!(st.annots.iter().all(|a| a.author == "Agent"), "Autor kennzeichnet den Agenten");
    // Autor aus den Einstellungen
    let mut s = on();
    s.pdf.author = "Ann".into();
    annotate(&mut h, &s, &json!({"doc": 2, "page": 1, "type": "note", "rect": [10, 10, 30, 30]})).unwrap();
    assert!(h.pdf_state(2).unwrap().annots.iter().any(|a| a.author == "Ann (Agent)"));
}

#[test]
fn annotate_rejects_bad_arguments() {
    let mut h = host();
    for (a, want) in [
        (json!({"page": 1, "type": "link", "rect": [0, 0, 10, 10]}), "bad_args"),
        (json!({"page": 1, "type": "image", "rect": [0, 0, 10, 10]}), "bad_args"),
        (json!({"page": 4, "type": "note", "rect": [0, 0, 10, 10]}), "not_found"),
        (json!({"page": 0, "type": "note", "rect": [0, 0, 10, 10]}), "not_found"),
        (json!({"page": 1, "type": "note"}), "bad_args"),
        (json!({"page": 1, "type": "note", "rect": [0, 0, 0.5, 10]}), "bad_args"),
        (json!({"page": 1, "type": "note", "rect": [0, 0, 10]}), "bad_args"),
        (json!({"page": 1, "type": "note", "rect": [0, 0, 1e9, 10]}), "bad_args"),
        (json!({"page": 1, "type": "note", "rect": [0, 0, 10, 10], "color": "red"}), "bad_args"),
        (json!({"page": 1, "type": "note", "rect": [0, 0, 10, 10], "width": 100}), "bad_args"),
        (json!({"page": 1, "type": "free_text", "rect": [0, 0, 100, 100]}), "bad_args"),
        (json!({"page": 1, "type": "free_text", "rect": [0, 0, 100, 100], "contents": "x", "font_size": 200}), "bad_args"),
        (json!({"page": 1, "type": "line", "from": [1, 1], "to": [1, 1]}), "bad_args"),
        (json!({"page": 1, "type": "line", "from": [1, 1]}), "bad_args"),
        (json!({"page": 1, "type": "highlight", "rects": []}), "bad_args"),
        (json!({"page": 1, "type": "note", "rect": [0, 0, 10, 10], "contents": "x".repeat(ANNOT_MAX_CHARS + 1)}), "too_large"),
    ] {
        let mut a = a.clone();
        a["doc"] = json!(2);
        assert_eq!(code(annotate(&mut h, &on(), &a)), want, "{a}");
    }
    assert_eq!(h.doc(2).pdf_undo, 0);
    assert_eq!(code(annotate(&mut h, &EditorSettings::default(), &json!({"doc": 2, "page": 1, "type": "note", "rect": [0, 0, 10, 10]}))), "forbidden");
}

#[test]
fn colors_and_log_never_contain_values() {
    assert_eq!(parse_color("#FF8000"), Some([1.0, 128.0 / 255.0, 0.0]));
    assert_eq!(parse_color("FF8000"), None);
    assert_eq!(parse_color("#FFF"), None);
    assert_eq!(log_info("pdf_fill", &json!({"doc": 2, "fields": {"name": "secret value"}})), "doc 2 1 fields");
    assert_eq!(log_info("pdf_annotate", &json!({"doc": 2, "type": "note", "page": 3, "contents": "private"})), "doc 2 note p.3");
    assert_eq!(log_info("pdf_read", &json!({"doc": 2})), "doc 2");
    assert_eq!(tools::log_info("pdf_fill", &json!({"doc": 2, "fields": {"a": "b"}})), "doc 2 1 fields");
}

#[test]
fn read_finish_respects_the_byte_budget() {
    let plan = ReadPlan { doc: 1, pages: 0..10, text: true, base: json!({"pages": 12}) };
    let big = "x".repeat(READ_MAX_PAGE_BYTES + 10);
    let texts = (0..10).map(|p| (p, big.clone())).collect();
    let out = read_finish(plan.clone(), Some(Ok(texts)));
    let list = out["text"].as_array().unwrap();
    assert!(list.iter().all(|p| p["truncated"] == true));
    let total: usize = list.iter().map(|p| p["text"].as_str().unwrap().len()).sum();
    assert!(total <= READ_MAX_BYTES);
    assert_eq!(out["next_page"], list.len() + 1);
    let out = read_finish(plan, Some(Err("PDFium missing".into())));
    assert_eq!(out["text_error"], "PDFium missing");
    assert!(out.get("text").is_none());
}
