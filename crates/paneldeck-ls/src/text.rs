//! Text eines Dokuments: Zeilenanfänge, Umrechnung Byte-Versatz ↔ LSP-Position (UTF-8, UTF-16 oder UTF-32,
//! ausgehandelt beim `initialize`), Wörter und Zeilen.

use serde_json::{json, Value};

/// Einheit der Spalten in LSP-Positionen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
    Utf32,
}

impl Encoding {
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Utf16 => "utf-16",
            Encoding::Utf32 => "utf-32",
        }
    }

    /// Wahl aus der Liste des Clients (`general.positionEncodings`): die erste, die wir kennen; ohne Liste UTF-16.
    pub fn negotiate(list: Option<&Value>) -> Encoding {
        for e in list.and_then(Value::as_array).into_iter().flatten() {
            match e.as_str() {
                Some("utf-8") => return Encoding::Utf8,
                Some("utf-16") => return Encoding::Utf16,
                Some("utf-32") => return Encoding::Utf32,
                _ => {}
            }
        }
        Encoding::Utf16
    }

    fn width(self, c: char) -> usize {
        match self {
            Encoding::Utf8 => c.len_utf8(),
            Encoding::Utf16 => c.len_utf16(),
            Encoding::Utf32 => 1,
        }
    }
}

/// Bereich in Bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Span {
        Span { start, end: end.max(start) }
    }
    pub fn contains(&self, off: usize) -> bool {
        self.start <= off && off <= self.end
    }
}

#[derive(Clone, Debug)]
pub struct Doc {
    pub uri: String,
    pub version: i64,
    pub text: String,
    starts: Vec<usize>,
}

impl Doc {
    pub fn new(uri: &str, version: i64, text: String) -> Doc {
        let mut d = Doc { uri: uri.to_string(), version, text: String::new(), starts: vec![0] };
        d.set(text);
        d
    }

    pub fn set(&mut self, text: String) {
        self.starts = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
        self.text = text;
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// Text einer Zeile ohne Zeilenende (`\r\n` oder `\n`).
    pub fn line(&self, n: usize) -> &str {
        let Some(&s) = self.starts.get(n) else { return "" };
        let e = self.starts.get(n + 1).map(|e| e - 1).unwrap_or(self.text.len());
        self.text[s..e].strip_suffix('\r').unwrap_or(&self.text[s..e])
    }

    pub fn line_start(&self, n: usize) -> usize {
        self.starts.get(n).copied().unwrap_or(self.text.len())
    }

    /// Zeilen mit Anfangsversatz.
    pub fn lines(&self) -> impl Iterator<Item = (usize, usize, &str)> {
        (0..self.line_count()).map(move |n| (n, self.line_start(n), self.line(n)))
    }

    pub fn line_of(&self, off: usize) -> usize {
        match self.starts.binary_search(&off) {
            Ok(i) => i,
            Err(i) => i - 1,
        }
    }

    /// Byte-Versatz → (Zeile, Spalte in der Einheit).
    pub fn position(&self, off: usize, enc: Encoding) -> (usize, usize) {
        let off = off.min(self.text.len());
        let line = self.line_of(off);
        let s = self.starts[line];
        let mut off = off;
        while !self.text.is_char_boundary(off) {
            off -= 1;
        }
        let col = self.text[s..off].chars().map(|c| enc.width(c)).sum();
        (line, col)
    }

    /// (Zeile, Spalte) → Byte-Versatz; zu große Spalten enden am Zeilenende (ohne Zeilenende-Zeichen).
    pub fn offset(&self, line: usize, col: usize, enc: Encoding) -> usize {
        if line >= self.starts.len() {
            return self.text.len();
        }
        let s = self.starts[line];
        let text = self.line(line);
        let mut acc = 0;
        for (i, c) in text.char_indices() {
            if acc >= col {
                return s + i;
            }
            acc += enc.width(c);
        }
        s + text.len()
    }

    pub fn pos_json(&self, off: usize, enc: Encoding) -> Value {
        let (l, c) = self.position(off, enc);
        json!({"line": l, "character": c})
    }

    pub fn range_json(&self, sp: Span, enc: Encoding) -> Value {
        json!({"start": self.pos_json(sp.start, enc), "end": self.pos_json(sp.end, enc)})
    }

    pub fn offset_of(&self, pos: &Value, enc: Encoding) -> usize {
        let l = pos["line"].as_u64().unwrap_or(0) as usize;
        let c = pos["character"].as_u64().unwrap_or(0) as usize;
        self.offset(l, c, enc)
    }

    /// Wort um `off` (Zeichen nach `is_word`).
    pub fn word_at(&self, off: usize, is_word: &dyn Fn(char) -> bool) -> Option<Span> {
        let off = off.min(self.text.len());
        let line = self.line_of(off);
        let ls = self.starts[line];
        let lt = self.line(line);
        let rel = off - ls;
        let mut start = rel;
        for (i, c) in lt[..rel.min(lt.len())].char_indices().rev() {
            if !is_word(c) {
                break;
            }
            start = i;
        }
        let mut end = rel.min(lt.len());
        for (i, c) in lt[end..].char_indices() {
            if !is_word(c) {
                end += i;
                return (end > start).then(|| Span::new(ls + start, ls + end));
            }
        }
        end = lt.len();
        (end > start).then(|| Span::new(ls + start, ls + end))
    }

    /// Text vor `off` in seiner Zeile.
    pub fn prefix(&self, off: usize) -> &str {
        let off = off.min(self.text.len());
        let s = self.starts[self.line_of(off)];
        &self.text[s..off]
    }
}

/// Wortzeichen der meisten Sprachen.
pub fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_in_all_encodings() {
        let d = Doc::new("file:///x", 1, "aä😀b\r\nzweite\n".into());
        assert_eq!(d.line_count(), 3);
        assert_eq!(d.line(0), "aä😀b");
        let b = d.text.find('b').unwrap();
        assert_eq!(d.position(b, Encoding::Utf8), (0, 7));
        assert_eq!(d.position(b, Encoding::Utf16), (0, 4));
        assert_eq!(d.position(b, Encoding::Utf32), (0, 3));
        assert_eq!(d.offset(0, 4, Encoding::Utf16), b);
        assert_eq!(d.offset(0, 99, Encoding::Utf16), b + 1, "Zeilenende ohne \\r");
        assert_eq!(d.offset(1, 2, Encoding::Utf8), d.text.find("eite").unwrap());
        assert_eq!(d.offset(9, 0, Encoding::Utf8), d.text.len());
    }

    #[test]
    fn negotiation_prefers_the_clients_order() {
        assert_eq!(Encoding::negotiate(Some(&json!(["utf-8", "utf-16"]))), Encoding::Utf8);
        assert_eq!(Encoding::negotiate(Some(&json!(["x", "utf-32"]))), Encoding::Utf32);
        assert_eq!(Encoding::negotiate(None), Encoding::Utf16);
    }

    #[test]
    fn words() {
        let d = Doc::new("u", 1, "goto :ende\nx".into());
        let w = d.word_at(7, &ident_char).unwrap();
        assert_eq!(&d.text[w.start..w.end], "ende");
        assert_eq!(d.word_at(4, &ident_char).map(|w| &d.text[w.start..w.end]), Some("goto"));
        assert_eq!(d.prefix(7), "goto :e");
    }
}
