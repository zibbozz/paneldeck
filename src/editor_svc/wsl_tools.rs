//! `editor_open` und `editor_save` für Dateien in WSL (#462, Entscheidung 5). Die Prüfung auf der Linux-Seite blockiert und
//! läuft darum im Hilfsthread ([`super::wsl_path::check`]); hier stehen die Schritte davor und danach, die der Hub in der
//! UI-Schleife ausführt:
//!
//! 1. [`open_plan`] / [`save_plan`]: Schalter, gesperrte Projekte, Datenordner – vor jeder Frage an WSL.
//! 2. `wsl_path::check` im Hilfsthread.
//! 3. [`open_finish`] / [`save_finish`]: Schalter und Regeln noch einmal am **aufgelösten** Pfad, dann ausführen. Der Hub prüft
//!    vorher Stufe und Zugriff erneut.

use super::settings::{AgentRight, EditorSettings};
use super::tools::{bool_arg, data_folder_refused, er, opened, require, resolve, save_with, str_arg, EditorHost, R};
use super::wsl_path::{parse, Target};
use crate::state::t;
use serde_json::Value;
use std::path::{Path, PathBuf};

type E = (String, String);

/// Schalter *Agenten dürfen WSL-Dateien öffnen* (zusätzlich zu dem der Aktion).
pub fn require_wsl(s: &EditorSettings) -> Result<(), E> {
    if s.agent_wsl {
        return Ok(());
    }
    Err(crate::mcp::errors::er(
        "forbidden",
        "switch_off",
        t(
            "WSL-Dateien sind für Agenten aus: Der Schalter „Agenten dürfen WSL-Dateien öffnen“ (Einstellungen → Agenten → Editor) ist nicht an. Nur der Nutzer kann ihn einschalten.",
            "WSL files are off for agents: the switch “Agents may open WSL files” (Settings → Agents → Editor) is not on. Only the user can switch it on.",
        ),
    ))
}

/// Schreibweisen eines Ziels, unter denen ein gesperrter Ordner eingetragen sein kann.
fn spellings(target: &Target) -> [PathBuf; 3] {
    let unc = target.unc();
    let dollar = unc.to_string_lossy().replacen(r"\\wsl.localhost\", r"\\wsl$\", 1);
    [unc, PathBuf::from(dollar), PathBuf::from(&target.linux)]
}

/// Gesperrtes Projekt oder Datenordner?
fn refused(host: &dyn EditorHost, target: &Target) -> Result<(), E> {
    let all = spellings(target);
    if all.iter().any(|p| host.hidden(p)) {
        return Err(crate::access::locked_error());
    }
    if all.iter().any(|p| host.protected(p)) {
        return Err(data_folder_refused());
    }
    Ok(())
}

/// Geht `editor_open` in eine Distribution? `Ok(None)` = nein (dann gilt der gewöhnliche Weg).
pub fn open_plan(host: &dyn EditorHost, s: &EditorSettings, args: &Value) -> Result<Option<Target>, E> {
    let Some(p) = str_arg(args, "path")? else {
        if str_arg(args, "distro")?.is_some() {
            return Err(er("bad_args", t("distro gehört zu path (Linux-Pfad).", "distro goes with path (a Linux path).")));
        }
        return Ok(None);
    };
    let distro = str_arg(args, "distro")?;
    // Die Schalter vor jeder Auskunft über den Pfad.
    require(s, AgentRight::Open)?;
    let Some(target) = parse(p, distro)? else { return Ok(None) };
    require_wsl(s)?;
    if bool_arg(args, "untitled")? || str_arg(args, "text")?.is_some() {
        return Err(er("bad_args", t("untitled und text gehen nicht zusammen mit path.", "untitled and text do not go with path.")));
    }
    refused(host, &target)?;
    Ok(Some(target))
}

/// Nach der Prüfung öffnen: `checked` = aufgelöstes Ziel. Die Datei lädt im Hintergrund (nie im UI-Thread).
pub fn open_finish(host: &mut dyn EditorHost, s: &EditorSettings, args: &Value, checked: &Target) -> R {
    require(s, AgentRight::Open)?;
    require_wsl(s)?;
    refused(host, checked)?;
    let show = bool_arg(args, "show")?;
    let path = checked.unc();
    let same = |p: &Path| parse(&p.to_string_lossy(), None).ok().flatten().is_some_and(|t| t.distro.eq_ignore_ascii_case(&checked.distro) && t.linux == checked.linux);
    if let Some(d) = host.docs().into_iter().find(|d| d.path.as_deref().is_some_and(same)) {
        if show {
            host.show(d.id);
        }
        return opened(host, d.id, true);
    }
    let id = host.open_wsl(&path, show).map_err(|e| er("internal", e))?;
    opened(host, id, false)
}

/// Speichert `editor_save` in eine Distribution? `Ok(None)` = nein (gewöhnlicher Weg, dort bleiben UNC-Pfade verboten).
pub fn save_plan(host: &dyn EditorHost, s: &EditorSettings, args: &Value) -> Result<Option<Target>, E> {
    require(s, AgentRight::Save)?;
    let d = resolve(&host.docs(), args)?;
    let Some(target) = d.path.as_deref().and_then(|p| parse(&p.to_string_lossy(), None).ok().flatten()) else { return Ok(None) };
    require_wsl(s)?;
    refused(host, &target)?;
    Ok(Some(target))
}

/// Nach der Prüfung speichern. `planned` = Ziel beim Start (das Dokument muss noch dieselbe Datei haben), `checked` = das
/// aufgelöste Ziel.
pub fn save_finish(host: &mut dyn EditorHost, s: &EditorSettings, args: &Value, planned: &Target, checked: &Target) -> R {
    let now = save_plan(host, s, args)?;
    if now.as_ref() != Some(planned) {
        return Err(er("conflict", t("Das Dokument hat inzwischen eine andere Datei – nichts wurde gespeichert.", "The document has another file by now – nothing was saved.")));
    }
    refused(host, checked)?;
    save_with(host, s, args, |_| true, true)
}

#[cfg(test)]
mod tests {
    use super::super::tools::fake::FakeHost;
    use super::super::tools;
    use super::*;
    use serde_json::json;

    fn on() -> EditorSettings {
        EditorSettings { agent_open: true, agent_save: true, agent_edit: true, agent_wsl: true, ..Default::default() }
    }

    fn code<T>(r: Result<T, E>) -> String {
        r.map(|_| "ok".to_string()).unwrap_or_else(|e| e.0)
    }

    fn target(l: &str) -> Target {
        Target { distro: "Ubuntu".into(), linux: l.into() }
    }

    #[test]
    fn both_switches_are_needed_and_other_unc_paths_stay_forbidden() {
        let mut h = FakeHost::default();
        let a = json!({"path": "/home/a/x.txt", "distro": "Ubuntu"});
        assert_eq!(open_plan(&h, &on(), &a).unwrap(), Some(target("/home/a/x.txt")));
        assert_eq!(code(open_plan(&h, &EditorSettings { agent_wsl: false, ..on() }, &a)), "forbidden");
        assert_eq!(code(open_plan(&h, &EditorSettings { agent_open: false, ..on() }, &a)), "forbidden");
        assert!(!EditorSettings::default().agent_wsl, "Standard aus");
        // andere UNC-Pfade: kein WSL-Ziel, der gewöhnliche Weg lehnt sie ab
        let net = json!({"path": r"\\server\share\x.txt"});
        assert_eq!(open_plan(&h, &on(), &net).unwrap(), None);
        assert_eq!(code(tools::open(&mut h, &on(), &net)), "forbidden");
        // ohne den Weg über die Prüfung öffnet das Werkzeug selbst nie eine WSL-Datei
        assert_eq!(code(tools::open(&mut h, &on(), &json!({"path": r"\\wsl.localhost\Ubuntu\home\a\x.txt"}))), "forbidden");
        assert!(h.docs.is_empty());
        for bad in [json!({"distro": "Ubuntu"}), json!({"distro": "Ubuntu", "untitled": true}), json!({"path": "/x", "distro": "Ubuntu", "untitled": true})] {
            assert_eq!(code(open_plan(&h, &on(), &bad)), "bad_args", "{bad}");
        }
    }

    #[test]
    fn locked_projects_apply_to_the_given_and_the_resolved_path() {
        for lock in [r"\\wsl.localhost\Ubuntu\home\a", r"\\wsl$\Ubuntu\home\a", "/home/a"] {
            let mut h = FakeHost { hidden: Some(lock.into()), ..Default::default() };
            assert_eq!(code(open_plan(&h, &on(), &json!({"path": "/home/a/x", "distro": "Ubuntu"}))), crate::access::LOCKED_CODE, "{lock}");
            // Verknüpfung außerhalb, Ziel im gesperrten Ordner
            assert_eq!(code(open_finish(&mut h, &on(), &json!({"path": "/tmp/l", "distro": "Ubuntu"}), &target("/home/a/x"))), crate::access::LOCKED_CODE, "{lock}");
        }
    }

    #[test]
    fn open_and_save_after_the_check() {
        let mut h = FakeHost::default();
        let a = json!({"path": "/home/a/x.txt", "distro": "Ubuntu"});
        let v = open_finish(&mut h, &on(), &a, &target("/home/a/x.txt")).unwrap();
        assert_eq!((v["already_open"].as_bool(), v["path"].as_str()), (Some(false), Some(r"\\wsl.localhost\Ubuntu\home\a\x.txt")));
        assert_eq!(open_finish(&mut h, &on(), &a, &target("/home/a/x.txt")).unwrap()["already_open"], true);
        let id = v["doc"].as_u64().unwrap();
        h.doc_mut(id).info.dirty = true;
        let s = json!({"doc": id});
        assert_eq!(code(tools::save(&mut h, &on(), &s, |_| true)), "forbidden", "ohne Prüfung nie");
        let plan = save_plan(&h, &on(), &s).unwrap().unwrap();
        assert_eq!(code(save_finish(&mut h, &on(), &s, &target("/other"), &plan)), "conflict");
        assert_eq!(code(save_finish(&mut h, &EditorSettings { agent_wsl: false, ..on() }, &s, &plan, &plan)), "forbidden", "Schalter inzwischen aus");
        assert!(h.doc(id).saved.is_none());
        assert_eq!(save_finish(&mut h, &on(), &s, &plan, &plan).unwrap()["saved"], true);
        // eine gewöhnliche Datei geht nicht diesen Weg
        let l = h.add(Some(r"C:\w\a.txt".into()), "x");
        assert_eq!(save_plan(&h, &on(), &json!({"doc": l})).unwrap(), None);
    }
}
