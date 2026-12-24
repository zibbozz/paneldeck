//! Kleiner HTTP-Server für „HTML im Browser“ (#369, Standard aus): nur `127.0.0.1`, Zufallsport, nur Dateien des
//! Projektordners, kein Verzeichnislisting, kein Neuladen. Endet mit Paneldeck oder nach 30 Minuten ohne Abruf.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const IDLE: Duration = Duration::from_secs(30 * 60);
const MAX_CLIENTS: usize = 32;

pub struct Server {
    pub root: PathBuf,
    pub port: u16,
    stop: Arc<AtomicBool>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Server {
    pub fn start(root: &Path, idle: Duration) -> std::io::Result<Server> {
        let canon = std::fs::canonicalize(root)?;
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = l.local_addr()?.port();
        l.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        std::thread::Builder::new().name("run-html".into()).spawn(move || {
            let t0 = Instant::now();
            let last = Arc::new(AtomicU64::new(0));
            let clients = Arc::new(AtomicUsize::new(0));
            while !s2.load(Ordering::Relaxed) {
                match l.accept() {
                    Ok((c, _)) => {
                        last.store(t0.elapsed().as_millis() as u64, Ordering::Relaxed);
                        if clients.fetch_add(1, Ordering::Relaxed) >= MAX_CLIENTS {
                            clients.fetch_sub(1, Ordering::Relaxed);
                            continue;
                        }
                        let (root, n) = (canon.clone(), clients.clone());
                        std::thread::spawn(move || {
                            let _ = serve(c, &root, port);
                            n.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Err(_) => {
                        if t0.elapsed().as_millis() as u64 - last.load(Ordering::Relaxed) > idle.as_millis() as u64 {
                            s2.store(true, Ordering::Relaxed);
                        }
                        std::thread::sleep(Duration::from_millis(40));
                    }
                }
            }
        })?;
        Ok(Server { root: root.to_path_buf(), port, stop })
    }

    pub fn running(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
    }

    /// Adresse einer Datei im Projekt.
    pub fn url(&self, file: &Path) -> Option<String> {
        let r = file.strip_prefix(&self.root).ok()?;
        let p: Vec<String> = r.components().map(|c| encode(&c.as_os_str().to_string_lossy())).collect();
        Some(format!("http://127.0.0.1:{}/{}", self.port, p.join("/")))
    }
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Datei zu einem Anfragepfad: nur unter `root` (echte Pfade), nichts Verstecktes (`.git`, `.env`), Ordner nur mit
/// `index.html`.
fn file_for(root: &Path, path: &str) -> Option<PathBuf> {
    let path = decode(path.split(['?', '#']).next()?)?;
    if path.contains(['\\', ':', '\0']) {
        return None;
    }
    let mut p = root.to_path_buf();
    for c in path.split('/').filter(|c| !c.is_empty()) {
        if c.starts_with('.') || c.ends_with(['.', ' ']) {
            return None;
        }
        p.push(c);
    }
    if p.is_dir() {
        p.push("index.html");
    }
    let c = std::fs::canonicalize(&p).ok()?;
    (c.starts_with(root) && c.is_file()).then_some(c)
}

fn mime(p: &Path) -> &'static str {
    match p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("wasm") => "application/wasm",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("xml") => "application/xml",
        Some("pdf") => "application/pdf",
        Some("mp4") => "video/mp4",
        Some("mp3") => "audio/mpeg",
        _ => "application/octet-stream",
    }
}

fn serve(c: TcpStream, root: &Path, port: u16) -> std::io::Result<()> {
    c.set_nonblocking(false)?;
    c.set_read_timeout(Some(Duration::from_secs(10)))?;
    c.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut w = c.try_clone()?;
    let mut r = BufReader::new(c.take(32 * 1024));
    let mut first = String::new();
    r.read_line(&mut first)?;
    let mut host = None;
    loop {
        let mut l = String::new();
        if r.read_line(&mut l)? == 0 || l.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':')
            && k.eq_ignore_ascii_case("host")
        {
            host = Some(v.trim().to_string());
        }
    }
    let mut it = first.split_whitespace();
    let (m, path) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
    let plain = |w: &mut TcpStream, s: &str| write!(w, "HTTP/1.1 {s}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{s}", s.len());
    // Fremde Namen, die auf 127.0.0.1 zeigen (DNS-Rebinding), bekommen nichts.
    if host.as_deref() != Some(&format!("127.0.0.1:{port}")) && host.as_deref() != Some(&format!("localhost:{port}")) {
        return plain(&mut w, "403 Forbidden");
    }
    if m != "GET" && m != "HEAD" {
        return plain(&mut w, "405 Method Not Allowed");
    }
    let Some(p) = file_for(root, path) else { return plain(&mut w, "404 Not Found") };
    let f = std::fs::File::open(&p)?;
    let n = f.metadata()?.len();
    write!(w, "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {n}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n", mime(&p))?;
    if m == "GET" {
        std::io::copy(&mut f.take(n), &mut w)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(port: u16, req: &str, host: &str) -> String {
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        write!(c, "{req} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut s = String::new();
        let _ = c.read_to_string(&mut s);
        s
    }

    #[test]
    fn serves_only_the_project_on_localhost() {
        let d = std::env::temp_dir().join(format!("pd-run-html-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("p").join("sub")).unwrap();
        std::fs::create_dir_all(d.join("p").join(".git")).unwrap();
        for (f, t) in [("p/a b.html", "<p>hi"), ("p/index.html", "start"), ("p/.env", "K=geheim"), ("p/.git/config", "geheim"), ("out.txt", "geheim")] {
            std::fs::write(d.join(f), t).unwrap();
        }
        let s = Server::start(&d.join("p"), IDLE).unwrap();
        let h = format!("127.0.0.1:{}", s.port);
        assert_eq!(s.url(&d.join("p").join("a b.html")), Some(format!("http://{h}/a%20b.html")));
        assert!(get(s.port, "GET /a%20b.html", &h).ends_with("<p>hi"));
        assert!(get(s.port, "GET /", &h).ends_with("start"));
        assert!(!get(s.port, "HEAD /", &h).ends_with("start"));
        for p in ["/sub", "/.env", "/.git/config", "/../out.txt", "/%2e%2e/out.txt", "/..%5cout.txt", "/C:/x", "/nix"] {
            assert!(get(s.port, &format!("GET {p}"), &h).starts_with("HTTP/1.1 404"), "{p}");
        }
        assert!(get(s.port, "GET /", "evil.example:80").starts_with("HTTP/1.1 403"));
        assert!(get(s.port, "POST /", &h).starts_with("HTTP/1.1 405"));
        drop(s);
        let s = Server::start(&d.join("p"), Duration::from_millis(50)).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        assert!(!s.running(), "endet ohne Abruf");
        let _ = std::fs::remove_dir_all(&d);
    }
}
