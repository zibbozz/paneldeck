//! Weitere Anfragen des Smart-Modus (#397, 3.5.0): Hover, Signaturhilfe, Gehe zu Definition/Deklaration/Typ/
//! Implementierung, Verweise, Umbenennen (mit Vorprüfung), Code-Aktionen (Quick-Fixes, samt `codeAction/resolve`),
//! Formatieren über den Server und Gliederung; ab 3.5.1 (#434, #436, #437) Vorkommen hervorheben, gekoppelte Bereiche
//! (Tags), Formatieren beim Tippen und Farben. Hier nur die Arten, die Ergebnistypen und robuste Leser der Antworten
//! (alle Formen aus LSP 3.17, Grenzen gegen riesige Antworten) – kein egui, keine Fäden. Bearbeitungen prüft
//! [`super::edit`]; nichts davon schreibt auf die Platte, und Befehle (`command`) führt Paneldeck nie aus.

use super::edit::{EditPlan, EditScope, Refusal, TextEdit};
use super::proto::{Encoding, Span};
use serde_json::Value;
use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;

/// Höchstlänge der Texte (Hover, Dokumentation) je Antwort.
pub const MAX_CONTENT: usize = 64 * 1024;
pub const MAX_LOCATIONS: usize = 10_000;
pub const MAX_SYMBOLS: usize = 20_000;
const MAX_SYMBOL_DEPTH: usize = 64;
pub const MAX_CODE_ACTIONS: usize = 500;
/// Höchstlänge von Namen, Titeln, Signaturen.
pub(crate) const MAX_NAME: usize = 4000;
/// Größte Code-Aktion, die für `codeAction/resolve` aufbewahrt wird (Bytes als JSON).
const MAX_RAW_ACTION: usize = 1024 * 1024;

/// Die Anfragen aus #397.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FeatureKind {
    Hover,
    SignatureHelp,
    Definition,
    Declaration,
    TypeDefinition,
    Implementation,
    References,
    PrepareRename,
    Rename,
    CodeAction,
    CodeActionResolve,
    Formatting,
    RangeFormatting,
    DocumentSymbol,
    /// `workspace/symbol` (#433): Symbole im ganzen Projekt suchen (kein Dokument).
    WorkspaceSymbol,
    /// `textDocument/selectionRange` (#435): Auswahl erweitern/verkleinern.
    SelectionRange,
    // Ab 3.5.1 (#434, #436, #437)
    DocumentHighlight,
    LinkedEditingRange,
    OnTypeFormatting,
    DocumentColor,
    ColorPresentation,
    // Ab 3.12.0 (#443): Faltbereiche.
    FoldingRange,
    // #438: Code-Lens (nur Anzeige und eigene Befehle).
    CodeLens,
    CodeLensResolve,
    // #439: Aufruf- und Typhierarchie.
    CallHierarchyPrepare,
    CallIncoming,
    CallOutgoing,
    TypeHierarchyPrepare,
    TypeSupertypes,
    TypeSubtypes,
    // #441, #442: Inlay-Hinweise, semantische Tokens.
    InlayHint,
    SemanticFull,
    SemanticDelta,
    SemanticRange,
}

impl FeatureKind {
    pub const ALL: [FeatureKind; 34] = [
        FeatureKind::Hover,
        FeatureKind::SignatureHelp,
        FeatureKind::Definition,
        FeatureKind::Declaration,
        FeatureKind::TypeDefinition,
        FeatureKind::Implementation,
        FeatureKind::References,
        FeatureKind::PrepareRename,
        FeatureKind::Rename,
        FeatureKind::CodeAction,
        FeatureKind::CodeActionResolve,
        FeatureKind::Formatting,
        FeatureKind::RangeFormatting,
        FeatureKind::DocumentSymbol,
        FeatureKind::WorkspaceSymbol,
        FeatureKind::SelectionRange,
        FeatureKind::DocumentHighlight,
        FeatureKind::LinkedEditingRange,
        FeatureKind::OnTypeFormatting,
        FeatureKind::DocumentColor,
        FeatureKind::ColorPresentation,
        FeatureKind::FoldingRange,
        FeatureKind::CodeLens,
        FeatureKind::CodeLensResolve,
        FeatureKind::CallHierarchyPrepare,
        FeatureKind::CallIncoming,
        FeatureKind::CallOutgoing,
        FeatureKind::TypeHierarchyPrepare,
        FeatureKind::TypeSupertypes,
        FeatureKind::TypeSubtypes,
        FeatureKind::InlayHint,
        FeatureKind::SemanticFull,
        FeatureKind::SemanticDelta,
        FeatureKind::SemanticRange,
    ];

    pub fn method(self) -> &'static str {
        match self {
            FeatureKind::Hover => "textDocument/hover",
            FeatureKind::SignatureHelp => "textDocument/signatureHelp",
            FeatureKind::Definition => "textDocument/definition",
            FeatureKind::Declaration => "textDocument/declaration",
            FeatureKind::TypeDefinition => "textDocument/typeDefinition",
            FeatureKind::Implementation => "textDocument/implementation",
            FeatureKind::References => "textDocument/references",
            FeatureKind::PrepareRename => "textDocument/prepareRename",
            FeatureKind::Rename => "textDocument/rename",
            FeatureKind::CodeAction => "textDocument/codeAction",
            FeatureKind::CodeActionResolve => "codeAction/resolve",
            FeatureKind::Formatting => "textDocument/formatting",
            FeatureKind::RangeFormatting => "textDocument/rangeFormatting",
            FeatureKind::DocumentSymbol => "textDocument/documentSymbol",
            FeatureKind::WorkspaceSymbol => "workspace/symbol",
            FeatureKind::SelectionRange => "textDocument/selectionRange",
            FeatureKind::DocumentHighlight => "textDocument/documentHighlight",
            FeatureKind::LinkedEditingRange => "textDocument/linkedEditingRange",
            FeatureKind::OnTypeFormatting => "textDocument/onTypeFormatting",
            FeatureKind::DocumentColor => "textDocument/documentColor",
            FeatureKind::ColorPresentation => "textDocument/colorPresentation",
            FeatureKind::FoldingRange => "textDocument/foldingRange",
            FeatureKind::CodeLens => "textDocument/codeLens",
            FeatureKind::CodeLensResolve => "codeLens/resolve",
            FeatureKind::CallHierarchyPrepare => "textDocument/prepareCallHierarchy",
            FeatureKind::CallIncoming => "callHierarchy/incomingCalls",
            FeatureKind::CallOutgoing => "callHierarchy/outgoingCalls",
            FeatureKind::TypeHierarchyPrepare => "textDocument/prepareTypeHierarchy",
            FeatureKind::TypeSupertypes => "typeHierarchy/supertypes",
            FeatureKind::TypeSubtypes => "typeHierarchy/subtypes",
            FeatureKind::InlayHint => "textDocument/inlayHint",
            FeatureKind::SemanticFull => "textDocument/semanticTokens/full",
            FeatureKind::SemanticDelta => "textDocument/semanticTokens/full/delta",
            FeatureKind::SemanticRange => "textDocument/semanticTokens/range",
        }
    }

    /// Kurze Anfragen beim Zeigen/Tippen: Zeitgrenze wie das Vervollständigen; die übrigen (Projekt durchsuchen,
    /// Umbenennen, Formatieren, Gliederung) bekommen die längere ([`super::client::ClientLimits::request_timeout`]).
    pub fn interactive(self) -> bool {
        matches!(
            self,
            FeatureKind::Hover | FeatureKind::SignatureHelp | FeatureKind::PrepareRename | FeatureKind::CodeAction | FeatureKind::SelectionRange | FeatureKind::DocumentHighlight | FeatureKind::LinkedEditingRange | FeatureKind::OnTypeFormatting | FeatureKind::ColorPresentation
        )
    }

    /// Das Ergebnis kann Text ändern (`WorkspaceEdit`): Stände aller offenen Dokumente beim Fragen merken.
    pub(crate) fn edits_workspace(self) -> bool {
        matches!(self, FeatureKind::Rename | FeatureKind::CodeAction | FeatureKind::CodeActionResolve)
    }
}

/// Text auf `max` Bytes kürzen (an einer Zeichengrenze, mit `…`).
pub(crate) fn cap(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut c = max;
    while !s.is_char_boundary(c) {
        c -= 1;
    }
    format!("{}…", &s[..c])
}

// ------------------------------------------------------------------------------------------------ Inhalte

/// Ein Stück Text eines Servers (Hover, Dokumentation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Markdown(String),
    Plain(String),
    /// `MarkedString` mit Sprache (= Codeblock in Markdown).
    Code { language: String, value: String },
}

/// `MarkupContent`, `MarkedString` (Text = Markdown, `{language, value}`) oder eine Liste davon.
pub fn parse_content(v: &Value) -> Vec<Content> {
    let mut out = Vec::new();
    let mut budget = MAX_CONTENT;
    content_into(v, &mut out, &mut budget, 0);
    out
}

fn content_into(v: &Value, out: &mut Vec<Content>, budget: &mut usize, depth: u32) {
    if depth > 2 || *budget == 0 {
        return;
    }
    let mut take = |s: &str| {
        let t = cap(s, *budget);
        *budget = budget.saturating_sub(s.len());
        t
    };
    let piece = match v {
        Value::String(s) if !s.trim().is_empty() => Content::Markdown(take(s)),
        Value::Array(a) => {
            for x in a.iter().take(100) {
                content_into(x, out, budget, depth + 1);
            }
            return;
        }
        Value::Object(o) => {
            let Some(val) = o.get("value").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else { return };
            if let Some(lang) = o.get("language").and_then(Value::as_str) {
                Content::Code { language: lang.chars().take(100).collect(), value: take(val) }
            } else if o.get("kind").and_then(Value::as_str) == Some("markdown") {
                Content::Markdown(take(val))
            } else {
                Content::Plain(take(val))
            }
        }
        _ => return,
    };
    out.push(piece);
}

/// Ergebnis von `textDocument/hover`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hover {
    pub contents: Vec<Content>,
    /// Bereich, auf den sich der Hover bezieht (Server-Kodierung).
    pub range: Option<Span>,
}

/// `null` bzw. leerer Inhalt = kein Hover.
pub fn parse_hover(v: &Value) -> Option<Hover> {
    let contents = parse_content(v.get("contents")?);
    (!contents.is_empty()).then(|| Hover { contents, range: v.get("range").and_then(Span::parse) })
}

// ------------------------------------------------------------------------------------------------ Signaturhilfe

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parameter {
    pub label: String,
    /// Zeichenbereich in [`Signature::label`] (zum Hervorheben), falls bestimmbar.
    pub range: Option<Range<usize>>,
    pub documentation: Vec<Content>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub label: String,
    pub documentation: Vec<Content>,
    pub parameters: Vec<Parameter>,
    /// Eigener aktiver Parameter der Signatur (geht vor dem der Hilfe).
    pub active_parameter: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureHelp {
    pub signatures: Vec<Signature>,
    /// Gültiger Index in `signatures`.
    pub active_signature: usize,
    /// Aktiver Parameter der aktiven Signatur (gültig oder `None`).
    pub active_parameter: Option<usize>,
}

/// Zeichenbereich von `needle` in `hay` ab Zeichen `from`.
fn find_chars(hay: &str, needle: &str, from: usize) -> Option<Range<usize>> {
    if needle.is_empty() {
        return None;
    }
    let b = hay.char_indices().nth(from).map(|(i, _)| i)?;
    let at = hay[b..].find(needle)? + b;
    let s = hay[..at].chars().count();
    Some(s..s + needle.chars().count())
}

fn parse_signature(v: &Value, enc: Encoding) -> Option<Signature> {
    let label = cap(v.get("label")?.as_str()?, MAX_NAME);
    let units = enc.column_of(&label, usize::MAX) as u64;
    let mut from = 0usize;
    let mut parameters = Vec::new();
    for p in v.get("parameters").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]).iter().take(100) {
        let documentation = p.get("documentation").map(parse_content).unwrap_or_default();
        let (text, range) = match p.get("label") {
            Some(Value::String(s)) => {
                let r = find_chars(&label, s, from);
                if let Some(r) = &r {
                    from = r.end;
                }
                (cap(s, MAX_NAME), r)
            }
            // Versatz [Anfang, Ende) in der Signatur, in der Kodierung der Positionen.
            Some(Value::Array(a)) if a.len() == 2 => match (a[0].as_u64(), a[1].as_u64()) {
                (Some(s), Some(e)) if s <= e && e <= units => {
                    let r = enc.char_of(&label, s as u32)..enc.char_of(&label, e as u32);
                    from = r.end;
                    (label.chars().skip(r.start).take(r.len()).collect(), Some(r))
                }
                _ => (String::new(), None),
            },
            // Unbrauchbar: als leerer Parameter behalten, damit die Indizes stimmen.
            _ => (String::new(), None),
        };
        parameters.push(Parameter { label: text, range, documentation });
    }
    let active_parameter = v.get("activeParameter").and_then(Value::as_u64).map(|n| n as usize).filter(|n| *n < parameters.len());
    Some(Signature { label, documentation: v.get("documentation").map(parse_content).unwrap_or_default(), parameters, active_parameter })
}

/// `null` bzw. ohne Signaturen = keine Hilfe. Aktive Signatur außerhalb = 0, aktiver Parameter außerhalb = 0 (LSP).
pub fn parse_signature_help(v: &Value, enc: Encoding) -> Option<SignatureHelp> {
    let signatures: Vec<Signature> = v.get("signatures")?.as_array()?.iter().take(50).filter_map(|s| parse_signature(s, enc)).collect();
    if signatures.is_empty() {
        return None;
    }
    let active_signature = v.get("activeSignature").and_then(Value::as_u64).map(|n| n as usize).filter(|n| *n < signatures.len()).unwrap_or(0);
    let sig = &signatures[active_signature];
    let n = sig.parameters.len();
    let active_parameter = match sig.active_parameter.or_else(|| v.get("activeParameter").and_then(Value::as_u64).map(|n| n as usize)) {
        _ if n == 0 => None,
        Some(i) if i < n => Some(i),
        _ => Some(0),
    };
    Some(SignatureHelp { signatures, active_signature, active_parameter })
}

// ------------------------------------------------------------------------------------------------ Orte

/// Ein Ziel (Definition, Verweis …).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    /// Adresse, wie der Server sie nannte.
    pub uri: String,
    /// Pfad für den Editor (WSL: `\\wsl.localhost\…`); `None` = nicht zu öffnen (anderes Schema, Netzwerkpfad …).
    pub path: Option<PathBuf>,
    /// Unter der Projektwurzel des Servers (sonst z. B. Bibliotheken, nur zum Lesen).
    pub inside_root: bool,
    /// Ganzer Bereich des Ziels (Server-Kodierung).
    pub range: Span,
    /// Zu markierender Teil (`targetSelectionRange`; bei `Location` = `range`).
    pub selection: Span,
    /// Bereich im Ausgangsdokument, auf den sich das Ziel bezieht (`originSelectionRange`).
    pub origin: Option<Span>,
}

/// `Location`, `Location[]`, `LocationLink[]` oder `null`; doppelte Ziele fallen weg.
pub fn parse_locations(v: &Value, scope: Option<&EditScope>) -> Vec<Location> {
    let items: Vec<&Value> = match v {
        Value::Array(a) => a.iter().collect(),
        Value::Object(_) => vec![v],
        _ => Vec::new(),
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for it in items.into_iter().take(MAX_LOCATIONS) {
        let (uri, range, selection, origin) = if let Some(u) = it.get("targetUri").and_then(Value::as_str) {
            let Some(range) = it.get("targetRange").and_then(Span::parse) else { continue };
            (u, range, it.get("targetSelectionRange").and_then(Span::parse).unwrap_or(range), it.get("originSelectionRange").and_then(Span::parse))
        } else {
            let (Some(u), Some(range)) = (it.get("uri").and_then(Value::as_str), it.get("range").and_then(Span::parse)) else { continue };
            (u, range, range, None)
        };
        if !seen.insert((uri.to_string(), range.start, range.end)) {
            continue;
        }
        let (path, inside_root) = super::edit::locate(scope, uri);
        out.push(Location { uri: cap(uri, MAX_NAME), path, inside_root, range, selection, origin });
    }
    out
}

// ------------------------------------------------------------------------------------------------ Gliederung

/// Art eines Symbols (LSP `SymbolKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SymbolKind {
    #[default]
    File,
    Module,
    Namespace,
    Package,
    Class,
    Method,
    Property,
    Field,
    Constructor,
    Enum,
    Interface,
    Function,
    Variable,
    Constant,
    String,
    Number,
    Boolean,
    Array,
    Object,
    Key,
    Null,
    EnumMember,
    Struct,
    Event,
    Operator,
    TypeParameter,
}

impl SymbolKind {
    pub fn from_num(n: i64) -> SymbolKind {
        use SymbolKind::*;
        const ALL: [SymbolKind; 26] = [File, Module, Namespace, Package, Class, Method, Property, Field, Constructor, Enum, Interface, Function, Variable, Constant, String, Number, Boolean, Array, Object, Key, Null, EnumMember, Struct, Event, Operator, TypeParameter];
        ALL.get((n - 1).max(0) as usize).copied().unwrap_or(Variable)
    }
}

/// Ein Eintrag der Gliederung.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub detail: Option<String>,
    pub kind: SymbolKind,
    pub deprecated: bool,
    /// Ganzer Bereich (Server-Kodierung).
    pub range: Span,
    /// Name des Symbols (zum Hinspringen).
    pub selection: Span,
    /// `SymbolInformation`: umgebendes Symbol (flache Liste).
    pub container: Option<String>,
    /// `SymbolInformation`: Adresse (kann eine andere Datei sein).
    pub uri: Option<String>,
    pub children: Vec<Symbol>,
}

/// `DocumentSymbol[]` (verschachtelt) oder `SymbolInformation[]` (flach); `bool` = gekürzt (Grenze).
pub fn parse_symbols(v: &Value) -> (Vec<Symbol>, bool) {
    let Some(a) = v.as_array() else { return (Vec::new(), false) };
    let (mut count, mut cut) = (0usize, false);
    let out = symbols_of(a, 0, &mut count, &mut cut);
    (out, cut)
}

fn symbols_of(a: &[Value], depth: usize, count: &mut usize, cut: &mut bool) -> Vec<Symbol> {
    let mut out = Vec::new();
    for s in a {
        if *count >= MAX_SYMBOLS {
            *cut = true;
            break;
        }
        let Some(name) = s.get("name").and_then(Value::as_str) else { continue };
        let kind = SymbolKind::from_num(s.get("kind").and_then(Value::as_i64).unwrap_or(13));
        let deprecated = s.get("deprecated").and_then(Value::as_bool) == Some(true) || s.get("tags").and_then(Value::as_array).is_some_and(|t| t.iter().any(|x| x.as_i64() == Some(1)));
        let text = |k: &str| s.get(k).and_then(Value::as_str).map(|x| cap(x, MAX_NAME));
        if let Some(loc) = s.get("location") {
            let Some(range) = loc.get("range").and_then(Span::parse) else { continue };
            *count += 1;
            out.push(Symbol { name: cap(name, MAX_NAME), detail: None, kind, deprecated, range, selection: range, container: text("containerName"), uri: loc.get("uri").and_then(Value::as_str).map(|u| cap(u, MAX_NAME)), children: Vec::new() });
            continue;
        }
        let Some(range) = s.get("range").and_then(Span::parse) else { continue };
        *count += 1;
        let kids = s.get("children").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
        let children = if depth < MAX_SYMBOL_DEPTH {
            symbols_of(kids, depth + 1, count, cut)
        } else {
            *cut |= !kids.is_empty();
            Vec::new()
        };
        out.push(Symbol { name: cap(name, MAX_NAME), detail: text("detail"), kind, deprecated, range, selection: s.get("selectionRange").and_then(Span::parse).unwrap_or(range), container: None, uri: None, children });
    }
    out
}

// ------------------------------------------------------------------------------------------------ Symbole im Projekt (#433)

/// Treffer von `workspace/symbol`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSymbol {
    pub name: String,
    pub kind: SymbolKind,
    pub deprecated: bool,
    /// Umgebendes Symbol (Klasse, Modul …), wenn der Server es nennt.
    pub container: Option<String>,
    /// Ziel; ohne Bereich (`WorkspaceSymbol` mit nur einer Adresse) springt Paneldeck an den Anfang der Datei.
    pub loc: Location,
}

/// Höchstzahl Treffer je Antwort.
pub const MAX_WORKSPACE_SYMBOLS: usize = 1000;

/// `SymbolInformation[]` bzw. `WorkspaceSymbol[]` (Ort mit oder ohne Bereich) oder `null`; Ziele ohne erlaubten Pfad
/// (anderes Schema, Netzwerk) fallen weg. `bool` = gekürzt.
pub fn parse_workspace_symbols(v: &Value, scope: Option<&EditScope>) -> (Vec<WorkspaceSymbol>, bool) {
    let Some(a) = v.as_array() else { return (Vec::new(), false) };
    let mut out = Vec::new();
    let cut = a.len() > MAX_WORKSPACE_SYMBOLS;
    for s in a.iter().take(MAX_WORKSPACE_SYMBOLS) {
        let Some(name) = s.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) else { continue };
        let Some(loc) = s.get("location") else { continue };
        let Some(uri) = loc.get("uri").and_then(Value::as_str) else { continue };
        let range = loc.get("range").and_then(Span::parse).unwrap_or_default();
        let (path, inside_root) = super::edit::locate(scope, uri);
        if path.is_none() {
            continue;
        }
        let kind = SymbolKind::from_num(s.get("kind").and_then(Value::as_i64).unwrap_or(13));
        let deprecated = s.get("deprecated").and_then(Value::as_bool) == Some(true) || s.get("tags").and_then(Value::as_array).is_some_and(|t| t.iter().any(|x| x.as_i64() == Some(1)));
        let container = s.get("containerName").and_then(Value::as_str).filter(|c| !c.is_empty()).map(|c| cap(c, MAX_NAME));
        out.push(WorkspaceSymbol { name: cap(name, MAX_NAME), kind, deprecated, container, loc: Location { uri: cap(uri, MAX_NAME), path, inside_root, range, selection: range, origin: None } });
    }
    (out, cut)
}

// ------------------------------------------------------------------------------------------------ Auswahl erweitern (#435)

/// Höchstzahl Stufen einer Auswahlkette.
const MAX_SELECTION_CHAIN: usize = 64;

/// Antwort von `textDocument/selectionRange` für eine Stelle: die Bereiche von innen nach außen (`SelectionRange` mit
/// `parent`-Kette); gleiche und nicht umschließende Stufen fallen weg, damit jede Stufe die vorige ganz enthält.
pub fn parse_selection_chain(v: &Value) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    let mut at = v.as_array().and_then(|a| a.first()).or(Some(v)).filter(|x| x.is_object());
    while let Some(n) = at {
        if out.len() >= MAX_SELECTION_CHAIN {
            break;
        }
        let Some(r) = n.get("range").and_then(Span::parse) else { break };
        let ok = match out.last() {
            None => true,
            Some(p) => r != *p && r.start <= p.start && p.end <= r.end,
        };
        if ok {
            out.push(r);
        }
        at = n.get("parent").filter(|p| p.is_object());
    }
    out
}

// ------------------------------------------------------------------------------------------------ Code-Aktionen

/// Befehl einer Code-Aktion (wird nie ausgeführt; nur zur Anzeige).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub title: String,
    pub command: String,
}

/// Eine Code-Aktion (Quick-Fix, Refactoring …).
#[derive(Clone, Debug, PartialEq)]
pub struct CodeAction {
    pub title: String,
    /// `quickfix`, `refactor.extract` …
    pub kind: Option<String>,
    pub preferred: bool,
    /// Vom Server abgeschaltet (Grund).
    pub disabled: Option<String>,
    /// Geprüfte Bearbeitung (`None` = keine bzw. erst über `codeAction/resolve`).
    pub edit: Option<Result<EditPlan, Refusal>>,
    /// Befehl des Servers – Paneldeck führt keine Befehle aus (`workspace/executeCommand` abgelehnt).
    pub command: Option<Command>,
    /// Kann über `codeAction/resolve` vervollständigt werden (Server kann es, Aktion ohne Bearbeitung).
    pub resolvable: bool,
    /// Die Aktion, wie der Server sie schickte (für `codeAction/resolve`).
    pub(crate) raw: Option<Value>,
}

impl CodeAction {
    /// So anwendbar: nicht abgeschaltet, ohne Befehl und mit einer anwendbaren Bearbeitung.
    pub fn applicable(&self) -> bool {
        self.disabled.is_none() && self.command.is_none() && matches!(&self.edit, Some(Ok(p)) if p.applicable())
    }
}

/// `(Command | CodeAction)[]` bzw. `null`. `plan` prüft eine Bearbeitung, `resolve` = Server kann `codeAction/resolve`.
pub fn parse_code_actions(v: &Value, plan: &mut dyn FnMut(&Value) -> Result<EditPlan, Refusal>, resolve: bool) -> Vec<CodeAction> {
    let Some(a) = v.as_array() else { return Vec::new() };
    a.iter().take(MAX_CODE_ACTIONS).filter_map(|x| parse_code_action(x, plan, resolve)).collect()
}

/// Eine Code-Aktion (auch ein bloßer `Command`).
pub fn parse_code_action(v: &Value, plan: &mut dyn FnMut(&Value) -> Result<EditPlan, Refusal>, resolve: bool) -> Option<CodeAction> {
    let title = cap(v.get("title")?.as_str()?, MAX_NAME);
    // Bloßer Befehl: `command` ist eine Zeichenkette.
    if let Some(cmd) = v.get("command").and_then(Value::as_str) {
        return Some(CodeAction { title: title.clone(), kind: None, preferred: false, disabled: None, edit: None, command: Some(Command { title, command: cap(cmd, MAX_NAME) }), resolvable: false, raw: None });
    }
    let command = v.get("command").and_then(|c| Some(Command { title: cap(c.get("title")?.as_str()?, MAX_NAME), command: cap(c.get("command")?.as_str()?, MAX_NAME) }));
    let edit = v.get("edit").filter(|e| !e.is_null()).map(|e| plan(e));
    let raw = serde_json::to_vec(v).ok().filter(|b| b.len() <= MAX_RAW_ACTION).map(|_| v.clone());
    Some(CodeAction {
        title,
        kind: v.get("kind").and_then(Value::as_str).map(|k| cap(k, 200)),
        preferred: v.get("isPreferred").and_then(Value::as_bool).unwrap_or(false),
        disabled: v.get("disabled").map(|d| d.get("reason").and_then(Value::as_str).map(|r| cap(r, MAX_NAME)).unwrap_or_default()),
        resolvable: resolve && edit.is_none() && raw.is_some(),
        edit,
        command,
        raw,
    })
}

// ------------------------------------------------------------------------------------------------ Hervorheben (#434)

/// Höchstzahl hervorgehobener Vorkommen je Antwort.
pub const MAX_HIGHLIGHTS: usize = 5_000;

/// Art eines Vorkommens (LSP `DocumentHighlightKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HighlightKind {
    #[default]
    Text,
    Read,
    Write,
}

/// Ein hervorzuhebendes Vorkommen (Server-Kodierung).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Highlight {
    pub range: Span,
    pub kind: HighlightKind,
}

/// `DocumentHighlight[]` bzw. `null`; ohne Art gilt Text, unbekannte Arten ebenso.
pub fn parse_highlights(v: &Value) -> Vec<Highlight> {
    let Some(a) = v.as_array() else { return Vec::new() };
    a.iter()
        .take(MAX_HIGHLIGHTS)
        .filter_map(|h| {
            let range = h.get("range").and_then(Span::parse)?;
            let kind = match h.get("kind").and_then(Value::as_u64) {
                Some(2) => HighlightKind::Read,
                Some(3) => HighlightKind::Write,
                _ => HighlightKind::Text,
            };
            Some(Highlight { range, kind })
        })
        .collect()
}

// ------------------------------------------------------------------------------------------------ Gekoppelte Bereiche (#436)

/// Höchstzahl gekoppelter Bereiche (Start- und End-Tag, selten mehr).
pub const MAX_LINKED: usize = 16;

/// Ergebnis von `textDocument/linkedEditingRange`: Bereiche, die beim Tippen gleich bleiben.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedRanges {
    pub ranges: Vec<Span>,
    /// Regulärer Ausdruck, dem der Inhalt der Bereiche genügen muss (fehlt = Wortzeichen und `-`, `:`, `.`).
    pub word_pattern: Option<String>,
}

/// `null` bzw. weniger als zwei Bereiche = nichts zu koppeln.
pub fn parse_linked_ranges(v: &Value) -> Option<LinkedRanges> {
    let ranges: Vec<Span> = v.get("ranges")?.as_array()?.iter().take(MAX_LINKED).filter_map(Span::parse).collect();
    (ranges.len() >= 2).then(|| LinkedRanges { ranges, word_pattern: v.get("wordPattern").and_then(Value::as_str).filter(|p| !p.is_empty() && p.len() <= 500).map(str::to_string) })
}

// ------------------------------------------------------------------------------------------------ Farben (#437)

/// Höchstzahl Farbwerte je Antwort.
pub const MAX_COLORS: usize = 5_000;

/// Farbe des Servers: Anteile 0 bis 1 (sRGB, nicht vormultipliziert).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub alpha: f32,
}

impl Rgba {
    fn parse(v: &Value) -> Option<Rgba> {
        let f = |k: &str| v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite()).map(|x| x.clamp(0.0, 1.0) as f32);
        Some(Rgba { red: f("red")?, green: f("green")?, blue: f("blue")?, alpha: f("alpha").unwrap_or(1.0) })
    }

    /// Für `colorPresentation`.
    pub fn json(&self) -> Value {
        serde_json::json!({"red": self.red, "green": self.green, "blue": self.blue, "alpha": self.alpha})
    }

    /// Als 8-Bit-Werte (rot, grün, blau, Deckkraft).
    pub fn bytes(&self) -> [u8; 4] {
        let b = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
        [b(self.red), b(self.green), b(self.blue), b(self.alpha)]
    }

    pub fn from_bytes(c: [u8; 4]) -> Rgba {
        let f = |x: u8| x as f32 / 255.0;
        Rgba { red: f(c[0]), green: f(c[1]), blue: f(c[2]), alpha: f(c[3]) }
    }
}

/// Ein Farbwert im Text (Server-Kodierung).
#[derive(Clone, Debug, PartialEq)]
pub struct ColorInfo {
    pub range: Span,
    pub color: Rgba,
}

/// `ColorInformation[]` bzw. `null`.
pub fn parse_colors(v: &Value) -> Vec<ColorInfo> {
    let Some(a) = v.as_array() else { return Vec::new() };
    a.iter().take(MAX_COLORS).filter_map(|c| Some(ColorInfo { range: c.get("range").and_then(Span::parse)?, color: Rgba::parse(c.get("color")?)? })).collect()
}

/// Eine Schreibweise der Farbe (`colorPresentation`): Beschriftung und – falls der Server sie nennt – die Ersetzung.
/// `additionalTextEdits` (z. B. Importe) übernimmt Paneldeck nicht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorPresentation {
    pub label: String,
    pub edit: Option<TextEdit>,
}

/// `ColorPresentation[]` bzw. `null` (höchstens 20).
pub fn parse_color_presentations(v: &Value) -> Vec<ColorPresentation> {
    let Some(a) = v.as_array() else { return Vec::new() };
    a.iter()
        .take(20)
        .filter_map(|p| {
            let label = cap(p.get("label")?.as_str()?, 200);
            let edit = p.get("textEdit").and_then(TextEdit::parse).map(|mut e| {
                e.new_text = cap(&e.new_text, 200);
                e
            });
            (!label.is_empty()).then_some(ColorPresentation { label, edit })
        })
        .collect()
}

// ------------------------------------------------------------------------------------------------ Umbenennen

/// Ergebnis von `textDocument/prepareRename`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrepareRename {
    /// Umbenennbar: Bereich des Namens (Server-Kodierung), Vorschlag für das Feld.
    Range { range: Span, placeholder: Option<String> },
    /// Der Client bestimmt den Bereich selbst (Wort unter dem Cursor).
    DefaultBehavior,
    /// `null`: hier nicht umbenennbar.
    Invalid,
}

pub fn parse_prepare_rename(v: &Value) -> PrepareRename {
    if let Some(range) = Span::parse(v) {
        return PrepareRename::Range { range, placeholder: None };
    }
    if let Some(range) = v.get("range").and_then(Span::parse) {
        return PrepareRename::Range { range, placeholder: v.get("placeholder").and_then(Value::as_str).map(|p| cap(p, MAX_NAME)) };
    }
    if v.get("defaultBehavior").and_then(Value::as_bool) == Some(true) {
        return PrepareRename::DefaultBehavior;
    }
    PrepareRename::Invalid
}

/// Einstellungen fürs Formatieren über den Server (`FormattingOptions`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatOptions {
    pub tab_size: u32,
    pub insert_spaces: bool,
    pub trim_trailing_whitespace: Option<bool>,
    pub insert_final_newline: Option<bool>,
    pub trim_final_newlines: Option<bool>,
}

impl Default for FormatOptions {
    fn default() -> Self {
        FormatOptions { tab_size: 4, insert_spaces: true, trim_trailing_whitespace: None, insert_final_newline: None, trim_final_newlines: None }
    }
}

impl FormatOptions {
    pub fn json(&self) -> Value {
        let mut o = serde_json::Map::new();
        o.insert("tabSize".into(), Value::from(self.tab_size.clamp(1, 64)));
        o.insert("insertSpaces".into(), Value::from(self.insert_spaces));
        for (k, v) in [("trimTrailingWhitespace", self.trim_trailing_whitespace), ("insertFinalNewline", self.insert_final_newline), ("trimFinalNewlines", self.trim_final_newlines)] {
            if let Some(b) = v {
                o.insert(k.into(), Value::from(b));
            }
        }
        Value::Object(o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::proto::Pos;
    use serde_json::json;
    use std::path::Path;

    fn sp(l0: u32, c0: u32, l1: u32, c1: u32) -> Span {
        Span { start: Pos { line: l0, character: c0 }, end: Pos { line: l1, character: c1 } }
    }

    #[test]
    fn hover_reads_markup_content_marked_strings_and_lists() {
        let h = parse_hover(&json!({"contents": {"kind": "markdown", "value": "**x**"}, "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 3}}})).unwrap();
        assert_eq!(h.contents, vec![Content::Markdown("**x**".into())]);
        assert_eq!(h.range, Some(sp(1, 2, 1, 3)));
        assert_eq!(parse_hover(&json!({"contents": {"kind": "plaintext", "value": "p"}})).unwrap().contents, vec![Content::Plain("p".into())]);
        let l = parse_hover(&json!({"contents": ["text", {"language": "rust", "value": "fn f()"}, "", {"language": "x"}]})).unwrap();
        assert_eq!(l.contents, vec![Content::Markdown("text".into()), Content::Code { language: "rust".into(), value: "fn f()".into() }], "leere und kaputte Teile fallen weg");
        assert_eq!(parse_hover(&json!({"contents": {"language": "c", "value": "int"}})).unwrap().contents.len(), 1, "einzelner MarkedString");
        assert_eq!(parse_hover(&Value::Null), None);
        assert_eq!(parse_hover(&json!({"contents": []})), None);
        assert_eq!(parse_hover(&json!({"contents": ""})), None);
        let big = parse_hover(&json!({"contents": "x".repeat(MAX_CONTENT * 2)})).unwrap();
        assert!(matches!(&big.contents[0], Content::Markdown(s) if s.len() <= MAX_CONTENT + 3), "gekürzt");
    }

    #[test]
    fn signature_help_reads_offsets_strings_and_active_parameters() {
        // `😀` vor den Parametern: Versätze in UTF-16, Bereich in Zeichen
        let v = json!({"signatures": [{"label": "f😀(a: i32, b: u8)", "documentation": "doc", "parameters": [{"label": [4, 10], "documentation": {"kind": "markdown", "value": "A"}}, {"label": "b: u8"}, {"label": [99, 100]}, {"label": 5}]}], "activeSignature": 7, "activeParameter": 1});
        let s = parse_signature_help(&v, Encoding::Utf16).unwrap();
        assert_eq!(s.active_signature, 0, "außerhalb = 0");
        assert_eq!(s.active_parameter, Some(1));
        let p = &s.signatures[0].parameters;
        assert_eq!((p[0].label.as_str(), p[0].range.clone()), ("a: i32", Some(3..9)));
        assert_eq!((p[1].label.as_str(), p[1].range.clone()), ("b: u8", Some(11..16)));
        assert_eq!((p[2].range.clone(), p[3].range.clone(), p.len()), (None, None, 4), "unbrauchbare behalten die Indizes");
        assert_eq!(s.signatures[0].documentation, vec![Content::Markdown("doc".into())]);
        // Aktiver Parameter der Signatur geht vor; außerhalb = 0; ohne Parameter = keiner
        let w = json!({"signatures": [{"label": "g(x, y)", "parameters": [{"label": "x"}, {"label": "y"}], "activeParameter": 1}], "activeParameter": 0});
        assert_eq!(parse_signature_help(&w, Encoding::Utf16).unwrap().active_parameter, Some(1));
        let o = json!({"signatures": [{"label": "g(x)", "parameters": [{"label": "x"}]}], "activeParameter": 5});
        assert_eq!(parse_signature_help(&o, Encoding::Utf16).unwrap().active_parameter, Some(0));
        assert_eq!(parse_signature_help(&json!({"signatures": [{"label": "h()"}]}), Encoding::Utf16).unwrap().active_parameter, None);
        assert_eq!(parse_signature_help(&json!({"signatures": []}), Encoding::Utf16), None);
        assert_eq!(parse_signature_help(&Value::Null, Encoding::Utf16), None);
        // Gleicher Name zweimal: der zweite Parameter findet das zweite Vorkommen
        let d = parse_signature_help(&json!({"signatures": [{"label": "m(a, a)", "parameters": [{"label": "a"}, {"label": "a"}]}]}), Encoding::Utf16).unwrap();
        assert_eq!(d.signatures[0].parameters[1].range, Some(5..6));
    }

    #[test]
    fn locations_read_location_link_and_arrays_and_map_paths() {
        let scope = EditScope::with_style(Path::new(r"C:\proj"), super::super::edit::PathStyle::Windows);
        let r = json!({"start": {"line": 1, "character": 0}, "end": {"line": 3, "character": 1}});
        let sel = json!({"start": {"line": 1, "character": 3}, "end": {"line": 1, "character": 4}});
        let one = parse_locations(&json!({"uri": "file:///c:/proj/a.rs", "range": r}), Some(&scope));
        assert_eq!(one.len(), 1);
        assert_eq!((one[0].path.as_ref().map(|p| p.to_string_lossy().to_string()), one[0].inside_root, one[0].selection), (Some(r"C:\proj\a.rs".to_string()), true, sp(1, 0, 3, 1)));
        let links = parse_locations(&json!([
            {"targetUri": "file:///c:/rust/lib/core.rs", "targetRange": r, "targetSelectionRange": sel, "originSelectionRange": sel},
            {"targetUri": "file://evil/share/x.rs", "targetRange": r},
            {"uri": "file:///c:/proj/a.rs", "range": r},
            {"uri": "file:///c:/proj/a.rs", "range": r},
            {"uri": "jdt://contents/x.class", "range": r},
            {"uri": "file:///c:/proj/b.rs"},
            7
        ]), Some(&scope));
        assert_eq!(links.len(), 4, "doppelte und kaputte fallen weg");
        assert_eq!((links[0].inside_root, links[0].selection, links[0].origin), (false, sp(1, 3, 1, 4), Some(sp(1, 3, 1, 4))), "Bibliothek: lesen ja, unter der Wurzel nein");
        assert!(links[0].path.is_some());
        assert_eq!(links[1].path, None, "nie ein Netzwerkpfad (SMB)");
        assert_eq!(links[3].path, None, "anderes Schema");
        assert!(parse_locations(&Value::Null, Some(&scope)).is_empty());
        let wsl = EditScope::wsl("Ubuntu", "/home/u/p");
        let w = parse_locations(&json!([{"uri": "file:///home/u/p/m.py", "range": r}]), Some(&wsl));
        assert_eq!(w[0].path.as_ref().map(|p| p.to_string_lossy().to_string()), Some(r"\\wsl.localhost\Ubuntu\home\u\p\m.py".to_string()));
        assert!(w[0].inside_root);
    }

    #[test]
    fn symbols_read_hierarchical_and_flat_forms_with_limits() {
        let r = json!({"start": {"line": 0, "character": 0}, "end": {"line": 9, "character": 1}});
        let n = json!({"start": {"line": 0, "character": 7}, "end": {"line": 0, "character": 8}});
        let (h, cut) = parse_symbols(&json!([{"name": "S", "detail": "struct", "kind": 23, "range": r, "selectionRange": n, "children": [{"name": "f", "kind": 8, "range": r, "selectionRange": n, "tags": [1]}]}, {"name": "broken"}]));
        assert!(!cut);
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].kind, h[0].detail.as_deref(), h[0].selection), (SymbolKind::Struct, Some("struct"), sp(0, 7, 0, 8)));
        assert_eq!((h[0].children[0].kind, h[0].children[0].deprecated), (SymbolKind::Field, true));
        let (f, _) = parse_symbols(&json!([{"name": "main", "kind": 12, "location": {"uri": "file:///c:/p/a.c", "range": r}, "containerName": "file", "deprecated": true}]));
        assert_eq!((f[0].kind, f[0].container.as_deref(), f[0].uri.as_deref(), f[0].deprecated, f[0].selection), (SymbolKind::Function, Some("file"), Some("file:///c:/p/a.c"), true, sp(0, 0, 9, 1)));
        // Tiefe und Anzahl begrenzt
        let mut deep = json!({"name": "x", "kind": 2, "range": r});
        for _ in 0..200 {
            deep = json!({"name": "x", "kind": 2, "range": r, "children": [deep]});
        }
        let (_, cut) = parse_symbols(&json!([deep]));
        assert!(cut, "zu tief");
        let many: Vec<Value> = (0..MAX_SYMBOLS + 10).map(|i| json!({"name": format!("s{i}"), "kind": 13, "range": r})).collect();
        let (m, cut) = parse_symbols(&Value::Array(many));
        assert!(cut && m.len() == MAX_SYMBOLS);
        assert_eq!(parse_symbols(&Value::Null), (vec![], false));
        assert_eq!(SymbolKind::from_num(26), SymbolKind::TypeParameter);
        assert_eq!(SymbolKind::from_num(99), SymbolKind::Variable);
    }

    #[test]
    fn workspace_symbols_read_both_location_forms_and_drop_foreign_targets() {
        let r = json!({"start": {"line": 3, "character": 4}, "end": {"line": 3, "character": 9}});
        let v = json!([
            {"name": "run", "kind": 12, "location": {"uri": "file:///c:/p/a.rs", "range": r}, "containerName": "App", "tags": [1]},
            {"name": "Lazy", "kind": 5, "location": {"uri": "file:///c:/p/b.rs"}},
            {"name": "Net", "kind": 12, "location": {"uri": "https://example.com/x.rs", "range": r}},
            {"name": "", "kind": 12, "location": {"uri": "file:///c:/p/c.rs", "range": r}},
            {"kind": 12, "location": {"uri": "file:///c:/p/d.rs", "range": r}},
            {"name": "NoLoc", "kind": 12}
        ]);
        let scope = EditScope::with_style(Path::new(r"C:\p"), super::super::edit::PathStyle::Windows);
        let (items, cut) = parse_workspace_symbols(&v, Some(&scope));
        assert!(!cut);
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        // Nur lesbare Ziele mit Namen und Ort; ohne Bereich (WorkspaceSymbol mit bloßer Adresse) = Anfang der Datei.
        assert!(!names.contains(&"Net") && !names.contains(&"") && !names.contains(&"NoLoc"), "{names:?}");
        let run = items.iter().find(|i| i.name == "run").expect("run");
        assert_eq!((run.kind, run.container.as_deref(), run.deprecated, run.loc.selection), (SymbolKind::Function, Some("App"), true, sp(3, 4, 3, 9)));
        let lazy = items.iter().find(|i| i.name == "Lazy").expect("Lazy");
        assert_eq!((lazy.kind, lazy.loc.range), (SymbolKind::Class, Span::default()));
        assert_eq!(parse_workspace_symbols(&Value::Null, Some(&scope)), (vec![], false));
        let many: Vec<Value> = (0..MAX_WORKSPACE_SYMBOLS + 5).map(|i| json!({"name": format!("s{i}"), "kind": 13, "location": {"uri": "file:///c:/p/a.rs", "range": r}})).collect();
        let (m, cut) = parse_workspace_symbols(&Value::Array(many), Some(&scope));
        assert!(cut && m.len() == MAX_WORKSPACE_SYMBOLS);
    }

    #[test]
    fn selection_chains_run_inside_out_without_repeats_or_non_enclosing_steps() {
        let r = |l0: u32, c0: u32, l1: u32, c1: u32| json!({"start": {"line": l0, "character": c0}, "end": {"line": l1, "character": c1}});
        let v = json!([{"range": r(1, 9, 1, 18), "parent": {"range": r(1, 9, 1, 18), "parent": {"range": r(1, 2, 1, 19), "parent": {"range": r(5, 0, 6, 0), "parent": {"range": r(0, 0, 9, 0)}}}}}]);
        let c = parse_selection_chain(&v);
        // Gleiche Stufe nur einmal; die Stufe, die die vorige nicht umschließt, fällt weg.
        assert_eq!(c, vec![sp(1, 9, 1, 18), sp(1, 2, 1, 19), sp(0, 0, 9, 0)]);
        // Ein einzelnes Objekt statt Liste, `null`, Unsinn
        assert_eq!(parse_selection_chain(&json!({"range": r(0, 0, 0, 3)})), vec![sp(0, 0, 0, 3)]);
        assert!(parse_selection_chain(&Value::Null).is_empty());
        assert!(parse_selection_chain(&json!([{"parent": {}}])).is_empty());
        // Tiefe begrenzt
        let mut deep = json!({"range": r(0, 0, 100, 0)});
        for i in 1..200u32 {
            deep = json!({"range": r(0, 0, 100 - i.min(99), 0), "parent": deep});
        }
        let _ = parse_selection_chain(&json!([deep]));
        assert!(FeatureKind::SelectionRange.interactive() && !FeatureKind::WorkspaceSymbol.interactive());
    }

    #[test]
    fn code_actions_read_commands_edits_and_resolvable_actions() {
        let mut calls = 0;
        let mut plan = |_: &Value| {
            calls += 1;
            Ok(EditPlan::default())
        };
        let v = json!([
            {"title": "Run", "command": "x.run", "arguments": [1]},
            {"title": "Fix", "kind": "quickfix", "isPreferred": true, "edit": {"changes": {}}},
            {"title": "Lazy", "kind": "quickfix", "data": {"id": 1}},
            {"title": "Both", "edit": {"changes": {}}, "command": {"title": "c", "command": "x.after"}},
            {"title": "Off", "disabled": {"reason": "not here"}},
            {"kind": "quickfix"}
        ]);
        let a = parse_code_actions(&v, &mut plan, true);
        assert_eq!(a.len(), 5);
        assert_eq!(a[0].command.as_ref().map(|c| c.command.as_str()), Some("x.run"));
        assert!(!a[0].applicable(), "Befehle führt Paneldeck nie aus");
        assert!(a[1].preferred && a[1].edit.is_some() && !a[1].resolvable);
        assert!(!a[1].applicable(), "leere Bearbeitung");
        assert!(a[2].resolvable && a[2].raw.is_some());
        assert!(a[3].command.is_some() && !a[3].applicable(), "Bearbeitung mit Befehl danach: nicht allein anwendbar");
        assert_eq!(a[4].disabled.as_deref(), Some("not here"));
        assert_eq!(calls, 2);
        let mut p2 = |_: &Value| Ok(EditPlan::default());
        assert!(!parse_code_actions(&v, &mut p2, false)[2].resolvable, "Server ohne resolveProvider");
        assert!(parse_code_actions(&Value::Null, &mut p2, true).is_empty());
    }

    /// #434, #436, #437: Antworten lesen – Arten, Grenzen, kaputte Teile fallen weg.
    #[test]
    fn highlights_linked_ranges_and_colors_are_read_robustly() {
        let r = |l: u32, a: u32, b: u32| json!({"start": {"line": l, "character": a}, "end": {"line": l, "character": b}});
        let h = parse_highlights(&json!([{"range": r(0, 1, 3), "kind": 3}, {"range": r(1, 0, 2), "kind": 2}, {"range": r(2, 0, 1)}, {"range": r(3, 0, 1), "kind": 9}, {"kind": 3}, 5]));
        assert_eq!(h.iter().map(|x| x.kind).collect::<Vec<_>>(), vec![HighlightKind::Write, HighlightKind::Read, HighlightKind::Text, HighlightKind::Text]);
        assert_eq!(h[0].range, sp(0, 1, 0, 3));
        assert!(parse_highlights(&Value::Null).is_empty());
        let many: Vec<Value> = (0..MAX_HIGHLIGHTS + 5).map(|i| json!({"range": r(i as u32, 0, 1)})).collect();
        assert_eq!(parse_highlights(&Value::Array(many)).len(), MAX_HIGHLIGHTS);
        // Gekoppelte Bereiche: mindestens zwei
        let l = parse_linked_ranges(&json!({"ranges": [r(0, 1, 4), r(2, 2, 5), {"start": 1}], "wordPattern": "[a-z]+"})).unwrap();
        assert_eq!((l.ranges.len(), l.word_pattern.as_deref()), (2, Some("[a-z]+")));
        assert_eq!(parse_linked_ranges(&json!({"ranges": [r(0, 1, 4)]})), None, "ein Bereich koppelt nichts");
        assert_eq!(parse_linked_ranges(&Value::Null), None);
        assert_eq!(parse_linked_ranges(&json!({"ranges": [r(0, 0, 1), r(1, 0, 1)], "wordPattern": ""})).unwrap().word_pattern, None);
        // Farben: Anteile 0..1 begrenzt, ohne Deckkraft = 1, unbrauchbare fallen weg
        let c = parse_colors(&json!([{"range": r(0, 7, 14), "color": {"red": 1.0, "green": 0.5333333, "blue": 0.0, "alpha": 1.0}}, {"range": r(1, 0, 3), "color": {"red": 2.0, "green": -1.0, "blue": 0.2}}, {"range": r(2, 0, 3), "color": {"red": 1.0}}, {"color": {"red": 1.0, "green": 1.0, "blue": 1.0}}]));
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].color.bytes(), [255, 136, 0, 255]);
        assert_eq!(c[1].color.bytes(), [255, 0, 51, 255]);
        assert_eq!(Rgba::from_bytes([255, 136, 0, 255]).bytes(), [255, 136, 0, 255]);
        assert_eq!(c[0].color.json()["green"].as_f64().map(|x| (x * 255.0).round() as u32), Some(136));
        let p = parse_color_presentations(&json!([{"label": "#ff8800", "textEdit": {"range": r(0, 7, 14), "newText": "#ff8800"}}, {"label": "rgb(255, 136, 0)"}, {"label": ""}, {"textEdit": {}}, {"label": "x".repeat(500)}]));
        assert_eq!(p.len(), 3, "leere Beschriftung und kaputte fallen weg");
        assert_eq!(p[0].edit.as_ref().map(|e| (e.range, e.new_text.as_str())), Some((sp(0, 7, 0, 14), "#ff8800")));
        assert!(p[1].edit.is_none() && p[2].label.len() <= 203);
        assert!(parse_color_presentations(&Value::Null).is_empty());
    }

    #[test]
    fn prepare_rename_reads_all_forms_and_format_options_serialize() {
        let r = json!({"start": {"line": 2, "character": 1}, "end": {"line": 2, "character": 4}});
        assert_eq!(parse_prepare_rename(&r), PrepareRename::Range { range: sp(2, 1, 2, 4), placeholder: None });
        assert_eq!(parse_prepare_rename(&json!({"range": r, "placeholder": "foo"})), PrepareRename::Range { range: sp(2, 1, 2, 4), placeholder: Some("foo".into()) });
        assert_eq!(parse_prepare_rename(&json!({"defaultBehavior": true})), PrepareRename::DefaultBehavior);
        assert_eq!(parse_prepare_rename(&Value::Null), PrepareRename::Invalid);
        let o = FormatOptions { tab_size: 0, insert_spaces: false, trim_trailing_whitespace: Some(true), ..Default::default() };
        assert_eq!(o.json(), json!({"tabSize": 1, "insertSpaces": false, "trimTrailingWhitespace": true}));
        assert!(FeatureKind::ALL.iter().all(|k| k.method().contains('/')));
        assert!(FeatureKind::Hover.interactive() && !FeatureKind::References.interactive());
    }
}
