//! `resolve_path` (#462, Entscheidung 16): ein Pfad in allen Schreibweisen – Windows, WSL (`\\wsl.localhost\…` und der
//! Linux-Pfad mit Distribution) und Git Bash. `~` und relative Pfade gelten für den Ordner einer Sitzung (`session`).
//!
//! Die Umrechnung selbst macht `targetpath` (dieselbe wie beim Ablegen und Einfügen von Pfaden) mit den bekannten Angaben
//! über WSL; sie startet keine Distribution und fasst die Platte nicht an. Nur `exists` sieht nach, nur auf Wunsch und nur
//! für lokale Pfade (keine Netzlaufwerke, kein WSL) – im Hilfsthread des Hubs.

use crate::mcp::{Group, McpLevel, ToolDef};
use crate::state::t;
use crate::targetpath::{Lookup, PathErr, PathKind};
use crate::wsl;
use serde_json::{json, Value};

pub const NAME: &str = "resolve_path";
const MAX_CHARS: usize = 4096;

type E = (String, String);

pub fn def() -> ToolDef {
    ToolDef {
        name: NAME,
        level: McpLevel::Read,
        group: Group::Always,
        description: "Convert a path between its notations: Windows (C:\\work\\a), WSL (\\\\wsl.localhost\\<distro>\\... and the Linux path), Git Bash (/c/work/a). `session`: read the path as that session would (its shell and WSL distribution; relative paths and ~ are resolved against its current folder and home). `distro`: the path is a Linux path in this WSL distribution. Without both, an absolute Windows or \\\\wsl.localhost path is expected (/mnt/c/... and /c/... work too). Returns `windows`, `wsl` {distro, path}, `git_bash` (null where there is none), `location` (local, wsl, network) and, on Linux/macOS, `native`. Text only: nothing is opened. `exists` = true also reports whether the path exists (`exists`, `is_dir`), only for local paths.",
        schema: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "The path to convert (up to 4096 characters)"},
                "session": {"type": ["integer", "string"], "description": "Session whose shell and folder the path refers to"},
                "distro": {"type": "string", "description": "WSL distribution of a Linux path (not together with session)"},
                "exists": {"type": "boolean", "description": "Also check whether the path exists (local paths only, default false)"}
            },
            "required": ["path"],
            "additionalProperties": false
        }),
    }
}

/// Bezug der Sitzung: Pfadart ihrer Shell und aktueller Ordner.
#[derive(Clone, Debug)]
pub struct Base {
    pub kind: PathKind,
    pub cwd: String,
}

/// Ergebnis der Umrechnung.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// Pfad für dieses Betriebssystem (Windows- bzw. UNC-Schreibweise, unter Linux/macOS der Pfad selbst).
    pub native: String,
    pub location: &'static str,
    windows: Option<String>,
    wsl: Option<(String, String)>,
    git_bash: Option<String>,
}

impl Resolved {
    pub fn json(&self) -> Value {
        let mut v = json!({
            "windows": self.windows,
            "wsl": self.wsl.as_ref().map(|(d, p)| json!({"distro": d, "path": p})),
            "git_bash": self.git_bash,
            "location": self.location,
        });
        if self.windows.is_none() {
            v["native"] = json!(self.native);
        }
        v
    }
}

fn bad(msg: impl Into<String>) -> E {
    ("bad_args".into(), msg.into())
}

fn convert_error(e: PathErr) -> E {
    bad(e.message(crate::state::lang()))
}

fn is_unc(p: &str) -> bool {
    p.starts_with(r"\\") || p.starts_with("//")
}

fn is_relative(p: &str) -> bool {
    !(p.starts_with(['/', '\\', '~']) || wsl::drive_parts(p).is_some())
}

/// `.` und `..` auflösen (rein textlich) und Trenner vereinheitlichen; `..` führt nie über die Wurzel hinaus.
fn clean(p: &str, windows: bool) -> String {
    let (prefix, rest, sep): (String, &str, char) = if !windows {
        ("/".into(), p, '/')
    } else if let Some((d, _)) = wsl::drive_parts(p) {
        let q = p.strip_prefix(r"\\?\").or_else(|| p.strip_prefix("//?/")).unwrap_or(p);
        (format!("{}:\\", d.to_ascii_uppercase()), &q[2..], '\\')
    } else {
        // `\\server\share\…`: Server und Freigabe gehören zur Wurzel.
        let mut it = p.splitn(5, ['\\', '/']);
        let (_, _, server, share) = (it.next(), it.next(), it.next().unwrap_or(""), it.next().unwrap_or(""));
        (format!(r"\\{server}\{share}\"), it.next().unwrap_or(""), '\\')
    };
    let mut parts: Vec<&str> = Vec::new();
    for c in rest.split(|c| c == '/' || (windows && c == '\\')) {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    format!("{prefix}{}", parts.join(&sep.to_string()))
}

/// Umrechnen (rein). `base` = Sitzung, `distro` = Linux-Pfad in dieser Distribution.
pub fn resolve(input: &str, base: Option<&Base>, distro: Option<&str>, lk: &dyn Lookup) -> Result<Resolved, E> {
    let p = input.trim();
    if p.is_empty() {
        return Err(bad(t("path fehlt.", "path is missing.")));
    }
    if p.chars().count() > MAX_CHARS || p.chars().any(char::is_control) {
        return Err(bad(t("path ist zu lang oder enthält Steuerzeichen.", "path is too long or contains control characters.")));
    }
    let kind = match (base, distro) {
        (Some(_), Some(_)) => return Err(bad(t("Entweder session oder distro angeben, nicht beides.", "Give either session or distro, not both."))),
        (Some(b), None) => b.kind.clone(),
        (None, Some(d)) if !wsl::valid_distro(d) => return Err(bad(t("distro ist kein gültiger Name einer WSL-Distribution.", "distro is not a valid WSL distribution name."))),
        (None, Some(d)) => PathKind::Wsl { distro: Some(d.to_string()) },
        // Ohne Bezug: Windows; `/c/…` ist dann die Schreibweise von Git Bash.
        (None, None) if !cfg!(windows) && !cfg!(test) => PathKind::Native,
        (None, None) if p.starts_with('/') && !is_unc(p) && wsl::mounted_drive(p, wsl::DEFAULT_MOUNT).is_none() => {
            if wsl::mounted_drive(p, "/").is_none() {
                return Err(bad(t("Bei einem Linux-Pfad session oder distro angeben – sonst ist unklar, wo er liegt.", "For a Linux path give session or distro – otherwise it is unclear where it is.")));
            }
            PathKind::Msys { root: None }
        }
        (None, None) => PathKind::Windows { cmd: false },
    };
    // Relativ: an den Ordner der Sitzung hängen, beides in deren Schreibweise.
    let full = if is_relative(p) {
        // `C:x` (laufwerksrelativ) ist nicht eindeutig.
        if p.as_bytes().get(1) == Some(&b':') && p.as_bytes()[0].is_ascii_alphabetic() && !matches!(kind, PathKind::Wsl { .. } | PathKind::Native) {
            return Err(bad(t("Laufwerksrelative Pfade (C:x) lassen sich nicht auflösen.", "Drive-relative paths (C:x) cannot be resolved.")));
        }
        let cwd = base.map(|b| b.cwd.trim()).filter(|c| !c.is_empty()).ok_or_else(|| bad(t("Ein relativer Pfad braucht session (mit bekanntem Ordner).", "A relative path needs session (with a known folder).")))?;
        format!("{}/{p}", cwd.trim_end_matches(['/', '\\']))
    } else if p.starts_with('\\') && !is_unc(p) {
        // `\ordner`: Wurzel des Laufwerks der Sitzung.
        let cwd = base.map(|b| b.cwd.as_str()).unwrap_or("");
        let (d, _) = wsl::drive_parts(cwd).ok_or_else(|| bad(t("Das Laufwerk fehlt.", "The drive is missing.")))?;
        format!("{d}:{p}")
    } else {
        p.to_string()
    };
    if kind == PathKind::Native {
        let native = kind.to_windows_with(&full, lk).map_err(convert_error)?;
        return Ok(Resolved { native: clean(&native, false), location: "local", windows: None, wsl: None, git_bash: None });
    }
    let win = kind.to_windows_with(&full, lk).map_err(convert_error)?;
    if let Some((d, linux)) = wsl::unc_to_linux(&win) {
        let linux = clean(&linux, false);
        // `/mnt/c/../../etc` und Ähnliches: nach dem Bereinigen kann der Pfad auf ein Laufwerk zeigen.
        let mount = lk.wsl_mount(&d).unwrap_or_else(|| wsl::DEFAULT_MOUNT.to_string());
        if let Some((drive, rest)) = wsl::mounted_drive(&linux, &mount) {
            return Ok(on_drive(&format!("{}:\\{}", drive.to_ascii_uppercase(), rest.join("\\")), Some((d, mount))));
        }
        let unc = wsl::linux_to_unc(&d, &linux);
        let git_bash = unc.replace('\\', "/");
        return Ok(Resolved { native: unc.clone(), location: "wsl", windows: Some(unc), wsl: Some((d, linux)), git_bash: Some(git_bash) });
    }
    if wsl::drive_parts(&win).is_some() {
        let target = kind.distro_with(lk).map(|d| {
            let m = lk.wsl_mount(&d).unwrap_or_else(|| wsl::DEFAULT_MOUNT.to_string());
            (d, m)
        });
        return Ok(on_drive(&clean(&win, true), target));
    }
    if is_unc(&win) {
        // Gerätepfade (`\\.\…`, `\\?\…`) sind keine Dateien.
        if win.replace('/', "\\").starts_with(r"\\.\") || win.replace('/', "\\").starts_with(r"\\?\") {
            return Err(bad(t("Gerätepfade werden nicht umgerechnet.", "Device paths are not converted.")));
        }
        let w = clean(&win, true);
        let git_bash = w.replace('\\', "/");
        return Ok(Resolved { native: w.clone(), location: "network", windows: Some(w), wsl: None, git_bash: Some(git_bash) });
    }
    Err(convert_error(PathErr::NotConvertible))
}

/// Pfad auf einem Windows-Laufwerk; `wsl` = Distribution, aus deren Sicht gefragt wurde, und ihr Einhängepunkt.
fn on_drive(win: &str, target: Option<(String, String)>) -> Resolved {
    let (d, parts) = wsl::drive_parts(win).unwrap_or(('c', Vec::new()));
    let git_bash = if parts.is_empty() { format!("/{d}") } else { format!("/{d}/{}", parts.join("/")) };
    let wsl = target.and_then(|(distro, mount)| wsl::windows_to_linux_at(win, &mount).map(|l| (distro, l)));
    Resolved { native: win.to_string(), location: "local", windows: Some(win.to_string()), wsl, git_bash: Some(git_bash) }
}

/// Lässt sich `exists` hier beantworten? Nur lokale Pfade ohne Geräte (Regeln von `editor_open`, `agent_path`).
pub fn can_check(r: &Resolved) -> Result<(), E> {
    if r.location != "local" {
        return Err(bad(t("exists geht nur für lokale Pfade (kein WSL, kein Netzwerk).", "exists only works for local paths (no WSL, no network).")));
    }
    crate::editor_svc::agent_path::check_syntax(&r.native).map(|_| ())
}

/// `exists` beantworten (Plattenzugriff: nur im Hilfsthread). Ein verbundenes Netzlaufwerk zählt als Netzwerk.
pub fn add_exists(mut v: Value, native: &str) -> Result<Value, E> {
    let network = |p: &std::path::Path| std::fs::canonicalize(p).is_ok_and(|c| c.to_string_lossy().to_uppercase().starts_with(r"\\?\UNC\"));
    let path = std::path::Path::new(native);
    if path.ancestors().last().is_some_and(network) {
        return Err(bad(t("exists geht nur für lokale Pfade (kein WSL, kein Netzwerk).", "exists only works for local paths (no WSL, no network).")));
    }
    let m = std::fs::symlink_metadata(path).ok();
    v["exists"] = json!(m.is_some());
    v["is_dir"] = json!(m.is_some_and(|m| m.is_dir()));
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lk;
    impl Lookup for Lk {
        fn wsl_home(&self, d: &str) -> Option<String> {
            (d == "Ubuntu").then(|| "/home/me".to_string())
        }
        fn wsl_mount(&self, _d: &str) -> Option<String> {
            None
        }
        fn default_distro(&self) -> Option<String> {
            Some("Ubuntu".into())
        }
        fn win_home(&self) -> String {
            r"C:\Users\me".into()
        }
        fn win_temp(&self) -> String {
            r"C:\Temp".into()
        }
    }

    fn base(kind: PathKind, cwd: &str) -> Base {
        Base { kind, cwd: cwd.into() }
    }

    fn j(p: &str, b: Option<&Base>, d: Option<&str>) -> Value {
        resolve(p, b, d, &Lk).unwrap_or_else(|e| panic!("{p}: {e:?}")).json()
    }

    #[test]
    fn absolute_paths_in_every_notation() {
        for p in [r"C:\work\a.txt", "c:/work/a.txt", "/mnt/c/work/a.txt", "/c/work/a.txt", r"C:\work\x\..\.\a.txt", r"\\?\C:\work\a.txt"] {
            assert_eq!(j(p, None, None), json!({"windows": r"C:\work\a.txt", "wsl": null, "git_bash": "/c/work/a.txt", "location": "local"}), "{p}");
        }
        let want = json!({"windows": r"\\wsl.localhost\Ubuntu\home\me\a", "wsl": {"distro": "Ubuntu", "path": "/home/me/a"}, "git_bash": "//wsl.localhost/Ubuntu/home/me/a", "location": "wsl"});
        for (p, d) in [(r"\\wsl$\Ubuntu\home\me\a", None), (r"\\wsl.localhost\Ubuntu\home\me\a", None), ("/home/me/a", Some("Ubuntu")), ("~/a", Some("Ubuntu")), ("/home/x/../me/./a", Some("Ubuntu"))] {
            assert_eq!(j(p, None, d), want, "{p}");
        }
        assert_eq!(j("/mnt/c/work", None, Some("Ubuntu"))["wsl"]["path"], "/mnt/c/work");
        assert_eq!(j("/home/../mnt/c/work", None, Some("Ubuntu"))["windows"], r"C:\work");
        assert_eq!(j(r"\\srv\share\a\..\..\..\b", None, None)["windows"], r"\\srv\share\b", "nie über die Freigabe hinaus");
        assert_eq!(j(r"C:\..\..\a", None, None)["windows"], r"C:\a");
    }

    #[test]
    fn a_session_gives_the_folder_and_the_shell() {
        let ps = base(PathKind::Windows { cmd: false }, r"C:\work\app");
        assert_eq!(j("src/main.rs", Some(&ps), None)["windows"], r"C:\work\app\src\main.rs");
        assert_eq!(j(r"..\lib", Some(&ps), None)["git_bash"], "/c/work/lib");
        assert_eq!(j(r"\tmp", Some(&ps), None)["windows"], r"C:\tmp");
        assert_eq!(j("~", Some(&ps), None)["windows"], r"C:\Users\me");
        let w = base(PathKind::Wsl { distro: Some("Ubuntu".into()) }, "/home/me/app");
        assert_eq!(j("src", Some(&w), None)["wsl"]["path"], "/home/me/app/src");
        assert_eq!(j("~/x", Some(&w), None)["windows"], r"\\wsl.localhost\Ubuntu\home\me\x");
        assert_eq!(j(r"C:\work", Some(&w), None)["wsl"]["path"], "/mnt/c/work");
        let g = base(PathKind::Msys { root: Some(r"C:\Git".into()) }, "/c/work");
        assert_eq!(j("a", Some(&g), None)["windows"], r"C:\work\a");
        assert_eq!(j("/usr/bin", Some(&g), None)["windows"], r"C:\Git\usr\bin");
    }

    #[test]
    fn unclear_paths_are_refused() {
        let ps = base(PathKind::Windows { cmd: false }, "");
        for (p, b, d) in [
            ("", None, None),
            ("src/a", None, None),
            ("src/a", Some(&ps), None),
            ("/home/me", None, None),
            ("C:x", None, None),
            (r"\x", None, None),
            (r"\\.\pipe\x", None, None),
            ("a\u{7}b", None, None),
            ("/x", Some(&ps), Some("Ubuntu")),
            ("/x", None, Some("bad name;")),
        ] {
            assert_eq!(resolve(p, b, d, &Lk).unwrap_err().0, "bad_args", "{p}");
        }
        assert!(resolve(&"a".repeat(5000), None, None, &Lk).is_err());
    }

    #[test]
    fn exists_only_for_local_files() {
        for (p, d) in [("/home/me", Some("Ubuntu")), (r"\\srv\share\x", None)] {
            assert!(can_check(&resolve(p, None, d, &Lk).unwrap()).is_err(), "{p}");
        }
        if cfg!(windows) {
            assert!(can_check(&resolve(r"C:\work\a", None, None, &Lk).unwrap()).is_ok());
        }
        let dir = std::env::temp_dir();
        let v = add_exists(json!({}), &dir.to_string_lossy()).unwrap();
        assert_eq!((v["exists"].as_bool(), v["is_dir"].as_bool()), (Some(true), Some(true)));
        assert_eq!(add_exists(json!({}), &dir.join("pd-none-462").to_string_lossy()).unwrap()["exists"], false);
    }
}
