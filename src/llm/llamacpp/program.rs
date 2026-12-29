//! Wo kommt `llama-server` her (#404)? Reihenfolge: eigener Pfad > mitgelieferte Komponente (nur Windows, Ordner
//! `llamacpp\cpu`, `llamacpp\vulkan` neben `paneldeck.exe`; CUDA: selbst ausgepackte Builds in `llamacpp\cuda13` bzw.
//! `llamacpp\cuda12`, danach der des CUDA-Pakets in `llamacpp\cuda`, #482) > PATH (unter Windows auch der Links-Ordner von WinGet, unter Linux/macOS Homebrew und
//! `~/.local/bin`). Was das Programm kann, steht in `--help` (nicht in der Build-Nummer); Geräte meldet
//! `--list-devices`. Beides wird je Programmdatei (Pfad, Größe, Änderungszeit) zwischengespeichert.

use super::opts::{self, Backend, Features};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Ordner der Komponente neben `paneldeck.exe`.
pub const BUNDLE_DIR: &str = "llamacpp";
/// Unterordner der Komponente bzw. der selbst gefüllten CUDA-Ordner.
pub const CPU_DIR: &str = "cpu";
pub const VULKAN_DIR: &str = "vulkan";
pub const CUDA_DIRS: [&str; 2] = ["cuda13", "cuda12"];
/// CUDA-Ordner in der Reihenfolge der Suche (#482): erst die selbst gefüllten, dann der des CUDA-Pakets.
pub const CUDA_SEARCH: [&str; 3] = ["cuda13", "cuda12", crate::llm::gpu::PACK_BUILD_DIR];
/// Datei mit Build und Herkunft der Komponente (vom Build-Skript geschrieben).
pub const BUNDLE_INFO: &str = "llamacpp.json";

pub fn exe_name() -> &'static str {
    if cfg!(windows) { "llama-server.exe" } else { "llama-server" }
}

/// Woher das Programm kommt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Own,
    Bundled,
    /// Selbst gefüllter CUDA-Ordner neben Paneldeck.
    Cuda,
    Path,
    /// CUDA-Build aus dem CUDA-Paket (`llamacpp\cuda`, #482).
    CudaPack,
}

impl Origin {
    pub fn label(self, lang: crate::state::Lang) -> &'static str {
        match self {
            Origin::Own => lang.t("eigener Pfad", "own path"),
            Origin::Bundled => lang.t("mitgeliefert", "bundled"),
            Origin::Cuda => lang.t("CUDA-Ordner", "CUDA folder"),
            Origin::Path => "PATH",
            Origin::CudaPack => lang.t("CUDA-Paket", "CUDA pack"),
        }
    }
}

/// Gefundenes Programm und ob es nur mit der CPU rechnen soll (`-dev none`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub path: PathBuf,
    pub origin: Origin,
    /// Variante der Komponente (`cpu`, `vulkan`, `cuda13` …); leer bei eigenem Pfad und PATH.
    pub variant: String,
    pub cpu_only: bool,
    /// Hinweis zum Start (#482): der gewählte Build fehlt bzw. der NVIDIA-Treiber passt nicht – dann läuft der CPU-Build –
    /// oder der Treiber ist älter als empfohlen.
    pub note: Option<Note>,
}

/// Warum ein anderer Build als gewählt startet bzw. was beim CUDA-Build zu beachten ist (#482).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// Vulkan gewählt, der Vulkan-Build fehlt: CPU-Build.
    NoVulkan,
    /// CUDA gewählt, kein CUDA-Build da: CPU-Build.
    NoCuda,
    /// CUDA gewählt, der NVIDIA-Treiber fehlt oder ist zu alt (`usable() == false`: CPU-Build) bzw. älter als empfohlen.
    CudaDriver { status: crate::llm::gpu::DriverStatus, major: u32 },
}

impl Note {
    /// Ist statt des gewählten Builds der CPU-Build gestartet?
    pub fn fell_back(&self) -> bool {
        match self {
            Note::NoVulkan | Note::NoCuda => true,
            Note::CudaDriver { status, .. } => !status.usable(),
        }
    }

    pub fn text(&self, lang: crate::state::Lang) -> String {
        let cpu = lang.t("Paneldeck startet stattdessen den CPU-Build.", "Paneldeck starts the CPU build instead.");
        match self {
            Note::NoVulkan => format!("{} {cpu}", lang.t("Der Vulkan-Build von llama.cpp ist nicht installiert (Komponente „llama.cpp“).", "The Vulkan build of llama.cpp is not installed (component “llama.cpp”).")),
            Note::NoCuda => format!(
                "{} {cpu}",
                lang.t(
                    "Kein CUDA-Build gefunden: das CUDA-Paket installieren (Einstellungen → Modelle → Server & Modelle, nur Windows) oder einen CUDA-Build von llama.cpp in den Ordner llamacpp\\cuda12 bzw. llamacpp\\cuda13 neben Paneldeck auspacken.",
                    "No CUDA build found: install the CUDA pack (Settings → Models → Servers & models, Windows only) or unpack a CUDA build of llama.cpp into the folder llamacpp\\cuda12 or llamacpp\\cuda13 next to Paneldeck.",
                )
            ),
            Note::CudaDriver { status, major } if !status.usable() => format!("{} {cpu}", status.text(lang, *major)),
            Note::CudaDriver { status, major } => status.text(lang, *major),
        }
    }
}

/// Warum kein Programm gefunden wurde (Text EN/DE in [`ResolveError::text`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// Eigener Pfad fehlt oder ist keine Datei.
    OwnMissing(String),
    /// `.cmd`/`.bat` – Paneldeck startet nur echte Programme.
    Wrapper(String),
    /// Relativer Pfad – hinge vom Arbeitsordner ab; nur vollständige Pfade.
    Relative(String),
    NotFound,
}

impl ResolveError {
    pub fn text(&self, lang: crate::state::Lang) -> String {
        use crate::state::Lang;
        match (self, lang) {
            (ResolveError::OwnMissing(p), Lang::De) => format!("Das eingetragene llama-server-Programm gibt es nicht: {p}"),
            (ResolveError::OwnMissing(p), Lang::En) => format!("The llama-server program you set does not exist: {p}"),
            (ResolveError::Wrapper(p), Lang::De) => format!("Paneldeck startet llama-server nur als echtes Programm, nicht über eine .cmd/.bat-Hülle: {p}"),
            (ResolveError::Wrapper(p), Lang::En) => format!("Paneldeck only starts llama-server as a real program, not through a .cmd/.bat wrapper: {p}"),
            (ResolveError::Relative(p), Lang::De) => format!("Der Pfad zu llama-server muss vollständig sein (z. B. C:\\llama\\llama-server.exe), nicht relativ: {p}"),
            (ResolveError::Relative(p), Lang::En) => format!("The path to llama-server must be complete (e.g. C:\\llama\\llama-server.exe), not relative: {p}"),
            (ResolveError::NotFound, _) => lang.t("llama-server nicht gefunden: die Komponente „llama.cpp“ installieren, llama.cpp selbst installieren (winget install llama.cpp, brew install llama.cpp) oder den Pfad in den Einstellungen des Servers eintragen.", "llama-server not found: install the component “llama.cpp”, install llama.cpp yourself (winget install llama.cpp, brew install llama.cpp) or enter its path in the server settings.").into(),
        }
    }

    /// Ist `text` die Meldung „llama-server nicht gefunden“ (in einer der Sprachen)? Dann bietet der Hinweis im Chat
    /// „llama.cpp installieren“ an (#404). Ein fehlender Vulkan- bzw. CUDA-Build ist seit 3.9.0 kein Fehler mehr: es startet
    /// der CPU-Build mit Hinweis (#482).
    pub fn is_missing_component(text: &str) -> bool {
        use crate::state::Lang;
        [Lang::De, Lang::En].iter().any(|l| ResolveError::NotFound.text(*l) == text)
    }
}

/// Was die Suche braucht (in Tests ersetzbar).
pub struct Lookup<'a> {
    /// Ordner von `paneldeck.exe` (`None` = keine Komponente).
    pub exe_dir: Option<PathBuf>,
    /// Programm im PATH (schon gesucht; `None` = keins).
    pub path_hit: Option<PathBuf>,
    pub is_file: &'a dyn Fn(&Path) -> bool,
    /// NVIDIA-Treiber für den CUDA-Build in diesem CUDA-Ordner (`cuda12`, `cuda13`, `cuda` = Paket; #482).
    pub cuda_driver: &'a dyn Fn(&str) -> (crate::llm::gpu::DriverStatus, u32),
}

fn is_wrapper(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

/// Ein vollständiger Pfad? Unter Windows mit Laufwerk bzw. UNC (`\foo.exe` ohne Laufwerk zählt nicht), sonst
/// absolut. Ein relativer Pfad hinge vom Arbeitsordner ab.
pub fn is_complete(p: &Path) -> bool {
    p.is_absolute()
}

/// Programm für ein Modell mit dieser (wirksamen) Variante suchen. `own` = eigener Pfad des Servers (leer = keiner).
/// `Auto` gilt wie CPU (die Build-Wahl des Servers ist schon eingesetzt, `Backend::effective`). Fehlt der gewählte Vulkan-
/// bzw. CUDA-Build oder passt der NVIDIA-Treiber nicht, startet der CPU-Build mit Hinweis ([`Program::note`], #482).
pub fn resolve(own: &str, backend: Backend, force_cpu: bool, lk: &Lookup) -> Result<Program, ResolveError> {
    let cpu = force_cpu || matches!(backend, Backend::Cpu | Backend::Auto);
    if !own.trim().is_empty() {
        let p = PathBuf::from(own.trim());
        if is_wrapper(&p) {
            return Err(ResolveError::Wrapper(own.trim().into()));
        }
        if !is_complete(&p) {
            return Err(ResolveError::Relative(own.trim().into()));
        }
        if !(lk.is_file)(&p) {
            return Err(ResolveError::OwnMissing(own.trim().into()));
        }
        return Ok(Program { path: p, origin: Origin::Own, variant: String::new(), cpu_only: cpu, note: None });
    }
    let bundled = |sub: &str| lk.exe_dir.as_ref().map(|d| d.join(BUNDLE_DIR).join(sub).join(exe_name())).filter(|p| (lk.is_file)(p));
    let (cpu_b, vk_b) = if cfg!(windows) { (bundled(CPU_DIR), bundled(VULKAN_DIR)) } else { (None, None) };
    let mk = |path: PathBuf, origin: Origin, variant: &str, cpu_only: bool| Program { path, origin, variant: variant.into(), cpu_only, note: None };
    let mut note = None;
    if !force_cpu {
        match backend {
            Backend::Cuda => match CUDA_SEARCH.iter().find_map(|d| bundled(d).map(|p| (*d, p))) {
                Some((d, p)) => {
                    let (status, major) = (lk.cuda_driver)(d);
                    let origin = if d == crate::llm::gpu::PACK_BUILD_DIR { Origin::CudaPack } else { Origin::Cuda };
                    match status {
                        crate::llm::gpu::DriverStatus::Ok { .. } | crate::llm::gpu::DriverStatus::Unknown => return Ok(mk(p, origin, d, false)),
                        s if s.usable() => return Ok(Program { note: Some(Note::CudaDriver { status: s, major }), ..mk(p, origin, d, false) }),
                        s => note = Some(Note::CudaDriver { status: s, major }),
                    }
                }
                None => note = Some(Note::NoCuda),
            },
            Backend::Vulkan => {
                if let Some(p) = vk_b.clone() {
                    return Ok(mk(p, Origin::Bundled, VULKAN_DIR, false));
                }
                // Ohne Komponente: ein eigenes llama.cpp im PATH (z. B. winget = Vulkan-Build).
                match lk.path_hit.clone().filter(|p| !is_wrapper(p)) {
                    Some(p) => return Ok(mk(p, Origin::Path, "", false)),
                    None => note = Some(Note::NoVulkan),
                }
            }
            _ => {}
        }
    }
    // CPU (gewählt, „Mit CPU starten“ oder Rückfall mit Hinweis)
    let with_note = |p: Program| Program { note: note.clone(), ..p };
    if let Some(p) = cpu_b {
        return Ok(with_note(mk(p, Origin::Bundled, CPU_DIR, false)));
    }
    if let Some(p) = vk_b {
        return Ok(with_note(mk(p, Origin::Bundled, VULKAN_DIR, true)));
    }
    match lk.path_hit.clone() {
        Some(p) if is_wrapper(&p) => Err(ResolveError::Wrapper(p.display().to_string())),
        // Rückfall von CUDA (Build fehlt oder Treiber passt nicht): das Programm im PATH nur auf der CPU (`-dev none`).
        Some(p) => Ok(with_note(mk(p, Origin::Path, "", cpu || note.is_some()))),
        None => Err(ResolveError::NotFound),
    }
}

/// `llama-server` im PATH (und in den üblichen Ordnern von WinGet/Homebrew), ohne UNC-Pfade, relative Einträge und
/// 0-Byte-Platzhalter des Stores.
pub fn find_in_path() -> Option<PathBuf> {
    let env = crate::lsp::servers::Env::system(None);
    if let Some(l) = crate::lsp::servers::find("llama-server", &[], &env) {
        return Some(l.found);
    }
    let mut extra: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            extra.push(PathBuf::from(l).join("Microsoft").join("WinGet").join("Links"));
        }
    } else {
        extra.extend(["/opt/homebrew/bin", "/usr/local/bin", "/home/linuxbrew/.linuxbrew/bin"].map(PathBuf::from));
        if let Some(h) = std::env::var_os("HOME") {
            extra.push(PathBuf::from(h).join(".local").join("bin"));
        }
    }
    extra.into_iter().map(|d| d.join(exe_name())).find(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0))
}

/// Ordner von `paneldeck.exe`.
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf))
}

/// Ein Gerät aus `--list-devices` (`  Vulkan0: NVIDIA GeForce RTX 5070 Ti (16211 MiB, 15229 MiB free)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub desc: String,
    pub total_mib: Option<u64>,
    pub free_mib: Option<u64>,
}

impl Device {
    pub fn is_vulkan(&self) -> bool {
        self.name.starts_with("Vulkan")
    }
}

/// Ausgabe von `--list-devices` lesen.
pub fn parse_devices(text: &str) -> Vec<Device> {
    let mut out = Vec::new();
    let mut started = false;
    for line in text.lines() {
        if line.trim_start().starts_with("Available devices") {
            started = true;
            continue;
        }
        if !started || !line.starts_with(' ') {
            continue;
        }
        let Some((name, rest)) = line.trim().split_once(':') else { continue };
        if name.contains(' ') || name.is_empty() {
            continue;
        }
        let rest = rest.trim();
        let (desc, mem) = match rest.rfind('(') {
            Some(i) if rest.ends_with(')') => (rest[..i].trim(), &rest[i + 1..rest.len() - 1]),
            _ => (rest, ""),
        };
        let nums: Vec<u64> = mem.split(',').filter_map(|p| p.split_whitespace().next().and_then(|n| n.parse().ok())).collect();
        out.push(Device { name: name.to_string(), desc: desc.to_string(), total_mib: nums.first().copied(), free_mib: nums.get(1).copied() });
    }
    out
}

#[cfg(test)]
/// Build-Nummer aus `--version` (`version: 1.1.0-dev (build 12835, commit dc8e7ebf5)`) bzw. `/props` (`b12835-abc`).
pub fn parse_build(text: &str) -> Option<u32> {
    if let Some(i) = text.find("build ") {
        let n: String = text[i + 6..].chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(v) = n.parse() {
            return Some(v);
        }
    }
    let t = text.trim();
    let n: String = t.strip_prefix('b')?.chars().take_while(|c| c.is_ascii_digit()).collect();
    n.parse().ok()
}

/// Programm kurz aufrufen (ohne Fenster, mit bereinigter Umgebung, Zeitlimit) und seine Ausgabe (stdout + stderr) lesen.
pub fn run_capture(program: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    // CUDA-Build des Pakets: die Laufzeit-DLLs liegen im gemeinsamen Ordner `cuda\` (#482)
    run_capture_with(program, args, timeout, runtime_path(program).as_deref())
}

/// Wie [`run_capture`], mit `extra` vorn im `PATH` (`None` = PATH unverändert); für sd-server/sd-cli (#483).
pub fn run_capture_with(program: &Path, args: &[&str], timeout: Duration, extra: Option<&Path>) -> Result<String, String> {
    use std::io::Read;
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    if let Some(d) = program.parent() {
        cmd.current_dir(d);
    }
    for (k, _) in std::env::vars_os() {
        if k.to_str().is_some_and(opts::scrubbed_env) {
            cmd.env_remove(&k);
        }
    }
    if let Some(p) = path_with(extra) {
        cmd.env("PATH", p);
    }
    crate::platform::process::hide_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let t1 = std::thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(o) = out.as_mut() {
            let _ = o.take(4 << 20).read_to_end(&mut s);
        }
        s
    });
    let t2 = std::thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(o) = err.as_mut() {
            let _ = o.take(1 << 20).read_to_end(&mut s);
        }
        s
    });
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timeout".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let mut s = t1.join().unwrap_or_default();
    s.extend(t2.join().unwrap_or_default());
    Ok(String::from_utf8_lossy(&s).into_owned())
}

/// Stempel einer Programmdatei für die Zwischenspeicher.
fn stamp(p: &Path) -> Option<(PathBuf, u64, Option<std::time::SystemTime>)> {
    let m = std::fs::metadata(p).ok()?;
    Some((p.to_path_buf(), m.len(), m.modified().ok()))
}

type Stamp = (PathBuf, u64, Option<std::time::SystemTime>);

fn cached<T: Clone>(cache: &Mutex<Vec<(Stamp, T)>>, p: &Path, make: impl FnOnce() -> Option<T>) -> Option<T> {
    let st = stamp(p)?;
    if let Some((_, v)) = cache.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(s, _)| *s == st) {
        return Some(v.clone());
    }
    let v = make()?;
    let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|(s, _)| s.0 != st.0);
    g.push((st, v.clone()));
    Some(v)
}

/// Optionen des Programms (aus `--help`, zwischengespeichert).
pub fn features(p: &Path) -> Option<Features> {
    static C: Mutex<Vec<(Stamp, Features)>> = Mutex::new(Vec::new());
    cached(&C, p, || run_capture(p, &["--help"], Duration::from_secs(30)).ok().map(|t| opts::parse_help(&t)).filter(|f| !f.flags.is_empty()))
}

/// Geräte des Programms (aus `--list-devices`, zwischengespeichert – der freie Speicher ist damit eine Momentaufnahme).
pub fn devices(p: &Path) -> Option<Vec<Device>> {
    static C: Mutex<Vec<(Stamp, Vec<Device>)>> = Mutex::new(Vec::new());
    cached(&C, p, || run_capture(p, &["--list-devices"], Duration::from_secs(30)).ok().map(|t| parse_devices(&t)))
}

/// So alt darf der freie Grafikspeicher höchstens sein, wenn ein Modell geprüft wird (#409: nicht mehr ewig gemerkt).
pub const FREE_MAX_AGE: Duration = Duration::from_secs(10);

/// Wie [`devices`], aber der freie Speicher ist höchstens `max_age` alt (sonst wird `--list-devices` neu gefragt).
pub fn devices_fresh(p: &Path, max_age: Duration) -> Option<Vec<Device>> {
    static C: Mutex<Vec<(PathBuf, Instant, Vec<Device>)>> = Mutex::new(Vec::new());
    {
        let g = C.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, t, d)) = g.iter().find(|(x, _, _)| x == p) {
            if t.elapsed() <= max_age {
                return Some(d.clone());
            }
        }
    }
    let d = run_capture(p, &["--list-devices"], Duration::from_secs(30)).ok().map(|t| parse_devices(&t))?;
    let mut g = C.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|(x, _, _)| x != p);
    g.push((p.to_path_buf(), Instant::now(), d.clone()));
    Some(d)
}

/// NVIDIA-Treiber für den CUDA-Build im Ordner `dir` (`cuda12`, `cuda13`, `cuda` = Paket) und dessen CUDA-Hauptversion.
fn cuda_driver_for(dir: &str, pack: Option<&crate::llm::gpu::PackInfo>) -> (crate::llm::gpu::DriverStatus, u32) {
    use crate::llm::gpu;
    let major = gpu::dir_major(dir, pack.map(|p| p.cuda_major)).unwrap_or(12);
    match pack.filter(|p| p.cuda_major == major && dir == gpu::PACK_BUILD_DIR) {
        Some(p) => (gpu::system_driver(major, &p.cuda_version), major),
        None => (gpu::system_driver(major, ""), major),
    }
}

/// Echte Suche dieses Rechners.
pub fn resolve_system(own: &str, backend: Backend, force_cpu: bool) -> Result<Program, ResolveError> {
    let is_file = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0);
    let pack = exe_dir().and_then(|d| crate::llm::gpu::installed_pack(&d));
    let driver = |dir: &str| cuda_driver_for(dir, pack.as_ref());
    let lk = Lookup { exe_dir: exe_dir(), path_hit: find_in_path(), is_file: &is_file, cuda_driver: &driver };
    resolve(own, backend, force_cpu, &lk)
}

/// Ordner mit CUDA-Laufzeit-DLLs, den ein Programm in einem CUDA-Ordner der Komponente zusätzlich im `PATH` braucht (der
/// gemeinsame Ordner `cuda\` des CUDA-Pakets, #482); `None` für alle anderen Programme.
pub fn runtime_path(program: &Path) -> Option<PathBuf> {
    let app = program.parent()?.parent()?.parent()?;
    let pack = crate::llm::gpu::installed_pack(app)?;
    crate::llm::gpu::runtime_for_program(program, Some(pack.cuda_major))
}

/// `PATH` für einen Kindprozess mit `extra` vorn (`None` = nichts zu ändern).
pub fn path_with(extra: Option<&Path>) -> Option<std::ffi::OsString> {
    let extra = extra?;
    let mut v = vec![extra.to_path_buf()];
    if let Some(p) = std::env::var_os("PATH") {
        v.extend(std::env::split_paths(&p));
    }
    std::env::join_paths(v).ok()
}

/// Was neben `paneldeck.exe` liegt (für die Anzeige in den Einstellungen).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Installed {
    pub cpu: bool,
    pub vulkan: bool,
    /// Gefüllte CUDA-Ordner (`cuda13`, `cuda12`, `cuda` = CUDA-Paket).
    pub cuda: Vec<String>,
    /// Installiertes CUDA-Paket (#482).
    pub pack: Option<crate::llm::gpu::PackInfo>,
    /// Build-Nummer der Komponente (aus `llamacpp.json`).
    pub build: Option<String>,
}

pub fn installed() -> Installed {
    let Some(d) = exe_dir().map(|d| d.join(BUNDLE_DIR)) else { return Installed::default() };
    let has = |sub: &str| d.join(sub).join(exe_name()).is_file();
    let build = std::fs::read_to_string(d.join(BUNDLE_INFO)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|v| v["build"].as_str().map(str::to_string));
    let pack = exe_dir().and_then(|a| crate::llm::gpu::installed_pack(&a));
    Installed { cpu: cfg!(windows) && has(CPU_DIR), vulkan: cfg!(windows) && has(VULKAN_DIR), cuda: CUDA_SEARCH.iter().filter(|c| has(c)).map(|c| c.to_string()).collect(), build, pack }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    use crate::llm::gpu::{DriverStatus, DriverVersion};

    const OK: (DriverStatus, u32) = (DriverStatus::Ok { have: DriverVersion::new(560, 94) }, 12);

    fn lk<'a>(path: Option<&str>, f: &'a dyn Fn(&Path) -> bool, drv: &'a dyn Fn(&str) -> (DriverStatus, u32)) -> Lookup<'a> {
        Lookup { exe_dir: Some(PathBuf::from("/app")), path_hit: path.map(PathBuf::from), is_file: f, cuda_driver: drv }
    }

    fn app(sub: &str) -> PathBuf {
        PathBuf::from("/app").join(BUNDLE_DIR).join(sub).join(exe_name())
    }

    #[test]
    fn own_path_goes_first_then_bundled_then_path() {
        // eigener Pfad: vollständig (unter Windows mit Laufwerk)
        let own = if cfg!(windows) { r"C:\own\llama-server.exe" } else { "/own/llama-server" };
        let missing = if cfg!(windows) { r"C:\missing.exe" } else { "/missing" };
        let files: HashSet<PathBuf> = [PathBuf::from(own), app(CPU_DIR), app(VULKAN_DIR), app("cuda12")].into_iter().collect();
        let f = |p: &Path| files.contains(p);
        let ok = |_: &str| OK;
        let l = lk(Some("/usr/bin/llama-server"), &f, &ok);
        let p = resolve(own, Backend::Vulkan, false, &l).unwrap();
        assert_eq!((p.origin, p.cpu_only, p.note), (Origin::Own, false, None));
        assert!(resolve(own, Backend::Cpu, false, &l).unwrap().cpu_only, "CPU mit eigenem Programm: -dev none");
        assert!(resolve(own, Backend::Auto, false, &l).unwrap().cpu_only, "Auto = CPU (Build-Wahl schon eingesetzt)");
        assert_eq!(resolve(missing, Backend::Auto, false, &l), Err(ResolveError::OwnMissing(missing.into())));
        assert!(matches!(resolve(r"C:\x\llama-server.cmd", Backend::Auto, false, &l), Err(ResolveError::Wrapper(_))));
        // relativ: abgewiesen (hinge vom Arbeitsordner ab)
        for rel in ["llama-server.exe", r"bin\llama-server.exe", "./llama-server", r"\llama-server.exe"] {
            if !Path::new(rel).is_absolute() {
                assert_eq!(resolve(rel, Backend::Auto, false, &l), Err(ResolveError::Relative(rel.into())), "{rel}");
            }
        }
        assert!(!is_complete(Path::new("llama-server")) && !is_complete(Path::new(r"..\x\llama-server.exe")));
        if cfg!(windows) {
            // #482: CPU ist der Standard, Vulkan und CUDA nur, wenn gewählt
            assert_eq!(resolve("", Backend::Auto, false, &l).unwrap().variant, "cpu");
            assert_eq!(resolve("", Backend::Cpu, false, &l).unwrap().variant, "cpu");
            assert_eq!(resolve("", Backend::Vulkan, false, &l).unwrap().variant, "vulkan");
            assert_eq!(resolve("", Backend::Vulkan, true, &l).unwrap().variant, "cpu", "Mit CPU starten");
            let c = resolve("", Backend::Cuda, false, &l).unwrap();
            assert_eq!((c.variant.as_str(), c.origin, c.cpu_only, c.note), ("cuda12", Origin::Cuda, false, None));
            assert_eq!(resolve("", Backend::Cuda, true, &l).unwrap().variant, "cpu", "Mit CPU starten auch bei CUDA");
        }
        // ohne Komponente: PATH
        let empty: HashSet<PathBuf> = HashSet::new();
        let f2 = |p: &Path| empty.contains(p);
        let l3 = lk(Some("/usr/bin/llama-server"), &f2, &ok);
        let p = resolve("", Backend::Auto, false, &l3).unwrap();
        assert_eq!((p.origin, p.cpu_only), (Origin::Path, true));
        assert_eq!(resolve("", Backend::Vulkan, false, &l3).unwrap().cpu_only, false, "Vulkan ohne Komponente: llama.cpp im PATH");
        let p = resolve("", Backend::Cuda, false, &l3).unwrap();
        assert_eq!((p.origin, p.cpu_only, p.note.clone()), (Origin::Path, true, Some(Note::NoCuda)), "kein CUDA-Build: CPU mit Hinweis");
        let l4 = lk(None, &f2, &ok);
        assert_eq!(resolve("", Backend::Auto, false, &l4), Err(ResolveError::NotFound));
        assert_eq!(resolve("", Backend::Vulkan, false, &l4), Err(ResolveError::NotFound));
        assert_eq!(resolve("", Backend::Cuda, false, &l4), Err(ResolveError::NotFound));
        for e in [ResolveError::NotFound, ResolveError::OwnMissing("x".into()), ResolveError::Wrapper("y".into()), ResolveError::Relative("z".into())] {
            assert_ne!(e.text(crate::state::Lang::De), e.text(crate::state::Lang::En));
            // „llama.cpp installieren“ im Hinweis nur, wenn die Komponente helfen würde
            let missing = matches!(e, ResolveError::NotFound);
            assert_eq!(ResolveError::is_missing_component(&e.text(crate::state::Lang::De)), missing, "{e:?}");
            assert_eq!(ResolveError::is_missing_component(&e.text(crate::state::Lang::En)), missing, "{e:?}");
        }
        assert!(!ResolveError::is_missing_component(""));
    }

    #[test]
    fn missing_build_falls_back_to_cpu_with_a_note() {
        if !cfg!(windows) {
            return; // die Komponente gibt es nur unter Windows
        }
        let ok = |_: &str| OK;
        // nur der CPU-Build: Vulkan und CUDA fallen auf CPU zurück, mit Hinweis
        let files: HashSet<PathBuf> = [app(CPU_DIR)].into_iter().collect();
        let f = |p: &Path| files.contains(p);
        let l = lk(None, &f, &ok);
        let v = resolve("", Backend::Vulkan, false, &l).unwrap();
        assert_eq!((v.variant.as_str(), v.cpu_only, v.note.clone()), ("cpu", false, Some(Note::NoVulkan)));
        let c = resolve("", Backend::Cuda, false, &l).unwrap();
        assert_eq!((c.variant.as_str(), c.note.clone()), ("cpu", Some(Note::NoCuda)));
        assert!(v.note.as_ref().unwrap().fell_back() && c.note.as_ref().unwrap().fell_back());
        // nur der Vulkan-Build: CPU-Rückfall rechnet mit -dev none
        let vk: HashSet<PathBuf> = [app(VULKAN_DIR)].into_iter().collect();
        let fv = |p: &Path| vk.contains(p);
        let c = resolve("", Backend::Cuda, false, &lk(None, &fv, &ok)).unwrap();
        assert_eq!((c.variant.as_str(), c.cpu_only), ("vulkan", true));
        // Reihenfolge der CUDA-Ordner: selbst gefüllte vor dem Paket
        let all: HashSet<PathBuf> = [app(CPU_DIR), app("cuda"), app("cuda12")].into_iter().collect();
        let fa = |p: &Path| all.contains(p);
        assert_eq!(resolve("", Backend::Cuda, false, &lk(None, &fa, &ok)).unwrap().variant, "cuda12");
        let pack: HashSet<PathBuf> = [app(CPU_DIR), app("cuda")].into_iter().collect();
        let fp = |p: &Path| pack.contains(p);
        let c = resolve("", Backend::Cuda, false, &lk(None, &fp, &ok)).unwrap();
        assert_eq!((c.variant.as_str(), c.origin), ("cuda", Origin::CudaPack));
        // Treiber fehlt / zu alt: CPU mit Hinweis; älter als empfohlen: CUDA mit Hinweis; unbekannt: CUDA ohne Hinweis
        let missing = |_: &str| (DriverStatus::Missing, 12);
        let c = resolve("", Backend::Cuda, false, &lk(None, &fp, &missing)).unwrap();
        assert_eq!((c.variant.as_str(), c.note.clone()), ("cpu", Some(Note::CudaDriver { status: DriverStatus::Missing, major: 12 })));
        assert!(c.note.as_ref().unwrap().fell_back());
        let too_old = DriverStatus::TooOld { have: DriverVersion::new(511, 0), need: DriverVersion::new(527, 41) };
        let old_drv = move |_: &str| (too_old, 12);
        assert_eq!(resolve("", Backend::Cuda, false, &lk(None, &fp, &old_drv)).unwrap().variant, "cpu");
        let older = DriverStatus::Old { have: DriverVersion::new(536, 67), recommended: DriverVersion::new(551, 61) };
        let older_drv = move |_: &str| (older, 12);
        let c = resolve("", Backend::Cuda, false, &lk(None, &fp, &older_drv)).unwrap();
        assert_eq!((c.variant.as_str(), c.note.clone()), ("cuda", Some(Note::CudaDriver { status: older, major: 12 })));
        assert!(!c.note.as_ref().unwrap().fell_back());
        let unknown = |_: &str| (DriverStatus::Unknown, 12);
        assert_eq!(resolve("", Backend::Cuda, false, &lk(None, &fp, &unknown)).unwrap().note, None);
        // Texte zweisprachig, der Rückfall nennt den CPU-Build
        for n in [Note::NoVulkan, Note::NoCuda, Note::CudaDriver { status: DriverStatus::Missing, major: 12 }, Note::CudaDriver { status: older, major: 12 }] {
            let (de, en) = (n.text(crate::state::Lang::De), n.text(crate::state::Lang::En));
            assert_ne!(de, en);
            assert_eq!(en.contains("CPU build instead"), n.fell_back(), "{n:?}");
        }
    }

    #[test]
    fn devices_versions_are_parsed() {
        // Ausgaben des gepinnten Builds b12835 (CPU- und Vulkan-Build auf dem Entwicklungsrechner).
        assert!(parse_devices("Available devices:\n  (none)\n").is_empty());
        let d = parse_devices("load_backend: loaded Vulkan backend\nAvailable devices:\n  Vulkan0: NVIDIA GeForce RTX 5070 Ti (16211 MiB, 15229 MiB free)\n");
        assert_eq!(d, vec![Device { name: "Vulkan0".into(), desc: "NVIDIA GeForce RTX 5070 Ti".into(), total_mib: Some(16211), free_mib: Some(15229) }]);
        assert!(d[0].is_vulkan());
        assert_eq!(parse_build("version: 1.1.0-dev (build 12835, commit dc8e7ebf5)\nbuilt with Clang 22.1.8 for Windows x86_64"), Some(12835));
        assert_eq!(parse_build("b12835-dc8e7ebf5"), Some(12835));
        assert_eq!(parse_build("nonsense"), None);
    }
}
