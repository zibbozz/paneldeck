//! Text/Markdown → PDF mit eigenem Satz (Entscheidung E): Überschriften, Absätze, Listen, Code, einfache Tabellen,
//! Zitate, Links; mitgelieferte Schrift (eingebettet als Teilmenge), Format, Ränder und Seitenzahlen wählbar.
//! Fett wird über Kontur (Render-Modus 2), kursiv über Scherung gesetzt – die Ubuntu-Schrift gibt es nur in einem Schnitt.

use super::super::font::{hex, Face, PdfFont};
use super::super::markdown::{self, Block, Span, Style};
use super::super::{set_info, Result};
use super::PageSize;
use lopdf::{dictionary, Document, Object, Stream};
use std::fmt::Write as _;

/// Optionen für Text/Markdown → PDF.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct TextOpts {
    pub page: PageSize,
    /// Querformat.
    pub landscape: bool,
    /// Ränder in Millimetern.
    pub margin_mm: f32,
    /// Grundschriftgröße in Punkt.
    pub font_size: f32,
    /// Seitenzahlen „n / N“ unten mittig.
    pub page_numbers: bool,
    /// Markdown auswerten (sonst Klartext in Festbreitenschrift). `None` = nach Endung (.md/.markdown).
    pub markdown: Option<bool>,
}

impl Default for TextOpts {
    fn default() -> Self {
        TextOpts { page: PageSize::A4, landscape: false, margin_mm: 20.0, font_size: 11.0, page_numbers: true, markdown: None }
    }
}

/// Ergebnis: PDF-Bytes und Hinweise.
pub struct TextPdf {
    pub bytes: Vec<u8>,
    pub pages: usize,
    pub notes: Vec<String>,
}

const LINK: (f32, f32, f32) = (0.10, 0.33, 0.80);
const GRAY: (f32, f32, f32) = (0.40, 0.40, 0.40);
const BLACK: (f32, f32, f32) = (0.0, 0.0, 0.0);

/// Ein gesetztes Wortstück.
#[derive(Clone)]
struct Piece {
    text: String,
    style: Style,
    size: f32,
    w: f32,
    /// Leerzeichen davor.
    space_before: bool,
}

struct Page {
    content: String,
    links: Vec<([f32; 4], String)>,
}

struct Layout {
    sans: PdfFont,
    mono: PdfFont,
    w: f32,
    h: f32,
    margin: f32,
    base: f32,
    plain: bool,
    pages: Vec<Page>,
    y: f32,
}

impl Layout {
    fn page(&mut self) -> &mut Page {
        if self.pages.is_empty() {
            self.new_page();
        }
        self.pages.last_mut().expect("page")
    }

    fn new_page(&mut self) {
        self.pages.push(Page { content: String::new(), links: Vec::new() });
        self.y = self.h - self.margin;
    }

    fn bottom(&self) -> f32 {
        self.margin + if self.base > 0.0 { self.base * 1.6 } else { 0.0 }
    }

    /// Platz für `need` Punkt; sonst neue Seite.
    fn ensure(&mut self, need: f32) {
        if self.pages.is_empty() || self.y - need < self.bottom() {
            self.new_page();
        }
    }

    fn font_for(&self, s: &Style) -> (&PdfFont, &'static str) {
        if s.code { (&self.mono, "F2") } else { (&self.sans, "F1") }
    }

    fn measure(&self, text: &str, s: &Style, size: f32) -> f32 {
        self.font_for(s).0.width(text, size)
    }

    /// Textstücke in Wörter zerlegen (Leerzeichen trennen, `\n` = harter Umbruch als eigenes Stück).
    fn pieces(&self, spans: &[Span], size: f32) -> Vec<Piece> {
        let mut out = Vec::new();
        let mut pending_space = false;
        for sp in spans {
            let sz = if sp.style.code { size * 0.92 } else { size };
            let mut word = String::new();
            let mut flush = |word: &mut String, out: &mut Vec<Piece>, pending: &mut bool| {
                if !word.is_empty() {
                    let w = self.measure(word, &sp.style, sz);
                    out.push(Piece { text: std::mem::take(word), style: sp.style.clone(), size: sz, w, space_before: *pending });
                    *pending = false;
                }
            };
            for c in sp.text.chars() {
                if c == '\n' {
                    flush(&mut word, &mut out, &mut pending_space);
                    out.push(Piece { text: "\n".into(), style: sp.style.clone(), size: sz, w: 0.0, space_before: false });
                } else if c.is_whitespace() {
                    flush(&mut word, &mut out, &mut pending_space);
                    pending_space = true;
                } else {
                    word.push(c);
                }
            }
            flush(&mut word, &mut out, &mut pending_space);
        }
        out
    }

    /// Wörter in Zeilen der Breite `width` umbrechen (zu lange Wörter werden zeichenweise geteilt).
    fn wrap(&self, pieces: Vec<Piece>, width: f32) -> Vec<Vec<Piece>> {
        let mut lines: Vec<Vec<Piece>> = vec![Vec::new()];
        let mut cur_w = 0.0f32;
        for mut p in pieces {
            if p.text == "\n" {
                lines.push(Vec::new());
                cur_w = 0.0;
                continue;
            }
            let space = if p.space_before && !lines.last().is_some_and(|l| l.is_empty()) { self.sans.width(" ", p.size) } else { 0.0 };
            if cur_w + space + p.w <= width || lines.last().is_some_and(|l| l.is_empty()) && p.w <= width {
                cur_w += space + p.w;
                lines.last_mut().expect("line").push(p);
                continue;
            }
            if p.w <= width {
                lines.push(Vec::new());
                p.space_before = false;
                cur_w = p.w;
                lines.last_mut().expect("line").push(p);
                continue;
            }
            // Wort länger als die Zeile: zeichenweise teilen
            if !lines.last().is_some_and(|l| l.is_empty()) {
                lines.push(Vec::new());
            }
            let mut part = String::new();
            for c in p.text.chars() {
                let mut test = part.clone();
                test.push(c);
                if !part.is_empty() && self.measure(&test, &p.style, p.size) > width {
                    let w = self.measure(&part, &p.style, p.size);
                    lines.last_mut().expect("line").push(Piece { text: std::mem::take(&mut part), style: p.style.clone(), size: p.size, w, space_before: false });
                    lines.push(Vec::new());
                }
                part.push(c);
            }
            let w = self.measure(&part, &p.style, p.size);
            cur_w = w;
            lines.last_mut().expect("line").push(Piece { text: part, style: p.style.clone(), size: p.size, w, space_before: false });
        }
        if lines.last().is_some_and(|l| l.is_empty()) && lines.len() > 1 {
            lines.pop();
        }
        lines
    }

    /// Eine Zeile an `x`/Grundlinie `y` setzen.
    fn draw_line(&mut self, line: &[Piece], x: f32, y: f32, color: (f32, f32, f32)) {
        let mut cx = x;
        for p in line {
            if p.space_before {
                cx += self.sans.width(" ", p.size);
            }
            let col = if p.style.link.is_some() { LINK } else { color };
            let (font_name, encoded) = if p.style.code { ("F2", self.mono.encode(&p.text)) } else { ("F1", self.sans.encode(&p.text)) };
            let mut s = String::new();
            let _ = write!(s, "BT /{font_name} {:.2} Tf {:.3} {:.3} {:.3} rg ", p.size, col.0, col.1, col.2);
            if p.style.bold {
                let _ = write!(s, "2 Tr {:.3} w {:.3} {:.3} {:.3} RG ", p.size * 0.035, col.0, col.1, col.2);
            }
            let skew = if p.style.italic { 0.21 } else { 0.0 };
            let _ = write!(s, "1 0 {skew:.2} 1 {cx:.2} {y:.2} Tm {} Tj ET\n", hex(&encoded));
            if p.style.strike {
                let sy = y + p.size * 0.3;
                let _ = write!(s, "{:.3} {:.3} {:.3} RG {:.2} w {cx:.2} {sy:.2} m {:.2} {sy:.2} l S\n", col.0, col.1, col.2, p.size * 0.06, cx + p.w);
            }
            if let Some(url) = &p.style.link {
                let uy = y - p.size * 0.12;
                let _ = write!(s, "{:.3} {:.3} {:.3} RG 0.5 w {cx:.2} {uy:.2} m {:.2} {uy:.2} l S\n", col.0, col.1, col.2, cx + p.w);
                let rect = [cx, y + self.sans.descent(p.size), cx + p.w, y + self.sans.ascent(p.size)];
                self.page().links.push((rect, url.clone()));
            }
            if p.style.code && !self.plain {
                // heller Kasten hinter Inline-Code
                let bg = format!("q 0.93 0.93 0.93 rg {:.2} {:.2} {:.2} {:.2} re f Q\n", cx - 1.0, y + self.mono.descent(p.size) - 0.5, p.w + 2.0, p.size * 1.15);
                self.page().content.push_str(&bg);
            }
            self.page().content.push_str(&s);
            cx += p.w;
        }
    }

    /// Absatz-artigen Block setzen.
    fn flow(&mut self, spans: &[Span], size: f32, x: f32, width: f32, color: (f32, f32, f32), lead: f32) {
        let pieces = self.pieces(spans, size);
        let lines = self.wrap(pieces, width);
        for line in lines {
            let lh = line.iter().map(|p| p.size).fold(size, f32::max) * lead;
            self.ensure(lh);
            self.y -= lh;
            let base = self.y + lh * 0.25;
            self.draw_line(&line, x, base, color);
        }
    }

    fn rule(&mut self, x0: f32, x1: f32, gray: f32, width: f32) {
        let y = self.y;
        let s = format!("q {gray:.2} G {width:.2} w {x0:.2} {y:.2} m {x1:.2} {y:.2} l S Q\n");
        self.page().content.push_str(&s);
    }

    fn block(&mut self, b: &Block) {
        let (left, right) = (self.margin, self.w - self.margin);
        let width = right - left;
        let base = self.base;
        match b {
            Block::Heading { level, spans } => {
                let size = base * [2.0, 1.6, 1.35, 1.15, 1.0, 0.92][(*level as usize).clamp(1, 6) - 1];
                let mut spans = spans.clone();
                for s in &mut spans {
                    s.style.bold = true;
                }
                // Überschrift nicht allein am Seitenende
                self.ensure(size * 3.5);
                self.y -= size * 0.6;
                self.flow(&spans, size, left, width, BLACK, 1.25);
                if *level <= 2 {
                    self.y -= size * 0.2;
                    self.rule(left, right, 0.75, 0.6);
                }
                self.y -= size * 0.35;
            }
            Block::Para(spans) => {
                self.flow(spans, base, left, width, BLACK, 1.4);
                self.y -= base * 0.6;
            }
            Block::Quote(spans) => {
                let top = self.y;
                let start_page = self.pages.len();
                self.flow(spans, base, left + 14.0, width - 14.0, GRAY, 1.4);
                if self.pages.len() == start_page {
                    let s = format!("q 0.75 G 2 w {:.2} {:.2} m {:.2} {:.2} l S Q\n", left + 4.0, top - 2.0, left + 4.0, self.y + 2.0);
                    self.page().content.push_str(&s);
                }
                self.y -= base * 0.6;
            }
            Block::Item { depth, marker, spans } => {
                let indent = left + 6.0 + *depth as f32 * 18.0;
                let text_x = indent + 14.0 + if marker.len() > 3 { 6.0 } else { 0.0 };
                let pieces = self.pieces(spans, base);
                let lines = self.wrap(pieces, right - text_x);
                for (k, line) in lines.iter().enumerate() {
                    let lh = base * 1.4;
                    self.ensure(lh);
                    self.y -= lh;
                    let bl = self.y + lh * 0.25;
                    if k == 0 {
                        let m = vec![Piece { text: marker.clone(), style: Style::default(), size: base, w: self.sans.width(marker, base), space_before: false }];
                        self.draw_line(&m, indent, bl, BLACK);
                    }
                    self.draw_line(line, text_x, bl, BLACK);
                }
                self.y -= base * 0.25;
            }
            Block::Code(lines) => {
                let size = if self.plain { base * 0.92 } else { base * 0.88 };
                let lh = size * 1.35;
                let style = Style { code: true, ..Style::default() };
                let pad = if self.plain { 0.0 } else { 6.0 };
                self.y -= pad / 2.0;
                for raw in lines {
                    let text = raw.replace('\t', "    ");
                    let pieces = if text.is_empty() { Vec::new() } else { vec![Piece { w: self.mono.width(&text, size), text, style: style.clone(), size, space_before: false }] };
                    let wrapped = if pieces.is_empty() { vec![Vec::new()] } else { self.wrap(pieces, width - 2.0 * pad) };
                    for line in wrapped {
                        self.ensure(lh);
                        self.y -= lh;
                        if !self.plain {
                            let bg = format!("q 0.95 0.95 0.95 rg {left:.2} {:.2} {width:.2} {lh:.2} re f Q\n", self.y);
                            self.page().content.push_str(&bg);
                        }
                        let bl = self.y + lh * 0.28;
                        let line: Vec<Piece> = line.into_iter().map(|mut p| {
                            p.style = Style::default();
                            p.style.code = true;
                            p
                        }).collect();
                        // Inline-Code-Kasten nicht doppelt zeichnen: im Block direkt setzen
                        let plain_before = self.plain;
                        self.plain = true;
                        self.draw_line(&line, left + pad, bl, BLACK);
                        self.plain = plain_before;
                    }
                }
                self.y -= if self.plain { 0.0 } else { base * 0.8 };
            }
            Block::Table(rows) => self.table(rows, left, width),
            Block::Rule => {
                self.ensure(base);
                self.y -= base * 0.6;
                self.rule(left, right, 0.6, 0.8);
                self.y -= base * 0.6;
            }
            Block::PageBreak => self.new_page(),
        }
    }

    fn table(&mut self, rows: &[Vec<Vec<Span>>], left: f32, width: f32) {
        let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if cols == 0 {
            return;
        }
        let size = self.base * 0.92;
        let pad = 4.0;
        // natürliche Breite je Spalte (längste Zelle), dann auf die Seitenbreite verteilen
        let mut natural = vec![20.0f32; cols];
        for r in rows {
            for (c, cell) in r.iter().enumerate() {
                let w: f32 = self.pieces(cell, size).iter().map(|p| p.w + self.sans.width(" ", size)).sum::<f32>() + 2.0 * pad;
                natural[c] = natural[c].max(w.min(width));
            }
        }
        let total: f32 = natural.iter().sum();
        let widths: Vec<f32> = if total <= width { natural.clone() } else { natural.iter().map(|w| (w / total * width).max(24.0)).collect() };
        for (ri, r) in rows.iter().enumerate() {
            let mut cells = Vec::new();
            for c in 0..cols {
                let mut spans = r.get(c).cloned().unwrap_or_default();
                if ri == 0 {
                    for s in &mut spans {
                        s.style.bold = true;
                    }
                }
                let pieces = self.pieces(&spans, size);
                cells.push(self.wrap(pieces, widths[c] - 2.0 * pad));
            }
            let lh = size * 1.35;
            let rh = cells.iter().map(|c| c.len().max(1)).max().unwrap_or(1) as f32 * lh + 2.0 * pad;
            self.ensure(rh);
            let top = self.y;
            self.y -= rh;
            let mut x = left;
            let mut s = String::new();
            if ri == 0 {
                let tw: f32 = widths.iter().sum();
                let _ = write!(s, "q 0.92 0.92 0.92 rg {left:.2} {:.2} {tw:.2} {rh:.2} re f Q\n", self.y);
            }
            for w in &widths {
                let _ = write!(s, "q 0.7 G 0.5 w {x:.2} {:.2} {w:.2} {rh:.2} re S Q\n", self.y);
                x += w;
            }
            self.page().content.push_str(&s);
            let mut x = left;
            for (c, lines) in cells.iter().enumerate() {
                let mut ly = top - pad;
                for line in lines {
                    ly -= lh;
                    self.draw_line(line, x + pad, ly + lh * 0.28, BLACK);
                }
                x += widths[c];
            }
        }
        self.y -= self.base * 0.8;
    }
}

/// Text oder Markdown als PDF setzen.
pub fn text_to_pdf(src: &str, markdown: bool, o: &TextOpts) -> Result<TextPdf> {
    let blocks = if markdown { markdown::parse(src) } else { markdown::plain(src) };
    let (mut w, mut h) = o.page.points();
    if o.landscape {
        std::mem::swap(&mut w, &mut h);
    }
    let base = o.font_size.clamp(6.0, 36.0);
    let margin = (o.margin_mm.clamp(0.0, 60.0) * 72.0 / 25.4).min(w / 3.0);
    let mut lay = Layout { sans: PdfFont::new(Face::Sans), mono: PdfFont::new(Face::Mono), w, h, margin, base, plain: !markdown, pages: Vec::new(), y: h - margin };
    for b in &blocks {
        lay.block(b);
        if lay.pages.len() > super::super::MAX_PAGES {
            return super::super::err("Zu viele Seiten", "Too many pages");
        }
    }
    if lay.pages.is_empty() {
        lay.new_page();
    }
    let n = lay.pages.len();
    if o.page_numbers {
        for i in 0..n {
            let label = format!("{} / {n}", i + 1);
            let size = base * 0.8;
            let tw = lay.sans.width(&label, size);
            let enc = lay.sans.encode(&label);
            let s = format!("BT /F1 {size:.2} Tf 0.4 0.4 0.4 rg {:.2} {:.2} Td {} Tj ET\n", (w - tw) / 2.0, margin * 0.5, hex(&enc));
            lay.pages[i].content.push_str(&s);
        }
    }
    let title = blocks.iter().find_map(|b| match b {
        Block::Heading { spans, .. } => Some(markdown::spans_text(spans)),
        _ => None,
    });
    let mut notes = Vec::new();
    let missing = lay.sans.missing() + lay.mono.missing();
    if missing > 0 {
        notes.push(format!("{missing} {}", super::super::tr("Zeichen fehlen in der Schrift und wurden als „?“ gesetzt", "characters are missing in the font and were set as “?”")));
    }
    let bytes = build(lay, w, h, title.as_deref())?;
    Ok(TextPdf { bytes, pages: n, notes })
}

fn build(lay: Layout, w: f32, h: f32, title: Option<&str>) -> Result<Vec<u8>> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut fonts = lopdf::Dictionary::new();
    fonts.set("F1", lay.sans.embed(&mut doc)?);
    if lay.mono.used() {
        fonts.set("F2", lay.mono.embed(&mut doc)?);
    }
    let res = doc.add_object(dictionary! { "Font" => fonts });
    let mut kids = Vec::new();
    for p in lay.pages {
        let mut st = Stream::new(dictionary! {}, p.content.into_bytes());
        let _ = st.compress();
        let cid = doc.add_object(st);
        let mut page = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), Object::Real(w), Object::Real(h)],
            "Contents" => cid,
            "Resources" => res,
        };
        let annots: Vec<Object> = p
            .links
            .into_iter()
            .map(|(r, url)| {
                Object::Reference(doc.add_object(dictionary! {
                    "Type" => "Annot",
                    "Subtype" => "Link",
                    "Rect" => r.iter().map(|&v| Object::Real(v)).collect::<Vec<_>>(),
                    "Border" => vec![0.into(), 0.into(), 0.into()],
                    "A" => dictionary! { "S" => "URI", "URI" => Object::string_literal(url) },
                }))
            })
            .collect();
        if !annots.is_empty() {
            page.set("Annots", annots);
        }
        kids.push(Object::Reference(doc.add_object(page)));
    }
    let count = kids.len() as i64;
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    set_info(&mut doc, title);
    super::super::save_pdf(&mut doc, false)
}
