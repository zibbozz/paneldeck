//! Markdown-AST für Chat, Tickets und die Markdown-Ansicht des Editors.
//!
//! Geparst wird mit comrak (GitHub-Markdown, siehe [`super::gfm`]); Ticket-Verweise (`PAN-12`) setzt eine Nachbearbeitung.
//! Der frühere eigene Parser ist mit 3.11.0 (#526) entfallen.

/// Ein Dokument: Folge von Blöcken.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Doc {
    pub blocks: Vec<Block>,
    /// Quellzeilen (erste, letzte; ab 1) je Block in `blocks` – nur vom GFM-Parser (`super::gfm`, #526) gefüllt, für das
    /// mitlaufende Scrollen der Markdown-Ansicht; sonst leer.
    pub lines: Vec<(usize, usize)>,
}

/// Art einer Hinweisbox (`> [!NOTE]` wie bei GitHub, #526).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl AlertKind {
    pub fn title(self, lang: crate::state::Lang) -> &'static str {
        match self {
            AlertKind::Note => lang.t("Hinweis", "Note"),
            AlertKind::Tip => lang.t("Tipp", "Tip"),
            AlertKind::Important => lang.t("Wichtig", "Important"),
            AlertKind::Warning => lang.t("Warnung", "Warning"),
            AlertKind::Caution => lang.t("Vorsicht", "Caution"),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            AlertKind::Note => "note",
            AlertKind::Tip => "tip",
            AlertKind::Important => "important",
            AlertKind::Warning => "warning",
            AlertKind::Caution => "caution",
        }
    }
}

/// Eine Fußnote (#526): Kennung (wie im Quelltext) und Inhalt.
#[derive(Clone, Debug, PartialEq)]
pub struct Footnote {
    pub label: String,
    pub blocks: Vec<Block>,
}

/// Spaltenausrichtung einer Tabelle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Align {
    /// Keine Angabe (wird linksbündig gezeichnet).
    #[default]
    None,
    Left,
    Center,
    Right,
}

/// Ein Eintrag einer Liste.
#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    /// `Some(erledigt)` bei Aufgabenlisten (`- [ ]` / `- [x]`).
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

/// Blockelemente.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// Überschrift, `level` 1–6.
    Heading { level: u8, inlines: Vec<Inline> },
    Paragraph(Vec<Inline>),
    /// Codeblock mit optionaler Sprachangabe (leer, wenn keine).
    CodeBlock { lang: String, code: String },
    /// Liste; `start` ist die erste Nummer bei nummerierten Listen.
    List { ordered: bool, start: u64, items: Vec<ListItem> },
    Quote(Vec<Block>),
    Table { align: Vec<Align>, header: Vec<Vec<Inline>>, rows: Vec<Vec<Vec<Inline>>> },
    Rule,
    /// Hinweisbox wie `> [!NOTE]` (#526, nur GFM-Parser).
    Alert { kind: AlertKind, blocks: Vec<Block> },
    /// Abgesetzte Formel (`$$…$$`, `\[…\]`, ```` ```math ````; #526).
    Math(String),
    /// Mermaid-Diagramm (```` ```mermaid ````; #526).
    Mermaid(String),
    /// HTML-Block aus dem Quelltext (#526): wird nie ausgeführt, nur als Text gezeigt.
    Html(String),
    /// Die Fußnoten am Ende des Dokuments (#526).
    Footnotes(Vec<Footnote>),
}

/// Inline-Elemente.
#[derive(Clone, Debug, PartialEq)]
pub enum Inline {
    Text(String),
    Bold(Vec<Inline>),
    Italic(Vec<Inline>),
    Code(String),
    Link { text: Vec<Inline>, url: String },
    /// Verweis auf ein Ticket wie `PAN-12` (nur erkannt, nicht aufgelöst).
    TicketRef(String),
    /// Weicher Umbruch (Zeilenende im Quelltext).
    SoftBreak,
    /// Harter Umbruch (zwei Leerzeichen oder Backslash am Zeilenende).
    HardBreak,
    /// Durchgestrichen (`~~x~~`; #526, nur GFM-Parser).
    Strike(Vec<Inline>),
    /// Bild `![alt](url)` (#526).
    Image { alt: String, url: String },
    /// Formel im Text (`$…$`, `\(…\)`, `` $`…`$ ``; #526).
    Math(String),
    /// Verweis auf eine Fußnote (#526): Kennung und laufende Nummer (ab 1).
    FootnoteRef { label: String, n: usize },
    /// HTML im Text (#526): nie ausgeführt, nur als Text gezeigt.
    Html(String),
}

/// Parst Markdown. `known_prefix` entscheidet, ob ein Kürzel (z. B. `PAN`) als Ticket-Verweis
/// gilt; Muster `KÜRZEL-ZAHL` mit unbekanntem Kürzel bleiben normaler Text.
///
/// Seit 3.11.0 (#526) liest comrak (GitHub-Markdown) für Chat, Tickets und die Markdown-Ansicht; Ticket-Verweise werden
/// danach in Text-Stücken erkannt (nicht in Code und Links).
pub fn parse(src: &str, known_prefix: &dyn Fn(&str) -> bool) -> Doc {
    let mut d = super::gfm::parse(src, &super::gfm::GfmOpts::default());
    super::gfm::mark_ticket_refs(&mut d, known_prefix);
    d
}

/// Parst Markdown ohne Ticket-Verweise.
pub fn parse_plain(src: &str) -> Doc {
    super::gfm::parse(src, &super::gfm::GfmOpts::default())
}

/// Reiner Text eines Inline-Abschnitts (für Tests und Spaltenbreiten).
pub fn inline_text(inlines: &[Inline]) -> String {
    let mut s = String::new();
    for i in inlines {
        match i {
            Inline::Text(t) | Inline::Code(t) | Inline::TicketRef(t) | Inline::Math(t) | Inline::Html(t) => s.push_str(t),
            Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => s.push_str(&inline_text(c)),
            Inline::Image { alt, .. } => s.push_str(alt),
            Inline::FootnoteRef { n, .. } => s.push_str(&format!("[{n}]")),
            Inline::Link { text, .. } => s.push_str(&inline_text(text)),
            Inline::SoftBreak => s.push(' '),
            Inline::HardBreak => s.push('\n'),
        }
    }
    s
}

/// Anker einer Überschrift wie bei GitHub (#526): klein geschrieben, Leerzeichen → `-`, Satzzeichen außer `-` und `_`
/// entfallen (Buchstaben und Ziffern aller Schriften bleiben). Doppelte Anker nummeriert [`unique_slugs`].
pub fn slug(text: &str) -> String {
    text.trim()
        .chars()
        .filter_map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                Some(c.to_lowercase().collect::<String>())
            } else if c == ' ' {
                Some("-".to_string())
            } else {
                None
            }
        })
        .collect()
}

/// Anker aller Überschriften in Reihenfolge (doppelte bekommen `-1`, `-2` … wie bei GitHub).
pub fn unique_slugs<'a>(titles: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    titles
        .into_iter()
        .map(|t| {
            let s = slug(t);
            let n = seen.entry(s.clone()).or_insert(0);
            let out = if *n == 0 { s.clone() } else { format!("{s}-{n}") };
            *n += 1;
            out
        })
        .collect()
}

/// Nur diese Adressarten werden von der Oberfläche angeklickt/geöffnet (kein `file:`, keine Programme).
pub fn is_safe_url(url: &str) -> bool {
    let u = url.trim();
    let lower = u.to_ascii_lowercase();
    (lower.starts_with("http://") && u.len() > 7)
        || (lower.starts_with("https://") && u.len() > 8)
        || (lower.starts_with("mailto:") && u.len() > 7)
}

// ───────────────────────────── Tests ─────────────────────────────

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn p(s: &str) -> Doc {
        parse_plain(s)
    }
    fn pt(s: &str) -> Doc {
        parse(s, &|x| x == "PAN" || x == "DEV")
    }
    fn t(s: &str) -> Inline {
        Inline::Text(s.to_string())
    }
    fn para(d: &Doc) -> &Vec<Inline> {
        match d.blocks.first() {
            Some(Block::Paragraph(v)) => v,
            other => panic!("kein Absatz: {other:?}"),
        }
    }

    #[test]
    fn empty_and_blank() {
        assert!(p("").blocks.is_empty());
        assert!(p("\n\n   \n").blocks.is_empty());
    }

    #[test]
    fn headings() {
        let d = p("# A\n## B ##\n### C\n#### D\n#NoHeading\n####### too many");
        assert_eq!(d.blocks.len(), 5); // die letzten beiden Zeilen bilden einen Absatz
        assert_eq!(d.blocks[0], Block::Heading { level: 1, inlines: vec![t("A")] });
        assert_eq!(d.blocks[1], Block::Heading { level: 2, inlines: vec![t("B")] });
        assert_eq!(d.blocks[2], Block::Heading { level: 3, inlines: vec![t("C")] });
        assert_eq!(d.blocks[3], Block::Heading { level: 4, inlines: vec![t("D")] });
        assert!(matches!(d.blocks[4], Block::Paragraph(_)));
        // leere Überschrift
        assert_eq!(p("#").blocks[0], Block::Heading { level: 1, inlines: vec![] });
    }

    #[test]
    fn emphasis_basic() {
        let d = p("a **b** *c* ***d*** `e` f");
        assert_eq!(
            para(&d),
            &vec![
                t("a "),
                Inline::Bold(vec![t("b")]),
                t(" "),
                Inline::Italic(vec![t("c")]),
                t(" "),
                Inline::Italic(vec![Inline::Bold(vec![t("d")])]),
                t(" "),
                Inline::Code("e".into()),
                t(" f"),
            ]
        );
        assert_eq!(para(&p("__fett__ und _kursiv_")), &vec![Inline::Bold(vec![t("fett")]), t(" und "), Inline::Italic(vec![t("kursiv")])]);
    }

    #[test]
    fn emphasis_nesting_and_edges() {
        let d = p("*a **b** c*");
        assert_eq!(para(&d), &vec![Inline::Italic(vec![t("a "), Inline::Bold(vec![t("b")]), t(" c")])]);
        // Snake-Case bleibt unverändert
        assert_eq!(para(&p("snake_case_name")), &vec![t("snake_case_name")]);
        // nicht geschlossen
        assert_eq!(para(&p("**offen")), &vec![t("**offen")]);
        assert_eq!(para(&p("a * b * c")), &vec![t("a * b * c")]);
        // Escapes
        assert_eq!(para(&p(r"\*kein\* fett")), &vec![t("*kein* fett")]);
        // Kursiv mitten im Wort mit *
        assert_eq!(para(&p("un*glaub*lich")), &vec![t("un"), Inline::Italic(vec![t("glaub")]), t("lich")]);
    }

    #[test]
    fn code_spans() {
        assert_eq!(para(&p("`a*b*c`")), &vec![Inline::Code("a*b*c".into())]);
        assert_eq!(para(&p("``a`b``")), &vec![Inline::Code("a`b".into())]);
        assert_eq!(para(&p("`offen")), &vec![t("`offen")]);
        assert_eq!(para(&p("` x `")), &vec![Inline::Code("x".into())]);
    }

    #[test]
    fn code_blocks() {
        let d = p("```rust\nfn main() {}\n\n# kein Titel\n```\nnach");
        assert_eq!(d.blocks[0], Block::CodeBlock { lang: "rust".into(), code: "fn main() {}\n\n# kein Titel".into() });
        assert!(matches!(d.blocks[1], Block::Paragraph(_)));
        // nicht geschlossen: bis zum Ende
        let d = p("```\nabc\n- x");
        assert_eq!(d.blocks, vec![Block::CodeBlock { lang: "".into(), code: "abc\n- x".into() }]);
        // Tilden und längere Zäune
        let d = p("````\n```\ninnen\n```\n````");
        assert_eq!(d.blocks, vec![Block::CodeBlock { lang: "".into(), code: "```\ninnen\n```".into() }]);
        let d = p("~~~\nx\n~~~");
        assert_eq!(d.blocks, vec![Block::CodeBlock { lang: "".into(), code: "x".into() }]);
        // leerer Block
        assert_eq!(p("```\n```").blocks, vec![Block::CodeBlock { lang: "".into(), code: "".into() }]);
    }

    #[test]
    fn lists_flat() {
        // CommonMark (comrak, wie GitHub): ein anderes Aufzählungszeichen beginnt eine neue Liste.
        let d = p("- a\n- b\n* c\n+ d");
        let lens: Vec<usize> = d.blocks.iter().map(|b| match b {
            Block::List { ordered: false, items, .. } => items.len(),
            o => panic!("{o:?}"),
        }).collect();
        assert_eq!(lens, vec![2, 1, 1]);
        // ebenso ein anderes Trennzeichen (`.` / `)`) bei nummerierten Listen
        let d = p("1. a\n2. b\n3) c");
        match &d.blocks[0] {
            Block::List { ordered, start, items } => {
                assert!(ordered);
                assert_eq!(*start, 1);
                assert_eq!(items.len(), 2);
            }
            o => panic!("{o:?}"),
        }
        assert!(matches!(&d.blocks[1], Block::List { ordered: true, start: 3, .. }));
        let d = p("5. fünf\n6. sechs");
        assert!(matches!(&d.blocks[0], Block::List { start: 5, .. }));
        // Liste und Absatz getrennt
        let d = p("- a\n\nAbsatz");
        assert_eq!(d.blocks.len(), 2);
    }

    #[test]
    fn lists_nested() {
        let d = p("- a\n  - b\n    - c\n- d\n  1. x\n  2. y");
        let Block::List { items, .. } = &d.blocks[0] else { panic!() };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].blocks.len(), 2);
        let Block::List { items: sub, .. } = &items[0].blocks[1] else { panic!() };
        assert_eq!(sub.len(), 1);
        assert!(matches!(&sub[0].blocks[1], Block::List { .. }));
        let Block::List { ordered, items: sub2, .. } = &items[1].blocks[1] else { panic!() };
        assert!(*ordered);
        assert_eq!(sub2.len(), 2);
        // Unter nummerierten Einträgen braucht die Unterliste die Einrückung des Inhalts (CommonMark/GitHub: 3 Leerzeichen
        // bei `1. `); zwei Leerzeichen ergeben drei Listen nacheinander.
        let d = p("1. a\n   - b\n2. c");
        let Block::List { items, .. } = &d.blocks[0] else { panic!() };
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[0].blocks[1], Block::List { .. }));
        assert_eq!(p("1. a\n  - b\n2. c").blocks.len(), 3);
    }

    #[test]
    fn list_continuation_and_paragraphs() {
        // weiche Fortsetzung
        let d = p("- eins\nzwei\n- drei");
        let Block::List { items, .. } = &d.blocks[0] else { panic!() };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].blocks, vec![Block::Paragraph(vec![t("eins"), Inline::SoftBreak, t("zwei")])]);
        // mehrere Absätze im Eintrag
        let d = p("- a\n\n  b\n- c");
        let Block::List { items, .. } = &d.blocks[0] else { panic!() };
        assert_eq!(items[0].blocks.len(), 2);
        // Leerzeile zwischen Einträgen hält die Liste zusammen
        let d = p("- a\n\n- b");
        assert!(matches!(&d.blocks[0], Block::List { items, .. } if items.len() == 2));
        assert_eq!(d.blocks.len(), 1);
        // leerer Eintrag
        assert!(matches!(&p("-").blocks[0], Block::List { items, .. } if items.len() == 1));
        // Liste unterbricht Absatz
        let d = p("Text\n- a");
        assert_eq!(d.blocks.len(), 2);
        // „2.“ unterbricht keinen Absatz
        let d = p("Text\n2. kein Listenstart");
        assert_eq!(d.blocks.len(), 1);
    }

    #[test]
    fn task_lists() {
        let d = p("- [ ] offen\n- [x] fertig\n- [X] auch\n- [y] nein\n- [ ]\n1. [ ] nummeriert");
        let Block::List { items, .. } = &d.blocks[0] else { panic!() };
        assert_eq!(items[0].task, Some(false));
        assert_eq!(items[1].task, Some(true));
        assert_eq!(items[2].task, Some(true));
        assert_eq!(items[3].task, None);
        assert_eq!(items[4].task, Some(false));
        assert_eq!(items[0].blocks, vec![Block::Paragraph(vec![t("offen")])]);
        // [y] bleibt Text
        assert_eq!(items[3].blocks, vec![Block::Paragraph(vec![t("[y] nein")])]);
        // nummerierte Aufgabe steht in eigener (nummerierter) Liste
        assert!(matches!(&d.blocks[1], Block::List { ordered: true, items, .. } if items[0].task == Some(false)));
        // verschachtelte Aufgaben
        let d = p("- [ ] a\n  - [x] b");
        let Block::List { items, .. } = &d.blocks[0] else { panic!() };
        let Block::List { items: sub, .. } = &items[0].blocks[1] else { panic!() };
        assert_eq!(sub[0].task, Some(true));
    }

    #[test]
    fn quotes() {
        let d = p("> a\n> b\n>\n> c\n\nnach");
        let Block::Quote(inner) = &d.blocks[0] else { panic!() };
        assert_eq!(inner.len(), 2);
        assert!(matches!(d.blocks[1], Block::Paragraph(_)));
        // verschachtelt, mit Liste darin
        let d = p("> - a\n> - b\n>> tief");
        let Block::Quote(inner) = &d.blocks[0] else { panic!() };
        assert!(matches!(inner[0], Block::List { .. }));
        assert!(matches!(inner[1], Block::Quote(_)));
        // Zitat ohne Leerzeichen
        assert!(matches!(&p(">x").blocks[0], Block::Quote(_)));
    }

    #[test]
    fn rules() {
        assert_eq!(p("---").blocks, vec![Block::Rule]);
        assert_eq!(p("***").blocks, vec![Block::Rule]);
        assert_eq!(p("* * *").blocks, vec![Block::Rule]);
        assert_eq!(p("_____").blocks, vec![Block::Rule]);
        assert_eq!(p("a\n\n---\n\nb").blocks.len(), 3);
        assert!(matches!(p("--").blocks[0], Block::Paragraph(_)));
        // nach Text ohne Leerzeile: Überschrift 2. Ebene (Setext, CommonMark/GitHub)
        assert_eq!(p("Text\n---").blocks, vec![Block::Heading { level: 2, inlines: vec![t("Text")] }]);
    }

    #[test]
    fn tables_with_alignment() {
        let d = p("| A | B | C | D |\n|:--|:-:|--:|---|\n| 1 | 2 | 3 | 4 |\n| x | y |\n");
        let Block::Table { align, header, rows } = &d.blocks[0] else { panic!("{:?}", d.blocks) };
        assert_eq!(align, &vec![Align::Left, Align::Center, Align::Right, Align::None]);
        assert_eq!(header.len(), 4);
        assert_eq!(inline_text(&header[2]), "C");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].len(), 4); // aufgefüllt
        assert_eq!(inline_text(&rows[1][0]), "x");
        assert!(rows[1][3].is_empty());
    }

    #[test]
    fn tables_edge_cases() {
        // ohne äußere Pipes
        let d = p("a | b\n--- | ---\n1 | 2");
        assert!(matches!(&d.blocks[0], Block::Table { header, .. } if header.len() == 2));
        // Spaltenzahl passt nicht -> kein Tabellenkopf
        let d = p("a | b | c\n--- | ---\n1 | 2");
        assert!(matches!(d.blocks[0], Block::Paragraph(_)));
        // escapte Pipe und Inline-Formatierung in Zellen
        let d = p("| x |\n|---|\n| a \\| b **c** |");
        let Block::Table { rows, .. } = &d.blocks[0] else { panic!() };
        assert_eq!(rows[0][0], vec![t("a | b "), Inline::Bold(vec![t("c")])]);
        // Tabelle endet an Leerzeile
        let d = p("| x |\n|---|\n| 1 |\n\nAbsatz");
        assert_eq!(d.blocks.len(), 2);
        // nur Kopf ohne Zeilen
        let d = p("| x | y |\n|---|---|");
        assert!(matches!(&d.blocks[0], Block::Table { rows, .. } if rows.is_empty()));
        // Tabelle unterbricht einen Absatz
        let d = p("Text\n| x |\n|---|\n| 1 |");
        assert_eq!(d.blocks.len(), 2);
        assert!(matches!(d.blocks[1], Block::Table { .. }));
    }

    #[test]
    fn links() {
        let d = p("[Text](https://example.org/a_b) und [mehr **fett**](http://x.y \"Titel\")");
        let v = para(&d);
        assert_eq!(v[0], Inline::Link { text: vec![t("Text")], url: "https://example.org/a_b".into() });
        assert_eq!(v[2], Inline::Link { text: vec![t("mehr "), Inline::Bold(vec![t("fett")])], url: "http://x.y".into() });
        // kaputt: bleibt Text
        assert_eq!(para(&p("[a](b")), &vec![t("[a](b")]);
        assert_eq!(para(&p("[a] (b)")), &vec![t("[a] (b)")]);
        assert_eq!(para(&p("[a]")), &vec![t("[a]")]);
        // Klammern in der Adresse
        let d = p("[w](https://de.wikipedia.org/wiki/A_(B))");
        assert_eq!(para(&d)[0], Inline::Link { text: vec![t("w")], url: "https://de.wikipedia.org/wiki/A_(B)".into() });
        // leere Adresse
        assert!(matches!(&para(&p("[a]()"))[0], Inline::Link { url, .. } if url.is_empty()));
        // kein Link im Link: der innere gewinnt (CommonMark/GitHub), der Rest bleibt Text
        let d = p("[a [b](c)](d)");
        assert_eq!(inline_text(para(&d)), "[a b](d)");
        assert!(para(&d).iter().any(|i| matches!(i, Inline::Link { url, .. } if url == "c")));
        assert!(!para(&d).iter().any(|i| matches!(i, Inline::Link { url, .. } if url == "d")));
    }

    #[test]
    fn bare_urls_and_angle_links() {
        let d = p("Siehe https://example.org/x?a=1&b=2, danke.");
        let v = para(&d);
        assert_eq!(v[0], t("Siehe "));
        assert_eq!(v[1], Inline::Link { text: vec![t("https://example.org/x?a=1&b=2")], url: "https://example.org/x?a=1&b=2".into() });
        assert_eq!(v[2], t(", danke."));
        let d = p("(http://a.b/c) <https://d.e>");
        let v = para(&d);
        assert_eq!(v[1], Inline::Link { text: vec![t("http://a.b/c")], url: "http://a.b/c".into() });
        assert!(matches!(&v[3], Inline::Link { url, .. } if url == "https://d.e"));
        // nur das Schema reicht nicht
        assert_eq!(para(&p("http://")), &vec![t("http://")]);
        // Unterstriche in Adressen bleiben
        let d = p("http://a.b/foo_bar_baz");
        assert!(matches!(&para(&d)[0], Inline::Link { url, .. } if url == "http://a.b/foo_bar_baz"));
    }

    #[test]
    fn breaks() {
        assert_eq!(para(&p("a\nb")), &vec![t("a"), Inline::SoftBreak, t("b")]);
        assert_eq!(para(&p("a  \nb")), &vec![t("a"), Inline::HardBreak, t("b")]);
        assert_eq!(para(&p("a\\\nb")), &vec![t("a"), Inline::HardBreak, t("b")]);
        assert_eq!(para(&p("a \nb")), &vec![t("a"), Inline::SoftBreak, t("b")]);
        // CRLF und CR
        assert_eq!(para(&p("a\r\nb")), &vec![t("a"), Inline::SoftBreak, t("b")]);
        assert_eq!(para(&p("a\rb")), &vec![t("a"), Inline::SoftBreak, t("b")]);
        // Leerzeile trennt Absätze
        assert_eq!(p("a\n\nb").blocks.len(), 2);
    }

    #[test]
    fn ticket_refs_positive() {
        let d = pt("Siehe PAN-12, DEV-7. Und (PAN-3) sowie **PAN-4** und PAN-99!");
        let v = para(&d);
        let refs: Vec<&str> = v.iter().filter_map(|i| if let Inline::TicketRef(s) = i { Some(s.as_str()) } else { None }).collect();
        assert_eq!(refs, vec!["PAN-12", "DEV-7", "PAN-3", "PAN-99"]);
        // fett eingebettet
        assert!(v.iter().any(|i| matches!(i, Inline::Bold(c) if c == &vec![Inline::TicketRef("PAN-4".into())])));
        assert!(matches!(v.last(), Some(Inline::Text(s)) if s == "!"));
        // am Zeilenanfang, in Überschrift, Liste, Tabelle, Zitat
        assert!(matches!(&pt("PAN-1 geht").blocks[0], Block::Paragraph(v) if v[0] == Inline::TicketRef("PAN-1".into())));
        assert!(matches!(&pt("# PAN-1").blocks[0], Block::Heading { inlines, .. } if inlines[0] == Inline::TicketRef("PAN-1".into())));
        let d = pt("- PAN-5\n> DEV-6\n\n| a |\n|---|\n| PAN-8 |");
        let Block::List { items, .. } = &d.blocks[0] else { panic!() };
        assert_eq!(items[0].blocks, vec![Block::Paragraph(vec![Inline::TicketRef("PAN-5".into())])]);
        let Block::Table { rows, .. } = &d.blocks[2] else { panic!("{:?}", d.blocks) };
        assert_eq!(rows[0][0], vec![Inline::TicketRef("PAN-8".into())]);
        // genau 2 und 10 Buchstaben
        let long = |s: &str| parse(s, &|_| true);
        assert!(matches!(&para(&long("AB-1"))[0], Inline::TicketRef(_)));
        assert!(matches!(&para(&long("ABCDEFGHIJ-1"))[0], Inline::TicketRef(_)));
    }

    #[test]
    fn ticket_refs_negative() {
        let known = |s: &str| pt(s);
        let none = |d: &Doc| !format!("{d:?}").contains("TicketRef");
        assert!(none(&known("Code `PAN-12` hier")), "nicht in Code");
        assert!(none(&known("```\nPAN-12\n```")), "nicht im Codeblock");
        assert!(none(&known("https://x.org/PAN-12")), "nicht in Adresse");
        assert!(none(&known("[PAN-12](https://x.org)")), "nicht im Linktext");
        assert!(none(&known("[a](https://x.org/PAN-12)")), "nicht in Link-Ziel");
        assert!(none(&known("ABC-12")), "unbekanntes Kürzel");
        assert!(none(&known("pan-12")), "Kleinbuchstaben");
        assert!(none(&known("P-12")), "zu kurz");
        assert!(none(&known("ABCDEFGHIJK-1")), "zu lang (11)");
        assert!(none(&known("PAN-")), "ohne Zahl");
        assert!(none(&known("PAN12")), "ohne Bindestrich");
        assert!(none(&known("XPAN-12")), "Teil eines längeren Wortes");
        assert!(none(&known("aPAN-12")), "Wortmitte");
        assert!(none(&known("PAN-12abc")), "Buchstaben dahinter");
        assert!(none(&known("PAN-12.5")), "Versionsnummer");
        assert!(none(&known("PAN-12.txt")), "Dateiname");
        assert!(none(&known("PAN-12-3")), "weiterer Bindestrich");
        assert!(none(&known("PAN-1234567890")), "zu viele Ziffern");
        assert!(none(&known("/pfad/PAN-12")), "Pfad");
        assert!(none(&known("foo-PAN-12")), "nach Bindestrich");
        assert!(none(&parse_plain("PAN-12")), "ohne Kürzelliste nie");
    }

    #[test]
    fn robust_against_broken_input() {
        let cases = [
            "**", "*", "_", "__", "***", "****", "`", "``", "```", "[", "]", "[]", "[](", "[](]", "![", ">", ">>>>", "- ", "-", "1.", "1)", "|", "||", "|-|",
            "|a|\n|-|", "\\", "\\\n", "<", "<>", "<http", "http://", "- [", "- [ ", "#", "# ", "~~~", "***\n***", "> - [ ] > ```\n> x", "\t- a\n\t\t- b",
            "- a\n - b\n  - c\n   - d\n    - e",
        ];
        for c in cases {
            let _ = parse(c, &|_| true);
        }
        // sehr tief verschachtelt
        let deep_q = ">".repeat(10_000) + " x";
        let _ = p(&deep_q);
        let deep_l: String = (0..3000).map(|i| format!("{}- x\n", " ".repeat(i % 80))).collect();
        let _ = p(&deep_l);
        let deep_e = "*a ".repeat(20_000);
        let _ = p(&deep_e);
        let deep_e2 = "**a *b ".repeat(5_000) + &"* b** a*".repeat(5_000);
        let _ = p(&deep_e2);
        let br = "[".repeat(30_000);
        let _ = p(&br);
        let bt = "`a ".repeat(30_000);
        let _ = p(&bt);
        let tbl = "|".repeat(50_000);
        let _ = p(&tbl);
    }

    /// Einfacher Zufallsgenerator (xorshift), damit die Tests ohne Zusatzabhängigkeit streuen.
    pub(crate) struct Rng(pub u64);
    impl Rng {
        pub fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        pub fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
    }

    pub(crate) fn random_markdown(rng: &mut Rng, len: usize) -> String {
        const PIECES: &[&str] = &[
            "*", "**", "_", "__", "`", "```", "~~~", "[", "]", "(", ")", "[x](y)", "![", "<", ">", "> ", "- ", "* ", "+ ", "1. ", "2) ", "- [ ] ", "- [x] ", "#", "## ", "|", " | ", "|---|", ":--:",
            "\n", "\n\n", "\n  ", "\n\t", "  \n", "\\", "\\\n", " ", "  ", "\t", "PAN-12", "DEV-1", "ABC-9", "http://a.b/c", "https://x.y", "---", "***", "a", "bc", "Hello", "ä", "€", "😀", "\u{0}",
            "\r\n", "\r", "[ ]", "9999999999.", "PAN-", "-1",
        ];
        let mut s = String::new();
        for _ in 0..len {
            s.push_str(PIECES[rng.below(PIECES.len())]);
        }
        s
    }

    #[test]
    fn fuzz_never_panics() {
        let mut seed = [0u8; 8];
        let _ = getrandom::fill(&mut seed);
        let random_seed = u64::from_le_bytes(seed) | 1;
        for base in [0x9E3779B97F4A7C15u64, 12345, random_seed] {
            let mut rng = Rng(base);
            for _ in 0..1500 {
                let len = rng.below(40);
                let s = random_markdown(&mut rng, len);
                let r = std::panic::catch_unwind(|| {
                    let _ = parse(&s, &|x| x == "PAN" || x == "DEV");
                });
                assert!(r.is_ok(), "Panik bei Seed {base}: {s:?}");
            }
        }
        // rohe Zufallszeichen
        let mut rng = Rng(random_seed);
        for _ in 0..500 {
            let len = rng.below(200);
            let s: String = (0..len).map(|_| char::from_u32(rng.below(0x3000) as u32).unwrap_or('?')).collect();
            let _ = parse(&s, &|_| true);
        }
    }
}
