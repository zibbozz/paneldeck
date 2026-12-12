//! Text in PDFs: Textstrings (PDFDocEncoding, UTF-16BE mit BOM, UTF-8 mit BOM) lesen/schreiben, WinAnsi für die
//! Standardschrift Helvetica, Literal-Strings für Inhaltsströme.

use lopdf::{Object, StringFormat};

/// PDFDocEncoding 0x80–0x9F (Rest wie Latin-1; 0x18–0x1F sind Akzente, hier als Latin-1 gelesen).
const PDFDOC_80: [char; 32] = [
    '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚', '™', 'ﬁ', 'ﬂ', 'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž', '\u{FFFD}',
];

/// Textstring dekodieren (Feldnamen, Werte, Titel, Inhalte). Ungültiges wird ersetzt, Länge begrenzt.
pub fn decode_text(b: &[u8]) -> String {
    let s: String = if b.len() >= 2 && b[0] == 0xFE && b[1] == 0xFF {
        let units: Vec<u16> = b[2..].chunks(2).map(|c| if c.len() == 2 { u16::from_be_bytes([c[0], c[1]]) } else { 0xFFFD }).collect();
        String::from_utf16_lossy(&units)
    } else if b.len() >= 2 && b[0] == 0xFF && b[1] == 0xFE {
        // UTF-16LE ist nicht normgerecht, kommt aber vor.
        let units: Vec<u16> = b[2..].chunks(2).map(|c| if c.len() == 2 { u16::from_le_bytes([c[0], c[1]]) } else { 0xFFFD }).collect();
        String::from_utf16_lossy(&units)
    } else if b.len() >= 3 && b[..3] == [0xEF, 0xBB, 0xBF] {
        String::from_utf8_lossy(&b[3..]).into_owned()
    } else {
        b.iter().map(|&c| if (0x80..0xA0).contains(&c) { PDFDOC_80[(c - 0x80) as usize] } else { c as char }).collect()
    };
    s.chars().take(super::MAX_TEXT_CHARS).collect()
}

/// Textstring als Objekt: reines ASCII als Literal, sonst UTF-16BE mit BOM (hexadezimal).
pub fn text_object(s: &str) -> Object {
    if s.chars().all(|c| (' '..='~').contains(&c) || c == '\n' || c == '\r' || c == '\t') {
        Object::String(s.as_bytes().to_vec(), StringFormat::Literal)
    } else {
        let mut v = vec![0xFE, 0xFF];
        for u in s.encode_utf16() {
            v.extend_from_slice(&u.to_be_bytes());
        }
        Object::String(v, StringFormat::Hexadecimal)
    }
}

/// Textstring aus einem Objekt (String oder Name); sonst `None`.
pub fn object_text(o: &Object) -> Option<String> {
    match o {
        Object::String(b, _) => Some(decode_text(b)),
        Object::Name(n) => Some(String::from_utf8_lossy(n).into_owned()),
        _ => None,
    }
}

/// Zeichen → WinAnsiEncoding (für Helvetica). `None`, wenn es das Zeichen dort nicht gibt.
pub fn winansi(c: char) -> Option<u8> {
    let u = c as u32;
    if (0x20..0x7F).contains(&u) || (0xA0..=0xFF).contains(&u) {
        return Some(u as u8);
    }
    Some(match c {
        '€' => 0x80,
        '‚' => 0x82,
        'ƒ' => 0x83,
        '„' => 0x84,
        '…' => 0x85,
        '†' => 0x86,
        '‡' => 0x87,
        'ˆ' => 0x88,
        '‰' => 0x89,
        'Š' => 0x8A,
        '‹' => 0x8B,
        'Œ' => 0x8C,
        'Ž' => 0x8E,
        '‘' => 0x91,
        '’' => 0x92,
        '“' => 0x93,
        '”' => 0x94,
        '•' => 0x95,
        '–' => 0x96,
        '—' => 0x97,
        '˜' => 0x98,
        '™' => 0x99,
        'š' => 0x9A,
        '›' => 0x9B,
        'œ' => 0x9C,
        'ž' => 0x9E,
        'Ÿ' => 0x9F,
        _ => return None,
    })
}

/// Text in WinAnsi; nicht darstellbare Zeichen werden `?` (zweiter Wert: ob etwas ersetzt wurde).
pub fn to_winansi(s: &str) -> (Vec<u8>, bool) {
    let mut lost = false;
    let v = s
        .chars()
        .filter(|c| *c != '\r' && *c != '\n')
        .map(|c| {
            winansi(c).unwrap_or_else(|| {
                lost = true;
                b'?'
            })
        })
        .collect();
    (v, lost)
}

/// Lässt sich der Text ohne Verlust mit Helvetica (WinAnsi) zeigen?
pub fn fits_winansi(s: &str) -> bool {
    s.chars().all(|c| c == '\n' || c == '\r' || winansi(c).is_some())
}

/// Bytes als Literal-String für einen Inhaltsstrom: `(` … `)` mit maskierten Klammern, Backslash, CR/LF.
pub fn literal(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 2);
    out.push(b'(');
    for &b in bytes {
        match b {
            b'(' | b')' | b'\\' => {
                out.push(b'\\');
                out.push(b);
            }
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\n' => out.extend_from_slice(b"\\n"),
            _ => out.push(b),
        }
    }
    out.push(b')');
    out
}

/// Breite eines WinAnsi-Textes in Helvetica (Einheiten pro 1000), für Ausrichtung und automatische Schriftgröße.
/// Näherung: Breiten der ASCII-Zeichen aus den Standard-Metriken, Rest 556.
pub fn helvetica_width(bytes: &[u8]) -> f32 {
    bytes.iter().map(|&b| helv_char(b) as f32).sum()
}

fn helv_char(b: u8) -> u16 {
    const W: [u16; 95] = [
        278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667, 611, 778, 722, 278,
        500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500,
        278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
    ];
    match b {
        0x20..=0x7E => W[(b - 0x20) as usize],
        // Umlaute und Akzente: Breite des Grundbuchstabens (ungefähr)
        0xC4 | 0xC0..=0xC3 | 0xC5 => 667,
        0xD6 | 0xD2..=0xD5 => 778,
        0xDC | 0xD9..=0xDB => 722,
        0xE4 | 0xE0..=0xE3 | 0xE5 => 556,
        0xF6 | 0xF2..=0xF5 => 556,
        0xFC | 0xF9..=0xFB => 556,
        0xDF => 611,
        _ => 556,
    }
}

/// Zahl für einen Inhaltsstrom (höchstens drei Nachkommastellen, ohne überflüssige Nullen).
pub fn num(v: f32) -> String {
    let v = if v.is_finite() { v } else { 0.0 };
    let s = format!("{:.3}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" || s.is_empty() { "0".into() } else { s.to_string() }
}
