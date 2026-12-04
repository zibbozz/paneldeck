//! Protokoll zwischen Hub und Sitzungs-Host (#475): binäre Rahmen mit Längenpräfix, versioniert.
//!
//! Rahmen: `u32` Länge (Little Endian, zählt Typ + Inhalt), `u8` Typ, Inhalt. Zahlen sind Little Endian, Texte UTF-8 mit
//! `u32`-Länge, Bytefolgen ebenso. Vor der Anmeldung (`Hello` mit Token) nimmt der Host nur kleine Rahmen an
//! ([`MAX_HELLO_FRAME`]), danach höchstens [`MAX_FRAME`]. Die Länge wird geprüft, bevor Speicher angelegt wird.
//!
//! Versionen: Der Hub nennt in `Hello` seinen Bereich (`proto_min`..=`proto_max`), der Host antwortet mit `Welcome`
//! und der höchsten gemeinsamen Version ([`negotiate`]) oder mit `Error { code: Version }`. Ein neuer Hub spricht so
//! auch mit einem älteren Host weiter (Entscheidung 2); neue Rahmen kommen nur mit einer neuen Version dazu.

use std::io::{Read, Write};

/// Älteste und neueste Protokollversion dieses Programms.
pub const PROTO_MIN: u16 = 1;
pub const PROTO_MAX: u16 = 1;

/// Kennung am Anfang von `Hello` (fremde Programme am Kanal fallen sofort auf).
pub const MAGIC: [u8; 4] = *b"PDSH";

/// Größter Rahmen nach der Anmeldung (Typ + Inhalt). Ausgabe/Eingabe wird in kleinere Stücke ([`MAX_CHUNK`]) geteilt,
/// Momentaufnahmen in Teile (`Snapshot::more`).
pub const MAX_FRAME: usize = 4 << 20;
/// Größter Rahmen vor der Anmeldung.
pub const MAX_HELLO_FRAME: usize = 4096;
/// Größtes Stück Ausgabe bzw. Eingabe je Rahmen.
pub const MAX_CHUNK: usize = 64 * 1024;
/// Größter Teil einer Momentaufnahme je Rahmen.
pub const MAX_SNAPSHOT_PART: usize = 1 << 20;
/// Längste fertige Antwort (DA1/DA2) im Antwortspeicher.
pub const MAX_REPLY: usize = 256;
/// Größte Metadaten je Sitzung (vom Hub gesetzt, für den Host undurchsichtig).
pub const MAX_META: usize = 64 * 1024;
/// Länge des Tokens in Bytes.
pub const TOKEN_LEN: usize = 32;

/// Geheimer Schlüssel des Hosts (`host.json`): Wer verbinden will, muss ihn in `Hello` nennen.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(pub [u8; TOKEN_LEN]);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(…)") // nie im Protokoll oder in Fehlermeldungen
    }
}

impl Token {
    /// Neuer zufälliger Token (Zufall des Betriebssystems).
    pub fn generate() -> std::io::Result<Token> {
        let mut b = [0u8; TOKEN_LEN];
        getrandom::fill(&mut b).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(Token(b))
    }

    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn from_hex(s: &str) -> Option<Token> {
        let s = s.trim();
        if s.len() != TOKEN_LEN * 2 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let mut b = [0u8; TOKEN_LEN];
        for (i, out) in b.iter_mut().enumerate() {
            *out = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(Token(b))
    }

    /// Vergleich in konstanter Zeit (verrät nicht, wie viele Bytes stimmen).
    pub fn matches(&self, other: &[u8]) -> bool {
        if other.len() != TOKEN_LEN {
            return false;
        }
        let mut diff = 0u8;
        for (a, b) in self.0.iter().zip(other) {
            diff |= a ^ b;
        }
        diff == 0
    }
}

/// Höchste gemeinsame Version zweier Bereiche (`(min, max)`), `None` ohne Überschneidung oder bei ungültigem Bereich.
pub fn negotiate(a: (u16, u16), b: (u16, u16)) -> Option<u16> {
    if a.0 > a.1 || b.0 > b.1 || a.0 == 0 || b.0 == 0 {
        return None;
    }
    let hi = a.1.min(b.1);
    let lo = a.0.max(b.0);
    (lo <= hi).then_some(hi)
}

/// Fehlercodes in `Error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrCode {
    /// Token falsch – die Verbindung wird danach geschlossen.
    BadToken,
    /// Keine gemeinsame Protokollversion (Entscheidung 12).
    Version,
    /// Rahmen kaputt (Typ unbekannt, Inhalt zu kurz/lang, kein UTF-8).
    Malformed,
    /// Rahmen zu groß.
    TooLarge,
    /// Schon ein Hub verbunden (Entscheidung 19: einer zur Zeit).
    Busy,
    /// Sitzung unbekannt.
    NotFound,
    /// Programm ließ sich nicht starten.
    SpawnFailed,
    /// Erst `Hello`.
    NotAuthenticated,
    /// Momentaufnahme passt nicht (Folgenummer nicht mehr im Puffer, zu groß).
    BadSnapshot,
    /// Unbekannter Code einer neueren Gegenseite.
    Other(u16),
}

impl ErrCode {
    fn to_u16(self) -> u16 {
        match self {
            ErrCode::BadToken => 1,
            ErrCode::Version => 2,
            ErrCode::Malformed => 3,
            ErrCode::TooLarge => 4,
            ErrCode::Busy => 5,
            ErrCode::NotFound => 6,
            ErrCode::SpawnFailed => 7,
            ErrCode::NotAuthenticated => 8,
            ErrCode::BadSnapshot => 9,
            ErrCode::Other(c) => c,
        }
    }

    fn from_u16(c: u16) -> ErrCode {
        match c {
            1 => ErrCode::BadToken,
            2 => ErrCode::Version,
            3 => ErrCode::Malformed,
            4 => ErrCode::TooLarge,
            5 => ErrCode::Busy,
            6 => ErrCode::NotFound,
            7 => ErrCode::SpawnFailed,
            8 => ErrCode::NotAuthenticated,
            9 => ErrCode::BadSnapshot,
            c => ErrCode::Other(c),
        }
    }
}

/// Was in `Spawn` steht: das Programm mit seiner vollständigen Umgebung (der Hub rechnet sie aus, der Host erbt nichts).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    /// Vollständige Umgebung (der Host leert seine eigene vorher).
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
    pub px_w: u16,
    pub px_h: u16,
    /// Puffer ohne Hub in Bytes (Entscheidung 4; 0 = Standard des Hosts).
    pub buffer: u64,
    /// Metadaten des Hubs (undurchsichtig, höchstens [`MAX_META`]).
    pub meta: Vec<u8>,
    /// Kennung des Sitzungs-Jobs (Entscheidung 4A): Windows = Name des Job Objects, das der Host anlegt und der Hub
    /// per Name öffnet; Linux/macOS = Markierung in der Umgebung der Shell. Leer = kein Job.
    pub job: String,
}

/// Eine Sitzung in `SessionList`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: u64,
    pub pid: Option<u32>,
    /// `Some` = beendet (mit Exit-Code, falls bekannt).
    pub exit: Option<Option<u32>>,
    /// Ältestes und nächstes Byte im Puffer (Folgenummern).
    pub start_seq: u64,
    pub end_seq: u64,
    /// Angehalten, weil der Puffer voll ist (Entscheidung 5).
    pub paused: bool,
    /// Der Host hält eine Momentaufnahme des letzten Hubs.
    pub snapshot: bool,
    pub meta: Vec<u8>,
}

/// Ein Rahmen. Richtung: H→S = Hub an Host, S→H = Host an Hub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    /// H→S, zuerst: Versionsbereich, Programmversion des Hubs, Token.
    Hello { proto_min: u16, proto_max: u16, version: String, token: Vec<u8> },
    /// S→H: gewählte Version, Bereich und Programmversion des Hosts.
    Welcome { proto: u16, proto_min: u16, proto_max: u16, host_version: String, host_pid: u32 },
    /// S→H: Fehler zu Anfrage `req` (0 = keine bestimmte).
    Error { req: u32, code: ErrCode, message: String },
    /// H→S: Programm starten; Antwort `Spawned` oder `Error` mit derselben `req`.
    Spawn { req: u32, spec: SpawnSpec },
    /// S→H: gestartet (danach ist die Sitzung angehängt, Ausgabe ab Folgenummer 0).
    Spawned { req: u32, id: u64, pid: Option<u32> },
    /// H→S: an eine Sitzung anhängen; `seq` = so weit hat der Hub die Ausgabe schon (0 = nichts).
    Attach { id: u64, seq: u64 },
    /// S→H: angehängt; danach ggf. `Snapshot`-Teile, dann `Output` ab `from_seq`, am Ende ggf. `Exit`.
    Attached { id: u64, from_seq: u64, end_seq: u64, snapshot: bool, paused: bool },
    /// H→S: Eingabe an das Programm.
    Input { id: u64, data: Vec<u8> },
    /// H→S: Größe.
    Resize { id: u64, cols: u16, rows: u16, px_w: u16, px_h: u16 },
    /// S→H: Ausgabe ab Folgenummer `seq` (Bytes des Programms, unverändert).
    Output { id: u64, seq: u64, data: Vec<u8> },
    /// S→H: Programm beendet (nach aller Ausgabe).
    Exit { id: u64, code: Option<u32> },
    /// H→S: Programm beenden (ganzer Prozessbaum); bei beendetem Programm: Sitzung vergessen.
    Kill { id: u64 },
    /// Beide Richtungen: Momentaufnahme der Emulation zum Stand `seq` (Entscheidung 6), in Teilen (`more`).
    Snapshot { id: u64, seq: u64, more: bool, data: Vec<u8> },
    /// H→S: Der Hub geht (Neustart, Update); die Sitzungen laufen weiter.
    Detach,
    /// H→S: Metadaten einer Sitzung setzen.
    Meta { id: u64, data: Vec<u8> },
    /// H→S: Sitzungen auflisten.
    List,
    /// S→H: Antwort auf `List`.
    SessionList { sessions: Vec<SessionInfo> },
    /// H→S: normales Beenden (Entscheidung 17): alle Sitzungen und den Host beenden.
    Shutdown,
    /// H→S: Antworten, die der Host ohne Hub auf Abfragen gibt (Entscheidung 7), je Sitzung.
    Replies { id: u64, cache: super::answer::ReplyCache },
}

/// Fehler beim Lesen/Zerlegen eines Rahmens.
#[derive(Debug)]
pub enum ProtoError {
    /// Gegenseite hat sauber geschlossen (vor einem Rahmen).
    Closed,
    Io(std::io::Error),
    /// Rahmen größer als erlaubt (Länge laut Kopf).
    TooLarge(usize),
    /// Inhalt passt nicht zum Typ.
    Malformed(&'static str),
}

impl std::fmt::Display for ProtoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProtoError::Closed => f.write_str("connection closed"),
            ProtoError::Io(e) => write!(f, "i/o: {e}"),
            ProtoError::TooLarge(n) => write!(f, "frame too large ({n} bytes)"),
            ProtoError::Malformed(w) => write!(f, "malformed frame: {w}"),
        }
    }
}

impl From<std::io::Error> for ProtoError {
    fn from(e: std::io::Error) -> Self {
        ProtoError::Io(e)
    }
}

mod ty {
    pub const HELLO: u8 = 0x01;
    pub const WELCOME: u8 = 0x02;
    pub const ERROR: u8 = 0x03;
    pub const SPAWN: u8 = 0x10;
    pub const SPAWNED: u8 = 0x11;
    pub const ATTACH: u8 = 0x12;
    pub const ATTACHED: u8 = 0x13;
    pub const INPUT: u8 = 0x14;
    pub const RESIZE: u8 = 0x15;
    pub const OUTPUT: u8 = 0x16;
    pub const EXIT: u8 = 0x17;
    pub const KILL: u8 = 0x18;
    pub const SNAPSHOT: u8 = 0x19;
    pub const DETACH: u8 = 0x1a;
    pub const META: u8 = 0x1b;
    pub const LIST: u8 = 0x1c;
    pub const SESSION_LIST: u8 = 0x1d;
    pub const SHUTDOWN: u8 = 0x1e;
    pub const REPLIES: u8 = 0x1f;
}

/// Schreibhilfe für den Inhalt eines Rahmens.
struct Enc(Vec<u8>);

impl Enc {
    fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(v as u8)
    }
    fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
        self
    }
    fn str(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }
    fn opt_u32(&mut self, v: Option<u32>) -> &mut Self {
        match v {
            Some(x) => self.u8(1).u32(x),
            None => self.u8(0),
        }
    }
}

/// Lesehilfe: jeder Zugriff prüft die Restlänge.
struct Dec<'a>(&'a [u8]);

impl<'a> Dec<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtoError> {
        if self.0.len() < n {
            return Err(ProtoError::Malformed("truncated"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, ProtoError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, ProtoError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, ProtoError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, ProtoError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn bool(&mut self) -> Result<bool, ProtoError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ProtoError::Malformed("bool")),
        }
    }
    fn bytes(&mut self) -> Result<Vec<u8>, ProtoError> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    fn str(&mut self) -> Result<String, ProtoError> {
        String::from_utf8(self.bytes()?).map_err(|_| ProtoError::Malformed("utf-8"))
    }
    fn opt_u32(&mut self) -> Result<Option<u32>, ProtoError> {
        Ok(if self.bool()? { Some(self.u32()?) } else { None })
    }
    /// Anzahl von Listeneinträgen; mehr als `max` ist kaputt (schützt vor riesigen Vorabbelegungen).
    fn count(&mut self, max: usize) -> Result<usize, ProtoError> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(ProtoError::Malformed("list too long"));
        }
        Ok(n)
    }
    fn end(&self) -> Result<(), ProtoError> {
        if self.0.is_empty() { Ok(()) } else { Err(ProtoError::Malformed("trailing bytes")) }
    }
}

impl Msg {
    /// Vollständiger Rahmen (Länge, Typ, Inhalt).
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc(Vec::with_capacity(32));
        let t = match self {
            Msg::Hello { proto_min, proto_max, version, token } => {
                e.0.extend_from_slice(&MAGIC);
                e.u16(*proto_min).u16(*proto_max).str(version).bytes(token);
                ty::HELLO
            }
            Msg::Welcome { proto, proto_min, proto_max, host_version, host_pid } => {
                e.0.extend_from_slice(&MAGIC);
                e.u16(*proto).u16(*proto_min).u16(*proto_max).str(host_version).u32(*host_pid);
                ty::WELCOME
            }
            Msg::Error { req, code, message } => {
                e.u32(*req).u16(code.to_u16()).str(message);
                ty::ERROR
            }
            Msg::Spawn { req, spec } => {
                e.u32(*req).str(&spec.program).u32(spec.args.len() as u32);
                for a in &spec.args {
                    e.str(a);
                }
                match &spec.cwd {
                    Some(c) => e.u8(1).str(c),
                    None => e.u8(0),
                };
                e.u32(spec.env.len() as u32);
                for (k, v) in &spec.env {
                    e.str(k).str(v);
                }
                e.u16(spec.cols).u16(spec.rows).u16(spec.px_w).u16(spec.px_h).u64(spec.buffer).bytes(&spec.meta).str(&spec.job);
                ty::SPAWN
            }
            Msg::Spawned { req, id, pid } => {
                e.u32(*req).u64(*id).opt_u32(*pid);
                ty::SPAWNED
            }
            Msg::Attach { id, seq } => {
                e.u64(*id).u64(*seq);
                ty::ATTACH
            }
            Msg::Attached { id, from_seq, end_seq, snapshot, paused } => {
                e.u64(*id).u64(*from_seq).u64(*end_seq).bool(*snapshot).bool(*paused);
                ty::ATTACHED
            }
            Msg::Input { id, data } => {
                e.u64(*id).bytes(data);
                ty::INPUT
            }
            Msg::Resize { id, cols, rows, px_w, px_h } => {
                e.u64(*id).u16(*cols).u16(*rows).u16(*px_w).u16(*px_h);
                ty::RESIZE
            }
            Msg::Output { id, seq, data } => {
                e.u64(*id).u64(*seq).bytes(data);
                ty::OUTPUT
            }
            Msg::Exit { id, code } => {
                e.u64(*id).opt_u32(*code);
                ty::EXIT
            }
            Msg::Kill { id } => {
                e.u64(*id);
                ty::KILL
            }
            Msg::Snapshot { id, seq, more, data } => {
                e.u64(*id).u64(*seq).bool(*more).bytes(data);
                ty::SNAPSHOT
            }
            Msg::Detach => ty::DETACH,
            Msg::Meta { id, data } => {
                e.u64(*id).bytes(data);
                ty::META
            }
            Msg::List => ty::LIST,
            Msg::SessionList { sessions } => {
                e.u32(sessions.len() as u32);
                for s in sessions {
                    e.u64(s.id).opt_u32(s.pid);
                    match s.exit {
                        Some(code) => e.u8(1).opt_u32(code),
                        None => e.u8(0),
                    };
                    e.u64(s.start_seq).u64(s.end_seq).bool(s.paused).bool(s.snapshot).bytes(&s.meta);
                }
                ty::SESSION_LIST
            }
            Msg::Shutdown => ty::SHUTDOWN,
            Msg::Replies { id, cache } => {
                e.u64(*id).bytes(&cache.da1).bytes(&cache.da2).u32(cache.colors.len() as u32);
                for (i, [r, g, b]) in &cache.colors {
                    e.u16(*i).u8(*r).u8(*g).u8(*b);
                }
                ty::REPLIES
            }
        };
        let body = e.0;
        let mut out = Vec::with_capacity(body.len() + 5);
        out.extend_from_slice(&((body.len() + 1) as u32).to_le_bytes());
        out.push(t);
        out.extend_from_slice(&body);
        out
    }

    /// Inhalt eines Rahmens vom Typ `t` zerlegen. Unbekannte Typen, fehlende oder überzählige Bytes sind Fehler.
    pub fn decode(t: u8, body: &[u8]) -> Result<Msg, ProtoError> {
        let mut d = Dec(body);
        let magic = |d: &mut Dec| -> Result<(), ProtoError> {
            if d.take(4)? != MAGIC { Err(ProtoError::Malformed("magic")) } else { Ok(()) }
        };
        let m = match t {
            ty::HELLO => {
                magic(&mut d)?;
                Msg::Hello { proto_min: d.u16()?, proto_max: d.u16()?, version: d.str()?, token: d.bytes()? }
            }
            ty::WELCOME => {
                magic(&mut d)?;
                Msg::Welcome { proto: d.u16()?, proto_min: d.u16()?, proto_max: d.u16()?, host_version: d.str()?, host_pid: d.u32()? }
            }
            ty::ERROR => Msg::Error { req: d.u32()?, code: ErrCode::from_u16(d.u16()?), message: d.str()? },
            ty::SPAWN => {
                let req = d.u32()?;
                let program = d.str()?;
                let n = d.count(4096)?;
                let mut args = Vec::with_capacity(n);
                for _ in 0..n {
                    args.push(d.str()?);
                }
                let cwd = if d.bool()? { Some(d.str()?) } else { None };
                let n = d.count(65536)?;
                let mut env = Vec::with_capacity(n);
                for _ in 0..n {
                    env.push((d.str()?, d.str()?));
                }
                let (cols, rows, px_w, px_h) = (d.u16()?, d.u16()?, d.u16()?, d.u16()?);
                let buffer = d.u64()?;
                let meta = d.bytes()?;
                if meta.len() > MAX_META {
                    return Err(ProtoError::Malformed("meta too large"));
                }
                let job = d.str()?;
                if job.len() > 128 {
                    return Err(ProtoError::Malformed("job name too long"));
                }
                Msg::Spawn { req, spec: SpawnSpec { program, args, cwd, env, cols, rows, px_w, px_h, buffer, meta, job } }
            }
            ty::SPAWNED => Msg::Spawned { req: d.u32()?, id: d.u64()?, pid: d.opt_u32()? },
            ty::ATTACH => Msg::Attach { id: d.u64()?, seq: d.u64()? },
            ty::ATTACHED => Msg::Attached { id: d.u64()?, from_seq: d.u64()?, end_seq: d.u64()?, snapshot: d.bool()?, paused: d.bool()? },
            ty::INPUT => Msg::Input { id: d.u64()?, data: d.bytes()? },
            ty::RESIZE => Msg::Resize { id: d.u64()?, cols: d.u16()?, rows: d.u16()?, px_w: d.u16()?, px_h: d.u16()? },
            ty::OUTPUT => Msg::Output { id: d.u64()?, seq: d.u64()?, data: d.bytes()? },
            ty::EXIT => Msg::Exit { id: d.u64()?, code: d.opt_u32()? },
            ty::KILL => Msg::Kill { id: d.u64()? },
            ty::SNAPSHOT => Msg::Snapshot { id: d.u64()?, seq: d.u64()?, more: d.bool()?, data: d.bytes()? },
            ty::DETACH => Msg::Detach,
            ty::META => {
                let (id, data) = (d.u64()?, d.bytes()?);
                if data.len() > MAX_META {
                    return Err(ProtoError::Malformed("meta too large"));
                }
                Msg::Meta { id, data }
            }
            ty::LIST => Msg::List,
            ty::SESSION_LIST => {
                let n = d.count(65536)?;
                let mut sessions = Vec::with_capacity(n.min(1024));
                for _ in 0..n {
                    let id = d.u64()?;
                    let pid = d.opt_u32()?;
                    let exit = if d.bool()? { Some(d.opt_u32()?) } else { None };
                    sessions.push(SessionInfo { id, pid, exit, start_seq: d.u64()?, end_seq: d.u64()?, paused: d.bool()?, snapshot: d.bool()?, meta: d.bytes()? });
                }
                Msg::SessionList { sessions }
            }
            ty::SHUTDOWN => Msg::Shutdown,
            ty::REPLIES => {
                let (id, da1, da2) = (d.u64()?, d.bytes()?, d.bytes()?);
                if da1.len() > MAX_REPLY || da2.len() > MAX_REPLY {
                    return Err(ProtoError::Malformed("reply too large"));
                }
                let n = d.count(259)?;
                let mut colors = Vec::with_capacity(n);
                for _ in 0..n {
                    let i = d.u16()?;
                    if i > 258 {
                        return Err(ProtoError::Malformed("color index"));
                    }
                    colors.push((i, [d.u8()?, d.u8()?, d.u8()?]));
                }
                Msg::Replies { id, cache: super::answer::ReplyCache { da1, da2, colors } }
            }
            _ => return Err(ProtoError::Malformed("unknown frame type")),
        };
        d.end()?;
        Ok(m)
    }

    /// Rahmen schreiben (ein `write_all`, dann `flush`).
    pub fn write_to(&self, w: &mut dyn Write) -> std::io::Result<()> {
        w.write_all(&self.encode())?;
        w.flush()
    }
}

/// Einen Rahmen lesen: Typ und Inhalt. `max` = größte erlaubte Länge (Typ + Inhalt); größere Rahmen werden abgelehnt,
/// bevor Speicher angelegt wird. EOF vor dem Kopf = [`ProtoError::Closed`], mitten im Rahmen = Ein-/Ausgabefehler.
pub fn read_frame(r: &mut dyn Read, max: usize) -> Result<(u8, Vec<u8>), ProtoError> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match r.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Err(ProtoError::Closed),
            Ok(0) => return Err(ProtoError::Io(std::io::ErrorKind::UnexpectedEof.into())),
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(ProtoError::Io(e)),
        }
    }
    let n = u32::from_le_bytes(len) as usize;
    if n == 0 {
        return Err(ProtoError::Malformed("empty frame"));
    }
    if n > max {
        return Err(ProtoError::TooLarge(n));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    let t = buf[0];
    buf.remove(0);
    Ok((t, buf))
}

/// Rahmen lesen und zerlegen.
pub fn read_msg(r: &mut dyn Read, max: usize) -> Result<Msg, ProtoError> {
    let (t, body) = read_frame(r, max)?;
    Msg::decode(t, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(m: Msg) {
        let bytes = m.encode();
        let mut r: &[u8] = &bytes;
        let back = read_msg(&mut r, MAX_FRAME).expect("lesbar");
        assert_eq!(back, m);
        assert!(r.is_empty(), "genau ein Rahmen");
    }

    #[test]
    fn every_message_survives_a_round_trip() {
        let spec = SpawnSpec {
            program: "C:\\Program Files\\Git\\bin\\bash.exe".into(),
            args: vec!["--login".into(), "-i".into(), "ä ö ü".into()],
            cwd: Some("D:\\Projekte\\x y".into()),
            env: vec![("PATH".into(), "C:\\a;C:\\b".into()), ("EMPTY".into(), String::new())],
            cols: 120,
            rows: 40,
            px_w: 1080,
            px_h: 720,
            buffer: 8 << 20,
            meta: br#"{"name":"claude"}"#.to_vec(),
            job: r"Local\paneldeck-job-0123".into(),
        };
        for m in [
            Msg::Hello { proto_min: 1, proto_max: 3, version: "3.6.0".into(), token: vec![7; TOKEN_LEN] },
            Msg::Welcome { proto: 1, proto_min: 1, proto_max: 1, host_version: "3.6.0".into(), host_pid: 4242 },
            Msg::Error { req: 9, code: ErrCode::Busy, message: "busy".into() },
            Msg::Error { req: 0, code: ErrCode::Other(999), message: String::new() },
            Msg::Spawn { req: 1, spec: spec.clone() },
            Msg::Spawn { req: 2, spec: SpawnSpec { cwd: None, ..spec } },
            Msg::Spawned { req: 1, id: 5, pid: Some(77) },
            Msg::Spawned { req: 1, id: 5, pid: None },
            Msg::Attach { id: 5, seq: 1 << 40 },
            Msg::Attached { id: 5, from_seq: 10, end_seq: 20, snapshot: true, paused: false },
            Msg::Input { id: 5, data: b"ls\r".to_vec() },
            Msg::Resize { id: 5, cols: 80, rows: 24, px_w: 0, px_h: 0 },
            Msg::Output { id: 5, seq: 123, data: vec![0, 1, 2, 0x1b, b'['] },
            Msg::Exit { id: 5, code: Some(3) },
            Msg::Exit { id: 5, code: None },
            Msg::Kill { id: 5 },
            Msg::Snapshot { id: 5, seq: 99, more: true, data: vec![1; 1000] },
            Msg::Detach,
            Msg::Meta { id: 5, data: b"x".to_vec() },
            Msg::List,
            Msg::SessionList {
                sessions: vec![
                    SessionInfo { id: 1, pid: Some(10), exit: None, start_seq: 0, end_seq: 5, paused: false, snapshot: false, meta: vec![] },
                    SessionInfo { id: 2, pid: None, exit: Some(Some(1)), start_seq: 3, end_seq: 9, paused: true, snapshot: true, meta: b"m".to_vec() },
                    SessionInfo { id: 3, pid: None, exit: Some(None), ..Default::default() },
                ],
            },
            Msg::Shutdown,
            Msg::Replies { id: 5, cache: super::super::answer::ReplyCache { da1: b"\x1b[?62c".to_vec(), da2: vec![], colors: vec![(0, [1, 2, 3]), (258, [4, 5, 6])] } },
        ] {
            roundtrip(m);
        }
    }

    #[test]
    fn version_ranges_pick_the_highest_common_version() {
        assert_eq!(negotiate((1, 1), (1, 1)), Some(1));
        assert_eq!(negotiate((1, 3), (2, 5)), Some(3), "neuer Hub, älterer Host");
        assert_eq!(negotiate((2, 5), (1, 3)), Some(3));
        assert_eq!(negotiate((1, 1), (2, 2)), None, "keine Überschneidung");
        assert_eq!(negotiate((3, 1), (1, 3)), None, "ungültiger Bereich");
        assert_eq!(negotiate((0, 1), (1, 1)), None, "Version 0 gibt es nicht");
        assert!(negotiate((PROTO_MIN, PROTO_MAX), (PROTO_MIN, PROTO_MAX)).is_some());
    }

    #[test]
    fn tokens_compare_exactly() {
        let t = Token::generate().unwrap();
        let u = Token::generate().unwrap();
        assert_ne!(t, u, "zufällig");
        assert!(t.matches(&t.0));
        assert!(!t.matches(&u.0));
        assert!(!t.matches(&t.0[..TOKEN_LEN - 1]), "zu kurz");
        let mut longer = t.0.to_vec();
        longer.push(0);
        assert!(!t.matches(&longer), "zu lang");
        let mut one_off = t.0;
        one_off[TOKEN_LEN - 1] ^= 1;
        assert!(!t.matches(&one_off), "ein Bit anders");
        assert!(!t.matches(&[]));
        assert_eq!(Token::from_hex(&t.to_hex()), Some(t.clone()));
        assert_eq!(Token::from_hex("zz"), None);
        assert_eq!(Token::from_hex(&"g".repeat(64)), None);
        assert_eq!(format!("{t:?}"), "Token(…)", "nie im Klartext");
    }

    #[test]
    fn oversized_frames_are_rejected_before_reading_the_body() {
        // Kopf behauptet 1 GiB, es folgen keine Daten: Ablehnung ohne Anlegen des Puffers.
        let bytes = (1u32 << 30).to_le_bytes();
        let mut r: &[u8] = &bytes;
        assert!(matches!(read_frame(&mut r, MAX_FRAME), Err(ProtoError::TooLarge(n)) if n == 1 << 30));
        // Vor der Anmeldung gilt die kleine Grenze.
        let big = Msg::Input { id: 1, data: vec![0; MAX_HELLO_FRAME] }.encode();
        let mut r: &[u8] = &big;
        assert!(matches!(read_frame(&mut r, MAX_HELLO_FRAME), Err(ProtoError::TooLarge(_))));
        let mut r: &[u8] = &big;
        assert!(read_frame(&mut r, MAX_FRAME).is_ok());
    }

    #[test]
    fn malformed_frames_are_errors() {
        let cases: Vec<(u8, Vec<u8>)> = vec![
            (0xff, vec![]),                                  // unbekannter Typ
            (ty::KILL, vec![1, 2, 3]),                      // zu kurz
            (ty::KILL, vec![0; 9]),                         // ein Byte zu viel
            (ty::HELLO, b"XXXX\x01\x00\x01\x00".to_vec()),  // falsche Kennung
            (ty::ATTACHED, [vec![0; 24], vec![2, 0]].concat()), // bool außerhalb 0/1
            (ty::INPUT, [vec![0; 8], 100u32.to_le_bytes().to_vec(), vec![1, 2]].concat()), // Länge größer als Rest
            (ty::ERROR, [vec![0; 4], vec![1, 0], 2u32.to_le_bytes().to_vec(), vec![0xff, 0xfe]].concat()), // kein UTF-8
            (ty::SESSION_LIST, u32::MAX.to_le_bytes().to_vec()), // Liste zu lang
        ];
        for (t, body) in cases {
            assert!(matches!(Msg::decode(t, &body), Err(ProtoError::Malformed(_))), "Typ {t:#x}, Inhalt {body:?}");
        }
        // Leerer Rahmen (Länge 0) und abgeschnittener Rahmen.
        let mut r: &[u8] = &[0, 0, 0, 0];
        assert!(matches!(read_frame(&mut r, MAX_FRAME), Err(ProtoError::Malformed(_))));
        let f = Msg::Kill { id: 1 }.encode();
        let mut r: &[u8] = &f[..f.len() - 1];
        assert!(matches!(read_frame(&mut r, MAX_FRAME), Err(ProtoError::Io(_))));
        let mut r: &[u8] = &f[..2];
        assert!(matches!(read_frame(&mut r, MAX_FRAME), Err(ProtoError::Io(_))));
        let mut r: &[u8] = &[];
        assert!(matches!(read_frame(&mut r, MAX_FRAME), Err(ProtoError::Closed)));
    }

    #[test]
    fn meta_is_limited() {
        let m = Msg::Meta { id: 1, data: vec![0; MAX_META + 1] }.encode();
        let mut r: &[u8] = &m;
        assert!(matches!(read_msg(&mut r, MAX_FRAME), Err(ProtoError::Malformed(_))));
    }
}
