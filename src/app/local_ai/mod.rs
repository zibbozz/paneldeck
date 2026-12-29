//! Reiter „Local AI“ (#482, 3.9.0): alles rund um lokale Modelle an einem Ort – Chats, Modelle, Prompts, Wissen und ab
//! 3.10.0 Bilder und Galerie (#483).
//!
//! Aufbau wie der Reiter „Zeit“ (Entscheidung 1): oben eine Zeile beschrifteter Pillen mit Zählern, rechts die
//! Speicheranzeige (GPU/RAM, Entscheidung 9) und „Optionen …“; darunter zeichnet jede Ansicht ihr eigenes Layout. Die
//! Chat-Seitenleiste (Projekte und Chats) gibt es nur in „Chats“ (Entscheidung 2). Ansicht und Auswahl gehören zum Fenster
//! (`LocalAiUi` steht in `view_fields!`); ein Fenster per Strg+Klick startet in derselben Ansicht (Entscheidung 24).
//!
//! Daten ändern sich nicht: Chats bleiben Einträge derselben Projekte und Ordner (`state.json`, `chats/*.json`); der
//! Terminal Hub zeigt seit 3.9.0 nur Terminals (`App::in_win`).

use super::*;
use eframe::egui::{Align, Layout, Response};

mod agent_cmds;
mod chats;
mod gallery;
mod image_chain;
mod image_models;
pub(crate) mod images;
pub(crate) mod meter;
mod models;
mod styles_ui;
pub(crate) mod thumbs;

/// Ansichten des Reiters in ihrer festen Reihenfolge (Entscheidung 3; Alt+1 … Alt+6).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub(crate) enum View {
    #[default]
    Chats,
    Models,
    Prompts,
    Knowledge,
    /// Bilder erzeugen (#483, ab 3.10.0).
    Images,
    /// Galerie der erzeugten Bilder (#483, ab 3.10.0).
    Gallery,
}

impl View {
    pub(crate) const ALL: [View; 6] = [View::Chats, View::Models, View::Prompts, View::Knowledge, View::Images, View::Gallery];

    /// Gibt es die Ansicht in dieser Version? Seit 3.10.0 (#483) alle sechs; Bilder und Galerie fehlten bis dahin (der
    /// Entwurf §4.7 kennt nur „Komponente fehlt“, keinen Zustand „kommt bald“).
    pub(crate) fn available(self) -> bool {
        true
    }

    /// Die Ansichten dieser Version, in ihrer Reihenfolge.
    pub(crate) fn shown() -> Vec<View> {
        View::ALL.into_iter().filter(|v| v.available()).collect()
    }

    pub(crate) fn label(self, lang: Lang) -> &'static str {
        match self {
            View::Chats => lang.t("Chats", "Chats"),
            View::Models => lang.t("Modelle", "Models"),
            View::Prompts => lang.t("Prompts", "Prompts"),
            View::Knowledge => lang.t("Wissen", "Knowledge"),
            View::Images => lang.t("Bilder", "Images"),
            View::Gallery => lang.t("Galerie", "Gallery"),
        }
    }

    /// Lucide-Symbol der Pille (schmale Fenster zeigen nur Symbole, Entscheidung 28).
    fn icon(self) -> &'static str {
        match self {
            View::Chats => "messages-square",
            View::Models => "box",
            View::Prompts => "scroll-text",
            View::Knowledge => "library",
            View::Images => "images",
            View::Gallery => "layout-grid",
        }
    }

    /// Stabile Kennung (Doku-Bilder, Tutorial-Status).
    #[cfg_attr(not(any(test, feature = "readme-shots", feature = "tutorial-test")), allow(dead_code))]
    pub(crate) fn key(self) -> &'static str {
        match self {
            View::Chats => "chats",
            View::Models => "models",
            View::Prompts => "prompts",
            View::Knowledge => "knowledge",
            View::Images => "images",
            View::Gallery => "gallery",
        }
    }

    /// Nächste bzw. vorige vorhandene Ansicht (Strg+Bild↓/↑), ringsum.
    pub(crate) fn step(self, forward: bool) -> View {
        let all = View::shown();
        let i = all.iter().position(|v| *v == self).unwrap_or(0);
        let n = all.len();
        all[if forward { (i + 1) % n } else { (i + n - 1) % n }]
    }
}

/// Filter der Modellliste (Entscheidung 11; „Bild“ seit 3.10.0).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum ModelFilter {
    #[default]
    All,
    Loaded,
    Language,
    Embedding,
    /// Bildmodelle (#483): Checkpoints, LoRAs, VAE, Hochskalierer, Embeddings.
    Image,
}

/// Zustand des Reiters je Fenster (nicht gespeichert).
#[derive(Clone, Debug)]
pub(crate) struct LocalAiUi {
    pub(crate) view: View,
    /// Gezeigter Chat (Sitzungs-ID); `None` = der erste des Projekts.
    pub(crate) chat: Option<u64>,
    /// Filter der Chat-Liste („Name, Modell oder #Tag“).
    pub(crate) filter: String,
    /// Gewähltes Modell der Ansicht „Modelle“ (Server-ID, Modell).
    pub(crate) model: Option<(String, String)>,
    pub(crate) model_filter: ModelFilter,
    pub(crate) model_query: String,
    /// Schmale Fenster (< 820 pt, Entscheidung 28): Detail statt Liste zeigen („← Zurück“).
    pub(crate) detail: bool,
    /// Abschnitt „Geladene Modelle“ unten in der Chat-Seitenleiste aufgeklappt (Entscheidung 8).
    pub(crate) loaded_open: bool,
    /// Suchfeld der Ansicht fokussieren (Strg+F).
    pub(crate) focus_search: bool,
    /// Prompts: Umschalter auf „Bildstile“ (#483, Entscheidung 13).
    pub(crate) styles: bool,
}

impl Default for LocalAiUi {
    fn default() -> Self {
        LocalAiUi { view: View::Chats, chat: None, filter: String::new(), model: None, model_filter: ModelFilter::All, model_query: String::new(), detail: false, loaded_open: true, focus_search: false, styles: false }
    }
}

impl LocalAiUi {
    /// Zustand für ein neues Fenster: dieselbe Ansicht und Auswahl, danach unabhängig (Entscheidung 24).
    pub(crate) fn for_new_window(&self) -> LocalAiUi {
        LocalAiUi { view: self.view, chat: self.chat, model: self.model.clone(), detail: self.detail, styles: self.styles, ..LocalAiUi::default() }
    }
}

/// Unter dieser Fensterbreite: Liste und Detail in einer Spalte (Entscheidung 28).
pub(crate) const ONE_COLUMN: f32 = 820.0;
/// Unter dieser Breite zeigt die Speicheranzeige keine Zahlen (sie stehen im Tooltip).
const METER_NUMBERS: f32 = 1100.0;
/// Unter dieser Breite entfällt die Speicheranzeige (sie bleibt in „Modelle“).
const METER_HIDE: f32 = 700.0;
/// Breite der Textspalte eines Chats (Entscheidung 5).
pub(crate) const CHAT_MAX_W: f32 = 880.0;

/// Nebentext im Reiter (Entscheidung 26): Schrift zu 70 % statt `text_dim` (60 %) – 4,5:1 auf allen Flächen.
pub(crate) fn meta_col(ui: &Ui) -> Color32 {
    ui.visuals().text_color().gamma_multiply(0.7)
}

/// Fläche der Listen (Seitenleiste, Modell- und Promptliste).
pub(crate) fn list_fill(ui: &Ui) -> Color32 {
    style::ui().sidebar_bg.gamma_multiply(ui.visuals().panel_fill.a() as f32 / 255.0)
}

/// Lucide-Symbol `name` (ohne `lucide:`) mittig um `c`.
pub(crate) fn paint_lucide(p: &egui::Painter, name: &str, c: Pos2, size: f32, col: Color32) {
    planning_ui::type_icon(p, &format!("lucide:{name}"), c, size, col);
}

/// Symbol des Reiters in der Fensterleiste: Chip (Lucide `cpu`, Entscheidung 4).
pub(crate) fn paint_chip(p: &egui::Painter, c: Pos2, col: Color32) {
    paint_lucide(p, "cpu", c, 16.0, col);
}

/// „← Zurück“ der einspaltigen Darstellung (auch Esc und Alt+←). `true` = zurück zur Liste.
pub(crate) fn back_button(ui: &mut Ui, lang: Lang) -> bool {
    let key = ui.input_mut(|i| i.consume_key(Modifiers::ALT, Key::ArrowLeft) || (i.key_pressed(Key::Escape) && !i.focused));
    let r = ui.button(lang.t("← Zurück", "← Back")).on_hover_text(lang.t("Zurück zur Liste (Esc, Alt+←)", "Back to the list (Esc, Alt+←)"));
    ui.add_space(S1);
    r.clicked() || key
}

/// Leerer Zustand (Entwurf §4.7): Symbol im Kreis, Titel, 1–3 Zeilen; `buttons` darunter (höchstens zwei).
pub(crate) fn empty_state_with(ui: &mut Ui, icon: &str, title: &str, text: &str, buttons: impl FnOnce(&mut Ui)) {
    let meta = meta_col(ui);
    ui.vertical_centered(|ui| {
        ui.set_max_width(420.0);
        ui.add_space(32.0);
        let (r, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 22.0, ui.visuals().widgets.inactive.bg_fill);
        paint_lucide(ui.painter(), icon, r.center(), 22.0, meta);
        ui.add_space(S2);
        ui.label(RichText::new(title).size(15.0).strong());
        ui.add_space(S1);
        ui.label(RichText::new(text).size(12.5).color(meta));
        ui.add_space(S3);
        ui.horizontal(|ui| {
            // Knöpfe mittig: erst messen, dann einrücken.
            let id = ui.id().with("empty_btns_w");
            let w: f32 = ui.ctx().data(|d| d.get_temp(id)).unwrap_or(0.0);
            ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
            let x0 = ui.cursor().min.x;
            buttons(ui);
            let used = ui.min_rect().max.x - x0;
            if (used - w).abs() > 0.5 {
                ui.ctx().data_mut(|d| d.insert_temp(id, used));
                ui.ctx().request_repaint();
            }
        });
    });
}

/// Leerer Zustand ohne Knöpfe.
pub(crate) fn empty_state(ui: &mut Ui, icon: &str, title: &str, text: &str) {
    empty_state_with(ui, icon, title, text, |_| {});
}

/// Zeile einer Liste (46 pt wie die Sitzungszeilen): Symbol, Name, Nebenzeile, rechts ein Zustand (Wort + Farbe, nie nur
/// Farbe); gewählt = `sidebar_active` mit 3-pt-Akzentbalken.
#[allow(clippy::too_many_arguments)]
pub(crate) fn list_row(ui: &mut Ui, salt: impl std::hash::Hash, selected: bool, icon: &str, name: &str, meta: &str, status: Option<(&str, Color32)>, locked: bool) -> Response {
    ui.push_id(salt, |ui| list_row_inner(ui, selected, icon, name, meta, status, locked)).inner
}

fn list_row_inner(ui: &mut Ui, selected: bool, icon: &str, name: &str, meta: &str, status: Option<(&str, Color32)>, locked: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::click());
    let resp = resp.on_hover_text(if meta.is_empty() { name.to_string() } else { format!("{name}\n{meta}") });
    let p = ui.painter().clone();
    let (text_c, hover) = (ui.visuals().text_color(), ui.visuals().widgets.hovered.bg_fill);
    let h = style::anim(ui.ctx(), resp.id.with("h"), resp.hovered(), style::D_FAST);
    p.rect_filled(rect, 8.0, hover.gamma_multiply(h * if selected { 0.0 } else { 1.0 }));
    if selected {
        p.rect_filled(rect, 8.0, style::ui().sidebar_active);
        p.rect_filled(Rect::from_min_size(Pos2::new(rect.min.x + 2.0, rect.min.y + 9.0), Vec2::new(3.0, rect.height() - 18.0)), 1.5, style::accent());
    }
    let meta_c = text_c.gamma_multiply(0.7);
    paint_lucide(&p, icon, Pos2::new(rect.min.x + 20.0, rect.min.y + 17.0), 15.0, meta_c);
    let mut right = rect.max.x - 10.0;
    if let Some((word, col)) = status {
        let g = p.layout_no_wrap(word.to_string(), FontId::proportional(11.5), col);
        right -= g.size().x;
        p.galley(Pos2::new(right, rect.min.y + 17.0 - g.size().y / 2.0), g, col);
        right -= 8.0;
    }
    if locked {
        style::paint_icon(&p, SIcon::Lock, Pos2::new(right - 6.0, rect.min.y + 17.0), meta_c);
        right -= 18.0;
    }
    let clip = Rect::from_min_max(Pos2::new(rect.min.x + 34.0, rect.min.y), Pos2::new(right.max(rect.min.x + 60.0), rect.max.y));
    let name_c = if selected { ui.visuals().strong_text_color() } else { text_c };
    let g = p.layout_no_wrap(name.to_string(), FontId::proportional(13.5), name_c);
    p.with_clip_rect(clip).galley(Pos2::new(clip.min.x, rect.min.y + 17.0 - g.size().y / 2.0), g, name_c);
    let g = p.layout_no_wrap(meta.to_string(), FontId::proportional(11.5), meta_c);
    p.with_clip_rect(Rect::from_min_max(clip.min, Pos2::new(rect.max.x - 10.0, rect.max.y))).galley(Pos2::new(clip.min.x, rect.min.y + 33.0 - g.size().y / 2.0), g, meta_c);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Primärer Knopf (Senden, Laden, Speichern): Fläche `chat_send` (helle Themes: Akzent 30 % dunkler, Entscheidung 27).
pub(crate) fn primary_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let b = egui::Button::new(RichText::new(text).color(Color32::WHITE)).fill(style::ui().chat_send).min_size(Vec2::new(0.0, 26.0));
    ui.add_enabled(enabled, b)
}

/// Wie viele lokale Chats warten auf den Nutzer (Freigabe oder Frage)? Für die Pille „Chats“ und den Punkt am Symbol
/// des Reiters (Entscheidung 25). Abgeleitet, nie gespeichert (Entwurf §12: keine veralteten Zahlen).
pub(super) fn waiting(entries: &std::collections::BTreeMap<u64, Entry>) -> usize {
    entries.values().filter(|e| e.chat.as_ref().is_some_and(|c| c.status() == crate::chat::session::ChatStatus::Approval)).count()
}

/// Zieht die Pillenzeile nur Symbole (zu schmal für die Beschriftungen)? `labels` = Breiten der Beschriftungen samt Zähler.
pub(crate) fn icons_only(labels: &[f32], avail: f32) -> bool {
    let need: f32 = labels.iter().map(|w| w + 24.0 + 4.0).sum();
    need > avail
}

impl App {
    /// Zahl der Chats, die auf eine Freigabe warten (Fensterleiste).
    pub(super) fn local_ai_waiting(&self) -> usize {
        waiting(&self.entries)
    }

    /// Ansicht `v` zeigen (Palette, Querverweise, Einstellungen).
    pub(super) fn local_ai_goto(&mut self, v: View) {
        self.set_mode(titlebar::Mode::LocalAi);
        if v.available() {
            self.local_ai.view = v;
        }
    }

    /// Bild `id` der Galerie zeigen (Klick auf ein Bild im Chat, #484): Reiter Local AI, Ansicht Galerie, Bild im Fokus.
    pub(super) fn local_ai_show_image(&mut self, id: &str) {
        self.local_ai_goto(View::Gallery);
        self.img.gal.show(id);
        self.local_ai.detail = true;
    }

    /// Chat `id` in diesem Fenster zeigen: Reiter Local AI, Ansicht Chats, Eingabe fokussiert. Das Projekt des Chats wird
    /// das aktive (eines für die ganze App, Entwurf §3).
    pub(super) fn local_ai_select(&mut self, id: u64) {
        let Some(e) = self.entries.get_mut(&id) else { return };
        e.attention = false;
        let pid = e.meta.project;
        // Ein früher abgedockter Chat (vor 3.9.0) erscheint jetzt hier.
        self.detached.retain(|d| *d != id);
        if pid != self.active_project {
            self.switch_project(pid);
        }
        if !self.local_ai.filter.trim().is_empty() && !self.entries.get(&id).is_some_and(|e| self.chat_match(e)) {
            self.local_ai.filter.clear();
        }
        self.set_mode(titlebar::Mode::LocalAi);
        self.local_ai.view = View::Chats;
        self.local_ai.chat = Some(id);
        self.local_ai.detail = true;
        self.want_focus = Some(id);
    }

    /// Chat `id` in einem neuen Fenster zeigen (Strg+Klick, „In eigenem Fenster öffnen“; Entscheidung 5).
    pub(super) fn local_ai_window(&mut self, ctx: &egui::Context, id: u64) {
        let keep = self.local_ai.clone();
        self.local_ai.view = View::Chats;
        self.local_ai.chat = Some(id);
        self.local_ai.detail = true;
        self.request_window(ctx, titlebar::Mode::LocalAi);
        self.local_ai = keep;
    }

    /// Passt der Chat zu Projekt und Filter der Chat-Liste?
    pub(super) fn chat_match(&self, e: &Entry) -> bool {
        if !e.is_chat() {
            return false;
        }
        let f = self.local_ai.filter.trim().to_lowercase();
        if f.is_empty() {
            return e.meta.project == self.active_project;
        }
        if let Some(t) = f.strip_prefix('#') {
            return e.meta.tags.iter().any(|x| x.to_lowercase().contains(t));
        }
        e.display_name().to_lowercase().contains(&f) || e.chat_model().to_lowercase().contains(&f) || e.meta.tags.iter().any(|x| x.to_lowercase().contains(&f))
    }

    /// Chats der Liste in ihrer Reihenfolge (nach ID, wie die Seitenleiste).
    pub(super) fn chat_ids(&self) -> Vec<u64> {
        let mut v: Vec<u64> = self.entries.iter().filter(|(_, e)| self.chat_match(e)).map(|(i, _)| *i).collect();
        v.sort();
        v
    }

    /// Der Reiter (Hauptfenster und weitere Fenster).
    pub(super) fn local_ai_view(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        if !self.local_ai.view.available() {
            self.local_ai.view = View::Chats;
        }
        self.local_ai_keys(ctx, actions);
        let bg = self.theme_for(crate::theme::background::Area::Chat).bg;
        self.local_ai_tabs(ctx, bg, actions);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(bg)).show(ctx, |ui| match self.local_ai.view {
            View::Chats => self.local_ai_chats(ui, actions),
            View::Models => self.local_ai_models(ui),
            View::Prompts => self.local_ai_prompts(ui),
            View::Knowledge => self.knowledge_view(ui),
            View::Images => self.local_ai_images(ui),
            View::Gallery => self.local_ai_gallery(ui),
        });
    }

    /// Local AI → Prompts: die Bibliothek der Systemprompts (#479) mit ausdrücklichem Speichern (Entscheidungen 13, 14).
    fn local_ai_prompts(&mut self, ui: &mut Ui) {
        if self.local_ai.styles {
            self.image_styles_view(ui);
            return;
        }
        let lang = self.settings.language;
        let narrow = ui.ctx().content_rect().width() < ONE_COLUMN;
        let out = sysprompts_ui::library_view(ui, lang, &mut self.sys_prompts, &self.settings.chat_user_name, &self.settings.llm_servers, &mut self.sysprompt_ui, narrow, &mut self.local_ai.detail);
        if out.changed.lib {
            crate::user_prompts::save(&self.dir, &self.sys_prompts);
        }
        if let Some(m) = out.goto_model {
            self.local_ai.model = Some(m);
            self.local_ai.view = View::Models;
            self.local_ai.detail = true;
        }
        if out.to_styles {
            self.local_ai.styles = true;
            self.local_ai.detail = false;
        }
    }

    /// Tasten des Reiters (Entscheidungen 22, 23): Alt+1 … Alt+6 (macOS Cmd), Strg+Bild↓/↑, „Neue Sitzung“ = neuer Chat,
    /// nächster/voriger Chat, Strg+F.
    fn local_ai_keys(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        if self.capture_key.is_some() || self.palette.is_some() || self.new_chat.is_some() || self.settings_open && self.settings_embedded() {
            return;
        }
        let num = if cfg!(target_os = "macos") { Modifiers::COMMAND } else { Modifiers::ALT };
        let keys = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6];
        let mut to: Option<View> = None;
        ctx.input_mut(|i| {
            for (n, k) in keys.into_iter().enumerate() {
                if View::ALL[n].available() && consume_key_exact(i, num, k, true) {
                    to = Some(View::ALL[n]);
                }
            }
            if consume_key_exact(i, crate::keys::CMD, Key::PageDown, false) {
                to = Some(self.local_ai.view.step(true));
            }
            if consume_key_exact(i, crate::keys::CMD, Key::PageUp, false) {
                to = Some(self.local_ai.view.step(false));
            }
            if consume_key_exact(i, Modifiers::COMMAND, Key::F, false) {
                self.local_ai.focus_search = true;
            }
        });
        if let Some(v) = to {
            self.local_ai.view = v;
            self.local_ai.detail = false;
        }
        // „Neue Sitzung“ (Strg+Umschalt+T) öffnet hier „Neuer Chat“; im Terminal Hub bleibt es eine neue Sitzung.
        if let Some((m, k)) = self.binding("new") {
            if ctx.input_mut(|i| consume_key_exact(i, m, k, false)) {
                actions.push(Action::NewChat);
            }
        }
        // Nächster/voriger Chat mit den Kürzeln der Sitzungen.
        if self.local_ai.view == View::Chats {
            for (id, forward) in [("next", true), ("prev", false)] {
                if let Some((m, k)) = self.binding(id) {
                    if ctx.input_mut(|i| consume_key_exact(i, m, k, false)) {
                        let ids = self.chat_ids();
                        if let Some(next) = cycle(&ids, self.local_ai.chat, forward) {
                            actions.push(Action::LocalAiSelect(next));
                        }
                    }
                }
            }
        }
    }

    /// Pillenzeile mit Zählern, Speicheranzeige und „Optionen …“.
    fn local_ai_tabs(&mut self, ctx: &egui::Context, bg: Color32, actions: &mut Vec<Action>) {
        let lang = self.settings.language;
        let width = ctx.content_rect().width();
        let waiting = self.local_ai_waiting();
        let kb_badge = self.knowledge_badge();
        // Bilder: laufende und wartende Aufträge; Galerie: Punkt für ein fertiges, noch nicht gesehenes Bild.
        let img_jobs = self.image_jobs_active();
        let img_new = self.image_job_unseen();
        let snap = if width >= METER_HIDE { Some(self.ai_meter.tick(ctx, &self.settings.llm_servers)) } else { None };
        let mut open_page = None;
        egui::TopBottomPanel::top(style::salted(Id::new("local_ai_tabs"))).frame(egui::Frame::new().fill(bg).inner_margin(Margin::symmetric(12, 8))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let left = ui.cursor().min;
                let views = View::shown();
                let badge = |v: View| -> Option<(String, Color32)> {
                    match v {
                        View::Chats if waiting > 0 => Some((waiting.to_string(), style::ui().warning)),
                        View::Knowledge => kb_badge.clone().map(|b| (b, style::accent())),
                        View::Images if img_jobs > 0 => Some((img_jobs.to_string(), style::accent())),
                        View::Gallery if img_new => Some(("•".to_string(), style::accent())),
                        _ => None,
                    }
                };
                // Rechts reservieren: Optionen (~90) und Speicheranzeige.
                let right_w = 100.0 + if snap.is_some() { if width >= METER_NUMBERS { 330.0 } else { 140.0 } } else { 0.0 };
                let widths: Vec<f32> = views
                    .iter()
                    .map(|v| {
                        let w = ui.painter().layout_no_wrap(v.label(lang).to_string(), FontId::proportional(13.0), Color32::PLACEHOLDER).size().x;
                        w + badge(*v).map_or(0.0, |(b, _)| 10.0 + b.len() as f32 * 7.0)
                    })
                    .collect();
                let icons = icons_only(&widths, ui.available_width() - right_w);
                for v in views {
                    let key = View::ALL.iter().position(|x| *x == v).map(|n| crate::keys::pretty(&format!("{}+{}", if crate::keys::MAC { "Mod" } else { "Alt" }, n + 1), lang == Lang::De)).unwrap_or_default();
                    let r = view_pill(ui, v, self.local_ai.view == v, badge(v), icons, lang).on_hover_text(format!("{} ({key})", v.label(lang)));
                    if r.clicked() {
                        self.local_ai.view = v;
                        self.local_ai.detail = false;
                    }
                }
                let tabs = Rect::from_min_max(left, Pos2::new(ui.min_rect().right(), left.y + 26.0));
                tutorial::spot_rect(ui, Spot::LocalAiViews, tabs);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if icons { "⚙".to_string() } else { lang.t("Optionen …", "Options …").to_string() };
                    ui.menu_button(label, |ui| {
                        ui.set_min_width(240.0);
                        for (page, de, en) in [
                            (settings_nav::Page::ModelsServers, "Server, Modelle, Build (CPU/Vulkan/CUDA) …", "Servers, models, build (CPU/Vulkan/CUDA) …"),
                            (settings_nav::Page::ModelsTools, "Werkzeuge der Chats …", "Tools in chats …"),
                            (settings_nav::Page::ModelsCompact, "Kompaktieren …", "Compacting …"),
                            (settings_nav::Page::ModelsPrompts, "Systemprompts und {{user}} …", "System prompts and {{user}} …"),
                            (settings_nav::Page::ModelsAgent, "Agentenmodus …", "Agent mode …"),
                            (settings_nav::Page::ModelsKnowledge, "Wissensdatenbank, Einbettungsmodell …", "Knowledge base, embedding model …"),
                            (settings_nav::Page::ModelsImages, "Bilderzeugung: Programm, Leerlauf, Modellordner …", "Image generation: program, idle unload, model folders …"),
                        ] {
                            if ui.button(lang.t(de, en)).clicked() {
                                open_page = Some(page);
                                ui.close();
                            }
                        }
                    })
                    .response
                    .on_hover_text(lang.t("Einstellungen zu lokalen Modellen (Leerlauf, Standards, Build-Wahl)", "Settings for local models (idle unload, defaults, build choice)"));
                    if let Some(s) = &snap {
                        let r = meter_widget(ui, s, width >= METER_NUMBERS, lang);
                        tutorial::spot_rect(ui, Spot::LocalAiMeter, r.rect);
                        if r.clicked() {
                            self.local_ai.view = View::Models;
                            self.local_ai.detail = false;
                        }
                    }
                });
            });
        });
        if let Some(p) = open_page {
            self.open_settings(p);
        }
        let _ = actions;
    }
}

/// Nächster/voriger Eintrag von `cur` in `ids` (ringsum); ohne Auswahl der erste bzw. letzte.
pub(crate) fn cycle(ids: &[u64], cur: Option<u64>, forward: bool) -> Option<u64> {
    if ids.is_empty() {
        return None;
    }
    let n = ids.len();
    match cur.and_then(|c| ids.iter().position(|x| *x == c)) {
        Some(i) => Some(ids[if forward { (i + 1) % n } else { (i + n - 1) % n }]),
        None => Some(if forward { ids[0] } else { ids[n - 1] }),
    }
}

/// Pille einer Ansicht (wie `style::tab`, 26 hoch) mit Zähler; `icons`: nur das Symbol (36 breit), der Zähler als Punkt.
fn view_pill(ui: &mut Ui, v: View, active: bool, badge: Option<(String, Color32)>, icons: bool, lang: Lang) -> Response {
    let font = FontId::proportional(13.0);
    let g = ui.painter().layout_no_wrap(v.label(lang).to_string(), font, Color32::PLACEHOLDER);
    let bg = badge.as_ref().map(|(b, c)| (ui.painter().layout_no_wrap(b.clone(), FontId::proportional(11.5), *c), *c));
    let w = if icons { 36.0 } else { g.size().x + 24.0 + bg.as_ref().map_or(0.0, |(b, _)| b.size().x + 10.0) };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::click());
    let (text_c, hover_bg) = (ui.visuals().text_color(), ui.visuals().widgets.hovered.bg_fill);
    let h = style::anim(ui.ctx(), resp.id.with("h"), resp.hovered(), style::D_FAST);
    let on = style::anim(ui.ctx(), resp.id.with("on"), active, style::D_BASE);
    let p = ui.painter();
    p.rect_filled(rect, 13.0, hover_bg.gamma_multiply(h * (1.0 - on)));
    p.rect_filled(rect, 13.0, style::ui().tab_active.gamma_multiply(on));
    let tc = style::mix(text_c.gamma_multiply(0.72), text_c, on.max(h * 0.6));
    if icons {
        paint_lucide(p, v.icon(), rect.center(), 16.0, tc);
        if let Some((_, c)) = &bg {
            p.circle_filled(Pos2::new(rect.right() - 7.0, rect.top() + 6.0), 3.5, *c);
        }
    } else {
        p.galley(Pos2::new(rect.min.x + 12.0, rect.center().y - g.size().y / 2.0), g.clone(), tc);
        if let Some((b, c)) = bg {
            let br = Rect::from_min_size(Pos2::new(rect.min.x + 12.0 + g.size().x + 6.0, rect.center().y - 9.0), Vec2::new(b.size().x + 8.0, 18.0));
            p.rect_filled(br, 9.0, c.gamma_multiply(0.18));
            p.galley(Pos2::new(br.min.x + 4.0, br.center().y - b.size().y / 2.0), b, c);
        }
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Speicheranzeige „GPU 13,5/16 GB ▬ RAM 22/96 GB ▬“ (Entscheidung 9); Klick öffnet „Modelle“.
fn meter_widget(ui: &mut Ui, s: &meter::Snap, numbers: bool, lang: Lang) -> Response {
    let parts = meter::parts(s, lang);
    let font = FontId::proportional(12.5);
    let meta = meta_col(ui);
    let bar_w = 60.0;
    let texts: Vec<_> = parts.iter().map(|p| ui.painter().layout_no_wrap(if numbers { p.label.clone() } else { p.kind.to_string() }, font.clone(), meta)).collect();
    let w: f32 = texts.iter().map(|g| g.size().x + bar_w + 22.0).sum::<f32>() + 8.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w.max(60.0), 26.0), Sense::click());
    let p = ui.painter();
    let h = style::anim(ui.ctx(), resp.id.with("h"), resp.hovered(), style::D_FAST);
    p.rect_filled(rect, 6.0, ui.visuals().widgets.inactive.bg_fill.gamma_multiply(0.5 + 0.5 * h));
    let mut x = rect.min.x + 10.0;
    for (part, g) in parts.iter().zip(texts) {
        let gw = g.size().x;
        p.galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, meta);
        x += gw + 6.0;
        let bar = Rect::from_min_size(Pos2::new(x, rect.center().y - 2.5), Vec2::new(bar_w, 5.0));
        p.rect_filled(bar, 2.5, ui.visuals().widgets.noninteractive.bg_stroke.color);
        let col = if part.share >= 0.9 { style::ui().warning } else { style::accent() };
        if part.share > 0.0 {
            p.rect_filled(Rect::from_min_size(bar.min, Vec2::new((bar_w * part.share).max(2.0), 5.0)), 2.5, col);
        }
        x += bar_w + 16.0;
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let mut tip: Vec<String> = parts.iter().map(|p| p.tip.clone()).collect();
    tip.push(lang.t("Klick: Ansicht „Modelle“", "Click: “Models” view").to_string());
    resp.on_hover_text(tip.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_keep_their_order_and_all_six_are_shown() {
        assert_eq!(View::shown(), View::ALL.to_vec(), "seit 3.10.0 auch Bilder und Galerie");
        assert_eq!(View::ALL.len(), 6, "Alt+1 … Alt+6 bleiben den sechs Ansichten zugeordnet");
        assert_eq!(View::Knowledge.step(true), View::Images);
        assert_eq!(View::Gallery.step(true), View::Chats, "ringsum");
        assert_eq!(View::Chats.step(false), View::Gallery);
        assert_eq!(View::Models.step(true), View::Prompts);
        for v in View::ALL {
            assert!(!v.label(Lang::En).is_empty() && !v.label(Lang::De).is_empty() && !v.key().is_empty());
        }
        assert_eq!(View::Knowledge.label(Lang::De), "Wissen");
    }

    #[test]
    fn next_and_previous_chat_wrap_around() {
        let ids = [3, 5, 9];
        assert_eq!(cycle(&ids, Some(5), true), Some(9));
        assert_eq!(cycle(&ids, Some(9), true), Some(3));
        assert_eq!(cycle(&ids, Some(3), false), Some(9));
        assert_eq!(cycle(&ids, None, true), Some(3));
        assert_eq!(cycle(&ids, Some(42), false), Some(9), "unbekannte Auswahl: vom Ende");
        assert_eq!(cycle(&[], Some(1), true), None);
    }

    #[test]
    fn the_pill_row_switches_to_icons_when_it_does_not_fit() {
        let labels = [40.0, 50.0, 55.0, 70.0];
        assert!(!icons_only(&labels, 500.0));
        assert!(icons_only(&labels, 300.0));
    }

    #[test]
    fn a_new_window_starts_in_the_same_view_and_is_independent() {
        let mut a = LocalAiUi { view: View::Models, chat: Some(7), filter: "x".into(), model: Some(("s".into(), "m".into())), ..LocalAiUi::default() };
        let b = a.for_new_window();
        assert_eq!((b.view, b.chat, b.model.clone()), (View::Models, Some(7), Some(("s".into(), "m".into()))));
        assert!(b.filter.is_empty(), "Filter gehört zum alten Fenster");
        a.view = View::Prompts;
        assert_eq!(b.view, View::Models, "danach unabhängig");
    }
}
