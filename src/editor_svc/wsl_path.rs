//! WSL-Dateien für Agenten (#462, Entscheidung 5): `editor_open` und `editor_save` mit `\\wsl.localhost\<Distro>\…` bzw.
//! `\\wsl$\<Distro>\…` oder einem Linux-Pfad mit `distro` – nur mit dem Schalter *Agenten dürfen WSL-Dateien öffnen*
//! (`agent_wsl`, Standard aus). Jeder andere UNC-Pfad bleibt verboten (`agent_path`).
//!
//! Zwei Stufen: [`parse`] und [`linux_rules`] prüfen nur den Text (rein). [`check`] fragt danach die Linux-Seite (über
//! [`Probe`], im Programm `wsl.exe` ohne Shell) und läuft **nie im UI-Thread**:
//!
//! 1. Die Distribution muss installiert sein (`wsl -l -q`, startet keine VM).
//! 2. `readlink -f` löst alle Verknüpfungen auf; geöffnet wird der aufgelöste Pfad, nicht die Verknüpfung.
//! 3. Der aufgelöste Pfad darf nicht aus der Distribution herausführen: nicht unter den Einhängepunkt der Laufwerke, nicht
//!    unter `/mnt` (Laufwerke, `/mnt/wsl`, `/mnt/wslg`) und nicht auf ein Dateisystem von außen (9P, CIFS, NFS, FUSE,
//!    virtiofs) – das fängt auch selbst eingehängte Windows-Ordner und Netzfreigaben.
//! 4. Es muss eine gewöhnliche Datei sein (kein Ordner, Gerät, Socket oder FIFO).
//!
//! Lässt sich eine der Fragen nicht beantworten, gilt die Datei als nicht erlaubt.

use super::agent_path::{unix_rules, Refusal};
use crate::state::t;
use std::path::PathBuf;

/// Geprüftes Ziel in einer Distribution (nur Text; auf der Platte prüft [`check`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub distro: String,
    /// Absoluter Linux-Pfad.
    pub linux: String,
}

impl Target {
    /// Windows-Schreibweise (`\\wsl.localhost\<Distro>\…`).
    pub fn unc(&self) -> PathBuf {
        PathBuf::from(crate::wsl::linux_to_unc(&self.distro, &self.linux))
    }
}

fn bad(msg: impl Into<String>) -> Refusal {
    ("bad_args".into(), msg.into())
}

fn forbidden(msg: impl Into<String>) -> Refusal {
    ("forbidden".into(), msg.into())
}

fn outside() -> Refusal {
    forbidden(t(
        "Der Pfad führt aus der WSL-Distribution heraus (Windows-Laufwerk, Netzfreigabe oder ein anderes fremdes Dateisystem). Für Dateien auf einem Windows-Laufwerk den Windows-Pfad angeben, z. B. C:\\Projekt\\README.md.",
        "The path leads out of the WSL distribution (Windows drive, network share or another foreign file system). For files on a Windows drive give the Windows path, e.g. C:\\project\\README.md.",
    ))
}

fn unverifiable() -> Refusal {
    forbidden(t(
        "Der Pfad ließ sich in der WSL-Distribution nicht prüfen (sie antwortet nicht oder kennt den Pfad nicht) – ohne Prüfung öffnet und speichert ein Agent dort nichts.",
        "The path could not be checked inside the WSL distribution (it does not answer or does not know the path) – without the check an agent opens and saves nothing there.",
    ))
}

/// Ist das ein Ziel in WSL? `Ok(None)` = nein (gewöhnlicher Pfad ohne `distro`; dafür gilt `agent_path`).
/// `distro` gehört zu einem Linux-Pfad; bei einem UNC-Pfad muss sie, wenn angegeben, dieselbe sein.
pub fn parse(raw: &str, distro: Option<&str>) -> Result<Option<Target>, Refusal> {
    let raw = raw.trim();
    let distro = distro.map(str::trim).filter(|d| !d.is_empty());
    let target = match (crate::wsl::unc_to_linux(raw), distro) {
        (Some((d, linux)), None) => Target { distro: d, linux },
        (Some((d, linux)), Some(want)) => {
            if !d.eq_ignore_ascii_case(want) {
                return Err(bad(t("distro passt nicht zur Distribution im Pfad.", "distro does not match the distribution in the path.")));
            }
            Target { distro: d, linux }
        }
        (None, None) => return Ok(None),
        (None, Some(d)) => {
            if !crate::wsl::valid_distro(d) {
                return Err(bad(t("distro ist kein gültiger Name einer WSL-Distribution.", "distro is not a valid WSL distribution name.")));
            }
            if !raw.starts_with('/') || raw.starts_with("//") {
                return Err(bad(t(
                    "Mit distro muss path ein absoluter Linux-Pfad sein, z. B. /home/ich/projekt/README.md.",
                    "With distro, path must be an absolute Linux path, e.g. /home/me/project/README.md.",
                )));
            }
            Target { distro: d.to_string(), linux: raw.to_string() }
        }
    };
    if crate::wsl::validate_linux_path(&target.linux).is_err() {
        return Err(bad(t("Der Linux-Pfad enthält unzulässige Zeichen oder ist zu lang.", "The Linux path contains characters that are not allowed or is too long.")));
    }
    Ok(Some(target))
}

/// Pfad ohne `.`, `..` und doppelte `/` (rein textlich; `..` über die Wurzel hinaus bleibt an der Wurzel).
fn lexical(p: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for c in p.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Liegt `p` im Ordner `dir` (oder ist er selbst)?
fn inside(p: &str, dir: &str) -> bool {
    let d = dir.trim_end_matches('/');
    p == d || p.strip_prefix(d).is_some_and(|r| r.starts_with('/'))
}

/// Textregeln für einen Linux-Pfad in einer Distribution: keine Geräte (`/dev`, `/proc`, `/sys`, auch über `..`), nichts
/// unter `/mnt` und nichts unter dem eigenen Einhängepunkt `mount` der Laufwerke.
pub fn linux_rules(linux: &str, mount: &str) -> Result<(), Refusal> {
    let p = lexical(linux);
    unix_rules(&p)?;
    if inside(&p, "/mnt") {
        return Err(outside());
    }
    // Einhängepunkt `/` (`root = /` in wsl.conf): die Laufwerke heißen `/c`, `/d` …
    if crate::wsl::mounted_drive(&p, mount).is_some() {
        return Err(outside());
    }
    if mount.trim_end_matches('/') != "" && inside(&p, mount) {
        return Err(outside());
    }
    Ok(())
}

/// Dateisysteme, die nicht zur Distribution gehören (Namen von `stat -f -c %T`, klein). Ein unbekanntes gilt als fremd.
fn foreign_fs(kind: &str) -> bool {
    let k = kind.trim().to_lowercase();
    k.is_empty() || k.starts_with("unknown") || ["9p", "v9fs", "cifs", "smb", "nfs", "fuse", "virtio", "afs", "ceph", "gfs", "ncp", "coda", "lustre", "gpfs", "vmhgfs", "prl_fs"].iter().any(|f| k.contains(f))
}

/// Fragen an die Linux-Seite. Darf blockieren.
pub trait Probe {
    /// Installierte Distributionen (ohne eine zu starten).
    fn distros(&self) -> Option<Vec<String>>;
    /// Alle Verknüpfungen aufgelöst (`readlink -f`).
    fn real(&self, distro: &str, path: &str) -> Option<String>;
    /// (Dateiart wie `stat -c %F`, Dateisystem wie `stat -f -c %T`).
    fn kind(&self, distro: &str, path: &str) -> Option<(String, String)>;
    /// Einhängepunkt der Laufwerke.
    fn mount(&self, distro: &str) -> String;
}

/// Die echte Linux-Seite über `wsl.exe` (in Tests antwortet sie nie).
pub struct Real;

impl Probe for Real {
    fn distros(&self) -> Option<Vec<String>> {
        if cfg!(test) {
            return None;
        }
        crate::wsl::list_distros(crate::wsl::SLOW_TIMEOUT)
    }
    fn real(&self, distro: &str, path: &str) -> Option<String> {
        crate::wsl::real_linux_path(distro, path)
    }
    fn kind(&self, distro: &str, path: &str) -> Option<(String, String)> {
        crate::wsl::file_kind(distro, path)
    }
    fn mount(&self, distro: &str) -> String {
        use crate::wsl::Backend;
        crate::wsl::cached_mount(distro).or_else(|| if cfg!(test) { None } else { crate::wsl::WslExe.mount_root(distro) }).unwrap_or_else(|| crate::wsl::DEFAULT_MOUNT.to_string())
    }
}

/// Vollständige Prüfung (blockiert; nur im Hilfsthread): liefert das aufgelöste Ziel.
pub fn check(target: &Target, probe: &dyn Probe) -> Result<Target, Refusal> {
    let installed = probe.distros().ok_or_else(unverifiable)?;
    let Some(distro) = installed.into_iter().find(|d| d.eq_ignore_ascii_case(&target.distro)) else {
        return Err(("not_found".into(), t("Diese WSL-Distribution ist nicht installiert (siehe wsl_status).", "This WSL distribution is not installed (see wsl_status).").into()));
    };
    let mount = probe.mount(&distro);
    linux_rules(&target.linux, &mount)?;
    let real = probe.real(&distro, &target.linux).ok_or_else(unverifiable)?;
    linux_rules(&real, &mount)?;
    let real = lexical(&real);
    let Some((kind, fs)) = probe.kind(&distro, &real) else {
        return Err((
            "not_found".into(),
            t("Diese Datei gibt es in der WSL-Distribution nicht (oder sie ist nicht lesbar).", "This file does not exist in the WSL distribution (or it is not readable).").into(),
        ));
    };
    if foreign_fs(&fs) {
        return Err(outside());
    }
    match kind.trim() {
        "regular file" | "regular empty file" => {}
        "directory" => return Err(bad(t("Das ist ein Ordner – editor_open öffnet nur Dateien.", "That is a folder – editor_open only opens files."))),
        _ => return Err(forbidden(t("Das ist keine gewöhnliche Datei.", "That is not a regular file."))),
    }
    Ok(Target { distro, linux: real })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Ersatz: Verknüpfungen, Dateiarten und Dateisysteme als Tabelle.
    #[derive(Default)]
    struct Fake {
        links: HashMap<String, String>,
        kinds: HashMap<String, (String, String)>,
        mount: Option<String>,
        down: bool,
    }

    impl Fake {
        fn file(mut self, p: &str, fs: &str) -> Fake {
            self.kinds.insert(p.into(), ("regular file".into(), fs.into()));
            self
        }
        fn link(mut self, from: &str, to: &str) -> Fake {
            self.links.insert(from.into(), to.into());
            self
        }
    }

    impl Probe for Fake {
        fn distros(&self) -> Option<Vec<String>> {
            (!self.down).then(|| vec!["Ubuntu".into(), "Debian".into()])
        }
        fn real(&self, _d: &str, p: &str) -> Option<String> {
            Some(self.links.get(p).cloned().unwrap_or_else(|| p.to_string()))
        }
        fn kind(&self, _d: &str, p: &str) -> Option<(String, String)> {
            self.kinds.get(p).cloned()
        }
        fn mount(&self, _d: &str) -> String {
            self.mount.clone().unwrap_or_else(|| "/mnt/".into())
        }
    }

    fn code<T: std::fmt::Debug>(r: Result<T, Refusal>) -> String {
        r.map(|_| "ok".to_string()).unwrap_or_else(|e| e.0)
    }

    fn t_(d: &str, l: &str) -> Target {
        Target { distro: d.into(), linux: l.into() }
    }

    #[test]
    fn only_wsl_unc_and_linux_paths_with_distro_are_wsl_targets() {
        for p in [r"\\wsl.localhost\Ubuntu\home\a\x.txt", r"\\wsl$\Ubuntu\home\a\x.txt", "//wsl.localhost/Ubuntu/home/a/x.txt", r"\\?\UNC\wsl.localhost\Ubuntu\home\a\x.txt"] {
            assert_eq!(parse(p, None).unwrap(), Some(t_("Ubuntu", "/home/a/x.txt")), "{p}");
        }
        assert_eq!(parse("/home/a/x.txt", Some("Ubuntu")).unwrap(), Some(t_("Ubuntu", "/home/a/x.txt")));
        // kein WSL-Ziel: dafür gelten weiter die bisherigen Regeln (UNC verboten)
        for p in [r"C:\x.txt", r"\\server\share\x.txt", "/home/a/x.txt", r"\\wsl.localhost.evil\Ubuntu\x"] {
            assert_eq!(parse(p, None).unwrap(), None, "{p}");
        }
        assert_eq!(code(super::super::agent_path::windows_rules(r"\\server\share\x.txt")), "forbidden");
        // widersprüchlich oder unzulässig
        assert_eq!(code(parse(r"\\wsl$\Ubuntu\x", Some("Debian"))), "bad_args");
        for (p, d) in [(r"C:\x.txt", "Ubuntu"), (r"\\server\share\x", "Ubuntu"), ("//server/share/x", "Ubuntu"), ("home/x", "Ubuntu"), ("~/x", "Ubuntu"), ("/x", "-e"), ("/x", r"a\b"), ("/a\"b", "Ubuntu"), ("/a\nb", "Ubuntu")] {
            assert_eq!(code(parse(p, Some(d))), "bad_args", "{p} {d}");
        }
    }

    #[test]
    fn drives_devices_and_mounts_are_refused_even_with_dots() {
        for p in ["/mnt/c/x", "/mnt/wsl/other/x", "/mnt/wslg/x", "/mnt", "/home/../mnt/c/x", "//mnt/./c/x", "/dev/sda", "/home/../proc/1/environ", "/sys/x"] {
            assert_eq!(code(linux_rules(p, "/mnt/")), "forbidden", "{p}");
        }
        assert_eq!(code(linux_rules("/win/c/x", "/win/")), "forbidden");
        assert_eq!(code(linux_rules("/c/x", "/")), "forbidden");
        for p in ["/home/a/x", "/mntx/c", "/home/mnt/c/x", "/etc/hosts"] {
            assert_eq!(code(linux_rules(p, "/mnt/")), "ok", "{p}");
        }
    }

    #[test]
    fn links_never_lead_out_of_the_distribution() {
        let f = Fake::default()
            .file("/home/a/x", "ext2/ext3")
            .file("/mnt/c/secret", "v9fs")
            .file("/srv/share/x", "cifs")
            .file("/data/win/x", "v9fs")
            .file("/odd/x", "UNKNOWN (0x1234)")
            .link("/home/a/ok", "/home/a/x")
            .link("/home/a/win", "/mnt/c/secret")
            .link("/home/a/dev", "/dev/sda")
            .link("/home/a/share", "/srv/share/x");
        assert_eq!(check(&t_("ubuntu", "/home/a/ok"), &f).unwrap(), t_("Ubuntu", "/home/a/x"), "geöffnet wird das aufgelöste Ziel");
        for p in ["/home/a/win", "/home/a/dev", "/home/a/share", "/data/win/x", "/odd/x"] {
            assert_eq!(code(check(&t_("Ubuntu", p), &f)), "forbidden", "{p}");
        }
        assert_eq!(code(check(&t_("Arch", "/home/a/x"), &f)), "not_found");
        assert_eq!(code(check(&t_("Ubuntu", "/home/a/none"), &f)), "not_found");
    }

    #[test]
    fn only_regular_files_and_nothing_without_an_answer() {
        let mut f = Fake::default().file("/home/a/x", "ext2/ext3");
        for (k, want) in [("directory", "bad_args"), ("fifo", "forbidden"), ("socket", "forbidden"), ("character special file", "forbidden"), ("regular empty file", "ok")] {
            f.kinds.insert("/home/a/x".into(), (k.into(), "ext2/ext3".into()));
            assert_eq!(code(check(&t_("Ubuntu", "/home/a/x"), &f)), want, "{k}");
        }
        f.down = true;
        assert_eq!(code(check(&t_("Ubuntu", "/home/a/x"), &f)), "forbidden", "WSL antwortet nicht");
        // Die echte Seite antwortet in Tests nie.
        assert_eq!(code(check(&t_("Ubuntu", "/home/a/x"), &Real)), "forbidden");
    }
}
