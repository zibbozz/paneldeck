//! Vorschaustufen und Kacheln für die Bildansicht (#522). Stufe 0 ist das Bild selbst, jede weitere halb so groß
//! (Mittelwert über 2×2 Pixel). Zum Zeichnen holt die Oberfläche nur die sichtbaren Kacheln der passenden Stufe –
//! so bleibt auch ein sehr großes Bild flüssig, und die Grafikkarte sieht nie mehr als ein paar Kacheln.

/// Seitenlänge einer Kachel (ohne Rand) in Pixeln.
pub const TILE: u32 = 1024;
/// Kleinste Stufe: ab dieser Größe (längere Seite) gibt es keine weitere Verkleinerung.
const MIN_SIDE: u32 = 256;

/// Eine Stufe: RGBA8, nicht vormultipliziert, Zeile für Zeile.
#[derive(Clone, Debug)]
pub struct Level {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Pyramid {
    pub levels: Vec<Level>,
}

/// Speicher für ein Bild dieser Größe samt Stufen (Bytes): 4 Byte je Pixel, Stufen = 1/3 dazu.
pub fn bytes_for(w: u32, h: u32) -> u64 {
    (u64::from(w) * u64::from(h) * 4) / 3 * 4 + 1024
}

impl Pyramid {
    /// Stufen bauen; `rgba` wird Stufe 0 (keine Kopie).
    pub fn build(w: u32, h: u32, rgba: Vec<u8>) -> Pyramid {
        debug_assert_eq!(rgba.len() as u64, u64::from(w) * u64::from(h) * 4);
        let mut levels = vec![Level { w, h, rgba }];
        while let Some(last) = levels.last() {
            if last.w.max(last.h) <= MIN_SIDE || last.w < 2 && last.h < 2 {
                break;
            }
            let next = halve(last);
            levels.push(next);
        }
        Pyramid { levels }
    }

    pub fn width(&self) -> u32 {
        self.levels[0].w
    }

    pub fn height(&self) -> u32 {
        self.levels[0].h
    }

    /// Stufe für diesen Maßstab (Bildschirmpixel je Bildpixel): die gröbste, die noch mindestens so fein aufgelöst ist
    /// wie der Bildschirm.
    pub fn level_for_scale(&self, scale: f32) -> usize {
        if !(scale > 0.0) || scale >= 1.0 {
            return 0;
        }
        let l = (1.0 / scale).log2().floor().max(0.0) as usize;
        l.min(self.levels.len() - 1)
    }

    /// Kacheln einer Stufe: (Spalten, Zeilen).
    pub fn grid(&self, level: usize) -> (u32, u32) {
        let l = &self.levels[level];
        (l.w.div_ceil(TILE), l.h.div_ceil(TILE))
    }

    /// Kachel `(tx, ty)` der Stufe mit einem Rand von `pad` Pixeln (aus den Nachbarn, am Bildrand wiederholt – gegen
    /// Nähte bei weicher Skalierung). Liefert Breite, Höhe und RGBA-Bytes der Kachel samt Rand.
    pub fn tile(&self, level: usize, tx: u32, ty: u32, pad: u32) -> (u32, u32, Vec<u8>) {
        let l = &self.levels[level];
        let x0 = tx * TILE;
        let y0 = ty * TILE;
        let w = TILE.min(l.w.saturating_sub(x0));
        let h = TILE.min(l.h.saturating_sub(y0));
        let (ow, oh) = (w + 2 * pad, h + 2 * pad);
        let mut out = vec![0u8; (ow as usize) * (oh as usize) * 4];
        for oy in 0..oh {
            let sy = (i64::from(y0) + i64::from(oy) - i64::from(pad)).clamp(0, i64::from(l.h) - 1) as usize;
            for ox in 0..ow {
                let sx = (i64::from(x0) + i64::from(ox) - i64::from(pad)).clamp(0, i64::from(l.w) - 1) as usize;
                let s = (sy * l.w as usize + sx) * 4;
                let d = ((oy as usize) * (ow as usize) + ox as usize) * 4;
                out[d..d + 4].copy_from_slice(&l.rgba[s..s + 4]);
            }
        }
        (ow, oh, out)
    }
}

fn halve(l: &Level) -> Level {
    let w = (l.w / 2).max(1);
    let h = (l.h / 2).max(1);
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h as usize {
        let y0 = (y * 2).min(l.h as usize - 1);
        let y1 = (y * 2 + 1).min(l.h as usize - 1);
        for x in 0..w as usize {
            let x0 = (x * 2).min(l.w as usize - 1);
            let x1 = (x * 2 + 1).min(l.w as usize - 1);
            for c in 0..4 {
                let p = |yy: usize, xx: usize| u32::from(l.rgba[(yy * l.w as usize + xx) * 4 + c]);
                rgba[(y * w as usize + x) * 4 + c] = ((p(y0, x0) + p(y0, x1) + p(y1, x0) + p(y1, x1) + 2) / 4) as u8;
            }
        }
    }
    Level { w, h, rgba }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, c: [u8; 4]) -> Vec<u8> {
        (0..w * h).flat_map(|_| c).collect()
    }

    #[test]
    fn levels_halve_until_small() {
        let p = Pyramid::build(2048, 1000, solid(2048, 1000, [10, 20, 30, 255]));
        let sizes: Vec<(u32, u32)> = p.levels.iter().map(|l| (l.w, l.h)).collect();
        assert_eq!(sizes[0], (2048, 1000));
        assert_eq!(sizes[1], (1024, 500));
        assert_eq!(*sizes.last().unwrap(), (256, 125));
        assert!(p.levels.iter().all(|l| l.rgba[..4] == [10, 20, 30, 255]));
    }

    #[test]
    fn level_choice_follows_scale() {
        let p = Pyramid::build(4096, 4096, solid(4096, 4096, [0, 0, 0, 255]));
        assert_eq!(p.level_for_scale(2.0), 0);
        assert_eq!(p.level_for_scale(1.0), 0);
        assert_eq!(p.level_for_scale(0.6), 0);
        assert_eq!(p.level_for_scale(0.5), 1);
        assert_eq!(p.level_for_scale(0.26), 1);
        assert_eq!(p.level_for_scale(0.25), 2);
        assert_eq!(p.level_for_scale(0.0001), p.levels.len() - 1);
    }

    #[test]
    fn tiles_cover_image_with_padding() {
        let mut data = solid(1500, 3, [0, 0, 0, 255]);
        // Spalte 1024 rot markieren
        for y in 0..3usize {
            let i = (y * 1500 + 1024) * 4;
            data[i] = 255;
        }
        let p = Pyramid::build(1500, 3, data);
        assert_eq!(p.grid(0), (2, 1));
        let (w, h, t) = p.tile(0, 1, 0, 1);
        assert_eq!((w, h), (476 + 2, 3 + 2));
        // Rand links = Spalte 1023 (schwarz), erste echte Spalte = 1024 (rot)
        assert_eq!(t[(1 * w as usize) * 4], 0);
        assert_eq!(t[(1 * w as usize + 1) * 4], 255);
        let (w0, _, t0) = p.tile(0, 0, 0, 1);
        assert_eq!(w0, 1024 + 2);
        // Rand rechts der ersten Kachel = Spalte 1024 (rot)
        assert_eq!(t0[(1 * w0 as usize + (w0 as usize - 1)) * 4], 255);
    }

    #[test]
    fn bytes_estimate_is_monotonic() {
        assert!(bytes_for(2000, 2000) > bytes_for(1000, 1000) * 3);
    }
}
