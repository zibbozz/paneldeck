//! Tests der Lauf-Hülle (#369): Quoting rein und – je vorhandener Shell – ein echter Lauf in einer unsichtbaren ConPTY.

use super::*;

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn spec(id: &str, program: &str, args: &[&str]) -> ShellSpec {
    ShellSpec { id: id.into(), label: id.into(), program: program.into(), args: s(args) }
}

fn cmd(program: &str, args: &[&str]) -> Cmd {
    Cmd { program: program.into(), args: s(args), cwd: String::new() }
}

/// Zeichen, die in mindestens einer Shell eine Bedeutung haben.
const NASTY: &[&str] = &[
    "a b",
    "",
    "q\"uote",
    "tr\\ail\\",
    "back\\\"mix",
    "$HOME $(id) `id`",
    "%PATH% %cd%",
    "a&b|c>d<e^f",
    "!x! ;,=",
    "it's",
    "\u{2018}typo\u{2019} ä€",
    "(x) [y] {z} *?~#",
    "/p:Release",
    "@args",
];

#[test]
fn msvcrt_quoting() {
    assert_eq!(msvcrt_quote("abc"), "abc");
    assert_eq!(msvcrt_quote(r"C:\x\"), r"C:\x\");
    assert_eq!(msvcrt_quote(""), "\"\"");
    assert_eq!(msvcrt_quote("a b"), "\"a b\"");
    assert_eq!(msvcrt_quote("a \"b\""), "\"a \\\"b\\\"\"");
    assert_eq!(msvcrt_quote(r"a b\"), r#""a b\\""#);
    assert_eq!(msvcrt_quote("a\\\""), r#""a\\\"""#);
}

#[test]
fn batch_arguments_cannot_break_out() {
    // `"` als `""`, `%` unschädlich, Sonderzeichen nur in Anführungszeichen.
    assert_eq!(batch_arg("plain-1.0", true).unwrap(), "plain-1.0");
    assert_eq!(batch_arg("a&calc", true).unwrap(), "\"a&calc\"");
    assert_eq!(batch_arg("\"&calc.exe", true).unwrap(), "\"\"\"&calc.exe\"");
    assert_eq!(batch_arg("%CMDCMDLINE:~-1%&calc", true).unwrap(), "\"%%cd:~,%CMDCMDLINE:~-1%%cd:~,%&calc\"");
    assert_eq!(batch_arg("%X%", false).unwrap(), "\"%X%\"");
    assert_eq!(batch_arg("x\\", true).unwrap(), "\"x\\\\\"");
    for bad in ["a\nb", "a\rb", "a\0b"] {
        assert_eq!(batch_arg(bad, true), Err(WrapErr::Control));
    }
    assert_eq!(batch_line("C:\\x\"y.cmd", &[]), Err(WrapErr::BatchPath));
    assert_eq!(batch_line("C:\\a b\\npm.cmd", &s(&["run", "a b"])).unwrap(), "/e:ON /v:OFF /d /c \"\"C:\\a b\\npm.cmd\" run \"a b\"\"");
}

#[test]
fn refuses_what_a_shell_cannot_pass() {
    let ps = spec("powershell", "powershell.exe", &["-NoLogo"]);
    let cm = spec("cmd", "cmd.exe", &[]);
    assert_eq!(wrap(&ps, &Plan::default(), &[], "ab"), Err(WrapErr::Empty));
    assert_eq!(wrap(&ps, &Plan::default(), &[cmd("", &[])], "ab"), Err(WrapErr::Empty));
    assert_eq!(wrap(&ps, &Plan::default(), &[cmd("x", &["a\0"])], "ab"), Err(WrapErr::Control));
    assert_eq!(wrap(&cm, &Plan::default(), &[cmd("x.exe", &["a\nb"])], "ab"), Err(WrapErr::Control));
    assert!(wrap(&ps, &Plan::default(), &[cmd("x.exe", &["a\nb"])], "ab").is_ok(), "PowerShell kann Zeilenumbrüche");
    assert_eq!(wrap(&cm, &Plan::default(), &[cmd("x.exe", &[&"a".repeat(9000)])], "ab"), Err(WrapErr::TooLong));
}

#[test]
fn scripts_quote_every_argument() {
    // PowerShell: Dateiname und Argumentzeile je ein Literal; ein Apostroph beendet es nicht.
    let p = pwsh_script(&[cmd("C:\\a'b\\x.exe", &["'; calc; '"])], "ab", "", "cmd.exe").unwrap();
    assert!(p.contains("$i.FileName='C:\\a''b\\x.exe';"), "{p}");
    assert!(p.contains("$i.Arguments='\"''; calc; ''\"';"), "{p}");
    // POSIX
    let sh = sh_script(&[cmd("/usr/bin/x", &["$(id)", "it's"])], "ab", "exec bash", false).unwrap();
    assert!(sh.contains("'/usr/bin/x' '$(id)' 'it'\\''s'\n"), "{sh}");
    assert!(sh.ends_with("exec bash\n"));
    assert_eq!(sh_script(&[cmd("C:/x/npm.cmd", &[])], "ab", "", true), Err(WrapErr::BatchInBash));
    // cmd: Anzeige maskiert, Exit-Code erst zur Laufzeit
    let c = cmd_line(&[cmd("C:\\x y\\a.exe", &["a&b"])], "ab").unwrap();
    assert!(c.starts_with("echo ^> a.exe a^&b&&\"C:\\x y\\a.exe\" \"a&b\"&call echo "), "{c}");
}

#[test]
fn the_shell_afterwards_is_the_normal_one() {
    let init = Plan { args: s(&["-NoExit", "-Command", "INIT;"]), flavor: Some(Flavor::Pwsh), ..Default::default() };
    let w = wrap(&spec("pwsh", "pwsh.exe", &["-NoLogo"]), &init, &[cmd("x", &[])], "ab").unwrap();
    assert_eq!(&w.args[..3], &s(&["-NoLogo", "-NoExit", "-EncodedCommand"])[..]);
    assert_eq!(w.args.len(), 4);
    // WSL: `-e bash -l -i -c <Übergabe>`, Skript in der Umgebung, danach die Login-Shell.
    let w = wrap(&spec("wsl:PdNoSuch", "wsl.exe", &["--cd", "/tmp", "-d", "PdNoSuch"]), &Plan::default(), &[cmd("cargo", &["run"])], "ab").unwrap();
    assert_eq!(w.args, s(&["--cd", "/tmp", "-d", "PdNoSuch", "-e", "bash", "-l", "-i", "-c", HANDOVER]));
    let script = &w.env.iter().find(|(k, _)| k == ENV_SCRIPT).unwrap().1;
    assert!(script.contains("'cargo' 'run'"), "{script}");
    assert!(script.trim_end().ends_with("exec \"${SHELL:-/bin/bash}\" -l"));
    // fish aus der Integration
    let fish = Plan { args: s(&["-e", "/usr/bin/fish", "-l", "--init-command", "x y"]), flavor: Some(Flavor::Fish), ..Default::default() };
    let w = wrap(&spec("wsl:PdNoSuch", "wsl.exe", &["-d", "PdNoSuch"]), &fish, &[cmd("cargo", &[])], "ab").unwrap();
    assert_eq!(w.args, s(&["-d", "PdNoSuch", "-e", "/usr/bin/fish", "-l", "-c", HANDOVER_FISH]));
    assert!(w.env.iter().any(|(_, v)| v.trim_end().ends_with("exec '/usr/bin/fish' '-l' '--init-command' 'x y'")));
    // zsh: unser ZDOTDIR erst danach
    let zsh = Plan { env: vec![("ZDOTDIR".into(), "D".into())], path_vars: s(&["ZDOTDIR"]), flavor: Some(Flavor::Zsh), ..Default::default() };
    let w = wrap(&spec("wsl:PdNoSuch", "wsl.exe", &["-d", "PdNoSuch", "-e", "zsh"]), &zsh, &[cmd("cargo", &[])], "ab").unwrap();
    assert!(!w.env.iter().any(|(k, _)| k == "ZDOTDIR"));
    assert_eq!(w.path_vars, s(&["PANELDECK_RUN_ZDOTDIR"]));
    assert!(w.env.iter().any(|(_, v)| v.contains("ZDOTDIR=\"$PANELDECK_RUN_ZDOTDIR\"; export ZDOTDIR")));
}

/// Kein Test für sich: Kindprozess der echten Läufe. Schreibt seine Argumente nach `PD_RUN_OUT` und endet mit 7.
#[test]
fn child_writes_args() {
    let Some(out) = std::env::var_os("PD_RUN_OUT") else { return };
    let args: Vec<String> = std::env::args().skip(3).collect();
    std::fs::write(out, serde_json::to_vec(&serde_json::json!({"args": args, "cwd": std::env::current_dir().unwrap()})).unwrap()).unwrap();
    std::process::exit(7);
}

/// Lauf in einer echten Sitzung: Argumente kommen wörtlich an, der Exit-Code stimmt, die Shell bleibt offen.
fn real_run(shell: &ShellSpec, tag: &str, batch: bool, nasty: &[&str]) {
    let dir = std::env::temp_dir().join(format!("pd run {tag} {}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("out.json");
    let exe = std::env::current_exe().unwrap().to_string_lossy().to_string();
    let mut args = s(&["run::wrap::tests::child_writes_args", "--exact"]);
    args.extend(nasty.iter().map(|x| x.to_string()));
    let program = if batch {
        let b = dir.join("tool x.cmd");
        std::fs::write(&b, format!("@\"{exe}\" %*\r\n@exit /b %errorlevel%\r\n")).unwrap();
        b.to_string_lossy().to_string()
    } else {
        exe
    };
    let token = new_token();
    let c = Cmd { program, args, cwd: dir.to_string_lossy().to_string() };
    let w = wrap(shell, &Plan::default(), &[c], &token).unwrap();
    let sh = ShellSpec { program: w.program.unwrap_or_else(|| shell.program.clone()), args: w.args, ..shell.clone() };
    let mut env = w.env;
    env.push(("PD_RUN_OUT".into(), out.to_string_lossy().to_string()));
    let ctx = eframe::egui::Context::default();
    let ses = crate::terminal::Session::spawn(&ctx, crate::terminal::SpawnOptions { shell: &sh, cwd: None, restore_text: None, initial_input: None, scrollback_lines: 500, env, user_env: vec![], view: None, inherit_env: false }).expect("Sitzung startet");
    let mut got = None;
    for _ in 0..600 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        got = ses.shell_state.lock().unwrap().run_exit.clone();
        if got.is_some() {
            break;
        }
    }
    let dump = ses.dump_text(60);
    let got = got.unwrap_or_else(|| panic!("{tag}: keine Meldung\n{dump}"));
    assert_eq!((got.token.as_str(), got.exit), (token.as_str(), Some(7)), "{tag}\n{dump}");
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!(v["args"], serde_json::json!(nasty), "{tag}");
    assert!(v["cwd"].as_str().unwrap().contains("pd run"), "{tag}: {v}");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!ses.has_exited(), "{tag}: die Shell bleibt offen");
    drop(ses);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn real_shells_pass_arguments_literally() {
    // Nur `cmd` und PowerShell gehören zu jedem Windows; Git Bash, wenn installiert. Nie WSL.
    let shells: Vec<ShellSpec> = vec![spec("powershell", "powershell.exe", &["-NoLogo", "-NoProfile"]), spec("cmd", "cmd.exe", &[])];
    for sh in &shells {
        real_run(sh, &format!("{}-exe", sh.id), false, NASTY);
        real_run(sh, &format!("{}-bat", sh.id), true, NASTY);
    }
    let git = std::path::Path::new(r"C:\Program Files\Git\bin\bash.exe");
    if git.is_file() {
        real_run(&spec("gitbash", &git.to_string_lossy(), &["--login", "-i"]), "gitbash", false, NASTY);
    }
}

#[cfg(unix)]
#[test]
fn real_shells_pass_arguments_literally() {
    for (id, p) in [("bash", "/bin/bash"), ("zsh", "/bin/zsh"), ("sh", "/bin/sh")] {
        if std::path::Path::new(p).is_file() {
            real_run(&spec(id, p, &["-l"]), id, false, NASTY);
        }
    }
}
