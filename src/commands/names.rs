//! Namen und Schlagwörter, die Agenten über App-Befehle setzen (#527, Bereiche `ai` und `themes`): nie Steuer- oder
//! Formatzeichen (Unicode Cc und Cf – u. a. Schreibrichtung U+202A–202E/U+2066–2069, unsichtbare Trenner, Tag-Zeichen –,
//! dazu Zeilen-/Absatztrenner U+2028/2029), nicht leer, mit Längengrenze. Rein, ohne App.
//!
//! Dieselbe Zeichenliste steht im Bereich Sitzungen/Prozesse (`app::mcp::app_cmds::bad_char`, eigener Branch); beim
//! Zusammenführen beider Branches eine davon entfernen (offener Punkt im Entscheidungsprotokoll, A-Einträge).

/// Steuer- oder Formatzeichen (Unicode Cc/Cf) bzw. Zeilen-/Absatztrenner?
pub fn bad_char(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00ad}' | '\u{0600}'..='\u{0605}' | '\u{061c}' | '\u{06dd}' | '\u{070f}' | '\u{0890}'..='\u{0891}' | '\u{08e2}'
            | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}'
            | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{110bd}' | '\u{110cd}' | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0001}' | '\u{e0020}'..='\u{e007f}')
}

pub fn has_bad_char(s: &str) -> bool {
    s.chars().any(bad_char)
}

fn bad(de: String, en: String) -> (String, String) {
    crate::mcp::errors::er("bad_args", "bad_args", if crate::state::lang() == crate::state::Lang::De { de } else { en })
}

/// Fehler „keine Steuer- oder Formatzeichen“ für das Feld `what`.
pub fn no_format_chars(what: &str) -> (String, String) {
    bad(format!("{what}: keine Steuer- oder Formatzeichen (z. B. Schreibrichtung)"), format!("{what}: no control or format characters (e.g. text direction)"))
}

/// Name prüfen: getrimmt, nicht leer, ohne [`bad_char`], höchstens `max` Zeichen.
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
}
