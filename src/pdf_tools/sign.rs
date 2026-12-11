//! Digitale Signatur (#524, Entscheidungen „Großes Interview“ Punkt 3 und „Detail-Runde H“).
//!
//! * Signieren: PAdES B-B (`ETSI.CAdES.detached`) über `underskrift`, **ohne Zeitstempel** und ohne Netz (keine
//!   Standard-Features der Crate, also kein TSA/OCSP/CRL, kein tokio/reqwest). Die Signatur wird – wie jede
//!   PDF-Signatur – als neuer Stand an eine Kopie angehängt; das Original bleibt unberührt, das Ergebnis ist eine
//!   neue Datei (`<name>-signiert.pdf`).
//! * Schlüssel: `.pfx`/`.p12`-Datei ([`keys::PfxSigner`], alle Plattformen) oder unter Windows der
//!   Zertifikatsspeicher des Benutzers inkl. Smartcard ([`winstore`], CNG/NCrypt; PIN-Abfrage macht Windows bzw. der
//!   Kartentreiber selbst). Private Schlüssel, Passwörter und PINs werden nie protokolliert, nie gespeichert und nach
//!   Gebrauch im Speicher überschrieben, soweit sie durch Paneldeck laufen.
//! * Sichtbarer Kasten (Name, Datum, Grund, Ort, optional Bild) an frei gewählter Stelle oder in einem vorhandenen,
//!   leeren Signaturfeld; oder unsichtbar.
//! * Prüfen ([`verify`]): nur lesend, offline – Unversehrtheit (ByteRange), CMS-Signatur, Kette gegen
//!   System-Stammzertifikate plus eigene Vertrauensliste. Sperrstatus wird **nicht** geprüft (das bräuchte Internet).

pub mod keys;
#[cfg(windows)]
pub mod winstore;

#[cfg(test)]
mod tests;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use lopdf::{Document, Object, ObjectId};
use underskrift::trust::{TrustStore, TrustStoreSet};
use underskrift::verify::SignatureVerifier;
use underskrift::visual::{
    Arrangement, Color, FontSpec, ImageConfig, ImageFormat, ImageScale, SignatureLayout, SignatureRect, Standard14Font, TextAlignment, TextConfig,
    TextLine, VisibleSignatureConfig,
};
use underskrift::{CryptoSigner, PadesLevel, PdfSigner, SigningOptions, SubFilter};

use super::redact::geom::{deref, Rect};
use super::redact::text::decode_pdf_string;

/// Platz für die CMS-Signatur im Dokument (Bytes). Reicht für RSA 4096 mit Kette aus mehreren Zertifikaten.
const CONTENT_SIZE: usize = 24 * 1024;

/// Mitgelieferte Schrift für Text außerhalb von ASCII (Helvetica ohne Kodierung kann keine Umlaute).
static FONT: &[u8] = include_bytes!("../../assets/fonts/CascadiaMono-Regular.ttf");

#[derive(Debug)]
pub enum SignError {
    /// Schlüsseldatei nicht lesbar, falsches Passwort oder Schlüsseltyp nicht unterstützt.
    Key(String),
    /// Das PDF lässt sich nicht signieren (verschlüsselt, kaputt, Feld/Seite ungültig).
    Document(String),
    /// Fehler beim Signieren selbst (Kartentreiber, Abbruch der PIN-Eingabe, …).
    Sign(String),
}

impl std::fmt::Display for SignError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SignError::Key(e) => write!(f, "Schlüssel: {e}"),
            SignError::Document(e) => write!(f, "Dokument: {e}"),
            SignError::Sign(e) => write!(f, "Signieren: {e}"),
        }
    }
}

/// Bild im sichtbaren Kasten.
#[derive(Clone, Debug)]
pub struct SignImage {
    pub data: Vec<u8>,
    /// `true` = PNG, sonst JPEG.
    pub png: bool,
}

/// Aussehen der Signatur.
#[derive(Clone, Debug)]
pub enum Appearance {
    Invisible,
    /// Kasten an frei gewählter Stelle (Seite 0-basiert, Rechteck im Benutzerraum).
    Visible { page: u32, rect: Rect },
    /// In ein vorhandenes, leeres Signaturfeld (Name aus [`empty_signature_fields`]).
    ExistingField { name: String },
}

/// Angaben zur Signatur. Alles optional außer dem Aussehen.
#[derive(Clone, Debug)]
pub struct SignRequest {
    pub appearance: Appearance,
    /// Angezeigter Name (Standard: Name aus dem Zertifikat).
    pub name: Option<String>,
    pub reason: Option<String>,
    pub location: Option<String>,
    pub contact: Option<String>,
    /// Datum im Kasten anzeigen (Zeit des Rechners – ohne Zeitstempel nur „behauptet“).
    pub show_date: bool,
    pub image: Option<SignImage>,
    /// Beschriftungen im Kasten auf Deutsch.
    pub german: bool,
}

impl Default for SignRequest {
    fn default() -> Self {
        SignRequest {
            appearance: Appearance::Invisible,
            name: None,
            reason: None,
            location: None,
            contact: None,
            show_date: true,
            image: None,
            german: true,
        }
    }
}

/// Ein leeres Signaturfeld der Quelle.
#[derive(Clone, Debug, PartialEq)]
pub struct EmptyField {
    pub name: String,
    pub page: u32,
    pub rect: Rect,
}

/// Standard-Dateiname der Ausgabe: `<name>-signiert.pdf` bzw. `<name>-signed.pdf`; nie überschreiben.
pub fn output_path(source: &Path, german: bool) -> PathBuf {
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "dokument".into());
    let suffix = if german { "signiert" } else { "signed" };
    let dir = source.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut p = dir.join(format!("{stem}-{suffix}.pdf"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem}-{suffix}-{n}.pdf"));
        n += 1;
    }
    p
}

/// Führt einen Future ohne Laufzeitumgebung aus. Ohne die Netz-Features von `underskrift` wartet `sign` auf nichts
/// und ist beim ersten Abfragen fertig; alles andere wäre ein Fehler (es soll nie im Hintergrund etwas laden).
fn run_now<F: Future>(f: F) -> Result<F::Output, SignError> {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    match f.as_mut().poll(&mut cx) {
        Poll::Ready(v) => Ok(v),
        Poll::Pending => Err(SignError::Sign("Signieren wollte warten (Netz?) – abgebrochen".into())),
    }
}

/// Leere Signaturfelder (`/FT /Sig` ohne `/V`) mit Seite und Rechteck.
pub fn empty_signature_fields(doc: &Document) -> Vec<EmptyField> {
    let mut out = Vec::new();
    for (n, pid) in doc.get_pages() {
        let Ok(p) = doc.get_dictionary(pid) else { continue };
        let Some(annots) = p.get(b"Annots").ok().and_then(|a| deref(doc, a).as_array().ok()) else { continue };
        for a in annots {
            let Ok(ad) = deref(doc, a).as_dict() else { continue };
            if ad.get(b"Subtype").and_then(|s| s.as_name()).ok() != Some(b"Widget") {
                continue;
            }
            if super::redact::copy::field_type(doc, ad).as_deref() != Some(b"Sig") || field_has_value(doc, ad) {
                continue;
            }
            let Some(rect) = ad.get(b"Rect").ok().and_then(|r| Rect::from_pdf(doc, r)) else { continue };
            out.push(EmptyField { name: field_name(doc, ad), page: n - 1, rect });
        }
    }
    out
}

fn field_has_value(doc: &Document, d: &lopdf::Dictionary) -> bool {
    let mut cur = d;
    for _ in 0..32 {
        if cur.has(b"V") {
            return true;
        }
        match cur.get(b"Parent").ok().map(|p| deref(doc, p)).and_then(|p| p.as_dict().ok()) {
            Some(p) => cur = p,
            None => return false,
        }
    }
    false
}

/// Vollständiger Feldname (`Eltern.Kind`).
fn field_name(doc: &Document, d: &lopdf::Dictionary) -> String {
    let mut parts = Vec::new();
    let mut cur = d;
    for _ in 0..32 {
        if let Ok(t) = cur.get(b"T").map(|t| deref(doc, t))
            && let Ok(s) = t.as_str()
        {
            parts.push(decode_pdf_string(s));
        }
        match cur.get(b"Parent").ok().map(|p| deref(doc, p)).and_then(|p| p.as_dict().ok()) {
            Some(p) => cur = p,
            None => break,
        }
    }
    parts.reverse();
    parts.join(".")
}

/// Hat das Dokument schon Signaturen?
pub fn has_signatures(doc: &Document) -> bool {
    doc.objects.values().any(|o| {
        let d = match o {
            Object::Dictionary(d) => d,
            _ => return false,
        };
        matches!(d.get(b"Type").and_then(|t| t.as_name()), Ok(b"Sig") | Ok(b"DocTimeStamp"))
            || (d.get(b"FT").and_then(|t| t.as_name()).ok() == Some(b"Sig") && d.has(b"V"))
    })
}

/// Entfernt ein leeres Signaturfeld (aus `/AcroForm /Fields` und `/Annots` der Seite) und schreibt das Dokument neu.
/// Nur erlaubt, solange das Dokument noch keine Signatur hat (sonst würde das Neuschreiben sie ungültig machen).
fn remove_empty_field(source: &[u8], name: &str) -> Result<(Vec<u8>, EmptyField), SignError> {
    let mut doc = Document::load_mem(source).map_err(|e| SignError::Document(e.to_string()))?;
    if has_signatures(&doc) {
        return Err(SignError::Document(
            "Das Dokument ist schon signiert – vorhandene Felder lassen sich dann nur in einem neuen Kasten unterschreiben".into(),
        ));
    }
    let field = empty_signature_fields(&doc).into_iter().find(|f| f.name == name).ok_or_else(|| SignError::Document(format!("Feld „{name}“ nicht gefunden")))?;
    let pid = doc.get_pages()[&(field.page + 1)];
    // Widget-Referenz(en) des Felds auf der Seite finden.
    let annots: Vec<Object> = doc
        .get_dictionary(pid)
        .ok()
        .and_then(|p| p.get(b"Annots").ok())
        .map(|a| deref(&doc, a).as_array().cloned().unwrap_or_default())
        .unwrap_or_default();
    let mut removed: Vec<ObjectId> = Vec::new();
    let keep: Vec<Object> = annots
        .into_iter()
        .filter(|a| {
            let is = deref(&doc, a).as_dict().map(|ad| field_name(&doc, ad) == name && super::redact::copy::field_type(&doc, ad).as_deref() == Some(b"Sig")).unwrap_or(false);
            if is && let Ok(id) = a.as_reference() {
                removed.push(id);
            }
            !is
        })
        .collect();
    if let Ok(p) = doc.get_dictionary_mut(pid) {
        p.set("Annots", Object::Array(keep));
    }
    // Aus /Fields (oder /Kids des Elternfelds) austragen.
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        if let Ok(Object::Dictionary(d)) = doc.get_object_mut(id) {
            for key in [&b"Fields"[..], b"Kids"] {
                if let Ok(Object::Array(a)) = d.get_mut(key) {
                    a.retain(|x| x.as_reference().map(|r| !removed.contains(&r)).unwrap_or(true));
                }
            }
        }
    }
    doc.prune_objects();
    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| SignError::Document(e.to_string()))?;
    Ok((out, field))
}

/// Anzeigename aus dem Zertifikat (CN, sonst ganzer Subject-Name).
pub fn certificate_name(cert_der: &[u8]) -> Option<String> {
    use der::Decode;
    let c = x509_cert::Certificate::from_der(cert_der).ok()?;
    let subject = c.tbs_certificate.subject;
    for rdn in subject.0.iter() {
        for atv in rdn.0.iter() {
            if atv.oid == const_oid::db::rfc4519::CN {
                if let Ok(s) = atv.value.decode_as::<der::asn1::Utf8StringRef<'_>>() {
                    return Some(s.as_str().to_string());
                }
                if let Ok(s) = atv.value.decode_as::<der::asn1::PrintableStringRef<'_>>() {
                    return Some(s.as_str().to_string());
                }
            }
        }
    }
    Some(subject.to_string())
}

/// Signiert `source` und liefert die neue Datei. Das Original wird nicht verändert.
pub fn sign(source: &[u8], signer: &dyn CryptoSigner, req: &SignRequest) -> Result<Vec<u8>, SignError> {
    let probe = Document::load_mem(source).map_err(|e| SignError::Document(e.to_string()))?;
    if probe.is_encrypted() || probe.was_encrypted() {
        return Err(SignError::Document("verschlüsselte PDFs erst entsperren".into()));
    }
    let n_pages = probe.get_pages().len() as u32;
    let (data, page, rect, field_name) = match &req.appearance {
        Appearance::Invisible => (source.to_vec(), 0, None, unique_field_name(&probe)),
        Appearance::Visible { page, rect } => {
            if *page >= n_pages {
                return Err(SignError::Document(format!("Seite {} gibt es nicht", page + 1)));
            }
            if rect.is_empty() || !rect.is_finite() {
                return Err(SignError::Document("leerer Signaturkasten".into()));
            }
            (source.to_vec(), *page, Some(*rect), unique_field_name(&probe))
        }
        Appearance::ExistingField { name } => {
            let (d, f) = remove_empty_field(source, name)?;
            (d, f.page, Some(f.rect), f.name)
        }
    };
    let cert_name = certificate_name(signer.certificate_der());
    let name = req.name.clone().filter(|s| !s.trim().is_empty()).or(cert_name).unwrap_or_default();
    let mut options = SigningOptions {
        sub_filter: SubFilter::Pades,
        pades_level: PadesLevel::BB,
        digest_algorithm: signer.digest_algorithm(),
        field_name,
        page,
        reason: req.reason.clone().map(|s| pdf_text_for_underskrift(&s)),
        location: req.location.clone().map(|s| pdf_text_for_underskrift(&s)),
        contact_info: req.contact.clone().map(|s| pdf_text_for_underskrift(&s)),
        content_size: CONTENT_SIZE,
        ..SigningOptions::default()
    };
    if let Some(r) = rect {
        options.visible_signature = Some(visible_config(page, r, &name, req));
    }
    let signed = run_now(PdfSigner::new().options(options).sign(&data, signer))?.map_err(|e| SignError::Sign(e.to_string()))?;
    Ok(signed)
}

/// `underskrift` schreibt Grund/Ort als rohe UTF-8-Bytes. Für ASCII ist das richtig; sonst wird ein UTF-8-BOM
/// vorangestellt (PDF 2.0: Textstring in UTF-8), damit Umlaute nicht als PDFDocEncoding missdeutet werden.
fn pdf_text_for_underskrift(s: &str) -> String {
    if s.is_ascii() { s.to_string() } else { format!("\u{FEFF}{s}") }
}

fn unique_field_name(doc: &Document) -> String {
    let existing: Vec<String> = doc
        .objects
        .values()
        .filter_map(|o| o.as_dict().ok())
        .filter(|d| d.has(b"FT"))
        .map(|d| field_name(doc, d))
        .collect();
    (1..).map(|i| format!("Signatur{i}")).find(|n| !existing.contains(n)).unwrap_or_else(|| "Signatur".into())
}

fn visible_config(page: u32, r: Rect, name: &str, req: &SignRequest) -> VisibleSignatureConfig {
    let de = req.german;
    let mut lines = Vec::new();
    if !name.is_empty() {
        lines.push(TextLine::new(if de { format!("Digital signiert von {name}") } else { format!("Digitally signed by {name}") }).bold());
    }
    if req.show_date {
        let now = chrono::Local::now();
        let d = if de { now.format("%d.%m.%Y %H:%M %:z") } else { now.format("%Y-%m-%d %H:%M %:z") };
        lines.push(TextLine::new(if de { format!("Datum: {d}") } else { format!("Date: {d}") }));
    }
    if let Some(x) = req.reason.as_ref().filter(|s| !s.trim().is_empty()) {
        lines.push(TextLine::new(if de { format!("Grund: {x}") } else { format!("Reason: {x}") }));
    }
    if let Some(x) = req.location.as_ref().filter(|s| !s.trim().is_empty()) {
        lines.push(TextLine::new(if de { format!("Ort: {x}") } else { format!("Location: {x}") }));
    }
    let ascii = lines.iter().all(|l| l.text.is_ascii());
    let font = if ascii {
        FontSpec::Standard14(Standard14Font::Helvetica)
    } else {
        FontSpec::Embedded { data: FONT.to_vec(), name: "CascadiaMono-Regular".into() }
    };
    let text = TextConfig {
        lines,
        font,
        font_size: (r.height() / 6.0).clamp(5.0, 11.0),
        color: Color::black(),
        alignment: TextAlignment::Left,
        line_spacing: 1.2,
        padding: 3.0,
    };
    let layout = match &req.image {
        Some(img) => SignatureLayout::ImageAndText {
            image: ImageConfig {
                data: img.data.clone(),
                format: if img.png { ImageFormat::Png } else { ImageFormat::Jpeg },
                scale: ImageScale::FitPreserveAspect,
            },
            text,
            arrangement: Arrangement::ImageLeftTextRight,
        },
        None => SignatureLayout::TextOnly(text),
    };
    VisibleSignatureConfig {
        page,
        rect: SignatureRect::Absolute { llx: r.x0, lly: r.y0, urx: r.x1, ury: r.y1 },
        layout,
        background_color: None,
        border: None,
    }
}

/// Ergebnis der Prüfung einer Signatur.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SigStatus {
    /// Unverändert, Signatur gültig, Kette führt zu einem vertrauenswürdigen Stammzertifikat.
    Valid,
    /// Unverändert und Signatur gültig, aber Aussteller nicht vertrauenswürdig (z. B. selbst signiert).
    ValidUntrusted,
    /// Signatur oder signierter Bereich ungültig.
    Invalid,
    /// Nicht prüfbar (unbekannter Algorithmus, fehlende Daten).
    Indeterminate,
}

#[derive(Clone, Debug)]
pub struct SigInfo {
    pub field: String,
    pub status: SigStatus,
    pub signer: Option<String>,
    /// Signierzeit laut Dokument (`/M`) – ohne Zeitstempel nur behauptet.
    pub claimed_time: Option<String>,
    pub covers_whole_document: bool,
    /// Nach dieser Signatur wurde das Dokument weiter geändert.
    pub modified_after: bool,
    pub trust_anchor: Option<String>,
    /// Hinweise der Prüfung (z. B. Integritätsprobleme).
    pub issues: Vec<String>,
}

/// Vertrauensanker für die Prüfung: System-Stammzertifikate plus eigene Liste (DER).
#[derive(Clone, Debug, Default)]
pub struct Trust {
    pub roots: Vec<Vec<u8>>,
}

impl Trust {
    /// System-Stammzertifikate (nur lesend) plus `extra` (eigene Vertrauensliste).
    pub fn system_plus(extra: &[Vec<u8>]) -> Trust {
        let mut roots = system_roots();
        roots.extend(extra.iter().cloned());
        Trust { roots }
    }
}

/// Stammzertifikate des Systems, nur gelesen. Windows: Speicher „ROOT“ (Benutzer + Computer); Linux/macOS: über
/// `rustls-native-certs` (ca-certificates bzw. Schlüsselbund).
pub fn system_roots() -> Vec<Vec<u8>> {
    #[cfg(windows)]
    {
        winstore::root_certificates()
    }
    #[cfg(not(windows))]
    {
        rustls_native_certs::load_native_certs().certs.into_iter().map(|c| c.as_ref().to_vec()).collect()
    }
}

/// Liest eine eigene Vertrauensliste: alle `.cer`/`.crt`/`.der`/`.pem`-Dateien eines Ordners (nicht rekursiv).
pub fn load_trust_dir(dir: &Path) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        let ext = p.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !matches!(ext.as_str(), "cer" | "crt" | "der" | "pem") {
            continue;
        }
        let Ok(b) = std::fs::read(&p) else { continue };
        if b.len() > 1 << 20 {
            continue;
        }
        out.extend(certs_from_bytes(&b));
    }
    out
}

/// DER-Zertifikate aus DER- oder PEM-Bytes.
pub fn certs_from_bytes(b: &[u8]) -> Vec<Vec<u8>> {
    use base64::Engine;
    let Ok(text) = std::str::from_utf8(b) else { return vec![b.to_vec()] };
    if !text.contains("-----BEGIN CERTIFICATE-----") {
        return vec![b.to_vec()];
    }
    let mut out = Vec::new();
    for block in text.split("-----BEGIN CERTIFICATE-----").skip(1) {
        let Some(end) = block.find("-----END CERTIFICATE-----") else { continue };
        let b64: String = block[..end].chars().filter(|c| !c.is_whitespace()).collect();
        if let Ok(d) = base64::engine::general_purpose::STANDARD.decode(b64) {
            out.push(d);
        }
    }
    out
}

/// Prüft alle Signaturen – nur lesend, offline, ohne Sperrprüfung. Ohne Signaturen: leere Liste.
pub fn verify(pdf: &[u8], trust: &Trust) -> Result<Vec<SigInfo>, String> {
    let mut store = TrustStore::new();
    for r in &trust.roots {
        // Unlesbare Einträge des Systemspeichers überspringen.
        let _ = store.add_der_certificate(r);
    }
    let set = TrustStoreSet::new().with_sig_store(store);
    let verifier = SignatureVerifier::new(&set).allow_online(false);
    let report = match verifier.verify_pdf(pdf) {
        Ok(r) => r,
        Err(e) => {
            let s = e.to_string();
            if s.to_lowercase().contains("no signature") {
                return Ok(Vec::new());
            }
            return Err(s);
        }
    };
    Ok(report
        .signatures
        .into_iter()
        .map(|s| {
            use underskrift::verify::report::SignatureStatus as S;
            let status = match s.status {
                S::Valid => SigStatus::Valid,
                S::ValidButUntrusted => SigStatus::ValidUntrusted,
                S::Invalid => SigStatus::Invalid,
                S::Indeterminate => SigStatus::Indeterminate,
            };
            SigInfo {
                field: s.field_name,
                status,
                signer: s.signer_name,
                claimed_time: s.signing_time,
                covers_whole_document: s.covers_whole_document,
                // underskrift setzt `modifications_after_signing` nur, wenn die Signatur ihren eigenen Stand nicht ganz
                // abdeckt; „danach geändert“ heißt hier: der signierte Bereich reicht nicht bis zum Dateiende.
                modified_after: !s.covers_whole_document || s.modifications_after_signing,
                trust_anchor: s.trust_anchor,
                issues: s.integrity_issues,
            }
        })
        .collect())
}
