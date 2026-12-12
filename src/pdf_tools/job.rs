//! Aufträge und Stapelverarbeitung (Entscheidung G): ein Werkzeug auf viele Dateien, Ergebnisse neben der Quelle mit
//! Anhang oder in einem Zielordner, Überschreiben nur mit Haken, Bericht je Datei. Werkzeugketten (PDF → PDF, z. B.
//! Komprimieren → OCR → Schützen) laufen im Speicher und schreiben am Ende eine Datei.
//!
//! Ein [`Job`] ist serialisierbar: die Oberfläche schickt ihn über stdin an den Helferprozess ([`super::worker`]),
//! der [`Event`]s als JSON-Zeilen zurückmeldet. Das Passwort steht nur im Auftrag (nie in Argumenten oder Dateien).

use super::compare::{self, CompareOpts};
use super::compress::{self, Level};
use super::merge::{self, MergeError, MergeOpts};
use super::convert::images_pdf::{self, ImagesOpts};
use super::convert::pdf_images::{self, RenderOpts};
use super::convert::pdf_text::{self, PdfTextOpts};
use super::convert::text_pdf::{self, TextOpts};
use super::ocr::{self, OcrOpts, TextOut};
use super::protect::{self, ProtectOpts};
use super::redact::job::{self as redact_job, FindOpts, Preview, RedactOpts};
use super::render;
use super::sign::job::{self as sign_job, SignInfo, SignOpts};
use super::{human_size, load_pdf, output_path, read_input, require_unlocked_for_edit, tr, write_atomic, OutputOpts, Password, Result, MAX_FILE, MAX_TEXT};
use std::path::{Path, PathBuf};

/// Ein Schritt einer Werkzeugkette (PDF → PDF).
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum Step {
    Compress { level: Level },
    Ocr { opts: OcrOpts },
    Protect { opts: ProtectOpts },
}

/// Das Werkzeug eines Auftrags.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum Tool {
    /// Bilder → PDF; `combine` = alle Bilder in ein PDF (sonst je Bild eins).
    ImagesToPdf { opts: ImagesOpts, combine: bool },
    TextToPdf { opts: TextOpts },
    /// PDF → .txt bzw. .md.
    PdfToText { opts: PdfTextOpts, markdown: bool },
    PdfToImages { opts: RenderOpts },
    ExtractImages { pages: String },
    Compress { level: Level },
    Protect { opts: ProtectOpts },
    Unlock,
    Compare { opts: CompareOpts },
    Ocr { opts: OcrOpts },
    Chain { steps: Vec<Step> },
    /// Schwärzen, Schritt 1: Treffer suchen (Vorschau zum Abhaken, Meldung [`Event::RedactPreview`]). Genau eine Datei.
    RedactFind { opts: FindOpts },
    /// Schwärzen (Teil 2): abgehakte Treffer und ganze Seiten. Genau eine Datei; Ergebnis immer eine neue Datei.
    Redact { opts: RedactOpts },
    /// Digital signieren (PAdES B-B, offline). Ergebnis immer eine neue Datei.
    Sign { opts: SignOpts },
    /// Mehrere PDFs in der Reihenfolge von `inputs` zu einer neuen PDF zusammenfügen (dieselbe Datei darf mehrfach
    /// vorkommen). Ergebnis immer eine neue Datei neben der ersten Eingabe bzw. im Zielordner.
    Merge { opts: MergeOpts },
    /// Signaturen prüfen und leere Signaturfelder auflisten (Meldung [`Event::Signatures`]). `trust_dir` = eigene
    /// Vertrauensliste (`<Datenordner>/pdf-trust`).
    SignInfo { trust_dir: Option<PathBuf> },
}

impl Tool {
    /// Dürfen Agenten (MCP, Stufe Steuern) das Werkzeug starten? Nie: Schützen/Entsperren/Schwärzen/Signieren
    /// (Entscheidung M) – auch nicht deren Vorschau bzw. Prüfung.
    pub fn allowed_for_agent(&self) -> bool {
        match self {
            Tool::Protect { .. } | Tool::Unlock | Tool::RedactFind { .. } | Tool::Redact { .. } | Tool::Sign { .. } | Tool::SignInfo { .. } => false,
            Tool::Chain { steps } => !steps.iter().any(|s| matches!(s, Step::Protect { .. })),
            _ => true,
        }
    }
}

/// Ein Auftrag.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Job {
    pub tool: Tool,
    pub inputs: Vec<PathBuf>,
    #[serde(default)]
    pub output: OutputOpts,
    /// Passwort der Eingabe(n), nur wenn nötig.
    #[serde(default)]
    pub password: Option<Password>,
    /// Sprache der Meldungen (`de`/`en`).
    #[serde(default)]
    pub lang: String,
    /// Anderer Ort der gepinnten PDFium-Bibliothek (`None` = Programmordner); wird nur mit passendem SHA-256 geladen
    /// ([`crate::pdf::engine::bind`]).
    #[serde(default)]
    pub pdfium: Option<PathBuf>,
}

/// Bericht zu einer Eingabedatei.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct FileReport {
    pub input: PathBuf,
    pub ok: bool,
    pub outputs: Vec<PathBuf>,
    /// Ergebnis bzw. Fehler in einem Satz.
    pub message: String,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Meldung des Helferprozesses.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Event {
    Progress { file: usize, files: usize, text: String },
    File(FileReport),
    Done { ok: usize, failed: usize },
    Error { message: String },
    /// Treffer der Schwärz-Vorschau ([`Tool::RedactFind`]).
    RedactPreview(Preview),
    /// Signaturen und leere Felder einer Datei ([`Tool::SignInfo`]).
    Signatures(SignInfo),
}

/// Auftrag ausführen; `emit` erhält Fortschritt und Berichte.
pub fn run_job(job: &Job, emit: &mut dyn FnMut(Event)) {
    if job.inputs.is_empty() {
        emit(Event::Error { message: tr("Keine Dateien gewählt", "No files selected") });
        return;
    }
    let (mut ok, mut failed) = (0, 0);
    let mut report = |r: FileReport, emit: &mut dyn FnMut(Event)| {
        if r.ok {
            ok += 1;
        } else {
            failed += 1;
        }
        emit(Event::File(r));
    };
    match &job.tool {
        Tool::ImagesToPdf { opts, combine: true } => {
            emit(Event::Progress { file: 0, files: 1, text: tr("Bilder → PDF", "Images → PDF") });
            let first = job.inputs[0].clone();
            let r = images_combined(job, opts);
            report(file_report(&first, r), emit);
        }
        Tool::Compare { opts } => {
            emit(Event::Progress { file: 0, files: 1, text: tr("Vergleichen", "Comparing") });
            let first = job.inputs[0].clone();
            let r = compare_files(job, opts);
            report(file_report(&first, r), emit);
        }
        Tool::Merge { opts } => {
            let first = job.inputs[0].clone();
            match merge_files(job, opts, emit) {
                Ok(r) => report(file_report(&first, Ok(r)), emit),
                // Je Datei ein Fehler; es entsteht keine Ausgabe.
                Err(MergeError::Files(list)) => {
                    for (i, message) in list {
                        report(FileReport { input: job.inputs[i].clone(), ok: false, outputs: Vec::new(), message, notes: Vec::new() }, emit);
                    }
                }
                Err(MergeError::Other(e)) => report(file_report(&first, Err(e)), emit),
            }
        }
        Tool::RedactFind { .. } | Tool::Redact { .. } if job.inputs.len() != 1 => {
            emit(Event::Error { message: tr("Zum Schwärzen genau ein PDF wählen", "Select exactly one PDF to redact") });
            return;
        }
        _ => {
            let n = job.inputs.len();
            for (i, input) in job.inputs.iter().enumerate() {
                emit(Event::Progress { file: i, files: n, text: input.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default() });
                let r = match run_secure(job, i, input, emit) {
                    Some(r) => r,
                    None => run_one(job, input),
                };
                report(file_report(input, r), emit);
            }
        }
    }
    emit(Event::Done { ok, failed });
}

/// Ergebnis eines Laufs: Ausgaben, Satz, Hinweise.
type Outcome = Result<(Vec<PathBuf>, String, Vec<String>)>;

fn file_report(input: &Path, r: Outcome) -> FileReport {
    match r {
        Ok((outputs, message, notes)) => FileReport { input: input.to_path_buf(), ok: true, outputs, message, notes },
        Err(e) => FileReport { input: input.to_path_buf(), ok: false, outputs: Vec::new(), message: e.0, notes: Vec::new() },
    }
}

fn write(job: &Job, src: &Path, extra: &str, ext: &str, bytes: &[u8]) -> Result<PathBuf> {
    let p = output_path(src, extra, ext, &job.output)?;
    write_atomic(&p, bytes, job.output.overwrite)?;
    Ok(p)
}

fn pdfium(job: &Job) -> Result<&'static pdfium_render::prelude::Pdfium> {
    render::load(job.pdfium.as_deref())
}

fn run_one(job: &Job, input: &Path) -> Outcome {
    let pw = job.password.as_ref();
    match &job.tool {
        Tool::ImagesToPdf { opts, .. } => {
            let bytes = read_input(input, MAX_FILE)?;
            let name = input.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            let (pdf, notes) = images_pdf::images_to_pdf(&[(name, bytes)], opts)?;
            let out = write(job, input, "", "pdf", &pdf)?;
            Ok((vec![out], tr("PDF erstellt", "PDF created"), notes))
        }
        Tool::TextToPdf { opts } => {
            let bytes = read_input(input, MAX_TEXT)?;
            let text = decode_text(&bytes);
            let ext = input.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            let md = opts.markdown.unwrap_or(matches!(ext.as_str(), "md" | "markdown" | "mdown" | "mkd"));
            let r = text_pdf::text_to_pdf(&text, md, opts)?;
            let out = write(job, input, "", "pdf", &r.bytes)?;
            Ok((vec![out], format!("{} {} {}", tr("PDF erstellt,", "PDF created,"), r.pages, tr("Seite(n)", "page(s)")), r.notes))
        }
        Tool::PdfToText { opts, markdown } => {
            let bytes = read_input(input, MAX_FILE)?;
            let l = load_pdf(&bytes, pw)?;
            let s = if *markdown { pdf_text::to_markdown(&l.doc, opts)? } else { pdf_text::to_text(&l.doc, opts)? };
            let mut notes = Vec::new();
            if s.trim().is_empty() {
                notes.push(tr("Kein Text gefunden – evtl. ein Scan (OCR verwenden)", "No text found – possibly a scan (use OCR)"));
            }
            let out = write(job, input, "", if *markdown { "md" } else { "txt" }, s.as_bytes())?;
            Ok((vec![out], tr("Text gespeichert", "Text saved"), notes))
        }
        Tool::PdfToImages { opts } => {
            let bytes = read_input(input, MAX_FILE)?;
            let p = pdfium(job)?;
            let mut doc = render::open(p, &bytes, pw)?;
            let mut outs = Vec::new();
            let notes = pdf_images::render_pages(&mut doc, opts, &mut |page, data| {
                outs.push(write(job, input, &format!("-p{page}"), opts.format.ext(), &data)?);
                Ok(())
            })?;
            let msg = format!("{} {}", outs.len(), tr("Bild(er) gespeichert", "image(s) saved"));
            Ok((outs, msg, notes))
        }
        Tool::ExtractImages { pages } => {
            let bytes = read_input(input, MAX_FILE)?;
            let l = load_pdf(&bytes, pw)?;
            let (imgs, skipped) = pdf_images::extract_images(&l.doc, pages)?;
            let mut outs = Vec::new();
            for im in imgs {
                outs.push(write(job, input, &format!("-p{}-{}", im.page, im.index), im.ext, &im.bytes)?);
            }
            let mut notes = Vec::new();
            if skipped > 0 {
                notes.push(format!("{skipped} {}", tr("Bild(er) in nicht unterstützten Formaten übersprungen", "image(s) in unsupported formats skipped")));
            }
            let msg = format!("{} {}", outs.len(), tr("Bild(er) herausgezogen", "image(s) extracted"));
            Ok((outs, msg, notes))
        }
        Tool::Compress { level } => {
            let bytes = read_input(input, MAX_FILE)?;
            let mut l = load_pdf(&bytes, pw)?;
            let mut notes: Vec<String> = require_unlocked_for_edit(&l)?.into_iter().collect();
            let c = compress::compress(&mut l.doc, *level)?;
            let (before, after) = (bytes.len() as u64, c.bytes.len() as u64);
            if after >= before {
                return Ok((Vec::new(), format!("{} ({})", tr("Nicht kleiner geworden – Original bleibt", "Not smaller – original kept"), human_size(before)), notes));
            }
            if c.images_recoded > 0 {
                notes.push(format!("{} {}", c.images_recoded, tr("Bild(er) neu kodiert", "image(s) re-encoded")));
            }
            let out = write(job, input, "", "pdf", &c.bytes)?;
            let pct = 100.0 - after as f64 * 100.0 / before.max(1) as f64;
            Ok((vec![out], format!("{} → {} (−{pct:.0} %)", human_size(before), human_size(after)), notes))
        }
        Tool::Protect { opts } => {
            let bytes = read_input(input, MAX_FILE)?;
            let mut l = load_pdf(&bytes, pw)?;
            if l.doc.was_encrypted() {
                return super::err("Das PDF ist schon geschützt – erst entsperren", "The PDF is already protected – unlock it first");
            }
            let (pdf, notes) = protect::protect(&mut l.doc, opts)?;
            let out = write(job, input, "", "pdf", &pdf)?;
            Ok((vec![out], tr("Mit AES-256 geschützt", "Protected with AES-256"), notes))
        }
        Tool::Unlock => {
            let bytes = read_input(input, MAX_FILE)?;
            let Some(pw) = pw else { return super::err("Bitte das Passwort eingeben", "Please enter the password") };
            let pdf = protect::unlock(&bytes, pw)?;
            let out = write(job, input, "", "pdf", &pdf)?;
            Ok((vec![out], tr("Schutz entfernt", "Protection removed"), Vec::new()))
        }
        Tool::Ocr { opts } => {
            let bytes = read_input(input, MAX_FILE)?;
            let mut l = load_pdf(&bytes, pw)?;
            let mut notes: Vec<String> = require_unlocked_for_edit(&l)?.into_iter().collect();
            let r = ocr_doc(job, &bytes, &mut l.doc, opts)?;
            notes.extend(r.notes);
            let mut outs = vec![write(job, input, "", "pdf", &r.pdf)?];
            match opts.text_out {
                TextOut::None => {}
                TextOut::Txt => outs.push(write(job, input, "", "txt", ocr::text_output(&r.text, false).as_bytes())?),
                TextOut::Md => outs.push(write(job, input, "", "md", ocr::text_output(&r.text, true).as_bytes())?),
            }
            let msg = format!("{} {}, {} {}", r.recognized, tr("Seite(n) erkannt", "page(s) recognized"), r.skipped, tr("übersprungen", "skipped"));
            Ok((outs, msg, notes))
        }
        Tool::Chain { steps } => {
            if steps.is_empty() {
                return super::err("Die Kette ist leer", "The chain is empty");
            }
            if steps.iter().rev().skip(1).any(|s| matches!(s, Step::Protect { .. })) {
                return super::err("Schützen muss der letzte Schritt sein", "Protect must be the last step");
            }
            let original = read_input(input, MAX_FILE)?;
            let mut bytes = original.clone();
            let mut notes = Vec::new();
            let mut first = true;
            for s in steps {
                let mut l = load_pdf(&bytes, if first { pw } else { None })?;
                if first {
                    notes.extend(require_unlocked_for_edit(&l)?);
                }
                first = false;
                bytes = match s {
                    Step::Compress { level } => {
                        let c = compress::compress(&mut l.doc, *level)?;
                        if c.bytes.len() < bytes.len() { c.bytes } else { bytes }
                    }
                    Step::Ocr { opts } => {
                        let r = ocr_doc(job, &bytes, &mut l.doc, opts)?;
                        notes.extend(r.notes);
                        r.pdf
                    }
                    Step::Protect { opts } => protect::protect(&mut l.doc, opts)?.0,
                };
            }
            let out = write(job, input, "", "pdf", &bytes)?;
            Ok((vec![out], format!("{} → {}", human_size(original.len() as u64), human_size(bytes.len() as u64)), notes))
        }
        Tool::Compare { .. } | Tool::Merge { .. } => unreachable!("handled in run_job"),
        Tool::RedactFind { .. } | Tool::Redact { .. } | Tool::Sign { .. } | Tool::SignInfo { .. } => unreachable!("handled in run_secure"),
    }
}

/// Schwärzen und Signieren (#524 Teil 2); `None` = anderes Werkzeug. Ausgaben sind immer neue Dateien: `overwrite`
/// gilt hier nie, ein leerer Anhang wird durch den Standard ersetzt (`-geschwärzt`, `-signiert`).
fn run_secure(job: &Job, index: usize, input: &Path, emit: &mut dyn FnMut(Event)) -> Option<Outcome> {
    let safe_write = |default_suffix: (&str, &str), bytes: &[u8]| -> Result<PathBuf> {
        let mut o = job.output.clone();
        o.overwrite = false;
        if o.suffix.trim().is_empty() {
            o.suffix = tr(default_suffix.0, default_suffix.1);
        }
        let p = output_path(input, "", "pdf", &o)?;
        write_atomic(&p, bytes, false)?;
        Ok(p)
    };
    Some(match &job.tool {
        Tool::RedactFind { opts } => (|| {
            let bytes = read_input(input, MAX_FILE)?;
            let preview = redact_job::preview(&bytes, job.password.as_ref(), pdfium(job)?, opts)?;
            let msg = format!("{} {}{}", preview.hits.len(), tr("Treffer", "hit(s)"), if preview.truncated { tr(" (gekürzt)", " (truncated)") } else { String::new() });
            emit(Event::RedactPreview(preview));
            Ok((Vec::new(), msg, Vec::new()))
        })(),
        Tool::Redact { opts } => (|| {
            let bytes = read_input(input, MAX_FILE)?;
            let (pdf, rep, ocr_name) = redact_job::run(&bytes, job.password.as_ref(), pdfium(job)?, opts)?;
            let out = safe_write(("-geschwärzt", "-redacted"), &pdf)?;
            let (msg, notes) = redact_job::describe(&rep, ocr_name.as_deref());
            Ok((vec![out], msg, notes))
        })(),
        Tool::Sign { opts } => (|| {
            let bytes = read_input(input, MAX_FILE)?;
            let pdf = sign_job::run(&bytes, opts)?;
            let out = safe_write(("-signiert", "-signed"), &pdf)?;
            Ok((vec![out], tr("Digital signiert (PAdES B-B, ohne Zeitstempel)", "Digitally signed (PAdES B-B, without timestamp)"), Vec::new()))
        })(),
        Tool::SignInfo { trust_dir } => (|| {
            let bytes = read_input(input, MAX_FILE)?;
            let info = sign_job::info(&bytes, index, trust_dir.as_deref())?;
            let msg = sign_job::summary(&info);
            emit(Event::Signatures(info));
            Ok((Vec::new(), msg, Vec::new()))
        })(),
        _ => return None,
    })
}

fn ocr_doc(job: &Job, bytes: &[u8], doc: &mut lopdf::Document, opts: &OcrOpts) -> Result<ocr::OcrResult> {
    let mut engine = ocr::engine(opts)?;
    // PDFium nur, wenn vorhanden – reine Scans gehen auch ohne
    let p = pdfium(job).ok();
    let mut rdoc = match p {
        Some(p) => Some(render::open(p, bytes, job.password.as_ref())?),
        None => None,
    };
    let r = rdoc.as_mut().map(|d| d as &mut dyn render::PageRenderer);
    let mut res = ocr::ocr_document(doc, opts, engine.as_mut(), r, &mut |_, _| {})?;
    res.notes.insert(0, format!("{}: {}", tr("Texterkennung", "Text recognition"), engine.name()));
    Ok(res)
}

fn images_combined(job: &Job, opts: &ImagesOpts) -> Outcome {
    let mut imgs = Vec::new();
    let mut total = 0u64;
    for p in &job.inputs {
        let b = read_input(p, MAX_FILE)?;
        total += b.len() as u64;
        if total > MAX_FILE * 2 {
            return super::err("Zusammen zu viele Bilddaten", "Too much image data in total");
        }
        imgs.push((p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(), b));
    }
    let (pdf, notes) = images_pdf::images_to_pdf(&imgs, opts)?;
    let out = write(job, &job.inputs[0], "", "pdf", &pdf)?;
    Ok((vec![out], format!("{} {}", imgs.len(), tr("Bild(er) → PDF", "image(s) → PDF")), notes))
}

/// Zusammenfügen: alle Eingaben lesen und prüfen, erst dann eine neue Datei schreiben (nie überschreiben; leerer Anhang
/// → `-zusammengefügt` bzw. `-merged`).
fn merge_files(job: &Job, opts: &MergeOpts, emit: &mut dyn FnMut(Event)) -> std::result::Result<(Vec<PathBuf>, String, Vec<String>), MergeError> {
    let n = job.inputs.len();
    let mut total = 0u64;
    let mut next = |i: usize| -> Result<(String, Vec<u8>)> {
        let p = &job.inputs[i];
        let name = p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        emit(Event::Progress { file: i, files: n, text: name.clone() });
        let b = read_input(p, MAX_FILE)?;
        total += b.len() as u64;
        if total > MAX_FILE * 2 {
            return super::err("Zusammen zu viele Daten (höchstens 1 GB)", "Too much data in total (at most 1 GB)");
        }
        let stem = p.file_stem().map(|f| f.to_string_lossy().into_owned()).unwrap_or(name);
        Ok((stem, b))
    };
    let m = merge::merge(n, &mut next, opts)?;
    let mut o = job.output.clone();
    o.overwrite = false;
    if o.suffix.trim().is_empty() {
        o.suffix = tr("-zusammengefügt", "-merged");
    }
    let p = output_path(&job.inputs[0], "", "pdf", &o)?;
    write_atomic(&p, &m.bytes, false)?;
    let msg = format!("{} {} {n} {}", m.pages, tr("Seite(n) aus", "page(s) from"), tr("Dateien", "files"));
    Ok((vec![p], msg, m.notes))
}

fn compare_files(job: &Job, opts: &CompareOpts) -> Outcome {
    if job.inputs.len() != 2 {
        return super::err("Zum Vergleichen genau zwei PDFs wählen", "Select exactly two PDFs to compare");
    }
    let (pa, pb) = (&job.inputs[0], &job.inputs[1]);
    let ba = read_input(pa, MAX_FILE)?;
    let bb = read_input(pb, MAX_FILE)?;
    let la = load_pdf(&ba, job.password.as_ref())?;
    let lb = load_pdf(&bb, job.password.as_ref())?;
    let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let vs = format!("-vs-{}", stem(pb));
    let mut outs = Vec::new();
    let mut parts = Vec::new();
    if opts.text {
        let d = compare::text_diff(&compare::doc_text(&la.doc)?, &compare::doc_text(&lb.doc)?, &pa.display().to_string(), &pb.display().to_string());
        if d.unified.is_empty() {
            parts.push(tr("Text gleich", "Text identical"));
        } else {
            outs.push(write(job, pa, &vs, "diff", d.unified.as_bytes())?);
            let pages: Vec<String> = d.changed_pages.iter().map(|p| p.to_string()).collect();
            parts.push(format!("{}: {} (+{} / −{})", tr("Text geändert auf Seite", "Text changed on page"), pages.join(", "), d.inserted, d.deleted));
        }
    }
    if opts.visual {
        let p = pdfium(job)?;
        let mut ra = render::open(p, &ba, job.password.as_ref())?;
        let mut rb = render::open(p, &bb, job.password.as_ref())?;
        let diffs = compare::visual_compare(&mut ra, &mut rb, opts)?;
        let changed: Vec<String> = diffs.iter().filter(|d| d.fraction > 0.0).map(|d| d.page.to_string()).collect();
        for d in diffs {
            if let Some(img) = d.image {
                let data = pdf_images::encode(&img, pdf_images::RasterFormat::Png, 90)?;
                outs.push(write(job, pa, &format!("{vs}-p{}", d.page), "png", &data)?);
            }
        }
        parts.push(if changed.is_empty() { tr("Seiten optisch gleich", "Pages visually identical") } else { format!("{}: {}", tr("Optisch geändert auf Seite", "Visually changed on page"), changed.join(", ")) });
    }
    Ok((outs, parts.join("; "), Vec::new()))
}

/// Textdatei lesen: UTF-8 (mit/ohne BOM), UTF-16 mit BOM, sonst Windows-1252.
pub fn decode_text(b: &[u8]) -> String {
    if let Some(r) = b.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return String::from_utf8_lossy(r).into_owned();
    }
    if b.starts_with(&[0xff, 0xfe]) {
        return encoding_rs::UTF_16LE.decode(b).0.into_owned();
    }
    if b.starts_with(&[0xfe, 0xff]) {
        return encoding_rs::UTF_16BE.decode(b).0.into_owned();
    }
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::WINDOWS_1252.decode(b).0.into_owned(),
    }
}
