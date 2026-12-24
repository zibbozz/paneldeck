//! Paneldeck's editor as default program for text and code files (#464, 3.15.0): the setting `editor.file_types`, which
//! extensions are allowed, and the state of each extension on the system. No egui; the settings page is
//! `app::file_types_ui`.
//!
//! * Windows ([`windows`]): one ProgID per extension under HKCU, `Capabilities`/`RegisteredApplications`,
//!   `OpenWithProgids`. `UserChoice` is never written – the default is set by the user in the system dialog.
//! * Linux ([`linux`]): an own `paneldeck-editor.desktop` plus missing MIME types, in the user's data folder.
//! * macOS: fixed document types in the bundle's `Info.plist` ([`MACOS_TYPES`], `tools/package-macos.sh`); nothing is
//!   written at run time.
//!
//! Every access to the system goes through [`windows`] with a `registry::Store` or [`linux`] with a root folder, so the
//! tests use a fake store resp. a temporary folder. [`sys`] is the only place that touches the real system, and it is
//! inert in test builds. Nothing is ever written without a click of the user (and no MCP tool changes it).

pub mod linux;
pub mod sys;
pub mod windows;

use crate::editor::syntax::languages::LANGUAGES;
use crate::launch;
use crate::state::Lang;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// Most extensions that can be ticked.
pub const MAX_EXTENSIONS: usize = 500;
/// Longest extension.
pub const MAX_EXTENSION_LEN: usize = 32;
/// Above this size a file opened from another program is only loaded after asking.
pub const ASK_ABOVE_BYTES: u64 = 512 * 1024 * 1024;

/// `settings.json` → `editor.file_types` (public data format, additive since 3.15.0).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTypes {
    /// Registered on the system? Switching off removes the entries and keeps the list.
    pub on: bool,
    /// Ticked extensions: lowercase, without the dot.
    pub extensions: Vec<String>,
}

impl FileTypes {
    /// Tolerant: wrong types give the default; invalid, blocked and double extensions are dropped.
    pub fn from_value(v: Option<&Value>) -> FileTypes {
        let Some(o) = v.and_then(Value::as_object) else { return FileTypes::default() };
        let mut t = FileTypes { on: o.get("on").and_then(Value::as_bool) == Some(true), extensions: Vec::new() };
        for e in o.get("extensions").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            let _ = t.add(e);
        }
        t
    }

    pub fn contains(&self, ext: &str) -> bool {
        self.extensions.iter().any(|e| e == ext)
    }

    /// Tick an extension; `Err` says why not. Already ticked is fine.
    pub fn add(&mut self, raw: &str) -> Result<String, Refused> {
        let ext = check(raw)?;
        if !self.contains(&ext) {
            if self.extensions.len() >= MAX_EXTENSIONS {
                return Err(Refused::Full);
            }
            self.extensions.push(ext.clone());
        }
        Ok(ext)
    }

    pub fn remove(&mut self, ext: &str) {
        self.extensions.retain(|e| e != ext);
    }
}

/// Why an extension cannot be ticked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Invalid,
    Blocked,
    Full,
}

impl Refused {
    pub fn message(self, l: Lang) -> &'static str {
        match self {
            Refused::Invalid => l.t("Keine gültige Endung (Buchstaben, Ziffern, + - _, höchstens 32 Zeichen).", "Not a valid extension (letters, digits, + - _, at most 32 characters)."),
            Refused::Blocked => l.t("Gesperrt: Programme, Verknüpfungen, Installer, Archive und Bibliotheken werden nie dem Editor zugeordnet.", "Blocked: programs, shortcuts, installers, archives and libraries are never assigned to the editor."),
            Refused::Full => l.t("Höchstens 500 Endungen.", "At most 500 extensions."),
        }
    }
}

/// Never assigned to the editor: programs, shortcuts, installers, archives, libraries.
const BLOCKED: &[&str] = &[
    // programs
    "exe", "com", "scr", "pif", "cpl", "msc", "hta", "gadget", "jar", "application", "appref-ms", "app", "appimage", "bin", "run", "elf",
    // shortcuts
    "lnk", "url", "desktop", "scf", "website", "library-ms", "search-ms", "settingcontent-ms", "webloc",
    // installers and packages
    "msi", "msp", "mst", "msu", "msix", "msixbundle", "appx", "appxbundle", "appinstaller", "deb", "rpm", "apk", "pkg", "mpkg", "flatpak", "flatpakref", "snap", "vsix",
    // archives and disk images
    "zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "tbz", "xz", "txz", "zst", "lz", "lzma", "lzh", "arj", "ace", "z", "cab", "iso", "img", "vhd", "vhdx", "dmg", "wim", "war", "ear",
    // libraries and drivers
    "dll", "sys", "ocx", "drv", "ax", "efi", "so", "dylib", "a", "lib", "o", "obj", "class", "node", "pyd",
];

/// A double click runs these today; with Paneldeck as default it only opens them (a note says so).
const SCRIPTS: &[&str] = &["ps1", "bat", "cmd", "btm", "vbs", "vbe", "js", "jse", "wsf", "wsh", "reg", "py", "pyw", "rb", "rbw", "pl", "sh", "bash", "command", "au3", "ahk"];

pub fn blocked(ext: &str) -> bool {
    BLOCKED.contains(&ext)
}

pub fn is_script(ext: &str) -> bool {
    SCRIPTS.contains(&ext)
}

/// Spelling of an extension: trimmed, without leading dots, lowercase; only letters, digits, `+ - _` (so it is safe in
/// registry paths, file names and MIME files).
pub fn normalize(raw: &str) -> Option<String> {
    let e = raw.trim().trim_start_matches("*.").trim_start_matches('.').to_ascii_lowercase();
    let ok = !e.is_empty() && e.len() <= MAX_EXTENSION_LEN && e.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_'));
    ok.then_some(e)
}

/// [`normalize`] plus the blocklist.
pub fn check(raw: &str) -> Result<String, Refused> {
    let e = normalize(raw).ok_or(Refused::Invalid)?;
    if blocked(&e) { Err(Refused::Blocked) } else { Ok(e) }
}

/// Type name of an extension in the system ("Markdown (Paneldeck)").
pub fn type_name(ext: &str, lang: Lang) -> String {
    match LANGUAGES.iter().find(|l| l.exts.contains(&ext)) {
        Some(l) => format!("{} (Paneldeck)", l.name),
        None => format!(
            "{} (Paneldeck)",
            match lang {
                Lang::De => format!("{}-Datei", ext.to_uppercase()),
                Lang::En => format!("{} file", ext.to_uppercase()),
            }
        ),
    }
}

/// Description of the application in the system.
pub fn description(lang: Lang) -> &'static str {
    lang.t("Editor von Paneldeck", "Editor from Paneldeck")
}

/// State of one extension on the system, seen from this instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Registered with this instance's command.
    Mine,
    /// Registered by another Paneldeck (another program or instance) – its command.
    Other(String),
    /// Not (completely) registered.
    Missing,
    /// Registered by this instance under a program path that no longer exists (moved, AppImage update).
    OldPath(String),
}

/// `stored`: command in the system, `want`: this instance's command, `complete`: all other parts of the registration
/// are there, `exists`: does a program file exist.
pub fn classify(stored: Option<&str>, want: &str, complete: bool, exists: &dyn Fn(&str) -> bool) -> State {
    let Some(s) = stored else { return State::Missing };
    if launch::same_command(s, want) {
        return if complete { State::Mine } else { State::Missing };
    }
    let (old, new) = (launch::program_of(s), launch::program_of(want));
    // same arguments (same instance), only the program moved, and the old one is gone
    let rest = |c: &str, p: &str| c.split_once(p).map(|(_, r)| r.trim_start_matches('"').trim().to_lowercase()).unwrap_or_default();
    if !old.is_empty() && !launch::same_path(old, new) && rest(s, old) == rest(want, new) && !exists(old) {
        return State::OldPath(s.to_string());
    }
    State::Other(s.to_string())
}

/// Folders from which opened files are typically foreign: the temp folder (ZIP contents, mail attachments) and
/// `Downloads`. The trust bar adds "not recommended" for them.
pub fn risky_folder(root: &Path, temp: &Path, home: Option<&Path>) -> bool {
    let n = |p: &Path| launch::norm_path(&p.to_string_lossy());
    let r = n(root);
    let under = |base: String| !base.is_empty() && (r == base || r.starts_with(&format!("{base}\\")));
    under(n(temp)) || home.is_some_and(|h| under(n(&h.join("Downloads"))))
}

/// [`risky_folder`] with the folders of this user.
pub fn risky_folder_here(root: &Path) -> bool {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(std::path::PathBuf::from);
    risky_folder(root, &std::env::temp_dir(), home.as_deref())
}

/// UTIs the macOS bundle declares (`tools/package-macos.sh`, rank `Alternate`).
#[cfg_attr(not(test), allow(dead_code))]
pub const MACOS_TYPES: &[&str] = &["public.plain-text", "public.text", "public.source-code", "public.script", "public.shell-script", "net.daringfireball.markdown", "public.json", "public.yaml", "public.xml"];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn setting_is_off_and_empty_by_default_and_normalized() {
        assert_eq!(FileTypes::from_value(None), FileTypes::default());
        assert_eq!(FileTypes::from_value(Some(&json!("x"))), FileTypes::default());
        let t = FileTypes::from_value(Some(&json!({"on": true, "extensions": [".MD", "md", "*.Txt", "exe", "lnk", "a b", "x\\y", "%1", "", 7, "c++"]})));
        assert!(t.on);
        assert_eq!(t.extensions, ["md", "txt", "c++"]);
        assert!(!FileTypes::from_value(Some(&json!({"on": "yes"}))).on);
        assert_eq!(serde_json::to_value(FileTypes::default()).unwrap(), json!({"on": false, "extensions": []}));
        let many: Vec<String> = (0..600).map(|i| format!("x{i}")).collect();
        let mut t = FileTypes::from_value(Some(&json!({"extensions": many})));
        assert_eq!(t.extensions.len(), MAX_EXTENSIONS);
        assert_eq!(t.add("md"), Err(Refused::Full));
        assert_eq!(t.add("x1"), Ok("x1".into()), "already ticked");
    }

    #[test]
    fn blocklist_and_scripts() {
        for e in ["exe", "EXE", ".msi", "lnk", "url", "desktop", "zip", "dll", "so", "appimage", "hta"] {
            assert_eq!(check(e), Err(Refused::Blocked), "{e}");
        }
        for e in ["ps1", "bat", "cmd", "vbs", "js"] {
            assert!(check(e).is_ok() && is_script(e), "{e}");
        }
        assert!(!is_script("md"));
        assert_eq!(check("tar.gz"), Err(Refused::Invalid));
        assert_eq!(check(&"a".repeat(33)), Err(Refused::Invalid));
    }

    #[test]
    fn names() {
        assert_eq!(type_name("md", Lang::De), "Markdown (Paneldeck)");
        assert_eq!(type_name("log", Lang::En), "LOG file (Paneldeck)");
        assert_eq!(type_name("log", Lang::De), "LOG-Datei (Paneldeck)");
    }

    #[test]
    fn states() {
        let want = r#""C:\new\paneldeck.exe" --edit "%1""#;
        let there = |_: &str| true;
        let gone = |_: &str| false;
        assert_eq!(classify(None, want, true, &there), State::Missing);
        assert_eq!(classify(Some(want), want, true, &there), State::Mine);
        assert_eq!(classify(Some(want), want, false, &there), State::Missing);
        let old = r#""C:\old\paneldeck.exe" --edit "%1""#;
        assert_eq!(classify(Some(old), want, true, &gone), State::OldPath(old.into()));
        assert_eq!(classify(Some(old), want, true, &there), State::Other(old.into()));
        let prof = r#""C:\old\paneldeck.exe" --profile work --edit "%1""#;
        assert_eq!(classify(Some(prof), want, true, &gone), State::Other(prof.into()), "another instance");
    }

    #[test]
    fn foreign_folders() {
        let temp = Path::new(r"C:\Users\a\AppData\Local\Temp");
        let home = Path::new(r"C:\Users\a");
        assert!(risky_folder(Path::new(r"C:\Users\a\AppData\Local\Temp\x.zip"), temp, Some(home)));
        assert!(risky_folder(Path::new(r"c:\users\a\downloads"), temp, Some(home)));
        assert!(!risky_folder(Path::new(r"C:\Users\a\Downloads2"), temp, Some(home)));
        assert!(!risky_folder(Path::new(r"C:\Dev"), temp, Some(home)));
    }

    #[test]
    fn waiting_calls_retry_until_the_hub_answers() {
        use std::time::Duration;
        let mut n = 0;
        assert!(crate::hooks::forward_waiting(5, Duration::ZERO, || {
            n += 1;
            n == 3
        }));
        assert_eq!(n, 3);
        n = 0;
        assert!(!crate::hooks::forward_waiting(4, Duration::ZERO, || {
            n += 1;
            false
        }));
        assert_eq!(n, 4);
    }

    #[test]
    fn test_builds_never_touch_the_system() {
        let exe = sys::this_exe();
        assert!(sys::states(&["md".into()]).is_empty() && sys::owned(&exe).is_empty() && sys::backup(&exe).is_empty());
    }

    #[test]
    fn macos_bundle_declares_the_types() {
        let sh = include_str!("../../tools/package-macos.sh");
        for t in MACOS_TYPES {
            assert!(sh.contains(&format!("<string>{t}</string>")), "{t}");
        }
        assert!(sh.contains("<key>CFBundleDocumentTypes</key>") && sh.contains("<string>Alternate</string>"));
    }
}
