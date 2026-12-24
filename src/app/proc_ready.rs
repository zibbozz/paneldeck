//! Bereitschaft der Prozesse (#461, 3.14.0): Der Nutzer legt je Eintrag eine Bereit-Zeile (Text oder Regex) und/oder einen
//! Port fest; alles Angegebene muss zutreffen. Ohne Angabe gibt es keine Bereitschaft (`ready: null`).
//!
//! Die Zeile sucht `proc_scan` in neuer Ausgabe; den Port prüft ein Hilfsthread mit Verbindungen zu diesem Rechner
//! (127.0.0.1, dann ::1), nie woandershin. Dazu `wait_ready_secs` von `start_process`/`restart_process`.

use super::*;
use crate::procs::{ProcDef, Status};
use crate::readcursor::Matcher;
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;

/// Abstand der Port-Prüfungen und Frist einer Verbindung.
const PROBE_EVERY: Duration = Duration::from_millis(500);
const PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// Bereitschaft eines Laufs.
#[derive(Default)]
pub(super) struct Ready {
    /// Zähler der Läufe (ein neuer Lauf beginnt nicht bereit).
    pub run: u64,
    pattern: Option<Matcher>,
    pattern_seen: bool,
    port: Option<Arc<AtomicBool>>,
    stop: Option<Arc<AtomicBool>>,
    /// Alles erfüllt seit (ms seit 1970).
    at: Option<u64>,
    configured: bool,
}

impl Drop for Ready {
    fn drop(&mut self) {
        self.halt();
    }
}

/// Nimmt dieser Rechner auf dem Port Verbindungen an?
fn port_open(port: u16) -> bool {
    [IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V6(Ipv6Addr::LOCALHOST)].into_iter().any(|ip| TcpStream::connect_timeout(&SocketAddr::new(ip, port), PROBE_TIMEOUT).is_ok())
}

impl Ready {
    /// Neuer Lauf: Bedingungen des Eintrags übernehmen und die Port-Prüfung starten.
    pub(super) fn begin(&mut self, d: &ProcDef, wake: impl Fn() + Send + 'static) {
        self.halt();
        self.run += 1;
        self.pattern = d.ready_matcher();
        self.pattern_seen = false;
        self.at = None;
        self.port = None;
        self.configured = d.has_ready();
        if d.ready_port != 0 {
            let (open, stop) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
            (self.port, self.stop) = (Some(open.clone()), Some(stop.clone()));
            let port = d.ready_port;
            std::thread::spawn(move || {
                while !stop.load(SeqCst) {
                    if port_open(port) {
                        open.store(true, SeqCst);
                        wake();
                        return;
                    }
                    std::thread::sleep(PROBE_EVERY);
                }
            });
        }
    }

    /// Lauf zu Ende: nicht mehr prüfen, nicht mehr bereit.
    pub(super) fn halt(&mut self) {
        if let Some(s) = self.stop.take() {
            s.store(true, SeqCst);
        }
        self.at = None;
    }

    /// Neue Ausgabezeile.
    pub(super) fn line(&mut self, l: &str) {
        if !self.pattern_seen && self.pattern.as_ref().is_some_and(|m| m.is_match(l)) {
            self.pattern_seen = true;
        }
    }

    /// Wartet die Bereit-Zeile noch (dann muss die Ausgabe weiter ausgewertet werden)?
    pub(super) fn wants_lines(&self) -> bool {
        self.pattern.is_some() && !self.pattern_seen
    }

    /// Alles erfüllt? Hält den Zeitpunkt fest.
    pub(super) fn update(&mut self, active: bool) {
        if !active {
            self.halt();
            return;
        }
        let ok = self.configured && (self.pattern.is_none() || self.pattern_seen) && self.port.as_ref().is_none_or(|p| p.load(SeqCst));
        if ok && self.at.is_none() {
            self.at = Some(crate::gitinfo::now_ms().max(0) as u64);
        }
    }

    pub(super) fn at(&self) -> Option<u64> {
        self.at
    }
}

/// `ready`/`ready_at` eines Eintrags: ohne Bedingung `null`.
pub(super) fn ready_json(d: &ProcDef, at: Option<u64>) -> (Value, Value) {
    if !d.has_ready() {
        return (Value::Null, Value::Null);
    }
    (json!(at.is_some()), at.map(|ms| json!(crate::gitinfo::iso_local(ms as i64))).unwrap_or(Value::Null))
}

/// Ein Prozess, auf dessen Bereitschaft ein Aufruf wartet: Kennung und Lauf davor (`restart_process`) bzw. `None`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Waited {
    pub id: u64,
    pub old_run: Option<u64>,
}

/// Stand eines Prozesses, auf den gewartet wird.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// Startet noch oder ist noch nicht bereit.
    Wait,
    Ready,
    /// Endete, bevor er bereit war.
    Ended,
}

fn step(status: Status, run: u64, old_run: Option<u64>, ready: bool) -> Step {
    if old_run.is_some_and(|o| run <= o) && status == Status::Stopping {
        return Step::Wait;
    }
    match status {
        Status::Running if ready => Step::Ready,
        Status::Running | Status::Stopping => Step::Wait,
        _ => Step::Ended,
    }
}

impl App {
    /// Läufe vor einem `restart_process` (danach zählt nur ein neuer Lauf).
    pub(super) fn proc_runs_now(&self) -> HashMap<u64, u64> {
        self.procs.runs.iter().map(|(id, r)| (*id, r.ready.run)).collect()
    }

    /// Worauf `wait_ready_secs` wartet: Einträge der Antwort, die eine Bedingung haben.
    pub(super) fn proc_ready_targets(&self, answer: &Value, before: &HashMap<u64, u64>, restart: bool) -> Vec<Waited> {
        let ids = answer["processes"].as_array().into_iter().flatten().filter_map(|p| p["id"].as_u64());
        ids.filter(|id| self.procs.defs.iter().any(|d| d.id == *id && d.has_ready())).map(|id| Waited { id, old_run: restart.then(|| before.get(&id).copied().unwrap_or(0)) }).collect()
    }

    /// Fertig (alle bereit oder beendet)? `None` = weiter warten.
    pub(super) fn proc_ready_done(&self, w: &[Waited]) -> bool {
        w.iter().all(|w| {
            let r = self.procs.runs.get(&w.id);
            let (status, run, ready) = r.map(|r| (r.life.status, r.ready.run, r.ready.at().is_some())).unwrap_or((Status::Stopped, 0, false));
            step(status, run, w.old_run, ready) != Step::Wait
        })
    }

    /// Antwort von `start_process`/`restart_process` mit dem jetzigen Stand ergänzen.
    pub(super) fn proc_ready_answer(&self, mut answer: Value, waited: Duration, timed_out: bool) -> Value {
        for p in answer["processes"].as_array_mut().into_iter().flatten() {
            let Some(d) = p["id"].as_u64().and_then(|id| self.procs.defs.iter().find(|d| d.id == id)) else { continue };
            let (ready, at) = ready_json(d, self.procs.ready_at(d.id));
            p["ready"] = ready;
            p["ready_at"] = at;
            let (status, _, code) = self.procs.run_state(d.id);
            p["status"] = json!(status);
            p["exit_code"] = json!(code);
        }
        answer["timed_out"] = json!(timed_out);
        answer["waited_ms"] = json!(waited.as_millis() as u64);
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(pattern: &str, port: u16) -> ProcDef {
        ProcDef { ready_pattern: pattern.into(), ready_port: port, ..ProcDef::new(1, "a", "b") }
    }

    #[test]
    fn a_line_makes_it_ready_once_per_run() {
        let d = def("Listening on", 0);
        let mut r = Ready::default();
        r.begin(&d, || {});
        r.line("starting");
        r.update(true);
        assert!(r.at().is_none() && r.wants_lines());
        r.line("Listening on http://localhost:8080");
        r.update(true);
        assert!(r.at().is_some() && !r.wants_lines());
        r.update(false);
        assert!(r.at().is_none(), "beendet: nicht mehr bereit");
        r.begin(&d, || {});
        r.update(true);
        assert!(r.at().is_none(), "neuer Lauf beginnt nicht bereit");
    }

    #[test]
    fn without_a_condition_there_is_no_readiness() {
        let d = def("", 0);
        let mut r = Ready::default();
        r.begin(&d, || {});
        r.update(true);
        assert!(r.at().is_none());
        assert_eq!(ready_json(&d, None), (Value::Null, Value::Null));
        assert_eq!(ready_json(&def("x", 0), None).0, json!(false));
    }

    #[test]
    fn both_conditions_must_hold() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut r = Ready::default();
        r.begin(&def("up", l.local_addr().unwrap().port()), || {});
        let end = Instant::now() + Duration::from_secs(5);
        while !r.port.as_ref().unwrap().load(SeqCst) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        r.update(true);
        assert!(r.at().is_none(), "Port offen, Zeile fehlt");
        r.line("up");
        r.update(true);
        assert!(r.at().is_some());
    }

    #[test]
    fn waiting_ends_when_ready_or_ended_and_ignores_the_old_run() {
        assert_eq!(step(Status::Running, 1, None, true), Step::Ready);
        assert_eq!(step(Status::Running, 1, None, false), Step::Wait);
        assert_eq!(step(Status::Crashed, 1, None, false), Step::Ended);
        assert_eq!(step(Status::Stopping, 1, Some(1), true), Step::Wait, "alter Lauf");
        assert_eq!(step(Status::Running, 2, Some(1), true), Step::Ready);
        assert_eq!(step(Status::Failed, 1, Some(1), false), Step::Ended);
    }
}
