//! Namen und Schlagwörter, die Agenten über App-Befehle setzen (#527, alle Bereiche): nie Steuer- oder täuschende
//! Zeichen, nicht leer, mit Längengrenze. Rein, ohne App.
//!
//! **Eine Prüfung für alle Bereiche** (Abschluss-Durchgang 3.12.0): [`has_bad_char`] ersetzt die früheren Einzellisten
//! (`app::mcp::app_cmds::bad_char` der Sitzungen/Prozesse, `hooks::has_deceptive_chars` von Todo/Kalender,
//! `vtnotify::is_hidden_format` bei den Wissensdatenbanken). Abgelehnt wird die Vereinigung aller Listen: Unicode Cc
//! (auch Zeilenumbruch, NEL) und alle täuschenden Zeichen aus `hooks::deceptive` (#390: Cf mit Schreibrichtung
//! U+202A–202E/U+2066–2069 und unsichtbaren Trennern U+200B–200F/U+2060–206F inkl. ZWJ/ZWNJ, Zeilen-/Absatztrenner
//! U+2028/2029, Hangul-Füllzeichen, Varianten-Selektoren, Tag-Zeichen …).
//!
//! Einzige Ausnahme: die Darstellungs-Selektoren VS15/VS16 (U+FE0E/U+FE0F) direkt hinter einem Bildzeichen (Emoji) oder
//! als Tastenkappe (`1` U+FE0F U+20E3). Dort verstecken sie nichts – sie wählen nur Text- oder Emoji-Darstellung –, und
//! Namen wie „⚠️ Build“ gingen bei Sitzungen, KI und Themes schon vorher. Allein stehend oder hinter Buchstaben bleiben
//! sie abgelehnt. Emoji-Folgen mit ZWJ (👨‍👩‍👧) waren in keinem Bereich erlaubt und bleiben es nicht (U+200D ist
//! unsichtbar und taugt zum Vortäuschen gleich aussehender Namen). Was der Nutzer selbst eingibt, prüft das nicht.
//!
//! Die Anzeige-Filter (`hooks::untrusted_text`, `vtnotify::sanitize`, `hyperlink`) entschärfen statt abzulehnen und
//! bleiben, wie sie sind.

/// Steuer- oder täuschendes Zeichen (strenge Prüfung je Zeichen, ohne Ausnahme für Emoji-Darstellung)?
pub fn bad_char(c: char) -> bool {
    c.is_control() || crate::hooks::deceptive(c)
}

/// Darstellungs-Selektor Text (VS15) oder Emoji (VS16).
fn presentation_selector(c: char) -> bool {
    matches!(c, '\u{fe0e}' | '\u{fe0f}')
}

/// Bildzeichen, hinter denen VS15/VS16 üblich sind (angenähert an Unicode `Extended_Pictographic`).
fn pictograph(c: char) -> bool {
    matches!(c as u32,
        0x00A9 | 0x00AE | 0x203C | 0x2049 | 0x2122 | 0x2139 | 0x2190..=0x21FF | 0x2300..=0x23FF | 0x24C2 | 0x25A0..=0x27BF
        | 0x2934..=0x2935 | 0x2B00..=0x2BFF | 0x3030 | 0x303D | 0x3297 | 0x3299 | 0x1F000..=0x1FAFF)
}

/// Enthält der Text ein Zeichen, das ein Agent nie in einen Namen schreiben darf ([`bad_char`], mit der Ausnahme für
/// VS15/VS16 hinter Bildzeichen und Tastenkappen, siehe Moduldoku)? Die eine Prüfung für alle Bereiche der App-Befehle.
pub fn has_bad_char(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    chars.iter().enumerate().any(|(i, &c)| {
        if !bad_char(c) {
            return false;
        }
        if !presentation_selector(c) || i == 0 {
            return true;
        }
        let prev = chars[i - 1];
        let keycap = (prev.is_ascii_digit() || prev == '#' || prev == '*') && chars.get(i + 1) == Some(&'\u{20e3}');
        !(pictograph(prev) || keycap)
    })
}

fn bad(de: String, en: String) -> (String, String) {
    crate::mcp::errors::er("bad_args", "bad_args", if crate::state::lang() == crate::state::Lang::De { de } else { en })
}

/// Fehler „keine Steuer- oder Formatzeichen“ für das Feld `what`.
pub fn no_format_chars(what: &str) -> (String, String) {
    bad(format!("{what}: keine Steuer- oder Formatzeichen (z. B. Schreibrichtung)"), format!("{what}: no control or format characters (e.g. text direction)"))
}

/// Name prüfen: getrimmt, nicht leer, ohne verbotene Zeichen ([`has_bad_char`]), höchstens `max` Zeichen.
pub fn clean_name(s: &str, what: &str, max: usize) -> Result<String, (String, String)> {
    let n = s.trim();
    if n.is_empty() {
        return Err(bad(format!("{what} fehlt"), format!("{what} is missing")));
    }
    if has_bad_char(n) {
        return Err(no_format_chars(what));
    }
    if n.chars().count() > max {
        return Err(bad(format!("{what}: höchstens {max} Zeichen"), format!("{what}: at most {max} characters")));
    }
    Ok(n.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_refuse_control_and_format_characters() {
        for s in ["a\u{202e}b", "a\u{2066}b", "a\u{200b}b", "a\nb", "a\u{0007}b", "a\u{2028}b", "a\u{e0041}b", "a\u{feff}b", "a\u{00ad}b"] {
            assert!(has_bad_char(s), "{s:?}");
            assert_eq!(clean_name(s, "name", 80).unwrap_err().0, "bad_args", "{s:?}");
        }
        assert_eq!(clean_name("  Mein Theme  ", "name", 80).unwrap(), "Mein Theme");
        assert_eq!(clean_name("Ärger – ünd 漢字 🎨", "name", 80).unwrap(), "Ärger – ünd 漢字 🎨");
        assert!(clean_name("   ", "name", 80).is_err());
        assert!(clean_name(&"x".repeat(81), "name", 80).is_err());
        assert!(clean_name(&"ä".repeat(80), "name", 80).is_ok());
    }

    /// Abschluss-Durchgang: eine Prüfung für alle Bereiche = Vereinigung der früheren Listen (Sitzungen, KI/Themes,
    /// Todo/Kalender, Wissen); VS15/VS16 nur hinter Bildzeichen und als Tastenkappe, ZWJ nie.
    #[test]
    fn one_check_is_the_union_of_the_old_lists() {
        // Früher nur in einer der Listen (Todo/Kalender bzw. Wissen): Graphem-Verbinder, Hangul-Füller, Varianten-Selektoren
        // ohne Bildzeichen, mongolischer Selektor, Tag-Anfang.
        for c in ['\u{034f}', '\u{115f}', '\u{3164}', '\u{ffa0}', '\u{fe00}', '\u{e0100}', '\u{180b}', '\u{e0000}', '\u{17b4}'] {
            assert!(bad_char(c), "{:04x}", c as u32);
            assert!(has_bad_char(&format!("a{c}b")), "{:04x}", c as u32);
        }
        // In allen Listen: Steuerzeichen, Bidi, unsichtbare Trenner inkl. ZWJ/ZWNJ, Zeilen-/Absatztrenner.
        for s in ["a\u{0}b", "a\tb", "a\u{85}b", "a\u{202a}b", "a\u{2069}b", "a\u{200c}b", "a\u{200d}b", "a\u{2029}b", "a\u{2060}b"] {
            assert!(has_bad_char(s), "{s:?}");
        }
        // Emoji-Darstellung bleibt erlaubt, wo sie schon ging; allein stehend oder hinter Buchstaben nicht.
        for ok in ["⚠️ Build", "❤️", "✔︎ fertig", "1️⃣ Start", "#️⃣", "🎨 Theme", "Ärger – ünd 漢字"] {
            assert!(!has_bad_char(ok), "{ok:?}");
        }
        for no in ["a\u{fe0f}b", "\u{fe0f}x", "1\u{fe0f}", "e\u{fe0e}", "⚠\u{fe0f}\u{fe0f}"] {
            assert!(has_bad_char(no), "{no:?}");
        }
        // Emoji-Folgen mit ZWJ waren nirgends erlaubt und bleiben abgelehnt.
        for zwj in ["👨\u{200d}👩\u{200d}👧", "🏳️\u{200d}🌈"] {
            assert!(has_bad_char(zwj), "{zwj:?}");
        }
    }
}
