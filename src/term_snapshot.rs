//! Abbild eines Terminals als VT-Bytes (#475, Entscheidung 6): Der alte Hub schreibt vor einem Update/Neustart den
//! Zustand jeder Sitzung als Bytefolge, die ein frisches Terminal derselben Größe in denselben Zustand bringt
//! (Verlauf, Bildschirm mit Farben/Attributen/Links, alternativer Bildschirm, Cursor, Programmfarben, Modi). Der neue
//! Hub verarbeitet zuerst dieses Abbild und danach die Rohbytes, die der Sitzungs-Host seitdem gepuffert hat.
//!
//! Nicht enthalten (bewusst, Entscheidung 21): Zeilennummern/Marken des Hubs (beginnen neu), Scrollbereich und
//! Zeichensätze (in `alacritty_terminal` nicht lesbar; Vollbildprogramme zeichnen beim nächsten Größenwechsel neu).

#![allow(dead_code)] // bis zur Hub-Anbindung (#475)

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::COUNT as COLOR_COUNT;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use std::fmt::Write as _;

/// Abbild von `t` als VT-Bytes. Braucht `&mut`, weil der verdeckte Hauptbildschirm bei aktivem alternativem
/// Bildschirm nur über einen Wechsel lesbar ist; danach ist der Zustand von `t` wieder derselbe (bis auf Auswahl).
pub fn snapshot<T: EventListener>(t: &mut Term<T>) -> Vec<u8> {
    let mut out = String::new();
    // Frischer Ausgangszustand: alles zurücksetzen, Umbruch an (für das Schreiben der Zeilen nötig).
    out.push_str("\x1b[0m\x1b[?7h");
    let alt_on = t.mode().contains(TermMode::ALT_SCREEN);
    if alt_on {
        let alt = t.grid().clone();
        t.swap_alt();
        write_grid(&mut out, t.grid(), true);
        cursor_to(&mut out, t.grid());
        t.swap_alt();
        *t.grid_mut() = alt;
        // Hauptbildschirm-Cursor merken und umschalten (wie das Programm es getan hat), dann den alternativen Inhalt.
        out.push_str("\x1b[?1049h\x1b[H");
        write_grid(&mut out, t.grid(), false);
    } else {
        write_grid(&mut out, t.grid(), true);
    }
    // Programmfarben (OSC 4/10/11/12); nicht gesetzte bleiben beim Theme.
    let colors = t.colors();
    for i in 0..COLOR_COUNT {
        if let Some(c) = colors[i] {
            let rgb = format!("rgb:{:02x}/{:02x}/{:02x}", c.r, c.g, c.b);
            match i {
                0..=255 => {
                    let _ = write!(out, "\x1b]4;{i};{rgb}\x1b\\");
                }
                256 => {
                    let _ = write!(out, "\x1b]10;{rgb}\x1b\\");
                }
                257 => {
                    let _ = write!(out, "\x1b]11;{rgb}\x1b\\");
                }
                258 => {
                    let _ = write!(out, "\x1b]12;{rgb}\x1b\\");
                }
                _ => {}
            }
        }
    }
    modes(&mut out, *t.mode());
    cursor_to(&mut out, t.grid());
    out.into_bytes()
}

/// Modi, die Programme setzen (nach dem Inhalt, damit z. B. „kein Umbruch“ das Schreiben nicht stört).
fn modes(out: &mut String, m: TermMode) {
    let dec = [
        (TermMode::APP_CURSOR, 1),
        (TermMode::ORIGIN, 6),
        (TermMode::MOUSE_REPORT_CLICK, 1000),
        (TermMode::MOUSE_DRAG, 1002),
        (TermMode::MOUSE_MOTION, 1003),
        (TermMode::FOCUS_IN_OUT, 1004),
        (TermMode::UTF8_MOUSE, 1005),
        (TermMode::SGR_MOUSE, 1006),
        (TermMode::URGENCY_HINTS, 1042),
        (TermMode::BRACKETED_PASTE, 2004),
    ];
    for (flag, n) in dec {
        if m.contains(flag) {
            let _ = write!(out, "\x1b[?{n}h");
        }
    }
    // Standardmäßig an: nur das Ausschalten schreiben.
    if !m.contains(TermMode::LINE_WRAP) {
        out.push_str("\x1b[?7l");
    }
    if !m.contains(TermMode::ALTERNATE_SCROLL) {
        out.push_str("\x1b[?1007l");
    }
    if !m.contains(TermMode::SHOW_CURSOR) {
        out.push_str("\x1b[?25l");
    }
    if m.contains(TermMode::APP_KEYPAD) {
        out.push_str("\x1b=");
    }
    if m.contains(TermMode::INSERT) {
        out.push_str("\x1b[4h");
    }
    if m.contains(TermMode::LINE_FEED_NEW_LINE) {
        out.push_str("\x1b[20h");
    }
    let kitty = kitty_flags(m);
    if kitty != 0 {
        let _ = write!(out, "\x1b[={kitty};1u");
    }
}

fn kitty_flags(m: TermMode) -> u8 {
    [
        TermMode::DISAMBIGUATE_ESC_CODES,
        TermMode::REPORT_EVENT_TYPES,
        TermMode::REPORT_ALTERNATE_KEYS,
        TermMode::REPORT_ALL_KEYS_AS_ESC,
        TermMode::REPORT_ASSOCIATED_TEXT,
    ]
    .iter()
    .enumerate()
    .filter(|(_, f)| m.contains(**f))
    .fold(0, |acc, (i, _)| acc | (1 << i))
}

/// Cursor an seine Stelle und Stift (Farben/Attribute) wie im Original.
fn cursor_to(out: &mut String, g: &Grid<Cell>) {
    let p = g.cursor.point;
    out.push_str("\x1b[0m");
    pen(out, &g.cursor.template, &Cell::default());
    let _ = write!(out, "\x1b[{};{}H", p.line.0 + 1, p.column.0 + 1);
}

/// Alle Zeilen (mit Verlauf, wenn `history`) schreiben; der Cursor steht danach in der letzten Bildschirmzeile.
fn write_grid(out: &mut String, g: &Grid<Cell>, history: bool) {
    let cols = g.columns();
    let top = if history { -(g.history_size() as i32) } else { 0 };
    let bottom = g.screen_lines() as i32 - 1;
    let mut cur = Cell::default();
    let mut link: Option<String> = None;
    for l in top..=bottom {
        let row = &g[Line(l)];
        let wrapped = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        // Leere Standardzellen am Ende weglassen (nicht bei umbrochenen Zeilen: dort zählt die volle Breite).
        let mut end = cols;
        if !wrapped {
            while end > 0 && is_blank(&row[Column(end - 1)]) {
                end -= 1;
            }
        }
        for c in 0..end {
            let cell = &row[Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let want = cell.hyperlink().map(|h| format!("{};{}", h.id(), h.uri()));
            if want != link {
                match &want {
                    Some(h) => {
                        let (id, uri) = h.split_once(';').unwrap_or(("", h));
                        let _ = write!(out, "\x1b]8;id={id};{uri}\x1b\\");
                    }
                    None => out.push_str("\x1b]8;;\x1b\\"),
                }
                link = want;
            }
            if !same_pen(cell, &cur) {
                out.push_str("\x1b[0m");
                pen(out, cell, &Cell::default());
                cur = cell.clone();
                cur.c = ' ';
            }
            out.push(cell.c);
            if let Some(zw) = cell.zerowidth() {
                out.extend(zw.iter());
            }
        }
        if l < bottom && !wrapped {
            // Zeilenende: Hintergrund nicht in die nächste Zeile ziehen.
            if !same_pen(&Cell::default(), &cur) {
                out.push_str("\x1b[0m");
                cur = Cell::default();
            }
            out.push_str("\r\n");
        }
    }
    if link.is_some() {
        out.push_str("\x1b]8;;\x1b\\");
    }
    out.push_str("\x1b[0m");
}

fn is_blank(c: &Cell) -> bool {
    c.c == ' '
        && c.fg == Color::Named(NamedColor::Foreground)
        && c.bg == Color::Named(NamedColor::Background)
        && (c.flags - Flags::WRAPLINE).is_empty()
        && c.extra.is_none()
}

fn same_pen(a: &Cell, b: &Cell) -> bool {
    let attr = !(Flags::WRAPLINE | Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
    a.fg == b.fg && a.bg == b.bg && (a.flags & attr) == (b.flags & attr) && a.underline_color() == b.underline_color()
}

/// SGR für die Attribute von `c` (nach einem `SGR 0`).
fn pen(out: &mut String, c: &Cell, _base: &Cell) {
    let mut p: Vec<String> = Vec::new();
    let f = c.flags;
    if f.contains(Flags::BOLD) {
        p.push("1".into());
    }
    if f.contains(Flags::DIM) {
        p.push("2".into());
    }
    if f.contains(Flags::ITALIC) {
        p.push("3".into());
    }
    if f.contains(Flags::UNDERCURL) {
        p.push("4:3".into());
    } else if f.contains(Flags::DOTTED_UNDERLINE) {
        p.push("4:4".into());
    } else if f.contains(Flags::DASHED_UNDERLINE) {
        p.push("4:5".into());
    } else if f.contains(Flags::DOUBLE_UNDERLINE) {
        p.push("21".into());
    } else if f.contains(Flags::UNDERLINE) {
        p.push("4".into());
    }
    if f.contains(Flags::INVERSE) {
        p.push("7".into());
    }
    if f.contains(Flags::HIDDEN) {
        p.push("8".into());
    }
    if f.contains(Flags::STRIKEOUT) {
        p.push("9".into());
    }
    if let Some(s) = color(c.fg, 30, 90, 38) {
        p.push(s);
    }
    if let Some(s) = color(c.bg, 40, 100, 48) {
        p.push(s);
    }
    if let Some(u) = c.underline_color() {
        match u {
            Color::Spec(rgb) => p.push(format!("58;2;{};{};{}", rgb.r, rgb.g, rgb.b)),
            Color::Indexed(i) => p.push(format!("58;5;{i}")),
            Color::Named(n) => {
                if let Some(i) = named_index(n) {
                    p.push(format!("58;5;{i}"));
                }
            }
        }
    }
    if !p.is_empty() {
        let _ = write!(out, "\x1b[{}m", p.join(";"));
    }
}

/// Index 0–15 einer benannten Farbe (gedimmte wie ihre Grundfarbe; Vorder-/Hintergrund = Standard, `None`).
fn named_index(n: NamedColor) -> Option<u8> {
    let v = n as usize;
    match v {
        0..=15 => Some(v as u8),
        _ => {
            let dim0 = NamedColor::DimBlack as usize;
            (dim0..dim0 + 8).contains(&v).then(|| (v - dim0) as u8)
        }
    }
}

fn color(c: Color, base: u8, bright: u8, ext: u8) -> Option<String> {
    match c {
        Color::Spec(rgb) => Some(format!("{ext};2;{};{};{}", rgb.r, rgb.g, rgb.b)),
        Color::Indexed(i) => Some(format!("{ext};5;{i}")),
        Color::Named(n) => named_index(n).map(|i| if i < 8 { (base + i).to_string() } else { (bright + i - 8).to_string() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(cols: usize, rows: usize) -> Term<VoidListener> {
        Term::new(Config { scrolling_history: 1000, kitty_keyboard: true, ..Config::default() }, &TermSize::new(cols, rows), VoidListener)
    }

    fn feed(t: &mut Term<VoidListener>, bytes: &[u8]) {
        let mut p: Processor = Processor::new();
        p.advance(t, bytes);
    }

    /// Alle Zellen (Verlauf + Bildschirm) als vergleichbare Liste: Zeichen, Farben, Attribute, Links.
    fn cells(g: &Grid<Cell>) -> Vec<String> {
        let mut v = Vec::new();
        for l in -(g.history_size() as i32)..g.screen_lines() as i32 {
            let row = &g[Line(l)];
            let mut s = String::new();
            for c in 0..g.columns() {
                let cell = &row[Column(c)];
                let _ = write!(s, "{}|{:?}|{:?}|{:?}|{:?}|{:?};", cell.c, cell.fg, cell.bg, cell.flags, cell.underline_color(), cell.hyperlink().map(|h| h.uri().to_string()));
            }
            v.push(s);
        }
        v
    }

    fn round_trip(input: &[u8], cols: usize, rows: usize) -> (Term<VoidListener>, Term<VoidListener>) {
        let mut a = term(cols, rows);
        feed(&mut a, input);
        let before = cells(a.grid());
        let snap = snapshot(&mut a);
        assert_eq!(cells(a.grid()), before, "das Abbild verändert das Original nicht");
        let mut b = term(cols, rows);
        feed(&mut b, &snap);
        (a, b)
    }

    fn assert_same(a: &Term<VoidListener>, b: &Term<VoidListener>) {
        assert_eq!(a.grid().history_size(), b.grid().history_size(), "gleich viel Verlauf");
        assert_eq!(cells(a.grid()), cells(b.grid()));
        assert_eq!(a.grid().cursor.point, b.grid().cursor.point, "Cursor");
        assert_eq!(*a.mode(), *b.mode(), "Modi");
        for i in 0..COLOR_COUNT {
            assert_eq!(a.colors()[i], b.colors()[i], "Farbe {i}");
        }
    }

    #[test]
    fn text_colors_attributes_and_history_survive() {
        let mut input = Vec::new();
        for i in 0..40 {
            input.extend(format!("\x1b[3{}mZeile {i} \x1b[1;4mfett\x1b[0m \x1b[48;5;200mbunt\x1b[0m \x1b[38;2;1;2;3mrgb\x1b[0m\r\n", i % 8).bytes());
        }
        input.extend("Breit: 日本語 und e\u{301} \x1b]8;id=x;https://example.com\x1b\\Link\x1b]8;;\x1b\\ Ende".bytes());
        input.extend(b"\r\n\x1b[41m   \x1b[0m");
        let (a, b) = round_trip(&input, 30, 10);
        assert_same(&a, &b);
    }

    #[test]
    fn wrapped_lines_stay_wrapped() {
        let long = "x".repeat(75);
        let (a, b) = round_trip(format!("{long}\r\nkurz\r\n").as_bytes(), 20, 6);
        assert_same(&a, &b);
    }

    #[test]
    fn the_alternate_screen_and_the_hidden_primary_survive() {
        let input = b"prompt$ vim\r\nzweite Zeile\x1b[?1049h\x1b[H\x1b[2J\x1b[44mVollbild\x1b[0m\x1b[5;3HCursor\x1b[?1h\x1b[?2004h\x1b[?1006h\x1b[?1000h";
        let (mut a, mut b) = round_trip(input, 30, 8);
        assert_same(&a, &b);
        // Nach dem Verlassen ist auch der Hauptbildschirm gleich.
        feed(&mut a, b"\x1b[?1049l");
        feed(&mut b, b"\x1b[?1049l");
        assert_same(&a, &b);
    }

    #[test]
    fn program_colors_modes_and_the_pen_survive() {
        let input = b"\x1b]11;rgb:10/20/30\x1b\\\x1b]4;3;rgb:aa/bb/cc\x1b\\\x1b[?25l\x1b[?7l\x1b[=5;1u\x1b=abc\x1b[3;7H\x1b[1;35m";
        let (a, b) = round_trip(input, 20, 5);
        assert_same(&a, &b);
        assert_eq!(a.grid().cursor.template.fg, b.grid().cursor.template.fg, "Stift");
        assert_eq!(a.grid().cursor.template.flags, b.grid().cursor.template.flags);
    }

    #[test]
    fn an_empty_terminal_stays_empty() {
        let (a, b) = round_trip(b"", 10, 4);
        assert_same(&a, &b);
    }
}
