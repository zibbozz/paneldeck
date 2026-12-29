//! Tests des Managers mit dem Ersatz-Server (`examples/fake_llama_server.rs`, von `cargo test` gebaut). Jeder Test hat
//! seinen eigenen Manager, eigene Server-Kennungen und eigene Ports (so laufen sie parallel).

use super::manager::{self, Key, LaunchSpec, Manager, Phase, StopReason, WaitError, Why};
use super::opts::{Backend, LlamaOpts};
use super::program::{Origin, Program, ResolveError};
use super::*;
use crate::llm::config::{LlmModel, LlmServer};
use crate::llm::{ModelInfo, ServerKind};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Ersatz-Server neben dem Testprogramm; fehlt er, wird übersprungen.
pub(crate) fn fake_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let p = exe.parent()?.parent()?.join("examples").join(if cfg!(windows) { "fake_llama_server.exe" } else { "fake_llama_server" });
    p.is_file().then_some(p)
}

/// Eigener Manager (lebt bis zum Ende des Tests), der immer `exe` findet.
pub(crate) fn mgr(exe: PathBuf, cpu_seen: Arc<std::sync::Mutex<Vec<bool>>>) -> &'static Manager {
    let m: &'static Manager = Box::leak(Box::new(Manager::new()));
    m.set_resolver(Arc::new(move |_own: &str, b: Backend, cpu: bool| {
        cpu_seen.lock().unwrap().push(cpu || b == Backend::Cpu);
        Ok(Program { path: exe.clone(), origin: Origin::Bundled, variant: "cpu".into(), cpu_only: cpu, note: None })
    }));
    m.set_free(Arc::new(|_| memory::Free { ram: Some(1 << 40), vram: None }));
    m.set_work_dir(work_dir());
    m
}

/// Eigener Arbeitsordner der Tests (nie der Temp-Ordner selbst).
fn work_dir() -> PathBuf {
    std::env::temp_dir().join(format!("paneldeck-test-llama-work-{}", std::process::id()))
}

/// Temporärer Ordner mit einer GGUF-Datei namens `name`.
pub(crate) fn model_file(tag: &str, name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("paneldeck-test-llama-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join(name);
    std::fs::write(&p, gguf::tests::llama_header()).unwrap();
    p
}

/// Freier Port für einen Test. Der Port wird nach dem Suchen freigegeben und erst später vom Ersatz-Server belegt;
/// damit parallele Tests sich nicht in die Quere kommen (Fehler 10048), vergibt der Prozess jeden Port nur einmal und
/// hält ab ihm `PORT_TRIES` Ports frei von anderen Vergaben (der Manager weicht auf die folgenden Ports aus).
pub(crate) fn free_port() -> u16 {
    static GIVEN: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());
    let mut given = GIVEN.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let p = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        let tries = super::opts::PORT_TRIES;
        if p <= u16::MAX - tries && !given.iter().any(|g| p < g + tries && *g < p + tries) {
            given.push(p);
            return p;
        }
    }
}

pub(crate) fn spec(server: &str, model: &str, file: &std::path::Path, port: u16) -> LaunchSpec {
    let mut o = LlamaOpts::with_file(&file.display().to_string());
    o.port = Some(port);
    LaunchSpec { key: Key::new(server, model), program: String::new(), opts: o, ctx: 4096, api_key: None, max_loaded: 1, idle: None, fit_margin_mib: opts::DEFAULT_FIT_MARGIN_MIB, fit_preview: true }
}

pub(crate) fn wait_for(m: &'static Manager, key: &Key, what: impl Fn(&Phase) -> bool) -> Phase {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let p = m.phase(key).unwrap_or(Phase::Stopped(StopReason::User));
        if what(&p) || Instant::now() > end {
            return p;
        }
        m.tick();
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn log_text(m: &'static Manager, key: &Key) -> String {
    let no = m.status(key).unwrap().no;
    m.log_tail(no, 1000).unwrap().0.join("\n")
}

#[test]
fn a_model_loads_answers_and_stops_with_safe_arguments_and_a_clean_environment() {
    let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
    let m = mgr(exe, Default::default());
    let file = model_file("load", "Llama-3.1-8B-Q4_K_M.gguf");
    let port = free_port();
    let mut s = spec("srv-load", "llama", &file, port);
    s.api_key = Some("sk-local-1".into());
    let key = s.key.clone();
    let p = m.request(s, Why::Chat, false);
    assert!(matches!(p, Phase::Starting | Phase::Loading | Phase::Queued), "{p:?}");
    let r = m.wait_ready(&key, &AtomicBool::new(false), crate::state::Lang::En).expect("bereit");
    assert_eq!(r.port, port);
    assert_eq!(r.n_ctx, Some(4096), "Kontext aus /props");
    assert_eq!(r.api_key.as_deref(), Some("sk-local-1"));
    // Der Schlüssel gilt (über LLAMA_API_KEY, nicht auf der Befehlszeile).
    assert_eq!(manager::http_get(port, "/props", None, Duration::from_secs(5)).unwrap().0, 401);
    assert_eq!(manager::http_get(port, "/props", Some("sk-local-1"), Duration::from_secs(5)).unwrap().0, 200);
    let log = log_text(m, &key);
    for want in ["--offline", "--no-webui", "--host 127.0.0.1", "--log-colors off", "-ngl 0", "-fa off", "--fit on", "-np 1", "--no-jinja", "--no-slots", "--cors-origins localhost", "--no-cors-credentials", "--video-ffmpeg-dir", "fake-llama-server api-key: set"] {
        assert!(log.contains(want), "{want} fehlt:\n{log}");
    }
    assert!(!log.contains("env-leak") && !log.contains("sk-local-1"), "{log}");
    // Eigener Arbeitsordner, nie der Temp-Ordner selbst.
    assert!(log.lines().any(|l| l.starts_with("fake-llama-server cwd: ") && l.ends_with(&work_dir().display().to_string())), "{log}");
    // Für Agenten: eigene Zeilen ohne Pfade und Ports (die Zeilen des Servers sind seine eigene Ausgabe).
    let no = m.status(&key).unwrap().no;
    let own: Vec<String> = m.log_tail_agent(no, 1000).unwrap().0.into_iter().filter(|l| l.starts_with(manager::OWN_PREFIX)).collect();
    assert!(own.len() >= 3, "{own:?}");
    for l in &own {
        assert!(!l.contains(&port.to_string()) && !l.contains(&file.display().to_string()) && !l.contains("fake_llama_server"), "{l}");
    }
    assert!(log.contains(&format!("{} program: ", manager::OWN_PREFIX.trim_end())) && log.contains(&port.to_string()), "für den Nutzer mit Pfad und Port:\n{log}");
    let st = m.status(&key).unwrap();
    assert_eq!((st.phase.model_state(), st.phase.process_status(), st.process_id().starts_with("llamacpp-")), ("loaded", "running", true));
    assert!(m.stop(&key, StopReason::User));
    assert_eq!(wait_for(m, &key, |p| matches!(p, Phase::Stopped(_))), Phase::Stopped(StopReason::User));
    assert!(manager::http_get(port, "/health", None, Duration::from_millis(500)).is_err(), "Prozess beendet");
}

#[test]
fn one_model_at_a_time_waits_for_running_answers_then_swaps() {
    let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
    let m = mgr(exe, Default::default());
    let a = spec("srv-swap", "a", &model_file("swap", "a.gguf"), free_port());
    let b = spec("srv-swap", "b", &model_file("swap", "b.gguf"), free_port());
    let (ka, kb) = (a.key.clone(), b.key.clone());
    m.request(a, Why::Chat, false);
    m.wait_ready(&ka, &AtomicBool::new(false), crate::state::Lang::En).unwrap();
    // a antwortet gerade: b wartet.
    let guard = m.begin_use(&ka);
    assert_eq!(m.request(b.clone(), Why::Chat, false), Phase::Queued);
    std::thread::sleep(Duration::from_millis(400));
    m.tick();
    assert_eq!(m.phase(&kb), Some(Phase::Queued));
    assert_eq!(m.phase(&ka), Some(Phase::Ready), "ein antwortendes Modell wird nie entladen");
    drop(guard);
    assert_eq!(wait_for(m, &kb, |p| *p == Phase::Ready), Phase::Ready);
    assert_eq!(m.phase(&ka), Some(Phase::Stopped(StopReason::Swapped)));
    // Grenze 2: beide dürfen laufen.
    let mut a2 = spec("srv-swap2", "a", &model_file("swap2", "a.gguf"), free_port());
    let mut b2 = spec("srv-swap2", "b", &model_file("swap2", "b.gguf"), free_port());
    a2.max_loaded = 2;
    b2.max_loaded = 2;
    let (ka2, kb2) = (a2.key.clone(), b2.key.clone());
    m.request(a2, Why::Chat, false);
    m.request(b2, Why::Chat, false);
    assert_eq!(wait_for(m, &ka2, |p| *p == Phase::Ready), Phase::Ready);
    assert_eq!(wait_for(m, &kb2, |p| *p == Phase::Ready), Phase::Ready);
    m.stop_all();
    m.wait_all_stopped(Duration::from_secs(10));
}

#[test]
fn crashes_report_the_last_lines_and_preload_never_restarts_them() {
    let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
    let cpu = Arc::new(std::sync::Mutex::new(Vec::new()));
    let m = mgr(exe, cpu.clone());
    let s = spec("srv-crash", "c", &model_file("crash", "crash-model.gguf"), free_port());
    let key = s.key.clone();
    m.request(s.clone(), Why::Chat, false);
    let e = m.wait_ready(&key, &AtomicBool::new(false), crate::state::Lang::En).unwrap_err();
    let WaitError::Failed(text) = e else { panic!("{e:?}") };
    assert!(text.contains("exit code 3") && text.contains("fake crash while loading"), "{text}");
    assert_eq!(m.phase(&key), Some(Phase::Crashed));
    assert!(m.take_notices().iter().any(|n| matches!(n, manager::Notice::Crashed { .. })));
    let st = m.status(&key).unwrap();
    let (lines, _) = m.log_tail(st.no, manager::CRASH_LINES).unwrap();
    let (b, alarm) = manager::banner(&st, crate::state::Lang::De, &lines).unwrap();
    assert!(alarm && b.contains("abgestürzt") && b.contains("fake crash"), "{b}");
    // Vorladen startet einen abgestürzten Server nicht neu, ein Chat schon.
    assert_eq!(m.request(s.clone(), Why::Preload, false), Phase::Crashed);
    // „Mit CPU starten“
    m.restart(&key, None, true, Why::User);
    assert_eq!(wait_for(m, &key, |p| *p == Phase::Crashed), Phase::Crashed);
    assert_eq!(cpu.lock().unwrap().last(), Some(&true));
    // Absturz nach dem Laden
    let s2 = spec("srv-crash2", "d", &model_file("crash2", "die-later.gguf"), free_port());
    let k2 = s2.key.clone();
    m.request(s2, Why::Chat, false);
    m.wait_ready(&k2, &AtomicBool::new(false), crate::state::Lang::En).unwrap();
    assert_eq!(wait_for(m, &k2, |p| *p == Phase::Crashed), Phase::Crashed);
    assert_eq!(m.status(&k2).unwrap().exit_code, Some(5));
}

#[test]
fn idle_unload_memory_warning_and_ports() {
    let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
    let m = mgr(exe, Default::default());
    // Leerlauf
    let mut s = spec("srv-idle", "i", &model_file("idle", "i.gguf"), free_port());
    s.idle = Some(Duration::from_millis(300));
    let key = s.key.clone();
    m.request(s, Why::Preload, false);
    m.wait_ready(&key, &AtomicBool::new(false), crate::state::Lang::En).unwrap();
    {
        let _g = m.begin_use(&key);
        std::thread::sleep(Duration::from_millis(500));
        m.tick();
        assert_eq!(m.phase(&key), Some(Phase::Ready), "während einer Antwort nie entladen");
    }
    assert_eq!(wait_for(m, &key, |p| matches!(p, Phase::Stopped(_))), Phase::Stopped(StopReason::Idle));
    assert!(log_text(m, &key).contains("unloaded after"));
    // Speicher-Warnung: nicht laden, bis „trotzdem“
    let m2 = mgr(fake_exe().unwrap(), Default::default());
    m2.set_free(Arc::new(|_| memory::Free { ram: Some(1000), vram: None }));
    let s = spec("srv-mem", "m", &model_file("mem", "m.gguf"), free_port());
    let key = s.key.clone();
    m2.request(s.clone(), Why::Preload, false);
    let p = wait_for(m2, &key, |p| matches!(p, Phase::MemoryWarning(_)));
    assert!(matches!(p, Phase::MemoryWarning(_)), "{p:?}");
    assert!(matches!(m2.wait_ready(&key, &AtomicBool::new(false), crate::state::Lang::En), Err(WaitError::Memory(_))));
    assert!(matches!(m2.request(s.clone(), Why::Chat, false), Phase::MemoryWarning(_)), "Senden lädt nicht gegen die Warnung");
    m2.load_anyway(s);
    assert_eq!(wait_for(m2, &key, |p| *p == Phase::Ready), Phase::Ready);
    m2.stop_all();
    // Genau dieser Port, belegt: Fehler; sonst der nächste freie
    let bp = free_port();
    let _busy = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, bp)).expect("vergebener Port ist frei");
    let mut s = spec("srv-port", "p", &model_file("port", "p.gguf"), bp);
    s.opts.exact_port = true;
    let key = s.key.clone();
    m.request(s.clone(), Why::Chat, false);
    let e = m.wait_ready(&key, &AtomicBool::new(false), crate::state::Lang::En).unwrap_err();
    assert!(matches!(&e, WaitError::Failed(t) if t.contains(&bp.to_string())), "{e:?}");
    s.opts.exact_port = false;
    m.request(s, Why::Chat, false);
    let r = m.wait_ready(&key, &AtomicBool::new(false), crate::state::Lang::En).unwrap();
    assert!(r.port > bp);
    assert!(log_text(m, &key).contains("is in use"));
    m.stop_all();
    m.wait_all_stopped(Duration::from_secs(10));
}

#[test]
fn missing_program_and_files_fail_with_a_clear_text() {
    let m: &'static Manager = Box::leak(Box::new(Manager::new()));
    m.set_resolver(Arc::new(|_, _, _| Err(ResolveError::NotFound)));
    let s = spec("srv-none", "n", &model_file("none", "n.gguf"), free_port());
    let key = s.key.clone();
    m.request(s, Why::Chat, false);
    let e = m.wait_ready(&key, &AtomicBool::new(false), crate::state::Lang::De).unwrap_err();
    // Der Text folgt der Sprache der Oberfläche (in Tests Englisch).
    assert!(matches!(&e, WaitError::Failed(t) if t.contains("llama-server")), "{e:?}");
    assert_eq!(m.phase(&key), Some(Phase::Failed));
    // abbrechen
    let cancel = AtomicBool::new(true);
    assert_eq!(m.wait_ready(&key, &cancel, crate::state::Lang::En), Err(WaitError::Cancelled));
    let Some(exe) = fake_exe() else { return };
    let m = mgr(exe, Default::default());
    let mut s = spec("srv-nofile", "x", &model_file("nofile", "x.gguf"), free_port());
    s.opts.file = r"Z:\does\not\exist.gguf".into();
    let key = s.key.clone();
    m.request(s, Why::Chat, false);
    let e = m.wait_ready(&key, &AtomicBool::new(false), crate::state::Lang::En).unwrap_err();
    assert!(matches!(&e, WaitError::Failed(t) if t.contains("model file is missing")), "{e:?}");
}

#[test]
fn settings_give_the_launch_spec_and_the_short_line() {
    let file = model_file("spec", "Llama-3.1-8B-Instruct-Q4_K_M.gguf");
    let mut s = LlmServer { id: "srv-x".into(), kind: ServerKind::LlamaCpp, ..Default::default() };
    s.llamacpp.idle_minutes = Some(0);
    s.llamacpp.max_loaded = Some(3);
    s.set_model_cfg(LlmModel { llamacpp: Some(LlamaOpts::with_file(&file.display().to_string())), ..LlmModel::named("llama") });
    s.last_models.push(ModelInfo { name: "llama".into(), tools: None, context_length: Some(131072), vision: None });
    let sp = spec_for(&s, "llama", crate::state::Lang::En).unwrap();
    assert_eq!((sp.ctx, sp.max_loaded, sp.idle, sp.api_key.clone()), (32768, 3, None, None));
    s.llamacpp.idle_minutes = None;
    assert_eq!(spec_for(&s, "llama", crate::state::Lang::En).unwrap().idle, Some(Duration::from_secs(600)), "Standard 10 min");
    let mut cfg = s.model_cfg("llama");
    cfg.context_length = Some(8192);
    cfg.llamacpp.as_mut().unwrap().idle_minutes = Some(3);
    s.set_model_cfg(cfg);
    let sp = spec_for(&s, "llama", crate::state::Lang::En).unwrap();
    assert_eq!((sp.ctx, sp.idle), (8192, Some(Duration::from_secs(180))));
    assert!(spec_for(&s, "unknown", crate::state::Lang::En).is_err());
    // Ohne Jinja: keine Werkzeuge; mit Jinja: erkannt
    assert_eq!(s.tools_supported("llama"), Some(false));
    assert!(s.llama_without_jinja("llama"));
    let mut cfg = s.model_cfg("llama");
    cfg.llamacpp.as_mut().unwrap().jinja = true;
    s.set_model_cfg(cfg);
    assert_eq!(s.tools_supported("llama"), None);
    assert_eq!(s.request_context("llama", Some(100_000)), 8192, "eigener Kontext, kein automatischer");
    let info = file_info(&s, "llama").unwrap();
    let line = short_line(Some(&info), &file.display().to_string(), 4_900_000_000, true, crate::state::Lang::De);
    assert_eq!(line, "8B · Q4_K_M · 4,9 GB · max. 128K · Bilder");
    assert_eq!(short_line(None, "x-7B-q8_0.gguf", 0, false, crate::state::Lang::En), "7B · Q8_0");
    // Hin und zurück in settings.json; ältere Versionen behalten den Eintrag als unlesbar.
    let j = serde_json::to_value(&s).unwrap();
    assert_eq!(j["kind"], "llamacpp");
    assert_eq!(j["llamacpp"]["max_loaded"], 3);
    assert_eq!(serde_json::from_value::<LlmServer>(j.clone()).unwrap(), s);
    assert!(j["models"][0]["llamacpp"]["file"].as_str().unwrap().ends_with(".gguf"));
}

/// Ende zu Ende: ein Chat mit einem llama.cpp-Modell startet den Server selbst (eigener Pfad = Ersatz-Server), wartet
/// mit `Loading` auf ihn und streamt die Antwort über das OpenAI-kompatible Protokoll.
#[test]
fn a_chat_starts_the_server_and_gets_its_answer() {
    use crate::chat::backend::{ChatBackend, TurnContext, TurnEvent};
    let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
    let file = model_file("chat", "Chat-Model-Q4_K_M.gguf");
    let mut o = LlamaOpts::with_file(&file.display().to_string());
    o.port = Some(free_port());
    let id = format!("srv-chat-{}", std::process::id());
    let mut s = LlmServer { id: id.clone(), kind: ServerKind::LlamaCpp, ..Default::default() };
    s.llamacpp.program = exe.display().to_string();
    s.set_model_cfg(LlmModel { llamacpp: Some(o), ..LlmModel::named("chat") });
    manager::manager().set_work_dir(work_dir());
    let meta = crate::state::ChatMeta { server: id.clone(), model: "chat".into() };
    let cx = TurnContext { servers: vec![s], ..TurnContext::default() };
    let hist = vec![crate::chat::store::ChatMsg::new(crate::chat::store::Role::User, "hello llama")];
    let h = crate::chat::LlmBackend::new().start(&meta, &hist, &cx, Arc::new(|| {}));
    let mut ev = Vec::new();
    while let Ok(e) = h.rx.recv_timeout(Duration::from_secs(30)) {
        let end = matches!(e, TurnEvent::Done | TurnEvent::Error(_));
        ev.push(e);
        if end {
            break;
        }
    }
    let text: String = ev.iter().filter_map(|e| if let TurnEvent::Delta(d) = e { Some(d.as_str()) } else { None }).collect();
    assert!(ev.contains(&TurnEvent::Loading(true)) && ev.contains(&TurnEvent::Loading(false)), "{ev:?}");
    assert_eq!(text, "fake-llama: hello llama", "{ev:?}");
    assert!(matches!(ev.last(), Some(TurnEvent::Done)), "{ev:?}");
    let key = Key::new(&id, "chat");
    assert_eq!(manager::manager().phase(&key), Some(Phase::Ready));
    // Der Wächter fällt kurz nach `Done` (am Ende des Fadens).
    let end = Instant::now() + Duration::from_secs(5);
    while manager::manager().status(&key).unwrap().busy > 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(manager::manager().status(&key).unwrap().busy, 0, "nach der Antwort nicht mehr belegt");
    manager::manager().stop(&key, StopReason::User);
    wait_for(manager::manager(), &key, |p| matches!(p, Phase::Stopped(_)));
}

/// Manager mit einer langsamen Programmsuche (der Lauf bleibt so lange in `Starting`).
fn slow_mgr(exe: PathBuf, delay: Duration) -> &'static Manager {
    let m: &'static Manager = Box::leak(Box::new(Manager::new()));
    m.set_resolver(Arc::new(move |_own: &str, _b: Backend, cpu: bool| {
        std::thread::sleep(delay);
        Ok(Program { path: exe.clone(), origin: Origin::Bundled, variant: "cpu".into(), cpu_only: cpu, note: None })
    }));
    m.set_free(Arc::new(|_| memory::Free { ram: Some(1 << 40), vram: None }));
    m.set_work_dir(work_dir());
    m
}

/// Review #404, 2: Bei der Grenze 2 entlädt ein drittes Modell nur eines (das am längsten unbenutzte), nicht alle.
#[test]
fn a_new_model_evicts_only_as_many_as_needed() {
    let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
    let m = mgr(exe, Default::default());
    let mk = |n: &str| {
        let mut s = spec("srv-evict", n, &model_file("evict", &format!("{n}.gguf")), free_port());
        s.max_loaded = 2;
        s
    };
    let (a, b, c) = (mk("a"), mk("b"), mk("c"));
    let (ka, kb, kc) = (a.key.clone(), b.key.clone(), c.key.clone());
    m.request(a, Why::Chat, false);
    assert_eq!(wait_for(m, &ka, |p| *p == Phase::Ready), Phase::Ready);
    std::thread::sleep(Duration::from_millis(20));
    m.request(b, Why::Chat, false);
    assert_eq!(wait_for(m, &kb, |p| *p == Phase::Ready), Phase::Ready);
    m.request(c, Why::Chat, false);
    assert_eq!(wait_for(m, &kc, |p| *p == Phase::Ready), Phase::Ready);
    assert_eq!(m.phase(&ka), Some(Phase::Stopped(StopReason::Swapped)), "a war am längsten unbenutzt");
    assert_eq!(m.phase(&kb), Some(Phase::Ready), "b bleibt geladen");
    m.stop_all();
    m.wait_all_stopped(Duration::from_secs(10));
}

/// Review #404, 3: Stoppen während des Starts startet keinen Prozess mehr; Neustart während des Starts startet neu;
/// ein Agenten-Laden während des Beendens lädt danach.
#[test]
fn stop_and_restart_while_starting_are_not_lost() {
    let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
    let m = slow_mgr(exe, Duration::from_millis(600));
    let s = spec("srv-starting", "s", &model_file("starting", "s.gguf"), free_port());
    let key = s.key.clone();
    assert_eq!(m.request(s.clone(), Why::Chat, false), Phase::Starting);
    assert!(m.stop(&key, StopReason::User));
    assert_eq!(m.phase(&key), Some(Phase::Stopping));
    assert_eq!(wait_for(m, &key, |p| matches!(p, Phase::Stopped(_))), Phase::Stopped(StopReason::User));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!log_text(m, &key).contains("fake-llama-server args"), "kein Prozess gestartet:\n{}", log_text(m, &key));
    assert!(manager::http_get(s.opts.port.unwrap(), "/health", None, Duration::from_millis(300)).is_err());
    // Neustart mitten im Start: danach läuft er.
    m.request(s.clone(), Why::Chat, false);
    assert_eq!(m.restart(&key, Some(s.clone()), false, Why::User), Phase::Stopping);
    assert_eq!(wait_for(m, &key, |p| *p == Phase::Ready), Phase::Ready);
    // Paneldeck schließt mitten im Start: nichts bleibt übrig.
    m.stop(&key, StopReason::User);
    wait_for(m, &key, |p| matches!(p, Phase::Stopped(_)));
    m.request(s.clone(), Why::Chat, false);
    m.stop_all();
    m.wait_all_stopped(Duration::from_secs(5));
    assert_eq!(m.phase(&key), Some(Phase::Stopped(StopReason::Quit)));
    // Laden, während das Modell beendet wird: lädt danach.
    let m2 = mgr(fake_exe().unwrap(), Default::default());
    let s2 = spec("srv-reload", "r", &model_file("reload", "r.gguf"), free_port());
    let k2 = s2.key.clone();
    m2.request(s2.clone(), Why::Chat, false);
    assert_eq!(wait_for(m2, &k2, |p| *p == Phase::Ready), Phase::Ready);
    m2.stop(&k2, StopReason::User);
    assert_eq!(m2.request(s2, Why::Agent("agent".into()), false), Phase::Stopping);
    assert_eq!(wait_for(m2, &k2, |p| *p == Phase::Ready), Phase::Ready);
    m2.stop_all();
    m2.wait_all_stopped(Duration::from_secs(10));
}

/// Review #404, 4: Ein Chat mitten in einer Runde (zwischen Werkzeugschritten, ohne laufende Anfrage) hält sein Modell:
/// kein Leerlauf, kein Wechsel; erst danach.
#[test]
fn a_chat_in_the_middle_of_a_round_holds_its_model() {
    let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
    let m = mgr(exe, Default::default());
    let mut a = spec("srv-hold", "a", &model_file("hold", "a.gguf"), free_port());
    a.idle = Some(Duration::from_millis(200));
    let b = spec("srv-hold", "b", &model_file("hold", "b.gguf"), free_port());
    let (ka, kb) = (a.key.clone(), b.key.clone());
    m.request(a, Why::Chat, false);
    assert_eq!(wait_for(m, &ka, |p| *p == Phase::Ready), Phase::Ready);
    m.set_held(&[ka.clone()].into_iter().collect());
    assert!(m.status(&ka).unwrap().busy > 0, "zählt als antwortend");
    std::thread::sleep(Duration::from_millis(400));
    m.tick();
    assert_eq!(m.phase(&ka), Some(Phase::Ready), "kein Leerlauf mitten in der Runde");
    assert_eq!(m.request(b, Why::Preload, false), Phase::Queued, "anderes Modell wartet");
    std::thread::sleep(Duration::from_millis(300));
    m.tick();
    assert_eq!((m.phase(&ka), m.phase(&kb)), (Some(Phase::Ready), Some(Phase::Queued)));
    // Runde zu Ende: b darf, a wird entladen.
    m.set_held(&Default::default());
    assert_eq!(wait_for(m, &kb, |p| *p == Phase::Ready), Phase::Ready);
    assert_eq!(m.phase(&ka), Some(Phase::Stopped(StopReason::Swapped)));
    m.stop_all();
    m.wait_all_stopped(Duration::from_secs(10));
}

/// Review #404, 10: Ein anstehender Neustart (z. B. Adresse von 0.0.0.0 zurück auf 127.0.0.1) wartet, bis das Modell
/// nicht mehr antwortet, und übernimmt dann die neuen Angaben. (Geprüft am Kontext – ein Test auf 0.0.0.0 löste eine
/// Firewall-Frage aus.)
#[test]
fn a_pending_restart_waits_for_the_answer_and_then_applies() {
    let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
    let m = mgr(exe, Default::default());
    let s = spec("srv-again", "h", &model_file("again", "h.gguf"), free_port());
    let key = s.key.clone();
    m.request(s.clone(), Why::Chat, false);
    assert_eq!(wait_for(m, &key, |p| *p == Phase::Ready), Phase::Ready);
    assert!(log_text(m, &key).contains("-c 4096"));
    let guard = m.begin_use(&key);
    let mut back = s.clone();
    back.ctx = 8192;
    m.restart_soon(&key, back);
    std::thread::sleep(Duration::from_millis(300));
    m.tick();
    let st = m.status(&key).unwrap();
    assert_eq!((st.phase.clone(), st.restart_pending, st.ctx), (Phase::Ready, true, 4096), "nie mitten in einer Antwort");
    drop(guard);
    let end = Instant::now() + Duration::from_secs(20);
    while (m.status(&key).unwrap().ctx != 8192 || m.phase(&key) != Some(Phase::Ready)) && Instant::now() < end {
        m.tick();
        std::thread::sleep(Duration::from_millis(30));
    }
    let st = m.status(&key).unwrap();
    assert_eq!((st.phase.clone(), st.ctx, st.n_ctx, st.restart_pending), (Phase::Ready, 8192, Some(8192), false));
    m.stop_all();
    m.wait_all_stopped(Duration::from_secs(10));
}

/// Klicktest 3.4.0: Gemma 4 ohne Jinja – llama-server meldet HTTP 500 „try using --jinja“; der Chat bietet dann an,
/// Jinja einzuschalten. Andere Fehler bekommen den Hinweis nicht.
#[test]
fn errors_that_ask_for_jinja_are_recognised() {
    for yes in [
        "Der Server meldet einen Fehler (HTTP 500): this custom template is not supported, try using --jinja",
        "The server reported an error (HTTP 500): this custom template is not supported, try using --jinja",
        "TRY USING --JINJA",
        "Chat template requires the Jinja engine",
        "jinja: unsupported TEMPLATE",
    ] {
        assert!(error_needs_jinja(yes), "{yes}");
    }
    for no in ["", "Der Server meldet einen Fehler (HTTP 500): out of memory", "template not found", "jinja", "connection refused", "the chat template could not be applied"] {
        assert!(!error_needs_jinja(no), "{no}");
    }
}

/// KI-Inline-Vervollständigung (#397): `try_ready` wartet nie – `None`, solange der Server lädt, dann die Adresse;
/// Fehler und unbekannte Modelle sofort.
#[test]
fn try_ready_never_blocks() {
    let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
    let m = mgr(exe, Default::default());
    let lang = crate::state::Lang::En;
    let port = free_port();
    let s = spec("srv-try", "slow", &model_file("try", "slow-model.gguf"), port);
    let key = s.key.clone();
    assert!(matches!(m.try_ready(&key, lang), Some(Err(WaitError::Failed(_)))), "unbekannt: sofort ein Fehler");
    m.request(s, Why::Preload, false);
    let t0 = Instant::now();
    assert!(m.try_ready(&key, lang).is_none(), "lädt noch (1,5 s)");
    assert!(t0.elapsed() < Duration::from_millis(500), "wartet nicht");
    wait_for(m, &key, |p| *p == Phase::Ready);
    let r = m.try_ready(&key, lang).expect("fertig").expect("bereit");
    assert_eq!(r.port, port);
    m.stop(&key, StopReason::User);
    wait_for(m, &key, |p| matches!(p, Phase::Stopped(_)));
    assert!(matches!(m.try_ready(&key, lang), Some(Err(WaitError::Failed(t))) if t.contains("ended")));
    // Abgestürzt: sofort der Text des Absturzes.
    let c = spec("srv-try", "crash", &model_file("try-crash", "crash.gguf"), free_port());
    let ck = c.key.clone();
    m.request(c, Why::Preload, false);
    wait_for(m, &ck, |p| *p == Phase::Crashed);
    assert!(matches!(m.try_ready(&ck, lang), Some(Err(WaitError::Failed(t))) if t.contains("crashed")));
}

/// Review 3.5.0 (H1): Die KI-Inline-Vervollständigung (`Why::Inline`) lädt von selbst nie ein vom Nutzer gestopptes
/// Modell neu und verdrängt nie das Modell eines Chats; von Hand (`Why::Chat`) geht beides wie bisher.
#[test]
fn inline_completion_neither_restarts_user_stopped_models_nor_swaps_others_out() {
    let Some(exe) = fake_exe() else { return eprintln!("fake_llama_server fehlt – übersprungen") };
    let m = mgr(exe, Default::default());
    let chat = spec("srv-inline", "chat", &model_file("inline", "chat.gguf"), free_port());
    let code = spec("srv-inline", "code", &model_file("inline", "code.gguf"), free_port());
    let (kc, kk) = (chat.key.clone(), code.key.clone());
    // Neues Modell mit freiem Platz: lädt.
    assert_ne!(m.request(code.clone(), Why::Inline, false), Phase::Stopped(StopReason::User));
    assert_eq!(wait_for(m, &kk, |p| *p == Phase::Ready), Phase::Ready);
    // Vom Nutzer gestoppt: von selbst nicht wieder (auch nicht während des Beendens).
    m.stop(&kk, StopReason::User);
    assert_ne!(m.request(code.clone(), Why::Inline, false), Phase::Queued, "kein Neustart nach dem Beenden");
    assert_eq!(wait_for(m, &kk, |p| matches!(p, Phase::Stopped(_))), Phase::Stopped(StopReason::User));
    assert_eq!(m.request(code.clone(), Why::Inline, false), Phase::Stopped(StopReason::User));
    std::thread::sleep(Duration::from_millis(200));
    m.tick();
    assert_eq!(m.phase(&kk), Some(Phase::Stopped(StopReason::User)), "bleibt gestoppt");
    // Der Chat belegt den einzigen Platz („Höchstens geladen = 1“): Inline verdrängt ihn nicht …
    m.request(chat.clone(), Why::Chat, false);
    assert_eq!(wait_for(m, &kc, |p| *p == Phase::Ready), Phase::Ready);
    // … auch nicht, nachdem es von Hand geladen und dann für den Chat entladen wurde.
    m.request(code.clone(), Why::Chat, false);
    assert_eq!(wait_for(m, &kk, |p| *p == Phase::Ready), Phase::Ready);
    assert_eq!(wait_for(m, &kc, |p| matches!(p, Phase::Stopped(_))), Phase::Stopped(StopReason::Swapped), "von Hand verdrängt wie bisher");
    m.request(chat, Why::Chat, false);
    assert_eq!(wait_for(m, &kc, |p| *p == Phase::Ready), Phase::Ready);
    assert_eq!(wait_for(m, &kk, |p| matches!(p, Phase::Stopped(_))), Phase::Stopped(StopReason::Swapped));
    assert_eq!(m.request(code.clone(), Why::Inline, false), Phase::Stopped(StopReason::Swapped), "kein Platz");
    std::thread::sleep(Duration::from_millis(200));
    m.tick();
    assert_eq!((m.phase(&kc), m.phase(&kk)), (Some(Phase::Ready), Some(Phase::Stopped(StopReason::Swapped))));
    // Von Hand lädt es trotzdem (und verdrängt den Chat wie bisher).
    m.request(code, Why::Chat, false);
    assert_eq!(wait_for(m, &kk, |p| *p == Phase::Ready), Phase::Ready);
    m.stop_all();
    m.wait_all_stopped(Duration::from_secs(10));
}

/// #409: `list_models.fit` – ohne Datei nichts zu rechnen, mit abgeschalteter genauer Berechnung die Schätzung (≈) mit
/// Grund, ohne Programm daneben die Schätzung mit dem Grund `missing`.
#[test]
fn fit_summary_reports_unavailable_disabled_and_missing_program() {
    let missing = LlmServer { id: "srv-fit-none".into(), kind: ServerKind::LlamaCpp, ..Default::default() };
    assert_eq!(fit_summary(&missing, "nope").json()["quality"], "unavailable", "unbekanntes Modell");
    let file = model_file("fitsum", "Llama-3.1-8B-Instruct-Q4_K_M.gguf");
    let mut s = LlmServer { id: "srv-fit-sum".into(), kind: ServerKind::LlamaCpp, ..Default::default() };
    s.set_model_cfg(LlmModel { llamacpp: Some(LlamaOpts::with_file(&file.display().to_string())), ..LlmModel::named("m") });
    s.llamacpp.fit_preview = false;
    // Der Kopf wird im Hintergrund gelesen: kurz warten.
    let t = Instant::now();
    let j = loop {
        let j = fit_summary(&s, "m").json();
        if j["quality"] != "pending" || t.elapsed() > Duration::from_secs(10) {
            break j;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(j["quality"], "approx", "{j}");
    assert_eq!(j["reason"], "disabled", "{j}");
    assert!(j["need_mb"]["ram"].as_u64().is_some() && j["recommended"]["context"].is_null(), "{j}");
    let text = j.to_string();
    assert!(!text.contains("fitsum") && !text.contains("paneldeck-test"), "keine Pfade: {text}");
}
