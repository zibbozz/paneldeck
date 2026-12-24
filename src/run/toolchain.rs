//! Compiler-Suche und Installationshinweise (#369). C/C++: MSVC (über `vswhere`), clang, gcc/MinGW – wählbar.
//! Die Suche startet nur Programme von Microsoft aus ihren festen Installationsordnern, nie etwas aus dem Projekt; die
//! von `vcvars64.bat` gesetzte Umgebung bleibt im Speicher und wird nie protokolliert.

use crate::state::Lang;
use std::path::PathBuf;

/// Gewünschter C/C++-Compiler.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CCompiler {
    /// MSVC (Windows), dann clang, dann gcc.
    #[default]
    Auto,
    Msvc,
    Clang,
    Gcc,
}

impl CCompiler {
    pub const ALL: [CCompiler; 4] = [CCompiler::Auto, CCompiler::Msvc, CCompiler::Clang, CCompiler::Gcc];
    pub fn label(self, lang: Lang) -> &'static str {
        match self {
            CCompiler::Auto => lang.t("Automatisch", "Automatic"),
            CCompiler::Msvc => "MSVC",
            CCompiler::Clang => "clang",
            CCompiler::Gcc => "gcc / MinGW",
        }
    }
}

/// MSVC: `cl.exe` und die Umgebung der Entwickler-Eingabeaufforderung (nur die Unterschiede).
#[derive(Clone, Debug, PartialEq)]
pub struct Msvc {
    pub cl: PathBuf,
    pub env: Vec<(String, String)>,
}

/// Feste Installationsorte von Programmen, die sich nicht in den PATH eintragen.
pub fn known_place(name: &str) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    if let Some(p) = crate::lsp::langtools::find_system_tool(name, &Default::default()) {
        return Some(p);
    }
    let sub = match name {
        "autoit3" => r"AutoIt3\AutoIt3.exe",
        "docker" => r"Docker\Docker\resources\bin\docker.exe",
        "cmake" => r"CMake\bin\cmake.exe",
        "ctest" => r"CMake\bin\ctest.exe",
        _ => return None,
    };
    ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os).map(|b| PathBuf::from(b).join(sub)).find(|p| p.is_file())
}

/// MSVC suchen (Ergebnis bleibt bis zum Programmende). Dauert beim ersten Mal einige Sekunden: nur im Hintergrund.
#[cfg(windows)]
pub fn msvc() -> Option<Msvc> {
    static CACHE: std::sync::Mutex<Option<Msvc>> = std::sync::Mutex::new(None);
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if c.is_none() {
        *c = find_msvc();
    }
    c.clone()
}

#[cfg(not(windows))]
pub fn msvc() -> Option<Msvc> {
    None
}

#[cfg(windows)]
fn find_msvc() -> Option<Msvc> {
    use std::os::windows::process::CommandExt;
    let base = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from)?;
    let vswhere = base.join("Microsoft Visual Studio").join("Installer").join("vswhere.exe");
    if !vswhere.is_file() {
        return None;
    }
    let mut c = std::process::Command::new(&vswhere);
    c.args(["-latest", "-products", "*", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath", "-utf8"]);
    crate::platform::process::hide_window(&mut c);
    let out = output_within(c, std::time::Duration::from_secs(20))?;
    let dir = PathBuf::from(out.lines().next()?.trim());
    let bat = dir.join("VC").join("Auxiliary").join("Build").join("vcvars64.bat");
    let bat_s = bat.to_string_lossy().to_string();
    if !dir.is_absolute() || !bat.is_file() || bat_s.contains(['"', '%', '&', '^']) {
        return None;
    }
    let mut c = std::process::Command::new(crate::lsp::servers::system32().join("cmd.exe"));
    c.raw_arg(format!("/d /u /s /c \"\"{bat_s}\" >nul 2>&1 && set\""));
    c.env("VSCMD_SKIP_SENDTELEMETRY", "1");
    crate::platform::process::hide_window(&mut c);
    let raw = output_bytes_within(c, std::time::Duration::from_secs(60))?;
    let units: Vec<u16> = raw.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let old: std::collections::HashMap<String, String> = std::env::vars().map(|(k, v)| (k.to_uppercase(), v)).collect();
    let env = env_diff(&String::from_utf16_lossy(&units), &|k| old.get(&k.to_uppercase()).cloned());
    let path = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")).map(|(_, v)| v.clone())?;
    let cl = std::env::split_paths(&path).map(|d| d.join("cl.exe")).find(|p| p.is_file())?;
    Some(Msvc { cl, env })
}

#[cfg(windows)]
fn output_within(c: std::process::Command, limit: std::time::Duration) -> Option<String> {
    output_bytes_within(c, limit).map(|b| String::from_utf8_lossy(&b).to_string())
}

/// Ausgabe eines Programms mit Zeitlimit (danach beendet) und höchstens 4 MB.
pub fn output_bytes_within(mut c: std::process::Command, limit: std::time::Duration) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut child = c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().ok()?;
    let out = child.stdout.take()?;
    let t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.take(4 * 1024 * 1024).read_to_end(&mut b);
        b
    });
    let start = std::time::Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.success(),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let b = t.join().ok()?;
    ok.then_some(b)
}

/// Geänderte Variablen aus der Ausgabe von `set`.
#[cfg_attr(not(windows), allow(dead_code))]
fn env_diff(text: &str, old: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| l.trim_end_matches('\r').split_once('='))
        .filter(|(k, v)| !k.is_empty() && !crate::session_env::is_protected(k) && !k.eq_ignore_ascii_case("PROMPT") && old(k).as_deref() != Some(*v))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Wie man ein fehlendes Programm bekommt (nur Text; Paneldeck installiert nichts).
pub fn install_hint(name: &str, lang: Lang) -> Option<String> {
    let id = match name {
        "python" | "python3" | "py" => "Python.Python.3.13",
        "node" | "npm" => "OpenJS.NodeJS.LTS",
        "pnpm" => "pnpm.pnpm",
        "yarn" => "Yarn.Yarn",
        "bun" => "Oven-sh.Bun",
        "deno" => "DenoLand.Deno",
        "cargo" | "rustc" => "Rustlang.Rustup",
        "go" => "GoLang.Go",
        "dotnet" => "Microsoft.DotNet.SDK.10",
        "java" => "EclipseAdoptium.Temurin.21.JDK",
        "perl" => "StrawberryPerl.StrawberryPerl",
        "cmake" | "ctest" => "Kitware.CMake",
        "make" => "ezwinports.make",
        "just" => "Casey.Just",
        "task" => "Task.Task",
        "pwsh" => "Microsoft.PowerShell",
        "latexmk" | "pdflatex" => "MiKTeX.MiKTeX",
        "iscc" => "JRSoftware.InnoSetup",
        "makensis" => "NSIS.NSIS",
        "clang" | "clang++" | "cl" => "LLVM.LLVM",
        "gcc" | "g++" => "BrechtSanders.WinLibs.POSIX.UCRT",
        "docker" => "Docker.DockerDesktop",
        _ => return None,
    };
    if cfg!(windows) {
        return Some(format!("{} winget install {id}", lang.t("Installieren mit:", "Install with:")));
    }
    if cfg!(target_os = "macos") && matches!(name, "clang" | "clang++" | "gcc" | "g++" | "make") {
        return Some(format!("{} xcode-select --install", lang.t("Installieren mit:", "Install with:")));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_diff_keeps_only_changes_and_no_internal_names() {
        let old = |k: &str| (k == "A").then(|| "1".to_string());
        assert_eq!(env_diff("A=1\r\nB=x=y\r\nPROMPT=z\r\nPANELDECK_TOKEN=s\r\n=C:=C:\\\r\n", &old), vec![("B".to_string(), "x=y".to_string())]);
    }

    #[test]
    fn hints_name_a_command() {
        if cfg!(windows) {
            assert_eq!(install_hint("node", Lang::En).as_deref(), Some("Install with: winget install OpenJS.NodeJS.LTS"));
        }
        assert_eq!(install_hint("something", Lang::En), None);
    }
}
