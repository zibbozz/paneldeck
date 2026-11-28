//! Makefile (GNU make): Gliederung der Ziele und Variablen, Definition für Ziele und `$(VAR)`/`${VAR}`, Vervollständigung,
//! `include` folgen, Prüfungen (Leerzeichen statt Tab vor Befehlen, undefinierte Variablen, doppelte Ziele mit Befehlen),
//! Hover/Vervollständigung für die Funktionen von GNU make und die automatischen Variablen, Code-Lens *Run* über jedem
//! Ziel (Befehl `paneldeck.runMakeTarget`, ausgeführt von Paneldeck in einem Terminal – nie vom Server).

use crate::core::{self, item, sym, Analysis, Cx, Diag, Item, Language, Severity, Sym};
use crate::i18n::{tr, Tr};
use crate::text::{Doc, Span};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

pub struct Makefile;

pub const FUNCTIONS: &[(&str, &str, Tr)] = &[
    ("subst", "$(subst from,to,text)", tr("Replaces every occurrence of from with to.", "Ersetzt jedes Vorkommen von from durch to.")),
    ("patsubst", "$(patsubst pattern,replacement,text)", tr("Replaces words matching pattern (% is the wildcard).", "Ersetzt Wörter, die zum Muster passen (% ist der Platzhalter).")),
    ("strip", "$(strip string)", tr("Removes leading/trailing white space and collapses inner white space.", "Entfernt Leerraum am Rand und fasst inneren zusammen.")),
    ("findstring", "$(findstring find,in)", tr("Returns find if it occurs in in, else empty.", "Liefert find, wenn es in in vorkommt, sonst leer.")),
    ("filter", "$(filter pattern...,text)", tr("Keeps the words matching any pattern.", "Behält die Wörter, die zu einem Muster passen.")),
    ("filter-out", "$(filter-out pattern...,text)", tr("Removes the words matching any pattern.", "Entfernt die Wörter, die zu einem Muster passen.")),
    ("sort", "$(sort list)", tr("Sorts the words and removes duplicates.", "Sortiert die Wörter und entfernt Doppelte.")),
    ("word", "$(word n,text)", tr("Returns the n-th word (from 1).", "Liefert das n-te Wort (ab 1).")),
    ("wordlist", "$(wordlist s,e,text)", tr("Returns words s to e.", "Liefert die Wörter s bis e.")),
    ("words", "$(words text)", tr("Number of words.", "Anzahl der Wörter.")),
    ("firstword", "$(firstword names...)", tr("First word.", "Erstes Wort.")),
    ("lastword", "$(lastword names...)", tr("Last word.", "Letztes Wort.")),
    ("dir", "$(dir names...)", tr("Directory part of each name.", "Ordner-Teil jedes Namens.")),
    ("notdir", "$(notdir names...)", tr("Everything after the last slash.", "Alles nach dem letzten Schrägstrich.")),
    ("suffix", "$(suffix names...)", tr("Suffix of each name.", "Endung jedes Namens.")),
    ("basename", "$(basename names...)", tr("Each name without its suffix.", "Jeder Name ohne Endung.")),
    ("addsuffix", "$(addsuffix suffix,names...)", tr("Appends suffix to each name.", "Hängt suffix an jeden Namen.")),
    ("addprefix", "$(addprefix prefix,names...)", tr("Prepends prefix to each name.", "Stellt prefix vor jeden Namen.")),
    ("join", "$(join list1,list2)", tr("Joins the words pairwise.", "Verbindet die Wörter paarweise.")),
    ("wildcard", "$(wildcard pattern...)", tr("Existing files matching the patterns.", "Vorhandene Dateien zu den Mustern.")),
    ("realpath", "$(realpath names...)", tr("Canonical absolute names (existing files only).", "Kanonische absolute Namen (nur vorhandene Dateien).")),
    ("abspath", "$(abspath names...)", tr("Absolute names without resolving links.", "Absolute Namen ohne Auflösen von Verknüpfungen.")),
    ("if", "$(if condition,then-part[,else-part])", tr("Conditional expansion (non-empty = true).", "Bedingte Ersetzung (nicht leer = wahr).")),
    ("or", "$(or condition1[,condition2...])", tr("First non-empty argument.", "Erstes nicht leeres Argument.")),
    ("and", "$(and condition1[,condition2...])", tr("Last argument if all are non-empty.", "Letztes Argument, wenn alle nicht leer sind.")),
    ("intcmp", "$(intcmp lhs,rhs[,lt[,eq[,gt]]])", tr("Integer comparison (GNU make 4.4).", "Ganzzahl-Vergleich (GNU make 4.4).")),
    ("foreach", "$(foreach var,list,text)", tr("Expands text for each word of list.", "Ersetzt text für jedes Wort der Liste.")),
    ("file", "$(file op filename[,text])", tr("Reads or writes a file (> write, >> append, < read).", "Liest oder schreibt eine Datei (> schreiben, >> anhängen, < lesen).")),
    ("call", "$(call variable,param,...)", tr("Expands a user-defined function ($(1), $(2) …).", "Ruft eine eigene Funktion auf ($(1), $(2) …).")),
    ("value", "$(value variable)", tr("Value of a variable without expansion.", "Wert einer Variable ohne Ersetzung.")),
    ("eval", "$(eval text)", tr("Parses text as makefile syntax.", "Liest text als Makefile-Syntax.")),
    ("origin", "$(origin variable)", tr("Where a variable comes from (undefined, default, environment, file, command line …).", "Woher eine Variable stammt (undefined, default, environment, file, command line …).")),
    ("flavor", "$(flavor variable)", tr("recursive, simple or undefined.", "recursive, simple oder undefined.")),
    ("error", "$(error text...)", tr("Stops make with an error message.", "Bricht make mit einer Fehlermeldung ab.")),
    ("warning", "$(warning text...)", tr("Prints a warning.", "Gibt eine Warnung aus.")),
    ("info", "$(info text...)", tr("Prints a message.", "Gibt eine Meldung aus.")),
    ("shell", "$(shell command)", tr("Output of a shell command (newlines become spaces).", "Ausgabe eines Shell-Befehls (Zeilenumbrüche werden Leerzeichen).")),
    ("guile", "$(guile expression)", tr("Evaluates GNU Guile code (if built in).", "Wertet GNU-Guile-Code aus (falls eingebaut).")),
    ("let", "$(let var...,list,text)", tr("Binds words of list to variables (GNU make 4.4).", "Bindet Wörter der Liste an Variablen (GNU make 4.4).")),
];

pub const AUTOMATIC: &[(&str, Tr)] = &[
    ("@", tr("File name of the target.", "Dateiname des Ziels.")),
    ("<", tr("Name of the first prerequisite.", "Name der ersten Voraussetzung.")),
    ("^", tr("All prerequisites, without duplicates.", "Alle Voraussetzungen ohne Doppelte.")),
    ("+", tr("All prerequisites, with duplicates.", "Alle Voraussetzungen mit Doppelten.")),
    ("?", tr("Prerequisites newer than the target.", "Voraussetzungen, die neuer als das Ziel sind.")),
    ("*", tr("Stem of a pattern rule (what % matched).", "Stamm einer Musterregel (was % getroffen hat).")),
    ("%", tr("Member name of an archive target.", "Name des Elements bei Archiv-Zielen.")),
    ("|", tr("Order-only prerequisites.", "Reine Reihenfolge-Voraussetzungen.")),
];

/// Variablen, die make selbst kennt oder die von außen kommen (nie „undefiniert“).
const BUILTIN_VARS: &[&str] = &[
    "MAKE", "MAKEFLAGS", "MAKECMDGOALS", "MAKEFILE_LIST", "MAKELEVEL", "MAKE_VERSION", "MAKE_HOST", "MAKEFILES", "CURDIR", "SHELL", ".SHELLFLAGS", "MFLAGS", "VPATH", "SUFFIXES", ".DEFAULT_GOAL", ".RECIPEPREFIX", ".VARIABLES", ".FEATURES", ".INCLUDE_DIRS", ".EXTRA_PREREQS", "CC", "CXX", "CPP", "AR", "AS", "LD", "RM", "FC", "LEX", "YACC", "M2C", "PC", "CO", "GET", "TEX", "WEAVE", "TANGLE", "CTANGLE", "CWEAVE", "MAKEINFO", "CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS", "LDLIBS", "ARFLAGS", "ASFLAGS", "FFLAGS", "LFLAGS", "YFLAGS", "COMSPEC", "OS", "PATH", "HOME", "USER", "PWD", "OUTPUT_OPTION", "COMPILE.c", "LINK.c", "LINK.o", "GNUMAKEFLAGS",
];

static ASSIGN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:(?:export|override|private)\s+)*([A-Za-z0-9_.\-/]+)\s*(?:::=|:::=|:=|\?=|\+=|!=|=)").unwrap());
static DEFINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:(?:export|override)\s+)*define\s+([A-Za-z0-9_.\-]+)").unwrap());
static RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([^:#=\t][^:#=]*?)\s*(::?)(?:[^=]|$)").unwrap());
static REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$[({]([A-Za-z0-9_.\-]+)[)}:]").unwrap());
static INCLUDE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:-include|sinclude|include)\s+(.+)$").unwrap());

/// Zeile ohne Kommentar (`#` außerhalb von `\#`).
fn strip_comment(l: &str) -> &str {
    let b = l.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'#' && (i == 0 || b[i - 1] != b'\\') {
            return &l[..i];
        }
    }
    l
}

const DIRECTIVES: &[&str] = &["ifeq", "ifneq", "ifdef", "ifndef", "else", "endif", "include", "-include", "sinclude", "define", "endef", "export", "unexport", "override", "vpath", "undefine", "private", "load", "-load"];

fn is_directive(t: &str) -> bool {
    let w = t.split_whitespace().next().unwrap_or("");
    DIRECTIVES.contains(&w)
}

impl Language for Makefile {
    fn id(&self) -> &'static str {
        "makefile"
    }

    fn case_insensitive(&self) -> bool {
        false
    }

    fn is_word(&self, c: char) -> bool {
        c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/')
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["$", "(", "{"]
    }

    fn analyze(&self, doc: &Doc, cx: &Cx) -> Analysis {
        let mut a = Analysis::default();
        let mut in_define = false;
        let mut prev_rule_or_recipe = false;
        let mut cont = false;
        let recipe_prefix = doc.text.contains(".RECIPEPREFIX");
        let mut vars: HashSet<String> = HashSet::new();
        let mut refs: Vec<(String, Span)> = Vec::new();
        let mut targets: HashMap<String, (Span, bool)> = HashMap::new();
        let mut current_rule: Option<(String, Span, bool, Sym)> = None;
        let mut syms: Vec<Sym> = Vec::new();
        let finish = |cur: &mut Option<(String, Span, bool, Sym)>, syms: &mut Vec<Sym>, targets: &mut HashMap<String, (Span, bool)>, diags: &mut Vec<Diag>, cx: &Cx| {
            if let Some((name, sp, double, s)) = cur.take() {
                let has_recipe = s.range.end > s.sel.end && s.detail.as_deref() == Some("recipe");
                if has_recipe && !double && !name.starts_with('.') {
                    if let Some((_, true)) = targets.get(&name) {
                        diags.push(Diag::check(sp, Severity::Warning, "duplicate-target", format!("{} „{name}“", cx.t("Befehle für das Ziel schon vorher definiert:", "Recipe for target already defined earlier:"))));
                    }
                    targets.insert(name, (sp, true));
                } else {
                    targets.entry(name).or_insert((sp, has_recipe));
                }
                let mut s = s;
                s.detail = None;
                syms.push(s);
            }
        };
        for (_n, ls, raw) in doc.lines() {
            let was_cont = cont;
            cont = raw.ends_with('\\');
            if in_define {
                if raw.trim_start().starts_with("endef") {
                    in_define = false;
                }
                continue;
            }
            // Befehlszeilen (Tab vorn): nur Verweise
            if raw.starts_with('\t') || was_cont && prev_rule_or_recipe {
                if let Some((_, _, _, s)) = &mut current_rule {
                    s.range.end = ls + raw.len();
                    s.detail = Some("recipe".into());
                }
                for c in REF.captures_iter(raw) {
                    let m = c.get(1).unwrap();
                    refs.push((m.as_str().to_string(), Span::new(ls + m.start(), ls + m.end())));
                }
                prev_rule_or_recipe = true;
                continue;
            }
            let line = strip_comment(raw);
            let t = line.trim();
            if t.is_empty() {
                if !line.is_empty() || raw.is_empty() {
                    // Leerzeile beendet keinen Befehlsblock in make, aber die Gliederung
                }
                continue;
            }
            // Leerzeichen statt Tab vor einem Befehl
            if !recipe_prefix && prev_rule_or_recipe && line.starts_with(' ') && !was_cont && !ASSIGN.is_match(line) && !is_directive(t) && RULE.captures(line).is_none() {
                let lead = line.len() - line.trim_start().len();
                a.diags.push(Diag::check(Span::new(ls, ls + lead), Severity::Error, "spaces-not-tab", cx.t("Befehle brauchen einen Tab am Zeilenanfang, keine Leerzeichen („missing separator“).", "Recipes need a tab at the start of the line, not spaces (\"missing separator\").")));
                continue;
            }
            for c in REF.captures_iter(line) {
                let m = c.get(1).unwrap();
                refs.push((m.as_str().to_string(), Span::new(ls + m.start(), ls + m.end())));
            }
            if let Some(c) = DEFINE.captures(line) {
                let m = c.get(1).unwrap();
                let sp = Span::new(ls + m.start(), ls + m.end());
                a.add(core::key("var", m.as_str(), false), sp, true);
                vars.insert(m.as_str().to_string());
                syms.push(Sym::new(m.as_str(), sym::FUNCTION, Span::new(ls, ls + raw.len()), sp).detail("define"));
                a.items.push(Item::new(m.as_str(), item::VARIABLE).detail("define"));
                in_define = true;
                prev_rule_or_recipe = false;
                continue;
            }
            if let Some(c) = INCLUDE.captures(line) {
                for f in c[1].split_whitespace() {
                    if f.contains('$') || f.contains(['*', '?']) {
                        continue;
                    }
                    if let Some(dir) = cx.dir() {
                        a.includes.push(dir.join(f));
                    }
                }
                prev_rule_or_recipe = false;
                continue;
            }
            if is_directive(t) {
                prev_rule_or_recipe = false;
                // `export VAR = x` ist auch eine Zuweisung
                if !ASSIGN.is_match(line) {
                    continue;
                }
            }
            if let Some(c) = ASSIGN.captures(line) {
                let m = c.get(1).unwrap();
                let sp = Span::new(ls + m.start(), ls + m.end());
                a.add(core::key("var", m.as_str(), false), sp, true);
                if vars.insert(m.as_str().to_string()) {
                    let value = line[c.get(0).unwrap().end()..].trim();
                    a.def_detail.insert(core::key("var", m.as_str(), false), format!("```make\n{} = {}\n```", m.as_str(), value.chars().take(200).collect::<String>()));
                    syms.push(Sym::new(m.as_str(), sym::VARIABLE, Span::new(ls, ls + raw.len()), sp));
                    a.items.push(Item::new(m.as_str(), item::VARIABLE).detail(value.chars().take(60).collect::<String>()));
                }
                prev_rule_or_recipe = false;
                continue;
            }
            if let Some(c) = RULE.captures(line) {
                finish(&mut current_rule, &mut syms, &mut targets, &mut a.diags, cx);
                let tm = c.get(1).unwrap();
                let double = &c[2] == "::";
                let after = &line[c.get(2).unwrap().end()..];
                let mut first: Option<(String, Span)> = None;
                for (off, name) in core::idents(tm.as_str(), &|ch| !ch.is_whitespace()) {
                    let sp = Span::new(ls + tm.start() + off, ls + tm.start() + off + name.len());
                    if !name.contains(['$', '%']) {
                        a.add(core::key("target", name, false), sp, true);
                        if !name.starts_with('.') && !a.items.iter().any(|i| i.kind == item::FUNCTION && i.label == name) {
                            a.items.push(Item::new(name, item::FUNCTION).detail(cx.t("Ziel", "target")));
                        }
                    }
                    first.get_or_insert((name.to_string(), sp));
                }
                // Voraussetzungen (bis `;` = Befehl in derselben Zeile)
                let base = ls + c.get(2).unwrap().end();
                let prereq = after.split(';').next().unwrap_or("");
                for (off, name) in core::idents(prereq, &|ch| !ch.is_whitespace() && ch != '|') {
                    if !name.contains(['$', '%']) {
                        a.add(core::key("target", name, false), Span::new(base + off, base + off + name.len()), false);
                    }
                }
                if let Some((name, sp)) = first {
                    let mut s = Sym::new(tm.as_str().trim(), sym::FUNCTION, Span::new(ls, ls + raw.len()), sp);
                    if after.contains(';') {
                        s.detail = Some("recipe".into());
                    }
                    current_rule = Some((name, sp, double, s));
                }
                prev_rule_or_recipe = true;
                continue;
            }
            prev_rule_or_recipe = false;
        }
        finish(&mut current_rule, &mut syms, &mut targets, &mut a.diags, cx);
        // Variablen aus eingebundenen Dateien zählen als definiert
        let inc_vars: HashSet<String> = core::included(self, &Analysis { includes: a.includes.clone(), ..Analysis::default() }, cx, cx.path.as_deref())
            .into_iter()
            .flat_map(|(_, x)| x.occs.into_iter().filter(|o| o.def).filter_map(|o| o.key.strip_prefix("var:").map(str::to_string)))
            .collect();
        let env: HashSet<&str> = cx.opts.env_names.iter().map(String::as_str).collect();
        let mut warned: HashSet<String> = HashSet::new();
        for (name, sp) in refs {
            a.add(core::key("var", &name, false), sp, false);
            let numeric = name.chars().all(|c| c.is_ascii_digit());
            let known = vars.contains(&name) || inc_vars.contains(&name) || BUILTIN_VARS.contains(&name.as_str()) || env.contains(name.as_str()) || FUNCTIONS.iter().any(|(f, _, _)| *f == name) || numeric;
            if !known && warned.insert(name.clone()) {
                a.diags.push(Diag::check(sp, Severity::Warning, "undefined-variable", format!("{} $({name})", cx.t("Variable nirgends definiert:", "Variable not defined anywhere:"))));
            }
        }
        a.symbols = syms;
        a
    }

    fn complete(&self, doc: &Doc, off: usize, an: &Analysis, cx: &Cx) -> Vec<Item> {
        let pre = doc.prefix(off);
        let ws = pre.char_indices().rev().take_while(|(_, c)| self.is_word(*c)).last().map(|(i, _)| i).unwrap_or(pre.len());
        let before = &pre[..ws];
        if before.ends_with("$(") || before.ends_with("${") {
            let close = if before.ends_with('(') { ")" } else { "}" };
            let mut v: Vec<Item> = an.items.iter().filter(|i| i.kind == item::VARIABLE).map(|i| Item::new(i.label.clone(), item::VARIABLE).detail(i.detail.clone().unwrap_or_default()).snippet(format!("{}{close}", i.label))).collect();
            v.extend(FUNCTIONS.iter().map(|(n, syn, d)| Item::new(*n, item::FUNCTION).detail(*syn).doc(d.get(cx.lang)).snippet(format!("{n} $1{close}"))));
            return v;
        }
        if before.ends_with('$') {
            return AUTOMATIC.iter().map(|(n, d)| Item::new(format!("${n}"), item::VARIABLE).doc(d.get(cx.lang)).snippet(n.to_string())).collect();
        }
        Vec::new()
    }

    fn exclusive(&self, doc: &Doc, off: usize) -> bool {
        let pre = doc.prefix(off);
        let ws = pre.char_indices().rev().take_while(|(_, c)| self.is_word(*c)).last().map(|(i, _)| i).unwrap_or(pre.len());
        pre[..ws].ends_with('$') || pre[..ws].ends_with("$(") || pre[..ws].ends_with("${")
    }

    fn hover(&self, doc: &Doc, off: usize, _an: &Analysis, cx: &Cx) -> Option<String> {
        let pre = doc.prefix(off.min(doc.text.len()));
        // automatische Variable `$@`, `$<` …
        let next = doc.text[off..].chars().next();
        for (n, d) in AUTOMATIC {
            let s = format!("${n}");
            if pre.ends_with(&s) || pre.ends_with('$') && next.is_some_and(|c| c.to_string() == *n) || doc.text[off..].starts_with(&s) {
                return Some(format!("**{s}** — {}", d.get(cx.lang)));
            }
        }
        let w = doc.word_at(off, &|c| c.is_alphanumeric() || c == '-')?;
        let word = &doc.text[w.start..w.end];
        let before = doc.prefix(w.start);
        if before.ends_with("$(") || before.ends_with("${") {
            if let Some((_, syn, d)) = FUNCTIONS.iter().find(|(n, _, _)| *n == word) {
                return Some(format!("```make\n{syn}\n```\n\n{}", d.get(cx.lang)));
            }
        }
        None
    }

    fn lenses(&self, doc: &Doc, an: &Analysis, cx: &Cx) -> Vec<(Span, String, String, Value)> {
        let dir = cx.dir().map(|d| d.to_string_lossy().to_string());
        let file = cx.path.as_ref().map(|p| p.to_string_lossy().to_string());
        an.symbols
            .iter()
            .filter(|s| s.kind == sym::FUNCTION && s.detail.is_none() && !s.name.starts_with('.') && !s.name.contains(['%', '$']))
            .map(|s| {
                let target = doc.text[s.sel.start..s.sel.end].to_string();
                (s.sel, format!("▶ {}", cx.t("Ausführen", "Run")), "paneldeck.runMakeTarget".to_string(), json!([{"target": target, "cwd": dir, "file": file}]))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::testutil::*;
    use crate::text::Encoding;

    const SRC: &str = "CC := gcc\nOBJ = main.o util.o\n\n.PHONY: all clean\nall: app\n\napp: $(OBJ)\n\t$(CC) -o $@ $^ $(LIBS)\n\nclean:\n    rm -f app\n\napp:\n\techo twice\n\ndefine helper\n\techo $(1)\nendef\n";

    #[test]
    fn outline_checks_and_navigation() {
        let (d, a) = analyze(&Makefile, SRC);
        let n = names(&a);
        assert!(["CC", "OBJ", "all", "app", "clean", "helper"].iter().all(|x| n.iter().any(|y| y == x)), "{n:?}");
        assert_eq!(codes(&a), vec!["spaces-not-tab", "duplicate-target", "undefined-variable"], "{:?}", a.diags);
        with_cx(|cx| {
            let def = core::definition(&Makefile, &d, &a, at(&d, "OBJ)") + 1, cx, Encoding::Utf16);
            assert_eq!(def[0]["range"]["start"]["line"], 1);
            let def = core::definition(&Makefile, &d, &a, at(&d, "app\n\napp:") + 1, cx, Encoding::Utf16);
            assert!(def.as_array().unwrap().len() >= 1);
            let lenses = Makefile.lenses(&d, &a, cx);
            let titles: Vec<String> = lenses.iter().map(|l| d.text[l.0.start..l.0.end].to_string()).collect();
            assert!(titles.contains(&"all".to_string()) && !titles.iter().any(|t| t.starts_with('.')), "{titles:?}");
            assert_eq!(lenses[0].2, "paneldeck.runMakeTarget");
        });
    }

    #[test]
    fn completion_and_hover() {
        let d = Doc::new("file:///C:/p/Makefile", 1, "SRC = a.c\nx: $(".into());
        let (_, a) = analyze(&Makefile, &d.text);
        with_cx(|cx| {
            let it = core::completion(&Makefile, &d, &a, d.text.len(), cx);
            assert!(it.iter().any(|i| i.label == "SRC" && i.insert.as_deref() == Some("SRC)")));
            assert!(it.iter().any(|i| i.label == "patsubst"));
            let d2 = Doc::new("u", 1, "x:\n\techo $(wildcard *.c) $@".into());
            assert!(Makefile.hover(&d2, at(&d2, "wildcard") + 2, &Analysis::default(), cx).unwrap().contains("$(wildcard pattern"));
            assert!(Makefile.hover(&d2, d2.text.len() - 1, &Analysis::default(), cx).unwrap().contains("$@"));
        });
    }

    #[test]
    fn recipe_prefix_and_continuations_are_no_errors() {
        let (_, a) = analyze(&Makefile, ".RECIPEPREFIX = >\nall:\n> echo hi\n");
        assert!(codes(&a).is_empty(), "{:?}", a.diags);
        let (_, a) = analyze(&Makefile, "all: a \\\n    b\n\techo $(MAKE) $(CURDIR) $(1)\nifeq ($(OS),Windows_NT)\n  X = 1\nendif\n");
        assert!(codes(&a).is_empty(), "{:?}", a.diags);
    }
}
