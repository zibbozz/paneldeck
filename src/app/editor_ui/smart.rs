//! Smart-Modus im Editor (#367, 3.3.0): verbindet die Dokumente mit den Language Servern (`crate::lsp`) – Vertrauen
//! je Projektordner, Server starten, Text senden (sofort, ganzer Text), Diagnosen anzeigen (erst ~500 ms nach der
//! letzten Änderung, veraltete fallen weg), Vervollständigen (Popup, Snippets mit Tab-Stopps), Problemliste und F8.
//!
//! Smart gilt nur für gespeicherte Dateien bis zur Größengrenze in vertrauenswürdigen Ordnern; sonst läuft der
//! Syntax-Modus weiter (die Statusleiste sagt warum). Nicht im Vergleichs-Reiter. WSL-Dateien: der Server läuft in der
//! Distribution (`wsl.exe -d <D> --cd <Wurzel> --exec <Server>`, gefunden im Linux-PATH), Adressen sind Linux-Pfade;
//! Wurzel und Server werden im Hintergrund ermittelt, nie im UI-Thread. Nach `crash_max` Abstürzen in
//! `crash_window_minutes` ist Smart für die Sprache bis zum Neustart aus (Hinweisleiste *Erneut versuchen* /
//! *Protokoll zeigen*); Server ohne offenes Dokument enden nach `idle_minutes`.

use super::doc::DocEntry;
use super::{EditorPrefs, EditorUi};
use crate::editor::syntax::Mode;
use crate::editor::{EditOrigin, Selection, Selections, TextEdit};
use crate::lsp::{self, client, proto, servers, trust::Trust};
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Pause nach zwei Wortzeichen, bevor die Vervollständigung von selbst fragt.
pub(super) const AUTO_PAUSE: Duration = Duration::from_millis(100);
/// Zeilen im Popup.
pub(super) const POPUP_ROWS: usize = 12;
/// #432: So lange muss ein Eintrag markiert bleiben, bevor er aufgelöst wird (schnelles Blättern fragt nicht jeden an).
pub(super) const RESOLVE_PAUSE: Duration = Duration::from_millis(80);
/// #432: So lange wird nach dem Übernehmen auf die Auflösung (Auto-Import) gewartet.
const LATE_RESOLVE_MAX: Duration = Duration::from_secs(3);
/// So viele Vorschläge behält das Popup je Antwort (#430: tsgo liefert in JavaScript über 1000 Globals; bei mehr bleiben
/// die zum getippten Wort passenden, und Paneldeck fragt beim Weitertippen neu).
pub(crate) const COMPLETION_MAX: usize = 2000;
/// So lange gilt die Suche nach dem Server einer Sprache (danach neu, z. B. nach einer Installation).
const RESOLVE_TTL: Duration = Duration::from_secs(30);
/// So lange gilt das geladene Sprachpaket (#368; danach neu gelesen, z. B. nach dem Auspacken).
const PACK_TTL: Duration = Duration::from_secs(30);

/// Warum ein Dokument (nicht) im Smart-Modus läuft – für Statusleiste und Hinweisleiste.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum State {
    /// Kein Smart-Modus gewählt.
    Off,
    /// Ordner nicht vertrauenswürdig: Hinweisleiste mit dem vorgeschlagenen Ordner (Projektwurzel).
    NeedsTrust(PathBuf),
    /// „Jetzt nicht“ für diesen Ordner gewählt.
    NotNow(PathBuf),
    NoServer,
    TooLarge,
    /// Unbenannt bzw. Netzwerkpfad (kein Server).
    Unsupported,
    /// WSL: Wurzel und Server werden im Hintergrund ermittelt.
    Resolving,
    /// Zu oft abgestürzt: Smart für diese Sprache bis zum Neustart aus (Hinweisleiste).
    CrashedOff(String),
    Running(lsp::Key),
    Stopped(String),
}

/// Eine angezeigte Diagnose (Zeichenbereich im Dokument).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Shown {
    pub range: Range<usize>,
    pub line: usize,
    pub col: usize,
    pub severity: proto::Severity,
    pub message: String,
    pub unnecessary: bool,
    pub deprecated: bool,
    /// Quelle und Code des Servers (#397, MCP `get_diagnostics`).
    pub source: Option<String>,
    pub code: Option<String>,
}

pub(super) struct DocLsp {
    pub(super) key: lsp::Key,
    pub(super) uri: String,
    pub(super) sent_rev: u64,
    pub(super) edited_at: Instant,
    pub(super) encoding: proto::Encoding,
}

/// Vervollständigen: offenes Popup.
#[derive(Clone, Debug, Default)]
pub(crate) struct Popup {
    pub doc: u64,
    pub group: u64,
    /// Anfang des Worts, das vervollständigt wird (Zeichen).
    pub start: usize,
    pub items: Vec<proto::Completion>,
    /// Indizes in `items` nach dem Filtern.
    pub shown: Vec<usize>,
    pub selected: usize,
    pub ticket: u64,
    pub waiting: bool,
    /// Liste des Servers unvollständig (`isIncomplete`): beim Weitertippen neu fragen.
    pub incomplete: bool,
    /// Stand des Dokuments und Cursor beim Öffnen bzw. nach dem letzten Tippen (Klicktest 3.5.0): ändert sich eins davon
    /// ohne Tippen (Klick, Pfeile, Rückgängig, Änderung des Servers oder Agenten), schließt das Popup.
    pub at: (u64, usize),
    /// Fläche des Popups im letzten Bild (ein Klick darauf schließt es nicht wegen des Fokus).
    pub rect: Option<egui::Rect>,
    /// #432: Markierter Eintrag (Index in `items`) und seit wann – nach [`RESOLVE_PAUSE`] wird er aufgelöst.
    pub marked: Option<(usize, Instant)>,
    /// Laufendes `completionItem/resolve`: (Ticket, Index in `items`).
    pub resolving: Option<(u64, usize)>,
}

/// #432: Ein übernommener Vorschlag, dessen Auflösung (Auto-Import …) noch aussteht: die Zusatzänderungen folgen,
/// sobald die Antwort da ist – nur wenn sich das Dokument seitdem nicht geändert hat und nur vor dem eingefügten Text.
#[derive(Clone, Debug)]
pub(crate) struct LateResolve {
    pub doc: u64,
    pub group: u64,
    pub ticket: u64,
    /// Stand des Dokuments direkt nach dem Übernehmen.
    pub rev: u64,
    /// Anfang des ersetzten Bereichs (Position des Servers im Text vor dem Übernehmen).
    pub before: proto::Pos,
    pub at: Instant,
}

/// Laufendes Snippet: die übrigen Tab-Stopps (als Auswahlen, sie folgen dem Text).
pub(crate) struct Snippet {
    pub doc: u64,
    pub group: u64,
    pub stops: Vec<Selections>,
}

#[derive(Default)]
pub(crate) struct SmartUi {
    pub servers: lsp::Servers,
    pub trust: Option<Trust>,
    /// Datenordner (aus [`EditorUi::smart_tick`]): Bearbeitungen des Servers ändern dort nie Dateien (Review 3.5.0).
    pub data_dir: Option<PathBuf>,
    pub(super) docs: HashMap<u64, DocLsp>,
    pub state: HashMap<u64, State>,
    pub shown: HashMap<u64, Vec<Shown>>,
    /// Projektwurzel je (Datei, Sprache) und Server je (Sprache, Wurzel): im Hintergrund ermittelt (nie im UI-Thread).
    roots: HashMap<(PathBuf, String), Job<Option<Root>>>,
    found: HashMap<(String, PathBuf), Job<Resolved>>,
    pub not_now: HashSet<PathBuf>,
    /// Server des Projekts (#397) je Dokument, für den der Ordner noch keine Antwort hat: (Projektwurzel, Fund) –
    /// Hinweisleiste „Projektversion verwenden?“. Je Bild neu ermittelt.
    pub project_bar: HashMap<u64, (PathBuf, lsp::project::Found)>,
    /// Hinweisleiste geschlossen (×): in dieser Sitzung nicht mehr fragen, beim nächsten Start wieder (kein „Ja“).
    pub project_later: HashSet<PathBuf>,
    pub problems_open: bool,
    pub window_open: bool,
    pub window_sel: Option<lsp::Key>,
    pub popup: Option<Popup>,
    pub snippet: Option<Snippet>,
    /// #432: Übernommener Vorschlag, dessen Auflösung noch aussteht.
    pub late: Option<LateResolve>,
    /// Von selbst fragen, sobald die Pause um ist: (Dokument, Gruppe, fällig).
    pub auto: Option<(u64, u64, Instant)>,
    ticket: u64,
    /// Zwischenspeicher des Protokolls im Fenster „Language Server“: (Server, Stand, Text).
    pub(super) log_cache: Option<(lsp::Key, u64, String)>,
    /// Navigation (#397): Verlauf, Vorschau, Verweisliste.
    pub nav: super::smart_nav::Nav,
    /// Hover und Signaturhilfe (#397).
    pub info: super::smart_info::Info,
    /// Umbenennen, Quick-Fixes, Formatieren über den Server, Vorschau der Änderungen (#397).
    pub edit: super::smart_edit::EditState,
    /// Gliederung im linken Bereich und Sprungliste (#397).
    pub outline: super::smart_outline::Outline,
    /// Symbol im Projekt suchen (#433) und Auswahl erweitern (#435).
    pub symbols: super::smart_symbols::Symbols,
    pub select: super::smart_select::SelectState,
    /// Vorkommen hervorheben, Tags koppeln, Formatieren beim Tippen, Farbvorschau (#434, #436, #437).
    pub ext: super::smart_extra::Extra,
    /// Editor-Ansicht (3.13.0): Faltbereiche je gezeigtem Dokument.
    pub view: super::smart_view::ViewReqs,
    /// Aufruf- und Typhierarchie (#439).
    pub hier: super::smart_hier::Hier,
    /// Läufe für MCP (#397): Formatieren über den Server, `fix_all`.
    pub agent: super::smart_agent::Agent,
    /// Unterkante des Cursors je Gruppe im letzten Bild (Hover über das Kürzel).
    pub last_caret: HashMap<u64, eframe::egui::Pos2>,
    /// Ersatz für die Server-Suche (Tests).
    #[cfg(test)]
    pub test_resolve: Option<servers::Launch>,
    /// Sprachpaket (#368), im Hintergrund geladen.
    pack: HashMap<u8, Job<std::sync::Arc<lsp::langpack::Pack>>>,
    /// Ordner des Sprachpakets (für Hinweise) und ob es da ist (`None` = noch nicht geladen).
    pub pack_present: Option<(PathBuf, bool)>,
    /// Sprachen mit eigenem Server-Pfad (für „Smart ausgegraut“).
    pub own_langs: HashSet<String>,
    /// Eigene Werkzeug-Definitionen und installierte Compiler (#368), im Hintergrund gelesen.
    tooldefs: HashMap<u8, Job<std::sync::Arc<(Vec<lsp::langtools::OwnTool>, Vec<String>, std::collections::BTreeMap<String, PathBuf>)>>>,
    /// Zusätzlicher Adapter-Server (`paneldeck-ls tools`) je Dokument, wenn eingeschaltete Formatierer/Linter die
    /// Sprache abdecken und der Hauptserver nicht schon paneldeck-ls ist.
    extra: HashMap<u64, DocLsp>,
    /// Start von `paneldeck-ls tools` je Projektwurzel (im Hintergrund gesucht).
    tools_found: HashMap<PathBuf, Job<Option<servers::Launch>>>,
    /// Emmet-Server (#444) je Dokument (nur mit dem Schalter, für Tab-Abkürzungen) und seine Suche je Projektwurzel.
    pub(super) emmet: HashMap<u64, DocLsp>,
    emmet_found: HashMap<PathBuf, Job<Option<servers::Launch>>>,
}

/// Sprachschlüssel des Emmet-Servers in [`lsp::Servers::ensure`] (eigene Absturz-Zählung, unabhängig vom Hauptserver).
const EMMET_KEY: &str = "emmet";

/// Projektwurzel einer Datei: Ordner (Vertrauen, Schlüssel) und unter WSL zusätzlich (Distribution, Linux-Pfad).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Root {
    pub dir: PathBuf,
    pub wsl: Option<(String, String)>,
}

/// Ergebnis der Server-Suche für (Sprache, Wurzel): der Server samt Herkunft und – solange der Ordner keine Antwort
/// hat – ein gefundener Server des Projekts (#397) für die Hinweisleiste.
#[derive(Clone, Debug, Default)]
pub(crate) struct Resolved {
    pub server: Option<(String, servers::Launch, servers::Origin)>,
    pub offer: Option<lsp::project::Found>,
}

/// Hintergrund: Server des Projekts nach der Antwort `answer` des Ordners (#397). Ohne Antwort wird nur gesucht
/// (für die Frage) und nichts davon verwendet; mit „Nein“, eigenem Pfad oder in WSL wird gar nicht gesucht.
/// Liefert (zu verwenden, anzubieten).
pub(crate) fn project_lookup(root: &Path, lang: &str, disabled: &[String], own: bool, wsl: bool, answer: Option<bool>) -> (Option<(String, servers::Launch)>, Option<lsp::project::Found>) {
    if own || wsl || answer == Some(false) {
        return (None, None);
    }
    let Some(f) = lsp::project::find(root, lang, disabled, &servers::system32()) else { return (None, None) };
    match answer {
        Some(true) => (Some((f.id.clone(), f.launch.clone())), None),
        _ => (None, Some(f)),
    }
}

/// Arbeit im Hintergrund mit Ergebnis.
enum Job<T> {
    Pending(std::sync::mpsc::Receiver<T>),
    Done(Instant, T),
    /// Abgelaufen, wird neu ermittelt; bis dahin gilt das alte Ergebnis.
    Renew(std::sync::mpsc::Receiver<T>, T),
}

/// Ergebnis einer Hintergrund-Arbeit holen bzw. sie starten. `ttl` = so lange gilt ein Ergebnis (`None` = bleibt).
/// `None` zurück, solange es zum ersten Mal läuft; ein abgelaufenes Ergebnis gilt weiter, bis das neue da ist (sonst fiele
/// jede Datei bei jedem Ablauf kurz aus dem Smart-Modus, Review 3.13.0).
fn job<K: std::hash::Hash + Eq + Clone, T: Clone + Send + 'static>(map: &mut HashMap<K, Job<T>>, key: &K, now: Instant, ttl: Option<Duration>, start: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let old = match map.get(key) {
        Some(Job::Done(at, v)) if ttl.is_none_or(|t| now.duration_since(*at) < t) => return Some(v.clone()),
        Some(Job::Done(_, v)) => Some(v.clone()),
        Some(j @ (Job::Pending(rx) | Job::Renew(rx, _))) => {
            let old = if let Job::Renew(_, v) = j { Some(v.clone()) } else { None };
            match rx.try_recv() {
                Ok(v) => {
                    map.insert(key.clone(), Job::Done(now, v.clone()));
                    return Some(v);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return old,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => old,
            }
        }
        None => None,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(start());
    });
    map.insert(key.clone(), if let Some(v) = &old { Job::Renew(rx, v.clone()) } else { Job::Pending(rx) });
    old
}

/// Hintergrund: Projektwurzel suchen. Pfade werden vorher bereinigt (`.`/`..` aufgelöst, unter Unix der echte Pfad),
/// damit `C:\vertraut\..\fremd\x.rs` nicht als vertraut gilt. WSL: Markierungen über den UNC-Pfad, nie über die
/// Distribution hinaus; sonst nie über das Benutzerverzeichnis.
pub(crate) fn find_root(file: &Path, lang: &str, home: Option<&Path>) -> Option<Root> {
    let file = lsp::trust::normalize(file);
    let exists = |p: &Path| p.exists();
    if let Some((distro, _)) = crate::wsl::unc_to_linux(&file.to_string_lossy()) {
        let top = PathBuf::from(crate::wsl::linux_to_unc(&distro, "/"));
        let dir = client::project_root(&file, lang, &exists, Some(&top));
        let (_, linux) = crate::wsl::unc_to_linux(&dir.to_string_lossy())?;
        return Some(Root { dir, wsl: Some((distro, linux)) });
    }
    Some(Root { dir: client::project_root(&file, lang, &exists, home), wsl: None })
}

/// Hintergrund: den ersten eingebauten Server im Linux-PATH der Distribution suchen (erst nach dem Vertrauen).
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn wsl_server(distro: &str, root_linux: &str, lang: &str, disabled: &[String]) -> Option<(String, servers::Launch)> {
    servers::known(lang).iter().filter(|k| !disabled.iter().any(|d| d == k.id)).find_map(|k| {
        let prog = crate::wsl::find_program(distro, k.program)?;
        let args = crate::wsl::server_args(distro, root_linux, &prog, k.args)?;
        Some((k.id.to_string(), servers::Launch { program: crate::wsl::exe_path(), args, found: PathBuf::from(&prog), rustup_proxy: false, lsp_root: Some(root_linux.to_string()), raw_tail: None, invalid: None }))
    })
}

impl SmartUi {
    pub fn trust(&mut self, data: &Path) -> &mut Trust {
        self.trust.get_or_insert_with(|| Trust::load(data))
    }

    /// Sprachpaket (im Hintergrund geladen, gilt [`PACK_TTL`]); `None`, solange es lädt.
    pub fn pack_now(&mut self, now: Instant) -> Option<std::sync::Arc<lsp::langpack::Pack>> {
        let p = job(&mut self.pack, &0, now, Some(PACK_TTL), || std::sync::Arc::new(lsp::langpack::Pack::load_default()))?;
        self.pack_present = Some((p.dir.clone(), p.present));
        Some(p)
    }

    /// Sprachpaket beim nächsten Bild neu lesen (Einstellungen: *Paket neu lesen*).
    pub fn reload_pack(&mut self) {
        self.pack.clear();
        self.found.clear();
        self.tooldefs.clear();
        self.tools_found.clear();
        self.emmet_found.clear();
    }

    /// Gefundene installierte Compiler (ISCC, makensis, Au3Check, Tidy) – für die Einstellungen.
    pub fn system_tools_found(&self) -> std::collections::BTreeMap<String, PathBuf> {
        match self.tooldefs.get(&0) {
            Some(Job::Done(_, v) | Job::Renew(_, v)) => v.2.clone(),
            _ => Default::default(),
        }
    }

    /// Fehler der eigenen Werkzeug-Definitionen (für die Einstellungen).
    pub fn tooldef_errors(&self) -> Vec<String> {
        match self.tooldefs.get(&0) {
            Some(Job::Done(_, v) | Job::Renew(_, v)) => v.1.clone(),
            _ => Vec::new(),
        }
    }

    /// Server zum Formatieren eines Dokuments (#368): der Adapter, wenn ein eingeschalteter Formatierer die Sprache
    /// abdeckt, sonst der Hauptserver. Für das Formatieren über LSP (#397) gedacht.
    #[allow(dead_code)]
    pub fn format_server(&self, doc: u64) -> Option<(lsp::Key, String)> {
        self.extra.get(&doc).or_else(|| self.docs.get(&doc)).map(|d| (d.key.clone(), d.uri.clone()))
    }

    /// Smart für eine Sprache nicht wählbar (#368: ohne Sprachpaket, ohne eigenen Pfad und ohne Server im PATH):
    /// Hinweis mit dem genauen Ordner des Pakets.
    pub fn smart_unavailable(&self, lang: &str, ui: crate::state::Lang) -> Option<String> {
        let (dir, present) = self.pack_present.clone()?;
        if present || self.own_langs.contains(lang) || !servers::known(lang).is_empty() {
            return None;
        }
        Some(format!("{} {}", ui.t("Ohne Sprachpaket gibt es für diese Sprache keinen Server. Das Paket gehört in den Ordner", "Without the language pack there is no server for this language. The pack belongs in the folder"), dir.display()))
    }

    /// Text für „kein Server“: mit dem Ordner des Pakets, falls es fehlt.
    pub fn no_server_hint(&self, ui: crate::state::Lang) -> String {
        let base = ui.t("Für diese Sprache gibt es keinen Sprachserver (Sprachpaket, eigener Pfad, PATH – Einstellungen → Editor → Smart-Modus).", "There is no language server for this language (language pack, own path, PATH – Settings → Editor → Smart mode).");
        match &self.pack_present {
            Some((dir, false)) => format!("{base} {} {}", ui.t("Das Sprachpaket fehlt; es gehört in den Ordner", "The language pack is missing; it belongs in the folder"), dir.display()),
            _ => base.to_string(),
        }
    }

    pub fn state_of(&self, doc: u64) -> State {
        self.state.get(&doc).cloned().unwrap_or(State::Off)
    }

    pub fn counts(&self, doc: u64) -> (usize, usize) {
        self.shown.get(&doc).map(|v| (v.iter().filter(|d| d.severity == proto::Severity::Error).count(), v.iter().filter(|d| d.severity == proto::Severity::Warning).count())).unwrap_or((0, 0))
    }

    /// Alle angezeigten Diagnosen (Problemliste): (Dokument, Diagnose).
    pub fn all_problems(&self) -> Vec<(u64, &Shown)> {
        let mut v: Vec<(u64, &Shown)> = self.shown.iter().flat_map(|(d, l)| l.iter().map(move |s| (*d, s))).collect();
        v.sort_by_key(|(d, s)| (s.severity, *d, s.line, s.col));
        v
    }
}

/// Sprachkennung, Pfad und Projektwurzel eines Dokuments für den Smart-Modus (oder warum nicht).
fn wanted(e: &mut DocEntry, prefs: &EditorPrefs, settings: &lsp::SmartSettings) -> Result<(String, PathBuf), State> {
    if e.doc.is_none() || e.mode(prefs) != Mode::Smart {
        return Err(State::Off);
    }
    let Some(path) = e.path.clone() else { return Err(State::Unsupported) };
    if !super::doc::is_wsl_path(&path) && crate::pathfmt::is_remote_unc(&path.to_string_lossy()) {
        return Err(State::Unsupported);
    }
    if e.doc.as_ref().is_some_and(|d| d.len_bytes() as u64 > settings.max_file_bytes()) {
        return Err(State::TooLarge);
    }
    let lang = e.language(prefs).ok_or(State::NoServer)?;
    Ok((lang, path))
}

impl EditorUi {
    /// Je Bild (Hauptdurchgang): Server abfragen, Dokumente öffnen/ändern/schließen, Diagnosen übernehmen, Antworten
    /// der Vervollständigung einsortieren. Liefert, ob bald neu gezeichnet werden soll.
    pub(crate) fn smart_tick(&mut self, prefs: &EditorPrefs, settings: &lsp::SmartSettings, data: &Path) -> bool {
        let now = Instant::now();
        if self.smart.data_dir.as_deref() != Some(data) {
            self.smart.data_dir = Some(data.to_path_buf());
        }
        let mut busy = self.smart.servers.tick();
        busy |= self.smart.servers.settle_inlay(settings, now);
        // Sprachpaket (#368) und Optionen für paneldeck-ls (Sprache, Stilprüfungen, Werkzeuge des Adapters)
        let pack = self.smart.pack_now(now);
        self.smart.own_langs = settings.own_paths.keys().cloned().collect();
        let data2 = data.to_path_buf();
        let defs = job(&mut self.smart.tooldefs, &0, now, Some(PACK_TTL), move || {
            let (own, errs) = lsp::langtools::load_own(&data2);
            let sys = lsp::langtools::SYSTEM_TOOLS.iter().filter_map(|(n, _, _, _)| lsp::langtools::find_system_tool(n, &std::collections::BTreeMap::new()).map(|p| (n.to_string(), p))).collect();
            std::sync::Arc::new((own, errs, sys))
        });
        if let Some(d) = &defs {
            let mut sys = d.2.clone();
            for (k, v) in &settings.langpack.tool_paths {
                if lsp::langtools::SYSTEM_TOOLS.iter().any(|(n, _, _, _)| n == k) {
                    sys.insert(k.clone(), v.clone());
                }
            }
            lsp::langpack::set_ls_options(lsp::langpack::ls_init(settings, pack.as_deref(), crate::state::lang().t("de", "en"), &d.0, &sys));
        }
        let adapter_langs = lsp::langtools::adapter_languages();
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
        let ids: Vec<u64> = self.docs.keys().copied().collect();
        let mut alive: HashSet<u64> = HashSet::new();
        for id in ids {
            let Some(e) = self.docs.get_mut(&id) else { continue };
            self.smart.project_bar.remove(&id);
            let (lang, path) = match wanted(e, prefs, settings) {
                Ok(x) => x,
                Err(s) => {
                    self.smart.state.insert(id, s);
                    continue;
                }
            };
            if self.smart.servers.off.contains(&lang) {
                self.smart.state.insert(id, State::CrashedOff(lang));
                continue;
            }
            let disabled: Vec<String> = settings.disabled.get(&lang).cloned().unwrap_or_default();
            // 1. Projektwurzel im Hintergrund (Plattenzugriffe nie im UI-Thread, auch nicht für Netzlaufwerke).
            let rk = (path.clone(), lang.clone());
            let (p2, l2, h2) = (path.clone(), lang.clone(), home.clone());
            let Some(root_info) = job(&mut self.smart.roots, &rk, now, Some(RESOLVE_TTL), move || find_root(&p2, &l2, h2.as_deref())) else {
                self.smart.state.insert(id, State::Resolving);
                busy = true;
                continue;
            };
            let Some(root_info) = root_info else {
                self.smart.state.insert(id, State::Unsupported);
                continue;
            };
            let root = root_info.dir.clone();
            // 2. Vertrauen (vor jeder Suche nach dem Server).
            if !self.smart.trust.get_or_insert_with(|| Trust::load(data)).trusted(&root) {
                let s = if self.smart.not_now.contains(&root) { State::NotNow(root) } else { State::NeedsTrust(root) };
                self.smart.state.insert(id, s);
                continue;
            }
            // 3. Server im Hintergrund suchen; solange einer für Sprache und Wurzel läuft, nicht neu.
            let running = self.smart.servers.entries.values().any(|e| e.language == lang && e.root == root && e.client.as_ref().is_some_and(|c| !matches!(c.state, client::State::Exited(_))));
            let fk = (lang.clone(), root.clone());
            let ttl = if running { None } else { Some(RESOLVE_TTL) };
            // Gestartet wird nur aus einem frischen Ergebnis (das Programm kann ersetzt oder gelöscht sein).
            let starts = !running && !self.smart.servers.entries.values().any(|e| e.language == lang && e.root == root && e.stopped.is_some());
            #[cfg(test)]
            let test_launch = self.smart.test_resolve.clone();
            let (own, own_args) = (settings.own_paths.get(&lang).cloned(), settings.own_args.get(&lang).cloned().unwrap_or_default());
            let (l3, r3, info3) = (lang.clone(), root.clone(), root_info.clone());
            let Some(pack3) = pack.clone() else {
                self.smart.state.insert(id, State::Resolving);
                busy = true;
                continue;
            };
            let tool_paths = settings.langpack.tool_paths.clone();
            let data3 = data.to_path_buf();
            // Antwort des Ordners zu den Servern des Projekts (#397), nur im Speicher gelesen.
            let answer = self.smart.trust.as_ref().and_then(|t| t.project_answer(&root));
            let Some(found) = job(&mut self.smart.found, &fk, now, ttl, move || {
                // erzeugte Konfigurationen des Regel-Browsers für dieses Projekt (#368)
                lsp::langtools::scan_root(&data3, &r3);
                // Server des Projekts (#397): nie ausgeführt, solange der Nutzer nicht „Verwenden“ gesagt hat.
                let (proj, offer) = project_lookup(&r3, &l3, &disabled, own.is_some(), info3.wsl.is_some(), answer);
                #[cfg(test)]
                let server = {
                    let _ = (&own_args, &pack3, &tool_paths);
                    match proj {
                        Some((pid, l)) => Some((pid, l, servers::Origin::Project)),
                        None => test_launch.map(|l| ("test".to_string(), l, servers::Origin::Path)),
                    }
                };
                #[cfg(not(test))]
                let server = match &info3.wsl {
                    Some((distro, linux)) => wsl_server(distro, linux, &l3, &disabled).map(|(i, l)| (i, l, servers::Origin::Path)),
                    None => {
                        let env = servers::Env::system(Some(&r3));
                        let lookup = move |_: &str, _: &[String]| proj.clone();
                        // Reihenfolge (#368/#397): eigener Pfad > Projekt (wenn erlaubt) > Sprachpaket > PATH
                        servers::resolve_full(&l3, own.as_deref(), &own_args, &disabled, Some(&lookup), Some((&pack3, &tool_paths)), &env)
                    }
                };
                Resolved { server, offer }
            })
            .filter(|f| !starts || f.server.is_none() || !matches!(self.smart.found.get(&fk), Some(Job::Renew(..)))) else {
                self.smart.state.insert(id, State::Resolving);
                busy = true;
                continue;
            };
            // Ergebnis aus der Zeit vor einer geänderten Antwort: ein Server des Projekts nur mit „Verwenden“.
            let answer_now = self.smart.trust.as_ref().and_then(|t| t.project_answer(&root));
            if found.server.as_ref().is_some_and(|s| s.2 == servers::Origin::Project) && answer_now != Some(true) {
                self.smart.found.remove(&fk);
                self.smart.state.insert(id, State::Resolving);
                busy = true;
                continue;
            }
            if let Some(o) = found.offer.clone()
                && answer_now.is_none()
                && !self.smart.project_later.contains(&root)
            {
                self.smart.project_bar.insert(id, (root.clone(), o));
            }
            let found = found.server.map(|(i, l, _)| (i, l));
            let uri_path = match &root_info.wsl {
                Some(_) => crate::wsl::unc_to_linux(&lsp::trust::normalize(&path).to_string_lossy()).map(|(_, l)| l).unwrap_or_default(),
                None => lsp::trust::normalize(&path).to_string_lossy().to_string(),
            };
            let r = self.smart.servers.ensure(&lang, &root, settings, &|_| found.clone());
            let key = match r {
                lsp::Ensure::CrashedOff => {
                    self.smart.state.insert(id, State::CrashedOff(lang));
                    continue;
                }
                lsp::Ensure::Running(k) => k,
                lsp::Ensure::NoServer => {
                    self.smart.state.insert(id, State::NoServer);
                    continue;
                }
                lsp::Ensure::Stopped(w) | lsp::Ensure::Failed(w) => {
                    self.smart.state.insert(id, State::Stopped(w));
                    continue;
                }
            };
            self.smart.state.insert(id, State::Running(key.clone()));
            alive.insert(id);
            // Adapter-Server für eingeschaltete Formatierer/Linter (nicht in WSL, nicht doppelt bei paneldeck-ls)
            if adapter_langs.contains(&lang) && key.0 != servers::PANELDECK_LS && root_info.wsl.is_none() {
                let (pack4, tp4, r4) = (pack.clone(), settings.langpack.tool_paths.clone(), root.clone());
                #[cfg(test)]
                let test4 = self.smart.test_resolve.clone();
                if let Some(Some(tl)) = job(&mut self.smart.tools_found, &root, now, Some(RESOLVE_TTL), move || {
                    #[cfg(test)]
                    {
                        let _ = (&pack4, &tp4, &r4);
                        test4
                    }
                    #[cfg(not(test))]
                    {
                        let env = servers::Env::system(Some(&r4));
                        servers::tools_server(pack4.as_deref().map(|p| (p, &tp4)), &env)
                    }
                }) && let lsp::Ensure::Running(tk) = self.smart.servers.ensure(&format!("tools:{lang}"), &root, settings, &|_| Some((servers::PANELDECK_LS_TOOLS.to_string(), tl.clone())))
                    && let Some(e) = self.docs.get(&id)
                    && let Some(doc) = e.doc.as_ref()
                {
                    let rev = doc.revision();
                    let uri = proto::path_to_uri(&uri_path);
                    let cur = self.smart.extra.get(&id).map(|x| (x.key.clone(), x.sent_rev));
                    if let Some(c) = self.smart.servers.client(&tk) {
                        match cur {
                            // nach einem Neustart unter demselben Schlüssel: neu öffnen (unten)
                            Some((k, r)) if k == tk && c.version(&uri).is_some() => {
                                if r != rev {
                                    c.change(&uri, &doc.text());
                                    if let Some(x) = self.smart.extra.get_mut(&id) {
                                        x.sent_rev = rev;
                                        x.edited_at = now;
                                    }
                                }
                            }
                            _ => {
                                c.open(&uri, &lang, &doc.text());
                                let encoding = c.caps.encoding;
                                self.smart.extra.insert(id, DocLsp { key: tk.clone(), uri, sent_rev: rev, edited_at: now - settings.typing_pause(), encoding });
                            }
                        }
                    }
                }
            } else if let Some(old) = self.smart.extra.remove(&id)
                && let Some(c) = self.smart.servers.client(&old.key)
            {
                c.close(&old.uri);
            }
            // Emmet (#444): zusätzlicher Server nur für Tab-Abkürzungen (nie Vervollständigung, nie Diagnosen), nur mit dem
            // Schalter, für die beschlossenen Sprachen und nicht in WSL.
            let emmet_lang = servers::emmet_language(&lang).filter(|_| settings.emmet && root_info.wsl.is_none());
            if let Some(elang) = emmet_lang {
                let (pack5, tp5, r5) = (pack.clone(), settings.langpack.tool_paths.clone(), root.clone());
                #[cfg(test)]
                let test5 = self.smart.test_resolve.clone();
                let found5 = job(&mut self.smart.emmet_found, &root, now, Some(RESOLVE_TTL), move || {
                    #[cfg(test)]
                    {
                        let _ = (&pack5, &tp5, &r5);
                        test5
                    }
                    #[cfg(not(test))]
                    {
                        let env = servers::Env::system(Some(&r5));
                        servers::emmet_server(pack5.as_deref().map(|p| (p, &tp5)), &env)
                    }
                });
                if let Some(Some(el)) = found5
                    && let lsp::Ensure::Running(ek) = self.smart.servers.ensure(EMMET_KEY, &root, settings, &|_| Some((servers::EMMET.to_string(), el.clone())))
                    && let Some(e) = self.docs.get(&id)
                    && let Some(doc) = e.doc.as_ref()
                {
                    let rev = doc.revision();
                    let uri = proto::path_to_uri(&uri_path);
                    let cur = self.smart.emmet.get(&id).map(|x| (x.key.clone(), x.sent_rev));
                    if let Some(c) = self.smart.servers.client(&ek) {
                        if c.version(&uri).is_none() {
                            // (neu) geöffnet, auch nach einem Neustart des Servers
                            c.open(&uri, elang, &doc.text());
                            let encoding = c.caps.encoding;
                            self.smart.emmet.insert(id, DocLsp { key: ek.clone(), uri, sent_rev: rev, edited_at: now, encoding });
                        } else if cur.is_some_and(|(k, r)| k == ek && r != rev) {
                            c.change(&uri, &doc.text());
                            if let Some(x) = self.smart.emmet.get_mut(&id) {
                                x.sent_rev = rev;
                                x.edited_at = now;
                            }
                        }
                    }
                }
            } else if let Some(old) = self.smart.emmet.remove(&id)
                && let Some(c) = self.smart.servers.client(&old.key)
            {
                c.close(&old.uri);
            }
            let Some(e) = self.docs.get(&id) else { continue };
            let Some(doc) = e.doc.as_ref() else { continue };
            let rev = doc.revision();
            let uri = proto::path_to_uri(&uri_path);
            let Some(c) = self.smart.servers.client(&key) else { continue };
            let entry = self.smart.docs.get(&id);
            // Auch nach einem Neustart unter demselben Schlüssel (von Hand, Absturz, Inlay-Schalter): der neue Server kennt
            // das Dokument noch nicht.
            if entry.is_none_or(|d| d.key != key) || c.version(&uri).is_none() {
                if let Some(old) = self.smart.docs.remove(&id)
                    && let Some(oc) = self.smart.servers.client(&old.key)
                {
                    oc.close(&old.uri);
                }
                let Some(c) = self.smart.servers.client(&key) else { continue };
                c.open(&uri, &lang, &doc.text());
                let encoding = c.caps.encoding;
                self.smart.docs.insert(id, DocLsp { key: key.clone(), uri, sent_rev: rev, edited_at: now - settings.typing_pause(), encoding });
            } else if entry.is_some_and(|d| d.sent_rev != rev) {
                c.change(&uri, &doc.text());
                if let Some(d) = self.smart.docs.get_mut(&id) {
                    d.sent_rev = rev;
                    d.edited_at = now;
                    d.encoding = c.caps.encoding;
                }
                // Veraltete Diagnosen fallen weg, bis der Server zum neuen Stand meldet.
                self.smart.shown.remove(&id);
            }
        }
        // Server ohne offenes Dokument enden nach der Leerlaufzeit.
        self.smart.servers.end_idle(settings.idle());
        // Dokumente, die nicht mehr im Smart-Modus laufen (geschlossen, anderer Modus): beim Server schließen.
        let gone_extra: Vec<u64> = self.smart.extra.keys().filter(|d| !alive.contains(d)).copied().collect();
        for id in gone_extra {
            if let Some(old) = self.smart.extra.remove(&id)
                && let Some(c) = self.smart.servers.client(&old.key)
            {
                c.close(&old.uri);
            }
        }
        let gone_emmet: Vec<u64> = self.smart.emmet.keys().filter(|d| !alive.contains(d)).copied().collect();
        for id in gone_emmet {
            if let Some(old) = self.smart.emmet.remove(&id)
                && let Some(c) = self.smart.servers.client(&old.key)
            {
                c.close(&old.uri);
            }
        }
        let gone: Vec<u64> = self.smart.docs.keys().filter(|d| !alive.contains(d)).copied().collect();
        for id in gone {
            if let Some(old) = self.smart.docs.remove(&id)
                && let Some(c) = self.smart.servers.client(&old.key)
            {
                c.close(&old.uri);
            }
            self.smart.shown.remove(&id);
        }
        self.smart.state.retain(|id, _| self.docs.contains_key(id));
        self.smart.project_bar.retain(|id, _| self.docs.contains_key(id));
        // Diagnosen übernehmen (nach der Pause, nur zum aktuellen Stand).
        let ids: Vec<u64> = self.smart.docs.keys().copied().collect();
        for id in ids {
            let (key, uri, edited_at, enc) = {
                let d = &self.smart.docs[&id];
                (d.key.clone(), d.uri.clone(), d.edited_at, d.encoding)
            };
            if now.duration_since(edited_at) < settings.typing_pause() {
                busy = true;
                continue;
            }
            let Some(c) = self.smart.servers.client(&key) else { continue };
            let cur = c.version(&uri);
            let main = c.diagnostics.get(&uri).cloned();
            // Funde des Adapter-Servers (#368) kommen dazu
            let extra = self.smart.extra.get(&id).map(|x| (x.key.clone(), x.uri.clone(), x.encoding));
            let extra_fd = extra.and_then(|(k, u, e)| {
                let c = self.smart.servers.client(&k)?;
                let v = c.version(&u);
                c.diagnostics.get(&u).filter(|fd| fd.version.is_none_or(|x| Some(x) == v)).cloned().map(|fd| (fd, e))
            });
            if main.is_none() && extra_fd.is_none() {
                self.smart.shown.remove(&id);
                continue;
            }
            if main.as_ref().is_some_and(|fd| fd.version.is_some_and(|v| Some(v) != cur)) {
                continue;
            }
            let Some(doc) = self.docs.get(&id).and_then(|e| e.doc.as_ref()) else { continue };
            let mut list = main.map(|fd| to_shown(doc, &fd.items, enc)).unwrap_or_default();
            if let Some((fd, e)) = extra_fd {
                list.extend(to_shown(doc, &fd.items, e));
            }
            self.smart.shown.insert(id, list);
        }
        // Antworten der Vervollständigung
        let mut replies: Vec<client::Reply> = self.smart.servers.take_lost();
        for e in self.smart.servers.entries.values_mut() {
            if let Some(c) = e.client.as_mut() {
                replies.extend(c.take_replies());
            }
        }
        for r in replies {
            if self.nav_reply(&r) || self.symbols_reply(&r) || self.select_reply(&r) || self.info_reply(&r) || self.edit_reply(&r) || self.outline_reply(&r) || self.extra_reply(&r) || self.view_reply(&r, now) || self.hier_reply(&r) {
                continue;
            }
            match r {
                client::Reply::Completions { ticket, items, incomplete } => {
                    if let Some(p) = self.smart.popup.as_mut()
                        && p.ticket == ticket
                    {
                        p.incomplete = incomplete;
                        p.items = items;
                        // Neue Liste: Indizes der laufenden Auflösung gelten nicht mehr (#432).
                        p.resolving = None;
                        p.marked = None;
                        p.waiting = false;
                        self.smart_refilter();
                    }
                }
                client::Reply::CompletionResolved { ticket, item } => self.completion_resolved(ticket, Some(&item)),
                client::Reply::Failed { ticket, .. } => {
                    if self.smart.popup.as_ref().is_some_and(|p| p.ticket == ticket) {
                        self.smart.popup = None;
                    }
                    self.completion_resolved(ticket, None);
                }
                // #397: Hover, Gehe zu, Umbenennen … – die Oberfläche folgt (Protokoll-Schicht schon in `crate::lsp`).
                client::Reply::Feature { .. } => {}
            }
        }
        busy |= self.completion_resolve_tick(now);
        busy |= self.nav_tick();
        busy |= self.symbols_tick(now);
        busy |= self.outline_tick(now, settings);
        // MCP-Läufe (#397) nach dem Einsortieren der Antworten: abgebrochene Anfragen erkennen.
        busy |= self.agent_tick();
        busy |= self.edit_tick(prefs, now);
        busy |= self.extra_tick(settings, now);
        busy |= self.view_tick(prefs, settings, now);
        busy |= self.hier_tick();
        self.signature_tick();
        busy |= self.smart.info.hover.as_ref().is_some_and(|h| h.waiting) || self.smart.info.sig.is_some();
        // Von selbst fragen, wenn die Pause um ist
        if let Some((doc, g, due)) = self.smart.auto {
            if now >= due {
                self.smart.auto = None;
                self.smart_complete(doc, g, None);
            } else {
                busy = true;
            }
        }
        busy || self.smart.popup.as_ref().is_some_and(|p| p.waiting)
    }

    /// Ordner vertrauen und speichern; der Smart-Modus startet im nächsten Bild.
    pub(crate) fn smart_trust(&mut self, folder: &Path, data: &Path) -> Result<(), String> {
        Trust::check_folder(folder).map_err(str::to_string)?;
        let t = self.smart.trust(data);
        t.add(folder);
        t.save(data).map_err(|e| e.to_string())?;
        self.smart.not_now.remove(folder);
        Ok(())
    }

    /// Nach dem Speichern: `didSave` an den Server des Dokuments.
    pub(crate) fn smart_saved(&mut self, doc: u64) {
        let Some(d) = self.smart.docs.get(&doc) else { return };
        let (key, uri) = (d.key.clone(), d.uri.clone());
        let text = self.docs.get(&doc).and_then(|e| e.text()).unwrap_or_default();
        if let Some(c) = self.smart.servers.client(&key) {
            c.saved(&uri, &text);
        }
        // teure Analysen des Adapters laufen beim Speichern (#368)
        if let Some(x) = self.smart.extra.get(&doc) {
            let (k, u) = (x.key.clone(), x.uri.clone());
            if let Some(c) = self.smart.servers.client(&k) {
                c.saved(&u, &text);
            }
        }
    }

    /// *Erneut versuchen* nach der Absturz-Regel: Smart für die Sprache wieder an.
    pub(crate) fn smart_retry(&mut self, lang: &str) {
        self.smart.servers.retry(lang);
        if let Some(k) = self.smart.servers.key_of_language(lang) {
            self.smart.servers.restart(&k);
        }
    }

    /// *Protokoll zeigen*: Fenster „Language Server“ mit dem Server der Sprache.
    pub(crate) fn smart_show_log(&mut self, lang: &str) {
        self.smart.window_sel = self.smart.servers.key_of_language(lang);
        self.smart.window_open = true;
    }

    /// Vertrauen entziehen: die Server dort enden sofort; die Antworten zu Servern des Projekts darunter fallen weg.
    pub(crate) fn smart_revoke(&mut self, folder: &Path, data: &Path) -> Result<(), String> {
        let t = self.smart.trust(data);
        t.remove(folder);
        t.save(data).map_err(|e| e.to_string())?;
        let t = self.smart.trust.clone().unwrap_or_default();
        self.smart.servers.stop_under(folder, &t);
        self.smart_project_reset(folder, false);
        Ok(())
    }

    /// Antwort auf „Projektversion verwenden?“ (#397) für die Projektwurzel `root` merken (`trust.json`). „Verwenden“
    /// beendet die Server dort, damit im nächsten Bild der des Projekts startet.
    pub(crate) fn smart_project_answer(&mut self, root: &Path, allow: bool, data: &Path) -> Result<(), String> {
        let t = self.smart.trust(data);
        let before = t.project_answer(root);
        if !t.set_project(root, allow) {
            return Err(crate::state::t("Der Ordner ist nicht (mehr) vertraut.", "The folder is not trusted (any more).").to_string());
        }
        t.save(data).map_err(|e| e.to_string())?;
        self.smart_project_reset(root, allow || before == Some(true));
        Ok(())
    }

    /// Antwort vergessen (Einstellungen: *Entziehen*): laufende Server des Projekts enden sofort, die nächste Suche
    /// nimmt wieder Sprachpaket bzw. PATH, und die Hinweisleiste fragt erneut.
    pub(crate) fn smart_project_forget(&mut self, root: &Path, data: &Path) -> Result<(), String> {
        let t = self.smart.trust(data);
        let before = t.project_answer(root);
        if t.forget_project(root) {
            t.save(data).map_err(|e| e.to_string())?;
        }
        self.smart_project_reset(root, before == Some(true));
        Ok(())
    }

    /// Nach einer geänderten Antwort bzw. entzogenem Vertrauen: gesuchte Server unter `folder` neu suchen, Leisten weg,
    /// mit `stop` die Server dort beenden.
    fn smart_project_reset(&mut self, folder: &Path, stop: bool) {
        self.smart.found.retain(|(_, r), _| !lsp::trust::within(folder, r));
        self.smart.project_bar.retain(|_, (r, _)| !lsp::trust::within(folder, r));
        self.smart.project_later.retain(|r| !lsp::trust::within(folder, r));
        if stop {
            self.smart.servers.stop_in(folder);
        }
    }

    /// Cursor (Zeile, Spalte in der Kodierung des Servers) und Adresse eines Dokuments der Gruppe `g`.
    pub(super) fn smart_pos(&mut self, doc: u64, g: u64) -> Option<(lsp::Key, String, proto::Pos, usize)> {
        let d = self.smart.docs.get(&doc)?;
        let (key, uri, enc) = (d.key.clone(), d.uri.clone(), d.encoding);
        let idx = self.panes.groups.get(&g)?.active;
        let (Some(view), Some(e)) = self.view_doc_mut(g, idx) else { return None };
        let docm = e.doc.as_ref()?;
        let mut sels = view.sels.clone()?;
        docm.sync(&mut sels);
        let head = sels.primary().head.min(docm.len_chars());
        let lc = crate::editor::text::pos_to_linecol(docm.rope(), head);
        let line = docm.line_string(lc.line);
        let line = line.trim_end_matches(['\n', '\r']);
        Some((key, uri, proto::Pos { line: lc.line as u32, character: enc.column_of(line, lc.col) }, head))
    }

    /// Neues Ticket für eine Anfrage (Vervollständigen und #397 teilen die Zählung).
    pub(super) fn smart_ticket(&mut self) -> u64 {
        self.smart.ticket += 1;
        self.smart.ticket
    }

    /// Server, Adresse und LSP-Position des Zeichens `c` eines Dokuments im Smart-Modus.
    pub(super) fn smart_lsp_pos(&self, doc: u64, c: usize) -> Option<(lsp::Key, String, proto::Pos)> {
        let d = self.smart.docs.get(&doc)?;
        let docm = self.docs.get(&doc)?.doc.as_ref()?;
        let c = c.min(docm.len_chars());
        let lc = crate::editor::text::pos_to_linecol(docm.rope(), c);
        let line = docm.line_string(lc.line);
        let line = line.trim_end_matches(['\n', '\r']);
        Some((d.key.clone(), d.uri.clone(), proto::Pos { line: lc.line as u32, character: d.encoding.column_of(line, lc.col) }))
    }

    /// Auslösezeichen der Signaturhilfe des Servers eines Dokuments: (öffnen, neu fragen).
    pub(super) fn smart_signature_triggers(&self, doc: u64) -> (Vec<char>, Vec<char>) {
        let caps = self.smart.docs.get(&doc).and_then(|x| self.smart.servers.entries.get(&x.key)).and_then(|en| en.client.as_ref()).map(|c| &c.caps);
        let chars = |v: &Vec<String>| v.iter().filter_map(|t| t.chars().next()).collect::<Vec<char>>();
        caps.filter(|c| c.signature_help).map(|c| (chars(&c.signature_triggers), chars(&c.signature_retriggers))).unwrap_or_default()
    }

    /// Kodierung der Spalten des Servers eines Dokuments im Smart-Modus.
    pub(super) fn smart_doc_encoding(&self, doc: u64) -> Option<proto::Encoding> {
        self.smart.docs.get(&doc).map(|d| d.encoding)
    }

    /// Server, Adresse, Kodierung und zuletzt an den Server gesendeter Stand (`revision`) eines Dokuments im
    /// Smart-Modus (#397).
    pub(super) fn smart_doc_info(&self, doc: u64) -> Option<(lsp::Key, String, proto::Encoding, u64)> {
        self.smart.docs.get(&doc).map(|d| (d.key.clone(), d.uri.clone(), d.encoding, d.sent_rev))
    }

    /// Zeitpunkt der letzten Änderung, die an den Server ging (Tipp-Pause der Gliederung, #397).
    pub(super) fn smart_edited_at(&self, doc: u64) -> Option<Instant> {
        self.smart.docs.get(&doc).map(|d| d.edited_at)
    }

    /// Dokument, das beim Server `key` unter `uri` offen ist (#397: Ziele einer Bearbeitung).
    pub(super) fn smart_doc_by_uri(&self, key: &lsp::Key, uri: &str) -> Option<u64> {
        self.smart.docs.iter().find(|(_, d)| d.key == *key && d.uri == uri).map(|(id, _)| *id)
    }

    /// Den Text eines Dokuments sofort an seinen Server senden, falls der noch einen älteren Stand hat (vor Anfragen
    /// außerhalb des Bildtakts: Formatieren beim Speichern, später MCP). Liefert Server, Adresse und Kodierung.
    pub(crate) fn smart_sync(&mut self, doc: u64) -> Option<(lsp::Key, String, proto::Encoding)> {
        let (key, uri, sent) = self.smart.docs.get(&doc).map(|d| (d.key.clone(), d.uri.clone(), d.sent_rev))?;
        let (rev, text) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| (d.revision(), d.text()))?;
        let c = self.smart.servers.client(&key)?;
        if sent != rev {
            c.change(&uri, &text)?;
            let enc = c.caps.encoding;
            if let Some(d) = self.smart.docs.get_mut(&doc) {
                d.sent_rev = rev;
                d.edited_at = Instant::now();
                d.encoding = enc;
            }
            self.smart.shown.remove(&doc);
        }
        let enc = self.smart.docs.get(&doc).map(|d| d.encoding)?;
        Some((key, uri, enc))
    }

    /// Vervollständigung anfragen (Strg+Leertaste bzw. nach Auslösezeichen/Pause). `trigger` = Auslösezeichen.
    pub(crate) fn smart_complete(&mut self, doc: u64, g: u64, trigger: Option<char>) {
        // Den getippten Stand zuerst senden: sonst fragt die Anfrage den Server nach einer Stelle im alten Text.
        self.smart_sync(doc);
        let Some((key, uri, pos, head)) = self.smart_pos(doc, g) else { return };
        let at = (self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| d.revision()).unwrap_or(0), head);
        let start = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| word_start(d, head)).unwrap_or(head);
        // Schon getippter Wortanfang: bestimmt bei langen Listen, was bleibt (#430).
        let typed = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).filter(|_| start < head).map(|d| d.slice_string(start..head.min(d.len_chars()))).unwrap_or_default();
        self.smart.ticket += 1;
        let ticket = self.smart.ticket;
        let Some(c) = self.smart.servers.client(&key) else { return };
        c.cancel_completions();
        if c.complete(&uri, pos, trigger, ticket, COMPLETION_MAX, &typed) {
            let items = self.smart.popup.as_ref().filter(|p| p.doc == doc && p.start == start).map(|p| p.items.clone()).unwrap_or_default();
            let rect = self.smart.popup.as_ref().filter(|p| p.doc == doc && p.group == g).and_then(|p| p.rect);
            self.smart.popup = Some(Popup { doc, group: g, start, items, shown: Vec::new(), selected: 0, ticket, waiting: true, incomplete: false, at, rect, marked: None, resolving: None });
            self.smart_refilter();
        }
    }

    /// Popup der Vervollständigung schließen und eine fällige Anfrage verwerfen.
    pub(crate) fn smart_close_completion(&mut self) {
        self.smart.popup = None;
        self.smart.auto = None;
    }

    /// Stand des Dokuments und Cursor der aktiven Ansicht der Gruppe `g`, wenn dort `doc` offen ist.
    fn completion_cursor(&self, doc: u64, g: u64) -> Option<(u64, usize)> {
        let t = self.panes.groups.get(&g)?.active_tab()?;
        if t.doc != doc || t.diff.is_some() {
            return None;
        }
        let d = self.docs.get(&doc)?.doc.as_ref()?;
        let mut sels = t.view.sels.clone()?;
        d.sync(&mut sels);
        let p = sels.primary();
        p.is_empty().then_some((d.revision(), p.head.min(d.len_chars())))
    }

    /// Je Bild (Klicktest 3.5.0): Popup schließen bei anderem Reiter, Cursor bzw. Text ohne Tippen geändert (Klick,
    /// Pfeile, Rückgängig, Server, Agent), Auswahl, Verlust des Fokus (`focused` = Gruppe mit dem Textfokus; außer die
    /// Maus steht über dem Popup) und sobald eine andere Aktion läuft (Umbenennen, Quick-Fix, Vorschau, Gliederung).
    pub(crate) fn smart_completion_guard(&mut self, focused: Option<u64>, pointer: Option<egui::Pos2>) {
        if let Some((doc, g, _)) = self.smart.auto
            && (focused != Some(g) || self.completion_cursor(doc, g).is_none())
        {
            self.smart.auto = None;
        }
        let Some(p) = self.smart.popup.as_ref() else { return };
        let on_popup = pointer.zip(p.rect).is_some_and(|(q, r)| r.expand(4.0).contains(q));
        let other = self.smart.edit.rename.is_some() || self.smart.edit.fixes.as_ref().is_some_and(|f| f.menu) || self.smart.edit.preview.is_some() || self.smart.nav.peek.is_some() || self.smart.outline.jump.is_some();
        let keep = !other && (focused == Some(p.group) || on_popup) && self.completion_cursor(p.doc, p.group) == Some(p.at);
        if !keep {
            self.smart_close_completion();
        }
    }

    /// Nach einer Eingabe im Textfeld: Popup filtern bzw. schließen, Auslösezeichen und zwei Wortzeichen erkennen.
    pub(crate) fn smart_after_edit(&mut self, doc: u64, g: u64, auto: bool) {
        if !matches!(self.smart.state_of(doc), State::Running(_)) {
            self.smart.popup = None;
            return;
        }
        let Some(e) = self.docs.get(&doc) else { return };
        let Some(d) = e.doc.as_ref() else { return };
        let Some(view) = self.panes.groups.get(&g).and_then(|grp| grp.active_tab()).map(|t| &t.view) else { return };
        let Some(mut sels) = view.sels.clone() else { return };
        d.sync(&mut sels);
        let head = sels.primary().head.min(d.len_chars());
        let prev = (head > 0).then(|| d.char_at(head - 1)).flatten();
        let triggers: Vec<char> = self.smart.docs.get(&doc).and_then(|x| self.smart.servers.entries.get(&x.key)).and_then(|en| en.client.as_ref()).map(|c| c.caps.triggers.iter().filter_map(|t| t.chars().next()).collect()).unwrap_or_default();
        if let Some(c) = prev
            && triggers.contains(&c)
        {
            self.smart_complete(doc, g, Some(c));
            return;
        }
        let ws = word_start(d, head);
        if let Some(p) = self.smart.popup.as_ref()
            && p.doc == doc
        {
            if head < p.start || ws != p.start || prev.is_none_or(|c| !crate::editor::text::is_word_char(c)) && head != p.start {
                self.smart.popup = None;
            } else if p.incomplete && !p.waiting {
                // Unvollständige Liste: mit dem längeren Wort neu fragen (das Popup bleibt bis zur Antwort).
                self.smart_complete(doc, g, None);
                return;
            } else {
                let rev = d.revision();
                if let Some(p) = self.smart.popup.as_mut() {
                    p.at = (rev, head);
                }
                self.smart_refilter();
                return;
            }
        }
        if auto && head >= ws + 2 && prev.is_some_and(crate::editor::text::is_word_char) {
            self.smart.auto = Some((doc, g, Instant::now() + AUTO_PAUSE));
        }
    }

    /// Popup nach dem getippten Wortanfang filtern (unscharf: erst Anfang, dann Teilfolge).
    pub(crate) fn smart_refilter(&mut self) {
        let Some(p) = self.smart.popup.as_ref() else { return };
        let typed = self.docs.get(&p.doc).and_then(|e| e.doc.as_ref()).map(|d| {
            let idx = self.panes.groups.get(&p.group).map(|g| g.active).unwrap_or(0);
            let head = self.panes.groups.get(&p.group).and_then(|g| g.tabs.get(idx)).and_then(|t| t.view.sels.clone()).map(|mut s| {
                d.sync(&mut s);
                s.primary().head
            });
            head.filter(|h| *h >= p.start).map(|h| d.slice_string(p.start..h.min(d.len_chars()))).unwrap_or_default()
        });
        let typed = typed.unwrap_or_default();
        let p = self.smart.popup.as_mut().expect("Popup");
        p.shown = filter(&p.items, &typed);
        p.selected = p.shown.iter().position(|i| p.items[*i].preselect).unwrap_or(0);
        if !p.waiting && p.shown.is_empty() {
            self.smart.popup = None;
        }
    }

    /// Auswahl im Popup bewegen.
    pub(crate) fn smart_popup_move(&mut self, down: bool) {
        if let Some(p) = self.smart.popup.as_mut()
            && !p.shown.is_empty()
        {
            let n = p.shown.len();
            p.selected = if down { (p.selected + 1) % n } else { (p.selected + n - 1) % n };
        }
    }

    /// Gewählten Vorschlag übernehmen (ein Rückgängig-Schritt; Snippets mit Tab-Stopps). Ist er noch nicht aufgelöst
    /// (#432), folgen seine Zusatzänderungen (Auto-Import) mit der Antwort des Servers als eigener Schritt.
    pub(crate) fn smart_accept(&mut self) -> bool {
        let Some(p) = self.smart.popup.take() else { return false };
        let Some(&i) = p.shown.get(p.selected) else { return false };
        let item = p.items[i].clone();
        let enc = self.smart.docs.get(&p.doc).map(|d| d.encoding).unwrap_or_default();
        let can_resolve = item.needs_resolve() && self.smart_can_resolve(p.doc);
        // Auflösung noch offen: die laufende Anfrage weiterverwenden, sonst neu fragen.
        let late_ticket = match p.resolving {
            _ if !can_resolve => None,
            Some((t, idx)) if idx == i => Some(t),
            _ => self.completion_resolve_send(p.doc, &item),
        };
        self.smart_apply_item(p.doc, p.group, p.start, &item, enc, None, late_ticket)
    }

    /// Einen Vorschlag im aktiven Reiter der Gruppe `group` anwenden (ein Rückgängig-Schritt; Snippets mit Tab-Stopps).
    /// `exact` = Bereich und Text, die statt der des Vorschlags gelten (Emmet, #444: Bereich genau die Abkürzung, Text
    /// an die Einrückung angepasst). `late_ticket` = laufende Auflösung, deren Zusatzänderungen nachgereicht werden (#432).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn smart_apply_item(&mut self, doc_id: u64, group: u64, start: usize, item: &proto::Completion, enc: proto::Encoding, exact: Option<(Range<usize>, String)>, late_ticket: Option<u64>) -> bool {
        let Some(idx) = self.panes.groups.get(&group).map(|g| g.active) else { return false };
        let (Some(view), Some(e)) = self.view_doc_mut(group, idx) else { return false };
        let Some(doc) = e.doc.as_mut() else { return false };
        view.sync(doc);
        let Some(sels) = view.sels.as_mut() else { return false };
        let head = sels.primary().head.min(doc.len_chars());
        let (range, raw) = match (exact, &item.text_edit) {
            (Some(x), _) => x,
            // Bereich des Servers nur in der Zeile des Cursors und mit Anfang vor ihm – sonst ab dem Wortanfang.
            (None, Some((span, text))) => (accept_range(doc, Some(span_to_chars(doc, *span, enc)), head, start), text.clone()),
            (None, None) => (accept_range(doc, None, head, start), item.insert.clone()),
        };
        let (text, stops) = if item.snippet { expand_snippet(&raw) } else { (raw.clone(), Vec::new()) };
        let mut edits = vec![TextEdit::new(range.clone(), text.clone())];
        for (span, t) in &item.additional {
            let r = span_to_chars(doc, *span, enc);
            if r.end <= range.start || r.start >= range.end {
                edits.push(TextEdit::new(r, t.clone()));
            }
        }
        edits.sort_by_key(|t| t.range.start);
        // Vor dem Hauptbereich eingefügte Zusatztexte verschieben ihn.
        let shift: isize = edits.iter().filter(|t| t.range.end <= range.start && t.range != range).map(|t| t.text.chars().count() as isize - t.range.len() as isize).sum();
        // Anfang des ersetzten Bereichs als Position des Servers (für die nachgereichten Zusatzänderungen).
        let before = char_to_lsp(doc, range.start, enc);
        doc.break_undo_group();
        let ok = doc.apply_edits(&mut sels.clone(), edits, EditOrigin::User).unwrap_or(false);
        doc.break_undo_group();
        if !ok {
            return false;
        }
        let base = (range.start as isize + shift) as usize;
        let len = text.chars().count();
        let rev = doc.revision();
        let mk = |r: Range<usize>| {
            let mut s = Selections::single(Selection::new(base + r.start, base + r.end));
            s.rev = Some(rev);
            s
        };
        let mut snippet = None;
        match stops.split_first() {
            Some((first, rest)) => {
                *sels = mk(first.clone());
                if !rest.is_empty() {
                    snippet = Some(Snippet { doc: doc_id, group, stops: rest.iter().cloned().map(mk).collect() });
                }
            }
            None => *sels = mk(len..len),
        }
        view.reveal = true;
        e.on_user_edit();
        self.smart.snippet = snippet;
        self.smart.late = late_ticket.map(|ticket| LateResolve { doc: doc_id, group, ticket, rev, before, at: Instant::now() });
        // Editor-Befehle des Vorschlags (CSS: nach `color: ` gleich die Werte vorschlagen).
        match item.command.as_deref() {
            Some("editor.action.triggerSuggest") => self.smart_complete(doc_id, group, None),
            Some("editor.action.triggerParameterHints") => {
                self.signature_request(doc_id, group, None, false);
            }
            _ => {}
        }
        true
    }

    /// Kann der Server dieses Dokuments Vorschläge auflösen (`completionItem/resolve`, #432)?
    fn smart_can_resolve(&self, doc: u64) -> bool {
        self.smart.docs.get(&doc).and_then(|x| self.smart.servers.entries.get(&x.key)).and_then(|en| en.client.as_ref()).is_some_and(|c| c.caps.completion_resolve && c.state == client::State::Ready)
    }

    /// `completionItem/resolve` für `item` senden; liefert das Ticket.
    fn completion_resolve_send(&mut self, doc: u64, item: &proto::Completion) -> Option<u64> {
        let raw = item.raw.clone()?;
        let key = self.smart.docs.get(&doc)?.key.clone();
        let ticket = self.smart_ticket();
        let c = self.smart.servers.client(&key)?;
        c.resolve_completion(&raw, ticket).then_some(ticket)
    }

    /// Je Bild (#432): den markierten Eintrag nach einer kurzen Pause auflösen lassen; eine zu lange ausstehende
    /// nachgereichte Auflösung verwerfen. Liefert, ob noch etwas aussteht (neu zeichnen).
    fn completion_resolve_tick(&mut self, now: Instant) -> bool {
        if self.smart.late.as_ref().is_some_and(|l| now.duration_since(l.at) > LATE_RESOLVE_MAX) {
            self.smart.late = None;
        }
        let busy = self.smart.late.is_some();
        let Some(p) = self.smart.popup.as_mut() else { return busy };
        if p.waiting {
            return busy;
        }
        let Some(&i) = p.shown.get(p.selected) else { return busy };
        match p.marked {
            Some((m, _)) if m == i => {}
            _ => p.marked = Some((i, now)),
        }
        let (doc, since) = (p.doc, p.marked.map(|(_, t)| t).unwrap_or(now));
        let want = p.items[i].needs_resolve() && p.resolving.is_none_or(|(_, idx)| idx != i);
        if !want {
            return busy || p.resolving.is_some();
        }
        if now.duration_since(since) < RESOLVE_PAUSE {
            return true;
        }
        let item = p.items[i].clone();
        if !self.smart_can_resolve(doc) {
            return busy;
        }
        let sent = self.completion_resolve_send(doc, &item);
        let Some(p) = self.smart.popup.as_mut() else { return busy };
        match sent {
            Some(t) => {
                p.resolving = Some((t, i));
                true
            }
            // Nicht gesendet: nicht in jedem Bild neu versuchen.
            None => {
                p.items[i].resolved = true;
                busy
            }
        }
    }

    /// Antwort auf `completionItem/resolve` (#432; `None` = Fehler/Zeitgrenze): in den markierten Eintrag des Popups
    /// übernehmen bzw. die Zusatzänderungen eines schon übernommenen Vorschlags nachreichen.
    fn completion_resolved(&mut self, ticket: u64, item: Option<&serde_json::Value>) {
        if let Some(p) = self.smart.popup.as_mut()
            && let Some((t, i)) = p.resolving
            && t == ticket
        {
            p.resolving = None;
            if let Some(it) = p.items.get_mut(i) {
                it.merge_resolved(item.unwrap_or(&serde_json::Value::Null));
            }
        }
        if !self.smart.late.as_ref().is_some_and(|l| l.ticket == ticket) {
            return;
        }
        let Some(l) = self.smart.late.take() else { return };
        let Some(v) = item else { return };
        let mut c = proto::Completion::default();
        c.merge_resolved(v);
        if c.additional.is_empty() {
            return;
        }
        let enc = self.smart.docs.get(&l.doc).map(|d| d.encoding).unwrap_or_default();
        let Some(idx) = self.panes.groups.get(&l.group).and_then(|g| g.tabs.iter().position(|t| t.doc == l.doc)) else { return };
        let (Some(view), Some(e)) = self.view_doc_mut(l.group, idx) else { return };
        let Some(doc) = e.doc.as_mut() else { return };
        if doc.revision() != l.rev {
            return;
        }
        let edits = late_edits(doc, &c.additional, l.before, enc);
        if edits.is_empty() {
            return;
        }
        view.sync(doc);
        let Some(sels) = view.sels.as_mut() else { return };
        doc.break_undo_group();
        let ok = doc.apply_edits(sels, edits, EditOrigin::User).unwrap_or(false);
        doc.break_undo_group();
        if ok {
            e.on_user_edit();
        }
    }

    /// Tab im Snippet: zum nächsten Stopp. Liefert, ob es einen gab.
    pub(crate) fn smart_next_stop(&mut self) -> bool {
        let Some(sn) = self.smart.snippet.as_mut() else { return false };
        let (doc_id, g) = (sn.doc, sn.group);
        if sn.stops.is_empty() {
            self.smart.snippet = None;
            return false;
        }
        let mut next = sn.stops.remove(0);
        if sn.stops.is_empty() {
            self.smart.snippet = None;
        }
        let Some(idx) = self.panes.groups.get(&g).map(|x| x.active) else { return false };
        let (Some(view), Some(e)) = self.view_doc_mut(g, idx) else { return false };
        let Some(doc) = e.doc.as_ref() else { return false };
        let _ = doc_id;
        doc.sync(&mut next);
        view.sels = Some(next);
        view.reveal = true;
        true
    }

    /// F8 / Umschalt+F8: zum nächsten/vorigen Problem im Dokument (ringsum). Liefert (Zeile, Spalte).
    pub(crate) fn smart_step_problem(&mut self, g: u64, forward: bool) -> Option<(usize, usize)> {
        let grp = self.panes.groups.get(&g)?;
        let t = grp.active_tab()?;
        let doc = t.doc;
        let list = self.smart.shown.get(&doc)?;
        if list.is_empty() {
            return None;
        }
        let d = self.docs.get(&doc)?;
        let cur = t.view.cursor_linecol(d);
        let mut v: Vec<(usize, usize)> = list.iter().map(|s| (s.line, s.col)).collect();
        v.sort();
        v.dedup();
        let target = if forward { v.iter().find(|p| **p > cur).or(v.first()) } else { v.iter().rev().find(|p| **p < cur).or(v.last()) }.copied()?;
        let idx = grp.active;
        let (Some(view), Some(e)) = self.view_doc_mut(g, idx) else { return None };
        view.goto(e, target.0, target.1);
        Some(target)
    }
}

/// Bereich, den ein Vorschlag ersetzt: der des Servers nur in der Zeile des Cursors und mit Anfang vor ihm, sonst ab
/// dem Wortanfang `start`; das Ende ist mindestens das Ende des Worts am Cursor. Klicktest 3.5.0: Stand der Cursor in
/// `hel|per`, ersetzte „helper_two“ nur „hel“ – es entstand `helper_twoper`. Jetzt wird das ganze Wort ersetzt.
pub(crate) fn accept_range(doc: &crate::editor::Document, r: Option<Range<usize>>, head: usize, start: usize) -> Range<usize> {
    let line = doc.char_to_line(head);
    let end = word_end(doc, head);
    match r {
        Some(r) if r.start <= head && doc.char_to_line(r.start) == line && doc.char_to_line(r.end) == line => r.start..r.end.max(end),
        _ => start.min(head)..end,
    }
}

/// Ende des Worts ab `head` (Wortzeichen hinter dem Cursor).
fn word_end(d: &crate::editor::Document, head: usize) -> usize {
    let mut e = head;
    while d.char_at(e).is_some_and(crate::editor::text::is_word_char) {
        e += 1;
    }
    e
}

/// Anfang des Worts vor `head`.
fn word_start(d: &crate::editor::Document, head: usize) -> usize {
    let mut s = head;
    while s > 0 && d.char_at(s - 1).is_some_and(crate::editor::text::is_word_char) {
        s -= 1;
    }
    s
}

/// LSP-Bereich → Zeichenbereich im Dokument (in seinen Grenzen).
pub(super) fn span_to_chars(doc: &crate::editor::Document, span: proto::Span, enc: proto::Encoding) -> Range<usize> {
    let at = |p: proto::Pos| {
        let n = doc.len_lines();
        let line = (p.line as usize).min(n.saturating_sub(1));
        if p.line as usize >= n {
            return doc.len_chars();
        }
        let s = doc.line_string(line);
        let s = s.trim_end_matches(['\n', '\r']);
        doc.line_to_char(line) + enc.char_of(s, p.character)
    };
    let (a, b) = (at(span.start), at(span.end));
    a.min(b)..a.max(b)
}

/// Viele LSP-Stellen auf einmal in Zeichen umrechnen (Tokens, Hinweise, Lenses: bis zu Zehntausende), mit demselben
/// Ergebnis wie [`span_to_chars`]: jede Zeile wird nur einmal kopiert und einmal durchlaufen, auch wenn alle Stellen in
/// einer sehr langen Zeile liegen (Review 3.13.0). `None` = die Zeile hat `skip_from` Zeichen oder mehr.
pub(super) fn positions_to_chars(doc: &crate::editor::Document, pos: &[proto::Pos], enc: proto::Encoding, skip_from: usize) -> Vec<Option<usize>> {
    let n = doc.len_lines();
    let mut order: Vec<usize> = (0..pos.len()).collect();
    order.sort_by_key(|i| (pos[*i].line, pos[*i].character));
    let mut out = vec![None; pos.len()];
    for group in order.chunk_by(|a, b| pos[*a].line == pos[*b].line) {
        let line = pos[group[0]].line as usize;
        if line >= n {
            group.iter().for_each(|i| out[*i] = Some(doc.len_chars()));
            continue;
        }
        if doc.line_len(line) >= skip_from {
            continue;
        }
        let s = doc.line_string(line);
        let mut chars = s.trim_end_matches(['\n', '\r']).chars().peekable();
        let base = doc.line_to_char(line);
        let (mut col, mut units) = (0usize, 0u32);
        for &i in group {
            while let Some(w) = chars.peek().map(|c| enc.width(*c)).filter(|w| units + w <= pos[i].character) {
                units += w;
                col += 1;
                chars.next();
            }
            out[i] = Some(base + col);
        }
    }
    out
}

/// Wie [`span_to_chars`] für viele Bereiche auf einmal (Diagnosen, Vorkommen, Farben), siehe [`positions_to_chars`].
pub(super) fn spans_to_chars(doc: &crate::editor::Document, spans: impl Iterator<Item = proto::Span>, enc: proto::Encoding) -> Vec<Range<usize>> {
    let ends: Vec<proto::Pos> = spans.flat_map(|s| [s.start, s.end]).collect();
    let at: Vec<usize> = positions_to_chars(doc, &ends, enc, usize::MAX).into_iter().flatten().collect();
    at.chunks_exact(2).map(|p| p[0].min(p[1])..p[0].max(p[1])).collect()
}

fn to_shown(doc: &crate::editor::Document, items: &[proto::Diagnostic], enc: proto::Encoding) -> Vec<Shown> {
    items
        .iter()
        .zip(spans_to_chars(doc, items.iter().map(|d| d.range), enc))
        .map(|(d, r)| {
            let lc = crate::editor::text::pos_to_linecol(doc.rope(), r.start);
            Shown { range: r, line: lc.line, col: lc.col, severity: d.severity, message: d.message.clone(), unnecessary: d.unnecessary, deprecated: d.deprecated, source: d.source.clone(), code: d.code.clone() }
        })
        .collect()
}

/// Zeichen `c` als Position des Servers (Zeile, Spalte in seiner Kodierung).
pub(crate) fn char_to_lsp(doc: &crate::editor::Document, c: usize, enc: proto::Encoding) -> proto::Pos {
    let lc = crate::editor::text::pos_to_linecol(doc.rope(), c.min(doc.len_chars()));
    let line = doc.line_string(lc.line);
    proto::Pos { line: lc.line as u32, character: enc.column_of(line.trim_end_matches(['\n', '\r']), lc.col) }
}

/// #432: Nachgereichte Zusatzänderungen eines schon übernommenen Vorschlags. Sie beziehen sich auf den Text vor dem
/// Übernehmen; gültig bleiben nur die, die ganz vor dem ersetzten Bereich (`before`) enden – dort ist der Text
/// unverändert (Auto-Importe stehen oben). Überlappende werden verworfen.
pub(crate) fn late_edits(doc: &crate::editor::Document, additional: &[(proto::Span, String)], before: proto::Pos, enc: proto::Encoding) -> Vec<TextEdit> {
    let mut v: Vec<TextEdit> = additional.iter().filter(|(sp, _)| sp.start <= sp.end && sp.end <= before).map(|(sp, t)| TextEdit::new(span_to_chars(doc, *sp, enc), t.clone())).collect();
    v.sort_by_key(|t| (t.range.start, t.range.end));
    let mut out: Vec<TextEdit> = Vec::with_capacity(v.len());
    for t in v {
        if out.last().is_none_or(|l| l.range.end <= t.range.start) {
            out.push(t);
        }
    }
    out
}

/// Vorschläge filtern und sortieren: Anfang (ohne Groß/Klein) vor Teilfolge, dann `sortText`.
pub(crate) fn filter(items: &[proto::Completion], typed: &str) -> Vec<usize> {
    let mut v: Vec<(u8, &str, usize)> = items.iter().enumerate().filter_map(|(i, it)| Some((proto::match_rank(&it.filter, typed)?, it.sort.as_str(), i))).collect();
    v.sort();
    v.into_iter().map(|(_, _, i)| i).collect()
}

/// Größtes Snippet, das aufgelöst wird (länger: als Text eingefügt), und größte Schachtelungstiefe.
pub(crate) const SNIPPET_MAX: usize = 64 * 1024;
const SNIPPET_DEPTH: u32 = 32;

/// Snippet auflösen: `$1`, `${1}`, `${1:text}`, `${1|a,b|}` (erste Wahl), `$0`, `\$` → Text und die Tab-Stopps in der
/// Reihenfolge 1, 2, … und zuletzt 0 (Zeichenbereiche im Text). Variablen (`$TM_FILENAME`) bleiben leer. Über
/// [`SNIPPET_MAX`] Zeichen wird nichts aufgelöst; tiefer als 32 Ebenen bleibt der Rest wörtlich.
pub(crate) fn expand_snippet(s: &str) -> (String, Vec<Range<usize>>) {
    if s.len() > SNIPPET_MAX {
        let n = s.chars().count();
        return (s.to_string(), vec![n..n]);
    }
    struct P<'a> {
        c: &'a [char],
        i: usize,
        out: String,
        n: usize,
        stops: Vec<(u32, Range<usize>)>,
    }
    impl P<'_> {
        fn push(&mut self, ch: char) {
            self.out.push(ch);
            self.n += 1;
        }
        fn push_str(&mut self, s: &str) {
            for ch in s.chars() {
                self.push(ch);
            }
        }
        fn num(&mut self) -> Option<u32> {
            let start = self.i;
            let mut v = 0u32;
            while self.i < self.c.len() && self.c[self.i].is_ascii_digit() {
                v = v.saturating_mul(10).saturating_add(self.c[self.i].to_digit(10).unwrap_or(0));
                self.i += 1;
            }
            (self.i > start).then_some(v)
        }
        fn parse(&mut self, depth: u32) {
            while self.i < self.c.len() {
                let ch = self.c[self.i];
                if ch == '\\' && self.i + 1 < self.c.len() && matches!(self.c[self.i + 1], '$' | '}' | '\\') {
                    let x = self.c[self.i + 1];
                    self.push(x);
                    self.i += 2;
                    continue;
                }
                if ch == '}' && depth > 0 {
                    return;
                }
                if ch == '$' && self.i + 1 < self.c.len() && depth < SNIPPET_DEPTH {
                    let nx = self.c[self.i + 1];
                    if nx.is_ascii_digit() {
                        self.i += 1;
                        let num = self.num().unwrap_or(0);
                        let at = self.n;
                        self.stops.push((num, at..at));
                        continue;
                    }
                    if nx == '{' {
                        let save = self.i;
                        self.i += 2;
                        if let Some(num) = self.num() {
                            let at = self.n;
                            match self.c.get(self.i) {
                                Some(':') => {
                                    self.i += 1;
                                    self.parse(depth + 1);
                                    let end = self.n;
                                    self.stops.push((num, at..end));
                                    self.i += 1; // '}'
                                    continue;
                                }
                                Some('|') => {
                                    let close = (self.i + 1..self.c.len()).find(|k| self.c[*k] == '|').unwrap_or(self.c.len());
                                    let choice: String = self.c[self.i + 1..close].iter().collect();
                                    let first = choice.split(',').next().unwrap_or("").to_string();
                                    self.push_str(&first);
                                    self.stops.push((num, at..self.n));
                                    self.i = (close + 2).min(self.c.len());
                                    continue;
                                }
                                _ => {
                                    self.stops.push((num, at..at));
                                    self.i = (self.i + 1).min(self.c.len());
                                    continue;
                                }
                            }
                        }
                        // ${VAR} / ${VAR:default}: Standardtext übernehmen
                        let close = (self.i..self.c.len()).find(|k| self.c[*k] == '}').unwrap_or(self.c.len());
                        let inner: String = self.c[self.i..close].iter().collect();
                        if let Some((_, def)) = inner.split_once(':') {
                            let def = def.to_string();
                            self.push_str(&def);
                        }
                        self.i = (close + 1).min(self.c.len());
                        let _ = save;
                        continue;
                    }
                    if nx.is_ascii_alphabetic() || nx == '_' {
                        self.i += 1;
                        while self.i < self.c.len() && (self.c[self.i].is_ascii_alphanumeric() || self.c[self.i] == '_') {
                            self.i += 1;
                        }
                        continue;
                    }
                }
                self.push(ch);
                self.i += 1;
            }
        }
    }
    let chars: Vec<char> = s.chars().collect();
    let mut p = P { c: &chars, i: 0, out: String::with_capacity(s.len()), n: 0, stops: Vec::new() };
    p.parse(0);
    let (out, n, mut stops) = (p.out, p.n, p.stops);
    // Je Nummer der erste Stopp; Reihenfolge 1, 2, …, dann 0 (Ende).
    stops.sort_by_key(|(k, _)| if *k == 0 { u32::MAX } else { *k });
    let mut seen = HashSet::new();
    let mut v: Vec<Range<usize>> = stops.into_iter().filter(|(k, _)| seen.insert(*k)).map(|(_, r)| r).collect();
    if v.is_empty() {
        v.push(n..n);
    }
    (out, v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_expand_with_tab_stops_in_order() {
        assert_eq!(expand_snippet("println!(\"$1\")$0"), ("println!(\"\")".to_string(), vec![10..10, 12..12]));
        assert_eq!(expand_snippet("fn ${1:name}(${2:args}) {\n\t$0\n}"), ("fn name(args) {\n\t\n}".to_string(), vec![3..7, 8..12, 17..17]));
        assert_eq!(expand_snippet("${1|a,b|} \\$x $TM_FILENAME ${X:def}"), ("a $x  def".to_string(), vec![0..1]));
        assert_eq!(expand_snippet("plain"), ("plain".to_string(), vec![5..5]));
        assert_eq!(expand_snippet("${1:a${2:b}c}"), ("abc".to_string(), vec![0..3, 1..2]));
        // Grenzen: zu lang = Text; sehr tief geschachtelt: kein Absturz, Rest wörtlich
        let long = "$1".repeat(SNIPPET_MAX);
        assert_eq!(expand_snippet(&long).0, long);
        let deep = format!("{}x{}", "${1:".repeat(100), "}".repeat(100));
        let (t, _) = expand_snippet(&deep);
        assert!(t.contains('x') && t.len() < deep.len());
    }

    /// Review 3.13.0: viele Stellen auf einmal ergeben dasselbe wie einzeln, auch ungeordnet, doppelt, hinter dem Ende und
    /// mitten in einem Zeichen; Zehntausende Stellen in einer riesigen Zeile bleiben schnell.
    #[test]
    fn many_positions_convert_like_single_ones_and_in_one_sweep() {
        let d = crate::editor::Document::from_text("aä😀b\tc\r\n\n  x😀\nende");
        let mut pos = Vec::new();
        for line in (0..6).rev() {
            for character in [7, 0, 3, 1, 2, 4, 5, 6, 3, 40, i32::MAX as u32] {
                pos.push(proto::Pos { line, character });
            }
        }
        for enc in [proto::Encoding::Utf16, proto::Encoding::Utf8, proto::Encoding::Utf32] {
            let many = positions_to_chars(&d, &pos, enc, usize::MAX);
            for (p, m) in pos.iter().zip(&many) {
                assert_eq!(*m, Some(span_to_chars(&d, proto::Span { start: *p, end: *p }, enc).start), "{p:?} {enc:?}");
            }
            // Bereiche, auch verdrehte und über mehrere Zeilen
            let spans: Vec<proto::Span> = pos.windows(8).map(|w| proto::Span { start: w[0], end: w[7] }).collect();
            assert_eq!(spans_to_chars(&d, spans.iter().copied(), enc), spans.iter().map(|s| span_to_chars(&d, *s, enc)).collect::<Vec<_>>());
        }
        // Lange Zeilen auslassen, die übrigen nicht
        let d = crate::editor::Document::from_text(&format!("kurz\n{}\nkurz", "x".repeat(50)));
        let at = |line| proto::Pos { line, character: 2 };
        assert_eq!(positions_to_chars(&d, &[at(1), at(2), at(0)], proto::Encoding::Utf16, 50), vec![None, Some(58), Some(2)]);
        // 40 000 Stellen in einer Zeile mit 2 MB: einzeln wären das 80 Milliarden Zeichen.
        let d = crate::editor::Document::from_text(&"abcdefgh".repeat(250_000));
        let pos: Vec<proto::Pos> = (0..40_000u32).map(|i| proto::Pos { line: 0, character: i * 50 }).collect();
        let t0 = Instant::now();
        let r = positions_to_chars(&d, &pos, proto::Encoding::Utf16, usize::MAX);
        assert!(r.iter().enumerate().all(|(i, x)| *x == Some(i * 50)));
        assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    }

    /// Ende zu Ende mit dem Ersatz-Server (`examples/fake_lsp.rs`): Vertrauen, Diagnosen nach der Pause, Vervollständigen
    /// mit Snippet als ein Rückgängig-Schritt, Schließen. Ohne den Ersatz-Server übersprungen.
    #[test]
    fn trust_diagnostics_and_completion_with_the_fake_server() {
        let Some(exe) = crate::lsp::client::tests::fake_server_exe() else {
            eprintln!("fake_lsp fehlt – übersprungen");
            return;
        };
        let dir = crate::lsp::client::tests::temp_root().join(format!("pd-smart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let proj = dir.join("proj");
        std::fs::create_dir_all(proj.join(".git")).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[package]\n").unwrap();
        let file = proj.join("main.rs");
        std::fs::write(&file, "fn main() {\n    pr\n}\n").unwrap();
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let prefs = EditorPrefs::default();
        let settings = lsp::SmartSettings::default();
        let mut ed = EditorUi::default();
        ed.smart.test_resolve = Some(servers::Launch { program: exe.clone(), args: vec![], found: exe, rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None });
        let id = ed.open_path(&file, false);
        ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&prefs);
        ed.smart_tick(&prefs, &settings, &data);
        assert_eq!(ed.smart.state_of(id), State::Off, "Syntax- bzw. Text-Modus: kein Server");
        ed.set_doc_mode(id, Some(Mode::Smart));
        // Wurzel wird im Hintergrund ermittelt – in der aufgelösten Form (macOS: /var → /private/var).
        let root = lsp::trust::normalize(&proj);
        let t0 = Instant::now();
        while ed.smart.state_of(id) != State::NeedsTrust(root.clone()) {
            ed.smart_tick(&prefs, &settings, &data);
            assert!(t0.elapsed() < Duration::from_secs(60), "{:?}", ed.smart.state_of(id));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(ed.smart.servers.running(), 0, "ohne Vertrauen kein Server");
        // Vertraut wird – wie beim Klick in der App – der angezeigte, aufgelöste Ordner.
        ed.smart_trust(&root, &data).unwrap();
        assert!(Trust::load(&data).trusted(&root.join("main.rs")), "in trust.json gemerkt");
        let t0 = Instant::now();
        loop {
            ed.smart_tick(&prefs, &settings, &data);
            if ed.smart.shown.get(&id).is_some_and(|v| !v.is_empty()) {
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(60), "keine Diagnose: {:?}", ed.smart.state_of(id));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(matches!(ed.smart.state_of(id), State::Running(_)));
        assert_eq!(ed.smart.counts(id), (1, 0));
        assert_eq!(ed.smart.shown[&id][0].message, "fake error");
        // Vervollständigen am Ende von „pr“ (Zeile 2)
        let g = ed.panes.focused;
        let pos = ed.docs[&id].doc.as_ref().unwrap().line_to_char(1) + 6;
        {
            let idx = ed.panes.groups[&g].active;
            let (Some(v), Some(e)) = ed.view_doc_mut(g, idx) else { panic!("Ansicht") };
            let d = e.doc.as_ref().unwrap();
            v.sync(d);
            v.sels = Some(d.new_selections(pos));
        }
        ed.smart_complete(id, g, None);
        let t0 = Instant::now();
        while ed.smart.popup.as_ref().is_none_or(|p| p.waiting) {
            ed.smart_tick(&prefs, &settings, &data);
            assert!(t0.elapsed() < Duration::from_secs(60), "keine Vorschläge");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(ed.smart.popup.as_ref().unwrap().shown.len(), 2, "beide beginnen mit „pr“");
        // „print“ steht zuerst (sortText); „println“ (Snippet) wählen wie mit Pfeil runter
        ed.smart_popup_move(true);
        assert_eq!(ed.smart.popup.as_ref().map(|p| p.items[p.shown[p.selected]].label.clone()).as_deref(), Some("println"));
        assert!(ed.smart_accept());
        assert_eq!(ed.docs[&id].text().unwrap(), "fn main() {\n    println!(\"\")\n}\n");
        let head = ed.panes.groups[&g].tabs[0].view.sels.as_ref().unwrap().primary().head;
        assert_eq!(head, pos - 2 + "println!(\"".len(), "Cursor im ersten Tab-Stopp");
        assert!(ed.smart.snippet.is_some(), "noch $0");
        assert!(ed.smart_next_stop());
        assert!(ed.docs.get_mut(&id).unwrap().undo_user());
        assert_eq!(ed.docs[&id].text().unwrap(), "fn main() {\n    pr\n}\n", "ein Rückgängig-Schritt");
        // *Neu starten* (gleicher Schlüssel, neuer Prozess): der neue Server bekommt das Dokument wieder geöffnet.
        let State::Running(key) = ed.smart.state_of(id) else { panic!("läuft") };
        let old = ed.smart.servers.client(&key).unwrap().id;
        ed.smart.servers.restart(&key);
        let t0 = Instant::now();
        loop {
            ed.smart_tick(&prefs, &settings, &data);
            if ed.smart.servers.client(&key).is_some_and(|c| c.id != old && !c.diagnostics.is_empty()) && ed.smart.counts(id) == (1, 0) {
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(60), "nach dem Neustart keine Diagnose");
            std::thread::sleep(Duration::from_millis(20));
        }
        // Zurück in den Syntax-Modus: beim Server geschlossen, keine Diagnosen mehr
        ed.set_doc_mode(id, Some(Mode::Syntax));
        ed.smart_tick(&prefs, &settings, &data);
        assert!(!ed.smart.shown.contains_key(&id));
        ed.smart_revoke(&root, &data).unwrap();
        assert_eq!(ed.smart.servers.running(), 0, "Entziehen beendet die Server");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review 3.13.0: ein abgelaufenes Ergebnis gilt, bis das neue da ist; auch ein weggefallenes wirkt danach.
    #[test]
    fn expired_lookups_keep_their_value_until_the_new_one_arrives() {
        let mut map: HashMap<u8, Job<Option<u32>>> = HashMap::new();
        let (ttl, t0) = (Some(Duration::from_secs(30)), Instant::now());
        let gate = std::sync::Arc::new(std::sync::Mutex::new(()));
        let ask = |map: &mut HashMap<u8, Job<Option<u32>>>, now: Instant, new: Option<u32>| {
            let gate = gate.clone();
            job(map, &0, now, ttl, move || {
                let _g = gate.lock().unwrap();
                new
            })
        };
        let wait = |map: &mut HashMap<u8, Job<Option<u32>>>, now: Instant, want: Option<u32>| {
            let t = Instant::now();
            while ask(map, now, Some(99)) != Some(want) {
                assert!(t.elapsed() < Duration::from_secs(20));
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        assert_eq!(ask(&mut map, t0, Some(1)), None, "noch kein Ergebnis");
        wait(&mut map, t0, Some(1));
        let later = t0 + Duration::from_secs(31);
        let held = gate.lock().unwrap();
        for _ in 0..3 {
            assert_eq!(ask(&mut map, later, None), Some(Some(1)));
        }
        drop(held);
        wait(&mut map, later, None);
        assert_eq!(ask(&mut map, later, Some(99)), Some(None), "bleibt");
    }

    /// Review 3.13.0: Läuft die Gültigkeit von Wurzel, Paket und Server-Suche ab, bleibt die Datei beim Server offen und im
    /// Smart-Modus. Endet der Server mit offener Anfrage, kommt die Gliederung vom neuen.
    #[test]
    fn expired_lookups_keep_the_document_open_and_a_restart_asks_for_the_outline_again() {
        let Some(exe) = crate::lsp::client::tests::fake_server_exe() else {
            eprintln!("fake_lsp fehlt – übersprungen");
            return;
        };
        let dir = crate::lsp::client::tests::temp_root().join(format!("pd-smart-ttl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let proj = dir.join("proj");
        std::fs::create_dir_all(proj.join(".git")).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[package]\n").unwrap();
        std::fs::write(proj.join("main.rs"), "fn main() {\n}\n").unwrap();
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let prefs = EditorPrefs::default();
        let settings = lsp::SmartSettings::default();
        let mut ed = EditorUi::default();
        ed.smart.test_resolve = Some(servers::Launch { program: exe.clone(), args: vec![], found: exe, rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None });
        ed.smart_trust(&proj, &data).unwrap();
        let id = ed.open_path(&proj.join("main.rs"), false);
        ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&prefs);
        ed.set_doc_mode(id, Some(Mode::Smart));
        let until = |ed: &mut EditorUi, what: &str, ok: &dyn Fn(&EditorUi) -> bool| {
            let t0 = Instant::now();
            loop {
                ed.smart.outline.seen = true;
                ed.smart_tick(&prefs, &settings, &data);
                if ok(ed) {
                    break;
                }
                assert!(t0.elapsed() < Duration::from_secs(60), "{what}: {:?}", ed.smart.state_of(id));
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until(&mut ed, "Gliederung", &|ed| !ed.outline_rows(id).is_empty());
        // Zweiter Stand: nach einem didOpen stünde die Version wieder auf 1.
        assert!(ed.docs.get_mut(&id).unwrap().apply_user_edit(crate::editor::TextEdit::insert(0, "\n")));
        {
            let e = ed.docs.get_mut(&id).unwrap();
            let d = e.doc.as_ref().unwrap();
            e.folds.set_server(d, d.revision(), Some(vec![]));
        }
        ed.smart_tick(&prefs, &settings, &data);
        let State::Running(key) = ed.smart.state_of(id) else { panic!("läuft") };
        let uri = ed.smart.docs[&id].uri.clone();
        let run = ed.smart.servers.client(&key).unwrap().id;
        assert_eq!(ed.smart.servers.client(&key).unwrap().version(&uri), Some(2));
        fn expire<K, T>(m: &mut HashMap<K, Job<T>>) {
            for j in m.values_mut() {
                if let Job::Done(at, _) = j {
                    *at = at.checked_sub(Duration::from_secs(60)).unwrap();
                }
            }
        }
        for _ in 0..3 {
            expire(&mut ed.smart.roots);
            expire(&mut ed.smart.pack);
            expire(&mut ed.smart.found);
            let t0 = Instant::now();
            loop {
                ed.smart_tick(&prefs, &settings, &data);
                assert_eq!(ed.smart.state_of(id), State::Running(key.clone()));
                let c = ed.smart.servers.client(&key).unwrap();
                assert_eq!((c.id, c.version(&uri)), (run, Some(2)), "kein didClose/didOpen");
                assert!(ed.docs[&id].folds.has_server());
                if ed.smart.roots.values().all(|j| matches!(j, Job::Done(..))) && ed.smart.pack.values().all(|j| matches!(j, Job::Done(..))) {
                    break;
                }
                assert!(t0.elapsed() < Duration::from_secs(60));
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        // Neustart, während die Gliederung angefragt ist (die Antwort kommt nie an)
        assert!(ed.docs.get_mut(&id).unwrap().apply_user_edit(crate::editor::TextEdit::insert(0, "\n")));
        let rev = ed.docs[&id].doc.as_ref().unwrap().revision();
        until(&mut ed, "angefragt", &|ed| ed.smart.outline.is_pending());
        ed.smart.servers.restart(&key);
        until(&mut ed, "Gliederung vom neuen Server", &|ed| ed.smart.outline.rev_of(id) == Some(rev) && !ed.smart.outline.is_pending());
        assert!(!ed.outline_rows(id).is_empty() && ed.smart.servers.client(&key).unwrap().id != run);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #397: Server des Projekts – erst nach „Verwenden“ gestartet (bis dahin der aus Paket/PATH, hier der Ersatz),
    /// Antwort in `trust.json`, Entziehen fällt sofort zurück, „Nicht für diesen Ordner“ fragt nicht mehr.
    #[test]
    fn project_servers_start_only_after_use_and_fall_back_on_revoke() {
        let Some(exe) = crate::lsp::client::tests::fake_server_exe() else {
            eprintln!("fake_lsp fehlt – übersprungen");
            return;
        };
        let dir = crate::lsp::client::tests::temp_root().join(format!("pd-smart-proj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let proj = dir.join("proj");
        std::fs::create_dir_all(proj.join(".git")).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[package]\n").unwrap();
        let file = proj.join("main.rs");
        std::fs::write(&file, "fn main() {}\n").unwrap();
        // „Server des Projekts“: eine Kopie des Ersatz-Servers als `.venv`-Programm für rust-analyzer
        let pexe = if cfg!(windows) { proj.join(".venv").join("Scripts").join("rust-analyzer.exe") } else { proj.join(".venv").join("bin").join("rust-analyzer") };
        std::fs::create_dir_all(pexe.parent().unwrap()).unwrap();
        std::fs::copy(&exe, &pexe).unwrap();
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let prefs = EditorPrefs::default();
        let settings = lsp::SmartSettings::default();
        let mut ed = EditorUi::default();
        ed.smart.test_resolve = Some(servers::Launch { program: exe.clone(), args: vec![], found: exe.clone(), rustup_proxy: false, lsp_root: None, raw_tail: None, invalid: None });
        let id = ed.open_path(&file, false);
        ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&prefs);
        ed.set_doc_mode(id, Some(Mode::Smart));
        let root = lsp::trust::normalize(&proj);
        let program = |ed: &EditorUi| -> Option<PathBuf> { ed.smart.servers.entries.values().find(|e| e.client.as_ref().is_some_and(|c| !matches!(c.state, client::State::Exited(_)))).map(|e| e.launch.program.clone()) };
        let wait = |ed: &mut EditorUi, what: &str, ok: &dyn Fn(&EditorUi) -> bool| {
            let t0 = Instant::now();
            while !ok(ed) {
                ed.smart_tick(&prefs, &settings, &data);
                assert!(t0.elapsed() < Duration::from_secs(60), "{what}: {:?}", ed.smart.state_of(id));
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait(&mut ed, "Vertrauensfrage", &|ed| ed.smart.state_of(id) == State::NeedsTrust(root.clone()));
        assert!(ed.smart.project_bar.is_empty(), "vor dem Vertrauen keine Frage");
        ed.smart_trust(&root, &data).unwrap();
        // Ohne Antwort: Leiste mit Pfad, Server bleibt der Ersatz (nichts aus dem Projekt läuft)
        wait(&mut ed, "Leiste", &|ed| ed.smart.project_bar.contains_key(&id) && matches!(ed.smart.state_of(id), State::Running(_)));
        let (broot, found) = ed.smart.project_bar[&id].clone();
        assert_eq!(broot, root);
        assert_eq!(found.place, lsp::project::Place::Venv);
        assert!(found.version.is_none(), "keine .dist-info: Version unbekannt");
        assert_eq!(program(&ed), Some(exe.clone()));
        // „Verwenden“: gemerkt, der Server des Projekts startet
        ed.smart_project_answer(&root, true, &data).unwrap();
        assert_eq!(Trust::load(&data).project_answer(&root), Some(true));
        wait(&mut ed, "Projekt-Server", &|ed| program(ed).as_deref() == Some(pexe.as_path()) && matches!(ed.smart.state_of(id), State::Running(_)));
        assert!(!ed.smart.project_bar.contains_key(&id), "keine Leiste mehr");
        // Entziehen der Antwort: sofort zurück auf den Ersatz, die Leiste fragt wieder
        ed.smart_project_forget(&root, &data).unwrap();
        assert_ne!(program(&ed).as_deref(), Some(pexe.as_path()), "Server des Projekts endet sofort");
        wait(&mut ed, "zurück", &|ed| program(ed).as_deref() == Some(exe.as_path()) && ed.smart.project_bar.contains_key(&id));
        // „Nicht für diesen Ordner“: keine Leiste, Ersatz bleibt
        ed.smart_project_answer(&root, false, &data).unwrap();
        for _ in 0..20 {
            ed.smart_tick(&prefs, &settings, &data);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ed.smart.project_bar.is_empty());
        assert_eq!(program(&ed), Some(exe.clone()));
        // Vertrauen entziehen nimmt die Antwort mit
        ed.smart_revoke(&root, &data).unwrap();
        assert!(Trust::load(&data).project_answers().is_empty());
        assert_eq!(ed.smart.servers.running(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_ranges_are_only_taken_on_the_cursor_line_and_before_it() {
        let d = crate::editor::Document::from_text("let ab = 1;\nfoo.ba\n");
        let head = d.line_to_char(1) + 6; // nach „ba“
        let start = d.line_to_char(1) + 4;
        assert_eq!(accept_range(&d, Some(d.line_to_char(1) + 4..d.line_to_char(1) + 6), head, start), start..head, "passt");
        assert_eq!(accept_range(&d, Some(0..3), head, start), start..head, "andere Zeile: ab Wortanfang");
        assert_eq!(accept_range(&d, Some(head + 1..head + 1), head, start), start..head, "hinter dem Cursor");
        assert_eq!(accept_range(&d, Some(d.line_to_char(1)..d.line_to_char(1) + 7), head, start), start..head, "bis in die nächste Zeile");
        assert_eq!(accept_range(&d, None, head, start), start..head, "ohne Bereich des Servers");
    }

    /// Klicktest 3.5.0: Cursor mitten im Wort (`hel|per`, z. B. nach Rückgängig): der Vorschlag ersetzt das ganze Wort –
    /// mit und ohne Bereich des Servers (dessen `insert`-Bereich endet am Cursor) –, nicht nur „hel“ (`helper_twoper`).
    #[test]
    fn accepting_inside_a_word_replaces_the_whole_word() {
        let d = crate::editor::Document::from_text("    let total = b::helper(1, 2);\n");
        let start = 19; // „helper“
        let head = start + 3; // hel|per
        assert_eq!(d.slice_string(start..start + 6), "helper");
        assert_eq!(accept_range(&d, None, head, start), start..start + 6);
        assert_eq!(accept_range(&d, Some(start..head), head, start), start..start + 6, "insert-Bereich des Servers");
        assert_eq!(accept_range(&d, Some(start..start + 6), head, start), start..start + 6, "replace-Bereich des Servers");
        // Am Wortende bleibt alles beim Alten; `(` gehört nicht zum Wort.
        assert_eq!(accept_range(&d, None, start + 6, start), start..start + 6);
    }

    /// Ansicht mit `text` und dem Cursor bei `at`; die Vervollständigung scheint offen (ohne Server).
    fn popup_setup(text: &str, at: usize) -> (EditorUi, u64, u64) {
        let mut ed = EditorUi::default();
        let id = ed.new_untitled(Some(text));
        ed.docs.get_mut(&id).unwrap().ensure_loaded_now(&EditorPrefs::default());
        let g = ed.panes.focused;
        set_cursor(&mut ed, g, at);
        let rev = ed.docs[&id].doc.as_ref().unwrap().revision();
        ed.smart.popup = Some(Popup { doc: id, group: g, start: at - 3, waiting: true, at: (rev, at), ..Default::default() });
        (ed, id, g)
    }

    fn set_cursor(ed: &mut EditorUi, g: u64, at: usize) {
        let idx = ed.panes.groups[&g].active;
        let (Some(v), Some(e)) = ed.view_doc_mut(g, idx) else { panic!("Ansicht") };
        let d = e.doc.as_ref().unwrap();
        v.sync(d);
        v.sels = Some(d.new_selections(at));
    }

    /// Klicktest 3.5.0: Die Vervollständigung bleibt nur, solange Fokus, Reiter, Cursor und Text passen und keine andere
    /// Aktion läuft.
    #[test]
    fn completion_closes_on_click_tab_switch_focus_loss_and_other_actions() {
        let (mut ed, _, g) = popup_setup("let helper = 1;\n", 7);
        ed.smart_completion_guard(Some(g), None);
        assert!(ed.smart.popup.is_some(), "nichts geändert: bleibt");
        // Fokus woanders – außer die Maus steht über dem Popup (Klick auf einen Eintrag).
        ed.smart.popup.as_mut().unwrap().rect = Some(egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(100.0, 40.0)));
        ed.smart_completion_guard(None, Some(egui::pos2(20.0, 20.0)));
        assert!(ed.smart.popup.is_some(), "Maus über dem Popup");
        ed.smart_completion_guard(None, Some(egui::pos2(300.0, 20.0)));
        assert!(ed.smart.popup.is_none(), "Fokus verloren");
        // Klick an eine andere Stelle (auch im selben Wort).
        let (mut ed, _, g) = popup_setup("let helper = 1;\n", 7);
        set_cursor(&mut ed, g, 8);
        ed.smart_completion_guard(Some(g), None);
        assert!(ed.smart.popup.is_none(), "Cursor bewegt");
        // Text ohne Tippen geändert (Rückgängig, Server, Agent).
        let (mut ed, id, g) = popup_setup("let helper = 1;\n", 7);
        {
            let e = ed.docs.get_mut(&id).unwrap();
            let d = e.doc.as_mut().unwrap();
            let mut s = d.new_selections(0);
            d.apply_edits(&mut s, vec![TextEdit::new(0..0, "x".to_string())], EditOrigin::User).unwrap();
        }
        set_cursor(&mut ed, g, 7);
        ed.smart_completion_guard(Some(g), None);
        assert!(ed.smart.popup.is_none(), "Text geändert");
        // Anderer Reiter.
        let (mut ed, _, g) = popup_setup("let helper = 1;\n", 7);
        let other = ed.new_untitled(Some("other"));
        ed.docs.get_mut(&other).unwrap().ensure_loaded_now(&EditorPrefs::default());
        assert_ne!(ed.panes.groups[&g].active_tab().map(|t| t.doc), ed.smart.popup.as_ref().map(|p| p.doc));
        ed.smart_completion_guard(Some(g), None);
        assert!(ed.smart.popup.is_none(), "Reiterwechsel");
        // Eine andere Aktion (F2 Umbenennen, Vorschau, Gliederung …) beginnt.
        let (mut ed, id, g) = popup_setup("let helper = 1;\n", 7);
        ed.smart.edit.rename = Some(super::super::smart_edit::RenameBox::for_test(id, g));
        ed.smart_completion_guard(Some(g), None);
        assert!(ed.smart.popup.is_none(), "andere Aktion");
    }

    /// `C:\\vertraut\\..\\fremd\\…` gilt nicht als vertraut, und so geöffnete Dateien bekommen ihren echten Pfad.
    #[cfg(windows)]
    #[test]
    fn dot_dot_paths_are_resolved_before_trust_and_on_open() {
        let r = find_root(Path::new(r"C:\pd-none\trusted\..\evil\src\main.rs"), "rust", None).unwrap();
        assert_eq!(r.dir, PathBuf::from(r"C:\pd-none\evil\src"));
        let mut t = Trust::default();
        assert!(t.add(Path::new(r"C:\pd-none\trusted")));
        assert!(!t.trusted(&r.dir));
        let mut ed = EditorUi::default();
        let id = ed.open_path(Path::new(r"C:\pd-none\a\..\b\x.txt"), false);
        assert_eq!(ed.docs[&id].path.as_deref(), Some(Path::new(r"C:\pd-none\b\x.txt")));
    }

    /// #432: nachgereichte Auto-Importe gelten nur vor dem eingefügten Text, überlappende fallen weg.
    #[test]
    fn late_resolve_edits_only_before_the_accepted_text() {
        let d = crate::editor::Document::from_text("const x = 1;\nhelperFoo\n");
        let pos = |line, character| proto::Pos { line, character };
        let sp = |a: proto::Pos, b: proto::Pos| proto::Span { start: a, end: b };
        let before = char_to_lsp(&d, d.line_to_char(1), proto::Encoding::default());
        assert_eq!(before, pos(1, 0));
        let import = "import { helperFoo } from \"./b\";\n".to_string();
        let add = vec![
            (sp(pos(0, 0), pos(0, 0)), import.clone()),
            (sp(pos(0, 0), pos(0, 0)), "doppelt".to_string()),
            (sp(pos(1, 2), pos(1, 4)), "im eingefügten Text".to_string()),
            (sp(pos(0, 6), pos(0, 7)), "y".to_string()),
            (sp(pos(0, 6), pos(0, 9)), "überlappt".to_string()),
            (sp(pos(2, 0), pos(2, 0)), "dahinter".to_string()),
        ];
        let e = late_edits(&d, &add, before, proto::Encoding::default());
        assert_eq!(e.len(), 3, "nur vor dem Bereich, Überlappendes fällt weg (zwei Einfügungen am selben Ort sind erlaubt)");
        assert_eq!((e[0].range.clone(), e[0].text.as_str()), (0..0, import.as_str()));
        assert_eq!((e[1].text.as_str(), e[2].range.clone()), ("doppelt", 6..7));
    }

    #[test]
    fn completions_filter_by_prefix_then_subsequence() {
        let it = |l: &str| proto::Completion { label: l.into(), filter: l.into(), sort: l.into(), insert: l.into(), ..Default::default() };
        let items = vec![it("print"), it("println"), it("sprint"), it("len")];
        assert_eq!(filter(&items, "pr"), vec![0, 1, 2]);
        assert_eq!(filter(&items, "PRL"), vec![1], "Teilfolge, ohne Groß/Klein");
        assert_eq!(filter(&items, ""), vec![3, 0, 1, 2]);
        assert!(filter(&items, "zz").is_empty());
    }
}
