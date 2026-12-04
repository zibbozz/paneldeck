//! Hub-Seite (#475): mit dem Sitzungs-Host verbinden und anmelden. Die Einbindung in die Sitzungen folgt später.

use super::proto::{self, ErrCode, Msg, ProtoError, Token};
use std::io::{Read, Write};

/// Warum keine Verbindung zustande kam.
#[derive(Debug)]
pub enum ConnectError {
    /// Host nicht erreichbar (läuft nicht, falscher Benutzer).
    Io(std::io::Error),
    /// Host hat abgelehnt (Token, Version, schon ein Hub verbunden).
    Refused(ErrCode, String),
    /// Antwort passt nicht zum Protokoll.
    Protocol(String),
}

/// Angemeldete Verbindung zum Host.
pub struct Client {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    /// Ausgehandelte Protokollversion.
    pub proto: u16,
    pub host_version: String,
    pub host_pid: u32,
}

impl Client {
    /// Verbinden und mit `token` anmelden; `range` = eigener Versionsbereich (sonst [`proto::PROTO_MIN`]..=[`proto::PROTO_MAX`]).
    pub fn connect(endpoint: &str, token: &Token, range: Option<(u16, u16)>, timeout: std::time::Duration) -> Result<Client, ConnectError> {
        let (mut reader, mut writer) = super::transport::connect(endpoint, timeout).map_err(ConnectError::Io)?;
        let (lo, hi) = range.unwrap_or((proto::PROTO_MIN, proto::PROTO_MAX));
        Msg::Hello { proto_min: lo, proto_max: hi, version: env!("CARGO_PKG_VERSION").into(), token: token.0.to_vec() }
            .write_to(&mut *writer)
            .map_err(ConnectError::Io)?;
        match proto::read_msg(&mut *reader, proto::MAX_FRAME) {
            Ok(Msg::Welcome { proto, host_version, host_pid, .. }) if (lo..=hi).contains(&proto) => Ok(Client { reader, writer, proto, host_version, host_pid }),
            Ok(Msg::Welcome { proto, .. }) => Err(ConnectError::Protocol(format!("host chose protocol {proto} outside {lo}..={hi}"))),
            Ok(Msg::Error { code, message, .. }) => Err(ConnectError::Refused(code, message)),
            Ok(m) => Err(ConnectError::Protocol(format!("unexpected answer {m:?}"))),
            Err(ProtoError::Closed) => Err(ConnectError::Protocol("closed".into())),
            Err(e) => Err(ConnectError::Protocol(e.to_string())),
        }
    }

    pub fn send(&mut self, m: &Msg) -> std::io::Result<()> {
        m.write_to(&mut *self.writer)
    }

    pub fn recv(&mut self) -> Result<Msg, ProtoError> {
        proto::read_msg(&mut *self.reader, proto::MAX_FRAME)
    }
}
