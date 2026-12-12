//! PDFium (über `pdfium-render`) in einem eigenen Thread: Dokumente öffnen (auch mit Passwort), Seiten rendern, Text mit
//! Zeichenrechtecken liefern. Der Thread besitzt die Bibliothek und alle Dokumente; die Oberfläche schickt Aufträge und
//! bekommt Antworten über einen eigenen Kanal (nie blockierend im UI-Thread, außer bei Agenten-Lesezugriffen mit Frist).
//!
//! Sicherheit:
//! - Die Bibliothek wird nur per absolutem Pfad aus dem Programmordner geladen (nie über den Suchpfad, DLL-Hijacking) und
//!   vorher per SHA-256 gegen den in das Programm eingebauten Pin (`tools/pdfium.json`) geprüft. Fehlt der Pin oder passt
//!   der Hash nicht, wird nichts geladen. [`bind`] ist die einzige Lade-Stelle – auch der Helferprozess der
//!   PDF-Werkzeuge (#524, `crate::pdf_tools::render`) lädt PDFium nur darüber.
//! - JavaScript läuft nie: `FPDF_InitLibrary` ohne V8-Konfiguration (V8 bleibt uninitialisiert, PDFium nimmt dann den
//!   JS-Stummel), das Formular-Umfeld hat keine JS-Plattform, und Dokument-/Seitenaktionen (`FORM_DoDocumentOpenAction`
//!   usw.) werden nie aufgerufen. Es gibt keinen Schalter dafür (Entscheidung des Nutzers für 3.11.0).
//! - Ein Absturz in PDFium beendet das Programm (Entscheidung B: Ansicht/Bearbeiten im Hub; Werkzeuge, Stapel, OCR und
//!   Schwärzen laufen in einem Helferprozess – #524). Größen sind begrenzt ([`MAX_RENDER_PIXELS`], [`super::MAX_FILE_BYTES`]).

use super::textsel::TChar;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

/// Größtes gerendertes Bild (Pixel); größere Anfragen werden verkleinert.
pub const MAX_RENDER_PIXELS: u64 = 40_000_000;
/// Längste Seite eines gerenderten Bilds.
pub const MAX_RENDER_SIDE: u32 = 12_000;
/// Höchstens so viele Zeichen je Seite (Text-Ebene).
pub const MAX_CHARS_PER_PAGE: usize = 200_000;

/// Gepinnte Bibliotheken (dieselbe Datei, aus der `tools/pdfium.py` die Pakete baut).
const PINS: &str = include_str!("../../tools/pdfium.json");

/// Plattform-Kennung wie in `tools/pdfium.json` → `files`.
pub fn platform() -> &'static str {
    if cfg!(all(windows, target_arch = "x86_64")) {
        "windows-x64"
    } else if cfg!(all(windows, target_arch = "aarch64")) {
        "windows-arm64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-arm64"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "macos-x64"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "linux-arm64"
    } else {
        "unsupported"
    }
}

/// Pin einer Plattform: Dateiname der Bibliothek und ihr SHA-256 (klein, hex).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    pub file: String,
    pub sha256: String,
    pub build: String,
}

/// Pin aus `tools/pdfium.json` lesen. `None`, wenn es für die Plattform keinen (vollständigen) Pin gibt.
pub fn parse_pin(text: &str, platform: &str) -> Option<Pin> {
    let v: serde_json::Value = serde_json::from_str(crate::state::strip_bom(text)).ok()?;
    let build = v["build"].as_str()?.to_string();
    let f = v["files"].get(platform)?;
    let file = f["file"].as_str()?.to_string();
    let sha = f["sha256"].as_str()?.to_ascii_lowercase();
    let ok_name = !file.is_empty() && !file.contains(['/', '\\']) && file != "." && file != "..";
    (ok_name && sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then_some(Pin { file, sha256: sha, build })
}

pub fn pin() -> Option<Pin> {
    parse_pin(PINS, platform())
}

/// Ordner, in dem die Bibliothek liegt: neben `paneldeck.exe` (Windows, Linux-Tarball), unter Linux-Paketen in
/// `../lib/paneldeck`, unter macOS in `Contents/Resources/pdfium` des Programmpakets (Rückfall: neben dem Programm).
pub fn library_dirs() -> Vec<PathBuf> {
    let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) else { return Vec::new() };
    let mut v = Vec::new();
    if cfg!(target_os = "macos") {
        // Bündel: Contents/Resources/pdfium (nicht Frameworks: codesign --deep würde die Bibliothek neu signieren und
        // damit ihren SHA-256 ändern; tools/package-macos.sh)
        v.push(exe_dir.join("../Resources/pdfium"));
    }
    if cfg!(target_os = "linux") {
        // Paket: /usr/lib/paneldeck/, AppImage: usr/lib/paneldeck neben usr/bin
        v.push(exe_dir.join("../lib/paneldeck"));
    }
    v.push(exe_dir);
    v
}

/// Zustand der Bibliothek.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Ready { build: String },
    /// Für diese Plattform gibt es keinen Pin (oder er ist noch leer).
    NoPin,
    /// Bibliothek nicht gefunden (Pfade, die gesucht wurden).
    Missing(Vec<PathBuf>),
    /// Hash passt nicht zum Pin (Datei verändert oder falsche Version): wird nicht geladen.
    HashMismatch(PathBuf),
    /// Laden fehlgeschlagen.
    LoadFailed(String),
}

/// Fehler eines Auftrags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    Unavailable(Status),
    Password,
    Format(String),
    Gone,
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::Unavailable(s) => write!(f, "PDFium unavailable: {s:?}"),
            EngineError::Password => write!(f, "password required or wrong"),
            EngineError::Format(e) => write!(f, "{e}"),
            EngineError::Gone => write!(f, "document closed"),
        }
    }
}

/// Ein Auftrag an den Thread. `doc` ist eine Kennung des Aufrufers, `rev` der Stand (jede Änderung lädt neu).
pub enum Req {
    Open { doc: u64, rev: u64, bytes: Arc<Vec<u8>>, password: Option<String> },
    Close { doc: u64 },
    /// Seite rendern, `width` Pixel breit (Höhe folgt dem Seitenverhältnis); `annots`: Anmerkungen/Formulare zeichnen.
    Render { doc: u64, rev: u64, page: usize, width: u32, annots: bool, thumb: bool },
    /// Text mit Zeichenrechtecken.
    Text { doc: u64, rev: u64, page: usize },
}

/// Antworten.
#[derive(Debug)]
pub enum Resp {
    Opened { doc: u64, rev: u64, result: Result<usize, EngineError> },
    Rendered { doc: u64, rev: u64, page: usize, thumb: bool, width: u32, height: u32, rgba: Vec<u8> },
    Text { doc: u64, rev: u64, page: usize, chars: Vec<TChar> },
    Failed { doc: u64, rev: u64, page: usize, error: EngineError },
}

struct Job {
    req: Req,
    reply: Sender<Resp>,
}

struct Engine {
    tx: Sender<Job>,
}

static ENGINE: OnceLock<Result<Mutex<Engine>, Status>> = OnceLock::new();

/// Datei prüfen: SHA-256 gegen den Pin.
fn verify(path: &std::path::Path, pin: &Pin) -> bool {
    crate::lsp::langpack::sha256_file(path).is_some_and(|h| h.eq_ignore_ascii_case(&pin.sha256))
}

/// Bibliothek suchen und prüfen (ohne zu laden).
pub fn locate() -> Result<(PathBuf, Pin), Status> {
    #[cfg(any(test, debug_assertions))]
    if let Some(p) = std::env::var_os("PANELDECK_TEST_PDFIUM").map(PathBuf::from).filter(|p| p.is_file()) {
        // Nur in Test-/Debug-Bauten: beliebige lokale PDFium-Bibliothek ohne Pin (manuelle Integrationstests).
        return Ok((p, Pin { file: String::new(), sha256: String::new(), build: "test".into() }));
    }
    let pin = pin().ok_or(Status::NoPin)?;
    let dirs = library_dirs();
    let mut tried = Vec::new();
    for d in dirs {
        let p = d.join(&pin.file);
        if p.is_file() {
            if !verify(&p, &pin) {
                return Err(Status::HashMismatch(p));
            }
            let p = std::fs::canonicalize(&p).unwrap_or(p);
            return Ok((p, pin));
        }
        tried.push(p);
    }
    Err(Status::Missing(tried))
}

/// PDFium suchen, prüfen und binden – die einzige Lade-Stelle der Bibliothek (Ansicht im Hub #523, PDF-Werkzeuge im
/// Helferprozess #524). Ohne `path` sucht [`locate`] im Programmordner. Ein ausdrücklicher `path` (anderer Ort derselben
/// Datei) gilt nur, wenn er absolut ist und denselben SHA-256 wie der Pin hat – ein Auftrag kann so keine beliebige
/// Bibliothek laden. JavaScript bleibt aus (keine V8-Konfiguration).
pub fn bind(path: Option<&std::path::Path>) -> Result<pdfium_render::prelude::Pdfium, Status> {
    let path = match path {
        None => locate()?.0,
        Some(p) => {
            if !p.is_absolute() || !p.is_file() {
                return Err(Status::Missing(vec![p.to_path_buf()]));
            }
            let pin = pin().ok_or(Status::NoPin)?;
            if !verify(p, &pin) {
                return Err(Status::HashMismatch(p.to_path_buf()));
            }
            std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
        }
    };
    bind_path(&path)
}

/// Bibliothek binden, deren Pfad [`locate`] schon geprüft hat.
fn bind_path(path: &std::path::Path) -> Result<pdfium_render::prelude::Pdfium, Status> {
    use pdfium_render::prelude::*;
    // Ohne Konfiguration: V8 wird nie initialisiert (kein JavaScript).
    Pdfium::bind_to_library(path).map(Pdfium::new).map_err(|e| Status::LoadFailed(e.to_string()))
}

/// Zustand (startet den Thread beim ersten Aufruf).
pub fn status() -> Status {
    match engine() {
        Ok(_) => Status::Ready { build: pin().map(|p| p.build).unwrap_or_else(|| "test".into()) },
        Err(s) => s.clone(),
    }
}

fn engine() -> Result<&'static Mutex<Engine>, &'static Status> {
    ENGINE.get_or_init(start).as_ref()
}

fn start() -> Result<Mutex<Engine>, Status> {
    let (path, _pin) = locate()?;
    let (tx, rx) = channel::<Job>();
    let (ready_tx, ready_rx) = channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("pdfium".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || worker(path, rx, ready_tx))
        .map_err(|e| Status::LoadFailed(e.to_string()))?;
    match ready_rx.recv_timeout(std::time::Duration::from_secs(20)) {
        Ok(Ok(())) => Ok(Mutex::new(Engine { tx })),
        Ok(Err(e)) => Err(Status::LoadFailed(e)),
        Err(_) => Err(Status::LoadFailed("PDFium did not start".into())),
    }
}

/// Auftrag schicken; die Antwort kommt über `reply`. Fehler, wenn PDFium nicht verfügbar ist.
pub fn send(req: Req, reply: &Sender<Resp>) -> Result<(), EngineError> {
    let e = engine().map_err(|s| EngineError::Unavailable(s.clone()))?;
    let tx = e.lock().map_err(|_| EngineError::Gone)?.tx.clone();
    tx.send(Job { req, reply: reply.clone() }).map_err(|_| EngineError::Gone)
}

/// Kanal für Antworten eines Aufrufers.
pub fn reply_channel() -> (Sender<Resp>, Receiver<Resp>) {
    channel()
}

fn worker(path: PathBuf, rx: Receiver<Job>, ready: Sender<Result<(), String>>) {
    use pdfium_render::prelude::*;
    let pdfium = match bind_path(&path) {
        Ok(p) => p,
        Err(Status::LoadFailed(e)) => {
            let _ = ready.send(Err(e));
            return;
        }
        Err(s) => {
            let _ = ready.send(Err(format!("{s:?}")));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    let mut docs: HashMap<u64, (u64, PdfDocument<'_>)> = HashMap::new();
    let mut pending: Vec<Job> = Vec::new();
    loop {
        if pending.is_empty() {
            match rx.recv() {
                Ok(j) => pending.push(j),
                Err(_) => return,
            }
        }
        while let Ok(j) = rx.try_recv() {
            pending.push(j);
        }
        // Öffnen/Schließen zuerst; bei mehreren Render-Aufträgen für dieselbe Seite gilt der letzte.
        let mut jobs = std::mem::take(&mut pending);
        jobs.sort_by_key(|j| match j.req {
            Req::Close { .. } => 0,
            Req::Open { .. } => 1,
            Req::Text { .. } => 2,
            Req::Render { .. } => 3,
        });
        let mut seen_render: std::collections::HashSet<(u64, usize, bool)> = std::collections::HashSet::new();
        let mut keep: Vec<Job> = Vec::new();
        for j in jobs.into_iter().rev() {
            if let Req::Render { doc, page, thumb, .. } = j.req
                && !seen_render.insert((doc, page, thumb))
            {
                continue;
            }
            keep.push(j);
        }
        keep.reverse();
        let mut iter = keep.into_iter();
        // Nur einen Render-Auftrag je Runde abarbeiten, damit neue Aufträge (Scrollen) schnell drankommen.
        while let Some(job) = iter.next() {
            let Job { req, reply } = job;
            match req {
                Req::Close { doc } => {
                    docs.remove(&doc);
                }
                Req::Open { doc, rev, bytes, password } => {
                    docs.remove(&doc);
                    let r = pdfium.load_pdf_from_byte_vec(bytes.as_ref().clone(), password.as_deref());
                    let result = match r {
                        Ok(d) => {
                            let n = d.pages().len().max(0) as usize;
                            docs.insert(doc, (rev, d));
                            Ok(n)
                        }
                        Err(PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError)) => Err(EngineError::Password),
                        Err(e) => Err(EngineError::Format(e.to_string())),
                    };
                    let _ = reply.send(Resp::Opened { doc, rev, result });
                }
                Req::Text { doc, rev, page } => {
                    let Some((g, d)) = docs.get(&doc) else {
                        let _ = reply.send(Resp::Failed { doc, rev, page, error: EngineError::Gone });
                        continue;
                    };
                    if *g != rev {
                        continue;
                    }
                    let chars = page_chars(d, page);
                    let _ = reply.send(match chars {
                        Ok(chars) => Resp::Text { doc, rev, page, chars },
                        Err(e) => Resp::Failed { doc, rev, page, error: EngineError::Format(e) },
                    });
                }
                Req::Render { doc, rev, page, width, annots, thumb } => {
                    let Some((g, d)) = docs.get(&doc) else {
                        let _ = reply.send(Resp::Failed { doc, rev, page, error: EngineError::Gone });
                        continue;
                    };
                    if *g != rev {
                        continue;
                    }
                    let r = render(d, page, width, annots);
                    let _ = reply.send(match r {
                        Ok((w, h, rgba)) => Resp::Rendered { doc, rev, page, thumb, width: w, height: h, rgba },
                        Err(e) => Resp::Failed { doc, rev, page, error: EngineError::Format(e) },
                    });
                    // Rest zurück in die Warteschlange (neue Aufträge kommen dazu)
                    pending.extend(iter.by_ref());
                    break;
                }
            }
        }
    }
}

fn render(d: &pdfium_render::prelude::PdfDocument<'_>, page: usize, width: u32, annots: bool) -> Result<(u32, u32, Vec<u8>), String> {
    use pdfium_render::prelude::*;
    let p = d.pages().get(page as PdfPageIndex).map_err(|e| e.to_string())?;
    let (pw, ph) = (p.width().value.max(1.0), p.height().value.max(1.0));
    let mut w = width.clamp(16, MAX_RENDER_SIDE) as f32;
    let mut h = w * ph / pw;
    if h > MAX_RENDER_SIDE as f32 {
        h = MAX_RENDER_SIDE as f32;
        w = h * pw / ph;
    }
    let px = w as u64 * h as u64;
    if px > MAX_RENDER_PIXELS {
        let f = (MAX_RENDER_PIXELS as f64 / px as f64).sqrt() as f32;
        w *= f;
        h *= f;
    }
    let cfg = PdfRenderConfig::new()
        .set_target_width(w.max(1.0) as Pixels)
        .set_maximum_height(h.max(1.0).ceil() as Pixels + 1)
        .render_annotations(annots)
        .render_form_data(annots)
        .set_clear_color(PdfColor::WHITE);
    let bmp = p.render_with_config(&cfg).map_err(|e| e.to_string())?;
    let (bw, bh) = (bmp.width().max(0) as u32, bmp.height().max(0) as u32);
    let rgba = bmp.as_rgba_bytes();
    if rgba.len() != (bw as usize) * (bh as usize) * 4 {
        return Err("unexpected bitmap format".into());
    }
    Ok((bw, bh, rgba))
}

fn page_chars(d: &pdfium_render::prelude::PdfDocument<'_>, page: usize) -> Result<Vec<TChar>, String> {
    use pdfium_render::prelude::*;
    let p = d.pages().get(page as PdfPageIndex).map_err(|e| e.to_string())?;
    let text = p.text().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for ch in text.chars().iter() {
        if out.len() >= MAX_CHARS_PER_PAGE {
            break;
        }
        let Some(c) = ch.unicode_char() else { continue };
        let rect: [f32; 4] = match ch.loose_bounds() {
            Ok(r) => [r.left().value, r.bottom().value, r.right().value, r.top().value],
            Err(_) => [0.0; 4],
        };
        out.push(TChar { c, rect: super::model::norm_rect(rect) });
    }
    Ok(out)
}

/// Für Agenten (Stufe Lesen): Text der Seiten `from..to` synchron holen, mit Frist. Öffnet das Dokument für diesen
/// Aufruf eigens (Kennung `u64::MAX - n`) und schließt es danach.
pub fn read_text_blocking(bytes: Arc<Vec<u8>>, password: Option<String>, pages: std::ops::Range<usize>, timeout: std::time::Duration) -> Result<Vec<(usize, String)>, EngineError> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let doc = u64::MAX - NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (tx, rx) = reply_channel();
    send(Req::Open { doc, rev: 1, bytes, password }, &tx)?;
    let deadline = std::time::Instant::now() + timeout;
    let left = || deadline.saturating_duration_since(std::time::Instant::now());
    let n = match rx.recv_timeout(left()) {
        Ok(Resp::Opened { result, .. }) => result?,
        _ => {
            let _ = send(Req::Close { doc }, &tx);
            return Err(EngineError::Format("timeout".into()));
        }
    };
    let range = pages.start.min(n)..pages.end.min(n);
    for p in range.clone() {
        send(Req::Text { doc, rev: 1, page: p }, &tx)?;
    }
    let mut out: Vec<(usize, String)> = Vec::new();
    while out.len() < range.len() {
        match rx.recv_timeout(left()) {
            Ok(Resp::Text { page, chars, .. }) => out.push((page, super::textsel::page_text(&chars))),
            Ok(Resp::Failed { page, .. }) => out.push((page, String::new())),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = send(Req::Close { doc }, &tx);
    out.sort_by_key(|(p, _)| *p);
    Ok(out)
}
