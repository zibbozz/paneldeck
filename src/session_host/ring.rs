//! Ausgabepuffer einer Sitzung im Host (#475, Entscheidungen 4 und 5): fester Höchstwert, nichts geht verloren.
//!
//! Jedes Byte der Ausgabe hat eine Folgenummer (`seq`, ab 0). Der Puffer hält `start..end`. Bytes ab `floor` muss er
//! behalten (noch nicht beim Hub angekommen bzw. seit der Momentaufnahme des letzten Hubs); ältere darf er für neue
//! verdrängen. Passt nichts mehr, ohne Bytes ab `floor` zu verdrängen, nimmt [`Ring::push`] nur einen Teil – der
//! Lese-Thread wartet dann (die Sitzung ist angehalten), bis ein Hub abholt (Gegendruck statt Verwerfen).

use std::collections::VecDeque;

pub struct Ring {
    buf: VecDeque<u8>,
    start: u64,
    floor: u64,
    cap: usize,
}

impl Ring {
    pub fn new(cap: usize) -> Ring {
        Ring { buf: VecDeque::new(), start: 0, floor: 0, cap: cap.max(1) }
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Folgenummer des ältesten Bytes im Puffer.
    pub fn start(&self) -> u64 {
        self.start
    }

    /// Folgenummer des nächsten Bytes (= Gesamtzahl der Ausgabe bisher).
    pub fn end(&self) -> u64 {
        self.start + self.buf.len() as u64
    }

    pub fn floor(&self) -> u64 {
        self.floor
    }

    /// Wie viele Bytes jetzt noch hineinpassen, ohne Bytes ab `floor` zu verdrängen.
    pub fn free(&self) -> usize {
        self.cap - (self.end() - self.floor) as usize
    }

    /// Voll: Der Lese-Thread muss warten (Sitzung angehalten).
    pub fn is_full(&self) -> bool {
        self.free() == 0
    }

    /// So viel von `data` anhängen, wie passt (verdrängt höchstens Bytes vor `floor`); gibt die Zahl der Bytes zurück.
    pub fn push(&mut self, data: &[u8]) -> usize {
        let n = data.len().min(self.free());
        self.buf.extend(&data[..n]);
        let over = self.buf.len().saturating_sub(self.cap);
        if over > 0 {
            self.buf.drain(..over);
            self.start += over as u64;
        }
        debug_assert!(self.start <= self.floor);
        n
    }

    /// Ab hier behalten (wird auf `start..=end` begrenzt). Ein höherer Wert gibt Platz frei.
    pub fn set_floor(&mut self, seq: u64) {
        self.floor = seq.clamp(self.start, self.end());
    }

    /// Bis zu `max` Bytes ab `seq` (vor `start` = ab `start`): tatsächliche Folgenummer und Daten.
    pub fn read_from(&self, seq: u64, max: usize) -> (u64, Vec<u8>) {
        let seq = seq.clamp(self.start, self.end());
        let off = (seq - self.start) as usize;
        let n = (self.buf.len() - off).min(max);
        (seq, self.buf.range(off..off + n).copied().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_buffer_takes_nothing_until_the_floor_moves() {
        let mut r = Ring::new(8);
        assert_eq!(r.push(b"abcdef"), 6);
        assert_eq!(r.push(b"ghijkl"), 2, "nur bis zur Grenze");
        assert!(r.is_full());
        assert_eq!(r.push(b"x"), 0, "voll: nichts verworfen, nichts angenommen");
        assert_eq!((r.start(), r.end()), (0, 8));
        assert_eq!(r.read_from(0, 100), (0, b"abcdefgh".to_vec()), "alles noch da");
        // Ein Hub holt 5 Bytes ab: Platz für 5 neue, die ältesten werden verdrängt.
        r.set_floor(5);
        assert_eq!(r.free(), 5);
        assert_eq!(r.push(b"ijklmnop"), 5);
        assert_eq!((r.start(), r.end()), (5, 13));
        assert_eq!(r.read_from(5, 100), (5, b"fghijklm".to_vec()));
        assert!(r.is_full());
    }

    #[test]
    fn nothing_is_lost_in_sequence() {
        // Viele kleine Stücke mit wechselnder Abholung: der Hub sieht jedes Byte genau einmal und in Reihenfolge.
        let mut r = Ring::new(100);
        let input: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let (mut fed, mut got) = (0usize, Vec::new());
        let mut step = 0usize;
        while got.len() < input.len() {
            step += 1;
            if fed < input.len() {
                let end = (fed + 1 + step % 37).min(input.len());
                fed += r.push(&input[fed..end]);
            }
            if step % 3 == 0 {
                let (seq, d) = r.read_from(got.len() as u64, 1 + step % 53);
                assert_eq!(seq, got.len() as u64, "keine Lücke");
                got.extend_from_slice(&d);
                r.set_floor(got.len() as u64);
            }
        }
        assert_eq!(got, input);
    }

    #[test]
    fn reading_before_start_begins_at_start_and_floor_is_clamped() {
        let mut r = Ring::new(4);
        r.set_floor(100);
        assert_eq!(r.floor(), 0, "nicht über das Ende");
        r.push(b"abcd");
        r.set_floor(4);
        r.push(b"ef");
        assert_eq!(r.start(), 2);
        assert_eq!(r.read_from(0, 10), (2, b"cdef".to_vec()), "Lücke: ab dem ältesten Byte");
        r.set_floor(0);
        assert_eq!(r.floor(), 2, "nicht vor den Anfang");
        assert_eq!(r.read_from(99, 10), (6, vec![]));
    }
}
