//! Farbige Codeblöcke im Hover (#397, 3.5.0): Die Sprache eines Codezauns (```rust) bzw. eines `Content::Code` wird auf
//! eine Sprache des Editors abgebildet, der Block mit demselben Färber wie der Editor gefärbt (Farben des Themes) und je
//! Inhalt einmal berechnet (Zwischenspeicher im egui-Speicher). Unbekannte Sprache → schlichter Monospace-Block.

use crate::editor::syntax::{self, Tok};
use crate::style;
use eframe::egui::{self, Ui};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Größe eines Blocks, der gefärbt wird (Zeichen, Zeilen) – wie die Grenzen des Hovers.
pub(super) const MAX_CHARS: usize = 8000;
pub(super) const MAX_LINES: usize = 200;
/// So lange darf das Färben eines Blocks höchstens dauern (danach bleibt der Rest schlicht).
const BUDGET: Duration = Duration::from_millis(40);
/// Höchstzahl Blöcke im Zwischenspeicher.
const CACHE_MAX: usize = 64;

/// Weitere Namen aus Markdown-Zäunen, die nicht in der Sprachtabelle stehen (Endung, Kennung oder Modeline-Name).
const ALIASES: &[(&str, &str)] = &[
    ("golang", "go"),
    ("c#", "csharp"),
    ("c++", "cpp"),
    ("shell", "shell"),
    ("console", "shell"),
    ("shellsession", "shell"),
    ("terminal", "shell"),
    ("sh", "shell"),
    ("zsh", "shell"),
    ("bash", "shell"),
    ("pwsh", "powershell"),
    ("ps", "powershell"),
    ("docker", "dockerfile"),
    ("yml", "yaml"),
    ("jsonc", "json"),
    ("json5", "json"),
    ("rs", "rust"),
    ("py", "python"),
    ("python3", "python"),
    ("js", "javascript"),
    ("node", "javascript"),
    ("mjs", "javascript"),
    ("ts", "typescript"),
    ("jsx", "tsx"),
    ("objc", "c"),
    ("vbnet", "vb"),
    ("vbscript", "vb"),
    ("htm", "html"),
    ("xhtml", "html"),
];

/// Sprache aus der Infozeile eines Zauns (```rust, ``` {.python}, ```ts title="x", ```rust,ignore) bzw. dem
/// Sprachnamen eines `Content::Code`: das erste Wort, ohne Klammern, Punkt und Zusätze. `None` = leer.
pub(super) fn fence_word(info: &str) -> Option<String> {
    let t = info.trim().trim_start_matches(['{', '.']);
    let w: String = t.chars().take_while(|c| !c.is_whitespace() && !matches!(c, ',' | '{' | '}' | ';' | '(' | '=')).collect();
    let w = w.trim_start_matches('.').trim_start_matches("language-").to_lowercase();
    (!w.is_empty()).then_some(w)
}

/// Sprachkennung des Editors für einen Zaun (`None` = unbekannt oder Klartext → schlichter Block).
pub(super) fn fence_language(info: &str) -> Option<&'static str> {
    let w = fence_word(info)?;
    if matches!(w.as_str(), "text" | "txt" | "plain" | "plaintext" | "none" | "output" | "log") {
        return None;
    }
    let table = syntax::languages::LANGUAGES;
    let by_id = table.iter().find(|l| l.id == w);
    let by_alias = || ALIASES.iter().find(|(a, _)| *a == w).and_then(|(_, id)| table.iter().find(|l| l.id == *id));
    let by_ext = || table.iter().find(|l| l.exts.contains(&w.as_str()));
    let by_mode = || table.iter().find(|l| l.modelines.contains(&w.as_str()));
    by_id.or_else(by_alias).or_else(by_mode).or_else(by_ext).map(|l| l.id).filter(|id| *id != "plaintext")
}

/// Eine Zeile als Stücke: (Text, Klasse); Lücken zwischen den Spannen bleiben ohne Klasse. Spannen in Zeichenspalten.
pub(super) fn segments(line: &str, spans: &[(Range<usize>, Tok)]) -> Vec<(String, Option<Tok>)> {
    let chars: Vec<char> = line.chars().collect();
    let mut out: Vec<(String, Option<Tok>)> = Vec::new();
    let mut at = 0usize;
    let push = |from: usize, to: usize, tok: Option<Tok>, out: &mut Vec<(String, Option<Tok>)>| {
        if from < to {
            out.push((chars[from..to].iter().collect(), tok));
        }
    };
    let mut sorted: Vec<&(Range<usize>, Tok)> = spans.iter().collect();
    sorted.sort_by_key(|(r, _)| r.start);
    for (r, tok) in sorted {
        let (s, e) = (r.start.min(chars.len()), r.end.min(chars.len()));
        if s < at {
            continue;
        }
        push(at, s, None, &mut out);
        push(s, e, Some(*tok), &mut out);
        at = e;
    }
    push(at, chars.len(), None, &mut out);
    out
}

/// Gefärbte Zeilen eines Blocks (höchstens [`MAX_LINES`] Zeilen und [`MAX_CHARS`] Zeichen). `None` = keine Färbung
/// möglich (Sprache unbekannt, Färber ausgefallen).
pub(super) fn highlight(lang: &str, code: &str) -> Option<Vec<Vec<(String, Option<Tok>)>>> {
    let text: String = code.chars().take(MAX_CHARS).collect();
    let lines: Vec<&str> = text.lines().take(MAX_LINES).collect();
    if lines.is_empty() {
        return None;
    }
    let rope = ropey::Rope::from_str(&lines.join("\n"));
    let mut h = syntax::highlighter(lang)?;
    let done = h.prepare(&rope, 0..lines.len(), Instant::now() + BUDGET);
    if h.failed() {
        return None;
    }
    let out: Vec<Vec<(String, Option<Tok>)>> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| match h.spans(i) {
            Some(sp) => segments(l, &sp.iter().map(|s| (s.range(), s.tok)).collect::<Vec<_>>()),
            None => vec![((*l).to_string(), None)],
        })
        .collect();
    let _ = done;
    Some(out)
}

type Lines = Arc<Vec<Vec<(String, Option<Tok>)>>>;
type Cache = Arc<Mutex<HashMap<u64, Option<Lines>>>>;

fn key(lang: &str, code: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (lang, code).hash(&mut h);
    h.finish()
}

/// Gefärbte Zeilen aus dem Zwischenspeicher (einmal je Inhalt berechnet).
fn cached(ctx: &egui::Context, lang: &str, code: &str) -> Option<Lines> {
    let cache: Cache = ctx.data_mut(|d| d.get_temp_mut_or_insert_with::<Cache>(egui::Id::new("ed_hover_md_cache"), Default::default).clone());
    let k = key(lang, code);
    let mut m = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = m.get(&k) {
        return v.clone();
    }
    if m.len() >= CACHE_MAX {
        m.clear();
    }
    let v = highlight(lang, code).map(Arc::new);
    m.insert(k, v.clone());
    v
}

/// Codeblock zeichnen: gefärbt, wenn `info` eine bekannte Sprache nennt, sonst schlicht. Der Text wird auf die Grenzen
/// gekürzt.
pub(super) fn code_block(ui: &mut Ui, info: &str, code: &str) {
    let u = style::ui();
    let code = code.trim_end();
    let lines = fence_language(info).and_then(|l| cached(ui.ctx(), l, code));
    egui::Frame::NONE.fill(u.code_bg).inner_margin(egui::Margin::same(4)).corner_radius(3.0).show(ui, |ui| match lines {
        Some(lines) => {
            let pal = super::text::code_palette(&u);
            let mono = egui::TextStyle::Monospace.resolve(ui.style());
            let plain = ui.visuals().text_color();
            let mut job = egui::text::LayoutJob::default();
            for (i, line) in lines.iter().enumerate() {
                if i > 0 {
                    job.append("\n", 0.0, egui::TextFormat { font_id: mono.clone(), color: plain, ..Default::default() });
                }
                for (s, tok) in line {
                    let color = tok.map(|t| pal[t.index()]).filter(|c| *c != egui::Color32::PLACEHOLDER).unwrap_or(plain);
                    job.append(s, 0.0, egui::TextFormat { font_id: mono.clone(), color, ..Default::default() });
                }
            }
            ui.add(egui::Label::new(job).wrap());
        }
        None => {
            let shown: String = code.chars().take(MAX_CHARS).collect();
            ui.add(egui::Label::new(egui::RichText::new(shown).monospace()).wrap());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fence_words_drop_braces_dots_and_extras() {
        assert_eq!(fence_word("rust").as_deref(), Some("rust"));
        assert_eq!(fence_word("  Rust,ignore ").as_deref(), Some("rust"));
        assert_eq!(fence_word("{.python .numberLines}").as_deref(), Some("python"));
        assert_eq!(fence_word("ts title=\"a.ts\"").as_deref(), Some("ts"));
        assert_eq!(fence_word("language-js").as_deref(), Some("js"));
        assert_eq!(fence_word("c++").as_deref(), Some("c++"));
        assert_eq!(fence_word("   "), None);
        assert_eq!(fence_word(""), None);
    }

    #[test]
    fn fence_languages_map_to_editor_languages() {
        for (info, id) in [
            ("rust", "rust"),
            ("rs", "rust"),
            ("python", "python"),
            ("py", "python"),
            ("ts", "typescript"),
            ("typescript", "typescript"),
            ("js", "javascript"),
            ("javascript", "javascript"),
            ("jsx", "tsx"),
            ("c", "c"),
            ("c++", "cpp"),
            ("cpp", "cpp"),
            ("cs", "csharp"),
            ("c#", "csharp"),
            ("bash", "shell"),
            ("sh", "shell"),
            ("console", "shell"),
            ("go", "go"),
            ("golang", "go"),
            ("json", "json"),
            ("jsonc", "json"),
            ("yml", "yaml"),
            ("toml", "toml"),
            ("html", "html"),
            ("xml", "xml"),
            ("ps1", "powershell"),
            ("kotlin", "kotlin"),
            ("kt", "kotlin"),
            ("Rust", "rust"),
        ] {
            assert_eq!(fence_language(info), Some(id), "{info}");
        }
    }

    #[test]
    fn plain_unknown_and_empty_fences_stay_plain() {
        for info in ["", "text", "txt", "plaintext", "output", "nonsense-lang", "{.unknown}"] {
            assert_eq!(fence_language(info), None, "{info:?}");
        }
    }

    #[test]
    fn every_known_fence_language_has_a_highlighter() {
        for (_, id) in ALIASES {
            assert!(syntax::languages::language(id).is_some(), "{id}");
        }
    }

    #[test]
    fn segments_fill_gaps_and_ignore_overlaps_and_overruns() {
        let s = segments("fn x", &[(0..2, Tok::Keyword)]);
        assert_eq!(s, vec![("fn".to_string(), Some(Tok::Keyword)), (" x".to_string(), None)]);
        let s = segments("ab", &[(1..9, Tok::String), (0..1, Tok::Comment), (0..2, Tok::Number)]);
        assert_eq!(s, vec![("a".to_string(), Some(Tok::Comment)), ("b".to_string(), Some(Tok::String))]);
        assert_eq!(segments("", &[]), Vec::<(String, Option<Tok>)>::new());
        assert_eq!(segments("äö", &[(1..2, Tok::Type)]), vec![("ä".to_string(), None), ("ö".to_string(), Some(Tok::Type))]);
    }

    #[test]
    fn highlighting_colours_rust_and_respects_the_limits() {
        let h = highlight("rust", "fn main() {\n    let x = 1;\n}").expect("Färbung");
        assert_eq!(h.len(), 3);
        assert!(h[0].iter().any(|(s, t)| s == "fn" && *t == Some(Tok::Keyword)), "{:?}", h[0]);
        // Text bleibt unverändert
        assert_eq!(h[1].iter().map(|(s, _)| s.as_str()).collect::<String>(), "    let x = 1;");
        assert!(highlight("rust", "").is_none());
        assert!(highlight("no-such-language", "x").is_none());
        let long: String = (0..500).map(|i| format!("let a{i} = {i};\n")).collect();
        assert_eq!(highlight("rust", &long).unwrap().len(), MAX_LINES);
        let wide = "x".repeat(MAX_CHARS * 2);
        assert_eq!(highlight("rust", &wide).unwrap()[0].iter().map(|(s, _)| s.chars().count()).sum::<usize>(), MAX_CHARS);
    }

    #[test]
    fn the_cache_keeps_one_result_per_content() {
        let ctx = egui::Context::default();
        let a = cached(&ctx, "rust", "fn a() {}").unwrap();
        let b = cached(&ctx, "rust", "fn a() {}").unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert!(cached(&ctx, "rust", "fn b() {}").is_some());
        assert!(!Arc::ptr_eq(&a, &cached(&ctx, "rust", "fn b() {}").unwrap()));
    }
}
