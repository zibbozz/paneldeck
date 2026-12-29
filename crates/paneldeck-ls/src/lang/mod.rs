//! Die Sprachen von `paneldeck-ls`. Die Namen der Unterbefehle sind die Sprach-Ids von Paneldeck.

use crate::core::{Analysis, Cx, Language};
use crate::text::Doc;

pub mod autoit;
pub mod batch;
pub mod ini;
pub mod inno;
pub mod makefile;
pub mod pascal;
pub mod vb;

/// (Unterbefehl, weitere Namen, Beschreibung DE, EN).
pub const LIST: &[(&str, &[&str], &str, &str)] = &[
    ("batch", &["cmd", "bat"], "Batch-Dateien (.bat, .cmd)", "Batch files (.bat, .cmd)"),
    ("ini", &[], "INI-Dateien", "INI files"),
    ("makefile", &["make"], "Makefiles (GNU make)", "Makefiles (GNU make)"),
    ("innosetup", &["inno", "iss"], "Inno-Setup-Skripte (.iss)", "Inno Setup scripts (.iss)"),
    ("vbscript", &["vba"], "VBA / VBScript (.vbs, .bas, .cls)", "VBA / VBScript (.vbs, .bas, .cls)"),
    ("vbnet", &[], "VB.NET (.vb)", "VB.NET (.vb)"),
    ("vb", &[], "Visual Basic, Dialekt nach Dateiendung (.vb = VB.NET, sonst VBA/VBScript)", "Visual Basic, dialect by file extension (.vb = VB.NET, else VBA/VBScript)"),
    ("autoit", &["au3"], "AutoIt (.au3)", "AutoIt (.au3)"),
    ("pascal", &["delphi"], "Pascal / Delphi (.pas, .dpr, .lpr)", "Pascal / Delphi (.pas, .dpr, .lpr)"),
];

pub fn by_name(name: &str) -> Option<Box<dyn Language>> {
    let n = name.to_ascii_lowercase();
    let canon = LIST.iter().find(|(c, a, _, _)| *c == n || a.contains(&n.as_str()))?.0;
    Some(match canon {
        "batch" => Box::new(batch::Batch),
        "ini" => Box::new(ini::Ini),
        "makefile" => Box::new(makefile::Makefile),
        "innosetup" => Box::new(inno::Inno),
        "vbscript" => Box::new(vb::Vb { dialect: Some(vb::Dialect::Script) }),
        "vbnet" => Box::new(vb::Vb { dialect: Some(vb::Dialect::Net) }),
        "vb" => Box::new(vb::Vb { dialect: None }),
        "autoit" => Box::new(autoit::AutoIt),
        "pascal" => Box::new(pascal::Pascal),
        _ => return None,
    })
}

/// Ohne eigene Analyse (für `tools`).
pub struct Plain;

impl Language for Plain {
    fn id(&self) -> &'static str {
        "plain"
    }
    fn analyze(&self, _doc: &Doc, _cx: &Cx) -> Analysis {
        Analysis::default()
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    use crate::core::{Analysis, Cx, Files, Language, Options};
    use crate::i18n::Lang;
    use crate::text::Doc;

    pub fn analyze(l: &dyn Language, text: &str) -> (Doc, Analysis) {
        analyze_at(l, text, "file:///C:/p/test.txt")
    }

    pub fn analyze_at(l: &dyn Language, text: &str, uri: &str) -> (Doc, Analysis) {
        let d = Doc::new(uri, 1, text.to_string());
        let opts = Options { style: true, ..Options::default() };
        let files = Files::new(vec![]);
        let cx = Cx { lang: Lang::En, path: crate::uri::uri_to_path(uri), root: None, opts: &opts, files: &files };
        let a = l.analyze(&d, &cx);
        (d, a)
    }

    /// Mit einer Funktion, die `Cx` braucht.
    pub fn with_cx<R>(f: impl FnOnce(&Cx) -> R) -> R {
        let opts = Options { style: true, ..Options::default() };
        let files = Files::new(vec![]);
        let cx = Cx { lang: Lang::En, path: crate::uri::uri_to_path("file:///C:/p/test.txt"), root: None, opts: &opts, files: &files };
        f(&cx)
    }

    pub fn codes(a: &Analysis) -> Vec<&'static str> {
        a.diags.iter().map(|d| d.code).collect()
    }

    pub fn names(a: &Analysis) -> Vec<String> {
        fn walk(s: &[crate::core::Sym], out: &mut Vec<String>) {
            for x in s {
                out.push(x.name.clone());
                walk(&x.children, out);
            }
        }
        let mut v = Vec::new();
        walk(&a.symbols, &mut v);
        v
    }

    pub fn at(d: &Doc, needle: &str) -> usize {
        d.text.find(needle).unwrap_or_else(|| panic!("{needle}"))
    }
}
