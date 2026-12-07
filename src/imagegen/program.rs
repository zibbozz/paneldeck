//! Wo kommen `sd-server` und `sd-cli` her (#483)? Reihenfolge wie bei llama.cpp (#404): eigener Pfad (sd-server; sd-cli
//! daneben) > Komponente (`sdcpp\cpu`, `sdcpp\vulkan`; CUDA: selbst ausgepackte Builds in `sdcpp\cuda13`/`cuda12`, dann
//! das CUDA-Paket für Bilder in `sdcpp\cuda`; macOS: `sdcpp/metal`) > PATH. Die Komponente liegt neben `paneldeck.exe`
//! (Full-Installer, Full-ZIP – `tools/sdcpp.py`, Stufe `sdcpp` von `tools/release.sh` – oder „stable-diffusion.cpp
//! installieren“, `app::update::sdcpp`); unter Linux/macOS installiert der Knopf in den Datenordner ([`install_root`]), weil
//! AppImage und `.app` schreibgeschützt sind – gesucht wird in beiden ([`roots`]).
//! Build-Wahl wie bei llama.cpp (#482): CPU ist der Standard; fehlt der gewählte Vulkan- bzw. CUDA-Build, startet der
//! CPU-Build mit Hinweis ([`Note`]). Gibt es nur einen GPU-Build, rechnet er mit `--backend cpu`. Für einen CUDA-Build wird
//! der NVIDIA-Treiber geprüft (Hauptversion aus `cuda-pack-sd.json` bzw. dem Ordnernamen; zu alt oder fehlend → CPU-Build);
//! ein eigener CUDA-Build ohne Laufzeit-DLLs bekommt den gemeinsamen Ordner `cuda\` des CUDA-Pakets (#482) in den `PATH`
//! ([`runtime_path`]), das CUDA-Paket für Bilder bringt seine DLLs (CUDA 12.8) neben dem Programm mit.
//!
//! Was das Programm kann, steht in `--help`; es wird je Programmdatei (Pfad, Größe, Änderungszeit) zwischengespeichert.

use super::settings::Build;
use crate::llm::gpu::{self, DriverStatus};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Ordner der Komponente neben `paneldeck.exe`.
pub const BUNDLE_DIR: &str = "sdcpp";
pub const CPU_DIR: &str = "cpu";
pub const VULKAN_DIR: &str = "vulkan";
pub const METAL_DIR: &str = "metal";
/// CUDA-Ordner in der Reihenfolge der Suche: erst selbst gefüllte, dann der des CUDA-Pakets für Bilder.
pub const CUDA_SEARCH: [&str; 3] = ["cuda13", "cuda12", PACK_DIR];
/// Ordner des CUDA-Pakets für Bilder (`paneldeck-<v>-cuda-pack-sd.zip`, Entscheidung 13) in `sdcpp\` – wie
/// `llamacpp\cuda` ([`gpu::PACK_BUILD_DIR`]).
pub const PACK_DIR: &str = gpu::PACK_BUILD_DIR;
/// Info-Datei des CUDA-Pakets für Bilder in [`PACK_DIR`] (`tools/sdcpp.py cuda-build`, lesbar mit [`gpu::PackInfo::parse`]).
pub const PACK_INFO: &str = "cuda-pack-sd.json";
/// Datei mit Build und Herkunft der Komponente (vom Build-Skript `tools/sdcpp.py` geschrieben).
pub const BUNDLE_INFO: &str = "sdcpp.json";

pub fn server_name() -> &'static str {
    if cfg!(windows) { "sd-server.exe" } else { "sd-server" }
}

pub fn cli_name() -> &'static str {
    if cfg!(windows) { "sd-cli.exe" } else { "sd-cli" }
}

/// Woher das Programm kommt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Own,
    Bundled,
    /// CUDA-Ordner neben Paneldeck (selbst gefüllt oder CUDA-Paket).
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

/// Warum ein anderer Build als gewählt startet bzw. was beim CUDA-Build zu beachten ist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    NoVulkan,
    NoCuda,
    /// CUDA gewählt, der NVIDIA-Treiber fehlt oder ist zu alt (`usable() == false`: CPU-Build) bzw. älter als empfohlen.
    CudaDriver { status: DriverStatus, major: u32 },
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
            Note::NoVulkan => format!("{} {cpu}", lang.t("Der Vulkan-Build von stable-diffusion.cpp ist nicht installiert (Komponente „stable-diffusion.cpp“).", "The Vulkan build of stable-diffusion.cpp is not installed (component “stable-diffusion.cpp”).")),
            Note::NoCuda => format!(
                "{} {cpu}",
                lang.t(
                    "Kein CUDA-Build von stable-diffusion.cpp gefunden: das CUDA-Paket für Bilder installieren (Local AI → Bilder oder Einstellungen → Bilderzeugung, nur Windows) oder einen eigenen CUDA-Build samt Laufzeit-DLLs in den Ordner sdcpp\\cuda12 neben Paneldeck auspacken.",
                    "No CUDA build of stable-diffusion.cpp found: install the CUDA pack for images (Local AI → Images or Settings → Image generation, Windows only) or unpack an own CUDA build including its runtime DLLs into the folder sdcpp\\cuda12 next to Paneldeck.",
                )
            ),
            Note::CudaDriver { status, major } if !status.usable() => format!("{} {cpu}", status.text(lang, *major)),
            Note::CudaDriver { status, major } => status.text(lang, *major),
        }
    }
}

/// Gefundenes Programm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub server: PathBuf,
    /// `sd-cli` daneben (Hochskalieren, Umwandeln); `None`, wenn es fehlt.
    pub cli: Option<PathBuf>,
    pub origin: Origin,
    /// Variante der Komponente (`cpu`, `vulkan`, `cuda12` …); leer bei eigenem Pfad und PATH.
    pub variant: String,
    /// Nur mit der CPU rechnen (`--backend cpu`): ein GPU-Build als Rückfall.
    pub cpu_only: bool,
    pub note: Option<Note>,
}

/// Warum kein Programm gefunden wurde.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveError {
    OwnMissing(String),
    /// `.cmd`/`.bat` – Paneldeck startet nur echte Programme.
    Wrapper(String),
    /// Relativer Pfad – hinge vom Arbeitsordner ab.
    Relative(String),
    NotFound,
}

impl ResolveError {
    pub fn text(&self, lang: crate::state::Lang) -> String {
        use crate::state::Lang;
        match (self, lang) {
            (ResolveError::OwnMissing(p), Lang::De) => format!("Das eingetragene sd-server-Programm gibt es nicht: {p}"),
            (ResolveError::OwnMissing(p), Lang::En) => format!("The sd-server program you set does not exist: {p}"),
            (ResolveError::Wrapper(p), Lang::De) => format!("Paneldeck startet sd-server nur als echtes Programm, nicht über eine .cmd/.bat-Hülle: {p}"),
            (ResolveError::Wrapper(p), Lang::En) => format!("Paneldeck only starts sd-server as a real program, not through a .cmd/.bat wrapper: {p}"),
            (ResolveError::Relative(p), Lang::De) => format!("Der Pfad zu sd-server muss vollständig sein (z. B. C:\\sd\\sd-server.exe), nicht relativ: {p}"),
            (ResolveError::Relative(p), Lang::En) => format!("The path to sd-server must be complete (e.g. C:\\sd\\sd-server.exe), not relative: {p}"),
            (ResolveError::NotFound, _) => lang
                .t(
                    "sd-server nicht gefunden: die Komponente „stable-diffusion.cpp“ installieren oder den Pfad zu sd-server in den Einstellungen eintragen.",
                    "sd-server not found: install the component “stable-diffusion.cpp” or enter the path to sd-server in the settings.",
                )
                .into(),
        }
    }

    /// Würde die Komponente helfen? (Dann bietet die Oberfläche „Komponente installieren“ an.)
    pub fn is_missing_component(&self) -> bool {
        *self == ResolveError::NotFound
    }
}

/// Was die Suche braucht (in Tests ersetzbar).
pub struct Lookup<'a> {
    /// Ordner der Komponente (`<paneldeck>/sdcpp`, unter Linux/macOS dazu `<datenordner>/sdcpp`), der erste hat Vorrang;
    /// leer = keine Komponente.
    pub roots: Vec<PathBuf>,
    /// `sd-server` im PATH (schon gesucht).
    pub path_hit: Option<PathBuf>,
    pub is_file: &'a dyn Fn(&Path) -> bool,
    /// macOS: Metal-Build statt der Build-Wahl.
    pub macos: bool,
    /// NVIDIA-Treiber für den CUDA-Build in diesem Ordner und dessen CUDA-Hauptversion.
    pub cuda_driver: &'a dyn Fn(&Path) -> (DriverStatus, u32),
}

fn is_wrapper(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

/// Programm für eine Build-Wahl suchen. `own` = eigener Pfad zu sd-server (leer = keiner); `force_cpu` = „Mit CPU starten“.
pub fn resolve(own: &str, build: Build, force_cpu: bool, lk: &Lookup) -> Result<Program, ResolveError> {
    let cli_next = |server: &Path| server.parent().map(|d| d.join(cli_name())).filter(|c| (lk.is_file)(c));
    let build = build.effective();
    if !own.trim().is_empty() {
        let p = PathBuf::from(own.trim());
        if is_wrapper(&p) {
            return Err(ResolveError::Wrapper(own.trim().into()));
        }
        if !p.is_absolute() {
            return Err(ResolveError::Relative(own.trim().into()));
        }
        if !(lk.is_file)(&p) {
            return Err(ResolveError::OwnMissing(own.trim().into()));
        }
        let cli = cli_next(&p);
        return Ok(Program { server: p, cli, origin: Origin::Own, variant: String::new(), cpu_only: force_cpu, note: None });
    }
    let bundled = |sub: &str| lk.roots.iter().map(|d| d.join(sub).join(server_name())).find(|p| (lk.is_file)(p));
    let mk = |server: PathBuf, origin: Origin, variant: &str, cpu_only: bool, note: Option<Note>| Program { cli: cli_next(&server), server, origin, variant: variant.into(), cpu_only, note };
    if lk.macos {
        // eine Variante (Metal); „Mit CPU starten“ = --backend cpu
        if let Some(p) = bundled(METAL_DIR).or_else(|| bundled(CPU_DIR)) {
            let v = if p.parent().is_some_and(|d| d.ends_with(METAL_DIR)) { METAL_DIR } else { CPU_DIR };
            return Ok(mk(p, Origin::Bundled, v, force_cpu, None));
        }
    } else {
        let mut note = None;
        if !force_cpu {
            match build {
                Build::Cuda => match CUDA_SEARCH.iter().find_map(|d| bundled(d).map(|p| (*d, p))) {
                    Some((d, p)) => {
                        let (status, major) = (lk.cuda_driver)(p.parent().unwrap_or(p.as_path()));
                        match status {
                            DriverStatus::Ok { .. } | DriverStatus::Unknown => return Ok(mk(p, Origin::Cuda, d, false, None)),
                            s if s.usable() => return Ok(mk(p, Origin::Cuda, d, false, Some(Note::CudaDriver { status: s, major }))),
                            s => note = Some(Note::CudaDriver { status: s, major }),
                        }
                    }
                    None => note = Some(Note::NoCuda),
                },
                Build::Vulkan => match bundled(VULKAN_DIR) {
                    Some(p) => return Ok(mk(p, Origin::Bundled, VULKAN_DIR, false, None)),
                    // ohne Komponente: ein eigenes sd.cpp im PATH (Build unbekannt)
                    None => match lk.path_hit.clone().filter(|p| !is_wrapper(p)) {
                        Some(p) => return Ok(mk(p, Origin::Path, "", false, None)),
                        None => note = Some(Note::NoVulkan),
                    },
                },
                Build::Cpu => {}
            }
        }
        if let Some(p) = bundled(CPU_DIR) {
            return Ok(mk(p, Origin::Bundled, CPU_DIR, false, note));
        }
        if let Some(p) = bundled(VULKAN_DIR) {
            return Ok(mk(p, Origin::Bundled, VULKAN_DIR, true, note));
        }
        let path_cpu = force_cpu || build == Build::Cpu;
        return match lk.path_hit.clone() {
            Some(p) if is_wrapper(&p) => Err(ResolveError::Wrapper(p.display().to_string())),
            Some(p) => Ok(mk(p, Origin::Path, "", path_cpu, note)),
            None => Err(ResolveError::NotFound),
        };
    }
    match lk.path_hit.clone() {
        Some(p) if is_wrapper(&p) => Err(ResolveError::Wrapper(p.display().to_string())),
        Some(p) => Ok(mk(p, Origin::Path, "", force_cpu, None)),
        None => Err(ResolveError::NotFound),
    }
}

/// `sd-server` im PATH (ohne UNC-Pfade, relative Einträge und 0-Byte-Platzhalter).
pub fn find_in_path() -> Option<PathBuf> {
    let env = crate::lsp::servers::Env::system(None);
    crate::lsp::servers::find("sd-server", &[], &env).map(|l| l.found)
}

/// Wohin „stable-diffusion.cpp installieren“ packt: unter Windows neben `paneldeck.exe` (wie llama.cpp), unter Linux/macOS
/// in den Datenordner (AppImage und die signierte `.app` sind schreibgeschützt).
pub fn install_root() -> Option<PathBuf> {
    if cfg!(windows) {
        crate::llm::llamacpp::program::exe_dir().map(|d| d.join(BUNDLE_DIR))
    } else {
        Some(crate::state::data_dir().join(BUNDLE_DIR))
    }
}

/// Ordner der Komponente, in denen gesucht wird: neben `paneldeck.exe`, dann [`install_root`].
pub fn roots() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = crate::llm::llamacpp::program::exe_dir().map(|d| d.join(BUNDLE_DIR)).into_iter().collect();
    if let Some(d) = install_root().filter(|d| !v.contains(d)) {
        v.push(d);
    }
    v
}

/// CUDA-Hauptversion und -Version eines CUDA-Ordners: aus `cuda-pack-sd.json` (CUDA-Paket für Bilder), sonst aus dem
/// Namen (`cuda12` → 12, Version unbekannt).
pub fn cuda_of(dir: &Path) -> Option<(u32, String)> {
    if let Some(info) = std::fs::read_to_string(dir.join(PACK_INFO)).ok().and_then(|t| gpu::PackInfo::parse(&t)) {
        return Some((info.cuda_major, info.cuda_version));
    }
    gpu::dir_major(&dir.file_name()?.to_string_lossy(), None).map(|m| (m, String::new()))
}

/// NVIDIA-Treiber dieses Rechners für den CUDA-Build im Ordner `dir`.
fn cuda_driver_for(dir: &Path) -> (DriverStatus, u32) {
    let (major, version) = cuda_of(dir).unwrap_or((12, String::new()));
    (gpu::system_driver(major, &version), major)
}

/// Echte Suche dieses Rechners.
pub fn resolve_system(own: &str, build: Build, force_cpu: bool) -> Result<Program, ResolveError> {
    let is_file = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0);
    let lk = Lookup { roots: roots(), path_hit: find_in_path(), is_file: &is_file, macos: cfg!(target_os = "macos"), cuda_driver: &cuda_driver_for };
    resolve(own, build, force_cpu, &lk)
}

/// Ordner, den ein Programm in einem CUDA-Ordner von `sdcpp` zusätzlich im `PATH` braucht: der gemeinsame Ordner `cuda\`
/// des CUDA-Pakets (#482) – nur, wenn neben dem Programm keine Laufzeit-DLLs liegen (eigener Build ohne DLLs) und die
/// CUDA-Hauptversion passt. Das CUDA-Paket für Bilder bringt seine DLLs mit (Windows lädt sie aus dem Programmordner).
/// `None` für alle anderen Programme.
pub fn runtime_path(program: &Path) -> Option<PathBuf> {
    let dir = program.parent()?;
    let comp = dir.parent()?;
    if !dir.file_name()?.to_string_lossy().to_ascii_lowercase().starts_with("cuda") || !comp.file_name()?.to_string_lossy().eq_ignore_ascii_case(BUNDLE_DIR) {
        return None;
    }
    let (major, _) = cuda_of(dir)?;
    if gpu::runtime_dlls(major).iter().all(|d| dir.join(d).is_file()) {
        return None;
    }
    let app = comp.parent()?;
    let pack = gpu::installed_pack(app)?;
    (pack.cuda_major == major).then(|| app.join(gpu::SHARED_DIR))
}

/// Optionen, ohne die Paneldeck sd-server nicht startet (sicherer Start: nur 127.0.0.1, Schlüssel aus Datei, keine
/// Medienansicht, eigene Ordner für DGL und Ausgaben).
pub const REQUIRED_FLAGS: [&str; 7] = ["--listen-ip", "--listen-port", "--api-key-file", "--no-media-view", "--dgl-dir", "--output-dir", "--model-dir"];

/// Fehlende Pflicht-Optionen laut `--help` (leer = passt).
pub fn missing_flags(help: &str) -> Vec<&'static str> {
    REQUIRED_FLAGS.iter().copied().filter(|f| !help.split(|c: char| c.is_whitespace() || c == ',').any(|w| w == *f)).collect()
}

type Stamp = (PathBuf, u64, Option<std::time::SystemTime>);

fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    Some((p.to_path_buf(), m.len(), m.modified().ok()))
}

/// Hilfe des Programms (`--help`, zwischengespeichert).
pub fn help(p: &Path) -> Option<String> {
    static C: Mutex<Vec<(Stamp, String)>> = Mutex::new(Vec::new());
    let st = stamp(p)?;
    if let Some((_, v)) = C.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(s, _)| *s == st) {
        return Some(v.clone());
    }
    let t = crate::llm::llamacpp::program::run_capture_with(p, &["--help"], Duration::from_secs(30), runtime_path(p).as_deref()).ok().filter(|t| t.contains("--"))?;
    let mut g = C.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|(s, _)| s.0 != st.0);
    g.push((st, t.clone()));
    Some(t)
}

/// Version aus `--version` (erste nicht leere Zeile, gekürzt).
pub fn version(p: &Path) -> Option<String> {
    let t = crate::llm::llamacpp::program::run_capture_with(p, &["--version"], Duration::from_secs(15), runtime_path(p).as_deref()).ok()?;
    t.lines().map(str::trim).find(|l| !l.is_empty()).map(|l| l.chars().take(120).collect())
}

/// Was als Komponente da ist (für die Anzeige in den Einstellungen und die Knöpfe zum Installieren).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Installed {
    /// Vorhandene Varianten (`cpu`, `vulkan`, `cuda12`, `cuda`, `metal`).
    pub variants: Vec<String>,
    /// Build der Komponente (aus `sdcpp.json`; bei mehreren Ordnern der erste mit Datei).
    pub build: Option<String>,
    /// Installiertes CUDA-Paket für Bilder (`sdcpp\cuda\cuda-pack-sd.json`, Laufzeit-DLLs und sd-server vorhanden).
    pub pack: Option<gpu::PackInfo>,
}

impl Installed {
    /// Die Grund-Builds (CPU/Vulkan bzw. Metal) fehlen: „stable-diffusion.cpp installieren“ anbieten.
    pub fn base_missing(&self) -> bool {
        ![CPU_DIR, VULKAN_DIR, METAL_DIR].iter().any(|v| self.variants.iter().any(|x| x == v))
    }
}

/// Komponente in den Ordnern `roots` lesen (erste hat Vorrang).
pub fn installed_in(roots: &[PathBuf]) -> Installed {
    let mut out = Installed::default();
    for d in roots {
        for v in [CPU_DIR, VULKAN_DIR, METAL_DIR].into_iter().chain(CUDA_SEARCH) {
            if d.join(v).join(server_name()).is_file() && !out.variants.iter().any(|x| x == v) {
                out.variants.push(v.to_string());
            }
        }
        if out.build.is_none() {
            out.build = std::fs::read_to_string(d.join(BUNDLE_INFO)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(crate::state::strip_bom(&t)).ok()).and_then(|v| v["build"].as_str().map(str::to_string));
        }
        if out.pack.is_none() {
            out.pack = installed_pack(&d.join(PACK_DIR));
        }
    }
    out
}

/// CUDA-Paket für Bilder im Ordner `dir` (`sdcpp\cuda`): Info-Datei lesbar, sd-server und die Laufzeit-DLLs da.
pub fn installed_pack(dir: &Path) -> Option<gpu::PackInfo> {
    let info = gpu::PackInfo::parse(&std::fs::read_to_string(dir.join(PACK_INFO)).ok()?)?;
    (dir.join(server_name()).is_file() && gpu::runtime_dlls(info.cuda_major).iter().all(|d| dir.join(d).is_file())).then_some(info)
}

pub fn installed() -> Installed {
    installed_in(&roots())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn app(sub: &str, name: &str) -> PathBuf {
        PathBuf::from("/app").join(BUNDLE_DIR).join(sub).join(name)
    }

    fn driver_ok(_: &Path) -> (DriverStatus, u32) {
        (DriverStatus::Ok { have: gpu::DriverVersion::new(580, 0) }, 12)
    }

    fn lk<'a>(path: Option<&str>, f: &'a dyn Fn(&Path) -> bool, macos: bool) -> Lookup<'a> {
        Lookup { roots: vec![PathBuf::from("/app").join(BUNDLE_DIR)], path_hit: path.map(PathBuf::from), is_file: f, macos, cuda_driver: &driver_ok }
    }

    #[test]
    fn own_path_then_component_by_build_choice_then_path() {
        let own = if cfg!(windows) { r"C:\sd\sd-server.exe" } else { "/sd/sd-server" };
        let own_cli = PathBuf::from(own).parent().unwrap().join(cli_name());
        let files: HashSet<PathBuf> = [PathBuf::from(own), own_cli.clone(), app(CPU_DIR, server_name()), app(CPU_DIR, cli_name()), app(VULKAN_DIR, server_name()), app("cuda12", server_name())].into_iter().collect();
        let f = |p: &Path| files.contains(p);
        let l = lk(Some("/usr/bin/sd-server"), &f, false);
        let p = resolve(own, Build::Vulkan, false, &l).unwrap();
        assert_eq!((p.origin, p.cli.clone(), p.cpu_only), (Origin::Own, Some(own_cli), false));
        assert!(resolve(own, Build::Cpu, true, &l).unwrap().cpu_only);
        assert!(matches!(resolve("sd-server.exe", Build::Cpu, false, &l), Err(ResolveError::Relative(_))));
        assert!(matches!(resolve(r"C:\x\sd.bat", Build::Cpu, false, &l), Err(ResolveError::Wrapper(_))));
        let missing = if cfg!(windows) { r"C:\nope\sd-server.exe" } else { "/nope/sd-server" };
        assert!(matches!(resolve(missing, Build::Cpu, false, &l), Err(ResolveError::OwnMissing(_))));
        // Komponente: CPU ist der Standard
        let c = resolve("", Build::Cpu, false, &l).unwrap();
        assert_eq!((c.variant.as_str(), c.origin, c.cli.is_some(), c.note.clone()), ("cpu", Origin::Bundled, true, None));
        assert_eq!(resolve("", Build::Vulkan, false, &l).unwrap().variant, "vulkan");
        assert!(resolve("", Build::Vulkan, false, &l).unwrap().cli.is_none(), "sd-cli fehlt im Vulkan-Ordner");
        assert_eq!(resolve("", Build::Vulkan, true, &l).unwrap().variant, "cpu", "Mit CPU starten");
        if cfg!(windows) {
            let x = resolve("", Build::Cuda, false, &l).unwrap();
            assert_eq!((x.variant.as_str(), x.origin), ("cuda12", Origin::Cuda));
        }
        // nur CPU-Build: Rückfall mit Hinweis
        let only_cpu: HashSet<PathBuf> = [app(CPU_DIR, server_name())].into_iter().collect();
        let f2 = |p: &Path| only_cpu.contains(p);
        let v = resolve("", Build::Vulkan, false, &lk(None, &f2, false)).unwrap();
        assert_eq!((v.variant.as_str(), v.note.clone()), ("cpu", Some(Note::NoVulkan)));
        if cfg!(windows) {
            assert_eq!(resolve("", Build::Cuda, false, &lk(None, &f2, false)).unwrap().note, Some(Note::NoCuda));
        }
        // nur Vulkan-Build: CPU rechnet mit --backend cpu
        let only_vk: HashSet<PathBuf> = [app(VULKAN_DIR, server_name())].into_iter().collect();
        let f3 = |p: &Path| only_vk.contains(p);
        let c = resolve("", Build::Cpu, false, &lk(None, &f3, false)).unwrap();
        assert_eq!((c.variant.as_str(), c.cpu_only), ("vulkan", true));
        // nichts: PATH, sonst nicht gefunden
        let none = |_: &Path| false;
        let p = resolve("", Build::Cpu, false, &lk(Some("/usr/bin/sd-server"), &none, false)).unwrap();
        assert_eq!((p.origin, p.cpu_only), (Origin::Path, true));
        let e = resolve("", Build::Cpu, false, &lk(None, &none, false)).unwrap_err();
        assert!(e.is_missing_component());
        assert!(matches!(resolve("", Build::Cpu, false, &lk(Some("/x/sd-server.cmd"), &none, false)), Err(ResolveError::Wrapper(_))));
        for e in [ResolveError::NotFound, ResolveError::OwnMissing("x".into()), ResolveError::Wrapper("y".into()), ResolveError::Relative("z".into())] {
            assert_ne!(e.text(crate::state::Lang::De), e.text(crate::state::Lang::En));
        }
        for n in [Note::NoVulkan, Note::NoCuda, Note::CudaDriver { status: DriverStatus::Missing, major: 12 }] {
            assert_ne!(n.text(crate::state::Lang::De), n.text(crate::state::Lang::En));
            assert!(n.fell_back());
        }
        // macOS: Metal
        let mac: HashSet<PathBuf> = [app(METAL_DIR, server_name())].into_iter().collect();
        let fm = |p: &Path| mac.contains(p);
        let m = resolve("", Build::Vulkan, false, &lk(None, &fm, true)).unwrap();
        assert_eq!((m.variant.as_str(), m.cpu_only), ("metal", false));
        assert!(resolve("", Build::Vulkan, true, &lk(None, &fm, true)).unwrap().cpu_only);
    }

    #[test]
    fn cuda_pack_for_images_checks_the_driver_and_a_second_root_counts() {
        // CUDA-Paket für Bilder in sdcpp\cuda; der Treiber entscheidet
        let files: HashSet<PathBuf> = [app(CPU_DIR, server_name()), app(PACK_DIR, server_name())].into_iter().collect();
        let f = |p: &Path| files.contains(p);
        let seen = Mutex::new(None);
        let old = gpu::DriverStatus::Old { have: gpu::DriverVersion::new(560, 0), recommended: gpu::DriverVersion::new(572, 61) };
        let drv = |d: &Path| {
            *seen.lock().unwrap() = Some(d.to_path_buf());
            (old, 12)
        };
        let l = Lookup { cuda_driver: &drv, ..lk(None, &f, false) };
        if cfg!(windows) {
            let p = resolve("", Build::Cuda, false, &l).unwrap();
            assert_eq!((p.variant.as_str(), p.origin, p.note.clone()), ("cuda", Origin::Cuda, Some(Note::CudaDriver { status: old, major: 12 })));
            assert!(!p.note.unwrap().fell_back(), "älterer Treiber: CUDA startet trotzdem");
            assert_eq!(seen.lock().unwrap().clone(), Some(PathBuf::from("/app").join(BUNDLE_DIR).join(PACK_DIR)));
            let missing = |_: &Path| (DriverStatus::Missing, 12);
            let p = resolve("", Build::Cuda, false, &Lookup { cuda_driver: &missing, ..lk(None, &f, false) }).unwrap();
            assert_eq!((p.variant.as_str(), p.note.clone()), ("cpu", Some(Note::CudaDriver { status: DriverStatus::Missing, major: 12 })), "ohne Treiber: CPU-Build");
            let ok = resolve("", Build::Cuda, false, &lk(None, &f, false)).unwrap();
            assert_eq!((ok.variant.as_str(), ok.note), ("cuda", None));
        }
        // installiert in den Datenordner (Linux/macOS): zweiter Ordner zählt, der erste hat Vorrang
        let data = PathBuf::from("/data").join(BUNDLE_DIR);
        let only_data: HashSet<PathBuf> = [data.join(VULKAN_DIR).join(server_name())].into_iter().collect();
        let fd = |p: &Path| only_data.contains(p);
        let l = Lookup { roots: vec![PathBuf::from("/app").join(BUNDLE_DIR), data.clone()], ..lk(None, &fd, false) };
        let p = resolve("", Build::Vulkan, false, &l).unwrap();
        assert_eq!((p.variant.as_str(), p.server.clone()), ("vulkan", data.join(VULKAN_DIR).join(server_name())));
    }

    #[test]
    fn installed_pack_and_runtime_path_read_the_disk() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-sdprog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let sd = d.join(BUNDLE_DIR);
        let pack = sd.join(PACK_DIR);
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::create_dir_all(sd.join(CPU_DIR)).unwrap();
        std::fs::write(sd.join(CPU_DIR).join(server_name()), b"x").unwrap();
        std::fs::write(sd.join(BUNDLE_INFO), br#"{"build":"master-1203-da1c031"}"#).unwrap();
        std::fs::write(pack.join(server_name()), b"x").unwrap();
        std::fs::write(pack.join(PACK_INFO), br#"{"format":1,"id":"cs-1","cuda_major":12,"cuda_version":"12.8","components":[{"name":"sdcpp","build":"master-1203-da1c031","cuda_major":12,"shared":false}]}"#).unwrap();
        let i = installed_in(std::slice::from_ref(&sd));
        assert!(i.pack.is_none(), "ohne Laufzeit-DLLs kein Paket");
        assert!(!i.base_missing());
        assert_eq!(i.build.as_deref(), Some("master-1203-da1c031"));
        for dll in gpu::runtime_dlls(12) {
            std::fs::write(pack.join(dll), b"MZ").unwrap();
        }
        let i = installed_in(std::slice::from_ref(&sd));
        assert_eq!(i.pack.as_ref().map(|p| (p.cuda_major, p.cuda_version.as_str())), Some((12, "12.8")));
        assert_eq!(i.variants, vec!["cpu".to_string(), "cuda".to_string()]);
        assert_eq!(cuda_of(&pack), Some((12, "12.8".to_string())));
        assert_eq!(cuda_of(&sd.join("cuda13")), Some((13, String::new())));
        // Paket bringt seine DLLs mit: kein zusätzlicher PATH
        assert_eq!(runtime_path(&pack.join(server_name())), None);
        assert_eq!(runtime_path(&sd.join(CPU_DIR).join(server_name())), None);
        // eigener cuda12-Build ohne DLLs: der gemeinsame cuda\ des CUDA-Pakets (#482), wenn die Hauptversion passt
        let own = sd.join("cuda12");
        std::fs::create_dir_all(&own).unwrap();
        assert_eq!(runtime_path(&own.join(server_name())), None, "kein CUDA-Paket installiert");
        std::fs::create_dir_all(d.join(gpu::SHARED_DIR)).unwrap();
        std::fs::write(d.join(gpu::SHARED_DIR).join(gpu::PACK_INFO), br#"{"cuda_major":12,"cuda_version":"12.4"}"#).unwrap();
        for dll in gpu::runtime_dlls(12) {
            std::fs::write(d.join(gpu::SHARED_DIR).join(dll), b"MZ").unwrap();
        }
        assert_eq!(runtime_path(&own.join(server_name())), Some(d.join(gpu::SHARED_DIR)));
        assert_eq!(runtime_path(&sd.join("cuda13").join(server_name())), None, "andere Hauptversion");
        assert!(installed_in(&[]).base_missing());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn required_flags_come_from_the_help_text() {
        let help = "Svr Options:\n  --listen-ip <string>   ip\n  --listen-port <int>\n  --api-key-file <file>\n  --no-media-view\n  --dgl-dir <path>\n  --output-dir <path>\n  --model-dir <path>\n";
        assert!(missing_flags(help).is_empty());
        assert_eq!(missing_flags("--listen-ip, --listen-port"), vec!["--api-key-file", "--no-media-view", "--dgl-dir", "--output-dir", "--model-dir"]);
    }
}
