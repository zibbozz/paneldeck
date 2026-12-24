//! The only place of #464 that touches the real system (registry resp. the user's data folder). In test builds it
//! reads nothing and writes nothing, so no test can change the user's system; the logic is tested in
//! [`super::windows`] (fake store) and [`super::linux`] (temporary folder).

use super::State;
use crate::state::Lang;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Can entries be written on this system? (macOS: no – the types are fixed in the bundle.)
pub const WRITABLE: bool = cfg!(not(target_os = "macos"));

#[cfg(windows)]
mod os {
    use super::*;
    use crate::filetypes::windows as w;
    use crate::launch;
    use crate::platform::registry::{RegOp, Store, System};

    pub fn exe() -> PathBuf {
        std::env::current_exe().unwrap_or_default()
    }

    /// Tell Explorer that associations changed.
    fn notify() {
        use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
        // SAFETY: SHCNE_ASSOCCHANGED with SHCNF_IDLIST takes no items (both null).
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) };
    }

    fn run(ops: &[RegOp]) -> Result<(), String> {
        if ops.is_empty() {
            return Ok(());
        }
        let r = System.apply(ops);
        notify();
        r
    }

    pub fn states(exts: &[String]) -> BTreeMap<String, State> {
        let (exe, a) = (exe(), crate::launch::instance_args());
        exts.iter().map(|e| (e.clone(), w::state(&System, e, &exe, &a, &|p| Path::new(p).is_file()))).collect()
    }

    pub fn register(exts: &[String], lang: Lang) -> Result<(), String> {
        run(&w::register_plan(exts, &exe(), &launch::instance_args(), lang)?)
    }

    pub fn unregister_mine(exts: &[String]) -> Result<(), String> {
        let mine = w::command(&exe(), &launch::instance_args())?;
        run(&w::unregister_plan(&System, exts, &|c| launch::same_command(c, &mine)))
    }

    pub fn owned(exe: &Path) -> Vec<String> {
        w::owned_extensions(&System, &[], &|c| w::from_exe(c, exe))
    }

    pub fn backup(exe: &Path) -> Vec<(String, Vec<u8>)> {
        let v = w::backup_values(&System, &owned(exe));
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(crate::cleanup::integ::reg_export(&v).encode_utf16().flat_map(u16::to_le_bytes));
        vec![("file-types.reg".to_string(), bytes)]
    }

    pub fn remove_owned(exe: &Path) -> Result<(), String> {
        run(&w::unregister_plan(&System, &owned(exe), &|c| w::from_exe(c, exe)))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod os {
    use super::*;
    use crate::filetypes::linux as l;
    use crate::launch;

    fn dirs() -> Result<l::Dirs, String> {
        let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
        let data = crate::paths::xdg_data_home(std::env::var_os("XDG_DATA_HOME").map(PathBuf::from), home).ok_or_else(|| crate::state::t("HOME ist nicht gesetzt", "HOME is not set").to_string())?;
        let mime_sources: Vec<PathBuf> = vec!["/usr/share".into(), "/usr/local/share".into(), data.clone()];
        Ok(l::Dirs { data, mime_sources })
    }

    /// Optional tools; without them the desktop notices the change later.
    fn refresh(d: &l::Dirs) {
        for (tool, dir) in [("update-mime-database", d.data.join("mime")), ("update-desktop-database", d.data.join("applications"))] {
            if dir.is_dir() {
                let _ = std::process::Command::new(tool).arg(dir).stdin(std::process::Stdio::null()).status();
            }
        }
    }

    fn run(d: &l::Dirs, ops: &[l::Op]) -> Result<(), String> {
        if ops.is_empty() {
            return Ok(());
        }
        let r = l::apply(ops);
        refresh(d);
        r
    }

    pub fn exe() -> PathBuf {
        crate::platform::desktop::this_exe()
    }

    pub fn states(exts: &[String]) -> BTreeMap<String, State> {
        let Ok(d) = dirs() else { return BTreeMap::new() };
        let (exe, a) = (exe(), launch::instance_args());
        exts.iter().map(|e| (e.clone(), l::state(&d, e, &exe, &a, &|p| Path::new(p).is_file()))).collect()
    }

    pub fn register(exts: &[String], lang: Lang) -> Result<(), String> {
        let d = dirs()?;
        run(&d, &l::register_plan(&d, exts, &exe(), &launch::instance_args(), lang)?)
    }

    pub fn unregister_mine(exts: &[String]) -> Result<(), String> {
        let d = dirs()?;
        let mine = l::command(&exe(), &launch::instance_args())?;
        run(&d, &l::unregister_plan(&d, exts, &|c| c == mine, crate::state::lang()))
    }

    pub fn owned(exe: &Path) -> Vec<String> {
        dirs().ok().and_then(|d| l::current(&d)).filter(|c| launch::same_path(launch::program_of(&c.exec), &exe.to_string_lossy())).map(|c| c.extensions.into_iter().collect()).unwrap_or_default()
    }

    pub fn backup(_exe: &Path) -> Vec<(String, Vec<u8>)> {
        let Ok(d) = dirs() else { return Vec::new() };
        [d.desktop_file(), d.mime_file()].iter().filter_map(|p| Some((p.file_name()?.to_string_lossy().into_owned(), std::fs::read(p).ok()?))).collect()
    }

    pub fn remove_owned(exe: &Path) -> Result<(), String> {
        let d = dirs()?;
        let exts = owned(exe);
        run(&d, &l::unregister_plan(&d, &exts, &|_| true, crate::state::lang()))
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;

    pub fn exe() -> PathBuf {
        std::env::current_exe().unwrap_or_default()
    }
    pub fn states(_exts: &[String]) -> BTreeMap<String, State> {
        BTreeMap::new()
    }
    pub fn register(_exts: &[String], _lang: Lang) -> Result<(), String> {
        Ok(())
    }
    pub fn unregister_mine(_exts: &[String]) -> Result<(), String> {
        Ok(())
    }
    pub fn owned(_exe: &Path) -> Vec<String> {
        Vec::new()
    }
    pub fn backup(_exe: &Path) -> Vec<(String, Vec<u8>)> {
        Vec::new()
    }
    pub fn remove_owned(_exe: &Path) -> Result<(), String> {
        Ok(())
    }
}

/// State of each extension, read from the system (read only).
pub fn states(exts: &[String]) -> BTreeMap<String, State> {
    if cfg!(test) {
        return BTreeMap::new();
    }
    os::states(exts)
}

/// Register for this instance. Only on a click of the user.
pub fn register(exts: &[String], lang: Lang) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    os::register(exts, lang)
}

/// Remove those entries of `exts` that carry this instance's command.
pub fn unregister_mine(exts: &[String]) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    os::unregister_mine(exts)
}

/// Extensions registered for this program (any instance).
pub fn owned(exe: &Path) -> Vec<String> {
    if cfg!(test) {
        return Vec::new();
    }
    os::owned(exe)
}

/// Backup files (name, content) of what [`remove_owned`] deletes.
pub fn backup(exe: &Path) -> Vec<(String, Vec<u8>)> {
    if cfg!(test) {
        return Vec::new();
    }
    os::backup(exe)
}

/// Remove everything registered for this program (cleanup window, uninstaller).
pub fn remove_owned(exe: &Path) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    os::remove_owned(exe)
}

/// The program that goes into the entries (Linux AppImage: the `.AppImage` file).
pub fn this_exe() -> PathBuf {
    os::exe()
}
