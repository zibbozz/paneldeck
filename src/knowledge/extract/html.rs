//! Kleiner, nachsichtiger (X)HTML-Leser für EPUB-Kapitel: Überschriften werden Kapitel, Blöcke werden Absätze, Bilder
//! werden gemeldet. Kein DOM, kein Skript, keine externen Verweise – nur Text und die Namen eingebetteter Bilder.

/// Ein Stück eines Kapitels.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// Überschrift (Stufe 1–6) mit Text.
    Heading(u8, String),
    /// Absatz.
    Para(String),
    /// Eingebettetes Bild (`src`, Alternativtext).
    Image(String, String),
}

/// Benannte Zeichen, die in Büchern häufig vorkommen; Unbekanntes bleibt stehen.
fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "shy" => '\u{ad}',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "bdquo" => '„',
        "laquo" => '«',
        "raquo" => '»',
        "auml" => 'ä',
        "ouml" => 'ö',
        "uuml" => 'ü',
        "Auml" => 'Ä',
        "Ouml" => 'Ö',
        "Uuml" => 'Ü',
        "szlig" => 'ß',
        "eacute" => 'é',
        "egrave" => 'è',
        "agrave" => 'à',
        "ccedil" => 'ç',
        "copy" => '©',
        "reg" => '®',
        "deg" => '°',
        "times" => '×',
        "euro" => '€',
        _ => return None,
    })
}

/// `&…;`-Zeichen auflösen.
pub fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let end = after.find(';').filter(|e| *e <= 10);
        let Some(e) = end else {
            out.push('&');
            rest = after;
            continue;
        };
        let name = &after[..e];
        let c = if let Some(n) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
            u32::from_str_radix(n, 16).ok().and_then(char::from_u32)
        } else if let Some(n) = name.strip_prefix('#') {
            n.parse::<u32>().ok().and_then(char::from_u32)
        } else {
            entity(name)
        };
        match c {
            Some('\u{ad}') => {}
            Some(c) => out.push(c),
            None => {
                out.push('&');
                out.push_str(name);
                out.push(';');
            }
        }
        rest = &after[e + 1..];
    }
    out.push_str(rest);
    out
}

/// Wert eines Attributs aus dem Inneren eines Tags (`img src="…"`).
pub fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        let before_ok = at == 0 || lower.as_bytes()[at - 1].is_ascii_whitespace() || lower.as_bytes()[at - 1] == b':';
        let rest = lower[at + name.len()..].trim_start();
        if before_ok && rest.starts_with('=') {
            let off = tag.len() - rest.len() + 1;
            let v = tag[off..].trim_start();
            let (q, body) = match v.chars().next() {
                Some(q @ ('"' | '\'')) => (Some(q), &v[1..]),
                _ => (None, v),
            };
            let end = match q {
                Some(q) => body.find(q).unwrap_or(body.len()),
                None => body.find(|c: char| c.is_whitespace() || c == '>' || c == '/').unwrap_or(body.len()),
            };
            return Some(decode_entities(&body[..end]));
        }
        from = at + name.len();
    }
    None
}

fn tag_name(inner: &str) -> String {
    inner.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/' || c == '>').next().unwrap_or("").rsplit(':').next().unwrap_or("").to_ascii_lowercase()
}

const BLOCKS: &[&str] = &["p", "div", "li", "blockquote", "pre", "tr", "dd", "dt", "section", "article", "aside", "figcaption", "caption", "td", "th", "br", "hr", "table", "ul", "ol"];

/// Liest ein (X)HTML-Dokument in Überschriften, Absätze und Bilder.
pub fn parse(html: &str) -> Vec<Part> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut heading: Option<u8> = None;
    let mut skip = 0usize; // in <script>, <style>, <head>
    let mut rest = html;
    let flush = |text: &mut String, heading: Option<u8>, out: &mut Vec<Part>| {
        let t = decode_entities(&text.split_whitespace().collect::<Vec<_>>().join(" "));
        if !t.trim().is_empty() {
            out.push(match heading {
                Some(h) => Part::Heading(h, t.trim().to_string()),
                None => Part::Para(t.trim().to_string()),
            });
        }
        text.clear();
    };
    while let Some(lt) = rest.find('<') {
        if skip == 0 {
            text.push_str(&rest[..lt]);
        }
        let after = &rest[lt + 1..];
        // Kommentare und CDATA überspringen.
        if let Some(c) = after.strip_prefix("!--") {
            rest = c.find("-->").map(|e| &c[e + 3..]).unwrap_or("");
            continue;
        }
        let Some(gt) = after.find('>') else {
            rest = "";
            break;
        };
        let inner = &after[..gt];
        rest = &after[gt + 1..];
        if inner.starts_with('!') || inner.starts_with('?') {
            continue;
        }
        let closing = inner.starts_with('/');
        let name = tag_name(inner);
        match name.as_str() {
            "script" | "style" | "head" | "title" | "svg" | "math" => {
                if closing {
                    skip = skip.saturating_sub(1);
                } else if !inner.trim_end().ends_with('/') {
                    skip += 1;
                }
                continue;
            }
            _ => {}
        }
        if skip > 0 {
            continue;
        }
        if let Some(level) = name.strip_prefix('h').and_then(|n| n.parse::<u8>().ok()).filter(|n| (1..=6).contains(n)) {
            flush(&mut text, heading, &mut out);
            heading = if closing { None } else { Some(level) };
            continue;
        }
        if name == "img" || name == "image" {
            let src = attr(inner, "src").or_else(|| attr(inner, "href")).unwrap_or_default();
            if !src.is_empty() {
                flush(&mut text, heading, &mut out);
                out.push(Part::Image(src, attr(inner, "alt").unwrap_or_default()));
            }
            continue;
        }
        if BLOCKS.contains(&name.as_str()) {
            flush(&mut text, heading, &mut out);
        } else {
            // Inline-Tags trennen Wörter nicht – außer es fehlt der Leerraum ohnehin.
        }
    }
    if skip == 0 {
        text.push_str(rest);
    }
    flush(&mut text, heading, &mut out);
    out
}
