//! GitHub-Markdown mit comrak (#526, 3.11.0): CommonMark + GitHub-Erweiterungen (Tabellen, Aufgabenlisten,
//! Durchgestrichen, Fußnoten, Hinweisboxen `> [!NOTE]`, Autolinks auch für nackte `www.`-Adressen, Emoji-Kürzel `:smile:`),
//! Formeln (`$…$`, `$$…$$`, `` $`…`$ ``, ```` ```math ````, dazu `\(…\)`/`\[…\]` wie in KI-Antworten) und Mermaid-Blöcke.
//! Das Ergebnis ist derselbe AST ([`Doc`]) wie beim eigenen Parser, zusätzlich mit Quellzeilen je Block
//! ([`Doc::lines`]) für das mitlaufende Scrollen der Markdown-Ansicht.
//!
//! Grenzen gegen fremde Dateien: [`MAX_MATH`] Formeln und [`MAX_DIAGRAMS`] Diagramme werden als solche erkannt, weitere
//! bleiben Quelltext; tiefe Verschachtelung wird ab [`MAX_DEPTH`] zu Text.

use super::parse::{Align, AlertKind, Block, Doc, Footnote, Inline, ListItem};
use comrak::nodes::{AstNode, ListType, NodeValue, TableAlignment};
use comrak::{Arena, Options, parse_document};
use std::collections::HashMap;

/// Höchstens so viele Formeln werden gezeichnet (der Rest bleibt Quelltext).
pub const MAX_MATH: usize = 1000;
/// Höchstens so viele Mermaid-Diagramme.
pub const MAX_DIAGRAMS: usize = 200;
/// Tiefer verschachtelte Blöcke/Inlines werden als Text gezeigt.
pub const MAX_DEPTH: usize = 48;

/// Schalter des Parsers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GfmOpts {
    /// `:smile:` → 😄.
    pub emoji: bool,
    /// Formeln erkennen (sonst bleiben `$` und Co. Text).
    pub math: bool,
    /// Mermaid-Blöcke erkennen (sonst Codeblock).
    pub mermaid: bool,
}

impl Default for GfmOpts {
    fn default() -> Self {
        GfmOpts { emoji: true, math: true, mermaid: true }
    }
}

fn options(o: &GfmOpts) -> Options<'static> {
    let mut opt = Options::default();
    opt.extension.strikethrough = true;
    opt.extension.table = true;
    opt.extension.autolink = true;
    opt.extension.tasklist = true;
    opt.extension.footnotes = true;
    opt.extension.alerts = true;
    opt.extension.math_dollars = o.math;
    opt.extension.math_code = o.math;
    opt.extension.shortcodes = o.emoji;
    opt
}

/// `\(…\)` und `\[…\]` (Schreibweise von ChatGPT/Claude) vor dem Parsen in `$…$` bzw. `$$…$$` umschreiben – außerhalb von
/// Code (Zäune, eingerückte Blöcke und Code-Spans bleiben unberührt). Nur Paare in derselben Zeile bzw. bei `\[` auch über
/// Zeilen hinweg, wenn `\]` später folgt.
pub fn rewrite_tex_delims(src: &str) -> String {
    if !src.contains("\\(") && !src.contains("\\[") {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len() + 16);
    let mut fence: Option<(char, usize)> = None;
    let mut in_display = false;
    for line in src.split_inclusive('\n') {
        let t = line.trim_start();
        let indent = line.len() - t.len();
        // Zäune erkennen
        let fc = t.chars().next().filter(|c| *c == '`' || *c == '~');
        if let Some(c) = fc {
            let n = t.chars().take_while(|x| *x == c).count();
            if n >= 3 && indent < 4 {
                match fence {
                    None => fence = Some((c, n)),
                    Some((fc0, n0)) if fc0 == c && n >= n0 && t[n..].trim().is_empty() => fence = None,
                    _ => {}
                }
                out.push_str(line);
                continue;
            }
        }
        if fence.is_some() || (indent >= 4 && !in_display && !t.is_empty()) {
            out.push_str(line);
            continue;
        }
        // Zeile Zeichen für Zeichen, Code-Spans auslassen.
        let b: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            if c == '`' {
                let n = b[i..].iter().take_while(|x| **x == '`').count();
                // passendes Ende suchen
                let mut j = i + n;
                let mut end = None;
                while j < b.len() {
                    if b[j] == '`' {
                        let m = b[j..].iter().take_while(|x| **x == '`').count();
                        if m == n {
                            end = Some(j + m);
                            break;
                        }
                        j += m;
                    } else {
                        j += 1;
                    }
                }
                let stop = end.unwrap_or(i + n);
                out.extend(&b[i..stop]);
                i = stop;
                continue;
            }
            if c == '\\' && i + 1 < b.len() {
                let d = b[i + 1];
                if d == '(' && !in_display {
                    // Ende in derselben Zeile?
                    if let Some(k) = (i + 2..b.len().saturating_sub(1)).find(|&k| b[k] == '\\' && b[k + 1] == ')') {
                        out.push('$');
                        out.extend(&b[i + 2..k]);
                        out.push('$');
                        i = k + 2;
                        continue;
                    }
                } else if d == '[' && !in_display {
                    out.push_str("$$");
                    in_display = true;
                    i += 2;
                    continue;
                } else if d == ']' && in_display {
                    out.push_str("$$");
                    in_display = false;
                    i += 2;
                    continue;
                } else if d == '\\' {
                    out.push('\\');
                    out.push('\\');
                    i += 2;
                    continue;
                }
            }
            out.push(c);
            i += 1;
        }
    }
    out
}

/// Markdown lesen.
pub fn parse(src: &str, o: &GfmOpts) -> Doc {
    let src = if o.math { rewrite_tex_delims(src) } else { src.to_string() };
    let arena = Arena::new();
    let root = parse_document(&arena, &src, &options(o));
    let mut cv = Conv { o: *o, math: 0, diagrams: 0, notes: HashMap::new(), defs: Vec::new() };
    let mut blocks = Vec::new();
    let mut lines = Vec::new();
    for ch in root.children() {
        let (first, last) = {
            let d = ch.data.borrow();
            (d.sourcepos.start.line, d.sourcepos.end.line.max(d.sourcepos.start.line))
        };
        if let NodeValue::FootnoteDefinition(fd) = &ch.data.borrow().value {
            let label = fd.name.clone();
            let inner = cv.blocks(ch, 1);
            cv.defs.push(Footnote { label, blocks: inner });
            continue;
        }
        if let Some(b) = cv.block(ch, 0) {
            blocks.push(b);
            lines.push((first, last));
        }
    }
    if !cv.defs.is_empty() {
        // In der Reihenfolge der ersten Verweise; nie verwiesene ans Ende.
        let mut defs = std::mem::take(&mut cv.defs);
        defs.sort_by_key(|f| cv.notes.get(&f.label).copied().unwrap_or(usize::MAX));
        let last = lines.last().map(|l: &(usize, usize)| l.1).unwrap_or(1);
        blocks.push(Block::Footnotes(defs));
        lines.push((last, last));
    }
    Doc { blocks, lines }
}

struct Conv {
    o: GfmOpts,
    math: usize,
    diagrams: usize,
    /// Fußnote → laufende Nummer (Reihenfolge der ersten Verweise).
    notes: HashMap<String, usize>,
    defs: Vec<Footnote>,
}

impl Conv {
    fn blocks<'a>(&mut self, node: &'a AstNode<'a>, depth: usize) -> Vec<Block> {
        node.children().filter_map(|c| self.block(c, depth)).collect()
    }

    fn block<'a>(&mut self, node: &'a AstNode<'a>, depth: usize) -> Option<Block> {
        if depth > MAX_DEPTH {
            return Some(Block::Paragraph(vec![Inline::Text(plain_text(node))]));
        }
        let value = node.data.borrow().value.clone();
        Some(match value {
            NodeValue::Paragraph => {
                let inl = self.inlines(node, depth);
                // Nur eine abgesetzte Formel im Absatz → Formelblock.
                let meaningful: Vec<&Inline> = inl.iter().filter(|i| !matches!(i, Inline::SoftBreak | Inline::HardBreak) && !matches!(i, Inline::Text(t) if t.trim().is_empty())).collect();
                if let [Inline::Math(t)] = meaningful.as_slice()
                    && is_display_math_para(node)
                {
                    return Some(Block::Math(t.clone()));
                }
                Block::Paragraph(inl)
            }
            NodeValue::Heading(h) => Block::Heading { level: h.level.clamp(1, 6), inlines: self.inlines(node, depth) },
            NodeValue::ThematicBreak(_) => Block::Rule,
            NodeValue::CodeBlock(cb) => {
                let info = cb.info.trim().to_string();
                let word = info.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
                let code = cb.literal.strip_suffix('\n').unwrap_or(&cb.literal).to_string();
                if word == "math" && self.o.math && self.math < MAX_MATH {
                    self.math += 1;
                    Block::Math(code)
                } else if word == "mermaid" && self.o.mermaid && self.diagrams < MAX_DIAGRAMS {
                    self.diagrams += 1;
                    Block::Mermaid(code)
                } else {
                    Block::CodeBlock { lang: info, code }
                }
            }
            NodeValue::HtmlBlock(h) => Block::Html(h.literal.trim_end().to_string()),
            NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) => Block::Quote(self.blocks(node, depth + 1)),
            NodeValue::Alert(a) => {
                use comrak::nodes::AlertType as A;
                let kind = match a.alert_type {
                    A::Note => AlertKind::Note,
                    A::Tip => AlertKind::Tip,
                    A::Important => AlertKind::Important,
                    A::Warning => AlertKind::Warning,
                    A::Caution => AlertKind::Caution,
                    // spätere Arten (die Aufzählung ist offen): wie eine Notiz
                    _ => AlertKind::Note,
                };
                Block::Alert { kind, blocks: self.blocks(node, depth + 1) }
            }
            NodeValue::List(l) => {
                let ordered = l.list_type == ListType::Ordered;
                let items = node
                    .children()
                    .map(|it| {
                        let task = match &it.data.borrow().value {
                            NodeValue::TaskItem(t) => Some(task_checked(t)),
                            _ => None,
                        };
                        ListItem { task, blocks: self.blocks(it, depth + 1) }
                    })
                    .collect();
                Block::List { ordered, start: l.start as u64, items }
            }
            NodeValue::Table(t) => {
                let align = t
                    .alignments
                    .iter()
                    .map(|a| match a {
                        TableAlignment::Left => Align::Left,
                        TableAlignment::Center => Align::Center,
                        TableAlignment::Right => Align::Right,
                        TableAlignment::None => Align::None,
                    })
                    .collect();
                let mut header = Vec::new();
                let mut rows = Vec::new();
                for (i, row) in node.children().enumerate() {
                    let cells: Vec<Vec<Inline>> = row.children().map(|c| self.inlines(c, depth + 1)).collect();
                    let is_head = matches!(row.data.borrow().value, NodeValue::TableRow(ref r) if r.header);
                    if i == 0 && is_head {
                        header = cells;
                    } else {
                        rows.push(cells);
                    }
                }
                Block::Table { align, header, rows }
            }
            NodeValue::FootnoteDefinition(fd) => {
                let inner = self.blocks(node, depth + 1);
                self.defs.push(Footnote { label: fd.name.clone(), blocks: inner });
                return None;
            }
            NodeValue::FrontMatter(f) => Block::CodeBlock { lang: "yaml".into(), code: f.trim().trim_matches('-').trim().to_string() },
            // Alles andere (Definitionslisten …): Inhalt als Blöcke.
            _ => {
                let inner = self.blocks(node, depth + 1);
                if inner.is_empty() {
                    return None;
                }
                Block::Quote(inner)
            }
        })
    }

    fn inlines<'a>(&mut self, node: &'a AstNode<'a>, depth: usize) -> Vec<Inline> {
        let mut out: Vec<Inline> = Vec::new();
        for c in node.children() {
            self.inline(c, depth + 1, &mut out);
        }
        merge_text(out)
    }

    fn inline<'a>(&mut self, node: &'a AstNode<'a>, depth: usize, out: &mut Vec<Inline>) {
        if depth > MAX_DEPTH {
            out.push(Inline::Text(plain_text(node)));
            return;
        }
        let value = node.data.borrow().value.clone();
        match value {
            NodeValue::Text(t) => out.push(Inline::Text(t.to_string())),
            NodeValue::SoftBreak => out.push(Inline::SoftBreak),
            NodeValue::LineBreak => out.push(Inline::HardBreak),
            NodeValue::Code(c) => out.push(Inline::Code(c.literal.to_string())),
            NodeValue::HtmlInline(h) => out.push(Inline::Html(h.to_string())),
            NodeValue::Emph(_) => out.push(Inline::Italic(self.inlines(node, depth))),
            NodeValue::Strong(_) => out.push(Inline::Bold(self.inlines(node, depth))),
            NodeValue::Strikethrough(_) => out.push(Inline::Strike(self.inlines(node, depth))),
            NodeValue::Link(l) => out.push(Inline::Link { text: self.inlines(node, depth), url: l.url.to_string() }),
            NodeValue::Image(l) => out.push(Inline::Image { alt: plain_text(node), url: l.url.to_string() }),
            NodeValue::ShortCode(s) => out.push(Inline::Text(s.emoji.to_string())),
            NodeValue::Math(m) => {
                if self.math < MAX_MATH {
                    self.math += 1;
                    out.push(Inline::Math(m.literal.to_string()));
                } else {
                    out.push(Inline::Code(m.literal.to_string()));
                }
            }
            NodeValue::FootnoteReference(f) => {
                let next = self.notes.len() + 1;
                let n = *self.notes.entry(f.name.to_string()).or_insert(next);
                out.push(Inline::FootnoteRef { label: f.name.to_string(), n });
            }
            // Hoch-/Tiefgestellt, Unterstrichen, Escapes …: Inhalt übernehmen.
            _ => {
                let inner = self.inlines(node, depth);
                out.extend(inner);
            }
        }
    }
}

fn task_checked(t: &comrak::nodes::NodeTaskItem) -> bool {
    t.symbol.is_some_and(|c| c != ' ')
}

/// Besteht der Absatz nur aus einer `$$…$$`-Formel (abgesetzt)?
fn is_display_math_para<'a>(node: &'a AstNode<'a>) -> bool {
    node.children().any(|c| matches!(&c.data.borrow().value, NodeValue::Math(m) if m.display_math))
}

/// Reiner Text eines Teilbaums (Alternativtext von Bildern, zu tiefe Verschachtelung).
fn plain_text<'a>(node: &'a AstNode<'a>) -> String {
    let mut s = String::new();
    for d in node.descendants() {
        match &d.data.borrow().value {
            NodeValue::Text(t) => s.push_str(t),
            NodeValue::Code(c) => s.push_str(&c.literal),
            NodeValue::SoftBreak | NodeValue::LineBreak => s.push(' '),
            NodeValue::ShortCode(c) => s.push_str(&c.emoji),
            NodeValue::Math(m) => s.push_str(&m.literal),
            _ => {}
        }
    }
    s
}

/// Benachbarte Text-Stücke zusammenfassen.
fn merge_text(v: Vec<Inline>) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::with_capacity(v.len());
    for i in v {
        if let Inline::Text(t) = &i
            && let Some(Inline::Text(prev)) = out.last_mut()
        {
            prev.push_str(t);
            continue;
        }
        out.push(i);
    }
    out
}

/// Farb-Chip wie bei GitHub: Inline-Code, der nur eine Farbe ist (`#rgb`, `#rrggbb`, `rgb(r, g, b)`, `hsl(h, s%, l%)`).
pub fn color_chip(code: &str) -> Option<[u8; 3]> {
    let s = code.trim();
    if let Some(h) = s.strip_prefix('#') {
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = |i: usize, n: usize| u8::from_str_radix(&h[i..i + n], 16).ok();
        return match h.len() {
            3 => Some([v(0, 1)? * 17, v(1, 1)? * 17, v(2, 1)? * 17]),
            6 => Some([v(0, 2)?, v(2, 2)?, v(4, 2)?]),
            _ => None,
        };
    }
    let lower = s.to_ascii_lowercase();
    let (hsl, rest) = if let Some(r) = lower.strip_prefix("rgb(") {
        (false, r)
    } else if let Some(r) = lower.strip_prefix("hsl(") {
        (true, r)
    } else {
        return None;
    };
    let parts: Vec<&str> = rest.strip_suffix(')')?.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return None;
    }
    if !hsl {
        return Some([parts[0].parse().ok()?, parts[1].parse().ok()?, parts[2].parse().ok()?]);
    }
    let h: f32 = parts[0].trim_end_matches("deg").parse().ok()?;
    let sat: f32 = parts[1].strip_suffix('%')?.trim().parse().ok()?;
    let l: f32 = parts[2].strip_suffix('%')?.trim().parse().ok()?;
    if !h.is_finite() || !(0.0..=100.0).contains(&sat) || !(0.0..=100.0).contains(&l) {
        return None;
    }
    let (sat, l) = (sat / 100.0, l / 100.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * sat;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let to = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Some([to(r), to(g), to(b)])
}

/// Tickets wie `PAN-12` in Text-Stücken erkennen (Nachbearbeitung für Chat und Ticket-Feld; nicht in Code und Links).
pub fn mark_ticket_refs(doc: &mut Doc, known_prefix: &dyn Fn(&str) -> bool) {
    fn inl(v: &mut Vec<Inline>, kp: &dyn Fn(&str) -> bool) {
        let mut out = Vec::with_capacity(v.len());
        // comrak liefert Text teils in mehreren Stücken (z. B. `PAN-12` und `.5`); erst zusammenfügen, damit die Grenzen
        // eines Verweises den ganzen Text sehen.
        let mut merged: Vec<Inline> = Vec::with_capacity(v.len());
        for i in std::mem::take(v) {
            match (merged.last_mut(), i) {
                (Some(Inline::Text(a)), Inline::Text(b)) => a.push_str(&b),
                (_, i) => merged.push(i),
            }
        }
        for i in merged {
            match i {
                Inline::Text(t) => split_refs(&t, kp, &mut out),
                Inline::Bold(mut c) => {
                    inl(&mut c, kp);
                    out.push(Inline::Bold(c));
                }
                Inline::Italic(mut c) => {
                    inl(&mut c, kp);
                    out.push(Inline::Italic(c));
                }
                Inline::Strike(mut c) => {
                    inl(&mut c, kp);
                    out.push(Inline::Strike(c));
                }
                other => out.push(other),
            }
        }
        *v = out;
    }
    fn blk(b: &mut Block, kp: &dyn Fn(&str) -> bool) {
        match b {
            Block::Paragraph(v) | Block::Heading { inlines: v, .. } => inl(v, kp),
            Block::Quote(bs) | Block::Alert { blocks: bs, .. } => bs.iter_mut().for_each(|b| blk(b, kp)),
            Block::List { items, .. } => items.iter_mut().flat_map(|i| i.blocks.iter_mut()).for_each(|b| blk(b, kp)),
            Block::Table { header, rows, .. } => {
                header.iter_mut().for_each(|c| inl(c, kp));
                rows.iter_mut().flatten().for_each(|c| inl(c, kp));
            }
            Block::Footnotes(n) => n.iter_mut().flat_map(|f| f.blocks.iter_mut()).for_each(|b| blk(b, kp)),
            _ => {}
        }
    }
    doc.blocks.iter_mut().for_each(|b| blk(b, known_prefix));
}

/// `KÜRZEL-ZAHL` (Großbuchstaben, Bindestrich, Ziffern; an Wortgrenzen) mit bekanntem Kürzel → `TicketRef`.
fn split_refs(t: &str, kp: &dyn Fn(&str) -> bool, out: &mut Vec<Inline>) {
    let c: Vec<char> = t.chars().collect();
    let byte: Vec<usize> = t.char_indices().map(|(b, _)| b).chain(std::iter::once(t.len())).collect();
    let mut last = 0usize;
    let mut i = 0usize;
    while i < c.len() {
        match ticket_at(&c, i, kp) {
            Some(end) => {
                if byte[i] > last {
                    out.push(Inline::Text(t[last..byte[i]].to_string()));
                }
                out.push(Inline::TicketRef(t[byte[i]..byte[end]].to_string()));
                last = byte[end];
                i = end;
            }
            None => i += 1,
        }
    }
    if last < t.len() {
        out.push(Inline::Text(t[last..].to_string()));
    }
}

/// Ticket-Verweis `ABC-123` ab `i` (Großbuchstaben 2–10, Bindestrich, 1–9 Ziffern, Wortgrenzen wie im früheren eigenen
/// Parser: kein Verweis in Pfaden, Dateinamen, Versionsnummern oder nach einem Bindestrich); Ende (Zeichenindex) oder `None`.
fn ticket_at(c: &[char], i: usize, kp: &dyn Fn(&str) -> bool) -> Option<usize> {
    let at = |k: usize| c.get(k).copied();
    if !at(i)?.is_ascii_uppercase() {
        return None;
    }
    if let Some(p) = i.checked_sub(1).and_then(at) {
        let ok = p.is_whitespace() || matches!(p, '(' | '[' | '{' | '"' | '\'' | '*' | '_' | '~' | ',' | ';' | ':' | '>' | '|' | '“' | '„' | '‚');
        if !ok {
            return None;
        }
    }
    let letters = c[i..].iter().take_while(|c| c.is_ascii_uppercase()).count();
    if !(2..=10).contains(&letters) || at(i + letters) != Some('-') {
        return None;
    }
    let ds = i + letters + 1;
    let digits = c[ds..].iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    let end = ds + digits;
    match at(end) {
        None => {}
        Some(n) if n.is_whitespace() => {}
        Some(',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '"' | '\'' | '*' | '_' | '~' | '>' | '|' | '”' | '“') => {}
        Some('.') => match at(end + 1) {
            // „PAN-12.“ am Satzende ja, „PAN-12.5“ / „PAN-12.txt“ nein
            None => {}
            Some(n) if n.is_whitespace() || n.is_ascii_punctuation() => {}
            _ => return None,
        },
        _ => return None,
    }
    let prefix: String = c[i..i + letters].iter().collect();
    kp(&prefix).then_some(end)
}

#[cfg(test)]
mod tests {
    #[test]
    fn color_chips_like_github() {
        use super::color_chip;
        assert_eq!(color_chip("#fff"), Some([255, 255, 255]));
        assert_eq!(color_chip("#0969DA"), Some([9, 105, 218]));
        assert_eq!(color_chip("rgb(9, 105, 218)"), Some([9, 105, 218]));
        assert_eq!(color_chip("hsl(0, 100%, 50%)"), Some([255, 0, 0]));
        assert_eq!(color_chip("hsl(120deg, 100%, 25%)"), Some([0, 128, 0]));
        for no in ["#ff", "#ggg", "#12345", "rgb(1,2)", "rgb(300,0,0)", "hsl(0, 200%, 50%)", "red", "let x = #fff"] {
            assert_eq!(color_chip(no), None, "{no}");
        }
    }

    use super::*;

    fn p(s: &str) -> Doc {
        parse(s, &GfmOpts::default())
    }

    fn para(d: &Doc, i: usize) -> &Vec<Inline> {
        match &d.blocks[i] {
            Block::Paragraph(v) => v,
            b => panic!("kein Absatz: {b:?}"),
        }
    }

    #[test]
    fn gfm_basics_with_source_lines() {
        let d = p("# Titel\n\nText mit ~~weg~~ und **fett**.\n\n- [ ] offen\n- [x] fertig\n\n| a | b |\n|:-|-:|\n| 1 | 2 |\n");
        assert!(matches!(&d.blocks[0], Block::Heading { level: 1, .. }));
        assert_eq!(d.lines[0], (1, 1));
        assert_eq!(d.lines[1], (3, 3));
        assert!(para(&d, 1).iter().any(|i| matches!(i, Inline::Strike(_))));
        let Block::List { items, .. } = &d.blocks[2] else { panic!() };
        assert_eq!(items.iter().map(|i| i.task).collect::<Vec<_>>(), [Some(false), Some(true)]);
        assert_eq!(d.lines[2], (5, 6));
        let Block::Table { align, header, rows } = &d.blocks[3] else { panic!("{:?}", d.blocks[3]) };
        assert_eq!(align, &[Align::Left, Align::Right]);
        assert_eq!((header.len(), rows.len()), (2, 1));
    }

    #[test]
    fn autolinks_emoji_alerts_footnotes() {
        let d = p("Siehe www.example.org und https://a.b :smile:\n\n> [!WARNING]\n> Vorsicht\n\nFuß[^a] und[^b].\n\n[^b]: Zwei\n[^a]: Eins\n");
        let inl = para(&d, 0);
        let urls: Vec<&str> = inl.iter().filter_map(|i| if let Inline::Link { url, .. } = i { Some(url.as_str()) } else { None }).collect();
        assert_eq!(urls.len(), 2, "{inl:?}");
        assert!(super::super::parse::inline_text(inl).contains('😄'));
        assert!(matches!(&d.blocks[1], Block::Alert { kind: AlertKind::Warning, .. }));
        let refs: Vec<(String, usize)> = para(&d, 2).iter().filter_map(|i| if let Inline::FootnoteRef { label, n } = i { Some((label.clone(), *n)) } else { None }).collect();
        assert_eq!(refs, [("a".to_string(), 1), ("b".to_string(), 2)]);
        let Some(Block::Footnotes(n)) = d.blocks.last() else { panic!() };
        assert_eq!(n.iter().map(|f| f.label.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(d.blocks.len(), d.lines.len());
    }

    #[test]
    fn math_in_all_notations_but_not_money_or_code() {
        let d = p("Inline $a^2$ und \\(b+1\\) und $`c`$.\n\n$$\nx=1\n$$\n\n\\[\ny=2\n\\]\n\n```math\nz=3\n```\n\nKostet $5 und $10.\n\n`\\(kein\\)`\n");
        let m: Vec<&str> = para(&d, 0).iter().filter_map(|i| if let Inline::Math(t) = i { Some(t.as_str()) } else { None }).collect();
        assert_eq!(m, ["a^2", "b+1", "c"]);
        let blocks: Vec<&str> = d.blocks.iter().filter_map(|b| if let Block::Math(t) = b { Some(t.trim()) } else { None }).collect();
        assert_eq!(blocks, ["x=1", "y=2", "z=3"]);
        assert!(!d.blocks.iter().any(|b| matches!(b, Block::Paragraph(v) if v.iter().any(|i| matches!(i, Inline::Math(t) if t.contains('5'))))));
        assert!(matches!(para(&d, d.blocks.len() - 1).as_slice(), [Inline::Code(c)] if c == "\\(kein\\)"));
        // Ohne Formeln bleibt alles Text
        let d = parse("$a$", &GfmOpts { math: false, ..Default::default() });
        assert_eq!(para(&d, 0), &vec![Inline::Text("$a$".into())]);
    }

    #[test]
    fn mermaid_html_images_and_limits() {
        let d = p("```mermaid\ngraph TD; A-->B\n```\n\n<details><summary>x</summary></details>\n\n![Logo](img/a.png \"t\")\n");
        assert!(matches!(&d.blocks[0], Block::Mermaid(s) if s.contains("A-->B")));
        assert!(matches!(&d.blocks[1], Block::Html(h) if h.starts_with("<details>")));
        assert!(matches!(para(&d, 2).as_slice(), [Inline::Image { alt, url }] if alt == "Logo" && url == "img/a.png"));
        let many: String = (0..MAX_DIAGRAMS + 3).map(|_| "```mermaid\na\n```\n\n").collect();
        let d = p(&many);
        assert_eq!(d.blocks.iter().filter(|b| matches!(b, Block::Mermaid(_))).count(), MAX_DIAGRAMS);
        let deep = format!("{}x", "> ".repeat(500));
        let _ = p(&deep);
        let _ = p(&"*".repeat(20000));
        let _ = p(&"[".repeat(20000));
    }

    #[test]
    fn rewrite_keeps_code_untouched() {
        assert_eq!(rewrite_tex_delims("a \\(x\\) b"), "a $x$ b");
        assert_eq!(rewrite_tex_delims("```\n\\(x\\)\n```\n"), "```\n\\(x\\)\n```\n");
        assert_eq!(rewrite_tex_delims("`\\(x\\)` \\(y\\)"), "`\\(x\\)` $y$");
        assert_eq!(rewrite_tex_delims("\\\\(x\\\\)"), "\\\\(x\\\\)");
        assert_eq!(rewrite_tex_delims("\\[\na\n\\]\n"), "$$\na\n$$\n");
        assert_eq!(rewrite_tex_delims("nur \\( offen"), "nur \\( offen");
    }

    #[test]
    fn ticket_refs_are_marked_outside_code() {
        let mut d = p("Siehe PAN-12, ABC-3 und `PAN-4` sowie **PAN-5**.");
        mark_ticket_refs(&mut d, &|x| x == "PAN");
        let refs: Vec<String> = format!("{:?}", d.blocks[0]).match_indices("TicketRef(\"").map(|(i, _)| i.to_string()).collect();
        assert_eq!(refs.len(), 2, "{:?}", d.blocks[0]);
    }

    #[test]
    fn fuzz_never_panics() {
        let mut rng = super::super::parse::tests::Rng(0xDEAD_BEEF_1234_5678);
        for _ in 0..300 {
            let len = rng.below(40);
            let mut s = super::super::parse::tests::random_markdown(&mut rng, len);
            s.push_str(["$x$", "\\(", "\\]", "[^1]", "> [!NOTE]", ":tada:", "~~", "|a|\n|-|"][rng.below(8)]);
            let d = p(&s);
            assert_eq!(d.blocks.len(), d.lines.len());
        }
    }
}
