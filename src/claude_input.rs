//! Eingabezeile von Claude Code im Terminal (#447): Steht dort ein noch nicht abgeschickter Entwurf?
//!
//! Claude Code zeichnet seine Eingabe als Kasten am unteren Rand: eine waagerechte Linie (`────`, ältere Fassungen
//! `╭───╮`), darunter die Zeile mit dem Prompt-Zeichen (`>`, `❯`, im Bash-/Merk-Modus `!`/`#`) und dem Text, dann wieder
//! eine Linie (`╰───╯`); darunter höchstens Hinweise, Statuszeile oder Vorschläge. Ein leeres Eingabefeld zeigt einen
//! Platzhalter bzw. Vorschlag in abgeschwächter Schrift (SGR 2, oft mit dem ersten Zeichen invers als Cursor).
//!
//! Grenzen (ehrlich, siehe Doku): Das ist eine Bildschirm-Analyse. Erkennt sie den Kasten nicht (andere Claude-Version,
//! Dialog statt Eingabe, sehr schmales Fenster), ist das Ergebnis `None` = unbekannt. Ein Platzhalter, den eine Version
//! nicht abgeschwächt, sondern nur grau färbt, sähe wie Text aus. Deshalb zählt das Ergebnis nur zusammen mit dem
//! Wissen, ob der Nutzer seit dem letzten Absenden etwas eingegeben hat (`terminal::Session::claude_draft`).

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::Term;

/// Eine Bildschirmzelle für die Analyse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub c: char,
    /// Abgeschwächt (SGR 2): Platzhalter und Vorschläge.
    pub dim: bool,
    /// Invers: der von Claude gezeichnete Cursor.
    pub inverse: bool,
}

/// So weit darf die untere Linie des Kastens über der letzten nicht leeren Zeile liegen (Hinweise, Statuszeile,
/// Vorschlagsliste für Slash-Befehle).
const MAX_BELOW: usize = 14;

/// Zeichen der Prompt-Zeile.
const MARKERS: &[char] = &['>', '❯', '›', '!', '#'];

fn blank(c: char) -> bool {
    c.is_whitespace() || c == '\0'
}

fn trimmed(row: &[Cell]) -> String {
    row.iter().map(|c| c.c).collect::<String>().trim_matches(blank).to_string()
}

/// Eine waagerechte Linie des Kastens: nur Linien- und Eckzeichen, mindestens 8 Striche.
fn is_rule(row: &[Cell]) -> bool {
    let t = trimmed(row);
    let dashes = t.chars().filter(|c| matches!(c, '─' | '━' | '╌' | '┄' | '═')).count();
    dashes >= 8 && t.chars().all(|c| matches!(c, '─' | '━' | '╌' | '┄' | '═' | '╭' | '╮' | '╰' | '╯' | '┌' | '┐' | '└' | '┘'))
}

/// Inhalt einer Kastenzeile ohne seitlichen Rahmen (`│`).
fn inner(row: &[Cell]) -> &[Cell] {
    let first = row.iter().position(|c| !blank(c.c));
    let last = row.iter().rposition(|c| !blank(c.c));
    match (first, last) {
        (Some(a), Some(b)) if a < b && row[a].c == '│' && row[b].c == '│' => &row[a + 1..b],
        (Some(a), Some(b)) if a == b && row[a].c == '│' => &[],
        _ => row,
    }
}

/// Erste Zeile ab dem Prompt-Zeichen: der Text dahinter (ohne das Zeichen und ein folgendes Leerzeichen); `None`, wenn
/// die Zeile nicht mit einem Prompt-Zeichen beginnt.
fn after_marker(row: &[Cell]) -> Option<&[Cell]> {
    let row = inner(row);
    let i = row.iter().position(|c| !blank(c.c))?;
    if !MARKERS.contains(&row[i].c) {
        return None;
    }
    let rest = &row[i + 1..];
    match rest.first() {
        None => Some(rest),
        Some(c) if blank(c.c) => Some(&rest[1..]),
        _ => None,
    }
}

/// Steht in der Eingabezeile von Claude Code ein Entwurf? `Some(true)` = Text, `Some(false)` = leer (auch nur Platzhalter
/// oder Vorschlag), `None` = kein Eingabekasten erkannt. `rows` = sichtbare Bildschirmzeilen von oben nach unten.
pub fn draft_in(rows: &[Vec<Cell>]) -> Option<bool> {
    let last = rows.iter().rposition(|r| r.iter().any(|c| !blank(c.c)))?;
    let mut j = last + 1;
    while j > 0 {
        j -= 1;
        if last - j > MAX_BELOW {
            return None;
        }
        if !is_rule(&rows[j]) {
            continue;
        }
        // Obere Linie über der unteren suchen; dazwischen muss die erste Zeile die Prompt-Zeile sein.
        let Some(i) = (0..j).rev().find(|i| is_rule(&rows[*i])) else { return None };
        if i + 1 < j {
            if let Some(first) = after_marker(&rows[i + 1]) {
                let mut cells: Vec<Cell> = first.to_vec();
                for r in &rows[i + 2..j] {
                    cells.extend_from_slice(inner(r));
                }
                return Some(has_text(&cells));
            }
        }
    }
    None
}

/// Echter Text im Eingabebereich? Abgeschwächte Zellen (Platzhalter, Vorschlag) zählen nicht, ebenso der inverse
/// Cursor auf dem ersten Zeichen eines Platzhalters.
fn has_text(cells: &[Cell]) -> bool {
    let shown: Vec<Cell> = cells.iter().copied().filter(|c| !blank(c.c)).collect();
    match shown.iter().filter(|c| !c.dim).count() {
        0 => false,
        // Cursor auf dem ersten Zeichen eines (sonst abgeschwächten) Platzhalters.
        1 => !(shown[0].inverse && !shown[0].dim && shown.len() > 1 && shown[1..].iter().all(|c| c.dim)),
        _ => true,
    }
}

/// Sichtbarer Bildschirm eines Terminals als Zellen (unabhängig davon, wie weit gescrollt ist).
pub fn screen_cells<T: EventListener>(t: &Term<T>) -> Vec<Vec<Cell>> {
    let g = t.grid();
    (0..g.screen_lines() as i32)
        .map(|r| {
            let row = &g[Line(r)];
            (0..g.columns())
                .filter_map(|c| {
                    let cell = &row[Column(c)];
                    if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                        return None;
                    }
                    Some(Cell { c: cell.c, dim: cell.flags.contains(Flags::DIM), inverse: cell.flags.contains(Flags::INVERSE) })
                })
                .collect()
        })
        .collect()
}

/// [`draft_in`] für ein Terminal.
pub fn draft_of<T: EventListener>(t: &Term<T>) -> Option<bool> {
    draft_in(&screen_cells(t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    /// Bytes durch die echte Emulation schicken (80 × 24) und die Eingabezeile auswerten.
    fn draft(bytes: &str) -> Option<bool> {
        let mut term = Term::new(Config::default(), &TermSize::new(80, 24), VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut term, bytes.as_bytes());
        draft_of(&term)
    }

    const RULE: &str = "────────────────────────────────────────────────────────────────────────────────";
    const DIM: &str = "\x1b[2m";
    const INV: &str = "\x1b[7m";
    const OFF: &str = "\x1b[0m";

    /// Bildschirm wie Claude Code 2.x: Verlauf, Linie, Prompt-Zeile(n), Linie, Hinweis.
    fn v2(input: &[&str]) -> String {
        let mut s = String::from("● Fertig. Die Tests laufen.\r\n\r\n> frühere Frage des Nutzers\r\n\r\n");
        s += RULE;
        for (n, l) in input.iter().enumerate() {
            s += "\r\n";
            s += if n == 0 { ">\u{a0}" } else { "  " };
            s += l;
        }
        s += "\r\n";
        s += RULE;
        s += &format!("\r\n  {DIM}? for shortcuts{OFF}");
        s
    }

    #[test]
    fn empty_input_and_placeholders_are_not_a_draft() {
        assert_eq!(draft(&v2(&[""])), Some(false), "leer");
        assert_eq!(draft(&v2(&[&format!("{INV} {OFF}")])), Some(false), "nur Cursor");
        assert_eq!(draft(&v2(&[&format!("{INV}T{OFF}{DIM}ry \"refactor main.rs\"{OFF}")])), Some(false), "Platzhalter mit Cursor");
        assert_eq!(draft(&v2(&[&format!("{DIM}run the tests{OFF}")])), Some(false), "Vorschlag ohne Cursor");
    }

    #[test]
    fn typed_text_is_a_draft() {
        assert_eq!(draft(&v2(&[&format!("Ticket ist angelegt{INV} {OFF}")])), Some(true));
        assert_eq!(draft(&v2(&[&format!("{INV}a{OFF}")])), Some(true), "ein Zeichen, Cursor darauf");
        assert_eq!(draft(&v2(&[&format!("ab{INV}c{OFF}")])), Some(true), "Cursor auf dem letzten Zeichen");
        assert_eq!(draft(&v2(&["", "zweite Zeile"])), Some(true), "Entwurf beginnt mit einer leeren Zeile");
        assert_eq!(draft(&v2(&["[Pasted text #1 +20 lines]"])), Some(true));
        assert_eq!(draft(&v2(&["/comp"])), Some(true), "angefangener Slash-Befehl");
    }

    #[test]
    fn old_rounded_box_and_bash_mode() {
        let boxed = |text: &str| {
            format!(
                "Verlauf\r\n╭{}╮\r\n│ > {text}{}│\r\n╰{}╯\r\n  {DIM}? for shortcuts{OFF}",
                "─".repeat(78),
                " ".repeat(75usize.saturating_sub(text.chars().count())),
                "─".repeat(78)
            )
        };
        assert_eq!(draft(&boxed("")), Some(false));
        assert_eq!(draft(&boxed("hallo")), Some(true));
        let bash = format!("{RULE}\r\n!\u{a0}npm test\r\n{RULE}\r\n");
        assert_eq!(draft(&bash), Some(true));
    }

    #[test]
    fn suggestions_below_the_box_do_not_hide_it() {
        let mut s = v2(&["/co"]);
        for cmd in ["/compact", "/config", "/context", "/cost"] {
            s += &format!("\r\n  {cmd}   beschreibung");
        }
        assert_eq!(draft(&s), Some(true));
    }

    #[test]
    fn no_input_box_is_unknown() {
        assert_eq!(draft("PS C:\\work> npm run dev\r\nready on http://localhost:3000"), None, "Shell");
        assert_eq!(draft(""), None, "leer");
        // Linien ohne Prompt-Zeile dazwischen (z. B. eine Tabelle oder ein Dialog).
        assert_eq!(draft(&format!("{RULE}\r\n Do you want to proceed?\r\n ❯ 1. Yes\r\n{RULE}\r\n")), None);
        // Eine Markdown-Linie mit Zitat hoch oben im Verlauf zählt nicht als Eingabe (zu weit von unten).
        let mut s = format!("{RULE}\r\n> Zitat\r\n{RULE}\r\n");
        for n in 0..16 {
            s += &format!("Zeile {n}\r\n");
        }
        assert_eq!(draft(&s), None);
    }

    #[test]
    fn only_user_input_counts_and_enter_submits() {
        use crate::terminal::user_input_effect;
        use crate::vtkeys::{Phase, TeeInput};
        use eframe::egui::{Key, Modifiers};
        let key = |key: Key, mods: Modifiers, phase: Phase| TeeInput::Key { key, physical: None, mods, phase, numpad: false, text: None };
        assert_eq!(user_input_effect(&key(Key::Enter, Modifiers::NONE, Phase::Press)), Some(true), "Enter schickt ab");
        assert_eq!(user_input_effect(&key(Key::Enter, Modifiers::SHIFT, Phase::Press)), Some(false), "Umschalt+Enter: neue Zeile");
        assert_eq!(user_input_effect(&key(Key::Enter, Modifiers::NONE, Phase::Release)), None, "Loslassen zählt nicht");
        assert_eq!(user_input_effect(&key(Key::A, Modifiers::NONE, Phase::Press)), Some(false));
        assert_eq!(user_input_effect(&key(Key::ArrowUp, Modifiers::NONE, Phase::Press)), Some(false), "Verlauf holt Text in die Zeile");
        assert_eq!(user_input_effect(&TeeInput::Text { text: "x".into(), mods: Modifiers::NONE, numpad: false }), Some(false));
        assert_eq!(user_input_effect(&TeeInput::Paste { text: "x".into(), user: true }), Some(false), "Einfügen des Nutzers");
        assert_eq!(user_input_effect(&TeeInput::Paste { text: "x".into(), user: false }), None, "Warteschlange, Agenten, App");
        assert_eq!(user_input_effect(&TeeInput::Bytes(b"x".to_vec())), None);
    }

    #[test]
    fn draft_verdict_needs_user_input_and_a_visible_text() {
        use crate::terminal::{draft_verdict, TYPING_GRACE_MS};
        let late = TYPING_GRACE_MS + 1;
        // Nichts getippt (nur Agenten, Platzhalter, Vorschläge): nie ein Entwurf – auch wenn die Analyse Text sähe.
        assert_eq!(draft_verdict(false, late, Some(true)), (false, false));
        // Tippt gerade: Entwurf, auch wenn Claude ihn noch nicht gezeichnet hat.
        assert_eq!(draft_verdict(true, 0, Some(false)), (true, true));
        assert_eq!(draft_verdict(true, late, Some(true)), (true, true));
        // Leer gezeigt: erledigt (abgeschickt, gelöscht, Strg+C).
        assert_eq!(draft_verdict(true, late, Some(false)), (false, false));
        // Nicht erkannt: kein Entwurf (Verhalten wie vor 3.5.1), das Merkmal bleibt für später.
        assert_eq!(draft_verdict(true, late, None), (false, true));
    }

    #[test]
    fn the_lowest_box_counts() {
        // Oben im Verlauf ein Zitat zwischen zwei Linien mit Text, unten die leere Eingabe.
        let s = format!("{RULE}\r\n> zitierter Text\r\n{RULE}\r\nAntwort\r\n{}", v2(&[""]));
        assert_eq!(draft(&s), Some(false));
    }
}
