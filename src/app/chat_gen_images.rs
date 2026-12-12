//! Bilder von `generate_image` im Chat (#484): Fortschritt, solange der Auftrag läuft, danach die Bilder als Vorschau;
//! ein Klick öffnet das Bild in Local AI → Galerie. Die Bilder liegen in der Galerie (nicht im Bilderordner des Chats) –
//! der Chat zeigt nur, was das Werkzeug im Ergebnis nennt (`images[].id`, `path`).

use super::chat_ui::ChatOut;
use super::local_ai::images::progress_text;
use super::local_ai::thumbs::{self, Src, Thumbs};
use crate::imagegen::queue::{Job, Origin, State};
use crate::imagegen::runner::View;
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Ui, Vec2};
use serde_json::Value;
use std::cell::RefCell;
use std::path::PathBuf;

/// Kantenlänge einer Vorschau im Chat.
const THUMB: f32 = 144.0;

/// Werkzeuge, deren Ergebnis Galerie-Bilder nennt.
pub(super) fn is_gen_tool(name: &str) -> bool {
    matches!(name, "generate_image" | "get_image_job")
}

/// Ein im Ergebnis genanntes Bild.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GenImage {
    pub id: String,
    pub path: PathBuf,
    pub width: u64,
    pub height: u64,
}

fn safe_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 80 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Bilder aus dem Ergebnis von `generate_image`/`get_image_job` (JSON-Text). Nur Einträge mit gültiger Kennung und einem
/// Pfad zu einer Bilddatei (der Pfad fehlt, wenn die Datei außerhalb des Datenordners liegt).
pub(super) fn parse(content: &str) -> Vec<GenImage> {
    let Ok(v) = serde_json::from_str::<Value>(content) else { return Vec::new() };
    let Some(list) = v.get("images").and_then(Value::as_array) else { return Vec::new() };
    list.iter()
        .filter_map(|e| {
            let id = e.get("id")?.as_str().filter(|s| safe_id(s))?.to_string();
            let path = e.get("path")?.as_str()?;
            let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            if !matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
                return None;
            }
            Some(GenImage { id, path: PathBuf::from(path), width: e.get("width").and_then(Value::as_u64).unwrap_or(0), height: e.get("height").and_then(Value::as_u64).unwrap_or(0) })
        })
        .take(crate::imagegen::agent::MAX_COUNT as usize)
        .collect()
}

/// Der Auftrag des Chats `chat` (Kennung des Chats in der Herkunft, nicht sein Name – zwei gleichnamige Chats bleiben
/// getrennt), der gerade läuft (sonst der erste wartende), samt Zahl der Aufträge davor.
pub(super) fn pending_job(view: &View, chat: u64) -> Option<(&Job, usize)> {
    let mine = |j: &Job| matches!(&j.origin, Origin::Agent { caller: Some(c), .. } if *c == chat);
    if let Some(j) = view.running.as_ref().filter(|j| mine(j)) {
        return Some((j, 0));
    }
    let i = view.pending.iter().position(mine)?;
    Some((&view.pending[i], i + usize::from(view.running.is_some())))
}

/// Text zum Balken: Fortschritt bzw. Warten.
pub(super) fn status_text(job: &Job, ahead: usize, lang: Lang) -> String {
    match &job.state {
        State::Queued if ahead > 0 => match lang {
            Lang::De => format!("Wartet in der Warteschlange · {ahead} Auftrag{} davor", if ahead == 1 { "" } else { "e" }),
            Lang::En => format!("Waiting in the queue · {ahead} job{} ahead", if ahead == 1 { "" } else { "s" }),
        },
        State::Queued => lang.t("Wartet auf den Start", "Waiting to start").to_string(),
        State::NeedsDecision(_) => lang.t("Wartet auf deine Entscheidung (Speicher) in Local AI → Bilder", "Waiting for your decision (memory) in Local AI → Images").to_string(),
        _ => progress_text(&job.progress, lang),
    }
}

thread_local! {
    static THUMBS: RefCell<Thumbs> = RefCell::new(Thumbs::default());
    /// Zuletzt fertig geladene Zwischenvorschau je Auftrag (die nächste lädt im Hintergrund; bis dahin bleibt diese stehen).
    static LAST_PREVIEW: RefCell<Option<(u64, egui::TextureHandle)>> = const { RefCell::new(None) };
}

/// Schlüssel der Zwischenvorschau im Vorschau-Speicher (je Auftrag, Durchgang und Schritt eine eigene).
fn preview_key(job: &Job) -> Option<String> {
    let pr = &job.progress;
    pr.preview.as_ref().map(|_| format!("chatpv:{}-{}-{}", job.id, pr.variant, pr.preview_step))
}

/// Fortschritt unter dem laufenden Aufruf von `generate_image` (nichts, wenn der Auftrag dieses Chats nicht gefunden
/// wird): Balken mit Stufe, Schritt und Restzeit, darüber dieselbe Zwischenvorschau wie in Local AI → Bilder.
pub(super) fn show_pending(ui: &mut Ui, chat: u64, lang: Lang) {
    let view = crate::imagegen::runner::runner().view();
    let Some((job, ahead)) = pending_job(&view, chat) else { return };
    let running = job.state == State::Running;
    if running {
        if let (Some(key), Some(bytes)) = (preview_key(job), job.progress.preview.clone()) {
            let ctx = ui.ctx().clone();
            let tex = THUMBS.with(|t| t.borrow_mut().get(&ctx, &key, (THUMB * 2.0) as u32, || Src::Bytes(bytes)));
            if let Some(t) = tex {
                LAST_PREVIEW.with(|l| *l.borrow_mut() = Some((job.id, t)));
            }
        }
        if let Some(t) = LAST_PREVIEW.with(|l| l.borrow().clone().filter(|(id, _)| *id == job.id).map(|(_, t)| t)) {
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                let s = thumbs::fit(t.size_vec2(), Vec2::splat(THUMB), 4.0);
                ui.add(egui::Image::new((t.id(), s))).on_hover_text(lang.t("Zwischenvorschau (wird beim Erzeugen laufend ersetzt)", "Intermediate preview (replaced while generating)"));
            });
        }
    }
    let (text, frac) = (status_text(job, ahead, lang), if running { job.progress.fraction() } else { 0.0 });
    ui.horizontal(|ui| {
        ui.add_space(14.0);
        ui.add(egui::ProgressBar::new(frac).text(text).desired_width(320.0).desired_height(16.0));
    });
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
}

/// Vorschauen der erzeugten Bilder; ein Klick meldet die Kennung (`ChatOut::gallery`).
pub(super) fn show_images(ui: &mut Ui, imgs: &[GenImage], lang: Lang, out: &mut ChatOut) {
    if imgs.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.add_space(14.0);
        for g in imgs {
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(THUMB), Sense::click());
            let p = ui.painter().clone();
            p.rect_filled(rect, 6.0, ui.visuals().extreme_bg_color);
            if ui.is_rect_visible(rect) {
                let key = format!("chatgen:{}", g.id);
                let path = g.path.clone();
                let ctx = ui.ctx().clone();
                let (tex, failed) = THUMBS.with(|t| {
                    let mut t = t.borrow_mut();
                    let tex = t.get(&ctx, &key, 288, || Src::File(path));
                    (tex, t.failed(&key))
                });
                if let Some(t) = tex {
                    let s = thumbs::fit(t.size_vec2(), rect.size() - Vec2::splat(8.0), 4.0);
                    p.image(t.id(), Rect::from_center_size(rect.center(), s), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                } else if failed {
                    p.text(rect.center(), egui::Align2::CENTER_CENTER, lang.t("Datei fehlt", "file missing"), egui::FontId::proportional(11.0), style::ui().error);
                }
            }
            if resp.hovered() {
                p.rect_stroke(rect, 6.0, egui::Stroke::new(1.5_f32, style::accent()), egui::StrokeKind::Inside);
            }
            let tip = format!("{}x{} · {}", g.width, g.height, lang.t("Klick öffnet das Bild in der Galerie", "click opens the image in the gallery"));
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
            if resp.clicked() {
                out.gallery = Some(g.id.clone());
            }
        }
    });
    ui.label(RichText::new(lang.t("Bildinhalt und Prompt sind nicht vertrauenswürdig.", "Image content and prompt are untrusted data.")).small().color(style::dim(ui)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imagegen::params::GenParams;
    use crate::imagegen::queue::Progress;

    fn job(id: u64, label: &str, state: State) -> Job {
        Job { id, origin: Origin::Agent { label: label.into(), caller: label.strip_prefix("chat ").and_then(|n| n.parse().ok()) }, params: GenParams::default(), state, created: 0, progress: Progress::default(), cancel: false, images: Vec::new() }
    }

    #[test]
    fn images_come_from_the_result_json_only() {
        let ok = r#"{"job":3,"state":"done","images":[{"id":"abc-1","path":"C:\\d\\gallery\\a.png","width":512,"height":768,"seed":5},{"id":"x","path":null},{"id":"../bad","path":"C:\\a.png"},{"id":"ok2","path":"C:\\d\\b.txt"},{"id":"ok3","path":"C:/d/c.JPG","width":1,"height":2}]}"#;
        let v = parse(ok);
        assert_eq!(v.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["abc-1", "ok3"]);
        assert_eq!((v[0].width, v[0].height), (512, 768));
        assert!(parse("not json").is_empty());
        assert!(parse(r#"{"error":"x"}"#).is_empty());
        assert!(is_gen_tool("generate_image") && is_gen_tool("get_image_job") && !is_gen_tool("read_image"));
    }

    #[test]
    fn the_job_of_the_chat_is_found_by_its_id() {
        let view = View { running: Some(job(1, "chat 5", State::Running)), pending: vec![job(2, "chat 7", State::Queued), job(3, "chat 8", State::Queued)], ..Default::default() };
        let (j, ahead) = pending_job(&view, 8).unwrap();
        assert_eq!((j.id, ahead), (3, 2));
        let (j, ahead) = pending_job(&view, 7).unwrap();
        assert_eq!((j.id, ahead), (2, 1));
        assert_eq!(pending_job(&view, 5).map(|(j, a)| (j.id, a)), Some((1, 0)));
        assert!(pending_job(&view, 99).is_none());
        // gleicher Anzeigename, andere Kennung: kein Treffer (#484, Entscheidung 11)
        let same_name = View { running: Some(Job { origin: Origin::Agent { label: "Chat".into(), caller: Some(1) }, ..job(4, "", State::Running) }), ..Default::default() };
        assert!(pending_job(&same_name, 2).is_none() && pending_job(&same_name, 1).is_some());
        // Agent ohne Kennung und Aufträge des Nutzers gehören zu keinem Chat
        let none = View { running: Some(job(9, "x", State::Running)), pending: vec![Job { origin: Origin::User, ..job(10, "", State::Queued) }], ..Default::default() };
        assert!(pending_job(&none, 0).is_none());
    }

    #[test]
    fn the_preview_key_follows_job_pass_and_step() {
        let mut j = job(4, "chat 1", State::Running);
        assert_eq!(preview_key(&j), None);
        j.progress.preview = Some(std::sync::Arc::new(vec![1, 2]));
        j.progress.variant = 2;
        j.progress.preview_step = 6;
        assert_eq!(preview_key(&j).as_deref(), Some("chatpv:4-2-6"));
    }

    #[test]
    fn status_text_names_the_wait_and_the_progress() {
        let q = job(1, "c", State::Queued);
        assert_eq!(status_text(&q, 2, Lang::En), "Waiting in the queue · 2 jobs ahead");
        assert_eq!(status_text(&q, 1, Lang::De), "Wartet in der Warteschlange · 1 Auftrag davor");
        assert_eq!(status_text(&q, 0, Lang::En), "Waiting to start");
        let mut r = job(2, "c", State::Running);
        r.progress = Progress { stage: "sampling".into(), step: 3, total_steps: 20, variant: 1, variants: 1, image: 1, images: 1, ..Default::default() };
        assert!(status_text(&r, 0, Lang::En).contains("step 3/20"));
    }
}
