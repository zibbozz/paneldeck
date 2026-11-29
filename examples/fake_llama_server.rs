//! Ersatz für `llama-server` (#404) in Tests und im Smoke-Test: antwortet auf `--help` (Hilfe des gepinnten Builds
//! b12835), `--version` und `--list-devices` (ein Vulkan-Gerät, wenn die Datei in einem Ordner `vulkan` liegt) und
//! startet sonst einen kleinen HTTP-Server mit `/health`, `/props`, `/v1/models`, `/v1/chat/completions` (Datenstrom),
//! `/tokenize` und `/infill` (KI-Inline-Vervollständigung, #397). Verhalten nach dem Namen der Modelldatei: `crash` =
//! beim Laden mit Exit-Code 3 beenden, `slow` = 1,5 s laden, `die-later` = nach dem Laden in 1 s abstürzen, `nofim` =
//! `/infill` antwortet wie llama-server bei einem Modell ohne FIM-Tokens (501). Mit `LLAMA_API_KEY` in der Umgebung braucht alles außer
//! `/health` den Schlüssel. Kein Teil der veröffentlichten Programme; `cargo test` baut ihn als Beispiel.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

const HELP: &str = include_str!("../src/llm/llamacpp/testdata/help-b12835.txt");

fn arg(args: &[String], names: &[&str]) -> Option<String> {
    args.iter().position(|a| names.contains(&a.as_str())).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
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
        std::thread::spawn(move || handle(s, started.elapsed() >= load, key.as_deref(), ctx, vision, &alias, fim));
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

fn handle(mut s: TcpStream, ready: bool, key: Option<&str>, ctx: u64, vision: bool, alias: &str, fim: bool) {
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
            let b = format!(r#"{{"default_generation_settings":{{"n_ctx":{ctx},"params":{{"temperature":0.8,"top_k":40,"top_p":0.95,"min_p":0.05,"repeat_penalty":1.0}}}},"total_slots":1,"model_path":"fake.gguf","chat_template":"{{{{ messages }}}}","modalities":{{"vision":{vision}}},"build_info":"b12835-fake","is_sleeping":false}}"#);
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
            let last = v["messages"].as_array().and_then(|m| m.iter().rev().find(|m| m["role"] == "user")).and_then(|m| m["content"].as_str().map(str::to_string).or_else(|| m["content"].as_array().map(|a| a.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join(" ")))).unwrap_or_default();
            let text = format!("fake-llama: {}", last.chars().take(200).collect::<String>());
            if v["stream"].as_bool().unwrap_or(false) {
                let mut out = String::new();
                for w in text.split_inclusive(' ') {
                    out.push_str(&format!("data: {}\n\n", serde_json::json!({"choices": [{"index": 0, "delta": {"content": w}}]})));
                }
                out.push_str(&format!("data: {}\n\n", serde_json::json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 12, "completion_tokens": 5}})));
                out.push_str("data: [DONE]\n\n");
                respond(&mut s, 200, "text/event-stream", &out);
            } else {
                let b = serde_json::json!({"choices": [{"index": 0, "message": {"role": "assistant", "content": text}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 12, "completion_tokens": 5}});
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
