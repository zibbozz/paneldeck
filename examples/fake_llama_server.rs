//! Ersatz für `llama-server` (#404) in Tests und im Smoke-Test: antwortet auf `--help` (Hilfe des gepinnten Builds
//! b12835), `--version` und `--list-devices` (ein Vulkan-Gerät, wenn die Datei in einem Ordner `vulkan` liegt) und
//! startet sonst einen kleinen HTTP-Server mit `/health`, `/props`, `/v1/models`, `/v1/chat/completions` (Datenstrom),
//! `/tokenize` und `/infill` (KI-Inline-Vervollständigung, #397). Verhalten nach dem Namen der Modelldatei: `crash` =
//! beim Laden mit Exit-Code 3 beenden, `slow` = 1,5 s laden, `die-later` = nach dem Laden in 1 s abstürzen, `nofim` =
//! `/infill` antwortet wie llama-server bei einem Modell ohne FIM-Tokens (501). Unter dem Dateinamen
//! `llama-fit-params(.exe)` antwortet er wie dieses Programm (#409, siehe [`fit_params`]). Mit `LLAMA_API_KEY` in der Umgebung braucht alles außer
//! `/health` den Schlüssel. Kein Teil der veröffentlichten Programme; `cargo test` baut ihn als Beispiel.
//!
//! Agentenmodus (#328): `-np N` teilt den Kontext auf N Plätze (`/props` meldet `n_ctx` je Platz und `total_slots`),
//! jede Antwort trägt `timings` wie llama-server (Datenstrom: im Abschnitt mit `usage`), und jede Anfrage an
//! `/v1/chat/completions` landet als Zeile in `fake-llama-requests.log` neben dem Programm (`id_slot`, Zahl der
//! Werkzeuge, letzte Rolle, ob `run_subagent` angeboten ist = Hauptagent). Liegt `fake-llama-script.json` neben dem Programm, antwortet er nach dessen Regeln mit Text
//! und/oder Werkzeugaufrufen (siehe [`scripted`]), sonst mit einem Echo.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

const HELP: &str = include_str!("../src/llm/llamacpp/testdata/help-b12835.txt");

fn arg(args: &[String], names: &[&str]) -> Option<String> {
    args.iter().position(|a| names.contains(&a.as_str())).and_then(|i| args.get(i + 1)).cloned()
}

const FIT_HELP: &str = include_str!("../src/llm/llamacpp/testdata/fit-params-help-b12835.txt");

/// Wie `llama-fit-params` (#409): heißt die Datei `llama-fit-params(.exe)`, antwortet der Ersatz-Server so, wie das echte
/// Programm es tut (Format an Build b12835 gemessen, siehe `src/llm/llamacpp/testdata/fit-*.jsonl`): `--help`,
/// `--version`, sonst JSONL-Zeilen und als letzte Zeile die angepassten Argumente. Server-Optionen (`--host`, `--jinja`,
/// `--mmproj` …) lehnt es mit Exit-Code 1 ab. Verhalten nach dem Namen der Modelldatei: `fitno` = passt nicht (Exit 1),
/// `fitload` = Ladefehler (Exit 1), `fitcrash` = Absturz (Windows 0xC0000005, sonst SIGSEGV), `fitslow` = hängt (Zeitlimit),
/// `fitsmall` = ohne `-c` höchstens 70000 Kontext, `moe` = Experten-Muster (`-ot`) für 3 Schichten bei `-ngl auto`,
/// `gpu` = eine (Ersatz-)Grafikkarte, wenn nicht `-dev none` (Zahlen frei erfunden: der Entwicklungsrechner konnte das
/// echte Format der Zeilen für Grafikkarten nicht messen). Die Aufrufe zählt die Datei `fit-calls.log` neben dem Programm.
fn fit_params(args: &[String]) {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{FIT_HELP}");
        return;
    }
    if args.iter().any(|a| a == "--version") {
        println!("version: 1.1.0-dev (build 12835, commit fake)");
        return;
    }
    // Aufrufe zählen: Datei `fit-calls.log` neben dem Programm (die Umgebung wird von Paneldeck bereinigt).
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        use std::io::Write as _;
        if let Ok(mut o) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("fit-calls.log")) {
            let _ = writeln!(o, "{}", args.join(" "));
        }
    }
    for a in args {
        if ["--host", "--port", "--jinja", "--no-jinja", "--mmproj", "--api-key", "--no-webui", "-a", "--alias", "--chat-template", "--temp", "-t"].contains(&a.as_str()) {
            eprintln!("error: invalid argument: {a}");
            std::process::exit(1);
        }
    }
    let model = arg(args, &["-m", "--model"]).unwrap_or_default();
    let lower = std::path::Path::new(&model).file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let log = |level: &str, msg: &str| println!("{}", serde_json::json!({"type": "log", "time": 1, "level": level, "msg": format!("{msg}\n")}));
    log("info", "common_params_fit_impl: getting device memory data for initial parameters:");
    if lower.contains("fitslow") {
        std::thread::sleep(Duration::from_secs(60));
    }
    if lower.contains("fitcrash") {
        #[cfg(windows)]
        std::process::exit(0xC000_0005u32 as i32);
        #[cfg(unix)]
        // SAFETY: nur ein Signal an den eigenen Prozess (Absturz nachstellen). Die Rust-Laufzeit fängt SIGSEGV selbst ab
        // (Stapelüberlauf-Erkennung): ihr Handler kehrt bei einem selbst ausgelösten Signal zurück, der Prozess liefe weiter.
        // Daher zuerst die Standardbehandlung setzen, dann auslösen.
        unsafe {
            libc::signal(libc::SIGSEGV, libc::SIG_DFL);
            libc::raise(libc::SIGSEGV);
        }
        #[cfg(unix)]
        std::process::abort();
    }
    if lower.contains("fitload") {
        log("error", &format!("gguf_init_from_file: failed to open GGUF file '{model}' (No such file or directory)"));
        log("error", "llama_model_load_from_file_impl: failed to load model");
        log("error", "common_fit_params: encountered an error while trying to fit params to free device memory: failed to load model");
        log("error", "llama_fit_params: failed to fit CLI arguments to free memory, exiting...");
        std::process::exit(1);
    }
    let ctx: Option<u64> = arg(args, &["-c", "--ctx-size"]).and_then(|c| c.parse().ok());
    let ngl = arg(args, &["-ngl", "--n-gpu-layers", "--gpu-layers"]).unwrap_or_else(|| "auto".into());
    let cpu_only = arg(args, &["-dev", "--device"]).is_some_and(|d| d == "none");
    let gpu = lower.contains("gpu") && !cpu_only && ngl != "0";
    let (mib_model, mib_compute) = (if lower.contains("gpu") { 8000u64 } else { 1000 }, 200u64);
    let use_ctx = ctx.unwrap_or_else(|| arg(args, &["-fitc", "--fit-ctx"]).and_then(|c| c.parse().ok()).unwrap_or(4096));
    let mib_ctx = use_ctx / 64;
    let rows = |dev: bool| {
        let host = serde_json::json!({"kind": "host", "name": "Host", "self": if dev { 300 } else { mib_model + mib_ctx + mib_compute }, "model": if dev { 100 } else { mib_model }, "context": if dev { 100 } else { mib_ctx }, "compute": if dev { 100 } else { mib_compute }});
        if dev {
            let used = mib_model + mib_ctx + mib_compute;
            serde_json::json!({"type": "fit_memory_breakdown", "data": {"unit": "MiB", "rows": [{"kind": "device", "name": "Vulkan0 (Fake GPU)", "total": 8192, "free": 6000, "self": used, "model": mib_model, "context": mib_ctx, "compute": mib_compute}, host]}})
        } else {
            serde_json::json!({"type": "fit_memory_breakdown", "data": {"unit": "MiB", "rows": [host]}})
        }
    };
    println!("{}", rows(gpu));
    log("info", "common_params_fit_impl: projected to use 1 MiB of host memory vs. 65536 MiB of total host memory");
    if lower.contains("fitno") {
        log("warn", "common_fit_params: failed to fit params to free device memory: was unable to fit model into system memory by reducing context, abort");
        log("error", "llama_fit_params: failed to fit CLI arguments to free memory, exiting...");
        std::process::exit(1);
    }
    log("info", "common_fit_params: successfully fit params to free device memory");
    log("info", "llama_fit_params: printing fitted CLI arguments to stdout...");
    let fitted_ctx = ctx.unwrap_or(if lower.contains("fitsmall") { 70_000 } else { 200_000 });
    let fitted_ngl: i64 = if gpu && ngl == "auto" { 33 } else if gpu { ngl.parse().unwrap_or(-1) } else { -1 };
    let mut line = format!("-c {fitted_ctx} -ngl {fitted_ngl}");
    if lower.contains("moe") && ngl == "auto" && arg(args, &["-ncmoe"]).is_none() && !args.iter().any(|a| a == "-cmoe") {
        let ot: Vec<String> = (0..3).map(|i| format!("blk\\.{i}\\.ffn_(up|down|gate)_(ch|)exps=CPU")).collect();
        line.push_str(&format!(" -ot {}", ot.join(",")));
    }
    println!("{line}");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let me = std::env::current_exe().ok().and_then(|e| e.file_stem().map(|n| n.to_string_lossy().to_ascii_lowercase())).unwrap_or_default();
    if me.starts_with("llama-fit-params") {
        return fit_params(&args);
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return;
    }
    if args.iter().any(|a| a == "--version") {
        println!("version: 1.1.0-dev (build 12835, commit fake)");
        println!("built with fake for tests");
        return;
    }
    if args.iter().any(|a| a == "--list-devices") {
        println!("Available devices:");
        let vk = std::env::current_exe().ok().and_then(|e| e.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string())).is_some_and(|n| n == "vulkan");
        if vk {
            println!("  Vulkan0: Fake GPU (8192 MiB, 6000 MiB free)");
        } else {
            println!("  (none)");
        }
        return;
    }
    println!("fake-llama-server args: {}", args.join(" "));
    println!("fake-llama-server cwd: {}", std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default());
    for (k, _) in std::env::vars() {
        let u = k.to_ascii_uppercase();
        if u.starts_with("LLAMA_ARG_") || u == "HF_TOKEN" || u.starts_with("HUGGINGFACE_") {
            println!("fake-llama-server env-leak: {k}");
        }
    }
    let key = std::env::var("LLAMA_API_KEY").ok().filter(|k| !k.is_empty());
    println!("fake-llama-server api-key: {}", if key.is_some() { "set" } else { "none" });
    let model = arg(&args, &["-m", "--model"]).unwrap_or_default();
    let port: u16 = arg(&args, &["--port"]).and_then(|p| p.parse().ok()).unwrap_or(9931);
    let host = arg(&args, &["--host"]).unwrap_or_else(|| "127.0.0.1".into());
    let ctx: u64 = arg(&args, &["-c", "--ctx-size"]).and_then(|c| c.parse().ok()).unwrap_or(4096);
    let vision = arg(&args, &["--mmproj", "-mm"]).is_some();
    let alias = arg(&args, &["-a", "--alias"]).unwrap_or_else(|| model.clone());
    let slots: u64 = arg(&args, &["-np", "--parallel"]).and_then(|c| c.parse().ok()).filter(|n: &u64| *n > 0).unwrap_or(1);
    // Nur der Dateiname zählt (Testordner heißen z. B. „…-crash2-…“).
    let lower = std::path::Path::new(&model).file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    eprintln!("llama_model_loader: loaded meta data from {model}");
    if lower.contains("crash") {
        eprintln!("error: fake crash while loading the model");
        std::process::exit(3);
    }
    let listener = match TcpListener::bind((host.as_str(), port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("couldn't bind HTTP server socket, hostname: {host}, port: {port}: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("main: server is listening on http://{host}:{port}");
    let load = if lower.contains("slow") { Duration::from_millis(1500) } else { Duration::from_millis(300) };
    let started = Instant::now();
    let fim = !lower.contains("nofim");
    if lower.contains("die-later") {
        std::thread::spawn(move || {
            std::thread::sleep(load + Duration::from_secs(1));
            eprintln!("GGML_ASSERT failed: fake crash after loading");
            std::process::exit(5);
        });
    }
    for s in listener.incoming().flatten() {
        let key = key.clone();
        let alias = alias.clone();
        std::thread::spawn(move || handle(s, started.elapsed() >= load, key.as_deref(), (ctx, slots), vision, &alias, fim));
    }
}

fn respond(s: &mut TcpStream, code: u16, ctype: &str, body: &str) {
    let reason = match code {
        200 => "OK",
        401 => "Unauthorized",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let _ = write!(s, "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    let _ = s.flush();
}

/// Ordner des Programms (Protokoll der Anfragen, Skript).
fn exe_dir() -> Option<std::path::PathBuf> {
    std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf()))
}

/// Antwort nach `fake-llama-script.json`: `{"rules": [{…}]}`, die erste passende Regel gilt. Bedingungen (alle
/// optional): `last_role` (Rolle der letzten Nachricht), `last_contains` (Text darin), `system_contains` /
/// `system_lacks` (Text im Systemprompt), `has_tool` (Werkzeug in der Anfrage). Antwort: `content` und/oder
/// `tool_calls` (`[{"name": …, "arguments": {…}}]`). `None` = keine Regel passt (dann Echo).
fn scripted(v: &serde_json::Value) -> Option<(String, Vec<serde_json::Value>)> {
    let script: serde_json::Value = serde_json::from_slice(&std::fs::read(exe_dir()?.join("fake-llama-script.json")).ok()?).ok()?;
    let msgs = v["messages"].as_array()?;
    let text = |m: &serde_json::Value| m["content"].as_str().map(str::to_string).unwrap_or_else(|| m["content"].to_string());
    let last = msgs.last()?;
    let system = msgs.iter().filter(|m| m["role"] == "system").map(text).collect::<Vec<_>>().join("\n");
    let tools: Vec<&str> = v["tools"].as_array().map(|t| t.iter().filter_map(|t| t["function"]["name"].as_str()).collect()).unwrap_or_default();
    for r in script["rules"].as_array()? {
        let s = |k: &str| r[k].as_str();
        let ok = s("last_role").is_none_or(|x| last["role"] == x)
            && s("last_contains").is_none_or(|x| text(last).contains(x))
            && s("system_contains").is_none_or(|x| system.contains(x))
            && s("system_lacks").is_none_or(|x| !system.contains(x))
            && s("has_tool").is_none_or(|x| tools.contains(&x));
        if ok {
            let calls = r["tool_calls"].as_array().cloned().unwrap_or_default();
            return Some((r["content"].as_str().unwrap_or("").to_string(), calls));
        }
    }
    None
}

/// `timings` wie llama-server (Feldnamen aus `server-task.cpp`, b12835).
fn timings(prompt_n: u64, predicted_n: u64) -> serde_json::Value {
    serde_json::json!({"cache_n": 4, "prompt_n": prompt_n, "prompt_ms": 30.0, "prompt_per_token_ms": 2.5, "prompt_per_second": 400.0, "predicted_n": predicted_n, "predicted_ms": 100.0, "predicted_per_token_ms": 20.0, "predicted_per_second": 50.0})
}

fn handle(mut s: TcpStream, ready: bool, key: Option<&str>, (ctx, slots): (u64, u64), vision: bool, alias: &str, fim: bool) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut line = String::new();
    if r.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
    let mut len = 0usize;
    let mut auth = String::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
            break;
        }
        let lower = h.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
        if lower.starts_with("authorization:") {
            auth = h["authorization:".len()..].trim().to_string();
        }
    }
    let mut body = vec![0u8; len.min(16 << 20)];
    let _ = r.read_exact(&mut body);
    let body = String::from_utf8_lossy(&body).to_string();
    let path = path.split('?').next().unwrap_or("").to_string();
    if path == "/health" || path == "/v1/health" {
        if ready {
            respond(&mut s, 200, "application/json", r#"{"status":"ok"}"#);
        } else {
            respond(&mut s, 503, "application/json", r#"{"error":{"code":503,"message":"Loading model","type":"unavailable_error"}}"#);
        }
        return;
    }
    if let Some(k) = key {
        if auth != format!("Bearer {k}") {
            respond(&mut s, 401, "application/json", r#"{"error":{"code":401,"message":"Invalid API Key","type":"authentication_error"}}"#);
            return;
        }
    }
    if !ready {
        respond(&mut s, 503, "application/json", r#"{"error":{"code":503,"message":"Loading model","type":"unavailable_error"}}"#);
        return;
    }
    match (method.as_str(), path.as_str()) {
        ("GET", "/props") => {
            let slot_ctx = ctx / slots.max(1);
            let b = format!(r#"{{"default_generation_settings":{{"n_ctx":{slot_ctx},"params":{{"temperature":0.8,"top_k":40,"top_p":0.95,"min_p":0.05,"repeat_penalty":1.0}}}},"total_slots":{slots},"model_path":"fake.gguf","chat_template":"{{{{ messages }}}}","modalities":{{"vision":{vision}}},"build_info":"b12835-fake","is_sleeping":false}}"#);
            respond(&mut s, 200, "application/json", &b);
        }
        ("GET", "/v1/models") | ("GET", "/models") => {
            let b = format!(r#"{{"object":"list","data":[{{"id":"{}","object":"model","owned_by":"llamacpp","meta":{{"n_ctx_train":131072,"n_params":8030261312,"size":4912898304}}}}]}}"#, alias.replace('\\', "\\\\").replace('"', "'"));
            respond(&mut s, 200, "application/json", &b);
        }
        ("POST", "/tokenize") => {
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let n = v["content"].as_str().unwrap_or("").split_whitespace().count();
            let toks: Vec<usize> = (0..n).collect();
            respond(&mut s, 200, "application/json", &serde_json::json!({"tokens": toks}).to_string());
        }
        ("POST", "/v1/chat/completions") => {
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            // Protokoll der Anfrage (Platz, Werkzeuge, letzte Rolle, Hauptagent) für Tests.
            if let Some(dir) = exe_dir() {
                if let Ok(mut o) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("fake-llama-requests.log")) {
                    let n_tools = v["tools"].as_array().map_or(0, |t| t.len());
                    let run_subagent = v["tools"].as_array().is_some_and(|t| t.iter().any(|t| t["function"]["name"] == "run_subagent"));
                    let last_role = v["messages"].as_array().and_then(|m| m.last()).map(|m| m["role"].to_string()).unwrap_or_default();
                    let _ = writeln!(o, "{}", serde_json::json!({"id_slot": v["id_slot"], "tools": n_tools, "last_role": last_role, "run_subagent": run_subagent}));
                }
            }
            if let Some((text, calls)) = scripted(&v) {
                let finish = if calls.is_empty() { "stop" } else { "tool_calls" };
                let tc: Vec<serde_json::Value> = calls
                    .iter()
                    .enumerate()
                    .map(|(i, c)| serde_json::json!({"index": i, "id": format!("call_{}_{i}", std::process::id()), "type": "function", "function": {"name": c["name"], "arguments": c["arguments"].to_string()}}))
                    .collect();
                let usage = serde_json::json!({"prompt_tokens": 120, "completion_tokens": 20});
                if v["stream"].as_bool().unwrap_or(false) {
                    let mut out = String::new();
                    if !text.is_empty() {
                        out.push_str(&format!("data: {}\n\n", serde_json::json!({"choices": [{"index": 0, "delta": {"content": text}}]})));
                    }
                    if !tc.is_empty() {
                        out.push_str(&format!("data: {}\n\n", serde_json::json!({"choices": [{"index": 0, "delta": {"tool_calls": tc}}]})));
                    }
                    out.push_str(&format!("data: {}\n\n", serde_json::json!({"choices": [{"index": 0, "delta": {}, "finish_reason": finish}]})));
                    out.push_str(&format!("data: {}\n\n", serde_json::json!({"choices": [], "usage": usage, "timings": timings(120, 20)})));
                    out.push_str("data: [DONE]\n\n");
                    respond(&mut s, 200, "text/event-stream", &out);
                } else {
                    let msg = serde_json::json!({"role": "assistant", "content": text, "tool_calls": tc});
                    let b = serde_json::json!({"choices": [{"index": 0, "message": msg, "finish_reason": finish}], "usage": usage, "timings": timings(120, 20)});
                    respond(&mut s, 200, "application/json", &b.to_string());
                }
                return;
            }
            let last = v["messages"].as_array().and_then(|m| m.iter().rev().find(|m| m["role"] == "user")).and_then(|m| m["content"].as_str().map(str::to_string).or_else(|| m["content"].as_array().map(|a| a.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join(" ")))).unwrap_or_default();
            let text = format!("fake-llama: {}", last.chars().take(200).collect::<String>());
            if v["stream"].as_bool().unwrap_or(false) {
                let mut out = String::new();
                for w in text.split_inclusive(' ') {
                    out.push_str(&format!("data: {}\n\n", serde_json::json!({"choices": [{"index": 0, "delta": {"content": w}}]})));
                }
                out.push_str(&format!("data: {}\n\n", serde_json::json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 12, "completion_tokens": 5}, "timings": timings(12, 5)})));
                out.push_str("data: [DONE]\n\n");
                respond(&mut s, 200, "text/event-stream", &out);
            } else {
                let b = serde_json::json!({"choices": [{"index": 0, "message": {"role": "assistant", "content": text}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 12, "completion_tokens": 5}, "timings": timings(12, 5)});
                respond(&mut s, 200, "application/json", &b.to_string());
            }
        }
        ("POST", "/infill") => {
            if !fim {
                // Wortlaut von llama-server (tools/server), wenn dem Vokabular die FIM-Tokens fehlen.
                respond(&mut s, 501, "application/json", r#"{"error":{"code":501,"message":"Infill is not supported by this model: prefix token is missing. suffix token is missing. middle token is missing. ","type":"not_supported_error"}}"#);
                return;
            }
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let ok = v["input_prefix"].is_string() && v["input_suffix"].is_string();
            let text = if ok { "a + b" } else { "" };
            respond(&mut s, 200, "application/json", &serde_json::json!({"content": text, "tokens_predicted": 3, "stop": true}).to_string());
        }
        _ => respond(&mut s, 404, "application/json", r#"{"error":{"code":404,"message":"File Not Found","type":"not_found_error"}}"#),
    }
}
