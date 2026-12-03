//! Emmet (#444, 3.5.1): Tab expandiert eine Abkürzung vor dem Cursor (`ul>li.item*3` → HTML, `m10` → `margin: 10px;`).
//!
//! Aufbau: Der offene `emmet-language-server` (Sprachpaket) läuft zusätzlich zum Hauptserver der Sprache und bekommt den
//! Text des Dokuments wie der Adapter-Server (`smart_tick`, nur mit dem Schalter `editor.smart.emmet`). Seine Einträge
//! erscheinen nie in der normalen Vervollständigung (er ist nie Hauptserver, [`servers::EMMET`]). Beim Tab fragen wir ihn
//! nach der Vervollständigung an der Cursorposition, nehmen nur den Eintrag, dessen Bereich genau die Abkürzung vor dem
//! Cursor ersetzt, und wenden ihn als ein Rückgängig-Schritt an (Snippet-Platzhalter wie bei der Vervollständigung:
//! Cursor auf den ersten, Tab zum nächsten). Die Anfrage wartet höchstens [`WAIT`]; ohne Antwort, ohne Server oder ohne
//! passende Abkürzung bleibt Tab ein normaler Tab (Einrücken, Snippet- und Vorschlagslogik unverändert).

use super::smart::State;
use super::EditorUi;
use crate::lsp::{client, proto};
use std::ops::Range;
use std::time::Duration;

/// So lange wartet Tab höchstens auf den Emmet-Server (danach: normaler Tab). Er antwortet in wenigen Millisekunden.
pub(super) const WAIT: Duration = Duration::from_millis(150);
/// Höchstzahl Einträge, die der Server liefern darf (der gesuchte steht vorn).
const MAX_ITEMS: usize = 50;

/// Der Eintrag, der die Abkürzung genau vor dem Cursor `head` expandiert: sein Bereich endet am Cursor, ist nicht leer,
/// und der Text darin ist die Beschriftung (HTML: `ul>li`) bzw. der Filtertext (CSS: `m10`) des Eintrags. Die übrigen
/// Einträge des Servers (Vervollständigung des letzten Namens, z. B. `p>a` → `p>address`) zählen nicht.
pub(super) fn pick<'a>(items: &'a [proto::Completion], head: usize, to_chars: impl Fn(proto::Span) -> Range<usize>, slice: impl Fn(Range<usize>) -> String) -> Option<(&'a proto::Completion, Range<usize>, &'a str)> {
    items.iter().find_map(|it| {
        let (span, text) = it.text_edit.as_ref()?;
        let r = to_chars(*span);
        if r.end != head || r.start >= head {
            return None;
        }
        let typed = slice(r.clone());
        (!typed.trim().is_empty() && typed == typed.trim() && (it.label == typed || it.filter == typed)).then_some((it, r, text.as_str()))
    })
}

/// Emmet kennt die Einrückung nicht: jede Folgezeile bekommt die Einrückung der Zeile des Cursors, und führende `\t`
/// werden zur Einrückung des Dokuments (`unit`: Leerzeichen oder Tab).
pub(super) fn indent_expansion(text: &str, line_indent: &str, unit: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
            out.push_str(line_indent);
        }
        let tabs = line.chars().take_while(|c| *c == '\t').count();
        for _ in 0..tabs {
            out.push_str(unit);
        }
        out.push_str(&line[tabs..]);
    }
    out
}

impl EditorUi {
    /// Tab in der Gruppe `g`: eine Abkürzung vor dem Cursor expandieren. `true` = expandiert (Tab ist verbraucht), `false` =
    /// normaler Tab. Wartet höchstens [`WAIT`] auf den Server.
    pub(crate) fn smart_emmet_expand(&mut self, g: u64) -> bool {
        self.smart_emmet_expand_within(g, WAIT)
    }

    pub(super) fn smart_emmet_expand_within(&mut self, g: u64, wait: Duration) -> bool {
        let Some(t) = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()) else { return false };
        if t.diff.is_some() {
            return false;
        }
        let doc_id = t.doc;
        if !matches!(self.smart.state_of(doc_id), State::Running(_)) {
            return false;
        }
        let Some((ekey, uri, enc, sent)) = self.smart.emmet.get(&doc_id).map(|d| (d.key.clone(), d.uri.clone(), d.encoding, d.sent_rev)) else { return false };
        let Some(docm) = self.docs.get(&doc_id).and_then(|e| e.doc.as_ref()) else { return false };
        let Some(mut sels) = t.view.sels.clone() else { return false };
        docm.sync(&mut sels);
        if sels.len() != 1 || !sels.primary().is_empty() {
            return false;
        }
        let head = sels.primary().head.min(docm.len_chars());
        // Vor dem Cursor Text (kein Leerraum), dahinter Zeilenende, Leerraum oder `<` – nie mitten in einem Wort.
        if head == 0 || docm.char_at(head - 1).is_none_or(char::is_whitespace) || docm.char_at(head).is_some_and(|c| !(c.is_whitespace() || c == '<')) {
            return false;
        }
        let lc = crate::editor::text::pos_to_linecol(docm.rope(), head);
        let line = docm.line_string(lc.line);
        let line = line.trim_end_matches(['\n', '\r']);
        let pos = proto::Pos { line: lc.line as u32, character: enc.column_of(line, lc.col) };
        let line_indent: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let unit = docm.indent_settings().style.unit();
        let rev = docm.revision();
        let text = (sent != rev).then(|| docm.text());
        let ticket = self.smart_ticket();
        let reply = {
            let Some(c) = self.smart.servers.client(&ekey) else { return false };
            if let Some(text) = &text
                && c.change(&uri, text).is_none()
            {
                return false;
            }
            c.cancel_completions();
            if !c.complete(&uri, pos, None, ticket, MAX_ITEMS, "") {
                return false;
            }
            c.wait_reply(ticket, wait)
        };
        if text.is_some()
            && let Some(d) = self.smart.emmet.get_mut(&doc_id)
        {
            d.sent_rev = rev;
        }
        let Some(client::Reply::Completions { items, .. }) = reply else { return false };
        let Some(docm) = self.docs.get(&doc_id).and_then(|e| e.doc.as_ref()) else { return false };
        let Some((item, range, expansion)) = pick(&items, head, |s| super::smart::span_to_chars(docm, s, enc), |r| docm.slice_string(r)) else { return false };
        let (item, range, expansion) = (item.clone(), range, indent_expansion(expansion, &line_indent, &unit));
        let start = range.start;
        if !self.smart_apply_item(doc_id, g, start, &item, enc, Some((range, expansion)), None) {
            return false;
        }
        self.smart_close_completion();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(label: &str, filter: Option<&str>, span: ((u32, u32), (u32, u32)), text: &str) -> proto::Completion {
        let p = |(line, character)| proto::Pos { line, character };
        proto::Completion {
            label: label.to_string(),
            kind: Default::default(),
            detail: Some("Emmet Abbreviation".into()),
            documentation: None,
            filter: filter.unwrap_or(label).to_string(),
            sort: label.to_string(),
            insert: label.to_string(),
            text_edit: Some((proto::Span { start: p(span.0), end: p(span.1) }, text.to_string())),
            additional: Vec::new(),
            snippet: true,
            preselect: false,
            ..Default::default()
        }
    }

    #[test]
    fn only_the_item_that_replaces_the_abbreviation_before_the_cursor_is_taken() {
        // Zeile 1 = „  p>a“, Cursor hinter dem „a“ (Zeichen 5): Bereich 2..5, wie der echte Server antwortet
        let line = "  p>a";
        let to_chars = |s: proto::Span| s.start.character as usize..s.end.character as usize;
        let slice = |r: Range<usize>| line.chars().skip(r.start).take(r.len()).collect::<String>();
        let items = vec![
            item("address", None, ((1, 2), (1, 5)), "<p>\n\t<address>${0}</address>\n</p>"),
            item("p>a", None, ((1, 2), (1, 5)), "<p><a href=\"${1}\">${0}</a></p>"),
            item("x", None, ((1, 2), (1, 4)), "nein"),
        ];
        let (it, r, text) = pick(&items, 5, to_chars, slice).expect("Treffer");
        assert_eq!((it.label.as_str(), r, text), ("p>a", 2..5, "<p><a href=\"${1}\">${0}</a></p>"), "nur der Eintrag, dessen Beschriftung die Abkürzung ist");
        // CSS: Beschriftung = Ergebnis, Filtertext = Abkürzung
        let line = "  m10";
        let slice = |r: Range<usize>| line.chars().skip(r.start).take(r.len()).collect::<String>();
        let css = vec![item("margin: 10px;", Some("m10"), ((1, 2), (1, 5)), "margin: 10px;")];
        assert_eq!(pick(&css, 5, to_chars, slice).map(|x| x.2), Some("margin: 10px;"));
        // der Bereich endet nicht am Cursor / ist leer / enthält Leerraum außen: kein Treffer
        assert!(pick(&css, 4, to_chars, slice).is_none());
        let empty = vec![item("m10", None, ((1, 5), (1, 5)), "x")];
        assert!(pick(&empty, 5, to_chars, slice).is_none());
        assert!(pick(&[], 5, to_chars, slice).is_none());
        let spaced = vec![item(" m1", None, ((1, 1), (1, 5)), "x")];
        assert!(pick(&spaced, 5, to_chars, |_| " m10".into()).is_none());
    }

    #[test]
    fn the_expansion_follows_the_indentation_of_the_line_and_the_document() {
        let t = "<ul>\n\t<li class=\"item\">${1}</li>\n\t<li class=\"item\">${0}</li>\n</ul>";
        assert_eq!(indent_expansion(t, "  ", "    "), "<ul>\n      <li class=\"item\">${1}</li>\n      <li class=\"item\">${0}</li>\n  </ul>");
        assert_eq!(indent_expansion(t, "\t", "\t"), "<ul>\n\t\t<li class=\"item\">${1}</li>\n\t\t<li class=\"item\">${0}</li>\n\t</ul>");
        assert_eq!(indent_expansion(t, "", "  "), "<ul>\n  <li class=\"item\">${1}</li>\n  <li class=\"item\">${0}</li>\n</ul>");
        // eine Zeile bleibt unverändert; Tabs mitten in der Zeile auch
        assert_eq!(indent_expansion("margin: 10px;", "    ", "  "), "margin: 10px;");
        assert_eq!(indent_expansion("a\tb", "  ", "  "), "a\tb");
        // tief verschachtelt
        assert_eq!(indent_expansion("<a>\n\t<b>\n\t\t<c></c>\n\t</b>\n</a>", " ", "  "), "<a>\n   <b>\n     <c></c>\n   </b>\n </a>");
    }
}
