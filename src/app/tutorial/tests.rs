//! Tests des Tutorials (#143).
//!
//! **Ziele:** Die ganze App lässt sich ohne Fenster nicht zeichnen (sie startet Shells, Hook-Server, Datenbank). Darum
//! zwei Ebenen: (1) Quelltext-Prüfung – jede `Spot`-Kennung muss in der Oberfläche (außerhalb der Schritt-Tabelle)
//! gemeldet werden, und jede gemeldete Kennung gehört zu einem Schritt; der Compiler stellt sicher, dass es keine
//! Tippfehler gibt (Enum statt Text). (2) Laufzeit – der Smoke-Test des Test-Builds (`tools/smoke-mcp.ps1 -TutorialExe`)
//! geht jeden Schritt jeder Tour in der echten Oberfläche durch und prüft, dass sein Ziel gefunden wird.
//! Dazu kommen Tests der Texte (beide Sprachen), Versionen, Platzhalter, Vorbereitungen, Erkennungen, der Blase und der
//! Karte (ohne Fenster gezeichnet und angeklickt).

use super::marks::{self, Spot};
use super::overlay::{self, Bubble, CardClick, Click, EndClick};
use super::steps::{self, Prep, Probe, Step, Txt, TOURS};
use super::store;
use super::super::settings_nav::Page;
use crate::state::Lang;
use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

/// Alle Quelltexte unter `src/` außer den Dateien, die Kennungen nur aufzählen (Tabelle, Definition, Tests, Test-Schnittstelle).
fn ui_sources() -> String {
    fn walk(dir: &std::path::Path, out: &mut String) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(&p, out);
                continue;
            }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let in_tut = p.parent().and_then(|d| d.file_name()).is_some_and(|d| d == "tutorial");
            if !name.ends_with(".rs") || (in_tut && ["steps.rs", "marks.rs", "tests.rs", "hook.rs"].contains(&name)) {
                continue;
            }
            if let Ok(s) = std::fs::read_to_string(&p) {
                out.push_str(&s);
                out.push('\n');
            }
        }
    }
    let mut s = String::new();
    walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut s);
    s
}

/// Kommt `Spot::<name>` als ganzes Wort vor?
fn mentions(src: &str, name: &str) -> bool {
    let pat = format!("Spot::{name}");
    src.match_indices(&pat).any(|(i, _)| !src[i + pat.len()..].chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_'))
}

fn all_steps() -> impl Iterator<Item = (&'static steps::Tour, &'static Step)> {
    TOURS.iter().flat_map(|t| t.steps.iter().map(move |s| (t, s)))
}

#[test]
fn every_spot_is_marked_in_the_ui() {
    let src = ui_sources();
    assert!(src.len() > 100_000, "Quelltexte gefunden");
    let missing: Vec<&str> = Spot::ALL.iter().filter(|s| !mentions(&src, s.name())).map(|s| s.name()).collect();
    assert!(missing.is_empty(), "diese Ziele meldet keine Stelle der Oberfläche: {missing:?}");
}

#[test]
fn every_step_target_exists_and_every_spot_is_used() {
    for s in Spot::ALL {
        assert!(all_steps().any(|(_, st)| st.spot == Some(*s)), "Ziel {} gehört zu keinem Schritt", s.name());
    }
    let mut ids: Vec<&str> = Spot::ALL.iter().map(|s| s.id()).collect();
    ids.sort();
    let n = ids.len();
    ids.dedup();
    assert_eq!(ids.len(), n, "Kennungen der Ziele sind eindeutig");
}

fn check_txt(what: &str, x: Txt, long: bool) {
    for (lang, s) in [("de", x.de), ("en", x.en)] {
        assert!(!s.trim().is_empty(), "{what} ({lang}) leer");
        assert_eq!(s.trim(), s, "{what} ({lang}): Leerraum am Rand");
        assert!(!s.contains("TODO") && !s.contains("XXX"), "{what} ({lang}): Platzhalter");
    }
    assert!(!x.en.chars().any(|c| "äöüÄÖÜß„".contains(c)), "{what}: englischer Text mit deutschen Zeichen: {}", x.en);
    assert!(!x.de.contains('”'), "{what}: deutscher Text mit englischem Schlusszeichen: {}", x.de);
    if long {
        assert_ne!(x.de, x.en, "{what}: beide Sprachen gleich");
    }
}

#[test]
fn every_text_is_in_both_languages() {
    for t in TOURS {
        check_txt(&format!("Tour {}", t.id), t.title, false);
        check_txt(&format!("Tour {} (Zusammenfassung)", t.id), t.summary, true);
        assert!(!t.steps.is_empty(), "Tour {} ohne Schritte", t.id);
    }
    for (t, s) in all_steps() {
        check_txt(&format!("{} / {} (Titel)", t.id, s.id), s.title, false);
        check_txt(&format!("{} / {} (Text)", t.id, s.id), s.body, true);
    }
    check_txt("Was ist neu", steps::WHATS_NEW_TITLE, true);
    for n in [steps::Need::Claude, steps::Need::Ollama] {
        check_txt(&format!("Voraussetzung {n:?}"), n.note(), true);
        assert!(n.link().starts_with("https://"), "offizieller Link");
    }
}

#[test]
fn step_ids_are_unique_and_belong_to_their_tour() {
    let mut seen = std::collections::HashSet::new();
    for (t, s) in all_steps() {
        assert!(seen.insert(s.id), "Kennung doppelt: {}", s.id);
        assert!(s.id.starts_with(&format!("{}.", t.id)), "{} gehört zur Tour {}", s.id, t.id);
    }
    let mut tours: Vec<&str> = TOURS.iter().map(|t| t.id).collect();
    tours.dedup();
    assert_eq!(tours.len(), TOURS.len());
    assert!(!TOURS.iter().any(|t| t.id == steps::WHATS_NEW));
    assert_eq!(TOURS[0].id, "basics", "die kurze Tour steht vorn");
}

#[test]
fn every_step_carries_a_valid_version() {
    let cur = steps::ver(env!("CARGO_PKG_VERSION")).max(steps::ver(steps::TUTORIAL_VERSION));
    for (_, s) in all_steps() {
        let parts: Vec<&str> = s.since.split('.').collect();
        assert_eq!(parts.len(), 3, "{}: Version X.Y.Z", s.id);
        assert!(parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) && (p.len() == 1 || !p.starts_with('0'))), "{}: {}", s.id, s.since);
        let v = steps::ver(s.since);
        assert!(v >= (1, 0, 0) && v <= cur, "{}: {} liegt außerhalb", s.id, s.since);
    }
}

#[test]
fn key_placeholders_name_known_shortcuts() {
    for (_, s) in all_steps() {
        for text in [s.body.de, s.body.en] {
            let mut rest = text;
            while let Some(i) = rest.find("{key:") {
                let after = &rest[i + 5..];
                let j = after.find('}').unwrap_or_else(|| panic!("{}: offener Platzhalter", s.id));
                let id = &after[..j];
                assert!(crate::keys::DEFAULTS.iter().any(|(k, _)| *k == id), "{}: unbekanntes Kürzel {id}", s.id);
                rest = &after[j + 1..];
            }
            let filled = super::fill_keys(text, Lang::En, |k| format!("<{k}>"));
            assert!(!filled.contains("{key:"), "{}: nicht ersetzt", s.id);
        }
    }
    assert_eq!(super::fill_keys("a {key:new} b", Lang::En, |_| "Ctrl+T".into()), "a Ctrl+T b");
    assert_eq!(super::fill_keys("a {key:close_all} b", Lang::De, |_| String::new()), "a ohne Kürzel b");
    assert_eq!(super::fill_keys("kaputt {key:new", Lang::En, |_| "X".into()), "kaputt {key:new");
}

/// Wo ein Ziel liegt: Seite der Einstellungen (#395) bzw. Bereich der Anwendung.
#[derive(Debug, PartialEq)]
enum Home {
    Settings(Page),
    Hub,
    Tasks,
    Plan,
    Palette,
    /// Editor-Reiter; `true` = braucht eine offene Datei (die Beispieldatei der Tour).
    Editor(bool),
    /// Reiter „Zeit“ mit diesem Unterreiter (#164).
    Time(super::super::time_ui::Sub),
    /// Dialog „Neue Sitzung“ ohne Claude (#422).
    NewDialog,
    NewDialogClaude,
    /// Editor einer neuen Terminal-Vorlage ohne Claude (#534).
    TplEditor,
    /// Reiter „Local AI“ mit dieser Ansicht (#482).
    LocalAi(super::super::local_ai::View),
}

fn home(s: Spot) -> Home {
    use Spot::*;
    match s {
        TabEditor | EditorPdf => Home::Settings(Page::EditorGeneral),
        EditorSearchSettings => Home::Settings(Page::EditorSearchFormat),
        EditorSaveActions => Home::Settings(Page::EditorOnSave),
        EditorLangpack => Home::Settings(Page::EditorPack),
        EditorProjectServers | EditorEmmet | EditorCodeLens | EditorInlayHints | EditorSemanticColors => Home::Settings(Page::EditorSmart),
        // Die Schalter für Agenten im Editor stehen seit #395 unter Agenten › Editor.
        EditorAgentSwitches => Home::Settings(Page::AgentsEditor),
        EditorTree => Home::Editor(false),
        EditorOutline | EditorTabBar | EditorSplit | EditorText | EditorFind | EditorStatus | EditorMinimap | EditorSearchFiles | EditorMenuBar | EditorBreadcrumbs | EditorHierarchy => Home::Editor(true),
        TitlebarEditor | TitlebarTime | TitlebarLocalAi => Home::Hub,
        LocalAiViews | LocalAiMeter | LocalAiNewChat | LocalAiLoaded => Home::LocalAi(super::super::local_ai::View::Chats),
        LocalAiModels => Home::LocalAi(super::super::local_ai::View::Models),
        LocalAiPrompts => Home::LocalAi(super::super::local_ai::View::Prompts),
        LocalAiKnowledge => Home::LocalAi(super::super::local_ai::View::Knowledge),
        LocalAiImages | LocalAiGenerate | LocalAiImageQueue | LocalAiControlNet | LocalAiImageChain => Home::LocalAi(super::super::local_ai::View::Images),
        ImageGenAgents => Home::Settings(Page::ModelsImages),
        LocalAiGallery => Home::LocalAi(super::super::local_ai::View::Gallery),
        LocalAiImageStyles => Home::LocalAi(super::super::local_ai::View::Prompts),
        TimeSubTabs | TimeNewAlarm | TimeOptions => Home::Time(super::super::time_ui::Sub::Alarms),
        TimePresets => Home::Time(super::super::time_ui::Sub::Timers),
        CalendarViews => Home::Time(super::super::time_ui::Sub::Calendar),
        ThemeManage => Home::Settings(Page::AppearanceTheme),
        ReduceTransparency => Home::Settings(Page::AppearanceTransparency),
        ClaudeMode => Home::Settings(Page::ClaudeGeneral),
        ClaudeDefaults => Home::Settings(Page::ClaudeSession),
        ClaudeBudget => Home::Settings(Page::ClaudeCosts),
        TabShortcuts => Home::Settings(Page::Shortcuts),
        TabProfiles => Home::Settings(Page::TerminalProfiles),
        McpLevel | McpManage | McpSessionEnv | AgentAccess => Home::Settings(Page::AgentsAccess),
        McpRegister | McpSysprompt | McpToolsProfile => Home::Settings(Page::AgentsSetup),
        McpLog | McpUndo => Home::Settings(Page::AgentsLog),
        DataBackups => Home::Settings(Page::DataBackup),
        DataCleanup => Home::Settings(Page::DataMaintenance),
        DataFullBackup => Home::Settings(Page::DataBackup),
        DataFullRestore => Home::Settings(Page::DataRestore),
        AboutInfo => Home::Settings(Page::AboutVersion),
        AboutUpdates => Home::Settings(Page::AboutUpdates),
        AboutTutorial => Home::Settings(Page::AboutTutorial),
        TabModels | ModelsServers => Home::Settings(Page::ModelsServers),
        ModelsCommands => Home::Settings(Page::ModelsTools),
        ModelsAgentPrompt => Home::Settings(Page::ModelsAgent),
        ModelsMemory => Home::Settings(Page::ModelsMemory),
        ModelsHooks => Home::Settings(Page::ModelsHooks),
        TodoInput | TodoList | ExpertToggle => Home::Tasks,
        PlanProjects | PlanNewTicket | PlanTabBoards | PlanTabBacklog | PlanTabSearch | QueryBar => Home::Plan,
        Palette => Home::Palette,
        NewSessionStartup | NewSessionAdmin => Home::NewDialog,
        NewSessionResume => Home::NewDialogClaude,
        TemplateStartup => Home::TplEditor,
        TitlebarTabs | TitlebarTodo | Sidebar | SidebarNew | SidebarClaude | SidebarChat | SidebarComposer | SidebarPalette | SidebarPrompts | SidebarFiles | SidebarDiff
        | SidebarHistory | SidebarFooter | ProcsSection | TemplatesSection | ProjectBar | SessionRow | PaneSplit | PaneMinimize => Home::Hub,
    }
}

/// „Weiter“ führt immer zu einem sichtbaren Ziel: Die Vorbereitungen jedes Schritts öffnen den Bereich seines Ziels.
#[test]
fn preparations_open_the_home_of_each_target() {
    for (_, s) in all_steps() {
        let Some(spot) = s.spot else {
            continue;
        };
        let has = |p: Prep| s.prep.contains(&p);
        match home(spot) {
            Home::Settings(page) => assert!(has(Prep::Settings(page)), "{}: Einstellungen bei Seite {} öffnen", s.id, page.id()),
            Home::Hub => {
                assert!(has(Prep::Terminals) && has(Prep::NoSettings), "{}: Terminal Hub ohne Einstellungen", s.id);
                assert!(has(Prep::TutProject) || has(Prep::Session), "{}: im Tutorial-Projekt", s.id);
            }
            Home::Tasks => assert!(has(Prep::Tasks) && has(Prep::NoSettings), "{}: Todo-Liste", s.id),
            Home::Plan => assert!(has(Prep::Tasks) && has(Prep::Expert(true)) && has(Prep::PlanProject), "{}: Experten-Projekt", s.id),
            Home::Palette => assert!(has(Prep::Palette(true)), "{}: Palette offen", s.id),
            Home::Editor(file) => {
                assert!(has(Prep::Editor) && has(Prep::NoSettings), "{}: Editor-Reiter ohne Einstellungen", s.id);
                assert!(!file || has(Prep::EditorFile), "{}: Beispieldatei der Tour offen", s.id);
            }
            Home::Time(sub) => assert!(has(Prep::Time(sub)) && has(Prep::NoSettings), "{}: Reiter Zeit, Unterreiter {sub:?}", s.id),
            Home::LocalAi(v) => assert!(has(Prep::LocalAi(v)) && has(Prep::NoSettings) && has(Prep::TutProject), "{}: Reiter Local AI, Ansicht {v:?}", s.id),
            Home::NewDialog => {
                assert!(has(Prep::NewDialog) && has(Prep::Terminals) && has(Prep::NoSettings), "{}: Dialog „Neue Sitzung“ im Terminal Hub", s.id);
                assert!(has(Prep::TutProject), "{}: neue Sitzung landet im Tutorial-Projekt", s.id);
            }
            Home::NewDialogClaude => {
                assert!(has(Prep::NewDialogClaude) && has(Prep::Terminals) && has(Prep::NoSettings), "{}: Dialog „Neue Sitzung“ für Claude im Terminal Hub", s.id);
                assert!(has(Prep::TutProject), "{}: neue Sitzung landet im Tutorial-Projekt", s.id);
            }
            Home::TplEditor => assert!(has(Prep::TplEditor) && has(Prep::Terminals) && has(Prep::NoSettings), "{}: Vorlagen-Editor im Terminal Hub", s.id),
        }
        assert_eq!(has(Prep::TplEditor), home(spot) == Home::TplEditor, "{}: Vorlagen-Editor", s.id);
        // Nur Schritte mit dem Ziel im Dialog öffnen ihn (die Tour schließt ihn beim nächsten Schritt wieder).
        assert_eq!(has(Prep::NewDialog), home(spot) == Home::NewDialog, "{}: Dialog „Neue Sitzung“", s.id);
        assert_eq!(has(Prep::NewDialogClaude), home(spot) == Home::NewDialogClaude, "{}: Dialog „Neue Sitzung“ für Claude", s.id);
        // Ziele, die eine Sitzung brauchen
        if matches!(spot, Spot::SessionRow | Spot::PaneSplit | Spot::PaneMinimize) {
            assert!(has(Prep::Session), "{}: braucht eine Sitzung", s.id);
        }
        // Ziele des Editors, die erst eine Leiste oder ein Fenster zeigen
        match spot {
            Spot::EditorTree => assert!(has(Prep::EditorTree), "{}: Ordnerbaum einblenden", s.id),
            Spot::EditorOutline => assert!(has(Prep::EditorOutline), "{}: Reiter Gliederung zeigen", s.id),
            Spot::EditorHierarchy => assert!(has(Prep::EditorHierarchy), "{}: Reiter Hierarchie zeigen", s.id),
            Spot::EditorFind => assert!(has(Prep::EditorFind(true)), "{}: Suchleiste öffnen", s.id),
            Spot::EditorSearchFiles => assert!(has(Prep::EditorSearch(true)), "{}: Suchfenster öffnen", s.id),
            _ => {}
        }
        // Erkennung „Suche geöffnet“ braucht eine geschlossene Suchleiste beim Betreten
        if s.id == "editor.find" {
            assert!(has(Prep::EditorFind(false)), "{}: Suchleiste zu Beginn zu", s.id);
        }
        // Höchstens eine Seite je Schritt; ihre Kennung ist gültig.
        let pages: Vec<Page> = s.prep.iter().filter_map(|p| if let Prep::Settings(pg) = p { Some(*pg) } else { None }).collect();
        assert!(pages.len() <= 1, "{}: mehrere Seiten {pages:?}", s.id);
        for pg in pages {
            assert_eq!(Page::from_id(pg.id()), Some(pg), "{}", s.id);
        }
    }
}

#[test]
fn plan_tab_keys_round_trip() {
    let mut keys: Vec<&str> = vec!["boards", "backlog", "search"];
    for (_, s) in all_steps() {
        for p in s.prep {
            if let Prep::PlanTab(k) = p {
                keys.push(k);
            }
        }
    }
    let mut plan = super::super::planning_ui::PlanUi::default();
    for k in keys {
        plan.set_tab_key(k);
        assert_eq!(plan.tab_key(), k, "Reiter {k}");
    }
    plan.set_tab_key("gibt-es-nicht");
    assert_eq!(plan.tab_key(), "search", "unbekannte Kennung ändert nichts");
}

fn step(id: &str) -> &'static Step {
    all_steps().find(|(_, s)| s.id == id).map(|(_, s)| s).unwrap_or_else(|| panic!("Schritt {id}"))
}

/// #508/#509: Der Schritt zu weiteren Ordnern und multi_edit ist neu in 3.10.0, zeigt auf „Neuer Chat“ und nennt die
/// Beschriftungen genau so, wie sie im Dialog und im Menü stehen.
#[test]
fn the_extra_folders_step_names_the_dialog_row_and_multi_edit() {
    let s = step("chat.local_ai_folders");
    assert_eq!((s.since, s.spot), ("3.10.0", Some(Spot::LocalAiNewChat)));
    for (text, row, dlg, settings) in [(s.body.de, "Weitere Ordner", "Neuer Chat", "Einstellungen …"), (s.body.en, "Extra folders", "New chat", "Settings …")] {
        for want in [row, dlg, settings, "--add-dir", "multi_edit"] {
            assert!(text.contains(want), "{want}: {text}");
        }
    }
    assert!(steps::whats_new_steps("3.9.0", "3.10.0").iter().any(|s| s.id == "chat.local_ai_folders"));
}

/// #523: Der PDF-Schritt ist neu in 3.11.0 und zeigt auf die Einstellung „PDF: Autor von Anmerkungen“.
#[test]
fn the_pdf_step_is_new_in_3_11_and_points_to_the_author_setting() {
    let s = step("editor.pdf");
    assert_eq!((s.since, s.spot), ("3.11.0", Some(Spot::EditorPdf)));
    assert!(s.body.de.contains("Strg+S") && s.body.en.contains("Ctrl+S"));
    assert!(steps::whats_new_steps("3.10.0", "3.11.0").iter().any(|s| s.id == "editor.pdf"));
}

/// #393: Der Schritt zur Stufe eines Modells erklärt die Werkzeugliste mit genau dem Kennzeichen, das die Liste in
/// *Einstellungen → Modelle → Server & Modelle* neben standardmäßig ausgeschalteten Werkzeugen zeigt.
/// #482: Der Schritt zur Build-Wahl zeigt auf *Einstellungen → Modelle → Server & Modelle*, nennt CPU als Standard, CUDA nur
/// für Windows und den Knopf „CUDA-Paket installieren“ mit genau seinem Text.
#[test]
fn the_build_step_names_cpu_default_and_the_cuda_pack() {
    let s = step("chat.llamacpp-build");
    assert_eq!((s.since, s.spot), ("3.9.0", Some(Spot::ModelsServers)));
    assert!(s.prep.contains(&Prep::Settings(Page::ModelsServers)));
    for (text, std, win, button) in [(s.body.de, "Standard", "nur Windows", "CUDA-Paket installieren"), (s.body.en, "default", "Windows only", "Install CUDA pack")] {
        for want in ["CPU", "Vulkan", "CUDA", std, win, button] {
            assert!(text.contains(want), "{want}: {text}");
        }
    }
    assert!(steps::whats_new_steps("3.5.2", "3.9.0").iter().any(|x| x.id == "chat.llamacpp-build"), "„Was ist neu“ nach dem Update");
}

#[test]
fn the_model_level_step_names_the_off_by_default_mark() {
    let s = step("chat.levels");
    assert_eq!(s.spot, Some(Spot::ModelsServers));
    for (lang, text) in [(Lang::De, s.body.de), (Lang::En, s.body.en)] {
        let mark = crate::app::models_ui::default_off_mark(lang);
        assert!(text.contains(mark), "{lang:?}: {text}");
    }
}

#[test]
fn actions_are_recognised_from_the_state() {
    let base = Probe::default();
    let done = |id: &str, a: &Probe, b: &Probe| (step(id).done.expect("Erkennung"))(a, b);
    assert!(done("basics.new_terminal", &base, &Probe { sessions: 1, ..base.clone() }));
    assert!(!done("basics.new_terminal", &Probe { sessions: 1, ..base.clone() }, &base), "Schließen zählt nicht");
    let one = Probe { sessions: 1, names: 5, ..base.clone() };
    assert!(done("basics.rename", &one, &Probe { names: 6, ..one.clone() }));
    assert!(!done("basics.rename", &one, &one));
    assert!(done("basics.split", &Probe { panes: 1, ..base.clone() }, &Probe { panes: 2, ..base.clone() }));
    assert!(done("basics.minimize", &base, &Probe { minimized: 1, ..base.clone() }));
    assert!(done("basics.palette", &base, &Probe { palette: true, ..base.clone() }));
    assert!(!done("basics.palette", &Probe { palette: true, ..base.clone() }, &Probe { palette: true, ..base.clone() }), "schon offen beim Betreten");
    assert!(done("basics.todo", &base, &Probe { tasks: true, ..base.clone() }));
    assert!(done("basics.todo_add", &base, &Probe { todos: 1, ..base.clone() }));
    assert!(done("basics.todo_check", &base, &Probe { todos_done: 1, ..base.clone() }));
    assert!(done("basics.expert", &base, &Probe { expert: true, ..base.clone() }));
    assert!(done("basics.expert", &Probe { expert: true, ..base.clone() }, &base), "auch Ausschalten zählt");
    assert!(done("todo.expert", &base, &Probe { expert: true, ..base.clone() }));
    assert!(!done("todo.expert", &Probe { expert: true, ..base.clone() }, &base));
    assert!(done("todo.ticket", &base, &Probe { tickets: 1, ..base.clone() }));
    assert!(done("todo.boards", &Probe { plan_tab: "tickets", ..base.clone() }, &Probe { plan_tab: "boards", ..base.clone() }));
    assert!(done("todo.search", &Probe { plan_tab: "tickets", ..base.clone() }, &Probe { plan_tab: "search", ..base.clone() }));
    assert!(done("todo.sprints", &base, &Probe { plan_tab: "backlog", ..base.clone() }));
    assert!(done("claude.history", &base, &Probe { history: true, ..base.clone() }));
    assert!(done("claude.prompts", &base, &Probe { prompts: true, ..base.clone() }));
    assert!(done("claude.queue", &base, &Probe { composer: true, ..base.clone() }));
    assert!(done("chat.new", &base, &Probe { new_chat: true, ..base.clone() }));
    assert!(done("tools.files", &base, &Probe { files: true, ..base.clone() }));
    // Startbefehl je Sitzung (#422): weiter, sobald die Sitzung aus dem Dialog da ist.
    assert!(done("data.startup", &base, &Probe { sessions: 1, ..base.clone() }));
    assert!(!done("data.startup", &Probe { sessions: 1, ..base.clone() }, &base), "Schließen zählt nicht");
    // Editor (#54)
    assert!(done("basics.editor", &base, &Probe { editor: true, ..base.clone() }));
    assert!(done("editor.intro", &base, &Probe { editor: true, ..base.clone() }));
    assert!(!done("editor.intro", &Probe { editor: true, ..base.clone() }, &Probe { editor: true, ..base.clone() }), "schon offen beim Betreten");
    assert!(done("editor.open", &Probe { editor_docs: 1, ..base.clone() }, &Probe { editor_docs: 2, ..base.clone() }));
    assert!(!done("editor.open", &Probe { editor_docs: 2, ..base.clone() }, &Probe { editor_docs: 1, ..base.clone() }), "Schließen zählt nicht");
    assert!(done("editor.split", &Probe { editor_groups: 1, ..base.clone() }, &Probe { editor_groups: 2, ..base.clone() }));
    assert!(done("editor.find", &base, &Probe { editor_find: true, ..base.clone() }));
    let one = Probe { editor_cursors: 1, ..base.clone() };
    assert!(done("editor.cursors", &one, &Probe { editor_cursors: 2, ..base.clone() }));
    assert!(!done("editor.cursors", &base, &one), "ein Cursor ist kein weiterer");
    assert!(step("editor.disk").done.is_none() && step("editor.disk").spot.is_none(), "Blase in der Mitte, nur Weiter");
    // Reiter „Zeit“ (#164)
    assert!(done("time.intro", &base, &Probe { time: true, ..base.clone() }));
    assert!(!done("time.intro", &Probe { time: true, ..base.clone() }, &Probe { time: true, ..base.clone() }), "schon offen beim Betreten");
    assert!(done("time.alarm", &base, &Probe { alarms: 1, ..base.clone() }));
    assert!(!done("time.alarm", &Probe { alarms: 2, ..base.clone() }, &Probe { alarms: 1, ..base.clone() }), "Löschen zählt nicht");
    // Ohne Erkennung: nur „Weiter“.
    assert!(step("basics.welcome").done.is_none() && step("mcp.register").done.is_none());
}

#[test]
fn whats_new_lists_the_steps_since_a_version() {
    let ids = |a: &str, b: &str| steps::whats_new_steps(a, b).iter().map(|s| s.id).collect::<Vec<_>>();
    let new = ids("2.5.0", "2.6.0");
    assert!(new.contains(&"tools.processes") && new.contains(&"tools.themes") && new.contains(&"data.cleanup"), "{new:?}");
    assert!(!new.contains(&"basics.split"), "ältere Funktionen nicht");
    assert!(ids("2.6.0", "2.6.0").is_empty(), "ohne neue Version nichts");
    assert!(ids("3.0.0", "2.6.0").is_empty(), "rückwärts nichts");
    let all = steps::whats_new_steps("0.0.0", "9.9.9").len();
    assert_eq!(all, all_steps().count(), "jeder Schritt einmal");
    assert!(ids("2.6.0", steps::TUTORIAL_VERSION).contains(&"basics.help"), "die Hilfe zum Tutorial ist neu in 3.0.0");
    // Der Editor (#54) kam mit 3.0.0: die Tour „Was ist neu“ für 2.x zeigt ihn, mit dem Schritt der kurzen Tour zuerst.
    let editor = ids("2.7.0", "3.0.0");
    assert!(editor.contains(&"basics.editor") && editor.contains(&"editor.agents") && editor.contains(&"editor.search"), "{editor:?}");
    // Ab 3.2.0 kommen Schritte dazu (Menüleiste und Formatieren #381, Aktionen beim Speichern #383); die übrigen der
    // Tour sind von 3.0.0.
    assert!(steps::tour("editor").is_some_and(|t| t.steps.iter().all(|s| ["3.0.0", "3.2.0", "3.3.0", "3.5.0", "3.5.2", "3.11.0", "3.13.0"].contains(&s.since))));
    // KI-Vervollständigung (#397) kam mit 3.5.0, Ziel ist die Statusleiste (Chip „KI“).
    let ai = ids("3.3.0", "3.5.0");
    assert!(ai.contains(&"editor.ai") && !ai.contains(&"editor.smart"), "{ai:?}");
    assert_eq!(steps::tour("editor").and_then(|t| t.steps.iter().find(|s| s.id == "editor.ai")).map(|s| s.spot), Some(Some(Spot::EditorStatus)));
    // Sprachpaket (#368) kam mit 3.5.0.
    assert!(ids("3.3.0", "3.5.0").contains(&"editor.langpack"));
    // Server des Projekts (#397) kamen mit 3.5.0; Ziel ist die Liste unter Einstellungen → Editor → Smart-Modus.
    assert!(ids("3.3.0", "3.5.0").contains(&"editor.smart_project"));
    // Selbst-Update des Sprachpakets (#368) kam mit 3.5.0.
    assert!(ids("3.3.0", "3.5.0").contains(&"data.updates_pack") && !ids("3.3.0", "3.5.0").contains(&"data.updates"));
    assert_eq!(steps::tour("editor").and_then(|t| t.steps.iter().find(|s| s.id == "editor.smart_project")).map(|s| s.spot), Some(Some(Spot::EditorProjectServers)));
    // 3.5.2: Smart-Modus-Ergänzungen (#427–#437) zeigen auf den Text, Emmet (#444) auf seinen Schalter. Sie waren für 3.5.1
    // geplant; der Hotfix 3.5.1 enthielt sie nicht, deshalb sehen auch Nutzer von 3.5.1 sie unter „Was ist neu“.
    let new = ids("3.5.0", "3.5.2");
    for id in ["editor.smart_links", "editor.smart_symbols", "editor.smart_live", "editor.emmet"] {
        assert!(new.contains(&id), "{id} fehlt in „Was ist neu“ ab 3.5.0");
        assert!(ids("3.5.1", "3.5.2").contains(&id), "{id} fehlt für Nutzer von 3.5.1");
    }
    assert!(!new.contains(&"editor.smart_nav"), "{new:?}");
    for (id, spot) in [("editor.smart_links", Spot::EditorText), ("editor.smart_symbols", Spot::EditorText), ("editor.smart_live", Spot::EditorText), ("editor.emmet", Spot::EditorEmmet)] {
        assert_eq!(steps::tour("editor").and_then(|t| t.steps.iter().find(|s| s.id == id)).map(|s| s.spot), Some(Some(spot)), "{id}");
    }
    // 3.6.0: genaue Speicher-Vorschau für llama.cpp-Modelle (#409), Ziel ist die Serverseite unter Einstellungen → Modelle.
    let fit = ids("3.5.2", "3.6.0");
    assert!(fit.contains(&"chat.llamacpp_fit") && !fit.contains(&"editor.smart_links"), "{fit:?}");
    assert_eq!(steps::tour("chat").and_then(|t| t.steps.iter().find(|s| s.id == "chat.llamacpp_fit")).map(|s| s.spot), Some(Some(Spot::ModelsServers)));
    assert!(!ids("3.5.2", "3.6.0").contains(&"chat.llamacpp"), "der Schritt von 3.4.0 ist nicht neu");
    // 3.8.0: Agentenmodus der Chats (#328), ohne Ziel (der Schalter steht nur in einem offenen Chat).
    let agent = ids("3.6.0", "3.8.0");
    assert!(agent.contains(&"chat.agent") && !agent.contains(&"chat.llamacpp_fit"), "{agent:?}");
    assert_eq!(steps::tour("chat").and_then(|t| t.steps.iter().find(|s| s.id == "chat.agent")).map(|s| s.spot), Some(None));
    // 3.8.0: Editor der Vorlage agent-prompt.md (#328), Ziel ist der Abschnitt unter Einstellungen → Modelle → Agentenmodus.
    assert!(agent.contains(&"chat.agent_prompt"), "{agent:?}");
    assert_eq!(steps::tour("chat").and_then(|t| t.steps.iter().find(|s| s.id == "chat.agent_prompt")).map(|s| s.spot), Some(Some(Spot::ModelsAgentPrompt)));
    let fmt = ids("3.1.0", "3.2.0");
    assert!(fmt.contains(&"editor.format") && !fmt.contains(&"editor.status"), "{fmt:?}");
    // Waagerechte Bildlaufleiste (#389) kam mit 3.2.0, Ziel ist das Textfeld.
    assert!(fmt.contains(&"editor.hscroll") && !fmt.contains(&"editor.minimap"), "{fmt:?}");
    assert_eq!(steps::tour("editor").and_then(|t| t.steps.iter().find(|s| s.id == "editor.hscroll")).map(|s| s.spot), Some(Some(Spot::EditorText)));
    assert_eq!(steps::tour("editor").and_then(|t| t.steps.iter().find(|s| s.id == "editor.format")).map(|s| s.spot), Some(Some(Spot::EditorMenuBar)));
    assert!(steps::tour("time").is_some_and(|t| t.steps.iter().all(|s| s.since == "3.2.0")));
    // Vergleich und Änderungsmarken (#385) kamen mit 3.2.0.
    let diff = ids("3.1.0", "3.2.0");
    assert!(diff.contains(&"editor.diff") && diff.contains(&"editor.markers"), "{diff:?}");
    // Tippen im Vergleich (#391) kam mit 3.3.0.
    let typing = ids("3.2.0", "3.3.0");
    assert!(typing.contains(&"editor.diff_type") && !typing.contains(&"editor.diff"), "{typing:?}");
    // Menü Auswahl und Kommentar (#394) kamen mit 3.3.0, Ziel ist die Menüleiste.
    assert!(typing.contains(&"editor.selection_menu") && !typing.contains(&"editor.cursors"), "{typing:?}");
    // Smart-Modus (#367) kam mit 3.3.0, Ziel ist die Statusleiste.
    assert!(typing.contains(&"editor.smart"), "{typing:?}");
    // Navigation, Hover, Umbenennen, Quick-Fixes, Formatieren über den Server (#397) kamen mit 3.5.0, Ziel ist das Textfeld.
    let smart = ids("3.3.0", "3.5.0");
    assert!(smart.contains(&"editor.smart_nav") && smart.contains(&"editor.smart_edit") && !smart.contains(&"editor.smart"), "{smart:?}");
    assert_eq!(steps::tour("editor").and_then(|t| t.steps.iter().find(|s| s.id == "editor.smart_edit")).map(|s| s.spot), Some(Some(Spot::EditorText)));
    // Gliederung und Sprungliste (#397) kamen mit 3.5.0, Ziel ist der Reiter „Gliederung“ links (eigene Vorbereitung).
    assert!(smart.contains(&"editor.outline"), "{smart:?}");
    let outline = steps::tour("editor").and_then(|t| t.steps.iter().find(|s| s.id == "editor.outline")).expect("editor.outline");
    assert_eq!(outline.spot, Some(Spot::EditorOutline));
    assert!(outline.prep.contains(&Prep::EditorFile) && outline.prep.contains(&Prep::EditorOutline));
    // Diagnosen, Formatieren über den Server und Korrekturen für Agenten (#397, MCP) kamen mit 3.5.0, Ziel sind die
    // Schalter der Agenten im Editor; der Schritt von 3.0.0 bleibt alt.
    assert!(smart.contains(&"editor.agents_smart") && !smart.contains(&"editor.agents"), "{smart:?}");
    assert_eq!(steps::tour("editor").and_then(|t| t.steps.iter().find(|s| s.id == "editor.agents_smart")).map(|s| s.spot), Some(Some(Spot::EditorAgentSwitches)));
    assert_eq!(steps::tour("editor").and_then(|t| t.steps.iter().find(|s| s.id == "editor.selection_menu")).map(|s| s.spot), Some(Some(Spot::EditorMenuBar)));
    // Pfadarten des Ziels (#392) kamen mit 3.2.0, im Kapitel Werkzeuge hinter dem Dateibaum.
    assert!(fmt.contains(&"tools.paths") && !fmt.contains(&"tools.files"), "{fmt:?}");
    let tools = steps::tour("tools").map(|t| t.steps.iter().map(|s| s.id).collect::<Vec<_>>()).unwrap_or_default();
    let at = |id: &str| tools.iter().position(|s| *s == id);
    assert_eq!(at("tools.paths"), at("tools.files").map(|i| i + 1), "{tools:?}");
    let step = steps::tour("tools").and_then(|t| t.steps.iter().find(|s| s.id == "tools.paths")).expect("tools.paths");
    assert_eq!(step.spot, Some(Spot::SidebarFiles));
}

/// Editor-Ansicht (3.13.0): je Funktion ein Schritt hinter der Gliederung, alle nur unter „Was ist neu“ ab 3.12.x; wer
/// etwas Ausgeschaltetes beschreibt, sagt das und zeigt auf den Schalter.
#[test]
fn editor_view_steps_are_new_in_3_13_and_point_to_their_targets() {
    let want = [
        ("editor.folding", Spot::EditorText),
        ("editor.breadcrumbs", Spot::EditorBreadcrumbs),
        ("editor.hierarchy", Spot::EditorHierarchy),
        ("editor.code_lens", Spot::EditorCodeLens),
        ("editor.inlay_hints", Spot::EditorInlayHints),
        ("editor.semantic_colors", Spot::EditorSemanticColors),
    ];
    for (id, spot) in want {
        let s = step(id);
        assert_eq!((s.since, s.spot), ("3.13.0", Some(spot)), "{id}");
    }
    let new: Vec<&str> = steps::whats_new_steps("3.12.2", "3.13.0").iter().map(|s| s.id).collect();
    assert!(want.iter().all(|(id, _)| new.contains(id)), "{new:?}");
    assert!(!new.contains(&"editor.outline") && !new.contains(&"editor.pdf"), "{new:?}");
    // Reihenfolge der Tour: direkt hinter der Gliederung.
    let ids: Vec<&str> = steps::tour("editor").map(|t| t.steps.iter().map(|s| s.id).collect()).unwrap_or_default();
    let at = ids.iter().position(|i| *i == "editor.outline").expect("editor.outline");
    assert_eq!(ids[at + 1..at + 7], want.map(|(id, _)| id));
    for id in ["editor.code_lens", "editor.inlay_hints"] {
        let s = step(id);
        assert!(s.body.de.starts_with("Standardmäßig aus:") && s.body.en.starts_with("Off by default:"), "{id}");
    }
    // Sicherheitsgrenze der Code-Lens steht im Text.
    let lens = step("editor.code_lens");
    assert!(lens.body.de.contains("nie ausgeführt") && lens.body.en.contains("never executed"));
}

/// #422 (3.4.1): Der Schritt „Startbefehl je Sitzung“ steht im Kapitel „Profile, Kommandozeile & Datenordner“ hinter den
/// Profilen, ist in „Was ist neu“ nach 3.4.0 der einzige neue Schritt und zeigt auf das Feld „Startbefehl“ im Dialog
/// „Neue Sitzung“. Das Feld meldet sich nur bei einem Terminal ohne Claude – darum öffnet `Prep::NewDialog` den Dialog
/// ohne Claude.
#[test]
fn start_command_step_points_at_the_field_in_the_new_session_dialog() {
    let s = step("data.startup");
    assert_eq!((s.since, s.spot), ("3.4.1", Some(Spot::NewSessionStartup)));
    let data: Vec<&str> = steps::tour("data").map(|t| t.steps.iter().map(|s| s.id).collect()).unwrap_or_default();
    let at = |id: &str| data.iter().position(|s| *s == id);
    assert_eq!(at("data.startup"), at("data.profiles").map(|i| i + 1), "{data:?}");
    let new: Vec<&str> = steps::whats_new_steps("3.4.0", "3.4.1").iter().map(|s| s.id).collect();
    assert_eq!(new, ["data.startup"]);
    for (lang, text) in [(Lang::De, s.body.de), (Lang::En, s.body.en)] {
        let field = lang.t("Startbefehl", "Start command");
        assert!(text.to_lowercase().contains(&field.to_lowercase()), "{lang:?}: nennt das Feld: {text}");
    }
    let shells = [crate::shells::ShellSpec { id: "pwsh".into(), label: "PowerShell".into(), program: "pwsh.exe".into(), args: vec![] }];
    for claude in [false, true] {
        let ctx = egui::Context::default();
        let mut d = super::super::NewDialog::new("pwsh".into(), claude, crate::claude_opts::ClaudeOpts::default());
        for i in 1..=3 {
            marks::begin_frame(true, Some(Spot::NewSessionStartup));
            let _ = ctx.run(input(i as f64 * 0.1, vec![]), |ctx| {
                let target = super::super::folder_picker::Target::Windows;
                let _ = super::super::dialogs::new_dialog_ui(ctx, &mut d, &shells, &[], true, &Default::default(), target, Lang::En);
            });
        }
        let seen = marks::seen(Spot::NewSessionStartup);
        if claude {
            assert!(seen.is_none(), "Claude-Sitzung: kein Feld, kein Ziel");
        } else {
            assert!(seen.is_some_and(|x| x.rect.is_positive()), "Terminal ohne Claude: Ziel gemeldet");
        }
    }
    marks::begin_frame(false, None);
}

/// #535 (3.12.1): Der Schritt „Eigene Konversation fortsetzen“ steht im Kapitel „Claude Code im Detail“, ist in „Was ist neu“
/// ab 3.12.0 dabei und zeigt auf die Auswahl „Fortsetzen nach Neustart“ im Dialog „Neue Sitzung“ (Reiter „Claude“) – nur bei
/// einer Claude-Sitzung.
#[test]
fn resume_own_step_points_at_the_choice_in_the_new_session_dialog() {
    let s = step("claude.resume_own");
    assert_eq!((s.since, s.spot), ("3.12.1", Some(Spot::NewSessionResume)));
    assert!(steps::whats_new_steps("3.12.0", "3.12.1").iter().any(|s| s.id == "claude.resume_own"));
    for (lang, text) in [(Lang::De, s.body.de), (Lang::En, s.body.en)] {
        let name = lang.t("Eigene Konversation fortsetzen", "Continue own conversation");
        assert!(text.contains(name), "{lang:?}: nennt den Eintrag: {text}");
        assert!(text.contains("--resume"), "{lang:?}: nennt claude --resume: {text}");
    }
    let shells = [crate::shells::ShellSpec { id: "pwsh".into(), label: "PowerShell".into(), program: "pwsh.exe".into(), args: vec![] }];
    for claude in [false, true] {
        let ctx = egui::Context::default();
        let mut d = super::super::NewDialog::new("pwsh".into(), claude, crate::claude_opts::ClaudeOpts::default());
        for i in 1..=3 {
            if i == 2 {
                super::super::opts_tabs::set(&ctx, "newdlg", super::super::opts_tabs::Tab::Claude);
            }
            marks::begin_frame(true, Some(Spot::NewSessionResume));
            let _ = ctx.run(input(i as f64 * 0.1, vec![]), |ctx| {
                let target = super::super::folder_picker::Target::Windows;
                let _ = super::super::dialogs::new_dialog_ui(ctx, &mut d, &shells, &[], true, &Default::default(), target, Lang::En);
            });
        }
        let seen = marks::seen(Spot::NewSessionResume);
        if claude {
            assert!(seen.is_some_and(|x| x.rect.is_positive()), "Claude-Sitzung, Reiter Claude: Ziel gemeldet");
        } else {
            assert!(seen.is_none(), "Terminal ohne Claude: keine Auswahl, kein Ziel");
        }
    }
    marks::begin_frame(false, None);
}

/// #533 (3.11.0): Der Schritt „Als Administrator starten“ steht hinter „Startbefehl je Sitzung“, ist in „Was ist neu“ ab
/// 3.10.0 dabei und zeigt auf das Kästchen im Dialog „Neue Sitzung“ – auch unter Linux/macOS (dort ausgegraut), nie bei
/// einer Claude-Sitzung.
#[test]
fn admin_step_points_at_the_checkbox_in_the_new_session_dialog() {
    let s = step("data.admin");
    assert_eq!((s.since, s.spot), ("3.11.0", Some(Spot::NewSessionAdmin)));
    let data: Vec<&str> = steps::tour("data").map(|t| t.steps.iter().map(|s| s.id).collect()).unwrap_or_default();
    let at = |id: &str| data.iter().position(|s| *s == id);
    assert_eq!(at("data.admin"), at("data.startup").map(|i| i + 1), "{data:?}");
    assert!(steps::whats_new_steps("3.10.0", "3.11.0").iter().any(|s| s.id == "data.admin"));
    for (lang, text) in [(Lang::De, s.body.de), (Lang::En, s.body.en)] {
        let field = lang.t("Als Administrator starten", "Start as administrator");
        assert!(text.contains(field), "{lang:?}: nennt das Kästchen: {text}");
        assert!(text.contains("UAC") && text.contains("Admin"), "{lang:?}: UAC und Abzeichen: {text}");
    }
    let shells = [crate::shells::ShellSpec { id: "pwsh".into(), label: "PowerShell".into(), program: "pwsh.exe".into(), args: vec![] }];
    for claude in [false, true] {
        let ctx = egui::Context::default();
        let mut d = super::super::NewDialog::new("pwsh".into(), claude, crate::claude_opts::ClaudeOpts::default());
        for i in 1..=3 {
            marks::begin_frame(true, Some(Spot::NewSessionAdmin));
            let _ = ctx.run(input(i as f64 * 0.1, vec![]), |ctx| {
                let target = super::super::folder_picker::Target::Windows;
                let _ = super::super::dialogs::new_dialog_ui(ctx, &mut d, &shells, &[], true, &Default::default(), target, Lang::En);
            });
        }
        let seen = marks::seen(Spot::NewSessionAdmin);
        if claude {
            assert!(seen.is_none(), "Claude-Sitzung: kein Kästchen, kein Ziel");
        } else {
            assert!(seen.is_some_and(|x| x.rect.is_positive()), "Terminal ohne Claude: Ziel gemeldet");
        }
        assert!(!d.admin, "nur Anzeigen setzt nichts");
    }
    marks::begin_frame(false, None);
}

/// #534 (3.11.0): Der Schritt „Startbefehle in Vorlagen“ steht im Kapitel „Profile, Kommandozeile & Datenordner“ direkt
/// hinter „Als Administrator starten“ (#533, steht hinter „Startbefehl je Sitzung“) und zeigt auf das Feld „Startbefehle“
/// im Vorlagen-Editor. Das Feld meldet sich nur bei einem Eintrag ohne Claude – darum öffnet `Prep::TplEditor` den Editor ohne Claude.
#[test]
fn template_start_commands_step_points_at_the_field_in_the_template_editor() {
    let s = step("data.tpl_startup");
    assert_eq!((s.since, s.spot), ("3.11.0", Some(Spot::TemplateStartup)));
    let data: Vec<&str> = steps::tour("data").map(|t| t.steps.iter().map(|s| s.id).collect()).unwrap_or_default();
    let at = |id: &str| data.iter().position(|s| *s == id);
    assert_eq!(at("data.tpl_startup"), at("data.admin").map(|i| i + 1), "{data:?}");
    assert!(steps::whats_new_steps("3.10.0", "3.11.0").iter().any(|s| s.id == "data.tpl_startup"));
    for (lang, text) in [(Lang::De, s.body.de), (Lang::En, s.body.en)] {
        let field = lang.t("Startbefehl", "Start command");
        assert!(text.to_lowercase().contains(&field.to_lowercase()), "{lang:?}: nennt das Feld: {text}");
    }
    let shells = [crate::shells::ShellSpec { id: "pwsh".into(), label: "PowerShell".into(), program: "pwsh.exe".into(), args: vec![] }];
    for claude in [false, true] {
        let ctx = egui::Context::default();
        let mut f = super::super::tpl_lib::TplForm::blank();
        f.item.claude = claude;
        for i in 1..=3 {
            marks::begin_frame(true, Some(Spot::TemplateStartup));
            let _ = ctx.run(input(i as f64 * 0.1, vec![]), |ctx| {
                let _ = super::super::tpl_lib::tpl_form_ui(ctx, &mut f, &shells, &[], &[], true, Lang::En);
            });
        }
        let seen = marks::seen(Spot::TemplateStartup);
        if claude {
            assert!(seen.is_none(), "Claude-Eintrag: kein Feld, kein Ziel");
        } else {
            assert!(seen.is_some_and(|x| x.rect.is_positive()), "Terminal ohne Claude: Ziel gemeldet");
        }
    }
    marks::begin_frame(false, None);
}

/// #527 (3.12.0): Der Schritt „Stufe Verwalten“ steht im Kapitel „Agenten-Schnittstelle (MCP)“ direkt hinter den Stufen,
/// ist neu in 3.12.0, nennt „Zugriff je Projekt“ und „Wie global“ und zeigt auf den vierten Knopf der Stufenwahl.
#[test]
fn manage_step_points_at_the_fourth_level_button() {
    let s = step("mcp.manage");
    assert_eq!((s.since, s.spot), ("3.12.0", Some(Spot::McpManage)));
    let mcp: Vec<&str> = steps::tour("mcp").map(|t| t.steps.iter().map(|s| s.id).collect()).unwrap_or_default();
    let at = |id: &str| mcp.iter().position(|s| *s == id);
    assert_eq!(at("mcp.manage"), at("mcp.levels").map(|i| i + 1), "{mcp:?}");
    assert!(steps::whats_new_steps("3.11.0", "3.12.0").iter().any(|s| s.id == "mcp.manage"));
    assert!(!steps::whats_new_steps("3.12.0", "3.12.0").iter().any(|s| s.id == "mcp.manage"));
    for (lang, text) in [(Lang::De, s.body.de), (Lang::En, s.body.en)] {
        for word in [lang.t("„Verwalten“", "“Manage”"), lang.t("Zugriff je Projekt", "Access per project"), lang.t("„Wie global“", "“As global”"), "MCP · ◆"] {
            assert!(text.contains(word), "{lang:?}: nennt {word}: {text}");
        }
    }
    for shown in [false, true] {
        let ctx = egui::Context::default();
        let mut level = crate::mcp::McpLevel::Off;
        for i in 1..=3 {
            marks::begin_frame(shown, Some(Spot::McpManage));
            let _ = ctx.run(input(i as f64 * 0.1, vec![]), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| super::super::mcp::level_selector(ui, &mut level, Lang::En));
            });
        }
        let seen = marks::seen(Spot::McpManage);
        if shown {
            assert!(seen.is_some_and(|x| x.rect.is_positive()), "Knopf „Verwalten“ als Ziel gemeldet");
        } else {
            assert!(seen.is_none(), "ohne Tour wird nichts gemeldet");
        }
        assert_eq!(level, crate::mcp::McpLevel::Off, "nur Anzeigen setzt nichts");
    }
    marks::begin_frame(false, None);
}

/// #545 (3.12.0): Der Schritt „Agenten-Änderungen rückgängig machen“ folgt im Kapitel MCP direkt auf das Aufrufprotokoll,
/// ist neu in 3.12.0 und nennt den Knopf, die Bedingung und dass Angelegtes nur von Hand gelöscht wird.
#[test]
fn undo_step_follows_the_call_log() {
    let s = step("mcp.undo");
    assert_eq!((s.since, s.spot), ("3.12.0", Some(Spot::McpUndo)));
    let mcp: Vec<&str> = steps::tour("mcp").map(|t| t.steps.iter().map(|s| s.id).collect()).unwrap_or_default();
    let at = |id: &str| mcp.iter().position(|s| *s == id);
    assert_eq!(at("mcp.undo"), at("mcp.log").map(|i| i + 1), "{mcp:?}");
    assert!(steps::whats_new_steps("3.11.0", "3.12.0").iter().any(|s| s.id == "mcp.undo"));
    for (lang, text) in [(Lang::De, s.body.de), (Lang::En, s.body.en)] {
        for word in [lang.t("„Rückgängig“", "“Undo”"), lang.t("von Hand", "by hand"), lang.t("Verwalten", "Manage")] {
            assert!(text.contains(word), "{lang:?}: nennt {word}: {text}");
        }
    }
}

/// #574 (3.12.1): Der Schritt zu den Fensternummern folgt in der kurzen Tour auf „Weitere Fenster“, zeigt auf die Reiter der
/// Fensterleiste und nennt Nummer, Klick und Agenten.
#[test]
fn window_numbers_step_follows_more_windows() {
    let s = step("basics.window_numbers");
    assert_eq!((s.since, s.spot), ("3.12.1", Some(Spot::TitlebarTabs)));
    let basics: Vec<&str> = steps::tour("basics").map(|t| t.steps.iter().map(|s| s.id).collect()).unwrap_or_default();
    let at = |id: &str| basics.iter().position(|s| *s == id);
    assert_eq!(at("basics.window_numbers"), at("basics.windows").map(|i| i + 1), "{basics:?}");
    assert!(steps::whats_new_steps("3.12.0", "3.12.1").iter().any(|s| s.id == "basics.window_numbers"));
    assert!(!steps::whats_new_steps("3.12.1", "3.12.1").iter().any(|s| s.id == "basics.window_numbers"));
    for (lang, text) in [(Lang::De, s.body.de), (Lang::En, s.body.en)] {
        for word in ["#1", lang.t("Hauptfenster", "main window"), lang.t("Ticket", "ticket"), lang.t("Agenten", "Agents")] {
            assert!(text.contains(word), "{lang:?}: nennt {word}: {text}");
        }
    }
}

/// Die Schritte im Editor arbeiten in einer eigenen Beispieldatei der Tour im Temp-Ordner, nie in einer des Nutzers.
#[test]
fn the_editor_sample_belongs_to_the_tour() {
    let p = super::super::App::tut_sample_path();
    assert!(p.starts_with(std::env::temp_dir()), "{p:?}");
    assert!(p.to_string_lossy().contains("paneldeck-tutorial"));
    for lang in [Lang::De, Lang::En] {
        let t = super::sample_text(lang);
        assert!(t.lines().count() >= 40, "genug Zeilen für Minimap und Suche");
    }
}

#[test]
fn version_bookkeeping_offers_whats_new_only_after_an_update() {
    let mut p = store::Progress::default();
    store::note_version(&mut p, "2.6.0");
    assert_eq!(p.last_version, "2.6.0");
    assert!(p.whats_new_after.is_empty(), "erster Start: Karte statt „Was ist neu“");
    store::note_version(&mut p, "2.6.0");
    assert!(p.whats_new_after.is_empty(), "gleiche Version");
    let mut p = store::Progress { last_version: "2.5.0".into(), ..Default::default() };
    store::note_version(&mut p, "2.6.0");
    assert_eq!((p.last_version.as_str(), p.whats_new_after.as_str()), ("2.6.0", "2.5.0"));
    let mut p = store::Progress { last_version: "2.6.0".into(), ..Default::default() };
    store::note_version(&mut p, "2.6.1");
    assert!(p.whats_new_after.is_empty(), "Update ohne neue Schritte: kein Hinweis");
    let mut p = store::Progress { last_version: "2.7.0".into(), ..Default::default() };
    store::note_version(&mut p, "2.6.0");
    assert_eq!(p.last_version, "2.7.0", "ältere Version (Rückkehr) ändert nichts");
}

/// „Fortsetzen“ macht beim gemerkten Schritt weiter – auch bei einer Tour, die schon einmal ganz durchlief und in einer
/// neuen Runde mittendrin beendet wurde (Smoke: kurze Tour fertig, neu gestartet, bei `basics.new_terminal` beendet,
/// „Fortsetzen“ begann wieder bei `basics.welcome`, weil `finished` vom ersten Durchlauf stehen blieb).
#[test]
fn continue_resumes_a_new_round_of_a_finished_tour() {
    let mut p = store::Progress { last_tour: "basics".into(), ..Default::default() };
    assert_eq!(p.resumable(), None, "nichts gemerkt");
    // Erster Durchlauf bis zum Ende: Haken, kein Schritt.
    p.tours.insert("basics".into(), store::TourProgress { step: String::new(), finished: true, skipped: vec![] });
    assert_eq!(p.resumable(), None, "zu Ende gelaufen: von vorn");
    // Neue Runde, bei Schritt 3 beendet.
    p.tours.get_mut("basics").unwrap().step = "basics.new_terminal".into();
    assert_eq!(p.resumable(), Some("basics"));
    assert!(p.tours["basics"].finished, "der Haken des ersten Durchlaufs bleibt");
    // Eine Tour, die nie fertig wurde, ebenso.
    p.last_tour = "todo".into();
    p.tours.insert("todo".into(), store::TourProgress { step: "todo.ticket".into(), finished: false, skipped: vec![] });
    assert_eq!(p.resumable(), Some("todo"));
    // „Was ist neu“ ist keine Tour der Tabelle: die App fängt dann von vorn an (`tut_resumable` sucht in `TOURS`).
    assert!(steps::tour(steps::WHATS_NEW).is_none());
}

/// Smoke (#143): Die Sitzungen des Tutorial-Projekts werden mit `@(Tut-Sessions)` gezählt. Ohne `@(…)` kommt eine
/// einzelne Sitzung als PSCustomObject zurück, dessen `.Count` in Windows PowerShell 5.1 `$null` ist – die Prüfung
/// „Sitzungen im Projekt Tutorial“ schlug dann genau mit der einen Sitzung der Tour fehl (die App war richtig).
#[test]
fn smoke_counts_tutorial_sessions_as_an_array() {
    let script = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tools").join("smoke-mcp.ps1")).unwrap();
    let uses: Vec<&str> = script.lines().filter(|l| l.contains("Tut-Sessions") && !l.trim_start().starts_with("function ") && !l.trim_start().starts_with('#')).collect();
    assert!(uses.len() >= 2, "{uses:?}");
    for l in uses {
        assert!(l.contains("@(Tut-Sessions)"), "ohne @(…) zählt PowerShell 5.1 eine einzelne Sitzung als null: {l}");
    }
}

#[test]
fn progress_file_is_tolerant() {
    let p: store::Progress = serde_json::from_str("{}").unwrap();
    assert_eq!(p, store::Progress::default());
    let p: store::Progress = serde_json::from_str(r#"{"card":"never","future":1,"tours":{"basics":{"step":"basics.split","x":2}}}"#).unwrap();
    assert_eq!(p.card, store::Card::Never);
    assert_eq!(p.tours["basics"].step, "basics.split");
    let dir = std::env::temp_dir().join(format!("paneldeck-test-tutorial-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(store::load(&dir), store::Progress::default(), "fehlende Datei");
    let mut p = store::Progress { project: Some(7), todos: vec![3, 4], ..Default::default() };
    p.tours.entry("todo".into()).or_default().finished = true;
    store::save(&dir, &p);
    assert_eq!(store::load(&dir), p, "gespeichert und gelesen");
    std::fs::write(dir.join(store::FILE), "kaputt").unwrap();
    assert_eq!(store::load(&dir), store::Progress::default(), "unlesbar: frischer Stand");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prerequisites_are_looked_up_in_path_only() {
    let dir = std::env::temp_dir().join(format!("paneldeck-test-tutorial-path-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = std::env::join_paths([dir.clone()]).unwrap();
    assert!(!super::prereq::in_path(&path, &["claude.cmd"]));
    std::fs::write(dir.join("claude.cmd"), "@echo off").unwrap();
    assert!(super::prereq::in_path(&path, &["claude.exe", "claude.cmd"]));
    assert!(!super::prereq::in_path(std::ffi::OsStr::new(""), &["claude.cmd"]));
    assert!(!super::prereq::missing(steps::Need::Ollama, 1), "ein eingerichteter Server genügt");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- Ziele und Zeichnen ohne Fenster

fn input(time: f64, events: Vec<Event>) -> RawInput {
    RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))), time: Some(time), events, ..Default::default() }
}

#[test]
fn spots_are_only_recorded_while_a_tour_runs() {
    let ctx = egui::Context::default();
    let target = Rect::from_min_size(Pos2::new(40.0, 40.0), Vec2::new(30.0, 20.0));
    let run = |on: bool| {
        marks::begin_frame(on, Some(Spot::SidebarNew));
        let _ = ctx.run(input(0.1, vec![]), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                marks::spot_rect(ui, Spot::SidebarNew, target);
                let r = ui.button("x");
                use super::TutMark;
                let _ = r.spot(Spot::SidebarChat);
            });
        });
        (marks::seen(Spot::SidebarNew), marks::seen(Spot::SidebarChat))
    };
    assert_eq!(run(false), (None, None), "ohne Tour wird nichts gemeldet");
    let (a, b) = run(true);
    assert_eq!(a.map(|s| s.rect), Some(target));
    assert!(b.is_some_and(|s| s.shown.is_positive()));
    marks::begin_frame(true, None);
    assert!(marks::seen(Spot::SidebarNew).is_none(), "jedes Bild beginnt leer");
    marks::begin_frame(false, None);
}

/// Ab 3.4.0 ist die Menüleiste des Editors standardmäßig aus: die beiden Schritte mit ihr als Ziel sagen, wo sie sich
/// einschalten lässt, und `wants` meldet sie nur, solange eine Tour sie zeigen will (der Editor blendet sie dann ein).
#[test]
fn menu_bar_steps_say_it_is_off_by_default_and_the_tour_shows_it() {
    for id in ["editor.selection_menu", "editor.format"] {
        let s = steps::tour("editor").and_then(|t| t.steps.iter().find(|s| s.id == id)).expect(id);
        assert_eq!(s.spot, Some(Spot::EditorMenuBar), "{id}");
        assert!(s.body.de.contains("standardmäßig aus") && s.body.de.contains("Einstellungen → Editor → Allgemein → Menüleiste"), "{id}: {}", s.body.de);
        assert!(s.body.en.contains("off by default") && s.body.en.contains("Settings → Editor → General → Menu bar"), "{id}: {}", s.body.en);
    }
    // „Beim Speichern formatieren“ braucht den Hauptschalter der Aktionen beim Speichern (Standard aus).
    let f = steps::tour("editor").and_then(|t| t.steps.iter().find(|s| s.id == "editor.format")).unwrap();
    assert!(f.body.de.contains("Aktionen beim Speichern sind standardmäßig aus") && f.body.en.contains("Actions on save are off by default"));
    marks::begin_frame(false, Some(Spot::EditorMenuBar));
    assert!(!marks::wants(Spot::EditorMenuBar), "ohne Tour nie");
    marks::begin_frame(true, Some(Spot::EditorMenuBar));
    assert!(marks::wants(Spot::EditorMenuBar) && !marks::wants(Spot::EditorStatus));
    marks::begin_frame(true, Some(Spot::EditorStatus));
    assert!(!marks::wants(Spot::EditorMenuBar), "nur im Schritt mit diesem Ziel");
    marks::begin_frame(false, None);
}

#[test]
fn bubble_sits_next_to_the_target_and_inside_the_window() {
    let scr = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
    let size = Vec2::new(390.0, 220.0);
    for t in [
        Rect::from_min_size(Pos2::new(5.0, 5.0), Vec2::new(28.0, 28.0)),
        Rect::from_min_size(Pos2::new(1160.0, 770.0), Vec2::new(30.0, 20.0)),
        Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(260.0, 800.0)),
        Rect::from_min_size(Pos2::new(400.0, 300.0), Vec2::new(400.0, 200.0)),
    ] {
        let p = place(scr, Some(t), size);
        let b = Rect::from_min_size(p, size);
        assert!(scr.contains_rect(b), "{t:?}: Blase im Fenster ({b:?})");
        assert!(!b.intersects(t), "{t:?}: Blase verdeckt das Ziel nicht ({b:?})");
    }
    let c = Rect::from_min_size(place(scr, None, size), size).center();
    assert!((c - scr.center()).length() < 1.0, "ohne Ziel mittig");
}

fn place(scr: Rect, t: Option<Rect>, size: Vec2) -> Pos2 {
    overlay::place(scr, t, size)
}

/// Blase zeichnen und Texte bzw. Klick-Ergebnis liefern.
struct Harness {
    ctx: egui::Context,
    time: f64,
}

impl Harness {
    fn new() -> Self {
        Harness { ctx: egui::Context::default(), time: 0.0 }
    }

    fn frame<R>(&mut self, events: Vec<Event>, mut f: impl FnMut(&egui::Context) -> R) -> (R, Vec<String>) {
        self.time += 0.1;
        let mut out = None;
        let o = self.ctx.run(input(self.time, events), |ctx| {
            egui::CentralPanel::default().show(ctx, |_| {});
            out = Some(f(ctx));
        });
        let texts = o.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect();
        (out.expect("gezeichnet"), texts)
    }

    fn click_text<R>(&mut self, label: &str, mut f: impl FnMut(&egui::Context) -> R) -> Vec<R> {
        // Erst zeichnen, um die Lage des Texts zu finden, dann klicken.
        let mut results = Vec::new();
        let mut pos = None;
        for _ in 0..3 {
            self.time += 0.1;
            let mut r = None;
            let o = self.ctx.run(input(self.time, vec![]), |ctx| {
                egui::CentralPanel::default().show(ctx, |_| {});
                r = Some(f(ctx));
            });
            results.push(r.unwrap());
            pos = o.shapes.iter().find_map(|s| if let egui::Shape::Text(t) = &s.shape { (t.galley.text() == label).then(|| t.visual_bounding_rect().center()) } else { None });
        }
        let p = pos.unwrap_or_else(|| panic!("„{label}“ gezeichnet"));
        let btn = |pressed| Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for ev in [vec![Event::PointerMoved(p)], vec![btn(true)], vec![btn(false)]] {
            self.time += 0.1;
            let mut r = None;
            let _ = self.ctx.run(input(self.time, ev), |ctx| {
                egui::CentralPanel::default().show(ctx, |_| {});
                r = Some(f(ctx));
            });
            results.push(r.unwrap());
        }
        results
    }
}

fn bubble_of(lang: Lang, index: usize, total: usize) -> Bubble<'static> {
    let s = step("basics.split");
    Bubble { lang, tour: lang.t(TOURS[0].title.de, TOURS[0].title.en), title: lang.t(s.title.de, s.title.en), body: lang.t(s.body.de, s.body.en), note: None, index, total, waits: true, done: false, missing: false }
}

#[test]
fn bubble_shows_step_counter_and_buttons_in_both_languages() {
    let target = Some(Rect::from_min_size(Pos2::new(300.0, 200.0), Vec2::new(40.0, 24.0)));
    for (lang, labels) in [(Lang::En, ["Step 3/20", "Back", "Next", "Skip"]), (Lang::De, ["Schritt 3/20", "Zurück", "Weiter", "Überspringen"])] {
        let mut h = Harness::new();
        let b = bubble_of(lang, 3, 20);
        let (_, texts) = h.frame(vec![], |ctx| overlay::bubble(ctx, target, &b));
        let (_, texts2) = h.frame(vec![], |ctx| overlay::bubble(ctx, target, &b));
        let all: Vec<String> = texts.into_iter().chain(texts2).collect();
        for l in labels {
            assert!(all.iter().any(|t| t == l), "{lang:?}: „{l}“ fehlt in {all:?}");
        }
        assert!(all.iter().any(|t| t == b.title));
        for (label, want) in [(labels[1], Click::Back), (labels[2], Click::Next), (labels[3], Click::Skip)] {
            let mut h = Harness::new();
            let r = h.click_text(label, |ctx| overlay::bubble(ctx, target, &b).0);
            assert!(r.contains(&Some(want)), "{lang:?}: Klick auf „{label}“");
        }
    }
    // Letzter Schritt: „Fertig“ statt „Weiter“, kein „Überspringen“; erster Schritt: kein „Zurück“.
    let mut h = Harness::new();
    let b = bubble_of(Lang::En, 20, 20);
    let (_, t1) = h.frame(vec![], |ctx| overlay::bubble(ctx, target, &b));
    let (_, t2) = h.frame(vec![], |ctx| overlay::bubble(ctx, target, &b));
    let all: Vec<String> = t1.into_iter().chain(t2).collect();
    assert!(all.iter().any(|t| t == "Finish") && !all.iter().any(|t| t == "Skip"));
    let mut h = Harness::new();
    let b = bubble_of(Lang::En, 1, 20);
    let (_, t1) = h.frame(vec![], |ctx| overlay::bubble(ctx, target, &b));
    let (_, t2) = h.frame(vec![], |ctx| overlay::bubble(ctx, target, &b));
    assert!(!t1.iter().chain(t2.iter()).any(|t| t == "Back"));
}

#[test]
fn bubble_explains_a_missing_prerequisite_with_the_official_link() {
    let n = steps::Need::Claude;
    for lang in [Lang::En, Lang::De] {
        let mut b = bubble_of(lang, 2, 5);
        let note = lang.t(n.note().de, n.note().en);
        b.note = Some((note, n.link()));
        let mut h = Harness::new();
        let (_, t1) = h.frame(vec![], |ctx| overlay::bubble(ctx, None, &b));
        let (_, t2) = h.frame(vec![], |ctx| overlay::bubble(ctx, None, &b));
        let all: Vec<String> = t1.into_iter().chain(t2).collect();
        assert!(all.iter().any(|t| t == n.link()), "{lang:?}: Link sichtbar");
        assert!(all.iter().any(|t| t == note), "{lang:?}: Erklärung sichtbar");
    }
}

#[test]
fn first_start_card_offers_start_later_never() {
    for (lang, [start, later, never]) in [(Lang::En, ["Start", "Later", "Never"]), (Lang::De, ["Starten", "Später", "Nie"])] {
        for (label, want) in [(start, CardClick::Start), (later, CardClick::Later), (never, CardClick::Never)] {
            let mut h = Harness::new();
            let r = h.click_text(label, |ctx| overlay::card(ctx, lang));
            assert!(r.contains(&Some(want)), "{lang:?}: „{label}“");
        }
    }
}

#[test]
fn end_question_deletes_by_default_and_keeps_on_escape() {
    for (lang, del, keep) in [(Lang::En, "Delete", "Keep"), (Lang::De, "Löschen", "Behalten")] {
        let mut h = Harness::new();
        let r = h.click_text(del, |ctx| overlay::end_ask(ctx, lang, true, "x"));
        assert!(r.contains(&Some(EndClick::Delete)), "{lang:?}: Löschen");
        let mut h = Harness::new();
        let r = h.click_text(keep, |ctx| overlay::end_ask(ctx, lang, false, "x"));
        assert!(r.contains(&Some(EndClick::Keep)), "{lang:?}: Behalten");
    }
    let key = |k: egui::Key| Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    let mut h = Harness::new();
    h.frame(vec![], |ctx| overlay::end_ask(ctx, Lang::En, true, "x"));
    let (r, _) = h.frame(vec![key(egui::Key::Enter)], |ctx| overlay::end_ask(ctx, Lang::En, true, "x"));
    assert_eq!(r, Some(EndClick::Delete), "Enter = Standard Löschen");
    let mut h = Harness::new();
    h.frame(vec![], |ctx| overlay::end_ask(ctx, Lang::En, true, "x"));
    let (r, _) = h.frame(vec![key(egui::Key::Escape)], |ctx| overlay::end_ask(ctx, Lang::En, true, "x"));
    assert_eq!(r, Some(EndClick::Keep), "Esc löscht nichts");
}

#[test]
fn pulse_follows_the_animation_setting() {
    assert_eq!(overlay::pulse(1.234, false), 1.0, "ohne Animationen fest");
    let v: Vec<f32> = (0..20).map(|i| overlay::pulse(i as f64 * 0.1, true)).collect();
    assert!(v.iter().all(|x| (0.5..=1.0).contains(x)));
    assert!(v.iter().any(|x| *x < 0.8) && v.iter().any(|x| *x > 0.9), "pulsiert: {v:?}");
}

/// #460: Der Schritt zum Besitz zeigt auf die Sitzung (dort liegt „Besitz zurücknehmen“), nennt den Menüeintrag genau so
/// wie die Seitenleiste und erscheint ab 3.7.0 unter „Was ist neu“.
#[test]
fn the_ownership_step_names_the_menu_entry_and_is_new_in_3_7_0() {
    let s = step("mcp.ownership");
    assert_eq!((s.since, s.spot), ("3.7.0", Some(Spot::SessionRow)));
    let ui = ui_sources();
    for (text, entry) in [(s.body.de, "Besitz zurücknehmen"), (s.body.en, "Take back ownership")] {
        assert!(text.contains(entry), "{text}");
        assert!(ui.contains(&format!("\"{entry}\"")), "{entry} fehlt in der Oberfläche");
    }
    let ids: Vec<&str> = steps::whats_new_steps("3.6.0", "3.7.0").iter().map(|s| s.id).collect();
    assert!(ids.contains(&"mcp.ownership"), "{ids:?}");
}
