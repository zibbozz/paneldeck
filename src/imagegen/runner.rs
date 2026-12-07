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

use super::client;
use super::gallery::Gallery;
use super::memory::{self, Choice, Decision, LoadedLlm};
use super::params::{GenParams, Mode};
use super::queue::{AddError, Job, Origin, Placement, Progress, Queue, State};
use super::server::{self, Spec};
use super::settings::{Build, ImageGenSettings};
use crate::llm::llamacpp::memory::{Free, Need};
use crate::state::Lang;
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

    fn spec_for(&self, p: &GenParams, cfg: &Config) -> Spec {
        Spec {
            model: PathBuf::from(&p.model),
            vae: (!p.vae.trim().is_empty()).then(|| PathBuf::from(&p.vae)),
            roots: cfg.roots(),
            program: cfg.settings.program.clone(),
            build: cfg.settings.build,
            force_cpu: false,
            idle: cfg.settings.idle(),
            offload_to_cpu: p.offload_to_cpu,
            max_vram_gb: p.max_vram_gb,
        }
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
        let weights = size_of(&spec.model) + spec.vae.as_deref().map(size_of).unwrap_or(0) + p.loras.iter().map(|l| size_of(&lora_root.join(&l.rel))).sum::<u64>();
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

    fn process(&'static self, job: &Job, cfg: &Config, gallery: &Gallery, flag: &AtomicBool, lang: Lang) -> State {
        let mut p = job.params.clone();
        if p.seed < 0 {
            p.seed = random_seed();
        }
        let fixed = p.clone();
        self.q().update_running(job.id, |j| j.params = fixed);
        let started = Instant::now();
        if p.mode == Mode::Upscale {
            return self.upscale(job, &p, cfg, gallery, flag, lang);
        }
        if let Some(s) = remote_refused(&[&p.model, &p.vae], cfg, lang) {
            return s;
        }
        let mut spec = self.spec_for(&p, cfg);
        match self.check_memory(job, &spec, cfg, flag) {
            Err(s) => return s,
            Ok(true) => {
                // Wahl im Speicher-Band: nur für diesen Auftrag, steht danach auch im Bild
                p.offload_to_cpu = true;
                spec = self.spec_for(&p, cfg);
            }
            Ok(false) => {}
        }
        self.set_progress(job.id, |pr| {
            pr.stage = "loading".into();
            pr.variants = p.variants.max(1);
            pr.images = p.batch.max(1);
        });
        let lease = match self.servers.acquire(&spec, flag) {
            Ok(l) => l,
            Err(_) if self.cancelled(job.id, flag) => return State::Cancelled,
            Err(e) => return State::Failed(e),
        };
        // LoRAs auf die Kennungen von sd-server abbilden
        let list = client::loras(&lease.caps);
        let mut req_params = p.clone();
        for l in &mut req_params.loras {
            match client::lora_id(&l.rel, 0, &list) {
                Some(id) => l.rel = id,
                None => {
                    let n = super::params::lora_name(&l.rel);
                    return State::Failed(match lang {
                        Lang::De => format!("sd-server kennt die LoRA „{n}“ nicht (liegt sie im Ordner loras eines Modellordners?)."),
                        Lang::En => format!("sd-server does not know the LoRA “{n}” (is it in the loras folder of a model folder?)."),
                    });
                }
            }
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
        let model_name = spec.model_name();
        let mut images: Vec<String> = Vec::new();
        let batch = p.batch.max(1);
        for v in 0..p.variants.max(1) {
            if self.cancelled(job.id, flag) {
                return State::Cancelled;
            }
            let seed = p.seed.saturating_add(i64::from(v) * i64::from(batch));
            let req = req_params.request(seed, init.as_deref(), mask.as_deref(), PREVIEW_EVERY);
            let sd_id = match client::submit(lease.port, Some(&lease.key), &req) {
                Ok(id) => id,
                Err(e) => return State::Failed(e.text(lang)),
            };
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
                            if pr.stage != st.stage && !st.stage.is_empty() {
                                pr.stage = st.stage.clone();
                            }
                            pr.step = st.completed.unwrap_or(pr.step);
                            pr.total_steps = st.total.unwrap_or(p.steps);
                            pr.variant = v + 1;
                            pr.variants = p.variants.max(1);
                            pr.image = st.pass.max(1);
                            pr.images = batch;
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
            let pngs = match result {
                Ok(i) => i,
                Err(s) => {
                    if !images.is_empty() {
                        self.q().update_running(job.id, |j| j.images = images.clone());
                    }
                    return s;
                }
            };
            if cancel_sent.is_some() {
                return State::Cancelled;
            }
            if pngs.is_empty() {
                return State::Failed(lang.t("sd-server hat keine Bilder geliefert.", "sd-server returned no images.").into());
            }
            for (i, png) in pngs.iter().enumerate() {
                let mut one = p.clone();
                one.seed = seed + i as i64;
                one.batch = 1;
                one.variants = 1;
                match gallery.add(png, &one, one.seed, &model_name, &job.origin, job.id, now_secs()) {
                    Ok(img) => images.push(img.id),
                    Err(e) => return State::Failed(e),
                }
            }
            self.q().update_running(job.id, |j| j.images = images.clone());
        }
        drop(lease);
        // Werte je Modell merken (ohne Bilder und festen Seed: der nächste Auftrag würfelt neu)
        let mut remember = job.params.clone();
        remember.init_image.clear();
        remember.mask_image.clear();
        let _ = gallery.remember_params(&p.model, &remember, now_secs());
        State::Done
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
