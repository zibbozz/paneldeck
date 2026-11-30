//! INI: Gliederung der Abschnitte/Schlüssel, Prüfungen (doppelte Abschnitte/Schlüssel, Zeilen außerhalb eines
//! Abschnitts, kaputte Zeilen), Vervollständigung aus Schlüsseln/Werten der Datei, Formatieren (`=` ausrichten je
//! Block, genau eine Leerzeile vor jedem Abschnitt, keine Leerzeichen am Zeilenende).
//!
//! Sonderfälle: `.reg` (erste Zeile ist die Kopfzeile von regedit, Fortsetzungszeilen mit `\`), `.editorconfig`
//! (`root = true` steht vor dem ersten Abschnitt), `.desktop`/`.url`/`.cfg` vertragen Schlüssel vor dem ersten
//! Abschnitt ohne Hinweis.

use crate::core::{self, item, sym, Analysis, Cx, Diag, Item, Language, Severity, Sym};
use crate::text::{Doc, Encoding, Span};
use std::collections::HashMap;

pub struct Ini;

#[derive(Debug, PartialEq)]
enum Line<'a> {
    Blank,
    Comment,
    Section { name: &'a str, col: usize, closed: bool },
    Key { key: &'a str, col: usize, eq: usize, value: &'a str },
    Bad,
}

fn classify(l: &str) -> Line<'_> {
    let t = l.trim_start();
    let lead = l.len() - t.len();
    if t.is_empty() {
        return Line::Blank;
    }
    if t.starts_with(';') || t.starts_with('#') {
        return Line::Comment;
    }
    if let Some(rest) = t.strip_prefix('[') {
        return match rest.find(']') {
            Some(e) => Line::Section { name: rest[..e].trim(), col: lead + 1, closed: true },
            None => Line::Section { name: rest.trim(), col: lead + 1, closed: false },
        };
    }
    let Some(eq) = t.find('=').or_else(|| t.find(':')) else { return Line::Bad };
    let key = t[..eq].trim_end();
    if key.is_empty() {
        return Line::Bad;
    }
    Line::Key { key, col: lead, eq: lead + eq, value: t[eq + 1..].trim() }
}

fn file_name(cx: &Cx) -> String {
    cx.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

impl Language for Ini {
    fn id(&self) -> &'static str {
        "ini"
    }

    fn is_word(&self, c: char) -> bool {
        c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '$')
    }

    fn supports_format(&self) -> bool {
        true
    }

    fn analyze(&self, doc: &Doc, cx: &Cx) -> Analysis {
        let mut a = Analysis::default();
        let name = file_name(cx);
        let globals_ok = name == ".editorconfig" || [".desktop", ".url", ".reg", ".cfg"].iter().any(|e| name.ends_with(e));
        let mut sections: HashMap<String, Span> = HashMap::new();
        let mut keys: HashMap<String, Span> = HashMap::new();
        let mut cur: Option<(Sym, String)> = None;
        let mut warned_global = false;
        let mut continued = false;
        let mut values: Vec<String> = Vec::new();
        for (n, ls, line) in doc.lines() {
            let head = line.trim_start_matches('\u{feff}');
            if n == 0 && (head.starts_with("Windows Registry Editor") || head.trim() == "REGEDIT4") {
                continue;
            }
            let was_continued = continued;
            continued = line.trim_end().ends_with('\\') && name.ends_with(".reg");
            if was_continued {
                continue;
            }
            match classify(line) {
                Line::Blank | Line::Comment => {}
                Line::Section { name, col, closed } => {
                    let sp = Span::new(ls + col, ls + col + name.len());
                    if !closed {
                        a.diags.push(Diag::check(Span::new(ls, ls + line.len()), Severity::Error, "unclosed-section", cx.t("„]“ fehlt.", "Missing \"]\".")));
                    }
                    if let Some((s, _)) = cur.take() {
                        a.symbols.push(s);
                    }
                    let k = core::key("section", name, true);
                    if let Some(first) = sections.get(&k) {
                        let l = doc.position(first.start, Encoding::Utf32).0 + 1;
                        a.diags.push(Diag::check(sp, Severity::Warning, "duplicate-section", format!("{} [{name}] ({} {l})", cx.t("Abschnitt doppelt", "Duplicate section"), cx.t("zuerst in Zeile", "first in line"))));
                    } else {
                        sections.insert(k.clone(), sp);
                    }
                    a.add(k, sp, true);
                    keys.clear();
                    a.items.push(Item::new(name, item::MODULE).detail(format!("[{name}]")));
                    cur = Some((Sym::new(name, sym::NAMESPACE, Span::new(ls, ls + line.len()), sp), name.to_string()));
                }
                Line::Key { key, col, value, .. } => {
                    let sp = Span::new(ls + col, ls + col + key.len());
                    let section = cur.as_ref().map(|(_, s)| s.clone()).unwrap_or_default();
                    if cur.is_none() && !globals_ok && !warned_global {
                        warned_global = true;
                        a.diags.push(Diag::check(sp, Severity::Information, "outside-section", cx.t("Schlüssel vor dem ersten Abschnitt.", "Key before the first section.")));
                    }
                    let kk = core::key(&format!("key.{}", section.to_lowercase()), key, true);
                    if let Some(first) = keys.get(&kk) {
                        let l = doc.position(first.start, Encoding::Utf32).0 + 1;
                        a.diags.push(Diag::check(sp, Severity::Warning, "duplicate-key", format!("{} „{key}“ ({} {l})", cx.t("Schlüssel doppelt", "Duplicate key"), cx.t("zuerst in Zeile", "first in line"))));
                    } else {
                        keys.insert(kk.clone(), sp);
                    }
                    a.add(kk, sp, true);
                    if !a.items.iter().any(|i| i.kind == item::PROPERTY && i.label.eq_ignore_ascii_case(key)) {
                        a.items.push(Item::new(key, item::PROPERTY).detail(if section.is_empty() { key.to_string() } else { format!("[{section}] {key}") }));
                    }
                    if !value.is_empty() && value.len() <= 200 {
                        values.push(value.to_string());
                    }
                    let s = Sym::new(key, sym::KEY, Span::new(ls + col, ls + line.len()), sp).detail(value.chars().take(60).collect::<String>());
                    match &mut cur {
                        Some((sec, _)) => {
                            sec.children.push(s);
                            sec.range.end = ls + line.len();
                        }
                        None => a.symbols.push(s),
                    }
                }
                Line::Bad => {
                    a.diags.push(Diag::check(Span::new(ls + (line.len() - line.trim_start().len()), ls + line.len()), Severity::Error, "syntax", cx.t("Weder Abschnitt noch „Schlüssel=Wert“ noch Kommentar.", "Neither a section nor \"key=value\" nor a comment.")));
                }
            }
        }
        if let Some((s, _)) = cur.take() {
            a.symbols.push(s);
        }
        values.sort();
        values.dedup();
        for v in values {
            a.items.push(Item::new(v, item::VALUE));
        }
        a
    }

    fn complete(&self, doc: &Doc, off: usize, an: &Analysis, _cx: &Cx) -> Vec<Item> {
        // nach `=` nur Werte, nach `[` Abschnitte, sonst Schlüssel
        let pre = doc.prefix(off);
        let kind = if pre.contains('=') {
            item::VALUE
        } else if pre.trim_start().starts_with('[') {
            item::MODULE
        } else {
            item::PROPERTY
        };
        // nicht den gerade getippten Wert bzw. Schlüssel selbst vorschlagen
        let line = doc.line(doc.line_of(off));
        let own = if kind == item::VALUE { line.split_once('=').map(|x| x.1.trim()) } else { Some(line.split(['=', ':']).next().unwrap_or("").trim()) };
        an.items.iter().filter(|i| i.kind == kind && Some(i.label.as_str()) != own).cloned().collect()
    }

    fn exclusive(&self, _doc: &Doc, _off: usize) -> bool {
        true
    }

    fn format(&self, doc: &Doc, _cx: &Cx) -> Option<String> {
        let eol = if doc.text.contains("\r\n") { "\r\n" } else { "\n" };
        let lines: Vec<&str> = doc.lines().map(|(_, _, l)| l).collect();
        let n = if doc.text.ends_with('\n') { lines.len() - 1 } else { lines.len() };
        let mut out: Vec<String> = Vec::new();
        let mut block: Vec<String> = Vec::new();
        // je Block (zwischen Leerzeilen/Abschnitten): `=` auf die Breite des längsten Schlüssels ausrichten
        let flush = |block: &mut Vec<String>, out: &mut Vec<String>| {
            let width = block
                .iter()
                .filter_map(|l| match classify(l) {
                    Line::Key { key, eq, .. } if l.as_bytes()[eq] == b'=' => Some(key.chars().count()),
                    _ => None,
                })
                .max()
                .unwrap_or(0);
            for l in block.drain(..) {
                match classify(&l) {
                    Line::Key { key, eq, value, .. } if l.as_bytes()[eq] == b'=' && !l.trim_end().ends_with('\\') => {
                        let pad = width.saturating_sub(key.chars().count());
                        out.push(format!("{key}{} = {value}", " ".repeat(pad)).trim_end().to_string());
                    }
                    _ => out.push(l.trim_end().to_string()),
                }
            }
        };
        for l in &lines[..n] {
            if matches!(classify(l), Line::Section { .. }) {
                flush(&mut block, &mut out);
                while out.last().is_some_and(|x| x.is_empty()) {
                    out.pop();
                }
                if !out.is_empty() {
                    out.push(String::new());
                }
                out.push(l.trim().to_string());
            } else if l.trim().is_empty() {
                flush(&mut block, &mut out);
                if out.last().is_some_and(|x| !x.is_empty()) {
                    out.push(String::new());
                }
            } else {
                block.push(l.to_string());
            }
        }
        flush(&mut block, &mut out);
        while out.last().is_some_and(|x| x.is_empty()) {
            out.pop();
        }
        let mut s = out.join(eol);
        if !s.is_empty() {
            s.push_str(eol);
        }
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::testutil::*;

    #[test]
    fn outline_and_checks() {
        let (_, a) = analyze(&Ini, "x=1\n[Main]\nName = A\nname=B\n[Other\n[main]\nbroken line\n; ok\n");
        assert_eq!(names(&a), vec!["x", "Main", "Name", "name", "Other", "main"]);
        assert_eq!(codes(&a), vec!["outside-section", "duplicate-key", "unclosed-section", "duplicate-section", "syntax"]);
        // Adresse wie vom Editor der jeweiligen Plattform (`file:///C:/…` wird unter Linux/macOS zu einem einzigen
        // Dateinamen `C:\p\.editorconfig`, den es dort nie gibt).
        let ec = if cfg!(windows) { "file:///C:/p/.editorconfig" } else { "file:///p/.editorconfig" };
        let (_, a) = analyze_at(&Ini, "root = true\n[*]\nindent_style = space\n", ec);
        assert!(codes(&a).is_empty(), "{:?}", a.diags);
        // ohne Sonderfall: Schlüssel vor dem ersten Abschnitt werden gemeldet
        let (_, a) = analyze_at(&Ini, "root = true\n[*]\nindent_style = space\n", &ec.replace(".editorconfig", "x.ini"));
        assert_eq!(codes(&a), vec!["outside-section"]);
        let (_, a) = analyze_at(&Ini, "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_CURRENT_USER\\Software\\X]\r\n\"Wert\"=\"a\"\r\n@=\"b\"\r\n\"Lang\"=hex:01,02,\\\r\n  03,04\r\n", "file:///C:/p/x.reg");
        assert!(codes(&a).is_empty(), "{:?}", a.diags);
    }

    #[test]
    fn completion_keys_and_values() {
        let (d, a) = analyze(&Ini, "[a]\nfarbe=rot\ngroesse=10\n[b]\nfa");
        with_cx(|cx| {
            let it = core::completion(&Ini, &d, &a, d.text.len(), cx);
            assert_eq!(it.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["farbe"]);
            let d2 = Doc::new("u", 1, "[a]\nfarbe=rot\nx=r".into());
            let (_, a2) = analyze(&Ini, &d2.text);
            let it = core::completion(&Ini, &d2, &a2, d2.text.len(), cx);
            assert_eq!(it.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["rot"]);
        });
    }

    #[test]
    fn formatting_aligns_and_spaces_sections() {
        let d = Doc::new("u", 1, "; kopf\n[a]\nx=1\nlanger_name   =  2   \n\n\n[b]\ny = 3\n[c]\n\n".into());
        let f = with_cx(|cx| Ini.format(&d, cx)).unwrap();
        assert_eq!(f, "; kopf\n\n[a]\nx           = 1\nlanger_name = 2\n\n[b]\ny = 3\n\n[c]\n");
        let d = Doc::new("u", 1, f.clone());
        assert_eq!(with_cx(|cx| Ini.format(&d, cx)).unwrap(), f, "stabil");
        let d = Doc::new("u", 1, "[a]\r\nk=v\r\n".into());
        assert_eq!(with_cx(|cx| Ini.format(&d, cx)).unwrap(), "[a]\r\nk = v\r\n");
    }
}
