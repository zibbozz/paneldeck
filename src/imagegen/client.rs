//! HTTP an den eigenen sd-server (#483) auf 127.0.0.1 (ohne Proxy, mit dem Schlüssel des Laufs als `Authorization:
//! Bearer`). Native asynchrone Schnittstelle von sd-server: `POST /sdcpp/v1/img_gen` liefert eine Auftrags-Kennung,
//! `GET /sdcpp/v1/jobs/{id}` Fortschritt, Vorschau und am Ende die Bilder (Base64-PNG), `POST /sdcpp/v1/jobs/{id}/cancel`
//! bricht ab. `GET /sdcpp/v1/capabilities` meldet Sampler, Scheduler und LoRAs (mit ihren Kennungen).

use serde_json::Value;
use std::io::{Read, Write};
use std::time::Duration;

/// Größte Antwort (Bilder als Base64 können groß werden).
pub const MAX_BODY: u64 = 512 << 20;

/// HTTP-Anfrage an `127.0.0.1:<port>`; liefert Status und Rumpf.
pub fn request(port: u16, method: &str, path: &str, key: Option<&str>, body: Option<&[u8]>, timeout: Duration) -> Result<(u16, Vec<u8>), String> {
    let addr = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port));
    let mut s = std::net::TcpStream::connect_timeout(&addr, timeout.min(Duration::from_secs(2))).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    let auth = key.map(|k| format!("Authorization: Bearer {k}\r\n")).unwrap_or_default();
    let (ct, len) = match body {
        Some(b) => ("Content-Type: application/json\r\n", format!("Content-Length: {}\r\n", b.len())),
        None if method == "POST" => ("", "Content-Length: 0\r\n".to_string()),
        None => ("", String::new()),
    };
    let head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\n{auth}{ct}{len}Connection: close\r\n\r\n");
    s.write_all(head.as_bytes()).map_err(|e| e.to_string())?;
    if let Some(b) = body {
        s.write_all(b).map_err(|e| e.to_string())?;
    }
    let mut buf = Vec::new();
    s.take(MAX_BODY).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    parse_response(&buf)
}

/// Antwort lesen: Status und Rumpf (auch `chunked`).
pub fn parse_response(buf: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let at = buf.windows(4).position(|w| w == b"\r\n\r\n").ok_or("bad response")?;
    let head = String::from_utf8_lossy(&buf[..at]);
    let body = &buf[at + 4..];
    let code: u16 = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("bad status")?;
    let chunked = head.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    Ok((code, if chunked { dechunk(body) } else { body.to_vec() }))
}

fn dechunk(mut s: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(i) = s.windows(2).position(|w| w == b"\r\n") {
        let (len, rest) = (&s[..i], &s[i + 2..]);
        let Ok(n) = usize::from_str_radix(String::from_utf8_lossy(len).trim().split(';').next().unwrap_or(""), 16) else { break };
        if n == 0 || rest.len() < n {
            break;
        }
        out.extend_from_slice(&rest[..n]);
        s = rest[n..].strip_prefix(b"\r\n").unwrap_or(&rest[n..]);
    }
    out
}

/// Base64 (Standard-Alphabet; Auffüllung optional, Leerraum wird übersprungen; `data:`-Adressen werden abgeschnitten).
pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.split_once(";base64,").map(|(_, b)| b).unwrap_or(s);
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Fehler einer Anfrage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    /// HTTP-Status (0 = keine Verbindung).
    pub status: u16,
    /// Fehlercode von sd-server (`invalid_model_config`, `model_not_loaded`, `generation_failed` …), leer wenn keiner.
    pub code: String,
    pub message: String,
}

impl ApiError {
    fn net(e: String) -> ApiError {
        ApiError { status: 0, code: String::new(), message: e }
    }

    fn from_body(status: u16, body: &[u8]) -> ApiError {
        let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let e = if v["error"].is_object() { &v["error"] } else { &v };
        let message = e["message"].as_str().or(v["error"].as_str()).map(str::to_string).unwrap_or_else(|| String::from_utf8_lossy(&body[..body.len().min(300)]).into_owned());
        ApiError { status, code: e["code"].as_str().unwrap_or("").to_string(), message }
    }

    pub fn text(&self, lang: crate::state::Lang) -> String {
        match self.status {
            0 => format!("{}: {}", lang.t("sd-server nicht erreichbar", "sd-server not reachable"), self.message),
            401 => lang.t("sd-server hat den Schlüssel abgelehnt.", "sd-server rejected the key.").into(),
            429 => lang.t("Die Warteschlange von sd-server ist voll.", "The queue of sd-server is full.").into(),
            s => format!("sd-server: {} (HTTP {s}{})", self.message, if self.code.is_empty() { String::new() } else { format!(", {}", self.code) }),
        }
    }
}

fn json_call(port: u16, method: &str, path: &str, key: Option<&str>, body: Option<&Value>, timeout: Duration) -> Result<(u16, Value), ApiError> {
    let b = body.map(|v| serde_json::to_vec(v).unwrap_or_default());
    let (code, raw) = request(port, method, path, key, b.as_deref(), timeout).map_err(ApiError::net)?;
    if !(200..300).contains(&code) {
        return Err(ApiError::from_body(code, &raw));
    }
    Ok((code, serde_json::from_slice(&raw).unwrap_or(Value::Null)))
}

/// Fähigkeiten des Servers (Sampler, Scheduler, LoRAs, Grenzen).
pub fn capabilities(port: u16, key: Option<&str>) -> Result<Value, ApiError> {
    json_call(port, "GET", "/sdcpp/v1/capabilities", key, None, Duration::from_secs(10)).map(|(_, v)| v)
}

/// Auftrag abschicken; liefert die Kennung von sd-server.
pub fn submit(port: u16, key: Option<&str>, req: &Value) -> Result<String, ApiError> {
    let (_, v) = json_call(port, "POST", "/sdcpp/v1/img_gen", key, Some(req), Duration::from_secs(60))?;
    v["id"].as_str().filter(|s| !s.is_empty() && s.len() < 200 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')).map(str::to_string).ok_or_else(|| ApiError { status: 202, code: String::new(), message: "no job id".into() })
}

/// Zustand eines Auftrags bei sd-server.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JobStatus {
    /// `queued`, `generating`, `completed`, `failed`, `cancelled` (Unbekanntes bleibt erhalten).
    pub status: String,
    pub stage: String,
    pub completed: Option<u32>,
    pub total: Option<u32>,
    /// Durchgang (Bild im Batch) ab 1.
    pub pass: u32,
    pub elapsed_ms: u64,
    pub stage_elapsed_ms: u64,
    pub preview: Option<Vec<u8>>,
    pub preview_step: u32,
    /// Fertige Bilder (PNG) in Reihenfolge.
    pub images: Vec<Vec<u8>>,
    pub error: Option<ApiError>,
}

impl JobStatus {
    pub fn terminal(&self) -> bool {
        matches!(self.status.as_str(), "completed" | "failed" | "cancelled")
    }
}

/// Antwort von `GET /sdcpp/v1/jobs/{id}` lesen.
pub fn parse_job(v: &Value) -> JobStatus {
    let u32_of = |x: &Value| x.as_u64().map(|n| n.min(u64::from(u32::MAX)) as u32);
    let p = &v["progress"];
    let mut images: Vec<(u64, Vec<u8>)> = v["result"]["images"].as_array().map(|a| a.iter().enumerate().filter_map(|(i, x)| x["b64_json"].as_str().and_then(b64_decode).map(|b| (x["index"].as_u64().unwrap_or(i as u64), b))).collect()).unwrap_or_default();
    images.sort_by_key(|(i, _)| *i);
    let error = v["error"].as_object().map(|e| ApiError { status: 200, code: e.get("code").and_then(Value::as_str).unwrap_or("").into(), message: e.get("message").and_then(Value::as_str).unwrap_or("").into() });
    JobStatus {
        status: v["status"].as_str().unwrap_or("").to_string(),
        stage: p["stage"].as_str().unwrap_or("").to_string(),
        completed: u32_of(&p["completed"]),
        total: u32_of(&p["total"]),
        pass: u32_of(&p["pass"]).unwrap_or(0),
        elapsed_ms: p["elapsed_ms"].as_u64().unwrap_or(0),
        stage_elapsed_ms: p["stage_elapsed_ms"].as_u64().unwrap_or(0),
        preview: v["preview"]["b64_json"].as_str().and_then(b64_decode),
        preview_step: u32_of(&v["preview"]["step"]).unwrap_or(0),
        images: images.into_iter().map(|(_, b)| b).collect(),
        error,
    }
}

fn job_path(id: &str) -> String {
    format!("/sdcpp/v1/jobs/{id}")
}

pub fn job(port: u16, key: Option<&str>, id: &str) -> Result<JobStatus, ApiError> {
    json_call(port, "GET", &job_path(id), key, None, Duration::from_secs(60)).map(|(_, v)| parse_job(&v))
}

pub fn cancel(port: u16, key: Option<&str>, id: &str) -> Result<(), ApiError> {
    json_call(port, "POST", &format!("{}/cancel", job_path(id)), key, None, Duration::from_secs(10)).map(|_| ())
}

/// Eine LoRA, wie sd-server sie kennt (`capabilities.loras`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerLora {
    pub name: String,
    /// Kennung für Anfragen.
    pub path: String,
    pub display: String,
}

pub fn loras(caps: &Value) -> Vec<ServerLora> {
    caps["loras"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| Some(ServerLora { name: x["name"].as_str()?.into(), path: x["path"].as_str()?.into(), display: x["display_path"].as_str().unwrap_or("").into() })).collect())
        .unwrap_or_default()
}

/// Kennung von sd-server für eine LoRA-Datei (`rel` relativ zum LoRA-Ordner, `root` = Stelle der Wurzel): bevorzugt der
/// Eintrag, dessen Kennung genau `rel` ist (erste Wurzel), sonst der, dessen Kennung bzw. Anzeigepfad auf `/rel` endet.
pub fn lora_id(rel: &str, root: usize, list: &[ServerLora]) -> Option<String> {
    let norm = |s: &str| s.replace('\\', "/").to_lowercase();
    let r = norm(rel);
    let ends = |s: &str| {
        let s = norm(s);
        s == r || s.ends_with(&format!("/{r}"))
    };
    if root == 0 {
        if let Some(l) = list.iter().find(|l| norm(&l.path) == r) {
            return Some(l.path.clone());
        }
    }
    let qualified = |l: &&ServerLora| l.path.starts_with('@') == (root > 0);
    list.iter().filter(qualified).find(|l| ends(&l.path) || ends(&l.display)).or_else(|| list.iter().find(|l| ends(&l.path) || ends(&l.display))).map(|l| l.path.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn base64_and_responses_are_decoded() {
        for data in [&b""[..], b"a", b"ab", b"abc", b"\x00\xff\x10binary\x89PNG"] {
            assert_eq!(b64_decode(&crate::mcp::base64(data)).as_deref(), Some(data));
        }
        assert_eq!(b64_decode("data:image/png;base64,YWJj").as_deref(), Some(&b"abc"[..]));
        assert_eq!(b64_decode("YW\nJj").as_deref(), Some(&b"abc"[..]));
        assert!(b64_decode("a*b").is_none());
        let r = parse_response(b"HTTP/1.1 202 Accepted\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"id\r\n3\r\n\":1\r\n1\r\n}\r\n0\r\n\r\n").unwrap();
        assert_eq!((r.0, r.1.as_slice()), (202, &b"{\"id\":1}"[..]));
        assert!(parse_response(b"garbage").is_err());
        let e = ApiError::from_body(400, br#"{"error":"bad model","code":"invalid_model_config"}"#);
        assert_eq!((e.code.as_str(), e.message.as_str()), ("invalid_model_config", "bad model"));
        let e = ApiError::from_body(500, br#"{"error":{"code":"x","message":"boom"}}"#);
        assert_eq!((e.code.as_str(), e.message.as_str()), ("x", "boom"));
        assert_ne!(e.text(crate::state::Lang::De), ApiError::net("refused".into()).text(crate::state::Lang::De));
    }

    #[test]
    fn job_status_is_parsed_like_the_documented_shape() {
        let png = crate::mcp::base64(b"\x89PNGfake");
        let v = json!({"id": "job_1", "status": "generating", "progress": {"stage": "sampling", "detail": "", "pass": 1, "completed": 7, "total": 20, "unit": "steps", "stage_elapsed_ms": 3200, "elapsed_ms": 4100}, "preview": {"pass": 1, "step": 6, "total_steps": 20, "b64_json": png}, "result": null, "error": null});
        let j = parse_job(&v);
        assert_eq!((j.status.as_str(), j.stage.as_str(), j.completed, j.total, j.pass, j.elapsed_ms, j.preview_step), ("generating", "sampling", Some(7), Some(20), 1, 4100, 6));
        assert_eq!(j.preview.as_deref(), Some(&b"\x89PNGfake"[..]));
        assert!(!j.terminal() && j.error.is_none());
        let done = json!({"status": "completed", "progress": {"stage": "encoding", "completed": null, "total": null}, "result": {"output_format": "png", "images": [{"index": 1, "b64_json": crate::mcp::base64(b"two")}, {"index": 0, "b64_json": crate::mcp::base64(b"one")}]}, "error": null});
        let j = parse_job(&done);
        assert!(j.terminal());
        assert_eq!(j.images, vec![b"one".to_vec(), b"two".to_vec()], "nach index sortiert");
        assert_eq!((j.completed, j.total), (None, None));
        let failed = parse_job(&json!({"status": "failed", "error": {"code": "generation_failed", "message": "empty results"}}));
        assert_eq!(failed.error.map(|e| e.code), Some("generation_failed".into()));
    }

    #[test]
    fn lora_ids_map_files_to_server_entries() {
        let caps = json!({"loras": [
            {"name": "ink", "path": "styles/ink.safetensors", "display_path": "styles/ink.safetensors"},
            {"name": "ink", "path": "@abc123/Lora/styles/ink.safetensors", "display_path": "D:/webui/models/Lora/styles/ink.safetensors"},
            {"name": "x", "path": "x.safetensors"},
            {"broken": true}
        ]});
        let l = loras(&caps);
        assert_eq!(l.len(), 3);
        assert_eq!(lora_id("styles/ink.safetensors", 0, &l).as_deref(), Some("styles/ink.safetensors"));
        assert_eq!(lora_id("styles\\ink.safetensors", 1, &l).as_deref(), Some("@abc123/Lora/styles/ink.safetensors"));
        assert_eq!(lora_id("X.safetensors", 0, &l).as_deref(), Some("x.safetensors"));
        assert_eq!(lora_id("missing.safetensors", 0, &l), None);
    }
}
