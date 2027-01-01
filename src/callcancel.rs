//! Ausdrücklicher Abbruch eines Werkzeugaufrufs (#570), Seite des Hubs. Die Brücke schickt bei `notifications/cancelled`
//! zusätzlich zum Schließen der Verbindung eine Nachricht `_cancel` über eine eigene Verbindung (`hooks::CallCtl::cancel`);
//! der Hub findet darüber den laufenden Aufruf und setzt dessen Abbruch-Merker. Das fehlschlagende Lebenszeichen
//! (`hooks::handle_mcp`) bleibt als Rückfall, auch für ältere Brücken.
//!
//! Zugeordnet wird über den **Abbruch-Schlüssel** des Aufrufs (256 Bit Zufall, je Aufruf neu, steht nur in der Anfrage –
//! nie im Protokoll oder in einer Antwort) **und** den Prozess am anderen Ende der Verbindung, den der Hub selbst ermittelt.
//! JSON-RPC-Ids und `request_id` spielen keine Rolle: Sie können bei mehreren Brücken gleich bzw. zu erraten sein.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Internes Werkzeug der Abbruch-Nachricht (wie `_level`: nicht in `tools()`, nicht Teil der öffentlichen API). Ein Hub vor
/// 3.13.0 kennt es nicht und antwortet mit einem Fehler, den die Brücke übergeht.
pub const TOOL: &str = "_cancel";

/// So lange gilt ein Abbruch, zu dem es (noch) keinen Aufruf gibt: Die Nachricht kann den Aufruf überholen, weil jede
/// Verbindung ihren eigenen Thread hat (Lesefrist 3 s, dazu die Ermittlung des Absenders).
const EARLY_TTL: Duration = Duration::from_secs(30);
/// Höchstens so viele gemerkte Abbrüche; der älteste fällt heraus (dann greift der Rückfall über das Lebenszeichen).
const MAX_EARLY: usize = 64;

/// Alle laufenden Aufrufe dieses Hubs.
pub static CALLS: Registry = Registry::new();

/// Aufrufender Prozess, vom Hub ermittelt (nie eine Angabe des Clients): PID und Startzeit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    pub pid: u32,
    pub born: Option<u64>,
}

struct Call {
    owner: Owner,
    flag: Arc<AtomicBool>,
}

struct Early {
    key: String,
    owner: Owner,
    at: Instant,
}

struct Inner {
    /// Laufende Aufrufe; jeder Eintrag lebt genau so lange wie sein [`Guard`] (höchstens `mcp::MAX_ACTIVE`).
    calls: BTreeMap<String, Call>,
    early: VecDeque<Early>,
}

pub struct Registry(Mutex<Inner>);

/// Meldet den Aufruf beim Verlassen von `handle_mcp` ab, egal auf welchem Weg.
pub struct Guard<'a> {
    reg: &'a Registry,
    key: String,
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.reg.lock().calls.remove(&self.key);
    }
}

/// Gültiger Abbruch-Schlüssel (`hooks::random_hex`: 64 Hex-Zeichen). Anderes wird übergangen.
pub fn valid_key(k: &str) -> bool {
    k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Registry {
    const fn new() -> Registry {
        Registry(Mutex::new(Inner { calls: BTreeMap::new(), early: VecDeque::new() }))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Laufenden Aufruf anmelden. Kam sein Abbruch schon vorher an, ist `flag` danach gesetzt. `None`, wenn der Schlüssel
    /// schon vergeben ist: Der laufende Aufruf behält ihn, der neue ist nur über das Lebenszeichen abzubrechen.
    pub fn register(&self, key: &str, owner: Owner, flag: &Arc<AtomicBool>) -> Option<Guard<'_>> {
        self.register_at(key, owner, flag, Instant::now())
    }

    fn register_at(&self, key: &str, owner: Owner, flag: &Arc<AtomicBool>, now: Instant) -> Option<Guard<'_>> {
        let mut i = self.lock();
        if i.calls.contains_key(key) {
            return None;
        }
        prune(&mut i.early, now);
        if let Some(pos) = i.early.iter().position(|e| e.key == key && e.owner == owner) {
            i.early.remove(pos);
            flag.store(true, Ordering::SeqCst);
        }
        i.calls.insert(key.to_string(), Call { owner, flag: flag.clone() });
        Some(Guard { reg: self, key: key.to_string() })
    }

    /// Abbruch-Nachricht verarbeiten. `true` = ein laufender Aufruf dieses Prozesses ist (jetzt oder schon vorher)
    /// abgebrochen. Den Aufruf eines anderen Prozesses lässt sie unberührt; einen unbekannten merkt sie sich kurz.
    pub fn cancel(&self, key: &str, owner: Owner) -> bool {
        self.cancel_at(key, owner, Instant::now())
    }

    fn cancel_at(&self, key: &str, owner: Owner, now: Instant) -> bool {
        let mut i = self.lock();
        prune(&mut i.early, now);
        if let Some(c) = i.calls.get(key) {
            if c.owner != owner {
                return false;
            }
            c.flag.store(true, Ordering::SeqCst);
            return true;
        }
        if !i.early.iter().any(|e| e.key == key && e.owner == owner) {
            if i.early.len() >= MAX_EARLY {
                i.early.pop_front();
            }
            i.early.push_back(Early { key: key.to_string(), owner, at: now });
        }
        false
    }
}

fn prune(early: &mut VecDeque<Early>, now: Instant) {
    early.retain(|e| now.saturating_duration_since(e.at) < EARLY_TTL);
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: Owner = Owner { pid: 10, born: Some(1) };

    fn key(n: usize) -> String {
        format!("{n:064x}")
    }

    fn flag() -> Arc<AtomicBool> {
        Arc::default()
    }

    fn set(f: &Arc<AtomicBool>) -> bool {
        f.load(Ordering::SeqCst)
    }

    #[test]
    fn explicit_cancel_hits_only_its_own_call() {
        let r = Registry::new();
        let (a, b) = (flag(), flag());
        let _ga = r.register(&key(1), ME, &a).unwrap();
        let _gb = r.register(&key(2), ME, &b).unwrap();
        assert!(r.cancel(&key(1), ME));
        assert!(set(&a) && !set(&b));
        // doppelt: unschädlich, nichts bleibt gemerkt
        assert!(r.cancel(&key(1), ME));
        assert!(!set(&b) && r.lock().early.is_empty());
    }

    #[test]
    fn explicit_cancel_from_another_process_is_ignored() {
        let r = Registry::new();
        let f = flag();
        let g = r.register(&key(1), ME, &f).unwrap();
        // fremde PID, und dieselbe PID neu vergeben (andere Startzeit)
        for other in [Owner { pid: 11, born: Some(1) }, Owner { pid: 10, born: Some(2) }, Owner { pid: 10, born: None }] {
            assert!(!r.cancel(&key(1), other));
            assert!(!set(&f));
        }
        assert!(r.lock().early.is_empty());
        drop(g);
        // auch ein vorab gemerkter Abbruch gilt nur für den Prozess, der ihn geschickt hat
        assert!(!r.cancel(&key(3), Owner { pid: 11, born: Some(1) }));
        let _g = r.register(&key(3), ME, &f).unwrap();
        assert!(!set(&f));
    }

    #[test]
    fn explicit_cancel_before_the_call_is_registered() {
        let r = Registry::new();
        let t0 = Instant::now();
        assert!(!r.cancel_at(&key(1), ME, t0));
        assert!(!r.cancel_at(&key(1), ME, t0), "doppelt");
        assert_eq!(r.lock().early.len(), 1);
        let f = flag();
        let g = r.register_at(&key(1), ME, &f, t0 + Duration::from_secs(5)).unwrap();
        assert!(set(&f), "überholter Abbruch gilt");
        assert!(r.lock().early.is_empty(), "verbraucht");
        drop(g);
        // zu alt: vergessen
        r.cancel_at(&key(2), ME, t0);
        let f = flag();
        let _g = r.register_at(&key(2), ME, &f, t0 + EARLY_TTL).unwrap();
        assert!(!set(&f));
    }

    #[test]
    fn explicit_cancel_after_the_end_leaves_nothing_behind() {
        let r = Registry::new();
        let f = flag();
        drop(r.register(&key(1), ME, &f).unwrap());
        assert!(r.lock().calls.is_empty());
        let t0 = Instant::now();
        assert!(!r.cancel_at(&key(1), ME, t0));
        assert!(!set(&f));
        // nächste Nachricht nach Ablauf räumt auf; sonst begrenzt die Höchstzahl
        r.cancel_at(&key(2), ME, t0 + EARLY_TTL);
        assert_eq!(r.lock().early.len(), 1);
        for n in 0..10 * MAX_EARLY {
            r.cancel_at(&key(100 + n), ME, t0 + EARLY_TTL);
        }
        assert_eq!(r.lock().early.len(), MAX_EARLY);
    }

    #[test]
    fn explicit_cancel_key_cannot_be_taken_over() {
        let r = Registry::new();
        let (a, b) = (flag(), flag());
        let other = Owner { pid: 11, born: Some(1) };
        let g = r.register(&key(1), ME, &a).unwrap();
        assert!(r.register(&key(1), other, &b).is_none());
        assert!(!r.cancel(&key(1), other));
        assert!(r.cancel(&key(1), ME) && set(&a) && !set(&b));
        drop(g);
        assert!(r.lock().calls.is_empty());
    }

    #[test]
    fn explicit_cancel_key_format() {
        assert!(valid_key(&crate::hooks::random_hex()));
        assert_ne!(crate::hooks::random_hex(), crate::hooks::random_hex());
        for bad in ["", "1", &"g".repeat(64), &"a".repeat(63), &"a".repeat(65)] {
            assert!(!valid_key(bad), "{bad}");
        }
    }
}
