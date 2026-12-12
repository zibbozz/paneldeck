//! Markdown → HTML (#526, 3.11.0): eine statische Einzelseite, die ohne Internet funktioniert.
//!
//! Die Seite entsteht aus dem AST ([`Doc`]): jeder Text wird maskiert, es gibt **kein JavaScript** und eine strenge
//! Sicherheitsregel (`Content-Security-Policy: default-src 'none'`; Bilder nur als `data:`, Stile nur eingebettet). Lokale
//! Bilder werden als `data:`-Adresse eingebettet (mit Größengrenzen), Bilder aus dem Internet nie geladen (Platzhalter mit Link).
//! Formeln und Diagramme: als SVG, wenn der Aufrufer sie zeichnen kann ([`HtmlOpts::svg`]), sonst als Quelltext.
//!
//! HTML aus dem Quelltext (Roh-HTML) wird wie bei GitHub übernommen, aber nur nach einer Whitelist: zuerst die GFM-Regel
//! „Disallowed Raw HTML“ ([`tagfilter`]), dann bereinigt ammonia den ganzen Seiteninhalt ([`sanitize`]) – keine Skripte,
//! keine Ereignis-Attribute, keine Formulare/Rahmen/Einbettungen, Links nur `http(s)`/`mailto`/Anker/relativ, Bilder nur
//! eingebettet (`data:`), Stile nur die eigenen. Vertrauenswürdige Teile (SVG, eingebettete Bilder) stehen währenddessen als
//! Platzhalter mit Zufallsanteil im Text und werden erst danach eingesetzt.

use super::parse::{Align, AlertKind, Block, Doc, Footnote, Inline, ListItem, inline_text, is_safe_url, slug, unique_slugs};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Größtes einzelnes Bild, das eingebettet wird (Bytes).
pub const MAX_IMAGE_BYTES: u64 = 10 << 20;
/// Höchstens so viele Bytes Bilder je Seite.
pub const MAX_IMAGES_TOTAL: u64 = 50 << 20;

/// Einstellungen des Exports.
pub struct HtmlOpts<'a> {
    /// Titel der Seite (`<title>`).
    pub title: String,
    /// Ordner der Markdown-Datei (für relative Bildpfade); `None` = keine lokalen Bilder.
    pub base: Option<&'a Path>,
    /// Formel (`true` = abgesetzt) bzw. Mermaid-Diagramm als SVG-Text; `None` = als Quelltext ausgeben.
    pub svg: Option<&'a dyn Fn(SvgKind, &str) -> Option<String>>,
}

/// Was als SVG gezeichnet werden soll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvgKind {
    MathInline,
    MathDisplay,
    Mermaid,
}

/// Text für HTML maskieren (auch für Attribute).
pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

const CSS: &str = "\
:root{color-scheme:light dark;--fg:#1f2328;--bg:#fff;--dim:#59636e;--line:#d1d9e0;--code:#f6f8fa;--link:#0969da}
@media (prefers-color-scheme:dark){:root{--fg:#f0f6fc;--bg:#0d1117;--dim:#9198a1;--line:#3d444d;--code:#151b23;--link:#4493f8}}
body{margin:0;background:var(--bg);color:var(--fg);font:16px/1.6 -apple-system,'Segoe UI',Helvetica,Arial,sans-serif}
main{max-width:880px;margin:0 auto;padding:32px 24px}
h1,h2{border-bottom:1px solid var(--line);padding-bottom:.3em}
a{color:var(--link)}
code,pre{font-family:ui-monospace,Consolas,'Cascadia Mono',monospace;font-size:.9em}
code{background:var(--code);padding:.15em .35em;border-radius:5px}
pre{background:var(--code);padding:12px 14px;border-radius:6px;overflow:auto}
pre code{background:none;padding:0}
.chip{display:inline-block;width:.75em;height:.75em;margin-left:.35em;border-radius:50%;vertical-align:middle;border:1px solid #8886}
blockquote{margin:0;padding:0 1em;color:var(--dim);border-left:.25em solid var(--line)}
table{border-collapse:collapse;display:block;overflow:auto}
th,td{border:1px solid var(--line);padding:6px 12px}
img{max-width:100%}
.pd-dk{display:none}
@media (prefers-color-scheme:dark){.pd-lt{display:none}.pd-dk{display:inline}}
ul.tasks{list-style:none;padding-left:1.2em}
.alert{padding:.5em 1em;border-left:.25em solid;margin:1em 0}
.alert>.t{font-weight:600}
.note{border-color:#2f81f7}.note>.t{color:#2f81f7}
.tip{border-color:#3fb950}.tip>.t{color:#3fb950}
.important{border-color:#a371f7}.important>.t{color:#a371f7}
.warning{border-color:#d29922}.warning>.t{color:#d29922}
.caution{border-color:#f85149}.caution>.t{color:#f85149}
.ph{display:inline-block;border:1px dashed var(--line);padding:4px 8px;color:var(--dim)}
.math-d,.mermaid{text-align:center;margin:1em 0;overflow:auto}
.mermaid svg{background:#fff;border-radius:6px;padding:8px;max-width:100%;height:auto}
.fn{font-size:.9em;color:var(--dim)}
";

/// Sicherheitsregel der Seite: nichts nachladen, keine Skripte, keine Formulare.
pub const CSP: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";

struct W<'a> {
    o: String,
    opts: &'a HtmlOpts<'a>,
    slugs: Vec<String>,
    next_slug: usize,
    images_total: u64,
    /// Vertrauenswürdige Stücke (SVG, eingebettete Bilder); im Text bis nach dem Bereinigen nur als Platzhalter.
    keep: Vec<String>,
    /// Zufallsanteil der Platzhalter (je Export neu, damit der Quelltext keinen nachbauen kann).
    nonce: String,
}

/// Ganze Seite erzeugen.
pub fn export(doc: &Doc, opts: &HtmlOpts) -> String {
    let titles: Vec<String> = doc.blocks.iter().filter_map(|b| if let Block::Heading { inlines, .. } = b { Some(inline_text(inlines)) } else { None }).collect();
    let nonce = {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        format!("pdkeep{:016x}{:016x}n", h.finish(), std::collections::hash_map::RandomState::new().build_hasher().finish())
    };
    let mut w = W { o: String::new(), opts, slugs: unique_slugs(titles.iter().map(String::as_str)), next_slug: 0, images_total: 0, keep: Vec::new(), nonce };
    w.blocks(&doc.blocks, true);
    let body = sanitize(&w.o, opts.base, w.images_total);
    let body = w.restore(body);
    let mut o = String::with_capacity(body.len() + CSS.len() + 512);
    o.push_str("<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n");
    o.push_str(&format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\">\n"));
    o.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<meta name=\"referrer\" content=\"no-referrer\">\n");
    o.push_str(&format!("<title>{}</title>\n<style>\n{CSS}</style>\n</head>\n<body>\n<main>\n", esc(&opts.title)));
    o.push_str(&body);
    o.push_str("</main>\n</body>\n</html>\n");
    o
}

impl W<'_> {
    /// Vertrauenswürdiges HTML vormerken und an seiner Stelle einen Platzhalter schreiben.
    fn keep(&mut self, html: String) {
        self.o.push_str(&format!("{}{}z", self.nonce, self.keep.len()));
        self.keep.push(html);
    }

    /// Platzhalter nach dem Bereinigen durch die vorgemerkten Stücke ersetzen.
    fn restore(&mut self, mut body: String) -> String {
        for (i, html) in std::mem::take(&mut self.keep).into_iter().enumerate() {
            let token = format!("{}{i}z", self.nonce);
            if let Some(p) = body.find(&token) {
                body.replace_range(p..p + token.len(), &html);
            }
        }
        body
    }

    fn blocks(&mut self, list: &[Block], top: bool) {
        for b in list {
            self.block(b, top);
        }
    }

    fn block(&mut self, b: &Block, top: bool) {
        match b {
            Block::Heading { level, inlines } => {
                let l = (*level).clamp(1, 6);
                let id = if top {
                    let s = self.slugs.get(self.next_slug).cloned().unwrap_or_else(|| slug(&inline_text(inlines)));
                    self.next_slug += 1;
                    s
                } else {
                    slug(&inline_text(inlines))
                };
                self.o.push_str(&format!("<h{l} id=\"{}\">", esc(&id)));
                self.inlines(inlines);
                self.o.push_str(&format!("</h{l}>\n"));
            }
            Block::Paragraph(inl) => {
                self.o.push_str("<p>");
                self.inlines(inl);
                self.o.push_str("</p>\n");
            }
            Block::CodeBlock { lang, code } => {
                let word: String = lang.split(|c: char| c.is_whitespace() || c == ',' || c == '{').next().unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '#')).collect();
                if word.is_empty() {
                    self.o.push_str("<pre><code>");
                } else {
                    self.o.push_str(&format!("<pre><code class=\"language-{}\">", esc(&word)));
                }
                self.o.push_str(&esc(code));
                self.o.push_str("</code></pre>\n");
            }
            Block::List { ordered, start, items } => self.list(*ordered, *start, items),
            Block::Quote(inner) => {
                self.o.push_str("<blockquote>\n");
                self.blocks(inner, false);
                self.o.push_str("</blockquote>\n");
            }
            Block::Table { align, header, rows } => {
                self.o.push_str("<table>\n<thead><tr>");
                for (i, c) in header.iter().enumerate() {
                    self.o.push_str(&format!("<th{}>", align_attr(align.get(i).copied())));
                    self.inlines(c);
                    self.o.push_str("</th>");
                }
                self.o.push_str("</tr></thead>\n<tbody>\n");
                for r in rows {
                    self.o.push_str("<tr>");
                    for (i, c) in r.iter().enumerate() {
                        self.o.push_str(&format!("<td{}>", align_attr(align.get(i).copied())));
                        self.inlines(c);
                        self.o.push_str("</td>");
                    }
                    self.o.push_str("</tr>\n");
                }
                self.o.push_str("</tbody>\n</table>\n");
            }
            Block::Rule => self.o.push_str("<hr>\n"),
            Block::Alert { kind, blocks } => {
                self.o.push_str(&format!("<div class=\"alert {}\"><p class=\"t\">{}</p>\n", kind.id(), esc(alert_title(*kind))));
                self.blocks(blocks, false);
                self.o.push_str("</div>\n");
            }
            Block::Math(tex) => match self.svg(SvgKind::MathDisplay, tex) {
                Some(svg) => {
                    self.o.push_str(&format!("<div class=\"math-d\" title=\"{}\">", esc(tex)));
                    self.keep(svg);
                    self.o.push_str("</div>\n");
                }
                None => self.o.push_str(&format!("<pre><code class=\"language-math\">{}</code></pre>\n", esc(tex))),
            },
            Block::Mermaid(src) => match self.svg(SvgKind::Mermaid, src) {
                Some(svg) => {
                    self.o.push_str("<div class=\"mermaid\">");
                    self.keep(svg);
                    self.o.push_str("</div>\n");
                }
                None => self.o.push_str(&format!("<pre><code class=\"language-mermaid\">{}</code></pre>\n", esc(src))),
            },
            // Roh-HTML: erst Tag-Filter, dann bereinigt [`sanitize`] die ganze Seite.
            Block::Html(h) => {
                self.o.push_str(&tagfilter(h));
                self.o.push('\n');
            }
            Block::Footnotes(notes) => self.footnotes(notes),
        }
    }

    /// Formel bzw. Diagramm als eingebettetes Bild (Security-Review 3.11.0 N4): nie als SVG im Seitentext, sondern als
    /// `<img src="data:image/svg+xml;base64,…">` – so führt der Browser darin nie Skripte oder Ereignisse aus und lädt
    /// nichts nach, auch wenn die Textprüfung [`svg_is_inert`] etwas übersieht.
    fn svg(&self, kind: SvgKind, src: &str) -> Option<String> {
        let f = self.opts.svg?;
        f(kind, src).filter(|s| svg_is_inert(s)).map(|s| svg_img(&s, if kind == SvgKind::Mermaid { "Mermaid" } else { src }))
    }

    fn list(&mut self, ordered: bool, start: u64, items: &[ListItem]) {
        let tasks = items.iter().any(|i| i.task.is_some());
        let cls = if tasks { " class=\"tasks\"" } else { "" };
        if ordered {
            if start == 1 {
                self.o.push_str(&format!("<ol{cls}>\n"));
            } else {
                self.o.push_str(&format!("<ol{cls} start=\"{start}\">\n"));
            }
        } else {
            self.o.push_str(&format!("<ul{cls}>\n"));
        }
        for it in items {
            self.o.push_str("<li>");
            if let Some(done) = it.task {
                self.o.push_str(if done { "<input type=\"checkbox\" checked disabled> " } else { "<input type=\"checkbox\" disabled> " });
            }
            // Enge Listen: ein einzelner Absatz ohne <p>.
            match it.blocks.as_slice() {
                [Block::Paragraph(inl)] => self.inlines(inl),
                bs => {
                    self.o.push('\n');
                    self.blocks(bs, false);
                }
            }
            self.o.push_str("</li>\n");
        }
        self.o.push_str(if ordered { "</ol>\n" } else { "</ul>\n" });
    }

    fn footnotes(&mut self, notes: &[Footnote]) {
        self.o.push_str("<section class=\"fn\">\n<hr>\n<ol>\n");
        for n in notes {
            self.o.push_str(&format!("<li id=\"fn-{}\">", esc(&slug(&n.label))));
            match n.blocks.as_slice() {
                [Block::Paragraph(inl)] => self.inlines(inl),
                bs => self.blocks(bs, false),
            }
            self.o.push_str(&format!(" <a href=\"#fnref-{}\">↩</a></li>\n", esc(&slug(&n.label))));
        }
        self.o.push_str("</ol>\n</section>\n");
    }

    fn inlines(&mut self, list: &[Inline]) {
        for i in list {
            self.inline(i);
        }
    }

    fn inline(&mut self, i: &Inline) {
        match i {
            Inline::Text(t) => self.o.push_str(&esc(t)),
            Inline::Bold(c) => self.wrap("strong", c),
            Inline::Italic(c) => self.wrap("em", c),
            Inline::Strike(c) => self.wrap("del", c),
            Inline::Code(c) => match super::gfm::color_chip(c) {
                // Farb-Chip wie bei GitHub.
                Some([r, g, b]) => self.o.push_str(&format!("<code>{}<span class=\"chip\" style=\"background:rgb({r},{g},{b})\"></span></code>", esc(c))),
                None => self.o.push_str(&format!("<code>{}</code>", esc(c))),
            },
            Inline::TicketRef(t) => self.o.push_str(&esc(t)),
            Inline::SoftBreak => self.o.push('\n'),
            Inline::HardBreak => self.o.push_str("<br>\n"),
            Inline::Html(h) => self.o.push_str(&tagfilter(h)),
            Inline::Math(tex) => match self.svg(SvgKind::MathInline, tex) {
                Some(svg) => {
                    self.o.push_str(&format!("<span class=\"math\" title=\"{}\">", esc(tex)));
                    self.keep(svg);
                    self.o.push_str("</span>");
                }
                None => self.o.push_str(&format!("<code class=\"math\">{}</code>", esc(tex))),
            },
            Inline::FootnoteRef { label, n } => {
                let s = esc(&slug(label));
                self.o.push_str(&format!("<sup id=\"fnref-{s}\"><a href=\"#fn-{s}\">{n}</a></sup>"));
            }
            // `rel="noopener noreferrer"` setzt [`sanitize`] an jeden Link.
            Inline::Link { text, url } => match link_href(url) {
                Some(h) => {
                    self.o.push_str(&format!("<a href=\"{}\">", esc(&h)));
                    self.inlines(text);
                    self.o.push_str("</a>");
                }
                None => self.inlines(text),
            },
            Inline::Image { alt, url } => self.image(alt, url),
        }
    }

    fn wrap(&mut self, tag: &str, c: &[Inline]) {
        self.o.push_str(&format!("<{tag}>"));
        self.inlines(c);
        self.o.push_str(&format!("</{tag}>"));
    }

    fn image(&mut self, alt: &str, url: &str) {
        let placeholder = |w: &mut W, why: &str| {
            let link = if is_safe_url(url) { format!(" <a href=\"{}\" rel=\"noopener noreferrer\">{}</a>", esc(url), esc(url)) } else { String::new() };
            w.o.push_str(&format!("<span class=\"ph\">🖼 {} – {}{link}</span>", esc(if alt.is_empty() { url } else { alt }), esc(why)));
        };
        match embed_image(self.opts.base, url, &mut self.images_total) {
            Ok(data) => self.keep(format!("<img alt=\"{}\" src=\"{data}\">", esc(alt))),
            Err(why) => placeholder(self, &why),
        }
    }
}

/// SVG als Bild-Element mit `data:`-Adresse ([`W::svg`]). Größe: `width`/`height` des SVG (RaTeX, in pt) bzw. die Breite
/// aus der `viewBox` (merman, `width="100%"`); die senkrechte Ausrichtung einer Formel im Text wandert ans Bild. Nutzt
/// das SVG `currentColor` (Formeln folgen der Textfarbe), gibt es zwei Bilder – für helle und dunkle Darstellung.
pub fn svg_img(svg: &str, alt: &str) -> String {
    let head = &svg[..svg.find('>').map_or(svg.len(), |i| i + 1)];
    let attr = |name: &str| -> Option<&str> {
        let mut rest = head;
        while let Some(i) = rest.find(name) {
            let before = rest[..i].chars().last();
            let after = &rest[i + name.len()..];
            if before.is_some_and(char::is_whitespace) && let Some(v) = after.strip_prefix("=\"") {
                return v.split('"').next();
            }
            rest = after;
        }
        None
    };
    let num = |v: &str| v.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0 && *n < 100_000.0);
    let absolute = |v: Option<&str>| v.is_some_and(|v| num(v.trim_end_matches("px").trim_end_matches("pt")).is_some());
    let mut style = String::new();
    if !absolute(attr("width")) && let Some(w) = attr("viewBox").and_then(|vb| vb.split([' ', ',']).filter(|x| !x.is_empty()).nth(2)).and_then(num) {
        style.push_str(&format!("width:{w:.1}px;max-width:100%;height:auto;"));
    }
    if let Some(va) = attr("style").and_then(|s| s.trim().trim_end_matches(';').strip_prefix("vertical-align:")).and_then(|v| v.strip_suffix("px")).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite() && v.abs() < 10_000.0) {
        style.push_str(&format!("vertical-align:{va:.1}px;"));
    }
    let style = if style.is_empty() { String::new() } else { format!(" style=\"{style}\"") };
    let img = |s: &str, class: &str| format!("<img{class} alt=\"{}\"{style} src=\"data:image/svg+xml;base64,{}\">", esc(alt), crate::mcp::base64(s.as_bytes()));
    if svg.contains("currentColor") {
        format!("{}{}", img(&svg.replace("currentColor", LIGHT_FG), " class=\"pd-lt\""), img(&svg.replace("currentColor", DARK_FG), " class=\"pd-dk\""))
    } else {
        img(svg, "")
    }
}

/// Textfarbe der Seite hell/dunkel (wie `--fg` in [`CSS`]) für Formeln mit `currentColor`.
const LIGHT_FG: &str = "#1f2328";
const DARK_FG: &str = "#f0f6fc";

/// Bild aus dem Quelltext als `data:`-Adresse (lokale Datei, Größengrenzen über `total`); sonst der Grund, warum nicht.
/// Nur Bilder im Ordner der Markdown-Datei oder darunter ([`inside_base`], Security-Review 3.11.0 N5).
fn embed_image(base: Option<&Path>, url: &str, total: &mut u64) -> Result<String, String> {
    let path = resolve_image(base, url)?;
    let path = inside_base(base, &path)?;
    let Some(mime) = image_mime(&path) else { return Err(crate::state::t("kein bekanntes Bildformat", "not a known image format").to_string()) };
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(u64::MAX);
    if size > MAX_IMAGE_BYTES || total.saturating_add(size) > MAX_IMAGES_TOTAL {
        return Err(crate::state::t("zu groß zum Einbetten", "too large to embed").to_string());
    }
    let Ok(bytes) = std::fs::read(&path) else { return Err(crate::state::t("nicht lesbar", "not readable").to_string()) };
    *total += bytes.len() as u64;
    Ok(format!("data:{mime};base64,{}", crate::mcp::base64(&bytes)))
}

/// Liegt das Bild `p` im Ordner der Markdown-Datei `base` oder darunter (Security-Review 3.11.0 N5)? Erst am Text (`..`,
/// absolute Pfade woandershin – ohne Plattenzugriff), dann nach dem Auflösen von Links und Junctions. Liefert den
/// aufgelösten Pfad; sonst den Grund für den Platzhalter. So landen in einer geteilten Seite nie private Bilder von
/// anderswo (`![x](C:/Users/…/privat.png)` in einer fremden README).
pub fn inside_base(base: Option<&Path>, p: &Path) -> Result<PathBuf, String> {
    let outside = || crate::state::t("liegt außerhalb des Ordners der Markdown-Datei – wird nicht eingebettet", "outside the folder of the Markdown file – not embedded").to_string();
    let Some(base) = base else { return Err(outside()) };
    if !lexically_below(base, p) {
        return Err(outside());
    }
    let cb = std::fs::canonicalize(base).map_err(|_| outside())?;
    let cp = std::fs::canonicalize(p).map_err(|_| crate::state::t("nicht lesbar", "not readable").to_string())?;
    if cp == cb || !cp.starts_with(&cb) {
        return Err(outside());
    }
    // Windows: `\\?\C:\…` → `C:\…` (manche Leser kommen mit der Langform nicht zurecht); `\\?\UNC\…` bleibt.
    let s = cp.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(r) if r.as_bytes().get(1) == Some(&b':') => Ok(PathBuf::from(r)),
        _ => Ok(cp),
    }
}

/// `p` liegt nach dem Auflösen von `.`/`..` (nur am Text) unter `base`. Windows/macOS ohne Rücksicht auf Groß/klein.
fn lexically_below(base: &Path, p: &Path) -> bool {
    use std::path::Component;
    let fold = cfg!(any(windows, target_os = "macos"));
    let norm = |x: &Path| -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for c in x.components() {
            match c {
                Component::CurDir => {}
                Component::ParentDir => {
                    if v.len() > 1 {
                        v.pop();
                    }
                }
                c => {
                    let s = c.as_os_str().to_string_lossy().replace('/', "\\");
                    v.push(if fold { s.to_lowercase() } else { s });
                }
            }
        }
        v
    };
    let (b, q) = (norm(base), norm(p));
    q.len() > b.len() && q[..b.len()] == b[..]
}

/// GFM-Regel „Disallowed Raw HTML“ (tagfilter, wie GitHub): Tags, deren Inhalt der HTML-Parser roh liest (und die so den
/// Rest der Seite verschlucken oder Skripte enthalten können), werden zu Text – `<` wird `&lt;`. Zusätzlich `<template>`.
pub fn tagfilter(s: &str) -> String {
    const BAD: [&str; 10] = ["title", "textarea", "style", "xmp", "iframe", "noembed", "noframes", "script", "plaintext", "template"];
    let mut o = String::with_capacity(s.len() + 8);
    let mut rest = s;
    while let Some(p) = rest.find('<') {
        o.push_str(&rest[..p]);
        let after = &rest[p + 1..];
        let name = after.strip_prefix('/').unwrap_or(after);
        let hit = BAD.iter().any(|t| {
            name.get(..t.len()).is_some_and(|n| n.eq_ignore_ascii_case(t)) && name[t.len()..].chars().next().is_none_or(|c| c.is_ascii_whitespace() || c == '>' || c == '/')
        });
        o.push_str(if hit { "&lt;" } else { "<" });
        rest = after;
    }
    o.push_str(rest);
    o
}

/// Erlaubte Tags für den Seiteninhalt: die Whitelist von GitHub (ohne `h7`/`h8`/`picture`/`source`) plus `section` für die
/// Fußnoten.
const TAGS: &[&str] = &[
    "h1", "h2", "h3", "h4", "h5", "h6", "br", "b", "i", "strong", "em", "a", "pre", "code", "img", "tt", "div", "ins", "del", "sup", "sub", "p", "ol", "ul", "table", "thead", "tbody", "tfoot", "blockquote", "dl", "dt", "dd", "kbd", "q", "samp", "var", "hr", "ruby", "rt", "rp", "li", "tr", "td", "th", "s", "strike", "summary", "details", "caption", "figure", "figcaption", "abbr", "bdo", "cite", "dfn", "mark", "small", "span", "time", "wbr", "input", "section",
];
/// Erlaubte Attribute an allen Tags (GitHub ohne Formular-Attribute; dazu `class`, `id` und `style`, Werte siehe [`sanitize`]).
const ATTRS: &[&str] = &[
    "abbr", "align", "alt", "aria-describedby", "aria-hidden", "aria-label", "aria-labelledby", "axis", "border", "cellpadding", "cellspacing", "char", "charoff", "checked", "class", "clear", "colspan", "color", "compact", "datetime", "dir", "disabled", "headers", "height", "hreflang", "hspace", "id", "itemprop", "lang", "name", "nowrap", "open", "role", "rowspan", "rules", "scope", "span", "start", "style", "summary", "title", "type", "valign", "value", "vspace", "width",
];

/// Seiteninhalt nach der Whitelist bereinigen (ammonia). Nur `style`-Werte, die der Export selbst schreibt (Ausrichtung,
/// Farb-Chip); Links nur über [`link_href`]; Bilder aus Roh-HTML nur eingebettet (`data:image/…` oder lokale Datei über
/// [`embed_image`], Budget `used` geht weiter), sonst ohne `src`; Kontrollkästchen immer gesperrt.
pub fn sanitize(body: &str, base: Option<&Path>, used: u64) -> String {
    let base = base.map(Path::to_path_buf);
    let used = Mutex::new(used);
    let mut b = ammonia::Builder::empty();
    b.tags(TAGS.iter().copied().collect::<HashSet<_>>())
        .generic_attributes(ATTRS.iter().copied().collect::<HashSet<_>>())
        .tag_attributes(HashMap::from([("a", HashSet::from(["href"])), ("img", HashSet::from(["src"]))]))
        .url_schemes(HashSet::from(["http", "https", "mailto", "data"]))
        .link_rel(Some("noopener noreferrer"))
        .strip_comments(true)
        .set_tag_attribute_value("input", "disabled", "")
        .attribute_filter(move |el, attr, v| match (el, attr) {
            (_, "style") => style_ok(v).then_some(Cow::Borrowed(v)),
            ("a", "href") => link_href(v).map(Cow::Owned),
            ("img", "src") => {
                let l = v.trim_start().to_ascii_lowercase();
                if l.starts_with("data:image/") {
                    return Some(Cow::Borrowed(v));
                }
                let mut total = used.lock().map(|g| *g).unwrap_or(MAX_IMAGES_TOTAL);
                let r = embed_image(base.as_deref(), v, &mut total).ok().map(Cow::Owned);
                if let Ok(mut g) = used.lock() {
                    *g = total;
                }
                r
            }
            ("input", "type") => v.trim().eq_ignore_ascii_case("checkbox").then_some(Cow::Borrowed(v)),
            _ => Some(Cow::Borrowed(v)),
        });
    b.clean(body).to_string()
}

/// `style` nur, wie der Export ihn selbst schreibt: `text-align:left|center|right` oder `background:rgb(r,g,b)`.
fn style_ok(v: &str) -> bool {
    let v = v.trim().trim_end_matches(';');
    if let Some(a) = v.strip_prefix("text-align:") {
        return matches!(a, "left" | "center" | "right");
    }
    if let Some(c) = v.strip_prefix("background:rgb(").and_then(|r| r.strip_suffix(')')) {
        let p: Vec<&str> = c.split(',').collect();
        return p.len() == 3 && p.iter().all(|x| (1..=3).contains(&x.len()) && x.bytes().all(|b| b.is_ascii_digit()));
    }
    false
}

fn align_attr(a: Option<Align>) -> &'static str {
    match a {
        Some(Align::Left) => " style=\"text-align:left\"",
        Some(Align::Center) => " style=\"text-align:center\"",
        Some(Align::Right) => " style=\"text-align:right\"",
        _ => "",
    }
}

fn alert_title(k: AlertKind) -> &'static str {
    k.title(crate::state::lang())
}

/// Ziel eines Links in der Seite: Web-/Mail-Adressen und Anker; relative Pfade bleiben relativ (z. B. zu einer anderen
/// exportierten Seite). Alles andere (`javascript:`, `file:`, `data:` …) wird kein Link.
pub fn link_href(url: &str) -> Option<String> {
    let u = url.trim();
    if is_safe_url(u) || u.starts_with('#') && u.len() > 1 {
        return Some(u.to_string());
    }
    if super::render::is_local_link(u) && !u.contains('\\') && !(u.len() >= 2 && u.as_bytes()[1] == b':') {
        return Some(u.to_string());
    }
    None
}

/// Ein SVG ohne Skripte, Ereignisse, fremde Inhalte und externe Verweise? (Was RaTeX/merman liefern, sollte das immer
/// sein – geprüft wird trotzdem, bevor es ins HTML kommt.)
pub fn svg_is_inert(svg: &str) -> bool {
    let l = svg.to_ascii_lowercase();
    l.trim_start().starts_with("<svg")
        && !["<script", "<foreignobject", "javascript:", "<iframe", "<object", "<embed", "@import", "href=\"http", "href='http"].iter().any(|x| l.contains(x))
        // `url(…)` nur als Verweis im selben SVG (Verläufe, Markierungen), nie auf Dateien oder Adressen
        && l.match_indices("url(").all(|(i, _)| l[i + 4..].trim_start_matches(['\'', '"', ' ']).starts_with('#'))
        // `href` nur auf eigene Elemente oder eingebettete Bilder
        && l.match_indices("href=").all(|(i, _)| l[i + 5..].trim_start_matches(['\'', '"']).starts_with(['#']) || l[i + 5..].trim_start_matches(['\'', '"']).starts_with("data:image/"))
        && !l.split(|c: char| c.is_whitespace()).any(|w| w.starts_with("on") && w.contains('='))
}

/// MIME-Typ für eingebettete Bilder (nach dem Inhalt).
fn image_mime(p: &Path) -> Option<&'static str> {
    use crate::imageview::Format as F;
    Some(match crate::imageview::sniff_path(p)? {
        F::Png => "image/png",
        F::Jpeg => "image/jpeg",
        F::Gif => "image/gif",
        F::WebP => "image/webp",
        F::Bmp => "image/bmp",
        F::Ico => "image/x-icon",
        F::Svg => "image/svg+xml",
        _ => return None,
    })
}

/// Pfad eines Bildes aus dem Quelltext (relativ zu `base`). Fehlertext, wenn es nicht geladen werden darf: Internet, andere
/// Schemata, Netz-/UNC-/WSL-Pfade (Windows würde sonst SMB/NTLM anstoßen), relativer Pfad ohne Ordner.
pub fn resolve_image(base: Option<&Path>, url: &str) -> Result<PathBuf, String> {
    let t = crate::state::t;
    let u = url.trim().trim_start_matches('<').trim_end_matches('>');
    let lower = u.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("ftp://") || u.starts_with("//") {
        return Err(t("Bild aus dem Internet – wird nie geladen", "Image from the internet – never loaded").to_string());
    }
    if u.starts_with("\\\\") {
        return Err(t("Netzwerkpfad – wird nie automatisch geladen", "Network path – never loaded automatically").to_string());
    }
    let b = u.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/');
    let head = u.split(['/', '\\', '?', '#']).next().unwrap_or("");
    if !drive && head.contains(':') {
        return Err(t("Adresse wird nicht geladen", "Address is not loaded").to_string());
    }
    let clean = u.split(['?', '#']).next().unwrap_or("");
    if clean.is_empty() {
        return Err(t("Kein Pfad", "No path").to_string());
    }
    let decoded = percent_decode(clean);
    let p = Path::new(&decoded);
    let full = if drive || p.is_absolute() {
        p.to_path_buf()
    } else {
        match base {
            Some(b) => b.join(p),
            None => return Err(t("Relativer Pfad – die Datei ist noch nicht gespeichert", "Relative path – the file is not saved yet").to_string()),
        }
    };
    let s = full.to_string_lossy();
    if crate::pathfmt::is_remote(&s) || crate::wsl::is_wsl_unc(&s) || s.starts_with("\\\\") {
        return Err(t("Netzwerkpfad – wird nie automatisch geladen", "Network path – never loaded automatically").to_string());
    }
    Ok(full)
}

/// `%20` und Co. in Pfaden auflösen (ungültige Folgen bleiben stehen).
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(blocks: Vec<Block>) -> Doc {
        Doc { blocks, lines: Vec::new() }
    }

    fn opts() -> HtmlOpts<'static> {
        HtmlOpts { title: "T <x>".into(), base: None, svg: None }
    }

    #[test]
    fn page_is_escaped_has_csp_and_no_script() {
        let d = doc(vec![
            Block::Heading { level: 1, inlines: vec![Inline::Text("Hallo <b>".into())] },
            Block::Paragraph(vec![Inline::Html("<script>alert(1)</script>".into()), Inline::Link { text: vec![Inline::Text("x".into())], url: "javascript:alert(1)".into() }]),
            Block::Html("<iframe src=x></iframe>".into()),
            Block::CodeBlock { lang: "rust\" onload=\"x".into(), code: "a < b".into() },
        ]);
        let h = export(&d, &opts());
        assert!(h.contains(CSP));
        assert!(h.contains("<title>T &lt;x&gt;</title>"));
        assert!(h.contains("<h1 id=\"hallo-b\">Hallo &lt;b&gt;</h1>"));
        assert!(!h.to_ascii_lowercase().contains("<script"), "{h}");
        assert!(!h.contains("<iframe"));
        assert!(!h.contains("javascript:"));
        assert!(h.contains("class=\"language-rust\""));
        assert!(h.contains("a &lt; b"));
    }

    #[test]
    fn headings_get_unique_anchors_and_footnotes_link_back() {
        let d = doc(vec![
            Block::Heading { level: 2, inlines: vec![Inline::Text("Setup".into())] },
            Block::Heading { level: 2, inlines: vec![Inline::Text("Setup".into())] },
            Block::Paragraph(vec![Inline::Text("a".into()), Inline::FootnoteRef { label: "n1".into(), n: 1 }]),
            Block::Footnotes(vec![Footnote { label: "n1".into(), blocks: vec![Block::Paragraph(vec![Inline::Text("Fuß".into())])] }]),
        ]);
        let h = export(&d, &opts());
        assert!(h.contains("id=\"setup\"") && h.contains("id=\"setup-1\""));
        assert!(h.contains("<sup id=\"fnref-n1\"><a href=\"#fn-n1\" rel=\"noopener noreferrer\">1</a></sup>"), "{h}");
        assert!(h.contains("<li id=\"fn-n1\">Fuß <a href=\"#fnref-n1\" rel=\"noopener noreferrer\">↩</a></li>"), "{h}");
    }

    fn body(h: &str) -> &str {
        &h[h.find("<main>").unwrap()..]
    }

    /// Roh-HTML aus echtem Markdown (comrak): Whitelist wie GitHub, nichts Ausführbares, nichts von außen.
    #[test]
    fn raw_html_is_whitelisted_and_inert() {
        let dir = std::env::temp_dir().join(format!("pd-mdraw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.png"), [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2]).unwrap();
        let src = "\
<script>alert(1)</script>

Text <script>alert(2)</script> und <b onclick=\"x()\">fett</b> <img src=\"x\" onerror=\"alert(3)\"> <img src=\"http://evil.example/x.png\"> <img src=\"//cdn.example/y.png\"> <img src=\"\\\\srv\\s\\z.png\"> <img alt=\"lokal\" src=\"a.png\">

<a href=\"javascript:alert(4)\">j</a> <a href=\"https://ok.example\" onmouseover=\"x()\">ok</a> <a href=\"data:text/html,x\">d</a> <a href=\"vbscript:x\">v</a>

<iframe src=\"x.html\"></iframe>

<details open><summary>Mehr</summary>

Innen **fett**

</details>

<meta http-equiv=\"refresh\" content=\"0;url=x\"><link rel=\"stylesheet\" href=\"s.css\"><base href=\"x\">

<style>body{background:url(s.png)}</style>

<p style=\"background:url(s.png)\" align=\"center\">s</p><svg onload=\"x()\"><image href=\"s.png\"/></svg><object data=\"o.swf\"></object><embed src=\"e.swf\">

<form action=\"f\"><input type=\"text\" name=\"q\"><input type=\"checkbox\" checked><button formaction=\"g\">b</button></form>

<img src=\"data:image/png;base64,AAAA\"> <kbd>Strg</kbd>+<kbd>C</kbd> <sub>u</sub>

Ende
";
        let d = super::super::gfm::parse(src, &Default::default());
        let o = HtmlOpts { title: "x".into(), base: Some(&dir), svg: None };
        let h = export(&d, &o);
        let b = body(&h);
        let l = b.to_ascii_lowercase();
        for bad in ["<script", "<iframe", "<style", "<meta", "<link", "<base", "<svg", "<object", "<embed", "<form", "<button", "onclick", "onerror", "onmouseover", "onload", "javascript:", "vbscript:", "data:text", "src=\"x\"", "src=\"http", "src=\"//", "src=\"\\\\", "style=\"background:url", "type=\"text\"", "formaction", "http-equiv"] {
            assert!(!l.contains(bad), "{bad} in {b}");
        }
        // Gefährliche Tags bleiben als Text sichtbar (GFM-tagfilter), der Rest der Seite geht nicht verloren.
        assert!(b.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "{b}");
        assert!(b.contains("&lt;iframe src=\"x.html\"&gt;"), "{b}");
        assert!(b.contains("Ende"));
        // Erlaubtes bleibt Markup.
        assert!(b.contains("<b>fett</b>"), "{b}");
        assert!(b.contains("<details open=\"\"><summary>Mehr</summary>"), "{b}");
        assert!(b.contains("<strong>fett</strong>"));
        assert!(b.contains("<a href=\"https://ok.example\" rel=\"noopener noreferrer\">ok</a>"), "{b}");
        assert!(b.contains("<a rel=\"noopener noreferrer\">j</a>"), "{b}");
        assert!(b.contains("<p align=\"center\">s</p>"), "{b}");
        assert!(b.contains("<kbd>Strg</kbd>+<kbd>C</kbd> <sub>u</sub>"));
        assert!(b.contains("<img src=\"data:image/png;base64,AAAA\">"), "{b}");
        // Lokales Bild aus Roh-HTML wird eingebettet; Kontrollkästchen gesperrt.
        assert!(b.contains("<img alt=\"lokal\" src=\"data:image/png;base64,"), "{b}");
        assert!(b.contains("<input type=\"checkbox\" checked=\"\" disabled=\"\">"), "{b}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tagfilter_and_styles() {
        assert_eq!(tagfilter("<SCRIPT>x</script >"), "&lt;SCRIPT>x&lt;/script >");
        assert_eq!(tagfilter("<scripts> <b> <title/> <textareax> <plaintext"), "<scripts> <b> &lt;title/> <textareax> &lt;plaintext");
        assert_eq!(tagfilter("ä<xmp>ö"), "ä&lt;xmp>ö");
        assert!(style_ok("text-align:center") && style_ok("background:rgb(1,22,255)"));
        for bad in ["color:red", "background:url(x)", "background:rgb(1,2)", "text-align:center;background:url(x)", "background:rgb(1,2,3);x:y"] {
            assert!(!style_ok(bad), "{bad}");
        }
    }

    /// Ein Platzhalter im Quelltext ohne den Zufallsanteil bleibt Text; SVG kommt nur über den Platzhalter in die Seite.
    #[test]
    fn trusted_svg_survives_sanitizing() {
        let svg = |_k: SvgKind, _s: &str| Some("<svg viewBox=\"0 0 1 1\"><path d=\"M0 0\"/></svg>".to_string());
        let d = doc(vec![Block::Math("x^2".into()), Block::Paragraph(vec![Inline::Text("pdkeep0n0z".into())])]);
        let o = HtmlOpts { title: "x".into(), base: None, svg: Some(&svg) };
        let h = export(&d, &o);
        let b64 = crate::mcp::base64(b"<svg viewBox=\"0 0 1 1\"><path d=\"M0 0\"/></svg>");
        assert!(h.contains(&format!("<div class=\"math-d\" title=\"x^2\"><img alt=\"x^2\" style=\"width:1.0px;max-width:100%;height:auto;\" src=\"data:image/svg+xml;base64,{b64}\"></div>")), "{h}");
        assert!(h.contains("<p>pdkeep0n0z</p>"));
        assert_eq!(h.matches("<svg").count(), 0, "nie als SVG im Seitentext");
    }

    /// Security-Review 3.11.0 N4: SVG von RaTeX/merman kommt nur als Bild (`data:image/svg+xml`) in die Seite – auch ein
    /// SVG, an dem die Textprüfung vorbeikommt (`<svg/onload>`, `<rect/onclick>`, `<set … to="javascript&#58;…">`),
    /// steht nie als ausführbares Markup im HTML.
    #[test]
    fn svg_is_only_embedded_as_an_image() {
        let evil = [
            "<svg/onload=alert(1)><path d=\"M0 0\"/></svg>",
            "<svg viewBox=\"0 0 2 2\"><rect/onclick=alert(1) width=\"1\" height=\"1\"/></svg>",
            "<svg viewBox=\"0 0 2 2\"><a><set attributeName=\"href\" to=\"javascript&#58;alert(1)\"/><text>x</text></a></svg>",
            "<svg viewBox=\"0 0 2 2\"><foreignObject><div>x</div></foreignObject></svg>",
            "<svg viewBox=\"0 0 2 2\"><image xlink:href=\"https://evil.example/x.png\"/></svg>",
        ];
        for e in evil {
            let svg = move |_k: SvgKind, _s: &str| Some(e.to_string());
            let d = doc(vec![Block::Math("x".into()), Block::Mermaid("graph TD; A-->B".into()), Block::Paragraph(vec![Inline::Math("y".into())])]);
            let h = export(&d, &HtmlOpts { title: "x".into(), base: None, svg: Some(&svg) });
            let l = body(&h).to_ascii_lowercase();
            for bad in ["<svg", "<rect", "<set", "<foreignobject", "onload", "onclick", "javascript", "evil.example", "<image"] {
                assert!(!l.contains(bad), "{bad} aus {e} in {l}");
            }
        }
        // Formel mit `currentColor`: je ein Bild für hell und dunkel; senkrechte Ausrichtung am Bild.
        let math = "<svg xmlns=\"http://www.w3.org/2000/svg\" style=\"vertical-align:-3.5px\" viewBox=\"0 0 10 5\" width=\"10pt\" height=\"5pt\"><path fill=\"currentColor\" d=\"M0 0\"/></svg>";
        let i = svg_img(math, "a<b");
        assert!(i.contains("class=\"pd-lt\"") && i.contains("class=\"pd-dk\"") && i.contains("alt=\"a&lt;b\"") && i.contains("style=\"vertical-align:-3.5px;\""), "{i}");
        assert!(!i.contains("width:"), "eigene Größe in pt: {i}");
        let light = crate::mcp::base64(math.replace("currentColor", LIGHT_FG).as_bytes());
        assert!(i.contains(&light));
        // Diagramm mit `width="100%"`: Breite aus der viewBox.
        let mm = svg_img("<svg id=\"m\" width=\"100%\" style=\"max-width: 120px;\" viewBox=\"0 0 120 40\"><g/></svg>", "Mermaid");
        assert!(mm.contains("style=\"width:120.0px;max-width:100%;height:auto;\"") && !mm.contains("pd-dk"), "{mm}");
    }

    /// Security-Review 3.11.0 N5: nur Bilder im Ordner der Markdown-Datei (oder darunter) werden eingebettet – absolute
    /// Pfade woandershin, `../` und Links/Junctions hinaus werden ein Platzhalter mit Hinweis.
    #[test]
    fn only_images_below_the_markdown_folder_are_embedded() {
        let root = std::env::temp_dir().join(format!("pd-mdhtml-n5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (dir, other) = (root.join("doc"), root.join("privat"));
        std::fs::create_dir_all(dir.join("img")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2];
        std::fs::write(dir.join("img").join("ok.png"), png).unwrap();
        std::fs::write(other.join("geheim.png"), png).unwrap();
        // Verknüpfung im Ordner der Datei, die hinausführt (Windows: Junction, sonst Symlink).
        let linked = if cfg!(windows) {
            std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(dir.join("link")).arg(&other).output().is_ok_and(|o| o.status.success())
        } else {
            #[cfg(unix)]
            let r = std::os::unix::fs::symlink(&other, dir.join("link")).is_ok();
            #[cfg(not(unix))]
            let r = false;
            r
        };
        let abs = other.join("geheim.png").to_string_lossy().replace('\\', "/");
        let src = format!("![ok](img/ok.png) ![a]({abs}) ![b](../privat/geheim.png) ![c](link/geheim.png) ![d](img/../../privat/geheim.png)\n\n<img alt=\"roh\" src=\"../privat/geheim.png\">\n");
        let d = super::super::gfm::parse(&src, &Default::default());
        let h = export(&d, &HtmlOpts { title: "x".into(), base: Some(&dir), svg: None });
        let b = body(&h);
        assert_eq!(b.matches("data:image/png;base64,").count(), 1, "nur img/ok.png: {b}");
        let hint = crate::state::t("außerhalb des Ordners der Markdown-Datei", "outside the folder of the Markdown file");
        assert!(b.matches(hint).count() >= 3 + usize::from(linked), "{b}");
        assert!(inside_base(Some(&dir), &dir.join("img").join("ok.png")).is_ok());
        assert!(inside_base(Some(&dir), &other.join("geheim.png")).is_err());
        assert!(inside_base(Some(&dir), &dir.join("..").join("privat").join("geheim.png")).is_err());
        assert!(inside_base(None, &dir.join("img").join("ok.png")).is_err());
        if linked {
            assert!(inside_base(Some(&dir), &dir.join("link").join("geheim.png")).is_err(), "Verknüpfung hinaus");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn images_local_embedded_web_never() {
        let dir = std::env::temp_dir().join(format!("pd-mdhtml-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("img")).unwrap();
        std::fs::write(dir.join("img").join("a b.png"), [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2]).unwrap();
        let d = doc(vec![Block::Paragraph(vec![
            Inline::Image { alt: "lokal".into(), url: "img/a%20b.png".into() },
            Inline::Image { alt: "web".into(), url: "https://example.org/x.png".into() },
            Inline::Image { alt: "unc".into(), url: "\\\\server\\share\\x.png".into() },
        ])]);
        let o = HtmlOpts { title: "x".into(), base: Some(&dir), svg: None };
        let h = export(&d, &o);
        assert!(h.contains("src=\"data:image/png;base64,"), "{h}");
        assert!(!h.contains("src=\"https:") && !h.contains("src=\"\\\\"));
        assert!(h.contains("Image from the internet") || h.contains("Bild aus dem Internet"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_image_rules() {
        let base = Path::new(if cfg!(windows) { r"C:\docs" } else { "/docs" });
        assert_eq!(resolve_image(Some(base), "a/b.png?x=1#y").unwrap(), base.join("a/b.png"));
        assert!(resolve_image(None, "a.png").is_err());
        for bad in ["https://x/y.png", "//cdn/x.png", "data:image/png;base64,AA", "file:///C:/x.png", "\\\\srv\\s\\x.png", "javascript:x"] {
            assert!(resolve_image(Some(base), bad).is_err(), "{bad}");
        }
        if cfg!(windows) {
            assert_eq!(resolve_image(Some(base), r"D:\pics\x.png").unwrap(), PathBuf::from(r"D:\pics\x.png"));
            assert!(resolve_image(Some(base), r"\\wsl.localhost\Ubuntu\x.png").is_err());
        }
        assert_eq!(percent_decode("a%20b%zz%4"), "a b%zz%4");
    }

    #[test]
    fn links_and_svg_safety() {
        assert_eq!(link_href("https://a.b").as_deref(), Some("https://a.b"));
        assert_eq!(link_href("#x").as_deref(), Some("#x"));
        assert_eq!(link_href("docs/b.md#c").as_deref(), Some("docs/b.md#c"));
        for bad in ["javascript:alert(1)", "file:///etc/passwd", "data:text/html,x", "C:\\x.md", "vbscript:x"] {
            assert_eq!(link_href(bad), None, "{bad}");
        }
        assert!(svg_is_inert("<svg viewBox=\"0 0 1 1\"><path d=\"M0 0\"/></svg>"));
        assert!(!svg_is_inert("<svg><script>x</script></svg>"));
        assert!(!svg_is_inert("<svg onload=\"x\"></svg>"));
        assert!(!svg_is_inert("<svg><image href=\"http://x\"/></svg>"));
        assert!(!svg_is_inert("<div></div>"));
        assert!(svg_is_inert("<svg><style>.a{fill:url(#g)}</style><path class=\"a\"/></svg>"), "Stile ohne Nachladen sind erlaubt");
        assert!(!svg_is_inert("<svg><style>.a{fill:url(file:///c:/x.png)}</style></svg>"));
        assert!(!svg_is_inert("<svg><image href=\"C:/x.png\"/></svg>"));
    }
}
