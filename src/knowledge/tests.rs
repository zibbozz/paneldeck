//! Tests der Wissensdatenbank (ohne Netz, ohne Modelle): Kennungen, Einstellungen, Lesen, Aufteilen, Volltext, Vektoren,
//! Zusammenführen, Sichtbarkeit (privat, Projekte), MCP-JSON.

use super::api::{self, Allowed, Ctx};
use super::chunk::{self, Block};
use super::extract::{self, epub, html, Kind};
use super::registry::{self, BaseInfo, Registry};
use super::search::{self, Filter, Mode};
use super::settings::{EmbeddingCfg, KnowledgeSettings};
use super::store::{self, JobKind};
use super::worker::{self, BaseCfg, Config};
use crate::mcp::McpLevel;
use crate::state::Lang;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("paneldeck-kb-{tag}-{}-{}", std::process::id(), super::now_secs()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn ids_are_safe_file_names() {
    assert_eq!(registry::new_id("Mein Buch: Teil 1!", &[]), "mein-buch-teil-1");
    assert_eq!(registry::new_id("Über Größe", &[]), "uber-grose");
    assert_eq!(registry::new_id("../../etc", &[]), "etc");
    assert_eq!(registry::new_id("", &[]), "base");
    assert_eq!(registry::new_id("CON", &[]), "con-kb");
    assert_eq!(registry::new_id("x", &["x".into(), "x-2".into()]), "x-3");
    for bad in ["", "-a", "A", "a/b", "a\\b", "a.b", "..", &"a".repeat(49)] {
        assert!(!registry::valid_id(bad), "{bad}");
    }
    assert!(registry::valid_id("abc-12"));
}

#[test]
fn registry_is_tolerant_and_drops_bad_ids() {
    let d = temp_dir("reg");
    let dir = super::dir(&d);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(registry::FILE),
        "\u{feff}{\"version\":1,\"bases\":[{\"id\":\"ok\",\"name\":\"OK\",\"chunk_tokens\":99999,\"questions\":50},{\"id\":\"../evil\",\"name\":\"x\"},{\"id\":\"ok\",\"name\":\"dup\"},\"junk\"]}",
    )
    .unwrap();
    let r = Registry::load(&d);
    assert_eq!(r.bases.len(), 1);
    assert_eq!(r.bases[0].chunk_tokens, registry::CHUNK_TOKENS_RANGE.1);
    assert_eq!(r.bases[0].questions, registry::QUESTIONS_RANGE.1);
    let mut r = r;
    let id = r.add("Neue Bibliothek");
    assert_eq!(r.get(&id).unwrap().project, None, "neue Datenbanken gehören zu „Allgemein“");
    assert!(!r.get(&id).unwrap().private && !r.get(&id).unwrap().backup);
    r.save(&d).unwrap();
    assert_eq!(Registry::load(&d), r);
    // Sicherung: nur mit Schalter, Journale nie, bases.json immer.
    let rel = |s: &str| vec![super::DIR.to_string(), s.to_string()];
    assert!(registry::backup_excluded(&d, &rel(&format!("{id}.db"))));
    r.get_mut(&id).unwrap().backup = true;
    r.save(&d).unwrap();
    assert!(!registry::backup_excluded(&d, &rel(&format!("{id}.db"))));
    assert!(registry::backup_excluded(&d, &rel(&format!("{id}.db-journal"))));
    assert!(!registry::backup_excluded(&d, &rel(registry::FILE)));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn settings_are_lenient_and_off_by_default() {
    let s = KnowledgeSettings::default();
    assert!(!s.enabled, "eingreifende Funktion: Standard aus");
    assert!(s.is_default());
    let s: KnowledgeSettings = serde_json::from_value(json!({"enabled": true, "auto_chunks": 99, "embedding": {"server": "s1", "model": "bge-m3"}})).unwrap();
    assert!(s.enabled);
    assert_eq!(s.auto_chunks, 10);
    assert_eq!(s.embedding().map(|e| e.signature()), Some("s1|bge-m3".into()));
    let s: KnowledgeSettings = serde_json::from_value(json!({"enabled": "yes", "embedding": 5})).unwrap();
    assert!(!s.enabled && s.embedding.is_none());
    let e = EmbeddingCfg { server: "l".into(), model: String::new(), file: "C:\\Models\\bge-m3-Q8.gguf".into() };
    assert_eq!(e.signature(), "llamacpp|bge-m3-Q8.gguf");
    assert!(!e.display().contains("Models"), "keine Pfade in der Anzeige");
}

#[test]
fn chunks_follow_structure_with_overlap() {
    let para = "Der Satz hat einige Wörter und endet hier. ".repeat(40);
    let blocks = vec![
        Block { chapter: "Eins".into(), page: Some(1), text: format!("{para}\n\n{para}") },
        Block { chapter: "Eins".into(), page: Some(2), text: para.clone() },
        Block { chapter: "Zwei".into(), page: Some(3), text: "Kurz.".into() },
    ];
    let pieces = chunk::chunk(&blocks, 300, 15);
    assert!(pieces.len() >= 3);
    assert!(pieces.iter().all(|p| p.tokens <= 300 + 60), "{:?}", pieces.iter().map(|p| p.tokens).collect::<Vec<_>>());
    // Kapitel bleiben getrennt.
    assert_eq!(pieces.last().unwrap().chapter, "Zwei");
    assert_eq!(pieces.last().unwrap().text, "Kurz.");
    // Überlappung: der zweite Abschnitt beginnt mit dem Ende des ersten.
    let tail: String = pieces[0].text.split_whitespace().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" ");
    assert!(pieces[1].text.contains(&tail));
    // Seiten wandern mit.
    assert_eq!(pieces[0].page, Some(1));
    assert!(pieces.iter().any(|p| p.page_end == Some(2)));
    // Ohne Überlappung keine Wiederholung; Silbentrennung am Zeilenende wird zusammengezogen.
    assert_eq!(chunk::paragraphs("Wis-\nsen ist\nMacht.\n\nNeu"), vec!["Wissen ist Macht.", "Neu"]);
    let riesig = "x".repeat(20_000);
    let p = chunk::chunk(&[Block { text: riesig, ..Default::default() }], 200, 0);
    assert!(p.len() > 5 && p.iter().all(|p| p.tokens <= 260));
}

#[test]
fn text_and_markdown_keep_chapters() {
    let md = "# Das Buch\n\nEinleitung.\n\n## Kapitel A\n\nText A.\n\n```\n# kein Kapitel\n```\n\n## Kapitel B\nText B.";
    let ex = extract::text_blocks(md, true);
    assert_eq!(ex.title.as_deref(), Some("Das Buch"));
    let chapters: Vec<&str> = ex.blocks.iter().map(|b| b.chapter.as_str()).collect();
    assert_eq!(chapters, vec!["Das Buch", "Kapitel A", "Kapitel B"]);
    assert!(ex.blocks[1].text.contains("# kein Kapitel"));
    let txt = "Vorwort\n\nChapter 1\nIt was the best of times.\n\nKapitel 2\nDann.";
    let ex = extract::text_blocks(txt, false);
    assert_eq!(ex.blocks.iter().map(|b| b.chapter.as_str()).collect::<Vec<_>>(), vec!["", "Chapter 1", "Kapitel 2"]);
    assert_eq!(extract::decode_text(b"\xef\xbb\xbfGr\xc3\xbc\xc3\x9fe"), "Grüße");
    assert_eq!(extract::decode_text(b"Gr\xfc\xdfe"), "Grüße");
    assert_eq!(extract::decode_text(&[0xff, 0xfe, b'h', 0, b'i', 0]), "hi");
    assert_eq!(Kind::of(Path::new("a/B.PDF")), Some(Kind::Pdf));
    assert_eq!(Kind::of(Path::new("x.exe")), None);
    assert_eq!(extract::guess_lang(&"the cat and the dog is in the house with a hat ".repeat(5)).as_deref(), Some("en"));
    assert_eq!(extract::guess_lang(&"der Hund und die Katze ist nicht mit dem Haus ".repeat(5)).as_deref(), Some("de"));
}

#[test]
fn html_reader_ignores_scripts_and_finds_images() {
    let h = "<html><head><title>T</title><style>p{}</style></head><body><h1>Kap&nbsp;1</h1><p>Ein <b>fetter</b> Text &amp; mehr&#x21;</p><script>alert(1)</script><!-- <p>weg</p> --><img src=\"../img/a.png\" alt=\"Bild\"/><p>Zwei</p></body></html>";
    let parts = html::parse(h);
    assert_eq!(
        parts,
        vec![
            html::Part::Heading(1, "Kap 1".into()),
            html::Part::Para("Ein fetter Text & mehr!".into()),
            html::Part::Image("../img/a.png".into(), "Bild".into()),
            html::Part::Para("Zwei".into()),
        ]
    );
    assert_eq!(html::attr("item id='x' href=\"a b.xhtml\"", "href").as_deref(), Some("a b.xhtml"));
    assert_eq!(epub::resolve("OEBPS/text", "../img/a%20b.png#x").as_deref(), Some("OEBPS/img/a b.png"));
    assert_eq!(epub::resolve("OEBPS", "../../x"), None, "nie aus dem Archiv heraus");
    assert_eq!(epub::resolve("", "http://evil/x"), None);
    assert_eq!(epub::resolve("", "/abs"), None);
}

/// Kleines EPUB (unkomprimiertes ZIP) für den Test.
fn tiny_epub() -> Vec<u8> {
    let files: Vec<(&str, String)> = vec![
        ("mimetype", "application/epub+zip".into()),
        ("META-INF/container.xml", r#"<?xml version="1.0"?><container><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.into()),
        (
            "OEBPS/content.opf",
            r#"<package><metadata><dc:title>Test-Buch</dc:title><dc:language>de-DE</dc:language></metadata><manifest><item id="c1" href="text/c1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="text/c2.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c2"/><itemref idref="c1"/></spine></package>"#.into(),
        ),
        ("OEBPS/text/c1.xhtml", "<html><body><h2>Zweites</h2><p>Zebras grasen.</p></body></html>".into()),
        ("OEBPS/text/c2.xhtml", "<html><body><h2>Erstes</h2><p>Ameisen arbeiten.</p></body></html>".into()),
    ];
    zip_store(&files)
}

fn crc32(b: &[u8]) -> u32 {
    let mut c = !0u32;
    for &x in b {
        c ^= x as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 };
        }
    }
    !c
}

fn zip_store(files: &[(&str, String)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, body) in files {
        let off = out.len() as u32;
        let (n, b) = (name.as_bytes(), body.as_bytes());
        let crc = crc32(b);
        let local = |v: &mut Vec<u8>| {
            v.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            v.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            v.extend_from_slice(&crc.to_le_bytes());
            v.extend_from_slice(&(b.len() as u32).to_le_bytes());
            v.extend_from_slice(&(b.len() as u32).to_le_bytes());
            v.extend_from_slice(&(n.len() as u16).to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes());
        };
        local(&mut out);
        out.extend_from_slice(n);
        out.extend_from_slice(b);
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(b.len() as u32).to_le_bytes());
        central.extend_from_slice(&(b.len() as u32).to_le_bytes());
        central.extend_from_slice(&(n.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0; 12]);
        central.extend_from_slice(&off.to_le_bytes());
        central.extend_from_slice(n);
    }
    let cd_off = out.len() as u32;
    let cd_len = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_len.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn epub_follows_the_spine() {
    let ex = epub::extract(&tiny_epub()).unwrap();
    assert_eq!(ex.title.as_deref(), Some("Test-Buch"));
    assert_eq!(ex.lang.as_deref(), Some("de"));
    let v: Vec<(&str, &str)> = ex.blocks.iter().map(|b| (b.chapter.as_str(), b.text.as_str())).collect();
    assert_eq!(v, vec![("Erstes", "Ameisen arbeiten."), ("Zweites", "Zebras grasen.")]);
    assert!(epub::extract(b"not a zip").is_err());
}

#[test]
fn fts_queries_never_pass_syntax_through() {
    assert_eq!(search::fts_query("Wie funktioniert NEAR(a b)?").as_deref(), Some("\"wie\" OR \"funktioniert\" OR \"near\""));
    assert_eq!(search::fts_query("\"; DROP TABLE x; --").as_deref(), Some("\"drop\" OR \"table\""));
    assert_eq!(search::fts_query("a * -"), None);
    assert_eq!(search::fts_query("Seite 7").as_deref(), Some("\"seite\" OR \"7\""));
    assert_eq!(Mode::parse("FULLTEXT"), Some(Mode::Fulltext));
    assert_eq!(Mode::parse("x"), None);
    let r = search::rrf(&[vec![1, 2, 3], vec![3, 1]], 60.0);
    assert_eq!(r[0].0, 1);
    assert_eq!(r[1].0, 3);
}

fn base_cfg(id: &str) -> BaseCfg {
    BaseCfg { info: BaseInfo { id: id.into(), name: id.into(), summaries: false, keywords: false, questions: 0, ..Default::default() }, text: None, vision: None }
}

/// Datenbank mit zwei Dokumenten (eins privat) direkt über `store_extracted` (ohne Kindprozess, ohne Modelle).
fn build_base(data: &Path, id: &str) -> rusqlite::Connection {
    let c = store::open(&super::dir(data).join(format!("{id}.db"))).unwrap();
    let cfg = Config { enabled: true, ..Default::default() };
    let b = base_cfg(id);
    let d1 = store::add_doc(&c, "public", "md", "C:\\books\\public.md", 10, 1).unwrap();
    worker::store_extracted(&c, d1, &b.info, &cfg, extract::text_blocks("# Gärten\n\n## Kompost\n\nKompost braucht Luft, Feuchtigkeit und Geduld.\n\n## Beete\n\nHochbeete wärmen sich im Frühjahr schneller auf.", true)).unwrap();
    let d2 = store::add_doc(&c, "secret", "txt", "C:\\books\\secret.txt", 10, 1).unwrap();
    worker::store_extracted(&c, d2, &b.info, &cfg, extract::text_blocks("Geheimer Kompost mit Kaffeesatz.", false)).unwrap();
    store::set_doc_private(&c, d2, true).unwrap();
    c
}

fn ctx(data: &Path, bases: Vec<Allowed>) -> Ctx {
    Ctx { data: data.to_path_buf(), bases, embedding: None, lang: Lang::En, cancel: Arc::new(AtomicBool::new(false)) }
}

fn allowed(id: &str, private: bool) -> Allowed {
    Allowed { id: id.into(), name: id.into(), project: None, project_name: None, include_private: private }
}

#[test]
fn fulltext_search_hides_private_documents() {
    let d = temp_dir("fts");
    let c = build_base(&d, "garten");
    assert_eq!(store::docs(&c).unwrap().len(), 2);
    let hits = search::fulltext(&c, "Kompost", 10, Filter::default());
    assert_eq!(hits.len(), 1, "privates Dokument fehlt");
    let all = search::fulltext(&c, "kompost", 10, Filter { include_private: true, doc: None });
    assert_eq!(all.len(), 2);
    // Umlaute und Akzente: „fruhjahr“ findet „Frühjahr“ (remove_diacritics). („Gärten“ steht nur im Titel, der nicht im
    // Volltext liegt.)
    assert!(!search::fulltext(&c, "fruhjahr", 10, Filter::default()).is_empty());
    let (used, hits) = search::run(&c, "hochbeet frühjahr", None, Mode::Hybrid, 5, Filter::default());
    assert_eq!(used, Mode::Fulltext, "ohne Vektoren fällt Hybrid auf Volltext zurück");
    assert_eq!(hits[0].chunk.chapter, "Beete");
    assert_eq!(search::citation(&hits[0].doc_title, &hits[0].chunk, false), "[Gärten, Beete]");
    // Löschen eines Dokuments leert auch den Volltext.
    let d1 = store::docs(&c).unwrap().into_iter().find(|x| x.title == "Gärten").unwrap().id;
    store::remove_doc(&c, d1).unwrap();
    assert!(search::fulltext(&c, "hochbeete", 10, Filter::default()).is_empty());
    drop(c);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn vectors_are_normalised_and_searched_by_cosine() {
    let d = temp_dir("vec");
    let c = build_base(&d, "v");
    let ids: Vec<i64> = store::chunks_of(&c, 1).into_iter().map(|c| c.id).collect();
    assert!(ids.len() >= 2);
    store::set_vector(&c, ids[0], &[3.0, 0.0, 0.0]).unwrap();
    store::set_vector(&c, ids[1], &[0.0, 2.0, 0.0]).unwrap();
    let v = search::vector(&c, &[0.0, 1.0, 0.1], 5, Filter::default());
    assert_eq!(v[0].0, ids[1]);
    assert!((v[0].1 - 0.995).abs() < 0.01);
    // Falsche Länge zählt nicht.
    assert!(search::vector(&c, &[1.0, 0.0], 5, Filter::default()).is_empty());
    assert_eq!(store::from_blob(&store::to_blob(&[1.5, -2.0])), vec![1.5, -2.0]);
    let (used, hits) = search::run(&c, "Kompost", Some(&[1.0, 0.0, 0.0]), Mode::Hybrid, 5, Filter::default());
    assert_eq!(used, Mode::Hybrid);
    assert_eq!(hits[0].chunk.id, ids[0], "in beiden Listen vorn");
    drop(c);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn jobs_queue_resume_and_fail_after_three_tries() {
    let d = temp_dir("jobs");
    let c = build_base(&d, "j");
    assert!(store::next_job(&c, &JobKind::ALL).is_none(), "ohne Modelle und Extras keine Schritte");
    let n = store::queue_all_embeddings(&c).unwrap();
    assert_eq!(n, store::count_chunks(&c));
    let j = store::next_job(&c, &[JobKind::Embed]).unwrap();
    for _ in 0..3 {
        store::fail_job(&c, j.id, "down").unwrap();
    }
    assert_ne!(store::next_job(&c, &[JobKind::Embed]).map(|x| x.id), Some(j.id), "nach drei Fehlschlägen übersprungen");
    let (open, failed) = store::job_counts(&c);
    assert_eq!(failed, 1);
    assert_eq!(open.iter().find(|(k, _)| *k == JobKind::Embed).unwrap().1, n - 1);
    store::retry_failed(&c).unwrap();
    assert_eq!(store::job_counts(&c).1, 0);
    // Neu öffnen (Neustart): die Warteschlange ist noch da.
    drop(c);
    let c = store::open(&super::dir(&d).join("j.db")).unwrap();
    assert_eq!(store::job_counts(&c).0.iter().map(|(_, n)| n).sum::<i64>(), n);
    assert_eq!(worker::rebuild_estimate(400, 0.25), 100);
    drop(c);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn visibility_respects_private_bases_and_project_access() {
    let bases = vec![
        BaseInfo { id: "gen".into(), name: "General".into(), ..Default::default() },
        BaseInfo { id: "priv".into(), name: "Private".into(), private: true, ..Default::default() },
        BaseInfo { id: "p1".into(), name: "Locked project".into(), project: Some(1), ..Default::default() },
        BaseInfo { id: "p2".into(), name: "Open project".into(), project: Some(2), ..Default::default() },
    ];
    let level = |p: Option<u64>| match p {
        None => McpLevel::Read,
        Some(1) => McpLevel::Off,
        Some(_) => McpLevel::Control,
    };
    let names = |_: u64| Some("P".to_string());
    let ids = |v: Vec<Allowed>| v.into_iter().map(|a| (a.id, a.include_private)).collect::<Vec<_>>();
    assert_eq!(ids(api::visible(&bases, &level, &names, None)), vec![("gen".to_string(), false), ("p2".to_string(), false)]);
    // Im eigenen Chat gewählt: auch privat – private Dokumente nur ohne Agenten in der Runde.
    assert_eq!(ids(api::visible(&bases, &level, &names, Some(("priv", true)))), vec![("gen".to_string(), false), ("priv".to_string(), true), ("p2".to_string(), false)]);
    assert_eq!(ids(api::visible(&bases, &level, &names, Some(("priv", false))))[1], ("priv".to_string(), false));
    // Alles aus: nichts sichtbar.
    assert!(api::visible(&bases, &|_| McpLevel::Off, &names, None).is_empty());
}

#[test]
fn mcp_tools_answer_with_untrusted_data_and_hide_what_is_not_visible() {
    let d = temp_dir("mcp");
    drop(build_base(&d, "garten"));
    drop(build_base(&d, "hidden"));
    let cx = ctx(&d, vec![allowed("garten", false)]);
    let list = api::run_tool(&cx, "list_knowledge_bases", &json!({})).unwrap();
    assert_eq!(list["bases"].as_array().unwrap().len(), 1);
    assert_eq!(list["bases"][0]["documents"].as_array().unwrap().len(), 1, "privates Dokument fehlt");
    assert!(list["note"].as_str().unwrap().contains("untrusted"));
    let r = api::run_tool(&cx, "search_knowledge", &json!({"query": "Kompost Geduld"})).unwrap();
    assert_eq!(r["mode_used"], "fulltext");
    let res = r["results"].as_array().unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res[0]["base"], "garten");
    assert_eq!(res[0]["citation"], "[Gärten, Kompost]");
    assert!(r["note"].as_str().unwrap().contains("untrusted"));
    let chunk = res[0]["chunk"].as_i64().unwrap();
    let rd = api::run_tool(&cx, "read_knowledge", &json!({"base": "garten", "chunk": chunk, "neighbours": 2})).unwrap();
    assert_eq!(rd["chunk"]["id"], chunk);
    assert!(rd["after"].as_array().unwrap().len() >= 1);
    assert!(rd["chapter_summary"].is_null());
    // Nicht sichtbare Datenbank, privates Dokument: `not_found` (kein Hinweis auf ihr Dasein).
    assert_eq!(api::run_tool(&cx, "search_knowledge", &json!({"query": "x", "base": "hidden"})).unwrap_err().0, "not_found");
    let c = store::open_read(&super::dir(&d).join("garten.db")).unwrap();
    let secret = store::docs(&c).unwrap().into_iter().find(|x| x.private).unwrap();
    let sc = store::chunks_of(&c, secret.id)[0].id;
    assert_eq!(api::run_tool(&cx, "read_knowledge", &json!({"base": "garten", "chunk": sc})).unwrap_err().0, "not_found");
    let own = ctx(&d, vec![allowed("garten", true)]);
    assert!(api::run_tool(&own, "read_knowledge", &json!({"base": "garten", "chunk": sc})).is_ok(), "im eigenen Chat nutzbar");
    // Vektoren gefordert, keine da.
    assert_eq!(api::run_tool(&cx, "search_knowledge", &json!({"query": "x", "mode": "vector"})).unwrap_err().0, super::agent::NO_VECTORS_CODE);
    assert_eq!(api::run_tool(&cx, "search_knowledge", &json!({"query": " "})).unwrap_err().0, "bad_args");
    assert_eq!(api::run_tool(&cx, "search_knowledge", &json!({"query": "x", "mode": "magic"})).unwrap_err().0, "bad_args");
    // Automatische Auszüge im Chat: gekennzeichnet, mit Quellen.
    let (text, sources) = api::auto_context(&own, "garten", "Hochbeete Frühjahr", 5).unwrap().unwrap();
    assert!(text.contains("untrusted") && text.contains("[Gärten, Beete]"));
    assert_eq!(sources[0].citation, "[Gärten, Beete]");
    drop(c);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn mcp_tool_definitions_are_read_only_and_classified() {
    let defs = super::agent::defs();
    assert_eq!(defs.iter().map(|d| d.name).collect::<Vec<_>>(), super::agent::TOOLS.to_vec());
    assert!(defs.iter().all(|d| d.level == McpLevel::Read));
    for t in super::agent::TOOLS {
        assert!(crate::mcp::tools().iter().any(|d| d.name == *t), "{t} fehlt in tools()");
        assert_eq!(crate::access::tool_scope(t, &json!({})), crate::access::ToolScope::Own, "{t}");
        assert!(crate::mcp::sysprompt::short_desc(t).is_some(), "{t}: short_desc");
    }
    assert!(!crate::mcp::tools().iter().any(|d| d.name.contains("import_knowledge")), "kein Import über MCP");
}

#[test]
fn import_stores_text_and_queues_slow_steps() {
    let d = temp_dir("imp");
    let src = d.join("buch.md");
    std::fs::write(&src, "# Buch\n\n## Teil\n\nInhalt mit genug Worten für einen Abschnitt.").unwrap();
    let c = store::open(&super::dir(&d).join("b.db")).unwrap();
    let mut b = base_cfg("b");
    b.info.questions = 3;
    let cfg = Config { enabled: true, ..Default::default() };
    let doc = worker::import_one(&c, &b, &cfg, &src, Lang::De).unwrap();
    let dd = store::doc(&c, doc).unwrap();
    assert_eq!(dd.title, "Buch");
    assert_eq!(dd.status, "ready");
    assert!(dd.chunks >= 1);
    assert!(!dd.path.is_empty() && !dd.path.starts_with("\\\\?\\"), "Pfad ohne \\\\?\\-Vorsilbe: {}", dd.path);
    // Volltext sofort, Extras in der Warteschlange.
    assert!(!search::fulltext(&c, "Inhalt", 5, Filter::default()).is_empty());
    assert!(store::job_counts(&c).0.iter().any(|(k, n)| *k == JobKind::Extras && *n >= 1));
    // Unverändert noch einmal: abgelehnt; nicht unterstützte Art: abgelehnt.
    assert!(worker::import_one(&c, &b, &cfg, &src, Lang::De).is_err());
    let exe = d.join("x.exe");
    std::fs::write(&exe, "MZ").unwrap();
    assert!(worker::import_one(&c, &b, &cfg, &exe, Lang::De).is_err());
    // Ein Bild ohne Bildmodell wird als Schritt vorgemerkt (und später übersprungen und gezählt).
    let png = d.join("bild.png");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n0000").unwrap();
    worker::import_one(&c, &b, &cfg, &png, Lang::De).unwrap();
    assert!(store::job_counts(&c).0.iter().any(|(k, n)| *k == JobKind::Vision && *n == 1));
    drop(c);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn extras_answers_are_parsed_and_cleaned() {
    let a = "<think>hm</think>\nKeywords: Kompost, Luft,  Geduld\nQ: Was braucht Kompost?\n- Q: Warum Geduld?\nQ: Dritte?\nQ: Vierte?";
    let s = super::models::parse_extras(&super::models::strip_thinking(a), 3);
    assert_eq!(s, "Kompost, Luft, Geduld\nWas braucht Kompost?\nWarum Geduld?\nDritte?");
    assert_eq!(super::models::parse_extras("Q: a\u{202e}b", 1), "ab", "Richtungszeichen fallen weg");
    assert!(super::models::extras_prompt("x", 3, true, "German").contains("exactly 3 questions"));
}

#[test]
fn pdf_child_output_is_parsed_defensively() {
    let lines = [
        json!({"t": "meta", "title": "T\u{0007}itel", "pages": 2}),
        json!({"t": "page", "n": 1, "chapter": "Eins", "text": "Hallo Welt"}),
        json!({"t": "page", "n": 2, "chapter": "Eins", "text": "  "}),
        json!({"t": "img", "page": 2, "chapter": "Eins", "whole": true, "mime": "image/png", "data": crate::mcp::base64(b"\x89PNG\r\n\x1a\nxxxx")}),
        json!({"t": "img", "page": 2, "data": "!!!"}),
        json!({"t": "dropped", "n": 2}),
        json!({"t": "done"}),
    ];
    let s = lines.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\nkein json\n";
    let ex = extract::pdf::read_stream(std::io::Cursor::new(s)).unwrap();
    assert_eq!(ex.title.as_deref(), Some("Titel"));
    assert_eq!(ex.pages, Some(2));
    assert_eq!(ex.blocks.len(), 1);
    assert_eq!(ex.blocks[0].page, Some(1));
    assert_eq!(ex.images.len(), 1);
    assert!(ex.images[0].whole_page);
    assert_eq!(ex.images_dropped, 3);
    let err = extract::pdf::read_stream(std::io::Cursor::new(json!({"t": "error", "message": "PDF: broken"}).to_string())).unwrap_err();
    assert!(err.contains("broken"));
    assert!(extract::pdf::read_stream(std::io::Cursor::new("")).is_err());
}

/// #527: Zahlen für Agenten ohne private Dokumente – `list_knowledge_bases` und `knowledge.base.get` (kein Orakel), auch
/// die Schritte der Warteschlange (`pending`/`failed`).
#[test]
fn visible_counts_leave_out_private_documents() {
    let d = temp_dir("counts");
    let c = build_base(&d, "zahlen");
    let all = store::count_chunks(&c);
    let public = store::count_chunks_visible(&c, false);
    assert!(public > 0 && public < all, "{public} von {all}");
    assert_eq!(store::count_chunks_visible(&c, true), all);
    let docs = store::docs(&c).unwrap();
    let secret = docs.iter().find(|x| x.private).unwrap().id;
    let secret_chunk: i64 = c.query_row("SELECT id FROM chunks WHERE doc = ?1 LIMIT 1", [secret], |r| r.get(0)).unwrap();
    store::set_vector(&c, secret_chunk, &[1.0, 0.0]).unwrap();
    assert_eq!((store::count_vectors(&c), store::count_vectors_visible(&c, false), store::count_vectors_visible(&c, true)), (1, 0, 1));
    // Schritte der Warteschlange (Abschluss-Durchgang): offene und gescheiterte Schritte privater Dokumente zählen nicht.
    let open_doc = docs.iter().find(|x| !x.private).unwrap().id;
    c.execute("DELETE FROM jobs", []).unwrap();
    store::add_job(&c, JobKind::Embed, open_doc, None, None).unwrap();
    store::add_job(&c, JobKind::Embed, secret, None, None).unwrap();
    store::add_job(&c, JobKind::Extras, secret, None, None).unwrap();
    let secret_job: i64 = c.query_row("SELECT id FROM jobs WHERE doc = ?1 AND kind = 'extras'", [secret], |r| r.get(0)).unwrap();
    for _ in 0..3 {
        store::fail_job(&c, secret_job, "x").unwrap();
    }
    assert_eq!(store::job_counts(&c).1, 1, "ein gescheiterter Schritt (privat)");
    assert_eq!(store::job_counts_visible(&c, false), (1, 0));
    assert_eq!(store::job_counts_visible(&c, true), (2, 1));
    let v = api::list(&ctx(&d, vec![allowed("zahlen", false)]));
    assert_eq!(v["bases"][0]["chunks"], serde_json::json!(public));
    assert_eq!(v["bases"][0]["pending"], serde_json::json!(1), "nur der Schritt des sichtbaren Dokuments");
    drop(c);
    let _ = std::fs::remove_dir_all(&d);
}
