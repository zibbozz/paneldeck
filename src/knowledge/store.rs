//! Eine Wissensdatenbank als SQLite-Datei (`knowledge/<id>.db`, **internes** Format). Volltext über FTS5 (externer
//! Inhalt aus `chunks`, Trigger halten ihn gleich), Vektoren als BLOB (f32, Little Endian, normiert), Warteschlange der
//! langsamen Schritte (`jobs`), Bilder bis zu ihrer Beschreibung (`images`).

use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::time::Duration;

pub const SCHEMA: u32 = 1;

const DDL: &str = r#"
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS docs(
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    kind TEXT NOT NULL,
    path TEXT NOT NULL,
    size INTEGER NOT NULL DEFAULT 0,
    mtime INTEGER NOT NULL DEFAULT 0,
    private INTEGER NOT NULL DEFAULT 0,
    added INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'importing',
    error TEXT,
    lang TEXT,
    pages INTEGER,
    images_skipped INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS chunks(
    id INTEGER PRIMARY KEY,
    doc INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    chapter TEXT NOT NULL DEFAULT '',
    page INTEGER,
    page_end INTEGER,
    kind TEXT NOT NULL DEFAULT 'text',
    text TEXT NOT NULL,
    extra TEXT NOT NULL DEFAULT '',
    tokens INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS chunks_doc ON chunks(doc, seq);
CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(text, chapter, extra, content='chunks', content_rowid='id', tokenize='unicode61 remove_diacritics 2');
CREATE TRIGGER IF NOT EXISTS chunks_ai AFTER INSERT ON chunks BEGIN
    INSERT INTO chunks_fts(rowid, text, chapter, extra) VALUES (new.id, new.text, new.chapter, new.extra);
END;
CREATE TRIGGER IF NOT EXISTS chunks_ad AFTER DELETE ON chunks BEGIN
    INSERT INTO chunks_fts(chunks_fts, rowid, text, chapter, extra) VALUES ('delete', old.id, old.text, old.chapter, old.extra);
END;
CREATE TRIGGER IF NOT EXISTS chunks_au AFTER UPDATE ON chunks BEGIN
    INSERT INTO chunks_fts(chunks_fts, rowid, text, chapter, extra) VALUES ('delete', old.id, old.text, old.chapter, old.extra);
    INSERT INTO chunks_fts(rowid, text, chapter, extra) VALUES (new.id, new.text, new.chapter, new.extra);
END;
CREATE TABLE IF NOT EXISTS vectors(chunk INTEGER PRIMARY KEY, dims INTEGER NOT NULL, v BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS summaries(doc INTEGER NOT NULL, chapter TEXT NOT NULL, text TEXT NOT NULL, PRIMARY KEY(doc, chapter));
CREATE TABLE IF NOT EXISTS images(
    id INTEGER PRIMARY KEY,
    doc INTEGER NOT NULL,
    chapter TEXT NOT NULL DEFAULT '',
    page INTEGER,
    mime TEXT NOT NULL,
    data BLOB,
    whole_page INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS jobs(
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    doc INTEGER NOT NULL,
    target INTEGER,
    chapter TEXT,
    tries INTEGER NOT NULL DEFAULT 0,
    error TEXT
);
CREATE INDEX IF NOT EXISTS jobs_kind ON jobs(kind, id);
"#;

/// Öffnet (und legt bei Bedarf an) die Datenbank. Rollback-Journal statt WAL: die Komplett-Sicherung kopiert eine
/// einzelne Datei.
pub fn open(path: &Path) -> Result<Connection, String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    conn.busy_timeout(Duration::from_secs(10)).map_err(|e| e.to_string())?;
    init(&conn)?;
    Ok(conn)
}

/// Nur lesen (Suche aus MCP und Chats); fehlt die Datei, ein Fehler – nie eine leere Datei anlegen.
pub fn open_read(path: &Path) -> Result<Connection, String> {
    use rusqlite::OpenFlags;
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| e.to_string())?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(|e| e.to_string())?;
    Ok(conn)
}

pub fn init(conn: &Connection) -> Result<(), String> {
    conn.execute_batch("PRAGMA foreign_keys = OFF;").map_err(|e| e.to_string())?;
    conn.execute_batch(DDL).map_err(|e| e.to_string())?;
    conn.execute("INSERT OR IGNORE INTO meta(key, value) VALUES ('schema', ?1)", [SCHEMA.to_string()]).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn meta_get(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional().ok().flatten()
}

pub fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute("INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", [key, value]).map(|_| ()).map_err(|e| e.to_string())
}

/// Kennzeichen des Einbettungsmodells, mit dem die Vektoren entstanden sind (leer = keine).
pub const META_EMBED: &str = "embed_sig";

// ---------------------------------------------------------------------------------------------------------------------
// Dokumente

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Doc {
    pub id: i64,
    pub title: String,
    pub kind: String,
    pub path: String,
    pub size: i64,
    pub mtime: i64,
    pub private: bool,
    pub added: i64,
    /// `importing`, `ready`, `failed`.
    pub status: String,
    pub error: Option<String>,
    pub lang: Option<String>,
    pub pages: Option<i64>,
    pub images_skipped: i64,
    pub chunks: i64,
}

const DOC_COLS: &str = "d.id, d.title, d.kind, d.path, d.size, d.mtime, d.private, d.added, d.status, d.error, d.lang, d.pages, d.images_skipped, (SELECT COUNT(*) FROM chunks c WHERE c.doc = d.id)";

fn doc_row(r: &rusqlite::Row) -> rusqlite::Result<Doc> {
    Ok(Doc {
        id: r.get(0)?,
        title: r.get(1)?,
        kind: r.get(2)?,
        path: r.get(3)?,
        size: r.get(4)?,
        mtime: r.get(5)?,
        private: r.get::<_, i64>(6)? != 0,
        added: r.get(7)?,
        status: r.get(8)?,
        error: r.get(9)?,
        lang: r.get(10)?,
        pages: r.get(11)?,
        images_skipped: r.get(12)?,
        chunks: r.get(13)?,
    })
}

pub fn docs(conn: &Connection) -> Result<Vec<Doc>, String> {
    let mut st = conn.prepare(&format!("SELECT {DOC_COLS} FROM docs d ORDER BY d.title COLLATE NOCASE, d.id")).map_err(|e| e.to_string())?;
    let v = st.query_map([], doc_row).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    Ok(v)
}

pub fn doc(conn: &Connection, id: i64) -> Option<Doc> {
    conn.query_row(&format!("SELECT {DOC_COLS} FROM docs d WHERE d.id = ?1"), [id], doc_row).optional().ok().flatten()
}

pub fn add_doc(conn: &Connection, title: &str, kind: &str, path: &str, size: i64, mtime: i64) -> Result<i64, String> {
    conn.execute("INSERT INTO docs(title, kind, path, size, mtime, added, status) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'importing')", params![title, kind, path, size, mtime, super::now_secs() as i64]).map_err(|e| e.to_string())?;
    Ok(conn.last_insert_rowid())
}

pub fn set_doc_status(conn: &Connection, id: i64, status: &str, error: Option<&str>) -> Result<(), String> {
    conn.execute("UPDATE docs SET status = ?2, error = ?3 WHERE id = ?1", params![id, status, error]).map(|_| ()).map_err(|e| e.to_string())
}

pub fn set_doc_info(conn: &Connection, id: i64, title: Option<&str>, lang: Option<&str>, pages: Option<i64>) -> Result<(), String> {
    if let Some(t) = title.filter(|t| !t.trim().is_empty()) {
        conn.execute("UPDATE docs SET title = ?2 WHERE id = ?1", params![id, t]).map_err(|e| e.to_string())?;
    }
    conn.execute("UPDATE docs SET lang = COALESCE(?2, lang), pages = COALESCE(?3, pages) WHERE id = ?1", params![id, lang, pages]).map(|_| ()).map_err(|e| e.to_string())
}

pub fn set_doc_private(conn: &Connection, id: i64, private: bool) -> Result<(), String> {
    conn.execute("UPDATE docs SET private = ?2 WHERE id = ?1", params![id, private as i64]).map(|_| ()).map_err(|e| e.to_string())
}

pub fn add_skipped_images(conn: &Connection, id: i64, n: i64) -> Result<(), String> {
    conn.execute("UPDATE docs SET images_skipped = images_skipped + ?2 WHERE id = ?1", params![id, n]).map(|_| ()).map_err(|e| e.to_string())
}

/// Dokument samt Abschnitten, Vektoren, Zusammenfassungen, Bildern und offenen Schritten entfernen.
pub fn remove_doc(conn: &Connection, id: i64) -> Result<(), String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM vectors WHERE chunk IN (SELECT id FROM chunks WHERE doc = ?1)", [id]).map_err(|e| e.to_string())?;
    for sql in ["DELETE FROM chunks WHERE doc = ?1", "DELETE FROM summaries WHERE doc = ?1", "DELETE FROM images WHERE doc = ?1", "DELETE FROM jobs WHERE doc = ?1", "DELETE FROM docs WHERE id = ?1"] {
        tx.execute(sql, [id]).map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Ist dieselbe Datei (Pfad, Größe, Änderungszeit) schon da?
pub fn find_doc_by_path(conn: &Connection, path: &str) -> Option<(i64, i64, i64)> {
    conn.query_row("SELECT id, size, mtime FROM docs WHERE path = ?1", [path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().ok().flatten()
}

// ---------------------------------------------------------------------------------------------------------------------
// Abschnitte

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Chunk {
    pub id: i64,
    pub doc: i64,
    pub seq: i64,
    pub chapter: String,
    pub page: Option<i64>,
    pub page_end: Option<i64>,
    /// `text`, `figure` (Beschreibung eines Bildes), `page_image` (Seite ohne Textebene, vom Bildverständnis gelesen).
    pub kind: String,
    pub text: String,
    pub extra: String,
    pub tokens: i64,
}

const CHUNK_COLS: &str = "id, doc, seq, chapter, page, page_end, kind, text, extra, tokens";

fn chunk_row(r: &rusqlite::Row) -> rusqlite::Result<Chunk> {
    Ok(Chunk { id: r.get(0)?, doc: r.get(1)?, seq: r.get(2)?, chapter: r.get(3)?, page: r.get(4)?, page_end: r.get(5)?, kind: r.get(6)?, text: r.get(7)?, extra: r.get(8)?, tokens: r.get(9)? })
}

pub fn insert_chunk(conn: &Connection, c: &Chunk) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO chunks(doc, seq, chapter, page, page_end, kind, text, extra, tokens) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![c.doc, c.seq, c.chapter, c.page, c.page_end, c.kind, c.text, c.extra, c.tokens],
    )
    .map_err(|e| e.to_string())?;
    Ok(conn.last_insert_rowid())
}

pub fn chunk(conn: &Connection, id: i64) -> Option<Chunk> {
    conn.query_row(&format!("SELECT {CHUNK_COLS} FROM chunks WHERE id = ?1"), [id], chunk_row).optional().ok().flatten()
}

/// Nachbarn im selben Dokument: bis zu `n` davor und danach (in Reihenfolge).
pub fn neighbours(conn: &Connection, c: &Chunk, n: usize) -> (Vec<Chunk>, Vec<Chunk>) {
    let q = |sql: &str| -> Vec<Chunk> {
        conn.prepare(&format!("SELECT {CHUNK_COLS} FROM chunks WHERE {sql}"))
            .and_then(|mut st| st.query_map(params![c.doc, c.seq, n as i64], chunk_row).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default()
    };
    let mut before = q("doc = ?1 AND seq < ?2 ORDER BY seq DESC LIMIT ?3");
    before.reverse();
    let after = q("doc = ?1 AND seq > ?2 ORDER BY seq ASC LIMIT ?3");
    (before, after)
}

pub fn chunks_of(conn: &Connection, doc: i64) -> Vec<Chunk> {
    conn.prepare(&format!("SELECT {CHUNK_COLS} FROM chunks WHERE doc = ?1 ORDER BY seq"))
        .and_then(|mut st| st.query_map([doc], chunk_row).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
}

pub fn next_seq(conn: &Connection, doc: i64) -> i64 {
    conn.query_row("SELECT COALESCE(MAX(seq), -1) + 1 FROM chunks WHERE doc = ?1", [doc], |r| r.get(0)).unwrap_or(0)
}

pub fn set_chunk_extra(conn: &Connection, id: i64, extra: &str) -> Result<(), String> {
    conn.execute("UPDATE chunks SET extra = ?2 WHERE id = ?1", params![id, extra]).map(|_| ()).map_err(|e| e.to_string())
}

pub fn count_chunks(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0)).unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------------------------------
// Vektoren

pub fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub fn from_blob(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// Auf Länge 1 bringen (Kosinus = Skalarprodukt).
pub fn normalize(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 && n.is_finite() {
        for x in v.iter_mut() {
            *x /= n;
        }
    }
}

pub fn set_vector(conn: &Connection, chunk: i64, v: &[f32]) -> Result<(), String> {
    let mut v = v.to_vec();
    normalize(&mut v);
    conn.execute("INSERT INTO vectors(chunk, dims, v) VALUES (?1, ?2, ?3) ON CONFLICT(chunk) DO UPDATE SET dims = excluded.dims, v = excluded.v", params![chunk, v.len() as i64, to_blob(&v)]).map(|_| ()).map_err(|e| e.to_string())
}

pub fn count_vectors(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM vectors", [], |r| r.get(0)).unwrap_or(0)
}

/// Abschnitte, ohne die privater Dokumente (außer `include_private`) – für Agenten (#527, kein Orakel über private).
pub fn count_chunks_visible(conn: &Connection, include_private: bool) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM chunks c JOIN docs d ON d.id = c.doc WHERE ?1 OR d.private = 0", [include_private], |r| r.get(0)).unwrap_or(0)
}

/// Vektoren, ohne die privater Dokumente (außer `include_private`) – für Agenten (#527).
pub fn count_vectors_visible(conn: &Connection, include_private: bool) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM vectors v JOIN chunks c ON c.id = v.chunk JOIN docs d ON d.id = c.doc WHERE ?1 OR d.private = 0",
        [include_private],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

pub fn clear_vectors(conn: &Connection) -> Result<(), String> {
    conn.execute("DELETE FROM vectors", []).map(|_| ()).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------------------------------------------------
// Zusammenfassungen

pub fn set_summary(conn: &Connection, doc: i64, chapter: &str, text: &str) -> Result<(), String> {
    conn.execute("INSERT INTO summaries(doc, chapter, text) VALUES (?1, ?2, ?3) ON CONFLICT(doc, chapter) DO UPDATE SET text = excluded.text", params![doc, chapter, text]).map(|_| ()).map_err(|e| e.to_string())
}

pub fn summary(conn: &Connection, doc: i64, chapter: &str) -> Option<String> {
    conn.query_row("SELECT text FROM summaries WHERE doc = ?1 AND chapter = ?2", params![doc, chapter], |r| r.get(0)).optional().ok().flatten()
}

/// Kapitel eines Dokuments in Reihenfolge (für die Zusammenfassungen).
pub fn chapters(conn: &Connection, doc: i64) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    chunks_of(conn, doc).into_iter().filter(|c| c.kind == "text").map(|c| c.chapter).filter(|c| seen.insert(c.clone())).collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// Bilder (bis zur Beschreibung)

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Image {
    pub id: i64,
    pub doc: i64,
    pub chapter: String,
    pub page: Option<i64>,
    pub mime: String,
    pub data: Vec<u8>,
    pub whole_page: bool,
}

pub fn add_image(conn: &Connection, img: &Image) -> Result<i64, String> {
    conn.execute("INSERT INTO images(doc, chapter, page, mime, data, whole_page) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![img.doc, img.chapter, img.page, img.mime, img.data, img.whole_page as i64]).map_err(|e| e.to_string())?;
    Ok(conn.last_insert_rowid())
}

pub fn image(conn: &Connection, id: i64) -> Option<Image> {
    conn.query_row("SELECT id, doc, chapter, page, mime, data, whole_page FROM images WHERE id = ?1", [id], |r| {
        Ok(Image { id: r.get(0)?, doc: r.get(1)?, chapter: r.get(2)?, page: r.get(3)?, mime: r.get(4)?, data: r.get::<_, Option<Vec<u8>>>(5)?.unwrap_or_default(), whole_page: r.get::<_, i64>(6)? != 0 })
    })
    .optional()
    .ok()
    .flatten()
}

pub fn remove_image(conn: &Connection, id: i64) -> Result<(), String> {
    conn.execute("DELETE FROM images WHERE id = ?1", [id]).map(|_| ()).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------------------------------------------------
// Warteschlange

/// Art eines langsamen Schritts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    /// Vektor eines Abschnitts (`target` = Abschnitt).
    Embed,
    /// Stichwörter und Fragen eines Abschnitts (`target` = Abschnitt).
    Extras,
    /// Zusammenfassung eines Kapitels (`chapter`).
    Summary,
    /// Bild beschreiben bzw. Seite lesen (`target` = Bild).
    Vision,
}

impl JobKind {
    pub const ALL: [JobKind; 4] = [JobKind::Vision, JobKind::Embed, JobKind::Extras, JobKind::Summary];

    pub fn as_str(self) -> &'static str {
        match self {
            JobKind::Embed => "embed",
            JobKind::Extras => "extras",
            JobKind::Summary => "summary",
            JobKind::Vision => "vision",
        }
    }

    pub fn parse(s: &str) -> Option<JobKind> {
        JobKind::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: i64,
    pub kind: JobKind,
    pub doc: i64,
    pub target: Option<i64>,
    pub chapter: Option<String>,
    pub tries: i64,
    pub error: Option<String>,
}

pub fn add_job(conn: &Connection, kind: JobKind, doc: i64, target: Option<i64>, chapter: Option<&str>) -> Result<(), String> {
    conn.execute("INSERT INTO jobs(kind, doc, target, chapter) VALUES (?1, ?2, ?3, ?4)", params![kind.as_str(), doc, target, chapter]).map(|_| ()).map_err(|e| e.to_string())
}

/// Nächster Schritt: Bilder zuerst (sie ergeben Abschnitte), dann Vektoren, dann Extras. Fehlgeschlagene (`tries` ≥ 3)
/// bleiben liegen und werden übersprungen.
pub fn next_job(conn: &Connection, allowed: &[JobKind]) -> Option<Job> {
    for k in JobKind::ALL {
        if !allowed.contains(&k) {
            continue;
        }
        let j = conn
            .query_row("SELECT id, kind, doc, target, chapter, tries, error FROM jobs WHERE kind = ?1 AND tries < 3 ORDER BY id LIMIT 1", [k.as_str()], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<i64>>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, i64>(5)?, r.get::<_, Option<String>>(6)?))
            })
            .optional()
            .ok()
            .flatten();
        if let Some((id, kind, doc, target, chapter, tries, error)) = j {
            return Some(Job { id, kind: JobKind::parse(&kind).unwrap_or(k), doc, target, chapter, tries, error });
        }
    }
    None
}

pub fn finish_job(conn: &Connection, id: i64) -> Result<(), String> {
    conn.execute("DELETE FROM jobs WHERE id = ?1", [id]).map(|_| ()).map_err(|e| e.to_string())
}

pub fn fail_job(conn: &Connection, id: i64, error: &str) -> Result<(), String> {
    conn.execute("UPDATE jobs SET tries = tries + 1, error = ?2 WHERE id = ?1", params![id, error]).map(|_| ()).map_err(|e| e.to_string())
}

/// Offene Schritte je Art (ohne endgültig gescheiterte) und Zahl der gescheiterten.
pub fn job_counts(conn: &Connection) -> (Vec<(JobKind, i64)>, i64) {
    let open = JobKind::ALL.iter().map(|k| (*k, conn.query_row("SELECT COUNT(*) FROM jobs WHERE kind = ?1 AND tries < 3", [k.as_str()], |r| r.get(0)).unwrap_or(0))).collect();
    let failed = conn.query_row("SELECT COUNT(*) FROM jobs WHERE tries >= 3", [], |r| r.get(0)).unwrap_or(0);
    (open, failed)
}

/// Offene und gescheiterte Schritte, ohne die privater Dokumente (außer `include_private`) – für Agenten (#527, kein
/// Zähl-Orakel über private Dokumente). Jeder Schritt hängt an einem Dokument (`jobs.doc`).
pub fn job_counts_visible(conn: &Connection, include_private: bool) -> (i64, i64) {
    let count = |cond: &str| {
        conn.query_row(&format!("SELECT COUNT(*) FROM jobs j JOIN docs d ON d.id = j.doc WHERE (?1 OR d.private = 0) AND {cond}"), [include_private], |r| r.get(0)).unwrap_or(0)
    };
    (count("j.tries < 3"), count("j.tries >= 3"))
}

pub fn clear_jobs(conn: &Connection, kind: Option<JobKind>) -> Result<(), String> {
    match kind {
        Some(k) => conn.execute("DELETE FROM jobs WHERE kind = ?1", [k.as_str()]),
        None => conn.execute("DELETE FROM jobs", []),
    }
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Gescheiterte Schritte noch einmal versuchen.
pub fn retry_failed(conn: &Connection) -> Result<(), String> {
    conn.execute("UPDATE jobs SET tries = 0, error = NULL WHERE tries >= 3", []).map(|_| ()).map_err(|e| e.to_string())
}

/// Alle Abschnitte zum Einbetten vormerken (nach einem Modellwechsel; alte Vektoren werden vorher gelöscht).
pub fn queue_all_embeddings(conn: &Connection) -> Result<i64, String> {
    clear_jobs(conn, Some(JobKind::Embed))?;
    let n = conn.execute("INSERT INTO jobs(kind, doc, target) SELECT 'embed', doc, id FROM chunks ORDER BY doc, seq", []).map_err(|e| e.to_string())?;
    Ok(n as i64)
}

/// Größe der Datei in Bytes (0, wenn sie fehlt).
pub fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}
