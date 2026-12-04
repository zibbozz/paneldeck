//! Antworten des Sitzungs-Hosts ohne Hub (#475, Entscheidung 7): Programme fragen beim Start oft Geräteattribute
//! (DA1/DA2) und Farben (OSC 4/10/11/12) ab und warten auf die Antwort. Solange kein Hub verbunden ist, beantwortet
//! der Host diese Fragen aus einem Zwischenspeicher, den der Hub schickt ([`Msg::Replies`](super::proto::Msg)).
//! Die Cursorposition (`CSI 6 n`) bleibt unbeantwortet: Der Host kennt den Bildschirm nicht.
//!
//! Der Scanner sieht alle Ausgaben (auch mit Hub), damit Sequenzen über Lesegrenzen hinweg erkannt werden; antworten
//! tut er nur, wenn kein Hub verbunden ist. Der neue Hub verwirft beim Nachspielen die eigenen Antworten.

/// Was der Hub dem Host für Antworten mitgibt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplyCache {
    /// Fertige Antwort auf DA1 (`CSI c`), leer = nicht beantworten.
    pub da1: Vec<u8>,
    /// Fertige Antwort auf DA2 (`CSI > c`), leer = nicht beantworten.
    pub da2: Vec<u8>,
    /// Farben: Index (0–255 Palette, 256 Vorder-, 257 Hintergrund, 258 Cursor) → RGB.
    pub colors: Vec<(u16, [u8; 3])>,
}

impl ReplyCache {
    fn color(&self, i: u16) -> Option<[u8; 3]> {
        self.colors.iter().find(|(k, _)| *k == i).map(|(_, c)| *c)
    }
}

/// Längste Sequenz, die gesammelt wird; längere werden verworfen (keine Abfrage ist so lang).
const MAX_SEQ: usize = 64;

#[derive(Clone, Copy, PartialEq, Debug)]
enum St {
    Ground,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

/// Erkennt Abfragen in der Ausgabe eines Programms.
pub struct Answerer {
    st: St,
    seq: Vec<u8>,
    overflow: bool,
}

impl Default for Answerer {
    fn default() -> Self {
        Answerer { st: St::Ground, seq: Vec::new(), overflow: false }
    }
}

impl Answerer {
    /// `bytes` verarbeiten; mit `cache` (kein Hub) die Antworten liefern.
    pub fn feed(&mut self, bytes: &[u8], cache: Option<&ReplyCache>) -> Vec<u8> {
        let mut out = Vec::new();
        for &b in bytes {
            match self.st {
                St::Ground => {
                    if b == 0x1b {
                        self.st = St::Esc;
                    } else if b == 0x9b {
                        self.start(St::Csi);
                    } else if b == 0x9d {
                        self.start(St::Osc);
                    }
                }
                St::Esc => match b {
                    b'[' => self.start(St::Csi),
                    b']' => self.start(St::Osc),
                    0x1b => {}
                    _ => self.st = St::Ground,
                },
                St::Csi => {
                    if (0x40..=0x7e).contains(&b) {
                        if !self.overflow {
                            if let Some(c) = cache {
                                self.csi(b, c, &mut out);
                            }
                        }
                        self.st = St::Ground;
                    } else if b == 0x1b {
                        self.st = St::Esc;
                    } else if b < 0x20 && b != 0x18 && b != 0x1a {
                        // Steuerzeichen mitten in CSI werden ausgeführt; die Sequenz läuft weiter.
                    } else if b == 0x18 || b == 0x1a {
                        self.st = St::Ground;
                    } else {
                        self.push(b);
                    }
                }
                St::Osc => match b {
                    0x07 | 0x9c => {
                        self.osc(cache, if b == 0x07 { b"\x07" } else { b"\x1b\\" }, &mut out);
                        self.st = St::Ground;
                    }
                    0x1b => self.st = St::OscEsc,
                    0x18 | 0x1a => self.st = St::Ground,
                    _ => self.push(b),
                },
                St::OscEsc => {
                    if b == b'\\' {
                        self.osc(cache, b"\x1b\\", &mut out);
                        self.st = St::Ground;
                    } else if b == b'[' {
                        self.start(St::Csi);
                    } else if b == b']' {
                        self.start(St::Osc);
                    } else {
                        self.st = St::Ground;
                    }
                }
            }
        }
        out
    }

    fn start(&mut self, st: St) {
        self.st = st;
        self.seq.clear();
        self.overflow = false;
    }

    fn push(&mut self, b: u8) {
        if self.seq.len() < MAX_SEQ {
            self.seq.push(b);
        } else {
            self.overflow = true;
        }
    }

    fn csi(&self, fin: u8, c: &ReplyCache, out: &mut Vec<u8>) {
        if fin != b'c' {
            return;
        }
        match self.seq.as_slice() {
            b"" | b"0" => out.extend_from_slice(&c.da1),
            b">" | b">0" => out.extend_from_slice(&c.da2),
            _ => {}
        }
    }

    fn osc(&self, cache: Option<&ReplyCache>, term: &[u8], out: &mut Vec<u8>) {
        let Some(c) = cache.filter(|_| !self.overflow) else { return };
        let Ok(s) = std::str::from_utf8(&self.seq) else { return };
        let mut parts = s.split(';');
        let Some(cmd) = parts.next() else { return };
        let mut reply = |code: &str, rgb: [u8; 3]| {
            let [r, g, b] = rgb;
            out.extend_from_slice(format!("\x1b]{code};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}").as_bytes());
            out.extend_from_slice(term);
        };
        match cmd {
            // OSC 10;?;? fragt nacheinander Vordergrund, Hintergrund, Cursor ab.
            "10" | "11" | "12" => {
                let mut i: u16 = cmd.parse::<u16>().unwrap_or(10) - 10;
                for p in parts {
                    if p != "?" || i > 2 {
                        return;
                    }
                    if let Some(rgb) = c.color(256 + i) {
                        reply(&(10 + i).to_string(), rgb);
                    }
                    i += 1;
                }
            }
            "4" => {
                let rest: Vec<&str> = parts.collect();
                for pair in rest.chunks(2) {
                    let [idx, q] = pair else { return };
                    let Ok(n) = idx.parse::<u16>() else { return };
                    if *q != "?" || n > 255 {
                        continue;
                    }
                    if let Some(rgb) = c.color(n) {
                        reply(&format!("4;{n}"), rgb);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache() -> ReplyCache {
        ReplyCache { da1: b"\x1b[?62;22c".to_vec(), da2: b"\x1b[>0;1;0c".to_vec(), colors: vec![(257, [0x10, 0x20, 0x30]), (1, [0xff, 0, 0])] }
    }

    #[test]
    fn device_attributes_are_answered_from_the_cache() {
        let mut a = Answerer::default();
        assert_eq!(a.feed(b"hallo\x1b[c", Some(&cache())), b"\x1b[?62;22c");
        assert_eq!(a.feed(b"\x1b[0c\x1b[>c", Some(&cache())), b"\x1b[?62;22c\x1b[>0;1;0c");
        assert_eq!(a.feed(b"\x1b[>0c", Some(&cache())), b"\x1b[>0;1;0c");
    }

    #[test]
    fn the_cursor_position_and_other_sequences_stay_unanswered() {
        let mut a = Answerer::default();
        assert!(a.feed(b"\x1b[6n\x1b[2J\x1b[1;31mrot\x1b[0m\x1b]0;Titel\x07\x1b[?u", Some(&cache())).is_empty());
    }

    #[test]
    fn colors_are_answered_with_the_same_terminator() {
        let mut a = Answerer::default();
        assert_eq!(a.feed(b"\x1b]11;?\x07", Some(&cache())), b"\x1b]11;rgb:1010/2020/3030\x07");
        assert_eq!(a.feed(b"\x1b]11;?\x1b\\", Some(&cache())), b"\x1b]11;rgb:1010/2020/3030\x1b\\");
        assert_eq!(a.feed(b"\x1b]4;1;?;2;?\x1b\\", Some(&cache())), b"\x1b]4;1;rgb:ffff/0000/0000\x1b\\", "nur bekannte Farben");
        assert!(a.feed(b"\x1b]10;?\x07", Some(&cache())).is_empty(), "Vordergrund nicht im Speicher");
        assert!(a.feed(b"\x1b]11;rgb:00/00/00\x07", Some(&cache())).is_empty(), "Setzen ist keine Frage");
    }

    #[test]
    fn sequences_split_over_reads_are_recognized() {
        let mut a = Answerer::default();
        assert!(a.feed(b"xx\x1b", Some(&cache())).is_empty());
        assert!(a.feed(b"[", Some(&cache())).is_empty());
        assert_eq!(a.feed(b"c", Some(&cache())), b"\x1b[?62;22c");
        assert!(a.feed(b"\x1b]11", Some(&cache())).is_empty());
        assert_eq!(a.feed(b";?\x1b\\", Some(&cache())), b"\x1b]11;rgb:1010/2020/3030\x1b\\");
    }

    #[test]
    fn with_a_hub_nothing_is_answered_but_the_state_is_kept() {
        let mut a = Answerer::default();
        assert!(a.feed(b"\x1b[c\x1b", None).is_empty(), "Hub verbunden: der Hub antwortet");
        assert_eq!(a.feed(b"[c", Some(&cache())), b"\x1b[?62;22c", "Anfang mit Hub, Ende ohne");
    }

    #[test]
    fn overlong_sequences_are_ignored() {
        let mut a = Answerer::default();
        let mut long = b"\x1b]11;".to_vec();
        long.extend(std::iter::repeat_n(b'x', 200));
        long.extend(b"?\x07\x1b[c");
        assert_eq!(a.feed(&long, Some(&cache())), b"\x1b[?62;22c");
    }
}
