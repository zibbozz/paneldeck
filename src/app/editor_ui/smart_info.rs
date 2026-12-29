//! Smart-Modus: Hover und Signaturhilfe (#397, 3.5.0).
//!
//! Hover: nach einer Ruhe der Maus (Standard 300 ms, 100–3000 ms, abschaltbar) bzw. mit dem Kürzel `ed_hover` am
//! Cursor. Diagnosen und Dokumentation teilen ein Popup: die Diagnose oben, darunter die Dokumentation als Markdown mit
//! abgesetzten Codeblöcken. Es schließt, wenn die Maus Wort und Popup verlässt, bei einer Taste oder Esc.
//!
//! Signaturhilfe: öffnet sich nach den Auslösezeichen des Servers (abschaltbar), mit `ed_signature` immer; folgt dem
//! Tippen (neu fragen) und schließt, wenn der Cursor die Klammer verlässt. Sie steht über der Zeile, damit sie das
//! Popup der Vervollständigung nicht verdeckt.

use super::EditorUi;
use super::smart::State;
use crate::lsp::client::{Feature, Reply};
use crate::lsp::features::{Hover, SignatureHelp};
use eframe::egui::{Pos2, Rect, Vec2};
use std::ops::Range;
use std::time::{Duration, Instant};

/// So weit sucht die Signaturhilfe rückwärts nach der offenen Klammer (Zeichen).
const PAREN_SCAN: usize = 4000;

/// Offenes Hover-Popup.
pub(crate) struct HoverPopup {
    pub group: u64,
    pub doc: u64,
    /// Bildschirmpunkt, unter dem es steht.
    pub at: Pos2,
    /// Zeichenbereich, für den es gilt (die Maus darf darin bleiben).
    pub range: Range<usize>,
    /// Diagnosen an der Stelle (oben im Popup).
    pub diags: Vec<(crate::lsp::proto::Severity, String)>,
    pub hover: Option<Hover>,
    pub waiting: bool,
    ticket: u64,
    /// Über das Kürzel geöffnet (schließt nicht beim Bewegen der Maus).
    pub by_key: bool,
    /// Fläche im letzten Bild (die Maus darf hinein).
    pub rect: Option<Rect>,
    /// Größe während und kurz nach dem Ziehen am Rand (#427), bis die Einstellung sie übernommen hat.
    pub live: Option<(f32, f32)>,
    /// Die Maus zieht gerade am Rand (das Popup bleibt offen, auch wenn der Zeiger es verlässt).
    pub dragging: bool,
}

/// Offene Signaturhilfe.
pub(crate) struct SigPopup {
    pub group: u64,
    pub doc: u64,
    /// Offene Klammer (Zeichen), zu der die Hilfe gehört; `None` = ohne Klammer gefunden (schließt beim Zeilenwechsel).
    anchor: Option<usize>,
    line: usize,
    pub help: Option<SignatureHelp>,
    ticket: u64,
}

#[derive(Default)]
pub(crate) struct Info {
    pub hover: Option<HoverPopup>,
    pub sig: Option<SigPopup>,
    /// Maus ruht: (Dokument, Zeichen, seit, Punkt).
    rest: Option<(u64, usize, Instant, Pos2)>,
    /// Neue Popup-Größe (Breite, Höhe), die der Editor in `settings.json` speichern soll (#427).
    pub size_save: Option<(u32, u32)>,
}

/// Kleinste und größte Größe des Hover-Popups (#427): die Grenzen der Einstellung, oben auf den Bildschirm
/// (`screen`, abzüglich eines Rands) begrenzt – bei sehr kleinem Fenster hat die Mindestgröße Vorrang.
pub(super) fn clamp_hover_size(w: f32, h: f32, screen: Vec2) -> (f32, f32) {
    use crate::lsp::{HOVER_HEIGHT_RANGE as H, HOVER_WIDTH_RANGE as W};
    const MARGIN: f32 = 40.0;
    let one = |v: f32, (lo, hi): (u32, u32), room: f32| {
        let (lo, hi) = (lo as f32, (hi as f32).min(room - MARGIN).max(lo as f32));
        if v.is_nan() { lo } else { v.clamp(lo, hi) }
    };
    (one(w, W, screen.x), one(h, H, screen.y))
}

/// Weicht die Größe von der Standardgröße ab (dann gilt sie fest, sonst schrumpft das Popup auf den Inhalt)?
pub(super) fn is_custom_size(size: (u32, u32)) -> bool {
    size != (crate::lsp::HOVER_WIDTH_DEFAULT, crate::lsp::HOVER_HEIGHT_DEFAULT)
}

/// Unpassende offene Klammer vor `head` (in derselben Zeile oder davor, höchstens [`PAREN_SCAN`] Zeichen).
pub(super) fn open_paren(text: &[char], head: usize) -> Option<usize> {
    let mut depth = 0i32;
    let lo = head.saturating_sub(PAREN_SCAN);
    for i in (lo..head.min(text.len())).rev() {
        match text[i] {
            ')' => depth += 1,
            '(' if depth == 0 => return Some(i),
            '(' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Steht `head` noch innerhalb der Klammer bei `anchor` (dazwischen keine schließende auf gleicher Ebene)?
pub(super) fn inside_paren(text: &[char], anchor: usize, head: usize) -> bool {
    if head <= anchor || head - anchor > PAREN_SCAN || text.get(anchor) != Some(&'(') {
        return false;
    }
    let mut depth = 0i32;
    for c in &text[anchor + 1..head.min(text.len())] {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return false,
            ')' => depth -= 1,
            _ => {}
        }
    }
    true
}

/// Neu fragen nach einer Änderung bei offener Hilfe (`prev` = deren Klammer, `None` = keine Hilfe offen): Hatte die Hilfe
/// eine Klammer und es gibt jetzt keine offene mehr (`)` getippt), schließt sie – wie in VS Code. Eine äußere Klammer
/// (verschachtelter Aufruf) fragt weiter.
pub(super) fn keeps_on_retrigger(prev: Option<Option<usize>>, now: Option<usize>) -> bool {
    !matches!((prev, now), (Some(Some(_)), None))
}

/// #466: Solange der Farbwähler offen ist, gibt es kein Maus-Hover (das Popup würde den Farbwähler verdecken).
/// `delay` = Ruhezeit der Einstellung (`None` = Hover aus).
pub(super) fn hover_delay(delay: Option<Duration>, picker_open: bool) -> Option<Duration> {
    if picker_open { None } else { delay }
}

impl EditorUi {
    /// Je Bild nach dem Zeichnen des Texts: Maus über Zeichen `at` (`None` = nicht über dem Text). Fragt nach der
    /// Ruhezeit (`delay`, `None` = Hover aus); schließt das Popup, wenn die Maus Wort und Popup verlässt.
    pub(super) fn hover_pointer(&mut self, doc: u64, g: u64, at: Option<(usize, Pos2)>, pointer: Option<Pos2>, delay: Option<Duration>) -> bool {
        let Some(delay) = hover_delay(delay, self.smart.ext.picker.is_some()) else {
            self.smart.info.hover = self.smart.info.hover.take().filter(|h| h.by_key);
            self.smart.info.rest = None;
            return false;
        };
        // #427: Beim Ziehen am Rand bleibt das Popup offen, auch wenn der Zeiger es kurz verlässt.
        if self.smart.info.hover.as_ref().is_some_and(|h| h.dragging) {
            return false;
        }
        if let Some(h) = &self.smart.info.hover
            && !h.by_key
            && h.group == g
            && h.doc == doc
        {
            let on_word = at.is_some_and(|(c, _)| c >= h.range.start && c <= h.range.end);
            let on_popup = pointer.zip(h.rect).is_some_and(|(p, r)| r.expand(6.0).contains(p));
            if !on_word && !on_popup {
                self.smart.info.hover = None;
            } else {
                return false;
            }
        }
        let Some((c, p)) = at else {
            // Nur die eigene Ruhe zurücksetzen (andere Teilungen zeichnen im selben Bild ohne Maus).
            if self.smart.info.rest.is_some_and(|r| r.0 == doc) {
                self.smart.info.rest = None;
            }
            return false;
        };
        let now = Instant::now();
        match self.smart.info.rest {
            Some((d, rc, since, _)) if d == doc && rc == c => {
                if now.duration_since(since) >= delay && self.smart.info.hover.is_none() {
                    self.smart.info.rest = Some((d, rc, now + Duration::from_secs(3600), p));
                    self.hover_request(doc, g, c, p, false);
                    return false;
                }
                true
            }
            _ => {
                self.smart.info.rest = Some((doc, c, now, p));
                true
            }
        }
    }

    /// Hover für Zeichen `c` des Dokuments anfragen (Popup bei `at`). Ohne Server zeigt es nur die Diagnosen.
    pub(super) fn hover_request(&mut self, doc: u64, g: u64, c: usize, at: Pos2, by_key: bool) {
        let diags: Vec<(crate::lsp::proto::Severity, String)> = self.smart.shown.get(&doc).map(|l| l.iter().filter(|d| c >= d.range.start && c <= d.range.end.max(d.range.start + 1)).map(|d| (d.severity, d.message.clone())).take(5).collect()).unwrap_or_default();
        let range = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| crate::editor::text::word_range_at(d.rope(), c)).unwrap_or(c..c);
        let ticket = self.smart_ticket();
        let mut waiting = false;
        if matches!(self.smart.state_of(doc), State::Running(_))
            && let Some((key, uri, pos)) = self.smart_lsp_pos(doc, c)
            && let Some(cl) = self.smart.servers.client(&key)
        {
            waiting = cl.hover(&uri, pos, ticket);
        }
        if !waiting && diags.is_empty() {
            return;
        }
        self.smart.info.hover = Some(HoverPopup { group: g, doc, at, range, diags, hover: None, waiting, ticket, by_key, rect: None, live: None, dragging: false });
    }

    /// Kürzel `ed_hover`: Hover am Cursor der Gruppe (Popup unter dem Cursor `caret`).
    pub(super) fn hover_at_cursor(&mut self, g: u64, caret: Option<Pos2>) -> Option<&'static str> {
        let t = self.panes.groups.get(&g)?.active_tab()?;
        let doc = t.doc;
        let d = self.docs.get(&doc)?.doc.as_ref()?;
        let mut sels = t.view.sels.clone()?;
        d.sync(&mut sels);
        let head = sels.primary().head.min(d.len_chars());
        self.hover_request(doc, g, head, caret.unwrap_or(Pos2::ZERO), true);
        if self.smart.info.hover.is_none() {
            return Some(crate::state::t("Hier gibt es keine Information (Smart-Modus nötig).", "No information here (needs smart mode)."));
        }
        None
    }

    /// Signaturhilfe anfragen: `trigger` = Auslösezeichen, `retrigger` = nach einer Änderung bei offener Hilfe.
    pub(super) fn signature_request(&mut self, doc: u64, g: u64, trigger: Option<char>, retrigger: bool) -> bool {
        if !matches!(self.smart.state_of(doc), State::Running(_)) {
            return false;
        }
        // Klicktest 3.5.0: den getippten Stand zuerst senden. Sonst fragte die Anfrage im alten Text – `(` bzw. `,` vor
        // einem schon vorhandenen `)` lag dort hinter der Klammer, der Server meldete keine Hilfe.
        self.smart_sync(doc);
        let Some((key, uri, pos, head)) = self.smart_pos(doc, g) else { return false };
        let Some(d) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()) else { return false };
        let lo = head.saturating_sub(PAREN_SCAN);
        let text: Vec<char> = d.slice_string(lo..head).chars().collect();
        let anchor = open_paren(&text, text.len()).map(|i| i + lo);
        let line = d.char_to_line(head);
        // Klicktest 3.5.0: Nach `)` fragte die Hilfe neu, fand keine offene Klammer mehr und blieb dann „bis zum
        // Zeilenwechsel“ stehen. Hat die offene Hilfe eine Klammer, gilt: ohne offene Klammer ist sie zu Ende.
        let prev = self.smart.info.sig.as_ref().filter(|s| s.doc == doc).map(|s| s.anchor);
        if retrigger && !keeps_on_retrigger(prev, anchor) {
            self.smart.info.sig = None;
            return false;
        }
        let ticket = self.smart_ticket();
        let Some(c) = self.smart.servers.client(&key) else { return false };
        if !c.signature_help(&uri, pos, trigger, retrigger, ticket) {
            return false;
        }
        let help = self.smart.info.sig.take().filter(|s| s.doc == doc).and_then(|s| s.help);
        self.smart.info.sig = Some(SigPopup { group: g, doc, anchor, line, help, ticket });
        true
    }

    /// Nach einer Eingabe: Auslösezeichen öffnen die Hilfe (`auto`), bei offener Hilfe wird neu gefragt.
    pub(super) fn signature_after_edit(&mut self, doc: u64, g: u64, auto: bool) {
        let Some(e) = self.docs.get(&doc) else { return };
        let Some(d) = e.doc.as_ref() else { return };
        let Some(view) = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).map(|t| &t.view) else { return };
        let Some(mut sels) = view.sels.clone() else { return };
        d.sync(&mut sels);
        let head = sels.primary().head.min(d.len_chars());
        let prev = (head > 0).then(|| d.char_at(head - 1)).flatten();
        let (trig, retrig) = self.smart_signature_triggers(doc);
        let open = self.smart.info.sig.as_ref().is_some_and(|s| s.doc == doc && s.group == g);
        match prev {
            Some(ch) if auto && trig.contains(&ch) => {
                self.signature_request(doc, g, Some(ch), open);
            }
            Some(ch) if open && retrig.contains(&ch) => {
                self.signature_request(doc, g, Some(ch), true);
            }
            _ if open => {
                self.signature_request(doc, g, None, true);
            }
            _ => {}
        }
    }

    /// Je Bild: Signaturhilfe schließen, wenn der Cursor die Klammer verlassen hat (bzw. ohne Klammer die Zeile).
    pub(super) fn signature_tick(&mut self) {
        let Some(s) = &self.smart.info.sig else { return };
        let (doc, g) = (s.doc, s.group);
        let keep = (|| {
            let t = self.panes.groups.get(&g)?.active_tab()?;
            if t.doc != doc {
                return Some(false);
            }
            let d = self.docs.get(&doc)?.doc.as_ref()?;
            let mut sels = t.view.sels.clone()?;
            d.sync(&mut sels);
            let head = sels.primary().head.min(d.len_chars());
            Some(match s.anchor {
                Some(a) => {
                    let text: Vec<char> = d.slice_string(a..head.max(a).min(d.len_chars())).chars().collect();
                    inside_paren(&text, 0, head.saturating_sub(a))
                }
                None => d.char_to_line(head) == s.line,
            })
        })();
        if keep != Some(true) {
            self.smart.info.sig = None;
        }
    }

    /// Antwort einsortieren (aus [`EditorUi::smart_tick`]); `false` = gehört nicht hierher.
    pub(super) fn info_reply(&mut self, r: &Reply) -> bool {
        let ticket = match r {
            Reply::Feature { ticket, .. } | Reply::Failed { ticket, .. } => *ticket,
            _ => return false,
        };
        if let Some(hdoc) = self.smart.info.hover.as_ref().filter(|h| h.ticket == ticket).map(|h| h.doc) {
            // Bereich des Servers (Kodierung des Servers) in Zeichen, bevor das Popup geändert wird.
            let widened = match r {
                Reply::Feature { result: Feature::Hover(Some(x)), .. } => x.range.and_then(|sp| {
                    let enc = self.smart_doc_encoding(hdoc)?;
                    let d = self.docs.get(&hdoc)?.doc.as_ref()?;
                    Some(super::smart::span_to_chars(d, sp, enc))
                }),
                _ => None,
            };
            let Some(h) = self.smart.info.hover.as_mut() else { return true };
            h.waiting = false;
            if let Reply::Feature { result: Feature::Hover(Some(x)), .. } = r {
                if let Some(cr) = widened {
                    h.range = h.range.start.min(cr.start)..h.range.end.max(cr.end);
                }
                h.hover = Some(x.clone());
            }
            if h.hover.is_none() && h.diags.is_empty() {
                self.smart.info.hover = None;
            }
            return true;
        }
        if let Some(s) = self.smart.info.sig.as_mut()
            && s.ticket == ticket
        {
            match r {
                Reply::Feature { result: Feature::SignatureHelp(Some(h)), .. } => s.help = Some(h.clone()),
                // Keine Hilfe (mehr): schließen.
                Reply::Feature { result: Feature::SignatureHelp(None), .. } => self.smart.info.sig = None,
                // Fehler/Zeitgrenze: die alte Hilfe bleibt stehen.
                _ => {}
            }
            return true;
        }
        false
    }

    /// Popups schließen (Taste gedrückt, anderer Reiter …).
    pub(super) fn info_close_hover(&mut self) {
        self.smart.info.hover = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    /// #466: Bei offenem Farbwähler gibt es kein Maus-Hover, sonst bleibt die Ruhezeit der Einstellung.
    #[test]
    fn no_hover_while_color_picker_is_open() {
        let d = Some(Duration::from_millis(500));
        assert_eq!(hover_delay(d, false), d, "ohne Farbwähler unverändert");
        assert_eq!(hover_delay(None, false), None, "Hover aus bleibt aus");
        assert_eq!(hover_delay(d, true), None, "Farbwähler offen: kein Hover");
        assert_eq!(hover_delay(None, true), None);
    }

    /// #427: Die Größe des Hover-Popups bleibt zwischen Mindest- und Höchstgröße und im Bildschirm.
    #[test]
    fn hover_size_is_limited() {
        let screen = Vec2::new(1920.0, 1080.0);
        assert_eq!(clamp_hover_size(560.0, 320.0, screen), (560.0, 320.0), "Standard bleibt");
        assert_eq!(clamp_hover_size(10.0, 5.0, screen), (200.0, 80.0), "Mindestgröße");
        assert_eq!(clamp_hover_size(9999.0, 9999.0, screen), (1880.0, 1040.0), "Bildschirm minus Rand");
        assert_eq!(clamp_hover_size(9999.0, 9999.0, Vec2::new(5000.0, 5000.0)), (2000.0, 1500.0), "Grenzen der Einstellung");
        assert_eq!(clamp_hover_size(900.0, 700.0, Vec2::new(500.0, 300.0)), (460.0, 260.0), "kleines Fenster: Bildschirm minus Rand");
        assert_eq!(clamp_hover_size(900.0, 700.0, Vec2::new(220.0, 100.0)), (200.0, 80.0), "winziges Fenster: Mindestgröße gewinnt");
        assert_eq!(clamp_hover_size(f32::NAN, f32::NAN, screen), (200.0, 80.0));
        assert!(!is_custom_size((560, 320)));
        assert!(is_custom_size((561, 320)) && is_custom_size((560, 200)));
    }

    #[test]
    fn parentheses_are_found_and_left() {
        let t = ch("f(a, g(b), ");
        assert_eq!(open_paren(&t, t.len()), Some(1), "innere Klammer ist geschlossen");
        let t2 = ch("f(a, g(b");
        assert_eq!(open_paren(&t2, t2.len()), Some(6));
        assert_eq!(open_paren(&ch("x = 1"), 5), None);
        let u = ch("f(a, (b), c) + 1");
        assert!(inside_paren(&u, 1, 4));
        assert!(inside_paren(&u, 1, 9), "nach der inneren Klammer noch drin");
        assert!(!inside_paren(&u, 1, 13), "hinter der schließenden Klammer");
        assert!(!inside_paren(&u, 1, 1), "vor bzw. auf der Klammer");
        assert!(!inside_paren(&u, 0, 3), "Anker ist keine Klammer");
    }

    /// Klicktest 3.5.0: `b::helper(1, 2)` – nach `)` gibt es keine offene Klammer mehr, die Hilfe schließt (vorher blieb
    /// sie bis zum Zeilenwechsel bzw. bis Esc stehen, auch nach Ende).
    #[test]
    fn closing_paren_ends_the_help() {
        let t = ch("let x = b::helper(1, 2)");
        assert_eq!(open_paren(&t, t.len()), None);
        assert!(!keeps_on_retrigger(Some(Some(17)), None), "`)` getippt: schließt");
        assert!(keeps_on_retrigger(Some(Some(17)), Some(17)), "noch in der Klammer");
        assert!(keeps_on_retrigger(Some(Some(20)), Some(3)), "innere Klammer zu, äußerer Aufruf offen: weiter fragen");
        assert!(keeps_on_retrigger(Some(None), None), "ohne Klammer geöffnet (Kürzel): Zeilenregel bleibt");
        assert!(keeps_on_retrigger(None, None), "keine Hilfe offen");
        // Ende/Pos1/Pfeile/Klick: der Bildtakt prüft den Cursor gegen die Klammer.
        let u = ch("(1, 2) + 3");
        assert!(!inside_paren(&u, 0, u.len()), "Ende hinter der Klammer");
        assert!(!inside_paren(&u, 0, 0), "Pos1 vor der Klammer");
        assert!(inside_paren(&u, 0, 3));
    }
}
