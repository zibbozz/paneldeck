//! Herkunft von Inhalten aus einem Import (#554, Migration 15): importierte Tickets (Originaldatum, Erledigt-Datum),
//! Kommentare mit Originalautor/-datum und die Herkunft der Zeiteinträge (Nutzer oder Agent).
//!
//! * `tickets.imported_at` – wann ein Agent das Ticket mit einem Originaldatum angelegt hat (`NULL` = nicht importiert);
//!   `tickets.created_at` trägt dann das Originaldatum, der Verlauf behält die echte Zeit und den Agenten.
//! * `tickets.resolved_at` – Erledigt-Datum aus dem Fremdsystem (nur bei importierten Tickets).
//! * `comments.original_author` / `original_date` – Freitext aus dem Fremdsystem (nicht vertrauenswürdig, nur Anzeige).
//! * `time_entries.origin` / `origin_detail` – wer den Eintrag erfasst hat (wie bei Kommentaren); ältere Einträge sind „user“.
//!
//! Nur anhängen: diese Migration nach dem Erscheinen nie ändern.

use super::access::Origin;
use super::history::{self, HistoryField, Source};
use super::ticket_error::TRes;
use chrono::{Datelike, NaiveDateTime};
use rusqlite::{params, Connection, OptionalExtension};

pub const MIGRATION: &str = "
ALTER TABLE tickets ADD COLUMN imported_at TEXT;
ALTER TABLE tickets ADD COLUMN resolved_at TEXT;
ALTER TABLE comments ADD COLUMN original_author TEXT;
ALTER TABLE comments ADD COLUMN original_date TEXT;
ALTER TABLE time_entries ADD COLUMN origin TEXT NOT NULL DEFAULT 'user';
ALTER TABLE time_entries ADD COLUMN origin_detail TEXT;
";

/// Längster Originalautor eines importierten Kommentars in Zeichen.
pub const MAX_AUTHOR_CHARS: usize = 100;

/// Gespeichertes Datumsformat (wie `common::now`).
pub const ISO: &str = "%Y-%m-%dT%H:%M:%S";

/// Ein Datum aus einem Fremdsystem: `JJJJ-MM-TT` (= 00:00) oder `JJJJ-MM-TTTHH:MM[:SS]` (auch mit Leerzeichen statt `T`),
/// frühestens 1970 (wie die Erledigt-Zeitpunkte von Versionen, #554 Teil A).
pub fn parse_past(s: &str) -> Option<NaiveDateTime> {
    let t = s.trim().replacen(' ', "T", 1);
    let d = ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(&t, f).ok())
        .or_else(|| chrono::NaiveDate::parse_from_str(&t, "%Y-%m-%d").ok().and_then(|d| d.and_hms_opt(0, 0, 0)))?;
    (d.year() >= 1970).then_some(d)
}

/// Import-Angaben eines Tickets.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImportInfo {
    /// Wann importiert wurde (echte Zeit).
    pub imported_at: Option<String>,
    /// Erledigt-Datum aus dem Fremdsystem.
    pub resolved_at: Option<String>,
}

impl ImportInfo {
    pub fn imported(&self) -> bool {
        self.imported_at.is_some()
    }
}

pub fn import_info(conn: &Connection, ticket_id: i64) -> TRes<ImportInfo> {
    Ok(conn
        .query_row("SELECT imported_at, resolved_at FROM tickets WHERE id = ?1", [ticket_id], |r| Ok(ImportInfo { imported_at: r.get(0)?, resolved_at: r.get(1)? }))
        .optional()?
        .unwrap_or_default())
}

/// Markiert ein gerade angelegtes Ticket als importiert: Originaldatum in `created_at`, Erledigt-Datum, echte Importzeit;
/// Verlaufseintrag `imported` (alt = Originaldatum, neu = Erledigt-Datum) mit der Quelle des Aufrufs. Prüft nichts.
pub(crate) fn mark_imported(conn: &Connection, ticket_id: i64, created: &NaiveDateTime, resolved: Option<&NaiveDateTime>, source: &Source, batch: i64) -> TRes<()> {
    let created = created.format(ISO).to_string();
    let resolved = resolved.map(|d| d.format(ISO).to_string());
    conn.execute("UPDATE tickets SET created_at = ?1, resolved_at = ?2, imported_at = ?3 WHERE id = ?4", params![created, resolved, super::common::now(), ticket_id])?;
    history::log(conn, ticket_id, source, batch, &HistoryField::Other("imported".into()), Some(&created), resolved.as_deref())
}

/// Herkunft eines Zeiteintrags (`None` = gibt es nicht).
pub fn time_entry_origin(conn: &Connection, id: i64) -> TRes<Option<(Origin, Option<String>)>> {
    Ok(conn.query_row("SELECT origin, origin_detail FROM time_entries WHERE id = ?1", [id], |r| Ok((Origin::parse(&r.get::<_, String>(0)?), r.get(1)?))).optional()?)
}

/// Herkunft eines Zeiteintrags aus der Quelle schreiben (in `time_entries::raw_insert`, auch beim Wiederholen).
pub(crate) fn note_time_origin(conn: &Connection, id: i64, source: &Source) -> rusqlite::Result<()> {
    let o = Origin::of(source);
    if o != Origin::User {
        conn.execute("UPDATE time_entries SET origin = ?1, origin_detail = ?2 WHERE id = ?3", params![o.as_str(), super::access::origin_detail(source), id])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_from_other_systems_parse_in_the_usual_forms() {
        let d = |s: &str| parse_past(s).map(|x| x.format(ISO).to_string());
        assert_eq!(d("2024-03-01").as_deref(), Some("2024-03-01T00:00:00"));
        assert_eq!(d("2024-03-01T09:30").as_deref(), Some("2024-03-01T09:30:00"));
        assert_eq!(d(" 2024-03-01 09:30:15 ").as_deref(), Some("2024-03-01T09:30:15"));
        assert_eq!(d("01.03.2024"), None);
        assert_eq!(d("gestern"), None);
        // frühestens 1970 (Review #554, wie Teil A)
        assert_eq!(d("1970-01-01").as_deref(), Some("1970-01-01T00:00:00"));
        assert_eq!(d("1969-12-31T23:59"), None);
        assert_eq!(d("0001-01-01"), None);
    }

    #[test]
    fn migration_adds_only_columns_and_old_rows_are_user_entries() {
        let c = crate::db::open_memory();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM pragma_table_info('time_entries') WHERE name IN ('origin', 'origin_detail')", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        let n: i64 = c.query_row("SELECT COUNT(*) FROM pragma_table_info('tickets') WHERE name IN ('imported_at', 'resolved_at')", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        let n: i64 = c.query_row("SELECT COUNT(*) FROM pragma_table_info('comments') WHERE name IN ('original_author', 'original_date')", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        assert!(crate::db::migration_index(MIGRATION) > crate::db::migration_index(super::super::access::MIGRATION));
    }
}
