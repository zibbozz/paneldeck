//! Ende zu Ende mit dem Ersatz-Server (`examples/fake_lsp.rs`): Symbol im Projekt suchen (#433, `workspace/symbol`) und
//! Auswahl erweitern/verkleinern (#435, `textDocument/selectionRange`). Ohne den Ersatz-Server übersprungen.

use super::smart::State;
use super::{EditorPrefs, EditorUi};
use crate::editor::syntax::Mode;
use crate::lsp::features::FeatureKind;
use crate::lsp::{self, servers};
use crate::state::Lang;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

    /// Ticken, bis `done` gilt (höchstens 10 s).
    fn until(&mut self, what: &str, done: impl Fn(&EditorUi) -> bool) {
        let t0 = Instant::now();
        while !done(&self.ed) {
            self.tick();
            assert!(t0.elapsed() < Duration::from_secs(10), "Zeitüberschreitung: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn open_smart(&mut self, p: &Path) -> u64 {
        let id = self.ed.open_path(p, false);
        self.ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&self.prefs);
        self.ed.set_doc_mode(id, Some(Mode::Smart));
        self.until("Server läuft", |ed| matches!(ed.smart.state_of(id), State::Running(_)) && ed.smart_doc_info(id).is_some());
        self.until("Server bereit", |ed| ed.smart_doc_info(id).and_then(|(k, ..)| ed.smart.servers.entries.get(&k)).and_then(|e| e.client.as_ref()).is_some_and(|c| c.supports(FeatureKind::WorkspaceSymbol) && c.supports(FeatureKind::SelectionRange)));
        id
    }

    /// Cursor an Zeichen `pos` der aktiven Ansicht.
    fn cursor(&mut self, pos: usize) {
        let g = self.ed.panes.focused;
        let idx = self.ed.panes.groups[&g].active;
        let (Some(v), Some(e)) = self.ed.view_doc_mut(g, idx) else { panic!("Ansicht") };
        let d = e.doc.as_ref().unwrap();
        v.sync(d);
        v.sels = Some(d.new_selections(pos));
    }

    /// Hauptauswahl (Anker, Kopf) der aktiven Ansicht.
    fn selection(&mut self) -> (usize, usize) {
        let g = self.ed.panes.focused;
        let idx = self.ed.panes.groups[&g].active;
        let (Some(v), Some(e)) = self.ed.view_doc_mut(g, idx) else { panic!("Ansicht") };
        let d = e.doc.as_ref().unwrap();
        let mut s = v.sels.clone().unwrap();
        d.sync(&mut s);
        (s.primary().anchor, s.primary().head)
    }
}

fn setup(name: &str) -> Option<Env> {
    let exe = crate::lsp::client::tests::fake_server_exe()?;
    let dir = crate::lsp::client::tests::temp_root().join(format!("pd-smart-search-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let proj = dir.join("proj");
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]\n").unwrap();
    std::fs::write(proj.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(proj.join("other.rs"), "fn other() {}\r\n").unwrap();
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut ed = EditorUi::default();
    ed.smart.test_resolve = Some(servers::Launch { program: exe.clone(), args: vec![], found: exe, rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None });
    ed.smart_trust(&proj, &data).unwrap();
    Some(Env { ed, prefs: EditorPrefs::default(), settings: lsp::SmartSettings::default(), data, dir })
}

#[test]
fn project_symbols_are_searched_listed_and_jumped_to_through_the_history() {
    let Some(mut env) = setup("symbols") else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    let proj = env.dir.join("proj");
    let main = env.open_smart(&proj.join("main.rs"));
    let g = env.ed.panes.focused;
    assert_eq!(env.ed.symbols_why_not(g, Lang::En), None);
    assert_eq!(env.ed.symbols_open(g, Lang::En), None);
    // Tippen: Suchtext setzen und die Pause als abgelaufen behandeln (die Oberfläche tut dasselbe beim Tippen).
    let ask = |env: &mut Env, q: &str| {
        let s = env.ed.smart.symbols.search.as_mut().unwrap();
        s.query = q.to_string();
        s.due = Some(Instant::now());
    };
    ask(&mut env, "abc");
    env.until("Treffer", |ed| ed.smart.symbols.search.as_ref().is_some_and(|s| !s.hits.is_empty()));
    let names: Vec<String> = env.ed.smart.symbols.search.as_ref().unwrap().hits.iter().map(|h| h.sym.name.clone()).collect();
    assert_eq!(names, vec!["abc_fn".to_string(), "abc_type".to_string()]);
    assert!(env.ed.smart.symbols.search.as_ref().unwrap().hits.iter().all(|h| h.sym.loc.path.as_ref().is_some_and(|p| p.ends_with("other.rs"))), "Treffer aus der nicht geöffneten Datei");
    // Kein Treffer: die Liste leert sich, keine Anfrage bleibt offen.
    ask(&mut env, "none");
    env.until("leer", |ed| ed.smart.symbols.search.as_ref().is_some_and(|s| s.hits.is_empty() && s.due.is_none()));
    env.until("beantwortet", |ed| ed.smart.symbols.search.as_ref().is_some_and(|s| s.hits.is_empty() && s.pending_count() == 0));
    // Eine Suche ohne Antwort bleibt offen, Schließen bricht sie ab.
    ask(&mut env, "slow");
    env.until("gefragt", |ed| ed.smart.symbols.search.as_ref().is_some_and(|s| s.pending_count() == 1));
    let key = env.ed.smart_doc_info(main).unwrap().0;
    assert!(env.ed.smart.servers.client(&key).unwrap().busy_with(FeatureKind::WorkspaceSymbol));
    env.ed.symbols_close();
    assert!(!env.ed.smart.servers.client(&key).unwrap().busy_with(FeatureKind::WorkspaceSymbol), "abgebrochen");
    // Springen: Datei öffnet sich, Cursor auf dem Namen, Alt+← kommt zurück.
    assert_eq!(env.ed.symbols_open(g, Lang::En), None);
    ask(&mut env, "abc");
    env.until("Treffer", |ed| ed.smart.symbols.search.as_ref().is_some_and(|s| !s.hits.is_empty()));
    env.ed.symbols_goto(0);
    assert!(env.ed.smart.symbols.search.is_none(), "Suchfeld zu");
    let other = env.ed.doc_for_path(&proj.join("other.rs")).expect("geöffnet");
    env.ed.docs.get_mut(&other).unwrap().ensure_loaded_now(&env.prefs);
    env.until("Sprung", |ed| ed.smart.nav.jump_done());
    assert_eq!(env.ed.active_doc(), Some(other));
    assert_eq!(env.ed.here().map(|p| (p.line, p.col)), Some((0, 3)));
    assert!(env.ed.nav_step(true));
    assert_eq!(env.ed.active_doc(), Some(main), "Alt+← führt zurück");
    // Ein Treffer ohne Bereich (nur Adresse) springt an den Anfang der Datei.
    assert_eq!(env.ed.symbols_open(g, Lang::En), None);
    ask(&mut env, "abc");
    env.until("Treffer", |ed| ed.smart.symbols.search.as_ref().is_some_and(|s| s.hits.len() == 2));
    env.ed.symbols_goto(1);
    env.ed.docs.get_mut(&other).unwrap().ensure_loaded_now(&env.prefs);
    env.until("Sprung", |ed| ed.smart.nav.jump_done());
    assert_eq!(env.ed.here().map(|p| (p.line, p.col)), Some((0, 0)));
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn the_selection_grows_step_by_step_and_shrinks_back_to_where_it_started() {
    let Some(mut env) = setup("select") else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    let main = env.open_smart(&env.dir.join("proj").join("main.rs"));
    let g = env.ed.panes.focused;
    assert_eq!(env.ed.select_why_not(g, Lang::En), None);
    env.cursor(4);
    // Erster Schritt fragt den Server: Name (3..7)
    assert_eq!(env.ed.smart_extend_selection(g, Lang::En), None);
    env.until("Auswahl", |ed| ed.smart.select.has_chain());
    assert_eq!(env.selection(), (3, 7));
    // Weitere Schritte kommen aus der Kette: Zeile, ganze Datei
    assert_eq!(env.ed.smart_extend_selection(g, Lang::En), None);
    assert_eq!(env.selection(), (0, 12));
    assert_eq!(env.ed.smart_extend_selection(g, Lang::En), None);
    assert_eq!(env.selection(), (0, 13));
    assert_eq!(env.ed.smart_extend_selection(g, Lang::En).as_deref(), Some("No larger selection."));
    assert_eq!(env.selection(), (0, 13));
    // Verkleinern: Stufe für Stufe zurück bis zum Cursor
    assert_eq!(env.ed.smart_shrink_selection(g, Lang::En), None);
    assert_eq!(env.selection(), (0, 12));
    assert_eq!(env.ed.smart_shrink_selection(g, Lang::En), None);
    assert_eq!(env.selection(), (3, 7));
    assert_eq!(env.ed.smart_shrink_selection(g, Lang::En), None);
    assert_eq!(env.selection(), (4, 4));
    assert_eq!(env.ed.smart_shrink_selection(g, Lang::En).as_deref(), Some("Nothing to shrink."));
    // Wieder erweitern: dieselbe Kette gilt noch (Text und Auswahl unverändert)
    assert_eq!(env.ed.smart_extend_selection(g, Lang::En), None);
    assert_eq!(env.selection(), (3, 7));
    // Cursor bewegt: die Kette verfällt, Verkleinern sagt es, Erweitern fragt neu
    env.cursor(5);
    assert_eq!(env.ed.smart_shrink_selection(g, Lang::En).as_deref(), Some("Nothing to shrink."));
    assert_eq!(env.ed.smart_extend_selection(g, Lang::En), None);
    env.until("Auswahl", |ed| ed.smart.select.has_chain());
    assert_eq!(env.selection(), (3, 7));
    // Text geändert, bevor die Antwort kommt: sie wird verworfen
    env.cursor(4);
    assert_eq!(env.ed.smart_extend_selection(g, Lang::En), None);
    env.cursor(6);
    env.until("beantwortet", |ed| !ed.smart.select.is_waiting());
    assert_eq!(env.selection(), (6, 6), "veraltete Antwort ändert nichts");
    assert!(env.ed.docs[&main].doc.is_some());
    let _ = std::fs::remove_dir_all(&env.dir);
}
