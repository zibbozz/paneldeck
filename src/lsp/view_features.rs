//! Anfragen der Editor-Ansicht (3.13.0): Faltbereiche (#443), Code-Lens (#438), Aufruf- und Typhierarchie (#439),
//! Inlay-Hinweise (#441), semantische Tokens (#442). Nur Typen und robuste Leser der Antworten (LSP 3.17,
//! Grenzen gegen riesige Antworten) – kein egui, keine Fäden. Nichts davon ändert Text, und Befehle des Servers führt
//! Paneldeck nie aus.

use super::proto::Span;
use serde_json::Value;

/// Höchstzahl Faltbereiche je Antwort.
pub const MAX_FOLDING_RANGES: usize = 50_000;

/// Ein Faltbereich des Servers (Zeilen; `end_line` = letzte verborgene Zeile bei `lineFoldingOnly`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldingRange {
    pub start_line: u32,
    pub end_line: u32,
    /// `comment`, `imports`, `region` oder eigene Art des Servers.
    pub kind: Option<String>,
    /// Platzhaltertext des Servers (Fremdtext: wird vor dem Zeigen bereinigt und gekürzt).
    pub collapsed_text: Option<String>,
}

/// `FoldingRange[]` bzw. `null`: Bereiche ohne Zeilen oder mit `end < start` fallen weg.
pub fn parse_folding_ranges(v: &Value) -> Vec<FoldingRange> {
    let Some(a) = v.as_array() else { return Vec::new() };
    a.iter()
        .take(MAX_FOLDING_RANGES)
        .filter_map(|r| {
            let start_line = u32::try_from(r.get("startLine")?.as_u64()?).ok()?;
            let end_line = u32::try_from(r.get("endLine")?.as_u64()?).ok()?;
            (end_line > start_line).then(|| FoldingRange {
                start_line,
                end_line,
                kind: r.get("kind").and_then(Value::as_str).filter(|k| k.len() <= 40).map(str::to_string),
                collapsed_text: r.get("collapsedText").and_then(Value::as_str).map(|t| super::features::cap(t, 200)),
            })
        })
        .collect()
}

/// Höchstzahl Einträge einer Hierarchie-Antwort.
pub const MAX_HIER: usize = 500;

/// Ein Eintrag der Aufruf- oder Typhierarchie (`CallHierarchyItem`/`TypeHierarchyItem`). `raw` geht unverändert an den
/// Server zurück (Folgeanfragen).
#[derive(Clone, Debug, PartialEq)]
pub struct HierItem {
    pub name: String,
    pub kind: super::features::SymbolKind,
    pub detail: Option<String>,
    pub deprecated: bool,
    pub loc: super::features::Location,
    pub raw: Value,
}

fn hier_item(v: &Value, scope: Option<&super::edit::EditScope>) -> Option<HierItem> {
    let name = super::features::cap(v.get("name")?.as_str()?, super::features::MAX_NAME);
    let uri = v.get("uri")?.as_str()?;
    let range = Span::parse(v.get("range")?)?;
    let selection = v.get("selectionRange").and_then(Span::parse).unwrap_or(range);
    let (path, inside_root) = super::edit::locate(scope, uri);
    Some(HierItem {
        name,
        kind: super::features::SymbolKind::from_num(v.get("kind").and_then(Value::as_i64).unwrap_or(13)),
        detail: v.get("detail").and_then(Value::as_str).map(|d| super::features::cap(d, 200)).filter(|d| !d.is_empty()),
        deprecated: v.get("tags").and_then(Value::as_array).is_some_and(|t| t.iter().any(|x| x.as_i64() == Some(1))),
        loc: super::features::Location { uri: super::features::cap(uri, super::features::MAX_NAME), path, inside_root, range, selection, origin: None },
        raw: v.clone(),
    })
}

/// `CallHierarchyItem[]`/`TypeHierarchyItem[]` (Vorbereitung, Ober-/Untertypen) bzw. `null`.
pub fn parse_hier_items(v: &Value, scope: Option<&super::edit::EditScope>) -> Vec<HierItem> {
    let Some(a) = v.as_array() else { return Vec::new() };
    a.iter().take(MAX_HIER).filter_map(|i| hier_item(i, scope)).collect()
}

/// `CallHierarchyIncomingCall[]` (`from`) bzw. `CallHierarchyOutgoingCall[]` (`to`): Eintrag und Aufrufstellen
/// (`fromRanges`, höchstens 50).
pub fn parse_calls(v: &Value, field: &str, scope: Option<&super::edit::EditScope>) -> Vec<(HierItem, Vec<Span>)> {
    let Some(a) = v.as_array() else { return Vec::new() };
    a.iter()
        .take(MAX_HIER)
        .filter_map(|c| {
            let item = hier_item(c.get(field)?, scope)?;
            let ranges = c.get("fromRanges").and_then(Value::as_array).map(|r| r.iter().take(50).filter_map(Span::parse).collect()).unwrap_or_default();
            Some((item, ranges))
        })
        .collect()
}

/// Höchstzahl Inlay-Hinweise je Antwort.
pub const MAX_INLAY: usize = 5_000;

/// Ein Inlay-Hinweis (Fremdtext, nur zum Zeigen; `textEdits` übernimmt Paneldeck nie).
#[derive(Clone, Debug, PartialEq)]
pub struct InlayHint {
    pub pos: super::proto::Pos,
    pub label: String,
    /// 1 = Typ, 2 = Parameter.
    pub kind: Option<u8>,
    pub pad_left: bool,
    pub pad_right: bool,
    pub tooltip: Option<String>,
    /// Ziel eines Teils (Strg+Klick).
    pub target: Option<super::features::Location>,
}

fn markup_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(_) => v.get("value").and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
    .map(|t| super::features::cap(&t, 2000))
    .filter(|t| !t.trim().is_empty())
}

/// `InlayHint[]` bzw. `null`.
pub fn parse_inlay_hints(v: &Value, scope: Option<&super::edit::EditScope>) -> Vec<InlayHint> {
    let Some(a) = v.as_array() else { return Vec::new() };
    a.iter()
        .take(MAX_INLAY)
        .filter_map(|h| {
            let pos = super::proto::Pos::parse(h.get("position")?)?;
            let mut tooltip = h.get("tooltip").and_then(markup_text);
            let mut target = None;
            let label = match h.get("label")? {
                Value::String(s) => s.clone(),
                Value::Array(parts) => {
                    let mut out = String::new();
                    for p in parts.iter().take(50) {
                        out.push_str(p.get("value").and_then(Value::as_str).unwrap_or(""));
                        if tooltip.is_none() {
                            tooltip = p.get("tooltip").and_then(markup_text);
                        }
                        if target.is_none()
                            && let Some(l) = p.get("location")
                        {
                            target = super::features::parse_locations(l, scope).into_iter().next();
                        }
                    }
                    out
                }
                _ => return None,
            };
            // Nur eine Zeile, ohne Steuerzeichen.
            let label: String = label.lines().next().unwrap_or("").chars().filter(|c| !c.is_control()).take(200).collect();
            if label.trim().is_empty() {
                return None;
            }
            Some(InlayHint {
                pos,
                label,
                kind: h.get("kind").and_then(Value::as_u64).filter(|k| (1..=2).contains(k)).map(|k| k as u8),
                pad_left: h.get("paddingLeft").and_then(Value::as_bool).unwrap_or(false),
                pad_right: h.get("paddingRight").and_then(Value::as_bool).unwrap_or(false),
                tooltip,
                target,
            })
        })
        .collect()
}

/// Höchstzahl Zahlen in semantischen Tokens (5 je Token).
pub const MAX_SEM_DATA: usize = 2_500_000;

/// Antwort auf `semanticTokens/full`, `/full/delta` oder `/range`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SemTokens {
    pub result_id: Option<String>,
    /// Vollständige Daten …
    pub data: Option<Vec<u32>>,
    /// … oder Änderungen gegenüber der vorigen Antwort: (Anfang, Anzahl zu löschen, neue Zahlen).
    pub edits: Option<Vec<(usize, usize, Vec<u32>)>>,
}

fn u32s(v: &Value) -> Option<Vec<u32>> {
    let a = v.as_array()?;
    if a.len() > MAX_SEM_DATA {
        return None;
    }
    a.iter().map(|x| x.as_u64().and_then(|n| u32::try_from(n).ok())).collect()
}

pub fn parse_sem_tokens(v: &Value) -> Option<SemTokens> {
    let result_id = v.get("resultId").and_then(Value::as_str).map(|s| super::features::cap(s, 200));
    if let Some(d) = v.get("data") {
        return Some(SemTokens { result_id, data: Some(u32s(d)?), edits: None });
    }
    let e = v.get("edits")?.as_array()?;
    let mut edits = Vec::new();
    for x in e.iter().take(10_000) {
        let start = x.get("start")?.as_u64()? as usize;
        let del = x.get("deleteCount")?.as_u64()? as usize;
        let data = match x.get("data") {
            Some(d) => u32s(d)?,
            None => Vec::new(),
        };
        edits.push((start, del, data));
    }
    Some(SemTokens { result_id, data: None, edits: Some(edits) })
}

/// Änderungen auf die vorigen Daten anwenden (`None` = passen nicht: neu anfragen).
pub fn apply_sem_edits(old: &[u32], edits: &[(usize, usize, Vec<u32>)]) -> Option<Vec<u32>> {
    let mut e: Vec<&(usize, usize, Vec<u32>)> = edits.iter().collect();
    e.sort_by_key(|x| x.0);
    let mut out = Vec::with_capacity(old.len());
    let mut at = 0usize;
    for (start, del, data) in e {
        // Zahlen des Servers: die Summe darf nicht überlaufen (sonst läge das Ende vor dem Anfang: Absturz beim Schneiden).
        let end = start.checked_add(*del).filter(|end| *end <= old.len())?;
        if *start < at {
            return None;
        }
        out.extend_from_slice(&old[at..*start]);
        out.extend_from_slice(data);
        at = end;
    }
    out.extend_from_slice(&old[at..]);
    (out.len() <= MAX_SEM_DATA).then_some(out)
}

/// Ein dekodiertes Token: Zeile, Anfang und Länge (Server-Kodierung), Art (Index der Legende), Modifikatoren (Bits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SemToken {
    pub line: u32,
    pub start: u32,
    pub len: u32,
    pub kind: u32,
    pub mods: u32,
}

/// Relative Kodierung (5 Zahlen je Token) in absolute Tokens wandeln; unvollständige Reste fallen weg.
pub fn decode_sem(data: &[u32]) -> Vec<SemToken> {
    let mut out = Vec::with_capacity(data.len() / 5);
    let (mut line, mut start) = (0u32, 0u32);
    for c in data.chunks_exact(5) {
        if c[0] > 0 {
            line = line.saturating_add(c[0]);
            start = c[1];
        } else {
            start = start.saturating_add(c[1]);
        }
        out.push(SemToken { line, start, len: c[2], kind: c[3], mods: c[4] });
    }
    out
}

/// Höchstzahl Code-Lens je Antwort.
pub const MAX_CODE_LENS: usize = 5_000;

/// Was eine Code-Lens tut – nur Arten, die Paneldeck selbst kennt und umsetzt (#438, Sicherheit): Befehle des Servers
/// werden nie ausgeführt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LensKind {
    References,
    Implementations,
}

/// Art zu einer Befehlskennung des Servers (`rust-analyzer.showReferences`, `editor.action.showReferences`,
/// `java.show.implementations` …); unbekannte → `None` (die Lens wird nicht gezeigt).
pub fn lens_kind(command: &str) -> Option<LensKind> {
    let c = command.to_ascii_lowercase().replace(['.', '_', '-'], "");
    if c.contains("showreferences") || c.ends_with("references") || c.contains("findreferences") {
        Some(LensKind::References)
    } else if c.contains("showimplementations") || c.contains("gotoimplementation") || c.ends_with("implementations") {
        Some(LensKind::Implementations)
    } else {
        None
    }
}

/// Eine Code-Lens des Servers: Bereich, Titel und Art (falls aufgelöst und bekannt), die rohe Lens für `codeLens/resolve`.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeLens {
    pub range: Span,
    /// Titel des Befehls (Fremdtext, gekürzt); `None` = noch nicht aufgelöst.
    pub title: Option<String>,
    pub kind: Option<LensKind>,
    /// Ohne Befehl: die Lens zum Auflösen.
    pub raw: Option<Value>,
}

fn lens_from(v: &Value) -> Option<CodeLens> {
    let range = Span::parse(v.get("range")?)?;
    match v.get("command").filter(|c| c.is_object()) {
        Some(c) => {
            let title = c.get("title").and_then(Value::as_str).map(|t| super::features::cap(t.lines().next().unwrap_or(""), 80)).filter(|t| !t.trim().is_empty());
            // rust-analyzer zeigt Implementierungen über `showReferences`: der Titel entscheidet dann.
            let kind = c.get("command").and_then(Value::as_str).and_then(lens_kind).map(|k| if title.as_deref().is_some_and(|t| t.to_lowercase().contains("implementation")) { LensKind::Implementations } else { k });
            Some(CodeLens { range, title, kind, raw: None })
        }
        None => Some(CodeLens { range, title: None, kind: None, raw: Some(v.clone()) }),
    }
}

/// `CodeLens[]` bzw. `null`.
pub fn parse_code_lens(v: &Value) -> Vec<CodeLens> {
    let Some(a) = v.as_array() else { return Vec::new() };
    a.iter().take(MAX_CODE_LENS).filter_map(lens_from).collect()
}

/// Antwort auf `codeLens/resolve`.
pub fn parse_code_lens_resolved(v: &Value) -> Option<CodeLens> {
    lens_from(v).filter(|l| l.raw.is_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn folding_ranges_are_read_robustly() {
        let v = json!([{"startLine": 1, "endLine": 4, "kind": "imports"}, {"startLine": 5, "endLine": 5}, {"startLine": 9, "endLine": 2}, {"startLine": 2, "endLine": 3, "collapsedText": "{…}"}, {"endLine": 3}, {"startLine": -1, "endLine": 3}]);
        let r = parse_folding_ranges(&v);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].start_line, r[0].end_line, r[0].kind.as_deref()), (1, 4, Some("imports")));
        assert_eq!(r[1].collapsed_text.as_deref(), Some("{…}"));
        assert!(parse_folding_ranges(&Value::Null).is_empty());
    }

    #[test]
    fn inlay_hints_are_read_without_edits_and_with_label_parts() {
        let v = json!([
            {"position": {"line": 2, "character": 5}, "label": ": i32", "kind": 1, "paddingLeft": true, "textEdits": [{"range": {}, "newText": "x"}]},
            {"position": {"line": 3, "character": 1}, "label": [{"value": "name"}, {"value": ":", "tooltip": "Parameter", "location": {"uri": "file:///c:/p/a.rs", "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}}}], "kind": 2},
            {"position": {"line": 1, "character": 0}, "label": "  "},
            {"label": "x"}
        ]);
        let h = parse_inlay_hints(&v, None);
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].label.as_str(), h[0].kind, h[0].pad_left), (": i32", Some(1), true));
        assert_eq!((h[1].label.as_str(), h[1].tooltip.as_deref()), ("name:", Some("Parameter")));
        assert!(h[1].target.is_some());
    }

    #[test]
    fn semantic_tokens_decode_and_deltas_apply() {
        let t = parse_sem_tokens(&json!({"resultId": "1", "data": [1, 2, 3, 0, 1, 0, 4, 2, 1, 0, 2, 0, 5, 2, 0]})).unwrap();
        let d = t.data.clone().unwrap();
        let toks = decode_sem(&d);
        assert_eq!(toks[0], SemToken { line: 1, start: 2, len: 3, kind: 0, mods: 1 });
        assert_eq!((toks[1].line, toks[1].start), (1, 6));
        assert_eq!((toks[2].line, toks[2].start), (3, 0));
        let e = parse_sem_tokens(&json!({"resultId": "2", "edits": [{"start": 5, "deleteCount": 5}]})).unwrap();
        let nd = apply_sem_edits(&d, e.edits.as_ref().unwrap()).unwrap();
        assert_eq!(nd.len(), 10);
        assert!(apply_sem_edits(&d, &[(14, 5, vec![])]).is_none(), "über das Ende");
        assert!(parse_sem_tokens(&json!({"data": [1, -1]})).is_none());
    }

    /// Review 3.13.0: unsinnige Zahlen des Servers in einer Änderungsliste beenden Paneldeck nicht.
    #[test]
    fn semantic_token_edits_with_overflowing_numbers_are_refused() {
        let old = [1, 2, 3, 0, 0, 1, 2, 3, 0, 0];
        for (start, del) in [(u64::MAX, 1), (1, u64::MAX), (u64::MAX, u64::MAX), (10, 1), (11, 0)] {
            let e = parse_sem_tokens(&json!({"resultId": "2", "edits": [{"start": start, "deleteCount": del, "data": [1]}]})).unwrap();
            assert!(apply_sem_edits(&old, e.edits.as_ref().unwrap()).is_none(), "{start} + {del}");
        }
        assert!(apply_sem_edits(&old, &[(0, 5, vec![]), (3, 1, vec![])]).is_none(), "überlappend");
        assert_eq!(apply_sem_edits(&old, &[(10, 0, vec![7])]).map(|d| d.len()), Some(11), "genau am Ende");
        // Riesige Abstände in den Daten selbst bleiben in den Grenzen.
        let t = decode_sem(&[u32::MAX, u32::MAX, u32::MAX, 0, 0, u32::MAX, 1, 1, 0, 0, 0, u32::MAX, 1, 0, 0]);
        assert_eq!((t.len(), t[2].line), (3, u32::MAX));
    }

    #[test]
    fn hierarchy_items_and_calls_are_read_with_their_raw_item() {
        let r = json!({"start": {"line": 1, "character": 0}, "end": {"line": 4, "character": 1}});
        let s = json!({"start": {"line": 1, "character": 3}, "end": {"line": 1, "character": 6}});
        let it = json!({"name": "run", "kind": 12, "uri": "file:///c:/p/a.rs", "range": r, "selectionRange": s, "data": {"x": 1}, "tags": [1], "detail": "fn run()"});
        let items = parse_hier_items(&json!([it, {"name": "bad"}]), None);
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].name.as_str(), items[0].kind, items[0].deprecated, items[0].detail.as_deref()), ("run", crate::lsp::features::SymbolKind::Function, true, Some("fn run()")));
        assert_eq!(items[0].raw["data"]["x"], 1, "geht unverändert zurück");
        let calls = parse_calls(&json!([{"from": it, "fromRanges": [s, s]}, {"to": it, "fromRanges": []}]), "from", None);
        assert_eq!((calls.len(), calls[0].1.len()), (1, 2));
        assert_eq!(parse_calls(&json!([{"to": it}]), "to", None)[0].1.len(), 0);
        assert!(parse_hier_items(&Value::Null, None).is_empty());
    }

    #[test]
    fn only_known_lens_commands_get_a_kind_and_unresolved_ones_keep_their_data() {
        assert_eq!(lens_kind("rust-analyzer.showReferences"), Some(LensKind::References));
        assert_eq!(lens_kind("editor.action.showReferences"), Some(LensKind::References));
        assert_eq!(lens_kind("java.show.implementations"), Some(LensKind::Implementations));
        assert_eq!(lens_kind("rust-analyzer.runSingle"), None);
        assert_eq!(lens_kind("gopls.run_tests"), None);
        assert_eq!(lens_kind("rm -rf"), None);
        let r = json!({"start": {"line": 3, "character": 0}, "end": {"line": 3, "character": 5}});
        let v = json!([{"range": r, "command": {"title": "3 references
x", "command": "rust-analyzer.showReferences", "arguments": [1]}}, {"range": r, "data": {"impls": 1}}, {"range": r, "command": {"title": "▶ Run", "command": "rust-analyzer.runSingle"}}, {"command": {}}]);
        let l = parse_code_lens(&v);
        assert_eq!(l.len(), 3);
        assert_eq!((l[0].title.as_deref(), l[0].kind), (Some("3 references"), Some(LensKind::References)));
        assert!(l[1].title.is_none() && l[1].raw.as_ref().is_some_and(|x| x["data"]["impls"] == 1));
        assert_eq!(l[2].kind, None);
        let res = parse_code_lens_resolved(&json!({"range": r, "command": {"title": "2 implementations", "command": "rust-analyzer.showReferences"}})).unwrap();
        assert_eq!((res.title.as_deref(), res.kind), (Some("2 implementations"), Some(LensKind::Implementations)));
        assert!(parse_code_lens_resolved(&json!({"range": r})).is_none());
    }
}
