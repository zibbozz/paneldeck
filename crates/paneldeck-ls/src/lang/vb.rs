//! Visual Basic: VBA/VBScript (`.vbs`, `.bas`, `.cls`, `.frm`, `.vba`) und VB.NET (`.vb`). Gliederung (Sub, Function,
//! Property, bei VB.NET auch Namespace/Module/Class/Structure/Interface/Enum), Definition/Verweise/Umbenennen (lokale
//! Namen je Prozedur getrennt von Namen des Moduls), Vervollständigung eigener Namen (`Dim`/`Const`, Parameter) und von
//! Schlüsselwörtern/eingebauten Funktionen samt Hover (EN/DE), Prüfungen: fehlendes `End Sub`/`End If`/`Next` …,
//! nicht deklarierte Variablen bei `Option Explicit` (nur VBA/VBScript, nur Zuweisungen), doppelte Namen.

use crate::core::{self, item, sym, Analysis, Cx, Diag, Item, Language, Severity, Sym};
use crate::i18n::{tr, Tr};
use crate::text::{Doc, Span};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Script,
    Net,
}

pub struct Vb {
    /// Fester Dialekt; `None` = nach Dateiendung (`.vb` = VB.NET).
    pub dialect: Option<Dialect>,
}

pub const KEYWORDS: &[&str] = &[
    "And", "As", "ByRef", "ByVal", "Call", "Case", "Class", "Const", "Dim", "Do", "Each", "Else", "ElseIf", "Empty", "End", "Erase", "Error", "Exit", "Explicit", "False", "For", "Function", "Get", "GoTo", "If", "In", "Is", "Let", "Loop", "Me", "Mod", "New", "Next", "Not", "Nothing", "Null", "On", "Option", "Or", "Preserve", "Private", "Property", "Public", "ReDim", "Rem", "Resume", "Select", "Set", "Static", "Step", "Sub", "Then", "To", "True", "Until", "Wend", "While", "With", "Xor", "Eqv", "Imp", "Type", "Enum", "Optional", "ParamArray", "Friend", "Declare", "Lib", "Alias",
];

pub const NET_KEYWORDS: &[&str] = &[
    "AddHandler", "AddressOf", "AndAlso", "Async", "Await", "Boolean", "Byte", "Catch", "CBool", "CByte", "CChar", "CDate", "CDbl", "CDec", "Char", "CInt", "CLng", "CObj", "CSByte", "CShort", "CSng", "CStr", "CType", "CUInt", "CULng", "CUShort", "Date", "Decimal", "Default", "Delegate", "DirectCast", "Double", "Event", "Finally", "From", "Global", "Handles", "Implements", "Imports", "Inherits", "Integer", "Interface", "Iterator", "Key", "Long", "Module", "MustInherit", "MustOverride", "MyBase", "MyClass", "NameOf", "Namespace", "Narrowing", "NotInheritable", "NotOverridable", "Object", "Of", "Operator", "OrElse", "Overloads", "Overridable", "Overrides", "Partial", "Protected", "RaiseEvent", "ReadOnly", "RemoveHandler", "Return", "SByte", "Shadows", "Shared", "Short", "Single", "String", "Structure", "SyncLock", "Throw", "Try", "TryCast", "TypeOf", "UInteger", "ULong", "UShort", "Using", "When", "Widening", "WithEvents", "WriteOnly", "Yield", "Await",
];

/// Eingebaute Funktionen (VBScript/VBA; in VB.NET über Microsoft.VisualBasic weitgehend gleich).
pub const BUILTINS: &[(&str, &str, Tr)] = &[
    ("Abs", "Abs(number)", tr("Absolute value.", "Betrag.")),
    ("Array", "Array(arglist)", tr("Returns a Variant array of the arguments.", "Liefert ein Variant-Array der Argumente.")),
    ("Asc", "Asc(string)", tr("Character code of the first character.", "Zeichencode des ersten Zeichens.")),
    ("Chr", "Chr(charcode)", tr("Character for a code.", "Zeichen zu einem Code.")),
    ("CBool", "CBool(expression)", tr("Converts to Boolean.", "Wandelt in Boolean um.")),
    ("CDate", "CDate(date)", tr("Converts to Date.", "Wandelt in Date um.")),
    ("CDbl", "CDbl(expression)", tr("Converts to Double.", "Wandelt in Double um.")),
    ("CInt", "CInt(expression)", tr("Converts to Integer (rounds).", "Wandelt in Integer um (rundet).")),
    ("CLng", "CLng(expression)", tr("Converts to Long (rounds).", "Wandelt in Long um (rundet).")),
    ("CStr", "CStr(expression)", tr("Converts to String.", "Wandelt in String um.")),
    ("CreateObject", "CreateObject(servername.typename [, location])", tr("Creates a COM object, e.g. \"Scripting.FileSystemObject\".", "Erzeugt ein COM-Objekt, z. B. \"Scripting.FileSystemObject\".")),
    ("Date", "Date", tr("Current date.", "Aktuelles Datum.")),
    ("DateAdd", "DateAdd(interval, number, date)", tr("Adds a time interval (\"d\", \"m\", \"yyyy\", \"h\" …).", "Addiert ein Zeitintervall (\"d\", \"m\", \"yyyy\", \"h\" …).")),
    ("DateDiff", "DateDiff(interval, date1, date2 [, firstdayofweek [, firstweekofyear]])", tr("Number of intervals between two dates.", "Anzahl Intervalle zwischen zwei Daten.")),
    ("DatePart", "DatePart(interval, date [, firstdayofweek [, firstweekofyear]])", tr("Part of a date.", "Teil eines Datums.")),
    ("DateSerial", "DateSerial(year, month, day)", tr("Date from year, month, day.", "Datum aus Jahr, Monat, Tag.")),
    ("Day", "Day(date)", tr("Day of the month.", "Tag des Monats.")),
    ("Eval", "Eval(expression)", tr("Evaluates an expression (VBScript).", "Wertet einen Ausdruck aus (VBScript).")),
    ("Execute", "Execute statement", tr("Executes statements (VBScript).", "Führt Anweisungen aus (VBScript).")),
    ("Filter", "Filter(InputStrings, Value [, Include [, Compare]])", tr("Array of the strings containing Value.", "Array der Zeichenketten mit Value.")),
    ("FormatNumber", "FormatNumber(Expression [, NumDigitsAfterDecimal [, ...]])", tr("Formats a number.", "Formatiert eine Zahl.")),
    ("FormatDateTime", "FormatDateTime(Date [, NamedFormat])", tr("Formats a date/time.", "Formatiert Datum/Uhrzeit.")),
    ("GetObject", "GetObject([pathname] [, class])", tr("Reference to an existing COM object.", "Verweis auf ein vorhandenes COM-Objekt.")),
    ("Hex", "Hex(number)", tr("Hexadecimal string.", "Hexadezimale Zeichenkette.")),
    ("Hour", "Hour(time)", tr("Hour (0–23).", "Stunde (0–23).")),
    ("InputBox", "InputBox(prompt [, title [, default [, xpos, ypos]]])", tr("Asks the user for text.", "Fragt den Nutzer nach einem Text.")),
    ("InStr", "InStr([start, ] string1, string2 [, compare])", tr("Position of string2 in string1 (0 = not found).", "Position von string2 in string1 (0 = nicht gefunden).")),
    ("InStrRev", "InStrRev(string1, string2 [, start [, compare]])", tr("Position searching from the end.", "Position, von hinten gesucht.")),
    ("Int", "Int(number)", tr("Integer part (rounds down).", "Ganzzahliger Teil (abgerundet).")),
    ("IsArray", "IsArray(varname)", tr("True if the variable is an array.", "True, wenn die Variable ein Array ist.")),
    ("IsDate", "IsDate(expression)", tr("True if convertible to a date.", "True, wenn in ein Datum umwandelbar.")),
    ("IsEmpty", "IsEmpty(expression)", tr("True if not initialised.", "True, wenn nicht belegt.")),
    ("IsNull", "IsNull(expression)", tr("True if Null.", "True, wenn Null.")),
    ("IsNumeric", "IsNumeric(expression)", tr("True if numeric.", "True, wenn numerisch.")),
    ("IsObject", "IsObject(expression)", tr("True if an object reference.", "True, wenn ein Objektverweis.")),
    ("Join", "Join(list [, delimiter])", tr("Joins array elements into a string.", "Verbindet Array-Elemente zu einer Zeichenkette.")),
    ("LBound", "LBound(arrayname [, dimension])", tr("Smallest index of an array.", "Kleinster Index eines Arrays.")),
    ("LCase", "LCase(string)", tr("Lower case.", "Kleinbuchstaben.")),
    ("Left", "Left(string, length)", tr("Leftmost characters.", "Zeichen von links.")),
    ("Len", "Len(string | varname)", tr("Length of a string.", "Länge einer Zeichenkette.")),
    ("LTrim", "LTrim(string)", tr("Removes leading spaces.", "Entfernt führende Leerzeichen.")),
    ("Mid", "Mid(string, start [, length])", tr("Part of a string.", "Teil einer Zeichenkette.")),
    ("Minute", "Minute(time)", tr("Minute (0–59).", "Minute (0–59).")),
    ("Month", "Month(date)", tr("Month (1–12).", "Monat (1–12).")),
    ("MsgBox", "MsgBox(prompt [, buttons [, title [, helpfile, context]]])", tr("Shows a message box; returns the button pressed.", "Zeigt ein Meldungsfenster; liefert den gedrückten Knopf.")),
    ("Now", "Now", tr("Current date and time.", "Aktuelles Datum und Uhrzeit.")),
    ("Replace", "Replace(expression, find, replacewith [, start [, count [, compare]]])", tr("Replaces text.", "Ersetzt Text.")),
    ("RGB", "RGB(red, green, blue)", tr("Colour value.", "Farbwert.")),
    ("Right", "Right(string, length)", tr("Rightmost characters.", "Zeichen von rechts.")),
    ("Rnd", "Rnd[(number)]", tr("Random number in [0, 1). Call Randomize first.", "Zufallszahl in [0, 1). Vorher Randomize aufrufen.")),
    ("Round", "Round(expression [, numdecimalplaces])", tr("Rounds (banker's rounding).", "Rundet (kaufmännisch zur geraden Zahl).")),
    ("RTrim", "RTrim(string)", tr("Removes trailing spaces.", "Entfernt Leerzeichen am Ende.")),
    ("Second", "Second(time)", tr("Second (0–59).", "Sekunde (0–59).")),
    ("Space", "Space(number)", tr("String of spaces.", "Zeichenkette aus Leerzeichen.")),
    ("Split", "Split(expression [, delimiter [, count [, compare]]])", tr("Splits a string into an array.", "Teilt eine Zeichenkette in ein Array.")),
    ("StrComp", "StrComp(string1, string2 [, compare])", tr("Compares strings (-1, 0, 1).", "Vergleicht Zeichenketten (-1, 0, 1).")),
    ("String", "String(number, character)", tr("Repeats a character.", "Wiederholt ein Zeichen.")),
    ("StrReverse", "StrReverse(string)", tr("Reverses a string.", "Kehrt eine Zeichenkette um.")),
    ("Time", "Time", tr("Current time.", "Aktuelle Uhrzeit.")),
    ("Timer", "Timer", tr("Seconds since midnight.", "Sekunden seit Mitternacht.")),
    ("Trim", "Trim(string)", tr("Removes leading and trailing spaces.", "Entfernt Leerzeichen am Rand.")),
    ("TypeName", "TypeName(varname)", tr("Name of the subtype.", "Name des Untertyps.")),
    ("UBound", "UBound(arrayname [, dimension])", tr("Largest index of an array.", "Größter Index eines Arrays.")),
    ("UCase", "UCase(string)", tr("Upper case.", "Großbuchstaben.")),
    ("VarType", "VarType(varname)", tr("Subtype number.", "Nummer des Untertyps.")),
    ("Weekday", "Weekday(date [, firstdayofweek])", tr("Day of the week (1 = Sunday).", "Wochentag (1 = Sonntag).")),
    ("Year", "Year(date)", tr("Year.", "Jahr.")),
    ("WScript", "WScript", tr("Windows Script Host object (Echo, Quit, Arguments, Sleep …).", "Objekt des Windows Script Host (Echo, Quit, Arguments, Sleep …).")),
];

/// Blockarten: (Öffnen, Schließen-Text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Block {
    Sub,
    Function,
    Property,
    Get,
    Set,
    Class,
    Module,
    Structure,
    Interface,
    Namespace,
    Enum,
    Type,
    If,
    For,
    Do,
    While,
    Select,
    With,
    Try,
    Using,
    SyncLock,
    Event,
    Operator,
}

impl Block {
    fn end_text(self) -> &'static str {
        match self {
            Block::Sub => "End Sub",
            Block::Function => "End Function",
            Block::Property => "End Property",
            Block::Get => "End Get",
            Block::Set => "End Set",
            Block::Class => "End Class",
            Block::Module => "End Module",
            Block::Structure => "End Structure",
            Block::Interface => "End Interface",
            Block::Namespace => "End Namespace",
            Block::Enum => "End Enum",
            Block::Type => "End Type",
            Block::If => "End If",
            Block::For => "Next",
            Block::Do => "Loop",
            Block::While => "Wend / End While",
            Block::Select => "End Select",
            Block::With => "End With",
            Block::Try => "End Try",
            Block::Using => "End Using",
            Block::SyncLock => "End SyncLock",
            Block::Event => "End Event",
            Block::Operator => "End Operator",
        }
    }
    fn is_container(self) -> bool {
        matches!(self, Block::Class | Block::Module | Block::Structure | Block::Interface | Block::Namespace | Block::Enum | Block::Type)
    }
    fn is_proc(self) -> bool {
        matches!(self, Block::Sub | Block::Function | Block::Property | Block::Operator | Block::Event)
    }
}

const MODIFIERS: &[&str] = &["public", "private", "friend", "protected", "shared", "static", "overrides", "overridable", "mustoverride", "notoverridable", "overloads", "shadows", "partial", "mustinherit", "notinheritable", "readonly", "writeonly", "default", "async", "iterator", "widening", "narrowing", "global"];

/// Logische Zeile (Fortsetzung mit ` _` zusammengefügt): (Byte-Anfang, maskierter Text, Abbildung Versatz → Dokument).
struct LLine {
    text: String,
    map: Vec<usize>,
}

fn logical_lines(doc: &Doc) -> Vec<LLine> {
    let mut out: Vec<LLine> = Vec::new();
    let mut cur: Option<LLine> = None;
    for (_, ls, line) in doc.lines() {
        let masked = core::mask(line, &['"'], &|l, i| l[i..].starts_with('\'') || is_rem(l, i), true);
        let trimmed = masked.trim_end();
        let cont = trimmed.ends_with(" _") || trimmed == "_";
        let body = if cont { &trimmed[..trimmed.len() - 1] } else { masked.as_str() };
        let c = cur.get_or_insert_with(|| LLine { text: String::new(), map: Vec::new() });
        for (i, ch) in body.char_indices() {
            c.text.push(ch);
            for k in 0..ch.len_utf8() {
                c.map.push(ls + i + k);
            }
        }
        if cont {
            c.text.push(' ');
            c.map.push(ls + body.len());
        } else {
            c.map.push(ls + body.len());
            out.push(cur.take().unwrap());
        }
    }
    if let Some(c) = cur {
        out.push(c);
    }
    out
}

/// `Rem` als Kommentar am Anfang einer Anweisung.
fn is_rem(l: &str, i: usize) -> bool {
    let before = l[..i].trim_end();
    (before.is_empty() || before.ends_with(':')) && l[i..].len() >= 3 && l[i..i + 3].eq_ignore_ascii_case("rem") && l[i + 3..].chars().next().is_none_or(|c| c.is_whitespace())
}

impl Vb {
    fn dialect(&self, cx: &Cx) -> Dialect {
        self.dialect.unwrap_or_else(|| {
            let ext = cx.path.as_ref().and_then(|p| p.extension()).map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            if ext == "vb" || ext == "vbhtml" { Dialect::Net } else { Dialect::Script }
        })
    }
}

/// Erstes Wort nach Modifikatoren; liefert (Wörter ab dort, Anfangsversatz im Text).
fn strip_mods(words: &[(usize, &str)]) -> usize {
    let mut i = 0;
    while i < words.len() && MODIFIERS.contains(&words[i].1.to_ascii_lowercase().as_str()) {
        i += 1;
    }
    i
}

struct Proc {
    name: String,
    scope_id: usize,
}

impl Language for Vb {
    fn id(&self) -> &'static str {
        "vb"
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["."]
    }

    fn analyze(&self, doc: &Doc, cx: &Cx) -> Analysis {
        let dialect = self.dialect(cx);
        let net = dialect == Dialect::Net;
        let mut a = Analysis::default();
        let lines = logical_lines(doc);
        let explicit = lines.iter().any(|l| {
            let t = l.text.trim().to_ascii_lowercase();
            t == "option explicit" || t == "option explicit on"
        });
        let mut stack: Vec<(Block, Span, Option<Sym>)> = Vec::new();
        let mut top_syms: Vec<Sym> = Vec::new();
        // Namen: Bereich 0 = Modul (bzw. Datei), sonst je Prozedur.
        let mut scope_defs: HashMap<usize, HashMap<String, Span>> = HashMap::new();
        let mut uses: Vec<(usize, String, Span, bool)> = Vec::new(); // (Bereich, Name, Stelle, Zuweisungsziel)
        let mut procs: Vec<Proc> = Vec::new();
        let mut cur_scope = 0usize;
        let mut container_scope: Vec<usize> = vec![0];
        let mut next_scope = 1usize;
        let mut member_after_dot: HashSet<usize> = HashSet::new();
        let pos = |l: &LLine, i: usize| l.map.get(i).copied().unwrap_or_else(|| *l.map.last().unwrap_or(&0));
        let span_of = |l: &LLine, s: usize, e: usize| Span::new(pos(l, s), pos(l, e.saturating_sub(1)) + 1);
        for (li, l) in lines.iter().enumerate() {
            // Anweisungen mit `:` trennen (außer bei Sprungmarken am Zeilenanfang)
            let mut parts: Vec<(usize, &str)> = Vec::new();
            let mut start = 0;
            for (i, c) in l.text.char_indices() {
                if c == ':' && !l.text[i + 1..].starts_with('=') && !l.text[..i].ends_with(':') {
                    parts.push((start, &l.text[start..i]));
                    start = i + 1;
                }
            }
            parts.push((start, &l.text[start..]));
            for (pstart, part) in parts {
                let words: Vec<(usize, &str)> = core::idents(part, &|c| c.is_alphanumeric() || c == '_').into_iter().map(|(o, w)| (o + pstart, w)).collect();
                if words.is_empty() {
                    continue;
                }
                for (o, _) in &words {
                    let before = l.text[..*o].trim_end();
                    if before.ends_with('.') && !before.ends_with("..") {
                        member_after_dot.insert(pos(l, *o));
                    }
                }
                let lw: Vec<String> = words.iter().map(|(_, w)| w.to_ascii_lowercase()).collect();
                let m = strip_mods(&words);
                let first = lw.get(m).map(String::as_str).unwrap_or("");
                let second = lw.get(m + 1).map(String::as_str).unwrap_or("");
                let rest_after = |idx: usize| words.get(idx).map(|(o, w)| l.text[o + w.len()..].trim().to_string()).unwrap_or_default();
                // ---- Ende eines Blocks
                let closer: Option<Block> = match (lw[0].as_str(), lw.get(1).map(String::as_str)) {
                    ("end", Some("sub")) => Some(Block::Sub),
                    ("end", Some("function")) => Some(Block::Function),
                    ("end", Some("property")) => Some(Block::Property),
                    ("end", Some("get")) => Some(Block::Get),
                    ("end", Some("set")) => Some(Block::Set),
                    ("end", Some("class")) => Some(Block::Class),
                    ("end", Some("module")) => Some(Block::Module),
                    ("end", Some("structure")) => Some(Block::Structure),
                    ("end", Some("interface")) => Some(Block::Interface),
                    ("end", Some("namespace")) => Some(Block::Namespace),
                    ("end", Some("enum")) => Some(Block::Enum),
                    ("end", Some("type")) => Some(Block::Type),
                    ("end", Some("if")) => Some(Block::If),
                    ("end", Some("select")) => Some(Block::Select),
                    ("end", Some("with")) => Some(Block::With),
                    ("end", Some("try")) => Some(Block::Try),
                    ("end", Some("using")) => Some(Block::Using),
                    ("end", Some("synclock")) => Some(Block::SyncLock),
                    ("end", Some("while")) => Some(Block::While),
                    ("end", Some("event")) => Some(Block::Event),
                    ("end", Some("operator")) => Some(Block::Operator),
                    ("next", _) => Some(Block::For),
                    ("loop", _) => Some(Block::Do),
                    ("wend", _) => Some(Block::While),
                    _ => None,
                };
                if let Some(b) = closer {
                    let sp = span_of(l, words[0].0, words.get(1).filter(|_| lw[0] == "end").map(|(o, w)| o + w.len()).unwrap_or(words[0].0 + words[0].1.len()));
                    // `Next i, j` schließt mehrere For
                    let count = if b == Block::For { (words.len() - 1).max(1) } else { 1 };
                    for _ in 0..count {
                        match stack.iter().rposition(|(k, _, _)| *k == b) {
                            Some(i) => {
                                // dazwischen Offenes ist nicht geschlossen
                                while stack.len() > i + 1 {
                                    let (k, osp, s) = stack.pop().unwrap();
                                    a.diags.push(Diag::check(osp, Severity::Error, "unclosed-block", format!("{} {}", cx.t("Es fehlt", "Missing"), k.end_text())));
                                    if let Some(s) = s {
                                        attach(&mut stack, &mut top_syms, s);
                                    }
                                }
                                let (k, _, s) = stack.pop().unwrap();
                                if let Some(mut s) = s {
                                    s.range.end = sp.end;
                                    attach(&mut stack, &mut top_syms, s);
                                }
                                if k.is_proc() {
                                    cur_scope = *container_scope.last().unwrap_or(&0);
                                }
                                if k.is_container() && !matches!(k, Block::Enum | Block::Type) {
                                    container_scope.pop();
                                    cur_scope = *container_scope.last().unwrap_or(&0);
                                }
                            }
                            None => {
                                if b != Block::For || count == 1 {
                                    a.diags.push(Diag::check(sp, Severity::Error, "unmatched-end", format!("{} {}", b.end_text(), cx.t("ohne passenden Anfang", "without a matching start"))));
                                }
                                break;
                            }
                        }
                        if b != Block::For {
                            break;
                        }
                    }
                    if lw[0] == "end" {
                        continue;
                    }
                    continue;
                }
                if lw[0] == "end" && lw.len() == 1 {
                    continue;
                }
                // ---- Anfang eines Blocks
                let opener: Option<Block> = match first {
                    "sub" => Some(Block::Sub),
                    "function" => Some(Block::Function),
                    "property" if net => {
                        // VB.NET: nur mit Get/Set-Block (sonst automatisch implementiert)
                        let next_is_accessor = lines[li + 1..].iter().map(|x| x.text.trim().to_ascii_lowercase()).find(|t| !t.is_empty() && !t.starts_with('<')).is_some_and(|t| {
                            let t = t.trim_start_matches("private ").trim_start_matches("protected ").trim_start_matches("friend ");
                            t.starts_with("get") || t.starts_with("set")
                        });
                        if next_is_accessor && !lw.contains(&"mustoverride".to_string()) && !stack.iter().any(|(k, _, _)| *k == Block::Interface) { Some(Block::Property) } else { None }
                    }
                    "property" => Some(Block::Property),
                    "get" if net && stack.last().is_some_and(|(k, _, _)| *k == Block::Property) => Some(Block::Get),
                    "set" if net && stack.last().is_some_and(|(k, _, _)| *k == Block::Property) && !part.contains('=') => Some(Block::Set),
                    "class" => Some(Block::Class),
                    "module" if net => Some(Block::Module),
                    "structure" if net => Some(Block::Structure),
                    "interface" if net => Some(Block::Interface),
                    "namespace" if net => Some(Block::Namespace),
                    "enum" => Some(Block::Enum),
                    "type" if !net && words.len() >= 2 => Some(Block::Type),
                    "operator" if net => Some(Block::Operator),
                    "custom" if net && second == "event" => Some(Block::Event),
                    "if" | "elseif" => {
                        // Block-If: nach `Then` nichts mehr
                        let then = words.iter().rposition(|(_, w)| w.eq_ignore_ascii_case("then"));
                        let block = then.is_some_and(|t| rest_after(t).is_empty());
                        if first == "if" && block { Some(Block::If) } else { None }
                    }
                    "for" => Some(Block::For),
                    "do" => Some(Block::Do),
                    "while" => Some(Block::While),
                    "select" => Some(Block::Select),
                    "with" => Some(Block::With),
                    "try" if net => Some(Block::Try),
                    "using" if net => Some(Block::Using),
                    "synclock" if net => Some(Block::SyncLock),
                    _ => None,
                };
                let sp_first = span_of(l, words[m.min(words.len() - 1)].0, words[m.min(words.len() - 1)].0 + words[m.min(words.len() - 1)].1.len());
                // Prozeduren in Interfaces / MustOverride / Declare haben kein End
                let in_interface = stack.iter().any(|(k, _, _)| *k == Block::Interface);
                let abstract_proc = net && (in_interface || lw.contains(&"mustoverride".to_string()) || lw.contains(&"declare".to_string())) || lw.contains(&"declare".to_string());
                // Lambda `Function(x) …` in einer Zeile: kein Block
                let lambda = matches!(first, "sub" | "function") && (words.len() <= m + 1 || l.text[words[m].0 + words[m].1.len()..].trim_start().starts_with('('));
                let opener = match opener {
                    Some(Block::Sub | Block::Function) if abstract_proc || lambda => None,
                    o => o,
                };
                // Namen von Deklarationen
                let decl_name = |idx: usize| words.get(idx).map(|(o, w)| (span_of(l, *o, o + w.len()), w.to_string()));
                match opener {
                    Some(b) if b.is_proc() || b.is_container() => {
                        let name_idx = match b {
                            Block::Property if matches!(second, "get" | "let" | "set") && !net => m + 2,
                            Block::Event => m + 2,
                            _ => m + 1,
                        };
                        if let Some((sp, name)) = decl_name(name_idx) {
                            let kind = match b {
                                Block::Sub | Block::Function => {
                                    if container_scope.len() > 1 || stack.iter().any(|(k, _, _)| *k == Block::Class) { sym::METHOD } else { sym::FUNCTION }
                                }
                                Block::Property => sym::PROPERTY,
                                Block::Class => sym::CLASS,
                                Block::Module => sym::MODULE,
                                Block::Structure => sym::STRUCT,
                                Block::Interface => sym::INTERFACE,
                                Block::Namespace => sym::NAMESPACE,
                                Block::Enum => sym::ENUM,
                                Block::Type => sym::STRUCT,
                                Block::Event => sym::EVENT,
                                _ => sym::FUNCTION,
                            };
                            let outer = cur_scope;
                            // Property Get/Let/Set desselben Namens sind keine Doppelten
                            let dup_ok = b == Block::Property;
                            define(&mut scope_defs, outer, &name, sp, dup_ok, &mut a, cx);
                            let header = l.text.trim().to_string();
                            let range = Span::new(pos(l, 0), pos(l, l.text.len()));
                            let s = Sym::new(name.clone(), kind, range, sp).detail(header.chars().take(80).collect::<String>());
                            a.def_detail.insert(format!("{outer}:{}", name.to_lowercase()), format!("```vb\n{header}\n```"));
                            a.items.push(Item::new(name.clone(), if b.is_proc() { item::FUNCTION } else { item::CLASS }).detail(header.chars().take(80).collect::<String>()));
                            if b.is_proc() {
                                cur_scope = next_scope;
                                next_scope += 1;
                                procs.push(Proc { name: name.to_lowercase(), scope_id: cur_scope });
                                // Parameter
                                if let Some(open) = l.text[words[name_idx].0..].find('(') {
                                    let abs = words[name_idx].0 + open;
                                    let close = matching_paren(&l.text, abs);
                                    for seg in split_params(&l.text, abs + 1, close) {
                                        let pw: Vec<(usize, &str)> = core::idents(&l.text[seg.0..seg.1], &|c| c.is_alphanumeric() || c == '_').into_iter().map(|(o, w)| (o + seg.0, w)).collect();
                                        let pi = pw.iter().position(|(_, w)| !["byval", "byref", "optional", "paramarray"].contains(&w.to_ascii_lowercase().as_str()));
                                        if let Some(pi) = pi {
                                            let (o, w) = pw[pi];
                                            define(&mut scope_defs, cur_scope, w, span_of(l, o, o + w.len()), false, &mut a, cx);
                                            a.items.push(Item::new(w, item::VARIABLE).detail(cx.t("Parameter", "parameter")));
                                        }
                                    }
                                }
                            } else if !matches!(b, Block::Enum | Block::Type) {
                                cur_scope = next_scope;
                                next_scope += 1;
                                container_scope.push(cur_scope);
                            }
                            stack.push((b, sp, Some(s)));
                        } else {
                            stack.push((b, sp_first, None));
                        }
                        continue;
                    }
                    Some(b) => {
                        stack.push((b, sp_first, None));
                        // For i = … : Zählvariable ist eine Zuweisung
                        if b == Block::For && second != "each"
                            && let Some((o, w)) = words.get(m + 1)
                        {
                            uses.push((cur_scope, w.to_string(), span_of(l, *o, o + w.len()), true));
                            for (o, w) in &words[m + 2..] {
                                uses.push((cur_scope, w.to_string(), span_of(l, *o, o + w.len()), false));
                            }
                            continue;
                        }
                        if b == Block::For && second == "each"
                            && let Some((o, w)) = words.get(m + 2)
                        {
                            uses.push((cur_scope, w.to_string(), span_of(l, *o, o + w.len()), true));
                            for (o, w) in &words[m + 3..] {
                                uses.push((cur_scope, w.to_string(), span_of(l, *o, o + w.len()), false));
                            }
                            continue;
                        }
                    }
                    None if net && first == "property" => {
                        // automatisch implementierte Eigenschaft (ohne Get/Set)
                        if let Some((sp, name)) = decl_name(m + 1) {
                            define(&mut scope_defs, cur_scope, &name, sp, false, &mut a, cx);
                            a.items.push(Item::new(name.clone(), item::PROPERTY));
                            attach(&mut stack, &mut top_syms, Sym::new(name, sym::PROPERTY, Span::new(pos(l, 0), pos(l, l.text.len())), sp));
                        }
                        continue;
                    }
                    None => {}
                }
                // Enum-/Type-Mitglieder
                if let Some((Block::Enum | Block::Type, _, Some(s))) = stack.last_mut() {
                    let (o, w) = words[0];
                    let sp = span_of(l, o, o + w.len());
                    s.children.push(Sym::new(w, if s.kind == sym::ENUM { sym::CONSTANT } else { sym::FIELD }, sp, sp));
                    continue;
                }
                // Dim / Const / Private x / Public x / Static / ReDim (kein neuer Name)
                let is_decl = matches!(first, "dim" | "const") || m > 0 && !matches!(first, "sub" | "function" | "property" | "class" | "enum" | "type" | "declare" | "event" | "structure" | "module" | "interface" | "delegate" | "operator") && !lw[0].eq("default");
                if is_decl {
                    let start_idx = if matches!(first, "dim" | "const") { m + 1 } else { m };
                    let text = &l.text;
                    let from = words.get(start_idx).map(|(o, _)| *o).unwrap_or(text.len());
                    for seg in split_params(text, from, text.len()) {
                        let pw: Vec<(usize, &str)> = core::idents(&text[seg.0..seg.1], &|c| c.is_alphanumeric() || c == '_').into_iter().map(|(o, w)| (o + seg.0, w)).collect();
                        if let Some(&(o, w)) = pw.first() {
                            if ["withevents", "shared", "readonly"].contains(&w.to_ascii_lowercase().as_str()) {
                                continue;
                            }
                            define(&mut scope_defs, cur_scope, w, span_of(l, o, o + w.len()), false, &mut a, cx);
                            a.items.push(Item::new(w, if first == "const" { item::CONSTANT } else { item::VARIABLE }).detail(text.trim().chars().take(80).collect::<String>()));
                            if cur_scope == 0 || container_scope.last() == Some(&cur_scope) {
                                let sp = span_of(l, o, o + w.len());
                                let s = Sym::new(w, if first == "const" { sym::CONSTANT } else { sym::VARIABLE }, sp, sp);
                                attach(&mut stack, &mut top_syms, s);
                            }
                            // rechte Seite: Verweise
                            for (o2, w2) in &pw[1..] {
                                uses.push((cur_scope, w2.to_string(), span_of(l, *o2, o2 + w2.len()), false));
                            }
                        }
                    }
                    continue;
                }
                // sonstige Anweisung: Zuweisung `x = …` / `Set x = …`
                let assign_idx = if first == "set" || first == "let" { m + 1 } else { m };
                let is_assign = words.get(assign_idx).is_some_and(|(o, w)| {
                    let after = l.text[o + w.len()..].trim_start();
                    after.starts_with('=') && !after.starts_with("==")
                }) && !matches!(lw.get(assign_idx).map(String::as_str), Some("if" | "elseif" | "while" | "until" | "case" | "return" | "for"));
                for (i, (o, w)) in words.iter().enumerate() {
                    if i < m {
                        continue;
                    }
                    uses.push((cur_scope, w.to_string(), span_of(l, *o, o + w.len()), is_assign && i == assign_idx));
                }
            }
        }
        while let Some((k, sp, s)) = stack.pop() {
            a.diags.push(Diag::check(sp, Severity::Error, "unclosed-block", format!("{} {}", cx.t("Es fehlt", "Missing"), k.end_text())));
            if let Some(mut s) = s {
                s.range.end = doc.text.len();
                attach(&mut stack, &mut top_syms, s);
            }
        }
        a.symbols = top_syms;
        // Verweise zuordnen: lokal vor Modul (vor Datei); Mitglieder nach `.` nur, wenn es den Namen gibt
        let kw: HashSet<String> = KEYWORDS.iter().chain(NET_KEYWORDS).chain(BUILTINS.iter().map(|(n, _, _)| n)).map(|k| k.to_ascii_lowercase()).collect();
        let proc_scopes: HashSet<usize> = procs.iter().map(|p| p.scope_id).collect();
        let mut warned: HashSet<String> = HashSet::new();
        for (scope, name, sp, assign) in uses {
            let low = name.to_lowercase();
            if kw.contains(&low) && !scope_defs.values().any(|m| m.contains_key(&low)) {
                continue;
            }
            let after_dot = member_after_dot.contains(&sp.start);
            let found = [scope].into_iter().chain(container_of(scope, &procs, &proc_scopes)).chain([0]).find(|s| scope_defs.get(s).is_some_and(|m| m.contains_key(&low)));
            match found {
                Some(s) => a.add(format!("{s}:{low}"), sp, false),
                None if !after_dot && !net && explicit && assign && !name.chars().next().is_some_and(|c| c.is_ascii_digit()) => {
                    // Zuweisung an den Namen der eigenen Funktion ist der Rückgabewert
                    if !procs.iter().any(|p| p.name == low) && warned.insert(low.clone()) {
                        a.diags.push(Diag::check(sp, Severity::Error, "undeclared", format!("{} „{name}“ (Option Explicit)", cx.t("Variable nicht deklariert:", "Variable not declared:"))));
                    }
                }
                None => {}
            }
        }
        // Definitionen als Vorkommen
        for (s, m) in &scope_defs {
            for (n, sp) in m {
                a.add(format!("{s}:{n}"), *sp, true);
            }
        }
        a.occs.sort_by_key(|o| o.span.start);
        a.diags.sort_by_key(|d| d.span.start);
        a
    }

    fn complete(&self, _doc: &Doc, _off: usize, _an: &Analysis, cx: &Cx) -> Vec<Item> {
        let net = self.dialect(cx) == Dialect::Net;
        let mut v: Vec<Item> = BUILTINS.iter().map(|(n, s, d)| Item::new(*n, item::FUNCTION).detail(*s).doc(d.get(cx.lang))).collect();
        v.extend(KEYWORDS.iter().map(|k| Item::new(*k, item::KEYWORD)));
        if net {
            v.extend(NET_KEYWORDS.iter().map(|k| Item::new(*k, item::KEYWORD)));
        }
        v
    }

    fn hover(&self, doc: &Doc, off: usize, an: &Analysis, cx: &Cx) -> Option<String> {
        let w = doc.word_at(off, &crate::text::ident_char)?;
        let word = &doc.text[w.start..w.end];
        if let Some(o) = an.occ_at(off)
            && let Some(d) = an.def_detail.get(&o.key)
        {
            return Some(d.clone());
        }
        let (n, s, d) = BUILTINS.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(word))?;
        Some(format!("**{n}**\n\n```vb\n{s}\n```\n\n{}", d.get(cx.lang)))
    }
}

/// Bereich der Klasse/des Moduls, in dem eine Prozedur liegt (vereinfacht: keiner – Modulnamen liegen in Bereich 0
/// oder im Container, der beim Definieren aktiv war; die Suche geht Bereich → Container-Bereiche → 0).
fn container_of(_scope: usize, _procs: &[Proc], _ps: &HashSet<usize>) -> Vec<usize> {
    Vec::new()
}

fn define(defs: &mut HashMap<usize, HashMap<String, Span>>, scope: usize, name: &str, sp: Span, dup_ok: bool, a: &mut Analysis, cx: &Cx) {
    let m = defs.entry(scope).or_default();
    let low = name.to_lowercase();
    if m.contains_key(&low) {
        if !dup_ok {
            a.diags.push(Diag::check(sp, Severity::Error, "duplicate-name", format!("{} „{name}“", cx.t("Name schon definiert:", "Name already defined:"))));
        }
        a.add(format!("{scope}:{low}"), sp, false);
        return;
    }
    m.insert(low, sp);
}

fn attach(stack: &mut [(Block, Span, Option<Sym>)], top: &mut Vec<Sym>, s: Sym) {
    match stack.iter_mut().rev().find_map(|(_, _, x)| x.as_mut()) {
        Some(parent) => parent.children.push(s),
        None => top.push(s),
    }
}

fn matching_paren(t: &str, open: usize) -> usize {
    let mut depth = 0;
    for (i, c) in t[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return open + i;
                }
            }
            _ => {}
        }
    }
    t.len()
}

/// Teile zwischen Kommas auf oberster Klammerebene.
fn split_params(t: &str, from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut v = Vec::new();
    let mut depth = 0;
    let mut s = from;
    for (i, c) in t[from..to.min(t.len())].char_indices() {
        match c {
            '(' | '{' => depth += 1,
            ')' | '}' => depth -= 1,
            ',' if depth == 0 => {
                v.push((s, from + i));
                s = from + i + 1;
            }
            _ => {}
        }
    }
    v.push((s, to.min(t.len())));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::testutil::*;
    use crate::text::Encoding;

    const VBS: &str = "Option Explicit\r\nDim fso, zaehler\r\nConst MAX = 10\r\n\r\nSub Hallo(ByVal name)\r\n  Dim i\r\n  For i = 1 To MAX\r\n    zaehler = zaehler + i\r\n    tippfehler = 1\r\n  Next\r\n  If name = \"\" Then Exit Sub\r\n  If i > 1 Then\r\n    WScript.Echo \"x\" ' Kommentar mit End If\r\n  End If\r\nEnd Sub\r\n\r\nFunction Doppelt(x)\r\n  Doppelt = x * 2\r\nEnd Function\r\n\r\nSub Hallo()\r\n  Dim i\r\n";

    #[test]
    fn vbscript_blocks_names_and_checks() {
        let (d, a) = analyze_at(&Vb { dialect: None }, VBS, "file:///C:/p/a.vbs");
        assert_eq!(names(&a), vec!["fso", "zaehler", "MAX", "Hallo", "Doppelt", "Hallo"]);
        assert_eq!(codes(&a), vec!["undeclared", "duplicate-name", "unclosed-block"], "{:?}", a.diags);
        with_cx(|cx| {
            // lokales i und Modul-zaehler
            let r = core::references(&Vb { dialect: None }, &d, &a, at(&d, "zaehler + i"), true, cx, Encoding::Utf16);
            assert_eq!(r.as_array().unwrap().len(), 3);
            let def = core::definition(&Vb { dialect: None }, &d, &a, at(&d, "i = 1"), cx, Encoding::Utf16);
            assert_eq!(def[0]["range"]["start"]["line"], 5);
            let def = core::definition(&Vb { dialect: None }, &d, &a, at(&d, "name = \"\""), cx, Encoding::Utf16);
            assert_eq!(def[0]["range"]["start"]["line"], 4, "Parameter");
            assert!(Vb { dialect: None }.hover(&d, at(&d, "Echo") - 3, &a, cx).unwrap().contains("Windows Script Host"));
            let it = core::completion(&Vb { dialect: None }, &d, &a, at(&d, "MAX\r\n    zaehler") + 2, cx);
            assert!(it.iter().any(|i| i.label == "MAX"));
        });
        let r = core::rename(&Vb { dialect: None }, &d, &a, at(&d, "Doppelt(x)"), "Mal2", Encoding::Utf16).unwrap();
        assert_eq!(r["changes"]["file:///C:/p/a.vbs"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn vba_property_and_type_blocks() {
        let src = "Private Type Punkt\n  X As Long\n  Y As Long\nEnd Type\nPrivate mName As String\nPublic Property Get Name() As String\n  Name = mName\nEnd Property\nPublic Property Let Name(v As String)\n  mName = v\nEnd Property\nSub T()\n  Do While True\n  Loop\n  While x\n  Wend\n  Select Case 1\n  End Select\n  End If\nEnd Sub\n";
        let (_, a) = analyze_at(&Vb { dialect: None }, src, "file:///C:/p/a.bas");
        assert_eq!(codes(&a), vec!["unmatched-end"], "{:?}", a.diags);
        assert!(names(&a).contains(&"Punkt".to_string()) && names(&a).contains(&"X".to_string()));
    }

    #[test]
    fn vbnet_structure() {
        let src = "Imports System\nNamespace Demo\n  Public Class Kunde\n    Implements IDisposable\n    Public Property Name As String\n    Private _alter As Integer\n    Public Property Alter As Integer\n      Get\n        Return _alter\n      End Get\n      Set(value As Integer)\n        _alter = value\n      End Set\n    End Property\n    Public Sub Dispose() Implements IDisposable.Dispose\n      Dim f = Function(x) x + 1\n      Using s As New IO.MemoryStream()\n      End Using\n      Try\n      Catch ex As Exception\n      End Try\n    End Sub\n  End Class\n  Public Interface IFoo\n    Sub Bar()\n  End Interface\nEnd Namespace\n";
        let (_, a) = analyze_at(&Vb { dialect: None }, src, "file:///C:/p/a.vb");
        assert!(a.diags.is_empty(), "{:?}", a.diags);
        assert_eq!(a.symbols.len(), 1);
        assert_eq!(a.symbols[0].kind, sym::NAMESPACE);
        let n = names(&a);
        assert!(["Kunde", "_alter", "Alter", "Dispose", "IFoo"].iter().all(|x| n.iter().any(|y| y == x)), "{n:?}");
        let (_, a) = analyze_at(&Vb { dialect: Some(Dialect::Net) }, "Class A\n  Sub B()\n  End Sub\n", "file:///C:/p/x.txt");
        assert_eq!(codes(&a), vec!["unclosed-block"]);
    }
}
