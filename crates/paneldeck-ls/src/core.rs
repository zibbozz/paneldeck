//! Gemeinsamer Kern aller Sprachen: Ergebnis einer Analyse ([`Analysis`]: Gliederung, Vorkommen von Namen,
//! Diagnosen, eigene Namen) und die Funktionen darauf – Gliederung, Wort-Vervollständigung, Definition und Verweise
//! in der Datei (und in eingebundenen Dateien), Umbenennen in der Datei.

use crate::i18n::Lang;
use crate::text::{Doc, Encoding, Span};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Symbolart (Zahlen wie `SymbolKind` im LSP).
#[allow(dead_code)]
pub mod sym {
    pub const FILE: u32 = 1;
    pub const MODULE: u32 = 2;
    pub const NAMESPACE: u32 = 3;
    pub const PACKAGE: u32 = 4;
    pub const CLASS: u32 = 5;
    pub const METHOD: u32 = 6;
    pub const PROPERTY: u32 = 7;
    pub const FIELD: u32 = 8;
    pub const CONSTRUCTOR: u32 = 9;
    pub const ENUM: u32 = 10;
    pub const INTERFACE: u32 = 11;
    pub const FUNCTION: u32 = 12;
    pub const VARIABLE: u32 = 13;
    pub const CONSTANT: u32 = 14;
    pub const KEY: u32 = 20;
    pub const STRUCT: u32 = 23;
    pub const EVENT: u32 = 24;
}

/// Art eines Vervollständigungs-Eintrags (`CompletionItemKind`).
#[allow(dead_code)]
pub mod item {
    pub const TEXT: u32 = 1;
    pub const METHOD: u32 = 2;
    pub const FUNCTION: u32 = 3;
    pub const FIELD: u32 = 5;
    pub const VARIABLE: u32 = 6;
    pub const CLASS: u32 = 7;
    pub const MODULE: u32 = 9;
    pub const PROPERTY: u32 = 10;
    pub const VALUE: u32 = 12;
    pub const KEYWORD: u32 = 14;
    pub const SNIPPET: u32 = 15;
    pub const FILE: u32 = 17;
    pub const REFERENCE: u32 = 18;
    pub const CONSTANT: u32 = 21;
    pub const EVENT: u32 = 23;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sym {
    pub name: String,
    pub detail: Option<String>,
    pub kind: u32,
    pub range: Span,
    pub sel: Span,
    pub children: Vec<Sym>,
}

impl Sym {
    pub fn new(name: impl Into<String>, kind: u32, range: Span, sel: Span) -> Sym {
        Sym { name: name.into(), detail: None, kind, range, sel, children: Vec::new() }
    }
    pub fn detail(mut self, d: impl Into<String>) -> Sym {
        self.detail = Some(d.into());
        self
    }
}

/// Ein Vorkommen eines Namens. `key` ist normalisiert (Namensraum + Name, bei Sprachen ohne Groß/Klein in
/// Kleinbuchstaben), damit Sprungmarken und Variablen nicht verwechselt werden.
#[derive(Clone, Debug, PartialEq)]
pub struct Occ {
    pub key: String,
    pub span: Span,
    pub def: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error = 1,
    Warning = 2,
    Information = 3,
    Hint = 4,
}

/// Gruppe einer Prüfung: `Check` (Fehler, die das Skript brechen; Standard an) oder `Style` (Stilprüfungen; Standard
/// aus, Einstellung `style`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Check,
    Style,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Diag {
    pub span: Span,
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    pub group: Group,
    pub source: String,
}

impl Diag {
    pub fn check(span: Span, severity: Severity, code: &'static str, message: String) -> Diag {
        Diag { span, severity, code, message, group: Group::Check, source: "paneldeck-ls".into() }
    }
    pub fn style(span: Span, code: &'static str, message: String) -> Diag {
        Diag { span, severity: Severity::Warning, code, message, group: Group::Style, source: "paneldeck-ls".into() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    pub kind: u32,
    pub detail: Option<String>,
    pub doc: Option<String>,
    /// Eingefügter Text, falls anders als `label`.
    pub insert: Option<String>,
    /// `insert` ist ein Snippet (`$1`, `${1:x}`).
    pub snippet: bool,
}

impl Item {
    pub fn new(label: impl Into<String>, kind: u32) -> Item {
        Item { label: label.into(), kind, detail: None, doc: None, insert: None, snippet: false }
    }
    pub fn detail(mut self, d: impl Into<String>) -> Item {
        self.detail = Some(d.into());
        self
    }
    pub fn doc(mut self, d: impl Into<String>) -> Item {
        self.doc = Some(d.into());
        self
    }
    pub fn snippet(mut self, s: impl Into<String>) -> Item {
        self.insert = Some(s.into());
        self.snippet = true;
        self
    }
}

/// Ergebnis der Analyse eines Dokuments.
#[derive(Clone, Debug, Default)]
pub struct Analysis {
    pub symbols: Vec<Sym>,
    pub occs: Vec<Occ>,
    pub diags: Vec<Diag>,
    /// Eigene Namen für die Vervollständigung (Variablen, Funktionen, Sprungmarken …).
    pub items: Vec<Item>,
    /// Eingebundene Dateien (`#include`, `include`, `uses` …), schon aufgelöst und geprüft.
    pub includes: Vec<PathBuf>,
    /// Beschreibung je Schlüssel einer Definition (für den Hover, z. B. die Kopfzeile einer Funktion).
    pub def_detail: HashMap<String, String>,
    /// Paare (Deklaration, Implementierung), z. B. Methoden in Pascal: Definition springt jeweils zum anderen Teil.
    pub pairs: Vec<(Span, Span)>,
}

impl Analysis {
    pub fn occ_at(&self, off: usize) -> Option<&Occ> {
        self.occs.iter().find(|o| o.span.start <= off && off <= o.span.end && o.span.end > o.span.start)
    }
    pub fn defs<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a Occ> + 'a {
        self.occs.iter().filter(move |o| o.def && o.key == key)
    }
    pub fn add(&mut self, key: String, span: Span, def: bool) {
        self.occs.push(Occ { key, span, def });
    }
}

/// Schalter aus `initializationOptions` (Paneldeck setzt sie).
#[derive(Clone, Debug)]
pub struct Options {
    /// Stilprüfungen (Standard aus).
    pub style: bool,
    /// Prüfungen überhaupt (Standard an).
    pub checks: bool,
    /// Ordner der AutoIt-Installation (sonst Standardorte).
    pub autoit_dir: Option<PathBuf>,
    /// Umgebungsvariablen für die Vervollständigung von `%VAR%` (Batch); nur Namen.
    pub env_names: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options { style: false, checks: true, autoit_dir: None, env_names: Vec::new() }
    }
}

impl Options {
    pub fn from_value(v: &Value) -> Options {
        let d = Options::default();
        Options {
            style: v["style"].as_bool().unwrap_or(d.style),
            checks: v["checks"].as_bool().unwrap_or(d.checks),
            autoit_dir: v["autoit_dir"].as_str().map(PathBuf::from).filter(|p| p.is_absolute()),
            env_names: std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).filter(|k| !k.starts_with("PANELDECK_")).collect(),
        }
    }
}

/// Liest Dateien des Projekts (für `#include`, `uses` …): nur unterhalb der erlaubten Ordner (Projektwurzel und z. B.
/// der AutoIt-Installation), nur normale Dateien bis 2 MB, mit Zwischenspeicher nach Änderungszeit.
#[derive(Default)]
pub struct Files {
    pub allowed: Vec<PathBuf>,
    cache: Mutex<HashMap<PathBuf, (std::time::SystemTime, Arc<Doc>)>>,
}

pub const MAX_INCLUDE_BYTES: u64 = 2 * 1024 * 1024;

impl Files {
    pub fn new(allowed: Vec<PathBuf>) -> Files {
        Files { allowed: allowed.into_iter().map(|p| crate::uri::normalize(&p)).collect(), cache: Mutex::new(HashMap::new()) }
    }

    /// Darf diese Datei gelesen werden? Bereinigt (`..`), unterhalb eines erlaubten Ordners, kein Netzwerkpfad.
    pub fn permitted(&self, p: &Path) -> Option<PathBuf> {
        let n = crate::uri::normalize(p);
        let s = n.to_string_lossy();
        if s.starts_with("\\\\") || s.starts_with("//") || !n.is_absolute() {
            return None;
        }
        let low = |p: &Path| {
            let s = p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_string();
            if cfg!(windows) { s.to_lowercase() } else { s }
        };
        let ns = low(&n);
        self.allowed.iter().any(|a| {
            let a = low(a);
            ns.starts_with(&format!("{a}\\"))
        })
        .then_some(n)
    }

    pub fn read(&self, p: &Path) -> Option<Arc<Doc>> {
        let p = self.permitted(p)?;
        let meta = std::fs::metadata(&p).ok()?;
        if !meta.is_file() || meta.len() > MAX_INCLUDE_BYTES {
            return None;
        }
        let mtime = meta.modified().ok()?;
        if let Some((t, d)) = self.cache.lock().ok()?.get(&p)
            && *t == mtime
        {
            return Some(d.clone());
        }
        let bytes = std::fs::read(&p).ok()?;
        let text = String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().iter().map(|&b| b as char).collect());
        let d = Arc::new(Doc::new(&crate::uri::path_to_uri(&p), 0, text));
        self.cache.lock().ok()?.insert(p, (mtime, d.clone()));
        Some(d)
    }
}

/// Umgebung einer Anfrage.
pub struct Cx<'a> {
    pub lang: Lang,
    pub path: Option<PathBuf>,
    pub root: Option<PathBuf>,
    pub opts: &'a Options,
    pub files: &'a Files,
}

impl Cx<'_> {
    pub fn t(&self, de: &str, en: &str) -> String {
        self.lang.t(de, en).to_string()
    }
    pub fn dir(&self) -> Option<PathBuf> {
        self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf)
    }
}

/// Eine Sprache von `paneldeck-ls`.
pub trait Language: Send + Sync {
    fn id(&self) -> &'static str;
    /// Groß-/Kleinschreibung egal (Batch, INI, VB, Pascal, AutoIt, Inno Setup).
    fn case_insensitive(&self) -> bool {
        true
    }
    fn is_word(&self, c: char) -> bool {
        crate::text::ident_char(c)
    }
    fn analyze(&self, doc: &Doc, cx: &Cx) -> Analysis;
    /// Einträge der Sprache an dieser Stelle (eingebaute Befehle, Funktionen …); Kern ergänzt eigene Namen und Wörter.
    fn complete(&self, _doc: &Doc, _off: usize, _an: &Analysis, _cx: &Cx) -> Vec<Item> {
        Vec::new()
    }
    /// Nur die Einträge der Sprache, ohne eigene Namen/Wörter (z. B. in `[Setup]` nur Direktiven).
    fn exclusive(&self, _doc: &Doc, _off: usize) -> bool {
        false
    }
    fn hover(&self, _doc: &Doc, _off: usize, _an: &Analysis, _cx: &Cx) -> Option<String> {
        None
    }
    fn signature(&self, _doc: &Doc, _off: usize, _cx: &Cx) -> Option<Value> {
        None
    }
    /// Ganzes Dokument formatiert (der Kern macht daraus minimale Änderungen).
    fn format(&self, _doc: &Doc, _cx: &Cx) -> Option<String> {
        None
    }
    /// Code-Lens-Einträge (Bereich, Titel, Befehl, Argumente).
    fn lenses(&self, _doc: &Doc, _an: &Analysis, _cx: &Cx) -> Vec<(Span, String, String, Value)> {
        Vec::new()
    }
    fn triggers(&self) -> &'static [&'static str] {
        &[]
    }
    fn signature_triggers(&self) -> &'static [&'static str] {
        &[]
    }
    /// Gültiger neuer Name beim Umbenennen (für einen Schlüssel).
    fn valid_name(&self, _key: &str, name: &str) -> bool {
        !name.is_empty() && name.chars().all(|c| self.is_word(c))
    }
    /// Teil des Schlüssels, der im Text steht (ohne Namensraum), falls abweichend.
    fn supports_format(&self) -> bool {
        false
    }
}

/// Normalisierter Schlüssel `ns:name`.
pub fn key(ns: &str, name: &str, ci: bool) -> String {
    if ci { format!("{ns}:{}", name.to_lowercase()) } else { format!("{ns}:{name}") }
}

/// Hierarchische Gliederung als `DocumentSymbol[]`.
pub fn symbols_json(doc: &Doc, syms: &[Sym], enc: Encoding) -> Value {
    Value::Array(
        syms.iter()
            .map(|s| {
                let mut v = json!({"name": if s.name.is_empty() { " ".to_string() } else { s.name.clone() }, "kind": s.kind, "range": doc.range_json(s.range, enc), "selectionRange": doc.range_json(s.sel, enc)});
                if let Some(d) = &s.detail {
                    v["detail"] = json!(d);
                }
                if !s.children.is_empty() {
                    v["children"] = symbols_json(doc, &s.children, enc);
                }
                v
            })
            .collect(),
    )
}

/// Analysen eingebundener Dateien (rekursiv, höchstens 8 tief und 64 Dateien), ohne die Datei selbst.
pub fn included(lang: &dyn Language, an: &Analysis, cx: &Cx, self_path: Option<&Path>) -> Vec<(Arc<Doc>, Analysis)> {
    let mut seen: HashSet<PathBuf> = self_path.map(|p| crate::uri::normalize(p)).into_iter().collect();
    let mut out = Vec::new();
    let mut todo: Vec<(PathBuf, usize)> = an.includes.iter().map(|p| (p.clone(), 1)).collect();
    while let Some((p, depth)) = todo.pop() {
        if out.len() >= 64 || depth > 8 || !seen.insert(crate::uri::normalize(&p)) {
            continue;
        }
        let Some(d) = cx.files.read(&p) else { continue };
        let sub = Cx { lang: cx.lang, path: Some(p.clone()), root: cx.root.clone(), opts: cx.opts, files: cx.files };
        let a = lang.analyze(&d, &sub);
        todo.extend(a.includes.iter().map(|q| (q.clone(), depth + 1)));
        out.push((d, a));
    }
    out
}

pub fn location(doc: &Doc, sp: Span, enc: Encoding) -> Value {
    json!({"uri": doc.uri, "range": doc.range_json(sp, enc)})
}

/// Definition: Vorkommen unter dem Cursor → Definitionen in der Datei, sonst in eingebundenen Dateien.
pub fn definition(lang: &dyn Language, doc: &Doc, an: &Analysis, off: usize, cx: &Cx, enc: Encoding) -> Value {
    for (d, i) in &an.pairs {
        if d.contains(off) {
            return json!([location(doc, *i, enc)]);
        }
        if i.contains(off) {
            return json!([location(doc, *d, enc)]);
        }
    }
    let Some(o) = an.occ_at(off) else { return Value::Null };
    let local: Vec<Value> = an.defs(&o.key).map(|d| location(doc, d.span, enc)).collect();
    if !local.is_empty() {
        return Value::Array(local);
    }
    let mut v = Vec::new();
    for (d, a) in included(lang, an, cx, cx.path.as_deref()) {
        v.extend(a.defs(&o.key).map(|x| location(&d, x.span, enc)));
    }
    if v.is_empty() { Value::Null } else { Value::Array(v) }
}

/// Verweise: alle Vorkommen des Schlüssels in der Datei und den eingebundenen Dateien.
pub fn references(lang: &dyn Language, doc: &Doc, an: &Analysis, off: usize, with_decl: bool, cx: &Cx, enc: Encoding) -> Value {
    let Some(o) = an.occ_at(off) else { return Value::Null };
    let k = o.key.clone();
    let mut v: Vec<Value> = an.occs.iter().filter(|x| x.key == k && (with_decl || !x.def)).map(|x| location(doc, x.span, enc)).collect();
    for (d, a) in included(lang, an, cx, cx.path.as_deref()) {
        v.extend(a.occs.iter().filter(|x| x.key == k && (with_decl || !x.def)).map(|x| location(&d, x.span, enc)));
    }
    Value::Array(v)
}

/// Umbenennen nur, wenn der Name in dieser Datei definiert ist (Änderungen nur in dieser Datei).
pub fn prepare_rename(doc: &Doc, an: &Analysis, off: usize, enc: Encoding) -> Value {
    match an.occ_at(off) {
        Some(o) if an.defs(&o.key).next().is_some() => json!({"range": doc.range_json(o.span, enc), "placeholder": &doc.text[o.span.start..o.span.end]}),
        _ => Value::Null,
    }
}

pub fn rename(lang: &dyn Language, doc: &Doc, an: &Analysis, off: usize, new: &str, enc: Encoding) -> Result<Value, String> {
    let o = an.occ_at(off).ok_or("no symbol here")?;
    if an.defs(&o.key).next().is_none() {
        return Err("only names defined in this file can be renamed".into());
    }
    if !lang.valid_name(&o.key, new) {
        return Err(format!("invalid name: {new}"));
    }
    let edits: Vec<Value> = an.occs.iter().filter(|x| x.key == o.key).map(|x| json!({"range": doc.range_json(x.span, enc), "newText": new})).collect();
    let mut changes = serde_json::Map::new();
    changes.insert(doc.uri.clone(), Value::Array(edits));
    Ok(json!({"changes": changes}))
}

/// Vervollständigung: Einträge der Sprache, eigene Namen (auch aus eingebundenen Dateien), dann Wörter der Datei.
/// Gefiltert nach dem Wortanfang vor dem Cursor (ohne Groß/Klein), ohne Doppelte, höchstens 500.
pub fn completion(lang: &dyn Language, doc: &Doc, an: &Analysis, off: usize, cx: &Cx) -> Vec<Item> {
    let wstart = doc.prefix(off).char_indices().rev().take_while(|(_, c)| lang.is_word(*c)).last().map(|(i, _)| i);
    let pre = wstart.map(|i| doc.prefix(off)[i..].to_string()).unwrap_or_default().to_lowercase();
    let mut out: Vec<Item> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |it: Item, out: &mut Vec<Item>| {
        let k = it.label.to_lowercase();
        let filter = it.label.trim_start_matches(['%', '!', '$', '@', '#', '{', ':']).to_lowercase();
        if (pre.is_empty() || filter.starts_with(&pre) || k.starts_with(&pre)) && seen.insert(k) && out.len() < 500 {
            out.push(it);
        }
    };
    for it in lang.complete(doc, off, an, cx) {
        push(it, &mut out);
    }
    if lang.exclusive(doc, off) {
        return out;
    }
    for it in an.items.iter().cloned() {
        push(it, &mut out);
    }
    for (_, a) in included(lang, an, cx, cx.path.as_deref()) {
        for it in a.items {
            push(it, &mut out);
        }
    }
    // Wörter der Datei (ohne das Wort unter dem Cursor).
    let cur = doc.word_at(off, &|c| lang.is_word(c));
    let mut words: BTreeMap<String, String> = BTreeMap::new();
    let mut start = None;
    for (i, c) in doc.text.char_indices().chain(std::iter::once((doc.text.len(), ' '))) {
        if lang.is_word(c) && i < doc.text.len() {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            let w = &doc.text[s..i];
            if w.chars().count() >= 3 && !w.chars().all(|c| c.is_ascii_digit()) && cur.is_none_or(|c| c.start != s) {
                words.entry(w.to_lowercase()).or_insert_with(|| w.to_string());
            }
        }
    }
    for w in words.into_values() {
        push(Item::new(w, item::TEXT), &mut out);
    }
    out
}

pub fn items_json(items: &[Item]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|i| {
                let mut v = json!({"label": i.label, "kind": i.kind});
                if let Some(d) = &i.detail {
                    v["detail"] = json!(d);
                }
                if let Some(d) = &i.doc {
                    v["documentation"] = json!({"kind": "markdown", "value": d});
                }
                if let Some(t) = &i.insert {
                    v["insertText"] = json!(t);
                    if i.snippet {
                        v["insertTextFormat"] = json!(2);
                    }
                }
                v
            })
            .collect(),
    )
}

pub fn diags_json(doc: &Doc, diags: &[Diag], opts: &Options, enc: Encoding) -> Value {
    Value::Array(
        diags
            .iter()
            .filter(|d| match d.group {
                Group::Check => opts.checks,
                Group::Style => opts.style,
            })
            .map(|d| json!({"range": doc.range_json(d.span, enc), "severity": d.severity as u8, "code": d.code, "source": d.source, "message": d.message}))
            .collect(),
    )
}

/// Minimale Änderungen zwischen altem und neuem Text (zeilenweise, Myers über `similar`).
pub fn text_edits(doc: &Doc, new: &str, enc: Encoding) -> Value {
    let old = &doc.text;
    if old == new {
        return json!([]);
    }
    let diff = similar::TextDiff::configure().algorithm(similar::Algorithm::Myers).diff_lines(old.as_str(), new);
    let mut edits = Vec::new();
    let mut old_off = 0usize;
    let mut pending: Option<(usize, usize, String)> = None;
    for op in diff.iter_all_changes() {
        let len = op.value().len();
        match op.tag() {
            similar::ChangeTag::Equal => {
                if let Some((s, e, t)) = pending.take() {
                    edits.push(json!({"range": doc.range_json(Span::new(s, e), enc), "newText": t}));
                }
                old_off += len;
            }
            similar::ChangeTag::Delete => {
                let p = pending.get_or_insert((old_off, old_off, String::new()));
                p.1 = old_off + len;
                old_off += len;
            }
            similar::ChangeTag::Insert => {
                let p = pending.get_or_insert((old_off, old_off, String::new()));
                p.2.push_str(op.value());
            }
        }
    }
    if let Some((s, e, t)) = pending.take() {
        edits.push(json!({"range": doc.range_json(Span::new(s, e), enc), "newText": t}));
    }
    Value::Array(edits)
}

/// Ganz einfache Zerlegung einer Zeile in Bereiche außerhalb von Zeichenketten und Kommentaren: liefert die Zeile mit
/// Zeichenketten/Kommentaren durch Leerzeichen ersetzt (gleiche Byte-Längen, damit Versätze stimmen).
pub fn mask(line: &str, quotes: &[char], comment: &dyn Fn(&str, usize) -> bool, doubled_quote_escapes: bool) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_q: Option<char> = None;
    let b = line.as_bytes();
    let mut i = 0;
    while i < line.len() {
        let c = line[i..].chars().next().unwrap();
        let w = c.len_utf8();
        match in_q {
            Some(q) => {
                if c == q {
                    if doubled_quote_escapes && line[i + w..].starts_with(q) {
                        out.push_str("  ");
                        i += 2 * w;
                        continue;
                    }
                    in_q = None;
                    out.push(c);
                } else {
                    out.extend(std::iter::repeat_n(' ', w));
                }
            }
            None => {
                if comment(line, i) {
                    out.extend(std::iter::repeat_n(' ', line.len() - i));
                    return out;
                }
                if quotes.contains(&c) {
                    in_q = Some(c);
                }
                out.push(c);
            }
        }
        let _ = b;
        i += w;
    }
    out
}

/// Bezeichner einer (maskierten) Zeile mit Versatz.
pub fn idents<'a>(line: &'a str, is_word: &dyn Fn(char) -> bool) -> Vec<(usize, &'a str)> {
    let mut v = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices().chain(std::iter::once((line.len(), ' '))) {
        if i < line.len() && is_word(c) {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            v.push((s, &line[s..i]));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_are_minimal_line_changes() {
        let d = Doc::new("u", 1, "a\nb\nc\nd\n".into());
        let e = text_edits(&d, "a\nB\nc\nd\nx\n", Encoding::Utf16);
        assert_eq!(e.as_array().unwrap().len(), 2);
        assert_eq!(e[0]["range"]["start"], json!({"line": 1, "character": 0}));
        assert_eq!(e[0]["newText"], "B\n");
        assert_eq!(e[1]["range"]["start"], json!({"line": 4, "character": 0}));
        assert_eq!(e[1]["newText"], "x\n");
        assert_eq!(text_edits(&d, &d.text.clone(), Encoding::Utf16), json!([]));
    }

    #[test]
    fn masking_keeps_offsets() {
        let m = mask("x = \"a;b\" ; c", &['"'], &|l, i| l[i..].starts_with(';'), true);
        assert_eq!(m.len(), "x = \"a;b\" ; c".len());
        assert_eq!(m, "x = \"   \"    ");
        let m = mask("a \"x\"\"y\" b", &['"'], &|_, _| false, true);
        assert_eq!(m, "a \"    \" b");
        assert_eq!(idents("ab  c_d", &crate::text::ident_char), vec![(0, "ab"), (4, "c_d")]);
    }

    #[test]
    fn files_stay_below_the_allowed_folders() {
        let f = Files::new(vec![PathBuf::from(if cfg!(windows) { r"C:\proj" } else { "/proj" })]);
        let inside = if cfg!(windows) { r"C:\Proj\sub\..\a.au3" } else { "/proj/sub/../a.au3" };
        let outside = if cfg!(windows) { r"C:\proj\..\other\a.au3" } else { "/proj/../other/a.au3" };
        assert!(f.permitted(Path::new(inside)).is_some());
        assert!(f.permitted(Path::new(outside)).is_none());
        assert!(f.permitted(Path::new(r"\\server\share\a")).is_none());
        assert!(f.permitted(Path::new("rel/a")).is_none());
    }
}
