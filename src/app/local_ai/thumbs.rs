//! Vorschaubilder für Local AI → Bilder und Galerie (#483): PNG/JPEG im Hilfsfaden dekodieren und verkleinern, als
//! Textur zwischenspeichern. Die Oberfläche wartet nie: `get` liefert `None`, solange ein Bild noch geladen wird.

use eframe::egui;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Höchstens so viele Bilder gleichzeitig im Hilfsfaden.
const PARALLEL: usize = 4;
/// Ab so vielen Texturen werden lange nicht gezeigte vergessen.
const KEEP: usize = 300;

/// Woher ein Bild kommt.
pub(crate) enum Src {
    File(PathBuf),
    Bytes(Arc<Vec<u8>>),
}

enum Slot {
    Loading,
    Ready(egui::TextureHandle),
    Failed,
}

type Done = Arc<Mutex<Vec<(String, Option<egui::ColorImage>)>>>;

#[derive(Default)]
pub(crate) struct Thumbs {
    map: HashMap<String, (Slot, u64)>,
    done: Done,
    busy: Arc<AtomicUsize>,
    frame: u64,
}

/// Bild dekodieren und auf höchstens `max` Pixel (längere Seite) verkleinern.
pub(crate) fn decode(src: &Src, max: u32) -> Option<egui::ColorImage> {
    let img = match src {
        Src::File(p) => image::open(p).ok()?,
        Src::Bytes(b) => image::load_from_memory(b).ok()?,
    };
    let img = if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img };
    let rgba = img.to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}

impl Thumbs {
    /// Fertige Bilder übernehmen (einmal je Bild).
    fn collect(&mut self, ctx: &egui::Context) {
        let done = std::mem::take(&mut *self.done.lock().unwrap_or_else(|e| e.into_inner()));
        for (key, img) in done {
            let slot = match img {
                Some(img) => Slot::Ready(ctx.load_texture(format!("imggen-{key}"), img, egui::TextureOptions::LINEAR)),
                None => Slot::Failed,
            };
            self.map.insert(key, (slot, self.frame));
        }
        if self.map.len() > KEEP {
            let cut = self.frame.saturating_sub(120);
            self.map.retain(|_, (s, used)| matches!(s, Slot::Loading) || *used >= cut);
        }
    }

    /// Textur zu `key`; beim ersten Mal wird `src()` im Hilfsfaden geladen. `None` = lädt noch oder fehlgeschlagen.
    pub(crate) fn get(&mut self, ctx: &egui::Context, key: &str, max: u32, src: impl FnOnce() -> Src) -> Option<egui::TextureHandle> {
        self.frame = ctx.cumulative_pass_nr();
        self.collect(ctx);
        let frame = self.frame;
        if let Some((slot, used)) = self.map.get_mut(key) {
            *used = frame;
            return match slot {
                Slot::Ready(t) => Some(t.clone()),
                _ => None,
            };
        }
        if self.busy.load(Ordering::SeqCst) >= PARALLEL {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
            return None;
        }
        self.map.insert(key.to_string(), (Slot::Loading, frame));
        self.busy.fetch_add(1, Ordering::SeqCst);
        let (done, busy, ctx2, key2, src) = (self.done.clone(), self.busy.clone(), ctx.clone(), key.to_string(), src());
        let spawned = std::thread::Builder::new().name("imggen-thumb".into()).spawn(move || {
            let img = decode(&src, max);
            done.lock().unwrap_or_else(|e| e.into_inner()).push((key2, img));
            busy.fetch_sub(1, Ordering::SeqCst);
            ctx2.request_repaint();
        });
        if spawned.is_err() {
            self.busy.fetch_sub(1, Ordering::SeqCst);
            self.map.insert(key.to_string(), (Slot::Failed, frame));
        }
        None
    }

    /// Ist das Bild nicht lesbar?
    pub(crate) fn failed(&self, key: &str) -> bool {
        matches!(self.map.get(key), Some((Slot::Failed, _)))
    }

    /// Eintrag vergessen (Datei geändert oder gelöscht).
    pub(crate) fn forget_prefix(&mut self, prefix: &str) {
        self.map.retain(|k, (s, _)| matches!(s, Slot::Loading) || !k.starts_with(prefix));
    }
}

/// Größe, in die ein Bild der Größe `img` in `room` passt (Seitenverhältnis bleibt, nie größer als 1:1 × `zoom`).
pub(crate) fn fit(img: egui::Vec2, room: egui::Vec2, zoom: f32) -> egui::Vec2 {
    if img.x <= 0.0 || img.y <= 0.0 {
        return egui::Vec2::ZERO;
    }
    let s = (room.x / img.x).min(room.y / img.y).min(zoom).max(0.0);
    img * s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_fit_into_their_room() {
        assert_eq!(fit(egui::vec2(1024.0, 512.0), egui::vec2(512.0, 512.0), 1.0), egui::vec2(512.0, 256.0));
        assert_eq!(fit(egui::vec2(100.0, 100.0), egui::vec2(512.0, 512.0), 1.0), egui::vec2(100.0, 100.0), "nie vergrößert");
        assert_eq!(fit(egui::vec2(100.0, 100.0), egui::vec2(512.0, 300.0), 4.0), egui::vec2(300.0, 300.0));
        assert_eq!(fit(egui::vec2(0.0, 10.0), egui::vec2(10.0, 10.0), 1.0), egui::Vec2::ZERO);
    }

    #[test]
    fn decoding_shrinks_large_images() {
        let mut png = Vec::new();
        let img = image::RgbaImage::from_pixel(64, 32, image::Rgba([10, 20, 30, 255]));
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap_or_default();
        let c = decode(&Src::Bytes(Arc::new(png)), 16).expect("PNG lesbar");
        assert_eq!(c.size, [16, 8]);
        assert!(decode(&Src::Bytes(Arc::new(vec![1, 2, 3])), 16).is_none());
    }
}
