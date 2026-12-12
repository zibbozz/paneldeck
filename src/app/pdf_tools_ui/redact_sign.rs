//! Fenster „PDF-Werkzeuge“, Teil 2 (#524): Schwärzen, digital signieren und Signaturen prüfen samt eigener
//! Vertrauensliste. Die Arbeit macht wie bei allen Werkzeugen der Helferprozess; hier stehen nur Eingaben, die
//! Vorschau zum Abhaken und die Ergebnisse der Prüfung.
//!
//! Abgrenzung zu #523: Das **Unterschriftsbild** im PDF-Editor (Werkzeug *Unterschrift*, `editor_ui/pdf_sign.rs`) ist
//! nur ein Bild auf der Seite. Hier geht es um die **digitale Signatur** mit Zertifikat – die Texte sagen das
//! ausdrücklich, damit beides nicht verwechselt wird.

use super::{password_field, PdfToolsUi, ToolKind};
use crate::pdf_tools::job::{Job, Tool};
use crate::pdf_tools::redact::find::{Pattern, Query};
use crate::pdf_tools::redact::job::{FindOpts, Preview, RedactOpts};
use crate::pdf_tools::redact::{Area, DPI_MAX, DPI_MIN};
use crate::pdf_tools::sign::job::{Corner, KeySource, Placement, SignInfo, SignOpts};
use crate::pdf_tools::sign::SigStatus;
use crate::pdf_tools::trust;
use crate::pdf_tools::{wipe, OutputOpts, Password};
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, RichText};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Wo der Schlüssel herkommt (Oberfläche).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyKind {
    Pfx,
    Store,
}

/// Wo die Signatur steht (Oberfläche).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlaceKind {
    Invisible,
    Corner,
    Field,
}

/// Auftrag, den die Optionen anfordern (außer *Start*).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Request {
    /// Schwärz-Vorschau suchen.
    Find,
    /// Signaturfelder der Datei lesen (Signieren) bzw. erneut prüfen (Prüfen).
    Info,
}

/// Ein Zertifikat aus „Eigene Zertifikate“ (nur Windows).
#[derive(Clone, Debug)]
pub(super) struct StoreEntry {
    pub thumbprint: String,
    pub label: String,
}

pub(super) struct RedactSignUi {
    // ---- Schwärzen
    pub search: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: String,
    pub patterns: Vec<Pattern>,
    pub full_pages: String,
    pub dpi: u32,
    pub ocr: bool,
    pub preview: Option<Preview>,
    /// Vorschau gehört zu dieser Datei.
    pub preview_file: Option<PathBuf>,
    pub ticked: Vec<bool>,
    pub keep_bookmarks: Vec<bool>,
    // ---- Signieren
    pub key: KeyKind,
    pub pfx: Option<PathBuf>,
    pub pfx_pw: String,
    pub store: Option<Vec<StoreEntry>>,
    pub store_pick: Option<String>,
    pub place: PlaceKind,
    pub page_last: bool,
    pub page: u32,
    pub corner: Corner,
    pub width_mm: f32,
    pub height_mm: f32,
    pub field: String,
    pub name: String,
    pub reason: String,
    pub location: String,
    pub contact: String,
    pub show_date: bool,
    pub image: Option<PathBuf>,
    // ---- Prüfen / Signaturfelder
    pub infos: Vec<SignInfo>,
    pub trust_msg: Option<(bool, String)>,
    pub request: Option<Request>,
}

impl Default for RedactSignUi {
    fn default() -> Self {
        RedactSignUi {
            search: String::new(),
            case_sensitive: false,
            whole_word: false,
            regex: String::new(),
            patterns: Vec::new(),
            full_pages: String::new(),
            dpi: crate::pdf_tools::redact::DPI_DEFAULT,
            ocr: false,
            preview: None,
            preview_file: None,
            ticked: Vec::new(),
            keep_bookmarks: Vec::new(),
            key: KeyKind::Pfx,
            pfx: None,
            pfx_pw: String::new(),
            store: None,
            store_pick: None,
            place: PlaceKind::Invisible,
            page_last: true,
            page: 1,
            corner: Corner::BottomRight,
            width_mm: 70.0,
            height_mm: 25.0,
            field: String::new(),
            name: String::new(),
            reason: String::new(),
            location: String::new(),
            contact: String::new(),
            show_date: true,
            image: None,
            infos: Vec::new(),
            trust_msg: None,
            request: None,
        }
    }
}

impl RedactSignUi {
    pub fn clear_secrets(&mut self) {
        wipe(&mut self.pfx_pw);
    }

    fn queries(&self) -> Vec<Query> {
        let mut q = Vec::new();
        for line in self.search.lines().map(str::trim).filter(|l| !l.is_empty()) {
            q.push(Query::Text { text: line.to_string(), case_sensitive: self.case_sensitive, whole_word: self.whole_word });
        }
        if !self.regex.trim().is_empty() {
            q.push(Query::Regex { pattern: self.regex.trim().to_string(), case_sensitive: self.case_sensitive });
        }
        q.extend(self.patterns.iter().map(|p| Query::Pattern(*p)));
        q
    }

    /// Vorschau verwerfen, wenn sie nicht mehr zur Datei passt.
    pub fn sync_files(&mut self, files: &[PathBuf]) {
        if self.preview.is_some() && self.preview_file.as_ref() != files.first().filter(|_| files.len() == 1) {
            self.preview = None;
            self.preview_file = None;
            self.ticked.clear();
            self.keep_bookmarks.clear();
        }
        self.infos.retain(|i| i.file < files.len());
    }
}

/// Werkzeug des Auftrags für Schwärzen/Signieren/Prüfen; `Err` = Grund, warum *Start* nicht geht.
pub(super) fn tool(p: &PdfToolsUi, lang: Lang) -> Result<Tool, String> {
    let r = &p.rs;
    match p.tool {
        ToolKind::Redact => {
            if p.files.len() != 1 {
                return Err(lang.t("Zum Schwärzen genau ein PDF wählen", "Select exactly one PDF to redact").into());
            }
            let mut areas = Vec::new();
            let mut terms = Vec::new();
            if let Some(pv) = &r.preview {
                for (h, on) in pv.hits.iter().zip(&r.ticked) {
                    if *on {
                        areas.extend(h.rects.iter().map(|rect| Area { page: h.page, rect: *rect }));
                        terms.push(h.text.clone());
                    }
                }
            }
            terms.sort();
            terms.dedup();
            if areas.is_empty() && r.full_pages.trim().is_empty() {
                return Err(lang.t("Erst suchen und Treffer abhaken oder ganze Seiten angeben", "Search and tick hits first, or enter whole pages").into());
            }
            let ocr = r.ocr.then(|| p.ocr_opts());
            Ok(Tool::Redact { opts: RedactOpts { areas, full_pages: r.full_pages.trim().to_string(), terms, dpi: r.dpi, keep_bookmarks: r.keep_bookmarks.clone(), ocr } })
        }
        ToolKind::Sign => {
            let key = match r.key {
                KeyKind::Pfx => {
                    let Some(f) = &r.pfx else { return Err(lang.t("Schlüsseldatei (.pfx/.p12) wählen", "Choose a key file (.pfx/.p12)").into()) };
                    KeySource::Pfx { file: f.clone(), password: Password::new(r.pfx_pw.clone()) }
                }
                KeyKind::Store => {
                    let Some(t) = &r.store_pick else { return Err(lang.t("Zertifikat wählen", "Choose a certificate").into()) };
                    KeySource::WindowsStore { thumbprint: t.clone() }
                }
            };
            let placement = match r.place {
                PlaceKind::Invisible => Placement::Invisible,
                PlaceKind::Corner => Placement::Corner { page: (!r.page_last).then_some(r.page.max(1)), corner: r.corner, width_mm: r.width_mm, height_mm: r.height_mm },
                PlaceKind::Field => {
                    if p.files.len() != 1 {
                        return Err(lang.t("Ein vorhandenes Feld geht nur mit genau einem PDF", "An existing field only works with exactly one PDF").into());
                    }
                    if r.field.is_empty() {
                        return Err(lang.t("Erst „Felder lesen“ und ein Feld wählen", "Click “Read fields” and choose a field first").into());
                    }
                    Placement::Field { name: r.field.clone() }
                }
            };
            Ok(Tool::Sign {
                opts: SignOpts {
                    key,
                    placement,
                    name: r.name.clone(),
                    reason: r.reason.clone(),
                    location: r.location.clone(),
                    contact: r.contact.clone(),
                    show_date: r.show_date,
                    image: if r.place == PlaceKind::Invisible { None } else { r.image.clone() },
                },
            })
        }
        ToolKind::Verify => Ok(Tool::SignInfo { trust_dir: Some(trust::dir(&p.data_dir)) }),
        _ => Err(String::new()),
    }
}

/// Auftrag einer Anfrage (Vorschau suchen, Felder lesen/erneut prüfen).
pub(super) fn request_job(p: &PdfToolsUi, req: Request, lang: Lang) -> Result<Job, String> {
    if p.files.is_empty() {
        return Err(lang.t("Erst Dateien hinzufügen", "Add files first").into());
    }
    let (tool, inputs) = match req {
        Request::Find => {
            if p.files.len() != 1 {
                return Err(lang.t("Zum Schwärzen genau ein PDF wählen", "Select exactly one PDF to redact").into());
            }
            let queries = p.rs.queries();
            if queries.is_empty() {
                return Err(lang.t("Suchbegriff, regulären Ausdruck oder Muster angeben", "Enter a search term, regular expression or pattern").into());
            }
            (Tool::RedactFind { opts: FindOpts { queries } }, p.files.clone())
        }
        Request::Info => (Tool::SignInfo { trust_dir: Some(trust::dir(&p.data_dir)) }, p.files.clone()),
    };
    let password = (req == Request::Find && !p.input_pw.is_empty()).then(|| Password::new(p.input_pw.clone()));
    Ok(Job { tool, inputs, output: OutputOpts::default(), password, lang: if lang == Lang::De { "de".into() } else { "en".into() }, pdfium: None })
}

/// Optionen „Schwärzen“.
pub(super) fn redact_ui(ui: &mut egui::Ui, p: &mut PdfToolsUi, lang: Lang, busy: bool) {
    let dim = style::dim(ui);
    ui.label(RichText::new(lang.t("1. Finden – Treffer werden erst nach dem Abhaken geschwärzt.", "1. Find – hits are only redacted once ticked.")).small().color(dim));
    let r = &mut p.rs;
    ui.horizontal(|ui| {
        ui.label(lang.t("Suchbegriffe (je Zeile einer)", "Search terms (one per line)"));
    });
    ui.add(egui::TextEdit::multiline(&mut r.search).desired_rows(2).desired_width(360.0));
    ui.horizontal(|ui| {
        ui.checkbox(&mut r.case_sensitive, lang.t("Groß/klein beachten", "Match case"));
        ui.checkbox(&mut r.whole_word, lang.t("Nur ganze Wörter", "Whole words only"));
    });
    ui.horizontal(|ui| {
        ui.label(lang.t("Regulärer Ausdruck", "Regular expression"));
        ui.add(egui::TextEdit::singleline(&mut r.regex).desired_width(220.0).font(egui::TextStyle::Monospace));
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(lang.t("Muster:", "Patterns:"));
        for pat in Pattern::ALL {
            let mut on = r.patterns.contains(&pat);
            if ui.checkbox(&mut on, pat.label(lang == Lang::De)).changed() {
                if on {
                    r.patterns.push(pat);
                } else {
                    r.patterns.retain(|x| *x != pat);
                }
            }
        }
    });
    ui.horizontal(|ui| {
        ui.label(lang.t("Ganze Seiten schwärzen", "Redact whole pages"));
        ui.add(egui::TextEdit::singleline(&mut r.full_pages).hint_text(lang.t("keine, z. B. 2,4-5", "none, e.g. 2,4-5")).desired_width(120.0));
    });
    if ui.add_enabled(!busy, egui::Button::new(lang.t("Suchen (Vorschau)", "Search (preview)"))).on_hover_text(lang.t("Sucht auf allen Seiten (braucht PDFium). Nichts wird verändert.", "Searches all pages (needs PDFium). Nothing is changed.")).clicked() {
        r.request = Some(Request::Find);
    }
    preview_ui(ui, r, lang);
    ui.add_space(4.0);
    ui.label(RichText::new(lang.t("2. Schwärzen", "2. Redact")).strong());
    ui.horizontal(|ui| {
        ui.label(lang.t("Auflösung der geschwärzten Seiten (dpi)", "Resolution of redacted pages (dpi)"));
        ui.add(egui::DragValue::new(&mut r.dpi).range(DPI_MIN..=DPI_MAX));
    });
    let mut ocr = r.ocr;
    ui.checkbox(&mut ocr, lang.t("Textebene per OCR (ohne geschwärzte Wörter)", "Text layer via OCR (without redacted words)"))
        .on_hover_text(lang.t("Gerasterte Seiten bleiben durchsuchbar. Engine und Modelle wie beim Werkzeug „Texterkennung (OCR)“.", "Rasterized pages stay searchable. Engine and models as in the “Text recognition (OCR)” tool."));
    p.rs.ocr = ocr;
    ui.label(
        RichText::new(lang.t(
            "Betroffene Seiten werden als Bild neu erzeugt, die Datei komplett neu geschrieben: Metadaten, Anmerkungen, Formulare (flach), Anhänge, JavaScript, Ebenen, Struktur und alte Stände fallen weg. Ergebnis ist immer eine neue Datei; eine Selbstprüfung sucht danach nach Resten.",
            "Affected pages are re-created as images and the file is written completely new: metadata, annotations, forms (flattened), attachments, JavaScript, layers, structure and old revisions are removed. The result is always a new file; a self-check then looks for leftovers.",
        ))
        .small()
        .color(dim),
    );
}

fn preview_ui(ui: &mut egui::Ui, r: &mut RedactSignUi, lang: Lang) {
    let Some(pv) = &r.preview else { return };
    let dim = style::dim(ui);
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{} {}", pv.hits.len(), lang.t("Treffer", "hit(s)"))).strong());
        if pv.truncated {
            ui.label(RichText::new(lang.t("(gekürzt – Suche enger fassen)", "(truncated – narrow the search)")).small().color(style::ui().warning));
        }
        if ui.small_button(lang.t("Alle", "All")).clicked() {
            r.ticked.iter_mut().for_each(|t| *t = true);
        }
        if ui.small_button(lang.t("Keine", "None")).clicked() {
            r.ticked.iter_mut().for_each(|t| *t = false);
        }
    });
    if pv.hits.is_empty() {
        ui.label(RichText::new(lang.t("Nichts gefunden (Scans ohne Text erst mit OCR durchsuchbar machen).", "Nothing found (make scans without text searchable with OCR first).")).small().color(dim));
    }
    egui::ScrollArea::vertical().id_salt("pdf_redact_hits").max_height(180.0).show(ui, |ui| {
        for (i, h) in pv.hits.iter().enumerate() {
            if let Some(t) = r.ticked.get_mut(i) {
                ui.checkbox(t, format!("{} {}: {}", lang.t("Seite", "Page"), h.page + 1, h.text));
            }
        }
    });
    // Warnung: derselbe Text ist an anderer Stelle nicht abgehakt.
    let mut by_text: BTreeMap<&str, (Vec<u32>, bool)> = BTreeMap::new();
    for (h, on) in pv.hits.iter().zip(&r.ticked) {
        let e = by_text.entry(h.text.as_str()).or_default();
        if *on {
            e.1 = true;
        } else {
            e.0.push(h.page + 1);
        }
    }
    for (text, (open, any)) in by_text {
        if any && !open.is_empty() {
            let pages: Vec<String> = open.iter().map(|p| p.to_string()).collect();
            ui.label(RichText::new(format!("⚠ „{text}“ {} {}", lang.t("bleibt sichtbar auf Seite", "stays visible on page"), pages.join(", "))).small().color(style::ui().warning));
        }
    }
    if !pv.bookmarks.is_empty() {
        ui.collapsing(format!("{} ({})", lang.t("Lesezeichen behalten", "Keep bookmarks"), pv.bookmarks.len()), |ui| {
            ui.label(RichText::new(lang.t("Vorschlag: Lesezeichen mit geschwärzten Begriffen fallen weg.", "Suggestion: bookmarks with redacted terms are dropped.")).small().color(dim));
            for (i, b) in pv.bookmarks.iter().enumerate() {
                if let Some(k) = r.keep_bookmarks.get_mut(i) {
                    ui.horizontal(|ui| {
                        ui.add_space(12.0 * b.level as f32);
                        let label = if b.contains_term { format!("⚠ {}", b.title) } else { b.title.clone() };
                        ui.checkbox(k, label);
                    });
                }
            }
        });
    }
}

/// Optionen „Digital signieren“.
pub(super) fn sign_ui(ui: &mut egui::Ui, p: &mut PdfToolsUi, lang: Lang, busy: bool) {
    let dim = style::dim(ui);
    ui.label(
        RichText::new(lang.t(
            "Digitale Signatur mit Zertifikat (PAdES B-B, ohne Zeitstempel, offline). Nicht zu verwechseln mit dem Unterschriftsbild im PDF-Editor – das ist nur ein Bild ohne Zertifikat.",
            "Digital signature with a certificate (PAdES B-B, without timestamp, offline). Not to be confused with the signature image in the PDF editor – that is only a picture without a certificate.",
        ))
        .small()
        .color(dim),
    );
    let r = &mut p.rs;
    ui.label(RichText::new(lang.t("Schlüssel", "Key")).strong());
    ui.horizontal(|ui| {
        ui.radio_value(&mut r.key, KeyKind::Pfx, lang.t(".pfx/.p12-Datei", ".pfx/.p12 file"));
        if cfg!(windows) {
            ui.radio_value(&mut r.key, KeyKind::Store, lang.t("Windows-Zertifikatspeicher (auch Smartcard)", "Windows certificate store (also smart card)"));
        }
    });
    match r.key {
        KeyKind::Pfx => {
            ui.horizontal(|ui| {
                if ui.button(lang.t("Datei wählen …", "Choose file …")).clicked()
                    && let Some(f) = crate::platform::notify::pick_files_filtered("PFX, P12", &["pfx", "p12"]).into_iter().next()
                {
                    r.pfx = Some(f);
                }
                if let Some(f) = &r.pfx {
                    ui.label(RichText::new(f.display().to_string()).monospace().small());
                }
            });
            password_field(ui, lang.t("Passwort der Schlüsseldatei:", "Password of the key file:"), &mut r.pfx_pw);
        }
        KeyKind::Store => store_ui(ui, r, lang),
    }
    ui.label(RichText::new(lang.t("Aussehen", "Appearance")).strong());
    ui.horizontal(|ui| {
        ui.radio_value(&mut r.place, PlaceKind::Invisible, lang.t("Unsichtbar", "Invisible"));
        ui.radio_value(&mut r.place, PlaceKind::Corner, lang.t("Kasten auf der Seite", "Box on the page"));
        ui.radio_value(&mut r.place, PlaceKind::Field, lang.t("Vorhandenes Signaturfeld", "Existing signature field"));
    });
    match r.place {
        PlaceKind::Invisible => {}
        PlaceKind::Corner => {
            ui.horizontal(|ui| {
                ui.checkbox(&mut r.page_last, lang.t("Letzte Seite", "Last page"));
                if !r.page_last {
                    ui.label(lang.t("Seite", "Page"));
                    ui.add(egui::DragValue::new(&mut r.page).range(1..=crate::pdf_tools::MAX_PAGES as u32));
                }
                egui::ComboBox::from_id_salt("pdf_sign_corner").selected_text(corner_label(r.corner, lang)).show_ui(ui, |ui| {
                    for c in [Corner::BottomRight, Corner::BottomLeft, Corner::TopRight, Corner::TopLeft] {
                        ui.selectable_value(&mut r.corner, c, corner_label(c, lang));
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label(lang.t("Größe (mm)", "Size (mm)"));
                ui.add(egui::DragValue::new(&mut r.width_mm).range(20.0..=200.0));
                ui.label("×");
                ui.add(egui::DragValue::new(&mut r.height_mm).range(10.0..=100.0));
            });
        }
        PlaceKind::Field => {
            let fields: Vec<(String, u32)> = r.infos.first().map(|i| i.empty_fields.iter().map(|f| (f.name.clone(), f.page)).collect()).unwrap_or_default();
            ui.horizontal(|ui| {
                if ui.add_enabled(!busy, egui::Button::new(lang.t("Felder lesen", "Read fields"))).clicked() {
                    r.request = Some(Request::Info);
                }
                let sel = if r.field.is_empty() { lang.t("Feld wählen …", "Choose field …").to_string() } else { r.field.clone() };
                egui::ComboBox::from_id_salt("pdf_sign_field").selected_text(sel).show_ui(ui, |ui| {
                    if fields.is_empty() {
                        ui.label(RichText::new(lang.t("Keine leeren Signaturfelder gelesen", "No empty signature fields read")).small());
                    }
                    for (name, page) in &fields {
                        ui.selectable_value(&mut r.field, name.clone(), format!("{name} ({} {page})", lang.t("Seite", "page")));
                    }
                });
            });
            ui.label(RichText::new(lang.t("Ein vorhandenes Feld geht nur, solange das PDF noch keine Signatur hat.", "An existing field only works while the PDF has no signature yet.")).small().color(dim));
        }
    }
    if r.place != PlaceKind::Invisible {
        ui.horizontal(|ui| {
            ui.label(lang.t("Name im Kasten", "Name in the box"));
            ui.add(egui::TextEdit::singleline(&mut r.name).hint_text(lang.t("aus dem Zertifikat", "from the certificate")).desired_width(200.0));
        });
        ui.checkbox(&mut r.show_date, lang.t("Datum anzeigen (Uhr dieses Rechners)", "Show date (clock of this computer)"));
        ui.horizontal(|ui| {
            ui.label(lang.t("Bild im Kasten (optional)", "Image in the box (optional)"));
            if ui.button(lang.t("Wählen …", "Choose …")).clicked()
                && let Some(f) = crate::platform::notify::pick_files_filtered("PNG, JPEG", &["png", "jpg", "jpeg"]).into_iter().next()
            {
                r.image = Some(f);
            }
            if let Some(f) = &r.image {
                ui.label(RichText::new(f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).monospace().small());
                if ui.small_button("✕").clicked() {
                    r.image = None;
                }
            }
        });
    }
    ui.horizontal(|ui| {
        ui.label(lang.t("Grund", "Reason"));
        ui.add(egui::TextEdit::singleline(&mut r.reason).desired_width(160.0));
        ui.label(lang.t("Ort", "Location"));
        ui.add(egui::TextEdit::singleline(&mut r.location).desired_width(120.0));
    });
    ui.horizontal(|ui| {
        ui.label(lang.t("Kontakt", "Contact"));
        ui.add(egui::TextEdit::singleline(&mut r.contact).desired_width(200.0));
    });
    ui.label(
        RichText::new(lang.t(
            "Ergebnis ist immer eine neue Datei; das Original bleibt unverändert. Schlüssel, Passwort und PIN werden nie gespeichert.",
            "The result is always a new file; the original stays unchanged. Key, password and PIN are never saved.",
        ))
        .small()
        .color(dim),
    );
}

fn corner_label(c: Corner, lang: Lang) -> &'static str {
    match c {
        Corner::BottomRight => lang.t("unten rechts", "bottom right"),
        Corner::BottomLeft => lang.t("unten links", "bottom left"),
        Corner::TopRight => lang.t("oben rechts", "top right"),
        Corner::TopLeft => lang.t("oben links", "top left"),
    }
}

#[cfg(windows)]
fn load_store() -> Vec<StoreEntry> {
    crate::pdf_tools::sign::winstore::list_signing_certs()
        .into_iter()
        .map(|c| {
            let expired = if c.expired { " ⚠" } else { "" };
            StoreEntry { thumbprint: crate::pdf_tools::sign::job::thumbprint_hex(&c.thumbprint), label: format!("{} – {} ({}){expired}", c.subject, c.issuer, c.not_after) }
        })
        .collect()
}

#[cfg(not(windows))]
fn load_store() -> Vec<StoreEntry> {
    Vec::new()
}

fn store_ui(ui: &mut egui::Ui, r: &mut RedactSignUi, lang: Lang) {
    let list = r.store.get_or_insert_with(load_store);
    let sel = r.store_pick.as_ref().and_then(|t| list.iter().find(|e| &e.thumbprint == t)).map(|e| e.label.clone()).unwrap_or_else(|| lang.t("Zertifikat wählen …", "Choose certificate …").to_string());
    let mut refresh = false;
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("pdf_sign_store").selected_text(sel).width(380.0).show_ui(ui, |ui| {
            if list.is_empty() {
                ui.label(RichText::new(lang.t("Keine Zertifikate mit privatem Schlüssel zum Signieren", "No certificates with a private key for signing")).small());
            }
            for e in list.iter() {
                ui.selectable_value(&mut r.store_pick, Some(e.thumbprint.clone()), &e.label);
            }
        });
        if ui.small_button("⟳").on_hover_text(lang.t("Neu einlesen (z. B. nach dem Einstecken einer Smartcard)", "Read again (e.g. after inserting a smart card)")).clicked() {
            refresh = true;
        }
    });
    ui.label(RichText::new(lang.t("Nur gelesen: „Eigene Zertifikate“ des Benutzers. Die PIN einer Karte fragt Windows selbst ab.", "Read only: the user's “Personal” certificates. Windows asks for a card's PIN itself.")).small().color(style::dim(ui)));
    if refresh {
        r.store = None;
    }
}

/// Ergebnisse „Signaturen prüfen“ und die Vertrauensliste.
pub(super) fn verify_ui(ui: &mut egui::Ui, p: &mut PdfToolsUi, lang: Lang, busy: bool) {
    let dim = style::dim(ui);
    ui.label(
        RichText::new(lang.t(
            "Prüft offline: Unversehrtheit, Signatur und Zertifikatskette. Vertrauenswürdig nur, wenn das Zertifikat (oder eine Stammstelle der Kette) in deiner Vertrauensliste steht – Stammzertifikate des Systems zählen nicht. Sperrstatus wird nicht geprüft (offline).",
            "Checks offline: integrity, signature and certificate chain. Trusted only if the certificate (or a root of its chain) is in your trust list – the system's root certificates do not count. Revocation is not checked (offline).",
        ))
        .small()
        .color(dim),
    );
    let dir = trust::dir(&p.data_dir);
    let mut changed: Option<Result<String, String>> = None;
    for info in &p.rs.infos {
        let name = p.files.get(info.file).and_then(|f| f.file_name()).map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        ui.label(RichText::new(name).strong());
        if let Some(e) = &info.error {
            ui.label(RichText::new(e).small().color(style::ui().warning));
        }
        if info.signatures.is_empty() && info.error.is_none() {
            ui.label(RichText::new(lang.t("Keine Signaturen", "No signatures")).small().color(dim));
        }
        for s in &info.signatures {
            let i = &s.info;
            let (text, color) = match i.status {
                SigStatus::Valid => (lang.t("gültig", "valid"), style::ui().success),
                SigStatus::ValidUntrusted => (lang.t("gültig, Aussteller nicht vertrauenswürdig", "valid, issuer not trusted"), style::ui().warning),
                SigStatus::Invalid => (lang.t("ungültig", "invalid"), style::ui().error),
                SigStatus::Indeterminate => (lang.t("nicht prüfbar", "indeterminate"), style::ui().warning),
            };
            ui.horizontal_wrapped(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new(text).color(color).strong());
                ui.label(format!("{} – {}", i.field, i.signer.clone().unwrap_or_else(|| "?".into())));
                if let Some(t) = &i.claimed_time {
                    ui.label(RichText::new(format!("{} {t}", lang.t("laut Dokument", "claimed"))).small().color(dim));
                }
            });
            let mut notes = Vec::new();
            if i.modified_after {
                notes.push(lang.t("Nach dem Signieren geändert (spätere Stände nicht abgedeckt)", "Changed after signing (later revisions not covered)").to_string());
            }
            if let Some(a) = &i.trust_anchor {
                notes.push(format!("{} {a}", lang.t("Vertrauensanker:", "Trust anchor:")));
            }
            notes.extend(i.issues.iter().cloned());
            for n in notes {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.label(RichText::new(n).small().color(dim));
                });
            }
            if let (Some(der), Some(c)) = (&s.candidate, &s.candidate_info) {
                let trusted = trust::contains(&dir, der);
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(24.0);
                    ui.label(RichText::new(format!("{} {} ({} {})", lang.t("Zertifikat:", "Certificate:"), c.subject, lang.t("bis", "until"), c.not_after)).small());
                    if trusted {
                        if ui.add_enabled(!busy, egui::Button::new(lang.t("Aus Vertrauensliste entfernen", "Remove from trust list")).small()).clicked() {
                            changed = Some(trust::remove(&dir, &c.fingerprint).map(|_| lang.t("Aus der Vertrauensliste entfernt.", "Removed from the trust list.").to_string()).map_err(|e| e.to_string()));
                        }
                    } else if ui
                        .add_enabled(!busy, egui::Button::new(lang.t("Diesem Zertifikat vertrauen", "Trust this certificate")).small())
                        .on_hover_text(format!(
                            "{}\nSHA-256: {}",
                            lang.t("Legt das Zertifikat in die eigene Vertrauensliste (pdf-trust im Datenordner). Nur tun, wenn du sicher bist, von wem es stammt (Fingerabdruck vergleichen).", "Puts the certificate into your own trust list (pdf-trust in the data folder). Only do this if you are sure who it comes from (compare the fingerprint)."),
                            c.fingerprint
                        ))
                        .clicked()
                    {
                        changed = Some(trust::add(&dir, der).map(|_| lang.t("Zur Vertrauensliste hinzugefügt.", "Added to the trust list.").to_string()).map_err(|e| e.to_string()));
                    }
                });
            } else if i.status == SigStatus::ValidUntrusted {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.label(RichText::new(lang.t("Das Stammzertifikat steckt nicht in der Signatur – seine Datei unten unter „Vertrauensliste“ hinzufügen.", "The root certificate is not part of the signature – add its file below under “Trust list”.")).small().color(dim));
                });
            }
        }
    }
    ui.add_space(4.0);
    trust_list_ui(ui, &dir, lang, &mut changed);
    if let Some(r) = changed {
        let ok = r.is_ok();
        p.rs.trust_msg = Some(match r {
            Ok(m) => (true, m),
            Err(e) => (false, e),
        });
        // Nach einer Änderung neu prüfen, damit der Status stimmt.
        if ok && !p.rs.infos.is_empty() && !p.files.is_empty() {
            p.rs.request = Some(Request::Info);
        }
    }
    if let Some((ok, msg)) = &p.rs.trust_msg {
        ui.label(RichText::new(msg).small().color(if *ok { dim } else { style::ui().warning }));
    }
}

fn trust_list_ui(ui: &mut egui::Ui, dir: &std::path::Path, lang: Lang, changed: &mut Option<Result<String, String>>) {
    let entries = trust::list(dir);
    ui.collapsing(format!("{} ({})", lang.t("Vertrauensliste", "Trust list"), entries.iter().map(|e| e.certs.len()).sum::<usize>()), |ui| {
        ui.label(
            RichText::new(lang.t(
                "Eigene vertrauenswürdige Zertifikate in pdf-trust im Datenordner (.cer, .crt, .der, .pem) – nur für Paneldeck, in den Sicherungen enthalten. Windows-Zertifikatspeicher werden dafür weder gelesen noch geändert.",
                "Your own trusted certificates in pdf-trust in the data folder (.cer, .crt, .der, .pem) – for Paneldeck only, included in backups. Windows certificate stores are neither read nor changed for this.",
            ))
            .small()
            .color(style::dim(ui)),
        );
        for e in &entries {
            let file = e.file.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            for c in &e.certs {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("{} ({} {})", c.subject, lang.t("bis", "until"), c.not_after));
                    ui.label(RichText::new(&file).monospace().small().color(style::dim(ui))).on_hover_text(format!("SHA-256: {}", c.fingerprint));
                    if e.certs.len() == 1 && ui.small_button(lang.t("Entfernen", "Remove")).clicked() {
                        *changed = Some(trust::remove(dir, &c.fingerprint).map(|_| lang.t("Aus der Vertrauensliste entfernt.", "Removed from the trust list.").to_string()).map_err(|x| x.to_string()));
                    }
                });
            }
        }
        ui.horizontal(|ui| {
            if ui.button(lang.t("Zertifikat hinzufügen …", "Add certificate …")).clicked()
                && let Some(f) = crate::platform::notify::pick_files_filtered(lang.t("Zertifikate", "Certificates"), trust::EXTENSIONS).into_iter().next()
            {
                *changed = Some(trust::import_file(dir, &f).map(|v| format!("{} {}", v.len(), lang.t("Zertifikat(e) hinzugefügt.", "certificate(s) added."))).map_err(|x| x.to_string()));
            }
            let shown = dir.display().to_string();
            if dir.is_dir() && !shown.contains(',') && !shown.contains('"') && ui.button(lang.t("Ordner zeigen", "Show folder")).clicked() {
                crate::platform::open::reveal(&shown);
            }
        });
    });
}
