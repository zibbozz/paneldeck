//! Linux (#464): `applications/paneldeck-editor.desktop` in the user's data folder (`Exec=… --edit %f`,
//! `NoDisplay=true`) and, for extensions without a MIME type in the system's database, own types in
//! `mime/packages/paneldeck-editor.xml`. Only files with [`MARKER`] are overwritten or removed. All paths come from
//! [`Dirs`], so the tests use a temporary folder. There is one file for all instances; the one that writes last is in
//! the command and keeps the extensions of the others.

// Windows/macOS: used by the tests only.
#![cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]

use super::{classify, description, type_name, State};
use crate::ctxmenu::linux::{exec_line, exec_of};
use crate::state::Lang;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const MARKER: &str = "X-Paneldeck-Integration";
pub const DESKTOP_NAME: &str = "paneldeck-editor.desktop";
const EXTENSIONS_KEY: &str = "X-Paneldeck-Extensions=";
const OWN_TYPE: &str = "text/x-paneldeck-";

/// The user's data folder (`$XDG_DATA_HOME`) and the folders whose MIME database is read.
#[derive(Clone, Debug)]
pub struct Dirs {
    pub data: PathBuf,
    pub mime_sources: Vec<PathBuf>,
}

impl Dirs {
    pub fn desktop_file(&self) -> PathBuf {
        self.data.join("applications").join(DESKTOP_NAME)
    }

    pub fn mime_file(&self) -> PathBuf {
        self.data.join("mime").join("packages").join("paneldeck-editor.xml")
    }

    fn globs(&self) -> String {
        self.mime_sources.iter().filter_map(|d| std::fs::read_to_string(d.join("mime").join("globs2")).ok()).collect::<Vec<_>>().join("\n")
    }
}

/// `globs2` of shared-mime-info (`weight:type:*.ext[:flags]`): best type per extension; our own types do not count.
pub fn parse_globs2(text: &str) -> BTreeMap<String, String> {
    let mut best: BTreeMap<String, (u32, String)> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let mut p = line.split(':');
        let (Some(w), Some(mime), Some(glob)) = (p.next().and_then(|w| w.parse::<u32>().ok()), p.next(), p.next()) else { continue };
        let Some(ext) = glob.strip_prefix("*.").and_then(super::normalize) else { continue };
        let valid = mime.split_once('/').is_some() && mime.chars().all(|c| c.is_ascii_alphanumeric() || "/+-._".contains(c));
        if !valid || mime.starts_with(OWN_TYPE) {
            continue;
        }
        if best.get(&ext).is_none_or(|(bw, _)| w > *bw) {
            best.insert(ext, (w, mime.to_string()));
        }
    }
    best.into_iter().map(|(e, (_, m))| (e, m)).collect()
}

fn own_type(ext: &str) -> String {
    format!("{OWN_TYPE}{}", ext.replace('+', "plus"))
}

/// What our desktop file says now.
#[derive(Debug, Default, PartialEq)]
pub struct Current {
    /// `Exec` without ` %f`.
    pub exec: String,
    pub extensions: BTreeSet<String>,
}

pub fn current(d: &Dirs) -> Option<Current> {
    let text = std::fs::read_to_string(d.desktop_file()).ok().filter(|t| t.contains(MARKER))?;
    let exec = exec_of(&text)?;
    let extensions = text.lines().find_map(|l| l.strip_prefix(EXTENSIONS_KEY)).unwrap_or_default().split(';').filter_map(super::normalize).collect();
    Some(Current { exec: exec.strip_suffix(" %f").unwrap_or(exec).to_string(), extensions })
}

/// This instance's command (without `%f`).
pub fn command(exe: &Path, args: &[String]) -> Result<String, String> {
    exec_line(exe, args, &["--edit"])
}

/// File to write (`Some`) or remove (`None`).
pub type Op = (PathBuf, Option<String>);

fn files(d: &Dirs, exts: &BTreeSet<String>, exec: &str, lang: Lang) -> Vec<Op> {
    if exts.is_empty() {
        return vec![(d.desktop_file(), None), (d.mime_file(), None)];
    }
    let system = parse_globs2(&d.globs());
    let mut mimes = BTreeSet::new();
    let mut own = String::new();
    for e in exts {
        match system.get(e) {
            Some(m) => {
                mimes.insert(m.clone());
            }
            None => {
                let t = own_type(e);
                let name = type_name(e, lang).replace('&', "&amp;").replace('<', "&lt;");
                own.push_str(&format!("  <mime-type type=\"{t}\">\n    <comment>{name}</comment>\n    <sub-class-of type=\"text/plain\"/>\n    <glob pattern=\"*.{e}\"/>\n  </mime-type>\n"));
                mimes.insert(t);
            }
        }
    }
    let join = |v: &BTreeSet<String>| v.iter().map(|x| format!("{x};")).collect::<String>();
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName=Paneldeck\nComment={}\nExec={exec} %f\nIcon=paneldeck\nTerminal=false\nNoDisplay=true\nMimeType={}\n{MARKER}=filetypes\n{EXTENSIONS_KEY}{}\n",
        description(lang),
        join(&mimes),
        join(exts)
    );
    let xml = (!own.is_empty()).then(|| format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- {MARKER} -->\n<mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n{own}</mime-info>\n"));
    vec![(d.desktop_file(), Some(desktop)), (d.mime_file(), xml)]
}

/// Add `exts` for this instance (keeps those already in the file and takes them over).
pub fn register_plan(d: &Dirs, exts: &[String], exe: &Path, args: &[String], lang: Lang) -> Result<Vec<Op>, String> {
    let exec = command(exe, args)?;
    let mut set = current(d).map(|c| c.extensions).unwrap_or_default();
    set.extend(exts.iter().filter_map(|e| super::check(e).ok()));
    if set.is_empty() {
        return Ok(Vec::new());
    }
    Ok(files(d, &set, &exec, lang))
}

/// Remove `exts` – only if the command in our file passes `owned`.
pub fn unregister_plan(d: &Dirs, exts: &[String], owned: &dyn Fn(&str) -> bool, lang: Lang) -> Vec<Op> {
    let Some(c) = current(d).filter(|c| owned(&c.exec)) else { return Vec::new() };
    let gone: BTreeSet<String> = exts.iter().filter_map(|e| super::normalize(e)).collect();
    let left: BTreeSet<String> = c.extensions.difference(&gone).cloned().collect();
    if left.len() == c.extensions.len() {
        return Vec::new();
    }
    files(d, &left, &c.exec, lang)
}

pub fn state(d: &Dirs, ext: &str, exe: &Path, args: &[String], exists: &dyn Fn(&str) -> bool) -> State {
    let (Some(c), Ok(want)) = (current(d), command(exe, args)) else { return State::Missing };
    if !c.extensions.contains(ext) {
        return State::Missing;
    }
    classify(Some(&c.exec), &want, true, exists)
}

/// Write/remove. A file without [`MARKER`] is never overwritten or removed.
pub fn apply(ops: &[Op]) -> Result<(), String> {
    for (path, content) in ops {
        let there = std::fs::symlink_metadata(path).is_ok();
        let ours = std::fs::read_to_string(path).is_ok_and(|t| t.contains(MARKER));
        let err = |e: std::io::Error| format!("{}: {e}", path.display());
        match content {
            Some(c) => {
                if there && !ours {
                    return Err(format!("{}: {}", path.display(), crate::state::t("Datei gibt es schon (nicht von Paneldeck) – nicht überschrieben", "file exists (not from Paneldeck) – not overwritten")));
                }
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).map_err(err)?;
                }
                crate::state::write_atomic(path, c.as_bytes()).map_err(err)?;
            }
            None => {
                if ours {
                    std::fs::remove_file(path).map_err(err)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn fake(name: &str) -> Dirs {
        let t = std::env::temp_dir().join(format!("pd-filetypes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("sys").join("mime")).unwrap();
        std::fs::write(t.join("sys/mime/globs2"), "# x\n50:text/markdown:*.md\n60:text/plain:*.txt\n80:text/x-paneldeck-au3:*.au3\n10:application/x-low:*.md\n50:bad type:*.zz\n").unwrap();
        Dirs { data: t.join("data"), mime_sources: vec![t.join("sys")] }
    }

    #[test]
    fn globs() {
        let g = parse_globs2("50:text/markdown:*.md\n60:text/x-other:*.md:cs\n50:text/x-paneldeck-iss:*.iss\n50:text/x-c:*.a b\n");
        assert_eq!(g.get("md").map(String::as_str), Some("text/x-other"));
        assert_eq!(g.len(), 1);
    }

    #[test]
    fn register_state_and_remove_in_a_fake_root() {
        let d = fake("reg");
        let exe = PathBuf::from("/opt/Panel deck/paneldeck");
        let there = |_: &str| true;
        assert_eq!(state(&d, "md", &exe, &[], &there), State::Missing);
        apply(&register_plan(&d, &s(&["md", "au3", "exe"]), &exe, &[], Lang::En).unwrap()).unwrap();
        let text = std::fs::read_to_string(d.desktop_file()).unwrap();
        assert!(text.contains("Exec=\"/opt/Panel deck/paneldeck\" --edit %f\n"), "{text}");
        assert!(text.contains("NoDisplay=true\n") && text.contains("MimeType=text/markdown;text/x-paneldeck-au3;\n"), "{text}");
        assert!(std::fs::read_to_string(d.mime_file()).unwrap().contains("<glob pattern=\"*.au3\"/>"));
        assert_eq!(state(&d, "md", &exe, &[], &there), State::Mine);
        // another instance takes over and keeps the others
        let work = s(&["--profile", "work"]);
        apply(&register_plan(&d, &s(&["txt"]), &exe, &work, Lang::En).unwrap()).unwrap();
        assert_eq!(current(&d).unwrap().extensions.len(), 3);
        assert!(matches!(state(&d, "md", &exe, &[], &there), State::Other(_)));
        let mine = command(&exe, &[]).unwrap();
        assert!(unregister_plan(&d, &s(&["md"]), &|c| c == mine, Lang::En).is_empty(), "not ours");
        let theirs = command(&exe, &work).unwrap();
        apply(&unregister_plan(&d, &s(&["md", "au3"]), &|c| c == theirs, Lang::En)).unwrap();
        assert!(d.desktop_file().exists() && !d.mime_file().exists());
        apply(&unregister_plan(&d, &s(&["txt"]), &|c| c == theirs, Lang::En)).unwrap();
        assert!(!d.desktop_file().exists());
        let _ = std::fs::remove_dir_all(d.data.parent().unwrap());
    }

    #[test]
    fn foreign_files_stay() {
        let d = fake("foreign");
        std::fs::create_dir_all(d.data.join("applications")).unwrap();
        std::fs::write(d.desktop_file(), "[Desktop Entry]\nName=mine\n").unwrap();
        let exe = PathBuf::from("/usr/bin/paneldeck");
        assert!(apply(&register_plan(&d, &s(&["md"]), &exe, &[], Lang::En).unwrap()).is_err());
        apply(&[(d.desktop_file(), None)]).unwrap();
        assert_eq!(std::fs::read_to_string(d.desktop_file()).unwrap(), "[Desktop Entry]\nName=mine\n");
        let _ = std::fs::remove_dir_all(d.data.parent().unwrap());
    }
}
