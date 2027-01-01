//! Inlay-Hinweise (#441) und semantische Tokens (#442) zum Zeichnen: je Zeile vorbereitet, Farben aus dem Theme.
//! Hinweise sind nur Anzeige – sie stehen nie im Text (Auswahl, Kopieren und Speichern sehen sie nicht).

use crate::lsp::features::Location;
use crate::lsp::proto::Encoding;
use crate::theme::tokens::UiColors;
use eframe::egui::Color32;
use std::collections::BTreeMap;

/// Längster gezeigter Hinweis (Zeichen, mit „…“).
pub(crate) const INLAY_MAX_CHARS: usize = 30;

/// Ein Inlay-Hinweis in einer Zeile.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct InlayEntry {
    /// Zeichenspalte in der Zeile (der Hinweis steht davor).
    pub col: usize,
    /// Gezeigter Text (gekürzt, mit Abständen).
    pub text: String,
    /// Breite in Spalten.
    pub width: usize,
    pub tooltip: Option<String>,
    pub target: Option<Location>,
}

/// Hinweise je Zeile (nach Spalte sortiert) und die Kodierung des Servers (für Sprünge).
#[derive(Clone, Debug, Default)]
pub(crate) struct Inlays {
    pub lines: BTreeMap<usize, Vec<InlayEntry>>,
    pub enc: Encoding,
}

/// Text eines Hinweises: höchstens [`INLAY_MAX_CHARS`] Zeichen, Abstände des Servers als Leerzeichen.
pub(crate) fn inlay_text(label: &str, pad_l: bool, pad_r: bool) -> String {
    let mut t: String = label.chars().take(INLAY_MAX_CHARS).collect();
    if label.chars().count() > INLAY_MAX_CHARS {
        t.pop();
        t.push('…');
    }
    format!("{}{t}{}", if pad_l { " " } else { "" }, if pad_r { " " } else { "" })
}

impl Inlays {
    /// Zusätzliche Spalten vor Zeichenspalte `col` der Zeile `line` (Länge `len`): Hinweise davor, und einer genau an
    /// `col`, solange das nicht das Zeilenende ist (der Cursor am Zeilenende steht vor dem Hinweis).
    pub fn shift(&self, line: usize, col: usize, len: usize) -> usize {
        self.lines.get(&line).map_or(0, |v| v.iter().filter(|h| h.col < col || (h.col == col && col < len)).map(|h| h.width).sum())
    }

    /// Spalten der Hinweise am Ende der Zeile `line` (Länge `len`), hinter dem Cursor am Zeilenende.
    pub fn tail(&self, line: usize, len: usize) -> usize {
        self.lines.get(&line).map_or(0, |v| v.iter().filter(|h| h.col >= len).map(|h| h.width).sum())
    }

    /// Spalten der Hinweise, die in `line` vor Zeichenspalte `col` stehen – ohne die genau an `col` (Umbruch).
    pub fn before(&self, line: usize, col: usize) -> usize {
        self.lines.get(&line).map_or(0, |v| v.iter().filter(|h| h.col < col).map(|h| h.width).sum())
    }
}

/// Darstellung eines semantischen Tokens (Index in [`sem_palette`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum SemStyle {
    Parameter,
    Field,
    Namespace,
    EnumMember,
    Macro,
    TypeParameter,
    Mutable,
    Static,
    Type,
    Function,
    Variable,
    Keyword,
    Comment,
    String,
    Number,
    Operator,
    Escape,
    Attribute,
    Constant,
}

pub(crate) const SEM_N: usize = 19;

/// Farben der Darstellungen.
pub(crate) fn sem_palette(u: &UiColors) -> [Color32; SEM_N] {
    use SemStyle::*;
    let mut p = [Color32::PLACEHOLDER; SEM_N];
    for (s, c) in [
        (Parameter, u.code_parameter),
        (Field, u.code_field),
        (Namespace, u.code_namespace),
        (EnumMember, u.code_enum_member),
        (Macro, u.code_macro),
        (TypeParameter, u.code_type_parameter),
        (Mutable, u.code_mutable),
        (Static, u.code_static),
        (Type, u.code_type),
        (Function, u.code_function),
        (Variable, u.code_variable),
        (Keyword, u.code_keyword),
        (Comment, u.code_comment),
        (String, u.code_string),
        (Number, u.code_number),
        (Operator, u.code_operator),
        (Escape, u.code_escape),
        (Attribute, u.code_attribute),
        (Constant, u.code_constant),
    ] {
        p[s as usize] = c;
    }
    p
}

/// Art des Servers (Name aus der Legende) → Darstellung; unbekannte (Klammern, Satzzeichen …) bleiben bei der
/// Syntaxfärbung.
pub(crate) fn sem_style(kind: &str) -> Option<SemStyle> {
    use SemStyle::*;
    Some(match kind {
        "parameter" | "constParameter" | "selfParameter" => Parameter,
        "property" | "event" => Field,
        "namespace" | "module" | "crateRoot" | "package" => Namespace,
        "enumMember" => EnumMember,
        "macro" | "derive" | "deriveHelper" | "attributeBracket" => Macro,
        "typeParameter" | "lifetime" => TypeParameter,
        "type" | "class" | "enum" | "interface" | "struct" | "builtinType" | "typeAlias" | "union" | "trait" => Type,
        "function" | "method" | "builtinFunction" => Function,
        "variable" | "label" => Variable,
        "keyword" | "modifier" | "selfKeyword" | "selfTypeKeyword" => Keyword,
        "comment" => Comment,
        "string" => String,
        "number" => Number,
        "operator" => Operator,
        "regexp" | "escapeSequence" | "formatSpecifier" => Escape,
        "decorator" | "attribute" => Attribute,
        "boolean" | "enumConstant" => Constant,
        _ => return None,
    })
}

/// Bits der Legende für `mutable`, `static`, `deprecated`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModBits {
    pub mutable: u32,
    pub stat: u32,
    pub deprecated: u32,
}

impl ModBits {
    pub fn from_legend(mods: &[String]) -> ModBits {
        let bit = |n: &str| mods.iter().position(|m| m == n).filter(|i| *i < 32).map_or(0, |i| 1u32 << i);
        ModBits { mutable: bit("mutable"), stat: bit("static"), deprecated: bit("deprecated") }
    }

    /// Vorrang: veränderlich > statisch > Art.
    pub fn style(&self, kind: Option<SemStyle>, mods: u32) -> Option<SemStyle> {
        if mods & self.mutable != 0 && self.mutable != 0 {
            Some(SemStyle::Mutable)
        } else if mods & self.stat != 0 && self.stat != 0 {
            Some(SemStyle::Static)
        } else {
            kind
        }
    }
}

/// Ein gefärbter Bereich einer Zeile (Zeichenspalten).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SemSpan {
    pub start: usize,
    pub end: usize,
    pub style: Option<SemStyle>,
    pub deprecated: bool,
}

/// Bereiche je Zeile (sortiert, ohne Überlappung).
pub(crate) type SemMap = BTreeMap<usize, Vec<SemSpan>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inlay_text_is_shortened_and_shift_counts_hints_before_the_column() {
        assert_eq!(inlay_text(": i32", false, true), ": i32 ");
        let long = "x".repeat(40);
        let t = inlay_text(&long, false, false);
        assert_eq!((t.chars().count(), t.ends_with('…')), (INLAY_MAX_CHARS, true));
        let mut m = Inlays::default();
        m.lines.insert(0, vec![InlayEntry { col: 3, text: ": T".into(), width: 3, tooltip: None, target: None }, InlayEntry { col: 10, text: " x".into(), width: 2, tooltip: None, target: None }]);
        assert_eq!(m.shift(0, 2, 10), 0);
        assert_eq!(m.shift(0, 3, 10), 3, "Zeichen an der Stelle steht hinter dem Hinweis");
        assert_eq!(m.shift(0, 10, 10), 3, "am Zeilenende steht der Cursor davor");
        assert_eq!(m.shift(1, 5, 10), 0);
    }

    #[test]
    fn semantic_styles_follow_mutable_static_kind() {
        let b = ModBits::from_legend(&["declaration".into(), "static".into(), "mutable".into(), "deprecated".into()]);
        assert_eq!((b.stat, b.mutable, b.deprecated), (2, 4, 8));
        assert_eq!(b.style(sem_style("variable"), 4 | 2), Some(SemStyle::Mutable));
        assert_eq!(b.style(sem_style("variable"), 2), Some(SemStyle::Static));
        assert_eq!(b.style(sem_style("parameter"), 1), Some(SemStyle::Parameter));
        assert_eq!(b.style(sem_style("brace"), 0), None);
        assert_eq!(ModBits::from_legend(&[]).style(Some(SemStyle::Field), 7), Some(SemStyle::Field));
    }
}
