//! Text-Hilfen: PDF-Textstrings lesen/schreiben und Begriffe robust vergleichen (Groß/klein und Leerraum egal).

/// PDF-Textstring → `String` (UTF-16BE mit BOM, UTF-8 mit BOM, sonst PDFDocEncoding).
pub fn decode_pdf_string(b: &[u8]) -> String {
    if b.len() >= 2 && b[0] == 0xFE && b[1] == 0xFF {
        let units: Vec<u16> = b[2..].as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    if b.len() >= 2 && b[0] == 0xFF && b[1] == 0xFE {
        let units: Vec<u16> = b[2..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    if b.len() >= 3 && b[0] == 0xEF && b[1] == 0xBB && b[2] == 0xBF {
        return String::from_utf8_lossy(&b[3..]).into_owned();
    }
    b.iter().map(|&c| pdfdoc_char(c)).collect()
}

/// PDFDocEncoding (Anhang D der PDF-Norm); weicht nur in 0x18–0x1F und 0x80–0xA0 von Latin-1 ab.
fn pdfdoc_char(c: u8) -> char {
    const HIGH: [char; 33] = [
        '\u{2022}', '\u{2020}', '\u{2021}', '\u{2026}', '\u{2014}', '\u{2013}', '\u{0192}', '\u{2044}', '\u{2039}',
        '\u{203A}', '\u{2212}', '\u{2030}', '\u{201E}', '\u{201C}', '\u{201D}', '\u{2018}', '\u{2019}', '\u{201A}',
        '\u{2122}', '\u{FB01}', '\u{FB02}', '\u{0141}', '\u{0152}', '\u{0160}', '\u{0178}', '\u{017D}', '\u{0131}',
        '\u{0142}', '\u{0153}', '\u{0161}', '\u{017E}', '\u{FFFD}', '\u{20AC}',
    ];
    match c {
        0x80..=0xA0 => HIGH[(c - 0x80) as usize],
        _ => c as char,
    }
}

/// Textstring für neue Objekte (Lesezeichen-Titel): ASCII direkt, sonst UTF-16BE mit BOM.
pub fn encode_pdf_text(s: &str) -> Vec<u8> {
    if s.chars().all(|c| (' '..='~').contains(&c)) {
        return s.as_bytes().to_vec();
    }
    let mut out = vec![0xFE, 0xFF];
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_be_bytes());
    }
    out
}

/// Vergleichsform: Kleinbuchstaben, ohne Leerraum und weiche Trennzeichen. So findet die Prüfung auch Begriffe, die im
/// Seiteninhalt zerstückelt (`[(Max) -20 (Muster)] TJ`) oder umbrochen stehen.
pub fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{00AD}' && *c != '\u{200B}' && *c != '\0')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Begriffe für die Suche vorbereiten: normalisiert, leere und doppelte weg, längste zuerst.
pub fn prepare_terms(terms: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for t in terms {
        let n = norm(t);
        if n.chars().count() >= 2 && !out.iter().any(|(_, m)| *m == n) {
            out.push((t.trim().to_string(), n));
        }
    }
    out.sort_by_key(|(_, n)| std::cmp::Reverse(n.len()));
    out
}

/// Bytes, unter denen ein Begriff roh in einer Datei stehen kann (Latin-1, UTF-8, UTF-16BE/LE), jeweils klein
/// geschrieben – verglichen wird gegen klein geschriebene ASCII-Bytes.
pub fn raw_variants(term: &str) -> Vec<Vec<u8>> {
    let lower: String = term.chars().flat_map(|c| c.to_lowercase()).collect();
    let mut v = vec![lower.as_bytes().to_vec()];
    if lower.chars().all(|c| (c as u32) < 256) {
        let latin: Vec<u8> = lower.chars().map(|c| c as u32 as u8).collect();
        if !v.contains(&latin) {
            v.push(latin);
        }
    }
    let be: Vec<u8> = lower.encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
    let le: Vec<u8> = lower.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    v.push(be);
    v.push(le);
    v.retain(|x| x.len() >= 2);
    v
}

/// Kommt `needle` (klein geschrieben) in `hay` vor, ASCII-Großbuchstaben in `hay` als klein gewertet?
pub fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || hay.len() < needle.len() {
        return false;
    }
    let first = needle[0];
    let last = hay.len() - needle.len();
    let mut i = 0;
    while i <= last {
        if hay[i].to_ascii_lowercase() == first && hay[i..i + needle.len()].iter().zip(needle).all(|(a, b)| a.to_ascii_lowercase() == *b) {
            return true;
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_round_trip() {
        assert_eq!(decode_pdf_string(b"Hallo"), "Hallo");
        assert_eq!(decode_pdf_string(&encode_pdf_text("Größe")), "Größe");
        assert_eq!(decode_pdf_string(&[0x80, b'x']), "\u{2022}x");
        assert_eq!(decode_pdf_string(&[0xE4]), "ä");
    }

    #[test]
    fn norm_ignores_case_and_space() {
        assert_eq!(norm(" Max  Mus\u{00AD}ter\n"), "maxmuster");
        assert!(contains_ci(b"xx MAX MUSTER yy", b"max muster"));
        assert!(!contains_ci(b"ma", b"max"));
    }
}
