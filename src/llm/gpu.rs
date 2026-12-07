//! GPU builds of the local AI components (#482): the build choice (CPU, Vulkan, CUDA), the layout of the CUDA pack with the
//! shared `cuda\` folder, the info file of the pack and the check of the NVIDIA driver (Windows, without admin rights).
//!
//! Layout next to `paneldeck.exe` (only Windows ships CUDA):
//!
//! ```text
//! cuda\                     shared CUDA runtime (cudart64_12.dll, cublas64_12.dll, cublasLt64_12.dll) + cuda-pack.json
//! llamacpp\cuda\            CUDA build of llama-server from the CUDA pack (finds the runtime via PATH = cuda\)
//! llamacpp\cuda12\, cuda13\ CUDA builds the user unpacked himself (as before 3.9.0; they take precedence)
//! sdcpp\cuda\               not filled by the pack yet (3.10.0, see [`Component`]); a CUDA build of stable-diffusion.cpp
//!                           unpacked there by the user needs its runtime DLLs next to it
//! ```
//!
//! One shared `cuda\` folder serves all components while their CUDA major version matches that of the pack; a component
//! with another major version keeps its runtime DLLs next to its own CUDA build ([`runtime_dir`], [`plan`]). Every
//! folder of a component whose name starts with `cuda` is left out of its content hash and is never touched by the
//! llama.cpp update (`app::update::llama::is_cuda`), so the pack survives updates of the small packages.
//!
//! No egui. The pack itself is built by `tools/cudapack.py` and installed by `app::update::cuda_pack`.

use crate::state::Lang;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Which build of a component runs (settings, `llm_servers[].llamacpp.build`). CPU by default (#482: small to large).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum Build {
    #[default]
    Cpu,
    Vulkan,
    /// NVIDIA CUDA (Windows only: the CUDA pack, or a CUDA build the user unpacked himself).
    Cuda,
}

impl Build {
    pub const ALL: [Build; 3] = [Build::Cpu, Build::Vulkan, Build::Cuda];

    pub fn as_str(self) -> &'static str {
        match self {
            Build::Cpu => "cpu",
            Build::Vulkan => "vulkan",
            Build::Cuda => "cuda",
        }
    }

    pub fn parse(s: &str) -> Option<Build> {
        Build::ALL.into_iter().find(|b| b.as_str() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Build::Cpu => "CPU",
            Build::Vulkan => "Vulkan",
            Build::Cuda => "CUDA",
        }
    }

    /// Can this build be chosen on this system? CUDA only under Windows (#482: CUDA packages are Windows only).
    pub fn offered(self) -> bool {
        self != Build::Cuda || cfg!(windows)
    }

    /// The build that really applies: CUDA becomes CPU where it is not offered (settings copied from Windows).
    pub fn effective(self) -> Build {
        if self.offered() { self } else { Build::Cpu }
    }
}

impl Serialize for Build {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

/// Tolerant: unknown values become CPU (the default).
impl<'de> Deserialize<'de> for Build {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Ok(v.as_str().and_then(Build::parse).unwrap_or_default())
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Layout

/// Shared folder of the CUDA runtime next to `paneldeck.exe`.
pub const SHARED_DIR: &str = "cuda";
/// Info file of the installed CUDA pack (in [`SHARED_DIR`]).
pub const PACK_INFO: &str = "cuda-pack.json";
/// Folder of the CUDA build of a component inside the component folder (`llamacpp\cuda\`). It starts with `cuda`, so the
/// updates of the component leave it alone.
pub const PACK_BUILD_DIR: &str = "cuda";

/// A component that can come as a CUDA build.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Component {
    LlamaCpp,
    // stable-diffusion.cpp (#483) is not a component of this pack: since 3.10.0 it has its own release asset, the CUDA pack
    // for images `paneldeck-<v>-cuda-pack-sd.zip` (decision 13: each pack stays below the 2 GiB limit of a GitHub asset),
    // with its own CUDA 12.8 runtime next to the build in `sdcpp\cuda\` and the info file `cuda-pack-sd.json`
    // (`tools/sdcpp.py cuda-build`, `crate::app::update::cuda_pack_sd`). `imagegen::program` checks the driver for it
    // ([`driver_needs`] knows CUDA 12.8) and uses the shared `cuda\` folder only for own builds without runtime DLLs.
}

impl Component {
    pub const ALL: [Component; 1] = [Component::LlamaCpp];

    /// Folder of the component next to `paneldeck.exe` (same as the `name` in `cuda-pack.json`).
    pub fn dir(self) -> &'static str {
        match self {
            Component::LlamaCpp => crate::llm::llamacpp::program::BUNDLE_DIR,
        }
    }

    pub fn parse(s: &str) -> Option<Component> {
        Component::ALL.into_iter().find(|c| c.dir() == s)
    }
}

/// Runtime DLLs of a CUDA major version that Paneldeck ships (nothing else from the CUDA toolkit).
pub fn runtime_dlls(major: u32) -> [String; 3] {
    [format!("cudart64_{major}.dll"), format!("cublas64_{major}.dll"), format!("cublasLt64_{major}.dll")]
}

/// Where the runtime of a component goes: the shared `cuda\` folder while its CUDA major matches the shared one, otherwise
/// next to its own CUDA build (`<component>\cuda\`, which the exe finds first).
pub fn runtime_dir(app: &Path, comp: Component, comp_major: u32, shared_major: Option<u32>) -> PathBuf {
    if shared_major == Some(comp_major) {
        app.join(SHARED_DIR)
    } else {
        app.join(comp.dir()).join(PACK_BUILD_DIR)
    }
}

/// Layout of a pack: the shared major version is that of the first component (llama.cpp); every component with the same
/// major shares `cuda\` (`true`), the others keep their runtime next to their build (`false`).
pub fn plan(majors: &[(Component, u32)]) -> (Option<u32>, Vec<(Component, bool)>) {
    let shared = majors.first().map(|(_, m)| *m);
    (shared, majors.iter().map(|(c, m)| (*c, Some(*m) == shared)).collect())
}

/// CUDA major version of a CUDA folder of a component: `cuda12` → 12, `cuda13` → 13; the pack folder `cuda` → the major of the
/// installed pack.
pub fn dir_major(name: &str, pack_major: Option<u32>) -> Option<u32> {
    let n = name.to_ascii_lowercase();
    let rest = n.strip_prefix("cuda")?;
    if rest.is_empty() {
        return pack_major;
    }
    rest.parse().ok().filter(|m| (9..100).contains(m))
}

/// Folder with CUDA runtime DLLs that a program in a CUDA folder needs on its `PATH`: the shared `cuda\` folder when the
/// program lies in `<app>\<component>\cuda*\` and the CUDA major of that folder matches the installed pack. `pack_major` =
/// [`PackInfo::cuda_major`] of the installed pack (`None` = no pack).
pub fn runtime_for_program(program: &Path, pack_major: Option<u32>) -> Option<PathBuf> {
    let dir = program.parent()?;
    let comp = dir.parent()?;
    let app = comp.parent()?;
    let comp_name = comp.file_name()?.to_string_lossy().to_string();
    Component::parse(&comp_name.to_ascii_lowercase())?;
    let major = dir_major(&dir.file_name()?.to_string_lossy(), pack_major)?;
    (Some(major) == pack_major).then(|| app.join(SHARED_DIR))
}

// ---------------------------------------------------------------------------------------------------------------
// Pack info

/// A component in the pack.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PackComponent {
    /// Folder of the component (`llamacpp`).
    pub name: String,
    /// Build of the component (`b12835`).
    pub build: String,
    pub cuda_major: u32,
    /// Runtime in the shared `cuda\` folder (otherwise next to the build).
    pub shared: bool,
}

/// `cuda\cuda-pack.json`, written by `tools/cudapack.py build` (read tolerantly).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PackInfo {
    pub format: u32,
    /// Identifier of the pack content (`cp-<hex>`), not the Paneldeck version.
    pub id: String,
    pub cuda_major: u32,
    /// CUDA version of the runtime (`12.4`).
    pub cuda_version: String,
    pub min_driver: Option<DriverVersion>,
    pub recommended_driver: Option<DriverVersion>,
    pub components: Vec<PackComponent>,
}

impl PackInfo {
    pub fn parse(text: &str) -> Option<PackInfo> {
        let v: Value = serde_json::from_str(crate::state::strip_bom(text)).ok()?;
        let o = v.as_object()?;
        let cuda_major = o.get("cuda_major").and_then(Value::as_u64).and_then(|m| u32::try_from(m).ok()).filter(|m| (9..100).contains(m))?;
        let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let components = o
            .get("components")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|c| {
                        let name = c.get("name")?.as_str()?.to_string();
                        Component::parse(&name)?;
                        Some(PackComponent {
                            name,
                            build: c.get("build").and_then(Value::as_str).unwrap_or("").to_string(),
                            cuda_major: c.get("cuda_major").and_then(Value::as_u64).and_then(|m| u32::try_from(m).ok()).unwrap_or(cuda_major),
                            shared: c.get("shared").and_then(Value::as_bool).unwrap_or(true),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(PackInfo {
            format: o.get("format").and_then(Value::as_u64).unwrap_or(1) as u32,
            id: s("id"),
            cuda_major,
            cuda_version: s("cuda_version"),
            min_driver: DriverVersion::parse(&s("min_driver_windows")),
            recommended_driver: DriverVersion::parse(&s("recommended_driver_windows")),
            components,
        })
    }

    /// Driver versions this pack needs: its own, else the known ones of its CUDA major ([`driver_needs`]).
    pub fn needs(&self) -> (DriverVersion, DriverVersion) {
        let (min, rec) = driver_needs(self.cuda_major, &self.cuda_version);
        (self.min_driver.unwrap_or(min), self.recommended_driver.unwrap_or(rec))
    }

    pub fn component(&self, c: Component) -> Option<&PackComponent> {
        self.components.iter().find(|x| x.name == c.dir())
    }
}

/// Installed pack next to `paneldeck.exe` (`None` = none or unreadable). Reads the disk.
pub fn installed_pack(app: &Path) -> Option<PackInfo> {
    let text = std::fs::read_to_string(app.join(SHARED_DIR).join(PACK_INFO)).ok()?;
    let p = PackInfo::parse(&text)?;
    // Only a pack whose runtime is really there counts.
    runtime_dlls(p.cuda_major).iter().all(|d| app.join(SHARED_DIR).join(d).is_file()).then_some(p)
}

// ---------------------------------------------------------------------------------------------------------------
// NVIDIA driver

/// NVIDIA driver version as shown by NVIDIA (`551.61`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DriverVersion {
    pub major: u32,
    pub minor: u32,
}

impl DriverVersion {
    pub const fn new(major: u32, minor: u32) -> DriverVersion {
        DriverVersion { major, minor }
    }

    /// `551.61` (also `551.6` = 551.60 is not accepted: NVIDIA always writes two digits).
    pub fn parse(s: &str) -> Option<DriverVersion> {
        let (a, b) = s.trim().split_once('.')?;
        if b.len() != 2 || a.is_empty() || a.len() > 4 {
            return None;
        }
        Some(DriverVersion { major: a.parse().ok()?, minor: b.parse().ok()? })
    }

    /// From the file version of an NVIDIA driver DLL: the last five digits of the third and fourth part are the driver
    /// version (`32.0.15.6094` → `560.94`, `31.0.15.5161` → `551.61`).
    pub fn from_file_version(v: [u16; 4]) -> Option<DriverVersion> {
        let n = u32::from(v[2] % 10) * 10_000 + u32::from(v[3]);
        if v[3] > 9999 || n < 10_000 {
            return None;
        }
        Some(DriverVersion { major: n / 100, minor: n % 100 })
    }
}

impl std::fmt::Display for DriverVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{:02}", self.major, self.minor)
    }
}

/// Windows driver versions for a CUDA major version (NVIDIA CUDA release notes): minimum for the minor version
/// compatibility of the major (below: CUDA does not start) and the version of the toolkit release (below: works for most
/// GPUs, but not where the GPU needs PTX code compiled by the driver, e.g. GPUs newer than the build).
pub fn driver_needs(major: u32, version: &str) -> (DriverVersion, DriverVersion) {
    match (major, version) {
        (12, "12.4") => (DriverVersion::new(527, 41), DriverVersion::new(551, 61)),
        // CUDA pack for images (#483): stable-diffusion.cpp is built with CUDA 12.8
        (12, "12.8") => (DriverVersion::new(527, 41), DriverVersion::new(572, 61)),
        (12, _) => (DriverVersion::new(527, 41), DriverVersion::new(527, 41)),
        (13, _) => (DriverVersion::new(580, 0), DriverVersion::new(580, 0)),
        // unknown major: only that a driver is there
        _ => (DriverVersion::new(0, 0), DriverVersion::new(0, 0)),
    }
}

/// Result of the driver check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverStatus {
    /// Not Windows (no CUDA pack, nothing checked).
    NotWindows,
    /// No `nvcuda.dll`: no NVIDIA driver (or no NVIDIA GPU).
    Missing,
    /// `nvcuda.dll` is there, but its version could not be read: try anyway.
    Unknown,
    /// Older than the minimum of the CUDA major: CUDA does not start.
    TooOld { have: DriverVersion, need: DriverVersion },
    /// New enough to start, older than the toolkit release of the build: may fail on newer GPUs.
    Old { have: DriverVersion, recommended: DriverVersion },
    Ok { have: DriverVersion },
}

impl DriverStatus {
    /// Is it worth starting the CUDA build? (otherwise the start falls back to CPU)
    pub fn usable(self) -> bool {
        matches!(self, DriverStatus::Unknown | DriverStatus::Old { .. } | DriverStatus::Ok { .. })
    }

    /// Text for settings and the start log; `major` = CUDA major version the build needs.
    pub fn text(self, lang: Lang, major: u32) -> String {
        match (self, lang) {
            (DriverStatus::NotWindows, _) => lang.t("CUDA gibt es in Paneldeck nur unter Windows.", "CUDA is only available in Paneldeck under Windows.").into(),
            (DriverStatus::Missing, Lang::De) => format!("Kein NVIDIA-Treiber gefunden (nvcuda.dll fehlt) – CUDA {major} braucht eine NVIDIA-Grafikkarte mit aktuellem Treiber."),
            (DriverStatus::Missing, Lang::En) => format!("No NVIDIA driver found (nvcuda.dll is missing) – CUDA {major} needs an NVIDIA graphics card with a current driver."),
            (DriverStatus::Unknown, Lang::De) => "NVIDIA-Treiber gefunden, seine Version ließ sich nicht lesen.".into(),
            (DriverStatus::Unknown, Lang::En) => "NVIDIA driver found, its version could not be read.".into(),
            (DriverStatus::TooOld { have, need }, Lang::De) => format!("Der NVIDIA-Treiber {have} ist zu alt für CUDA {major} (mindestens {need}) – bitte den Treiber aktualisieren."),
            (DriverStatus::TooOld { have, need }, Lang::En) => format!("The NVIDIA driver {have} is too old for CUDA {major} (at least {need}) – please update the driver."),
            (DriverStatus::Old { have, recommended }, Lang::De) => format!("NVIDIA-Treiber {have}: CUDA {major} startet, neuere Grafikkarten brauchen aber mindestens {recommended} – bei Problemen den Treiber aktualisieren."),
            (DriverStatus::Old { have, recommended }, Lang::En) => format!("NVIDIA driver {have}: CUDA {major} starts, but newer graphics cards need at least {recommended} – update the driver if there are problems."),
            (DriverStatus::Ok { have }, Lang::De) => format!("NVIDIA-Treiber {have} (passt zu CUDA {major})"),
            (DriverStatus::Ok { have }, Lang::En) => format!("NVIDIA driver {have} (fits CUDA {major})"),
        }
    }
}

/// What the driver check reads (fakes in tests).
pub struct DriverProbe<'a> {
    pub windows: bool,
    /// Path of `nvcuda.dll` (`None` = system folder unknown).
    pub nvcuda: Option<PathBuf>,
    pub is_file: &'a dyn Fn(&Path) -> bool,
    pub file_version: &'a dyn Fn(&Path) -> Option<[u16; 4]>,
}

/// Check the NVIDIA driver against the needs of a CUDA build (`min`, `recommended`).
pub fn check_driver(p: &DriverProbe, min: DriverVersion, recommended: DriverVersion) -> DriverStatus {
    if !p.windows {
        return DriverStatus::NotWindows;
    }
    let Some(dll) = p.nvcuda.as_ref().filter(|d| (p.is_file)(d)) else { return DriverStatus::Missing };
    let Some(have) = (p.file_version)(dll).and_then(DriverVersion::from_file_version) else { return DriverStatus::Unknown };
    if have < min {
        DriverStatus::TooOld { have, need: min }
    } else if have < recommended {
        DriverStatus::Old { have, recommended }
    } else {
        DriverStatus::Ok { have }
    }
}

/// `%SystemRoot%\System32\nvcuda.dll` (the CUDA driver library that every NVIDIA driver puts there).
fn system_nvcuda() -> Option<PathBuf> {
    let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir"))?;
    let root = PathBuf::from(root);
    root.is_absolute().then(|| root.join("System32").join("nvcuda.dll"))
}

/// Driver check of this computer for a CUDA major version (cached for 30 s; reads one file version, loads nothing).
pub fn system_driver(major: u32, version: &str) -> DriverStatus {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static C: Mutex<Option<(Instant, u32, String, DriverStatus)>> = Mutex::new(None);
    let mut g = C.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, m, v, s)) = g.as_ref() {
        if *m == major && v == version && t.elapsed() < Duration::from_secs(30) {
            return *s;
        }
    }
    let is_file = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file());
    let fv = |p: &Path| crate::platform::fs::file_version(p);
    let probe = DriverProbe { windows: cfg!(windows), nvcuda: system_nvcuda(), is_file: &is_file, file_version: &fv };
    let (min, rec) = driver_needs(major, version);
    let s = check_driver(&probe, min, rec);
    *g = Some((Instant::now(), major, version.to_string(), s));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_choice_defaults_to_cpu_and_reads_tolerantly() {
        assert_eq!(Build::default(), Build::Cpu);
        for b in Build::ALL {
            assert_eq!(Build::parse(b.as_str()), Some(b));
            assert_eq!(serde_json::to_string(&b).unwrap(), format!("\"{}\"", b.as_str()));
            assert_eq!(serde_json::from_str::<Build>(&serde_json::to_string(&b).unwrap()).unwrap(), b);
        }
        for bad in ["\"rocm\"", "\"CUDA\"", "42", "null", "{}"] {
            assert_eq!(serde_json::from_str::<Build>(bad).unwrap(), Build::Cpu, "{bad}");
        }
        assert!(Build::Cpu.offered() && Build::Vulkan.offered());
        assert_eq!(Build::Cuda.offered(), cfg!(windows), "CUDA only under Windows");
        assert_eq!(Build::Cuda.effective(), if cfg!(windows) { Build::Cuda } else { Build::Cpu });
        assert_eq!(Build::Vulkan.effective(), Build::Vulkan);
    }

    #[test]
    fn layout_shares_the_cuda_folder_while_the_major_matches() {
        let app = Path::new("/app");
        assert_eq!(runtime_dir(app, Component::LlamaCpp, 12, Some(12)), app.join("cuda"));
        assert_eq!(runtime_dir(app, Component::LlamaCpp, 13, Some(12)), app.join("llamacpp").join("cuda"), "other major: next to the build");
        assert_eq!(runtime_dir(app, Component::LlamaCpp, 12, None), app.join("llamacpp").join("cuda"));
        // one component: shared
        assert_eq!(plan(&[(Component::LlamaCpp, 12)]), (Some(12), vec![(Component::LlamaCpp, true)]));
        // two with the same major share, another major does not (stands in for a second component such as sd.cpp)
        let (shared, v) = plan(&[(Component::LlamaCpp, 12), (Component::LlamaCpp, 12), (Component::LlamaCpp, 13)]);
        assert_eq!(shared, Some(12));
        assert_eq!(v.iter().map(|(_, s)| *s).collect::<Vec<_>>(), vec![true, true, false]);
        assert_eq!(plan(&[]), (None, vec![]));
        assert_eq!(runtime_dlls(12), ["cudart64_12.dll".to_string(), "cublas64_12.dll".into(), "cublasLt64_12.dll".into()]);
        assert_eq!(Component::parse("llamacpp"), Some(Component::LlamaCpp));
        assert_eq!(Component::parse("cuda"), None);
    }

    #[test]
    fn cuda_folder_majors_and_runtime_path() {
        assert_eq!(dir_major("cuda12", None), Some(12));
        assert_eq!(dir_major("CUDA13", Some(12)), Some(13));
        assert_eq!(dir_major("cuda", Some(12)), Some(12), "pack folder: major of the pack");
        assert_eq!(dir_major("cuda", None), None);
        for bad in ["cpu", "vulkan", "cudax", "cuda1", "cuda999", "cu12"] {
            assert_eq!(dir_major(bad, Some(12)), None, "{bad}");
        }
        let app = PathBuf::from("/app");
        let exe = |d: &str| app.join("llamacpp").join(d).join("llama-server.exe");
        assert_eq!(runtime_for_program(&exe("cuda"), Some(12)), Some(app.join("cuda")));
        assert_eq!(runtime_for_program(&exe("cuda12"), Some(12)), Some(app.join("cuda")), "own CUDA 12 build uses the shared runtime too");
        assert_eq!(runtime_for_program(&exe("cuda13"), Some(12)), None, "other major: own DLLs only");
        assert_eq!(runtime_for_program(&exe("cuda"), None), None, "no pack");
        assert_eq!(runtime_for_program(&exe("cpu"), Some(12)), None);
        assert_eq!(runtime_for_program(&exe("vulkan"), Some(12)), None);
        assert_eq!(runtime_for_program(&app.join("other").join("cuda").join("llama-server.exe"), Some(12)), None, "only folders of a component");
        assert_eq!(runtime_for_program(Path::new("llama-server.exe"), Some(12)), None);
    }

    #[test]
    fn pack_info_is_read_tolerantly() {
        let t = "\u{feff}{\"format\":1,\"id\":\"cp-1234\",\"cuda_major\":12,\"cuda_version\":\"12.4\",\"min_driver_windows\":\"527.41\",\"recommended_driver_windows\":\"551.61\",\"components\":[{\"name\":\"llamacpp\",\"build\":\"b12835\",\"cuda_major\":12,\"shared\":true},{\"name\":\"evil\"}]}";
        let p = PackInfo::parse(t).unwrap();
        assert_eq!((p.cuda_major, p.cuda_version.as_str(), p.id.as_str()), (12, "12.4", "cp-1234"));
        assert_eq!(p.needs(), (DriverVersion::new(527, 41), DriverVersion::new(551, 61)));
        assert_eq!(p.components.len(), 1, "unknown components are dropped");
        assert_eq!(p.component(Component::LlamaCpp).map(|c| c.build.as_str()), Some("b12835"));
        // missing driver fields: the known values of the major
        let q = PackInfo::parse("{\"cuda_major\":12,\"cuda_version\":\"12.4\"}").unwrap();
        assert_eq!(q.needs(), (DriverVersion::new(527, 41), DriverVersion::new(551, 61)));
        for bad in ["", "[]", "{}", "{\"cuda_major\":\"12\"}", "{\"cuda_major\":1}", "not json"] {
            assert!(PackInfo::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn installed_pack_needs_its_runtime() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-gpu-pack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("cuda")).unwrap();
        assert!(installed_pack(&d).is_none());
        std::fs::write(d.join("cuda").join(PACK_INFO), "{\"cuda_major\":12,\"cuda_version\":\"12.4\"}").unwrap();
        assert!(installed_pack(&d).is_none(), "info without DLLs is no pack");
        for f in runtime_dlls(12) {
            std::fs::write(d.join("cuda").join(f), b"MZ").unwrap();
        }
        assert_eq!(installed_pack(&d).map(|p| p.cuda_major), Some(12));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn driver_versions_are_parsed() {
        assert_eq!(DriverVersion::from_file_version([32, 0, 15, 6094]), Some(DriverVersion::new(560, 94)));
        assert_eq!(DriverVersion::from_file_version([31, 0, 15, 5161]), Some(DriverVersion::new(551, 61)));
        assert_eq!(DriverVersion::from_file_version([31, 0, 15, 2741]), Some(DriverVersion::new(527, 41)));
        assert_eq!(DriverVersion::from_file_version([30, 0, 14, 7141]), Some(DriverVersion::new(471, 41)));
        assert_eq!(DriverVersion::from_file_version([1, 0, 0, 0]), None);
        assert_eq!(DriverVersion::from_file_version([32, 0, 15, 65535]), None);
        assert_eq!(DriverVersion::parse("551.61"), Some(DriverVersion::new(551, 61)));
        assert_eq!(DriverVersion::parse(" 580.00 "), Some(DriverVersion::new(580, 0)));
        for bad in ["", "551", "551.6", "551.611", "a.bc", ".61", "12345.00"] {
            assert_eq!(DriverVersion::parse(bad), None, "{bad}");
        }
        assert_eq!(DriverVersion::new(551, 61).to_string(), "551.61");
        assert_eq!(DriverVersion::new(580, 0).to_string(), "580.00");
        assert!(DriverVersion::new(551, 61) > DriverVersion::new(527, 41) && DriverVersion::new(560, 0) > DriverVersion::new(551, 99));
    }

    #[test]
    fn driver_check_with_fakes() {
        let dll = PathBuf::from(r"C:\Windows\System32\nvcuda.dll");
        let yes = |_: &Path| true;
        let no = |_: &Path| false;
        let v = |fv: Option<[u16; 4]>| move |_: &Path| fv;
        let (min, rec) = driver_needs(12, "12.4");
        let new = v(Some([32, 0, 15, 6094]));
        let mid = v(Some([31, 0, 15, 3667]));
        let old = v(Some([31, 0, 15, 2650]));
        let none = v(None);
        fn st(windows: bool, nvcuda: Option<PathBuf>, is_file: &dyn Fn(&Path) -> bool, fv: &dyn Fn(&Path) -> Option<[u16; 4]>) -> DriverStatus {
            let (min, rec) = driver_needs(12, "12.4");
            check_driver(&DriverProbe { windows, nvcuda, is_file, file_version: fv }, min, rec)
        }
        let d = || Some(dll.clone());
        assert_eq!(st(false, d(), &yes, &new), DriverStatus::NotWindows);
        assert_eq!(st(true, d(), &no, &new), DriverStatus::Missing);
        assert_eq!(st(true, None, &yes, &new), DriverStatus::Missing, "no system folder");
        assert_eq!(st(true, d(), &yes, &none), DriverStatus::Unknown);
        assert_eq!(st(true, d(), &yes, &old), DriverStatus::TooOld { have: DriverVersion::new(526, 50), need: min });
        assert_eq!(st(true, d(), &yes, &mid), DriverStatus::Old { have: DriverVersion::new(536, 67), recommended: rec });
        assert_eq!(st(true, d(), &yes, &new), DriverStatus::Ok { have: DriverVersion::new(560, 94) });
        // only a usable driver starts the CUDA build
        assert!(!DriverStatus::Missing.usable() && !DriverStatus::NotWindows.usable());
        assert!(!DriverStatus::TooOld { have: DriverVersion::new(526, 50), need: min }.usable());
        assert!(DriverStatus::Unknown.usable() && DriverStatus::Ok { have: rec }.usable() && DriverStatus::Old { have: min, recommended: rec }.usable());
        // texts in both languages, the missing/too old cases say what to do
        for s in [DriverStatus::NotWindows, DriverStatus::Missing, DriverStatus::Unknown, DriverStatus::TooOld { have: min, need: rec }, DriverStatus::Old { have: min, recommended: rec }, DriverStatus::Ok { have: rec }] {
            assert_ne!(s.text(Lang::De, 12), s.text(Lang::En, 12), "{s:?}");
        }
        assert!(DriverStatus::Missing.text(Lang::En, 12).contains("nvcuda.dll"));
        assert!(DriverStatus::TooOld { have: DriverVersion::new(526, 50), need: min }.text(Lang::En, 12).contains("too old for CUDA 12"));
        // the known needs
        assert_eq!(driver_needs(12, "12.6"), (DriverVersion::new(527, 41), DriverVersion::new(527, 41)));
        // CUDA pack for images (#483): CUDA 12.8 of stable-diffusion.cpp
        assert_eq!(driver_needs(12, "12.8"), (DriverVersion::new(527, 41), DriverVersion::new(572, 61)));
        assert_eq!(driver_needs(13, "13.5").0, DriverVersion::new(580, 0));
    }
}
