//! Eigene Vertrauensliste für die Signaturprüfung (#524, Entscheidung „Vertrauensliste“ vom 2026-12-12).
//!
//! Ort: `<Datenordner>\pdf-trust\` – nur dort, portabel und in den Sicherungen des Datenordners. Diese Liste ist
//! der **einzige** Vertrauensanker der Signaturprüfung: Windows-Zertifikatspeicher und andere Stammzertifikate des
//! Systems werden dafür **weder gelesen noch geändert** (siehe [`super::sign::Trust`]).
//!
//! Regeln:
//! - Paneldeck schreibt nur Dateien `<SHA-256 des Zertifikats>.cer` (DER, 64 Kleinbuchstaben-Hex) – der Dateiname
//!   kommt nie aus dem PDF oder aus Eingaben, sondern immer aus dem Fingerabdruck.
//! - Gelesen werden alle `.cer`/`.crt`/`.der`/`.pem`-Dateien direkt im Ordner (nicht rekursiv, keine Verknüpfungen,
//!   höchstens [`MAX_FILES`] Dateien zu je höchstens [`MAX_FILE`] Byte). Von Hand abgelegte Dateien zählen mit.
//! - Entfernt wird nur eine Datei direkt in diesem Ordner, die genau das eine Zertifikat enthält; Sammeldateien (mehrere
//!   Zertifikate in einer PEM-Datei) fasst Paneldeck nicht an.
//! - Jedes Zertifikat wird vor dem Speichern als X.509 geprüft.

use std::path::{Path, PathBuf};

/// Name des Ordners im Datenordner.
pub const DIR: &str = "pdf-trust";
/// Höchstens so viele Dateien werden gelesen.
pub const MAX_FILES: usize = 1000;
/// Größte Zertifikatsdatei (Byte).
pub const MAX_FILE: u64 = 1 << 20;
/// Endungen, die als Zertifikat gelesen werden.
pub const EXTENSIONS: &[&str] = &["cer", "crt", "der", "pem"];

/// Ordner der Vertrauensliste im Datenordner.
pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join(DIR)
}

/// SHA-256-Fingerabdruck (64 Kleinbuchstaben-Hex) eines DER-Zertifikats.
pub fn fingerprint(der: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(der).iter().map(|b| format!("{b:02x}")).collect()
}

/// Ist `s` ein Fingerabdruck in der Form, die Paneldeck schreibt?
pub fn valid_fingerprint(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Kurze Beschreibung eines Zertifikats.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CertInfo {
    pub fingerprint: String,
    pub subject: String,
    pub issuer: String,
    /// Gültig bis (UTC, `JJJJ-MM-TT`), leer wenn unbekannt.
    pub not_after: String,
    pub self_signed: bool,
}

/// Zertifikat lesen und beschreiben; `None` = kein gültiges X.509-Zertifikat.
pub fn describe(der_bytes: &[u8]) -> Option<CertInfo> {
    use der::Decode;
    let c = x509_cert::Certificate::from_der(der_bytes).ok()?;
    let tbs = &c.tbs_certificate;
    let not_after = chrono::DateTime::<chrono::Utc>::from(tbs.validity.not_after.to_system_time()).format("%Y-%m-%d").to_string();
    Some(CertInfo {
        fingerprint: fingerprint(der_bytes),
        subject: super::sign::certificate_name(der_bytes).unwrap_or_else(|| tbs.subject.to_string()),
        issuer: tbs.issuer.to_string(),
        not_after,
        self_signed: tbs.issuer == tbs.subject,
    })
}

/// Eine Datei der Vertrauensliste.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub file: PathBuf,
    pub certs: Vec<CertInfo>,
}

/// Dateien direkt im Ordner, die als Zertifikat gelesen werden (ohne Verknüpfungen, höchstens [`MAX_FILES`]).
fn files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| EXTENSIONS.contains(&x.to_string_lossy().to_lowercase().as_str())).unwrap_or(false))
        .collect();
    out.sort();
    out.truncate(MAX_FILES);
    out
}

fn read_limited(p: &Path) -> Option<Vec<u8>> {
    let m = std::fs::symlink_metadata(p).ok()?;
    if !m.is_file() || m.len() > MAX_FILE {
        return None;
    }
    std::fs::read(p).ok()
}

/// Alle Zertifikate der Liste (DER) – Vertrauensanker für [`super::sign::verify`].
pub fn load(dir: &Path) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    for f in files(dir) {
        let Some(b) = read_limited(&f) else { continue };
        for c in super::sign::certs_from_bytes(&b) {
            if describe(&c).is_some() && !out.contains(&c) {
                out.push(c);
            }
        }
    }
    out
}

/// Die Liste zum Anzeigen: je Datei ihre Zertifikate.
pub fn list(dir: &Path) -> Vec<Entry> {
    files(dir)
        .into_iter()
        .filter_map(|f| {
            let b = read_limited(&f)?;
            let certs: Vec<CertInfo> = super::sign::certs_from_bytes(&b).iter().filter_map(|c| describe(c)).collect();
            Some(Entry { file: f, certs })
        })
        .collect()
}

/// Steht das Zertifikat (DER) schon in der Liste?
pub fn contains(dir: &Path, der: &[u8]) -> bool {
    let fp = fingerprint(der);
    list(dir).iter().any(|e| e.certs.iter().any(|c| c.fingerprint == fp))
}

/// Fehler beim Ändern der Liste.
#[derive(Debug, PartialEq)]
pub enum TrustError {
    /// Kein gültiges X.509-Zertifikat.
    NotACertificate,
    /// Datei zu groß, nicht lesbar oder kein Zertifikat darin.
    File(String),
    /// Das Zertifikat steht nur in einer Sammeldatei (mehrere Zertifikate) – nicht automatisch änderbar.
    InBundle(PathBuf),
    NotFound,
    Io(String),
}

impl std::fmt::Display for TrustError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use super::tr;
        match self {
            TrustError::NotACertificate => f.write_str(&tr("Kein gültiges Zertifikat", "Not a valid certificate")),
            TrustError::File(e) => write!(f, "{}: {e}", tr("Datei nicht lesbar", "File not readable")),
            TrustError::InBundle(p) => write!(f, "{}: {}", tr("Das Zertifikat steht in einer Sammeldatei – bitte dort von Hand entfernen", "The certificate is in a bundle file – please remove it there by hand"), p.display()),
            TrustError::NotFound => f.write_str(&tr("Nicht in der Vertrauensliste", "Not in the trust list")),
            TrustError::Io(e) => write!(f, "{}: {e}", tr("Speichern fehlgeschlagen", "Saving failed")),
        }
    }
}

/// Zertifikat (DER) aufnehmen. Dateiname = Fingerabdruck; steht es schon in der Liste, ändert sich nichts.
/// Liefert die Beschreibung des Zertifikats.
pub fn add(dir: &Path, der: &[u8]) -> Result<CertInfo, TrustError> {
    if der.len() as u64 > MAX_FILE {
        return Err(TrustError::NotACertificate);
    }
    let info = describe(der).ok_or(TrustError::NotACertificate)?;
    if contains(dir, der) {
        return Ok(info);
    }
    std::fs::create_dir_all(dir).map_err(|e| TrustError::Io(e.to_string()))?;
    let path = dir.join(format!("{}.cer", info.fingerprint));
    debug_assert!(valid_fingerprint(&info.fingerprint));
    super::write_atomic(&path, der, true).map_err(|e| TrustError::Io(e.0))?;
    Ok(info)
}

/// Zertifikate aus einer Datei (DER oder PEM, auch mehrere) aufnehmen.
pub fn import_file(dir: &Path, src: &Path) -> Result<Vec<CertInfo>, TrustError> {
    let b = read_limited(src).ok_or_else(|| TrustError::File(src.display().to_string()))?;
    let certs: Vec<Vec<u8>> = super::sign::certs_from_bytes(&b).into_iter().filter(|c| describe(c).is_some()).collect();
    if certs.is_empty() {
        return Err(TrustError::NotACertificate);
    }
    certs.iter().map(|c| add(dir, c)).collect()
}

/// Zertifikat mit diesem Fingerabdruck aus der Liste nehmen: löscht jede Datei direkt im Ordner, die genau dieses
/// eine Zertifikat enthält. Steht es (auch) in einer Sammeldatei, bleibt diese unberührt → [`TrustError::InBundle`].
pub fn remove(dir: &Path, fp: &str) -> Result<usize, TrustError> {
    if !valid_fingerprint(fp) {
        return Err(TrustError::NotFound);
    }
    let canon_dir = std::fs::canonicalize(dir).map_err(|_| TrustError::NotFound)?;
    let mut removed = 0;
    let mut bundle = None;
    for e in list(dir) {
        if !e.certs.iter().any(|c| c.fingerprint == fp) {
            continue;
        }
        if e.certs.len() != 1 {
            bundle = Some(e.file.clone());
            continue;
        }
        // Nur Dateien direkt in diesem Ordner (keine Verknüpfung, kein anderer Ort).
        let ok = std::fs::symlink_metadata(&e.file).map(|m| m.is_file()).unwrap_or(false)
            && std::fs::canonicalize(&e.file).ok().and_then(|p| p.parent().map(Path::to_path_buf)).as_deref() == Some(canon_dir.as_path());
        if !ok {
            continue;
        }
        std::fs::remove_file(&e.file).map_err(|x| TrustError::Io(x.to_string()))?;
        removed += 1;
    }
    match (removed, bundle) {
        (0, Some(b)) => Err(TrustError::InBundle(b)),
        (0, None) => Err(TrustError::NotFound),
        (n, _) => Ok(n),
    }
}

/// Welches Zertifikat müsste in die Liste, damit die Kette einer Signatur vertrauenswürdig wird? Von der Signatur aus
/// den Ausstellern in den mitgelieferten Zertifikaten folgen; ist das oberste selbst signiert (Stammzertifikat oder
/// selbst signiertes Signaturzertifikat), ist es der Kandidat. Fehlt das Stammzertifikat in der Signatur: `None`
/// (dann die Datei des Stammzertifikats von Hand hinzufügen).
pub fn candidate(signer: &[u8], chain: &[Vec<u8>]) -> Option<Vec<u8>> {
    use der::Decode;
    let parse = |b: &[u8]| x509_cert::Certificate::from_der(b).ok();
    let mut cur_der = signer.to_vec();
    let mut cur = parse(signer)?;
    for _ in 0..10 {
        let tbs = &cur.tbs_certificate;
        if tbs.issuer == tbs.subject {
            return Some(cur_der);
        }
        let next = chain.iter().find_map(|d| {
            let c = parse(d)?;
            (c.tbs_certificate.subject == tbs.issuer && c.tbs_certificate.serial_number != tbs.serial_number).then(|| (d.clone(), c))
        })?;
        cur_der = next.0;
        cur = next.1;
    }
    None
}
