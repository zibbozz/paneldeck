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
use crate::platform::registry::RegOp;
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

/// `AppxManifest.xml` des Sparse-Pakets (Programmordner als externer Ort).
pub fn manifest(version: &str) -> String {
    let v = package_version(version);
    let verb = |ty: &str| format!("            <desktop5:ItemType Type=\"{ty}\">\n              <desktop5:Verb Id=\"Paneldeck\" Clsid=\"{CLSID}\" />\n            </desktop5:ItemType>\n");
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:uap10="http://schemas.microsoft.com/appx/manifest/uap/windows10/10"
  xmlns:desktop4="http://schemas.microsoft.com/appx/manifest/desktop/windows10/4"
  xmlns:desktop5="http://schemas.microsoft.com/appx/manifest/desktop/windows10/5"
  xmlns:com="http://schemas.microsoft.com/appx/manifest/com/windows10"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
  IgnorableNamespaces="uap uap10 desktop4 desktop5 com rescap">
  <Identity Name="{PACKAGE_NAME}" Publisher="{PUBLISHER}" Version="{v}" ProcessorArchitecture="x64" />
  <Properties>
    <DisplayName>Paneldeck context menu</DisplayName>
    <PublisherDisplayName>Paneldeck</PublisherDisplayName>
    <Logo>paneldeck-shell.png</Logo>
    <uap10:AllowExternalContent>true</uap10:AllowExternalContent>
  </Properties>
  <Resources>
    <Resource Language="en-us" />
  </Resources>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.19041.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Capabilities>
    <rescap:Capability Name="runFullTrust" />
    <rescap:Capability Name="unvirtualizedResources" />
  </Capabilities>
  <Applications>
    <Application Id="{APP_ID}" Executable="paneldeck.exe" uap10:TrustLevel="mediumIL" uap10:RuntimeBehavior="win32App">
      <uap:VisualElements AppListEntry="none" DisplayName="Paneldeck" Description="Paneldeck context menu" BackgroundColor="transparent" Square150x150Logo="paneldeck-shell.png" Square44x44Logo="paneldeck-shell.png" />
      <Extensions>
        <desktop4:Extension Category="windows.fileExplorerContextMenus">
          <desktop4:FileExplorerContextMenus>
{}{}{}          </desktop4:FileExplorerContextMenus>
        </desktop4:Extension>
        <com:Extension Category="windows.comServer">
          <com:ComServer>
            <com:SurrogateServer DisplayName="Paneldeck context menu">
              <com:Class Id="{CLSID}" Path="{DLL}" ThreadingModel="STA" />
            </com:SurrogateServer>
          </com:ComServer>
        </com:Extension>
      </Extensions>
    </Application>
  </Applications>
</Package>
"#,
        verb("Directory"),
        verb("Directory\\Background"),
        verb("*")
    )
}

/// Identitäts-Manifest der DLL (Ressource `RT_MANIFEST` 2): ohne passende Angaben lädt Explorer die Erweiterung nicht.
pub fn dll_identity_manifest() -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<assembly manifestVersion=\"1.0\" xmlns=\"urn:schemas-microsoft-com:asm.v1\">\n  <assemblyIdentity version=\"1.0.0.0\" name=\"Paneldeck.ShellMenu\" />\n  <msix xmlns=\"urn:schemas-microsoft-com:msix.v1\" publisher=\"{PUBLISHER}\" packageName=\"{PACKAGE_NAME}\" applicationId=\"{APP_ID}\" />\n</assembly>\n"
    )
}

/// Zustand des Windows-11-Menüs (für die Einstellungen).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Kein Windows 11 (bzw. älter als 10.0.22000): es gibt nur das klassische Menü.
    Unsupported,
    /// DLL oder Paket fehlen im Programmordner (portables ZIP, Entwickler-Build).
    Missing,
    /// Nicht registriert.
    Off,
    /// Registriert (Paketversion).
    On(String),
}

/// Zustand aus Windows-Build (`None` = unbekannt), DLL und Paket im Programmordner. Die Registrierung selbst
/// (Signieren auf dem Zielrechner, `PackageManager`) ist in diesem Stand noch nicht eingebaut – siehe `handoff-525`.
pub fn state_of(build: Option<u32>, dll: bool, package: bool) -> State {
    match build {
        Some(b) if b >= 22000 => {}
        _ => return State::Unsupported,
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
    state_of(if cfg!(windows) { build } else { None }, dir.join(DLL).is_file(), dir.join(PACKAGE_FILE).is_file())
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
        assert_eq!(state_of(None, true, true), State::Unsupported);
        assert_eq!(state_of(Some(19045), true, true), State::Unsupported);
        assert_eq!(state_of(Some(22631), true, false), State::Missing);
        assert_eq!(state_of(Some(26200), true, true), State::Off);
    }

    #[test]
    fn package_manifest() {
        assert_eq!(package_version("3.11.0"), "3.11.0.0");
        assert_eq!(package_version("4.0.0-rc.1"), "4.0.0.0");
        let m = manifest("3.11.0");
        assert!(m.contains(r#"<Identity Name="Paneldeck.ShellMenu" Publisher="CN=Paneldeck Local Shell" Version="3.11.0.0""#));
        assert!(m.contains("<uap10:AllowExternalContent>true</uap10:AllowExternalContent>"));
        assert_eq!(m.matches(&format!("Clsid=\"{CLSID}\"")).count(), 3);
        assert!(m.contains(r#"Type="Directory\Background""#) && m.contains(&format!(r#"<com:Class Id="{CLSID}" Path="paneldeck_shell.dll""#)));
        assert!(dll_identity_manifest().contains(r#"publisher="CN=Paneldeck Local Shell" packageName="Paneldeck.ShellMenu" applicationId="Paneldeck""#));
        // Die DLL muss dieselbe CLSID haben.
        let dll = include_str!("../../crates/paneldeck-shell/src/lib.rs");
        assert!(dll.contains(&CLSID.to_lowercase().replace('-', "_")) || dll.contains(CLSID), "CLSID in paneldeck-shell");
    }
}
