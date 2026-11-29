//! Server des Projekts selbst (#397, 3.5.0): `node_modules/.bin` (npm-Hüllen, unter Windows `.cmd`), `.venv`
//! (`Scripts\` unter Windows, `bin/` sonst) und `vendor/bin` (Composer, unter Windows `.bat`) – nur in der
//! Projektwurzel des Dokuments (nie darüber), nur für die eingebauten Server der Sprache (`servers::known`), nie für
//! abgewählte. Ob sie verwendet werden, entscheidet der Nutzer einmal je Ordner (Hinweisleiste, `trust.json`); diese
//! Suche führt nie etwas aus: die Version kommt nur aus Metadaten (`package.json` des Pakets der Hülle,
//! `<dist>-<version>.dist-info` mit dem Programm in `entry_points.txt`, `vendor/composer/installed.json`).
//!
//! Sicherheit: Wurzel nur als gewöhnlicher lokaler Pfad (kein UNC, `\\?\`, `\\.\`, kein `:` außer dem Laufwerk, kein
//! `..`), der echte Pfad der Datei (Verknüpfungen und Junctions aufgelöst) muss in der echten Wurzel liegen und eine
//! gewöhnliche Datei sein; unter Windows wird eine Verknüpfung als Datei selbst abgelehnt. Hüllen (`.cmd`/`.bat`)
//! laufen über die Regeln von [`servers::launch_for`]; mit Sonderzeichen von cmd im Pfad zählt die Datei nicht. Alles
//! läuft im Hintergrund (Plattenzugriffe), nie im UI-Thread. WSL-Projekte: (noch) keine Server des Projekts.

use super::servers;
use std::path::{Path, PathBuf};

/// Wo ein Server des Projekts lag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// `node_modules/.bin` (npm, pnpm, Yarn ohne PnP)
    Npm,
    /// `.venv` (Python)
    Venv,
    /// `vendor/bin` (Composer)
    Composer,
}

impl Place {
    pub const ALL: [Place; 3] = [Place::Npm, Place::Venv, Place::Composer];

    /// Relativer Pfad des Programms `prog` in der Wurzel und die Endung (für [`servers::launch_for`]).
    fn rel(self, prog: &str) -> (PathBuf, &'static str) {
        let win = cfg!(windows);
        match (self, win) {
            (Place::Npm, true) => (Path::new("node_modules").join(".bin").join(format!("{prog}.cmd")), ".cmd"),
            (Place::Npm, false) => (Path::new("node_modules").join(".bin").join(prog), ""),
            (Place::Venv, true) => (Path::new(".venv").join("Scripts").join(format!("{prog}.exe")), ".exe"),
            (Place::Venv, false) => (Path::new(".venv").join("bin").join(prog), ""),
            (Place::Composer, true) => (Path::new("vendor").join("bin").join(format!("{prog}.bat")), ".bat"),
            (Place::Composer, false) => (Path::new("vendor").join("bin").join(prog), ""),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Place::Npm => "node_modules/.bin",
            Place::Venv => ".venv",
            Place::Composer => "vendor/bin",
        }
    }
}

/// Ein gefundener Server des Projekts.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// Kennung des eingebauten Servers (`servers::known`).
    pub id: String,
    pub place: Place,
    /// Gefundene Datei (Hülle bzw. Programm) in der Wurzel.
    pub file: PathBuf,
    /// Version aus den Metadaten (bereinigt); `None` = unbekannt.
    pub version: Option<String>,
    pub launch: servers::Launch,
}

/// Höchstgrößen der gelesenen Metadaten.
const MAX_SHIM: u64 = 64 << 10;
const MAX_PACKAGE_JSON: u64 = 1 << 20;
const MAX_INSTALLED_JSON: u64 = 32 << 20;
const MAX_ENTRY_POINTS: u64 = 256 << 10;
/// Höchstens so viele Einträge in `site-packages` werden angesehen.
const MAX_DIST_SCAN: usize = 5000;

/// Taugt `root` für Server des Projekts? Nur gewöhnliche absolute lokale Pfade.
pub fn allowed_root(root: &Path) -> bool {
    if !root.is_absolute() || root.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir)) {
        return false;
    }
    let s = root.to_string_lossy();
    if s.chars().any(char::is_control) {
        return false;
    }
    if cfg!(windows) {
        // kein UNC/WSL, kein `\\?\`/`\\.\`, kein Datenstrom (`:` nur als Laufwerk)
        if s.starts_with("\\\\") || s.starts_with("//") || s.get(2..).is_some_and(|r| r.contains(':')) {
            return false;
        }
    }
    true
}

/// Server des Projekts für `lang` in `root` suchen (erster eingebauter, nicht abgewählter Server, je Ort in der
/// Reihenfolge von [`Place::ALL`]). `system32` = Ordner von `cmd.exe` für Hüllen.
pub fn find(root: &Path, lang: &str, disabled: &[String], system32: &Path) -> Option<Found> {
    if !allowed_root(root) {
        return None;
    }
    let canon_root = std::fs::canonicalize(root).ok()?;
    let no_file = |_: &Path| None;
    let env = servers::Env { path: Vec::new(), exts: Vec::new(), project: Some(root), system32: system32.to_path_buf(), rustup_size: None, is_file: &no_file };
    for k in servers::known(lang).iter().filter(|k| !disabled.iter().any(|d| d == k.id)) {
        for place in Place::ALL {
            let (rel, ext) = place.rel(k.program);
            let file = root.join(rel);
            let Some(size) = checked_file(&canon_root, &file) else { continue };
            let launch = servers::launch_for(&file, ext, k.args.iter().map(|s| s.to_string()).collect(), &env, size);
            if launch.invalid.is_some() {
                continue;
            }
            let version = match place {
                Place::Npm => npm_version(root, &canon_root, &file, k.program),
                Place::Venv => venv_version(root, &canon_root, k.program),
                Place::Composer => composer_version(root, &canon_root, k.program),
            };
            return Some(Found { id: k.id.to_string(), place, file, version: version.and_then(|v| clean_version(&v)), launch });
        }
    }
    None
}

/// Größe von `file`, wenn es eine gewöhnliche Datei ist, deren echter Pfad in `canon_root` liegt (unter Windows nicht
/// selbst eine Verknüpfung).
fn checked_file(canon_root: &Path, file: &Path) -> Option<u64> {
    let lm = std::fs::symlink_metadata(file).ok()?;
    if cfg!(windows) && (lm.file_type().is_symlink() || !lm.is_file()) {
        return None;
    }
    let canon = std::fs::canonicalize(file).ok()?;
    if !inside(canon_root, &canon) {
        return None;
    }
    let m = std::fs::metadata(&canon).ok()?;
    m.is_file().then_some(m.len())
}

/// Liegt `p` (echter Pfad) unterhalb von `root` (echter Pfad)?
fn inside(root: &Path, p: &Path) -> bool {
    p != root && p.starts_with(root)
}

/// Kleine Datei lesen, wenn sie in der Wurzel liegt (echter Pfad) und nicht größer als `max` ist.
fn read_small(canon_root: &Path, p: &Path, max: u64) -> Option<Vec<u8>> {
    let canon = std::fs::canonicalize(p).ok()?;
    if !inside(canon_root, &canon) {
        return None;
    }
    let m = std::fs::metadata(&canon).ok()?;
    if !m.is_file() || m.len() > max {
        return None;
    }
    std::fs::read(&canon).ok()
}

/// Version für die Anzeige: höchstens 64 Zeichen aus `[A-Za-z0-9.+-_~]` (die Datei gehört dem Projekt).
pub fn clean_version(v: &str) -> Option<String> {
    let v = v.trim();
    let v = v.strip_prefix('v').filter(|r| r.starts_with(|c: char| c.is_ascii_digit())).unwrap_or(v);
    if v.is_empty() || v.len() > 64 || !v.chars().all(|c| c.is_ascii_alphanumeric() || ".+-_~".contains(c)) {
        return None;
    }
    Some(v.to_string())
}

/// Paketname aus dem Ziel einer npm-Hülle (`..\typescript-language-server\lib\cli.mjs`,
/// `../.pnpm/x@1/node_modules/@scope/pkg/bin/x.js`): der Teil nach dem letzten `node_modules/` bzw. nach `../`.
pub fn package_from_target(t: &str) -> Option<String> {
    let t = t.replace('\\', "/");
    let rest = match t.rfind("node_modules/") {
        Some(i) => &t[i + "node_modules/".len()..],
        None => {
            let i = t.find("../")?;
            &t[i + 3..]
        }
    };
    let mut parts = rest.split('/').filter(|p| !p.is_empty());
    let first = parts.next()?;
    let name = if first.starts_with('@') { format!("{first}/{}", parts.next()?) } else { first.to_string() };
    valid_package(&name).then_some(name)
}

/// Gültiger npm-Paketname (ein Teil, mit Scope zwei), ohne `.`/`..` und Sonderzeichen.
fn valid_package(n: &str) -> bool {
    let parts: Vec<&str> = n.split('/').collect();
    let ok = |p: &str| !p.is_empty() && p != "." && p != ".." && p.len() <= 214 && p.chars().all(|c| c.is_ascii_alphanumeric() || "-._~@".contains(c));
    match parts.as_slice() {
        [a] => ok(a) && !a.starts_with('@'),
        [s, a] => s.starts_with('@') && ok(s) && ok(a) && !a.starts_with('@'),
        _ => false,
    }
}

/// Ziel einer npm-Hülle: unter Windows aus dem Text der `.cmd` (der Pfad mit `dp0` und `..` in Anführungszeichen),
/// sonst das Ziel der Verknüpfung in `.bin`.
fn shim_target(canon_root: &Path, shim: &Path) -> Option<String> {
    if cfg!(windows) {
        let text = String::from_utf8_lossy(&read_small(canon_root, shim, MAX_SHIM)?).to_string();
        text.split('"').skip(1).step_by(2).find(|q| q.contains("dp0") && q.contains("..")).map(str::to_string)
    } else {
        std::fs::read_link(shim).ok().map(|p| p.to_string_lossy().to_string())
    }
}

fn npm_version(root: &Path, canon_root: &Path, shim: &Path, prog: &str) -> Option<String> {
    let mut names: Vec<String> = shim_target(canon_root, shim).and_then(|t| package_from_target(&t)).into_iter().collect();
    if valid_package(prog) && !names.iter().any(|n| n == prog) {
        names.push(prog.to_string());
    }
    names.iter().find_map(|n| {
        let mut p = root.join("node_modules");
        for part in n.split('/') {
            p.push(part);
        }
        let v: serde_json::Value = serde_json::from_slice(&read_small(canon_root, &p.join("package.json"), MAX_PACKAGE_JSON)?).ok()?;
        v.get("version").and_then(serde_json::Value::as_str).map(str::to_string)
    })
}

/// Ordner `site-packages` der `.venv` (Windows `Lib\site-packages`, sonst `lib/python*/site-packages`).
fn site_packages(root: &Path) -> Vec<PathBuf> {
    let venv = root.join(".venv");
    if cfg!(windows) {
        return vec![venv.join("Lib").join("site-packages")];
    }
    let Ok(rd) = std::fs::read_dir(venv.join("lib")) else { return Vec::new() };
    rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("python")).take(8).map(|e| e.path().join("site-packages")).collect()
}

/// Steht `prog` im Abschnitt `[console_scripts]` von `entry_points.txt`?
pub fn provides_script(entry_points: &str, prog: &str) -> bool {
    let mut in_scripts = false;
    for l in entry_points.lines() {
        let l = l.trim();
        if l.starts_with('[') {
            in_scripts = l == "[console_scripts]";
            continue;
        }
        if in_scripts && let Some((name, _)) = l.split_once('=') && name.trim() == prog {
            return true;
        }
    }
    false
}

fn venv_version(root: &Path, canon_root: &Path, prog: &str) -> Option<String> {
    for sp in site_packages(root) {
        let Ok(rd) = std::fs::read_dir(&sp) else { continue };
        for e in rd.flatten().take(MAX_DIST_SCAN) {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(stem) = name.strip_suffix(".dist-info") else { continue };
            let Some(bytes) = read_small(canon_root, &e.path().join("entry_points.txt"), MAX_ENTRY_POINTS) else { continue };
            if provides_script(&String::from_utf8_lossy(&bytes), prog) {
                return stem.split_once('-').map(|(_, v)| v.to_string());
            }
        }
    }
    None
}

/// Version aus `vendor/composer/installed.json` (Composer 2: `{"packages": […]}`, Composer 1: `[…]`): das Paket,
/// dessen `bin` das Programm nennt.
pub fn composer_version_in(json: &[u8], prog: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let list = v.get("packages").and_then(serde_json::Value::as_array).or_else(|| v.as_array())?;
    list.iter().find_map(|p| {
        let bins = p.get("bin")?.as_array()?;
        bins.iter().filter_map(serde_json::Value::as_str).any(|b| b.rsplit(['/', '\\']).next() == Some(prog)).then(|| p.get("version").and_then(serde_json::Value::as_str).map(str::to_string))?
    })
}

fn composer_version(root: &Path, canon_root: &Path, prog: &str) -> Option<String> {
    let bytes = read_small(canon_root, &root.join("vendor").join("composer").join("installed.json"), MAX_INSTALLED_JSON)?;
    composer_version_in(&bytes, prog)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pd-projsrv-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // in der echten Form (macOS: /var → /private/var), wie `find_root` sie liefert
        std::fs::canonicalize(&d).map(|c| PathBuf::from(c.to_string_lossy().trim_start_matches(r"\\?\"))).unwrap_or(d)
    }

    fn put(p: &Path, b: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b).unwrap();
    }

    const CMD_SHIM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\..\\typescript-language-server\\lib\\cli.mjs\" %*\r\n";

    #[test]
    fn package_names_come_from_the_shim_target() {
        assert_eq!(package_from_target(r"%dp0%\..\typescript-language-server\lib\cli.mjs").as_deref(), Some("typescript-language-server"));
        assert_eq!(package_from_target("../pyright/index.js").as_deref(), Some("pyright"));
        assert_eq!(package_from_target(r"%~dp0\..\.pnpm\typescript-language-server@4.3.3\node_modules\typescript-language-server\lib\cli.mjs").as_deref(), Some("typescript-language-server"));
        assert_eq!(package_from_target("../@typescript/native-preview/bin/tsgo.js").as_deref(), Some("@typescript/native-preview"));
        for bad in ["../../evil/x.js", "%dp0%\\..\\..\\x", "no-dots", "../@scope", "../a b/x", "../a%b/x"] {
            assert!(package_from_target(bad).is_none(), "{bad}");
        }
        assert_eq!(clean_version(" v4.3.3 ").as_deref(), Some("4.3.3"));
        assert_eq!(clean_version("1.0.0-rc.1+build").as_deref(), Some("1.0.0-rc.1+build"));
        assert!(clean_version("1.0\u{1b}[31m").is_none() && clean_version("").is_none() && clean_version(&"9".repeat(65)).is_none());
        assert!(provides_script("[console_scripts]\npylsp = pylsp.__main__:main\n\n[pylsp]\nx = y\n", "pylsp"));
        assert!(!provides_script("[gui_scripts]\npylsp = a:b\n[console_scripts]\npylsp2 = a:b\n", "pylsp"));
        let c2 = br#"{"packages": [{"name": "a/b", "version": "1.0.0", "bin": ["bin/other"]}, {"name": "phpactor/phpactor", "version": "2025.03.28.0", "bin": ["bin/phpactor"]}]}"#;
        assert_eq!(composer_version_in(c2, "phpactor").as_deref(), Some("2025.03.28.0"));
        assert_eq!(composer_version_in(br#"[{"name": "x/y", "version": "v2.1.0", "bin": ["phpactor"]}]"#, "phpactor").as_deref(), Some("v2.1.0"));
        assert!(composer_version_in(b"{kaputt", "phpactor").is_none());
    }

    #[test]
    fn project_servers_are_found_only_in_the_root_with_their_version() {
        let root = tmp("find");
        let sys32 = PathBuf::from(r"C:\Windows\System32");
        assert!(find(&root, "typescript", &[], &sys32).is_none(), "leer: nichts");
        // npm (Hülle + package.json des Pakets)
        let (shim, shim_body): (PathBuf, &[u8]) = if cfg!(windows) { (root.join(r"node_modules\.bin\typescript-language-server.cmd"), CMD_SHIM.as_bytes()) } else { (root.join("node_modules/.bin/typescript-language-server"), b"#!/usr/bin/env node\n") };
        put(&shim, shim_body);
        let f = find(&root, "typescript", &[], &sys32).unwrap();
        assert_eq!((f.id.as_str(), f.place, f.version.clone()), ("typescript-language-server", Place::Npm, None), "Version unbekannt ohne package.json");
        put(&root.join("node_modules").join("typescript-language-server").join("package.json"), br#"{"name": "typescript-language-server", "version": "4.3.3"}"#);
        let f = find(&root, "typescript", &[], &sys32).unwrap();
        assert_eq!(f.version.as_deref(), Some("4.3.3"));
        assert_eq!(f.file, shim);
        if cfg!(windows) {
            assert_eq!(f.launch.program, sys32.join("cmd.exe"), "Hülle über cmd");
            assert_eq!(f.launch.raw_tail.as_deref(), Some(format!("\"\"{}\" --stdio\"", shim.display()).as_str()));
        } else {
            assert_eq!(f.launch.program, shim);
        }
        // abgewählt: nicht; unbekannte Sprache: nicht
        assert!(find(&root, "typescript", &["typescript-language-server".into(), "tsgo".into()], &sys32).is_none());
        assert!(find(&root, "nosuchlang", &[], &sys32).is_none());
        // nur in der Wurzel: ein Unterordner als Wurzel sieht die Hülle des übergeordneten Projekts nicht
        let sub = root.join("packages").join("app");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(find(&sub, "typescript", &[], &sys32).is_none(), "nie über der Wurzel");
        // .venv mit dist-info
        let venv_exe = if cfg!(windows) { root.join(r".venv\Scripts\pylsp.exe") } else { root.join(".venv/bin/pylsp") };
        put(&venv_exe, b"MZ launcher");
        let sp = if cfg!(windows) { root.join(r".venv\Lib\site-packages") } else { root.join(".venv/lib/python3.12/site-packages") };
        put(&sp.join("python_lsp_server-1.12.0.dist-info").join("entry_points.txt"), b"[console_scripts]\npylsp = pylsp.__main__:main\n");
        put(&sp.join("other-9.9.dist-info").join("entry_points.txt"), b"[console_scripts]\nother = a:b\n");
        let f = find(&root, "python", &[], &sys32).unwrap();
        assert_eq!((f.id.as_str(), f.place, f.version.as_deref()), ("pylsp", Place::Venv, Some("1.12.0")));
        assert_eq!(f.launch.program, venv_exe);
        assert_eq!(f.launch.args, Vec::<String>::new());
        // Composer
        let bin = if cfg!(windows) { root.join(r"vendor\bin\phpactor.bat") } else { root.join("vendor/bin/phpactor") };
        put(&bin, b"@php \"%~dp0phpactor\" %*\r\n");
        put(&root.join("vendor").join("composer").join("installed.json"), br#"{"packages": [{"name": "phpactor/phpactor", "version": "2025.03.28.0", "bin": ["bin/phpactor"]}]}"#);
        let f = find(&root, "php", &[], &sys32).unwrap();
        assert_eq!((f.place, f.version.as_deref()), (Place::Composer, Some("2025.03.28.0")));
        if cfg!(windows) {
            assert!(f.launch.raw_tail.as_deref().is_some_and(|t| t.ends_with(" language-server\"")), "{:?}", f.launch.raw_tail);
        } else {
            assert_eq!(f.launch.args, vec!["language-server".to_string()]);
        }
        // ein Ordner statt einer Datei zählt nicht
        let dir_not_file = if cfg!(windows) { root.join(r"node_modules\.bin\yaml-language-server.cmd") } else { root.join("node_modules/.bin/yaml-language-server") };
        std::fs::create_dir_all(&dir_not_file).unwrap();
        assert!(find(&root, "yaml", &[], &sys32).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unsafe_roots_and_paths_leaving_the_root_are_refused() {
        assert!(!allowed_root(Path::new("relative")));
        if cfg!(windows) {
            for bad in [r"\\server\share\proj", r"\\?\C:\proj", r"\\.\C:\proj", r"\\wsl.localhost\Ubuntu\home\u", r"C:\proj:stream", r"C:\a\..\b"] {
                assert!(!allowed_root(Path::new(bad)), "{bad}");
            }
            assert!(allowed_root(Path::new(r"C:\work\proj")));
        } else {
            assert!(!allowed_root(Path::new("/a/../b")));
            assert!(allowed_root(Path::new("/work/proj")));
        }
        let sys32 = PathBuf::from(r"C:\Windows\System32");
        // Sonderzeichen von cmd im Pfad einer Hülle: nicht verwendet
        #[cfg(windows)]
        {
            let root = tmp("pct").join("100%");
            put(&root.join(r"node_modules\.bin\typescript-language-server.cmd"), CMD_SHIM.as_bytes());
            assert!(find(&root, "typescript", &[], &sys32).is_none(), "% im Pfad");
            let _ = std::fs::remove_dir_all(root.parent().unwrap());
        }
        // Junction/Verknüpfung, die aus der Wurzel führt: abgelehnt
        let outside = tmp("outside");
        let root = tmp("link");
        let exe = if cfg!(windows) { outside.join(r"Scripts\pylsp.exe") } else { outside.join("bin/pylsp") };
        put(&exe, b"MZ");
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(root.join(".venv")).arg(&outside).output().is_ok_and(|o| o.status.success());
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, root.join(".venv")).is_ok();
        if linked {
            assert!(root.join(".venv").join(if cfg!(windows) { r"Scripts\pylsp.exe" } else { "bin/pylsp" }).is_file());
            assert!(find(&root, "python", &[], &sys32).is_none(), "führt aus der Wurzel");
        }
        // Unix: Verknüpfung in .bin innerhalb der Wurzel (wie npm sie anlegt) zählt
        #[cfg(unix)]
        {
            put(&root.join("node_modules/typescript-language-server/lib/cli.mjs"), b"#!/usr/bin/env node\n");
            put(&root.join("node_modules/typescript-language-server/package.json"), br#"{"version": "4.3.3"}"#);
            std::fs::create_dir_all(root.join("node_modules/.bin")).unwrap();
            std::os::unix::fs::symlink("../typescript-language-server/lib/cli.mjs", root.join("node_modules/.bin/typescript-language-server")).unwrap();
            assert_eq!(find(&root, "typescript", &[], &sys32).unwrap().version.as_deref(), Some("4.3.3"));
            std::os::unix::fs::symlink("/bin/sh", root.join("node_modules/.bin/yaml-language-server")).unwrap();
            assert!(find(&root, "yaml", &[], &sys32).is_none(), "Ziel außerhalb");
        }
        #[cfg(windows)]
        let _ = std::process::Command::new("cmd").args(["/c", "rmdir"]).arg(root.join(".venv")).output();
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
