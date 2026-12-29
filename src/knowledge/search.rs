//! Suche (Entscheidung 3): Volltext über FTS5 immer, Vektoren zusätzlich, wenn die Datenbank mit dem eingestellten
//! Einbettungsmodell eingebettet ist; beide Listen werden mit Reciprocal Rank Fusion zusammengeführt.

use super::store::{self, Chunk};
use rusqlite::{params, Connection};

/// Suchart (öffentlich als MCP-Parameter `mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Hybrid,
    Fulltext,
    Vector,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "hybrid" => Some(Mode::Hybrid),
            "fulltext" | "full_text" | "fts" => Some(Mode::Fulltext),
            "vector" | "semantic" => Some(Mode::Vector),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Hybrid => "hybrid",
            Mode::Fulltext => "fulltext",
            Mode::Vector => "vector",
        }
    }
}

/// Was die Suche sehen darf.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Private Dokumente einschließen (nur im eigenen Chat, nie über MCP).
    pub include_private: bool,
    /// Nur dieses Dokument.
    pub doc: Option<i64>,
}

/// Höchstens so viele Wörter gehen in die Volltext-Abfrage.
const MAX_TERMS: usize = 32;

/// FTS5-Abfrage aus freiem Text: Wörter (Buchstaben/Ziffern) in Anführungszeichen, mit OR verbunden – nie die
/// Abfragesprache des Nutzers (keine Spalten, Operatoren oder Präfixe). `None` = kein verwertbares Wort.
pub fn fts_query(q: &str) -> Option<String> {
    let mut seen = std::collections::HashSet::new();
    let terms: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2 || w.chars().any(|c| c.is_numeric()))
        .map(str::to_lowercase)
        .filter(|w| seen.insert(w.clone()))
        .take(MAX_TERMS)
        .map(|w| format!("\"{w}\""))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" OR "))
}

/// Volltext: (Abschnitt, bm25-Wert; kleiner = besser) in Rangfolge.
pub fn fulltext(conn: &Connection, q: &str, limit: usize, f: Filter) -> Vec<(i64, f64)> {
    let Some(m) = fts_query(q) else { return Vec::new() };
    let sql = "SELECT c.id, bm25(chunks_fts, 1.0, 0.4, 0.6) AS r FROM chunks_fts JOIN chunks c ON c.id = chunks_fts.rowid JOIN docs d ON d.id = c.doc \
               WHERE chunks_fts MATCH ?1 AND (?2 OR d.private = 0) AND (?3 IS NULL OR c.doc = ?3) ORDER BY r LIMIT ?4";
    conn.prepare(sql).and_then(|mut st| st.query_map(params![m, f.include_private, f.doc, limit as i64], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect())).unwrap_or_default()
}

/// Vektoren: (Abschnitt, Kosinus) in Rangfolge. Durchsucht alle Vektoren (Bücher haben wenige Tausend Abschnitte).
pub fn vector(conn: &Connection, qv: &[f32], limit: usize, f: Filter) -> Vec<(i64, f32)> {
    let mut q = qv.to_vec();
    store::normalize(&mut q);
    let sql = "SELECT v.chunk, v.v FROM vectors v JOIN chunks c ON c.id = v.chunk JOIN docs d ON d.id = c.doc WHERE (?1 OR d.private = 0) AND (?2 IS NULL OR c.doc = ?2) AND v.dims = ?3";
    let mut best: Vec<(i64, f32)> = Vec::new();
    let Ok(mut st) = conn.prepare(sql) else { return best };
    let Ok(rows) = st.query_map(params![f.include_private, f.doc, q.len() as i64], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))) else { return best };
    for (id, blob) in rows.filter_map(Result::ok) {
        if blob.len() != q.len() * 4 {
            continue;
        }
        let s: f32 = blob.chunks_exact(4).zip(&q).map(|(b, x)| f32::from_le_bytes([b[0], b[1], b[2], b[3]]) * x).sum();
        if !s.is_finite() {
            continue;
        }
        best.push((id, s));
        if best.len() > limit * 4 + 64 {
            best.sort_by(|a, b| b.1.total_cmp(&a.1));
            best.truncate(limit);
        }
    }
    best.sort_by(|a, b| b.1.total_cmp(&a.1));
    best.truncate(limit);
    best
}

/// Reciprocal Rank Fusion: Summe von 1/(k + Rang) über die Listen.
pub fn rrf(lists: &[Vec<i64>], k: f32) -> Vec<(i64, f32)> {
    let mut score: std::collections::HashMap<i64, f32> = std::collections::HashMap::new();
    let mut order: Vec<i64> = Vec::new();
    for l in lists {
        for (rank, id) in l.iter().enumerate() {
            let e = score.entry(*id).or_insert_with(|| {
                order.push(*id);
                0.0
            });
            *e += 1.0 / (k + rank as f32 + 1.0);
        }
    }
    let mut v: Vec<(i64, f32)> = order.into_iter().map(|id| (id, score[&id])).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v
}

/// Ein Treffer.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub chunk: Chunk,
    pub doc_title: String,
    /// Zusammengeführter Wert (höher = besser; bei nur einer Liste deren Wert).
    pub score: f32,
}

/// Suche in einer Datenbank. `qv` = Vektor der Frage (nur bei Hybrid/Vektor und wenn vorhanden). Liefert die
/// tatsächlich genutzte Art (ohne Vektoren fällt Hybrid auf Volltext zurück).
pub fn run(conn: &Connection, q: &str, qv: Option<&[f32]>, mode: Mode, limit: usize, f: Filter) -> (Mode, Vec<Hit>) {
    let limit = limit.clamp(1, 50);
    let pool = (limit * 4).max(20);
    let (used, ranked): (Mode, Vec<(i64, f32)>) = match (mode, qv) {
        (Mode::Fulltext, _) | (Mode::Hybrid, None) => (Mode::Fulltext, fulltext(conn, q, limit, f).into_iter().map(|(id, r)| (id, (-r) as f32)).collect()),
        (Mode::Vector, None) => (Mode::Vector, Vec::new()),
        (Mode::Vector, Some(v)) => (Mode::Vector, vector(conn, v, limit, f)),
        (Mode::Hybrid, Some(v)) => {
            let a: Vec<i64> = fulltext(conn, q, pool, f).into_iter().map(|x| x.0).collect();
            let b: Vec<i64> = vector(conn, v, pool, f).into_iter().map(|x| x.0).collect();
            (Mode::Hybrid, rrf(&[a, b], 60.0))
        }
    };
    let hits = ranked
        .into_iter()
        .take(limit)
        .filter_map(|(id, score)| {
            let c = store::chunk(conn, id)?;
            let doc = store::doc(conn, c.doc)?;
            Some(Hit { chunk: c, doc_title: doc.title, score })
        })
        .collect();
    (used, hits)
}

/// Quellenangabe `[Buch, Kapitel, S. 12]` (Entscheidung 18; im Chat in der Sprache der Oberfläche, für Agenten englisch).
pub fn citation(title: &str, c: &Chunk, de: bool) -> String {
    let mut parts = vec![title.trim().to_string()];
    if !c.chapter.trim().is_empty() {
        parts.push(c.chapter.trim().to_string());
    }
    if let Some(p) = c.page {
        let pp = if de { "S." } else { "p." };
        match c.page_end.filter(|e| *e > p) {
            Some(e) => parts.push(format!("{pp} {p}–{e}")),
            None => parts.push(format!("{pp} {p}")),
        }
    }
    format!("[{}]", parts.join(", "))
}
