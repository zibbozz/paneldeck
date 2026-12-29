//! Smart-Modus, Strg+Klick sichtbar machen (#428, 3.5.1) und Verwendungen statt Sprung (#429): Bei gedrückter Strg-Taste
//! zeigt ein Symbol unter der Maus die Hand und eine Unterstreichung wie ein Link – aber nur, wenn der Sprachserver dort
//! eine Definition meldet. Die Anfrage kommt erst nach einer kurzen Ruhe der Maus, höchstens eine läuft gleichzeitig,
//! und die Antwort wird je Wort zwischengespeichert (bis sich der Text ändert). Was die Antwort bedeutet (Deklaration
//! oder Verwendung), entscheiden die reinen Funktionen unten; sie sind ohne Oberfläche getestet.

use super::EditorUi;
use super::smart::State;
use super::smart_nav::Ask;
use crate::lsp::client::Feature;
use crate::lsp::features::{FeatureKind, Location};
use crate::lsp::proto::Pos;
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::time::{Duration, Instant};

/// So lange muss die Maus auf demselben Wort ruhen (Strg gedrückt), bevor der Server gefragt wird.
pub(super) const LINK_REST: Duration = Duration::from_millis(120);
/// Eine Anfrage ohne Antwort blockiert nach dieser Zeit nicht mehr.
const INFLIGHT_MAX: Duration = Duration::from_secs(3);
/// Eine fehlgeschlagene Anfrage (Server nicht bereit) wird nach dieser Zeit wiederholt.
const FAIL_TTL: Duration = Duration::from_secs(5);
/// Höchstzahl der gemerkten Wörter.
const CACHE_MAX: usize = 512;

/// Gemerkte Antwort für ein Wort.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Cached {
    /// Stand des Textes, für den sie gilt.
    pub rev: u64,
    /// Strg+Klick kann hier etwas tun.
    pub link: bool,
    /// Bis wann sie gilt (Fehlschläge nur kurz).
    pub until: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct LinkState {
    /// Maus ruht: (Dokument, Wortanfang, seit).
    rest: Option<(u64, usize, Instant)>,
    /// Laufende Anfrage: (Ticket, seit).
    pub(super) inflight: Option<(u64, Instant)>,
    cache: HashMap<(u64, usize), Cached>,
    /// Was im nächsten Bild unterstrichen wird: (Dokument, Zeichenbereich).
    pub active: Option<(u64, Range<usize>)>,
}

/// Darf jetzt gefragt werden? `rest` = seit wann die Maus auf dem Wort ruht, `inflight` = seit wann eine Anfrage läuft.
pub(super) fn may_ask(rest: Option<Instant>, inflight: Option<Instant>, now: Instant) -> bool {
    rest.is_some_and(|r| now.duration_since(r) >= LINK_REST) && inflight.is_none_or(|s| now.duration_since(s) >= INFLIGHT_MAX)
}

/// Gilt die gemerkte Antwort noch?
pub(super) fn cache_valid(c: &Cached, rev: u64, now: Instant) -> bool {
    c.rev == rev && c.until.is_none_or(|u| now < u)
}

/// Liegt `pos` im markierten Namen des Ziels (Anfang und Ende eingeschlossen)?
pub(super) fn selection_hit(l: &Location, pos: Pos) -> bool {
    l.selection.start <= pos && pos <= l.selection.end
}

/// Zeigt die Definition-Antwort auf die Stelle `pos` selbst? Dann steht der Cursor auf der Deklaration (#429).
/// `here` sagt, ob ein Pfad das Dokument der Anfrage ist.
pub(super) fn points_at(locs: &[Location], pos: Pos, here: impl Fn(&Path) -> bool) -> bool {
    locs.iter().any(|l| l.path.as_deref().is_some_and(&here) && selection_hit(l, pos))
}

/// Ist das Wort ein Name (Buchstaben, Ziffern, Unterstrich)?
pub(super) fn is_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Ausgang der Verwendungssuche.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum UsagesOutcome {
    /// Keine Verwendung.
    None,
    /// Genau eine, direkt hinspringen.
    Jump(usize),
    /// Mehrere: Liste.
    List,
}

/// `openable[i]` = Eintrag i hat einen Pfad, der sich öffnen lässt.
pub(super) fn usages_outcome(openable: &[bool]) -> UsagesOutcome {
    match openable.len() {
        0 => UsagesOutcome::None,
        1 if openable[0] => UsagesOutcome::Jump(0),
        _ => UsagesOutcome::List,
    }
}

impl EditorUi {
    /// Je Bild: Strg gedrückt und Maus über Zeichen `at`? Dann Link-Zustand nachführen (für das nächste Bild) und bei
    /// Bedarf den Server fragen. `usages` = Einstellung „Verwendungen zeigen“. Liefert „bald neu zeichnen“.
    pub(super) fn link_pointer(&mut self, doc: u64, at: Option<usize>, ctrl: bool, usages: bool) -> bool {
        let clear = |s: &mut LinkState| {
            s.active = None;
            s.rest = None;
        };
        let (Some(c), true) = (at, ctrl) else {
            clear(&mut self.smart.nav.link);
            return false;
        };
        if !matches!(self.smart.state_of(doc), State::Running(_)) {
            clear(&mut self.smart.nav.link);
            return false;
        }
        let Some(d) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()) else { return false };
        let rope = d.rope();
        let word = crate::editor::text::word_range_at(rope, c);
        let end = word.end.min(rope.len_chars());
        let text: String = rope.slice(word.start.min(end)..end).to_string();
        // Nur über dem Wort selbst, nicht dahinter (Zeilenende) und nicht über Satzzeichen.
        if !is_name(&text) || c >= word.end {
            clear(&mut self.smart.nav.link);
            return false;
        }
        let rev = d.revision();
        let now = Instant::now();
        let key = (doc, word.start);
        if let Some(h) = self.smart.nav.link.cache.get(&key).filter(|h| cache_valid(h, rev, now)) {
            self.smart.nav.link.active = h.link.then(|| (doc, word));
            return false;
        }
        self.smart.nav.link.active = None;
        let since = match self.smart.nav.link.rest {
            Some((d, s, since)) if d == doc && s == word.start => since,
            _ => {
                self.smart.nav.link.rest = Some((doc, word.start, now));
                now
            }
        };
        let inflight = self.smart.nav.link.inflight.map(|(_, s)| s);
        if !may_ask(Some(since), inflight, now) {
            return true;
        }
        let Some((srv, uri, pos)) = self.smart_lsp_pos(doc, c) else { return false };
        let ticket = self.smart_ticket();
        let asked = self.smart.servers.client(&srv).is_some_and(|cl| cl.goto(FeatureKind::Definition, &uri, pos, ticket));
        if !asked {
            self.link_store(doc, word.start, rev, false, Some(now + FAIL_TTL));
            return false;
        }
        self.smart.nav.link.inflight = Some((ticket, now));
        self.smart.nav.asked.insert(ticket, (doc, Ask::Link { word, pos, rev, usages }));
        true
    }

    fn link_store(&mut self, doc: u64, start: usize, rev: u64, link: bool, until: Option<Instant>) {
        let l = &mut self.smart.nav.link;
        if l.cache.len() >= CACHE_MAX {
            l.cache.clear();
        }
        l.cache.insert((doc, start), Cached { rev, link, until });
    }

    /// Antwort auf eine Link-Anfrage einsortieren.
    pub(super) fn link_reply(&mut self, ticket: u64, doc: u64, word: Range<usize>, pos: Pos, rev: u64, usages: bool, result: Option<&Feature>) {
        if self.smart.nav.link.inflight.is_some_and(|(t, _)| t == ticket) {
            self.smart.nav.link.inflight = None;
        }
        let Some(Feature::Locations(locs)) = result else {
            // Fehlschlag: nur kurz merken, damit es nicht in jedem Bild neu gefragt wird.
            self.link_store(doc, word.start, rev, false, Some(Instant::now() + FAIL_TTL));
            return;
        };
        let jumpable = locs.iter().any(|l| l.path.is_some());
        let decl = points_at(locs, pos, |p| self.doc_for_path(p) == Some(doc));
        // Auf der Deklaration ist der Link nur da, wenn Strg+Klick Verwendungen zeigt (sonst spränge es auf sich selbst).
        let link = jumpable && (!decl || usages);
        self.link_store(doc, word.start, rev, link, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::proto::Span;

    fn loc(path: Option<&str>, sl: u32, sc: u32, el: u32, ec: u32) -> Location {
        let span = Span { start: Pos { line: sl, character: sc }, end: Pos { line: el, character: ec } };
        Location { uri: "file:///x".into(), path: path.map(Into::into), inside_root: true, range: span, selection: span, origin: None }
    }
    fn p(line: u32, character: u32) -> Pos {
        Pos { line, character }
    }

    #[test]
    fn declaration_is_recognised_by_the_name_range_including_both_ends() {
        let here = |q: &Path| q == Path::new("a.rs");
        let locs = vec![loc(Some("a.rs"), 3, 4, 3, 9)];
        assert!(points_at(&locs, p(3, 4), here), "Anfang");
        assert!(points_at(&locs, p(3, 6), here), "Mitte");
        assert!(points_at(&locs, p(3, 9), here), "Ende");
        assert!(!points_at(&locs, p(3, 10), here));
        assert!(!points_at(&locs, p(2, 6), here));
    }

    #[test]
    fn usage_points_elsewhere_so_it_is_not_a_declaration() {
        let here = |q: &Path| q == Path::new("a.rs");
        // Verwendung in Zeile 10, Definition in Zeile 3 derselben Datei.
        assert!(!points_at(&[loc(Some("a.rs"), 3, 4, 3, 9)], p(10, 5), here));
        // Gleiche Stelle, aber andere Datei: keine Deklaration.
        assert!(!points_at(&[loc(Some("b.rs"), 10, 4, 10, 9)], p(10, 5), here));
        // Ziel ohne Pfad (anderes Schema) zählt nie.
        assert!(!points_at(&[loc(None, 10, 4, 10, 9)], p(10, 5), here));
        assert!(!points_at(&[], p(10, 5), here));
    }

    #[test]
    fn several_targets_one_of_them_on_the_spot_is_a_declaration() {
        let here = |q: &Path| q == Path::new("a.rs");
        let locs = vec![loc(Some("b.rs"), 1, 0, 1, 3), loc(Some("a.rs"), 7, 2, 7, 6)];
        assert!(points_at(&locs, p(7, 3), here));
    }

    #[test]
    fn usages_outcome_one_many_none() {
        assert_eq!(usages_outcome(&[]), UsagesOutcome::None);
        assert_eq!(usages_outcome(&[true]), UsagesOutcome::Jump(0));
        assert_eq!(usages_outcome(&[false]), UsagesOutcome::List, "eine nicht zu öffnende Verwendung: Liste, kein Sprung");
        assert_eq!(usages_outcome(&[true, true]), UsagesOutcome::List);
    }

    #[test]
    fn names_only() {
        assert!(is_name("foo_1"));
        assert!(is_name("größe"));
        assert!(!is_name(""));
        assert!(!is_name("(("));
        assert!(!is_name("a.b"));
        assert!(!is_name("  "));
    }

    #[test]
    fn asking_waits_for_the_rest_and_one_request_at_a_time() {
        let t0 = Instant::now();
        let later = t0 + LINK_REST + Duration::from_millis(1);
        assert!(!may_ask(None, None, later), "ohne Ruhe nie");
        assert!(!may_ask(Some(t0), None, t0 + LINK_REST / 2), "zu früh");
        assert!(may_ask(Some(t0), None, later));
        assert!(!may_ask(Some(t0), Some(t0), later), "eine läuft noch");
        assert!(may_ask(Some(t0), Some(t0), t0 + INFLIGHT_MAX + Duration::from_millis(1)), "hängende Anfrage blockiert nicht ewig");
    }

    #[test]
    fn cache_follows_text_changes_and_failures_expire() {
        let now = Instant::now();
        let ok = Cached { rev: 5, link: true, until: None };
        assert!(cache_valid(&ok, 5, now));
        assert!(!cache_valid(&ok, 6, now), "Text geändert");
        let fail = Cached { rev: 5, link: false, until: Some(now + FAIL_TTL) };
        assert!(cache_valid(&fail, 5, now));
        assert!(!cache_valid(&fail, 5, now + FAIL_TTL + Duration::from_millis(1)));
    }
}
