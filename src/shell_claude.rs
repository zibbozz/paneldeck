//! Von Hand gestartetes Claude mit den Hooks von Paneldeck (#461, 3.14.0; Schalter `Settings::claude_shell_function`,
//! Standard aus).
//!
//! Die Shell-Integration definiert in Paneldeck-Terminals eine Funktion `claude`, die das echte `claude` mit
//! `--settings <Hook-Datei>` startet. Damit kennt Paneldeck auch dort den Status („arbeitet“, „bereit“, „Freigabe?“).
//!
//! * Keine Datei des Nutzers ändert sich; die Funktion gibt es nur in Shells, die Paneldeck startet.
//! * Eine eigene Funktion oder ein Alias `claude` des Nutzers bleibt – dann definiert Paneldeck nichts.
//! * Eigene `--settings` und Unterbefehle (`claude mcp …`) laufen unverändert.
//! * Nur, wenn die globalen Hooks nicht schon gelten (`hooks::session_needs_settings`), sonst käme jede Meldung doppelt.
//! * cmd kennt keine Funktionen: dort nichts (Hinweis bei der Einstellung).
//!
//! Die Texte für zsh und fish stehen in `shellinit` (`ZSH_ENV`, `FISH_INIT`) und tun ohne [`ENV`] nichts.

use crate::shellinit::{Flavor, Plan};

/// Variable mit dem Pfad der Hook-Datei. Fehlt sie, definiert keine Shell die Funktion.
pub const ENV: &str = "PANELDECK_CLAUDE_SETTINGS";

/// Unterbefehle von `claude`, die keine Sitzung starten (gleich in allen Shells, siehe Test).
#[cfg(test)]
const SUBCOMMANDS: &[&str] = &["mcp", "config", "plugin", "doctor", "update", "upgrade", "install", "auth", "agents", "setup-token", "migrate-installer", "help"];

/// PowerShell: hängt am Startbefehl der Integration (läuft nach dem Profil des Nutzers). Ohne Anführungszeichen `"`.
const PS: &str = ";if($env:PANELDECK_CLAUDE_SETTINGS -and -not(Get-Command claude -CommandType Alias,Function -ErrorAction 0)){function global:claude{$c=@(Get-Command claude -CommandType Application,ExternalScript -ErrorAction 0)[0];if(-not $c){Write-Error 'claude: command not found';return};$x=@();if(-not(@($args)|Where-Object{$_ -is [string] -and $_ -like '--settings*'}) -and @('mcp','config','plugin','doctor','update','upgrade','install','auth','agents','setup-token','migrate-installer','help') -notcontains $args[0]){$x=@('--settings',$env:PANELDECK_CLAUDE_SETTINGS)};if($MyInvocation.ExpectingInput){$input|& $c @x @args}else{& $c @x @args}}}";

/// bash: steht in `PROMPT_COMMAND` und läuft beim ersten Prompt (nach `.bashrc`), danach nie wieder. `function claude {`
/// statt `claude() {`: Ein Alias `claude` des Nutzers würde sonst beim Lesen der Zeile ersetzt (Syntaxfehler).
const BASH: &str = r#" [ -n "${PANELDECK_CLAUDE_SETTINGS-}" ] && [ -z "${__hub_cl-}" ] && { __hub_cl=1; [ "$(type -t claude)" = file ] && function claude { local a; case "${1-}" in mcp|config|plugin|doctor|update|upgrade|install|auth|agents|setup-token|migrate-installer|help) command claude "$@"; return;; esac; for a in "$@"; do case "$a" in --settings|--settings=*) command claude "$@"; return;; esac; done; command claude --settings "$PANELDECK_CLAUDE_SETTINGS" "$@"; }; };"#;

/// Die Funktion in den Startplan einer Shell aufnehmen. `settings` = Windows- bzw. eigener Pfad der Hook-Datei (WSL
/// rechnet ihn über `WSLENV …/p` um). Shells ohne Integration und cmd bleiben unverändert (`false`).
pub fn add(plan: &mut Plan, settings: &str, wsl: bool) -> bool {
    match plan.flavor {
        Some(Flavor::Pwsh) => match plan.args.last_mut() {
            Some(init) => init.push_str(PS),
            None => return false,
        },
        Some(Flavor::Bash) => {
            let Some((_, pc)) = plan.env.iter_mut().find(|(k, _)| k == "PROMPT_COMMAND") else { return false };
            // Direkt nach dem Sichern des Exit-Codes, sonst ginge er verloren.
            let Some(at) = pc.find(';') else { return false };
            pc.insert_str(at + 1, BASH);
            // Die verschachtelte Variante für fish im Rückfall braucht nur die Variable.
        }
        Some(Flavor::Zsh | Flavor::Fish) => {}
        Some(Flavor::Cmd) | None => return false,
    }
    let path = if wsl { settings.to_string() } else { settings.replace('\\', "/") };
    plan.env.push((ENV.to_string(), path));
    if wsl {
        plan.path_vars.push(ENV.to_string());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shellinit::{FISH_INIT, ZSH_ENV};

    #[test]
    fn every_shell_leaves_subcommands_and_own_settings_alone() {
        for (name, text, sep) in [("pwsh", PS, "','"), ("bash", BASH, "|"), ("zsh", ZSH_ENV, "|"), ("fish", FISH_INIT, " ")] {
            assert!(text.contains(ENV), "{name}");
            assert!(text.contains(&SUBCOMMANDS.join(sep)), "{name}: Unterbefehle");
            assert!(text.contains("--settings"), "{name}");
        }
        assert!(!PS.contains('"'), "steht in einem Argument der Kommandozeile");
        assert!(BASH.contains("type -t claude") && !BASH.contains("claude()") && ZSH_ENV.contains("whence -w claude") && FISH_INIT.contains("functions -q claude") && PS.contains("Alias,Function"), "nie eine eigene Funktion überdecken");
    }

    #[test]
    fn the_plan_gets_the_function_only_where_it_works() {
        let bash = || Plan { env: vec![("PROMPT_COMMAND".into(), crate::shells::BASH_PC.into())], flavor: Some(Flavor::Bash), ..Default::default() };
        let mut p = bash();
        assert!(add(&mut p, r"C:\d\claude-hooks.json", false));
        assert!(p.env[0].1.starts_with("__hub_ec=$?; [ -n"), "{}", &p.env[0].1[..40]);
        assert!(p.env[0].1.ends_with("(exit $__hub_ec)"), "der Exit-Code bleibt");
        assert_eq!(p.env[1], (ENV.to_string(), "C:/d/claude-hooks.json".to_string()));
        assert!(p.path_vars.is_empty());
        let mut p = bash();
        assert!(add(&mut p, r"C:\d\h.json", true));
        assert_eq!((p.env[1].1.as_str(), p.path_vars.as_slice()), (r"C:\d\h.json", &[ENV.to_string()][..]));
        let mut p = Plan { env: vec![("PROMPT".into(), "x".into())], flavor: Some(Flavor::Cmd), ..Default::default() };
        assert!(!add(&mut p, "x", false) && p.env.len() == 1, "cmd: nichts");
        assert!(!add(&mut Plan::default(), "x", false), "ohne Integration: nichts");
        let mut p = Plan { args: vec!["-NoExit".into(), "-Command".into(), "init".into()], flavor: Some(Flavor::Pwsh), ..Default::default() };
        assert!(add(&mut p, "x", false) && p.args[2].starts_with("init;if("));
    }

    /// Echte bash (Git Bash bzw. System): Definition, Unterbefehl, eigene `--settings`, Alias des Nutzers. Ein Schein-`claude`
    /// in einem Temp-Ordner gibt nur seine Argumente aus; das echte wird nie gestartet.
    #[test]
    fn the_bash_function_wraps_a_fake_claude() {
        let bash = ["C:/Program Files/Git/bin/bash.exe", "/bin/bash", "/usr/bin/bash"].iter().find(|p| std::path::Path::new(p).is_file());
        let Some(bash) = bash else { return };
        let dir = std::env::temp_dir().join(format!("pd-shell-claude-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("claude");
        std::fs::write(&fake, "#!/bin/sh\necho \"fake:$*\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let run = |pre: &str, call: &str| {
            let d = dir.to_string_lossy().replace('\\', "/");
            let script = format!("d='{d}'; command -v cygpath >/dev/null 2>&1 && d=$(cygpath -u \"$d\"); PATH=\"$d:$PATH\"; shopt -s expand_aliases; {pre}\n__hub_ec=0;{BASH}\n{call}");
            let o = std::process::Command::new(bash).args(["--noprofile", "--norc", "-c", &script]).env(ENV, "/tmp/h o.json").output().unwrap();
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        assert_eq!(run("", "claude -p hi"), "fake:--settings /tmp/h o.json -p hi");
        assert_eq!(run("", "claude mcp list"), "fake:mcp list");
        assert_eq!(run("", "claude --settings=x"), "fake:--settings=x");
        assert_eq!(run("claude() { echo mine; }", "claude"), "mine", "die Funktion des Nutzers bleibt");
        assert_eq!(run("alias claude='echo my alias'", "claude x"), "my alias x", "der Alias des Nutzers bleibt, ohne Syntaxfehler");
        assert_eq!(run("set -u", "claude"), "fake:--settings /tmp/h o.json", "auch mit set -u");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
