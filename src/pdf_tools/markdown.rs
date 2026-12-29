//! Kleiner Markdown-Leser für Text/Markdown → PDF: Blöcke (Überschriften, Absätze, Listen mit Aufgaben, Code,
//! Zitate, einfache Tabellen, Trennlinien) und Inline-Auszeichnungen (fett, kursiv, Code, durchgestrichen, Links).
//! Bewusst eigenständig und ohne egui; Bilder werden nicht geladen (nur ihr Alternativtext erscheint).

/// Auszeichnung eines Textstücks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    /// Ziel eines Links (nur `http(s):`, `mailto:` und `#anker` werden als Link gesetzt).
    pub link: Option<String>,
}

/// Ein Textstück mit Auszeichnung. `\n` im Text = harter Zeilenumbruch.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

/// Ein Block des Dokuments.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading { level: u8, spans: Vec<Span> },
    Para(Vec<Span>),
    /// Listeneintrag: Tiefe (0 = oberste Ebene), Marke („•“, „1.“, „☐“, „☑“).
    Item { depth: usize, marker: String, spans: Vec<Span> },
    Code(Vec<String>),
    Quote(Vec<Span>),
    /// Tabelle: Zeilen → Zellen → Textstücke; die erste Zeile ist die Kopfzeile.
    Table(Vec<Vec<Vec<Span>>>),
    Rule,
    /// Seitenumbruch (Formfeed in Textdateien).
    PageBreak,
}

/// Markdown lesen.
pub fn parse(src: &str) -> Vec<Block> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    let mut para: Vec<String> = Vec::new();
    let mut i = 0;
    let flush = |para: &mut Vec<String>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Para(inline(&join_lines(para))));
            para.clear();
        }
    };
    while i < lines.len() {
        let raw = lines[i].trim_end_matches('\r');
        let line = raw.trim_start();
        let indent = indent_of(raw);
        // Codeblock mit Zaun
        if let Some(fence) = fence_of(line) {
            flush(&mut para, &mut out);
            let mut code = Vec::new();
            i += 1;
            while i < lines.len() {
                let l = lines[i].trim_end_matches('\r');
                if l.trim_start().starts_with(fence) {
                    break;
                }
                code.push(strip_indent(l, indent).to_string());
                i += 1;
            }
            out.push(Block::Code(code));
            i += 1;
            continue;
        }
        if line.is_empty() {
            flush(&mut para, &mut out);
            i += 1;
            continue;
        }
        if line == "\u{c}" {
            flush(&mut para, &mut out);
            out.push(Block::PageBreak);
            i += 1;
            continue;
        }
        // Setext-Überschrift (Text, darunter === oder ---)
        if para.len() == 1 && indent < 4 && is_setext(line) {
            let level = if line.starts_with('=') { 1 } else { 2 };
            let text = para.pop().unwrap_or_default();
            out.push(Block::Heading { level, spans: inline(text.trim()) });
            i += 1;
            continue;
        }
        if let Some((level, text)) = atx_heading(line) {
            flush(&mut para, &mut out);
            out.push(Block::Heading { level, spans: inline(text) });
            i += 1;
            continue;
        }
        if is_rule(line) {
            flush(&mut para, &mut out);
            out.push(Block::Rule);
            i += 1;
            continue;
        }
        // Tabelle: Kopfzeile mit |, darunter Trennzeile
        if line.contains('|') && i + 1 < lines.len() && is_table_sep(lines[i + 1].trim()) {
            flush(&mut para, &mut out);
            let mut rows = vec![cells(line)];
            i += 2;
            while i < lines.len() && lines[i].contains('|') && !lines[i].trim().is_empty() {
                rows.push(cells(lines[i].trim()));
                i += 1;
            }
            out.push(Block::Table(rows));
            continue;
        }
        if let Some(rest) = line.strip_prefix('>') {
            flush(&mut para, &mut out);
            let mut q = vec![rest.trim_start().to_string()];
            i += 1;
            while i < lines.len() {
                let l = lines[i].trim();
                match l.strip_prefix('>') {
                    Some(r) => q.push(r.trim_start().to_string()),
                    None => break,
                }
                i += 1;
            }
            out.push(Block::Quote(inline(&join_lines(&q))));
            continue;
        }
        if let Some((marker, text)) = list_item(line) {
            flush(&mut para, &mut out);
            let depth = (indent / 2).min(6);
            let mut body = vec![text.to_string()];
            i += 1;
            // Fortsetzungszeilen: eingerückt, kein neuer Eintrag, keine Leerzeile
            while i < lines.len() {
                let l = lines[i].trim_end_matches('\r');
                let t = l.trim_start();
                if t.is_empty() || list_item(t).is_some() || indent_of(l) <= indent || fence_of(t).is_some() {
                    break;
                }
                body.push(t.to_string());
                i += 1;
            }
            out.push(Block::Item { depth, marker, spans: inline(&join_lines(&body)) });
            continue;
        }
        para.push(raw.trim().to_string() + if raw.ends_with("  ") || raw.ends_with('\\') { "\n" } else { "" });
        i += 1;
    }
    flush(&mut para, &mut out);
    out
}

/// Klartext (.txt): jede Zeile bleibt eine Zeile (Festbreitenschrift), Formfeed = neue Seite.
pub fn plain(src: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for line in src.lines() {
        let line = line.trim_end_matches('\r');
        let mut parts = line.split('\u{c}');
        cur.push(parts.next().unwrap_or("").to_string());
        for p in parts {
            out.push(Block::Code(std::mem::take(&mut cur)));
            out.push(Block::PageBreak);
            cur.push(p.to_string());
        }
    }
    if !cur.is_empty() {
        out.push(Block::Code(cur));
    }
    // Den grauen Code-Hintergrund lässt der Satz bei Klartext weg (`TextOpts`/`Layout::plain`).
    out
}

fn join_lines(v: &[String]) -> String {
    let mut s = String::new();
    for l in v {
        if !s.is_empty() && !s.ends_with('\n') {
            s.push(' ');
        }
        s.push_str(l.trim_end_matches('\\').trim_end());
        if l.ends_with('\n') {
            s.push('\n');
        }
    }
    s.trim_end_matches('\n').to_string()
}

fn indent_of(l: &str) -> usize {
    let mut n = 0;
    for c in l.chars() {
        match c {
            ' ' => n += 1,
            '\t' => n += 4,
            _ => break,
        }
    }
    n
}

fn strip_indent(l: &str, n: usize) -> &str {
    let mut cut = 0;
    for (i, c) in l.char_indices() {
        if i >= n || c != ' ' {
            break;
        }
        cut = i + 1;
    }
    &l[cut..]
}

fn fence_of(line: &str) -> Option<&'static str> {
    if line.starts_with("```") {
        Some("```")
    } else if line.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

fn is_setext(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && (t.chars().all(|c| c == '=') || (t.len() >= 2 && t.chars().all(|c| c == '-')))
}

fn atx_heading(line: &str) -> Option<(u8, &str)> {
    let n = line.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&n) {
        let rest = &line[n..];
        if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
            let t = rest.trim();
            let t = t.trim_end_matches('#').trim_end();
            return Some((n as u8, t));
        }
    }
    None
}

fn is_rule(line: &str) -> bool {
    let t: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    t.len() >= 3 && (t.chars().all(|c| c == '-') || t.chars().all(|c| c == '*') || t.chars().all(|c| c == '_'))
}

fn is_table_sep(line: &str) -> bool {
    let t = line.trim().trim_matches('|');
    !t.is_empty() && t.contains('-') && t.split('|').all(|c| {
        let c = c.trim();
        !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':') && c.contains('-')
    })
}

fn cells(line: &str) -> Vec<Vec<Span>> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    // `\|` bleibt im Zelltext
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut esc = false;
    for c in t.chars() {
        if esc {
            if c != '|' {
                cur.push('\\');
            }
            cur.push(c);
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == '|' {
            parts.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    parts.push(cur);
    parts.iter().map(|p| inline(p.trim())).collect()
}

/// Listeneintrag: (Marke, Text).
fn list_item(line: &str) -> Option<(String, &str)> {
    let b = line.as_bytes();
    let (marker, rest) = if b.len() >= 2 && matches!(b[0], b'-' | b'*' | b'+') && b[1] == b' ' {
        ("•".to_string(), &line[2..])
    } else {
        let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 || digits > 9 {
            return None;
        }
        let after = &line[digits..];
        let mut ch = after.chars();
        let p = ch.next()?;
        if !(p == '.' || p == ')') || !after[1..].starts_with(' ') {
            return None;
        }
        (format!("{}.", &line[..digits]), &after[2..])
    };
    let rest = rest.trim_start();
    if marker == "•" {
        if let Some(r) = rest.strip_prefix("[ ] ") {
            return Some(("☐".into(), r));
        }
        if let Some(r) = rest.strip_prefix("[x] ").or_else(|| rest.strip_prefix("[X] ")) {
            return Some(("☑".into(), r));
        }
    }
    Some((marker, rest))
}

/// Inline-Auszeichnungen lesen.
pub fn inline(s: &str) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    let mut st = Style::default();
    let mut buf = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let push = |out: &mut Vec<Span>, buf: &mut String, st: &Style| {
        if !buf.is_empty() {
            match out.last_mut() {
                Some(l) if l.style == *st => l.text.push_str(buf),
                _ => out.push(Span { text: buf.clone(), style: st.clone() }),
            }
            buf.clear();
        }
    };
    let rest_has = |from: usize, pat: &[char]| -> bool { (from..chars.len()).any(|k| chars[k..].starts_with(pat)) };
    while i < chars.len() {
        let c = chars[i];
        // Escapes
        if c == '\\' && i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() {
            buf.push(chars[i + 1]);
            i += 2;
            continue;
        }
        // Code
        if c == '`' {
            let ticks = chars[i..].iter().take_while(|&&x| x == '`').count();
            let pat: Vec<char> = std::iter::repeat_n('`', ticks).collect();
            if let Some(end) = (i + ticks..chars.len()).find(|&k| chars[k..].starts_with(&pat)) {
                push(&mut out, &mut buf, &st);
                let code: String = chars[i + ticks..end].iter().collect();
                let mut cs = st.clone();
                cs.code = true;
                out.push(Span { text: code.trim().to_string(), style: cs });
                i = end + ticks;
                continue;
            }
        }
        // Bilder und Links
        if (c == '[' || (c == '!' && chars.get(i + 1) == Some(&'['))) && !st.code {
            let img = c == '!';
            let open = if img { i + 1 } else { i };
            if let Some((text, url, end)) = link_at(&chars, open) {
                push(&mut out, &mut buf, &st);
                if img {
                    let alt = if text.is_empty() { url.clone() } else { text };
                    let mut s2 = st.clone();
                    s2.italic = true;
                    out.push(Span { text: format!("[{alt}]"), style: s2 });
                } else {
                    let mut s2 = st.clone();
                    if safe_link(&url) {
                        s2.link = Some(url.clone());
                    }
                    for sp in inline(&text) {
                        let mut x = sp.style.clone();
                        x.link = s2.link.clone();
                        x.bold |= s2.bold;
                        x.italic |= s2.italic;
                        out.push(Span { text: sp.text, style: x });
                    }
                }
                i = end;
                continue;
            }
        }
        // Autolink <https://…>
        if c == '<' {
            if let Some(end) = (i + 1..chars.len()).find(|&k| chars[k] == '>') {
                let inner: String = chars[i + 1..end].iter().collect();
                if (inner.starts_with("http://") || inner.starts_with("https://") || inner.starts_with("mailto:")) && !inner.contains(' ') {
                    push(&mut out, &mut buf, &st);
                    let mut s2 = st.clone();
                    s2.link = Some(inner.clone());
                    out.push(Span { text: inner.trim_start_matches("mailto:").to_string(), style: s2 });
                    i = end + 1;
                    continue;
                }
            }
        }
        // Fett / kursiv / durchgestrichen
        if (c == '*' || c == '_') && !st.code {
            let double = chars.get(i + 1) == Some(&c);
            // `_` innerhalb eines Wortes zählt nicht (snake_case)
            let intraword = c == '_' && i > 0 && chars[i - 1].is_alphanumeric() && chars.get(i + if double { 2 } else { 1 }).is_some_and(|x| x.is_alphanumeric());
            if !intraword {
                if double {
                    let pat = [c, c];
                    if st.bold || rest_has(i + 2, &pat) {
                        push(&mut out, &mut buf, &st);
                        st.bold = !st.bold;
                        i += 2;
                        continue;
                    }
                } else {
                    let pat = [c];
                    let opens = chars.get(i + 1).is_some_and(|x| !x.is_whitespace());
                    if st.italic || (opens && rest_has(i + 1, &pat)) {
                        push(&mut out, &mut buf, &st);
                        st.italic = !st.italic;
                        i += 1;
                        continue;
                    }
                }
            }
        }
        if c == '~' && chars.get(i + 1) == Some(&'~') {
            let pat = ['~', '~'];
            if st.strike || rest_has(i + 2, &pat) {
                push(&mut out, &mut buf, &st);
                st.strike = !st.strike;
                i += 2;
                continue;
            }
        }
        buf.push(c);
        i += 1;
    }
    push(&mut out, &mut buf, &st);
    out
}

/// `[text](url "titel")` ab `chars[open] == '['`: (Text, URL, Index nach `)`).
fn link_at(chars: &[char], open: usize) -> Option<(String, String, usize)> {
    let mut depth = 0;
    let mut close = None;
    for (k, &ch) in chars.iter().enumerate().skip(open) {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(k);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    // Klammern im Ziel ausbalancieren (CommonMark): `[x](a(b)c)` endet erst an der äußeren `)`.
    let mut paren = 0usize;
    let mut end = None;
    let mut k = close + 2;
    while k < chars.len() {
        match chars[k] {
            '\\' => k += 1,
            '(' => paren += 1,
            ')' if paren == 0 => {
                end = Some(k);
                break;
            }
            ')' => paren -= 1,
            _ => {}
        }
        k += 1;
    }
    let end = end?;
    let text: String = chars[open + 1..close].iter().collect();
    let inner: String = chars[close + 2..end].iter().collect();
    let url = inner.split_whitespace().next().unwrap_or("").trim_matches(['<', '>']).to_string();
    Some((text, url, end + 1))
}

/// Nur Web-, Mail- und Anker-Links werden im PDF anklickbar (nie `file:`, `javascript:` …).
pub fn safe_link(url: &str) -> bool {
    let l = url.to_ascii_lowercase();
    l.starts_with("https://") || l.starts_with("http://") || l.starts_with("mailto:")
}

/// Text eines Blocks ohne Auszeichnung (Titel, Tests).
pub fn spans_text(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}
