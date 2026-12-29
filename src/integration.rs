//! Windows-Integration pro Benutzer (ohne Administratorrechte): Autostart und Kontextmenü im Dateimanager.
//! Gelesen und geschrieben wird über die Registry-API unter HKCU (Unicode-sicher); alles ist rückgängig machbar.
//! Linux (#149): XDG-Autostart und Kontextmenü als Dateien im Benutzerordner (`platform::desktop`); macOS (#150):
//! LaunchAgent für den Autostart, Finder-Schnellaktionen (#525, experimentell).
//!
//! Das Kontextmenü (#525, seit 3.11.0: eine Gruppe „Paneldeck ▸“ mit schaltbaren Einträgen) beschreibt `crate::ctxmenu`;
//! hier wird es auf dem System ausgeführt (`ctx_*`).
//!
//! Instanzen mit eigenem Datenordner/Profil (`--data-dir`, `--profile`) tragen ihre Argumente in die Befehle ein
//! (Aufbau und Namen: `crate::launch`). Autostart hat je Instanz einen eigenen Run-Wert; das Kontextmenü gibt es nur
//! einmal (feste Schlüssel), die Instanz, die es zuletzt schreibt, steht im Befehl.
//!
//! Was geschrieben wird, beschreibt ein reiner „Plan“ (`RegOp`-Liste, getestet); ausgeführt wird er von
//! `platform::registry::apply` (ohne Umsetzung auf dem System: Status „aus“, Schreiben meldet „nicht unterstützt“).

// Linux: der Registry-Plan wird nur von den Tests benutzt.
#![cfg_attr(unix, allow(dead_code))]

use std::path::Path;

use crate::launch;
#[cfg_attr(unix, allow(unused_imports))]
use crate::platform::registry::{self, RegOp};

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Zustand einer Integration aus Sicht dieser Instanz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Nicht eingetragen.
    Off,
    /// Eingetragen, genau mit dem Befehl dieser Instanz.
    Mine,
    /// Eingetragen, aber mit einem anderen Befehl (andere .exe oder andere Instanz) – der gespeicherte Befehl.
    Other(String),
}

impl Status {
    pub fn is_mine(&self) -> bool {
        *self == Status::Mine
    }
    pub fn other(&self) -> Option<&str> {
        match self {
            Status::Other(c) => Some(c),
            _ => None,
        }
    }
}

fn status_of(stored: Option<&str>, want: Result<String, String>) -> Status {
    match (stored, want) {
        (None, _) => Status::Off,
        (Some(s), Ok(w)) if launch::same_command(s, &w) => Status::Mine,
        (Some(s), _) => Status::Other(s.to_string()),
    }
}

/// Status des Autostarts dieser Instanz aus dem gespeicherten Run-Wert (ihres eigenen Namens).
fn autostart_status_of(stored: Option<&str>, exe: &Path, args: &[String]) -> Status {
    status_of(stored, launch::run_command(exe, args))
}

/// Plan für den Autostart: nur der Run-Wert dieser Instanz.
fn autostart_plan(on: bool, exe: &Path, args: &[String]) -> Result<Vec<RegOp>, String> {
    let name = launch::run_value_name(&launch::Instance::from_args(args));
    Ok(vec![if on {
        RegOp::SetStr { key: RUN_KEY.into(), name: Some(name), value: launch::run_command(exe, args)? }
    } else {
        RegOp::DeleteValue { key: RUN_KEY.into(), name }
    }])
}

/// Befehl des Editor-Eintrags bis 3.10 (`*\shell\PaneldeckEdit`): `"<exe>" [Instanz-Argumente] --edit "%1"` – für die
/// Übernahme beim Update (#525).
pub fn edit_context_command(exe: &Path, args: &[String]) -> Result<String, String> {
    Ok(format!("{} --edit \"%1\"", launch::command_line(exe, args)?))
}

/// Beim Deinstallieren: Run-Werte `Paneldeck (…)` (Instanzen mit Profil/Datenordner), deren Programm diese .exe ist.
/// Der Standardwert `Paneldeck` gehört dem Installer und wird dort entfernt.
fn instance_run_values_for(values: &[(String, String)], exe: &Path) -> Vec<String> {
    let exe = exe.to_string_lossy();
    values
        .iter()
        .filter(|(name, data)| launch::is_instance_run_value(name) && launch::same_path(launch::program_of(data), &exe))
        .map(|(name, _)| name.clone())
        .collect()
}

fn this_exe() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_default()
}

/// Autostart dieser Instanz: aus, an (eigener Run-Wert mit genau ihrem Befehl) oder auf etwas anderes zeigend.
#[cfg(unix)]
pub fn autostart_status() -> Status {
    let args = launch::instance_args();
    linux_status(crate::platform::desktop::autostart_stored(&args), crate::platform::desktop::autostart_expected(&args))
}

/// Linux: gespeicherter gegen erwarteten `Exec`-Wert (genau gleich = „an“).
#[cfg(unix)]
fn linux_status(stored: Option<String>, want: Result<String, String>) -> Status {
    match (stored, want) {
        (None, _) => Status::Off,
        (Some(s), Ok(w)) if s == w => Status::Mine,
        (Some(s), _) => Status::Other(s),
    }
}

/// Autostart dieser Instanz ein-/ausschalten (Linux: `~/.config/autostart/<name>.desktop`).
#[cfg(unix)]
pub fn set_autostart(on: bool, _exe: &Path) -> Result<(), String> {
    crate::platform::desktop::set_autostart(on, &launch::instance_args())
}

#[cfg(unix)]
pub fn remove_instance_autostarts() {}

#[cfg(windows)]
pub fn autostart_status() -> Status {
    let args = launch::instance_args();
    let name = launch::run_value_name(&launch::Instance::from_args(&args));
    autostart_status_of(registry::get_str(RUN_KEY, Some(&name)).as_deref(), &this_exe(), &args)
}

/// Autostart dieser Instanz ein-/ausschalten; berührt nur ihren eigenen Run-Wert.
#[cfg(windows)]
pub fn set_autostart(on: bool, exe: &Path) -> Result<(), String> {
    registry::apply(&autostart_plan(on, exe, &launch::instance_args())?)
}

/// Vom Deinstallationsprogramm (`--uninstall-hooks`): Autostart-Werte `Paneldeck (…)` entfernen, die auf diese .exe
/// zeigen. Best-Effort, still.
#[cfg(windows)]
pub fn remove_instance_autostarts() {
    for name in instance_run_values_for(&registry::values(RUN_KEY), &this_exe()) {
        let _ = registry::apply(&[RegOp::DeleteValue { key: RUN_KEY.into(), name }]);
    }
}

// ---------------------------------------------------------------------------------------- Kontextmenü (#525)

use crate::ctxmenu::{self, ProfileItem};
use crate::state::Lang;

/// Kontextmenü: aus, von dieser Instanz geschrieben oder von einer anderen (deren Befehl).
pub fn ctx_status() -> Status {
    sys::status(&this_exe(), &launch::instance_args())
}

/// Kontextmenü nach den Einstellungen schreiben (alles Ausgeschaltete entfernen). Beschriftungen in `lang` (der
/// gespeicherten Sprache, nicht der von `--lang`). Nur auf ausdrücklichen Wunsch des Nutzers – nie von Agenten.
pub fn ctx_apply(s: &ctxmenu::Settings, profiles: &[ProfileItem], lang: Lang) -> Result<(), String> {
    sys::apply(s, profiles, &this_exe(), &launch::instance_args(), lang)
}

/// Beim Start des Hubs: beim ersten Start mit 3.11.0 den Zustand des Systems übernehmen (bisherige Einträge an, in die
/// Gruppe verschoben; alles Neue aus); danach ein Menü dieser Instanz auf den aktuellen Stand bringen (neuer Aufbau,
/// andere Sprache, geänderte Profile) bzw. die Einstellung angleichen, wenn das Menü fehlt oder einer anderen Instanz
/// gehört. `Ok(true)` = Einstellungen geändert (speichern).
pub fn ctx_startup(s: &mut ctxmenu::Settings, profiles: &[ProfileItem], lang: Lang) -> Result<bool, String> {
    sys::startup(s, profiles, &this_exe(), &launch::instance_args(), lang)
}

/// Vom Deinstallationsprogramm (`--uninstall-hooks`): alles entfernen, wenn es auf diese .exe zeigt (gleich welche
/// Instanz). Best-Effort, still.
pub fn ctx_remove_if_ours() {
    sys::remove_if_ours(&this_exe());
}

/// Gemeinsamer Ablauf beim Start (für alle Systeme, getestet über die Attrappen): `adopt` liest den Zustand des Systems,
/// `status` den Besitzer, `in_sync` vergleicht, `write` schreibt.
pub fn startup_with(
    s: &mut ctxmenu::Settings,
    adopt: &dyn Fn() -> ctxmenu::windows::Adopted,
    status: &dyn Fn() -> Status,
    in_sync: &dyn Fn(&ctxmenu::Settings) -> bool,
    write: &mut dyn FnMut(&ctxmenu::Settings) -> Result<(), String>,
) -> Result<bool, String> {
    if !s.adopted {
        let a = adopt();
        s.adopted = true;
        s.on = a.on;
        s.profile_submenu |= a.profile_submenu;
        if a.found {
            write(s)?;
        }
        return Ok(true);
    }
    match status() {
        Status::Mine => {
            if !in_sync(s) {
                write(s)?;
            }
            Ok(false)
        }
        // Fehlt das Menü (z. B. von Hand oder vom Aufräumen entfernt) oder gehört es einer anderen Instanz, zeigen die
        // Schalter dieser Instanz „aus“ – Einschalten übernimmt es dann.
        _ if s.on.iter().any(|id| ctxmenu::entry(id).is_some()) => {
            s.on.retain(|id| ctxmenu::entry(id).is_none());
            Ok(true)
        }
        _ => Ok(false),
    }
}

#[cfg(windows)]
mod sys {
    use super::*;
    use crate::platform::registry::{Store, System};

    pub fn status(exe: &Path, args: &[String]) -> Status {
        ctxmenu::windows::status(&System, exe, args)
    }

    /// Klassisches Menü und die Einträge für das Windows-11-Menü (die Registrierung des Pakets ist ein eigener Schritt,
    /// `ctxmenu::win11`).
    pub fn plan(s: &ctxmenu::Settings, profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> Result<Vec<RegOp>, String> {
        let mut ops = ctxmenu::windows::plan(s, profiles, exe, args, lang)?;
        ops.extend(ctxmenu::win11::spec_plan(s, profiles, exe, args, lang)?);
        Ok(ops)
    }

    pub fn apply(s: &ctxmenu::Settings, profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> Result<(), String> {
        System.apply(&plan(s, profiles, exe, args, lang)?)
    }

    pub fn startup(s: &mut ctxmenu::Settings, profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> Result<bool, String> {
        startup_in(&mut System, s, profiles, exe, args, lang)
    }

    pub fn startup_in(store: &mut dyn Store, s: &mut ctxmenu::Settings, profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> Result<bool, String> {
        let adopted = ctxmenu::windows::adopt(store, exe, args);
        let status = ctxmenu::windows::status(store, exe, args);
        let sync = |s: &ctxmenu::Settings| plan(s, profiles, exe, args, lang).is_ok_and(|ops| ctxmenu::windows::in_sync(store, &ops));
        let synced: Vec<bool> = vec![sync(s)];
        let mut writes: Vec<Vec<RegOp>> = Vec::new();
        let r = startup_with(s, &|| adopted.clone(), &|| status.clone(), &|_| synced[0], &mut |s| {
            writes.push(plan(s, profiles, exe, args, lang)?);
            Ok(())
        });
        for w in writes {
            store.apply(&w)?;
        }
        r
    }

    pub fn remove_if_ours(exe: &Path) {
        if ctxmenu::windows::points_to(&System, exe) {
            let _ = System.apply(&ctxmenu::windows::remove_plan());
            let _ = System.apply(&[RegOp::DeleteTree { key: ctxmenu::win11::SPEC_KEY.into() }]);
            // Windows-11-Paket (#525) gehört zu diesem Menü.
            if ctxmenu::win11::registered_in(&System).is_some() {
                let _ = ctxmenu::win11_pkg::unregister(None);
            }
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod sys {
    use super::*;
    use crate::platform::desktop;

    // Statt `exe` gilt `desktop::this_exe()` (bei einem AppImage die .AppImage-Datei, nicht der vorübergehende Ort).
    pub fn status(_exe: &Path, args: &[String]) -> Status {
        match desktop::context_stored() {
            None => Status::Off,
            Some(s) if ctxmenu::linux::exec_is_mine(&s, &desktop::this_exe(), args) => Status::Mine,
            Some(s) => Status::Other(s),
        }
    }

    pub fn apply(s: &ctxmenu::Settings, profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> Result<(), String> {
        desktop::apply(&desktop::context_plan(s, profiles, exe, args, lang)?)
    }

    pub fn startup(s: &mut ctxmenu::Settings, profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> Result<bool, String> {
        let adopted = desktop::context_adopt(exe, args);
        let st = status(exe, args);
        let synced = desktop::context_plan(s, profiles, exe, args, lang).is_ok_and(|ops| desktop::in_sync(&ops));
        startup_with(s, &|| adopted.clone(), &|| st.clone(), &|_| synced, &mut |s| apply(s, profiles, exe, args, lang))
    }

    pub fn remove_if_ours(_exe: &Path) {}
}

#[cfg(target_os = "macos")]
mod sys {
    use super::*;
    use crate::platform::desktop;

    pub fn status(exe: &Path, args: &[String]) -> Status {
        desktop::context_status(exe, args)
    }

    pub fn apply(s: &ctxmenu::Settings, profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> Result<(), String> {
        desktop::set_context(s, profiles, exe, args, lang)
    }

    pub fn startup(s: &mut ctxmenu::Settings, profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> Result<bool, String> {
        let adopted = desktop::context_adopt(exe, args);
        let st = status(exe, args);
        startup_with(s, &|| adopted.clone(), &|| st.clone(), &|s| desktop::context_in_sync(s, profiles, exe, args, lang), &mut |s| apply(s, profiles, exe, args, lang))
    }

    pub fn remove_if_ours(_exe: &Path) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn set(key: &str, name: Option<&str>, value: &str) -> RegOp {
        RegOp::SetStr { key: key.into(), name: name.map(Into::into), value: value.into() }
    }

    #[test]
    fn autostart_plan_strings() {
        let exe = PathBuf::from(r"C:\Users\A B\AppData\Local\Programs\Paneldeck\paneldeck.exe");
        let e = r#""C:\Users\A B\AppData\Local\Programs\Paneldeck\paneldeck.exe""#;
        // Standardinstanz: exakt wie 2.0.0 (und wie der Installer)
        assert_eq!(autostart_plan(true, &exe, &[]).unwrap(), [set(RUN_KEY, Some("Paneldeck"), &format!("{e} --tray"))]);
        assert_eq!(autostart_plan(false, &exe, &[]).unwrap(), [RegOp::DeleteValue { key: RUN_KEY.into(), name: "Paneldeck".into() }]);
        let w = s(&["--profile", "Work"]);
        assert_eq!(autostart_plan(true, &exe, &w).unwrap(), [set(RUN_KEY, Some("Paneldeck (work)"), &format!("{e} --profile Work --tray"))]);
        assert_eq!(autostart_plan(false, &exe, &w).unwrap(), [RegOp::DeleteValue { key: RUN_KEY.into(), name: "Paneldeck (work)".into() }]);
        assert_eq!(RUN_KEY, r"Software\Microsoft\Windows\CurrentVersion\Run");
        assert!(autostart_plan(true, &exe, &s(&["--data-dir", r"D:\100%"])).is_err());
    }

    #[test]
    fn status_three_states() {
        let exe = PathBuf::from(r"C:\pd\paneldeck.exe");
        let work = s(&["--profile", "work"]);
        assert_eq!(autostart_status_of(Some(r#""C:\pd\paneldeck.exe" --tray"#), &exe, &[]), Status::Mine);
        assert_eq!(autostart_status_of(Some(r#""c:\PD\paneldeck.exe" --tray"#), &exe, &[]), Status::Mine);
        assert_eq!(autostart_status_of(None, &exe, &[]), Status::Off);
        let old = r#""D:\old\paneldeck.exe" --tray"#;
        assert_eq!(autostart_status_of(Some(old), &exe, &[]), Status::Other(old.into()));
        assert_eq!(autostart_status_of(Some(r#""C:\pd\paneldeck.exe" --profile work --tray"#), &exe, &work), Status::Mine);
        assert!(autostart_status_of(Some(r#""C:\pd\paneldeck.exe" --tray"#), &exe, &work).other().is_some());
    }

    /// Start mit der Registry-Attrappe (#525): Übernahme, Nachziehen, fremde Instanz.
    #[cfg(windows)]
    #[test]
    fn startup_adopts_and_resyncs() {
        use crate::ctxmenu::windows::{FOLDER_KEY, LEGACY_KEYS};
        use crate::platform::registry::{Mem, Store};
        let exe = PathBuf::from(r"C:\pd\paneldeck.exe");
        let mut m = Mem::default();
        // 3.10: Ordner-Menü + Editor-Eintrag dieser Instanz
        for (k, cmd) in [
            (format!(r"{FOLDER_KEY}\command"), launch::context_command(&exe, &[], false, "%1").unwrap()),
            (format!(r"{}\command", LEGACY_KEYS[0]), launch::context_command(&exe, &[], true, "%1").unwrap()),
            (format!(r"{}\command", LEGACY_KEYS[2]), edit_context_command(&exe, &[]).unwrap()),
        ] {
            m.apply(&[RegOp::SetStr { key: k, name: None, value: cmd }]).unwrap();
        }
        let mut s = ctxmenu::Settings::default();
        assert!(sys::startup_in(&mut m, &mut s, &[], &exe, &[], Lang::En).unwrap());
        assert!(s.adopted);
        assert_eq!(s.on, ["terminal", "claude", "open"]);
        assert!(m.exists(&format!(r"{FOLDER_KEY}\shell\01terminal\command")) && !m.exists(LEGACY_KEYS[2]));
        // zweiter Start: nichts zu tun
        let before = m.dump("Software");
        assert!(!sys::startup_in(&mut m, &mut s, &[], &exe, &[], Lang::En).unwrap());
        assert_eq!(m.dump("Software"), before);
        // andere Sprache: neu geschrieben, Einstellungen bleiben
        assert!(!sys::startup_in(&mut m, &mut s, &[], &exe, &[], Lang::De).unwrap());
        assert_eq!(m.get(&format!(r"{FOLDER_KEY}\shell\01terminal"), Some("MUIVerb")).as_deref(), Some("Terminal hier öffnen"));
        // andere Instanz übernimmt das Menü: diese zeigt danach „aus“ und schreibt nichts
        let work = vec!["--profile".to_string(), "work".to_string()];
        let mut w = ctxmenu::Settings { adopted: true, ..Default::default() };
        w.set("compare", true);
        m.apply(&sys::plan(&w, &[], &exe, &work, Lang::En).unwrap()).unwrap();
        let before = m.dump("Software");
        assert!(sys::startup_in(&mut m, &mut s, &[], &exe, &[], Lang::En).unwrap());
        assert!(s.on.is_empty());
        assert_eq!(m.dump("Software"), before, "fremdes Menü unberührt");
        // erster Start ohne Einträge: nichts an, nichts geschrieben
        let mut empty = Mem::default();
        let mut s = ctxmenu::Settings::default();
        assert!(sys::startup_in(&mut empty, &mut s, &[], &exe, &[], Lang::En).unwrap());
        assert!(s.adopted && s.on.is_empty() && empty.keys.is_empty());
    }

    #[test]
    fn uninstall_picks_only_our_instance_values() {
        let exe = PathBuf::from(r"C:\Users\A\AppData\Local\Programs\Paneldeck\paneldeck.exe");
        let vals = vec![
            ("Paneldeck".to_string(), r#""C:\Users\A\AppData\Local\Programs\Paneldeck\paneldeck.exe" --tray"#.to_string()),
            ("Paneldeck (p1)".to_string(), r#""C:\Users\A\AppData\Local\Programs\Paneldeck\paneldeck.exe" --profile p1 --tray"#.to_string()),
            ("Paneldeck (abcd1234)".to_string(), r#""c:/users/a/appdata/local/programs/paneldeck/PANELDECK.exe" --data-dir "D:\x y" --tray"#.to_string()),
            ("Paneldeck (portable)".to_string(), r#""D:\Tools\paneldeck.exe" --profile portable --tray"#.to_string()),
            ("OneDrive".to_string(), r#""C:\Program Files\OneDrive\OneDrive.exe" /background"#.to_string()),
        ];
        assert_eq!(instance_run_values_for(&vals, &exe), s(&["Paneldeck (p1)", "Paneldeck (abcd1234)"]));
    }
}
