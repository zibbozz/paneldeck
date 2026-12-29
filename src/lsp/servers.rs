//! Bekannte Language Server (#367): eingebaute Liste je Sprache (Sprach-Ids des Syntax-Modus) und die Suche im PATH.
//!
//! Regeln (Entscheidung zu #367): ein Server aus dem PATH zählt schon in 3.3.0; gesucht wird im **frischen** PATH von
//! Windows (Registry + Prozess, wie `portable_pty::CommandBuilder` ihn aufbaut), aufgelöst zu einer absoluten Datei – nie
//! aus dem Projektordner (auch nicht relativ: `.`, leere Einträge, Einträge im Projekt). npm-Hüllen (`.cmd`/`.bat`)
//! laufen über `cmd.exe /d /s /c` mit gequotetem Pfad; der Proxy von rustup (eine Kopie von `rustup.exe`) und der
//! Python-Platzhalter des Microsoft Store (`WindowsApps`, 0 Byte) werden erkannt. Ab 3.5.0 (#397) bringen
//! vertrauenswürdige Ordner ihre eigenen Server mit (`node_modules/.bin`, `.venv`, `vendor/bin`, Suche in
//! [`super::project`]) – aber nur, wenn der Nutzer es für den Ordner erlaubt hat (Hinweisleiste, `trust.json`). Die
//! PATH-Suche überspringt den Projektordner weiterhin. Reihenfolge: eigener Pfad > Projekt > Sprachpaket > PATH.

use std::path::{Path, PathBuf};

/// Ein bekannter Server: Programmname (ohne Endung) und Argumente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Known {
    /// Kennung (stabil, in `settings.json`: abgewählte Server je Sprache).
    pub id: &'static str,
    pub program: &'static str,
    pub args: &'static [&'static str],
}

const fn k(id: &'static str, program: &'static str, args: &'static [&'static str]) -> Known {
    Known { id, program, args }
}

/// Eingebaute Server je Sprache (erste gefundene gewinnt). PowerShell, NSIS und SQL nur mit eigenem Pfad.
pub fn known(lang: &str) -> &'static [Known] {
    const RUST: &[Known] = &[k("rust-analyzer", "rust-analyzer", &[])];
    const PY: &[Known] = &[k("basedpyright", "basedpyright-langserver", &["--stdio"]), k("pyright", "pyright-langserver", &["--stdio"]), k("pylsp", "pylsp", &[])];
    // tsgo (TypeScript 7, „native preview“) hat keinen tsserver mehr, den typescript-language-server bräuchte: zweite Wahl.
    const TS: &[Known] = &[k("typescript-language-server", "typescript-language-server", &["--stdio"]), k("tsgo", "tsgo", &["--lsp", "--stdio"])];
    const C: &[Known] = &[k("clangd", "clangd", &[])];
    const GO: &[Known] = &[k("gopls", "gopls", &[])];
    const LUA: &[Known] = &[k("lua-language-server", "lua-language-server", &[])];
    const CS: &[Known] = &[k("csharp-ls", "csharp-ls", &[])];
    const JSON: &[Known] = &[k("vscode-json-language-server", "vscode-json-language-server", &["--stdio"])];
    const HTML: &[Known] = &[k("vscode-html-language-server", "vscode-html-language-server", &["--stdio"])];
    const CSS: &[Known] = &[k("vscode-css-language-server", "vscode-css-language-server", &["--stdio"])];
    const YAML: &[Known] = &[k("yaml-language-server", "yaml-language-server", &["--stdio"])];
    const TOML: &[Known] = &[k("taplo", "taplo", &["lsp", "stdio"])];
    const SH: &[Known] = &[k("bash-language-server", "bash-language-server", &["start"])];
    const TEX: &[Known] = &[k("texlab", "texlab", &[])];
    const PHP: &[Known] = &[k("phpactor", "phpactor", &["language-server"])];
    const RUBY: &[Known] = &[k("ruby-lsp", "ruby-lsp", &[])];
    // neocmakelsp: Unterbefehl `stdio` (eine Option `--stdio` gibt es nicht; Probe gegen den echten Server, #367).
    const CMAKE: &[Known] = &[k("neocmakelsp", "neocmakelsp", &["stdio"])];
    const MD: &[Known] = &[k("marksman", "marksman", &["server"])];
    const DOCKER: &[Known] = &[k("docker-langserver", "docker-langserver", &["--stdio"])];
    const JAVA: &[Known] = &[k("jdtls", "jdtls", &[])];
    const KT: &[Known] = &[k("kotlin-language-server", "kotlin-language-server", &[])];
    const PERL: &[Known] = &[k("perlnavigator", "perlnavigator", &["--stdio"])];
    const XML: &[Known] = &[k("lemminx", "lemminx", &[])];
    const SWIFT: &[Known] = &[k("sourcekit-lsp", "sourcekit-lsp", &[])];
    // Eigener Server (#368, im Sprachpaket): ein Unterbefehl je Sprache. Pascal: pasls zuerst, sonst paneldeck-ls.
    const BATCH: &[Known] = &[k(PANELDECK_LS, PANELDECK_LS, &["batch"])];
    const INI: &[Known] = &[k(PANELDECK_LS, PANELDECK_LS, &["ini"])];
    const MAKE: &[Known] = &[k(PANELDECK_LS, PANELDECK_LS, &["makefile"])];
    const INNO: &[Known] = &[k(PANELDECK_LS, PANELDECK_LS, &["innosetup"])];
    const VB: &[Known] = &[k(PANELDECK_LS, PANELDECK_LS, &["vb"])];
    const AU3: &[Known] = &[k(PANELDECK_LS, PANELDECK_LS, &["autoit"])];
    const PAS: &[Known] = &[k("pasls", "pasls", &[]), k(PANELDECK_LS, PANELDECK_LS, &["pascal"])];
    match lang {
        "rust" => RUST,
        "python" => PY,
        "typescript" | "javascript" | "tsx" => TS,
        "c" | "cpp" => C,
        "go" => GO,
        "lua" => LUA,
        "csharp" => CS,
        "json" => JSON,
        "html" => HTML,
        "css" | "scss" | "less" => CSS,
        "yaml" => YAML,
        "toml" => TOML,
        "shell" => SH,
        "latex" | "bibtex" | "tex" => TEX,
        "php" => PHP,
        "ruby" => RUBY,
        "cmake" => CMAKE,
        "markdown" => MD,
        "dockerfile" => DOCKER,
        "java" => JAVA,
        "kotlin" => KT,
        "perl" => PERL,
        "xml" => XML,
        "swift" => SWIFT,
        "batch" => BATCH,
        "ini" => INI,
        "makefile" => MAKE,
        "innosetup" => INNO,
        "vb" => VB,
        "autoit" => AU3,
        "pascal" => PAS,
        _ => &[],
    }
}

/// Kennung und Programmname des eigenen Servers (#368).
pub const PANELDECK_LS: &str = "paneldeck-ls";
/// Kennung des zusätzlichen Servers `paneldeck-ls tools` (nur der Adapter für Formatierer/Linter).
pub const PANELDECK_LS_TOOLS: &str = "paneldeck-ls-tools";

#[cfg_attr(test, allow(dead_code))]
/// `paneldeck-ls tools` starten: über den Eintrag des Pakets (eigener Pfad je Werkzeug zuerst; seit 3.5.0 setzt
/// `Pack::load_default` dort `paneldeck-ls.exe` neben der .exe ein), sonst aus dem PATH.
pub fn tools_server(pack: Option<(&super::langpack::Pack, &std::collections::BTreeMap<String, PathBuf>)>, env: &Env) -> Option<Launch> {
    if let Some((pack, tool_paths)) = pack
        && let Some(t) = pack.tool(PANELDECK_LS)
        && let Some((prog, _)) = pack.command(t, "", tool_paths.get(PANELDECK_LS).map(PathBuf::as_path), tool_paths)
        && let Some(size) = (env.is_file)(&prog)
    {
        return Some(launch_for(&prog, "", vec!["tools".into()], env, size));
    }
    find(PANELDECK_LS, &["tools"], env)
}

/// Kennung des Emmet-Servers (#444, 3.5.1; `@olrtg/emmet-language-server` im Sprachpaket). Er ist nie der Hauptserver einer
/// Sprache (sonst kämen seine Abkürzungen in die normale Vervollständigung): nur [`emmet_server`] startet ihn, zusätzlich.
pub const EMMET: &str = "emmet-language-server";

/// Sprach-Id für den Emmet-Server, wenn Emmet für die Sprache des Editors gilt (#444): HTML, XML, Vue, Svelte, PHP sowie
/// CSS, SCSS, Less, Sass. Nicht JSX/TSX, nicht Markdown. (Vue, Svelte und Sass kennt der Syntax-Modus noch nicht; die Ids
/// stehen schon hier, damit Emmet mit einer solchen Sprache sofort geht.)
pub fn emmet_language(lang: &str) -> Option<&'static str> {
    Some(match lang {
        "html" => "html",
        "xml" => "xml",
        "vue" => "vue",
        "svelte" => "svelte",
        "php" => "php",
        "css" => "css",
        "scss" => "scss",
        "less" => "less",
        "sass" => "sass",
        _ => return None,
    })
}

/// Start des Emmet-Servers (#444): eigener Pfad des Werkzeugs `emmet-language-server`, sonst das Sprachpaket, sonst PATH.
#[cfg_attr(test, allow(dead_code))]
pub fn emmet_server(pack: Option<(&super::langpack::Pack, &std::collections::BTreeMap<String, PathBuf>)>, env: &Env) -> Option<Launch> {
    if let Some((pack, tool_paths)) = pack
        && let Some(t) = pack.tool(EMMET)
        && let Some((prog, args)) = pack.command(t, "", tool_paths.get(EMMET).map(PathBuf::as_path), tool_paths)
        && let Some(size) = (env.is_file)(&prog)
    {
        let ext = prog.extension().map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase())).unwrap_or_default();
        return Some(launch_for(&prog, &ext, args, env, size));
    }
    find("emmet-language-server", &["--stdio"], env)
}

/// Sprachen, die nur mit eigenem Pfad gehen (kein eingebauter Server).
pub const OWN_PATH_ONLY: &[&str] = &["powershell", "nsis", "sql"];

/// Wie ein gefundenes Programm gestartet wird.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    /// Absoluter Pfad des Programms (bei `.cmd`/`.bat`: `cmd.exe` aus System32).
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Gefundene Datei (für die Anzeige; bei Hüllen die `.cmd`).
    pub found: PathBuf,
    /// Proxy von rustup: startet nur, wenn die Komponente installiert ist (sonst Hinweis bei sofortigem Ende).
    pub rustup_proxy: bool,
    /// Server in WSL (#367): Projektwurzel als Linux-Pfad (für `rootUri`); `None` = Windows.
    pub lsp_root: Option<String>,
    /// Hülle `.cmd`/`.bat`: Befehlszeile für `cmd /d /s /c`, unverändert übergeben (`raw_arg`; die normale Übergabe
    /// würde die Anführungszeichen für cmd unlesbar maskieren).
    pub raw_tail: Option<String>,
    /// So nicht startbar (Grund für die Anzeige), z. B. Sonderzeichen von cmd in Argumenten einer Hülle.
    pub invalid: Option<String>,
}

/// Was die Suche braucht (in Tests ersetzbar).
pub struct Env<'a> {
    /// Einträge des PATH in Reihenfolge.
    pub path: Vec<PathBuf>,
    /// Endungen (`.EXE`, `.CMD` …) unter Windows; leer = Unix (ohne Endung, ausführbar).
    pub exts: Vec<String>,
    /// Projektordner: nie daraus starten.
    pub project: Option<&'a Path>,
    /// Ordner von System32 (für `cmd.exe`).
    pub system32: PathBuf,
    /// Größe von `~/.cargo/bin/rustup(.exe)`, falls vorhanden (Erkennung des Proxys).
    pub rustup_size: Option<u64>,
    pub is_file: &'a dyn Fn(&Path) -> Option<u64>,
}

impl Env<'_> {
    /// Frischer PATH dieses Rechners (Registry + Prozess unter Windows), PATHEXT, System32, Größe von rustup.
    #[cfg_attr(test, allow(dead_code))]
    pub fn system(project: Option<&Path>) -> Env<'_> {
        // Windows: the fresh PATH of the registry; macOS: the login shell's PATH (`login_env`, #415).
        let path_var = if cfg!(windows) { portable_pty::CommandBuilder::new("x").get_env("PATH").map(|s| s.to_os_string()).or_else(|| std::env::var_os("PATH")).unwrap_or_default() } else { crate::login_env::path() };
        // Netzwerkpfade (UNC) im PATH nie durchsuchen: langsam und fremd.
        let path: Vec<PathBuf> = std::env::split_paths(&path_var).filter(|p| !p.to_string_lossy().starts_with("\\\\")).collect();
        let exts = if cfg!(windows) {
            std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()).split(';').filter(|e| !e.is_empty()).map(|e| e.to_ascii_lowercase()).filter(|e| [".com", ".exe", ".bat", ".cmd"].contains(&e.as_str())).collect()
        } else {
            Vec::new()
        };
        let system32 = system32();
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
        let rustup_size = home.and_then(|h| std::fs::metadata(h.join(".cargo").join("bin").join(if cfg!(windows) { "rustup.exe" } else { "rustup" })).ok()).map(|m| m.len());
        static IS_FILE: fn(&Path) -> Option<u64> = |p: &Path| std::fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len());
        Env { path, exts, project, system32, rustup_size, is_file: &IS_FILE }
    }
}

/// Ordner von System32 (für `cmd.exe` bei Hüllen).
pub fn system32() -> PathBuf {
    std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("System32")).unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32"))
}

/// Liegt `dir` im Projekt (oder ist relativ)? Dann wird dort nie gesucht.
fn unsafe_dir(dir: &Path, project: Option<&Path>) -> bool {
    if dir.as_os_str().is_empty() || !dir.is_absolute() {
        return true;
    }
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
    project.is_some_and(|pr| {
        let (d, p) = (norm(dir), norm(pr));
        d == p || d.starts_with(&format!("{p}\\"))
    })
}

/// Programm `name` im PATH finden und den Start beschreiben (`args` = Argumente des Servers).
pub fn find(name: &str, args: &[&str], env: &Env) -> Option<Launch> {
    for dir in &env.path {
        if unsafe_dir(dir, env.project) {
            continue;
        }
        let candidates: Vec<(PathBuf, String)> = if env.exts.is_empty() { vec![(dir.join(name), String::new())] } else { env.exts.iter().map(|e| (dir.join(format!("{name}{e}")), e.clone())).collect() };
        for (p, ext) in candidates {
            let Some(size) = (env.is_file)(&p) else { continue };
            // Platzhalter des Microsoft Store (App-Ausführungsalias, 0 Byte unter WindowsApps): kein echtes Programm.
            if size == 0 && p.to_string_lossy().to_ascii_lowercase().contains("\\windowsapps\\") {
                continue;
            }
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            return Some(launch_for(&p, &ext, args, env, size));
        }
    }
    None
}

/// Start für eine gefundene bzw. selbst eingetragene Datei.
pub fn launch_for(p: &Path, ext: &str, args: Vec<String>, env: &Env, size: u64) -> Launch {
    let rustup_proxy = env.rustup_size.is_some_and(|r| r == size) && p.file_stem().is_some_and(|s| s != "rustup");
    if ext == ".cmd" || ext == ".bat" {
        // `cmd /d /s /c ""<hülle>" args"`: /d ohne AutoRun, /s nimmt nur die äußeren Anführungszeichen weg. Sonderzeichen
        // von cmd (`&|<>()%!^"`) lassen sich in dieser Zeile nicht sicher übergeben: dann startet der Server nicht.
        let mut invalid = None;
        if p.to_string_lossy().chars().any(|c| CMD_SPECIAL.contains(c)) {
            invalid = Some(crate::state::t("Der Pfad der Hülle (.cmd/.bat) enthält Zeichen, die cmd anders liest (& | < > ( ) % ! ^ \").", "The path of the wrapper (.cmd/.bat) contains characters cmd reads differently (& | < > ( ) % ! ^ \").").to_string());
        }
        let mut line = format!("\"\"{}\"", p.display());
        for a in &args {
            match cmd_quote(a) {
                Some(q) => {
                    line.push(' ');
                    line.push_str(&q);
                }
                None => {
                    invalid = Some(crate::state::t("Argumente für eine Hülle (.cmd/.bat) dürfen keine Sonderzeichen von cmd enthalten (& | < > ( ) % ! ^ \").", "Arguments for a wrapper (.cmd/.bat) must not contain cmd special characters (& | < > ( ) % ! ^ \").").to_string());
                }
            }
        }
        line.push('"');
        return Launch { program: env.system32.join("cmd.exe"), args: vec!["/d".into(), "/s".into(), "/c".into()], found: p.to_path_buf(), rustup_proxy, lsp_root: None, raw_tail: Some(line), invalid };
    }
    Launch { program: p.to_path_buf(), args, found: p.to_path_buf(), rustup_proxy, lsp_root: None, raw_tail: None, invalid: None }
}

/// Zeichen, die cmd in der Zeile von `/c` (auch in Anführungszeichen) anders liest.
const CMD_SPECIAL: &str = "&|<>()%!^\"";

/// Argument für die Zeile von `cmd /c`: einfache Zeichen ungequotet, mit Leerzeichen in `"…"`; mit Sonderzeichen von
/// cmd `None` (nicht sicher übergebbar – `^` wirkt in Anführungszeichen nicht).
fn cmd_quote(a: &str) -> Option<String> {
    if a.chars().any(|c| CMD_SPECIAL.contains(c) || c.is_control()) {
        return None;
    }
    if !a.is_empty() && !a.contains(' ') {
        return Some(a.to_string());
    }
    Some(format!("\"{a}\""))
}

/// Server für eine Sprache: eigener Pfad mit eigenen Argumenten (geht vor), sonst der erste gefundene eingebaute, der
/// nicht abgewählt ist.
pub fn resolve(lang: &str, own: Option<&Path>, own_args: &[String], disabled: &[String], env: &Env) -> Option<(String, Launch)> {
    if let Some(p) = own {
        let size = (env.is_file)(p)?;
        let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase())).unwrap_or_default();
        return Some(("own".into(), launch_for(p, &ext, own_args.to_vec(), env, size)));
    }
    known(lang).iter().filter(|k| !disabled.iter().any(|d| d == k.id)).find_map(|k| find(k.program, k.args, env).map(|l| (k.id.to_string(), l)))
}

/// Woher ein Server kommt (Anzeige in den Einstellungen).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Eigener Pfad je Sprache.
    Own,
    /// Server des Projekts (#397).
    Project,
    /// Aus dem Sprachpaket.
    Pack,
    /// Werkzeug des Sprachpakets mit eigenem Pfad je Werkzeug.
    OwnTool,
    Path,
}

impl Origin {
    pub fn label(self, lang: crate::state::Lang) -> &'static str {
        match self {
            Origin::Own => lang.t("eigener Pfad", "own path"),
            Origin::Project => lang.t("Projekt", "project"),
            Origin::Pack => lang.t("Sprachpaket", "language pack"),
            Origin::OwnTool => lang.t("eigener Pfad (Werkzeug)", "own path (tool)"),
            Origin::Path => "PATH",
        }
    }
}

/// Server-Suche des Projekts (#397: projekt-eigene Server in vertrauenswürdigen Ordnern, [`super::project::find`];
/// nur nach Erlaubnis des Nutzers für den Ordner).
pub type ProjectLookup<'a> = &'a dyn Fn(&str, &[String]) -> Option<(String, Launch)>;

/// Server einer Sprache in der Reihenfolge (#368): eigener Pfad je Sprache > Projekt (#397) > Sprachpaket (je Werkzeug
/// zuerst dessen eigener Pfad) > PATH. Abgewählte Server zählen nirgends.
pub fn resolve_full(lang: &str, own: Option<&Path>, own_args: &[String], disabled: &[String], project: Option<ProjectLookup>, pack: Option<(&super::langpack::Pack, &std::collections::BTreeMap<String, PathBuf>)>, env: &Env) -> Option<(String, Launch, Origin)> {
    if let Some(p) = own {
        return resolve(lang, Some(p), own_args, disabled, env).map(|(id, l)| (id, l, Origin::Own));
    }
    if let Some(f) = project
        && let Some((id, l)) = f(lang, disabled)
    {
        return Some((id, l, Origin::Project));
    }
    if let Some((pack, tool_paths)) = pack {
        // eingebaute Reihenfolge zuerst, dann weitere Server des Pakets für die Sprache
        let mut cands: Vec<&super::langpack::Tool> = known(lang).iter().filter_map(|k| pack.servers_for(lang).find(|t| t.name == k.id)).collect();
        // Emmet (#444) ist nie Hauptserver: seine Abkürzungen gehören nicht in die normale Vervollständigung.
        cands.extend(pack.servers_for(lang).filter(|t| t.name != EMMET && !known(lang).iter().any(|k| k.id == t.name)));
        for t in cands {
            if disabled.iter().any(|d| d == &t.name) {
                continue;
            }
            let own_tool = tool_paths.get(&t.name).map(PathBuf::as_path);
            let Some((prog, args)) = pack.command(t, lang, own_tool, tool_paths) else { continue };
            let Some(size) = (env.is_file)(&prog) else { continue };
            let ext = prog.extension().map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase())).unwrap_or_default();
            let mut l = launch_for(&prog, &ext, args, env, size);
            l.found = own_tool.map(Path::to_path_buf).unwrap_or_else(|| t.main_file());
            return Some((t.name.clone(), l, if own_tool.is_some() { Origin::OwnTool } else { Origin::Pack }));
        }
    }
    resolve(lang, None, own_args, disabled, env).map(|(id, l)| (id, l, Origin::Path))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use std::collections::HashMap;

    #[cfg(windows)]
    fn env<'a>(files: &'a HashMap<PathBuf, u64>, project: Option<&'a Path>, f: &'a dyn Fn(&Path) -> Option<u64>) -> Env<'a> {
        let _ = files;
        Env {
            path: vec![PathBuf::from("."), PathBuf::from(r"C:\proj\node_modules\.bin"), PathBuf::from(r"C:\Users\u\AppData\Local\Microsoft\WindowsApps"), PathBuf::from(r"C:\Users\u\AppData\Roaming\npm"), PathBuf::from(r"C:\Users\u\.cargo\bin"), PathBuf::from(r"C:\tools")],
            exts: vec![".com".into(), ".exe".into(), ".bat".into(), ".cmd".into()],
            project,
            system32: PathBuf::from(r"C:\Windows\System32"),
            rustup_size: Some(9_000_000),
            is_file: f,
        }
    }

    // Windows-Pfade (`C:\…`, PATHEXT, cmd.exe): unter Linux/macOS verbindet `Path::join` mit `/`.
    #[cfg(windows)]
    #[test]
    fn path_lookup_skips_the_project_relative_entries_and_store_stubs() {
        let mut files: HashMap<PathBuf, u64> = HashMap::new();
        files.insert(PathBuf::from(r"C:\proj\node_modules\.bin\typescript-language-server.cmd"), 100);
        files.insert(PathBuf::from(r".\clangd.exe"), 100);
        files.insert(PathBuf::from(r"C:\Users\u\AppData\Local\Microsoft\WindowsApps\pylsp.exe"), 0);
        files.insert(PathBuf::from(r"C:\Users\u\AppData\Roaming\npm\typescript-language-server.cmd"), 300);
        files.insert(PathBuf::from(r"C:\Users\u\.cargo\bin\rust-analyzer.exe"), 9_000_000);
        files.insert(PathBuf::from(r"C:\tools\clangd.exe"), 5);
        files.insert(PathBuf::from(r"C:\tools\pylsp.exe"), 7);
        let f = |p: &Path| files.get(p).copied();
        let e = env(&files, Some(Path::new(r"C:\proj")), &f);
        // npm-Hülle über cmd.exe, nicht die im Projekt
        let (id, l) = resolve("typescript", None, &[], &[], &e).unwrap();
        assert_eq!(id, "typescript-language-server");
        assert_eq!(l.found, PathBuf::from(r"C:\Users\u\AppData\Roaming\npm\typescript-language-server.cmd"));
        assert_eq!(l.program, PathBuf::from(r"C:\Windows\System32\cmd.exe"));
        assert_eq!(l.args, vec!["/d", "/s", "/c"]);
        assert_eq!(l.raw_tail.as_deref(), Some("\"\"C:\\Users\\u\\AppData\\Roaming\\npm\\typescript-language-server.cmd\" --stdio\""));
        assert!(l.invalid.is_none());
        // relativer Eintrag „.“ zählt nicht
        assert_eq!(resolve("c", None, &[], &[], &e).unwrap().1.program, PathBuf::from(r"C:\tools\clangd.exe"));
        // Store-Platzhalter übersprungen
        let (id, l) = resolve("python", None, &[], &[], &e).unwrap();
        assert_eq!((id.as_str(), l.program.clone()), ("pylsp", PathBuf::from(r"C:\tools\pylsp.exe")));
        // rustup-Proxy erkannt
        assert!(resolve("rust", None, &[], &[], &e).unwrap().1.rustup_proxy);
        // abgewählt → nichts; eigener Pfad geht vor; unbekannte Sprache
        assert!(resolve("python", None, &[], &["pylsp".into()], &e).is_none());
        assert_eq!(resolve("powershell", Some(Path::new(r"C:\tools\clangd.exe")), &["-x".into()], &[], &e).map(|x| x.0), Some("own".into()));
        assert!(resolve("powershell", None, &[], &[], &e).is_none());
        assert!(OWN_PATH_ONLY.iter().all(|l| known(l).is_empty()));
    }

    #[test]
    fn resolution_order_own_project_pack_path() {
        use std::collections::BTreeMap;
        let exe_name = if cfg!(windows) { "paneldeck-ls.exe" } else { "paneldeck-ls" };
        let d = std::env::temp_dir().join(format!("pd-resolve-{}", std::process::id()));
        let tdir = d.join("tools").join(PANELDECK_LS);
        std::fs::create_dir_all(&tdir).unwrap();
        let exe = tdir.join(exe_name);
        std::fs::write(&exe, b"x").unwrap();
        std::fs::write(tdir.join("tool.json"), serde_json::to_vec(&serde_json::json!({"format": 1, "name": PANELDECK_LS, "kind": "server", "languages": ["batch", "pascal"], "command": exe_name, "args": ["${language}"]})).unwrap()).unwrap();
        let pack = super::super::langpack::Pack::load(&d);
        let f = |p: &Path| std::fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len());
        let bin = std::env::temp_dir().join(format!("pd-resolve-path-{}", std::process::id()));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(exe_name), b"yy").unwrap();
        let e = Env { path: vec![bin.clone()], exts: if cfg!(windows) { vec![".exe".into()] } else { vec![] }, project: None, system32: PathBuf::from("C:/Windows/System32"), rustup_size: None, is_file: &f };
        let none: BTreeMap<String, PathBuf> = BTreeMap::new();
        // Paket vor PATH, Argument = Sprache
        let (id, l, o) = resolve_full("batch", None, &[], &[], None, Some((&pack, &none)), &e).unwrap();
        assert_eq!((id.as_str(), o, l.program.clone(), l.args.clone()), (PANELDECK_LS, Origin::Pack, exe.clone(), vec!["batch".to_string()]));
        // ohne Paket: PATH
        let (_, l, o) = resolve_full("batch", None, &[], &[], None, None, &e).unwrap();
        assert_eq!(o, Origin::Path);
        assert_eq!(l.args, vec!["batch".to_string()]);
        // Projekt vor Paket, eigener Pfad vor allem
        let proj = |_: &str, _: &[String]| Some(("proj".to_string(), l.clone()));
        assert_eq!(resolve_full("batch", None, &[], &[], Some(&proj), Some((&pack, &none)), &e).unwrap().2, Origin::Project);
        assert_eq!(resolve_full("batch", Some(&exe), &[], &[], Some(&proj), Some((&pack, &none)), &e).unwrap().2, Origin::Own);
        // abgewählt: weder Paket noch PATH; eigener Pfad je Werkzeug
        assert!(resolve_full("batch", None, &[], &[PANELDECK_LS.to_string()], None, Some((&pack, &none)), &e).is_none());
        let own_tool: BTreeMap<String, PathBuf> = [(PANELDECK_LS.to_string(), bin.join(exe_name))].into();
        let (_, l, o) = resolve_full("batch", None, &[], &[], None, Some((&pack, &own_tool)), &e).unwrap();
        assert_eq!((o, l.found.clone()), (Origin::OwnTool, own_tool[PANELDECK_LS].clone()));
        // Pascal: pasls zuerst (nicht im Paket) -> paneldeck-ls aus dem Paket
        assert_eq!(known("pascal")[0].id, "pasls");
        assert_eq!(resolve_full("pascal", None, &[], &[], None, Some((&pack, &none)), &e).unwrap().1.args, vec!["pascal".to_string()]);
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&bin);
    }

    #[test]
    fn cmd_arguments_cannot_start_a_second_command() {
        assert_eq!(cmd_quote("--stdio").as_deref(), Some("--stdio"));
        assert_eq!(cmd_quote("a b").as_deref(), Some("\"a b\""));
        for bad in ["a&b", "x\"|y", "%PATH%", "(x)", "!v!", "a^b", "a\nb"] {
            assert_eq!(cmd_quote(bad), None, "{bad}");
        }
        let f = |_: &Path| Some(1u64);
        let e = Env { path: vec![], exts: vec![], project: None, system32: PathBuf::from(r"C:\Windows\System32"), rustup_size: None, is_file: &f };
        assert!(launch_for(Path::new(r"C:\t\s.cmd"), ".cmd", vec!["a&calc".into()], &e, 1).invalid.is_some(), "Argument mit &");
        assert!(launch_for(Path::new(r"C:\100%\s.cmd"), ".cmd", vec![], &e, 1).invalid.is_some(), "% im Pfad");
        assert!(launch_for(Path::new(r"C:\t\s.exe"), ".exe", vec!["a&b".into()], &e, 1).invalid.is_none(), "ohne cmd egal");
    }

    /// Befunde der Probe gegen echte Server (#367): richtige Argumente, tsgo als zweite Wahl für TypeScript.
    #[test]
    fn server_arguments_match_the_real_servers() {
        assert_eq!(known("cmake")[0].args, &["stdio"]);
        assert!(known("typescript").iter().any(|k| k.id == "tsgo" && k.args == ["--lsp", "--stdio"]));
        assert_eq!(known("typescript")[0].id, "typescript-language-server", "Reihenfolge bleibt");
    }

    /// #444: Emmet gilt für die beschlossenen Sprachen (nicht JSX/TSX, nicht Markdown) und ist nie Hauptserver einer Sprache.
    #[test]
    fn emmet_languages_and_emmet_is_never_a_main_server() {
        for l in ["html", "xml", "vue", "svelte", "php", "css", "scss", "less", "sass"] {
            assert_eq!(emmet_language(l), Some(l), "{l}");
        }
        for l in ["tsx", "javascript", "typescript", "markdown", "rust", "json", "latex", "batch"] {
            assert_eq!(emmet_language(l), None, "{l}");
        }
        assert!(known("html").iter().chain(known("css")).all(|k| k.id != EMMET), "kein eingebauter Server");
        let exe_name = if cfg!(windows) { "x.exe" } else { "x" };
        let d = std::env::temp_dir().join(format!("pd-emmet-{}", std::process::id()));
        for (name, langs) in [(EMMET, vec!["html", "vue", "sass", "css"]), ("vscode-html-language-server", vec!["html"])] {
            let t = d.join("tools").join(name);
            std::fs::create_dir_all(&t).unwrap();
            std::fs::write(t.join(exe_name), b"x").unwrap();
            std::fs::write(t.join("tool.json"), serde_json::to_vec(&serde_json::json!({"format": 1, "name": name, "kind": "server", "languages": langs, "command": exe_name, "args": ["--stdio"]})).unwrap()).unwrap();
        }
        let pack = super::super::langpack::Pack::load(&d);
        assert!(pack.tool(EMMET).is_some());
        let f = |p: &Path| std::fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len());
        let e = Env { path: vec![], exts: if cfg!(windows) { vec![".exe".into()] } else { vec![] }, project: None, system32: PathBuf::from("C:/Windows/System32"), rustup_size: None, is_file: &f };
        let none: std::collections::BTreeMap<String, PathBuf> = Default::default();
        // HTML: der übliche Server, nicht Emmet
        assert_eq!(resolve_full("html", None, &[], &[], None, Some((&pack, &none)), &e).unwrap().0, "vscode-html-language-server");
        // Sprachen, in denen nur Emmet im Paket steht: kein Hauptserver (kein Smart-Server mit Emmet-Einträgen in der Liste)
        assert!(resolve_full("vue", None, &[], &[], None, Some((&pack, &none)), &e).is_none());
        assert!(resolve_full("css", None, &[], &[], None, Some((&pack, &none)), &e).is_none());
        // der Emmet-Server selbst kommt aus dem Paket, mit `--stdio`
        let l = emmet_server(Some((&pack, &none)), &e).unwrap();
        assert_eq!((l.program, l.args), (d.join("tools").join(EMMET).join(exe_name), vec!["--stdio".to_string()]));
        // ohne Paket (und ohne PATH-Eintrag): keiner
        assert!(emmet_server(None, &e).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn every_language_with_a_server_is_a_known_language_id() {
        for l in ["rust", "python", "typescript", "javascript", "tsx", "c", "cpp", "go", "lua", "csharp", "json", "html", "css", "scss", "less", "yaml", "toml", "shell", "latex", "php", "ruby", "cmake", "markdown", "dockerfile", "java", "kotlin", "perl", "xml", "swift", "batch", "ini", "makefile", "innosetup", "vb", "autoit", "pascal"] {
            assert!(crate::editor::syntax::languages::language(l).is_some(), "{l}");
            assert!(!known(l).is_empty(), "{l}");
        }
    }
}
