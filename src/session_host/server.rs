//! Der Sitzungs-Host selbst (#475): besitzt die Pseudo-Terminals, puffert die Ausgabe, solange kein Hub verbunden ist,
//! und reicht sie an den (einen) Hub weiter.
//!
//! * Je Sitzung ein Lese-Thread (Programm → [`Ring`]) mit Gegendruck: Ist der Puffer voll, liest er nicht weiter, das
//!   Programm wartet beim Schreiben (Entscheidung 5, nichts wird verworfen), bis ein Hub abholt.
//! * Je Sitzung ein Wächter: Ende des Programms erkennen, Exit-Code behalten (bis ein Hub ihn abholt und die Sitzung
//!   mit `Kill` vergisst).
//! * Je Verbindung ein Thread für die Anfragen des Hubs und je angehängter Sitzung ein Pumpen-Thread, der Ausgabe und
//!   Ende in Reihenfolge an den Hub schickt.

use super::proto::{self, ErrCode, Msg, SessionInfo, SpawnSpec, Token};
use super::ring::Ring;
use crate::pty_backend::PtyBackend;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Puffer je Sitzung ohne Hub (Entscheidung 4).
pub const DEFAULT_BUFFER: usize = 8 << 20;
/// Grenzen für einen vom Hub gewünschten Puffer.
pub const MIN_BUFFER: usize = 4096;
pub const MAX_BUFFER: usize = 1 << 30;
/// Größte Momentaufnahme (alle Teile zusammen).
pub const MAX_SNAPSHOT: usize = 256 << 20;
/// Nach dem Ende des Programms noch so lange auf restliche Ausgabe warten (ConPTY liefert EOF erst beim Schließen).
const EXIT_SETTLE: Duration = Duration::from_millis(300);

/// Einstellungen des Hosts.
pub struct Config {
    pub token: Token,
    /// Programmversion (in `Welcome`).
    pub version: String,
    /// Puffer je Sitzung, wenn der Hub keinen nennt.
    pub default_buffer: usize,
    /// So lange ohne Hub und ohne laufende Sitzung, dann beendet sich der Host.
    pub idle_exit: Duration,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type SharedOut = Arc<Mutex<Box<dyn Write + Send>>>;

struct SState {
    ring: Ring,
    /// Momentaufnahme des letzten Hubs (Folgenummer, Daten), für den nächsten Hub.
    snapshot: Option<(u64, Vec<u8>)>,
    /// Momentaufnahme, deren Teile gerade ankommen.
    snap_in: Option<(u64, Vec<u8>)>,
    /// `Some` = Programm beendet (Exit-Code, falls bekannt).
    exit: Option<Option<u32>>,
    exit_sent: bool,
    /// Lese-Thread am Ende (EOF).
    eof: bool,
    /// Angehängt an Verbindung …
    attached: Option<u64>,
    /// … und bis hierher an sie geschickt.
    sent: u64,
    /// Zählt jedes Anhängen: eine ältere Pumpe hört auf.
    epoch: u64,
    /// Puffer voll, Lese-Thread wartet.
    paused: bool,
    /// `Kill`: wartenden Lese-Thread freigeben.
    closing: bool,
    meta: Vec<u8>,
    /// Antworten ohne Hub (Entscheidung 7): Scanner und der Speicher des Hubs.
    answerer: super::answer::Answerer,
    replies: Option<super::answer::ReplyCache>,
    /// Erstes Ausgabestück noch nicht gesehen: ConPTY fragt beim Start nach der Cursorposition und gibt erst nach der
    /// Antwort etwas aus. Ohne Hub antwortet der Host darauf (nur auf diese eine Frage, Entscheidung 7 gilt für
    /// Programme).
    start_query: bool,
}

struct HSession {
    id: u64,
    pid: Option<u32>,
    st: Mutex<SState>,
    cv: Condvar,
    input: Mutex<Box<dyn Write + Send>>,
    /// `None`, sobald das Programm beendet und das Pseudo-Terminal geschlossen ist.
    backend: Mutex<Option<Box<dyn PtyBackend>>>,
    job: Option<crate::platform::process::SessionJob>,
}

impl HSession {
    fn info(&self) -> SessionInfo {
        let st = lock(&self.st);
        SessionInfo {
            id: self.id,
            pid: self.pid,
            exit: st.exit,
            start_seq: st.ring.start(),
            end_seq: st.ring.end(),
            paused: st.paused,
            snapshot: st.snapshot.is_some(),
            meta: st.meta.clone(),
        }
    }

    /// Ganzen Prozessbaum beenden (Job Object bzw. Prozessgruppe, sonst nur das Programm).
    fn kill_tree(&self) {
        {
            let mut st = lock(&self.st);
            st.closing = true;
            self.cv.notify_all();
        }
        if self.job.as_ref().is_some_and(|j| j.terminate_all()) {
            return;
        }
        if self.pid.is_some_and(crate::platform::process::kill_group) {
            return;
        }
        if let Some(b) = lock(&self.backend).as_ref() {
            b.kill();
        }
    }
}

struct Life {
    hub: Option<u64>,
    shutdown: bool,
    idle_since: Instant,
}

/// Der Host: Sitzungen, der verbundene Hub, Lebensdauer.
pub struct Host {
    cfg: Config,
    sessions: Mutex<BTreeMap<u64, Arc<HSession>>>,
    next_id: AtomicU64,
    next_conn: AtomicU64,
    life: Mutex<Life>,
    life_cv: Condvar,
}

impl Host {
    pub fn new(cfg: Config) -> Arc<Host> {
        Arc::new(Host {
            cfg,
            sessions: Mutex::new(BTreeMap::new()),
            next_id: AtomicU64::new(1),
            next_conn: AtomicU64::new(1),
            life: Mutex::new(Life { hub: None, shutdown: false, idle_since: Instant::now() }),
            life_cv: Condvar::new(),
        })
    }

    /// Verbindungen annehmen (blockiert; jede Verbindung in einem eigenen Thread).
    pub fn serve(self: &Arc<Host>, accept: impl Fn() -> std::io::Result<super::transport::Halves>) {
        loop {
            match accept() {
                Ok((r, w)) => {
                    let me = self.clone();
                    std::thread::spawn(move || me.handle(r, w));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    /// Warten, bis der Host enden soll: `Shutdown`, oder ohne Hub und ohne laufende Sitzung länger als `idle_exit`.
    pub fn wait_done(&self) {
        let mut life = lock(&self.life);
        loop {
            if life.shutdown {
                return;
            }
            let running = lock(&self.sessions).values().any(|s| lock(&s.st).exit.is_none());
            if life.hub.is_none() && !running && life.idle_since.elapsed() >= self.cfg.idle_exit {
                return;
            }
            life = self.life_cv.wait_timeout(life, Duration::from_millis(200)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Laufende (nicht beendete) Sitzungen.
    #[cfg(test)]
    pub fn running_sessions(&self) -> usize {
        lock(&self.sessions).values().filter(|s| lock(&s.st).exit.is_none()).count()
    }

    fn touch_idle(&self) {
        lock(&self.life).idle_since = Instant::now();
        self.life_cv.notify_all();
    }

    fn session(&self, id: u64) -> Option<Arc<HSession>> {
        lock(&self.sessions).get(&id).cloned()
    }

    /// Eine Verbindung: Anmeldung, dann Anfragen bis zum Ende.
    fn handle(self: Arc<Host>, mut r: Box<dyn Read + Send>, w: Box<dyn Write + Send>) {
        let out: SharedOut = Arc::new(Mutex::new(w));
        let send = |m: &Msg| m.write_to(&mut **lock(&out)).is_ok();
        let conn = self.next_conn.fetch_add(1, Ordering::Relaxed);
        let err = |req: u32, code: ErrCode, message: &str| Msg::Error { req, code, message: message.into() };
        // Anmeldung: kleiner Rahmen, Kennung, Token, Version, ein Hub zur Zeit.
        match proto::read_msg(&mut *r, proto::MAX_HELLO_FRAME) {
            Ok(Msg::Hello { proto_min, proto_max, token, .. }) => {
                if !self.cfg.token.matches(&token) {
                    send(&err(0, ErrCode::BadToken, "wrong token"));
                    return;
                }
                let Some(v) = proto::negotiate((proto_min, proto_max), (proto::PROTO_MIN, proto::PROTO_MAX)) else {
                    send(&err(0, ErrCode::Version, &format!("host speaks protocol {}..={}", proto::PROTO_MIN, proto::PROTO_MAX)));
                    return;
                };
                {
                    let mut life = lock(&self.life);
                    if life.hub.is_some() || life.shutdown {
                        drop(life);
                        send(&err(0, ErrCode::Busy, "another hub is connected"));
                        return;
                    }
                    life.hub = Some(conn);
                }
                let welcome = Msg::Welcome { proto: v, proto_min: proto::PROTO_MIN, proto_max: proto::PROTO_MAX, host_version: self.cfg.version.clone(), host_pid: std::process::id() };
                if !send(&welcome) {
                    self.drop_conn(conn);
                    return;
                }
            }
            Ok(_) => {
                send(&err(0, ErrCode::NotAuthenticated, "hello first"));
                return;
            }
            Err(proto::ProtoError::TooLarge(_)) => {
                send(&err(0, ErrCode::TooLarge, "frame too large"));
                return;
            }
            Err(_) => {
                send(&err(0, ErrCode::Malformed, "malformed hello"));
                return;
            }
        }
        loop {
            let msg = match proto::read_msg(&mut *r, proto::MAX_FRAME) {
                Ok(m) => m,
                Err(proto::ProtoError::Malformed(w)) => {
                    // Der Rahmen war vollständig gelesen: weiter im Takt.
                    send(&err(0, ErrCode::Malformed, w));
                    continue;
                }
                Err(proto::ProtoError::TooLarge(_)) => {
                    send(&err(0, ErrCode::TooLarge, "frame too large"));
                    break;
                }
                Err(_) => break,
            };
            match msg {
                Msg::Spawn { req, spec } => match self.spawn(&spec) {
                    Ok(s) => {
                        let epoch = {
                            let mut st = lock(&s.st);
                            st.attached = Some(conn);
                            st.sent = 0;
                            st.epoch += 1;
                            st.epoch
                        };
                        lock(&self.sessions).insert(s.id, s.clone());
                        if !send(&Msg::Spawned { req, id: s.id, pid: s.pid }) {
                            break;
                        }
                        self.start_pump(&s, conn, epoch, &out);
                    }
                    Err(e) => {
                        send(&err(req, ErrCode::SpawnFailed, &e));
                    }
                },
                Msg::Attach { id, seq } => {
                    let Some(s) = self.session(id) else {
                        send(&err(0, ErrCode::NotFound, "no such session"));
                        continue;
                    };
                    let (attached, snap, epoch) = {
                        let mut st = lock(&s.st);
                        let snap = st.snapshot.take_if(|(at, _)| seq <= *at);
                        let from = match &snap {
                            Some((at, _)) => *at,
                            None => seq.clamp(st.ring.start(), st.ring.end()),
                        };
                        st.ring.set_floor(from);
                        st.attached = Some(conn);
                        st.sent = from;
                        st.exit_sent = false;
                        st.epoch += 1;
                        s.cv.notify_all();
                        (Msg::Attached { id, from_seq: from, end_seq: st.ring.end(), snapshot: snap.is_some(), paused: st.paused }, snap, st.epoch)
                    };
                    // Pumpe erst nach `Attached` und der Momentaufnahme: der Hub bekommt alles in Reihenfolge.
                    let mut ok = send(&attached);
                    if let Some((at, data)) = snap {
                        let mut parts = data.chunks(proto::MAX_SNAPSHOT_PART).peekable();
                        if parts.peek().is_none() {
                            ok &= send(&Msg::Snapshot { id, seq: at, more: false, data: vec![] });
                        }
                        while let Some(p) = parts.next() {
                            ok &= send(&Msg::Snapshot { id, seq: at, more: parts.peek().is_some(), data: p.to_vec() });
                        }
                    }
                    if !ok {
                        break;
                    }
                    self.start_pump(&s, conn, epoch, &out);
                }
                Msg::Input { id, data } => {
                    if let Some(s) = self.session(id) {
                        let mut w = lock(&s.input);
                        let _ = w.write_all(&data);
                        let _ = w.flush();
                    }
                }
                Msg::Resize { id, cols, rows, px_w, px_h } => {
                    if let Some(s) = self.session(id) {
                        if let Some(b) = lock(&s.backend).as_ref() {
                            b.resize(portable_pty::PtySize { rows: rows.max(1), cols: cols.max(2), pixel_width: px_w, pixel_height: px_h });
                        }
                    }
                }
                Msg::Kill { id } => {
                    if let Some(s) = self.session(id) {
                        if lock(&s.st).exit.is_some() {
                            // Beendet und abgeholt: vergessen.
                            lock(&self.sessions).remove(&id);
                            s.cv.notify_all();
                        } else {
                            s.kill_tree();
                        }
                    }
                }
                Msg::Snapshot { id, seq, more, data } => {
                    let Some(s) = self.session(id) else { continue };
                    let mut st = lock(&s.st);
                    let fresh = st.snap_in.as_ref().is_none_or(|(at, _)| *at != seq);
                    if fresh {
                        st.snap_in = Some((seq, Vec::new()));
                    }
                    let too_big = st.snap_in.as_ref().is_some_and(|(_, d)| d.len() + data.len() > MAX_SNAPSHOT);
                    if too_big || seq < st.ring.start() || seq > st.ring.end() {
                        st.snap_in = None;
                        drop(st);
                        send(&err(0, ErrCode::BadSnapshot, "snapshot does not fit the buffer"));
                        continue;
                    }
                    if let Some((_, d)) = st.snap_in.as_mut() {
                        d.extend_from_slice(&data);
                    }
                    if !more {
                        st.snapshot = st.snap_in.take();
                        // Ab der Momentaufnahme behalten: der nächste Hub bekommt sie plus alle Bytes danach.
                        st.ring.set_floor(seq);
                    }
                }
                Msg::Meta { id, data } => {
                    if let Some(s) = self.session(id) {
                        lock(&s.st).meta = data;
                    }
                }
                Msg::Replies { id, cache } => {
                    if let Some(s) = self.session(id) {
                        lock(&s.st).replies = Some(cache);
                    }
                }
                Msg::List => {
                    let sessions: Vec<SessionInfo> = lock(&self.sessions).values().map(|s| s.info()).collect();
                    if !send(&Msg::SessionList { sessions }) {
                        break;
                    }
                }
                Msg::Detach => break,
                Msg::Shutdown => {
                    for s in lock(&self.sessions).values() {
                        s.kill_tree();
                    }
                    lock(&self.life).shutdown = true;
                    self.life_cv.notify_all();
                    break;
                }
                Msg::Hello { .. } => {
                    send(&err(0, ErrCode::Malformed, "already authenticated"));
                }
                // Nur vom Host an den Hub.
                Msg::Welcome { .. } | Msg::Error { .. } | Msg::Spawned { .. } | Msg::Attached { .. } | Msg::Output { .. } | Msg::Exit { .. } | Msg::SessionList { .. } => {
                    send(&err(0, ErrCode::Malformed, "unexpected frame"));
                }
            }
        }
        self.drop_conn(conn);
    }

    /// Verbindung weg (Detach, Absturz, Fehler): Sitzungen abhängen, sie laufen weiter (Entscheidung 8).
    fn drop_conn(&self, conn: u64) {
        for s in lock(&self.sessions).values() {
            let mut st = lock(&s.st);
            if st.attached == Some(conn) {
                st.attached = None;
                s.cv.notify_all();
            }
        }
        {
            let mut life = lock(&self.life);
            if life.hub == Some(conn) {
                life.hub = None;
            }
        }
        self.touch_idle();
    }

    /// Programm starten: vollständige Umgebung aus `spec` (die eigene wird geleert), Puffer nach Wunsch des Hubs.
    fn spawn(self: &Arc<Host>, spec: &SpawnSpec) -> Result<Arc<HSession>, String> {
        if spec.program.is_empty() {
            return Err("no program".into());
        }
        let mut cmd = portable_pty::CommandBuilder::new(&spec.program);
        for a in &spec.args {
            cmd.arg(a);
        }
        if let Some(c) = &spec.cwd {
            cmd.cwd(c);
        }
        cmd.env_clear();
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let size = portable_pty::PtySize { rows: spec.rows.max(1), cols: spec.cols.max(2), pixel_width: spec.px_w, pixel_height: spec.px_h };
        let spawned = crate::pty_backend::LocalPty::spawn_with_job(cmd, size, Some(spec.job.as_str()).filter(|j| !j.is_empty()))?;
        let cap = if spec.buffer == 0 { self.cfg.default_buffer } else { (spec.buffer.min(MAX_BUFFER as u64) as usize).max(MIN_BUFFER) };
        let s = Arc::new(HSession {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            pid: spawned.shell_pid,
            st: Mutex::new(SState {
                ring: Ring::new(cap),
                snapshot: None,
                snap_in: None,
                exit: None,
                exit_sent: false,
                eof: false,
                attached: None,
                sent: 0,
                epoch: 0,
                paused: false,
                closing: false,
                meta: spec.meta.clone(),
                answerer: Default::default(),
                replies: None,
                start_query: cfg!(windows),
            }),
            cv: Condvar::new(),
            input: Mutex::new(spawned.writer),
            backend: Mutex::new(Some(spawned.backend)),
            job: spawned.job,
        });
        let mut reader = spawned.reader;
        let rs = s.clone();
        std::thread::spawn(move || read_loop(&rs, &mut *reader));
        let (ws, host) = (s.clone(), self.clone());
        std::thread::spawn(move || {
            watch_exit(&ws);
            host.touch_idle();
        });
        Ok(s)
    }

    fn start_pump(&self, s: &Arc<HSession>, conn: u64, epoch: u64, out: &SharedOut) {
        let (s, out) = (s.clone(), out.clone());
        std::thread::spawn(move || pump(&s, conn, epoch, &out));
    }
}

/// Programm → Puffer. Passt nichts mehr, wartet der Thread (Sitzung angehalten), bis ein Hub abholt oder `Kill` kommt.
fn read_loop(s: &HSession, reader: &mut dyn Read) {
    let mut buf = vec![0u8; proto::MAX_CHUNK];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let answer = {
            let mut st = lock(&s.st);
            let SState { answerer, replies, attached, start_query, .. } = &mut *st;
            let mut a = answerer.feed(&buf[..n], replies.as_ref().filter(|_| attached.is_none()));
            if std::mem::take(start_query) && attached.is_none() && buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                a.extend_from_slice(b"\x1b[1;1R");
            }
            a
        };
        if !answer.is_empty() {
            let mut w = lock(&s.input);
            let _ = w.write_all(&answer).and_then(|_| w.flush());
        }
        let mut rest = &buf[..n];
        let mut st = lock(&s.st);
        while !rest.is_empty() && !st.closing {
            // Eine Momentaufnahme eines noch verbundenen Hubs ist veraltet, sobald sie den Puffer füllt.
            if st.ring.is_full() && st.attached.is_some() && st.snapshot.is_some() {
                st.snapshot = None;
                let sent = st.sent;
                st.ring.set_floor(sent);
            }
            let k = st.ring.push(rest);
            rest = &rest[k..];
            if k > 0 {
                s.cv.notify_all();
            }
            if !rest.is_empty() {
                st.paused = true;
                st = s.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
        st.paused = false;
    }
    lock(&s.st).eof = true;
    s.cv.notify_all();
}

/// Ende des Programms abwarten, Exit-Code merken, restliche Ausgabe abwarten, dann das Pseudo-Terminal schließen.
fn watch_exit(s: &HSession) {
    let code = loop {
        let done = lock(&s.backend).as_ref().is_none_or(|b| b.has_exited());
        if done || lock(&s.st).eof {
            // Code erst nach dem Ende abfragen (die Sperre am Kind kann kurz belegt sein).
            let mut code = None;
            for _ in 0..20 {
                code = lock(&s.backend).as_ref().and_then(|b| b.exit_code());
                if code.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            break code;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // Restliche Ausgabe: bis EOF oder bis eine Weile nichts mehr kommt (und der Lese-Thread nicht angehalten ist).
    let mut last = (lock(&s.st).ring.end(), Instant::now());
    loop {
        let st = lock(&s.st);
        if st.eof || st.closing {
            break;
        }
        let end = st.ring.end();
        if end != last.0 || st.paused {
            last = (end, Instant::now());
        } else if last.1.elapsed() >= EXIT_SETTLE {
            break;
        }
        drop(st);
        std::thread::sleep(Duration::from_millis(25));
    }
    {
        let mut st = lock(&s.st);
        st.exit = Some(code);
        s.cv.notify_all();
    }
    // Pseudo-Terminal schließen (unter Windows endet erst damit der Lese-Thread).
    let b = lock(&s.backend).take();
    drop(b);
}

/// Ausgabe und Ende einer Sitzung an die Verbindung `conn` schicken, solange sie (mit diesem `epoch`) angehängt ist.
/// Endet nach `Exit`. Ein Hub verwirft `Output`, dessen Folgenummer vor seinem Stand liegt (Wiederanhängen).
fn pump(s: &HSession, conn: u64, epoch: u64, out: &SharedOut) {
    loop {
        let msg = {
            let mut st = lock(&s.st);
            loop {
                if st.attached != Some(conn) || st.epoch != epoch {
                    return;
                }
                if st.ring.end() > st.sent {
                    let (seq, data) = st.ring.read_from(st.sent, proto::MAX_CHUNK);
                    break Msg::Output { id: s.id, seq, data };
                }
                if let Some(code) = st.exit.filter(|_| !st.exit_sent) {
                    st.exit_sent = true;
                    break Msg::Exit { id: s.id, code };
                }
                st = s.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };
        let ok = msg.write_to(&mut **lock(out)).is_ok();
        let mut st = lock(&s.st);
        if !ok {
            if st.attached == Some(conn) && st.epoch == epoch {
                st.attached = None;
            }
            s.cv.notify_all();
            return;
        }
        if matches!(msg, Msg::Exit { .. }) {
            return;
        }
        if let Msg::Output { seq, data, .. } = &msg {
            if st.attached == Some(conn) && st.epoch == epoch {
                st.sent = seq + data.len() as u64;
                if st.snapshot.is_none() {
                    // Beim Hub angekommen: darf verdrängt werden (gibt einen angehaltenen Lese-Thread frei).
                    let sent = st.sent;
                    st.ring.set_floor(sent);
                }
                s.cv.notify_all();
            }
        }
    }
}
