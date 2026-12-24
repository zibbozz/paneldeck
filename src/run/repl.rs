//! REPL zu einer Sprache (#369, Strg+F5): Start und das Senden von Auswahl bzw. Zeile per Bracketed Paste.

use super::{Arg, Kind, Prog, Role, Step, Target};
use std::path::Path;

/// Sprache mit REPL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Repl {
    Python,
    Node,
    PowerShell,
    Lua,
    Ruby,
    Perl,
}

impl Repl {
    pub fn of_file(p: &Path) -> Option<Repl> {
        Some(match p.extension()?.to_string_lossy().to_ascii_lowercase().as_str() {
            "py" | "pyw" => Repl::Python,
            "js" | "mjs" | "cjs" => Repl::Node,
            "ps1" => Repl::PowerShell,
            "lua" => Repl::Lua,
            "rb" => Repl::Ruby,
            "pl" | "pm" => Repl::Perl,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Repl::Python => "Python",
            Repl::Node => "Node.js",
            Repl::PowerShell => "PowerShell",
            Repl::Lua => "Lua",
            Repl::Ruby => "Ruby",
            Repl::Perl => "Perl",
        }
    }

    /// Ziel, das die REPL im Projektordner startet. `python` = Interpreter nach der Antwort des Nutzers.
    pub fn target(self, root: &Path, python: Prog) -> Target {
        let (prog, args): (Prog, &[&str]) = match self {
            Repl::Python => (python, &["-q"]),
            Repl::Node => (Prog::tool("node"), &[]),
            Repl::PowerShell => (Prog::Tool(if cfg!(windows) { vec!["pwsh".into(), "powershell".into()] } else { vec!["pwsh".into()] }), &["-NoLogo"]),
            Repl::Lua => (Prog::Tool(vec!["lua".into(), "lua5.4".into(), "lua54".into(), "luajit".into()]), &["-i"]),
            Repl::Ruby => (Prog::tool("irb"), &[]),
            // Der Debugger ist die übliche Perl-REPL.
            Repl::Perl => (Prog::tool("perl"), &["-de", "0"]),
        };
        let mut t = Target::new(Kind::File, Role::Run, ".", &format!("REPL {}", self.label()), root, vec![Step { prog, args: args.iter().map(|a| Arg::from(*a)).collect(), cwd: root.to_path_buf() }]);
        t.id = format!("repl:.:{}", self.label());
        t
    }

    /// Text für die REPL: Zeilenenden vereinheitlicht, gemeinsame Einrückung weg; Python endet nach einem Block mit
    /// einer Leerzeile (sonst wartet es) und bekommt keine Leerzeilen mitten im Block (sie beenden ihn).
    pub fn prepare(self, text: &str) -> String {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let lines: Vec<&str> = text.trim_matches('\n').lines().map(str::trim_end).collect();
        let ind = lines.iter().filter(|l| !l.is_empty()).map(|l| l.len() - l.trim_start_matches([' ', '\t']).len()).min().unwrap_or(0);
        let mut v: Vec<String> = lines.iter().map(|l| l.get(ind..).unwrap_or("").to_string()).collect();
        if self == Repl::Python {
            let next_indented = |i: usize| v[i + 1..].iter().find(|l| !l.is_empty()).is_some_and(|l| l.starts_with([' ', '\t']));
            let keep: Vec<bool> = (0..v.len()).map(|i| !v[i].is_empty() || !next_indented(i)).collect();
            let mut it = keep.iter();
            v.retain(|_| *it.next().unwrap_or(&true));
            if v.last().is_some_and(|l| l.starts_with([' ', '\t'])) {
                v.push(String::new());
            }
        }
        // Steuerzeichen könnten das Einfügen vorzeitig beenden (`ESC [ 201 ~`).
        v.join("\n").chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_dedented_and_python_blocks_are_closed() {
        assert_eq!(Repl::Node.prepare("    a\r\n      b\r\n"), "a\n  b");
        assert_eq!(Repl::Python.prepare("def f():\n    a\n\n    b\n"), "def f():\n    a\n    b\n");
        assert_eq!(Repl::Python.prepare("x = 1\n\ny = 2"), "x = 1\n\ny = 2");
        assert_eq!(Repl::Lua.prepare("a\x1b[201~b"), "a[201~b", "kann das Einfügen nicht beenden");
    }

    #[test]
    fn languages() {
        assert_eq!(Repl::of_file(Path::new("a.PY")), Some(Repl::Python));
        assert_eq!(Repl::of_file(Path::new("a.rs")), None);
        let t = Repl::Python.target(Path::new("p"), super::super::file::python());
        assert_eq!(t.id, "repl:.:Python");
    }
}
