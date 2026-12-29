//! `PATH` of the user's login shell on macOS (#415, CLAUDE.md "macOS-Regeln" 4), modelled on Ame (`pty/env.rs`).
//!
//! An app started from Finder, the Dock or a LaunchAgent gets launchd's minimal `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`)
//! – without Homebrew, `~/.local/bin` (Claude Code), nvm, cargo … Terminals are login shells and set their `PATH`
//! themselves, but everything Paneldeck looks up or starts on its own did not find these programs: the tutorial's check
//! for Claude Code/Ollama, shells, language servers, the process list and actions on save.
//!
//! So the login shell is asked once in the background at start ([`warm_up`]): `$SHELL -l -i -c` prints `PATH` between
//! two markers (stdin closed, 5 s limit, then the shell is killed). Only `PATH` is taken, nothing else of the profile.
//! [`path`] never waits: until the answer is there (or if it fails) it is the process `PATH` as before. The result puts
//! the login shell's directories first and keeps the other directories of the process after them. Outside macOS
//! [`path`] is the process `PATH`.

use std::ffi::OsString;

/// Marker around the printed `PATH` (profiles may print banners before and after).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MARKER: &str = "__PANELDECK_PATH_5E1B__";

/// `login` first, then the directories of `current` that are not in it (no empty entries, no duplicates).
pub fn merge(login: &str, current: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for d in login.split(':').chain(current.split(':')) {
        if !d.is_empty() && !out.contains(&d) {
            out.push(d);
        }
    }
    out.join(":")
}

/// The text between the first two markers, trimmed of line breaks; `None` without both markers or when empty.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn between_markers(output: &str, marker: &str) -> Option<String> {
    let start = output.find(marker)? + marker.len();
    let end = start + output[start..].find(marker)?;
    let v = output[start..end].trim_matches(['\r', '\n']);
    (!v.is_empty() && !v.contains('\n')).then(|| v.to_string())
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{between_markers, merge, MARKER};
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::OnceLock;
    use std::time::Duration;

    static LOGIN_PATH: OnceLock<Option<String>> = OnceLock::new();
    const TIMEOUT: Duration = Duration::from_secs(5);

    pub fn warm_up() {
        let _ = std::thread::Builder::new().name("login-path".into()).spawn(|| {
            let _ = LOGIN_PATH.get_or_init(capture);
        });
    }

    fn capture() -> Option<String> {
        let shell = std::env::var("SHELL").ok().filter(|s| s.starts_with('/'))?;
        let script = format!("printf '%s' '{MARKER}'; printf '%s' \"$PATH\"; printf '%s' '{MARKER}'");
        let mut child = Command::new(&shell).args(["-l", "-i", "-c", &script]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let mut stdout = child.stdout.take()?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = stdout.read_to_string(&mut s);
            let _ = tx.send(s);
        });
        let out = rx.recv_timeout(TIMEOUT).ok();
        let _ = child.kill();
        let _ = child.wait();
        between_markers(&out?, MARKER)
    }

    #[cfg(test)]
    pub fn capture_for_test() -> Option<String> {
        capture()
    }

    /// The `PATH` to look up and start programs with (never waits).
    pub fn path() -> std::ffi::OsString {
        let current = std::env::var("PATH").unwrap_or_default();
        match LOGIN_PATH.get() {
            Some(Some(login)) => merge(login, &current).into(),
            _ => current.into(),
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn warm_up() {}

    pub fn path() -> std::ffi::OsString {
        std::env::var_os("PATH").unwrap_or_default()
    }
}

/// Ask the login shell for its `PATH` in the background (once, at the start of the hub; no-op outside macOS).
pub fn warm_up() {
    imp::warm_up()
}

/// The `PATH` to look up and start programs with: the login shell's directories first (macOS, once known), then the
/// process `PATH`. Never waits.
pub fn path() -> OsString {
    imp::path()
}

/// The process environment with [`path`] as `PATH` – the base for programs Paneldeck starts.
pub fn vars_os() -> impl Iterator<Item = (OsString, OsString)> {
    let path = path();
    let mut has = false;
    let mut v: Vec<(OsString, OsString)> = std::env::vars_os()
        .map(|(k, val)| {
            if k == "PATH" {
                has = true;
                (k, path.clone())
            } else {
                (k, val)
            }
        })
        .collect();
    if !has && !path.is_empty() {
        v.push(("PATH".into(), path));
    }
    v.into_iter()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_directories_come_first_without_duplicates() {
        assert_eq!(merge("/opt/homebrew/bin:/Users/a/.local/bin:/usr/bin:/bin", "/usr/bin:/bin:/usr/sbin:/sbin"), "/opt/homebrew/bin:/Users/a/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin");
        assert_eq!(merge("", "/usr/bin:/bin"), "/usr/bin:/bin");
        assert_eq!(merge("/a::/b", ":/a"), "/a:/b");
    }

    #[test]
    fn the_path_is_read_between_the_markers_only() {
        let m = "__M__";
        assert_eq!(between_markers("Welcome to zsh\n__M__/opt/homebrew/bin:/usr/bin__M__bye\n", m).as_deref(), Some("/opt/homebrew/bin:/usr/bin"));
        assert_eq!(between_markers("no markers", m), None);
        assert_eq!(between_markers("__M__only one", m), None);
        assert_eq!(between_markers("__M____M__", m), None, "empty");
        assert_eq!(between_markers("__M__a\nb__M__", m), None, "a PATH has no line break");
    }

    /// macOS: the login shell answers with a PATH (the CI runner and a real Mac both have a $SHELL).
    #[cfg(target_os = "macos")]
    #[test]
    fn the_login_shell_is_asked_for_its_path() {
        if std::env::var("SHELL").is_ok_and(|s| s.starts_with('/')) {
            let p = imp::capture_for_test().expect("login shell PATH");
            assert!(p.split(':').any(|d| d == "/usr/bin"), "{p}");
        }
    }

    #[test]
    fn the_environment_carries_the_path() {
        let p = path();
        assert!(vars_os().any(|(k, v)| k == "PATH" && v == p));
    }
}
