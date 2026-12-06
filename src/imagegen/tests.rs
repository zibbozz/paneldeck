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
    let id2 = r.submit(params(&s), Origin::Agent { label: "agent (test)".into() }, Placement::Back).unwrap();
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
