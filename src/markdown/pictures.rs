//! Formeln und Mermaid-Diagramme als SVG (#526, 3.11.0) – ohne Browser-Engine, ohne Netz, ohne Skripte.
//!
//! * Formeln: RaTeX (KaTeX-kompatibel; Parser → Layout → Zeichenliste → SVG mit eingebetteten Glyphen-Umrissen der
//!   KaTeX-Schriften). Das SVG braucht keine Schrift im System und keine Stylesheets.
//! * Mermaid: merman (Mermaid-12-Syntax, Layout dagre/cytoscape, ohne ELK) als SVG mit Text (Beschriftungen als
//!   `<text>`, keine HTML-Beschriftungen); resvg zeichnet den Text mit den Systemschriften.
//!
//! Beide Ergebnisse sind eigenständige SVG-Texte: die Markdown-Ansicht zeichnet sie mit resvg zu einer Textur, der
//! HTML-Export bettet sie direkt ein ([`super::html`]). Grenzen gegen fremde Dateien: Länge der Quelle hier, Anzahl je
//! Dokument im Parser ([`super::gfm::MAX_MATH`], [`super::gfm::MAX_DIAGRAMS`]), Zeit je Diagramm beim Aufrufer.

/// Längste Formel (Zeichen), die gezeichnet wird.
pub const MAX_TEX_CHARS: usize = 8_000;
/// Längster Mermaid-Quelltext (Bytes), der gezeichnet wird.
pub const MAX_MERMAID_BYTES: usize = 64 << 10;
/// So lange darf ein Diagramm höchstens rechnen (danach zeigt die Ansicht den Quelltext mit Hinweis).
pub const MERMAID_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Eine gezeichnete Formel.
#[derive(Clone, Debug)]
pub struct MathSvg {
    /// Eigenständiges SVG (Glyphen als Pfade).
    pub svg: String,
    /// Breite und Höhe in Punkten (bei der angefragten Schriftgröße, inklusive Rand).
    pub width: f32,
    pub height: f32,
    /// Abstand der Grundlinie vom unteren Rand (Punkte) – für Formeln im Fließtext.
    pub depth: f32,
}

/// Rand um eine Formel (Punkte).
const MATH_PAD: f64 = 1.0;

/// Formel `tex` zeichnen. `display`: abgesetzte Formel (`$$…$$`), sonst Textstil. `font_px`: Schriftgröße (Punkte je em),
/// `rgb`: Farbe der Glyphen; `None` = `currentColor` (HTML-Export: die Formel folgt der Textfarbe der Seite).
pub fn math_svg(tex: &str, display: bool, font_px: f32, rgb: Option<[u8; 3]>) -> Result<MathSvg, String> {
    let tex = tex.trim();
    if tex.is_empty() {
        return Err(crate::state::t("Leere Formel", "Empty formula").to_string());
    }
    if tex.chars().count() > MAX_TEX_CHARS {
        return Err(crate::state::t("Formel zu lang", "Formula too long").to_string());
    }
    // Platzhalterfarbe für `currentColor` (kommt in Formeln praktisch nie vor).
    const SENTINEL: [u8; 3] = [1, 2, 3];
    let c = rgb.unwrap_or(SENTINEL);
    let ast = ratex_parser::parse(tex).map_err(|e| e.to_string())?;
    let opts = ratex_layout::LayoutOptions {
        style: if display { ratex_types::math_style::MathStyle::Display } else { ratex_types::math_style::MathStyle::Text },
        color: ratex_types::color::Color { r: f32::from(c[0]) / 255.0, g: f32::from(c[1]) / 255.0, b: f32::from(c[2]) / 255.0, a: 1.0 },
        ..Default::default()
    };
    let tree = ratex_layout::layout(&ast, &opts);
    ratex_layout::validate_layout(&tree)?;
    let list = ratex_layout::to_display_list(&tree);
    let em = f64::from(font_px.clamp(4.0, 200.0));
    let svg_opts = ratex_svg::SvgOptions { font_size: em, padding: MATH_PAD, stroke_width: (em / 40.0 * 1.5).max(0.5), embed_glyphs: true, font_dir: String::new() };
    let mut svg = ratex_svg::render_to_svg_with_color_syntax(&list, &svg_opts, ratex_svg::SvgColorSyntax::Rgb);
    if rgb.is_none() {
        svg = svg.replace("rgb(1,2,3)", "currentColor");
    }
    let width = (list.width * em + 2.0 * MATH_PAD) as f32;
    let height = ((list.height + list.depth) * em + 2.0 * MATH_PAD) as f32;
    let depth = (list.depth * em + MATH_PAD) as f32;
    if !(width.is_finite() && height.is_finite()) || width <= 0.0 || height <= 0.0 {
        return Err(crate::state::t("Formel ohne Größe", "Formula without size").to_string());
    }
    Ok(MathSvg { svg, width, height, depth })
}

/// Mermaid-Diagramm als eigenständiges SVG. Rechnet ohne Zeitgrenze – Aufrufer mit fremden Dateien
/// nutzen [`mermaid_svg_timeout`].
pub fn mermaid_svg(src: &str) -> Result<String, String> {
    if src.len() > MAX_MERMAID_BYTES {
        return Err(crate::state::t("Diagramm zu groß", "Diagram too large").to_string());
    }
    // Beschriftungen als SVG-Text statt HTML (`foreignObject` – zeichnet resvg nicht und wäre im Export ein Fremdkörper).
    let src = if src.trim_start().starts_with("---") || src.trim_start().starts_with("%%{") {
        src.to_string()
    } else {
        format!("%%{{init: {{\"htmlLabels\": false, \"flowchart\": {{\"htmlLabels\": false}}}}}}%%\n{src}")
    };
    let r = std::panic::catch_unwind(|| merman::Renderer::new().render_svg(&src).map(|o| o.svg().to_string()));
    match r {
        // Links aus `click …` (merman lässt `<a href="https://…">` stehen) fallen weg – Diagramme sind Bilder, im Export
        // und in der Ansicht soll nichts dorthin führen; der Inhalt der Links bleibt.
        Ok(Ok(svg)) => Ok(strip_svg_links(&svg)),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(crate::state::t("Diagramm konnte nicht gezeichnet werden", "The diagram could not be drawn").to_string()),
    }
}

/// Start- und End-Tags `<a …>`/`</a>` (auch `<svg:a`) aus einem SVG entfernen; Anführungszeichen in Attributen werden
/// beachtet, der Inhalt bleibt stehen.
pub fn strip_svg_links(svg: &str) -> String {
    let mut o = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(p) = rest.find('<') {
        o.push_str(&rest[..p]);
        let after = &rest[p + 1..];
        let name = after.strip_prefix('/').unwrap_or(after);
        let name = name.strip_prefix("svg:").unwrap_or(name);
        let is_a = name.starts_with(['a', 'A']) && name[1..].chars().next().is_none_or(|c| c.is_whitespace() || c == '>' || c == '/');
        if !is_a {
            o.push('<');
            rest = after;
            continue;
        }
        // bis zum schließenden `>` außerhalb von Anführungszeichen überspringen
        let mut quote: Option<char> = None;
        let mut end = after.len();
        for (i, c) in after.char_indices() {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '>') => {
                    end = i + 1;
                    break;
                }
                _ => {}
            }
        }
        rest = &after[end..];
    }
    o.push_str(rest);
    o
}

/// [`mermaid_svg`] in einem eigenen Thread mit Zeitgrenze [`MERMAID_TIMEOUT`]. Läuft die Zeit ab, rechnet der Thread im
/// Hintergrund zu Ende, sein Ergebnis wird verworfen.
pub fn mermaid_svg_timeout(src: &str) -> Result<String, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let s = src.to_string();
    std::thread::Builder::new()
        .name("mermaid".into())
        .spawn(move || {
            let _ = tx.send(mermaid_svg(&s));
        })
        .map_err(|e| e.to_string())?;
    rx.recv_timeout(MERMAID_TIMEOUT).unwrap_or_else(|_| Err(crate::state::t("Zeitgrenze (5 s) überschritten", "Time limit (5 s) exceeded").to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formula_becomes_self_contained_svg() {
        let m = math_svg(r"\frac{a^2+b^2}{\sqrt{c}} = \sum_{i=1}^{n} x_i", true, 20.0, Some([10, 20, 30])).expect("Formel");
        assert!(m.svg.trim_start().starts_with("<svg") || m.svg.contains("<svg"), "{}", &m.svg[..m.svg.len().min(200)]);
        assert!(m.svg.contains("<path"), "Glyphen als Pfade");
        assert!(!m.svg.contains("<text"), "keine Schrift nötig");
        assert!(m.width > 20.0 && m.height > 20.0 && m.depth > 0.0 && m.depth < m.height);
        assert!(super::super::html::svg_is_inert(&m.svg), "sicher für den HTML-Export");
        let cur = math_svg("a+b", true, 16.0, None).unwrap();
        assert!(cur.svg.contains("currentColor") && !cur.svg.contains("rgb(1,2,3)"));
        let inline = math_svg("x^2", false, 14.0, Some([0, 0, 0])).unwrap();
        assert!(inline.height < m.height);
    }

    #[test]
    fn broken_or_huge_formula_is_an_error() {
        assert!(math_svg(r"\frac{a", true, 16.0, Some([0, 0, 0])).is_err());
        assert!(math_svg("", true, 16.0, Some([0, 0, 0])).is_err());
        assert!(math_svg(&"x".repeat(MAX_TEX_CHARS + 1), true, 16.0, Some([0, 0, 0])).is_err());
    }

    #[test]
    fn svg_links_are_stripped() {
        assert_eq!(strip_svg_links(r#"<svg><a href="https://x" title='a>b'><text>t</text></a><animate x="1"/><svg:a xlink:href="y">u</svg:a></svg>"#), r#"<svg><text>t</text><animate x="1"/>u</svg>"#);
    }

    #[test]
    fn mermaid_flowchart_becomes_inert_svg() {
        let svg = mermaid_svg_timeout("flowchart TD\n  A[Start] --> B{Ok?}\n  B -->|ja| C[Fertig]\n  B -->|nein| A\n  click A \"https://example.org\"\n").expect("Diagramm");
        assert!(svg.contains("<svg"));
        let around: Vec<&str> = svg.match_indices("href").chain(svg.match_indices(" on")).chain(svg.match_indices("url(")).map(|(i, _)| svg.get(i.saturating_sub(40)..(i + 60).min(svg.len())).unwrap_or("?")).collect();
        assert!(super::super::html::svg_is_inert(&svg), "{around:?}");
        assert!(!svg.contains("example.org"), "Link aus `click` entfernt");
        let doc = crate::imageview::svg::parse_str(&svg).expect("resvg liest es");
        let (w, h) = doc.size();
        assert!(w > 10.0 && h > 10.0);
    }

    #[test]
    fn mermaid_errors_are_reported() {
        assert!(mermaid_svg_timeout("das ist kein diagramm").is_err());
        assert!(mermaid_svg(&"a".repeat(MAX_MERMAID_BYTES + 1)).is_err());
    }
}
