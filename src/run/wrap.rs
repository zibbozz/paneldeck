//! Lauf-Hülle (#369): aus einer Argumentliste wird die Kommandozeile der Shell, die sie ausführt – die EINE Stelle, an
//! der Läufe gequotet werden. Eingabe sind immer Programm und einzelne Argumente ([`Cmd`]), nie eine zusammengesetzte
//! Zeichenkette.
//!
//! Die Shell führt die Schritte beim Start selbst aus (nichts wird eingetippt) und bleibt danach offen. Den Exit-Code
//! meldet eine eigene OSC-Sequenz mit einer Zufallskennung je Lauf (`ESC ] 7778 ; <kennung> ; exit ; <code> BEL`,
//! `osc::OscEvent::RunExit`), unabhängig von der Shell-Integration.
//!
//! * PowerShell: `-NoExit -EncodedCommand <Skript>`; das Programm startet über `ProcessStartInfo` mit einer nach den
//!   Regeln der C-Laufzeit gequoteten Argumentzeile (PowerShell 5 und 7 reichen native Argumente verschieden durch).
//! * `.cmd`/`.bat` darin: `cmd.exe /e:ON /v:OFF /d /c "…"` nach dem Verfahren der Rust-Standardbibliothek
//!   (CVE-2024-24576); nicht sicher Übergebbares wird abgelehnt.
//! * cmd: `/d /v:off /k %PANELDECK_RUN_LINE%`, die Zeile steht in der Umgebung (einmal ersetzt, `%` darin bleibt).
//! * bash, zsh, fish, sh, Git Bash, WSL: POSIX-Skript in `PANELDECK_RUN_SCRIPT`, von der Login-Shell per `exec` an
//!   `/bin/sh` gegeben (PATH aus dem Profil), danach `exec` der normalen interaktiven Shell.

use crate::quote::{quote, Kind};
use crate::shellinit::{Flavor, Plan};
use crate::shells::{self, ShellSpec};

/// Variable mit der Befehlszeile für cmd.
pub const ENV_LINE: &str = "PANELDECK_RUN_LINE";
/// Variable mit dem POSIX-Skript.
pub const ENV_SCRIPT: &str = "PANELDECK_RUN_SCRIPT";
/// `ZDOTDIR` unserer zsh-Integration, erst für die Shell nach dem Lauf gesetzt.
const ENV_ZDOTDIR: &str = "PANELDECK_RUN_ZDOTDIR";
/// Längste Kommandozeile (CreateProcess: 32 767 Zeichen; cmd: 8 191).
const MAX_CMD_LINE: usize = 8000;
const MAX_PWSH_LINE: usize = 30_000;
const MAX_SCRIPT: usize = 30_000;

/// Ein Schritt eines Laufs in der Schreibweise des Ziels (Pfade schon umgerechnet).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Cmd {
    /// Programm: absoluter Pfad, in WSL auch ein bloßer Name (PATH der Login-Shell).
    pub program: String,
    pub args: Vec<String>,
    /// Arbeitsordner (leer = Ordner der Sitzung).
    pub cwd: String,
}

/// Warum sich ein Lauf nicht starten lässt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WrapErr {
    /// NUL, Zeilenumbruch oder anderes Steuerzeichen, das diese Shell nicht wörtlich übergeben kann.
    Control,
    /// `.cmd`/`.bat` in Git Bash: dort nicht sicher zu quoten.
    BatchInBash,
    /// Skriptpfad einer `.cmd`/`.bat` mit `"` oder `\` am Ende.
    BatchPath,
    TooLong,
    Empty,
}

impl WrapErr {
    pub fn text(&self, lang: crate::state::Lang) -> &'static str {
        match self {
            WrapErr::Control => lang.t("Ein Argument enthält einen Zeilenumbruch oder ein Steuerzeichen, das diese Shell nicht wörtlich übergeben kann.", "An argument contains a line break or control character that this shell cannot pass on literally."),
            WrapErr::BatchInBash => lang.t("Dieses Ziel startet eine .cmd/.bat-Datei. In Git Bash lassen sich ihre Argumente nicht sicher übergeben – bitte PowerShell oder cmd wählen.", "This target starts a .cmd/.bat file. Git Bash cannot pass its arguments safely – please choose PowerShell or cmd."),
            WrapErr::BatchPath => lang.t("Der Pfad der .cmd/.bat-Datei ist nicht sicher übergebbar.", "The path of the .cmd/.bat file cannot be passed safely."),
            WrapErr::TooLong => lang.t("Die Befehlszeile ist für diese Shell zu lang.", "The command line is too long for this shell."),
            WrapErr::Empty => lang.t("Kein Befehl.", "No command."),
        }
    }
}

/// Hülse, die zu dieser Shell passt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hull {
    Pwsh,
    Cmd,
    /// Git Bash/MSYS unter Windows.
    Msys,
    /// Shell unter Linux/macOS.
    Unix,
    Wsl,
}

pub fn hull_of(shell: &ShellSpec) -> Hull {
    if shells::is_wsl(shell) {
        return Hull::Wsl;
    }
    let stem = std::path::Path::new(&shell.program.replace('\\', "/")).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    match stem.as_str() {
        "pwsh" | "powershell" => Hull::Pwsh,
        "cmd" => Hull::Cmd,
        _ if cfg!(windows) => Hull::Msys,
        _ => Hull::Unix,
    }
}

/// Zufallskennung eines Laufs (nur Hex).
pub fn new_token() -> String {
    crate::hooks::random_hex()
}

/// Argument nach den Regeln der Microsoft-C-Laufzeit (`CommandLineToArgvW`): so lesen es fast alle Windows-Programme.
pub fn msvcrt_quote(a: &str) -> String {
    if !a.is_empty() && !a.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '"')) {
        return a.to_string();
    }
    let mut out = String::with_capacity(a.len() + 2);
    out.push('"');
    let mut back = 0usize;
    for c in a.chars() {
        match c {
            '\\' => back += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', back + 1));
                back = 0;
            }
            _ => back = 0,
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', back));
    out.push('"');
    out
}

pub fn is_batch(program: &str) -> bool {
    let l = program.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    l.ends_with(".cmd") || l.ends_with(".bat")
}

/// Argument für eine `.cmd`/`.bat` oder eine Zeile, die cmd zerlegt. `percent`: die Zeile durchläuft die
/// Variablenersetzung von `cmd /c` – `%` wird dann zu `%%cd:~,%` (ergibt wieder `%`). In `%PANELDECK_RUN_LINE%` läuft
/// keine zweite Ersetzung, dort bleibt `%`.
fn batch_arg(a: &str, percent: bool) -> Result<String, WrapErr> {
    if a.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return Err(WrapErr::Control);
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || r"#$*+-./:?@\_".contains(c);
    let q = a.is_empty() || a.ends_with('\\') || !a.chars().all(plain);
    let mut out = String::with_capacity(a.len() + 2);
    if q {
        out.push('"');
    }
    let mut back = 0usize;
    for c in a.chars() {
        if c == '\\' {
            back += 1;
        } else {
            if c == '"' {
                // Backslashes davor verdoppeln, `"` als `""`.
                out.extend(std::iter::repeat_n('\\', back));
                out.push('"');
            } else if c == '%' && percent {
                out.push_str("%%cd:~,");
            }
            back = 0;
        }
        out.push(c);
    }
    if q {
        out.extend(std::iter::repeat_n('\\', back));
        out.push('"');
    }
    Ok(out)
}

/// Argumentzeile von `cmd.exe` für eine `.cmd`/`.bat`.
fn batch_line(script: &str, args: &[String]) -> Result<String, WrapErr> {
    if script.contains('"') || script.ends_with('\\') {
        return Err(WrapErr::BatchPath);
    }
    if script.chars().any(char::is_control) {
        return Err(WrapErr::Control);
    }
    let mut l = String::from("/e:ON /v:OFF /d /c \"\"");
    l.push_str(&script.replace('%', "%%cd:~,%"));
    l.push('"');
    for a in args {
        l.push(' ');
        l.push_str(&batch_arg(a, true)?);
    }
    l.push('"');
    if l.len() > MAX_CMD_LINE {
        return Err(WrapErr::TooLong);
    }
    Ok(l)
}

/// Lesbare Zeile für die Anzeige (nie ausgeführt): Programmname und Argumente, Steuerzeichen als Leerzeichen.
pub fn show(cmd: &Cmd) -> String {
    let name = cmd.program.rsplit(['/', '\\']).next().unwrap_or(&cmd.program);
    let mut s = name.to_string();
    for a in &cmd.args {
        s.push(' ');
        if a.is_empty() || a.contains(char::is_whitespace) {
            s.push_str(&format!("\"{a}\""));
        } else {
            s.push_str(a);
        }
    }
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(400).collect()
}

fn check(cmds: &[Cmd]) -> Result<(), WrapErr> {
    if cmds.is_empty() || cmds.iter().any(|c| c.program.trim().is_empty()) {
        return Err(WrapErr::Empty);
    }
    if cmds.iter().any(|c| c.program.contains('\0') || c.cwd.chars().any(char::is_control) || c.args.iter().any(|a| a.contains('\0'))) {
        return Err(WrapErr::Control);
    }
    Ok(())
}

/// PowerShell-Skript: Schritte der Reihe nach bis zum ersten Fehler, danach die Meldung des Exit-Codes (auch nach
/// Strg+C, `finally`).
fn pwsh_script(cmds: &[Cmd], token: &str, init: &str, cmd_exe: &str) -> Result<String, WrapErr> {
    let q = |s: &str| quote(Kind::Pwsh, s);
    let mut s = String::from(init);
    if !init.is_empty() && !init.trim_end().ends_with(';') {
        s.push(';');
    }
    s.push_str("&{$c=0;$p=$null;try{");
    for c in cmds {
        let (file, line) = if is_batch(&c.program) {
            (cmd_exe.to_string(), batch_line(&c.program, &c.args)?)
        } else {
            (c.program.clone(), c.args.iter().map(|a| msvcrt_quote(a)).collect::<Vec<_>>().join(" "))
        };
        s.push_str("if($c -eq 0){");
        s.push_str(&format!("Write-Host -ForegroundColor DarkGray {};", q(&format!("> {}", show(c)))));
        s.push_str("$p=$null;$i=New-Object System.Diagnostics.ProcessStartInfo;$i.UseShellExecute=$false;");
        s.push_str(&format!("$i.FileName={};$i.Arguments={};", q(&file), q(&line)));
        if c.cwd.is_empty() {
            s.push_str("$i.WorkingDirectory=$PWD.ProviderPath;");
        } else {
            s.push_str(&format!("$i.WorkingDirectory={};", q(&c.cwd)));
        }
        s.push_str("try{$p=[System.Diagnostics.Process]::Start($i);$p.WaitForExit();$c=$p.ExitCode}catch{$c=9009;Write-Host -ForegroundColor Red $_.Exception.GetBaseException().Message}}");
        s.push(';');
    }
    // Nach Strg+C bricht PowerShell das Skript ab; der Prozess hat dasselbe Strg+C bekommen.
    s.push_str(&format!("}}finally{{if($c -eq 0 -and $p){{if($p.WaitForExit(2000)){{$c=$p.ExitCode}}else{{$c=-1}}}};[Console]::Write([string][char]27+']7778;{token};exit;'+$c+[char]7)}}}}"));
    Ok(s)
}

/// Zeile für cmd (Inhalt von [`ENV_LINE`]).
fn cmd_line(cmds: &[Cmd], token: &str) -> Result<String, WrapErr> {
    // Für `echo` außerhalb von Anführungszeichen: jedes Zeichen mit Bedeutung maskieren.
    let esc = |s: &str| {
        let mut o = String::new();
        for c in s.chars() {
            if "&|<>()^\"".contains(c) {
                o.push('^');
            }
            o.push(c);
        }
        o
    };
    let mut parts = Vec::new();
    for c in cmds {
        if c.args.iter().chain([&c.program]).any(|a| a.chars().any(|x| matches!(x, '\r' | '\n'))) {
            return Err(WrapErr::Control);
        }
        if c.program.contains('"') || c.program.ends_with('\\') || c.cwd.contains('"') {
            return Err(WrapErr::BatchPath);
        }
        let mut l = String::new();
        if !c.cwd.is_empty() {
            l.push_str(&format!("cd /d \"{}\"&&", c.cwd));
        }
        l.push_str(&format!("echo {}&&", esc(&format!("> {}", show(c)))));
        l.push_str(&format!("\"{}\"", c.program));
        for a in &c.args {
            l.push(' ');
            // cmd zerlegt die Zeile immer selbst: jedes Argument wie für eine Batch-Datei.
            l.push_str(&batch_arg(a, false)?);
        }
        parts.push(l);
    }
    // `call` ersetzt %errorlevel% erst, wenn es läuft.
    let line = format!("{}&call echo \x1b]7778;{token};exit;%errorlevel%\x07", parts.join("&&"));
    if line.len() > MAX_CMD_LINE {
        return Err(WrapErr::TooLong);
    }
    Ok(line)
}

/// POSIX-Skript. `after` = Befehl für die Shell danach (schon gequotet). `msys`: Git Bash soll Argumente wie
/// `/p:Release` nicht in Pfade umrechnen.
fn sh_script(cmds: &[Cmd], token: &str, after: &str, msys: bool) -> Result<String, WrapErr> {
    let q = |s: &str| quote(Kind::Posix, s);
    let mut s = format!("unset {ENV_SCRIPT}\ntrap : INT\n__pd=0\n");
    for c in cmds {
        if msys && is_batch(&c.program) {
            return Err(WrapErr::BatchInBash);
        }
        s.push_str("if [ \"$__pd\" -eq 0 ]; then\n");
        s.push_str(&format!("printf '\\033[90m%s\\033[0m\\n' {}\n", q(&format!("> {}", show(c)))));
        if !c.cwd.is_empty() {
            s.push_str(&format!("cd {} && ", q(&if c.cwd.starts_with('-') { format!("./{}", c.cwd) } else { c.cwd.clone() })));
        }
        if msys {
            s.push_str("MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*' ");
        }
        s.push_str(&q(&c.program));
        for a in &c.args {
            s.push(' ');
            s.push_str(&q(a));
        }
        s.push_str("\n__pd=$?\nfi\n");
    }
    s.push_str(&format!("printf '\\033]7778;{token};exit;%s\\007' \"$__pd\"\ntrap - INT\n{after}\n"));
    if s.len() > MAX_SCRIPT {
        return Err(WrapErr::TooLong);
    }
    Ok(s)
}

/// Startargumente der Sitzung samt Umgebung.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wrapped {
    /// Programm, falls es ein anderes als das der Shell ist (unbekannte Unix-Shell: `/bin/sh`).
    pub program: Option<String>,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Variablen, die WSL als Pfad umrechnen soll (wie [`Plan::path_vars`]).
    pub path_vars: Vec<String>,
}

/// Mit dieser Zeile übergibt die Login-Shell an das Skript.
const HANDOVER: &str = "exec /bin/sh -c \"$PANELDECK_RUN_SCRIPT\"";
const HANDOVER_FISH: &str = "exec /bin/sh -c $PANELDECK_RUN_SCRIPT";

/// Hülle bauen. `shell.args` sind die Argumente der interaktiven Shell (in WSL samt `-d`/`--cd`), `plan` die
/// Shell-Integration dazu (leer, wenn ausgeschaltet).
pub fn wrap(shell: &ShellSpec, plan: &Plan, cmds: &[Cmd], token: &str) -> Result<Wrapped, WrapErr> {
    check(cmds)?;
    let mut env = plan.env.clone();
    let mut path_vars = plan.path_vars.clone();
    match hull_of(shell) {
        Hull::Pwsh => {
            // Der Befehl der Integration (`-NoExit -Command <Init>`) wandert in das Skript.
            let init = plan.args.iter().position(|a| a == "-Command").and_then(|i| plan.args.get(i + 1)).cloned().unwrap_or_default();
            let cmd_exe = crate::lsp::servers::system32().join("cmd.exe").to_string_lossy().to_string();
            let script = pwsh_script(cmds, token, &init, &cmd_exe)?;
            let mut args = shell.args.clone();
            args.extend(["-NoExit".to_string(), "-EncodedCommand".to_string(), crate::procs::encode_pwsh(&script)]);
            if args.iter().map(|a| a.len() + 3).sum::<usize>() > MAX_PWSH_LINE {
                return Err(WrapErr::TooLong);
            }
            Ok(Wrapped { program: None, args, env, path_vars })
        }
        Hull::Cmd => {
            env.push((ENV_LINE.to_string(), cmd_line(cmds, token)?));
            let mut args = shell.args.clone();
            args.extend(["/d".to_string(), "/v:off".to_string(), "/k".to_string(), format!("%{ENV_LINE}%")]);
            Ok(Wrapped { program: None, args, env, path_vars })
        }
        Hull::Msys => {
            let after = format!("exec {} {}", quote(Kind::Posix, "bash"), join_posix(shell.args.iter().chain(&plan.args)));
            env.push((ENV_SCRIPT.to_string(), sh_script(cmds, token, after.trim_end(), true)?));
            env.push(("CHERE_INVOKING".to_string(), "1".to_string()));
            let mut args: Vec<String> = shell.args.clone();
            args.extend(["-c".to_string(), HANDOVER.to_string()]);
            Ok(Wrapped { program: None, args, env, path_vars })
        }
        Hull::Unix => {
            let flavor = shells::running_flavor(shell);
            let mut after = String::new();
            if flavor == Some(Flavor::Zsh) {
                after.push_str(&late_zdotdir(&mut env, &mut path_vars));
            }
            after.push_str(&format!("exec {} {}", quote(Kind::Posix, &shell.program), join_posix(shell.args.iter().chain(&plan.args))));
            env.push((ENV_SCRIPT.to_string(), sh_script(cmds, token, after.trim_end(), false)?));
            let Some(first) = first_stage(flavor) else {
                return Ok(Wrapped { program: Some("/bin/sh".into()), args: vec!["-c".into(), HANDOVER.into()], env, path_vars });
            };
            Ok(Wrapped { program: None, args: first, env, path_vars })
        }
        Hull::Wsl => {
            // Argumente bis zum eigenen Programm (`-e …`); die Integration kann `-e <fish> -l …` angehängt haben.
            let cut = |a: &[String]| a.iter().position(|x| x == "-e" || x == "--exec").unwrap_or(a.len());
            let n = cut(&shell.args);
            let own: Vec<String> = shell.args[n..].iter().chain(&plan.args).skip_while(|x| *x == "-e" || *x == "--exec").cloned().collect();
            let login = match crate::shellinit::wsl_login(&shells::wsl_distro_key(shell)) {
                Some(crate::shellinit::Login::Known(i)) => Some(i.shell),
                _ => None,
            };
            let sh = own.first().filter(|p| crate::shellinit::valid_shell_path(p) || Flavor::of_unix_shell(p).is_some()).cloned().or(login);
            let flavor = sh.as_deref().and_then(Flavor::of_unix_shell);
            let mut after = String::new();
            if flavor == Some(Flavor::Zsh) {
                after.push_str(&late_zdotdir(&mut env, &mut path_vars));
            }
            match (&sh, own.is_empty()) {
                (Some(_), false) => after.push_str(&format!("exec {}", join_posix(own.iter()))),
                (Some(s), true) => after.push_str(&format!("exec {} -l", quote(Kind::Posix, s))),
                (None, _) => after.push_str("exec \"${SHELL:-/bin/bash}\" -l"),
            }
            env.push((ENV_SCRIPT.to_string(), sh_script(cmds, token, &after, false)?));
            let mut args: Vec<String> = shell.args[..n].to_vec();
            args.push("-e".into());
            match (sh, first_stage(flavor)) {
                (Some(s), Some(first)) => {
                    args.push(s);
                    args.extend(first);
                }
                (None, _) => {
                    args.push("bash".into());
                    args.extend(first_stage(Some(Flavor::Bash)).unwrap_or_default());
                }
                (Some(_), None) => args.extend(["/bin/sh".to_string(), "-c".to_string(), HANDOVER.to_string()]),
            }
            Ok(Wrapped { program: None, args, env, path_vars })
        }
    }
}

fn join_posix<'a>(it: impl Iterator<Item = &'a String>) -> String {
    it.map(|a| quote(Kind::Posix, a)).collect::<Vec<_>>().join(" ")
}

/// Argumente der Login-Shell, die nur das Profil liest und dann übergibt; `None` = keine bekannte Shell.
fn first_stage(flavor: Option<Flavor>) -> Option<Vec<String>> {
    let v = |a: &[&str]| Some(a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    match flavor {
        Some(Flavor::Bash | Flavor::Zsh) => v(&["-l", "-i", "-c", HANDOVER]),
        Some(Flavor::Fish) => v(&["-l", "-c", HANDOVER_FISH]),
        _ => None,
    }
}

/// zsh: unser `ZDOTDIR` erst für die Shell nach dem Lauf setzen (die erste liest die Dateien des Nutzers).
fn late_zdotdir(env: &mut [(String, String)], path_vars: &mut [String]) -> String {
    let Some(e) = env.iter_mut().find(|(k, _)| k == "ZDOTDIR") else { return String::new() };
    e.0 = ENV_ZDOTDIR.to_string();
    for p in path_vars.iter_mut().filter(|p| *p == "ZDOTDIR") {
        *p = ENV_ZDOTDIR.to_string();
    }
    format!("ZDOTDIR=\"${ENV_ZDOTDIR}\"; export ZDOTDIR; unset {ENV_ZDOTDIR}\n")
}

#[cfg(test)]
#[path = "wrap_tests.rs"]
mod tests;
