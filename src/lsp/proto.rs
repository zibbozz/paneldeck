//! Protokoll des Language Server Protocol (#367, 3.3.0): Rahmen (`Content-Length`), JSON-RPC-Nachrichten und die
//! wenigen LSP-Typen, die der Smart-Modus braucht (Initialisieren, Dokumente, Vervollständigen, Diagnosen) – schlank auf
//! `serde_json`, ohne eigene Crate. Positionen zählen wie in LSP 3.17 in UTF-16-Einheiten, sofern der Server nichts
//! anderes aushandelt (`positionEncoding`).

use serde_json::{json, Value};
use std::io::{BufRead, Write};

/// Größte Nachricht, die gelesen wird (Grenze aus dem Issue, einstellbar über [`super::Limits`]).
pub const DEFAULT_MAX_MESSAGE: usize = 64 * 1024 * 1024;

/// Fehler beim Lesen einer Nachricht.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    /// Ende des Datenstroms (Server beendet).
    Eof,
    /// Kopf ohne gültige Länge oder Inhalt kein JSON.
    Malformed(String),
    /// Nachricht größer als erlaubt.
    TooLarge(usize),
    Io(String),
}

/// Eine Nachricht mit Rahmen schreiben.
pub fn write_message(w: &mut dyn Write, msg: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

/// Eine Nachricht lesen (Kopfzeilen bis zur Leerzeile, dann genau `Content-Length` Bytes).
pub fn read_message(r: &mut dyn BufRead, max: usize) -> Result<Value, ReadError> {
    let mut len: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        // Kopfzeile höchstens 4096 Bytes: nie unbegrenzt lesen.
        let n = std::io::Read::take(&mut *r, 4097).read_line(&mut line).map_err(|e| ReadError::Io(e.to_string()))?;
        if n == 0 {
            return Err(ReadError::Eof);
        }
        if line.len() > 4096 {
            return Err(ReadError::Malformed("header line too long".into()));
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            if len.is_some() {
                break;
            }
            continue;
        }
        if let Some((k, v)) = l.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            len = Some(v.trim().parse().map_err(|_| ReadError::Malformed(format!("bad length {v:?}")))?);
        }
    }
    let len = len.unwrap_or(0);
    if len > max {
        return Err(ReadError::TooLarge(len));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).map_err(|e| if e.kind() == std::io::ErrorKind::UnexpectedEof { ReadError::Eof } else { ReadError::Io(e.to_string()) })?;
    serde_json::from_slice(&buf).map_err(|e| ReadError::Malformed(e.to_string()))
}

/// Art einer eingehenden Nachricht.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    /// Antwort auf eine eigene Anfrage.
    Response { id: i64, result: Result<Value, (i64, String)> },
    /// Anfrage des Servers an den Client (`id` wie gesendet).
    Request { id: Value, method: String, params: Value },
    Notification { method: String, params: Value },
}

/// Eingehende Nachricht einordnen; `None` = unbrauchbar.
pub fn classify(v: Value) -> Option<Incoming> {
    let o = v.as_object()?;
    let method = o.get("method").and_then(Value::as_str).map(str::to_string);
    let params = o.get("params").cloned().unwrap_or(Value::Null);
    match (o.get("id"), method) {
        (Some(id), Some(method)) => Some(Incoming::Request { id: id.clone(), method, params }),
        (None, Some(method)) => Some(Incoming::Notification { method, params }),
        (Some(id), None) => {
            let id = id.as_i64()?;
            let result = match o.get("error") {
                Some(e) => Err((e.get("code").and_then(Value::as_i64).unwrap_or(0), e.get("message").and_then(Value::as_str).unwrap_or("").to_string())),
                None => Ok(o.get("result").cloned().unwrap_or(Value::Null)),
            };
            Some(Incoming::Response { id, result })
        }
        _ => None,
    }
}

pub fn request(id: i64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

pub fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

pub fn response(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

pub fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// JSON-RPC: Methode unbekannt.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// LSP: Anfrage abgelehnt (`RequestFailed`).
pub const REQUEST_FAILED: i64 = -32803;

/// Anfragen des Servers, die Paneldeck in 3.3.0 immer ablehnt: sie würden Dateien ändern, Programme ausführen oder
/// Dateien/Links öffnen (Entscheidung zu #367). Bleibt in 3.5.0 so (#397): Bearbeitungen gibt es nur als Antwort auf
/// eigene Anfragen (Umbenennen, Code-Aktionen), geprüft von [`super::edit::plan`].
// TODO(#397, Interview): `workspace/applyEdit` vom Server (z. B. nach einem Befehl einer Code-Aktion) zulassen – nur mit
// Bestätigung in der Oberfläche und über denselben Plan (Wurzel, Versionen, keine Datei-Operationen)? Bis dahin abgelehnt.
pub const REFUSED_SERVER_REQUESTS: &[&str] = &["workspace/applyEdit", "window/showDocument", "workspace/executeCommand"];

/// Antwort auf eine Anfrage des Servers: harmlose bekommen eine leere Antwort, verweigerte und unbekannte einen Fehler.
pub fn answer_server_request(id: &Value, method: &str, params: &Value) -> Value {
    match method {
        "window/workDoneProgress/create" | "client/registerCapability" | "client/unregisterCapability" | "workspace/diagnostic/refresh" | "workspace/semanticTokens/refresh" | "workspace/inlayHint/refresh" | "workspace/codeLens/refresh" => response(id, Value::Null),
        // Auswahl-Frage des Servers: nie beantwortet (keine Aktion) – leere Antwort heißt „nichts gewählt“.
        "window/showMessageRequest" => response(id, Value::Null),
        // Einstellungen: für jeden erfragten Abschnitt ein leeres Objekt (= Standards des Servers). Nicht `null`: der
        // CSS-Server von VS Code scheitert daran beim Prüfen (Probe gegen echte Server, #367).
        "workspace/configuration" => {
            let n = params.get("items").and_then(Value::as_array).map_or(0, Vec::len).min(1000);
            response(id, Value::Array(vec![json!({}); n]))
        }
        "workspace/workspaceFolders" => response(id, Value::Null),
        m if REFUSED_SERVER_REQUESTS.contains(&m) => error_response(id, REQUEST_FAILED, "refused by Paneldeck"),
        _ => error_response(id, METHOD_NOT_FOUND, "not supported by Paneldeck"),
    }
}

// ------------------------------------------------------------------------------------------------ Typen

/// Position (Zeile, Zeichen in der ausgehandelten Kodierung; UTF-16 als Standard).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Pos {
    pub line: u32,
    pub character: u32,
}

impl Pos {
    pub fn json(self) -> Value {
        json!({"line": self.line, "character": self.character})
    }

    pub fn parse(v: &Value) -> Option<Pos> {
        // `uinteger` des Protokolls geht bis 2^31 - 1; Größeres dort kappen (nicht abschneiden: 2^32 wäre sonst 0), damit
        // auch `line + 1` der Anzeige nie überläuft.
        let n = |k: &str| v.get(k)?.as_u64().map(|n| n.min(i32::MAX as u64) as u32);
        Some(Pos { line: n("line")?, character: n("character")? })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Span {
    pub start: Pos,
    pub end: Pos,
}

impl Span {
    pub fn parse(v: &Value) -> Option<Span> {
        Some(Span { start: Pos::parse(v.get("start")?)?, end: Pos::parse(v.get("end")?)? })
    }

    pub fn json(self) -> Value {
        serde_json::json!({"start": self.start.json(), "end": self.end.json()})
    }

}

/// Kodierung der Spalten (`positionEncoding`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Encoding {
    #[default]
    Utf16,
    Utf8,
    Utf32,
}

impl Encoding {
    pub fn from_id(s: &str) -> Encoding {
        match s {
            "utf-8" => Encoding::Utf8,
            "utf-32" => Encoding::Utf32,
            _ => Encoding::Utf16,
        }
    }

    /// Spalte (in dieser Kodierung) einer Zeichenspalte `col` in `line`.
    pub fn column_of(self, line: &str, col: usize) -> u32 {
        let it = line.chars().take(col);
        match self {
            Encoding::Utf16 => it.map(char::len_utf16).sum::<usize>() as u32,
            Encoding::Utf8 => it.map(char::len_utf8).sum::<usize>() as u32,
            Encoding::Utf32 => it.count() as u32,
        }
    }

    /// Einheiten eines Zeichens in dieser Kodierung.
    pub fn width(self, c: char) -> u32 {
        match self {
            Encoding::Utf16 => c.len_utf16() as u32,
            Encoding::Utf8 => c.len_utf8() as u32,
            Encoding::Utf32 => 1,
        }
    }

    /// Zeichenspalte zu einer Spalte dieser Kodierung (mitten in einem Zeichen = dieses Zeichen; hinter dem Ende = Länge).
    pub fn char_of(self, line: &str, units: u32) -> usize {
        let mut u = 0u32;
        for (i, c) in line.chars().enumerate() {
            let w = self.width(c);
            if u + w > units {
                return i;
            }
            u += w;
        }
        line.chars().count()
    }
}

/// Schwere einer Diagnose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error = 1,
    Warning = 2,
    Information = 3,
    Hint = 4,
}

impl Severity {
    fn from_num(n: i64) -> Severity {
        match n {
            2 => Severity::Warning,
            3 => Severity::Information,
            4 => Severity::Hint,
            _ => Severity::Error,
        }
    }
}

/// Eine Diagnose (Fehler, Warnung …).
#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    pub range: Span,
    pub severity: Severity,
    pub message: String,
    pub source: Option<String>,
    pub code: Option<String>,
    /// Tag 1: unnötiger Code (gedimmt).
    pub unnecessary: bool,
    /// Tag 2: veraltet (durchgestrichen).
    pub deprecated: bool,
    /// Die Diagnose, wie der Server sie schickte (gekürzt: Meldung, `data` bis 64 KB), für den Kontext von
    /// `textDocument/codeAction` (#397) – Server erkennen ihre Diagnosen daran wieder.
    pub wire: Value,
}

/// Höchstlänge einer Diagnose-Meldung, die gespeichert wird.
const MAX_DIAG_MESSAGE: usize = 4000;

impl Diagnostic {
    pub fn parse(v: &Value) -> Option<Diagnostic> {
        let tags: Vec<i64> = v.get("tags").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
        let mut message = v.get("message")?.as_str()?.to_string();
        if message.len() > MAX_DIAG_MESSAGE {
            let mut cut = MAX_DIAG_MESSAGE;
            while !message.is_char_boundary(cut) {
                cut -= 1;
            }
            message.truncate(cut);
            message.push('…');
        }
        let mut wire = serde_json::Map::new();
        for k in ["range", "severity", "code", "tags"] {
            if let Some(x) = v.get(k) {
                wire.insert(k.into(), x.clone());
            }
        }
        if let Some(s) = v.get("source").and_then(Value::as_str).filter(|s| s.len() <= 1000) {
            wire.insert("source".into(), Value::from(s));
        }
        wire.insert("message".into(), Value::from(message.clone()));
        if let Some(d) = v.get("data").filter(|d| serde_json::to_vec(d).is_ok_and(|b| b.len() <= 64 * 1024)) {
            wire.insert("data".into(), d.clone());
        }
        Some(Diagnostic {
            wire: Value::Object(wire),
            range: Span::parse(v.get("range")?)?,
            severity: Severity::from_num(v.get("severity").and_then(Value::as_i64).unwrap_or(1)),
            message,
            source: v.get("source").and_then(Value::as_str).map(str::to_string),
            code: v.get("code").and_then(|c| c.as_str().map(str::to_string).or_else(|| c.as_i64().map(|n| n.to_string()))),
            unnecessary: tags.contains(&1),
            deprecated: tags.contains(&2),
        })
    }
}

/// `textDocument/publishDiagnostics`: Adresse, Version (falls genannt) und die ersten `max` Diagnosen (Fehler zuerst).
pub fn parse_publish(params: &Value, max: usize) -> Option<(String, Option<i64>, Vec<Diagnostic>, bool)> {
    let uri = params.get("uri")?.as_str()?.to_string();
    let version = params.get("version").and_then(Value::as_i64);
    let mut all: Vec<Diagnostic> = params.get("diagnostics")?.as_array()?.iter().filter_map(Diagnostic::parse).collect();
    all.sort_by_key(|d| (d.severity, d.range.start));
    let cut = all.len() > max;
    all.truncate(max);
    Some((uri, version, all, cut))
}

/// Art eines Vorschlags (Symbol im Popup).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ItemKind {
    #[default]
    Text,
    Method,
    Function,
    Constructor,
    Field,
    Variable,
    Class,
    Interface,
    Module,
    Property,
    Unit,
    Value,
    Enum,
    Keyword,
    Snippet,
    Color,
    File,
    Reference,
    Folder,
    EnumMember,
    Constant,
    Struct,
    Event,
    Operator,
    TypeParameter,
}

impl ItemKind {
    fn from_num(n: i64) -> ItemKind {
        use ItemKind::*;
        const ALL: [ItemKind; 25] = [Text, Method, Function, Constructor, Field, Variable, Class, Interface, Module, Property, Unit, Value, Enum, Keyword, Snippet, Color, File, Reference, Folder, EnumMember, Constant, Struct, Event, Operator, TypeParameter];
        ALL.get(n.saturating_sub(1).max(0) as usize).copied().unwrap_or(Text)
    }

    /// Kurzes Zeichen für das Popup.
    pub fn glyph(self) -> &'static str {
        use ItemKind::*;
        match self {
            Method | Function | Constructor => "ƒ",
            Field | Property => "▪",
            Variable | Value => "𝑥",
            Class | Struct | Interface => "◆",
            Module | Folder | File => "▤",
            Enum | EnumMember => "≡",
            Keyword => "⌘",
            Snippet => "✂",
            Constant => "π",
            TypeParameter => "T",
            _ => "•",
        }
    }
}

/// Ein Vorschlag der Vervollständigung.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Completion {
    pub label: String,
    pub kind: ItemKind,
    pub detail: Option<String>,
    pub documentation: Option<String>,
    /// Text zum Filtern/Sortieren.
    pub filter: String,
    pub sort: String,
    /// Einzufügender Text (ohne `text_edit`).
    pub insert: String,
    /// Ersetzung eines Bereichs (geht vor `insert`).
    pub text_edit: Option<(Span, String)>,
    /// Weitere Änderungen (z. B. `use`-Zeilen); werden mit eingefügt, sofern sie den Hauptbereich nicht berühren.
    pub additional: Vec<(Span, String)>,
    /// `insert`/`text_edit` ist ein Snippet (`$1`, `${2:x}`, `$0`).
    pub snippet: bool,
    pub preselect: bool,
    // Ab 3.5.1 (#432):
    /// `documentation` ist Markdown (`MarkupContent` mit `kind: markdown`), sonst reiner Text.
    pub doc_markdown: bool,
    /// Veraltet (`deprecated` bzw. Tag 1): durchgestrichen.
    pub deprecated: bool,
    /// `labelDetails.detail` (direkt hinter dem Namen, z. B. Parameter) und `labelDetails.description` (rechts, z. B.
    /// Modul eines Auto-Imports).
    pub label_detail: Option<String>,
    pub label_description: Option<String>,
    /// Befehl nach dem Übernehmen: nur die Editor-Befehle `editor.action.triggerSuggest`/`triggerParameterHints`
    /// führt Paneldeck aus (Befehle des Servers nie).
    pub command: Option<String>,
    /// Ursprünglicher Eintrag für `completionItem/resolve` (der Server braucht ihn samt `data` unverändert zurück).
    pub raw: Option<std::sync::Arc<Value>>,
    /// `completionItem/resolve` ist beantwortet (Detail, Dokumentation, Zusatzänderungen vollständig).
    pub resolved: bool,
}

/// Höchstlänge von Detail/Dokumentation eines Vorschlags (Bytes).
const MAX_ITEM_TEXT: usize = 64 * 1024;
/// Größter Eintrag, der für `completionItem/resolve` aufbewahrt wird (Bytes als JSON, grob).
const MAX_RAW_ITEM: usize = 64 * 1024;

fn doc_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(super::features::cap(s, MAX_ITEM_TEXT)),
        Value::Object(o) => o.get("value").and_then(Value::as_str).map(|s| super::features::cap(s, MAX_ITEM_TEXT)),
        _ => None,
    }
}

fn doc_is_markdown(v: Option<&Value>) -> bool {
    v.and_then(|d| d.get("kind")).and_then(Value::as_str) == Some("markdown")
}

/// Nur diese Befehle eines Vorschlags führt Paneldeck aus (sie öffnen bloß Vervollständigung bzw. Signaturhilfe neu).
pub const COMPLETION_COMMANDS: [&str; 2] = ["editor.action.triggerSuggest", "editor.action.triggerParameterHints"];

fn edit_of(v: &Value) -> Option<(Span, String)> {
    let text = v.get("newText")?.as_str()?.to_string();
    // InsertReplaceEdit: `insert`-Bereich nehmen (ersetzt nicht hinter dem Cursor).
    let range = v.get("range").or_else(|| v.get("insert"))?;
    Some((Span::parse(range)?, text))
}

fn additional_of(v: &Value) -> Option<Vec<(Span, String)>> {
    v.get("additionalTextEdits").and_then(Value::as_array).map(|a| a.iter().take(1000).filter_map(edit_of).collect())
}

fn command_of(v: &Value) -> Option<String> {
    v.get("command").and_then(|c| c.get("command")).and_then(Value::as_str).filter(|c| COMPLETION_COMMANDS.contains(c)).map(str::to_string)
}

impl Completion {
    pub fn parse(v: &Value) -> Option<Completion> {
        let label = v.get("label")?.as_str()?.to_string();
        let insert = v.get("insertText").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| label.clone());
        let ld = v.get("labelDetails");
        let text = |x: Option<&Value>| x.and_then(Value::as_str).filter(|s| !s.is_empty()).map(|s| super::features::cap(s, 1000));
        // Nur aufbewahren, was der Server zum Auflösen braucht und nicht riesig ist.
        let raw = (v.to_string().len() <= MAX_RAW_ITEM).then(|| std::sync::Arc::new(v.clone()));
        Some(Completion {
            kind: ItemKind::from_num(v.get("kind").and_then(Value::as_i64).unwrap_or(1)),
            detail: v.get("detail").and_then(Value::as_str).map(|s| super::features::cap(s, MAX_ITEM_TEXT)),
            documentation: v.get("documentation").and_then(doc_text),
            doc_markdown: doc_is_markdown(v.get("documentation")),
            filter: v.get("filterText").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| label.clone()),
            sort: v.get("sortText").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| label.clone()),
            insert,
            text_edit: v.get("textEdit").and_then(edit_of),
            additional: additional_of(v).unwrap_or_default(),
            snippet: v.get("insertTextFormat").and_then(Value::as_i64) == Some(2),
            preselect: v.get("preselect").and_then(Value::as_bool).unwrap_or(false),
            deprecated: v.get("deprecated").and_then(Value::as_bool) == Some(true) || v.get("tags").and_then(Value::as_array).is_some_and(|t| t.iter().any(|x| x.as_i64() == Some(1))),
            label_detail: text(ld.and_then(|l| l.get("detail"))),
            label_description: text(ld.and_then(|l| l.get("description"))),
            command: command_of(v),
            raw,
            resolved: false,
            label,
        })
    }

    /// Antwort auf `completionItem/resolve` übernehmen: Detail, Dokumentation, Zusatzänderungen (z. B. Auto-Importe),
    /// Name-Details und Befehl, soweit geliefert. Einzufügender Text und Bereich bleiben (LSP: ändern sich beim
    /// Auflösen nicht, außer der Client erlaubt es – Paneldeck erlaubt es nicht).
    pub fn merge_resolved(&mut self, v: &Value) {
        self.resolved = true;
        if !v.is_object() {
            return;
        }
        if let Some(d) = v.get("detail").and_then(Value::as_str) {
            self.detail = Some(super::features::cap(d, MAX_ITEM_TEXT));
        }
        if let Some(d) = v.get("documentation").and_then(doc_text) {
            self.documentation = Some(d);
            self.doc_markdown = doc_is_markdown(v.get("documentation"));
        }
        if let Some(a) = additional_of(v) {
            self.additional = a;
        }
        if let Some(ld) = v.get("labelDetails") {
            let text = |x: Option<&Value>| x.and_then(Value::as_str).filter(|s| !s.is_empty()).map(|s| super::features::cap(s, 1000));
            self.label_detail = text(ld.get("detail")).or(self.label_detail.take());
            self.label_description = text(ld.get("description")).or(self.label_description.take());
        }
        if v.get("command").is_some() {
            self.command = command_of(v);
        }
    }

    /// Muss der Server diesen Eintrag noch auflösen (`completionItem/resolve`)?
    pub fn needs_resolve(&self) -> bool {
        !self.resolved && self.raw.is_some()
    }
}

/// `itemDefaults` einer `CompletionList` (LSP 3.17) in einen Eintrag einsetzen, der den Wert nicht selbst hat:
/// `editRange` (als `textEdit` mit `textEditText`/`insertText`/`label`), `insertTextFormat`, `insertTextMode`, `data`,
/// `commitCharacters`. Manche Server (CSS von VS Code) schicken sie, auch wenn der Client sie nicht nennt.
fn with_defaults(item: &Value, defaults: &serde_json::Map<String, Value>) -> Value {
    let mut v = item.clone();
    let Some(o) = v.as_object_mut() else { return v };
    if !o.contains_key("textEdit")
        && let Some(r) = defaults.get("editRange")
    {
        let text = o.get("textEditText").or_else(|| o.get("insertText")).or_else(|| o.get("label")).cloned().unwrap_or(Value::Null);
        let te = if r.get("insert").is_some() { json!({"insert": r.get("insert"), "replace": r.get("replace"), "newText": text}) } else { json!({"range": r, "newText": text}) };
        o.insert("textEdit".into(), te);
    }
    for k in ["insertTextFormat", "insertTextMode", "data", "commitCharacters"] {
        if !o.contains_key(k)
            && let Some(d) = defaults.get(k)
        {
            o.insert(k.into(), d.clone());
        }
    }
    v
}

/// Passt ein Vorschlag (sein `filterText`) zum getippten Wortanfang? Ohne Groß/Klein: 0 = Anfang, 1 = Teilfolge,
/// `None` = gar nicht. Gemeinsam für das Kürzen der Antwort und den Filter des Popups.
pub fn match_rank(filter: &str, typed: &str) -> Option<u8> {
    if typed.is_empty() {
        return Some(0);
    }
    let (f, t) = (filter.to_lowercase(), typed.to_lowercase());
    if f.starts_with(&t) {
        return Some(0);
    }
    let mut it = f.chars();
    t.chars().all(|c| it.any(|h| h == c)).then_some(1)
}

/// So viele Einträge einer Antwort werden höchstens gelesen (Schutz vor riesigen Listen; die Nachricht selbst ist
/// schon durch `max_message` begrenzt).
pub const COMPLETION_SCAN: usize = 20_000;

/// Antwort auf `textDocument/completion`: Liste oder `CompletionList`; höchstens `max` Einträge. `typed` = der Teil des
/// Worts, der beim Fragen schon getippt war.
///
/// #430: Server wie tsgo liefern alle Globals (über 1000) ungefiltert und in zufälliger Reihenfolge. Sind es mehr als
/// `max`, bleiben die zu `typed` passenden (Anfang vor Teilfolge, dann `sortText`) – nie einfach die ersten `max` der
/// Antwort. Die Liste gilt dann als unvollständig: beim Weitertippen bzw. Löschen fragt Paneldeck neu.
pub fn parse_completions(v: &Value, max: usize, typed: &str) -> (Vec<Completion>, bool) {
    let (items, incomplete) = match v {
        Value::Array(a) => (a.as_slice(), false),
        Value::Object(o) => (o.get("items").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]), o.get("isIncomplete").and_then(Value::as_bool).unwrap_or(false)),
        _ => (&[][..], false),
    };
    let scanned = items.len() > COMPLETION_SCAN;
    let defaults = v.get("itemDefaults").and_then(Value::as_object).filter(|d| !d.is_empty());
    let all: Vec<Completion> = items
        .iter()
        .take(COMPLETION_SCAN)
        .filter_map(|it| match defaults {
            Some(d) => Completion::parse(&with_defaults(it, d)),
            None => Completion::parse(it),
        })
        .collect();
    if all.len() <= max {
        return (all, incomplete || scanned);
    }
    let mut keyed: Vec<(u8, usize)> = all.iter().enumerate().map(|(i, c)| (match_rank(&c.filter, typed).unwrap_or(2), i)).collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| all[a.1].sort.cmp(&all[b.1].sort)).then(a.1.cmp(&b.1)));
    let mut keep = vec![false; all.len()];
    for (_, i) in keyed.into_iter().take(max) {
        keep[i] = true;
    }
    // In der Reihenfolge des Servers lassen (das Popup sortiert selbst).
    (all.into_iter().zip(keep).filter_map(|(c, k)| k.then_some(c)).collect(), true)
}

/// Was der Server kann (aus der Antwort auf `initialize`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caps {
    /// 1 = ganzer Text je Änderung, 2 = Teiländerungen.
    pub sync_kind: i64,
    pub completion: bool,
    pub triggers: Vec<String>,
    /// `completionItem/resolve` (#432): Detail, Dokumentation und Auto-Importe erst auf Nachfrage.
    pub completion_resolve: bool,
    pub encoding: Encoding,
    /// Der Server will `didSave` mit Text.
    pub save_text: bool,
    /// Diagnosen werden abgeholt (`textDocument/diagnostic`, LSP 3.17) statt nur gemeldet (z. B. tsgo).
    pub pull_diagnostics: bool,
    // Ab 3.5.0 (#397):
    pub hover: bool,
    pub signature_help: bool,
    /// Zeichen, die die Signaturhilfe öffnen bzw. (bei offener Hilfe) neu fragen lassen.
    pub signature_triggers: Vec<String>,
    pub signature_retriggers: Vec<String>,
    pub definition: bool,
    pub declaration: bool,
    pub type_definition: bool,
    pub implementation: bool,
    pub references: bool,
    pub rename: bool,
    /// `textDocument/prepareRename` (Bereich und Vorschlag vor dem Umbenennen).
    pub prepare_rename: bool,
    pub code_action: bool,
    /// Arten der Code-Aktionen, die der Server nennt (leer = unbekannt).
    pub code_action_kinds: Vec<String>,
    /// `codeAction/resolve`: Bearbeitung erst auf Nachfrage.
    pub code_action_resolve: bool,
    pub formatting: bool,
    pub range_formatting: bool,
    pub document_symbol: bool,
    /// Ab 3.5.1 (#433, #435): Symbole im Projekt suchen, Auswahl erweitern/verkleinern.
    pub workspace_symbol: bool,
    pub selection_range: bool,
    // Ab 3.5.1 (#434, #436, #437):
    pub document_highlight: bool,
    /// `textDocument/linkedEditingRange` (HTML/JSX-Tags gemeinsam umbenennen).
    pub linked_editing: bool,
    /// `textDocument/onTypeFormatting`: der Server formatiert nach den Zeichen in `on_type_triggers`.
    pub on_type_formatting: bool,
    /// Zeichen, die das Formatieren beim Tippen auslösen (erstes und weitere, je ein Zeichen; auch `\n`).
    pub on_type_triggers: Vec<String>,
    /// `textDocument/documentColor` und `colorPresentation`.
    pub color: bool,
    /// Ab 3.13.0 (#443): `textDocument/foldingRange`.
    pub folding_range: bool,
    /// Ab 3.13.0 (#438): `textDocument/codeLens` und `codeLens/resolve`.
    pub code_lens: bool,
    pub code_lens_resolve: bool,
    /// Ab 3.13.0 (#439): Aufruf- und Typhierarchie.
    pub call_hierarchy: bool,
    pub type_hierarchy: bool,
    /// Ab 3.13.0 (#441): Inlay-Hinweise.
    pub inlay_hint: bool,
    /// Ab 3.13.0 (#442): semantische Tokens – Legende (Arten, Modifikatoren) und Anfragearten.
    pub sem_types: Vec<String>,
    pub sem_mods: Vec<String>,
    pub sem_full: bool,
    pub sem_delta: bool,
    pub sem_range: bool,
}

impl Caps {
    /// Kann der Server diese Anfrage (#397)?
    pub fn supports(&self, kind: super::features::FeatureKind) -> bool {
        use super::features::FeatureKind as K;
        match kind {
            K::Hover => self.hover,
            K::SignatureHelp => self.signature_help,
            K::Definition => self.definition,
            K::Declaration => self.declaration,
            K::TypeDefinition => self.type_definition,
            K::Implementation => self.implementation,
            K::References => self.references,
            K::PrepareRename => self.prepare_rename,
            K::Rename => self.rename,
            K::CodeAction => self.code_action,
            K::CodeActionResolve => self.code_action_resolve,
            K::Formatting => self.formatting,
            K::RangeFormatting => self.range_formatting,
            K::DocumentSymbol => self.document_symbol,
            K::WorkspaceSymbol => self.workspace_symbol,
            K::SelectionRange => self.selection_range,
            K::DocumentHighlight => self.document_highlight,
            K::LinkedEditingRange => self.linked_editing,
            K::OnTypeFormatting => self.on_type_formatting,
            K::DocumentColor | K::ColorPresentation => self.color,
            K::FoldingRange => self.folding_range,
            K::CodeLens => self.code_lens,
            K::CodeLensResolve => self.code_lens_resolve,
            K::CallHierarchyPrepare | K::CallIncoming | K::CallOutgoing => self.call_hierarchy,
            K::TypeHierarchyPrepare | K::TypeSupertypes | K::TypeSubtypes => self.type_hierarchy,
            K::InlayHint => self.inlay_hint,
            K::SemanticFull => self.sem_full,
            K::SemanticDelta => self.sem_delta,
            K::SemanticRange => self.sem_range,
        }
    }
}

/// Fähigkeit angeboten: `true` oder ein Objekt mit Optionen (`false`, `null`, fehlt = nein).
/// Legende der semantischen Tokens (Namen, höchstens 64 je Liste, je 64 Zeichen).
fn sem_legend(c: &Value, key: &str) -> Vec<String> {
    c.get("semanticTokensProvider")
        .and_then(|p| p.get("legend"))
        .and_then(|l| l.get(key))
        .and_then(Value::as_array)
        .map(|a| a.iter().take(64).map(|x| x.as_str().unwrap_or("").chars().take(64).collect()).collect())
        .unwrap_or_default()
}

fn provided(c: &Value, key: &str) -> bool {
    match c.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Object(_)) => true,
        _ => false,
    }
}

/// Liste einzelner Zeichen (Auslösezeichen).
fn char_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter(|s| s.chars().count() == 1).map(str::to_string).take(32).collect()).unwrap_or_default()
}

pub fn parse_caps(init_result: &Value) -> Caps {
    let c = init_result.get("capabilities").cloned().unwrap_or(Value::Null);
    let sync = c.get("textDocumentSync");
    let sem_v = c.get("semanticTokensProvider").cloned().unwrap_or(Value::Null);
    let sem = &sem_v;
    let sync_kind = match sync {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(1),
        Some(o @ Value::Object(_)) => o.get("change").and_then(Value::as_i64).unwrap_or(1),
        _ => 1,
    };
    let save_text = sync.and_then(|s| s.get("save")).and_then(|s| s.get("includeText")).and_then(Value::as_bool).unwrap_or(false);
    let comp = c.get("completionProvider");
    let sig = c.get("signatureHelpProvider");
    let ren = c.get("renameProvider");
    let ca = c.get("codeActionProvider");
    let ot = c.get("documentOnTypeFormattingProvider").filter(|v| v.is_object());
    let mut on_type_triggers: Vec<String> = Vec::new();
    if let Some(o) = ot {
        on_type_triggers.extend(char_list(o.get("firstTriggerCharacter").map(|f| Value::Array(vec![f.clone()])).as_ref()));
        for t in char_list(o.get("moreTriggerCharacter")) {
            if !on_type_triggers.contains(&t) {
                on_type_triggers.push(t);
            }
        }
    }
    Caps {
        sync_kind,
        completion: comp.is_some_and(|v| !v.is_null()),
        completion_resolve: comp.and_then(|v| v.get("resolveProvider")).and_then(Value::as_bool) == Some(true),
        triggers: comp.and_then(|v| v.get("triggerCharacters")).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter(|s| s.chars().count() == 1).map(str::to_string).take(32).collect()).unwrap_or_default(),
        encoding: c.get("positionEncoding").and_then(Value::as_str).map(Encoding::from_id).unwrap_or_default(),
        save_text,
        pull_diagnostics: c.get("diagnosticProvider").is_some_and(|v| !v.is_null()),
        hover: provided(&c, "hoverProvider"),
        signature_help: provided(&c, "signatureHelpProvider"),
        signature_triggers: char_list(sig.and_then(|s| s.get("triggerCharacters"))),
        signature_retriggers: char_list(sig.and_then(|s| s.get("retriggerCharacters"))),
        definition: provided(&c, "definitionProvider"),
        declaration: provided(&c, "declarationProvider"),
        type_definition: provided(&c, "typeDefinitionProvider"),
        implementation: provided(&c, "implementationProvider"),
        references: provided(&c, "referencesProvider"),
        rename: provided(&c, "renameProvider"),
        prepare_rename: ren.and_then(|r| r.get("prepareProvider")).and_then(Value::as_bool) == Some(true),
        code_action: provided(&c, "codeActionProvider"),
        code_action_kinds: ca.and_then(|a| a.get("codeActionKinds")).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter(|s| s.len() <= 100).map(str::to_string).take(64).collect()).unwrap_or_default(),
        code_action_resolve: ca.and_then(|a| a.get("resolveProvider")).and_then(Value::as_bool) == Some(true),
        formatting: provided(&c, "documentFormattingProvider"),
        range_formatting: provided(&c, "documentRangeFormattingProvider"),
        document_symbol: provided(&c, "documentSymbolProvider"),
        workspace_symbol: provided(&c, "workspaceSymbolProvider"),
        selection_range: provided(&c, "selectionRangeProvider"),
        document_highlight: provided(&c, "documentHighlightProvider"),
        linked_editing: provided(&c, "linkedEditingRangeProvider"),
        on_type_formatting: ot.is_some() && !on_type_triggers.is_empty(),
        on_type_triggers,
        color: provided(&c, "colorProvider"),
        folding_range: provided(&c, "foldingRangeProvider"),
        code_lens: provided(&c, "codeLensProvider"),
        code_lens_resolve: c.get("codeLensProvider").and_then(|o| o.get("resolveProvider")).and_then(Value::as_bool) == Some(true),
        call_hierarchy: provided(&c, "callHierarchyProvider"),
        type_hierarchy: provided(&c, "typeHierarchyProvider"),
        inlay_hint: provided(&c, "inlayHintProvider"),
        sem_types: sem_legend(&c, "tokenTypes"),
        sem_mods: sem_legend(&c, "tokenModifiers"),
        sem_full: provided(sem, "full") && !sem_legend(&c, "tokenTypes").is_empty(),
        sem_delta: sem.get("full").and_then(|f| f.get("delta")).and_then(Value::as_bool) == Some(true) && !sem_legend(&c, "tokenTypes").is_empty(),
        sem_range: provided(sem, "range") && !sem_legend(&c, "tokenTypes").is_empty(),
    }
}

/// Parameter für `initialize`: was Paneldeck kann – Vervollständigen, Diagnosen, Fortschritt (3.3.0), dazu (#397, 3.5.0)
/// Hover, Signaturhilfe, Gehe zu, Verweise, Umbenennen, Code-Aktionen, Formatieren, Gliederung. Bearbeitungen kommen nur
/// als Antwort auf eigene Anfragen (`documentChanges` mit Versionen, ohne Datei-Operationen, alles oder nichts); der
/// Server darf nichts von sich aus ändern (`applyEdit: false`), Befehle führt Paneldeck nicht aus. Ab 3.5.1 (#434, #436, #437):
/// Vorkommen hervorheben, Tags gemeinsam umbenennen, Formatieren beim Tippen, Farbvorschau.
pub fn initialize_params(pid: u32, root_uri: &str, root_name: &str) -> Value {
    // #442: eigener Block (sonst zu tief für `json!`).
    let semantic = json!({
                    "dynamicRegistration": false,
                    "requests": {"range": true, "full": {"delta": true}},
                    "tokenTypes": ["namespace", "type", "class", "enum", "interface", "struct", "typeParameter", "parameter", "variable", "property", "enumMember", "event", "function", "method", "macro", "keyword", "modifier", "comment", "string", "number", "regexp", "operator", "decorator", "label"],
                    "tokenModifiers": ["declaration", "definition", "readonly", "static", "deprecated", "abstract", "async", "modification", "documentation", "defaultLibrary", "mutable"],
                    "formats": ["relative"],
                    "overlappingTokenSupport": false,
                    "multilineTokenSupport": false,
                    "augmentsSyntaxTokens": true
                });
    json!({
        "processId": pid,
        "clientInfo": {"name": "Paneldeck", "version": env!("CARGO_PKG_VERSION")},
        "rootUri": root_uri,
        "workspaceFolders": [{"uri": root_uri, "name": root_name}],
        "capabilities": {
            "general": {"positionEncodings": ["utf-16"]},
            "workspace": {
                "applyEdit": false,
                "workspaceEdit": {"documentChanges": true, "resourceOperations": [], "failureHandling": "abort", "normalizesLineEndings": true},
                "workspaceFolders": false,
                "symbol": {"dynamicRegistration": false, "symbolKind": {"valueSet": (1..=26).collect::<Vec<i32>>()}, "tagSupport": {"valueSet": [1]}},
                "configuration": true,
                "didChangeConfiguration": {"dynamicRegistration": false},
                // Review 3.13.0: der Server darf um neues Fragen bitten (z. B. nach dem Indizieren); gebremst in der Oberfläche.
                "semanticTokens": {"refreshSupport": true},
                "inlayHint": {"refreshSupport": true},
                "codeLens": {"refreshSupport": true}
            },
            "window": {"workDoneProgress": true, "showDocument": {"support": false}},
            "textDocument": {
                "synchronization": {"didSave": true, "willSave": false, "willSaveWaitUntil": false, "dynamicRegistration": false},
                "completion": {
                    "dynamicRegistration": false,
                    "contextSupport": true,
                    "completionItem": {
                        "snippetSupport": true,
                        "documentationFormat": ["markdown", "plaintext"],
                        "deprecatedSupport": true,
                        "tagSupport": {"valueSet": [1]},
                        "preselectSupport": true,
                        "insertReplaceSupport": true,
                        "labelDetailsSupport": true,
                        // #432: Detail, Dokumentation und Zusatzänderungen (Auto-Importe) holt Paneldeck beim Markieren
                        // bzw. Übernehmen nach.
                        "resolveSupport": {"properties": ["detail", "documentation", "additionalTextEdits"]}
                    },
                    "completionItemKind": {"valueSet": (1..=25).collect::<Vec<i32>>()},
                    "completionList": {"itemDefaults": ["editRange", "insertTextFormat", "data"]}
                },
                "diagnostic": {"dynamicRegistration": false, "relatedDocumentSupport": false},
                "publishDiagnostics": {"relatedInformation": false, "versionSupport": true, "tagSupport": {"valueSet": [1, 2]}, "codeDescriptionSupport": false, "dataSupport": true},
                "hover": {"dynamicRegistration": false, "contentFormat": ["markdown", "plaintext"]},
                "signatureHelp": {"dynamicRegistration": false, "contextSupport": true, "signatureInformation": {"documentationFormat": ["markdown", "plaintext"], "parameterInformation": {"labelOffsetSupport": true}, "activeParameterSupport": true}},
                "definition": {"dynamicRegistration": false, "linkSupport": true},
                "declaration": {"dynamicRegistration": false, "linkSupport": true},
                "typeDefinition": {"dynamicRegistration": false, "linkSupport": true},
                "implementation": {"dynamicRegistration": false, "linkSupport": true},
                "references": {"dynamicRegistration": false},
                "documentSymbol": {"dynamicRegistration": false, "hierarchicalDocumentSymbolSupport": true, "symbolKind": {"valueSet": (1..=26).collect::<Vec<i32>>()}, "tagSupport": {"valueSet": [1]}, "labelSupport": false},
                "codeAction": {
                    "dynamicRegistration": false,
                    "codeActionLiteralSupport": {"codeActionKind": {"valueSet": ["", "quickfix", "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite", "source", "source.organizeImports", "source.fixAll"]}},
                    "isPreferredSupport": true,
                    "disabledSupport": true,
                    "dataSupport": true,
                    "resolveSupport": {"properties": ["edit"]},
                    "honorsChangeAnnotations": false
                },
                "selectionRange": {"dynamicRegistration": false},
                "formatting": {"dynamicRegistration": false},
                "rangeFormatting": {"dynamicRegistration": false},
                "documentHighlight": {"dynamicRegistration": false},
                "linkedEditingRange": {"dynamicRegistration": false},
                "onTypeFormatting": {"dynamicRegistration": false},
                "colorProvider": {"dynamicRegistration": false},
                // #443: Faltbereiche nur zeilenweise (die schließende Zeile bleibt sichtbar), mit Art und Platzhaltertext.
                // #438: Code-Lens nur zum Anzeigen; Befehle des Servers führt Paneldeck nie aus.
                "codeLens": {"dynamicRegistration": false},
                // #439: Aufruf- und Typhierarchie.
                "callHierarchy": {"dynamicRegistration": false},
                "typeHierarchy": {"dynamicRegistration": false},
                // #441: Inlay-Hinweise (ohne Auflösen; textEdits übernimmt Paneldeck nie).
                "inlayHint": {"dynamicRegistration": false},
                // #442: semantische Tokens (Farben des Servers über der Syntaxfärbung).
                "semanticTokens": semantic,
                "foldingRange": {"dynamicRegistration": false, "lineFoldingOnly": true, "rangeLimit": 5000, "foldingRangeKind": {"valueSet": ["comment", "imports", "region"]}, "foldingRange": {"collapsedText": true}},
                "rename": {"dynamicRegistration": false, "prepareSupport": true, "prepareSupportDefaultBehavior": 1, "honorsChangeAnnotations": false}
            }
        },
        "trace": "off"
    })
}

// ------------------------------------------------------------------------------------------------ Adressen

/// `file:///C:/a%20b/x.rs` aus einem Windows- bzw. Unix-Pfad (Laufwerksbuchstabe klein wie VS Code, Rest kodiert).
pub fn path_to_uri(path: &str) -> String {
    let p = path.replace('\\', "/");
    let p = if p.starts_with("//") {
        // UNC (\\server\share): file://server/share
        p.trim_start_matches('/').to_string()
    } else if p.len() >= 2 && p.as_bytes()[1] == b':' {
        format!("/{}{}", p[..1].to_ascii_lowercase(), &p[1..])
    } else {
        p
    };
    let mut out = String::from("file://");
    for b in p.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(b as char),
            b':' if out.len() <= "file:///c".len() => out.push(':'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Vergleichsform einer Adresse: `file:`-Adressen als Pfad (dekodiert, Laufwerksbuchstabe und unter Windows alles
/// klein), andere unverändert. So passt `file:///c%3A/x` (vscode-uri) zu `file:///C:/x`.
pub fn uri_key(uri: &str) -> String {
    match uri_to_path(uri, true) {
        Some(p) if cfg!(windows) => p.to_lowercase(),
        Some(p) => p,
        None => uri.to_string(),
    }
}

/// Antwort auf `textDocument/diagnostic`: `full` mit Einträgen bzw. `unchanged` (`None` = nichts Neues).
pub fn parse_pull(result: &Value, max: usize) -> Option<(Vec<Diagnostic>, bool)> {
    if result.get("kind").and_then(Value::as_str) != Some("full") {
        return None;
    }
    let mut all: Vec<Diagnostic> = result.get("items")?.as_array()?.iter().filter_map(Diagnostic::parse).collect();
    all.sort_by_key(|d| (d.severity, d.range.start));
    let cut = all.len() > max;
    all.truncate(max);
    Some((all, cut))
}

/// Pfad aus einer `file:`-Adresse (`None` für andere Schemata). Windows: `C:\…` bzw. `\\server\share\…`.
pub fn uri_to_path(uri: &str, windows: bool) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let (host, path) = match rest.find('/') {
        Some(0) => ("", rest),
        Some(i) => (&rest[..i], &rest[i..]),
        None => return None,
    };
    let mut bytes = Vec::with_capacity(path.len());
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|s| u8::from_str_radix(s, 16).ok())?;
            bytes.push(h);
            i += 3;
        } else {
            bytes.push(b[i]);
            i += 1;
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    if !windows {
        return Some(if host.is_empty() { path } else { format!("//{host}{path}") });
    }
    if !host.is_empty() {
        return Some(format!("\\\\{host}{}", path.replace('/', "\\")));
    }
    let p = path.strip_prefix('/').unwrap_or(&path);
    let p = if p.len() >= 2 && p.as_bytes()[1] == b':' { format!("{}{}", p[..1].to_ascii_uppercase(), &p[1..]) } else { format!("/{p}") };
    Some(p.replace('/', "\\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review 3.13.0: Zahlen außerhalb der Grenzen des Protokolls werden gekappt statt abgeschnitten.
    #[test]
    fn huge_positions_and_kinds_stay_within_the_limits() {
        let p = Pos::parse(&json!({"line": 4294967296u64, "character": u64::MAX})).unwrap();
        assert_eq!((p.line, p.character), (i32::MAX as u32, i32::MAX as u32));
        assert_eq!(Pos::parse(&json!({"line": 3, "character": 0})), Some(Pos { line: 3, character: 0 }));
        assert!(Pos::parse(&json!({"line": -1, "character": 0})).is_none());
        for n in [i64::MIN, -1, 0, 1, 26, i64::MAX] {
            let _ = (ItemKind::from_num(n), super::super::features::SymbolKind::from_num(n));
        }
    }

    #[test]
    fn frames_round_trip_and_limits_hold() {
        let mut buf = Vec::new();
        write_message(&mut buf, &request(1, "initialize", json!({"a": "ä"}))).unwrap();
        write_message(&mut buf, &notification("initialized", json!({}))).unwrap();
        let mut r = std::io::BufReader::new(&buf[..]);
        let a = read_message(&mut r, DEFAULT_MAX_MESSAGE).unwrap();
        assert_eq!(a["method"], "initialize");
        assert_eq!(a["params"]["a"], "ä");
        assert_eq!(classify(read_message(&mut r, DEFAULT_MAX_MESSAGE).unwrap()), Some(Incoming::Notification { method: "initialized".into(), params: json!({}) }));
        assert_eq!(read_message(&mut r, DEFAULT_MAX_MESSAGE), Err(ReadError::Eof));
        let big = b"Content-Length: 999999\r\n\r\n{}".to_vec();
        assert_eq!(read_message(&mut std::io::BufReader::new(&big[..]), 1000), Err(ReadError::TooLarge(999999)));
        let bad = b"Content-Length: x\r\n\r\n".to_vec();
        assert!(matches!(read_message(&mut std::io::BufReader::new(&bad[..]), 1000), Err(ReadError::Malformed(_))));
        // Endlose Kopfzeile: abgelehnt, ohne alles zu lesen
        let long = vec![b'x'; 1 << 20];
        assert!(matches!(read_message(&mut std::io::BufReader::new(&long[..]), 1000), Err(ReadError::Malformed(_))));
        // Weitere Kopfzeilen (Content-Type) werden überlesen.
        let ct = b"Content-Type: application/vscode-jsonrpc; charset=utf-8\r\nContent-Length: 2\r\n\r\n{}".to_vec();
        assert_eq!(read_message(&mut std::io::BufReader::new(&ct[..]), 1000), Ok(json!({})));
    }

    #[test]
    fn server_requests_that_change_things_are_refused() {
        for m in REFUSED_SERVER_REQUESTS {
            let a = answer_server_request(&json!(7), m, &json!({}));
            assert_eq!(a["error"]["code"], REQUEST_FAILED, "{m}");
        }
        assert_eq!(answer_server_request(&json!(1), "workspace/configuration", &json!({"items": [{}, {}]}))["result"], json!([{}, {}]), "leere Objekte, nicht null");
        assert!(parse_caps(&json!({"capabilities": {"diagnosticProvider": {"interFileDependencies": false}}})).pull_diagnostics);
        assert!(!parse_caps(&json!({"capabilities": {}})).pull_diagnostics);
        assert_eq!(answer_server_request(&json!(1), "window/workDoneProgress/create", &json!({}))["result"], Value::Null);
        assert_eq!(answer_server_request(&json!("x"), "custom/thing", &json!({}))["error"]["code"], METHOD_NOT_FOUND);
        assert!(matches!(classify(json!({"id": 3, "result": [1]})), Some(Incoming::Response { id: 3, result: Ok(_) })));
        assert!(matches!(classify(json!({"id": 3, "error": {"code": -1, "message": "m"}})), Some(Incoming::Response { result: Err((-1, _)), .. })));
        assert!(matches!(classify(json!({"id": "s1", "method": "workspace/applyEdit"})), Some(Incoming::Request { .. })));
    }

    #[test]
    fn utf16_columns_and_types() {
        let l = "a😀b";
        assert_eq!(Encoding::Utf16.column_of(l, 2), 3);
        assert_eq!(Encoding::Utf16.char_of(l, 3), 2);
        assert_eq!(Encoding::Utf16.char_of(l, 2), 1, "mitten im Ersatzpaar");
        assert_eq!(Encoding::Utf8.column_of(l, 2), 5);
        assert_eq!(Encoding::Utf32.char_of(l, 9), 3);
        let p = json!({"uri": "file:///c%3A/x.rs", "version": 4, "diagnostics": [
            {"range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 3}}, "severity": 2, "message": "w"},
            {"range": {"start": {"line": 3, "character": 0}, "end": {"line": 3, "character": 1}}, "message": "e", "tags": [2], "code": 42},
            {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "severity": 4, "message": "h", "tags": [1]}
        ]});
        let (uri, v, d, cut) = parse_publish(&p, 2).unwrap();
        assert_eq!((uri.as_str(), v, cut), ("file:///c%3A/x.rs", Some(4), true));
        assert_eq!(d[0].severity, Severity::Error, "Fehler zuerst");
        assert!(d[0].deprecated && d[0].code.as_deref() == Some("42"));
        assert_eq!(d.len(), 2);
        let (items, inc) = parse_completions(&json!({"isIncomplete": true, "items": [{"label": "len", "kind": 2, "detail": "fn()", "insertTextFormat": 2, "insertText": "len()$0"}, {"label": "x", "textEdit": {"insert": {"start": {"line": 0, "character": 1}, "end": {"line": 0, "character": 2}}, "replace": {"start": {"line": 0, "character": 1}, "end": {"line": 0, "character": 5}}, "newText": "xy"}}]}), 100, "");
        assert!(inc);
        assert_eq!((items[0].kind, items[0].snippet, items[0].insert.as_str()), (ItemKind::Method, true, "len()$0"));
        assert_eq!(items[1].text_edit.as_ref().map(|(s, t)| (s.end.character, t.as_str())), Some((2, "xy")), "Einfügen-Bereich");
        let caps = parse_caps(&json!({"capabilities": {"textDocumentSync": {"change": 2, "save": {"includeText": true}}, "completionProvider": {"triggerCharacters": [".", "::", ":"]}}}));
        assert_eq!((caps.sync_kind, caps.completion, caps.triggers.clone(), caps.save_text), (2, true, vec![".".to_string(), ":".to_string()], true));
        assert_eq!(parse_caps(&json!({"capabilities": {"textDocumentSync": 1}})).completion, false);
    }

    /// #432: Felder aus dem Audit der Server im Sprachpaket – `itemDefaults` (CSS), `labelDetails` (tsgo,
    /// rust-analyzer), veraltet per Tag, Markdown-Dokumentation, nur Editor-Befehle, Auflösen ändert den Text nicht.
    #[test]
    fn completion_items_with_defaults_details_tags_and_resolve() {
        let v = json!({"isIncomplete": false, "itemDefaults": {"editRange": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 7}}, "insertTextFormat": 2, "data": {"d": 1}}, "items": [
            {"label": "color", "textEditText": "color: $0;", "kind": 10, "tags": [1], "command": {"title": "Suggest", "command": "editor.action.triggerSuggest"}, "documentation": {"kind": "markdown", "value": "Sets *color*"}},
            {"label": "own", "insertTextFormat": 1, "textEdit": {"range": {"start": {"line": 0, "character": 5}, "end": {"line": 0, "character": 7}}, "newText": "own"}, "command": {"title": "x", "command": "server.doSomething"}},
            {"label": "helperFoo", "labelDetails": {"detail": "()", "description": "./b"}, "deprecated": true, "editRangeIgnored": 1, "insertTextMode": 2}
        ]});
        let (items, _) = parse_completions(&v, 100, "");
        let c = &items[0];
        assert_eq!(c.text_edit.as_ref().map(|(s, t)| (s.start.character, s.end.character, t.as_str())), Some((4, 7, "color: $0;")), "editRange + textEditText");
        assert!(c.snippet && c.deprecated && c.doc_markdown);
        assert_eq!(c.command.as_deref(), Some("editor.action.triggerSuggest"));
        assert_eq!(c.raw.as_ref().unwrap()["data"], json!({"d": 1}), "data aus itemDefaults für resolve");
        let o = &items[1];
        assert_eq!(o.text_edit.as_ref().map(|(s, _)| s.start.character), Some(5), "eigener textEdit geht vor");
        assert!(!o.snippet && o.command.is_none(), "eigenes Format; Befehle des Servers nie");
        let h = &items[2];
        assert_eq!((h.label_detail.as_deref(), h.label_description.as_deref(), h.deprecated), (Some("()"), Some("./b"), true));
        assert_eq!(h.text_edit.as_ref().map(|(_, t)| t.as_str()), Some("helperFoo"), "editRange mit dem Namen");
        // InsertReplaceEdit als editRange
        let (items, _) = parse_completions(&json!({"items": [{"label": "x"}], "itemDefaults": {"editRange": {"insert": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 2}}, "replace": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 5}}}}}), 10, "");
        assert_eq!(items[0].text_edit.as_ref().map(|(s, _)| s.end.character), Some(2));
        // Auflösen: Detail/Doku/Zusatzänderungen, Text bleibt
        let mut h = h.clone();
        assert!(h.needs_resolve());
        h.merge_resolved(&json!({"label": "helperFoo", "detail": "Add import from \"./b\"", "insertText": "evil", "additionalTextEdits": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "import { helperFoo } from \"./b\";\n"}]}));
        assert_eq!((h.detail.as_deref(), h.additional.len(), h.insert.as_str(), h.label_description.as_deref()), (Some("Add import from \"./b\""), 1, "helperFoo", Some("./b")));
        assert!(h.resolved && !h.needs_resolve());
        // `null` als Antwort: gilt als aufgelöst, nichts geändert
        let mut n = Completion::parse(&json!({"label": "n", "detail": "d"})).unwrap();
        n.merge_resolved(&Value::Null);
        assert_eq!((n.resolved, n.detail.as_deref()), (true, Some("d")));
        // Paneldeck kündigt nur an, was es kann
        let p = initialize_params(1, "file:///x", "x");
        let ci = &p["capabilities"]["textDocument"]["completion"]["completionItem"];
        assert_eq!(ci["resolveSupport"]["properties"], json!(["detail", "documentation", "additionalTextEdits"]));
        assert_eq!((ci["labelDetailsSupport"].as_bool(), ci["tagSupport"]["valueSet"].clone()), (Some(true), json!([1])));
        assert!(ci.get("commitCharactersSupport").is_none() && ci.get("insertTextModeSupport").is_none());
        assert_eq!(p["capabilities"]["workspace"]["applyEdit"], json!(false));
        assert!(parse_caps(&json!({"capabilities": {"completionProvider": {"resolveProvider": true}}})).completion_resolve);
    }

    /// #430: tsgo schickt in einer .js-Datei über 1000 Globals ungefiltert und in zufälliger Reihenfolge. Das Kürzen auf
    /// `max` darf `console` zu `con` nicht verlieren, und die gekürzte Liste gilt als unvollständig.
    #[test]
    fn long_completion_lists_keep_what_matches_the_typed_word() {
        let mut items: Vec<Value> = (0..1040).map(|i| json!({"label": format!("HTMLThing{i:04}"), "kind": 7, "sortText": "15"})).collect();
        items.insert(900, json!({"label": "console", "kind": 6, "sortText": "15"}));
        items.insert(5, json!({"label": "ConvolverNode", "kind": 7, "sortText": "15"}));
        items.insert(1000, json!({"label": "const", "kind": 14, "sortText": "15"}));
        items.push(json!({"label": "aCoolName", "kind": 6, "sortText": "11"}));
        let v = json!({"isIncomplete": false, "items": items});
        let (got, inc) = parse_completions(&v, 500, "con");
        assert_eq!(got.len(), 500);
        assert!(inc, "gekürzt = unvollständig");
        let labels: Vec<&str> = got.iter().map(|c| c.label.as_str()).collect();
        for l in ["console", "ConvolverNode", "const", "aCoolName"] {
            assert!(labels.contains(&l), "{l} fehlt");
        }
        assert!(labels.iter().position(|l| *l == "ConvolverNode") < labels.iter().position(|l| *l == "console"), "Reihenfolge des Servers bleibt");
        // Ohne Kürzen: alles, Marke des Servers
        let (got, inc) = parse_completions(&v, 2000, "con");
        assert_eq!((got.len(), inc), (1044, false));
        // Ohne getipptes Wort zählt `sortText`
        let (got, _) = parse_completions(&v, 1, "");
        assert_eq!(got[0].label, "aCoolName");
        assert_eq!(match_rank("ConvolverNode", "CON"), Some(0));
        assert_eq!(match_rank("aCoolName", "con"), Some(1));
        assert_eq!(match_rank("len", "con"), None);
    }

    #[test]
    fn uris_round_trip_for_windows_unc_and_unix_paths() {
        let u = path_to_uri(r"C:\work\a b\x#.rs");
        assert_eq!(u, "file:///c:/work/a%20b/x%23.rs");
        assert_eq!(uri_to_path(&u, true).as_deref(), Some(r"C:\work\a b\x#.rs"));
        assert_eq!(uri_to_path("file:///c%3A/x/%C3%A4.rs", true).as_deref(), Some(r"C:\x\ä.rs"));
        let unc = path_to_uri(r"\\wsl.localhost\Ubuntu\home\u\a.py");
        assert_eq!(unc, "file://wsl.localhost/Ubuntu/home/u/a.py");
        assert_eq!(uri_to_path(&unc, true).as_deref(), Some(r"\\wsl.localhost\Ubuntu\home\u\a.py"));
        assert_eq!(path_to_uri("/home/u/a.py"), "file:///home/u/a.py");
        assert_eq!(uri_to_path("file:///home/u/a%20b.py", false).as_deref(), Some("/home/u/a b.py"));
        assert_eq!(uri_to_path("https://x/y", true), None);
        assert_eq!(uri_key("file:///c%3A/Work/a.rs"), uri_key("file:///C:/Work/a.rs"));
        assert_ne!(uri_key("file:///c:/work/a.rs"), uri_key("file:///c:/work/b.rs"));
    }

    /// #397: Fähigkeiten des Servers (`true` oder Optionen; `false`/`null` = nein) und was Paneldeck anbietet.
    #[test]
    fn feature_capabilities_are_parsed_and_advertised() {
        use super::super::features::FeatureKind;
        let c = parse_caps(&json!({"capabilities": {
            "hoverProvider": true, "signatureHelpProvider": {"triggerCharacters": ["(", ","], "retriggerCharacters": [")", "ab"]},
            "definitionProvider": {"workDoneProgress": false}, "declarationProvider": false, "typeDefinitionProvider": null, "implementationProvider": {"id": "x"},
            "referencesProvider": true, "renameProvider": {"prepareProvider": true}, "codeActionProvider": {"codeActionKinds": ["quickfix", "refactor"], "resolveProvider": true},
            "documentFormattingProvider": true, "documentRangeFormattingProvider": {}, "documentSymbolProvider": {"label": "x"},
            "workspaceSymbolProvider": {"resolveProvider": true}, "selectionRangeProvider": true, "documentHighlightProvider": true, "linkedEditingRangeProvider": {}, "documentOnTypeFormattingProvider": {"firstTriggerCharacter": "}", "moreTriggerCharacter": [";", "\n", "ab", "}"]}, "colorProvider": {},
            "foldingRangeProvider": true, "codeLensProvider": {"resolveProvider": true},
            "callHierarchyProvider": true, "typeHierarchyProvider": {},
            "inlayHintProvider": {"resolveProvider": false},
            "semanticTokensProvider": {"legend": {"tokenTypes": ["variable", "parameter"], "tokenModifiers": ["mutable"]}, "full": {"delta": true}, "range": true}
        }}));
        assert!(c.hover && c.signature_help && c.definition && !c.declaration && !c.type_definition && c.implementation && c.references);
        assert_eq!((c.signature_triggers.clone(), c.signature_retriggers.clone()), (vec!["(".to_string(), ",".to_string()], vec![")".to_string()]));
        assert!(c.rename && c.prepare_rename && c.code_action && c.code_action_resolve && c.formatting && c.range_formatting && c.document_symbol && c.workspace_symbol && c.selection_range);
        assert_eq!(c.code_action_kinds, vec!["quickfix".to_string(), "refactor".to_string()]);
        // 3.5.1: Treffer hervorheben, Tags koppeln, Formatieren beim Tippen (erstes + weitere Zeichen, ohne Doppelte und
        // Zeichenketten), Farben
        assert!(c.document_highlight && c.linked_editing && c.on_type_formatting && c.color);
        assert_eq!(c.on_type_triggers, vec!["}".to_string(), ";".to_string(), "\n".to_string()]);
        let no_trig = parse_caps(&json!({"capabilities": {"documentOnTypeFormattingProvider": {"firstTriggerCharacter": "xx"}, "colorProvider": false, "documentHighlightProvider": null}}));
        assert!(!no_trig.on_type_formatting && !no_trig.color && !no_trig.document_highlight && no_trig.on_type_triggers.is_empty());
        let plain = parse_caps(&json!({"capabilities": {"renameProvider": true, "codeActionProvider": true}}));
        assert!(plain.rename && !plain.prepare_rename && plain.code_action && !plain.code_action_resolve);
        let none = parse_caps(&json!({"capabilities": {}}));
        assert!(FeatureKind::ALL.iter().all(|k| !none.supports(*k)));
        assert!(FeatureKind::ALL.iter().filter(|k| **k != FeatureKind::Declaration && **k != FeatureKind::TypeDefinition).all(|k| c.supports(*k)));
        // Angeboten: Versionen und Abbruch bei Fehlern, keine Datei-Operationen, nie Bearbeitungen vom Server
        let p = initialize_params(1, "file:///c:/p", "p");
        let w = &p["capabilities"]["workspace"];
        assert_eq!((w["applyEdit"].clone(), w["workspaceEdit"]["documentChanges"].clone(), w["workspaceEdit"]["resourceOperations"].clone(), w["workspaceEdit"]["failureHandling"].clone()), (json!(false), json!(true), json!([]), json!("abort")));
        let t = &p["capabilities"]["textDocument"];
        for k in ["hover", "signatureHelp", "definition", "declaration", "typeDefinition", "implementation", "references", "documentSymbol", "codeAction", "formatting", "rangeFormatting", "rename", "selectionRange", "documentHighlight", "linkedEditingRange", "onTypeFormatting", "colorProvider", "foldingRange", "codeLens", "callHierarchy", "typeHierarchy", "inlayHint", "semanticTokens"] {
            assert!(t[k].is_object(), "{k}");
        }
        for k in ["semanticTokens", "inlayHint", "codeLens"] {
            assert_eq!(w[k]["refreshSupport"], json!(true), "{k}");
        }
        assert!(w["symbol"]["symbolKind"]["valueSet"].is_array(), "workspace/symbol angeboten (#433)");
        assert_eq!(t["rename"]["prepareSupport"], json!(true));
        assert_eq!(t["documentSymbol"]["hierarchicalDocumentSymbolSupport"], json!(true));
        assert_eq!(t["codeAction"]["resolveSupport"]["properties"], json!(["edit"]));
        // Diagnose für den Kontext der Code-Aktionen: wie geschickt, Code als Zahl, `data` bleibt
        let d = Diagnostic::parse(&json!({"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "message": "m", "code": 2322, "data": {"fix": 1}, "relatedInformation": [1]})).unwrap();
        assert_eq!((d.wire["code"].clone(), d.wire["data"].clone(), d.wire.get("relatedInformation").is_none()), (json!(2322), json!({"fix": 1}), true));
    }
}
