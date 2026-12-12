//! Sprachauswahl an Codeblöcken der Markdown-Ansicht (#526): findet den Zaun (```` ``` ````/`~~~`) eines Codeblocks im
//! Quelltext und ersetzt seine Sprache. Reine Textfunktionen, ohne egui.

/// Ein Zaun im Quelltext.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Fence {
    /// Byte-Bereich der Infozeile (nach den Zaunzeichen, bis zum Zeilenende ohne `\r`).
    pub info: std::ops::Range<usize>,
    /// Infozeile (getrimmt).
    pub info_text: String,
    /// Inhalt (Zeilen ohne Einrückung des Zauns, mit `\n` verbunden, ohne Zeilenende am Schluss).
    pub body: String,
}

/// Alle eingezäunten Codeblöcke (auch in Listen und Zitaten: führende Leerzeichen und `>` werden übersprungen).
pub(super) fn fences(src: &str) -> Vec<Fence> {
    let mut out = Vec::new();
    // Zeilen mit Byte-Anfang
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut at = 0;
    for l in src.split_inclusive('\n') {
        lines.push((at, l.trim_end_matches(['\n', '\r'])));
        at += l.len();
    }
    let mut i = 0;
    while i < lines.len() {
        let (start, line) = lines[i];
        let (prefix, rest) = split_prefix(line);
        let Some((ch, n)) = fence_open(rest) else {
            i += 1;
            continue;
        };
        let info_start = start + prefix + n;
        let info_raw = &rest[n..];
        if ch == '`' && info_raw.contains('`') {
            i += 1;
            continue;
        }
        let mut body = Vec::new();
        let mut j = i + 1;
        while j < lines.len() {
            let (_, l) = lines[j];
            let (_, r) = split_prefix(l);
            if let Some((c2, n2)) = fence_open(r)
                && c2 == ch
                && n2 >= n
                && r[n2..].trim().is_empty()
            {
                break;
            }
            body.push(strip_indent(l, prefix));
            j += 1;
        }
        out.push(Fence { info: info_start..info_start + info_raw.len(), info_text: info_raw.trim().to_string(), body: body.join("\n") });
        i = j + 1;
    }
    out
}

/// Länge von Einrückung und Zitatzeichen vor dem Zaun.
fn split_prefix(line: &str) -> (usize, &str) {
    let mut k = 0;
    let b = line.as_bytes();
    while k < b.len() && (b[k] == b' ' || b[k] == b'\t' || b[k] == b'>') {
        k += 1;
    }
    (k, &line[k..])
}

/// Zaunzeichen und Anzahl am Zeilenanfang (mindestens drei).
fn fence_open(rest: &str) -> Option<(char, usize)> {
    let c = rest.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let n = rest.chars().take_while(|x| *x == c).count();
    (n >= 3).then_some((c, n))
}

/// Einrückung des Zauns vom Inhalt abziehen (höchstens so viele Zeichen, wie Leerraum/`>` vorne steht).
fn strip_indent(line: &str, prefix: usize) -> &str {
    let (k, _) = split_prefix(line);
    &line[k.min(prefix)..]
}

/// Neue Infozeile: das erste Wort (die Sprache) wird ersetzt, Zusätze (`title="…"`, `,ignore`) bleiben.
pub(super) fn replace_lang(info: &str, lang: &str) -> String {
    let t = info.trim();
    let word_len = t.chars().take_while(|c| !c.is_whitespace() && !matches!(c, ',' | '{' | '}' | ';' | '(' | '=')).map(char::len_utf8).sum::<usize>();
    let rest = &t[word_len..];
    if lang.is_empty() { rest.trim_start().to_string() } else { format!("{lang}{rest}") }
}

/// Text mit geänderter Sprache für den `nth` Codeblock mit dieser Infozeile und diesem Inhalt (0 = erster gleicher).
/// `None` = nicht gefunden (Quelltext inzwischen geändert).
pub(super) fn set_fence_lang(src: &str, info: &str, code: &str, nth: usize, lang: &str) -> Option<(std::ops::Range<usize>, String)> {
    let norm = |s: &str| s.trim_end_matches(['\n', '\r']).replace("\r\n", "\n");
    let want = norm(code);
    let f = fences(src).into_iter().filter(|f| f.info_text == info.trim() && norm(&f.body) == want).nth(nth)?;
    Some((f.info.clone(), replace_lang(&f.info_text, lang)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_fences_in_lists_and_quotes() {
        let src = "# T\r\n\r\n```rust,ignore\r\nfn a() {}\r\n```\r\n\r\n- x\r\n  ~~~\r\n  print(1)\r\n  ~~~\r\n> ```\r\n> q\r\n> ```\r\n";
        let f = fences(src);
        assert_eq!(f.len(), 3, "{f:?}");
        assert_eq!(f[0].info_text, "rust,ignore");
        assert_eq!(&src[f[0].info.clone()], "rust,ignore");
        assert_eq!(f[0].body, "fn a() {}");
        assert_eq!(f[1].info_text, "");
        assert_eq!(f[1].body, "print(1)");
        assert_eq!(f[2].body, "q");
    }

    #[test]
    fn unclosed_and_inline_backticks() {
        assert!(fences("``` a ` b\nx\n").is_empty(), "Backtick in der Infozeile: kein Zaun");
        let f = fences("```py\nx\n");
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].body, "x");
        assert!(fences("``\nx\n``\n").is_empty());
    }

    #[test]
    fn language_is_replaced_keeping_extras() {
        assert_eq!(replace_lang("rust,ignore", "python"), "python,ignore");
        assert_eq!(replace_lang("ts title=\"a\"", "js"), "js title=\"a\"");
        assert_eq!(replace_lang("", "toml"), "toml");
        assert_eq!(replace_lang("sh", ""), "");
        let src = "```\nx = 1\n```\n\n```\nx = 1\n```\n";
        let (r, new) = set_fence_lang(src, "", "x = 1\n", 1, "python").unwrap();
        assert_eq!(new, "python");
        let mut s = src.to_string();
        s.replace_range(r, &new);
        assert_eq!(s, "```\nx = 1\n```\n\n```python\nx = 1\n```\n");
        assert!(set_fence_lang(src, "", "y", 0, "python").is_none());
    }
}
