//! Fenster „PDF-Werkzeuge“ (#524, Teil 1): links die Werkzeugliste mit Suche, rechts Dateien, Optionen, Ausgabe und
//! Start; darunter Fortschritt und Bericht je Datei. Die Arbeit macht der Helferprozess (`pdf_tools::worker`), die
//! Oberfläche schickt nur den Auftrag. Passwörter stehen nur in den Eingabefeldern und im Auftrag (stdin des Helfers);
//! nach dem Start werden die Felder geleert, gespeichert wird nie etwas davon.
//!
//! Abgegrenzt: geöffnet über *Editor → Datei → PDF-Werkzeuge …* bzw. [`App::pdf_tools_open`] (Werkzeug und Dateien
//! vorbelegt – für *Tools → PDF* und das Kontextmenü beim Zusammenführen).
//!
//! Schwärzen, digital signieren und Signaturen prüfen (Teil 2) stehen in [`redact_sign`].

mod redact_sign;

use super::App;
use crate::pdf_tools::compare::CompareOpts;
use crate::pdf_tools::compress::Level;
use crate::pdf_tools::convert::images_pdf::{ImagePage, ImagesOpts};
use crate::pdf_tools::convert::pdf_images::{RasterFormat, RenderOpts};
use crate::pdf_tools::convert::pdf_text::PdfTextOpts;
use crate::pdf_tools::convert::text_pdf::TextOpts;
use crate::pdf_tools::convert::PageSize;
use crate::pdf_tools::job::{Event, FileReport, Job, Step, Tool};
use crate::pdf_tools::merge::MergeOpts;
use crate::pdf_tools::ocr::{EngineChoice, OcrOpts, TextOut};
use crate::pdf_tools::protect::{ProtectOpts, Rights};
use crate::pdf_tools::worker::{self, Running};
use crate::pdf_tools::{wipe, OutputOpts, Password};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Id, RichText};
use crate::pdf_tools::chains::{self, ChainTemplate};
use crate::pdf_tools::ocr_models;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

/// Die Werkzeuge der Liste.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolKind {
    ImagesToPdf,
    TextToPdf,
    PdfToText,
    PdfToMarkdown,
    PdfToImages,
    ExtractImages,
    Merge,
    Compress,
    Protect,
    Unlock,
    Compare,
    Ocr,
    Chain,
    Redact,
    Sign,
    Verify,
}

impl ToolKind {
    pub const ALL: [ToolKind; 16] = [
        ToolKind::ImagesToPdf,
        ToolKind::TextToPdf,
        ToolKind::PdfToText,
        ToolKind::PdfToMarkdown,
        ToolKind::PdfToImages,
        ToolKind::ExtractImages,
        ToolKind::Merge,
        ToolKind::Compress,
        ToolKind::Protect,
        ToolKind::Unlock,
        ToolKind::Compare,
        ToolKind::Ocr,
        ToolKind::Chain,
        ToolKind::Redact,
        ToolKind::Sign,
        ToolKind::Verify,
    ];

    pub fn label(self, lang: Lang) -> &'static str {
        match self {
            ToolKind::ImagesToPdf => lang.t("Bilder → PDF", "Images → PDF"),
            ToolKind::TextToPdf => lang.t("Text/Markdown → PDF", "Text/Markdown → PDF"),
            ToolKind::PdfToText => lang.t("PDF → Text (.txt)", "PDF → text (.txt)"),
            ToolKind::PdfToMarkdown => lang.t("PDF → Markdown (.md)", "PDF → Markdown (.md)"),
            ToolKind::PdfToImages => lang.t("PDF → Bilder", "PDF → images"),
            ToolKind::ExtractImages => lang.t("Bilder herausziehen", "Extract images"),
            ToolKind::Merge => lang.t("PDFs zusammenfügen", "Merge PDFs"),
            ToolKind::Compress => lang.t("Komprimieren", "Compress"),
            ToolKind::Protect => lang.t("Schützen (Passwort)", "Protect (password)"),
            ToolKind::Unlock => lang.t("Entsperren", "Unlock"),
            ToolKind::Compare => lang.t("Vergleichen", "Compare"),
            ToolKind::Ocr => lang.t("Texterkennung (OCR)", "Text recognition (OCR)"),
            ToolKind::Chain => lang.t("Werkzeugkette", "Tool chain"),
            ToolKind::Redact => lang.t("Schwärzen", "Redact"),
            ToolKind::Sign => lang.t("Digital signieren (Zertifikat)", "Digitally sign (certificate)"),
            ToolKind::Verify => lang.t("Signaturen prüfen", "Verify signatures"),
        }
    }

    fn help(self, lang: Lang) -> &'static str {
        match self {
            ToolKind::ImagesToPdf => lang.t("JPEG bleibt unverändert, andere Bilder verlustfrei. Seite = Bildgröße oder Papierformat mit Rand.", "JPEG stays unchanged, other images lossless. Page = image size or paper size with margin."),
            ToolKind::TextToPdf => lang.t("Markdown (.md) mit Überschriften, Listen, Code, Tabellen und Links; andere Dateien als Klartext.", "Markdown (.md) with headings, lists, code, tables and links; other files as plain text."),
            ToolKind::PdfToText => lang.t("Textebene als Klartext. Scans haben keine – dafür OCR verwenden.", "Text layer as plain text. Scans have none – use OCR."),
            ToolKind::PdfToMarkdown => lang.t("Überschriften nach Schriftgröße, Listen und Absätze werden erkannt (Heuristik).", "Headings by font size, lists and paragraphs are detected (heuristic)."),
            ToolKind::PdfToImages => lang.t("Jede Seite als Bild (braucht PDFium).", "Every page as an image (needs PDFium)."),
            ToolKind::ExtractImages => lang.t("Eingebettete Bilder speichern (JPEG unverändert, sonst PNG).", "Save embedded images (JPEG unchanged, otherwise PNG)."),
            ToolKind::Merge => lang.t("Mehrere PDFs in der Reihenfolge der Liste zu einer neuen PDF. Formularfelder mit gleichem Namen werden umbenannt; digitale Signaturen gelten im Ergebnis nicht mehr.", "Several PDFs in the order of the list into one new PDF. Form fields with equal names are renamed; digital signatures are no longer valid in the result."),
            ToolKind::Compress => lang.t("Wird das Ergebnis nicht kleiner, bleibt das Original und es entsteht keine Datei.", "If the result is not smaller, the original is kept and no file is written."),
            ToolKind::Protect => lang.t("AES-256. Die Rechte sind nur ein Hinweis – PDF-Reader können sie ignorieren.", "AES-256. The permissions are only a hint – PDF readers may ignore them."),
            ToolKind::Unlock => lang.t("Nur mit bekanntem Passwort. Eine reine Rechte-Sperre braucht das Besitzer-Passwort.", "Only with a known password. A permissions-only lock needs the owner password."),
            ToolKind::Compare => lang.t("Genau zwei PDFs: Text-Unterschiede als .diff, optisch als Differenzbilder (braucht PDFium).", "Exactly two PDFs: text differences as .diff, visual differences as images (needs PDFium)."),
            ToolKind::Ocr => lang.t("Durchsuchbares PDF mit unsichtbarer Textebene. Engine: eingebautes ocrs (Modelle nach Klick) oder Tesseract.", "Searchable PDF with an invisible text layer. Engine: built-in ocrs (models on click) or Tesseract."),
            ToolKind::Chain => lang.t("Mehrere Schritte nacheinander, eine Ausgabedatei. Schützen kommt immer zuletzt.", "Several steps in a row, one output file. Protect always comes last."),
            ToolKind::Redact => lang.t("Entfernt Inhalte wirklich: betroffene Seiten werden zum Bild, alles Versteckte fällt weg. Genau ein PDF, Ergebnis immer eine neue Datei.", "Really removes content: affected pages become images, everything hidden is removed. Exactly one PDF, the result is always a new file."),
            ToolKind::Sign => lang.t("Digitale Signatur mit Zertifikat (.pfx/.p12 oder Windows-Zertifikatspeicher), PAdES, offline. Kein Unterschriftsbild – das setzt der PDF-Editor.", "Digital signature with a certificate (.pfx/.p12 or Windows certificate store), PAdES, offline. Not a signature image – the PDF editor places those."),
            ToolKind::Verify => lang.t("Vorhandene digitale Signaturen offline prüfen; eigene Vertrauensliste verwalten.", "Verify existing digital signatures offline; manage your own trust list."),
        }
    }

    /// Dateifilter der Auswahl.
    fn filter(self) -> (&'static str, &'static [&'static str]) {
        match self {
            ToolKind::ImagesToPdf => ("JPG, PNG, BMP, WebP", crate::pdf_tools::convert::images_pdf::EXTENSIONS),
            ToolKind::TextToPdf => ("TXT, MD", &["txt", "md", "markdown", "log", "csv"]),
            _ => ("PDF", &["pdf"]),
        }
    }

    /// Standard-Anhang des Dateinamens.
    fn suffix(self, lang: Lang) -> &'static str {
        match self {
            ToolKind::Compress => lang.t("-komprimiert", "-compressed"),
            ToolKind::Merge => lang.t("-zusammengefügt", "-merged"),
            ToolKind::Protect => lang.t("-geschützt", "-protected"),
            ToolKind::Unlock => lang.t("-entsperrt", "-unlocked"),
            ToolKind::Ocr => "-ocr",
            ToolKind::Chain => lang.t("-bearbeitet", "-processed"),
            ToolKind::Redact => lang.t("-geschwärzt", "-redacted"),
            ToolKind::Sign => lang.t("-signiert", "-signed"),
            _ => "",
        }
    }

    fn needs_password_input(self) -> bool {
        // Zusammenfügen: geschützte PDFs erst entsperren (ein Passwort für alle Dateien wäre missverständlich).
        !matches!(self, ToolKind::ImagesToPdf | ToolKind::TextToPdf | ToolKind::Merge | ToolKind::Sign | ToolKind::Verify)
    }

    /// Schreibt das Werkzeug Dateien? (*Signaturen prüfen* nicht.)
    fn writes_files(self) -> bool {
        self != ToolKind::Verify
    }

    /// Ergebnis immer eine neue Datei – kein Haken „Überschreiben“ (Zusammenfügen, Schwärzen, Signieren).
    fn never_overwrite(self) -> bool {
        matches!(self, ToolKind::Merge | ToolKind::Redact | ToolKind::Sign | ToolKind::Verify)
    }
}

/// Eine Zeile des Berichts.
struct LogLine {
    report: FileReport,
}

pub(crate) struct PdfToolsUi {
    tool: ToolKind,
    search: String,
    files: Vec<PathBuf>,
    images: ImagesOpts,
    combine: bool,
    text: TextOpts,
    pdf_text: PdfTextOpts,
    render: RenderOpts,
    extract_pages: String,
    level: Level,
    rights: Rights,
    user_pw: String,
    user_pw2: String,
    owner_pw: String,
    input_pw: String,
    compare: CompareOpts,
    merge: MergeOpts,
    ocr: OcrOpts,
    chain_compress: Option<Level>,
    chain_ocr: bool,
    chain_protect: bool,
    out_dir: Option<PathBuf>,
    suffix: String,
    suffix_tool: Option<ToolKind>,
    overwrite: bool,
    running: Option<Running>,
    progress: (usize, usize, String),
    log: Vec<LogLine>,
    error: Option<String>,
    done: Option<(usize, usize)>,
    /// Ordner der ocrs-Modelle (`<Modellordner>/ocr`), jedes Bild aus den Einstellungen.
    models_dir: PathBuf,
    /// Zwischengespeichert: Modelle da? / Pfad von Tesseract (nicht jedes Bild auf der Platte suchen).
    models_ok: Option<bool>,
    tesseract: Option<Option<PathBuf>>,
    download: Option<ModelDownload>,
    download_msg: Option<(bool, String)>,
    /// Datenordner (Vorlagen der Werkzeugketten, `pdf-chains.json`).
    data_dir: PathBuf,
    /// Vorlagen der Werkzeugketten (beim ersten Zeigen geladen).
    chains: Option<Vec<ChainTemplate>>,
    chain_name: String,
    chain_msg: Option<(bool, String)>,
    /// Schwärzen, Signieren, Prüfen (Teil 2).
    rs: redact_sign::RedactSignUi,
    /// Gezogene Zeile der Dateiliste (Umsortieren).
    drag: Option<usize>,
}

/// Laufender Download der ocrs-Modelle (nur nach Klick).
struct ModelDownload {
    done: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<(), String>>,
}

impl Drop for ModelDownload {
    /// Fenster zu: Download abbrechen (die Teildatei löscht `ocr_models::install`).
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl PdfToolsUi {
    /// Werkzeug wechseln: der Bericht des letzten Laufs (Zeilen, Fehler, „Fertig“) gehörte zum alten Werkzeug und wird
    /// zurückgesetzt. Dasselbe Werkzeug noch einmal gewählt ändert nichts. Während eines Laufs wird nicht gewechselt
    /// (die Liste ist dann gesperrt), der Bericht eines laufenden Auftrags bleibt also erhalten.
    fn select_tool(&mut self, t: ToolKind) {
        if self.tool == t || self.running.is_some() {
            return;
        }
        self.tool = t;
        self.log.clear();
        self.error = None;
        self.done = None;
    }

    fn new(tool: ToolKind) -> Self {
        PdfToolsUi {
            tool,
            search: String::new(),
            files: Vec::new(),
            images: ImagesOpts::default(),
            combine: true,
            text: TextOpts::default(),
            pdf_text: PdfTextOpts::default(),
            render: RenderOpts::default(),
            extract_pages: String::new(),
            level: Level::Standard,
            rights: Rights::default(),
            user_pw: String::new(),
            user_pw2: String::new(),
            owner_pw: String::new(),
            input_pw: String::new(),
            compare: CompareOpts::default(),
            merge: MergeOpts::default(),
            ocr: OcrOpts::default(),
            chain_compress: Some(Level::Standard),
            chain_ocr: false,
            chain_protect: false,
            out_dir: None,
            suffix: String::new(),
            suffix_tool: None,
            overwrite: false,
            running: None,
            progress: (0, 0, String::new()),
            log: Vec::new(),
            error: None,
            done: None,
            models_dir: PathBuf::new(),
            models_ok: None,
            tesseract: None,
            download: None,
            download_msg: None,
            data_dir: PathBuf::new(),
            chains: None,
            chain_name: String::new(),
            chain_msg: None,
            rs: redact_sign::RedactSignUi::default(),
            drag: None,
        }
    }

    fn clear_secrets(&mut self) {
        wipe(&mut self.user_pw);
        wipe(&mut self.user_pw2);
        wipe(&mut self.owner_pw);
        wipe(&mut self.input_pw);
        self.rs.clear_secrets();
    }

    fn ocr_opts(&self) -> OcrOpts {
        OcrOpts { models_dir: Some(self.models_dir.clone()), ..self.ocr.clone() }
    }

    /// ocrs-Modelle laden (Hintergrund-Thread): Adressen nur Hugging Face, Größe und SHA-256 fest.
    fn start_download(&mut self, ctx: &egui::Context) {
        let dir = self.models_dir.clone();
        let done = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let (d2, c2, ctx) = (done.clone(), cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = (|| -> Result<(), String> {
                let t = super::update::http::system_transport().map_err(|e| e.text(crate::state::lang()))?;
                let mut base = 0u64;
                for m in ocr_models::missing(&dir) {
                    let b0 = base;
                    let mut fetch = |url: &str, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>| -> Result<(), String> {
                        super::update::http::fetch_from(t.as_ref(), url, "application/octet-stream", m.size, ocr_models::allowed_url, &c2, &mut |n, _| {
                            d2.store(b0 + n, Ordering::Relaxed);
                            ctx.request_repaint();
                        }, sink)
                        .map(|_| ())
                        .map_err(|e| match e {
                            super::update::http::FetchError::Blocked(u) => format!("{} ({u})", crate::state::t("Adresse nicht erlaubt – nur Hugging Face über HTTPS", "Address not allowed – only Hugging Face over HTTPS")),
                            e => e.text(crate::state::lang()),
                        })
                    };
                    ocr_models::install(&dir, &m, &mut fetch).map_err(|e| e.0)?;
                    base += m.size;
                }
                Ok(())
            })();
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.download_msg = None;
        self.download = Some(ModelDownload { done, cancel, rx });
    }

    /// Auftrag aus den Eingaben; `Err` = Grund, warum Start nicht geht.
    fn job(&self, lang: Lang) -> Result<Job, String> {
        if self.files.is_empty() {
            return Err(lang.t("Erst Dateien hinzufügen", "Add files first").into());
        }
        let protect = || -> Result<ProtectOpts, String> {
            if self.user_pw != self.user_pw2 {
                return Err(lang.t("Die beiden Öffnen-Passwörter stimmen nicht überein", "The two open passwords do not match").into());
            }
            if self.user_pw.is_empty() && self.owner_pw.is_empty() {
                return Err(lang.t("Mindestens ein Passwort angeben", "Enter at least one password").into());
            }
            Ok(ProtectOpts { user_password: Password::new(self.user_pw.clone()), owner_password: Password::new(self.owner_pw.clone()), rights: self.rights.clone() })
        };
        let tool = match self.tool {
            ToolKind::ImagesToPdf => Tool::ImagesToPdf { opts: self.images.clone(), combine: self.combine },
            ToolKind::TextToPdf => Tool::TextToPdf { opts: self.text.clone() },
            ToolKind::PdfToText => Tool::PdfToText { opts: self.pdf_text.clone(), markdown: false },
            ToolKind::PdfToMarkdown => Tool::PdfToText { opts: self.pdf_text.clone(), markdown: true },
            ToolKind::PdfToImages => Tool::PdfToImages { opts: self.render.clone() },
            ToolKind::ExtractImages => Tool::ExtractImages { pages: self.extract_pages.clone() },
            ToolKind::Compress => Tool::Compress { level: self.level },
            ToolKind::Protect => Tool::Protect { opts: protect()? },
            ToolKind::Unlock => {
                if self.input_pw.is_empty() {
                    return Err(lang.t("Passwort eingeben", "Enter the password").into());
                }
                Tool::Unlock
            }
            ToolKind::Compare => {
                if self.files.len() != 2 {
                    return Err(lang.t("Genau zwei PDFs wählen", "Select exactly two PDFs").into());
                }
                if !self.compare.text && !self.compare.visual {
                    return Err(lang.t("Text oder optisch wählen", "Choose text or visual").into());
                }
                Tool::Compare { opts: self.compare.clone() }
            }
            ToolKind::Merge => {
                if self.files.len() < 2 {
                    return Err(lang.t("Mindestens zwei PDFs wählen", "Select at least two PDFs").into());
                }
                Tool::Merge { opts: self.merge.clone() }
            }
            ToolKind::Ocr => Tool::Ocr { opts: self.ocr_opts() },
            ToolKind::Chain => {
                let mut steps = Vec::new();
                if let Some(level) = self.chain_compress {
                    steps.push(Step::Compress { level });
                }
                if self.chain_ocr {
                    steps.push(Step::Ocr { opts: self.ocr_opts() });
                }
                if self.chain_protect {
                    steps.push(Step::Protect { opts: protect()? });
                }
                if steps.is_empty() {
                    return Err(lang.t("Mindestens einen Schritt wählen", "Choose at least one step").into());
                }
                Tool::Chain { steps }
            }
            ToolKind::Redact | ToolKind::Sign | ToolKind::Verify => redact_sign::tool(self, lang)?,
        };
        let password = (self.tool.needs_password_input() && !self.input_pw.is_empty()).then(|| Password::new(self.input_pw.clone()));
        Ok(Job {
            tool,
            inputs: self.files.clone(),
            output: OutputOpts { dir: self.out_dir.clone(), suffix: self.suffix.clone(), overwrite: self.overwrite && !self.tool.never_overwrite() },
            password,
            lang: if lang == Lang::De { "de".into() } else { "en".into() },
            pdfium: None,
        })
    }
}

impl App {
    /// Fenster „PDF-Werkzeuge“ öffnen; `tool` vorwählen, `files` vorbelegen (Kontextmenü, *Tools → PDF*).
    pub(crate) fn pdf_tools_open(&mut self, tool: Option<ToolKind>, files: Vec<PathBuf>) {
        let ui = self.pdf_tools.get_or_insert_with(|| PdfToolsUi::new(tool.unwrap_or(ToolKind::Compress)));
        if let Some(t) = tool {
            ui.select_tool(t);
        }
        for f in files {
            if !ui.files.contains(&f) {
                ui.files.push(f);
            }
        }
    }

    /// Aus dem Kontextmenü (#525): wie [`App::pdf_tools_open`], aber die Explorer-Auswahl ersetzt die Dateiliste eines
    /// ruhenden Fensters (samt Bericht des letzten Laufs); läuft gerade ein Auftrag, werden die Dateien nur angehängt.
    /// `tool = None` lässt das gewählte Werkzeug stehen. Gestartet wird nie von selbst.
    pub(crate) fn pdf_tools_open_ctx(&mut self, tool: Option<ToolKind>, files: Vec<PathBuf>) {
        if let Some(ui) = self.pdf_tools.as_mut()
            && ui.running.is_none()
        {
            ui.files.clear();
            ui.log.clear();
            ui.error = None;
            ui.done = None;
        }
        self.pdf_tools_open(tool, files);
    }

    pub(super) fn pdf_tools_ui(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.pdf_tools.take() else { return };
        let lang = self.settings.language;
        if p.data_dir != self.dir {
            p.data_dir = self.dir.clone();
            p.chains = None;
        }
        let models = ocr_models::dir(&self.settings.image_gen.models_root(&self.dir));
        if models != p.models_dir {
            p.models_dir = models;
            p.models_ok = None;
        }
        // Download der ocrs-Modelle
        if let Some(d) = &p.download
            && let Ok(r) = d.rx.try_recv()
        {
            p.download = None;
            p.models_ok = None;
            p.download_msg = Some(match r {
                Ok(()) => (true, lang.t("ocrs-Modelle geladen und geprüft.", "ocrs models downloaded and verified.").to_string()),
                Err(e) => (false, e),
            });
        }
        if p.download.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        // Meldungen des Helferprozesses abholen
        if let Some(r) = p.running.as_mut() {
            for e in r.poll() {
                match e {
                    Event::Progress { file, files, text } => p.progress = (file, files, text),
                    Event::File(f) => p.log.push(LogLine { report: f }),
                    Event::Done { ok, failed } => p.done = Some((ok, failed)),
                    Event::Error { message } => p.error = Some(message),
                    Event::RedactPreview(pv) => {
                        p.rs.ticked = vec![true; pv.hits.len()];
                        p.rs.keep_bookmarks = pv.bookmarks.iter().map(|b| !b.contains_term).collect();
                        p.rs.preview_file = p.files.first().cloned();
                        p.rs.preview = Some(pv);
                    }
                    Event::Signatures(info) => p.rs.infos.push(info),
                }
            }
            if r.finished() {
                p.running = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(150));
            }
        }
        p.rs.sync_files(&p.files);
        if p.suffix_tool != Some(p.tool) {
            p.suffix = p.tool.suffix(lang).to_string();
            p.suffix_tool = Some(p.tool);
        }
        let mut open = true;
        let mut start = false;
        let mut cancel = false;
        style::fit_to_screen(ctx, style::movable(ctx, Id::new("pdf_tools_window"), egui::Window::new(lang.t("PDF-Werkzeuge", "PDF tools"))), [820.0, 600.0], [560.0, 360.0])
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .show(ctx, |ui| {
                let busy = p.running.is_some();
                ui.horizontal_top(|ui| {
                    // ---- links: Werkzeuge
                    ui.vertical(|ui| {
                        ui.set_width(190.0);
                        ui.add(egui::TextEdit::singleline(&mut p.search).hint_text(lang.t("Suchen …", "Search …")).desired_width(180.0));
                        ui.add_space(4.0);
                        let q = p.search.to_lowercase();
                        for t in ToolKind::ALL {
                            let label = t.label(lang);
                            if !q.is_empty() && !label.to_lowercase().contains(&q) && !t.help(lang).to_lowercase().contains(&q) {
                                continue;
                            }
                            if ui.add_enabled(!busy, egui::Button::selectable(p.tool == t, label)).clicked() {
                                p.select_tool(t);
                            }
                        }
                    });
                    ui.separator();
                    // ---- rechts: Dateien, Optionen, Ausgabe
                    ui.vertical(|ui| {
                        egui::ScrollArea::vertical().id_salt("pdf_tools_right").max_height(ui.available_height() - 4.0).show(ui, |ui| {
                            ui.heading(p.tool.label(lang));
                            ui.label(RichText::new(p.tool.help(lang)).small().color(style::dim(ui)));
                            ui.add_space(6.0);
                            files_ui(ui, &mut p, lang, busy);
                            ui.add_space(6.0);
                            ui.add_enabled_ui(!busy, |ui| options_ui(ui, &mut p, lang, busy));
                            ui.add_space(6.0);
                            if p.tool.writes_files() {
                                ui.add_enabled_ui(!busy, |ui| output_ui(ui, &mut p, lang));
                            }
                            ui.add_space(8.0);
                            let why = p.job(lang).err();
                            ui.horizontal(|ui| {
                                if busy {
                                    if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                                        cancel = true;
                                    }
                                    ui.spinner();
                                    let (i, n, t) = &p.progress;
                                    ui.label(format!("{}/{} {t}", (*i + 1).min((*n).max(1)), (*n).max(1)));
                                } else {
                                    let r = ui.add_enabled(why.is_none(), egui::Button::new(RichText::new(lang.t("Start", "Start")).strong()));
                                    if r.clicked() {
                                        start = true;
                                    }
                                    if let Some(w) = &why {
                                        ui.label(RichText::new(w).small().color(style::dim(ui)));
                                    }
                                }
                            });
                            report_ui(ui, &p, lang);
                        });
                    });
                });
            });
        if cancel {
            if let Some(r) = p.running.as_mut() {
                r.cancel();
            }
            p.running = None;
            p.error = Some(lang.t("Abgebrochen", "Cancelled").into());
        }
        // Anfragen aus den Optionen (Schwärz-Vorschau, Signaturfelder lesen, erneut prüfen)
        let request = p.rs.request.take();
        if let Some(req) = request.filter(|_| p.running.is_none() && !start) {
            match redact_sign::request_job(&p, req, lang) {
                Ok(job) => {
                    p.log.clear();
                    p.error = None;
                    p.done = None;
                    if job_is_info(&job) {
                        p.rs.infos.clear();
                    }
                    p.progress = (0, job.inputs.len(), String::new());
                    match worker::spawn(&job) {
                        Ok(r) => p.running = Some(r),
                        Err(e) => p.error = Some(e),
                    }
                }
                Err(e) => p.error = Some(e),
            }
        }
        if start {
            match p.job(lang) {
                Ok(job) => {
                    if job_is_info(&job) {
                        p.rs.infos.clear();
                    }
                    p.log.clear();
                    p.error = None;
                    p.done = None;
                    p.progress = (0, job.inputs.len(), String::new());
                    match worker::spawn(&job) {
                        Ok(r) => p.running = Some(r),
                        Err(e) => p.error = Some(e),
                    }
                    // Passwörter nur für diesen Lauf
                    p.clear_secrets();
                }
                Err(e) => p.error = Some(e),
            }
        }
        if open || p.running.is_some() {
            if !open {
                // Fenster zu: laufenden Auftrag abbrechen
                if let Some(r) = p.running.as_mut() {
                    r.cancel();
                }
                p.clear_secrets();
                return;
            }
            self.pdf_tools = Some(p);
        } else {
            p.clear_secrets();
        }
    }
}

fn job_is_info(job: &Job) -> bool {
    matches!(job.tool, Tool::SignInfo { .. })
}

fn files_ui(ui: &mut egui::Ui, p: &mut PdfToolsUi, lang: Lang, busy: bool) {
    ui.label(RichText::new(lang.t("Dateien", "Files")).strong());
    let n = p.files.len();
    let mut remove = None;
    let mut swap = None;
    let mut rows = Vec::with_capacity(n);
    let mut drag_start = None;
    for (i, f) in p.files.iter().enumerate() {
        let r = ui.horizontal(|ui| {
            // Ziehgriff: Reihenfolge per Maus (wichtig für Zusammenfügen und Bilder → PDF)
            if n > 1 && !busy && super::save_actions_dialog::grip(ui, lang.t("Ziehen zum Umsortieren", "Drag to reorder")).drag_started() {
                drag_start = Some(i);
            }
            if ui.add_enabled(!busy, egui::Button::new("✕").small()).on_hover_text(lang.t("Entfernen", "Remove")).clicked() {
                remove = Some(i);
            }
            if n > 1 {
                if ui.add_enabled(!busy && i > 0, egui::Button::new("↑").small()).on_hover_text(lang.t("Nach oben", "Move up")).clicked() {
                    swap = Some((i, i - 1));
                }
                if ui.add_enabled(!busy && i + 1 < n, egui::Button::new("↓").small()).on_hover_text(lang.t("Nach unten", "Move down")).clicked() {
                    swap = Some((i, i + 1));
                }
            }
            let text = RichText::new(format!("{}. {}", i + 1, f.display())).monospace().small();
            ui.label(if p.drag == Some(i) { text.strong() } else { text });
        });
        rows.push(r.response.rect);
    }
    if let Some(i) = drag_start {
        p.drag = Some(i);
    }
    if let Some(from) = p.drag {
        let ptr = ui.ctx().pointer_interact_pos();
        if let (Some(pos), Some(first)) = (ptr, rows.first()) {
            // Einfügestelle als Linie
            let to = super::save_actions_dialog::drop_index(&rows, pos.y);
            let y = rows.get(to).map(|r| r.top()).unwrap_or_else(|| rows.last().map_or(first.bottom(), |r| r.bottom()));
            ui.painter().hline(first.x_range(), y, egui::Stroke::new(2.0_f32, ui.visuals().selection.stroke.color));
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if busy || from >= n || ui.input(|i| i.pointer.any_released()) {
            if !busy && let Some(pos) = ptr {
                super::save_actions_dialog::move_item(&mut p.files, from, super::save_actions_dialog::drop_index(&rows, pos.y));
            }
            p.drag = None;
        }
    }
    if let Some(i) = remove {
        p.files.remove(i);
    } else if let Some((a, b)) = swap {
        p.files.swap(a, b);
    }
    ui.horizontal(|ui| {
        if ui.add_enabled(!busy, egui::Button::new(lang.t("Dateien hinzufügen …", "Add files …"))).clicked() {
            let (name, exts) = p.tool.filter();
            for f in crate::platform::notify::pick_files_filtered(name, exts) {
                // Zusammenfügen: dieselbe Datei darf mehrfach vorkommen (z. B. ein Deckblatt vorne und hinten)
                if p.tool == ToolKind::Merge || !p.files.contains(&f) {
                    p.files.push(f);
                }
            }
        }
        if !p.files.is_empty() && ui.add_enabled(!busy, egui::Button::new(lang.t("Liste leeren", "Clear list"))).clicked() {
            p.files.clear();
        }
    });
}

fn page_size_combo(ui: &mut egui::Ui, id: &str, v: &mut PageSize) {
    egui::ComboBox::from_id_salt(id).selected_text(v.label()).show_ui(ui, |ui| {
        for s in PageSize::ALL {
            ui.selectable_value(v, s, s.label());
        }
    });
}

fn password_field(ui: &mut egui::Ui, label: &str, v: &mut String) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::TextEdit::singleline(v).password(true).desired_width(200.0));
    });
}

fn options_ui(ui: &mut egui::Ui, p: &mut PdfToolsUi, lang: Lang, busy: bool) {
    ui.label(RichText::new(lang.t("Optionen", "Options")).strong());
    match p.tool {
        ToolKind::Redact => redact_sign::redact_ui(ui, p, lang, busy),
        ToolKind::Sign => redact_sign::sign_ui(ui, p, lang, busy),
        ToolKind::Verify => redact_sign::verify_ui(ui, p, lang, busy),
        ToolKind::ImagesToPdf => {
            ui.checkbox(&mut p.combine, lang.t("Alle Bilder in ein PDF (sonst je Bild eins)", "All images into one PDF (otherwise one per image)"));
            let mut paper = matches!(p.images.page, ImagePage::Paper(_));
            ui.horizontal(|ui| {
                ui.radio_value(&mut paper, false, lang.t("Seite = Bildgröße", "Page = image size"));
                ui.radio_value(&mut paper, true, lang.t("Papierformat", "Paper size"));
            });
            match (&mut p.images.page, paper) {
                (ImagePage::Image, true) => p.images.page = ImagePage::Paper(PageSize::A4),
                (ImagePage::Paper(_), false) => p.images.page = ImagePage::Image,
                _ => {}
            }
            if let ImagePage::Paper(size) = &mut p.images.page {
                ui.horizontal(|ui| {
                    page_size_combo(ui, "pdf_img_page", size);
                    ui.label(lang.t("Rand (mm)", "Margin (mm)"));
                    ui.add(egui::DragValue::new(&mut p.images.margin_mm).range(0.0..=50.0));
                });
                let mut orient = match p.images.landscape {
                    None => 0,
                    Some(false) => 1,
                    Some(true) => 2,
                };
                ui.horizontal(|ui| {
                    ui.radio_value(&mut orient, 0, lang.t("Ausrichtung automatisch", "Orientation automatic"));
                    ui.radio_value(&mut orient, 1, lang.t("Hoch", "Portrait"));
                    ui.radio_value(&mut orient, 2, lang.t("Quer", "Landscape"));
                });
                p.images.landscape = match orient {
                    1 => Some(false),
                    2 => Some(true),
                    _ => None,
                };
            } else {
                ui.horizontal(|ui| {
                    ui.label(lang.t("Auflösung, wenn die Datei keine angibt (dpi)", "Resolution if the file has none (dpi)"));
                    ui.add(egui::DragValue::new(&mut p.images.default_dpi).range(36.0..=1200.0));
                });
            }
        }
        ToolKind::TextToPdf => {
            ui.horizontal(|ui| {
                page_size_combo(ui, "pdf_text_page", &mut p.text.page);
                ui.checkbox(&mut p.text.landscape, lang.t("Quer", "Landscape"));
                ui.label(lang.t("Rand (mm)", "Margin (mm)"));
                ui.add(egui::DragValue::new(&mut p.text.margin_mm).range(0.0..=60.0));
                ui.label(lang.t("Schrift (pt)", "Font (pt)"));
                ui.add(egui::DragValue::new(&mut p.text.font_size).range(6.0..=36.0));
            });
            ui.checkbox(&mut p.text.page_numbers, lang.t("Seitenzahlen", "Page numbers"));
            let mut mode = match p.text.markdown {
                None => 0,
                Some(true) => 1,
                Some(false) => 2,
            };
            ui.horizontal(|ui| {
                ui.radio_value(&mut mode, 0, lang.t("Nach Endung", "By extension"));
                ui.radio_value(&mut mode, 1, "Markdown");
                ui.radio_value(&mut mode, 2, lang.t("Klartext", "Plain text"));
            });
            p.text.markdown = match mode {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            };
        }
        ToolKind::PdfToText | ToolKind::PdfToMarkdown => {
            pages_field(ui, &mut p.pdf_text.pages, lang);
            ui.checkbox(&mut p.pdf_text.page_breaks, lang.t("Seitentrenner einfügen", "Insert page separators"));
        }
        ToolKind::PdfToImages => {
            ui.horizontal(|ui| {
                ui.radio_value(&mut p.render.format, RasterFormat::Png, "PNG");
                ui.radio_value(&mut p.render.format, RasterFormat::Jpeg, "JPEG");
                ui.label("dpi");
                ui.add(egui::DragValue::new(&mut p.render.dpi).range(72..=600));
                if p.render.format == RasterFormat::Jpeg {
                    ui.label(lang.t("Qualität", "Quality"));
                    ui.add(egui::DragValue::new(&mut p.render.quality).range(1..=100));
                }
            });
            pages_field(ui, &mut p.render.pages, lang);
        }
        ToolKind::ExtractImages => pages_field(ui, &mut p.extract_pages, lang),
        ToolKind::Merge => {
            ui.checkbox(&mut p.merge.bookmarks, lang.t("Lesezeichen je Datei", "Bookmark per file"))
                .on_hover_text(lang.t("Je Datei ein Lesezeichen mit dem Dateinamen (Sprung zur ersten Seite), die vorhandenen Lesezeichen der Datei darunter. Aus: die vorhandenen Lesezeichen hintereinander.", "One bookmark per file with the file name (jumps to its first page), the file's own bookmarks below it. Off: the existing bookmarks one after another."));
            ui.label(RichText::new(lang.t("Reihenfolge: Zeilen am Griff ziehen oder ↑/↓. Dieselbe Datei darf mehrfach vorkommen. Geschützte PDFs vorher entsperren.", "Order: drag rows by the grip or use ↑/↓. The same file may appear more than once. Unlock protected PDFs first.")).small().color(style::dim(ui)));
        }
        ToolKind::Compress => level_ui(ui, &mut p.level, lang),
        ToolKind::Protect => protect_ui(ui, p, lang),
        ToolKind::Unlock => {}
        ToolKind::Compare => {
            ui.checkbox(&mut p.compare.text, lang.t("Text vergleichen (.diff)", "Compare text (.diff)"));
            ui.horizontal(|ui| {
                ui.checkbox(&mut p.compare.visual, lang.t("Optisch vergleichen (Bilder)", "Compare visually (images)"));
                if p.compare.visual {
                    ui.label("dpi");
                    ui.add(egui::DragValue::new(&mut p.compare.dpi).range(50..=300));
                }
            });
        }
        ToolKind::Ocr => {
            ocr_ui(ui, p, lang);
        }
        ToolKind::Chain => {
            chain_templates_ui(ui, p, lang);
            ui.add_space(4.0);
            let mut on = p.chain_compress.is_some();
            ui.checkbox(&mut on, lang.t("1. Komprimieren", "1. Compress"));
            if on {
                let mut l = p.chain_compress.unwrap_or(Level::Standard);
                ui.indent("chain_level", |ui| level_ui(ui, &mut l, lang));
                p.chain_compress = Some(l);
            } else {
                p.chain_compress = None;
            }
            ui.checkbox(&mut p.chain_ocr, lang.t("2. Texterkennung (OCR)", "2. Text recognition (OCR)"));
            if p.chain_ocr {
                ui.indent("chain_ocr", |ui| ocr_ui(ui, p, lang));
            }
            ui.checkbox(&mut p.chain_protect, lang.t("3. Schützen (zuletzt)", "3. Protect (last)"));
            if p.chain_protect {
                ui.indent("chain_protect", |ui| protect_ui(ui, p, lang));
            }
        }
    }
    if p.tool.needs_password_input() {
        let label = if p.tool == ToolKind::Unlock { lang.t("Passwort (Öffnen- oder Besitzer-):", "Password (open or owner):") } else { lang.t("Passwort der Eingabe (falls geschützt):", "Password of the input (if protected):") };
        password_field(ui, label, &mut p.input_pw);
    }
}

/// Vorlagen der Werkzeugkette: laden, unter einem Namen speichern, löschen (ohne Passwörter).
fn chain_templates_ui(ui: &mut egui::Ui, p: &mut PdfToolsUi, lang: Lang) {
    let dir = p.data_dir.clone();
    let list = p.chains.get_or_insert_with(|| chains::load(&dir));
    let mut load = None;
    ui.horizontal(|ui| {
        ui.label(lang.t("Vorlage", "Template"));
        egui::ComboBox::from_id_salt("pdf_chain_tpl").selected_text(lang.t("Laden …", "Load …")).show_ui(ui, |ui| {
            if list.is_empty() {
                ui.label(RichText::new(lang.t("Noch keine Vorlagen", "No templates yet")).small().color(style::dim(ui)));
            }
            for (i, t) in list.iter().enumerate() {
                if ui.selectable_label(false, &t.name).clicked() {
                    load = Some(i);
                }
            }
        });
    });
    let name = chains::clean_name(&p.chain_name);
    let exists = list.iter().position(|t| !name.is_empty() && t.name.to_lowercase() == name.to_lowercase());
    let (mut save, mut delete) = (false, false);
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut p.chain_name).hint_text(lang.t("Name der Vorlage", "Template name")).desired_width(160.0));
        let label = if exists.is_some() { lang.t("Vorlage ersetzen", "Replace template") } else { lang.t("Als Vorlage speichern", "Save as template") };
        if ui
            .add_enabled(!name.is_empty(), egui::Button::new(label))
            .on_hover_text(lang.t("Speichert Schritte und Optionen im Datenordner (pdf-chains.json). Passwörter werden nie gespeichert.", "Saves steps and options in the data folder (pdf-chains.json). Passwords are never saved."))
            .clicked()
        {
            save = true;
        }
        if exists.is_some() && ui.button(lang.t("Löschen", "Delete")).clicked() {
            delete = true;
        }
    });
    if let Some(i) = load {
        let t = list[i].clone();
        p.chain_compress = t.compress;
        p.chain_ocr = t.ocr.is_some();
        if let Some(o) = t.ocr {
            p.ocr = o;
        }
        p.chain_protect = t.protect.is_some();
        if let Some(r) = t.protect {
            p.rights = r;
        }
        p.chain_name = t.name;
        p.chain_msg = None;
    }
    if save || delete {
        let mut next = list.clone();
        let r = if delete {
            next.retain(|t| t.name.to_lowercase() != name.to_lowercase());
            Ok(())
        } else {
            let t = ChainTemplate::new(&name, p.chain_compress, p.chain_ocr.then(|| p.ocr.clone()), p.chain_protect.then(|| p.rights.clone()));
            chains::upsert(&mut next, t).map_err(|why| match why {
                "empty" => lang.t("Mindestens einen Schritt wählen", "Choose at least one step").to_string(),
                "full" => format!("{} {}", lang.t("Höchstens", "At most"), chains::MAX_TEMPLATES),
                _ => lang.t("Name fehlt", "Name missing").to_string(),
            })
        };
        p.chain_msg = Some(match r.and_then(|()| chains::save(&dir, &next).map_err(|e| e.to_string())) {
            Ok(()) => {
                *list = next;
                (true, if delete { lang.t("Vorlage gelöscht.", "Template deleted.") } else { lang.t("Vorlage gespeichert (ohne Passwörter).", "Template saved (without passwords).") }.to_string())
            }
            Err(e) => (false, e),
        });
    }
    if let Some((ok, msg)) = &p.chain_msg {
        let c = if *ok { style::dim(ui) } else { style::ui().warning };
        ui.label(RichText::new(msg).small().color(c));
    }
}

fn pages_field(ui: &mut egui::Ui, v: &mut String, lang: Lang) {
    ui.horizontal(|ui| {
        ui.label(lang.t("Seiten", "Pages"));
        ui.add(egui::TextEdit::singleline(v).hint_text(lang.t("alle, z. B. 1-3,5", "all, e.g. 1-3,5")).desired_width(140.0));
    });
}

fn level_ui(ui: &mut egui::Ui, level: &mut Level, lang: Lang) {
    ui.horizontal_wrapped(|ui| {
        for l in Level::ALL {
            ui.radio_value(level, l, l.label(lang == Lang::De));
        }
    });
}

fn ocr_ui(ui: &mut egui::Ui, p: &mut PdfToolsUi, lang: Lang) {
    let tess = p.tesseract.get_or_insert_with(crate::pdf_tools::ocr::find_tesseract).clone();
    let models_ok = *p.models_ok.get_or_insert_with(|| ocr_models::present(&p.models_dir));
    ui.horizontal(|ui| {
        ui.label("Engine");
        ui.radio_value(&mut p.ocr.engine, EngineChoice::Auto, lang.t("Automatisch", "Automatic"))
            .on_hover_text(lang.t("ocrs, wenn die Modelle da sind, sonst Tesseract", "ocrs if the models are there, otherwise Tesseract"));
        ui.radio_value(&mut p.ocr.engine, EngineChoice::Ocrs, lang.t("ocrs (eingebaut)", "ocrs (built in)"));
        ui.radio_value(&mut p.ocr.engine, EngineChoice::Tesseract, "Tesseract");
    });
    // ocrs-Modelle: Status, Laden nur nach Klick (Größe vorher sichtbar)
    let mut start = false;
    let mut cancel = false;
    ui.horizontal_wrapped(|ui| {
        if models_ok {
            ui.label(RichText::new(lang.t("ocrs: Modelle vorhanden.", "ocrs: models present.")).small().color(style::dim(ui)));
        } else if let Some(d) = &p.download {
            ui.spinner();
            let n = d.done.load(Ordering::Relaxed);
            ui.label(RichText::new(format!("{} {} / {}", lang.t("Lade ocrs-Modelle …", "Downloading ocrs models …"), crate::pdf_tools::human_size(n), crate::pdf_tools::human_size(ocr_models::total_size()))).small());
            if ui.small_button(lang.t("Abbrechen", "Cancel")).clicked() {
                cancel = true;
            }
        } else {
            ui.label(RichText::new(lang.t("ocrs: Modelle fehlen.", "ocrs: models missing.")).small().color(style::dim(ui)));
            let label = format!("{} ({})", lang.t("Modelle laden", "Download models"), crate::pdf_tools::human_size(ocr_models::total_size()));
            if ui
                .small_button(label)
                .on_hover_text(format!(
                    "{}\n{}",
                    lang.t("Zwei Dateien von huggingface.co/robertknight/ocrs (Lizenz CC-BY-SA 4.0), geprüft per SHA-256.", "Two files from huggingface.co/robertknight/ocrs (licence CC-BY-SA 4.0), checked with SHA-256."),
                    ocr_models::dir(&p.models_dir).display()
                ))
                .clicked()
            {
                start = true;
            }
        }
    });
    if let Some((ok, msg)) = &p.download_msg {
        let c = if *ok { style::dim(ui) } else { style::ui().warning };
        ui.label(RichText::new(msg).small().color(c));
    }
    if start {
        p.start_download(ui.ctx());
    }
    if cancel && let Some(d) = &p.download {
        d.cancel.store(true, Ordering::Relaxed);
    }
    let o = &mut p.ocr;
    let status = match &tess {
        Some(p) => format!("Tesseract: {}", p.display()),
        None => lang.t("Tesseract ist nicht installiert.", "Tesseract is not installed.").to_string(),
    };
    ui.label(RichText::new(status).small().color(style::dim(ui)));
    ui.horizontal(|ui| {
        ui.label(lang.t("Sprachen (Tesseract)", "Languages (Tesseract)"));
        ui.add(egui::TextEdit::singleline(&mut o.languages).desired_width(100.0));
        ui.label("dpi");
        ui.add(egui::DragValue::new(&mut o.dpi).range(150..=600));
    });
    pages_field(ui, &mut o.pages, lang);
    ui.checkbox(&mut o.force, lang.t("Auch Seiten mit Text neu erkennen", "Also recognize pages that have text"));
    ui.horizontal(|ui| {
        ui.label(lang.t("Zusätzlich Text:", "Also text:"));
        ui.radio_value(&mut o.text_out, TextOut::None, lang.t("nein", "no"));
        ui.radio_value(&mut o.text_out, TextOut::Txt, ".txt");
        ui.radio_value(&mut o.text_out, TextOut::Md, ".md");
    });
}

fn protect_ui(ui: &mut egui::Ui, p: &mut PdfToolsUi, lang: Lang) {
    password_field(ui, lang.t("Öffnen-Passwort:", "Open password:"), &mut p.user_pw);
    password_field(ui, lang.t("Wiederholen:", "Repeat:"), &mut p.user_pw2);
    password_field(ui, lang.t("Besitzer-Passwort:", "Owner password:"), &mut p.owner_pw);
    ui.label(RichText::new(lang.t("Erlaubt (nur ein Hinweis – Reader können die Rechte ignorieren):", "Allowed (only a hint – readers may ignore the permissions):")).small().color(style::dim(ui)));
    let r = &mut p.rights;
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut r.print, lang.t("Drucken", "Print"));
        ui.add_enabled(r.print, egui::Checkbox::new(&mut r.print_high, lang.t("in hoher Qualität", "in high quality")));
        ui.checkbox(&mut r.copy, lang.t("Kopieren", "Copy"));
        ui.checkbox(&mut r.modify, lang.t("Ändern", "Modify"));
        ui.checkbox(&mut r.annotate, lang.t("Kommentieren", "Annotate"));
        ui.checkbox(&mut r.fill_forms, lang.t("Formulare ausfüllen", "Fill forms"));
        ui.checkbox(&mut r.assemble, lang.t("Seiten zusammenstellen", "Assemble pages"));
        ui.checkbox(&mut r.accessibility, lang.t("Barrierefreiheit", "Accessibility"));
    });
}

fn output_ui(ui: &mut egui::Ui, p: &mut PdfToolsUi, lang: Lang) {
    ui.label(RichText::new(lang.t("Ausgabe", "Output")).strong());
    ui.horizontal(|ui| {
        let mut here = p.out_dir.is_none();
        ui.radio_value(&mut here, true, lang.t("Neben der Quelle", "Next to the source"));
        ui.radio_value(&mut here, false, lang.t("Zielordner", "Target folder"));
        if here {
            p.out_dir = None;
        } else {
            if p.out_dir.is_none() {
                p.out_dir = Some(PathBuf::new());
            }
            if ui.button(lang.t("Wählen …", "Choose …")).clicked() {
                let start = p.files.first().and_then(|f| f.parent()).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
                if let Some(d) = crate::platform::notify::pick_folder(&start) {
                    p.out_dir = Some(PathBuf::from(d));
                }
            }
            if let Some(d) = &p.out_dir {
                ui.label(RichText::new(d.display().to_string()).monospace().small());
            }
        }
    });
    ui.horizontal(|ui| {
        ui.label(lang.t("Anhang an den Dateinamen", "Suffix for the file name"));
        ui.add(egui::TextEdit::singleline(&mut p.suffix).desired_width(140.0));
    });
    if p.tool.never_overwrite() {
        ui.label(RichText::new(lang.t("Immer eine neue Datei – nichts wird überschrieben.", "Always a new file – nothing is overwritten.")).small().color(style::dim(ui)));
        return;
    }
    ui.checkbox(&mut p.overwrite, lang.t("Vorhandene Dateien überschreiben (auch die Quelle!)", "Overwrite existing files (including the source!)"));
    if p.overwrite {
        ui.label(RichText::new(lang.t("Achtung: Das Original kann ersetzt werden.", "Caution: the original may be replaced.")).small().color(style::ui().warning));
    }
}

fn report_ui(ui: &mut egui::Ui, p: &PdfToolsUi, lang: Lang) {
    if let Some(e) = &p.error {
        ui.label(RichText::new(e).color(style::ui().warning));
    }
    if let Some((ok, failed)) = p.done {
        ui.label(RichText::new(format!("{}: {ok} {}, {failed} {}", lang.t("Fertig", "Done"), lang.t("erfolgreich", "succeeded"), lang.t("fehlgeschlagen", "failed"))).strong());
    }
    for l in &p.log {
        let r = &l.report;
        let name = r.input.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            ui.label(if r.ok { "✓" } else { "✗" });
            ui.label(RichText::new(name).strong());
            ui.label(&r.message);
        });
        for o in &r.outputs {
            ui.horizontal(|ui| {
                ui.add_space(18.0);
                let s = o.display().to_string();
                if ui.link(RichText::new(&s).monospace().small()).on_hover_text(lang.t("Im Ordner zeigen", "Show in folder")).clicked() && !s.contains(',') && !s.contains('"') {
                    crate::platform::open::reveal(&s);
                }
            });
        }
        for n in &r.notes {
            ui.horizontal(|ui| {
                ui.add_space(18.0);
                ui.label(RichText::new(n).small().color(style::dim(ui)));
            });
        }
    }
}

#[cfg(test)]
mod tool_switch_tests {
    use super::*;

    #[test]
    fn switching_tool_clears_report() {
        let mut p = PdfToolsUi::new(ToolKind::Compress);
        p.error = Some("x".into());
        p.done = Some((1, 2));
        p.select_tool(ToolKind::Compress);
        assert!(p.error.is_some() && p.done.is_some(), "dasselbe Werkzeug: Bericht bleibt");
        p.select_tool(ToolKind::Merge);
        assert!(p.tool == ToolKind::Merge && p.error.is_none() && p.done.is_none() && p.log.is_empty());
    }
}
