//! Datendateien beim Start (#470): Paneldeck ersetzt Nutzerdaten nie still durch Standardwerte.
//!
//! Lässt sich eine Datendatei (`settings.json`, `state.json`, `prompts.json`, `templates.json`, `processes.json`,
//! `save-actions.json`, `paneldeck.db`) nicht lesen (gesperrt, keine Berechtigung, kein UTF-8) oder nicht auswerten
//! (kein gültiges JSON, keine SQLite-Datei), wird sie **umbenannt** zu `<name>.unlesbar-<JJJJMMTT-HHMMSS>.<endung>`
//! (nie überschrieben, bei Namensgleichheit mit Zähler `-2`, `-3` …), es gelten Standardwerte, und der Fehler landet in
//! einer Liste, die die Oberfläche beim Start als Dialog zeigt ([`take_new`]).
//!
//! Scheitert schon das Umbenennen, bleibt die Datei, wo sie ist, und wird **in diesem Lauf nicht gespeichert**:
//! [`is_blocked`] sperrt sie für `state::write_atomic` (darüber laufen alle Speicherwege der Datendateien).
//!
//! Zusätzlich [`check_db`]: Fehlt die Datenbank oder ist sie leer, obwohl `state.json` oder `settings.json` existieren,
//! wird das als möglicher Datenverlust gemeldet (die neue, leere Datenbank wird danach wie bisher angelegt).
//!
//! Nicht hier: einzelne ungültige Einträge in einer sonst lesbaren Datei (Sitzungen, Prozesse, Regeln). Die werden wie
//! bisher übersprungen, der Rest bleibt erhalten, und eine Kopie `<name>.defekt-<sekunden>.json` sichert das Original
//! (`state::backup_corrupt`). Kein egui.

use crate::state::Lang;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Namensteil der beiseitegelegten Originale (Entscheidung in #470, in beiden Sprachen gleich).
pub const TAG: &str = "unlesbar";

/// Kopf jeder SQLite-Datei.
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// Begleitdateien der Datenbank, die mit ihr umziehen (sonst spielte SQLite ein fremdes WAL in die neue Datei ein).
pub const DB_SIDECARS: &[&str] = &["-wal", "-shm"];

/// Warum eine Datei nicht geladen wurde.
#[derive(Clone, Debug, PartialEq)]
pub enum Reason {
    /// Lesen scheiterte (gesperrt, z. B. durch einen Virenscanner, keine Berechtigung …).
    Read(String),
    /// Kein gültiges UTF-8.
    NotUtf8,
    /// Kein gültiges JSON bzw. falscher Aufbau (Fehlertext von serde).
    Invalid(String),
    /// Gültiges JSON, aber kein Objekt (z. B. eine Liste statt `{…}`).
    NotObject,
    /// Datenbank: keine SQLite-Datei.
    NotDatabase,
    /// Datenbank fehlt, obwohl `state.json` oder `settings.json` existieren.
    DbMissing,
    /// Datenbank ist leer (0 Byte), obwohl `state.json` oder `settings.json` existieren.
    DbEmpty,
    /// Datenbank ließ sich nicht öffnen (sie bleibt unverändert und wird in diesem Lauf nicht benutzt).
    DbOpen(String),
}

impl Reason {
    pub fn text(&self, lang: Lang) -> String {
        match self {
            Reason::Read(e) => format!("{} ({e})", lang.t("Die Datei ließ sich nicht lesen", "The file could not be read")),
            Reason::NotUtf8 => lang.t("Die Datei ist kein gültiger UTF-8-Text.", "The file is not valid UTF-8 text.").to_string(),
            Reason::Invalid(e) => format!("{} ({e})", lang.t("Die Datei ist kein gültiges JSON", "The file is not valid JSON")),
            Reason::NotObject => lang.t("Die Datei ist gültiges JSON, aber kein JSON-Objekt.", "The file is valid JSON but not a JSON object.").to_string(),
            Reason::NotDatabase => lang.t("Die Datei ist keine SQLite-Datenbank.", "The file is not an SQLite database.").to_string(),
            Reason::DbMissing => lang
                .t(
                    "Die Datenbank fehlt, obwohl Einstellungen bzw. Zustand vorhanden sind – möglicher Datenverlust (Todos, Tickets, Kalender, Zeiten).",
                    "The database is missing although settings or state exist – possible data loss (to-dos, tickets, calendar, time).",
                )
                .to_string(),
            Reason::DbEmpty => lang
                .t(
                    "Die Datenbank ist leer (0 Byte), obwohl Einstellungen bzw. Zustand vorhanden sind – möglicher Datenverlust (Todos, Tickets, Kalender, Zeiten).",
                    "The database is empty (0 bytes) although settings or state exist – possible data loss (to-dos, tickets, calendar, time).",
                )
                .to_string(),
            Reason::DbOpen(e) => format!("{} ({e})", lang.t("Die Datenbank ließ sich nicht öffnen", "The database could not be opened")),
        }
    }
}

/// Eine gemeldete Datei.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// Ursprünglicher Ort.
    pub path: PathBuf,
    pub reason: Reason,
    /// Wohin das Original verschoben wurde.
    pub moved_to: Option<PathBuf>,
    /// Verschieben scheiterte (Grund): Die Datei bleibt unverändert und wird in diesem Lauf nicht gespeichert.
    pub move_error: Option<String>,
}

impl Problem {
    /// Dateiname für die Anzeige.
    pub fn file_name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| self.path.display().to_string())
    }

    /// Was mit dem Original geschah und wie es weitergeht.
    pub fn outcome(&self, lang: Lang) -> String {
        if let Some(e) = &self.move_error {
            return format!(
                "{} ({e}). {}",
                lang.t("Das Original ließ sich nicht beiseitelegen", "The original could not be moved aside"),
                lang.t(
                    "Es bleibt unverändert an seinem Platz und wird in diesem Lauf nicht gespeichert – Paneldeck beenden, die Datei prüfen und neu starten.",
                    "It stays unchanged in place and is not saved during this session – quit Paneldeck, check the file and start again.",
                ),
            );
        }
        match (&self.reason, &self.moved_to) {
            (Reason::DbMissing | Reason::DbEmpty, _) => lang
                .t(
                    "Paneldeck legt eine neue, leere Datenbank an. Hattest du Daten darin, stelle die letzte Sicherung wieder her.",
                    "Paneldeck creates a new, empty database. If it held your data, restore the last backup.",
                )
                .to_string(),
            (Reason::DbOpen(_), _) => lang
                .t("Die Datenbank bleibt unverändert und wird in diesem Lauf nicht benutzt.", "The database stays unchanged and is not used during this session.")
                .to_string(),
            (_, Some(to)) => format!(
                "{} {}. {}",
                lang.t("Original verschoben nach", "Original moved to"),
                to.display(),
                if matches!(self.reason, Reason::NotDatabase | Reason::Read(_)) && self.path.extension().is_some_and(|e| e == "db") {
                    lang.t("Paneldeck legt eine neue, leere Datenbank an.", "Paneldeck creates a new, empty database.")
                } else {
                    lang.t("Paneldeck verwendet Standardwerte.", "Paneldeck uses default values.")
                },
            ),
            (_, None) => String::new(),
        }
    }
}

static PROBLEMS: Mutex<Vec<Problem>> = Mutex::new(Vec::new());
/// Tests: alle Meldungen (die Oberfläche holt `PROBLEMS` ab).
#[cfg(test)]
static HISTORY: Mutex<Vec<Problem>> = Mutex::new(Vec::new());
static NEW: AtomicBool = AtomicBool::new(false);
static BLOCKED: Mutex<Vec<String>> = Mutex::new(Vec::new());
static ANY_BLOCKED: AtomicBool = AtomicBool::new(false);

/// Vergleichsschlüssel eines Pfads (Windows: ohne Unterschied von `/` und `\` und Groß-/Kleinschreibung).
fn key(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    if cfg!(windows) {
        s.replace('/', "\\").to_lowercase()
    } else {
        s
    }
}

/// Ein Problem melden (für den Startdialog).
pub fn report(p: Problem) {
    #[cfg(test)]
    HISTORY.lock().unwrap().push(p.clone());
    if let Ok(mut l) = PROBLEMS.lock() {
        l.push(p);
        NEW.store(true, Ordering::Release);
    }
}

/// Gibt es Meldungen, die die Oberfläche noch nicht abgeholt hat? (Billig, jedes Bild.)
pub fn has_new() -> bool {
    NEW.load(Ordering::Acquire)
}

/// Neue Meldungen abholen (die Oberfläche zeigt sie im Dialog).
pub fn take_new() -> Vec<Problem> {
    NEW.store(false, Ordering::Release);
    PROBLEMS.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default()
}

/// Darf `path` in diesem Lauf nicht geschrieben werden? (Unlesbar und nicht beiseitezulegen.)
pub fn is_blocked(path: &Path) -> bool {
    if !ANY_BLOCKED.load(Ordering::Acquire) {
        return false;
    }
    let k = key(path);
    BLOCKED.lock().map(|l| l.contains(&k)).unwrap_or(true)
}

fn block(path: &Path) {
    if let Ok(mut l) = BLOCKED.lock() {
        l.push(key(path));
        ANY_BLOCKED.store(true, Ordering::Release);
    }
}

/// Freier Name für das beiseitegelegte Original: `<stamm>.unlesbar-<stempel>[-n].<endung>`; frei heißt, auch keine
/// der Begleitdateien (`sidecars`) existiert schon.
pub fn target_for(path: &Path, stamp: &str, sidecars: &[&str]) -> PathBuf {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let name = |n: usize| if n < 2 { format!("{stem}.{TAG}-{stamp}{ext}") } else { format!("{stem}.{TAG}-{stamp}-{n}{ext}") };
    let taken = |t: &Path| t.exists() || sidecars.iter().any(|s| with_suffix(t, s).exists());
    let mut n = 1;
    loop {
        let t = path.with_file_name(name(n));
        if !taken(&t) {
            return t;
        }
        n += 1;
    }
}

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

#[cfg(test)]
thread_local! {
    static FAIL_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test: Umbenennen in diesem Faden scheitern lassen.
#[cfg(test)]
pub fn fail_renames_in_this_thread(on: bool) {
    FAIL_RENAME.with(|c| c.set(on));
}

fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if FAIL_RENAME.with(|c| c.get()) {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "test: rename fails"));
    }
    std::fs::rename(from, to)
}

/// Unlesbare Datei beiseitelegen und melden. Gibt den neuen Ort zurück; `None`, wenn das Umbenennen scheiterte –
/// dann ist die Datei für diesen Lauf gesperrt ([`is_blocked`]).
pub fn quarantine(path: &Path, reason: Reason) -> Option<PathBuf> {
    quarantine_with(path, reason, &[])
}

/// Wie [`quarantine`], mit Begleitdateien (`<pfad><suffix>`, z. B. `-wal`), die – falls vorhanden – mit umziehen.
pub fn quarantine_with(path: &Path, reason: Reason, sidecars: &[&str]) -> Option<PathBuf> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let target = target_for(path, &stamp, sidecars);
    match rename(path, &target) {
        Ok(()) => {
            for s in sidecars {
                let from = with_suffix(path, s);
                if from.exists() {
                    let _ = rename(&from, &with_suffix(&target, s));
                }
            }
            report(Problem { path: path.to_path_buf(), reason, moved_to: Some(target.clone()), move_error: None });
            Some(target)
        }
        Err(e) => {
            block(path);
            report(Problem { path: path.to_path_buf(), reason, moved_to: None, move_error: Some(e.to_string()) });
            None
        }
    }
}

/// Ergebnis von [`read_text`].
#[derive(Debug, PartialEq)]
pub enum Text {
    /// Datei fehlt (kein Fehler: Standardwerte).
    Missing,
    Ok(String),
    /// Nicht lesbar: beiseitegelegt bzw. gesperrt und gemeldet.
    Failed,
}

/// Datendatei als Text lesen. Fehlt sie: [`Text::Missing`]. Ein anderer Lesefehler oder kein UTF-8: beiseitelegen,
/// melden, [`Text::Failed`].
pub fn read_text(path: &Path) -> Text {
    match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Text::Missing,
        Err(e) => {
            quarantine(path, Reason::Read(e.to_string()));
            Text::Failed
        }
        Ok(b) => match String::from_utf8(b) {
            Ok(s) => Text::Ok(s),
            Err(_) => {
                quarantine(path, Reason::NotUtf8);
                Text::Failed
            }
        },
    }
}

/// Ist `text` kein JSON-Objekt (BOM erlaubt)? Dann der Grund, sonst `None`.
pub fn not_a_json_object(text: &str) -> Option<Reason> {
    match serde_json::from_str::<serde_json::Value>(crate::state::strip_bom(text)) {
        Ok(v) if v.is_object() => None,
        Ok(_) => Some(Reason::NotObject),
        Err(e) => Some(Reason::Invalid(e.to_string())),
    }
}

/// JSON-Datendatei laden (BOM erlaubt). `None` = fehlt oder unlesbar (dann beiseitegelegt und gemeldet).
pub fn load_json<T: for<'de> serde::Deserialize<'de>>(path: &Path) -> Option<T> {
    let Text::Ok(s) = read_text(path) else { return None };
    match serde_json::from_str(crate::state::strip_bom(&s)) {
        Ok(v) => Some(v),
        Err(e) => {
            quarantine(path, Reason::Invalid(e.to_string()));
            None
        }
    }
}

/// Gibt es im Datenordner Daten eines früheren Laufs (`state.json` oder `settings.json`)? Vor dem Laden fragen – das
/// Laden kann sie beiseitelegen.
pub fn had_data(dir: &Path) -> bool {
    dir.join("state.json").exists() || dir.join("settings.json").exists()
}

/// Datenbank vor dem Öffnen prüfen. `had_data` aus [`had_data`] (vor dem Laden der JSON-Dateien ermittelt).
/// * fehlt oder 0 Byte, obwohl es Daten gab → als möglicher Datenverlust gemeldet; geöffnet (neu angelegt) wird trotzdem.
/// * nicht lesbar oder keine SQLite-Datei → samt `-wal`/`-shm` beiseitegelegt und gemeldet.
///
/// Gibt `false` zurück, wenn die Datenbank in diesem Lauf nicht geöffnet werden darf (unlesbar und nicht beiseitezulegen).
pub fn check_db(path: &Path, had_data: bool) -> bool {
    let len = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if had_data {
                report(Problem { path: path.to_path_buf(), reason: Reason::DbMissing, moved_to: None, move_error: None });
            }
            return true;
        }
        Err(e) => return quarantine_with(path, Reason::Read(e.to_string()), DB_SIDECARS).is_some(),
    };
    if len == 0 {
        // 0 Byte, aber ein nicht leeres WAL: Die Daten stehen noch dort (SQLite spielt es beim Öffnen ein).
        let wal_len = std::fs::metadata(with_suffix(path, "-wal")).map(|m| m.len()).unwrap_or(0);
        if had_data && wal_len == 0 {
            report(Problem { path: path.to_path_buf(), reason: Reason::DbEmpty, moved_to: None, move_error: None });
        }
        return true;
    }
    let head = (|| -> std::io::Result<Vec<u8>> {
        use std::io::Read;
        let mut f = std::fs::File::open(path)?;
        let mut buf = Vec::with_capacity(16);
        f.by_ref().take(16).read_to_end(&mut buf)?;
        Ok(buf)
    })();
    match head {
        Ok(h) if h.as_slice() == SQLITE_HEADER => true,
        Ok(_) => quarantine_with(path, Reason::NotDatabase, DB_SIDECARS).is_some(),
        Err(e) => quarantine_with(path, Reason::Read(e.to_string()), DB_SIDECARS).is_some(),
    }
}

/// Gemeldete Probleme zu `path` (Tests laufen parallel und teilen die Liste: nur nachsehen, nichts abholen).
#[cfg(test)]
pub fn reported(path: &Path) -> Vec<Problem> {
    let k = key(path);
    HISTORY.lock().unwrap().iter().filter(|p| key(&p.path) == k).cloned().collect()
}

#[cfg(test)]
mod tests;
