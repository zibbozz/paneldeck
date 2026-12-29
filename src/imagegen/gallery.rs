//! Galerie (#483): erzeugte Bilder als PNG im Datenordner (`gallery\JJJJ-MM\…png`) mit A1111-Block `parameters` und dem
//! vollständigen JSON-Block `paneldeck`, dazu die Datenbank `gallery.db` (eigene SQLite-Datei mit eigener Schema-Version,
//! getrennt von `paneldeck.db`): Favoriten, Schlagwörter, Suche, Herkunft (`user`/`agent`), Papierkorb, „Nicht-Favoriten
//! älter als N Tage löschen“ und die zuletzt benutzten Werte je Modell.
//!
//! Sicherung: `gallery.db` immer (wie `paneldeck.db`), die Bilder nur mit dem Schalter „Galerie sichern“
//! (`image_gen.backup_gallery`).
//!
//! Format der Datenbank (Version 1, `PRAGMA user_version`):
//! * `images(id, file, created, model, prompt, negative, seed, width, height, origin, origin_label, job, favourite,
//!   deleted_at, params)` – `file` relativ zum Galerieordner mit `/`, `params` = [`GenParams`] als JSON,
//! * `tags(image_id, tag)` – Schlagwörter (ohne Groß-/Kleinschreibung eindeutig),
//! * `model_params(model, params, updated)` – zuletzt benutzte Werte je Modell (Schlüssel = normalisierter Pfad).

use super::params::{GenParams, Parsed};
use super::queue::Origin;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const DB_FILE: &str = "gallery.db";
pub const DIR: &str = "gallery";
/// Version des JSON-Blocks `paneldeck`.
pub const META_VERSION: u32 = 1;
/// Länge eines Schlagworts.
pub const MAX_TAG: usize = 40;
/// Schlagwörter je Bild.
pub const MAX_TAGS: usize = 32;

const MIGRATIONS: &[&str] = &["
CREATE TABLE images (
    id TEXT PRIMARY KEY,
    file TEXT NOT NULL,
    created INTEGER NOT NULL,
    model TEXT NOT NULL DEFAULT '',
    prompt TEXT NOT NULL DEFAULT '',
    negative TEXT NOT NULL DEFAULT '',
    seed INTEGER NOT NULL DEFAULT 0,
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    origin TEXT NOT NULL DEFAULT 'user',
    origin_label TEXT NOT NULL DEFAULT '',
    job INTEGER NOT NULL DEFAULT 0,
    favourite INTEGER NOT NULL DEFAULT 0,
    deleted_at INTEGER,
    params TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX images_created ON images(created);
CREATE TABLE tags (
    image_id TEXT NOT NULL REFERENCES images(id) ON DELETE CASCADE,
    tag TEXT NOT NULL COLLATE NOCASE,
    PRIMARY KEY (image_id, tag)
);
CREATE TABLE model_params (
    model TEXT PRIMARY KEY,
    params TEXT NOT NULL,
    updated INTEGER NOT NULL
);
"];

/// Ein Bild der Galerie.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub id: String,
    /// Relativ zum Galerieordner (mit `/`).
    pub file: String,
    pub created: u64,
    pub model: String,
    pub prompt: String,
    pub negative: String,
    pub seed: i64,
    pub width: u32,
    pub height: u32,
    /// `user` oder `agent`.
    pub origin: String,
    pub origin_label: String,
    pub job: u64,
    pub favourite: bool,
    pub deleted_at: Option<u64>,
    pub tags: Vec<String>,
}

/// Suche in der Galerie.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    /// Text in Prompt, Negativ-Prompt, Modell oder Schlagwort (ohne Groß-/Kleinschreibung).
    pub text: String,
    pub tag: Option<String>,
    pub favourites: bool,
    /// `user` / `agent` (Filter „Herkunft“).
    pub origin: Option<String>,
    pub model: Option<String>,
    /// Papierkorb statt Galerie.
    pub trash: bool,
    pub limit: usize,
    pub offset: usize,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub struct Gallery {
    conn: Connection,
    dir: PathBuf,
}

/// Zufällige Kennung (16 Hex-Zeichen).
fn new_id() -> String {
    let mut b = [0u8; 8];
    if getrandom::fill(&mut b).is_err() {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
        b = t.to_le_bytes();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Ordner und Dateiname nach Ortszeit: `JJJJ-MM`, `JJJJMMTT-hhmmss-<seed>[-n]`.
fn file_stem(now: u64, seed: i64) -> (String, String) {
    use chrono::TimeZone;
    let t = chrono::Local.timestamp_opt(now as i64, 0).single().unwrap_or_else(|| chrono::Local.timestamp_opt(0, 0).unwrap());
    (t.format("%Y-%m").to_string(), format!("{}-{seed}", t.format("%Y%m%d-%H%M%S")))
}

fn esc_like(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

/// Schlagwort säubern (leer = ungültig).
pub fn clean_tag(t: &str) -> Option<String> {
    let t: String = t.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control() && *c != ',').take(MAX_TAG).collect();
    (!t.is_empty()).then_some(t)
}

/// JSON-Block `paneldeck` eines Bildes (Entscheidung 12: nur Dateinamen, keine lokalen Pfade; das Übernehmen löst sie über
/// die bekannten Modellordner wieder auf, ältere Bilder mit vollen Pfaden lesen weiter).
pub fn meta_json(p: &GenParams, seed: i64, model_name: &str, origin: &Origin, created: u64) -> String {
    json!({"version": META_VERSION, "app": format!("Paneldeck {}", env!("CARGO_PKG_VERSION")), "params": p.anonymized(), "seed": seed, "model": model_name, "origin": origin.as_str(), "created": created}).to_string()
}

/// Parameter aus einer PNG-Datei (hineingezogenes Bild): erst der eigene JSON-Block, sonst der A1111-Infotext.
pub fn params_from_png(png: &[u8]) -> Option<Parsed> {
    let texts = super::png::texts(png);
    if let Some((_, j)) = texts.iter().find(|(k, _)| k == super::png::KEY_PANELDECK) {
        if let Ok(v) = serde_json::from_str::<Value>(j) {
            if let Ok(p) = serde_json::from_value::<GenParams>(v["params"].clone()) {
                let lora_names = p.loras.iter().map(|l| (super::params::lora_name(&l.rel), l.strength)).collect();
                return Some(Parsed { params: p, seed: v["seed"].as_i64(), model_name: v["model"].as_str().map(str::to_string), lora_names });
            }
        }
    }
    texts.iter().find(|(k, _)| k == super::png::KEY_PARAMETERS).map(|(_, t)| super::params::parse_infotext(t))
}

/// Sicherer Dateiname eines Bildes relativ zum Galerieordner (Review 3.10.0): `JJJJ-MM/name.png` – nicht absolut, kein
/// Laufwerk (`:`), kein `\`, kein `..`/`.`, keine leeren Abschnitte, keine Steuerzeichen. Sonst könnte eine veränderte
/// `gallery.db` „Papierkorb leeren“ eine beliebige Datei löschen lassen.
pub fn safe_file(f: &str) -> bool {
    !f.is_empty() && f.len() <= 512 && !f.contains(['\\', ':']) && !f.chars().any(char::is_control) && f.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
}

fn row_image(r: &rusqlite::Row) -> rusqlite::Result<Image> {
    let file: String = r.get(1)?;
    if !safe_file(&file) {
        // Zeile überspringen (Abfragen lassen fehlerhafte Zeilen aus, `get` liefert `None`)
        return Err(rusqlite::Error::InvalidColumnType(1, "file".into(), rusqlite::types::Type::Text));
    }
    Ok(Image {
        id: r.get(0)?,
        file,
        created: r.get::<_, i64>(2)?.max(0) as u64,
        model: r.get(3)?,
        prompt: r.get(4)?,
        negative: r.get(5)?,
        seed: r.get(6)?,
        width: r.get::<_, i64>(7)?.clamp(0, i64::from(u32::MAX)) as u32,
        height: r.get::<_, i64>(8)?.clamp(0, i64::from(u32::MAX)) as u32,
        origin: r.get(9)?,
        origin_label: r.get(10)?,
        job: r.get::<_, i64>(11)?.max(0) as u64,
        favourite: r.get::<_, i64>(12)? != 0,
        deleted_at: r.get::<_, Option<i64>>(13)?.map(|v| v.max(0) as u64),
        tags: Vec::new(),
    })
}

const COLS: &str = "id, file, created, model, prompt, negative, seed, width, height, origin, origin_label, job, favourite, deleted_at";

impl Gallery {
    /// `gallery.db` und `gallery\` im Datenordner öffnen (bzw. anlegen).
    pub fn open(data_dir: &Path) -> Result<Gallery, String> {
        Gallery::open_at(&data_dir.join(DB_FILE), &data_dir.join(DIR))
    }

    pub fn open_at(db: &Path, dir: &Path) -> Result<Gallery, String> {
        if let Some(p) = db.parent() {
            std::fs::create_dir_all(p).map_err(err)?;
        }
        let mut conn = Connection::open(db).map_err(err)?;
        conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(err)?;
        let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0)).map_err(err)?;
        conn.pragma_update(None, "foreign_keys", true).map_err(err)?;
        let current: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(err)?;
        let latest = MIGRATIONS.len() as u32;
        if current > latest {
            return Err(format!("gallery.db: schema {current} is newer than supported ({latest})"));
        }
        for v in current..latest {
            let tx = conn.transaction().map_err(err)?;
            tx.execute_batch(MIGRATIONS[v as usize]).map_err(err)?;
            tx.pragma_update(None, "user_version", v + 1).map_err(err)?;
            tx.commit().map_err(err)?;
        }
        Ok(Gallery { conn, dir: dir.to_path_buf() })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Vollständiger Pfad eines Bildes.
    pub fn path_of(&self, img: &Image) -> PathBuf {
        img.file.split('/').fold(self.dir.clone(), |p, s| p.join(s))
    }

    /// Erzeugtes Bild ablegen: Textblöcke setzen, Datei schreiben (nie überschreiben), Zeile anlegen.
    #[allow(clippy::too_many_arguments)]
    pub fn add(&self, png: &[u8], p: &GenParams, seed: i64, model_name: &str, origin: &Origin, job: u64, now: u64) -> Result<Image, String> {
        let info = p.infotext(seed, model_name.rsplit_once('.').map(|(a, _)| a).unwrap_or(model_name));
        let meta = meta_json(p, seed, model_name, origin, now);
        let data = super::png::with_texts(png, &[(super::png::KEY_PARAMETERS, &info), (super::png::KEY_PANELDECK, &meta)]).ok_or("sd-server returned no valid PNG")?;
        let (w, h) = super::png::size(&data).unwrap_or((p.width, p.height));
        let (month, stem) = file_stem(now, seed);
        let folder = self.dir.join(&month);
        std::fs::create_dir_all(&folder).map_err(err)?;
        let mut n = 0;
        let (file, path) = loop {
            let name = if n == 0 { format!("{stem}.png") } else { format!("{stem}-{n}.png") };
            let path = folder.join(&name);
            // neu anlegen, nie überschreiben
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    use std::io::Write;
                    if let Err(e) = f.write_all(&data).and_then(|_| f.sync_all()) {
                        drop(f);
                        let _ = std::fs::remove_file(&path);
                        return Err(err(e));
                    }
                    break (format!("{month}/{name}"), path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => n += 1,
                Err(e) => return Err(err(e)),
            }
        };
        let id = new_id();
        let label = match origin {
            Origin::User => String::new(),
            Origin::Agent { label, .. } => label.clone(),
        };
        let params_json = serde_json::to_string(p).map_err(err)?;
        let r = self.conn.execute(
            "INSERT INTO images (id, file, created, model, prompt, negative, seed, width, height, origin, origin_label, job, favourite, params) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 0, ?13)",
            params![id, file, now as i64, model_name, p.prompt, p.negative, seed, w, h, origin.as_str(), label, job as i64, params_json],
        );
        if let Err(e) = r {
            let _ = std::fs::remove_file(&path);
            return Err(err(e));
        }
        self.get(&id).ok_or_else(|| "inserted image not found".into())
    }

    fn tags_of(&self, id: &str) -> Vec<String> {
        let Ok(mut st) = self.conn.prepare_cached("SELECT tag FROM tags WHERE image_id = ?1 ORDER BY tag COLLATE NOCASE") else { return Vec::new() };
        st.query_map([id], |r| r.get(0)).map(|it| it.flatten().collect()).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<Image> {
        let mut img = self.conn.query_row(&format!("SELECT {COLS} FROM images WHERE id = ?1"), [id], row_image).optional().ok().flatten()?;
        img.tags = self.tags_of(id);
        Some(img)
    }

    /// Gespeicherte Parameter eines Bildes („Parameter übernehmen“).
    pub fn params_of(&self, id: &str) -> Option<GenParams> {
        let j: String = self.conn.query_row("SELECT params FROM images WHERE id = ?1", [id], |r| r.get(0)).optional().ok().flatten()?;
        serde_json::from_str(&j).ok()
    }

    fn where_clause(q: &Query) -> (String, Vec<rusqlite::types::Value>) {
        use rusqlite::types::Value as V;
        let mut w = vec![if q.trash { "deleted_at IS NOT NULL".to_string() } else { "deleted_at IS NULL".to_string() }];
        let mut a: Vec<V> = Vec::new();
        let text = q.text.trim();
        if !text.is_empty() {
            let pat = format!("%{}%", esc_like(text));
            w.push("(prompt LIKE ? ESCAPE '\\' OR negative LIKE ? ESCAPE '\\' OR model LIKE ? ESCAPE '\\' OR EXISTS (SELECT 1 FROM tags t WHERE t.image_id = images.id AND t.tag LIKE ? ESCAPE '\\'))".into());
            for _ in 0..4 {
                a.push(V::Text(pat.clone()));
            }
        }
        if let Some(t) = q.tag.as_deref().and_then(clean_tag) {
            w.push("EXISTS (SELECT 1 FROM tags t WHERE t.image_id = images.id AND t.tag = ?)".into());
            a.push(V::Text(t));
        }
        if q.favourites {
            w.push("favourite = 1".into());
        }
        if let Some(o) = &q.origin {
            w.push("origin = ?".into());
            a.push(V::Text(o.clone()));
        }
        if let Some(m) = &q.model {
            w.push("model = ?".into());
            a.push(V::Text(m.clone()));
        }
        (w.join(" AND "), a)
    }

    /// Bilder suchen, neueste zuerst.
    pub fn search(&self, q: &Query) -> Vec<Image> {
        let (w, mut a) = Gallery::where_clause(q);
        let limit = if q.limit == 0 { 200 } else { q.limit.min(10_000) };
        a.push(rusqlite::types::Value::Integer(limit as i64));
        a.push(rusqlite::types::Value::Integer(q.offset as i64));
        let sql = format!("SELECT {COLS} FROM images WHERE {w} ORDER BY created DESC, rowid DESC LIMIT ? OFFSET ?");
        let Ok(mut st) = self.conn.prepare(&sql) else { return Vec::new() };
        let mut v: Vec<Image> = st.query_map(rusqlite::params_from_iter(a), row_image).map(|it| it.flatten().collect()).unwrap_or_default();
        for i in &mut v {
            i.tags = self.tags_of(&i.id);
        }
        v
    }

    pub fn count(&self, q: &Query) -> usize {
        let (w, a) = Gallery::where_clause(q);
        self.conn.query_row(&format!("SELECT COUNT(*) FROM images WHERE {w}"), rusqlite::params_from_iter(a), |r| r.get::<_, i64>(0)).map(|n| n.max(0) as usize).unwrap_or(0)
    }

    pub fn set_favourite(&self, id: &str, on: bool) -> Result<bool, String> {
        self.conn.execute("UPDATE images SET favourite = ?2 WHERE id = ?1", params![id, i64::from(on)]).map(|n| n > 0).map_err(err)
    }

    pub fn add_tag(&self, id: &str, tag: &str) -> Result<bool, String> {
        let Some(t) = clean_tag(tag) else { return Ok(false) };
        if self.get(id).is_none() || self.tags_of(id).len() >= MAX_TAGS {
            return Ok(false);
        }
        self.conn.execute("INSERT OR IGNORE INTO tags (image_id, tag) VALUES (?1, ?2)", params![id, t]).map(|n| n > 0).map_err(err)
    }

    /// Schlagwörter eines Bildes in einem Schritt ersetzen – alles oder nichts (App-Befehle, #527). Jedes muss schon
    /// bereinigt sein ([`clean_tag`]), höchstens [`MAX_TAGS`].
    pub fn set_tags(&self, id: &str, tags: &[String]) -> Result<(), String> {
        if tags.len() > MAX_TAGS || tags.iter().any(|t| clean_tag(t).as_deref() != Some(t.as_str())) {
            return Err("tags".into());
        }
        if self.get(id).is_none() {
            return Err("image".into());
        }
        let tx = self.conn.unchecked_transaction().map_err(err)?;
        tx.execute("DELETE FROM tags WHERE image_id = ?1", [id]).map_err(err)?;
        for t in tags {
            tx.execute("INSERT OR IGNORE INTO tags (image_id, tag) VALUES (?1, ?2)", params![id, t]).map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    pub fn remove_tag(&self, id: &str, tag: &str) -> Result<bool, String> {
        self.conn.execute("DELETE FROM tags WHERE image_id = ?1 AND tag = ?2", params![id, tag.trim()]).map(|n| n > 0).map_err(err)
    }

    /// Alle Schlagwörter mit Zahl der Bilder (ohne Papierkorb).
    pub fn all_tags(&self) -> Vec<(String, usize)> {
        let Ok(mut st) = self.conn.prepare("SELECT t.tag, COUNT(*) FROM tags t JOIN images i ON i.id = t.image_id WHERE i.deleted_at IS NULL GROUP BY t.tag COLLATE NOCASE ORDER BY t.tag COLLATE NOCASE") else { return Vec::new() };
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))).map(|it| it.flatten().collect()).unwrap_or_default()
    }

    /// In den Papierkorb (Datei bleibt).
    pub fn trash(&self, ids: &[String], now: u64) -> Result<usize, String> {
        let mut n = 0;
        for id in ids {
            n += self.conn.execute("UPDATE images SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL", params![id, now as i64]).map_err(err)?;
        }
        Ok(n)
    }

    pub fn restore(&self, ids: &[String]) -> Result<usize, String> {
        let mut n = 0;
        for id in ids {
            n += self.conn.execute("UPDATE images SET deleted_at = NULL WHERE id = ?1", [id]).map_err(err)?;
        }
        Ok(n)
    }

    /// Endgültig löschen (nur Bilder im Papierkorb): Datei und Zeile.
    pub fn purge(&self, ids: &[String]) -> Result<usize, String> {
        let mut n = 0;
        for id in ids {
            let Some(img) = self.get(id).filter(|i| i.deleted_at.is_some()) else { continue };
            let p = self.path_of(&img);
            match std::fs::remove_file(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", p.display())),
            }
            n += self.conn.execute("DELETE FROM images WHERE id = ?1", [id]).map_err(err)?;
            // leeren Monatsordner entfernen (schlägt fehl, solange etwas darin liegt)
            if let Some(d) = p.parent() {
                let _ = std::fs::remove_dir(d);
            }
        }
        Ok(n)
    }

    /// Papierkorb leeren; `older_than` = nur, was seit so vielen Sekunden darin liegt.
    pub fn empty_trash(&self, now: u64, older_than: Option<u64>) -> Result<usize, String> {
        let cut = older_than.map(|s| now.saturating_sub(s) as i64).unwrap_or(i64::MAX);
        let ids: Vec<String> = {
            let mut st = self.conn.prepare("SELECT id FROM images WHERE deleted_at IS NOT NULL AND deleted_at <= ?1").map_err(err)?;
            st.query_map([cut], |r| r.get(0)).map_err(err)?.flatten().collect()
        };
        self.purge(&ids)
    }

    /// „Nicht-Favoriten älter als N Tage löschen“: diese Bilder (ohne Papierkorb) – die Oberfläche zeigt die Zahl und
    /// verschiebt sie nach Bestätigung mit [`Gallery::trash`].
    pub fn cleanup_candidates(&self, days: u32, now: u64) -> Vec<String> {
        let cut = now.saturating_sub(u64::from(days) * 86_400) as i64;
        let Ok(mut st) = self.conn.prepare("SELECT id FROM images WHERE deleted_at IS NULL AND favourite = 0 AND created < ?1 ORDER BY created") else { return Vec::new() };
        st.query_map([cut], |r| r.get(0)).map(|it| it.flatten().collect()).unwrap_or_default()
    }

    /// Bilder, deren Datei fehlt (von Hand gelöscht oder verschoben).
    pub fn missing_files(&self) -> Vec<String> {
        let Ok(mut st) = self.conn.prepare("SELECT id, file FROM images") else { return Vec::new() };
        let rows: Vec<(String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()).unwrap_or_default();
        // unsichere Namen gelten ohne Dateizugriff als fehlend (Vergessen entfernt nur die Zeile)
        rows.into_iter().filter(|(_, f)| !safe_file(f) || !f.split('/').fold(self.dir.clone(), |p, s| p.join(s)).is_file()).map(|(id, _)| id).collect()
    }

    /// Zeilen ohne Datei entfernen.
    pub fn forget(&self, ids: &[String]) -> Result<usize, String> {
        let mut n = 0;
        for id in ids {
            n += self.conn.execute("DELETE FROM images WHERE id = ?1", [id]).map_err(err)?;
        }
        Ok(n)
    }

    /// Werte je Modell merken (Schlüssel: normalisierter Pfad).
    pub fn remember_params(&self, model: &str, p: &GenParams, now: u64) -> Result<(), String> {
        let j = serde_json::to_string(p).map_err(err)?;
        self.conn
            .execute("INSERT INTO model_params (model, params, updated) VALUES (?1, ?2, ?3) ON CONFLICT(model) DO UPDATE SET params = excluded.params, updated = excluded.updated", params![crate::launch::norm_path(model), j, now as i64])
            .map(|_| ())
            .map_err(err)
    }

    pub fn recall_params(&self, model: &str) -> Option<GenParams> {
        let j: String = self.conn.query_row("SELECT params FROM model_params WHERE model = ?1", [crate::launch::norm_path(model)], |r| r.get(0)).optional().ok().flatten()?;
        serde_json::from_str(&j).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("paneldeck-test-gallery-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn p(prompt: &str) -> GenParams {
        GenParams { model: "C:/m/sd15.safetensors".into(), prompt: prompt.into(), negative: "blurry".into(), ..Default::default() }
    }

    #[test]
    fn written_pngs_carry_no_local_paths_and_can_be_stripped() {
        let d = temp("nopath");
        let g = Gallery::open(&d).unwrap();
        let png = super::super::png::tests::tiny_png();
        let params = GenParams {
            model: r"C:\Users\someone\models\checkpoints\sd15.safetensors".into(),
            vae: r"C:\Users\someone\models\vae\v.safetensors".into(),
            loras: vec![super::super::params::LoraRef { rel: "sub/ink.safetensors".into(), strength: 0.5 }],
            ..p("a cat <lora:x:1>")
        };
        let img = g.add(&png, &params, 7, "sd15.safetensors", &Origin::User, 1, 1_765_000_000).unwrap();
        let bytes = std::fs::read(g.path_of(&img)).unwrap();
        let texts = super::super::png::texts(&bytes);
        assert_eq!(texts.len(), 2);
        for (k, t) in &texts {
            assert!(!t.contains('\\') && !t.contains('/') && !t.contains("someone") && !t.contains("C:"), "{k}: {t}");
        }
        assert!(!texts.iter().any(|(k, t)| k == "paneldeck" && t.contains("sub/")), "auch keine Unterordner");
        // Übernehmen klappt mit Dateinamen
        let parsed = params_from_png(&bytes).unwrap();
        assert_eq!(parsed.params.model, "sd15.safetensors");
        assert_eq!(parsed.lora_names, vec![("ink".to_string(), 0.5)]);
        // die Datenbank behält die vollen Werte (lokal)
        assert!(g.params_of(&img.id).unwrap().model.contains("someone"));
        let bare = super::super::png::without_texts(&bytes).unwrap();
        assert!(super::super::png::texts(&bare).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn images_are_written_with_their_parameters_and_found_again() {
        let d = temp("add");
        let g = Gallery::open(&d).unwrap();
        let png = super::super::png::tests::tiny_png();
        let now = 1_765_000_000;
        let a = g.add(&png, &p("a red cat"), 42, "sd15.safetensors", &Origin::User, 1, now).unwrap();
        let b = g.add(&png, &p("a blue dog"), 42, "sd15.safetensors", &Origin::Agent { label: "agent (chat)".into(), caller: None }, 2, now).unwrap();
        assert_ne!(a.file, b.file, "gleicher Zeitpunkt und Seed: eigener Name");
        assert!(a.file.ends_with("-42.png") && b.file.ends_with("-42-1.png"), "{} {}", a.file, b.file);
        assert_eq!((a.width, a.height, a.origin.as_str(), b.origin.as_str(), b.origin_label.as_str()), (2, 1, "user", "agent", "agent (chat)"));
        // Datei: gültiges Bild mit A1111-Text und JSON
        let bytes = std::fs::read(g.path_of(&a)).unwrap();
        assert!(image::load_from_memory(&bytes).is_ok());
        let parsed = params_from_png(&bytes).unwrap();
        assert_eq!((parsed.params.prompt.as_str(), parsed.seed, parsed.model_name.as_deref()), ("a red cat", Some(42), Some("sd15.safetensors")));
        let a1111 = super::super::png::text(&bytes, super::super::png::KEY_PARAMETERS).unwrap();
        assert!(a1111.starts_with("a red cat\nNegative prompt: blurry\nSteps: 20") && a1111.contains("Seed: 42") && a1111.contains("Model: sd15,"), "{a1111}");
        // nur A1111-Text: wird auch gelesen
        let only = super::super::png::with_texts(&png, &[("parameters", "x\nSteps: 9, Seed: 5")]).unwrap();
        assert_eq!(params_from_png(&only).map(|x| (x.params.steps, x.seed)), Some((9, Some(5))));
        assert!(params_from_png(&png).is_none());
        // Suche, Herkunft, Favoriten, Schlagwörter
        assert_eq!(g.search(&Query::default()).iter().map(|i| i.id.clone()).collect::<Vec<_>>(), vec![b.id.clone(), a.id.clone()], "neueste zuerst");
        assert_eq!(g.search(&Query { text: "RED".into(), ..Default::default() }).len(), 1);
        assert_eq!(g.search(&Query { text: "100%_".into(), ..Default::default() }).len(), 0, "Platzhalter werden maskiert");
        assert_eq!(g.search(&Query { origin: Some("agent".into()), ..Default::default() })[0].id, b.id);
        assert!(g.set_favourite(&a.id, true).unwrap());
        assert_eq!(g.search(&Query { favourites: true, ..Default::default() })[0].id, a.id);
        assert!(g.add_tag(&a.id, "  Cats  ").unwrap());
        assert!(!g.add_tag(&a.id, "cats").unwrap(), "ohne Groß-/Kleinschreibung eindeutig");
        assert!(!g.add_tag(&a.id, "  ").unwrap());
        assert_eq!(g.get(&a.id).unwrap().tags, vec!["Cats"]);
        assert_eq!(g.search(&Query { tag: Some("cats".into()), ..Default::default() }).len(), 1);
        assert_eq!(g.search(&Query { text: "cat".into(), ..Default::default() }).len(), 1);
        assert_eq!(g.all_tags(), vec![("Cats".to_string(), 1)]);
        assert_eq!(g.params_of(&a.id).map(|x| x.prompt), Some("a red cat".into()));
        assert_eq!(g.count(&Query::default()), 2);
        // wieder öffnen: alles da
        drop(g);
        let g = Gallery::open(&d).unwrap();
        assert_eq!(g.count(&Query::default()), 2);
        assert!(g.remove_tag(&a.id, "Cats").unwrap());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn trash_cleanup_missing_files_and_remembered_values() {
        let d = temp("trash");
        let g = Gallery::open(&d).unwrap();
        let png = super::super::png::tests::tiny_png();
        let day = 86_400;
        let now = 1_765_000_000;
        let old = g.add(&png, &p("old"), 1, "m", &Origin::User, 1, now - 40 * day).unwrap();
        let fav = g.add(&png, &p("old fav"), 2, "m", &Origin::User, 1, now - 40 * day).unwrap();
        let new = g.add(&png, &p("new"), 3, "m", &Origin::User, 1, now).unwrap();
        g.set_favourite(&fav.id, true).unwrap();
        assert_eq!(g.cleanup_candidates(30, now), vec![old.id.clone()], "nur Nicht-Favoriten älter als 30 Tage");
        assert_eq!(g.trash(std::slice::from_ref(&old.id), now).unwrap(), 1);
        assert_eq!(g.count(&Query::default()), 2);
        assert_eq!(g.search(&Query { trash: true, ..Default::default() })[0].id, old.id);
        assert!(g.cleanup_candidates(30, now).is_empty(), "schon im Papierkorb");
        assert_eq!(g.restore(std::slice::from_ref(&old.id)).unwrap(), 1);
        assert_eq!(g.purge(std::slice::from_ref(&old.id)).unwrap(), 0, "nur aus dem Papierkorb");
        g.trash(std::slice::from_ref(&old.id), now - 10 * day).unwrap();
        g.trash(std::slice::from_ref(&new.id), now).unwrap();
        assert_eq!(g.empty_trash(now, Some(7 * day)).unwrap(), 1, "nur länger als 7 Tage im Papierkorb");
        assert!(!g.path_of(&old).exists() && g.get(&old.id).is_none());
        assert_eq!(g.empty_trash(now, None).unwrap(), 1);
        // fehlende Dateien
        std::fs::remove_file(g.path_of(&fav)).unwrap();
        assert_eq!(g.missing_files(), vec![fav.id.clone()]);
        assert_eq!(g.forget(&[fav.id.clone()]).unwrap(), 1);
        // Werte je Modell
        let mut x = p("remember me");
        x.steps = 33;
        g.remember_params(r"C:\M\SD15.safetensors", &x, now).unwrap();
        x.steps = 34;
        g.remember_params("c:/m/sd15.safetensors", &x, now).unwrap();
        assert_eq!(g.recall_params(r"C:\m\sd15.safetensors").map(|p| p.steps), Some(34));
        assert!(g.recall_params("other").is_none());
        assert_eq!(clean_tag(&"x".repeat(100)).map(|t| t.len()), Some(MAX_TAG));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rows_with_unsafe_file_names_are_skipped_and_never_deleted() {
        // Review 3.10.0: veränderte gallery.db mit `../..` oder absolutem Pfad – „Papierkorb leeren“ löscht nichts außerhalb
        let d = temp("unsafe");
        let g = Gallery::open(&d).unwrap();
        let victim = d.join("victim.txt");
        std::fs::write(&victim, b"keep").unwrap();
        let png = super::super::png::tests::tiny_png();
        let img = g.add(&png, &p("x"), 1, "m", &Origin::User, 1, 1_765_000_000).unwrap();
        let abs = victim.to_string_lossy().replace('\\', "/");
        for bad in ["../victim.txt".to_string(), "2026-12/../../victim.txt".into(), abs, r"..\victim.txt".into(), "C:x.png".into(), "2026-12//a.png".into(), String::new()] {
            assert!(!safe_file(&bad), "{bad}");
            g.conn.execute("UPDATE images SET file = ?1, deleted_at = 1 WHERE id = ?2", params![bad, img.id]).unwrap();
            assert!(g.get(&img.id).is_none(), "{bad}");
            assert!(g.search(&Query { trash: true, ..Default::default() }).is_empty(), "{bad}");
            assert_eq!(g.empty_trash(1_765_000_000, None).unwrap(), 0, "{bad}");
            assert!(victim.exists(), "{bad}");
            assert_eq!(g.missing_files(), vec![img.id.clone()], "gilt ohne Dateizugriff als fehlend: {bad}");
        }
        assert!(safe_file("2026-12/20261207-120000-42.png") && safe_file(&img.file));
        let _ = std::fs::remove_dir_all(&d);
    }
}
