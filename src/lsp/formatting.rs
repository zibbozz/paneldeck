//! Formatieren über den Sprachserver (#397, 3.4.0): welcher Formatierer ein Dokument formatiert (eingebauter JSON/XML-
//! Formatierer oder der Server), die Anfrage und das Warten mit Frist (beim Speichern). Kein egui: die Oberfläche
//! (`app::editor_ui::smart_edit`) und später MCP (`format_file`, `fix_all`) rufen dieselben Funktionen.
//!
//! Entscheidungen zu #397: `format` beim Speichern und Alt+Umschalt+F nehmen den Server, wenn die Datei im Smart-Modus
//! ist und der Server formatiert, sonst den eingebauten Formatierer; JSON/XML bleiben eingebaut, außer die Sprache steht
//! auf „Server“. Mit einer Auswahl `rangeFormatting`. Ein Ergebnis für einen älteren Stand des Dokuments lehnt
//! [`super::client::Client`] ab (`version_mismatch`).

use super::client::{Client, Feature, Reply};
use super::edit::{Refusal, TextEdit};
use super::features::{FeatureKind, FormatOptions};
use super::proto::Span;
use std::time::Duration;

/// Wahl des Formatierers je Sprache (`settings.json` → `editor.smart.formatter`, Sprach-Id → `auto`/`server`/`builtin`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Formatter {
    /// Server, wenn er formatiert – außer für JSON/XML (die bleiben eingebaut).
    #[default]
    Auto,
    /// Immer der Server, wenn er formatiert (auch für JSON/XML).
    Server,
    /// Nie der Server.
    Builtin,
}

impl Formatter {
    pub const ALL: [Formatter; 3] = [Formatter::Auto, Formatter::Server, Formatter::Builtin];

    pub fn id(self) -> &'static str {
        match self {
            Formatter::Auto => "auto",
            Formatter::Server => "server",
            Formatter::Builtin => "builtin",
        }
    }

    pub fn from_id(s: &str) -> Option<Formatter> {
        Formatter::ALL.into_iter().find(|f| f.id().eq_ignore_ascii_case(s.trim()))
    }
}

/// Wer formatiert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    /// Der eingebaute Formatierer (JSON/XML, #381).
    Builtin,
    /// Der Sprachserver.
    Server,
}

impl Engine {
    /// Kennung für Antworten (MCP `format_file`: `engine`; nutzt erst der MCP-Teil von #397).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn id(self) -> &'static str {
        match self {
            Engine::Builtin => "builtin",
            Engine::Server => "server",
        }
    }
}

/// Wer formatiert: `builtin_kind` = der eingebaute Formatierer kann die Datei (JSON/XML), `server_formats` = Datei im
/// Smart-Modus und der Server kann formatieren (bzw. mit Auswahl: einen Bereich formatieren).
pub fn engine(choice: Formatter, builtin_kind: bool, server_formats: bool) -> Engine {
    match choice {
        _ if !server_formats => Engine::Builtin,
        Formatter::Builtin => Engine::Builtin,
        Formatter::Server => Engine::Server,
        Formatter::Auto if builtin_kind => Engine::Builtin,
        Formatter::Auto => Engine::Server,
    }
}

/// Warum der Server nicht formatiert hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormatError {
    /// Server kann es nicht, läuft nicht oder das Dokument ist dort nicht offen.
    Unsupported,
    /// Keine Antwort innerhalb der Frist (die Anfrage wurde abgebrochen).
    Timeout,
    /// Fehler des Servers (Meldung des Servers, nicht vertrauenswürdig).
    Failed(String),
    /// Antwort abgelehnt (Dokument inzwischen geändert, Bereiche ungültig …).
    Refused(Refusal),
}

impl FormatError {
    /// Stabiler Code (Oberfläche, später MCP).
    pub fn code(&self) -> &'static str {
        match self {
            FormatError::Unsupported => "not_supported",
            FormatError::Timeout => "timeout",
            FormatError::Failed(_) => "server_error",
            FormatError::Refused(r) => r.code(),
        }
    }
}

/// Kann der Server dieses Dokument (mit `range`: einen Bereich) formatieren?
pub fn supported(c: &Client, range: bool) -> bool {
    c.supports(if range { FeatureKind::RangeFormatting } else { FeatureKind::Formatting })
}

/// Formatieren anfragen (ganzes Dokument bzw. `range`); die Antwort kommt als [`Reply::Feature`] mit
/// [`Feature::Formatting`] und diesem `ticket` (auswerten mit [`result_of`]).
pub fn request(c: &mut Client, uri: &str, range: Option<Span>, opts: &FormatOptions, ticket: u64) -> bool {
    match range {
        Some(r) => c.format_range(uri, r, opts, ticket),
        None => c.format(uri, opts, ticket),
    }
}

/// Antwort einer Formatier-Anfrage auswerten: Änderungen (geprüft, in der Reihenfolge zum Anwenden, Positionen in der
/// Kodierung des Servers) oder warum nicht.
pub fn result_of(r: &Reply) -> Result<Vec<TextEdit>, FormatError> {
    match r {
        Reply::Feature { result: Feature::Formatting(Ok(e)), .. } => Ok(e.clone()),
        Reply::Feature { result: Feature::Formatting(Err(why)), .. } => Err(FormatError::Refused(why.clone())),
        Reply::Failed { message, .. } if message == "timeout" => Err(FormatError::Timeout),
        Reply::Failed { message, .. } => Err(FormatError::Failed(message.chars().take(500).collect())),
        _ => Err(FormatError::Failed("unexpected reply".into())),
    }
}

/// Formatieren und auf die Antwort warten (höchstens `timeout`, danach abgebrochen: [`FormatError::Timeout`]). Für den
/// Aufrufer ohne Oberfläche (Speichern, MCP): Das Dokument muss beim Server offen und auf dem Stand des Editors sein.
pub fn format_blocking(c: &mut Client, uri: &str, range: Option<Span>, opts: &FormatOptions, ticket: u64, timeout: Duration) -> Result<Vec<TextEdit>, FormatError> {
    if !supported(c, range.is_some()) || !request(c, uri, range, opts, ticket) {
        return Err(FormatError::Unsupported);
    }
    match c.wait_reply(ticket, timeout) {
        Some(r) => result_of(&r),
        None => Err(FormatError::Timeout),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_and_xml_stay_builtin_unless_the_language_says_server() {
        assert_eq!(engine(Formatter::Auto, false, true), Engine::Server, "Rust, Python … im Smart-Modus");
        assert_eq!(engine(Formatter::Auto, true, true), Engine::Builtin, "JSON/XML bleiben eingebaut");
        assert_eq!(engine(Formatter::Server, true, true), Engine::Server, "Sprache steht auf „Server“");
        assert_eq!(engine(Formatter::Builtin, false, true), Engine::Builtin);
        for f in Formatter::ALL {
            assert_eq!(engine(f, false, false), Engine::Builtin, "ohne formatierenden Server immer eingebaut");
            assert_eq!(Formatter::from_id(f.id()), Some(f));
        }
        assert_eq!(Formatter::from_id(" SERVER "), Some(Formatter::Server));
        assert_eq!(Formatter::from_id("prettier"), None);
        assert_eq!((Engine::Server.id(), Engine::Builtin.id()), ("server", "builtin"));
        assert_eq!(FormatError::Refused(Refusal::VersionMismatch { expected: Some(1), current: Some(2) }).code(), "version_mismatch");
    }

    #[test]
    fn replies_map_to_edits_or_reasons() {
        let f = |result| Reply::Feature { ticket: 1, kind: FeatureKind::Formatting, uri: String::new(), version: 1, result };
        assert_eq!(result_of(&f(Feature::Formatting(Ok(vec![])))), Ok(vec![]));
        assert_eq!(result_of(&f(Feature::Formatting(Err(Refusal::Overlap)))), Err(FormatError::Refused(Refusal::Overlap)));
        assert_eq!(result_of(&Reply::Failed { ticket: 1, message: "timeout".into() }), Err(FormatError::Timeout));
        assert_eq!(result_of(&Reply::Failed { ticket: 1, message: "boom".into() }), Err(FormatError::Failed("boom".into())));
    }
}
