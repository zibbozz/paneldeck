//! Hintergrund der Wissensdatenbank (Entscheidung 14): ein Faden für Importe und die Warteschlange der langsamen Schritte
//! (Bilder lesen, Einbettungen, Stichwörter/Fragen, Zusammenfassungen). Der Volltext steht sofort nach dem Import bereit;
//! die Warteschlange liegt in den Datenbanken und läuft nach einem Neustart weiter. Pausieren hält sie an, Abbrechen
//! leert sie für eine Datenbank. Die Oberfläche liest nie selbst aus den Dateien: sie bekommt eine Momentaufnahme
//! ([`Worker::status`]).

use super::embed::Target as EmbedTarget;
use super::extract::{self, Kind};
use super::models::{self, ModelTarget};
use super::registry::BaseInfo;
use super::store::{self, JobKind};
use crate::state::Lang;
use rusqlite::Connection;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Modelle und Schalter einer Datenbank (von der App aus den Einstellungen aufgelöst).
#[derive(Clone, Debug)]
pub struct BaseCfg {
    pub info: BaseInfo,
    /// Textmodell für die Extras (`None` = keins erreichbar: Extras warten).
    pub text: Option<ModelTarget>,
    /// Modell für Bilder (`None` = keins mit Bildverständnis: Bilder werden übersprungen und markiert).
    pub vision: Option<ModelTarget>,
}

/// Alles, was der Faden aus den Einstellungen braucht.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub bases: Vec<BaseCfg>,
    /// Einbettungsmodell und sein Kennzeichen.
    pub embedding: Option<(EmbedTarget, String)>,
    pub paused: bool,
    pub enabled: bool,
    pub lang: Option<Lang>,
}

/// Befehle der Oberfläche (werden vor dem nächsten langsamen Schritt ausgeführt).
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Import { base: String, paths: Vec<PathBuf> },
    RemoveDoc { base: String, doc: i64 },
    SetDocPrivate { base: String, doc: i64, private: bool },
    /// Neu einlesen (geänderte oder unterbrochene Datei).
    Reimport { base: String, doc: i64 },
    DeleteBase { base: String },
    /// Warteschlange der Datenbank leeren (laufender Schritt bricht ab).
    CancelBase { base: String },
    RetryFailed { base: String },
    /// Vektoren löschen und alle Abschnitte neu einbetten (nach einem Modellwechsel, Entscheidung 12).
    Rebuild { base: String },
    /// Fehlende Extras nachholen (nach dem Einschalten von Zusammenfassungen/Fragen).
    QueueExtras { base: String },
}

/// Zustand einer Datenbank für die Oberfläche.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BaseStatus {
    pub docs: Vec<store::Doc>,
    pub chunks: i64,
    pub vectors: i64,
    pub open: Vec<(JobKind, i64)>,
    pub failed: i64,
    pub embed_sig: String,
    pub size: u64,
    pub error: Option<String>,
}

impl BaseStatus {
    pub fn open_total(&self) -> i64 {
        self.open.iter().map(|(_, n)| n).sum()
    }
}

/// Momentaufnahme des Fadens.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub bases: HashMap<String, BaseStatus>,
    /// Was gerade läuft (für die Fortschrittszeile), z. B. „Importiere buch.pdf“.
    pub current: Option<(String, String)>,
    /// Wartende Importe (Dateien).
    pub importing: usize,
    /// Gemessene Sekunden je Einbettung (für die Zeitschätzung).
    pub secs_per_embedding: f32,
    /// Letzter Fehler je Datenbank (Import oder Schritt), für einen Hinweis.
    pub last_error: Option<(String, String)>,
    /// Wird an jeder Änderung hochgezählt (die Oberfläche zeichnet dann neu).
    pub generation: u64,
}

#[derive(Default)]
struct Shared {
    cfg: Config,
    cmds: VecDeque<Cmd>,
    status: Status,
    stop: bool,
    /// Abbruch des laufenden Schritts (Datenbank, Flag).
    current_cancel: Option<(String, Arc<AtomicBool>)>,
    dirty: std::collections::HashSet<String>,
}

pub struct Worker {
    shared: Arc<(Mutex<Shared>, Condvar)>,
    data: PathBuf,
}

/// Standard der Zeitschätzung, bevor gemessen wurde.
const DEFAULT_SECS_PER_EMBEDDING: f32 = 0.25;
/// Einbettungen je Schritt.
const EMBED_BATCH: usize = 16;

impl Worker {
    pub fn start(data: &Path, repaint: Arc<dyn Fn() + Send + Sync>) -> Worker {
        let shared = Arc::new((Mutex::new(Shared { status: Status { secs_per_embedding: DEFAULT_SECS_PER_EMBEDDING, ..Default::default() }, ..Default::default() }), Condvar::new()));
        let w = Worker { shared: shared.clone(), data: data.to_path_buf() };
        let data = data.to_path_buf();
        std::thread::Builder::new()
            .name("knowledge".into())
            .spawn(move || run(shared, data, repaint))
            .ok();
        w
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn data_dir(&self) -> &Path {
        &self.data
    }

    /// Neue Einstellungen (die App ruft das bei jeder Änderung; ohne Änderung passiert nichts Teures).
    pub fn configure(&self, cfg: Config) {
        let mut g = self.lock();
        let ids: Vec<String> = cfg.bases.iter().map(|b| b.info.id.clone()).collect();
        g.cfg = cfg;
        for id in ids {
            if !g.status.bases.contains_key(&id) {
                g.dirty.insert(id);
            }
        }
        drop(g);
        self.shared.1.notify_all();
    }

    pub fn send(&self, cmd: Cmd) {
        let mut g = self.lock();
        // Ein Abbruch wirkt sofort auf den laufenden Schritt derselben Datenbank.
        if let Cmd::CancelBase { base } | Cmd::DeleteBase { base } = &cmd {
            if let Some((b, c)) = &g.current_cancel {
                if b == base {
                    c.store(true, Ordering::SeqCst);
                }
            }
            g.cmds.retain(|c| !matches!(c, Cmd::Import { base: b, .. } if b == base));
        }
        g.cmds.push_back(cmd);
        drop(g);
        self.shared.1.notify_all();
    }

    pub fn status(&self) -> Status {
        self.lock().status.clone()
    }

    pub fn generation(&self) -> u64 {
        self.lock().status.generation
    }

    /// Faden beenden (beim Schließen der App); ein laufender Schritt bricht ab.
    pub fn stop(&self) {
        let mut g = self.lock();
        g.stop = true;
        if let Some((_, c)) = &g.current_cancel {
            c.store(true, Ordering::SeqCst);
        }
        drop(g);
        self.shared.1.notify_all();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Verbindungen je Datenbank (nur im Faden).
struct Conns {
    data: PathBuf,
    map: HashMap<String, Connection>,
}

impl Conns {
    fn get(&mut self, id: &str) -> Result<&Connection, String> {
        if !super::registry::valid_id(id) {
            return Err("invalid knowledge base id".into());
        }
        if !self.map.contains_key(id) {
            let p = super::dir(&self.data).join(format!("{id}.db"));
            let c = store::open(&p)?;
            self.map.insert(id.to_string(), c);
        }
        Ok(&self.map[id])
    }
}

fn run(shared: Arc<(Mutex<Shared>, Condvar)>, data: PathBuf, repaint: Arc<dyn Fn() + Send + Sync>) {
    let mut conns = Conns { data: data.clone(), map: HashMap::new() };
    let mut started = false;
    loop {
        // Befehl, Statusarbeit oder Schritt holen.
        let (cmd, cfg, dirty) = {
            let (m, _) = &*shared;
            let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
            if g.stop {
                return;
            }
            let dirty: Vec<String> = g.dirty.drain().collect();
            (g.cmds.pop_front(), g.cfg.clone(), dirty)
        };
        if !cfg.enabled {
            // Ausgeschaltet: nur warten (Befehle bleiben liegen, bis das Feature wieder an ist).
            wait(&shared, Duration::from_secs(2));
            continue;
        }
        let lang = cfg.lang.unwrap_or(Lang::En);
        if !started {
            started = true;
            // Nach einem Neustart: unterbrochene Importe kennzeichnen.
            for b in &cfg.bases {
                if let Ok(c) = conns.get(&b.info.id) {
                    let _ = c.execute("UPDATE docs SET status = 'failed', error = 'interrupted' WHERE status = 'importing'", []);
                }
                publish_base(&shared, &mut conns, &b.info.id, &repaint);
            }
        }
        for id in dirty {
            prepare_embeddings(&mut conns, &cfg, &id);
            publish_base(&shared, &mut conns, &id, &repaint);
        }
        if let Some(cmd) = cmd {
            handle(&shared, &mut conns, &cfg, cmd, lang, &repaint);
            continue;
        }
        if cfg.paused {
            wait(&shared, Duration::from_secs(5));
            continue;
        }
        // Nächster langsamer Schritt aus irgendeiner Datenbank.
        let mut did = false;
        for b in &cfg.bases {
            let kinds = allowed_kinds(b, &cfg);
            if kinds.is_empty() {
                continue;
            }
            let Ok(conn) = conns.get(&b.info.id) else { continue };
            let Some(job) = store::next_job(conn, &kinds) else { continue };
            let cancel = Arc::new(AtomicBool::new(false));
            set_current(&shared, Some((b.info.id.clone(), cancel.clone())), Some(step_label(job.kind, lang)), &repaint);
            let r = step(&shared, conn, b, &cfg, &job, &cancel, lang);
            set_current(&shared, None, None, &repaint);
            if let Err(e) = r {
                if cancel.load(Ordering::SeqCst) {
                    // Abgebrochen: der Schritt bleibt offen (außer die Datenbank wurde geleert).
                } else {
                    let _ = store::fail_job(conn, job.id, &e);
                    note_error(&shared, &b.info.id, &e);
                }
            }
            publish_base(&shared, &mut conns, &b.info.id, &repaint);
            did = true;
            break;
        }
        if !did {
            wait(&shared, Duration::from_secs(10));
        }
    }
}

fn wait(shared: &Arc<(Mutex<Shared>, Condvar)>, d: Duration) {
    let (m, cv) = &**shared;
    let g = m.lock().unwrap_or_else(|e| e.into_inner());
    if g.stop || !g.cmds.is_empty() || !g.dirty.is_empty() {
        return;
    }
    let _ = cv.wait_timeout(g, d);
}

/// Welche Schritte laufen können (Modelle vorhanden, Datenbank passt zum Einbettungsmodell).
fn allowed_kinds(b: &BaseCfg, cfg: &Config) -> Vec<JobKind> {
    let mut v = Vec::new();
    // Bilder: auch ohne Bildmodell abarbeiten (dann übersprungen und markiert).
    v.push(JobKind::Vision);
    if cfg.embedding.is_some() {
        v.push(JobKind::Embed);
    }
    if b.text.is_some() {
        v.push(JobKind::Extras);
        v.push(JobKind::Summary);
    }
    v
}

fn step_label(k: JobKind, lang: Lang) -> String {
    match k {
        JobKind::Vision => lang.t("Bilder lesen", "Reading images"),
        JobKind::Embed => lang.t("Einbetten", "Embedding"),
        JobKind::Extras => lang.t("Stichwörter und Fragen", "Keywords and questions"),
        JobKind::Summary => lang.t("Zusammenfassungen", "Summaries"),
    }
    .to_string()
}

fn set_current(shared: &Arc<(Mutex<Shared>, Condvar)>, cancel: Option<(String, Arc<AtomicBool>)>, label: Option<String>, repaint: &Arc<dyn Fn() + Send + Sync>) {
    let mut g = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    g.status.current = match (&cancel, label) {
        (Some((b, _)), Some(l)) => Some((b.clone(), l)),
        _ => None,
    };
    g.current_cancel = cancel;
    g.status.generation += 1;
    drop(g);
    repaint();
}

fn note_error(shared: &Arc<(Mutex<Shared>, Condvar)>, base: &str, e: &str) {
    let mut g = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    g.status.last_error = Some((base.to_string(), super::clean_text(e, 400)));
    g.status.generation += 1;
}

fn publish_base(shared: &Arc<(Mutex<Shared>, Condvar)>, conns: &mut Conns, id: &str, repaint: &Arc<dyn Fn() + Send + Sync>) {
    let st = match conns.get(id) {
        Ok(c) => {
            let (open, failed) = store::job_counts(c);
            BaseStatus {
                docs: store::docs(c).unwrap_or_default(),
                chunks: store::count_chunks(c),
                vectors: store::count_vectors(c),
                open,
                failed,
                embed_sig: store::meta_get(c, store::META_EMBED).unwrap_or_default(),
                size: store::file_size(&super::dir(&conns.data).join(format!("{id}.db"))),
                error: None,
            }
        }
        Err(e) => BaseStatus { error: Some(e), ..Default::default() },
    };
    let mut g = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    g.status.bases.insert(id.to_string(), st);
    g.status.generation += 1;
    drop(g);
    repaint();
}

/// Erstes Einbettungsmodell für eine Datenbank ohne Vektoren: Kennzeichen setzen und alles vormerken. Eine Datenbank mit
/// Vektoren eines anderen Modells wird nie still neu aufgebaut (Entscheidung 12: erst fragen) – das macht `Cmd::Rebuild`.
fn prepare_embeddings(conns: &mut Conns, cfg: &Config, id: &str) {
    let Some((_, sig)) = &cfg.embedding else { return };
    let Ok(c) = conns.get(id) else { return };
    let have = store::meta_get(c, store::META_EMBED).unwrap_or_default();
    if have.is_empty() && store::count_vectors(c) == 0 {
        let _ = store::meta_set(c, store::META_EMBED, sig);
        let _ = store::queue_all_embeddings(c);
    }
}

fn handle(shared: &Arc<(Mutex<Shared>, Condvar)>, conns: &mut Conns, cfg: &Config, cmd: Cmd, lang: Lang, repaint: &Arc<dyn Fn() + Send + Sync>) {
    match cmd {
        Cmd::Import { base, paths } => {
            let Some(b) = cfg.bases.iter().find(|b| b.info.id == base) else { return };
            let n = paths.len();
            for (i, p) in paths.into_iter().enumerate() {
                {
                    let mut g = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                    if g.stop {
                        return;
                    }
                    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    g.status.current = Some((base.clone(), format!("{} {} ({}/{})", lang.t("Importiere", "Importing"), name, i + 1, n)));
                    g.status.importing = n - i;
                    g.status.generation += 1;
                }
                repaint();
                let r = conns.get(&base).and_then(|c| import_one(c, b, cfg, &p, lang));
                if let Err(e) = r {
                    note_error(shared, &base, &format!("{}: {e}", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
                }
                publish_base(shared, conns, &base, repaint);
            }
            let mut g = shared.0.lock().unwrap_or_else(|e| e.into_inner());
            g.status.current = None;
            g.status.importing = 0;
            g.status.generation += 1;
        }
        Cmd::RemoveDoc { base, doc } => {
            if let Ok(c) = conns.get(&base) {
                let _ = store::remove_doc(c, doc);
            }
            publish_base(shared, conns, &base, repaint);
        }
        Cmd::SetDocPrivate { base, doc, private } => {
            if let Ok(c) = conns.get(&base) {
                let _ = store::set_doc_private(c, doc, private);
            }
            publish_base(shared, conns, &base, repaint);
        }
        Cmd::Reimport { base, doc } => {
            let path = conns.get(&base).ok().and_then(|c| store::doc(c, doc)).map(|d| PathBuf::from(d.path));
            if let (Some(p), Ok(c)) = (path, conns.get(&base)) {
                let _ = store::remove_doc(c, doc);
                if let Some(b) = cfg.bases.iter().find(|b| b.info.id == base) {
                    if let Err(e) = import_one(c, b, cfg, &p, lang) {
                        note_error(shared, &base, &e);
                    }
                }
            }
            publish_base(shared, conns, &base, repaint);
        }
        Cmd::DeleteBase { base } => {
            conns.map.remove(&base);
            if super::registry::valid_id(&base) {
                let dir = super::dir(&conns.data);
                for ext in ["db", "db-journal", "db-wal", "db-shm"] {
                    let _ = std::fs::remove_file(dir.join(format!("{base}.{ext}")));
                }
            }
            let mut g = shared.0.lock().unwrap_or_else(|e| e.into_inner());
            g.status.bases.remove(&base);
            g.status.generation += 1;
            drop(g);
            repaint();
        }
        Cmd::CancelBase { base } => {
            if let Ok(c) = conns.get(&base) {
                let _ = store::clear_jobs(c, None);
                let _ = c.execute("DELETE FROM images", []);
            }
            publish_base(shared, conns, &base, repaint);
        }
        Cmd::RetryFailed { base } => {
            if let Ok(c) = conns.get(&base) {
                let _ = store::retry_failed(c);
            }
            publish_base(shared, conns, &base, repaint);
        }
        Cmd::Rebuild { base } => {
            if let (Ok(c), Some((_, sig))) = (conns.get(&base), &cfg.embedding) {
                let _ = store::clear_vectors(c);
                let _ = store::meta_set(c, store::META_EMBED, sig);
                let _ = store::queue_all_embeddings(c);
            }
            publish_base(shared, conns, &base, repaint);
        }
        Cmd::QueueExtras { base } => {
            if let (Ok(c), Some(b)) = (conns.get(&base), cfg.bases.iter().find(|b| b.info.id == base)) {
                let _ = queue_extras_all(c, &b.info);
            }
            publish_base(shared, conns, &base, repaint);
        }
    }
}

/// Extras für alle Abschnitte und Kapitel vormerken, die noch keine haben.
fn queue_extras_all(c: &Connection, info: &BaseInfo) -> Result<(), String> {
    store::clear_jobs(c, Some(JobKind::Extras))?;
    store::clear_jobs(c, Some(JobKind::Summary))?;
    if info.keywords || info.questions > 0 {
        c.execute("INSERT INTO jobs(kind, doc, target) SELECT 'extras', doc, id FROM chunks WHERE extra = '' AND kind = 'text' ORDER BY doc, seq", []).map_err(|e| e.to_string())?;
    }
    if info.summaries {
        for d in store::docs(c)? {
            for ch in store::chapters(c, d.id) {
                if store::summary(c, d.id, &ch).is_none() {
                    store::add_job(c, JobKind::Summary, d.id, None, Some(&ch))?;
                }
            }
        }
    }
    Ok(())
}

/// Pfad ohne die Vorsilbe `\\?\` von `canonicalize` (Anzeige und Vergleich).
pub fn plain_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

/// Eine Datei einlesen: Text sofort durchsuchbar, langsame Schritte in die Warteschlange.
pub fn import_one(c: &Connection, b: &BaseCfg, cfg: &Config, path: &Path, lang: Lang) -> Result<i64, String> {
    let kind = Kind::of(path).ok_or_else(|| lang.t("Dateiart wird nicht unterstützt (PDF, EPUB, TXT, MD, JPG, PNG).", "File type not supported (PDF, EPUB, TXT, MD, JPG, PNG).").to_string())?;
    // Pfad kanonisch (keine relativen Pfade, Verknüpfungen aufgelöst) – gespeichert wird nur der Verweis.
    let path = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    let m = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if !m.is_file() {
        return Err(lang.t("Keine Datei.", "Not a file.").into());
    }
    let shown = plain_path(&path);
    let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
    if let Some((old, size, mt)) = store::find_doc_by_path(c, &shown) {
        if size == m.len() as i64 && mt == mtime && store::doc(c, old).is_some_and(|d| d.status == "ready") {
            return Err(lang.t("Schon importiert (unverändert).", "Already imported (unchanged).").into());
        }
        store::remove_doc(c, old)?;
    }
    let title = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let doc = store::add_doc(c, &super::clean_text(&title, 200), kind.as_str(), &shown, m.len() as i64, mtime)?;
    let ex = match extract::extract(&path, kind) {
        Ok(e) => e,
        Err(e) => {
            store::set_doc_status(c, doc, "failed", Some(&super::clean_text(&e, 400)))?;
            return Err(e);
        }
    };
    store_extracted(c, doc, &b.info, cfg, ex)?;
    Ok(doc)
}

/// Gelesenes speichern (eine Transaktion): Abschnitte, Bilder, Schritte. Öffentlich für die Tests.
pub fn store_extracted(c: &Connection, doc: i64, info: &BaseInfo, cfg: &Config, ex: extract::Extracted) -> Result<(), String> {
    let tx = c.unchecked_transaction().map_err(|e| e.to_string())?;
    let title = ex.title.as_deref().map(|t| super::clean_text(t, 200));
    store::set_doc_info(&tx, doc, title.as_deref(), ex.lang.as_deref(), ex.pages.map(|p| p as i64))?;
    let pieces = super::chunk::chunk(&ex.blocks, info.chunk_tokens as usize, info.overlap_percent);
    let embed_ok = cfg.embedding.as_ref().is_some_and(|(_, sig)| store::meta_get(&tx, store::META_EMBED).is_none_or(|s| s.is_empty() || s == *sig));
    if embed_ok {
        if let Some((_, sig)) = &cfg.embedding {
            store::meta_set(&tx, store::META_EMBED, sig)?;
        }
    }
    let mut chapters: Vec<String> = Vec::new();
    for (seq, p) in pieces.iter().enumerate() {
        let id = store::insert_chunk(
            &tx,
            &store::Chunk { doc, seq: seq as i64, chapter: super::clean_text(&p.chapter, 200), page: p.page.map(i64::from), page_end: p.page_end.map(i64::from), kind: "text".into(), text: p.text.clone(), extra: String::new(), tokens: p.tokens as i64, ..Default::default() },
        )?;
        if embed_ok {
            store::add_job(&tx, JobKind::Embed, doc, Some(id), None)?;
        }
        if info.keywords || info.questions > 0 {
            store::add_job(&tx, JobKind::Extras, doc, Some(id), None)?;
        }
        if !chapters.contains(&p.chapter) {
            chapters.push(p.chapter.clone());
        }
    }
    if info.summaries {
        for ch in &chapters {
            store::add_job(&tx, JobKind::Summary, doc, None, Some(&super::clean_text(ch, 200)))?;
        }
    }
    for img in ex.images {
        let id = store::add_image(&tx, &store::Image { id: 0, doc, chapter: super::clean_text(&img.chapter, 200), page: img.page.map(i64::from), mime: img.mime, data: img.data, whole_page: img.whole_page })?;
        store::add_job(&tx, JobKind::Vision, doc, Some(id), None)?;
    }
    if ex.images_dropped > 0 {
        store::add_skipped_images(&tx, doc, ex.images_dropped as i64)?;
    }
    store::set_doc_status(&tx, doc, "ready", None)?;
    tx.commit().map_err(|e| e.to_string())
}

/// Ein langsamer Schritt.
fn step(shared: &Arc<(Mutex<Shared>, Condvar)>, c: &Connection, b: &BaseCfg, cfg: &Config, job: &store::Job, cancel: &Arc<AtomicBool>, lang: Lang) -> Result<(), String> {
    let doc_lang = store::doc(c, job.doc).and_then(|d| d.lang).unwrap_or_default();
    let lname = if doc_lang.is_empty() { "the language of the text".to_string() } else { extract::lang_name(&doc_lang).to_string() };
    match job.kind {
        JobKind::Embed => {
            let Some((target, sig)) = &cfg.embedding else { return Err("no embedding model".into()) };
            // Vektoren eines anderen Modells: nichts mischen.
            if store::meta_get(c, store::META_EMBED).is_some_and(|s| !s.is_empty() && s != *sig) {
                return Err(lang.t("Die Datenbank wurde mit einem anderen Einbettungsmodell aufgebaut – „Neu aufbauen“.", "The knowledge base was built with another embedding model – use “Rebuild”.").into());
            }
            // Bis zu EMBED_BATCH Abschnitte zugleich.
            let mut jobs = vec![job.clone()];
            if let Ok(mut st) = c.prepare("SELECT id, doc, target FROM jobs WHERE kind = 'embed' AND tries < 3 AND id <> ?1 ORDER BY id LIMIT ?2") {
                if let Ok(rows) = st.query_map(rusqlite::params![job.id, (EMBED_BATCH - 1) as i64], |r| Ok(store::Job { id: r.get(0)?, kind: JobKind::Embed, doc: r.get(1)?, target: r.get(2)?, chapter: None, tries: 0, error: None })) {
                    jobs.extend(rows.filter_map(Result::ok));
                }
            }
            let mut texts = Vec::new();
            let mut ids = Vec::new();
            for j in &jobs {
                match j.target.and_then(|t| store::chunk(c, t)) {
                    Some(ch) => {
                        // Titel und Kapitel helfen der Einbettung.
                        let title = store::doc(c, ch.doc).map(|d| d.title).unwrap_or_default();
                        texts.push(format!("{title} – {}\n{}", ch.chapter, ch.text));
                        ids.push((j.id, ch.id));
                    }
                    None => store::finish_job(c, j.id)?,
                }
            }
            let t0 = Instant::now();
            let vecs = super::embed::embed(target, &texts, cancel, lang)?;
            let per = t0.elapsed().as_secs_f32() / texts.len().max(1) as f32;
            {
                let mut g = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                g.status.secs_per_embedding = g.status.secs_per_embedding * 0.7 + per * 0.3;
            }
            let tx = c.unchecked_transaction().map_err(|e| e.to_string())?;
            for ((jid, cid), v) in ids.into_iter().zip(vecs) {
                store::set_vector(&tx, cid, &v)?;
                store::finish_job(&tx, jid)?;
            }
            tx.commit().map_err(|e| e.to_string())
        }
        JobKind::Extras => {
            let Some(text) = &b.text else { return Err("no text model".into()) };
            let Some(ch) = job.target.and_then(|t| store::chunk(c, t)) else { return store::finish_job(c, job.id) };
            let prompt = models::extras_prompt(&ch.text, b.info.questions, b.info.keywords, &lname);
            let answer = models::complete(text, models::SYSTEM, &prompt, None, 600, cancel, lang)?;
            let extra = models::parse_extras(&answer, b.info.questions);
            store::set_chunk_extra(c, ch.id, &extra)?;
            store::finish_job(c, job.id)
        }
        JobKind::Summary => {
            let Some(text) = &b.text else { return Err("no text model".into()) };
            let chapter = job.chapter.clone().unwrap_or_default();
            let mut body = String::new();
            for ch in store::chunks_of(c, job.doc).into_iter().filter(|x| x.chapter == chapter && x.kind == "text") {
                if crate::llm::estimate_tokens(&body) > 6000 {
                    break;
                }
                body.push_str(&ch.text);
                body.push_str("\n\n");
            }
            if body.trim().is_empty() {
                return store::finish_job(c, job.id);
            }
            let answer = models::complete(text, models::SYSTEM, &models::summary_prompt(&chapter, &body, &lname), None, 400, cancel, lang)?;
            store::set_summary(c, job.doc, &chapter, &super::clean_text(&answer, 4000))?;
            store::finish_job(c, job.id)
        }
        JobKind::Vision => {
            let Some(img) = job.target.and_then(|t| store::image(c, t)) else { return store::finish_job(c, job.id) };
            let skip = |c: &Connection| -> Result<(), String> {
                store::add_skipped_images(c, job.doc, 1)?;
                store::remove_image(c, img.id)?;
                store::finish_job(c, job.id)
            };
            // Ohne Modell mit Bildverständnis: überspringen und markieren (Entscheidung 13).
            let Some(v) = b.vision.as_ref().filter(|v| v.vision() != Some(false)) else { return skip(c) };
            let answer = match models::complete(v, models::SYSTEM, &models::vision_prompt(img.whole_page, &lname), Some((&img.mime, &img.data)), if img.whole_page { 2000 } else { 400 }, cancel, lang) {
                Ok(a) => a,
                Err(e) if job.tries >= 1 => {
                    // Zweiter Fehlschlag: das Modell kann das Bild vermutlich nicht lesen.
                    let _ = e;
                    return skip(c);
                }
                Err(e) => return Err(e),
            };
            let text = super::clean_text(&answer, 16 << 10);
            if text.trim().is_empty() {
                return skip(c);
            }
            let tx = c.unchecked_transaction().map_err(|e| e.to_string())?;
            let seq = store::next_seq(&tx, job.doc);
            let id = store::insert_chunk(
                &tx,
                &store::Chunk { doc: job.doc, seq, chapter: img.chapter.clone(), page: img.page, page_end: img.page, kind: if img.whole_page { "page_image".into() } else { "figure".into() }, tokens: crate::llm::estimate_tokens(&text) as i64, text, ..Default::default() },
            )?;
            if cfg.embedding.is_some() {
                store::add_job(&tx, JobKind::Embed, job.doc, Some(id), None)?;
            }
            if b.info.keywords || b.info.questions > 0 {
                store::add_job(&tx, JobKind::Extras, job.doc, Some(id), None)?;
            }
            store::remove_image(&tx, img.id)?;
            store::finish_job(&tx, job.id)?;
            tx.commit().map_err(|e| e.to_string())
        }
    }
}

/// Geschätzte Dauer, alle Abschnitte einer Datenbank neu einzubetten (Sekunden).
pub fn rebuild_estimate(chunks: i64, secs_per_embedding: f32) -> u64 {
    (chunks.max(0) as f32 * secs_per_embedding.max(0.01)).ceil() as u64
}

/// Interner Schalter für den Smoke-Test (`tools/smoke-mcp.ps1`): legt die Datenbank `name` an (falls es sie nicht gibt)
/// und liest eine Datei ein – ohne Modelle, also nur Volltext. Nicht Teil der Kommandozeile (keine öffentliche API); nur
/// bei beendetem Hub benutzen (er hält `bases.json` im Speicher).
pub const IMPORT_TEST_FLAG: &str = "--knowledge-import-test";

/// Siehe [`IMPORT_TEST_FLAG`]; liefert die Kennung der Datenbank.
pub fn import_for_test(data: &Path, name: &str, path: &Path) -> Result<String, String> {
    let mut reg = super::registry::Registry::load(data);
    let id = match reg.find(name) {
        Some(b) => b.id.clone(),
        None => reg.add(name),
    };
    reg.save(data)?;
    let info = reg.get(&id).cloned().ok_or("base missing")?;
    let c = store::open(&info.db_path(data))?;
    let b = BaseCfg { info, text: None, vision: None };
    let cfg = Config { bases: vec![b.clone()], ..Default::default() };
    import_one(&c, &b, &cfg, path, Lang::En)?;
    Ok(id)
}
