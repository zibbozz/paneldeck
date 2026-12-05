//! Komplett-Sicherung des Datenordners (#468) und ihre Wiederherstellung (#471). Kein egui.
//!
//! **Ort:** `<Wurzel>\<name>-<kurzhash>\<JJJJ-MM-TT_HHMMSS>[-pre-<version>|-pre-restore][-<n>]` – je Datenordner ein
//! Unterordner (`folder_name`, Hash wie `launch::dir_hash`) mit `source.txt` (Pfad des Datenordners). Die Wurzel ist
//! `%LOCALAPPDATA%\Paneldeck-Backups` (Linux `$XDG_DATA_HOME`/`~/.local/share`, macOS `~/Library/Application Support`)
//! oder der in `settings.json` → `data_backup.dir` gewählte Ordner. Grenzen und Aufräumen gelten nur für den eigenen
//! Unterordner – nie für Sicherungen eines anderen Datenordners.
//!
//! **Inhalt:** alles im Datenordner außer [`EXCLUDED`] (Sperre, IPC, Marker, `clipboard/`, `backups/`,
//! `llamacpp-work/`, `profiles/` – jede Profil-Instanz sichert sich selbst), Zwischendateien (`*.tmp`) und
//! Verknüpfungen (Symlinks/Junctions werden nie verfolgt). Die Datenbank wird mit `VACUUM INTO` kopiert (konsistent im
//! laufenden Betrieb), alle anderen Dateien einzeln (sie werden atomar geschrieben). Eine Sicherung entsteht erst in
//! `.<name>.partial` und wird am Ende umbenannt – eine halbe Sicherung ist nie in der Liste.
//!
//! **Arten:** täglich (behält `data_backup.keep`, Standard 7, 1–60), vor einem Update (`-pre-<version>`, die letzten 5;
//! auch die vom Installer 3.5.1 direkt in die Wurzel geschriebenen Ordner `JJJJ-MM-TT_HHMMSS-pre-<v>`, aber nur für
//! den Datenordner `paneldeck-data` neben der .exe – nur ihn sichert der Installer), vor einer Wiederherstellung
//! (`-pre-restore`, die letzten 5). Jede Sicherung hat `paneldeck-backup.json` (Art, Zeit, Version, Quelle,
//! Fingerabdruck); ist der Datenordner seit der letzten Sicherung unverändert (gleicher Fingerabdruck), entsteht
//! keine tägliche.
//!
//! **Wiederherstellen:** [`Store::prepare_restore`] sichert den aktuellen Stand (`-pre-restore`) und schreibt den
//! Marker `full-restore.pending`; beim nächsten Start spielt [`apply_pending_restore`] die Sicherung ein, bevor
//! irgendetwas geladen wird (aus `main.rs`, mit gehaltener Instanzsperre). [`KEPT`] bleibt dabei unberührt.
//!
//! Linux/macOS: Ordner 0700, Dateien 0600.

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Name des Wurzelordners neben den Benutzerdaten des Systems.
pub const ROOT_NAME: &str = "Paneldeck-Backups";
/// Im Unterordner je Datenordner: der Pfad des Datenordners (eine Zeile).
pub const SOURCE_FILE: &str = "source.txt";
/// In jeder Sicherung: Art, Zeit, Version, Quelle, Fingerabdruck (wird nie wiederhergestellt).
pub const META_FILE: &str = "paneldeck-backup.json";
/// Im Datenordner: vorgemerkte Wiederherstellung.
pub const RESTORE_MARKER: &str = "full-restore.pending";
const STAMP: &str = "%Y-%m-%d_%H%M%S";
const STAMP_LEN: usize = 17;
pub const KEEP_DEFAULT: u32 = 7;
pub const KEEP_RANGE: (u32, u32) = (1, 60);
pub const INTERVAL_DEFAULT: u32 = 24;
pub const INTERVAL_RANGE: (u32, u32) = (1, 720);
/// Sicherungen vor Updates (eigene und die des Installers zusammen).
pub const KEEP_PRE_UPDATE: usize = 5;
/// Sicherungen vor einer Wiederherstellung.
pub const KEEP_PRE_RESTORE: usize = 5;
const STAGING: &str = ".restore-staging";
const OLD: &str = ".restore-old";
/// Im Datenordner: Kopie eines anderen Datenordners, die beim nächsten Start eingespielt wird (#472, Übernahme).
pub const TAKEOVER_DIR: &str = ".takeover-source";

/// Einträge oben im Datenordner, die nie gesichert werden.
pub const EXCLUDED: &[&str] = &[
    "instance.lock",
    "ipc.json",
    "clipboard",
    "backups",
    "llamacpp-work",
    // Bildgenerierung (#483): Modelle nie (groß, jederzeit neu zu beschaffen), Arbeitsordner von sd-server nie.
    crate::imagegen::layout::DIR,
    crate::imagegen::runner::WORK_DIR,
    "profiles",
    "restore.pending",
    RESTORE_MARKER,
    crate::cleanup::PENDING_FILE,
    STAGING,
    OLD,
    TAKEOVER_DIR,
    ".probe",
];

/// Einträge oben im Datenordner, die eine Wiederherstellung nie anfasst (weder ersetzt noch löscht). Laut Entscheidung
/// `backups/`, `profiles/`, `instance.lock`, `ipc.json`; dazu die Arbeitsordner, die nie gesichert werden
/// (`clipboard/`, `llamacpp-work/`), und die Marker.
pub const KEPT: &[&str] = &[
    "backups",
    "profiles",
    "instance.lock",
    "ipc.json",
    "clipboard",
    "llamacpp-work",
    crate::imagegen::layout::DIR,
    crate::imagegen::runner::WORK_DIR,
    "restore.pending",
    RESTORE_MARKER,
    crate::cleanup::PENDING_FILE,
];

/// Datenbanken oben im Datenordner, die per `VACUUM INTO` gesichert werden (ihre Begleitdateien `-wal`/`-shm` nie):
/// `paneldeck.db` und die Galerie-Datenbank der Bildgenerierung (#483, immer gesichert).
const DATABASES: [&str; 2] = [crate::db::FILE, crate::imagegen::gallery::DB_FILE];

/// Bilder der Galerie (`gallery/`) mitsichern (#483, `image_gen.backup_gallery`, Standard aus). Die App setzt den Wert
/// beim Start und bei jeder Änderung der Einstellung.
static INCLUDE_GALLERY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_include_gallery(on: bool) {
    INCLUDE_GALLERY.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn include_gallery() -> bool {
    INCLUDE_GALLERY.load(std::sync::atomic::Ordering::Relaxed)
}

/// Ein Vorgang je Prozess zur Zeit (Zeitplan, „Jetzt sichern“, vor Update/Wiederherstellung).
static LOCK: Mutex<()> = Mutex::new(());

// ---------------------------------------------------------------------------------------------------------------------
// Einstellungen (`settings.json` → `data_backup`)

/// `settings.json` → `data_backup` (#468, seit 3.5.2). Alles optional, je Wert tolerant; fehlt = Standard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataBackupSettings {
    /// Tägliche Sicherung an (Standard: an). Sicherungen vor Updates/Wiederherstellungen hängen nicht daran.
    pub enabled: bool,
    /// Wurzelordner (leer = Standard, siehe [`default_root`]); darunter je Datenordner ein Unterordner.
    pub dir: String,
    /// Abstand in Stunden (Standard 24, 1–720).
    pub interval_hours: u32,
    /// Behaltene tägliche Sicherungen (Standard 7, 1–60).
    pub keep: u32,
}

impl Default for DataBackupSettings {
    fn default() -> Self {
        DataBackupSettings { enabled: true, dir: String::new(), interval_hours: INTERVAL_DEFAULT, keep: KEEP_DEFAULT }
    }
}

impl DataBackupSettings {
    pub fn from_value(v: &Value) -> DataBackupSettings {
        let d = DataBackupSettings::default();
        let Some(o) = v.as_object() else { return d };
        let num = |k: &str, def: u32, (lo, hi): (u32, u32)| o.get(k).and_then(Value::as_u64).map(|n| n.clamp(lo as u64, hi as u64) as u32).unwrap_or(def);
        DataBackupSettings {
            // Nur ein echtes `false` schaltet aus.
            enabled: o.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            dir: o.get("dir").and_then(Value::as_str).map(str::to_string).unwrap_or_default(),
            interval_hours: num("interval_hours", d.interval_hours, INTERVAL_RANGE),
            keep: num("keep", d.keep, KEEP_RANGE),
        }
    }

    /// `deserialize_with` für `Settings::data_backup`.
    pub fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<DataBackupSettings, D::Error> {
        let v = Value::deserialize(d)?;
        Ok(DataBackupSettings::from_value(&v))
    }

    pub fn is_default(&self) -> bool {
        *self == DataBackupSettings::default()
    }

    /// Werte in ihre Grenzen setzen (Oberfläche, handbearbeitete Datei).
    pub fn sanitize(&mut self) {
        self.interval_hours = self.interval_hours.clamp(INTERVAL_RANGE.0, INTERVAL_RANGE.1);
        self.keep = self.keep.clamp(KEEP_RANGE.0, KEEP_RANGE.1);
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Orte

/// Standard-Wurzel aus der Umgebung (`get` = Umgebungsvariable lesen; in Tests ersetzbar).
pub fn root_from_env(get: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let var = |k: &str| get(k).filter(|v| !v.trim().is_empty()).map(PathBuf::from);
    #[cfg(windows)]
    let base = var("LOCALAPPDATA").or_else(|| var("USERPROFILE").map(|h| h.join("AppData").join("Local")));
    #[cfg(target_os = "macos")]
    let base = var("HOME").map(|h| h.join("Library").join("Application Support"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = crate::paths::xdg_data_home(var("XDG_DATA_HOME"), var("HOME"));
    base.map(|b| b.join(ROOT_NAME))
}

/// Standard-Wurzel dieses Rechners: `%LOCALAPPDATA%\Paneldeck-Backups` (Linux `$XDG_DATA_HOME/Paneldeck-Backups`, Standard
/// `~/.local/share`; macOS `~/Library/Application Support/Paneldeck-Backups`). Hier legt auch der Installer seine
/// Sicherungen ab.
pub fn default_root() -> Option<PathBuf> {
    // Tests nie in die echte Ablage (sie geben ihre Wurzel immer selbst an).
    if cfg!(test) {
        return None;
    }
    root_from_env(&|k| std::env::var(k).ok())
}

/// Wurzel nach den Einstellungen: der gewählte Ordner, sonst der Standard.
pub fn root_for(s: &DataBackupSettings) -> Option<PathBuf> {
    let c = s.dir.trim();
    if c.is_empty() { default_root() } else { Some(PathBuf::from(c)) }
}

/// Name des Unterordners je Datenordner: `<letzter Teil des Pfads>-<8 Hex-Zeichen>` (Hash wie `launch::dir_hash`,
/// unabhängig von Groß-/Kleinschreibung und Trennern).
pub fn folder_name(data_dir: &Path) -> String {
    let last = data_dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut clean: String = last.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' }).take(40).collect();
    clean = clean.trim_matches('.').to_string();
    if clean.is_empty() {
        clean = "data".into();
    }
    format!("{clean}-{}", crate::launch::dir_hash(&data_dir.to_string_lossy()))
}

/// Ist `data_dir` der Datenordner, den der Installer sichert (`paneldeck-data` neben der .exe, ohne Profil)? Nur dann
/// gehören die Sicherungen des Installers oben in der Wurzel zu diesem Datenordner.
pub fn installer_backs_up(data_dir: &Path, exe_dir: Option<&Path>) -> bool {
    cfg!(windows) && exe_dir.is_some_and(|e| crate::launch::norm_path(&e.join("paneldeck-data").to_string_lossy()) == crate::launch::norm_path(&data_dir.to_string_lossy()))
}

// ---------------------------------------------------------------------------------------------------------------------
// Arten und Namen

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Tägliche (bzw. nach dem eingestellten Abstand) oder von Hand angestoßene Sicherung.
    Daily,
    /// Vor einem Update auf diese Version (`-pre-<version>`; auch die des Installers).
    PreUpdate(String),
    /// Vor einer Wiederherstellung (#471).
    PreRestore,
}

impl Kind {
    fn suffix(&self) -> String {
        match self {
            Kind::Daily => String::new(),
            Kind::PreUpdate(v) => format!("-pre-{v}"),
            Kind::PreRestore => "-pre-restore".into(),
        }
    }

    /// Kennung in `paneldeck-backup.json`.
    pub fn id(&self) -> &'static str {
        match self {
            Kind::Daily => "daily",
            Kind::PreUpdate(_) => "pre-update",
            Kind::PreRestore => "pre-restore",
        }
    }

    pub fn label(&self, lang: crate::state::Lang) -> String {
        match self {
            Kind::Daily => lang.t("Täglich", "Daily").into(),
            Kind::PreUpdate(v) => format!("{} {v}", lang.t("Vor Update auf", "Before update to")),
            Kind::PreRestore => lang.t("Vor Wiederherstellung", "Before restore").into(),
        }
    }
}

/// Eine Version für den Ordnernamen: beginnt mit einer Ziffer, nur `0-9A-Za-z.+-`, höchstens 40 Zeichen.
fn valid_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 40 && v.starts_with(|c: char| c.is_ascii_digit()) && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// `JJJJ-MM-TT_HHMMSS[-pre-<version>|-pre-restore][-<n>]` → Zeit und Art.
pub fn parse_name(name: &str) -> Option<(NaiveDateTime, Kind)> {
    if name.len() < STAMP_LEN || !name.is_char_boundary(STAMP_LEN) {
        return None;
    }
    let (stamp, rest) = name.split_at(STAMP_LEN);
    let time = NaiveDateTime::parse_from_str(stamp, STAMP).ok()?;
    if rest.is_empty() {
        return Some((time, Kind::Daily));
    }
    let rest = rest.strip_prefix('-')?;
    if all_digits(rest) {
        return Some((time, Kind::Daily));
    }
    let pre = rest.strip_prefix("pre-")?;
    if pre == "restore" || pre.strip_prefix("restore-").is_some_and(all_digits) {
        return Some((time, Kind::PreRestore));
    }
    // Zähler am Ende (`-2`) nur abtrennen, wenn davor eine Version stehen bleibt (`3.5.1-2` → 3.5.1).
    let v = match pre.rsplit_once('-') {
        Some((v, n)) if all_digits(n) && valid_version(v) && v.contains('.') => v,
        _ => pre,
    };
    valid_version(v).then(|| (time, Kind::PreUpdate(v.to_string())))
}

// ---------------------------------------------------------------------------------------------------------------------
// Beschreibung einer Sicherung

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub format: u32,
    pub kind: String,
    pub created: String,
    /// Paneldeck-Version, die die Sicherung angelegt hat.
    pub version: String,
    /// Bei `pre-update`: die Version, auf die aktualisiert wurde.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
    pub source: String,
    /// Fingerabdruck des Datenordners zum Zeitpunkt der Sicherung (Erkennung „unverändert“).
    pub fingerprint: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupInfo {
    pub path: PathBuf,
    pub kind: Kind,
    pub time: NaiveDateTime,
    /// Paneldeck-Version der gesicherten Daten (aus `paneldeck-backup.json`; fehlt bei Sicherungen des Installers).
    pub version: Option<String>,
    /// Größe in Bytes (nur mit `list(true)`, sonst 0).
    pub size: u64,
    /// Vom Installer oben in der Wurzel abgelegt (ohne Beschreibung).
    pub legacy: bool,
    pub fingerprint: Option<String>,
}

impl BackupInfo {
    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
    }
}

fn read_meta(dir: &Path) -> Option<Meta> {
    let t = std::fs::read_to_string(dir.join(META_FILE)).ok()?;
    serde_json::from_str(crate::state::strip_bom(&t)).ok()
}

/// Summe der Dateigrößen (Verknüpfungen werden nicht verfolgt).
pub fn tree_size(p: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else { return 0 };
    if m.file_type().is_symlink() {
        return 0;
    }
    if m.is_file() {
        return m.len();
    }
    std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| tree_size(&e.path())).sum()
}

fn is_real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && !is_reparse(&m))
}

#[cfg(windows)]
fn is_reparse(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT (Junction)
}

#[cfg(not(windows))]
fn is_reparse(_m: &std::fs::Metadata) -> bool {
    false
}

fn scan(dir: &Path, legacy: bool, sizes: bool) -> Vec<BackupInfo> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let (time, kind) = parse_name(&name)?;
            // Oben in der Wurzel liegen nur die Sicherungen des Installers vor Updates.
            if legacy && !matches!(kind, Kind::PreUpdate(_)) {
                return None;
            }
            let path = e.path();
            if !is_real_dir(&path) {
                return None;
            }
            let meta = read_meta(&path);
            Some(BackupInfo {
                size: if sizes { tree_size(&path) } else { 0 },
                version: meta.as_ref().map(|m| m.version.clone()).filter(|v| !v.is_empty()),
                fingerprint: meta.as_ref().map(|m| m.fingerprint.clone()).filter(|f| !f.is_empty()),
                legacy,
                path,
                kind,
                time,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// Ablage eines Datenordners

/// Die Sicherungen eines Datenordners.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Store {
    /// Wurzel (`Paneldeck-Backups` oder der gewählte Ordner).
    pub root: PathBuf,
    pub data_dir: PathBuf,
    /// Wurzel, in der die Sicherungen des Installers für diesen Datenordner liegen (nur `paneldeck-data` neben der .exe).
    pub legacy_root: Option<PathBuf>,
}

impl Store {
    // Schnittstelle für das Sichern vor Updates (#472); noch nicht überall benutzt.
    #[allow(dead_code)]
    pub fn new(root: PathBuf, data_dir: PathBuf) -> Store {
        Store { root, data_dir, legacy_root: None }
    }

    /// Ablage des laufenden Programms für `data_dir` nach den Einstellungen (`None`: keine Wurzel bestimmbar).
    pub fn for_app(data_dir: &Path, s: &DataBackupSettings) -> Option<Store> {
        let root = root_for(s)?;
        let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
        let legacy_root = if installer_backs_up(data_dir, exe_dir.as_deref()) { default_root() } else { None };
        Some(Store { root, data_dir: data_dir.to_path_buf(), legacy_root })
    }

    /// Unterordner dieses Datenordners.
    pub fn folder(&self) -> PathBuf {
        self.root.join(folder_name(&self.data_dir))
    }

    /// Alle Sicherungen dieses Datenordners, neueste zuerst; `sizes`: Größe berechnen (langsamer).
    pub fn list(&self, sizes: bool) -> Vec<BackupInfo> {
        let mut v = scan(&self.folder(), false, sizes);
        if let Some(l) = &self.legacy_root {
            v.extend(scan(l, true, sizes));
        }
        v.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| b.path.cmp(&a.path)));
        v
    }

    /// Neueste tägliche Sicherung.
    // Schnittstelle für das Sichern vor Updates (#472); noch nicht überall benutzt.
    #[allow(dead_code)]
    pub fn last_daily(&self) -> Option<NaiveDateTime> {
        self.list(false).into_iter().find(|b| b.kind == Kind::Daily).map(|b| b.time)
    }

    /// Sicherung anlegen (blockierend). Vor einem Update: `Kind::PreUpdate(<neue Version>)`.
    // Schnittstelle für das Sichern vor Updates (#472); noch nicht überall benutzt.
    #[allow(dead_code)]
    pub fn create(&self, kind: Kind) -> Result<BackupInfo, String> {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.create_locked(kind, &mut DigestCache::default())
    }

    /// Sicherung anlegen und danach aufräumen (`keep_daily` = behaltene tägliche).
    // Schnittstelle für das Sichern vor Updates (#472); noch nicht überall benutzt.
    #[allow(dead_code)]
    pub fn create_and_rotate(&self, kind: Kind, keep_daily: usize) -> Result<BackupInfo, String> {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let b = self.create_locked(kind, &mut DigestCache::default())?;
        self.rotate_locked(keep_daily);
        Ok(b)
    }

    fn create_locked(&self, kind: Kind, cache: &mut DigestCache) -> Result<BackupInfo, String> {
        if let Kind::PreUpdate(v) = &kind {
            if !valid_version(v) {
                return Err(format!("invalid version: {v}"));
            }
        }
        if !is_real_dir(&self.data_dir) {
            return Err(format!("{}: not a folder", self.data_dir.display()));
        }
        let folder = self.folder();
        mkdir_private_all(&self.root).map_err(|e| format!("{}: {e}", self.root.display()))?;
        mkdir_private_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let src = folder.join(SOURCE_FILE);
        if !src.exists() {
            write_private(&src, format!("{}\n", self.data_dir.display()).as_bytes()).map_err(|e| format!("{}: {e}", src.display()))?;
        }
        // Liegengebliebene halbe Sicherungen (Absturz) entfernen.
        for e in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with('.') && n.ends_with(".partial") && is_real_dir(&e.path()) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        let now = chrono::Local::now().naive_local();
        let base = format!("{}{}", now.format(STAMP), kind.suffix());
        let mut name = base.clone();
        let mut n = 2;
        while folder.join(&name).exists() || self.legacy_root.as_ref().is_some_and(|l| l.join(&name).exists()) {
            name = format!("{base}-{n}");
            n += 1;
        }
        let partial = folder.join(format!(".{name}.partial"));
        let mut run = || -> Result<String, String> {
            mkdir_private(&partial).map_err(|e| format!("{}: {e}", partial.display()))?;
            let fp = copy_data(&self.data_dir, &partial, &self.root, cache)?;
            let meta = Meta {
                format: 1,
                kind: kind.id().into(),
                created: now.format("%Y-%m-%dT%H:%M:%S").to_string(),
                version: env!("CARGO_PKG_VERSION").into(),
                target_version: if let Kind::PreUpdate(v) = &kind { Some(v.clone()) } else { None },
                source: self.data_dir.display().to_string(),
                fingerprint: fp.clone(),
            };
            let text = serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?;
            write_private(&partial.join(META_FILE), text.as_bytes()).map_err(|e| e.to_string())?;
            std::fs::rename(&partial, folder.join(&name)).map_err(|e| format!("{}: {e}", folder.join(&name).display()))?;
            Ok(fp)
        };
        match run() {
            Ok(fp) => {
                let path = folder.join(&name);
                Ok(BackupInfo { size: tree_size(&path), path, kind, time: now, version: Some(env!("CARGO_PKG_VERSION").into()), legacy: false, fingerprint: Some(fp) })
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&partial);
                Err(e)
            }
        }
    }

    /// Aufräumen: tägliche über `keep_daily` hinaus, vor Updates über 5, vor Wiederherstellungen über 5 (je die ältesten).
    /// Liefert die entfernten Ordner.
    pub fn rotate(&self, keep_daily: usize) -> Vec<PathBuf> {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.rotate_locked(keep_daily)
    }

    fn rotate_locked(&self, keep_daily: usize) -> Vec<PathBuf> {
        let (mut daily, mut pre_up, mut pre_re) = (0usize, 0usize, 0usize);
        let mut removed = Vec::new();
        for b in self.list(false) {
            let over = match b.kind {
                Kind::Daily => {
                    daily += 1;
                    daily > keep_daily
                }
                Kind::PreUpdate(_) => {
                    pre_up += 1;
                    pre_up > KEEP_PRE_UPDATE
                }
                Kind::PreRestore => {
                    pre_re += 1;
                    pre_re > KEEP_PRE_RESTORE
                }
            };
            // Nur echte Ordner direkt in der eigenen Ablage (bzw. der Wurzel des Installers) – nie einer Verknüpfung folgen.
            if over && is_real_dir(&b.path) && std::fs::remove_dir_all(&b.path).is_ok() {
                removed.push(b.path);
            }
        }
        removed
    }

    /// Wiederherstellung vorbereiten (blockierend, für die Oberfläche im Hintergrund): Sicherung prüfen, den aktuellen
    /// Stand sichern (`-pre-restore`), Marker schreiben. Danach muss Paneldeck neu starten.
    pub fn prepare_restore(&self, target: &Path) -> Result<BackupInfo, String> {
        check_backup(target)?;
        let pre = {
            let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let b = self.create_locked(Kind::PreRestore, &mut DigestCache::default())?;
            self.rotate_locked(usize::MAX);
            b
        };
        let marker = Marker { backup: target.display().to_string(), pre_restore: Some(pre.path.display().to_string()), takeover: None };
        let text = serde_json::to_string_pretty(&marker).map_err(|e| e.to_string())?;
        crate::state::write_atomic(&self.data_dir.join(RESTORE_MARKER), text.as_bytes()).map_err(|e| e.to_string())?;
        Ok(pre)
    }

    /// Übernahme eines anderen Datenordners vorbereiten (#472, blockierend): `source` wird nach `<Datenordner>\.takeover-source`
    /// KOPIERT (Datenbank per `VACUUM INTO`, ohne Sperre, IPC, `backups/`, `profiles/` usw. wie bei einer Sicherung; das
    /// Original bleibt unverändert). Hat der eigene Datenordner schon Inhalt, wird er vorher gesichert (`-pre-restore`;
    /// scheitert das, ändert sich nichts). Dann steht der Marker, und beim nächsten Start ersetzt [`apply_pending_restore`]
    /// den Inhalt durch die Kopie und löscht sie. Liefert die Sicherung des bisherigen Stands, falls es eine gab.
    pub fn prepare_takeover(&self, source: &Path) -> Result<Option<BackupInfo>, String> {
        if !is_real_dir(source) || !crate::takeover::has_data(source) {
            return Err(format!("{}: {}", source.display(), crate::state::t("keine Paneldeck-Daten", "no Paneldeck data")));
        }
        if crate::takeover::inside(source, &self.data_dir) || crate::takeover::inside(&self.data_dir, source) {
            return Err(format!("{}: {}", source.display(), crate::state::t("ist der eigene Datenordner", "is the own data folder")));
        }
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let staging = self.data_dir.join(TAKEOVER_DIR);
        if std::fs::symlink_metadata(&staging).is_ok() {
            std::fs::remove_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
        }
        let mut cache = DigestCache::default();
        let run = |cache: &mut DigestCache| -> Result<Option<BackupInfo>, String> {
            mkdir_private(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
            let fp = copy_data(source, &staging, &self.root, cache)?;
            let meta = Meta {
                format: 1,
                kind: "takeover".into(),
                created: chrono::Local::now().naive_local().format("%Y-%m-%dT%H:%M:%S").to_string(),
                version: env!("CARGO_PKG_VERSION").into(),
                target_version: None,
                source: source.display().to_string(),
                fingerprint: fp,
            };
            let text = serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?;
            write_private(&staging.join(META_FILE), text.as_bytes()).map_err(|e| e.to_string())?;
            // Eigener Inhalt (alles, was eine Sicherung erfassen würde) → vorher sichern.
            let pre = if entries(&self.data_dir, &self.root).is_empty() {
                None
            } else {
                let b = self.create_locked(Kind::PreRestore, cache)?;
                self.rotate_locked(usize::MAX);
                Some(b)
            };
            let marker = Marker {
                backup: staging.display().to_string(),
                pre_restore: pre.as_ref().map(|b| b.path.display().to_string()),
                takeover: Some(source.display().to_string()),
            };
            let text = serde_json::to_string_pretty(&marker).map_err(|e| e.to_string())?;
            crate::state::write_atomic(&self.data_dir.join(RESTORE_MARKER), text.as_bytes()).map_err(|e| e.to_string())?;
            Ok(pre)
        };
        let r = run(&mut cache);
        if r.is_err() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        r
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Kopieren und Fingerabdruck

/// Wird dieser Eintrag (Pfad relativ zum Datenordner, Teile) nie gesichert?
fn excluded(rel: &[String]) -> bool {
    let Some(last) = rel.last() else { return true };
    if last.ends_with(".tmp") || last.ends_with(".partial") {
        return true;
    }
    if rel.len() == 1 {
        let n = last.as_str();
        if EXCLUDED.iter().any(|x| x.eq_ignore_ascii_case(n)) {
            return true;
        }
        if n.eq_ignore_ascii_case(crate::imagegen::gallery::DIR) && !include_gallery() {
            return true;
        }
        // Datenbanken: nur die Datei selbst (per VACUUM INTO), nie ihre Begleitdateien.
        if DATABASES.iter().any(|db| n.len() > db.len() && n.get(..db.len()).is_some_and(|p| p.eq_ignore_ascii_case(db))) {
            return true;
        }
    }
    false
}

enum EntryKind {
    Dir,
    File,
    Db,
}

struct Entry {
    rel: String,
    path: PathBuf,
    kind: EntryKind,
}

/// Was gesichert wird, sortiert nach relativem Pfad. `root` (die Ablage) wird nie betreten, falls sie im Datenordner liegt.
fn entries(data_dir: &Path, root: &Path) -> Vec<Entry> {
    fn walk(dir: &Path, rel: &mut Vec<String>, root: &Path, data: &Path, out: &mut Vec<Entry>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            rel.push(name);
            let path = e.path();
            // Wissensdatenbanken (#458) nur mit ihrem Schalter „In die Sicherung“ (Standard aus).
            if !excluded(rel) && !crate::knowledge::registry::backup_excluded(data, rel) && !same_path(&path, root) {
                if let Ok(m) = std::fs::symlink_metadata(&path) {
                    let link = m.file_type().is_symlink() || is_reparse(&m);
                    let key = rel.join("/");
                    if link {
                        // Verknüpfungen werden nie verfolgt.
                    } else if m.is_dir() {
                        out.push(Entry { rel: key, path: path.clone(), kind: EntryKind::Dir });
                        walk(&path, rel, root, data, out);
                    } else if m.is_file() {
                        let kb = rel.len() == 2 && rel[0].eq_ignore_ascii_case(crate::knowledge::DIR) && rel[1].to_ascii_lowercase().ends_with(".db");
                        let db = (rel.len() == 1 && DATABASES.iter().any(|d| rel[0].eq_ignore_ascii_case(d))) || kb;
                        out.push(Entry { rel: key, path, kind: if db { EntryKind::Db } else { EntryKind::File } });
                    }
                }
            }
            rel.pop();
        }
    }
    let mut out = Vec::new();
    walk(data_dir, &mut Vec::new(), root, data_dir, &mut out);
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
    crate::launch::norm_path(&a.to_string_lossy()) == crate::launch::norm_path(&b.to_string_lossy())
}

/// FNV-1a 64 Bit.
#[derive(Clone, Copy)]
struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
    fn feed(&mut self, b: &[u8]) {
        for x in b {
            self.0 ^= *x as u64;
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

fn stamp(m: &std::fs::Metadata) -> (u64, u128) {
    let t = m.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    (m.len(), t)
}

/// Prüfsumme der Datenbank: Größe und Zeit von `paneldeck.db` und `-wal` (der Inhalt ändert sich nur durch Schreiben).
/// Ein leeres `-wal` zählt nicht: Schon das Lesen (auch `VACUUM INTO`) legt es an, ohne dass sich etwas ändert.
fn db_digest(db: &Path) -> u64 {
    let mut h = Fnv::new();
    for (i, p) in [db.to_path_buf(), PathBuf::from(format!("{}-wal", db.display()))].into_iter().enumerate() {
        if let Ok(m) = std::fs::metadata(&p) {
            if i == 1 && m.len() == 0 {
                continue;
            }
            let (l, t) = stamp(&m);
            h.feed(format!("{l}:{t};").as_bytes());
        }
    }
    h.0
}

/// Zwischenspeicher der Inhalts-Prüfsummen (Pfad → Größe, Zeit, Prüfsumme): nur geänderte Dateien werden neu gelesen.
#[derive(Default)]
pub struct DigestCache(HashMap<PathBuf, (u64, u128, u64)>);

impl DigestCache {
    fn file(&mut self, p: &Path) -> Option<u64> {
        let m = std::fs::metadata(p).ok()?;
        let (l, t) = stamp(&m);
        if let Some((cl, ct, h)) = self.0.get(p) {
            if *cl == l && *ct == t {
                return Some(*h);
            }
        }
        let mut f = std::fs::File::open(p).ok()?;
        let mut h = Fnv::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = f.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            h.feed(&buf[..n]);
        }
        self.0.insert(p.to_path_buf(), (l, t, h.0));
        Some(h.0)
    }
}

fn combine(parts: &[(String, u64)]) -> String {
    let mut h = Fnv::new();
    for (rel, d) in parts {
        h.feed(rel.as_bytes());
        h.feed(&[0]);
        h.feed(&d.to_le_bytes());
    }
    format!("{:016x}", h.0)
}

/// Fingerabdruck des Datenordners (was gesichert würde): Pfade und Inhalte, bei der Datenbank Größe und Zeit.
pub fn fingerprint(data_dir: &Path, root: &Path, cache: &mut DigestCache) -> String {
    let parts: Vec<(String, u64)> = entries(data_dir, root)
        .into_iter()
        .map(|e| {
            let d = match e.kind {
                EntryKind::Dir => 0,
                EntryKind::Db => db_digest(&e.path),
                EntryKind::File => cache.file(&e.path).unwrap_or(0),
            };
            (e.rel, d)
        })
        .collect();
    combine(&parts)
}

/// Datenordner nach `dest` kopieren; liefert den Fingerabdruck des Kopierten.
fn copy_data(data_dir: &Path, dest: &Path, root: &Path, cache: &mut DigestCache) -> Result<String, String> {
    let mut parts = Vec::new();
    for e in entries(data_dir, root) {
        let target = dest.join(e.rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let d = match e.kind {
            EntryKind::Dir => {
                mkdir_private(&target).map_err(|x| format!("{}: {x}", target.display()))?;
                0
            }
            EntryKind::File => copy_file_hashed(&e.path, &target, cache).map_err(|x| format!("{}: {x}", e.path.display()))?,
            EntryKind::Db => {
                let d = db_digest(&e.path);
                vacuum_into(&e.path, &target)?;
                d
            }
        };
        parts.push((e.rel, d));
    }
    Ok(combine(&parts))
}

fn copy_file_hashed(src: &Path, dst: &Path, cache: &mut DigestCache) -> std::io::Result<u64> {
    let m = std::fs::metadata(src)?;
    let (l, t) = stamp(&m);
    let mut f = std::fs::File::open(src)?;
    let mut out = create_private(dst)?;
    let mut h = Fnv::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.feed(&buf[..n]);
        out.write_all(&buf[..n])?;
    }
    out.flush()?;
    cache.0.insert(src.to_path_buf(), (l, t, h.0));
    Ok(h.0)
}

fn vacuum_into(db: &Path, dest: &Path) -> Result<(), String> {
    use rusqlite::{Connection, OpenFlags};
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| format!("{}: {e}", db.display()))?;
    conn.busy_timeout(Duration::from_secs(10)).map_err(|e| e.to_string())?;
    conn.execute("VACUUM INTO ?1", [dest.to_string_lossy().as_ref()]).map_err(|e| format!("{}: {e}", db.display()))?;
    set_private_file(dest);
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------------
// Rechte (Linux/macOS: Ordner 0700, Dateien 0600)

fn mkdir_private(p: &Path) -> std::io::Result<()> {
    match std::fs::create_dir(p) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && p.is_dir() => {}
        Err(e) => return Err(e),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn mkdir_private_all(p: &Path) -> std::io::Result<()> {
    if !p.is_dir() {
        std::fs::create_dir_all(p)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(p).is_ok_and(|m| m.permissions().mode() & 0o077 != 0) {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

fn create_private(p: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(p)
}

fn write_private(p: &Path, data: &[u8]) -> std::io::Result<()> {
    let _ = std::fs::remove_file(p);
    let mut f = create_private(p)?;
    f.write_all(data)
}

fn set_private_file(_p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(_p, std::fs::Permissions::from_mode(0o600));
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Zeitplan

/// Ist eine tägliche Sicherung fällig? Ohne bisherige sofort; eine Zeit in der Zukunft (Uhr zurückgestellt) zählt wie
/// keine. Mehrere verpasste Abstände ergeben eine Sicherung.
pub fn due(last: Option<NaiveDateTime>, interval_hours: u32, now: NaiveDateTime) -> bool {
    match last {
        None => true,
        Some(l) if l > now + chrono::Duration::hours(1) => true,
        Some(l) => now.signed_duration_since(l) >= chrono::Duration::hours(interval_hours.max(1) as i64),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Off,
    NotDue,
    /// Fällig, aber seit der letzten Sicherung nichts geändert.
    Unchanged,
    Created(BackupInfo),
    Failed(String),
}

/// Ein Schritt des Zeitplans (jede Minute und beim Start).
pub fn scheduled_step(store: &Store, cfg: &DataBackupSettings, now: NaiveDateTime, cache: &mut DigestCache) -> Outcome {
    if !cfg.enabled {
        return Outcome::Off;
    }
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let list = store.list(false);
    let last_daily = list.iter().find(|b| b.kind == Kind::Daily).map(|b| b.time);
    if !due(last_daily, cfg.interval_hours, now) {
        return Outcome::NotDue;
    }
    let newest = list.iter().filter(|b| !b.legacy).find_map(|b| b.fingerprint.clone());
    if newest.is_some_and(|f| f == fingerprint(&store.data_dir, &store.root, cache)) {
        return Outcome::Unchanged;
    }
    match store.create_locked(Kind::Daily, cache) {
        Ok(b) => {
            store.rotate_locked(cfg.keep as usize);
            Outcome::Created(b)
        }
        Err(e) => Outcome::Failed(e),
    }
}

/// Ergebnis des Hintergrund-Fadens für die Oberfläche.
#[derive(Clone, Debug)]
pub enum Event {
    Created(BackupInfo),
    Failed(String),
}

struct Shared {
    plan: Mutex<(Store, DataBackupSettings)>,
    now: AtomicBool,
    busy: AtomicBool,
    stop: AtomicBool,
}

/// Hintergrund-Faden: holt beim Start nach, prüft dann jede Minute, „Jetzt sichern“ sofort.
pub struct Scheduler {
    shared: Arc<Shared>,
    rx: mpsc::Receiver<Event>,
}

impl Scheduler {
    pub fn start(store: Store, cfg: DataBackupSettings) -> Scheduler {
        let shared = Arc::new(Shared { plan: Mutex::new((store, cfg)), now: AtomicBool::new(false), busy: AtomicBool::new(false), stop: AtomicBool::new(false) });
        let (tx, rx) = mpsc::channel();
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("full-backup".into())
            .spawn(move || {
                let mut cache = DigestCache::default();
                let mut next = Instant::now();
                let mut first = true;
                while !sh.stop.load(Ordering::SeqCst) {
                    let manual = sh.now.swap(false, Ordering::SeqCst);
                    if manual || Instant::now() >= next {
                        let (store, cfg) = sh.plan.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        sh.busy.store(true, Ordering::SeqCst);
                        if first {
                            // Auch Sicherungen des Installers vor Updates auf ihre Grenze bringen.
                            store.rotate(cfg.keep as usize);
                            first = false;
                        }
                        let out = if manual {
                            let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
                            match store.create_locked(Kind::Daily, &mut cache) {
                                Ok(b) => {
                                    store.rotate_locked(cfg.keep as usize);
                                    Outcome::Created(b)
                                }
                                Err(e) => Outcome::Failed(e),
                            }
                        } else {
                            scheduled_step(&store, &cfg, chrono::Local::now().naive_local(), &mut cache)
                        };
                        sh.busy.store(false, Ordering::SeqCst);
                        let ev = match out {
                            Outcome::Created(b) => Some(Event::Created(b)),
                            Outcome::Failed(e) => Some(Event::Failed(e)),
                            _ => None,
                        };
                        if let Some(ev) = ev {
                            if tx.send(ev).is_err() {
                                break;
                            }
                        }
                        next = Instant::now() + Duration::from_secs(60);
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            })
            .ok();
        Scheduler { shared, rx }
    }

    /// Neue Einstellungen bzw. Ablage (gilt ab der nächsten Prüfung).
    pub fn set(&self, store: Store, cfg: DataBackupSettings) {
        *self.shared.plan.lock().unwrap_or_else(|e| e.into_inner()) = (store, cfg);
    }

    pub fn back_up_now(&self) {
        self.shared.now.store(true, Ordering::SeqCst);
    }

    pub fn busy(&self) -> bool {
        self.shared.busy.load(Ordering::SeqCst) || self.shared.now.load(Ordering::SeqCst)
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }
}

/// Liste im Hintergrund (mit Größen).
pub fn list_async(store: Store) -> mpsc::Receiver<Vec<BackupInfo>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(store.list(true));
    });
    rx
}

// ---------------------------------------------------------------------------------------------------------------------
// Wiederherstellen

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Marker {
    backup: String,
    #[serde(default)]
    pre_restore: Option<String>,
    /// Übernahme (#472): Ordner, aus dem die Kopie stammt. `backup` ist dann `<Datenordner>\.takeover-source` und wird nach
    /// dem Einspielen gelöscht.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    takeover: Option<String>,
}

/// Ergebnis einer beim Start eingespielten Wiederherstellung.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreReport {
    pub backup: PathBuf,
    pub pre_restore: Option<PathBuf>,
    /// Übernahme aus einem anderen Datenordner (#472): dessen Pfad.
    pub takeover: Option<PathBuf>,
}

/// Ergebnis des Starts (aus `main.rs`), für den Hinweis in der Oberfläche.
pub static RESTORED: OnceLock<Result<RestoreReport, String>> = OnceLock::new();

/// Ist das eine brauchbare Komplett-Sicherung? Ein echter Ordner mit Beschreibung oder mindestens einer Datendatei; eine
/// enthaltene Datenbank muss intakt sein.
pub fn check_backup(dir: &Path) -> Result<(), String> {
    if !is_real_dir(dir) {
        return Err(format!("{}: not a backup folder", dir.display()));
    }
    let known = [META_FILE, "settings.json", "state.json", crate::db::FILE];
    if !known.iter().any(|f| dir.join(f).is_file()) {
        return Err(format!("{}: not a Paneldeck backup", dir.display()));
    }
    let db = dir.join(crate::db::FILE);
    if db.is_file() {
        let c = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| format!("{}: {e}", db.display()))?;
        let r: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).map_err(|e| format!("{}: {e}", db.display()))?;
        if r != "ok" {
            return Err(format!("{}: {r}", db.display()));
        }
    }
    Ok(())
}

/// Wird dieser Eintrag (oben in einer Sicherung) nie zurückgespielt?
fn restore_skips(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    KEPT.iter().any(|k| k.eq_ignore_ascii_case(&n))
        || n == META_FILE
        || n == STAGING
        || n == OLD
        || n.ends_with(".tmp")
        || n.ends_with(".partial")
        || DATABASES.iter().any(|db| n == format!("{db}-shm"))
}

/// Vorgemerkte Wiederherstellung einspielen (vor allem anderen beim Start, mit gehaltener Instanzsperre). `None`, wenn
/// nichts vorgemerkt ist. Der Marker wird zuerst entfernt (ein Fehler wiederholt sich nicht bei jedem Start).
pub fn apply_pending_restore(data_dir: &Path) -> Option<Result<RestoreReport, String>> {
    let marker = data_dir.join(RESTORE_MARKER);
    let text = std::fs::read_to_string(&marker).ok()?;
    let _ = std::fs::remove_file(&marker);
    let m: Marker = match serde_json::from_str(crate::state::strip_bom(&text)) {
        Ok(m) => m,
        Err(e) => return Some(Err(format!("{RESTORE_MARKER}: {e}"))),
    };
    let backup = PathBuf::from(&m.backup);
    let pre = m.pre_restore.as_ref().map(PathBuf::from);
    let takeover = m.takeover.as_ref().map(PathBuf::from);
    let run = || -> Result<(), String> {
        check_backup(&backup)?;
        let mut protect = vec![backup.clone()];
        protect.extend(pre.clone());
        restore_into(data_dir, &backup, &protect)
    };
    let r = run();
    // Die Kopie einer Übernahme ist verbraucht (bei einem Fehler ebenso: das Original liegt ja noch an seinem Ort). Nur genau
    // dieser Ordner im eigenen Datenordner wird gelöscht.
    let staging = data_dir.join(TAKEOVER_DIR);
    if takeover.is_some() && same_path(&backup, &staging) && is_real_dir(&staging) {
        let _ = std::fs::remove_dir_all(&staging);
    }
    Some(r.map(|()| RestoreReport { backup, pre_restore: pre, takeover }))
}

/// Inhalt des Datenordners durch `backup` ersetzen. [`KEPT`] und Einträge, in denen ein Pfad aus `protect` liegt, bleiben.
/// Erst wird alles neben den Datenordner kopiert (scheitert das, bleibt alles, wie es war), dann der alte Inhalt
/// beiseitegelegt und der neue eingesetzt; scheitert ein Umbenennen, wird zurückgetauscht.
fn restore_into(data_dir: &Path, backup: &Path, protect: &[PathBuf]) -> Result<(), String> {
    let staging = data_dir.join(STAGING);
    let old = data_dir.join(OLD);
    for d in [&staging, &old] {
        if std::fs::symlink_metadata(d).is_ok() {
            std::fs::remove_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
    }
    let protected = |p: &Path| protect.iter().any(|x| crate::launch::norm_path(&x.to_string_lossy()).starts_with(&crate::launch::norm_path(&p.to_string_lossy())));
    // 1. Sicherung neben den Datenordner kopieren.
    mkdir_private(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    let copy = || -> Result<(), String> {
        for e in std::fs::read_dir(backup).map_err(|e| format!("{}: {e}", backup.display()))?.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if restore_skips(&name) || protected(&data_dir.join(&name)) {
                continue;
            }
            copy_tree(&e.path(), &staging.join(&name)).map_err(|x| format!("{}: {x}", e.path().display()))?;
        }
        Ok(())
    };
    if let Err(e) = copy() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    // 2. Bisherigen Inhalt beiseitelegen.
    if let Err(e) = mkdir_private(&old) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("{}: {e}", old.display()));
    }
    let mut moved: Vec<String> = Vec::new();
    let undo_moved = |moved: &[String]| {
        for n in moved.iter().rev() {
            let _ = std::fs::rename(old.join(n), data_dir.join(n));
        }
    };
    let current: Vec<String> = std::fs::read_dir(data_dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    // Sicherung ohne Galerie-Bilder (Standard, #483): die vorhandenen Bilder bleiben.
    let keep_gallery = !is_real_dir(&backup.join(crate::imagegen::gallery::DIR));
    for n in current {
        let lower = n.to_ascii_lowercase();
        if KEPT.iter().any(|k| k.eq_ignore_ascii_case(&lower)) || lower == STAGING || lower == OLD || protected(&data_dir.join(&n)) || (keep_gallery && lower == crate::imagegen::gallery::DIR) {
            continue;
        }
        if let Err(e) = std::fs::rename(data_dir.join(&n), old.join(&n)) {
            undo_moved(&moved);
            let _ = std::fs::remove_dir_all(&staging);
            let _ = std::fs::remove_dir(&old);
            return Err(format!("{}: {e}", data_dir.join(&n).display()));
        }
        moved.push(n);
    }
    // 3. Neuen Inhalt einsetzen.
    let mut placed: Vec<String> = Vec::new();
    let staged: Vec<String> = std::fs::read_dir(&staging).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    for n in staged {
        if let Err(e) = std::fs::rename(staging.join(&n), data_dir.join(&n)) {
            for p in &placed {
                let t = data_dir.join(p);
                if is_real_dir(&t) {
                    let _ = std::fs::remove_dir_all(&t);
                } else {
                    let _ = std::fs::remove_file(&t);
                }
            }
            undo_moved(&moved);
            let _ = std::fs::remove_dir_all(&staging);
            let _ = std::fs::remove_dir(&old);
            return Err(format!("{}: {e}", data_dir.join(&n).display()));
        }
        placed.push(n);
    }
    let _ = std::fs::remove_dir_all(&staging);
    // Der alte Stand liegt in der Sicherung vor der Wiederherstellung; was sich nicht löschen lässt, bleibt bis zum nächsten Mal.
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    let m = std::fs::symlink_metadata(src)?;
    if m.file_type().is_symlink() || is_reparse(&m) {
        return Ok(());
    }
    if m.is_dir() {
        mkdir_private(dst)?;
        for e in std::fs::read_dir(src)?.flatten() {
            copy_tree(&e.path(), &dst.join(e.file_name()))?;
        }
        return Ok(());
    }
    let mut f = std::fs::File::open(src)?;
    let mut out = create_private(dst)?;
    std::io::copy(&mut f, &mut out)?;
    out.flush()
}

#[cfg(test)]
#[path = "full_backup_tests.rs"]
mod tests;
