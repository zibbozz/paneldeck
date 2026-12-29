//! Text und Bilder aus den Quellen (Entscheidung 2/5/6): PDF (Textebene über ein reines Rust-Crate, eingebettete Bilder;
//! Seiten ohne Textebene gehen als Bild an das Bildverständnis), EPUB (Kapitel, Bilder), TXT, Markdown und Bilddateien
//! (JPG/PNG). Kapitel und Seite bleiben als Quellenangabe erhalten. Alle Eingaben sind nicht vertrauenswürdig: feste
//! Größengrenzen, keine Verweise nach außen, nichts wird ausgeführt.

pub mod epub;
pub mod html;
pub mod pdf;

use super::chunk::Block;
use std::path::Path;

/// Größte Quelldatei (Bytes).
pub const MAX_FILE: u64 = 512 << 20;
/// Größtes Bild (Bytes), das an das Bildverständnis geht.
pub const MAX_IMAGE: usize = 20 << 20;
/// Kleinere Bilder (Zierrat, Linien, Symbole) werden nicht beschrieben.
pub const MIN_IMAGE: usize = 8 << 10;
/// Höchstens so viele Bilder je Dokument.
pub const MAX_IMAGES: usize = 400;

/// Art einer Quelle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pdf,
    Epub,
    Txt,
    Md,
    Image,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Pdf => "pdf",
            Kind::Epub => "epub",
            Kind::Txt => "txt",
            Kind::Md => "md",
            Kind::Image => "image",
        }
    }

    /// Nach der Endung (Groß/Klein egal); `None` = nicht unterstützt.
    pub fn of(path: &Path) -> Option<Kind> {
        let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
        Some(match ext.as_str() {
            "pdf" => Kind::Pdf,
            "epub" => Kind::Epub,
            "txt" | "text" => Kind::Txt,
            "md" | "markdown" => Kind::Md,
            "jpg" | "jpeg" | "png" => Kind::Image,
            _ => return None,
        })
    }

    /// Endungen für den Dateidialog.
    pub const EXTENSIONS: &'static [&'static str] = &["pdf", "epub", "txt", "md", "markdown", "jpg", "jpeg", "png"];
}

/// Bild für das Bildverständnis.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ExtImage {
    pub chapter: String,
    pub page: Option<u32>,
    /// `image/jpeg` oder `image/png`.
    pub mime: String,
    pub data: Vec<u8>,
    /// Ganze Seite ohne Textebene (lesen statt beschreiben).
    pub whole_page: bool,
}

/// Ergebnis des Lesens.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Extracted {
    pub title: Option<String>,
    pub lang: Option<String>,
    pub pages: Option<u32>,
    pub blocks: Vec<Block>,
    pub images: Vec<ExtImage>,
    /// Bilder, die nicht übernommen werden konnten (Format, Größe, Grenze).
    pub images_dropped: usize,
}

/// Datei lesen (Größe geprüft).
pub fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let m = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !m.is_file() {
        return Err("not a file".into());
    }
    if m.len() > MAX_FILE {
        return Err(format!("file too large (more than {} MB)", MAX_FILE >> 20));
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

/// Liest eine Quelle. PDFs liest `pdf::extract` (im eigenen Prozess, siehe dort).
pub fn extract(path: &Path, kind: Kind) -> Result<Extracted, String> {
    match kind {
        Kind::Txt => Ok(text_blocks(&decode_text(&read_file(path)?), false)),
        Kind::Md => Ok(text_blocks(&decode_text(&read_file(path)?), true)),
        Kind::Epub => epub::extract(&read_file(path)?),
        Kind::Pdf => pdf::extract(path),
        Kind::Image => {
            let data = read_file(path)?;
            if data.len() > MAX_IMAGE {
                return Err(format!("image too large (more than {} MB)", MAX_IMAGE >> 20));
            }
            let mime = sniff_image(&data).ok_or("not a JPEG or PNG image")?;
            let title = path.file_stem().map(|s| s.to_string_lossy().to_string());
            Ok(Extracted { title, images: vec![ExtImage { chapter: String::new(), page: None, mime: mime.into(), data, whole_page: true }], ..Default::default() })
        }
    }
}

/// `image/jpeg` / `image/png` nach den ersten Bytes.
pub fn sniff_image(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else {
        None
    }
}

/// Text dekodieren: UTF-8 (mit/ohne BOM), UTF-16 mit BOM, sonst Windows-1252.
pub fn decode_text(b: &[u8]) -> String {
    if let Some((enc, len)) = encoding_rs::Encoding::for_bom(b) {
        return enc.decode_without_bom_handling(&b[len..]).0.into_owned();
    }
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::WINDOWS_1252.decode_without_bom_handling(b).0.into_owned(),
    }
}

/// Zeile, die in einer Textdatei ein neues Kapitel beginnt („Chapter 3“, „Kapitel IV“, „Teil 2“ …).
fn txt_heading(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() || t.len() > 80 {
        return false;
    }
    let lower = t.to_lowercase();
    ["chapter ", "kapitel ", "part ", "teil ", "chapitre ", "capítulo ", "capitolo ", "prologue", "prolog", "epilogue", "epilog"].iter().any(|p| lower.starts_with(p))
}

/// TXT/Markdown in Absätze; Kapitel aus Überschriften (`#`, `##`, `###` bzw. „Kapitel …“-Zeilen). Codeblöcke in Markdown
/// bleiben zusammen.
pub fn text_blocks(text: &str, markdown: bool) -> Extracted {
    let mut out = Extracted::default();
    let mut chapter = String::new();
    let mut buf = String::new();
    let mut in_code = false;
    let flush = |buf: &mut String, chapter: &str, out: &mut Extracted| {
        if !buf.trim().is_empty() {
            out.blocks.push(Block { chapter: chapter.to_string(), page: None, text: std::mem::take(buf) });
        }
        buf.clear();
    };
    for line in text.lines() {
        if markdown && line.trim_start().starts_with("```") {
            in_code = !in_code;
            buf.push_str(line);
            buf.push('\n');
            continue;
        }
        let heading = if in_code {
            None
        } else if markdown {
            let t = line.trim_start();
            let hashes = t.chars().take_while(|c| *c == '#').count();
            (1..=3).contains(&hashes).then(|| t[hashes..].trim().trim_end_matches('#').trim().to_string()).filter(|h| !h.is_empty())
        } else if txt_heading(line) {
            Some(line.trim().to_string())
        } else {
            None
        };
        match heading {
            Some(h) => {
                flush(&mut buf, &chapter, &mut out);
                if out.title.is_none() && markdown && line.trim_start().starts_with("# ") {
                    out.title = Some(h.clone());
                }
                chapter = h;
            }
            None => {
                buf.push_str(line);
                buf.push('\n');
            }
        }
    }
    flush(&mut buf, &chapter, &mut out);
    out.lang = guess_lang(&out.blocks.iter().take(40).map(|b| b.text.as_str()).collect::<Vec<_>>().join(" "));
    out
}

/// Sprache nach häufigen Wörtern (Entscheidung 16: Extras in der Sprache des Buchs). `None` = unklar.
pub fn guess_lang(text: &str) -> Option<String> {
    const LANGS: &[(&str, &[&str])] = &[
        ("en", &["the", "and", "of", "to", "is", "in", "that", "it", "with", "for"]),
        ("de", &["der", "die", "und", "das", "ist", "nicht", "ein", "zu", "mit", "sich"]),
        ("fr", &["le", "la", "les", "et", "est", "des", "une", "que", "pas", "dans"]),
        ("es", &["el", "la", "los", "y", "es", "que", "una", "por", "con", "para"]),
        ("it", &["il", "la", "che", "e", "di", "non", "una", "per", "sono", "con"]),
        ("nl", &["de", "het", "en", "een", "is", "niet", "van", "dat", "met", "zijn"]),
    ];
    let words: Vec<String> = text.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).take(4000).map(str::to_lowercase).collect();
    if words.len() < 20 {
        return None;
    }
    let mut best = (0usize, "");
    for (code, list) in LANGS {
        let n = words.iter().filter(|w| list.contains(&w.as_str())).count();
        if n > best.0 {
            best = (n, code);
        }
    }
    (best.0 * 100 / words.len() >= 3).then(|| best.1.to_string())
}

/// Name der Sprache für die Anweisung an das Modell.
pub fn lang_name(code: &str) -> &'static str {
    match code {
        "de" => "German",
        "fr" => "French",
        "es" => "Spanish",
        "it" => "Italian",
        "nl" => "Dutch",
        _ => "English",
    }
}
