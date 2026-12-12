//! Kontextmenü in Linux-Dateimanagern (#525), als Dateien im Benutzerordner (ohne root). Gleiche Einträge und Schalter
//! wie unter Windows; Unterschiede (siehe `docs/*/linux.md`):
//!
//! * **Dolphin:** je Eintrag ein Servicemenü `paneldeck-<id>.desktop` (KF6 `kio/servicemenus/`, KF5
//!   `kservices5/ServiceMenus/`) mit `X-KDE-Submenu=Paneldeck` – Dolphin fasst sie zu einer Gruppe zusammen; Dateiart
//!   und Anzahl über `MimeType` und `X-KDE-Min/MaxNumberOfUrls`. Die Untergruppe „PDF“ wird zum Namenszusatz „PDF: …“.
//! * **Nemo:** je Eintrag eine Aktion `paneldeck-<id>.nemo_action` (Ordner zusätzlich `…-here` für den leeren Bereich),
//!   flach mit Präfix „Paneldeck: …“ (Untermenüs nur über Nemos Layout-Editor); Filter über `Selection`/`Mimetypes`.
//! * **Nautilus:** Skripte im Unterordner `scripts/Paneldeck/` (rechte Maustaste → Skripte → Paneldeck → …, immer
//!   sichtbar, der Hub prüft Art und Anzahl). Ist `nautilus-python` installiert, stattdessen eine Erweiterung
//!   `nautilus-python/extensions/paneldeck.py` (oben im Menü, gefiltert) und keine Skripte.
//! * **Thunar:** eigene Aktionen in der gemeinsamen Datei `~/.config/Thunar/uca.xml`, mit `unique-id` `paneldeck-…`
//!   markiert und mit der übrigen Datei zusammengeführt: fremde Aktionen bleiben unverändert, vor der ersten Änderung
//!   wird die Datei gesichert (`uca.xml.paneldeck-backup`), eine unbekannte Struktur wird nie angefasst.
//!
//! Alles ist ein reiner Plan ([`FileOp`]); ausgeführt wird er von `platform::desktop::apply` (nur Linux). Dateien ohne
//! [`MARKER`] werden nie überschrieben oder gelöscht (außer `uca.xml`, die zusammengeführt wird).

use super::{Count, Entry, Kinds, ProfileItem, Settings, Sub, Target, ENTRIES, GROUP_TITLE};
use crate::state::Lang;
use std::path::{Path, PathBuf};

/// Marker in jeder Datei, die Paneldeck schreibt; nur Dateien damit werden wieder entfernt.
pub const MARKER: &str = "X-Paneldeck-Integration";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOp {
    pub path: PathBuf,
    /// `None` = entfernen (wenn mit Marker).
    pub content: Option<String>,
    /// Ausführbar machen (Skripte, KF6-Servicemenüs).
    pub exec: bool,
    /// Zusammengeführte Datei (Thunar `uca.xml`): ohne Marker-Prüfung schreiben – der Inhalt enthält die fremden Teile.
    pub merged: bool,
}

impl FileOp {
    pub fn write(path: PathBuf, content: String, exec: bool) -> FileOp {
        FileOp { path, content: Some(content), exec, merged: false }
    }

    pub fn remove(path: PathBuf) -> FileOp {
        FileOp { path, content: None, exec: false, merged: false }
    }
}

/// Ein Argument für den `Exec`-Schlüssel eines Desktop-Eintrags: in doppelten Anführungszeichen, wenn reservierte Zeichen
/// vorkommen (`"`, `` ` ``, `$`, `\` darin maskiert), `%` verdoppelt. Steuerzeichen werden abgelehnt.
pub fn exec_arg(a: &str) -> Result<String, String> {
    if a.chars().any(|c| c.is_control()) {
        return Err(crate::state::t("Ungültiges Zeichen im Pfad", "Invalid character in the path").to_string());
    }
    let a = a.replace('%', "%%");
    let reserved = |c: char| " \t\n\"'\\><~|&;$*?#()`".contains(c);
    if !a.is_empty() && !a.chars().any(reserved) {
        return Ok(a);
    }
    let mut out = String::from("\"");
    for c in a.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    // Der Wert eines Desktop-Schlüssels ist selbst maskiert: ein Backslash wird als `\\` geschrieben.
    Ok(out.replace('\\', "\\\\"))
}

/// `Exec`-Zeile: Programm, Instanz-Argumente, dann `extra` (schon in fertiger Form, z. B. `%f`).
pub fn exec_line(exe: &Path, args: &[String], extra: &[&str]) -> Result<String, String> {
    let mut parts = vec![exec_arg(&exe.to_string_lossy())?];
    for a in args {
        parts.push(exec_arg(a)?);
    }
    parts.extend(extra.iter().map(|s| s.to_string()));
    Ok(parts.join(" "))
}

/// Ein Wort für `sh` in einfache Anführungszeichen setzen.
pub fn sh_quote(a: &str) -> String {
    format!("'{}'", a.replace('\'', "'\\''"))
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Beschriftung im Dateimanager (PDF-Einträge mit Präfix, wo es keine zweite Ebene gibt).
fn flat_label(e: &Entry, lang: Lang) -> String {
    match e.sub {
        Sub::Pdf => format!("PDF: {}", e.label(lang)),
        Sub::Main => e.label(lang).to_string(),
    }
}

/// Alle Beschriftungen bis 3.10 (Nautilus-Skripte beider Sprachen, direkt im Skripte-Ordner).
pub const LEGACY_SCRIPTS: [&str; 4] = ["In Paneldeck öffnen", "Open in Paneldeck", "Mit Claude in Paneldeck starten", "Start with Claude in Paneldeck"];
/// Nemo-Aktionen bis 3.10.
pub const LEGACY_NEMO: [&str; 4] = ["paneldeck-open.nemo_action", "paneldeck-open-here.nemo_action", "paneldeck-claude.nemo_action", "paneldeck-claude-here.nemo_action"];

/// Dolphin-Servicemenü bis 3.10 (KF6, KF5) bzw. eines Eintrags.
pub fn dolphin_files(data: &Path, name: &str) -> [PathBuf; 2] {
    [data.join("kio").join("servicemenus").join(name), data.join("kservices5").join("ServiceMenus").join(name)]
}

/// Argumente eines Eintrags (bzw. eines Profils) als `Exec`-Zeile mit dem Platzhalter des Dateimanagers.
fn entry_exec(exe: &Path, args: &[String], e_args: &[String], multi: bool, many: &str, one: &str) -> Result<String, String> {
    let mut extra: Vec<&str> = e_args.iter().map(String::as_str).collect();
    extra.push(if multi { many } else { one });
    exec_line(exe, args, &extra)
}

fn dolphin_menu(e: &Entry, profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> Result<String, String> {
    let mime = match e.target {
        Target::Folder => "inode/directory;".to_string(),
        Target::Files => e.kinds.mime().iter().map(|m| format!("{m};")).collect(),
    };
    let (min, max) = e.count.range();
    let mut head = format!("[Desktop Entry]\nType=Service\nMimeType={mime}\nX-KDE-Submenu={GROUP_TITLE}\nX-KDE-Priority=TopLevel\n{MARKER}=dolphin\n");
    if min > 1 {
        head.push_str(&format!("X-KDE-MinNumberOfUrls={min}\n"));
    }
    if let Some(m) = max {
        head.push_str(&format!("X-KDE-MaxNumberOfUrls={m}\n"));
    }
    let icon = if e.target == Target::Folder { "utilities-terminal" } else { "paneldeck" };
    let mut actions = vec![(format!("paneldeck_{}", e.id), flat_label(e, lang), entry_exec(exe, args, &e.args(), e.multi(), "%F", "%f")?)];
    for (id, name) in profiles.iter().take(super::windows::MAX_PROFILES) {
        actions.push((format!("paneldeck_terminal_p{id}"), format!("{} ({name})", e.label(lang)), entry_exec(exe, args, &Entry::profile_args(*id), true, "%F", "%f")?));
    }
    head.push_str(&format!("Actions={};\n", actions.iter().map(|a| a.0.as_str()).collect::<Vec<_>>().join(";")));
    for (id, name, exec) in actions {
        head.push_str(&format!("\n[Desktop Action {id}]\nName={name}\nIcon={icon}\nExec={exec}\n"));
    }
    Ok(head)
}

fn nemo_action(e: &Entry, label: &str, e_args: &[String], background: bool, exe: &Path, args: &[String]) -> Result<String, String> {
    // Nemo ersetzt eigene %-Platzhalter und kennt kein `%%`: ein wörtliches `%` lieber ablehnen als raten.
    if exe.to_string_lossy().contains('%') || args.iter().any(|a| a.contains('%')) {
        return Err(crate::state::t("„%“ im Programmpfad oder in den Argumenten wird von Nemo nicht unterstützt", "“%” in the program path or the arguments is not supported by Nemo").to_string());
    }
    // Nemo startet einen Prozess mit allen Pfaden; Einträge mit genau einem Pfad sind nur bei einer Auswahl sichtbar.
    let ph = if background { "%P" } else { "%F" };
    let exec = entry_exec(exe, args, e_args, true, ph, ph)?;
    let selection = if background {
        "None".to_string()
    } else if !e.multi() {
        // `--open`/`--edit` nehmen genau einen Pfad
        "s".to_string()
    } else {
        match e.count {
            Count::One => "s".into(),
            Count::Two => "2".into(),
            Count::AtLeastTwo => "m".into(),
            Count::Any => "notnone".into(),
        }
    };
    let filter = match (e.target, e.kinds) {
        (Target::Folder, _) => "Extensions=dir;\n".to_string(),
        (Target::Files, Kinds::Any) => "Extensions=nodirs;\n".to_string(),
        (Target::Files, k) => format!("Mimetypes={}\n", k.mime().iter().map(|m| format!("{m};")).collect::<String>()),
    };
    let icon = if e.target == Target::Folder { "utilities-terminal" } else { "paneldeck" };
    Ok(format!("[Nemo Action]\nName={GROUP_TITLE}: {label}\nComment={label}\nExec={exec}\nIcon-Name={icon}\nSelection={selection}\n{filter}{MARKER}=nemo\n"))
}

fn nautilus_script(e: &Entry, e_args: &[String], exe: &Path, args: &[String]) -> String {
    let mut cmd = vec![sh_quote(&exe.to_string_lossy())];
    cmd.extend(args.iter().map(|a| sh_quote(a)));
    cmd.extend(e_args.iter().map(|a| sh_quote(a)));
    let cmd = cmd.join(" ");
    // Nautilus übergibt bei lokalen Ordnern Namen relativ zum aktuellen Ordner: immer absolut machen (Security-Review
    // 3.11.0, M2 – ein Name wie `--data-dir=x` darf nie wie eine Option aussehen). Die Namen bleiben einzelne Argumente
    // (keine Zeilenliste wie `NAUTILUS_SCRIPT_SELECTED_FILE_PATHS`), Zeilenumbrüche in Namen gehen also nicht verloren.
    const ABS: &str = "case \"$f\" in /*) ;; *) f=\"$PWD/$f\" ;; esac";
    let body = match e.target {
        // Nautilus startet Skripte im aktuellen Ordner; ein markierter Ordner gewinnt.
        Target::Folder => format!("d=\"$PWD\"\nfor f in \"$@\"; do\n  {ABS}\n  if [ -d \"$f\" ]; then d=\"$f\"; break; fi\ndone\nexec {cmd} \"$d\"\n"),
        // Liste in "$@" durch die absoluten Pfade ersetzen (die Schleife liest die ursprüngliche Liste).
        Target::Files if e.multi() => format!("[ $# -gt 0 ] || exit 0\nn=$#\nfor f in \"$@\"; do\n  {ABS}\n  set -- \"$@\" \"$f\"\ndone\nshift \"$n\"\nexec {cmd} \"$@\"\n"),
        Target::Files => format!("for f in \"$@\"; do\n  {ABS}\n  {cmd} \"$f\"\ndone\n"),
    };
    format!("#!/bin/sh\n# {MARKER}: Paneldeck file-manager integration (Settings → Context menu).\n{body}")
}

/// Gibt es `nautilus-python` (dann Erweiterung statt Skripte)? Bekannte Orte der Bibliothek (Nautilus 43+ und älter).
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub fn nautilus_python_installed() -> bool {
    ["/usr/lib/nautilus/extensions-4/libnautilus-python.so", "/usr/lib64/nautilus/extensions-4/libnautilus-python.so", "/usr/lib/x86_64-linux-gnu/nautilus/extensions-4/libnautilus-python.so", "/usr/lib/aarch64-linux-gnu/nautilus/extensions-4/libnautilus-python.so", "/usr/lib/nautilus/extensions-3.0/libnautilus-python.so", "/usr/lib64/nautilus/extensions-3.0/libnautilus-python.so", "/usr/lib/x86_64-linux-gnu/nautilus/extensions-3.0/libnautilus-python.so"]
        .iter()
        .any(|p| Path::new(p).exists())
}

fn py_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// nautilus-python-Erweiterung: „Paneldeck ▸“ oben im Menü, gefiltert nach Art und Anzahl (wie unter Windows 11).
fn nautilus_python(entries: &[&Entry], profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> String {
    let base: Vec<String> = std::iter::once(exe.to_string_lossy().to_string()).chain(args.iter().cloned()).collect();
    let mut items = Vec::new();
    for e in entries {
        let kinds: Vec<String> = e.kinds.exts().iter().map(|x| py_str(x)).collect();
        let (min, max) = e.count.range();
        let max = max.map(|m| m.to_string()).unwrap_or_else(|| "None".into());
        let folder = if e.target == Target::Folder { "True" } else { "False" };
        let sub = if e.sub == Sub::Pdf { py_str(super::PDF_TITLE) } else { "None".into() };
        let a: Vec<String> = e.args().iter().map(|x| py_str(x)).collect();
        items.push(format!("    ({}, {}, [{}], {folder}, [{}], {min}, {max}, {sub}, {}),", py_str(e.id), py_str(e.label(lang)), a.join(", "), kinds.join(", "), if e.multi() { "True" } else { "False" }));
        if e.id == "terminal" {
            for (id, name) in profiles.iter().take(super::windows::MAX_PROFILES) {
                let a: Vec<String> = Entry::profile_args(*id).iter().map(|x| py_str(x)).collect();
                items.push(format!("    ({}, {}, [{}], True, [], 1, 1, None, True),", py_str(&format!("terminal_p{id}")), py_str(&format!("{} ({name})", e.label(lang))), a.join(", ")));
            }
        }
    }
    let base: Vec<String> = base.iter().map(|x| py_str(x)).collect();
    format!(
        r#"# {MARKER}: Paneldeck file-manager integration (Settings → Context menu). Written by Paneldeck; changes are overwritten.
import os
import subprocess
from urllib.parse import unquote, urlparse

from gi.repository import GObject, Nautilus

BASE = [{base}]
# (id, label, args, folder, extensions, min, max, submenu, many paths per call)
ITEMS = [
{items}
]


def _path(f):
    u = f.get_uri()
    return unquote(urlparse(u).path) if u.startswith("file://") else None


def _run(args, paths, multi):
    if multi:
        subprocess.Popen(BASE + args + paths)
    else:
        for p in paths:
            subprocess.Popen(BASE + args + [p])


class PaneldeckMenu(GObject.GObject, Nautilus.MenuProvider):
    def _menu(self, paths, folder):
        if not paths:
            return []
        top = Nautilus.MenuItem(name="Paneldeck::top", label={title})
        sub = Nautilus.Menu()
        top.set_submenu(sub)
        groups = {{}}
        n = 0
        for (iid, label, args, for_folder, exts, lo, hi, group, multi) in ITEMS:
            if for_folder != folder or len(paths) < lo or (hi is not None and len(paths) > hi):
                continue
            if exts and not all(os.path.splitext(p)[1].lower().lstrip(".") in exts for p in paths):
                continue
            item = Nautilus.MenuItem(name="Paneldeck::" + iid, label=label)
            item.connect("activate", lambda _m, a=args, m=multi: _run(a, paths, m))
            if group:
                if group not in groups:
                    g = Nautilus.MenuItem(name="Paneldeck::" + group, label=group)
                    groups[group] = Nautilus.Menu()
                    g.set_submenu(groups[group])
                    sub.append_item(g)
                groups[group].append_item(item)
            else:
                sub.append_item(item)
            n += 1
        return [top] if n else []

    def get_file_items(self, *args):
        files = args[-1]
        paths = [p for p in (_path(f) for f in files) if p]
        if len(paths) != len(files):
            return []
        dirs = [os.path.isdir(p) for p in paths]
        if all(dirs):
            return self._menu(paths, True)
        if not any(dirs):
            return self._menu(paths, False)
        return []

    def get_background_items(self, *args):
        p = _path(args[-1])
        return self._menu([p], True) if p else []
"#,
        base = base.join(", "),
        items = items.join("\n"),
        title = py_str(GROUP_TITLE),
    )
}

/// Zustand von Thunars `uca.xml` für den Plan.
#[derive(Clone, Debug, Default)]
pub struct Thunar {
    /// Inhalt der Datei (`None` = gibt es nicht).
    pub existing: Option<String>,
    /// Gibt es die Sicherung schon?
    pub backup_exists: bool,
}

/// `unique-id`-Präfix unserer Thunar-Aktionen.
pub const THUNAR_ID: &str = "paneldeck-";

fn thunar_action(e: &Entry, label: &str, id: &str, e_args: &[String], exe: &Path, args: &[String]) -> String {
    // Thunar zerlegt den Befehl wie eine Shell (g_shell_parse_argv) und setzt %f/%F selbst ein.
    let mut cmd: Vec<String> = std::iter::once(exe.to_string_lossy().to_string()).chain(args.iter().cloned()).chain(e_args.iter().cloned()).map(|a| sh_quote(&a)).collect();
    cmd.push(if e.multi() { "%F".into() } else { "%f".into() });
    let (patterns, kinds) = match (e.target, e.kinds) {
        (Target::Folder, _) => ("*".to_string(), "<directories/>".to_string()),
        (Target::Files, Kinds::Any) => ("*".to_string(), "<audio-files/><image-files/><other-files/><text-files/><video-files/>".to_string()),
        (Target::Files, Kinds::Pdf) => ("*.pdf;*.PDF".to_string(), "<other-files/>".to_string()),
        (Target::Files, Kinds::Images) => ("*".to_string(), "<image-files/>".to_string()),
        (Target::Files, Kinds::PdfImages) => ("*.jpg;*.JPG;*.jpeg;*.JPEG;*.png;*.PNG;*.bmp;*.BMP;*.webp;*.WEBP".to_string(), "<image-files/>".to_string()),
        (Target::Files, Kinds::PdfOrImages) => ("*.pdf;*.PDF;*.png;*.jpg;*.jpeg;*.gif;*.bmp;*.webp;*.tif;*.tiff;*.ico;*.svg".to_string(), "<image-files/><other-files/>".to_string()),
    };
    let icon = if e.target == Target::Folder { "utilities-terminal" } else { "paneldeck" };
    format!(
        "<action>\n\t<icon>{icon}</icon>\n\t<name>{}</name>\n\t<submenu>{GROUP_TITLE}</submenu>\n\t<unique-id>{THUNAR_ID}{id}</unique-id>\n\t<command>{}</command>\n\t<description>{MARKER}</description>\n\t<patterns>{}</patterns>\n\t{kinds}\n</action>\n",
        xml(label),
        xml(&cmd.join(" ")),
        xml(&patterns)
    )
}

/// Eigene Aktionen in `uca.xml` einsetzen: alle Aktionen mit unserer `unique-id` entfernen, die neuen vor `</actions>`.
/// Fremde Aktionen bleiben Zeichen für Zeichen erhalten. Eine Datei ohne erkennbare Struktur wird nicht angefasst.
pub fn thunar_merge(existing: Option<&str>, ours: &[String]) -> Result<String, String> {
    let Some(x) = existing.filter(|x| !x.trim().is_empty()) else {
        return Ok(format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n{}</actions>\n", ours.concat()));
    };
    let bad = || format!("uca.xml: {}", crate::state::t("unbekannter Aufbau – nicht geändert", "unknown structure – not changed"));
    let end = x.rfind("</actions>").ok_or_else(bad)?;
    if !x.contains("<actions") || x[end..].trim() != "</actions>" {
        return Err(bad());
    }
    let mut out = String::new();
    let mut rest = &x[..end];
    while let Some(start) = rest.find("<action>") {
        let Some(stop) = rest[start..].find("</action>").map(|i| start + i + "</action>".len()) else { return Err(bad()) };
        let block = &rest[start..stop];
        out.push_str(&rest[..start]);
        if block.contains(&format!("<unique-id>{THUNAR_ID}")) {
            // Zeilenumbruch hinter unserer Aktion gleich mit entfernen
            rest = rest[stop..].strip_prefix('\n').unwrap_or(&rest[stop..]);
        } else {
            out.push_str(block);
            rest = &rest[stop..];
        }
    }
    out.push_str(rest);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&ours.concat());
    out.push_str("</actions>\n");
    Ok(out)
}

/// Orte der Dateien.
#[derive(Clone, Debug)]
pub struct Dirs {
    /// `$XDG_DATA_HOME` (meist `~/.local/share`).
    pub data: PathBuf,
    /// `$XDG_CONFIG_HOME` (meist `~/.config`).
    pub config: PathBuf,
}

/// Plan für alle Dateimanager: Eingeschaltetes schreiben, alles andere (auch die alten Dateien bis 3.10) entfernen.
pub fn plan(s: &Settings, profiles: &[ProfileItem], dirs: &Dirs, exe: &Path, args: &[String], lang: Lang, nautilus_py: bool, thunar: &Thunar) -> Result<Vec<FileOp>, String> {
    let enabled = s.enabled();
    let mut ops = Vec::new();
    let data = &dirs.data;
    // bis 3.10
    let scripts = data.join("nautilus").join("scripts");
    for label in LEGACY_SCRIPTS {
        ops.push(FileOp::remove(scripts.join(label)));
    }
    for f in dolphin_files(data, "paneldeck.desktop") {
        ops.push(FileOp::remove(f));
    }
    let actions = data.join("nemo").join("actions");
    for f in LEGACY_NEMO {
        ops.push(FileOp::remove(actions.join(f)));
    }
    let profiles: &[ProfileItem] = if s.profile_submenu { profiles } else { &[] };
    let nscripts = scripts.join(GROUP_TITLE);
    for e in ENTRIES {
        let on = enabled.iter().any(|x| x.id == e.id);
        let p: &[ProfileItem] = if e.id == "terminal" { profiles } else { &[] };
        // Dolphin
        let menu = if on { Some(dolphin_menu(e, p, exe, args, lang)?) } else { None };
        for f in dolphin_files(data, &format!("paneldeck-{}.desktop", e.id)) {
            ops.push(FileOp { path: f, content: menu.clone(), exec: true, merged: false });
        }
        // Nemo (Ordner auch für den leeren Bereich)
        let label = flat_label(e, lang);
        let mut variants: Vec<(String, String, Vec<String>, bool)> = vec![(e.id.to_string(), label.clone(), e.args(), false)];
        if e.target == Target::Folder {
            variants.push((format!("{}-here", e.id), label.clone(), e.args(), true));
        }
        for (id, name) in profiles.iter().filter(|_| e.id == "terminal") {
            variants.push((format!("terminal-p{id}"), format!("{label} ({name})"), Entry::profile_args(*id), false));
            variants.push((format!("terminal-p{id}-here"), format!("{label} ({name})"), Entry::profile_args(*id), true));
        }
        for (file, name, a, bg) in variants {
            let content = if on { Some(nemo_action(e, &name, &a, bg, exe, args)?) } else { None };
            ops.push(FileOp { path: actions.join(format!("paneldeck-{file}.nemo_action")), content, exec: false, merged: false });
        }
        // Nautilus: Skripte (ohne nautilus-python)
        let script = (on && !nautilus_py).then(|| nautilus_script(e, &e.args(), exe, args));
        ops.push(FileOp { path: nscripts.join(&label), content: script, exec: true, merged: false });
        // die Beschriftung der anderen Sprache entfernen
        let other = flat_label(e, if lang == Lang::De { Lang::En } else { Lang::De });
        if other != label {
            ops.push(FileOp::remove(nscripts.join(other)));
        }
    }
    // Profil-Skripte für Nautilus (nur mit Untermenü)
    if enabled.iter().any(|e| e.id == "terminal") && !nautilus_py {
        let t = super::entry("terminal").unwrap_or(&ENTRIES[0]);
        for (id, name) in profiles.iter().take(super::windows::MAX_PROFILES) {
            ops.push(FileOp::write(nscripts.join(format!("{} ({name})", t.label(lang))), nautilus_script(t, &Entry::profile_args(*id), exe, args), true));
        }
    }
    // nautilus-python
    let ext = data.join("nautilus-python").join("extensions").join("paneldeck.py");
    let py = (nautilus_py && !enabled.is_empty()).then(|| nautilus_python(&enabled, profiles, exe, args, lang));
    ops.push(FileOp { path: ext, content: py, exec: false, merged: false });
    // Thunar
    let uca = dirs.config.join("Thunar").join("uca.xml");
    let mut ours = Vec::new();
    for e in &enabled {
        ours.push(thunar_action(e, &flat_label(e, lang), e.id, &e.args(), exe, args));
        if e.id == "terminal" {
            for (id, name) in profiles.iter().take(super::windows::MAX_PROFILES) {
                ours.push(thunar_action(e, &format!("{} ({name})", e.label(lang)), &format!("terminal-p{id}"), &Entry::profile_args(*id), exe, args));
            }
        }
    }
    let had_ours = thunar.existing.as_deref().is_some_and(|x| x.contains(&format!("<unique-id>{THUNAR_ID}")));
    if !ours.is_empty() || had_ours {
        let merged = thunar_merge(thunar.existing.as_deref(), &ours)?;
        if thunar.existing.as_deref() != Some(merged.as_str()) {
            if let Some(x) = thunar.existing.as_ref().filter(|_| !thunar.backup_exists && !had_ours) {
                ops.push(FileOp { path: dirs.config.join("Thunar").join("uca.xml.paneldeck-backup"), content: Some(x.clone()), exec: false, merged: true });
            }
            ops.push(FileOp { path: uca, content: Some(merged), exec: false, merged: true });
        }
    }
    Ok(ops)
}

/// Gespeicherter Befehl, an dem man erkennt, welche Instanz das Menü geschrieben hat: `Exec` des Dolphin-Menüs eines
/// Eintrags bzw. (bis 3.10) des alten Menüs.
pub fn stored_exec(read: &dyn Fn(&Path) -> Option<String>, data: &Path) -> Option<String> {
    let mut files: Vec<PathBuf> = Vec::new();
    for e in ENTRIES {
        files.extend(dolphin_files(data, &format!("paneldeck-{}.desktop", e.id)));
    }
    files.extend(dolphin_files(data, "paneldeck.desktop"));
    files.push(data.join("nemo").join("actions").join(LEGACY_NEMO[0]));
    files.iter().find_map(|f| exec_of(&read(f)?).map(str::to_string))
}

/// `Exec=`-Wert (erster) eines Desktop-Eintrags.
pub fn exec_of(content: &str) -> Option<&str> {
    content.lines().find_map(|l| l.strip_prefix("Exec="))
}

/// Gehört der gespeicherte `Exec`-Wert dieser Instanz? (Er beginnt mit Programm und Instanz-Argumenten, danach kommen
/// nur noch die Optionen des Eintrags.)
pub fn exec_is_mine(stored: &str, exe: &Path, args: &[String]) -> bool {
    let Ok(me) = exec_line(exe, args, &[]) else { return false };
    stored.strip_prefix(&me).is_some_and(|r| r.starts_with(" --"))
}

/// Übernahme beim ersten Start mit 3.11.0: welche Einträge dieser Instanz gibt es schon?
pub fn adopt(read: &dyn Fn(&Path) -> Option<String>, data: &Path, exe: &Path, args: &[String]) -> super::windows::Adopted {
    let mut a = super::windows::Adopted::default();
    let mine = |f: &Path| read(f).and_then(|c| exec_of(&c).map(|x| exec_is_mine(x, exe, args))).unwrap_or(false);
    // bis 3.10: ein Schalter für „Öffnen“ und „Claude“
    if dolphin_files(data, "paneldeck.desktop").iter().any(|f| mine(f)) || mine(&data.join("nemo").join("actions").join(LEGACY_NEMO[0])) {
        a.found = true;
        a.on = vec!["terminal".into(), "claude".into()];
    }
    for e in ENTRIES {
        if dolphin_files(data, &format!("paneldeck-{}.desktop", e.id)).iter().any(|f| mine(f)) {
            a.found = true;
            if !a.on.iter().any(|x| x == e.id) {
                a.on.push(e.id.into());
            }
            if e.id == "terminal" && read(&dolphin_files(data, "paneldeck-terminal.desktop")[0]).is_some_and(|c| c.contains("paneldeck_terminal_p")) {
                a.profile_submenu = true;
            }
        }
    }
    let mut s = Settings::default();
    for id in &a.on {
        s.set(id, true);
    }
    a.on = s.on;
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn on(ids: &[&str]) -> Settings {
        let mut st = Settings { adopted: true, ..Default::default() };
        for id in ids {
            st.set(id, true);
        }
        st
    }

    fn dirs() -> Dirs {
        Dirs { data: PathBuf::from("/home/a/.local/share"), config: PathBuf::from("/home/a/.config") }
    }

    fn get(ops: &[FileOp], p: &str) -> Option<String> {
        // die letzte Operation für den Pfad zählt (Altes wird zuerst entfernt, z. B. `paneldeck-claude-here.nemo_action`)
        ops.iter().rev().find(|o| o.path == Path::new(p)).and_then(|o| o.content.clone())
    }

    #[test]
    fn quoting() {
        assert_eq!(exec_arg("/usr/bin/paneldeck").unwrap(), "/usr/bin/paneldeck");
        assert_eq!(exec_arg("/home/a b/Paneldeck.AppImage").unwrap(), "\"/home/a b/Paneldeck.AppImage\"");
        assert_eq!(exec_arg("100%").unwrap(), "100%%");
        assert_eq!(exec_arg("a\"$b").unwrap(), "\"a\\\\\"\\\\$b\"");
        assert!(exec_arg("x\ny").is_err());
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn dolphin_nemo_nautilus() {
        let exe = PathBuf::from("/home/a/Apps/Paneldeck x.AppImage");
        let ops = plan(&on(&["terminal", "claude", "compare", "open"]), &[], &dirs(), &exe, &[], Lang::En, false, &Thunar::default()).unwrap();
        let t = get(&ops, "/home/a/.local/share/kio/servicemenus/paneldeck-terminal.desktop").unwrap();
        assert!(t.contains("MimeType=inode/directory;\nX-KDE-Submenu=Paneldeck\n") && t.contains(MARKER));
        assert!(t.contains("Exec=\"/home/a/Apps/Paneldeck x.AppImage\" --open %f\n"));
        assert!(t.contains("X-KDE-MaxNumberOfUrls=1"));
        let c = get(&ops, "/home/a/.local/share/kservices5/ServiceMenus/paneldeck-compare.desktop").unwrap();
        assert!(c.contains("MimeType=all/allfiles;") && c.contains("X-KDE-MinNumberOfUrls=2\nX-KDE-MaxNumberOfUrls=2\n") && c.contains("--ctx compare %F"));
        assert_eq!(get(&ops, "/home/a/.local/share/kio/servicemenus/paneldeck-chat.desktop"), None, "aus = entfernen");
        let n = get(&ops, "/home/a/.local/share/nemo/actions/paneldeck-claude-here.nemo_action").unwrap();
        assert!(n.contains("Name=Paneldeck: Start Claude here") && n.contains("--claude --open %P") && n.contains("Selection=None"));
        let n = get(&ops, "/home/a/.local/share/nemo/actions/paneldeck-compare.nemo_action").unwrap();
        assert!(n.contains("Selection=2\nExtensions=nodirs;"));
        let script = get(&ops, "/home/a/.local/share/nautilus/scripts/Paneldeck/Open terminal here").unwrap();
        assert!(script.contains("exec '/home/a/Apps/Paneldeck x.AppImage' '--open' \"$d\""));
        let open = get(&ops, "/home/a/.local/share/nautilus/scripts/Paneldeck/Open in Paneldeck").unwrap();
        assert!(open.contains("for f in \"$@\"; do\n  case \"$f\" in /*) ;; *) f=\"$PWD/$f\" ;; esac\n  '/home/a/Apps/Paneldeck x.AppImage' '--edit' \"$f\""), "--edit nimmt eine Datei je Aufruf");
        // Security-Review 3.11.0, M2: Nautilus übergibt relative Namen – jedes Skript macht sie absolut.
        let cmp = get(&ops, "/home/a/.local/share/nautilus/scripts/Paneldeck/Compare two files").unwrap();
        for sc in [&script, &open, &cmp] {
            assert!(sc.contains("case \"$f\" in /*) ;; *) f=\"$PWD/$f\" ;; esac"), "{sc}");
        }
        assert!(cmp.contains("set -- \"$@\" \"$f\"\ndone\nshift \"$n\"\nexec '/home/a/Apps/Paneldeck x.AppImage' '--ctx' 'compare' \"$@\""));
        assert!(ops.iter().filter(|o| o.content.is_some() && !o.merged).all(|o| o.content.as_deref().unwrap().contains(MARKER)));
        // Altes wird entfernt, die deutschen Skriptnamen auch
        assert!(ops.iter().any(|o| o.path.ends_with("nautilus/scripts/In Paneldeck öffnen") && o.content.is_none()));
        assert!(ops.iter().any(|o| o.path.ends_with("kio/servicemenus/paneldeck.desktop") && o.content.is_none()));
        assert!(ops.iter().any(|o| o.path.ends_with("nautilus/scripts/Paneldeck/Terminal hier öffnen") && o.content.is_none()));
        // Instanz-Argumente stehen vorn
        let w = plan(&on(&["terminal"]), &[], &dirs(), &PathBuf::from("/usr/bin/paneldeck"), &s(&["--profile", "work"]), Lang::En, false, &Thunar::default()).unwrap();
        assert!(get(&w, "/home/a/.local/share/kio/servicemenus/paneldeck-terminal.desktop").unwrap().contains("Exec=/usr/bin/paneldeck --profile work --open %f"));
        assert!(plan(&on(&["terminal"]), &[], &dirs(), &PathBuf::from("/opt/100%/paneldeck"), &[], Lang::En, false, &Thunar::default()).is_err(), "Nemo kann % nicht");
    }

    /// Security-Review 3.11.0, M2: Das Nautilus-Skript übergibt absolute Pfade – auch bei Namen, die wie Optionen aussehen
    /// oder Zeilenumbrüche enthalten.
    #[cfg(unix)]
    #[test]
    fn nautilus_scripts_pass_absolute_paths() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("pd-naut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let exe = dir.join("fake");
        std::fs::write(&exe, "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\0' \"$a\"; done > \"$OUT\"\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let e = crate::ctxmenu::entry("compare").unwrap();
        let script = dir.join("script");
        std::fs::write(&script, nautilus_script(e, &e.args(), &exe, &[])).unwrap();
        let out = dir.join("out");
        let st = std::process::Command::new("sh").arg(&script).args(["--data-dir=x", "a\nb", "/abs/c"]).current_dir(&dir).env("OUT", &out).status().unwrap();
        assert!(st.success());
        let got = std::fs::read_to_string(&out).unwrap();
        let got: Vec<&str> = got.split('\0').filter(|s| !s.is_empty()).collect();
        let d = dir.to_string_lossy();
        assert_eq!(got, ["--ctx", "compare", &format!("{d}/--data-dir=x"), &format!("{d}/a\nb"), "/abs/c"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profiles_and_nautilus_python() {
        let mut st = on(&["terminal", "img2img"]);
        st.profile_submenu = true;
        let profiles = vec![(4, "Fish".to_string())];
        let exe = PathBuf::from("/usr/bin/paneldeck");
        let ops = plan(&st, &profiles, &dirs(), &exe, &[], Lang::En, true, &Thunar::default()).unwrap();
        let t = get(&ops, "/home/a/.local/share/kio/servicemenus/paneldeck-terminal.desktop").unwrap();
        assert!(t.contains("Actions=paneldeck_terminal;paneldeck_terminal_p4;") && t.contains("Name=Open terminal here (Fish)\n") && t.contains("--ctx terminal:4 %F"));
        assert!(get(&ops, "/home/a/.local/share/nemo/actions/paneldeck-terminal-p4-here.nemo_action").is_some());
        let py = get(&ops, "/home/a/.local/share/nautilus-python/extensions/paneldeck.py").unwrap();
        assert!(py.contains(MARKER) && py.contains("\"img2img\"") && py.contains("\"terminal_p4\"") && py.contains("BASE = [\"/usr/bin/paneldeck\"]"));
        assert!(py.contains("\"--ctx\", \"img2img\"]"));
        // mit nautilus-python keine Skripte
        assert_eq!(get(&ops, "/home/a/.local/share/nautilus/scripts/Paneldeck/Open terminal here"), None);
        // ohne nautilus-python keine Erweiterung, aber Profil-Skripte
        let ops = plan(&st, &profiles, &dirs(), &exe, &[], Lang::En, false, &Thunar::default()).unwrap();
        assert_eq!(get(&ops, "/home/a/.local/share/nautilus-python/extensions/paneldeck.py"), None);
        assert!(get(&ops, "/home/a/.local/share/nautilus/scripts/Paneldeck/Open terminal here (Fish)").unwrap().contains("'--ctx' 'terminal:4' \"$d\""));
    }

    #[test]
    fn thunar_merges_without_touching_foreign_actions() {
        let foreign = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n<action>\n\t<icon>x</icon>\n\t<name>Mine &amp; yours</name>\n\t<unique-id>1234-1</unique-id>\n\t<command>foo %f</command>\n</action>\n</actions>\n";
        let exe = PathBuf::from("/usr/bin/paneldeck");
        let th = Thunar { existing: Some(foreign.into()), backup_exists: false };
        let ops = plan(&on(&["terminal", "compare"]), &[], &dirs(), &exe, &[], Lang::En, false, &th).unwrap();
        let uca = get(&ops, "/home/a/.config/Thunar/uca.xml").unwrap();
        assert!(uca.starts_with(&foreign[..foreign.len() - "</actions>\n".len()]), "fremder Teil unverändert vorn");
        assert!(uca.contains("<unique-id>paneldeck-terminal</unique-id>") && uca.contains("<command>'/usr/bin/paneldeck' '--open' %f</command>"));
        assert!(uca.contains("<command>'/usr/bin/paneldeck' '--ctx' 'compare' %F</command>"));
        assert!(uca.contains("<submenu>Paneldeck</submenu>") && uca.ends_with("</actions>\n"));
        assert_eq!(get(&ops, "/home/a/.config/Thunar/uca.xml.paneldeck-backup").as_deref(), Some(foreign), "Sicherung vor der ersten Änderung");
        // erneut (mit unseren Aktionen darin): gleiches Ergebnis, keine zweite Sicherung, nichts zu schreiben
        let th2 = Thunar { existing: Some(uca.clone()), backup_exists: true };
        let again = plan(&on(&["terminal", "compare"]), &[], &dirs(), &exe, &[], Lang::En, false, &th2).unwrap();
        assert!(!again.iter().any(|o| o.path.ends_with("uca.xml")), "schon aktuell");
        // ausschalten: genau der fremde Inhalt bleibt
        let off = plan(&on(&[]), &[], &dirs(), &exe, &[], Lang::En, false, &th2).unwrap();
        assert_eq!(get(&off, "/home/a/.config/Thunar/uca.xml").as_deref(), Some(foreign));
        // keine Datei und nichts an: nichts anlegen
        let none = plan(&on(&[]), &[], &dirs(), &exe, &[], Lang::En, false, &Thunar::default()).unwrap();
        assert!(!none.iter().any(|o| o.path.to_string_lossy().contains("Thunar")));
        // kaputte Datei: Fehler, nichts geändert
        assert!(thunar_merge(Some("<actions><action>"), &[]).is_err());
        assert!(thunar_merge(Some("hello"), &[]).is_err());
        assert!(thunar_merge(None, &["<action>a</action>\n".into()]).unwrap().contains("<actions>\n<action>a</action>\n</actions>"));
    }

    #[test]
    fn adoption_from_files() {
        let exe = PathBuf::from("/usr/bin/paneldeck");
        let data = PathBuf::from("/d");
        // 3.10: Dolphin-Menü dieser Instanz
        let old = "[Desktop Entry]\nType=Service\n\n[Desktop Action paneldeckOpen]\nExec=/usr/bin/paneldeck --open %f\n".to_string();
        let read = |p: &Path| (p == Path::new("/d/kio/servicemenus/paneldeck.desktop")).then(|| old.clone());
        let a = adopt(&read, &data, &exe, &[]);
        assert!(a.found && a.on == ["terminal", "claude"]);
        assert!(!adopt(&read, &data, &exe, &s(&["--profile", "x"])).found, "andere Instanz");
        assert_eq!(stored_exec(&read, &data).as_deref(), Some("/usr/bin/paneldeck --open %f"));
        assert!(exec_is_mine("/usr/bin/paneldeck --ctx compare %F", &exe, &[]));
        assert!(!exec_is_mine("/usr/bin/paneldeck2 --open %f", &exe, &[]));
        // neuer Aufbau: Einträge einzeln
        let ops = plan(&on(&["chat", "open"]), &[], &Dirs { data: data.clone(), config: "/c".into() }, &exe, &[], Lang::En, false, &Thunar::default()).unwrap();
        let read = |p: &Path| ops.iter().find(|o| o.path == p).and_then(|o| o.content.clone());
        assert_eq!(adopt(&read, &data, &exe, &[]).on, ["chat", "open"]);
    }
}
