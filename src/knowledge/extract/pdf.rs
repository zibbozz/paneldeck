//! PDF (Entscheidungen 5 und 6): Textebene je Seite über `pdf-extract` (reines Rust, MIT, kein DLL, kein Download),
//! Kapitel aus den Lesezeichen, eingebettete Bilder über `lopdf` (JPEG direkt; unkomprimierte bzw. Flate-RGB/Grau-Bilder
//! werden zu PNG). Seiten **ohne** Textebene (Scans) gehen als ganze Seite (ihr größtes Bild) an das Bildverständnis.
//! Bilder in Formaten ohne Decoder (JBIG2, CCITT, JPEG 2000) werden übersprungen und gezählt.
//!
//! **Eigener Prozess:** PDF-Leser sind empfindlich gegenüber kaputten oder bösartigen Dateien, und die Release-Version
//! beendet sich bei einem `panic` sofort (`panic = "abort"`). Darum liest ein Kindprozess (`paneldeck
//! --knowledge-extract-pdf <datei>`, intern, nicht Teil der öffentlichen Kommandozeile) die Datei und schreibt
//! JSON-Zeilen auf stdout; stürzt er ab oder braucht er zu lange, ist nur dieser Import fehlgeschlagen.

use super::{ExtImage, Extracted, MAX_IMAGE, MAX_IMAGES, MIN_IMAGE};
use crate::knowledge::chunk::Block;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// Interner Schalter des Kindprozesses.
pub const CHILD_FLAG: &str = "--knowledge-extract-pdf";
/// Höchstdauer des Kindprozesses.
const TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Größte Ausgabe des Kindprozesses (Text und Bilder als Base64).
const MAX_OUTPUT: usize = 1 << 30;
/// Seiten mit weniger sichtbaren Zeichen gelten als „ohne Textebene“.
const SCAN_CHARS: usize = 30;
/// Kleinste Kantenlänge einer Abbildung (Pixel).
const MIN_SIDE: i64 = 64;
/// Größte Kantenlänge (Pixel), größere Bilder werden nicht umgewandelt.
const MAX_SIDE: i64 = 12_000;

/// PDF lesen – im Kindprozess (siehe oben).
pub fn extract(path: &Path) -> Result<Extracted, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > super::MAX_FILE {
        return Err(format!("file too large (more than {} MB)", super::MAX_FILE >> 20));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(CHILD_FLAG).arg(path).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    crate::platform::process::hide_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("PDF reader: {e}"))?;
    let stdout = child.stdout.take().ok_or("PDF reader: no output")?;
    // Lesen in einem Faden, damit die Zeitgrenze greift.
    let (tx, rx) = std::sync::mpsc::channel::<Result<Extracted, String>>();
    std::thread::spawn(move || {
        let _ = tx.send(read_stream(std::io::BufReader::new(stdout)));
    });
    let start = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(r) => {
                let status = child.wait().map_err(|e| e.to_string())?;
                let ex = r?;
                if !status.success() && ex.blocks.is_empty() && ex.images.is_empty() {
                    return Err("the PDF could not be read (the reader stopped)".into());
                }
                return Ok(ex);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if start.elapsed() < TIMEOUT => {}
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the PDF took too long to read".into());
            }
        }
    }
}

/// JSON-Zeilen des Kindprozesses zu [`Extracted`].
pub fn read_stream(r: impl BufRead) -> Result<Extracted, String> {
    let mut ex = Extracted::default();
    let mut total = 0usize;
    let mut done = false;
    let mut error = None;
    for line in r.lines() {
        let Ok(line) = line else { break };
        total += line.len();
        if total > MAX_OUTPUT {
            return Err("PDF reader: output too large".into());
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        match v["t"].as_str() {
            Some("meta") => {
                ex.title = v["title"].as_str().map(|s| super::super::clean_text(s, 200)).filter(|s| !s.trim().is_empty());
                ex.pages = v["pages"].as_u64().map(|n| n as u32);
            }
            Some("page") => {
                let text = v["text"].as_str().unwrap_or("");
                if !text.trim().is_empty() {
                    ex.blocks.push(Block { chapter: v["chapter"].as_str().unwrap_or("").to_string(), page: v["n"].as_u64().map(|n| n as u32), text: text.to_string() });
                }
            }
            Some("img") => {
                let data = v["data"].as_str().and_then(crate::llm::secret::unbase64).unwrap_or_default();
                let mime = super::sniff_image(&data);
                match mime {
                    Some(m) if data.len() <= MAX_IMAGE && ex.images.len() < MAX_IMAGES => ex.images.push(ExtImage {
                        chapter: v["chapter"].as_str().unwrap_or("").to_string(),
                        page: v["page"].as_u64().map(|n| n as u32),
                        mime: m.into(),
                        data,
                        whole_page: v["whole"].as_bool().unwrap_or(false),
                    }),
                    _ => ex.images_dropped += 1,
                }
            }
            Some("dropped") => ex.images_dropped += v["n"].as_u64().unwrap_or(0) as usize,
            Some("error") => error = v["message"].as_str().map(|s| super::super::clean_text(s, 400)),
            Some("done") => done = true,
            _ => {}
        }
    }
    if let Some(e) = error.filter(|_| ex.blocks.is_empty() && ex.images.is_empty()) {
        return Err(e);
    }
    if !done && ex.blocks.is_empty() && ex.images.is_empty() {
        return Err("the PDF could not be read".into());
    }
    ex.lang = super::guess_lang(&ex.blocks.iter().take(30).map(|b| b.text.as_str()).collect::<Vec<_>>().join(" "));
    Ok(ex)
}

/// Einstieg des Kindprozesses: liest `path` und schreibt JSON-Zeilen auf stdout. Exit-Code 0 = fertig.
pub fn run_child(path: &Path) -> i32 {
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    let mut emit = |v: Value| {
        let _ = writeln!(out, "{v}");
    };
    let bytes = match super::read_file(path) {
        Ok(b) => b,
        Err(e) => {
            emit(json!({"t": "error", "message": e}));
            return 1;
        }
    };
    let r = child_extract(&bytes, &mut emit);
    if let Err(e) = r {
        emit(json!({"t": "error", "message": e}));
        drop(emit);
        let _ = out.flush();
        return 1;
    }
    emit(json!({"t": "done"}));
    drop(emit);
    let _ = out.flush();
    0
}

/// Text eines PDF-Strings (UTF-16BE mit BOM, sonst PDFDocEncoding ≈ Latin-1).
fn pdf_string(b: &[u8]) -> String {
    if b.starts_with(&[0xfe, 0xff]) {
        let u: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u)
    } else if b.starts_with(&[0xef, 0xbb, 0xbf]) {
        String::from_utf8_lossy(&b[3..]).into_owned()
    } else {
        b.iter().map(|&c| c as char).collect()
    }
}

/// Kapitel je Seite aus den Lesezeichen (Stufe 1–2): Seite → Titel des letzten Lesezeichens davor.
fn chapters_by_page(doc: &lopdf::Document, pages: u32) -> Vec<String> {
    let mut marks: Vec<(u32, String)> = Vec::new();
    if let Ok(toc) = doc.get_toc() {
        for t in toc.toc {
            if t.level <= 2 && t.page >= 1 {
                marks.push((t.page as u32, super::super::clean_text(t.title.trim(), 200)));
            }
        }
    }
    marks.sort_by_key(|m| m.0);
    let mut out = vec![String::new(); pages as usize + 1];
    let mut cur = String::new();
    let mut i = 0;
    for (p, slot) in out.iter_mut().enumerate() {
        while i < marks.len() && marks[i].0 as usize <= p {
            cur = marks[i].1.clone();
            i += 1;
        }
        *slot = cur.clone();
    }
    out
}

fn title_of(doc: &lopdf::Document) -> Option<String> {
    let info = doc.trailer.get(b"Info").ok()?;
    let dict = match info {
        lopdf::Object::Reference(id) => doc.get_object(*id).ok()?.as_dict().ok()?,
        lopdf::Object::Dictionary(d) => d,
        _ => return None,
    };
    match dict.get(b"Title").ok()? {
        lopdf::Object::String(b, _) => Some(pdf_string(b)).filter(|s| !s.trim().is_empty()),
        _ => None,
    }
}

/// Ein eingebettetes Bild als JPEG/PNG (`None` = Format ohne Decoder oder zu groß).
fn image_bytes(doc: &lopdf::Document, img: &lopdf::xobject::PdfImage) -> Option<(&'static str, Vec<u8>)> {
    let (w, h) = (img.width, img.height);
    if w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    let filters: Vec<String> = img.filters.clone().unwrap_or_default();
    if filters.iter().any(|f| f == "DCTDecode") {
        if filters.len() == 1 && img.content.starts_with(&[0xff, 0xd8]) {
            return Some(("image/jpeg", img.content.to_vec()));
        }
        return None;
    }
    if filters.iter().any(|f| f != "FlateDecode") {
        return None;
    }
    if img.bits_per_component.unwrap_or(8) != 8 {
        return None;
    }
    let raw = doc.get_object(img.id).ok()?.as_stream().ok()?.decompressed_content().ok()?;
    let (w, h) = (w as u32, h as u32);
    let px = (w as usize) * (h as usize);
    let dynimg = if raw.len() == px * 3 {
        image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, raw)?)
    } else if raw.len() == px {
        image::DynamicImage::ImageLuma8(image::GrayImage::from_raw(w, h, raw)?)
    } else {
        return None;
    };
    let mut buf = std::io::Cursor::new(Vec::new());
    dynimg.write_to(&mut buf, image::ImageFormat::Png).ok()?;
    Some(("image/png", buf.into_inner()))
}

/// Die eigentliche Arbeit (im Kindprozess; in Tests direkt).
pub fn child_extract(bytes: &[u8], emit: &mut dyn FnMut(Value)) -> Result<(), String> {
    let texts = pdf_extract::extract_text_from_mem_by_pages(bytes).map_err(|e| format!("PDF: {e}"))?;
    let mut doc = lopdf::Document::load_mem(bytes).map_err(|e| format!("PDF: {e}"))?;
    if doc.is_encrypted() {
        let _ = doc.decrypt("");
    }
    let pages = doc.get_pages();
    let n = pages.len() as u32;
    emit(json!({"t": "meta", "title": title_of(&doc), "pages": n}));
    let chapters = chapters_by_page(&doc, n.max(texts.len() as u32));
    let mut images = 0usize;
    let mut dropped = 0usize;
    for (i, (num, id)) in pages.iter().enumerate() {
        let text = texts.get(i).map(String::as_str).unwrap_or("");
        let chapter = chapters.get(*num as usize).cloned().unwrap_or_default();
        emit(json!({"t": "page", "n": num, "chapter": chapter, "text": text}));
        let visible = text.chars().filter(|c| !c.is_whitespace()).count();
        let scan = visible < SCAN_CHARS;
        let Ok(imgs) = doc.get_page_images(*id) else { continue };
        if scan {
            // Seite ohne Textebene: das größte Bild ist die Seite.
            let Some(best) = imgs.iter().max_by_key(|i| i.width * i.height) else { continue };
            if images >= MAX_IMAGES {
                dropped += 1;
                continue;
            }
            match image_bytes(&doc, best) {
                Some((mime, data)) if data.len() <= MAX_IMAGE => {
                    images += 1;
                    emit(json!({"t": "img", "page": num, "chapter": chapter, "whole": true, "mime": mime, "data": crate::mcp::base64(&data)}));
                }
                _ => dropped += 1,
            }
            continue;
        }
        for img in &imgs {
            if img.width < MIN_SIDE || img.height < MIN_SIDE {
                continue;
            }
            if images >= MAX_IMAGES {
                dropped += 1;
                continue;
            }
            match image_bytes(&doc, img) {
                Some((_, data)) if data.len() < MIN_IMAGE => {}
                Some((mime, data)) if data.len() <= MAX_IMAGE => {
                    images += 1;
                    emit(json!({"t": "img", "page": num, "chapter": chapter, "whole": false, "mime": mime, "data": crate::mcp::base64(&data)}));
                }
                _ => dropped += 1,
            }
        }
    }
    if dropped > 0 {
        emit(json!({"t": "dropped", "n": dropped}));
    }
    Ok(())
}
