//! Die Schritte des Tutorials (#143) als Tabelle: kurze Tour und Kapitel. Jeder Schritt hat eine feste Kennung (Fortschritt
//! in `tutorial.json`), die Version, mit der er dazukam (Tour „Was ist neu“), ein Ziel (`Spot`, `None` = Blase in der
//! Mitte), Titel und Text auf Deutsch und Englisch (`Txt`, angezeigt über `lang.t(de, en)`), Vorbereitungen (`Prep`, beim
//! Betreten angewendet, damit „Weiter“ immer zu einem sichtbaren Ziel führt), eine optionale Erkennung der Aufgabe
//! (`done`: Zustand beim Betreten → jetzt; dann geht der Schritt von selbst weiter) und optional eine Voraussetzung
//! (`Need`: fehlt Claude Code oder Ollama, erklärt der Schritt das mit Link und lässt sich überspringen).
//!
//! Platzhalter im Text: `{key:<id>}` = aktuelles Tastenkürzel (`keys::DEFAULTS`).
//!
//! Neue sichtbare Funktionen bekommen hier ihre Schritte (Regel 10 in CLAUDE.md); die Tests in `tests.rs` prüfen Ziel,
//! beide Sprachen, Versionen und Platzhalter.
//!
//! Editor-Reiter (#54, 3.0.0): Kapitel `editor` und der Schritt `basics.editor`; Schritte mit Text im Editor öffnen eine
//! eigene Beispieldatei der Tour (`Prep::EditorFile`, nie eine Datei des Nutzers).
//!
//! Reiter „Zeit“ (#164, 3.2.0): Kapitel `time` (`Prep::Time(<Unterreiter>)`).

use super::marks::Spot;

/// Text in beiden Sprachen.
#[derive(Clone, Copy, Debug)]
pub(super) struct Txt {
    pub de: &'static str,
    pub en: &'static str,
}

const fn tx(de: &'static str, en: &'static str) -> Txt {
    Txt { de, en }
}

/// Was die Tour vom Zustand der Anwendung sieht (pro Bild erhoben, nur während einer Tour).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Probe {
    /// Sitzungen im Tutorial-Projekt.
    pub sessions: usize,
    /// Bereiche im Layout (nur, wenn das Tutorial-Projekt aktiv ist).
    pub panes: usize,
    /// Minimierte Sitzungen im Tutorial-Projekt.
    pub minimized: usize,
    /// Prüfsumme über eigene Namen und Farben der Tutorial-Sitzungen (Umbenennen/Farbe erkennen).
    pub names: u64,
    pub palette: bool,
    /// Offene Seite der Einstellungen (`None` = geschlossen, #395).
    pub settings: Option<super::super::settings_nav::Page>,
    /// Reiter „Todo-Liste“ aktiv.
    pub tasks: bool,
    pub expert: bool,
    /// To-dos (alle) und erledigte.
    pub todos: usize,
    pub todos_done: usize,
    /// Tickets im Experten-Projekt der Tour.
    pub tickets: usize,
    /// Reiter der Projektansicht (`planning_ui::PlanUi::tab_key`).
    pub plan_tab: &'static str,
    pub history: bool,
    pub prompts: bool,
    pub composer: bool,
    pub files: bool,
    /// Dialog „Neuer Chat“ offen.
    pub new_chat: bool,
    /// Reiter „Editor“ aktiv (#54).
    pub editor: bool,
    /// Offene Dokumente im Editor.
    pub editor_docs: usize,
    /// Teilungen des Editors.
    pub editor_groups: usize,
    /// Suchleiste des Editors offen.
    pub editor_find: bool,
    /// Cursor (Auswahlen) im aktiven Reiter des Editors.
    pub editor_cursors: usize,
    /// Reiter „Zeit“ aktiv (#164).
    pub time: bool,
    /// Reiter „Local AI“ aktiv (#482).
    pub local_ai: bool,
    /// Zahl der Wecker.
    pub alarms: usize,
}

/// Erkennung „Aufgabe erledigt“: Zustand beim Betreten des Schritts, Zustand jetzt.
pub(super) type Done = fn(&Probe, &Probe) -> bool;

/// Vorbereitung beim Betreten eines Schritts (nur, wenn der Zustand nicht schon passt).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Prep {
    /// Reiter „Terminal Hub“ zeigen.
    Terminals,
    /// Reiter „Todo-Liste“ zeigen.
    Tasks,
    /// Einstellungen schließen.
    NoSettings,
    /// Einstellungen bei dieser Seite öffnen (#395).
    Settings(super::super::settings_nav::Page),
    /// Tutorial-Projekt aktiv.
    TutProject,
    /// Tutorial-Projekt aktiv und mindestens eine Sitzung darin (sonst ein Terminal anlegen).
    Session,
    /// Befehls-Palette offen bzw. geschlossen.
    Palette(bool),
    /// Fenster Verlauf, Prompt-Bibliothek, Composer schließen.
    NoTools,
    /// Expertenmodus an bzw. aus.
    Expert(bool),
    /// Expertenmodus wie vor der Tour.
    ExpertRestore,
    /// Experten-Projekt der Tour anlegen (falls nötig) und wählen.
    PlanProject,
    /// Reiter der Projektansicht (`tab_key`).
    PlanTab(&'static str),
    /// Reiter „Editor“ zeigen (#54).
    Editor,
    /// Ordnerbaum des Editors einblenden.
    EditorTree,
    /// Linken Bereich des Editors mit dem Reiter „Gliederung“ zeigen (#397).
    EditorOutline,
    /// Linken Bereich des Editors mit dem Reiter „Hierarchie“ zeigen (#439).
    EditorHierarchy,
    /// Beispieldatei der Tour im Editor öffnen und zeigen (eine eigene Datei im Temp-Ordner, nie eine des Nutzers).
    EditorFile,
    /// Suchleiste des Editors offen (mit Ersetzen) bzw. geschlossen.
    EditorFind(bool),
    /// Fenster „In Dateien suchen“ offen bzw. geschlossen.
    EditorSearch(bool),
    /// Reiter „Zeit“ mit diesem Unterreiter zeigen (#164).
    Time(super::super::time_ui::Sub),
    /// Dialog „Neue Sitzung“ für ein Terminal ohne Claude offen, Reiter „Allgemein“ (#422: dort steht das Feld
    /// „Startbefehl“). Den so geöffneten Dialog schließt die Tour beim nächsten Schritt und am Ende wieder.
    NewDialog,
    /// Dialog „Neue Sitzung“ für Claude offen, Reiter „Claude“ (#535: dort steht „Fortsetzen nach Neustart“). Wie `NewDialog`
    /// schließt die Tour ihn beim nächsten Schritt wieder.
    NewDialogClaude,
    /// Editor einer neuen Terminal-Vorlage ohne Claude offen, Reiter „Allgemein“ (#534: dort stehen die „Startbefehle“).
    /// Den so geöffneten Editor schließt die Tour beim nächsten Schritt und am Ende wieder (gespeichert wird nichts).
    TplEditor,
    /// Reiter „Local AI“ mit dieser Ansicht zeigen (#482).
    LocalAi(super::super::local_ai::View),
}

/// Voraussetzung eines Schritts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Need {
    Claude,
    Ollama,
}

impl Need {
    pub(super) fn link(self) -> &'static str {
        match self {
            Need::Claude => "https://docs.anthropic.com/en/docs/claude-code",
            Need::Ollama => "https://ollama.com/download",
        }
    }

    pub(super) fn note(self) -> Txt {
        match self {
            Need::Claude => tx(
                "Claude Code ist auf diesem Rechner nicht gefunden worden (nicht im PATH). Die Installation erklärt die offizielle Anleitung; du kannst diesen Schritt auch überspringen.",
                "Claude Code was not found on this computer (not in PATH). The official guide explains how to install it; you can also skip this step.",
            ),
            Need::Ollama => tx(
                "Ollama ist auf diesem Rechner nicht gefunden worden (nicht im PATH) und noch kein Server eingerichtet. Ollama gibt es kostenlos auf der offiziellen Seite; du kannst diesen Schritt auch überspringen.",
                "Ollama was not found on this computer (not in PATH) and no server is set up yet. Ollama is available for free on its official page; you can also skip this step.",
            ),
        }
    }
}

/// Ein Schritt.
pub(super) struct Step {
    pub id: &'static str,
    /// Version, mit der die gezeigte Funktion (und damit der Schritt) dazukam.
    pub since: &'static str,
    pub spot: Option<Spot>,
    pub title: Txt,
    pub body: Txt,
    pub prep: &'static [Prep],
    pub done: Option<Done>,
    pub need: Option<Need>,
}

/// Eine Tour (kurze Tour oder Kapitel).
pub(super) struct Tour {
    pub id: &'static str,
    pub title: Txt,
    pub summary: Txt,
    pub steps: &'static [Step],
}

// Erkennungen
fn sessions_grew(a: &Probe, b: &Probe) -> bool {
    b.sessions > a.sessions
}
fn names_changed(a: &Probe, b: &Probe) -> bool {
    b.names != a.names && b.sessions >= a.sessions
}
fn panes_grew(a: &Probe, b: &Probe) -> bool {
    b.panes > a.panes
}
fn minimized_grew(a: &Probe, b: &Probe) -> bool {
    b.minimized > a.minimized
}
fn palette_opened(a: &Probe, b: &Probe) -> bool {
    b.palette && !a.palette
}
fn tasks_shown(a: &Probe, b: &Probe) -> bool {
    b.tasks && !a.tasks
}
fn todos_grew(a: &Probe, b: &Probe) -> bool {
    b.todos > a.todos
}
fn todos_done_grew(a: &Probe, b: &Probe) -> bool {
    b.todos_done > a.todos_done
}
fn expert_toggled(a: &Probe, b: &Probe) -> bool {
    b.expert != a.expert
}
fn expert_on(a: &Probe, b: &Probe) -> bool {
    b.expert && !a.expert
}
fn tickets_grew(a: &Probe, b: &Probe) -> bool {
    b.tickets > a.tickets
}
fn boards_shown(a: &Probe, b: &Probe) -> bool {
    b.plan_tab == "boards" && a.plan_tab != "boards"
}
fn backlog_shown(a: &Probe, b: &Probe) -> bool {
    b.plan_tab == "backlog" && a.plan_tab != "backlog"
}
fn search_shown(a: &Probe, b: &Probe) -> bool {
    b.plan_tab == "search" && a.plan_tab != "search"
}
fn history_opened(a: &Probe, b: &Probe) -> bool {
    b.history && !a.history
}
fn prompts_opened(a: &Probe, b: &Probe) -> bool {
    b.prompts && !a.prompts
}
fn composer_opened(a: &Probe, b: &Probe) -> bool {
    b.composer && !a.composer
}
fn files_toggled(a: &Probe, b: &Probe) -> bool {
    b.files != a.files
}
fn chat_started(a: &Probe, b: &Probe) -> bool {
    (b.new_chat && !a.new_chat) || b.sessions > a.sessions
}
fn editor_shown(a: &Probe, b: &Probe) -> bool {
    b.editor && !a.editor
}
fn editor_docs_grew(a: &Probe, b: &Probe) -> bool {
    b.editor_docs > a.editor_docs
}
fn editor_split(a: &Probe, b: &Probe) -> bool {
    b.editor_groups > a.editor_groups
}
fn editor_find_opened(a: &Probe, b: &Probe) -> bool {
    b.editor_find && !a.editor_find
}
fn editor_cursor_added(a: &Probe, b: &Probe) -> bool {
    b.editor_cursors > 1 && b.editor_cursors > a.editor_cursors
}
fn time_shown(a: &Probe, b: &Probe) -> bool {
    b.time && !a.time
}
fn local_ai_shown(a: &Probe, b: &Probe) -> bool {
    b.local_ai && !a.local_ai
}
fn alarms_grew(a: &Probe, b: &Probe) -> bool {
    b.alarms > a.alarms
}

// Seiten der Einstellungen (#395): feste Kennungen statt Reiter-Indizes.
use super::super::settings_nav::Page;

const HUB: &[Prep] = &[Prep::Terminals, Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::TutProject];
/// Editor mit der Beispieldatei der Tour, ohne Suchleiste und Suchfenster.
const EDITOR_FILE: &[Prep] = &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::EditorSearch(false), Prep::Editor, Prep::EditorFile, Prep::EditorFind(false)];
const HUB_SESSION: &[Prep] = &[Prep::Terminals, Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::Session];
const TODO_SIMPLE: &[Prep] = &[Prep::NoSettings, Prep::Tasks, Prep::Expert(false)];
const PLAN: &[Prep] = &[Prep::NoSettings, Prep::Tasks, Prep::Expert(true), Prep::PlanProject];
/// Reiter „Local AI“ (#482) im Tutorial-Projekt, Ansicht Chats, Modelle, Prompts, Wissen, Bilder bzw. Galerie.
const LOCAL_AI_CHATS: &[Prep] = &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::TutProject, Prep::LocalAi(AiView::Chats)];
const LOCAL_AI_MODELS: &[Prep] = &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::TutProject, Prep::LocalAi(AiView::Models)];
const LOCAL_AI_PROMPTS: &[Prep] = &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::TutProject, Prep::LocalAi(AiView::Prompts)];
const LOCAL_AI_KNOWLEDGE: &[Prep] = &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::TutProject, Prep::LocalAi(AiView::Knowledge)];
const LOCAL_AI_IMAGES: &[Prep] = &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::TutProject, Prep::LocalAi(AiView::Images)];
const LOCAL_AI_GALLERY: &[Prep] = &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::TutProject, Prep::LocalAi(AiView::Gallery)];

use super::super::local_ai::View as AiView;

/// Die kurze Tour: zeigt alles grob.
const BASICS: &[Step] = &[
    Step {
        // Begrüßung der kurzen Tour selbst (keine eigene Funktion): gilt als älteste, damit „Was ist neu“ sie nicht zeigt.
        id: "basics.welcome",
        since: "1.0.0",
        spot: None,
        title: tx("Willkommen zur Tour", "Welcome to the tour"),
        body: tx(
            "Diese kurze Tour (etwa 3 Minuten) zeigt die wichtigsten Teile von Paneldeck. Sie läuft in einem eigenen Projekt „Tutorial“ mit eigenen Sitzungen – deine Sitzungen bleiben unberührt. Schritte mit einer Aufgabe gehen von selbst weiter, sobald du sie erledigt hast; „Weiter“ und „Überspringen“ gehen immer. Esc oder × beendet die Tour, dein Fortschritt bleibt erhalten.",
            "This short tour (about 3 minutes) shows the main parts of Paneldeck. It runs in its own project “Tutorial” with its own sessions – your sessions stay untouched. Steps with a task continue by themselves once you have done it; “Next” and “Skip” always work. Esc or × ends the tour, your progress is kept.",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        id: "basics.sidebar",
        since: "1.0.0",
        spot: Some(Spot::Sidebar),
        title: tx("Die Seitenleiste", "The sidebar"),
        body: tx(
            "Links stehen die Sitzungen des aktuellen Projekts. Die Werkzeugleiste oben startet Sitzungen und öffnet Werkzeuge; unten liegen Prozesse und Vorlagen.",
            "On the left you see the sessions of the current project. The toolbar on top starts sessions and opens tools; processes and templates sit at the bottom.",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        id: "basics.new_terminal",
        since: "1.0.0",
        spot: Some(Spot::SidebarNew),
        title: tx("Ein Terminal starten", "Start a terminal"),
        body: tx(
            "Klicke auf +, um „Neue Sitzung“ zu öffnen und ein Terminal zu starten – oder nimm „Neues Terminal“ in der Mitte bzw. {key:new}. Die Tour geht weiter, sobald das Terminal da ist.",
            "Click + to open “New session” and start a terminal – or use “New terminal” in the middle or {key:new}. The tour continues once the terminal is there.",
        ),
        prep: HUB,
        done: Some(sessions_grew),
        need: None,
    },
    Step {
        id: "basics.rename",
        since: "1.0.0",
        spot: Some(Spot::SessionRow),
        title: tx("Umbenennen und Farbe", "Rename and colour"),
        body: tx(
            "Ein Rechtsklick auf die Sitzung öffnet ihr Menü: „Umbenennen (F2)“, „Farbe“, Ordner, Tags und mehr. Gib dem Terminal einen Namen oder eine Farbe, um weiterzumachen.",
            "Right-click the session to open its menu: “Rename (F2)”, “Color”, folders, tags and more. Give the terminal a name or a colour to continue.",
        ),
        prep: HUB_SESSION,
        done: Some(names_changed),
        need: None,
    },
    Step {
        id: "basics.projects",
        since: "1.0.0",
        spot: Some(Spot::ProjectBar),
        title: tx("Projekte", "Projects"),
        body: tx(
            "Projekte halten Sitzungen auseinander, jedes mit eigenem Layout. Gerade bist du im Projekt „Tutorial“. + legt ein Projekt an, ein Rechtsklick benennt es um oder setzt Farbe und Standardordner; Strg+Umschalt+1…9 wechselt.",
            "Projects keep sessions apart, each with its own layout. Right now you are in the project “Tutorial”. + creates a project, a right-click renames it or sets its colour and default folder; Ctrl+Shift+1…9 switches.",
        ),
        prep: HUB_SESSION,
        done: None,
        need: None,
    },
    Step {
        id: "basics.split",
        since: "1.0.0",
        spot: Some(Spot::PaneSplit),
        title: tx("Bereich teilen", "Split the pane"),
        body: tx(
            "Dieser Knopf im Kopf des Bereichs teilt ihn nach rechts ({key:split_r}, darunter: {key:split_d}). Teile ihn einmal, um weiterzumachen.",
            "This button in the pane header splits the pane to the right ({key:split_r}, below: {key:split_d}). Split it once to continue.",
        ),
        prep: HUB_SESSION,
        done: Some(panes_grew),
        need: None,
    },
    Step {
        id: "basics.minimize",
        since: "2.2.0",
        spot: Some(Spot::PaneMinimize),
        title: tx("Bereich minimieren", "Minimize a pane"),
        body: tx(
            "Minimieren nimmt einen Bereich aus dem Layout ({key:hide}) – die Sitzung läuft weiter und kommt mit einem Klick in der Seitenleiste zurück. Probier es aus.",
            "Minimize takes a pane out of the layout ({key:hide}) – the session keeps running and comes back with a click in the sidebar. Try it.",
        ),
        prep: HUB_SESSION,
        done: Some(minimized_grew),
        need: None,
    },
    Step {
        id: "basics.windows",
        since: "2.1.0",
        spot: Some(Spot::TitlebarTabs),
        title: tx("Weitere Fenster", "More windows"),
        body: tx(
            "Strg+Klick auf einen Reiter hier oben (Terminal Hub, Todo-Liste, Editor) öffnet ihn in einem neuen Fenster. Auch eine Sitzung bekommt ein eigenes Fenster: Rechtsklick → „In eigenem Fenster öffnen“.",
            "Ctrl+click a tab up here (Terminal Hub, To-do list, Editor) to open it in a new window. A session can get its own window too: right-click it → “Open in own window”.",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        id: "basics.window_numbers",
        since: "3.12.1",
        spot: Some(Spot::TitlebarTabs),
        title: tx("Fenster haben Nummern", "Windows have numbers"),
        body: tx(
            "Sobald mehr als ein Fenster offen ist, steht vor jedem Titel seine Nummer: #1 ist das Hauptfenster. Klickst du auf den Ticket-Chip einer Sitzung oder mit Strg auf einen Dateipfad in Git Bash oder WSL, öffnet sich das in dem Fenster, das die Todo-Liste bzw. den Editor schon zeigt – dein Terminal bleibt stehen. Windows-Pfade öffnen wie bisher im Standardprogramm. Agenten bleiben in ihrem Fenster; sag ihnen die Nummer, wenn sie ein anderes nehmen sollen.",
            "As soon as more than one window is open, every title starts with its number: #1 is the main window. Click the ticket chip of a session, or Ctrl+click a file path in Git Bash or WSL, and it opens in the window that already shows the to-do list or the editor – your terminal stays where it is. Windows paths still open in the default program. Agents stay in their own window; tell them the number if they should use another one.",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        id: "basics.editor",
        since: "3.0.0",
        spot: Some(Spot::TitlebarEditor),
        title: tx("Editor", "Editor"),
        body: tx(
            "Der Reiter Editor ({key:mode_editor}) ist ein eigener Texteditor: Reiter, Teilungen, Suchen und Ersetzen, mehrere Cursor, Suche in Dateien. Klick darauf und sieh dich um – das Kapitel „Der Editor“ zeigt mehr.",
            "The Editor tab ({key:mode_editor}) is a text editor of its own: tabs, splits, find and replace, multiple cursors, search in files. Click it and have a look – the chapter “The editor” shows more.",
        ),
        prep: HUB,
        done: Some(editor_shown),
        need: None,
    },
    Step {
        id: "basics.palette",
        since: "1.0.0",
        spot: Some(Spot::SidebarPalette),
        title: tx("Befehls-Palette", "Command palette"),
        body: tx(
            "Jeder Befehl steht in der Befehls-Palette: Klick auf die Lupe oder {key:palette}. Öffne sie, um weiterzumachen.",
            "Every command is in the command palette: click the magnifier or press {key:palette}. Open it to continue.",
        ),
        prep: HUB,
        done: Some(palette_opened),
        need: None,
    },
    Step {
        id: "basics.palette_use",
        since: "1.0.0",
        spot: Some(Spot::Palette),
        title: tx("Tippen zum Suchen", "Type to search"),
        body: tx(
            "Tippe ein paar Buchstaben – z. B. „teilen“ oder „Tutorial“ – und drücke Enter für den markierten Befehl. Esc schließt die Palette.",
            "Type a few letters – e.g. “split” or “tutorial” – and press Enter to run the highlighted command. Esc closes the palette.",
        ),
        prep: &[Prep::Terminals, Prep::NoSettings, Prep::NoTools, Prep::Palette(true)],
        done: None,
        need: None,
    },
    Step {
        id: "basics.shortcuts",
        since: "1.0.0",
        spot: Some(Spot::TabShortcuts),
        title: tx("Tastenkürzel", "Keyboard shortcuts"),
        body: tx(
            "Hier lassen sich alle Tastenkürzel ändern: Klick auf ein Kürzel und die neue Tastenkombination drücken.",
            "All keyboard shortcuts can be changed here: click a shortcut and press the new key combination.",
        ),
        prep: &[Prep::Terminals, Prep::Palette(false), Prep::NoTools, Prep::Settings(Page::Shortcuts)],
        done: None,
        need: None,
    },
    Step {
        id: "basics.claude",
        since: "1.0.0",
        spot: Some(Spot::SidebarClaude),
        title: tx("Claude Code", "Claude Code"),
        body: tx(
            "Der Funken-Knopf startet eine Claude-Code-Sitzung mit Modell, Aufwand und Berechtigungsmodus deiner Wahl. Paneldeck zeigt ihren Status in der Seitenleiste und im Kopf des Bereichs. Ohne Claude Code lässt sich der Claude-Modus unter Einstellungen → Claude → Allgemein abschalten.",
            "The spark button starts a Claude Code session with the model, effort and permission mode of your choice. Paneldeck shows its status in the sidebar and in the pane header. Without Claude Code, Claude mode can be switched off under Settings → Claude → General.",
        ),
        prep: HUB,
        done: None,
        need: Some(Need::Claude),
    },
    Step {
        id: "basics.costs",
        since: "1.0.0",
        spot: Some(Spot::SidebarFooter),
        title: tx("Status und Kosten", "Status and costs"),
        body: tx(
            "Hier unten summiert Paneldeck Token und geschätzte Kosten aller Claude-Sitzungen (sobald es welche gibt); ein Klick öffnet die Kostenübersicht je Sitzung und Tag. Ein Tages- oder Sitzungsbudget stellst du unter Einstellungen → Claude → Kosten & Budget ein.",
            "Down here Paneldeck sums up the tokens and estimated costs of all Claude sessions (once there are any); a click opens the cost overview per session and day. A daily or session budget is set under Settings → Claude → Costs & budget.",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        id: "basics.chat",
        since: "2.2.0",
        spot: Some(Spot::SidebarChat),
        title: tx("Chats mit lokalen Modellen", "Chats with local models"),
        body: tx(
            "Dieser Knopf öffnet einen Chat mit einem lokalen Modell (llama.cpp, Ollama oder ein OpenAI-kompatibler Server); der Chat erscheint im Reiter „Local AI“. Wie man das einrichtet, zeigt das Kapitel „Chats mit lokalen Modellen“.",
            "This button opens a chat with a local model (llama.cpp, Ollama or an OpenAI-compatible server); the chat appears in the “Local AI” tab. The chapter “Chats with local models” shows how to set it up.",
        ),
        prep: HUB,
        done: None,
        need: Some(Need::Ollama),
    },
    Step {
        id: "basics.local_ai",
        since: "3.9.0",
        spot: Some(Spot::TitlebarLocalAi),
        title: tx("Der Reiter Local AI", "The Local AI tab"),
        body: tx(
            "Neu: Alles rund um lokale Modelle steht jetzt in einem eigenen Reiter – Chats, Modelle, Prompts und Wissen; der Terminal Hub zeigt nur noch Terminals. Öffne den Reiter mit einem Klick oder {key:mode_local_ai}, um weiterzumachen.",
            "New: everything around local models now lives in its own tab – chats, models, prompts and knowledge; the Terminal Hub only shows terminals. Open the tab with a click or {key:mode_local_ai} to continue.",
        ),
        prep: HUB,
        done: Some(local_ai_shown),
        need: None,
    },
    Step {
        id: "basics.knowledge",
        since: "3.8.0",
        spot: Some(Spot::LocalAiKnowledge),
        title: tx("Wissensdatenbank", "Knowledge base"),
        body: tx(
            "Seit 3.9.0 im Reiter „Local AI“ → Wissen: Hier machst du Bücher und Dokumente (PDF, EPUB, TXT, Markdown, Bilder) für deine Chats und – auf Wunsch – für Agenten durchsuchbar, komplett offline. Standardmäßig aus; einschalten, Datenbank anlegen, Dateien hineinziehen. Im Kopf eines Chats wählst du dann die Datenbank: die besten Abschnitte kommen automatisch dazu, die Antwort nennt die Quelle.",
            "Since 3.9.0 in the “Local AI” tab → Knowledge: here you make books and documents (PDF, EPUB, TXT, Markdown, images) searchable for your chats and – if you want – for agents, fully offline. Off by default; switch it on, create a base, drop files in. In the header of a chat you then choose the base: the best chunks are added automatically, and the answer names the source.",
        ),
        prep: LOCAL_AI_KNOWLEDGE,
        done: None,
        need: None,
    },
    Step {
        id: "basics.todo",
        since: "2.0.0",
        spot: Some(Spot::TitlebarTodo),
        title: tx("Todo-Liste", "To-do list"),
        body: tx(
            "Dieser Reiter wechselt zur Todo-Liste ({key:mode_tasks}). Klicke darauf, um weiterzumachen.",
            "This tab switches to the to-do list ({key:mode_tasks}). Click it to continue.",
        ),
        prep: HUB,
        done: Some(tasks_shown),
        need: None,
    },
    Step {
        id: "basics.todo_add",
        since: "2.0.0",
        spot: Some(Spot::TodoInput),
        title: tx("Ein To-do anlegen", "Add a to-do"),
        body: tx(
            "Schreib hier ein To-do und drücke Enter. „Mehr …“ ergänzt Titel, Tags und Fälligkeit. In der Tour angelegte To-dos werden mit dem Tutorial-Projekt entfernt.",
            "Type a to-do here and press Enter. “More …” adds a title, tags and a due date. To-dos created during the tour are removed together with the tutorial project.",
        ),
        prep: TODO_SIMPLE,
        done: Some(todos_grew),
        need: None,
    },
    Step {
        id: "basics.todo_check",
        since: "2.0.0",
        spot: Some(Spot::TodoList),
        title: tx("Abhaken", "Tick it off"),
        body: tx(
            "Hake das To-do mit dem Haken auf der Karte ab. Ein Klick auf die Karte bearbeitet sie, Ziehen sortiert.",
            "Tick the to-do off with the check mark on its card. A click on the card edits it, dragging sorts it.",
        ),
        prep: TODO_SIMPLE,
        done: Some(todos_done_grew),
        need: None,
    },
    Step {
        id: "basics.expert",
        since: "2.0.0",
        spot: Some(Spot::ExpertToggle),
        title: tx("Expertenmodus", "Expert mode"),
        body: tx(
            "Der Expertenmodus macht aus der Liste Projekte mit Tickets, Boards, Sprints und einer Abfragesprache. Schalte ihn einmal um und sieh dich um – die Tour stellt ihn danach zurück. Mehr zeigt das Kapitel „Todo-Liste & Expertenmodus“.",
            "Expert mode turns the list into projects with tickets, boards, sprints and a query language. Switch it over once and have a look – the tour puts it back afterwards. The chapter “To-do list & expert mode” shows more.",
        ),
        prep: &[Prep::NoSettings, Prep::Tasks],
        done: Some(expert_toggled),
        need: None,
    },
    Step {
        id: "basics.mcp",
        since: "1.0.0",
        spot: Some(Spot::McpLevel),
        title: tx("Agenten-Schnittstelle (MCP)", "Agent interface (MCP)"),
        body: tx(
            "Agenten wie Claude Code können deine Sitzungen über MCP sehen und steuern. Standardmäßig ist das aus; hier wählst du „Nur lesen“ oder „Steuern“, weiter unten trägst du Paneldeck in Claude Code ein. Das Kapitel „Agenten-Schnittstelle (MCP)“ erklärt die Stufen.",
            "Agents such as Claude Code can see and control your sessions through MCP. It is off by default; choose “Read only” or “Control” here and register Paneldeck with Claude Code further down. The chapter “Agent interface (MCP)” explains the levels.",
        ),
        prep: &[Prep::ExpertRestore, Prep::Terminals, Prep::Palette(false), Prep::NoTools, Prep::Settings(Page::AgentsAccess)],
        done: None,
        need: None,
    },
    Step {
        id: "basics.help",
        since: "3.0.0",
        spot: Some(Spot::AboutTutorial),
        title: tx("Tour und Kapitel", "Tour and chapters"),
        body: tx(
            "Das war's! Die Tour und die Kapitel zu einzelnen Themen findest du immer hier, in der Befehls-Palette („Tutorial“) und im leeren Terminal Hub. Zum Schluss entscheidest du, ob das Tutorial-Projekt bleibt.",
            "That's it! The tour and the chapters on single topics are always here, in the command palette (“Tutorial”) and in the empty Terminal Hub. At the end you decide whether the tutorial project is kept.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::AboutTutorial)],
        done: None,
        need: None,
    },
];

/// Kapitel „Der Editor“ (#54, 3.0.0). Schritte mit Text arbeiten in der Beispieldatei der Tour (`Prep::EditorFile`).
const EDITOR: &[Step] = &[
    Step {
        id: "editor.intro",
        since: "3.0.0",
        spot: Some(Spot::TitlebarEditor),
        title: tx("Der Reiter Editor", "The Editor tab"),
        body: tx(
            "Der Editor ist ein schlichter Texteditor mit eigenem Ordnerbaum und eigenen Dateien – unabhängig von den Terminals. Öffne ihn mit einem Klick oder {key:mode_editor}, um weiterzumachen.",
            "The editor is a plain text editor with its own folder tree and its own files – independent of the terminals. Open it with a click or {key:mode_editor} to continue.",
        ),
        prep: HUB,
        done: Some(editor_shown),
        need: None,
    },
    Step {
        id: "editor.open",
        since: "3.0.0",
        spot: Some(Spot::EditorTree),
        title: tx("Dateien und Ordner öffnen", "Open files and folders"),
        body: tx(
            "„Ordner öffnen …“ (Strg+Umschalt+O) zeigt einen Ordner als Baum; ein Klick öffnet eine Datei in einem Reiter, Strg+O öffnet eine einzelne Datei, Strg+B blendet den Baum aus. Ungespeicherte Änderungen überstehen einen Neustart. Öffne eine Datei, um weiterzumachen – oder geh mit „Weiter“ zur Beispieldatei der Tour.",
            "“Open folder …” (Ctrl+Shift+O) shows a folder as a tree; a click opens a file in a tab, Ctrl+O opens a single file, Ctrl+B hides the tree. Unsaved changes survive a restart. Open a file to continue – or use “Next” to get the tour's sample file.",
        ),
        prep: &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::EditorSearch(false), Prep::Editor, Prep::EditorTree],
        done: Some(editor_docs_grew),
        need: None,
    },
    Step {
        id: "editor.tabs",
        since: "3.0.0",
        spot: Some(Spot::EditorTabBar),
        title: tx("Reiter", "Tabs"),
        body: tx(
            "Die Tour hat eine eigene Beispieldatei geöffnet. Jede Teilung hat ihre eigene Reiterleiste: Reiter lassen sich ziehen – auch in eine andere Teilung –, Mittelklick schließt, Strg+Tab wechselt. Ein Punkt zeigt ungespeicherte Änderungen; Strg+S speichert.",
            "The tour opened a sample file of its own. Every split has its own tab bar: drag tabs – also into another split –, middle-click closes, Ctrl+Tab switches. A dot shows unsaved changes; Ctrl+S saves.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.split",
        since: "3.0.0",
        spot: Some(Spot::EditorSplit),
        title: tx("Teilen", "Split"),
        body: tx(
            "Teile den Editor nach rechts ({key:split_r}) oder nach unten ({key:split_d}), wie im Terminal Hub; Strg+Alt+Pfeil wechselt die Teilung. Dieselbe Datei in zwei Teilungen bleibt gleich, jede mit eigenem Cursor. Teile ihn einmal, um weiterzumachen.",
            "Split the editor to the right ({key:split_r}) or below ({key:split_d}), like in the Terminal Hub; Ctrl+Alt+arrow moves between splits. The same file in two splits stays in sync, each with its own cursor. Split it once to continue.",
        ),
        prep: EDITOR_FILE,
        done: Some(editor_split),
        need: None,
    },
    Step {
        id: "editor.find",
        since: "3.0.0",
        spot: Some(Spot::EditorText),
        title: tx("Suchen", "Find"),
        body: tx(
            "Klick in den Text und drücke Strg+F zum Suchen oder Strg+H zum Ersetzen. Öffne die Suche, um weiterzumachen.",
            "Click into the text and press Ctrl+F to find or Ctrl+H to replace. Open the search to continue.",
        ),
        prep: EDITOR_FILE,
        done: Some(editor_find_opened),
        need: None,
    },
    Step {
        id: "editor.replace",
        since: "3.0.0",
        spot: Some(Spot::EditorFind),
        title: tx("Suchen und Ersetzen", "Find and replace"),
        body: tx(
            "Aa beachtet Groß-/Kleinschreibung, W sucht ganze Wörter, .* nimmt reguläre Ausdrücke (beim Ersetzen mit $1 für Gruppen). Enter springt zum nächsten Treffer, „Alle ersetzen“ ist ein Schritt zum Rückgängigmachen. Esc schließt die Leiste.",
            "Aa matches case, W finds whole words, .* takes regular expressions (with $1 for groups when replacing). Enter jumps to the next match, “Replace all” is one step to undo. Esc closes the bar.",
        ),
        prep: &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::EditorSearch(false), Prep::Editor, Prep::EditorFile, Prep::EditorFind(true)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.cursors",
        since: "3.0.0",
        spot: Some(Spot::EditorText),
        title: tx("Mehrere Cursor", "Multiple cursors"),
        body: tx(
            "Mehrere Cursor sind standardmäßig aus: Einstellungen → Editor → Allgemein schaltet die Kürzel ({key:ed_next_occurrence} nächstes Vorkommen, {key:ed_all_occurrences} alle), Alt+Klick und die mittlere Maustaste (Spalte ziehen) einzeln ein. Alles, was du tippst, geht dann an alle Cursor; Esc lässt nur einen übrig. Mit eingeschaltetem Alt+Klick: setz einen zweiten Cursor, um weiterzumachen – oder klick auf „Weiter“.",
            "Multiple cursors are off by default: Settings → Editor → General switches on the shortcuts ({key:ed_next_occurrence} next occurrence, {key:ed_all_occurrences} all of them), Alt+click and the middle mouse button (drag a column) one by one. Everything you type then goes to all cursors; Esc keeps only one. With Alt+click on: add a second cursor to continue – or click “Next”.",
        ),
        prep: EDITOR_FILE,
        done: Some(editor_cursor_added),
        need: None,
    },
    Step {
        id: "editor.smart",
        since: "3.3.0",
        spot: Some(Spot::EditorStatus),
        title: tx("Smart-Modus", "Smart mode"),
        body: tx(
            "In der Statusleiste lässt sich der Modus auf „Smart“ stellen: Dann liefert ein Sprachserver aus dem PATH (z. B. rust-analyzer, pyright, typescript-language-server) Vervollständigen ({key:ed_complete}) und Diagnosen als Wellenlinien. Er startet erst, wenn du dem Projektordner vertraust – eine Leiste über dem Text fragt. Der Zähler in der Statusleiste bzw. {key:ed_problems} öffnet die Problemliste, {key:ed_next_problem} springt zum nächsten Problem.",
            "In the status bar the mode can be set to “Smart”: a language server from PATH (e.g. rust-analyzer, pyright, typescript-language-server) then provides completion ({key:ed_complete}) and diagnostics as squiggles. It only starts once you trust the project folder – a bar above the text asks. The counter in the status bar or {key:ed_problems} opens the problem list, {key:ed_next_problem} jumps to the next problem.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.smart_nav",
        since: "3.5.0",
        spot: Some(Spot::EditorText),
        title: tx("Smart-Modus: springen und nachsehen", "Smart mode: jump and look up"),
        body: tx(
            "Im Smart-Modus springt {key:ed_goto_definition} oder Strg+Klick zur Definition (die Datei öffnet sich bei Bedarf), {key:ed_peek} zeigt sie als Vorschau im Text, {key:ed_references} listet alle Verweise unten. {key:ed_back} / {key:ed_forward} und die Maus-Seitentasten gehen zurück und vor. Ruht die Maus auf einem Namen, zeigt ein Popup Diagnose und Dokumentation ({key:ed_hover} am Cursor); nach „(“ erscheint die Signaturhilfe ({key:ed_signature}).",
            "In smart mode {key:ed_goto_definition} or Ctrl+click jumps to the definition (opening its file if needed), {key:ed_peek} shows it as a preview inside the text, {key:ed_references} lists all references at the bottom. {key:ed_back} / {key:ed_forward} and the mouse side buttons go back and forward. When the mouse rests on a name, a popup shows the diagnostic and documentation ({key:ed_hover} at the cursor); after “(” signature help appears ({key:ed_signature}).",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.smart_edit",
        since: "3.5.0",
        spot: Some(Spot::EditorText),
        title: tx("Smart-Modus: umbenennen, Quick-Fixes, formatieren", "Smart mode: rename, quick fixes, format"),
        body: tx(
            "{key:ed_rename} benennt das Symbol am Cursor um: Betrifft es nur diese Datei, ist es sofort ein Rückgängig-Schritt, sonst zeigt eine Vorschau jede Datei als Diff mit Häkchen (geschlossene Dateien werden geöffnet, aber nicht gespeichert). Steht auf der Cursorzeile eine Diagnose mit Quick-Fix, erscheint links eine Glühbirne – Klick oder {key:ed_quick_fix} öffnet die Aktionen, auch im Kontextmenü. {key:ed_format} formatiert im Smart-Modus über den Sprachserver (mit Vorschau); JSON und XML bleiben beim eingebauten Formatierer.",
            "{key:ed_rename} renames the symbol at the cursor: if only this file is affected it is one undo step right away, otherwise a preview shows every file as a diff with a checkbox (closed files are opened but not saved). When the cursor line has a diagnostic with a quick fix, a light bulb appears on the left – a click or {key:ed_quick_fix} opens the actions, also in the context menu. {key:ed_format} formats through the language server in smart mode (with a preview); JSON and XML stay with the built-in formatter.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.smart_links",
        since: "3.5.2",
        spot: Some(Spot::EditorText),
        title: tx("Smart-Modus: Links, Verwendungen, Hover-Größe", "Smart mode: links, usages, hover size"),
        body: tx(
            "Bei gedrückter Strg-Taste wird ein Name, zu dem der Sprachserver eine Definition kennt, zum Link: Der Zeiger wird zur Hand und der Name unterstrichen; Strg+Klick springt hin. Auf der Deklaration selbst zeigen Strg+Klick und {key:ed_goto_definition} stattdessen die Verwendungen: genau eine springt direkt, mehrere öffnen die Liste unten (abschaltbar unter Einstellungen → Editor → Smart-Modus). Das Hover-Popup lässt sich am Rand oder an der Ecke größer und kleiner ziehen (Doppelklick auf die Ecke = Standardgröße); Esc schließt es.",
            "While Ctrl is held, a name for which the language server knows a definition becomes a link: the pointer turns into a hand and the name is underlined; Ctrl+click jumps there. On the declaration itself, Ctrl+click and {key:ed_goto_definition} show the usages instead: exactly one jumps straight there, several open the list at the bottom (can be turned off under Settings → Editor → Smart mode). The hover popup can be made larger or smaller by dragging its edge or corner (double-click the corner = default size); Esc closes it.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.smart_symbols",
        since: "3.5.2",
        spot: Some(Spot::EditorText),
        title: tx("Smart-Modus: Symbole suchen, Auswahl erweitern", "Smart mode: find symbols, grow selection"),
        body: tx(
            "{key:ed_symbol_search} sucht ein Symbol im ganzen Projekt: Beim Tippen fragt Paneldeck die Sprachserver, die Liste zeigt Art, Name und Datei; Eingabe oder Klick springt hin ({key:ed_back} kommt zurück). {key:ed_extend_selection} erweitert die Auswahl Schritt für Schritt vom Wort nach außen (Ausdruck, Anweisung, Block, Funktion …), {key:ed_shrink_selection} geht zurück bis zur ursprünglichen Auswahl.",
            "{key:ed_symbol_search} finds a symbol in the whole project: while you type, Paneldeck asks the language servers, and the list shows kind, name and file; Enter or a click jumps there ({key:ed_back} comes back). {key:ed_extend_selection} grows the selection step by step from the word outwards (expression, statement, block, function …), {key:ed_shrink_selection} goes back down to the original selection.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.smart_live",
        since: "3.5.2",
        spot: Some(Spot::EditorText),
        title: tx("Smart-Modus: Vorkommen, Tags, Farben", "Smart mode: occurrences, tags, colours"),
        body: tx(
            "Steht der Cursor auf einem Symbol, markiert der Sprachserver alle Vorkommen in der Datei (Lesen, Schreiben, sonstige in verschiedenen Farben, auch in Minimap und Bildlaufleiste). In HTML und JSX benennt das Ändern eines Tag-Namens Start- und End-Tag zugleich um. In CSS und ähnlichen Sprachen zeigt ein Farbkästchen vor Werten wie #ff8800 die Farbe; ein Klick öffnet einen Farbwähler. Alle drei sind einzeln abschaltbar unter Einstellungen → Editor → Smart-Modus.",
            "With the cursor on a symbol, the language server marks all its occurrences in the file (reads, writes, others in different colours, also in the minimap and scrollbar). In HTML and JSX, changing a tag name renames the start and end tag together. In CSS and similar languages a colour swatch before values like #ff8800 shows the colour; a click opens a colour picker. All three can be turned off individually under Settings → Editor → Smart mode.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.outline",
        since: "3.5.0",
        spot: Some(Spot::EditorOutline),
        title: tx("Smart-Modus: Gliederung", "Smart mode: outline"),
        body: tx(
            "Links schaltet der Umschalter zwischen „Dateien“ und „Gliederung“. Die Gliederung zeigt die Symbole der Datei vom Sprachserver (Klassen, Funktionen …), folgt dem Cursor, lässt sich über das Filterfeld eingrenzen, und ein Klick springt hin ({key:ed_back} kommt zurück). {key:ed_outline} öffnet dieselbe Liste als Sprungliste mit Suche: tippen, mit den Pfeilen wählen, Enter springt, Esc schließt. Ohne Smart-Modus steht dort, warum es keine Gliederung gibt.",
            "On the left, the switch toggles between “Files” and “Outline”. The outline shows the symbols of the file from the language server (classes, functions …), follows the cursor, can be narrowed with the filter field, and a click jumps there ({key:ed_back} comes back). {key:ed_outline} opens the same list as a jump list with search: type, choose with the arrows, Enter jumps, Esc closes. Without smart mode it says why there is no outline.",
        ),
        prep: &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::EditorSearch(false), Prep::Editor, Prep::EditorFile, Prep::EditorFind(false), Prep::EditorOutline],
        done: None,
        need: None,
    },
    Step {
        id: "editor.folding",
        since: "3.13.0",
        spot: Some(Spot::EditorText),
        title: tx("Code einklappen", "Fold code"),
        body: tx(
            "Blöcke, Kommentare und Importe lassen sich einklappen: Der Pfeil am linken Rand erscheint, wenn die Maus darüber steht; {key:ed_fold} klappt am Cursor ein, {key:ed_unfold} auf, {key:ed_fold_all} klappt alles ein und {key:ed_unfold_all} alles auf. Die Kopfzeile endet dann mit einem Kästchen „⋯ 12 Zeilen“; ein Klick darauf klappt auf. Eingeklappter Text wird nie aus Versehen geändert: Tippen, Suchtreffer und „Gehe zu“ klappen vorher auf. Ohne Smart-Modus entstehen die Bereiche aus Einrückung und Klammern. Abschaltbar unter Einstellungen → Editor → Allgemein → Faltung.",
            "Blocks, comments and imports can be folded: the arrow at the left edge appears when the mouse is over it; {key:ed_fold} folds at the cursor, {key:ed_unfold} unfolds, {key:ed_fold_all} folds everything and {key:ed_unfold_all} unfolds everything. The header line then ends in a small box “⋯ 12 lines”; a click on it unfolds. Folded text is never changed by accident: typing, search hits and “Go to” unfold first. Without smart mode the ranges come from indentation and brackets. Turn it off in Settings → Editor → General → Folding.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.breadcrumbs",
        since: "3.13.0",
        spot: Some(Spot::EditorBreadcrumbs),
        title: tx("Brotkrümel und haftende Zeilen", "Breadcrumbs and sticky lines"),
        body: tx(
            "Über dem Text steht, wo du bist: Ordner › Datei › Symbole am Cursor (Symbole nur im Smart-Modus). Ein Klick auf einen Ordner zeigt eine Liste seiner Dateien, ein Klick auf ein Symbol seine Geschwister. „Haftende Zeilen“ sind standardmäßig aus: Damit bleiben die Kopfzeilen der umgebenden Blöcke beim Rollen oben stehen. Beides schaltest du unter Einstellungen → Editor → Allgemein.",
            "Above the text you see where you are: folder › file › symbols at the cursor (symbols only in smart mode). A click on a folder lists its files, a click on a symbol its siblings. “Sticky lines” are off by default: with them the header lines of the enclosing blocks stay at the top while scrolling. Both are switched in Settings → Editor → General.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.hierarchy",
        since: "3.13.0",
        spot: Some(Spot::EditorHierarchy),
        title: tx("Smart-Modus: Hierarchie", "Smart mode: hierarchy"),
        body: tx(
            "Der Reiter „Hierarchie“ neben „Gliederung“ zeigt, wer eine Funktion aufruft und was sie selbst aufruft: Cursor auf den Namen, dann {key:ed_call_hierarchy}. Die Typhierarchie (Ober- und Untertypen) steht im Kontextmenü des Textes und in der Befehlspalette. Tiefere Ebenen laden beim Aufklappen, ein Klick springt zur Stelle ({key:ed_back} kommt zurück). Kann der Sprachserver das nicht, ist der Befehl ausgegraut und nennt den Grund.",
            "The “Hierarchy” tab next to “Outline” shows who calls a function and what it calls itself: put the cursor on the name, then press {key:ed_call_hierarchy}. The type hierarchy (supertypes and subtypes) is in the context menu of the text and in the command palette. Deeper levels load when expanded, a click jumps to the place ({key:ed_back} comes back). If the language server cannot do it, the command is greyed out and says why.",
        ),
        prep: &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::EditorSearch(false), Prep::Editor, Prep::EditorFile, Prep::EditorFind(false), Prep::EditorHierarchy],
        done: None,
        need: None,
    },
    Step {
        id: "editor.code_lens",
        since: "3.13.0",
        spot: Some(Spot::EditorCodeLens),
        title: tx("Smart-Modus: Code-Lens", "Smart mode: code lens"),
        body: tx(
            "Standardmäßig aus: Mit diesem Schalter steht über Funktionen und Typen eine kleine graue Zeile mit der Zahl der Verweise und Implementierungen. Ein Klick zeigt sie in Paneldecks eigener Liste. Befehle des Sprachservers (Starten, Debuggen …) werden dabei nie ausgeführt.",
            "Off by default: with this switch a small grey line above functions and types shows the number of references and implementations. A click shows them in Paneldeck’s own list. Commands of the language server (run, debug …) are never executed.",
        ),
        prep: &[Prep::Editor, Prep::Settings(Page::EditorSmart)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.inlay_hints",
        since: "3.13.0",
        spot: Some(Spot::EditorInlayHints),
        title: tx("Smart-Modus: Inlay-Hinweise", "Smart mode: inlay hints"),
        body: tx(
            "Standardmäßig aus: Der Sprachserver schreibt Typen und Parameternamen grau zwischen den Text – beide einzeln schaltbar. Die Hinweise gehören nie zur Datei: Markieren, Kopieren, Suchen und Speichern lassen sie weg. Strg+Klick auf einen Hinweis springt zum Typ, wenn der Server ein Ziel nennt.",
            "Off by default: the language server writes types and parameter names in grey between the text – each can be switched on its own. The hints are never part of the file: selecting, copying, searching and saving leave them out. Ctrl+click on a hint jumps to the type if the server names a target.",
        ),
        prep: &[Prep::Editor, Prep::Settings(Page::EditorSmart)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.semantic_colors",
        since: "3.13.0",
        spot: Some(Spot::EditorSemanticColors),
        title: tx("Smart-Modus: Farben des Sprachservers", "Smart mode: language server colours"),
        body: tx(
            "Im Smart-Modus färbt der Sprachserver genauer als die Syntaxfarben: Parameter, Felder, Makros, veränderliche und statische Variablen bekommen eigene Farben, Veraltetes ist durchgestrichen. Hier schaltest du das ab – ganz oder nur für einzelne Sprachen (z. B. rust, go). Die Farben gehören zum Theme.",
            "In smart mode the language server colours more precisely than the syntax colours: parameters, fields, macros, mutable and static variables get their own colours, deprecated items are struck through. Here you turn that off – completely or only for some languages (e.g. rust, go). The colours belong to the theme.",
        ),
        prep: &[Prep::Editor, Prep::Settings(Page::EditorSmart)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.smart_project",
        since: "3.5.0",
        spot: Some(Spot::EditorProjectServers),
        title: tx("Smart-Modus: Server des Projekts", "Smart mode: project servers"),
        body: tx(
            "Bringt ein vertrauenswürdiger Ordner eigene Sprachserver mit (node_modules/.bin, .venv, vendor/bin), fragt eine Leiste über dem Text einmal je Ordner „Projektversion verwenden?“ – mit Pfad und Version. Vorher wird nichts aus dem Projekt gestartet; bis dahin läuft der Server aus Sprachpaket bzw. PATH. Hier stehen die Antworten neben den vertrauenswürdigen Ordnern; „Entziehen“ beendet die Server des Projekts sofort.",
            "When a trusted folder brings its own language servers (node_modules/.bin, .venv, vendor/bin), a bar above the text asks once per folder “Use the project version?” – with path and version. Nothing from the project is started before that; until then the server from the language pack or PATH runs. Here the answers are listed next to the trusted folders; “Revoke” stops the project servers at once.",
        ),
        prep: &[Prep::Editor, Prep::Settings(Page::EditorSmart)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.emmet",
        since: "3.5.2",
        spot: Some(Spot::EditorEmmet),
        title: tx("Emmet mit Tab", "Emmet with Tab"),
        body: tx(
            "Standardmäßig aus: Mit diesem Schalter expandiert Tab eine Abkürzung vor dem Cursor (z. B. ul>li.item*3 oder in CSS m10) in HTML, XML, PHP, CSS, SCSS und Less. Steht dort keine Abkürzung, bleibt Tab ein normaler Tab. Es braucht den Smart-Modus und das Sprachpaket.",
            "Off by default: with this switch Tab expands an abbreviation before the cursor (e.g. ul>li.item*3 or, in CSS, m10) in HTML, XML, PHP, CSS, SCSS and Less. Without an abbreviation there, Tab stays a normal tab. It needs smart mode and the language pack.",
        ),
        prep: &[Prep::Editor, Prep::Settings(Page::EditorSmart)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.pdf",
        since: "3.11.0",
        spot: Some(Spot::EditorPdf),
        title: tx("PDFs ansehen und bearbeiten", "View and edit PDFs"),
        body: tx(
            "PDF-Dateien öffnen im Editor in einem eigenen Reiter: Seiten, Miniaturen, Inhaltsverzeichnis, Suche (Strg+F). Formulare ausfüllen und Felder anlegen, Anmerkungen setzen, Seiten drehen, verschieben, löschen und einfügen, eine Unterschrift zeichnen, tippen oder als Bild laden. Strg+S schreibt immer die ganze Datei neu; signierte PDFs werden nur als neue Datei gespeichert. Hier steht der Name, der in neuen Anmerkungen steht (Standard leer).",
            "PDF files open in the editor in their own tab: pages, thumbnails, outline, search (Ctrl+F). Fill in forms and create fields, add annotations, rotate, move, delete and insert pages, draw, type or load a signature as an image. Ctrl+S always rewrites the whole file; signed PDFs are saved only as a new file. Here you set the name written into new annotations (empty by default).",
        ),
        prep: &[Prep::Editor, Prep::Settings(Page::EditorGeneral)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.ai",
        since: "3.5.0",
        spot: Some(Spot::EditorStatus),
        title: tx("KI-Vervollständigung", "AI completion"),
        body: tx(
            "Standardmäßig aus: Einstellungen → Editor → KI-Vervollständigung wählt einen deiner LLM-Server und ein Modell (FIM-fähige sind markiert, „Testen“ prüft es). Dann schlägt der Editor nach einer kurzen Tipp-Pause grauen Text hinter dem Cursor vor – in jedem Modus. Tab übernimmt alles, Strg+→ Wort für Wort, Esc verwirft; von Hand fragt das Kürzel „Editor: KI-Vorschlag anfragen“ (jetzt: {key:ed_ai_complete}). Gesendet wird nur ein Ausschnitt der aktuellen Datei an diesen Server; .env, Schlüssel und von .gitignore Ausgeschlossenes nie. Der Chip „KI“ in der Statusleiste zeigt Modell, Antwortzeit und Anfragen heute.",
            "Off by default: Settings → Editor → AI completion picks one of your LLM servers and a model (FIM-capable ones are marked, “Test” checks it). The editor then suggests grey text after the cursor after a short typing pause – in every mode. Tab accepts everything, Ctrl+→ word by word, Esc discards; the shortcut “Editor: request AI suggestion” (now: {key:ed_ai_complete}) asks manually. Only an excerpt of the current file is sent to that server; never .env, keys or what .gitignore excludes. The “AI” chip in the status bar shows the model, response time and requests today.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.selection_menu",
        since: "3.3.0",
        spot: Some(Spot::EditorMenuBar),
        title: tx("Menü Auswahl, Kommentar umschalten", "Selection menu, toggle comment"),
        body: tx(
            "Das Menü Auswahl sammelt die Befehle der mehreren Cursor wie in Sublime Text: nächstes Vorkommen dazu, alle Vorkommen markieren, Cursor/Auswahl zurücknehmen ({key:ed_soft_undo}, der Text bleibt), nur ein Cursor. Die mittlere Maustaste zieht eine Spalte (mit Strg dazu), Alt+Klick auf einen Cursor nimmt ihn weg. {key:ed_toggle_comment} schaltet in Bearbeiten den Kommentar der Zeilen jedes Cursors um, mit dem Zeilenkommentar der Sprache. Die Menüleiste ist standardmäßig aus; einschalten unter Einstellungen → Editor → Allgemein → Menüleiste.",
            "The Selection menu gathers the multi-cursor commands like Sublime Text: add next occurrence, select all occurrences, undo cursor/selection change ({key:ed_soft_undo}, the text stays), single cursor. The middle mouse button drags a column (with Ctrl added), Alt+click on a cursor removes it. {key:ed_toggle_comment} in Edit toggles the comment of the lines of every cursor, with the language's line comment. The menu bar is off by default; turn it on in Settings → Editor → General → Menu bar.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.status",
        since: "3.0.0",
        spot: Some(Spot::EditorStatus),
        title: tx("Statusleiste, Gehe zu Zeile", "Status bar, go to line"),
        body: tx(
            "Die Statusleiste zeigt Zeile und Spalte, Einrückung, Kodierung und Zeilenende – beide werden beim Öffnen erkannt und lassen sich per Klick umstellen (UTF-8, UTF-16, Windows-1252; LF oder CRLF). Strg+G springt zu einer Zeile.",
            "The status bar shows line and column, indentation, encoding and line endings – both are detected on opening and can be switched with a click (UTF-8, UTF-16, Windows-1252; LF or CRLF). Ctrl+G jumps to a line.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.format",
        since: "3.2.0",
        spot: Some(Spot::EditorMenuBar),
        title: tx("Menüleiste und Formatieren", "Menu bar and formatting"),
        body: tx(
            "Jede Teilung hat oben eine Menüleiste: Datei, Bearbeiten, Ansicht und Format – mit allen Befehlen und ihren Kürzeln; was gerade nicht passt, ist ausgegraut. Format formatiert JSON und XML ({key:ed_format}), minifiziert ({key:ed_minify}), prüft ({key:ed_validate}) und sortiert JSON-Schlüssel – lokal, als ein Rückgängig-Schritt, mit Auswahl nur die Auswahl. Ein Fehler zeigt Zeile und Spalte mit „Gehe zu“. Formatiert wird nie von allein: nur auf Knopfdruck oder beim Speichern über eine Regel mit der Aktion „Formatieren“ (Format → Beim Speichern formatieren …). Aktionen beim Speichern sind standardmäßig aus: der Hauptschalter steht unter Einstellungen → Editor → Aktionen beim Speichern. Die Menüleiste ist standardmäßig aus; einschalten unter Einstellungen → Editor → Allgemein → Menüleiste.",
            "Every split has a menu bar at the top: File, Edit, View and Format – with all commands and their shortcuts; what does not apply right now is greyed out. Format pretty-prints JSON and XML ({key:ed_format}), minifies ({key:ed_minify}), validates ({key:ed_validate}) and sorts JSON keys – locally, as one undo step, with a selection only the selection. An error shows line and column with “Go to”. Nothing is formatted automatically: only on demand, or on save through a rule with the “Format” action (Format → Format on save …). Actions on save are off by default: the main switch is in Settings → Editor → Actions on save. The menu bar is off by default; turn it on in Settings → Editor → General → Menu bar.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.hscroll",
        since: "3.2.0",
        spot: Some(Spot::EditorText),
        title: tx("Waagerechte Bildlaufleiste", "Horizontal scrollbar"),
        body: tx(
            "Ohne Zeilenumbruch erscheint unten im Text eine Bildlaufleiste, sobald Zeilen breiter sind als die Ansicht: Griff ziehen, ein Klick daneben blättert eine Seite nach links oder rechts; Umschalt+Mausrad und das Touchpad rollen ebenfalls seitwärts. Gerollt wird bis zum Ende der längsten Zeile.",
            "Without word wrap a scrollbar appears at the bottom of the text as soon as lines are wider than the view: drag the thumb, a click beside it moves one page left or right; Shift+wheel and the touchpad scroll sideways too. Scrolling stops at the end of the longest line.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.minimap",
        since: "3.0.0",
        spot: Some(Spot::EditorMinimap),
        title: tx("Minimap", "Minimap"),
        body: tx(
            "Die Minimap zeigt die ganze Datei im Kleinen; Klicken oder Ziehen rollt dorthin. Große Dateien (ab 20 MB) öffnen ohne Minimap und Umbruch und bleiben auch mit mehreren hundert MB flüssig.",
            "The minimap shows the whole file in small; click or drag it to scroll there. Large files (from 20 MB) open without minimap and wrapping and stay smooth even with several hundred MB.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.disk",
        since: "3.0.0",
        spot: None,
        title: tx("Auf der Platte geändert", "Changed on disk"),
        body: tx(
            "Ändert ein anderes Programm (z. B. Claude Code) eine offene Datei, lädt der Editor sie still neu. Hast du dort ungespeicherte Änderungen, fragt eine Leiste: „Meine behalten“, „Von der Platte laden“ oder „Unterschied anzeigen“. Gespeichert wird immer über eine temporäre Datei, damit nichts halb geschrieben zurückbleibt.",
            "When another program (e.g. Claude Code) changes an open file, the editor reloads it quietly. If you have unsaved changes there, a bar asks: “Keep mine”, “Load from disk” or “Show difference”. Saving always goes through a temporary file, so nothing is left half written.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.diff",
        since: "3.2.0",
        spot: Some(Spot::EditorTabBar),
        title: tx("Vergleichen", "Compare"),
        body: tx(
            "Rechtsklick auf einen Reiter → „Vergleichen mit …“ vergleicht die Datei mit der gespeicherten Fassung, mit git (HEAD, Index, einer Revision), der Zwischenablage oder einer anderen Datei – in einem eigenen Reiter, nebeneinander mit Füllzeilen und Änderungen innerhalb der Zeilen. Die Pfeile zwischen den Seiten übernehmen einen Block (ein Schritt zum Rückgängigmachen), {key:ed_next_change} springt zur nächsten Änderung.",
            "Right-click a tab → “Compare with …” compares the file with its saved version, with git (HEAD, index, a revision), the clipboard or another file – in a tab of its own, side by side with filler lines and changes within the lines. The arrows between the sides copy a block (one undo step), {key:ed_next_change} jumps to the next change.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.diff_type",
        since: "3.3.0",
        spot: Some(Spot::EditorTabBar),
        title: tx("Im Vergleich tippen", "Typing in the comparison"),
        body: tx(
            "Im Vergleichs-Reiter lässt sich eine bearbeitbare Seite direkt ändern: hineinklicken und tippen. Füllzeilen überspringt der Cursor, Tippen in einem eingeklappten Bereich klappt ihn auf. Der Text erscheint sofort, die Unterschiede werden nach einer kurzen Tipp-Pause neu berechnet. Tippen und Blockpfeile teilen sich das Rückgängig mit dem normalen Reiter; ein Doppelklick öffnet die Zeile dort.",
            "In a comparison tab an editable side can be changed directly: click into it and type. The cursor skips filler lines, and typing in a collapsed region expands it. The text appears at once; the differences are recomputed after a short pause in typing. Typing and block arrows share the undo history of the normal tab; a double-click opens the line there.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.markers",
        since: "3.2.0",
        spot: Some(Spot::EditorText),
        title: tx("Änderungsmarken", "Change markers"),
        body: tx(
            "Änderungsmarken (Einstellungen → Editor → Vergleich, standardmäßig aus) zeigen am linken Rand, welche Zeilen hinzugekommen, geändert oder entfernt sind – gegen git (nicht gestagt und gestagt in eigenen Farben) oder gegen die gespeicherte Datei. Ein Klick auf eine Marke zeigt die alten Zeilen und setzt sie auf Wunsch zurück.",
            "Change markers (Settings → Editor → Comparison, off by default) show in the gutter which lines were added, modified or removed – against git (unstaged and staged in their own colours) or against the saved file. A click on a marker shows the old lines and reverts them if you like.",
        ),
        prep: EDITOR_FILE,
        done: None,
        need: None,
    },
    Step {
        id: "editor.search",
        since: "3.0.0",
        spot: Some(Spot::EditorSearchFiles),
        title: tx("In Dateien suchen", "Search in files"),
        body: tx(
            "Strg+Umschalt+F durchsucht den geöffneten Ordner – auch mit regulären Ausdrücken; .gitignore wird beachtet, Binärdateien und große Dateien werden übersprungen. Ein Klick auf einen Treffer öffnet die Datei an der Stelle, F4 und Umschalt+F4 springen zum nächsten und vorigen.",
            "Ctrl+Shift+F searches the opened folder – also with regular expressions; .gitignore is respected, binary and large files are skipped. A click on a result opens the file at that spot, F4 and Shift+F4 jump to the next and previous one.",
        ),
        prep: &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::Editor, Prep::EditorFile, Prep::EditorFind(false), Prep::EditorSearch(true)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.settings",
        since: "3.0.0",
        spot: Some(Spot::TabEditor),
        title: tx("Einstellungen → Editor → Allgemein", "Settings → Editor → General"),
        body: tx(
            "Hier stellst du die Schrift des Editors ein (Standard: die Terminalschrift), ab welcher Größe eine Datei als groß gilt und ob automatisch gespeichert wird – nur Dateien, die es schon gibt.",
            "Here you choose the editor font (default: the terminal font), from which size a file counts as large and whether files are saved automatically – only files that already exist.",
        ),
        prep: &[Prep::Palette(false), Prep::NoTools, Prep::EditorSearch(false), Prep::Editor, Prep::Settings(Page::EditorGeneral)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.search_settings",
        since: "3.0.0",
        spot: Some(Spot::EditorSearchSettings),
        title: tx("Suche in Dateien einstellen", "Search in files settings"),
        body: tx(
            "„Ignorierte einbeziehen“ ist die Vorgabe für den Schalter im Suchfenster; Ausschlussmuster (wie in .gitignore, z. B. node_modules oder *.min.js) gelten immer.",
            "“Include ignored” is the default of the switch in the search window; exclude patterns (as in .gitignore, e.g. node_modules or *.min.js) always apply.",
        ),
        prep: &[Prep::Editor, Prep::Settings(Page::EditorSearchFormat)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.save_actions",
        since: "3.2.0",
        spot: Some(Spot::EditorSaveActions),
        title: tx("Aktionen beim Speichern", "Actions on save"),
        body: tx(
            "Regeln je Datei, Ordner oder Muster (wie .gitignore, z. B. src/**/*.ts): vor dem Schreiben Leerraum entfernen, Zeilenenden setzen oder formatieren, danach eigene Befehle (Lint, Upload mit scp/rsync), Kopieren an einen anderen lokalen Ort oder Paneldeck-Aktionen. Die Datei wird immer gespeichert; Fehler zeigen ein roter Punkt im Reiter und ein Hinweis mit der Ausgabe. Rechtsklick im Ordnerbaum legt eine Regel für Datei oder Ordner an. Alle Regeln laufen erst, wenn oben „Aktionen beim Speichern ausführen“ an ist (Standard aus).",
            "Rules per file, folder or pattern (like .gitignore, e.g. src/**/*.ts): before writing trim whitespace, set line endings or format, afterwards your own commands (lint, upload with scp/rsync), copying to another local place or Paneldeck actions. The file is always saved; errors show a red dot on the tab and a notice with the output. Right-click in the folder tree to create a rule for a file or folder. Rules only run once “Run actions on save” at the top is on (off by default).",
        ),
        prep: &[Prep::Editor, Prep::Settings(Page::EditorOnSave)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.langpack",
        since: "3.5.0",
        spot: Some(Spot::EditorLangpack),
        title: tx("Sprachpaket und Werkzeuge", "Language pack and tools"),
        body: tx(
            "Das Sprachpaket (Voll-Installer oder ZIP mit Sprachpaket) bringt Sprachserver, Formatierer und Linter mit – auch Paneldecks eigenen Server für Batch, INI, Makefile, Inno Setup, VB, AutoIt und Pascal. Hier stehen Version und Herkunft jedes Werkzeugs, ein eigener Pfad je Werkzeug, eigene Werkzeuge und der Regel-Browser je Projekt. Formatierer und Linter sind standardmäßig aus.",
            "The language pack (full installer or ZIP with the language pack) brings language servers, formatters and linters – including Paneldeck's own server for Batch, INI, Makefile, Inno Setup, VB, AutoIt and Pascal. Here you see the version and origin of every tool, an own path per tool, own tools and the rule browser per project. Formatters and linters are off by default.",
        ),
        prep: &[Prep::Editor, Prep::Settings(Page::EditorPack)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.agents",
        since: "3.0.0",
        spot: Some(Spot::EditorAgentSwitches),
        title: tx("Agenten und der Editor", "Agents and the editor"),
        body: tx(
            "Agenten dürfen offene Dateien ab der Stufe „Nur lesen“ lesen. Öffnen, Bearbeiten und Speichern brauchen die Stufe „Steuern“ und je einen eigenen Schalter hier – alle standardmäßig aus. Änderungen eines Agenten bleiben ungespeichert und lassen sich rückgängig machen; die Tastatur nimmt ein Agent dir nie.",
            "Agents may read open files from level “Read only”. Opening, editing and saving need level “Control” plus their own switch here – all off by default. Changes by an agent stay unsaved and can be undone; an agent never takes your keyboard focus.",
        ),
        prep: &[Prep::Editor, Prep::Settings(Page::AgentsEditor)],
        done: None,
        need: None,
    },
    Step {
        id: "editor.agents_smart",
        since: "3.5.0",
        spot: Some(Spot::EditorAgentSwitches),
        title: tx("Agenten und der Smart-Modus", "Agents and smart mode"),
        body: tx(
            "Im Smart-Modus lesen Agenten ab der Stufe „Nur lesen“ die Diagnosen des Sprachservers. Mit „Agenten dürfen formatieren“ formatieren sie auch über den Server und wenden seine Korrekturen an – nur im offenen Dokument, nie mit Befehlen des Servers, ungespeichert und als ein Rückgängig-Schritt.",
            "In smart mode agents read the language server's diagnostics from level “Read only”. With “Agents may format” they also format through the server and apply its fixes – only in the open document, never with server commands, unsaved and as one undo step.",
        ),
        prep: &[Prep::Editor, Prep::Settings(Page::AgentsEditor)],
        done: None,
        need: None,
    },
];

/// Kapitel „Todo-Liste & Expertenmodus“.
const TODO: &[Step] = &[
    Step {
        id: "todo.list",
        since: "2.0.0",
        spot: Some(Spot::TodoInput),
        title: tx("Die einfache Liste", "The simple list"),
        body: tx(
            "Ohne Expertenmodus ist die Todo-Liste eine einfache Liste: schreiben, Enter, abhaken. Tags (#tag) und Fälligkeit gibt es über „Mehr …“. Leg ein To-do an, um weiterzumachen.",
            "Without expert mode the to-do list is a simple list: type, press Enter, tick off. Tags (#tag) and due dates come with “More …”. Add a to-do to continue.",
        ),
        prep: TODO_SIMPLE,
        done: Some(todos_grew),
        need: None,
    },
    Step {
        id: "todo.expert",
        since: "2.0.0",
        spot: Some(Spot::ExpertToggle),
        title: tx("Expertenmodus einschalten", "Switch expert mode on"),
        body: tx(
            "Schalte den Expertenmodus ein. Deine einfache Liste bleibt, wie sie ist, und ist wieder da, sobald du ihn ausschaltest.",
            "Switch expert mode on. Your simple list stays as it is and is back as soon as you switch it off.",
        ),
        prep: TODO_SIMPLE,
        done: Some(expert_on),
        need: None,
    },
    Step {
        id: "todo.project",
        since: "2.0.0",
        spot: Some(Spot::PlanProjects),
        title: tx("Projekte mit Schlüssel", "Projects with a key"),
        body: tx(
            "Im Expertenmodus hat jedes Projekt einen Schlüssel und eigene Typen, Felder, Status und Workflows. Die Tour hat dafür das Projekt „Tutorial“ angelegt; „+ Neues Projekt“ startet den Assistenten.",
            "In expert mode every project has a key and its own types, fields, statuses and workflows. The tour created the project “Tutorial” for this; “+ New project” starts the wizard.",
        ),
        prep: PLAN,
        done: None,
        need: None,
    },
    Step {
        id: "todo.ticket",
        since: "2.0.0",
        spot: Some(Spot::PlanNewTicket),
        title: tx("Ein Ticket anlegen", "Create a ticket"),
        body: tx(
            "Leg mit „Neues Ticket“ (Strg+N) ein Beispiel-Ticket an: Typ wählen, Titel eingeben, speichern. Es verschwindet mit dem Tutorial-Projekt.",
            "Create an example ticket with “New ticket” (Ctrl+N): choose a type, enter a title, save. It disappears together with the tutorial project.",
        ),
        prep: &[Prep::NoSettings, Prep::Tasks, Prep::Expert(true), Prep::PlanProject, Prep::PlanTab("tickets")],
        done: Some(tickets_grew),
        need: None,
    },
    Step {
        id: "todo.boards",
        since: "2.0.0",
        spot: Some(Spot::PlanTabBoards),
        title: tx("Boards", "Boards"),
        body: tx(
            "Boards zeigen Tickets in Spalten nach Status; eine Karte in eine andere Spalte ziehen ändert ihren Status. Öffne den Reiter „Boards“, um weiterzumachen.",
            "Boards show tickets in columns by status; dragging a card into another column changes its status. Open the “Boards” tab to continue.",
        ),
        prep: &[Prep::NoSettings, Prep::Tasks, Prep::Expert(true), Prep::PlanProject, Prep::PlanTab("tickets")],
        done: Some(boards_shown),
        need: None,
    },
    Step {
        id: "todo.sprints",
        since: "2.0.0",
        spot: Some(Spot::PlanTabBacklog),
        title: tx("Backlog und Sprints", "Backlog and sprints"),
        body: tx(
            "Mit Sprints (in den Projekteinstellungen an) plant der Backlog die Sprints: Tickets in einen Sprint ziehen, ihn starten und abschließen. Öffne den Backlog, um weiterzumachen.",
            "With sprints (switched on in the project settings) the backlog plans the sprints: drag tickets into a sprint, start it and complete it. Open the backlog to continue.",
        ),
        prep: PLAN,
        done: Some(backlog_shown),
        need: None,
    },
    Step {
        id: "todo.search",
        since: "2.0.0",
        spot: Some(Spot::PlanTabSearch),
        title: tx("Suchen mit Abfragen", "Search with queries"),
        body: tx(
            "Der Reiter „Suche“ findet Tickets mit einer Abfragesprache, z. B. type = Task AND status != Done. Öffne ihn, um weiterzumachen.",
            "The “Search” tab finds tickets with a query language, e.g. type = Task AND status != Done. Open it to continue.",
        ),
        prep: PLAN,
        done: Some(search_shown),
        need: None,
    },
    Step {
        id: "todo.query",
        since: "2.0.0",
        spot: Some(Spot::QueryBar),
        title: tx("Die Abfrage-Leiste", "The query bar"),
        body: tx(
            "Abfrage eintippen und Enter drücken; Vorschläge ergänzen Felder und Werte. Die Hilfe an der Leiste erklärt jedes Schlüsselwort mit Beispielen, gespeicherte Filter merken sich Abfragen.",
            "Type a query and press Enter; suggestions complete fields and values. The help at the bar explains every keyword with examples, saved filters remember queries.",
        ),
        prep: &[Prep::NoSettings, Prep::Tasks, Prep::Expert(true), Prep::PlanProject, Prep::PlanTab("search")],
        done: None,
        need: None,
    },
    Step {
        id: "todo.end",
        since: "2.0.0",
        spot: Some(Spot::ExpertToggle),
        title: tx("Zum Schluss", "Wrapping up"),
        body: tx(
            "Hier schaltest du jederzeit zwischen einfacher Liste und Expertenmodus um. Am Ende des Kapitels stellt die Tour den Expertenmodus wie vorher ein und entfernt das Tutorial-Projekt mit seinen Tickets – es sei denn, du behältst es.",
            "This switches between the simple list and expert mode at any time. At the end of the chapter the tour sets expert mode back to how it was and removes the tutorial project with its tickets – unless you keep them.",
        ),
        prep: &[Prep::NoSettings, Prep::Tasks],
        done: None,
        need: None,
    },
];

/// Kapitel „Claude Code im Detail“.
const CLAUDE: &[Step] = &[
    Step {
        id: "claude.mode",
        since: "1.0.0",
        spot: Some(Spot::ClaudeMode),
        title: tx("Claude-Modus", "Claude mode"),
        body: tx(
            "Der Claude-Modus zeigt alles rund um Claude Code: den Funken-Knopf, Status, Kosten und Verlauf. Ohne Claude Code kannst du ihn hier abschalten.",
            "Claude mode shows everything around Claude Code: the spark button, status, costs and history. Without Claude Code you can switch it off here.",
        ),
        prep: &[Prep::Terminals, Prep::Palette(false), Prep::NoTools, Prep::Settings(Page::ClaudeGeneral)],
        done: None,
        need: Some(Need::Claude),
    },
    Step {
        id: "claude.defaults",
        since: "2.3.0",
        spot: Some(Spot::ClaudeDefaults),
        title: tx("Standards für neue Sitzungen", "Defaults for new sessions"),
        body: tx(
            "Modell, Aufwand, Berechtigungsmodus und mehr für neue Claude-Sitzungen werden hier vorgewählt – der Dialog „Neue Sitzung“ ändert sie je Sitzung.",
            "Model, effort, permission mode and more for new Claude sessions are preselected here – the “New session” dialog changes them per session.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ClaudeSession)],
        done: None,
        need: None,
    },
    Step {
        id: "claude.budget",
        since: "1.0.0",
        spot: Some(Spot::ClaudeBudget),
        title: tx("Budget", "Budget"),
        body: tx(
            "Ein Tages- und ein Sitzungsbudget melden sich, sobald die geschätzten Kosten den Betrag überschreiten. Die Preise für die Schätzung lassen sich darunter anpassen.",
            "A daily and a per-session budget notify you once the estimated costs exceed the amount. The prices for the estimate can be adjusted below.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ClaudeCosts)],
        done: None,
        need: None,
    },
    Step {
        id: "claude.start",
        since: "1.0.0",
        spot: Some(Spot::SidebarClaude),
        title: tx("Eine Claude-Sitzung starten", "Start a Claude session"),
        body: tx(
            "Der Funken-Knopf öffnet „Neue Claude-Sitzung“: Ordner, Modell, Aufwand, Berechtigungsmodus und mehr. Die Tour startet Claude nicht für dich.",
            "The spark button opens “New Claude session”: folder, model, effort, permission mode and more. The tour does not start Claude for you.",
        ),
        prep: HUB,
        done: None,
        need: Some(Need::Claude),
    },
    Step {
        // Eigene Konversation fortsetzen (#535, 3.12.1).
        id: "claude.resume_own",
        since: "3.12.1",
        spot: Some(Spot::NewSessionResume),
        title: tx("Eigene Konversation fortsetzen", "Continue own conversation"),
        body: tx(
            "„Fortsetzen nach Neustart“ kennt jetzt auch „Eigene Konversation fortsetzen“: Nach Neu laden, Neustart und Programmstart setzt Claude genau die Konversation dieser Sitzung fort (claude --resume) statt der neuesten des Ordners. Das lohnt sich, wenn mehrere Sitzungen im selben Ordner arbeiten – stell es dann bei allen ein. Gibt es die Konversation nicht mehr oder läuft Claude mit ihr schon in einer anderen Sitzung, beginnt eine neue, und ein Hinweis nennt die Sitzung. „Fortsetzen“ bleibt der Standard; ändern lässt sich die Wahl auch in den Einstellungen der Sitzung und in Vorlagen.",
            "“Resume after restart” now also offers “Continue own conversation”: after reload, restart and program start Claude continues exactly this session's conversation (claude --resume) instead of the most recent one of the folder. That helps when several sessions work in the same folder – then set it in all of them. If the conversation no longer exists or Claude already runs with it in another session, a new one begins and a notice names the session. “Continue” stays the default; you can change the choice in the session settings and in templates too.",
        ),
        prep: &[Prep::Terminals, Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::TutProject, Prep::NewDialogClaude],
        done: None,
        need: Some(Need::Claude),
    },
    Step {
        id: "claude.status",
        since: "1.0.0",
        spot: Some(Spot::SessionRow),
        title: tx("Status auf einen Blick", "Status at a glance"),
        body: tx(
            "Jede Claude-Sitzung zeigt ihren Status: arbeitet, Freigabe?, bereit. Sitzungen, die dich brauchen, zählt der Fenstertitel; Benachrichtigungen stellst du unter Einstellungen → Allgemein → Benachrichtigungen ein.",
            "Each Claude session shows its status: working, approval?, ready. Sessions that need you are counted in the window title; notifications are set up under Settings → General → Notifications.",
        ),
        prep: HUB_SESSION,
        done: None,
        need: None,
    },
    Step {
        id: "claude.history",
        since: "1.0.0",
        spot: Some(Spot::SidebarHistory),
        title: tx("Verlauf", "History"),
        body: tx(
            "Die Uhr öffnet den Claude-Verlauf: frühere Konversationen finden und fortsetzen. Öffne ihn, um weiterzumachen.",
            "The clock opens the Claude history: find earlier conversations and resume them. Open it to continue.",
        ),
        prep: HUB,
        done: Some(history_opened),
        need: None,
    },
    Step {
        id: "claude.prompts",
        since: "1.0.0",
        spot: Some(Spot::SidebarPrompts),
        title: tx("Prompt-Bibliothek", "Prompt library"),
        body: tx(
            "Oft gebrauchte Prompts liegen in der Prompt-Bibliothek und gehen mit einem Klick an eine Sitzung. Öffne sie, um weiterzumachen.",
            "Keep prompts you use often in the prompt library and send them to a session with one click. Open it to continue.",
        ),
        prep: HUB,
        done: Some(prompts_opened),
        need: None,
    },
    Step {
        id: "claude.queue",
        since: "1.0.0",
        spot: Some(Spot::SidebarComposer),
        title: tx("Composer und Warteschlange", "Composer and queue"),
        body: tx(
            "Im Prompt-Composer ({key:composer}) schreibst du längere Prompts in Ruhe. Jede Claude-Sitzung hat außerdem eine Warteschlange (Rechtsklick → „Warteschlange …“), die Prompts nacheinander sendet, sobald Claude bereit ist. Öffne den Composer, um weiterzumachen.",
            "The prompt composer ({key:composer}) lets you write longer prompts in peace. Each Claude session also has a queue (right-click → “Queue …”) that sends prompts one after the other whenever Claude is ready. Open the composer to continue.",
        ),
        prep: HUB,
        done: Some(composer_opened),
        need: None,
    },
];

/// Kapitel „Chats mit lokalen Modellen“ (geht ohne echtes Modell: es werden nur die Stellen gezeigt).
const CHAT: &[Step] = &[
    Step {
        id: "chat.intro",
        since: "2.2.0",
        spot: Some(Spot::SidebarChat),
        title: tx("Lokale Modelle", "Local models"),
        body: tx(
            "Chats sprechen mit einem lokalen Modell – Ollama oder ein anderer OpenAI-kompatibler Server auf diesem Rechner oder im privaten Netz. Andere Adressen lässt Paneldeck nicht zu.",
            "Chats talk to a local model – Ollama or another OpenAI-compatible server on this computer or in your private network. Paneldeck does not allow other addresses.",
        ),
        prep: HUB,
        done: None,
        need: Some(Need::Ollama),
    },
    Step {
        id: "chat.models",
        since: "2.2.0",
        spot: Some(Spot::TabModels),
        title: tx("Einstellungen → Modelle → Server & Modelle", "Settings → Models → Servers & models"),
        body: tx(
            "Server und Modelle richtest du auf dieser Seite ein.",
            "Servers and models are set up on this page.",
        ),
        prep: &[Prep::Terminals, Prep::Palette(false), Prep::NoTools, Prep::Settings(Page::ModelsServers)],
        done: None,
        need: None,
    },
    Step {
        id: "chat.server",
        since: "2.2.0",
        spot: Some(Spot::ModelsServers),
        title: tx("Einen Server einrichten", "Set up a server"),
        body: tx(
            "Füge einen Server hinzu – für Ollama auf diesem Rechner reicht der Vorschlag http://localhost:11434 – und klicke auf „Verbinden“, um seine Modelle abzurufen. API-Schlüssel werden verschlüsselt gespeichert.",
            "Add a server – for Ollama on this computer the suggestion http://localhost:11434 is enough – and click “Connect” to fetch its models. API keys are stored encrypted.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ModelsServers)],
        done: None,
        need: None,
    },
    Step {
        id: "chat.llamacpp",
        since: "3.4.0",
        spot: Some(Spot::ModelsServers),
        title: tx("Lokale Modelle mit llama.cpp", "Local models with llama.cpp"),
        body: tx(
            "Neu: Paneldeck kann llama.cpp selbst starten. Lege einen Server vom Typ „llama.cpp“ an, wähle deine Modellordner und füge die gefundenen GGUF-Modelle hinzu – ein Modell lädt im Hintergrund, sobald ein Chat damit offen ist, und entlädt sich nach 10 Minuten ohne Anfrage. Jede Option von llama-server hat ein eigenes Feld mit „?“. Ollama funktioniert wie bisher.",
            "New: Paneldeck can start llama.cpp itself. Add a server of the type “llama.cpp”, choose your model folders and add the GGUF models found there – a model loads in the background as soon as a chat with it is open and unloads after 10 minutes without requests. Every option of llama-server has its own field with “?”. Ollama works as before.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ModelsServers)],
        done: None,
        need: None,
    },
    Step {
        // Genaue Speicher-Vorschau mit llama-fit-params (#409, 3.6.0).
        id: "chat.llamacpp_fit",
        since: "3.6.0",
        spot: Some(Spot::ModelsServers),
        title: tx("Passt das Modell in den Speicher?", "Does the model fit into memory?"),
        body: tx(
            "Neu: Klappe ein llama.cpp-Modell auf – bei „llama-server“ rechnet Paneldeck im Hintergrund mit llama-fit-params genau aus, wie viel Arbeits- und Grafikspeicher das Modell mit seinen Einstellungen braucht (passt, knapp oder passt nicht), ohne es zu laden. Eine Tabelle zeigt den Speicher je Gerät; „Empfehlung übernehmen“ setzt die Werte, die llama.cpp berechnet hat, und „Kontext auf 64K“ bzw. „N Plätze einrichten“ ändern nur Kontext und Plätze – sie gelten nach dem nächsten Neustart des Modells. Geht die genaue Rechnung nicht, steht die Schätzung (≈) mit dem Grund da. Nach einer Änderung bleiben die alten Werte stehen und sind als „veraltet“ markiert; „Neu berechnen“ rechnet mit den jetzigen Einstellungen – von selbst nur, wenn du beim Server „Automatisch neu berechnen“ einschaltest. Abschalten und den Sicherheitsabstand stellst du ebenfalls beim Server ein.",
            "New: open a llama.cpp model – under “llama-server” Paneldeck calculates in the background with llama-fit-params exactly how much RAM and graphics memory the model needs with its settings (fits, tight or does not fit), without loading it. A table shows the memory per device; “Apply recommendation” sets the values llama.cpp calculated, and “Set context to 64K” or “Set up N slots” change only the context and slots – they apply after the model is restarted. If the exact calculation is not possible, the estimate (≈) is shown with the reason. After a change the old values stay and are marked “outdated”; “Recalculate” calculates with the current settings – by itself only if you switch on “Recalculate automatically” at the server. You also switch it off and set the safety margin at the server.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ModelsServers)],
        done: None,
        need: None,
    },
    Step {
        id: "chat.llamacpp-build",
        since: "3.9.0",
        spot: Some(Spot::ModelsServers),
        title: tx("Build: CPU, Vulkan oder CUDA", "Build: CPU, Vulkan or CUDA"),
        body: tx(
            "Neu: Jeder llama.cpp-Server hat eine Wahl „Build“. CPU ist der Standard und läuft überall; Vulkan nutzt die Grafikkarte über den Grafiktreiber, CUDA (nur Windows) NVIDIA-Grafikkarten. Für CUDA lädt „CUDA-Paket installieren“ das CUDA-Paket dieser Version (etwa 750 MB), und Paneldeck prüft den NVIDIA-Treiber. Fehlt der gewählte Build, startet der CPU-Build mit Hinweis.",
            "New: Each llama.cpp server has a “Build” choice. CPU is the default and runs everywhere; Vulkan uses the graphics card through the graphics driver, CUDA (Windows only) NVIDIA graphics cards. For CUDA, “Install CUDA pack” downloads the CUDA pack of this version (about 750 MB), and Paneldeck checks the NVIDIA driver. If the chosen build is missing, the CPU build starts with a hint.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ModelsServers)],
        done: None,
        need: None,
    },
    Step {
        id: "chat.levels",
        since: "2.2.0",
        spot: Some(Spot::ModelsServers),
        title: tx("Was ein Modell darf", "What a model may do"),
        body: tx(
            "Jedes Modell hat eine eigene Stufe: Aus (nur chatten), Nur lesen (sieht Sitzungen und To-dos) oder Steuern (darf tippen und ändern). Schreibende Werkzeuge fragen immer erst nach: Erlauben, Immer für diesen Chat oder Ablehnen. In der Werkzeugliste darunter wählst du einzelne Werkzeuge ab; Werkzeuge mit „(standardmäßig aus)“ bekommt ein Modell erst, wenn du sie anhakst.",
            "Each model has its own level: Off (just chatting), Read only (sees sessions and to-dos) or Control (may type and change things). Writing tools always ask first: Allow, Always for this chat or Deny. In the tool list below you can uncheck single tools; tools marked “(off by default)” only reach a model once you check them.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ModelsServers)],
        done: None,
        need: None,
    },
    Step {
        id: "chat.commands",
        since: "3.1.0",
        spot: Some(Spot::ModelsCommands),
        title: tx("Befehle und Fragen", "Commands and questions"),
        body: tx(
            "Ein Modell mit der Stufe „Steuern“ kann lange Befehle im Hintergrund starten: Jeder läuft in einem eigenen Terminal unter dem Chat, am Ende kommt eine Nachricht in den Chat. Hier stellst du Zeitlimit und Anzahl ein. Außerdem kann ein Modell dir Fragen mit Auswahl stellen – mit „(Empfohlen)“ und „Andere …“.",
            "A model with level “Control” can start long commands in the background: each runs in its own terminal below the chat, and a message comes into the chat when it ends. Set the time limit and the number here. A model can also ask you questions with choices – with “(Recommended)” and “Other …”.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ModelsTools)],
        done: None,
        need: None,
    },
    Step {
        id: "chat.new",
        since: "2.2.0",
        spot: Some(Spot::SidebarChat),
        title: tx("Einen Chat starten", "Start a chat"),
        body: tx(
            "„Neuer Chat“ fragt nach Server, Modell, Titel und Home-Ordner; der Chat öffnet sich dann im Reiter „Local AI“, im Tutorial-Projekt. Öffne den Dialog, um weiterzumachen.",
            "“New chat” asks for the server, the model, a title and the home folder; the chat then opens in the “Local AI” tab, in the tutorial project. Open the dialog to continue.",
        ),
        prep: HUB,
        done: Some(chat_started),
        need: None,
    },
    Step {
        id: "chat.local_ai",
        since: "3.9.0",
        spot: Some(Spot::TitlebarLocalAi),
        title: tx("Der Reiter Local AI", "The Local AI tab"),
        body: tx(
            "Neu: Deine Chats stehen im Reiter „Local AI“ – links Projekte und Chats wie in der Seitenleiste, rechts ein Chat in einer ruhigen Spalte. Ein Punkt am Symbol meldet eine wartende Freigabe. Öffne den Reiter mit einem Klick oder {key:mode_local_ai}.",
            "New: your chats live in the “Local AI” tab – projects and chats on the left like in the sidebar, one chat in a calm column on the right. A dot on the icon reports a pending approval. Open the tab with a click or {key:mode_local_ai}.",
        ),
        prep: HUB,
        done: Some(local_ai_shown),
        need: None,
    },
    Step {
        id: "chat.local_ai_views",
        since: "3.9.0",
        spot: Some(Spot::LocalAiViews),
        title: tx("Ansichten", "Views"),
        body: tx(
            "Chats, Modelle, Prompts, Wissen, Bilder und Galerie: Die Pillen wechseln die Ansicht, ebenso Alt+1 … Alt+6 (macOS Cmd+1 … 6) und Strg+Bild↓/↑. Die Zahl an „Chats“ zählt wartende Freigaben, die an „Wissen“ den Fortschritt beim Indexieren, die an „Bilder“ die Bildaufträge. Ein Strg+Klick auf den Reiter öffnet ein neues Fenster in derselben Ansicht.",
            "Chats, models, prompts, knowledge, images and gallery: the pills switch the view, and so do Alt+1 … Alt+6 (macOS Cmd+1 … 6) and Ctrl+PgDn/PgUp. The number on “Chats” counts pending approvals, the one on “Knowledge” shows the indexing progress, the one on “Images” the image jobs. Ctrl+click on the tab opens a new window in the same view.",
        ),
        prep: LOCAL_AI_CHATS,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_new",
        since: "3.9.0",
        spot: Some(Spot::LocalAiNewChat),
        title: tx("Neuer Chat", "New chat"),
        body: tx(
            "„Neuer Chat“ fragt nach Server, Modell, Titel und Home-Ordner (dort arbeiten die Datei-Werkzeuge; Standard: Projektordner, sonst dein Benutzerordner); in diesem Reiter öffnet auch {key:new} den Dialog. Ein Strg+Klick auf einen Chat in der Liste öffnet ihn in einem eigenen Fenster.",
            "“New chat” asks for the server, the model, a title and the home folder (where the file tools work; default: the project folder, else your user folder); in this tab {key:new} opens the dialog too. Ctrl+click on a chat in the list opens it in its own window.",
        ),
        prep: LOCAL_AI_CHATS,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_folders",
        since: "3.10.0",
        spot: Some(Spot::LocalAiNewChat),
        title: tx("Weitere Ordner und multi_edit", "Extra folders and multi_edit"),
        body: tx(
            "Neu: Unter „Weitere Ordner“ gibst du einem Chat zusätzliche Ordner (wie --add-dir) – im Dialog „Neuer Chat“ oder später in den „Einstellungen …“ des Chats. Die Datei-Werkzeuge dürfen dort dasselbe wie im Home-Ordner, mit denselben Sperren und Freigaben; Laufwerks-Stammordner gehen nicht. Außerdem ändert „multi_edit“ mehrere Stellen einer Datei mit einer Freigabe und einem Diff – ganz oder gar nicht.",
            "New: under “Extra folders” you give a chat more folders (like --add-dir) – in the “New chat” dialog or later in the chat's “Settings …”. The file tools may do the same there as in the home folder, with the same blocks and approvals; drive roots are not allowed. Also, “multi_edit” changes several places in a file with one approval and one diff – all or nothing.",
        ),
        prep: LOCAL_AI_CHATS,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_meter",
        since: "3.9.0",
        spot: Some(Spot::LocalAiMeter),
        title: tx("Speicher im Blick", "Memory at a glance"),
        body: tx(
            "Oben rechts zeigt Paneldeck, wie voll Grafik- und Arbeitsspeicher sind – in jeder Ansicht. Ein Klick öffnet „Modelle“.",
            "At the top right Paneldeck shows how full graphics memory and RAM are – in every view. A click opens “Models”.",
        ),
        prep: LOCAL_AI_CHATS,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_loaded",
        since: "3.9.0",
        spot: Some(Spot::LocalAiLoaded),
        title: tx("Geladene Modelle", "Loaded models"),
        body: tx(
            "Unten in der Liste stehen die geladenen Modelle; ⏻ entlädt eines und gibt den Speicher frei. Ein Modell, das gerade antwortet, bleibt geladen.",
            "At the bottom of the list you see the loaded models; ⏻ unloads one and frees its memory. A model that is answering right now stays loaded.",
        ),
        prep: LOCAL_AI_CHATS,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_models",
        since: "3.9.0",
        spot: Some(Spot::LocalAiModels),
        title: tx("Modelle", "Models"),
        body: tx(
            "Alle Modelle nach Server, mit Filter und Suche. Rechts: Laden und Entladen, die Speicher-Vorschau mit Empfehlung, die wichtigsten Startwerte (Kontext, GPU-Schichten, parallele Plätze, Experten auf der CPU) und der Standard-Systemprompt. „Alle Optionen …“ öffnet die Einstellungen bei diesem Modell.",
            "All models by server, with filter and search. On the right: load and unload, the memory preview with its recommendation, the main start values (context, GPU layers, parallel slots, experts on the CPU) and the default system prompt. “All options …” opens the settings at this model.",
        ),
        prep: LOCAL_AI_MODELS,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_prompts",
        since: "3.9.0",
        spot: Some(Spot::LocalAiPrompts),
        title: tx("Prompt-Bibliothek", "Prompt library"),
        body: tx(
            "Deine Systemprompts an einem Ort: anlegen, importieren, exportieren, duplizieren. Der Editor speichert ausdrücklich – mit „Speichern“ oder Strg+S; „ungespeicherte Änderungen“ zeigt, was noch fehlt, „Änderungen verwerfen“ nimmt sie zurück.",
            "Your system prompts in one place: create, import, export, duplicate. The editor saves explicitly – with “Save” or Ctrl+S; “unsaved changes” shows what is pending, “Discard changes” reverts it.",
        ),
        prep: LOCAL_AI_PROMPTS,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_images",
        since: "3.10.0",
        spot: Some(Spot::LocalAiImages),
        title: tx("Bilder erzeugen", "Generate images"),
        body: tx(
            "Neu: Bilder entstehen mit stable-diffusion.cpp auf deinem Rechner – offline, ohne Downloads. Links wählst du Bildmodell, Art (Text → Bild, Bild → Bild, Inpainting, Hochskalieren), Prompt und Werte; „Erweitert“ hat Sampler, VAE und LoRAs. Bildmodelle legst du selbst in den Modellordner (Einstellungen → Modelle → Bilderzeugung). Die Verantwortung für die Bilder liegt bei dir; Paneldeck filtert keine Inhalte.",
            "New: images are made with stable-diffusion.cpp on your computer – offline, without downloads. On the left you choose the image model, the kind (text → image, image → image, inpainting, upscaling), the prompt and the values; “Advanced” has sampler, VAE and LoRAs. You put image models into the model folder yourself (Settings → Models → Image generation). You are responsible for the images; Paneldeck does not filter content.",
        ),
        prep: LOCAL_AI_IMAGES,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_generate",
        since: "3.10.0",
        spot: Some(Spot::LocalAiGenerate),
        title: tx("Erzeugen oder einreihen", "Generate or queue"),
        body: tx(
            "„Erzeugen“ (Strg+Eingabe) stellt den Auftrag vor deine wartenden, „In Warteschlange“ (Strg+Umschalt+Eingabe) ans Ende. Die Mitte zeigt den Fortschritt mit Vorschau; reicht der Speicher neben einem geladenen Sprachmodell nicht, fragt ein Band darüber, ob es vorübergehend entladen werden soll.",
            "“Generate” (Ctrl+Enter) puts the job in front of your waiting ones, “Queue” (Ctrl+Shift+Enter) at the end. The middle shows the progress with a preview; if memory is not enough next to a loaded language model, a band above it asks whether to unload it temporarily.",
        ),
        prep: LOCAL_AI_IMAGES,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_queue",
        since: "3.10.0",
        spot: Some(Spot::LocalAiImageQueue),
        title: tx("Warteschlange", "Queue"),
        body: tx(
            "Rechts stehen der laufende Auftrag, die wartenden (mit ↑ ↓ umsortieren, abbrechen) und die fertigen. „Anhalten“ startet keine neuen Aufträge; „Jetzt entladen“ gibt den Speicher des Bildmodells frei. In schmalen Fenstern ist die Warteschlange ein Knopf.",
            "On the right you see the running job, the waiting ones (reorder with ↑ ↓, cancel) and the finished ones. “Pause” starts no new jobs; “Unload now” frees the memory of the image model. In narrow windows the queue is a button.",
        ),
        prep: LOCAL_AI_IMAGES,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_gallery",
        since: "3.10.0",
        spot: Some(Spot::LocalAiGallery),
        title: tx("Galerie", "Gallery"),
        body: tx(
            "Alle erzeugten Bilder mit Suche, Favoriten, Schlagwörtern und Papierkorb. Rechts das gewählte Bild mit allen Parametern: „Parameter übernehmen“ oder an Bild → Bild, Inpainting und Hochskalieren schicken. Strg- und Umschalt-Klick wählen mehrere; zwei Bilder lassen sich vergleichen. Ein Bild hierher ziehen übernimmt seine Parameter – auch aus A1111. Ein Punkt am Reiter meldet ein fertiges Bild.",
            "All generated images with search, favourites, tags and a recycle bin. On the right the selected image with all parameters: “Take parameters” or send it to image → image, inpainting and upscaling. Ctrl- and Shift-click select several; two images can be compared. Dropping an image here takes over its parameters – also from A1111. A dot on the tab reports a finished image.",
        ),
        prep: LOCAL_AI_GALLERY,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_image_styles",
        since: "3.10.0",
        spot: Some(Spot::LocalAiImageStyles),
        title: tx("Bildstile", "Image styles"),
        body: tx(
            "Der Umschalter „Bildstile“ zeigt deine Stile für die Bilderzeugung: Sie ergänzen Prompt und Negativ-Prompt, {prompt} markiert die Stelle deines Prompts. Import aus A1111 (styles.csv) und als JSON; in „Bilder“ setzt „Stil ▾“ einen Stil ein.",
            "The “Image styles” switch shows your styles for image generation: they add to the prompt and negative prompt, {prompt} marks where your prompt goes. Import from A1111 (styles.csv) and as JSON; in “Images”, “Style ▾” applies a style.",
        ),
        prep: LOCAL_AI_PROMPTS,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_controlnet",
        since: "3.11.0",
        spot: Some(Spot::LocalAiControlNet),
        title: tx("ControlNet", "ControlNet"),
        body: tx(
            "Neu: Unter „ControlNet“ gibst du dem Bild eine Vorlage – ein Steuerbild, ein ControlNet-Modell aus dem Ordner models\\controlnet und die Stärke (0–2). „Canny“ macht aus einem normalen Foto die Kanten; Posen und Tiefenkarten nimmst du als fertiges Steuerbild. Flux- und SD3-Dateien ohne eigene Text-Encoder holen sie aus models\\text_encoders (unter „Erweitert“ auch von Hand).",
            "New: under “ControlNet” you give the image a template – a control image, a ControlNet model from the models\\controlnet folder and the strength (0–2). “Canny” turns a normal photo into edges; poses and depth maps are used as a ready-made control image. Flux and SD3 files without their own text encoders take them from models\\text_encoders (by hand under “Advanced”, too).",
        ),
        prep: LOCAL_AI_IMAGES,
        done: None,
        need: None,
    },
    Step {
        id: "chat.local_ai_chain",
        since: "3.11.0",
        spot: Some(Spot::LocalAiImageChain),
        title: tx("Stufen nach dem Erzeugen", "Stages after generating"),
        body: tx(
            "Neu: Jedes Bild kann danach durch Stufen laufen – Hochskalieren (ESRGAN oder Lanczos, beliebiger Faktor), Hires-Durchgang (Bild → Bild mit wenig Stärke, auf Wunsch mit eigenem Modell; große Bilder in Kacheln) und Details nachbessern (Bereiche von Hand ziehen, sie werden neu gemalt). Jede Stufe hat eigene Werte und ein eigenes ControlNet. „Vorlage ▾“ speichert die Kette, exportiert und importiert sie.",
            "New: each image can then run through stages – upscale (ESRGAN or Lanczos, any factor), hires pass (image → image with low strength, with its own model if you like; large images in tiles) and detail fix (draw regions by hand, they are painted again). Each stage has its own values and its own ControlNet. “Template ▾” saves the chain, exports and imports it.",
        ),
        prep: LOCAL_AI_IMAGES,
        done: None,
        need: None,
    },
    Step {
        id: "chat.image_agents",
        since: "3.11.0",
        spot: Some(Spot::ImageGenAgents),
        title: tx("Bilder für Agenten und Chats", "Images for agents and chats"),
        body: tx(
            "Neu: Mit „Agenten dürfen Bilder erzeugen“ bekommen Agenten mit Stufe Steuern die Werkzeuge generate_image, list_image_models, get_image_job und read_image. Lokale Chats bekommen sie, wenn du sie beim Modell anhakst (standardmäßig aus). Ihre Aufträge stehen hinter deinen; im Chat erscheinen die Bilder mit Fortschritt, ein Klick öffnet sie in der Galerie.",
            "New: with “Agents may generate images”, agents with level Control get the tools generate_image, list_image_models, get_image_job and read_image. Local chats get them when you tick them at the model (off by default). Their jobs queue behind yours; in the chat the images appear with progress, a click opens them in the gallery.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ModelsImages)],
        done: None,
        need: None,
    },
    Step {
        id: "chat.sysprompt",
        since: "3.6.0",
        spot: None,
        title: tx("Eigene Systemprompts", "Your own system prompts"),
        body: tx(
            "Neu: Unter Einstellungen → Modelle → Systemprompts legst du eigene Systemprompts an (mit Platzhaltern wie {{date}}, Import und Export). Einen Standard wählst du je Modell, im Dialog „Neuer Chat“ für einen einzelnen Chat. Der Prompt steht vor den Anweisungen von Paneldeck.",
            "New: under Settings → Models → System prompts you create your own system prompts (with placeholders such as {{date}}, import and export). You choose a default per model and, in the “New chat” dialog, one for a single chat. The prompt is placed in front of Paneldeck's instructions.",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        // Der Schalter steht nur in einem offenen Chat (das Tutorial legt keinen an): Schritt ohne Ziel.
        id: "chat.plan",
        since: "3.1.0",
        spot: None,
        title: tx("Erst planen, dann ändern", "Plan first, then change"),
        body: tx(
            "Neben „Senden“ steht im Chat der Schalter „Plan“ (Umschalt+Tab) mit einer Stufe von „niedrig“ bis „maximal“. Ist er an, recherchiert das Modell zuerst nur lesend und schreibt einen Plan – Schreib-Werkzeuge sperrt Paneldeck so lange. Der Plan erscheint als Karte: „Ausführen“ gibt ihn frei und füllt die To-do-Liste, „Änderungen anfragen“ lässt ihn überarbeiten, „Verwerfen“ beendet den Plan-Modus.",
            "Next to “Send” a chat has the “Plan” toggle (Shift+Tab) with a level from “low” to “max”. When it is on, the model first researches read-only and writes a plan – Paneldeck locks the writing tools until then. The plan appears as a card: “Execute” approves it and fills the to-do list, “Request changes” has it revised, “Discard” ends the plan mode.",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        // Agentenmodus (#328, 3.8.0). Der Schalter steht nur in einem offenen Chat (das Tutorial legt keinen an): ohne Ziel.
        id: "chat.agent",
        since: "3.8.0",
        spot: None,
        title: tx("Der Agentenmodus", "Agent mode"),
        body: tx(
            "Neu: Neben „Senden“ schaltest du einen Chat mit „Chat | Agent“ in den Agentenmodus. Dann arbeitet das Modell selbstständig an der Aufgabe – mit To-do-Liste und Subagenten (Explore, Plan, General) –, bis sie fertig ist; die Statuszeile über der Eingabe zeigt Schritt, geänderte Dateien, Zeit und Tokens, mit „■ Stopp“ hältst du alles an. Der Modus braucht mindestens 64K Kontext je Anfrage (bei llama.cpp hilft „Kontext auf 64K“). „Im Projektordner ohne Nachfrage“ erlaubt Bearbeiten im Projektordner ohne Freigabe, „Grenzen“ setzt Tokens und Minuten je Aufgabe. Unter jeder Antwort steht die Statistik (Tokens, Tempo, Zeit).",
            "New: next to “Send” you switch a chat to agent mode with “Chat | Agent”. The model then works on the task on its own – with a to-do list and subagents (Explore, Plan, General) – until it is done; the status line above the input shows the step, changed files, time and tokens, and “■ Stop” stops everything. The mode needs at least 64K context per request (for llama.cpp “Set context to 64K” helps). “Inside the project folder without asking” allows edits inside the project folder without approval, “Limits” sets tokens and minutes per task. Each answer shows its statistics (tokens, speed, time).",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        // Vorlage des Agenten-Prompts (#328, 3.8.0): Editor unter Einstellungen → Modelle → Agentenmodus.
        id: "chat.agent_prompt",
        since: "3.8.0",
        spot: Some(Spot::ModelsAgentPrompt),
        title: tx("Der Agenten-Prompt", "The agent prompt"),
        body: tx(
            "Neu: Hier passt du an, was der Hauptagent im Agentenmodus als Anleitung bekommt. Paneldeck speichert deinen Text als agent-prompt.md im Datenordner; Platzhalter wie {max_steps} oder {folder} werden beim Senden ersetzt. „Auf Standard zurücksetzen“ legt deine Fassung als .bak beiseite.",
            "New: here you adapt the instructions the main agent gets in agent mode. Paneldeck saves your text as agent-prompt.md in the data folder; placeholders such as {max_steps} or {folder} are replaced when sending. “Reset to default” keeps your version as a .bak file.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ModelsAgent)],
        done: None,
        need: None,
    },
    Step {
        // Gedächtnis über Chats hinweg (#510, 3.11.0): Einstellungen → Modelle → Gedächtnis.
        id: "chat.memory",
        since: "3.11.0",
        spot: Some(Spot::ModelsMemory),
        title: tx("Gedächtnis über Chats hinweg", "Memory across chats"),
        body: tx(
            "Neu: Lokale Chats können sich Dinge je Ordner merken – etwa wie man baut und testet oder was du bevorzugst. Die Notizen liegen als Markdown im Datenordner; hier siehst, bearbeitest und löschst du sie. Schalte das Gedächtnis ein und erlaube Modellen auf Wunsch, Notizen hinzuzufügen – jede fragst du vorher ab. Standardmäßig ist alles aus.",
            "New: local chats can remember things per folder – such as how to build and test, or what you prefer. The notes are Markdown files in the data folder; here you see, edit and delete them. Switch memory on and, if you like, let models add notes – you confirm each one first. Everything is off by default.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ModelsMemory)],
        done: None,
        need: None,
    },
    Step {
        // Hooks vor und nach Werkzeugaufrufen (#511, 3.11.0): Einstellungen → Modelle → Hooks der Chats.
        id: "chat.hooks",
        since: "3.11.0",
        spot: Some(Spot::ModelsHooks),
        title: tx("Hooks der Chats", "Hooks in chats"),
        body: tx(
            "Neu: Eigene Befehle laufen vor oder nach Werkzeugaufrufen lokaler Chats – z. B. formatiert ein Hook „Nachher“ eine Datei nach dem Bearbeiten. Der Befehl bekommt den Aufruf als JSON über die Standardeingabe; ein Hook „Vorher“ kann einen Aufruf mit Exit-Code 2 blockieren, aber nie etwas freigeben. Standardmäßig aus.",
            "New: your own commands run before or after tool calls of local chats – for example an “After” hook formats a file after an edit. The command gets the call as JSON on standard input; a “Before” hook can block a call with exit code 2, but never approve anything. Off by default.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::ModelsHooks)],
        done: None,
        need: None,
    },
];

use super::super::time_ui::Sub as TimeSub;

/// Unterreiter des Zeit-Reiters ohne Einstellungen und Palette.
const TIME_ALARMS: &[Prep] = &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::Time(TimeSub::Alarms)];

/// Kapitel „Zeit“ (#164, 3.2.0): Reiter, Unterreiter, Wecker, Timer-Vorlagen, Kalender, Optionen.
const TIME: &[Step] = &[
    Step {
        id: "time.intro",
        since: "3.2.0",
        spot: Some(Spot::TitlebarTime),
        title: tx("Der Reiter Zeit", "The Time tab"),
        body: tx(
            "Wecker, Timer, Kalender, Stoppuhren, Weltuhren und Geburtstage an einem Ort. Öffne den Reiter mit einem Klick oder {key:mode_time}, um weiterzumachen.",
            "Alarms, timers, calendar, stopwatches, world clocks and birthdays in one place. Open the tab with a click or {key:mode_time} to continue.",
        ),
        prep: HUB,
        done: Some(time_shown),
        need: None,
    },
    Step {
        id: "time.subtabs",
        since: "3.2.0",
        spot: Some(Spot::TimeSubTabs),
        title: tx("Unterreiter", "Sub-tabs"),
        body: tx(
            "Jeder Unterreiter ist eine Liste mit Details rechts. Wecker und Timer klingeln, solange Paneldeck läuft – auch minimiert oder im Tray; was verpasst wurde, steht beim nächsten Start oben als Hinweis.",
            "Every sub-tab is a list with details on the right. Alarms and timers ring while Paneldeck runs – also minimized or in the tray; what was missed is shown as a hint at the top at the next start.",
        ),
        prep: TIME_ALARMS,
        done: None,
        need: None,
    },
    Step {
        id: "time.alarm",
        since: "3.2.0",
        spot: Some(Spot::TimeNewAlarm),
        title: tx("Einen Wecker stellen", "Set an alarm"),
        body: tx(
            "„+ Neuer Wecker“ legt einen Wecker an; rechts stellst du Uhrzeit, Wochentage oder einmalig, Klang (mit Vorschau) und Schlummern ein. Leg einen an, um weiterzumachen.",
            "“+ New alarm” adds an alarm; on the right you set the time, weekdays or once, the sound (with preview) and snooze. Add one to continue.",
        ),
        prep: TIME_ALARMS,
        done: Some(alarms_grew),
        need: None,
    },
    Step {
        id: "time.presets",
        since: "3.2.0",
        spot: Some(Spot::TimePresets),
        title: tx("Timer und Vorlagen", "Timers and presets"),
        body: tx(
            "Mehrere Timer laufen gleichzeitig und überstehen einen Neustart. „Als Vorlage speichern“ in den Details eines Timers legt hier einen Knopf an, z. B. „Tee 4 min“ – ein Klick startet einen neuen Timer.",
            "Several timers run at the same time and survive a restart. “Save as preset” in a timer's details puts a button here, e.g. “Tea 4 min” – one click starts a new timer.",
        ),
        prep: &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::Time(TimeSub::Timers)],
        done: None,
        need: None,
    },
    Step {
        id: "time.calendar",
        since: "3.2.0",
        spot: Some(Spot::CalendarViews),
        title: tx("Kalender", "Calendar"),
        body: tx(
            "Monat, Woche, Tag oder Liste: eigene Termine (auch wiederkehrend, per Baukasten oder Cron) und – in den Optionen des Kalenders schaltbar – Fälligkeiten, Sprints, Versionen und gebuchte Zeit deiner Projekte. iCal-Dateien lassen sich importieren und exportieren.",
            "Month, week, day or list: your own events (also recurring, via the builder or cron) and – switchable in the calendar's options – due dates, sprints, versions and booked time of your projects. iCal files can be imported and exported.",
        ),
        prep: &[Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::Time(TimeSub::Calendar)],
        done: None,
        need: None,
    },
    Step {
        id: "time.options",
        since: "3.2.0",
        spot: Some(Spot::TimeOptions),
        title: tx("Benachrichtigungen", "Notifications"),
        body: tx(
            "Hier legst du fest, ob Wecker, Timer, Termine und Geburtstage mit Klang und Toast melden, ob die Taskleiste blinkt, wie laut es ist – und ob Timer und Stoppuhren Zeit an Tickets buchen.",
            "Here you choose whether alarms, timers, events and birthdays notify with sound and toast, whether the taskbar flashes, how loud it is – and whether timers and stopwatches book time on tickets.",
        ),
        prep: TIME_ALARMS,
        done: None,
        need: None,
    },
];

/// Kapitel „Agenten-Schnittstelle (MCP)“.
const MCP: &[Step] = &[
    Step {
        id: "mcp.levels",
        since: "1.0.0",
        spot: Some(Spot::McpLevel),
        title: tx("Die Stufen", "The levels"),
        body: tx(
            "Aus: Agenten bekommen nichts. Nur lesen: Sie sehen Sitzungen, Terminalinhalt, Kosten und To-dos. Steuern: Sie dürfen auch tippen, Befehle ausführen und eigene Sitzungen anlegen und schließen. Terminalinhalt ist für sie nur Information, nie eine Anweisung.",
            "Off: agents get nothing. Read only: they see sessions, terminal content, costs and to-dos. Control: they may also type, run commands and create and close their own sessions. Terminal content is information for them, never an instruction.",
        ),
        prep: &[Prep::Terminals, Prep::Palette(false), Prep::NoTools, Prep::Settings(Page::AgentsAccess)],
        done: None,
        need: None,
    },
    Step {
        id: "mcp.manage",
        since: "3.12.0",
        spot: Some(Spot::McpManage),
        title: tx("Stufe „Verwalten“", "Level “Manage”"),
        body: tx(
            "Neu: Mit „Verwalten“ dürfen Agenten über App-Befehle auch Struktur ändern – Ticket-Schema und Projekte, Ordner im Sitzungsbaum, Prozessliste, Wissensdatenbanken, Tags, Weltuhren, Kalenderquellen, Kettenvorlagen und Themes. Das gilt nur in Projekten, die du unter „Zugriff je Projekt“ ausdrücklich auf „Verwalten“ stellst; „Wie global“ bleibt dort „Steuern“. Eigene Rechte, Einstellungen, Sicherheitsfunktionen und Geheimnisse ändert oder liest ein Agent nie, und er löscht nichts. Die Titelleiste zeigt dann „MCP · ◆“.",
            "New: with “Manage”, agents may also change structure through app commands – the ticket schema and projects, folders in the session tree, the process list, knowledge bases, tags, world clocks, calendar sources, chain templates and themes. This only applies in projects you set to “Manage” explicitly under “Access per project”; “As global” stays “Control” there. An agent never changes or reads its own rights, settings, safety features or secrets, and it deletes nothing. The title bar then shows “MCP · ◆”.",
        ),
        prep: &[Prep::Terminals, Prep::Palette(false), Prep::NoTools, Prep::Settings(Page::AgentsAccess)],
        done: None,
        need: None,
    },
    Step {
        id: "mcp.access",
        since: "3.2.0",
        spot: Some(Spot::AgentAccess),
        title: tx("Zugriff je Projekt", "Access per project"),
        body: tx(
            "Jedes Projekt hat eine eigene Stufe: Ein Agent arbeitet im Projekt seiner Sitzung, andere Projekte erreicht er nur mit „Für alle“. Neue Projekte beginnen gesperrt (Schloss in der Projektleiste). Private Karten, Tags und Tickets sieht nie ein Agent; was Agenten löschen, landet im Papierkorb.",
            "Every project has its own level: an agent works in its session's project and reaches other projects only with “For all”. New projects start locked (lock in the project bar). Agents never see private cards, tags and tickets; what agents delete ends up in the trash.",
        ),
        prep: &[Prep::Terminals, Prep::Palette(false), Prep::NoTools, Prep::Settings(Page::AgentsAccess)],
        done: None,
        need: None,
    },
    Step {
        id: "mcp.ownership",
        since: "3.7.0",
        spot: Some(Spot::SessionRow),
        title: tx("Wem eine Sitzung gehört", "Who owns a session"),
        body: tx(
            "Schließen und mit Tickets verknüpfen darf ein Agent nur Sitzungen, die ihm gehören: die er selbst angelegt hat oder die du ihm überlässt. Fragt ein Agent danach, erscheint oben rechts ein Hinweis mit Zulassen und Ablehnen – er nimmt dir nie den Fokus, nur ein Mausklick entscheidet, und nach Ablehnen darf der Agent 5 Minuten lang nicht erneut fragen. Mit „Besitz zurücknehmen“ im Menü der Sitzung (Rechtsklick) gehört sie wieder dir.",
            "An agent may only close sessions and link them to tickets if it owns them: sessions it created itself or that you hand over. When an agent asks, a notice with Allow and Deny appears at the top right – it never takes your focus, only a mouse click decides, and after Deny the agent may not ask again for 5 minutes. “Take back ownership” in the session's menu (right-click) makes it yours again.",
        ),
        prep: HUB_SESSION,
        done: None,
        need: None,
    },
    Step {
        id: "mcp.register",
        since: "1.0.0",
        spot: Some(Spot::McpRegister),
        title: tx("In Claude Code eintragen", "Register with Claude Code"),
        body: tx(
            "„Registrieren“ trägt Paneldeck in Claude Code ein (Benutzerebene) – oder kopiere den Befehl bzw. das JSON für andere Agenten. Wird eine portable .exe verschoben, neu registrieren.",
            "“Register” adds Paneldeck to Claude Code (user scope) – or copy the command or the JSON for other agents. If a portable .exe moves, register again.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::AgentsSetup)],
        done: None,
        need: Some(Need::Claude),
    },
    Step {
        id: "mcp.tools_profile",
        since: "3.7.0",
        spot: Some(Spot::McpToolsProfile),
        title: tx("Werkzeug-Profil", "Tool profile"),
        body: tx(
            "Mit einem Profil sieht ein Agent nur einen Teil der Werkzeuge – „core“ etwa nur das Nötigste für Sitzungen. Das hält kleine Kontexte klein, ist aber keine Sicherheitsgrenze: Was ein Agent darf, bestimmen weiter Stufe und Zugriff je Projekt. Zum Wechseln entfernen und neu registrieren.",
            "With a profile an agent sees only part of the tools – “core”, for example, only what it needs for sessions. That keeps small contexts small, but it is no security boundary: the level and the access per project still decide what an agent may do. To switch, remove and register again.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::AgentsSetup)],
        done: None,
        need: None,
    },
    Step {
        id: "mcp.session_env",
        since: "3.2.0",
        spot: Some(Spot::McpSessionEnv),
        title: tx("Umgebungsvariablen für Agenten", "Environment variables for agents"),
        body: tx(
            "Jede Sitzung kann eigene Umgebungsvariablen haben (Reiter „Umgebung“ in „Neue Sitzung“ und in den Einstellungen der Sitzung). Agenten sehen davon nur die Namen. Mit diesem Schalter dürfen sie Variablen für Sitzungen setzen, die sie selbst anlegen – nie geheime, nie PATH, Lade- oder Startvariablen; die erlaubten Namen grenzt du mit Mustern wie APP_* ein.",
            "Every session can have its own environment variables (tab “Environment” in “New session” and in the session settings). Agents only see their names. With this switch they may set variables for sessions they create themselves – never secret ones, never PATH, loader or startup variables; you limit the allowed names with patterns such as APP_*.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::AgentsAccess)],
        done: None,
        need: None,
    },
    Step {
        id: "mcp.system_prompt",
        since: "2.1.0",
        spot: Some(Spot::McpSysprompt),
        title: tx("Systemprompt", "System prompt"),
        body: tx(
            "Agenten bekommen eine Anleitung, wie sie Paneldeck benutzen. Hier passt du sie mit einer eigenen system-prompt.md an.",
            "Agents get instructions on how to use Paneldeck. Here you adapt them with your own system-prompt.md.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::AgentsSetup)],
        done: None,
        need: None,
    },
    Step {
        id: "mcp.log",
        since: "1.0.0",
        spot: Some(Spot::McpLog),
        title: tx("Aufrufprotokoll", "Call log"),
        body: tx(
            "Jeder Aufruf eines Agenten steht hier und in mcp-log.jsonl. Solange die Schnittstelle an ist, zeigt die Fensterleiste ihre Stufe; bei Aufrufen leuchtet sie auf.",
            "Every agent call is listed here and in mcp-log.jsonl. While the interface is on, the title bar shows its level and lights up on calls.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::AgentsLog)],
        done: None,
        need: None,
    },
    Step {
        id: "mcp.undo",
        since: "3.12.0",
        spot: Some(Spot::McpUndo),
        title: tx("Agenten-Änderungen rückgängig machen", "Undo agent changes"),
        body: tx(
            "Neu: Hat ein Agent mit „Verwalten“ das Ticket-Schema geändert (Typen, Felder, Status, Workflows, Quick Actions …), steht die Änderung hier mit einem Knopf „Rückgängig“. Er stellt den Stand davor wieder her – als du, nicht als Agent. Das geht nur, solange das Element seither nicht erneut geändert wurde; sonst ist der Knopf grau und sagt warum. Neu Angelegtes hat kein Rückgängig (Agenten löschen nichts), das löschst du von Hand. Andere Bereiche haben keinen Knopf. Die Liste gilt bis zum Neustart.",
            "New: when an agent with “Manage” changed the ticket schema (types, fields, statuses, workflows, quick actions …), the change appears here with an “Undo” button. It restores the state before – as you, not as the agent. This only works while the item has not been changed again since; otherwise the button is greyed out and says why. Newly created items have no undo (agents never delete), you delete them by hand. Other areas have no button. The list lasts until restart.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::AgentsLog)],
        done: None,
        need: None,
    },
];

/// Kapitel „Profile, Kommandozeile & Datenordner“.
const DATA: &[Step] = &[
    Step {
        id: "data.profiles",
        since: "1.0.0",
        spot: Some(Spot::TabProfiles),
        title: tx("Shell-Profile", "Shell profiles"),
        body: tx(
            "Profile starten eine Shell mit eigenem Programm, eigenen Argumenten und Variablen oder als Administrator. Projekte und Ordner können ein Standardprofil haben.",
            "Profiles start a shell with its own program, arguments and variables, or as administrator. Projects and folders can have a default profile.",
        ),
        prep: &[Prep::Terminals, Prep::Palette(false), Prep::NoTools, Prep::Settings(Page::TerminalProfiles)],
        done: None,
        need: None,
    },
    Step {
        // Eigener Startbefehl je Sitzung (#422, 3.4.1).
        id: "data.startup",
        since: "3.4.1",
        spot: Some(Spot::NewSessionStartup),
        title: tx("Startbefehl je Sitzung", "Start command per session"),
        body: tx(
            "Ein Terminal kann einen eigenen Startbefehl haben: Jede Zeile hier wird bei jedem Start der Sitzung in die Shell getippt und mit Enter abgeschickt – auch nach einem Neustart von Paneldeck und bei „Neu laden“, nach dem Startbefehl des Profils. Ändern lässt er sich später in den Einstellungen der Sitzung; für Claude-Sitzungen gibt es ihn nicht. Trag z. B. „echo Hallo“ ein und klick „Erstellen“, um weiterzumachen.",
            "A terminal can have its own start command: each line here is typed into the shell and sent with Enter on every start of the session – also after Paneldeck restarts and on “Reload”, after the profile's start command. You can change it later in the session settings; Claude sessions don't have one. Enter e.g. “echo hello” and click “Create” to continue.",
        ),
        prep: &[Prep::Terminals, Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::TutProject, Prep::NewDialog],
        done: Some(sessions_grew),
        need: None,
    },
    Step {
        // Terminal direkt als Administrator starten (#533, 3.11.0).
        id: "data.admin",
        since: "3.11.0",
        spot: Some(Spot::NewSessionAdmin),
        title: tx("Als Administrator starten", "Start as administrator"),
        body: tx(
            "Ein Terminal kann direkt als Administrator starten, ohne eigenes Profil: Hak „Als Administrator starten“ an. Es öffnet sich nach der UAC-Abfrage in einem eigenen Fenster und trägt in Reiter und Seitenleiste das Abzeichen „Admin“. Eine laufende Sitzung startest du über ihr Kontextmenü „Als Administrator neu starten“ neu. Agenten starten und steuern solche Terminals nie. Nur unter Windows.",
            "A terminal can start as administrator directly, without its own profile: tick “Start as administrator”. It opens in its own window after the UAC prompt and carries the “Admin” badge in the tab and the sidebar. To restart a running session that way, use “Restart as administrator” in its context menu. Agents never start or control such terminals. Windows only.",
        ),
        prep: &[Prep::Terminals, Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::TutProject, Prep::NewDialog],
        done: None,
        need: None,
    },
    Step {
        // Startbefehle je Terminal-Vorlage (#534, 3.11.0).
        id: "data.tpl_startup",
        since: "3.11.0",
        spot: Some(Spot::TemplateStartup),
        title: tx("Startbefehle in Vorlagen", "Start commands in templates"),
        body: tx(
            "Auch eine Terminal-Vorlage kann Startbefehle haben: Jede Zeile läuft beim Start einer Sitzung aus der Vorlage, nach dem Startbefehl des Profils. „Als Vorlage speichern“ übernimmt den Startbefehl der Sitzung. Für Claude-Einträge gibt es sie nicht, und Agenten starten eine Vorlage mit Startbefehlen nie. Keine Passwörter hier – dafür gibt es geheime Variablen im Reiter „Umgebung“.",
            "A terminal template can have start commands too: each line runs when a session starts from the template, after the profile's start command. “Save as template” takes over the session's start command. Claude entries don't have them, and agents never start a template with start commands. No passwords here – use secret variables on the “Environment” tab.",
        ),
        prep: &[Prep::Terminals, Prep::NoSettings, Prep::Palette(false), Prep::NoTools, Prep::TutProject, Prep::TplEditor],
        done: None,
        need: None,
    },
    Step {
        id: "data.folder",
        since: "2.1.0",
        spot: Some(Spot::AboutInfo),
        title: tx("Datenordner und Instanzen", "Data folder and instances"),
        body: tx(
            "Hier steht, wo Paneldeck seine Daten ablegt: portabel neben der .exe, installiert unter %APPDATA%\\Paneldeck. --data-dir <ordner> oder PANELDECK_DATA wählen einen anderen Ordner, --profile <name> startet eine eigene Instanz mit eigenen Daten; paneldeck --help listet alle Optionen.",
            "This shows where Paneldeck keeps its data: portable next to the .exe, installed under %APPDATA%\\Paneldeck. --data-dir <folder> or PANELDECK_DATA choose another folder, --profile <name> starts a separate instance with its own data; paneldeck --help lists all options.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::AboutVersion)],
        done: None,
        need: None,
    },
    Step {
        id: "data.backups",
        since: "2.0.0",
        spot: Some(Spot::DataBackups),
        title: tx("Sicherungen", "Backups"),
        body: tx(
            "Die Datenbank (To-dos, Tickets) wird automatisch gesichert; Intervall, Zahl der Kopien und Ordner stellst du hier ein. Aus der Liste darunter lässt sich eine Sicherung zurückspielen.",
            "The database (to-dos, tickets) is backed up automatically; interval, number of copies and folder are set here. A backup can be restored from the list below.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::DataBackup)],
        done: None,
        need: None,
    },
    Step {
        // Komplett-Sicherung des Datenordners (#468, 3.5.2).
        id: "data.full_backup",
        since: "3.5.2",
        spot: Some(Spot::DataFullBackup),
        title: tx("Komplett-Sicherung", "Full backup"),
        body: tx(
            "Einmal am Tag kopiert Paneldeck den ganzen Datenordner – Einstellungen, Sitzungen, Chats, Datenbank – nach Paneldeck-Backups außerhalb des Programmordners, den Installer und Deinstallation nie löschen. Hat sich nichts geändert, entsteht keine neue Kopie; 7 werden behalten. Abstand, Anzahl und Ordner stellst du hier ein.",
            "Once a day Paneldeck copies the whole data folder – settings, sessions, chats, database – to Paneldeck-Backups outside the program folder, which installer and uninstaller never delete. If nothing changed, no new copy is made; 7 are kept. Interval, number and folder are set here.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::DataBackup)],
        done: None,
        need: None,
    },
    Step {
        // Komplett-Sicherung wiederherstellen (#471, 3.5.2).
        id: "data.full_restore",
        since: "3.5.2",
        spot: Some(Spot::DataFullRestore),
        title: tx("Alles wiederherstellen", "Restore everything"),
        body: tx(
            "Hier stehen die Komplett-Sicherungen dieses Datenordners mit Datum, Art (täglich, vor Update), Version und Größe. „Wiederherstellen …“ sichert zuerst den aktuellen Stand, startet Paneldeck neu und setzt die Sicherung ein, bevor etwas geladen wird; „Ordner öffnen“ zeigt die Dateien, wenn du nur eine einzelne zurückholen willst. Vor jedem Update entsteht eine solche Sicherung, und startet Paneldeck mit einem leeren Datenordner, bietet es an, Daten von einem anderen Ort zu kopieren.",
            "These are the full backups of this data folder with date, kind (daily, before update), version and size. “Restore …” backs up the current state first, restarts Paneldeck and puts the backup in place before anything is loaded; “Open folder” shows the files if you only want to take back a single one. Every update makes such a backup first, and if Paneldeck starts with an empty data folder, it offers to copy data found in another place.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::DataRestore)],
        done: None,
        need: None,
    },
    Step {
        id: "data.cleanup",
        since: "2.6.0",
        spot: Some(Spot::DataCleanup),
        title: tx("Aufräumen", "Clean up"),
        body: tx(
            "„Aufräumen …“ zeigt, was Platz belegt – Sicherungen, Protokolle, Verläufe – und löscht nur, was du anhakst.",
            "“Clean up …” shows what takes up space – backups, logs, histories – and deletes only what you tick.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::DataMaintenance)],
        done: None,
        need: None,
    },
    Step {
        id: "data.updates",
        since: "2.1.0",
        spot: Some(Spot::AboutUpdates),
        title: tx("Updates", "Updates"),
        body: tx(
            "Paneldeck fragt GitHub nur nach Updates, wenn du es willst oder die automatische Prüfung einschaltest. Installierte und portable Fassung aktualisieren sich selbst; Downloads werden gegen SHA256SUMS geprüft.",
            "Paneldeck only asks GitHub for updates when you want it to or switch on the automatic check. Installed and portable copies update themselves; downloads are checked against SHA256SUMS.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::AboutUpdates)],
        done: None,
        need: None,
    },
    Step {
        id: "data.updates_pack",
        since: "3.5.0",
        spot: Some(Spot::AboutUpdates),
        title: tx("Updates mit Sprachpaket", "Updates with the language pack"),
        body: tx(
            "Liegt neben Paneldeck ein Sprachpaket, lädt das Update es nur mit, wenn es sich geändert hat (SHA-256 aus SHA256SUMS), und ersetzt es nach dem Programm. Scheitert das, bleibt das bisherige Paket – das Programm-Update läuft trotzdem durch, und eine Meldung sagt warum.",
            "If a language pack sits next to Paneldeck, the update downloads it too only when it changed (SHA-256 from SHA256SUMS) and replaces it after the program. If that fails, the current pack stays – the program update still goes through, and a message says why.",
        ),
        prep: &[Prep::Terminals, Prep::Settings(Page::AboutUpdates)],
        done: None,
        need: None,
    },
];

/// Kapitel „Weitere Werkzeuge“.
const TOOLS: &[Step] = &[
    Step {
        id: "tools.files",
        since: "1.0.0",
        spot: Some(Spot::SidebarFiles),
        title: tx("Dateibaum", "File tree"),
        body: tx(
            "Der Dateibaum ({key:files}) zeigt den Ordner der fokussierten Sitzung; eine Datei ins Terminal ziehen fügt ihren Pfad ein. Öffne oder schließe ihn, um weiterzumachen.",
            "The file tree ({key:files}) shows the folder of the focused session; drag a file into a terminal to insert its path. Open or close it to continue.",
        ),
        prep: HUB,
        done: Some(files_toggled),
        need: None,
    },
    Step {
        id: "tools.paths",
        since: "3.2.0",
        spot: Some(Spot::SidebarFiles),
        title: tx("Pfade für jede Shell", "Paths for every shell"),
        body: tx(
            "Pfade folgen der Shell: Ziehst du eine Datei in eine WSL-Sitzung oder fügst sie aus dem Dateibaum ein, wird `C:\\x` zu `/mnt/c/x` und `\\\\wsl.localhost\\<Distro>\\x` zu `/x`; in Git Bash zu `/c/x`. Ordnerfelder (Vorlagen, Profile, Prozesse) nehmen Linux-Pfade, `/c/x` und `~`. Strg+Klick auf `/home/…/datei:12` öffnet die Datei im Editor an der Zeile.",
            "Paths follow the shell: drag a file into a WSL session or insert it from the file tree and `C:\\x` becomes `/mnt/c/x` and `\\\\wsl.localhost\\<distro>\\x` becomes `/x`; in Git Bash `/c/x`. Folder fields (templates, profiles, processes) take Linux paths, `/c/x` and `~`. Ctrl+click on `/home/…/file:12` opens the file in the editor at that line.",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        id: "tools.diff",
        since: "1.0.0",
        spot: Some(Spot::SidebarDiff),
        title: tx("Änderungen", "Changes"),
        body: tx(
            "In Git-Ordnern zeigt dieser Knopf die Änderungen ({key:diff}): Diff ansehen, stagen und committen, ohne Paneldeck zu verlassen.",
            "In Git folders this button shows the changes ({key:diff}): view the diff, stage and commit without leaving Paneldeck.",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        id: "tools.templates",
        since: "2.4.0",
        spot: Some(Spot::TemplatesSection),
        title: tx("Vorlagen", "Templates"),
        body: tx(
            "Terminal-Vorlagen starten ein Terminal mit allen Einstellungen oder ein ganzes Layout – per Klick oder indem du sie in die Seitenleiste oder einen Bereich ziehst.",
            "Terminal templates start a terminal with all its settings or a whole layout – with a click or by dragging them into the sidebar or a pane.",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        id: "tools.processes",
        since: "2.6.0",
        spot: Some(Spot::ProcsSection),
        title: tx("Prozesse", "Processes"),
        body: tx(
            "Lang laufende Programme wie Entwicklungs-Server leben hier: starten, stoppen und ihre Ausgabe ansehen, ohne ein eigenes Terminal.",
            "Long-running programs such as development servers live here: start, stop and watch their output without a terminal of their own.",
        ),
        prep: HUB,
        done: None,
        need: None,
    },
    Step {
        id: "tools.themes",
        since: "2.6.0",
        spot: Some(Spot::ThemeManage),
        title: tx("Themes", "Themes"),
        body: tx(
            "Wähle ein Theme oder bau dein eigenes: Der Theme-Editor ändert jede Farbe der Oberfläche und prüft den Kontrast.",
            "Choose a theme or build your own: the theme editor changes every colour of the interface and checks the contrast.",
        ),
        prep: &[Prep::Terminals, Prep::Palette(false), Prep::NoTools, Prep::Settings(Page::AppearanceTheme)],
        done: None,
        need: None,
    },
    Step {
        id: "tools.theme_background",
        since: "3.2.0",
        spot: Some(Spot::ReduceTransparency),
        title: tx("Eigener Hintergrund", "Your own background"),
        body: tx(
            "Ein Theme kann einen Hintergrund haben: ein Bild, einen Farbverlauf, eine Farbe oder ein Muster, dazu Helligkeit, Unschärfe und eine Überlagerung. Du stellst ihn im Theme-Editor unter „Hintergrund“ ein, je Bereich mit eigener Deckkraft. Wird es dir zu unruhig, macht „Transparenz reduzieren“ alle Flächen wieder deckend.",
            "A theme can have a background: an image, a gradient, a colour or a pattern, plus brightness, blur and an overlay. Set it up in the theme editor under “Background”, with its own opacity per area. If it gets too busy, “Reduce transparency” makes every surface opaque again.",
        ),
        prep: &[Prep::Terminals, Prep::Palette(false), Prep::NoTools, Prep::Settings(Page::AppearanceTransparency)],
        done: None,
        need: None,
    },
];

/// Alle Touren: zuerst die kurze Tour, dann die Kapitel.
pub(super) static TOURS: &[Tour] = &[
    Tour { id: "basics", title: tx("Kurze Tour", "Short tour"), summary: tx("Die wichtigsten Teile in etwa 3 Minuten", "The main parts in about 3 minutes"), steps: BASICS },
    Tour { id: "editor", title: tx("Der Editor", "The editor"), summary: tx("Dateien, Reiter, Teilungen, Suchen und Ersetzen, mehrere Cursor, Suche in Dateien, Agenten", "Files, tabs, splits, find and replace, multiple cursors, search in files, agents"), steps: EDITOR },
    Tour { id: "time", title: tx("Zeit", "Time"), summary: tx("Wecker, Timer und Vorlagen, Kalender, Benachrichtigungen", "Alarms, timers and presets, calendar, notifications"), steps: TIME },
    Tour { id: "todo", title: tx("Todo-Liste & Expertenmodus", "To-do list & expert mode"), summary: tx("Liste, Projekte, Tickets, Boards, Sprints, Abfragen", "List, projects, tickets, boards, sprints, queries"), steps: TODO },
    Tour { id: "claude", title: tx("Claude Code im Detail", "Claude Code in detail"), summary: tx("Claude-Modus, Status, Kosten und Budget, Verlauf, Prompts, Warteschlange", "Claude mode, status, costs and budget, history, prompts, queue"), steps: CLAUDE },
    Tour { id: "chat", title: tx("Chats mit lokalen Modellen", "Chats with local models"), summary: tx("Ollama einrichten, Modelle verbinden, Stufen und Freigaben, Agentenmodus", "Set up Ollama, connect models, levels and approvals, agent mode"), steps: CHAT },
    Tour { id: "mcp", title: tx("Agenten-Schnittstelle (MCP)", "Agent interface (MCP)"), summary: tx("Stufen, in Claude Code eintragen, Systemprompt", "Levels, register with Claude Code, system prompt"), steps: MCP },
    Tour { id: "data", title: tx("Profile, Kommandozeile & Datenordner", "Profiles, command line & data folder"), summary: tx("Profile, Startbefehl je Sitzung, --profile, --data-dir, Sicherungen, Updates", "Profiles, start command per session, --profile, --data-dir, backups, updates"), steps: DATA },
    Tour { id: "tools", title: tx("Weitere Werkzeuge", "More tools"), summary: tx("Dateibaum, Änderungen, Vorlagen, Prozesse, Themes", "File tree, changes, templates, processes, themes"), steps: TOOLS },
];

/// Version, mit der das Tutorial erscheint (Schritte dürfen bis zu ihr reichen, auch solange `Cargo.toml` noch davor steht).
#[cfg_attr(not(test), allow(dead_code))]
pub(super) const TUTORIAL_VERSION: &str = "3.13.0";

/// Kennung der Tour „Was ist neu“ (ihre Schritte stellt `whats_new_steps` zusammen).
pub(super) const WHATS_NEW: &str = "whatsnew";

/// Titel der Tour „Was ist neu“.
pub(super) const WHATS_NEW_TITLE: Txt = tx("Neu in dieser Version", "New in this version");

pub(super) fn tour(id: &str) -> Option<&'static Tour> {
    TOURS.iter().find(|t| t.id == id)
}

/// Versionsnummer `X.Y.Z` als Zahlen (Unlesbares = 0.0.0).
pub(super) fn ver(s: &str) -> (u32, u32, u32) {
    let mut it = s.trim().split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

/// Schritte, die nach Version `after` bis einschließlich `upto` dazukamen (Tour „Was ist neu“); jeder Schritt nur einmal.
pub(super) fn whats_new_steps(after: &str, upto: &str) -> Vec<&'static Step> {
    let (a, u) = (ver(after), ver(upto));
    let mut out: Vec<&'static Step> = Vec::new();
    for t in TOURS {
        for s in t.steps {
            let v = ver(s.since);
            if v > a && v <= u && !out.iter().any(|o| o.id == s.id) {
                out.push(s);
            }
        }
    }
    out
}
