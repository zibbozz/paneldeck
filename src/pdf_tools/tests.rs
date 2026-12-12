//! Tests der PDF-Werkzeuge (ohne PDFium: Rendern läuft über eine Attrappe, OCR über eine Attrappen-Engine).

use super::compare;
use super::compress::{self, Level};
use super::convert::images_pdf::{self, ImagePage, ImagesOpts};
use super::convert::pdf_images;
use super::convert::pdf_text::{self, PdfTextOpts};
use super::convert::text_pdf::{self, TextOpts};
use super::convert::PageSize;
use super::job::{self, Event, Job, Step, Tool};
use super::markdown::{self, Block};
use super::ocr::{self, OcrEngine, OcrLine, OcrOpts, Word};
use super::protect::{self, ProtectOpts, Rights};
use super::render::PageRenderer;
use super::*;
use lopdf::{dictionary, Document, Object, Stream};
use std::path::PathBuf;

fn tmp(name: &str) -> PathBuf {
    let mut b = [0u8; 6];
    getrandom::fill(&mut b).unwrap();
    let d = std::env::temp_dir().join(format!("pd-pdftools-{name}-{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn png(w: u32, h: u32, alpha: bool) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x * 255 / w.max(1)) as u8, (y * 255 / h.max(1)) as u8, 128, if alpha && x < w / 2 { 100 } else { 255 }]));
    let mut c = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img).write_to(&mut c, image::ImageFormat::Png).unwrap();
    c.into_inner()
}

fn jpeg(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 60]));
    let mut c = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut c, 90).encode_image(&img).unwrap();
    c.into_inner()
}

/// Einfaches PDF mit Text in Standardschrift (eine Seite je Eintrag).
fn simple_pdf(pages: &[&str], title: &str) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let res = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font } });
    let mut kids = Vec::new();
    for t in pages {
        let mut content = String::new();
        for (i, line) in t.lines().enumerate() {
            content.push_str(&format!("BT /F1 12 Tf 72 {} Td ({}) Tj ET\n", 720 - i as i32 * 16, line));
        }
        let cid = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let p = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()], "Contents" => cid, "Resources" => res });
        kids.push(Object::Reference(p));
    }
    let n = kids.len() as i64;
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => n }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat);
    let info = doc.add_object(dictionary! { "Title" => Object::string_literal(title) });
    doc.trailer.set("Info", info);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn text_of(bytes: &[u8]) -> String {
    let l = load_pdf(bytes, None).unwrap();
    pdf_text::to_text(&l.doc, &PdfTextOpts { pages: String::new(), page_breaks: false }).unwrap()
}

// ------------------------------------------------------------ Grundlagen

#[test]
fn output_path_never_picks_the_source_or_an_existing_file() {
    let d = tmp("out");
    let src = d.join("a.pdf");
    std::fs::write(&src, b"x").unwrap();
    let o = OutputOpts::default();
    // gleiche Endung, kein Anhang → nicht die Quelle
    let p = output_path(&src, "", "pdf", &o).unwrap();
    assert_eq!(p, d.join("a (2).pdf"));
    let o = OutputOpts { suffix: "-klein".into(), ..Default::default() };
    assert_eq!(output_path(&src, "", "pdf", &o).unwrap(), d.join("a-klein.pdf"));
    std::fs::write(d.join("a-klein.pdf"), b"y").unwrap();
    assert_eq!(output_path(&src, "", "pdf", &o).unwrap(), d.join("a-klein (2).pdf"));
    // Überschreiben nur mit Haken
    let o = OutputOpts { overwrite: true, ..Default::default() };
    assert_eq!(output_path(&src, "", "pdf", &o).unwrap(), src);
    // Zielordner, Anhang ohne Pfadtrenner
    let o = OutputOpts { dir: Some(d.join("sub")), suffix: "/../x".into(), overwrite: false };
    assert_eq!(output_path(&src, "-p1", "png", &o).unwrap(), d.join("sub").join("a.x-p1.png"));
    assert!(write_atomic(&src, b"z", false).is_err(), "no overwrite without flag");
    write_atomic(&d.join("sub").join("n.txt"), b"ok", false).unwrap();
    assert_eq!(std::fs::read(d.join("sub").join("n.txt")).unwrap(), b"ok");
    let _ = std::fs::remove_dir_all(d);
}

/// Security-Review 3.11.0 N3: die Temp-Datei hat keinen vorhersagbaren Namen und wird nie durch einen vorbereiteten
/// (harten) Link hindurch beschrieben; ohne Überschreiben ersetzt das Umbenennen nie ein Ziel, das inzwischen entstand.
#[test]
fn write_atomic_never_writes_through_a_planted_temp_name_and_never_replaces() {
    let d = tmp("atomic-sec");
    let victim = d.join("victim.txt");
    std::fs::write(&victim, b"geheim").unwrap();
    // Früher: `.{name}.{pid}.tmp` mit `File::create` – ein harter Link unter diesem Namen kürzte und überschrieb das Opfer.
    let planted = d.join(format!(".out.pdf.{}.tmp", std::process::id()));
    std::fs::hard_link(&victim, &planted).unwrap();
    write_atomic(&d.join("out.pdf"), b"neu", false).unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"geheim", "Opfer unverändert");
    assert_eq!(std::fs::read(d.join("out.pdf")).unwrap(), b"neu");
    // Keine Temp-Reste außer dem vorbereiteten Link.
    let left: Vec<String> = std::fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".tmp")).collect();
    assert_eq!(left.len(), 1, "{left:?}");
    // Umbenennen ohne Ersetzen: ein vorhandenes Ziel bleibt, die Quelle auch.
    let (a, b) = (d.join("a.tmp2"), d.join("b.pdf"));
    std::fs::write(&a, b"a").unwrap();
    std::fs::write(&b, b"b").unwrap();
    let e = rename_noreplace(&a, &b).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists, "{e}");
    assert_eq!(std::fs::read(&b).unwrap(), b"b");
    assert!(a.exists());
    rename_noreplace(&a, &d.join("c.pdf")).unwrap();
    assert!(!a.exists() && std::fs::read(d.join("c.pdf")).unwrap() == b"a");
    // Mit Überschreiben (nur mit Haken in der Oberfläche) wird ersetzt.
    write_atomic(&b, b"x", true).unwrap();
    assert_eq!(std::fs::read(&b).unwrap(), b"x");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn page_ranges() {
    assert_eq!(parse_pages("", 3).unwrap(), vec![1, 2, 3]);
    assert_eq!(parse_pages("2-, 1", 4).unwrap(), vec![2, 3, 4, 1]);
    assert_eq!(parse_pages("1-2,2,5-9", 6).unwrap(), vec![1, 2, 5, 6]);
    assert!(parse_pages("0", 3).is_err());
    assert!(parse_pages("3-1", 3).is_err());
    assert!(parse_pages("x", 3).is_err());
    assert!(parse_pages("7-9", 3).is_err());
}

#[test]
fn password_is_never_shown() {
    let p = Password::new("geheim123");
    assert_eq!(format!("{p:?}"), "***");
    let job = Job { tool: Tool::Unlock, inputs: vec![], output: OutputOpts::default(), password: Some(p.clone()), lang: "de".into(), pdfium: None };
    assert!(!format!("{job:?}").contains("geheim123"));
    // über stdin an den Helfer: dort steht es (nur dort)
    let json = serde_json::to_string(&job).unwrap();
    let back: Job = serde_json::from_str(&json).unwrap();
    assert_eq!(back.password.unwrap().as_str(), "geheim123");
    let mut s = String::from("abc");
    wipe(&mut s);
    assert!(s.is_empty());
}

#[test]
fn not_a_pdf_and_page_limit() {
    assert!(load_pdf(b"hello", None).is_err());
    let pdf = simple_pdf(&["a"], "t");
    let l = load_pdf(&pdf, None).unwrap();
    assert_eq!(l.protection, Protection::None);
}

// ------------------------------------------------------------ Markdown / Text → PDF

#[test]
fn markdown_blocks_and_inline() {
    let src = "# Titel\n\nEin **fetter** und *kursiver* Text mit `code` und [Link](https://example.org).\n\n- eins\n  - zwei\n- [x] erledigt\n1. erstens\n\n```rust\nfn main() {}\n```\n\n> Zitat\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n---\nUnter\n===\n";
    let b = markdown::parse(src);
    assert!(matches!(&b[0], Block::Heading { level: 1, .. }));
    let Block::Para(sp) = &b[1] else { panic!("{:?}", b[1]) };
    assert!(sp.iter().any(|s| s.text == "fetter" && s.style.bold));
    assert!(sp.iter().any(|s| s.text == "kursiver" && s.style.italic));
    assert!(sp.iter().any(|s| s.text == "code" && s.style.code));
    assert!(sp.iter().any(|s| s.text == "Link" && s.style.link.as_deref() == Some("https://example.org")));
    assert!(b.iter().any(|x| matches!(x, Block::Item { depth: 1, .. })));
    assert!(b.iter().any(|x| matches!(x, Block::Item { marker, .. } if marker == "☑")));
    assert!(b.iter().any(|x| matches!(x, Block::Item { marker, .. } if marker == "1.")));
    assert!(b.iter().any(|x| matches!(x, Block::Code(l) if l == &vec!["fn main() {}".to_string()])));
    assert!(b.iter().any(|x| matches!(x, Block::Quote(_))));
    assert!(b.iter().any(|x| matches!(x, Block::Table(r) if r.len() == 2 && r[0].len() == 2)));
    assert!(b.iter().any(|x| matches!(x, Block::Rule)));
    assert!(matches!(b.last(), Some(Block::Heading { level: 1, .. })));
    // snake_case bleibt, offene Sterne bleiben Text, gefährliche Links werden nicht anklickbar
    let s = markdown::inline("a_b_c 2 * 3 [x](javascript:alert(1))");
    assert_eq!(markdown::spans_text(&s), "a_b_c 2 * 3 x");
    assert!(s.iter().all(|x| x.style.link.is_none() && !x.style.italic));
}

#[test]
fn markdown_to_pdf_has_searchable_text_and_links() {
    let src = "# Überschrift Äpfel\n\nAbsatz mit **fett** und einem [Link](https://example.org).\n\n- Punkt eins\n- Punkt zwei\n\n```\ncode zeile\n```\n\n| Name | Wert |\n|---|---|\n| a | 1 |\n";
    let r = text_pdf::text_to_pdf(src, true, &TextOpts::default()).unwrap();
    assert_eq!(r.pages, 1);
    let l = load_pdf(&r.bytes, None).unwrap();
    // Schrift eingebettet (Teilmenge) mit ToUnicode
    let fonts: Vec<_> = l.doc.objects.values().filter_map(|o| o.as_dict().ok()).filter(|d| d.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Type0")).collect();
    assert!(!fonts.is_empty());
    assert!(fonts.iter().all(|d| d.has(b"ToUnicode")));
    let text = text_of(&r.bytes);
    for w in ["Überschrift", "Äpfel", "Absatz", "fett", "Link", "Punkt", "code", "zeile", "Name", "Wert"] {
        assert!(text.contains(w), "missing {w} in {text:?}");
    }
    let annots = l.doc.objects.values().filter_map(|o| o.as_dict().ok()).filter(|d| d.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Link")).count();
    assert_eq!(annots, 1);
    // Titel aus der ersten Überschrift
    assert!(r.bytes.windows(2).any(|w| w == b"\xfe\xff") || r.bytes.windows(5).any(|w| w == b"Title"));
}

#[test]
fn long_text_breaks_pages_and_numbers_them() {
    let src: String = (0..400).map(|i| format!("Zeile {i} mit etwas Text, der umbrochen werden kann, wenn er lang genug ist.\n")).collect();
    let o = TextOpts { page: PageSize::A5, page_numbers: true, ..Default::default() };
    let r = text_pdf::text_to_pdf(&src, false, &o).unwrap();
    assert!(r.pages > 5, "{}", r.pages);
    let text = text_of(&r.bytes);
    assert!(text.contains("Zeile 399"));
    assert!(text.contains(&format!("1 / {}", r.pages)));
    // sehr langes Wort wird geteilt, nicht abgeschnitten
    let long = "x".repeat(3000);
    let r = text_pdf::text_to_pdf(&long, true, &TextOpts::default()).unwrap();
    let t: String = text_of(&r.bytes).chars().filter(|c| *c == 'x').collect();
    assert_eq!(t.len(), 3000);
}

#[test]
fn missing_glyphs_are_reported() {
    let r = text_pdf::text_to_pdf("中文", false, &TextOpts::default()).unwrap();
    assert!(r.notes.iter().any(|n| n.contains('2')), "{:?}", r.notes);
}

// ------------------------------------------------------------ Bilder ↔ PDF

#[test]
fn images_to_pdf_page_sizes_and_jpeg_passthrough() {
    let j = jpeg(300, 150);
    let p = png(200, 400, true);
    let imgs = vec![("a.jpg".to_string(), j.clone()), ("b.png".to_string(), p)];
    let (pdf, _) = images_pdf::images_to_pdf(&imgs, &ImagesOpts::default()).unwrap();
    let doc = Document::load_mem(&pdf).unwrap();
    let pages = doc.get_pages();
    assert_eq!(pages.len(), 2);
    let mb = |i: u32| -> Vec<f32> { doc.get_dictionary(pages[&i]).unwrap().get(b"MediaBox").unwrap().as_array().unwrap().iter().map(|o| o.as_float().unwrap()).collect() };
    // 96 dpi Standard: 300 px → 225 pt
    assert!((mb(1)[2] - 225.0).abs() < 0.5, "{:?}", mb(1));
    assert!((mb(2)[3] - 300.0).abs() < 0.5, "{:?}", mb(2));
    // JPEG unverändert eingebettet, PNG mit Alphakanal als SMask
    assert!(doc.objects.values().filter_map(|o| o.as_stream().ok()).any(|s| s.content == j));
    assert!(doc.objects.values().filter_map(|o| o.as_stream().ok()).any(|s| s.dict.has(b"SMask")));
    // Papierformat A4, automatisch quer für das breite Bild
    let o = ImagesOpts { page: ImagePage::Paper(PageSize::A4), ..Default::default() };
    let (pdf, _) = images_pdf::images_to_pdf(&imgs[..1], &o).unwrap();
    let doc = Document::load_mem(&pdf).unwrap();
    let pid = doc.get_pages()[&1];
    let mb: Vec<f32> = doc.get_dictionary(pid).unwrap().get(b"MediaBox").unwrap().as_array().unwrap().iter().map(|o| o.as_float().unwrap()).collect();
    assert!(mb[2] > mb[3], "landscape {mb:?}");
    // kaputte Datei → Fehler mit Dateiname
    let e = images_pdf::images_to_pdf(&[("x.png".into(), b"\x89PNG broken".to_vec())], &ImagesOpts::default()).unwrap_err();
    assert!(e.0.contains("x.png"));
}

#[test]
fn image_dpi_from_png_and_jpeg() {
    // PNG mit pHYs 300 dpi (11811 px/m)
    let mut p = png(10, 10, false);
    let mut chunk = Vec::new();
    chunk.extend_from_slice(&9u32.to_be_bytes());
    let mut body = b"pHYs".to_vec();
    body.extend_from_slice(&11811u32.to_be_bytes());
    body.extend_from_slice(&11811u32.to_be_bytes());
    body.push(1);
    chunk.extend_from_slice(&body);
    chunk.extend_from_slice(&[0, 0, 0, 0]);
    p.splice(33..33, chunk);
    let (x, _) = images_pdf::png_dpi(&p).unwrap();
    assert!((x - 300.0).abs() < 0.5);
    let info = images_pdf::jpeg_info(&jpeg(40, 20)).unwrap();
    assert_eq!((info.w, info.h, info.components, info.bits), (40, 20, 3, 8));
}

#[test]
fn orientation_matrices_match_image_crate() {
    use image::metadata::Orientation as O;
    let (w, h) = (2u32, 3u32);
    let src = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x * 10 + y) as u8, 0, 0, 255]));
    for o in [O::NoTransforms, O::Rotate90, O::Rotate180, O::Rotate270, O::FlipHorizontal, O::FlipVertical, O::Rotate90FlipH, O::Rotate270FlipH] {
        let mut d = image::DynamicImage::ImageRgba8(src.clone());
        d.apply_orientation(o);
        let d = d.to_rgba8();
        let m = images_pdf::orientation_matrix(o);
        for y in 0..h {
            for x in 0..w {
                let (u, v) = ((x as f32 + 0.5) / w as f32, 1.0 - (y as f32 + 0.5) / h as f32);
                let (u2, v2) = (m[0] as f32 * u + m[2] as f32 * v + m[4] as f32, m[1] as f32 * u + m[3] as f32 * v + m[5] as f32);
                let (dx, dy) = ((u2 * d.width() as f32) as u32, ((1.0 - v2) * d.height() as f32) as u32);
                assert_eq!(d.get_pixel(dx, dy).0[0], src.get_pixel(x, y).0[0], "{o:?} at {x},{y}");
            }
        }
    }
}

#[test]
fn extract_images_returns_jpeg_unchanged_and_png() {
    let j = jpeg(64, 64);
    let imgs = vec![("a.jpg".to_string(), j.clone()), ("b.png".to_string(), png(32, 16, false))];
    let (pdf, _) = images_pdf::images_to_pdf(&imgs, &ImagesOpts::default()).unwrap();
    let l = load_pdf(&pdf, None).unwrap();
    let (out, skipped) = pdf_images::extract_images(&l.doc, "").unwrap();
    assert_eq!(skipped, 0);
    assert_eq!(out.len(), 2);
    assert_eq!((out[0].ext, out[0].page), ("jpg", 1));
    assert_eq!(out[0].bytes, j);
    assert_eq!(out[1].ext, "png");
    let back = image::load_from_memory(&out[1].bytes).unwrap();
    assert_eq!((back.width(), back.height()), (32, 16));
}

/// Attrappe statt PDFium: jede Seite ist eine Fläche in einer festen Farbe.
struct FakeRenderer {
    pages: Vec<(f32, f32, [u8; 4])>,
}

impl PageRenderer for FakeRenderer {
    fn page_count(&self) -> usize {
        self.pages.len()
    }
    fn page_size(&self, i: usize) -> Result<(f32, f32)> {
        Ok((self.pages[i].0, self.pages[i].1))
    }
    fn render(&mut self, i: usize, dpi: f32) -> Result<image::RgbaImage> {
        let (w, h, c) = self.pages[i];
        Ok(image::RgbaImage::from_pixel((w / 72.0 * dpi) as u32, (h / 72.0 * dpi) as u32, image::Rgba(c)))
    }
}

#[test]
fn render_pages_with_fake_renderer() {
    let mut r = FakeRenderer { pages: vec![(72.0, 144.0, [255, 0, 0, 255]), (72.0, 72.0, [0, 0, 255, 255])] };
    let mut got = Vec::new();
    let o = pdf_images::RenderOpts { pages: "2".into(), dpi: 100, ..Default::default() };
    pdf_images::render_pages(&mut r, &o, &mut |p, b| {
        got.push((p, b));
        Ok(())
    })
    .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, 2);
    let img = image::load_from_memory(&got[0].1).unwrap();
    assert_eq!((img.width(), img.height()), (100, 100));
    // riesige Seite → Auflösung gesenkt
    assert!(pdf_images::safe_dpi(600, 14400.0, 14400.0) < 100);
    assert_eq!(pdf_images::safe_dpi(1000, 595.0, 842.0), 600);
}

// ------------------------------------------------------------ PDF → Text / Markdown

#[test]
fn pdf_to_text_and_markdown_heuristic() {
    let pdf = simple_pdf(&["Hallo Welt\nZweite Zeile", "Seite zwei"], "T");
    let l = load_pdf(&pdf, None).unwrap();
    let t = pdf_text::to_text(&l.doc, &PdfTextOpts::default()).unwrap();
    assert!(t.contains("Hallo Welt") && t.contains("Zweite Zeile") && t.contains("Seite zwei"), "{t:?}");
    assert!(t.contains("— Seite 2 —") || t.contains("— Page 2 —"));
    let only2 = pdf_text::to_text(&l.doc, &PdfTextOpts { pages: "2".into(), page_breaks: false }).unwrap();
    assert!(!only2.contains("Hallo"));
    // Heuristik direkt: große Zeile → Überschrift, Aufzählung → Liste, Trennung zusammengezogen
    let line = |t: &str, size: f64, y: f64| pdf_text::Line { text: t.into(), size, y, x: 72.0 };
    let pages = vec![(
        1usize,
        vec![line("Großer Titel", 20.0, 750.0), line("Ein Absatz mit Tren-", 10.0, 720.0), line("nung und mehr Text.", 10.0, 708.0), line("• erster Punkt", 10.0, 680.0), line("2. zweiter", 10.0, 668.0), line("Neuer Absatz *Stern*", 10.0, 630.0)],
    )];
    let md = pdf_text::markdown_from_lines(&pages, false);
    assert!(md.starts_with("# Großer Titel\n\n"), "{md}");
    assert!(md.contains("Ein Absatz mit Trennung und mehr Text."), "{md}");
    assert!(md.contains("- erster Punkt\n2. zweiter"), "{md}");
    assert!(md.contains("Neuer Absatz \\*Stern\\*"), "{md}");
}

// ------------------------------------------------------------ Komprimieren

fn pdf_with_big_image() -> Vec<u8> {
    // 1200×1200 RGB-Foto-ähnlich, als Flate, auf 1 Zoll platziert → bei 150 dpi reichen 150 px
    let (w, h) = (1200u32, 1200u32);
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([((x * 7 + y * 3) % 256) as u8, ((x ^ y) % 256) as u8, ((x * y) % 251) as u8]));
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut st = Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8 }, img.into_raw());
    st.compress().unwrap();
    let im = doc.add_object(st);
    // zweimal derselbe Strom (Doppel)
    let dup1 = doc.add_object(Stream::new(dictionary! {}, b"q 72 0 0 72 100 100 cm /Im0 Do Q".to_vec()));
    let dup2 = doc.add_object(Stream::new(dictionary! {}, b"q 72 0 0 72 100 100 cm /Im0 Do Q".to_vec()));
    let res = doc.add_object(dictionary! { "XObject" => dictionary! { "Im0" => im } });
    let p1 = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()], "Contents" => dup1, "Resources" => res });
    let p2 = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()], "Contents" => dup2, "Resources" => res });
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

#[test]
fn compress_downsamples_placed_images_and_merges_duplicates() {
    let pdf = pdf_with_big_image();
    let mut l = load_pdf(&pdf, None).unwrap();
    let placed = compress::placements(&l.doc);
    assert_eq!(placed.len(), 1);
    assert!(placed.values().all(|(w, h)| (*w - 72.0).abs() < 0.1 && (*h - 72.0).abs() < 0.1));
    let c = compress::compress(&mut l.doc, Level::Standard).unwrap();
    assert_eq!(c.images_recoded, 1);
    assert!(c.streams_merged >= 1);
    assert!(c.bytes.len() < pdf.len() / 4, "{} vs {}", c.bytes.len(), pdf.len());
    let back = load_pdf(&c.bytes, None).unwrap();
    assert_eq!(back.doc.get_pages().len(), 2);
    let img = back.doc.objects.values().filter_map(|o| o.as_stream().ok()).find(|s| s.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Image")).unwrap();
    assert_eq!(img.dict.get(b"Width").unwrap().as_i64().unwrap(), 150);
    assert_eq!(img.dict.get(b"Filter").unwrap().as_name().unwrap(), b"DCTDecode");
    // verlustfrei: Bild bleibt Flate in voller Größe
    let mut l = load_pdf(&pdf, None).unwrap();
    let c = compress::compress(&mut l.doc, Level::Lossless).unwrap();
    assert_eq!(c.images_recoded, 0);
    let back = load_pdf(&c.bytes, None).unwrap();
    let img = back.doc.objects.values().filter_map(|o| o.as_stream().ok()).find(|s| s.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Image")).unwrap();
    assert_eq!(img.dict.get(b"Width").unwrap().as_i64().unwrap(), 1200);
}

#[test]
fn png_predictor_is_undone() {
    // 2 Zeilen à 3 Byte (Graustufen), Filter Sub und Up
    let data = [1u8, 10, 5, 5, 2, 1, 1, 1];
    let out = super::streams::png_unpredict(&data, 1, 8, 3).unwrap();
    assert_eq!(out, vec![10, 15, 20, 11, 16, 21]);
}

// ------------------------------------------------------------ Schützen / Entsperren

#[test]
fn protect_and_unlock_with_aes256() {
    let pdf = simple_pdf(&["Vertraulich Inhalt"], "GeheimTitel");
    let mut l = load_pdf(&pdf, None).unwrap();
    let o = ProtectOpts { user_password: Password::new("öffnen"), owner_password: Password::new("besitzer"), rights: Rights::default() };
    let (enc, _) = protect::protect(&mut l.doc, &o).unwrap();
    assert!(!enc.windows(11).any(|w| w == b"GeheimTitel"), "title must be encrypted");
    assert!(enc.windows(5).any(|w| w == b"AESV3"));
    // ohne Passwort: Fehler, mit beiden Passwörtern lesbar
    assert!(load_pdf(&enc, None).err().unwrap().0.to_lowercase().contains("pass"));
    assert!(load_pdf(&enc, Some(&Password::new("falsch"))).is_err());
    for pw in ["öffnen", "besitzer"] {
        let l = load_pdf(&enc, Some(&Password::new(pw))).unwrap();
        assert_eq!(l.protection, Protection::Password);
        assert!(text_of(&save_pdf(&mut l.doc.clone(), false).unwrap()).contains("Vertraulich"));
    }
    assert!(protect::unlock(&enc, &Password::new("falsch")).is_err());
    assert!(protect::unlock(&enc, &Password::new("")).is_err());
    let plain = protect::unlock(&enc, &Password::new("öffnen")).unwrap();
    let l = load_pdf(&plain, None).unwrap();
    assert_eq!(l.protection, Protection::None);
    assert!(plain.windows(11).any(|w| w == b"GeheimTitel"));
    // schon geschützt → erneut schützen geht nicht; nicht geschützt → Entsperren meldet das
    assert!(protect::unlock(&pdf, &Password::new("x")).is_err());
    let mut d = load_pdf(&pdf, None).unwrap().doc;
    assert!(protect::protect(&mut d, &ProtectOpts::default()).is_err(), "needs a password");
}

#[test]
fn permissions_only_needs_the_owner_password() {
    let pdf = simple_pdf(&["Rechte"], "R");
    let mut l = load_pdf(&pdf, None).unwrap();
    let o = ProtectOpts { user_password: Password::default(), owner_password: Password::new("chef"), rights: Rights { copy: false, ..Default::default() } };
    let (enc, notes) = protect::protect(&mut l.doc, &o).unwrap();
    assert!(!notes.is_empty());
    // öffnet ohne Passwort, gilt aber als Rechte-Sperre
    let l = load_pdf(&enc, None).unwrap();
    assert_eq!(l.protection, Protection::PermissionsOnly);
    assert!(require_unlocked_for_edit(&l).is_err());
    // falsches Passwort zählt nicht als Besitzer
    let l = load_pdf(&enc, Some(&Password::new("nein"))).unwrap();
    assert_eq!(l.protection, Protection::PermissionsOnly);
    let l = load_pdf(&enc, Some(&Password::new("chef"))).unwrap();
    assert_eq!(l.protection, Protection::Password);
    assert!(require_unlocked_for_edit(&l).unwrap().is_some());
    assert!(protect::unlock(&enc, &Password::new("nein")).is_err());
    let plain = protect::unlock(&enc, &Password::new("chef")).unwrap();
    assert_eq!(load_pdf(&plain, None).unwrap().protection, Protection::None);
}

// ------------------------------------------------------------ Vergleichen

#[test]
fn text_compare_marks_changed_pages() {
    let a = vec!["Gleich".to_string(), "Alt".to_string()];
    let b = vec!["Gleich".to_string(), "Neu".to_string(), "Extra".to_string()];
    let d = compare::text_diff(&a, &b, "a.pdf", "b.pdf");
    assert_eq!(d.changed_pages, vec![2, 3]);
    assert!(d.unified.contains("-Alt") && d.unified.contains("+Neu"));
    assert!(d.a.contains(&compare::page_marker(2)));
    let same = compare::text_diff(&a, &a, "a", "a");
    assert!(same.unified.is_empty() && same.changed_pages.is_empty());
    // aus echten PDFs
    let pa = simple_pdf(&["Version eins"], "a");
    let pb = simple_pdf(&["Version zwei"], "b");
    let ta = compare::doc_text(&load_pdf(&pa, None).unwrap().doc).unwrap();
    let tb = compare::doc_text(&load_pdf(&pb, None).unwrap().doc).unwrap();
    assert_eq!(compare::text_diff(&ta, &tb, "a", "b").changed_pages, vec![1]);
}

#[test]
fn visual_compare_with_fake_renderer() {
    let white = image::RgbaImage::from_pixel(10, 10, image::Rgba([255, 255, 255, 255]));
    let mut dark = white.clone();
    for x in 0..5 {
        dark.put_pixel(x, 0, image::Rgba([0, 0, 0, 255]));
    }
    let (img, f) = compare::visual_diff(&white, &dark, 48);
    assert!((f - 0.05).abs() < 1e-6);
    assert_eq!(img.get_pixel(0, 0).0, [30, 160, 60, 255], "new ink in B = green");
    let (_, f) = compare::visual_diff(&white, &white, 48);
    assert_eq!(f, 0.0);
    let mut a = FakeRenderer { pages: vec![(72.0, 72.0, [255, 255, 255, 255]), (72.0, 72.0, [255, 255, 255, 255])] };
    let mut b = FakeRenderer { pages: vec![(72.0, 72.0, [255, 255, 255, 255]), (72.0, 72.0, [0, 0, 0, 255]), (72.0, 72.0, [0, 0, 0, 255])] };
    let r = compare::visual_compare(&mut a, &mut b, &compare::CompareOpts { visual: true, dpi: 72, ..Default::default() }).unwrap();
    let changed: Vec<usize> = r.iter().filter(|d| d.fraction > 0.0).map(|d| d.page).collect();
    assert_eq!(changed, vec![2, 3]);
    assert!(r[0].image.is_none() && r[1].image.is_some());
}

// ------------------------------------------------------------ OCR

/// Attrappe: erkennt immer zwei Wörter oben links.
struct FakeOcr;

impl OcrEngine for FakeOcr {
    fn name(&self) -> String {
        "fake".into()
    }
    fn recognize(&mut self, img: &image::DynamicImage) -> Result<Vec<OcrLine>> {
        let (w, h) = (img.width() as f32, img.height() as f32);
        Ok(vec![OcrLine {
            words: vec![
                Word { text: "Gescannter".into(), left: w * 0.1, top: h * 0.1, width: w * 0.3, height: h * 0.05 },
                Word { text: "Größentext".into(), left: w * 0.45, top: h * 0.1, width: w * 0.3, height: h * 0.05 },
            ],
        }])
    }
}

#[test]
fn ocr_adds_invisible_searchable_text_to_scans() {
    let scan = {
        let img = image::GrayImage::from_pixel(400, 600, image::Luma([240]));
        let mut c = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageLuma8(img).write_to(&mut c, image::ImageFormat::Png).unwrap();
        c.into_inner()
    };
    let (pdf, _) = images_pdf::images_to_pdf(&[("s.png".into(), scan.clone()), ("t.png".into(), scan)], &ImagesOpts { page: ImagePage::Paper(PageSize::A4), ..Default::default() }).unwrap();
    assert!(text_of(&pdf).trim().is_empty());
    let mut l = load_pdf(&pdf, None).unwrap();
    let o = OcrOpts { text_out: ocr::TextOut::Txt, ..Default::default() };
    let mut seen = Vec::new();
    let r = ocr::ocr_document(&mut l.doc, &o, &mut FakeOcr, None, &mut |i, n| seen.push((i, n))).unwrap();
    assert_eq!((r.recognized, r.skipped), (2, 0));
    assert_eq!(seen.last(), Some(&(2, 2)));
    let text = text_of(&r.pdf);
    assert!(text.contains("Gescannter") && text.contains("Größentext"), "{text:?}");
    // Inhaltsströme sind komprimiert → entpackt prüfen
    let lo = load_pdf(&r.pdf, None).unwrap();
    for (_, pid) in lo.doc.get_pages() {
        let c = lo.doc.get_page_content(pid).unwrap();
        assert!(c.windows(4).any(|w| w == b"3 Tr"), "invisible render mode");
    }
    assert!(ocr::text_output(&r.text, false).contains("Gescannter Größentext"));
    // zweiter Lauf: Seiten haben jetzt Text → übersprungen (ohne „neu erkennen“)
    let mut l = load_pdf(&r.pdf, None).unwrap();
    let r2 = ocr::ocr_document(&mut l.doc, &o, &mut FakeOcr, None, &mut |_, _| {}).unwrap();
    assert_eq!((r2.recognized, r2.skipped), (0, 2));
    // Textseite ohne Scan und ohne PDFium → übersprungen mit Hinweis
    let mut l = load_pdf(&simple_pdf(&[""], "x"), None).unwrap();
    let r3 = ocr::ocr_document(&mut l.doc, &o, &mut FakeOcr, None, &mut |_, _| {}).unwrap();
    assert_eq!(r3.recognized, 0);
    assert!(!r3.notes.is_empty());
}

#[test]
fn ocr_on_rendered_pages_uses_the_fake_renderer() {
    let mut l = load_pdf(&simple_pdf(&[""], "x"), None).unwrap();
    let mut r = FakeRenderer { pages: vec![(612.0, 792.0, [255, 255, 255, 255])] };
    let res = ocr::ocr_document(&mut l.doc, &OcrOpts { dpi: 72, ..Default::default() }, &mut FakeOcr, Some(&mut r), &mut |_, _| {}).unwrap();
    assert_eq!(res.recognized, 1);
    assert!(text_of(&res.pdf).contains("Gescannter"));
}

#[test]
fn rendered_affine_handles_rotation() {
    let bx = [0.0, 0.0, 600.0, 800.0];
    let ap = |m: [f32; 6], u: f32, v: f32| (m[0] * u + m[2] * v + m[4], m[1] * u + m[3] * v + m[5]);
    // ohne Drehung: oben links (0,1) → (0,800)
    assert_eq!(ap(ocr::rendered_affine(bx, 0), 0.0, 1.0), (0.0, 800.0));
    // 90°: angezeigt oben links = unten links der Seite
    assert_eq!(ap(ocr::rendered_affine(bx, 90), 0.0, 1.0), (0.0, 0.0));
    assert_eq!(ap(ocr::rendered_affine(bx, 180), 0.0, 1.0), (600.0, 0.0));
    assert_eq!(ap(ocr::rendered_affine(bx, 270), 0.0, 1.0), (600.0, 800.0));
}

#[test]
fn tesseract_tsv_and_language_check() {
    let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
               1\t1\t0\t0\t0\t0\t0\t0\t100\t100\t-1\t\n\
               5\t1\t1\t1\t1\t1\t10\t20\t30\t12\t95\tHallo\n\
               5\t1\t1\t1\t1\t2\t45\t20\t30\t12\t94\tWelt\n\
               5\t1\t1\t1\t2\t1\t10\t40\t30\t12\t90\tZwei\n";
    let lines = ocr::parse_tsv(tsv);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].text(), "Hallo Welt");
    assert_eq!(lines[1].words[0].top, 40.0);
    assert!(ocr::valid_languages("deu+eng"));
    for bad in ["", "deu eng", "--psm", "+x", "a;b"] {
        assert!(!ocr::valid_languages(bad), "{bad}");
    }
}

// ------------------------------------------------------------ Aufträge / Stapel

#[test]
fn batch_job_writes_new_files_and_reports_each() {
    let d = tmp("job");
    let a = d.join("a.md");
    let b = d.join("b.txt");
    std::fs::write(&a, "# Hallo\n\nText").unwrap();
    std::fs::write(&b, "Zeile 1\nZeile 2").unwrap();
    let bad = d.join("c.md");
    std::fs::create_dir_all(&bad).unwrap(); // Ordner statt Datei → Fehler, die anderen laufen weiter
    let job = Job { tool: Tool::TextToPdf { opts: TextOpts::default() }, inputs: vec![a.clone(), bad, b.clone()], output: OutputOpts::default(), password: None, lang: "de".into(), pdfium: None };
    let mut ev = Vec::new();
    job::run_job(&job, &mut |e| ev.push(e));
    let files: Vec<_> = ev.iter().filter_map(|e| if let Event::File(f) = e { Some(f.clone()) } else { None }).collect();
    assert_eq!(files.len(), 3);
    assert!(files[0].ok && !files[1].ok && files[2].ok);
    assert_eq!(files[0].outputs, vec![d.join("a.pdf")]);
    assert!(matches!(ev.last(), Some(Event::Done { ok: 2, failed: 1 })));
    // zweiter Lauf: vorhandene Ausgaben bleiben, neue Namen
    let mut ev = Vec::new();
    job::run_job(&job, &mut |e| ev.push(e));
    assert!(d.join("a (2).pdf").exists());
    // Komprimieren in eine Kette mit Schützen am Ende; Agenten dürfen das nicht
    let p = d.join("bild.pdf");
    std::fs::write(&p, pdf_with_big_image()).unwrap();
    let chain = Tool::Chain { steps: vec![Step::Compress { level: Level::Screen }, Step::Protect { opts: ProtectOpts { user_password: Password::new("pw"), ..Default::default() } }] };
    assert!(!chain.allowed_for_agent());
    assert!(Tool::Compress { level: Level::Screen }.allowed_for_agent());
    let job = Job { tool: chain, inputs: vec![p.clone()], output: OutputOpts { suffix: "-fertig".into(), ..Default::default() }, password: None, lang: "en".into(), pdfium: None };
    let mut ev = Vec::new();
    job::run_job(&job, &mut |e| ev.push(e));
    let out = d.join("bild-fertig.pdf");
    assert!(out.exists(), "{ev:?}");
    assert!(load_pdf(&std::fs::read(&out).unwrap(), Some(&Password::new("pw"))).is_ok());
    assert!(load_pdf(&std::fs::read(&out).unwrap(), None).is_err());
    // Schützen nicht als vorletzter Schritt
    let bad_chain = Tool::Chain { steps: vec![Step::Protect { opts: ProtectOpts::default() }, Step::Compress { level: Level::Lossless }] };
    let job = Job { tool: bad_chain, inputs: vec![p.clone()], output: OutputOpts::default(), password: None, lang: "en".into(), pdfium: None };
    let mut ev = Vec::new();
    job::run_job(&job, &mut |e| ev.push(e));
    assert!(ev.iter().any(|e| matches!(e, Event::File(f) if !f.ok)));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn compress_job_keeps_original_when_not_smaller() {
    let d = tmp("keep");
    let p = d.join("t.pdf");
    // schon kompakt: Ergebnis wird nicht kleiner → keine Ausgabe
    let mut doc = load_pdf(&simple_pdf(&["x"], "t"), None).unwrap().doc;
    let small = compress::compress(&mut doc, Level::Lossless).unwrap().bytes;
    std::fs::write(&p, &small).unwrap();
    let job = Job { tool: Tool::Compress { level: Level::Lossless }, inputs: vec![p.clone()], output: OutputOpts { suffix: "-k".into(), ..Default::default() }, password: None, lang: "de".into(), pdfium: None };
    let mut ev = Vec::new();
    job::run_job(&job, &mut |e| ev.push(e));
    let f = ev.iter().find_map(|e| if let Event::File(f) = e { Some(f.clone()) } else { None }).unwrap();
    assert!(f.ok && f.outputs.is_empty(), "{f:?}");
    assert!(!d.join("t-k.pdf").exists());
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn compare_job_and_text_conversions() {
    let d = tmp("cmp");
    let a = d.join("a.pdf");
    let b = d.join("b.pdf");
    std::fs::write(&a, simple_pdf(&["eins", "zwei"], "a")).unwrap();
    std::fs::write(&b, simple_pdf(&["eins", "drei"], "b")).unwrap();
    let job = Job { tool: Tool::Compare { opts: compare::CompareOpts::default() }, inputs: vec![a.clone(), b.clone()], output: OutputOpts::default(), password: None, lang: "de".into(), pdfium: None };
    let mut ev = Vec::new();
    job::run_job(&job, &mut |e| ev.push(e));
    let f = ev.iter().find_map(|e| if let Event::File(f) = e { Some(f.clone()) } else { None }).unwrap();
    assert!(f.ok, "{f:?}");
    assert_eq!(f.outputs, vec![d.join("a-vs-b.diff")]);
    assert!(f.message.contains('2'));
    let diff = std::fs::read_to_string(d.join("a-vs-b.diff")).unwrap();
    assert!(diff.contains("+drei"));
    // PDF → Markdown
    let job = Job { tool: Tool::PdfToText { opts: PdfTextOpts::default(), markdown: true }, inputs: vec![a.clone()], output: OutputOpts::default(), password: None, lang: "de".into(), pdfium: None };
    job::run_job(&job, &mut |_| {});
    let md = std::fs::read_to_string(d.join("a.md")).unwrap();
    assert!(md.contains("eins") && md.contains("zwei") && md.contains("---"));
    // ohne PDFium: PDF → Bilder meldet Fehler statt abzustürzen
    let job = Job { tool: Tool::PdfToImages { opts: Default::default() }, inputs: vec![a.clone()], output: OutputOpts::default(), password: None, lang: "en".into(), pdfium: Some(d.join("missing-pdfium.dll")) };
    let mut ev = Vec::new();
    job::run_job(&job, &mut |e| ev.push(e));
    assert!(ev.iter().any(|e| matches!(e, Event::File(f) if !f.ok)));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn text_decoding() {
    assert_eq!(job::decode_text(b"\xef\xbb\xbfabc"), "abc");
    assert_eq!(job::decode_text(b"\xe4\xf6"), "äö");
    assert_eq!(job::decode_text(&[0xff, 0xfe, b'a', 0]), "a");
}

#[test]
fn worker_events_roundtrip() {
    let ev = vec![Event::Progress { file: 0, files: 2, text: "x".into() }, Event::Done { ok: 1, failed: 1 }];
    let s: String = ev.iter().map(|e| serde_json::to_string(e).unwrap() + "\n").collect();
    assert_eq!(super::worker::parse_events(std::io::Cursor::new(s)), ev);
}

// ------------------------------------------------------------ ocrs-Modelle

#[test]
fn ocr_model_urls_and_pins() {
    use super::ocr_models::{allowed_url, MODELS, REVISION};
    for m in MODELS {
        assert!(allowed_url(m.url), "{}", m.url);
        assert!(m.url.contains(REVISION));
        assert_eq!(m.sha256.len(), 64);
        assert!(m.sha256.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }
    assert!(allowed_url("https://us.aws.cdn.hf.co/xet-bridge-us/abc"));
    for bad in ["http://huggingface.co/x", "https://huggingface.co.evil.com/x", "https://evilhf.co/x", "https://.hf.co/x", "https://user@huggingface.co/x", "https://huggingface.co:444/x", "https://github.com/x", "file:///c:/x"] {
        assert!(!allowed_url(bad), "{bad}");
    }
}

#[test]
fn ocr_model_install_checks_size_and_hash() {
    use super::ocr_models::{install, read_verified, ModelFile};
    let d = tmp("ocrmodels");
    let data = b"modell-daten".to_vec();
    let sha: &'static str = Box::leak(crate::app::update::sha256::hex(&crate::app::update::sha256::digest(&data)).into_boxed_str());
    let m = ModelFile { name: "m.rten", url: "https://huggingface.co/x", sha256: sha, size: data.len() as u64 };
    // richtige Daten in zwei Blöcken
    let p = install(&d, &m, &mut |url, sink| {
        assert_eq!(url, "https://huggingface.co/x");
        sink(&data[..4])?;
        sink(&data[4..])
    })
    .unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), data);
    assert_eq!(read_verified(&d, &m).unwrap(), data);
    // verändert → wird nicht geladen
    std::fs::write(&p, b"modell-datex").unwrap();
    assert!(read_verified(&d, &m).is_err());
    std::fs::remove_file(&p).unwrap();
    // falsche Prüfsumme, zu groß, zu klein, Netzfehler → nichts bleibt liegen
    for body in [b"modell-datex".to_vec(), b"modell-daten-mehr".to_vec(), b"modell".to_vec()] {
        assert!(install(&d, &m, &mut |_, sink| sink(&body)).is_err());
    }
    assert!(install(&d, &m, &mut |_, _| Err("offline".into())).is_err());
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0, "no partial files");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn ocr_engine_choice_without_models() {
    let d = tmp("ocrnone");
    assert!(!super::ocr_models::present(&d));
    assert_eq!(super::ocr_models::missing(&d).len(), 2);
    let o = OcrOpts { engine: ocr::EngineChoice::Ocrs, models_dir: Some(d.clone()), ..Default::default() };
    let e = ocr::engine(&o).err().unwrap();
    assert!(e.0.contains("ocrs"), "{}", e.0);
    // Datei mit falscher Größe zählt als fehlend
    std::fs::write(d.join("text-detection.rten"), b"x").unwrap();
    assert_eq!(super::ocr_models::missing(&d).len(), 2);
    let _ = std::fs::remove_dir_all(d);
}

/// Echte ocrs-Modelle: läuft nur, wenn `PANELDECK_OCRS_MODELS` auf einen Ordner mit beiden Dateien zeigt (sonst übersprungen –
/// Unit-Tests laden nie etwas herunter).
#[test]
fn ocrs_recognizes_rendered_text_with_real_models() {
    let Some(dir) = std::env::var_os("PANELDECK_OCRS_MODELS").map(PathBuf::from) else {
        eprintln!("skipped: PANELDECK_OCRS_MODELS not set");
        return;
    };
    if !super::ocr_models::present(&dir) {
        eprintln!("skipped: models missing in {}", dir.display());
        return;
    }
    let mut eng = ocr::Ocrs::load(&dir).unwrap();
    // Text mit der eingebauten Schrift zeichnen (ohne PDFium): Glyphen über ttf-parser rastern
    let img = render_text_image("HELLO WORLD 2026", 48.0);
    let lines = eng.recognize(&image::DynamicImage::ImageLuma8(img)).unwrap();
    let text: String = lines.iter().map(|l| l.text()).collect::<Vec<_>>().join(" ");
    assert!(text.to_uppercase().contains("HELLO"), "{text:?}");
    let w = &lines[0].words[0];
    assert!(w.left >= 0.0 && w.top >= 0.0 && w.width > 10.0 && w.height > 5.0, "{w:?}");
}

/// Graubild mit schwarzem Text (einfacher Rasterer für Tests: Umrisse über Abtastung).
fn render_text_image(text: &str, px: f32) -> image::GrayImage {
    let face = ttf_parser::Face::parse(epaint_default_fonts::HACK_REGULAR, 0).unwrap();
    let scale = px / face.units_per_em() as f32;
    let adv = face.glyph_hor_advance(face.glyph_index('M').unwrap()).unwrap() as f32 * scale;
    let (w, h) = ((adv * text.chars().count() as f32 + 2.0 * px) as u32, (px * 2.5) as u32);
    let mut img = image::GrayImage::from_pixel(w, h, image::Luma([255]));
    struct Path(Vec<Vec<(f32, f32)>>);
    impl ttf_parser::OutlineBuilder for Path {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push(vec![(x, y)]);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.last_mut().unwrap().push((x, y));
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            let (x0, y0) = *self.0.last().unwrap().last().unwrap();
            for i in 1..=8 {
                let t = i as f32 / 8.0;
                let u = 1.0 - t;
                self.0.last_mut().unwrap().push((u * u * x0 + 2.0 * u * t * x1 + t * t * x, u * u * y0 + 2.0 * u * t * y1 + t * t * y));
            }
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            let (x0, y0) = *self.0.last().unwrap().last().unwrap();
            for i in 1..=8 {
                let t = i as f32 / 8.0;
                let u = 1.0 - t;
                let p = |a: f32, b: f32, c: f32, d: f32| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
                self.0.last_mut().unwrap().push((p(x0, x1, x2, x), p(y0, y1, y2, y)));
            }
        }
        fn close(&mut self) {}
    }
    let base = px * 1.6;
    for (i, c) in text.chars().enumerate() {
        let Some(g) = face.glyph_index(c) else { continue };
        let mut path = Path(Vec::new());
        if face.outline_glyph(g, &mut path).is_none() {
            continue;
        }
        let ox = px + i as f32 * adv;
        // Gerade-ungerade-Regel je Bildpunkt
        for y in 0..h {
            let fy = (base - (y as f32 + 0.5)) / scale;
            for x in (ox as u32).saturating_sub(1)..((ox + adv) as u32 + 1).min(w) {
                let fx = (x as f32 + 0.5 - ox) / scale;
                let mut inside = false;
                for poly in &path.0 {
                    for k in 0..poly.len() {
                        let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
                        if (a.1 > fy) != (b.1 > fy) && fx < a.0 + (fy - a.1) * (b.0 - a.0) / (b.1 - a.1) {
                            inside = !inside;
                        }
                    }
                }
                if inside {
                    img.put_pixel(x, y, image::Luma([0]));
                }
            }
        }
    }
    img
}

// ------------------------------------------------------------ Vorlagen der Werkzeugketten

#[test]
fn chain_templates_roundtrip_without_passwords_or_paths() {
    use super::chains::{self, ChainTemplate};
    let d = tmp("chains");
    assert!(chains::load(&d).is_empty(), "keine Datei = keine Vorlagen");
    let ocr = OcrOpts { models_dir: Some(PathBuf::from("C:/geheim/models/ocr")), languages: "deu".into(), ..Default::default() };
    let rights = Rights { print: false, ..Default::default() };
    let mut list = Vec::new();
    chains::upsert(&mut list, ChainTemplate::new("  Scan\u{7}archiv ", Some(Level::Screen), Some(ocr), Some(rights.clone()))).unwrap();
    assert_eq!(list[0].name, "Scanarchiv");
    assert_eq!(list[0].ocr.as_ref().unwrap().models_dir, None, "kein Rechnerpfad in der Vorlage");
    // gleicher Name (andere Schreibweise) ersetzt
    chains::upsert(&mut list, ChainTemplate::new("scanarchiv", Some(Level::Print), None, None)).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].compress, Some(Level::Print));
    assert_eq!(chains::upsert(&mut list, ChainTemplate::new("leer", None, None, None)), Err("empty"));
    assert_eq!(chains::upsert(&mut list, ChainTemplate::new("  ", Some(Level::Print), None, None)), Err("name"));
    chains::upsert(&mut list, ChainTemplate::new("Schutz", None, None, Some(rights.clone()))).unwrap();
    chains::save(&d, &list).unwrap();
    let raw = std::fs::read_to_string(chains::path(&d)).unwrap();
    assert!(!raw.to_lowercase().contains("password") && !raw.contains("geheim"), "{raw}");
    let back = chains::load(&d);
    assert_eq!(back, list);
    assert_eq!(back[1].protect, Some(rights));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn helper_memory_limit_is_half_the_ram_within_bounds() {
    use super::worker::memory_limit;
    const G: u64 = 1 << 30;
    assert_eq!(memory_limit(None), 4 * G);
    assert_eq!(memory_limit(Some(2 * G)), 2 * G, "mindestens 2 GiB");
    assert_eq!(memory_limit(Some(12 * G)), 6 * G);
    assert_eq!(memory_limit(Some(128 * G)), 8 * G, "höchstens 8 GiB");
}

// ------------------------------------------------------------ MCP `pdf_tool`

#[test]
fn agent_plan_builds_safe_jobs_and_refuses_the_rest() {
    use super::agent::{self, plan};
    use serde_json::json;
    let abs = if cfg!(windows) { "C:\\daten\\a.pdf" } else { "/daten/a.pdf" };
    let abs2 = if cfg!(windows) { "C:\\daten\\b.pdf" } else { "/daten/b.pdf" };
    let code = |v: serde_json::Value| plan(&v, None).unwrap_err().0;
    for t in agent::REFUSED {
        assert_eq!(code(json!({"tool": t, "files": [abs]})), "forbidden", "{t}");
    }
    assert_eq!(code(json!({"tool": "compress", "files": [abs], "password": "x"})), "forbidden", "nie Passwörter");
    assert_eq!(code(json!({"tool": "explode", "files": [abs]})), "bad_args");
    assert_eq!(code(json!({"tool": "compress", "files": []})), "bad_args");
    assert_eq!(code(json!({"tool": "compress", "files": ["a.pdf"]})), "bad_args", "relativer Pfad");
    assert_eq!(code(json!({"tool": "compress", "files": [abs, abs]})), "bad_args", "doppelt");
    let ipc = if cfg!(windows) { "C:\\daten\\ipc.json" } else { "/daten/ipc.json" };
    assert_eq!(code(json!({"tool": "text_to_pdf", "files": [ipc]})), "bad_args", "nur passende Endungen");
    assert_eq!(code(json!({"tool": "compare", "files": [abs]})), "bad_args");
    assert_eq!(code(json!({"tool": "compare", "files": [abs, abs2], "compare_text": false})), "bad_args");
    assert_eq!(code(json!({"tool": "pdf_to_images", "files": [abs], "dpi": 5000})), "bad_args");
    assert_eq!(code(json!({"tool": "pdf_to_text", "files": [abs], "pages": "5-1"})), "bad_args");
    assert_eq!(code(json!({"tool": "compress", "files": [abs], "level": "ultra"})), "bad_args");
    let too_many: Vec<String> = (0..=agent::MAX_FILES).map(|i| abs.replace("a.pdf", &format!("{i}.pdf"))).collect();
    assert_eq!(code(json!({"tool": "compress", "files": too_many})), "bad_args");
    // Gültig: neue Datei mit Anhang, nie überschreiben, kein Zielordner, kein Passwort
    let p = plan(&json!({"tool": "compress", "files": [abs], "level": "screen"}), None).unwrap();
    assert_eq!(p.job.tool, Tool::Compress { level: Level::Screen });
    assert!(!p.job.output.overwrite && p.job.output.dir.is_none() && !p.job.output.suffix.is_empty() && p.job.password.is_none());
    assert_eq!(p.timeout, std::time::Duration::from_secs(agent::DEFAULT_TIMEOUT));
    let models = PathBuf::from("/m/ocr");
    let p = plan(&json!({"tool": "ocr", "files": [abs], "engine": "tesseract", "text_out": "md", "timeout_seconds": 60}), Some(models.clone())).unwrap();
    let Tool::Ocr { opts } = &p.job.tool else { panic!() };
    assert_eq!((opts.engine, opts.text_out, opts.models_dir.clone()), (ocr::EngineChoice::Tesseract, ocr::TextOut::Md, Some(models)));
    assert_eq!(p.timeout.as_secs(), 60);
    assert!(p.job.tool.allowed_for_agent());
    let p = plan(&json!({"tool": "compare", "files": [abs, abs2], "compare_visual": true}), None).unwrap();
    assert!(matches!(&p.job.tool, Tool::Compare { opts } if opts.text && opts.visual));
    let img = if cfg!(windows) { "C:\\daten\\foto.JPG" } else { "/daten/foto.JPG" };
    assert!(matches!(plan(&json!({"tool": "images_to_pdf", "files": [img]}), None).unwrap().job.tool, Tool::ImagesToPdf { combine: true, .. }));
}

#[test]
fn agent_inputs_are_checked_on_disk_and_by_the_hub() {
    use super::agent::{check_inputs, plan};
    use serde_json::json;
    let d = tmp("agent");
    let pdf = d.join("a.pdf");
    std::fs::write(&pdf, simple_pdf(&["x"], "t")).unwrap();
    let job = |f: &std::path::Path| plan(&json!({"tool": "compress", "files": [f.to_string_lossy()]}), None).unwrap().job;
    let open = |_: &std::path::Path| -> Option<(String, String)> { None };
    assert!(check_inputs(&mut job(&pdf), &open).is_ok());
    assert_eq!(check_inputs(&mut job(&d.join("fehlt.pdf")), &open).unwrap_err().0, "not_found");
    std::fs::create_dir_all(d.join("ordner.pdf")).unwrap();
    assert_eq!(check_inputs(&mut job(&d.join("ordner.pdf")), &open).unwrap_err().0, "bad_args");
    let deny = |p: &std::path::Path| -> Option<(String, String)> { p.to_string_lossy().contains("pd-pdftools-agent").then(|| ("project_locked".to_string(), "x".to_string())) };
    assert_eq!(check_inputs(&mut job(&pdf), &deny).unwrap_err().0, "project_locked");
    // Die Eingaben werden durch die aufgelösten Pfade ersetzt (der Helfer arbeitet genau auf dem Geprüften).
    let mut j = job(&pdf);
    check_inputs(&mut j, &open).unwrap();
    assert_eq!(j.inputs, vec![std::fs::canonicalize(&pdf).map(|c| PathBuf::from(c.to_string_lossy().trim_start_matches(r"\\?\"))).unwrap()]);
    let _ = std::fs::remove_dir_all(&d);
}

/// Security-Review 3.11.0 M3: `pdf_tool` übernimmt die Pfadregeln von `editor_open` – nie UNC-/Netz-, Geräte- oder
/// Datenstrom-Pfade, und vor der Textprüfung kein Dateizugriff (sonst baute schon `canonicalize` eine SMB-Verbindung auf).
#[test]
fn agent_paths_follow_the_editor_rules_unc_devices_streams() {
    use super::agent::{check_inputs, plan};
    use serde_json::json;
    // `merge` mit zwei Dateien (eine Datei darf dort doppelt stehen), sonst eine.
    let code = |f: &str, tool: &str| plan(&if tool == "merge" { json!({"tool": tool, "files": [f, f]}) } else { json!({"tool": tool, "files": [f]}) }, None).unwrap_err().0;
    let bad: &[&str] = if cfg!(windows) {
        &[
            "\\\\angreifer\\share\\x.pdf",
            "//angreifer/share/x.pdf",
            "\\\\wsl.localhost\\Ubuntu\\x.pdf",
            "\\\\.\\C:\\x.pdf",
            "\\\\?\\C:\\x.pdf",
            "\\\\?\\UNC\\srv\\s\\x.pdf",
            "C:\\daten\\CON.pdf",
            "C:\\daten\\x.pdf:strom.pdf",
        ]
    } else {
        &["/dev/fd/0.pdf", "/proc/self/x.pdf", "/sys/x.pdf"]
    };
    for f in bad {
        for tool in ["compress", "merge"] {
            let c = code(f, tool);
            assert!(c == "forbidden" || c == "bad_args", "{tool} {f}: {c}");
        }
    }
    if cfg!(windows) {
        assert_eq!(code("\\\\angreifer\\share\\x.pdf", "compress"), "forbidden");
        assert_eq!(code("\\\\.\\C:\\x.pdf", "merge"), "forbidden");
    }
    // Ein Auftrag, der an `plan` vorbei einen Netzpfad enthält: abgelehnt, ohne dass `blocked` oder die Platte gefragt wird.
    if cfg!(windows) {
        let mut j = plan(&json!({"tool": "compress", "files": ["C:\\daten\\a.pdf"]}), None).unwrap().job;
        j.inputs = vec![PathBuf::from("\\\\pd-nicht-vorhanden-host\\s\\a.pdf")];
        let asked = std::cell::Cell::new(false);
        let spy = |_: &std::path::Path| -> Option<(String, String)> {
            asked.set(true);
            None
        };
        assert_eq!(check_inputs(&mut j, &spy).unwrap_err().0, "forbidden");
        assert!(!asked.get(), "vor der Textprüfung kein Zugriff");
        // Ausgabeordner (kommt bei Agenten nie vor): dieselben Regeln.
        let d = tmp("agent-outdir");
        let pdf = d.join("a.pdf");
        std::fs::write(&pdf, simple_pdf(&["x"], "t")).unwrap();
        let mut j = plan(&json!({"tool": "compress", "files": [pdf.to_string_lossy()]}), None).unwrap().job;
        j.output.dir = Some(PathBuf::from("\\\\angreifer\\share"));
        assert_eq!(check_inputs(&mut j, &|_| None).unwrap_err().0, "forbidden");
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// Security-Review 3.11.0 N7: jeder `pdf_tool`-Aufruf steht mit Werkzeug, Zahl und Namen der Dateien im Protokoll –
/// ohne Ordner.
#[test]
fn agent_log_info_names_tool_and_files_without_folders() {
    use super::agent::log_info;
    use serde_json::json;
    let i = log_info(&json!({"tool": "merge", "files": ["C:\\Users\\ich\\Geheim\\a.pdf", "/home/ich/privat/b.pdf", "c.pdf"]}));
    assert_eq!(i, "merge, 3 files: a.pdf, b.pdf, c.pdf");
    assert!(!i.contains("Geheim") && !i.contains("privat"));
    assert_eq!(log_info(&json!({"tool": "compress", "files": ["D:/x/y.pdf"]})), "compress, 1 file: y.pdf");
    let many: Vec<String> = (0..50).map(|n| format!("C:\\d\\datei-mit-langem-namen-{n}.pdf")).collect();
    assert!(log_info(&json!({"tool": "ocr", "files": many})).chars().count() <= 161);
    assert_eq!(log_info(&json!({})), "?, 0 files: ");
}

#[test]
fn agent_reply_lists_files_and_errors() {
    use super::agent::reply;
    let ev = vec![
        Event::Progress { file: 0, files: 2, text: "a".into() },
        Event::File(job::FileReport { input: PathBuf::from("a.pdf"), ok: true, outputs: vec![PathBuf::from("a-c.pdf")], message: "ok".into(), notes: vec!["n".into()] }),
        Event::File(job::FileReport { input: PathBuf::from("b.pdf"), ok: false, outputs: vec![], message: "kaputt".into(), notes: vec![] }),
        Event::Done { ok: 1, failed: 1 },
    ];
    let v = reply(&ev);
    assert_eq!((v["ok"].as_u64(), v["failed"].as_u64()), (Some(1), Some(1)));
    assert_eq!(v["files"][0]["outputs"][0], "a-c.pdf");
    assert_eq!(v["files"][1]["message"], "kaputt");
    assert!(v.get("error").is_none());
    let v = reply(&[Event::Error { message: "abgestürzt".into() }]);
    assert_eq!(v["error"], "abgestürzt");
    assert_eq!(v["ok"], 0);
}
