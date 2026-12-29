//! OCR (Entscheidungen A und J): durchsuchbares PDF mit unsichtbarer Textebene, optional .txt/.md. Seiten mit Text
//! werden übersprungen (Option „neu erkennen“).
//!
//! **Engines** über eine Schnittstelle ([`OcrEngine`]):
//! - **Tesseract**, wenn im System installiert (Suchpfad bzw. Standardordner unter Windows) – wird nie geladen.
//! - **ocrs** (reines Rust, eingebaut): braucht zwei Modelle (zusammen ≈ 12 MB), die nur nach Klick geladen werden
//!   ([`super::ocr_models`], gepinnt per Adresse, Größe und SHA-256). *Automatisch* nimmt ocrs, wenn die Modelle da
//!   sind, sonst Tesseract.
//!
//! **Seitenbild:** Ist eine Seite ein reiner Scan (ein Bild, kein Text), wird das eingebettete Bild direkt erkannt
//! (ohne PDFium, Koordinaten über die Bildmatrix). Sonst rendert PDFium die Seite (300 dpi).
//! **Textebene:** je Wort ein Textobjekt im Render-Modus 3 (unsichtbar), Größe aus der Wortbox, Breite über `Tz`,
//! eingebettete Schrift mit `ToUnicode` – Suchen und Kopieren liefern den erkannten Text.

use super::compress::{image_draws, page_resources, Matrix};
use super::font::{hex, Face, PdfFont};
use super::render::PageRenderer;
use super::{tr, Result, ToolError};
use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Ein erkanntes Wort in Bildpunkten (Ursprung oben links).
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Eine erkannte Zeile.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OcrLine {
    pub words: Vec<Word>,
}

impl OcrLine {
    pub fn text(&self) -> String {
        self.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
    }
}

/// Eine OCR-Engine.
pub trait OcrEngine {
    fn name(&self) -> String;
    fn recognize(&mut self, img: &image::DynamicImage) -> Result<Vec<OcrLine>>;
}

/// Engine-Wahl.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum EngineChoice {
    /// ocrs, wenn die Modelle da sind, sonst Tesseract.
    Auto,
    Ocrs,
    Tesseract,
}

/// Zusätzliche Textausgabe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum TextOut {
    None,
    Txt,
    Md,
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct OcrOpts {
    pub engine: EngineChoice,
    /// Tesseract-Sprachen, z. B. `deu+eng`.
    pub languages: String,
    /// Auch Seiten mit Text neu erkennen.
    pub force: bool,
    /// Auflösung beim Rendern.
    pub dpi: u32,
    /// Seitenbereich, leer = alle.
    pub pages: String,
    pub text_out: TextOut,
    /// Ordner der ocrs-Modelle (`<Modellordner>/ocr`); `None` = ocrs nicht verfügbar.
    pub models_dir: Option<PathBuf>,
}

impl Default for OcrOpts {
    fn default() -> Self {
        OcrOpts { engine: EngineChoice::Auto, languages: "deu+eng".into(), force: false, dpi: 300, pages: String::new(), text_out: TextOut::None, models_dir: None }
    }
}

/// Ergebnis.
pub struct OcrResult {
    pub pdf: Vec<u8>,
    /// Erkannter Text je bearbeiteter Seite (Seite, Zeilen).
    pub text: Vec<(usize, Vec<String>)>,
    pub recognized: usize,
    pub skipped: usize,
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- Tesseract

/// Tesseract im System suchen (Suchpfad, unter Windows auch die Standardordner). Liefert einen absoluten Pfad.
pub fn find_tesseract() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "tesseract.exe" } else { "tesseract" };
    // macOS: the login shell's PATH (Tesseract from Homebrew), `login_env`.
    for dir in std::env::split_paths(&crate::login_env::path()) {
        let p = dir.join(exe);
        if p.is_absolute() && p.is_file() {
            return Some(p);
        }
    }
    let mut known: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(d) = std::env::var_os(var) {
                known.push(PathBuf::from(&d).join("Tesseract-OCR").join(exe));
                known.push(PathBuf::from(d).join("Programs").join("Tesseract-OCR").join(exe));
            }
        }
    } else {
        known.extend(["/usr/bin/tesseract", "/usr/local/bin/tesseract", "/opt/homebrew/bin/tesseract"].map(PathBuf::from));
    }
    known.into_iter().find(|p| p.is_file())
}

/// Nur harmlose Sprachkürzel (`deu+eng`), damit nichts als Argument eingeschleust wird.
pub fn valid_languages(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '+') && !s.starts_with('+')
}

/// Tesseract als externes Programm (TSV-Ausgabe).
pub struct Tesseract {
    pub exe: PathBuf,
    pub languages: String,
}

impl OcrEngine for Tesseract {
    fn name(&self) -> String {
        "Tesseract".into()
    }

    fn recognize(&mut self, img: &image::DynamicImage) -> Result<Vec<OcrLine>> {
        if !valid_languages(&self.languages) {
            return super::err("Ungültige Sprachangabe", "Invalid language list");
        }
        let dir = temp_dir()?;
        let input = dir.join("page.png");
        let r = (|| {
            img.save_with_format(&input, image::ImageFormat::Png).map_err(|e| ToolError(e.to_string()))?;
            let mut cmd = std::process::Command::new(&self.exe);
            cmd.arg(&input).arg("stdout").arg("-l").arg(&self.languages).arg("--psm").arg("3").arg("tsv");
            cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
            crate::platform::process::hide_window(&mut cmd);
            let out = run_with_timeout(cmd, Duration::from_secs(300))?;
            Ok(parse_tsv(&String::from_utf8_lossy(&out)))
        })();
        let _ = std::fs::remove_dir_all(&dir);
        r
    }
}

fn temp_dir() -> Result<PathBuf> {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    let name: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let d = std::env::temp_dir().join(format!("paneldeck-ocr-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).map_err(|e| ToolError(e.to_string()))?;
    Ok(d)
}

fn run_with_timeout(mut cmd: std::process::Command, limit: Duration) -> Result<Vec<u8>> {
    let mut child = cmd.spawn().map_err(|e| ToolError(format!("Tesseract: {e}")))?;
    let mut stdout = child.stdout.take().ok_or_else(|| ToolError("Tesseract: no output".into()))?;
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut v = Vec::new();
        let _ = (&mut stdout).take(64 << 20).read_to_end(&mut v);
        v
    });
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return super::err("Tesseract brauchte zu lange", "Tesseract took too long");
            }
        }
    }
    reader.join().map_err(|_| ToolError("Tesseract: reader".into()))
}

/// TSV-Ausgabe von Tesseract in Zeilen (Stufe 5 = Wort; gruppiert nach Block/Absatz/Zeile).
pub fn parse_tsv(tsv: &str) -> Vec<OcrLine> {
    let mut lines: Vec<((i64, i64, i64), OcrLine)> = Vec::new();
    for row in tsv.lines().skip(1) {
        let c: Vec<&str> = row.split('\t').collect();
        if c.len() < 12 || c[0] != "5" {
            continue;
        }
        let num = |i: usize| c[i].trim().parse::<f32>().unwrap_or(0.0);
        let text = c[11..].join("\t").trim().to_string();
        if text.is_empty() {
            continue;
        }
        let key = (num(2) as i64, num(3) as i64, num(4) as i64);
        let w = Word { text, left: num(6), top: num(7), width: num(8), height: num(9) };
        match lines.last_mut() {
            Some((k, l)) if *k == key => l.words.push(w),
            _ => lines.push((key, OcrLine { words: vec![w] })),
        }
    }
    lines.into_iter().map(|(_, l)| l).collect()
}

/// Engine nach Wahl bereitstellen.
pub fn engine(o: &OcrOpts) -> Result<Box<dyn OcrEngine>> {
    let tess = || find_tesseract().map(|exe| Box::new(Tesseract { exe, languages: o.languages.clone() }) as Box<dyn OcrEngine>);
    let models = o.models_dir.as_deref().filter(|d| super::ocr_models::present(d));
    match o.engine {
        EngineChoice::Tesseract => tess().ok_or_else(|| ToolError(tr("Tesseract ist nicht installiert", "Tesseract is not installed"))),
        EngineChoice::Ocrs => match models {
            Some(d) => Ok(Box::new(Ocrs::load(d)?)),
            None => Err(ToolError(tr(
                "Die Modelle der eingebauten Texterkennung (ocrs) fehlen – im Fenster „PDF-Werkzeuge“ unter OCR laden",
                "The models of the built-in text recognition (ocrs) are missing – download them under OCR in the “PDF tools” window",
            ))),
        },
        EngineChoice::Auto => match models {
            Some(d) => Ok(Box::new(Ocrs::load(d)?)),
            None => tess().ok_or_else(|| {
                ToolError(tr(
                    "Keine Texterkennung verfügbar: die ocrs-Modelle fehlen und Tesseract ist nicht installiert",
                    "No text recognition available: the ocrs models are missing and Tesseract is not installed",
                ))
            }),
        },
    }
}

// ---------------------------------------------------------------- ocrs

/// Eingebaute Engine ocrs (Modelle aus [`super::ocr_models`], vor dem Laden geprüft).
pub struct Ocrs {
    engine: ocrs::OcrEngine,
}

impl Ocrs {
    pub fn load(dir: &Path) -> Result<Ocrs> {
        let load = |m: &super::ocr_models::ModelFile| -> Result<rten::Model> {
            let data = super::ocr_models::read_verified(dir, m)?;
            rten::Model::load(data).map_err(|e| ToolError(format!("{} ({}): {e}", tr("OCR-Modell nicht lesbar", "OCR model not readable"), m.name)))
        };
        let params = ocrs::OcrEngineParams {
            detection_model: Some(load(&super::ocr_models::DETECTION)?),
            recognition_model: Some(load(&super::ocr_models::RECOGNITION)?),
            ..Default::default()
        };
        let engine = ocrs::OcrEngine::new(params).map_err(|e| ToolError(format!("ocrs: {e}")))?;
        Ok(Ocrs { engine })
    }
}

impl OcrEngine for Ocrs {
    fn name(&self) -> String {
        "ocrs".into()
    }

    fn recognize(&mut self, img: &image::DynamicImage) -> Result<Vec<OcrLine>> {
        use ocrs::TextItem;
        let rgb = img.to_rgb8();
        let src = ocrs::ImageSource::from_bytes(rgb.as_raw(), rgb.dimensions()).map_err(|e| ToolError(format!("ocrs: {e}")))?;
        let input = self.engine.prepare_input(src).map_err(|e| ToolError(format!("ocrs: {e}")))?;
        let words = self.engine.detect_words(&input).map_err(|e| ToolError(format!("ocrs: {e}")))?;
        let lines = self.engine.find_text_lines(&input, &words);
        let texts = self.engine.recognize_text(&input, &lines).map_err(|e| ToolError(format!("ocrs: {e}")))?;
        let mut out = Vec::new();
        for line in texts.into_iter().flatten() {
            let mut l = OcrLine::default();
            for w in line.words() {
                let text = w.to_string();
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                let r = w.bounding_rect();
                l.words.push(Word { text: text.to_string(), left: r.left() as f32, top: r.top() as f32, width: r.width().max(1) as f32, height: r.height().max(1) as f32 });
            }
            if !l.words.is_empty() {
                out.push(l);
            }
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------- Seiten

/// Abbildung Bild-Einheitsquadrat (u, v; v nach oben) → Seitenkoordinaten.
pub type Affine = Matrix;

/// Rechteck und Drehung einer Seite: (CropBox bzw. MediaBox, `/Rotate` 0/90/180/270).
fn page_box(doc: &Document, pid: ObjectId) -> ([f32; 4], i64) {
    let mut cur = Some(pid);
    let (mut crop, mut media, mut rot) = (None, None, None);
    let mut depth = 0;
    while let Some(id) = cur {
        let Ok(d) = doc.get_dictionary(id) else { break };
        let arr = |k: &[u8]| -> Option<[f32; 4]> {
            let a = match d.get(k).ok()? {
                Object::Array(a) => a.clone(),
                Object::Reference(r) => doc.get_object(*r).ok()?.as_array().ok()?.clone(),
                _ => return None,
            };
            let v: Vec<f32> = a.iter().filter_map(|o| o.as_float().ok()).collect();
            (v.len() == 4).then(|| [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])])
        };
        crop = crop.or_else(|| arr(b"CropBox"));
        media = media.or_else(|| arr(b"MediaBox"));
        rot = rot.or_else(|| d.get(b"Rotate").ok().and_then(|o| o.as_i64().ok()));
        cur = d.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        depth += 1;
        if depth > 32 {
            break;
        }
    }
    let b = crop.or(media).unwrap_or([0.0, 0.0, 612.0, 792.0]);
    (b, rot.unwrap_or(0).rem_euclid(360))
}

/// Abbildung für ein gerendertes Seitenbild (angezeigte Seite: CropBox, gedreht).
pub fn rendered_affine(bx: [f32; 4], rot: i64) -> Affine {
    let (x0, y0, cw, ch) = (bx[0], bx[1], bx[2] - bx[0], bx[3] - bx[1]);
    match rot {
        90 => [0.0, ch, -cw, 0.0, x0 + cw, y0],
        180 => [-cw, 0.0, 0.0, -ch, x0 + cw, y0 + ch],
        270 => [0.0, -ch, cw, 0.0, x0, y0 + ch],
        _ => [cw, 0.0, 0.0, ch, x0, y0],
    }
}

fn apply(m: &Affine, u: f32, v: f32) -> (f32, f32) {
    (m[0] * u + m[2] * v + m[4], m[1] * u + m[3] * v + m[5])
}

/// Unsichtbare Textebene für die erkannten Zeilen (Bildgröße `w`×`h` Pixel, Abbildung `m`) als Inhaltsstrom.
pub fn text_layer(lines: &[OcrLine], w: f32, h: f32, m: &Affine, font: &mut PdfFont, res_name: &str) -> String {
    let len = |x: f32, y: f32| (x * x + y * y).sqrt();
    let (ul, vl) = (len(m[0], m[1]).max(1e-6), len(m[2], m[3]).max(1e-6));
    let (ux, uy, vx, vy) = (m[0] / ul, m[1] / ul, m[2] / vl, m[3] / vl);
    let mut s = String::from("q BT 3 Tr\n");
    for line in lines {
        for wd in &line.words {
            if wd.text.trim().is_empty() || wd.width <= 0.0 || wd.height <= 0.0 {
                continue;
            }
            let u0 = wd.left / w;
            let v_bottom = 1.0 - (wd.top + wd.height) / h;
            let box_w = ul * wd.width / w;
            let box_h = vl * wd.height / h;
            let size = (box_h * 0.85).max(1.0);
            let base_v = v_bottom + 0.18 * wd.height / h;
            let (ox, oy) = apply(m, u0, base_v);
            let natural = font.width(&wd.text, size).max(0.01);
            let tz = (box_w / natural * 100.0).clamp(5.0, 2000.0);
            let enc = font.encode(&wd.text);
            s.push_str(&format!("/{res_name} {size:.2} Tf {tz:.1} Tz {ux:.4} {uy:.4} {vx:.4} {vy:.4} {ox:.2} {oy:.2} Tm {} Tj\n", hex(&enc)));
        }
    }
    s.push_str("ET Q\n");
    s
}

/// Inhalt der Seite in `q … Q` einschließen und `extra` anhängen; Schrift in eigene Kopie der Ressourcen eintragen.
pub fn append_layer(doc: &mut Document, pid: ObjectId, extra: String, font_name: &str, font_id: ObjectId) -> Result<()> {
    let mut res = page_resources(doc, pid);
    let mut fonts = match res.get(b"Font") {
        Ok(Object::Dictionary(d)) => d.clone(),
        Ok(Object::Reference(r)) => doc.get_dictionary(*r).cloned().unwrap_or_default(),
        _ => lopdf::Dictionary::new(),
    };
    fonts.set(font_name, font_id);
    res.set("Font", fonts);
    let mut contents: Vec<Object> = doc.get_page_contents(pid).into_iter().map(Object::Reference).collect();
    let q = doc.add_object(Stream::new(dictionary! {}, b"q\n".to_vec()));
    let big_q = doc.add_object(Stream::new(dictionary! {}, b"\nQ\n".to_vec()));
    let mut st = Stream::new(dictionary! {}, extra.into_bytes());
    let _ = st.compress();
    let layer = doc.add_object(st);
    contents.insert(0, Object::Reference(q));
    contents.push(Object::Reference(big_q));
    contents.push(Object::Reference(layer));
    let page = doc.get_dictionary_mut(pid).map_err(super::pdf_err)?;
    page.set("Contents", contents);
    page.set("Resources", res);
    Ok(())
}

/// Hat die Seite schon Text?
fn has_text(doc: &Document, page: usize) -> bool {
    super::convert::pdf_text::page_lines(doc, &[page]).map(|v| v.iter().any(|(_, l)| l.iter().any(|x| x.text.chars().filter(|c| c.is_alphanumeric()).count() >= 3))).unwrap_or(false)
}

/// Reiner Scan: genau ein Bild auf der Seite, das (fast) die ganze Seite bedeckt → (Bild, Abbildung).
fn scan_image(doc: &Document, pid: ObjectId) -> Option<(image::DynamicImage, Affine)> {
    let draws = image_draws(doc, pid);
    if draws.len() != 1 {
        return None;
    }
    let (id, m) = draws[0];
    let (bx, _) = page_box(doc, pid);
    let area = |m: &Matrix| (m[0] * m[3] - m[1] * m[2]).abs();
    let page_area = (bx[2] - bx[0]) * (bx[3] - bx[1]);
    if page_area <= 0.0 || area(&m) < page_area * 0.6 {
        return None;
    }
    let st = doc.get_object(id).ok()?.as_stream().ok()?;
    let img = super::streams::decode_image(doc, st)?;
    Some((img, m))
}

/// OCR über ein Dokument. `renderer` = PDFium (für Seiten, die kein reiner Scan sind), `None` = nur Scans.
pub fn ocr_document(doc: &mut Document, o: &OcrOpts, engine: &mut dyn OcrEngine, mut renderer: Option<&mut dyn PageRenderer>, progress: &mut dyn FnMut(usize, usize)) -> Result<OcrResult> {
    let pages = doc.get_pages();
    let sel = super::parse_pages(&o.pages, pages.len())?;
    let mut font = PdfFont::new(Face::Sans);
    let font_id = doc.new_object_id();
    let font_name = "FPdOcr";
    let mut text = Vec::new();
    let (mut recognized, mut skipped) = (0, 0);
    let mut notes = Vec::new();
    let mut pending: Vec<(ObjectId, String)> = Vec::new();
    for (i, &p) in sel.iter().enumerate() {
        progress(i, sel.len());
        let Some(&pid) = pages.get(&(p as u32)) else { continue };
        if !o.force && has_text(doc, p) {
            skipped += 1;
            continue;
        }
        let (img, m) = match scan_image(doc, pid) {
            Some(x) => x,
            None => {
                let Some(r) = renderer.as_deref_mut() else {
                    notes.push(format!("{} {p}: {}", tr("Seite", "Page"), tr("kein reiner Scan und PDFium fehlt – übersprungen", "not a plain scan and PDFium is missing – skipped")));
                    skipped += 1;
                    continue;
                };
                let (bx, rot) = page_box(doc, pid);
                let (w, h) = r.page_size(p - 1)?;
                let dpi = super::convert::pdf_images::safe_dpi(o.dpi, w, h);
                let img = image::DynamicImage::ImageRgba8(r.render(p - 1, dpi as f32)?);
                (img, rendered_affine(bx, rot))
            }
        };
        let lines = engine.recognize(&img)?;
        let layer = text_layer(&lines, img.width() as f32, img.height() as f32, &m, &mut font, font_name);
        pending.push((pid, layer));
        text.push((p, lines.iter().map(OcrLine::text).collect()));
        recognized += 1;
    }
    progress(sel.len(), sel.len());
    if recognized > 0 {
        let real = font.embed(doc)?;
        // Schrift unter der vorab reservierten Nummer ablegen
        let obj = doc.objects.remove(&real).ok_or_else(|| ToolError("font".into()))?;
        doc.objects.insert(font_id, obj);
        for (pid, layer) in pending {
            append_layer(doc, pid, layer, font_name, font_id)?;
        }
    }
    if font.missing() > 0 {
        notes.push(format!("{} {}", font.missing(), tr("erkannte Zeichen fehlen in der Schrift (als „?“ in der Textebene)", "recognized characters are missing in the font (“?” in the text layer)")));
    }
    let pdf = super::save_pdf(doc, false)?;
    Ok(OcrResult { pdf, text, recognized, skipped, notes })
}

/// Erkannten Text als .txt oder .md.
pub fn text_output(text: &[(usize, Vec<String>)], md: bool) -> String {
    let mut s = String::new();
    for (i, (p, lines)) in text.iter().enumerate() {
        if i > 0 {
            s.push_str(if md { "\n---\n\n" } else { "\n" });
        }
        if md {
            s.push_str(&format!("<!-- {} {p} -->\n\n", tr("Seite", "Page")));
        } else {
            s.push_str(&format!("— {} {p} —\n", tr("Seite", "Page")));
        }
        for l in lines {
            s.push_str(l);
            s.push('\n');
        }
    }
    s
}

