//! Digitale Signatur im Helferprozess (#524): Signieren und Prüfen als Werkzeuge des Auftrags
//! ([`crate::pdf_tools::job::Tool::Sign`] / [`Tool::SignInfo`](crate::pdf_tools::job::Tool::SignInfo)).
//!
//! Das Passwort einer `.pfx`/`.p12`-Datei steht nur im Auftrag (stdin des Helfers) und wird nach Gebrauch überschrieben.
//! Unter Windows wählt die Oberfläche ein Zertifikat aus „Eigene Zertifikate“ (nur lesend gelistet); signiert wird hier
//! über CNG – eine PIN fragt Windows bzw. der Kartentreiber selbst ab.

use super::{Appearance, SigInfo, SignImage, SignRequest, Trust};
use crate::pdf_tools::redact::geom::{PageGeom, Rect};
use crate::pdf_tools::trust::{self, CertInfo};
use crate::pdf_tools::{read_input, tr, Password, Result, ToolError};
use std::path::{Path, PathBuf};

/// Größte Schlüsseldatei (Byte).
pub const MAX_KEY_FILE: u64 = 1 << 20;
/// Größtes Bild im Signaturkasten (Byte).
pub const MAX_IMAGE: u64 = 8 << 20;

/// Woher der Schlüssel kommt.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeySource {
    /// `.pfx`/`.p12`-Datei mit Passwort.
    Pfx { file: PathBuf, password: Password },
    /// Windows: Zertifikat aus „Eigene Zertifikate“ (SHA-1-Fingerabdruck als Hex, nur Kennung).
    WindowsStore { thumbprint: String },
}

/// Ecke für den sichtbaren Kasten (wie die Seite angezeigt wird).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Corner {
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
}

/// Wo die Signatur sichtbar ist.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Placement {
    Invisible,
    /// Kasten in einer Ecke; `page` 1-basiert, `None` = letzte Seite. Größe in Millimetern, Rand 10 mm.
    Corner { page: Option<u32>, corner: Corner, width_mm: f32, height_mm: f32 },
    /// In ein vorhandenes, leeres Signaturfeld.
    Field { name: String },
}

/// Auftrag „Signieren“.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SignOpts {
    pub key: KeySource,
    pub placement: Placement,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub contact: String,
    #[serde(default)]
    pub show_date: bool,
    /// Bild im Kasten (PNG/JPEG), optional.
    #[serde(default)]
    pub image: Option<PathBuf>,
}

/// Ein leeres Signaturfeld (Seite 1-basiert).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FieldView {
    pub name: String,
    pub page: u32,
}

/// Eine geprüfte Signatur mit dem Zertifikat, das der Vertrauensliste fehlen würde.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SigView {
    pub info: SigInfo,
    /// Kandidat für „Vertrauen“ (Stammzertifikat bzw. selbst signiertes Zertifikat), DER.
    pub candidate: Option<Vec<u8>>,
    pub candidate_info: Option<CertInfo>,
}

/// Ergebnis von „Signaturen prüfen“ bzw. dem Einlesen vor dem Signieren.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SignInfo {
    /// Index der Datei im Auftrag.
    pub file: usize,
    pub pages: u32,
    pub empty_fields: Vec<FieldView>,
    pub signatures: Vec<SigView>,
    /// Prüfung nicht möglich (Grund), die übrigen Angaben stimmen trotzdem.
    pub error: Option<String>,
}

/// Vertrauensanker: nur die eigene Liste im Datenordner (`pdf-trust`); ohne Ordner gibt es keinen Anker.
/// Stammzertifikate des Systems werden nie gelesen (Entscheidung „Vertrauensliste“ vom 2026-12-12).
pub fn trust_for(trust_dir: Option<&Path>) -> Trust {
    let own = trust_dir.map(trust::load).unwrap_or_default();
    Trust::own_list(&own)
}

/// Signaturen prüfen und leere Felder auflisten.
pub fn info(bytes: &[u8], file: usize, trust_dir: Option<&Path>) -> Result<SignInfo> {
    let doc = lopdf::Document::load_mem(bytes).map_err(crate::pdf_tools::pdf_err)?;
    let pages = doc.get_pages().len() as u32;
    let empty_fields = if doc.is_encrypted() { Vec::new() } else { super::empty_signature_fields(&doc).into_iter().map(|f| FieldView { name: f.name, page: f.page + 1 }).collect() };
    let mut out = SignInfo { file, pages, empty_fields, ..SignInfo::default() };
    if !super::has_signatures(&doc) {
        return Ok(out);
    }
    drop(doc);
    match super::verify(bytes, &trust_for(trust_dir)) {
        Ok(list) => {
            out.signatures = list
                .into_iter()
                .map(|info| {
                    let candidate = info.signer_cert.as_deref().and_then(|s| trust::candidate(s, &info.chain));
                    let candidate_info = candidate.as_deref().and_then(trust::describe);
                    SigView { info, candidate, candidate_info }
                })
                .collect();
        }
        Err(e) => out.error = Some(e),
    }
    Ok(out)
}

/// Zusammenfassung für den Bericht.
pub fn summary(i: &SignInfo) -> String {
    use super::SigStatus as S;
    if i.signatures.is_empty() {
        return match &i.error {
            Some(e) => format!("{}: {e}", tr("Prüfung nicht möglich", "Verification not possible")),
            None => tr("Keine Signaturen", "No signatures"),
        };
    }
    let count = |s: S| i.signatures.iter().filter(|v| v.info.status == s).count();
    format!(
        "{} {}: {} {}, {} {}, {} {}, {} {} – {}",
        i.signatures.len(),
        tr("Signatur(en)", "signature(s)"),
        count(S::Valid),
        tr("gültig", "valid"),
        count(S::ValidUntrusted),
        tr("gültig, Aussteller nicht vertrauenswürdig", "valid, issuer not trusted"),
        count(S::Invalid),
        tr("ungültig", "invalid"),
        count(S::Indeterminate),
        tr("nicht prüfbar", "indeterminate"),
        tr("Sperrstatus nicht geprüft (offline)", "revocation not checked (offline)")
    )
}

/// Rechteck des Kastens in einer Ecke (Benutzerraum), mit Seitendrehung.
pub fn corner_rect(g: &PageGeom, corner: Corner, width_mm: f32, height_mm: f32) -> Rect {
    let mm: f32 = 72.0 / 25.4;
    let (cw, ch) = (g.crop.width(), g.crop.height());
    // Angezeigte Größe (ohne UserUnit – Rechtecke stehen im Benutzerraum).
    let (dw, dh) = if g.rotate % 180 == 90 { (ch, cw) } else { (cw, ch) };
    let margin = (10.0 * mm).min(dw / 4.0).min(dh / 4.0);
    let w = (width_mm * mm).clamp(20.0, (dw - 2.0 * margin).max(20.0));
    let h = (height_mm * mm).clamp(10.0, (dh - 2.0 * margin).max(10.0));
    // Kasten in Anzeige-Koordinaten (Ursprung oben links, y nach unten).
    let (x, y) = match corner {
        Corner::TopLeft => (margin, margin),
        Corner::TopRight => (dw - margin - w, margin),
        Corner::BottomLeft => (margin, dh - margin - h),
        Corner::BottomRight => (dw - margin - w, dh - margin - h),
    };
    // Anzeige → Benutzerraum (Umkehrung von `PageGeom::to_image` bei Maßstab 1).
    let to_user = |px: f32, py: f32| -> (f32, f32) {
        let (u, v) = match g.rotate {
            90 => (py, px),
            180 => (cw - px, py),
            270 => (cw - py, ch - px),
            _ => (px, ch - py),
        };
        (g.crop.x0 + u, g.crop.y0 + v)
    };
    let (ax, ay) = to_user(x, y);
    let (bx, by) = to_user(x + w, y + h);
    Rect::new(ax, ay, bx, by)
}

fn appearance(bytes: &[u8], p: &Placement) -> Result<Appearance> {
    Ok(match p {
        Placement::Invisible => Appearance::Invisible,
        Placement::Field { name } => Appearance::ExistingField { name: name.clone() },
        Placement::Corner { page, corner, width_mm, height_mm } => {
            let doc = lopdf::Document::load_mem(bytes).map_err(crate::pdf_tools::pdf_err)?;
            let pages = doc.get_pages();
            let n = page.unwrap_or(pages.len() as u32);
            let Some(pid) = pages.get(&n) else {
                return Err(ToolError(format!("{} {n}", tr("Diese Seite gibt es nicht:", "This page does not exist:"))));
            };
            let g = PageGeom::of(&doc, *pid);
            Appearance::Visible { page: n - 1, rect: corner_rect(&g, *corner, *width_mm, *height_mm) }
        }
    })
}

fn image(path: &Path) -> Result<SignImage> {
    let data = read_input(path, MAX_IMAGE)?;
    let png = data.starts_with(b"\x89PNG\r\n\x1a\n");
    if !png && !data.starts_with(&[0xff, 0xd8, 0xff]) {
        return crate::pdf_tools::err("Bild im Kasten: nur PNG oder JPEG", "Image in the box: PNG or JPEG only");
    }
    Ok(SignImage { data, png })
}

/// Signieren: liefert die neue Datei.
pub fn run(bytes: &[u8], opts: &SignOpts) -> Result<Vec<u8>> {
    let req = SignRequest {
        appearance: appearance(bytes, &opts.placement)?,
        name: Some(opts.name.trim().to_string()).filter(|s| !s.is_empty()),
        reason: Some(opts.reason.trim().to_string()).filter(|s| !s.is_empty()),
        location: Some(opts.location.trim().to_string()).filter(|s| !s.is_empty()),
        contact: Some(opts.contact.trim().to_string()).filter(|s| !s.is_empty()),
        show_date: opts.show_date,
        image: match &opts.image {
            Some(p) => Some(image(p)?),
            None => None,
        },
        german: crate::state::lang() == crate::state::Lang::De,
    };
    let e = |e: super::SignError| ToolError(e.to_string());
    match &opts.key {
        KeySource::Pfx { file, password } => {
            let mut data = read_input(file, MAX_KEY_FILE)?;
            let signer = super::keys::PfxSigner::load(&data, password.as_str());
            super::keys::wipe(&mut data);
            super::sign(bytes, &signer.map_err(e)?, &req).map_err(e)
        }
        KeySource::WindowsStore { thumbprint } => {
            let t = parse_thumbprint(thumbprint).ok_or_else(|| ToolError(tr("Ungültige Zertifikatskennung", "Invalid certificate id")))?;
            store_sign(bytes, &t, &req)
        }
    }
}

/// SHA-1-Fingerabdruck aus 40 Hex-Zeichen.
pub fn parse_thumbprint(s: &str) -> Option<[u8; 20]> {
    let s = s.trim();
    if s.len() != 40 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut t = [0u8; 20];
    for (i, b) in t.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(t)
}

/// Fingerabdruck als Hex (Kennung für den Auftrag).
pub fn thumbprint_hex(t: &[u8; 20]) -> String {
    t.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(windows)]
fn store_sign(bytes: &[u8], t: &[u8; 20], req: &SignRequest) -> Result<Vec<u8>> {
    let e = |e: super::SignError| ToolError(e.to_string());
    let signer = super::winstore::NcryptSigner::from_store(t).map_err(e)?;
    super::sign(bytes, &signer, req).map_err(e)
}

#[cfg(not(windows))]
fn store_sign(_: &[u8], _: &[u8; 20], _: &SignRequest) -> Result<Vec<u8>> {
    crate::pdf_tools::err("Der Windows-Zertifikatspeicher gibt es nur unter Windows – bitte eine .pfx/.p12-Datei wählen", "The Windows certificate store only exists on Windows – please choose a .pfx/.p12 file")
}
