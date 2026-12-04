//! Ende-zu-Ende-Tests des Sitzungs-Hosts (#475) mit einer Schein-Shell (cmd.exe bzw. /bin/sh) über den echten Kanal.

use super::client::{Client, ConnectError};
use super::proto::{self, ErrCode, Msg, SessionInfo, SpawnSpec, Token};
use super::server::{Config, Host, DEFAULT_BUFFER, MIN_BUFFER};
use super::transport;
use std::io::Write;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(30);

fn start_host(idle: Duration) -> (Arc<Host>, String, Token) {
    let token = Token::generate().unwrap();
    let ep = transport::new_endpoint().unwrap();
    let l = Arc::new(transport::Listener::bind(&ep).unwrap());
    let host = Host::new(Config { token: token.clone(), version: "test".into(), default_buffer: DEFAULT_BUFFER, idle_exit: idle });
    let h = host.clone();
    std::thread::spawn(move || h.serve(move || l.accept()));
    (host, ep, token)
}

/// Ein Schein-Hub: schreibt Rahmen, liest in einem Thread in einen Kanal.
struct Hub {
    w: Arc<Mutex<Box<dyn Write + Send>>>,
    rx: Receiver<Msg>,
}

impl Hub {
    fn connect(ep: &str, token: &Token) -> Hub {
        let c = Client::connect(ep, token, None, Duration::from_secs(5)).expect("Anmeldung");
        assert_eq!(c.proto, proto::PROTO_MAX);
        Hub::wrap(c)
    }

    /// Verbinden, solange der vorige Hub noch abgemeldet wird (`Busy`).
    fn connect_retry(ep: &str, token: &Token) -> Hub {
        let until = Instant::now() + WAIT;
        loop {
            match Client::connect(ep, token, None, Duration::from_secs(5)) {
                Ok(c) => return Hub::wrap(c),
                Err(ConnectError::Refused(ErrCode::Busy, _)) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => panic!("{e:?}"),
            }
        }
    }

    fn wrap(c: Client) -> Hub {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut r = c.reader;
        let w = Arc::new(Mutex::new(c.writer));
        // Schwach: Das Verwerfen des Hubs schließt die Verbindung (der Lese-Thread hält sie nicht offen).
        let answer = Arc::downgrade(&w);
        std::thread::spawn(move || {
            while let Ok(m) = proto::read_msg(&mut *r, proto::MAX_FRAME) {
                // Wie der echte Hub: die Frage des Konsolen-Hosts nach der Cursorposition beantworten (ConPTY wartet
                // beim Start darauf).
                if let Msg::Output { id, data, .. } = &m {
                    if data.windows(4).any(|x| x == b"\x1b[6n") {
                        if let Some(w) = answer.upgrade() {
                            let _ = Msg::Input { id: *id, data: b"\x1b[1;1R".to_vec() }.write_to(&mut **w.lock().unwrap());
                        }
                    }
                }
                if tx.send(m).is_err() {
                    break;
                }
            }
        });
        Hub { w, rx }
    }

    fn send(&mut self, m: Msg) {
        m.write_to(&mut **self.w.lock().unwrap()).expect("senden");
    }

    /// Rahmen sammeln, bis `done` einen erkennt (der zählt mit).
    fn until(&self, mut done: impl FnMut(&Msg) -> bool) -> Vec<Msg> {
        let end = Instant::now() + WAIT;
        let mut got = Vec::new();
        loop {
            match self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(m) => {
                    let stop = done(&m);
                    got.push(m);
                    if stop {
                        return got;
                    }
                }
                Err(RecvTimeoutError::Timeout) => panic!("Zeitüberschreitung; bisher: {}", describe(&got)),
                Err(RecvTimeoutError::Disconnected) => panic!("Verbindung zu; bisher: {}", describe(&got)),
            }
        }
    }

    fn spawn(&mut self, spec: SpawnSpec) -> u64 {
        self.send(Msg::Spawn { req: 7, spec });
        match self.until(|m| matches!(m, Msg::Spawned { .. } | Msg::Error { .. })).pop() {
            Some(Msg::Spawned { req: 7, id, pid }) => {
                assert!(pid.is_some());
                id
            }
            other => panic!("{other:?}"),
        }
    }

    fn list(&mut self) -> Vec<SessionInfo> {
        self.send(Msg::List);
        match self.until(|m| matches!(m, Msg::SessionList { .. })).pop() {
            Some(Msg::SessionList { sessions }) => sessions,
            _ => unreachable!(),
        }
    }

    /// Abmelden (Neustart des Hubs), Sitzungen laufen weiter.
    fn detach(mut self) {
        self.send(Msg::Detach);
    }
}

fn describe(msgs: &[Msg]) -> String {
    let text: String = msgs.iter().filter_map(|m| if let Msg::Output { data, .. } = m { Some(String::from_utf8_lossy(data).into_owned()) } else { None }).collect();
    format!("{} Rahmen, Text {:?}, sonst {:?}", msgs.len(), text, msgs.iter().filter(|m| !matches!(m, Msg::Output { .. })).collect::<Vec<_>>())
}

/// Ausgabe einer Sitzung ab `from` zusammensetzen; prüft, dass die Folgenummern lückenlos sind.
fn output(msgs: &[Msg], id: u64, from: u64) -> Vec<u8> {
    let mut at = from;
    let mut out = Vec::new();
    for m in msgs {
        if let Msg::Output { id: i, seq, data } = m {
            if *i == id {
                assert_eq!(*seq, at, "lückenlos");
                at += data.len() as u64;
                out.extend_from_slice(data);
            }
        }
    }
    out
}

fn has(out: &[u8], needle: &str) -> bool {
    String::from_utf8_lossy(out).contains(needle)
}

fn exit_of(msgs: &[Msg], id: u64) -> Option<Option<u32>> {
    msgs.iter().find_map(|m| if let Msg::Exit { id: i, code } = m { (*i == id).then_some(*code) } else { None })
}

fn env() -> Vec<(String, String)> {
    std::env::vars().filter(|(k, _)| !k.to_ascii_uppercase().starts_with("PANELDECK_")).collect()
}

/// Schein-Shell mit einem Skript (cmd.exe /c bzw. /bin/sh -c).
fn script(s: &str, buffer: u64) -> SpawnSpec {
    #[cfg(windows)]
    let (program, args) = ("cmd.exe", vec!["/d".to_string(), "/c".to_string(), s.to_string()]);
    #[cfg(unix)]
    let (program, args) = ("/bin/sh", vec!["-c".to_string(), s.to_string()]);
    SpawnSpec { program: program.into(), args, cwd: None, env: env(), cols: 100, rows: 30, px_w: 0, px_h: 0, buffer, meta: b"fake".to_vec(), job: String::new() }
}

/// Interaktive Schein-Shell.
fn interactive() -> SpawnSpec {
    #[cfg(windows)]
    let (program, args) = ("cmd.exe", vec!["/d".to_string()]);
    #[cfg(unix)]
    let (program, args) = ("/bin/sh", vec![]);
    SpawnSpec { program: program.into(), args, cwd: None, env: env(), cols: 100, rows: 30, px_w: 0, px_h: 0, buffer: 0, meta: vec![], job: String::new() }
}

/// Rechnung in der Shell: das Ergebnis steht nicht im Echo der Eingabe.
fn calc(n: u32) -> String {
    if cfg!(windows) { format!("set /a 6*7000+{n}\r") } else { format!("echo $((6*7000+{n}))\r") }
}

/// Erst warten, dann rechnen (Ausgabe kommt, während kein Hub verbunden ist).
fn calc_later(n: u32) -> String {
    if cfg!(windows) { format!("ping -n 3 127.0.0.1 >nul & set /a 6*7000+{n}\r") } else { format!("sleep 2; echo $((6*7000+{n}))\r") }
}

#[test]
fn a_spawned_program_delivers_its_output_and_exit_code() {
    let (_host, ep, token) = start_host(Duration::from_secs(3600));
    let mut hub = Hub::connect(&ep, &token);
    let cmd = if cfg!(windows) { "echo hello-host& exit 3" } else { "printf hello-host; exit 3" };
    let id = hub.spawn(script(cmd, 0));
    let msgs = hub.until(|m| matches!(m, Msg::Exit { .. }));
    assert!(has(&output(&msgs, id, 0), "hello-host"), "{}", describe(&msgs));
    assert_eq!(exit_of(&msgs, id), Some(Some(3)));
    // Exit-Code bleibt, bis der Hub die Sitzung vergisst.
    let l = hub.list();
    assert_eq!(l.len(), 1);
    assert_eq!((l[0].id, l[0].exit, l[0].meta.as_slice()), (id, Some(Some(3)), b"fake".as_slice()));
    hub.send(Msg::Kill { id });
    assert!(hub.list().is_empty());
}

#[test]
fn a_wrong_token_or_protocol_version_is_refused() {
    let (_host, ep, token) = start_host(Duration::from_secs(3600));
    let other = Token::generate().unwrap();
    assert!(matches!(Client::connect(&ep, &other, None, Duration::from_secs(5)), Err(ConnectError::Refused(ErrCode::BadToken, _))));
    assert!(matches!(Client::connect(&ep, &token, Some((90, 99)), Duration::from_secs(5)), Err(ConnectError::Refused(ErrCode::Version, _))));
    // Ein neuerer Hub mit größerem Bereich bekommt die höchste gemeinsame Version (Entscheidung 2).
    let c = Client::connect(&ep, &token, Some((proto::PROTO_MIN, proto::PROTO_MAX + 5)), Duration::from_secs(5)).unwrap();
    assert_eq!(c.proto, proto::PROTO_MAX);
}

#[test]
fn nothing_but_a_small_hello_is_accepted_before_login() {
    let (_host, ep, _token) = start_host(Duration::from_secs(3600));
    let answer = |bytes: &[u8]| {
        let (mut r, mut w) = transport::connect(&ep, Duration::from_secs(5)).unwrap();
        w.write_all(bytes).unwrap();
        w.flush().unwrap();
        proto::read_msg(&mut *r, proto::MAX_FRAME).unwrap()
    };
    // Rahmen größer als erlaubt (nur der Kopf wird gelesen).
    assert!(matches!(answer(&(1u32 << 20).to_le_bytes()), Msg::Error { code: ErrCode::TooLarge, .. }));
    // Ein anderer Rahmen vor `Hello`.
    assert!(matches!(answer(&Msg::List.encode()), Msg::Error { code: ErrCode::NotAuthenticated, .. }));
    // Kaputtes `Hello`.
    assert!(matches!(answer(&[3, 0, 0, 0, 0x01, b'X', b'Y']), Msg::Error { code: ErrCode::Malformed, .. }));
}

#[test]
fn a_malformed_frame_after_login_is_answered_and_the_connection_stays() {
    let (_host, ep, token) = start_host(Duration::from_secs(3600));
    let mut hub = Hub::connect(&ep, &token);
    hub.w.lock().unwrap().write_all(&[2, 0, 0, 0, 0xee, 1]).unwrap();
    assert!(matches!(hub.until(|_| true).pop(), Some(Msg::Error { code: ErrCode::Malformed, .. })));
    hub.send(Msg::Output { id: 1, seq: 0, data: vec![] });
    assert!(matches!(hub.until(|_| true).pop(), Some(Msg::Error { code: ErrCode::Malformed, .. })), "Rahmen nur vom Host an den Hub");
    hub.send(Msg::Attach { id: 999, seq: 0 });
    assert!(matches!(hub.until(|_| true).pop(), Some(Msg::Error { code: ErrCode::NotFound, .. })));
    assert!(hub.list().is_empty());
}

#[test]
fn only_one_hub_at_a_time() {
    let (_host, ep, token) = start_host(Duration::from_secs(3600));
    let a = Hub::connect(&ep, &token);
    assert!(matches!(Client::connect(&ep, &token, None, Duration::from_secs(5)), Err(ConnectError::Refused(ErrCode::Busy, _))));
    a.detach();
    let mut b = Hub::connect_retry(&ep, &token);
    assert!(b.list().is_empty());
    // Ein abgestürzter Hub (Verbindung einfach weg) gibt den Platz ebenso frei.
    drop(b);
    let _c = Hub::connect_retry(&ep, &token);
}

#[test]
fn a_session_survives_its_hub_and_the_next_hub_gets_snapshot_and_missed_output() {
    let (_host, ep, token) = start_host(Duration::from_secs(3600));
    let mut a = Hub::connect(&ep, &token);
    let id = a.spawn(interactive());
    a.send(Msg::Input { id, data: calc(1).into_bytes() });
    let mut seen = Vec::new();
    let msgs = a.until(|m| {
        if let Msg::Output { data, .. } = m {
            seen.extend_from_slice(data);
        }
        has(&seen, "42001")
    });
    let snap_at = output(&msgs, id, 0).len() as u64;
    // Alter Hub: Momentaufnahme in zwei Teilen, ein Befehl, der erst später ausgibt, dann Neustart.
    a.send(Msg::Snapshot { id, seq: snap_at, more: true, data: b"SNAP-".to_vec() });
    a.send(Msg::Snapshot { id, seq: snap_at, more: false, data: b"DATA".to_vec() });
    a.send(Msg::Input { id, data: calc_later(2).into_bytes() });
    a.detach();
    std::thread::sleep(Duration::from_millis(3500));

    let mut b = Hub::connect_retry(&ep, &token);
    let l = b.list();
    assert_eq!(l.len(), 1);
    assert_eq!((l[0].exit, l[0].snapshot), (None, true), "läuft weiter, Momentaufnahme liegt bereit");
    b.send(Msg::Attach { id, seq: 0 });
    let mut seen = Vec::new();
    let msgs = b.until(|m| {
        if let Msg::Output { data, .. } = m {
            seen.extend_from_slice(data);
        }
        has(&seen, "42002")
    });
    match &msgs[0] {
        Msg::Attached { id: i, from_seq, snapshot: true, .. } => assert_eq!((*i, *from_seq), (id, snap_at)),
        m => panic!("{m:?}"),
    }
    let snap: Vec<u8> = msgs.iter().filter_map(|m| if let Msg::Snapshot { seq, data, .. } = m { assert_eq!(*seq, snap_at); Some(data.clone()) } else { None }).flatten().collect();
    assert_eq!(snap, b"SNAP-DATA");
    assert!(matches!(msgs.iter().filter(|m| matches!(m, Msg::Snapshot { .. })).last(), Some(Msg::Snapshot { more: false, .. })));
    assert!(has(&output(&msgs, id, snap_at), "42002"), "Ausgabe ohne Hub kommt nach");
    // Die Sitzung lebt: neue Eingabe, Ende mit Exit-Code.
    b.send(Msg::Input { id, data: b"exit 5\r".to_vec() });
    let msgs = b.until(|m| matches!(m, Msg::Exit { .. }));
    assert_eq!(exit_of(&msgs, id), Some(Some(5)));
}

#[test]
fn a_full_buffer_pauses_the_program_and_nothing_is_lost() {
    let (_host, ep, token) = start_host(Duration::from_secs(3600));
    let mut a = Hub::connect(&ep, &token);
    // Unix: weit mehr als Puffer, Lesestück und Kernel-Puffer zusammen – das Programm muss beim Schreiben warten.
    let lines = if cfg!(windows) { 3000 } else { 30000 };
    let cmd = if cfg!(windows) {
        format!("ping -n 2 127.0.0.1 >nul & (for /L %i in (0,1,{}) do @echo line-%i) & exit 7", lines - 1)
    } else {
        format!("sleep 1; i=0; while [ $i -lt {lines} ]; do echo line-$i; i=$((i+1)); done; exit 7")
    };
    let id = a.spawn(script(&cmd, MIN_BUFFER as u64));
    let a_rx = {
        let Hub { w, rx } = a;
        let _ = Msg::Detach.write_to(&mut **w.lock().unwrap());
        rx
    };
    let mut b = Hub::connect_retry(&ep, &token);
    let until = Instant::now() + WAIT;
    let info = loop {
        let l = b.list();
        if l[0].paused {
            break l[0].clone();
        }
        assert!(Instant::now() < until, "nie angehalten: {l:?}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(info.end_seq - info.start_seq, MIN_BUFFER as u64, "Puffer genau voll");
    std::thread::sleep(Duration::from_millis(500));
    let later = b.list()[0].clone();
    assert_eq!((later.start_seq, later.end_seq, later.paused), (info.start_seq, info.end_seq, true), "nichts verdrängt, nichts dazu");
    assert_eq!(later.exit, None, "Ende erst nach aller Ausgabe");
    if cfg!(unix) {
        assert!(crate::platform::process::is_alive(later.pid.unwrap()), "das Programm wartet beim Schreiben");
    }
    // Was der erste Hub noch bekam, plus alles ab seinem Stand vom nächsten Hub.
    let a_msgs: Vec<Msg> = a_rx.try_iter().collect();
    let first = output(&a_msgs, id, 0);
    b.send(Msg::Attach { id, seq: first.len() as u64 });
    let msgs = b.until(|m| matches!(m, Msg::Exit { .. }));
    let Msg::Attached { from_seq, .. } = msgs[0] else { panic!("{:?}", msgs[0]) };
    assert_eq!(from_seq, first.len() as u64, "ab dem Stand des ersten Hubs");
    let all = [first, output(&msgs, id, from_seq)].concat();
    let text = String::from_utf8_lossy(&all);
    if cfg!(unix) {
        // Unverändert durchgereicht: jede Zeile genau einmal, in Reihenfolge.
        let got: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).filter(|l| l.starts_with("line-")).collect();
        let want: Vec<String> = (0..lines).map(|i| format!("line-{i}")).collect();
        assert_eq!(got, want);
    } else {
        assert!(text.contains("line-2999"), "{}", &text[text.len().saturating_sub(300)..]);
    }
    assert_eq!(exit_of(&msgs, id), Some(Some(7)));
}

#[test]
fn the_exit_code_waits_for_the_next_hub() {
    let (_host, ep, token) = start_host(Duration::from_secs(3600));
    let mut a = Hub::connect(&ep, &token);
    let cmd = if cfg!(windows) { "ping -n 2 127.0.0.1 >nul & echo bye& exit 4" } else { "sleep 1; printf bye; exit 4" };
    let id = a.spawn(script(cmd, 0));
    a.detach();
    let mut b = Hub::connect_retry(&ep, &token);
    let until = Instant::now() + WAIT;
    while b.list()[0].exit.is_none() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(b.list()[0].exit, Some(Some(4)));
    b.send(Msg::Attach { id, seq: 0 });
    let msgs = b.until(|m| matches!(m, Msg::Exit { .. }));
    assert!(has(&output(&msgs, id, 0), "bye"), "{}", describe(&msgs));
    assert_eq!(exit_of(&msgs, id), Some(Some(4)));
    b.send(Msg::Kill { id });
    assert!(b.list().is_empty(), "vergessen");
}

#[test]
fn kill_ends_a_running_program() {
    let (_host, ep, token) = start_host(Duration::from_secs(3600));
    let mut hub = Hub::connect(&ep, &token);
    let id = hub.spawn(interactive());
    hub.send(Msg::Resize { id, cols: 120, rows: 40, px_w: 0, px_h: 0 });
    hub.send(Msg::Kill { id });
    let msgs = hub.until(|m| matches!(m, Msg::Exit { .. }));
    assert!(exit_of(&msgs, id).is_some());
}

#[test]
fn an_idle_host_ends_by_itself() {
    let (host, _ep, _token) = start_host(Duration::from_millis(200));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        host.wait_done();
        let _ = tx.send(());
    });
    assert!(rx.recv_timeout(Duration::from_secs(10)).is_ok());
}

#[test]
fn shutdown_ends_all_sessions_and_the_host() {
    let (host, ep, token) = start_host(Duration::from_secs(3600));
    let mut hub = Hub::connect(&ep, &token);
    let _id = hub.spawn(interactive());
    let h = host.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        h.wait_done();
        let _ = tx.send(());
    });
    assert!(rx.recv_timeout(Duration::from_millis(500)).is_err(), "läuft noch");
    hub.send(Msg::Shutdown);
    assert!(rx.recv_timeout(WAIT).is_ok());
    let until = Instant::now() + WAIT;
    while host.running_sessions() > 0 {
        assert!(Instant::now() < until, "Sitzung läuft noch");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn host_info_round_trips_and_the_host_refuses_a_second_instance() {
    let base = std::env::var_os("PANELDECK_TEST_ROOT").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("session-host-{}-{}", std::process::id(), &Token::generate().unwrap().to_hex()[..8]));
    std::fs::create_dir_all(&dir).unwrap();
    // Sperre halten wie ein laufender Host: ein zweiter beendet sich mit 3.
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(super::LOCK_FILE)).unwrap();
    f.try_lock().unwrap();
    assert_eq!(super::main_entry(&["--data-dir".into(), dir.to_string_lossy().into_owned()]), 3);
    drop(f);
    assert_eq!(super::main_entry(&[]), 2, "ohne Datenordner");
    assert_eq!(super::main_entry(&["--other".into(), "x".into()]), 2);
    let info = super::HostInfo { format: 1, pid: 1, proto_min: 1, proto_max: 1, version: "v".into(), endpoint: "e".into(), token: Token::generate().unwrap().to_hex() };
    crate::state::write_atomic(&dir.join(super::INFO_FILE), &serde_json::to_vec(&info).unwrap()).unwrap();
    let back = super::HostInfo::read(&dir).unwrap();
    assert_eq!(back, info);
    assert!(back.token().is_some());
    let _ = std::fs::remove_dir_all(&dir);
}
