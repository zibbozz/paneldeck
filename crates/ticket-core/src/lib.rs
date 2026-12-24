//! Gemeinsamer Planungskern (#199) für Paneldeck und den Ticket-Server: Tickets, Projekte, Workflows, Abfragesprache,
//! Sicherungsformat und die Ausführung der Agenten-Werkzeuge – ohne egui und ohne App-Zustand.
//!
//! Es sind **dieselben Dateien** wie im Programm (`#[path]`), nichts ist kopiert. Paneldeck bindet sie weiter direkt ein
//! (`crate::planning` …); hier stehen nur die schmalen Schnittstellen zu den Teilen der App, die auf einem Server fehlen
//! (Einstellungen, Oberfläche, MCP-Brücke). Kleine Bausteine aus großen App-Dateien übernimmt `build.rs` unverändert.

#![allow(dead_code)]

#[path = "../../../src/access.rs"]
pub mod access;
#[path = "../../../src/backup.rs"]
pub mod backup;
#[path = "../../../src/calc/mod.rs"]
pub mod calc;
#[path = "../../../src/commands/mod.rs"]
pub mod commands;
#[path = "../../../src/db.rs"]
pub mod db;
#[path = "../../../src/due.rs"]
pub mod due;
#[path = "../../../src/palette.rs"]
pub mod palette;
#[path = "../../../src/planning/mod.rs"]
pub mod planning;
#[path = "../../../src/query/mod.rs"]
pub mod query;
#[path = "../../../src/tasks.rs"]
pub mod tasks;
#[path = "../../../src/undo.rs"]
pub mod undo;

/// Sprache der Texte. In Paneldeck gilt sie für das ganze Programm, auf dem Server je Anfrage: Jeder Client nennt seine
/// Sprache, daher liegt sie hier im Thread, der die Anfrage bearbeitet.
pub mod state {
    use serde::{Deserialize, Serialize};
    include!(concat!(env!("OUT_DIR"), "/state_items.rs"));

    thread_local! {
        static LANG: std::cell::Cell<Lang> = const { std::cell::Cell::new(Lang::En) };
    }

    pub fn set_lang(l: Lang) {
        LANG.with(|c| c.set(l));
    }

    pub fn lang() -> Lang {
        LANG.with(|c| c.get())
    }

    pub fn t(de: &'static str, en: &'static str) -> &'static str {
        lang().t(de, en)
    }
}

/// Stufen und Fehler der Agenten-Schnittstelle (ohne Protokoll und Brücke).
pub mod mcp {
    use serde::{Deserialize, Serialize};
    use serde_json::Value;
    include!(concat!(env!("OUT_DIR"), "/mcp_items.rs"));

    #[path = "../../../../src/mcp_errors.rs"]
    pub mod errors;
}

pub mod hooks {
    include!(concat!(env!("OUT_DIR"), "/hooks_items.rs"));
}

/// Vom Reiter „Zeit“ und vom Kalender braucht der Kern nur die Tabellen (damit das Schema überall dasselbe ist).
pub mod time {
    pub mod store {
        include!(concat!(env!("OUT_DIR"), "/time_migrations.rs"));
    }
}

pub mod calendar {
    pub mod store {
        include!(concat!(env!("OUT_DIR"), "/calendar_migrations.rs"));
    }
    /// Kalender-Werkzeuge gibt es auf dem Server nicht.
    pub mod agent {
        pub const TOOLS: &[&str] = &[];
    }
}

pub mod knowledge {
    /// Wissensbasen gibt es auf dem Server nicht.
    pub mod agent {
        pub const TOOLS: &[&str] = &[];
    }
}
