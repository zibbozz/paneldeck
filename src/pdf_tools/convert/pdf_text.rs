//! PDF → .txt und .md (Entscheidung E). Die Zeichen samt Position und Größe liefert `pdf-extract` (reines Rust); daraus
//! werden Zeilen und Absätze. Für Markdown gilt eine Heuristik: deutlich größere Schrift → Überschrift (Stufe nach Rang
//! der Größe), Zeilen mit Aufzählungszeichen oder „1.“ → Liste, sonst Absätze; Silbentrennung am Zeilenende wird
//! zusammengezogen. Seitentrenner optional.

use super::super::{pdf_err, Result};

#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct PdfTextOpts {
    /// Seitenbereich (`1-3,5`), leer = alle.
    pub pages: String,
    /// Seitentrenner einfügen (Text: Formfeed-freie Zeile „— Seite n —“, Markdown: `---` + Kommentar).
    pub page_breaks: bool,
}

impl Default for PdfTextOpts {
    fn default() -> Self {
        PdfTextOpts { pages: String::new(), page_breaks: true }
    }
}

/// Ein Zeichen mit Lage (PDF-Koordinaten, y nach oben).
#[derive(Clone, Debug)]
struct Ch {
    x: f64,
    y: f64,
    size: f64,
    end: f64,
    text: String,
}

/// Eine Textzeile.
#[derive(Clone, Debug)]
pub struct Line {
    pub text: String,
    pub size: f64,
    pub y: f64,
    /// Linker Rand der Zeile (für spätere Einrückungs-Erkennung).
    #[allow(dead_code)]
    pub x: f64,
}

#[derive(Default)]
struct Collector {
    pages: Vec<Vec<Ch>>,
}

impl pdf_extract::OutputDev for Collector {
    fn begin_page(&mut self, _n: u32, _mb: &pdf_extract::MediaBox, _art: Option<(f64, f64, f64, f64)>) -> std::result::Result<(), pdf_extract::OutputError> {
        self.pages.push(Vec::new());
        Ok(())
    }
    fn end_page(&mut self) -> std::result::Result<(), pdf_extract::OutputError> {
        Ok(())
    }
    fn output_character(&mut self, trm: &pdf_extract::Transform, width: f64, _spacing: f64, font_size: f64, ch: &str) -> std::result::Result<(), pdf_extract::OutputError> {
        let vx = font_size * trm.m11 + font_size * trm.m21;
        let vy = font_size * trm.m12 + font_size * trm.m22;
        let size = (vx * vy).abs().sqrt();
        let (x, y) = (trm.m31, trm.m32);
        if let Some(p) = self.pages.last_mut() {
            // Grenze gegen riesige Seiten (feindliche PDFs)
            if p.len() < 2_000_000 {
                p.push(Ch { x, y, size, end: x + width * size, text: ch.to_string() });
            }
        }
        Ok(())
    }
    fn begin_word(&mut self) -> std::result::Result<(), pdf_extract::OutputError> {
        Ok(())
    }
    fn end_word(&mut self) -> std::result::Result<(), pdf_extract::OutputError> {
        Ok(())
    }
    fn end_line(&mut self) -> std::result::Result<(), pdf_extract::OutputError> {
        Ok(())
    }
}

/// Zeilen je Seite (nur die gewählten Seiten, 1-basierte Nummern dazu).
pub fn page_lines(doc: &lopdf::Document, pages: &[usize]) -> Result<Vec<(usize, Vec<Line>)>> {
    let mut out = Vec::new();
    for &p in pages {
        let mut c = Collector::default();
        pdf_extract::output_doc_page(doc, &mut c, p as u32).map_err(pdf_err)?;
        let chars = c.pages.pop().unwrap_or_default();
        out.push((p, lines_of(chars)));
    }
    Ok(out)
}

/// Zeichen in Lesereihenfolge zu Zeilen fügen (Zeilenwechsel bei Sprung nach unten/links, Leerzeichen bei Lücke).
fn lines_of(chars: Vec<Ch>) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut cur: Option<(Line, f64, f64)> = None; // (Zeile, letztes Ende, letztes y)
    for c in chars {
        if c.text.trim().is_empty() && c.text != " " {
            continue;
        }
        let new_line = match &cur {
            None => true,
            Some((_, last_end, last_y)) => (c.y - last_y).abs() > c.size.max(1.0) * 0.5 || c.x + c.size < *last_end - c.size * 2.0,
        };
        if new_line {
            if let Some((l, _, _)) = cur.take() {
                lines.push(l);
            }
            cur = Some((Line { text: String::new(), size: c.size, y: c.y, x: c.x }, c.x, c.y));
        }
        let (line, last_end, last_y) = cur.as_mut().expect("line");
        if !line.text.is_empty() && c.x > *last_end + c.size * 0.15 && !line.text.ends_with(' ') && c.text != " " {
            line.text.push(' ');
        }
        if !(c.text == " " && line.text.ends_with(' ')) {
            line.text.push_str(&c.text);
        }
        line.size = line.size.max(c.size);
        *last_end = c.end.max(c.x);
        *last_y = c.y;
    }
    if let Some((l, _, _)) = cur {
        lines.push(l);
    }
    for l in &mut lines {
        l.text = l.text.trim().to_string();
    }
    lines.retain(|l| !l.text.is_empty());
    lines
}

/// PDF → Klartext.
pub fn to_text(doc: &lopdf::Document, o: &PdfTextOpts) -> Result<String> {
    let pages = super::super::parse_pages(&o.pages, doc.get_pages().len())?;
    let mut s = String::new();
    for (p, lines) in page_lines(doc, &pages)? {
        if o.page_breaks && !s.is_empty() {
            s.push_str(&format!("\n— {} {p} —\n\n", super::super::tr("Seite", "Page")));
        }
        let mut last: Option<&Line> = None;
        for l in &lines {
            if let Some(prev) = last {
                // Leerzeile bei großem Abstand (Absatz)
                if prev.y - l.y > prev.size.max(l.size) * 1.9 {
                    s.push('\n');
                }
            }
            s.push_str(&l.text);
            s.push('\n');
            last = Some(l);
        }
    }
    Ok(s)
}

/// PDF → Markdown (Heuristik).
pub fn to_markdown(doc: &lopdf::Document, o: &PdfTextOpts) -> Result<String> {
    let pages = super::super::parse_pages(&o.pages, doc.get_pages().len())?;
    let all = page_lines(doc, &pages)?;
    Ok(markdown_from_lines(&all, o.page_breaks))
}

/// Größen gerundet auf halbe Punkte (Schlüssel für Häufigkeiten).
fn key(size: f64) -> i64 {
    (size * 2.0).round() as i64
}

/// Kern der Markdown-Heuristik (getrennt testbar).
pub fn markdown_from_lines(pages: &[(usize, Vec<Line>)], page_breaks: bool) -> String {
    // Grundschrift = häufigste Größe (nach Zeichen gewichtet)
    let mut hist: std::collections::BTreeMap<i64, usize> = Default::default();
    for (_, lines) in pages {
        for l in lines {
            *hist.entry(key(l.size)).or_default() += l.text.chars().count();
        }
    }
    let body = hist.iter().max_by_key(|(_, n)| **n).map(|(k, _)| *k as f64 / 2.0).unwrap_or(10.0);
    // größere Größen → Überschriftenstufen (größte = #), höchstens 4 Stufen
    let mut bigger: Vec<i64> = hist.keys().copied().filter(|&k| k as f64 / 2.0 >= body * 1.15).collect();
    bigger.sort_unstable_by(|a, b| b.cmp(a));
    bigger.truncate(4);
    let level = |size: f64| bigger.iter().position(|&k| key(size) >= k).map(|i| i + 1);
    let mut out = String::new();
    let mut para = String::new();
    let flush = |para: &mut String, out: &mut String| {
        if !para.is_empty() {
            out.push_str(para.trim());
            out.push_str("\n\n");
            para.clear();
        }
    };
    for (pi, (p, lines)) in pages.iter().enumerate() {
        if page_breaks && pi > 0 {
            flush(&mut para, &mut out);
            out.push_str(&format!("---\n<!-- {} {p} -->\n\n", super::super::tr("Seite", "Page")));
        }
        let mut prev: Option<&Line> = None;
        for l in lines {
            let gap = prev.map(|pr| pr.y - l.y).unwrap_or(0.0);
            if let Some(lv) = level(l.size).filter(|_| l.text.chars().count() <= 200) {
                flush(&mut para, &mut out);
                // Folgezeile einer mehrzeiligen Überschrift gleicher Größe anhängen
                let joined = prev.is_some_and(|pr| level(pr.size) == Some(lv) && gap < l.size * 1.6) && out.ends_with("\n\n") && out.trim_end().rsplit('\n').next().is_some_and(|x| x.starts_with('#'));
                if joined {
                    let t = out.trim_end().to_string();
                    out = format!("{t} {}\n\n", escape(&l.text));
                } else {
                    out.push_str(&format!("{} {}\n\n", "#".repeat(lv), escape(&l.text)));
                }
                prev = Some(l);
                continue;
            }
            if let Some(item) = list_item(&l.text) {
                flush(&mut para, &mut out);
                out.push_str(&item);
                out.push('\n');
                prev = Some(l);
                continue;
            }
            let new_para = prev.is_none_or(|pr| gap > pr.size.max(l.size) * 1.9 || level(pr.size).is_some() || list_item(&pr.text).is_some());
            if new_para {
                flush(&mut para, &mut out);
                if prev.is_some_and(|pr| list_item(&pr.text).is_some()) && !out.ends_with("\n\n") {
                    out.push('\n');
                }
            }
            let text = escape(&l.text);
            if para.is_empty() {
                para.push_str(&text);
            } else if para.ends_with('-') && text.chars().next().is_some_and(|c| c.is_lowercase()) {
                para.pop();
                para.push_str(&text);
            } else {
                para.push(' ');
                para.push_str(&text);
            }
            prev = Some(l);
        }
        flush(&mut para, &mut out);
    }
    let out = out.trim_end().to_string();
    if out.is_empty() { out } else { out + "\n" }
}

/// Zeile als Markdown-Listeneintrag, wenn sie mit einem Aufzählungszeichen oder „1.“/„1)“ beginnt.
fn list_item(t: &str) -> Option<String> {
    let mut ch = t.chars();
    let first = ch.next()?;
    if matches!(first, '•' | '◦' | '▪' | '‣' | '–' | '-' | '*' | '·' | '\u{f0b7}' | '■' | '□') {
        let rest = ch.as_str().trim_start();
        if !rest.is_empty() && (t.chars().nth(1).is_some_and(char::is_whitespace) || first != '-') {
            return Some(format!("- {}", escape(rest)));
        }
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if (1..=3).contains(&digits) {
        let after = &t[digits..];
        if (after.starts_with(". ") || after.starts_with(") ")) && after.len() > 2 {
            return Some(format!("{}. {}", &t[..digits], escape(after[2..].trim_start())));
        }
    }
    None
}

/// Zeichen, die Markdown sonst als Auszeichnung läse, schützen (nur am Zeilenanfang und `*`/`_`/`` ` ``).
fn escape(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    for (i, c) in t.chars().enumerate() {
        if matches!(c, '*' | '_' | '`' | '\\') || (i == 0 && matches!(c, '#' | '>' | '|')) {
            s.push('\\');
        }
        s.push(c);
    }
    s
}
