//! Ende zu Ende mit dem Ersatz-Server (`examples/fake_lsp.rs`, #444): Tab expandiert die Abkürzung `ul>li` vor dem Cursor (ein
//! Rückgängig-Schritt, Einrückung der Zeile, Cursor auf dem ersten Platzhalter), bleibt ein normaler Tab ohne Schalter, ohne
//! Abkürzung, mitten im Wort, mit Auswahl und bei einem Server, der nicht antwortet. Ohne den Ersatz-Server übersprungen.

use super::smart::State;
use super::{EditorPrefs, EditorUi};
use crate::editor::syntax::Mode;
use crate::editor::{Selection, Selections};
use crate::lsp::{self, client, servers};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Frist der Tests: der Rechner ist beim Testlauf ausgelastet, der echte Tab wartet [`super::smart_emmet::WAIT`].
const LONG: Duration = Duration::from_secs(5);

struct Env {
    ed: EditorUi,
    prefs: EditorPrefs,
    settings: lsp::SmartSettings,
    data: PathBuf,
    dir: PathBuf,
}

impl Env {
    fn tick(&mut self) {
        self.ed.smart_tick(&self.prefs, &self.settings, &self.data);
    }

    fn until(&mut self, what: &str, done: impl Fn(&EditorUi) -> bool) {
        let t0 = Instant::now();
        while !done(&self.ed) {
            self.tick();
            assert!(t0.elapsed() < Duration::from_secs(10), "Zeitüberschreitung: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Datei öffnen, in den Smart-Modus schalten und warten, bis Haupt- und (falls an) Emmet-Server sie kennen.
    fn open_smart(&mut self, p: &Path) -> u64 {
        let id = self.ed.open_path(p, false);
        self.ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&self.prefs);
        self.ed.set_doc_mode(id, Some(Mode::Smart));
        self.until("Server läuft", |ed| matches!(ed.smart.state_of(id), State::Running(_)) && ed.smart_doc_info(id).is_some());
        if self.settings.emmet {
            self.until("Emmet-Server bereit", |ed| {
                ed.smart.emmet.get(&id).and_then(|d| ed.smart.servers.entries.get(&d.key)).and_then(|e| e.client.as_ref()).is_some_and(|c| c.state == client::State::Ready && c.caps.completion)
            });
        }
        id
    }

    fn text(&self, id: u64) -> String {
        self.ed.docs[&id].text().unwrap()
    }

    fn select(&mut self, a: usize, b: usize) {
        let g = self.ed.panes.focused;
        let idx = self.ed.panes.groups[&g].active;
        let (Some(v), Some(e)) = self.ed.view_doc_mut(g, idx) else { panic!("Ansicht") };
        let d = e.doc.as_ref().unwrap();
        v.sync(d);
        v.sels = Some(if a == b { d.new_selections(a) } else { Selections::single(Selection::new(a, b)) });
    }

    fn head(&mut self) -> usize {
        let g = self.ed.panes.focused;
        let idx = self.ed.panes.groups[&g].active;
        let (Some(v), Some(e)) = self.ed.view_doc_mut(g, idx) else { panic!("Ansicht") };
        let d = e.doc.as_ref().unwrap();
        v.sync(d);
        v.sels.clone().unwrap().primary().head
    }

    fn unit(&self, id: u64) -> String {
        self.ed.docs[&id].doc.as_ref().unwrap().indent_settings().style.unit()
    }
}

fn setup(name: &str, emmet: bool) -> Option<Env> {
    let exe = crate::lsp::client::tests::fake_server_exe()?;
    let dir = crate::lsp::client::tests::temp_root().join(format!("pd-smart-emmet-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let proj = dir.join("proj");
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    std::fs::write(proj.join("package.json"), "{}\n").unwrap();
    std::fs::write(proj.join("emmet.html"), "ul>li").unwrap();
    std::fs::write(proj.join("emmet2.html"), "<body>\n  ul>li").unwrap();
    std::fs::write(proj.join("slowemmet.html"), "ul>li").unwrap();
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut ed = EditorUi::default();
    ed.smart.test_resolve = Some(servers::Launch { program: exe.clone(), args: vec![], found: exe, rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None });
    ed.smart_trust(&proj, &data).unwrap();
    let settings = lsp::SmartSettings { emmet, ..lsp::SmartSettings::default() };
    Some(Env { ed, prefs: EditorPrefs { smart_emmet: emmet, ..EditorPrefs::default() }, settings, data, dir })
}

#[test]
fn tab_expands_the_abbreviation_before_the_cursor_as_one_undo_step() {
    let Some(mut env) = setup("expand", true) else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    let proj = env.dir.join("proj");
    let id = env.open_smart(&proj.join("emmet.html"));
    let g = env.ed.panes.focused;
    let unit = env.unit(id);
    env.select(5, 5);
    assert!(env.ed.smart_emmet_expand_within(g, LONG), "Abkürzung vor dem Cursor");
    assert_eq!(env.text(id), format!("<ul>\n{unit}<li></li>\n{unit}<li></li>\n</ul>"), "Tab-Zeichen der Abkürzung = Einrückung des Dokuments");
    // Cursor auf dem ersten Platzhalter ($1, in `<li>…</li>`), ein zweiter Stopp ($0) wartet
    let u = unit.chars().count();
    assert_eq!(env.head(), 5 + u + 4, "hinter `<li>` der ersten Zeile");
    assert!(env.ed.smart.snippet.is_some(), "Tab geht weiter zum nächsten Platzhalter");
    assert!(env.ed.smart_next_stop());
    assert_eq!(env.head(), 5 + u + 4 + "</li>\n".len() + u + 4, "hinter `<li>` der zweiten Zeile");
    // ein Rückgängig-Schritt
    assert!(env.ed.docs.get_mut(&id).unwrap().undo_user());
    assert_eq!(env.text(id), "ul>li");
}

#[test]
fn the_expansion_follows_the_indentation_of_the_line() {
    let Some(mut env) = setup("indent", true) else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    let proj = env.dir.join("proj");
    let id = env.open_smart(&proj.join("emmet2.html"));
    let g = env.ed.panes.focused;
    let unit = env.unit(id);
    let end = env.text(id).chars().count();
    env.select(end, end);
    assert!(env.ed.smart_emmet_expand_within(g, LONG));
    assert_eq!(env.text(id), format!("<body>\n  <ul>\n  {unit}<li></li>\n  {unit}<li></li>\n  </ul>"), "Folgezeilen mit der Einrückung der Zeile");
}

#[test]
fn tab_stays_a_normal_tab_without_a_switch_an_abbreviation_a_clean_word_end_or_an_answer() {
    // Schalter aus: der Emmet-Server wird gar nicht erst gestartet
    let Some(mut off) = setup("off", false) else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    let proj = off.dir.join("proj");
    let id = off.open_smart(&proj.join("emmet.html"));
    let g = off.ed.panes.focused;
    for _ in 0..20 {
        off.tick();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(off.ed.smart.emmet.is_empty(), "kein Emmet-Dokument ohne Schalter");
    assert!(off.ed.smart.servers.entries.keys().all(|k| k.0 != servers::EMMET), "kein Emmet-Server ohne Schalter");
    off.select(5, 5);
    assert!(!off.ed.smart_emmet_expand(g));
    assert_eq!(off.text(id), "ul>li");

    // Schalter an: nur die richtige Stelle zählt
    let Some(mut env) = setup("cases", true) else { return };
    let proj = env.dir.join("proj");
    let id = env.open_smart(&proj.join("emmet.html"));
    let g = env.ed.panes.focused;
    env.select(0, 0);
    assert!(!env.ed.smart_emmet_expand(g), "am Zeilenanfang steht nichts davor");
    env.select(3, 3);
    assert!(!env.ed.smart_emmet_expand(g), "mitten im Wort");
    env.select(1, 5);
    assert!(!env.ed.smart_emmet_expand(g), "mit Auswahl");
    assert_eq!(env.text(id), "ul>li", "nichts verändert");
    // Server antwortet nicht: kurze Frist, dann normaler Tab
    let slow = env.open_smart(&proj.join("slowemmet.html"));
    env.select(5, 5);
    let t0 = Instant::now();
    assert!(!env.ed.smart_emmet_expand_within(env.ed.panes.focused, Duration::from_millis(120)));
    assert!(t0.elapsed() < Duration::from_secs(2), "hängt nicht: {:?}", t0.elapsed());
    assert_eq!(env.text(slow), "ul>li");
    // und eine Datei in einer Sprache ohne Emmet (Rust) bekommt keinen Emmet-Eintrag
    std::fs::write(proj.join("emmet.rs"), "ul>li").unwrap();
    let rs = env.ed.open_path(&proj.join("emmet.rs"), false);
    env.ed.docs.get_mut(&rs).unwrap().ensure_loaded_now(&env.prefs);
    env.ed.set_doc_mode(rs, Some(Mode::Smart));
    for _ in 0..30 {
        env.tick();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!env.ed.smart.emmet.contains_key(&rs), "keine Emmet-Sprache");
}
