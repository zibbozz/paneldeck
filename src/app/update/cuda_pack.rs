//! CUDA pack (#482, Windows only): the CUDA build of llama-server plus only the needed CUDA runtime DLLs (cudart, cublas,
//! cublasLt). The full packages would exceed the limits with it (NSIS: more than 2 GiB of data, see `tools/cudapack.py plan`),
//! so it is the extra release asset `paneldeck-<v>-cuda-pack.zip`. The button “Install CUDA pack” (Settings → Models →
//! Servers & models) and the component “CUDA pack (download)” of the full installer (it leaves the request file
//! [`REQUEST_FILE`] next to `paneldeck.exe`, which Paneldeck takes on its next start) load it from the release of the running
//! version and check it against `SHA256SUMS.txt`, like “Install llama.cpp”.
//!
//! ZIP layout (`tools/cudapack.py build`): `paneldeck-<v>-cuda-pack/cuda/` (shared runtime + `cuda-pack.json`) and
//! `paneldeck-<v>-cuda-pack/llamacpp/cuda/` (CUDA build of llama-server). Each part is unpacked to `<part>.new\`, checked,
//! then swapped (`<part>` → `<part>.old\`, new → `<part>`; back on an error); [`recover`] cleans up after an abort.
//! stable-diffusion.cpp (#483) is not in the pack in 3.10.0 (see `gpu::Component`); once it is, it adds the part `sdcpp/cuda/`
//! through `gpu::Component::ALL` – nothing else changes here.

use super::http;
use super::pack;
use super::release;
use super::version::Version;
use crate::llm::gpu;
use crate::state::Lang;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Largest CUDA pack Paneldeck downloads (GitHub allows 2 GiB per asset).
pub const MAX_ZIP: u64 = 2 * 1024 * 1024 * 1024;
/// At most this much unpacked (the runtime alone is about 575 MB, the llama.cpp CUDA build about 830 MB).
pub const MAX_UNPACKED: u64 = 4 * 1024 * 1024 * 1024;
pub const MAX_ENTRIES: u64 = 2_000;
/// Request of the full installer (component “CUDA pack (download)”): Paneldeck starts the download on its next start.
pub const REQUEST_FILE: &str = "cuda-pack.request";

/// Name of the release asset.
pub fn zip_name(v: &Version) -> String {
    format!("paneldeck-{v}-cuda-pack.zip")
}

/// Parts of the pack: (path in the ZIP below `paneldeck-<v>-cuda-pack/`, folder relative to the program folder).
pub fn parts() -> Vec<(String, PathBuf)> {
    let mut v = vec![(format!("{}/", gpu::SHARED_DIR), PathBuf::from(gpu::SHARED_DIR))];
    for c in gpu::Component::ALL {
        v.push((format!("{}/{}/", c.dir(), gpu::PACK_BUILD_DIR), Path::new(c.dir()).join(gpu::PACK_BUILD_DIR)));
    }
    v
}

/// Program of the CUDA build of a component (the pack is always a Windows build).
fn server_exe(c: gpu::Component) -> &'static str {
    match c {
        gpu::Component::LlamaCpp => "llama-server.exe",
    }
}

/// Is a complete pack installed next to `exe`? Reads the disk.
pub fn installed(exe: &Path) -> bool {
    exe.parent().and_then(gpu::installed_pack).is_some()
}

/// Check unpacked parts before the swap: `cuda-pack.json` readable, the runtime DLLs of its major version and the program of
/// every component in the pack present. `root` = folder that holds the parts (like the program folder).
pub fn verify_unpacked(root: &Path) -> Result<gpu::PackInfo, String> {
    let shared = root.join(gpu::SHARED_DIR);
    let text = std::fs::read_to_string(shared.join(gpu::PACK_INFO)).map_err(|_| "CUDA pack: cuda-pack.json missing".to_string())?;
    let info = gpu::PackInfo::parse(&text).ok_or("CUDA pack: cuda-pack.json unreadable")?;
    for c in gpu::Component::ALL {
        let Some(pc) = info.component(c) else { continue };
        let build = root.join(c.dir()).join(gpu::PACK_BUILD_DIR);
        if !build.join(server_exe(c)).is_file() {
            return Err(format!("CUDA pack: {} missing", server_exe(c)));
        }
        let rt = if pc.shared && pc.cuda_major == info.cuda_major { shared.clone() } else { build };
        for d in gpu::runtime_dlls(pc.cuda_major) {
            if !rt.join(&d).is_file() {
                return Err(format!("CUDA pack: {d} missing"));
            }
        }
    }
    if info.components.is_empty() {
        return Err("CUDA pack: no component".into());
    }
    Ok(info)
}

/// Swap the unpacked parts (`<part>.new`) in: old → `<part>.old`, new → `<part>`; on an error everything goes back.
fn swap_parts(app: &Path, rels: &[PathBuf]) -> Result<(), String> {
    let mut done: Vec<(PathBuf, bool)> = Vec::new();
    let undo = |done: &[(PathBuf, bool)]| {
        for (cur, had_old) in done.iter().rev() {
            let _ = pack::rename_retry(cur, &pack::sibling(cur, "new"));
            if *had_old {
                let _ = pack::rename_retry(&pack::sibling(cur, "old"), cur);
            }
        }
    };
    for rel in rels {
        let cur = app.join(rel);
        let (new, old) = (pack::sibling(&cur, "new"), pack::sibling(&cur, "old"));
        let _ = std::fs::remove_dir_all(&old);
        let had_old = std::fs::symlink_metadata(&cur).is_ok();
        if had_old {
            if let Err(e) = pack::rename_retry(&cur, &old) {
                undo(&done);
                return Err(format!("CUDA pack in use? {}: {e}", cur.display()));
            }
        }
        if let Err(e) = pack::rename_retry(&new, &cur) {
            if had_old {
                let _ = pack::rename_retry(&old, &cur);
            }
            undo(&done);
            return Err(format!("{}: {e}", cur.display()));
        }
        done.push((cur, had_old));
    }
    Ok(())
}

/// Install the pack from the downloaded ZIP (checksum, unpack the parts next to the old ones, check, swap). Returns the number
/// of files. Running CUDA servers are stopped by [`install_guarded`].
pub fn install(exe: &Path, zip_file: &Path, zip_sha: &[u8; 32], v: &Version) -> Result<usize, String> {
    let _g = pack::swap_lock();
    let file = pack::open_verified(zip_file, zip_sha).map_err(|e| format!("CUDA pack: {e}"))?;
    let src = super::zip::FileSource::new(file).map_err(|e| e.to_string())?;
    let app = exe.parent().ok_or("no program folder")?;
    let top = format!("paneldeck-{v}-cuda-pack/");
    let mut size = 0u64;
    for (zrel, _) in parts() {
        size = size.saturating_add(super::zip::tree_size(&src, &format!("{top}{zrel}"), &|_| false).map_err(|e| format!("CUDA pack: {e}"))?.1);
    }
    pack::ensure_space(app, size.min(MAX_UNPACKED).saturating_add(64 << 20)).map_err(|e| format!("CUDA pack: {e}"))?;
    let parts = parts();
    let clean = |app: &Path| {
        for (_, rel) in &parts {
            let _ = std::fs::remove_dir_all(pack::sibling(&app.join(rel), "new"));
        }
    };
    clean(app);
    let mut n = 0;
    for (zrel, rel) in &parts {
        let new = pack::sibling(&app.join(rel), "new");
        if let Some(p) = new.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        match super::zip::extract_tree_filtered(&src, &format!("{top}{zrel}"), &new, MAX_UNPACKED, MAX_ENTRIES, &|_| false) {
            Ok(k) => n += k,
            Err(e) => {
                clean(app);
                return Err(format!("CUDA pack: {e}"));
            }
        }
    }
    drop(src);
    // Check as if the parts were already in place: a staging root whose parts are the `.new` folders.
    let staged = verify_staged(app, &parts);
    if let Err(e) = staged {
        clean(app);
        return Err(e);
    }
    let rels: Vec<PathBuf> = parts.iter().map(|(_, r)| r.clone()).collect();
    if let Err(e) = swap_parts(app, &rels) {
        clean(app);
        return Err(e);
    }
    for r in &rels {
        // a server stopped just now may still hold files of the old state: cleaning up may fail (next start)
        let _ = std::fs::remove_dir_all(pack::sibling(&app.join(r), "old"));
    }
    Ok(n)
}

/// [`verify_unpacked`] on the `.new` folders (moved into a temporary root by links would need rights: instead the check reads
/// each part through its `.new` path).
fn verify_staged(app: &Path, parts: &[(String, PathBuf)]) -> Result<gpu::PackInfo, String> {
    let stage = app.join(".cuda-pack.check");
    let _ = std::fs::remove_dir_all(&stage);
    // Only the small files are needed for the check: copy cuda-pack.json and note which large files exist (empty markers).
    let res = (|| {
        for (_, rel) in parts {
            let new = pack::sibling(&app.join(rel), "new");
            let dst = stage.join(rel);
            std::fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
            for e in std::fs::read_dir(&new).map_err(|e| format!("{}: {e}", new.display()))?.flatten() {
                if e.file_type().is_ok_and(|t| t.is_file()) {
                    let name = e.file_name();
                    if name == gpu::PACK_INFO {
                        std::fs::copy(e.path(), dst.join(&name)).map_err(|e| e.to_string())?;
                    } else {
                        std::fs::write(dst.join(&name), b"").map_err(|e| e.to_string())?;
                    }
                }
            }
        }
        verify_unpacked(&stage)
    })();
    let _ = std::fs::remove_dir_all(&stage);
    res
}

/// Like [`install`]; before that the CUDA servers stop (and Paneldeck waits for their end); no new ones start meanwhile.
pub fn install_guarded(exe: &Path, zip_file: &Path, zip_sha: &[u8; 32], v: &Version) -> Result<usize, String> {
    let m = crate::llm::llamacpp::manager::manager();
    m.hold_starts(true);
    if m.stop_cuda() > 0 {
        m.wait_all_stopped(std::time::Duration::from_secs(10));
    }
    let r = install(exe, zip_file, zip_sha, v);
    m.hold_starts(false);
    r
}

/// After an abort in the middle of a swap (at start, in the background): a part that is missing comes back from `<part>.old\`;
/// `<part>.new\` and leftovers go. Returns whether something was restored.
pub fn recover(exe: &Path) -> bool {
    let Some(app) = exe.parent() else { return false };
    let _g = pack::swap_lock();
    let _ = std::fs::remove_dir_all(app.join(".cuda-pack.check"));
    let mut restored = false;
    for (_, rel) in parts() {
        let cur = app.join(rel);
        let (new, old) = (pack::sibling(&cur, "new"), pack::sibling(&cur, "old"));
        if std::fs::symlink_metadata(&cur).is_err() && old.is_dir() && std::fs::rename(&old, &cur).is_ok() {
            restored = true;
        }
        let _ = std::fs::remove_dir_all(&new);
        if cur.exists() {
            let _ = std::fs::remove_dir_all(&old);
        }
    }
    restored
}

/// Did the full installer ask for the pack ([`REQUEST_FILE`])? The file is removed (asked once).
pub fn take_request(exe: &Path) -> bool {
    let Some(f) = exe.parent().map(|d| d.join(REQUEST_FILE)) else { return false };
    if !f.is_file() {
        return false;
    }
    let _ = std::fs::remove_file(&f);
    !installed(exe)
}

/// Load the pack from the release of version `v` and install it. `root` = folder of the downloads.
#[allow(clippy::too_many_arguments)]
fn fetch_and_install(t: &dyn http::Transport, v: &Version, root: &Path, lang: Lang, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, Option<u64>), swap: &dyn Fn(&Path, &[u8; 32]) -> Result<usize, String>) -> Result<usize, String> {
    let name = zip_name(v);
    let base = format!("{}v{v}/", release::DOWNLOAD_PREFIX);
    let text = http::fetch_bytes(t, &format!("{base}{}", release::SUMS_NAME), "application/octet-stream", release::MAX_SUMS, cancel).map_err(|e| match e {
        http::FetchError::Status(404) => format!("{} ({v})", lang.t("Für diese Version gibt es kein Release mit CUDA-Paket", "There is no release with a CUDA pack for this version")),
        e => format!("{} ({}): {}", lang.t("Prüfsummen-Datei nicht geladen", "Could not load the checksum file"), release::SUMS_NAME, e.text(lang)),
    })?;
    let sums = release::parse_sums(&String::from_utf8_lossy(&text));
    let zip = release::expected_hash(&sums, &name).ok_or_else(|| format!("{} ({name})", lang.t("Dieses Release hat kein CUDA-Paket (Release vor 3.9.0?)", "This release has no CUDA pack (release before 3.9.0?)")))?;
    let dir = super::fresh_download_dir(root).map_err(|e| format!("{} ({}: {e})", lang.t("Download konnte nicht gespeichert werden", "Could not save the download"), root.display()))?;
    let path = dir.join(&name);
    // ZIP (≈ 750 MB) plus unpacked pack (≈ 1.4 GB, on the drive of Paneldeck – checked again there)
    if let Err(e) = pack::ensure_space(&dir, 1 << 30) {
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

/// State of the button “Install CUDA pack” (one for the whole process).
#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    Idle,
    Running,
    /// Done: message, ok.
    Done(String, bool),
}

pub struct Job {
    state: Mutex<JobState>,
    cancel: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    /// Counts finished runs (the settings look again afterwards).
    finished: AtomicU64,
}

pub fn job() -> &'static Job {
    static J: OnceLock<Job> = OnceLock::new();
    J.get_or_init(|| Job { state: Mutex::new(JobState::Idle), cancel: AtomicBool::new(false), done: AtomicU64::new(0), total: AtomicU64::new(0), finished: AtomicU64::new(0) })
}

impl Job {
    pub fn state(&self) -> JobState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn finished(&self) -> u64 {
        self.finished.load(Ordering::Relaxed)
    }

    fn progress(&self) -> (u64, u64) {
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed))
    }

    /// Download and install in the background (from the release of the running version).
    pub fn start(&'static self, lang: Lang, ctx: &eframe::egui::Context) {
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if *s == JobState::Running {
                return;
            }
            if super::llama::update_busy() {
                *s = JobState::Done(busy_text(lang).into(), false);
                return;
            }
            *s = JobState::Running;
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
        self.total.store(0, Ordering::Relaxed);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let res = (|| {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let t = http::system_transport().map_err(|e| e.text(lang))?;
                let mut progress = |d: u64, tot: Option<u64>| {
                    self.done.store(d, Ordering::Relaxed);
                    if let Some(t) = tot {
                        self.total.store(t, Ordering::Relaxed);
                    }
                    ctx.request_repaint();
                };
                fetch_and_install(t.as_ref(), &Version::current(), &super::downloads_root(), lang, &self.cancel, &mut progress, &|p, z| install_guarded(&exe, p, z, &Version::current()))
            })();
            let st = match res {
                Ok(n) => JobState::Done(format!("{} ({n} {})", lang.t("Das CUDA-Paket ist installiert", "The CUDA pack is installed"), lang.t("Dateien", "files")), true),
                Err(e) => JobState::Done(format!("{}: {e}", lang.t("CUDA-Paket nicht installiert", "CUDA pack not installed")), false),
            };
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = st;
            self.finished.fetch_add(1, Ordering::Relaxed);
            ctx.request_repaint();
        });
    }
}

/// Button “Install CUDA pack” with progress and result (Windows only). `show_button` = the pack is missing and CUDA is chosen
/// (otherwise only a running or just finished run is shown).
pub fn install_ui(ui: &mut eframe::egui::Ui, lang: Lang, show_button: bool) {
    use eframe::egui::{Color32, RichText};
    if !cfg!(windows) {
        return;
    }
    let j = job();
    let st = j.state();
    let busy = super::llama::update_busy();
    let tip = lang.t(
        "Lädt das CUDA-Paket dieser Paneldeck-Version (paneldeck-<Version>-cuda-pack.zip, etwa 750 MB) aus ihrem GitHub-Release, prüft es gegen SHA256SUMS.txt und packt es neben Paneldeck aus: den CUDA-Build von llama-server nach llamacpp\\cuda und die CUDA-Laufzeit-DLLs (cudart, cublas, cublasLt) nach cuda\\. Laufende CUDA-Server enden dafür kurz. Braucht einen aktuellen NVIDIA-Treiber, keine Admin-Rechte.",
        "Downloads the CUDA pack of this Paneldeck version (paneldeck-<version>-cuda-pack.zip, about 750 MB) from its GitHub release, checks it against SHA256SUMS.txt and unpacks it next to Paneldeck: the CUDA build of llama-server into llamacpp\\cuda and the CUDA runtime DLLs (cudart, cublas, cublasLt) into cuda\\. Running CUDA servers stop briefly for that. Needs a current NVIDIA driver, no admin rights.",
    );
    match st {
        JobState::Running => {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                let (d, t) = j.progress();
                let mb = |b: u64| format!("{:.0} MB", b as f64 / (1u64 << 20) as f64);
                let text = if t > 0 && d < t {
                    format!("{} {} / {}", lang.t("CUDA-Paket wird geladen …", "Downloading the CUDA pack …"), mb(d), mb(t))
                } else if d > 0 {
                    lang.t("CUDA-Paket wird installiert …", "Installing the CUDA pack …").to_string()
                } else {
                    lang.t("Verbinde mit GitHub …", "Connecting to GitHub …").to_string()
                };
                ui.label(RichText::new(text).small());
                if ui.small_button(lang.t("Abbrechen", "Cancel")).clicked() {
                    j.cancel.store(true, Ordering::Relaxed);
                }
            });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        }
        JobState::Done(text, ok) => {
            ui.label(RichText::new(text).small().color(if ok { Color32::from_rgb(0x50, 0xb0, 0x60) } else { Color32::LIGHT_RED }));
            if !ok && show_button && ui.add_enabled(!busy, eframe::egui::Button::new(lang.t("Erneut versuchen", "Try again")).small()).on_hover_text(tip).on_disabled_hover_text(busy_text(lang)).clicked() {
                j.start(lang, ui.ctx());
            }
        }
        JobState::Idle => {
            if show_button && ui.add_enabled(!busy, eframe::egui::Button::new(lang.t("CUDA-Paket installieren (Download etwa 750 MB)", "Install CUDA pack (download about 750 MB)"))).on_hover_text(tip).on_disabled_hover_text(busy_text(lang)).clicked() {
                j.start(lang, ui.ctx());
            }
        }
    }
}

fn busy_text(lang: Lang) -> &'static str {
    lang.t("Gerade wird ein Update installiert – das CUDA-Paket lässt sich danach installieren.", "An update is being installed – the CUDA pack can be installed afterwards.")
}

#[cfg(test)]
mod tests {
    use super::super::http::fake::{Canned, Fake};
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("paneldeck-test-cudapack-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app")).unwrap();
        d
    }

    const INFO: &[u8] = br#"{"format":1,"id":"cp-1","cuda_major":12,"cuda_version":"12.4","components":[{"name":"llamacpp","build":"b12835","cuda_major":12,"shared":true}]}"#;

    /// CUDA pack ZIP like `tools/cudapack.py build` (layout of the pack, tiny files).
    fn pack_zip(v: &Version, server: &[u8], with_runtime: bool) -> Vec<u8> {
        let p = |s: &str| format!("paneldeck-{v}-cuda-pack/{s}");
        let mut files: Vec<(String, Vec<u8>)> = vec![(p("cuda/cuda-pack.json"), INFO.to_vec()), (p("cuda/LICENSES.txt"), b"lic".to_vec()), (p("llamacpp/cuda/llama-server.exe"), server.to_vec()), (p("llamacpp/cuda/ggml-cuda.dll"), b"cu".to_vec())];
        if with_runtime {
            for d in gpu::runtime_dlls(12) {
                files.push((p(&format!("cuda/{d}")), b"MZ".to_vec()));
            }
        }
        let refs: Vec<(&str, &[u8], bool)> = files.iter().map(|(n, d)| (n.as_str(), d.as_slice(), true)).collect();
        super::super::zip::tests::make_zip(&refs)
    }

    #[test]
    fn names_and_parts() {
        let v = Version::parse("3.9.0").unwrap();
        assert_eq!(zip_name(&v), "paneldeck-3.9.0-cuda-pack.zip");
        let p = parts();
        assert_eq!(p[0], ("cuda/".to_string(), PathBuf::from("cuda")));
        assert_eq!(p[1], ("llamacpp/cuda/".to_string(), Path::new("llamacpp").join("cuda")));
        // the build folder starts with `cuda`: updates of llama.cpp and its content hash leave it alone
        assert!(super::super::llama::is_cuda("cuda/llama-server.exe"));
        assert!(MAX_ZIP <= 2 * 1024 * 1024 * 1024, "never more than GitHub allows per asset");
    }

    #[test]
    fn install_unpacks_both_parts_and_keeps_own_cuda_folders() {
        let d = tmp("install");
        let app = d.join("app");
        let exe = app.join("paneldeck.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        // own CUDA build of the user and the llama.cpp component are there already
        std::fs::create_dir_all(app.join("llamacpp").join("cuda12")).unwrap();
        std::fs::write(app.join("llamacpp").join("cuda12").join("llama-server.exe"), b"own").unwrap();
        std::fs::create_dir_all(app.join("llamacpp").join("cpu")).unwrap();
        std::fs::write(app.join("llamacpp").join("cpu").join("llama-server.exe"), b"cpu").unwrap();
        assert!(!installed(&exe));
        let v = Version::parse("3.9.0").unwrap();
        let z = d.join("p.zip");
        std::fs::write(&z, pack_zip(&v, b"S1", true)).unwrap();
        let sha = super::super::sha256::digest(&std::fs::read(&z).unwrap());
        let n = install(&exe, &z, &sha, &v).unwrap();
        assert_eq!(n, 7);
        assert!(installed(&exe));
        assert_eq!(std::fs::read(app.join("llamacpp").join("cuda").join("llama-server.exe")).unwrap(), b"S1");
        assert!(app.join("cuda").join("cudart64_12.dll").is_file());
        assert_eq!(std::fs::read(app.join("llamacpp").join("cuda12").join("llama-server.exe")).unwrap(), b"own", "own CUDA folder untouched");
        assert_eq!(std::fs::read(app.join("llamacpp").join("cpu").join("llama-server.exe")).unwrap(), b"cpu");
        // second install replaces, leaves no .new/.old
        std::fs::write(&z, pack_zip(&v, b"S2", true)).unwrap();
        let sha2 = super::super::sha256::digest(&std::fs::read(&z).unwrap());
        assert!(install(&exe, &z, &sha, &v).is_err(), "wrong checksum");
        install(&exe, &z, &sha2, &v).unwrap();
        assert_eq!(std::fs::read(app.join("llamacpp").join("cuda").join("llama-server.exe")).unwrap(), b"S2");
        for r in ["cuda.new", "cuda.old"] {
            assert!(!app.join(r).exists() && !app.join("llamacpp").join(r).exists(), "{r}");
        }
        // a pack without runtime is refused, the installed one stays
        std::fs::write(&z, pack_zip(&v, b"S3", false)).unwrap();
        let sha3 = super::super::sha256::digest(&std::fs::read(&z).unwrap());
        assert!(install(&exe, &z, &sha3, &v).unwrap_err().contains("cudart64_12.dll"));
        assert_eq!(std::fs::read(app.join("llamacpp").join("cuda").join("llama-server.exe")).unwrap(), b"S2");
        assert!(!app.join("cuda.new").exists() && !app.join(".cuda-pack.check").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn recover_brings_back_an_interrupted_swap_and_request_is_taken_once() {
        let d = tmp("recover");
        let app = d.join("app");
        let exe = app.join("paneldeck.exe");
        // swap broke off: cuda\ moved to cuda.old\, the new one half unpacked
        std::fs::create_dir_all(app.join("cuda.old")).unwrap();
        std::fs::write(app.join("cuda.old").join("cudart64_12.dll"), b"old").unwrap();
        std::fs::create_dir_all(app.join("cuda.new")).unwrap();
        std::fs::create_dir_all(app.join("llamacpp").join("cuda.new")).unwrap();
        assert!(recover(&exe));
        assert_eq!(std::fs::read(app.join("cuda").join("cudart64_12.dll")).unwrap(), b"old");
        assert!(!app.join("cuda.new").exists() && !app.join("cuda.old").exists() && !app.join("llamacpp").join("cuda.new").exists());
        assert!(!recover(&exe), "nothing left to do");
        // request of the installer: taken once, only if the pack is missing
        assert!(!take_request(&exe));
        std::fs::write(app.join(REQUEST_FILE), b"").unwrap();
        assert!(take_request(&exe));
        assert!(!app.join(REQUEST_FILE).exists() && !take_request(&exe));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn download_checks_the_release_checksum() {
        let d = tmp("fetch");
        let v = Version::parse("3.9.0").unwrap();
        let zip = pack_zip(&v, b"S", true);
        let sha = super::super::sha256::digest(&zip);
        let base = format!("{}v{v}/", release::DOWNLOAD_PREFIX);
        let lang = Lang::En;
        let cancel = AtomicBool::new(false);
        // release without a CUDA pack
        let t = Fake::default()
            .with(&format!("{base}{}", release::SUMS_NAME), Canned::ok(b"0000000000000000000000000000000000000000000000000000000000000000  other.zip\n".to_vec()));
        let e = fetch_and_install(&t, &v, &d, lang, &cancel, &mut |_, _| {}, &|_, _| Ok(1)).unwrap_err();
        assert!(e.contains("no CUDA pack"), "{e}");
        // with the pack: downloaded, checked, handed to the swap with its checksum
        let t = Fake::default()
            .with(&format!("{base}{}", release::SUMS_NAME), Canned::ok(format!("{}  {}\n", super::super::sha256::hex(&sha), zip_name(&v)).into_bytes()))
            .with(&format!("{base}{}", zip_name(&v)), Canned::ok(zip.clone()));
        let got = Mutex::new(None);
        let n = fetch_and_install(&t, &v, &d, lang, &cancel, &mut |_, _| {}, &|p, z| {
            *got.lock().unwrap() = Some((std::fs::read(p).unwrap(), *z));
            Ok(7)
        })
        .unwrap();
        assert_eq!(n, 7);
        assert_eq!(got.lock().unwrap().clone(), Some((zip, sha)));
        let _ = std::fs::remove_dir_all(&d);
    }
}
