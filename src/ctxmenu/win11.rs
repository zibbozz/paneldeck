//! Erstes Windows-11-Kontextmenü (#525): „Paneldeck ▸“ direkt im neuen Menü, nicht erst unter „Weitere Optionen
//! anzeigen“. Das geht nur mit einem COM-Objekt (`IExplorerCommand`) und **Paket-Identität**:
//!
//! * `paneldeck_shell.dll` (Workspace-Mitglied `crates/paneldeck-shell`) – klein, lädt kein egui, liest die Einträge bei
//!   jedem Öffnen des Menüs aus der Registry ([`SPEC_KEY`], von Paneldeck geschrieben, [`spec_plan`]) und startet beim
//!   Klick nur `paneldeck.exe` mit allen markierten Pfaden in **einem** Aufruf.
//! * ein **Sparse-Paket** (Paket mit externem Ort = Programmordner) mit [`manifest`]: Erweiterung
//!   `windows.fileExplorerContextMenus` und COM-Server (Surrogat) für die DLL. Gebaut wird es unsigniert beim Release
//!   (`makeappx`, `tools/build-shell-package.ps1`); signiert wird es erst auf dem Zielrechner – mit einem dort erzeugten
//!   Schlüssel, der direkt danach gelöscht wird. Vertraut wird nur dem öffentlichen Zertifikat (`CurrentUser\TrustedPeople`,
//!   falls Windows das nicht annimmt, `LocalMachine\TrustedPeople` mit Administratorrechten). Kein Schlüssel im Download,
//!   keine Kosten (Entscheidung „Kontextmenü-Interview Runde 1“, „Detail-Runde A/L“).
//!
//! Standard aus (Schalter in den Einstellungen bzw. im Installer); das klassische Menü bleibt als Rückfall.

use super::{Entry, ProfileItem, Settings, Sub, Target, GROUP_TITLE, PDF_TITLE};
use crate::platform::registry::{RegOp, Store};
use crate::state::Lang;
use std::path::Path;

/// Einträge für die DLL (HKCU). Gehört zu `Software\Paneldeck` (wird mit der Deinstallation entfernt).
pub const SPEC_KEY: &str = r"Software\Paneldeck\ShellMenu";
/// Aufbau-Version der Einträge (die DLL ignoriert eine unbekannte).
pub const SPEC_VERSION: &str = "1";

/// Name, Herausgeber und Anwendung des Pakets – fest, weil das Manifest der DLL sie vorab kennen muss.
pub const PACKAGE_NAME: &str = "Paneldeck.ShellMenu";
pub const PUBLISHER: &str = "CN=Paneldeck Local Shell";
pub const APP_ID: &str = "Paneldeck";
/// CLSID des `IExplorerCommand` in `paneldeck_shell.dll` (muss mit `crates/paneldeck-shell/src/lib.rs` übereinstimmen).
pub const CLSID: &str = "B7D3F0A2-5C61-4E8B-A1D9-7F2E64C3B905";
/// Dateiname der DLL im Programmordner.
pub const DLL: &str = "paneldeck_shell.dll";
/// Unsigniertes Paket im Programmordner (vom Installer gelegt) und die signierte Kopie im Datenordner.
pub const PACKAGE_FILE: &str = "paneldeck-shell.msix";

fn set(key: &str, name: &str, value: &str) -> RegOp {
    RegOp::SetStr { key: key.into(), name: Some(name.into()), value: value.into() }
}

/// Plan für die Einträge der DLL: alles unter [`SPEC_KEY`] neu, nur wenn das Windows-11-Menü eingeschaltet ist.
///
/// ```text
/// Software\Paneldeck\ShellMenu   Version=1  Command="<exe>" <instanz…>  Title=Paneldeck  Icon=<exe>
///   01terminal  Label=…  Args=--open  Target=folder  Ext=  Min=1  Max=1  Group=  Multi=0
///   …           (Group=PDF für die Untergruppe, Group=<Terminal-Beschriftung> für das Profil-Untermenü)
/// ```
pub fn spec_plan(s: &Settings, profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> Result<Vec<RegOp>, String> {
    let mut ops = vec![RegOp::DeleteTree { key: SPEC_KEY.into() }];
    if !s.win11 || !s.any_on() {
        return Ok(ops);
    }
    let base = super::windows::base(exe, args)?;
    ops.push(set(SPEC_KEY, "Version", SPEC_VERSION));
    ops.push(set(SPEC_KEY, "Command", &base));
    ops.push(set(SPEC_KEY, "Title", GROUP_TITLE));
    ops.push(set(SPEC_KEY, "Icon", &exe.to_string_lossy()));
    let mut n = 0;
    let mut item = |ops: &mut Vec<RegOp>, id: &str, label: &str, e: &Entry, a: &[String], group: &str| {
        n += 1;
        let k = format!(r"{SPEC_KEY}\{n:02}{id}");
        let (min, max) = e.count.range();
        ops.push(set(&k, "Label", label));
        ops.push(set(&k, "Args", &a.join(" ")));
        ops.push(set(&k, "Target", if e.target == Target::Folder { "folder" } else { "files" }));
        ops.push(set(&k, "Ext", &e.kinds.exts().join(";")));
        ops.push(set(&k, "Min", &min.to_string()));
        ops.push(set(&k, "Max", &max.unwrap_or(0).to_string()));
        ops.push(set(&k, "Group", group));
        ops.push(set(&k, "Multi", if e.multi() || a.first().is_some_and(|x| x == "--ctx") { "1" } else { "0" }));
    };
    for e in s.enabled() {
        let group = if e.sub == Sub::Pdf { PDF_TITLE } else { "" };
        if e.id == "terminal" && s.profile_submenu && !profiles.is_empty() {
            let g = e.label(lang);
            item(&mut ops, e.id, lang.t("Standardprofil", "Default profile"), e, &e.args(), g);
            for (id, name) in profiles.iter().take(super::windows::MAX_PROFILES) {
                item(&mut ops, &format!("terminal_p{id}"), name, e, &Entry::profile_args(*id), g);
            }
        } else {
            item(&mut ops, e.id, e.label(lang), e, &e.args(), group);
        }
    }
    Ok(ops)
}

/// Paketversion aus der Programmversion (`3.11.0` → `3.11.0.0`; Pre-Release-Teile fallen weg).
pub fn package_version(v: &str) -> String {
    let core = v.split(['-', '+']).next().unwrap_or("0.0.0");
    let mut parts: Vec<u32> = core.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    parts.resize(4, 0);
    parts.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(".")
}

/// Vorlage des Paket-Manifests (auch für `tools/build-shell-package.ps1`, das das Paket beim Release baut).
const MANIFEST_TEMPLATE: &str = include_str!("../../installer/shell/AppxManifest.xml.in");

/// `AppxManifest.xml` des Sparse-Pakets (Programmordner als externer Ort).
pub fn manifest(version: &str) -> String {
    MANIFEST_TEMPLATE.replace("@VERSION@", &package_version(version))
}

/// Zustand des Windows-11-Menüs (für die Einstellungen).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Kein Windows 11 (bzw. älter als 10.0.22000): es gibt nur das klassische Menü.
    Unsupported,
    /// DLL oder Paket fehlen im Programmordner (portables ZIP ohne Paket, Entwickler-Build).
    Missing,
    /// Nicht registriert.
    Off,
    /// Registriert (Paketversion).
    On(String),
}

/// Paketliste von Windows für den angemeldeten Benutzer (nur lesen): je registriertem Paket ein Unterschlüssel
/// `<Name>_<Version>_<Architektur>__<Herausgeber-ID>`.
pub const REPO_KEY: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";

/// Version des registrierten Pakets (höchste, falls mehrere), sonst `None`.
pub fn registered_in(store: &dyn Store) -> Option<String> {
    let prefix = format!("{}_", PACKAGE_NAME.to_lowercase());
    store
        .subkeys(REPO_KEY)
        .into_iter()
        .filter(|k| k.to_lowercase().starts_with(&prefix))
        .filter_map(|k| k.split('_').nth(1).map(str::to_string))
        .max_by_key(|v| v.split('.').map(|p| p.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>())
}

/// Zustand aus Windows-Build (`None` = unbekannt), DLL und Paket im Programmordner und der Registrierung.
/// Ein registriertes Paket gilt auch ohne Dateien als „an“ (damit es sich wieder ausschalten lässt).
pub fn state_of(build: Option<u32>, dll: bool, package: bool, registered: Option<String>) -> State {
    match build {
        Some(b) if b >= 22000 => {}
        _ => return State::Unsupported,
    }
    if let Some(v) = registered {
        return State::On(v);
    }
    if !dll || !package {
        return State::Missing;
    }
    State::Off
}

/// Zustand auf diesem Rechner.
pub fn state(exe: &Path) -> State {
    let build = crate::platform::registry::get_str_machine(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", Some("CurrentBuildNumber")).and_then(|b| b.trim().parse().ok());
    let dir = exe.parent().unwrap_or(Path::new("."));
    let registered = registered_in(&crate::platform::registry::System);
    state_of(if cfg!(windows) { build } else { None }, dir.join(DLL).is_file(), dir.join(PACKAGE_FILE).is_file(), registered)
}

/// Hat Windows die Installation abgelehnt, weil es dem Zertifikat nicht vertraut? (Dann hilft nur
/// `LocalMachine\TrustedPeople`, mit Administratorrechten.) `CERT_E_UNTRUSTEDROOT`, `CERT_E_CHAINING`,
/// `TRUST_E_NOSIGNATURE`, `CERT_E_UNTRUSTEDCA`, `0x800B0100`–`0x800B0112` allgemein.
pub fn needs_machine_trust(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    e.contains("0x800b01") || e.contains("0x800b0109") || e.contains("untrusted root") || e.contains("nicht vertrauenswürdig")
}

/// PowerShell-Zeichenkette in einfachen Anführungszeichen. PowerShell behandelt in `'…'` auch die typografischen
/// Anführungszeichen ‘ ’ ‚ ‛ als Begrenzer (Security-Review 3.11.0, N1: ein Ordner „Bob’s Tools“ beendete sonst die
/// Zeichenkette) – sie werden wie `'` verdoppelt (wie `elevated_script`); sonst wird nichts ersetzt.
pub fn ps_quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('\'');
    for c in s.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            o.push(c);
        }
        o.push(c);
    }
    o.push('\'');
    o
}

/// PowerShell: Paket mit externem Ort (Programmordner) für den angemeldeten Benutzer registrieren.
pub fn add_command(msix: &Path, external: &Path) -> String {
    format!(
        "$ErrorActionPreference='Stop'; Add-AppxPackage -Path {} -ExternalLocation {}",
        ps_quote(&msix.to_string_lossy()),
        ps_quote(&external.to_string_lossy())
    )
}

/// PowerShell: alle Registrierungen des Pakets für den angemeldeten Benutzer entfernen (fehlt es, kein Fehler).
pub fn remove_command() -> String {
    format!("$ErrorActionPreference='Stop'; Get-AppxPackage -Name {} | Remove-AppxPackage", ps_quote(PACKAGE_NAME))
}

/// Allgemeiner Name (CN) des Zertifikats, mit dem das Paket auf dem Zielrechner signiert wird (= [`PUBLISHER`]).
pub const CERT_CN: &str = "Paneldeck Local Shell";

/// DER-Kodierung: Tag, Länge (kurz bzw. lang), Inhalt.
pub fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = content.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes: Vec<u8> = n.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

/// X.500-Name `CN=Paneldeck Local Shell` (Herausgeber im Manifest muss genau so lauten).
pub fn subject_der() -> Vec<u8> {
    let cn_oid = der(0x06, &[0x55, 0x04, 0x03]);
    let value = der(0x0c, CERT_CN.as_bytes());
    der(0x30, &der(0x31, &der(0x30, &[cn_oid, value].concat())))
}

/// Erweiterte Schlüsselverwendung: nur Codesignatur (1.3.6.1.5.5.7.3.3).
pub fn eku_code_signing_der() -> Vec<u8> {
    der(0x30, &der(0x06, &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03]))
}

/// Schlüsselverwendung: nur digitale Signatur.
pub fn key_usage_der() -> Vec<u8> {
    der(0x03, &[0x07, 0x80])
}

/// Basiseinschränkungen: keine Zertifizierungsstelle.
pub fn basic_constraints_der() -> Vec<u8> {
    der(0x30, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::registry::{Mem, Store};
    use std::path::PathBuf;

    #[test]
    fn spec_for_the_dll() {
        let exe = PathBuf::from(r"C:\P\paneldeck.exe");
        let mut s = Settings { adopted: true, ..Default::default() };
        for id in ["terminal", "compare", "open"] {
            s.set(id, true);
        }
        // aus: nur entfernen
        assert_eq!(spec_plan(&s, &[], &exe, &[], Lang::En).unwrap(), [RegOp::DeleteTree { key: SPEC_KEY.into() }]);
        s.win11 = true;
        s.profile_submenu = true;
        let mut m = Mem::default();
        m.apply(&spec_plan(&s, &[(5, "Pwsh".into())], &exe, &[], Lang::En).unwrap()).unwrap();
        assert_eq!(m.get(SPEC_KEY, Some("Command")).as_deref(), Some(r#""C:\P\paneldeck.exe""#));
        assert_eq!(m.subkeys(SPEC_KEY), ["01terminal", "02terminal_p5", "03open", "04compare"]);
        let t = format!(r"{SPEC_KEY}\02terminal_p5");
        assert_eq!(m.get(&t, Some("Group")).as_deref(), Some("Open terminal here"));
        assert_eq!(m.get(&t, Some("Args")).as_deref(), Some("--ctx terminal:5"));
        assert_eq!(m.get(&t, Some("Multi")).as_deref(), Some("1"));
        let c = format!(r"{SPEC_KEY}\04compare");
        assert_eq!((m.get(&c, Some("Min")).unwrap(), m.get(&c, Some("Max")).unwrap()), ("2".into(), "2".into()));
        assert_eq!(m.get(&c, Some("Target")).as_deref(), Some("files"));
        assert_eq!(m.get(&format!(r"{SPEC_KEY}\03open"), Some("Multi")).as_deref(), Some("0"), "--edit: ein Aufruf je Datei");
    }

    #[test]
    fn state_needs_windows_11_and_the_files() {
        assert_eq!(state_of(None, true, true, None), State::Unsupported);
        assert_eq!(state_of(Some(19045), true, true, Some("3.11.0.0".into())), State::Unsupported);
        assert_eq!(state_of(Some(22631), true, false, None), State::Missing);
        assert_eq!(state_of(Some(26200), true, true, None), State::Off);
        assert_eq!(state_of(Some(26200), false, false, Some("3.11.0.0".into())), State::On("3.11.0.0".into()), "ausschaltbar auch ohne Dateien");
    }

    #[test]
    fn registration_is_read_from_the_package_repository() {
        let mut m = Mem::default();
        assert_eq!(registered_in(&m), None);
        let set = |k: &str| RegOp::SetStr { key: format!(r"{REPO_KEY}\{k}"), name: Some("x".into()), value: "1".into() };
        m.apply(&[set("Microsoft.Foo_1.0.0.0_x64__abc"), set("Paneldeck.ShellMenu_3.9.0.0_x64__1a2b3c"), set("paneldeck.shellmenu_3.11.0.0_x64__1a2b3c"), set("Paneldeck.ShellMenuX_9.0.0.0_x64__z")])
            .unwrap();
        assert_eq!(registered_in(&m).as_deref(), Some("3.11.0.0"), "höchste Version, Groß-/Kleinschreibung egal, kein Präfix-Treffer");
    }

    #[test]
    fn powershell_commands_quote_paths() {
        let c = add_command(Path::new(r"C:\Users\O'Neil\AppData\shell\paneldeck-shell.msix"), Path::new(r"C:\P q"));
        assert_eq!(c, r"$ErrorActionPreference='Stop'; Add-AppxPackage -Path 'C:\Users\O''Neil\AppData\shell\paneldeck-shell.msix' -ExternalLocation 'C:\P q'");
        assert!(remove_command().ends_with("Get-AppxPackage -Name 'Paneldeck.ShellMenu' | Remove-AppxPackage"));
        // Security-Review 3.11.0, N1: typografische Anführungszeichen beenden in PowerShell `'…'` ebenfalls – verdoppeln.
        assert_eq!(ps_quote("Bob\u{2019}s ‘x‚y‛'"), "'Bob\u{2019}\u{2019}s ‘‘x‚‚y‛‛'''");
        let c = add_command(Path::new(r"C:\Users\Bob’s Tools\p.msix"), Path::new(r"C:\Bob’s; calc;’"));
        assert!(c.ends_with(r"-Path 'C:\Users\Bob’’s Tools\p.msix' -ExternalLocation 'C:\Bob’’s; calc;’’'"), "{c}");
        assert!(needs_machine_trust("Deployment failed with HRESULT: 0x800B0109, A certificate chain processed, but terminated in a root certificate which is not trusted"));
        assert!(!needs_machine_trust("Deployment failed with HRESULT: 0x80073CF3"));
    }

    #[test]
    fn certificate_parts_are_valid_der() {
        assert_eq!(der(0x04, &[1, 2]), [0x04, 2, 1, 2]);
        let long = der(0x04, &[0u8; 300]);
        assert_eq!(&long[..4], &[0x04, 0x82, 0x01, 0x2c]);
        let s = subject_der();
        assert_eq!((s[0], s[1] as usize), (0x30, s.len() - 2));
        assert!(s.windows(CERT_CN.len()).any(|w| w == CERT_CN.as_bytes()));
        assert_eq!(PUBLISHER, format!("CN={CERT_CN}"));
        assert_eq!(eku_code_signing_der(), [0x30, 0x0a, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03]);
        assert_eq!(key_usage_der(), [0x03, 0x02, 0x07, 0x80]);
        assert_eq!(basic_constraints_der(), [0x30, 0x00]);
    }

    #[test]
    fn package_manifest() {
        assert_eq!(package_version("3.11.0"), "3.11.0.0");
        assert_eq!(package_version("4.0.0-rc.1"), "4.0.0.0");
        let m = manifest("3.11.0");
        assert!(m.contains(r#"<Identity Name="Paneldeck.ShellMenu" Publisher="CN=Paneldeck Local Shell" Version="3.11.0.0""#));
        assert!(m.contains("<uap10:AllowExternalContent>true</uap10:AllowExternalContent>"));
        assert!(m.contains(&format!("<Application Id=\"{APP_ID}\"")) && !m.contains("@VERSION@"));
        assert_eq!(m.matches(&format!("Clsid=\"{CLSID}\"")).count(), 3);
        assert!(m.contains(r#"Type="Directory\Background""#) && m.contains(&format!(r#"<com:Class Id="{CLSID}" Path="paneldeck_shell.dll""#)));
        // Die DLL muss dieselbe CLSID haben.
        let dll = include_str!("../../crates/paneldeck-shell/src/lib.rs");
        assert!(dll.contains(&CLSID.to_lowercase().replace('-', "_")) || dll.contains(CLSID), "CLSID in paneldeck-shell");
    }
}
