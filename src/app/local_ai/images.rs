//! Local AI → Bilder (#483, Design #482 Entscheidungen 17–19): drei Spalten – links die Eingaben (Modell, Art, Prompt,
//! Basisfelder, „Erweitert“), in der Mitte die Vorschau mit Fortschritt (darüber das Band bei einem Speicherkonflikt),
//! rechts die Warteschlange (unter 1100 pt ein Knopf). „Erzeugen“ (Strg+Eingabe) stellt den Auftrag vor die eigenen
//! wartenden, „In Warteschlange“ (Strg+Umschalt+Eingabe) ans Ende.
//!
//! Die Arbeit macht `crate::imagegen` (Runner im Hintergrund, sd-server, Galerie); hier stehen nur Oberfläche und der
//! Zustand der Eingaben. Der Zustand (`ImgUi`) gehört der App, nicht dem Fenster: Eingaben und Warteschlange sind in allen
//! Fenstern dieselben.

use super::thumbs::{self, Src, Thumbs};
use super::*;
use crate::imagegen::gallery::Gallery;
use crate::imagegen::layout::Category;
use crate::imagegen::memory::Choice;
use crate::imagegen::meta::Family;
use crate::imagegen::params::{self, GenParams, LoraRef, Mode, ParamError};
use crate::imagegen::queue::{AddError, Job, Origin, Placement, State};
use crate::imagegen::scan::{self, Found};
use crate::imagegen::{runner, server, styles};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

/// Unter dieser Breite wird die Warteschlange ein Knopf (Entscheidung 17).
pub(crate) const QUEUE_COLUMN: f32 = 1100.0;
/// Modellordner neu durchsuchen, wenn die Ansicht nach so langer Zeit wieder gezeigt wird.
const RESCAN_AFTER: Duration = Duration::from_secs(30);
/// Größtes hineingezogenes Bild (wird im UI-Thread gelesen).
pub(crate) const MAX_DROP_BYTES: u64 = 64 * 1024 * 1024;

type Slot<T> = Arc<Mutex<Option<T>>>;

/// „Prompt mit lokalem LLM verbessern“ läuft.
struct Improve {
    result: Slot<Result<String, String>>,
    cancel: Arc<AtomicBool>,
}

/// „In GGUF umwandeln“ läuft (ein Lauf zur Zeit).
pub(crate) struct Convert {
    pub(crate) source: PathBuf,
    pub(crate) target: PathBuf,
    pub(crate) progress: Arc<Mutex<(u32, u32)>>,
    pub(crate) result: Slot<Result<(), String>>,
    pub(crate) cancel: Arc<AtomicBool>,
}

/// Maske für Inpainting malen (Pinsel in Bildpunkten).
struct MaskEdit {
    image: PathBuf,
    size: [u32; 2],
    radius: f32,
    erase: bool,
    /// Striche (Punkte in Bildkoordinaten, Radius, Radieren?).
    strokes: Vec<(Vec<Pos2>, f32, bool)>,
    /// Maske umkehren (#484): das Ungemalte wird neu erzeugt.
    invert: bool,
    /// Weicher Rand in Pixeln (#484).
    feather: u32,
}

/// „Vergleichsraster …“ (#484): Achsen als Text, wie eingegeben.
#[derive(Clone, Debug, Default)]
struct XyEdit {
    x: crate::imagegen::xy::XyParam,
    x_values: String,
    y: Option<crate::imagegen::xy::XyParam>,
    y_values: String,
}

impl XyEdit {
    fn grid(&self) -> crate::imagegen::xy::Xy {
        use crate::imagegen::xy::Axis;
        crate::imagegen::xy::Xy { x: Axis::parse(self.x, &self.x_values), y: self.y.map(|y| Axis::parse(y, &self.y_values)) }
    }
}

/// „Bild erweitern …“ (Outpainting, #484): Ränder je Seite und Überlappung ins Bild.
#[derive(Clone, Debug)]
struct OutpaintEdit {
    margins: crate::imagegen::outpaint::Margins,
    overlap: u32,
}

/// Zustand der Ansichten Bilder und Galerie.
pub(crate) struct ImgUi {
    pub(crate) form: GenParams,
    pub(crate) found: Arc<Found>,
    scan: Option<Slot<Found>>,
    scanned_at: Option<Instant>,
    pub(crate) errors: Vec<ParamError>,
    pub(crate) notice: Option<(String, bool)>,
    gallery: Option<Gallery>,
    gallery_err: Option<String>,
    pub(crate) styles: styles::Library,
    styles_loaded: bool,
    improve: Option<Improve>,
    /// Prompt vor dem Verbessern („Rückgängig“).
    improve_undo: Option<String>,
    pub(crate) thumbs: Thumbs,
    mask: Option<MaskEdit>,
    outpaint: Option<OutpaintEdit>,
    xy: Option<XyEdit>,
    /// Zuletzt benutzte Achsen (für das nächste Öffnen).
    xy_last: XyEdit,
    tick_at: Option<Instant>,
    cfg_sig: Option<crate::imagegen::settings::ImageGenSettings>,
    /// Höchste fertige Auftragsnummer, die der Nutzer gesehen hat (Punkt am Reiter, Entscheidung 25).
    pub(crate) seen_done: u64,
    /// Höchste Auftragsnummer, für die schon benachrichtigt wurde (`None` = noch nicht gestartet: Altes meldet nichts).
    notified_done: Option<u64>,
    /// Auftrag, dessen Bild die Vorschau zeigt (`None` = der neueste fertige).
    shown_job: Option<u64>,
    last_preview: Option<(u64, egui::TextureHandle)>,
    pub(crate) gal: super::gallery::GalleryState,
    pub(crate) st: super::styles_ui::StylesState,
    pub(crate) convert: Option<Convert>,
    pub(crate) convert_quant: crate::imagegen::cli::Quant,
    /// Stufenkette, Vorlagen und „Bereiche ziehen“ (#484).
    pub(crate) chain: super::image_chain::ChainUi,
    /// Komponente stable-diffusion.cpp (#483): wann gelesen, Summe der fertigen Installationsläufe, Stand (höchstens alle 10 s).
    pub(crate) sd_comp: Option<(Instant, u64, crate::imagegen::program::Installed)>,
}

impl ImgUi {
    /// Modellordner beim nächsten Bild neu durchsuchen.
    pub(crate) fn force_rescan(&mut self) {
        self.scanned_at = None;
    }

    /// Die schon geöffnete Galerie (ohne zu öffnen).
    pub(crate) fn gallery_ref(&self) -> Option<&Gallery> {
        self.gallery.as_ref()
    }
}

impl Default for ImgUi {
    fn default() -> Self {
        ImgUi {
            form: GenParams::default(),
            found: Arc::new(Found::default()),
            scan: None,
            scanned_at: None,
            errors: Vec::new(),
            notice: None,
            gallery: None,
            gallery_err: None,
            styles: styles::Library::default(),
            styles_loaded: false,
            improve: None,
            improve_undo: None,
            thumbs: Thumbs::default(),
            mask: None,
            outpaint: None,
            xy: None,
            xy_last: XyEdit { x_values: "4, 6, 8".into(), ..Default::default() },
            tick_at: None,
            cfg_sig: None,
            seen_done: 0,
            notified_done: None,
            shown_job: None,
            last_preview: None,
            gal: Default::default(),
            st: Default::default(),
            convert: None,
            convert_quant: crate::imagegen::cli::Quant::Q8_0,
            chain: Default::default(),
            sd_comp: None,
        }
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Familie eines Bildmodells (aus dem Kopf der Datei; solange er im Hintergrund gelesen wird: unbekannt).
pub(crate) fn family_of(path: &str) -> Family {
    if path.trim().is_empty() {
        return Family::Unknown;
    }
    scan::info_now(Path::new(path)).and_then(|r| r.ok()).map(|i| i.family).unwrap_or_default()
}

/// Kurztext eines Auftrags (Liste der Warteschlange).
pub(crate) fn job_title(j: &Job, lang: Lang) -> String {
    let p = &j.params;
    let what = if p.mode == Mode::Upscale { file_name(&p.init_image) } else { crate::mcp::short(p.prompt.trim(), 60) };
    let n = p.total_images();
    match lang {
        Lang::De => format!("{} · {what} · {n} Bild{}", p.mode.label(lang), if n == 1 { "" } else { "er" }),
        Lang::En => format!("{} · {what} · {n} image{}", p.mode.label(lang), if n == 1 { "" } else { "s" }),
    }
}

pub(crate) fn file_name(p: &str) -> String {
    Path::new(p).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string())
}

/// Wort und Farbe zum Zustand eines Auftrags (nie nur Farbe).
pub(crate) fn state_word(s: &State, lang: Lang) -> (&'static str, Color32) {
    match s {
        State::Queued => (lang.t("wartet", "queued"), meta_col_static()),
        State::NeedsDecision(_) => (lang.t("Entscheidung nötig", "needs a decision"), style::ui().warning),
        State::Running => (lang.t("läuft", "running"), style::accent()),
        State::Done => (lang.t("fertig", "done"), style::ui().success),
        State::Failed(_) => (lang.t("fehlgeschlagen", "failed"), style::ui().error),
        State::Cancelled => (lang.t("abgebrochen", "cancelled"), meta_col_static()),
    }
}

/// Graue Farbe ohne `Ui` (gleicher Ton in hellen und dunklen Themes gut lesbar).
fn meta_col_static() -> Color32 {
    Color32::from_gray(140)
}

/// Stufe von sd-server als Text.
fn stage_label(stage: &str, lang: Lang) -> String {
    if let Some(t) = super::image_chain::chain_stage_label(stage, lang) {
        return t;
    }
    match stage {
        "loading" => lang.t("Modell wird geladen", "Loading the model").into(),
        "conditioning" => lang.t("Prompt wird gelesen", "Reading the prompt").into(),
        "sampling" => lang.t("Erzeugen", "Sampling").into(),
        "vae_decode" | "decoding" => lang.t("Bild wird entschlüsselt", "Decoding the image").into(),
        "upscale" => lang.t("Hochskalieren", "Upscaling").into(),
        "" => lang.t("Wird vorbereitet", "Preparing").into(),
        s => s.replace('_', " "),
    }
}

/// Fortschritt eines Auftrags als Text: Stufe, Schritt, Bild und geschätzte Restzeit (Bilder-Ansicht und Chat, #484).
pub(crate) fn progress_text(pr: &crate::imagegen::queue::Progress, lang: Lang) -> String {
    let mut text = stage_label(&pr.stage, lang);
    if pr.total_steps > 0 && pr.stage == "sampling" {
        text.push_str(&format!(" · {} {}/{}", lang.t("Schritt", "step"), pr.step, pr.total_steps));
    }
    if pr.images * pr.variants.max(1) > 1 {
        let n = (pr.variant.max(1) - 1) * pr.images.max(1) + pr.image.max(1);
        text.push_str(&format!(" · {} {n}/{}", lang.t("Bild", "image"), pr.images.max(1) * pr.variants.max(1)));
    }
    if let Some(r) = pr.remaining() {
        text.push_str(&format!(" · {} {}", lang.t("noch etwa", "about"), fmt_dur(r)));
        if lang == Lang::En {
            text.push_str(" left");
        }
    }
    text
}

/// Dauer als „1 min 05 s“ bzw. „12 s“.
pub(crate) fn fmt_dur(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 60 { format!("{} min {:02} s", s / 60, s % 60) } else { format!("{s} s") }
}

/// Eine LoRA zum Namen aus einem Infotext finden.
fn lora_for(found: &Found, name: &str) -> Option<String> {
    found.of(Category::Lora).filter(|f| f.usable()).find(|f| params::lora_name(&f.rel).eq_ignore_ascii_case(name)).map(|f| f.rel.clone())
}

/// Hineingezogene Datei lesen (Review 3.10.0: im UI-Thread, darum die Größe vorher prüfen): `None` = größer als `max`;
/// nicht lesbar = leer.
fn read_limited(path: &Path, max: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let Ok(f) = std::fs::File::open(path) else { return Some(Vec::new()) };
    if f.metadata().map(|m| m.len()).unwrap_or(0) > max {
        return None;
    }
    let mut buf = Vec::new();
    // auch wenn die Datei währenddessen wächst: nie mehr als `max` + 1 Byte
    match f.take(max + 1).read_to_end(&mut buf) {
        Ok(_) if buf.len() as u64 > max => None,
        Ok(_) => Some(buf),
        Err(_) => Some(Vec::new()),
    }
}

/// Liegt `p` als vollständiger, lokaler Pfad (kein Netz-/Gerätepfad, kein `..`) in einem der Ordner `own`? Ohne
/// Dateizugriff.
fn own_file(p: &str, own: &[PathBuf]) -> bool {
    let t = p.trim();
    if t.is_empty() || !Path::new(t).is_absolute() || params::is_remote_path(t) || t.split(['/', '\\']).any(|s| s == "..") {
        return false;
    }
    let n = crate::launch::norm_path(t);
    own.iter().map(|d| crate::launch::norm_path(&d.to_string_lossy())).any(|d| !d.is_empty() && n.strip_prefix(&d).is_some_and(|r| r.starts_with('\\')))
}

/// Übernommene Parameter (Galerie, hineingezogenes Bild, A1111) auf die Dateien dieses Rechners abbilden: Modell nach
/// Namen, LoRAs nach Namen; was fehlt, bleibt leer bzw. fällt weg (mit Hinweis). `own` = Ordner, aus denen Eingabebild
/// und Maske übernommen werden dürfen (Galerie und Arbeitsordner bei eigenen Bildern; leer bei hineingezogenen).
///
/// Pfade aus den Parametern werden nie direkt benutzt (Review 3.10.0): Ein fremdes Bild kann beliebige Pfade enthalten –
/// Pickle-Dateien oder Netzpfade, bei denen schon die Frage „gibt es die Datei?“ einen fremden Rechner erreicht. Modell,
/// VAE und Hochskalierer kommen nur aus den gefundenen, benutzbaren Dateien (`found`): zuerst genau dieser Pfad (eigene
/// Bilder der Galerie), sonst über den Dateinamen.
pub(crate) fn adopt(found: &Found, parsed: params::Parsed, keep_model: &str, own: &[PathBuf]) -> (GenParams, Vec<String>) {
    let mut p = parsed.params;
    let mut missing = Vec::new();
    let same = |f: &scan::ModelFile, v: &str| crate::launch::norm_path(&f.path.to_string_lossy()) == crate::launch::norm_path(v);
    let checkpoints = found.checkpoints();
    let exact = checkpoints.iter().find(|f| !p.model.trim().is_empty() && same(f, &p.model)).map(|f| f.path.to_string_lossy().to_string());
    match exact {
        Some(m) => p.model = m,
        None => {
            let mut want = parsed.model_name.clone().unwrap_or_default();
            if want.is_empty() {
                want = params::file_name(&p.model);
            }
            let hit = checkpoints.iter().find(|f| !want.is_empty() && (f.name().eq_ignore_ascii_case(&want) || file_name(&f.path.to_string_lossy()).eq_ignore_ascii_case(&want)));
            match hit {
                Some(f) => p.model = f.path.to_string_lossy().to_string(),
                None => {
                    if !want.is_empty() {
                        missing.push(want);
                    }
                    p.model = keep_model.to_string();
                }
            }
        }
    }
    if !parsed.lora_names.is_empty() {
        let mut list = Vec::new();
        for (n, s) in parsed.lora_names {
            match lora_for(found, &n) {
                Some(rel) => list.push(LoraRef { rel, strength: s }),
                None => missing.push(n),
            }
        }
        p.loras = list;
    }
    let known = |cat: Category, v: &str| -> String {
        if v.trim().is_empty() {
            return String::new();
        }
        let usable = || found.of(cat).filter(|f| f.usable());
        if let Some(f) = usable().find(|f| same(f, v)) {
            return f.path.to_string_lossy().to_string();
        }
        let n = params::file_name(v);
        usable().find(|f| params::file_name(&f.rel).eq_ignore_ascii_case(&n)).map(|f| f.path.to_string_lossy().to_string()).unwrap_or_default()
    };
    p.vae = known(Category::Vae, &p.vae);
    p.upscaler = known(Category::Upscale, &p.upscaler);
    // Eingabebild und Maske: nur aus den eigenen Ordnern (im PNG steht ohnehin nur der Dateiname).
    for f in [&mut p.init_image, &mut p.mask_image] {
        if !own_file(f, own) {
            f.clear();
        }
    }
    // #484: Text-Encoder, ControlNet und die Kette genauso – Modelle nur aus `found`, Steuerbilder nur aus den eigenen
    // Ordnern; was fehlt, wird genannt.
    let mut map = |cat: Option<Category>, v: &mut String| {
        if v.trim().is_empty() {
            return;
        }
        match cat {
            Some(c) => {
                let hit = known(c, v);
                if hit.is_empty() {
                    missing.push(params::file_name(v));
                }
                *v = hit;
            }
            None if !own_file(v, own) => v.clear(),
            None => {}
        }
    };
    for e in p.encoders.all_mut() {
        map(Some(Category::TextEncoder), e);
    }
    if let Some(c) = &mut p.control {
        map(Some(Category::ControlNet), &mut c.model);
        map(None, &mut c.image);
    }
    if let Some(ch) = &mut p.chain {
        ch.paths_mut(&mut map);
    }
    if let Some(s) = parsed.seed {
        p.seed = s;
    }
    if p.mode == Mode::Upscale {
        p.mode = Mode::Txt2img;
    }
    (p, missing)
}

impl App {
    /// Je Bild (nur Hauptdurchlauf): Einstellungen an den Runner, Leerlauf der sd-server, Sprachmodelle wieder laden,
    /// Neuzeichnen solange Aufträge laufen.
    pub(in crate::app) fn imagegen_tick(&mut self, ctx: &egui::Context) {
        if self.img.cfg_sig.as_ref() != Some(&self.settings.image_gen) {
            self.img.cfg_sig = Some(self.settings.image_gen.clone());
            runner::runner().configure(runner::Config { settings: self.settings.image_gen.clone(), data_dir: self.dir.clone() });
            crate::full_backup::set_include_gallery(self.settings.image_gen.backup_gallery);
            runner::runner().start();
            self.img.scanned_at = None;
        }
        if self.img.tick_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
            self.img.tick_at = Some(Instant::now());
            server::manager().tick();
            if server::manager().snapshot().iter().any(|s| s.phase == server::Phase::Ready) {
                ctx.request_repaint_after(Duration::from_secs(20));
            }
        }
        // Vorübergehend entladene Sprachmodelle wieder laden (die Warteschlange ist leer).
        for l in runner::runner().take_reload_due() {
            let lang = self.settings.language;
            let Some(s) = self.settings.llm_servers.list.iter().find(|s| s.id == l.server) else { continue };
            let spec = crate::llm::llamacpp::spec_for(s, &l.model, lang).ok();
            let key = crate::llm::llamacpp::manager::Key::new(&l.server, &l.model);
            std::thread::spawn(move || {
                crate::llm::llamacpp::manager::manager().restart(&key, spec, false, crate::llm::llamacpp::manager::Why::User);
            });
        }
        let v = runner::runner().view();
        if v.running.is_some() || !v.pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(400));
        }
        // Systembenachrichtigung für fertige Aufträge (Einstellung, Standard aus)
        let newest = v.done.iter().map(|j| j.id).max().unwrap_or(0);
        let last = *self.img.notified_done.get_or_insert(newest);
        if newest > last {
            self.img.notified_done = Some(newest);
            if self.settings.image_gen.notify_done {
                let lang = self.settings.language;
                for j in v.done.iter().filter(|j| j.id > last && j.state == State::Done) {
                    let msg = match lang {
                        Lang::De => format!("Bildauftrag fertig: {}", job_title(j, lang)),
                        Lang::En => format!("Image job finished: {}", job_title(j, lang)),
                    };
                    crate::platform::notify::toast("Paneldeck", &msg, self.settings.notify_sound);
                }
            }
        }
        // Fertige Aufträge gesehen? (Punkt am Reiter)
        let shown = self.mode == titlebar::Mode::LocalAi && matches!(self.local_ai.view, View::Images | View::Gallery);
        if shown {
            if let Some(m) = v.done.iter().map(|j| j.id).max() {
                self.img.seen_done = self.img.seen_done.max(m);
            }
        }
        if let Some(c) = &self.img.convert {
            if c.result.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                let c = self.img.convert.take();
                if let Some(c) = c {
                    let r = c.result.lock().unwrap_or_else(|e| e.into_inner()).take();
                    let lang = self.settings.language;
                    match r {
                        Some(Ok(())) => {
                            self.push_toast(format!("{} {}", lang.t("Umgewandelt:", "Converted:"), c.target.display()), toasts::ToastKind::Info, None);
                            self.img.scanned_at = None;
                        }
                        Some(Err(e)) => self.push_toast(format!("{} {e}", lang.t("Umwandeln fehlgeschlagen:", "Conversion failed:")), toasts::ToastKind::Error, None),
                        None => {}
                    }
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(300));
            }
        }
    }

    /// Ein Bildauftrag ist fertig, den der Nutzer noch nicht gesehen hat (Punkt am Reiter in Akzentfarbe).
    pub(in crate::app) fn image_job_unseen(&self) -> bool {
        runner::runner().view().done.iter().any(|j| j.state == State::Done && j.origin.is_user() && j.id > self.img.seen_done)
    }

    /// Zahl der laufenden und wartenden Bildaufträge (Pille „Bilder“).
    pub(in crate::app) fn image_jobs_active(&self) -> usize {
        let v = runner::runner().view();
        v.pending.len() + usize::from(v.running.is_some())
    }

    /// Modellordner (neu) durchsuchen: im Hintergrund, legt den festen Aufbau samt Platzhaltern an.
    pub(in crate::app) fn img_rescan(&mut self) {
        if self.img.scan.is_some() {
            return;
        }
        let roots = self.settings.image_gen.roots(&self.dir);
        let own = self.settings.image_gen.models_root(&self.dir);
        let slot: Slot<Found> = Arc::new(Mutex::new(None));
        let out = slot.clone();
        let spawned = std::thread::Builder::new().name("imggen-scan".into()).spawn(move || {
            let _ = crate::imagegen::layout::ensure(&own);
            let f = scan::scan(&roots);
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
        });
        if spawned.is_ok() {
            self.img.scan = Some(slot);
            self.img.scanned_at = Some(Instant::now());
        }
    }

    /// Ergebnis der Suche übernehmen; nach [`RESCAN_AFTER`] neu suchen. Wählt ein Modell, wenn noch keins gewählt ist.
    pub(in crate::app) fn img_poll(&mut self, ctx: &egui::Context) {
        if self.img.scanned_at.is_none_or(|t| t.elapsed() >= RESCAN_AFTER) && self.img.scan.is_none() {
            self.img_rescan();
        }
        if let Some(slot) = &self.img.scan {
            let got = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            match got {
                Some(f) => {
                    self.img.found = Arc::new(f);
                    self.img.scan = None;
                }
                None => ctx.request_repaint_after(Duration::from_millis(150)),
            }
        }
        if !self.img.styles_loaded {
            self.img.styles = styles::Library::load(&self.dir);
            self.img.styles_loaded = true;
        }
        let have = !self.img.form.model.is_empty() && self.img.found.checkpoints().iter().any(|f| f.path.to_string_lossy() == self.img.form.model);
        if !have && self.img.form.mode != Mode::Upscale {
            if let Some(first) = self.img.found.checkpoints().first().map(|f| f.path.to_string_lossy().to_string()) {
                // kein Dateizugriff auf Netzpfade (Review 3.10.0; ein Modell aus einem eingetragenen Netzordner ist in `found`)
                if self.img.form.model.is_empty() || params::is_remote_path(&self.img.form.model) || !Path::new(&self.img.form.model).is_file() {
                    self.img_pick_model(first);
                }
            }
        }
    }

    /// Galerie (gallery.db) – einmal geöffnet, dann behalten.
    pub(in crate::app) fn img_gallery(&mut self) -> Option<&Gallery> {
        if self.img.gallery.is_none() && self.img.gallery_err.is_none() {
            match Gallery::open(&self.dir) {
                Ok(g) => self.img.gallery = Some(g),
                Err(e) => self.img.gallery_err = Some(e),
            }
        }
        self.img.gallery.as_ref()
    }

    pub(in crate::app) fn img_gallery_error(&self) -> Option<String> {
        self.img.gallery_err.clone()
    }

    /// Modell wählen: gemerkte Werte dieses Modells (bzw. die Standards seiner Familie); Prompt, Art und Eingabebilder
    /// bleiben.
    pub(in crate::app) fn img_pick_model(&mut self, path: String) {
        let fam = family_of(&path);
        let recalled = self.img_gallery().and_then(|g| g.recall_params(&path));
        let old = self.img.form.clone();
        let mut p = recalled.unwrap_or_else(|| GenParams::for_family(&path, fam));
        p.model = path;
        p.mode = if old.mode == Mode::Upscale { Mode::Txt2img } else { old.mode };
        p.prompt = old.prompt;
        p.negative = old.negative;
        p.init_image = old.init_image;
        p.mask_image = old.mask_image;
        p.upscaler = old.upscaler;
        p.upscale_repeats = old.upscale_repeats;
        p.seed = -1;
        self.img.form = p;
        self.img.errors.clear();
    }

    /// Auftrag einreihen (Erzeugen = vorn, Warteschlange = hinten).
    pub(in crate::app) fn img_submit(&mut self, place: Placement) {
        let p = self.img.form.clone();
        self.img_submit_params(p, place);
    }

    /// Bestimmte Parameter einreihen (Formular oder Vergleichsraster).
    fn img_submit_params(&mut self, p: GenParams, place: Placement) -> bool {
        let lang = self.settings.language;
        self.img.errors = p.validate();
        if !self.img.errors.is_empty() {
            return false;
        }
        match runner::runner().submit(p, Origin::User, place) {
            Ok(_) => {
                self.img.notice = None;
                self.img.shown_job = None;
                true
            }
            Err(AddError::Full) => {
                let t = match lang {
                    Lang::De => format!("Die Warteschlange ist voll (höchstens {} Aufträge).", crate::imagegen::queue::MAX_QUEUED),
                    Lang::En => format!("The queue is full (at most {} jobs).", crate::imagegen::queue::MAX_QUEUED),
                };
                self.img.notice = Some((t, true));
                false
            }
            Err(AddError::Invalid(e)) => {
                self.img.errors = e;
                false
            }
        }
    }

    /// Eigene Ordner für Eingabebild und Maske übernommener Parameter: Galerie und Arbeitsordner (gemalte Masken).
    pub(in crate::app) fn img_own_dirs(&self) -> Vec<PathBuf> {
        vec![self.dir.join(crate::imagegen::gallery::DIR), self.dir.join(runner::WORK_DIR)]
    }

    /// Parameter übernehmen (Galerie, Drag & Drop) und zur Ansicht „Bilder“ wechseln. `own` = aus der eigenen Galerie
    /// (dann dürfen Eingabebild und Maske aus Galerie und Arbeitsordner bleiben), sonst ein hineingezogenes Bild.
    pub(in crate::app) fn img_take(&mut self, parsed: params::Parsed, mode: Option<Mode>, init: Option<String>, own: bool) {
        let lang = self.settings.language;
        let keep = self.img.form.model.clone();
        let dirs = if own { self.img_own_dirs() } else { Vec::new() };
        let (mut p, missing) = adopt(&self.img.found, parsed, &keep, &dirs);
        if let Some(m) = mode {
            p.mode = m;
        }
        if let Some(i) = init {
            p.init_image = i;
            p.mask_image.clear();
        }
        self.img.form = p;
        self.img.errors.clear();
        self.img.notice = (!missing.is_empty()).then(|| {
            let list = missing.join(", ");
            (
                match lang {
                    Lang::De => format!("Nicht auf diesem Rechner gefunden (übersprungen): {list}"),
                    Lang::En => format!("Not found on this computer (skipped): {list}"),
                },
                false,
            )
        });
        self.local_ai.view = View::Images;
        self.local_ai.detail = false;
    }

    /// Kontextmenü „Als Eingabebild (img2img)“ (#525): Bild als Eingabe, Ansicht „Bilder“.
    pub(in crate::app) fn img_set_input(&mut self, path: &Path) {
        self.img.form.mode = Mode::Img2img;
        self.img.form.init_image = path.to_string_lossy().to_string();
        self.img.form.mask_image.clear();
        self.local_ai.view = View::Images;
        self.local_ai.detail = false;
    }

    /// Hineingezogene Bilder (Ansichten Bilder und Galerie): Parameter aus dem PNG übernehmen – eigene Bilder und
    /// A1111-Bilder; ohne Parameter wird das Bild Eingabe für img2img.
    pub(in crate::app) fn img_drop(&mut self, ctx: &egui::Context) {
        let files: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        let Some(path) = files.into_iter().find(|p| crate::chat::images::is_image_name(&p.to_string_lossy())) else { return };
        let lang = self.settings.language;
        let Some(bytes) = read_limited(&path, MAX_DROP_BYTES) else {
            let t = match lang {
                Lang::De => format!("Das Bild ist zu groß (höchstens {} MB).", MAX_DROP_BYTES / (1024 * 1024)),
                Lang::En => format!("The image is too large (at most {} MB).", MAX_DROP_BYTES / (1024 * 1024)),
            };
            self.img.notice = Some((t, true));
            return;
        };
        match crate::imagegen::gallery::params_from_png(&bytes) {
            Some(parsed) => self.img_take(parsed, None, None, false),
            None => {
                self.img.form.mode = Mode::Img2img;
                self.img.form.init_image = path.to_string_lossy().to_string();
                self.img.notice = Some((lang.t("Keine Parameter im Bild – es ist jetzt das Eingabebild für img2img.", "No parameters in the image – it is now the input image for img2img.").into(), false));
                self.local_ai.view = View::Images;
            }
        }
    }

    /// Die Ansicht „Bilder“.
    pub(super) fn local_ai_images(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let ctx = ui.ctx().clone();
        self.img_poll(&ctx);
        self.img_drop(&ctx);
        // Tasten vor den Textfeldern abfangen (sonst fügt das Prompt-Feld eine Zeile ein).
        let (generate, queue) = ctx.input_mut(|i| (consume_key_exact(i, crate::keys::CMD, Key::Enter, false), consume_key_exact(i, crate::keys::CMD | Modifiers::SHIFT, Key::Enter, false)));
        if generate {
            self.img_submit(Placement::Front);
        }
        if queue {
            self.img_submit(Placement::Back);
        }
        tutorial::spot_rect(ui, Spot::LocalAiImages, ui.max_rect());
        let width = ctx.content_rect().width();
        if width < ONE_COLUMN {
            egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(Margin::symmetric(12, 8))).show_inside(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("img_one_col").auto_shrink([false, false]).show(ui, |ui| {
                    self.img_inputs(ui);
                    ui.add_space(S3);
                    self.img_queue_button(ui);
                    ui.add_space(S2);
                    self.img_preview(ui, 360.0);
                });
            });
            self.img_mask_window(&ctx);
            self.img_outpaint_window(&ctx);
            self.img_xy_window(&ctx);
            self.img_regions_window(&ctx);
            return;
        }
        egui::SidePanel::left(style::salted(Id::new("img_inputs")))
            .resizable(true)
            .default_width(360.0)
            .width_range(300.0..=520.0)
            .frame(egui::Frame::new().fill(list_fill(ui)).inner_margin(Margin::symmetric(12, 10)))
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("img_inputs_scroll").auto_shrink([false, false]).show(ui, |ui| self.img_inputs(ui));
            });
        if width >= QUEUE_COLUMN {
            egui::SidePanel::right(style::salted(Id::new("img_queue")))
                .resizable(true)
                .default_width(300.0)
                .width_range(240.0..=440.0)
                .frame(egui::Frame::new().fill(list_fill(ui)).inner_margin(Margin::symmetric(10, 10)))
                .show_inside(ui, |ui| {
                    tutorial::spot_rect(ui, Spot::LocalAiImageQueue, ui.max_rect());
                    egui::ScrollArea::vertical().id_salt("img_queue_scroll").auto_shrink([false, false]).show(ui, |ui| self.img_queue_list(ui));
                });
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(Margin::symmetric(16, 10))).show_inside(ui, |ui| {
            if width < QUEUE_COLUMN {
                ui.horizontal(|ui| self.img_queue_button(ui));
                ui.add_space(S1);
            }
            let h = ui.available_height() - 90.0;
            self.img_preview(ui, h.max(200.0));
        });
        self.img_mask_window(&ctx);
        self.img_outpaint_window(&ctx);
        self.img_xy_window(&ctx);
        self.img_regions_window(&ctx);
        let _ = lang;
    }

    /// Knopf „Warteschlange (n)“ mit Ausklapp-Liste (schmale Fenster).
    fn img_queue_button(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let n = self.image_jobs_active();
        let label = match lang {
            Lang::De => format!("Warteschlange ({n}) ▾"),
            Lang::En => format!("Queue ({n}) ▾"),
        };
        let r = ui.menu_button(label, |ui| {
            ui.set_min_width(320.0);
            ui.set_max_height(480.0);
            egui::ScrollArea::vertical().id_salt("img_queue_pop").show(ui, |ui| self.img_queue_list(ui));
        });
        tutorial::spot_rect(ui, Spot::LocalAiImageQueue, r.response.rect);
    }

    /// Linke Spalte: Eingaben.
    fn img_inputs(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        // stable-diffusion.cpp fehlt bzw. ist veraltet, CUDA gewählt ohne Paket: die Knöpfe zum Installieren (#483)
        self.sd_component_ui(ui, self.settings.image_gen.build, false);
        let found = self.img.found.clone();
        let meta = meta_col(ui);
        let err_of = |errs: &[ParamError], field: &str| errs.iter().find(|e| e.field() == field).map(|e| e.text(lang));
        let errs = self.img.errors.clone();
        let show_err = |ui: &mut Ui, field: &str| {
            if let Some(t) = err_of(&errs, field) {
                ui.label(RichText::new(t).small().color(style::ui().error));
            }
        };
        // Art des Auftrags
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            for m in [Mode::Txt2img, Mode::Img2img, Mode::Inpaint, Mode::Upscale] {
                if style::tab(ui, m.label(lang), self.img.form.mode == m).clicked() {
                    self.img.form.mode = m;
                    self.img.errors.clear();
                }
            }
        });
        ui.add_space(S2);
        let checkpoints: Vec<(String, String, Option<String>)> = found.checkpoints().iter().map(|f| (f.path.to_string_lossy().to_string(), f.name(), f.format.map(|x| x.as_str().to_string()))).collect();
        if self.img.form.mode == Mode::Upscale {
            ui.label(RichText::new(lang.t("Hochskalier-Modell (ESRGAN)", "Upscale model (ESRGAN)")).strong());
            let ups: Vec<(String, String)> = found.of(Category::Upscale).filter(|f| f.usable()).map(|f| (f.path.to_string_lossy().to_string(), f.name())).collect();
            let cur = ups.iter().find(|(p, _)| *p == self.img.form.upscaler).map(|(_, n)| n.clone()).unwrap_or_else(|| lang.t("– wählen –", "– choose –").into());
            egui::ComboBox::from_id_salt("img_upscaler").selected_text(cur).width(ui.available_width() - 8.0).show_ui(ui, |ui| {
                for (p, n) in &ups {
                    ui.selectable_value(&mut self.img.form.upscaler, p.clone(), n);
                }
            });
            if ups.is_empty() {
                ui.label(RichText::new(lang.t("Keine Modelle im Ordner models\\upscale.", "No models in the models\\upscale folder.")).small().color(meta));
            }
            show_err(ui, "upscaler");
            ui.horizontal(|ui| {
                ui.label(lang.t("Durchläufe", "Passes"));
                ui.add(egui::DragValue::new(&mut self.img.form.upscale_repeats).range(1..=4));
            });
            ui.add_space(S2);
            self.img_input_image(ui, false);
            show_err(ui, "init_image");
            ui.add_space(S3);
            self.img_buttons(ui);
            return;
        }
        // Modell
        ui.label(RichText::new(lang.t("Bildmodell", "Image model")).strong());
        let cur = checkpoints.iter().find(|(p, _, _)| *p == self.img.form.model).map(|(_, n, _)| n.clone()).unwrap_or_else(|| {
            if self.img.form.model.is_empty() { lang.t("– wählen –", "– choose –").into() } else { file_name(&self.img.form.model) }
        });
        let mut pick: Option<String> = None;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("img_model").selected_text(cur).width((ui.available_width() - 40.0).max(120.0)).show_ui(ui, |ui| {
                for (p, n, fmt) in &checkpoints {
                    let fam = family_of(p);
                    let label = format!("{n}  ·  {}{}", fam.label(), fmt.as_deref().map(|f| format!(" · {f}")).unwrap_or_default());
                    if ui.selectable_label(*p == self.img.form.model, label).clicked() {
                        pick = Some(p.clone());
                    }
                }
            });
            if style::icon_btn_small(ui, SIcon::Reload, lang.t("Modellordner neu durchsuchen", "Search the model folders again")).clicked() {
                self.img.scanned_at = None;
                self.img_rescan();
            }
        });
        if let Some(p) = pick {
            self.img_pick_model(p);
        }
        if checkpoints.is_empty() {
            let root = self.settings.image_gen.models_root(&self.dir);
            ui.label(
                RichText::new(match lang {
                    Lang::De => format!("Noch kein Bildmodell. Lege .safetensors- oder .gguf-Dateien in {} (Paneldeck lädt nichts herunter).", root.join("checkpoints").display()),
                    Lang::En => format!("No image model yet. Put .safetensors or .gguf files into {} (Paneldeck downloads nothing).", root.join("checkpoints").display()),
                })
                .small()
                .color(meta),
            );
            if ui.small_button(lang.t("Ordner öffnen", "Open folder")).clicked() {
                let d = root.join("checkpoints");
                let _ = std::fs::create_dir_all(&d);
                crate::platform::open::folder(&d);
            }
        }
        show_err(ui, "model");
        let fam = family_of(&self.img.form.model);
        ui.add_space(S2);
        // Prompt
        ui.horizontal(|ui| {
            ui.label(RichText::new(lang.t("Prompt", "Prompt")).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.img_style_menu(ui);
                self.img_improve_button(ui, fam);
            });
        });
        ui.add(egui::TextEdit::multiline(&mut self.img.form.prompt).desired_rows(4).desired_width(f32::INFINITY).hint_text(lang.t("Was soll das Bild zeigen?", "What should the image show?")));
        show_err(ui, "prompt");
        if let Some(old) = self.img.improve_undo.clone() {
            if ui.small_button(lang.t("Verbessern rückgängig", "Undo improvement")).clicked() {
                self.img.form.prompt = old;
                self.img.improve_undo = None;
            }
        }
        ui.label(RichText::new(lang.t("Negativ-Prompt", "Negative prompt")).small().color(meta));
        ui.add(egui::TextEdit::multiline(&mut self.img.form.negative).desired_rows(2).desired_width(f32::INFINITY).hint_text(lang.t("Was soll nicht im Bild sein?", "What should not be in the image?")));
        ui.add_space(S2);
        if matches!(self.img.form.mode, Mode::Img2img | Mode::Inpaint) {
            self.img_input_image(ui, self.img.form.mode == Mode::Inpaint);
            show_err(ui, "init_image");
            show_err(ui, "mask_image");
            ui.horizontal(|ui| {
                ui.label(lang.t("Stärke", "Strength"));
                ui.add(egui::Slider::new(&mut self.img.form.strength, 0.0..=1.0).step_by(0.05));
            });
            show_err(ui, "strength");
            ui.add_space(S2);
        }
        // Größe
        ui.horizontal(|ui| {
            ui.label(lang.t("Größe", "Size"));
            let sizes = fam.sizes();
            let cur = format!("{} × {}", self.img.form.width, self.img.form.height);
            egui::ComboBox::from_id_salt("img_size").selected_text(cur).show_ui(ui, |ui| {
                for (w, h) in sizes {
                    if ui.selectable_label(self.img.form.width == *w && self.img.form.height == *h, format!("{w} × {h}")).clicked() {
                        self.img.form.width = *w;
                        self.img.form.height = *h;
                    }
                }
            });
            ui.add(egui::DragValue::new(&mut self.img.form.width).range(params::MIN_SIDE..=params::MAX_SIDE).speed(8.0));
            ui.label("×");
            ui.add(egui::DragValue::new(&mut self.img.form.height).range(params::MIN_SIDE..=params::MAX_SIDE).speed(8.0));
            if ui.small_button("⇄").on_hover_text(lang.t("Breite und Höhe tauschen", "Swap width and height")).clicked() {
                std::mem::swap(&mut self.img.form.width, &mut self.img.form.height);
            }
        });
        show_err(ui, "size");
        egui::Grid::new("img_basic").num_columns(2).spacing(Vec2::new(10.0, 6.0)).show(ui, |ui| {
            ui.label(lang.t("Schritte", "Steps"));
            ui.add(egui::DragValue::new(&mut self.img.form.steps).range(1..=params::MAX_STEPS));
            ui.end_row();
            ui.label("CFG");
            ui.add(egui::DragValue::new(&mut self.img.form.cfg).range(0.0..=30.0).speed(0.1).max_decimals(1));
            ui.end_row();
            ui.label("Seed");
            ui.horizontal(|ui| {
                let random = self.img.form.seed < 0;
                if random {
                    ui.label(RichText::new(lang.t("zufällig", "random")).color(meta));
                } else {
                    ui.add(egui::DragValue::new(&mut self.img.form.seed).range(0..=i64::from(u32::MAX)));
                }
                if ui.small_button("🎲").on_hover_text(lang.t("Zufälliger Seed bei jedem Auftrag", "Random seed for every job")).clicked() {
                    self.img.form.seed = -1;
                }
                // `done` ist neueste zuerst (queue::push_done), also ohne rev().
                let last = runner::runner().view().done.iter().find(|j| j.state == State::Done && j.origin.is_user()).map(|j| j.params.seed);
                if ui.add_enabled(last.is_some(), egui::Button::new(lang.t("Fixieren", "Fix")).small()).on_hover_text(lang.t("Seed des letzten Bildes übernehmen", "Keep the seed of the last image")).clicked() {
                    if let Some(s) = last {
                        self.img.form.seed = s.max(0);
                    }
                }
            });
            ui.end_row();
            ui.label(lang.t("Anzahl", "Count")).on_hover_text(lang.t("Bilder je Durchgang (Batch)", "Images per pass (batch)"));
            ui.add(egui::DragValue::new(&mut self.img.form.batch).range(1..=params::MAX_BATCH));
            ui.end_row();
            ui.label(lang.t("Varianten", "Variants")).on_hover_text(lang.t("Durchgänge mit fortlaufendem Seed", "Passes with a counting-up seed"));
            ui.add(egui::DragValue::new(&mut self.img.form.variants).range(1..=params::MAX_VARIANTS));
            ui.end_row();
        });
        for f in ["steps", "cfg", "batch", "variants"] {
            show_err(ui, f);
        }
        ui.add_space(S1);
        egui::CollapsingHeader::new(lang.t("Erweitert", "Advanced")).id_salt("img_adv").default_open(false).show(ui, |ui| self.img_advanced(ui, fam));
        show_err(ui, "loras");
        // Zweite Welle (#484): ControlNet des Auftrags und Stufen nach dem Erzeugen (beide zugeklappt, standardmäßig aus).
        ui.add_space(S1);
        self.img_control_section(ui);
        show_err(ui, "control");
        self.img_chain_section(ui);
        ui.add_space(S3);
        self.img_buttons(ui);
    }

    /// Eingabebild (img2img, Inpaint, Hochskalieren) samt Maske.
    fn img_input_image(&mut self, ui: &mut Ui, mask: bool) {
        let lang = self.settings.language;
        let meta = meta_col(ui);
        ui.label(RichText::new(lang.t("Eingabebild", "Input image")).strong());
        ui.horizontal(|ui| {
            let shown = if self.img.form.init_image.is_empty() { lang.t("keins", "none").to_string() } else { file_name(&self.img.form.init_image) };
            ui.add(egui::Label::new(RichText::new(shown).color(meta)).truncate()).on_hover_text(&self.img.form.init_image);
        });
        ui.horizontal(|ui| {
            if ui.button(lang.t("Bild wählen …", "Choose image …")).clicked() {
                let start = Path::new(&self.img.form.init_image).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
                if let Some(p) = crate::platform::notify::pick_images(&start).into_iter().next() {
                    self.img.form.init_image = p.to_string_lossy().to_string();
                    self.img.form.mask_image.clear();
                }
            }
            if !self.img.form.init_image.is_empty() && ui.button(lang.t("Leeren", "Clear")).clicked() {
                self.img.form.init_image.clear();
                self.img.form.mask_image.clear();
            }
        });
        if !self.img.form.init_image.is_empty() {
            let key = format!("in:{}", self.img.form.init_image);
            let path = PathBuf::from(&self.img.form.init_image);
            if let Some(t) = self.img.thumbs.get(ui.ctx(), &key, 256, || Src::File(path)) {
                let s = thumbs::fit(t.size_vec2(), Vec2::new(ui.available_width().min(220.0), 160.0), 1.0);
                ui.add(egui::Image::new((t.id(), s)));
            }
        }
        if mask {
            ui.horizontal(|ui| {
                let has = !self.img.form.mask_image.is_empty();
                ui.label(if has { lang.t("Maske: gemalt", "Mask: painted") } else { lang.t("Maske: keine", "Mask: none") });
                if ui.add_enabled(!self.img.form.init_image.is_empty(), egui::Button::new(lang.t("Maske malen …", "Paint mask …"))).clicked() {
                    self.img_open_mask();
                }
                if has && ui.small_button(lang.t("Entfernen", "Remove")).clicked() {
                    self.img.form.mask_image.clear();
                }
            });
            // Nur maskierter Bereich (#484): Ausschnitt um die Maske in der Grundgröße des Modells rechnen
            ui.horizontal(|ui| {
                let mut on = self.img.form.masked_only.is_some();
                if ui
                    .checkbox(&mut on, lang.t("Nur maskierter Bereich", "Only masked area"))
                    .on_hover_text(lang.t("Rechnet nur den Ausschnitt um die Maske (mit Rand) in der Grundgröße des Modells und setzt ihn zurück – mehr Details bei kleinen Bereichen.", "Renders only the area around the mask (with a margin) at the model's base size and pastes it back – more detail for small areas."))
                    .changed()
                {
                    self.img.form.masked_only = on.then_some(32);
                }
                if let Some(pad) = self.img.form.masked_only.as_mut() {
                    ui.label(lang.t("Rand", "Margin"));
                    ui.add(egui::DragValue::new(pad).range(0..=512).suffix(" px"));
                }
            });
            // Bild erweitern (#484): neue Ränder + Maske, gerechnet mit Inpainting
            if ui
                .add_enabled(!self.img.form.init_image.is_empty(), egui::Button::new(lang.t("Bild erweitern …", "Extend image …")))
                .on_hover_text(lang.t("Leinwand an den Seiten vergrößern und den neuen Rand malen lassen (Outpainting). Am besten mit einem Inpainting-Modell.", "Enlarge the canvas at the sides and let the new border be painted (outpainting). Works best with an inpainting model."))
                .clicked()
            {
                self.img.outpaint = Some(OutpaintEdit { margins: crate::imagegen::outpaint::Margins { left: 0, right: 256, top: 0, bottom: 0 }, overlap: 32 });
            }
        }
    }

    /// Abschnitt „Erweitert“.
    fn img_advanced(&mut self, ui: &mut Ui, fam: Family) {
        let lang = self.settings.language;
        let found = self.img.found.clone();
        let auto = lang.t("Standard", "Default");
        // Sampler und Scheduler: die Liste des laufenden sd-server (`capabilities`), sonst die feste Liste als Rückfall
        let live = server::manager().live_caps();
        let pick = |key: &str, fallback: &mut dyn Iterator<Item = &'static str>| -> Vec<String> {
            let v = live.as_ref().map(|c| params::names_from_caps(c, key)).unwrap_or_default();
            if v.is_empty() { fallback.map(str::to_string).collect() } else { v }
        };
        let samplers = pick("samplers", &mut params::samplers());
        let schedulers = pick("schedulers", &mut params::schedulers());
        egui::Grid::new("img_adv_grid").num_columns(2).spacing(Vec2::new(10.0, 6.0)).show(ui, |ui| {
            ui.label("Sampler");
            let cur = self.img.form.sampler.clone().unwrap_or_else(|| auto.to_string());
            egui::ComboBox::from_id_salt("img_sampler").selected_text(cur).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.img.form.sampler, None, auto);
                for s in &samplers {
                    let a = params::sampler_to_a1111(s);
                    let label = if a == *s { s.clone() } else { format!("{s} ({a})") };
                    ui.selectable_value(&mut self.img.form.sampler, Some(s.clone()), label);
                }
            });
            ui.end_row();
            ui.label("Scheduler");
            let cur = self.img.form.scheduler.clone().unwrap_or_else(|| auto.to_string());
            egui::ComboBox::from_id_salt("img_scheduler").selected_text(cur).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.img.form.scheduler, None, auto);
                for s in &schedulers {
                    ui.selectable_value(&mut self.img.form.scheduler, Some(s.clone()), s);
                }
            });
            ui.end_row();
            ui.label("Clip skip");
            ui.horizontal(|ui| {
                let mut on = self.img.form.clip_skip.is_some();
                if ui.checkbox(&mut on, "").changed() {
                    self.img.form.clip_skip = on.then_some(2);
                }
                if let Some(c) = self.img.form.clip_skip.as_mut() {
                    ui.add(egui::DragValue::new(c).range(1..=12));
                } else {
                    ui.label(RichText::new(auto).color(meta_col(ui)));
                }
            });
            ui.end_row();
            ui.label("VAE");
            let vaes: Vec<(String, String)> = found.of(Category::Vae).filter(|f| f.usable()).map(|f| (f.path.to_string_lossy().to_string(), f.name())).collect();
            let cur = vaes.iter().find(|(p, _)| *p == self.img.form.vae).map(|(_, n)| n.clone()).unwrap_or_else(|| lang.t("aus dem Modell", "from the model").into());
            egui::ComboBox::from_id_salt("img_vae").selected_text(cur).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.img.form.vae, String::new(), lang.t("aus dem Modell", "from the model"));
                for (p, n) in &vaes {
                    ui.selectable_value(&mut self.img.form.vae, p.clone(), n);
                }
            });
            ui.end_row();
            if fam == Family::Flux {
                ui.label(lang.t("Führung", "Guidance"));
                let mut g = self.img.form.guidance.unwrap_or(3.5);
                if ui.add(egui::DragValue::new(&mut g).range(0.0..=20.0).speed(0.1)).changed() {
                    self.img.form.guidance = Some(g);
                }
                ui.end_row();
            }
            // Flow-Verschiebung (#484): für Qwen Image nötig (Vorgabe 3), sonst nur, wenn schon gesetzt
            if fam == Family::QwenImage || self.img.form.flow_shift.is_some() {
                ui.label(lang.t("Flow-Verschiebung", "Flow shift"));
                ui.horizontal(|ui| {
                    let mut on = self.img.form.flow_shift.is_some();
                    if ui.checkbox(&mut on, "").changed() {
                        self.img.form.flow_shift = on.then_some(3.0);
                    }
                    if let Some(v) = self.img.form.flow_shift.as_mut() {
                        ui.add(egui::DragValue::new(v).range(0.0..=20.0).speed(0.1));
                    } else {
                        ui.label(RichText::new(auto).color(meta_col(ui)));
                    }
                })
                .response
                .on_hover_text(lang.t("sd.cpp flow_shift – Qwen Image braucht 3; leer = Vorgabe des Modells.", "sd.cpp flow_shift – Qwen Image needs 3; empty = the model's default."));
                ui.end_row();
            }
        });
        ui.checkbox(&mut self.img.form.tiling, lang.t("VAE in Kacheln (weniger Speicher bei großen Bildern)", "VAE in tiles (less memory for large images)"));
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.img.form.offload_to_cpu, lang.t("Speicher sparen (Gewichte im Arbeitsspeicher)", "Save memory (keep weights in system memory)"))
                .on_hover_text(lang.t("sd-server mit --offload-to-cpu starten: weniger Grafikspeicher, etwas langsamer. Ein anderer Wert lädt das Modell neu.", "Start sd-server with --offload-to-cpu: less graphics memory, a bit slower. A different value reloads the model."));
            let mut on = self.img.form.max_vram_gb.is_some();
            if ui.checkbox(&mut on, lang.t("Grafikspeicher begrenzen auf", "Limit graphics memory to")).on_hover_text(lang.t("--max-vram: das Modell in Abschnitten rechnen", "--max-vram: compute the model in sections")).changed() {
                self.img.form.max_vram_gb = on.then_some(8);
            }
            if let Some(g) = self.img.form.max_vram_gb.as_mut() {
                ui.add(egui::DragValue::new(g).range(1..=256).suffix(" GB"));
            }
        });
        ui.add_space(S1);
        ui.label(RichText::new("LoRA").strong());
        let mut remove = None;
        for (i, l) in self.img.form.loras.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(params::lora_name(&l.rel)).truncate()).on_hover_text(&l.rel);
                ui.add(egui::Slider::new(&mut l.strength, -2.0..=2.0).step_by(0.05));
                if ui.small_button("✕").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.img.form.loras.remove(i);
        }
        let loras: Vec<(String, String)> = found.of(Category::Lora).filter(|f| f.usable()).map(|f| (f.rel.clone(), f.name())).collect();
        let can_add = self.img.form.loras.len() < params::MAX_LORAS && !loras.is_empty();
        ui.add_enabled_ui(can_add, |ui| {
            ui.menu_button(lang.t("＋ LoRA hinzufügen", "＋ Add LoRA"), |ui| {
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for (rel, n) in &loras {
                        if ui.button(n).clicked() {
                            self.img.form.loras.push(LoraRef { rel: rel.clone(), strength: 1.0 });
                            ui.close();
                        }
                    }
                });
            });
        });
        if loras.is_empty() {
            ui.label(RichText::new(lang.t("Keine LoRAs im Ordner models\\loras.", "No LoRAs in the models\\loras folder.")).small().color(meta_col(ui)));
        }
        let emb: Vec<String> = found.of(Category::Embedding).filter(|f| f.usable()).map(|f| f.name()).collect();
        if !emb.is_empty() {
            ui.label(RichText::new(format!("{} {}", lang.t("Embeddings (Name im Prompt):", "Embeddings (name in the prompt):"), emb.join(", "))).small().color(meta_col(ui)));
        }
        // Text-Encoder für Flux/SD3-Dateien ohne eigene (#484).
        self.img_encoder_rows(ui, fam);
    }

    /// Erzeugen / In Warteschlange (+ Fehler und Hinweise).
    fn img_buttons(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let r = ui.horizontal(|ui| {
            if primary_button(ui, lang.t("Erzeugen", "Generate"), true).on_hover_text(crate::keys::shown(lang.t("Vor die eigenen wartenden Aufträge (Strg+Eingabe)", "In front of your own waiting jobs (Ctrl+Enter)"))).clicked() {
                self.img_submit(Placement::Front);
            }
            if ui.button(lang.t("In Warteschlange", "Queue")).on_hover_text(crate::keys::shown(lang.t("Ans Ende der Warteschlange (Strg+Umschalt+Eingabe)", "At the end of the queue (Ctrl+Shift+Enter)"))).clicked() {
                self.img_submit(Placement::Back);
            }
            // Vergleichsraster X/Y (#484, eigener Knopf)
            if self.img.form.mode != Mode::Upscale
                && ui.button(lang.t("Vergleichsraster …", "Comparison grid …")).on_hover_text(lang.t("Dasselbe Bild mit verschiedenen Werten (z. B. CFG × Schritte) als Raster", "The same image with different values (e.g. CFG × steps) as a grid")).clicked()
            {
                self.img.xy = Some(self.img.xy_last.clone());
            }
        });
        tutorial::spot_rect(ui, Spot::LocalAiGenerate, r.response.rect);
        if !self.img.errors.is_empty() {
            ui.label(RichText::new(lang.t("Bitte die markierten Felder prüfen.", "Please check the marked fields.")).small().color(style::ui().error));
        }
        if let Some((t, err)) = self.img.notice.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(t).small().color(if err { style::ui().error } else { meta_col(ui) }));
                if ui.small_button("✕").clicked() {
                    self.img.notice = None;
                }
            });
        }
        ui.add_space(S2);
        ui.label(RichText::new(lang.t("Die Verantwortung für erzeugte Bilder liegt bei dir – Paneldeck filtert keine Inhalte.", "You are responsible for the images you generate – Paneldeck does not filter content.")).small().color(meta_col(ui)));
    }

    /// Stil-Menü „Stil ▾“ (Bildstile, #479-Muster).
    fn img_style_menu(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let list = self.img.styles.styles.clone();
        ui.menu_button(lang.t("Stil ▾", "Style ▾"), |ui| {
            if list.is_empty() {
                ui.label(RichText::new(lang.t("Noch keine Bildstile.", "No image styles yet.")).color(meta_col(ui)));
            }
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for s in &list {
                    if ui.button(&s.name).on_hover_text(format!("{}\n{}", s.prompt, s.negative)).clicked() {
                        let (p, n) = s.apply(&self.img.form.prompt, &self.img.form.negative);
                        self.img.form.prompt = p;
                        self.img.form.negative = n;
                        ui.close();
                    }
                }
            });
            ui.separator();
            if ui.button(lang.t("Bildstile verwalten …", "Manage image styles …")).clicked() {
                self.local_ai.view = View::Prompts;
                self.local_ai.styles = true;
                ui.close();
            }
        });
    }

    /// „Mit lokalem LLM verbessern“ – nur, wenn ein Sprachmodell geladen ist.
    fn img_improve_button(&mut self, ui: &mut Ui, fam: Family) {
        let lang = self.settings.language;
        if let Some(imp) = &self.img.improve {
            let got = imp.result.lock().unwrap_or_else(|e| e.into_inner()).take();
            match got {
                Some(Ok(t)) if !t.trim().is_empty() => {
                    self.img.improve_undo = Some(std::mem::replace(&mut self.img.form.prompt, t));
                    self.img.improve = None;
                }
                Some(Ok(_)) => self.img.improve = None,
                Some(Err(e)) => {
                    self.img.notice = Some((format!("{} {e}", lang.t("Verbessern fehlgeschlagen:", "Improving failed:")), true));
                    self.img.improve = None;
                }
                None => {
                    ui.spinner();
                    if ui.small_button(lang.t("Abbrechen", "Cancel")).clicked() {
                        imp.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                        self.img.improve = None;
                    }
                    ui.ctx().request_repaint_after(Duration::from_millis(200));
                    return;
                }
            }
        }
        let loaded = crate::imagegen::memory::loaded_llms();
        let tip_off = lang.t("Lade zuerst ein Sprachmodell (Ansicht Modelle).", "Load a language model first (Models view).");
        let first = loaded.first().cloned();
        let enabled = first.is_some() && !self.img.form.prompt.trim().is_empty();
        let r = ui.add_enabled(enabled, egui::Button::new(lang.t("✨ Verbessern", "✨ Improve")).small());
        let r = if first.is_none() { r.on_disabled_hover_text(tip_off) } else { r.on_hover_text(lang.t("Prompt mit dem geladenen Sprachmodell ausführlicher machen", "Make the prompt more detailed with the loaded language model")) };
        if r.clicked() {
            let Some(l) = first else { return };
            let Some(target) = crate::knowledge::models::resolve(&self.settings.llm_servers.list, &l.server, &l.model, lang) else { return };
            let (sys, user) = styles::improve_prompt_request(&self.img.form.prompt, fam);
            let result: Slot<Result<String, String>> = Arc::new(Mutex::new(None));
            let cancel = Arc::new(AtomicBool::new(false));
            let (out, c2, ctx) = (result.clone(), cancel.clone(), ui.ctx().clone());
            std::thread::spawn(move || {
                let r = crate::knowledge::models::complete(&target, &sys, &user, None, 400, &c2, lang).map(|t| styles::clean_improved(&t));
                *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                ctx.request_repaint();
            });
            self.img.improve = Some(Improve { result, cancel });
        }
    }

    /// Mittlere Spalte: Band bei Speicherkonflikt, Vorschau, Fortschritt bzw. das letzte Bild.
    fn img_preview(&mut self, ui: &mut Ui, max_h: f32) {
        let lang = self.settings.language;
        let ctx = ui.ctx().clone();
        let v = runner::runner().view();
        let meta = meta_col(ui);
        if let Some(j) = &v.running {
            if let State::NeedsDecision(c) = &j.state {
                egui::Frame::new().fill(style::ui().warning.gamma_multiply(0.15)).corner_radius(6.0).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                    ui.label(RichText::new(c.text(lang)).color(ui.visuals().text_color()));
                    ui.horizontal_wrapped(|ui| {
                        if !c.llms.is_empty() && ui.button(lang.t("Sprachmodell vorübergehend entladen", "Unload language model temporarily")).clicked() {
                            runner::runner().decide(j.id, Choice::UnloadLlmTemporarily);
                        }
                        if c.need.vram > 0 && !j.params.offload_to_cpu && ui.button(lang.t("Mit Speicher sparen erzeugen", "Generate saving memory")).on_hover_text(lang.t("Startet sd-server mit --offload-to-cpu: Gewichte im Arbeitsspeicher, weniger Grafikspeicher, etwas langsamer.", "Starts sd-server with --offload-to-cpu: weights in system memory, less graphics memory, a bit slower.")).clicked() {
                            runner::runner().decide(j.id, Choice::GenerateSavingMemory);
                        }
                        if ui.button(lang.t("Trotzdem erzeugen", "Generate anyway")).clicked() {
                            runner::runner().decide(j.id, Choice::GenerateAnyway);
                        }
                        if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                            runner::runner().decide(j.id, Choice::Cancel);
                        }
                    });
                });
                ui.add_space(S2);
            }
        }
        let room = Vec2::new(ui.available_width(), max_h.min(ui.available_height() - 60.0).max(160.0));
        if let Some(j) = v.running.clone() {
            let pr = &j.progress;
            if let Some(b) = &pr.preview {
                let key = format!("pv{}-{}-{}", j.id, pr.variant, pr.preview_step);
                let b = b.clone();
                if let Some(t) = self.img.thumbs.get(&ctx, &key, 1024, || Src::Bytes(b)) {
                    self.img.last_preview = Some((j.id, t));
                }
            }
            match self.img.last_preview.clone().filter(|(id, _)| *id == j.id) {
                Some((_, t)) => {
                    let s = thumbs::fit(t.size_vec2(), room, 4.0);
                    ui.vertical_centered(|ui| ui.add(egui::Image::new((t.id(), s))));
                }
                None => {
                    ui.add_space(room.y / 3.0);
                    ui.vertical_centered(|ui| ui.spinner());
                    ui.add_space(room.y / 3.0);
                }
            }
            ui.add_space(S2);
            let text = progress_text(pr, lang);
            ui.add(egui::ProgressBar::new(pr.fraction()).text(text).desired_height(18.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new(job_title(&j, lang)).small().color(meta));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(!j.cancel, egui::Button::new(lang.t("Abbrechen", "Cancel"))).clicked() {
                        runner::runner().cancel(j.id);
                    }
                });
            });
            return;
        }
        // Kein laufender Auftrag: das Bild des gewählten bzw. neuesten fertigen Auftrags.
        let job = match self.img.shown_job {
            Some(id) => v.done.iter().find(|j| j.id == id).cloned(),
            None => v.done.iter().find(|j| j.origin.is_user()).cloned(), // neueste zuerst
        };
        let Some(job) = job else {
            empty_state(ui, "images", lang.t("Noch keine Bilder", "No images yet"), &crate::keys::shown(lang.t(
                "Prompt eingeben und „Erzeugen“ (Strg+Eingabe). Bilder landen in der Galerie, mit allen Parametern in der PNG-Datei.",
                "Enter a prompt and press “Generate” (Ctrl+Enter). Images go to the gallery, with all parameters inside the PNG file.",
            )));
            return;
        };
        match &job.state {
            State::Failed(e) => {
                ui.add_space(S3);
                ui.label(RichText::new(lang.t("Der Auftrag ist fehlgeschlagen:", "The job failed:")).strong().color(style::ui().error));
                ui.label(e);
                ui.label(RichText::new(job_title(&job, lang)).small().color(meta));
                return;
            }
            State::Cancelled => {
                ui.add_space(S3);
                ui.label(RichText::new(lang.t("Abgebrochen.", "Cancelled.")).color(meta));
            }
            _ => {}
        }
        if job.images.is_empty() {
            return;
        }
        let paths: Vec<(String, PathBuf)> = {
            let g = self.img_gallery();
            job.images.iter().filter_map(|id| g.and_then(|g| g.get(id)).map(|img| (id.clone(), g.map(|g| g.path_of(&img)).unwrap_or_default()))).collect()
        };
        let mut open: Option<String> = None;
        // Vergleichsraster (#484): Bilder in Zeilen/Spalten mit den Werten als Beschriftung
        if let Some(xy) = job.params.xy.clone() {
            let (cols, rows) = (xy.cols().max(1), xy.rows().max(1));
            let label_w = if xy.y.is_some() { 90.0 } else { 0.0 };
            let side = ((room.x - label_w - cols as f32 * 6.0) / cols as f32).min((room.y - 24.0 - rows as f32 * 6.0) / rows as f32).max(48.0);
            ui.label(RichText::new(match &xy.y {
                Some(y) => format!("X: {} · Y: {}", xy.x.param.label(lang), y.param.label(lang)),
                None => format!("X: {}", xy.x.param.label(lang)),
            }).small().color(meta));
            egui::Grid::new(("img_xy_view", job.id)).spacing([6.0, 6.0]).show(ui, |ui| {
                if xy.y.is_some() {
                    ui.label("");
                }
                for v in &xy.x.values {
                    ui.add_sized([side, 16.0], egui::Label::new(RichText::new(v).small().strong()).truncate());
                }
                ui.end_row();
                for r in 0..rows {
                    if let Some(y) = &xy.y {
                        ui.add_sized([label_w, side], egui::Label::new(RichText::new(y.values.get(r).cloned().unwrap_or_default()).small().strong()).truncate());
                    }
                    for c in 0..cols {
                        match paths.get(r * cols + c) {
                            Some((id, p)) => {
                                let p2 = p.clone();
                                match self.img.thumbs.get(&ctx, &format!("big:{id}"), 1024, || Src::File(p2)) {
                                    Some(t) => {
                                        let s = thumbs::fit(t.size_vec2(), Vec2::splat(side), 1.0);
                                        if ui.add(egui::Image::new((t.id(), s)).sense(Sense::click())).on_hover_text(lang.t("Klick: in der Galerie zeigen", "Click: show in the gallery")).clicked() {
                                            open = Some(id.clone());
                                        }
                                    }
                                    None => {
                                        ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
                                    }
                                }
                            }
                            None => {
                                ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
                            }
                        }
                    }
                    ui.end_row();
                }
            });
        }
        let n = paths.len().max(1) as f32;
        let cols = if n <= 1.0 { 1.0 } else if n <= 4.0 { 2.0 } else { 3.0 };
        let cell = Vec2::new((room.x - (cols - 1.0) * 6.0) / cols, if n <= 1.0 { room.y } else { (room.y / (n / cols).ceil()).max(120.0) });
        ui.horizontal_wrapped(|ui| {
            if job.params.xy.is_some() {
                return;
            }
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for (id, p) in &paths {
                let key = format!("big:{id}");
                let p2 = p.clone();
                match self.img.thumbs.get(&ctx, &key, 1024, || Src::File(p2)) {
                    Some(t) => {
                        let s = thumbs::fit(t.size_vec2(), cell, 1.0);
                        let r = ui.add(egui::Image::new((t.id(), s)).sense(Sense::click())).on_hover_text(lang.t("Klick: in der Galerie zeigen", "Click: show in the gallery"));
                        if r.clicked() {
                            open = Some(id.clone());
                        }
                    }
                    None => {
                        ui.allocate_exact_size(Vec2::splat(cell.x.min(cell.y).min(200.0)), Sense::hover());
                    }
                }
            }
        });
        ui.label(RichText::new(format!("{} · seed {}", job_title(&job, lang), job.params.seed)).small().color(meta));
        if let Some(id) = open {
            self.img.gal.focus = Some(id.clone());
            self.img.gal.selected = vec![id];
            self.local_ai.view = View::Gallery;
            self.local_ai.detail = true;
        }
    }

    /// Rechte Spalte: laufender Auftrag, wartende (umsortieren, abbrechen), fertige.
    fn img_queue_list(&mut self, ui: &mut Ui) {
        let lang = self.settings.language;
        let v = runner::runner().view();
        let meta = meta_col(ui);
        ui.horizontal(|ui| {
            ui.label(RichText::new(lang.t("Warteschlange", "Queue")).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if v.paused { lang.t("Fortsetzen", "Resume") } else { lang.t("Anhalten", "Pause") };
                if ui.small_button(label).on_hover_text(lang.t("Der laufende Auftrag läuft zu Ende.", "The running job finishes.")).clicked() {
                    runner::runner().set_paused(!v.paused);
                }
            });
        });
        if v.paused {
            ui.label(RichText::new(lang.t("Angehalten – keine neuen Aufträge starten.", "Paused – no new jobs start.")).small().color(style::ui().warning));
        }
        ui.add_space(S1);
        if v.running.is_none() && v.pending.is_empty() {
            ui.label(RichText::new(lang.t("Nichts in Arbeit.", "Nothing in progress.")).small().color(meta));
        }
        if let Some(j) = &v.running {
            let (w, c) = state_word(&j.state, lang);
            ui.horizontal(|ui| {
                ui.colored_label(c, "●");
                ui.add(egui::Label::new(job_title(j, lang)).truncate());
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{w} · {:.0} %", j.progress.fraction() * 100.0)).small().color(c));
                if ui.add_enabled(!j.cancel, egui::Button::new(lang.t("Abbrechen", "Cancel")).small()).clicked() {
                    runner::runner().cancel(j.id);
                }
            });
            ui.separator();
        }
        let n = v.pending.len();
        for (i, j) in v.pending.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}.", i + 1)).small().color(meta));
                let who = if j.origin.is_user() { String::new() } else { format!(" ({})", lang.t("Agent", "agent")) };
                ui.add(egui::Label::new(format!("{}{who}", job_title(j, lang))).truncate());
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if ui.add_enabled(i > 0, egui::Button::new("↑").small()).on_hover_text(lang.t("Nach vorn", "Move up")).clicked() {
                    runner::runner().shift(j.id, true);
                }
                if ui.add_enabled(i + 1 < n, egui::Button::new("↓").small()).on_hover_text(lang.t("Nach hinten", "Move down")).clicked() {
                    runner::runner().shift(j.id, false);
                }
                if ui.small_button(lang.t("Abbrechen", "Cancel")).clicked() {
                    runner::runner().cancel(j.id);
                }
            });
        }
        if !v.done.is_empty() {
            ui.add_space(S2);
            ui.label(RichText::new(lang.t("Fertig", "Finished")).small().strong().color(meta));
            for j in v.done.iter().take(20) {
                let (w, c) = state_word(&j.state, lang);
                let sel = self.img.shown_job == Some(j.id);
                let r = ui.horizontal(|ui| {
                    ui.colored_label(c, "●");
                    ui.add(egui::Label::new(RichText::new(job_title(j, lang)).strong_if(sel)).truncate().sense(Sense::click()))
                });
                let r = r.inner.on_hover_text(match &j.state {
                    State::Failed(e) => format!("{w}: {e}"),
                    _ => w.to_string(),
                });
                if r.clicked() {
                    self.img.shown_job = Some(j.id);
                }
            }
        }
        // Geladene Bildmodelle (Jetzt entladen)
        let servers: Vec<server::Status> = server::manager().snapshot().into_iter().filter(|s| s.phase.active()).collect();
        if !servers.is_empty() {
            ui.add_space(S3);
            ui.label(RichText::new(lang.t("Geladenes Bildmodell", "Loaded image model")).small().strong().color(meta));
            for s in servers {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(format!("{} · {}", s.model, s.phase.label(lang))).truncate());
                    if s.phase != server::Phase::Stopping && ui.small_button(lang.t("Jetzt entladen", "Unload now")).clicked() {
                        server::manager().stop(s.no, crate::llm::llamacpp::manager::StopReason::User);
                    }
                });
                if let Some(left) = s.idle_left {
                    ui.label(RichText::new(format!("{} {}", lang.t("Entlädt im Leerlauf in", "Unloads when idle in"), fmt_dur(left))).small().color(meta));
                }
            }
        }
    }

    // -----------------------------------------------------------------------------------------------------------------
    // Vergleichsraster X/Y (#484)

    fn img_xy_window(&mut self, ctx: &egui::Context) {
        use crate::imagegen::xy::XyParam;
        let lang = self.settings.language;
        let Some(mut e) = self.img.xy.clone() else { return };
        let mut close = false;
        let mut submit: Option<Placement> = None;
        let err = self.img.errors.iter().find(|x| x.field() == "xy").map(|x| x.text(lang));
        let others = self.img.errors.iter().filter(|x| x.field() != "xy").map(|x| x.text(lang)).collect::<Vec<_>>();
        egui::Modal::new(Id::new("img_xy_modal")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.label(RichText::new(lang.t("Vergleichsraster", "Comparison grid")).size(16.0).strong());
            ui.label(RichText::new(lang.t(
                "Rechnet die Eingaben einmal je Wert (bzw. je Wertepaar) mit demselben Seed. Werte mit Komma trennen; bei Prompt S/R steht der erste Wert im Prompt und wird ersetzt (Trenner | erlaubt Kommas im Text).",
                "Renders the inputs once per value (or pair of values) with the same seed. Separate values with commas; for prompt S/R the first value is in the prompt and gets replaced (separator | keeps commas in the text).",
            )).small().color(meta_col(ui)));
            ui.add_space(S2);
            egui::Grid::new("img_xy_grid").num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label("X");
                egui::ComboBox::from_id_salt("img_xy_x").selected_text(e.x.label(lang)).show_ui(ui, |ui| {
                    for p in XyParam::ALL {
                        ui.selectable_value(&mut e.x, p, p.label(lang));
                    }
                });
                ui.add(egui::TextEdit::singleline(&mut e.x_values).desired_width(300.0));
                ui.end_row();
                ui.label("Y");
                let cur = e.y.map_or(lang.t("– keine –", "– none –"), |y| y.label(lang));
                egui::ComboBox::from_id_salt("img_xy_y").selected_text(cur).show_ui(ui, |ui| {
                    ui.selectable_value(&mut e.y, None, lang.t("– keine –", "– none –"));
                    for p in XyParam::ALL {
                        ui.selectable_value(&mut e.y, Some(p), p.label(lang));
                    }
                });
                ui.add_enabled(e.y.is_some(), egui::TextEdit::singleline(&mut e.y_values).desired_width(300.0));
                ui.end_row();
            });
            let g = e.grid();
            ui.label(RichText::new(match lang {
                Lang::De => format!("{} × {} = {} Bilder", g.cols(), g.rows(), g.cols() * g.rows()),
                Lang::En => format!("{} × {} = {} images", g.cols(), g.rows(), g.cols() * g.rows()),
            }).color(meta_col(ui)));
            if let Some(t) = &err {
                ui.label(RichText::new(t).small().color(style::ui().error));
            }
            for t in &others {
                ui.label(RichText::new(t).small().color(style::ui().error));
            }
            ui.add_space(S2);
            ui.horizontal(|ui| {
                if primary_button(ui, lang.t("Raster erzeugen", "Generate grid"), true).clicked() {
                    submit = Some(Placement::Front);
                }
                if ui.button(lang.t("In Warteschlange", "Queue")).clicked() {
                    submit = Some(Placement::Back);
                }
                if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                    close = true;
                }
            });
        });
        self.img.xy_last = e.clone();
        if let Some(place) = submit {
            let mut p = self.img.form.clone();
            p.xy = Some(e.grid());
            if self.img_submit_params(p, place) {
                self.img.xy = None;
                return;
            }
        }
        if close {
            self.img.xy = None;
            self.img.errors.clear();
        } else {
            self.img.xy = Some(e);
        }
    }

    // -----------------------------------------------------------------------------------------------------------------
    // Bild erweitern (Outpainting, #484)

    fn img_outpaint_window(&mut self, ctx: &egui::Context) {
        let lang = self.settings.language;
        let Some(mut o) = self.img.outpaint.clone() else { return };
        let size = image::image_dimensions(&self.img.form.init_image).ok();
        let mut close = false;
        let mut apply = false;
        egui::Modal::new(Id::new("img_outpaint_modal")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.label(RichText::new(lang.t("Bild erweitern", "Extend image")).size(16.0).strong());
            ui.label(RichText::new(lang.t("Der neue Rand wird mit Inpainting gemalt; die Überlappung lässt ihn ins Bild übergehen.", "The new border is painted with inpainting; the overlap blends it into the image.")).small().color(meta_col(ui)));
            ui.add_space(S2);
            egui::Grid::new("img_outpaint_grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                for (label, v) in [(lang.t("Links", "Left"), &mut o.margins.left), (lang.t("Rechts", "Right"), &mut o.margins.right), (lang.t("Oben", "Top"), &mut o.margins.top), (lang.t("Unten", "Bottom"), &mut o.margins.bottom)] {
                    ui.label(label);
                    ui.add(egui::DragValue::new(v).range(0..=2048).speed(8).suffix(" px"));
                    ui.end_row();
                }
                ui.label(lang.t("Überlappung", "Overlap"));
                ui.add(egui::DragValue::new(&mut o.overlap).range(0..=256).suffix(" px"));
                ui.end_row();
            });
            let too_big = match size {
                Some((w, h)) => {
                    let (nw, nh) = crate::imagegen::outpaint::new_size(w, h, o.margins);
                    ui.label(RichText::new(format!("{w}×{h} → {nw}×{nh}")).color(meta_col(ui)));
                    nw > params::MAX_SIDE || nh > params::MAX_SIDE
                }
                None => true,
            };
            if too_big {
                ui.label(RichText::new(match lang {
                    Lang::De => format!("Zu groß oder nicht lesbar (höchstens {} Pixel je Seite).", params::MAX_SIDE),
                    Lang::En => format!("Too large or unreadable (at most {} pixels per side).", params::MAX_SIDE),
                }).color(ui.visuals().error_fg_color));
            }
            ui.add_space(S2);
            ui.horizontal(|ui| {
                if primary_button(ui, lang.t("Übernehmen", "Apply"), !too_big && !o.margins.is_empty()).clicked() {
                    apply = true;
                }
                if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                    close = true;
                }
            });
        });
        if apply {
            self.img.outpaint = None;
            let dir = self.dir.join(runner::WORK_DIR).join("masks");
            match write_outpaint(Path::new(&self.img.form.init_image), &o, &dir) {
                Ok((img, mask, w, h)) => {
                    self.img.form.init_image = img.to_string_lossy().to_string();
                    self.img.form.mask_image = mask.to_string_lossy().to_string();
                    self.img.form.width = w;
                    self.img.form.height = h;
                    self.img.form.mode = Mode::Inpaint;
                    self.img.form.strength = 1.0;
                }
                Err(e) => self.img.notice = Some((format!("{} {e}", lang.t("Bild nicht erweitert:", "Image not extended:")), true)),
            }
        } else if close {
            self.img.outpaint = None;
        } else {
            self.img.outpaint = Some(o);
        }
    }

    // -----------------------------------------------------------------------------------------------------------------
    // Maske malen (Inpainting)

    fn img_open_mask(&mut self) {
        let path = PathBuf::from(&self.img.form.init_image);
        let size = image::image_dimensions(&path).ok().map(|(w, h)| [w, h]);
        let lang = self.settings.language;
        match size {
            Some(size) => self.img.mask = Some(MaskEdit { image: path, size, radius: (size[0].max(size[1]) as f32 / 24.0).max(8.0), erase: false, strokes: Vec::new(), invert: false, feather: 0 }),
            None => self.img.notice = Some((lang.t("Das Eingabebild lässt sich nicht lesen.", "The input image cannot be read.").into(), true)),
        }
    }

    fn img_mask_window(&mut self, ctx: &egui::Context) {
        let lang = self.settings.language;
        let Some(m) = self.img.mask.as_mut() else { return };
        let key = format!("mask:{}", m.image.display());
        let path = m.image.clone();
        let tex = self.img.thumbs.get(ctx, &key, 1024, || Src::File(path));
        let mut close = false;
        let mut apply = false;
        let m = match self.img.mask.as_mut() {
            Some(m) => m,
            None => return,
        };
        egui::Modal::new(Id::new("img_mask_modal")).show(ctx, |ui| {
            ui.set_max_width(760.0);
            ui.label(RichText::new(lang.t("Maske malen", "Paint mask")).size(16.0).strong());
            ui.label(RichText::new(lang.t("Weiß Gemaltes wird neu erzeugt, der Rest bleibt.", "What you paint is regenerated, the rest stays.")).small().color(meta_col(ui)));
            ui.horizontal(|ui| {
                ui.label(lang.t("Pinsel", "Brush"));
                let max = m.size[0].max(m.size[1]) as f32 / 4.0;
                ui.add(egui::Slider::new(&mut m.radius, 2.0..=max.max(8.0)));
                ui.selectable_value(&mut m.erase, false, lang.t("Malen", "Paint"));
                ui.selectable_value(&mut m.erase, true, lang.t("Radieren", "Erase"));
                if ui.button(lang.t("Rückgängig", "Undo")).clicked() {
                    m.strokes.pop();
                }
                if ui.button(lang.t("Alles leeren", "Clear all")).clicked() {
                    m.strokes.clear();
                }
            });
            // #484: Maske umkehren und weicher Rand
            ui.horizontal(|ui| {
                ui.checkbox(&mut m.invert, lang.t("Umkehren (Ungemaltes neu erzeugen)", "Invert (regenerate what is not painted)"));
                ui.label(lang.t("Weicher Rand", "Soft edge"));
                ui.add(egui::Slider::new(&mut m.feather, 0..=64).suffix(" px"));
            });
            let img_size = Vec2::new(m.size[0] as f32, m.size[1] as f32);
            let shown = thumbs::fit(img_size, Vec2::new(720.0, 520.0), 4.0);
            let (rect, resp) = ui.allocate_exact_size(shown, Sense::drag());
            let p = ui.painter_at(rect);
            match &tex {
                Some(t) => {
                    p.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                None => {
                    p.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
                }
            }
            let scale = if img_size.x > 0.0 { rect.width() / img_size.x } else { 1.0 };
            let to_img = |q: Pos2| Pos2::new(((q.x - rect.min.x) / scale).clamp(0.0, img_size.x), ((q.y - rect.min.y) / scale).clamp(0.0, img_size.y));
            if resp.drag_started() {
                if let Some(q) = resp.interact_pointer_pos() {
                    m.strokes.push((vec![to_img(q)], m.radius, m.erase));
                }
            } else if resp.dragged() {
                if let (Some(q), Some(last)) = (resp.interact_pointer_pos(), m.strokes.last_mut()) {
                    last.0.push(to_img(q));
                }
            }
            let paint = Color32::from_rgba_unmultiplied(255, 255, 255, 150);
            for (pts, r, erase) in &m.strokes {
                let col = if *erase { Color32::from_rgba_unmultiplied(0, 0, 0, 150) } else { paint };
                let sp: Vec<Pos2> = pts.iter().map(|q| rect.min + q.to_vec2() * scale).collect();
                if sp.len() == 1 {
                    p.circle_filled(sp[0], r * scale, col);
                } else {
                    p.add(egui::Shape::line(sp, egui::Stroke::new(2.0_f32 * r * scale, col)));
                }
            }
            if let Some(h) = resp.hover_pos() {
                p.circle_stroke(h, m.radius * scale, egui::Stroke::new(1.0_f32, Color32::WHITE));
            }
            ui.add_space(S2);
            ui.horizontal(|ui| {
                if primary_button(ui, lang.t("Übernehmen", "Apply"), !m.strokes.is_empty() || m.invert).clicked() {
                    apply = true;
                }
                if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                    close = true;
                }
            });
        });
        if apply {
            if let Some(m) = self.img.mask.take() {
                let dir = self.dir.join(runner::WORK_DIR).join("masks");
                match write_mask(&m, &dir) {
                    Ok(p) => self.img.form.mask_image = p.to_string_lossy().to_string(),
                    Err(e) => self.img.notice = Some((format!("{} {e}", lang.t("Maske nicht gespeichert:", "Mask not saved:")), true)),
                }
            }
        } else if close {
            self.img.mask = None;
        }
    }
}

/// Erweitertes Bild und Maske im Arbeitsordner ablegen: (Bild, Maske, Breite, Höhe).
fn write_outpaint(src: &Path, o: &OutpaintEdit, dir: &Path) -> Result<(PathBuf, PathBuf, u32, u32), String> {
    let img = image::open(src).map_err(|e| e.to_string())?.to_rgba8();
    let (out, mask) = crate::imagegen::outpaint::extend(&img, o.margins, o.overlap, params::MAX_SIDE)?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let stamp = now_secs();
    let ip = dir.join(format!("outpaint-{stamp}.png"));
    let mp = dir.join(format!("outpaint-{stamp}-mask.png"));
    out.save(&ip).map_err(|e| e.to_string())?;
    mask.save(&mp).map_err(|e| e.to_string())?;
    Ok((ip, mp, out.width(), out.height()))
}

/// Maske rastern (weiß = neu malen; umgekehrt und mit weichem Rand, #484) und als PNG im Arbeitsordner ablegen.
fn write_mask(m: &MaskEdit, dir: &Path) -> Result<PathBuf, String> {
    let mut img = rasterize_mask(m.size, &m.strokes);
    if m.invert {
        img = crate::imagegen::outpaint::invert(&img);
    }
    img = crate::imagegen::outpaint::feather(&img, m.feather);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let p = dir.join(format!("mask-{}-{}.png", now_secs(), m.strokes.len()));
    img.save(&p).map_err(|e| e.to_string())?;
    Ok(p)
}

/// Striche in ein Graustufenbild malen (Kreise entlang der Linie).
fn rasterize_mask(size: [u32; 2], strokes: &[(Vec<Pos2>, f32, bool)]) -> image::GrayImage {
    let (w, h) = (size[0].max(1), size[1].max(1));
    let mut img = image::GrayImage::new(w, h);
    let mut disk = |c: Pos2, r: f32, v: u8| {
        let (x0, x1) = ((c.x - r).floor().max(0.0) as u32, ((c.x + r).ceil().max(0.0) as u32).min(w - 1));
        let (y0, y1) = ((c.y - r).floor().max(0.0) as u32, ((c.y + r).ceil().max(0.0) as u32).min(h - 1));
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (dx, dy) = (x as f32 + 0.5 - c.x, y as f32 + 0.5 - c.y);
                if dx * dx + dy * dy <= r * r {
                    img.put_pixel(x, y, image::Luma([v]));
                }
            }
        }
    };
    for (pts, r, erase) in strokes {
        let v = if *erase { 0 } else { 255 };
        let step = (r / 3.0).max(1.0);
        for (i, p) in pts.iter().enumerate() {
            disk(*p, *r, v);
            if let Some(q) = pts.get(i + 1) {
                let d = (*q - *p).length();
                let n = (d / step).ceil() as usize;
                for k in 1..n {
                    disk(*p + (*q - *p) * (k as f32 / n as f32), *r, v);
                }
            }
        }
    }
    img
}

trait StrongIf {
    fn strong_if(self, on: bool) -> Self;
}

impl StrongIf for RichText {
    fn strong_if(self, on: bool) -> Self {
        if on { self.strong() } else { self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imagegen::scan::ModelFile;

    #[test]
    fn masks_are_painted_white_and_erased_black() {
        let strokes = vec![(vec![Pos2::new(5.0, 5.0), Pos2::new(25.0, 5.0)], 2.0, false), (vec![Pos2::new(15.0, 5.0)], 2.0, true)];
        let m = rasterize_mask([32, 16], &strokes);
        assert_eq!(m.get_pixel(5, 5)[0], 255);
        assert_eq!(m.get_pixel(24, 5)[0], 255, "die Linie ist durchgehend");
        assert_eq!(m.get_pixel(15, 5)[0], 0, "radiert");
        assert_eq!(m.get_pixel(5, 14)[0], 0, "außerhalb bleibt schwarz");
    }

    #[test]
    fn adopted_parameters_map_models_and_loras_by_name() {
        let dir = std::env::temp_dir().join(format!("paneldeck-test-img-adopt-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let ck = dir.join("dreamshaper.safetensors");
        let _ = std::fs::write(&ck, b"x");
        let mk = |p: &Path, cat: Category, rel: &str| ModelFile { path: p.to_path_buf(), category: cat, root: 0, rel: rel.into(), size: 1, modified: None, format: crate::imagegen::meta::Format::of(p), refused: None };
        let found = Found { files: vec![mk(&ck, Category::Checkpoint, "dreamshaper.safetensors"), mk(&dir.join("detail.safetensors"), Category::Lora, "sub/detail.safetensors")], missing_roots: vec![] };
        let parsed = params::Parsed { params: GenParams { prompt: "a cat".into(), model: "C:\\elsewhere\\x.safetensors".into(), mode: Mode::Upscale, ..Default::default() }, seed: Some(42), model_name: Some("dreamshaper".into()), lora_names: vec![("detail".into(), 0.6), ("gone".into(), 1.0)] };
        let (p, missing) = adopt(&found, parsed, "keep", &[]);
        assert_eq!(p.model, ck.to_string_lossy());
        assert_eq!(p.loras, vec![LoraRef { rel: "sub/detail.safetensors".into(), strength: 0.6 }]);
        assert_eq!(p.seed, 42);
        assert_eq!(p.mode, Mode::Txt2img, "Hochskalieren wird nicht übernommen");
        assert_eq!(missing, vec!["gone".to_string()]);
        let parsed = params::Parsed { params: GenParams::default(), seed: None, model_name: Some("unknown".into()), lora_names: vec![] };
        let (p, missing) = adopt(&found, parsed, "keep", &[]);
        assert_eq!((p.model.as_str(), missing), ("keep", vec!["unknown".to_string()]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn foreign_paths_from_an_image_are_never_used_directly() {
        // Review 3.10.0: Pfade aus einem Bild (auch vorhandene Dateien, Pickle-Dateien, Netzpfade) nur über `found`
        let dir = std::env::temp_dir().join(format!("paneldeck-test-img-foreign-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let own = dir.join("checkpoints").join("own.safetensors");
        let outside = dir.join("outside.ckpt");
        let _ = std::fs::write(&outside, b"pickle");
        let mk = |p: &Path, cat: Category, rel: &str| ModelFile { path: p.to_path_buf(), category: cat, root: 0, rel: rel.into(), size: 1, modified: None, format: crate::imagegen::meta::Format::of(p), refused: crate::imagegen::meta::is_pickle(p).then_some(scan::Refused::Pickle) };
        let vae = dir.join("vae").join("good.safetensors");
        let found = Found {
            files: vec![mk(&own, Category::Checkpoint, "own.safetensors"), mk(&vae, Category::Vae, "good.safetensors"), mk(&dir.join("vae").join("bad.pt"), Category::Vae, "bad.pt")],
            missing_roots: vec![],
        };
        let gallery = dir.join("gallery");
        let take = |gp: GenParams, own_dirs: &[PathBuf]| adopt(&found, params::Parsed { params: gp, seed: None, model_name: None, lora_names: vec![] }, "keep", own_dirs).0;
        // vorhandene Datei außerhalb der Modellordner (Pickle) und Netzpfade: nie übernommen
        let p = take(GenParams { model: outside.to_string_lossy().into(), vae: r"\\attacker\share\bad.pt".into(), upscaler: r"\\attacker\share\4x.safetensors".into(), ..Default::default() }, &[]);
        assert_eq!((p.model.as_str(), p.vae.as_str(), p.upscaler.as_str()), ("keep", "", ""));
        // Netzpfad mit dem Namen einer gefundenen Datei: die gefundene Datei, nicht der Netzpfad
        let p = take(GenParams { model: r"\\attacker\share\own.safetensors".into(), vae: "//attacker/share/good.safetensors".into(), ..Default::default() }, &[]);
        assert_eq!((p.model, p.vae), (own.to_string_lossy().to_string(), vae.to_string_lossy().to_string()));
        // genau der Pfad einer gefundenen Datei (eigene Galerie)
        assert_eq!(take(GenParams { model: own.to_string_lossy().into(), ..Default::default() }, &[]).model, own.to_string_lossy());
        // Eingabebild und Maske: aus einem fremden Bild nie, aus der eigenen Galerie nur aus den eigenen Ordnern
        let inside = gallery.join("2026-12").join("a.png").to_string_lossy().to_string();
        let p = take(GenParams { init_image: inside.clone(), mask_image: inside.clone(), ..Default::default() }, &[]);
        assert_eq!((p.init_image.as_str(), p.mask_image.as_str()), ("", ""), "hineingezogenes Bild");
        let own_dirs = vec![gallery.clone()];
        assert_eq!(take(GenParams { init_image: inside.clone(), ..Default::default() }, &own_dirs).init_image, inside, "eigene Galerie");
        let escape = format!("{}{}..{}x.png", gallery.display(), std::path::MAIN_SEPARATOR, std::path::MAIN_SEPARATOR);
        for bad in [r"\\attacker\share\in.png".to_string(), "//attacker/share/in.png".into(), dir.join("in.png").to_string_lossy().to_string(), escape, "in.png".into()] {
            assert_eq!(take(GenParams { init_image: bad.clone(), mask_image: bad.clone(), ..Default::default() }, &own_dirs).init_image, "", "{bad}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn foreign_encoders_controlnet_and_chain_paths_are_mapped_or_dropped() {
        // #484: dieselben Regeln für Text-Encoder, ControlNet und die Pfade der Kette
        use crate::imagegen::chain::{Chain, HiresStage, Stage, UpscaleStage};
        use crate::imagegen::control::Control;
        let dir = std::env::temp_dir().join(format!("paneldeck-test-img-foreign484-{}", std::process::id()));
        let mk = |p: &Path, cat: Category, rel: &str| ModelFile { path: p.to_path_buf(), category: cat, root: 0, rel: rel.into(), size: 1, modified: None, format: crate::imagegen::meta::Format::of(p), refused: None };
        let clip = dir.join("text_encoders").join("clip_l.safetensors");
        let cn = dir.join("controlnet").join("canny.safetensors");
        let found = Found { files: vec![mk(&clip, Category::TextEncoder, "clip_l.safetensors"), mk(&cn, Category::ControlNet, "canny.safetensors")], missing_roots: vec![] };
        let gallery = dir.join("gallery");
        let inside = gallery.join("c.png").to_string_lossy().to_string();
        let ctl = |image: &str| Some(Control { model: r"\\attacker\share\canny.safetensors".into(), image: image.into(), ..Default::default() });
        let gp = GenParams {
            encoders: crate::imagegen::encoders::Encoders { clip_l: r"\\attacker\share\clip_l.safetensors".into(), t5xxl: "/elsewhere/t5xxl.gguf".into(), ..Default::default() },
            control: ctl(r"\\attacker\share\pose.png"),
            chain: Some(Chain { stages: vec![Stage::Upscale(UpscaleStage { model: "/x/4x.safetensors".into(), ..Default::default() }), Stage::Hires(HiresStage { control: ctl(&inside), ..Default::default() })] }),
            ..Default::default()
        };
        let (p, missing) = adopt(&found, params::Parsed { params: gp.clone(), seed: None, model_name: None, lora_names: vec![] }, "keep", &[]);
        assert_eq!((p.encoders.clip_l.as_str(), p.encoders.t5xxl.as_str()), (clip.to_string_lossy().as_ref(), ""));
        let c = p.control.clone().unwrap();
        assert_eq!((c.model.as_str(), c.image.as_str()), (cn.to_string_lossy().as_ref(), ""), "Steuerbild aus fremden Daten nie");
        let ch = p.chain.clone().unwrap();
        let Stage::Upscale(u) = &ch.stages[0] else { panic!() };
        let Stage::Hires(h) = &ch.stages[1] else { panic!() };
        assert_eq!((u.model.as_str(), h.control.as_ref().unwrap().image.as_str()), ("", ""));
        assert!(missing.contains(&"t5xxl.gguf".to_string()) && missing.contains(&"4x.safetensors".to_string()), "{missing:?}");
        // eigene Galerie: Steuerbild aus den eigenen Ordnern bleibt
        let (p, _) = adopt(&found, params::Parsed { params: gp, seed: None, model_name: None, lora_names: vec![] }, "keep", &[gallery]);
        let Stage::Hires(h) = &p.chain.unwrap().stages[1] else { panic!() };
        assert_eq!(h.control.as_ref().unwrap().image, inside);
    }

    #[test]
    fn dropped_files_are_read_only_up_to_the_limit() {
        let f = std::env::temp_dir().join(format!("paneldeck-test-img-drop-{}.png", std::process::id()));
        std::fs::write(&f, vec![7u8; 100]).unwrap();
        assert_eq!(read_limited(&f, 100).map(|b| b.len()), Some(100));
        assert_eq!(read_limited(&f, 99), None, "zu groß");
        assert_eq!(read_limited(&f.with_extension("missing"), 10), Some(Vec::new()), "nicht lesbar = leer");
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn job_titles_and_durations_read_well() {
        let j = Job { id: 1, origin: Origin::User, params: GenParams { prompt: "a cat".into(), batch: 2, variants: 2, ..Default::default() }, state: State::Queued, created: 0, progress: Default::default(), cancel: false, images: vec![] };
        assert_eq!(job_title(&j, Lang::En), "Text → image · a cat · 4 images");
        assert_eq!(job_title(&j, Lang::De), "Text → Bild · a cat · 4 Bilder");
        assert_eq!(fmt_dur(Duration::from_secs(65)), "1 min 05 s");
        assert_eq!(fmt_dur(Duration::from_secs(9)), "9 s");
        for s in [State::Queued, State::Running, State::Done, State::Failed("x".into()), State::Cancelled] {
            assert!(!state_word(&s, Lang::De).0.is_empty() && !state_word(&s, Lang::En).0.is_empty());
        }
    }
}
