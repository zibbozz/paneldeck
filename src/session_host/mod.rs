//! Sitzungs-Host (#475): ein eigener Prozess (`paneldeck session-host`, intern, nicht in der Hilfe), dem die Terminals
//! gehören, damit sie ein Update oder einen Neustart des Hubs überleben. Nur in Gebrauch, wenn der Schalter
//! `keep_sessions_on_restart` an ist (Entscheidung 3: aus = alles wie bisher, die PTYs liegen im Hub).
//!
//! * `proto`: binäre, versionierte Rahmen und Token.
//! * `ring`: Ausgabepuffer je Sitzung mit Gegendruck (Entscheidungen 4 und 5).
//! * `transport`: Named Pipe (Windows) bzw. Unix-Socket, nur für den eigenen Benutzer (Entscheidung 19).
//! * `server`: der Host selbst.
//! * `client`: Verbinden und Anmelden (Hub-Seite).
//!
//! Ein Host je Datenordner (Entscheidung 1): Sperre `host.lock`, Adresse und Token in `host.json` (nicht öffentlich).

// Die Anbindung an den Hub folgt in den nächsten Teilschritten (#475); bis dahin nutzen nur Host und Tests alles.
#![allow(dead_code)]

pub mod answer;
pub mod client;
pub mod link;
pub mod proto;
pub mod ring;
pub mod server;
pub mod transport;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Unterbefehl für den Host-Prozess.
pub const SUBCOMMAND: &str = "session-host";
/// Datei mit Adresse und Token im Datenordner.
pub const INFO_FILE: &str = "host.json";
/// Sperre: ein Host je Datenordner.
pub const LOCK_FILE: &str = "host.lock";
/// Ohne Hub und ohne laufende Sitzung beendet sich der Host nach dieser Zeit.
pub const IDLE_EXIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Inhalt von `host.json` (nicht öffentlich, darf sich ändern).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostInfo {
    /// Format dieser Datei.
    pub format: u32,
    pub pid: u32,
    pub proto_min: u16,
    pub proto_max: u16,
    /// Programmversion des Hosts.
    pub version: String,
    /// Pipe-Name bzw. Socket-Pfad.
    pub endpoint: String,
    /// Token (hex).
    pub token: String,
}

impl HostInfo {
    pub fn read(dir: &Path) -> Option<HostInfo> {
        let s = std::fs::read_to_string(dir.join(INFO_FILE)).ok()?;
        serde_json::from_str(crate::state::strip_bom(&s)).ok()
    }

    pub fn token(&self) -> Option<proto::Token> {
        proto::Token::from_hex(&self.token)
    }
}

/// Kommandozeile des Hosts: `session-host --data-dir <ordner>`.
fn parse_args(args: &[String]) -> Option<std::path::PathBuf> {
    match args {
        [flag, dir] if flag == "--data-dir" && !dir.is_empty() => Some(std::path::PathBuf::from(dir)),
        _ => None,
    }
}

/// Einstieg des Host-Prozesses (`args` = Argumente nach dem Unterbefehl). Exit-Codes: 0 beendet, 1 Fehler,
/// 2 ungültige Kommandozeile, 3 es läuft schon ein Host für diesen Datenordner.
pub fn main_entry(args: &[String]) -> i32 {
    let Some(dir) = parse_args(args) else { return 2 };
    if std::fs::create_dir_all(&dir).is_err() {
        return 1;
    }
    let Ok(lock_file) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(LOCK_FILE)) else { return 1 };
    match lock_file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return 3,
        Err(_) => return 1,
    }
    let Ok(token) = proto::Token::generate() else { return 1 };
    let Ok(endpoint) = transport::new_endpoint() else { return 1 };
    let Ok(listener) = transport::Listener::bind(&endpoint) else { return 1 };
    let info = HostInfo {
        format: 1,
        pid: std::process::id(),
        proto_min: proto::PROTO_MIN,
        proto_max: proto::PROTO_MAX,
        version: env!("CARGO_PKG_VERSION").into(),
        endpoint,
        token: token.to_hex(),
    };
    let Ok(json) = serde_json::to_vec_pretty(&info) else { return 1 };
    if crate::state::write_atomic(&dir.join(INFO_FILE), &json).is_err() {
        return 1;
    }
    let host = server::Host::new(server::Config { token, version: info.version.clone(), default_buffer: server::DEFAULT_BUFFER, idle_exit: IDLE_EXIT });
    let h = host.clone();
    let listener = std::sync::Arc::new(listener);
    let l = listener.clone();
    std::thread::spawn(move || h.serve(move || l.accept()));
    host.wait_done();
    // Nur die eigene Datei entfernen (ein neuerer Host könnte sie schon ersetzt haben).
    if HostInfo::read(&dir).is_some_and(|i| i.pid == info.pid && i.token == info.token) {
        let _ = std::fs::remove_file(dir.join(INFO_FILE));
    }
    drop(lock_file);
    // Unix: Socket-Datei entfernen (Drop des Listeners); der Annahme-Thread hält eine zweite Referenz.
    #[cfg(unix)]
    let _ = std::fs::remove_file(&info.endpoint);
    0
}
