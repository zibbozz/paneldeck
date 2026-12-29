//! Arbeitet die Warteschlange ab (#483): ein Hintergrund-Thread nimmt den nächsten Auftrag, prüft den Speicher (Konflikt
//! mit geladenen Sprachmodellen → Entscheidung des Nutzers), holt den passenden sd-server (lädt ihn bei Bedarf), schickt je
//! Durchgang („N Varianten“, fortlaufender Seed) eine Anfrage, liest Fortschritt und Vorschau, bricht auf Wunsch ab und
//! legt die fertigen Bilder samt Parametern in der Galerie ab. Hochskalieren läuft über `sd-cli`.
//!
//! „Sprachmodell vorübergehend entladen“: die entladenen Sprachmodelle werden gemerkt und, sobald die Warteschlange leer
//! ist, zum Wiederladen gemeldet ([`Runner::take_reload_due`]; laden kann nur die Oberfläche, die ihre Startargumente
//! kennt). Mit `image_gen.reload_llm = false` bleiben sie entladen.
//!
//! Kennt kein egui; die Oberfläche fragt [`Runner::view`] ab.

use super::chain::{self, tiles, Chain, DetailStage, HiresStage, Stage, UpscaleStage};
use super::client;
use super::control::{encode_png, Control};
use super::encoders;
use super::gallery::Gallery;
use super::layout::Category;
use super::meta::Encoder;
use super::params;
use super::scan::Found;
use super::memory::{self, Choice, Decision, LoadedLlm};
use super::params::{GenParams, Mode};
use super::queue::{AddError, Job, Origin, Placement, Progress, Queue, State};
use super::server::{self, Lease, Parts, Spec};
use super::settings::{Build, ImageGenSettings};
use crate::llm::llamacpp::memory::{Free, Need};
use crate::state::Lang;
use image::RgbaImage;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Abstand der Abfragen bei sd-server.
const POLL: Duration = Duration::from_millis(300);
/// Vorschau alle so viele Schritte.
pub const PREVIEW_EVERY: u32 = 2;
/// So lange wartet ein Abbruch auf die Bestätigung von sd-server.
const CANCEL_WAIT: Duration = Duration::from_secs(15);

/// Was der Runner braucht (aus Einstellungen und Datenordner).
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub settings: ImageGenSettings,
    pub data_dir: PathBuf,
}

impl Config {
    pub fn roots(&self) -> Vec<PathBuf> {
        self.settings.roots(&self.data_dir)
    }

    /// Arbeitsordner von sd-server und sd-cli.
    pub fn work_dir(&self) -> PathBuf {
        self.data_dir.join(WORK_DIR)
    }
}

/// Arbeitsordner im Datenordner (nie in der Sicherung).
pub const WORK_DIR: &str = "imagegen-work";

/// Geladene Sprachmodelle von Paneldeck (in Tests ersetzbar).
pub trait LlmControl: Send + Sync {
    fn loaded(&self) -> Vec<LoadedLlm>;
    fn unload(&self, llms: &[LoadedLlm]);
}

struct LlamaControl;

impl LlmControl for LlamaControl {
    fn loaded(&self) -> Vec<LoadedLlm> {
        memory::loaded_llms()
    }

    fn unload(&self, llms: &[LoadedLlm]) {
        use crate::llm::llamacpp::manager::{manager, Key, StopReason};
        for l in llms {
            manager().stop(&Key::new(&l.server, &l.model), StopReason::Swapped);
        }
    }
}

type FreeFn = Arc<dyn Fn(Build) -> Free + Send + Sync>;

/// Stand für die Oberfläche.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub running: Option<Job>,
    pub pending: Vec<Job>,
    pub done: Vec<Job>,
    pub paused: bool,
}

pub struct Runner {
    queue: Mutex<Queue>,
    cv: Condvar,
    cfg: Mutex<Option<Config>>,
    servers: &'static server::Manager,
    llm: Mutex<Arc<dyn LlmControl>>,
    free: Mutex<FreeFn>,
    decisions: Mutex<Vec<(u64, Choice)>>,
    /// Abbruch des laufenden Auftrags (für das Warten auf den Server).
    cancel: Mutex<Option<(u64, Arc<AtomicBool>)>>,
    unloaded: Mutex<Vec<LoadedLlm>>,
    reload_due: Mutex<Vec<LoadedLlm>>,
    started: AtomicBool,
    quit: AtomicBool,
}

pub fn runner() -> &'static Runner {
    static R: OnceLock<Runner> = OnceLock::new();
    R.get_or_init(|| Runner::new(server::manager()))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Zufälliger Seed (0 … 2³²−1, wie A1111).
fn random_seed() -> i64 {
    let mut b = [0u8; 4];
    if getrandom::fill(&mut b).is_err() {
        return (now_secs() & 0xFFFF_FFFF) as i64;
    }
    i64::from(u32::from_le_bytes(b))
}

fn size_of(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

/// Ein Durchgang an sd-server für die Fortschrittsanzeige.
struct Pass {
    /// Eigene Stufe (Kette); leer = die von sd-server.
    stage: String,
    variant: u32,
    variants: u32,
    batch: u32,
    steps: u32,
}

/// Bild auf durch 8 teilbare Maße bringen (sd-server verlangt sie; Zwischenbilder einer Kette haben sie meist schon).
fn round8(img: RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    let r = |v: u32| ((v + 4) / 8 * 8).max(8);
    if (w, h) == (r(w), r(h)) {
        img
    } else {
        image::imageops::resize(&img, r(w), r(h), image::imageops::FilterType::Lanczos3)
    }
}

/// „Nur maskierter Bereich“ (#484): das ganze Bild, die Maske des Ausschnitts zum Zurücksetzen, der Ausschnitt und die
/// Rechengröße samt Eingabebild und Maske für die Anfrage.
struct Masked {
    full: RgbaImage,
    paste: image::GrayImage,
    outer: tiles::Rect,
    w: u32,
    h: u32,
    init_b64: String,
    mask_b64: String,
}

impl Masked {
    /// Plan aus Eingabebild und Maske (beide auf die Auftragsgröße gebracht); `Ok(None)` = leere Maske (ganzes Bild).
    fn plan(p: &GenParams, pad: u32) -> Result<Option<Masked>, String> {
        let (w, h) = (p.width, p.height);
        let full = image::open(&p.init_image).map_err(|e| format!("{}: {e}", p.init_image))?.resize_exact(w, h, image::imageops::FilterType::Lanczos3).to_rgba8();
        let mask = image::open(&p.mask_image).map_err(|e| format!("{}: {e}", p.mask_image))?.to_luma8();
        let mask = image::imageops::resize(&mask, w, h, image::imageops::FilterType::Triangle);
        let family = super::scan::info(Path::new(&p.model)).map(|i| i.family).unwrap_or(super::meta::Family::Unknown);
        let Some((outer, sw, sh)) = super::outpaint::plan_masked(&mask, pad.min(512), family.sizes()[0].0, params::MAX_SIDE) else { return Ok(None) };
        let crop = image::DynamicImage::ImageRgba8(full.clone()).crop_imm(outer.x, outer.y, outer.w, outer.h);
        let init_b64 = encode_png(&crop.resize_exact(sw, sh, image::imageops::FilterType::Lanczos3)).map(|b| crate::mcp::base64(&b))?;
        let mcrop = image::imageops::crop_imm(&mask, outer.x, outer.y, outer.w, outer.h).to_image();
        let mask_b64 = encode_png(&image::DynamicImage::ImageLuma8(image::imageops::resize(&mcrop, sw, sh, image::imageops::FilterType::Triangle))).map(|b| crate::mcp::base64(&b))?;
        Ok(Some(Masked { full, paste: mcrop, outer, w: sw, h: sh, init_b64, mask_b64 }))
    }

    /// Ergebnis des Ausschnitts in das ganze Bild setzen.
    fn finish(&self, png: &[u8]) -> Result<Vec<u8>, String> {
        let patch = image::load_from_memory(png).map_err(|e| e.to_string())?.to_rgba8();
        let patch = image::imageops::resize(&patch, self.outer.w, self.outer.h, image::imageops::FilterType::Lanczos3);
        let mut img = self.full.clone();
        tiles::paste_masked(&mut img, &patch, &self.paste, self.outer);
        encode_png(&image::DynamicImage::ImageRgba8(img))
    }
}

/// Parameter eines Bildes mit dem aufgelösten Prompt (#484 Wildcards); die Vorlage bleibt daneben stehen.
fn with_prompt(p: &GenParams, prompt: &str, negative: &str) -> GenParams {
    let mut one = p.clone();
    if prompt != p.prompt {
        one.prompt_template = p.prompt.clone();
    }
    one.prompt = prompt.to_string();
    one.negative = negative.to_string();
    one
}

/// Schutz in der Tiefe (Review 3.10.0): Modell, VAE bzw. Hochskalierer auf einem Netzpfad nur aus einem eingetragenen
/// Modellordner – sonst erreichte schon der Start (Größe, Laden) einen fremden Rechner. Geprüft vor jedem Dateizugriff.
fn remote_refused(files: &[&str], cfg: &Config, lang: Lang) -> Option<State> {
    let roots = cfg.roots();
    let bad = files.iter().find(|f| !f.trim().is_empty() && !super::params::remote_allowed(f, &roots))?;
    Some(State::Failed(match lang {
        Lang::De => format!("„{bad}“ liegt auf einem Netzpfad außerhalb der Modellordner und wird nicht geladen."),
        Lang::En => format!("“{bad}” is on a network path outside the model folders and is not loaded."),
    }))
}

impl Runner {
    pub fn new(servers: &'static server::Manager) -> Runner {
        Runner {
            queue: Mutex::new(Queue::new()),
            cv: Condvar::new(),
            cfg: Mutex::new(None),
            servers,
            llm: Mutex::new(Arc::new(LlamaControl)),
            free: Mutex::new(Arc::new(|b| memory::free_now(b, memory::vram_from_llama))),
            decisions: Mutex::new(Vec::new()),
            cancel: Mutex::new(None),
            unloaded: Mutex::new(Vec::new()),
            reload_due: Mutex::new(Vec::new()),
            started: AtomicBool::new(false),
            quit: AtomicBool::new(false),
        }
    }

    fn q(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Einstellungen und Datenordner (die App ruft das beim Start und nach jeder Änderung).
    pub fn configure(&self, cfg: Config) {
        self.servers.set_work_dir(cfg.work_dir());
        *self.cfg.lock().unwrap_or_else(|e| e.into_inner()) = Some(cfg);
        self.cv.notify_all();
    }

    pub fn set_llm_control(&self, c: Arc<dyn LlmControl>) {
        *self.llm.lock().unwrap_or_else(|e| e.into_inner()) = c;
    }

    pub fn set_free(&self, f: FreeFn) {
        *self.free.lock().unwrap_or_else(|e| e.into_inner()) = f;
    }

    /// Hintergrund-Thread starten (einmal).
    pub fn start(&'static self) {
        if !self.started.swap(true, Ordering::SeqCst) {
            let _ = std::thread::Builder::new().name("imagegen-runner".into()).spawn(move || self.work());
        }
    }

    /// Auftrag einreihen.
    pub fn submit(&self, params: GenParams, origin: Origin, place: Placement) -> Result<u64, AddError> {
        let id = self.q().add(params, origin, place, now_secs())?;
        self.cv.notify_all();
        Ok(id)
    }

    pub fn cancel(&self, id: u64) -> bool {
        let ok = self.q().cancel(id);
        if let Some((rid, flag)) = self.cancel.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            if *rid == id {
                flag.store(true, Ordering::SeqCst);
            }
        }
        self.cv.notify_all();
        ok
    }

    pub fn shift(&self, id: u64, up: bool) -> bool {
        self.q().shift(id, up)
    }

    pub fn move_to(&self, id: u64, index: usize) -> bool {
        self.q().move_to(id, index)
    }

    pub fn set_paused(&self, on: bool) {
        self.q().set_paused(on);
        self.cv.notify_all();
    }

    /// Entscheidung im Band bei einem Speicherkonflikt.
    pub fn decide(&self, id: u64, c: Choice) {
        self.decisions.lock().unwrap_or_else(|e| e.into_inner()).push((id, c));
        self.cv.notify_all();
    }

    pub fn view(&self) -> View {
        let q = self.q();
        View { running: q.running().cloned(), pending: q.pending().to_vec(), done: q.done().to_vec(), paused: q.paused() }
    }

    pub fn job(&self, id: u64) -> Option<Job> {
        self.q().get(id).cloned()
    }

    /// Stelle in der Warteschlange (0 = läuft, 1 = als Nächstes, `None` = nicht wartend).
    pub fn position(&self, id: u64) -> Option<usize> {
        self.q().position(id)
    }

    /// Auf das Ende eines Auftrags warten (#484, Agenten): höchstens `max`, oder bis `stop` gesetzt wird. Liefert den
    /// letzten Stand (`None` = unbekannte Kennung).
    pub fn wait_finished(&self, id: u64, max: Duration, stop: Option<&AtomicBool>) -> Option<Job> {
        let until = Instant::now() + max;
        let mut g = self.q();
        loop {
            let j = g.get(id).cloned()?;
            if j.state.finished() || Instant::now() >= until || stop.is_some_and(|s| s.load(Ordering::SeqCst)) {
                return Some(j);
            }
            g = self.cv.wait_timeout(g, Duration::from_millis(200)).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0);
        }
    }

    /// Eingestellter Datenordner (für Agenten-Werkzeuge, #484).
    pub fn config(&self) -> Option<Config> {
        self.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Sprachmodelle, die wieder geladen werden sollen (die Warteschlange ist leer).
    pub fn take_reload_due(&self) -> Vec<LoadedLlm> {
        std::mem::take(&mut *self.reload_due.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Paneldeck schließt: laufenden Auftrag abbrechen, Thread beenden.
    pub fn shutdown(&self) {
        self.quit.store(true, Ordering::SeqCst);
        if let Some((_, f)) = self.cancel.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            f.store(true, Ordering::SeqCst);
        }
        self.cv.notify_all();
    }

    fn work(&'static self) {
        let mut gallery: Option<(PathBuf, Gallery)> = None;
        loop {
            if self.quit.load(Ordering::SeqCst) {
                return;
            }
            let job = {
                let mut q = self.q();
                match q.start_next() {
                    Some(j) => j,
                    None => {
                        let idle = q.running().is_none() && q.pending().is_empty();
                        drop(q);
                        if idle {
                            self.queue_empty();
                        }
                        let g = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                        let _ = self.cv.wait_timeout(g, Duration::from_millis(500));
                        continue;
                    }
                }
            };
            let flag = Arc::new(AtomicBool::new(false));
            *self.cancel.lock().unwrap_or_else(|e| e.into_inner()) = Some((job.id, flag.clone()));
            let cfg = self.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let lang = crate::state::lang();
            let state = match cfg {
                None => State::Failed(lang.t("Bildgenerierung ist noch nicht eingerichtet.", "Image generation is not set up yet.").into()),
                Some(cfg) => {
                    if gallery.as_ref().is_none_or(|(d, _)| *d != cfg.data_dir) {
                        gallery = Gallery::open(&cfg.data_dir).ok().map(|g| (cfg.data_dir.clone(), g));
                    }
                    match gallery.as_ref() {
                        None => State::Failed(lang.t("Die Galerie (gallery.db) lässt sich nicht öffnen.", "The gallery (gallery.db) cannot be opened.").into()),
                        Some((_, g)) => self.process(&job, &cfg, g, &flag, lang),
                    }
                }
            };
            *self.cancel.lock().unwrap_or_else(|e| e.into_inner()) = None;
            self.q().finish(job.id, state);
            self.cv.notify_all();
        }
    }

    /// Warteschlange leer: vorübergehend entladene Sprachmodelle zum Wiederladen melden.
    fn queue_empty(&self) {
        let mut u = self.unloaded.lock().unwrap_or_else(|e| e.into_inner());
        if u.is_empty() {
            return;
        }
        let reload = self.cfg.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_none_or(|c| c.settings.reload_llm);
        let list = std::mem::take(&mut *u);
        if reload {
            self.reload_due.lock().unwrap_or_else(|e| e.into_inner()).extend(list);
        }
    }

    fn set_progress(&self, id: u64, f: impl FnOnce(&mut Progress)) {
        self.q().update_running(id, |j| f(&mut j.progress));
        self.cv.notify_all();
    }

    fn cancelled(&self, id: u64, flag: &AtomicBool) -> bool {
        flag.load(Ordering::SeqCst) || self.q().cancel_requested(id) || self.quit.load(Ordering::SeqCst)
    }

    fn spec_for(&self, p: &GenParams, cfg: &Config, parts: Parts) -> Spec {
        Spec {
            model: PathBuf::from(&p.model),
            vae: (!p.vae.trim().is_empty()).then(|| PathBuf::from(&p.vae)),
            roots: cfg.roots(),
            program: cfg.settings.program.clone(),
            build: cfg.settings.build,
            force_cpu: false,
            idle: cfg.settings.idle(),
            parts,
            offload_to_cpu: p.offload_to_cpu,
            max_vram_gb: p.max_vram_gb,
        }
    }

    /// Teile für den Server (#484): eigene Text-Encoder (Flux/SD3 ohne eigene) und ControlNet. `Err` = Meldung.
    fn parts_for(&self, p: &GenParams, control_model: Option<&str>, found: &Found, lang: Lang) -> Result<Parts, String> {
        let info = super::scan::info(Path::new(&p.model)).ok();
        let mut parts = Parts::default();
        if encoders::diffusion_only(info.as_ref(), &p.encoders) {
            let family = info.map(|i| i.family).unwrap_or_default();
            let picked = encoders::pick(family, &p.encoders, found, &|path: &Path| super::scan::info(path).ok().and_then(|i| i.encoder));
            let miss = encoders::missing(family, &picked);
            if !miss.is_empty() {
                return Err(encoders::missing_text(family, &miss, lang));
            }
            parts.diffusion_only = true;
            for (e, path) in picked {
                match e {
                    Encoder::ClipL => parts.clip_l = Some(path),
                    Encoder::ClipG => parts.clip_g = Some(path),
                    Encoder::T5xxl => parts.t5xxl = Some(path),
                    Encoder::Llm => parts.llm = Some(path),
                }
            }
        }
        parts.control_net = control_model.filter(|m| !m.trim().is_empty()).map(PathBuf::from);
        Ok(parts)
    }

    /// Modelle aus Ketten, ControlNet und eigenen Encodern müssen in einem Modellordner liegen (#484; eine fremde Vorlage
    /// lädt nie einen beliebigen Pfad).
    fn check_model_paths(p: &GenParams, found: &Found, lang: Lang) -> Result<(), String> {
        let mut want: Vec<(Category, String)> = Vec::new();
        if let Some(c) = &p.control {
            want.push((Category::ControlNet, c.model.clone()));
        }
        for e in p.encoders.all() {
            if !e.trim().is_empty() {
                want.push((Category::TextEncoder, e.clone()));
            }
        }
        if let Some(ch) = &p.chain {
            want.extend(ch.model_paths());
        }
        for (cat, path) in want {
            if found.usable_at(Path::new(&path), cat).is_none() {
                let n = super::params::lora_name(&path);
                let dir = cat.dir();
                return Err(match lang {
                    Lang::De => format!("„{n}“ liegt nicht im Ordner {dir} eines Modellordners (oder ist keine .safetensors/.gguf-Datei)."),
                    Lang::En => format!("“{n}” is not in the {dir} folder of a model folder (or is not a .safetensors/.gguf file)."),
                });
            }
        }
        Ok(())
    }

    /// Speicher prüfen; `Err` = Auftrag endet (abgebrochen).
    /// `Ok(true)` = mit „Speicher sparen“ (`--offload-to-cpu`) erzeugen, auf Wunsch des Nutzers im Band.
    fn check_memory(&self, job: &Job, spec: &Spec, cfg: &Config, flag: &AtomicBool) -> Result<bool, State> {
        if !cfg.settings.memory_check {
            return Ok(false);
        }
        let loaded = self.servers.loaded_spec();
        if loaded.as_ref().is_some_and(|l| l.same_server(spec)) {
            return Ok(false); // schon geladen: der Speicher ist belegt
        }
        let p = &job.params;
        let lora_root = cfg.settings.models_root(&cfg.data_dir).join(super::layout::Category::Lora.dir());
        let weights = size_of(&spec.model) + spec.vae.as_deref().map(size_of).unwrap_or(0) + spec.parts.files().map(|f| size_of(f)).sum::<u64>() + p.loras.iter().map(|l| size_of(&lora_root.join(&l.rel))).sum::<u64>();
        let family = super::scan::info(&spec.model).map(|i| i.family).unwrap_or(super::meta::Family::Unknown);
        let build = cfg.settings.build;
        let need = memory::estimate(&memory::JobSize { weights, family, width: p.width, height: p.height, tiling: p.tiling, build });
        let released = loaded.map(|l| {
            let fam = super::scan::info(&l.model).map(|i| i.family).unwrap_or(super::meta::Family::Unknown);
            memory::estimate(&memory::JobSize { weights: size_of(&l.model), family: fam, width: 512, height: 512, tiling: true, build })
        });
        let llm = self.llm.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let free = (self.free.lock().unwrap_or_else(|e| e.into_inner()).clone())(build);
        let Decision::Conflict(c) = memory::decide(need, free, released.unwrap_or(Need::default()), &llm.loaded()) else { return Ok(false) };
        self.q().update_running(job.id, |j| j.state = State::NeedsDecision(c.clone()));
        self.cv.notify_all();
        let choice = loop {
            if self.cancelled(job.id, flag) {
                break Choice::Cancel;
            }
            let found = {
                let mut d = self.decisions.lock().unwrap_or_else(|e| e.into_inner());
                d.iter().position(|(id, _)| *id == job.id).map(|i| d.remove(i).1)
            };
            if let Some(c) = found {
                break c;
            }
            let g = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self.cv.wait_timeout(g, Duration::from_millis(200));
        };
        self.q().update_running(job.id, |j| j.state = State::Running);
        match choice {
            Choice::Cancel => Err(State::Cancelled),
            Choice::GenerateAnyway => Ok(false),
            Choice::GenerateSavingMemory => Ok(true),
            Choice::UnloadLlmTemporarily => {
                llm.unload(&c.llms);
                let mut u = self.unloaded.lock().unwrap_or_else(|e| e.into_inner());
                for l in c.llms {
                    if !u.iter().any(|x| x.server == l.server && x.model == l.model) {
                        u.push(l);
                    }
                }
                Ok(false)
            }
        }
    }

    /// LoRAs auf die Kennungen von sd-server abbilden.
    fn map_loras(p: &mut GenParams, lease: &Lease, lang: Lang) -> Result<(), State> {
        let list = client::loras(&lease.caps);
        for l in &mut p.loras {
            match client::lora_id(&l.rel, 0, &list) {
                Some(id) => l.rel = id,
                None => {
                    let n = super::params::lora_name(&l.rel);
                    return Err(State::Failed(match lang {
                        Lang::De => format!("sd-server kennt die LoRA „{n}“ nicht (liegt sie im Ordner loras eines Modellordners?)."),
                        Lang::En => format!("sd-server does not know the LoRA “{n}” (is it in the loras folder of a model folder?)."),
                    }));
                }
            }
        }
        Ok(())
    }

    /// Steuerbild (#484) fertig machen: aus `c.image` (oder `fallback`, wenn leer), vorverarbeitet, in `w`×`h`, Base64.
    fn control_b64(c: &Control, fallback: Option<&image::DynamicImage>, crop: Option<tiles::Rect>, w: u32, h: u32) -> Result<String, State> {
        let src = if c.image.trim().is_empty() {
            match fallback {
                Some(i) => i.clone(),
                None => return Err(State::Failed(crate::state::lang().t("Kein Steuerbild für ControlNet.", "No control image for ControlNet.").into())),
            }
        } else {
            image::open(&c.image).map_err(|e| State::Failed(format!("{}: {e}", c.image)))?
        };
        // Bei Kacheln/Bereichen: das Steuerbild auf die Größe des ganzen Bildes bringen und denselben Ausschnitt nehmen.
        let src = match (crop, fallback) {
            (Some(r), Some(full)) if !c.image.trim().is_empty() => src.resize_exact(full.width(), full.height(), image::imageops::FilterType::Lanczos3).crop_imm(r.x, r.y, r.w, r.h),
            (Some(r), _) if c.image.trim().is_empty() => src.crop_imm(r.x, r.y, r.w, r.h),
            _ => src,
        };
        c.prepare(&src, w, h).map(|png| crate::mcp::base64(&png)).map_err(State::Failed)
    }

    /// Einen Auftrag an sd-server schicken und bis zum Ende verfolgen (Fortschritt, Vorschau, Abbruch). Liefert die PNGs.
    fn run_request(&self, job: &Job, lease: &Lease, req: &serde_json::Value, pass: Pass, started: Instant, flag: &AtomicBool, lang: Lang) -> Result<Vec<Vec<u8>>, State> {
        let sd_id = client::submit(lease.port, Some(&lease.key), req).map_err(|e| State::Failed(e.text(lang)))?;
        let stage_since = Instant::now();
        let mut cancel_sent: Option<Instant> = None;
        let result = loop {
            if self.cancelled(job.id, flag) && cancel_sent.is_none() {
                let _ = client::cancel(lease.port, Some(&lease.key), &sd_id);
                cancel_sent = Some(Instant::now());
            }
            if cancel_sent.is_some_and(|t| t.elapsed() > CANCEL_WAIT) {
                break Err(State::Cancelled);
            }
            match client::job(lease.port, Some(&lease.key), &sd_id) {
                Ok(st) => {
                    let elapsed = started.elapsed();
                    self.set_progress(job.id, |pr| {
                        if !pass.stage.is_empty() {
                            pr.stage = pass.stage.clone();
                        } else if pr.stage != st.stage && !st.stage.is_empty() {
                            pr.stage = st.stage.clone();
                        }
                        pr.step = st.completed.unwrap_or(pr.step);
                        pr.total_steps = st.total.unwrap_or(pass.steps);
                        pr.variant = pass.variant;
                        pr.variants = pass.variants;
                        pr.image = st.pass.max(1);
                        pr.images = pass.batch;
                        pr.elapsed = elapsed;
                        pr.stage_elapsed = if st.stage_elapsed_ms > 0 { Duration::from_millis(st.stage_elapsed_ms) } else { stage_since.elapsed() };
                        if let Some(b) = &st.preview {
                            pr.preview = Some(Arc::new(b.clone()));
                            pr.preview_step = st.preview_step;
                        }
                    });
                    match st.status.as_str() {
                        "completed" => break Ok(st.images),
                        "cancelled" => break Err(State::Cancelled),
                        "failed" => break Err(State::Failed(st.error.map(|e| e.text(lang)).unwrap_or_else(|| lang.t("sd-server meldet einen Fehler.", "sd-server reports an error.").into()))),
                        _ => {}
                    }
                }
                Err(e) if e.status == 404 => break Err(State::Failed(lang.t("sd-server hat den Auftrag vergessen (neu gestartet?).", "sd-server forgot the job (restarted?).").into())),
                Err(e) if e.status == 0 && self.servers.status_no(lease.no).is_none_or(|s| !s.phase.active()) => {
                    break Err(State::Failed(self.servers.status_no(lease.no).and_then(|s| s.message).unwrap_or_else(|| e.text(lang))));
                }
                Err(_) => {}
            }
            std::thread::sleep(POLL);
        };
        if cancel_sent.is_some() {
            return Err(State::Cancelled);
        }
        let pngs = result?;
        if pngs.is_empty() {
            return Err(State::Failed(lang.t("sd-server hat keine Bilder geliefert.", "sd-server returned no images.").into()));
        }
        Ok(pngs)
    }

    fn process(&'static self, job: &Job, cfg: &Config, gallery: &Gallery, flag: &AtomicBool, lang: Lang) -> State {
        let mut p = job.params.clone();
        if p.seed < 0 {
            p.seed = random_seed();
        }
        // Vorlage gilt nur für Bilder, deren Prompt hier aus Wildcards aufgelöst wird (#484)
        p.prompt_template.clear();
        let fixed = p.clone();
        self.q().update_running(job.id, |j| j.params = fixed);
        let started = Instant::now();
        if p.mode == Mode::Upscale {
            return self.upscale(job, &p, cfg, gallery, flag, lang);
        }
        if let Some(s) = remote_refused(&[&p.model, &p.vae], cfg, lang) {
            return s;
        }
        // #484: auch Steuerbilder (Auftrag und Kette) nie von einem fremden Rechner lesen
        let mut images: Vec<String> = p.control.iter().map(|c| c.image.clone()).collect();
        if let Some(ch) = &p.chain {
            ch.clone().paths_mut(|cat, v| {
                if cat.is_none() {
                    images.push(v.clone());
                }
            });
        }
        if let Some(s) = remote_refused(&images.iter().map(String::as_str).collect::<Vec<_>>(), cfg, lang) {
            return s;
        }
        // #484: Modellordner durchsuchen (Text-Encoder, ControlNet, Modelle der Kette).
        let found = super::scan::scan(&cfg.roots());
        if let Err(e) = Self::check_model_paths(&p, &found, lang) {
            return State::Failed(e);
        }
        let parts = match self.parts_for(&p, p.control.as_ref().map(|c| c.model.as_str()), &found, lang) {
            Ok(x) => x,
            Err(e) => return State::Failed(e),
        };
        let mut spec = self.spec_for(&p, cfg, parts.clone());
        match self.check_memory(job, &spec, cfg, flag) {
            Err(s) => return s,
            Ok(true) => {
                // Wahl im Speicher-Band: nur für diesen Auftrag, steht danach auch im Bild
                p.offload_to_cpu = true;
                spec = self.spec_for(&p, cfg, parts);
            }
            Ok(false) => {}
        }
        self.set_progress(job.id, |pr| {
            pr.stage = "loading".into();
            pr.variants = p.xy.as_ref().map_or(p.variants.max(1), |xy| xy.cells().len() as u32);
            pr.images = p.batch.max(1);
        });
        let lease = match self.servers.acquire(&spec, flag) {
            Ok(l) => l,
            Err(_) if self.cancelled(job.id, flag) => return State::Cancelled,
            Err(e) => return State::Failed(e),
        };
        let mut req_params = p.clone();
        if let Err(s) = Self::map_loras(&mut req_params, &lease, lang) {
            return s;
        }
        let read_b64 = |path: &str| -> Result<Option<String>, State> {
            if path.trim().is_empty() {
                return Ok(None);
            }
            std::fs::read(path).map(|b| Some(crate::mcp::base64(&b))).map_err(|e| State::Failed(format!("{path}: {e}")))
        };
        let (init, mask) = match (read_b64(&p.init_image), read_b64(&p.mask_image)) {
            (Ok(i), Ok(m)) => (i, m),
            (Err(e), _) | (_, Err(e)) => return e,
        };
        // „Nur maskierter Bereich“ (#484)
        let masked = match (p.mode, p.masked_only) {
            (Mode::Inpaint, Some(pad)) => match Masked::plan(&p, pad) {
                Ok(m) => m,
                Err(e) => return State::Failed(e),
            },
            _ => None,
        };
        let (cw, ch) = masked.as_ref().map_or((p.width, p.height), |m| (m.w, m.h));
        let control = match &p.control {
            Some(c) => match Self::control_b64(c, None, None, cw, ch) {
                Ok(b) => Some((c.clone(), b)),
                Err(s) => return s,
            },
            None => None,
        };
        let model_name = spec.model_name();
        let chain = p.chain.clone().filter(|c| c.is_active());
        let mut images: Vec<String> = Vec::new();
        // Mit Kette: erst alle Grundbilder, dann (Server frei) die Stufen je Bild.
        let mut base: Vec<(Vec<u8>, i64, GenParams)> = Vec::new();
        // Durchgänge: Varianten oder die Zellen des Vergleichsrasters (#484) – je (Parameter fürs Bild, für die Anfrage, Seed)
        let passes: Vec<(GenParams, GenParams, i64)> = match &p.xy {
            Some(xy) => {
                let mut v = Vec::new();
                for c in xy.cells() {
                    match (xy.cell(&p, c), xy.cell(&req_params, c)) {
                        (Ok((a, s)), Ok((b, _))) => v.push((a, b, s)),
                        (Err(e), _) | (_, Err(e)) => return State::Failed(e.text(lang)),
                    }
                }
                v
            }
            None => (0..p.variants.max(1)).map(|v| (p.clone(), req_params.clone(), p.seed.saturating_add(i64::from(v) * i64::from(p.batch.max(1))))).collect(),
        };
        let n_pass = passes.len() as u32;
        // Wildcards (#484, Schalter image_gen.wildcards): je Durchgang mit seinem Seed aufgelöst. Nur für eigene Aufträge:
        // Prompts von Agenten bleiben wörtlich (sonst läsen sie über ihre Bilder die Wildcard-Dateien des Nutzers).
        let wild = cfg.settings.wildcards && job.origin.is_user() && (super::wildcards::has_syntax(&p.prompt) || super::wildcards::has_syntax(&p.negative));
        let mut wild_src = super::wildcards::Files::new(&cfg.data_dir);
        for (v, (cp, rp, seed)) in passes.into_iter().enumerate() {
            if self.cancelled(job.id, flag) {
                return State::Cancelled;
            }
            let (prompt, negative) = if wild {
                match (super::wildcards::expand(&cp.prompt, seed, &mut wild_src), super::wildcards::expand(&cp.negative, seed, &mut wild_src)) {
                    (Ok(a), Ok(b)) => (a, b),
                    (Err(e), _) | (_, Err(e)) => return State::Failed(e.text(lang)),
                }
            } else {
                (cp.prompt.clone(), cp.negative.clone())
            };
            let batch = rp.batch.max(1);
            let mut vp = rp;
            vp.prompt = prompt.clone();
            vp.negative = negative.clone();
            let mut req = match &masked {
                Some(m) => {
                    vp.width = m.w;
                    vp.height = m.h;
                    vp.request(seed, Some(&m.init_b64), Some(&m.mask_b64), PREVIEW_EVERY)
                }
                None => vp.request(seed, init.as_deref(), mask.as_deref(), PREVIEW_EVERY),
            };
            vp.apply_control(&mut req, control.as_ref().map(|(c, b)| (c, b.as_str())));
            let pass = Pass { stage: String::new(), variant: v as u32 + 1, variants: n_pass, batch, steps: cp.steps };
            let pngs = match self.run_request(job, &lease, &req, pass, started, flag, lang) {
                Ok(i) => i,
                Err(s) => {
                    if !images.is_empty() {
                        self.q().update_running(job.id, |j| j.images = images.clone());
                    }
                    return s;
                }
            };
            for (i, png) in pngs.into_iter().enumerate() {
                let s = seed + i as i64;
                let png = match &masked {
                    Some(m) => match m.finish(&png) {
                        Ok(b) => b,
                        Err(e) => return State::Failed(e),
                    },
                    None => png,
                };
                if chain.is_some() {
                    base.push((png, s, with_prompt(&cp, &prompt, &negative)));
                    continue;
                }
                let mut one = with_prompt(&cp, &prompt, &negative);
                one.seed = s;
                one.batch = 1;
                one.variants = 1;
                match gallery.add(&png, &one, one.seed, &model_name, &job.origin, job.id, now_secs()) {
                    Ok(img) => images.push(img.id),
                    Err(e) => return State::Failed(e),
                }
            }
            self.q().update_running(job.id, |j| j.images = images.clone());
        }
        drop(lease);
        if let Some(chain) = &chain {
            let n = base.len();
            for (k, (png, seed, mut one)) in base.into_iter().enumerate() {
                if self.cancelled(job.id, flag) {
                    return State::Cancelled;
                }
                one.seed = seed;
                one.batch = 1;
                one.variants = 1;
                let out = match self.run_chain(job, &one, chain, &png, &found, cfg, (k as u32 + 1, n as u32), started, flag, lang) {
                    Ok(b) => b,
                    Err(s) => {
                        if !images.is_empty() {
                            self.q().update_running(job.id, |j| j.images = images.clone());
                        }
                        return s;
                    }
                };
                match gallery.add(&out, &one, seed, &model_name, &job.origin, job.id, now_secs()) {
                    Ok(img) => images.push(img.id),
                    Err(e) => return State::Failed(e),
                }
                self.q().update_running(job.id, |j| j.images = images.clone());
            }
        }
        // Werte je Modell merken (ohne Bilder und festen Seed: der nächste Auftrag würfelt neu)
        let mut remember = job.params.clone();
        remember.init_image.clear();
        remember.mask_image.clear();
        remember.xy = None;
        remember.prompt_template.clear();
        let _ = gallery.remember_params(&p.model, &remember, now_secs());
        State::Done
    }

    /// Ein Bild durch die Stufen der Kette (#484). `nth` = (Bild, Bilder) für die Anzeige.
    #[allow(clippy::too_many_arguments)]
    fn run_chain(&'static self, job: &Job, p: &GenParams, chain: &Chain, png: &[u8], found: &Found, cfg: &Config, nth: (u32, u32), started: Instant, flag: &AtomicBool, lang: Lang) -> Result<Vec<u8>, State> {
        let mut img = image::load_from_memory(png).map_err(|e| State::Failed(e.to_string()))?.to_rgba8();
        let stages: Vec<&Stage> = chain.active().collect();
        for (i, stage) in stages.iter().enumerate() {
            if self.cancelled(job.id, flag) {
                return Err(State::Cancelled);
            }
            let label = format!("chain {}/{} {}", i + 1, stages.len(), stage.kind());
            self.set_progress(job.id, |pr| {
                pr.stage = label.clone();
                pr.variant = nth.0;
                pr.variants = nth.1;
            });
            img = match stage {
                Stage::Upscale(u) => self.stage_upscale(job, u, img, cfg, flag, lang)?,
                Stage::Hires(h) => self.stage_hires(job, p, h, img, found, cfg, &label, nth, started, flag, lang)?,
                Stage::Detail(d) => self.stage_detail(job, p, d, img, found, cfg, &label, nth, started, flag, lang)?,
            };
        }
        encode_png(&image::DynamicImage::ImageRgba8(img)).map_err(State::Failed)
    }

    /// Hochskalieren: ESRGAN über sd-cli (wenn gewählt), dann Lanczos auf den genauen Faktor.
    fn stage_upscale(&'static self, job: &Job, u: &UpscaleStage, img: RgbaImage, cfg: &Config, flag: &AtomicBool, lang: Lang) -> Result<RgbaImage, State> {
        let (w0, h0) = img.dimensions();
        let (tw, th) = chain::scaled(w0, h0, u.factor);
        let mut img = img;
        if !u.model.trim().is_empty() {
            let prog = super::program::resolve_system(&cfg.settings.program, cfg.settings.build, false).map_err(|e| State::Failed(e.text(lang)))?;
            let Some(cli) = prog.cli else { return Err(State::Failed(lang.t("sd-cli fehlt neben sd-server (zum Hochskalieren nötig).", "sd-cli is missing next to sd-server (needed for upscaling).").into())) };
            let wd = cfg.work_dir();
            let _ = std::fs::create_dir_all(&wd);
            let input = wd.join(format!("chain-{}-in.png", job.id));
            let out = wd.join(format!("chain-{}-out.png", job.id));
            img.save(&input).map_err(|e| State::Failed(e.to_string()))?;
            let args = super::cli::upscale_args(Path::new(&u.model), &input, &out, u.repeats);
            let id = job.id;
            let r = super::cli::run(&cli, &args, &wd, &out, flag, Arc::new(move |a: u32, b: u32| self.set_progress(id, |pr| {
                pr.step = a;
                pr.total_steps = b;
            })));
            let _ = std::fs::remove_file(&input);
            match r {
                Ok(()) => {}
                Err(super::cli::CliError::Cancelled) => return Err(State::Cancelled),
                Err(e) => return Err(State::Failed(e.text(lang))),
            }
            let loaded = image::open(&out).map_err(|e| State::Failed(e.to_string()));
            let _ = std::fs::remove_file(&out);
            img = loaded?.to_rgba8();
        }
        if img.dimensions() != (tw, th) {
            img = image::imageops::resize(&img, tw, th, image::imageops::FilterType::Lanczos3);
        }
        Ok(img)
    }

    /// Server für eine Stufe: eigenes Modell (sonst das des Auftrags), ControlNet der Stufe.
    fn stage_lease(&'static self, job: &Job, q: &GenParams, found: &Found, cfg: &Config, flag: &AtomicBool, lang: Lang) -> Result<Lease, State> {
        let parts = self.parts_for(q, q.control.as_ref().map(|c| c.model.as_str()), found, lang).map_err(State::Failed)?;
        let spec = self.spec_for(q, cfg, parts);
        match self.servers.acquire(&spec, flag) {
            Ok(l) => Ok(l),
            Err(_) if self.cancelled(job.id, flag) => Err(State::Cancelled),
            Err(e) => Err(State::Failed(e)),
        }
    }

    /// Hires-Durchgang: img2img mit niedriger Stärke, große Bilder in Kacheln.
    #[allow(clippy::too_many_arguments)]
    fn stage_hires(&'static self, job: &Job, p: &GenParams, h: &HiresStage, img: RgbaImage, found: &Found, cfg: &Config, label: &str, nth: (u32, u32), started: Instant, flag: &AtomicBool, lang: Lang) -> Result<RgbaImage, State> {
        let img = round8(img);
        let (w, ht) = img.dimensions();
        let mut q = p.clone();
        q.mode = Mode::Img2img;
        q.chain = None;
        q.strength = h.strength;
        q.init_image.clear();
        q.mask_image.clear();
        if h.steps > 0 {
            q.steps = h.steps;
        }
        if h.sampler.is_some() {
            q.sampler = h.sampler.clone();
        }
        if h.scheduler.is_some() {
            q.scheduler = h.scheduler.clone();
        }
        if let Some(c) = h.cfg {
            q.cfg = c;
        }
        if let Some(pr) = &h.prompt {
            q.prompt = pr.clone();
        }
        if !h.model.trim().is_empty() && h.model != p.model {
            q.model = h.model.clone();
            // LoRAs, eigenes VAE und Encoder gehören zum Modell des Auftrags
            q.loras.clear();
            q.vae.clear();
            q.encoders = Default::default();
        }
        q.control = h.control.clone();
        let family = super::scan::info(Path::new(&q.model)).map(|i| i.family).unwrap_or_default();
        let tile = match h.tile {
            0 if w.max(ht) <= tiles::AUTO_SINGLE => w.max(ht),
            0 => family.sizes()[0].0.max(768),
            t => t,
        };
        let lease = self.stage_lease(job, &q, found, cfg, flag, lang)?;
        Self::map_loras(&mut q, &lease, lang)?;
        let full = image::DynamicImage::ImageRgba8(img.clone());
        let plan = tiles::plan(w, ht, tile, h.overlap);
        let mut blend = tiles::Blender::new(w, ht);
        for (k, r) in plan.iter().enumerate() {
            if self.cancelled(job.id, flag) {
                return Err(State::Cancelled);
            }
            let part = full.crop_imm(r.x, r.y, r.w, r.h);
            let init = encode_png(&part).map(|b| crate::mcp::base64(&b)).map_err(State::Failed)?;
            let mut tq = q.clone();
            tq.width = r.w;
            tq.height = r.h;
            let mut req = tq.request(p.seed, Some(&init), None, PREVIEW_EVERY);
            if let Some(c) = &q.control {
                let b = Self::control_b64(c, Some(&full), Some(*r), r.w, r.h)?;
                tq.apply_control(&mut req, Some((c, &b)));
            }
            let stage = if plan.len() > 1 { format!("{label} ({}/{})", k + 1, plan.len()) } else { label.to_string() };
            let pass = Pass { stage, variant: nth.0, variants: nth.1, batch: 1, steps: tq.steps };
            let out = self.run_request(job, &lease, &req, pass, started, flag, lang)?;
            let tile_img = image::load_from_memory(&out[0]).map_err(|e| State::Failed(e.to_string()))?.to_rgba8();
            let tile_img = if tile_img.dimensions() == (r.w, r.h) { tile_img } else { image::imageops::resize(&tile_img, r.w, r.h, image::imageops::FilterType::Lanczos3) };
            blend.add(&tile_img, *r, h.overlap);
        }
        Ok(blend.finish(&img))
    }

    /// Details nachbessern: Bereiche mit Rand ausschneiden, größer neu malen (Inpaint), weich zurücksetzen.
    #[allow(clippy::too_many_arguments)]
    fn stage_detail(&'static self, job: &Job, p: &GenParams, d: &DetailStage, img: RgbaImage, found: &Found, cfg: &Config, label: &str, nth: (u32, u32), started: Instant, flag: &AtomicBool, lang: Lang) -> Result<RgbaImage, State> {
        let regions = if d.regions.is_empty() && !d.detector.trim().is_empty() {
            // TODO(#484): automatische Erkennung – Laufzeit für `.onnx` (ONNX Runtime) bzw. YOLOv8 als `.safetensors` ist
            // noch nicht entschieden; bis dahin nur Bereiche von Hand.
            return Err(State::Failed(lang.t("Automatische Erkennung gibt es noch nicht – Bereiche von Hand wählen.", "Automatic detection is not available yet – choose regions by hand.").into()));
        } else {
            d.regions.clone()
        };
        if regions.is_empty() {
            return Ok(img);
        }
        let mut img = round8(img);
        let (w, h) = img.dimensions();
        let mut q = p.clone();
        q.mode = Mode::Inpaint;
        q.chain = None;
        q.strength = d.strength;
        q.init_image.clear();
        q.mask_image.clear();
        if d.steps > 0 {
            q.steps = d.steps;
        }
        if let Some(pr) = &d.prompt {
            q.prompt = pr.clone();
        }
        if let Some(n) = &d.negative {
            q.negative = n.clone();
        }
        q.control = d.control.clone();
        let family = super::scan::info(Path::new(&q.model)).map(|i| i.family).unwrap_or_default();
        let size = if d.size == 0 { family.sizes()[0].0 } else { d.size.clamp(256, 2048) };
        let lease = self.stage_lease(job, &q, found, cfg, flag, lang)?;
        Self::map_loras(&mut q, &lease, lang)?;
        for (k, reg) in regions.iter().enumerate() {
            if self.cancelled(job.id, flag) {
                return Err(State::Cancelled);
            }
            // Bereich ins Bild schieben
            let x = reg.x.min(w.saturating_sub(1));
            let y = reg.y.min(h.saturating_sub(1));
            let inner = tiles::Rect { x, y, w: reg.w.min(w - x).max(1), h: reg.h.min(h - y).max(1) };
            let outer = tiles::padded(inner, d.padding, w, h);
            let full = image::DynamicImage::ImageRgba8(img.clone());
            let crop = full.crop_imm(outer.x, outer.y, outer.w, outer.h);
            let mask = tiles::region_mask(outer, inner, d.feather);
            let s = size as f32 / outer.w.max(outer.h) as f32;
            let r8 = |v: u32| (((v as f32 * s) / 8.0).round() as u32 * 8).clamp(64, params::MAX_SIDE);
            let (sw, sh) = (r8(outer.w), r8(outer.h));
            let init = encode_png(&crop.resize_exact(sw, sh, image::imageops::FilterType::Lanczos3)).map(|b| crate::mcp::base64(&b)).map_err(State::Failed)?;
            let mask_s = image::DynamicImage::ImageLuma8(image::imageops::resize(&mask, sw, sh, image::imageops::FilterType::Triangle));
            let mask_b = encode_png(&mask_s).map(|b| crate::mcp::base64(&b)).map_err(State::Failed)?;
            let mut rq = q.clone();
            rq.width = sw;
            rq.height = sh;
            let mut req = rq.request(p.seed, Some(&init), Some(&mask_b), PREVIEW_EVERY);
            if let Some(c) = &q.control {
                let b = Self::control_b64(c, Some(&full), Some(outer), sw, sh)?;
                rq.apply_control(&mut req, Some((c, &b)));
            }
            let pass = Pass { stage: format!("{label} ({}/{})", k + 1, regions.len()), variant: nth.0, variants: nth.1, batch: 1, steps: rq.steps };
            let out = self.run_request(job, &lease, &req, pass, started, flag, lang)?;
            let patch = image::load_from_memory(&out[0]).map_err(|e| State::Failed(e.to_string()))?.to_rgba8();
            let patch = image::imageops::resize(&patch, outer.w, outer.h, image::imageops::FilterType::Lanczos3);
            tiles::paste_masked(&mut img, &patch, &mask, outer);
        }
        Ok(img)
    }

    fn upscale(&'static self, job: &Job, p: &GenParams, cfg: &Config, gallery: &Gallery, flag: &AtomicBool, lang: Lang) -> State {
        if let Some(s) = remote_refused(&[&p.upscaler], cfg, lang) {
            return s;
        }
        let prog = match super::program::resolve_system(&cfg.settings.program, cfg.settings.build, false) {
            Ok(p) => p,
            Err(e) => return State::Failed(e.text(lang)),
        };
        let Some(cli) = prog.cli else { return State::Failed(lang.t("sd-cli fehlt neben sd-server (zum Hochskalieren nötig).", "sd-cli is missing next to sd-server (needed for upscaling).").into()) };
        let wd = cfg.work_dir();
        let out = wd.join(format!("upscale-{}.png", job.id));
        let args = super::cli::upscale_args(Path::new(&p.upscaler), Path::new(&p.init_image), &out, p.upscale_repeats);
        self.set_progress(job.id, |pr| {
            pr.stage = "upscale".into();
            pr.variants = 1;
            pr.images = 1;
        });
        let id = job.id;
        let r = super::cli::run(&cli, &args, &wd, &out, flag, Arc::new(move |a: u32, b: u32| self.set_progress(id, |pr| {
            pr.step = a;
            pr.total_steps = b;
        })));
        match r {
            Ok(()) => {
                let png = std::fs::read(&out);
                let _ = std::fs::remove_file(&out);
                match png {
                    Ok(b) => match gallery.add(&b, p, p.seed, "", &job.origin, job.id, now_secs()) {
                        Ok(img) => {
                            self.q().update_running(job.id, |j| j.images = vec![img.id]);
                            State::Done
                        }
                        Err(e) => State::Failed(e),
                    },
                    Err(e) => State::Failed(e.to_string()),
                }
            }
            Err(super::cli::CliError::Cancelled) => State::Cancelled,
            Err(e) => State::Failed(e.text(lang)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_model_paths_only_from_model_folders() {
        // Review 3.10.0: kein Netzpfad außerhalb der eingetragenen Modellordner (kein SMB-Zugriff beim Start)
        let settings = ImageGenSettings { models_dir: if cfg!(windows) { r"D:\models".into() } else { "/models".into() }, extra_dirs: vec![r"\\nas\models".into()], ..Default::default() };
        let cfg = Config { settings, data_dir: PathBuf::from("data") };
        assert!(remote_refused(&["", r"C:\local\v.safetensors", "/local/v.safetensors"], &cfg, Lang::En).is_none(), "lokal immer");
        if cfg!(windows) {
            // ein eingetragener Netz-Modellordner gilt (unter Linux/macOS ist `\\nas\…` kein vollständiger Pfad)
            assert!(remote_refused(&[r"\\nas\models\checkpoints\a.safetensors"], &cfg, Lang::En).is_none());
        }
        match remote_refused(&["", r"\\attacker\share\vae.safetensors"], &cfg, Lang::De) {
            Some(State::Failed(t)) => assert!(t.contains(r"\\attacker\share"), "{t}"),
            other => panic!("{other:?}"),
        }
    }
}
