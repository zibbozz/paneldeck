//! Text einer Seite als Zeichen mit Rechtecken (aus PDFium): Treffer unter der Maus, Auswahl → Text, Suche, Zeilen-
//! rechtecke für Markierungen und Hervorhebungen. Reine Funktionen (testbar ohne PDFium).

use super::model::PdfRect;
use std::ops::Range;

/// Ein Zeichen mit Rechteck in Seitenkoordinaten (Zeilenumbrüche von PDFium haben oft ein leeres Rechteck).
#[derive(Clone, Debug, PartialEq)]
pub struct TChar {
    pub c: char,
    pub rect: PdfRect,
}

impl TChar {
    fn has_box(&self) -> bool {
        self.rect[2] > self.rect[0] && self.rect[3] > self.rect[1]
    }
}

/// Text eines Bereichs (Zeichenindizes); PDFium liefert Zeilenumbrüche als `\r\n`, hier wird daraus `\n`.
pub fn text_of(chars: &[TChar], r: Range<usize>) -> String {
    let r = r.start.min(chars.len())..r.end.min(chars.len());
    let s: String = chars[r].iter().map(|c| c.c).collect();
    s.replace("\r\n", "\n").replace('\r', "\n").replace('\u{2}', "")
}

/// Ganzer Seitentext.
pub fn page_text(chars: &[TChar]) -> String {
    text_of(chars, 0..chars.len())
}

/// Index des Zeichens an (x, y) (Seitenkoordinaten): das Zeichen, dessen Rechteck den Punkt enthält, sonst das nächste
/// auf derselben Zeile (höchstens `slack` Punkte daneben).
pub fn hit(chars: &[TChar], x: f32, y: f32, slack: f32) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, c) in chars.iter().enumerate() {
        if !c.has_box() {
            continue;
        }
        let r = c.rect;
        if x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3] {
            return Some(i);
        }
        if y >= r[1] - slack && y <= r[3] + slack {
            let dx = if x < r[0] { r[0] - x } else if x > r[2] { x - r[2] } else { 0.0 };
            let dy = if y < r[1] { r[1] - y } else if y > r[3] { y - r[3] } else { 0.0 };
            let d = dx + dy * 2.0;
            if d <= slack * 2.0 && best.is_none_or(|(_, bd)| d < bd) {
                best = Some((i, d));
            }
        }
    }
    best.map(|(i, _)| i)
}

/// Für die Auswahl beim Ziehen: Zeichen vor oder nach dem Punkt. Liefert den Index, an dem die Auswahl endet (Cursor-
/// Position zwischen Zeichen): bei einem Treffer links oder rechts der Mitte.
pub fn caret_at(chars: &[TChar], x: f32, y: f32) -> Option<usize> {
    let i = hit(chars, x, y, 12.0)?;
    let r = chars[i].rect;
    Some(if x > (r[0] + r[2]) / 2.0 { i + 1 } else { i })
}

/// Suche: alle Treffer als Zeichenbereiche. Groß/klein egal, wenn `case` falsch. Leerraum im Suchtext passt auf
/// beliebigen Leerraum (auch Zeilenumbruch) im Seitentext.
pub fn search(chars: &[TChar], query: &str, case: bool) -> Vec<Range<usize>> {
    let fold = |c: char| -> char {
        if case {
            c
        } else {
            c.to_lowercase().next().unwrap_or(c)
        }
    };
    let q: Vec<char> = query.chars().map(fold).collect();
    let q: Vec<char> = {
        // Leerraum zusammenfassen
        let mut v: Vec<char> = Vec::new();
        for c in q {
            if c.is_whitespace() {
                if v.last().is_some_and(|l| *l != ' ') && !v.is_empty() {
                    v.push(' ');
                }
            } else {
                v.push(c);
            }
        }
        while v.last() == Some(&' ') {
            v.pop();
        }
        v
    };
    if q.is_empty() {
        return Vec::new();
    }
    let t: Vec<char> = chars.iter().map(|c| fold(c.c)).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        let mut ti = i;
        let mut qi = 0;
        while qi < q.len() && ti < t.len() {
            if q[qi] == ' ' {
                if !t[ti].is_whitespace() {
                    break;
                }
                while ti < t.len() && t[ti].is_whitespace() {
                    ti += 1;
                }
                qi += 1;
            } else if t[ti] == q[qi] {
                ti += 1;
                qi += 1;
            } else {
                break;
            }
        }
        if qi == q.len() {
            out.push(i..ti);
            i = ti.max(i + 1);
            if out.len() >= 10_000 {
                break;
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Rechtecke je Zeile für einen Bereich (für Hervorhebung der Auswahl und Text-Markierungen). Zeichen gehören zur selben
/// Zeile, wenn sich ihre Höhen deutlich überlappen.
pub fn line_rects(chars: &[TChar], r: Range<usize>) -> Vec<PdfRect> {
    let mut out: Vec<PdfRect> = Vec::new();
    for c in chars[r.start.min(chars.len())..r.end.min(chars.len())].iter().filter(|c| c.has_box() && !c.c.is_whitespace() || c.has_box() && c.c == ' ') {
        let b = c.rect;
        if let Some(last) = out.last_mut() {
            let overlap = (last[3].min(b[3]) - last[1].max(b[1])).max(0.0);
            let h = (last[3] - last[1]).min(b[3] - b[1]).max(0.1);
            if overlap / h > 0.5 && b[0] >= last[0] - 2.0 {
                *last = [last[0].min(b[0]), last[1].min(b[1]), last[2].max(b[2]), last[3].max(b[3])];
                continue;
            }
        }
        out.push(b);
    }
    out
}
