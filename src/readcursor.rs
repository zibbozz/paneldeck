//! Lese-Cursor, „nur Neues lesen“ und Warten auf Ausgabe (#460, Details 22–24).
//!
//! **Cursor** (`read_terminal`, `read_process_output`, `read_chat`, `wait_for_output`): ein undurchsichtiger Text
//! `pd1.<boot_id>.<art>.<ziel>.<lauf>.<position>.<marke>` (Zahlen hexadezimal). Für Agenten ist er nur ein Token; er
//! gilt nur in diesem Start des Hubs (`boot_id`, sonst `bad_args` mit Grund `stale_cursor`).
//! * Terminal/Prozess: `position` = absolute Zeile (wie `Session::pin_abs`) am **Anfang der nächsten noch nicht
//!   gelieferten logischen Zeile** (umgebrochene Zeilen zählen als eine). `lauf` = Start der Shell (`Session::started_ms`):
//!   ein Neustart der Sitzung bzw. des Prozesses ist ein neuer Lauf. `marke` verweist auf eine festgehaltene Zeile in
//!   [`Pins`] (folgt dem Neuumbruch beim Größenwechsel); ist sie nicht mehr da, gilt `position`.
//! * Chat: `position` = Index der nächsten Nachricht, `lauf` = Prüfwert der letzten gelieferten Nachricht
//!   ([`msg_check`]) – passt er nicht mehr, hat sich der Verlauf geändert.
//! * llama.cpp-Server: `position` = laufende Nummer der nächsten Protokollzeile.
//!
//! **Zeilen**: Geliefert werden nur fertige logische Zeilen über der Cursorzeile; die unfertige letzte Zeile kommt
//! getrennt (`partial`) und wird nicht verbraucht – außer bei einem Treffer von `wait_for_output` darin: dann steht der
//! Cursor hinter ihr (`partial_next`). Zeilen, die ein Programm an Ort und Stelle neu schreibt (Cursor nach
//! oben, Fortschrittsbalken), kommen nicht noch einmal. Aus dem Verlauf gefallene Zeilen zählen als `lost`.
//!
//! **Farben** (`strip_ansi: false`): SGR-Farben und -Attribute aus dem Raster neu erzeugt (nie Cursorbewegungen).

use crate::terminal::{AbsPin, Session};
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use std::collections::{HashMap, VecDeque};

/// Wofür ein Cursor gilt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Terminal,
    Process,
    Llama,
    Chat,
}

impl Kind {
    fn letter(self) -> &'static str {
        match self {
            Kind::Terminal => "t",
            Kind::Process => "p",
            Kind::Llama => "l",
            Kind::Chat => "c",
        }
    }
    fn from_letter(s: &str) -> Option<Kind> {
        Some(match s {
            "t" => Kind::Terminal,
            "p" => Kind::Process,
            "l" => Kind::Llama,
            "c" => Kind::Chat,
            _ => return None,
        })
    }
}

/// Inhalt eines Cursors (siehe Moduldoku).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub kind: Kind,
    pub target: u64,
    pub run: u64,
    pub pos: u64,
    pub pin: u64,
}

/// Warum ein Cursor nicht taugt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorError {
    /// Kein Cursor von Paneldeck (verändert, abgeschnitten, erfunden).
    Malformed,
    /// Aus einem früheren Start des Hubs (andere `boot_id`).
    Stale,
}

const PREFIX: &str = "pd1";
/// Längster gültiger Cursor (Schutz vor Riesentexten).
const MAX_LEN: usize = 160;

/// Cursor als Text für diesen Start des Hubs (`boot` = `mcp::hub_boot().id`).
pub fn encode(c: &Cursor, boot: &str) -> String {
    format!("{PREFIX}.{boot}.{}.{:x}.{:x}.{:x}.{:x}", c.kind.letter(), c.target, c.run, c.pos, c.pin)
}

/// Cursor lesen; `boot` = `boot_id` dieses Hubs.
pub fn decode(s: &str, boot: &str) -> Result<Cursor, CursorError> {
    let s = s.trim();
    if s.is_empty() || s.len() > MAX_LEN {
        return Err(CursorError::Malformed);
    }
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 7 || parts[0] != PREFIX {
        return Err(CursorError::Malformed);
    }
    let hex = |p: &str| -> Result<u64, CursorError> {
        if p.is_empty() || p.len() > 16 {
            return Err(CursorError::Malformed);
        }
        u64::from_str_radix(p, 16).map_err(|_| CursorError::Malformed)
    };
    let kind = Kind::from_letter(parts[2]).ok_or(CursorError::Malformed)?;
    let c = Cursor { kind, target: hex(parts[3])?, run: hex(parts[4])?, pos: hex(parts[5])?, pin: hex(parts[6])? };
    let b = parts[1];
    if b.len() != 8 || !b.bytes().all(|x| x.is_ascii_hexdigit()) {
        return Err(CursorError::Malformed);
    }
    if b != boot {
        return Err(CursorError::Stale);
    }
    Ok(c)
}

/// Prüfwert einer Chat-Nachricht (Zeitpunkt, Rolle, Länge): ändert sich der Verlauf vor dem Cursor (Nachricht neu
/// erzeugt, gelöscht), passt er nicht mehr.
pub fn msg_check(ts: u64, role: &str, len: usize) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in ts.to_le_bytes().iter().chain(role.as_bytes()).chain((len as u64).to_le_bytes().iter()) {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // 0 heißt „keine Nachricht davor“.
    h.max(1)
}

/// Höchstzahl festgehaltener Cursor-Zeilen; ältere fallen weg (dann gilt die Zeile im Cursor selbst).
pub const PIN_MAX: usize = 256;

/// Festgehaltene Zeilen der ausgegebenen Cursor (folgen dem Neuumbruch, `Session::pin_abs`).
#[derive(Default)]
pub struct Pins {
    map: HashMap<u64, (Kind, u64, u64, AbsPin)>,
    order: VecDeque<u64>,
    next: u64,
}

impl Pins {
    /// Neue Marke für (Art, Ziel, Lauf); liefert ihre Nummer (≥ 1).
    pub fn add(&mut self, kind: Kind, target: u64, run: u64, pin: AbsPin) -> u64 {
        self.next += 1;
        let token = self.next;
        self.map.insert(token, (kind, target, run, pin));
        self.order.push_back(token);
        while self.order.len() > PIN_MAX {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        token
    }

    /// Position eines Cursors: über seine Marke, sonst die Zahl im Cursor.
    pub fn pos(&self, c: &Cursor) -> u64 {
        match self.map.get(&c.pin) {
            Some((k, t, r, p)) if *k == c.kind && *t == c.target && *r == c.run => p.get(),
            _ => c.pos,
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }
}

/// Grenzen eines Lesevorgangs.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub lines: usize,
    pub bytes: usize,
    /// SGR-Farben und -Attribute mitliefern (`strip_ansi: false`).
    pub ansi: bool,
}

/// Ergebnis von [`read_from`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lines {
    /// Fertige logische Zeilen ab der Position (älteste zuerst).
    pub lines: Vec<String>,
    /// Je Zeile: absolute Zeile direkt danach (Cursor „nach dieser Zeile“, `wait_for_output`).
    pub ends: Vec<u64>,
    /// Absolute Zeile am Anfang der nächsten noch nicht gelieferten logischen Zeile.
    pub next: u64,
    /// So viele Zeilen ab der Position waren schon aus dem Verlauf gefallen.
    pub lost: u64,
    /// Der Inhalt wurde zurückgesetzt (die Position liegt unter dem Bildschirm, z. B. nach RIS): gelesen wird ab der
    /// Cursorzeile; was dazwischen stand, ist verloren (Zahl unbekannt).
    pub reset: bool,
    /// Die unfertige letzte Zeile (Cursorzeile), nicht verbraucht; `None`, wenn leer.
    pub partial: Option<String>,
    /// Mit `partial`: absolute Zeile direkt nach der unfertigen Zeile (Cursor „nach ihr“ für einen Treffer von
    /// `wait_for_output` darin – dieselbe Zeile kommt dann nicht noch einmal, auch nicht, wenn sie fertig wird).
    pub partial_next: Option<u64>,
    /// Es gibt weitere fertige Zeilen (Grenze erreicht); mit `next` weiterlesen.
    pub more: bool,
    /// Eine einzelne Zeile war länger als die Byte-Grenze und wurde gekürzt.
    pub cut: bool,
}

/// (Versatz absolut ↔ Rasterzeile, oberste Zeile, Cursorzeile, unterste Zeile).
fn geometry<T>(t: &Term<T>, base: u64) -> (i64, i64, i64, i64) {
    let g = t.grid();
    let hist = g.total_lines().saturating_sub(g.screen_lines()) as i64;
    (hist + base as i64, -hist, g.cursor.point.line.0 as i64, g.screen_lines() as i64 - 1)
}

/// Bricht Rasterzeile `row` in die nächste um (WRAPLINE in der letzten Spalte)?
fn wraps<T>(t: &Term<T>, row: i64) -> bool {
    let g = t.grid();
    g[Line(row as i32)][Column(g.columns() - 1)].flags.contains(Flags::WRAPLINE)
}

/// Erste Rasterzeile der logischen Zeile, zu der `row` gehört.
fn logical_start<T>(t: &Term<T>, row: i64, top: i64) -> i64 {
    let mut r = row;
    while r > top && wraps(t, r - 1) {
        r -= 1;
    }
    r
}

/// Letzte Rasterzeile der logischen Zeile ab `row`.
fn logical_end<T>(t: &Term<T>, row: i64, bottom: i64) -> i64 {
    let mut e = row;
    while e < bottom && wraps(t, e) {
        e += 1;
    }
    e
}

/// Text der Rasterzeilen `a..=b` (eine logische Zeile), ohne Leerraum am Ende; mit `ansi` samt SGR.
fn line_text<T>(t: &Term<T>, a: i64, b: i64, ansi: bool) -> String {
    let cols = t.grid().columns();
    if !ansi {
        let s = t.bounds_to_string(Point::new(Line(a as i32), Column(0)), Point::new(Line(b as i32), Column(cols - 1)));
        return s.replace('\n', "").trim_end().to_string();
    }
    sgr_text(t, a, b)
}

/// Aussehen einer Zelle, soweit es SGR ausdrücken kann.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
struct Style {
    fg: Option<Color>,
    bg: Option<Color>,
    flags: u16,
}

const STYLE_FLAGS: [(Flags, &str); 8] = [
    (Flags::BOLD, "1"),
    (Flags::DIM, "2"),
    (Flags::ITALIC, "3"),
    (Flags::UNDERLINE, "4"),
    (Flags::INVERSE, "7"),
    (Flags::HIDDEN, "8"),
    (Flags::STRIKEOUT, "9"),
    (Flags::DOUBLE_UNDERLINE, "21"),
];

fn style_of(fg: Color, bg: Color, flags: Flags) -> Style {
    let bits = STYLE_FLAGS.iter().filter(|(f, _)| flags.contains(*f)).fold(0u16, |acc, (f, _)| acc | f.bits());
    let fg = match fg {
        Color::Named(NamedColor::Foreground) => None,
        c => Some(c),
    };
    let bg = match bg {
        Color::Named(NamedColor::Background) => None,
        c => Some(c),
    };
    Style { fg, bg, flags: bits }
}

/// SGR-Code einer Farbe (`fg`: Vordergrund, sonst Hintergrund); `None` = Standardfarbe.
fn color_code(c: Color, fg: bool) -> Option<String> {
    let (lo, hi, ext) = if fg { (30, 90, 38) } else { (40, 100, 48) };
    let idx = |i: usize| -> Option<String> {
        match i {
            0..=7 => Some((lo + i).to_string()),
            8..=15 => Some((hi + i - 8).to_string()),
            _ => None,
        }
    };
    match c {
        Color::Named(n) => {
            let i = n as usize;
            idx(if i < 16 { i } else { n.to_bright() as usize })
        }
        Color::Indexed(i) if i < 16 => idx(i as usize),
        Color::Indexed(i) => Some(format!("{ext};5;{i}")),
        Color::Spec(rgb) => Some(format!("{ext};2;{};{};{}", rgb.r, rgb.g, rgb.b)),
    }
}

fn sgr(s: &Style) -> String {
    let mut parts: Vec<String> = vec!["0".into()];
    for (f, code) in STYLE_FLAGS {
        if s.flags & f.bits() != 0 {
            parts.push(code.into());
        }
    }
    if let Some(c) = s.fg.and_then(|c| color_code(c, true)) {
        parts.push(c);
    }
    if let Some(c) = s.bg.and_then(|c| color_code(c, false)) {
        parts.push(c);
    }
    format!("\x1b[{}m", parts.join(";"))
}

/// Rasterzeilen `a..=b` als Text mit SGR (Wechsel des Aussehens als `ESC[0;…m`, am Ende zurückgesetzt).
fn sgr_text<T>(t: &Term<T>, a: i64, b: i64) -> String {
    let g = t.grid();
    let cols = g.columns();
    // (Aussehen, Text) je Zelle; leere Zellen ohne Hintergrund am Ende fallen weg.
    let mut cells: Vec<(Style, String, bool)> = Vec::new();
    for r in a..=b {
        let row = &g[Line(r as i32)];
        for c in 0..cols {
            let cell = &row[Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let st = style_of(cell.fg, cell.bg, cell.flags);
            let mut s = String::new();
            s.push(cell.c);
            if let Some(z) = cell.zerowidth() {
                s.extend(z.iter());
            }
            let blank = cell.c == ' ' && st.bg.is_none() && st.flags & (Flags::UNDERLINE | Flags::INVERSE | Flags::STRIKEOUT | Flags::DOUBLE_UNDERLINE).bits() == 0;
            cells.push((st, s, blank));
        }
    }
    let end = cells.iter().rposition(|(_, _, blank)| !blank).map_or(0, |i| i + 1);
    let mut out = String::new();
    let mut cur = Style::default();
    for (st, s, _) in &cells[..end] {
        if *st != cur {
            if *st == Style::default() {
                out.push_str("\x1b[0m");
            } else {
                out.push_str(&sgr(st));
            }
            cur = *st;
        }
        out.push_str(s);
    }
    if cur != Style::default() {
        out.push_str("\x1b[0m");
    }
    out
}

/// Fertige logische Zeilen ab der absoluten Zeile `from` (`base` = aus dem Verlauf gefallene Zeilen,
/// `Session::hist_base`). Nicht im alternativen Bildschirm aufrufen (der hat keine stabilen Zeilen).
pub fn read_from<T: EventListener>(t: &Term<T>, base: u64, from: u64, lim: &Limits) -> Lines {
    let (off, top, cur, bottom) = geometry(t, base);
    let abs = |r: i64| (off + r).max(0) as u64;
    let mut out = Lines::default();
    let mut start = from as i64 - off;
    if start < top {
        out.lost = (top - start) as u64;
        start = top;
    }
    if start > bottom && start == logical_end(t, cur, bottom) + 1 {
        // Direkt nach der Cursorzeile, die bis zur untersten Zeile reicht (`partial_next` eines Treffers in der unfertigen
        // Zeile): noch kam nichts dazu – kein Zurücksetzen.
        out.next = from;
        return out;
    }
    if start > bottom {
        // Unter dem Bildschirm: der Inhalt wurde zurückgesetzt (RIS u. ä.) – eine Cursorbewegung kommt nie dorthin.
        out.reset = true;
        start = logical_start(t, cur, top);
    }
    let mut r = start;
    let mut used = 0usize;
    while r < cur {
        let e = logical_end(t, r, bottom);
        if e >= cur {
            // Die logische Zeile reicht bis in die Cursorzeile: noch nicht fertig.
            break;
        }
        let mut text = line_text(t, r, e, lim.ansi);
        if out.lines.len() >= lim.lines || (!out.lines.is_empty() && used + text.len() + 1 > lim.bytes) {
            out.more = true;
            break;
        }
        if text.len() > lim.bytes {
            let mut cut = lim.bytes;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push('…');
            out.cut = true;
        }
        used += text.len() + 1;
        out.lines.push(text);
        out.ends.push(abs(e + 1));
        r = e + 1;
    }
    out.next = abs(r);
    if !out.more && r <= cur {
        let e = logical_end(t, cur.max(r), bottom);
        let p = line_text(t, r, e, lim.ansi);
        if !p.trim().is_empty() {
            out.partial = Some(p);
            out.partial_next = Some(abs(e + 1));
        }
    }
    out
}

/// Ergebnis von [`read_tail`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tail {
    pub lines: Vec<String>,
    pub more_above: bool,
    /// Anfang der logischen Zeile des Cursors (absolut): ab hier liest ein Cursor weiter. `None` im alternativen Bildschirm.
    pub next: Option<u64>,
}

/// Die letzten `n` logischen Zeilen (früher `Session::tail_text`) samt Position für einen Cursor – unter derselben Sperre,
/// damit zwischen Text und Cursor nichts verloren geht.
pub fn read_tail<T: EventListener>(t: &Term<T>, base: u64, n: usize, ansi: bool) -> Tail {
    let (off, top, cur, bottom) = geometry(t, base);
    let want = n as i64 + t.grid().screen_lines() as i64;
    let start = (bottom - want).max(top);
    let mut lines = Vec::new();
    let mut r = start;
    while r <= bottom {
        let e = logical_end(t, r, bottom);
        lines.push(line_text(t, r, e, ansi));
        r = e + 1;
    }
    while lines.last().is_some_and(|l| visible(l).is_empty()) {
        lines.pop();
    }
    let more_above = start > top || lines.len() > n;
    let from = lines.len().saturating_sub(n);
    let alt = t.mode().contains(TermMode::ALT_SCREEN);
    Tail { lines: lines.split_off(from), more_above, next: (!alt).then(|| (off + logical_start(t, cur, top)).max(0) as u64) }
}

/// Nur der sichtbare Bildschirm (Zeile für Zeile), ohne leere Zeilen am Ende.
pub fn read_screen<T: EventListener>(t: &Term<T>, ansi: bool) -> String {
    let rows = t.grid().screen_lines() as i64;
    let mut lines: Vec<String> = (0..rows).map(|r| line_text(t, r, r, ansi)).collect();
    while lines.last().is_some_and(|l| visible(l).is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// Text ohne SGR-Sequenzen (für Muster und Leer-Prüfungen).
pub fn visible(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' && it.peek() == Some(&'[') {
            for d in it.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out.trim_end().to_string()
}

/// Liest eine Sitzung (Terminal oder Prozess) ab `from`; `None` im alternativen Bildschirm (Vollbildprogramm).
pub fn session_read(s: &Session, from: u64, lim: &Limits) -> Option<Lines> {
    let t = s.term.lock().unwrap_or_else(|e| e.into_inner());
    if t.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    Some(read_from(&t, s.hist_base(), from, lim))
}

/// Die letzten `n` Zeilen einer Sitzung mit Cursor-Position (siehe [`read_tail`]).
pub fn session_tail(s: &Session, n: usize, ansi: bool) -> Tail {
    let t = s.term.lock().unwrap_or_else(|e| e.into_inner());
    read_tail(&t, s.hist_base(), n, ansi)
}

/// Sichtbarer Bildschirm einer Sitzung.
pub fn session_screen(s: &Session, ansi: bool) -> String {
    let t = s.term.lock().unwrap_or_else(|e| e.into_inner());
    read_screen(&t, ansi)
}

/// Anfang der logischen Zeile des Cursors (absolut) – „ab jetzt“ für `wait_for_output`; `None` im alternativen Bildschirm.
pub fn session_now(s: &Session) -> Option<u64> {
    let t = s.term.lock().unwrap_or_else(|e| e.into_inner());
    if t.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    let (off, top, cur, _) = geometry(&t, s.hist_base());
    Some((off + logical_start(&t, cur, top)).max(0) as u64)
}

/// Längstes Suchmuster für `wait_for_output` (Zeichen).
pub const PATTERN_MAX: usize = 1000;
/// Grenze für die kompilierte Regex (`RegexBuilder::size_limit`/`dfa_size_limit`), Schutz vor riesigen Automaten.
pub const REGEX_SIZE_LIMIT: usize = 1 << 20;

/// Muster von `wait_for_output`: Text (Groß/klein zählt) oder Regex (`regex`-Crate: linear, kein ReDoS).
#[derive(Clone, Debug)]
pub enum Matcher {
    Plain(String),
    Re(regex::Regex),
}

impl Matcher {
    /// Muster bauen; `Err` mit englischer Begründung (ungültig, zu lang, zu groß).
    pub fn new(pattern: &str, regex: bool) -> Result<Matcher, String> {
        if pattern.is_empty() {
            return Err("pattern is empty".into());
        }
        if pattern.chars().count() > PATTERN_MAX {
            return Err(format!("pattern is longer than {PATTERN_MAX} characters"));
        }
        if !regex {
            return Ok(Matcher::Plain(pattern.to_string()));
        }
        regex::RegexBuilder::new(pattern).size_limit(REGEX_SIZE_LIMIT).dfa_size_limit(REGEX_SIZE_LIMIT).build().map(Matcher::Re).map_err(|e| {
            let msg = e.to_string();
            let first = msg.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("invalid regex").trim().to_string();
            format!("invalid regex: {}", crate::mcp::short(&first, 200))
        })
    }

    pub fn is_match(&self, line: &str) -> bool {
        match self {
            Matcher::Plain(p) => line.contains(p.as_str()),
            Matcher::Re(r) => r.is_match(line),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(cols: usize, rows: usize) -> (Term<VoidListener>, Processor) {
        (Term::new(crate::terminal::term_config(1000), &TermSize::new(cols, rows), VoidListener), Processor::new())
    }

    const PLAIN: Limits = Limits { lines: 2000, bytes: 1 << 20, ansi: false };

    #[test]
    fn cursors_round_trip_and_reject_foreign_or_stale_ones() {
        let c = Cursor { kind: Kind::Terminal, target: 7, run: 1_733_300_000_123, pos: 4242, pin: 3 };
        let s = encode(&c, "1a2b3c4d");
        assert!(s.starts_with("pd1.1a2b3c4d.t."), "{s}");
        assert_eq!(decode(&s, "1a2b3c4d"), Ok(c));
        assert_eq!(decode(&s, "deadbeef"), Err(CursorError::Stale), "früherer Start des Hubs");
        for bad in ["", "x", "pd1.1a2b3c4d.t.7.1.2", "pd1.1a2b3c4d.z.7.1.2.3", "pd2.1a2b3c4d.t.7.1.2.3", "pd1.1a2b.t.7.1.2.3", "pd1.1a2b3c4d.t.zz.1.2.3", "pd1.1a2b3c4d.t.7.1.2.11111111111111111"] {
            assert_eq!(decode(bad, "1a2b3c4d"), Err(CursorError::Malformed), "{bad}");
        }
        assert_eq!(decode(&"a".repeat(500), "1a2b3c4d"), Err(CursorError::Malformed));
        let chat = Cursor { kind: Kind::Chat, target: 9, run: msg_check(5, "user", 3), pos: 2, pin: 0 };
        assert_eq!(decode(&encode(&chat, "00000000"), "00000000"), Ok(chat));
        assert_ne!(msg_check(5, "user", 3), msg_check(5, "user", 4));
        assert_ne!(msg_check(0, "", 0), 0);
    }

    #[test]
    fn only_finished_lines_are_read_and_the_last_line_stays_open() {
        let (mut t, mut p) = term(40, 10);
        p.advance(&mut t, b"alpha\r\nbeta\r\nga");
        let r = read_from(&t, 0, 0, &PLAIN);
        assert_eq!(r.lines, ["alpha", "beta"]);
        assert_eq!((r.next, r.partial.as_deref(), r.more, r.lost), (2, Some("ga"), false, 0));
        p.advance(&mut t, b"mma\r\ndelta\r\n");
        let r2 = read_from(&t, 0, r.next, &PLAIN);
        assert_eq!(r2.lines, ["gamma", "delta"], "die offene Zeile kommt einmal, fertig");
        assert_eq!((r2.next, r2.partial), (4, None));
        assert_eq!(read_from(&t, 0, r2.next, &PLAIN).lines, Vec::<String>::new(), "nichts doppelt");
    }

    #[test]
    fn a_cursor_after_the_unfinished_line_skips_it_even_once_it_is_finished() {
        // Treffer von `wait_for_output` in der unfertigen Zeile (System-ConPTY: Text und Zeilenende in getrennten Bildern):
        // der Cursor dahinter liefert dieselbe Zeile nicht noch einmal – in der Mitte und in der untersten Zeile.
        for (rows, before) in [(10usize, "PS> x\r\n"), (3, "a\r\nb\r\n")] {
            let (mut t, mut p) = term(40, rows);
            p.advance(&mut t, format!("{before}WO-READY").as_bytes());
            let r = read_from(&t, 0, 0, &PLAIN);
            assert_eq!(r.partial.as_deref(), Some("WO-READY"));
            let after = r.partial_next.expect("Zeile nach der unfertigen");
            assert_eq!(after, r.next + 1);
            let still = read_from(&t, 0, after, &PLAIN);
            assert_eq!((still.lines.len(), still.partial.as_deref(), still.reset, still.next), (0, None, false, after), "{rows} Zeilen: noch nichts Neues");
            p.advance(&mut t, b"\r\nPS> ");
            let done = read_from(&t, 0, after, &PLAIN);
            assert!(done.lines.is_empty() && !done.reset, "{rows} Zeilen: die fertige Trefferzeile kommt nicht noch einmal: {done:?}");
            assert_eq!(done.partial.as_deref(), Some("PS>"));
            p.advance(&mut t, b"next\r\n");
            assert_eq!(read_from(&t, 0, after, &PLAIN).lines, ["PS> next"]);
        }
    }

    #[test]
    fn wrapped_lines_count_as_one_and_limits_continue_with_next() {
        let (mut t, mut p) = term(10, 10);
        let long = "0123456789abcdefghijKLMNO";
        p.advance(&mut t, format!("{long}\r\nx\r\ny\r\n").as_bytes());
        let r = read_from(&t, 0, 0, &PLAIN);
        assert_eq!(r.lines, [long, "x", "y"]);
        assert_eq!(r.next, 5, "drei Rasterzeilen für die lange Zeile");
        assert_eq!(r.ends, [3, 4, 5]);
        let one = read_from(&t, 0, 0, &Limits { lines: 1, ..PLAIN });
        assert_eq!((one.lines.len(), one.more, one.next), (1, true, 3));
        let rest = read_from(&t, 0, one.next, &PLAIN);
        assert_eq!(rest.lines, ["x", "y"]);
        let tiny = read_from(&t, 0, 0, &Limits { bytes: 4, ..PLAIN });
        assert_eq!((tiny.lines, tiny.cut, tiny.more), (vec!["0123…".to_string()], true, true));
    }

    #[test]
    fn lost_lines_reset_and_cursor_moves_up() {
        let (mut t, mut p) = term(20, 5);
        p.advance(&mut t, b"a\r\nb\r\nc\r\n");
        // 3 Zeilen fielen aus dem Verlauf (base = 3): eine Position davor meldet sie als verloren.
        let r = read_from(&t, 3, 1, &PLAIN);
        assert_eq!((r.lost, r.lines.clone()), (2, vec!["a".to_string(), "b".to_string(), "c".to_string()]));
        // Cursor zwei Zeilen hoch (Fortschrittsanzeige): schon Gelieferte kommt nicht noch einmal.
        let done = read_from(&t, 0, 0, &PLAIN).next;
        p.advance(&mut t, b"\x1b[2AB");
        let again = read_from(&t, 0, done, &PLAIN);
        assert_eq!((again.lines.len(), again.next, again.reset), (0, done, false));
        // Eine Position weit unter dem Bildschirm (Inhalt zurückgesetzt): ab der Cursorzeile, als Zurücksetzen markiert.
        let far = read_from(&t, 0, 500, &PLAIN);
        assert!(far.reset && far.lines.is_empty());
    }

    #[test]
    fn colours_and_attributes_are_regenerated_as_sgr() {
        let (mut t, mut p) = term(40, 5);
        p.advance(&mut t, b"\x1b[31mred\x1b[0m plain \x1b[1;38;5;200mB\x1b[0m\r\n\x1b[38;2;1;2;3mrgb\x1b[0m   \r\n");
        let r = read_from(&t, 0, 0, &Limits { ansi: true, ..PLAIN });
        assert_eq!(r.lines[0], "\x1b[0;31mred\x1b[0m plain \x1b[0;1;38;5;200mB\x1b[0m");
        assert_eq!(r.lines[1], "\x1b[0;38;2;1;2;3mrgb\x1b[0m", "Leerraum am Ende fällt weg");
        assert_eq!(visible(&r.lines[0]), "red plain B");
        assert!(!r.lines.iter().any(|l| l.contains("\x1b[2A") || l.contains('H')), "nie Cursorbewegungen");
    }

    #[test]
    fn tail_and_screen_match_the_text_and_give_a_cursor() {
        let (mut t, mut p) = term(20, 5);
        p.advance(&mut t, b"one\r\ntwo\r\nthree\r\n$ ");
        let tail = read_tail(&t, 0, 2, false);
        assert_eq!(tail.lines, ["three", "$"]);
        assert!(tail.more_above);
        assert_eq!(tail.next, Some(3), "die Prompt-Zeile kommt mit dem Cursor wieder, sobald sie fertig ist");
        assert_eq!(read_screen(&t, false), "one\ntwo\nthree\n$");
        p.advance(&mut t, b"\x1b[?1049h");
        assert_eq!(read_tail(&t, 0, 2, false).next, None, "Vollbild: kein Cursor");
    }

    #[test]
    fn patterns_are_plain_or_bounded_regex() {
        assert!(Matcher::new("Listening on", false).unwrap().is_match("Server Listening on :3000"));
        assert!(!Matcher::new("listening", false).unwrap().is_match("Listening"), "Text: Groß/klein zählt");
        assert!(Matcher::new(r"(?i)error\b", true).unwrap().is_match("ERROR: x"));
        assert!(Matcher::new("(", true).unwrap_err().starts_with("invalid regex"));
        assert!(Matcher::new("", false).is_err());
        assert!(Matcher::new(&"a".repeat(PATTERN_MAX + 1), false).is_err());
        // Riesiger Automat: an der Größengrenze abgelehnt statt Speicher zu fressen.
        assert!(Matcher::new(r"\w{1000}\w{1000}\w{1000}", true).is_err());
    }

    #[test]
    fn pins_are_bounded_and_belong_to_their_target() {
        let mut pins = Pins::default();
        let s = crate::terminal::AbsPin::for_tests(10);
        let tok = pins.add(Kind::Terminal, 1, 5, s.clone());
        s.set(12);
        let c = Cursor { kind: Kind::Terminal, target: 1, run: 5, pos: 10, pin: tok };
        assert_eq!(pins.pos(&c), 12, "die Marke folgt dem Neuumbruch");
        assert_eq!(pins.pos(&Cursor { target: 2, ..c }), 10, "fremde Marke zählt nicht");
        for i in 0..PIN_MAX + 5 {
            pins.add(Kind::Process, 3, 1, crate::terminal::AbsPin::for_tests(i as u64));
        }
        assert_eq!(pins.len(), PIN_MAX);
        assert_eq!(pins.pos(&c), 10, "verdrängt: die Zahl im Cursor gilt");
    }
}
