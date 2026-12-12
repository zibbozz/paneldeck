//! Bildansicht im Editor (#522, 3.11.0): Bilder nur ansehen – zoomen, verschieben, drehen; nichts bearbeiten, nichts
//! speichern. Dieser Teil kennt kein egui (die Oberfläche steht in `app/editor_ui/image_tab.rs`) und liest eine Datei
//! im Hintergrund in eine [`Loaded`]-Ansicht.
//!
//! * **Erkennung:** der Inhalt (magische Bytes) entscheidet, die Endung ist nur ein Hinweis ([`sniff`]); Formate ohne
//!   eindeutige Kennung (BMP, ICO, TGA, PNM) brauchen zusätzlich die passende Endung. Unbekannt oder kaputt = Fehler
//!   mit Angebot *Als Text öffnen* ([`Error::offer_text`]).
//! * **Formate** (alle in reinem Rust): PNG, JPEG, GIF, WebP, BMP, ICO/CUR, TIFF, TGA, QOI, PNM, DDS (BC1–3), HDR,
//!   OpenEXR und SVG (resvg, nur eingebettete `data:`-Bilder, keine Skripte, kein Netz). Nicht: AVIF, HEIC, PSD, RAW.
//! * **Animation:** GIF, APNG, animiertes WebP ([`Content::Anim`]). **Mehrere Bilder in einer Datei:** TIFF-Seiten und
//!   ICO-Größen ([`Loaded::pages`]).
//! * **Große Bilder:** Vorschaustufen und Kacheln ([`pyramid`]), Laden im Hintergrund, einstellbare Speichergrenze
//!   ([`default_memory_limit`]); wird sie überschritten, nennt der Fehler die nötige Größe ([`Error::TooBig`]).
//! * **Infos:** Größe, Format, EXIF ([`meta`]), Bild-KI-Parameter aus PNG-Textblöcken; GPS nur auf Klick.

pub mod decode;
pub mod meta;
pub mod pyramid;
pub mod svg;

use std::path::Path;
use std::sync::Arc;

pub use pyramid::Pyramid;

/// Bekannte Bildformate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Png,
    Jpeg,
    Gif,
    WebP,
    Bmp,
    Ico,
    Tiff,
    Tga,
    Qoi,
    Pnm,
    Dds,
    Hdr,
    Exr,
    Svg,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Png => "PNG",
            Format::Jpeg => "JPEG",
            Format::Gif => "GIF",
            Format::WebP => "WebP",
            Format::Bmp => "BMP",
            Format::Ico => "ICO",
            Format::Tiff => "TIFF",
            Format::Tga => "TGA",
            Format::Qoi => "QOI",
            Format::Pnm => "PNM",
            Format::Dds => "DDS",
            Format::Hdr => "HDR",
            Format::Exr => "OpenEXR",
            Format::Svg => "SVG",
        }
    }

    /// Format für den Dekoder der `image`-Crate (nicht für SVG).
    pub fn image_format(self) -> Option<image::ImageFormat> {
        use image::ImageFormat as F;
        Some(match self {
            Format::Png => F::Png,
            Format::Jpeg => F::Jpeg,
            Format::Gif => F::Gif,
            Format::WebP => F::WebP,
            Format::Bmp => F::Bmp,
            Format::Ico => F::Ico,
            Format::Tiff => F::Tiff,
            Format::Tga => F::Tga,
            Format::Qoi => F::Qoi,
            Format::Pnm => F::Pnm,
            Format::Dds => F::Dds,
            Format::Hdr => F::Hdr,
            Format::Exr => F::OpenExr,
            Format::Svg => return None,
        })
    }
}

/// Dateiendungen, die als Bild geöffnet werden (Öffnen-Dialog, Dateibaum). Die Erkennung selbst geht nach dem Inhalt.
pub const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "jfif", "gif", "webp", "bmp", "ico", "cur", "tif", "tiff", "tga", "qoi", "pbm", "pgm", "ppm", "pnm", "pam", "dds", "hdr", "exr", "svg", "apng"];

/// Größte Datei, die gelesen wird (Schutz vor Unsinn; das Bild selbst begrenzt die Speichergrenze).
pub const MAX_FILE_BYTES: u64 = 2 << 30;

/// Hat der Pfad eine Bild-Endung (nur ein Hinweis, z. B. für den Dateibaum)?
pub fn has_image_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

fn ext_of(path: Option<&Path>) -> String {
    path.and_then(|p| p.extension()).and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default()
}

/// Format nach dem Inhalt der ersten Bytes (`head`, am besten ≥ 4 KB) und der Endung als Hinweis.
pub fn sniff(head: &[u8], path: Option<&Path>) -> Option<Format> {
    let ext = ext_of(path);
    let ext = ext.as_str();
    let starts = |m: &[u8]| head.starts_with(m);
    if starts(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some(Format::Png);
    }
    if starts(&[0xFF, 0xD8, 0xFF]) {
        return Some(Format::Jpeg);
    }
    if starts(b"GIF87a") || starts(b"GIF89a") {
        return Some(Format::Gif);
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some(Format::WebP);
    }
    if starts(b"qoif") {
        return Some(Format::Qoi);
    }
    if starts(b"DDS ") {
        return Some(Format::Dds);
    }
    if starts(b"#?RADIANCE") || starts(b"#?RGBE") {
        return Some(Format::Hdr);
    }
    if starts(&[0x76, 0x2F, 0x31, 0x01]) {
        return Some(Format::Exr);
    }
    if starts(b"II*\0") || starts(b"MM\0*") || starts(b"II+\0") || starts(b"MM\0+") {
        return Some(Format::Tiff);
    }
    // BMP: „BM“ allein ist zu schwach – die Größe des DIB-Kopfs prüfen.
    if starts(b"BM") && head.len() >= 18 {
        let dib = u32::from_le_bytes([head[14], head[15], head[16], head[17]]);
        if matches!(dib, 12 | 16 | 40 | 52 | 56 | 64 | 108 | 124) {
            return Some(Format::Bmp);
        }
    }
    // ICO/CUR: Kopf 00 00 01|02 00, Anzahl > 0, plausible Verzeichniseinträge; zusätzlich Endung.
    if head.len() >= 6 && head[0] == 0 && head[1] == 0 && (head[2] == 1 || head[2] == 2) && head[3] == 0 && u16::from_le_bytes([head[4], head[5]]) > 0 && matches!(ext, "ico" | "cur") {
        return Some(Format::Ico);
    }
    // PNM: P1–P7 und Leerraum, nur mit passender Endung (sonst wäre jeder Text mit „P4 …“ ein Bild).
    if head.len() >= 3 && head[0] == b'P' && (b'1'..=b'7').contains(&head[1]) && head[2].is_ascii_whitespace() && matches!(ext, "pbm" | "pgm" | "ppm" | "pnm" | "pam") {
        return Some(Format::Pnm);
    }
    // TGA hat keine Kennung am Anfang: nur über die Endung (die Prüfung des Kopfs macht der Dekoder).
    if ext == "tga" && head.len() >= 18 {
        return Some(Format::Tga);
    }
    if looks_like_svg(head) {
        return Some(Format::Svg);
    }
    None
}

/// Beginnt der Text wie ein SVG-Dokument (`<svg` nach optionalem BOM, Prolog, Doctype und Kommentaren)?
fn looks_like_svg(head: &[u8]) -> bool {
    let h = if head.starts_with(&[0xEF, 0xBB, 0xBF]) { &head[3..] } else { head };
    let h = &h[..h.len().min(4096)];
    let s = String::from_utf8_lossy(h);
    let t = s.trim_start();
    if !t.starts_with('<') {
        return false;
    }
    // Erstes Element nach Prolog/Kommentaren/Doctype suchen.
    let mut rest = t;
    loop {
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix("<?") {
            match r.find("?>") {
                Some(i) => rest = &r[i + 2..],
                None => return false,
            }
        } else if let Some(r) = rest.strip_prefix("<!--") {
            match r.find("-->") {
                Some(i) => rest = &r[i + 3..],
                None => return false,
            }
        } else if rest.len() >= 9 && rest[..9].eq_ignore_ascii_case("<!doctype") {
            match rest.find('>') {
                // Doctype mit innerem Teil `[ … ]` kommt bei SVG kaum vor; wer ihn hat, wird als Text gezeigt.
                Some(i) if !rest[..i].contains('[') => rest = &rest[i + 1..],
                _ => return false,
            }
        } else {
            break;
        }
    }
    let r = rest.trim_start();
    r.len() >= 4 && r[..4].eq_ignore_ascii_case("<svg") && r[4..].chars().next().is_none_or(|c| c.is_whitespace() || c == '>' || c == '/')
}

/// Format einer Datei nach ihrem Inhalt (liest nur die ersten Bytes). Nur lokale Pfade: bei Netzwerk-, UNC- und WSL-Pfaden
/// (das könnte die WSL-VM starten oder hängen) wird nichts gelesen (`None`).
pub fn sniff_path(path: &Path) -> Option<Format> {
    use std::io::Read;
    let s = path.to_string_lossy();
    if crate::pathfmt::is_remote(&s) || crate::wsl::is_wsl_unc(&s) || s.starts_with("\\\\") {
        return None;
    }
    let mut head = vec![0u8; 8192];
    let mut f = std::fs::File::open(path).ok()?;
    let n = f.read(&mut head).ok()?;
    head.truncate(n);
    sniff(&head, Some(path))
}

/// Was `editor_open` über ein Bild sagt, ohne es ganz zu laden: Format, Größe (Pixel; bei SVG 0) und Dateigröße.
#[derive(Clone, Debug, PartialEq)]
pub struct Probe {
    pub format: Format,
    pub width: u32,
    pub height: u32,
    pub file_bytes: u64,
}

/// Kopf einer Bilddatei lesen (Format und Größe). Blockiert kurz; liest nie das ganze Bild.
pub fn probe(path: &Path) -> Result<Probe, Error> {
    use image::ImageDecoder;
    let meta = std::fs::metadata(path).map_err(|e| Error::Io(e.to_string()))?;
    let format = sniff_path(path).ok_or(Error::Unsupported)?;
    let (width, height) = match format.image_format() {
        None => (0, 0),
        Some(fmt) => {
            let f = std::fs::File::open(path).map_err(|e| Error::Io(e.to_string()))?;
            let mut r = image::ImageReader::with_format(std::io::BufReader::new(f), fmt);
            r.no_limits();
            match r.into_decoder() {
                Ok(d) => d.dimensions(),
                // ICO/TIFF mit Besonderheiten: Größe bleibt unbekannt, das Bild öffnet trotzdem (oder zeigt den Fehler).
                Err(_) => (0, 0),
            }
        }
    };
    Ok(Probe { format, width, height, file_bytes: meta.len() })
}

/// Fehler beim Öffnen. Texte für Menschen kommen aus [`Error::text`].
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// Kein bekanntes Bildformat.
    Unsupported,
    /// Gehört einem Format an, ist aber kaputt oder wird nicht unterstützt (z. B. DDS BC7).
    Broken(String),
    /// Zu groß für die Speichergrenze: nötig, Grenze (Bytes).
    TooBig { need: u64, limit: u64 },
    /// Datei nicht lesbar.
    Io(String),
}

impl Error {
    /// Soll die Oberfläche *Als Text öffnen* anbieten?
    pub fn offer_text(&self) -> bool {
        matches!(self, Error::Unsupported | Error::Broken(_))
    }

    pub fn text(&self, lang: crate::state::Lang) -> String {
        match self {
            Error::Unsupported => lang.t("Kein bekanntes Bildformat.", "Not a known image format.").to_string(),
            Error::Broken(e) => format!("{} {e}", lang.t("Das Bild lässt sich nicht lesen:", "The image cannot be read:")),
            Error::TooBig { need, limit } => match lang {
                crate::state::Lang::De => format!("Das Bild braucht etwa {} MB, die Speichergrenze steht auf {} MB (Einstellungen → Editor → Bildansicht).", need >> 20, limit >> 20),
                crate::state::Lang::En => format!("The image needs about {} MB, the memory limit is {} MB (Settings → Editor → Image view).", need >> 20, limit >> 20),
            },
            Error::Io(e) => e.clone(),
        }
    }
}

/// Standard der Speichergrenze für ein Bild: das Kleinere von 1 GB und 25 % des Arbeitsspeichers (Bytes).
pub fn default_memory_limit() -> u64 {
    let ram = crate::llm::llamacpp::memory::total_ram().unwrap_or(4 << 30);
    (1u64 << 30).min(ram / 4).max(128 << 20)
}

/// Ein Einzelbild einer Animation.
#[derive(Clone, Debug)]
pub struct Frame {
    pub rgba: Arc<Vec<u8>>,
    /// Anzeigedauer in Millisekunden (nie 0).
    pub delay_ms: u32,
}

/// Ein Eintrag der Seitenleiste (TIFF-Seite, ICO-Größe).
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub label: String,
    pub w: u32,
    pub h: u32,
}

/// Was gezeigt wird.
pub enum Content {
    /// Einzelbild mit Stufen.
    Still(Arc<Pyramid>),
    /// Animation (alle Einzelbilder gleich groß).
    Anim {
        w: u32,
        h: u32,
        frames: Vec<Frame>,
        /// Nach der Speichergrenze abgeschnitten?
        truncated: bool,
    },
    /// Bild mit Fließkommawerten (HDR, OpenEXR); die Belichtung ist nur eine Ansicht.
    Hdr(Arc<HdrImage>),
    /// Vektorbild: wird im Maßstab der Ansicht neu gezeichnet.
    Svg(Arc<svg::SvgDoc>),
}

/// RGBA als Fließkommazahlen (linear).
pub struct HdrImage {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<f32>,
}

/// Angaben zum Bild für Infoleiste und Infofenster.
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub w: u32,
    pub h: u32,
    pub format: &'static str,
    /// Dateigröße in Bytes.
    pub file_bytes: u64,
    /// Farbart („RGB 8 Bit“, „Graustufen 16 Bit“ …), leer = unbekannt.
    pub color: String,
    /// EXIF-Felder (Name, Wert) ohne GPS.
    pub exif: Vec<(String, String)>,
    /// GPS-Position als Text – wird nur auf Klick gezeigt und nie an Agenten gegeben.
    pub gps: Option<String>,
    /// Textblöcke des Bildes (PNG: Bild-KI-Parameter u. a.), Name → Text.
    pub texts: Vec<(String, String)>,
    /// Hinweise des Ladens (z. B. „Animation abgeschnitten“).
    pub notes: Vec<String>,
}

/// Ergebnis des Ladens.
pub struct Loaded {
    pub format: Format,
    pub info: Info,
    pub pages: Vec<Page>,
    pub page: usize,
    pub content: Content,
}

/// Datei lesen und öffnen. `page`: gewünschte Seite (TIFF-Seite/ICO-Größe; ab 0), `memory`: Speichergrenze in Bytes.
/// Blockiert – im Hilfsthread aufrufen.
pub fn open(path: &Path, page: usize, memory: u64) -> Result<Loaded, Error> {
    let meta = std::fs::metadata(path).map_err(|e| Error::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(Error::Io(crate::state::t("Keine Datei.", "Not a file.").to_string()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(Error::TooBig { need: meta.len(), limit: MAX_FILE_BYTES });
    }
    let bytes = std::fs::read(path).map_err(|e| Error::Io(e.to_string()))?;
    open_bytes(&bytes, Some(path), page, memory)
}

/// Wie [`open`] für Bytes im Speicher (Tests, Agenten).
pub fn open_bytes(bytes: &[u8], path: Option<&Path>, page: usize, memory: u64) -> Result<Loaded, Error> {
    let format = sniff(&bytes[..bytes.len().min(8192)], path).ok_or(Error::Unsupported)?;
    let mut loaded = if format == Format::Svg { svg::open(bytes, memory)? } else { decode::open(bytes, format, page, memory)? };
    loaded.info.file_bytes = bytes.len() as u64;
    loaded.info.format = format.name();
    meta::fill(&mut loaded.info, bytes, format);
    Ok(loaded)
}

/// Verkleinertes Bild (längere Seite höchstens `max_side`, nie vergrößert) als RGBA8 – für Bilder in der
/// Markdown-Ansicht (#526). Animationen: erstes Einzelbild; HDR/OpenEXR: Belichtung 0; SVG: neu gezeichnet. Blockiert.
pub fn thumbnail(path: &Path, max_side: u32, memory: u64) -> Result<(u32, u32, Vec<u8>), Error> {
    let l = open(path, 0, memory)?;
    let max_side = max_side.max(1);
    let from_pyramid = |p: &Pyramid| -> (u32, u32, Vec<u8>) {
        // Gröbste Stufe, die noch mindestens `max_side` groß ist (dann verkleinern); ist das Bild kleiner: Stufe 0.
        let lv = p.levels.iter().rev().find(|l| l.w.max(l.h) >= max_side).unwrap_or(&p.levels[0]);
        shrink(lv.w, lv.h, &lv.rgba, max_side)
    };
    Ok(match &l.content {
        Content::Still(p) => from_pyramid(p),
        Content::Hdr(h) => from_pyramid(&decode::render_hdr(h, 0.0)),
        Content::Anim { w, h, frames, .. } => match frames.first() {
            Some(f) => shrink(*w, *h, &f.rgba, max_side),
            None => return Err(Error::Unsupported),
        },
        Content::Svg(d) => {
            let (sw, sh) = d.size();
            let scale = (max_side as f32 / sw.max(sh).max(1.0)).min(1.0);
            let (w, h, rgba, _) = d.render(scale, max_side, memory)?;
            (w, h, rgba)
        }
    })
}

/// RGBA auf höchstens `max_side` (längere Seite) verkleinern; kleinere Bilder bleiben, wie sie sind.
fn shrink(w: u32, h: u32, rgba: &[u8], max_side: u32) -> (u32, u32, Vec<u8>) {
    if w.max(h) <= max_side {
        return (w, h, rgba.to_vec());
    }
    let k = max_side as f32 / w.max(h) as f32;
    let (nw, nh) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
    match image::RgbaImage::from_raw(w, h, rgba.to_vec()) {
        Some(img) => {
            let s = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
            (nw, nh, s.into_raw())
        }
        None => (w, h, rgba.to_vec()),
    }
}

#[cfg(test)]
mod tests;
