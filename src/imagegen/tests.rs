//! Zusammenspiel mit dem Ersatz-Server `examples/fake_sd_server.rs` (#483): Warteschlange → Server laden → Fortschritt
//! → Galerie, Abbruch, Absturz, Speicherkonflikt mit vorübergehend entladenem Sprachmodell, Hochskalieren über sd-cli.
//! Ohne gebautes Beispiel (`cargo test` baut es) werden die Tests übersprungen.

use super::gallery::{Gallery, Query};
use super::memory::{Choice, LoadedLlm};
use super::params::{GenParams, LoraRef, Mode};
use super::queue::{Origin, Placement, State};
use super::runner::{Config, LlmControl, Runner};
use super::server::{self, Phase};
use super::settings::ImageGenSettings;
use crate::llm::llamacpp::memory::{Free, Need};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn fake_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let p = exe.parent()?.parent()?.join("examples").join(if cfg!(windows) { "fake_sd_server.exe" } else { "fake_sd_server" });
    p.is_file().then_some(p)
}

/// Eigener Datenordner mit Programm (`bin\sd-server`, `bin\sd-cli`), Modellordner und einem Modell namens `model`.
struct Setup {
    data: PathBuf,
    program: PathBuf,
    model: PathBuf,
    /// Die Tests mit Ersatz-Server laufen nacheinander: jeder hat seinen eigenen `server::Manager`, und zwei Manager
    /// würden parallel denselben freien Port wählen (der zweite Ersatz-Server scheitert dann beim `bind`).
    _serial: std::sync::MutexGuard<'static, ()>,
}

static SERIAL: Mutex<()> = Mutex::new(());

fn setup(tag: &str, model: &str) -> Option<Setup> {
    let exe = fake_exe()?;
    let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let data = std::env::temp_dir().join(format!("paneldeck-test-imagegen-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let bin = data.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = bin.join(super::program::server_name());
    std::fs::copy(&exe, &program).unwrap();
    std::fs::copy(&exe, bin.join(super::program::cli_name())).unwrap();
    let root = data.join("models");
    super::layout::ensure(&root).unwrap();
    let model = root.join("checkpoints").join(model);
    std::fs::write(&model, super::meta::tests::sd15_checkpoint()).unwrap();
    std::fs::write(root.join("loras").join("ink.safetensors"), b"x").unwrap();
    Some(Setup { data, program, model, _serial: serial })
}

impl Drop for Setup {
    fn drop(&mut self) {
        // macOS has no job object and no parent-death signal: end fake servers still running from this test's own folder.
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("/usr/bin/pkill").arg("-f").arg(self.data.join("bin")).status();
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

#[derive(Default)]
struct FakeLlm {
    loaded: Mutex<Vec<LoadedLlm>>,
    unloaded: Mutex<Vec<String>>,
}

impl LlmControl for FakeLlm {
    fn loaded(&self) -> Vec<LoadedLlm> {
        self.loaded.lock().unwrap().clone()
    }

    fn unload(&self, llms: &[LoadedLlm]) {
        let mut l = self.loaded.lock().unwrap();
        for x in llms {
            self.unloaded.lock().unwrap().push(x.model.clone());
            l.retain(|y| y.model != x.model);
        }
    }
}

fn runner(s: &Setup, settings: ImageGenSettings, free: u64, llm: Arc<FakeLlm>) -> (&'static Runner, &'static server::Manager) {
    let servers: &'static server::Manager = Box::leak(Box::new(server::Manager::new()));
    let r: &'static Runner = Box::leak(Box::new(Runner::new(servers)));
    r.set_llm_control(llm);
    r.set_free(Arc::new(move |_| Free { ram: Some(free), vram: None }));
    r.configure(Config { settings: ImageGenSettings { program: s.program.display().to_string(), ..settings }, data_dir: s.data.clone() });
    r.start();
    (r, servers)
}

fn wait(what: &str, max: Duration, mut f: impl FnMut() -> bool) {
    let until = Instant::now() + max;
    while !f() {
        assert!(Instant::now() < until, "Zeitüberschreitung: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn params(s: &Setup) -> GenParams {
    GenParams { model: s.model.display().to_string(), prompt: "a cat".into(), width: 64, height: 64, steps: 4, seed: 100, ..Default::default() }
}

fn finished(r: &Runner, id: u64) -> State {
    let mut st = State::Queued;
    wait("Auftrag fertig", Duration::from_secs(60), || {
        st = r.job(id).map(|j| j.state).unwrap_or(State::Queued);
        st.finished()
    });
    st
}

#[test]
fn a_job_loads_the_server_generates_variants_and_fills_the_gallery() {
    let Some(s) = setup("full", "sd15.safetensors") else { return };
    let (r, servers) = runner(&s, ImageGenSettings::default(), 1 << 40, Arc::default());
    let p = GenParams { batch: 2, variants: 2, loras: vec![LoraRef { rel: "ink.safetensors".into(), strength: 0.5 }], ..params(&s) };
    let id = r.submit(p, Origin::User, Placement::Front).unwrap();
    let mut saw_progress = false;
    wait("Auftrag fertig", Duration::from_secs(60), || {
        let j = r.job(id).unwrap();
        saw_progress |= j.progress.stage == "sampling" && j.progress.total_steps == 4;
        j.state.finished()
    });
    let j = r.job(id).unwrap();
    assert_eq!(j.state, State::Done, "{:?}", j.state);
    assert!(saw_progress, "Fortschritt mit Stufe und Schritten");
    assert_eq!(j.images.len(), 4, "2 Bilder × 2 Varianten");
    // Galerie: Seeds fortlaufend, Parameter in der Datei
    let g = Gallery::open(&s.data).unwrap();
    let mut seeds: Vec<i64> = g.search(&Query::default()).iter().map(|i| i.seed).collect();
    seeds.sort();
    assert_eq!(seeds, vec![100, 101, 102, 103]);
    let img = g.get(&j.images[0]).unwrap();
    let bytes = std::fs::read(g.path_of(&img)).unwrap();
    assert_eq!(image::load_from_memory(&bytes).map(|i| (i.width(), i.height())).ok(), Some((64, 64)));
    let back = super::gallery::params_from_png(&bytes).unwrap();
    assert_eq!((back.params.prompt.as_str(), back.params.loras.len()), ("a cat", 1));
    // die Anfragen an sd-server: LoRA-Kennung, kein Einbetten von Metadaten durch sd-server, zwei Durchgänge
    let log = std::fs::read_to_string(s.data.join(super::runner::WORK_DIR).join("fake-sd-requests.jsonl")).unwrap();
    let reqs: Vec<serde_json::Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(reqs.len(), 2);
    assert_eq!((reqs[0]["seed"].as_i64(), reqs[1]["seed"].as_i64()), (Some(100), Some(102)));
    assert_eq!(reqs[0]["lora"][0]["path"], "ink.safetensors");
    assert_eq!(reqs[0]["embed_image_metadata"], false);
    // Werte je Modell gemerkt
    assert_eq!(g.recall_params(&s.model.display().to_string()).map(|p| p.batch), Some(2));
    // Server bleibt geladen (Leerlauf aus? Standard 10 min) und ist in der Prozessliste
    let st = servers.snapshot();
    assert_eq!(st.len(), 1);
    assert_eq!((st[0].phase.clone(), st[0].busy, st[0].process_id()), (Phase::Ready, false, "sdcpp-1".to_string()));
    assert!(st[0].process_name().ends_with("sd15.safetensors"));
    let (tail, _) = servers.log_tail_agent(1, 100).unwrap();
    assert!(tail.iter().any(|l| l.contains("[paneldeck]") && l.contains("ready")) || tail.iter().any(|l| l.contains("bereit")), "{tail:?}");
    assert!(!tail.iter().any(|l| l.contains(&s.program.display().to_string())), "keine Pfade für Agenten");
    // zweiter Auftrag nutzt denselben Server
    let id2 = r.submit(params(&s), Origin::Agent { label: "agent (test)".into(), caller: None }, Placement::Back).unwrap();
    assert_eq!(finished(r, id2), State::Done);
    assert_eq!(servers.snapshot().len(), 1, "kein zweiter Start");
    assert_eq!(g.search(&Query { origin: Some("agent".into()), ..Default::default() }).len(), 1);
    // Jetzt entladen
    assert_eq!(servers.unload_now(crate::llm::llamacpp::manager::StopReason::User), 1);
    servers.wait_all_stopped(Duration::from_secs(10));
    assert_eq!(servers.snapshot()[0].phase, Phase::Stopped(crate::llm::llamacpp::manager::StopReason::User));
    r.shutdown();
}

#[test]
fn cancel_crash_and_idle_unload() {
    let Some(s) = setup("cancel", "hang.safetensors") else { return };
    let (r, servers) = runner(&s, ImageGenSettings { idle_minutes: Some(0), ..Default::default() }, 1 << 40, Arc::default());
    let id = r.submit(params(&s), Origin::User, Placement::Back).unwrap();
    wait("rechnet", Duration::from_secs(30), || r.job(id).is_some_and(|j| j.progress.stage == "sampling"));
    assert!(r.cancel(id));
    assert_eq!(finished(r, id), State::Cancelled);
    // Leerlauf 0 = nie entladen
    assert!(!servers.tick());
    // Absturz beim Laden: Auftrag schlägt mit Hinweis fehl, Server „abgestürzt“
    let crash = s.model.with_file_name("crash.safetensors");
    std::fs::copy(&s.model, &crash).unwrap();
    let id = r.submit(GenParams { model: crash.display().to_string(), ..params(&s) }, Origin::User, Placement::Back).unwrap();
    match finished(r, id) {
        State::Failed(m) => assert!(m.contains('3'), "{m}"),
        other => panic!("{other:?}"),
    }
    let st = servers.snapshot();
    assert_eq!(st.iter().filter(|x| x.phase == Phase::Crashed).count(), 1);
    assert!(st.iter().any(|x| matches!(x.phase, Phase::Stopped(_))), "der vorige Server wurde für das andere Modell entladen");
    // fehlende Modelldatei
    let id = r.submit(GenParams { model: s.model.with_file_name("missing.safetensors").display().to_string(), ..params(&s) }, Origin::User, Placement::Back).unwrap();
    assert!(matches!(finished(r, id), State::Failed(_)));
    r.shutdown();
    servers.stop_all();
    servers.wait_all_stopped(Duration::from_secs(10));
}

#[test]
fn a_memory_conflict_waits_for_the_choice_and_reloads_the_language_model_afterwards() {
    let Some(s) = setup("memory", "sd15.safetensors") else { return };
    let llm = Arc::new(FakeLlm::default());
    llm.loaded.lock().unwrap().push(LoadedLlm { server: "local".into(), model: "qwen".into(), need: Some(Need { ram: 8 << 30, vram: 0 }) });
    // 256 MiB frei: passt nur ohne Sprachmodell
    let (r, servers) = runner(&s, ImageGenSettings::default(), 256 << 20, llm.clone());
    let id = r.submit(params(&s), Origin::User, Placement::Back).unwrap();
    wait("Entscheidung nötig", Duration::from_secs(30), || r.job(id).is_some_and(|j| matches!(j.state, State::NeedsDecision(_))));
    let State::NeedsDecision(c) = r.job(id).unwrap().state else { unreachable!() };
    assert!(c.fits_after_unload && c.llms[0].model == "qwen");
    assert!(servers.snapshot().is_empty(), "vor der Entscheidung wird nichts geladen");
    r.decide(id, Choice::UnloadLlmTemporarily);
    assert_eq!(finished(r, id), State::Done);
    assert_eq!(*llm.unloaded.lock().unwrap(), vec!["qwen".to_string()]);
    let mut due = Vec::new();
    wait("zum Wiederladen gemeldet", Duration::from_secs(10), || {
        due.extend(r.take_reload_due());
        !due.is_empty()
    });
    assert_eq!(due.iter().map(|l| l.model.as_str()).collect::<Vec<_>>(), ["qwen"]);
    // „Abbrechen“ im Band
    llm.loaded.lock().unwrap().push(LoadedLlm { server: "local".into(), model: "qwen".into(), need: Some(Need { ram: 8 << 30, vram: 0 }) });
    servers.unload_now(crate::llm::llamacpp::manager::StopReason::User);
    servers.wait_all_stopped(Duration::from_secs(10));
    let id = r.submit(params(&s), Origin::User, Placement::Back).unwrap();
    wait("Entscheidung nötig", Duration::from_secs(30), || r.job(id).is_some_and(|j| matches!(j.state, State::NeedsDecision(_))));
    r.decide(id, Choice::Cancel);
    assert_eq!(finished(r, id), State::Cancelled);
    r.shutdown();
}

#[test]
fn upscaling_runs_through_sd_cli() {
    let Some(s) = setup("upscale", "sd15.safetensors") else { return };
    let (r, _servers) = runner(&s, ImageGenSettings::default(), 1 << 40, Arc::default());
    let input = s.data.join("in.png");
    std::fs::write(&input, super::png::tests::tiny_png()).unwrap();
    let esr = s.data.join("models").join("upscale").join("x4.safetensors");
    std::fs::write(&esr, b"x").unwrap();
    let p = GenParams { mode: Mode::Upscale, init_image: input.display().to_string(), upscaler: esr.display().to_string(), upscale_repeats: 2, ..Default::default() };
    let id = r.submit(p, Origin::User, Placement::Front).unwrap();
    assert_eq!(finished(r, id), State::Done);
    let j = r.job(id).unwrap();
    let g = Gallery::open(&s.data).unwrap();
    let img = g.get(&j.images[0]).unwrap();
    assert_eq!((img.width, img.height), (8, 4), "2×1 Bild, zweimal verdoppelt");
    assert_eq!(j.progress.total_steps, 4);
    assert!(!s.data.join(super::runner::WORK_DIR).join(format!("upscale-{id}.png")).exists(), "Zwischendatei weg");
    // fehlgeschlagen
    let bad = esr.with_file_name("fail.safetensors");
    std::fs::write(&bad, b"x").unwrap();
    let id = r.submit(GenParams { mode: Mode::Upscale, init_image: input.display().to_string(), upscaler: bad.display().to_string(), ..Default::default() }, Origin::User, Placement::Front).unwrap();
    match finished(r, id) {
        State::Failed(m) => assert!(m.contains("fake failure"), "{m}"),
        other => panic!("{other:?}"),
    }
    r.shutdown();
}

#[test]
fn the_fake_server_is_a_valid_program_for_the_lookup() {
    let Some(s) = setup("lookup", "sd15.safetensors") else { return };
    let p = super::program::resolve_system(&s.program.display().to_string(), super::settings::Build::Cpu, false).unwrap();
    assert!(p.cli.is_some());
    let help = super::program::help(&p.server).unwrap();
    assert!(super::program::missing_flags(&help).is_empty());
    assert!(super::program::version(&p.server).unwrap().contains("stable-diffusion.cpp"));
}

fn requests(s: &Setup) -> Vec<serde_json::Value> {
    let log = std::fs::read_to_string(s.data.join(super::runner::WORK_DIR).join("fake-sd-requests.jsonl")).unwrap_or_default();
    log.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn server_args(s: &Setup) -> String {
    std::fs::read_to_string(s.data.join(super::runner::WORK_DIR).join("fake-sd-args.txt")).unwrap_or_default()
}

/// #484: Kette Hochskalieren → Hires in Kacheln → Details; das Ergebnis landet einmal je Grundbild in der Galerie.
#[test]
fn a_chain_upscales_runs_a_tiled_hires_pass_and_fixes_details() {
    use super::chain::{tiles, Chain, DetailStage, HiresStage, Region, Stage, UpscaleStage};
    let Some(s) = setup("chain", "sd15.safetensors") else { return };
    let (r, _servers) = runner(&s, ImageGenSettings::default(), 1 << 40, Arc::default());
    let chain = Chain {
        stages: vec![
            // 64 × 6 = 384: größer als eine Kachel (kleinste erlaubte Kachel 256)
            Stage::Upscale(UpscaleStage { factor: 6.0, ..Default::default() }),
            Stage::Hires(HiresStage { tile: 256, overlap: 32, strength: 0.3, steps: 2, ..Default::default() }),
            Stage::Detail(DetailStage { regions: vec![Region { x: 8, y: 8, w: 24, h: 24 }], size: 256, steps: 2, ..Default::default() }),
            // ausgeschaltete Stufen zählen nicht
            Stage::Upscale(UpscaleStage { enabled: false, factor: 4.0, ..Default::default() }),
        ],
    };
    let id = r.submit(GenParams { variants: 2, chain: Some(chain), ..params(&s) }, Origin::User, Placement::Front).unwrap();
    assert_eq!(finished(r, id), State::Done);
    let j = r.job(id).unwrap();
    assert_eq!(j.images.len(), 2, "je Grundbild ein Ergebnis, keine Zwischenbilder");
    let g = Gallery::open(&s.data).unwrap();
    for i in &j.images {
        let img = g.get(i).unwrap();
        let pic = image::open(g.path_of(&img)).unwrap();
        assert_eq!((pic.width(), pic.height()), (384, 384), "64×64 mal 6");
        let back = super::gallery::params_from_png(&std::fs::read(g.path_of(&img)).unwrap()).unwrap();
        assert!(back.params.chain.is_some(), "Kette in den Parametern der Datei");
    }
    let tiles_n = tiles::plan(384, 384, 256, 32).len();
    assert!(tiles_n > 1);
    let reqs = requests(&s);
    assert_eq!(reqs.len(), 2 + 2 * (tiles_n + 1), "2 Grundbilder, je {tiles_n} Kacheln + 1 Detail");
    // Grundbilder zuerst (Server frei für die Stufen), dann Kacheln als img2img, dann Inpaint
    assert!(reqs[0].get("init_image").is_none() && reqs[1].get("init_image").is_none());
    let hires = &reqs[2];
    assert!(hires["init_image"].is_string() && hires.get("mask_image").is_none());
    assert_eq!((hires["width"].as_u64(), hires["strength"].as_f64(), hires["sample_params"]["sample_steps"].as_u64()), (Some(256), Some(0.3), Some(2)));
    let detail = &reqs[2 + tiles_n];
    assert!(detail["mask_image"].is_string(), "Detail = Inpaint");
    assert_eq!(detail["width"].as_u64(), Some(256), "Bereich + Rand auf size vergrößert");
    r.shutdown();
}

/// #484: Modelle einer Kette müssen in einem Modellordner liegen.
#[test]
fn a_chain_model_outside_the_model_folders_is_refused() {
    use super::chain::{Chain, HiresStage, Stage};
    let Some(s) = setup("chain-path", "sd15.safetensors") else { return };
    let (r, _servers) = runner(&s, ImageGenSettings::default(), 1 << 40, Arc::default());
    let outside = s.data.join("elsewhere.safetensors");
    std::fs::write(&outside, super::meta::tests::sd15_checkpoint()).unwrap();
    let chain = Chain { stages: vec![Stage::Hires(HiresStage { model: outside.display().to_string(), ..Default::default() })] };
    let id = r.submit(GenParams { chain: Some(chain), ..params(&s) }, Origin::User, Placement::Front).unwrap();
    assert!(matches!(finished(r, id), State::Failed(_)));
    assert!(requests(&s).is_empty(), "nichts geladen");
    r.shutdown();
}

/// #484: ControlNet – Modell beim Start (`--control-net`), Steuerbild (Canny) in der Anfrage.
#[test]
fn controlnet_loads_with_the_server_and_sends_the_control_image() {
    let Some(s) = setup("control", "sd15.safetensors") else { return };
    let (r, _servers) = runner(&s, ImageGenSettings::default(), 1 << 40, Arc::default());
    let cn = s.data.join("models").join("controlnet").join("canny15.safetensors");
    std::fs::write(&cn, b"x").unwrap();
    let pic = s.data.join("pose.png");
    image::RgbImage::from_fn(40, 40, |x, _| image::Rgb(if x < 20 { [0, 0, 0] } else { [255, 255, 255] })).save(&pic).unwrap();
    let control = super::control::Control { model: cn.display().to_string(), image: pic.display().to_string(), strength: 0.7, preprocess: super::control::Preprocess::parse("canny").unwrap() };
    let id = r.submit(GenParams { control: Some(control.clone()), ..params(&s) }, Origin::User, Placement::Front).unwrap();
    assert_eq!(finished(r, id), State::Done);
    assert!(server_args(&s).contains("--control-net"), "{}", server_args(&s));
    let reqs = requests(&s);
    assert_eq!(reqs[0]["control_strength"].as_f64(), Some(0.7));
    let b = super::client::b64_decode(reqs[0]["control_image"].as_str().unwrap()).unwrap();
    let ci = image::load_from_memory(&b).unwrap();
    assert_eq!((ci.width(), ci.height(), ci.color().channel_count()), (64, 64, 3), "in Auftragsgröße, RGB");
    assert!(ci.to_luma8().pixels().any(|p| p.0[0] == 255), "Canny-Kante");
    // ControlNet außerhalb der Modellordner: abgelehnt
    let outside = s.data.join("cn.safetensors");
    std::fs::write(&outside, b"x").unwrap();
    let id = r.submit(GenParams { control: Some(super::control::Control { model: outside.display().to_string(), ..control }), ..params(&s) }, Origin::User, Placement::Front).unwrap();
    assert!(matches!(finished(r, id), State::Failed(_)));
    r.shutdown();
}

/// #484: Werkzeuge für Agenten – Schalter, Modelle ohne Pfade, Auftrag hinter dem Nutzer, nur eigene Bilder.
#[test]
fn the_agent_tools_respect_the_switch_and_see_only_agent_images() {
    use super::agent::{call, Env};
    use serde_json::json;
    let Some(s) = setup("agent", "sd15.safetensors") else { return };
    let settings = ImageGenSettings { program: s.program.display().to_string(), ..Default::default() };
    let (r, _servers) = runner(&s, settings.clone(), 1 << 40, Arc::default());
    let cn = s.data.join("models").join("controlnet").join("canny15.safetensors");
    std::fs::write(&cn, b"x").unwrap();
    let env = |agents: bool| Env { data_dir: s.data.clone(), settings: ImageGenSettings { agents, ..settings.clone() }, label: "Agent A".into(), caller: Some(7), runner: r, stop: None };
    // Schalter aus
    let (code, msg) = call("list_image_models", &json!({}), &env(false)).unwrap_err();
    assert_eq!((code.as_str(), crate::mcp::errors::split(&msg).0), ("forbidden", Some("switch_off")));
    let on = env(true);
    // Liste ohne Pfade
    let list = call("list_image_models", &json!({}), &on).unwrap();
    assert_eq!(list["models"][0]["id"], "sd15.safetensors");
    assert_eq!(list["models"][0]["family"], "sd1");
    assert_eq!(list["controlnets"][0]["name"], "canny15");
    assert!(!list.to_string().contains(&*s.data.to_string_lossy().replace('\\', "\\\\")), "keine Pfade");
    // Erzeugen (einziges Modell = Standard), warten
    let out = call("generate_image", &json!({"prompt": "a fox", "count": 2, "width": 64, "height": 64, "steps": 3, "seed": 5, "timeout_secs": 60}), &on).unwrap();
    assert_eq!(out["state"], "done", "{out}");
    let imgs = out["images"].as_array().unwrap();
    assert_eq!(imgs.len(), 2);
    assert!(imgs[0]["path"].as_str().unwrap().starts_with(&*s.data.to_string_lossy()));
    assert_eq!(imgs[0]["seed"], 5);
    let job = r.job(out["job"].as_u64().unwrap()).unwrap();
    assert!(matches!(&job.origin, Origin::Agent { label, caller } if label == "Agent A" && *caller == Some(7)));
    let first = imgs[0]["id"].as_str().unwrap().to_string();
    // Bild ansehen
    let seen = call("read_image", &json!({"image": first, "max_side": 16}), &on).unwrap();
    assert!(seen["image_png_base64"].is_string());
    assert_eq!((seen["width"].as_u64(), seen["original_width"].as_u64(), seen["prompt"].as_str()), (Some(64), Some(64), Some("a fox")), "max_side unter 64 zählt als 64");
    // img2img + ControlNet nur aus Bildern von Agenten
    let out = call("generate_image", &json!({"prompt": "a fox in snow", "init_image": first, "strength": 0.5, "control": {"model": "canny15", "image": first, "preprocess": "canny"}, "width": 64, "height": 64, "steps": 2, "timeout_secs": 60}), &on).unwrap();
    assert_eq!(out["state"], "done", "{out}");
    let last = requests(&s).pop().unwrap();
    assert!(last["init_image"].is_string() && last["control_image"].is_string());
    // Bilder und Aufträge des Nutzers sind unsichtbar
    let uid = r.submit(params(&s), Origin::User, Placement::Front).unwrap();
    assert_eq!(finished(r, uid), State::Done);
    let user_img = r.job(uid).unwrap().images[0].clone();
    assert_eq!(call("read_image", &json!({"image": user_img}), &on).unwrap_err().0, "not_found");
    assert_eq!(call("get_image_job", &json!({"job": uid}), &on).unwrap_err().0, "not_found");
    assert_eq!(call("generate_image", &json!({"prompt": "x", "init_image": user_img}), &on).unwrap_err().0, "not_found");
    // eigener Auftrag lesbar; ohne Warten sofort zurück
    let got = call("get_image_job", &json!({"job": out["job"]}), &on).unwrap();
    assert_eq!(got["state"], "done");
    let quick = call("generate_image", &json!({"prompt": "later", "width": 64, "height": 64, "steps": 2, "timeout_secs": 0}), &on).unwrap();
    assert_ne!(quick["state"], "failed", "{quick}");
    let waited = call("get_image_job", &json!({"job": quick["job"], "timeout_secs": 60}), &on).unwrap();
    assert_eq!(waited["state"], "done", "{waited}");
    // Fehler: unbekanntes Modell, falsche Werte, Pfade statt Kennungen
    assert_eq!(call("generate_image", &json!({"prompt": "x", "model": "nope"}), &on).unwrap_err().0, "not_found");
    assert_eq!(call("generate_image", &json!({"prompt": "x", "count": 9}), &on).unwrap_err().0, "bad_args");
    assert_eq!(call("generate_image", &json!({"prompt": "x", "model": s.model.display().to_string()}), &on).unwrap_err().0, "not_found");
    assert_eq!(call("generate_image", &json!({"prompt": "x", "chain_template": "none"}), &on).unwrap_err().0, "not_found");
    r.shutdown();
}
