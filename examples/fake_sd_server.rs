//! Ersatz für `sd-server` und `sd-cli` von stable-diffusion.cpp (#483) in Tests: antwortet auf `--help` (mit den
//! Optionen, die Paneldeck verlangt) und `--version`, startet sonst einen kleinen HTTP-Server mit der nativen
//! asynchronen Schnittstelle (`/sdcpp/v1/capabilities`, `POST /sdcpp/v1/img_gen`, `GET /sdcpp/v1/jobs/{id}`,
//! `POST /sdcpp/v1/jobs/{id}/cancel`). Alles braucht den Schlüssel aus `--api-key-file`. Jede Anfrage an `img_gen` wird
//! als Zeile in `fake-sd-requests.jsonl` im Arbeitsordner protokolliert. Bilder sind einfarbige PNGs in der verlangten
//! Größe; 20 ms je Schritt.
//!
//! Verhalten nach dem Namen der Modelldatei: `crash` = beim Laden mit Exit-Code 3 beenden, `slow` = 1,5 s laden,
//! `fail` = jeder Auftrag schlägt fehl, `hang` = Aufträge bleiben bei Schritt 1 stehen (bis zum Abbruch).
//!
//! Mit `-M upscale` bzw. `-M convert` verhält er sich wie `sd-cli`: schreibt `-o` (Bild doppelter Größe bzw. eine kleine
//! Datei) und gibt Fortschrittszeilen aus. Kein Teil der veröffentlichten Programme; `cargo test` baut ihn als Beispiel.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HELP: &str = "usage: sd-server [options]

Svr Options:
  -l, --listen-ip <string>      server listen ip (default: 127.0.0.1)
  --listen-port <int>           server listen port (default: 1234)
  --api-key-file <file>         one key per line
  --no-media-view               disable media file viewing
  --dgl-dir <path>              Web UI script directory (default: dgl)
  --output-dir <path>           directory for DGL writes and output previews
  --model-dir <path>            model root; repeat to search multiple directories (default: models)
  --max-pending-jobs <int>      maximum number of pending async jobs (default: 64)
  --completed-ttl-seconds <int> retention time for completed async jobs in seconds (default: 600)

Context Options:
  -m, --model <string>          path to full model
  --diffusion-model <string>    path to the standalone diffusion model
  --clip_l <string>             path to the clip-l text encoder
  --clip_g <string>             path to the clip-g text encoder
  --t5xxl <string>              path to the t5xxl text encoder
  --control-net <string>        path to control net model
  --vae <string>                path to standalone vae model
  --embd-dir <string>           textual inversion embeddings directory
  --hires-upscalers-dir <string>
  --backend <string>            runtime backend assignment, e.g. cpu
";

fn arg(args: &[String], names: &[&str]) -> Option<String> {
    args.iter().position(|a| names.contains(&a.as_str())).and_then(|i| args.get(i + 1)).cloned()
}

fn args_all(args: &[String], name: &str) -> Vec<String> {
    args.iter().enumerate().filter(|(_, a)| *a == name).filter_map(|(i, _)| args.get(i + 1).cloned()).collect()
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

fn png(w: u32, h: u32, shade: u8) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(w.clamp(1, 2048), h.clamp(1, 2048), image::Rgb([shade, 128, 255 - shade]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).expect("png");
    out.into_inner()
}

#[derive(Clone, Default)]
struct Job {
    status: String,
    completed: u32,
    total: u32,
    pass: u32,
    cancel: bool,
    images: Vec<String>,
    error: Option<(String, String)>,
}

type Jobs = Arc<Mutex<HashMap<String, Job>>>;

struct Server {
    key: String,
    jobs: Jobs,
    next: Mutex<u64>,
    loras: Vec<(String, String)>,
    model: String,
    /// Mit `--control-net` gestartet (#484): nur dann nimmt der Server `control_image` an.
    control: bool,
}

fn respond(s: &mut TcpStream, code: u16, body: &str) {
    let reason = match code {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "Error",
    };
    let _ = write!(s, "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

fn handle(mut s: TcpStream, srv: Arc<Server>) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut r = BufReader::new(s.try_clone().expect("clone"));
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
        if r.read_line(&mut h).is_err() || h.trim().is_empty() {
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
    let mut body = vec![0u8; len];
    if len > 0 && r.read_exact(&mut body).is_err() {
        return;
    }
    if auth != format!("Bearer {}", srv.key) {
        return respond(&mut s, 401, r#"{"error":"unauthorized"}"#);
    }
    if method == "GET" && path == "/sdcpp/v1/capabilities" {
        let loras: Vec<serde_json::Value> = srv.loras.iter().map(|(p, d)| serde_json::json!({"name": std::path::Path::new(d).file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default(), "path": p, "display_path": d})).collect();
        let v = serde_json::json!({"model": srv.model, "samplers": ["euler_a", "euler", "dpm++2m"], "schedulers": ["discrete", "karras"], "loras": loras, "output_formats": ["png"]});
        return respond(&mut s, 200, &v.to_string());
    }
    if method == "POST" && path == "/sdcpp/v1/img_gen" {
        let Ok(req) = serde_json::from_slice::<serde_json::Value>(&body) else { return respond(&mut s, 400, r#"{"error":"invalid json","code":"invalid_request"}"#) };
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("fake-sd-requests.jsonl") {
            let _ = writeln!(f, "{req}");
        }
        if req.get("control_image").is_some_and(|c| !c.is_null()) && !srv.control {
            return respond(&mut s, 400, r#"{"error":"control_image needs --control-net","code":"invalid_request"}"#);
        }
        for l in req["lora"].as_array().cloned().unwrap_or_default() {
            let p = l["path"].as_str().unwrap_or("");
            if !srv.loras.iter().any(|(x, _)| x == p) {
                return respond(&mut s, 400, &serde_json::json!({"error": format!("unknown lora {p}"), "code": "invalid_lora"}).to_string());
            }
        }
        let id = {
            let mut n = srv.next.lock().unwrap();
            *n += 1;
            format!("job_{n}")
        };
        let steps = req["sample_params"]["sample_steps"].as_u64().unwrap_or(20) as u32;
        let batch = req["batch_count"].as_u64().unwrap_or(1).max(1) as u32;
        let (w, h) = (req["width"].as_u64().unwrap_or(512) as u32, req["height"].as_u64().unwrap_or(512) as u32);
        srv.jobs.lock().unwrap().insert(id.clone(), Job { status: "queued".into(), total: steps, ..Default::default() });
        let jobs = srv.jobs.clone();
        let (fail, hang) = (srv.model.contains("fail"), srv.model.contains("hang"));
        let jid = id.clone();
        std::thread::spawn(move || {
            for pass in 1..=batch {
                for step in 1..=steps {
                    loop {
                        {
                            let mut g = jobs.lock().unwrap();
                            let j = g.get_mut(&jid).unwrap();
                            if j.cancel {
                                j.status = "cancelled".into();
                                return;
                            }
                            j.status = "generating".into();
                            j.pass = pass;
                            j.completed = step;
                        }
                        if !(hang && step == 1) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                if fail {
                    let mut g = jobs.lock().unwrap();
                    let j = g.get_mut(&jid).unwrap();
                    j.status = "failed".into();
                    j.error = Some(("generation_failed".into(), "fake failure".into()));
                    return;
                }
                let img = b64(&png(w, h, (pass * 40) as u8));
                jobs.lock().unwrap().get_mut(&jid).unwrap().images.push(img);
            }
            jobs.lock().unwrap().get_mut(&jid).unwrap().status = "completed".into();
        });
        let v = serde_json::json!({"id": id, "kind": "img_gen", "status": "queued", "created": 1, "poll_url": format!("/sdcpp/v1/jobs/{id}")});
        return respond(&mut s, 202, &v.to_string());
    }
    if let Some(rest) = path.strip_prefix("/sdcpp/v1/jobs/") {
        let (id, cancel) = match rest.strip_suffix("/cancel") {
            Some(id) => (id.to_string(), true),
            None => (rest.to_string(), false),
        };
        let mut g = srv.jobs.lock().unwrap();
        let Some(j) = g.get_mut(&id) else { return respond(&mut s, 404, r#"{"error":"job not found","code":"not_found"}"#) };
        if cancel && method == "POST" {
            j.cancel = true;
            return respond(&mut s, 200, &serde_json::json!({"id": id, "status": "cancelling"}).to_string());
        }
        let images: Vec<serde_json::Value> = j.images.iter().enumerate().map(|(i, b)| serde_json::json!({"index": i, "b64_json": b})).collect();
        let done = j.status == "completed";
        let v = serde_json::json!({
            "id": id,
            "status": j.status,
            "progress": {"stage": if done { "encoding" } else { "sampling" }, "detail": "", "pass": j.pass, "completed": j.completed, "total": j.total, "unit": "steps", "stage_elapsed_ms": j.completed * 20, "elapsed_ms": j.completed * 20},
            "preview": if j.completed > 0 && !done { serde_json::json!({"pass": j.pass, "step": j.completed, "total_steps": j.total, "b64_json": b64(&png(8, 8, 10))}) } else { serde_json::Value::Null },
            "result": if done { serde_json::json!({"output_format": "png", "images": images}) } else { serde_json::Value::Null },
            "error": j.error.as_ref().map(|(c, m)| serde_json::json!({"code": c, "message": m})),
        });
        return respond(&mut s, 200, &v.to_string());
    }
    respond(&mut s, 404, r#"{"error":"not found"}"#)
}

/// Wie `sd-cli -M upscale|convert`.
fn cli(args: &[String], mode: &str) {
    let out = arg(args, &["-o", "--output"]).unwrap_or_default();
    for i in 1..=4 {
        println!("  |{}>   | {i}/4 - 0.01s/it", "=".repeat(i * 5));
        std::thread::sleep(Duration::from_millis(30));
    }
    let model = arg(args, &["-m", "--model", "--upscale-model"]).unwrap_or_default();
    if model.contains("fail") {
        eprintln!("[ERROR] fake failure");
        std::process::exit(2);
    }
    if mode == "upscale" {
        let input = arg(args, &["--init-img", "-i"]).unwrap_or_default();
        let (w, h) = image::image_dimensions(&input).unwrap_or((8, 8));
        let reps: u32 = arg(args, &["--upscale-repeats"]).and_then(|r| r.parse().ok()).unwrap_or(1);
        std::fs::write(&out, png(w * 2 * reps, h * 2 * reps, 99)).expect("write");
    } else {
        std::fs::write(&out, b"GGUF fake").expect("write");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return;
    }
    if args.iter().any(|a| a == "--version") {
        println!("stable-diffusion.cpp version master-fake");
        return;
    }
    if let Some(m) = arg(&args, &["-M", "--mode"]) {
        return cli(&args, &m);
    }
    let model = arg(&args, &["-m", "--model", "--diffusion-model"]).unwrap_or_default();
    // Startargumente für die Tests (#484: Text-Encoder, ControlNet)
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("fake-sd-args.txt") {
        let _ = writeln!(f, "{}", args.join(" "));
    }
    let name = std::path::Path::new(&model).file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    println!("[INFO ] loading model from '{model}'");
    if name.contains("crash") {
        eprintln!("[ERROR] fake crash while loading");
        std::process::exit(3);
    }
    if name.contains("slow") {
        std::thread::sleep(Duration::from_millis(1500));
    }
    let key = arg(&args, &["--api-key-file"]).and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| t.lines().next().map(|l| l.trim().to_string())).unwrap_or_default();
    let port: u16 = arg(&args, &["--listen-port"]).and_then(|p| p.parse().ok()).unwrap_or(1234);
    let ip = arg(&args, &["--listen-ip", "-l"]).unwrap_or_else(|| "127.0.0.1".into());
    // LoRAs: `loras` im ersten Modellordner ohne Vorsilbe, in weiteren mit `@<n>/`
    let mut loras = Vec::new();
    for (i, root) in args_all(&args, "--model-dir").iter().enumerate() {
        let dir = std::path::Path::new(root).join("loras");
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                let path = if i == 0 { n.clone() } else { format!("@{i}/{n}") };
                loras.push((path, n));
            }
        }
    }
    let srv = Arc::new(Server { key, jobs: Arc::default(), next: Mutex::new(0), loras, model: name, control: arg(&args, &["--control-net"]).is_some() });
    let l = TcpListener::bind((ip.as_str(), port)).expect("bind");
    println!("[INFO ] listening on {ip}:{port}");
    for s in l.incoming().flatten() {
        let srv = srv.clone();
        std::thread::spawn(move || handle(s, srv));
    }
}
