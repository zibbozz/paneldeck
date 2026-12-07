//! CUDA pack for images (#483, decision 13, Windows only): the CUDA build of the pinned stable-diffusion.cpp (sd-server,
//! sd-cli, its DLLs) plus only its CUDA 12.8 runtime DLLs (cudart, cublas, cublasLt from `cudart-sd-bin-win-cu12-x64.zip`).
//! A release asset of its own, `paneldeck-<v>-cuda-pack-sd.zip` (about 1 GB), apart from the CUDA pack of llama.cpp
//! (`super::cuda_pack`): together they would exceed the 2 GiB limit of a GitHub asset. The button “Install CUDA for images”
//! (Local AI → Images, Settings → Image generation) loads it from the release of the running version on a click and checks
//! it against `SHA256SUMS.txt`, like “Install CUDA pack”.
//!
//! ZIP layout (`tools/sdcpp.py cuda-build`/`cuda-zip`): `paneldeck-<v>-cuda-pack-sd/sdcpp/cuda/` with the build, the runtime
//! DLLs next to it, `LICENSES.txt` and `cuda-pack-sd.json` (CUDA major/version, driver needs). It is unpacked to
//! `sdcpp\cuda.new\`, checked (info file, sd-server, runtime DLLs of its major), then swapped with `sdcpp\cuda\`; own
//! builds in `sdcpp\cuda12`/`cuda13` stay untouched. `super::sdcpp::recover` cleans up after an abort. The driver check
//! and the start fall back to the CPU build as for llama.cpp (`imagegen::program`).

use super::http;
use super::pack;
use super::release;
use super::sdcpp::Job;
use super::version::Version;
use crate::imagegen::program;
use crate::llm::gpu;
use crate::state::Lang;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Largest pack Paneldeck downloads (GitHub allows 2 GiB per asset).
pub const MAX_ZIP: u64 = 2 * 1024 * 1024 * 1024;
/// At most this much unpacked (build about 540 MB, runtime about 750 MB).
pub const MAX_UNPACKED: u64 = 3 * 1024 * 1024 * 1024;
pub const MAX_ENTRIES: u64 = 500;

/// Name of the release asset.
pub fn zip_name(v: &Version) -> String {
    format!("paneldeck-{v}-cuda-pack-sd.zip")
}

/// Folder of the pack in the ZIP.
fn zip_prefix(v: &Version) -> String {
    format!("paneldeck-{v}-cuda-pack-sd/{}/{}/", program::BUNDLE_DIR, program::PACK_DIR)
}

/// Check an unpacked pack folder: `cuda-pack-sd.json` readable, sd-server and the runtime DLLs of its major there.
pub fn verify_unpacked(dir: &Path) -> Result<gpu::PackInfo, String> {
    let text = std::fs::read_to_string(dir.join(program::PACK_INFO)).map_err(|_| format!("CUDA pack for images: {} missing", program::PACK_INFO))?;
    let info = gpu::PackInfo::parse(&text).ok_or_else(|| format!("CUDA pack for images: {} unreadable", program::PACK_INFO))?;
    for f in [program::server_name().to_string(), program::cli_name().to_string()].into_iter().chain(gpu::runtime_dlls(info.cuda_major)) {
        if !dir.join(&f).is_file() {
            return Err(format!("CUDA pack for images: {f} missing"));
        }
    }
    Ok(info)
}

/// Install the pack from the downloaded ZIP into `root` (`…\sdcpp`): checksum, unpack next to the old one, check, swap.
/// Returns the number of files. Running sd-servers are stopped by [`install_guarded`].
pub fn install(root: &Path, zip_file: &Path, zip_sha: &[u8; 32], v: &Version) -> Result<usize, String> {
    let _g = pack::swap_lock();
    let file = pack::open_verified(zip_file, zip_sha).map_err(|e| format!("CUDA pack for images: {e}"))?;
    let src = super::zip::FileSource::new(file).map_err(|e| e.to_string())?;
    let prefix = zip_prefix(v);
    let size = super::zip::tree_size(&src, &prefix, &|_| false).map_err(|e| format!("CUDA pack for images: {e}"))?.1;
    std::fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
    pack::ensure_space(root, size.min(MAX_UNPACKED).saturating_add(64 << 20)).map_err(|e| format!("CUDA pack for images: {e}"))?;
    let cur = root.join(program::PACK_DIR);
    let new = pack::sibling(&cur, "new");
    let _ = std::fs::remove_dir_all(&new);
    let res = (|| {
        std::fs::create_dir_all(&new).map_err(|e| e.to_string())?;
        let n = super::zip::extract_tree_filtered(&src, &prefix, &new, MAX_UNPACKED, MAX_ENTRIES, &|_| false).map_err(|e| format!("CUDA pack for images: {e}"))?;
        verify_unpacked(&new)?;
        Ok(n)
    })();
    drop(src);
    let n = match res {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&new);
            return Err(e);
        }
    };
    if let Err(e) = pack::swap_dirs(root, &[PathBuf::from(program::PACK_DIR)], "CUDA pack for images") {
        let _ = std::fs::remove_dir_all(&new);
        return Err(e);
    }
    // a server stopped just now may still hold files of the old state: cleaning up may fail (next start)
    let _ = std::fs::remove_dir_all(pack::sibling(&cur, "old"));
    Ok(n)
}

/// Like [`install`]; before that the sd-servers stop (and Paneldeck waits for their end); no new ones start meanwhile.
pub fn install_guarded(root: &Path, zip_file: &Path, zip_sha: &[u8; 32], v: &Version) -> Result<usize, String> {
    let m = crate::imagegen::server::manager();
    m.hold_starts(true);
    if m.unload_now(crate::llm::llamacpp::manager::StopReason::Settings) > 0 {
        m.wait_all_stopped(std::time::Duration::from_secs(10));
    }
    let r = install(root, zip_file, zip_sha, v);
    m.hold_starts(false);
    r
}

/// Load the pack from the release of version `v` and install it. `dl_root` = folder of the downloads.
#[allow(clippy::too_many_arguments)]
fn fetch_and_install(t: &dyn http::Transport, v: &Version, dl_root: &Path, lang: Lang, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, Option<u64>), swap: &dyn Fn(&Path, &[u8; 32]) -> Result<usize, String>) -> Result<usize, String> {
    let name = zip_name(v);
    let base = format!("{}v{v}/", release::DOWNLOAD_PREFIX);
    let text = http::fetch_bytes(t, &format!("{base}{}", release::SUMS_NAME), "application/octet-stream", release::MAX_SUMS, cancel).map_err(|e| match e {
        http::FetchError::Status(404) => format!("{} ({v})", lang.t("Für diese Version gibt es kein Release mit CUDA-Paket für Bilder", "There is no release with a CUDA pack for images for this version")),
        e => format!("{} ({}): {}", lang.t("Prüfsummen-Datei nicht geladen", "Could not load the checksum file"), release::SUMS_NAME, e.text(lang)),
    })?;
    let sums = release::parse_sums(&String::from_utf8_lossy(&text));
    let zip = release::expected_hash(&sums, &name).ok_or_else(|| format!("{} ({name})", lang.t("Dieses Release hat kein CUDA-Paket für Bilder (Release vor 3.10.0?)", "This release has no CUDA pack for images (release before 3.10.0?)")))?;
    let dir = super::fresh_download_dir(dl_root).map_err(|e| format!("{} ({}: {e})", lang.t("Download konnte nicht gespeichert werden", "Could not save the download"), dl_root.display()))?;
    let path = dir.join(&name);
    // ZIP (≈ 1 GB); the unpacked pack (≈ 1.3 GB, on the drive of Paneldeck) is checked again there
    if let Err(e) = pack::ensure_space(&dir, 5 << 28) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    let res = super::fetch_to_file(t, &format!("{base}{name}"), MAX_ZIP, &path, &zip, lang, cancel, progress).and_then(|()| swap(&path, &zip));
    let _ = std::fs::remove_dir_all(&dir);
    if cancel.load(Ordering::Relaxed) && res.is_err() {
        return Err(lang.t("Abgebrochen.", "Cancelled.").into());
    }
    res
}

static JOB: Job = Job::new();

/// The button “Install CUDA for images”.
pub fn job() -> &'static Job {
    &JOB
}

fn busy_text(lang: Lang) -> &'static str {
    lang.t("Gerade wird ein Update installiert – das CUDA-Paket für Bilder lässt sich danach installieren.", "An update is being installed – the CUDA pack for images can be installed afterwards.")
}

/// Download and install in the background (from the release of the running version).
pub fn start(lang: Lang, ctx: &eframe::egui::Context) {
    job().run(lang, ctx, busy_text(lang), lang.t("CUDA-Paket für Bilder nicht installiert", "CUDA pack for images not installed"), move |cancel, progress| {
        let root = program::install_root().ok_or("no program folder")?;
        let t = http::system_transport().map_err(|e| e.text(lang))?;
        let v = Version::current();
        let n = fetch_and_install(t.as_ref(), &v, &super::downloads_root(), lang, cancel, progress, &|p, z| install_guarded(&root, p, z, &v))?;
        Ok(format!("{} ({n} {})", lang.t("Das CUDA-Paket für Bilder ist installiert", "The CUDA pack for images is installed"), lang.t("Dateien", "files")))
    });
}

/// Button “Install CUDA for images” with progress and result (Windows only). `show_button` = the pack is missing and CUDA is
/// chosen for image generation (otherwise only a running or just finished run is shown).
pub fn install_ui(ui: &mut eframe::egui::Ui, lang: Lang, show_button: bool) {
    if !cfg!(windows) {
        return;
    }
    let tip = lang.t(
        "Lädt das CUDA-Paket für Bilder dieser Paneldeck-Version (paneldeck-<Version>-cuda-pack-sd.zip, etwa 1 GB) aus ihrem GitHub-Release, prüft es gegen SHA256SUMS.txt und packt es nach sdcpp\\cuda neben Paneldeck aus: den CUDA-Build von stable-diffusion.cpp samt seinen CUDA-12.8-Laufzeit-DLLs (cudart, cublas, cublasLt). Geladene Bildmodelle werden dafür kurz entladen. Braucht einen NVIDIA-Treiber ab 527.41 (empfohlen ab 572.61), keine Admin-Rechte.",
        "Downloads the CUDA pack for images of this Paneldeck version (paneldeck-<version>-cuda-pack-sd.zip, about 1 GB) from its GitHub release, checks it against SHA256SUMS.txt and unpacks it into sdcpp\\cuda next to Paneldeck: the CUDA build of stable-diffusion.cpp with its CUDA 12.8 runtime DLLs (cudart, cublas, cublasLt). Loaded image models are unloaded briefly for that. Needs an NVIDIA driver 527.41 or newer (572.61 or newer recommended), no admin rights.",
    );
    let label = show_button.then(|| lang.t("CUDA für Bilder installieren (Download etwa 1 GB)", "Install CUDA for images (download about 1 GB)"));
    job().ui(ui, lang, label, tip, lang.t("CUDA-Paket für Bilder wird geladen …", "Downloading the CUDA pack for images …"), lang.t("CUDA-Paket für Bilder wird installiert …", "Installing the CUDA pack for images …"), busy_text(lang), &|ctx| start(lang, ctx));
}

#[cfg(test)]
mod tests {
    use super::super::http::fake::{Canned, Fake};
    use super::*;
    use std::sync::Mutex;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("paneldeck-test-cudapacksd-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const INFO: &[u8] = br#"{"format":1,"id":"cs-1","cuda_major":12,"cuda_version":"12.8","min_driver_windows":"527.41","recommended_driver_windows":"572.61","components":[{"name":"sdcpp","build":"master-1203-da1c031","cuda_major":12,"shared":false}]}"#;

    /// Pack ZIP like `tools/sdcpp.py cuda-zip` (layout of the pack, tiny files).
    fn pack_zip(v: &Version, server: &[u8], with_runtime: bool) -> Vec<u8> {
        let p = |s: &str| format!("{}{s}", zip_prefix(v));
        let mut files: Vec<(String, Vec<u8>)> = vec![(p(program::PACK_INFO), INFO.to_vec()), (p("LICENSES.txt"), b"lic".to_vec()), (p(program::server_name()), server.to_vec()), (p(program::cli_name()), b"cli".to_vec()), (p("ggml-cuda.dll"), b"cu".to_vec())];
        if with_runtime {
            for d in gpu::runtime_dlls(12) {
                files.push((p(&d), b"MZ".to_vec()));
            }
        }
        let refs: Vec<(&str, &[u8], bool)> = files.iter().map(|(n, d)| (n.as_str(), d.as_slice(), true)).collect();
        super::super::zip::tests::make_zip(&refs)
    }

    #[test]
    fn names() {
        let v = Version::parse("3.10.0").unwrap();
        assert_eq!(zip_name(&v), "paneldeck-3.10.0-cuda-pack-sd.zip");
        assert_eq!(zip_prefix(&v), "paneldeck-3.10.0-cuda-pack-sd/sdcpp/cuda/");
        assert_ne!(zip_name(&v), super::super::cuda_pack::zip_name(&v), "own asset next to the CUDA pack of llama.cpp");
        assert!(MAX_ZIP <= 2 * 1024 * 1024 * 1024);
    }

    #[test]
    fn install_unpacks_into_sdcpp_cuda_and_keeps_own_cuda_folders() {
        let d = tmp("install");
        let root = d.join("sdcpp");
        std::fs::create_dir_all(root.join("cuda12")).unwrap();
        std::fs::write(root.join("cuda12").join(program::server_name()), b"own").unwrap();
        let v = Version::parse("3.10.0").unwrap();
        let z = d.join("p.zip");
        std::fs::write(&z, pack_zip(&v, b"S1", true)).unwrap();
        let sha = super::super::sha256::digest(&std::fs::read(&z).unwrap());
        assert_eq!(install(&root, &z, &sha, &v).unwrap(), 8);
        let info = program::installed_pack(&root.join(program::PACK_DIR)).expect("pack installed");
        assert_eq!((info.cuda_major, info.cuda_version.as_str()), (12, "12.8"));
        assert_eq!(gpu::driver_needs(info.cuda_major, &info.cuda_version).1, gpu::DriverVersion::new(572, 61));
        assert_eq!(std::fs::read(root.join("cuda12").join(program::server_name())).unwrap(), b"own");
        // second install replaces; wrong checksum and a pack without runtime are refused, the installed one stays
        std::fs::write(&z, pack_zip(&v, b"S2", true)).unwrap();
        let sha2 = super::super::sha256::digest(&std::fs::read(&z).unwrap());
        assert!(install(&root, &z, &sha, &v).is_err());
        install(&root, &z, &sha2, &v).unwrap();
        assert_eq!(std::fs::read(root.join("cuda").join(program::server_name())).unwrap(), b"S2");
        std::fs::write(&z, pack_zip(&v, b"S3", false)).unwrap();
        let sha3 = super::super::sha256::digest(&std::fs::read(&z).unwrap());
        assert!(install(&root, &z, &sha3, &v).unwrap_err().contains("cudart64_12.dll"));
        assert_eq!(std::fs::read(root.join("cuda").join(program::server_name())).unwrap(), b"S2");
        assert!(!root.join("cuda.new").exists() && !root.join("cuda.old").exists());
        // a pack of another version (other ZIP prefix) is refused
        let other = Version::parse("3.10.1").unwrap();
        assert!(install(&root, &z, &sha3, &other).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn download_checks_the_release_checksum() {
        let d = tmp("fetch");
        let v = Version::parse("3.10.0").unwrap();
        let zip = pack_zip(&v, b"S", true);
        let sha = super::super::sha256::digest(&zip);
        let base = format!("{}v{v}/", release::DOWNLOAD_PREFIX);
        let cancel = AtomicBool::new(false);
        // release without the pack (only the llama.cpp CUDA pack)
        let t = Fake::default().with(&format!("{base}{}", release::SUMS_NAME), Canned::ok(format!("{}  {}\n", super::super::sha256::hex(&sha), super::super::cuda_pack::zip_name(&v)).into_bytes()));
        let e = fetch_and_install(&t, &v, &d, Lang::En, &cancel, &mut |_, _| {}, &|_, _| Ok(1)).unwrap_err();
        assert!(e.contains("no CUDA pack for images"), "{e}");
        let t = Fake::default()
            .with(&format!("{base}{}", release::SUMS_NAME), Canned::ok(format!("{}  {}\n", super::super::sha256::hex(&sha), zip_name(&v)).into_bytes()))
            .with(&format!("{base}{}", zip_name(&v)), Canned::ok(zip.clone()));
        let got = Mutex::new(None);
        let n = fetch_and_install(&t, &v, &d, Lang::En, &cancel, &mut |_, _| {}, &|p, z| {
            *got.lock().unwrap() = Some((std::fs::read(p).unwrap(), *z));
            Ok(8)
        })
        .unwrap();
        assert_eq!(n, 8);
        assert_eq!(got.lock().unwrap().clone(), Some((zip, sha)));
        let _ = std::fs::remove_dir_all(&d);
    }
}
