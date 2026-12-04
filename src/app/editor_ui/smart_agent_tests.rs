//! Ende zu Ende mit dem Ersatz-Server (`examples/fake_lsp.rs`, #397): die MCP-Läufe ohne Oberfläche – Diagnosen für
//! `get_diagnostics`, `fix_all` (bevorzugte Quick-Fixes, `source.fixAll`, über `codeAction/resolve`, Befehle
//! übersprungen), Formatieren über den Server für `format_file`, inzwischen geändert (`conflict`), nur ein Lauf zugleich
//! (`busy`), Abbrechen ohne Änderung. Ohne den Ersatz-Server übersprungen.

use super::smart::State;
use super::smart_agent::AgentPoll;
use super::{EditorPrefs, EditorUi};
use crate::editor::syntax::Mode;
use crate::editor_svc::tools::{FixSource, NotSmart, SmartDiags};
use crate::lsp::{self, servers};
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

    fn until(&mut self, what: &str, done: impl Fn(&EditorUi) -> bool) {
        let t0 = Instant::now();
        while !done(&self.ed) {
            self.tick();
            assert!(t0.elapsed() < Duration::from_secs(60), "Zeitüberschreitung: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Datei öffnen, in den Smart-Modus schalten und warten, bis der Server sie kennt und Diagnosen gemeldet hat.
    fn open_smart(&mut self, p: &Path) -> u64 {
        let id = self.ed.open_path(p, false);
        self.ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&self.prefs);
        self.ed.set_doc_mode(id, Some(Mode::Smart));
        self.until("Server läuft", |ed| matches!(ed.smart.state_of(id), State::Running(_)) && ed.smart_doc_info(id).is_some());
        self.until("Server bereit", |ed| ed.smart_doc_info(id).and_then(|(k, ..)| ed.smart.servers.entries.get(&k)).and_then(|e| e.client.as_ref()).is_some_and(|c| c.supports(crate::lsp::features::FeatureKind::CodeAction)));
        self.until("Diagnosen", |ed| ed.smart.shown.get(&id).is_some_and(|l| !l.is_empty()));
        id
    }

    fn text(&self, id: u64) -> String {
        self.ed.docs[&id].text().unwrap()
    }

    /// Lauf bis zum Ende ticken.
    fn finish(&mut self, job: u64) -> AgentPoll {
        self.until("Lauf fertig", |ed| ed.agent_poll(job) != AgentPoll::Waiting);
        self.ed.agent_poll(job)
    }
}

fn setup(name: &str) -> Option<Env> {
    let exe = crate::lsp::client::tests::fake_server_exe()?;
    let dir = crate::lsp::client::tests::temp_root().join(format!("pd-smart-agent-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let proj = dir.join("proj");
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]\n").unwrap();
    for (f, text) in [("main.rs", "fn main() {}\n"), ("fixall.rs", "fn all() {}\n"), ("lazy.rs", "fn lazy() {}\n"), ("slow.rs", "fn slow() {}\n"), ("plain.txt", "plain\n")] {
        std::fs::write(proj.join(f), text).unwrap();
    }
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut ed = EditorUi::default();
    ed.smart.test_resolve = Some(servers::Launch { program: exe.clone(), args: vec![], found: exe, rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None });
    ed.smart_trust(&proj, &data).unwrap();
    // Die Glühbirne fragt in diesen Tests nicht (sie hat eigene Tests); ein Lauf hält sie ohnehin an.
    let prefs = EditorPrefs { smart_bulb: None, ..EditorPrefs::default() };
    Some(Env { ed, prefs, settings: lsp::SmartSettings::default(), data, dir })
}

#[test]
fn diagnostics_for_agents_with_end_source_and_reasons() {
    let Some(mut env) = setup("diag") else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    let proj = env.dir.join("proj");
    let main = env.open_smart(&proj.join("main.rs"));
    let SmartDiags::Ready(list) = env.ed.agent_diagnostics(main) else { panic!("Diagnosen erwartet") };
    assert_eq!(list.len(), 1);
    let d = &list[0];
    assert_eq!((d.line, d.col, d.end_line, d.end_col), (0, 0, 0, 3));
    assert_eq!((d.message.as_str(), d.source.as_deref(), d.severity), ("fake error", Some("fake"), crate::lsp::proto::Severity::Error));
    assert_eq!(d.fixes, None, "ohne gefragte Code-Aktionen unbekannt");
    // Ohne Smart-Modus: der Grund
    let plain = env.ed.open_path(&proj.join("plain.txt"), false);
    env.ed.docs.get_mut(&plain).unwrap().ensure_loaded_now(&env.prefs);
    env.tick();
    assert_eq!(env.ed.agent_diagnostics(plain), SmartDiags::NotSmart(NotSmart::Off));
    // fix_all auf einem Dokument ohne Smart-Modus: not_smart
    let (c, m) = env.ed.agent_fix_all_start(plain).unwrap_err();
    assert_eq!(c, "not_smart");
    assert!(m.contains("off"), "{m}");
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn fix_all_applies_preferred_quick_fixes_source_fix_all_and_resolved_ones_as_one_agent_step() {
    let Some(mut env) = setup("fix") else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    let proj = env.dir.join("proj");
    // 1. Kein source.fixAll: der bevorzugte Quick-Fix (der Befehl und der nicht bevorzugte zählen nicht)
    let main = env.open_smart(&proj.join("main.rs"));
    let job = env.ed.agent_fix_all_start(main).unwrap();
    assert!(env.ed.agent_running(), "die Glühbirne wartet");
    assert_eq!(env.ed.agent_fix_all_start(main).unwrap_err().0, "busy", "nur ein Lauf zugleich");
    assert_eq!(env.finish(job), AgentPoll::Ready);
    let r = env.ed.agent_apply(job).unwrap();
    assert!(r.changed);
    assert_eq!((r.source, r.applied.clone()), (Some(FixSource::QuickFixes), vec!["Fix it".to_string()]));
    assert_eq!(env.text(main), "// fn main() {}\n");
    assert!(env.ed.docs[&main].agent_edited && env.ed.docs[&main].dirty(), "ungespeichert, vom Agenten");
    assert_eq!(std::fs::read_to_string(proj.join("main.rs")).unwrap(), "fn main() {}\n");
    assert_eq!(env.ed.agent_poll(job), AgentPoll::Gone);
    assert!(env.ed.docs.get_mut(&main).unwrap().undo_user());
    assert_eq!(env.text(main), "fn main() {}\n", "ein Rückgängig-Schritt");
    // 2. source.fixAll
    let all = env.open_smart(&proj.join("fixall.rs"));
    let job = env.ed.agent_fix_all_start(all).unwrap();
    assert_eq!(env.finish(job), AgentPoll::Ready);
    let r = env.ed.agent_apply(job).unwrap();
    assert_eq!((r.source, r.applied.clone(), r.changed), (Some(FixSource::FixAll), vec!["Fix all".to_string()], true));
    assert_eq!(env.text(all), "/* all */ fn all() {}\n");
    // 3. Bevorzugter Quick-Fix erst über resolve; der bevorzugte mit Befehl wird übersprungen
    let lazy = env.open_smart(&proj.join("lazy.rs"));
    let job = env.ed.agent_fix_all_start(lazy).unwrap();
    assert_eq!(env.finish(job), AgentPoll::Ready);
    let r = env.ed.agent_apply(job).unwrap();
    assert_eq!(r.applied, vec!["Lazy".to_string()]);
    assert_eq!(r.skipped, vec![("Run".to_string(), "command".to_string())], "Befehle nie");
    assert_eq!(env.text(lazy), "/* lazy */ fn lazy() {}\n");
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn changed_documents_conflict_server_formatting_and_cancel_change_nothing() {
    let Some(mut env) = setup("conflict") else {
        eprintln!("fake_lsp fehlt – übersprungen");
        return;
    };
    let proj = env.dir.join("proj");
    let main = env.open_smart(&proj.join("main.rs"));
    // Inzwischen getippt: nichts übernommen
    let job = env.ed.agent_fix_all_start(main).unwrap();
    assert_eq!(env.finish(job), AgentPoll::Ready);
    env.ed.docs.get_mut(&main).unwrap().apply_agent_edit(vec![(0..0, "x".into())], crate::state::Lang::En).unwrap();
    assert_eq!(env.ed.agent_apply(job).unwrap_err().0, "conflict");
    assert_eq!(env.text(main), "xfn main() {}\n");
    assert!(env.ed.docs.get_mut(&main).unwrap().undo_user());
    // Formatieren über den Server: ein Rückgängig-Schritt, vom Agenten
    env.until("wieder beim Server", |ed| ed.smart.shown.get(&main).is_some_and(|l| !l.is_empty()));
    let job = env.ed.agent_format_start(main).unwrap();
    assert_eq!(env.finish(job), AgentPoll::Ready);
    let r = env.ed.agent_apply(job).unwrap();
    assert!(r.changed && r.source.is_none());
    assert_eq!(env.text(main), "// formatted\nfn main() {}\n");
    assert!(env.ed.docs[&main].agent_edited);
    // Zu langsamer Server: der Ausführer bricht ab, nichts ändert sich, kein Lauf bleibt
    let slow = env.open_smart(&proj.join("slow.rs"));
    let job = env.ed.agent_format_start(slow).unwrap();
    for _ in 0..20 {
        env.tick();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(env.ed.agent_poll(job), AgentPoll::Waiting);
    {
        let key = env.ed.smart_doc_info(slow).unwrap().0;
        let c = env.ed.smart.servers.client(&key).unwrap();
        assert!(c.busy_with(crate::lsp::features::FeatureKind::Formatting) && !c.busy_with(crate::lsp::features::FeatureKind::CodeAction));
    }
    env.ed.agent_cancel(job);
    {
        let key = env.ed.smart_doc_info(slow).unwrap().0;
        assert!(!env.ed.smart.servers.client(&key).unwrap().busy_with(crate::lsp::features::FeatureKind::Formatting), "abgebrochen");
    }
    assert_eq!(env.ed.agent_poll(job), AgentPoll::Gone);
    assert!(!env.ed.agent_running());
    assert_eq!(env.text(slow), "fn slow() {}\n");
    // Bricht eine Anfrage des Nutzers derselben Art den Lauf ab, endet er mit busy (statt bis zur Frist zu warten)
    let job = env.ed.agent_format_start(slow).unwrap();
    let key = env.ed.smart_doc_info(slow).unwrap().0;
    env.ed.smart.servers.client(&key).unwrap().cancel(crate::lsp::features::FeatureKind::Formatting);
    env.tick();
    assert!(matches!(env.ed.agent_poll(job), AgentPoll::Failed((c, _)) if c == "busy"));
    env.ed.agent_cancel(job);
    let _ = std::fs::remove_dir_all(&env.dir);
}
