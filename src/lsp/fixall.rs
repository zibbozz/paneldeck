//! Auswahl für MCP `fix_all` (#397, 3.5.0) – rein, ohne egui. Die Oberfläche (`app::editor_ui::smart_agent`) fragt
//! den Server und wendet an; hier steht, **was** angewendet werden darf.
//!
//! Entscheidungen zu #397: `fix_all` nimmt die Code-Aktion `source.fixAll` des Servers; hat er keine (oder keine, die
//! Paneldeck anwenden darf), alle *bevorzugten* Quick-Fixes (`isPreferred`) der aktuellen Diagnosen. Für Agenten gilt
//! zusätzlich zu den Regeln aus Teil 1 ([`super::edit::plan`]) das Vorsichtigste:
//! - keine Befehle (`workspace/executeCommand` wird nie gesendet), keine abgeschalteten Aktionen;
//! - keine Datei-Operationen und nichts Abgelehntes (ein abgelehnter Teil verwirft die ganze Aktion);
//! - nur das offene Dokument selbst, im Stand, den der Server kannte – eine Aktion, die eine andere (offene oder
//!   geschlossene) Datei berührt, wird übersprungen; ebenso eine, die eine Bestätigung verlangt;
//! - überlappt eine Aktion eine schon gewählte, wird sie übersprungen (alles zusammen ist **ein** Rückgängig-Schritt).
//!
//! Jede übersprungene Aktion bekommt einen stabilen Grund ([`Skip::code`]) für die Antwort an den Agenten.

use super::edit::{check_edits, EditPlan, Refusal, Target, TextEdit};
use super::features::CodeAction;

/// Art der Code-Aktion „alles beheben“.
pub const FIX_ALL_KIND: &str = "source.fixAll";
/// Höchstzahl der übersprungenen Aktionen in einer Antwort.
pub const MAX_SKIPPED: usize = 100;

/// Art `source.fixAll` bzw. `source.fixAll.…` (z. B. `source.fixAll.eslint`).
pub fn is_fix_all(a: &CodeAction) -> bool {
    a.kind.as_deref().is_some_and(|k| k == FIX_ALL_KIND || k.starts_with("source.fixAll."))
}

/// Art `quickfix` bzw. `quickfix.…`.
pub fn is_quick_fix(a: &CodeAction) -> bool {
    a.kind.as_deref().is_some_and(|k| k == "quickfix" || k.starts_with("quickfix."))
}

/// Lohnt die Frage nach `source.fixAll`? Nennt der Server seine Arten (`codeActionKinds`), nur wenn `source` bzw.
/// `source.fixAll…` dabei ist; ohne Liste ja (unbekannt).
pub fn may_fix_all(kinds: &[String]) -> bool {
    kinds.is_empty() || kinds.iter().any(|k| k == "source" || k == FIX_ALL_KIND || k.starts_with("source.fixAll."))
}

/// Warum eine Aktion nicht angewendet wird.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skip {
    /// Vom Server abgeschaltet.
    Disabled,
    /// Führt einen Befehl des Servers aus – Paneldeck führt keine Befehle aus.
    Command,
    /// Ohne Bearbeitung (auch nach `codeAction/resolve`).
    NoEdit,
    /// Ein Teil wurde nach den Regeln aus Teil 1 abgelehnt (Datei-Operation, außerhalb der Wurzel, alter Stand …).
    Refused(Refusal),
    /// Berührt eine andere Datei als das offene Dokument.
    OtherFiles,
    /// Der Server verlangt eine Bestätigung – die gibt nur der Nutzer.
    NeedsConfirmation,
    /// Überlappt eine schon gewählte Aktion.
    Overlap,
    /// `codeAction/resolve` ging nicht (Fehler, Zeitgrenze, unbrauchbare Antwort).
    ResolveFailed,
}

impl Skip {
    /// Stabiler Grund für die Antwort (`skipped[].reason`): `disabled`, `command`, `no_edit`, `other_files`,
    /// `needs_confirmation`, `overlap`, `resolve_failed` oder der Code der Ablehnung ([`Refusal::code`], z. B.
    /// `resource_operation`, `outside_root`, `version_mismatch`).
    pub fn code(&self) -> &'static str {
        match self {
            Skip::Disabled => "disabled",
            Skip::Command => "command",
            Skip::NoEdit => "no_edit",
            Skip::Refused(r) => r.code(),
            Skip::OtherFiles => "other_files",
            Skip::NeedsConfirmation => "needs_confirmation",
            Skip::Overlap => "overlap",
            Skip::ResolveFailed => "resolve_failed",
        }
    }
}

/// Was mit einer Aktion geschieht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Anwendbar: diese Änderungen am offenen Dokument (Positionen in der Kodierung des Servers).
    Apply(Vec<TextEdit>),
    /// Bearbeitung erst über `codeAction/resolve` holen (danach erneut [`classify`]).
    Resolve,
    Skip(Skip),
}

/// Die Änderungen eines geprüften Plans, wenn er nur das offene Dokument `own_uri` im Stand `own_version` betrifft.
pub fn own_edits(p: &EditPlan, own_uri: &str, own_version: i64) -> Result<Vec<TextEdit>, Skip> {
    if let Some(r) = p.refused.first() {
        return Err(Skip::Refused(r.reason.clone()));
    }
    if p.needs_confirmation {
        return Err(Skip::NeedsConfirmation);
    }
    let mut edits = Vec::new();
    for f in p.files.iter().filter(|f| !f.edits.is_empty()) {
        match &f.target {
            Target::Open { uri, version } if uri == own_uri => {
                if *version != own_version {
                    return Err(Skip::Refused(Refusal::VersionMismatch { expected: Some(own_version), current: Some(*version) }));
                }
                edits.extend(f.edits.iter().cloned());
            }
            _ => return Err(Skip::OtherFiles),
        }
    }
    if edits.is_empty() {
        return Err(Skip::NoEdit);
    }
    Ok(edits)
}

/// Eine Aktion für einen Agenten einordnen (`own_uri`/`own_version` = das offene Dokument beim Server).
pub fn classify(a: &CodeAction, own_uri: &str, own_version: i64) -> Step {
    if a.disabled.is_some() {
        return Step::Skip(Skip::Disabled);
    }
    if a.command.is_some() {
        return Step::Skip(Skip::Command);
    }
    match &a.edit {
        None if a.resolvable => Step::Resolve,
        None => Step::Skip(Skip::NoEdit),
        Some(Err(r)) => Step::Skip(Skip::Refused(r.clone())),
        Some(Ok(p)) => match own_edits(p, own_uri, own_version) {
            Ok(e) => Step::Apply(e),
            Err(s) => Step::Skip(s),
        },
    }
}

/// Welche Aktionen einer Antwort in Frage kommen: im ersten Schritt die `source.fixAll`-Aktionen (der Server darf
/// trotz `only` andere schicken), im zweiten die bevorzugten Quick-Fixes.
pub fn candidates(actions: &[CodeAction], fix_all: bool) -> Vec<CodeAction> {
    actions.iter().filter(|a| if fix_all { is_fix_all(a) } else { is_quick_fix(a) && a.preferred }).cloned().collect()
}

/// Zusammengeführte Änderungen: alle angewendeten Aktionen (Titel) und die übersprungenen (Titel, Grund).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Merged {
    pub edits: Vec<TextEdit>,
    pub applied: Vec<String>,
    pub skipped: Vec<(String, Skip)>,
}

impl Merged {
    /// Aktion übersprungen (höchstens [`MAX_SKIPPED`] werden genannt).
    pub fn skip(&mut self, title: &str, why: Skip) {
        if self.skipped.len() < MAX_SKIPPED {
            self.skipped.push((title.to_string(), why));
        }
    }

    /// Änderungen einer Aktion dazunehmen, wenn sie keine schon gewählte überlappen; sonst übersprungen (`overlap`).
    pub fn add(&mut self, title: &str, edits: Vec<TextEdit>) {
        let mut all = self.edits.clone();
        all.extend(edits.iter().cloned());
        match check_edits(&all) {
            Ok(_) => {
                self.edits = all;
                self.applied.push(title.to_string());
            }
            Err(r) => self.skip(title, if r == Refusal::Overlap { Skip::Overlap } else { Skip::Refused(r) }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::edit::{plan, EditScope};
    use crate::lsp::features::parse_code_action;
    use serde_json::{json, Value};
    use std::collections::HashMap;

    fn root() -> std::path::PathBuf {
        std::env::temp_dir().join("pd-fixall-proj")
    }

    fn uri(name: &str) -> String {
        crate::lsp::proto::path_to_uri(&root().join(name).to_string_lossy())
    }

    fn rng(l: u32, a: u32, b: u32) -> Value {
        json!({"start": {"line": l, "character": a}, "end": {"line": l, "character": b}})
    }

    /// Code-Aktion wie vom Server, die Bearbeitung geprüft wie im Client (offen: `a.rs` in Version 3).
    fn action(v: Value) -> CodeAction {
        let scope = EditScope::local(&root());
        let now: HashMap<String, i64> = [(uri("a.rs"), 3)].into();
        let mut p = |e: &Value| plan(e, Some(&scope), &now, Some(&now));
        parse_code_action(&v, &mut p, true).unwrap()
    }

    fn edit(u: &str, l: u32, a: u32, b: u32, t: &str) -> Value {
        json!({"changes": {u: [{"range": rng(l, a, b), "newText": t}]}})
    }

    #[test]
    fn kinds_and_whether_to_ask_for_fix_all() {
        let k = |kind: &str| action(json!({"title": "x", "kind": kind}));
        assert!(is_fix_all(&k("source.fixAll")) && is_fix_all(&k("source.fixAll.eslint")));
        assert!(!is_fix_all(&k("source.fixAllX")) && !is_fix_all(&k("source")) && !is_fix_all(&k("quickfix")));
        assert!(is_quick_fix(&k("quickfix")) && is_quick_fix(&k("quickfix.add")) && !is_quick_fix(&k("refactor")));
        assert!(may_fix_all(&[]), "ohne Liste: fragen");
        assert!(may_fix_all(&["quickfix".into(), "source".into()]) && may_fix_all(&["source.fixAll.ts".into()]));
        assert!(!may_fix_all(&["quickfix".into(), "refactor".into(), "source.organizeImports".into()]));
    }

    #[test]
    fn only_edits_of_the_open_document_without_commands_or_file_operations_apply() {
        let (a, b) = (uri("a.rs"), uri("b.rs"));
        let ok = action(json!({"title": "Fix", "kind": "quickfix", "isPreferred": true, "edit": edit(&a, 0, 0, 1, "x")}));
        assert!(matches!(classify(&ok, &a, 3), Step::Apply(e) if e.len() == 1));
        // Anderer Stand des Servers als beim Start: abgelehnt
        assert_eq!(classify(&ok, &a, 4), Step::Skip(Skip::Refused(Refusal::VersionMismatch { expected: Some(4), current: Some(3) })));
        let cmd = action(json!({"title": "Run", "kind": "quickfix", "command": {"title": "Run", "command": "x.run"}, "edit": edit(&a, 0, 0, 1, "x")}));
        assert_eq!(classify(&cmd, &a, 3), Step::Skip(Skip::Command), "Befehle nie");
        let bare = action(json!({"title": "Bare", "command": "x.bare"}));
        assert_eq!(classify(&bare, &a, 3), Step::Skip(Skip::Command));
        let off = action(json!({"title": "Off", "kind": "quickfix", "disabled": {"reason": "no"}, "edit": edit(&a, 0, 0, 1, "x")}));
        assert_eq!(classify(&off, &a, 3), Step::Skip(Skip::Disabled));
        let other = action(json!({"title": "Other", "kind": "quickfix", "edit": edit(&b, 0, 0, 0, "y")}));
        assert_eq!(classify(&other, &a, 3), Step::Skip(Skip::OtherFiles), "geschlossene Datei");
        let both = action(json!({"title": "Both", "kind": "quickfix", "edit": {"changes": {a.clone(): [{"range": rng(0, 0, 0), "newText": "x"}], b.clone(): [{"range": rng(0, 0, 0), "newText": "y"}]}}}));
        assert_eq!(classify(&both, &a, 3), Step::Skip(Skip::OtherFiles), "auch zusammen mit dem eigenen Dokument");
        let create = action(json!({"title": "New", "kind": "quickfix", "edit": {"documentChanges": [{"kind": "create", "uri": uri("c.rs")}]}}));
        assert_eq!(classify(&create, &a, 3).clone(), Step::Skip(Skip::Refused(Refusal::ResourceOperation)));
        assert_eq!(Skip::Refused(Refusal::ResourceOperation).code(), "resource_operation");
        let outside = action(json!({"title": "Out", "kind": "quickfix", "edit": edit("file:///c:/elsewhere/x.rs", 0, 0, 0, "y")}));
        assert!(matches!(classify(&outside, &a, 3), Step::Skip(Skip::Refused(_))));
        let confirm = action(json!({"title": "Ask", "kind": "quickfix", "edit": {"changes": {a.clone(): [{"range": rng(0, 0, 0), "newText": "x"}]}, "changeAnnotations": {"c": {"label": "l", "needsConfirmation": true}}}}));
        assert_eq!(classify(&confirm, &a, 3), Step::Skip(Skip::NeedsConfirmation));
        let empty = action(json!({"title": "Empty", "kind": "quickfix", "edit": {"changes": {}}}));
        assert_eq!(classify(&empty, &a, 3), Step::Skip(Skip::NoEdit));
        let lazy = action(json!({"title": "Lazy", "kind": "quickfix", "data": 1}));
        assert_eq!(classify(&lazy, &a, 3), Step::Resolve, "über codeAction/resolve");
        let mut resolved = lazy.clone();
        resolved.resolvable = false;
        assert_eq!(classify(&resolved, &a, 3), Step::Skip(Skip::NoEdit), "nach resolve ohne Bearbeitung");
        for (s, c) in [(Skip::Disabled, "disabled"), (Skip::Command, "command"), (Skip::NoEdit, "no_edit"), (Skip::OtherFiles, "other_files"), (Skip::NeedsConfirmation, "needs_confirmation"), (Skip::Overlap, "overlap"), (Skip::ResolveFailed, "resolve_failed")] {
            assert_eq!(s.code(), c);
        }
    }

    #[test]
    fn fix_all_first_then_only_preferred_quick_fixes() {
        let a = uri("a.rs");
        let list = vec![
            action(json!({"title": "All", "kind": "source.fixAll.x", "edit": edit(&a, 0, 0, 0, "a")})),
            action(json!({"title": "Organize", "kind": "source.organizeImports", "edit": edit(&a, 0, 0, 0, "o")})),
            action(json!({"title": "Pref", "kind": "quickfix", "isPreferred": true, "edit": edit(&a, 1, 0, 0, "p")})),
            action(json!({"title": "Plain", "kind": "quickfix", "edit": edit(&a, 2, 0, 0, "q")})),
            action(json!({"title": "Refactor", "kind": "refactor", "isPreferred": true, "edit": edit(&a, 3, 0, 0, "r")})),
        ];
        assert_eq!(candidates(&list, true).iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["All"], "nur source.fixAll, auch wenn der Server mehr schickt");
        assert_eq!(candidates(&list, false).iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["Pref"], "nur bevorzugte Quick-Fixes");
        assert!(candidates(&[], true).is_empty());
    }

    #[test]
    fn overlapping_fixes_are_skipped_and_the_rest_merges() {
        let te = |l: u32, a: u32, b: u32| {
            let v = json!({"range": rng(l, a, b), "newText": "z"});
            TextEdit::parse(&v).unwrap()
        };
        let mut m = Merged::default();
        m.add("one", vec![te(0, 0, 3)]);
        m.add("two", vec![te(0, 2, 4)]);
        m.add("three", vec![te(1, 0, 1), te(2, 0, 0)]);
        m.add("insert", vec![te(0, 3, 3)]);
        assert_eq!(m.applied, ["one", "three", "insert"]);
        assert_eq!(m.skipped, vec![("two".to_string(), Skip::Overlap)]);
        assert_eq!(m.edits.len(), 4);
        for i in 0..(MAX_SKIPPED + 5) {
            m.skip(&format!("s{i}"), Skip::Command);
        }
        assert_eq!(m.skipped.len(), MAX_SKIPPED, "begrenzt");
    }
}
