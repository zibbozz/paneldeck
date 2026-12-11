//! Markdown → HTML (#526, 3.11.0): eine statische Einzelseite, die ohne Internet funktioniert.
//!
//! Die Seite entsteht aus dem AST ([`Doc`]), nicht aus fremdem HTML: jeder Text wird maskiert, HTML aus dem Quelltext
//! erscheint nur als Text (nie als Markup), es gibt **kein JavaScript** und eine strenge Sicherheitsregel
//! (`Content-Security-Policy: default-src 'none'`; Bilder nur als `data:`, Stile nur eingebettet). Lokale Bilder werden als
//! `data:`-Adresse eingebettet (mit Größengrenzen), Bilder aus dem Internet nie geladen (Platzhalter mit Link).
//! Formeln und Diagramme: als SVG, wenn der Aufrufer sie zeichnen kann ([`HtmlOpts::svg`]), sonst als Quelltext.

use super::parse::{Align, AlertKind, Block, Doc, Footnote, Inline, ListItem, inline_text, is_safe_url, slug, unique_slugs};
use std::path::{Path, PathBuf};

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
ul.tasks{list-style:none;padding-left:1.2em}
.alert{padding:.5em 1em;border-left:.25em solid;margin:1em 0}
.alert>.t{font-weight:600}
.note{border-color:#2f81f7}.note>.t{color:#2f81f7}
.tip{border-color:#3fb950}.tip>.t{color:#3fb950}
.important{border-color:#a371f7}.important>.t{color:#a371f7}
.warning{border-color:#d29922}.warning>.t{color:#d29922}
.caution{border-color:#f85149}.caution>.t{color:#f85149}
.ph{display:inline-block;border:1px dashed var(--line);padding:4px 8px;color:var(--dim)}
.raw{color:var(--dim)}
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
}

/// Ganze Seite erzeugen.
pub fn export(doc: &Doc, opts: &HtmlOpts) -> String {
    let titles: Vec<String> = doc.blocks.iter().filter_map(|b| if let Block::Heading { inlines, .. } = b { Some(inline_text(inlines)) } else { None }).collect();
    let mut w = W { o: String::new(), opts, slugs: unique_slugs(titles.iter().map(String::as_str)), next_slug: 0, images_total: 0 };
    w.o.push_str("<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n");
    w.o.push_str(&format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\">\n"));
    w.o.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<meta name=\"referrer\" content=\"no-referrer\">\n");
    w.o.push_str(&format!("<title>{}</title>\n<style>\n{CSS}</style>\n</head>\n<body>\n<main>\n", esc(&opts.title)));
    w.blocks(&doc.blocks, true);
    w.o.push_str("</main>\n</body>\n</html>\n");
    w.o
}

impl W<'_> {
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
                Some(svg) => self.o.push_str(&format!("<div class=\"math-d\" title=\"{}\">{svg}</div>\n", esc(tex))),
                None => self.o.push_str(&format!("<pre><code class=\"language-math\">{}</code></pre>\n", esc(tex))),
            },
            Block::Mermaid(src) => match self.svg(SvgKind::Mermaid, src) {
                Some(svg) => self.o.push_str(&format!("<div class=\"mermaid\">{svg}</div>\n")),
                None => self.o.push_str(&format!("<pre><code class=\"language-mermaid\">{}</code></pre>\n", esc(src))),
            },
            Block::Html(h) => self.o.push_str(&format!("<pre class=\"raw\"><code>{}</code></pre>\n", esc(h))),
            Block::Footnotes(notes) => self.footnotes(notes),
        }
    }

    fn svg(&self, kind: SvgKind, src: &str) -> Option<String> {
        let f = self.opts.svg?;
        f(kind, src).filter(|s| svg_is_inert(s))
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
            Inline::Html(h) => self.o.push_str(&format!("<code class=\"raw\">{}</code>", esc(h))),
            Inline::Math(tex) => match self.svg(SvgKind::MathInline, tex) {
                Some(svg) => self.o.push_str(&format!("<span class=\"math\" title=\"{}\">{svg}</span>", esc(tex))),
                None => self.o.push_str(&format!("<code class=\"math\">{}</code>", esc(tex))),
            },
            Inline::FootnoteRef { label, n } => {
                let s = esc(&slug(label));
                self.o.push_str(&format!("<sup id=\"fnref-{s}\"><a href=\"#fn-{s}\">{n}</a></sup>"));
            }
            Inline::Link { text, url } => match link_href(url) {
                Some(h) => {
                    let ext = is_safe_url(url) && !url.trim().to_ascii_lowercase().starts_with("mailto:");
                    let rel = if ext { " rel=\"noopener noreferrer\"" } else { "" };
                    self.o.push_str(&format!("<a href=\"{}\"{rel}>", esc(&h)));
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
        let path = match resolve_image(self.opts.base, url) {
            Ok(p) => p,
            Err(why) => return placeholder(self, &why),
        };
        let Some(mime) = image_mime(&path) else { return placeholder(self, crate::state::t("kein bekanntes Bildformat", "not a known image format")) };
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(u64::MAX);
        if size > MAX_IMAGE_BYTES || self.images_total.saturating_add(size) > MAX_IMAGES_TOTAL {
            return placeholder(self, crate::state::t("zu groß zum Einbetten", "too large to embed"));
        }
        let Ok(bytes) = std::fs::read(&path) else { return placeholder(self, crate::state::t("nicht lesbar", "not readable")) };
        self.images_total += bytes.len() as u64;
        self.o.push_str(&format!("<img alt=\"{}\" src=\"data:{mime};base64,{}\">", esc(alt), crate::mcp::base64(&bytes)));
    }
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
        assert!(h.contains("<sup id=\"fnref-n1\"><a href=\"#fn-n1\">1</a></sup>"));
        assert!(h.contains("<li id=\"fn-n1\">Fuß <a href=\"#fnref-n1\">↩</a></li>"));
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
