//! Linux desktop integration (#149), written into the user's folders only (no root, works for every package format):
//!
//! * **Autostart:** an XDG autostart entry `~/.config/autostart/<name>.desktop` (`<name>` = `paneldeck` or
//!   `paneldeck-<instance>`, like the MCP server name of the instance), `Exec=… --tray`. Off by default.
//! * **Context menu of the file manager** (#525, since 3.11.0; before: "Open in Paneldeck" for Nautilus, Dolphin, Nemo):
//!   one group "Paneldeck" with switchable entries for Dolphin, Nemo, Nautilus (scripts or nautilus-python) and Thunar
//!   (merged into `uca.xml`). The plan is `crate::ctxmenu::linux`; this module reads the system and carries it out.
//!
//!   Like the Explorer context menu on Windows there is one set for all instances; the instance that writes last is in
//!   the command.
//!
//! What is written is a pure plan ([`FileOp`], tested); [`apply`] carries it out.

use std::path::{Path, PathBuf};

/// Marker in every file Paneldeck writes; only files with it are removed again.
pub const MARKER: &str = "X-Paneldeck-Integration";

pub use crate::ctxmenu::linux::{exec_arg, exec_line, exec_of, sh_quote, FileOp};

/// The program to put into the entries: the `.AppImage` file itself (the running binary lives in a temporary mount),
/// otherwise this executable.
pub fn this_exe() -> PathBuf {
    if let Some(a) = std::env::var_os("APPIMAGE").filter(|a| !a.is_empty()) {
        return PathBuf::from(a);
    }
    std::env::current_exe().unwrap_or_default()
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from)
}

fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| home().map(|h| h.join(".config")))
}

fn data_home() -> Option<PathBuf> {
    crate::paths::xdg_data_home(std::env::var_os("XDG_DATA_HOME").map(PathBuf::from), home())
}

/// File of the autostart entry of this instance.
pub fn autostart_file(config: &Path, args: &[String]) -> PathBuf {
    let name = crate::launch::mcp_server_name(&crate::launch::Instance::from_args(args));
    config.join("autostart").join(format!("{name}.desktop"))
}

pub fn autostart_plan(on: bool, config: &Path, exe: &Path, args: &[String]) -> Result<Vec<FileOp>, String> {
    let path = autostart_file(config, args);
    if !on {
        return Ok(vec![FileOp::remove(path)]);
    }
    let exec = exec_line(exe, args, &["--tray"])?;
    let content = format!(
        "[Desktop Entry]\nType=Application\nName=Paneldeck\nComment={}\nExec={exec}\nIcon=paneldeck\nTerminal=false\nX-GNOME-Autostart-enabled=true\n{MARKER}=autostart\n",
        crate::state::t("Terminal-Manager (minimiert im Tray)", "Terminal manager (minimized in the tray)")
    );
    Ok(vec![FileOp::write(path, content, false)])
}

fn dirs() -> Result<crate::ctxmenu::linux::Dirs, String> {
    Ok(crate::ctxmenu::linux::Dirs { data: need(data_home())?, config: need(config_home())? })
}

/// Plan of the file-manager context menu (#525) for these settings, with the current `uca.xml` of Thunar.
pub fn context_plan(s: &crate::ctxmenu::Settings, profiles: &[crate::ctxmenu::ProfileItem], exe: &Path, args: &[String], lang: crate::state::Lang) -> Result<Vec<FileOp>, String> {
    let d = dirs()?;
    let uca = d.config.join("Thunar").join("uca.xml");
    let thunar = crate::ctxmenu::linux::Thunar { existing: std::fs::read_to_string(&uca).ok(), backup_exists: d.config.join("Thunar").join("uca.xml.paneldeck-backup").exists() };
    let _ = exe;
    crate::ctxmenu::linux::plan(s, profiles, &d, &this_exe(), args, lang, crate::ctxmenu::linux::nautilus_python_installed(), &thunar)
}

/// Is the plan already on disk (written files equal, files to remove gone or not ours)?
pub fn in_sync(ops: &[FileOp]) -> bool {
    ops.iter().all(|op| match &op.content {
        Some(c) => std::fs::read_to_string(&op.path).is_ok_and(|x| x == *c),
        None => !std::fs::read_to_string(&op.path).is_ok_and(|x| x.contains(MARKER)),
    })
}

/// Entries of this instance that exist already (first start with 3.11.0).
pub fn context_adopt(_exe: &Path, args: &[String]) -> crate::ctxmenu::windows::Adopted {
    match data_home() {
        Some(d) => crate::ctxmenu::linux::adopt(&|p| std::fs::read_to_string(p).ok(), &d, &this_exe(), args),
        None => Default::default(),
    }
}

/// Carry out a plan. A file to remove is only removed if it carries [`MARKER`], and a file is only (over)written if it
/// does not exist yet or carries the marker (a file of the user stays untouched).
pub fn apply(ops: &[FileOp]) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    for op in ops {
        match &op.content {
            Some(c) => {
                // never overwrite a file of the user (same name, without our marker); a merged file (Thunar `uca.xml`)
                // already carries the user's part
                if !op.merged && std::fs::symlink_metadata(&op.path).is_ok() && !std::fs::read_to_string(&op.path).is_ok_and(|x| x.contains(MARKER)) {
                    return Err(format!("{}: {}", op.path.display(), crate::state::t("Datei gibt es schon (nicht von Paneldeck) – nicht überschrieben", "file exists (not from Paneldeck) – not overwritten")));
                }
                if let Some(dir) = op.path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                crate::state::write_atomic(&op.path, c.as_bytes()).map_err(|e| format!("{}: {e}", op.path.display()))?;
                let mode = if op.exec { 0o755 } else { 0o644 };
                std::fs::set_permissions(&op.path, std::fs::Permissions::from_mode(mode)).map_err(|e| format!("{}: {e}", op.path.display()))?;
            }
            None => {
                if std::fs::read_to_string(&op.path).is_ok_and(|c| c.contains(MARKER)) {
                    std::fs::remove_file(&op.path).map_err(|e| format!("{}: {e}", op.path.display()))?;
                }
            }
        }
    }
    Ok(())
}

fn need(p: Option<PathBuf>) -> Result<PathBuf, String> {
    p.ok_or_else(|| crate::state::t("HOME ist nicht gesetzt", "HOME is not set").to_string())
}

/// Stored `Exec` of this instance's autostart entry (`None` = no entry).
pub fn autostart_stored(args: &[String]) -> Option<String> {
    let f = autostart_file(&config_home()?, args);
    exec_of(&std::fs::read_to_string(f).ok()?).map(str::to_string)
}

pub fn autostart_expected(args: &[String]) -> Result<String, String> {
    exec_line(&this_exe(), args, &["--tray"])
}

pub fn set_autostart(on: bool, args: &[String]) -> Result<(), String> {
    apply(&autostart_plan(on, &need(config_home())?, &this_exe(), args)?)
}

/// Stored command of the file-manager context menu (Dolphin menu of an entry, else the old menu up to 3.10).
pub fn context_stored() -> Option<String> {
    crate::ctxmenu::linux::stored_exec(&|p| std::fs::read_to_string(p).ok(), &data_home()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn autostart_entries() {
        let cfg = PathBuf::from("/home/a/.config");
        let exe = PathBuf::from("/opt/Paneldeck/paneldeck");
        let on = autostart_plan(true, &cfg, &exe, &[]).unwrap();
        assert_eq!(on[0].path, PathBuf::from("/home/a/.config/autostart/paneldeck.desktop"));
        let c = on[0].content.as_deref().unwrap();
        assert_eq!(exec_of(c), Some("/opt/Paneldeck/paneldeck --tray"));
        assert!(c.contains(MARKER) && c.starts_with("[Desktop Entry]\n"));
        let w = autostart_plan(true, &cfg, &exe, &s(&["--profile", "Work"])).unwrap();
        assert_eq!(w[0].path, PathBuf::from("/home/a/.config/autostart/paneldeck-work.desktop"));
        assert_eq!(exec_of(w[0].content.as_deref().unwrap()), Some("/opt/Paneldeck/paneldeck --profile Work --tray"));
        assert_eq!(autostart_plan(false, &cfg, &exe, &[]).unwrap()[0].content, None);
    }

    fn plan_in(on: bool, t: &Path, exe: &Path) -> Result<Vec<FileOp>, String> {
        let mut s = crate::ctxmenu::Settings { adopted: true, ..Default::default() };
        if on {
            s.set("terminal", true);
            s.set("claude", true);
        }
        let d = crate::ctxmenu::linux::Dirs { data: t.to_path_buf(), config: t.join("cfg") };
        crate::ctxmenu::linux::plan(&s, &[], &d, exe, &[], crate::state::Lang::En, false, &Default::default())
    }

    #[test]
    fn apply_writes_and_removes_only_marked_files() {
        let t = std::env::temp_dir().join(format!("pd-desktop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let exe = PathBuf::from("/usr/bin/paneldeck");
        let context_plan = |on: bool, t: &Path, exe: &Path, _: &[String]| plan_in(on, t, exe);
        apply(&context_plan(true, &t, &exe, &[]).unwrap()).unwrap();
        let script = t.join("nautilus/scripts/Paneldeck/Open terminal here");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&script).unwrap().permissions().mode() & 0o777, 0o755);
        // a foreign file with the same name stays
        let foreign = t.join("nemo/actions/paneldeck-terminal.nemo_action");
        std::fs::write(&foreign, "[Nemo Action]\nName=mine\n").unwrap();
        apply(&context_plan(false, &t, &exe, &[]).unwrap()).unwrap();
        assert!(!script.exists());
        assert!(!t.join("kio/servicemenus/paneldeck-terminal.desktop").exists());
        assert!(foreign.exists(), "files without the marker are never removed");
        // … and never overwritten
        assert!(apply(&context_plan(true, &t, &exe, &[]).unwrap()).is_err());
        assert_eq!(std::fs::read_to_string(&foreign).unwrap(), "[Nemo Action]\nName=mine\n");
        assert!(context_plan(true, &t, &PathBuf::from("/opt/100%/paneldeck"), &[]).is_err(), "Nemo cannot quote %");
        let _ = std::fs::remove_dir_all(&t);
    }
}
