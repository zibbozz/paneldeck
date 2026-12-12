//! ControlNet (#484): Modell (Ordner `controlnet`, beim Start `--control-net`), Steuerbild und Stärke je Auftrag bzw. je
//! Stufe einer Kette. Vorverarbeitung: Canny ist eingebaut (Entscheidung zu #484) und läuft hier in Rust – sd.cpp hat
//! keinen eigenen Vorverarbeiter mehr. Pose, Tiefe usw. brauchen ein fertiges Steuerbild (das Bild selbst ist dann schon
//! die Pose- bzw. Tiefenkarte).
//!
//! Das Steuerbild geht als PNG (3 Kanäle, in der Größe des Auftrags) in der Anfrage an sd-server mit
//! (`control_image`, `control_strength`).

use serde::{Deserialize, Serialize};

/// Vorverarbeitung des Steuerbildes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Preprocess {
    /// Das Bild ist schon das Steuerbild (Pose, Tiefe, Kanten …).
    #[default]
    None,
    /// Canny-Kanten mit unterer und oberer Schwelle (0–255, wie in A1111: 100/200).
    Canny {
        #[serde(default = "canny_low")]
        low: u8,
        #[serde(default = "canny_high")]
        high: u8,
    },
}

fn canny_low() -> u8 {
    100
}

fn canny_high() -> u8 {
    200
}

impl Preprocess {
    pub fn as_str(self) -> &'static str {
        match self {
            Preprocess::None => "none",
            Preprocess::Canny { .. } => "canny",
        }
    }

    /// Aus dem Namen (`none`, `canny`), Canny mit den Standard-Schwellen.
    pub fn parse(s: &str) -> Option<Preprocess> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "none" => Some(Preprocess::None),
            "canny" => Some(Preprocess::Canny { low: canny_low(), high: canny_high() }),
            _ => None,
        }
    }
}

/// ControlNet eines Auftrags bzw. einer Stufe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Control {
    /// ControlNet-Modell: vollständiger Pfad (muss in einem Modellordner unter `controlnet` liegen).
    pub model: String,
    /// Steuerbild: vollständiger Pfad. In einer Kette darf es leer sein: dann ist das Bild der Stufe selbst die Vorlage
    /// (z. B. Canny-Kanten des Zwischenbildes beim Hires-Durchgang).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub image: String,
    /// Stärke 0–2 (sd.cpp `control_strength`, Standard 0.9).
    pub strength: f32,
    pub preprocess: Preprocess,
}

impl Default for Control {
    fn default() -> Self {
        Control { model: String::new(), image: String::new(), strength: 0.9, preprocess: Preprocess::None }
    }
}

impl Control {
    pub fn strength_ok(&self) -> bool {
        self.strength.is_finite() && (0.0..=2.0).contains(&self.strength)
    }

    /// Steuerbild fertig machen: vorverarbeiten, auf `w`×`h` bringen (Lanczos), als RGB-PNG.
    pub fn prepare(&self, img: &image::DynamicImage, w: u32, h: u32) -> Result<Vec<u8>, String> {
        let rgb = img.to_rgb8();
        let rgb = if rgb.dimensions() == (w, h) { rgb } else { image::imageops::resize(&rgb, w, h, image::imageops::FilterType::Lanczos3) };
        let out = match self.preprocess {
            Preprocess::None => rgb,
            Preprocess::Canny { low, high } => {
                let edges = canny(&image::DynamicImage::ImageRgb8(rgb).to_luma8(), low, high);
                image::DynamicImage::ImageLuma8(edges).to_rgb8()
            }
        };
        encode_png(&image::DynamicImage::ImageRgb8(out))
    }
}

/// Bild als PNG.
pub fn encode_png(img: &image::DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Canny-Kantenerkennung wie OpenCV `cv2.Canny` (das nutzt der Canny-Vorverarbeiter von A1111, darum wirken die Schwellen
/// 100/200 gleich): Sobel-Gradient 3×3 ohne vorheriges Weichzeichnen, L1-Betrag, Ausdünnen auf das Maximum quer zur
/// Kante, doppelte Schwelle und Nachverfolgung schwacher Kanten, die an starken hängen. Ergebnis: weiße Kanten (255) auf
/// Schwarz, gleiche Größe.
pub fn canny(src: &image::GrayImage, low: u8, high: u8) -> image::GrayImage {
    let (w, h) = src.dimensions();
    let (wi, hi) = (w as i64, h as i64);
    let mut out = image::GrayImage::new(w, h);
    if w < 3 || h < 3 {
        return out;
    }
    let (low, high) = (f32::from(low.min(high)), f32::from(high.max(low)));
    let at = |buf: &[f32], x: i64, y: i64| buf[(y.clamp(0, hi - 1) * wi + x.clamp(0, wi - 1)) as usize];
    let px: Vec<f32> = src.pixels().map(|p| f32::from(p.0[0])).collect();
    // 1. Sobel
    let mut mag = vec![0f32; px.len()];
    let mut dir = vec![0u8; px.len()];
    for y in 0..hi {
        for x in 0..wi {
            let g = |dx: i64, dy: i64| at(&px, x + dx, y + dy);
            let gx = (g(1, -1) + 2.0 * g(1, 0) + g(1, 1)) - (g(-1, -1) + 2.0 * g(-1, 0) + g(-1, 1));
            let gy = (g(-1, 1) + 2.0 * g(0, 1) + g(1, 1)) - (g(-1, -1) + 2.0 * g(0, -1) + g(1, -1));
            let i = (y * wi + x) as usize;
            // L1-Betrag wie OpenCV (ohne `L2gradient`)
            mag[i] = gx.abs() + gy.abs();
            // Richtung in vier Klassen: 0 = waagerecht, 1 = 45°, 2 = senkrecht, 3 = 135°
            let a = gy.atan2(gx).to_degrees().rem_euclid(180.0);
            dir[i] = if !(22.5..157.5).contains(&a) {
                0
            } else if a < 67.5 {
                1
            } else if a < 112.5 {
                2
            } else {
                3
            };
        }
    }
    // 2. Ausdünnen + 3. doppelte Schwelle (Rand bleibt schwarz)
    let mut state = vec![0u8; px.len()]; // 0 nichts, 1 schwach, 2 stark
    let mut stack: Vec<usize> = Vec::new();
    for y in 1..hi - 1 {
        for x in 1..wi - 1 {
            let i = (y * wi + x) as usize;
            let m = mag[i];
            if m < low {
                continue;
            }
            let (dx, dy) = match dir[i] {
                0 => (1, 0),
                1 => (1, 1),
                2 => (0, 1),
                _ => (-1, 1),
            };
            let a = mag[((y + dy) * wi + x + dx) as usize];
            let b = mag[((y - dy) * wi + x - dx) as usize];
            if m < a || m < b {
                continue;
            }
            if m >= high {
                state[i] = 2;
                stack.push(i);
            } else {
                state[i] = 1;
            }
        }
    }
    // 4. Hysterese: schwache Kanten, die an starken hängen, werden stark
    while let Some(i) = stack.pop() {
        let (x, y) = ((i as i64) % wi, (i as i64) / wi);
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= wi || ny >= hi {
                    continue;
                }
                let j = (ny * wi + nx) as usize;
                if state[j] == 1 {
                    state[j] = 2;
                    stack.push(j);
                }
            }
        }
    }
    for (i, p) in out.pixels_mut().enumerate() {
        if state[i] == 2 {
            p.0[0] = 255;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square() -> image::GrayImage {
        image::GrayImage::from_fn(64, 64, |x, y| image::Luma([if (16..48).contains(&x) && (16..48).contains(&y) { 230 } else { 20 }]))
    }

    #[test]
    fn canny_finds_the_outline_and_nothing_in_flat_areas() {
        let e = canny(&square(), 100, 200);
        let on = |x: u32, y: u32| e.get_pixel(x, y).0[0] == 255;
        // Kante des Quadrats (eine der beiden Spalten an der Grenze)
        assert!(on(15, 32) || on(16, 32), "linke Kante");
        assert!(on(32, 15) || on(32, 16), "obere Kante");
        assert!(on(47, 32) || on(48, 32), "rechte Kante");
        // flache Flächen ohne Kanten
        assert!(!on(32, 32) && !on(4, 4) && !on(60, 60));
        // dünn: in einer Zeile höchstens zwei Kantenpunkte je Seite
        let row: usize = (0..64).filter(|&x| on(x, 32)).count();
        assert!((2..=4).contains(&row), "{row}");
        // ganz flach = keine Kanten; winzig = leer statt Absturz
        assert!(canny(&image::GrayImage::from_pixel(32, 32, image::Luma([128])), 50, 100).pixels().all(|p| p.0[0] == 0));
        assert_eq!(canny(&image::GrayImage::new(2, 2), 1, 2).dimensions(), (2, 2));
        // vertauschte Schwellen werden sortiert
        assert_eq!(canny(&square(), 200, 100), e);
    }

    #[test]
    fn the_control_image_is_prepared_in_the_job_size_with_three_channels() {
        let src = image::DynamicImage::ImageLuma8(square());
        let c = Control { model: "m".into(), preprocess: Preprocess::Canny { low: 100, high: 200 }, ..Default::default() };
        let png = c.prepare(&src, 128, 96).unwrap();
        let img = image::load_from_memory(&png).unwrap();
        assert_eq!((img.width(), img.height(), img.color().channel_count()), (128, 96, 3));
        let plain = Control::default().prepare(&src, 64, 64).unwrap();
        assert_eq!(image::load_from_memory(&plain).unwrap().to_luma8().get_pixel(32, 32).0[0], 230, "ohne Vorverarbeitung unverändert");
        // Daten: Standard-Schwellen, Name
        assert_eq!(Preprocess::parse("Canny"), Some(Preprocess::Canny { low: 100, high: 200 }));
        assert_eq!(Preprocess::parse("depth"), None);
        let v: Control = serde_json::from_value(serde_json::json!({"model": "a", "preprocess": {"kind": "canny"}})).unwrap();
        assert_eq!((v.strength, v.preprocess), (0.9, Preprocess::Canny { low: 100, high: 200 }));
        assert!(Control { strength: 2.5, ..Default::default() }.strength_ok() == false);
    }
}
