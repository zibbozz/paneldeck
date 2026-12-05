//! Aufteilen nach Struktur (Entscheidung 8): Kapitel bleiben getrennt, innerhalb eines Kapitels werden Absätze zu
//! Abschnitten von etwa `target` Tokens zusammengefasst; zu lange Absätze werden an Satz-, dann an Wortgrenzen geteilt.
//! Jeder neue Abschnitt beginnt mit dem Ende des vorigen (`overlap` Prozent), damit kein Gedanke an der Grenze verloren
//! geht. Seitenzahlen wandern mit (Beginn und Ende je Abschnitt).

use crate::llm::estimate_tokens;

/// Ein Absatz der Quelle mit Kapitel und Seite.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Block {
    pub chapter: String,
    pub page: Option<u32>,
    pub text: String,
}

/// Ein fertiger Abschnitt.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Piece {
    pub chapter: String,
    pub page: Option<u32>,
    pub page_end: Option<u32>,
    pub text: String,
    pub tokens: usize,
}

/// Teilt Text in Absätze (Leerzeilen; einzelne Zeilenumbrüche werden zu Leerzeichen, außer vor Listenpunkten).
pub fn paragraphs(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            if !cur.trim().is_empty() {
                out.push(cur.trim().to_string());
            }
            cur.clear();
            continue;
        }
        let list = t.starts_with("- ") || t.starts_with("* ") || t.starts_with("• ") || t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.contains(". ");
        if !cur.is_empty() {
            // Silbentrennung am Zeilenende („Wis-\nsen“) zusammenziehen.
            if cur.ends_with('-') && !cur.ends_with(" -") && t.chars().next().is_some_and(char::is_lowercase) {
                cur.pop();
            } else {
                cur.push(if list { '\n' } else { ' ' });
            }
        }
        cur.push_str(t);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// Sätze (an `.`, `!`, `?`, `。` gefolgt von Leerraum).
fn sentences(p: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = p.chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(c);
        if matches!(c, '.' | '!' | '?' | '。') && chars.peek().is_none_or(|n| n.is_whitespace()) {
            out.push(cur.trim().to_string());
            cur.clear();
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// Teilt ein zu langes Stück in Teile von höchstens `max` Tokens (Satz-, sonst Wortgrenzen, sonst hart).
fn split_long(p: &str, max: usize) -> Vec<String> {
    if estimate_tokens(p) <= max {
        return vec![p.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let push = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.trim().is_empty() {
            out.push(cur.trim().to_string());
        }
        cur.clear();
    };
    for s in sentences(p) {
        let parts = if estimate_tokens(&s) > max { split_words(&s, max) } else { vec![s] };
        for part in parts {
            if !cur.is_empty() && estimate_tokens(&cur) + estimate_tokens(&part) + 1 > max {
                push(&mut cur, &mut out);
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(&part);
        }
    }
    push(&mut cur, &mut out);
    out
}

fn split_words(s: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for w in s.split_whitespace() {
        // Ein einzelnes Riesenwort (Tabellen, Base64 …) hart teilen.
        let pieces: Vec<String> = if estimate_tokens(w) > max { w.chars().collect::<Vec<_>>().chunks(max.max(1) * 2).map(|c| c.iter().collect()).collect() } else { vec![w.to_string()] };
        for w in pieces {
            if !cur.is_empty() && estimate_tokens(&cur) + estimate_tokens(&w) + 1 > max {
                out.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(&w);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Ende eines Texts mit etwa `tokens` Tokens (ab einer Wortgrenze) für die Überlappung.
fn tail(text: &str, tokens: usize) -> String {
    if tokens == 0 {
        return String::new();
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut start = words.len();
    let mut n = 0;
    while start > 0 {
        let t = estimate_tokens(words[start - 1]) + 1;
        if n + t > tokens {
            break;
        }
        n += t;
        start -= 1;
    }
    words[start..].join(" ")
}

/// Abschnitte aus Absätzen. `target` = Tokens je Abschnitt, `overlap` = Prozent Überlappung (0–50).
pub fn chunk(blocks: &[Block], target: usize, overlap: u8) -> Vec<Piece> {
    let target = target.max(50);
    let ov = target * overlap.min(50) as usize / 100;
    let mut out: Vec<Piece> = Vec::new();
    let mut i = 0;
    while i < blocks.len() {
        // Ein Kapitel nach dem anderen.
        let chapter = blocks[i].chapter.clone();
        let mut j = i;
        while j < blocks.len() && blocks[j].chapter == chapter {
            j += 1;
        }
        // Teile des Kapitels: (Seite, Text), zu lange Absätze geteilt.
        let mut parts: Vec<(Option<u32>, String)> = Vec::new();
        for b in &blocks[i..j] {
            for p in paragraphs(&b.text) {
                for s in split_long(&p, target.saturating_sub(ov).max(50)) {
                    parts.push((b.page, s));
                }
            }
        }
        let mut cur = Piece { chapter: chapter.clone(), ..Default::default() };
        let mut has_new = false;
        for (page, text) in parts {
            let t = estimate_tokens(&text);
            if has_new && cur.tokens + t + 1 > target {
                let prev = std::mem::take(&mut cur);
                let carry = tail(&prev.text, ov);
                out.push(prev);
                cur = Piece { chapter: chapter.clone(), ..Default::default() };
                if !carry.is_empty() {
                    cur.text = carry;
                    cur.tokens = estimate_tokens(&cur.text);
                    cur.page = out.last().and_then(|p| p.page_end);
                    cur.page_end = cur.page;
                }
            }
            if cur.page.is_none() {
                cur.page = page;
            }
            if page.is_some() {
                cur.page_end = page;
            }
            if !cur.text.is_empty() {
                cur.text.push_str("\n\n");
            }
            cur.text.push_str(&text);
            cur.tokens = estimate_tokens(&cur.text);
            has_new = true;
        }
        if has_new {
            out.push(cur);
        }
        i = j;
    }
    out
}
