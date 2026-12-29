//! Pfade für die jeweilige Shell aufbereiten (Quoting, WSL-/Git-Bash-Umrechnung).

fn drive_split(p: &str) -> Option<(char, &str)> {
    let b = p.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        Some((b[0] as char, &p[2..]))
    } else {
        None
    }
}

/// Netzwerk- oder Gerätepfad (UNC, `//server/…`, `\\?\UNC\…`, `\??\UNC\…`, `\\.\GLOBALROOT\Device\Mup\…` usw.), der kein
/// lokaler Laufwerks- oder WSL-Pfad ist? Schon das bloße Prüfen eines solchen Pfads baut eine SMB-Verbindung auf (NTLM-Hash-
/// Leak, Hänger). Gerätepfade (`\\?\`, `\\.\`, `\??\`) gelten nur mit Laufwerksbuchstaben dahinter als lokal (`\\?\C:\…`),
/// andere `\\…`-Pfade nur als WSL-Freigabe (`\\wsl$\…`, `\\wsl.localhost\…`) – alles andere (auch `\\.\pipe\…`) gilt als
/// entfernt. Übrige Pfade (`C:\…`, relativ, `/home/…` aus WSL) sind lokal.
pub fn is_remote_unc(p: &str) -> bool {
    let s = p.replace('/', "\\").to_ascii_lowercase();
    let dev = s.strip_prefix(r"\\?\").or_else(|| s.strip_prefix(r"\\.\")).or_else(|| s.strip_prefix(r"\??\"));
    if let Some(rest) = dev {
        let b = rest.as_bytes();
        return !(b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || b[2] == b'\\'));
    }
    if !s.starts_with(r"\\") {
        return false;
    }
    // `\\wsl$`/`\\wsl.localhost` sind nur mit installiertem WSL lokal (#392) – sonst wäre es ein Rechner im Netz.
    !((s.starts_with(r"\\wsl$\") || s.starts_with(r"\\wsl.localhost\")) && wsl_installed())
}

/// Ist WSL installiert (`%SystemRoot%\System32\wsl.exe`; einmal geprüft, lokal)? Außerhalb von Windows: `true`
/// (dort gibt es keine UNC-Freigaben).
pub fn wsl_installed() -> bool {
    static C: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *C.get_or_init(|| {
        if !cfg!(windows) {
            return true;
        }
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        std::path::Path::new(&root).join("System32").join("wsl.exe").is_file()
    })
}

/// Netzwerkpfad im weiteren Sinn: [`is_remote_unc`] oder ein Pfad auf einem verbundenen Netzlaufwerk (`Z:\…`,
/// `GetDriveTypeW` = `DRIVE_REMOTE`; die Abfrage selbst geht nicht ins Netz). Für Prüfungen, die den UI-Thread
/// blockieren könnten (#216).
pub fn is_remote(p: &str) -> bool {
    is_remote_unc(p) || remote_drive(p)
}

fn remote_drive(p: &str) -> bool {
    if !crate::platform::fs::DRIVE_LETTERS {
        return false;
    }
    const DRIVE_REMOTE: u32 = 4;
    let s = p.replace('/', "\\");
    let s = s.strip_prefix(r"\\?\").or_else(|| s.strip_prefix(r"\\.\")).or_else(|| s.strip_prefix(r"\??\")).unwrap_or(&s);
    let Some((d, _)) = drive_split(s) else { return false };
    crate::platform::fs::drive_type(d) == Some(DRIVE_REMOTE)
}

/// WSL-Freigabe in der gewöhnlichen UNC-Form (#421): `\\wsl$\<Distro>\…` oder `\\wsl.localhost\<Distro>\…`, auch mit
/// `/` und in beliebiger Groß-/Kleinschreibung. Nur die Form, ohne Dateisystem und ohne zu prüfen, ob WSL installiert
/// ist (das macht [`is_local_wsl_unc`]). Streng, weil der Pfad sonst doch auf einen anderen Rechner zeigen könnte:
/// keine Geräteform (`\\?\UNC\…`, `\\.\…`), ein Distributionsname aus `A–Z a–z 0–9 . _ -` (wie ihn `wsl --import`
/// erlaubt), kein Teil aus nur Punkten/Leerzeichen (`..`, `. `), keine leeren Teile mittendrin (`\\wsl$\D\\server\…`),
/// kein `:` (alternativer Datenstrom).
pub fn wsl_unc_form(p: &str) -> bool {
    let s = p.replace('/', "\\");
    let lower = s.to_ascii_lowercase();
    // Präfixe sind ASCII: gleiche Bytelänge in `s` und `lower`.
    let Some(at) = [r"\\wsl.localhost\", r"\\wsl$\"].iter().find(|pre| lower.starts_with(**pre)).map(|pre| pre.len()) else {
        return false;
    };
    let rest = &s[at..];
    let rest = rest.strip_suffix('\\').unwrap_or(rest);
    let mut parts = rest.split('\\');
    let dots_only = |c: &str| c.trim_end_matches(['.', ' ']).is_empty();
    let distro = parts.next().unwrap_or_default();
    let distro_ok = distro.len() <= 64
        && !dots_only(distro)
        && !distro.starts_with('-')
        && distro.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'));
    distro_ok && parts.all(|c| !dots_only(c) && !c.contains(':'))
}

/// Lokale WSL-Freigabe: Form nach [`wsl_unc_form`] und WSL installiert (sonst wäre `\\wsl$` ein Rechner im Netz,
/// [`is_remote_unc`]).
pub fn is_local_wsl_unc(p: &str) -> bool {
    wsl_unc_form(p) && !is_remote_unc(p)
}

/// Liegt ein Laufwerkspfad (`L:\home\x`) auf einem Netzlaufwerk oder `subst`-Laufwerk, das auf eine lokale WSL-Freigabe
/// zeigt (#421)? Dann der Pfad als WSL-UNC-Pfad (`\\wsl.localhost\Ubuntu\home\x`). Das Ziel des Laufwerks kommt aus
/// lokalen Tabellen (`platform::fs::drive_target`: `WNetGetConnectionW`, `QueryDosDeviceW`) – es gibt keinen Zugriff
/// aufs Netz und keinen aufs Laufwerk. Lokale Laufwerke (fest, Wechsel-, CD-, RAM-Laufwerk) fragt es gar nicht erst ab.
pub fn wsl_drive_unc(p: &str) -> Option<String> {
    if !crate::platform::fs::DRIVE_LETTERS {
        return None;
    }
    let lookup = |d: char| {
        if matches!(crate::platform::fs::drive_type(d), Some(2 | 3 | 5 | 6)) {
            return None;
        }
        crate::platform::fs::drive_target(d)
    };
    wsl_drive_unc_with(p, &lookup).filter(|u| !is_remote_unc(u))
}

/// Wie [`wsl_drive_unc`] mit eigener Abfrage `target` (Laufwerksbuchstabe → Ziel, wie `drive_target` es meldet) und ohne
/// zu prüfen, ob WSL installiert ist – damit die Entscheidung ohne echtes Netzlaufwerk testbar ist. Ziele: UNC
/// (`\\wsl.localhost\Ubuntu`, Netzlaufwerk), NT-Form (`\??\UNC\wsl$\Ubuntu\x`, `subst` auf eine Freigabe) oder ein
/// anderes Laufwerk (`\??\L:\x`, `subst` auf ein Netzlaufwerk; höchstens 4 Stufen). Alles andere (`\Device\…`,
/// `\\server\share`) ist keine WSL-Freigabe.
pub fn wsl_drive_unc_with(p: &str, target: &dyn Fn(char) -> Option<String>) -> Option<String> {
    let mut cur = p.replace('/', "\\");
    for _ in 0..4 {
        let (d, rest) = drive_split(&cur)?;
        if !(rest.is_empty() || rest.starts_with('\\')) {
            // Laufwerksrelativ (`L:x`) oder `L::…`: nie.
            return None;
        }
        let rest = rest.to_string();
        let t = target(d.to_ascii_uppercase())?;
        let t = t.trim_end_matches('\\');
        let dev = t.strip_prefix(r"\??\").or_else(|| t.strip_prefix(r"\\?\"));
        let unc = match dev {
            Some(body) if body.get(..4).is_some_and(|x| x.eq_ignore_ascii_case(r"UNC\")) => format!(r"\\{}", &body[4..]),
            Some(body) if drive_split(body).is_some() => {
                cur = format!("{body}{rest}");
                continue;
            }
            Some(_) => return None,
            None if t.starts_with(r"\\") => t.to_string(),
            None => return None,
        };
        let full = format!("{unc}{rest}");
        return wsl_unc_form(&full).then_some(full);
    }
    None
}

/// Gibt es den Ordner? Ohne den Aufrufer (oft den UI-Thread) lange zu blockieren (#216): Ein `\\wsl$`-Pfad wird nie
/// geprüft (das könnte die WSL-VM starten) – `None`; ein Netzwerkpfad ([`is_remote`], auch Netzlaufwerk) wird in einem Hilfsthread
/// geprüft, auf den höchstens `wait` gewartet wird – kommt die Antwort nicht rechtzeitig, `None` (der Thread läuft
/// allein zu Ende). Lokale Pfade direkt.
pub fn dir_exists_quick(path: &str, wait: std::time::Duration) -> Option<bool> {
    if crate::wsl::is_wsl_unc(path) {
        return None;
    }
    if !is_remote(path) {
        return Some(std::path::Path::new(path).is_dir());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let p = path.to_string();
    std::thread::Builder::new().name("dir-check".into()).spawn(move || {
        let _ = tx.send(std::path::Path::new(&p).is_dir());
    }).ok()?;
    rx.recv_timeout(wait).ok()
}

/// Pfad für die Shell umrechnen (ohne Quoting), nach der Kennung der Shell (`wsl:<D>`, `gitbash`; andere bleiben).
/// Umrechnung über `targetpath` (#392): `C:\x` → `/mnt/c/x` bzw. `/c/x`, `\\wsl.localhost\<D>\x` → `/x`. Lässt sich ein
/// Pfad nicht umrechnen (andere Distribution, Netzwerkfreigabe), bleibt er beim Linux-Teil bzw. mit `/` statt `\`.
pub fn convert(shell_id: &str, path: &str) -> String {
    use crate::targetpath::PathKind;
    let kind = if let Some(d) = shell_id.strip_prefix("wsl:") {
        PathKind::Wsl { distro: Some(d.to_string()).filter(|d| crate::wsl::valid_distro(d)) }
    } else if shell_id.starts_with("wsl") {
        PathKind::Wsl { distro: None }
    } else if shell_id == "gitbash" {
        PathKind::Msys { root: None }
    } else {
        return path.to_string();
    };
    match kind.to_target(path) {
        Ok(p) => p,
        Err(_) => match crate::wsl::unc_to_linux(path) {
            Some((_, l)) if matches!(kind, PathKind::Wsl { .. }) => l,
            _ => match drive_split(path) {
                Some((d, rest)) if matches!(kind, PathKind::Wsl { .. }) => format!("/mnt/{}{}", d.to_ascii_lowercase(), rest.replace('\\', "/")),
                _ => path.replace('\\', "/"),
            },
        },
    }
}

/// Pfad so formatieren, dass er in der Shell der Sitzung direkt eingefügt werden kann. Gequotet wird nach der Shell, die
/// dort wirklich läuft (`shells::quote_kind`: fish maskiert in `'…'` anders als bash, #57). Umgerechnet nach der Pfadart
/// der Shell (`targetpath`, auch eigene Profile); ein Pfad, der sich nicht umrechnen lässt (andere WSL-Distribution),
/// bleibt unverändert – Aufrufer, die das melden wollen, nehmen `targetpath::for_insert`.
pub fn for_shell(shell: &crate::shells::ShellSpec, path: &str) -> String {
    crate::targetpath::for_insert(shell, path).unwrap_or_else(|_| crate::quote::quote_if_needed(crate::shells::quote_kind(shell), path))
}

/// Pfad, den eine Shell meldet (OSC 7/9;9, Hooks), als Windows-Pfad: Linux-Pfad einer WSL-Distribution →
/// `\\wsl.localhost\<Distro>\…` (mit 9P-Zeichen; leere Distribution = die bekannte Standard-Distribution),
/// `/mnt/c/x` → `C:\x`, Git Bash `/c/x` → `C:\x`. Andere Pfade (und solche, die sich nicht umrechnen lassen) bleiben.
pub fn from_wsl(shell_id: &str, path: &str) -> String {
    use crate::targetpath::PathKind;
    let kind = PathKind::of_id(shell_id);
    if !kind.is_posix() || matches!(kind, PathKind::Native) || !path.starts_with('/') {
        return path.to_string();
    }
    kind.to_windows(path).unwrap_or_else(|_| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sp(id: &str, program: &str) -> crate::shells::ShellSpec {
        crate::shells::ShellSpec { id: id.into(), label: id.into(), program: program.into(), args: vec![] }
    }

    /// Wie eine POSIX-Shell bzw. fish ein Wort liest (nur `'…'`, `\x` außerhalb, Klartext); `None` bei einem Zeichen,
    /// das ein Wort beendet oder etwas auslöst (`;`, Leerzeichen, `$`, …), also bei einer Einschleusung.
    fn read_word(s: &str, fish: bool) -> Option<String> {
        let mut out = String::new();
        let mut it = s.chars().peekable();
        while let Some(c) = it.next() {
            match c {
                '\'' => loop {
                    match it.next()? {
                        '\'' => break,
                        '\\' if fish && matches!(it.peek(), Some('\'') | Some('\\')) => out.push(it.next()?),
                        x => out.push(x),
                    }
                },
                '\\' => out.push(it.next()?),
                c if c.is_whitespace() || ";&|$`#<>()\"".contains(c) => return None,
                c => out.push(c),
            }
        }
        Some(out)
    }

    #[test]
    fn file_names_cannot_inject_commands_in_any_shell() {
        // #57: ein Dateiname, der in POSIX-Quoting für fish eine Einschleusung wäre (`\'` beendet dort nicht das Quoting)
        let name = r"/tmp/x\';touch pwned;#";
        let cases = [
            (sp("sh", "/bin/sh"), false),
            (sp("bash", "/bin/bash"), false),
            (sp("zsh", "/usr/bin/zsh"), false),
            (sp("fish", "/usr/bin/fish"), true),
        ];
        for (s, fish) in cases {
            let q = for_shell(&s, name);
            assert_eq!(read_word(&q, fish).as_deref(), Some(name), "{}: {q}", s.id);
        }
        // fish liest POSIX-Quoting anders: dort wäre es eine Einschleusung (Gegenprobe des Tests)
        assert_ne!(read_word(&crate::quote::quote(crate::quote::Kind::Posix, name), true).as_deref(), Some(name));
        // PowerShell und cmd: ein Argument in Anführungszeichen ohne Ende darin
        let pw = for_shell(&sp("pwsh", "pwsh.exe"), r"C:\x\';touch pwned;#");
        assert_eq!(pw, r"'C:\x\'';touch pwned;#'");
        let cm = for_shell(&sp("cmd", "cmd.exe"), r"C:\x\';touch pwned;#");
        assert_eq!(cm, "\"C:\\x\\';touch pwned;#\"");
        // WSL mit fish als Login-Shell: Quoting für fish
        crate::shellinit::set_login("pf-fish", crate::shellinit::Login::Known(crate::shellinit::LoginInfo { shell: "/usr/bin/fish".into(), ..Default::default() }));
        let w = crate::shells::ShellSpec { id: "wsl:pf-fish".into(), label: "x".into(), program: "wsl.exe".into(), args: vec!["-d".into(), "pf-fish".into()] };
        // (für WSL werden `\` eines Windows-Pfads zu `/`; ein `'` bleibt und wird für fish maskiert)
        let fname = "/tmp/x';touch pwned;#";
        assert_eq!(read_word(&for_shell(&w, fname), true).as_deref(), Some(fname));
        assert_eq!(for_shell(&w, fname), r"'/tmp/x\';touch pwned;#'");
    }

    #[test]
    fn conversions() {
        assert_eq!(for_shell(&sp("powershell", "powershell.exe"), r"C:\Users\Max\a.png"), r"C:\Users\Max\a.png");
        assert_eq!(for_shell(&sp("cmd", "cmd.exe"), r"C:\Program Files\x.txt"), "\"C:\\Program Files\\x.txt\"");
        assert_eq!(for_shell(&sp("wsl:Ubuntu", "wsl.exe"), r"C:\Users\Max\a.png"), "/mnt/c/Users/Max/a.png");
        assert_eq!(for_shell(&sp("gitbash", r"C:\Program Files\Git\bin\bash.exe"), r"D:\Dev\my app\f.rs"), "'/d/Dev/my app/f.rs'");
        assert_eq!(for_shell(&sp("sh", "/bin/sh"), "/home/u/a b"), "'/home/u/a b'");
        // #392: wsl.localhost statt wsl$, /mnt/c als Laufwerk, 9P-Zeichen, UNC beim Einfügen als Linux-Pfad
        assert_eq!(from_wsl("wsl:Ubuntu", "/home/max/.claude/x.jsonl"), r"\\wsl.localhost\Ubuntu\home\max\.claude\x.jsonl");
        assert_eq!(from_wsl("wsl:Ubuntu", "/mnt/c/Users/x"), r"C:\Users\x");
        assert_eq!(from_wsl("wsl:Ubuntu", "/a:b"), "\\\\wsl.localhost\\Ubuntu\\a\u{F03A}b");
        assert_eq!(from_wsl("gitbash", "/c/x"), r"C:\x");
        assert_eq!(from_wsl("powershell", "/home/x"), "/home/x");
        assert_eq!(from_wsl("wsl:Ubuntu", "relative"), "relative");
        assert_eq!(convert("wsl:Ubuntu", r"\\wsl.localhost\Ubuntu\home\u\a"), "/home/u/a");
        assert_eq!(convert("wsl", r"\\wsl$\Ubuntu\srv"), "/srv", "Distribution unbekannt: Linux-Teil");
        assert_eq!(convert("gitbash", r"\\wsl.localhost\Ubuntu\home"), "//wsl.localhost/Ubuntu/home");
        assert_eq!(for_shell(&sp("wsl:Ubuntu", "wsl.exe"), r"\\wsl.localhost\Ubuntu\home\u\my file"), "'/home/u/my file'");
        assert!(is_remote_unc(r"\\evil\share\x.txt"));
        assert!(is_remote_unc("//evil/share/x.txt"));
        assert!(is_remote_unc(r"\\wsl.attacker.com\s\x.txt"));
        assert!(is_remote_unc(r"\\?\UNC\evil\s"));
        assert!(!is_remote_unc(r"\\wsl$\Ubuntu\home"));
        assert!(!is_remote_unc(r"\\wsl.localhost\Ubuntu\home"));
        assert!(!is_remote_unc(r"\\?\C:\x"));
        assert!(!is_remote_unc(r"C:\Users\x"));
        assert!(!is_remote_unc("/home/x"));
        // Geräte- und NT-Pfade, die auf Netzwerkfreigaben zeigen können: nie lokal.
        for p in [r"\\.\GLOBALROOT\Device\Mup\evil\s", r"\??\UNC\evil\s", r"\\.\UNC\evil\s", r"\\.\pipe\x", r"\\?\Volume{x}\a", "//?/UNC/evil/s", r"\??\GLOBALROOT\x"] {
            assert!(is_remote_unc(p), "{p}");
        }
        for p in [r"\\.\C:\x", r"\??\C:\x", "//?/c:/x", r"\\?\D:", r"\home\x", r"rel\a"] {
            assert!(!is_remote_unc(p), "{p}");
        }
    }

    #[test]
    fn quick_dir_check_never_waits_long() {
        let ms = std::time::Duration::from_millis;
        let here = std::env::current_dir().unwrap().to_string_lossy().to_string();
        assert_eq!(dir_exists_quick(&here, ms(10)), Some(true));
        assert_eq!(dir_exists_quick(&format!("{here}\\gibt-es-nicht-xyz"), ms(10)), Some(false));
        // WSL-Freigabe: nie geprüft
        assert_eq!(dir_exists_quick(r"\\wsl.localhost\Ubuntu\home", ms(10)), None);
        assert_eq!(dir_exists_quick(r"\\wsl$\Ubuntu\home", ms(10)), None);
        // „Entfernter“ Pfad (laut is_remote_unc): nur im Hilfsthread, höchstens so lange wie erlaubt (Pipe-Namensraum, kein Netz)
        let t0 = std::time::Instant::now();
        let r = dir_exists_quick(r"\\.\pipe\paneldeck-gibt-es-nicht", ms(200));
        assert!(t0.elapsed() < ms(2000), "{:?}", t0.elapsed());
        assert_ne!(r, Some(true));
        // Lokales Laufwerk ist kein Netzlaufwerk (nur mit Laufwerksbuchstaben)
        #[cfg(windows)]
        {
            let drive = &here[..3];
            assert!(!is_remote(drive) && !is_remote(&here) && !is_remote(&format!(r"\\?\{here}")));
        }
        assert!(is_remote(r"\\server\share"));
        // Lokales Laufwerk: keine WSL-Freigabe (#421)
        assert_eq!(wsl_drive_unc(&here), None);
    }

    /// #421: Laufwerke (Netzlaufwerk, `subst`) auf eine WSL-Freigabe – die Entscheidung ohne echtes Netzlaufwerk,
    /// mit Zielen, wie `WNetGetConnectionW`/`QueryDosDeviceW` sie melden.
    #[test]
    fn drives_to_wsl_shares() {
        let target = |d: char| -> Option<String> {
            Some(match d {
                'L' => r"\\wsl.localhost\Ubuntu",
                'M' => r"\\WSL$\Debian\home\",
                'S' => r"\??\UNC\wsl.localhost\Ubuntu\srv",
                'T' => r"\??\L:\home",
                'U' => r"\??\T:\b",
                'Q' => r"\??\Q:\loop",
                'Z' => r"\\server\share",
                'Y' => r"\Device\LanmanRedirector\;Y:0000000000012345\server\share",
                'X' => r"\??\UNC\server\share",
                'W' => r"\\wsl$\Ubuntu\..\..\server\share",
                'V' => r"\\wsl.localhost.evil.com\Ubuntu",
                'R' => r"\\.\UNC\wsl$\Ubuntu",
                'C' => r"\Device\HarddiskVolume3",
                _ => return None,
            }.to_string())
        };
        let r = |p: &str| wsl_drive_unc_with(p, &target);
        assert_eq!(r(r"L:\home\bastian\development\x3svn-claude-plugin").as_deref(), Some(r"\\wsl.localhost\Ubuntu\home\bastian\development\x3svn-claude-plugin"));
        assert_eq!(r("L:/home/x").as_deref(), Some(r"\\wsl.localhost\Ubuntu\home\x"));
        assert_eq!(r("l:/home/x").as_deref(), Some(r"\\wsl.localhost\Ubuntu\home\x"), "Kleinbuchstabe");
        assert_eq!(r(r"L:\").as_deref(), Some(r"\\wsl.localhost\Ubuntu\"));
        assert_eq!(r("L:").as_deref(), Some(r"\\wsl.localhost\Ubuntu"));
        assert_eq!(r(r"M:\a").as_deref(), Some(r"\\WSL$\Debian\home\a"));
        assert_eq!(r(r"S:\a").as_deref(), Some(r"\\wsl.localhost\Ubuntu\srv\a"), "subst auf eine Freigabe");
        assert_eq!(r(r"T:\a").as_deref(), Some(r"\\wsl.localhost\Ubuntu\home\a"), "subst auf ein WSL-Netzlaufwerk");
        assert_eq!(r(r"U:\a").as_deref(), Some(r"\\wsl.localhost\Ubuntu\home\b\a"), "zwei Stufen");
        for p in ["Lx", "L:x", r"L:\..\..\server\share", r"L:\a\..\b", r"Q:\x", r"Z:\x", r"Y:\x", r"X:\x", r"W:\x", r"V:\x", r"R:\x", r"C:\x", r"K:\x", r"\\wsl$\Ubuntu\x", "/home/x"] {
            assert_eq!(r(p), None, "{p}");
        }
        // Form der Freigabe (die strengen Fälle stehen in `claude_opts`).
        assert!(wsl_unc_form(r"\\wsl.localhost\Ubuntu\x") && wsl_unc_form("//wsl$/Ubuntu/x") && wsl_unc_form(r"\\WSL$\Ubuntu"));
        assert!(!wsl_unc_form(r"\\?\UNC\wsl$\Ubuntu\x") && !wsl_unc_form(r"\\wsl$\..\x") && !wsl_unc_form(r"\\server\s"));
        assert!(!wsl_unc_form("\\\\wsl$\\Ub\u{00FC}ntu\\x"), "nur ASCII im Distributionsnamen");
        assert_eq!(wsl_drive_unc_with("\u{00FC}:\\x", &target), None);
        assert_eq!(wsl_drive_unc_with(r"L:\x", &|_| Some("\\??\\\u{00FC}NC\\x".to_string())), None, "kein Absturz an Zeichengrenzen");
    }
}
