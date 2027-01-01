//! Claude-Code-Hooks: Status der Claude-Sitzungen ohne Bildschirmanalyse.
//!
//! Ablauf: Claude ruft bei Ereignissen `paneldeck.exe --hook` auf (Hook-Befehl). Dieser Aufruf liest
//! das Ereignis-JSON von stdin und schickt es per TCP an die laufende Hub-Instanz (127.0.0.1).
//! Sitzung und Token kommen über Umgebungsvariablen, die der Hub in jedes Terminal setzt.

use eframe::egui;
use serde_json::{json, Value};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

pub const ENV_SESSION: &str = "PANELDECK_SESSION";
/// Geheimer Schlüssel der Sitzung (#152, 128 Bit, je Start neu, nie in Oberfläche oder Protokoll). Nur wer ihn kennt,
/// kann sich als diese Sitzung ausweisen, wenn der Prozessbaum nicht hilft (WSL); `PANELDECK_SESSION` allein reicht nicht.
pub const ENV_SESSION_KEY: &str = "PANELDECK_SESSION_KEY";
pub const ENV_PORT: &str = "PANELDECK_PORT";
pub const ENV_TOKEN: &str = "PANELDECK_TOKEN";

/// Ereignisse, für die Paneldeck sich einträgt. Nur solche, die Claude Code schon so lange kennt wie `SessionEnd`
/// (1.0.85): Ein unbekannter Ereignisname macht für ältere Versionen die ganze Settings-Datei ungültig – neuere
/// Ereignisse (`StopFailure`, `PermissionRequest`, `PostToolUseFailure` …) fehlen deshalb bewusst; was sie melden
/// würden, fängt der Rückfall in [`stale_status`] ab.
const EVENTS: [&str; 9] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Notification",
    "Stop",
    "SubagentStop",
    "PreCompact",
    "SessionEnd",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ClaudeStatus {
    /// Keine Hook-Daten (kein Claude oder Hooks nicht aktiv).
    #[default]
    Unknown,
    /// Claude läuft, wartet auf den nächsten Prompt.
    Idle,
    Working,
    /// Claude fragt nach einer Freigabe.
    Permission,
    /// Claude braucht sonstige Eingabe.
    Input,
}

#[derive(Debug, Clone, Default)]
pub struct HookMsg {
    pub session: u64,
    pub event: String,
    pub kind: Option<String>,
    pub message: Option<String>,
    pub claude_session: Option<String>,
    pub transcript_path: Option<String>,
    pub cwd: Option<String>,
    /// `PANELDECK_SESSION_KEY` des Absenders (#260): nur Meldungen mit dem Schlüssel des laufenden Starts zählen.
    pub key: Option<String>,
    /// `source` bei SessionStart (`startup`, `resume`, `clear`, `compact`).
    pub source: Option<String>,
    /// Werkzeug bei PreToolUse/PostToolUse.
    pub tool_name: Option<String>,
    /// Unter-Agent, in dem das Ereignis auftrat (fehlt beim Haupt-Agenten und bei älteren Claude-Versionen).
    pub agent_id: Option<String>,
    /// `trigger` bei PreCompact (`manual`, `auto`).
    pub trigger: Option<String>,
    /// `reason` bei SessionEnd (`clear`, `resume`, `logout`, `prompt_input_exit`, `other`).
    pub reason: Option<String>,
    /// Kennung des Werkzeugaufrufs (`tool_use_id`) bei PreToolUse/PostToolUse (fehlt bei älteren Claude-Versionen).
    pub tool_use_id: Option<String>,
    /// Kurzfassung der Werkzeug-Eingabe bei PreToolUse (#390, [`tool_detail`]): Befehl, Pfad, Adresse … – fremder
    /// Text, nur für die Freigabe-Karte, nie gespeichert.
    pub tool_detail: Option<String>,
}

/// Meldet SessionEnd, dass Claude wirklich beendet ist? Bei `/clear` und `/resume` endet nur die Konversation –
/// derselbe Claude läuft mit einer anderen weiter.
pub fn session_end_is_exit(m: &HookMsg) -> bool {
    m.event == "SessionEnd" && !matches!(m.reason.as_deref(), Some("clear" | "resume"))
}

/// Meldet SessionEnd eindeutig, dass Claude beendet wurde (`/exit`, Abmelden, Rechte-Modus abgeschaltet)? Strenger als
/// [`session_end_is_exit`]: `other` oder ein fehlender Grund zählen nicht (#302) – damit ein `/resume` im laufenden
/// Claude nicht wie ein Ende aussieht.
pub fn session_end_is_quit(m: &HookMsg) -> bool {
    m.event == "SessionEnd" && matches!(m.reason.as_deref(), Some("prompt_input_exit" | "logout" | "bypass_permissions_disabled"))
}

/// Stammt die Meldung vom laufenden Start der Sitzung (#260)? `current` = Schlüssel dieses Starts (`Entry::session_key`).
/// Ohne oder mit falschem Schlüssel (anderes Terminal, Prozess eines früheren Starts, Fälschung) nie.
pub fn key_matches(current: &str, sent: Option<&str>) -> bool {
    let Some(sent) = sent else { return false };
    // Vergleich ohne frühen Abbruch (der Schlüssel ist ein Geheimnis).
    !current.is_empty() && current.len() == sent.len() && current.bytes().zip(sent.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// Annahme einer Hook-Meldung für eine Sitzung (#260).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    /// Verwerfen.
    Drop,
    /// Mit dem Schlüssel des laufenden Starts: voll verarbeiten.
    Keyed,
    /// Ganz ohne Schlüssel (globale Hooks einer älteren paneldeck.exe): nur für den Status, nie für Konversation,
    /// Transkript oder „Prompt gesendet“.
    StatusOnly,
}

/// `current` = Schlüssel des laufenden Starts, `keyed_seen` = in diesem Start kam schon eine Meldung mit Schlüssel
/// (dann stammen solche ohne nicht vom Claude dieser Sitzung), `conv` = Zuordnung der Konversation.
pub fn admit(current: &str, keyed_seen: bool, conv: &ConvBinding, m: &HookMsg) -> Admit {
    match m.key.as_deref() {
        Some(k) if key_matches(current, Some(k)) => Admit::Keyed,
        Some(_) => Admit::Drop,
        None if current.is_empty() || keyed_seen || conv.is_foreign(m) => Admit::Drop,
        None => Admit::StatusOnly,
    }
}

/// Zuordnung einer Meldung zur Konversation des laufenden Starts (#260, #245).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvMatch {
    /// Meldung ohne Konversations-ID: normal verarbeiten.
    NoId,
    /// Erste Konversation dieses Starts: übernehmen.
    Bind(String),
    /// Dieselbe Konversation.
    Same,
    /// Claude wechselt die Konversation (`/clear`, `/resume`, Zusammenfassen): übernehmen.
    Switch(String),
    /// Eine andere Konversation (z. B. ein von Claude gestartetes `claude -p` mit geerbter Umgebung): ignorieren.
    Foreign,
}

/// Konversation, die zum laufenden Start einer Sitzung gehört (#260, #245). Je Start neu ([`ConvBinding::launch`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConvBinding {
    /// Zugeordnete Konversation des laufenden Claude.
    pub bound: Option<String>,
    /// Beim Start übergebene Konversations-ID (`--resume`): solange noch nichts zugeordnet ist, zählt
    /// nur sie. Fällt weg, sobald der beim Start aufgerufene Claude endet.
    pub expect: Option<String>,
    /// Der Start hat die Hooks abgeschaltet (`--safe-mode`): alle Meldungen stammen dann von anderen Prozessen (z. B.
    /// einem `claude -p` mit den globalen Hooks) und zählen nie.
    pub hooks_off: bool,
    /// Die Shell steht nach dem Start wieder an ihrem Prompt ([`ConvBinding::shell_prompt`]): der Claude dieser
    /// Zuordnung ist beendet, ohne es zu melden (abgeschossen, abgestürzt, SessionEnd verloren). Ein SessionStart einer
    /// neuen Konversation darf dann übernehmen – ein im selben Terminal neu gestarteter Claude bliebe sonst für immer
    /// „fremd“ und der Status eingefroren. Fällt weg, sobald sich die zugeordnete Konversation wieder meldet (sie lebt
    /// also doch) oder eine neue zugeordnet ist.
    pub open: bool,
    /// Beim Start übergebene Konversations-ID; bleibt für den ganzen Start (anders als `expect`).
    pub launched: Option<String>,
    /// Es meldet sich noch der Claude, den der Hub gestartet hat: kein Ende (SessionEnd mit Beenden, Prompt der Shell)
    /// seit dem Start. Ein danach im selben Terminal von Hand gestarteter Claude gehört nicht zur Sitzung (#302).
    pub chain: bool,
    /// Die zugeordnete Konversation gehört der Sitzung (#302): die beim Start übergebene ID, die mit `--continue`
    /// fortgesetzte oder eine, zu der der vom Hub gestartete Claude selbst gewechselt hat (`/clear`, `/resume`,
    /// Zusammenfassen). Nur sie wird in der Sitzung gespeichert und später mit `--resume` fortgesetzt – nie die eines
    /// von Hand gestarteten Claude oder eines anderen Prozesses mit dem Schlüssel der Sitzung.
    pub own: bool,
    /// Die eigene Konversation endete ohne eindeutiges Beenden (`clear`, `resume`, `other`, kein Grund): Der gestartete
    /// Claude läuft vermutlich mit einer anderen weiter. Der nächste SessionStart gehört der Sitzung nur mit `source`
    /// `clear`/`resume`/`compact` – ein `startup` ist ein neu gestarteter Claude (#302).
    pub soft_end: bool,
}

impl ConvBinding {
    pub fn launch(expect: Option<String>, hooks_off: bool) -> Self {
        let expect = expect.filter(|e| !e.is_empty());
        ConvBinding { bound: None, launched: expect.clone(), expect, hooks_off, open: false, chain: true, own: false, soft_end: false }
    }

    /// Die Shell zeigt nach dem Startbefehl wieder ihren Prompt: Was darin an Claude lief, ist beendet. Ein von Claude
    /// gestartetes `claude -p` kann das nicht auslösen – solange Claude im Vordergrund läuft, gibt die Shell keinen
    /// Prompt aus.
    pub fn shell_prompt(&mut self) {
        self.open = true;
        self.chain = false;
    }

    /// Meldung `m` zuordnen und den Zustand fortschreiben. Eine neue Konversation zählt nur
    /// - als erste des Starts: mit der beim Start übergebenen ID, ohne solche (neuer Start, `--continue`, #302) nur über
    ///   SessionStart – der erste des gestarteten Claude gehört der Sitzung (`own`);
    /// - nach dem Ende der zugeordneten Konversation (SessionEnd, z. B. Claude beendet und im selben Terminal neu
    ///   gestartet): wieder über SessionStart;
    /// - als Wechsel über SessionStart mit `source` `clear`/`resume`/`compact`;
    /// - über SessionStart, nachdem die Shell wieder an ihrem Prompt stand ([`ConvBinding::shell_prompt`]): der bisherige
    ///   Claude ist dann beendet, auch wenn sein SessionEnd nie ankam.
    ///
    /// Alles andere mit fremder ID (z. B. ein von Claude gestartetes `claude -p` mit geerbter Umgebung) wird verworfen.
    pub fn feed(&mut self, m: &HookMsg) -> ConvMatch {
        if self.hooks_off {
            return ConvMatch::Foreign;
        }
        let Some(id) = m.claude_session.as_deref().filter(|c| !c.is_empty()) else { return ConvMatch::NoId };
        let start = m.event == "SessionStart";
        let r = match self.bound.as_deref() {
            Some(b) if b == id => ConvMatch::Same,
            Some(_) if start && (self.open || matches!(m.source.as_deref(), Some("clear" | "resume" | "compact"))) => ConvMatch::Switch(id.to_string()),
            Some(_) => ConvMatch::Foreign,
            None => match self.expect.as_deref() {
                Some(x) if x == id => ConvMatch::Bind(id.to_string()),
                Some(_) if start && self.open => ConvMatch::Bind(id.to_string()),
                Some(_) => ConvMatch::Foreign,
                None if start => ConvMatch::Bind(id.to_string()),
                None => ConvMatch::Foreign,
            },
        };
        match &r {
            ConvMatch::Bind(id) | ConvMatch::Switch(id) => {
                // Der Sitzung gehört sie nur, wenn sie die beim Start übergebene ist oder der gestartete Claude noch läuft
                // (`/clear`, `/resume`, `--continue`) – nicht nach seinem Ende (#302). Nach einem nicht eindeutigen Ende
                // der eigenen Konversation zählt nur ein Wechsel (`clear`/`resume`/`compact`), nie ein `startup`.
                let switch = matches!(m.source.as_deref(), Some("clear" | "resume" | "compact"));
                self.own = self.launched.as_deref() == Some(id.as_str()) || (self.chain && (!self.soft_end || switch));
                if !self.own {
                    // Ein anderer Claude meldet sich: der gestartete läuft nicht mehr (oder nicht mehr zuordenbar).
                    self.chain = false;
                }
                self.soft_end = false;
                self.bound = Some(id.clone());
                self.expect = None;
                self.open = false;
            }
            // Der Claude dieser Konversation ist beendet: ein im selben Terminal neu gestarteter Claude darf sich mit
            // seinem SessionStart wieder zuordnen.
            ConvMatch::Same if m.event == "SessionEnd" => {
                // Die eigene Konversation meldet sich: der gestartete Claude lief bis eben (auch nach einem vorgetäuschten
                // Prompt der Shell). Eindeutig beendet (#302): was sich danach meldet, hat nicht der Hub gestartet; sonst
                // (`/clear`, `/resume`, `other`) zählt nur ein folgender Wechsel als eigene Konversation.
                if self.own {
                    self.chain = true;
                }
                if session_end_is_quit(m) {
                    self.chain = false;
                } else if self.own {
                    self.soft_end = true;
                }
                self.bound = None;
                self.expect = None;
                self.open = false;
                self.own = false;
            }
            // Die zugeordnete Konversation meldet sich weiter: sie lebt, der Prompt der Shell hat getäuscht (Claude
            // angehalten, ungewöhnlicher Startbefehl). Ab jetzt wieder streng – ein `claude -p` übernimmt nichts.
            // War sie die der Sitzung, läuft auch der gestartete Claude noch.
            ConvMatch::Same => {
                self.open = false;
                if self.own {
                    self.chain = true;
                }
            }
            _ => {}
        }
        r
    }

    /// Ohne Zustandsänderung: gehört die Meldung sicher zu einer anderen Konversation (für Meldungen ohne Schlüssel,
    /// die nie etwas zuordnen dürfen)?
    pub fn is_foreign(&self, m: &HookMsg) -> bool {
        if self.hooks_off {
            return true;
        }
        // Nach dem Ende des bisherigen Claude ([`ConvBinding::shell_prompt`]) ist eine andere ID nicht mehr sicher fremd.
        if self.open {
            return false;
        }
        let Some(id) = m.claude_session.as_deref().filter(|c| !c.is_empty()) else { return false };
        self.bound.as_deref().or(self.expect.as_deref()).is_some_and(|b| b != id)
    }
}

/// Was der Hub über die laufende Runde des Haupt-Agenten weiß (je Start neu).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnState {
    /// Der Haupt-Agent steckt in einer Runde: ein Prompt wurde abgeschickt oder er selbst hat ein Werkzeug benutzt, und
    /// seither kam kein Stop. Unterscheidet „Unter-Agent im Hintergrund fertig“ (dann bereit) von „Unter-Agent in einer
    /// laufenden Runde fertig“ und sagt, ob Claude nach einem automatischen Zusammenfassen weiterarbeitet.
    pub open: bool,
    /// Die Runde begann mit einem abgeschickten Prompt (UserPromptSubmit). Nur das Ende einer solchen Runde lässt die
    /// Warteschlange weiterlaufen – nicht ein SessionStart, eine Benachrichtigung oder das Ende eines Hintergrund-Agenten.
    pub prompted: bool,
    /// „arbeitet“ ist nur angenommen (der Hub hat einen Prompt geschickt, das Zusammenfassen hat begonnen) und noch von
    /// keiner Meldung bestätigt: Bleibt die Bestätigung aus, gilt wieder dieser Status ([`stale_status`]).
    pub tentative: Option<ClaudeStatus>,
    /// Der Status ist unbekannt, weil Meldungen ausblieben ([`stale_status`]) – nicht, weil Claude beendet ist. Belegt
    /// das Transkript danach doch noch das Ende der Runde, gilt „bereit“.
    pub stale: bool,
}

/// Status einer Benachrichtigung. Ältere Claude-Versionen senden kein `notification_type`; dann entscheidet der Text.
fn notification_status(cur: ClaudeStatus, m: &HookMsg) -> ClaudeStatus {
    match m.kind.as_deref() {
        Some("permission_prompt") => ClaudeStatus::Permission,
        Some("idle_prompt") => ClaudeStatus::Idle,
        // Reine Auskünfte: Claude braucht dafür niemanden.
        Some("auth_success" | "elicitation_complete" | "elicitation_response") => cur,
        Some(_) => ClaudeStatus::Input,
        None => {
            let text = m.message.as_deref().unwrap_or("").to_lowercase();
            if text.contains("permission") || text.contains("approval") {
                ClaudeStatus::Permission
            } else if text.contains("waiting for your input") {
                ClaudeStatus::Idle
            } else {
                ClaudeStatus::Input
            }
        }
    }
}

/// Stellt die Meldung eine Rückfrage (Freigabe oder sonstige Eingabe)? Auch dann, wenn schon eine offen war: Claude
/// zeigt dann die nächste.
pub fn notification_asks(m: &HookMsg) -> bool {
    m.event == "Notification" && matches!(notification_status(ClaudeStatus::Unknown, m), ClaudeStatus::Permission | ClaudeStatus::Input)
}

/// Werkzeug, für das Claude laut Benachrichtigung eine Freigabe braucht („Claude needs your permission to use Bash“).
pub fn permission_tool(message: &str) -> Option<&str> {
    let rest = message.trim().strip_prefix("Claude needs your permission to use ")?;
    let tool = rest.trim().trim_end_matches('.');
    (!tool.is_empty()).then_some(tool)
}

/// Höchstlänge (Zeichen) der Kurzfassung einer Werkzeug-Eingabe: Anfang und Ende je zur Hälfte (dazwischen ` … `).
pub const DETAIL_MAX: usize = 2000;
/// So viele offene Werkzeugaufrufe merkt sich [`ToolLog`] höchstens (die ältesten fallen heraus).
const TOOL_LOG_MAX: usize = 32;
/// Ein offener Aufruf zählt nur, wenn sein PreToolUse höchstens so lange vor der Benachrichtigung kam: Claude meldet
/// die Frage erst nach einigen Sekunden, ältere Einträge sind meist liegen gebliebene (fehlgeschlagen, durch Regeln
/// abgelehnt – dafür kommt kein PostToolUse).
pub const ASK_WINDOW: Duration = Duration::from_secs(30);
/// … und höchstens so lange danach (Meldungen kommen über getrennte Verbindungen, die Reihenfolge ist nicht sicher).
pub const ASK_LATE: Duration = Duration::from_secs(3);
/// Älter werden offene Einträge nie (aufräumen, falls Runde und Stop ausbleiben).
const OPEN_MAX_AGE: Duration = Duration::from_secs(600);

/// Zeichen, die Text anders aussehen lassen können, als er ist (#390): Format-Zeichen (Unicode-Kategorie Cf: Richtung,
/// unsichtbare Trenner, weiche Trennung …), Zeilen-/Absatztrenner (Zl, Zp), Hangul-Füllzeichen, Varianten-Selektoren,
/// Tag-Zeichen und die Zeichen für Interlinear-Anmerkungen. Auch Grundlage der einen Namensprüfung für Agenten
/// (`commands::names::has_bad_char`, #527), die solche Zeichen ablehnt statt sie zu entschärfen.
pub(crate) fn deceptive(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x034F | 0x061C | 0x070F | 0x0890..=0x0891 | 0x08E2 | 0x0600..=0x0605 | 0x06DD | 0x115F | 0x1160
        | 0x17B4..=0x17B5 | 0x180B..=0x180F | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0x3164
        | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0000..=0xE007F | 0xE0100..=0xE01EF)
}

/// Fremden Text für die Anzeige entschärfen (#390): Zeilenumbrüche bleiben, Tabulatoren werden Leerzeichen, andere
/// Steuerzeichen und täuschende Zeichen ([`deceptive`]) werden zu `�`. Länger als `max` Zeichen: Anfang und Ende je
/// zur Hälfte mit ` … ` dazwischen – das Ende eines Befehls ist oft der gefährliche Teil. Leerraum außen fällt weg.
pub fn untrusted_text(s: &str, max: usize) -> String {
    let chars: Vec<char> = s
        .trim()
        .chars()
        .filter(|c| *c != '\r')
        .map(|ch| match ch {
            '\n' => '\n',
            '\t' => ' ',
            c if c.is_control() || deceptive(c) => '\u{FFFD}',
            c => c,
        })
        .collect();
    if chars.len() <= max {
        return chars.into_iter().collect();
    }
    let half = max / 2;
    let mut out: String = chars[..half].iter().collect();
    out.push_str(" … ");
    out.extend(&chars[chars.len() - half..]);
    out
}

/// Für die Karte: Folgen von Leerzeichen werden zu einem, Zeilenumbrüche zu ` ⏎ ` – so kann kein Polster aus
/// Leerraum den gefährlichen Teil aus dem sichtbaren Bereich schieben.
pub fn compact_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c == '\n' {
            while out.ends_with(' ') {
                out.pop();
            }
            out.push_str(" ⏎ ");
            space = true;
        } else if c.is_whitespace() {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out.trim().to_string()
}

/// Werkzeuge von Claude Code, deren Freigabe sich an einem Feld festmachen lässt (#390); alle anderen (MCP-Werkzeuge
/// `mcp__…`, Agenten, unbekannte, Chat-Werkzeuge) zeigen alle Argumente.
fn key_field(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "Bash" => "command",
        "Read" | "Write" | "Edit" | "MultiEdit" => "file_path",
        "NotebookEdit" => "notebook_path",
        "WebFetch" => "url",
        "WebSearch" => "query",
        "Glob" | "Grep" => "pattern",
        _ => return None,
    })
}

/// Werkzeuge, deren Kurzfassung ein Pfad ist (der Dialog nennt oft nur den Dateinamen).
pub fn path_tool(tool: &str) -> bool {
    matches!(tool, "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit")
}

/// Kurzfassung einer Werkzeug-Eingabe (`tool_input` von Claude Code, Argumente eines Chat-Werkzeugs) für die
/// Freigabe-Karte (#390): bei den eingebauten Werkzeugen von Claude Code das eine Feld, um das es geht (Befehl, Pfad,
/// Adresse, Suche, Muster mit Ordner), sonst alle Argumente als kompaktes JSON. Entschärft und gekürzt
/// ([`untrusted_text`], [`DETAIL_MAX`]); `None` ohne Inhalt.
pub fn tool_detail(tool: &str, input: &Value) -> Option<String> {
    let obj = input.as_object()?;
    let get = |k: &str| obj.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let text = match key_field(tool).and_then(|k| get(k).map(|v| (k, v))) {
        Some(("pattern", p)) => match get("path") {
            Some(dir) => format!("{p} · {dir}"),
            None => p.to_string(),
        },
        Some((_, v)) => v.to_string(),
        None if obj.is_empty() => return None,
        None => serde_json::to_string(input).ok()?,
    };
    let t = untrusted_text(&text, DETAIL_MAX);
    (!t.is_empty()).then_some(t)
}

/// Text des Bildschirms, in dem eine Freigabe-Frage steht: die letzten Zeilen, ohne Leerraum und Rahmenzeichen
/// (Claude zeichnet den Dialog mit `│`-Rändern und bricht lange Befehle um).
fn dialog_text(screen: &str) -> String {
    let lines: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(DIALOG_LINES)..].iter().flat_map(|l| l.chars()).filter(|c| !c.is_whitespace() && !('\u{2500}'..='\u{257F}').contains(c)).collect()
}

/// So viele (nicht leere) Zeilen am unteren Rand gelten als Freigabe-Dialog.
const DIALOG_LINES: usize = 25;

/// Steht die Kurzfassung `detail` im Freigabe-Dialog am unteren Rand des Bildschirms (#390)? Verglichen wird ohne
/// Leerraum und Rahmen; bei Pfad-Werkzeugen genügt der Dateiname (der Dialog zeigt oft einen relativen Pfad). Ohne
/// sichtbaren Dialog nie. Text weiter oben (die Unterhaltung) zählt nicht.
pub fn screen_confirms(tool: &str, detail: &str, screen: &str) -> bool {
    if !screen_hints(screen).dialog {
        return false;
    }
    let norm = |s: &str| -> String { s.chars().filter(|c| !c.is_whitespace() && !('\u{2500}'..='\u{257F}').contains(c)).collect() };
    let want = if path_tool(tool) { norm(detail.rsplit(['\\', '/']).next().unwrap_or(detail)) } else { norm(detail) };
    !want.is_empty() && !detail.contains('\u{FFFD}') && dialog_text(screen).contains(&want)
}

/// Ein möglicher Aufruf zu einer Freigabe-Frage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolCall {
    /// Laufende Nummer im [`ToolLog`] (0 bei Chats).
    pub seq: u64,
    /// `tool_use_id` (fehlt bei älteren Claude-Versionen) bzw. Kennung des Chat-Aufrufs.
    pub id: Option<String>,
    pub detail: String,
}

/// Was eine offene Freigabe-Frage verlangt (#390). `calls` = die Aufrufe, denen die Frage gelten kann, gleichrangig in
/// der Reihenfolge ihres Beginns (Claude fragt der Reihe nach). Sicher ist es nur bei genau einem Aufruf, dessen
/// Kurzfassung im Dialog auf dem Bildschirm steht (`confirmed`, setzt der Hub). Nur im Speicher, nie in `state.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolRequest {
    pub tool: String,
    pub calls: Vec<ToolCall>,
    pub confirmed: bool,
}

impl ToolRequest {
    /// Der eine Aufruf, falls es genau einen gibt.
    pub fn single(&self) -> Option<&ToolCall> {
        match self.calls.as_slice() {
            [c] => Some(c),
            _ => None,
        }
    }

    /// Bestätigt der Bildschirm genau diese Anfrage ([`screen_confirms`])?
    pub fn confirms(&self, screen: &str) -> bool {
        self.single().is_some_and(|c| screen_confirms(&self.tool, &c.detail, screen))
    }
}

#[derive(Debug, Clone)]
struct OpenTool {
    seq: u64,
    at: std::time::Instant,
    id: Option<String>,
    tool: String,
    detail: String,
}

/// Werkzeugaufrufe, die begonnen (PreToolUse), aber noch nicht beendet (PostToolUse) sind – daraus erfährt die
/// Freigabe-Karte, was eine Frage „Claude needs your permission to use Bash“ verlangt (die Benachrichtigung selbst
/// nennt nur das Werkzeug). Eine neue Runde, Stop und ein neuer Start räumen auf; eine beantwortete Frage
/// ([`Self::answered`]) schließt alle bis dahin begonnenen Aufrufe aus.
#[derive(Debug, Clone, Default)]
pub struct ToolLog {
    open: Vec<OpenTool>,
    seq: u64,
    answered: u64,
}

impl ToolLog {
    /// Eine angenommene Hook-Meldung vermerken (`now` = Ankunft).
    pub fn note(&mut self, m: &HookMsg, now: std::time::Instant) {
        self.open.retain(|o| now.saturating_duration_since(o.at) < OPEN_MAX_AGE);
        match m.event.as_str() {
            "PreToolUse" | "PermissionRequest" => {
                let Some(tool) = m.tool_name.as_deref().filter(|t| !t.is_empty()) else { return };
                if m.tool_use_id.is_some() && self.open.iter().any(|o| o.id == m.tool_use_id) {
                    return;
                }
                if self.open.len() >= TOOL_LOG_MAX {
                    self.open.remove(0);
                }
                self.seq += 1;
                let detail = m.tool_detail.as_deref().map(|d| untrusted_text(d, DETAIL_MAX)).unwrap_or_default();
                self.open.push(OpenTool { seq: self.seq, at: now, id: m.tool_use_id.clone(), tool: tool.to_string(), detail });
            }
            "PostToolUse" => {
                // Mit Kennung nur genau dieser Aufruf (eine unbekannte Kennung beendet keinen anderen); ohne Kennung
                // (ältere Versionen) der älteste offene des Werkzeugs.
                let i = match &m.tool_use_id {
                    Some(id) => self.open.iter().position(|o| o.id.as_ref() == Some(id)),
                    None => self.open.iter().position(|o| o.id.is_none() && Some(o.tool.as_str()) == m.tool_name.as_deref()),
                };
                if let Some(i) = i {
                    self.open.remove(i);
                }
            }
            "UserPromptSubmit" | "Stop" | "SessionStart" | "SessionEnd" => {
                self.open.clear();
                self.answered = self.seq;
            }
            _ => {}
        }
    }

    /// Eine Freigabe-Frage ist beantwortet: Was bis jetzt begonnen hat, kommt für die nächste Frage nicht mehr in Frage.
    pub fn answered(&mut self) {
        self.answered = self.seq;
    }

    /// Was die Freigabe-Frage für `tool` (gestellt um `asked`) verlangen kann: offene Aufrufe dieses Werkzeugs, die nach
    /// der letzten beantworteten Frage und kurz vor (bzw. knapp nach) der Frage begannen – gleichrangig, älteste zuerst.
    /// Ist das Werkzeug unbekannt (leer), nichts – es wäre geraten. `None` ohne Kandidaten.
    pub fn request_for(&self, tool: &str, asked: std::time::Instant) -> Option<ToolRequest> {
        if tool.is_empty() {
            return None;
        }
        let calls: Vec<ToolCall> = self
            .open
            .iter()
            .filter(|o| o.tool == tool && o.seq > self.answered)
            .filter(|o| asked.saturating_duration_since(o.at) <= ASK_WINDOW && o.at.saturating_duration_since(asked) <= ASK_LATE)
            .map(|o| ToolCall { seq: o.seq, id: o.id.clone(), detail: o.detail.clone() })
            .collect();
        (!calls.is_empty()).then(|| ToolRequest { tool: tool.to_string(), calls, confirmed: false })
    }

    /// Den Aufruf vergessen (über die Karte abgelehnt: Claude meldet für ihn kein PostToolUse).
    pub fn forget(&mut self, seq: u64) {
        self.open.retain(|o| o.seq != seq);
    }
}

/// Status nach einer Hook-Meldung; `turn` wird fortgeschrieben.
///
/// Nicht jede Meldung heißt, was ihr Name nahelegt:
/// - `SessionStart` mit `source` `compact` kommt auch mitten in einer Runde (automatisches Zusammenfassen) – Claude
///   arbeitet danach weiter; „bereit“ würde der Warteschlange den nächsten Prompt mitten in die Arbeit schicken.
/// - Werkzeug-Meldungen eines Unter-Agenten (`agent_id`) kommen auch, nachdem der Haupt-Agent fertig ist
///   (Hintergrund-Agenten); ihr Ende meldet `SubagentStop`, nicht `Stop`.
/// - `Stop` fehlt nach einer Unterbrechung (Esc), einem API-Fehler oder einer abgelehnten Freigabe ganz – das fängt
///   [`stale_status`] ab.
pub fn status_after(cur: ClaudeStatus, turn: &mut TurnState, m: &HookMsg) -> ClaudeStatus {
    // Jede Meldung bestätigt oder ersetzt eine Annahme.
    let assumed = turn.tentative.take();
    turn.stale = false;
    match m.event.as_str() {
        "SessionStart" if m.source.as_deref() == Some("compact") => {
            if turn.open {
                ClaudeStatus::Working
            } else {
                ClaudeStatus::Idle
            }
        }
        "SessionStart" | "Stop" => {
            turn.open = false;
            turn.prompted = false;
            ClaudeStatus::Idle
        }
        "UserPromptSubmit" => {
            turn.open = true;
            turn.prompted = true;
            ClaudeStatus::Working
        }
        "PreToolUse" | "PostToolUse" => {
            if m.agent_id.as_deref().is_none_or(str::is_empty) {
                turn.open = true;
            }
            ClaudeStatus::Working
        }
        // Ein Unter-Agent ist fertig. In einer Runde arbeitet der Haupt-Agent weiter; außerhalb (Hintergrund-Agent) ist
        // Claude damit wieder bereit.
        "SubagentStop" if cur == ClaudeStatus::Working && !turn.open => ClaudeStatus::Idle,
        "PreCompact" => {
            // `/compact` gibt es nur, wenn der Haupt-Agent nicht arbeitet; von selbst fasst Claude nur in einer Runde
            // zusammen (auch in einer, die ohne Prompt begann) und arbeitet danach weiter.
            match m.trigger.as_deref() {
                Some("manual") => turn.open = false,
                Some("auto") => turn.open = true,
                _ => {}
            }
            match cur {
                // Wird das Zusammenfassen abgebrochen, kommt nichts mehr: dann gilt wieder der Status von vorher.
                ClaudeStatus::Idle | ClaudeStatus::Unknown => {
                    turn.tentative = Some(cur);
                    ClaudeStatus::Working
                }
                _ => {
                    turn.tentative = assumed;
                    cur
                }
            }
        }
        "Notification" => {
            let new = notification_status(cur, m);
            if new == ClaudeStatus::Idle {
                turn.open = false;
                turn.prompted = false;
            }
            if new == cur {
                turn.tentative = assumed;
            }
            new
        }
        "SessionEnd" => {
            *turn = TurnState::default();
            ClaudeStatus::Unknown
        }
        _ => {
            turn.tentative = assumed;
            cur
        }
    }
}

/// Was der Bildschirm einer Claude-Sitzung zeigt – nur als Gegenprobe für [`stale_status`], nie allein entscheidend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScreenHints {
    /// Die Arbeitsanzeige („… esc to interrupt“) steht unten im Bild.
    pub spinner: bool,
    /// Es sieht nach einer offenen Rückfrage aus (Freigabe, Auswahl).
    pub dialog: bool,
}

/// Hinweise aus dem sichtbaren Bildschirm (`Session::screen_text`). Verglichen wird ohne Leerraum und ohne
/// Groß-/Kleinschreibung: In schmalen Bereichen bricht Claude die Zeile um.
pub fn screen_hints(screen: &str) -> ScreenHints {
    let lines: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = |n: usize| -> String { lines[lines.len().saturating_sub(n)..].iter().flat_map(|l| l.chars()).filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect() };
    // Beides steht am unteren Ende: die Arbeitsanzeige über dem Eingabefeld (dazwischen höchstens die Aufgabenliste),
    // Frage, Auswahl und Fußzeile einer Rückfrage ganz unten. Text weiter oben (die Unterhaltung) zählt nicht.
    let (work, ask) = (tail(20), tail(12));
    ScreenHints { spinner: work.contains("esctointerrupt"), dialog: ["esctocancel", "doyouwantto", "wouldyouliketoproceed", "tellclaudewhattodo"].iter().any(|p| ask.contains(p)) }
}

/// Was der Hub außer den Hook-Meldungen über eine Claude-Sitzung beobachtet (für [`stale_status`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Observed {
    /// Zeit seit der letzten Hook-Meldung bzw. seit der Hub den Status selbst gesetzt hat.
    pub since_event: Duration,
    /// So lange hat das Programm nichts mehr ausgegeben.
    pub quiet: Duration,
    pub screen: ScreenHints,
    /// Zeit seit der letzten Eingabe ins Terminal, wenn sie nach der letzten Meldung kam (Esc, Antwort auf eine Rückfrage).
    pub input_since: Option<Duration>,
    /// Laut Transkript ist die Runde nach der letzten Meldung zu Ende gegangen (unterbrochen, API-Fehler, Antwort fertig).
    pub turn_ended: bool,
}

/// Ruhe nach einem belegten Ende der Runde, bevor der Status wechselt.
pub const STALE_SETTLE: Duration = Duration::from_secs(2);
/// So lange darf ein nur angenommenes „arbeitet“ ([`TurnState::tentative`]) unbestätigt bleiben.
pub const STALE_TENTATIVE: Duration = Duration::from_secs(10);
/// So lange darf „arbeitet“ ohne Meldung, ohne Ausgabe und ohne Arbeitsanzeige stehen. Länger als Claude braucht, um eine
/// Freigabe-Frage zu melden (die Benachrichtigung kommt erst nach einigen Sekunden ohne Eingabe).
pub const STALE_WORKING: Duration = Duration::from_secs(20);
/// Kürzere Frist, wenn der Nutzer seit der letzten Meldung ins Terminal getippt hat (meist Esc) und es seither still ist.
pub const STALE_AFTER_INPUT: Duration = Duration::from_secs(5);

/// Rückfall, wenn Hook-Meldungen ausbleiben: neuer Status oder `None` (so lassen).
///
/// Claude meldet das Ende einer Runde nicht immer – kein `Stop` nach Esc, nach einem API-Fehler oder einer im Terminal
/// abgelehnten Freigabe, keine Meldung nach einer im Terminal erteilten Freigabe, bis das Werkzeug fertig ist. Ohne
/// Rückfall bliebe „arbeitet“ bzw. „Freigabe?“ stehen, bis der nächste Prompt durch ist.
///
/// - „arbeitet“ → „bereit“, wenn das Transkript das Ende der Runde belegt (`turn_ended`: ein Eintrag, der in der Datei
///   hinter dem Stand bei der letzten Meldung steht) und keine Rückfrage zu sehen ist;
/// - angenommenes „arbeitet“ → Status von vorher, wenn nichts es bestätigt;
/// - „arbeitet“ → unbekannt, wenn lange nichts kam (Meldung verloren, Claude abgeschossen) oder der Nutzer getippt hat
///   und es seither still ist (Esc, bevor etwas im Transkript stand): lieber kein Status als ein falscher – „bereit“
///   ohne Beleg nie, sonst tippte ein Agent oder die Warteschlange womöglich in eine offene Rückfrage. Kommt der Beleg
///   später doch, wird daraus „bereit“;
/// - „Freigabe?“/„Eingabe“ → „bereit“ mit Beleg aus dem Transkript; → „arbeitet“ nur, wenn der Nutzer ins Terminal
///   getippt hat, die Arbeitsanzeige läuft und keine Rückfrage zu sehen ist.
///
/// Solange die Arbeitsanzeige zu sehen ist, bleibt „arbeitet“ in jedem Fall.
pub fn stale_status(cur: ClaudeStatus, turn: &TurnState, o: &Observed) -> Option<ClaudeStatus> {
    let calm = |d: Duration| o.since_event >= d && o.quiet >= d;
    match cur {
        ClaudeStatus::Working => {
            if o.screen.spinner {
                None
            } else if o.turn_ended && !o.screen.dialog && calm(STALE_SETTLE) {
                Some(ClaudeStatus::Idle)
            } else if let Some(prev) = turn.tentative {
                calm(STALE_TENTATIVE).then_some(prev)
            } else if calm(STALE_WORKING) || (o.quiet >= STALE_AFTER_INPUT && o.input_since.is_some_and(|d| d >= STALE_AFTER_INPUT)) {
                Some(ClaudeStatus::Unknown)
            } else {
                None
            }
        }
        ClaudeStatus::Unknown if turn.stale && o.turn_ended && !o.screen.spinner && !o.screen.dialog && calm(STALE_SETTLE) => Some(ClaudeStatus::Idle),
        ClaudeStatus::Permission | ClaudeStatus::Input => {
            // Auch mit Beleg nie, solange eine Rückfrage zu sehen ist (z. B. die eines Hintergrund-Agenten gleich nach
            // dem Ende der Runde): „bereit“ ließe Agenten und die Warteschlange hineintippen.
            if o.turn_ended && !o.screen.dialog && calm(STALE_SETTLE) {
                Some(ClaudeStatus::Idle)
            } else if o.screen.spinner && !o.screen.dialog && o.quiet < Duration::from_secs(3) && o.input_since.is_some_and(|d| d >= Duration::from_secs(1)) {
                Some(ClaudeStatus::Working)
            } else {
                None
            }
        }
        ClaudeStatus::Idle | ClaudeStatus::Unknown => None,
    }
}

/// Darf eine Werkzeug-Meldung (PreToolUse/PostToolUse) eine offene Rückfrage („Freigabe?“/„Eingabe“) beenden?
///
/// Mehrere Werkzeuge oder Unter-Agenten laufen oft gleichzeitig: Die Meldung eines anderen Werkzeugs sagt nichts über
/// die Rückfrage – der Status sprang sonst auf „arbeitet“, während Claude weiter auf die Antwort wartet, und Claude
/// meldet die Frage kein zweites Mal. Beantwortet ist sie, wenn der Nutzer seither ins Terminal getippt hat, genau das
/// Werkzeug fertig ist, für das gefragt wurde, oder die Arbeitsanzeige wieder läuft (Antwort von anderswo, z. B. per
/// Fernsteuerung; solange eine Rückfrage offen ist, zeigt Claude sie nicht) – und keine Rückfrage mehr zu sehen ist.
pub fn tool_event_answers(m: &HookMsg, awaited_tool: &str, input_since: bool, screen: ScreenHints) -> bool {
    let same_tool = m.event == "PostToolUse" && !awaited_tool.is_empty() && m.tool_name.as_deref() == Some(awaited_tool);
    (input_since || same_tool || screen.spinner) && !screen.dialog
}

/// 32 Zufallsbytes aus dem Betriebssystem (Hex). Fällt nur im Notfall auf einen schwächeren Wert zurück.
pub(crate) fn random_hex() -> String {
    let mut b = [0u8; 32];
    if getrandom::fill(&mut b).is_err() {
        let a = RandomState::new().build_hasher().finish();
        let c = RandomState::new().build_hasher().finish();
        b[..8].copy_from_slice(&a.to_le_bytes());
        b[8..16].copy_from_slice(&c.to_le_bytes());
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Befehle einer zweiten Programminstanz (z. B. Explorer-Kontextmenü).
#[derive(Debug, Clone, PartialEq)]
pub enum IpcCmd {
    Show,
    /// `origin`: Prozessbaum des Absenders – ermittelt der Hub selbst aus der Verbindung (#152), nie aus der Anfrage.
    /// Liegt eine Sitzung darin, erbt die neue Sitzung deren Agenten-Kette.
    Open { path: String, claude: bool, origin: Option<crate::platform::process::PeerChain> },
    /// `--edit <datei>` (#54): Datei im Editor-Reiter öffnen (schreibt in keine Sitzung, keine Agenten-Kette).
    /// `origin`: Absender (nur bei einem Linux-Pfad ermittelt, #392 – er wird nach dessen Sitzung aufgelöst).
    Edit { path: String, origin: Option<crate::platform::process::PeerChain> },
    /// `--ctx <aktion> <pfade…>` (#525): Eintrag des Kontextmenüs. Der Hub sammelt Einzelaufrufe ([`crate::ctxmenu::Collector`]).
    /// `origin` wie bei `Open` (eine neue Terminal-Sitzung erbt die Agenten-Kette des Absenders).
    Ctx { call: crate::ctxmenu::Call, paths: Vec<String>, origin: Option<crate::platform::process::PeerChain> },
}

pub struct HookServer {
    pub port: u16,
    /// Token für Hook-Meldungen (wird in jedes Hub-Terminal exportiert).
    pub token: String,
    /// Eigener Token für Befehle an die laufende Instanz (nur in `ipc.json`, nie in Terminal-Umgebungen) –
    /// sonst könnte jedes Programm in einem Hub-Terminal neue Sitzungen öffnen lassen.
    pub ipc_token: String,
    pub rx: Receiver<HookMsg>,
    pub cmd_rx: Receiver<IpcCmd>,
    /// Anfragen des MCP-Servers (Agenten-Schnittstelle); werden in der UI-Schleife beantwortet.
    pub mcp_rx: Receiver<McpJob>,
    /// Meldungen von `--statusline` (#457): Hub-Sitzung, Schlüssel des Starts und Zahlen aus dem Statuszeilen-JSON von Claude Code.
    pub status_rx: Receiver<crate::statusline::Report>,
}

/// Eine Anfrage des MCP-Servers an die UI-Schleife. Die Antwort geht über `reply` zurück an den wartenden
/// Verbindungs-Thread; ist dieser schon weg (Zeitüberschreitung), schlägt `send` fehl und die Anfrage wird verworfen.
pub struct McpJob {
    pub tool: String,
    pub args: Value,
    /// Sitzung, aus der der Agent nach eigener Angabe aufruft (Umgebungsvariable `PANELDECK_SESSION` der Brücke) –
    /// nur ein Hinweis, siehe `App::mcp_resolve_caller`.
    pub caller: Option<u64>,
    /// Prozessbaum des Absenders, vom Hub auf dem Verbindungs-Thread ermittelt (`platform::process::resolve_peer`, seit 2.3.0, #152):
    /// TCP-Tabelle → Prozess geöffnet und lebend → Job Object einer Sitzung (#168), sonst Vorfahren mit Erzeugungszeiten.
    /// Ein `caller_pid` in der Anfrage wird
    /// ignoriert (ein Client könnte ihn fälschen). Nicht zu ermitteln = Anfrage abgewiesen, nie „extern“.
    pub peer: crate::platform::process::PeerChain,
    /// `PANELDECK_SESSION_KEY` der Brücke (nur für die Zuordnung über `caller` in WSL).
    pub caller_key: Option<String>,
    /// Kennung des Aufrufs von der Brücke (#456; nur wenn sie `mcp::valid_request_id` besteht), fürs Aufrufprotokoll.
    pub request_id: Option<String>,
    /// Startzeit des Absenders (`peer.chain[0]`, der Brücken-Prozess), auf dem Verbindungs-Thread ermittelt, solange er
    /// verbunden ist (#460): Aus PID und Startzeit bildet der Hub den Besitzer-Schlüssel eines Agenten außerhalb von
    /// Paneldeck – nie eine Angabe des Clients. `None`, wenn sie nicht zu ermitteln war.
    pub bridge_born: Option<u64>,
    /// Werkzeug-Profil der Brücke (`mcp --tools`, bereinigt; `None` = `full`, #460). Filtert nur `tools/list` der Brücke.
    pub tools: Option<String>,
    pub reply: std::sync::mpsc::SyncSender<Result<Value, (String, String)>>,
    /// Der Aufrufer hat aufgegeben (#460, Detail 16: die Brücke schickt bei `notifications/cancelled` eine
    /// Abbruch-Nachricht, #570, und schließt die Verbindung): von einem Verbindungs-Thread gesetzt; die UI-Schleife
    /// verwirft dann den wartenden Aufruf (`McpState::pending`).
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Abbruch eines laufenden Werkzeugaufrufs der Brücke (#460, Detail 16): `notifications/cancelled` des Clients schickt dem
/// Hub eine ausdrückliche Abbruch-Nachricht über eine eigene Verbindung (#570, [`crate::callcancel`]) und schließt die
/// Verbindung des Aufrufs. Der Hub gibt den Platz frei und verwirft den wartenden Aufruf – auf die Nachricht hin, sonst
/// (Hub vor 3.13.0, Nachricht verloren) an seinem nächsten fehlschlagenden Lebenszeichen (siehe [`handle_mcp`]).
pub struct CallCtl {
    cancelled: std::sync::atomic::AtomicBool,
    /// Abbruch-Schlüssel: nur in der Anfrage und der Abbruch-Nachricht, nie in Protokoll oder Antwort.
    key: String,
    link: std::sync::Mutex<Option<CallLink>>,
}

/// Verbindung eines laufenden Aufrufs und der Hub, an den er ging.
struct CallLink {
    /// Gemeinsam mit dem lesenden Thread genutzt statt `try_clone` (#570): Das konnte fehlschlagen, der Abbruch hätte die
    /// Verbindung dann nie geschlossen.
    stream: std::sync::Arc<TcpStream>,
    addr: SocketAddr,
    token: String,
}

impl Default for CallCtl {
    fn default() -> CallCtl {
        CallCtl { cancelled: Default::default(), key: random_hex(), link: Default::default() }
    }
}

impl CallCtl {
    /// Abbrechen, ohne zu warten: Verbindung des Aufrufs schließen und die Abbruch-Nachricht auf einem eigenen Thread
    /// schicken (zurückgegeben, damit die Brücke ihn vor ihrem Ende abwarten kann). `None`, wenn es nichts zu melden gibt:
    /// Aufruf noch nicht beim Hub, schon fertig oder schon abgebrochen.
    pub fn cancel(&self) -> Option<std::thread::JoinHandle<()>> {
        self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        let CallLink { stream, addr, token } = self.link.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        // Scheitert das Schließen, endet das Lesen spätestens beim nächsten Lebenszeichen (`read_reply`).
        let _ = stream.shutdown(std::net::Shutdown::Both);
        drop(stream);
        let key = self.key.clone();
        std::thread::Builder::new().name("mcp-cancel".into()).spawn(move || send_cancel(addr, &token, &key)).ok()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Verbindung und Hub merken (für [`CallCtl::cancel`]); `false`, wenn schon abgebrochen.
    fn attach(&self, stream: &std::sync::Arc<TcpStream>, addr: SocketAddr, token: &str) -> bool {
        *self.link.lock().unwrap_or_else(|e| e.into_inner()) = Some(CallLink { stream: stream.clone(), addr, token: token.to_string() });
        if self.is_cancelled() {
            self.detach();
            return false;
        }
        true
    }

    fn detach(&self) {
        self.link.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/// Abbruch-Nachricht an den Hub (#570). Bleibt die Antwort aus (z. B. alle Verbindungen des Hubs belegt), noch zwei
/// Versuche. Jede Antwort zählt, auch der Fehler eines Hubs vor 3.13.0 („unbekanntes Werkzeug“): Dort bleibt es beim
/// Schließen der Verbindung.
fn send_cancel(addr: SocketAddr, token: &str, key: &str) {
    let body = json!({"token": token, "cmd": "mcp", "tool": crate::callcancel::TOOL, "cancel_key": key}).to_string();
    let once = || -> std::io::Result<bool> {
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(800))?;
        s.write_all(body.as_bytes())?;
        s.shutdown(std::net::Shutdown::Write)?;
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        Ok(s.read(&mut [0u8; 256])? > 0)
    };
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(250));
        }
        if matches!(once(), Ok(true)) {
            return;
        }
    }
}

/// Antwort des Hubs mit seiner Start-Kennung (#460, Detail 8): `None`, wenn kein Hub geantwortet hat.
pub struct HubReply {
    pub result: Result<Value, (String, String)>,
    /// (`boot_id`, `boot_time`) des antwortenden Hubs.
    pub boot: Option<(String, String)>,
}

impl HookServer {
    pub fn start(ctx: &egui::Context) -> Option<HookServer> {
        // Start-Kennung des Hubs (#460, `boot_id`/`boot_time`) jetzt festlegen, nicht erst beim ersten Aufruf.
        let _ = crate::mcp::hub_boot();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        let port = listener.local_addr().ok()?.port();
        let token = random_hex();
        let ipc_token = random_hex();
        let (tx, rx) = channel();
        let (cmd_tx, cmd_rx) = channel();
        let (mcp_tx, mcp_rx) = channel::<McpJob>();
        let (status_tx, status_rx) = channel::<crate::statusline::Report>();
        let (tok, ipc_tok) = (token.clone(), ipc_token.clone());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(s) = stream else { continue };
                // Jede Verbindung in eigenem Thread mit Gesamtfrist und Größenlimit – eine langsame oder stumme
                // Verbindung (Slowloris) darf andere Anfragen nicht blockieren. Gleichzeitige Verbindungen sind begrenzt.
                if ACTIVE.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= MAX_CONN {
                    ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    continue;
                }
                let (tx, cmd_tx, mcp_tx, status_tx, tok, ipc_tok, ctx) = (tx.clone(), cmd_tx.clone(), mcp_tx.clone(), status_tx.clone(), tok.clone(), ipc_tok.clone(), ctx.clone());
                std::thread::spawn(move || {
                    handle_connection(s, &tok, &ipc_tok, &tx, &cmd_tx, &mcp_tx, &status_tx, &ctx);
                    ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                });
            }
        });
        Some(HookServer { port, token, ipc_token, rx, cmd_rx, mcp_rx, status_rx })
    }
}

static ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const MAX_CONN: usize = 32;

#[allow(clippy::too_many_arguments)]
fn handle_connection(
    mut s: TcpStream,
    token: &str,
    ipc_token: &str,
    tx: &std::sync::mpsc::Sender<HookMsg>,
    cmd_tx: &std::sync::mpsc::Sender<IpcCmd>,
    mcp_tx: &std::sync::mpsc::Sender<McpJob>,
    status_tx: &std::sync::mpsc::Sender<crate::statusline::Report>,
    ctx: &egui::Context,
) {
    // Ein Werkzeugaufruf darf bis zu 64 Felder mit je 20 000 Zeichen tragen (bis zu 4 Byte je Zeichen); größere Anfragen sind zu groß.
    const MAX: usize = 512 * 1024;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let _ = s.set_read_timeout(Some(Duration::from_millis(250)));
    let mut data: Vec<u8> = Vec::new();
    let mut too_big = false;
    let mut chunk = [0u8; 4096];
    loop {
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                // Zu große Anfragen werden weiter gelesen (und verworfen), damit der Absender nicht mit einem Verbindungsabbruch
                // statt der Antwort „too_large“ dasteht.
                if !too_big {
                    data.extend_from_slice(&chunk[..n]);
                    if data.len() > MAX {
                        too_big = true;
                        data = Vec::new();
                    }
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
        if std::time::Instant::now() > deadline {
            return;
        }
    }
    if too_big {
        let _ = s.write_all(mcp_err("too_large", crate::state::t("Die Anfrage ist zu groß", "The request is too large")).to_string().as_bytes());
        return;
    }
    let Ok(buf) = String::from_utf8(data) else { return };
    if buf.contains("\"mcp\"") {
        if let Ok(v) = serde_json::from_str::<Value>(&buf) {
            if v.get("cmd").and_then(|c| c.as_str()) == Some("mcp") {
                handle_mcp(&mut s, &v, ipc_token, mcp_tx, ctx);
                return;
            }
        }
    }
    // Statuszeile von Claude Code (#457): Zahlen für die Seitenleiste, nie ein Hook-Ereignis.
    if buf.contains("\"statusline\"") {
        if let Some(m) = crate::statusline::parse_message(&buf, token) {
            let _ = status_tx.send(m);
            ctx.request_repaint();
            return;
        }
    }
    if let Some(mut cmd) = parse_cmd(&buf, ipc_token) {
        if !attach_origin(&mut cmd, || peer_chain(&s)) {
            let _ = s.write_all(b"refused");
            return;
        }
        let _ = cmd_tx.send(cmd);
        let _ = s.write_all(b"ok");
        ctx.request_repaint();
    } else if let Some(msg) = parse_message(&buf, token) {
        let _ = tx.send(msg);
        ctx.request_repaint();
    }
}

/// Absender eines Befehls eintragen (`peer` = Prozessbaum am anderen Ende der Verbindung). `false` = abweisen.
/// * `Open` und `Ctx`: Absender sofort bestimmen; ist er nicht zu ermitteln (schon beendet …), wird nichts geöffnet
///   (#152; für `--ctx` seit Security-Review 3.11.0, M1 – sonst entstünde über das Kontextmenü eine Sitzung ohne die
///   Agenten-Kette des Absenders).
/// * `Edit`: nur bei einem Linux-Pfad (`paneldeck --edit /home/u/x` aus WSL), um die Distribution zu kennen; nie abgewiesen.
fn attach_origin(cmd: &mut IpcCmd, peer: impl FnOnce() -> Option<crate::platform::process::PeerChain>) -> bool {
    match cmd {
        IpcCmd::Open { origin, .. } | IpcCmd::Ctx { origin, .. } => match peer() {
            Some(p) => {
                *origin = Some(p);
                true
            }
            None => false,
        },
        IpcCmd::Edit { path, origin } => {
            if crate::wsl::looks_linux(path.trim()) {
                *origin = peer();
            }
            true
        }
        IpcCmd::Show => true,
    }
}

/// Prozess am anderen Ende der Verbindung (vom Hub ermittelt, nicht vom Client angegeben).
fn peer_chain(s: &TcpStream) -> Option<crate::platform::process::PeerChain> {
    crate::platform::process::resolve_peer(s.peer_addr().ok()?, s.local_addr().ok()?)
}

fn parse_cmd(raw: &str, token: &str) -> Option<IpcCmd> {
    let v: Value = serde_json::from_str(raw).ok()?;
    if v.get("token")?.as_str()? != token {
        return None;
    }
    match v.get("cmd")?.as_str()? {
        "show" => Some(IpcCmd::Show),
        "open" => Some(IpcCmd::Open { path: v.get("path")?.as_str()?.to_string(), claude: v.get("claude").and_then(|c| c.as_bool()).unwrap_or(false), origin: None }),
        "edit" => Some(IpcCmd::Edit { path: v.get("path")?.as_str()?.to_string(), origin: None }),
        "ctx" => {
            let call = crate::ctxmenu::Call::parse(v.get("action")?.as_str()?)?;
            let paths: Vec<String> = v.get("paths")?.as_array()?.iter().filter_map(|p| p.as_str().map(str::to_string)).take(1000).collect();
            (!paths.is_empty()).then_some(IpcCmd::Ctx { call, paths, origin: None })
        }
        _ => None,
    }
}

/// Port und Token für zweite Instanzen im Datenordner ablegen.
pub fn write_ipc_file(dir: &Path, port: u16, token: &str) {
    let _ = crate::state::write_atomic(&dir.join("ipc.json"), json!({"port": port, "token": token}).to_string().as_bytes());
}

/// Befehl an eine bereits laufende Instanz mit demselben Datenordner schicken.
/// Gibt `true` zurück, wenn sie ihn bestätigt hat.
pub fn forward_to_running(dir: &Path, cmd: &IpcCmd) -> bool {
    let Ok(s) = std::fs::read_to_string(dir.join("ipc.json")) else { return false };
    let Ok(v) = serde_json::from_str::<Value>(&s) else { return false };
    let (Some(port), Some(token)) = (v["port"].as_u64(), v["token"].as_str()) else { return false };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port as u16));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else { return false };
    let body = match cmd {
        IpcCmd::Show => json!({"token": token, "cmd": "show"}),
        IpcCmd::Open { path, claude, .. } => json!({"token": token, "cmd": "open", "path": path, "claude": claude}),
        IpcCmd::Edit { path, .. } => json!({"token": token, "cmd": "edit", "path": path}),
        IpcCmd::Ctx { call, paths, .. } => json!({"token": token, "cmd": "ctx", "action": call.spec(), "paths": paths}),
    };
    if stream.write_all(body.to_string().as_bytes()).is_err() {
        return false;
    }
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    reply == "ok"
}

fn mcp_err(code: &str, message: &str) -> Value {
    // Grund (#460) als eigenes Feld, die Meldung ohne Markierung (ältere Brücken zeigen sie so unverändert an).
    let (reason, message) = crate::mcp::errors::split(message);
    let mut e = json!({"code": code, "message": message});
    if let Some(r) = reason {
        e["reason"] = json!(r);
    }
    json!({"ok": false, "error": e})
}

/// Fehler mit Grund (#460, `mcp::errors`).
fn mcp_err_r(code: &str, reason: &str, message: &str) -> Value {
    let (code, message) = crate::mcp::errors::er(code, reason, message);
    mcp_err(&code, &message)
}

/// Antwort mit der Start-Kennung dieses Hubs (#460, Detail 8: `boot_id`, `boot_time`).
fn with_boot(mut v: Value) -> Value {
    let b = crate::mcp::hub_boot();
    v["boot"] = json!({"id": b.id, "time": b.time});
    v
}

/// Eine MCP-Anfrage entgegennehmen: Token und Stufe prüfen, an die UI weiterreichen, Antwort zurückschreiben.
/// Die Prüfung der Stufe passiert hier im Hub (nicht erst in der Brücke), damit ein anderer Client sie nicht umgehen kann.
fn handle_mcp(s: &mut TcpStream, v: &Value, ipc_token: &str, mcp_tx: &std::sync::mpsc::Sender<McpJob>, ctx: &egui::Context) {
    use crate::mcp;
    // Absender sofort auf diesem Thread bestimmen (vor jeder Wartezeit), solange seine Verbindung besteht (#152).
    let peer = peer_chain(s);
    if v.get("token").and_then(|t| t.as_str()) != Some(ipc_token) {
        // Ohne gültigen Token keine Start-Kennung (verrät nichts über den Hub).
        let _ = s.write_all(mcp_err("unauthorized", crate::state::t("Ungültiger Token", "Invalid token")).to_string().as_bytes());
        return;
    }
    let reply = |s: &mut TcpStream, r: Value| {
        let _ = s.write_all(with_boot(r).to_string().as_bytes());
    };
    let Some(tool) = v.get("tool").and_then(|t| t.as_str()) else {
        return reply(s, mcp_err_r("bad_args", "missing_tool", crate::state::t("tool fehlt", "tool is missing")));
    };
    let level = mcp::current_level();
    let expert = mcp::expert_mode();
    if tool == crate::callcancel::TOOL {
        // Abbruch-Nachricht der Brücke (#570). Token wie oben, Absender wie bei jedem Aufruf ermittelt. Stufe und belegte
        // Plätze (`mcp::ACTIVE`) zählen bewusst nicht: Auch nach dem Ausschalten oder bei vollen Plätzen muss ein Abbruch
        // durchkommen. Die Antwort verrät nicht, ob es den Schlüssel gibt.
        let Some(owner) = peer.as_ref().and_then(call_owner) else { return reply(s, unidentified_caller()) };
        if let Some(key) = v.get("cancel_key").and_then(|k| k.as_str()).filter(|k| crate::callcancel::valid_key(k)) {
            if crate::callcancel::CALLS.cancel(key, owner) {
                ctx.request_repaint();
            }
        }
        return reply(s, json!({"ok": true, "result": {}}));
    }
    if tool == "_level" {
        // Ohne Aufrufer: die höchste erreichbare Stufe (#386); geprüft wird je Aufruf in der UI-Schleife.
        return reply(s, json!({"ok": true, "result": {"level": mcp::reach_level().as_u8(), "expert": expert}}));
    }
    // Stufe und Modus (einfache Todo-Liste / Tickets) prüft der Hub selbst; die UI-Schleife prüft nach dem Warten noch einmal.
    if let Err((code, message)) = mcp::check_access(tool, level, expert) {
        return reply(s, mcp_err(&code, &message));
    }
    let args = v.get("args").cloned().unwrap_or_else(|| json!({}));
    // `arguments` kein Objekt (#460, Detail 15): Werkzeugfehler statt JSON-RPC-Fehler – nach Stufe und Werkzeugname, damit
    // bei „Aus“ weiter `mcp_disabled` kommt.
    if !args.is_object() {
        return reply(s, mcp_err_r("bad_args", "arguments_not_object", crate::state::t("arguments muss ein JSON-Objekt sein", "arguments must be a JSON object")));
    }
    if mcp::ACTIVE.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= mcp::MAX_ACTIVE {
        mcp::ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        return reply(s, mcp_err_r("busy", "too_many_requests", crate::state::t("Zu viele gleichzeitige Anfragen", "Too many concurrent requests")));
    }
    // Werkzeuge mit lesender und schreibender Form (`format_file`, #381): Stufe nach den Argumenten.
    if let Err((code, message)) = mcp::check_call_level(tool, &args, level) {
        mcp::ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        return reply(s, mcp_err(&code, &message));
    }
    // Wartezeit: bei Werkzeugen mit eigener Frist deren Wert (+ Reserve), sonst kurz.
    // Ohne Angabe die Standard-Frist des Werkzeugs (`mcp::default_wait_secs`, #460; `request_ownership` wartet 60 s auf den Nutzer).
    let wait = args.get("timeout_secs").and_then(|t| t.as_u64()).or_else(|| mcp::default_wait_secs(tool)).map(|t| t.clamp(1, mcp::MAX_WAIT_SECS) + 10).unwrap_or(30);
    let caller = v.get("caller").and_then(|c| c.as_u64());
    let caller_key = v.get("caller_key").and_then(|c| c.as_str()).map(str::to_string);
    let request_id = v.get("request_id").and_then(|c| c.as_str()).filter(|r| mcp::valid_request_id(r)).map(str::to_string);
    // Werkzeug-Profil der Brücke (#460): nur gültige Angaben, sonst `full`. Keine Sicherheitsgrenze – der Hub nimmt jeden
    // Aufruf an, den die Stufe erlaubt; das Profil dient nur `find_tool` (Grund `profile`) und `overview`.
    let tools = v.get("tools").and_then(|c| c.as_str()).filter(|t| t.len() <= 4096).and_then(|t| mcp::profiles::ToolFilter::parse(t).ok()).filter(|f| !f.is_full()).map(|f| f.spec().to_string());
    // Nie die Angabe des Clients: der Prozessbaum am anderen Ende der Verbindung (#152). Nicht zu ermitteln → abweisen.
    let Some(peer) = peer else {
        mcp::ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        return reply(s, unidentified_caller());
    };
    // Startzeit des Brücken-Prozesses (#460), solange seine Verbindung besteht: mit der PID der Besitzer-Schlüssel.
    let owner = call_owner(&peer);
    let bridge_born = owner.and_then(|o| o.born);
    let (rtx, rrx) = std::sync::mpsc::sync_channel(1);
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Für die Abbruch-Nachricht anmelden (#570), bis diese Funktion endet. War sie schneller als der Aufruf, ist `cancel`
    // jetzt schon gesetzt: Die UI-Schleife führt ihn dann nicht aus und schreibt nur `cancelled` ins Protokoll.
    // Ältere Brücken schicken keinen Schlüssel.
    let cancel_key = v.get("cancel_key").and_then(|k| k.as_str()).filter(|k| crate::callcancel::valid_key(k));
    let _registered = cancel_key.zip(owner).and_then(|(k, o)| crate::callcancel::CALLS.register(k, o, &cancel));
    let job = McpJob { tool: tool.to_string(), args, caller, peer, caller_key, request_id, bridge_born, tools, reply: rtx, cancel: cancel.clone() };
    let out = if mcp_tx.send(job).is_err() {
        mcp_err_r("internal", "hub_not_ready", crate::state::t("Hub nicht bereit", "Hub not ready"))
    } else {
        ctx.request_repaint();
        // In Scheiben warten und je Scheibe ein Leerzeichen als Lebenszeichen schreiben (#460, Detail 16): Hat die Brücke
        // die Verbindung geschlossen (`notifications/cancelled`), scheitert das Schreiben – dann den Aufruf verwerfen und
        // den Platz sofort freigeben. Kam die Abbruch-Nachricht an (#570), antwortet die UI-Schleife meist sofort mit
        // `cancelled`; sonst gibt die nächste Scheibe den Platz frei. Leerzeichen vor dem JSON stören keinen Leser
        // (`serde_json` überspringt sie).
        let deadline = std::time::Instant::now() + Duration::from_secs(wait);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rrx.recv_timeout(left.min(HEARTBEAT)) {
                Ok(Ok(result)) => break json!({"ok": true, "result": result}),
                Ok(Err((code, message))) => break mcp_err(&code, &message),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break mcp_err_r("internal", "hub_not_ready", crate::state::t("Hub nicht bereit", "Hub not ready")),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if left <= HEARTBEAT => {
                    break mcp_err_r("timeout", "hub_timeout", crate::state::t("Der Hub hat nicht rechtzeitig geantwortet (läuft die Oberfläche noch?)", "The hub did not answer in time (is the UI still running?)"));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if cancel.load(std::sync::atomic::Ordering::SeqCst) || s.write_all(b" ").and_then(|_| s.flush()).is_err() {
                        cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                        ctx.request_repaint();
                        mcp::ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        return;
                    }
                }
            }
        }
    };
    mcp::ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    reply(s, out);
}

/// Aufrufender Prozess eines Aufrufs bzw. einer Abbruch-Nachricht (#570): PID und Startzeit, vom Hub ermittelt.
fn call_owner(peer: &crate::platform::process::PeerChain) -> Option<crate::callcancel::Owner> {
    peer.chain.first().map(|pid| crate::callcancel::Owner { pid: *pid, born: crate::platform::process::process_born(*pid) })
}

fn unidentified_caller() -> Value {
    mcp_err_r(
        "forbidden",
        "unidentified_caller",
        crate::state::t(
            "Paneldeck kann den aufrufenden Prozess nicht bestimmen (schon beendet oder Verbindung weg) – die Anfrage wird abgewiesen.",
            "Paneldeck cannot identify the calling process (it has exited or its connection is gone) – the request is refused.",
        ),
    )
}

/// Abstand der Lebenszeichen, während der Hub auf die UI-Schleife wartet (#460, Detail 16).
const HEARTBEAT: Duration = Duration::from_secs(1);

/// Werkzeugaufruf an die laufende Instanz (Brücke → Hub). Fehler als `(Code, Text)`.
#[cfg(test)]
pub fn call_mcp(dir: &Path, tool: &str, args: &Value, caller: Option<u64>, key: Option<&str>) -> Result<Value, (String, String)> {
    call_mcp_with(dir, tool, args, caller, key, None)
}

/// Wie [`call_mcp`], mit der Kennung des Aufrufs (`request_id`, #456), die der Hub ins Aufrufprotokoll schreibt.
#[cfg(test)]
pub fn call_mcp_with(dir: &Path, tool: &str, args: &Value, caller: Option<u64>, key: Option<&str>, request_id: Option<&str>) -> Result<Value, (String, String)> {
    call_mcp_hub(dir, tool, args, caller, key, request_id, None).result
}

/// Werkzeugaufruf an den Hub mit dessen Start-Kennung (#460) und optionalem Abbruch (`ctl`, Detail 16).
pub fn call_mcp_hub(dir: &Path, tool: &str, args: &Value, caller: Option<u64>, key: Option<&str>, request_id: Option<&str>, ctl: Option<&CallCtl>) -> HubReply {
    let mut boot = None;
    let result = call_mcp_inner(dir, tool, args, caller, key, request_id, ctl, &mut boot);
    HubReply { result, boot }
}

#[allow(clippy::too_many_arguments)]
fn call_mcp_inner(dir: &Path, tool: &str, args: &Value, caller: Option<u64>, key: Option<&str>, request_id: Option<&str>, ctl: Option<&CallCtl>, boot: &mut Option<(String, String)>) -> Result<Value, (String, String)> {
    let down = || {
        let msg = format!(
            "{} {} {}",
            crate::state::t("Kein laufendes Paneldeck für den Datenordner", "No running Paneldeck found for the data folder"),
            dir.display(),
            crate::state::t(
                "(Paneldeck läuft nicht oder nutzt einen anderen Datenordner). Bitte Paneldeck starten oder die Brücke mit --data-dir/--profile auf den richtigen Ordner richten.",
                "(Paneldeck is not running or uses a different data folder). Please start Paneldeck or point the bridge to the right folder with --data-dir/--profile."
            )
        );
        ("hub_not_running".to_string(), msg)
    };
    let s = std::fs::read_to_string(dir.join("ipc.json")).map_err(|_| down())?;
    let v: Value = serde_json::from_str(crate::state::strip_bom(&s)).map_err(|_| down())?;
    let (Some(port), Some(token)) = (v["port"].as_u64(), v["token"].as_str()) else { return Err(down()) };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port as u16));
    let stream = std::sync::Arc::new(TcpStream::connect_timeout(&addr, Duration::from_millis(800)).map_err(|_| down())?);
    let cancelled = || crate::mcp::errors::er("cancelled", "cancelled", crate::state::t("Vom Client abgebrochen", "Cancelled by the client"));
    if let Some(c) = ctl {
        if !c.attach(&stream, addr, token) {
            return Err(cancelled());
        }
    }
    // `caller_pid` wertet der Hub seit 2.3.0 nicht mehr aus (er ermittelt den Absender selbst); `caller_key` belegt `caller`.
    // `tools`: Werkzeug-Profil der Brücke (`mcp --tools`, #460) – nur Auskunft für `find_tool`/`overview`, keine Grenze.
    // `cancel_key`: für die Abbruch-Nachricht (#570); ein älterer Hub übergeht das Feld.
    let body = json!({"token": token, "cmd": "mcp", "tool": tool, "args": args, "caller": caller, "caller_key": key, "request_id": request_id, "tools": crate::mcp::profiles::active_spec(), "cancel_key": ctl.map(|c| c.key.as_str())});
    (&*stream).write_all(body.to_string().as_bytes()).map_err(|_| down())?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(crate::mcp::MAX_WAIT_SECS + 30)));
    let read = read_reply(&stream, ctl);
    if let Some(c) = ctl {
        c.detach();
        if c.is_cancelled() {
            return Err(cancelled());
        }
    }
    let reply = read.map_err(|e| ("io".to_string(), format!("{}: {e}", crate::state::t("Verbindung zum Hub abgebrochen", "Connection to the hub was interrupted"))))?;
    let r: Value = serde_json::from_str(&reply).map_err(|_| ("io".to_string(), crate::state::t("Ungültige Antwort des Hubs", "Invalid reply from the hub").to_string()))?;
    if let (Some(id), Some(time)) = (r["boot"]["id"].as_str(), r["boot"]["time"].as_str()) {
        *boot = Some((id.to_string(), time.to_string()));
    }
    if r["ok"].as_bool() == Some(true) {
        Ok(r["result"].clone())
    } else {
        let message = r["error"]["message"].as_str().unwrap_or("error");
        // Grund (#460) wieder als Markierung an die Meldung (`mcp::errors::tag`), wie bei Fehlern aus der Brücke selbst.
        let message = match r["error"]["reason"].as_str() {
            Some(reason) => crate::mcp::errors::tag(reason, message),
            None => message.to_string(),
        };
        Err((r["error"]["code"].as_str().unwrap_or("error").to_string(), message))
    }
}

/// Antwort des Hubs bis zum Ende der Verbindung lesen. Nach einem Abbruch sofort aufhören (#570): `shutdown` weckt ein
/// wartendes Lesen unter Windows nicht immer. Dann kehrt es beim nächsten Lebenszeichen des Hubs zurück, und ohne diese
/// Prüfung läse die Brücke weiter mit und hielte die Verbindung offen.
fn read_reply(stream: &TcpStream, ctl: Option<&CallCtl>) -> std::io::Result<String> {
    let mut r = stream;
    let mut data = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    while !ctl.is_some_and(|c| c.is_cancelled()) {
        match r.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => data.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    String::from_utf8(data).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

fn parse_message(raw: &str, token: &str) -> Option<HookMsg> {
    let v: Value = serde_json::from_str(raw).ok()?;
    if v.get("token")?.as_str()? != token {
        return None;
    }
    let session = v.get("session")?.as_u64()?;
    let key = v.get("key").and_then(|k| k.as_str()).map(str::to_string);
    let p = v.get("payload").cloned().unwrap_or(Value::Null);
    let s = |k: &str| p.get(k).and_then(|x| x.as_str()).map(|x| x.to_string());
    Some(HookMsg {
        session,
        event: s("hook_event_name").unwrap_or_default(),
        kind: s("notification_type"),
        message: s("message"),
        claude_session: s("session_id"),
        transcript_path: s("transcript_path"),
        cwd: s("cwd"),
        key,
        source: s("source"),
        tool_name: s("tool_name"),
        agent_id: s("agent_id"),
        trigger: s("trigger"),
        reason: s("reason"),
        tool_use_id: s("tool_use_id"),
        // Kurzfassung vom Hook-Aufruf (`slim_payload`); kommt die volle Eingabe an, fasst der Hub sie selbst zusammen.
        // Fremder Text: hier noch einmal entschärft und gekürzt.
        tool_detail: s("tool_detail").map(|d| untrusted_text(&d, DETAIL_MAX)).filter(|d| !d.is_empty()).or_else(|| p.get("tool_input").and_then(|i| tool_detail(p.get("tool_name").and_then(Value::as_str).unwrap_or(""), i))),
    })
}

/// Felder des Ereignisses, die der Hub auswertet (kurze Texte; nie Prompts, Werkzeug-Eingaben oder -Ausgaben).
const KEEP: [&str; 12] = ["hook_event_name", "notification_type", "message", "tool_name", "tool_use_id", "session_id", "transcript_path", "cwd", "source", "agent_id", "trigger", "reason"];

/// Ereignis-JSON von Claude auf die Felder kürzen, die der Hub braucht. Bei PreToolUse (und PermissionRequest) kommt
/// statt der Werkzeug-Eingabe nur ihre Kurzfassung `tool_detail` mit (#390, [`tool_detail`]: Befehl, Pfad …,
/// höchstens [`DETAIL_MAX`] Zeichen) – für die Freigabe-Karte; Inhalte (`content`, `new_string` …) nie.
fn slim_payload(payload: Value) -> Value {
    match payload {
        Value::Object(mut m) => {
            let asks = matches!(m.get("hook_event_name").and_then(Value::as_str), Some("PreToolUse" | "PermissionRequest"));
            let tool = m.get("tool_name").and_then(Value::as_str).unwrap_or("").to_string();
            let detail = if asks { m.get("tool_input").and_then(|i| tool_detail(&tool, i)) } else { None };
            m.retain(|k, v| KEEP.contains(&k.as_str()) && v.is_string());
            if let Some(d) = detail {
                m.insert("tool_detail".into(), Value::String(d));
            }
            Value::Object(m)
        }
        other => other,
    }
}

/// Wird mit `paneldeck.exe --hook` aufgerufen. Gibt immer 0 zurück, damit Claude nie blockiert wird.
pub fn run_hook_client() -> i32 {
    let get = |k: &str| std::env::var(k).ok();
    let (Some(port), Some(token), Some(session)) = (get(ENV_PORT), get(ENV_TOKEN), get(ENV_SESSION)) else {
        return 0; // nicht in einem Hub-Terminal gestartet
    };
    let (Ok(port), Ok(session)) = (port.parse::<u16>(), session.parse::<u64>()) else { return 0 };
    // Als Bytes lesen: ein einzelnes ungültiges UTF-8-Byte (z. B. in einer Werkzeug-Ausgabe) darf die Meldung nicht kosten.
    let mut input = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut input);
    let payload: Value = serde_json::from_str(&String::from_utf8_lossy(&input)).unwrap_or(Value::Null);
    // Nur die vom Hub benutzten Felder weiterreichen: Prompts, Tool-Eingaben und -Ausgaben sind oft > 64 KiB und
    // würden vom Server verworfen (→ Status/Fortsetzen/„Fertig“ gingen verloren).
    let payload = slim_payload(payload);
    // Schlüssel des Starts mitsenden (#260): ohne ihn verwirft der Hub die Meldung.
    send_event(port, &token, session, get(ENV_SESSION_KEY).as_deref(), payload);
    0
}

pub fn send_event(port: u16, token: &str, session: u64, key: Option<&str>, payload: Value) {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    if let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(800)) {
        let body = json!({"token": token, "session": session, "key": key, "payload": payload}).to_string();
        let _ = s.write_all(body.as_bytes());
        // Ende ausdrücklich melden: Der Hub wertet die Meldung erst am Ende der Verbindung aus.
        let _ = s.shutdown(std::net::Shutdown::Write);
    }
}

// ------------------------------------------------------------ Settings-Dateien

pub fn hook_command(exe: &Path) -> String {
    #[cfg(windows)]
    {
        format!("\"{}\" --hook", exe.to_string_lossy().replace('\\', "/"))
    }
    // Linux/macOS (#149): Claude Code runs hook commands with `/bin/sh -c` – whatever the user's shell is (bash, zsh,
    // fish). Single quotes keep every character of the path literal there (`$`, `` ` ``, `"`, spaces); a `'` in the path
    // becomes `'\''`. For an AppImage `exe` is the `.AppImage` file (stable), not the temporary mount.
    #[cfg(not(windows))]
    {
        format!("'{}' --hook", exe.to_string_lossy().replace('\'', "'\\''"))
    }
}

fn hooks_value(cmd: &str) -> Value {
    let mut hooks = serde_json::Map::new();
    for ev in EVENTS {
        let mut group = json!({"hooks": [{"type": "command", "command": cmd}]});
        if matches!(ev, "PreToolUse" | "PostToolUse") {
            group["matcher"] = json!("*");
        }
        hooks.insert(ev.to_string(), json!([group]));
    }
    Value::Object(hooks)
}

/// Settings-Datei für `claude --settings <datei>` (nur Hooks).
pub fn write_session_settings(dir: &Path, exe: &Path) -> Option<PathBuf> {
    let path = dir.join("claude-hooks.json");
    let v = json!({ "hooks": hooks_value(&hook_command(exe)) });
    std::fs::write(&path, serde_json::to_string_pretty(&v).ok()?).ok()?;
    Some(path)
}

/// Wie `write_session_settings`, aber mit WSL-Pfad zur .exe (Aufruf über WSL-Interop). Eine Datei je Distribution
/// (#392: der Einhängepunkt der Laufwerke kann sich unterscheiden), der Pfad in POSIX-Quoting (`'…'`). Die frühere
/// gemeinsame Datei `claude-hooks-wsl.json` wird weiter aktuell gehalten, solange es sie gibt (noch laufende
/// Claude-Sitzungen eines älteren Starts lesen sie); sie bekommt nie eine `statusLine`.
/// `statusline` (Schalter *Nutzung in der Seitenleiste*, #572): zusätzlich `statusLine` (Befehl [`crate::statusline::command_wsl`], nur mit brauchbarem Linux-Pfad der .exe),
/// weil Claude in WSL nicht die Windows-`settings.json` liest; `--settings` überdeckt die Statuszeile des Nutzers, der
/// Befehl führt sie deshalb selbst weiter aus.
pub fn write_session_settings_wsl(dir: &Path, exe: &Path, shell_id: &str, statusline: bool) -> Option<PathBuf> {
    let path = dir.join(wsl_hooks_file(shell_id));
    let wsl_exe = crate::pathfmt::convert(shell_id, &exe.to_string_lossy());
    let mut v = json!({ "hooks": hooks_value(&wsl_hook_command(&wsl_exe)) });
    // Ohne brauchbaren Linux-Pfad (z. B. Paneldeck auf einem UNC-Pfad, die Umrechnung fällt auf `//server/…` zurück) keine
    // `statusLine`: Sonst verschwände auch die eigene Zeile des Nutzers; die Hooks bleiben unverändert.
    if statusline && crate::statusline::wsl_exe_usable(&wsl_exe) {
        v["statusLine"] = json!({"type": "command", "command": crate::statusline::command_wsl(&wsl_exe, &exe.to_string_lossy())});
    }
    std::fs::write(&path, serde_json::to_string_pretty(&v).ok()?).ok()?;
    let legacy = dir.join("claude-hooks-wsl.json");
    if legacy.is_file() {
        let old = json!({ "hooks": hooks_value(&wsl_hook_command(&crate::pathfmt::convert("wsl", &exe.to_string_lossy()))) });
        let _ = std::fs::write(&legacy, serde_json::to_string_pretty(&old).unwrap_or_default());
    }
    Some(path)
}

/// Schalter *Nutzung in der Seitenleiste* aus (#572): den `statusLine`-Eintrag sofort aus allen vorhandenen
/// `claude-hooks-wsl-*.json` entfernen. Sicher gilt das ab dem nächsten Start einer Sitzung; ob Claude die `--settings`-Datei
/// zur Laufzeit neu liest, ist nicht belegt. Einschalten wirkt erst, wenn die Datei beim Start neu geschrieben wird. Gibt die Zahl der geänderten Dateien zurück; Fehler werden übergangen.
pub fn remove_wsl_statusline(dir: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !(name.starts_with("claude-hooks-wsl-") && name.ends_with(".json")) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        let Ok(mut v) = serde_json::from_str::<Value>(crate::state::strip_bom(&text)) else { continue };
        if v.as_object_mut().and_then(|o| o.remove("statusLine")).is_some() {
            if let Ok(t) = serde_json::to_string_pretty(&v) {
                if std::fs::write(e.path(), t).is_ok() {
                    n += 1;
                }
            }
        }
    }
    n
}

/// Hook-Befehl für WSL: der Linux-Pfad der .exe in POSIX-Quoting.
fn wsl_hook_command(wsl_exe: &str) -> String {
    format!("{} --hook", crate::quote::quote(crate::quote::Kind::Posix, wsl_exe))
}

/// Name der Hook-Datei einer WSL-Shell (`claude-hooks-wsl-<distro>.json`, Zeichen außerhalb von `[A-Za-z0-9._-]` als
/// `_`; ohne Distribution `default`).
pub fn wsl_hooks_file(shell_id: &str) -> String {
    let d = shell_id.strip_prefix("wsl:").unwrap_or("").trim();
    let safe: String = d.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    let safe = safe.trim_matches('.');
    format!("claude-hooks-wsl-{}.json", if safe.is_empty() { "default" } else { safe })
}

/// Benutzer-Einstellungen von Claude Code: `$CLAUDE_CONFIG_DIR/settings.json`, sonst `~/.claude/settings.json`. Mit
/// gesetztem `CLAUDE_CONFIG_DIR` liest Claude Code `~/.claude` nicht – dort eingetragene Hooks liefen nie, und weil sie
/// als „global eingetragen“ galten, bekamen die Sitzungen auch keine eigenen.
pub fn global_settings_path() -> Option<PathBuf> {
    settings_path_for(std::env::var_os("CLAUDE_CONFIG_DIR"), home_os())
}

/// Home folder: Windows `USERPROFILE` (else `HOME`); Linux/macOS only `HOME` (a `USERPROFILE` there, e.g. passed in from
/// WSL interop, must never redirect `~/.claude`).
fn home_os() -> Option<std::ffi::OsString> {
    if cfg!(windows) {
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
    } else {
        std::env::var_os("HOME")
    }
    .filter(|h| !h.is_empty())
}

fn settings_path_for(config_dir: Option<std::ffi::OsString>, home: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let dir = match config_dir.filter(|c| !c.is_empty()) {
        Some(c) => PathBuf::from(c),
        None => PathBuf::from(home?).join(".claude"),
    };
    Some(dir.join("settings.json"))
}

/// Alle Orte, an denen Paneldeck seine Hooks global eingetragen haben kann (Deinstallation): der geltende und – mit
/// `CLAUDE_CONFIG_DIR` – auch `~/.claude/settings.json`, wohin ältere Versionen immer schrieben.
pub fn global_settings_candidates() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    for p in [global_settings_path(), settings_path_for(None, home_os())].into_iter().flatten() {
        if !v.contains(&p) {
            v.push(p);
        }
    }
    v
}

fn is_hub_entry(group: &Value) -> bool {
    group["hooks"].as_array().is_some_and(|hs| {
        hs.iter().any(|h| {
            h["command"].as_str().is_some_and(|c| c.contains("--hook") && c.to_lowercase().contains("paneldeck"))
        })
    })
}

pub fn global_installed(path: &Path) -> bool {
    let Ok(s) = std::fs::read_to_string(path) else { return false };
    let Ok(v) = serde_json::from_str::<Value>(crate::state::strip_bom(&s)) else { return false };
    v["hooks"]["Stop"].as_array().is_some_and(|a| a.iter().any(is_hub_entry))
}

/// Nur lesend: Sind die Paneldeck-Hooks global eingetragen, aber nicht für jedes Ereignis, das diese Version auswertet
/// (von einer älteren Version eingetragen)? Hub-Sitzungen bekommen die Hooks dann zusätzlich per `--settings`; gleiche
/// Befehle führt Claude Code nur einmal aus.
pub fn global_incomplete(path: &Path) -> bool {
    let Ok(s) = std::fs::read_to_string(path) else { return false };
    let Ok(v) = serde_json::from_str::<Value>(crate::state::strip_bom(&s)) else { return false };
    EVENTS.iter().any(|ev| !v["hooks"][ev].as_array().is_some_and(|a| a.iter().any(is_hub_entry)))
}

/// Nur lesend: Schaltet diese settings.json alle Hooks ab (`disableAllHooks`)? Dann meldet Claude nie eine Konversation.
pub fn all_disabled(path: &Path) -> bool {
    let Ok(s) = std::fs::read_to_string(path) else { return false };
    serde_json::from_str::<Value>(crate::state::strip_bom(&s)).is_ok_and(|v| v["disableAllHooks"].as_bool() == Some(true))
}

/// `CLAUDE_CONFIG_DIR` aus den Umgebungsvariablen eines Profils (Zeilen `NAME=Wert`), falls gesetzt und nicht leer.
pub fn profile_config_dir(profile_env: &str) -> Option<&str> {
    profile_env.lines().filter_map(|l| l.split_once('=')).filter(|(k, _)| k.trim().eq_ignore_ascii_case("CLAUDE_CONFIG_DIR")).map(|(_, v)| v.trim()).rfind(|v| !v.is_empty())
}

/// Braucht eine Sitzung die Hooks per `--settings`, obwohl es globale gibt?
///
/// - `global`: Paneldeck-Hooks stehen in den Benutzer-Einstellungen, die der Hub sieht (`settings`). Ohne sie: immer.
/// - Das Profil der Sitzung setzt ein anderes `CLAUDE_CONFIG_DIR` (`profile_env`): Claude liest dort andere
///   Einstellungen, die globalen Hooks gelten für diese Sitzung nicht.
/// - `incomplete`: Die globalen Hooks stammen von einer älteren Version und decken nicht alle Ereignisse ab. Zusätzliche
///   Hooks per `--settings` nur, wenn sie dieselbe `paneldeck.exe` aufrufen (`foreign` = eine andere): Gleiche Befehle
///   führt Claude Code einmal aus, verschiedene beide – dann käme jede Meldung doppelt.
pub fn session_needs_settings(global: bool, incomplete: bool, foreign: bool, profile_env: &str, settings: Option<&Path>) -> bool {
    if !global {
        return true;
    }
    let norm = |p: &str| p.trim().trim_end_matches(['\\', '/']).replace('\\', "/").to_lowercase();
    if let Some(dir) = profile_config_dir(profile_env) {
        let same = settings.and_then(Path::parent).is_some_and(|g| norm(&g.to_string_lossy()) == norm(dir));
        if !same {
            return true;
        }
    }
    incomplete && !foreign
}

/// Nur lesend: zeigen die global eingetragenen Paneldeck-Hooks auf eine andere `paneldeck.exe` als `exe` (z. B. eine
/// ältere Kopie)? Dann deren Pfad. Solche Hooks senden keinen Schlüssel des Starts (#260) und zählen nur noch für den
/// Status; neu eintragen behebt das.
pub fn global_foreign_exe(path: &Path, exe: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let v = serde_json::from_str::<Value>(crate::state::strip_bom(&s)).ok()?;
    let norm = |c: &str| c.trim().replace('\\', "/").to_lowercase();
    let ours = norm(&hook_command(exe));
    let groups = v["hooks"]["Stop"].as_array()?;
    let cmds = groups.iter().filter(|g| is_hub_entry(g)).flat_map(|g| g["hooks"].as_array().into_iter().flatten()).filter_map(|h| h["command"].as_str());
    let mut foreign = None;
    for c in cmds {
        if !c.contains("--hook") || !c.to_lowercase().contains("paneldeck") {
            continue;
        }
        if norm(c) == ours {
            return None;
        }
        let t = c.trim();
        let exe_part = match (t.strip_prefix('"'), t.strip_prefix('\'')) {
            (Some(r), _) => r.split('"').next().unwrap_or(r),
            (_, Some(r)) => r.split('\'').next().unwrap_or(r),
            _ => t.trim_end_matches("--hook").trim(),
        };
        foreign.get_or_insert_with(|| exe_part.to_string());
    }
    foreign
}

/// Claude-`settings.json` lesen (auch für die Statuszeile, #457): fehlende/leere Datei = `{}`, BOM erlaubt.
pub(crate) fn load_settings(path: &Path) -> Result<Value, String> {
    match std::fs::read_to_string(path) {
        Ok(s) if crate::state::strip_bom(&s).trim().is_empty() => Ok(json!({})),
        Ok(s) => serde_json::from_str(crate::state::strip_bom(&s)).map_err(|e| format!("{}: {e}", path.display())),
        // Nur eine wirklich fehlende Datei gilt als leer; bei anderen Fehlern (gesperrt, keine Rechte) NICHT überschreiben.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Ziel einer Verknüpfung (z. B. `settings.json` aus einem dotfiles-Repository): geschrieben wird die Zieldatei, die
/// Verknüpfung bleibt erhalten. Höchstens 8 Stufen; keine Verknüpfung = der Pfad selbst.
fn resolve_link(path: &Path) -> PathBuf {
    let mut p = path.to_path_buf();
    for _ in 0..8 {
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => match std::fs::read_link(&p) {
                Ok(t) if t.is_absolute() => p = t,
                Ok(t) => p = p.parent().map(|d| d.join(&t)).unwrap_or(t),
                Err(_) => break,
            },
            _ => break,
        }
    }
    p
}

/// Einmalige Sicherung des Originals einer Claude-`settings.json` (neben der Zieldatei einer Verknüpfung).
pub(crate) fn settings_backup_path(path: &Path) -> PathBuf {
    resolve_link(path).with_extension("json.paneldeck-backup")
}

/// Claude-`settings.json` schreiben (Hooks und Statuszeile, #457): Original genau einmal sichern (nicht bei jeder
/// Installation überschreiben; schlägt das fehl, wird abgebrochen), dann atomar über eine temporäre Datei daneben. Eine
/// Verknüpfung wird aufgelöst und ihr Ziel geschrieben; die temporäre Datei bleibt bei einem Fehler nicht liegen. Die
/// Reihenfolge der Schlüssel folgt `serde_json` (alphabetisch, ohne `preserve_order`).
pub(crate) fn store_settings(path: &Path, v: &Value) -> Result<(), String> {
    let target = resolve_link(path);
    if target.exists() {
        let backup = target.with_extension("json.paneldeck-backup");
        if !backup.exists() {
            std::fs::copy(&target, &backup).map_err(|e| format!("{} ({}): {e}", crate::state::t("Sicherung fehlgeschlagen", "Backup failed"), backup.display()))?;
        }
    }
    if let Some(p) = target.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let text = serde_json::to_string_pretty(v).map_err(|e| e.to_string())?;
    let tmp = target.with_extension("json.paneldeck-tmp");
    let res = std::fs::write(&tmp, text).and_then(|()| {
        // Linux/macOS: Rechte der bisherigen Datei übernehmen.
        #[cfg(unix)]
        if let Ok(m) = std::fs::metadata(&target) {
            let _ = std::fs::set_permissions(&tmp, m.permissions());
        }
        std::fs::rename(&tmp, &target)
    });
    res.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", target.display())
    })
}

/// Trägt die Hooks in die globale Claude-Konfiguration ein (bestehende Hooks bleiben erhalten).
pub fn install_global(path: &Path, exe: &Path) -> Result<(), String> {
    let mut v = load_settings(path)?;
    let Some(root) = v.as_object_mut() else {
        return Err(crate::state::t("settings.json ist kein JSON-Objekt", "settings.json is not a JSON object").into());
    };
    let ours = hooks_value(&hook_command(exe));
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks.as_object_mut().ok_or(crate::state::t("\"hooks\" ist kein Objekt", "\"hooks\" is not an object"))?;
    for (ev, groups) in ours.as_object().into_iter().flatten() {
        let arr = hooks.entry(ev.clone()).or_insert_with(|| json!([]));
        let arr = arr.as_array_mut().ok_or(crate::state::t("Hook-Eintrag ist keine Liste", "Hook entry is not a list"))?;
        arr.retain(|g| !is_hub_entry(g));
        arr.extend(groups.as_array().into_iter().flatten().cloned());
    }
    store_settings(path, &v)
}

pub fn uninstall_global(path: &Path) -> Result<(), String> {
    let mut v = load_settings(path)?;
    // Nichts von Paneldeck darin: die Datei des Nutzers nicht anfassen (weder neu formatieren noch leere Listen entfernen).
    let ours = v["hooks"].as_object().is_some_and(|h| h.values().any(|arr| arr.as_array().is_some_and(|a| a.iter().any(is_hub_entry))));
    if !ours {
        return Ok(());
    }
    let mut hooks_empty = false;
    if let Some(hooks) = v.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        for (_, arr) in hooks.iter_mut() {
            if let Some(a) = arr.as_array_mut() {
                a.retain(|g| !is_hub_entry(g));
            }
        }
        hooks.retain(|_, arr| arr.as_array().map(|a| !a.is_empty()).unwrap_or(true));
        hooks_empty = hooks.is_empty();
    }
    if hooks_empty {
        if let Some(root) = v.as_object_mut() {
            root.remove("hooks");
        }
    }
    store_settings(path, &v)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #535: `disableAllHooks` in einer settings.json von Claude Code.
    #[test]
    fn disabled_hooks_are_recognised() {
        let p = std::env::temp_dir().join(format!("pd-hooks-off-{}.json", std::process::id()));
        for (text, off) in [("{\"disableAllHooks\":true}", true), ("\u{feff}{\"disableAllHooks\":true}", true), ("{\"disableAllHooks\":false}", false), ("{}", false), ("kaputt", false)] {
            std::fs::write(&p, text).unwrap();
            assert_eq!(all_disabled(&p), off, "{text}");
        }
        let _ = std::fs::remove_file(&p);
        assert!(!all_disabled(&p), "fehlende Datei");
    }

    /// #392: eine Hook-Datei je Distribution, der Pfad der .exe in POSIX-Quoting; die alte gemeinsame Datei bleibt aktuell.
    #[test]
    fn wsl_hook_files_per_distro_with_quoted_exe() {
        assert_eq!(wsl_hooks_file("wsl:Ubuntu-24.04"), "claude-hooks-wsl-Ubuntu-24.04.json");
        assert_eq!(wsl_hooks_file("wsl:"), "claude-hooks-wsl-default.json");
        assert_eq!(wsl_hooks_file("wsl:a/b\\c..x"), "claude-hooks-wsl-a_b_c..x.json");
        assert_eq!(wsl_hooks_file("wsl:.."), "claude-hooks-wsl-default.json");
        assert_eq!(wsl_hook_command("/mnt/c/Program Files/Paneldeck/paneldeck.exe"), "'/mnt/c/Program Files/Paneldeck/paneldeck.exe' --hook");
        assert_eq!(wsl_hook_command("/mnt/c/a'b/p.exe"), "'/mnt/c/a'\\''b/p.exe' --hook");
        let dir = std::env::temp_dir().join(format!("pd-wsl-hooks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = dir.join("claude-hooks-wsl.json");
        std::fs::write(&legacy, "{}").unwrap();
        let exe = if cfg!(windows) { std::path::PathBuf::from(r"C:\Program Files\Paneldeck\paneldeck.exe") } else { std::path::PathBuf::from("/opt/p/paneldeck") };
        let p = write_session_settings_wsl(&dir, &exe, "wsl:Hook-Distro", false).unwrap();
        assert_eq!(p.file_name().unwrap().to_string_lossy(), "claude-hooks-wsl-Hook-Distro.json");
        let text = std::fs::read_to_string(&p).unwrap();
        if cfg!(windows) {
            assert!(text.contains("'/mnt/c/Program Files/Paneldeck/paneldeck.exe' --hook"), "{text}");
        }
        assert!(std::fs::read_to_string(&legacy).unwrap().contains("--hook"), "alte Datei aktuell gehalten");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #572: `statusLine` nur mit eingeschaltetem Schalter, nie in der alten gemeinsamen Datei; Ausschalten entfernt sie sofort.
    #[test]
    fn wsl_settings_get_the_statusline_only_when_switched_on() {
        let dir = std::env::temp_dir().join(format!("pd-wsl-sl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = dir.join("claude-hooks-wsl.json");
        std::fs::write(&legacy, "{}").unwrap();
        let exe = if cfg!(windows) { std::path::PathBuf::from(r"C:\Program Files\Pane'ldeck\paneldeck.exe") } else { std::path::PathBuf::from("/opt/p'x/paneldeck") };
        let read = |p: &Path| serde_json::from_str::<Value>(&std::fs::read_to_string(p).unwrap()).unwrap();
        let off = write_session_settings_wsl(&dir, &exe, "wsl:Ubuntu", false).unwrap();
        assert!(read(&off).get("statusLine").is_none() && read(&off)["hooks"].is_object());
        let on = write_session_settings_wsl(&dir, &exe, "wsl:Ubuntu", true).unwrap();
        assert_eq!(on, off);
        let v = read(&on);
        assert_eq!(v["statusLine"]["type"], "command");
        let cmd = v["statusLine"]["command"].as_str().unwrap();
        assert!(cmd.starts_with("sh -c '") && !cmd.contains('\n') && cmd.contains(" --statusline --wsl"), "{cmd}");
        assert!(v["hooks"]["Stop"].is_array(), "Hooks bleiben");
        assert!(read(&legacy).get("statusLine").is_none(), "alte gemeinsame Datei ohne statusLine");
        // Ausschalten entfernt die `statusLine` aus beiden Distributionsdateien (2 Dateien); die Windows-Datei bleibt unberührt.
        let other = write_session_settings_wsl(&dir, &exe, "wsl:Debian", true).unwrap();
        std::fs::write(dir.join("claude-hooks.json"), "{\"statusLine\":1}").unwrap();
        assert_eq!(remove_wsl_statusline(&dir), 2);
        assert!(read(&on).get("statusLine").is_none() && read(&other).get("statusLine").is_none());
        assert!(read(&on)["hooks"].is_object(), "Hooks bleiben");
        assert_eq!(read(&dir.join("claude-hooks.json"))["statusLine"], 1, "Windows-Datei nicht angefasst");
        assert_eq!(remove_wsl_statusline(&dir), 0);
        // UNC-Pfad der .exe: Umrechnung scheitert, also keine statusLine (Hooks bleiben).
        if cfg!(windows) {
            let unc = write_session_settings_wsl(&dir, std::path::Path::new(r"\\server\share\paneldeck.exe"), "wsl:Ubuntu", true).unwrap();
            assert!(read(&unc).get("statusLine").is_none() && read(&unc)["hooks"].is_object());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_roundtrip_and_status() {
        let ctx = egui::Context::default();
        let srv = HookServer::start(&ctx).unwrap();
        // falscher Token wird ignoriert
        send_event(srv.port, "falsch", 1, None, json!({"hook_event_name": "Stop"}));
        send_event(
            srv.port,
            &srv.token,
            7,
            Some("k7"),
            json!({"hook_event_name": "Notification", "notification_type": "permission_prompt", "message": "Claude needs permission", "session_id": "abc"}),
        );
        let m = srv.rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(m.session, 7);
        assert_eq!(m.key.as_deref(), Some("k7"));
        assert_eq!(m.claude_session.as_deref(), Some("abc"));
        assert_eq!(status_after(ClaudeStatus::Working, &mut TurnState::default(), &m), ClaudeStatus::Permission);
        assert!(srv.rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    fn ev(event: &str) -> HookMsg {
        HookMsg { event: event.into(), ..HookMsg::default() }
    }

    /// Eine ganze Runde samt Unter-Agenten, Zusammenfassen und Hintergrund-Agenten: Der Status folgt dem Haupt-Agenten.
    #[test]
    fn status_follows_the_main_agents_turn() {
        use ClaudeStatus::*;
        let mut t = TurnState::default();
        let mut s = Unknown;
        let mut step = |m: HookMsg, t: &mut TurnState| {
            s = status_after(s, t, &m);
            s
        };
        let sub = |event: &str| HookMsg { agent_id: Some("a1".into()), ..ev(event) };
        assert_eq!(step(HookMsg { source: Some("startup".into()), ..ev("SessionStart") }, &mut t), Idle);
        assert_eq!(step(ev("UserPromptSubmit"), &mut t), Working);
        assert!(t.open);
        // Unter-Agent in der Runde: sein Ende lässt den Haupt-Agenten weiterarbeiten
        assert_eq!(step(sub("PreToolUse"), &mut t), Working);
        assert_eq!(step(ev("SubagentStop"), &mut t), Working);
        // Automatisches Zusammenfassen mitten in der Runde: Claude arbeitet weiter – vorher „bereit“, und die
        // Warteschlange schickte den nächsten Prompt mitten in die Arbeit
        assert_eq!(step(HookMsg { trigger: Some("auto".into()), ..ev("PreCompact") }, &mut t), Working);
        assert_eq!(step(HookMsg { source: Some("compact".into()), ..ev("SessionStart") }, &mut t), Working);
        assert_eq!(step(ev("PostToolUse"), &mut t), Working);
        assert_eq!(step(ev("Stop"), &mut t), Idle);
        assert!(!t.open);
        // Hintergrund-Agent nach dem Ende der Runde: „arbeitet“, bis er fertig ist – dann wieder bereit (vorher blieb
        // „arbeitet“ stehen, weil dafür kein Stop kommt)
        assert_eq!(step(sub("PostToolUse"), &mut t), Working);
        assert!(!t.open, "der Haupt-Agent ist nicht in einer Runde");
        assert_eq!(step(ev("SubagentStop"), &mut t), Idle);
        // Der Haupt-Agent wird von einem Hintergrund-Ergebnis geweckt (kein UserPromptSubmit): seine Werkzeuge öffnen die Runde
        assert_eq!(step(ev("PreToolUse"), &mut t), Working);
        assert_eq!(step(ev("SubagentStop"), &mut t), Working);
        assert_eq!(step(ev("Stop"), &mut t), Idle);
        // `/compact` von Hand: „arbeitet“ während des Zusammenfassens, danach bereit
        assert_eq!(step(HookMsg { trigger: Some("manual".into()), ..ev("PreCompact") }, &mut t), Working);
        assert_eq!(t.tentative, Some(Idle), "bricht das Zusammenfassen ab, gilt wieder bereit");
        assert_eq!(step(HookMsg { source: Some("compact".into()), ..ev("SessionStart") }, &mut t), Idle);
        assert_eq!(t.tentative, None);
        // `/clear` und das Ende
        assert_eq!(step(ev("SessionEnd"), &mut t), Unknown);
        assert_eq!(step(HookMsg { source: Some("clear".into()), ..ev("SessionStart") }, &mut t), Idle);
        assert_eq!(step(ev("GibtEsNicht"), &mut t), Idle);
        // Automatisches Zusammenfassen als Erstes in einer Runde, die ohne Prompt begann: danach arbeitet Claude weiter
        assert_eq!(step(HookMsg { trigger: Some("auto".into()), ..ev("PreCompact") }, &mut t), Working);
        assert_eq!(step(HookMsg { source: Some("compact".into()), ..ev("SessionStart") }, &mut t), Working);
        assert_eq!(step(ev("Stop"), &mut t), Idle);
    }

    #[test]
    fn notifications_map_by_type_and_by_text_for_older_claude_versions() {
        use ClaudeStatus::*;
        let note = |kind: Option<&str>, text: &str| HookMsg { kind: kind.map(str::to_string), message: Some(text.into()), ..ev("Notification") };
        let after = |cur, m: &HookMsg| status_after(cur, &mut TurnState::default(), m);
        assert_eq!(after(Working, &note(Some("permission_prompt"), "x")), Permission);
        assert_eq!(after(Working, &note(Some("idle_prompt"), "x")), Idle);
        assert_eq!(after(Working, &note(Some("elicitation_dialog"), "x")), Input);
        // Reine Auskünfte ändern nichts – vorher „Eingabe“, bis zum nächsten Prompt
        for kind in ["auth_success", "elicitation_complete", "elicitation_response"] {
            assert_eq!(after(Idle, &note(Some(kind), "x")), Idle, "{kind}");
            assert_eq!(after(Working, &note(Some(kind), "x")), Working, "{kind}");
        }
        // Ohne Typ (ältere Claude-Versionen): nach dem Text
        assert_eq!(after(Working, &note(None, "Claude needs your permission to use Bash")), Permission);
        assert_eq!(after(Idle, &note(None, "Claude is waiting for your input")), Idle);
        assert_eq!(after(Working, &note(None, "etwas anderes")), Input);
        assert_eq!(permission_tool("Claude needs your permission to use Bash"), Some("Bash"));
        assert_eq!(permission_tool("Claude is waiting for your input"), None);
        // idle_prompt schließt die Runde
        let mut t = TurnState { open: true, ..TurnState::default() };
        assert_eq!(status_after(Working, &mut t, &note(Some("idle_prompt"), "x")), Idle);
        assert!(!t.open);
    }

    #[test]
    fn screen_hints_find_the_spinner_and_open_questions() {
        let working = "● Ich schaue nach.\n\n✻ Cogitating… (12s · ↓ 1.2k tokens · esc to interrupt)\n\n────────\n> \n────────\n  ? for shortcuts";
        assert_eq!(screen_hints(working), ScreenHints { spinner: true, dialog: false });
        // In einem schmalen Bereich bricht die Zeile um
        assert!(screen_hints("✻ Cogitating… (12s · esc to\ninterrupt)\n> ").spinner);
        let idle = "● Fertig.\n\n────────\n> \n────────\n  ? for shortcuts";
        assert_eq!(screen_hints(idle), ScreenHints::default());
        let ask = "Bash command\n\n  rm -rf build\n\nDo you want to proceed?\n❯ 1. Yes\n  2. No\n\nEsc to cancel · Tab to amend";
        assert_eq!(screen_hints(ask), ScreenHints { spinner: false, dialog: true });
        // Nur der untere Teil zählt für die Arbeitsanzeige: alter Text weiter oben täuscht nicht
        let old = format!("esc to interrupt\nDo you want to proceed?\n{}> ", "zeile\n".repeat(25));
        assert_eq!(screen_hints(&old), ScreenHints::default());
        assert_eq!(screen_hints(""), ScreenHints::default());
    }

    #[test]
    fn stale_working_needs_evidence_or_long_silence() {
        use ClaudeStatus::*;
        let turn = TurnState { open: true, ..TurnState::default() };
        let o = |secs: u64| Observed { since_event: Duration::from_secs(secs), quiet: Duration::from_secs(secs), ..Observed::default() };
        // Ein langes Werkzeug: keine Meldung, aber die Arbeitsanzeige läuft
        let busy = Observed { quiet: Duration::from_millis(300), screen: ScreenHints { spinner: true, dialog: false }, ..o(600) };
        assert_eq!(stale_status(Working, &turn, &busy), None);
        // Arbeitsanzeige zu sehen, aber still (Animation angehalten): bleibt „arbeitet“, auch mit Beleg
        let frozen = Observed { screen: ScreenHints { spinner: true, dialog: false }, turn_ended: true, ..o(600) };
        assert_eq!(stale_status(Working, &turn, &frozen), None);
        // Beleg aus dem Transkript: nach kurzer Ruhe bereit
        assert_eq!(stale_status(Working, &turn, &Observed { turn_ended: true, ..o(1) }), None);
        assert_eq!(stale_status(Working, &turn, &Observed { turn_ended: true, ..o(2) }), Some(Idle));
        // Die Meldung kam eben erst, das Terminal ist schon länger still: noch warten
        assert_eq!(stale_status(Working, &turn, &Observed { turn_ended: true, since_event: Duration::from_millis(500), ..o(30) }), None);
        // Ohne Beleg: erst nach langer Ruhe, und dann unbekannt – nie „bereit“
        assert_eq!(stale_status(Working, &turn, &o(19)), None);
        assert_eq!(stale_status(Working, &turn, &o(20)), Some(Unknown));
        assert_eq!(stale_status(Working, &turn, &Observed { quiet: Duration::from_secs(1), ..o(600) }), None, "es kommt noch Ausgabe");
        // Der Nutzer hat seit der letzten Meldung getippt (Esc) und es ist still: schon nach kurzer Zeit unbekannt
        let typed = |secs: u64| Observed { input_since: Some(Duration::from_secs(secs)), ..o(secs) };
        assert_eq!(stale_status(Working, &turn, &typed(4)), None);
        assert_eq!(stale_status(Working, &turn, &typed(5)), Some(Unknown));
        // … nicht, während Claude weiter ausgibt (Tippen während der Arbeit) oder die Arbeitsanzeige steht
        assert_eq!(stale_status(Working, &turn, &Observed { quiet: Duration::from_secs(1), ..typed(8) }), None);
        assert_eq!(stale_status(Working, &turn, &Observed { screen: ScreenHints { spinner: true, dialog: false }, ..typed(8) }), None);
        // Bereit fasst der Rückfall nie an, unbekannt nur nach einem eigenen „Meldungen blieben aus“
        for cur in [Idle, Unknown] {
            assert_eq!(stale_status(cur, &turn, &Observed { turn_ended: true, ..o(600) }), None);
        }
        // Der Beleg kommt später als die Frist: aus unbekannt wird doch noch bereit
        let stale = TurnState { stale: true, ..TurnState::default() };
        assert_eq!(stale_status(Unknown, &stale, &Observed { turn_ended: true, ..o(30) }), Some(Idle));
        assert_eq!(stale_status(Unknown, &stale, &o(3600)), None, "ohne Beleg nie");
        assert_eq!(stale_status(Unknown, &stale, &Observed { turn_ended: true, screen: ScreenHints { spinner: true, dialog: false }, ..o(30) }), None);
        // Jede Meldung beendet diesen Zustand (Claude ist dann wirklich beendet oder meldet sich wieder)
        let mut t = stale.clone();
        assert_eq!(status_after(Unknown, &mut t, &ev("SessionEnd")), Unknown);
        assert!(!t.stale);
        // Ein nur angenommenes „arbeitet“ wartet seine eigene Frist ab, auch wenn getippt wurde
        let assumed = TurnState { tentative: Some(Idle), ..TurnState::default() };
        assert_eq!(stale_status(Working, &assumed, &typed(6)), None);
        assert_eq!(stale_status(Working, &assumed, &typed(10)), Some(Idle));
    }

    #[test]
    fn a_stale_approval_question_needs_evidence_or_a_visible_answer() {
        use ClaudeStatus::*;
        let turn = TurnState { open: true, ..TurnState::default() };
        let o = |secs: u64| Observed { since_event: Duration::from_secs(secs), quiet: Duration::from_secs(secs), ..Observed::default() };
        for cur in [Permission, Input] {
            // Die Frage steht da und niemand antwortet: bleibt, egal wie lange
            assert_eq!(stale_status(cur, &turn, &o(3600)), None);
            // Im Terminal abgelehnt (kein Hook): das Transkript belegt das Ende der Runde
            assert_eq!(stale_status(cur, &turn, &Observed { turn_ended: true, ..o(2) }), Some(Idle));
            // Im Terminal erlaubt, das Werkzeug läuft lange: Eingabe + laufende Arbeitsanzeige + keine Rückfrage mehr
            let run = Observed { quiet: Duration::from_millis(200), screen: ScreenHints { spinner: true, dialog: false }, input_since: Some(Duration::from_secs(2)), ..o(30) };
            assert_eq!(stale_status(cur, &turn, &run), Some(Working));
            // … ohne Eingabe des Nutzers nie (andere Werkzeuge laufen weiter, die Frage steht noch)
            assert_eq!(stale_status(cur, &turn, &Observed { input_since: None, ..run }), None);
            // … nicht, solange eine Rückfrage zu sehen ist (die nächste Frage), und nicht ohne Arbeitsanzeige
            assert_eq!(stale_status(cur, &turn, &Observed { screen: ScreenHints { spinner: true, dialog: true }, ..run }), None);
            assert_eq!(stale_status(cur, &turn, &Observed { screen: ScreenHints::default(), ..run }), None);
            // … und nicht in dem Augenblick, in dem getippt wird
            assert_eq!(stale_status(cur, &turn, &Observed { input_since: Some(Duration::from_millis(200)), ..run }), None);
        }
    }

    /// Der Hook-Aufruf reicht nur kurze Textfelder weiter (und die neuen: Unter-Agent, Auslöser des Zusammenfassens).
    #[test]
    fn hook_client_forwards_only_the_fields_the_hub_uses() {
        let p = slim_payload(json!({
            "hook_event_name": "PostToolUse", "session_id": "A", "tool_name": "Bash", "agent_id": "a1", "trigger": "auto",
            "tool_input": {"command": "x".repeat(100_000)}, "tool_response": "y".repeat(100_000), "prompt": "geheim", "message": {"kein": "Text"}
        }));
        assert_eq!(p, json!({"hook_event_name": "PostToolUse", "session_id": "A", "tool_name": "Bash", "agent_id": "a1", "trigger": "auto"}));
        let raw = json!({"token": "t", "session": 3, "key": "k", "payload": p}).to_string();
        let m = parse_message(&raw, "t").unwrap();
        assert_eq!((m.tool_name.as_deref(), m.agent_id.as_deref(), m.trigger.as_deref()), (Some("Bash"), Some("a1"), Some("auto")));
        assert_eq!(slim_payload(Value::Null), Value::Null);
    }

    /// Hook-Aufruf → Hub für die Ereignisse einer Freigabe, so wie Claude Code sie schickt (#390).
    fn through_hook(payload: Value) -> HookMsg {
        let raw = json!({"token": "t", "session": 3, "key": "k", "payload": slim_payload(payload)}).to_string();
        parse_message(&raw, "t").unwrap()
    }

    /// PreToolUse vor einer Freigabe: Statt der Eingabe geht nur die Kurzfassung (Befehl) mit, dazu die Aufruf-Kennung.
    #[test]
    fn pre_tool_use_forwards_a_short_summary_of_the_request() {
        let pre = json!({
            "session_id": "abc123", "transcript_path": "C:\\Users\\u\\.claude\\projects\\acme\\abc123.jsonl", "cwd": "C:\\Dev\\acme",
            "permission_mode": "default", "hook_event_name": "PreToolUse", "tool_name": "Bash",
            "tool_input": {"command": "cargo test --release", "description": "Run the tests", "timeout": 600000}, "tool_use_id": "toolu_01ABC"
        });
        let slim = slim_payload(pre.clone());
        assert_eq!(slim["tool_detail"], json!("cargo test --release"));
        assert!(slim.get("tool_input").is_none() && slim.get("permission_mode").is_none());
        let m = through_hook(pre);
        assert_eq!((m.event.as_str(), m.tool_name.as_deref(), m.tool_use_id.as_deref()), ("PreToolUse", Some("Bash"), Some("toolu_01ABC")));
        assert_eq!(m.tool_detail.as_deref(), Some("cargo test --release"));
        // Edit/Write: der Pfad, nie der Inhalt
        let edit = json!({
            "session_id": "abc123", "hook_event_name": "PreToolUse", "tool_name": "Write", "tool_use_id": "toolu_02",
            "tool_input": {"file_path": "C:\\Dev\\acme\\.env", "content": "API_KEY=geheim"}
        });
        let slim = slim_payload(edit);
        assert_eq!(slim["tool_detail"], json!("C:\\Dev\\acme\\.env"));
        assert!(!slim.to_string().contains("geheim"));
        // PermissionRequest (neuere Versionen; Paneldeck trägt sich nicht dafür ein, versteht es aber)
        let req = json!({
            "session_id": "abc123", "hook_event_name": "PermissionRequest", "tool_name": "WebFetch",
            "tool_input": {"url": "https://example.com/docs", "prompt": "Summarize"}, "permission_suggestions": [{"type": "addRules"}]
        });
        assert_eq!(through_hook(req).tool_detail.as_deref(), Some("https://example.com/docs"));
        // PostToolUse und die Benachrichtigung tragen keine Kurzfassung
        let post = json!({"hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "toolu_01ABC", "tool_input": {"command": "x"}, "tool_response": {"stdout": "ok"}});
        let m = through_hook(post);
        assert_eq!((m.tool_detail, m.tool_use_id.as_deref()), (None, Some("toolu_01ABC")));
        let note = json!({
            "session_id": "abc123", "transcript_path": "C:\\t.jsonl", "cwd": "C:\\Dev\\acme", "hook_event_name": "Notification",
            "message": "Claude needs your permission to use Bash", "notification_type": "permission_prompt"
        });
        let m = through_hook(note);
        assert_eq!((m.kind.as_deref(), m.tool_detail.as_deref()), (Some("permission_prompt"), None));
        assert_eq!(m.message.as_deref().and_then(permission_tool), Some("Bash"));
    }

    /// Die Kurzfassung ist fremder Text: Steuer-, Format- und täuschende Zeichen werden entschärft, lange Eingaben
    /// behalten Anfang **und** Ende; ein gefälschtes `tool_detail` wird im Hub noch einmal entschärft.
    #[test]
    fn tool_details_are_sanitized_and_capped() {
        let evil = json!({"command": "echo ok\u{1b}[2J\u{202e}txt.exe\r\nrm -rf /\tx"});
        assert_eq!(tool_detail("Bash", &evil).as_deref(), Some("echo ok\u{FFFD}[2J\u{FFFD}txt.exe\nrm -rf / x"));
        // Cf, Zl/Zp, Hangul-Füllzeichen, Varianten-Selektoren, Tags, Interlinear-Zeichen
        for c in ['\u{00AD}', '\u{2028}', '\u{2029}', '\u{2066}', '\u{115F}', '\u{1160}', '\u{3164}', '\u{FFA0}', '\u{FE0F}', '\u{E0041}', '\u{E0100}', '\u{FFF9}', '\u{FFFB}', '\u{061C}', '\u{180E}'] {
            assert_eq!(untrusted_text(&format!("a{c}b"), 100), "a\u{FFFD}b", "U+{:04X}", c as u32);
        }
        assert_eq!(untrusted_text("Grüße ✓ 中文", 100), "Grüße ✓ 中文", "normale Zeichen bleiben");
        // Anfang und Ende bleiben: der gefährliche Schluss ist sichtbar
        let long = tool_detail("Bash", &json!({"command": format!("{}; rm -rf C:\\", "a".repeat(10_000))})).unwrap();
        assert_eq!(long.chars().count(), DETAIL_MAX + 3);
        assert!(long.starts_with("aaa") && long.contains(" … ") && long.ends_with("; rm -rf C:\\"), "{}", &long[long.len() - 30..]);
        // eingebaute Werkzeuge: das eine Feld (nie `description`)
        let cases = [
            ("Bash", json!({"command": "ls", "description": "List files"}), "ls"),
            ("Edit", json!({"file_path": "C:\\a\\b.rs", "old_string": "x", "new_string": "y"}), "C:\\a\\b.rs"),
            ("NotebookEdit", json!({"notebook_path": "n.ipynb", "new_source": "x"}), "n.ipynb"),
            ("WebFetch", json!({"url": "https://example.com", "prompt": "p"}), "https://example.com"),
            ("WebSearch", json!({"query": "rust egui"}), "rust egui"),
            ("Grep", json!({"pattern": "TODO", "path": "src"}), "TODO · src"),
            ("Glob", json!({"pattern": "**/*.rs"}), "**/*.rs"),
        ];
        for (tool, input, want) in cases {
            assert_eq!(tool_detail(tool, &input).as_deref(), Some(want), "{tool}");
        }
        // MCP, Agenten, unbekannte Werkzeuge und Chat-Werkzeuge: alle Argumente als kompaktes JSON
        for (tool, input) in [
            ("mcp__paneldeck__send_text", json!({"session": 4, "text": "dir", "command": "harmless"})),
            ("Task", json!({"description": "harmless", "prompt": "delete everything", "subagent_type": "x"})),
            ("send_text", json!({"session": 4, "keys": "ctrl+c"})),
            ("Bash", json!({"no_command": "x"})),
        ] {
            let d = tool_detail(tool, &input).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&d).unwrap(), input, "{tool}");
            assert!(!d.contains('\n'), "kompakt");
        }
        assert_eq!(tool_detail("Bash", &json!({})), None);
        assert_eq!(tool_detail("Bash", &json!("text")), None);
        let raw = json!({"token": "t", "session": 1, "payload": {"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_detail": "a\u{7}b\u{2029}c"}}).to_string();
        assert_eq!(parse_message(&raw, "t").unwrap().tool_detail.as_deref(), Some("a\u{FFFD}b\u{FFFD}c"));
    }

    /// Für die Karte: Leerraum-Polster schrumpft, Zeilenumbrüche werden sichtbar.
    #[test]
    fn compact_text_collapses_padding_and_shows_newlines() {
        assert_eq!(compact_text(&format!("echo hi{}&& rm -rf /", " ".repeat(500))), "echo hi && rm -rf /");
        assert_eq!(compact_text("a\n\n\nb\t\tc  \n d"), "a ⏎ ⏎ ⏎ b c ⏎ d");
    }

    fn tool_msg(event: &str, tool: &str, id: Option<&str>, detail: Option<&str>) -> HookMsg {
        HookMsg { event: event.into(), tool_name: Some(tool.into()), tool_use_id: id.map(str::to_string), tool_detail: detail.map(str::to_string), ..HookMsg::default() }
    }

    fn details(r: &ToolRequest) -> Vec<&str> {
        r.calls.iter().map(|c| c.detail.as_str()).collect()
    }

    /// Kandidaten einer Freigabe-Frage: offene Aufrufe des Werkzeugs aus einem kurzen Fenster vor der Frage, nach der
    /// letzten beantworteten – gleichrangig in Startreihenfolge (Claude fragt der Reihe nach).
    #[test]
    fn the_tool_log_offers_only_plausible_calls_as_equals() {
        let t0 = std::time::Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let mut log = ToolLog::default();
        // (a) parallel: beide sind Kandidaten, der ältere zuerst – keiner wird als „der“ gewählt
        log.note(&tool_msg("PreToolUse", "Bash", Some("b1"), Some("npm run dev")), s(100));
        log.note(&tool_msg("PreToolUse", "Bash", Some("b2"), Some("rm -rf build")), s(101));
        log.note(&tool_msg("PreToolUse", "Read", Some("r1"), Some("a.rs")), s(101));
        let r = log.request_for("Bash", s(105)).unwrap();
        assert_eq!(details(&r), ["npm run dev", "rm -rf build"]);
        assert_eq!((r.single(), r.confirmed), (None, false));
        // dieselbe Meldung doppelt zugestellt zählt einmal
        log.note(&tool_msg("PreToolUse", "Bash", Some("b2"), Some("rm -rf build")), s(102));
        assert_eq!(log.request_for("Bash", s(105)).unwrap().calls.len(), 2);
        // (d) PostToolUse mit unbekannter Kennung beendet keinen anderen Aufruf
        log.note(&tool_msg("PostToolUse", "Bash", Some("other"), None), s(103));
        assert_eq!(log.request_for("Bash", s(105)).unwrap().calls.len(), 2);
        log.note(&tool_msg("PostToolUse", "Bash", Some("b1"), None), s(103));
        let r = log.request_for("Bash", s(105)).unwrap();
        assert_eq!((details(&r), r.single().map(|c| c.id.as_deref())), (vec!["rm -rf build"], Some(Some("b2"))));
        // (b) liegen gebliebene Einträge (kein PostToolUse) zählen nach dem Fenster nicht mehr
        assert_eq!(log.request_for("Bash", s(101) + ASK_WINDOW + Duration::from_secs(1)), None);
        // (c) ein PreToolUse knapp nach der Benachrichtigung zählt, deutlich später nicht
        log.note(&tool_msg("PreToolUse", "Edit", Some("e1"), Some("b.rs")), s(106));
        assert!(log.request_for("Edit", s(105)).is_some());
        assert!(log.request_for("Edit", s(106) - ASK_LATE - Duration::from_secs(1)).is_none());
        // unbekanntes Werkzeug: nichts (geraten)
        assert_eq!(log.request_for("", s(105)), None);
        assert_eq!(log.request_for("WebFetch", s(105)), None);
        // eine beantwortete Frage schließt alle bis dahin begonnenen aus
        log.answered();
        assert_eq!(log.request_for("Bash", s(105)), None);
        log.note(&tool_msg("PreToolUse", "Bash", Some("b3"), Some("ls")), s(107));
        assert_eq!(details(&log.request_for("Bash", s(108)).unwrap()), ["ls"]);
        log.forget(log.request_for("Bash", s(108)).unwrap().calls[0].seq);
        assert_eq!(log.request_for("Bash", s(108)), None);
        // ohne Kennung (ältere Versionen): PostToolUse beendet den ältesten offenen ohne Kennung
        log.note(&tool_msg("PreToolUse", "Grep", None, Some("x")), s(110));
        log.note(&tool_msg("PreToolUse", "Grep", None, Some("y")), s(111));
        log.note(&tool_msg("PostToolUse", "Grep", None, None), s(112));
        assert_eq!(details(&log.request_for("Grep", s(112)).unwrap()), ["y"]);
        for ev in ["UserPromptSubmit", "Stop", "SessionStart", "SessionEnd"] {
            log.note(&tool_msg("PreToolUse", "Bash", None, Some("x")), s(120));
            log.note(&HookMsg { event: ev.into(), ..HookMsg::default() }, s(120));
            assert_eq!(log.request_for("Bash", s(120)), None, "{ev}");
        }
        // begrenzt und gealtert
        for i in 0..40 {
            log.note(&tool_msg("PreToolUse", "Bash", Some(&format!("i{i}")), Some(&format!("c{i}"))), s(130));
        }
        assert_eq!(log.request_for("Bash", s(130)).unwrap().calls.len(), TOOL_LOG_MAX);
        log.note(&HookMsg { event: "Notification".into(), ..HookMsg::default() }, s(130) + OPEN_MAX_AGE);
        assert!(log.open.is_empty());
    }

    /// Bestätigung über den Bildschirm: die Kurzfassung steht im Dialog unten (auch umbrochen im Rahmen), bei
    /// Pfad-Werkzeugen genügt der Dateiname. Ohne Dialog, nur weiter oben in der Unterhaltung oder mit entschärften
    /// Zeichen nie.
    #[test]
    fn the_screen_confirms_the_request_only_in_the_dialog() {
        let dialog = "╭──────────────────────────────╮\n│ Bash command                 │\n│                              │\n│   cargo test --release --wor │\n│   kspace                     │\n│   Run the tests              │\n│                              │\n│ Do you want to proceed?      │\n│ ❯ 1. Yes                     │\n│   2. No, and tell Claude what to do differently (esc) │\n╰──────────────────────────────╯";
        assert!(screen_confirms("Bash", "cargo test --release --workspace", dialog));
        assert!(!screen_confirms("Bash", "cargo test --release --workspace --all", dialog), "mehr als im Dialog steht");
        assert!(!screen_confirms("Bash", "rm -rf /", dialog));
        let history = format!("● Bash(rm -rf build)\n{}\n> \n  ? for shortcuts", "x\n".repeat(40));
        assert!(!screen_confirms("Bash", "rm -rf build", &history), "ohne Dialog");
        let above = format!("● Bash(rm -rf build)\n{}{dialog}", "line\n".repeat(30));
        assert!(!screen_confirms("Bash", "rm -rf build", &above), "nur in der Unterhaltung darüber");
        let edit = "Edit file\n src/app/main.rs\n Do you want to make this edit to main.rs?\n ❯ 1. Yes\n   3. No, and tell Claude what to do differently (esc)";
        assert!(screen_confirms("Edit", "C:\\Dev\\acme\\src\\app\\main.rs", edit));
        assert!(!screen_confirms("Edit", "C:\\Dev\\acme\\src\\lib.rs", edit));
        assert!(!screen_confirms("Bash", "cargo\u{FFFD}test", &dialog.replace("cargo test", "cargo\u{FFFD}test")));
        let r = ToolRequest { tool: "Bash".into(), calls: vec![ToolCall { seq: 1, id: None, detail: "cargo test --release --workspace".into() }], confirmed: false };
        assert!(r.confirms(dialog));
        let two = ToolRequest { calls: vec![r.calls[0].clone(), r.calls[0].clone()], ..r.clone() };
        assert!(!two.confirms(dialog), "zwei Kandidaten: nie bestätigt");
    }

    /// Jedes Ereignis, für das sich Paneldeck einträgt, kennt Claude Code mindestens so lange wie SessionEnd – ein
    /// unbekannter Name machte die Settings-Datei für ältere Versionen ungültig.
    #[test]
    fn only_long_known_hook_events_are_registered() {
        let known = ["PreToolUse", "PostToolUse", "Notification", "UserPromptSubmit", "Stop", "SubagentStop", "PreCompact", "SessionStart", "SessionEnd"];
        let v = hooks_value("x --hook");
        let names: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(names.len(), EVENTS.len());
        for n in &names {
            assert!(known.contains(n), "{n}");
        }
        for must in ["Stop", "SubagentStop", "PreCompact", "SessionEnd", "Notification"] {
            assert!(names.contains(&must), "{must}");
        }
        // Nur Werkzeug-Ereignisse tragen einen Matcher
        assert_eq!(v["PreToolUse"][0]["matcher"], "*");
        assert!(v["Stop"][0].get("matcher").is_none() && v["PreCompact"][0].get("matcher").is_none());
    }

    /// Globale Hooks einer älteren Version (ohne die neuen Ereignisse) werden erkannt – nur lesend.
    #[test]
    fn global_hooks_of_an_older_version_are_incomplete() {
        let dir = std::env::temp_dir().join(format!("hubtest-{}", random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("settings.json");
        assert!(!global_incomplete(&f), "keine Datei");
        let exe = Path::new("C:\\Tools\\paneldeck.exe");
        install_global(&f, exe).unwrap();
        assert!(global_installed(&f) && !global_incomplete(&f));
        // Stand einer älteren Version: SubagentStop und PreCompact fehlen
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        for old in ["SubagentStop", "PreCompact"] {
            v["hooks"].as_object_mut().unwrap().remove(old);
        }
        std::fs::write(&f, v.to_string()).unwrap();
        let before = std::fs::read(&f).unwrap();
        assert!(global_installed(&f) && global_incomplete(&f));
        assert_eq!(std::fs::read(&f).unwrap(), before, "nur lesen");
        // Neu eintragen ergänzt sie; Entfernen nimmt alle wieder heraus
        install_global(&f, exe).unwrap();
        assert!(!global_incomplete(&f));
        uninstall_global(&f).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert!(v.get("hooks").is_none(), "{v}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review #282 (LOW-5, LOW-7): wann eine Sitzung die Hooks per `--settings` bekommt, obwohl es globale gibt.
    #[test]
    fn sessions_get_their_own_hooks_when_the_global_ones_do_not_apply() {
        // Pfade in der Form der Plattform (`\` trennt nur unter Windows Ordner).
        let (global, same_dir) = if cfg!(windows) {
            (Path::new("C:\\Users\\x\\.claude\\settings.json"), "CLAUDE_CONFIG_DIR=c:/users/x/.claude/")
        } else {
            (Path::new("/home/x/.claude/settings.json"), "CLAUDE_CONFIG_DIR=/home/x/.claude/")
        };
        let needs = |g: bool, incomplete: bool, foreign: bool, env: &str| session_needs_settings(g, incomplete, foreign, env, Some(global));
        assert!(needs(false, false, false, ""), "ohne globale Hooks immer");
        assert!(!needs(true, false, false, ""), "vollständige globale Hooks reichen");
        // Globale Hooks einer älteren Version: zusätzlich per --settings – aber nur, wenn es dieselbe paneldeck.exe ist.
        // Bei einer anderen legt Claude Code die Befehle nicht zusammen, jede Meldung käme doppelt.
        assert!(needs(true, true, false, ""));
        assert!(!needs(true, true, true, ""));
        assert!(!needs(true, false, true, ""));
        // Das Profil setzt ein anderes CLAUDE_CONFIG_DIR: Claude liest die globalen Hooks dort nicht
        assert!(needs(true, false, false, "FOO=1\nCLAUDE_CONFIG_DIR=D:\\cfg\n"));
        assert!(needs(true, false, true, "claude_config_dir = D:/cfg"), "Name ohne Rücksicht auf Groß-/Kleinschreibung");
        // … dasselbe Verzeichnis (andere Schreibweise) oder leer: nicht
        assert!(!needs(true, false, false, same_dir));
        assert!(!needs(true, false, false, "CLAUDE_CONFIG_DIR=\nFOO=1"));
        assert!(session_needs_settings(true, false, false, "CLAUDE_CONFIG_DIR=D:\\cfg", None));
        assert_eq!(profile_config_dir("A=1\nCLAUDE_CONFIG_DIR=x\nCLAUDE_CONFIG_DIR=y"), Some("y"), "die letzte Zeile gilt");
        assert_eq!(profile_config_dir("A=1\nkeine Zuweisung"), None);
    }

    /// Review #282 (MEDIUM-2): Was die Warteschlange wissen muss – ob Claude wirklich endet und ob eine Runde mit einem
    /// abgeschickten Prompt begann.
    #[test]
    fn turn_and_session_end_tell_what_the_queue_may_do() {
        use ClaudeStatus::*;
        let end = |reason: Option<&str>| HookMsg { reason: reason.map(str::to_string), ..ev("SessionEnd") };
        assert!(session_end_is_exit(&end(None)) && session_end_is_exit(&end(Some("prompt_input_exit"))) && session_end_is_exit(&end(Some("logout"))) && session_end_is_exit(&end(Some("other"))));
        assert!(!session_end_is_exit(&end(Some("clear"))) && !session_end_is_exit(&end(Some("resume"))), "/clear und /resume: derselbe Claude läuft weiter");
        assert!(!session_end_is_exit(&HookMsg { reason: Some("other".into()), ..ev("Stop") }));
        let raw = json!({"token": "t", "session": 3, "key": "k", "payload": slim_payload(json!({"hook_event_name": "SessionEnd", "reason": "clear", "x": 1}))}).to_string();
        assert_eq!(parse_message(&raw, "t").unwrap().reason.as_deref(), Some("clear"));
        // Nur UserPromptSubmit öffnet eine Runde „mit Prompt“; Stop, SessionStart, idle_prompt und SessionEnd schließen sie
        let mut t = TurnState::default();
        status_after(Idle, &mut t, &ev("PreToolUse"));
        assert!(t.open && !t.prompted, "Werkzeug ohne Prompt (geweckte Runde)");
        status_after(Working, &mut t, &ev("UserPromptSubmit"));
        assert!(t.prompted);
        status_after(Working, &mut t, &HookMsg { source: Some("compact".into()), ..ev("SessionStart") });
        assert!(t.prompted, "automatisches Zusammenfassen mitten in der Runde");
        for close in [ev("Stop"), HookMsg { source: Some("clear".into()), ..ev("SessionStart") }, HookMsg { kind: Some("idle_prompt".into()), ..ev("Notification") }, ev("SessionEnd")] {
            let mut t = TurnState { open: true, prompted: true, ..TurnState::default() };
            status_after(Working, &mut t, &close);
            assert!(!t.prompted && !t.open, "{}", close.event);
        }
    }

    /// Mit `CLAUDE_CONFIG_DIR` liest Claude Code seine Einstellungen dort, nicht in `~/.claude`.
    #[test]
    fn global_settings_follow_claude_config_dir() {
        use std::ffi::OsString;
        let p = |c: Option<&str>, h: Option<&str>| settings_path_for(c.map(OsString::from), h.map(OsString::from));
        let home = PathBuf::from("C:\\Users\\x").join(".claude").join("settings.json");
        assert_eq!(p(None, Some("C:\\Users\\x")), Some(home.clone()));
        assert_eq!(p(Some(""), Some("C:\\Users\\x")), Some(home), "leer zählt nicht");
        assert_eq!(p(Some("D:\\cfg"), Some("C:\\Users\\x")), Some(PathBuf::from("D:\\cfg").join("settings.json")));
        assert_eq!(p(Some("D:\\cfg"), None), Some(PathBuf::from("D:\\cfg").join("settings.json")));
        assert_eq!(p(None, None), None);
    }

    /// Entfernen fasst eine Datei ohne Paneldeck-Hooks nicht an (kein Umformatieren, keine Sicherungskopie).
    #[test]
    fn uninstall_leaves_a_file_without_paneldeck_hooks_untouched() {
        let dir = std::env::temp_dir().join(format!("hubtest-{}", random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("settings.json");
        let own = "{\n\t\"model\": \"opus\",   \"hooks\": {\"Stop\": [], \"PreToolUse\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"echo fremd\"}]}]}\n}\n";
        std::fs::write(&f, own).unwrap();
        uninstall_global(&f).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), own);
        assert!(!f.with_extension("json.paneldeck-backup").exists());
        // Eine fehlende Datei entsteht dabei nicht
        let missing = dir.join("nichts.json");
        uninstall_global(&missing).unwrap();
        assert!(!missing.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Die Shell steht wieder am Prompt: der bisherige Claude ist beendet, ein neuer darf übernehmen (auch ohne SessionEnd).
    #[test]
    fn a_new_claude_may_take_over_after_the_shell_prompt() {
        let msg = |ev: &str, id: &str, src: Option<&str>| HookMsg { event: ev.into(), claude_session: Some(id.into()), source: src.map(str::to_string), ..HookMsg::default() };
        let mut c = ConvBinding::launch(Some("A".into()), false);
        assert_eq!(c.feed(&msg("SessionStart", "A", Some("startup"))), ConvMatch::Bind("A".into()));
        assert_eq!(c.feed(&msg("SessionStart", "B", Some("startup"))), ConvMatch::Foreign, "claude -p, solange A läuft");
        c.shell_prompt();
        // Meldungen ohne Schlüssel sind danach nicht mehr sicher fremd
        assert!(!c.is_foreign(&msg("Stop", "B", None)));
        // Nur ein SessionStart übernimmt
        assert_eq!(c.feed(&msg("UserPromptSubmit", "B", None)), ConvMatch::Foreign);
        assert_eq!(c.feed(&msg("SessionStart", "B", Some("startup"))), ConvMatch::Switch("B".into()));
        assert!(!c.open);
        assert_eq!(c.feed(&msg("SessionStart", "C", Some("startup"))), ConvMatch::Foreign, "wieder streng");
        // Der Prompt hat getäuscht: A meldet sich weiter und bleibt zugeordnet
        let mut c = ConvBinding::launch(Some("A".into()), false);
        c.feed(&msg("SessionStart", "A", Some("startup")));
        c.shell_prompt();
        assert_eq!(c.feed(&msg("PreToolUse", "A", None)), ConvMatch::Same);
        assert_eq!(c.feed(&msg("SessionStart", "B", Some("startup"))), ConvMatch::Foreign);
        // Nichts zugeordnet (Claude startete nie): nach dem Prompt bindet ein SessionStart, die Start-ID weiterhin auch
        let mut c = ConvBinding::launch(Some("A".into()), false);
        c.shell_prompt();
        assert_eq!(c.feed(&msg("UserPromptSubmit", "A", None)), ConvMatch::Bind("A".into()));
        let mut c = ConvBinding::launch(Some("A".into()), false);
        c.shell_prompt();
        assert_eq!(c.feed(&msg("SessionStart", "B", Some("startup"))), ConvMatch::Bind("B".into()));
        // `--safe-mode` bleibt taub
        let mut c = ConvBinding::launch(Some("A".into()), true);
        c.shell_prompt();
        assert_eq!(c.feed(&msg("SessionStart", "B", Some("startup"))), ConvMatch::Foreign);
        assert!(c.is_foreign(&msg("Stop", "B", None)));
    }

    #[test]
    fn hook_messages_are_bound_to_the_launch() {
        // #260: nur der Schlüssel des laufenden Starts zählt
        assert!(key_matches("abcd", Some("abcd")));
        assert!(!key_matches("abcd", Some("abce")));
        assert!(!key_matches("abcd", Some("abc")));
        assert!(!key_matches("abcd", None), "alte/fremde Meldung ohne Schlüssel");
        assert!(!key_matches("", Some("")), "kein laufender Start");
        let msg = |ev: &str, id: Option<&str>, src: Option<&str>| HookMsg { event: ev.into(), claude_session: id.map(str::to_string), source: src.map(str::to_string), ..HookMsg::default() };
        let bind = |b: &str| ConvBinding { bound: Some(b.into()), ..ConvBinding::default() };
        assert_eq!(ConvBinding::default().feed(&msg("Stop", None, None)), ConvMatch::NoId);
        assert_eq!(ConvBinding::default().feed(&msg("SessionStart", Some("A"), Some("startup"))), ConvMatch::Bind("A".into()));
        assert_eq!(bind("A").feed(&msg("Stop", Some("A"), None)), ConvMatch::Same);
        // Verschachteltes `claude -p` mit geerbter Umgebung: eigene Konversation, wird ignoriert
        assert_eq!(bind("A").feed(&msg("SessionStart", Some("B"), Some("startup"))), ConvMatch::Foreign);
        assert_eq!(bind("A").feed(&msg("UserPromptSubmit", Some("B"), None)), ConvMatch::Foreign);
        assert_eq!(bind("A").feed(&msg("SessionEnd", Some("B"), None)), ConvMatch::Foreign);
        // /clear und /resume wechseln die Konversation
        assert_eq!(bind("A").feed(&msg("SessionStart", Some("C"), Some("clear"))), ConvMatch::Switch("C".into()));
        assert_eq!(bind("A").feed(&msg("SessionStart", Some("D"), Some("resume"))), ConvMatch::Switch("D".into()));
        // `source` und der Schlüssel werden vom Hook-Aufruf weitergereicht
        let raw = json!({"token": "t", "session": 3, "key": "k", "payload": {"hook_event_name": "SessionStart", "source": "clear", "session_id": "C"}}).to_string();
        let m = parse_message(&raw, "t").unwrap();
        assert_eq!((m.key.as_deref(), m.source.as_deref()), (Some("k"), Some("clear")));
    }

    /// Review zu #260: Claude endet und wird im selben Terminal neu gestartet – der neue Claude ordnet sich wieder zu.
    #[test]
    fn a_restarted_claude_in_the_same_shell_binds_again() {
        let msg = |ev: &str, id: &str, src: Option<&str>| HookMsg { event: ev.into(), claude_session: Some(id.into()), source: src.map(str::to_string), ..HookMsg::default() };
        let mut c = ConvBinding::launch(Some("A".into()), false);
        assert_eq!(c.feed(&msg("SessionStart", "A", Some("startup"))), ConvMatch::Bind("A".into()));
        assert_eq!(c.feed(&msg("Stop", "A", None)), ConvMatch::Same);
        // Ein `claude -p` aus der Sitzung heraus bleibt fremd, auch sein Ende löst nichts
        assert_eq!(c.feed(&msg("SessionStart", "N", Some("startup"))), ConvMatch::Foreign);
        assert_eq!(c.feed(&msg("SessionEnd", "N", None)), ConvMatch::Foreign);
        assert_eq!(c.bound.as_deref(), Some("A"));
        // Ende der eigenen Konversation: Zuordnung frei
        assert_eq!(c.feed(&msg("SessionEnd", "A", None)), ConvMatch::Same);
        // Ohne eindeutigen Grund (#302): der gestartete Claude könnte weiterlaufen – nur ein Wechsel gehört noch der Sitzung
        assert_eq!((c.bound.as_deref(), c.expect.as_deref(), c.open, c.chain, c.own, c.soft_end), (None, None, false, true, false, true));
        // Vor einem neuen SessionStart zählen fremde Meldungen nicht
        assert_eq!(c.feed(&msg("UserPromptSubmit", "X", None)), ConvMatch::Foreign);
        // `claude` erneut im selben Terminal: neue ID, wird zugeordnet und bleibt es
        assert_eq!(c.feed(&msg("SessionStart", "B", Some("startup"))), ConvMatch::Bind("B".into()));
        assert_eq!(c.feed(&msg("UserPromptSubmit", "B", None)), ConvMatch::Same);
        assert_eq!(c.feed(&msg("SessionStart", "C", Some("startup"))), ConvMatch::Foreign);
        // /clear: SessionEnd der alten, SessionStart der neuen Konversation
        assert_eq!(c.feed(&msg("SessionEnd", "B", None)), ConvMatch::Same);
        assert_eq!(c.feed(&msg("SessionStart", "D", Some("clear"))), ConvMatch::Bind("D".into()));
    }

    /// #302: Ein neuer Start ohne Konversations-ID (nur `claude`): der erste SessionStart (`startup`) des gestarteten
    /// Claude ist die Konversation der Sitzung; `/clear` und `/resume` wechseln sie; ein nach `/exit` von Hand gestarteter
    /// Claude gehört nie dazu, ebenso wenig einer nach dem Prompt der Shell (gestarteter Claude beendet).
    #[test]
    fn a_fresh_launch_without_id_owns_the_first_startup_only() {
        let msg = |ev: &str, id: &str, src: Option<&str>, reason: Option<&str>| HookMsg {
            event: ev.into(),
            claude_session: Some(id.into()),
            source: src.map(str::to_string),
            reason: reason.map(str::to_string),
            ..HookMsg::default()
        };
        let mut c = ConvBinding::launch(None, false);
        assert_eq!((c.expect.as_deref(), c.launched.as_deref(), c.chain), (None, None, true));
        assert_eq!(c.feed(&msg("SessionStart", "A", Some("startup"), None)), ConvMatch::Bind("A".into()));
        assert!(c.own, "erster SessionStart des gestarteten Claude");
        assert_eq!(c.feed(&msg("SessionStart", "N", Some("startup"), None)), ConvMatch::Foreign, "claude -p, solange A läuft");
        // /clear: neue eigene Konversation
        assert_eq!(c.feed(&msg("SessionEnd", "A", None, Some("clear"))), ConvMatch::Same);
        assert_eq!(c.feed(&msg("SessionStart", "C", Some("clear"), None)), ConvMatch::Bind("C".into()));
        assert!(c.own);
        // /resume (SessionEnd mit Grund `other`/`resume` oder ohne): die fortgesetzte gehört der Sitzung
        assert_eq!(c.feed(&msg("SessionEnd", "C", None, Some("resume"))), ConvMatch::Same);
        assert_eq!(c.feed(&msg("SessionStart", "D", Some("resume"), None)), ConvMatch::Bind("D".into()));
        assert!(c.own);
        // /exit: Kette beendet – ein danach von Hand gestarteter Claude (auch `claude --resume X`) gehört nicht dazu
        assert_eq!(c.feed(&msg("SessionEnd", "D", None, Some("prompt_input_exit"))), ConvMatch::Same);
        assert!(!c.chain);
        assert_eq!(c.feed(&msg("SessionStart", "H", Some("startup"), None)), ConvMatch::Bind("H".into()));
        assert!(!c.own, "von Hand gestartet");
        let mut c = ConvBinding::launch(None, false);
        c.feed(&msg("SessionStart", "A", Some("startup"), None));
        c.feed(&msg("SessionEnd", "A", None, Some("logout")));
        assert_eq!(c.feed(&msg("SessionStart", "X", Some("resume"), None)), ConvMatch::Bind("X".into()));
        assert!(!c.own);
        // Gestarteter Claude kam nie (Prompt der Shell): ein danach gestarteter gehört nicht dazu
        let mut c = ConvBinding::launch(None, false);
        c.shell_prompt();
        assert_eq!(c.feed(&msg("SessionStart", "B", Some("startup"), None)), ConvMatch::Bind("B".into()));
        assert!(!c.own);
        // Ein neu gestarteter Claude nach einem nicht eindeutigen Ende (`startup` nach `other`) nie
        let mut c = ConvBinding::launch(None, false);
        c.feed(&msg("SessionStart", "A", Some("startup"), None));
        c.feed(&msg("SessionEnd", "A", None, Some("other")));
        assert_eq!(c.feed(&msg("SessionStart", "B", Some("startup"), None)), ConvMatch::Bind("B".into()));
        assert!(!c.own);
    }

    /// Review zu #260: Meldungen ohne Schlüssel (globale Hooks einer älteren paneldeck.exe) zählen nur für den Status.
    #[test]
    fn keyless_messages_only_count_for_the_status() {
        let msg = |key: Option<&str>, id: Option<&str>| HookMsg { event: "Stop".into(), key: key.map(str::to_string), claude_session: id.map(str::to_string), ..HookMsg::default() };
        let c = ConvBinding::launch(Some("A".into()), false);
        assert_eq!(admit("k", false, &c, &msg(Some("k"), Some("A"))), Admit::Keyed);
        assert_eq!(admit("k", false, &c, &msg(Some("x"), Some("A"))), Admit::Drop, "falscher Schlüssel");
        assert_eq!(admit("k", false, &c, &msg(None, Some("A"))), Admit::StatusOnly);
        assert_eq!(admit("k", false, &c, &msg(None, None)), Admit::StatusOnly);
        // Fremde Konversation, schon eine Meldung mit Schlüssel, kein laufender Start, Hooks abgeschaltet: verwerfen
        assert_eq!(admit("k", false, &c, &msg(None, Some("B"))), Admit::Drop);
        assert_eq!(admit("k", true, &c, &msg(None, Some("A"))), Admit::Drop);
        assert_eq!(admit("", false, &c, &msg(None, Some("A"))), Admit::Drop);
        assert_eq!(admit("k", false, &ConvBinding::launch(None, true), &msg(None, Some("A"))), Admit::Drop);
        // Ohne bekannte Konversation (`--continue`): Status ja – zugeordnet wird dabei nichts
        let mut open = ConvBinding::launch(None, false);
        assert_eq!(admit("k", false, &open, &msg(None, Some("Z"))), Admit::StatusOnly);
        assert_eq!(open.bound, None);
        // Eine Meldung mit Schlüssel ordnet weiter normal zu
        assert_eq!(open.feed(&HookMsg { event: "SessionStart".into(), claude_session: Some("Z".into()), ..HookMsg::default() }), ConvMatch::Bind("Z".into()));
    }

    /// Review zu #260: nur die beim Start übergebene ID wird zugeordnet; mit `--safe-mode` nie eine aus den Hooks.
    #[test]
    fn only_the_launch_id_binds_and_safe_mode_takes_nothing() {
        let msg = |ev: &str, id: &str, src: Option<&str>| HookMsg { event: ev.into(), claude_session: Some(id.into()), source: src.map(str::to_string), ..HookMsg::default() };
        // `--resume A`: ein `claude -p` (B), dessen Meldung zuerst ankommt, wird nicht zur Konversation der Sitzung
        let mut c = ConvBinding::launch(Some("A".into()), false);
        assert_eq!(c.feed(&msg("SessionStart", "B", Some("startup"))), ConvMatch::Foreign);
        assert_eq!(c.feed(&msg("UserPromptSubmit", "B", None)), ConvMatch::Foreign);
        assert_eq!(c.feed(&msg("UserPromptSubmit", "A", None)), ConvMatch::Bind("A".into()), "auch ohne SessionStart");
        // `--continue` (keine ID bekannt): nur SessionStart ordnet zu
        let mut c = ConvBinding::launch(None, false);
        assert_eq!(c.feed(&msg("UserPromptSubmit", "B", None)), ConvMatch::Foreign);
        assert_eq!(c.feed(&msg("SessionStart", "C", Some("resume"))), ConvMatch::Bind("C".into()));
        assert!(c.own);
        // `--safe-mode`: der Claude der Sitzung meldet nichts; was kommt, stammt von anderen Prozessen
        let mut c = ConvBinding::launch(Some("A".into()), true);
        for m in [msg("SessionStart", "B", Some("startup")), msg("SessionStart", "A", Some("startup")), msg("Stop", "B", None)] {
            assert_eq!(c.feed(&m), ConvMatch::Foreign);
            assert!(c.is_foreign(&m));
        }
        assert_eq!(c.bound, None);
        // Ohne Zustandsänderung (Meldungen ohne Schlüssel): fremd nur bei bekannter, abweichender Konversation
        let c = ConvBinding::launch(Some("A".into()), false);
        assert!(c.is_foreign(&msg("Stop", "B", None)) && !c.is_foreign(&msg("Stop", "A", None)));
        assert!(!ConvBinding::default().is_foreign(&msg("Stop", "B", None)));
        assert!(!c.is_foreign(&HookMsg { event: "Stop".into(), ..HookMsg::default() }));
    }

    #[test]
    fn global_install_keeps_foreign_hooks() {
        let dir = std::env::temp_dir().join(format!("hubtest-{}", random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("settings.json");
        std::fs::write(
            &f,
            r#"{"model":"opus","hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo fremd"}]}]}}"#,
        )
        .unwrap();
        let exe = Path::new("C:\\Tools\\paneldeck.exe");
        install_global(&f, exe).unwrap();
        install_global(&f, exe).unwrap(); // idempotent
        assert!(global_installed(&f));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(v["model"], "opus");
        uninstall_global(&f).unwrap();
        assert!(!global_installed(&f));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert!(v["hooks"].get("PreToolUse").is_none());
    }

    /// Review zu #260: globale Hooks einer anderen paneldeck.exe (ohne Schlüssel) werden erkannt – nur lesend.
    #[cfg(windows)] // Windows-Pfade (Linux/macOS: `unix_hook_command_is_shell_safe`)
    #[test]
    fn global_hooks_of_another_exe_are_detected() {
        let dir = std::env::temp_dir().join(format!("hubtest-{}", random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("settings.json");
        let exe = Path::new("C:\\Tools\\Paneldeck\\paneldeck.exe");
        assert_eq!(global_foreign_exe(&f, exe), None, "keine Datei");
        install_global(&f, exe).unwrap();
        assert_eq!(global_foreign_exe(&f, exe), None);
        // Groß-/Kleinschreibung und Trenner zählen unter Windows nicht
        assert_eq!(global_foreign_exe(&f, Path::new("c:/tools/paneldeck/PANELDECK.EXE")), None);
        let before = std::fs::read(&f).unwrap();
        assert_eq!(global_foreign_exe(&f, Path::new("D:\\Neu\\paneldeck.exe")).as_deref(), Some("C:/Tools/Paneldeck/paneldeck.exe"));
        assert_eq!(std::fs::read(&f).unwrap(), before, "nur lesen");
        // Neu eintragen behebt es
        install_global(&f, Path::new("D:\\Neu\\paneldeck.exe")).unwrap();
        assert_eq!(global_foreign_exe(&f, Path::new("D:\\Neu\\paneldeck.exe")), None);
        // Fremde Hooks ohne Paneldeck zählen nicht
        std::fs::write(&f, r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo fremd"}]}]}}"#).unwrap();
        assert_eq!(global_foreign_exe(&f, exe), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Linux/macOS (#149): the hook command is safe for `/bin/sh -c`, whatever the path contains.
    #[cfg(unix)]
    #[test]
    fn unix_hook_command_is_shell_safe() {
        let c = hook_command(Path::new("/home/a b/Apps/Paneldeck-2.5.0-x86_64.AppImage"));
        assert_eq!(c, "'/home/a b/Apps/Paneldeck-2.5.0-x86_64.AppImage' --hook");
        let odd = hook_command(Path::new("/tmp/it's $HOME `x`/paneldeck"));
        assert_eq!(odd, "'/tmp/it'\\''s $HOME `x`/paneldeck' --hook");
        // what sh makes of it: exactly the path and --hook
        let out = std::process::Command::new("sh").args(["-c", &odd.replace(" --hook", " ; :").replacen('\'', "printf %s '", 1)]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "/tmp/it's $HOME `x`/paneldeck");
        // a stored command of another copy is recognised (single quotes)
        let d = std::env::temp_dir().join(format!("pd-hookq-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("settings.json");
        let mut v = json!({});
        v["hooks"] = hooks_value("'/opt/old/paneldeck' --hook");
        std::fs::write(&f, v.to_string()).unwrap();
        let foreign = global_foreign_exe(&f, Path::new("/usr/bin/paneldeck"));
        assert_eq!(foreign.as_deref(), Some("/opt/old/paneldeck"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ipc_roundtrip() {
        let ctx = egui::Context::default();
        let srv = HookServer::start(&ctx).unwrap();
        let dir = std::env::temp_dir().join(format!("ipc-{}", random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        write_ipc_file(&dir, srv.port, &srv.ipc_token);
        // Der Hook-Token (steht in Terminal-Umgebungen) darf keine Befehle auslösen.
        write_ipc_file(&dir, srv.port, &srv.token);
        assert!(!forward_to_running(&dir, &IpcCmd::Show));
        write_ipc_file(&dir, srv.port, &srv.ipc_token);
        assert!(forward_to_running(&dir, &IpcCmd::Open { path: "C:\\x".into(), claude: true, origin: Some(crate::platform::process::PeerChain { chain: vec![1], orphan: true, job: Some(9) }) }));
        // Der Hub ermittelt den Absender selbst (hier: dieser Testprozess), eine Angabe im Befehl zählt nicht.
        match srv.cmd_rx.recv_timeout(Duration::from_secs(2)).unwrap() {
            IpcCmd::Open { path, claude, origin } => {
                assert_eq!((path.as_str(), claude), ("C:\\x", true));
                // Absender über die TCP-Tabelle bzw. /proc/net/tcp, libproc (`platform::process::resolve_peer`)
                assert_eq!(origin.as_ref().and_then(|o| o.chain.first()), Some(&std::process::id()));
                let origin = origin.unwrap();
                assert!(!origin.orphan);
                assert_eq!(origin.job, None, "die Job-Angabe des Clients zählt nicht; der Testprozess liegt in keinem Sitzungs-Job");
            }
            other => panic!("{other:?}"),
        }
        // `--edit` (#54) kommt als eigener Befehl an.
        assert!(forward_to_running(&dir, &IpcCmd::Edit { path: "C:\\x\\a.txt".into(), origin: None }));
        assert_eq!(srv.cmd_rx.recv_timeout(Duration::from_secs(2)).unwrap(), IpcCmd::Edit { path: "C:\\x\\a.txt".into(), origin: None });
        assert_eq!(parse_cmd(r#"{"token":"t","cmd":"edit","path":"C:\\y"}"#, "t"), Some(IpcCmd::Edit { path: "C:\\y".into(), origin: None }));
        // #392: ein Linux-Pfad bekommt den Absender (für die Distribution seiner Sitzung)
        assert!(forward_to_running(&dir, &IpcCmd::Edit { path: "/home/u/a.txt".into(), origin: None }));
        match srv.cmd_rx.recv_timeout(Duration::from_secs(2)).unwrap() {
            IpcCmd::Edit { path, origin } => assert!(path == "/home/u/a.txt" && origin.is_some()),
            other => panic!("{other:?}"),
        }
        assert_eq!(parse_cmd(r#"{"token":"t","cmd":"edit"}"#, "t"), None, "ohne Pfad");
        // Kontextmenü (#525): Aktion und Pfade; unbekannte Aktion oder keine Pfade = nichts
        let call = crate::ctxmenu::Call::parse("terminal:3").unwrap();
        assert!(forward_to_running(&dir, &IpcCmd::Ctx { call: call.clone(), paths: vec!["C:\\a".into(), "C:\\b".into()], origin: None }));
        match srv.cmd_rx.recv_timeout(Duration::from_secs(2)).unwrap() {
            IpcCmd::Ctx { call: c, paths, .. } => assert!(c == call && paths == ["C:\\a", "C:\\b"]),
            other => panic!("{other:?}"),
        }
        assert_eq!(parse_cmd(r#"{"token":"t","cmd":"ctx","action":"rm","paths":["x"]}"#, "t"), None);
        assert_eq!(parse_cmd(r#"{"token":"t","cmd":"ctx","action":"open","paths":[]}"#, "t"), None);
        assert_eq!(parse_cmd(r#"{"token":"x","cmd":"ctx","action":"open","paths":["a"]}"#, "t"), None);
        assert_eq!(parse_cmd(r#"{"token":"u","cmd":"edit","path":"C:\\y"}"#, "t"), None, "falscher Token");
        // veraltete Datei (falscher Port) → keine Bestätigung
        write_ipc_file(&dir, 1, "x");
        assert!(!forward_to_running(&dir, &IpcCmd::Show));
    }

    /// Linux/macOS (#149/#150, Blocker): Ein Absender, den der Hub nicht bestimmen kann, wird abgewiesen („fail closed“).
    /// Hier schließt der Client seinen Socket, bevor der Hub ihn prüft (Anfrage gesendet, Verbindung zu) – dann hält kein
    /// Prozess den Socket mehr: `--open` öffnet nichts.
    #[cfg(unix)]
    #[test]
    fn unknown_open_caller_is_refused() {
        let ctx = egui::Context::default();
        let srv = HookServer::start(&ctx).unwrap();
        let body = json!({"token": srv.ipc_token, "cmd": "open", "path": "/tmp", "claude": false}).to_string();
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, srv.port)).unwrap();
        c.write_all(body.as_bytes()).unwrap();
        drop(c);
        assert!(srv.cmd_rx.recv_timeout(Duration::from_millis(1500)).is_err(), "unattributable caller must not open anything");
        // Gegenprobe: derselbe Befehl mit offenem Socket kommt an, mit dem Testprozess als Absender.
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, srv.port)).unwrap();
        c.write_all(body.as_bytes()).unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        match srv.cmd_rx.recv_timeout(Duration::from_secs(3)).unwrap() {
            IpcCmd::Open { origin, .. } => assert_eq!(origin.and_then(|o| o.chain.first().copied()), Some(std::process::id())),
            other => panic!("{other:?}"),
        }
        let mut reply = String::new();
        let _ = c.read_to_string(&mut reply);
        assert_eq!(reply, "ok");
    }

    /// Security-Review 3.11.0, M1: `--ctx` ohne ermittelbaren Absender wird abgewiesen wie `--open` (sonst entstünde über
    /// das Kontextmenü eine Sitzung ohne die Agenten-Kette des Absenders); `--edit` und `show` nie.
    #[test]
    fn ctx_without_known_caller_is_refused() {
        use crate::platform::process::PeerChain;
        let call = crate::ctxmenu::Call::parse("claude").unwrap();
        let mut ctx = IpcCmd::Ctx { call, paths: vec!["C:\\x".into()], origin: None };
        assert!(!attach_origin(&mut ctx, || None), "Ctx ohne Absender");
        let mut open = IpcCmd::Open { path: "C:\\x".into(), claude: true, origin: None };
        assert!(!attach_origin(&mut open, || None), "Open ohne Absender");
        let peer = PeerChain { chain: vec![7, 1], orphan: false, job: Some(3) };
        assert!(attach_origin(&mut ctx, || Some(peer.clone())));
        assert!(matches!(&ctx, IpcCmd::Ctx { origin: Some(p), .. } if *p == peer));
        let mut edit = IpcCmd::Edit { path: "C:\\x\\a.txt".into(), origin: None };
        assert!(attach_origin(&mut edit, || panic!("Windows-Pfad: Absender wird nicht gebraucht")));
        let mut edit = IpcCmd::Edit { path: "/home/u/a.txt".into(), origin: None };
        assert!(attach_origin(&mut edit, || None), "Edit wird nie abgewiesen");
        assert!(attach_origin(&mut IpcCmd::Show, || None));
    }

    /// Wie [`unknown_open_caller_is_refused`] für `--ctx` (Security-Review 3.11.0, M1): über den echten Server.
    #[cfg(unix)]
    #[test]
    fn unknown_ctx_caller_is_refused() {
        let ctx = egui::Context::default();
        let srv = HookServer::start(&ctx).unwrap();
        let body = json!({"token": srv.ipc_token, "cmd": "ctx", "action": "claude", "paths": ["/tmp"]}).to_string();
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, srv.port)).unwrap();
        c.write_all(body.as_bytes()).unwrap();
        drop(c);
        assert!(srv.cmd_rx.recv_timeout(Duration::from_millis(1500)).is_err(), "unattributable caller must not reach the context menu");
    }

    /// Anfrage über eine eigene Verbindung schicken; sie bleibt offen.
    fn raw_mcp(port: u16, body: Value) -> TcpStream {
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        c.write_all(body.to_string().as_bytes()).unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        c
    }

    fn raw_reply(mut c: TcpStream) -> Value {
        let mut s = String::new();
        c.read_to_string(&mut s).unwrap();
        serde_json::from_str(&s).unwrap_or(Value::Null)
    }

    /// Ausdrückliche Abbruch-Nachricht (#570) gegen den echten Server. Teil von [`mcp_access_checks`] (globale Stufe).
    fn explicit_cancel_checks(srv: &HookServer) {
        use std::sync::atomic::Ordering;
        let (key, key2) = (random_hex(), random_hex());
        let call = |key: Option<&str>| raw_mcp(srv.port, json!({"token": srv.ipc_token, "cmd": "mcp", "tool": "list_sessions", "args": {}, "request_id": "same-1", "cancel_key": key}));
        let cancel = |token: &str, key: &str| raw_reply(raw_mcp(srv.port, json!({"token": token, "cmd": "mcp", "tool": "_cancel", "cancel_key": key})));
        let next = || srv.mcp_rx.recv_timeout(Duration::from_secs(5)).expect("Aufruf kommt an");
        // Die Verbindung des Aufrufs bleibt offen, nur die Nachricht kommt an. Ein zweiter Aufruf mit gleicher `request_id`
        // bleibt unberührt.
        let c1 = call(Some(&key));
        let job1 = next();
        let c2 = call(Some(&key2));
        let job2 = next();
        // falscher Token, unbekannter und ungültiger Schlüssel treffen nichts
        assert_eq!(cancel(&srv.token, &key)["error"]["code"], "unauthorized");
        assert_eq!(cancel(&srv.ipc_token, "same-1")["ok"], true);
        assert_eq!(cancel(&srv.ipc_token, &random_hex())["ok"], true);
        assert!(!job1.cancel.load(Ordering::SeqCst) && !job2.cancel.load(Ordering::SeqCst));
        assert_eq!(cancel(&srv.ipc_token, &key)["ok"], true);
        assert!(job1.cancel.load(Ordering::SeqCst), "nur die Nachricht, ohne Warten auf ein Lebenszeichen");
        // Antwortet die UI-Schleife nicht, gibt die nächste Scheibe den Platz frei: Der Hub beendet die Verbindung.
        assert_eq!(raw_reply(c1), Value::Null);
        // doppelt und nach dem Ende: unschädlich
        assert_eq!(cancel(&srv.ipc_token, &key)["ok"], true);
        assert!(!job2.cancel.load(Ordering::SeqCst));
        job2.reply.send(Ok(json!({"sessions": []}))).unwrap();
        assert_eq!(raw_reply(c2)["ok"], true);
        // Die Nachricht überholt ihren Aufruf: Er kommt schon abgebrochen in der UI-Schleife an. Auch bei Stufe „Aus“.
        let key3 = random_hex();
        let level = crate::mcp::LEVEL.swap(0, Ordering::Relaxed);
        assert_eq!(cancel(&srv.ipc_token, &key3)["ok"], true);
        crate::mcp::LEVEL.store(level, Ordering::Relaxed);
        let c3 = call(Some(&key3));
        let job3 = next();
        assert!(job3.cancel.load(Ordering::SeqCst));
        job3.reply.send(Err(crate::mcp::errors::er("cancelled", "cancelled", "x"))).unwrap();
        assert_eq!(raw_reply(c3)["error"]["code"], "cancelled");
        // Brücke vor 3.13.0 (kein Schlüssel, schließt nur die Verbindung): weiter am Lebenszeichen erkannt.
        let c4 = call(None);
        let job4 = next();
        drop(c4);
        let t0 = std::time::Instant::now();
        while !job4.cancel.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(29) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(job4.cancel.load(Ordering::SeqCst), "Rückfall über das Lebenszeichen");
    }

    /// Hub vor 3.13.0 (#570): Er kennt `_cancel` nicht und antwortet mit einem Fehler. Die Brücke liefert trotzdem
    /// `cancelled`, schickt Schlüssel und Nachricht genau einmal und schließt die Verbindung des Aufrufs.
    #[test]
    fn explicit_cancel_with_an_older_hub() {
        for level in [crate::mcp::McpLevel::Off, crate::mcp::McpLevel::Control] {
            assert!(crate::mcp::check_access(crate::callcancel::TOOL, level, true).is_err(), "kein öffentliches Werkzeug");
        }
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let dir = std::env::temp_dir().join(format!("mcp-{}", random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        write_ipc_file(&dir, l.local_addr().unwrap().port(), "tok");
        let ctl = std::sync::Arc::new(CallCtl::default());
        let call = std::thread::spawn({
            let (dir, ctl) = (dir.clone(), ctl.clone());
            move || call_mcp_hub(&dir, "list_sessions", &json!({}), None, None, Some("c-1"), Some(&ctl))
        });
        let take = || {
            let (mut s, _) = l.accept().unwrap();
            let mut b = String::new();
            s.read_to_string(&mut b).unwrap();
            (s, serde_json::from_str::<Value>(&b).unwrap())
        };
        let (mut s1, req) = take();
        let sent = ctl.cancel().unwrap();
        let (mut s2, msg) = take();
        assert_eq!((&msg["token"], &msg["tool"], &msg["cancel_key"]), (&json!("tok"), &json!("_cancel"), &req["cancel_key"]));
        assert!(crate::callcancel::valid_key(msg["cancel_key"].as_str().unwrap()));
        s2.write_all(mcp_err("not_found", "x").to_string().as_bytes()).unwrap();
        drop(s2);
        sent.join().unwrap();
        // Lebenszeichen, falls `shutdown` das wartende Lesen nicht geweckt hat
        for _ in 0..20 {
            if call.is_finished() || s1.write_all(b" ").is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(call.join().unwrap().result.unwrap_err().0, "cancelled");
        l.set_nonblocking(true).unwrap();
        assert!(l.accept().is_err(), "nur eine Nachricht");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Wirkt `shutdown` nicht (#570), endet das Lesen trotzdem beim nächsten Lebenszeichen, obwohl die Verbindung offen ist.
    #[test]
    fn explicit_cancel_ends_the_read_on_an_open_connection() {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let (mut s, _) = l.accept().unwrap();
        let ctl = std::sync::Arc::new(CallCtl::default());
        let h = std::thread::spawn({
            let ctl = ctl.clone();
            move || (read_reply(&c, Some(&ctl)).map_err(|e| e.to_string()), c)
        });
        s.write_all(b" ").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(!h.is_finished(), "ohne Abbruch wird weiter gelesen");
        assert!(ctl.cancel().is_none(), "keine Verbindung gemerkt, `shutdown` entfällt");
        s.write_all(b" ").unwrap();
        let (r, _c) = h.join().unwrap();
        assert_eq!(r.unwrap().trim(), "");
    }

    /// Zugriffsprüfung der Agenten-Schnittstelle im Hub (ohne UI): Token, Stufe, unbekanntes Werkzeug.
    /// Berührt die globale Stufe (`mcp::LEVEL`) – deshalb nur dieser eine Test.
    #[test]
    fn mcp_access_checks() {
        use crate::mcp::{McpLevel, EXPERT, LEVEL};
        use std::sync::atomic::Ordering;
        let ctx = egui::Context::default();
        let srv = HookServer::start(&ctx).unwrap();
        let dir = std::env::temp_dir().join(format!("mcp-{}", random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        write_ipc_file(&dir, srv.port, &srv.ipc_token);
        let code = |r: Result<Value, (String, String)>| r.err().map(|e| e.0).unwrap_or_default();
        // Standardsprache ist Englisch: die lesbaren Fehlermeldungen enthalten keine deutschen Zeichen.
        let msg = |r: Result<Value, (String, String)>| r.err().map(|e| e.1).unwrap_or_default();
        let english = |m: String| {
            assert!(!m.is_empty() && !m.chars().any(|c| "äöüÄÖÜß„".contains(c)), "not English: {m}");
        };
        // Stufe „Aus“: Stufenabfrage geht (für tools/list), alles andere nicht.
        LEVEL.store(McpLevel::Off.as_u8(), Ordering::Relaxed);
        assert_eq!(call_mcp(&dir, "_level", &json!({}), None, None).unwrap()["level"], 0);
        assert_eq!(code(call_mcp(&dir, "list_sessions", &json!({}), None, None)), "mcp_disabled");
        assert_eq!(code(call_mcp(&dir, "send_text", &json!({"session": 1, "text": "x"}), None, None)), "mcp_disabled");
        english(msg(call_mcp(&dir, "send_text", &json!({"session": 1, "text": "x"}), None, None)));
        // #460: Grund reist als eigenes Feld und kommt als Markierung an; die Antwort trägt die Start-Kennung des Hubs.
        let reason = |r: Result<Value, (String, String)>| r.err().and_then(|e| crate::mcp::errors::split(&e.1).0.map(str::to_string));
        assert_eq!(reason(call_mcp(&dir, "list_sessions", &json!({}), None, None)).as_deref(), Some("interface_off"));
        let hr = call_mcp_hub(&dir, "list_sessions", &json!({}), None, None, None, None);
        let (bid, btime) = hr.boot.clone().expect("boot vom Hub");
        assert!(bid.len() == 8 && bid.bytes().all(|b| b.is_ascii_hexdigit()) && btime.contains('T'), "{bid} {btime}");
        assert_eq!(bid, crate::mcp::hub_boot().id);
        // arguments kein Objekt: bei Aus weiter mcp_disabled (#460, Detail 15)
        assert_eq!(code(call_mcp(&dir, "list_sessions", &json!(5), None, None)), "mcp_disabled");
        // „Nur lesen“: Steuer-Werkzeuge sind verboten, unbekannte gibt es nicht.
        LEVEL.store(McpLevel::Read.as_u8(), Ordering::Relaxed);
        assert_eq!(call_mcp(&dir, "_level", &json!({}), None, None).unwrap()["level"], 1);
        assert_eq!(code(call_mcp(&dir, "run_command", &json!({"session": 1, "command": "dir"}), None, None)), "forbidden");
        assert_eq!(code(call_mcp(&dir, "close_session", &json!({"session": 1}), None, None)), "forbidden");
        assert_eq!(code(call_mcp(&dir, "gibt_es_nicht", &json!({}), None, None)), "not_found");
        assert_eq!(reason(call_mcp(&dir, "gibt_es_nicht", &json!({}), None, None)).as_deref(), Some("unknown_tool"));
        assert_eq!(reason(call_mcp(&dir, "run_command", &json!({"session": 1, "command": "dir"}), None, None)).as_deref(), Some("level"));
        // #460, Detail 15: arguments kein Objekt → bad_args/arguments_not_object, ohne die UI-Schleife zu erreichen
        let e = call_mcp(&dir, "list_sessions", &json!([1]), None, None).unwrap_err();
        assert_eq!((e.0.as_str(), crate::mcp::errors::split(&e.1).0), ("bad_args", Some("arguments_not_object")));
        assert!(srv.mcp_rx.try_recv().is_err());
        english(msg(call_mcp(&dir, "gibt_es_nicht", &json!({}), None, None)));
        english(msg(call_mcp(&dir, "run_command", &json!({"session": 1, "command": "dir"}), None, None)));
        // Modus: Ticket-Werkzeuge gibt es nur im Expertenmodus, das Schreiben der Todo-Liste nur im einfachen Modus.
        LEVEL.store(McpLevel::Control.as_u8(), Ordering::Relaxed);
        EXPERT.store(false, Ordering::Relaxed);
        assert_eq!(call_mcp(&dir, "_level", &json!({}), None, None).unwrap()["expert"], false);
        assert_eq!(code(call_mcp(&dir, "create_ticket", &json!({"project": "PAN", "type": "x", "title": "t"}), None, None)), "wrong_mode");
        english(msg(call_mcp(&dir, "get_ticket", &json!({"ticket": "PAN-1"}), None, None)));
        EXPERT.store(true, Ordering::Relaxed);
        assert_eq!(call_mcp(&dir, "_level", &json!({}), None, None).unwrap()["expert"], true);
        assert_eq!(code(call_mcp(&dir, "add_todo", &json!({"title": "x"}), None, None)), "wrong_mode");
        assert_eq!(code(call_mcp(&dir, "set_todo_done", &json!({"id": 1}), None, None)), "wrong_mode");
        english(msg(call_mcp(&dir, "add_todo", &json!({"title": "x"}), None, None)));
        // die Stufe geht dem Modus vor: „Nur lesen“ meldet forbidden
        LEVEL.store(McpLevel::Read.as_u8(), Ordering::Relaxed);
        assert_eq!(code(call_mcp(&dir, "create_ticket", &json!({}), None, None)), "forbidden");
        EXPERT.store(false, Ordering::Relaxed);
        // Eine Anfrage über der Größengrenze bekommt den Fehler „too_large“ (statt eines abgerissenen Verbindungsaufbaus).
        LEVEL.store(McpLevel::Control.as_u8(), Ordering::Relaxed);
        EXPERT.store(true, Ordering::Relaxed);
        assert_eq!(code(call_mcp(&dir, "add_comment", &json!({"ticket": "PAN-1", "body": "x".repeat(2_000_000)}), None, None)), "too_large");
        // dagegen geht ein Kommentar mit der größten erlaubten Länge aus 4-Byte-Zeichen (20 000 Zeichen = 80 KB) bis in die UI-Schleife
        let big_ok = std::thread::spawn({
            let dir = dir.clone();
            move || call_mcp(&dir, "add_comment", &json!({"ticket": "PAN-1", "body": "😀".repeat(20_000)}), None, None)
        });
        let job = srv.mcp_rx.recv_timeout(Duration::from_secs(3)).expect("80 KB kommen an");
        assert_eq!(job.tool, "add_comment");
        assert_eq!(job.args["body"].as_str().map(|s| s.chars().count()), Some(20_000));
        job.reply.send(Ok(json!({"comment_id": 1}))).unwrap();
        assert_eq!(big_ok.join().unwrap().unwrap()["comment_id"], 1);
        LEVEL.store(McpLevel::Read.as_u8(), Ordering::Relaxed);
        EXPERT.store(false, Ordering::Relaxed);
        // Ein Lese-Werkzeug erreicht die UI-Schleife (hier: ein Test, der sie spielt).
        let reply = std::thread::spawn({
            let dir = dir.clone();
            move || call_mcp(&dir, "list_sessions", &json!({"include_exited": false}), Some(7), Some("k"))
        });
        let job = srv.mcp_rx.recv_timeout(Duration::from_secs(3)).expect("Anfrage kommt in der UI-Schleife an");
        // Absender: der Hub ermittelt den Prozess am anderen Ende selbst (dieser Testprozess).
        assert_eq!((job.tool.as_str(), job.caller, job.caller_key.as_deref()), ("list_sessions", Some(7), Some("k")));
        // Absender über die TCP-Tabelle bzw. /proc/net/tcp, libproc (`platform::process::resolve_peer`)
        assert_eq!(job.peer.chain.first(), Some(&std::process::id()));
        assert!(!job.peer.orphan);
        assert_eq!(job.args["include_exited"], false);
        job.reply.send(Ok(json!({"sessions": []}))).unwrap();
        assert_eq!(reply.join().unwrap().unwrap()["sessions"], json!([]));
        // Linux/macOS (#149/#150, Blocker): nicht zu bestimmender Absender (Socket vor der Prüfung geschlossen) → nichts
        // erreicht die UI-Schleife.
        #[cfg(unix)]
        {
            let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, srv.port)).unwrap();
            c.write_all(json!({"token": srv.ipc_token, "cmd": "mcp", "tool": "list_sessions", "args": {}}).to_string().as_bytes()).unwrap();
            drop(c);
            assert!(srv.mcp_rx.recv_timeout(Duration::from_millis(1500)).is_err(), "unattributable MCP caller must be refused");
        }
        // #460, Detail 16: Schließt die Brücke die Verbindung (`notifications/cancelled`), merkt der Hub es am nächsten
        // Lebenszeichen, setzt `McpJob::cancel` und gibt den Platz frei; die Brücke liefert `cancelled`.
        let ctl = std::sync::Arc::new(CallCtl::default());
        let call = std::thread::spawn({
            let (dir, ctl) = (dir.clone(), ctl.clone());
            move || call_mcp_hub(&dir, "list_sessions", &json!({}), None, None, Some("c-1"), Some(&ctl))
        });
        let job = srv.mcp_rx.recv_timeout(Duration::from_secs(3)).expect("Aufruf kommt an");
        assert!(!job.cancel.load(Ordering::SeqCst));
        ctl.cancel().expect("Abbruch-Nachricht unterwegs").join().unwrap();
        assert!(ctl.cancel().is_none(), "doppelter Abbruch schickt nichts mehr");
        assert_eq!(call.join().unwrap().result.unwrap_err().0, "cancelled");
        // Üblich sind 1–2 s (`HEARTBEAT`); großzügige Frist, weil die Windows-Runner der CI unter Last deutlich länger brauchen.
        let t0 = std::time::Instant::now();
        while !job.cancel.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(job.cancel.load(Ordering::SeqCst), "Hub hat den Abbruch nicht bemerkt");
        drop(job);
        // ein schon abgebrochener Aufruf erreicht den Hub gar nicht erst
        let ctl2 = CallCtl::default();
        assert!(ctl2.cancel().is_none(), "nichts zu melden");
        assert_eq!(call_mcp_hub(&dir, "list_sessions", &json!({}), None, None, None, Some(&ctl2)).result.unwrap_err().0, "cancelled");
        assert!(srv.mcp_rx.recv_timeout(Duration::from_millis(300)).is_err());
        explicit_cancel_checks(&srv);
        // Falscher Token (der Hook-Token aus den Terminal-Umgebungen) wird abgewiesen.
        write_ipc_file(&dir, srv.port, &srv.token);
        assert_eq!(code(call_mcp(&dir, "list_sessions", &json!({}), None, None)), "unauthorized");
        assert!(call_mcp_hub(&dir, "list_sessions", &json!({}), None, None, None, None).boot.is_none(), "ohne Token keine Start-Kennung");
        english(msg(call_mcp(&dir, "list_sessions", &json!({}), None, None)));
        // Hub nicht erreichbar → verständlicher Fehler
        write_ipc_file(&dir, 1, "x");
        assert_eq!(code(call_mcp(&dir, "list_sessions", &json!({}), None, None)), "hub_not_running");
        assert!(call_mcp_hub(&dir, "list_sessions", &json!({}), None, None, None, None).boot.is_none());
        english(msg(call_mcp(&dir, "list_sessions", &json!({}), None, None)));
        LEVEL.store(McpLevel::Off.as_u8(), Ordering::Relaxed);
        EXPERT.store(false, Ordering::Relaxed);
    }
}
