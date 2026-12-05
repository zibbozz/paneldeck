//! EPUB (2 und 3): ZIP mit `META-INF/container.xml` → OPF (Titel, Sprache, Manifest, Lesereihenfolge) → XHTML-Kapitel.
//! Eingebettete Bilder gehen an das Bildverständnis. Gelesen wird mit dem eigenen ZIP-Leser (Deflate über miniz_oxide,
//! CRC geprüft), nur Einträge, die das Buch selbst nennt; Pfade außerhalb des Archivs gibt es nicht.

use super::html::{self, Part};
use super::{ExtImage, Extracted, MAX_IMAGE, MAX_IMAGES, MIN_IMAGE};
use crate::knowledge::chunk::Block;

/// Größte entpackte Einzeldatei.
const MAX_ENTRY: usize = 64 << 20;
/// Höchstens so viel entpackter Text insgesamt.
const MAX_TEXT: usize = 256 << 20;

fn entry(zip: &[u8], name: &str) -> Option<Vec<u8>> {
    crate::app::update::zip::extract(zip, name, MAX_ENTRY).ok()
}

/// Pfad `href` relativ zum Ordner `base` (mit `/`), `..` aufgelöst, `%xx` dekodiert, ohne Anker. `None` = außerhalb.
pub fn resolve(base: &str, href: &str) -> Option<String> {
    let href = href.split('#').next().unwrap_or("");
    if href.is_empty() || href.contains("://") || href.starts_with('/') || href.starts_with("data:") {
        return None;
    }
    let href = percent_decode(href);
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for p in href.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn dir_of(path: &str) -> &str {
    path.rfind('/').map(|i| &path[..i]).unwrap_or("")
}

/// Inhalt des ersten Elements `<tag …>text</tag>` (Namensraum-Präfix egal).
fn element_text(xml: &str, tag: &str) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find('<') {
        let at = from + i + 1;
        let end = lower[at..].find('>')? + at;
        let name = lower[at..end].split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or("");
        if local == tag && !name.starts_with('/') {
            let close = lower[end..].find("</").map(|c| c + end)?;
            let t = html::decode_entities(xml[end + 1..close].trim());
            return (!t.is_empty()).then_some(t);
        }
        from = end;
    }
    None
}

/// Alle Tags `<name …>` (Namensraum-Präfix egal) als Text zwischen `<` und `>`.
fn tags<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let mut v = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find('<') {
        let after = &rest[i + 1..];
        let Some(gt) = after.find('>') else { break };
        let inner = &after[..gt];
        let n = inner.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        if n.rsplit(':').next().unwrap_or("").eq_ignore_ascii_case(name) {
            v.push(inner);
        }
        rest = &after[gt + 1..];
    }
    v
}

pub fn extract(zip: &[u8]) -> Result<Extracted, String> {
    let container = entry(zip, "META-INF/container.xml").ok_or("EPUB: META-INF/container.xml missing")?;
    let container = String::from_utf8_lossy(&container);
    let opf_path = tags(&container, "rootfile").into_iter().find_map(|t| html::attr(t, "full-path")).ok_or("EPUB: no rootfile")?;
    let opf = entry(zip, &opf_path).ok_or("EPUB: package document missing")?;
    let opf = super::decode_text(&opf);
    let base = dir_of(&opf_path).to_string();
    let mut out = Extracted { title: element_text(&opf, "title"), lang: element_text(&opf, "language").map(|l| l.chars().take(2).collect::<String>().to_lowercase()), ..Default::default() };
    // Manifest: id → (href, media-type)
    let manifest: Vec<(String, String, String)> = tags(&opf, "item").into_iter().filter_map(|t| Some((html::attr(t, "id")?, html::attr(t, "href")?, html::attr(t, "media-type").unwrap_or_default()))).collect();
    let spine: Vec<String> = tags(&opf, "itemref").into_iter().filter(|t| html::attr(t, "linear").is_none_or(|l| l != "no")).filter_map(|t| html::attr(t, "idref")).collect();
    let mut total = 0usize;
    let mut chapter = String::new();
    let mut seen_images = std::collections::HashSet::new();
    for idref in spine {
        let Some((_, href, mt)) = manifest.iter().find(|(id, _, _)| *id == idref) else { continue };
        if !(mt.contains("html") || mt.is_empty()) {
            continue;
        }
        let Some(path) = resolve(&base, href) else { continue };
        let Some(bytes) = entry(zip, &path) else { continue };
        total += bytes.len();
        if total > MAX_TEXT {
            return Err("EPUB: too much text".into());
        }
        let doc = super::decode_text(&bytes);
        let doc_dir = dir_of(&path).to_string();
        for part in html::parse(&doc) {
            match part {
                Part::Heading(level, t) => {
                    if level <= 3 {
                        chapter = super::super::clean_text(&t, 200);
                    } else {
                        out.blocks.push(Block { chapter: chapter.clone(), page: None, text: t });
                    }
                }
                Part::Para(t) => out.blocks.push(Block { chapter: chapter.clone(), page: None, text: t }),
                Part::Image(src, _alt) => {
                    let Some(ip) = resolve(&doc_dir, &src) else { continue };
                    if !seen_images.insert(ip.clone()) {
                        continue;
                    }
                    if out.images.len() >= MAX_IMAGES {
                        out.images_dropped += 1;
                        continue;
                    }
                    match entry(zip, &ip) {
                        Some(data) if data.len() >= MIN_IMAGE && data.len() <= MAX_IMAGE => match super::sniff_image(&data) {
                            Some(mime) => out.images.push(ExtImage { chapter: chapter.clone(), page: None, mime: mime.into(), data, whole_page: false }),
                            None => out.images_dropped += 1,
                        },
                        Some(data) if data.len() < MIN_IMAGE => {}
                        _ => out.images_dropped += 1,
                    }
                }
            }
        }
    }
    // Merge-Hilfe: Absätze ohne Kapitel vor der ersten Überschrift heißen wie das Buch.
    if out.lang.is_none() {
        out.lang = super::guess_lang(&out.blocks.iter().take(40).map(|b| b.text.as_str()).collect::<Vec<_>>().join(" "));
    }
    Ok(out)
}
