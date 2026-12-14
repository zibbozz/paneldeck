//! `paneldeck_shell.dll` (#525): die Gruppe „Paneldeck ▸“ im **ersten** Windows-11-Kontextmenü.
//!
//! Windows 11 zeigt im neuen Menü nur Einträge von Programmen mit Paket-Identität, die ein COM-Objekt mit
//! `IExplorerCommand` mitbringen. Paneldeck registriert dafür ein Sparse-Paket (Programmordner als externer Ort,
//! `paneldeck::ctxmenu::win11`); dieses Paket verweist mit der CLSID [`CLSID`] auf diese DLL.
//!
//! Aufbau (bewusst klein, lädt nichts von Paneldeck):
//! * Die Einträge stehen in der Registry unter `HKCU\Software\Paneldeck\ShellMenu` (von Paneldeck geschrieben,
//!   `win11::spec_plan`); die DLL liest sie bei jedem Öffnen des Menüs ([`Spec`]).
//! * Sichtbar ist ein Eintrag nur, wenn er zur Auswahl passt (Ordner/Dateien, Endung, Anzahl, [`Item::fits`]); eine leere
//!   Gruppe ist verborgen.
//! * Ein Klick startet `paneldeck.exe` mit **allen** markierten Pfaden in einem Aufruf ([`Item::invocations`]).
//!
//! Die COM-Hülle (`DllGetClassObject`, `IClassFactory`, `IExplorerCommand`, `IEnumExplorerCommand`) steht in `com`
//! (nur Windows); hier die reine, getestete Logik.

// Der MSVC-Linker möchte `DllGetClassObject`/`DllCanUnloadNow` als PRIVATE (LNK4104, ohne .def-Datei); harmlos.
#![allow(linker_messages)]

#[cfg(windows)]
mod com;
#[cfg(windows)]
pub use com::{DllCanUnloadNow, DllGetClassObject};

/// CLSID des Befehls (muss mit `paneldeck::ctxmenu::win11::CLSID` und dem Paket-Manifest übereinstimmen).
pub const CLSID: &str = "B7D3F0A2-5C61-4E8B-A1D9-7F2E64C3B905";

/// Version des Registry-Formats, die diese DLL versteht.
pub const SPEC_VERSION: &str = "1";

/// Worauf ein Eintrag zielt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Folder,
    Files,
}

/// Ein Eintrag (Unterschlüssel `NN<id>` von `ShellMenu`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    /// Argumente vor den Pfaden, z. B. `--ctx compare`.
    pub args: String,
    pub target: Target,
    /// Erlaubte Endungen ohne Punkt, klein (leer = alle).
    pub exts: Vec<String>,
    pub min: usize,
    /// 0 = unbegrenzt.
    pub max: usize,
    /// Untergruppe (leer = direkt in „Paneldeck ▸“).
    pub group: String,
    /// Alle Pfade in einem Aufruf (sonst ein Aufruf je Pfad, z. B. `--edit`).
    pub multi: bool,
}

/// Knoten unter „Paneldeck ▸“: ein Eintrag oder eine Untergruppe (PDF, Profile) mit ihren Einträgen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Leaf(Item),
    Group(String, Vec<Item>),
}

/// Alle Einträge und der Befehl (`"<exe>" <instanz…>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub command: String,
    pub title: String,
    pub icon: String,
    pub items: Vec<Item>,
}

impl Spec {
    /// Aus den Werten lesen: `root` liefert die Werte von `ShellMenu`, `items` die Unterschlüssel (Name, Wert-Leser) in
    /// Namensreihenfolge. Unbekannte Version oder fehlender Befehl = kein Menü.
    pub fn read(root: &dyn Fn(&str) -> Option<String>, items: &[(String, Box<dyn Fn(&str) -> Option<String> + '_>)]) -> Option<Spec> {
        if root("Version")? != SPEC_VERSION {
            return None;
        }
        let command = root("Command").filter(|c| !c.trim().is_empty())?;
        let mut out = Vec::new();
        for (_, get) in items {
            let Some(label) = get("Label").filter(|l| !l.is_empty()) else { continue };
            let target = match get("Target").as_deref() {
                Some("folder") => Target::Folder,
                Some("files") => Target::Files,
                _ => continue,
            };
            let num = |n: &str| get(n).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            out.push(Item {
                label,
                args: get("Args").unwrap_or_default(),
                target,
                exts: get("Ext").unwrap_or_default().split(';').map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase()).filter(|e| !e.is_empty()).collect(),
                min: num("Min").max(1),
                max: num("Max"),
                group: get("Group").unwrap_or_default(),
                multi: get("Multi").as_deref() == Some("1"),
            });
        }
        Some(Spec { command, title: root("Title").unwrap_or_else(|| "Paneldeck".into()), icon: root("Icon").unwrap_or_default(), items: out })
    }

    /// Sichtbare Einträge für diese Auswahl (Reihenfolge wie in der Registry).
    pub fn visible<'a>(&'a self, paths: &[String], is_dir: &dyn Fn(&str) -> bool) -> Vec<&'a Item> {
        self.items.iter().filter(|i| i.fits(paths, is_dir)).collect()
    }

    /// Aufbau des Menüs: Einträge und Untergruppen in der Reihenfolge ihres ersten Auftretens.
    pub fn tree(&self) -> Vec<Node> {
        let mut out: Vec<Node> = Vec::new();
        for i in &self.items {
            if i.group.is_empty() {
                out.push(Node::Leaf(i.clone()));
                continue;
            }
            match out.iter_mut().find_map(|n| match n {
                Node::Group(g, v) if *g == i.group => Some(v),
                _ => None,
            }) {
                Some(v) => v.push(i.clone()),
                None => out.push(Node::Group(i.group.clone(), vec![i.clone()])),
            }
        }
        out
    }

    /// Untergruppen in Reihenfolge ihres ersten Eintrags.
    pub fn groups<'a>(items: &[&'a Item]) -> Vec<&'a str> {
        let mut g: Vec<&str> = Vec::new();
        for i in items {
            if !i.group.is_empty() && !g.contains(&i.group.as_str()) {
                g.push(&i.group);
            }
        }
        g
    }
}

fn ext_of(p: &str) -> String {
    let name = p.rsplit(['\\', '/']).next().unwrap_or(p);
    match name.rsplit_once('.') {
        Some((stem, e)) if !stem.is_empty() => e.to_ascii_lowercase(),
        _ => String::new(),
    }
}

impl Item {
    /// Passt der Eintrag zur Auswahl (Art, Endung, Anzahl)?
    pub fn fits(&self, paths: &[String], is_dir: &dyn Fn(&str) -> bool) -> bool {
        let n = paths.len();
        if n == 0 || n < self.min || (self.max > 0 && n > self.max) {
            return false;
        }
        paths.iter().all(|p| match self.target {
            Target::Folder => is_dir(p),
            Target::Files => !is_dir(p) && (self.exts.is_empty() || self.exts.contains(&ext_of(p))),
        })
    }

    /// Kommandozeilen der Aufrufe (ohne Programm: `command` beginnt schon mit `"<exe>"`).
    pub fn invocations(&self, command: &str, paths: &[String]) -> Vec<String> {
        let line = |ps: &[String]| {
            let mut s = command.trim().to_string();
            if !self.args.is_empty() {
                s.push(' ');
                s.push_str(&self.args);
            }
            for p in ps {
                s.push(' ');
                s.push_str(&quote(p));
            }
            s
        };
        if self.multi { vec![line(paths)] } else { paths.iter().map(|p| line(std::slice::from_ref(p))).collect() }
    }
}

/// Ein Argument für `CreateProcessW` quoten (Regeln von `CommandLineToArgvW`: Backslashes vor `"` verdoppeln).
pub fn quote(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                out.push('"');
                slashes = 0;
                continue;
            }
            _ => {}
        }
        if c != '\\' {
            out.extend(std::iter::repeat_n('\\', slashes));
            slashes = 0;
            out.push(c);
        }
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// Pfade, nach denen ein Befehl prüft und handelt (#559). `selection` = Auswahl, die Explorer diesem Aufruf übergibt
/// (leer bei Hintergrund-Klick – und bei Unterbefehlen oft auch, Explorer reicht das `IShellItemArray` dort nicht immer
/// durch), `sub` = Unterbefehl (Eintrag oder Untergruppe unter „Paneldeck ▸“), `last` = was die Gruppe zuletzt gesehen
/// hat, `site` = Ordner der Ansicht. Ein Unterbefehl ohne Auswahl nimmt zuerst `last` – vorher gewann der Ordner der
/// Ansicht, und Dateieinträge (PDF ▸ …) blieben im Untermenü verborgen, weil ein Ordner keine `.pdf` ist.
/// Zweiter Wert: ob das Ergebnis als `last` gemerkt wird.
pub fn resolve_paths(selection: Vec<String>, sub: bool, last: &[String], site: impl FnOnce() -> Option<String>) -> (Vec<String>, bool) {
    if !selection.is_empty() {
        return (selection, true);
    }
    if sub && !last.is_empty() {
        return (last.to_vec(), false);
    }
    match site() {
        Some(f) => (vec![f], true),
        None => (last.to_vec(), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// #559: Untereinträge ohne eigene Auswahl erben die Dateien der Gruppe, nicht den Ordner der Ansicht.
    #[test]
    fn sub_commands_without_selection_keep_the_files_of_the_group() {
        let files = vec![r"C:\d\a.pdf".to_string(), r"C:\d\b.pdf".to_string()];
        let folder = || Some(r"C:\d".to_string());
        // Gruppe mit Auswahl: gemerkt
        assert_eq!(resolve_paths(files.clone(), false, &[], folder), (files.clone(), true));
        // Untereintrag (z. B. PDF ▸ Komprimieren) ohne Auswahl: die Dateien, nicht der Ordner
        assert_eq!(resolve_paths(Vec::new(), true, &files, folder), (files.clone(), false));
        // Untereintrag mit eigener Auswahl: diese
        assert_eq!(resolve_paths(vec![r"C:\d\c.pdf".into()], true, &files, folder), (vec![r"C:\d\c.pdf".to_string()], true));
        // Hintergrund-Klick: oberste Ebene nimmt den Ordner der Ansicht und merkt ihn
        assert_eq!(resolve_paths(Vec::new(), false, &files, folder), (vec![r"C:\d".to_string()], true));
        // Untereintrag ohne Auswahl und ohne Gemerktes: Ordner der Ansicht
        assert_eq!(resolve_paths(Vec::new(), true, &[], folder), (vec![r"C:\d".to_string()], true));
        // nichts bekannt
        assert_eq!(resolve_paths(Vec::new(), true, &[], || None), (Vec::new(), false));
        // Ende-zu-Ende mit `fits`: PDF-Eintrag passt zu den geerbten Dateien, nicht zum Ordner
        let s = spec(&[&[("Label", "Komprimieren"), ("Target", "files"), ("Ext", "pdf"), ("Group", "PDF")]]).unwrap();
        let (p, _) = resolve_paths(Vec::new(), true, &files, folder);
        assert!(s.items[0].fits(&p, &|_| false));
        assert!(!s.items[0].fits(&[r"C:\d".to_string()], &|_| true));
    }

    fn spec(items: &[&[(&str, &str)]]) -> Option<Spec> {
        let root: HashMap<&str, &str> = [("Version", "1"), ("Command", r#""C:\P\paneldeck.exe""#), ("Title", "Paneldeck")].into_iter().collect();
        let maps: Vec<HashMap<String, String>> = items.iter().map(|kv| kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()).collect();
        let list: Vec<(String, Box<dyn Fn(&str) -> Option<String> + '_>)> = maps.iter().enumerate().map(|(i, m)| (format!("{i:02}"), Box::new(move |n: &str| m.get(n).cloned()) as Box<dyn Fn(&str) -> Option<String>>)).collect();
        Spec::read(&|n| root.get(n).map(|v| v.to_string()), &list)
    }

    #[test]
    fn reads_filters_and_invokes() {
        let s = spec(&[
            &[("Label", "Open terminal here"), ("Args", "--open"), ("Target", "folder"), ("Min", "1"), ("Max", "1"), ("Multi", "0")],
            &[("Label", "Compare"), ("Args", "--ctx compare"), ("Target", "files"), ("Min", "2"), ("Max", "2"), ("Multi", "1")],
            &[("Label", "Merge"), ("Args", "--ctx pdf_merge"), ("Target", "files"), ("Ext", "pdf"), ("Min", "2"), ("Max", "0"), ("Group", "PDF"), ("Multi", "1")],
            &[("Label", "kaputt"), ("Target", "irgendwas")],
        ])
        .unwrap();
        assert_eq!(s.items.len(), 3);
        let dir = |p: &str| !p.contains('.');
        let v = |ps: &[&str]| s.visible(&ps.iter().map(|p| p.to_string()).collect::<Vec<_>>(), &dir).iter().map(|i| i.label.clone()).collect::<Vec<_>>();
        assert_eq!(v(&[r"C:\Dev"]), ["Open terminal here"]);
        assert_eq!(v(&[r"C:\a.txt", r"C:\b.txt"]), ["Compare"]);
        assert_eq!(v(&[r"C:\a.PDF", r"C:\b.pdf"]), ["Compare", "Merge"]);
        assert_eq!(v(&[r"C:\a.pdf", r"C:\b.pdf", r"C:\c.pdf"]), ["Merge"]);
        assert!(v(&[r"C:\a.txt"]).is_empty(), "leere Gruppe = verborgen");
        assert_eq!(Spec::groups(&s.visible(&[r"C:\a.pdf".into(), r"C:\b.pdf".into()], &dir)), ["PDF"]);
        let c = &s.items[1];
        assert_eq!(c.invocations(&s.command, &[r"C:\a b.txt".into(), r"C:\x\".into()]), [r#""C:\P\paneldeck.exe" --ctx compare "C:\a b.txt" "C:\x\\""#]);
        assert_eq!(s.items[0].invocations(&s.command, &[r"C:\A".into(), r"C:\B".into()]).len(), 2, "ein Aufruf je Pfad");
        let t = s.tree();
        assert!(matches!(&t[..], [Node::Leaf(a), Node::Leaf(b), Node::Group(g, v)] if a.label == "Open terminal here" && b.label == "Compare" && g == "PDF" && v.len() == 1));
        // unbekannte Version = kein Menü
        let none = Spec::read(&|n| (n == "Version").then(|| "2".to_string()), &[]);
        assert!(none.is_none());
    }

    #[test]
    fn quoting_like_command_line_to_argv() {
        assert_eq!(quote(r"C:\a"), r#""C:\a""#);
        assert_eq!(quote(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote(r"C:\"), r#""C:\\""#);
        assert_eq!(quote(r#"x\"y"#), r#""x\\\"y""#);
    }
}
