//! Wildcards und dynamische Prompts (#484, Entscheidung 17; Standard aus, Schalter `image_gen.wildcards`).
//!
//! - `{rot|grün|blau}` wählt eine der Möglichkeiten (verschachtelbar); `{…}` ohne `|` bleibt stehen, wie es ist.
//! - `__name__` setzt eine zufällige Zeile aus `<Datenordner>/wildcards/name.txt` ein (Unterordner mit `/`, z. B.
//!   `__tiere/vögel__`); leere Zeilen und Zeilen mit `#` am Anfang zählen nicht. Die Zeile darf selbst wieder `{…}` und
//!   `__…__` enthalten (höchstens [`MAX_DEPTH`] Ebenen).
//!
//! Der Zufall hängt am Seed des Bildes: dasselbe Bild lässt sich mit demselben Seed wiederholen. Gelesen werden nur
//! `.txt`-Dateien im Ordner `wildcards` (kein `..`, kein Laufwerk, keine Verknüpfung nach draußen), jede höchstens
//! [`MAX_FILE`] Bytes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Ordner im Datenordner.
pub const DIR: &str = "wildcards";
/// Höchstens so viele Ebenen Wildcard in Wildcard.
pub const MAX_DEPTH: usize = 8;
/// Größte gelesene Datei.
pub const MAX_FILE: u64 = 1024 * 1024;
/// Längstes Ergebnis (Zeichen).
pub const MAX_OUT: usize = 20_000;

/// Was beim Auflösen schiefging.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WildError {
    /// `__name__` ohne Datei (bzw. ohne eine nutzbare Zeile).
    Missing(String),
    /// Zu tief verschachtelt (Wildcard ruft sich selbst auf?).
    TooDeep(String),
    /// Ergebnis zu lang.
    TooLong,
}

impl WildError {
    pub fn text(&self, lang: crate::state::Lang) -> String {
        use crate::state::Lang;
        match (self, lang) {
            (WildError::Missing(n), Lang::De) => format!("Wildcard „__{n}__“: keine Datei wildcards/{n}.txt mit einer nutzbaren Zeile im Datenordner."),
            (WildError::Missing(n), Lang::En) => format!("Wildcard “__{n}__”: no file wildcards/{n}.txt with a usable line in the data folder."),
            (WildError::TooDeep(n), Lang::De) => format!("Wildcard „__{n}__“ ist zu tief verschachtelt (höchstens {MAX_DEPTH} Ebenen)."),
            (WildError::TooDeep(n), Lang::En) => format!("Wildcard “__{n}__” is nested too deeply (at most {MAX_DEPTH} levels)."),
            (WildError::TooLong, Lang::De) => format!("Der aufgelöste Prompt ist länger als {MAX_OUT} Zeichen."),
            (WildError::TooLong, Lang::En) => format!("The expanded prompt is longer than {MAX_OUT} characters."),
        }
    }
}

/// Enthält der Text Wildcards oder dynamische Teile?
pub fn has_syntax(text: &str) -> bool {
    (text.contains('{') && text.contains('|')) || find_wildcard(text, 0).is_some()
}

/// Einfacher Zufall mit festem Seed (splitmix64) – auf allen Rechnern gleich.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn pick(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Liest die Zeilen einer Wildcard-Datei (mit Zwischenspeicher je Aufruf).
pub trait Source {
    fn lines(&mut self, name: &str) -> Option<Vec<String>>;
}

/// Dateien unter `<Datenordner>/wildcards`.
pub struct Files {
    dir: PathBuf,
    cache: HashMap<String, Option<Vec<String>>>,
}

impl Files {
    pub fn new(data_dir: &Path) -> Files {
        Files { dir: data_dir.join(DIR), cache: HashMap::new() }
    }
}

/// Gültiger Name: Buchstaben, Ziffern, `_`, `-`, Leerzeichen und `/` zwischen nicht leeren Teilen – kein `.`, also kein
/// `..`, keine Endung, kein Laufwerk.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 120 && name.split('/').all(|seg| !seg.is_empty() && !seg.starts_with(' ') && seg.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' ')))
}

impl Source for Files {
    fn lines(&mut self, name: &str) -> Option<Vec<String>> {
        if !valid_name(name) {
            return None;
        }
        if let Some(c) = self.cache.get(name) {
            return c.clone();
        }
        let mut path = self.dir.clone();
        for seg in name.split('/') {
            path.push(seg);
        }
        path.set_extension("txt");
        let read = || -> Option<Vec<String>> {
            // keine Verknüpfung aus dem Ordner hinaus
            let base = std::fs::canonicalize(&self.dir).ok()?;
            let real = std::fs::canonicalize(&path).ok()?;
            if !real.starts_with(&base) || std::fs::metadata(&real).ok()?.len() > MAX_FILE {
                return None;
            }
            let text = std::fs::read_to_string(&real).ok()?;
            Some(parse_lines(crate::state::strip_bom(&text)))
        };
        let lines = read().filter(|l| !l.is_empty());
        self.cache.insert(name.to_string(), lines.clone());
        lines
    }
}

/// Nutzbare Zeilen einer Datei.
pub fn parse_lines(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect()
}

/// Nächstes `__name__` ab `from`: (Anfang, Ende nach dem zweiten `__`, Name).
fn find_wildcard(text: &str, from: usize) -> Option<(usize, usize, &str)> {
    let mut i = from;
    while let Some(a) = text.get(i..)?.find("__").map(|a| a + i) {
        let rest = &text[a + 2..];
        let b = rest.find("__")?;
        let name = &rest[..b];
        if valid_name(name) {
            return Some((a, a + 2 + b + 2, name));
        }
        i = a + 2;
    }
    None
}

/// Prompt mit dem Seed des Bildes auflösen.
pub fn expand(text: &str, seed: i64, src: &mut dyn Source) -> Result<String, WildError> {
    let mut rng = Rng(seed as u64 ^ 0x5EED_CAFE_F00D_D00D);
    let out = expand_rec(text, &mut rng, src, 0)?;
    if out.chars().count() > MAX_OUT {
        return Err(WildError::TooLong);
    }
    Ok(out)
}

fn expand_rec(text: &str, rng: &mut Rng, src: &mut dyn Source, depth: usize) -> Result<String, WildError> {
    let mut out = String::new();
    let mut i = 0;
    while i < text.len() {
        if out.len() > MAX_OUT * 4 {
            return Err(WildError::TooLong);
        }
        let rest = &text[i..];
        if rest.starts_with('{') {
            if let Some(end) = matching_brace(rest) {
                let inner = &rest[1..end];
                let opts = split_top(inner);
                if opts.len() > 1 {
                    let choice = opts[rng.pick(opts.len())];
                    out.push_str(&expand_rec(choice, rng, src, depth)?);
                } else {
                    // kein `|`: stehen lassen (z. B. Gewichtung anderer Oberflächen), innen trotzdem auflösen
                    out.push('{');
                    out.push_str(&expand_rec(inner, rng, src, depth)?);
                    out.push('}');
                }
                i += end + 1;
                continue;
            }
        }
        if rest.starts_with("__") {
            if let Some((_, end, name)) = find_wildcard(rest, 0).filter(|(a, _, _)| *a == 0) {
                if depth >= MAX_DEPTH {
                    return Err(WildError::TooDeep(name.to_string()));
                }
                let lines = src.lines(name).ok_or_else(|| WildError::Missing(name.to_string()))?;
                let line = lines[rng.pick(lines.len())].clone();
                out.push_str(&expand_rec(&line, rng, src, depth + 1)?);
                i += end;
                continue;
            }
        }
        let c = rest.chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    Ok(out)
}

/// Index der passenden `}` zu `{` am Anfang von `s`.
fn matching_brace(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (k, c) in s.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// An `|` der obersten Ebene teilen.
fn split_top(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    for (k, c) in s.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            '|' if depth == 0 => {
                out.push(&s[start..k]);
                start = k + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mem(HashMap<&'static str, Vec<&'static str>>);

    impl Source for Mem {
        fn lines(&mut self, name: &str) -> Option<Vec<String>> {
            self.0.get(name).map(|v| v.iter().map(|s| s.to_string()).collect())
        }
    }

    fn mem() -> Mem {
        Mem(HashMap::from([("color", vec!["red", "green", "blue"]), ("animal", vec!["{small|big} __color__ cat"]), ("loop", vec!["__loop__"])]))
    }

    #[test]
    fn choices_and_wildcards_depend_only_on_the_seed() {
        let mut m = mem();
        let a = expand("a {red|green|blue} house, __animal__", 42, &mut m).unwrap();
        assert_eq!(a, expand("a {red|green|blue} house, __animal__", 42, &mut m).unwrap(), "gleicher Seed = gleiches Ergebnis");
        assert!(!a.contains('{') && !a.contains("__"), "{a}");
        assert!(a.ends_with(" cat"), "{a}");
        // über viele Seeds kommen alle Möglichkeiten vor
        let seen: std::collections::HashSet<String> = (0..200).map(|s| expand("{x|y|z}", s, &mut m).unwrap()).collect();
        assert_eq!(seen.len(), 3);
        // ohne `|` bleibt die Klammer, unbekannte/ungültige Namen bleiben bzw. scheitern klar
        assert_eq!(expand("{masterpiece} a_b c__d", 1, &mut m).unwrap(), "{masterpiece} a_b c__d");
        assert_eq!(expand("__nope__", 1, &mut m), Err(WildError::Missing("nope".into())));
        assert_eq!(expand("__../x__ ok", 1, &mut m).unwrap(), "__../x__ ok", "ungültiger Name = Text");
        assert!(matches!(expand("__loop__", 1, &mut m), Err(WildError::TooDeep(_))));
        assert_eq!(expand("{a|{b|b}}", 3, &mut m).unwrap().len(), 1);
        assert!(has_syntax("{a|b}") && has_syntax("x __color__") && !has_syntax("{masterpiece}, a_b") && !has_syntax("plain"));
        assert!(expand("äöü {ß|ẞ} 🐱", 5, &mut m).unwrap().starts_with("äöü "));
    }

    #[test]
    fn files_come_only_from_the_wildcards_folder() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-wild-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(DIR).join("sub")).unwrap();
        std::fs::write(d.join(DIR).join("color.txt"), "\u{feff}# Farben\nred\n\n  blue  \n").unwrap();
        std::fs::write(d.join(DIR).join("sub").join("x.txt"), "inner").unwrap();
        std::fs::write(d.join("secret.txt"), "secret").unwrap();
        let mut f = Files::new(&d);
        assert_eq!(f.lines("color"), Some(vec!["red".to_string(), "blue".to_string()]));
        assert_eq!(f.lines("sub/x"), Some(vec!["inner".to_string()]));
        for bad in ["../secret", "..", "/etc/passwd", "C:/x", "sub//x", "", "color.txt"] {
            assert_eq!(f.lines(bad), None, "{bad}");
        }
        assert_eq!(expand("__sub/x__", 1, &mut f).unwrap(), "inner");
        let _ = std::fs::remove_dir_all(&d);
    }
}
