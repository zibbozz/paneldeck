//! Pascal / Delphi (wenn pasls/Lazarus fehlt): Gliederung (`unit`/`program`, `interface`/`implementation`, Klassen,
//! Methoden, Routinen), Sprung zwischen Deklaration und Implementierung, Definition/Verweise in der Datei und über die
//! `uses`-Units im Projektordner, Vervollständigung eigener Bezeichner (lokale Namen je Routine), Prüfungen
//! (`begin`/`end` unausgeglichen, Methode ohne Implementierung).

use crate::core::{self, item, sym, Analysis, Cx, Diag, Item, Language, Severity, Sym};
use crate::text::{Doc, Span};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct Pascal;

pub const KEYWORDS: &[&str] = &[
    "and", "array", "as", "asm", "begin", "case", "class", "const", "constructor", "destructor", "dispinterface", "div", "do", "downto", "else", "end", "except", "exports", "file", "finalization", "finally", "for", "function", "goto", "if", "implementation", "in", "inherited", "initialization", "inline", "interface", "is", "label", "library", "mod", "nil", "not", "object", "of", "or", "out", "packed", "procedure", "program", "property", "raise", "record", "repeat", "resourcestring", "set", "shl", "shr", "string", "then", "threadvar", "to", "try", "type", "unit", "until", "uses", "var", "while", "with", "xor", "private", "protected", "public", "published", "strict", "override", "virtual", "abstract", "overload", "reintroduce", "static", "dynamic", "external", "forward", "default", "read", "write", "stored", "nodefault", "index", "message", "cdecl", "stdcall", "register", "safecall", "pascal", "deprecated", "platform", "helper", "operator", "true", "false", "self", "result", "exit", "specialize", "generic", "absolute", "final", "sealed",
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tok {
    Id(usize, usize),
    P(char, usize),
}

/// Text mit Kommentaren und Zeichenketten durch Leerzeichen ersetzt (gleiche Längen, Zeilenumbrüche bleiben).
fn mask_all(t: &str) -> String {
    let b = t.as_bytes();
    let mut out = String::with_capacity(t.len());
    let mut i = 0;
    let blank = |s: &str, out: &mut String| {
        for c in s.chars() {
            if c == '\n' || c == '\r' {
                out.push(c);
            } else {
                out.extend(std::iter::repeat_n(' ', c.len_utf8()));
            }
        }
    };
    while i < t.len() {
        let rest = &t[i..];
        let end = if rest.starts_with("//") {
            rest.find('\n').map(|e| i + e).unwrap_or(t.len())
        } else if rest.starts_with('{') {
            rest.find('}').map(|e| i + e + 1).unwrap_or(t.len())
        } else if rest.starts_with("(*") {
            rest.find("*)").map(|e| i + e + 2).unwrap_or(t.len())
        } else if b[i] == b'\'' {
            // 'a''b'
            let mut j = i + 1;
            loop {
                match t[j..].find(['\'', '\n']) {
                    Some(k) if t.as_bytes()[j + k] == b'\'' => {
                        if t[j + k + 1..].starts_with('\'') {
                            j += k + 2;
                            continue;
                        }
                        break j + k + 1;
                    }
                    Some(k) => break j + k,
                    None => break t.len(),
                }
            }
        } else {
            let c = rest.chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
            continue;
        };
        if b[i] == b'\'' {
            out.push('\'');
            blank(&t[i + 1..end.saturating_sub(1).max(i + 1)], &mut out);
            if end > i + 1 {
                out.push('\'');
            }
        } else {
            blank(&t[i..end], &mut out);
        }
        i = end;
    }
    out
}

fn tokens(m: &str) -> Vec<Tok> {
    let mut v = Vec::new();
    let mut start = None;
    for (i, c) in m.char_indices().chain(std::iter::once((m.len(), ' '))) {
        let word = i < m.len() && (c.is_alphanumeric() || c == '_' || c == '&' && start.is_none());
        if word {
            start.get_or_insert(i);
            continue;
        }
        if let Some(s) = start.take() {
            let s2 = if m[s..].starts_with('&') { s + 1 } else { s };
            if s2 < i && !m[s2..].starts_with(|c: char| c.is_ascii_digit()) {
                v.push(Tok::Id(s2, i));
            }
        }
        if i < m.len() && "=;.():,[]^".contains(c) {
            v.push(Tok::P(c, i));
        }
    }
    v
}

#[derive(Debug)]
struct Frame {
    kind: &'static str,
    at: Span,
    /// Gliederung (Klasse) für diesen Rahmen.
    class: Option<(String, Sym, bool)>,
    /// Routine, deren Rumpf dieser `begin` ist.
    routine: Option<usize>,
}

/// Unit-Datei zu einem Namen im Ordner der Datei bzw. unter der Wurzel (höchstens 6 Ebenen, 5000 Einträge).
pub fn find_unit(name: &str, dir: Option<&Path>, root: Option<&Path>) -> Option<PathBuf> {
    let low = name.to_lowercase();
    let want = |p: &Path| p.file_stem().is_some_and(|s| s.to_string_lossy().to_lowercase() == low) && p.extension().is_some_and(|e| ["pas", "pp", "p"].contains(&e.to_string_lossy().to_lowercase().as_str()));
    for d in dir.into_iter() {
        for e in ["pas", "pp", "p"] {
            let p = d.join(format!("{name}.{e}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let root = root?;
    let mut seen = 0;
    let mut todo = vec![(root.to_path_buf(), 0)];
    while let Some((d, depth)) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > 5000 {
                return None;
            }
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() && !ft.is_symlink() && depth < 6 && !e.file_name().to_string_lossy().starts_with('.') {
                todo.push((p, depth + 1));
            } else if ft.is_file() && want(&p) {
                return Some(p);
            }
        }
    }
    None
}

struct Routine {
    name: String,
    locals: HashSet<String>,
}

impl Language for Pascal {
    fn id(&self) -> &'static str {
        "pascal"
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["."]
    }

    fn analyze(&self, doc: &Doc, cx: &Cx) -> Analysis {
        let mut a = Analysis::default();
        let m = mask_all(&doc.text);
        let toks = tokens(&m);
        let low = |s: usize, e: usize| m[s..e].to_lowercase();
        let text = |s: usize, e: usize| &doc.text[s..e];
        let mut stack: Vec<Frame> = Vec::new();
        let mut top: Vec<Sym> = Vec::new();
        let mut section: Option<Sym> = None;
        let mut sec_name = String::new();
        let mut is_unit = false;
        let mut routines: Vec<Routine> = Vec::new();
        let mut cur_routine: Option<usize> = None;
        let mut routine_pending_body = false;
        // Deklarierte Methoden (Klasse, Name, Stelle, abstrakt) und Implementierungen (Klasse.Name → Stelle)
        let mut decls: Vec<(String, String, Span, bool)> = Vec::new();
        let mut impls: HashMap<String, Span> = HashMap::new();
        let mut iface_routines: Vec<(String, Span)> = Vec::new();
        let mut uses_names: Vec<String> = Vec::new();
        let mut refs: Vec<(Option<usize>, String, Span)> = Vec::new();
        let mut in_var = false;
        let mut paren_depth = 0i32;
        let mut i = 0usize;
        let id_at = |k: usize| match toks.get(k) {
            Some(Tok::Id(s, e)) => Some((*s, *e)),
            _ => None,
        };
        let p_at = |k: usize| match toks.get(k) {
            Some(Tok::P(c, _)) => Some(*c),
            _ => None,
        };
        let push_sym = |s: Sym, stack: &mut Vec<Frame>, section: &mut Option<Sym>, top: &mut Vec<Sym>| {
            if let Some(f) = stack.iter_mut().rev().find(|f| f.class.is_some()) {
                f.class.as_mut().unwrap().1.children.push(s);
            } else if let Some(sec) = section {
                sec.children.push(s);
            } else {
                top.push(s);
            }
        };
        while i < toks.len() {
            let t = toks[i];
            match t {
                Tok::P('(', _) => paren_depth += 1,
                Tok::P(')', _) => paren_depth -= 1,
                Tok::P(';', _) if paren_depth <= 0 => {}
                _ => {}
            }
            let Tok::Id(s, e) = t else {
                i += 1;
                continue;
            };
            let w = low(s, e);
            let sp = Span::new(s, e);
            let prev_p = if i > 0 { p_at(i - 1) } else { None };
            let in_class = stack.iter().any(|f| f.class.is_some());
            match w.as_str() {
                "unit" | "program" | "library" | "package" if i == 0 || prev_p == Some(';') && stack.is_empty() && section.is_none() => {
                    is_unit |= w == "unit";
                    if let Some((ns, ne)) = id_at(i + 1) {
                        let mut ne2 = ne;
                        let mut k = i + 2;
                        while p_at(k) == Some('.') && id_at(k + 1).is_some() {
                            ne2 = id_at(k + 1).unwrap().1;
                            k += 2;
                        }
                        top.push(Sym::new(text(ns, ne2), sym::MODULE, Span::new(s, doc.text.len()), Span::new(ns, ne2)).detail(w.clone()));
                        i = k;
                        continue;
                    }
                }
                "interface" | "implementation" | "initialization" | "finalization" if prev_p != Some('=') && stack.iter().all(|f| f.kind != "class") => {
                    if let Some(sec) = section.take() {
                        attach_section(&mut top, sec);
                    }
                    if w == "initialization" || w == "finalization" {
                        // gilt wie ein Block bis `end.`
                    }
                    sec_name = w.clone();
                    section = Some(Sym::new(text(s, e), sym::NAMESPACE, Span::new(s, s), sp));
                    in_var = false;
                    i += 1;
                    continue;
                }
                "uses" => {
                    let mut k = i + 1;
                    while let Some(tk) = toks.get(k) {
                        match tk {
                            Tok::P(';', _) => break,
                            Tok::Id(us, ue) => {
                                let n = text(*us, *ue).to_string();
                                if n.eq_ignore_ascii_case("in") {
                                    k += 1;
                                    continue;
                                }
                                // Namen mit Punkt (System.SysUtils)
                                let mut full = n;
                                let mut kk = k + 1;
                                while p_at(kk) == Some('.') && id_at(kk + 1).is_some() {
                                    let (a2, b2) = id_at(kk + 1).unwrap();
                                    full.push('.');
                                    full.push_str(text(a2, b2));
                                    kk += 2;
                                }
                                uses_names.push(full);
                                k = kk;
                                continue;
                            }
                            _ => {}
                        }
                        k += 1;
                    }
                    i = k + 1;
                    continue;
                }
                "var" | "const" | "threadvar" | "resourcestring" | "type" | "label" if paren_depth == 0 => {
                    in_var = w != "type";
                    if w == "type" {
                        in_var = false;
                    }
                    i += 1;
                    continue;
                }
                "begin" | "try" | "asm" | "repeat" => {
                    in_var = false;
                    let routine = if w == "begin" && routine_pending_body { routine_pending_body = false; cur_routine } else { None };
                    stack.push(Frame { kind: if w == "repeat" { "repeat" } else { "begin" }, at: sp, class: None, routine });
                    i += 1;
                    continue;
                }
                "case" => {
                    if !stack.last().is_some_and(|f| f.kind == "record") {
                        stack.push(Frame { kind: "begin", at: sp, class: None, routine: None });
                    }
                    i += 1;
                    continue;
                }
                "until" => {
                    if let Some(pos) = stack.iter().rposition(|f| f.kind == "repeat") {
                        stack.truncate(pos);
                    }
                    i += 1;
                    continue;
                }
                "record" | "object" | "class" | "interface" | "dispinterface" if prev_p == Some('=') || w == "record" && matches!(id_at(i.wrapping_sub(1)).map(|(a1, b1)| low(a1, b1)), Some(x) if x == "packed") => {
                    // Vorwärts-Deklaration `class;`, Metaklasse `class of`
                    let next = id_at(i + 1).map(|(a1, b1)| low(a1, b1));
                    if p_at(i + 1) == Some(';') || next.as_deref() == Some("of") || (w == "class" && next.as_deref() == Some("helper") && false) {
                        i += 1;
                        continue;
                    }
                    // Name: Bezeichner vor `=`
                    let name_tok = (1..=3).filter_map(|d| i.checked_sub(d)).find_map(|k| id_at(k).filter(|_| p_at(k + 1) == Some('=') || p_at(k + 1) == Some('<')));
                    let class = name_tok.map(|(ns, ne)| {
                        let kind = match w.as_str() {
                            "record" => sym::STRUCT,
                            "interface" | "dispinterface" => sym::INTERFACE,
                            _ => sym::CLASS,
                        };
                        (low(ns, ne), Sym::new(text(ns, ne), kind, Span::new(ns, e), Span::new(ns, ne)), w == "interface" || w == "dispinterface")
                    });
                    stack.push(Frame { kind: if w == "record" { "record" } else { "class" }, at: sp, class, routine: None });
                    i += 1;
                    continue;
                }
                "end" => {
                    match stack.pop() {
                        Some(f) => {
                            if let Some((_, mut s, _)) = f.class {
                                s.range.end = e;
                                push_sym(s, &mut stack, &mut section, &mut top);
                            }
                            if f.routine.is_some() {
                                cur_routine = None;
                            }
                        }
                        None => {
                            // `end.` am Ende einer Unit
                            if !(p_at(i + 1) == Some('.') && is_unit) {
                                a.diags.push(Diag::check(sp, Severity::Error, "unmatched-end", cx.t("„end“ ohne passendes „begin“", "\"end\" without a matching \"begin\"")));
                            }
                        }
                    }
                    i += 1;
                    continue;
                }
                "procedure" | "function" | "constructor" | "destructor" | "operator" if paren_depth == 0 && prev_p != Some('=') && prev_p != Some(':') => {
                    // Name (ggf. qualifiziert)
                    let mut k = i + 1;
                    let mut parts: Vec<(usize, usize)> = Vec::new();
                    while let Some((ns, ne)) = id_at(k) {
                        parts.push((ns, ne));
                        if p_at(k + 1) == Some('.') {
                            k += 2;
                        } else {
                            k += 1;
                            break;
                        }
                    }
                    if parts.is_empty() {
                        i += 1;
                        continue;
                    }
                    let (ns, ne) = *parts.last().unwrap();
                    let name = text(ns, ne).to_string();
                    let nsp = Span::new(ns, ne);
                    // Ende des Kopfs: `;` außerhalb der Klammern, dann Modifikatoren
                    let mut depth = 0;
                    let mut j = k;
                    let mut params: Vec<(usize, usize)> = Vec::new();
                    let mut expect_name = true;
                    while let Some(tk) = toks.get(j) {
                        match tk {
                            Tok::P('(', _) => {
                                depth += 1;
                                expect_name = true;
                            }
                            Tok::P(')', _) => depth -= 1,
                            Tok::P(';', _) if depth == 0 => break,
                            Tok::P(';', _) | Tok::P(',', _) if depth == 1 => expect_name = true,
                            Tok::P(':', _) if depth == 1 => expect_name = false,
                            Tok::Id(ps, pe) if depth == 1 && expect_name => {
                                let pw = low(*ps, *pe);
                                if !["const", "var", "out", "constref"].contains(&pw.as_str()) {
                                    params.push((*ps, *pe));
                                }
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    let header_end = toks.get(j).map(|t| match t {
                        Tok::P(_, p) => *p + 1,
                        Tok::Id(_, e2) => *e2,
                    }).unwrap_or(doc.text.len());
                    // Modifikatoren nach dem Kopf
                    let mut mods: Vec<String> = Vec::new();
                    let mut j2 = j + 1;
                    while let Some((ms, me)) = id_at(j2) {
                        let mw = low(ms, me);
                        if ["abstract", "virtual", "override", "overload", "forward", "external", "inline", "static", "dynamic", "reintroduce", "cdecl", "stdcall", "register", "safecall", "message", "deprecated", "platform", "final", "assembler"].contains(&mw.as_str()) {
                            mods.push(mw);
                            j2 += 1;
                            while let Some(tk) = toks.get(j2) {
                                if matches!(tk, Tok::P(';', _)) {
                                    break;
                                }
                                j2 += 1;
                            }
                            j2 += 1;
                        } else {
                            break;
                        }
                    }
                    let header = doc.text[s..header_end].split_whitespace().collect::<Vec<_>>().join(" ");
                    let key = core::key("id", &name, true);
                    a.items.push(Item::new(name.clone(), item::FUNCTION).detail(header.clone()));
                    a.def_detail.entry(key.clone()).or_insert_with(|| format!("```pascal\n{header}\n```"));
                    let body_expected = !in_class && !mods.iter().any(|m| m == "forward" || m == "external") && !(is_unit && sec_name == "interface");
                    if in_class {
                        let (cname, _, is_intf) = stack.iter().rev().find_map(|f| f.class.as_ref()).cloned().map(|(n, s, b)| (n, s, b)).unwrap();
                        decls.push((cname, name.to_lowercase(), nsp, is_intf || mods.iter().any(|m| m == "abstract" || m == "external")));
                        a.add(key, nsp, true);
                        push_sym(Sym::new(name.clone(), sym::METHOD, Span::new(s, header_end), nsp).detail(header), &mut stack, &mut section, &mut top);
                    } else if parts.len() > 1 {
                        // Implementierung einer Methode
                        let cls: Vec<String> = parts[..parts.len() - 1].iter().map(|(a1, b1)| low(*a1, *b1)).collect();
                        for (cs, ce) in &parts[..parts.len() - 1] {
                            refs.push((None, low(*cs, *ce), Span::new(*cs, *ce)));
                        }
                        impls.insert(format!("{}.{}", cls.last().unwrap(), name.to_lowercase()), nsp);
                        a.add(key, nsp, true);
                        push_sym(Sym::new(format!("{}.{}", text(parts[parts.len() - 2].0, parts[parts.len() - 2].1), name), sym::METHOD, Span::new(s, header_end), nsp).detail(header), &mut stack, &mut section, &mut top);
                    } else {
                        a.add(key, nsp, true);
                        if is_unit && sec_name == "interface" {
                            iface_routines.push((name.to_lowercase(), nsp));
                        } else if is_unit && sec_name == "implementation" {
                            impls.insert(format!(".{}", name.to_lowercase()), nsp);
                        }
                        push_sym(Sym::new(name.clone(), sym::FUNCTION, Span::new(s, header_end), nsp).detail(header), &mut stack, &mut section, &mut top);
                    }
                    if body_expected {
                        routines.push(Routine { name: name.to_lowercase(), locals: params.iter().map(|(a1, b1)| low(*a1, *b1)).collect() });
                        cur_routine = Some(routines.len() - 1);
                        routine_pending_body = true;
                        for (ps, pe) in &params {
                            a.add(format!("local:{}:{}", routines.len() - 1, low(*ps, *pe)), Span::new(*ps, *pe), true);
                            a.items.push(Item::new(text(*ps, *pe), item::VARIABLE).detail(cx.t("Parameter", "parameter")));
                        }
                    }
                    i = j2.max(j + 1);
                    continue;
                }
                "property" if in_class => {
                    if let Some((ns, ne)) = id_at(i + 1) {
                        a.add(core::key("id", text(ns, ne), true), Span::new(ns, ne), true);
                        push_sym(Sym::new(text(ns, ne), sym::PROPERTY, Span::new(s, ne), Span::new(ns, ne)), &mut stack, &mut section, &mut top);
                        a.items.push(Item::new(text(ns, ne), item::PROPERTY));
                        i += 2;
                        continue;
                    }
                }
                _ => {}
            }
            // Deklaration `Name =` (Typ/Konstante) bzw. `A, B :` (Variable/Feld)
            let next = p_at(i + 1);
            let decl_ctx = paren_depth == 0 && (prev_p == Some(';') || prev_p == Some(',') || i > 0 && matches!(id_at(i - 1).map(|(a1, b1)| low(a1, b1)).as_deref(), Some("var" | "const" | "type" | "threadvar" | "private" | "public" | "protected" | "published" | "strict" | "resourcestring")));
            let in_body = stack.iter().any(|f| f.kind == "begin" || f.kind == "repeat");
            if decl_ctx && !in_body && !KEYWORDS.contains(&w.as_str()) && (next == Some('=') && !in_var || next == Some(':') || next == Some(',') && (in_var || in_class)) {
                let local = cur_routine.filter(|_| routine_pending_body);
                let key = match local {
                    Some(r) => {
                        routines[r].locals.insert(w.clone());
                        format!("local:{r}:{w}")
                    }
                    None => core::key("id", text(s, e), true),
                };
                a.add(key, sp, true);
                let kind = if next == Some('=') { if in_var { sym::CONSTANT } else { sym::CLASS } } else if in_class { sym::FIELD } else { sym::VARIABLE };
                a.items.push(Item::new(text(s, e), if kind == sym::VARIABLE || kind == sym::FIELD { item::VARIABLE } else { item::CLASS }));
                // Typen, die keine Klasse sind (Aliase), in der Gliederung als Konstante/Variable
                let is_typedef = next == Some('=') && !in_var;
                let structured = is_typedef && toks.get(i + 2).is_some_and(|t| matches!(t, Tok::Id(a1, b1) if ["class", "record", "interface", "object", "packed", "dispinterface"].contains(&low(*a1, *b1).as_str())));
                if local.is_none() && !structured && (!in_class || kind == sym::FIELD) {
                    push_sym(Sym::new(text(s, e), if is_typedef { sym::STRUCT } else { kind }, sp, sp), &mut stack, &mut section, &mut top);
                }
                i += 1;
                continue;
            }
            if !KEYWORDS.contains(&w.as_str()) && prev_p != Some('.') {
                refs.push((cur_routine, w, sp));
            } else if prev_p == Some('.') && !KEYWORDS.contains(&w.as_str()) {
                refs.push((None, w, sp));
            }
            i += 1;
        }
        if let Some(sec) = section.take() {
            attach_section(&mut top, sec);
        }
        for f in stack.into_iter().rev() {
            let msg = match f.kind {
                "class" | "record" => cx.t("„end“ fehlt für die Typ-Deklaration", "Missing \"end\" for the type declaration"),
                "repeat" => cx.t("„until“ fehlt", "Missing \"until\""),
                _ => cx.t("„end“ fehlt", "Missing \"end\""),
            };
            a.diags.push(Diag::check(f.at, Severity::Error, "unclosed-block", msg));
        }
        for (r, name, sp) in refs {
            let key = match r {
                Some(ri) if routines[ri].locals.contains(&name) => format!("local:{ri}:{name}"),
                _ => format!("id:{name}"),
            };
            a.add(key, sp, false);
        }
        // Methode ohne Implementierung (nur in Units bzw. wenn es überhaupt Implementierungen gibt)
        let has_impl_part = is_unit || !impls.is_empty();
        if has_impl_part {
            for (cls, name, sp, abs) in &decls {
                match impls.get(&format!("{cls}.{name}")) {
                    Some(isp) => a.pairs.push((*sp, *isp)),
                    None if !abs => a.diags.push(Diag::check(*sp, Severity::Warning, "missing-implementation", format!("{} {cls}.{name}", cx.t("Keine Implementierung für", "No implementation for")))),
                    None => {}
                }
            }
            if is_unit {
                for (name, sp) in &iface_routines {
                    match impls.get(&format!(".{name}")) {
                        Some(isp) => a.pairs.push((*sp, *isp)),
                        None => a.diags.push(Diag::check(*sp, Severity::Warning, "missing-implementation", format!("{} {name}", cx.t("Keine Implementierung für", "No implementation for")))),
                    }
                }
            }
        }
        // uses → Units im Projekt
        for u in uses_names {
            if let Some(p) = find_unit(&u, cx.dir().as_deref(), cx.root.as_deref()) {
                a.includes.push(p);
            }
        }
        a.symbols = top;
        a.occs.sort_by_key(|o| o.span.start);
        a.diags.sort_by_key(|d| d.span.start);
        a
    }

    fn complete(&self, _doc: &Doc, _off: usize, _an: &Analysis, _cx: &Cx) -> Vec<Item> {
        KEYWORDS.iter().map(|k| Item::new(*k, item::KEYWORD)).collect()
    }
}

fn attach_section(top: &mut Vec<Sym>, mut sec: Sym) {
    let end = sec.children.iter().map(|c| c.range.end).max().unwrap_or(sec.sel.end);
    sec.range.end = end.max(sec.sel.end);
    match top.iter_mut().find(|s| s.kind == sym::MODULE) {
        Some(m) => m.children.push(sec),
        None => top.push(sec),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::testutil::*;
    use crate::text::Encoding;

    const UNIT: &str = "unit Geometrie;\n\ninterface\n\nuses SysUtils, Helfer;\n\ntype\n  TForm = class(TObject)\n  private\n    FName: string;\n  public\n    procedure Zeichne(const Farbe: Integer);\n    function Flaeche: Double; virtual; abstract;\n    procedure Fehlt;\n    property Name: string read FName;\n  end;\n\nfunction Summe(A, B: Integer): Integer;\n\nimplementation\n\n{ Kommentar mit begin }\nprocedure TForm.Zeichne(const Farbe: Integer);\nvar\n  i: Integer;\nbegin\n  for i := 0 to Farbe do\n    WriteLn('end');\nend;\n\nfunction Summe(A, B: Integer): Integer;\nvar i: Integer;\nbegin\n  i := A;\n  Result := i + B;\nend;\n\nend.\n";

    #[test]
    fn outline_pairs_and_checks() {
        let (d, a) = analyze(&Pascal, UNIT);
        let n = names(&a);
        for x in ["Geometrie", "interface", "TForm", "FName", "Zeichne", "Flaeche", "Name", "Summe", "implementation", "TForm.Zeichne"] {
            assert!(n.iter().any(|y| y == x), "{x} in {n:?}");
        }
        assert_eq!(codes(&a), vec!["missing-implementation"], "{:?}", a.diags);
        assert!(a.diags[0].message.contains("tform.fehlt"));
        with_cx(|cx| {
            // Deklaration ↔ Implementierung
            let def = core::definition(&Pascal, &d, &a, at(&d, "Zeichne(const") + 1, cx, Encoding::Utf16);
            assert_eq!(def[0]["range"]["start"]["line"], 22, "{def}");
            let def = core::definition(&Pascal, &d, &a, at(&d, "Zeichne(const Farbe: Integer);\nvar") + 1, cx, Encoding::Utf16);
            assert_eq!(def[0]["range"]["start"]["line"], 11);
            // lokale i getrennt
            let r = core::references(&Pascal, &d, &a, at(&d, "i := A") , true, cx, Encoding::Utf16);
            assert_eq!(r.as_array().unwrap().len(), 3, "{r}");
            let r = core::references(&Pascal, &d, &a, at(&d, "Farbe do"), true, cx, Encoding::Utf16);
            assert_eq!(r.as_array().unwrap().len(), 2, "Parameter der Implementierung: {r}");
        });
    }

    #[test]
    fn unbalanced_blocks() {
        let (_, a) = analyze(&Pascal, "program P;\nbegin\n  if x then\n  begin\n    y;\nend.\n");
        assert_eq!(codes(&a), vec!["unclosed-block"]);
        let (_, a) = analyze(&Pascal, "program P;\nbegin\n  try\n  finally\n  end;\n  case x of\n    1: ;\n  end;\n  repeat until x;\nend;\nend.\n");
        assert_eq!(codes(&a), vec!["unmatched-end"]);
        let (_, a) = analyze(&Pascal, "program P;\ntype\n  TR = record\n    case Integer of\n      0: (a: Integer);\n  end;\n  TC = class;\n  TM = class of TObject;\nbegin\n  s := 'it''s end';\n  (* end *)\nend.\n");
        assert!(codes(&a).is_empty(), "{:?}", a.diags);
    }

    #[test]
    fn uses_resolves_units_in_the_project() {
        let dir = std::env::temp_dir().join(format!("pdls-pas-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src").join("Helfer.pas"), "unit Helfer;\ninterface\nfunction Doppelt(X: Integer): Integer;\nimplementation\nfunction Doppelt(X: Integer): Integer;\nbegin\n  Result := X * 2;\nend;\nend.\n").unwrap();
        assert_eq!(find_unit("helfer", None, Some(&dir)), Some(dir.join("src").join("Helfer.pas")));
        let main = dir.join("main.dpr");
        let d = Doc::new(&crate::uri::path_to_uri(&main), 1, "program Main;\nuses Helfer;\nbegin\n  WriteLn(Doppelt(2));\nend.\n".into());
        let opts = core::Options::default();
        let files = core::Files::new(vec![dir.clone()]);
        let cx = Cx { lang: crate::i18n::Lang::En, path: Some(main), root: Some(dir.clone()), opts: &opts, files: &files };
        let a = Pascal.analyze(&d, &cx);
        let def = core::definition(&Pascal, &d, &a, at(&d, "Doppelt(2") + 1, &cx, Encoding::Utf16);
        assert!(def[0]["uri"].as_str().unwrap().ends_with("Helfer.pas"), "{def}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
