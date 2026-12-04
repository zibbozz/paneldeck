//! Hub-Seite des Sitzungs-Hosts (#475): eine Verbindung für alle Sitzungen, ein Lese-Thread verteilt die Rahmen.
//! Jede Sitzung bekommt einen Leser (Ausgabe), einen Schreiber (Eingabe) und ein [`PtyBackend`], sodass
//! `terminal::Session` sie wie ein lokales Pseudo-Terminal behandelt ([`Link::spawn`], [`Link::attach`]).
//!
//! Nachgespielte Ausgabe (Abbild des alten Hubs und gepufferte Bytes, Entscheidung 6) ist als `replay` markiert: Die
//! Sitzung verwirft dabei ihre Antworten (gefragt hat ein Programm, das schon eine Antwort bekam oder keine mehr
//! erwartet). Der Stand (`seq`) der zuletzt verarbeiteten Ausgabe ist die Grundlage für das nächste Abbild.

use super::answer::ReplyCache;
use super::client::{Client, ConnectError};
use super::proto::{self, ErrCode, Msg, SessionInfo, SpawnSpec};
use super::HostInfo;
use crate::pty_backend::PtyBackend;
use portable_pty::PtySize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Ein Stück Ausgabe für die Sitzung.
struct Chunk {
    data: Vec<u8>,
    /// Folgenummer nach diesem Stück.
    end_seq: u64,
    replay: bool,
}

/// Stand einer Sitzung, geteilt zwischen Lese-Thread, Leser und Backend.
pub struct Shared {
    tx: Mutex<Option<Sender<Chunk>>>,
    /// Empfänger, bis die Sitzung ihn übernimmt (Ausgabe davor wartet im Kanal).
    rx: Mutex<Option<Receiver<Chunk>>>,
    exit: Mutex<Option<Option<u32>>>,
    /// Bis hierher an den Leser gegeben (doppelte Ausgabe nach einem Wiederanhängen wird verworfen).
    pos: AtomicU64,
    /// Ausgabe vor dieser Folgenummer ist nachgespielt.
    replay_until: AtomicU64,
    snap_in: Mutex<Option<(u64, Vec<u8>)>>,
}

impl Shared {
    fn new(pos: u64) -> Arc<Shared> {
        let (tx, rx) = mpsc::channel();
        Arc::new(Shared { tx: Mutex::new(Some(tx)), rx: Mutex::new(Some(rx)), exit: Mutex::new(None), pos: AtomicU64::new(pos), replay_until: AtomicU64::new(0), snap_in: Mutex::new(None) })
    }

    fn deliver(&self, data: Vec<u8>, end_seq: u64, replay: bool) {
        if let Some(tx) = lock(&self.tx).as_ref() {
            let _ = tx.send(Chunk { data, end_seq, replay });
        }
    }

    fn close(&self) {
        lock(&self.tx).take();
    }
}

/// Was der Leser über das zuletzt gelieferte Stück weiß (für die Sitzung, siehe Modulbeschreibung).
#[derive(Clone, Default)]
pub struct Tap {
    replay: Arc<AtomicBool>,
    seq: Arc<AtomicU64>,
}

impl Tap {
    /// Ist das zuletzt gelesene Stück nachgespielt?
    pub fn replaying(&self) -> bool {
        self.replay.load(Ordering::Relaxed)
    }
    /// Folgenummer nach dem zuletzt gelesenen Byte.
    pub fn seq(&self) -> u64 {
        self.seq.load(Ordering::Relaxed)
    }
}

/// Leser der Ausgabe einer Sitzung (EOF nach `Exit` oder wenn die Verbindung endet).
struct ChanReader {
    rx: Receiver<Chunk>,
    cur: Option<(Vec<u8>, usize, u64, bool)>,
    tap: Tap,
}

impl Read for ChanReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cur.is_none() {
            match self.rx.recv() {
                Ok(c) => self.cur = Some((c.data, 0, c.end_seq, c.replay)),
                Err(_) => return Ok(0),
            }
        }
        let Some((data, off, end_seq, replay)) = self.cur.as_mut() else { return Ok(0) };
        let n = buf.len().min(data.len() - *off);
        buf[..n].copy_from_slice(&data[*off..*off + n]);
        *off += n;
        self.tap.replay.store(*replay, Ordering::Relaxed);
        if *off >= data.len() {
            self.tap.seq.store(*end_seq, Ordering::Relaxed);
            self.cur = None;
        }
        Ok(n)
    }
}

/// Eingabe einer Sitzung (jedes `write` ein `Input`-Rahmen).
struct InputWriter {
    link: Arc<Link>,
    id: u64,
}

impl Write for InputWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = buf.len().min(proto::MAX_CHUNK);
        self.link.send(&Msg::Input { id: self.id, data: buf[..n].to_vec() })?;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// [`PtyBackend`] einer Sitzung im Host.
pub struct HostBackend {
    link: Arc<Link>,
    id: u64,
    pid: Option<u32>,
    shared: Arc<Shared>,
}

impl PtyBackend for HostBackend {
    fn resize(&self, size: PtySize) {
        let _ = self.link.send(&Msg::Resize { id: self.id, cols: size.cols, rows: size.rows, px_w: size.pixel_width, px_h: size.pixel_height });
    }
    fn kill(&self) -> bool {
        self.link.send(&Msg::Kill { id: self.id }).is_ok()
    }
    fn exit_code(&self) -> Option<u32> {
        lock(&self.shared.exit).flatten()
    }
    fn has_exited(&self) -> bool {
        lock(&self.shared.exit).is_some() || !self.link.alive()
    }
    fn process_id(&self) -> Option<u32> {
        self.pid
    }
    fn terminate(&mut self) {
        let _ = self.link.send(&Msg::Kill { id: self.id });
    }
}

/// Eine Sitzung im Host, fertig für `terminal::Session`.
pub struct HostSession {
    pub id: u64,
    pub pid: Option<u32>,
    pub backend: Box<dyn PtyBackend>,
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub tap: Tap,
}

/// Warum der Host nicht benutzt werden kann.
#[derive(Debug)]
pub enum LinkError {
    /// Ein Host läuft, spricht aber kein gemeinsames Protokoll (Entscheidung 12 / 2A).
    Incompatible { host_version: String },
    /// Ein anderer Hub ist verbunden (Entscheidung 19).
    Busy,
    /// Start oder Verbindung gescheitert (z. B. kein Ausbruch aus dem Job, Entscheidung 20).
    Unavailable(String),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::Incompatible { host_version } => write!(f, "incompatible session host {host_version}"),
            LinkError::Busy => write!(f, "another Paneldeck is connected to the session host"),
            LinkError::Unavailable(e) => write!(f, "session host unavailable: {e}"),
        }
    }
}

#[derive(Default)]
struct Inner {
    next_req: u32,
    spawns: HashMap<u32, Sender<Result<(u64, Option<u32>, Arc<Shared>), String>>>,
    attaches: HashMap<u64, Sender<Result<(), String>>>,
    lists: Vec<Sender<Vec<SessionInfo>>>,
    sessions: HashMap<u64, Arc<Shared>>,
}

/// Angemeldete Verbindung des Hubs zum Host.
pub struct Link {
    out: Mutex<Box<dyn Write + Send>>,
    inner: Mutex<Inner>,
    alive: AtomicBool,
    pub proto: u16,
    pub host_version: String,
    pub host_pid: u32,
}

const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

impl Link {
    /// Verbinden (Host läuft) oder den Host starten (`exe session-host --data-dir <dir>`) und verbinden.
    pub fn connect_or_start(dir: &Path, exe: &Path) -> Result<Arc<Link>, LinkError> {
        match Self::connect(dir) {
            Ok(l) => return Ok(l),
            Err(LinkError::Unavailable(_)) => {}
            Err(e) => return Err(e),
        }
        start_host(exe, dir).map_err(LinkError::Unavailable)?;
        let until = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match Self::connect(dir) {
                Ok(l) => return Ok(l),
                Err(LinkError::Unavailable(e)) if std::time::Instant::now() >= until => return Err(LinkError::Unavailable(e)),
                Err(LinkError::Unavailable(_)) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => return Err(e),
            }
        }
    }

    /// Mit einem laufenden Host verbinden (aus `host.json` in `dir`).
    pub fn connect(dir: &Path) -> Result<Arc<Link>, LinkError> {
        let info = HostInfo::read(dir).ok_or_else(|| LinkError::Unavailable("no host.json".into()))?;
        let token = info.token().ok_or_else(|| LinkError::Unavailable("bad token".into()))?;
        let c = match Client::connect(&info.endpoint, &token, None, Duration::from_secs(2)) {
            Ok(c) => c,
            Err(ConnectError::Refused(ErrCode::Version, _)) => return Err(LinkError::Incompatible { host_version: info.version }),
            Err(ConnectError::Refused(ErrCode::Busy, _)) => return Err(LinkError::Busy),
            Err(e) => return Err(LinkError::Unavailable(format!("{e:?}"))),
        };
        Ok(Self::start(c))
    }

    fn start(c: Client) -> Arc<Link> {
        let Client { mut reader, writer, proto, host_version, host_pid } = c;
        let link = Arc::new(Link { out: Mutex::new(writer), inner: Mutex::new(Inner::default()), alive: AtomicBool::new(true), proto, host_version, host_pid });
        let weak = Arc::downgrade(&link);
        std::thread::spawn(move || {
            while let Ok(m) = proto::read_msg(&mut *reader, proto::MAX_FRAME) {
                let Some(l) = weak.upgrade() else { break };
                l.dispatch(m);
            }
            if let Some(l) = weak.upgrade() {
                l.alive.store(false, Ordering::Relaxed);
                let mut g = lock(&l.inner);
                for s in g.sessions.values() {
                    s.close();
                }
                g.spawns.clear();
                g.attaches.clear();
                g.lists.clear();
            }
        });
        link
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    fn send(&self, m: &Msg) -> std::io::Result<()> {
        if !self.alive() {
            return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "session host gone"));
        }
        m.write_to(&mut **lock(&self.out))
    }

    fn dispatch(&self, m: Msg) {
        let mut g = lock(&self.inner);
        match m {
            Msg::Spawned { req, id, pid } => {
                // Sofort eintragen: Die Ausgabe folgt direkt und wartet im Kanal, bis die Sitzung ihn übernimmt.
                let shared = Shared::new(0);
                g.sessions.insert(id, shared.clone());
                if let Some(tx) = g.spawns.remove(&req) {
                    let _ = tx.send(Ok((id, pid, shared)));
                }
            }
            Msg::Error { req, code, message } => {
                if let Some(tx) = g.spawns.remove(&req) {
                    let _ = tx.send(Err(format!("{code:?}: {message}")));
                } else if code == ErrCode::NotFound {
                    // Attach auf eine unbekannte Sitzung: alle Wartenden dieser Art bekommen den Fehler.
                    for (_, tx) in g.attaches.drain() {
                        let _ = tx.send(Err(message.clone()));
                    }
                }
            }
            Msg::Attached { id, from_seq, end_seq, .. } => {
                if let Some(s) = g.sessions.get(&id) {
                    s.pos.store(from_seq, Ordering::Relaxed);
                    s.replay_until.store(end_seq, Ordering::Relaxed);
                }
                if let Some(tx) = g.attaches.remove(&id) {
                    let _ = tx.send(Ok(()));
                }
            }
            Msg::Snapshot { id, seq, more, data } => {
                if let Some(s) = g.sessions.get(&id) {
                    let mut si = lock(&s.snap_in);
                    let buf = si.get_or_insert_with(|| (seq, Vec::new()));
                    buf.1.extend_from_slice(&data);
                    if !more {
                        let (seq, data) = si.take().unwrap_or_default();
                        drop(si);
                        s.deliver(data, seq, true);
                    }
                }
            }
            Msg::Output { id, seq, data } => {
                if let Some(s) = g.sessions.get(&id) {
                    let pos = s.pos.load(Ordering::Relaxed);
                    let end = seq + data.len() as u64;
                    if end > pos {
                        let skip = pos.saturating_sub(seq) as usize;
                        let replay = seq < s.replay_until.load(Ordering::Relaxed);
                        s.pos.store(end, Ordering::Relaxed);
                        s.deliver(data[skip..].to_vec(), end, replay);
                    }
                }
            }
            Msg::Exit { id, code } => {
                if let Some(s) = g.sessions.get(&id) {
                    *lock(&s.exit) = Some(code);
                    s.close();
                }
            }
            Msg::SessionList { sessions } => {
                for tx in g.lists.drain(..) {
                    let _ = tx.send(sessions.clone());
                }
            }
            _ => {}
        }
    }

    fn session_parts(self: &Arc<Self>, id: u64, pid: Option<u32>, shared: Arc<Shared>) -> HostSession {
        let rx = lock(&shared.rx).take().unwrap_or_else(|| mpsc::channel().1);
        let tap = Tap::default();
        HostSession {
            id,
            pid,
            backend: Box::new(HostBackend { link: self.clone(), id, pid, shared }),
            reader: Box::new(ChanReader { rx, cur: None, tap: tap.clone() }),
            writer: Box::new(InputWriter { link: self.clone(), id }),
            tap,
        }
    }

    /// Neue Sitzung im Host starten.
    pub fn spawn(self: &Arc<Self>, spec: SpawnSpec) -> Result<HostSession, String> {
        let (tx, rx) = mpsc::channel();
        let req = {
            let mut g = lock(&self.inner);
            g.next_req = g.next_req.wrapping_add(1).max(1);
            let req = g.next_req;
            g.spawns.insert(req, tx);
            req
        };
        self.send(&Msg::Spawn { req, spec }).map_err(|e| e.to_string())?;
        let (id, pid, shared) = rx.recv_timeout(REPLY_TIMEOUT).map_err(|_| "session host did not answer".to_string())??;
        Ok(self.session_parts(id, pid, shared))
    }

    /// An eine laufende Sitzung anhängen (nach einem Neustart): zuerst kommt das Abbild des alten Hubs (falls es eins
    /// gibt), dann die seither gepufferten Bytes, beides als `replay`.
    pub fn attach(self: &Arc<Self>, info: &SessionInfo) -> Result<HostSession, String> {
        let shared = Shared::new(info.start_seq);
        let parts = self.session_parts(info.id, info.pid, shared.clone());
        if let Some(code) = info.exit {
            *lock(&shared.exit) = Some(code);
        }
        let (tx, rx) = mpsc::channel();
        {
            let mut g = lock(&self.inner);
            g.sessions.insert(info.id, shared);
            g.attaches.insert(info.id, tx);
        }
        self.send(&Msg::Attach { id: info.id, seq: 0 }).map_err(|e| e.to_string())?;
        rx.recv_timeout(REPLY_TIMEOUT).map_err(|_| "session host did not answer".to_string())??;
        Ok(parts)
    }

    /// Sitzungen des Hosts.
    pub fn list(&self) -> Result<Vec<SessionInfo>, String> {
        let (tx, rx) = mpsc::channel();
        lock(&self.inner).lists.push(tx);
        self.send(&Msg::List).map_err(|e| e.to_string())?;
        rx.recv_timeout(REPLY_TIMEOUT).map_err(|_| "session host did not answer".to_string())
    }

    pub fn set_meta(&self, id: u64, data: Vec<u8>) {
        let _ = self.send(&Msg::Meta { id, data });
    }

    pub fn set_replies(&self, id: u64, cache: ReplyCache) {
        let _ = self.send(&Msg::Replies { id, cache });
    }

    /// Abbild für den nächsten Hub (in Teilen).
    pub fn send_snapshot(&self, id: u64, seq: u64, data: &[u8]) -> std::io::Result<()> {
        let parts: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(proto::MAX_SNAPSHOT_PART).collect() };
        let last = parts.len() - 1;
        for (i, p) in parts.into_iter().enumerate() {
            self.send(&Msg::Snapshot { id, seq, more: i < last, data: p.to_vec() })?;
        }
        Ok(())
    }

    /// Update/Neustart: der Hub geht, die Sitzungen bleiben.
    pub fn detach(&self) {
        let _ = self.send(&Msg::Detach);
    }

    /// Normales Beenden (Entscheidung 17): alle Sitzungen und den Host beenden.
    pub fn shutdown(&self) {
        let _ = self.send(&Msg::Shutdown);
    }
}

/// Den Host-Prozess starten: losgelöst vom Hub (Windows: ohne Konsole, aus dem Job des Hubs ausgebrochen,
/// Entscheidung 20; Unix: eigene Prozessgruppe). Scheitert der Ausbruch, gibt es keinen Host.
fn start_host(exe: &Path, dir: &Path) -> Result<(), String> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(super::SUBCOMMAND).arg("--data-dir").arg(dir);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS};
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    // Variablen des Hubs, die nur für ihn gelten, nicht weitergeben.
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("PANELDECK_") && k != "PANELDECK_TEST_ROOT" {
            cmd.env_remove(k);
        }
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    // Nicht auf den Host warten; das Kind-Handle nur abräumen, sobald er endet.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Datenordner des Hosts (gleich dem des Hubs).
pub fn host_dir() -> PathBuf {
    crate::state::data_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(script: &str) -> SpawnSpec {
        let (program, args): (&str, Vec<String>) = if cfg!(windows) { ("cmd.exe", vec!["/d".into(), "/c".into(), script.into()]) } else { ("/bin/sh", vec!["-c".into(), script.into()]) };
        SpawnSpec { program: program.into(), args, env: std::env::vars().filter(|(k, _)| !k.starts_with("PANELDECK_")).collect(), cols: 80, rows: 24, ..Default::default() }
    }

    /// Lesen bis `stop` im Text steht oder EOF; beantwortet dabei wie der echte Hub die Startfrage von ConPTY.
    fn read_until(r: &mut dyn Read, w: &mut dyn Write, stop: Option<&str>) -> String {
        let mut text = String::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = r.read(&mut buf).unwrap();
            if n == 0 {
                return text;
            }
            if buf[..n].windows(4).any(|x| x == b"\x1b[6n") {
                w.write_all(b"\x1b[1;1R").unwrap();
            }
            text.push_str(&String::from_utf8_lossy(&buf[..n]));
            if stop.is_some_and(|s| text.contains(s)) {
                return text;
            }
        }
    }

    fn data_dir(name: &str) -> PathBuf {
        let root = std::env::var_os("PANELDECK_TEST_ROOT").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let d = root.join(format!("link-{name}-{}", &proto::Token::generate().unwrap().to_hex()[..8]));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Host im Testprozess (wie `main_entry`, nur ohne eigenen Prozess).
    fn host_in_process(dir: &Path) -> Arc<super::super::server::Host> {
        use super::super::{server, transport};
        let token = proto::Token::generate().unwrap();
        let endpoint = transport::new_endpoint().unwrap();
        let listener = Arc::new(transport::Listener::bind(&endpoint).unwrap());
        let info = HostInfo { format: 1, pid: std::process::id(), proto_min: proto::PROTO_MIN, proto_max: proto::PROTO_MAX, version: "test".into(), endpoint, token: token.to_hex() };
        std::fs::write(dir.join(super::super::INFO_FILE), serde_json::to_vec(&info).unwrap()).unwrap();
        let host = server::Host::new(server::Config { token, version: "test".into(), default_buffer: server::DEFAULT_BUFFER, idle_exit: Duration::from_secs(30) });
        let h = host.clone();
        std::thread::spawn(move || h.serve(move || listener.accept()));
        host
    }

    #[test]
    fn a_session_in_the_host_works_like_a_local_one() {
        let dir = data_dir("spawn");
        let _host = host_in_process(&dir);
        let link = Link::connect(&dir).unwrap();
        let s = link.spawn(spec(if cfg!(windows) { "echo link-ok& exit 7" } else { "echo link-ok; exit 7" })).unwrap();
        assert!(s.pid.is_some());
        let backend = s.backend;
        let tap = s.tap.clone();
        let (mut r, mut w) = (s.reader, s.writer);
        let text = read_until(&mut *r, &mut *w, None);
        assert!(text.contains("link-ok"), "{text:?}");
        assert!(!tap.replaying(), "frische Ausgabe ist nicht nachgespielt");
        assert!(tap.seq() > 0);
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !backend.has_exited() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(backend.exit_code(), Some(7));
    }

    #[test]
    fn the_next_hub_gets_the_snapshot_and_the_missed_output_as_replay() {
        let dir = data_dir("attach");
        let _host = host_in_process(&dir);
        let link = Link::connect(&dir).unwrap();
        let script = if cfg!(windows) { "echo vorher& ping -n 3 127.0.0.1 >nul& echo nachher" } else { "echo vorher; sleep 2; echo nachher" };
        let mut s = link.spawn(spec(script)).unwrap();
        let mut buf = [0u8; 4096];
        read_until(&mut *s.reader, &mut *s.writer, Some("vorher"));
        let seq = s.tap.seq();
        link.send_snapshot(s.id, seq, b"ABBILD").unwrap();
        link.detach();
        drop(link);
        // Der nächste Hub.
        let until = std::time::Instant::now() + Duration::from_secs(5);
        let link2 = loop {
            match Link::connect(&dir) {
                Ok(l) => break l,
                Err(_) if std::time::Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => panic!("{e}"),
            }
        };
        let info = link2.list().unwrap().into_iter().find(|i| i.id == s.id).expect("Sitzung lebt");
        assert!(info.snapshot);
        let s2 = link2.attach(&info).unwrap();
        let tap = s2.tap.clone();
        let mut r = s2.reader;
        let n = r.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"ABBILD", "zuerst das Abbild");
        assert!(tap.replaying());
        assert_eq!(tap.seq(), seq);
        let mut w = s2.writer;
        let rest = read_until(&mut *r, &mut *w, None);
        assert!(rest.contains("nachher") && !rest.contains("vorher"), "nur was danach kam: {rest:?}");
    }
}
