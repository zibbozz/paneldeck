//! Wo kommt `llama-server` her (#404)? Reihenfolge: eigener Pfad > mitgelieferte Komponente (nur Windows, Ordner
//! `llamacpp\cpu`, `llamacpp\vulkan` neben `paneldeck.exe`; CUDA-Builds legt der Nutzer selbst nach `llamacpp\cuda13`
//! bzw. `llamacpp\cuda12`) > PATH (unter Windows auch der Links-Ordner von WinGet, unter Linux/macOS Homebrew und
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
}

impl Origin {
    pub fn label(self, lang: crate::state::Lang) -> &'static str {
        match self {
            Origin::Own => lang.t("eigener Pfad", "own path"),
            Origin::Bundled => lang.t("mitgeliefert", "bundled"),
            Origin::Cuda => lang.t("CUDA-Ordner", "CUDA folder"),
            Origin::Path => "PATH",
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
    NoVulkan,
    NoCuda,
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
            (ResolveError::NoVulkan, _) => lang.t("Der Vulkan-Build von llama.cpp ist nicht installiert (Komponente „llama.cpp“ im Voll-Installer oder ZIP mit llama.cpp).", "The Vulkan build of llama.cpp is not installed (component “llama.cpp” in the full installer or the ZIP with llama.cpp).").into(),
            (ResolveError::NoCuda, _) => lang.t("Kein CUDA-Build gefunden: einen CUDA-Build von llama.cpp samt CUDA-Laufzeit-DLLs in den Ordner llamacpp\\cuda13 oder llamacpp\\cuda12 neben Paneldeck auspacken.", "No CUDA build found: unpack a CUDA build of llama.cpp including the CUDA runtime DLLs into the folder llamacpp\\cuda13 or llamacpp\\cuda12 next to Paneldeck.").into(),
            (ResolveError::NotFound, _) => lang.t("llama-server nicht gefunden: die Komponente „llama.cpp“ installieren, llama.cpp selbst installieren (winget install llama.cpp, brew install llama.cpp) oder den Pfad in den Einstellungen des Servers eintragen.", "llama-server not found: install the component “llama.cpp”, install llama.cpp yourself (winget install llama.cpp, brew install llama.cpp) or enter its path in the server settings.").into(),
        }
    }

    /// Ist `text` die Meldung „llama-server nicht gefunden“ bzw. „Vulkan-Build nicht installiert“ (in einer der Sprachen)?
    /// Dann bietet der Hinweis im Chat „llama.cpp installieren“ an (#404).
    pub fn is_missing_component(text: &str) -> bool {
        use crate::state::Lang;
        [ResolveError::NotFound, ResolveError::NoVulkan].iter().any(|e| [Lang::De, Lang::En].iter().any(|l| e.text(*l) == text))
    }
}

/// Was die Suche braucht (in Tests ersetzbar).
pub struct Lookup<'a> {
    /// Ordner von `paneldeck.exe` (`None` = keine Komponente).
    pub exe_dir: Option<PathBuf>,
    /// Programm im PATH (schon gesucht; `None` = keins).
    pub path_hit: Option<PathBuf>,
    pub is_file: &'a dyn Fn(&Path) -> bool,
    /// Meldet das Programm ein Vulkan-Gerät? (nur für „Automatisch“ mit der Komponente)
    pub has_vulkan: &'a dyn Fn(&Path) -> bool,
}

fn is_wrapper(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

/// Ein vollständiger Pfad? Unter Windows mit Laufwerk bzw. UNC (`\foo.exe` ohne Laufwerk zählt nicht), sonst
/// absolut. Ein relativer Pfad hinge vom Arbeitsordner ab.
pub fn is_complete(p: &Path) -> bool {
    p.is_absolute()
}

/// Programm für ein Modell mit dieser Variante suchen. `own` = eigener Pfad des Servers (leer = keiner).
pub fn resolve(own: &str, backend: Backend, force_cpu: bool, lk: &Lookup) -> Result<Program, ResolveError> {
    let cpu = force_cpu || backend == Backend::Cpu;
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
        return Ok(Program { path: p, origin: Origin::Own, variant: String::new(), cpu_only: cpu });
    }
    let bundled = |sub: &str| lk.exe_dir.as_ref().map(|d| d.join(BUNDLE_DIR).join(sub).join(exe_name())).filter(|p| (lk.is_file)(p));
    let (cpu_b, vk_b) = if cfg!(windows) { (bundled(CPU_DIR), bundled(VULKAN_DIR)) } else { (None, None) };
    let mk = |path: PathBuf, origin: Origin, variant: &str, cpu_only: bool| Program { path, origin, variant: variant.into(), cpu_only };
    match backend {
        Backend::Cuda if !force_cpu => {
            for d in CUDA_DIRS {
                if let Some(p) = bundled(d) {
                    return Ok(mk(p, Origin::Cuda, d, false));
                }
            }
            return Err(ResolveError::NoCuda);
        }
        Backend::Vulkan if !force_cpu => {
            if let Some(p) = vk_b {
                return Ok(mk(p, Origin::Bundled, VULKAN_DIR, false));
            }
            // Ohne Komponente: ein eigenes llama.cpp im PATH (z. B. winget = Vulkan-Build).
            return lk.path_hit.clone().filter(|p| !is_wrapper(p)).map(|p| mk(p, Origin::Path, "", false)).ok_or(ResolveError::NoVulkan);
        }
        _ => {}
    }
    if cpu {
        if let Some(p) = cpu_b {
            return Ok(mk(p, Origin::Bundled, CPU_DIR, false));
        }
        if let Some(p) = vk_b {
            return Ok(mk(p, Origin::Bundled, VULKAN_DIR, true));
        }
    } else if let Some(v) = vk_b.filter(|p| (lk.has_vulkan)(p)) {
        return Ok(mk(v, Origin::Bundled, VULKAN_DIR, false));
    } else if let Some(p) = cpu_b {
        return Ok(mk(p, Origin::Bundled, CPU_DIR, false));
    }
    match lk.path_hit.clone() {
        Some(p) if is_wrapper(&p) => Err(ResolveError::Wrapper(p.display().to_string())),
        Some(p) => Ok(mk(p, Origin::Path, "", cpu)),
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

/// Echte Suche dieses Rechners.
pub fn resolve_system(own: &str, backend: Backend, force_cpu: bool) -> Result<Program, ResolveError> {
    let is_file = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0);
    let has_vulkan = |p: &Path| devices(p).is_some_and(|d| d.iter().any(Device::is_vulkan));
    let lk = Lookup { exe_dir: exe_dir(), path_hit: find_in_path(), is_file: &is_file, has_vulkan: &has_vulkan };
    resolve(own, backend, force_cpu, &lk)
}

/// Was neben `paneldeck.exe` liegt (für die Anzeige in den Einstellungen).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Installed {
    pub cpu: bool,
    pub vulkan: bool,
    /// Gefüllte CUDA-Ordner (`cuda13`, `cuda12`).
    pub cuda: Vec<String>,
    /// Build-Nummer der Komponente (aus `llamacpp.json`).
    pub build: Option<String>,
}

pub fn installed() -> Installed {
    let Some(d) = exe_dir().map(|d| d.join(BUNDLE_DIR)) else { return Installed::default() };
    let has = |sub: &str| d.join(sub).join(exe_name()).is_file();
    let build = std::fs::read_to_string(d.join(BUNDLE_INFO)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|v| v["build"].as_str().map(str::to_string));
    Installed { cpu: cfg!(windows) && has(CPU_DIR), vulkan: cfg!(windows) && has(VULKAN_DIR), cuda: CUDA_DIRS.iter().filter(|c| has(c)).map(|c| c.to_string()).collect(), build }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn lk<'a>(files: &'a HashSet<PathBuf>, path: Option<&str>, vk: &'a dyn Fn(&Path) -> bool, f: &'a dyn Fn(&Path) -> bool) -> Lookup<'a> {
        let _ = files;
        Lookup { exe_dir: Some(PathBuf::from("/app")), path_hit: path.map(PathBuf::from), is_file: f, has_vulkan: vk }
    }

    #[test]
    fn own_path_goes_first_then_bundled_then_path() {
        // eigener Pfad: vollständig (unter Windows mit Laufwerk)
        let own = if cfg!(windows) { r"C:\own\llama-server.exe" } else { "/own/llama-server" };
        let missing = if cfg!(windows) { r"C:\missing.exe" } else { "/missing" };
        let files: HashSet<PathBuf> = [PathBuf::from(own), PathBuf::from("/app").join(BUNDLE_DIR).join(CPU_DIR).join(exe_name()), PathBuf::from("/app").join(BUNDLE_DIR).join(VULKAN_DIR).join(exe_name()), PathBuf::from("/app").join(BUNDLE_DIR).join("cuda12").join(exe_name())].into_iter().collect();
        let f = |p: &Path| files.contains(p);
        let yes = |_: &Path| true;
        let no = |_: &Path| false;
        let l = lk(&files, Some("/usr/bin/llama-server"), &yes, &f);
        let p = resolve(own, Backend::Auto, false, &l).unwrap();
        assert_eq!((p.origin, p.cpu_only), (Origin::Own, false));
        assert_eq!(resolve(own, Backend::Cpu, false, &l).unwrap().cpu_only, true, "CPU mit eigenem Programm: -dev none");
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
            let p = resolve("", Backend::Auto, false, &l).unwrap();
            assert_eq!((p.origin, p.variant.as_str()), (Origin::Bundled, "vulkan"), "Automatisch mit Vulkan-Gerät");
            let l2 = lk(&files, None, &no, &f);
            assert_eq!(resolve("", Backend::Auto, false, &l2).unwrap().variant, "cpu", "ohne Vulkan-Gerät: CPU-Build");
            assert_eq!(resolve("", Backend::Vulkan, true, &l).unwrap().variant, "cpu", "Mit CPU starten");
            assert_eq!(resolve("", Backend::Cuda, false, &l).unwrap().variant, "cuda12");
            assert_eq!(resolve("", Backend::Cuda, false, &l).unwrap().origin, Origin::Cuda);
        }
        // ohne Komponente: PATH
        let empty: HashSet<PathBuf> = HashSet::new();
        let f2 = |p: &Path| empty.contains(p);
        let l3 = Lookup { exe_dir: Some(PathBuf::from("/app")), path_hit: Some(PathBuf::from("/usr/bin/llama-server")), is_file: &f2, has_vulkan: &yes };
        let p = resolve("", Backend::Auto, false, &l3).unwrap();
        assert_eq!(p.origin, Origin::Path);
        assert!(resolve("", Backend::Cpu, false, &l3).unwrap().cpu_only);
        assert_eq!(resolve("", Backend::Cuda, false, &l3), Err(ResolveError::NoCuda));
        let l4 = Lookup { path_hit: None, ..l3 };
        assert_eq!(resolve("", Backend::Auto, false, &l4), Err(ResolveError::NotFound));
        assert_eq!(resolve("", Backend::Vulkan, false, &l4), Err(ResolveError::NoVulkan));
        for e in [ResolveError::NotFound, ResolveError::NoCuda, ResolveError::NoVulkan, ResolveError::OwnMissing("x".into()), ResolveError::Wrapper("y".into()), ResolveError::Relative("z".into())] {
            assert_ne!(e.text(crate::state::Lang::De), e.text(crate::state::Lang::En));
            // „llama.cpp installieren“ im Hinweis nur, wenn die Komponente helfen würde
            let missing = matches!(e, ResolveError::NotFound | ResolveError::NoVulkan);
            assert_eq!(ResolveError::is_missing_component(&e.text(crate::state::Lang::De)), missing, "{e:?}");
            assert_eq!(ResolveError::is_missing_component(&e.text(crate::state::Lang::En)), missing, "{e:?}");
        }
        assert!(!ResolveError::is_missing_component(""));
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
