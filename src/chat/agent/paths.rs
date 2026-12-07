//! Pfad-Sicherheit der Agenten-Werkzeuge (#338).
//!
//! * Alles bleibt im Projektordner des Chats: Pfade werden lexikalisch aufgelöst (`..`) und dann kanonisiert
//!   (Symlinks, Junctions); das echte Ziel muss im kanonischen Projektordner liegen. Beim Öffnen wird noch einmal
//!   geprüft (Windows: der endgültige Pfad des Handles, sonst Gerät und Inode), damit ein zwischendurch ausgetauschter
//!   Ordner nicht hinausführt.
//! * Zusatzordner des Chats (#508, wie `--add-dir`): dieselben Regeln wie im Projekt- bzw. Home-Ordner. Relative Pfade
//!   gelten weiter nur zum Projektordner; ein absoluter Pfad darf auch in einem Zusatzordner liegen (das echte Ziel
//!   entscheidet). Netz- und WSL-Pfade sowie Laufwerks-Stammordner taugen nicht als Zusatzordner.
//! * Abgelehnt: UNC- und Gerätepfade (`\\server\share`, `\\?\…`, `\\.\…`, `CON`, `NUL` …), alternative Datenströme
//!   (`datei:strom`), laufwerksrelative Pfade (`C:datei`, `\datei`), Abschnitte mit Punkt oder Leerzeichen am Ende,
//!   `~` (wird nicht aufgelöst) und ein Laufwerks-Stammordner als Projektordner.
//! * Gesperrt, auch mit Freigabe: der Datenordner von Paneldeck, sein Sicherungsordner (auch außerhalb des Datenordners,
//!   #386: die Sicherungen enthalten private Einträge) und Geheimnis-Ordner des Benutzers (`~/.ssh`,
//!   `~/.claude`, `~/.claude.json`, `~/.aws`, `AppData` …); Schreiben in `.git`.
//! * Sensibel (Lesen nur mit Freigabe, Liste in den Einstellungen änderbar): `.env`, Schlüssel, Zertifikate …

use super::glob::glob_match;
use super::{err, AgentEnv, ToolErr};
use std::path::{Component, Path, PathBuf};

/// Wozu ein Pfad aufgelöst wird (Schreiben ist strenger: nie in `.git`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// Kanonischer Projektordner eines Chats (bzw. einer seiner Zusatzordner, #508).
#[derive(Clone, Debug, Default)]
pub struct Root {
    pub canon: PathBuf,
    /// WSL-Projektordner (Review 3.2.0): (Distribution, echter Pfad auf der Linux-Seite mit aufgelösten Verknüpfungen).
    pub linux: Option<(String, String)>,
    /// So nennt das Modell Pfade in diesem Ordner: leer für den Projektordner (Pfade relativ zu ihm), für einen
    /// Zusatzordner sein absoluter Pfad mit `/` (ohne `/` am Ende), z. B. `D:/work/lib`.
    pub shown: String,
    /// Geprüfte, nutzbare Zusatzordner des Chats (#508; nur am Projektordner, nie verschachtelt).
    pub extras: Vec<Root>,
    /// Zusatzordner, die gerade nicht nutzbar sind: (Pfad wie eingetragen, Grund, englisch).
    pub unusable: Vec<(String, String)>,
}

impl Root {
    /// Pfad `sub` (relativ zu diesem Ordner, `.` = er selbst) so, wie ihn das Modell sieht und wieder übergeben kann.
    pub fn show(&self, sub: &str) -> String {
        match (self.shown.is_empty(), sub == "." || sub.is_empty()) {
            (true, true) => ".".to_string(),
            (true, false) => sub.to_string(),
            (false, true) => self.shown.clone(),
            (false, false) => format!("{}/{sub}", self.shown),
        }
    }

    /// Derselbe Ordner ohne Zusatzordner (für [`Resolved::base`]).
    fn bare(&self) -> Root {
        Root { canon: self.canon.clone(), linux: self.linux.clone(), shown: self.shown.clone(), extras: Vec::new(), unusable: Vec::new() }
    }
}

/// Ein geprüfter Pfad im Projektordner oder in einem Zusatzordner (#508).
#[derive(Clone, Debug)]
pub struct Resolved {
    /// Kanonischer Pfad (vorhandener Teil kanonisiert, der Rest angehängt).
    pub path: PathBuf,
    /// So sieht ihn das Modell: im Projektordner relativ zu ihm, mit `/` getrennt (`.` = der Projektordner selbst); in
    /// einem Zusatzordner absolut mit `/` (`D:/work/lib/src/a.rs`).
    pub rel: String,
    /// Relativ zu seinem Ordner ([`Resolved::base`]), mit `/` getrennt (`.` = der Ordner selbst).
    pub sub: String,
    /// Der Ordner, in dem er liegt (Projektordner oder Zusatzordner); gegen ihn prüfen Öffnen und Schreiben.
    pub base: Root,
    pub exists: bool,
    pub is_dir: bool,
}

impl Resolved {
    /// Ist das der Projektordner oder ein Zusatzordner selbst?
    pub fn is_base(&self) -> bool {
        self.sub == "."
    }
}

/// Standardliste sensibler Dateien (Lesen nur mit Freigabe). Muster ohne `/` gelten für den Dateinamen, mit `/` für
/// den Pfad relativ zum Projektordner; Groß-/Kleinschreibung egal.
pub const DEFAULT_SENSITIVE: &[&str] = &[
    ".env",
    ".env.*",
    "*.env",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "*.jks",
    "*.keystore",
    "*.kdbx",
    "*.ppk",
    "id_rsa*",
    "id_dsa*",
    "id_ecdsa*",
    "id_ed25519*",
    "credentials",
    "credentials.*",
    "secrets.*",
    "*.secret",
    ".npmrc",
    ".pypirc",
    ".htpasswd",
    "*.tfstate",
    "*.tfstate.*",
    "*.tfvars",
];

/// Ordnernamen, die überall gesperrt sind (auch mitten im Projekt).
const BLOCKED_NAMES: &[&str] = &[".ssh", ".gnupg"];

/// Dateinamen, die überall gesperrt sind (Zugangsdaten von Claude Code und git, auch außerhalb des Benutzerordners,
/// z. B. in WSL oder einem kopierten Profil; #392).
const BLOCKED_FILES: &[&str] = &[".credentials.json", ".claude.json", ".git-credentials"];

/// Unter dem Benutzerordner gesperrt (relativ zu ihm).
const BLOCKED_HOME: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".claude",
    ".claude.json",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".config/gh",
    ".config/gcloud",
    ".netrc",
    "_netrc",
    ".git-credentials",
    ".password-store",
    ".local/share/keyrings",
    ".mozilla",
    ".config/google-chrome",
    ".config/chromium",
    "AppData",
    "Library/Keychains",
    "Library/Cookies",
    "Library/Application Support",
];

/// Ausnahmen in [`BLOCKED_HOME`]: der Temp-Ordner unter `AppData` (dort liegen auch entpackte Projekte).
const ALLOWED_HOME: &[&str] = &["AppData/Local/Temp"];

/// Benutzerordner (`USERPROFILE` bzw. `HOME`), kanonisch, wenn möglich.
pub fn home_dir() -> Option<PathBuf> {
    let v = if cfg!(windows) { std::env::var_os("USERPROFILE") } else { std::env::var_os("HOME") };
    let p = PathBuf::from(v.filter(|v| !v.is_empty())?);
    Some(std::fs::canonicalize(&p).unwrap_or(p))
}

/// Projektordner des Chats prüfen.
pub fn root(env: &AgentEnv) -> Result<Root, ToolErr> {
    let Some(r) = env.root.as_ref().filter(|r| !r.as_os_str().is_empty()) else {
        return Err(err("no_project_folder", "This chat has no project folder, so file, search and git tools are not available. Ask the user to start the chat in a project folder."));
    };
    // WSL (Review 3.2.0, sicherer Fall): solange Einhängepunkt der Laufwerke und Home der Distribution unbekannt sind,
    // gilt kein Ordner dort als geprüft – die Abfrage läuft im Hintergrund an.
    wsl_ready(r)?;
    let canon = std::fs::canonicalize(r).map_err(|e| err("no_project_folder", format!("The chat's project folder {} is not accessible ({e}).", r.display())))?;
    wsl_ready(&canon)?;
    if !canon.is_dir() {
        return Err(err("no_project_folder", format!("The chat's project folder {} is not a folder.", r.display())));
    }
    if canon.parent().is_none() {
        return Err(err("unsafe_project_folder", format!("The chat's project folder {} is a drive root; file tools only work inside a project folder.", r.display())));
    }
    // WSL (#392): Ein Ordner, der einen Laufwerks-Einhängepunkt enthält (`/`, `/mnt`, `/mnt/c` …), öffnete über
    // `/mnt/c/…` die ganze Windows-Platte – wie ein Laufwerks-Stammordner ablehnen.
    if wsl_root_contains_mount(&canon) {
        return Err(err("unsafe_project_folder", format!("The chat's project folder {} contains the Windows drives of WSL (/mnt …); file tools only work inside a project folder.", r.display())));
    }
    if let Some(why) = blocked(&canon, &[], Access::Read, env) {
        return Err(err("blocked", format!("The chat's project folder is off-limits: {why}.")));
    }
    // WSL (Review 3.2.0): der echte Ordner auf der Linux-Seite (Verknüpfungen aufgelöst) – gegen ihn prüft `resolve`
    // jedes Ziel noch einmal, falls Windows über 9P eine Verknüpfung nicht als solche zeigt.
    let linux = match crate::wsl::unc_to_linux(&canon.to_string_lossy()) {
        None => None,
        Some((d, l)) => {
            let real = crate::wsl::real_linux_path(&d, &l).ok_or_else(wsl_unverified)?;
            if linux_contains_mount(&d, &real) || real.trim_end_matches('/').is_empty() {
                return Err(err("unsafe_project_folder", format!("The chat's project folder {} contains the Windows drives of WSL (/mnt …); file tools only work inside a project folder.", r.display())));
            }
            if let Some(why) = blocked(&PathBuf::from(crate::wsl::linux_to_unc(&d, &real)), &[], Access::Read, env) {
                return Err(err("blocked", format!("The chat's project folder is off-limits: {why}.")));
            }
            Some((d, real))
        }
    };
    let mut extras: Vec<Root> = Vec::new();
    let mut unusable = Vec::new();
    for x in env.extra_dirs.iter().filter(|x| !x.as_os_str().is_empty()) {
        match extra_root(x, env) {
            // Doppelte (auch der Projektordner selbst) zählen einmal.
            Ok(e) if e.canon == canon || extras.iter().any(|o| o.canon == e.canon) => {}
            Ok(e) => extras.push(e),
            Err(why) => unusable.push((x.to_string_lossy().into_owned(), why)),
        }
    }
    Ok(Root { canon, linux, shown: String::new(), extras, unusable })
}

/// Zusatzordner eines Chats prüfen (#508): dieselben Regeln wie für den Projektordner (vorhanden, kein
/// Laufwerks-Stammordner, nicht gesperrt), dazu nur lokale Ordner – keine Netz-, Geräte- oder WSL-Pfade (die erreicht das
/// Modell nicht über absolute Pfade, und WSL bräuchte die Prüfung auf der Linux-Seite). `Err` = Grund (englisch).
pub fn extra_root(dir: &Path, env: &AgentEnv) -> Result<Root, String> {
    let s = dir.to_string_lossy();
    let t = s.trim();
    if t.is_empty() {
        return Err("no folder given".into());
    }
    if t.starts_with("\\\\") || t.starts_with("//") || crate::wsl::is_wsl_unc(t) || (cfg!(windows) && crate::wsl::looks_linux(t)) {
        return Err("network and WSL folders are not supported as extra folders".into());
    }
    if !Path::new(t).is_absolute() {
        return Err("not an absolute path".into());
    }
    let canon = std::fs::canonicalize(t).map_err(|e| format!("not accessible ({e})"))?;
    if !canon.is_dir() {
        return Err("not a folder".into());
    }
    if canon.parent().is_none() {
        return Err("a drive root is not allowed".into());
    }
    if crate::wsl::is_wsl_unc(&canon.to_string_lossy()) || display(&canon).starts_with("UNC\\") {
        return Err("network and WSL folders are not supported as extra folders".into());
    }
    if let Some(why) = blocked(&canon, &[], Access::Read, env) {
        return Err(format!("off-limits: {why}"));
    }
    // Ein Zusatzordner in `.git` hebelte die Schreibsperre dort aus (die prüft nur Abschnitte unterhalb des Ordners).
    if canon.components().any(|c| matches!(c, Component::Normal(n) if n.to_string_lossy().eq_ignore_ascii_case(".git"))) {
        return Err("off-limits: a folder inside .git is not allowed (git operations go through run_command)".into());
    }
    let shown =if cfg!(windows) { display(&canon).replace('\\', "/") } else { display(&canon) };
    Ok(Root { canon, linux: None, shown: shown.trim_end_matches('/').to_string(), extras: Vec::new(), unusable: Vec::new() })
}

/// Sind Einhängepunkt und Home der Distribution dieses WSL-Pfads bekannt? Sonst `busy` (und die Abfrage läuft an).
/// Andere Pfade: immer.
fn wsl_ready(p: &Path) -> Result<(), ToolErr> {
    let Some((d, _)) = crate::wsl::unc_to_linux(&p.to_string_lossy()) else { return Ok(()) };
    if crate::wsl::cached_mount(&d).is_some() && crate::wsl::cached_home(&d).is_some() {
        return Ok(());
    }
    crate::wsl::prefetch(Some(&d));
    Err(err("busy", format!("WSL is still being checked (distribution {}): where it mounts the Windows drives and its home folder are not known yet. Try again in a few seconds.", crate::mcp::short(&d, 60))))
}

/// Ließ sich ein WSL-Pfad nicht auf der Linux-Seite prüfen (`wsl.exe` antwortete nicht)? Sicherer Fall: kein Zugriff.
fn wsl_unverified() -> ToolErr {
    err("busy", "The path could not be checked inside WSL (wsl.exe did not answer in time); nothing was done. Try again.")
}

/// Ist der WSL-Projektordner ein WSL-Ordner (Linux-Seite bekannt)?
pub fn is_wsl_root(root: &Root) -> bool {
    root.linux.is_some() || crate::wsl::is_wsl_unc(&root.canon.to_string_lossy())
}

/// Lexikalische Probleme eines eingegebenen Pfads (vor jedem Dateizugriff). `None` = in Ordnung.
pub fn lexical_problem(input: &str) -> Option<String> {
    if input.contains('\0') {
        return Some("the path contains a NUL character".into());
    }
    if input.starts_with('~') {
        return Some("'~' is not expanded; use a path relative to the project folder, e.g. src/main.rs".into());
    }
    if cfg!(windows) {
        if input.starts_with("\\\\") || input.starts_with("//") || input.starts_with("\\/") || input.starts_with("/\\") {
            return Some("network (UNC) and device paths such as \\\\server\\share or \\\\?\\C:\\ are not allowed; use a path relative to the project folder".into());
        }
        let b = input.as_bytes();
        for (i, c) in input.char_indices() {
            if c == ':' && !(i == 1 && b[0].is_ascii_alphabetic()) {
                return Some("':' is only allowed after a drive letter (alternate data streams like file:stream are not allowed)".into());
            }
        }
        if b.len() >= 2 && b[1] == b':' && !matches!(b.get(2), Some(b'\\') | Some(b'/')) {
            return Some("drive-relative paths like C:file are not allowed; use C:\\full\\path or a path relative to the project folder".into());
        }
        if matches!(b.first(), Some(b'\\') | Some(b'/')) {
            return Some("a path starting with \\ or / has no drive; use a path relative to the project folder, e.g. src/main.rs".into());
        }
        for part in input.split(['\\', '/']) {
            if part.is_empty() || part == "." || part == ".." {
                continue;
            }
            if part.ends_with('.') || part.ends_with(' ') {
                return Some(format!("the path part “{}” ends with a dot or a space (Windows would silently drop it)", crate::mcp::short(part, 60)));
            }
            let base = part.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
            let device = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$")
                || ((base.starts_with("COM") || base.starts_with("LPT")) && base.len() == 4 && base.as_bytes()[3].is_ascii_digit() && base.as_bytes()[3] != b'0');
            if device {
                return Some(format!("“{}” is a reserved device name on Windows", crate::mcp::short(part, 60)));
            }
        }
    }
    None
}

/// Pfad prüfen und auflösen. `input` ist relativ zum Projektordner oder absolut (dann muss er im Projektordner oder –
/// #508 – in einem Zusatzordner aus `root.extras` liegen; das echte Ziel entscheidet, Verknüpfungen hinaus scheitern).
pub fn resolve(root: &Root, env: &AgentEnv, input: &str, access: Access) -> Result<Resolved, ToolErr> {
    let trimmed = input.trim();
    let trimmed = if trimmed.is_empty() { "." } else { trimmed };
    if let Some(p) = lexical_problem(trimmed) {
        return Err(err("bad_path", format!("Invalid path “{}”: {p}.", crate::mcp::short(trimmed, 200))));
    }
    let p = Path::new(trimmed);
    // Lexikalisch auflösen: Abschnitte einzeln anhängen (ein kanonischer Windows-Pfad mit `\\?\` nimmt `/` sonst wörtlich).
    let mut cand = if p.is_absolute() { PathBuf::new() } else { root.canon.clone() };
    for c in p.components() {
        match c {
            Component::Prefix(pre) => cand.push(pre.as_os_str()),
            Component::RootDir => cand.push(std::path::MAIN_SEPARATOR_STR),
            Component::CurDir => {}
            Component::ParentDir => {
                if !cand.pop() {
                    return Err(outside(trimmed, root));
                }
            }
            Component::Normal(n) => cand.push(n),
        }
    }
    // WSL (#392): Linux-Verknüpfungen löst Windows über 9P nicht verlässlich auf (absolute Ziele zeigen in Linux) –
    // in WSL-Projektordnern wird keiner gefolgt.
    if let Some(link) = wsl_symlink_below(&root.canon, &cand) {
        return Err(err("blocked", format!("“{}” goes through the symbolic link {}; links are not followed in WSL project folders.", crate::mcp::short(trimmed, 200), display(&link))));
    }
    let (real, exists, existing, rest) = real_path(&cand).map_err(|e| err("bad_path", format!("Cannot resolve “{}”: {e}.", crate::mcp::short(trimmed, 200))))?;
    // Ordner des Ziels: der Projektordner; ein absoluter Pfad darf auch in einem Zusatzordner liegen (#508). Relative
    // Pfade – auch mit `..` oder über eine Verknüpfung – gelten nur im Projektordner.
    let base = if real.strip_prefix(&root.canon).is_ok() {
        root
    } else if p.is_absolute() {
        root.extras.iter().find(|e| real.strip_prefix(&e.canon).is_ok()).ok_or_else(|| outside(trimmed, root))?
    } else {
        return Err(outside(trimmed, root));
    };
    let Ok(rel_path) = real.strip_prefix(&base.canon) else { return Err(outside(trimmed, root)) };
    let comps: Vec<String> = rel_path.components().filter_map(|c| if let Component::Normal(n) = c { Some(n.to_string_lossy().into_owned()) } else { None }).collect();
    if let Some(why) = blocked(&real, &comps, access, env) {
        return Err(err("blocked", format!("Access to “{}” is not allowed: {why}.", crate::mcp::short(trimmed, 200))));
    }
    // WSL (Review 3.2.0, sicherer Fall): Zeigt Windows über 9P eine Linux-Verknüpfung nicht als solche, löste der Server
    // sie beim Öffnen trotzdem auf. Darum den vorhandenen Teil des Ziels auf der Linux-Seite auflösen: Er muss im echten
    // Projektordner liegen, und die Sperren gelten auch für den echten Pfad. Nicht prüfbar = kein Zugriff.
    if let Some((d, root_real)) = &base.linux {
        let Some((_, linux_existing)) = crate::wsl::unc_to_linux(&existing.to_string_lossy()) else { return Err(outside(trimmed, root)) };
        let real_existing = crate::wsl::real_linux_path(d, &linux_existing).ok_or_else(wsl_unverified)?;
        let full = linux_join(&real_existing, &rest);
        if let Err(why) = linux_target_ok(root_real, &full) {
            return Err(err("blocked", format!("“{}” {why}; links are not followed in WSL project folders.", crate::mcp::short(trimmed, 200))));
        }
        if let Some(why) = blocked(&PathBuf::from(crate::wsl::linux_to_unc(d, &full)), &comps, access, env) {
            return Err(err("blocked", format!("Access to “{}” is not allowed: {why}.", crate::mcp::short(trimmed, 200))));
        }
    }
    let is_dir = exists && real.is_dir();
    let sub = if comps.is_empty() { ".".to_string() } else { comps.join("/") };
    Ok(Resolved { path: real, rel: base.show(&sub), sub, base: base.bare(), exists, is_dir })
}

fn outside(input: &str, root: &Root) -> ToolErr {
    let input = crate::mcp::short(input, 200);
    if root.extras.is_empty() {
        return err("outside_project", format!("“{input}” is outside the project folder {}. Only paths inside it are allowed; use a path relative to it, e.g. src/main.rs.", display(&root.canon)));
    }
    let extras = root.extras.iter().map(|e| e.shown.as_str()).collect::<Vec<_>>().join(", ");
    err(
        "outside_project",
        format!("“{input}” is outside the project folder {} and the chat's extra folders ({extras}). Only paths inside them are allowed; use a path relative to the project folder, e.g. src/main.rs, or an absolute path inside an extra folder.", display(&root.canon)),
    )
}

/// Pfad für Meldungen (ohne `\\?\`).
pub fn display(p: &Path) -> String {
    let s = p.display().to_string();
    s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
}

/// Echter Linux-Pfad `base` mit den (noch nicht vorhandenen) Abschnitten `rest`.
fn linux_join(base: &str, rest: &[String]) -> String {
    let mut s = base.trim_end_matches('/').to_string();
    for r in rest {
        s.push('/');
        s.push_str(r);
    }
    if s.is_empty() { "/".to_string() } else { s }
}

/// Liegt der echte Linux-Pfad `target` im echten Projektordner `root_real` (oder ist er es)? Sonst der Grund.
fn linux_target_ok(root_real: &str, target: &str) -> Result<(), String> {
    let r = root_real.trim_end_matches('/');
    let t = target.trim_end_matches('/');
    if r.is_empty() {
        return Err("lies in a WSL folder that contains the whole Linux file system".into());
    }
    if t == r || t.strip_prefix(r).is_some_and(|x| x.starts_with('/')) {
        Ok(())
    } else {
        Err(format!("leads outside the project folder inside WSL (to {})", crate::mcp::short(t, 120)))
    }
}

/// Längster vorhandener Anfang (auch ein Symlink selbst zählt als vorhanden) kanonisiert, der Rest angehängt; (Pfad,
/// ganz vorhanden, kanonischer vorhandener Anfang, fehlende Abschnitte). Ein Symlink, dessen Ziel fehlt, ist ein Fehler
/// (sonst schriebe man durch ihn hindurch).
fn real_path(p: &Path) -> std::io::Result<(PathBuf, bool, PathBuf, Vec<String>)> {
    let mut existing = p.to_path_buf();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if std::fs::symlink_metadata(&existing).is_ok() {
            break;
        }
        match (existing.file_name().map(|n| n.to_os_string()), existing.parent().map(Path::to_path_buf)) {
            (Some(n), Some(parent)) => {
                rest.push(n);
                existing = parent;
            }
            _ => return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no existing parent folder")),
        }
    }
    let canon_existing = std::fs::canonicalize(&existing).map_err(|e| std::io::Error::new(e.kind(), format!("{e} (a link whose target is missing?)")))?;
    let exists = rest.is_empty();
    let mut real = canon_existing.clone();
    let mut missing = Vec::with_capacity(rest.len());
    for n in rest.into_iter().rev() {
        missing.push(n.to_string_lossy().into_owned());
        real.push(n);
    }
    Ok((real, exists, canon_existing, missing))
}

/// Warum dieser (kanonische) Pfad gesperrt ist; `comps` = Abschnitte relativ zum Projektordner.
pub fn blocked(real: &Path, comps: &[String], access: Access, env: &AgentEnv) -> Option<String> {
    if let Some(why) = windows_blocked(real, env) {
        return Some(why);
    }
    if access == Access::Write {
        if let Some(why) = program_blocked(real, env) {
            return Some(why);
        }
        if let Some(why) = wsl_drive_paths(real).iter().find_map(|w| program_blocked(w, env)) {
            return Some(format!("{why} (reached through WSL)"));
        }
    }
    // Projektordner in WSL (#392): dieselben Geheimnis-Ordner im Linux-Home (`/home/<u>/.ssh`, `/root/.aws` …) und –
    // über die Laufwerks-Einhängepunkte (`/mnt/c/…`, `/c/…`) – dieselben Windows-Ordner wie direkt.
    if let Some(why) = wsl_blocked(real) {
        return Some(why);
    }
    for w in wsl_drive_paths(real) {
        if let Some(why) = windows_blocked(&w, env) {
            return Some(format!("{why} (reached through WSL)"));
        }
    }
    let all: Vec<String> = real.components().filter_map(|c| if let Component::Normal(n) = c { Some(n.to_string_lossy().to_lowercase()) } else { None }).collect();
    if let Some(b) = all.iter().find(|c| BLOCKED_NAMES.contains(&c.as_str())) {
        return Some(format!("{b} folders hold keys"));
    }
    if let Some(b) = all.last().filter(|n| BLOCKED_FILES.contains(&n.as_str())) {
        return Some(format!("{b} holds credentials"));
    }
    if access == Access::Write && comps.iter().any(|c| c.eq_ignore_ascii_case(".git")) {
        return Some("writing inside .git is not allowed (git operations go through run_command with the user's approval)".into());
    }
    None
}

/// Komponentenordner neben `paneldeck.exe`, aus denen Paneldeck Programme startet oder Bibliotheken lädt.
const PROGRAM_COMPONENTS: &[&str] = &["sdcpp", "llamacpp", "langpack", "cuda"];

/// Schreiben, Verschieben und Löschen im Programmordner (Review 3.10.0; Lesen bleibt erlaubt): gesperrt sind der Ordner
/// selbst, alles direkt darin (Programmdateien, DLLs, `*.local`-Umleitung, neue Dateien), die Komponentenordner samt
/// Inhalt und die Ordner darüber als Ganzes (Verschieben nähme den Programmordner mit) – sonst könnte ein Agent z. B.
/// `sd-server.exe` ersetzen, das Paneldeck später startet. Gezielt statt des ganzen Ordners: Liegt `paneldeck.exe` unter
/// `target\release` eines Projekts oder lose in einem Ordner neben Projekten, bleiben deren Unterordner beschreibbar.
fn program_blocked(real: &Path, env: &AgentEnv) -> Option<String> {
    let d = env.program_dir.as_ref().filter(|d| !d.as_os_str().is_empty())?;
    let p = norm_win(real);
    let canon = std::fs::canonicalize(d).unwrap_or_else(|_| d.clone());
    for dir in [norm_win(&canon), norm_win(d)] {
        if dir.is_empty() {
            continue;
        }
        if under_norm(&dir, &p) {
            return Some("this is or contains Paneldeck's program folder (with the programs Paneldeck starts)".into());
        }
        if !under_norm(&p, &dir) {
            continue;
        }
        let rest: Vec<String> = p[dir.len()..].split(SEP).filter(|s| !s.is_empty()).map(str::to_lowercase).collect();
        let component = rest.first().is_some_and(|f| PROGRAM_COMPONENTS.contains(&f.as_str()) || f.ends_with(".local"));
        if rest.len() <= 1 || component {
            return Some("this is Paneldeck's program folder (with the programs Paneldeck starts)".into());
        }
    }
    None
}

/// Datenordner von Paneldeck und Geheimnis-Ordner im Windows-Benutzerordner (ohne Rücksicht auf Groß-/Kleinschreibung
/// und `\\?\`-Präfix).
fn windows_blocked(real: &Path, env: &AgentEnv) -> Option<String> {
    let p = norm_win(real);
    if let Some(d) = env.data_dir.as_ref() {
        let canon = std::fs::canonicalize(d).unwrap_or_else(|_| d.clone());
        if [norm_win(&canon), norm_win(d)].iter().any(|d| under_norm(&p, d)) {
            return Some("this is Paneldeck's own data folder".into());
        }
    }
    // Sicherungen der Datenbank (#386/#164: auch private Karten und Tickets) – der Ordner ist änderbar.
    if let Some(d) = env.backup_dir.as_ref().filter(|d| !d.as_os_str().is_empty()) {
        let canon = std::fs::canonicalize(d).unwrap_or_else(|_| d.clone());
        if [norm_win(&canon), norm_win(d)].iter().any(|d| under_norm(&p, d)) {
            return Some("this is Paneldeck's backup folder (it holds the to-do list and tickets, also private ones)".into());
        }
    }
    if let Some(home) = home_dir() {
        let h = norm_win(&home);
        // Klein schreiben nur, wo `norm_win` es auch tut (Windows, macOS) – sonst greifen Einträge mit Großbuchstaben
        // (`AppData`, `Library/…`) unter Linux nie (#507).
        let fold = cfg!(windows) || cfg!(target_os = "macos");
        let under = |rel: &str| {
            let rel = rel.replace('/', SEP);
            under_norm(&p, &format!("{h}{SEP}{}", if fold { rel.to_lowercase() } else { rel }))
        };
        if !ALLOWED_HOME.iter().any(|a| under(a))
            && let Some(b) = BLOCKED_HOME.iter().find(|b| under(b))
        {
            return Some(format!("~/{b} holds the user's secrets or settings"));
        }
    }
    None
}

/// Trenner der normalisierten Form.
const SEP: &str = if cfg!(windows) { "\\" } else { "/" };

/// Vergleichsform eines Pfads: unter Windows klein, `/` → `\`, ohne `\\?\` bzw. `\\?\UNC\` (→ `\\`), ohne
/// Trenner am Ende. Unter macOS (Dateisystem meist ohne Groß-/Kleinschreibung) ebenfalls klein – sonst entginge
/// `~/.SSH` der Sperre (Review 3.2.0; so prüfte es vorher `starts_with_ci`).
fn norm_win(p: &Path) -> String {
    norm_path(&p.to_string_lossy(), cfg!(windows), cfg!(target_os = "macos"))
}

/// [`norm_win`] für ein bestimmtes System (testbar auf jedem): `windows` = Windows-Form, `fold` = ohne Groß-/Kleinschreibung.
fn norm_path(s: &str, windows: bool, fold: bool) -> String {
    if !windows {
        let s = s.trim_end_matches('/').to_string();
        return if fold { s.to_lowercase() } else { s };
    }
    let s = s.replace('/', "\\").to_lowercase();
    let s = if let Some(r) = s.strip_prefix(r"\\?\unc\") { format!(r"\\{r}") } else { s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s) };
    s.trim_end_matches('\\').to_string()
}

/// Liegt `p` in `dir` (oder ist es)? Beide in [`norm_win`]-Form.
fn under_norm(p: &str, dir: &str) -> bool {
    !dir.is_empty() && (p == dir || p.strip_prefix(dir).is_some_and(|r| r.starts_with(SEP)))
}

/// Einhängepunkte der Windows-Laufwerke, die für eine Distribution in Frage kommen (der bekannte, dazu sicherheitshalber
/// `/mnt/` und `/`).
fn wsl_mounts(distro: &str) -> Vec<String> {
    let mut v = vec![crate::wsl::DEFAULT_MOUNT.to_string(), "/".to_string()];
    if let Some(m) = crate::wsl::cached_mount(distro).filter(|m| !v.contains(m)) {
        v.insert(0, m);
    }
    v
}

/// WSL-Pfad (`\\wsl.localhost\<D>\mnt\c\x`) → die Windows-Pfade, die er über einen Laufwerks-Einhängepunkt erreichen
/// kann (`C:\x`).
fn wsl_drive_paths(real: &Path) -> Vec<PathBuf> {
    let Some((d, linux)) = crate::wsl::unc_to_linux(&real.to_string_lossy()) else { return Vec::new() };
    let mut out: Vec<PathBuf> = Vec::new();
    for m in wsl_mounts(&d) {
        if let Some((drive, rest)) = crate::wsl::mounted_drive(&linux, &m) {
            let p = PathBuf::from(format!("{}:\\{}", drive.to_ascii_uppercase(), rest.join("\\")));
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Enthält der WSL-Ordner einen Laufwerks-Einhängepunkt (ist `/`, ein Einhängepunkt, ein Ordner darüber oder ein
/// eingehängtes Laufwerk selbst wie `/mnt/c`)?
fn wsl_root_contains_mount(canon: &Path) -> bool {
    let Some((d, linux)) = crate::wsl::unc_to_linux(&canon.to_string_lossy()) else { return false };
    linux_contains_mount(&d, &linux)
}

/// [`wsl_root_contains_mount`] für einen Linux-Pfad `linux` der Distribution `d`.
fn linux_contains_mount(d: &str, linux: &str) -> bool {
    let l = linux.trim_end_matches('/');
    if l.is_empty() {
        return true;
    }
    wsl_mounts(&d).iter().any(|m| {
        let m = m.trim_end_matches('/');
        // Einhängepunkt selbst oder ein Ordner darüber
        let contains = !m.is_empty() && (m == l || m.starts_with(&format!("{l}/")));
        // ein eingehängtes Laufwerk selbst (`/mnt/c`, bei `/` als Einhängepunkt `/c`)
        let drive_root = crate::wsl::mounted_drive(l, &format!("{m}/")).is_some_and(|(_, rest)| rest.is_empty());
        contains || drive_root
    })
}

/// Erste Verknüpfung (Symlink/Junction) zwischen WSL-Projektordner `root` und `cand` (nur vorhandene Teile).
fn wsl_symlink_below(root: &Path, cand: &Path) -> Option<PathBuf> {
    if !crate::wsl::is_wsl_unc(&root.to_string_lossy()) {
        return None;
    }
    let rel = cand.strip_prefix(root).ok()?;
    let mut cur = root.to_path_buf();
    for c in rel.components() {
        cur.push(c);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() || reparse_point(&m) => return Some(cur),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

/// Unter Windows: jeder Analysepunkt (Reparse Point) zählt als Verknüpfung – auch einer, den `is_symlink` nicht als
/// solche erkennt (Review 3.2.0, WSL-Verknüpfungen über 9P; sicherer Fall).
#[cfg(windows)]
fn reparse_point(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn reparse_point(_m: &std::fs::Metadata) -> bool {
    false
}

/// Gesperrt, weil der Pfad in einer WSL-Distribution unter einem Linux-Home in [`BLOCKED_HOME`] liegt (`/root/…`,
/// `/home/<u>/…` und – Review 3.2.0 – das Home der Distribution, wie WSL es meldet, z. B. `/srv/users/u`)?
fn wsl_blocked(real: &Path) -> Option<String> {
    let s = real.to_string_lossy();
    let (d, linux) = crate::wsl::unc_to_linux(&s)?;
    wsl_home_blocked(&linux, crate::wsl::cached_home(&d).as_deref())
}

/// [`wsl_blocked`] für einen Linux-Pfad und das (bekannte) Home der Distribution.
fn wsl_home_blocked(linux: &str, home: Option<&str>) -> Option<String> {
    let parts: Vec<&str> = linux.split('/').filter(|c| !c.is_empty()).collect();
    let mut rests: Vec<String> = Vec::new();
    match parts.as_slice() {
        ["root", rest @ ..] => rests.push(rest.join("/")),
        ["home", _, rest @ ..] => rests.push(rest.join("/")),
        _ => {}
    }
    if let Some(h) = home.map(|h| h.trim_end_matches('/')).filter(|h| h.starts_with('/') && h.len() > 1) {
        let l = format!("/{}", parts.join("/"));
        if let Some(r) = l.strip_prefix(h).filter(|r| r.is_empty() || r.starts_with('/')) {
            rests.push(r.trim_start_matches('/').to_string());
        }
    }
    rests.iter().find_map(|rel| BLOCKED_HOME.iter().find(|b| rel.as_str() == **b || rel.starts_with(&format!("{b}/")))).map(|b| format!("~/{b} holds the user's secrets or settings (in WSL)"))
}

/// `starts_with` ohne Rücksicht auf Groß-/Kleinschreibung unter Windows und macOS.
fn starts_with_ci(p: &Path, prefix: &Path) -> bool {
    if !cfg!(any(windows, target_os = "macos")) {
        return p.starts_with(prefix);
    }
    let a: Vec<String> = p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
    let b: Vec<String> = prefix.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
    a.len() >= b.len() && a[..b.len()] == b[..]
}

/// Ist die Datei sensibel (Lesen nur mit Freigabe)? `rel` relativ zum Projektordner mit `/`.
pub fn is_sensitive(rel: &str, patterns: &[String]) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    patterns.iter().map(|p| p.trim()).filter(|p| !p.is_empty() && !p.starts_with('#')).any(|p| {
        let p = p.trim_start_matches("./");
        if p.contains('/') {
            let p = p.trim_start_matches('/');
            glob_match(p, rel, true) || glob_match(&format!("**/{p}"), rel, true)
        } else {
            glob_match(p, name, true)
        }
    })
}

/// Nach dem Öffnen: liegt die geöffnete Datei wirklich im Projektordner (und ist es die geprüfte)?
pub fn verify_open(f: &std::fs::File, root: &Root, expected: &Path) -> Result<(), ToolErr> {
    let bad = || err("outside_project", "The file changed while it was opened (a link to outside the project folder?); nothing was done.");
    #[cfg(windows)]
    {
        let _ = expected;
        let real = final_path(f).ok_or_else(bad)?;
        if !starts_with_ci(&real, &root.canon) {
            return Err(bad());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let a = f.metadata().map_err(|_| bad())?;
        let b = std::fs::metadata(expected).map_err(|_| bad())?;
        if a.dev() != b.dev() || a.ino() != b.ino() {
            return Err(bad());
        }
        let real = std::fs::canonicalize(expected).map_err(|_| bad())?;
        if !real.starts_with(&root.canon) {
            return Err(bad());
        }
    }
    Ok(())
}

/// Endgültiger Pfad eines geöffneten Handles (`\\?\C:\…`).
#[cfg(windows)]
pub fn final_path(f: &std::fs::File) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED};
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: gültiges Handle der offenen Datei, Puffer mit der angegebenen Länge.
        let n = unsafe { GetFinalPathNameByHandleW(f.as_raw_handle() as _, buf.as_mut_ptr(), buf.len() as u32, FILE_NAME_NORMALIZED) } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            return Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])));
        }
        if buf.len() > 65_536 {
            return None;
        }
        buf.resize(n + 1, 0);
    }
}

/// Datei zum Lesen öffnen und prüfen (gegen ihren Ordner, Projekt- oder Zusatzordner).
pub fn open_read(r: &Resolved) -> Result<std::fs::File, ToolErr> {
    let f = std::fs::File::open(&r.path).map_err(|e| io_err(&r.rel, &e))?;
    verify_open(&f, &r.base, &r.path)?;
    Ok(f)
}

/// Fehler beim Dateizugriff für das Modell.
pub fn io_err(rel: &str, e: &std::io::Error) -> ToolErr {
    match e.kind() {
        std::io::ErrorKind::NotFound => err("not_found", format!("“{rel}” does not exist.")),
        std::io::ErrorKind::PermissionDenied => err("permission_denied", format!("No permission to access “{rel}” (read-only, in use or protected).")),
        _ => err("io_error", format!("“{rel}”: {e}")),
    }
}

/// Vorschläge für einen nicht gefundenen Pfad: ähnliche Namen im (vorhandenen) Elternordner und gleichnamige Dateien in
/// den ersten Ebenen seines Ordners. Höchstens drei, so geschrieben, wie das Modell sie übergeben kann.
pub fn suggestions(r: &Resolved) -> Vec<String> {
    let root = &r.base;
    let want = r.sub.rsplit('/').next().unwrap_or("").to_lowercase();
    if want.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(usize, String)> = Vec::new();
    // Nächster vorhandener Elternordner.
    let mut dir = r.path.parent().map(Path::to_path_buf);
    while let Some(d) = dir.clone() {
        if d.is_dir() || !d.starts_with(&root.canon) {
            break;
        }
        dir = d.parent().map(Path::to_path_buf);
    }
    let rel_of = |p: &Path| -> Option<String> {
        let rp = p.strip_prefix(&root.canon).ok()?;
        let parts: Vec<String> = rp.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        Some(root.show(&parts.join("/")))
    };
    if let Some(d) = dir.filter(|d| d.starts_with(&root.canon))
        && let Ok(rd) = std::fs::read_dir(&d)
    {
        for e in rd.flatten().take(2000) {
            let name = e.file_name().to_string_lossy().to_lowercase();
            let dist = edit_distance(&want, &name);
            if dist <= (want.chars().count() / 3).max(2)
                && let Some(rel) = rel_of(&e.path())
            {
                out.push((dist, rel));
            }
        }
    }
    // Gleicher Name woanders (drei Ebenen tief, ohne versteckte Ordner und große Ordner).
    if out.is_empty() {
        let mut stack = vec![(root.canon.clone(), 0usize)];
        let mut seen = 0usize;
        while let Some((d, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                seen += 1;
                if seen > 5000 || out.len() >= 3 {
                    break;
                }
                let name = e.file_name().to_string_lossy().to_lowercase();
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    if depth < 3 && !name.starts_with('.') && !matches!(name.as_str(), "target" | "node_modules" | "dist" | "build") {
                        stack.push((e.path(), depth + 1));
                    }
                } else if name == want
                    && let Some(rel) = rel_of(&e.path())
                {
                    out.push((0, rel));
                }
            }
        }
    }
    out.sort();
    out.dedup_by(|a, b| a.1 == b.1);
    out.into_iter().take(3).map(|(_, s)| s).collect()
}

/// Levenshtein-Abstand (Zeichen), für Vorschläge.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > 8 {
        return usize::MAX / 2;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Meldung „nicht gefunden“ mit Vorschlägen.
pub fn not_found(r: &Resolved, what: &str, example: &str) -> ToolErr {
    let s = suggestions(r);
    let hint = if s.is_empty() { format!("Use list_dir or glob to find the right path. Example: {example}") } else { format!("Did you mean {}?", s.join(", ")) };
    let place = if r.base.shown.is_empty() { "the project folder".to_string() } else { format!("the extra folder {}", r.base.shown) };
    err("not_found", format!("{what} “{}” does not exist in {place}. {hint}", r.rel))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Temporärer Projektordner (eindeutig je Test).
    pub fn tmp_root(name: &str) -> (PathBuf, AgentEnv) {
        let d = std::env::temp_dir().join(format!("pd-agent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let env = AgentEnv { root: Some(d.clone()), ..AgentEnv::default() };
        (d, env)
    }

    #[test]
    fn paths_stay_inside_the_project_folder() {
        let (d, env) = tmp_root("inside");
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/main.rs"), "fn main() {}").unwrap();
        let root = root(&env).unwrap();
        let r = resolve(&root, &env, "src/main.rs", Access::Read).unwrap();
        assert!(r.exists && !r.is_dir);
        assert_eq!(r.rel, "src/main.rs");
        assert_eq!(resolve(&root, &env, "./src/../src/main.rs", Access::Read).unwrap().rel, "src/main.rs");
        assert_eq!(resolve(&root, &env, "", Access::Read).unwrap().rel, ".");
        let new = resolve(&root, &env, "src/new/deep.rs", Access::Write).unwrap();
        assert!(!new.exists && new.rel == "src/new/deep.rs");
        // absolut innerhalb: erlaubt
        let abs = d.join("src").join("main.rs");
        assert_eq!(resolve(&root, &env, &abs.to_string_lossy(), Access::Read).unwrap().rel, "src/main.rs");
        // hinaus: abgelehnt
        for bad in ["../x", "src/../../x", "../../../../../../../../etc/passwd"] {
            let e = resolve(&root, &env, bad, Access::Read).unwrap_err();
            assert_eq!(e.0, "outside_project", "{bad}: {e:?}");
            assert!(e.1.contains("relative"), "{}", e.1);
        }
        let outside_abs = std::env::temp_dir().join("pd-agent-elsewhere.txt");
        assert_eq!(resolve(&root, &env, &outside_abs.to_string_lossy(), Access::Read).unwrap_err().0, "outside_project");
        assert_eq!(resolve(&root, &env, "~/x", Access::Read).unwrap_err().0, "bad_path");
        assert_eq!(resolve(&root, &env, "a\0b", Access::Read).unwrap_err().0, "bad_path");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_program_folder_is_write_protected_but_readable() {
        // Review 3.10.0: ein Agent darf `sd-server.exe` & Co. nicht ersetzen, die Paneldeck später startet
        let (d, env) = tmp_root("progdir");
        let prog = d.join("target").join("release");
        std::fs::create_dir_all(prog.join("sdcpp").join("cpu")).unwrap();
        std::fs::create_dir_all(prog.join("notes")).unwrap();
        std::fs::create_dir_all(d.join("src")).unwrap();
        let env = AgentEnv { program_dir: Some(prog.clone()), ..env };
        let root = root(&env).unwrap();
        for bad in ["target/release/sdcpp/cpu/sd-server.exe", "target/release/SDCPP/new.dll", "target/release/llamacpp/x", "target/release/langpack/a", "target/release/cuda/cudart64_12.dll", "target/release/version.dll", "target/release/paneldeck.exe", "target/release/paneldeck.exe.local/x.dll", "target/release", "target"] {
            let e = resolve(&root, &env, bad, Access::Write).unwrap_err();
            assert_eq!(e.0, "blocked", "{bad}");
            assert!(e.1.contains("program folder"), "{bad}: {}", e.1);
        }
        assert!(resolve(&root, &env, "target/release/sdcpp/cpu/sd-server.exe", Access::Read).is_ok(), "Lesen bleibt");
        assert!(resolve(&root, &env, "target/release/notes/a.md", Access::Write).is_ok(), "andere Unterordner bleiben beschreibbar");
        assert!(resolve(&root, &env, "src/main.rs", Access::Write).is_ok(), "das Projekt bleibt beschreibbar");
        assert!(resolve(&root, &env, "target/debug/x", Access::Write).is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn windows_secrets_are_blocked_through_wsl_drive_mounts() {
        let home = home_dir().expect("home");
        let data = std::env::temp_dir().join(format!("pd-paths-data-{}", std::process::id()));
        let env = AgentEnv { data_dir: Some(data.clone()), ..AgentEnv::default() };
        if let Some((d, parts)) = crate::wsl::drive_parts(&home.to_string_lossy()) {
            let rest = parts.join("/");
            for mount in ["/mnt", ""] {
                let unc = |sub: &str| PathBuf::from(crate::wsl::linux_to_unc("Sec-Distro", &format!("{mount}/{d}/{rest}/{sub}")));
                assert!(blocked(&unc("AppData/Roaming/x"), &[], Access::Read, &env).is_some(), "{mount}: AppData");
                assert!(blocked(&unc(".claude/.credentials.json"), &[], Access::Read, &env).is_some(), "{mount}: .claude");
                assert!(blocked(&unc(".ssh/id_rsa"), &[], Access::Read, &env).is_some());
                assert!(blocked(&unc("proj/src/main.rs"), &[], Access::Read, &env).is_none(), "{mount}: normales Projekt");
            }
        }
        // Datenordner (ipc.json mit dem Token) auch über /mnt/<lw>
        if let Some((d, parts)) = crate::wsl::drive_parts(&data.to_string_lossy()) {
            let p = PathBuf::from(crate::wsl::linux_to_unc("Sec-Distro", &format!("/mnt/{d}/{}/ipc.json", parts.join("/"))));
            assert!(blocked(&p, &[], Access::Read, &env).unwrap().contains("data folder"));
        }
        // Eigener Sicherungsordner außerhalb des Datenordners (#386: Sicherungen enthalten private Einträge), direkt und
        // über /mnt/<lw> aus einem WSL-Chat
        let backups = std::env::temp_dir().join(format!("pd-paths-backups-{}", std::process::id()));
        let env = AgentEnv { backup_dir: Some(backups.clone()), ..env };
        assert!(blocked(&backups.join("paneldeck-2026.db"), &[], Access::Read, &env).unwrap().contains("backup folder"));
        if let Some((d, parts)) = crate::wsl::drive_parts(&backups.to_string_lossy()) {
            let p = PathBuf::from(crate::wsl::linux_to_unc("Sec-Distro", &format!("/mnt/{d}/{}/paneldeck-2026.db", parts.join("/"))));
            assert!(blocked(&p, &[], Access::Read, &env).unwrap().contains("backup folder"));
        }
        assert!(blocked(&std::env::temp_dir().join("pd-paths-elsewhere/x.txt"), &[], Access::Read, &env).is_none());
        // Zugangsdaten-Dateien überall
        assert!(blocked(Path::new("C:/proj/.claude/.credentials.json"), &[], Access::Read, &env).is_some());
        assert!(blocked(Path::new("C:/proj/.Git-Credentials"), &[], Access::Read, &env).is_some());
        assert!(blocked(Path::new("C:/proj/credentials.md"), &[], Access::Read, &env).is_none());
    }

    #[test]
    fn wsl_roots_with_drive_mounts_are_refused() {
        let r = |l: &str| wsl_root_contains_mount(&PathBuf::from(crate::wsl::linux_to_unc("Mnt-Distro", l)));
        assert!(r("/") && r("/mnt") && r("/mnt/c") && r("/c"), "Einhängepunkte und Laufwerke");
        assert!(!r("/mnt/c/Users/u/proj") && !r("/home/u/proj") && !r("/srv"));
        assert!(wsl_root_contains_mount(Path::new(r"\\?\UNC\wsl.localhost\Mnt-Distro\mnt")));
        assert!(!wsl_root_contains_mount(Path::new(r"C:\Users\u\proj")));
        crate::wsl::set_cached("Mnt-Win-Distro", None, Some("/win/"));
        assert!(wsl_root_contains_mount(&PathBuf::from(crate::wsl::linux_to_unc("Mnt-Win-Distro", "/win"))), "eigener Einhängepunkt");
        assert!(wsl_root_contains_mount(&PathBuf::from(crate::wsl::linux_to_unc("Mnt-Win-Distro", "/win/d"))));
        assert_eq!(wsl_drive_paths(&PathBuf::from(crate::wsl::linux_to_unc("Mnt-Win-Distro", "/win/d/x"))), vec![PathBuf::from(r"D:\x")]);
        // Kein Verknüpfungs-Test für Windows-Ordner
        assert_eq!(wsl_symlink_below(Path::new(r"C:\x"), Path::new(r"C:\x\y")), None);
        assert!(under_norm(&norm_win(Path::new(r"\\?\C:\Users\U\AppData\x")), &norm_win(Path::new(r"c:\users\u\appdata"))) == cfg!(windows));
    }

    /// Review 3.2.0: Solange Einhängepunkt oder Home einer Distribution unbekannt sind, gilt ein WSL-Ordner nie als
    /// Projektordner (`busy`, „noch in Prüfung“) – vorher galten dann nur `/mnt/` und `/`, ein eigener Einhängepunkt
    /// (`/etc/wsl.conf` `[automount] root=/win/`) öffnete so die Windows-Platte.
    #[test]
    fn wsl_roots_wait_until_mount_and_home_are_known() {
        let unknown = AgentEnv { root: Some(PathBuf::from(crate::wsl::linux_to_unc("Unknown-Distro-392", "/win"))), ..AgentEnv::default() };
        let e = root(&unknown).unwrap_err();
        assert_eq!(e.0, "busy", "{e:?}");
        assert!(e.1.contains("still being checked") && e.1.contains("Try again"), "{}", e.1);
        // Nur der Einhängepunkt bekannt: weiter „in Prüfung“ (das Home fehlt für die Sperren).
        crate::wsl::set_cached("Half-Known-Distro", None, Some("/win/"));
        assert!(wsl_ready(&PathBuf::from(crate::wsl::linux_to_unc("Half-Known-Distro", "/srv/p"))).is_err());
        crate::wsl::set_cached("Half-Known-Distro", Some("/srv/users/u"), None);
        assert!(wsl_ready(&PathBuf::from(crate::wsl::linux_to_unc("Half-Known-Distro", "/srv/p"))).is_ok());
        assert!(wsl_ready(Path::new(r"C:\Users\u\proj")).is_ok(), "Windows-Ordner: keine WSL-Prüfung");
        // Ohne Antwort von wsl.exe (in Tests immer) gilt ein WSL-Pfad als nicht geprüft.
        assert_eq!(crate::wsl::real_linux_path("Half-Known-Distro", "/srv/p"), None);
    }

    /// Review 3.2.0: Ziele in WSL-Ordnern werden auf der Linux-Seite aufgelöst und müssen im echten Projektordner liegen.
    #[test]
    fn wsl_targets_must_stay_in_the_real_project_folder() {
        assert!(linux_target_ok("/home/u/proj", "/home/u/proj").is_ok());
        assert!(linux_target_ok("/home/u/proj", "/home/u/proj/src/a.rs").is_ok());
        assert!(linux_target_ok("/home/u/proj/", "/home/u/proj/x").is_ok());
        assert!(linux_target_ok("/home/u/proj", "/home/u/.ssh/id_rsa").unwrap_err().contains("outside"), "Verknüpfung nach ~/.ssh");
        assert!(linux_target_ok("/home/u/proj", "/home/u/project2/x").is_err(), "nur ganze Ordnernamen");
        assert!(linux_target_ok("/", "/etc/passwd").is_err(), "Stammordner ist nie ein Projektordner");
        assert_eq!(linux_join("/home/u/proj", &["new".into(), "a.rs".into()]), "/home/u/proj/new/a.rs");
        assert_eq!(linux_join("/", &[]), "/");
        assert!(linux_contains_mount("Any-Distro", "/") && linux_contains_mount("Any-Distro", "/mnt/c"));
    }

    /// Review 3.2.0: Das Home, das WSL meldet, ist gesperrt wie `/home/<u>` – auch an anderer Stelle.
    #[test]
    fn wsl_reported_home_secrets_are_blocked() {
        assert!(wsl_home_blocked("/srv/users/u/.ssh/id_rsa", Some("/srv/users/u")).is_some());
        assert!(wsl_home_blocked("/srv/users/u/.aws", Some("/srv/users/u/")).is_some());
        assert!(wsl_home_blocked("/srv/users/u/proj/src", Some("/srv/users/u")).is_none());
        assert!(wsl_home_blocked("/srv/users/uu/.ssh", Some("/srv/users/u")).is_none(), "nur ganze Ordnernamen");
        assert!(wsl_home_blocked("/home/u/.ssh", None).is_some(), "wie bisher");
        assert!(wsl_home_blocked("/srv/users/u/.ssh", Some("/")).is_none(), "„/“ als Home sperrte alles – nicht als Home werten");
        crate::wsl::set_cached("Home-Distro-392", Some("/data/me"), Some("/mnt/"));
        assert!(wsl_blocked(&PathBuf::from(crate::wsl::linux_to_unc("Home-Distro-392", "/data/me/.config/gh/hosts.yml"))).is_some());
    }

    /// Review 3.2.0: Unter macOS ohne Groß-/Kleinschreibung verglichen (wie früher `starts_with_ci`), unter Linux mit.
    #[test]
    fn secret_folders_compare_case_insensitively_on_macos() {
        assert_eq!(norm_path("/Users/U/.SSH/", false, true), "/users/u/.ssh");
        assert_eq!(norm_path("/home/U/.SSH", false, false), "/home/U/.SSH");
        assert_eq!(norm_path(r"\\?\C:\Users\U\", true, true), r"c:\users\u");
        assert!(under_norm(&norm_path("/Users/U/.SSH/id_rsa", false, true), &norm_path("/Users/u/.ssh", false, true)) == !cfg!(windows));
    }

    #[test]
    fn wsl_secret_folders_are_blocked() {
        // #392: Projektordner über \\wsl.localhost – die Geheimnis-Ordner im Linux-Home bleiben gesperrt.
        assert!(wsl_blocked(Path::new(r"\\?\UNC\wsl.localhost\Ubuntu\home\u\.ssh\id_rsa")).is_some());
        assert!(wsl_blocked(Path::new(r"\\wsl.localhost\Ubuntu\root\.aws")).is_some());
        assert!(wsl_blocked(Path::new(r"\\wsl$\Ubuntu\home\u\.config\gh\hosts.yml")).is_some());
        assert!(wsl_blocked(Path::new(r"\\wsl.localhost\Ubuntu\home\u\proj\src")).is_none());
        assert!(wsl_blocked(Path::new(r"\\wsl.localhost\Ubuntu\home\u\.sshx")).is_none());
        assert!(wsl_blocked(Path::new(r"C:\Users\u\proj")).is_none());
    }

    /// Nur unter Windows sind das Geräte-, Netz- oder Stream-Pfade; unter Linux/macOS sind `\`, `:` und `CON` gewöhnliche
    /// Zeichen bzw. Namen im Projektordner (dort prüfen `resolve`/`blocked` wie sonst auch). Bis 3.1 lief der Test nur
    /// unter Windows (`#[cfg(windows)]` ging beim Einfügen neuer Tests verloren); jetzt prüft er beide Seiten.
    #[test]
    fn windows_device_unc_and_stream_paths_are_refused() {
        for bad in [r"\\server\share\x", r"\\?\C:\Windows", r"\\.\PhysicalDrive0", "//server/share", "file.txt:stream", "src/a.rs::$DATA", "C:relative.txt", r"\rooted.txt", "CON", "src/nul.txt", "COM1", "lpt9.log", "trailing.", "space ", "dir./x"] {
            assert_eq!(lexical_problem(bad).is_some(), cfg!(windows), "{bad}: {:?}", lexical_problem(bad));
        }
        for ok in ["C:\\Users\\x", "src/main.rs", "a.b.c", "COM10.txt", "console.rs", "nullable.rs", "..", "./x"] {
            assert!(lexical_problem(ok).is_none(), "{ok}: {:?}", lexical_problem(ok));
        }
    }

    #[test]
    fn links_out_of_the_project_are_refused() {
        let (d, env) = tmp_root("links");
        let outside = std::env::temp_dir().join(format!("pd-agent-links-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "x").unwrap();
        let root = root(&env).unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, d.join("link")).is_ok();
        #[cfg(windows)]
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(d.join("link")).arg(&outside).output().map(|o| o.status.success()).unwrap_or(false);
        if made {
            let e = resolve(&root, &env, "link/secret.txt", Access::Read).unwrap_err();
            assert_eq!(e.0, "outside_project", "{e:?}");
            assert_eq!(resolve(&root, &env, "link/new.txt", Access::Write).unwrap_err().0, "outside_project");
        }
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// Zwei Temp-Ordner für die Zusatzordner-Tests (#508): (Zusatzordner, nicht eingetragener Nachbar).
    pub fn tmp_extra(name: &str) -> (PathBuf, PathBuf) {
        let x = std::env::temp_dir().join(format!("pd-agent-{name}-extra-{}", std::process::id()));
        let other = std::env::temp_dir().join(format!("pd-agent-{name}-other-{}", std::process::id()));
        for p in [&x, &other] {
            let _ = std::fs::remove_dir_all(p);
            std::fs::create_dir_all(p).unwrap();
        }
        (x, other)
    }

    /// #508: Zusatzordner haben dieselben Regeln wie der Projektordner – absolut erreichbar, `..` und Verknüpfungen
    /// hinaus abgelehnt, relative Pfade nur im Projektordner, gesperrte Ordner gesperrt, sensible Dateien sensibel.
    #[test]
    fn extra_folders_follow_the_rules_of_the_project_folder() {
        let (d, mut env) = tmp_root("extra");
        let (x, other) = tmp_extra("extra");
        std::fs::create_dir_all(x.join("src")).unwrap();
        std::fs::write(x.join("src/lib.rs"), "pub fn f() {}").unwrap();
        std::fs::create_dir_all(x.join("keys/.ssh")).unwrap();
        std::fs::write(x.join(".env"), "T=1").unwrap();
        std::fs::write(other.join("o.txt"), "x").unwrap();
        env.extra_dirs = vec![x.clone()];
        let root = root(&env).unwrap();
        assert_eq!(root.extras.len(), 1, "{root:?}");
        assert!(root.unusable.is_empty());
        let shown = root.extras[0].shown.clone();
        assert!(!shown.ends_with('/') && (cfg!(unix) || !shown.contains('\\')), "{shown}");
        // drinnen: absolut erreichbar; das Modell sieht den absoluten Pfad mit `/` und kann ihn wieder übergeben
        let r = resolve(&root, &env, &x.join("src").join("lib.rs").to_string_lossy(), Access::Read).unwrap();
        assert!(r.exists && r.rel == format!("{shown}/src/lib.rs") && r.sub == "src/lib.rs" && r.base.shown == shown, "{r:?}");
        assert_eq!(resolve(&root, &env, &r.rel, Access::Read).unwrap().path, r.path);
        assert!(resolve(&root, &env, &shown, Access::Read).unwrap().is_base());
        assert!(open_read(&r).is_ok(), "geöffnete Datei liegt im Zusatzordner");
        let w = resolve(&root, &env, &format!("{shown}/new/a.txt"), Access::Write).unwrap();
        assert!(!w.exists && w.sub == "new/a.txt" && w.rel == format!("{shown}/new/a.txt"));
        // nicht gefunden: Vorschläge im Zusatzordner, absolut geschrieben
        let miss = resolve(&root, &env, &format!("{shown}/src/lb.rs"), Access::Read).unwrap();
        assert_eq!(suggestions(&miss), [format!("{shown}/src/lib.rs")]);
        assert!(not_found(&miss, "File", "{}").1.contains("extra folder"));
        // relative Pfade bleiben im Projektordner – auch mit `..` hinüber in den Zusatzordner
        let xname = x.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(resolve(&root, &env, &format!("../{xname}/src/lib.rs"), Access::Read).unwrap_err().0, "outside_project");
        // `..` aus dem Zusatzordner hinaus und nicht eingetragene Ordner: abgelehnt, die Meldung nennt die Zusatzordner
        let oname = other.file_name().unwrap().to_string_lossy().into_owned();
        let e = resolve(&root, &env, &format!("{shown}/../{oname}/o.txt"), Access::Read).unwrap_err();
        assert_eq!(e.0, "outside_project");
        assert!(e.1.contains("relative") && e.1.contains(&shown), "{}", e.1);
        assert_eq!(resolve(&root, &env, &other.join("o.txt").to_string_lossy(), Access::Read).unwrap_err().0, "outside_project");
        // gesperrt wie im Projektordner (auch der Datenordner von Paneldeck in einem Zusatzordner)
        assert_eq!(resolve(&root, &env, &format!("{shown}/keys/.ssh/id_rsa"), Access::Read).unwrap_err().0, "blocked");
        std::fs::create_dir_all(x.join("pd-data")).unwrap();
        let mut env2 = env.clone();
        env2.data_dir = Some(x.join("pd-data"));
        assert_eq!(resolve(&root, &env2, &format!("{shown}/pd-data/ipc.json"), Access::Read).unwrap_err().0, "blocked");
        // sensible Dateien: dieselben Muster greifen (der Pfad ist absolut, Muster mit `/` gelten als `**/…`)
        let pats: Vec<String> = DEFAULT_SENSITIVE.iter().map(|s| s.to_string()).collect();
        let s = resolve(&root, &env, &format!("{shown}/.env"), Access::Read).unwrap();
        assert!(is_sensitive(&s.rel, &pats) && !is_sensitive(&r.rel, &pats));
        // Verknüpfung im Zusatzordner nach draußen: abgelehnt
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&other, x.join("link")).is_ok();
        #[cfg(windows)]
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(x.join("link")).arg(&other).output().map(|o| o.status.success()).unwrap_or(false);
        if made {
            assert_eq!(resolve(&root, &env, &format!("{shown}/link/o.txt"), Access::Read).unwrap_err().0, "outside_project");
            assert_eq!(resolve(&root, &env, &format!("{shown}/link/new.txt"), Access::Write).unwrap_err().0, "outside_project");
        }
        for p in [&d, &x, &other] {
            let _ = std::fs::remove_dir_all(p);
        }
    }

    /// #508: Unbrauchbare Zusatzordner (Laufwerks-Stammordner, fehlt, gesperrt, Netz, relativ, Datei) fallen mit Grund
    /// weg; doppelte und der Projektordner selbst zählen nicht; der Projektordner bleibt nutzbar.
    #[test]
    fn unusable_extra_folders_are_skipped_with_a_reason() {
        let (d, mut env) = tmp_root("extra-bad");
        let (x, other) = tmp_extra("extra-bad");
        std::fs::create_dir_all(x.join(".ssh")).unwrap();
        std::fs::write(other.join("f.txt"), "x").unwrap();
        let drive = PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" });
        assert!(extra_root(&drive, &env).unwrap_err().contains("drive root"));
        assert!(extra_root(&x.join("missing"), &env).unwrap_err().contains("not accessible"));
        assert!(extra_root(&x.join(".ssh"), &env).unwrap_err().contains("off-limits"));
        std::fs::create_dir_all(x.join("repo/.git/hooks")).unwrap();
        assert!(extra_root(&x.join("repo/.git/hooks"), &env).unwrap_err().contains(".git"), "Schreibsperre in .git nicht aushebeln");
        assert!(extra_root(&x.join("repo"), &env).is_ok());
        assert!(extra_root(&other.join("f.txt"), &env).unwrap_err().contains("not a folder"));
        assert!(extra_root(Path::new("rel/dir"), &env).unwrap_err().contains("absolute"));
        assert!(extra_root(Path::new(r"\\server\share\x"), &env).unwrap_err().contains("network"));
        assert!(extra_root(Path::new("//wsl.localhost/Ubuntu/home"), &env).unwrap_err().contains("WSL"));
        env.extra_dirs = vec![drive.clone(), x.join("missing"), x.join(".ssh"), other.clone(), other.clone(), d.clone()];
        let root = root(&env).unwrap();
        assert_eq!(root.extras.len(), 1, "nur other, einmal: {root:?}");
        assert_eq!(root.unusable.len(), 3, "{:?}", root.unusable);
        assert!(resolve(&root, &env, &drive.join("Windows").to_string_lossy(), Access::Read).is_err());
        for p in [&d, &x, &other] {
            let _ = std::fs::remove_dir_all(p);
        }
    }

    #[test]
    fn data_folder_git_and_secret_folders_are_blocked() {
        let (d, mut env) = tmp_root("blocked");
        std::fs::create_dir_all(d.join("paneldeck-data")).unwrap();
        std::fs::create_dir_all(d.join(".git")).unwrap();
        std::fs::create_dir_all(d.join("x/.ssh")).unwrap();
        env.data_dir = Some(d.join("paneldeck-data"));
        let root = root(&env).unwrap();
        assert_eq!(resolve(&root, &env, "paneldeck-data/ipc.json", Access::Read).unwrap_err().0, "blocked");
        assert_eq!(resolve(&root, &env, "x/.ssh/id_rsa", Access::Read).unwrap_err().0, "blocked");
        assert!(resolve(&root, &env, ".git/config", Access::Read).is_ok(), "lesen in .git geht");
        let e = resolve(&root, &env, ".git/hooks/pre-commit", Access::Write).unwrap_err();
        assert!(e.0 == "blocked" && e.1.contains("run_command"), "{e:?}");
        // Projektordner fehlt / ist ein Laufwerk
        assert_eq!(super::root(&AgentEnv::default()).unwrap_err().0, "no_project_folder");
        let drive = AgentEnv { root: Some(PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" })), ..AgentEnv::default() };
        assert_eq!(super::root(&drive).unwrap_err().0, "unsafe_project_folder");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #507: Der Benutzerordner taugt als Home-Ordner eines Chats; seine Geheimnis-Ordner bleiben gesperrt. Nur
    /// Auflösen (Metadaten), nichts wird gelesen oder geschrieben.
    #[test]
    fn user_folder_as_root_keeps_its_secret_folders_blocked() {
        let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|h| !h.is_empty()).map(PathBuf::from) else { return };
        let data = std::env::temp_dir().join(format!("pd-paths-home-data-{}", std::process::id()));
        let env = AgentEnv { root: Some(home.clone()), data_dir: Some(data), ..AgentEnv::default() };
        let root = root(&env).expect("user folder as root");
        assert_eq!(resolve(&root, &env, "", Access::Read).unwrap().rel, ".");
        for bad in [".ssh/id_rsa", ".ssh", ".claude/settings.json", ".claude", ".claude.json", "AppData/Roaming/x.txt", "AppData", ".aws/credentials", ".git-credentials"] {
            for access in [Access::Read, Access::Write] {
                let e = resolve(&root, &env, bad, access).unwrap_err();
                assert_eq!(e.0, "blocked", "{bad} {access:?}: {e:?}");
            }
        }
        // Absolut zum selben Ziel: ebenso gesperrt.
        let abs = home.join(".ssh").join("id_rsa");
        assert_eq!(resolve(&root, &env, &abs.to_string_lossy(), Access::Read).unwrap_err().0, "blocked");
        // Gewöhnliche Ordner im Benutzerordner gehen (auch noch nicht vorhandene).
        assert!(resolve(&root, &env, "pd-507-not-there/notes.md", Access::Write).is_ok());
        // Hinaus bleibt verboten.
        assert_eq!(resolve(&root, &env, "../x", Access::Read).unwrap_err().0, "outside_project");
    }

    #[test]
    fn sensitive_patterns_match_names_and_paths() {
        let pats: Vec<String> = DEFAULT_SENSITIVE.iter().map(|s| s.to_string()).collect();
        for s in [".env", "app/.env.local", "config/prod.env", "certs/server.PEM", "id_rsa", "id_ed25519.pub", "secrets.yaml", "infra/main.tfstate", ".npmrc", "credentials"] {
            assert!(is_sensitive(s, &pats), "{s}");
        }
        for s in ["src/main.rs", "environment.md", "src/app/secret_ui.rs", "keys.rs", "README.md", "credentialsmanager.rs"] {
            assert!(!is_sensitive(s, &pats), "{s}");
        }
        let custom = vec!["config/*.json".to_string(), "# comment".into(), " ".into()];
        assert!(is_sensitive("config/a.json", &custom) && is_sensitive("sub/config/a.json", &custom) && !is_sensitive("a.json", &custom));
    }

    #[test]
    fn suggestions_find_similar_and_same_names() {
        let (d, env) = tmp_root("suggest");
        std::fs::create_dir_all(d.join("src/deep")).unwrap();
        std::fs::write(d.join("src/main.rs"), "").unwrap();
        std::fs::write(d.join("src/deep/util.rs"), "").unwrap();
        let root = root(&env).unwrap();
        let r = resolve(&root, &env, "src/mian.rs", Access::Read).unwrap();
        assert_eq!(suggestions(&r), ["src/main.rs"]);
        let r = resolve(&root, &env, "util.rs", Access::Read).unwrap();
        assert_eq!(suggestions(&r), ["src/deep/util.rs"]);
        let e = not_found(&resolve(&root, &env, "src/mian.rs", Access::Read).unwrap(), "File", "{}");
        assert!(e.1.contains("Did you mean src/main.rs?"), "{}", e.1);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn opened_files_are_checked_again() {
        let (d, env) = tmp_root("open");
        std::fs::write(d.join("a.txt"), "x").unwrap();
        let root = root(&env).unwrap();
        let r = resolve(&root, &env, "a.txt", Access::Read).unwrap();
        assert!(open_read(&r).is_ok());
        let other = Root { canon: std::fs::canonicalize(std::env::temp_dir()).unwrap().join("pd-agent-not-here"), ..Root::default() };
        assert!(open_read(&Resolved { base: other, ..r }).is_err(), "geöffnete Datei außerhalb des (anderen) Projektordners");
        let _ = std::fs::remove_dir_all(&d);
    }
}
