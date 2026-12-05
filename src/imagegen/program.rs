//! Wo kommen `sd-server` und `sd-cli` her (#483)? Reihenfolge wie bei llama.cpp (#404): eigener Pfad (sd-server; sd-cli
//! daneben) > mitgelieferte Komponente neben `paneldeck.exe` (`sdcpp\cpu`, `sdcpp\vulkan`; CUDA: selbst ausgepackte
//! Builds samt Laufzeit-DLLs in `sdcpp\cuda13`/`cuda12`/`cuda`; macOS: `sdcpp/metal`) > PATH. Die Komponente liegt im
//! Full-Installer und im Full-ZIP (`tools/sdcpp.py`, Stufe `sdcpp` von `tools/release.sh`); das CUDA-Paket (#482) enthält
//! stable-diffusion.cpp in 3.10.0 noch nicht (`llm::gpu::Component`).
//! Build-Wahl wie bei llama.cpp (#482): CPU ist der Standard; fehlt der gewählte Vulkan- bzw. CUDA-Build, startet der
//! CPU-Build mit Hinweis ([`Note`]). Gibt es nur einen GPU-Build, rechnet er mit `--backend cpu`.
//!
//! Was das Programm kann, steht in `--help`; es wird je Programmdatei (Pfad, Größe, Änderungszeit) zwischengespeichert.
//!
//! Kommt stable-diffusion.cpp ins CUDA-Paket: Prüfung des NVIDIA-Treibers und `PATH` auf den gemeinsamen Ordner `cuda\`
//! des Pakets wie in `llm::llamacpp::program` ergänzen.

use super::settings::Build;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Ordner der Komponente neben `paneldeck.exe`.
pub const BUNDLE_DIR: &str = "sdcpp";
pub const CPU_DIR: &str = "cpu";
pub const VULKAN_DIR: &str = "vulkan";
pub const METAL_DIR: &str = "metal";
/// CUDA-Ordner in der Reihenfolge der Suche: erst selbst gefüllte, dann der des CUDA-Pakets (#482).
pub const CUDA_SEARCH: [&str; 3] = ["cuda13", "cuda12", "cuda"];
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

/// Warum ein anderer Build als gewählt startet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    NoVulkan,
    NoCuda,
}

impl Note {
    pub fn text(&self, lang: crate::state::Lang) -> String {
        let cpu = lang.t("Paneldeck startet stattdessen den CPU-Build.", "Paneldeck starts the CPU build instead.");
        match self {
            Note::NoVulkan => format!("{} {cpu}", lang.t("Der Vulkan-Build von stable-diffusion.cpp ist nicht installiert (Komponente „stable-diffusion.cpp“).", "The Vulkan build of stable-diffusion.cpp is not installed (component “stable-diffusion.cpp”).")),
            Note::NoCuda => format!(
                "{} {cpu}",
                lang.t(
                    "Kein CUDA-Build von stable-diffusion.cpp gefunden: einen CUDA-Build samt Laufzeit-DLLs in den Ordner sdcpp\\cuda12 neben Paneldeck auspacken (das CUDA-Paket enthält stable-diffusion.cpp noch nicht).",
                    "No CUDA build of stable-diffusion.cpp found: unpack a CUDA build including its runtime DLLs into the folder sdcpp\\cuda12 next to Paneldeck (the CUDA pack does not contain stable-diffusion.cpp yet).",
                )
            ),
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
    /// Ordner von `paneldeck.exe` (`None` = keine Komponente).
    pub exe_dir: Option<PathBuf>,
    /// `sd-server` im PATH (schon gesucht).
    pub path_hit: Option<PathBuf>,
    pub is_file: &'a dyn Fn(&Path) -> bool,
    /// macOS: Metal-Build statt der Build-Wahl.
    pub macos: bool,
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
    let bundled = |sub: &str| lk.exe_dir.as_ref().map(|d| d.join(BUNDLE_DIR).join(sub).join(server_name())).filter(|p| (lk.is_file)(p));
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
                    Some((d, p)) => return Ok(mk(p, Origin::Cuda, d, false, None)),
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

/// Echte Suche dieses Rechners.
pub fn resolve_system(own: &str, build: Build, force_cpu: bool) -> Result<Program, ResolveError> {
    let is_file = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0);
    let lk = Lookup { exe_dir: crate::llm::llamacpp::program::exe_dir(), path_hit: find_in_path(), is_file: &is_file, macos: cfg!(target_os = "macos") };
    resolve(own, build, force_cpu, &lk)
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
    let t = crate::llm::llamacpp::program::run_capture(p, &["--help"], Duration::from_secs(30)).ok().filter(|t| t.contains("--"))?;
    let mut g = C.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|(s, _)| s.0 != st.0);
    g.push((st, t.clone()));
    Some(t)
}

/// Version aus `--version` (erste nicht leere Zeile, gekürzt).
pub fn version(p: &Path) -> Option<String> {
    let t = crate::llm::llamacpp::program::run_capture(p, &["--version"], Duration::from_secs(15)).ok()?;
    t.lines().map(str::trim).find(|l| !l.is_empty()).map(|l| l.chars().take(120).collect())
}

/// Was neben `paneldeck.exe` liegt (für die Anzeige in den Einstellungen).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Installed {
    /// Vorhandene Varianten (`cpu`, `vulkan`, `cuda12`, `cuda`, `metal`).
    pub variants: Vec<String>,
    /// Build der Komponente (aus `sdcpp.json`).
    pub build: Option<String>,
}

pub fn installed() -> Installed {
    let Some(d) = crate::llm::llamacpp::program::exe_dir().map(|d| d.join(BUNDLE_DIR)) else { return Installed::default() };
    let variants = [CPU_DIR, VULKAN_DIR, METAL_DIR].into_iter().chain(CUDA_SEARCH).filter(|v| d.join(v).join(server_name()).is_file()).map(str::to_string).collect();
    let build = std::fs::read_to_string(d.join(BUNDLE_INFO)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(crate::state::strip_bom(&t)).ok()).and_then(|v| v["build"].as_str().map(str::to_string));
    Installed { variants, build }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn app(sub: &str, name: &str) -> PathBuf {
        PathBuf::from("/app").join(BUNDLE_DIR).join(sub).join(name)
    }

    fn lk<'a>(path: Option<&str>, f: &'a dyn Fn(&Path) -> bool, macos: bool) -> Lookup<'a> {
        Lookup { exe_dir: Some(PathBuf::from("/app")), path_hit: path.map(PathBuf::from), is_file: f, macos }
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
        for n in [Note::NoVulkan, Note::NoCuda] {
            assert_ne!(n.text(crate::state::Lang::De), n.text(crate::state::Lang::En));
        }
        // macOS: Metal
        let mac: HashSet<PathBuf> = [app(METAL_DIR, server_name())].into_iter().collect();
        let fm = |p: &Path| mac.contains(p);
        let m = resolve("", Build::Vulkan, false, &lk(None, &fm, true)).unwrap();
        assert_eq!((m.variant.as_str(), m.cpu_only), ("metal", false));
        assert!(resolve("", Build::Vulkan, true, &lk(None, &fm, true)).unwrap().cpu_only);
    }

    #[test]
    fn required_flags_come_from_the_help_text() {
        let help = "Svr Options:\n  --listen-ip <string>   ip\n  --listen-port <int>\n  --api-key-file <file>\n  --no-media-view\n  --dgl-dir <path>\n  --output-dir <path>\n  --model-dir <path>\n";
        assert!(missing_flags(help).is_empty());
        assert_eq!(missing_flags("--listen-ip, --listen-port"), vec!["--api-key-file", "--no-media-view", "--dgl-dir", "--output-dir", "--model-dir"]);
    }
}
