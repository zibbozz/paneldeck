//! Ein Terminal: PTY (ConPTY unter Windows) + VT-Emulation (alacritty_terminal).

use crate::shells::ShellSpec;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::color::{Colors, COUNT as COLOR_COUNT};
use alacritty_terminal::term::{test::TermSize, Config, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::{Processor, Rgb};
use eframe::egui;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use crate::osc::{OscEvent, OscScanner, Query};
use crate::search::SearchState;
use crate::theme::Theme;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;

/// Höchstgröße eines Textes, den ein Programm per OSC 52 in die Zwischenablage legen darf (#181).
pub const OSC52_MAX_BYTES: usize = 1024 * 1024;

/// Kopierwünsche eines Programms per OSC 52 seit dem letzten Abholen durch den UI-Thread (`Session::take_clipboard`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardRequest {
    /// Neuester gültiger Text (nicht leer, höchstens [`OSC52_MAX_BYTES`]). Ein späterer zu großer Text verdrängt ihn nicht.
    pub text: Option<String>,
    /// Größe (Bytes) des zuletzt verworfenen, zu großen Textes – für eine Warnung.
    pub too_large: Option<usize>,
    /// Anzahl der nicht leeren Kopierwünsche (für die Warnung bei Dauerfeuer).
    pub count: u32,
}

impl ClipboardRequest {
    /// Einen Kopierwunsch aufnehmen. Leere Texte werden ignoriert (sie würden die Zwischenablage nur leeren).
    pub fn add(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        self.count = self.count.saturating_add(1);
        if text.len() > OSC52_MAX_BYTES {
            self.too_large = Some(text.len());
        } else {
            self.text = Some(text);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_none() && self.too_large.is_none()
    }
}

/// Höchstlänge (Zeichen) eines Titels, den ein Programm per OSC 0/2 setzt (#183).
pub const TITLE_MAX_CHARS: usize = 256;

/// Formatiert die Antwort auf eine Farbabfrage (von alacritty, enthält Präfix und Abschluss der Anfrage).
pub type ColorFmt = Arc<dyn Fn(Rgb) -> String + Sync + Send + 'static>;
/// Formatiert die Antwort auf `CSI 14 t` (von alacritty).
pub type SizeFmt = Arc<dyn Fn(WindowSize) -> String + Sync + Send + 'static>;

/// Antwort an das Programm. Alle Antworten (auch die der Emulation selbst, z. B. DA1 oder die Cursorposition) werden in
/// der Reihenfolge der Anfragen gesammelt und nach jedem verarbeiteten Ausgabe-Stück zusammen geschrieben
/// ([`Listener::take_reply_bytes`]): Farbabfragen brauchen die von Programmen gesetzten Farben (`Term::colors`), die
/// erst nach dem Verarbeiten ohne Sperrkonflikt lesbar sind, und Programme wie Neovim oder fish schicken DA1 als
/// „Wächter“ hinter OSC 11 – kommt dessen Antwort zuerst, gilt die Farbabfrage als nicht unterstützt.
#[derive(Clone)]
pub enum Reply {
    /// Fertiger Text (`Event::PtyWrite`).
    Text(String),
    /// OSC 4/10/11/12 `?` für den Farbindex (0–255 Palette, 256 Vordergrund, 257 Hintergrund, 258 Cursor).
    Color(usize, ColorFmt),
    /// `CSI 14 t`: Größe des Textbereichs in Pixeln.
    TextAreaPx(SizeFmt),
    /// Anfragen, die die Emulation nicht kennt (`CSI 16 t`, XTVERSION), erkannt in `osc::OscScanner`.
    Query(Query),
}

/// Was der PTY-Thread zum Beantworten braucht und der UI-Thread je Frame pflegt (`Session::set_view`):
/// Theme der Sitzung und Zellgröße in physischen Pixeln (0 = noch nie gezeichnet).
#[derive(Clone, PartialEq)]
pub struct ReplyView {
    pub theme: Theme,
    pub cell_w: u16,
    pub cell_h: u16,
}

impl Default for ReplyView {
    fn default() -> Self {
        ReplyView { theme: crate::theme::all().swap_remove(0), cell_w: 0, cell_h: 0 }
    }
}

/// Antworten in Bytes umsetzen (rein, testbar): Farben aus den von Programmen gesetzten Werten (`colors`), sonst aus
/// dem Theme; Größen aus `cols`×`rows` Zellen der Größe `view.cell_w`×`view.cell_h`.
pub fn render_replies(replies: Vec<Reply>, colors: &Colors, view: &ReplyView, cols: usize, rows: usize) -> Vec<u8> {
    let mut out = String::new();
    for r in replies {
        match r {
            Reply::Text(s) => out.push_str(&s),
            Reply::Color(i, f) => {
                let set = if i < COLOR_COUNT { colors[i] } else { None };
                let rgb = set.unwrap_or_else(|| {
                    let c = view.theme.index_color(i);
                    Rgb { r: c.r(), g: c.g(), b: c.b() }
                });
                out.push_str(&f(rgb));
            }
            Reply::TextAreaPx(f) => out.push_str(&f(WindowSize {
                num_lines: rows.min(u16::MAX as usize) as u16,
                num_cols: cols.min(u16::MAX as usize) as u16,
                cell_width: view.cell_w,
                cell_height: view.cell_h,
            })),
            Reply::Query(Query::CellSizePx) => out.push_str(&format!("\x1b[6;{};{}t", view.cell_h, view.cell_w)),
            Reply::Query(Query::XtVersion) => out.push_str(&format!("\x1bP>|Paneldeck {}\x1b\\", env!("CARGO_PKG_VERSION"))),
        }
    }
    out.into_bytes()
}

/// Titel eines Programms (OSC 0/2) bereinigen, bevor er in der Seitenleiste, im Fenstertitel oder über MCP erscheint:
/// ohne Steuerzeichen (C0, DEL, C1) und ohne Zeichen zur Schreibrichtung (Überschreiben/Isolieren U+202A–202E,
/// U+2066–2069 sowie die Marken U+200E/U+200F/U+061C), die die Anzeige umdrehen und einen anderen Titel vortäuschen
/// könnten, ohne Zeilen-/Absatztrenner (U+2028/2029) und unsichtbare Zeichen (U+200B–200D, U+2060, U+FEFF);
/// höchstens [`TITLE_MAX_CHARS`] Zeichen.
pub fn sanitize_title(t: &str) -> String {
    t.chars().filter(|&c| !c.is_control() && !is_hidden_format_char(c)).take(TITLE_MAX_CHARS).collect()
}

/// Zeichen, die die Anzeige umdrehen, Zeilen trennen oder unsichtbar sind (Titel, Vorschau beim Einfügen).
pub fn is_hidden_format_char(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{2028}' | '\u{2029}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}')
}

/// Eingefügten Text bereinigen wie Windows Terminal (`filterOnPaste`): Zeilenumbrüche als `\r`, alle Steuerzeichen
/// außer Tab und Zeilenumbruch entfernt – C0 (v. a. ESC: ein eingefügtes `ESC[201~` beendete sonst den Einfüge-Modus,
/// ein `ESC[13;28;13;1;0;1_` (win32-input) oder `ESC O M` wäre ein Enter an der Rückfrage vorbei), DEL und C1
/// (U+0080–U+009F, manche Programme deuten sie als Escape-Sequenzen).
pub fn paste_clean(text: &str) -> String {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    text.chars().filter(|&c| !c.is_control() || c == '\t' || c == '\r').collect()
}

/// Eingefügten Text für das Programm aufbereiten (`paste_clean`), mit Bracketed Paste eingerahmt in
/// `ESC[200~` … `ESC[201~`.
pub fn paste_payload(text: &str, bracketed: bool) -> String {
    let text = paste_clean(text);
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~")
    } else {
        text
    }
}

/// Einfügen durch den Nutzer ohne Bracketed Paste: bereinigt (`paste_clean`); ein einzelner Zeilenumbruch am Ende einer
/// sonst einzeiligen Auswahl (dreifach geklickte Zeile, „cmd\n“) fällt weg – er würde den Befehl sofort ausführen.
/// Mit Bracketed Paste bleibt er (`Session::paste_user`).
pub fn paste_user_text(text: &str) -> String {
    let mut t = paste_clean(text);
    if t.ends_with('\r') && t.matches('\r').count() == 1 {
        t.pop();
    }
    t
}

/// Bytes für das Einfügen eines Textes durch den Nutzer (unverändert aus der Zwischenablage): mit Bracketed Paste nur
/// bereinigt und gerahmt (ein Zeilenende führt dann nichts aus), sonst wie `paste_user_text`.
pub fn user_paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let text = if bracketed { paste_clean(text) } else { paste_user_text(text) };
    paste_payload(&text, bracketed).into_bytes()
}

/// Rückfrage vor dem Einfügen (`Session::paste_user`)? Nur mit Einstellung (`warn`), bei mehreren Zeilen und wenn eine
/// Shell sie ohne Bracketed Paste bekäme: diese Sitzung selbst oder – im Broadcast (`broadcast`) – vielleicht ein Ziel
/// (#220; welche Ziele, prüft die App erst dann, `App::ask_paste`).
pub fn paste_needs_ask(text: &str, bracketed: bool, warn: bool, broadcast: bool) -> bool {
    warn && (!bracketed || broadcast) && paste_line_count(&paste_user_text(text)).is_some()
}

/// Zeilen eines eingefügten Textes, wenn er Zeilenumbrüche enthält (sonst `None`): Grundlage der Rückfrage beim
/// Einfügen mehrerer Zeilen ohne Bracketed Paste – jeder Umbruch kann dann einen Befehl ausführen. Auf den schon
/// bereinigten Text anwenden (`paste_user_text`), sonst zählten als Escape-Sequenz versteckte Enter nicht.
pub fn paste_line_count(text: &str) -> Option<usize> {
    if !text.contains(['\r', '\n']) {
        return None;
    }
    Some(text.replace("\r\n", "\n").replace('\r', "\n").lines().count().max(1))
}

/// Fokusmeldung (DECSET 1004) beim Wechsel des Fokus: `CSI I` (bekommt Fokus) bzw. `CSI O` (verliert ihn), nur wenn
/// sich der Zustand ändert (`prev` = zuletzt gesehener, `None` = noch keiner) und das Programm sie angefordert hat.
pub fn focus_report(prev: Option<bool>, now: bool, mode: TermMode) -> Option<&'static [u8]> {
    if prev == Some(now) || !mode.contains(TermMode::FOCUS_IN_OUT) {
        return None;
    }
    Some(if now { b"\x1b[I" } else { b"\x1b[O" })
}

/// Umgebung jeder Shell: Terminaltyp, Farbtiefe und Name/Version des Terminals (`TERM_PROGRAM`, wie Windows Terminal,
/// iTerm2 oder WezTerm; von Programmen wie Claude Code ausgewertet).
pub fn term_env() -> Vec<(&'static str, String)> {
    vec![
        ("TERM", "xterm-256color".to_string()),
        ("COLORTERM", "truecolor".to_string()),
        ("TERM_PROGRAM", "Paneldeck".to_string()),
        ("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION").to_string()),
    ]
}

#[derive(Clone)]
pub struct Listener {
    title: Arc<Mutex<Option<String>>>,
    writer: SharedWriter,
    bell: Arc<AtomicBool>,
    /// Kopierwünsche (OSC 52) seit dem letzten Abholen.
    clipboard: Arc<Mutex<ClipboardRequest>>,
    /// Noch nicht geschriebene Antworten an das Programm, in Reihenfolge (siehe [`Reply`]).
    replies: Arc<Mutex<Vec<Reply>>>,
}

impl Listener {
    /// Listener mit Standardwerten; `Session::spawn` übernimmt die geteilten Felder per `clone`.
    pub fn new(writer: SharedWriter) -> Self {
        Listener { title: Default::default(), writer, bell: Default::default(), clipboard: Default::default(), replies: Default::default() }
    }

    /// Für Tests: schreibt ins Leere.
    #[cfg(test)]
    pub fn for_tests() -> Self {
        Listener::new(Arc::new(Mutex::new(Box::new(std::io::sink()))))
    }

    /// Ereignis der Emulation verarbeiten (Inhalt von `send_event`). Läuft im PTY-Thread, während er die Emulation
    /// gesperrt hält – deshalb wird hier nichts geschrieben, nur gesammelt.
    fn on_event(&self, event: Event) {
        match event {
            Event::Title(t) => *self.title.lock().unwrap_or_else(|e| e.into_inner()) = Some(sanitize_title(&t)),
            Event::ResetTitle => *self.title.lock().unwrap_or_else(|e| e.into_inner()) = None,
            // Antworten der Emulation (z.B. Cursorposition) zurück an die Shell – in Reihenfolge gesammelt.
            Event::PtyWrite(s) => self.push_reply(Reply::Text(s)),
            Event::ColorRequest(i, f) => self.push_reply(Reply::Color(i, f)),
            Event::TextAreaSizeRequest(f) => self.push_reply(Reply::TextAreaPx(f)),
            Event::Bell => self.bell.store(true, Ordering::Relaxed),
            // OSC 52 „Kopieren“ (Zwischenablage oder Auswahl – Windows kennt nur eine): an den UI-Thread übergeben,
            // der die Einstellung prüft und die Zwischenablage setzt. Die Verarbeitung läuft im PTY-Thread, der danach
            // ohnehin `request_repaint` aufruft.
            Event::ClipboardStore(_, text) => self.clipboard.lock().unwrap_or_else(|e| e.into_inner()).add(text),
            // Lesen der Zwischenablage durch Programme wird nie beantwortet (auch nicht für Agenten-Eingaben).
            Event::ClipboardLoad(..) => {}
            _ => {}
        }
    }

    pub fn push_reply(&self, r: Reply) {
        let mut q = self.replies.lock().unwrap_or_else(|e| e.into_inner());
        // Ein Programm, das in einer Schleife fragt, soll den Speicher nicht füllen (nach jedem Stück wird geleert).
        if q.len() < REPLIES_MAX {
            q.push(r);
        }
    }

    /// Gesammelte Antworten abholen und in Bytes umsetzen (`term` = die gesperrte Emulation dieses Listeners).
    pub fn take_reply_bytes(&self, term: &Term<Listener>, view: &Mutex<ReplyView>) -> Vec<u8> {
        let replies = std::mem::take(&mut *self.replies.lock().unwrap_or_else(|e| e.into_inner()));
        if replies.is_empty() {
            return Vec::new();
        }
        let view = view.lock().unwrap_or_else(|e| e.into_inner()).clone();
        render_replies(replies, term.colors(), &view, term.columns(), term.screen_lines())
    }

    /// Antworten an das Programm schreiben (ohne die Emulation gesperrt zu halten).
    pub fn write_out(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let _ = w.write_all(bytes);
        let _ = w.flush();
    }

    /// Gesammelte Antworten verwerfen (z. B. nach dem Wiederherstellen des alten Verlaufs: dessen Anfragen dürfen
    /// nicht an die neue Shell gehen).
    pub fn drop_replies(&self) {
        self.replies.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Höchstzahl wartender Antworten (Reihe des Listeners, ebenso die bis zum Ende eines Synchronized Update
/// zurückgehaltenen, #212); weitere Anfragen bleiben unbeantwortet.
const REPLIES_MAX: usize = 4096;

/// Emulator-Einstellungen eines Terminals. OSC 52 nur zum Kopieren: Programme dürfen die Zwischenablage
/// beschreiben, aber nie lesen (`ClipboardLoad` wird gar nicht erst ausgelöst).
/// kitty-Tastaturprotokoll an (#183): alacritty führt den Flag-Stapel und beantwortet `CSI ? u`; kodiert wird in
/// `vtkeys`.
pub fn term_config(scrollback_lines: usize) -> Config {
    Config { scrolling_history: scrollback_lines, osc52: Osc52::OnlyCopy, kitty_keyboard: true, ..Config::default() }
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        self.on_event(event);
    }
}

/// Von der Shell-Integration gemeldete Zustände.
#[derive(Default)]
pub struct ShellState {
    pub cwd: Option<String>,
    pub last_exit: Option<i32>,
    pub last_dur_ms: Option<u64>,
    /// Absolute Zeilen (ab Anfang des Verlaufs) der Prompt-Anfänge.
    pub marks: Vec<u64>,
    /// Die letzte Marke ist noch vorläufig (Prompt-Anfang bei ausstehendem Umbruch, `advance_tracked`, #231): Ihre Zeile
    /// hält noch die Ausgabezeile in Terminalbreite; erst das nächste Zeichen des Prompts entscheidet, ob er sie
    /// überschreibt oder eine Zeile tiefer beginnt. Siehe [`ShellState::prompt_start`].
    pub mark_open: bool,
    /// Beendete Befehle, die noch nicht ausgewertet wurden (Benachrichtigungen).
    pub done: Vec<CmdDone>,
    /// Monotone Zähler (nie zurückgesetzt, anders als `done`): Prompts, beendete Befehle, Ordnermeldungen.
    /// Die Agenten-Schnittstelle wartet damit auf „Prompt ist zurück“.
    pub prompt_seq: u64,
    pub done_seq: u64,
    pub cwd_seq: u64,
    /// Es kamen schon Meldungen der Shell-Integration (sonst gibt es keine Befehlsgrenzen).
    pub integration_seen: bool,
    /// Fortschritt laut Programm (OSC 9;4, #183); beim nächsten Prompt-Anfang gelöscht (Programm ohne Aufräumen beendet).
    pub progress: Option<crate::vtnotify::Progress>,
    /// Zeitpunkt der letzten Fortschrittsmeldung (`vtnotify::progress_expired`).
    pub progress_at: Option<std::time::Instant>,
    /// Benachrichtigungen von Programmen (OSC 9/777), noch nicht abgeholt; höchstens `NOTES_MAX`.
    pub notes: Vec<(String, String)>,
    pending_dur: Option<u64>,
    cmd_start: Option<std::time::Instant>,
    /// Abgeschickte Eingaben (Enter) seit dem letzten Prompt und Zeitpunkt der letzten (#57, verschachtelte Shells).
    pub enters_since_prompt: u32,
    pub last_enter: Option<std::time::Instant>,
}

/// So lange nach dem letzten Enter ohne neuen Prompt gilt eine Sitzung als „ohne Shell-Integration“ (siehe
/// [`ShellState::nested`]).
pub const NESTED_AFTER: std::time::Duration = std::time::Duration::from_millis(1500);

impl ShellState {
    /// Läuft in der Sitzung vermutlich eine Shell ohne unsere Integration (ssh, tmux, eine Unter-Shell, ein REPL)? Die
    /// Shell meldete sich schon einmal mit Marken, seitdem kam aber nach mindestens zwei abgeschickten Eingaben kein
    /// Prompt mehr: die erste startete das Programm, die weiteren gingen an dessen Prompt (#57). Nicht im Vollbild
    /// (`alt`). `run_command` liefert dann nur `quality: approx`.
    pub fn nested(&self, alt: bool) -> bool {
        self.integration_seen && !alt && self.enters_since_prompt >= 2 && self.last_enter.is_some_and(|t| t.elapsed() >= NESTED_AFTER)
    }

    /// Eine Eingabe mit Enter ging an das Programm.
    pub fn note_enter(&mut self) {
        self.enters_since_prompt = self.enters_since_prompt.saturating_add(1);
        self.last_enter = Some(std::time::Instant::now());
    }

    /// Erste Zeile des letzten Prompts nach jetzigem Stand des Bildschirms (absolut), für [`run_output`]. Ist die Marke
    /// noch vorläufig (`mark_open`), steht in ihrer Zeile noch die Ausgabe: Der Prompt beginnt dann frühestens darunter.
    /// Git Bash auf der ConPTY von Windows rechnet nach OSC 133;A oft länger am Prompt (Git-Status), als `run_command`
    /// auf Ruhe wartet (#231).
    pub fn prompt_start(&self) -> Option<u64> {
        self.marks.last().map(|m| if self.mark_open { m + 1 } else { *m })
    }
}

#[derive(Clone, Debug)]
pub struct CmdDone {
    pub exit: Option<i32>,
    pub dur_ms: Option<u64>,
}

pub struct Session {
    pub shell_state: Arc<Mutex<ShellState>>,
    pub term: Arc<Mutex<Term<Listener>>>,
    /// Aus dem Verlauf gefallene Zeilen (#197), nur unter der Sperre von `term` geändert: absolute Zeile =
    /// `dropped` + Verlaufszeilen + Bildschirmzeile, damit bleiben Marken und Positionen bei vollem Verlauf gültig.
    dropped: Arc<std::sync::atomic::AtomicU64>,
    /// `HistoryTrack::primary` des Lese-Threads (#221): ein Größenwechsel meldet die neue Verlaufslänge.
    hist_primary: Arc<std::sync::atomic::AtomicUsize>,
    /// Absolute Zeilen, die andere festhalten (`pin_abs`, z. B. `run_command`); ein Größenwechsel mit Umbruch führt sie mit
    /// (#246). Tote Einträge (Halter weg) räumt `resize` ab.
    pins: Mutex<Vec<std::sync::Weak<std::sync::atomic::AtomicU64>>>,
    writer: SharedWriter,
    master: Box<dyn MasterPty + Send>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    title: Arc<Mutex<Option<String>>>,
    exited: Arc<AtomicBool>,
    /// Glocke (BEL) seit dem letzten Abholen (`App::poll_vt`).
    pub bell: Arc<AtomicBool>,
    clipboard: Arc<Mutex<ClipboardRequest>>,
    pub cols: u16,
    pub rows: u16,
    /// Rest-Scrollwert (Bruchteil einer Zeile) für sanftes Scrollen.
    pub scroll_acc: f32,
    pub search: Option<SearchState>,
    pub shell_id: String,
    /// Gestartete Shell (mit den Argumenten der Integration): Quoting eingefügter Pfade nach der laufenden Shell (#57).
    pub spec: ShellSpec,
    pub mouse_down: Option<u8>,
    pub mouse_last: Option<(usize, usize)>,
    /// Link unter dem Mauszeiger bei gedrückter Strg-Taste: (Zeile, Start, Ende, Ziel)
    pub hover_link: Option<(usize, usize, usize, String)>,
    /// Laufende IME-Eingabe (Japanisch, Chinesisch, Koreanisch …), noch nicht übernommen; leer = keine (#248).
    pub ime_preedit: String,
    tee_on: AtomicBool,
    tee: Mutex<Vec<crate::vtkeys::TeeInput>>,
    /// Zeitpunkt der letzten Ausgabe des Programms (ms seit Programmstart) – für „Terminal ist ruhig“.
    last_activity: Arc<std::sync::atomic::AtomicU64>,
    /// Zeitpunkt der letzten Eingabe an das Programm (`write_raw`: Tasten, Einfügen, Agenten; monotone ms, 0 = noch
    /// keine). Fokusmeldungen und Antworten auf Anfragen des Programms zählen nicht.
    last_input: std::sync::atomic::AtomicU64,
    /// Der Nutzer hat seit dem letzten Absenden (Enter ohne Zusatztaste) etwas eingegeben (Tasten, Text, Einfügen,
    /// Broadcast, eingefügte Bausteine) – in einer Claude-Sitzung kann dann ein Entwurf in der Eingabezeile stehen (#447,
    /// [`Session::claude_draft`]). Eingaben von Agenten und der Warteschlange zählen nicht.
    user_typed: AtomicBool,
    /// Zeitpunkt der letzten Eingabe des Nutzers (monotone ms wie [`mono_ms`], 0 = noch keine).
    last_user_input: std::sync::atomic::AtomicU64,
    /// Die Shell meldete ihren Prompt (OSC 133;A), während noch der alternative Bildschirm oder ein Maus-Modus
    /// aktiv war – ein Vollbildprogramm ist wohl ohne Aufräumen beendet worden (Absturz, getrennte SSH-Verbindung).
    /// Mausrad und Klicks behandeln die Sitzung dann wie eine normale Shell (keine Pfeiltasten, keine Mausereignisse);
    /// die Modi selbst bleiben unangetastet. Zurückgesetzt, sobald ein Befehl abgeschickt wird (`\r` in `write_raw`)
    /// oder ein Programm Vollbild/Maus-Modus erneut einschaltet (`next_stale_modes`).
    ///
    /// Heuristik mit bekannten Fehlgriffen: Ein Multiplexer (tmux, screen, zellij), der das OSC 133;A der inneren
    /// Shell durchreicht, während er selbst im alternativen Bildschirm mit Maus-Modus läuft, sieht wie ein hängen
    /// gebliebener Zustand aus – dann bekommt er bis zur nächsten Befehlszeile bzw. zum nächsten DECSET kein Mausrad
    /// und keine Klicks. Ebenso ein Vollbildprogramm, das selbst OSC 133;A ausgibt. Ohne Shell-Integration
    /// (cmd ohne Integration, entfernte Shells) greift die Erkennung nicht.
    pub stale_modes: Arc<AtomicBool>,
    /// Job Object der Shell und all ihrer Nachfahren (#168): ordnet MCP-Aufrufer auch losgelöst dieser Sitzung zu.
    /// Wird nach dem Beenden der Shell (`Drop`) freigegeben; die Prozesse darin laufen weiter.
    job: Option<crate::platform::process::SessionJob>,
    /// PID der Shell (beim Start festgehalten; `pid()` kann am gesperrten Kind scheitern).
    shell_pid: Option<u32>,
    /// win32-input-mode (DECSET 9001) ist an: ConPTY verlangt ihn beim Start (`vtkeys::Win32ModeScanner`).
    pub win32_input: Arc<AtomicBool>,
    /// Einstellung „Umschalt+Enter = neue Zeile in PowerShell“ (vom UI-Thread je Frame gesetzt, `set_shift_enter_newline`).
    shift_enter_newline: AtomicBool,
    /// Theme und Zellgröße für Antworten an das Programm (Farb- und Größenabfragen), vom UI-Thread gepflegt.
    view: Arc<Mutex<ReplyView>>,
    /// Zuletzt gemeldeter Fokus (DECSET 1004): 0 = noch keiner, 1 = ohne Fokus, 2 = mit Fokus.
    focus_seen: AtomicU8,
    /// Vor dem Einfügen mehrerer Zeilen ohne Bracketed Paste nachfragen (Einstellung, vom UI-Thread gesetzt).
    paste_warn: AtomicBool,
    /// Eingefügter Text, der auf die Rückfrage wartet, mit `check_targets` (`take_paste_ask`).
    paste_ask: Mutex<Option<(String, bool)>>,
    /// Theme mit den von Programmen gesetzten Farben (OSC 4/10/11/12) – zwischengespeichert, solange sich Theme und
    /// Farben nicht ändern (`termview`, sonst eine Kopie je Frame).
    pub theme_cache: Mutex<Option<(Theme, Box<Colors>, Theme)>>,
    /// Konsolen-Host dieser Sitzung (#183): `"bundled"` (mitgelieferte ConPTY) oder `"system"`; `None` außerhalb von Windows.
    pub console_host: Option<&'static str>,
    /// Start dieser Shell (Wandzeit, ms seit 1970; #460 `get_session.shell.started_at`, Kennung des Laufs im Lese-Cursor).
    pub started_ms: u64,
}

/// So lange nach der letzten Eingabe des Nutzers gilt er in einer Claude-Sitzung als „tippt gerade“ (#447): Claude
/// zeichnet getippte Zeichen erst kurz danach.
pub const TYPING_GRACE_MS: u64 = 1500;

/// Was eine Eingabe für einen möglichen Entwurf in der Eingabezeile bedeutet (#447): `Some(true)` = abgeschickt (Enter
/// ohne Zusatztaste), `Some(false)` = getippt oder vom Nutzer eingefügt, `None` = zählt nicht (Loslassen einer Taste,
/// von der App eingefügter Text wie die Warteschlange, rohe Bytes).
pub fn user_input_effect(t: &crate::vtkeys::TeeInput) -> Option<bool> {
    use crate::vtkeys::{Phase, TeeInput};
    match t {
        TeeInput::Key { phase: Phase::Release, .. } => None,
        TeeInput::Key { key, mods, .. } => Some(*key == egui::Key::Enter && !mods.ctrl && !mods.alt && !mods.shift && !mods.command && !mods.mac_cmd),
        TeeInput::Text { .. } => Some(false),
        TeeInput::Paste { user: true, .. } => Some(false),
        TeeInput::Paste { user: false, .. } | TeeInput::Bytes(_) => None,
    }
}

/// Entscheidung von [`Session::claude_draft`] (#447): (Entwurf?, Merkmal „Nutzer hat getippt“ behalten?). `typed` =
/// Eingabe des Nutzers seit dem letzten Absenden, `since_ms` = Zeit seit seiner letzten Eingabe, `seen` = was die
/// Eingabezeile zeigt (`claude_input::draft_of`; `None` = nicht erkannt oder nicht geprüft).
pub fn draft_verdict(typed: bool, since_ms: u64, seen: Option<bool>) -> (bool, bool) {
    if !typed {
        return (false, false);
    }
    if since_ms < TYPING_GRACE_MS {
        return (true, true); // tippt gerade – Claude hat es vielleicht noch nicht gezeichnet
    }
    match seen {
        Some(true) => (true, true),
        Some(false) => (false, false), // leer: abgeschickt oder gelöscht
        None => (false, true),         // Eingabezeile nicht erkannt: wie vor 3.5.1 (kein Entwurf), Merkmal bleibt
    }
}

/// [`Session::input_line`] ohne Terminal: `seen` = Ergebnis der Bildschirm-Analyse (nur Claude).
pub fn input_state(typed: bool, since_ms: u64, claude: bool, seen: Option<bool>) -> (&'static str, bool) {
    let (draft, typed) = if claude { draft_verdict(typed, since_ms, seen) } else { (typed, typed) };
    match seen {
        _ if draft => ("draft", typed),
        Some(true) => ("draft", typed),
        Some(false) => ("empty", typed),
        None => ("unknown", typed),
    }
}

/// Millisekunden seit dem ersten Aufruf (monotone, billige Uhr für `last_activity`).
pub fn mono_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

pub struct SpawnOptions<'a> {
    pub shell: &'a ShellSpec,
    pub cwd: Option<&'a str>,
    /// Text, der vor dem Start der Shell in den Verlauf geschrieben wird.
    pub restore_text: Option<&'a str>,
    /// Wird direkt nach dem Start an die Shell gesendet (z.B. "claude\r").
    pub initial_input: Option<&'a str>,
    pub scrollback_lines: usize,
    /// Zusätzliche Variablen (Paneldecks eigene, Shell-Integration); gelten immer zuletzt.
    pub env: Vec<(String, String)>,
    /// Variablen von Profil, Vorlage und Sitzung (#384): vor `env` angewendet (Paneldecks eigene gewinnen), mit
    /// Voranstellen/Anhängen an den geerbten Wert und Entfernen. Geschützte Namen werden übergangen.
    pub user_env: Vec<crate::session_env::Op>,
    /// Theme und Zellgröße für Antworten (Farb-/Größenabfragen) ab dem ersten Byte, auch bevor die Sitzung gezeichnet
    /// wird (Hintergrund-Sitzungen, MCP `create_session`); `None` = Standard bis zum ersten `set_view`.
    pub view: Option<ReplyView>,
    /// Umgebung des Paneldeck-Prozesses unverändert erben statt sie mit der Registry aufzufrischen (`Settings::inherit_env`).
    pub inherit_env: bool,
}

/// Interne Variablen, die Paneldeck selbst setzt bzw. nur für einen Neustart nutzt: Ein Wert aus der Umgebung des
/// Paneldeck-Prozesses (z. B. Start aus einem Terminal eines anderen Hubs) darf nie an ein Terminal gehen – sonst fände
/// `paneldeck mcp` dort den falschen Hub. Die passenden Werte setzt `SpawnOptions::env` danach neu.
pub const INTERNAL_ENV: [&str; 12] = [
    crate::hooks::ENV_SESSION,
    // Sitzungs-Markierung unter Linux/macOS (`platform::unix_proc::JOB_ENV`)
    "PANELDECK_SESSION_JOB",
    crate::hooks::ENV_SESSION_KEY,
    crate::hooks::ENV_PORT,
    crate::hooks::ENV_TOKEN,
    crate::paths::ENV_HUB_DATA,
    crate::paths::ENV_HUB_BASE,
    "PANELDECK_UPDATE_WAIT_PID",
    "PANELDECK_UPDATE_KEEP_SESSIONS",
    // nur für Tests/Bildschirmfotos: nie an Terminals weitergeben
    "PANELDECK_UPDATE_TEST_FEED",
    "PANELDECK_SHOT",
    "PANELDECK_DEMO_",
];

/// Ist `name` eine interne Variable ([`INTERNAL_ENV`]; Einträge mit `_` am Ende sind Präfixe, z. B. `PANELDECK_DEMO_*`)?
/// Groß-/Kleinschreibung egal (Windows).
pub fn is_internal_env(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    INTERNAL_ENV.iter().any(|k| if k.ends_with('_') { n.starts_with(k) } else { n == *k })
}

/// Umgebung des Terminals setzen (#175). `cmd` bringt von portable-pty schon die Standard-Umgebung mit (Prozessumgebung,
/// darüber System- und Benutzervariablen frisch aus der Registry). `inherit`: stattdessen genau die Prozessumgebung
/// `process`. In beiden Fällen fallen die internen Variablen ([`INTERNAL_ENV`]) weg, dann gelten `TERM`/`COLORTERM`, die
/// Variablen von Profil/Vorlage/Sitzung (`user`, #384: ersetzen, voranstellen, anhängen, entfernen; nie geschützte Namen)
/// und zuletzt `extra` (Paneldecks eigene Variablen, Shell-Integration) – sie gewinnen immer.
fn apply_env(cmd: &mut CommandBuilder, inherit: bool, process: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>, user: &[crate::session_env::Op], extra: &[(String, String)]) {
    if inherit {
        cmd.env_clear();
        for (k, v) in process {
            cmd.env(k, v);
        }
    }
    let internal: Vec<String> = cmd.iter_full_env_as_str().map(|(k, _)| k.to_string()).filter(|k| is_internal_env(k)).collect();
    for k in internal {
        cmd.env_remove(k);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    let sep = crate::session_env::list_sep();
    for op in user.iter().filter(|o| !crate::session_env::is_protected(&o.name)) {
        let base = cmd.get_env(&op.name).map(|v| v.to_string_lossy().to_string());
        match crate::session_env::apply_one(&op.kind, base.as_deref(), sep) {
            Some(v) => cmd.env(&op.name, v),
            None => cmd.env_remove(&op.name),
        }
    }
    for (k, v) in extra {
        cmd.env(k, v);
    }
}

/// Umgebungsvariablen nachschlagen, wie sie ein mit `inherit`/`extra` gestartetes Programm sieht (dieselbe Umgebung wie
/// bei [`Session::spawn`] ohne `term_env`; Name ohne Groß-/Kleinschreibung). Für die Prozessliste (#243, `%NAME%` bei cmd).
pub fn child_env_lookup(inherit: bool, extra: &[(String, String)]) -> impl Fn(&str) -> Option<String> {
    let mut cmd = CommandBuilder::new("cmd");
    apply_env(&mut cmd, inherit, std::env::vars_os(), &[], extra);
    let all: Vec<(String, String)> = cmd.iter_full_env_as_str().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |name: &str| all.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
}

impl Session {
    pub fn spawn(ctx: &egui::Context, opts: SpawnOptions) -> Result<Session, String> {
        let (cols, rows) = (100u16, 30u16);
        // Mitgelieferte ConPTY (Einstellung, Dateien neben paneldeck.exe) oder die von Windows (#183).
        let (pty, want_bundled) = crate::platform::conpty::pty_system();
        let pair = pty
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| e.to_string())?;
        let console_host = crate::platform::conpty::host_of(&*pair.master);
        crate::platform::conpty::note_spawn(want_bundled, console_host);

        let mut cmd = CommandBuilder::new(&opts.shell.program);
        for a in &opts.shell.args {
            cmd.arg(a);
        }
        if let Some(cwd) = opts.cwd {
            // `\\wsl$`-Pfade ungeprüft (das Prüfen im UI-Thread könnte die WSL-VM starten und blockieren); ein
            // Netzwerkpfad nur mit kurzer Frist (#216) – antwortet die Freigabe nicht, startet die Shell im Standardordner.
            if crate::wsl::is_wsl_unc(cwd) || crate::pathfmt::dir_exists_quick(cwd, std::time::Duration::from_millis(400)) == Some(true) {
                cmd.cwd(cwd);
            }
        }
        // Umgebung (#175) und dazu Name/Version des Terminals (#183, `term_env`) vor den eigenen Variablen.
        let mut extra: Vec<(String, String)> = term_env().into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        extra.extend(opts.env.iter().cloned());
        apply_env(&mut cmd, opts.inherit_env, std::env::vars_os(), &opts.user_env, &extra);

        // Job Object der Sitzung (#168): Die Shell startet schon darin (vendored portable-pty,
        // `PROC_THREAD_ATTRIBUTE_JOB_LIST`) – kein Zeitfenster zwischen Start und Zuweisung. Ihre Nachfahren gehören
        // dann sicher zu ihr, auch losgelöst. Lehnt Windows den Job beim Start ab, wird die Shell direkt danach
        // zugewiesen (mit Nachholen schon gestarteter Kinder); scheitert auch das, bleibt der Prozessbaum.
        let job = crate::platform::process::SessionJob::new();
        // Linux/macOS: Markierung der Sitzung in der Umgebung (erben alle Nachfahren, `platform::unix_proc`).
        if let Some((k, v)) = job.as_ref().and_then(|j| j.env_var()) {
            cmd.env(k, v);
        }
        let (spawned, in_job) = crate::platform::process::spawn_in_job(job.as_ref(), || pair.slave.spawn_command(cmd));
        let child = spawned.map_err(|e| e.to_string())?;
        let job = Self::adopt_into_job(job, in_job, child.as_ref());
        let shell_pid = child.process_id();
        // Linux: eigenes Kind – der Subreaper-Aufräumer fasst es nie an (`platform::unix_proc::note_own_child`).
        #[cfg(unix)]
        if let Some(p) = shell_pid {
            crate::platform::unix_proc::note_own_child(p);
        }
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer: SharedWriter = Arc::new(Mutex::new(
            pair.master.take_writer().map_err(|e| e.to_string())?,
        ));

        let listener = Listener::new(writer.clone());
        let (title, bell, clipboard) = (listener.title.clone(), listener.bell.clone(), listener.clipboard.clone());
        let lst = listener.clone();
        let view: Arc<Mutex<ReplyView>> = Arc::new(Mutex::new(opts.view.clone().unwrap_or_default()));

        // Etwas mehr Verlauf als eingestellt: `HistoryTrack` kürzt selbst auf das Limit und zählt dabei mit (#197).
        let config = term_config(opts.scrollback_lines + HISTORY_SLACK);
        let mut term = Term::new(config, &TermSize::new(cols as usize, rows as usize), listener);
        let mut processor: Processor = Processor::new();
        let dropped = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let hist_track = HistoryTrack::new(opts.scrollback_lines, dropped.clone());
        let hist_primary = hist_track.primary_handle();

        if let Some(text) = opts.restore_text {
            let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
            hist_track.advance(&mut processor, &mut term, text.as_bytes());
            let sep = format!("\r\n\x1b[2m\u{2500}\u{2500} {} \u{2500}\u{2500}\x1b[0m\r\n", crate::state::t("wiederhergestellter Verlauf", "restored history"));
            hist_track.advance(&mut processor, &mut term, sep.as_bytes());
            // Anfragen im alten Verlauf beantwortet niemand: die neue Shell hat sie nicht gestellt.
            lst.drop_replies();
        }

        let term = Arc::new(Mutex::new(term));
        let exited = Arc::new(AtomicBool::new(false));
        let shell_state: Arc<Mutex<ShellState>> = Arc::new(Mutex::new(ShellState::default()));
        let last_activity = Arc::new(std::sync::atomic::AtomicU64::new(mono_ms()));
        let stale_modes = Arc::new(AtomicBool::new(false));
        let win32_input = Arc::new(AtomicBool::new(false));

        {
            let term = term.clone();
            let exited = exited.clone();
            let ctx = ctx.clone();
            let shell_state = shell_state.clone();
            let activity = last_activity.clone();
            let stale = stale_modes.clone();
            let win32 = win32_input.clone();
            let view = view.clone();
            // Lesen und Verarbeiten getrennt: Der Verarbeitungs-Thread muss die Frist eines „Synchronized Update“
            // (CSI ?2026h) selbst durchsetzen. vte puffert sonst nach einem abgebrochenen Update (Programm stirbt
            // mitten im Frame, `cat` einer Datei mit ESC[?2026h) bis zu 2 MiB und das Terminal zeigt nichts mehr an.
            let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(64);
            std::thread::spawn(move || {
                let mut buf = vec![0u8; READ_BUF];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    }
                }
            });
            std::thread::spawn(move || {
                use std::sync::mpsc::RecvTimeoutError;
                let mut scanner = OscScanner::default();
                // Prompt-Anfang bei „Umbruch ausstehend“, dessen Zeile erst das nächste Zeichen festlegt (`advance_tracked`).
                let mut pending_mark: Option<u64> = None;
                // Umbruch nach einer Zeile in voller Breite wie der alte conhost-Renderer (#264, nur System-ConPTY).
                let mut conhost_wrap = crate::conhost_wrap::ConhostWrap::new(console_host == Some("system"));
                let hist_track = hist_track;
                let mut win32_scan = crate::vtkeys::Win32ModeScanner::default();
                let mut kitty_guard = crate::vtkeys::KittyStackGuard::default();
                let mut osc_limit = crate::osc::OscLimit::default();
                // Antworten des Scanners, während ein „Synchronized Update“ (CSI ?2026h) puffert: vte verarbeitet den
                // Block erst an seinem Ende, dessen Antworten kämen sonst nach unseren.
                let mut deferred: Vec<Reply> = Vec::new();
                loop {
                    let msg = match processor.sync_timeout().sync_timeout() {
                        Some(deadline) => rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())),
                        None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    };
                    match msg {
                        Ok(bytes) => {
                            activity.store(mono_ms(), Ordering::Relaxed);
                            // Weniger als der Lesepuffer: die Pipe war leer, das Stück endet mit einem Frame von conhost.
                            let short_read = bytes.len() < READ_BUF;
                            // Nie beendete OSC kappen (vte puffert sie sonst ohne Grenze, #212) und den kitty-Stapel
                            // begrenzen (Absturz bei 4097 Pushes), bevor alacritty beides sieht.
                            let bytes = osc_limit.filter(&bytes);
                            let bytes = kitty_guard.filter(&bytes).into_owned();
                            // win32-input-mode gibt es nur unter ConPTY.
                            if cfg!(windows) {
                                if let Some(on) = win32_scan.feed(&bytes) {
                                    win32.store(on, Ordering::Relaxed);
                                }
                            }
                            let (events, positions) = scanner.feed_at(&bytes);
                            let replies = {
                                let mut t = term.lock().unwrap_or_else(|e| e.into_inner());
                                if processor.sync_timeout().sync_timeout().is_some_and(|d| d <= std::time::Instant::now()) {
                                    let before = primary_history(&t);
                                    processor.stop_sync(&mut *t);
                                    hist_track.settle(&mut t, before);
                                }
                                conhost_wrap.chunk_begin(&t, &bytes);
                                let mut rd = ReaderState { hs: &hist_track, pending: &mut pending_mark, lst: &lst, shell_state: &shell_state, stale: &stale, deferred: &mut deferred, kitty_guard: &mut kitty_guard, conhost_wrap: &mut conhost_wrap };
                                process_chunk(&mut processor, &mut t, &bytes, (events, positions), &mut rd);
                                conhost_wrap.chunk_end(&processor, &t, short_read);
                                release_deferred(&processor, &lst, &mut deferred);
                                lst.take_reply_bytes(&t, &view)
                            };
                            lst.write_out(&replies);
                            ctx.request_repaint();
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            let replies = {
                                let mut t = term.lock().unwrap_or_else(|e| e.into_inner());
                                let before = primary_history(&t);
                                processor.stop_sync(&mut *t);
                                hist_track.settle(&mut t, before);
                                release_deferred(&processor, &lst, &mut deferred);
                                lst.take_reply_bytes(&t, &view)
                            };
                            lst.write_out(&replies);
                            ctx.request_repaint();
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                // Restpuffer eines offenen Updates noch anzeigen.
                if processor.sync_timeout().sync_timeout().is_some() {
                    let mut t = term.lock().unwrap_or_else(|e| e.into_inner());
                    let before = primary_history(&t);
                    processor.stop_sync(&mut *t);
                    hist_track.settle(&mut t, before);
                }
                exited.store(true, Ordering::Relaxed);
                ctx.request_repaint();
            });
        }

        let session = Session {
            term,
            dropped,
            hist_primary,
            pins: Mutex::new(Vec::new()),
            shell_state,
            writer,
            master: pair.master,
            child: Mutex::new(child),
            title,
            exited,
            bell,
            clipboard,
            cols,
            rows,
            scroll_acc: 0.0,
            search: None,
            shell_id: opts.shell.id.clone(),
            spec: opts.shell.clone(),
            mouse_down: None,
            mouse_last: None,
            hover_link: None,
            ime_preedit: String::new(),
            tee_on: AtomicBool::new(false),
            tee: Mutex::new(Vec::new()),
            last_activity,
            last_input: std::sync::atomic::AtomicU64::new(0),
            user_typed: AtomicBool::new(false),
            last_user_input: std::sync::atomic::AtomicU64::new(0),
            stale_modes,
            job,
            shell_pid,
            win32_input,
            shift_enter_newline: AtomicBool::new(false),
            view,
            focus_seen: AtomicU8::new(0),
            paste_warn: AtomicBool::new(true),
            paste_ask: Mutex::new(None),
            theme_cache: Mutex::new(None),
            console_host,
            started_ms: crate::gitinfo::now_ms().max(0) as u64,
        };
        if let Some(input) = opts.initial_input {
            session.write(input.as_bytes());
        }
        Ok(session)
    }

    /// Job Object der gerade gestarteten Shell (#168): `in_job` = schon im Job gestartet (`platform::process::spawn_in_job`), sonst
    /// jetzt zuweisen (mit Nachholen schon gestarteter Kinder). `None` ohne Windows oder wenn das scheitert.
    #[cfg(windows)]
    fn adopt_into_job(job: Option<crate::platform::process::SessionJob>, in_job: bool, child: &(dyn Child + Send + Sync)) -> Option<crate::platform::process::SessionJob> {
        let job = job?;
        if in_job {
            return Some(job);
        }
        let (h, pid) = (child.as_raw_handle()?, child.process_id()?);
        job.adopt(h, pid).then_some(job)
    }

    /// Linux/macOS: die Shell merken (Prozessbaum ab ihr; die Markierung steckt schon in ihrer Umgebung).
    #[cfg(unix)]
    fn adopt_into_job(job: Option<crate::platform::process::SessionJob>, _in_job: bool, child: &(dyn Child + Send + Sync)) -> Option<crate::platform::process::SessionJob> {
        let job = job?;
        job.adopt_pid(child.process_id()?).then_some(job)
    }

    /// Job Object herausnehmen (Schließen/Neustart, #218): Der Hub behält es, solange noch Prozesse darin laufen, damit
    /// er sie weiter dieser Sitzung zuordnen kann (`closing::Retired`). Danach hat die Sitzung keinen Job mehr.
    pub fn take_job(&mut self) -> Option<crate::platform::process::SessionJob> {
        self.job.take()
    }

    /// Kennung des Job Objects dieser Sitzung (#168), `None` ohne Job (dann zählt nur der Prozessbaum).
    pub fn job_key(&self) -> Option<u64> {
        self.job.as_ref().map(|j| j.key())
    }

    /// Prozesse der Sitzung, die ihr Schließen überleben würden (#168): im Job, aber weder die Shell noch an ihrer
    /// Konsole (z. B. per `Start-Process` gestartet, ein GUI-Programm). Leer ohne Job.
    /// `info`: Prozessnamen/Fenster, für mehrere Sitzungen einmal ermittelt (`platform::process::ProcInfo::default()`).
    pub fn lingering(&self, info: &crate::platform::process::ProcInfo) -> Vec<crate::platform::process::JobProc> {
        self.job.as_ref().map(|j| crate::platform::process::lingering(j, self.shell_pid, info)).unwrap_or_default()
    }

    /// Alle Prozesse im Job der Sitzung beenden („Alle beenden“, #168). `false` ohne Job.
    pub fn end_job(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.terminate_all())
    }

    /// Prozessliste (#243): Alles im Job endet, wenn er geschlossen wird (auch beim Absturz des Hubs). `false` ohne Job.
    pub fn kill_on_close(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.kill_on_close())
    }

    /// Laufen im Job noch Prozesse außer der Shell und den Konsolen-Hosts (#243: Nachfahren, die das Ende der Shell
    /// überlebt haben)? `false` ohne Job.
    pub fn job_has_leftovers(&self) -> bool {
        let Some(j) = self.job.as_ref() else { return false };
        // Schnell: Job leer (bzw. nur die Shell) – dann ohne Prozessnamen.
        if j.pids().is_some_and(|p| p.iter().all(|p| Some(*p) == self.shell_pid)) {
            return false;
        }
        !crate::platform::process::lingering(j, self.shell_pid, &crate::platform::process::ProcInfo::default()).is_empty()
    }

    /// Den ganzen Prozessbaum beenden (#243): Job Object (Windows) bzw. Prozessgruppe (Unix), sonst nur das Kind.
    pub fn kill_tree(&self) -> bool {
        if self.end_job() {
            return true;
        }
        if self.shell_pid.is_some_and(crate::platform::process::kill_group) {
            return true;
        }
        self.child.try_lock().is_ok_and(|mut c| c.kill().is_ok())
    }

    /// Exit-Code des Kindprozesses, sobald er beendet ist (`None`, solange er läuft oder der Code unbekannt ist).
    pub fn exit_code(&self) -> Option<u32> {
        self.child.try_lock().ok().and_then(|mut c| c.try_wait().ok().flatten()).map(|s| s.exit_code())
    }

    /// Ausgabe leeren (Prozessliste, #243): Bildschirm und Verlauf; die gelöschten Zeilen zählen als verworfen, damit
    /// absolute Zeilennummern weiter steigen.
    pub fn clear_output(&self) {
        use alacritty_terminal::vte::ansi::{ClearMode, Handler};
        let mut t = self.term.lock().unwrap_or_else(|e| e.into_inner());
        if t.mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN) {
            t.clear_screen(ClearMode::All);
            return;
        }
        t.clear_screen(ClearMode::All);
        let h = t.grid().history_size();
        t.clear_screen(ClearMode::Saved);
        t.goto(0, 0);
        t.selection = None;
        self.dropped.fetch_add(h as u64, Ordering::Relaxed);
        self.hist_primary.store(0, Ordering::Relaxed);
    }

    pub fn write(&self, bytes: &[u8]) {
        if self.tee_on.load(Ordering::Relaxed) {
            self.tee.lock().unwrap_or_else(|e| e.into_inner()).push(crate::vtkeys::TeeInput::Bytes(bytes.to_vec()));
        }
        self.write_raw(bytes);
    }

    /// Wie `write`, aber ohne Broadcast-Mitschnitt: Eingaben eines Agenten dürfen nicht in fremden Terminals landen.
    pub fn write_raw(&self, bytes: &[u8]) {
        // Ein Befehl wird abgeschickt: die Shell verlässt ihren Prompt (siehe `stale_modes`).
        if bytes.contains(&b'\r') {
            self.stale_modes.store(false, Ordering::Relaxed);
            self.shell_state.lock().unwrap_or_else(|e| e.into_inner()).note_enter();
        }
        if !bytes.is_empty() {
            self.last_input.store(mono_ms().max(1), Ordering::Relaxed);
        }
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let _ = w.write_all(bytes);
        let _ = w.flush();
    }

    /// Zeitpunkt der letzten Eingabe an das Programm (monotone ms wie [`mono_ms`], 0 = noch keine): Tasten, Einfügen,
    /// Eingaben von Agenten – nicht Fokusmeldungen oder Antworten auf Anfragen.
    pub fn input_stamp(&self) -> u64 {
        self.last_input.load(Ordering::Relaxed)
    }

    /// Eingabe eines Agenten: Text wie eingefügt (Bracketed Paste, falls angefordert), optional mit Enter, in EINEM
    /// Schreibvorgang, ohne Broadcast; scrollt vorher ans Ende.
    pub fn send_text_agent(&self, text: &str, submit: bool) {
        let bracketed = {
            let mut t = self.term.lock().unwrap_or_else(|e| e.into_inner());
            t.scroll_display(alacritty_terminal::grid::Scroll::Bottom);
            t.mode().contains(TermMode::BRACKETED_PASTE)
        };
        let mut out: Vec<u8> = paste_payload(text, bracketed).into_bytes();
        if submit {
            out.push(b'\r');
        }
        self.write_raw(&out);
    }

    /// Wie lange das Programm schon nichts mehr ausgegeben hat.
    pub fn quiet_for(&self) -> std::time::Duration {
        std::time::Duration::from_millis(mono_ms().saturating_sub(self.last_activity.load(Ordering::Relaxed)))
    }

    /// Zeitpunkt der letzten Ausgabe (monotone ms); ändert sich mit jeder Ausgabe (Suche, #250).
    pub fn output_stamp(&self) -> u64 {
        self.last_activity.load(Ordering::Relaxed)
    }

    /// Aus dem Verlauf gefallene Zeilen (absolute Zeile von Verlaufszeile 0); unter der Sperre von `term` lesen.
    pub fn hist_base(&self) -> u64 {
        self.base()
    }

    /// Prozess-ID der Shell dieser Sitzung (Kind des Pseudo-Terminals).
    pub fn pid(&self) -> Option<u32> {
        self.child.try_lock().ok().and_then(|c| c.process_id())
    }

    /// Prozess-ID der Shell, beim Start festgehalten (anders als [`Session::pid`] ohne Sperre).
    pub fn shell_pid(&self) -> Option<u32> {
        self.shell_pid
    }

    /// Wie Tasten gerade kodiert werden (Cursor-/Ziffernblock-Modus, win32-input-mode, kitty-Flags).
    pub fn key_mode(&self) -> crate::vtkeys::KeyMode {
        let mode = *self.term.lock().unwrap_or_else(|e| e.into_inner()).mode();
        let mut m = crate::vtkeys::KeyMode::new(mode, self.win32_input.load(Ordering::Relaxed));
        m.shift_enter_win32 = self.shift_enter_newline.load(Ordering::Relaxed) && is_powershell(&self.shell_id);
        m
    }

    /// Einstellung „Umschalt+Enter = neue Zeile in PowerShell“ übernehmen (UI-Thread; wirkt nur in PowerShell-Sitzungen).
    pub fn set_shift_enter_newline(&self, on: bool) {
        self.shift_enter_newline.store(on, Ordering::Relaxed);
    }

    pub fn alt_screen(&self) -> bool {
        self.term.lock().unwrap_or_else(|e| e.into_inner()).mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN)
    }

    /// Absolute Zeilennummer (ab Anfang des Verlaufs) der Cursorzeile.
    pub fn abs_cursor_line(&self) -> u64 {
        let t = self.term.lock().unwrap_or_else(|e| e.into_inner());
        cursor_abs_in(&t, self.base())
    }

    /// Aus dem Verlauf gefallene Zeilen (Anfang der absoluten Zählung); nur unter der Sperre von `term` lesen.
    fn base(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Terminal-Zeilen von `from` bis `to` (absolut, einschließlich), je Zeile ein Eintrag, ohne Leerraum am Zeilenende.
    pub fn lines_abs(&self, from: u64, to: u64) -> Vec<String> {
        let t = self.term.lock().unwrap_or_else(|e| e.into_inner());
        lines_abs_in(&t, self.base(), from, to)
    }

    /// Ausgabe eines `run_command` (MCP) aus dem Terminalinhalt, siehe [`run_output`].
    /// `eol_mark`: die Shell ist zsh (#57) – die PROMPT_EOL_MARK einer Ausgabe ohne Zeilenende fällt weg.
    pub fn run_output(&self, cmd: &str, start_abs: u64, mark0: Option<u64>, mark: Option<u64>, advanced: bool, eol_mark: bool) -> RunOutput {
        let t = self.term.lock().unwrap_or_else(|e| e.into_inner());
        run_output_eol(&t, self.base(), cmd, start_abs, mark0, mark, advanced, eol_mark)
    }

    // Die letzten Zeilen des Verlaufs liest `readcursor::session_tail` (#460: mit Cursor-Position unter derselben Sperre).

    /// Nur der sichtbare Bildschirm (unabhängig davon, wie weit der Nutzer gescrollt hat).
    pub fn screen_text(&self) -> String {
        let t = self.term.lock().unwrap_or_else(|e| e.into_inner());
        let g = t.grid();
        let text = t.bounds_to_string(Point::new(Line(0), Column(0)), Point::new(Line(g.screen_lines() as i32 - 1), Column(g.columns() - 1)));
        let mut lines: Vec<&str> = text.lines().map(|l| l.trim_end()).collect();
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        lines.join("\n")
    }

    /// Eingaben mitschneiden (für Broadcast an andere Terminals).
    pub fn set_tee(&self, on: bool) {
        self.tee_on.store(on, Ordering::Relaxed);
        if !on {
            self.tee.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
    }

    /// Wie `write`, aber der Broadcast bekommt die Eingabe selbst (`tee`), damit jedes Ziel sie mit seinem eigenen
    /// Tastenmodus kodiert.
    pub fn write_input(&self, bytes: &[u8], tee: crate::vtkeys::TeeInput) {
        // Eingabe des Nutzers (Tastatur, Einfügen; nicht `send_text` der App): möglicher Entwurf (#447).
        if !bytes.is_empty() {
            if let Some(submit) = user_input_effect(&tee) {
                self.note_user_input(submit);
            }
        }
        if self.tee_on.load(Ordering::Relaxed) {
            self.tee.lock().unwrap_or_else(|e| e.into_inner()).push(tee);
        }
        if !bytes.is_empty() {
            self.write_raw(bytes);
        }
    }

    /// Der Nutzer hat etwas eingegeben (`submit`: abgeschickt mit Enter) – für [`Session::claude_draft`] (#447).
    pub fn note_user_input(&self, submit: bool) {
        self.last_user_input.store(mono_ms().max(1), Ordering::Relaxed);
        self.user_typed.store(!submit, Ordering::Relaxed);
    }

    /// Eingaben des Nutzers aus dem Broadcast (#220) in dieser Reihenfolge vermerken.
    pub fn note_user_tee(&self, items: &[crate::vtkeys::TeeInput]) {
        for submit in items.iter().filter_map(user_input_effect) {
            self.note_user_input(submit);
        }
    }

    /// Steht in der Eingabezeile von Claude Code wohl ein Entwurf des Nutzers (#447)? Nur, wenn der Nutzer seit dem
    /// letzten Absenden etwas eingegeben hat und dann entweder gerade noch tippt (innerhalb von [`TYPING_GRACE_MS`] –
    /// Claude hat es vielleicht noch nicht gezeichnet) oder die Eingabezeile Text zeigt (`claude_input::draft_of`).
    /// Zeigt sie sich leer, gilt der Entwurf als erledigt. Erkennt die Analyse keine Eingabezeile, ist es kein Entwurf
    /// (wie vor 3.5.1). Nur für Sitzungen, in denen Claude läuft, aussagekräftig.
    pub fn claude_draft(&self) -> bool {
        let typed = self.user_typed.load(Ordering::Relaxed);
        if !typed {
            return false;
        }
        let since = mono_ms().saturating_sub(self.last_user_input.load(Ordering::Relaxed));
        let seen = if since < TYPING_GRACE_MS {
            None
        } else {
            let t = self.term.lock().unwrap_or_else(|e| e.into_inner());
            crate::claude_input::draft_of(&t)
        };
        let (draft, keep) = draft_verdict(typed, since, seen);
        if !keep {
            self.user_typed.store(false, Ordering::Relaxed);
        }
        draft
    }

    /// Zustand der Eingabezeile für Agenten (#462): `empty`, `draft` oder `unknown`, dazu ob der Nutzer seit dem letzten
    /// Absenden etwas eingegeben hat. Ändert nichts, liefert nie den Text. In einer Shell ist nur bekannt, was der Nutzer
    /// getippt hat; sonst `unknown`.
    pub fn input_line(&self, claude: bool) -> (&'static str, bool) {
        let typed = self.user_typed.load(Ordering::Relaxed);
        let seen = claude.then(|| crate::claude_input::draft_of(&self.term.lock().unwrap_or_else(|e| e.into_inner()))).flatten();
        input_state(typed, mono_ms().saturating_sub(self.last_user_input.load(Ordering::Relaxed)), claude, seen)
    }

    pub fn take_tee(&self) -> Vec<crate::vtkeys::TeeInput> {
        std::mem::take(&mut *self.tee.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Text wie eingefügt senden (Bracketed Paste, falls die Anwendung es anfordert).
    pub fn send_text(&self, text: &str, submit: bool) {
        let bracketed = self.bracketed_paste();
        // Steuerzeichen filtern (siehe `paste_payload`). Der Broadcast bekommt den Text, nicht die für diese Sitzung
        // gerahmten Bytes: jedes Ziel rahmt ihn selbst (#220).
        self.write_input(paste_payload(text, bracketed).as_bytes(), crate::vtkeys::TeeInput::Paste { text: text.to_string(), user: false });
        if submit {
            self.write(b"\r");
        }
    }

    /// Das Programm hat Bracketed Paste (DECSET 2004) eingeschaltet.
    pub fn bracketed_paste(&self) -> bool {
        self.term.lock().unwrap_or_else(|e| e.into_inner()).mode().contains(TermMode::BRACKETED_PASTE)
    }

    /// Einfügen durch den Nutzer (Strg+V, Rechtsklick): mehrere Zeilen ohne Bracketed Paste warten auf die Rückfrage
    /// (Einstellung „Vor dem Einfügen mehrerer Zeilen nachfragen“, `take_paste_ask`), alles andere geht sofort.
    /// Im Broadcast (#220) zählen auch die Ziele: Hat diese Sitzung Bracketed Paste, wartet der Text trotzdem mit
    /// `check_targets` = `true` – die App prüft dann erst die Ziele (`App::ask_paste`) und fügt sofort ein, wenn alle
    /// Bracketed Paste haben. Gewartet wird mit dem unveränderten Text.
    pub fn paste_user(&self, text: &str) {
        let warn = self.paste_warn.load(Ordering::Relaxed);
        let bracketed = self.bracketed_paste();
        if paste_needs_ask(text, bracketed, warn, self.tee_on.load(Ordering::Relaxed)) {
            *self.paste_ask.lock().unwrap_or_else(|e| e.into_inner()) = Some((text.to_string(), bracketed));
            return;
        }
        self.paste_now(text);
    }

    /// Eingefügten Text des Nutzers (unverändert, wie aus der Zwischenablage) senden: ans Ende scrollen, Auswahl
    /// aufheben, aufbereiten und rahmen wie `user_paste_bytes`. Der Broadcast bekommt den Text selbst
    /// (`TeeInput::Paste`), damit jedes Ziel ihn mit seinem eigenen Bracketed-Paste-Modus aufbereitet (#220).
    pub fn paste_now(&self, text: &str) {
        let bracketed = {
            let mut t = self.term.lock().unwrap_or_else(|e| e.into_inner());
            if t.grid().display_offset() > 0 {
                t.scroll_display(alacritty_terminal::grid::Scroll::Bottom);
            }
            t.selection = None;
            t.mode().contains(TermMode::BRACKETED_PASTE)
        };
        self.write_input(&user_paste_bytes(text, bracketed), crate::vtkeys::TeeInput::Paste { text: text.to_string(), user: true });
    }

    /// Text, der auf die Rückfrage vor dem Einfügen wartet (einmal abholen), und ob die Rückfrage nur von den
    /// Broadcast-Zielen abhängt (`check_targets`, siehe `paste_user`).
    pub fn take_paste_ask(&self) -> Option<(String, bool)> {
        self.paste_ask.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Einstellung „Vor dem Einfügen mehrerer Zeilen nachfragen“ übernehmen (UI-Thread, jedes Frame).
    pub fn set_paste_warn(&self, on: bool) {
        self.paste_warn.store(on, Ordering::Relaxed);
    }

    /// Fokus der Sitzung (Bereich fokussiert und Fenster im Vordergrund) melden, jedes Frame: Beim Wechsel bekommt
    /// ein Programm, das Fokusmeldungen angefordert hat (DECSET 1004), `CSI I` bzw. `CSI O`.
    pub fn report_focus(&self, focused: bool) {
        let now = if focused { 2 } else { 1 };
        let prev = match self.focus_seen.swap(now, Ordering::Relaxed) {
            0 => None,
            p => Some(p == 2),
        };
        if prev == Some(focused) {
            return;
        }
        let mode = *self.term.lock().unwrap_or_else(|e| e.into_inner()).mode();
        if let Some(seq) = focus_report(prev, focused, mode) {
            // Ohne Broadcast-Mitschnitt und ohne `stale_modes` anzufassen.
            let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let _ = w.write_all(seq);
            let _ = w.flush();
        }
    }

    /// Theme und Zellgröße (physische Pixel) für Antworten an das Programm übernehmen (UI-Thread, beim Zeichnen).
    pub fn set_view(&self, theme: &Theme, cell_w: u16, cell_h: u16) {
        let mut v = self.view.lock().unwrap_or_else(|e| e.into_inner());
        if v.theme != *theme {
            v.theme = theme.clone();
        }
        if (v.cell_w, v.cell_h) != (cell_w, cell_h) {
            v.cell_w = cell_w;
            v.cell_h = cell_h;
            drop(v);
            // Unter Windows wertet ConPTY die Pixelgröße nicht aus; ein Größenwechsel ohne neue Zeilen/Spalten löste
            // dort nur ein Neuzeichnen aus. Sonst (Unix) bekommt das Programm die neue Pixelgröße (TIOCSWINSZ).
            #[cfg(not(windows))]
            {
                let _ = self.master.resize(self.pty_size());
            }
        }
    }

    /// Wie `set_view`, aber vom App-Thread für alle Sitzungen (jedes Frame): das Theme immer, die Zellgröße nur, solange
    /// die Sitzung noch nie gezeichnet wurde. Gezeichnete Sitzungen setzt `termview` mit dem Pixelmaßstab ihres Fensters
    /// (ein abgedocktes Fenster auf einem anderen Monitor hat einen anderen) – sonst wechselte die Größe jedes Frame.
    pub fn seed_view(&self, theme: &Theme, cell_w: u16, cell_h: u16) {
        let (w, h) = {
            let v = self.view.lock().unwrap_or_else(|e| e.into_inner());
            if v.cell_w == 0 && v.cell_h == 0 { (cell_w, cell_h) } else { (v.cell_w, v.cell_h) }
        };
        self.set_view(theme, w, h);
    }

    /// Größe für das Pseudo-Terminal: Zeilen/Spalten und die Pixelgröße des Textbereichs (0, solange unbekannt).
    fn pty_size(&self) -> PtySize {
        let v = self.view.lock().unwrap_or_else(|e| e.into_inner());
        PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: self.cols.saturating_mul(v.cell_w),
            pixel_height: self.rows.saturating_mul(v.cell_h),
        }
    }

    /// Zeichen einer sichtbaren Zeile (nach Spalten, Platzhalterzellen als Leerzeichen).
    pub fn row_chars(&self, viewport_row: usize) -> Vec<char> {
        let t = self.term.lock().unwrap_or_else(|e| e.into_inner());
        let off = t.grid().display_offset() as i32;
        let line = alacritty_terminal::index::Line(viewport_row as i32 - off);
        if viewport_row >= self.rows as usize {
            return vec![];
        }
        (0..t.grid().columns())
            .map(|c| {
                let cell = &t.grid()[line][alacritty_terminal::index::Column(c)];
                if cell.flags.contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER) || cell.c == '\0' { ' ' } else { cell.c }
            })
            .collect()
    }

    /// Kopierwunsch eines Programms (OSC 52) abholen, falls einer wartet.
    pub fn take_clipboard(&self) -> Option<ClipboardRequest> {
        let req = std::mem::take(&mut *self.clipboard.lock().unwrap_or_else(|e| e.into_inner()));
        (!req.is_empty()).then_some(req)
    }

    pub fn title(&self) -> Option<String> {
        self.title.lock().unwrap_or_else(|e| e.into_inner()).clone().filter(|t| !t.trim().is_empty())
    }

    pub fn has_exited(&self) -> bool {
        if self.exited.load(Ordering::Relaxed) {
            return true;
        }
        // Unter ConPTY kommt das EOF am Ausgabekanal erst mit ClosePseudoConsole – also den Prozess selbst fragen.
        let gone = self.child.try_lock().is_ok_and(|mut c| matches!(c.try_wait(), Ok(Some(_))));
        if gone {
            self.exited.store(true, Ordering::Relaxed);
        }
        gone
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let (cols, rows) = (cols.max(2), rows.max(1));
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        {
            let mut t = self.term.lock().unwrap_or_else(|e| e.into_inner());
            // Umbruch (#246): Neue Breite → der Hauptbildschirm wird neu umbrochen, die Zahl der Zeilen davor ändert sich.
            // Prompt-Marken und festgehaltene Zeilen (`pin_abs`) über ihre logische Zeile mitführen (gleiche Reihenfolge der
            // Sperren wie der Lese-Thread: erst `term`, dann `shell_state`). Im alternativen Bildschirm ist der
            // Hauptbildschirm nicht erreichbar; dort bleiben die Zeilen, wie sie sind.
            let mut st = self.shell_state.lock().unwrap_or_else(|e| e.into_inner());
            let mut pins = self.pins.lock().unwrap_or_else(|e| e.into_inner());
            pins.retain(|p| p.strong_count() > 0);
            let held: Vec<Arc<std::sync::atomic::AtomicU64>> = pins.iter().filter_map(|p| p.upgrade()).collect();
            drop(pins);
            let mut abs: Vec<u64> = st.marks.clone();
            abs.extend(held.iter().map(|p| p.load(Ordering::Relaxed)));
            let now = resize_keeping(&mut t, self.base(), cols as usize, rows as usize, &abs);
            let (marks_new, pins_new) = now.split_at(st.marks.len());
            let mut marks: Vec<u64> = marks_new.iter().flatten().copied().collect();
            marks.sort_unstable();
            marks.dedup();
            st.marks = marks;
            drop(st);
            // aus dem Verlauf gefallen: oberste Verlaufszeile
            for (p, v) in held.iter().zip(pins_new) {
                p.store(v.unwrap_or(self.base()), Ordering::Relaxed);
            }
            HistoryTrack::resized(&self.hist_primary, &t);
        }
        let _ = self.master.resize(self.pty_size());
    }

    /// Absolute Zeile festhalten, die über Größenwechsel mit Umbruch gültig bleiben soll (#246): `AbsPin::get` liefert die
    /// Zeile, in der derselbe Inhalt danach steht. Freigegeben wird sie mit dem letzten `AbsPin`.
    pub fn pin_abs(&self, abs: u64) -> AbsPin {
        let p = Arc::new(std::sync::atomic::AtomicU64::new(abs));
        let mut pins = self.pins.lock().unwrap_or_else(|e| e.into_inner());
        // Lese-Cursor (#460) halten viele Marken: freigegebene nicht erst beim nächsten Größenwechsel wegräumen.
        if pins.len() >= 256 {
            pins.retain(|p| p.strong_count() > 0);
        }
        pins.push(Arc::downgrade(&p));
        AbsPin(p)
    }

    /// Gesamten Verlauf (Scrollback + sichtbarer Bereich) als Text, auf `max_lines` begrenzt.
    pub fn dump_text(&self, max_lines: usize) -> String {
        let term = self.term.lock().unwrap_or_else(|e| e.into_inner());
        let grid = term.grid();
        let top = grid.topmost_line();
        let bottom = grid.bottommost_line();
        let text = term.bounds_to_string(
            Point::new(top, Column(0)),
            Point::new(bottom, Column(grid.columns() - 1)),
        );
        let mut lines: Vec<&str> = text.lines().map(|l| l.trim_end()).collect();
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        let start = lines.len().saturating_sub(max_lines);
        let _ = Line(0);
        lines[start..].join("\n")
    }

    /// Verlauf (Scrollback) leeren, der Bildschirm bleibt (Aufräumen, #307). Die verworfenen Zeilen zählen wie bei CSI 3J
    /// als aus dem Verlauf gefallen (#197), damit absolute Zeilen (Marken, `run_command`) gültig bleiben. Im alternativen
    /// Bildschirm ist der Verlauf des Hauptbildschirms nicht erreichbar: dann `false` und nichts geändert.
    pub fn clear_history(&self) -> bool {
        let mut term = self.term.lock().unwrap_or_else(|e| e.into_inner());
        if term.mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN) {
            return false;
        }
        let h = term.grid().history_size();
        term.grid_mut().clear_history();
        self.dropped.fetch_add(h as u64, Ordering::Relaxed);
        self.hist_primary.store(0, Ordering::Relaxed);
        true
    }
}

/// Setzt alle von Programmen geänderten Farben zurück (nach RIS, `OscEvent::FullReset`).
const RIS_COLOR_RESET: &[u8] = b"\x1b]104\x07\x1b]110\x07\x1b]111\x07\x1b]112\x07";

/// Zurückgehaltene Antworten des Scanners einreihen, sobald kein Synchronized Update mehr puffert.
fn release_deferred(processor: &Processor, lst: &Listener, deferred: &mut Vec<Reply>) {
    if processor.sync_timeout().sync_timeout().is_none() {
        for r in deferred.drain(..) {
            lst.push_reply(r);
        }
    }
}

/// Zustand des Lese-Threads, den [`process_chunk`] über die Stücke hinweg braucht.
struct ReaderState<'a> {
    /// Verlaufszähler (#197): jede Ausgabe läuft hierüber, damit absolute Zeilen stimmen.
    hs: &'a HistoryTrack,
    /// Offene Prompt-Marke bei „Umbruch ausstehend“ (#193, `advance_tracked`).
    pending: &'a mut Option<u64>,
    lst: &'a Listener,
    shell_state: &'a Arc<Mutex<ShellState>>,
    stale: &'a AtomicBool,
    /// Antworten des Scanners, die auf das Ende eines Synchronized Update warten.
    deferred: &'a mut Vec<Reply>,
    kitty_guard: &'a mut crate::vtkeys::KittyStackGuard,
    /// Umbruch wie conhost nach einer Zeile in voller Breite (#264).
    conhost_wrap: &'a mut crate::conhost_wrap::ConhostWrap,
}

/// Ein Stück Programmausgabe durch die Emulation schicken (PTY-Thread, Emulation gesperrt). `scanned` = Ereignisse und
/// ihre Positionen aus `OscScanner::feed_at` für genau diese Bytes. Die Emulation läuft über `advance_tracked`
/// (Prompt-Marken bei ausstehendem Umbruch, gezählte verworfene Verlaufszeilen); Antworten landen in der Reihe des
/// Listeners (`rd.lst`), Meldungen der Shell-Integration in `rd.shell_state`.
fn process_chunk<T: EventListener>(processor: &mut Processor, t: &mut Term<T>, bytes: &[u8], scanned: (Vec<OscEvent>, Vec<usize>), rd: &mut ReaderState) {
    let (events, positions) = scanned;
    let ReaderState { hs, pending, lst, shell_state, stale, deferred, kitty_guard, conhost_wrap } = rd;
    let (hs, lst, stale) = (*hs, *lst, *stale);
    advance_tracked(processor, t, hs, bytes, events, positions, pending, shell_state, conhost_wrap, |ev, p, t| {
        match ev {
            OscEvent::FullReset => {
                // Nach RIS die Farben des Themes: Palette (OSC 104), Vorder-/Hintergrund, Cursor (OSC 110–112). Die
                // kitty-Stapel hat alacritty geleert (der Wächter hat RIS schon selbst gesehen; hier nur zur Sicherheit).
                hs.advance(p, t, RIS_COLOR_RESET);
                kitty_guard.reset();
            }
            OscEvent::Query(q) => {
                // In die Reihe der Antworten: nach allem, was davor im Strom stand – während eines Synchronized Update
                // erst nach dem Block (`release_deferred`).
                if p.sync_timeout().sync_timeout().is_some() {
                    // Begrenzt (#212): Ein Programm kann den Block mit immer neuen `?2026h` endlos offen halten.
                    if deferred.len() < REPLIES_MAX {
                        deferred.push(Reply::Query(*q));
                    }
                } else {
                    // Ein Block, der in diesem Stück endete: dessen zurückgehaltene Antworten zuerst.
                    release_deferred(p, lst, deferred);
                    lst.push_reply(Reply::Query(*q));
                }
            }
            _ => {
                let was = stale.load(Ordering::Relaxed);
                stale.store(next_stale_modes(was, ev, *t.mode()), Ordering::Relaxed);
                if kitty_left_at_prompt(ev, *t.mode()) {
                    hs.advance(p, t, KITTY_RESET);
                    // Während eines Synchronized Update puffert vte nur: `t.mode()` ist der Stand vor dem Block, der
                    // Bildschirm am Prompt unbekannt. Dann nicht zurücksetzen – zu hoch zählen ist sicher (#183 Review 3).
                    if p.sync_timeout().sync_timeout().is_none() {
                        kitty_guard.cleared(t.mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN));
                    }
                }
            }
        }
    });
}

/// Meldet die Shell ihren Prompt, obwohl noch der alternative Bildschirm oder ein Maus-Modus aktiv ist?
/// Dann ist das Vollbildprogramm ohne Aufräumen beendet worden (`Session::stale_modes`).
pub fn prompt_with_stale_modes(mode: alacritty_terminal::term::TermMode) -> bool {
    use alacritty_terminal::term::TermMode;
    mode.intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE)
}

/// Neuer Wert von `Session::stale_modes` nach einem Ereignis im Ausgabestrom (`mode` = Modus der Emulation, nachdem
/// alles bis einschließlich der Sequenz verarbeitet ist):
/// - Prompt-Anfang (OSC 133;A): gesetzt, wenn dabei noch Vollbild/Maus-Modus aktiv ist, sonst gelöscht.
/// - Ein Programm schaltet Vollbild oder Maus-Modus ein (DECSET 47/1047/1049/1000/1002/1003): gelöscht – auch wenn
///   sich kein Modus-Bit ändert (1049h im schon aktiven alternativen Bildschirm). So hängt der Zustand nicht, wenn ein
///   Vollbildprogramm ohne abgeschickte Befehlszeile startet (Tastenkürzel der Shell, mc nach Strg+O) oder der Prompt
///   erst nach dem Enter eintraf.
/// - Sonst unverändert.
pub fn next_stale_modes(prev: bool, ev: &OscEvent, mode: alacritty_terminal::term::TermMode) -> bool {
    match ev {
        OscEvent::PromptStart => prompt_with_stale_modes(mode),
        OscEvent::FullscreenModeSet => false,
        _ => prev,
    }
}

/// PowerShell-Sitzung (Windows PowerShell oder PowerShell 7)? Nur dort gilt die Umschalt+Enter-Einstellung.
pub fn is_powershell(shell_id: &str) -> bool {
    matches!(shell_id, "powershell" | "pwsh")
}

/// Verwirft den ganzen kitty-Flag-Stapel (`CSI < 65535 u`). Nur auf 0 setzen (`CSI = 0 u`) ließe den Stapel stehen:
/// ein späteres Pop holte alte Flags zurück.
pub const KITTY_RESET: &[u8] = b"\x1b[<65535u";

/// Meldet die Shell ihren Prompt (OSC 133;A), während noch kitty-Tastaturflags gesetzt sind, hat das Programm sie
/// nicht zurückgenommen (Absturz, abgeschossen). Ohne Rücksetzen kämen Esc, Strg+C und Strg+Buchstabe als CSI u bei
/// der Shell an. Dann verwirft der Lese-Thread den Stapel (`KITTY_RESET`).
pub fn kitty_left_at_prompt(ev: &OscEvent, mode: alacritty_terminal::term::TermMode) -> bool {
    *ev == OscEvent::PromptStart && mode.intersects(alacritty_terminal::term::TermMode::KITTY_KEYBOARD_PROTOCOL)
}

/// Höchstzahl wartender Benachrichtigungen je Sitzung (`ShellState::notes`).
const NOTES_MAX: usize = 8;

fn apply_events(state: &Arc<Mutex<ShellState>>, events: Vec<OscEvent>, abs_line: u64) {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    for ev in events {
        st.integration_seen |= ev.is_integration();
        match ev {
            OscEvent::PromptStart => {
                st.prompt_seq += 1;
                st.enters_since_prompt = 0;
                st.progress = None;
                if st.marks.last() != Some(&abs_line) {
                    st.marks.push(abs_line);
                    if st.marks.len() > 2000 {
                        st.marks.remove(0);
                    }
                }
            }
            OscEvent::CommandStart => st.cmd_start = Some(std::time::Instant::now()),
            OscEvent::CommandDone { exit } => {
                // Dauer exakt (PowerShell: Historie) oder ab Befehlsstart (bash: PS0); ohne Quelle keine Dauer (kein Fehlalarm).
                let dur = st.pending_dur.take().or_else(|| st.cmd_start.map(|t| t.elapsed().as_millis() as u64));
                st.cmd_start = None;
                st.done_seq += 1;
                st.last_exit = exit;
                st.last_dur_ms = dur;
                st.done.push(CmdDone { exit, dur_ms: dur });
                if st.done.len() > 50 {
                    st.done.remove(0);
                }
            }
            OscEvent::Cwd(p) => {
                st.cwd_seq += 1;
                // cmd meldet jeden Prompt nur mit dem Ordner.
                if st.prompt_seq == 0 {
                    st.enters_since_prompt = 0;
                }
                st.cwd = Some(p);
            }
            OscEvent::DurationMs(ms) => st.pending_dur = Some(ms),
            // Kommen nicht von der Shell-Integration; der Lese-Thread wertet sie selbst aus (`next_stale_modes`, Antworten).
            OscEvent::FullscreenModeSet | OscEvent::Query(_) | OscEvent::FullReset => {}
            OscEvent::Progress(p) => {
                st.progress = p;
                st.progress_at = Some(std::time::Instant::now());
            }
            OscEvent::Notify { title, body } => {
                // Eine Flut wird hier schon gekappt (die App begrenzt die Anzeige zusätzlich je Sitzung).
                if st.notes.len() < NOTES_MAX {
                    st.notes.push((title, body));
                }
            }
        }
    }
}

impl Session {
    /// Springt zum vorherigen (`delta < 0`) bzw. nächsten (`delta > 0`) Prompt.
    pub fn jump_mark(&self, delta: i32) {
        let marks = self.shell_state.lock().unwrap_or_else(|e| e.into_inner()).marks.clone();
        let mut t = self.term.lock().unwrap_or_else(|e| e.into_inner());
        jump_mark_in(&mut t, self.base(), &marks, delta);
    }
}

/// Zum vorherigen (`delta < 0`) bzw. nächsten (`delta > 0`) Prompt rollen (`marks` absolut, `base` = `Session::dropped`).
fn jump_mark_in<T: EventListener>(t: &mut Term<T>, base: u64, marks: &[u64], delta: i32) {
    {
        let hist = hist_of(t);
        // Bildschirmzeile 0 als absolute Zeile (Marken sind absolut, siehe `Session::dropped`).
        let screen0 = hist + base as i64;
        let top = screen0 - t.grid().display_offset() as i64;
        let target = if delta < 0 {
            marks.iter().rev().find(|m| (**m as i64) < top).copied()
        } else {
            marks.iter().find(|m| (**m as i64) > top).copied()
        };
        let offset = match target {
            Some(m) => (screen0 - m as i64).clamp(0, hist),
            None if delta > 0 => 0,
            None => hist,
        };
        let cur = t.grid().display_offset() as i64;
        t.scroll_display(alacritty_terminal::grid::Scroll::Delta((offset - cur) as i32));
    }
}

/// Anzahl der Zeilen im Verlauf über dem sichtbaren Bereich (absolute Zeile = `hist` + Bildschirmzeile).
fn hist_of<T>(t: &Term<T>) -> i64 {
    t.grid().total_lines().saturating_sub(t.grid().screen_lines()) as i64
}

/// Absolute Zeile der Cursorzeile (`base` = aus dem Verlauf gefallene Zeilen, `Session::dropped`).
fn cursor_abs_in<T>(t: &Term<T>, base: u64) -> u64 {
    (hist_of(t) + base as i64 + t.grid().cursor.point.line.0 as i64).max(0) as u64
}

/// Festgehaltene absolute Zeile (`Session::pin_abs`), die ein Größenwechsel mit Umbruch mitführt (#246).
#[derive(Clone, Debug)]
pub struct AbsPin(Arc<std::sync::atomic::AtomicU64>);

impl AbsPin {
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    /// Festgehaltene Zeile weiterschieben (#460: Leseposition von `wait_for_output`, ohne je Bild eine neue Marke). Nur
    /// aus dem UI-Thread (wie `Session::resize`), damit kein Größenwechsel dazwischen kommt.
    pub fn set(&self, abs: u64) {
        self.0.store(abs, Ordering::Relaxed);
    }

    /// Marke ohne Sitzung (Tests).
    #[cfg(test)]
    pub fn for_tests(abs: u64) -> AbsPin {
        AbsPin(Arc::new(std::sync::atomic::AtomicU64::new(abs)))
    }
}

/// `Term::resize` und dabei die absoluten Zeilen `abs` mitführen (#246): Ergebnis je Eintrag die neue absolute Zeile
/// bzw. `None`, wenn sie aus dem Verlauf gefallen ist. Ohne neue Breite oder im alternativen Bildschirm (dann wird nur
/// der unerreichbare Hauptbildschirm umbrochen) bleiben sie unverändert.
fn resize_keeping<T>(t: &mut Term<T>, base: u64, cols: usize, rows: usize, abs: &[u64]) -> Vec<Option<u64>> {
    let reflow = t.columns() != cols && !t.mode().contains(TermMode::ALT_SCREEN) && !abs.is_empty();
    if !reflow {
        t.resize(TermSize::new(cols, rows));
        return abs.iter().map(|a| Some(*a)).collect();
    }
    let anchors = anchors_before(t, base, abs);
    t.resize(TermSize::new(cols, rows));
    resolve_anchors(t, base, &anchors)
}

/// Lage einer Zeile unabhängig von der Breite (#246): `lines_up` logische Zeilen (eine Zeile ohne WRAPLINE am Ende
/// beendet eine) über der logischen Zeile des Cursors, `cells` Zellen nach deren Anfang; Zeilen unter dem Cursor als
/// Abstand. alacritty hält beim Umbruch den Cursor an seinem Inhalt fest, deshalb ist er der Bezugspunkt.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Anchor {
    Above { lines_up: usize, cells: usize },
    Below(i64),
}

fn wraps_into_next<T>(t: &Term<T>, row: i64) -> bool {
    let g = t.grid();
    g[Line(row as i32)][Column(g.columns() - 1)].flags.contains(alacritty_terminal::term::cell::Flags::WRAPLINE)
}

/// Vor dem Größenwechsel: absolute Zeilen → `Anchor` (`None`: liegt nicht mehr im Verlauf).
fn anchors_before<T>(t: &Term<T>, base: u64, abs: &[u64]) -> Vec<Option<Anchor>> {
    let g = t.grid();
    let hist = hist_of(t);
    let off = hist + base as i64;
    let top = -hist;
    let cur = g.cursor.point.line.0 as i64;
    let cols = g.columns();
    let mut out = vec![None; abs.len()];
    let mut idx: Vec<(i64, usize)> = Vec::new();
    for (i, a) in abs.iter().enumerate() {
        let r = *a as i64 - off;
        if r > cur {
            out[i] = Some(Anchor::Below(r - cur));
        } else if r >= top {
            idx.push((r, i));
        }
    }
    if idx.is_empty() {
        return out;
    }
    idx.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let (mut k, mut lines_up, mut waiting) = (0usize, 0usize, Vec::new());
    let mut row = cur;
    loop {
        while k < idx.len() && idx[k].0 == row {
            waiting.push(idx[k]);
            k += 1;
        }
        if row == top || !wraps_into_next(t, row - 1) {
            for (r, i) in waiting.drain(..) {
                out[i] = Some(Anchor::Above { lines_up, cells: (r - row) as usize * cols });
            }
            if k >= idx.len() {
                break;
            }
            lines_up += 1;
        }
        if row == top {
            break;
        }
        row -= 1;
    }
    out
}

/// Nach dem Größenwechsel: `Anchor` → absolute Zeile (`None`: die logische Zeile ist aus dem Verlauf gefallen).
fn resolve_anchors<T>(t: &Term<T>, base: u64, anchors: &[Option<Anchor>]) -> Vec<Option<u64>> {
    let g = t.grid();
    let hist = hist_of(t);
    let off = hist + base as i64;
    let top = -hist;
    let bottom = g.bottommost_line().0 as i64;
    let cur = g.cursor.point.line.0 as i64;
    let cols = g.columns();
    let need = anchors.iter().flatten().filter_map(|a| if let Anchor::Above { lines_up, .. } = a { Some(*lines_up) } else { None }).max();
    // Anfänge der logischen Zeilen 0..=need (vom Cursor aufwärts)
    let mut starts: Vec<i64> = Vec::new();
    if let Some(need) = need {
        let mut row = cur;
        loop {
            if row == top || !wraps_into_next(t, row - 1) {
                starts.push(row);
                if starts.len() > need {
                    break;
                }
            }
            if row == top {
                break;
            }
            row -= 1;
        }
    }
    anchors
        .iter()
        .map(|a| match a {
            None => None,
            Some(Anchor::Below(d)) => Some((off + (cur + d).min(bottom)).max(0) as u64),
            Some(Anchor::Above { lines_up, cells }) => {
                let start = *starts.get(*lines_up)?;
                // nicht über das Ende der logischen Zeile hinaus (die nächste beginnt bei `starts[lines_up - 1]`)
                let end = if *lines_up == 0 { cur } else { starts[*lines_up - 1] - 1 };
                Some((off + (start + (*cells / cols) as i64).min(end.max(start))).max(0) as u64)
            }
        })
        .collect()
}

/// Spielraum über dem eingestellten Verlauf (#197): alacritty verwirft bei vollem Verlauf die ältesten Zeilen, ohne das
/// zu melden. Die Emulation bekommt deshalb `HISTORY_SLACK` Zeilen mehr; `HistoryTrack` kürzt nach jedem Stück der
/// Ausgabe (höchstens `HISTORY_SLACK` Bytes, je Byte meist höchstens eine neue Zeile) selbst auf das Limit und zählt die
/// verworfenen Zeilen. Nur ein einzelnes Stück, das mehr Zeilen erzeugt (sehr großes „Synchronized Update“, CSI n S),
/// kann am Zähler vorbei Zeilen verlieren.
pub const HISTORY_SLACK: usize = 1000;

/// Verlaufslänge des Hauptbildschirms; `None` im alternativen Bildschirm (der hat keinen Verlauf).
fn primary_history<T>(t: &Term<T>) -> Option<usize> {
    (!t.mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN)).then(|| t.grid().history_size())
}

/// Zählt aus dem Verlauf gefallene Zeilen (#197), damit absolute Zeilen (Prompt-Marken, `run_command`) stabil bleiben.
pub struct HistoryTrack {
    limit: usize,
    dropped: Arc<std::sync::atomic::AtomicU64>,
    /// Verlaufslänge des Hauptbildschirms beim letzten Blick darauf (`PRIMARY_UNKNOWN` = unbekannt). Im alternativen
    /// Bildschirm ist der Hauptbildschirm nicht erreichbar; RIS leert ihn dort trotzdem (#221). Auch `Session::resize`
    /// schreibt hier (unter der Sperre der Emulation): Im alternativen Bildschirm ändert ein Größenwechsel die Länge
    /// unbekannt (Umbruch), dann wird beim Zurückkehren nichts gezählt.
    primary: Arc<std::sync::atomic::AtomicUsize>,
}

/// Lesepuffer des PTY-Threads; ein kürzeres Stück heißt, die Pipe war leer (Frame-Ende, `ConhostWrap`).
const READ_BUF: usize = 65536;

/// `HistoryTrack::primary`: Länge des Hauptbildschirm-Verlaufs unbekannt.
const PRIMARY_UNKNOWN: usize = usize::MAX;

impl HistoryTrack {
    pub fn new(limit: usize, dropped: Arc<std::sync::atomic::AtomicU64>) -> Self {
        HistoryTrack { limit, dropped, primary: Arc::new(std::sync::atomic::AtomicUsize::new(0)) }
    }

    /// Geteilter Merker der Verlaufslänge des Hauptbildschirms (für `Session::resize`).
    fn primary_handle(&self) -> Arc<std::sync::atomic::AtomicUsize> {
        self.primary.clone()
    }

    fn base(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Wie `Processor::advance`, in Stücken mit Kürzen und Zählen danach.
    fn advance<T: EventListener>(&self, p: &mut Processor, t: &mut Term<T>, bytes: &[u8]) {
        for piece in bytes.chunks(HISTORY_SLACK) {
            let before = primary_history(t);
            p.advance(t, piece);
            self.settle(t, before);
        }
    }

    /// Nach Ausgabe: Verlauf über dem Limit selbst kürzen und mitzählen; ein geschrumpfter Verlauf (CSI 3J, RIS) zählt
    /// ebenfalls als verworfen. `before` = `primary_history` vor der Ausgabe.
    ///
    /// Zurück aus dem alternativen Bildschirm (`before` = `None`) zählt der Vergleich mit der zuletzt gesehenen Länge:
    /// Dort kommt nichts in den Verlauf des Hauptbildschirms, kürzer wird er nur durch RIS (leert beide Bildschirme).
    fn settle<T>(&self, t: &mut Term<T>, before: Option<usize>) {
        let Some(h) = primary_history(t) else { return };
        let mut gone = match before {
            Some(b) => b.saturating_sub(h),
            None => match self.primary.load(Ordering::Relaxed) {
                PRIMARY_UNKNOWN => 0,
                last => last.saturating_sub(h),
            },
        };
        let mut now = h;
        if h > self.limit {
            let g = t.grid_mut();
            g.update_history(self.limit);
            g.update_history(self.limit + HISTORY_SLACK);
            gone += h - self.limit;
            now = self.limit;
        }
        self.primary.store(now, Ordering::Relaxed);
        if gone > 0 {
            self.dropped.fetch_add(gone as u64, Ordering::Relaxed);
        }
    }

    /// Nach einem Größenwechsel (unter derselben Sperre): Länge des Hauptbildschirm-Verlaufs neu merken bzw. im
    /// alternativen Bildschirm als unbekannt markieren.
    fn resized<T>(primary: &std::sync::atomic::AtomicUsize, t: &Term<T>) {
        primary.store(primary_history(t).unwrap_or(PRIMARY_UNKNOWN), Ordering::Relaxed);
    }
}

/// Einen Chunk der Programmausgabe in die Emulation geben und die Ereignisse der Shell-Integration (`events` mit ihren
/// `positions` aus `OscScanner::feed_at`) an der Cursorzeile auswerten, an der die Sequenz steht – nicht erst am
/// Chunk-Ende, wo ein mehrzeiliger Prompt schon fertig gedruckt ist. `on_event` sieht jedes Ereignis (auch
/// `FullscreenModeSet`, Anfragen, RIS) mit dem Stand der Emulation an dieser Stelle und darf selbst Bytes nachschieben
/// (über `hs`); nur Meldungen der Shell-Integration (`OscEvent::is_integration`) und von Programmen
/// (`OscEvent::is_program_message`) gehen danach an `state`.
///
/// Prompt-Anfang bei „Umbruch ausstehend“ (#193): Füllt die letzte Ausgabezeile die Breite genau und lässt ConPTY den
/// Zeilenvorschub weg, steht der Cursor bei OSC 133;A noch am Rand der Ausgabezeile. Wo der Prompt beginnt, entscheidet
/// erst das nächste Zeichen: ein druckbares Zeichen bricht in die nächste Zeile um (bei vollem Verlauf rollt dabei nur
/// der Inhalt, die absolute Zeile bleibt gleich), eine Cursorbewegung oder CR plus Prompt-Text (oh-my-posh, starship)
/// heben den Umbruch auf, CR plus Zeilenvorschub beginnt die nächste Zeile (#231). Die Marke wird deshalb vorläufig
/// gesetzt (`pending` und `ShellState::mark_open`, auch über Chunk-Grenzen) und danach Byte für Byte bis zu dieser
/// Entscheidung auf die Cursorzeile korrigiert.
fn advance_tracked<T: EventListener>(
    p: &mut Processor,
    t: &mut Term<T>,
    hs: &HistoryTrack,
    bytes: &[u8],
    events: Vec<OscEvent>,
    positions: Vec<usize>,
    pending: &mut Option<u64>,
    state: &Arc<Mutex<ShellState>>,
    cw: &mut crate::conhost_wrap::ConhostWrap,
    mut on_event: impl FnMut(&OscEvent, &mut Processor, &mut Term<T>),
) {
    let mut done = 0usize;
    for (ev, end) in events.into_iter().zip(positions) {
        let end = end.clamp(done, bytes.len());
        advance_resolving(p, t, hs, &bytes[done..end], pending, state, cw);
        done = end;
        on_event(&ev, p, t);
        // Shell-Integration und Meldungen von Programmen (Fortschritt, Benachrichtigungen) gehen an `state`; Anfragen,
        // RIS und Vollbild-Modi hat `on_event` schon erledigt.
        if !ev.is_integration() && !ev.is_program_message() {
            continue;
        }
        let prompt = ev == OscEvent::PromptStart;
        let abs = cursor_abs_in(t, hs.base());
        apply_events(state, vec![ev], abs);
        if prompt {
            *pending = t.grid().cursor.input_needs_wrap.then_some(abs);
            state.lock().unwrap_or_else(|e| e.into_inner()).mark_open = pending.is_some();
        }
    }
    advance_resolving(p, t, hs, &bytes[done..], pending, state, cw);
}

/// Wie `Processor::advance`; solange eine Marke offen ist (`advance_tracked`), Byte für Byte mit Prüfung danach.
fn advance_resolving<T: EventListener>(
    p: &mut Processor,
    t: &mut Term<T>,
    hs: &HistoryTrack,
    bytes: &[u8],
    pending: &mut Option<u64>,
    state: &Arc<Mutex<ShellState>>,
    cw: &mut crate::conhost_wrap::ConhostWrap,
) {
    let mut i = 0;
    while pending.is_some() && i < bytes.len() {
        advance_conhost(cw, p, t, hs, &bytes[i..i + 1]);
        i += 1;
        resolve_mark(t, hs.base(), pending, state);
    }
    advance_conhost(cw, p, t, hs, &bytes[i..]);
}

/// `HistoryTrack::advance` mit dem Umbruch wie conhost (#264): ein eingeschobener Umbruch wird wie Ausgabe gezählt.
fn advance_conhost<T: EventListener>(cw: &mut crate::conhost_wrap::ConhostWrap, p: &mut Processor, t: &mut Term<T>, hs: &HistoryTrack, bytes: &[u8]) {
    cw.advance(p, t, bytes, |p, t, b| hs.advance(p, t, b), |t, wrap| {
        let before = primary_history(t);
        wrap(t);
        hs.settle(t, before);
    });
}

/// Offene Marke festlegen, sobald der ausstehende Umbruch erledigt ist: auf die Zeile, in der der Cursor dann steht.
///
/// Ein CR allein entscheidet noch nichts (#231): Die Ausgabezeile gehört erst dann dem Prompt, wenn er hineinschreibt
/// (oh-my-posh, starship überschreiben sie). Die ConPTY von Windows (conhost) schickt bei Git Bash nach einer Zeile in
/// genau Terminalbreite `…www` + OSC 133;A + `\r\n` + Prompt-Text – der Zeilenvorschub von `echo` fehlt, der aus PS1 kommt
/// erst nach dem CR. Der Prompt beginnt dann in der nächsten Zeile.
fn resolve_mark<T>(t: &Term<T>, base: u64, pending: &mut Option<u64>, state: &Arc<Mutex<ShellState>>) {
    let Some(old) = *pending else { return };
    let now = cursor_abs_in(t, base);
    let cur = &t.grid().cursor;
    if now == old && (cur.input_needs_wrap || cur.point.column.0 == 0) {
        return; // noch offen (z. B. Farbsequenz vor dem Prompt-Text, CR vor dem Zeilenvorschub)
    }
    *pending = None;
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    st.mark_open = false;
    if now != old && st.marks.last() == Some(&old) {
        st.marks.pop();
        if st.marks.last() != Some(&now) {
            st.marks.push(now);
        }
    }
}

/// Wie `lines_abs_in`, aber umgebrochene Zeilen sind zu einer logischen Zeile zusammengefügt (für Ausgaben an Leser).
fn text_abs_in<T: EventListener>(t: &Term<T>, base: u64, from: u64, to: u64) -> Vec<String> {
    let g = t.grid();
    let hist = hist_of(t);
    let off = hist + base as i64;
    let top = -hist;
    let bottom = g.bottommost_line().0 as i64;
    let a = (from as i64 - off).clamp(top, bottom);
    let b = (to as i64 - off).clamp(top, bottom);
    if b < a {
        return vec![];
    }
    let text = t.bounds_to_string(Point::new(Line(a as i32), Column(0)), Point::new(Line(b as i32), Column(g.columns() - 1)));
    text.lines().map(|l| l.trim_end().to_string()).collect()
}

/// Beginn der (ggf. umgebrochenen) Zeile, zu der `abs` gehört: läuft eine Zeile am Rand in die nächste über,
/// gehört sie zur selben logischen Zeile (lange Prompts in schmalen Terminals).
fn unwrap_start_in<T>(t: &Term<T>, base: u64, mut abs: u64) -> u64 {
    use alacritty_terminal::term::cell::Flags;
    let g = t.grid();
    let hist = hist_of(t);
    let off = hist + base as i64;
    let top = -hist;
    let last_col = Column(g.columns() - 1);
    while abs > 0 {
        let prev = abs as i64 - 1 - off;
        if prev < top || prev > g.bottommost_line().0 as i64 {
            break;
        }
        if g[Line(prev as i32)][last_col].flags.contains(Flags::WRAPLINE) {
            abs -= 1;
        } else {
            break;
        }
    }
    abs
}

/// Letzte Zeile der (ggf. umgebrochenen) logischen Zeile, die bei `abs` beginnt: läuft eine Zeile am Rand in die
/// nächste über, gehört diese noch dazu (lange eingegebene Befehle in schmalen Terminals).
fn wrap_end_in<T>(t: &Term<T>, base: u64, mut abs: u64) -> u64 {
    use alacritty_terminal::term::cell::Flags;
    let g = t.grid();
    let hist = hist_of(t);
    let bottom = g.bottommost_line().0 as i64;
    let last_col = Column(g.columns() - 1);
    loop {
        let row = abs as i64 - hist - base as i64;
        if row < -hist || row >= bottom || !g[Line(row as i32)][last_col].flags.contains(Flags::WRAPLINE) {
            return abs;
        }
        abs += 1;
    }
}

/// Terminal-Zeilen von `from` bis `to` (absolut, einschließlich), je Zeile ein Eintrag, ohne Leerraum am Zeilenende.
fn lines_abs_in<T: EventListener>(t: &Term<T>, base: u64, from: u64, to: u64) -> Vec<String> {
    let g = t.grid();
    let hist = hist_of(t);
    let off = hist + base as i64;
    let top = -(hist);
    let bottom = g.bottommost_line().0 as i64;
    let a = (from as i64 - off).clamp(top, bottom);
    let b = (to as i64 - off).clamp(top, bottom);
    if b < a {
        return vec![];
    }
    // Zeile für Zeile (Index = Zeilennummer − from): `bounds_to_string` über mehrere Zeilen fügt umgebrochene Zeilen
    // zu einer zusammen, dann stimmten die Indizes für Aufrufer nicht mehr.
    let last_col = Column(g.columns() - 1);
    (a..=b)
        .map(|r| t.bounds_to_string(Point::new(Line(r as i32), Column(0)), Point::new(Line(r as i32), last_col)).trim_end().to_string())
        .collect()
}

/// Ergebnis von [`run_output`].
#[derive(Debug, Clone, PartialEq)]
pub struct RunOutput {
    /// Das Echo des Befehls wurde gefunden (sonst ist der Anfang der Ausgabe geraten).
    pub first_ok: bool,
    /// Ausgabezeilen (umgebrochene Zeilen zusammengefügt), ohne leere Zeilen am Ende.
    pub lines: Vec<String>,
}

/// Ausgabe eines per `run_command` eingegebenen Befehls: Zeilen nach dem Echo des Befehls bis vor den neuen Prompt.
/// `start_abs` = Cursorzeile beim Senden, `mark0` = Prompt-Anfang davor, `mark` = Anfang des neuen Prompts (OSC 133;A,
/// falls die Shell ihn meldete), `advanced` = der Befehl ist fertig (neuer Prompt da); alle absolut (`base` =
/// `Session::dropped`).
#[cfg(test)]
pub fn run_output<T: EventListener>(t: &Term<T>, base: u64, cmd: &str, start_abs: u64, mark0: Option<u64>, mark: Option<u64>, advanced: bool) -> RunOutput {
    run_output_eol(t, base, cmd, start_abs, mark0, mark, advanced, false)
}

/// Wie [`run_output`]; mit `eol_mark` (zsh, #57) entfällt die Markierung einer Ausgabe ohne Zeilenende (PROMPT_SP:
/// `%`/`#` und Leerzeichen bis zum Rand), wenn die letzte Ausgabezeile in die Prompt-Zeile umbricht.
#[allow(clippy::too_many_arguments)]
pub fn run_output_eol<T: EventListener>(t: &Term<T>, base: u64, cmd: &str, start_abs: u64, mark0: Option<u64>, mark: Option<u64>, advanced: bool, eol_mark: bool) -> RunOutput {
    let cursor = cursor_abs_in(t, base);
    // Ende: vor dem neuen Prompt. Die Marke ist sein genauer Anfang (`advance_tracked`); von dort nicht über umgebrochene
    // Zeilen zurücklaufen – eine Ausgabezeile, die die Breite genau füllt, trägt oft WRAPLINE (ConPTY lässt den
    // Zeilenvorschub weg) und fiele sonst samt Ausgabe dem Prompt zu (#193). Ohne Marke (cmd) bleibt nur die Cursorzeile;
    // ein umbrochener Prompt beginnt dann an der ersten Zeile davon.
    let end_incl = if advanced {
        match mark {
            Some(m) => m.saturating_sub(1),
            None => unwrap_start_in(t, base, cursor).saturating_sub(1),
        }
    } else {
        cursor
    };
    // Anfang der Ausgabe: die Zeile mit dem eingegebenen Befehl. Gesucht ab dem vorherigen Prompt-Anfang – die Cursorzeile
    // beim Senden ist unsicher, weil langsame Prompts (z. B. Git Bash mit Git-Status) zeilenweise mit Pausen erscheinen.
    let scan_from = mark0.map_or(start_abs, |m| m.min(start_abs));
    let all = lines_abs_in(t, base, scan_from, end_incl.max(scan_from));
    // Ein langer Befehl kann umbrochen sein: den ganzen Eingabeblock überspringen, nicht nur die erste Zeile. Das Echo
    // wird am Befehlstext selbst verfolgt (WRAPLINE fehlt, wenn ConPTY/PSReadLine die Eingabe neu zeichnen).
    let (first_ok, skip) = match find_echo(&all, cmd) {
        Some((_, last)) => (true, last + 1),
        None => {
            // Rückfall (Echo unvollständig, z. B. aus dem Verlauf gefallen): erste Zeile mit dem Befehlsanfang.
            let key: String = cmd.chars().take(12).collect();
            match all.iter().position(|l| l.contains(key.as_str())) {
                Some(i) => (true, (wrap_end_in(t, base, scan_from + i as u64) - scan_from) as usize + 1),
                None => (false, (start_abs - scan_from) as usize + 1),
            }
        }
    };
    // Ausgabe mit zusammengefügten Zeilenumbrüchen des Terminals (eine 300 Zeichen lange Zeile bleibt eine Zeile).
    let first_out = scan_from + skip as u64;
    let mut lines: Vec<String> = if first_out <= end_incl { text_abs_in(t, base, first_out, end_incl) } else { Vec::new() };
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    if eol_mark && advanced && mark.is_some() && first_out <= end_incl {
        crate::shellinit::strip_eol_mark(&mut lines, wrap_end_in(t, base, end_incl) > end_incl);
    }
    RunOutput { first_ok, lines }
}

/// Sucht in Terminal-Zeilen (eine Bildschirmzeile je Eintrag, wie `Session::lines_abs`) das Echo eines eingegebenen
/// Befehls und liefert die erste und letzte Zeile davon (Indizes in `rows`).
///
/// Ein langer Befehl läuft über mehrere Zeilen. Auf das WRAPLINE-Flag ist dabei kein Verlass: ConPTY und PSReadLine
/// zeichnen die Eingabezeile oft mit eigenen Zeilenvorschüben bzw. Cursorsprüngen neu, dann fehlt das Flag, und
/// Leerzeichen am Zeilenrand gehen durch das Abschneiden am Zeilenende verloren. Deshalb wird der Befehlstext selbst
/// verfolgt (ohne Leerraum verglichen): Er beginnt irgendwo in einer Zeile (nach dem Prompt) und setzt sich in den
/// folgenden Zeilen fort, bis er vollständig ist. `None`, wenn kein vollständiges Echo gefunden wird.
pub fn find_echo(rows: &[String], cmd: &str) -> Option<(usize, usize)> {
    let strip = |s: &str| -> Vec<char> { s.chars().filter(|c| !c.is_whitespace()).collect() };
    let want = strip(cmd);
    if want.is_empty() {
        return None;
    }
    let rows: Vec<Vec<char>> = rows.iter().map(|r| strip(r)).collect();
    for (i, r) in rows.iter().enumerate() {
        // Ganzer Befehl in einer Zeile (kurze Befehle, wie bisher).
        if r.windows(want.len()).any(|w| w == want.as_slice()) {
            return Some((i, i));
        }
        // Sonst: ein Zeilenende, das ein Anfang des Befehls ist (längster Kandidat zuerst), und die Fortsetzung danach.
        'cand: for p in 0..r.len() {
            let head = &r[p..];
            if !want.starts_with(head) {
                continue;
            }
            let mut done = head.len();
            for (j, next) in rows.iter().enumerate().skip(i + 1) {
                let rest = &want[done..];
                if next.is_empty() {
                    continue 'cand;
                }
                if next.starts_with(rest) {
                    return Some((i, j));
                }
                if !rest.starts_with(next) {
                    continue 'cand;
                }
                done += next.len();
            }
        }
    }
    None
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.get_mut().unwrap_or_else(|e| e.into_inner()).kill();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// #462: Zustand der Eingabezeile – nie ihr Inhalt; ohne Bildschirm-Analyse gilt eine unberührte Zeile als unbekannt.
    #[test]
    fn input_state_never_guesses() {
        assert_eq!(input_state(true, 60_000, false, None), ("draft", true));
        assert_eq!(input_state(false, 60_000, false, None), ("unknown", false));
        assert_eq!(input_state(false, 60_000, true, Some(false)), ("empty", false));
        assert_eq!(input_state(false, 60_000, true, Some(true)).0, "draft");
        assert_eq!(input_state(false, 60_000, true, None).0, "unknown");
    }

    #[test]
    fn spawn_echo_and_read_grid() {
        let ctx = egui::Context::default();
        let shell = ShellSpec {
            id: "sh".into(),
            label: "sh".into(),
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "echo hallo-paneldeck; sleep 0.3".into()],
        };
        let s = Session::spawn(
            &ctx,
            SpawnOptions {
                shell: &shell,
                cwd: None,
                restore_text: Some("alter verlauf"),
                initial_input: None,
                scrollback_lines: 1000,
                env: vec![],
                user_env: vec![],
                view: None,
                inherit_env: false,
            },
        )
        .unwrap();
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if s.dump_text(100).contains("hallo-paneldeck") {
                break;
            }
        }
        let dump = s.dump_text(100);
        assert!(dump.contains("hallo-paneldeck"), "dump: {dump}");
        assert!(dump.contains("alter verlauf"), "dump: {dump}");
    }

    #[test]
    fn unterminated_sync_update_still_shows_output() {
        // Programm beginnt ein Synchronized Update und beendet es nie, läuft aber weiter.
        let ctx = egui::Context::default();
        let shell = ShellSpec {
            id: "sh".into(),
            label: "sh".into(),
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "printf '\\033[?2026hsichtbar-nach-frist'; sleep 2".into()],
        };
        let s = Session::spawn(
            &ctx,
            SpawnOptions { shell: &shell, cwd: None, restore_text: None, initial_input: None, scrollback_lines: 100, env: vec![], user_env: vec![], view: None, inherit_env: false },
        )
        .unwrap();
        let mut ok = false;
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if s.dump_text(10).contains("sichtbar-nach-frist") {
                ok = true;
                break;
            }
        }
        assert!(ok, "Ausgabe blieb im Sync-Puffer hängen: {}", s.dump_text(10));
    }
}

#[cfg(test)]
mod echo_tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;

    /// Bytes durch die echte Emulation schicken und die Bildschirmzeilen wie `Session::lines_abs` lesen.
    fn rows(cols: usize, bytes: &str) -> Vec<String> {
        let mut term = Term::new(Config::default(), &TermSize::new(cols, 40), VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut term, bytes.as_bytes());
        let g = term.grid();
        let last = term.grid().cursor.point.line.0;
        (0..=last)
            .map(|r| term.bounds_to_string(Point::new(Line(r), Column(0)), Point::new(Line(r), Column(g.columns() - 1))).trim_end().to_string())
            .collect()
    }

    /// Ausgabe nach dem Echo bis vor den nächsten Prompt (Zeilen, die mit `next_prompt` beginnen).
    fn output(rows: &[String], cmd: &str, next_prompt: &str) -> String {
        let (_, last) = find_echo(rows, cmd).unwrap_or_else(|| panic!("kein Echo in {rows:?}"));
        let end = rows.iter().rposition(|l| l.starts_with(next_prompt)).unwrap();
        // Leere Zeilen vor dem Prompt fallen weg (wie im run_command-Ausführer).
        rows[last + 1..end].join("\n").trim_end_matches('\n').to_string()
    }

    /// Text auf Zeilen der Breite `cols` mit festen Zeilenvorschüben verteilen (so zeichnet ConPTY/PSReadLine oft neu:
    /// ohne WRAPLINE). `start` = Spalte, an der der Text beginnt.
    fn hard_wrapped(text: &str, start: usize, cols: usize) -> String {
        let mut out = String::new();
        let mut col = start;
        for c in text.chars() {
            if col == cols {
                out.push_str("\r\n");
                col = 0;
            }
            out.push(c);
            col += 1;
        }
        out
    }

    const PS_CMD: &str = "$env:PANELDECK_SESSION=$null; '{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"whoami\",\"arguments\":{}}}' | & 'E:\\paneldeck-test\\tmp-wrap-long-path-test\\smoke\\paneldeck.exe' mcp | Out-String";

    #[test]
    fn powershell_long_command_soft_wrapped() {
        let prompt = "PS E:\\paneldeck-test\\tmp-wrap-long-path-test\\smoke\\proj> ";
        let r = rows(80, &format!("{prompt}{PS_CMD}\r\n{{\"result\":{{}}}}\r\n\r\n{prompt}"));
        assert!(r.len() >= 5, "soll über mehrere Zeilen laufen: {r:?}");
        assert_eq!(output(&r, PS_CMD, "PS "), "{\"result\":{}}");
    }

    #[test]
    fn powershell_long_command_hard_wrapped_without_wrapline() {
        // Wie in der Fehlermeldung: der Umbruch fällt genau vor „ mcp“ – mit festem Zeilenvorschub statt WRAPLINE.
        let at = PS_CMD.find(" mcp |").unwrap();
        let base = "PS E:\\paneldeck-test\\tmp-wrap-long-path-test\\proj";
        // Ordnername so auffüllen, dass „ mcp“ (bzw. das Leerzeichen davor am Zeilenende) genau am Rand einer 100er-Zeile liegt.
        for (cols, shift) in [(100, 0), (100, 1), (97, 0), (64, 0), (120, 0)] {
            let pad = if cols == 100 { (200 - (base.len() + 2 + at + shift) % 100) % 100 } else { 0 };
            let prompt = format!("{base}{}> ", "x".repeat(pad));
            if cols == 100 {
                assert_eq!((prompt.len() + at + shift) % 100, 0);
            }
            let echo = hard_wrapped(&format!("{prompt}{PS_CMD}"), 0, cols);
            let r = rows(cols, &format!("{echo}\r\n{{\"result\":{{}}}}\r\n\r\n{prompt}"));
            let out = output(&r, PS_CMD, "PS ");
            assert_eq!(out, "{\"result\":{}}", "Breite {cols}: {r:?}");
            assert!(!out.contains("Out-String"));
        }
    }

    #[test]
    fn command_start_split_across_rows() {
        // Der Prompt füllt die Zeile fast: schon der Befehlsanfang (die ersten 12 Zeichen) wird geteilt.
        let prompt = "PS E:\\".to_string() + &"x".repeat(32) + "> ";
        let cmd = "Get-ChildItem -Path . -Recurse -Filter *.rs | Measure-Object";
        let echo = hard_wrapped(&format!("{prompt}{cmd}"), 0, 45);
        let r = rows(45, &format!("{echo}\r\nCount : 3\r\n\r\n{prompt}"));
        assert_eq!(output(&r, cmd, "PS "), "Count : 3");
    }

    #[test]
    fn cmd_long_command_three_rows() {
        let prompt = "C:\\Users\\nutzer\\Projekte\\ein-recht-langer-ordnername>";
        let cmd = "echo eins zwei drei vier fuenf sechs sieben acht neun zehn elf zwoelf dreizehn vierzehn";
        let r = rows(60, &format!("{prompt}{cmd}\r\neins zwei drei vier fuenf sechs sieben acht neun zehn elf zwoelf dreizehn vierzehn\r\n\r\n{prompt}"));
        let (first, last) = find_echo(&r, cmd).unwrap();
        assert_eq!((first, last), (0, 2), "{r:?}");
        let out = output(&r, cmd, "C:\\");
        assert!(out.starts_with("eins zwei") && !out.contains(prompt), "{out}");
    }

    #[test]
    fn bash_two_line_prompt_long_command() {
        let p1 = "nutzer@rechner MINGW64 /e/paneldeck-test/tmp-wrap-long-path-test (main)";
        let cmd = "printf '%s\\n' alpha beta gamma delta epsilon zeta eta theta iota kappa lambda my && echo fertig";
        // Readline erzwingt den Umbruch am Rand mit Leerzeichen + CR (das Leerzeichen wird danach überschrieben).
        let echo = hard_wrapped(&format!("$ {cmd}"), 0, 50).replace("\r\n", " \r");
        let r = rows(50, &format!("{p1}\r\n{echo}\r\nalpha\r\nfertig\r\n{p1}\r\n$ "));
        let (first, last) = find_echo(&r, cmd).unwrap();
        // Die erste Prompt-Zeile ist selbst umbrochen; das Echo beginnt in der Zeile mit „$ “ und läuft über zwei Zeilen.
        assert_eq!(first, r.iter().position(|l| l.starts_with("$ printf")).unwrap(), "{r:?}");
        assert_eq!(last, first + 1, "{r:?}");
        let end = r.iter().rposition(|l| l.starts_with("nutzer@")).unwrap();
        assert_eq!(r[last + 1..end].join("\n"), "alpha\nfertig");
    }

    #[test]
    fn short_command_unchanged() {
        let r = rows(80, "PS C:\\> echo kind-ok\r\nkind-ok\r\nPS C:\\> ");
        assert_eq!(find_echo(&r, "echo kind-ok"), Some((0, 0)));
        assert_eq!(output(&r, "echo kind-ok", "PS "), "kind-ok");
        // Erste Zeile mit dem Echo gewinnt, auch wenn die Ausgabe den Befehl wiederholt.
        let r = rows(80, "PS C:\\> echo x\r\necho x\r\nPS C:\\> ");
        assert_eq!(find_echo(&r, "echo x"), Some((0, 0)));
    }

    #[test]
    fn no_or_incomplete_echo() {
        let r = rows(80, "PS C:\\> \r\nirgendwas\r\nPS C:\\> ");
        assert_eq!(find_echo(&r, "Get-Date"), None);
        // Nur der Anfang ist da (Rest fehlt): kein vollständiges Echo.
        let r = rows(20, "PS C:\\> Get-ChildIt\r\nanderes\r\n");
        assert_eq!(find_echo(&r, "Get-ChildItem -Force"), None);
        assert_eq!(find_echo(&r, "   "), None);
    }
}

/// Umgebung der Terminals (#175): plattformunabhängig, ohne Prozess zu starten.
#[cfg(test)]
mod env_tests {
    use super::*;

    fn envs(cmd: &CommandBuilder) -> std::collections::BTreeMap<String, String> {
        cmd.iter_full_env_as_str().map(|(k, v)| (k.to_uppercase(), v.to_string())).collect()
    }

    #[test]
    fn inherit_env_uses_exactly_the_process_environment_plus_our_variables() {
        use std::ffi::OsString;
        let process = || {
            vec![
                (OsString::from("PATH"), OsString::from(r"C:\custom\bin")),
                (OsString::from("MY_VAR"), OsString::from("from-shell")),
                (OsString::from("PANELDECK_SESSION"), OsString::from("99")),
                (OsString::from("PANELDECK_HUB_DATA"), OsString::from(r"C:\other-hub")),
                (OsString::from("PANELDECK_UPDATE_KEEP_SESSIONS"), OsString::from("1")),
                (OsString::from("PANELDECK_UPDATE_TEST_FEED"), OsString::from(r"C:\feed")),
                (OsString::from("paneldeck_shot"), OsString::from("1")),
                (OsString::from("PANELDECK_DEMO_DIR"), OsString::from(r"C:\demo")),
                (OsString::from("PANELDECK_DATA"), OsString::from(r"C:\data")),
            ]
        };
        let ours = vec![("PANELDECK_SESSION".to_string(), "7".to_string()), ("PATH".to_string(), r"C:\profile\bin".to_string())];
        // An: genau die Prozessumgebung (nichts aus der Registry), interne Variablen weg, unsere gewinnen.
        let mut cmd = CommandBuilder::new("cmd.exe");
        apply_env(&mut cmd, true, process(), &[], &ours);
        let e = envs(&cmd);
        assert_eq!(e.get("MY_VAR").map(String::as_str), Some("from-shell"));
        assert_eq!(e.get("PATH").map(String::as_str), Some(r"C:\profile\bin"), "Profilvariable gewinnt");
        assert_eq!(e.get("PANELDECK_SESSION").map(String::as_str), Some("7"), "eigene Sitzung, nicht die geerbte");
        assert!(!e.contains_key("PANELDECK_HUB_DATA") && !e.contains_key("PANELDECK_UPDATE_KEEP_SESSIONS"), "interne Variablen fremder Hubs fallen weg");
        assert!(!e.contains_key("PANELDECK_UPDATE_TEST_FEED") && !e.contains_key("PANELDECK_SHOT") && !e.contains_key("PANELDECK_DEMO_DIR"), "Test-Variablen fallen weg");
        assert!(is_internal_env("paneldeck_demo_lang") && is_internal_env("PANELDECK_TOKEN") && !is_internal_env("PANELDECK_DATA") && !is_internal_env("PANELDECK_DEMO"));
        assert_eq!(e.get("PANELDECK_DATA").map(String::as_str), Some(r"C:\data"), "öffentliche Variable bleibt");
        assert_eq!(e.get("TERM").map(String::as_str), Some("xterm-256color"));
        let mut want: Vec<&str> = vec!["COLORTERM", "MY_VAR", "PANELDECK_DATA", "PANELDECK_SESSION", "PATH", "TERM"];
        want.sort_unstable();
        assert_eq!(e.keys().map(String::as_str).collect::<Vec<_>>(), want, "nichts sonst (keine Registry)");
        // Ohne Profil-PATH bleibt der geerbte PATH.
        let mut cmd = CommandBuilder::new("cmd.exe");
        apply_env(&mut cmd, true, process(), &[], &[]);
        assert_eq!(envs(&cmd).get("PATH").map(String::as_str), Some(r"C:\custom\bin"));
    }

    #[test]
    fn session_variables_apply_before_paneldecks_own_and_never_override_them() {
        use crate::session_env::{Op, OpKind};
        use std::ffi::OsString;
        let process = vec![(OsString::from("PATH"), OsString::from("base")), (OsString::from("GONE"), OsString::from("x")), (OsString::from("LIST"), OsString::from("a"))];
        let op = |n: &str, kind: OpKind| Op { name: n.into(), kind, secret: false, wsl_path: false };
        let user = vec![
            op("PATH", OpKind::Prepend("first".into())),
            op("LIST", OpKind::Append("z".into())),
            op("GONE", OpKind::Remove),
            op("NEW", OpKind::Set("$HOME %X%".into())),
            op("PANELDECK_SESSION", OpKind::Set("999".into())),
            op("PANELDECK_SESSION_KEY", OpKind::Set("stolen".into())),
            op("ZDOTDIR", OpKind::Set("/mine".into())),
        ];
        let ours = vec![("PANELDECK_SESSION".to_string(), "7".to_string()), ("PANELDECK_SESSION_KEY".to_string(), "k".to_string()), ("ZDOTDIR".to_string(), "/paneldeck".to_string())];
        let mut cmd = CommandBuilder::new("cmd.exe");
        apply_env(&mut cmd, true, process, &user, &ours);
        let e = envs(&cmd);
        let sep = crate::session_env::list_sep();
        assert_eq!(e.get("PATH").cloned(), Some(format!("first{sep}base")), "voranstellen");
        assert_eq!(e.get("LIST").cloned(), Some(format!("a{sep}z")), "anhängen");
        assert!(!e.contains_key("GONE"), "entfernt");
        assert_eq!(e.get("NEW").map(String::as_str), Some("$HOME %X%"), "wörtlich");
        assert_eq!(e.get("PANELDECK_SESSION").map(String::as_str), Some("7"), "eigene Sitzung gewinnt");
        assert_eq!(e.get("PANELDECK_SESSION_KEY").map(String::as_str), Some("k"));
        assert_eq!(e.get("ZDOTDIR").map(String::as_str), Some("/paneldeck"), "Shell-Integration gewinnt");
        // Ohne Paneldecks eigene Werte setzt eine Sitzung trotzdem nie PANELDECK_*.
        let mut cmd = CommandBuilder::new("cmd.exe");
        apply_env(&mut cmd, true, Vec::<(OsString, OsString)>::new(), &user, &[]);
        let e = envs(&cmd);
        assert!(!e.contains_key("PANELDECK_SESSION") && !e.contains_key("PANELDECK_SESSION_KEY"));
    }

    #[test]
    fn default_env_keeps_portable_pty_base_but_drops_internal_variables() {
        // Aus (Standard): die Basis von portable-pty bleibt (Prozess + Registry), `process` wird nicht benutzt.
        let mut base = CommandBuilder::new("cmd.exe");
        base.env("PANELDECK_PORT", "1234"); // wie geerbt aus dem Terminal eines anderen Hubs
        let before = envs(&base);
        apply_env(&mut base, false, vec![(std::ffi::OsString::from("ONLY_IN_ARG"), std::ffi::OsString::from("x"))], &[], &[("PANELDECK_SESSION".into(), "3".into())]);
        let e = envs(&base);
        assert!(!e.contains_key("ONLY_IN_ARG"));
        assert!(!e.contains_key("PANELDECK_PORT"), "interne Variable entfernt");
        assert_eq!(e.get("PANELDECK_SESSION").map(String::as_str), Some("3"));
        for (k, v) in before.iter().filter(|(k, _)| !k.starts_with("PANELDECK_") && *k != "TERM" && *k != "COLORTERM") {
            assert_eq!(e.get(k), Some(v), "{k} aus der Basis bleibt");
        }
    }
}

#[cfg(test)]
mod run_output_tests {
    //! `run_command`-Ausgabe mit fester Breite durch die echte Emulation und die Shell-Integration (#193).
    use super::*;
    use alacritty_terminal::event::VoidListener;

    const COLS: usize = 40;
    /// PowerShell-Prompt wie `PS_INIT`: Befehlsende, Ordner, Prompt-Anfang, Prompt-Text, Eingabe-Anfang.
    const PROMPT: &str = "\x1b]133;D;0\x07\x1b]9;9;\"C:\\\"\x07\x1b]133;A\x07PS C:\\> \x1b]133;B\x07";

    /// Emulation plus Shell-Zustand, gefüttert wie im Lese-Thread von `Session::spawn` (Chunk an den Ereignissen geteilt).
    struct Fake {
        term: Term<VoidListener>,
        p: Processor,
        sc: OscScanner,
        pending: Option<u64>,
        hs: HistoryTrack,
        st: Arc<Mutex<ShellState>>,
        cw: crate::conhost_wrap::ConhostWrap,
    }

    impl Fake {
        fn new(cols: usize, lines: usize) -> Self {
            Self::with_history(cols, lines, Config::default().scrolling_history)
        }

        /// Wie `Session::spawn`: Emulation mit `HISTORY_SLACK` Zeilen mehr, `HistoryTrack` kürzt auf `scrolling_history`.
        fn with_history(cols: usize, lines: usize, scrolling_history: usize) -> Self {
            let config = Config { scrolling_history: scrolling_history + HISTORY_SLACK, ..Config::default() };
            Fake {
                term: Term::new(config, &TermSize::new(cols, lines), VoidListener),
                p: Processor::new(),
                sc: OscScanner::default(),
                pending: None,
                hs: HistoryTrack::new(scrolling_history, Arc::new(std::sync::atomic::AtomicU64::new(0))),
                st: Arc::new(Mutex::new(ShellState::default())),
                cw: Default::default(),
            }
        }

        fn base(&self) -> u64 {
            self.hs.base()
        }

        fn cursor(&self) -> u64 {
            cursor_abs_in(&self.term, self.base())
        }

        /// Wie der Lese-Thread von `Session::spawn` (`advance_tracked`).
        fn feed(&mut self, bytes: &str) {
            let bytes = bytes.as_bytes();
            let (events, positions) = self.sc.feed_at(bytes);
            advance_tracked(&mut self.p, &mut self.term, &self.hs, bytes, events, positions, &mut self.pending, &self.st, &mut self.cw, |_, _, _| {});
        }

        fn last_mark(&self) -> Option<u64> {
            self.st.lock().unwrap().marks.last().copied()
        }

        /// Wie `feed`, als eigenes Lesestück (ein Frame der ConPTY) mit `ConhostWrap::chunk_end`.
        fn frame(&mut self, bytes: &str) {
            self.cw.chunk_begin(&self.term, bytes.as_bytes());
            self.feed(bytes);
            self.cw.chunk_end(&self.p, &self.term, true);
        }
    }

    /// Ein `run_command`: Prompt steht, `cmd` wird eingegeben (Echo + Enter), dann kommt `out` (Ausgabe samt neuem Prompt).
    /// `history` füllt vorher den Bildschirm (Zeilen laufen in den Verlauf).
    fn run(cols: usize, history: usize, cmd: &str, out: &str) -> RunOutput {
        run_in(Fake::new(cols, 8), history, cmd, out)
    }

    fn run_in(mut f: Fake, history: usize, cmd: &str, out: &str) -> RunOutput {
        for i in 0..history {
            f.feed(&format!("alt {i}\r\n"));
        }
        f.feed(PROMPT);
        let start_abs = f.cursor();
        let mark0 = f.last_mark();
        let seq0 = f.st.lock().unwrap().prompt_seq;
        f.feed(&format!("{cmd}\r\n"));
        f.feed(out);
        assert!(f.st.lock().unwrap().prompt_seq > seq0, "kein neuer Prompt");
        run_output(&f.term, f.base(), cmd, start_abs, mark0, f.last_mark(), true)
    }

    fn text(r: &RunOutput) -> String {
        assert!(r.first_ok, "Echo nicht gefunden: {r:?}");
        r.lines.join("\n")
    }

    #[test]
    fn exact_width_line_soft_wrapped_by_conpty() {
        // ConPTY lässt nach einer Zeile, die die Breite genau füllt, den Zeilenvorschub weg (die Zeile gilt als umbrochen):
        // OSC 133;A kommt bei „Umbruch ausstehend“, der Prompt-Text landet per Autowrap in der nächsten Zeile (WRAPLINE).
        let line = "x".repeat(COLS);
        for history in [0, 20] {
            let r = run(COLS, history, "'x'*40", &format!("{line}{PROMPT}"));
            assert_eq!(text(&r), line, "Verlauf {history}");
        }
    }

    #[test]
    fn exact_width_line_with_newline() {
        let line = "y".repeat(COLS);
        let r = run(COLS, 0, "'y'*40", &format!("{line}\r\n{PROMPT}"));
        assert_eq!(text(&r), line);
        // Mit Leerzeile vor dem Prompt (PowerShell nach formatierter Ausgabe).
        let r = run(COLS, 20, "'y'*40", &format!("{line}\r\n\r\n{PROMPT}"));
        assert_eq!(text(&r), line);
    }

    #[test]
    fn width_plus_one() {
        let line = "z".repeat(COLS + 1);
        let r = run(COLS, 0, "'z'*41", &format!("{line}\r\n{PROMPT}"));
        assert_eq!(text(&r), line, "eine umbrochene Zeile bleibt eine Zeile");
        // Eine Zeichen weniger als die Breite: kein Umbruch, kein ausstehender Umbruch.
        let short = "z".repeat(COLS - 1);
        let r = run(COLS, 20, "'z'*39", &format!("{short}\r\n{PROMPT}"));
        assert_eq!(text(&r), short);
        // Zwei volle Zeilen plus eins, im Verlauf.
        let long = "z".repeat(2 * COLS + 1);
        let r = run(COLS, 20, "'z'*81", &format!("{long}\r\n{PROMPT}"));
        assert_eq!(text(&r), long);
    }

    #[test]
    fn multiple_wraps() {
        // Drei volle Zeilen am Stück (genau 3 × Breite), ohne Zeilenvorschub vor dem Prompt.
        let line = "m".repeat(3 * COLS);
        let r = run(COLS, 20, "'m'*120", &format!("{line}{PROMPT}"));
        assert_eq!(text(&r), line);
        // Zweieinhalb Zeilen, dann zwei Zeilen genau in Breite (je mit und ohne Zeilenvorschub).
        let a = "a".repeat(2 * COLS + COLS / 2);
        let b = "b".repeat(COLS);
        let c = "c".repeat(COLS);
        let r = run(COLS, 20, "dreierlei", &format!("{a}\r\n{b}\r\n{c}{PROMPT}"));
        assert_eq!(text(&r), format!("{a}\n{b}\n{c}"));
    }

    #[test]
    fn exact_width_followed_by_wrapped_prompt() {
        // Der neue Prompt ist selbst länger als die Zeile (langer Ordner) und folgt direkt auf eine volle Ausgabezeile.
        let long = format!("\x1b]133;D;0\x07\x1b]133;A\x07PS C:\\{}> \x1b]133;B\x07", "o".repeat(COLS + 10));
        let line = "w".repeat(COLS);
        let r = run(COLS, 20, "'w'*40", &format!("{line}{long}"));
        assert_eq!(text(&r), line);
        let r = run(COLS, 20, "'w'*40", &format!("kurz\r\n{line}\r\n{long}"));
        assert_eq!(text(&r), format!("kurz\n{line}"));
    }

    #[test]
    fn no_output_stays_empty() {
        let r = run(COLS, 20, "$null", PROMPT);
        assert_eq!(text(&r), "");
    }

    /// Wie `Session::resize`: Marken über `resize_keeping` mitführen.
    fn resize_fake(f: &mut Fake, cols: usize, rows: usize, extra: &[u64]) -> Vec<Option<u64>> {
        let base = f.base();
        let mut st = f.st.lock().unwrap();
        let mut abs = st.marks.clone();
        abs.extend_from_slice(extra);
        let now = resize_keeping(&mut f.term, base, cols, rows, &abs);
        let (m, rest) = now.split_at(st.marks.len());
        st.marks = m.iter().flatten().copied().collect();
        rest.to_vec()
    }

    fn row_at(f: &Fake, abs: u64) -> String {
        lines_abs_in(&f.term, f.base(), abs, abs).pop().unwrap_or_default()
    }

    #[test]
    fn marks_and_pins_follow_a_reflowing_resize() {
        let mut f = Fake::new(20, 10);
        for i in 0..6 {
            f.feed(&format!("\x1b]133;A\x07P{i}> \x1b]133;B\x07cmd\r\n"));
            for j in 0..4 {
                f.feed(&format!("out{i}{j}-{}\r\n", "x".repeat(40)));
            }
        }
        f.feed("\x1b]133;A\x07P6> ");
        let marks = f.st.lock().unwrap().marks.clone();
        assert_eq!(marks.len(), 7);
        for (i, m) in marks.iter().enumerate() {
            assert!(row_at(&f, *m).starts_with(&format!("P{i}>")), "vorher {i}: {}", row_at(&f, *m));
        }
        let out_row = marks[3] + 4; // zweite Ausgabe nach P3 (jede ist drei Zeilen hoch)
        assert!(row_at(&f, out_row).starts_with("out31"), "{}", row_at(&f, out_row));
        let cont_row = marks[3] + 2; // Fortsetzungszeile der ersten Ausgabe nach P3
        assert!(row_at(&f, cont_row).starts_with("xxx"), "{}", row_at(&f, cont_row));
        let cmd_row = marks[5];
        // breiter: weniger Zeilen davor
        let pins = resize_fake(&mut f, 60, 10, &[cmd_row, out_row, cont_row]);
        let marks = f.st.lock().unwrap().marks.clone();
        assert_eq!(marks.len(), 7);
        for (i, m) in marks.iter().enumerate() {
            assert!(row_at(&f, *m).starts_with(&format!("P{i}>")), "breiter {i}: {}", row_at(&f, *m));
        }
        assert_eq!(marks.last().copied(), Some(f.cursor()), "Prompt-Zeile = Cursorzeile");
        assert!(row_at(&f, pins[0].unwrap()).starts_with("P5> cmd"));
        assert!(row_at(&f, pins[1].unwrap()).starts_with("out31"), "logische Zeile: {}", row_at(&f, pins[1].unwrap()));
        assert!(row_at(&f, pins[2].unwrap()).starts_with("out30"), "jetzt in einer Zeile: {}", row_at(&f, pins[2].unwrap()));
        // schmaler: mehr Zeilen davor
        let _ = resize_fake(&mut f, 12, 10, &[]);
        let marks = f.st.lock().unwrap().marks.clone();
        for (i, m) in marks.iter().enumerate() {
            assert!(row_at(&f, *m).starts_with(&format!("P{i}>")), "schmaler {i}: {}", row_at(&f, *m));
        }
        // zum Prompt springen trifft nach dem Größenwechsel die richtige Zeile
        let base = f.base();
        jump_mark_in(&mut f.term, base, &marks, -1);
        let top = f.term.grid().display_offset();
        assert!(top > 0);
        // nur die Höhe: nichts ändert sich
        let before = f.st.lock().unwrap().marks.clone();
        let _ = resize_fake(&mut f, 12, 6, &[]);
        assert_eq!(f.st.lock().unwrap().marks, before);
    }

    #[test]
    fn reflow_drops_marks_that_left_the_history() {
        let mut f = Fake::with_history(10, 4, 5);
        f.feed("\x1b]133;A\x07OLD> \r\n");
        for _ in 0..3 {
            f.feed("zzzzz\r\n");
        }
        f.feed("\x1b]133;A\x07NEW> ");
        assert_eq!(f.st.lock().unwrap().marks.len(), 2);
        // Ein Pin oberhalb des Verlaufs fällt heraus; die Marken bleiben, solange ihre Zeilen da sind.
        let pins = resize_fake(&mut f, 30, 4, &[0]);
        let marks = f.st.lock().unwrap().marks.clone();
        assert!(marks.iter().all(|m| row_at(&f, *m).ends_with('>')), "{marks:?}");
        assert!(pins[0].is_some());
    }

    #[test]
    fn mark_after_pending_wrap_is_next_row() {
        let mut f = Fake::new(COLS, 8);
        f.feed(&"q".repeat(COLS));
        assert!(f.term.grid().cursor.input_needs_wrap);
        f.feed("\x1b]133;A\x07$ ");
        assert_eq!(f.last_mark(), Some(1));
        // Ohne ausstehenden Umbruch: die Cursorzeile selbst.
        f.feed("\r\n\x1b]133;A\x07$ ");
        assert_eq!(f.last_mark(), Some(2));
        // Marke am Chunk-Ende, Prompt-Text (nach einer Farbsequenz) erst im nächsten Chunk.
        f.feed(&format!("\r\n{}\x1b]133;A\x07", "q".repeat(COLS)));
        assert_eq!(f.last_mark(), Some(3), "vorläufig: die Ausgabezeile");
        f.feed("\x1b[32m$ ");
        assert_eq!(f.last_mark(), Some(4));
    }

    #[test]
    fn mark_when_cr_or_cursor_move_cancels_the_wrap() {
        // oh-my-posh/starship: CR bzw. Cursorbewegung vor dem Prompt-Text heben den ausstehenden Umbruch auf; der Prompt
        // überschreibt dann die Ausgabezeile (bzw. steht, wo der Cursor hinspringt) – die Marke folgt dem.
        let mut f = Fake::new(COLS, 8);
        f.feed(&format!("{}\x1b]133;A\x07\r$ ", "q".repeat(COLS)));
        assert_eq!(f.last_mark(), Some(0));
        f.feed(&format!("\r\n{}\x1b]133;A\x07\x1b[5;1H$ ", "q".repeat(COLS)));
        assert_eq!(f.last_mark(), Some(4));
        // Wie im Lauf: Ausgabe mit CR vor dem Prompt endet mit dem überschriebenen Rest nicht in der Ausgabe.
        let line = "r".repeat(COLS);
        let prompt_cr = "\x1b]133;D;0\x07\x1b]133;A\x07\rPS C:\\> \x1b]133;B\x07";
        let r = run(COLS, 20, "'r'*40", &format!("kurz\r\n{line}{prompt_cr}"));
        assert_eq!(text(&r), "kurz");
    }

    /// Git-Bash-Prompt wie `shells::BASH_PC` plus Standard-PS1 von Git for Windows (beginnt mit einem Zeilenvorschub).
    const BASH_END: &str = "\x1b]133;D;0\x07\x1b]9;9;\"C:\\Users\\u\"\x07\x1b]133;A\x07";
    const BASH_PS1: &str = "\x1b[32m\r\nu@pc \x1b[35mMINGW64 \x1b[33m~\x1b[m\r\n$ ";

    #[test]
    fn exact_width_git_bash_on_system_conpty() {
        // #231, mitgeschnitten (ConPTY von Windows, 100 Spalten, hier auf COLS gekürzt): nach
        // `printf 'w%.0s' $(seq 1 100); echo` fehlt der Zeilenvorschub von `echo`; OSC 133;A kommt bei ausstehendem
        // Umbruch, ca. 300 ms später (Git Bash rechnet am Prompt) `ESC[?2004h`, dann `\r\n` aus PS1 und der Prompt-Text.
        // `run_command` wertet schon nach 80 ms Ruhe aus – früher fiel die Ausgabezeile dabei dem Prompt zu (leere Ausgabe).
        let line = "w".repeat(COLS);
        for history in [0, 20, 200] {
            let mut f = Fake::with_history(COLS, 8, 50);
            for i in 0..history {
                f.feed(&format!("alt {i}\r\n"));
            }
            f.feed(BASH_END);
            f.feed("\x1b[?2004h");
            f.feed(BASH_PS1);
            let start_abs = f.cursor();
            let mark0 = f.last_mark();
            let seq0 = f.st.lock().unwrap().prompt_seq;
            f.feed("printf w40\r\n\x1b]133;C\x07");
            f.feed(&line);
            f.feed(BASH_END);
            let out_row = f.cursor();
            let check = |f: &Fake, open: bool, what: &str| {
                let st = f.st.lock().unwrap();
                assert!(st.prompt_seq > seq0, "neuer Prompt ({what})");
                assert_eq!(st.mark_open, open, "{what}, Verlauf {history}");
                let r = run_output(&f.term, f.base(), "printf w40", start_abs, mark0, st.prompt_start(), true);
                assert_eq!(text(&r), line, "{what}, Verlauf {history}");
            };
            // Ruhe nach OSC 133;A: Marke vorläufig, ihre Zeile ist noch die Ausgabezeile.
            check(&f, true, "Prompt-Anfang offen");
            f.feed("\x1b[?2004h");
            check(&f, true, "Modus allein entscheidet nichts");
            // `\r` und `\n` in getrennten Stücken: das CR allein entscheidet noch nichts.
            f.feed("\x1b[32m\r");
            check(&f, true, "nach CR");
            f.feed(&BASH_PS1["\x1b[32m\r".len()..]);
            check(&f, false, "Prompt fertig");
            assert_eq!(f.last_mark(), Some(out_row + 1), "Marke in der Zeile nach der Ausgabe, Verlauf {history}");
            // Mitgelieferte ConPTY (OpenConsole): mit Zeilenvorschub, unverändert.
            let r = run_in(Fake::with_history(COLS, 8, 50), history, "printf w40", &format!("{line}\r\n{BASH_END}{BASH_PS1}"));
            assert_eq!(text(&r), line, "mit Zeilenvorschub, Verlauf {history}");
        }
        // Ein Prompt, der nach dem CR in die Zeile schreibt, überschreibt sie: die Marke bleibt dort.
        let mut f = Fake::new(COLS, 8);
        f.feed(&format!("x\r\n{line}\x1b]133;A\x07\r\x1b[K"));
        assert!(f.st.lock().unwrap().mark_open);
        f.feed("$ ");
        assert_eq!(f.last_mark(), Some(1));
        assert!(!f.st.lock().unwrap().mark_open);
        // Ohne ausstehenden Umbruch ist die Marke sofort fest.
        f.feed("\r\n\x1b]133;A\x07$ ");
        assert_eq!(f.last_mark(), Some(2));
        assert!(!f.st.lock().unwrap().mark_open);
    }

    #[test]
    fn exact_width_powershell_command_on_system_conpty() {
        // #264, Mitschnitt (System-conhost, Windows PowerShell, 100 Spalten): Prompt + Befehl füllen genau drei Zeilen.
        // conhost hat danach eine Leerzeile (absolute Sprünge späterer Prompts bestätigen das); die Ausgabe bleibt die
        // JSON-Zeile.
        let prompt = "PS C:\\Users\\u\\AppData\\Local\\Temp\\pd-conhost-cap-43416> ";
        let ps = format!("\x1b]7777;dur=3\x07\x1b]133;D;0\x07\x1b]9;9;\"C:\\x\"\x07\x1b]133;A\x07{prompt}\x1b]133;B\x07");
        let json = r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"bad_args: You cannot wait for your own session."}],"isError":true}}"#;
        let head = format!("'{json}' ");
        let pad = "a".repeat(300 - prompt.len() - head.len() - 2);
        let cmd = format!("{head}# {pad}");
        for system in [false, true] {
            let mut f = Fake::new(100, 30);
            f.cw = crate::conhost_wrap::ConhostWrap::new(system);
            for chunk in ["\x1b[6n", "\x1b[?9001h\x1b[?1004h", "\x1b[m\x1b]0;powershell.exe\x07\x1b[?25h", &ps] {
                f.frame(chunk);
            }
            let start_abs = f.cursor();
            let mark0 = f.last_mark();
            for chunk in [
                "\x1b[?25l".to_string(),
                "\x1b[36m'\x1b[?25h".into(),
                "\x1b[m\x1b[?25l".into(),
                format!("\x1b[36m\x08{head}\x1b[32m# {pad}\x1b[?25h"),
                "\x1b[m".into(),
                "\r\n".into(),
                format!("\x1b]7777;dur=19\x07{json}\r\n{ps}"),
            ] {
                f.frame(&chunk);
            }
            let st = f.st.lock().unwrap();
            let r = run_output(&f.term, f.base(), &cmd, start_abs, mark0, st.prompt_start(), true);
            assert_eq!(r.lines.iter().filter(|l| !l.is_empty()).cloned().collect::<Vec<_>>(), vec![json.to_string()], "System-ConPTY {system}: {r:?}");
        }
    }

    #[test]
    fn exact_width_git_bash_keeps_the_blank_line_on_system_conpty() {
        // #264: Wie oben, aber mit dem Umbruch wie conhost (Frames als einzelne Lesestücke): Die Leerzeile aus PS1 bleibt,
        // die Marke liegt auf ihr (wie mit der mitgelieferten ConPTY), die Ausgabe ist die volle Zeile.
        // Nur außerhalb der untersten Zeile: dort rollt conhost selbst richtig (`conhost_wrap`); mit vollem Verlauf daher
        // nach `clear` (Prompt wieder oben).
        let line = "w".repeat(COLS);
        for history in [0, 3, 200] {
            let mut f = Fake::with_history(COLS, 8, 50);
            f.cw = crate::conhost_wrap::ConhostWrap::new(true);
            for chunk in ["\x1b[6n", "\x1b[?9001h\x1b[?1004h", "\x1b[m\x1b]0;C:\\Program Files\\Git\\bin\\bash.exe\x07\x1b[?25h"] {
                f.frame(chunk);
            }
            for i in 0..history {
                f.frame(&format!("alt {i}\r\n"));
            }
            if history > 8 {
                f.frame("\x1b[H\x1b[2J");
            }
            f.frame(BASH_END);
            f.frame("\x1b[?2004h");
            f.frame(BASH_PS1);
            let start_abs = f.cursor();
            let mark0 = f.last_mark();
            f.frame("printf w40\r\n\x1b]133;C\x07");
            f.frame(&line);
            let out_row = f.cursor();
            f.frame(BASH_END);
            f.frame("\x1b[?2004h");
            f.frame(BASH_PS1);
            let st = f.st.lock().unwrap();
            assert!(!st.mark_open, "Verlauf {history}");
            assert_eq!(st.marks.last(), Some(&(out_row + 1)), "Marke auf der Leerzeile, Verlauf {history}");
            let r = run_output(&f.term, f.base(), "printf w40", start_abs, mark0, st.prompt_start(), true);
            assert_eq!(text(&r), line, "Verlauf {history}");
            drop(st);
            assert_eq!(lines_abs_in(&f.term, f.base(), out_row, out_row + 3), vec![line.clone(), String::new(), "u@pc MINGW64 ~".into(), "$".into()], "Verlauf {history}");
        }
    }

    #[test]
    fn exact_width_with_full_scrollback() {
        // Verlauf voll (kleines Limit): der Umbruch in der untersten Zeile rollt nur, die absolute Zeile wächst nicht –
        // die Marke darf dann nicht eine Zeile tiefer liegen (sonst endete die Ausgabe mit dem Prompt).
        let line = "f".repeat(COLS);
        for nl in ["", "\r\n"] {
            let mut f = Fake::with_history(COLS, 8, 10);
            for i in 0..40 {
                f.feed(&format!("alt {i}\r\n"));
            }
            assert_eq!(f.term.grid().history_size(), 10, "Verlauf voll");
            f.feed(&format!("{line}{nl}{PROMPT}"));
            let m = f.last_mark().unwrap();
            let rows = lines_abs_in(&f.term, f.base(), m - 1, m);
            assert_eq!(rows, vec![line.clone(), "PS C:\\>".to_string()], "Zeilenvorschub {nl:?}");
        }
    }

    #[test]
    fn full_history_keeps_absolute_lines_stable() {
        // #197: bei vollem Verlauf wächst die absolute Zählung weiter (verworfene Zeilen werden mitgezählt).
        let mut f = Fake::with_history(COLS, 8, 10);
        f.feed("\x1b]133;A\x07$ ");
        let m0 = f.last_mark().unwrap();
        for i in 0..100 {
            f.feed(&format!("zeile {i}\r\n"));
        }
        assert_eq!(f.term.grid().history_size(), 10, "Verlauf auf das Limit gekürzt");
        assert_eq!(f.base(), 100 + 1 - 8 - 10, "verworfene Zeilen gezählt");
        assert_eq!(f.cursor(), 100, "Cursor in absoluter Zeile 100");
        assert_eq!(lines_abs_in(&f.term, f.base(), 99, 99), vec!["zeile 99".to_string()]);
        // Die erste Marke ist aus dem Verlauf gefallen: Lesen davon liefert die älteste noch vorhandene Zeile.
        assert_eq!(m0, 0);
        assert_eq!(lines_abs_in(&f.term, f.base(), 0, 0), vec!["zeile 83".to_string()]);
        // Verlauf löschen (CSI 3J) zählt ebenfalls als verworfen: die Bildschirmzeilen behalten ihre Nummern.
        f.feed("\x1b[3J");
        assert_eq!(f.term.grid().history_size(), 0);
        assert_eq!(f.cursor(), 100);
        assert_eq!(lines_abs_in(&f.term, f.base(), 99, 99), vec!["zeile 99".to_string()]);
    }

    /// #221: RIS im alternativen Bildschirm leert auch den Verlauf des Hauptbildschirms – das zählt als verworfen,
    /// damit absolute Zeilen (Marken) stimmen. Ein normales Verlassen zählt nichts, ebenso nach einem Größenwechsel im
    /// alternativen Bildschirm (Länge dann unbekannt).
    #[test]
    fn ris_in_alt_screen_counts_dropped_history() {
        let fill = |f: &mut Fake| {
            for i in 0..30 {
                f.feed(&format!("zeile {i}\r\n"));
            }
        };
        // Verlassen ohne RIS: nichts verworfen.
        let mut f = Fake::with_history(COLS, 8, 100);
        fill(&mut f);
        let (base, hist) = (f.base(), f.term.grid().history_size());
        assert!(hist > 0);
        f.feed("\x1b[?1049hvim\r\n\x1b[?1049l");
        assert_eq!((f.base(), f.term.grid().history_size()), (base, hist));
        // RIS im alternativen Bildschirm: der ganze Verlauf zählt als verworfen.
        f.feed("\x1b[?1049hvim\x1bc");
        assert_eq!(f.term.grid().history_size(), 0);
        assert_eq!(f.base(), base + hist as u64);
        // Ebenso, wenn das RIS in einem Synchronized Update steht (vte verarbeitet den Block erst an dessen Ende).
        let mut f = Fake::with_history(COLS, 8, 100);
        fill(&mut f);
        let (base, hist) = (f.base(), f.term.grid().history_size());
        f.feed("\x1b[?1049h\x1b[?2026hx\x1bcy\x1b[?2026l");
        assert_eq!(f.base(), base + hist as u64);
        // Größenwechsel im alternativen Bildschirm: Länge unbekannt, beim Zurückkehren wird nichts gezählt.
        let mut f = Fake::with_history(COLS, 8, 100);
        fill(&mut f);
        let base = f.base();
        f.feed("\x1b[?1049h");
        f.term.resize(TermSize::new(COLS, 20));
        HistoryTrack::resized(&f.hs.primary, &f.term);
        f.feed("\x1b[?1049l");
        assert_eq!(f.base(), base, "Zeilen aus dem Verlauf in den größeren Bildschirm sind nicht verworfen");
        // Auf dem Hauptbildschirm gemerkt: ein späteres RIS im alternativen Bildschirm zählt wieder.
        let hist = f.term.grid().history_size();
        f.feed("\x1b[?1049h\x1bc");
        assert_eq!(f.base(), base + hist as u64);
    }

    #[test]
    fn run_command_with_full_history() {
        // #197: vorher lieferte schon `echo hi` bei vollem Verlauf nichts (Echo nicht gefunden).
        for history in [40, 200] {
            let r = run_in(Fake::with_history(COLS, 8, 10), history, "echo hi", &format!("hi\r\n{PROMPT}"));
            assert_eq!(text(&r), "hi", "Verlauf {history}");
            // Ausgabe länger als Bildschirm und Verlauf zusammen: der Anfang ist weg, der Rest stimmt.
            let many: Vec<String> = (0..30).map(|i| format!("z{i}")).collect();
            let r = run_in(Fake::with_history(COLS, 8, 10), history, "1..30", &format!("{}\r\n{PROMPT}", many.join("\r\n")));
            assert!(!r.first_ok, "Echo ist aus dem Verlauf gefallen");
            let line = "f".repeat(COLS);
            let r = run_in(Fake::with_history(COLS, 8, 10), history, "'f'*40", &format!("{line}{PROMPT}"));
            assert_eq!(text(&r), line, "genaue Breite, Verlauf {history}");
            let r = run_in(Fake::with_history(COLS, 8, 10), history, "'f'*40", &format!("{line}\r\n{PROMPT}"));
            assert_eq!(text(&r), line, "genaue Breite mit Zeilenvorschub, Verlauf {history}");
        }
        // Mehrere Befehle hintereinander in derselben Sitzung (mark0 = Marke des vorherigen Prompts).
        let mut f = Fake::with_history(COLS, 8, 10);
        for i in 0..50 {
            f.feed(&format!("alt {i}\r\n"));
        }
        f.feed(PROMPT);
        for i in 0..20 {
            let start_abs = f.cursor();
            let mark0 = f.last_mark();
            let cmd = format!("echo n{i}");
            f.feed(&format!("{cmd}\r\nn{i}\r\n{PROMPT}"));
            let r = run_output(&f.term, f.base(), &cmd, start_abs, mark0, f.last_mark(), true);
            assert_eq!(text(&r), format!("n{i}"), "Befehl {i}");
        }
    }

    #[test]
    fn prompt_jumps_with_full_history() {
        // Prompt-Navigation: Marken sind absolut; bei vollem Verlauf landen die Sprünge trotzdem auf dem Prompt.
        let mut f = Fake::with_history(COLS, 8, 30);
        for i in 0..60 {
            f.feed(&format!("{PROMPT}cmd{i}\r\nout{i}\r\nout{i}b\r\n"));
        }
        f.feed(PROMPT);
        assert_eq!(f.term.grid().history_size(), 30);
        let marks = f.st.lock().unwrap().marks.clone();
        let top_row = |f: &Fake| {
            let off = f.term.grid().display_offset() as i32;
            f.term.bounds_to_string(Point::new(Line(-off), Column(0)), Point::new(Line(-off), Column(COLS - 1))).trim_end().to_string()
        };
        jump_mark_in(&mut f.term, f.hs.base(), &marks, -1);
        assert_eq!(top_row(&f), "PS C:\\> cmd57");
        jump_mark_in(&mut f.term, f.hs.base(), &marks, -1);
        assert_eq!(top_row(&f), "PS C:\\> cmd56");
        jump_mark_in(&mut f.term, f.hs.base(), &marks, 1);
        assert_eq!(top_row(&f), "PS C:\\> cmd57");
        // Ganz nach oben: ältester noch vorhandener Prompt, dann der Anfang des Verlaufs.
        for _ in 0..20 {
            jump_mark_in(&mut f.term, f.hs.base(), &marks, -1);
        }
        assert_eq!(f.term.grid().display_offset(), 30);
    }

    #[test]
    fn zsh_partial_line_mark_is_not_output() {
        // #57: zsh mit PROMPT_SP – unsere precmd-Funktion schreibt die Markierung (`%` + Leerzeichen bis über den Rand +
        // CR) vor dem Prompt-Anfang. `printf x` liefert genau `x`, eine Ausgabe „100%“ mit Zeilenende bleibt.
        let zsh = |f: &mut Fake| {
            let fill = " ".repeat(COLS - 1);
            f.feed(&format!("%{fill}\r\x1b]133;D;0\x07\x1b]133;A\x07~ % "));
        };
        let mut f = Fake::new(COLS, 8);
        f.feed("\x1b]133;A\x07~ % ");
        for (cmd, out, want) in [("printf x", "x", "x"), ("echo 100%", "100%\r\n", "100%"), ("printf 'a\\nb'", "a\r\nb", "a\nb")] {
            let mark0 = f.last_mark();
            let start_abs = f.cursor();
            f.feed(&format!("{cmd}\r\n{out}"));
            zsh(&mut f);
            let r = run_output_eol(&f.term, f.base(), cmd, start_abs, mark0, f.last_mark(), true, true);
            assert_eq!(text(&r), want, "{cmd}");
        }
        // Ohne zsh (eol_mark aus) bleibt die Zeile, wie sie ist
        let mark0 = f.last_mark();
        let start_abs = f.cursor();
        f.feed("printf y\r\ny");
        zsh(&mut f);
        assert_eq!(text(&run_output(&f.term, f.base(), "printf y", start_abs, mark0, f.last_mark(), true)), "y%");
    }

    #[test]
    fn without_mark_wrapped_prompt_still_skipped() {
        // cmd meldet keinen Prompt-Anfang: Ende über die Cursorzeile; ein umbrochener langer Prompt fällt ganz weg.
        let mut f = Fake::new(COLS, 8);
        let prompt = format!("C:\\{}>", "k".repeat(COLS + 5));
        f.feed(&prompt);
        let start_abs = f.cursor();
        f.feed("echo hallo\r\nhallo\r\n\r\n");
        f.feed(&prompt);
        let r = run_output(&f.term, f.base(), "echo hallo", start_abs, None, None, true);
        assert_eq!(text(&r), "hallo");
    }
}

#[cfg(test)]
mod osc52_tests {
    use super::*;

    /// Schreibt in einen geteilten Puffer: so lässt sich prüfen, dass nichts an das Programm zurückgeht.
    struct Sink(Arc<Mutex<Vec<u8>>>);
    impl Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Bytes durch die echte Emulation (mit der Konfiguration der Sitzungen) schicken.
    fn feed(bytes: &[u8]) -> (ClipboardRequest, Vec<u8>) {
        let out = Arc::new(Mutex::new(Vec::new()));
        let listener = Listener::new(Arc::new(Mutex::new(Box::new(Sink(out.clone())))));
        let clipboard = listener.clipboard.clone();
        let mut term = Term::new(term_config(100), &TermSize::new(80, 24), listener);
        let mut p: Processor = Processor::new();
        p.advance(&mut term, bytes);
        let got = std::mem::take(&mut *clipboard.lock().unwrap());
        let written = out.lock().unwrap().clone();
        (got, written)
    }

    fn text(t: &str, count: u32) -> ClipboardRequest {
        ClipboardRequest { text: Some(t.into()), too_large: None, count }
    }

    fn b64(s: &[u8]) -> String {
        crate::mcp::base64(s)
    }

    #[test]
    fn osc52_copy_reaches_listener() {
        // BEL als Abschluss (Claude Code, tmux) und ST (ESC \).
        let (got, written) = feed(format!("\x1b]52;c;{}\x07", b64(b"hello")).as_bytes());
        assert_eq!(got, text("hello", 1));
        assert!(written.is_empty());
        let (got, _) = feed(format!("vorher\x1b]52;c;{}\x1b\\nachher", b64("Grüße ✓\nzweite Zeile".as_bytes())).as_bytes());
        assert_eq!(got, text("Grüße ✓\nzweite Zeile", 1));
    }

    #[test]
    fn osc52_selection_targets_also_copy() {
        // „p“/„s“ (primäre Auswahl) – Windows hat nur eine Zwischenablage.
        for target in ["p", "s"] {
            let (got, _) = feed(format!("\x1b]52;{target};{}\x07", b64(b"sel")).as_bytes());
            assert_eq!(got, text("sel", 1), "Ziel {target}");
        }
        // Der letzte von mehreren Wünschen gewinnt, gezählt werden alle.
        let (got, _) = feed(format!("\x1b]52;c;{}\x07\x1b]52;c;{}\x07", b64(b"eins"), b64(b"zwei")).as_bytes());
        assert_eq!(got, text("zwei", 2));
    }

    #[test]
    fn osc52_read_request_is_never_answered() {
        // Lesewunsch: keine Antwort an das Programm, kein Kopierwunsch.
        let (got, written) = feed(b"\x1b]52;c;?\x07");
        assert!(got.is_empty());
        assert!(written.is_empty(), "Antwort an das Programm: {:?}", String::from_utf8_lossy(&written));
        assert_eq!(term_config(10).osc52, Osc52::OnlyCopy);
    }

    #[test]
    fn osc52_empty_payload_is_ignored() {
        // Leerer Inhalt würde die Zwischenablage leeren: kein Wunsch, kein Zähler.
        let (got, _) = feed(b"\x1b]52;c;\x07");
        assert_eq!(got, ClipboardRequest::default());
        let (got, _) = feed(format!("\x1b]52;c;{}\x07\x1b]52;c;\x07", b64(b"bleibt")).as_bytes());
        assert_eq!(got, text("bleibt", 1));
    }

    #[test]
    fn osc52_size_limit_keeps_last_valid_text() {
        let mut r = ClipboardRequest::default();
        r.add("x".repeat(OSC52_MAX_BYTES));
        assert_eq!(r.text.as_deref().map(str::len), Some(OSC52_MAX_BYTES));
        assert_eq!(r.too_large, None);
        // Gültig, dann zu groß im selben Durchgang: der gültige Text bleibt, dazu die Warnung.
        let big = vec![b'a'; OSC52_MAX_BYTES + 3];
        let (got, _) = feed(format!("\x1b]52;c;{}\x07\x1b]52;c;{}\x07", b64(b"klein"), b64(&big)).as_bytes());
        assert_eq!(got, ClipboardRequest { text: Some("klein".into()), too_large: Some(OSC52_MAX_BYTES + 3), count: 2 });
        assert!(!got.is_empty());
    }
}

#[cfg(all(test, windows))]
mod win_env_tests {
    use portable_pty::CommandBuilder;

    /// Die Standard-Umgebung eines Terminals (portable-pty frischt sie aus der Registry auf) muss den angemeldeten
    /// Benutzer behalten: HKLM\...\Session Manager\Environment enthält `USERNAME=SYSTEM`, das wie bei
    /// CreateEnvironmentBlock nicht übernommen werden darf. Auch die Benutzer-Variablen der Anmeldung bleiben.
    #[test]
    fn registry_refresh_keeps_the_current_user() {
        let cmd = CommandBuilder::new("cmd.exe");
        for k in ["USERNAME", "USERDOMAIN", "USERPROFILE"] {
            if let Some(want) = std::env::var_os(k) {
                assert_eq!(cmd.get_env(k), Some(want.as_os_str()), "{k} aus der Prozessumgebung, nicht aus HKLM");
            }
        }
        assert_ne!(cmd.get_env("USERNAME").map(|v| v.to_ascii_uppercase()), Some("SYSTEM".into()));
    }
}

#[cfg(all(test, windows))]
mod win_job_tests {
    use super::*;
    use crate::shells::ShellSpec;

    #[test]
    fn a_windows_session_starts_inside_its_job_and_reports_background_processes() {
        let ctx = egui::Context::default();
        let shell = ShellSpec { id: "cmd".into(), label: "cmd".into(), program: "cmd.exe".into(), args: vec!["/q".into()] };
        let s = Session::spawn(&ctx, SpawnOptions { shell: &shell, cwd: None, restore_text: None, initial_input: None, scrollback_lines: 100, env: Vec::new(), user_env: vec![], view: None, inherit_env: false }).expect("Sitzung startet");
        assert!(s.job_key().is_some(), "Sitzung hat einen Job");
        assert!(s.lingering(&crate::platform::process::ProcInfo::default()).is_empty(), "nur die Shell: nichts");
        let pid = s.shell_pid.expect("Shell-PID");
        assert!(s.job.as_ref().unwrap().pids().unwrap_or_default().contains(&pid), "Shell im Job");
        assert!(s.end_job());
    }
}

#[cfg(test)]
mod vt_reply_tests {
    use super::*;
    use crate::theme::Theme;
    use eframe::egui::Color32;

    /// Schreibt in einen geteilten Puffer (wie das Pseudo-Terminal).
    struct Sink(Arc<Mutex<Vec<u8>>>);
    impl Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Eine Sitzung ohne Prozess: Emulation, Listener und Scanner wie im PTY-Thread.
    struct Rig {
        term: Term<Listener>,
        lst: Listener,
        p: Processor,
        scanner: OscScanner,
        view: Mutex<ReplyView>,
        out: Arc<Mutex<Vec<u8>>>,
        shell: Arc<Mutex<ShellState>>,
        stale: AtomicBool,
        deferred: Vec<Reply>,
        guard: crate::vtkeys::KittyStackGuard,
        osc_limit: crate::osc::OscLimit,
        hs: HistoryTrack,
        pending: Option<u64>,
    }

    fn theme() -> Theme {
        let mut t = crate::theme::all().swap_remove(0);
        t.fg = Color32::from_rgb(0xab, 0xb2, 0xbf);
        t.bg = Color32::from_rgba_unmultiplied(0x1e, 0x21, 0x27, 230);
        t.cursor = Color32::from_rgb(0x52, 0x8b, 0xff);
        t.ansi[1] = Color32::from_rgb(0xe0, 0x6c, 0x75);
        t
    }

    impl Rig {
        fn new() -> Rig {
            let out = Arc::new(Mutex::new(Vec::new()));
            let lst = Listener::new(Arc::new(Mutex::new(Box::new(Sink(out.clone())))));
            let term = Term::new(term_config(100 + HISTORY_SLACK), &TermSize::new(100, 30), lst.clone());
            Rig {
                term,
                lst,
                p: Processor::new(),
                scanner: OscScanner::default(),
                view: Mutex::new(ReplyView { theme: theme(), cell_w: 9, cell_h: 18 }),
                out,
                shell: Default::default(),
                stale: AtomicBool::new(false),
                deferred: Vec::new(),
                guard: Default::default(),
                osc_limit: Default::default(),
                hs: HistoryTrack::new(100, Arc::new(std::sync::atomic::AtomicU64::new(0))),
                pending: None,
            }
        }

        fn guard_depth(&self) -> usize {
            self.guard.depth()
        }

        /// Ausgabe des Programms verarbeiten (wie der PTY-Thread) und die Antworten an das Programm liefern.
        fn feed(&mut self, s: &str) -> String {
            // wie der Lese-Thread: erst die OSC-Grenze und der kitty-Wächter, dann Scanner und Emulation
            let bytes = self.osc_limit.filter(s.as_bytes()).into_owned();
            let bytes = self.guard.filter(&bytes).into_owned();
            let bytes = &bytes[..];
            let scanned = self.scanner.feed_at(bytes);
            let mut rd = ReaderState { hs: &self.hs, pending: &mut self.pending, lst: &self.lst, shell_state: &self.shell, stale: &self.stale, deferred: &mut self.deferred, kitty_guard: &mut self.guard, conhost_wrap: &mut Default::default() };
            process_chunk(&mut self.p, &mut self.term, bytes, scanned, &mut rd);
            release_deferred(&self.p, &self.lst, &mut self.deferred);
            let r = self.lst.take_reply_bytes(&self.term, &self.view);
            self.lst.write_out(&r);
            String::from_utf8(std::mem::take(&mut *self.out.lock().unwrap())).unwrap()
        }
    }

    /// Während ein Synchronized Update puffert, kommen Antworten des Scanners erst nach dem Block – hinter denen der
    /// Emulation aus dem Block (Reihenfolge wie im Strom).
    #[test]
    fn scanner_replies_wait_for_synchronized_update() {
        let mut r = Rig::new();
        let out = r.feed("\x1b[?2026h\x1b[6n\x1b[16t");
        assert_eq!(out, "", "nichts, solange der Block offen ist");
        let out = r.feed("\x1b[?2026l");
        assert_eq!(out, "\x1b[1;1R\x1b[6;18;9t");
        // Block endet und eine neue Anfrage folgt im selben Stück: die zurückgehaltene Antwort zuerst.
        let out = r.feed("\x1b[?2026h\x1b[>q");
        assert_eq!(out, "");
        let out = r.feed("\x1b[?2026l\x1b[16t");
        assert!(out.starts_with("\x1bP>|Paneldeck ") && out.ends_with("\x1b\\\x1b[6;18;9t"), "{out:?}");
    }

    /// #212: Ein Synchronized Update, das mit immer neuen `?2026h` offen bleibt, sammelt nicht endlos Antworten an.
    #[test]
    fn deferred_replies_are_bounded() {
        let mut r = Rig::new();
        let flood = "\x1b[?2026h\x1b[16t".repeat(1000);
        for _ in 0..20 {
            assert_eq!(r.feed(&flood), "");
            assert!(r.deferred.len() <= REPLIES_MAX, "{}", r.deferred.len());
        }
        assert_eq!(r.deferred.len(), REPLIES_MAX);
        // Endet der Block doch, kommen die gesammelten Antworten (höchstens die Grenze).
        let out = r.feed("\x1b[?2026l");
        assert_eq!(out.matches("\x1b[6;18;9t").count(), REPLIES_MAX);
        assert!(r.deferred.is_empty());
        assert_eq!(r.feed("\x1b[16t"), "\x1b[6;18;9t");
    }

    /// #212: Ein nie beendetes OSC (`printf '\e]0;'; yes`) wächst im Lese-Weg nicht über die Grenze; danach geht alles
    /// normal weiter.
    #[test]
    fn unterminated_osc_is_bounded() {
        // Kleine Grenze, deren Ausgabe hier gezählt wird; die des Rigs lässt alles durch.
        let mut g = crate::osc::OscLimit::with_limit(4096);
        let mut r = Rig::new();
        r.osc_limit = crate::osc::OscLimit::with_limit(usize::MAX);
        let mut feed = |r: &mut Rig, s: &str| {
            let b = g.filter(s.as_bytes()).into_owned();
            r.feed(std::str::from_utf8(&b).unwrap());
            b.iter().filter(|b| **b >= 0x20).count()
        };
        feed(&mut r, "\x1b]0;");
        let chunk = "y\n".repeat(32 * 1024);
        let mut passed = 0usize;
        for _ in 0..64 {
            passed += feed(&mut r, &chunk);
        }
        // Höchstens die Grenze plus Ersatzzeichen hat vte gesehen.
        assert!(passed <= 4096 + 3, "{passed}");
        // Ende des OSC: Titel gekürzt (mit Ersatzzeichen), danach Text und Antworten wie gewohnt.
        feed(&mut r, "y\x07");
        let title = r.lst.title.lock().unwrap().clone().unwrap_or_default();
        assert!(title.len() <= 4096 + 3 && title.starts_with("yyy"), "{}", title.len());
        assert_eq!(r.feed("\x1b[16t"), "\x1b[6;18;9t");
    }

    /// Eine Sitzung beantwortet Abfragen mit dem Theme, das ihr beim Start mitgegeben wurde (auch ungezeichnet).
    #[test]
    fn spawn_view_seeds_replies() {
        let dracula = crate::theme::all().into_iter().find(|t| t.name == "Dracula").unwrap();
        let mut r = Rig::new();
        *r.view.lock().unwrap() = ReplyView { theme: dracula, cell_w: 8, cell_h: 17 };
        assert_eq!(r.feed("\x1b]11;?\x07\x1b[16t"), "\x1b]11;rgb:2828/2a2a/3636\x07\x1b[6;17;8t");
    }

    /// Der ganze Weg des Lese-Threads (Wächter → Scanner → Emulation): eine Push-Flut bringt den Hub nicht zum Absturz,
    /// stehen gebliebene kitty-Flags verwirft der Prompt, RIS leert alles.
    #[test]
    fn reader_path_caps_kitty_and_resets() {
        let mut r = Rig::new();
        r.feed(&"\x1b[>1\x00u".repeat(5000));
        assert_eq!(r.feed("\x1b[?u"), "\x1b[?1u");
        assert_eq!(r.guard_depth(), crate::vtkeys::KITTY_STACK_CAP);
        // Prompt der Shell (OSC 133;A) mit noch gesetzten Flags: Stapel verworfen
        assert_eq!(r.feed("\x1b]133;A\x07PS> \x1b[?u"), "\x1b[?0u");
        assert_eq!(r.guard_depth(), 0);
        r.feed("\x1b[>5u\x1b[>5u");
        assert_eq!(r.feed("\x1bc\x1b[?u"), "\x1b[?0u");
        assert_eq!(r.guard_depth(), 0);
    }

    /// Regression (#183 Review 3): Prompt auf dem Hauptbildschirm, danach im selben Chunk Pushes auf dem alternativen
    /// Bildschirm – auch innerhalb eines Synchronized Update. Der Wächter darf den alternativen Stapel dabei nicht
    /// vergessen (alacritty behält ihn über 1049-Wechsel); sonst Panik ab 4096 Einträgen.
    #[test]
    fn reader_path_keeps_alt_kitty_stack_across_prompts() {
        let cap = crate::vtkeys::KITTY_STACK_CAP;
        let pushes = "\x1b[>1u".repeat(cap);
        for sync in [false, true] {
            let mut r = Rig::new();
            r.feed("\x1b[?1049h\x1b[>1u");
            let body = format!("\x1b[?1049l\x1b[>1u\x1b]133;A\x07\x1b[?1049h{pushes}");
            let chunk = if sync { format!("\x1b[?2026h{body}\x1b[?2026l") } else { body };
            for _ in 0..100 {
                r.feed(&chunk);
            }
            assert!(r.guard_depth() <= cap, "{sync}");
            // alacritty hat auf dem alternativen Bildschirm höchstens so viele Einträge wie der Wächter zählt
            assert_eq!(r.feed(&format!("\x1b[<{cap}u\x1b[?u")), "\x1b[?0u", "{sync}");
        }
    }

    /// RIS (`ESC c`) setzt von Programmen geänderte Farben auf das Theme zurück (wie xterm/Windows Terminal).
    #[test]
    fn full_reset_restores_theme_colours() {
        let mut r = Rig::new();
        r.feed("\x1b]11;rgb:12/34/56\x07\x1b]10;rgb:ff/00/00\x07\x1b]4;1;rgb:00/ff/00\x07\x1b]12;rgb:01/02/03\x07");
        assert!(theme().with_overrides(r.term.colors()).is_some());
        r.feed("\x1bc");
        assert!(theme().with_overrides(r.term.colors()).is_none(), "alle Farben wieder aus dem Theme");
        assert_eq!(r.feed("\x1b]11;?\x07"), "\x1b]11;rgb:1e1e/2121/2727\x07");
    }

    #[test]
    fn colour_queries_answer_with_theme() {
        let mut r = Rig::new();
        assert_eq!(r.feed("\x1b]10;?\x1b\\"), "\x1b]10;rgb:abab/b2b2/bfbf\x1b\\");
        // Hintergrund ohne Transparenz; BEL-Abschluss bleibt BEL.
        assert_eq!(r.feed("\x1b]11;?\x07"), "\x1b]11;rgb:1e1e/2121/2727\x07");
        assert_eq!(r.feed("\x1b]12;?\x1b\\"), "\x1b]12;rgb:5252/8b8b/ffff\x1b\\");
        assert_eq!(r.feed("\x1b]4;1;?\x1b\\"), "\x1b]4;1;rgb:e0e0/6c6c/7575\x1b\\");
        // Würfel- und Graufarben aus der festen Palette.
        assert_eq!(r.feed("\x1b]4;196;?\x07"), "\x1b]4;196;rgb:ffff/0000/0000\x07");
        assert_eq!(r.feed("\x1b]4;232;?\x07"), "\x1b]4;232;rgb:0808/0808/0808\x07");
    }

    #[test]
    fn colour_queries_follow_overrides_and_resets() {
        let mut r = Rig::new();
        // Setzen: Abfrage liefert den gesetzten Wert, nichts wird geschrieben.
        assert_eq!(r.feed("\x1b]11;#102030\x1b\\\x1b]10;rgb:aa/bb/cc\x1b\\\x1b]12;#010203\x07\x1b]4;1;#445566\x07\x1b]4;100;#778899\x07"), "");
        assert_eq!(r.feed("\x1b]11;?\x1b\\"), "\x1b]11;rgb:1010/2020/3030\x1b\\");
        assert_eq!(r.feed("\x1b]10;?\x1b\\"), "\x1b]10;rgb:aaaa/bbbb/cccc\x1b\\");
        assert_eq!(r.feed("\x1b]12;?\x1b\\"), "\x1b]12;rgb:0101/0202/0303\x1b\\");
        assert_eq!(r.feed("\x1b]4;1;?\x1b\\"), "\x1b]4;1;rgb:4444/5555/6666\x1b\\");
        assert_eq!(r.feed("\x1b]4;100;?\x1b\\"), "\x1b]4;100;rgb:7777/8888/9999\x1b\\");
        // Die Darstellung nutzt die gesetzten Farben vor dem Theme.
        let eff = theme().with_overrides(r.term.colors()).unwrap();
        assert_eq!(eff.bg, Color32::from_rgba_unmultiplied(0x10, 0x20, 0x30, 230));
        assert_eq!(eff.ansi[1], Color32::from_rgb(0x44, 0x55, 0x66));
        // Zurücksetzen: OSC 110/111/112 einzeln, OSC 104 mit Index bzw. ohne (alle).
        r.feed("\x1b]111\x1b\\\x1b]110\x07\x1b]112\x07");
        assert_eq!(r.feed("\x1b]11;?\x1b\\"), "\x1b]11;rgb:1e1e/2121/2727\x1b\\");
        assert_eq!(r.feed("\x1b]10;?\x1b\\"), "\x1b]10;rgb:abab/b2b2/bfbf\x1b\\");
        assert_eq!(r.feed("\x1b]12;?\x1b\\"), "\x1b]12;rgb:5252/8b8b/ffff\x1b\\");
        r.feed("\x1b]104;1\x07");
        assert_eq!(r.feed("\x1b]4;1;?\x07"), "\x1b]4;1;rgb:e0e0/6c6c/7575\x07");
        assert_eq!(r.feed("\x1b]4;100;?\x07"), "\x1b]4;100;rgb:7777/8888/9999\x07");
        r.feed("\x1b]104\x07");
        assert_eq!(r.feed("\x1b]4;100;?\x07"), "\x1b]4;100;rgb:8787/8787/0000\x07");
        assert!(theme().with_overrides(r.term.colors()).is_none());
    }

    #[test]
    fn theme_change_reaches_replies() {
        let mut r = Rig::new();
        let mut t = theme();
        t.bg = Color32::from_rgb(0xfa, 0xfa, 0xfa);
        r.view.lock().unwrap().theme = t;
        assert_eq!(r.feed("\x1b]11;?\x07"), "\x1b]11;rgb:fafa/fafa/fafa\x07");
    }

    #[test]
    fn replies_keep_request_order() {
        // fish/Neovim: OSC 11 mit DA1 als Wächter – die Farbantwort muss vor der DA1-Antwort ankommen.
        let mut r = Rig::new();
        let got = r.feed("\x1b]11;?\x1b\\\x1b[c");
        assert_eq!(got, "\x1b]11;rgb:1e1e/2121/2727\x1b\\\x1b[?6c");
        // Ebenso XTVERSION (vom Scanner erkannt) zwischen Antworten der Emulation.
        let got = r.feed("\x1b[5n\x1b[>q\x1b[c");
        assert_eq!(got, format!("\x1b[0n\x1bP>|Paneldeck {}\x1b\\\x1b[?6c", env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn size_and_identity_replies() {
        let mut r = Rig::new();
        // 14t: Textbereich in Pixeln (Zeilen×Zellhöhe, Spalten×Zellbreite), 16t: Zelle, 18t: Zeichen.
        assert_eq!(r.feed("\x1b[14t"), "\x1b[4;540;900t");
        assert_eq!(r.feed("\x1b[16t"), "\x1b[6;18;9t");
        assert_eq!(r.feed("\x1b[18t"), "\x1b[8;30;100t");
        let ver = format!("\x1bP>|Paneldeck {}\x1b\\", env!("CARGO_PKG_VERSION"));
        assert_eq!(r.feed("\x1b[>q"), ver);
        assert_eq!(r.feed("\x1b[>0q"), ver);
        // Neue Zellgröße (andere Schrift/Skalierung) gilt sofort.
        *r.view.lock().unwrap() = ReplyView { theme: theme(), cell_w: 10, cell_h: 21 };
        assert_eq!(r.feed("\x1b[16t\x1b[14t"), "\x1b[6;21;10t\x1b[4;630;1000t");
        // Nicht verwechseln: DECSCUSR, DA2.
        assert_eq!(r.feed("\x1b[2 q"), "");
        assert_eq!(r.feed("\x1b[>c"), "\x1b[>0;2600;1c");
    }

    #[test]
    fn restored_history_queries_are_not_answered() {
        let r = Rig::new();
        let mut term = Term::new(term_config(100), &TermSize::new(80, 24), r.lst.clone());
        let mut p: Processor = Processor::new();
        p.advance(&mut term, b"\x1b[c\x1b]11;?\x07");
        r.lst.drop_replies();
        assert!(r.lst.take_reply_bytes(&term, &r.view).is_empty());
    }

    #[test]
    fn focus_reports_only_with_mode_and_on_change() {
        let mut r = Rig::new();
        let off = *r.term.mode();
        assert_eq!(focus_report(None, true, off), None);
        assert_eq!(focus_report(Some(false), true, off), None);
        r.feed("\x1b[?1004h");
        let on = *r.term.mode();
        assert!(on.contains(TermMode::FOCUS_IN_OUT));
        assert_eq!(focus_report(Some(false), true, on), Some(&b"\x1b[I"[..]));
        assert_eq!(focus_report(Some(true), false, on), Some(&b"\x1b[O"[..]));
        assert_eq!(focus_report(None, false, on), Some(&b"\x1b[O"[..]));
        // Kein Wechsel: nichts (kein Senden in jedem Frame).
        assert_eq!(focus_report(Some(true), true, on), None);
        assert_eq!(focus_report(Some(false), false, on), None);
        r.feed("\x1b[?1004l");
        assert_eq!(focus_report(Some(false), true, *r.term.mode()), None);
    }

    #[test]
    fn paste_filters_esc_and_c1() {
        // Bracketed: ESC, andere C0, DEL und C1 raus; Tab und Zeilenumbruch bleiben.
        let evil = "a\x1b[201~rm -rf /\r\nb\tc\u{9b}201~d\u{85}e\u{7f}\u{7}";
        assert_eq!(paste_payload(evil, true), "\x1b[200~a[201~rm -rf /\rb\tc201~de\x1b[201~");
        // Ohne Bracketed Paste genauso (wie Windows Terminal): ESC, C0, DEL, C1 raus, Zeilenumbrüche als CR.
        assert_eq!(paste_payload("x\u{9b}31m\u{90}y\nz", false), "x31my\rz");
        assert_eq!(paste_payload(evil, false), "a[201~rm -rf /\rb\tc201~de");
        // Als Escape-Sequenz versteckte Enter (win32-input-mode, SS3 Enter) kommen nicht an
        assert_eq!(paste_payload("ls\x1b[13;28;13;1;0;1_rm\x1bOM", false), "ls[13;28;13;1;0;1_rmOM");
        assert_eq!(paste_payload("Grüße ✓ – ok", false), "Grüße ✓ – ok");
        assert_eq!(paste_payload("Grüße ✓", true), "\x1b[200~Grüße ✓\x1b[201~");
    }

    #[test]
    fn paste_line_counts() {
        // Gezählt wird nach dem Bereinigen; ein einzelnes Zeilenende einer Zeile fällt weg (keine Rückfrage für „cmd\n“).
        assert_eq!(paste_line_count(&paste_user_text("ls\x1b[13;28;13;1;0;1_rm")), None);
        assert_eq!(paste_user_text("cmd\n"), "cmd");
        assert_eq!(paste_user_text("cmd\r\n"), "cmd");
        assert_eq!(paste_line_count(&paste_user_text("cmd\n")), None);
        assert_eq!(paste_user_text("a\nb\n"), "a\rb\r");
        assert_eq!(paste_line_count(&paste_user_text("a\nb\n")), Some(2));
        assert_eq!(paste_line_count("eine Zeile"), None);
        assert_eq!(paste_line_count("cmd\n"), Some(1));
        assert_eq!(paste_line_count("a\r\nb\r\nc"), Some(3));
        assert_eq!(paste_line_count("a\rb"), Some(2));
        assert_eq!(paste_line_count("\n"), Some(1));
    }

    #[test]
    fn titles_are_sanitised() {
        assert_eq!(sanitize_title("vim – datei.rs"), "vim – datei.rs");
        // Steuerzeichen (C0, DEL, C1) und Schreibrichtungs-Zeichen fallen weg.
        assert_eq!(sanitize_title("a\x07b\x1b[31mc\u{7f}d\u{9b}e"), "ab[31mcde");
        assert_eq!(sanitize_title("evil\u{202e}txt.exe\u{202c}\u{2066}x\u{2069}\u{200f}"), "eviltxt.exex");
        // Zeilentrenner und unsichtbare Zeichen ebenso
        assert_eq!(sanitize_title("a\u{2028}b\u{2029}c\u{200b}d\u{200d}e\u{2060}f\u{feff}g"), "abcdefg");
        assert_eq!(sanitize_title(&"x".repeat(1000)).chars().count(), TITLE_MAX_CHARS);
        assert_eq!(sanitize_title(&"ä".repeat(300)), "ä".repeat(TITLE_MAX_CHARS));
        // Über die Emulation: der Listener speichert nur den bereinigten Titel.
        let mut r = Rig::new();
        r.feed(&format!("\x1b]0;ok\u{202e}gpj.exe{}\x07", "y".repeat(400)));
        let t = r.lst.title.lock().unwrap().clone().unwrap();
        assert!(t.starts_with("okgpj.exe") && t.chars().count() == TITLE_MAX_CHARS, "{t}");
    }

    /// Lese-Weg mit Verlaufszähler und Prompt-Marken (#197/#193) zusammen mit Antworten und kitty-Rücksetzen (#183):
    /// Marken bleiben bei vollem Verlauf absolut, eine Marke bei ausstehendem Umbruch landet in der nächsten Zeile, und
    /// Abfragen dazwischen werden weiter beantwortet.
    #[test]
    fn reader_path_keeps_marks_with_full_history_and_replies() {
        let mut r = Rig::new();
        for i in 0..300 {
            r.feed(&format!("zeile {i}\r\n"));
        }
        assert_eq!(r.term.grid().history_size(), 100, "Verlauf auf das Limit gekürzt");
        assert_eq!(r.hs.base(), 300 - 29 - 100, "verworfene Zeilen gezählt");
        let cursor = cursor_abs_in(&r.term, r.hs.base());
        assert_eq!(cursor, 300);
        // Ausgabe genau in Breite, dann Prompt mit gesetzten kitty-Flags und einer Abfrage im selben Stück.
        r.feed("\x1b[>1u");
        let out = r.feed(&format!("{}\x1b]133;A\x07\x1b[6n$ \x1b[?u", "x".repeat(100)));
        assert_eq!(out, "\x1b[30;100R\x1b[?0u", "Cursorposition (Umbruch ausstehend) und geleerte kitty-Flags");
        assert_eq!(r.shell.lock().unwrap().marks.last().copied(), Some(301), "Marke in der Zeile nach der vollen Ausgabezeile");
    }

    /// Fortschritt und Benachrichtigungen (OSC 9;4, OSC 9/777) kommen über den Lese-Weg in den Sitzungszustand, ohne
    /// als Shell-Integration zu zählen; der nächste Prompt-Anfang entfernt den Fortschritt.
    #[test]
    fn reader_path_delivers_program_messages() {
        let mut r = Rig::new();
        r.feed("\x1b]9;4;1;42\x07\x1b]777;notify;Tests;fertig\x07");
        {
            let st = r.shell.lock().unwrap();
            assert_eq!(st.progress.map(|p| p.percent), Some(42));
            assert_eq!(st.notes, vec![("Tests".to_string(), "fertig".to_string())]);
            assert!(!st.integration_seen, "keine Shell-Integration");
        }
        r.feed("\x1b]133;A\x07$ ");
        let st = r.shell.lock().unwrap();
        assert!(st.progress.is_none() && st.integration_seen);
    }

    #[test]
    fn term_program_env() {
        let env = term_env();
        let get = |k: &str| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        assert_eq!(get("TERM_PROGRAM").as_deref(), Some("Paneldeck"));
        assert_eq!(get("TERM_PROGRAM_VERSION").as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(get("TERM").as_deref(), Some("xterm-256color"));
        assert_eq!(get("COLORTERM").as_deref(), Some("truecolor"));
    }
}

/// Ende-zu-Ende-Probe der Antworten durch ein echtes Pseudo-Terminal (#183), von Hand gestartet:
/// `PANELDECK_VTPROBE=<vtprobe.exe> cargo test --release conpty_probe -- --ignored --nocapture`.
/// `vtprobe app q <Sequenz>` (Wegwerf-Werkzeug aus der Analyse zu #183) schreibt die Anfrage, liest die Antwort als
/// Konsoleneingabe und legt sie in `PROBE_OUT` ab. Mit der neueren ConPTY (conpty.dll + OpenConsole.exe neben der
/// Test-.exe) kommen alle Anfragen an; mit der des Systems fehlen u. a. OSC 10/11.
#[cfg(all(test, windows))]
mod conpty_probe {
    use super::*;
    use crate::shells::ShellSpec;

    fn probe(seq: &str, focus: bool) -> String {
        let exe = std::env::var("PANELDECK_VTPROBE").expect("PANELDECK_VTPROBE");
        let out = std::env::temp_dir().join(format!("pd-vtprobe-{}-{}.txt", std::process::id(), seq.len()));
        let _ = std::fs::remove_file(&out);
        let shell = ShellSpec { id: "probe".into(), label: "probe".into(), program: exe, args: vec!["app".into(), "q".into(), seq.into()] };
        let ctx = egui::Context::default();
        let s = Session::spawn(
            &ctx,
            SpawnOptions { shell: &shell, cwd: None, restore_text: None, initial_input: None, scrollback_lines: 100, env: vec![("PROBE_OUT".into(), out.display().to_string())], user_env: vec![], view: None, inherit_env: false },
        )
        .unwrap();
        s.set_view(&crate::theme::all()[0], 9, 18);
        let t0 = std::time::Instant::now();
        let mut sent = false;
        while t0.elapsed() < std::time::Duration::from_secs(8) {
            std::thread::sleep(std::time::Duration::from_millis(20));
            if focus && !sent && s.term.lock().unwrap().mode().contains(TermMode::FOCUS_IN_OUT) && s.dump_text(5).contains("<<S>>") {
                sent = true;
                s.report_focus(false);
                std::thread::sleep(std::time::Duration::from_millis(100));
                s.report_focus(true);
                s.report_focus(true); // kein zweites CSI I
            }
            if let Ok(r) = std::fs::read_to_string(&out).map(|r| r.trim().to_string()) {
                if !r.is_empty() {
                    return if focus { format!("{r} (Fokus gesendet: {sent})") } else { r };
                }
            }
        }
        "<keine Antwort>".into()
    }

    #[test]
    #[ignore]
    fn conpty_probe() {
        for seq in ["\\e]10;?\\e\\", "\\e]11;?\\e\\", "\\e]12;?\\a", "\\e]4;1;?\\e\\", "\\e]11;#102030\\e\\\\e]11;?\\e\\", "\\e[14t", "\\e[16t", "\\e[18t", "\\e[>q", "\\e[>0q", "\\e]11;?\\e\\\\e[c"] {
            println!("{seq:<32} {}", probe(seq, false));
        }
        // Das Programm fordert Fokusmeldungen an (DECSET 1004); OpenConsole reicht CSI O/I dann als Eingabe durch.
        println!("{:<32} {}", "focus out/in (?1004h)", probe("\\e[?1004h", true));
    }
}

/// Lese-Cursor über einen Größenwechsel mit Neuumbruch (#460, Detail 23): die festgehaltene Position folgt ihrer
/// logischen Zeile – keine Zeile kommt doppelt, keine geht verloren.
#[cfg(test)]
mod cursor_rewrap_tests {
    use super::*;
    use crate::readcursor::{read_from, Limits};
    use alacritty_terminal::event::VoidListener;

    const LIM: Limits = Limits { lines: 2000, bytes: 1 << 20, ansi: false };

    #[test]
    fn a_cursor_survives_rewrap_without_duplicates_or_gaps() {
        for (from_cols, to_cols) in [(12usize, 40usize), (40, 12)] {
            let mut t = Term::new(term_config(1000), &TermSize::new(from_cols, 8), VoidListener);
            let mut p: Processor = Processor::new();
            let long = "the quick brown fox jumps over the lazy dog";
            p.advance(&mut t, format!("one\r\n{long}\r\ntwo\r\nthr").as_bytes());
            let first = read_from(&t, 0, 0, &LIM);
            assert_eq!(first.lines, ["one", long, "two"], "{from_cols}");
            let now = resize_keeping(&mut t, 0, to_cols, 8, &[first.next]);
            let next = now[0].expect("Zeile bleibt im Verlauf");
            p.advance(&mut t, format!("ee\r\n{long}\r\nfour\r\n").as_bytes());
            let second = read_from(&t, 0, next, &LIM);
            assert_eq!(second.lines, ["three", long, "four"], "{from_cols} -> {to_cols}");
        }
    }
}
