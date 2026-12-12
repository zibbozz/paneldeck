//! Schwärzungen finden: Suchbegriff, regulärer Ausdruck und fertige Muster (E-Mail, IBAN, Telefon, Datum, Steuer-ID)
//! über den Zeichen einer Seite. Die Zeichen mit ihren Rechtecken liefert die PDF-Engine (PDFium, `PdfPageText::chars`);
//! hier ist nur die reine Logik: Treffer → Rechtecke je Zeile (für die Vorschau zum Abhaken).

use regex::{Regex, RegexBuilder};

use super::geom::Rect;

/// Ein Zeichen der Seite in Lesereihenfolge mit seinem Rechteck im Benutzerraum.
#[derive(Clone, Debug, PartialEq)]
pub struct CharBox {
    pub ch: char,
    pub rect: Rect,
}

/// Fertige Muster.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Pattern {
    Email,
    Iban,
    Phone,
    Date,
    /// Deutsche Steuer-Identifikationsnummer (11 Ziffern mit Prüfziffer).
    TaxId,
}

impl Pattern {
    pub const ALL: [Pattern; 5] = [Pattern::Email, Pattern::Iban, Pattern::Phone, Pattern::Date, Pattern::TaxId];

    pub fn label(self, german: bool) -> &'static str {
        match (self, german) {
            (Pattern::Email, true) => "E-Mail-Adressen",
            (Pattern::Email, false) => "E-mail addresses",
            (Pattern::Iban, true) => "IBAN",
            (Pattern::Iban, false) => "IBAN",
            (Pattern::Phone, true) => "Telefonnummern",
            (Pattern::Phone, false) => "Phone numbers",
            (Pattern::Date, true) => "Datumsangaben",
            (Pattern::Date, false) => "Dates",
            (Pattern::TaxId, true) => "Steuer-ID",
            (Pattern::TaxId, false) => "Tax ID (DE)",
        }
    }

    fn regex(self) -> &'static str {
        match self {
            Pattern::Email => r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)*\.[A-Za-z]{2,}",
            Pattern::Iban => r"\b[A-Z]{2}[0-9]{2}(?:[ ]?[A-Z0-9]){11,30}\b",
            Pattern::Phone => r"(?:\+|\b00|\b0)[0-9][0-9 ()/\-]{5,}[0-9]\b",
            Pattern::Date => {
                r"(?i)\b(?:\d{1,2}\.\s?\d{1,2}\.\s?(?:\d{4}|\d{2})|\d{4}-\d{2}-\d{2}|\d{1,2}/\d{1,2}/(?:\d{4}|\d{2})|\d{1,2}\.?\s+(?:jan(?:uar|uary)?|feb(?:ruar|ruary)?|mär(?:z)?|mar(?:ch)?|apr(?:il)?|mai|may|jun(?:i|e)?|jul(?:i|y)?|aug(?:ust)?|sep(?:t(?:ember)?)?|okt(?:ober)?|oct(?:ober)?|nov(?:ember)?|dez(?:ember)?|dec(?:ember)?)\.?\s+\d{4}|(?:january|february|march|april|may|june|july|august|september|october|november|december)\s+\d{1,2},?\s+\d{4})\b"
            }
            Pattern::TaxId => r"\b[1-9][0-9](?:[ ]?[0-9]){9}\b",
        }
    }

    /// Zusätzliche Prüfung eines Treffers (Prüfziffern, Mindestlängen).
    fn accept(self, s: &str) -> bool {
        match self {
            Pattern::Iban => iban_valid(s),
            Pattern::TaxId => tax_id_valid(s),
            Pattern::Phone => {
                let digits = s.chars().filter(|c| c.is_ascii_digit()).count();
                (7..=15).contains(&digits)
            }
            _ => true,
        }
    }
}

/// IBAN-Prüfsumme (ISO 13616, mod 97 = 1).
pub fn iban_valid(s: &str) -> bool {
    let c: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
    if !(15..=34).contains(&c.len()) || !c.iter().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let mut rem: u32 = 0;
    for ch in c[4..].iter().chain(c[..4].iter()) {
        let v = ch.to_digit(36).unwrap();
        for d in v.to_string().chars() {
            rem = (rem * 10 + d.to_digit(10).unwrap()) % 97;
        }
    }
    rem == 1
}

/// Deutsche Steuer-ID: 11 Ziffern, erste nicht 0, Prüfziffer nach ISO 7064 MOD 11,10; in den ersten 10 Ziffern kommt
/// genau eine Ziffer doppelt (oder dreifach) vor.
pub fn tax_id_valid(s: &str) -> bool {
    let d: Vec<u32> = s.chars().filter_map(|c| c.to_digit(10)).collect();
    if d.len() != 11 || d[0] == 0 || s.chars().any(|c| !c.is_ascii_digit() && c != ' ') {
        return false;
    }
    let mut counts = [0u8; 10];
    for x in &d[..10] {
        counts[*x as usize] += 1;
    }
    let multi = counts.iter().filter(|c| **c >= 2).count();
    if multi != 1 || counts.iter().any(|c| *c > 3) {
        return false;
    }
    let mut product = 10;
    for x in &d[..10] {
        let mut sum = (x + product) % 10;
        if sum == 0 {
            sum = 10;
        }
        product = (sum * 2) % 11;
    }
    let check = (11 - product) % 10;
    check == d[10]
}

/// Was gesucht wird.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Query {
    /// Wörtlich; `whole_word` = nur ganze Wörter.
    Text { text: String, case_sensitive: bool, whole_word: bool },
    /// Regulärer Ausdruck (Syntax der `regex`-Crate).
    Regex { pattern: String, case_sensitive: bool },
    Pattern(Pattern),
}

impl Query {
    fn compile(&self) -> Result<Regex, String> {
        let (src, cs) = match self {
            Query::Text { text, case_sensitive, whole_word } => {
                if text.trim().is_empty() {
                    return Err("leerer Suchbegriff".into());
                }
                let e = regex::escape(text.trim());
                // Leerraum im Begriff passt auf beliebigen Leerraum (Zeilenumbrüche im PDF-Text).
                let e = e.split_whitespace().collect::<Vec<_>>().join(r"\s+");
                (if *whole_word { format!(r"\b{e}\b") } else { e }, *case_sensitive)
            }
            Query::Regex { pattern, case_sensitive } => (pattern.clone(), *case_sensitive),
            Query::Pattern(p) => (p.regex().to_string(), true),
        };
        RegexBuilder::new(&src)
            .case_insensitive(!cs)
            .size_limit(1 << 20)
            .build()
            .map_err(|e| format!("Suchmuster ungültig: {e}"))
    }
}

/// Ein Treffer auf einer Seite: gefundener Text und seine Rechtecke (eins je Zeile).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Hit {
    pub text: String,
    pub rects: Vec<Rect>,
}

/// Sucht `query` in den Zeichen einer Seite.
pub fn find(chars: &[CharBox], query: &Query) -> Result<Vec<Hit>, String> {
    let re = query.compile()?;
    let mut text = String::new();
    // Byte-Position im Text → Index in `chars`.
    let mut idx: Vec<usize> = Vec::new();
    for (i, c) in chars.iter().enumerate() {
        let mut buf = [0u8; 4];
        let s = c.ch.encode_utf8(&mut buf);
        text.push_str(s);
        idx.extend(std::iter::repeat_n(i, s.len()));
    }
    let mut hits = Vec::new();
    for m in re.find_iter(&text) {
        if m.as_str().trim().is_empty() {
            continue;
        }
        if let Query::Pattern(p) = query
            && !p.accept(m.as_str())
        {
            continue;
        }
        let (a, b) = (idx[m.start()], idx[m.end() - 1]);
        let rects = line_rects(&chars[a..=b]);
        if !rects.is_empty() {
            hits.push(Hit { text: m.as_str().to_string(), rects });
        }
    }
    Ok(hits)
}

/// Rechtecke eines Zeichenbereichs, zusammengefasst je Zeile (neue Zeile, wenn die Zeichen vertikal nicht mehr
/// überlappen). Leerzeichen ohne Ausdehnung zählen nicht.
pub fn line_rects(chars: &[CharBox]) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    for c in chars {
        if c.rect.is_empty() || !c.rect.is_finite() {
            continue;
        }
        match out.last_mut() {
            Some(last) if same_line(last, &c.rect) => *last = last.union(&c.rect),
            _ => out.push(c.rect),
        }
    }
    out
}

fn same_line(a: &Rect, b: &Rect) -> bool {
    let overlap = a.y1.min(b.y1) - a.y0.max(b.y0);
    overlap > 0.5 * a.height().min(b.height())
}

/// Text der Zeichen, deren Mittelpunkt in einem der Rechtecke liegt (für die Selbstprüfung: „was stand unter der
/// Schwärzung?“). Wörter werden durch Leerzeichen getrennt.
pub fn text_in_rects(chars: &[CharBox], rects: &[Rect]) -> String {
    let mut s = String::new();
    let mut last_in = false;
    for c in chars {
        let (cx, cy) = ((c.rect.x0 + c.rect.x1) / 2.0, (c.rect.y0 + c.rect.y1) / 2.0);
        let inside = rects.iter().any(|r| r.contains_point(cx, cy));
        if inside {
            s.push(c.ch);
        } else if last_in {
            s.push(' ');
        }
        last_in = inside;
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Begriffe für die Selbstprüfung aus geschwärztem Text: die ganze Zeichenfolge und jedes Wort mit mindestens
/// `min_word` Zeichen (Satzzeichen am Rand entfernt).
pub fn terms_from_text(text: &str, min_word: usize) -> Vec<String> {
    let mut out = Vec::new();
    let t = text.trim();
    if t.chars().count() >= 2 {
        out.push(t.to_string());
    }
    for w in t.split_whitespace() {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '@');
        if w.chars().count() >= min_word && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Zeichen einer Zeile ab (x, y), 6 pt breit, 10 pt hoch.
    fn line(s: &str, x: f32, y: f32) -> Vec<CharBox> {
        s.chars()
            .enumerate()
            .map(|(i, ch)| CharBox { ch, rect: Rect::new(x + i as f32 * 6.0, y, x + i as f32 * 6.0 + 6.0, y + 10.0) })
            .collect()
    }

    #[test]
    fn text_search_spans_lines() {
        let mut chars = line("Herr Max", 10.0, 700.0);
        chars.push(CharBox { ch: '\n', rect: Rect::new(0.0, 0.0, 0.0, 0.0) });
        chars.extend(line("Mustermann wohnt", 10.0, 680.0));
        let q = Query::Text { text: "max mustermann".into(), case_sensitive: false, whole_word: true };
        let hits = find(&chars, &q).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rects.len(), 2);
        assert_eq!(hits[0].rects[0], Rect::new(40.0, 700.0, 58.0, 710.0));
        assert_eq!(hits[0].rects[1], Rect::new(10.0, 680.0, 70.0, 690.0));
        assert_eq!(text_in_rects(&chars, &hits[0].rects), "Max Mustermann");
    }

    #[test]
    fn patterns() {
        let chars = line(
            "Mail max@example.org, IBAN DE89 3704 0044 0532 0130 00, Tel. +49 30 1234567, am 03.04.2025, ID 65929970489, falsch DE00 1234 5678 9012 3456 78",
            0.0,
            0.0,
        );
        let found = |p| find(&chars, &Query::Pattern(p)).unwrap().into_iter().map(|h| h.text).collect::<Vec<_>>();
        assert_eq!(found(Pattern::Email), vec!["max@example.org"]);
        assert_eq!(found(Pattern::Iban), vec!["DE89 3704 0044 0532 0130 00"]);
        // Das Telefonmuster trifft auch Ziffernblöcke der IBAN – lieber zu viel in der Vorschauliste (zum Abhaken) als zu wenig.
        assert!(found(Pattern::Phone).contains(&"+49 30 1234567".to_string()));
        assert_eq!(found(Pattern::Date), vec!["03.04.2025"]);
        assert_eq!(found(Pattern::TaxId), vec!["65929970489"]);
    }

    #[test]
    fn checksums() {
        assert!(iban_valid("GB82 WEST 1234 5698 7654 32"));
        assert!(!iban_valid("GB82 WEST 1234 5698 7654 33"));
        assert!(tax_id_valid("65929970489"));
        assert!(!tax_id_valid("65929970488"));
        assert!(!tax_id_valid("12345678901"));
    }

    #[test]
    fn regex_and_terms() {
        let chars = line("Az. 12-345/2024 und Az. 99-1/2023", 0.0, 0.0);
        let q = Query::Regex { pattern: r"\d+-\d+/\d{4}".into(), case_sensitive: true };
        assert_eq!(find(&chars, &q).unwrap().len(), 2);
        assert!(find(&chars, &Query::Regex { pattern: "(".into(), case_sensitive: true }).is_err());
        assert_eq!(terms_from_text("Max Mustermann, Bonn", 4), vec!["Max Mustermann, Bonn", "Mustermann", "Bonn"]);
    }
}
