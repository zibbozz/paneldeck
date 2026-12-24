//! Windows (#464): the registry entries as a pure plan against a [`Store`] (HKCU). Per extension:
//! `Software\Classes\Paneldeck.<ext>` (type name, icon, command), the value `Paneldeck.<ext>` under
//! `Software\Classes\.<ext>\OpenWithProgids` and the value `.<ext>` under `Capabilities\FileAssociations`; once:
//! `Capabilities` and the value `Paneldeck` under `RegisteredApplications`. The key `.<ext>` itself belongs to the
//! system and other programs and is never deleted; `UserChoice` is never touched.

// Linux/macOS: used by the tests only.
#![cfg_attr(not(windows), allow(dead_code))]

use super::{classify, description, type_name, State};
use crate::launch;
use crate::platform::registry::{RegOp, Store};
use crate::state::Lang;
use std::path::Path;

pub const CAPABILITIES: &str = r"Software\Paneldeck\Capabilities";
pub const ASSOCIATIONS: &str = r"Software\Paneldeck\Capabilities\FileAssociations";
pub const REGISTERED: &str = r"Software\RegisteredApplications";
pub const APP_NAME: &str = "Paneldeck";
/// Resource id of the document icon in the `.exe` (`build.rs`).
pub const ICON_ID: u32 = 101;

pub fn prog_id(ext: &str) -> String {
    format!("Paneldeck.{ext}")
}

pub fn prog_key(ext: &str) -> String {
    format!(r"Software\Classes\Paneldeck.{ext}")
}

pub fn open_with_key(ext: &str) -> String {
    format!(r"Software\Classes\.{ext}\OpenWithProgids")
}

/// Command of this instance: `"<exe>" [instance args] --edit "%1"`.
pub fn command(exe: &Path, args: &[String]) -> Result<String, String> {
    crate::integration::edit_context_command(exe, args)
}

fn icon(exe: &Path) -> String {
    format!("\"{}\",-{ICON_ID}", exe.display())
}

fn set(key: impl Into<String>, name: Option<&str>, value: impl Into<String>) -> RegOp {
    RegOp::SetStr { key: key.into(), name: name.map(Into::into), value: value.into() }
}

/// Register `exts` for this instance (takes them over from others).
pub fn register_plan(exts: &[String], exe: &Path, args: &[String], lang: Lang) -> Result<Vec<RegOp>, String> {
    let cmd = command(exe, args)?;
    let mut ops = Vec::new();
    for e in exts.iter().filter_map(|e| super::check(e).ok()) {
        let key = prog_key(&e);
        let name = type_name(&e, lang);
        ops.push(set(&key, None, &name));
        ops.push(set(&key, Some("FriendlyTypeName"), &name));
        ops.push(set(format!(r"{key}\DefaultIcon"), None, icon(exe)));
        ops.push(set(format!(r"{key}\Application"), Some("ApplicationName"), APP_NAME));
        ops.push(set(format!(r"{key}\Application"), Some("ApplicationDescription"), description(lang)));
        ops.push(set(format!(r"{key}\shell\open\command"), None, &cmd));
        ops.push(set(open_with_key(&e), Some(&prog_id(&e)), ""));
        ops.push(set(ASSOCIATIONS, Some(&format!(".{e}")), prog_id(&e)));
    }
    if !ops.is_empty() {
        ops.push(set(CAPABILITIES, Some("ApplicationName"), APP_NAME));
        ops.push(set(CAPABILITIES, Some("ApplicationDescription"), description(lang)));
        ops.push(set(CAPABILITIES, Some("ApplicationIcon"), format!("\"{}\",0", exe.display())));
        ops.push(set(REGISTERED, Some(APP_NAME), CAPABILITIES));
    }
    Ok(ops)
}

fn stored(store: &dyn Store, ext: &str) -> Option<String> {
    store.get(&format!(r"{}\shell\open\command", prog_key(ext)), None)
}

/// State of one extension.
pub fn state(store: &dyn Store, ext: &str, exe: &Path, args: &[String], exists: &dyn Fn(&str) -> bool) -> State {
    let Ok(want) = command(exe, args) else { return State::Missing };
    let complete = store.get(&open_with_key(ext), Some(&prog_id(ext))).is_some() && store.get(ASSOCIATIONS, Some(&format!(".{ext}"))).is_some() && store.get(REGISTERED, Some(APP_NAME)).is_some();
    classify(stored(store, ext).as_deref(), &want, complete, exists)
}

/// Extensions that may carry entries of ours: those listed in `Capabilities`, the built-in ones and `more`.
pub fn candidates(store: &dyn Store, more: &[String]) -> Vec<String> {
    let listed = store.values(ASSOCIATIONS).into_iter().filter_map(|(n, _)| super::normalize(&n));
    let builtin = crate::editor::syntax::languages::LANGUAGES.iter().flat_map(|l| l.exts.iter().map(|e| e.to_string()));
    let mut v: Vec<String> = listed.chain(builtin).chain(more.iter().filter_map(|e| super::normalize(e))).collect();
    v.sort();
    v.dedup();
    v
}

/// Extensions whose command passes `owned`.
pub fn owned_extensions(store: &dyn Store, more: &[String], owned: &dyn Fn(&str) -> bool) -> Vec<String> {
    candidates(store, more).into_iter().filter(|e| stored(store, e).is_some_and(|c| owned(&c))).collect()
}

/// Is a command from this `.exe` (any instance)?
pub fn from_exe(cmd: &str, exe: &Path) -> bool {
    launch::same_path(launch::program_of(cmd), &exe.to_string_lossy())
}

/// Remove those of `exts` whose command passes `owned`. Entries of others stay. `Capabilities` and
/// `RegisteredApplications` go when no extension is left.
pub fn unregister_plan(store: &dyn Store, exts: &[String], owned: &dyn Fn(&str) -> bool) -> Vec<RegOp> {
    let gone: Vec<String> = exts.iter().filter_map(|e| super::normalize(e)).filter(|e| stored(store, e).is_some_and(|c| owned(&c))).collect();
    if gone.is_empty() {
        return Vec::new();
    }
    let mut ops = Vec::new();
    for e in &gone {
        ops.push(RegOp::DeleteTree { key: prog_key(e) });
        ops.push(RegOp::DeleteValue { key: open_with_key(e), name: prog_id(e) });
        ops.push(RegOp::DeleteValue { key: ASSOCIATIONS.into(), name: format!(".{e}") });
    }
    let left = store.values(ASSOCIATIONS).into_iter().any(|(n, _)| super::normalize(&n).is_some_and(|x| !gone.contains(&x)));
    if !left {
        ops.push(RegOp::DeleteTree { key: CAPABILITIES.into() });
        ops.push(RegOp::DeleteValue { key: REGISTERED.into(), name: APP_NAME.into() });
    }
    ops
}

/// Current values of everything [`unregister_plan`] would delete (for the `.reg` backup).
pub fn backup_values(store: &dyn Store, exts: &[String]) -> Vec<(String, Option<String>, String)> {
    fn tree(store: &dyn Store, key: &str, out: &mut Vec<(String, Option<String>, String)>, depth: usize) {
        for (n, v) in store.values(key) {
            out.push((key.to_string(), Some(n).filter(|n| !n.is_empty()), v));
        }
        if depth < 4 {
            for s in store.subkeys(key) {
                tree(store, &format!(r"{key}\{s}"), out, depth + 1);
            }
        }
    }
    let mut out = Vec::new();
    for e in exts {
        tree(store, &prog_key(e), &mut out, 0);
        if let Some(v) = store.get(&open_with_key(e), Some(&prog_id(e))) {
            out.push((open_with_key(e), Some(prog_id(e)), v));
        }
    }
    tree(store, CAPABILITIES, &mut out, 0);
    if let Some(v) = store.get(REGISTERED, Some(APP_NAME)) {
        out.push((REGISTERED.into(), Some(APP_NAME.into()), v));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::registry::Mem;
    use std::path::PathBuf;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn exe() -> PathBuf {
        PathBuf::from(r"C:\Program Files\Paneldeck\paneldeck.exe")
    }

    fn register(m: &mut Mem, exts: &[&str], exe: &Path, args: &[String]) {
        m.apply(&register_plan(&s(exts), exe, args, Lang::En).unwrap()).unwrap();
    }

    #[test]
    fn plan_writes_quoted_command_and_never_user_choice() {
        let ops = register_plan(&s(&["md", "exe", "a\\b"]), &exe(), &s(&["--profile", "work"]), Lang::En).unwrap();
        let dbg = format!("{ops:?}");
        assert!(!dbg.contains("UserChoice") && !dbg.contains("Paneldeck.exe") && !dbg.contains("FileExts"), "{dbg}");
        let mut m = Mem::default();
        m.apply(&ops).unwrap();
        assert_eq!(m.get(r"Software\Classes\Paneldeck.md\shell\open\command", None).as_deref(), Some(r#""C:\Program Files\Paneldeck\paneldeck.exe" --profile work --edit "%1""#));
        assert_eq!(m.get(r"Software\Classes\Paneldeck.md", None).as_deref(), Some("Markdown (Paneldeck)"));
        assert_eq!(m.get(r"Software\Classes\Paneldeck.md\DefaultIcon", None).as_deref(), Some(r#""C:\Program Files\Paneldeck\paneldeck.exe",-101"#));
        assert_eq!(m.get(REGISTERED, Some("Paneldeck")).as_deref(), Some(CAPABILITIES));
        assert_eq!(m.get(ASSOCIATIONS, Some(".md")).as_deref(), Some("Paneldeck.md"));
        assert!(register_plan(&[], &exe(), &[], Lang::En).unwrap().is_empty());
        assert!(register_plan(&s(&["md"]), Path::new(r"C:\100%\paneldeck.exe"), &[], Lang::En).is_err());
    }

    #[test]
    fn states_and_taking_over() {
        let mut m = Mem::default();
        let there = |_: &str| true;
        let work = s(&["--profile", "work"]);
        assert_eq!(state(&m, "md", &exe(), &[], &there), State::Missing);
        register(&mut m, &["md", "txt"], &exe(), &[]);
        assert_eq!(state(&m, "md", &exe(), &[], &there), State::Mine);
        register(&mut m, &["md"], &exe(), &work);
        assert!(matches!(state(&m, "md", &exe(), &[], &there), State::Other(c) if c.contains("--profile work")));
        assert_eq!(state(&m, "txt", &exe(), &[], &there), State::Mine);
        // unticking in the first instance removes nothing that belongs to the second
        let mine = command(&exe(), &[]).unwrap();
        let ops = unregister_plan(&m, &s(&["md", "txt"]), &|c| launch::same_command(c, &mine));
        m.apply(&ops).unwrap();
        assert!(m.exists(r"Software\Classes\Paneldeck.md") && !m.exists(r"Software\Classes\Paneldeck.txt"));
        assert_eq!(m.get(&open_with_key("md"), Some("Paneldeck.md")).as_deref(), Some(""));
        assert_eq!(m.get(REGISTERED, Some("Paneldeck")).as_deref(), Some(CAPABILITIES), "md is still there");
    }

    #[test]
    fn removal_keeps_foreign_entries_and_the_extension_keys() {
        let mut m = Mem::default();
        m.apply(&[set(open_with_key("md"), Some("VSCode.md"), ""), set(r"Software\Classes\.md", None, "VSCode.md"), set(REGISTERED, Some("Other"), "x")]).unwrap();
        let foreign = |m: &Mem| m.dump("Software").into_iter().filter(|(_, _, v)| v == "x" || v.starts_with("VSCode") || v.is_empty()).count();
        let before = foreign(&m);
        register(&mut m, &["md", "log"], &exe(), &[]);
        let all = owned_extensions(&m, &[], &|c| from_exe(c, &exe()));
        assert_eq!(all, ["log", "md"]);
        assert!(!backup_values(&m, &all).is_empty());
        let ops = unregister_plan(&m, &all, &|c| from_exe(c, &exe()));
        m.apply(&ops).unwrap();
        assert_eq!(foreign(&m), before);
        assert_eq!(m.get(r"Software\Classes\.md", None).as_deref(), Some("VSCode.md"));
        assert!(!format!("{:?}", m.dump("Software")).contains("Paneldeck"));
        // another .exe: nothing to remove
        register(&mut m, &["md"], Path::new(r"D:\portable\paneldeck.exe"), &[]);
        assert!(owned_extensions(&m, &[], &|c| from_exe(c, &exe())).is_empty());
        assert!(unregister_plan(&m, &s(&["md"]), &|c| from_exe(c, &exe())).is_empty());
    }
}
