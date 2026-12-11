//! PDF-Reiter (#523): Zustand eines geöffneten PDFs im Editor – Bytes, Struktur (lopdf), Rückgängig, PDFium-Aufträge,
//! Seitenlayout. Gezeichnet wird in `pdf_view.rs`, Dialoge in `pdf_dialogs.rs`.
//!
//! Ein PDF hängt als [`PdfTab`] an seinem `DocEntry` (Feld `pdf`); der Text-Editor sieht es nicht (`doc` bleibt leer).
//! Jede Änderung läuft über [`PdfTab::apply`]: lopdf ändert das Dokument, danach wird die ganze Datei neu geschrieben
//! (im Speicher, [`crate::pdf::save::finalize`]) – das ist zugleich der Schnappschuss fürs Rückgängigmachen und der Stand,
//! den PDFium neu lädt. Gespeichert wird nur vom Nutzer (Strg+S/Speichern unter), atomar und immer als ganze Datei.

use crate::pdf::history::History;
use crate::pdf::textsel::TChar;
use crate::pdf::viewstate::Zoom;
use crate::pdf::{self, PdfError, annots, engine, forms, model, save};
use eframe::egui::{self, TextureHandle};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};

/// Rand um die Seiten und Abstand zwischen ihnen (Punkte der Oberfläche).
pub(super) const MARGIN: f32 = 16.0;
pub(super) const GAP: f32 = 12.0;
/// Breite der Miniaturen.
pub(super) const THUMB_W: f32 = 110.0;
/// Höchstens so viele Render-Aufträge gleichzeitig unterwegs.
const MAX_PENDING: usize = 6;

/// Warum Bearbeiten nicht geht (nur ansehen).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Blocked {
    /// Verschlüsselt: lopdf würde beim Schreiben den Schutz zerstören (#524 bringt „Schützen/Entschützen“).
    Encrypted,
    /// Struktur nicht lesbar (PDFium zeigt die Seiten trotzdem).
    Parse(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EngineState {
    Starting,
    Ready(usize),
    Failed(String),
}

pub(crate) struct Tex {
    pub tex: TextureHandle,
    pub width: u32,
    pub rev: u64,
}

/// Werkzeug der Werkzeugleiste.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Select,
    Note,
    FreeText,
    Highlight,
    Underline,
    StrikeOut,
    Squiggly,
    Square,
    Circle,
    Line,
    Arrow,
    Ink,
    Stamp,
    Link,
    Signature,
    Field,
}

impl Tool {
    pub const ALL: [Tool; 16] = [
        Tool::Select,
        Tool::Note,
        Tool::FreeText,
        Tool::Highlight,
        Tool::Underline,
        Tool::StrikeOut,
        Tool::Squiggly,
        Tool::Square,
        Tool::Circle,
        Tool::Line,
        Tool::Arrow,
        Tool::Ink,
        Tool::Stamp,
        Tool::Link,
        Tool::Signature,
        Tool::Field,
    ];

    pub fn label(self, lang: crate::state::Lang) -> &'static str {
        match self {
            Tool::Select => lang.t("Auswählen", "Select"),
            Tool::Note => lang.t("Notiz", "Note"),
            Tool::FreeText => lang.t("Text", "Text"),
            Tool::Highlight => lang.t("Hervorheben", "Highlight"),
            Tool::Underline => lang.t("Unterstreichen", "Underline"),
            Tool::StrikeOut => lang.t("Durchstreichen", "Strike out"),
            Tool::Squiggly => lang.t("Wellenlinie", "Squiggly"),
            Tool::Square => lang.t("Rechteck", "Rectangle"),
            Tool::Circle => lang.t("Kreis", "Circle"),
            Tool::Line => lang.t("Linie", "Line"),
            Tool::Arrow => lang.t("Pfeil", "Arrow"),
            Tool::Ink => lang.t("Freihand", "Ink"),
            Tool::Stamp => lang.t("Stempel", "Stamp"),
            Tool::Link => lang.t("Link", "Link"),
            Tool::Signature => lang.t("Unterschrift", "Signature"),
            Tool::Field => lang.t("Formularfeld", "Form field"),
        }
    }

    /// Markiert Text (Ziehen wählt Zeichen statt eines Rechtecks).
    pub fn marks_text(self) -> bool {
        matches!(self, Tool::Select | Tool::Highlight | Tool::Underline | Tool::StrikeOut | Tool::Squiggly)
    }
}

/// Seitenleiste.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Thumbs,
    Outline,
    Fields,
    Annots,
}

pub(crate) struct Find {
    pub query: String,
    pub case: bool,
    pub hits: Vec<(usize, Range<usize>)>,
    pub cur: usize,
    /// Suche neu ausführen (Text oder Seiten haben sich geändert).
    pub stale: bool,
    pub focus: bool,
}

/// Ziehen auf einer Seite (Koordinaten der Ansicht in Seitenpunkten, oben links = 0).
#[derive(Clone, Debug)]
pub(crate) struct Drag {
    pub page: usize,
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub ink: Vec<(f32, f32)>,
}

/// Offene kleine Fenster des Reiters.
#[derive(Clone, Debug)]
pub(crate) enum Popup {
    /// Textfeld ausfüllen.
    FillText { field: String, value: String, multiline: bool, at: egui::Pos2, width: f32 },
    /// Auswahlfeld (Dropdown/Liste).
    FillChoice { field: String, options: Vec<(String, String)>, selected: Vec<String>, multi: bool, editable: bool, text: String, at: egui::Pos2 },
    /// Text für Notiz, Freitext oder Stempel.
    AnnotText { tool: Tool, page: usize, rect: pdf::model::PdfRect, text: String },
    /// Ziel eines neuen Links.
    LinkTarget { page: usize, rect: pdf::model::PdfRect, input: String },
    /// Link öffnen? (Web/Datei: erst nach Bestätigung)
    OpenLink(model::Target),
    /// Neues Formularfeld.
    NewField { page: usize, rect: pdf::model::PdfRect, name: String, kind: usize, options: String, required: bool },
    /// Unterschrift platzieren (Auswahl aus den gespeicherten, neue anlegen).
    Signature { page: usize, rect: Option<pdf::model::PdfRect> },
}

pub(crate) struct PdfTab {
    pub path: PathBuf,
    /// Kennung für PDFium (eindeutig je Reiter).
    pub id: u64,
    /// Stand: steigt mit jeder Änderung (PDFium lädt neu, alte Bilder werden ersetzt).
    pub rev: u64,
    pub bytes: Arc<Vec<u8>>,
    saved: Arc<Vec<u8>>,
    pub doc: Option<lopdf::Document>,
    pub blocked: Option<Blocked>,
    /// Passwort nur im Speicher (nie gespeichert, nie an Agenten).
    password: Option<String>,
    pub need_password: bool,
    pub pw_input: String,
    pub pw_wrong: bool,
    pub pages: Vec<model::PageInfo>,
    /// Größe jeder Seite in der Ansicht (Punkte, gedreht).
    pub sizes: Vec<(f32, f32)>,
    pub links: Vec<model::Link>,
    pub outline: Vec<model::OutlineItem>,
    pub fields: Vec<forms::Field>,
    pub annots: Vec<annots::AnnotInfo>,
    pub signed: usize,
    pub history: History,
    pub engine: EngineState,
    tx: Sender<engine::Resp>,
    rx: Receiver<engine::Resp>,
    pub tex: HashMap<(usize, bool), Tex>,
    pending: HashSet<(usize, bool)>,
    pub chars: HashMap<usize, Vec<TChar>>,
    chars_pending: HashSet<usize>,
    pub zoom: Zoom,
    /// Bildlauf in Punkten der Oberfläche.
    pub scroll: egui::Vec2,
    /// Gemerkte Position, sobald das Layout bekannt ist (Seite, Anteil).
    pub restore: Option<(usize, f32)>,
    pub side: Option<Side>,
    pub tool: Tool,
    pub color: [f32; 3],
    pub find: Option<Find>,
    /// Textauswahl: Seite, Anker, Cursor (Zeichenindex).
    pub sel: Option<(usize, usize, usize)>,
    pub sel_annot: Option<lopdf::ObjectId>,
    pub thumb_sel: Option<usize>,
    pub drag: Option<Drag>,
    pub popup: Option<Popup>,
    pub hint: Option<String>,
    /// Felder hervorheben.
    pub show_fields: bool,
    /// Zuletzt sichtbare Seite (für Statuszeile und gemerkte Ansicht).
    pub current: usize,
    pub view_dirty: bool,
    /// Bereich der Seiten beim letzten Zeichnen (für Sprünge).
    pub avail: egui::Vec2,
}

/// Seitenlayout bei gegebenem Zoom.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Layout {
    pub scale: f32,
    pub tops: Vec<f32>,
    pub total: egui::Vec2,
}

/// Seiten untereinander (fortlaufend), zentriert; `current` bestimmt „Seite einpassen“.
pub(crate) fn layout(sizes: &[(f32, f32)], zoom: Zoom, avail: egui::Vec2, current: usize) -> Layout {
    let maxw = sizes.iter().map(|s| s.0).fold(1.0_f32, f32::max);
    let cur = sizes.get(current).copied().unwrap_or((595.0, 842.0));
    let aw = (avail.x - 2.0 * MARGIN).max(40.0);
    let ah = (avail.y - 2.0 * MARGIN).max(40.0);
    let scale = match zoom {
        Zoom::FitWidth => aw / maxw,
        Zoom::FitPage => (aw / cur.0.max(1.0)).min(ah / cur.1.max(1.0)),
        Zoom::Factor(f) => f * 4.0 / 3.0,
    }
    .clamp(0.05, 12.0);
    let mut tops = Vec::with_capacity(sizes.len());
    let mut y = MARGIN;
    for s in sizes {
        tops.push(y);
        y += s.1 * scale + GAP;
    }
    let total = egui::vec2(maxw * scale + 2.0 * MARGIN, (y - GAP + MARGIN).max(0.0));
    Layout { scale, tops, total }
}

/// Seite an der Höhe `y` (Inhaltskoordinaten).
pub(crate) fn page_at(l: &Layout, y: f32) -> usize {
    match l.tops.binary_search_by(|t| t.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Less)) {
        Ok(i) => i,
        Err(0) => 0,
        Err(i) => i - 1,
    }
}

/// Zoom-Stufen für +/−.
pub(crate) fn zoom_step(current: f32, up: bool) -> f32 {
    const STEPS: [f32; 14] = [0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0];
    if up {
        STEPS.iter().copied().find(|s| *s > current + 0.001).unwrap_or(8.0)
    } else {
        STEPS.iter().rev().copied().find(|s| *s < current - 0.001).unwrap_or(0.1)
    }
}

fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl PdfTab {
    /// Datei lesen und öffnen. Fehler nur, wenn die Datei nicht lesbar oder zu groß ist – Strukturfehler machen den Reiter
    /// „nur ansehen“.
    pub fn open(path: &Path, dir: Option<&Path>) -> Result<PdfTab, String> {
        let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
        if meta.len() > pdf::MAX_FILE_BYTES {
            return Err(PdfError::TooLarge.to_string());
        }
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        Ok(Self::from_bytes(path.to_path_buf(), bytes, dir))
    }

    pub fn from_bytes(path: PathBuf, bytes: Vec<u8>, dir: Option<&Path>) -> PdfTab {
        let bytes = Arc::new(bytes);
        let (tx, rx) = engine::reply_channel();
        let view = dir.and_then(|d| pdf::viewstate::load(d, &path));
        let mut t = PdfTab {
            path,
            id: next_id(),
            rev: 1,
            saved: bytes.clone(),
            bytes,
            doc: None,
            blocked: None,
            password: None,
            need_password: false,
            pw_input: String::new(),
            pw_wrong: false,
            pages: Vec::new(),
            sizes: Vec::new(),
            links: Vec::new(),
            outline: Vec::new(),
            fields: Vec::new(),
            annots: Vec::new(),
            signed: 0,
            history: History::new(pdf::UNDO_BUDGET_BYTES),
            engine: EngineState::Starting,
            tx,
            rx,
            tex: HashMap::new(),
            pending: HashSet::new(),
            chars: HashMap::new(),
            chars_pending: HashSet::new(),
            zoom: view.map(|v| v.zoom).unwrap_or(Zoom::FitWidth),
            scroll: egui::Vec2::ZERO,
            restore: view.map(|v| (v.page, v.frac)),
            side: if view.is_none_or(|v| v.thumbs) { Some(Side::Thumbs) } else { None },
            tool: Tool::Select,
            color: [1.0, 0.85, 0.0],
            find: None,
            sel: None,
            sel_annot: None,
            thumb_sel: None,
            drag: None,
            popup: None,
            hint: None,
            show_fields: true,
            current: 0,
            view_dirty: false,
            avail: egui::vec2(800.0, 600.0),
        };
        t.parse();
        if !t.need_password {
            t.reopen();
        }
        t
    }

    /// Struktur lesen (lopdf). Passwort nötig → warten; sonst Fehler = nur ansehen.
    fn parse(&mut self) {
        match model::load(&self.bytes, self.password.as_deref()) {
            Ok(d) => {
                self.blocked = model::is_encrypted(&d).then_some(Blocked::Encrypted);
                self.doc = Some(d);
                self.need_password = false;
            }
            Err(PdfError::Password) => {
                self.doc = None;
                self.need_password = true;
            }
            Err(e) => {
                self.doc = None;
                self.blocked = Some(Blocked::Parse(e.to_string()));
            }
        }
        self.refresh();
    }

    /// Abgeleitete Listen neu bilden.
    fn refresh(&mut self) {
        let Some(d) = &self.doc else {
            self.pages.clear();
            self.links.clear();
            self.outline.clear();
            self.fields.clear();
            self.annots.clear();
            self.signed = 0;
            return;
        };
        self.pages = model::pages(d);
        self.sizes = self.pages.iter().map(|p| p.view_size()).collect();
        self.links = model::links(d, &self.pages);
        self.outline = model::outline(d, &self.pages);
        self.fields = forms::fields_with(d, &self.pages);
        self.annots = annots::list(d, &self.pages);
        self.signed = forms::signature_count(d);
        if self.sel_annot.is_some_and(|id| !self.annots.iter().any(|a| a.id == Some(id))) {
            self.sel_annot = None;
        }
    }

    /// PDFium mit dem aktuellen Stand neu laden.
    fn reopen(&mut self) {
        self.pending.clear();
        self.chars.clear();
        self.chars_pending.clear();
        if let Some(f) = &mut self.find {
            f.stale = true;
        }
        let r = engine::send(engine::Req::Open { doc: self.id, rev: self.rev, bytes: self.bytes.clone(), password: self.password.clone() }, &self.tx);
        self.engine = match r {
            Ok(()) => match self.engine {
                EngineState::Ready(n) => EngineState::Ready(n),
                _ => EngineState::Starting,
            },
            Err(e) => EngineState::Failed(e.to_string()),
        };
    }

    /// Passwort eingeben (nur im Speicher).
    pub fn submit_password(&mut self) {
        let pw = std::mem::take(&mut self.pw_input);
        self.password = Some(pw);
        self.parse();
        if self.need_password {
            self.pw_wrong = true;
            self.password = None;
        } else {
            self.pw_wrong = false;
            self.reopen();
        }
    }

    pub fn has_password(&self) -> bool {
        self.password.is_some()
    }

    pub fn dirty(&self) -> bool {
        !Arc::ptr_eq(&self.bytes, &self.saved)
    }

    pub fn page_count(&self) -> usize {
        self.sizes.len()
    }

    pub fn editable(&self) -> bool {
        self.doc.is_some() && self.blocked.is_none() && !self.need_password
    }

    /// Eine Änderung anwenden: `f` ändert das Dokument, danach wird die Datei im Speicher neu geschrieben
    /// (Schnappschuss fürs Rückgängigmachen). Scheitert etwas, bleibt der alte Stand.
    pub fn apply<R>(&mut self, label: &str, f: impl FnOnce(&mut lopdf::Document) -> Result<R, PdfError>) -> Result<R, PdfError> {
        if let Some(b) = &self.blocked {
            return Err(match b {
                Blocked::Encrypted => PdfError::Encrypted,
                Blocked::Parse(e) => PdfError::Parse(e.clone()),
            });
        }
        let Some(doc) = self.doc.as_mut() else { return Err(PdfError::Parse("not loaded".into())) };
        let before = self.bytes.clone();
        let out = f(doc).and_then(|v| save::finalize(doc).map(|b| (v, b)));
        match out {
            Ok((v, bytes)) => {
                self.history.push(before, label);
                self.set_bytes(Arc::new(bytes));
                Ok(v)
            }
            Err(e) => {
                // Teiländerungen verwerfen
                self.doc = model::load(&before, self.password.as_deref()).ok();
                self.refresh();
                Err(e)
            }
        }
    }

    fn set_bytes(&mut self, b: Arc<Vec<u8>>) {
        self.bytes = b;
        self.rev += 1;
        self.refresh();
        self.sel = None;
        self.reopen();
    }

    fn restore_snapshot(&mut self, snap: Arc<Vec<u8>>) {
        self.doc = model::load(&snap, self.password.as_deref()).ok();
        self.set_bytes(snap);
    }

    pub fn undo(&mut self, lang: crate::state::Lang) {
        if let Some((prev, label)) = self.history.undo(self.bytes.clone()) {
            self.restore_snapshot(prev);
            self.hint = Some(format!("{}: {label}", lang.t("Rückgängig", "Undone")));
        }
    }

    pub fn redo(&mut self, lang: crate::state::Lang) {
        if let Some((next, label)) = self.history.redo(self.bytes.clone()) {
            self.restore_snapshot(next);
            self.hint = Some(format!("{}: {label}", lang.t("Wiederholt", "Redone")));
        }
    }

    /// Ist `path` die geöffnete Datei? (Signierte PDFs dürfen nur als neue Datei gespeichert werden.)
    pub fn is_own_path(&self, path: &Path) -> bool {
        super::doc::path_key(path) == super::doc::path_key(&self.path)
    }

    /// Speichern: immer die ganze Datei, atomar. Signierte Dokumente nie über das Original.
    pub fn save_to(&mut self, path: &Path, lang: crate::state::Lang) -> Result<(), String> {
        if self.signed > 0 && self.is_own_path(path) && self.dirty() {
            return Err(lang
                .t(
                    "Signiertes PDF: Änderungen werden nur als neue Datei gespeichert (das Original bleibt unverändert).",
                    "Signed PDF: changes are only saved as a new file (the original stays unchanged).",
                )
                .to_string());
        }
        save::write_file(path, &self.bytes).map_err(|e| e.to_string())?;
        self.saved = self.bytes.clone();
        self.path = path.to_path_buf();
        Ok(())
    }

    /// Datei neu von der Platte lesen (Änderungen verwerfen).
    pub fn reload(&mut self) -> Result<(), String> {
        let bytes = std::fs::read(&self.path).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > pdf::MAX_FILE_BYTES {
            return Err(PdfError::TooLarge.to_string());
        }
        let b = Arc::new(bytes);
        self.saved = b.clone();
        self.bytes = b;
        self.history.clear();
        self.rev += 1;
        self.parse();
        if !self.need_password {
            self.reopen();
        }
        Ok(())
    }

    /// Antworten von PDFium abholen. Liefert true, wenn sich etwas geändert hat (neu zeichnen).
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        let mut changed = false;
        while let Ok(r) = self.rx.try_recv() {
            changed = true;
            match r {
                engine::Resp::Opened { rev, result, .. } if rev == self.rev => match result {
                    Ok(n) => {
                        self.engine = EngineState::Ready(n);
                        if self.sizes.len() != n {
                            // Struktur nicht lesbar: Seitengrößen kommen mit den Bildern
                            self.sizes = vec![(595.0, 842.0); n];
                        }
                    }
                    Err(engine::EngineError::Password) => {
                        self.need_password = true;
                        self.pw_wrong = self.password.is_some();
                        self.password = None;
                    }
                    Err(e) => self.engine = EngineState::Failed(e.to_string()),
                },
                engine::Resp::Rendered { rev, page, thumb, width, height, rgba, .. } => {
                    self.pending.remove(&(page, thumb));
                    if rev != self.rev || width == 0 || height == 0 {
                        continue;
                    }
                    if self.doc.is_none()
                        && let Some(s) = self.sizes.get_mut(page)
                    {
                        s.1 = s.0 * height as f32 / width as f32;
                    }
                    let img = egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
                    let tex = ctx.load_texture(format!("pdf-{}-{page}-{thumb}", self.id), img, egui::TextureOptions::LINEAR);
                    self.tex.insert((page, thumb), Tex { tex, width, rev });
                }
                engine::Resp::Text { rev, page, chars, .. } => {
                    self.chars_pending.remove(&page);
                    if rev == self.rev {
                        self.chars.insert(page, chars);
                        if let Some(f) = &mut self.find {
                            f.stale = true;
                        }
                    }
                }
                engine::Resp::Failed { page, .. } => {
                    self.pending.remove(&(page, false));
                    self.pending.remove(&(page, true));
                    self.chars_pending.remove(&page);
                }
                _ => {}
            }
        }
        changed
    }

    /// Bild einer Seite in `width` Pixeln anfordern (falls noch nicht da bzw. unterwegs).
    pub fn want_render(&mut self, page: usize, width: u32, thumb: bool) {
        if !matches!(self.engine, EngineState::Ready(_)) || self.pending.len() >= MAX_PENDING || self.pending.contains(&(page, thumb)) {
            return;
        }
        let width = width.div_ceil(32) * 32;
        if self.tex.get(&(page, thumb)).is_some_and(|t| t.rev == self.rev && t.width == width) {
            return;
        }
        if engine::send(engine::Req::Render { doc: self.id, rev: self.rev, page, width, annots: true, thumb }, &self.tx).is_ok() {
            self.pending.insert((page, thumb));
        }
    }

    /// Zeichen einer Seite anfordern.
    pub fn want_text(&mut self, page: usize) {
        if !matches!(self.engine, EngineState::Ready(_)) || self.chars.contains_key(&page) || self.chars_pending.contains(&page) || self.chars_pending.len() > 64 {
            return;
        }
        if engine::send(engine::Req::Text { doc: self.id, rev: self.rev, page }, &self.tx).is_ok() {
            self.chars_pending.insert(page);
        }
    }

    /// Bilder weit weg vom sichtbaren Bereich freigeben (Speicher).
    pub fn trim_textures(&mut self, visible: Range<usize>) {
        let keep = visible.start.saturating_sub(4)..visible.end + 4;
        self.tex.retain(|(p, thumb), _| *thumb || keep.contains(p));
        if self.tex.len() > 400 {
            self.tex.retain(|(p, _), _| keep.contains(p));
        }
    }

    /// Suche ausführen (über die schon gelesenen Seiten; fehlende werden angefordert).
    pub fn run_find(&mut self) {
        let n = self.page_count();
        let Some(f) = &self.find else { return };
        if !f.stale {
            return;
        }
        let (q, case) = (f.query.clone(), f.case);
        for p in 0..n.min(5000) {
            if !self.chars.contains_key(&p) {
                self.want_text(p);
            }
        }
        let mut hits = Vec::new();
        if !q.trim().is_empty() {
            for p in 0..n {
                if let Some(c) = self.chars.get(&p) {
                    hits.extend(crate::pdf::textsel::search(c, &q, case).into_iter().map(|r| (p, r)));
                }
            }
        }
        let complete = (0..n.min(5000)).all(|p| self.chars.contains_key(&p));
        if let Some(f) = &mut self.find {
            if f.cur >= hits.len() {
                f.cur = 0;
            }
            f.hits = hits;
            f.stale = !complete;
        }
    }

    /// Ausgewählter Text.
    pub fn selected_text(&self) -> Option<String> {
        let (p, a, b) = self.sel?;
        let c = self.chars.get(&p)?;
        let r = a.min(b)..a.max(b).min(c.len());
        (!r.is_empty()).then(|| crate::pdf::textsel::text_of(c, r))
    }

    /// Ansicht merken (Seite, Anteil, Zoom, Seitenleiste).
    pub fn view_state(&self, l: &Layout) -> crate::pdf::viewstate::View {
        let page = page_at(l, self.scroll.y + MARGIN);
        let top = l.tops.get(page).copied().unwrap_or(0.0);
        let h = self.sizes.get(page).map(|s| s.1 * l.scale).unwrap_or(1.0).max(1.0);
        let frac = ((self.scroll.y - top) / h).clamp(0.0, 1.0);
        crate::pdf::viewstate::View { page, frac, zoom: self.zoom, thumbs: self.side == Some(Side::Thumbs), at: 0 }
    }

    /// Zu Seite springen (`top`: y in Seitenkoordinaten, oben).
    pub fn jump(&mut self, page: usize, top: Option<f32>) {
        let l = layout(&self.sizes, self.zoom, self.avail, page);
        let Some(t) = l.tops.get(page) else { return };
        let mut y = *t - MARGIN;
        if let (Some(top), Some(info)) = (top, self.pages.get(page)) {
            let (_, vy) = crate::pdf::geom::to_view(info, info.crop[0], top);
            y += vy * l.scale;
        }
        self.scroll.y = y.max(0.0);
        self.current = page;
        self.view_dirty = true;
    }

    /// Für Agenten (Stufe Lesen): Felder, Anmerkungen, Seiten – ohne Passwort und ohne Unterschriftsbilder.
    pub fn info_json(&self) -> serde_json::Value {
        use serde_json::json;
        let fields: Vec<serde_json::Value> = self
            .fields
            .iter()
            .take(2000)
            .map(|f| {
                json!({
                    "name": f.name, "type": if f.date { "date" } else { f.kind.id() }, "value": f.value,
                    "options": f.options.iter().map(|o| o.0.clone()).collect::<Vec<_>>(),
                    "page": f.widgets.first().and_then(|w| w.page).map(|p| p + 1),
                    "read_only": f.read_only() || f.signed, "required": f.required(), "multiline": f.multiline(),
                    "multi_select": f.multi_select(), "max_len": f.max_len, "tooltip": f.tooltip,
                })
            })
            .collect();
        let annots: Vec<serde_json::Value> = self
            .annots
            .iter()
            .take(2000)
            .map(|a| json!({"page": a.page + 1, "type": a.subtype, "rect": a.rect, "author": a.author, "contents": a.contents.chars().take(2000).collect::<String>()}))
            .collect();
        json!({
            "path": self.path.to_string_lossy(), "pages": self.page_count(),
            "page_sizes": self.sizes.iter().take(500).map(|s| [s.0.round(), s.1.round()]).collect::<Vec<_>>(),
            "fields": fields, "annotations": annots,
            "outline": self.outline.iter().take(500).map(|o| json!({"title": o.title, "depth": o.depth})).collect::<Vec<_>>(),
            "signed": self.signed > 0, "encrypted": self.blocked == Some(Blocked::Encrypted),
            "editable": self.editable(), "dirty": self.dirty(), "password_needed": self.need_password,
        })
    }

    /// Text von Seiten (für Agenten, mit Frist). Seiten ab 1.
    pub fn read_text(&self, from: usize, to: usize) -> Result<Vec<(usize, String)>, String> {
        if self.need_password {
            return Err("password_needed".into());
        }
        let r = engine::read_text_blocking(self.bytes.clone(), self.password.clone(), from.saturating_sub(1)..to, std::time::Duration::from_secs(20)).map_err(|e| e.to_string())?;
        Ok(r.into_iter().map(|(p, t)| (p + 1, t)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_stacks_pages_and_finds_them() {
        let sizes = vec![(600.0, 800.0), (800.0, 600.0), (600.0, 800.0)];
        let l = layout(&sizes, Zoom::FitWidth, egui::vec2(832.0, 500.0), 0);
        assert!((l.scale - 1.0).abs() < 0.001, "breiteste Seite füllt die Breite");
        assert_eq!(l.tops[0], MARGIN);
        assert_eq!(l.tops[1], MARGIN + 800.0 + GAP);
        assert_eq!(page_at(&l, 0.0), 0);
        assert_eq!(page_at(&l, MARGIN + 805.0), 0);
        assert_eq!(page_at(&l, MARGIN + 800.0 + GAP + 1.0), 1);
        assert_eq!(page_at(&l, 1e9), 2);
        let f = layout(&sizes, Zoom::FitPage, egui::vec2(832.0, 432.0), 0);
        assert!((f.scale - 0.5).abs() < 0.001, "Höhe begrenzt");
        let z = layout(&sizes, Zoom::Factor(1.5), egui::vec2(100.0, 100.0), 0);
        assert!((z.scale - 2.0).abs() < 0.001, "150 % = 2 Punkte je PDF-Punkt");
        assert!(layout(&[], Zoom::FitWidth, egui::vec2(100.0, 100.0), 0).tops.is_empty());
    }

    #[test]
    fn zoom_steps() {
        assert_eq!(zoom_step(1.0, true), 1.25);
        assert_eq!(zoom_step(1.0, false), 0.75);
        assert_eq!(zoom_step(8.0, true), 8.0);
        assert_eq!(zoom_step(0.1, false), 0.1);
        assert_eq!(zoom_step(1.1, true), 1.25);
    }

    #[test]
    fn edits_are_undoable_and_mark_dirty() {
        let mut b = crate::pdf::testpdf::doc(2);
        b.text_field(0, "name", [100.0, 700.0, 300.0, 720.0], 0);
        let mut t = PdfTab::from_bytes(PathBuf::from("x.pdf"), b.bytes(), None);
        assert!(!t.dirty() && t.editable() && t.page_count() == 2);
        t.apply("fill", |d| forms::fill(d, "name", forms::FillValue::Text("Ann".into()))).unwrap();
        assert!(t.dirty());
        assert_eq!(t.fields[0].value, vec!["Ann".to_string()]);
        assert!(t.apply("bad", |d| forms::fill(d, "nope", forms::FillValue::Text("x".into()))).is_err());
        assert_eq!(t.fields[0].value, vec!["Ann".to_string()], "Fehler lässt den Stand");
        t.undo(crate::state::Lang::En);
        assert!(!t.dirty(), "zurück auf dem gespeicherten Stand");
        assert!(t.fields[0].value.is_empty());
        t.redo(crate::state::Lang::En);
        assert_eq!(t.fields[0].value, vec!["Ann".to_string()]);
        let info = t.info_json();
        assert_eq!(info["fields"][0]["name"], "name");
        assert_eq!(info["pages"], 2);
    }

    #[test]
    fn signed_pdf_saves_only_as_new_file() {
        let mut b = crate::pdf::testpdf::doc(1);
        let bytes = b.bytes();
        let mut d = model::load(&bytes, None).unwrap();
        let id = forms::add_field(&mut d, &forms::NewField { name: "S".into(), kind: forms::NewKind::Signature, page: 0, rect: [10.0, 10.0, 100.0, 40.0], tooltip: None, required: false }).unwrap();
        let v = d.add_object(lopdf::Dictionary::new());
        d.get_dictionary_mut(id).unwrap().set("V", lopdf::Object::Reference(v));
        let signed = save::finalize(&mut d).unwrap();
        let dir = std::env::temp_dir().join(format!("pd-pdf-signed-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let orig = dir.join("signed.pdf");
        std::fs::write(&orig, &signed).unwrap();
        let mut t = PdfTab::open(&orig, None).unwrap();
        assert_eq!(t.signed, 1);
        t.apply("note", |d| annots::add(d, &annots::NewAnnot { page: 0, rect: [10.0, 100.0, 40.0, 130.0], kind: annots::AnnotKind::Note, color: [1.0, 1.0, 0.0], author: String::new(), contents: "x".into(), width: 1.0 })).unwrap();
        assert!(t.save_to(&orig, crate::state::Lang::En).is_err(), "Original bleibt");
        assert_eq!(std::fs::read(&orig).unwrap(), signed);
        let copy = dir.join("copy.pdf");
        t.save_to(&copy, crate::state::Lang::En).unwrap();
        assert!(!t.dirty() && t.path == copy);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
