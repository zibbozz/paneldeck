//! PDF-Werkzeuge (#524): Umwandeln, Komprimieren, Schützen/Entsperren, Vergleichen, OCR, Zusammenfügen ([`merge`]) und
//! Stapel (Teil 1) sowie
//! Schwärzen ([`redact`]) und digitale Signatur ([`sign`], PAdES B-B, offline) (Teil 2).
//!
//! **Reine Funktionen ohne egui:** Eingabedatei(en) + Optionen → Ausgabedatei(en) + Bericht. Die Oberfläche
//! (`app/pdf_tools_ui.rs`) startet sie nie selbst, sondern über den Helferprozess ([`worker`]): PDFs sind feindliche
//! Eingaben, ein Absturz (Release: `panic = "abort"`) oder ein Speicherfresser trifft so nur diesen Prozess.
//!
//! Abhängigkeiten: nur `lopdf`, `pdf-extract`, `image`, `ttf-parser`/`subsetter` (Schriften) und für Rendern/OCR
//! `pdfium-render` ([`render`]; geladen nur über die gemeinsame, gepinnte Lade-Stelle der PDF-Ansicht
//! [`crate::pdf::engine::bind`], #523) – sonst kein Code aus der PDF-Ansicht.
//!
//! Sicherheitsregeln:
//! - Grenzen für Dateigröße ([`MAX_FILE`]), Seiten ([`MAX_PAGES`]), Bildpunkte ([`MAX_PIXELS`]) und entpackte Ströme
//!   ([`MAX_STREAM`]); nichts wird ausgeführt (kein JavaScript, eingebettete Dateien werden nie gestartet).
//! - Ausgaben gehen nie über die Quelle, außer [`OutputOpts::overwrite`] ist ausdrücklich gesetzt; geschrieben wird
//!   atomar (Temp-Datei + Umbenennen).
//! - Passwörter stehen nur in [`Password`]: `Debug` zeigt `***`, beim Verwerfen wird der Speicher überschrieben; sie
//!   landen nie in Berichten, Protokollen oder Dateien.

pub mod agent;
pub mod chains;
pub mod compare;
pub mod compress;
pub mod convert;
pub mod font;
pub mod job;
pub mod markdown;
pub mod merge;
pub mod ocr;
pub mod ocr_models;
pub mod protect;
pub mod redact;
pub mod render;
pub mod sign;
pub mod streams;
pub mod trust;
pub mod worker;

#[cfg(test)]
mod merge_tests;
#[cfg(test)]
mod redact_sign_tests;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

/// Größte Eingabedatei (Byte).
pub const MAX_FILE: u64 = 512 << 20;
/// Höchstens so viele Seiten je Dokument.
pub const MAX_PAGES: usize = 10_000;
/// Größtes Bild (Bildpunkte) beim Dekodieren, Rendern und Erzeugen.
pub const MAX_PIXELS: u64 = 120_000_000;
/// Größter entpackter Datenstrom (Byte), Schutz vor „Zip-Bomben“ in Flate-Strömen.
pub const MAX_STREAM: usize = 256 << 20;
/// Größte Textdatei für Text/Markdown → PDF (Byte).
pub const MAX_TEXT: u64 = 32 << 20;

/// Fehler eines Werkzeugs (Text in der Sprache der Oberfläche, nie mit Passwort).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolError(pub String);

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ToolError {}

pub type Result<T> = std::result::Result<T, ToolError>;

/// Fehler aus festem Text (zweisprachig).
pub fn err<T>(de: &str, en: &str) -> Result<T> {
    Err(ToolError(tr(de, en)))
}

/// Text in der Sprache der Oberfläche (globale Sprache, im Helferprozess aus dem Auftrag gesetzt).
pub fn tr(de: &str, en: &str) -> String {
    match crate::state::lang() {
        crate::state::Lang::De => de.to_string(),
        crate::state::Lang::En => en.to_string(),
    }
}

/// Fehler von lopdf mit Vorsatz.
pub(crate) fn pdf_err(e: impl std::fmt::Display) -> ToolError {
    ToolError(format!("{}: {e}", tr("PDF nicht lesbar", "PDF cannot be read")))
}

/// Ein Passwort. Wird nie angezeigt oder gespeichert; beim Verwerfen überschrieben.
#[derive(Clone, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(transparent)]
pub struct Password(String);

impl Password {
    pub fn new(s: impl Into<String>) -> Self {
        Password(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Inhalt eines Strings überschreiben (flüchtige Schreibzugriffe, damit der Compiler sie nicht wegoptimiert).
pub fn wipe(s: &mut String) {
    // SAFETY: Nullbytes sind gültiges UTF-8; Länge und Kapazität bleiben gleich.
    let v = unsafe { s.as_mut_vec() };
    for b in v.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    s.clear();
}

/// Wohin die Ergebnisse gehen.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct OutputOpts {
    /// Zielordner; `None` = neben der Quelle.
    #[serde(default)]
    pub dir: Option<PathBuf>,
    /// Anhang an den Dateinamen (z. B. `-komprimiert`); bei geänderter Endung darf er leer sein.
    #[serde(default)]
    pub suffix: String,
    /// Vorhandene Dateien überschreiben – auch die Quelle. Nur mit ausdrücklichem Haken in der Oberfläche.
    #[serde(default)]
    pub overwrite: bool,
}

impl Default for OutputOpts {
    fn default() -> Self {
        OutputOpts { dir: None, suffix: String::new(), overwrite: false }
    }
}

/// Zielpfad für `src` mit neuer Endung `ext` (ohne Punkt) und optionalem Zusatz vor dem Anhang (`-p3`).
/// Ohne `overwrite` wird nie eine vorhandene Datei (und nie die Quelle) gewählt: dann `name (2).ext` usw.
pub fn output_path(src: &Path, extra: &str, ext: &str, o: &OutputOpts) -> Result<PathBuf> {
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "output".into());
    let dir = match &o.dir {
        Some(d) => d.clone(),
        None => src.parent().map(Path::to_path_buf).unwrap_or_default(),
    };
    let base = format!("{stem}{}{extra}", sanitize_suffix(&o.suffix));
    let first = dir.join(format!("{base}.{ext}"));
    let same_as_src = same_file(&first, src);
    if o.overwrite || (!first.exists() && !same_as_src) {
        return Ok(first);
    }
    for i in 2..10_000 {
        let p = dir.join(format!("{base} ({i}).{ext}"));
        if !p.exists() && !same_file(&p, src) {
            return Ok(p);
        }
    }
    err("Kein freier Dateiname für die Ausgabe", "No free file name for the output")
}

/// Nur harmlose Zeichen im Anhang (keine Pfadtrenner, kein `..`).
fn sanitize_suffix(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control()).collect::<String>().replace("..", ".")
}

/// Zeigen zwei Pfade auf dieselbe Datei? (Groß/klein unter Windows/macOS egal; ohne Datei: Pfadvergleich.)
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => {
            let (x, y) = (a.to_string_lossy(), b.to_string_lossy());
            if cfg!(any(windows, target_os = "macos")) { x.to_lowercase() == y.to_lowercase() } else { x == y }
        }
    }
}

/// Atomar schreiben: Temp-Datei im Zielordner, dann umbenennen. `overwrite = false` lehnt vorhandene Ziele ab – auch
/// eins, das erst zwischen Prüfung und Umbenennen entsteht (Umbenennen ohne Ersetzen, Security-Review 3.11.0 N3).
/// Die Temp-Datei hat einen zufälligen Namen und wird neu angelegt (`create_new`): ein vorbereiteter Link oder eine
/// vorhandene Datei unter dem Namen wird nie geöffnet, gekürzt oder beschrieben.
pub fn write_atomic(path: &Path, bytes: &[u8], overwrite: bool) -> Result<()> {
    let exists = || ToolError(format!("{}: {}", tr("Datei existiert schon", "File already exists"), path.display()));
    if !overwrite && std::fs::symlink_metadata(path).is_ok() {
        return Err(exists());
    }
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| ToolError(format!("{}: {e}", tr("Ordner nicht anlegbar", "Cannot create folder"))))?;
    let failed = |e: std::io::Error| ToolError(format!("{}: {e}", tr("Schreiben fehlgeschlagen", "Write failed")));
    let (tmp, mut f) = create_temp(dir).map_err(failed)?;
    let w = (|| -> std::io::Result<()> {
        use std::io::Write;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    drop(f);
    if let Err(e) = w {
        let _ = std::fs::remove_file(&tmp);
        return Err(failed(e));
    }
    let moved = if overwrite { std::fs::rename(&tmp, path) } else { rename_noreplace(&tmp, path) };
    if let Err(e) = moved {
        let _ = std::fs::remove_file(&tmp);
        return Err(if e.kind() == std::io::ErrorKind::AlreadyExists { exists() } else { failed(e) });
    }
    Ok(())
}

/// Neue Temp-Datei mit zufälligem Namen in `dir` (`create_new`: nie eine vorhandene Datei oder einen Link öffnen).
fn create_temp(dir: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    for _ in 0..16 {
        let mut r = [0u8; 12];
        getrandom::fill(&mut r).map_err(|e| std::io::Error::other(e.to_string()))?;
        let tag: String = r.iter().map(|b| format!("{b:02x}")).collect();
        let tmp = dir.join(format!(".pd-{tag}.tmp"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no free temporary file name"))
}

/// `from` nach `to` umbenennen, ohne ein vorhandenes `to` zu ersetzen (dann `AlreadyExists`). Windows: `MoveFileExW`
/// ohne `MOVEFILE_REPLACE_EXISTING`; sonst harter Link (scheitert an einem vorhandenen Ziel) und `from` löschen.
pub fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide = |p: &Path| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (a, b) = (wide(from), wide(to));
        // SAFETY: beide Puffer sind nullterminiert und leben bis nach dem Aufruf; Flags 0 = nie ersetzen, nur dasselbe Volume.
        let ok = unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(a.as_ptr(), b.as_ptr(), 0) };
        if ok == 0 {
            let e = std::io::Error::last_os_error();
            // ERROR_FILE_EXISTS (80) / ERROR_ALREADY_EXISTS (183)
            return Err(if matches!(e.raw_os_error(), Some(80) | Some(183)) { std::io::Error::new(std::io::ErrorKind::AlreadyExists, e) } else { e });
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        match std::fs::hard_link(from, to) {
            Ok(()) => {
                let _ = std::fs::remove_file(from);
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
            // Dateisysteme ohne harte Links (FAT, manche Freigaben): prüfen und umbenennen (nicht atomar, aber nie
            // wissentlich ersetzen).
            Err(_) => {
                if std::fs::symlink_metadata(to).is_ok() {
                    return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "target exists"));
                }
                std::fs::rename(from, to)
            }
        }
    }
}

/// Eingabedatei lesen (mit Größengrenze).
pub fn read_input(path: &Path, max: u64) -> Result<Vec<u8>> {
    let meta = std::fs::metadata(path).map_err(|e| ToolError(format!("{}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(ToolError(format!("{}: {}", tr("Keine Datei", "Not a file"), path.display())));
    }
    if meta.len() > max {
        return Err(ToolError(format!("{} ({} MB): {}", tr("Datei zu groß", "File too large"), max >> 20, path.display())));
    }
    std::fs::read(path).map_err(|e| ToolError(format!("{}: {e}", path.display())))
}

/// Wie ein PDF geöffnet wurde.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protection {
    /// Nie verschlüsselt.
    None,
    /// Verschlüsselt mit leerem Öffnen-Passwort (nur Rechte-Sperre).
    PermissionsOnly,
    /// Mit dem eingegebenen Passwort geöffnet.
    Password,
}

/// Ein geladenes PDF (immer entschlüsselt im Speicher) und wie es geschützt war.
pub struct Loaded {
    pub doc: lopdf::Document,
    pub protection: Protection,
}

/// PDF aus Bytes laden und prüfen. `password` nur, wenn es eins braucht. Seitenzahl wird begrenzt.
pub fn load_pdf(bytes: &[u8], password: Option<&Password>) -> Result<Loaded> {
    if !bytes.windows(5).take(1024).any(|w| w == b"%PDF-") {
        return err("Keine PDF-Datei", "Not a PDF file");
    }
    let load = |pw: Option<&Password>| {
        let opts = match pw.filter(|p| !p.is_empty()) {
            Some(p) => lopdf::LoadOptions::with_password(p.as_str()),
            None => lopdf::LoadOptions::default(),
        };
        match lopdf::Document::load_mem_with_options(bytes, opts) {
            Ok(d) => Ok(d),
            Err(lopdf::Error::InvalidPassword) => err("Falsches Passwort", "Wrong password"),
            Err(e) => Err(pdf_err(e)),
        }
    };
    // Erst ohne Passwort: öffnet es so, ist es höchstens eine Rechte-Sperre.
    let mut doc = load(None)?;
    let mut needed_password = false;
    if doc.is_encrypted() {
        if password.is_none_or(|p| p.is_empty()) {
            return err("Das PDF ist mit einem Passwort geschützt – bitte Passwort eingeben", "The PDF is password-protected – please enter the password");
        }
        doc = load(password)?;
        needed_password = true;
        if doc.is_encrypted() {
            return err("Falsches Passwort", "Wrong password");
        }
    }
    let protection = if !doc.was_encrypted() {
        Protection::None
    } else if needed_password || password.is_some_and(|p| owner_matches(&doc, p)) {
        Protection::Password
    } else {
        Protection::PermissionsOnly
    };
    let n = doc.get_pages().len();
    if n == 0 {
        return err("Das PDF hat keine Seiten", "The PDF has no pages");
    }
    if n > MAX_PAGES {
        return Err(ToolError(format!("{} ({MAX_PAGES})", tr("Zu viele Seiten", "Too many pages"))));
    }
    Ok(Loaded { doc, protection })
}

/// Stimmt `password` mit dem Besitzer-Passwort eines (schon entschlüsselten) Dokuments überein? Das
/// Verschlüsselungs-Wörterbuch stellt lopdf aus dem gemerkten Zustand wieder her.
pub(crate) fn owner_matches(doc: &lopdf::Document, password: &Password) -> bool {
    if password.is_empty() {
        return false;
    }
    let Some(dict) = doc.encryption_state.as_ref().and_then(|s| s.encode().ok()) else { return false };
    let mut d = lopdf::Document::new();
    let id = d.add_object(dict);
    d.trailer.set("Encrypt", id);
    if let Ok(x) = doc.trailer.get(b"ID") {
        d.trailer.set("ID", x.clone());
    }
    d.authenticate_owner_password(password.as_str()).is_ok()
}

/// Für Werkzeuge, die ein **geändertes** PDF schreiben: geschützte PDFs nur mit eingegebenem Passwort (sonst würde
/// das Ergebnis eine Rechte-Sperre stillschweigend aufheben). Gibt einen Hinweis für den Bericht zurück.
pub fn require_unlocked_for_edit(l: &Loaded) -> Result<Option<String>> {
    match l.protection {
        Protection::None => Ok(None),
        Protection::PermissionsOnly => err(
            "Das PDF ist geschützt (Rechte-Sperre). Zum Bearbeiten erst mit dem Besitzer-Passwort entsperren.",
            "The PDF is protected (permissions). Unlock it with the owner password before editing.",
        ),
        Protection::Password => Ok(Some(tr("Hinweis: Das Ergebnis ist nicht mehr passwortgeschützt.", "Note: the result is no longer password-protected."))),
    }
}

/// PDF speichern (komplett neu, nie inkrementell). `modern` = Objekt- und XRef-Ströme (kleiner, PDF 1.5).
pub fn save_pdf(doc: &mut lopdf::Document, modern: bool) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let r = if modern {
        if doc.version.as_str() < "1.5" {
            doc.version = "1.5".into();
        }
        doc.save_modern(&mut out)
    } else {
        doc.save_to(&mut out).map(|_| ())
    };
    r.map_err(|e| ToolError(format!("{}: {e}", tr("PDF nicht speicherbar", "Cannot save PDF"))))?;
    Ok(out)
}

/// Seitenbereich wie `1-3,5,8-` (1-basiert) → 1-basierte Seitennummern in Reihenfolge, ohne Doppelte. Leer = alle.
pub fn parse_pages(spec: &str, count: usize) -> Result<Vec<usize>> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Ok((1..=count).collect());
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for part in spec.split([',', ';']) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let bad = || ToolError(format!("{}: {part}", tr("Ungültiger Seitenbereich", "Invalid page range")));
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => {
                let a = if a.trim().is_empty() { 1 } else { a.trim().parse::<usize>().map_err(|_| bad())? };
                let b = if b.trim().is_empty() { count } else { b.trim().parse::<usize>().map_err(|_| bad())? };
                (a, b)
            }
            None => {
                let n = part.parse::<usize>().map_err(|_| bad())?;
                (n, n)
            }
        };
        if a == 0 || a > b {
            return Err(bad());
        }
        for p in a..=b.min(count) {
            if seen.insert(p) {
                out.push(p);
            }
        }
    }
    if out.is_empty() {
        return err("Der Seitenbereich enthält keine Seite des Dokuments", "The page range contains no page of the document");
    }
    Ok(out)
}

/// Größe für Berichte („1,2 MB“).
pub fn human_size(n: u64) -> String {
    let de = crate::state::lang() == crate::state::Lang::De;
    let s = if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / (1u64 << 20) as f64)
    } else if n >= 1 << 10 {
        format!("{:.0} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    };
    if de { s.replace('.', ",") } else { s }
}

/// Textstring für PDF-Wörterbücher (ASCII direkt, sonst UTF-16BE mit BOM).
pub fn text_string(s: &str) -> lopdf::Object {
    if s.is_ascii() {
        lopdf::Object::string_literal(s)
    } else {
        let mut b = vec![0xfe, 0xff];
        for u in s.encode_utf16() {
            b.extend_from_slice(&u.to_be_bytes());
        }
        lopdf::Object::String(b, lopdf::StringFormat::Hexadecimal)
    }
}

/// Produzent/Ersteller im Info-Wörterbuch setzen (neue Dokumente).
pub(crate) fn set_info(doc: &mut lopdf::Document, title: Option<&str>) {
    use lopdf::{dictionary, Object};
    let now = chrono::Local::now().format("D:%Y%m%d%H%M%S").to_string();
    let mut info = dictionary! {
        "Producer" => Object::string_literal(format!("Paneldeck {}", env!("CARGO_PKG_VERSION"))),
        "Creator" => Object::string_literal("Paneldeck"),
        "CreationDate" => Object::string_literal(now),
    };
    if let Some(t) = title.filter(|t| !t.trim().is_empty()) {
        info.set("Title", text_string(t));
    }
    let id = doc.add_object(info);
    doc.trailer.set("Info", id);
}
