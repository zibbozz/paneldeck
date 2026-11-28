//! AutoIt (`.au3`): Gliederung der `Func`s (und globalen Variablen), Definition/Verweise über `#include`, Umbenennen,
//! Vervollständigung eigener Funktionen/`$Variablen` (lokale Namen je Funktion), Vervollständigung, Signaturhilfe und
//! Hover für eingebaute Funktionen, Makros und UDFs **aus der lokalen AutoIt-Installation** (`SciTE\api\au3.api`, nichts
//! mitgeliefert), Prüfung `Func` ohne `EndFunc`. Au3Check-Diagnosen und Tidy kommen über den Adapter.

use crate::core::{self, item, sym, Analysis, Cx, Diag, Item, Language, Options, Severity, Sym};
use crate::text::{Doc, Span};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

pub struct AutoIt;

/// Ordner der AutoIt-Installation: Einstellung, sonst die Standardorte.
pub fn install_dir(o: &Options) -> Option<PathBuf> {
    let mut c: Vec<PathBuf> = o.autoit_dir.iter().cloned().collect();
    for v in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(p) = std::env::var_os(v) {
            c.push(PathBuf::from(p).join("AutoIt3"));
        }
    }
    c.push(PathBuf::from(r"C:\Program Files (x86)\AutoIt3"));
    c.into_iter().find(|p| p.join("AutoIt3.exe").is_file() || p.join("Include").is_dir())
}

/// Eintrag aus `au3.api`.
#[derive(Clone, Debug)]
pub struct Api {
    pub name: String,
    pub sig: Option<String>,
    pub desc: String,
    /// 2 = Präprozessor, 3 = Makro, 4 = Schlüsselwort, sonst Funktion.
    pub kind: u8,
}

/// `au3.api` einlesen: `Name ( params ) Beschreibung` bzw. `Name?N`.
pub fn parse_api(text: &str) -> Vec<Api> {
    let mut v = Vec::new();
    for l in text.lines() {
        let l = l.trim_end();
        if l.is_empty() {
            continue;
        }
        if let Some((n, k)) = l.split_once('?')
            && !n.contains(' ')
        {
            v.push(Api { name: n.to_string(), sig: None, desc: String::new(), kind: k.trim().parse().unwrap_or(0) });
            continue;
        }
        let Some(open) = l.find(" (") else { continue };
        let name = &l[..open];
        if name.contains(' ') {
            continue;
        }
        // Ende der Parameterliste: passende Klammer
        let mut depth = 0;
        let mut close = None;
        for (i, c) in l[open + 1..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + 1 + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else { continue };
        v.push(Api { name: name.to_string(), sig: Some(l[..=close].to_string()), desc: l[close + 1..].trim().to_string(), kind: 0 });
    }
    v
}

static API_CACHE: LazyLock<Mutex<HashMap<PathBuf, std::sync::Arc<Vec<Api>>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn api(o: &Options) -> std::sync::Arc<Vec<Api>> {
    let Some(dir) = install_dir(o) else { return Default::default() };
    let mut cache = API_CACHE.lock().unwrap();
    cache
        .entry(dir.clone())
        .or_insert_with(|| {
            let mut v = Vec::new();
            for f in [dir.join("SciTE").join("api").join("au3.api"), dir.join("SciTE").join("api").join("au3.user.calltips.api")] {
                if let Ok(m) = std::fs::metadata(&f)
                    && m.len() < 16 * 1024 * 1024
                    && let Ok(t) = std::fs::read(&f)
                {
                    v.extend(parse_api(&String::from_utf8_lossy(&t)));
                }
            }
            std::sync::Arc::new(v)
        })
        .clone()
}

pub const KEYWORDS: &[&str] = &[
    "And", "ByRef", "Case", "Const", "ContinueCase", "ContinueLoop", "Default", "Dim", "Do", "Else", "ElseIf", "EndFunc", "EndIf", "EndSelect", "EndSwitch", "EndWith", "Enum", "Exit", "ExitLoop", "False", "For", "Func", "Global", "If", "In", "Local", "Next", "Not", "Null", "Or", "ReDim", "Return", "Select", "Static", "Step", "Switch", "Then", "To", "True", "Until", "Volatile", "WEnd", "While", "With", "Each",
];

static FUNC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(?:volatile\s+)?func\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(").unwrap());
static ENDFUNC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*endfunc\b").unwrap());
static DECL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(global|local|dim|static)(\s+const|\s+enum)?\b").unwrap());
static INCLUDE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)^\s*#include\s+(?:"([^"]+)"|<([^>]+)>|'([^']+)')"#).unwrap());
static VAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$[A-Za-z0-9_]+").unwrap());
static IDENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[^$@A-Za-z0-9_.])([A-Za-z_][A-Za-z0-9_]*)\s*\(").unwrap());

fn mask(l: &str) -> String {
    core::mask(l, &['"', '\''], &|s, i| s[i..].starts_with(';'), true)
}

struct FuncInfo {
    name: String,
    start_line: usize,
    end_line: usize,
}

impl Language for AutoIt {
    fn id(&self) -> &'static str {
        "autoit"
    }

    fn is_word(&self, c: char) -> bool {
        c.is_alphanumeric() || matches!(c, '_' | '$' | '@')
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["$", "@", "#", "."]
    }

    fn signature_triggers(&self) -> &'static [&'static str] {
        &["(", ","]
    }

    fn valid_name(&self, key: &str, name: &str) -> bool {
        let body = name.strip_prefix('$');
        if key.contains(":$") {
            body.is_some_and(|b| !b.is_empty() && b.chars().all(|c| c.is_alphanumeric() || c == '_'))
        } else {
            body.is_none() && !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        }
    }

    fn analyze(&self, doc: &Doc, cx: &Cx) -> Analysis {
        let mut a = Analysis::default();
        let mut in_block_comment = false;
        let mut funcs: Vec<FuncInfo> = Vec::new();
        let mut open: Option<(String, usize, Span, String)> = None;
        let mut masked: Vec<(usize, usize, String)> = Vec::new();
        for (n, ls, line) in doc.lines() {
            let t = line.trim_start().to_ascii_lowercase();
            if t.starts_with("#cs") || t.starts_with("#comments-start") {
                in_block_comment = true;
                continue;
            }
            if in_block_comment {
                if t.starts_with("#ce") || t.starts_with("#comments-end") {
                    in_block_comment = false;
                }
                continue;
            }
            if let Some(c) = INCLUDE.captures(line) {
                if let Some(q) = c.get(1).or(c.get(3)) {
                    if let Some(d) = cx.dir() {
                        a.includes.push(d.join(q.as_str()));
                    }
                } else if let Some(sys) = c.get(2)
                    && let Some(dir) = install_dir(cx.opts)
                {
                    a.includes.push(dir.join("Include").join(sys.as_str()));
                }
                continue;
            }
            let m = mask(line);
            if let Some(c) = FUNC.captures(&m) {
                let g = c.get(1).unwrap();
                let sp = Span::new(ls + g.start(), ls + g.end());
                if let Some((name, _, osp, _)) = open.take() {
                    a.diags.push(Diag::check(osp, Severity::Error, "missing-endfunc", format!("{} „{name}“", cx.t("EndFunc fehlt für", "Missing EndFunc for"))));
                    funcs.push(FuncInfo { name, start_line: n, end_line: n });
                }
                let header = line.trim().to_string();
                let k = core::key("func", g.as_str(), true);
                a.add(k.clone(), sp, true);
                a.def_detail.insert(k, format!("```autoit\n{header}\n```"));
                a.items.push(Item::new(g.as_str(), item::FUNCTION).detail(header.clone()));
                open = Some((g.as_str().to_string(), n, sp, header));
            } else if ENDFUNC.is_match(&m) {
                match open.take() {
                    Some((name, start, sp, header)) => {
                        funcs.push(FuncInfo { name: name.clone(), start_line: start, end_line: n });
                        a.symbols.push(Sym::new(name, sym::FUNCTION, Span::new(doc.line_start(start), ls + line.len()), sp).detail(header));
                    }
                    None => a.diags.push(Diag::check(Span::new(ls, ls + line.len()), Severity::Error, "endfunc-without-func", cx.t("EndFunc ohne Func", "EndFunc without Func"))),
                }
            }
            masked.push((n, ls, m));
        }
        if let Some((name, start, sp, header)) = open.take() {
            a.diags.push(Diag::check(sp, Severity::Error, "missing-endfunc", format!("{} „{name}“", cx.t("EndFunc fehlt für", "Missing EndFunc for"))));
            funcs.push(FuncInfo { name: name.clone(), start_line: start, end_line: doc.line_count() });
            a.symbols.push(Sym::new(name, sym::FUNCTION, Span::new(doc.line_start(start), doc.text.len()), sp).detail(header));
        }
        let func_of = |n: usize| funcs.iter().find(|f| f.start_line <= n && n <= f.end_line);
        // 1. Deklarationen: Parameter und Local/Dim in Funktionen = lokal, sonst global
        let mut locals: HashMap<String, Vec<String>> = HashMap::new();
        let mut defs: Vec<(String, Span)> = Vec::new();
        for (n, ls, m) in &masked {
            let f = func_of(*n);
            let is_header = f.is_some_and(|f| f.start_line == *n);
            if let Some(c) = DECL.captures(m) {
                let kind = c[1].to_ascii_lowercase();
                let local = f.is_some() && kind != "global";
                let rest_off = c.get(0).unwrap().end();
                // nur Namen links von `=` je Komma-Teil (oberste Ebene)
                let mut depth = 0i32;
                let mut seg_start = rest_off;
                let mut segs = Vec::new();
                for (i, ch) in m[rest_off..].char_indices() {
                    match ch {
                        '(' | '[' => depth += 1,
                        ')' | ']' => depth -= 1,
                        ',' if depth == 0 => {
                            segs.push((seg_start, rest_off + i));
                            seg_start = rest_off + i + 1;
                        }
                        _ => {}
                    }
                }
                segs.push((seg_start, m.len()));
                for (s, e) in segs {
                    if let Some(v) = VAR.find(&m[s..e]) {
                        let name = v.as_str();
                        let sp = Span::new(ls + s + v.start(), ls + s + v.end());
                        let key = if local { format!("local:{}:{}", f.unwrap().name.to_lowercase(), name.to_lowercase()) } else { core::key("var", name, true) };
                        if local {
                            locals.entry(f.unwrap().name.to_lowercase()).or_default().push(name.to_lowercase());
                        } else {
                            a.symbols.push(Sym::new(name, if c.get(2).is_some_and(|x| x.as_str().to_ascii_lowercase().contains("const")) { sym::CONSTANT } else { sym::VARIABLE }, sp, sp));
                        }
                        a.items.push(Item::new(name, item::VARIABLE).detail(m.trim().chars().take(80).collect::<String>()));
                        defs.push((key, sp));
                    }
                }
            }
            if is_header {
                let f = f.unwrap();
                if let Some(o) = m.find('(') {
                    for v in VAR.find_iter(&m[o..]) {
                        // nur Parameter-Namen, keine Standardwerte wie `= $X`
                        let before = m[o..o + v.start()].trim_end();
                        if before.ends_with('=') {
                            continue;
                        }
                        let sp = Span::new(ls + o + v.start(), ls + o + v.end());
                        locals.entry(f.name.to_lowercase()).or_default().push(v.as_str().to_lowercase());
                        defs.push((format!("local:{}:{}", f.name.to_lowercase(), v.as_str().to_lowercase()), sp));
                        a.items.push(Item::new(v.as_str(), item::VARIABLE).detail(cx.t("Parameter", "parameter")));
                    }
                }
            }
        }
        let def_spans: std::collections::HashSet<usize> = defs.iter().map(|(_, s)| s.start).collect();
        for (k, sp) in defs {
            a.add(k, sp, true);
        }
        // 2. Verweise
        for (n, ls, m) in &masked {
            let f = func_of(*n).map(|f| f.name.to_lowercase());
            for v in VAR.find_iter(m) {
                let sp = Span::new(ls + v.start(), ls + v.end());
                if def_spans.contains(&sp.start) {
                    continue;
                }
                let low = v.as_str().to_lowercase();
                let key = match &f {
                    Some(fname) if locals.get(fname).is_some_and(|l| l.contains(&low)) => format!("local:{fname}:{low}"),
                    _ => format!("var:{low}"),
                };
                a.add(key, sp, false);
            }
            if FUNC.is_match(m) {
                continue;
            }
            for c in IDENT.captures_iter(m) {
                let g = c.get(1).unwrap();
                if KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(g.as_str())) {
                    continue;
                }
                a.add(core::key("func", g.as_str(), true), Span::new(ls + g.start(), ls + g.end()), false);
            }
        }
        a.occs.sort_by_key(|o| o.span.start);
        a.symbols.sort_by_key(|s| s.range.start);
        a
    }

    fn complete(&self, doc: &Doc, off: usize, _an: &Analysis, cx: &Cx) -> Vec<Item> {
        let pre = doc.prefix(off);
        let ws = pre.char_indices().rev().take_while(|(_, c)| self.is_word(*c)).last().map(|(i, _)| i).unwrap_or(pre.len());
        let word = &pre[ws..];
        if word.starts_with('$') {
            return Vec::new(); // eigene Variablen liefert der Kern
        }
        let api = api(cx.opts);
        let mut v: Vec<Item> = Vec::new();
        if pre[..ws].trim_start().is_empty() && word.starts_with('#') || pre.trim_start().starts_with('#') {
            v.extend(api.iter().filter(|a| a.kind == 2).map(|a| Item::new(a.name.clone(), item::KEYWORD)));
            return v;
        }
        if word.starts_with('@') {
            v.extend(api.iter().filter(|a| a.kind == 3).map(|a| Item::new(a.name.clone(), item::CONSTANT)));
            if v.is_empty() {
                v.extend(["@ScriptDir", "@ScriptName", "@ScriptFullPath", "@WorkingDir", "@CRLF", "@LF", "@TAB", "@error", "@extended", "@TempDir", "@AppDataDir", "@UserProfileDir", "@ComputerName", "@UserName", "@OSVersion", "@AutoItExe", "@AutoItVersion"].iter().map(|m| Item::new(*m, item::CONSTANT)));
            }
            return v;
        }
        v.extend(api.iter().filter(|a| a.kind == 0).map(|a| Item::new(a.name.clone(), item::FUNCTION).detail(a.sig.clone().unwrap_or_default()).doc(a.desc.clone())));
        v.extend(KEYWORDS.iter().map(|k| Item::new(*k, item::KEYWORD)));
        v
    }

    fn hover(&self, doc: &Doc, off: usize, an: &Analysis, cx: &Cx) -> Option<String> {
        if let Some(o) = an.occ_at(off)
            && let Some(d) = an.def_detail.get(&o.key)
        {
            return Some(d.clone());
        }
        let w = doc.word_at(off, &|c| self.is_word(c))?;
        let word = &doc.text[w.start..w.end];
        let api = api(cx.opts);
        let e = api.iter().find(|a| a.name.eq_ignore_ascii_case(word))?;
        Some(match &e.sig {
            Some(s) => format!("```autoit\n{s}\n```\n\n{}", e.desc),
            None => format!("**{}**", e.name),
        })
    }

    fn signature(&self, doc: &Doc, off: usize, cx: &Cx) -> Option<Value> {
        // Funktionsname vor der offenen Klammer, aktiver Parameter = Kommas auf dieser Ebene
        let pre = mask(doc.prefix(off));
        let mut depth = 0i32;
        let mut commas = 0;
        let mut open = None;
        for (i, c) in pre.char_indices().rev() {
            match c {
                ')' | ']' => depth += 1,
                '(' | '[' if depth > 0 => depth -= 1,
                '(' => {
                    open = Some(i);
                    break;
                }
                ',' if depth == 0 => commas += 1,
                _ => {}
            }
        }
        let open = open?;
        let name = pre[..open].trim_end().rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next()?;
        if name.is_empty() {
            return None;
        }
        let sig = api(cx.opts).iter().find(|a| a.kind == 0 && a.name.eq_ignore_ascii_case(name)).map(|a| (a.sig.clone().unwrap_or_default(), a.desc.clone())).or_else(|| {
            // eigene Funktion: Kopfzeile aus der Datei
            let re = Regex::new(&format!(r"(?im)^\s*func\s+({})\s*(\(.*\))", regex::escape(name))).ok()?;
            let c = re.captures(&doc.text)?;
            Some((format!("{} {}", &c[1], &c[2]), String::new()))
        })?;
        let (label, desc) = sig;
        let params = params_of(&label);
        let mut info = json!({"label": label, "documentation": desc});
        if !params.is_empty() {
            info["parameters"] = Value::Array(params.iter().map(|p| json!({"label": p})).collect());
        }
        Some(json!({"signatures": [info], "activeSignature": 0, "activeParameter": commas.min(params.len().saturating_sub(1))}))
    }
}

/// Parameter aus `Name ( a, b [, c = 1 [, d]] )`.
pub fn params_of(sig: &str) -> Vec<String> {
    let Some(o) = sig.find('(') else { return Vec::new() };
    let inner = sig[o + 1..].trim_end().trim_end_matches(')');
    inner.split(',').map(|p| p.trim().trim_matches(['[', ']', ' ']).trim().to_string()).filter(|p| !p.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::testutil::*;
    use crate::text::Encoding;

    const SRC: &str = "#include \"helfer.au3\"\r\nGlobal $g_iZaehler = 0, $g_aListe[3]\r\nGlobal Const $MAX = 5\r\n\r\nFunc Rechne($iA, $iB = $MAX)\r\n    Local $iSumme = $iA + $iB ; $kommentar\r\n    $g_iZaehler += 1\r\n    Return $iSumme\r\nEndFunc\r\n\r\nFunc Zwei()\r\n    Local $iSumme = Rechne(1, 2)\r\n    ConsoleWrite(\"$nicht\" & $iSumme)\r\nEndFunc\r\n\r\nFunc Kaputt()\r\n";

    #[test]
    fn functions_scopes_and_checks() {
        let (d, a) = analyze_at(&AutoIt, SRC, "file:///C:/p/a.au3");
        let n = names(&a);
        assert_eq!(n, vec!["$g_iZaehler", "$g_aListe", "$MAX", "Rechne", "Zwei", "Kaputt"]);
        assert_eq!(codes(&a), vec!["missing-endfunc"]);
        with_cx(|cx| {
            // $iSumme in Rechne ≠ $iSumme in Zwei
            let r = core::references(&AutoIt, &d, &a, at(&d, "$iSumme ="), true, cx, Encoding::Utf16);
            assert_eq!(r.as_array().unwrap().len(), 2, "{r}");
            let def = core::definition(&AutoIt, &d, &a, at(&d, "Rechne(1") + 1, cx, Encoding::Utf16);
            assert_eq!(def[0]["range"]["start"]["line"], 4);
            let def = core::definition(&AutoIt, &d, &a, at(&d, "$MAX)") + 1, cx, Encoding::Utf16);
            assert_eq!(def[0]["range"]["start"]["line"], 2, "Standardwert verweist auf das globale $MAX");
            let s = AutoIt.signature(&d, at(&d, "1, 2)") + 3, cx).unwrap();
            assert_eq!(s["activeParameter"], 1);
            assert_eq!(s["signatures"][0]["parameters"].as_array().unwrap().len(), 2);
        });
        assert!(AutoIt.valid_name("var:$x", "$neu") && !AutoIt.valid_name("var:$x", "neu") && !AutoIt.valid_name("func:x", "$neu"));
        let r = core::rename(&AutoIt, &d, &a, at(&d, "$g_iZaehler +="), "$g_iCount", Encoding::Utf16).unwrap();
        assert_eq!(r["changes"]["file:///C:/p/a.au3"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn api_file_format() {
        let api = parse_api("And?4\n@ScriptDir?3\n#include?2\nStringReplace ( \"string\", \"search\", \"replace\" [, occurrence = 0 [, casesense = 0]] ) Replaces substrings in a string.\n_ArrayDisplay ( Const ByRef $aArray [, $sTitle = \"ArrayDisplay\"] ) Displays an array (Requires: #include <Array.au3>)\n");
        assert_eq!(api.len(), 5);
        assert_eq!(api[3].name, "StringReplace");
        assert_eq!(api[3].desc, "Replaces substrings in a string.");
        assert_eq!(params_of(api[3].sig.as_ref().unwrap()), vec!["\"string\"", "\"search\"", "\"replace\"", "occurrence = 0", "casesense = 0"]);
        assert_eq!(api[4].desc, "Displays an array (Requires: #include <Array.au3>)");
        assert_eq!((api[0].kind, api[1].kind, api[2].kind), (4, 3, 2));
    }

    #[test]
    fn includes_across_files() {
        let dir = std::env::temp_dir().join(format!("pdls-au3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("helfer.au3"), "Func Hilfe($x)\r\n    Return $x\r\nEndFunc\r\nGlobal $g_Shared = 1\r\n").unwrap();
        let main = dir.join("main.au3");
        let uri = crate::uri::path_to_uri(&main);
        let d = Doc::new(&uri, 1, "#include \"helfer.au3\"\r\nHilfe($g_Shared)\r\n".into());
        let opts = Options::default();
        let files = core::Files::new(vec![dir.clone()]);
        let cx = Cx { lang: crate::i18n::Lang::En, path: Some(main.clone()), root: Some(dir.clone()), opts: &opts, files: &files };
        let a = AutoIt.analyze(&d, &cx);
        let def = core::definition(&AutoIt, &d, &a, at(&d, "Hilfe(") + 1, &cx, Encoding::Utf16);
        assert!(def[0]["uri"].as_str().unwrap().ends_with("helfer.au3"), "{def}");
        let def = core::definition(&AutoIt, &d, &a, at(&d, "$g_Shared") + 1, &cx, Encoding::Utf16);
        assert_eq!(def[0]["range"]["start"]["line"], 3);
        let it = core::completion(&AutoIt, &d, &a, at(&d, "Hilfe(") + 2, &cx);
        assert!(it.iter().any(|i| i.label == "Hilfe"));
        // Datei außerhalb der Wurzel wird nicht gelesen
        let files2 = core::Files::new(vec![dir.join("sub")]);
        let cx2 = Cx { lang: crate::i18n::Lang::En, path: Some(main), root: None, opts: &opts, files: &files2 };
        assert!(core::definition(&AutoIt, &d, &a, at(&d, "Hilfe(") + 1, &cx2, Encoding::Utf16).is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
