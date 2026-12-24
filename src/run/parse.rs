//! Kleine, statische Leser für Projektdateien (#369): JSON mit Kommentaren, der nötige Teil von TOML, XML ohne
//! DTD/Entities. Sie führen nie etwas aus, haben feste Größengrenzen und überspringen Unverständliches.

use std::collections::BTreeMap;
use std::path::Path;

/// Größte Projektdatei, die gelesen wird.
pub const MAX_MANIFEST: u64 = 2 * 1024 * 1024;

/// Textdatei lesen, wenn sie eine normale Datei höchstens `max` groß ist und (Verknüpfungen aufgelöst) in `root` liegt.
pub fn read_in(root: &Path, p: &Path, max: u64) -> Option<String> {
    use std::io::Read;
    let rc = std::fs::canonicalize(root).ok()?;
    let pc = std::fs::canonicalize(p).ok()?;
    if !pc.starts_with(&rc) {
        return None;
    }
    let f = std::fs::File::open(&pc).ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.len() > max {
        return None;
    }
    let mut b = Vec::new();
    f.take(max + 1).read_to_end(&mut b).ok()?;
    if b.len() as u64 > max {
        return None;
    }
    let s = String::from_utf8_lossy(&b).to_string();
    Some(crate::state::strip_bom(&s).to_string())
}

/// JSON mit Kommentaren und Kommas am Ende (VS Code, deno.jsonc) lesen.
pub fn jsonc(text: &str) -> Option<serde_json::Value> {
    serde_json::from_str(&strip_jsonc(text)).ok()
}

fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars().peekable();
    let mut in_str = false;
    while let Some(c) = it.next() {
        if in_str {
            out.push(c);
            match c {
                '\\' => {
                    if let Some(n) = it.next() {
                        out.push(n);
                    }
                }
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            '/' if it.peek() == Some(&'/') => {
                for n in it.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if it.peek() == Some(&'*') => {
                it.next();
                let mut star = false;
                for n in it.by_ref() {
                    if star && n == '/' {
                        break;
                    }
                    star = n == '*';
                }
                out.push(' ');
            }
            '}' | ']' => {
                let t = out.trim_end().len();
                if out[..t].ends_with(',') {
                    out.truncate(t - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// Wert aus TOML, soweit gebraucht.
#[derive(Clone, Debug, PartialEq)]
pub enum Toml {
    Str(String),
    Bool(bool),
    List(Vec<Toml>),
    Table(BTreeMap<String, Toml>),
    /// Zahlen, Daten und alles Übrige als Text.
    Other(String),
}

impl Toml {
    pub fn get(&self, k: &str) -> Option<&Toml> {
        match self {
            Toml::Table(m) => m.get(k),
            _ => None,
        }
    }
    pub fn at(&self, path: &[&str]) -> Option<&Toml> {
        path.iter().try_fold(self, |t, k| t.get(k))
    }
    pub fn str(&self) -> Option<&str> {
        match self {
            Toml::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn list(&self) -> &[Toml] {
        match self {
            Toml::List(v) => v,
            _ => &[],
        }
    }
}

/// TOML lesen: Tabellen, Tabellenlisten, einfache und verschachtelte Werte. Zeilen, die nicht passen, fallen weg.
pub fn toml(text: &str) -> Toml {
    let mut root = Toml::Table(BTreeMap::new());
    let mut path: Vec<String> = Vec::new();
    let mut p = TomlP { s: text.chars().collect(), i: 0, depth: 0 };
    loop {
        p.ws_nl();
        let Some(c) = p.peek() else { break };
        if c == '[' {
            p.i += 1;
            let arr = p.peek() == Some('[');
            if arr {
                p.i += 1;
            }
            let keys = p.key_path();
            p.line();
            let Some(keys) = keys else { continue };
            if arr {
                let Some((last, front)) = keys.split_last() else { continue };
                if let Some(Toml::Table(m)) = table_at(&mut root, front) {
                    match m.entry(last.clone()).or_insert_with(|| Toml::List(Vec::new())) {
                        Toml::List(v) => v.push(Toml::Table(BTreeMap::new())),
                        _ => continue,
                    }
                }
            } else {
                table_at(&mut root, &keys);
            }
            path = keys;
        } else {
            let keys = p.key_path();
            p.sp();
            let v = if p.peek() == Some('=') {
                p.i += 1;
                p.value()
            } else {
                None
            };
            p.line();
            if let (Some(keys), Some(v)) = (keys, v) {
                let mut full = path.clone();
                full.extend(keys);
                let Some((last, front)) = full.split_last() else { continue };
                if let Some(Toml::Table(m)) = table_at(&mut root, front) {
                    m.insert(last.clone(), v);
                }
            }
        }
    }
    root
}

/// Tabelle unter `path` (in einer Tabellenliste die letzte), fehlende anlegen.
fn table_at<'a>(root: &'a mut Toml, path: &[String]) -> Option<&'a mut Toml> {
    let mut t = root;
    for k in path {
        let Toml::Table(m) = t else { return None };
        t = m.entry(k.clone()).or_insert_with(|| Toml::Table(BTreeMap::new()));
        if let Toml::List(v) = t {
            t = v.last_mut()?;
        }
    }
    matches!(t, Toml::Table(_)).then_some(t)
}

struct TomlP {
    s: Vec<char>,
    i: usize,
    depth: u32,
}

impl TomlP {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn sp(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.i += 1;
        }
    }
    /// Rest der Zeile überspringen.
    fn line(&mut self) {
        while let Some(c) = self.peek() {
            self.i += 1;
            if c == '\n' {
                break;
            }
        }
    }
    fn ws_nl(&mut self) {
        while let Some(c) = self.peek() {
            if c == '#' {
                self.line();
            } else if c.is_whitespace() {
                self.i += 1;
            } else {
                break;
            }
        }
    }
    fn key_path(&mut self) -> Option<Vec<String>> {
        let mut v = Vec::new();
        loop {
            self.sp();
            match self.peek()? {
                q @ ('"' | '\'') => v.push(self.string(q)?),
                _ => {
                    let a = self.i;
                    while self.peek().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-') {
                        self.i += 1;
                    }
                    if a == self.i {
                        return None;
                    }
                    v.push(self.s[a..self.i].iter().collect());
                }
            }
            self.sp();
            if self.peek() == Some('.') && v.len() < 16 {
                self.i += 1;
            } else {
                return Some(v);
            }
        }
    }
    fn string(&mut self, q: char) -> Option<String> {
        let long = self.s.get(self.i + 1) == Some(&q) && self.s.get(self.i + 2) == Some(&q);
        self.i += if long { 3 } else { 1 };
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            if c == q && (!long || (self.s.get(self.i + 1) == Some(&q) && self.s.get(self.i + 2) == Some(&q))) {
                self.i += if long { 3 } else { 1 };
                return Some(out);
            }
            if c == '\n' && !long {
                return None;
            }
            self.i += 1;
            if c == '\\' && q == '"' {
                let e = self.peek()?;
                self.i += 1;
                match e {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    'u' | 'U' => {
                        let n = if e == 'u' { 4 } else { 8 };
                        let h: String = self.s.get(self.i..self.i + n)?.iter().collect();
                        self.i += n;
                        out.push(u32::from_str_radix(&h, 16).ok().and_then(char::from_u32)?);
                    }
                    '\n' => {
                        while self.peek().is_some_and(char::is_whitespace) {
                            self.i += 1;
                        }
                    }
                    c => out.push(c),
                }
            } else {
                out.push(c);
            }
        }
    }
    fn value(&mut self) -> Option<Toml> {
        self.sp();
        match self.peek()? {
            q @ ('"' | '\'') => self.string(q).map(Toml::Str),
            '[' => {
                self.enter()?;
                let mut v = Vec::new();
                loop {
                    self.ws_nl();
                    match self.peek()? {
                        ']' => {
                            self.i += 1;
                            self.depth -= 1;
                            return Some(Toml::List(v));
                        }
                        ',' => self.i += 1,
                        _ => v.push(self.value()?),
                    }
                }
            }
            '{' => {
                self.enter()?;
                let mut t = Toml::Table(BTreeMap::new());
                loop {
                    self.ws_nl();
                    match self.peek()? {
                        '}' => {
                            self.i += 1;
                            self.depth -= 1;
                            return Some(t);
                        }
                        ',' => self.i += 1,
                        _ => {
                            let k = self.key_path()?;
                            self.sp();
                            if self.peek()? != '=' {
                                return None;
                            }
                            self.i += 1;
                            let v = self.value()?;
                            let (last, front) = k.split_last()?;
                            if let Some(Toml::Table(m)) = table_at(&mut t, front) {
                                m.insert(last.clone(), v);
                            }
                        }
                    }
                }
            }
            _ => {
                let a = self.i;
                while self.peek().is_some_and(|c| !matches!(c, ',' | ']' | '}' | '#' | '\n')) {
                    self.i += 1;
                }
                let w: String = self.s[a..self.i].iter().collect::<String>().trim().to_string();
                match w.as_str() {
                    "" => None,
                    "true" => Some(Toml::Bool(true)),
                    "false" => Some(Toml::Bool(false)),
                    _ => Some(Toml::Other(w)),
                }
            }
        }
    }
    fn enter(&mut self) -> Option<()> {
        self.i += 1;
        self.depth += 1;
        (self.depth < 32).then_some(())
    }
}

/// Ereignis des XML-Lesers.
#[derive(Clone, Debug, PartialEq)]
pub enum Xml {
    /// Element auf; `empty` = `<x/>` (es folgt kein [`Xml::End`]).
    Start { name: String, attrs: Vec<(String, String)>, empty: bool },
    End(String),
    Text(String),
}

/// XML-Leser für Berichte und Projektdateien: Eine Dokumenttyp-Angabe (`<!DOCTYPE`, eigene Entities) beendet das Lesen
/// mit Fehler; nur die fünf vordefinierten und Zeichen-Entities werden ersetzt; nichts wird nachgeladen.
pub struct XmlReader<'a> {
    s: &'a str,
    i: usize,
    failed: bool,
}

impl<'a> XmlReader<'a> {
    pub fn new(s: &'a str) -> Self {
        XmlReader { s, i: 0, failed: false }
    }
    /// Wurde wegen DTD oder kaputtem Aufbau abgebrochen?
    pub fn failed(&self) -> bool {
        self.failed
    }
    fn fail(&mut self) -> Option<Xml> {
        self.failed = true;
        self.i = self.s.len();
        None
    }
}

impl Iterator for XmlReader<'_> {
    type Item = Xml;
    fn next(&mut self) -> Option<Xml> {
        loop {
            let rest = &self.s[self.i..];
            if rest.is_empty() {
                return None;
            }
            if !rest.starts_with('<') {
                let n = rest.find('<').unwrap_or(rest.len());
                self.i += n;
                return Some(Xml::Text(unescape(&rest[..n])));
            }
            if let Some(r) = rest.strip_prefix("<![CDATA[") {
                let Some(n) = r.find("]]>") else { return self.fail() };
                self.i += 9 + n + 3;
                return Some(Xml::Text(r[..n].to_string()));
            }
            if rest.starts_with("<!--") {
                let Some(n) = rest.find("-->") else { return self.fail() };
                self.i += n + 3;
                continue;
            }
            if rest.starts_with("<?") {
                let Some(n) = rest.find("?>") else { return self.fail() };
                self.i += n + 2;
                continue;
            }
            if rest.starts_with("<!") {
                return self.fail();
            }
            // Ende des Tags außerhalb von Anführungszeichen.
            let mut q = None;
            let mut end = None;
            for (i, c) in rest.char_indices() {
                match (q, c) {
                    (Some(x), c) if c == x => q = None,
                    (None, '"' | '\'') => q = Some(c),
                    (None, '>') => {
                        end = Some(i);
                        break;
                    }
                    _ => {}
                }
            }
            let Some(end) = end else { return self.fail() };
            let body = &rest[1..end];
            self.i += end + 1;
            if let Some(n) = body.strip_prefix('/') {
                return Some(Xml::End(local(n.trim())));
            }
            let (body, empty) = match body.strip_suffix('/') {
                Some(b) => (b, true),
                None => (body, false),
            };
            let n = body.find(char::is_whitespace).unwrap_or(body.len());
            return Some(Xml::Start { name: local(&body[..n]), attrs: attrs(&body[n..]), empty });
        }
    }
}

fn local(n: &str) -> String {
    n.rsplit(':').next().unwrap_or(n).to_string()
}

fn attrs(mut s: &str) -> Vec<(String, String)> {
    let mut v = Vec::new();
    while let Some(eq) = s.find('=') {
        let k = s[..eq].trim();
        let r = s[eq + 1..].trim_start();
        let Some(q) = r.chars().next().filter(|c| matches!(c, '"' | '\'')) else { break };
        let Some(e) = r[1..].find(q) else { break };
        if !k.is_empty() && v.len() < 64 {
            v.push((local(k), unescape(&r[1..1 + e])));
        }
        s = &r[e + 2..];
    }
    v
}

pub fn attr<'a>(a: &'a [(String, String)], k: &str) -> Option<&'a str> {
    a.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
}

fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut r = s;
    while let Some(i) = r.find('&') {
        out.push_str(&r[..i]);
        r = &r[i..];
        let end = r.bytes().take(12).position(|b| b == b';');
        let c = end.and_then(|e| match &r[1..e] {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            n => n.strip_prefix("#x").map(|h| u32::from_str_radix(h, 16)).or_else(|| n.strip_prefix('#').map(str::parse)).and_then(Result::ok).and_then(char::from_u32),
        });
        match (c, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                r = &r[e + 1..];
            }
            _ => {
                out.push('&');
                r = &r[1..];
            }
        }
    }
    out.push_str(r);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonc_strips_comments_and_trailing_commas() {
        let v = jsonc("{ // x\n \"a\": \"http://y/*z*/\", /* b */ \"l\": [1,2,], }").unwrap();
        assert_eq!(v, serde_json::json!({"a": "http://y/*z*/", "l": [1, 2]}));
        assert!(jsonc("{").is_none());
    }

    #[test]
    fn toml_tables_lists_and_strings() {
        let t = toml("[package]\nname = \"x y\" # c\nautobins=false\n[[bin]]\nname='a'\npath = \"src/a.rs\"\n[[bin]]\nname = \"b\"\n[workspace]\nmembers = [\n \"a\", # eins\n 'b/*',\n]\n[tool.poetry.scripts]\nrun = {x.y = 1}\nkaputt\n[z]\nk=\"\"\"l\nm\"\"\"\n");
        assert_eq!(t.at(&["package", "name"]).and_then(Toml::str), Some("x y"));
        assert_eq!(t.at(&["package", "autobins"]), Some(&Toml::Bool(false)));
        let bins: Vec<_> = t.get("bin").unwrap().list().iter().filter_map(|b| b.get("name")?.str()).collect();
        assert_eq!(bins, ["a", "b"]);
        assert_eq!(t.at(&["workspace", "members"]).unwrap().list().len(), 2);
        assert_eq!(t.at(&["tool", "poetry", "scripts", "run", "x", "y"]), Some(&Toml::Other("1".into())));
        assert_eq!(t.at(&["z", "k"]).and_then(Toml::str), Some("l\nm"));
        // Kaputtes endet, ohne zu hängen
        toml("[[[[\n= = =\na = [[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[1");
        toml("a = \"\\u12");
    }

    #[test]
    fn xml_events_entities_and_no_dtd() {
        let ev: Vec<_> = XmlReader::new("<?xml version='1.0'?><a:b x=\"1 &lt; 2 &#65;\" y='>'><!-- c --><c/>t &amp; &foo;<![CDATA[<z>]]></a:b>").collect();
        assert_eq!(ev[0], Xml::Start { name: "b".into(), attrs: vec![("x".into(), "1 < 2 A".into()), ("y".into(), ">".into())], empty: false });
        assert_eq!(ev[1], Xml::Start { name: "c".into(), attrs: vec![], empty: true });
        assert_eq!(ev[2], Xml::Text("t & &foo;".into()));
        assert_eq!(ev[3], Xml::Text("<z>".into()));
        assert_eq!(ev[4], Xml::End("b".into()));
        let mut r = XmlReader::new("<!DOCTYPE x [<!ENTITY a SYSTEM \"file:///c:/x\">]><x>&a;</x>");
        assert!(r.next().is_none() && r.failed());
        let mut r = XmlReader::new("<a><b");
        assert!(r.by_ref().count() == 1 && r.failed());
    }

    #[test]
    fn read_in_stays_inside_and_is_limited() {
        let d = std::env::temp_dir().join(format!("pd-run-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("p")).unwrap();
        std::fs::write(d.join("p").join("a"), "\u{feff}x").unwrap();
        std::fs::write(d.join("b"), "x").unwrap();
        assert_eq!(read_in(&d.join("p"), &d.join("p").join("a"), 10).as_deref(), Some("x"));
        assert_eq!(read_in(&d.join("p"), &d.join("p").join("a"), 2), None);
        assert_eq!(read_in(&d.join("p"), &d.join("p").join("..").join("b"), 10), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
