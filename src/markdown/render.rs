//! Darstellung eines [`Doc`] in egui (nur Anzeige, nichts ist editierbar).
//!
//! Absätze und Überschriften werden als ein umbrochenes `Galley` gezeichnet; Klicks auf Links und
//! Ticket-Verweise werden über die Glyphenpositionen ermittelt und als [`RenderOutput`] gemeldet.
//! Fett wird (die Oberflächenschrift hat keinen Fettschnitt) durch ein zweites, um 0,6 px versetztes
//! Galley nur der fetten Läufe nachgebildet.

use super::parse::{Align as TAlign, AlertKind, Block, Doc, Footnote, Inline, ListItem, inline_text, is_safe_url, slug, unique_slugs};
use crate::style::{RADIUS, dim};
use eframe::egui::{
    self, Color32, FontFamily, FontId, Galley, Margin, Pos2, Rect, Sense, Stroke, StrokeKind, TextStyle, Ui, UiBuilder, Vec2,
    text::{LayoutJob, TextFormat},
};
use std::ops::Range;
use std::sync::Arc;

/// Einstellungen der Darstellung.
#[derive(Clone, Debug, Default)]
pub struct RenderOpts {
    /// Zeilenenden im Quelltext als Zeilenumbruch zeichnen (statt als Leerzeichen, wie bei CommonMark).
    pub soft_breaks_as_newlines: bool,
    /// Codeblöcke bekommen oben rechts einen Knopf „Kopieren“ (legt den Code in die Zwischenablage).
    /// `Some(text)` mit dem (übersetzten) Knopftext; `None` = kein Knopf (Standard).
    pub copy_button: Option<&'static str>,
    /// Lokale Links (relative Pfade, `#anker`) klickbar machen (Markdown-Ansicht im Editor, #526); gemeldet in
    /// [`RenderOutput::clicked_link`]. Standard aus (Chat, Tickets).
    pub local_links: bool,
    /// Text mit der Maus markierbar machen (#539): `Some(text)` mit dem (übersetzten) Eintrag „Kopieren“ des
    /// Rechtsklick-Menüs; Strg+C kopiert die Markierung (auch über mehrere Absätze). `None` = nicht markierbar (Standard).
    pub selectable: Option<&'static str>,
    /// Zusätzlicher Menüeintrag „Nachricht kopieren“ (nur mit [`RenderOpts::selectable`]); die Wahl meldet
    /// [`RenderOutput::copy_message`], den Quelltext kennt der Aufrufer.
    pub copy_message: Option<&'static str>,
}

/// Wie ein Bild für die Ansicht bereitsteht ([`RenderExt::image`]).
pub enum ImageSlot {
    /// Textur und Größe in Punkten.
    Ready(egui::TextureId, Vec2),
    /// Wird noch geladen.
    Loading,
    /// Wird nicht gezeigt – Platzhalter mit diesem Text (z. B. „Bild aus dem Internet“).
    Placeholder(String),
}

/// Gezeichnete Formel bzw. gezeichnetes Diagramm ([`RenderExt::math`], [`RenderExt::mermaid`]).
#[derive(Clone, Debug, PartialEq)]
pub enum PicSlot {
    /// Textur, Größe in Punkten und Abstand der Grundlinie vom unteren Rand (Formeln im Fließtext; sonst 0).
    Ready { tex: egui::TextureId, size: Vec2, depth: f32 },
    /// Wird noch gezeichnet.
    Loading,
    /// Fehler – der Quelltext wird mit dieser Meldung gezeigt.
    Failed(String),
}

/// Erweiterungen der Darstellung (#526, Markdown-Ansicht im Editor): Bilder, Formeln, Diagramme und gefärbte Codeblöcke.
/// Ohne Erweiterung (Chat, Tickets) bleibt alles wie bisher: Bilder als Text, Formeln und Diagramme als Quelltext.
pub trait RenderExt {
    /// Bild zu `url` (so, wie es im Quelltext steht).
    fn image(&mut self, _ui: &Ui, url: &str) -> ImageSlot {
        ImageSlot::Placeholder(url.to_string())
    }
    /// Formel als Bild (`display` = abgesetzt, sonst im Fließtext); `None` = als Quelltext zeigen.
    fn math(&mut self, _ui: &Ui, _tex: &str, _display: bool, _size: f32, _color: Color32) -> Option<PicSlot> {
        None
    }
    /// Mermaid-Diagramm als Bild; `None` = als Quelltext zeigen.
    fn mermaid(&mut self, _ui: &Ui, _src: &str) -> Option<PicSlot> {
        None
    }
    /// Codeblock selbst zeichnen (z. B. mit den Farben des Editors); `false` = Standard-Darstellung.
    fn code_block(&mut self, _ui: &mut Ui, _info: &str, _code: &str) -> bool {
        false
    }
}

/// Keine Erweiterung.
struct NoExt;
impl RenderExt for NoExt {}

/// Ereignisse eines Zeichendurchlaufs. Öffnen von Adressen macht der Aufrufer (nur `http`, `https`,
/// `mailto` werden überhaupt klickbar; siehe [`is_safe_url`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RenderOutput {
    /// Angeklickter Ticket-Verweis, z. B. `PAN-12`.
    pub clicked_ticket: Option<String>,
    /// Angeklickte Adresse.
    pub clicked_url: Option<String>,
    /// Angeklickter lokaler Link (relativer Pfad oder `#anker`; nur mit [`RenderOpts::local_links`]).
    pub clicked_link: Option<String>,
    /// Oberkante (Bildschirm-y) jedes Blocks der obersten Ebene, in der Reihenfolge von `Doc::blocks` (#526).
    pub block_tops: Vec<f32>,
    /// Anker (Kennung ohne `#`, Bildschirm-y): Überschriften und Fußnoten (#526).
    pub anchors: Vec<(String, f32)>,
    /// Im Menü wurde „Nachricht kopieren“ gewählt ([`RenderOpts::copy_message`], #539).
    pub copy_message: bool,
    /// Einfacher Klick in einen markierbaren Absatz, aber neben den Text (z. B. rechts neben seiner kurzen letzten Zeile;
    /// #539, #187): für den Nutzer leerer Raum – der Chat fokussiert dann die Eingabe.
    pub clicked_beside: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Url(String),
    Ticket(String),
    Local(String),
}

/// Ist `url` ein lokaler Link (relativer oder absoluter Pfad, `#anker`) – keine Adresse mit Schema, kein UNC-/Netzpfad?
pub fn is_local_link(url: &str) -> bool {
    let u = url.trim();
    if u.is_empty() || u.starts_with("//") || u.starts_with("\\\\") {
        return false;
    }
    if u.starts_with('#') {
        return u.len() > 1;
    }
    let b = u.as_bytes();
    // Laufwerksbuchstabe (C:\…, C:/…) ist ein Pfad, kein Schema.
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/') {
        return true;
    }
    // Ein Schema (`x:` vor dem ersten `/`, `?` oder `#`) – nie lokal (javascript:, file:, data:, ms-settings: …).
    let head = u.split(['/', '?', '#']).next().unwrap_or("");
    !head.contains(':')
}

/// Farben und Größen des aktuellen Kontexts (Zitate zeichnen z. B. gedämpft).
#[derive(Clone, Copy)]
struct Look {
    size: f32,
    color: Color32,
    strong: Color32,
    code_bg: Color32,
}

impl Look {
    fn from_ui(ui: &Ui) -> Look {
        let v = ui.visuals();
        let size = ui.style().text_styles.get(&TextStyle::Body).map(|f| f.size).unwrap_or(13.5);
        Look { size, color: v.text_color(), strong: v.strong_text_color(), code_bg: v.text_color().gamma_multiply(0.10) }
    }
}

/// Ein fertig umbrochener Textblock samt klickbaren Bereichen (in Zeichenindizes).
struct Laid {
    galley: Arc<Galley>,
    /// Nur die fetten Läufe sichtbar, zum Nachzeichnen.
    bold: Option<Arc<Galley>>,
    links: Vec<(Range<usize>, Target)>,
    /// Formeln im Fließtext: Zeichenposition des Platzhalters, Textur, Größe, Tiefe unter der Grundlinie.
    pics: Vec<(usize, egui::TextureId, Vec2, f32)>,
}

/// Gezeichnete Formeln im Fließtext (Quelltext → Textur, Größe, Tiefe), vor dem Umbrechen geholt.
type InlinePics = std::collections::HashMap<String, (egui::TextureId, Vec2, f32)>;

struct Run {
    text: String,
    fmt: TextFormat,
    bold: bool,
}

#[derive(Clone, Copy)]
struct St {
    bold: bool,
    italic: bool,
    link: bool,
    strike: bool,
}

impl St {
    const PLAIN: St = St { bold: false, italic: false, link: false, strike: false };
}

struct Builder<'a> {
    look: &'a Look,
    size: f32,
    opts: &'a RenderOpts,
    runs: Vec<Run>,
    links: Vec<(Range<usize>, Target)>,
    /// Zeichenposition im zusammengesetzten Text.
    pos: usize,
    inline_pics: &'a InlinePics,
    pics: Vec<(usize, egui::TextureId, Vec2, f32)>,
    /// Breite eines `x` in der Textgröße (für den Platzhalter einer Formel).
    x_width: f32,
}

impl Builder<'_> {
    fn push(&mut self, text: &str, fmt: TextFormat, bold: bool) {
        if text.is_empty() {
            return;
        }
        self.pos += text.chars().count();
        self.runs.push(Run { text: text.to_string(), fmt, bold });
    }

    fn plain(&self, st: St) -> TextFormat {
        TextFormat {
            font_id: FontId::new(self.size, FontFamily::Proportional),
            color: if st.link {
                crate::style::brand()
            } else if st.bold {
                self.look.strong
            } else {
                self.look.color
            },
            italics: st.italic,
            underline: if st.link { Stroke::new(1.0_f32, crate::style::brand()) } else { Stroke::NONE },
            strikethrough: if st.strike { Stroke::new(1.0_f32, self.look.color) } else { Stroke::NONE },
            ..Default::default()
        }
    }

    fn walk(&mut self, inl: &[Inline], st: St) {
        for i in inl {
            match i {
                Inline::Text(t) => {
                    let f = self.plain(st);
                    self.push(t, f, st.bold);
                }
                Inline::Code(c) => {
                    let mut f = self.plain(St { bold: false, ..st });
                    f.font_id = FontId::new(self.size * 0.93, FontFamily::Monospace);
                    if !st.link {
                        f.color = self.look.color;
                    }
                    f.background = self.look.code_bg;
                    self.push(c, f.clone(), false);
                    // Farb-Chip wie bei GitHub (`#0969da`, `rgb(…)`, `hsl(…)`): ein Kästchen in der Farbe hinter dem Code.
                    if let Some([r, g, b]) = super::gfm::color_chip(c) {
                        f.color = Color32::TRANSPARENT;
                        self.push("\u{a0}", f.clone(), false);
                        f.background = Color32::from_rgb(r, g, b);
                        self.push("\u{a0}\u{a0}", f, false);
                    }
                }
                Inline::SoftBreak => {
                    let f = self.plain(St::PLAIN);
                    self.push(if self.opts.soft_breaks_as_newlines { "\n" } else { " " }, f, false);
                }
                Inline::HardBreak => {
                    let f = self.plain(St::PLAIN);
                    self.push("\n", f, false);
                }
                Inline::Strike(c) => self.walk(c, St { strike: true, ..st }),
                Inline::Math(tex) if self.inline_pics.contains_key(tex) => {
                    // Gezeichnete Formel: Platzhalter „xx“ (unsichtbar) mit der Breite der Formel und genug Zeilenhöhe;
                    // das Bild malt `paint_laid` an die Stelle des Platzhalters.
                    let (tid, size, depth) = self.inline_pics[tex];
                    let mut f = self.plain(St::PLAIN);
                    f.color = Color32::TRANSPARENT;
                    f.underline = Stroke::NONE;
                    f.strikethrough = Stroke::NONE;
                    f.extra_letter_spacing = (size.x - 2.0 * self.x_width).max(0.0);
                    let above = (size.y - depth).max(0.0);
                    f.line_height = Some((above + self.size * 0.3 + (depth - self.size * 0.2).max(0.0)).max(self.size * 1.3));
                    self.pics.push((self.pos, tid, size, depth));
                    self.push("xx", f, false);
                }
                Inline::Math(tex) => {
                    // Formeln im Text ohne Bild: als Quelltext (kursiv, Code-Hintergrund).
                    let mut f = self.plain(St { italic: true, bold: false, ..st });
                    f.font_id = FontId::new(self.size * 0.93, FontFamily::Monospace);
                    f.background = self.look.code_bg;
                    self.push(tex, f, false);
                }
                Inline::Html(h) => {
                    let mut f = self.plain(St::PLAIN);
                    f.font_id = FontId::new(self.size * 0.9, FontFamily::Monospace);
                    f.color = self.look.color.gamma_multiply(0.6);
                    self.push(h, f, false);
                }
                Inline::Image { alt, url } => {
                    // Bilder mitten im Text: als Verweis „[Bild: alt]“ (Bilder allein im Absatz zeichnet `image_row`).
                    let label = format!("[{}: {}]", crate::state::t("Bild", "Image"), if alt.is_empty() { url.as_str() } else { alt.as_str() });
                    let local = self.opts.local_links && is_local_link(url);
                    let safe = is_safe_url(url);
                    let start = self.pos;
                    let f = self.plain(St { link: safe || local, ..st });
                    self.push(&label, f, st.bold);
                    if safe {
                        self.links.push((start..self.pos, Target::Url(url.clone())));
                    } else if local {
                        self.links.push((start..self.pos, Target::Local(url.clone())));
                    }
                }
                Inline::FootnoteRef { label, n } => {
                    let mut f = self.plain(St { link: true, ..St::PLAIN });
                    f.font_id = FontId::new(self.size * 0.75, FontFamily::Proportional);
                    f.valign = egui::Align::TOP;
                    let start = self.pos;
                    self.push(&format!("[{n}]"), f, false);
                    if self.opts.local_links {
                        self.links.push((start..self.pos, Target::Local(format!("#fn-{}", slug(label)))));
                    }
                }
                Inline::TicketRef(id) => {
                    let mut f = self.plain(St { link: false, ..st });
                    f.color = crate::style::brand();
                    f.background = crate::style::brand().gamma_multiply(0.16);
                    let start = self.pos;
                    self.push(id, f, st.bold);
                    let end = self.pos;
                    self.links.push((start..end, Target::Ticket(id.clone())));
                }
                Inline::Bold(c) => self.walk(c, St { bold: true, ..st }),
                Inline::Italic(c) => self.walk(c, St { italic: true, ..st }),
                Inline::Link { text, url } => {
                    let safe = is_safe_url(url);
                    let local = !safe && self.opts.local_links && is_local_link(url);
                    let start = self.pos;
                    self.walk(text, St { link: safe || local, ..st });
                    let end = self.pos;
                    if safe && end > start {
                        self.links.push((start..end, Target::Url(url.clone())));
                    } else if local && end > start {
                        self.links.push((start..end, Target::Local(url.clone())));
                    }
                }
            }
        }
    }
}

/// Umbricht Inline-Elemente auf `wrap` Breite (unendlich = nicht umbrechen).
#[allow(clippy::too_many_arguments)]
fn layout(ui: &Ui, look: &Look, opts: &RenderOpts, inl: &[Inline], size: f32, bold_all: bool, wrap: f32, break_anywhere: bool, pics: &InlinePics) -> Laid {
    let x_width = if pics.is_empty() { 0.0 } else { ui.fonts_mut(|f| f.glyph_width(&FontId::new(size, FontFamily::Proportional), 'x')) };
    let mut b = Builder { look, size, opts, runs: Vec::new(), links: Vec::new(), pos: 0, inline_pics: pics, pics: Vec::new(), x_width };
    b.walk(inl, St { bold: bold_all, ..St::PLAIN });
    if b.runs.is_empty() {
        // leere Zeile soll trotzdem Höhe haben
        let f = b.plain(St::PLAIN);
        b.runs.push(Run { text: " ".into(), fmt: f, bold: false });
    }
    let mut job = LayoutJob::default();
    job.wrap.max_width = if wrap.is_finite() { wrap.max(8.0) } else { f32::INFINITY };
    job.wrap.break_anywhere = break_anywhere;
    for r in &b.runs {
        job.append(&r.text, 0.0, r.fmt.clone());
    }
    let bold = if b.runs.iter().any(|r| r.bold) {
        let mut j = LayoutJob::default();
        j.wrap = job.wrap.clone();
        for r in &b.runs {
            let mut f = r.fmt.clone();
            f.background = Color32::TRANSPARENT;
            f.underline = Stroke::NONE;
            if !r.bold {
                f.color = Color32::TRANSPARENT;
            }
            j.append(&r.text, 0.0, f);
        }
        Some(ui.painter().layout_job(j))
    } else {
        None
    };
    Laid { galley: ui.painter().layout_job(job), bold, links: b.links, pics: b.pics }
}

/// Formeln im Fließtext über die Erweiterung zeichnen lassen (nur fertige; laufende zeigen solange den Quelltext).
fn inline_pics(ui: &Ui, cx: &mut Cx, inl: &[Inline], size: f32) -> InlinePics {
    fn walk(ui: &Ui, cx: &mut Cx, inl: &[Inline], size: f32, out: &mut InlinePics) {
        for i in inl {
            match i {
                Inline::Math(tex) if !out.contains_key(tex) => {
                    if let Some(PicSlot::Ready { tex: tid, size: s, depth }) = cx.ext.math(ui, tex, false, size, cx.look.color) {
                        out.insert(tex.clone(), (tid, s, depth));
                    }
                }
                Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => walk(ui, cx, c, size, out),
                Inline::Link { text, .. } => walk(ui, cx, text, size, out),
                _ => {}
            }
        }
    }
    let mut out = InlinePics::new();
    walk(ui, cx, inl, size, &mut out);
    out
}

/// Glyph an Zeichenposition `ci`: Lage relativ zum Galley und Grundlinie der Zeile.
fn glyph_place(g: &Galley, ci: usize) -> Option<(f32, f32)> {
    let mut idx = 0usize;
    for pr in &g.rows {
        let n = pr.row.glyphs.len();
        if ci < idx + n {
            let gl = &pr.row.glyphs[ci - idx];
            let baseline = pr.pos.y + pr.row.size.y - (gl.font_height - gl.font_ascent);
            return Some((pr.pos.x + gl.pos.x, baseline));
        }
        idx += n + usize::from(pr.row.ends_with_newline);
    }
    None
}

/// Zeichnet `galley` bei `pos`; mit `sel` ist der Text markierbar (egui-Markierung über mehrere Blöcke, #539).
/// Das Rechtsklick-Menü bleibt dem Aufrufer überlassen ([`copy_menu`]). `true` = einfacher Klick in die Fläche von `sel`,
/// aber neben den Text (keine Zeile unter dem Zeiger).
pub(crate) fn paint_text(ui: &Ui, sel: Option<&egui::Response>, pos: Pos2, galley: Arc<Galley>, color: Color32) -> bool {
    let Some(resp) = sel else {
        ui.painter().galley(pos, galley, color);
        return false;
    };
    // egui setzt die Markierung bei jedem Druck auf den Text zurück – auch bei der rechten Taste (`any_pressed`) – und
    // löscht sie, wenn nichts „überfahren“ ist (Klick ins Menü). Beides würde „Kopieren“ im Menü sinnlos machen.
    // Darum sieht egui in jedem Durchgang mit rechter Taste (Druck, Loslassen, gehalten – bei echter Maus oft alles in
    // einem Durchgang) oder offenem Menü den Text nur als überfahren: keine Klick-/Zieh-Flags und kein Zieh-Sinn
    // (ohne ihn setzt egui bei einem Druck nichts zurück); „überfahren“ bleibt, damit nicht abgewählt wird.
    let secondary = ui.input(|i| {
        use egui::PointerButton::Secondary;
        i.pointer.button_down(Secondary) || i.pointer.button_pressed(Secondary) || i.pointer.button_released(Secondary) || i.pointer.button_clicked(Secondary)
    });
    let mut r = resp.clone();
    if secondary || resp.context_menu_opened() {
        let hover = if resp.context_menu_opened() { egui::response::Flags::HOVERED } else { r.flags & egui::response::Flags::HOVERED };
        r.flags = (r.flags & egui::response::Flags::ENABLED) | hover;
        r.sense = Sense::hover();
    }
    // Ein einfacher Klick (ohne Ziehen, kein Doppel-/Dreifachklick, ohne Umschalt) lässt bei egui eine leere Markierung
    // (nur die Schreibmarke) zurück: „Kopieren“ im Menü wäre aktiv und kopierte wie Strg+C den ganzen Absatz. Darum
    // danach keine Markierung (#539) – ebenso nach Umschalt+Klick ohne vorherige Markierung (nichts zu erweitern).
    let single = r.clicked() && !r.double_clicked() && !r.triple_clicked();
    let shift = ui.input(|i| i.modifiers.shift);
    let plain_click = single && !shift;
    // Umschalt+Druck ohne Markierung: egui legt beim Druck eine leere an – merken, beim Loslassen ist sie schon da.
    let fresh_id = egui::Id::new("md_shift_press_without_selection");
    if shift && r.hovered() && ui.input(|i| i.pointer.primary_pressed()) {
        let had = ui.ctx().plugin::<egui::text_selection::LabelSelectionState>().lock().has_selection();
        ui.data_mut(|d| d.insert_temp(fresh_id, !had));
    }
    let shift_fresh = single && shift && ui.data(|d| d.get_temp::<bool>(fresh_id)).unwrap_or(false);
    let beside = plain_click && r.interact_pointer_pos().is_some_and(|p| !galley.rows.iter().any(|row| row.rect().expand(2.0).contains((p - pos).to_pos2())));
    egui::text_selection::LabelSelectionState::label_text_selection(ui, &r, pos, galley, color, Stroke::NONE);
    if plain_click || shift_fresh {
        ui.ctx().plugin::<egui::text_selection::LabelSelectionState>().lock().clear_selection();
    }
    beside
}

/// Rechtsklick-Menü eines markierbaren Textes: „Kopieren“ (die Markierung; nur aktiv, wenn es eine gibt) und
/// optional „Nachricht kopieren“. `true` = „Nachricht kopieren“ gewählt.
pub(crate) fn copy_menu(resp: &egui::Response, copy: &str, message: Option<&str>) -> bool {
    let mut chosen = false;
    resp.context_menu(|ui| {
        let has = ui.ctx().plugin::<egui::text_selection::LabelSelectionState>().lock().has_selection();
        if ui.add_enabled(has, egui::Button::new(copy)).clicked() {
            // Das Kopieren selbst macht egui im nächsten Durchgang (Ereignis „Copy“, wie bei Strg+C).
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestCopy);
            ui.close();
        }
        if let Some(m) = message
            && ui.button(m).clicked()
        {
            chosen = true;
            ui.close();
        }
    });
    chosen
}

/// `true` = einfacher Klick neben den Text ([`paint_text`]).
fn paint_laid(ui: &Ui, pos: Pos2, l: &Laid, color: Color32, sel: Option<&egui::Response>) -> bool {
    let beside = paint_text(ui, sel, pos, l.galley.clone(), color);
    if let Some(b) = &l.bold {
        ui.painter().galley(pos + Vec2::new(0.6, 0.0), b.clone(), color);
    }
    for (ci, tid, size, depth) in &l.pics {
        if let Some((x, baseline)) = glyph_place(&l.galley, *ci) {
            let r = Rect::from_min_size(pos + Vec2::new(x, baseline - (size.y - depth)), *size);
            ui.painter().image(*tid, r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
    }
    beside
}

/// Welches Ziel liegt unter `local` (Position relativ zum Galley)?
fn target_at(l: &Laid, local: Vec2) -> Option<&Target> {
    if l.links.is_empty() {
        return None;
    }
    let mut idx = 0usize;
    for pr in &l.galley.rows {
        let r = pr.rect();
        if local.y >= r.min.y && local.y < r.max.y {
            for (k, g) in pr.row.glyphs.iter().enumerate() {
                let x0 = pr.pos.x + g.pos.x;
                if local.x >= x0 && local.x < x0 + g.advance_width {
                    let ci = idx + k;
                    return l.links.iter().find(|(range, _)| range.contains(&ci)).map(|(_, t)| t);
                }
            }
            return None;
        }
        idx += pr.row.glyphs.len() + usize::from(pr.row.ends_with_newline);
    }
    None
}

struct Cx<'a> {
    opts: &'a RenderOpts,
    out: &'a mut RenderOutput,
    ext: &'a mut dyn RenderExt,
    look: Look,
    /// Innerhalb von Listeneinträgen: Blöcke rücken enger zusammen.
    tight: bool,
    /// Verschachtelung (0 = oberste Ebene: dort werden die Oberkanten gemerkt).
    depth: usize,
    /// Anker der Überschriften der obersten Ebene (in Reihenfolge), und welche als Nächste kommt.
    slugs: Vec<String>,
    next_slug: usize,
}

/// Rechtsklick-Menü an einen markierbaren Text hängen (nur mit [`RenderOpts::selectable`]).
fn attach_menu(cx: &mut Cx, resp: &egui::Response) {
    if let Some(copy) = cx.opts.selectable
        && copy_menu(resp, copy, cx.opts.copy_message)
    {
        cx.out.copy_message = true;
    }
}

/// Zeigerform, Tooltip und Klickmeldung für ein getroffenes Ziel.
fn handle_target(ui: &Ui, resp: &egui::Response, t: Option<&Target>, cx: &mut Cx) {
    let Some(t) = t else { return };
    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    if let Target::Url(u) = t {
        let _ = resp.clone().on_hover_text(u.as_str());
    }
    if let Target::Local(u) = t {
        let _ = resp.clone().on_hover_text(u.as_str());
    }
    if resp.clicked() {
        match t {
            Target::Url(u) => cx.out.clicked_url = Some(u.clone()),
            Target::Ticket(id) => cx.out.clicked_ticket = Some(id.clone()),
            Target::Local(u) => cx.out.clicked_link = Some(u.clone()),
        }
    }
}

/// Zeichnet ein Dokument. Gibt Klicks auf Verweise zurück.
pub fn render(ui: &mut Ui, doc: &Doc, opts: &RenderOpts) -> RenderOutput {
    render_ext(ui, doc, opts, &mut NoExt)
}

/// Wie [`render`], mit Erweiterungen für Bilder, Formeln, Diagramme und Codeblöcke (#526).
pub fn render_ext(ui: &mut Ui, doc: &Doc, opts: &RenderOpts, ext: &mut dyn RenderExt) -> RenderOutput {
    let mut out = RenderOutput::default();
    let look = Look::from_ui(ui);
    let titles: Vec<String> = doc.blocks.iter().filter_map(|b| if let Block::Heading { inlines, .. } = b { Some(inline_text(inlines)) } else { None }).collect();
    let slugs = unique_slugs(titles.iter().map(String::as_str));
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut cx = Cx { opts, out: &mut out, ext, look, tight: false, depth: 0, slugs, next_slug: 0 };
        blocks(ui, &mut cx, &doc.blocks);
    });
    out
}

const BLOCK_GAP: f32 = 7.0;

fn blocks(ui: &mut Ui, cx: &mut Cx, list: &[Block]) {
    let top = cx.depth == 0;
    cx.depth += 1;
    for (i, b) in list.iter().enumerate() {
        if i > 0 {
            ui.add_space(if cx.tight {
                2.0
            } else if matches!(b, Block::Heading { .. }) {
                BLOCK_GAP + 4.0
            } else {
                BLOCK_GAP
            });
        }
        if top {
            cx.out.block_tops.push(ui.cursor().top());
            if matches!(b, Block::Heading { .. })
                && let Some(s) = cx.slugs.get(cx.next_slug).cloned()
            {
                cx.next_slug += 1;
                cx.out.anchors.push((s, ui.cursor().top()));
            }
        }
        block(ui, cx, b);
    }
    cx.depth -= 1;
}

fn inline_block(ui: &mut Ui, cx: &mut Cx, inl: &[Inline], size: f32, bold_all: bool) {
    let pics = inline_pics(ui, cx, inl, size);
    let laid = layout(ui, &cx.look, cx.opts, inl, size, bold_all, ui.available_width(), false, &pics);
    let selectable = cx.opts.selectable.is_some();
    let sense = if selectable { Sense::click_and_drag() } else if laid.links.is_empty() { Sense::hover() } else { Sense::click() };
    let (rect, resp) = ui.allocate_exact_size(laid.galley.size(), sense);
    let resp = crate::afford::Clickable::no_pointer(resp); // Hand nur über dem Verweis selbst (handle_target)
    if ui.is_rect_visible(rect) && paint_laid(ui, rect.min, &laid, cx.look.color, selectable.then_some(&resp)) {
        cx.out.clicked_beside = true;
    }
    attach_menu(cx, &resp);
    if let Some(p) = resp.hover_pos().or_else(|| resp.interact_pointer_pos()) {
        handle_target(ui, &resp, target_at(&laid, p - rect.min), cx);
    }
}

/// Besteht der Absatz nur aus Bildern (und Leerraum)? Dann zeichnet ihn [`image_row`].
fn only_images(inl: &[Inline]) -> bool {
    inl.iter().any(|i| matches!(i, Inline::Image { .. }))
        && inl.iter().all(|i| match i {
            Inline::Image { .. } | Inline::SoftBreak | Inline::HardBreak => true,
            Inline::Text(t) => t.trim().is_empty(),
            _ => false,
        })
}

/// Bilder eines Absatzes nebeneinander (umbrechend), höchstens so breit wie der Platz.
fn image_row(ui: &mut Ui, cx: &mut Cx, inl: &[Inline]) {
    ui.horizontal_wrapped(|ui| {
        for i in inl {
            let Inline::Image { alt, url } = i else { continue };
            match cx.ext.image(ui, url) {
                ImageSlot::Ready(tex, size) => {
                    let max_w = ui.available_width().max(16.0);
                    let s = if size.x > max_w { size * (max_w / size.x) } else { size };
                    let resp = ui.add(egui::Image::new((tex, s)).sense(Sense::hover()));
                    if !alt.is_empty() {
                        resp.on_hover_text(alt.as_str());
                    }
                }
                ImageSlot::Loading => {
                    ui.add(egui::Spinner::new().size(cx.look.size));
                }
                ImageSlot::Placeholder(why) => {
                    let text = if alt.is_empty() { why.clone() } else { format!("{alt} – {why}") };
                    egui::Frame::new().stroke(Stroke::new(1.0_f32, cx.look.color.gamma_multiply(0.3))).corner_radius(RADIUS).inner_margin(Margin::same(6)).show(ui, |ui| {
                        ui.label(egui::RichText::new(format!("🖼 {text}")).size(cx.look.size * 0.9).color(dim(ui)));
                    });
                }
            }
        }
    });
}

/// Bild einer Formel oder eines Diagramms (zentriert), sonst der Quelltext als Codeblock mit Fehlertext.
fn picture_block(ui: &mut Ui, cx: &mut Cx, r: Option<PicSlot>, label: &str, src: &str) {
    match r {
        Some(PicSlot::Ready { tex, size, .. }) => {
            let max_w = ui.available_width().max(16.0);
            let s = if size.x > max_w { size * (max_w / size.x) } else { size };
            ui.vertical_centered(|ui| {
                let resp = ui.add(egui::Image::new((tex, s)).sense(Sense::click()));
                // Quelltext im Kontextmenü kopieren
                resp.context_menu(|ui| {
                    if ui.button(crate::state::t("Quelltext kopieren", "Copy source")).clicked() {
                        ui.ctx().copy_text(src.to_string());
                        ui.close();
                    }
                });
            });
        }
        Some(PicSlot::Loading) => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(cx.look.size));
                ui.label(egui::RichText::new(crate::state::t("Wird gezeichnet …", "Drawing …")).size(cx.look.size * 0.85).color(dim(ui)));
            });
        }
        Some(PicSlot::Failed(e)) => {
            ui.label(egui::RichText::new(e).size(cx.look.size * 0.85).color(crate::style::ui().warning));
            code_block(ui, cx, label, src);
        }
        None => code_block(ui, cx, label, src),
    }
}

/// Farbe einer Hinweisbox (wie bei GitHub).
fn alert_color(kind: AlertKind) -> Color32 {
    match kind {
        AlertKind::Note => Color32::from_rgb(0x2f, 0x81, 0xf7),
        AlertKind::Tip => Color32::from_rgb(0x3f, 0xb9, 0x50),
        AlertKind::Important => Color32::from_rgb(0xa3, 0x71, 0xf7),
        AlertKind::Warning => Color32::from_rgb(0xd2, 0x99, 0x22),
        AlertKind::Caution => Color32::from_rgb(0xf8, 0x51, 0x49),
    }
}

fn alert(ui: &mut Ui, cx: &mut Cx, kind: AlertKind, inner: &[Block]) {
    let col = alert_color(kind);
    let r = egui::Frame::new().inner_margin(Margin { left: 13, right: 0, top: 1, bottom: 1 }).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        let icon = match kind {
            AlertKind::Note => "ℹ",
            AlertKind::Tip => "💡",
            AlertKind::Important => "❗",
            AlertKind::Warning => "⚠",
            AlertKind::Caution => "⛔",
        };
        ui.label(egui::RichText::new(format!("{icon} {}", kind.title(crate::state::lang()))).size(cx.look.size).color(col).strong());
        ui.add_space(3.0);
        blocks(ui, cx, inner);
    });
    let rect = r.response.rect;
    let bar = Rect::from_min_max(Pos2::new(rect.min.x + 2.0, rect.min.y), Pos2::new(rect.min.x + 5.0, rect.max.y));
    ui.painter().rect_filled(bar, 1.5, col);
}

fn footnotes(ui: &mut Ui, cx: &mut Cx, notes: &[Footnote]) {
    let r = ui.available_rect_before_wrap();
    ui.painter().hline(r.x_range(), r.min.y, Stroke::new(1.0_f32, cx.look.color.gamma_multiply(0.22)));
    ui.add_space(6.0);
    let saved = cx.look;
    cx.look.size = saved.size * 0.9;
    for (k, n) in notes.iter().enumerate() {
        cx.out.anchors.push((format!("fn-{}", slug(&n.label)), ui.cursor().top()));
        let area = ui.available_rect_before_wrap();
        let num_w = 26.0;
        let content = Rect::from_min_max(Pos2::new(area.min.x + num_w, area.min.y), area.max);
        ui.scope_builder(UiBuilder::new().max_rect(content), |ui| {
            let was_tight = std::mem::replace(&mut cx.tight, true);
            blocks(ui, cx, &n.blocks);
            cx.tight = was_tight;
        });
        let g = ui.painter().layout_no_wrap(format!("{}.", k + 1), FontId::proportional(cx.look.size), cx.look.color.gamma_multiply(0.8));
        ui.painter().galley(Pos2::new(area.min.x + num_w - 6.0 - g.size().x, area.min.y), g, cx.look.color);
        ui.add_space(3.0);
    }
    cx.look = saved;
}

fn block(ui: &mut Ui, cx: &mut Cx, b: &Block) {
    match b {
        Block::Paragraph(inl) if only_images(inl) => image_row(ui, cx, inl),
        Block::Paragraph(inl) => inline_block(ui, cx, inl, cx.look.size, false),
        Block::Heading { level, inlines } => {
            let f = [1.55, 1.3, 1.15, 1.05, 1.0, 1.0][(*level as usize).clamp(1, 6) - 1];
            inline_block(ui, cx, inlines, cx.look.size * f, true);
            if *level <= 2 {
                ui.add_space(3.0);
                let r = ui.available_rect_before_wrap();
                ui.painter().hline(r.x_range(), r.min.y, Stroke::new(1.0_f32, cx.look.color.gamma_multiply(0.22)));
                ui.add_space(1.0);
            }
        }
        Block::Rule => {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 11.0), Sense::hover());
            ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0_f32, cx.look.color.gamma_multiply(0.3)));
        }
        Block::CodeBlock { lang, code } => {
            if !cx.ext.code_block(ui, lang, code) {
                code_block(ui, cx, lang, code);
            }
        }
        Block::Quote(inner) => quote(ui, cx, inner),
        Block::List { ordered, start, items } => list(ui, cx, *ordered, *start, items),
        Block::Table { align, header, rows } => table(ui, cx, align, header, rows),
        Block::Alert { kind, blocks } => alert(ui, cx, *kind, blocks),
        Block::Math(tex) => {
            let r = cx.ext.math(ui, tex, true, cx.look.size, cx.look.color);
            picture_block(ui, cx, r, "math", tex);
        }
        Block::Mermaid(src) => {
            let r = cx.ext.mermaid(ui, src);
            picture_block(ui, cx, r, "mermaid", src);
        }
        Block::Html(h) => code_block(ui, cx, "html", h),
        Block::Footnotes(notes) => footnotes(ui, cx, notes),
    }
}

fn code_block(ui: &mut Ui, cx: &mut Cx, lang: &str, code: &str) {
    egui::Frame::new().fill(cx.look.code_bg).corner_radius(RADIUS).inner_margin(Margin::same(8)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        if let Some(label) = cx.opts.copy_button {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(lang).size(cx.look.size * 0.8).color(dim(ui)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(label).clicked() {
                        ui.ctx().copy_text(code.to_string());
                    }
                });
            });
            ui.add_space(2.0);
        } else if !lang.is_empty() {
            ui.label(egui::RichText::new(lang).size(cx.look.size * 0.8).color(dim(ui)));
            ui.add_space(2.0);
        }
        if cx.opts.selectable.is_some() {
            let g = ui.painter().layout(code.to_string(), FontId::new(cx.look.size * 0.93, FontFamily::Monospace), cx.look.color, ui.available_width());
            let (rect, resp) = ui.allocate_exact_size(g.size(), Sense::click_and_drag());
            let resp = crate::afford::Clickable::no_pointer(resp);
            if ui.is_rect_visible(rect) {
                paint_text(ui, Some(&resp), rect.min, g, cx.look.color);
            }
            attach_menu(cx, &resp);
            return;
        }
        let text = egui::RichText::new(code).font(FontId::new(cx.look.size * 0.93, FontFamily::Monospace)).color(cx.look.color);
        ui.add(egui::Label::new(text).wrap_mode(egui::TextWrapMode::Wrap));
    });
}

fn quote(ui: &mut Ui, cx: &mut Cx, inner: &[Block]) {
    let saved = cx.look;
    cx.look.color = saved.color.gamma_multiply(0.82);
    cx.look.strong = saved.strong.gamma_multiply(0.88);
    let r = egui::Frame::new().inner_margin(Margin { left: 13, right: 0, top: 1, bottom: 1 }).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        blocks(ui, cx, inner);
    });
    cx.look = saved;
    let rect = r.response.rect;
    let bar = Rect::from_min_max(Pos2::new(rect.min.x + 2.0, rect.min.y), Pos2::new(rect.min.x + 5.0, rect.max.y));
    ui.painter().rect_filled(bar, 1.5, crate::style::brand().gamma_multiply(0.75));
}

fn list(ui: &mut Ui, cx: &mut Cx, ordered: bool, start: u64, items: &[ListItem]) {
    let line_h = ui.text_style_height(&TextStyle::Body).max(cx.look.size * 1.2);
    let last_no = start.saturating_add(items.len() as u64);
    let num_w = if ordered {
        let g = ui.painter().layout_no_wrap(format!("{last_no}."), FontId::proportional(cx.look.size), cx.look.color);
        g.size().x
    } else {
        0.0
    };
    let marker_w = if ordered { (num_w + 12.0).max(26.0) } else { 24.0 };
    for (k, item) in items.iter().enumerate() {
        if k > 0 {
            ui.add_space(2.0);
        }
        let area = ui.available_rect_before_wrap();
        let content = Rect::from_min_max(Pos2::new(area.min.x + marker_w, area.min.y), area.max);
        ui.scope_builder(UiBuilder::new().max_rect(content), |ui| {
            ui.set_min_height(line_h);
            let was_tight = std::mem::replace(&mut cx.tight, true);
            blocks(ui, cx, &item.blocks);
            cx.tight = was_tight;
        });
        let cy = area.min.y + line_h / 2.0;
        let p = ui.painter();
        let col = cx.look.color;
        match item.task {
            Some(done) => {
                let b = Rect::from_center_size(Pos2::new(area.min.x + 10.0, cy), Vec2::splat(14.0));
                if done {
                    p.rect_filled(b, 3.5, crate::style::brand());
                    let w = Stroke::new(1.9_f32, Color32::WHITE);
                    let pt = |x: f32, y: f32| Pos2::new(b.min.x + b.width() * x, b.min.y + b.height() * y);
                    p.line_segment([pt(0.22, 0.52), pt(0.43, 0.74)], w);
                    p.line_segment([pt(0.43, 0.74), pt(0.80, 0.28)], w);
                } else {
                    p.rect_stroke(b, 3.5, Stroke::new(1.3_f32, col.gamma_multiply(0.6)), StrokeKind::Inside);
                }
            }
            None if ordered => {
                let n = start.saturating_add(k as u64);
                let g = p.layout_no_wrap(format!("{n}."), FontId::proportional(cx.look.size), col.gamma_multiply(0.85));
                p.galley(Pos2::new(area.min.x + marker_w - 7.0 - g.size().x, cy - g.size().y / 2.0), g, col);
            }
            None => {
                let c = Pos2::new(area.min.x + 9.0, cy);
                p.circle_filled(c, 2.8, col.gamma_multiply(0.85));
            }
        }
    }
}

fn table(ui: &mut Ui, cx: &mut Cx, align: &[TAlign], header: &[Vec<Inline>], rows: &[Vec<Vec<Inline>>]) {
    let cols = header.len();
    if cols == 0 {
        return;
    }
    let size = cx.look.size;
    let (padx, pady) = (8.0f32, 4.0f32);
    let avail = ui.available_width().max(40.0);
    // Zeilen: Kopf zuerst
    let mut all: Vec<(&[Vec<Inline>], bool)> = vec![(header, true)];
    all.extend(rows.iter().map(|r| (r.as_slice(), false)));
    let cell = |row: &[Vec<Inline>], c: usize| -> Vec<Inline> { row.get(c).cloned().unwrap_or_default() };
    // Formeln in Zellen
    let mut pics = InlinePics::new();
    for (r, _) in &all {
        for c in r.iter() {
            pics.extend(inline_pics(ui, cx, c, size));
        }
    }
    // natürliche Breiten (ohne Umbruch)
    let mut laid: Vec<Vec<Laid>> = all
        .iter()
        .map(|(r, head)| (0..cols).map(|c| layout(ui, &cx.look, cx.opts, &cell(r, c), size, *head, f32::INFINITY, false, &pics)).collect())
        .collect();
    let col_nat: Vec<f32> = (0..cols).map(|c| laid.iter().map(|r| r[c].galley.size().x).fold(0.0, f32::max) + 2.0 * padx).map(|w| w.max(28.0)).collect();
    let total: f32 = col_nat.iter().sum();
    let mut widths = col_nat.clone();
    if total > avail {
        let min_w: Vec<f32> = col_nat.iter().map(|w| w.min(60.0)).collect();
        let sum_min: f32 = min_w.iter().sum();
        if sum_min >= avail {
            widths = min_w.iter().map(|w| (w * avail / sum_min).max(20.0)).collect();
        } else {
            let need: f32 = col_nat.iter().zip(&min_w).map(|(n, m)| n - m).sum();
            let extra = avail - sum_min;
            widths = col_nat.iter().zip(&min_w).map(|(n, m)| m + if need > 0.0 { (n - m) * extra / need } else { 0.0 }).collect();
        }
        laid = all
            .iter()
            .map(|(r, head)| (0..cols).map(|c| layout(ui, &cx.look, cx.opts, &cell(r, c), size, *head, (widths[c] - 2.0 * padx).max(8.0), true, &pics)).collect())
            .collect();
    }
    let row_h: Vec<f32> = laid.iter().map(|r| r.iter().map(|l| l.galley.size().y).fold(0.0, f32::max) + 2.0 * pady).collect();
    let (total_w, total_h) = (widths.iter().sum::<f32>(), row_h.iter().sum::<f32>());
    let has_links = laid.iter().flatten().any(|l| !l.links.is_empty());
    let selectable = cx.opts.selectable.is_some();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(total_w, total_h), if has_links && !selectable { Sense::click() } else { Sense::hover() });
    let resp = crate::afford::Clickable::no_pointer(resp); // Hand nur über einem Verweis
    let border = cx.look.color.gamma_multiply(0.28);
    let stroke = Stroke::new(1.0_f32, border);
    let p = ui.painter();
    if ui.is_rect_visible(rect) {
        p.rect_filled(Rect::from_min_size(rect.min, Vec2::new(total_w, row_h[0])), 0.0, cx.look.color.gamma_multiply(0.09));
    }
    // Linien
    let mut y = rect.min.y;
    for h in &row_h {
        p.hline(rect.x_range(), y, stroke);
        y += h;
    }
    let mut x = rect.min.x;
    for w in &widths {
        p.vline(x, rect.y_range(), stroke);
        x += w;
    }
    p.hline(rect.x_range(), rect.max.y, stroke);
    p.vline(rect.max.x, rect.y_range(), stroke);
    // Zellen
    let hover = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
    let mut hit: Option<&Target> = None;
    let mut y = rect.min.y;
    for (r, row) in laid.iter().enumerate() {
        let mut x = rect.min.x;
        for (c, l) in row.iter().enumerate() {
            let inner = widths[c] - 2.0 * padx;
            let gw = l.galley.size().x;
            let dx = match align.get(c).copied().unwrap_or_default() {
                TAlign::Center => ((inner - gw) / 2.0).max(0.0),
                TAlign::Right => (inner - gw).max(0.0),
                _ => 0.0,
            };
            let origin = Pos2::new(x + padx + dx, y + pady);
            if selectable {
                // Jede Zelle ist ein eigener markierbarer Text (#539); Verweise meldet die Zelle selbst.
                let cell_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(widths[c], row_h[r]));
                let cresp = crate::afford::Clickable::no_pointer(ui.interact(cell_rect, resp.id.with(("cell", r, c)), Sense::click_and_drag()));
                if ui.is_rect_visible(cell_rect) {
                    paint_laid(ui, origin, l, cx.look.color, Some(&cresp));
                }
                if let Some(pp) = cresp.hover_pos().or_else(|| cresp.interact_pointer_pos()) {
                    handle_target(ui, &cresp, target_at(l, pp - origin), cx);
                }
                attach_menu(cx, &cresp);
            } else {
                paint_laid(ui, origin, l, cx.look.color, None);
                if hit.is_none() {
                    if let Some(pp) = hover {
                        hit = target_at(l, pp - origin);
                    }
                }
            }
            x += widths[c];
        }
        y += row_h[r];
    }
    handle_target(ui, &resp, hit, cx);
}

// ───────────────────────────── Tests ─────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::parse::{parse, parse_plain, tests::{Rng, random_markdown}};

    fn frame(f: impl FnOnce(&mut Ui)) {
        let ctx = egui::Context::default();
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 900.0))), ..Default::default() };
        let mut f = Some(f);
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(f) = f.take() {
                    f(ui);
                }
            });
        });
    }

    #[test]
    fn renders_sample_without_panic() {
        let doc = crate::markdown::sample_doc();
        frame(|ui| {
            let out = render(ui, &doc, &RenderOpts::default());
            // ohne Eingabe kein Klick; Blockpositionen und Anker (#526) sind gefüllt
            assert!(out.clicked_ticket.is_none() && out.clicked_url.is_none() && out.clicked_link.is_none(), "{:?}", out);
            assert!(!out.block_tops.is_empty() && !out.anchors.is_empty());
        });
        frame(|ui| {
            render(ui, &doc, &RenderOpts { soft_breaks_as_newlines: true, ..RenderOpts::default() });
        });
    }

    #[test]
    fn code_block_copy_button_is_optional_and_copies() {
        let doc = parse_plain("text\n\n```rust\nfn main() {}\n```\n");
        let run = |opts: &RenderOpts, events: Vec<egui::Event>, ctx: &egui::Context, t: f64| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 600.0))), time: Some(t), events, ..Default::default() };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render(ui, &doc, opts);
                });
            })
        };
        let find = |out: &egui::FullOutput, text: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect().center()),
                _ => None,
            })
        };
        // Standard: kein Knopf
        let ctx = egui::Context::default();
        let out = run(&RenderOpts::default(), vec![], &ctx, 0.0);
        assert!(find(&out, "Copy").is_none());
        // Mit Knopf: Klick legt den Code in die Zwischenablage
        let opts = RenderOpts { copy_button: Some("Copy"), ..RenderOpts::default() };
        let ctx = egui::Context::default();
        run(&opts, vec![], &ctx, 0.0);
        let out = run(&opts, vec![], &ctx, 0.1);
        let p = find(&out, "Copy").expect("Knopf gezeichnet");
        let btn = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        run(&opts, vec![egui::Event::PointerMoved(p)], &ctx, 0.2);
        run(&opts, vec![btn(true)], &ctx, 0.3);
        let out = run(&opts, vec![btn(false)], &ctx, 0.4);
        let copied = out.platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == "fn main() {}"));
        assert!(copied, "{:?}", out.platform_output.commands);
    }

    /// Hilfen für die Markierungstests (#539): ein Fenster, ein Durchgang je Aufruf.
    struct Sel {
        ctx: egui::Context,
        doc: Doc,
        opts: RenderOpts,
        t: f64,
        shapes: Vec<egui::epaint::ClippedShape>,
        copied: Vec<String>,
        asked_copy: bool,
        copy_message: bool,
        /// Gedrückte Umschalttasten (Umschalt+Klick).
        mods: egui::Modifiers,
    }

    impl Sel {
        fn new(md: &str, opts: RenderOpts) -> Sel {
            let mut s = Sel { ctx: egui::Context::default(), doc: parse_plain(md), opts, t: 0.0, shapes: vec![], copied: vec![], asked_copy: false, copy_message: false, mods: egui::Modifiers::NONE };
            s.frame(vec![]);
            s.frame(vec![]);
            s
        }
        fn frame(&mut self, events: Vec<egui::Event>) {
            self.t += 0.05;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 600.0))), time: Some(self.t), events, modifiers: self.mods, ..Default::default() };
            let (doc, opts) = (&self.doc, &self.opts);
            let mut cm = false;
            let out = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    cm |= render(ui, doc, opts).copy_message;
                });
            });
            self.copy_message |= cm;
            self.copied = out.platform_output.commands.iter().filter_map(|c| if let egui::OutputCommand::CopyText(t) = c { Some(t.clone()) } else { None }).collect();
            self.asked_copy |= out.viewport_output.values().any(|v| v.commands.iter().any(|c| matches!(c, egui::ViewportCommand::RequestCopy)));
            self.shapes = out.shapes;
        }
        fn rect_of(&self, text: &str) -> Rect {
            self.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Text {text:?} nicht gezeichnet"))
        }
        fn btn(&mut self, pos: Pos2, button: egui::PointerButton, pressed: bool) {
            self.frame(vec![egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE }]);
        }
        fn drag(&mut self, from: Pos2, to: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(from)]);
            self.btn(from, egui::PointerButton::Primary, true);
            for k in 1..=6 {
                self.frame(vec![egui::Event::PointerMoved(from + (to - from) * (k as f32 / 6.0))]);
            }
            self.btn(to, egui::PointerButton::Primary, false);
            self.frame(vec![]);
        }
        fn ctrl_c(&mut self) -> Vec<String> {
            self.frame(vec![egui::Event::Copy]);
            self.copied.clone()
        }
        fn right_click(&mut self, pos: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            self.btn(pos, egui::PointerButton::Secondary, true);
            self.btn(pos, egui::PointerButton::Secondary, false);
            self.frame(vec![]);
            self.frame(vec![]);
        }
        fn click(&mut self, pos: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            self.btn(pos, egui::PointerButton::Primary, true);
            self.btn(pos, egui::PointerButton::Primary, false);
            self.frame(vec![]);
        }
    }

    fn sel_opts() -> RenderOpts {
        RenderOpts { selectable: Some("Copy"), copy_message: Some("Copy message"), ..RenderOpts::default() }
    }

    #[test]
    fn dragging_over_text_selects_it_across_paragraphs_and_ctrl_c_copies() {
        let mut s = Sel::new("alpha beta gamma\n\n- delta epsilon\n\nzeta eta", sel_opts());
        // Ohne Markierung kopiert Strg+C nichts.
        assert!(s.ctrl_c().is_empty());
        let (a, z) = (s.rect_of("alpha beta gamma"), s.rect_of("zeta eta"));
        s.drag(a.left_center() + Vec2::new(1.0, 0.0), z.right_center() - Vec2::new(1.0, 0.0));
        let copied = s.ctrl_c();
        assert_eq!(copied.len(), 1, "{copied:?}");
        let t = &copied[0];
        assert!(t.starts_with("alpha beta gamma") && t.contains("delta epsilon") && t.ends_with("zeta eta"), "{t:?}");
        // Markierung nur innerhalb eines Absatzes: ein Wort per Doppelklick
        let mut s = Sel::new("alpha beta gamma", sel_opts());
        let r = s.rect_of("alpha beta gamma");
        s.click(r.center());
        s.btn(r.center(), egui::PointerButton::Primary, true);
        s.btn(r.center(), egui::PointerButton::Primary, false);
        let copied = s.ctrl_c();
        assert_eq!(copied.len(), 1, "{copied:?}");
        assert!(copied[0].contains("beta"), "{copied:?}");
    }

    #[test]
    fn text_is_not_selectable_by_default() {
        let mut s = Sel::new("alpha beta gamma\n\nzeta eta", RenderOpts::default());
        let (a, z) = (s.rect_of("alpha beta gamma"), s.rect_of("zeta eta"));
        s.drag(a.left_center() + Vec2::new(1.0, 0.0), z.right_center() - Vec2::new(1.0, 0.0));
        assert!(s.ctrl_c().is_empty());
    }

    #[test]
    fn code_blocks_and_table_cells_are_selectable() {
        let mut s = Sel::new("```\nlet x = 1;\n```\n\n| a | b |\n|---|---|\n| cell1 | cell2 |\n", sel_opts());
        let c = s.rect_of("let x = 1;");
        s.drag(c.left_center() + Vec2::new(1.0, 0.0), c.right_center() - Vec2::new(1.0, 0.0));
        assert_eq!(s.ctrl_c(), vec!["let x = 1;".to_string()]);
        let cell = s.rect_of("cell1");
        s.drag(cell.left_center() + Vec2::new(1.0, 0.0), cell.right_center() - Vec2::new(1.0, 0.0));
        assert_eq!(s.ctrl_c(), vec!["cell1".to_string()]);
    }

    /// Rechtsklick auf markierten Text: die Markierung bleibt, „Kopieren“ im Menü kopiert sie, „Nachricht kopieren“
    /// meldet sich an den Aufrufer.
    #[test]
    fn the_context_menu_copies_the_selection_and_offers_copy_message() {
        let mut s = Sel::new("alpha beta gamma\n\nzeta eta", sel_opts());
        let (a, z) = (s.rect_of("alpha beta gamma"), s.rect_of("zeta eta"));
        s.drag(a.left_center() + Vec2::new(1.0, 0.0), z.right_center() - Vec2::new(1.0, 0.0));
        s.right_click(a.center());
        let copy = s.rect_of("Copy");
        assert!(s.shapes.iter().any(|sh| matches!(&sh.shape, egui::Shape::Text(t) if t.galley.text() == "Copy message")), "Menüeintrag „Nachricht kopieren“");
        s.click(copy.center());
        s.frame(vec![]);
        assert!(s.asked_copy, "„Kopieren“ fordert das Kopieren der Markierung an");
        // Die Anforderung wird zu einem „Copy“-Ereignis; die Markierung steht noch.
        let copied = s.ctrl_c();
        assert_eq!(copied.len(), 1, "{copied:?}");
        assert!(copied[0].starts_with("alpha beta gamma") && copied[0].ends_with("zeta eta"), "{copied:?}");
        // „Nachricht kopieren“
        s.right_click(a.center());
        let m = s.rect_of("Copy message");
        s.click(m.center());
        assert!(s.copy_message);
    }

    /// Wie die echte Maus: Taste unten und oben im SELBEN Durchgang (SendInput kann beides in einen Frame legen).
    fn right_click_same_frame(s: &mut Sel, pos: Pos2) {
        s.frame(vec![egui::Event::PointerMoved(pos)]);
        let b = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE };
        s.frame(vec![b(true), b(false)]);
        s.frame(vec![]);
        s.frame(vec![]);
    }

    /// Wie `right_click_same_frame`, aber Druck und Loslassen in getrennten Durchgängen ohne Zwischenzeit, Maus schon dort.
    fn right_click_split(s: &mut Sel, pos: Pos2) {
        s.frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: true, modifiers: egui::Modifiers::NONE }]);
        s.frame(vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: false, modifiers: egui::Modifiers::NONE }]);
        s.frame(vec![]);
        s.frame(vec![]);
    }

    fn selection_survives_right_click(click: fn(&mut Sel, Pos2)) {
        let mut s = Sel::new("alpha beta gamma\n\n- delta epsilon\n\nzeta eta", sel_opts());
        let (a, z) = (s.rect_of("alpha beta gamma"), s.rect_of("zeta eta"));
        s.drag(a.left_center() + Vec2::new(1.0, 0.0), z.right_center() - Vec2::new(1.0, 0.0));
        let d = s.rect_of("delta epsilon");
        click(&mut s, d.center());
        assert!(s.shapes.iter().any(|sh| matches!(&sh.shape, egui::Shape::Text(t) if t.galley.text() == "Copy")), "Menü offen");
        let sel = s.ctx.plugin::<egui::text_selection::LabelSelectionState>().lock().has_selection();
        assert!(sel, "Markierung bleibt");
        let copy = s.rect_of("Copy");
        s.click(copy.center());
        s.frame(vec![]);
        assert!(s.asked_copy);
        let copied = s.ctrl_c();
        assert_eq!(copied.len(), 1, "{copied:?}");
        assert!(copied[0].starts_with("alpha beta gamma") && copied[0].contains("delta epsilon") && copied[0].ends_with("zeta eta"), "{copied:?}");
    }

    #[test]
    fn right_click_keeps_the_selection_when_press_and_release_share_a_frame() {
        selection_survives_right_click(right_click_same_frame);
    }

    #[test]
    fn right_click_keeps_the_selection_when_press_and_release_come_in_two_frames() {
        selection_survives_right_click(right_click_split);
    }

    #[test]
    fn right_click_without_a_selection_creates_none_so_copy_stays_disabled() {
        for click in [right_click_same_frame as fn(&mut Sel, Pos2), right_click_split, Sel::right_click] {
            let mut s = Sel::new("alpha beta gamma\n\nzeta eta", sel_opts());
            let a = s.rect_of("alpha beta gamma");
            click(&mut s, a.center());
            assert!(s.shapes.iter().any(|sh| matches!(&sh.shape, egui::Shape::Text(t) if t.galley.text() == "Copy")), "Menü offen");
            assert!(!s.ctx.plugin::<egui::text_selection::LabelSelectionState>().lock().has_selection(), "keine Markierung");
        }
    }

    /// Klicktest 539: Ein einfacher Klick in den Text (z. B. nach einer Markierung) setzt bei egui eine leere Markierung
    /// (nur Schreibmarke); „Kopieren“ war dann aktiv und kopierte – wie Strg+C – den ganzen Absatz. Nach dem Klick gibt
    /// es keine Markierung: *Kopieren* bleibt grau, Strg+C kopiert nichts. Doppelklick und Umschalt+Klick markieren weiter.
    #[test]
    fn a_plain_click_on_text_leaves_no_selection_so_copy_stays_disabled() {
        let same_frame_click = |s: &mut Sel, pos: Pos2| {
            let b = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            s.frame(vec![egui::Event::PointerMoved(pos)]);
            s.frame(vec![b(true), b(false)]);
            s.frame(vec![]);
        };
        for (k, right) in [right_click_same_frame as fn(&mut Sel, Pos2), right_click_split, Sel::right_click].into_iter().enumerate() {
            for same in [false, true] {
                let mut s = Sel::new("alpha beta gamma\n\nzeta eta", sel_opts());
                let (a, z) = (s.rect_of("alpha beta gamma"), s.rect_of("zeta eta"));
                // Erst markieren, dann in den Text klicken: die Markierung ist weg.
                s.drag(a.left_center() + Vec2::new(1.0, 0.0), z.right_center() - Vec2::new(1.0, 0.0));
                if same {
                    same_frame_click(&mut s, a.center());
                } else {
                    s.click(a.center());
                }
                assert!(s.ctrl_c().is_empty(), "{k}/{same}: Strg+C nach einem Klick kopiert nichts");
                right(&mut s, a.center());
                let copy = s.rect_of("Copy");
                s.click(copy.center());
                s.frame(vec![]);
                assert!(!s.asked_copy, "{k}/{same}: *Kopieren* ohne Markierung ist grau");
                assert!(s.ctrl_c().is_empty(), "{k}/{same}: nichts kopiert");
            }
        }
        // Umschalt+Klick erweitert eine Markierung weiterhin.
        let mut s = Sel::new("alpha beta gamma", sel_opts());
        let a = s.rect_of("alpha beta gamma");
        s.drag(a.left_center() + Vec2::new(1.0, 0.0), a.center());
        let end = a.right_center() - Vec2::new(1.0, 0.0);
        let shift = |pressed| egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::SHIFT };
        s.mods = egui::Modifiers::SHIFT;
        s.frame(vec![egui::Event::PointerMoved(end)]);
        s.frame(vec![shift(true)]);
        s.frame(vec![shift(false)]);
        s.mods = egui::Modifiers::NONE;
        s.frame(vec![]);
        assert_eq!(s.ctrl_c(), vec!["alpha beta gamma".to_string()], "Umschalt+Klick erweitert die Markierung");
        // Umschalt+Klick ohne Markierung: nichts zu erweitern, also keine (leere) Markierung – *Kopieren* bleibt grau.
        let mut s = Sel::new("alpha beta gamma", sel_opts());
        let a = s.rect_of("alpha beta gamma");
        s.mods = egui::Modifiers::SHIFT;
        s.click(a.center());
        s.mods = egui::Modifiers::NONE;
        s.frame(vec![]);
        assert!(s.ctrl_c().is_empty(), "Strg+C nach Umschalt+Klick ohne Markierung kopiert nichts");
        s.right_click(a.center());
        let copy = s.rect_of("Copy");
        s.click(copy.center());
        s.frame(vec![]);
        assert!(!s.asked_copy, "*Kopieren* nach Umschalt+Klick ohne Markierung ist grau");
    }

    #[test]
    fn links_still_click_in_selectable_text() {
        let mut s = Sel::new("see [the site](https://example.org/x) now", sel_opts());
        let mut url = None;
        let r = s.rect_of("see the site now");
        let p = Pos2::new(r.min.x + r.width() * 0.4, r.center().y);
        for ev in [vec![egui::Event::PointerMoved(p)], vec![egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE }], vec![egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE }]] {
            s.t += 0.05;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 600.0))), time: Some(s.t), events: ev, ..Default::default() };
            let (doc, opts) = (&s.doc, &s.opts);
            let _ = s.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    url = url.take().or(render(ui, doc, opts).clicked_url);
                });
            });
        }
        assert_eq!(url.as_deref(), Some("https://example.org/x"));
    }

    #[test]
    fn renders_edge_cases() {
        for src in [
            "",
            "| a |\n|---|\n",
            "| a | b | c |\n|:-|:-:|-:|\n| a very long cell with lots of words that must wrap somewhere | x | y |\n| `c` | **b** | [l](https://x.y) |",
            "- [ ] a\n- [x] b\n  - 1. nested",
            "> > > deep\n> - x",
            "```\nlong line long line long line long line long line long line long line long line long line long line\n```",
            "[](x) [a]() **",
            "https://example.org/a/very/long/url/without/any/spaces/that/is/definitely/longer/than/the/width/of/the/panel/xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
            "# \n## \n#### x",
            "- \n-\n1.\n",
        ] {
            let doc = parse(src, &|_| true);
            frame(|ui| {
                ui.set_max_width(300.0);
                render(ui, &doc, &RenderOpts::default());
            });
        }
    }

    #[test]
    fn fuzz_render_never_panics() {
        let mut rng = Rng(0x1234_5678_9ABC_DEF1);
        for _ in 0..120 {
            let len = rng.below(30);
            let src = random_markdown(&mut rng, len);
            let doc = parse(&src, &|x| x == "PAN");
            frame(|ui| {
                ui.set_max_width(160.0 + rng.below(300) as f32);
                render(ui, &doc, &RenderOpts::default());
            });
        }
    }

    /// Mitte des Glyphs mit Zeichenindex `ci` (Galley-Koordinaten) und sein Zeichen.
    fn glyph_center(l: &Laid, ci: usize) -> (Vec2, char) {
        let mut idx = 0;
        for pr in &l.galley.rows {
            if ci < idx + pr.row.glyphs.len() {
                let g = &pr.row.glyphs[ci - idx];
                return (Vec2::new(pr.pos.x + g.pos.x + g.advance_width / 2.0, pr.rect().center().y), g.chr);
            }
            idx += pr.row.glyphs.len() + usize::from(pr.row.ends_with_newline);
        }
        panic!("Zeichen {ci} nicht gefunden");
    }

    #[test]
    fn click_targets_follow_wrapped_text() {
        let doc = parse("Hallo **welt** PAN-12 und [Link](https://example.org) dort. Noch viel mehr Text damit es umbricht und umbricht PAN-3", &|x| x == "PAN");
        frame(|ui| {
            let look = Look::from_ui(ui);
            let opts = RenderOpts::default();
            let Block::Paragraph(inl) = &doc.blocks[0] else { panic!() };
            let laid = layout(ui, &look, &opts, inl, 14.0, false, 160.0, false, &InlinePics::new());
            assert!(laid.galley.rows.len() > 1, "soll umbrechen");
            let text = laid.galley.text().to_string();
            assert!(laid.bold.is_some());
            assert_eq!(laid.links.len(), 3);
            for (range, target) in &laid.links {
                // Mitte des ersten Zeichens und des letzten Zeichens treffen das Ziel
                for ci in [range.start, range.end - 1] {
                    let (c, chr) = glyph_center(&laid, ci);
                    assert_eq!(Some(chr), text.chars().nth(ci), "Zeichen {ci}");
                    assert_eq!(target_at(&laid, c), Some(target), "Zeichen {ci}");
                }
                // das Zeichen davor (Leerzeichen) ist kein Treffer
                let (c, _) = glyph_center(&laid, range.start - 1);
                assert_eq!(target_at(&laid, c), None);
            }
            // unterhalb: nichts
            assert_eq!(target_at(&laid, Vec2::new(5.0, laid.galley.size().y + 30.0)), None);
        });
    }

    #[test]
    fn unsafe_urls_are_not_clickable() {
        let doc = parse_plain("[x](file:///C:/Windows/System32/calc.exe) [y](C:\\a.exe) [z](https://ok.org) [m](mailto:a@b.c)");
        frame(|ui| {
            let look = Look::from_ui(ui);
            let Block::Paragraph(inl) = &doc.blocks[0] else { panic!() };
            let laid = layout(ui, &look, &RenderOpts::default(), inl, 14.0, false, 600.0, false, &InlinePics::new());
            let urls: Vec<_> = laid.links.iter().map(|(_, t)| t.clone()).collect();
            assert_eq!(urls, vec![Target::Url("https://ok.org".into()), Target::Url("mailto:a@b.c".into())]);
        });
    }

    /// Roh-HTML zeigt die Vorschau nur als Quelltext: kein Bild wird angefragt (auch nicht `<img src=http…>`), kein Link
    /// aus `<a href=javascript:…>`; Markdown-Bilder fragt sie beim Aufrufer an (der lädt nie aus dem Internet).
    #[test]
    fn raw_html_in_preview_loads_and_links_nothing() {
        struct Spy(Vec<String>);
        impl RenderExt for Spy {
            fn image(&mut self, _ui: &Ui, url: &str) -> ImageSlot {
                self.0.push(url.to_string());
                ImageSlot::Placeholder(url.to_string())
            }
        }
        let src = "<img src=\"http://evil.example/a.png\" onerror=\"x()\">\n\nText <img src=\"http://evil.example/b.png\"> <a href=\"javascript:alert(1)\">j</a> <iframe src=\"x\"></iframe>\n\n<script>alert(1)</script>\n\n![lokal](a.png)\n";
        let doc = crate::markdown::gfm::parse(src, &Default::default());
        assert!(matches!(&doc.blocks[0], Block::Html(h) if h.contains("evil.example/a.png")));
        frame(|ui| {
            let mut spy = Spy(Vec::new());
            let out = render_ext(ui, &doc, &RenderOpts { local_links: true, ..RenderOpts::default() }, &mut spy);
            assert!(!spy.0.is_empty() && spy.0.iter().all(|u| u == "a.png"), "nur das Markdown-Bild: {:?}", spy.0);
            assert!(out.clicked_ticket.is_none() && out.clicked_url.is_none() && out.clicked_link.is_none(), "{:?}", out);
            let Block::Paragraph(inl) = &doc.blocks[1] else { panic!("{:?}", doc.blocks[1]) };
            let laid = layout(ui, &Look::from_ui(ui), &RenderOpts::default(), inl, 14.0, false, 600.0, false, &InlinePics::new());
            assert!(laid.links.is_empty());
        });
    }
}
