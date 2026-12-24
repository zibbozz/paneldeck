//! Code folding (#443, 3.13.0): fold ranges, which lines a set of collapsed folds hides, and the per-document fold
//! state that follows the text.
//!
//! Ranges come from the language server (`textDocument/foldingRange`, smart mode) or – everywhere else, without the
//! language pack and on all platforms – from the text itself: brackets, indentation, `#region` markers, block comments,
//! runs of line comments and of imports ([`compute`]). A range is line based: `start` is the header line (stays
//! visible), `start + 1 ..= end` are hidden when it is collapsed; the closing line (`}`) stays visible.
//!
//! The state ([`FoldState`]) keeps collapsed folds as char positions of their header lines and maps them through the
//! change log of the document, so folds stay put while the user types above them. A collapsed fold is only kept where
//! a current range still starts on its line. Saved state (internal file in the data folder) is a list of
//! (start line, hash of the header line); it is applied only where both match a current range ([`FoldState::seed`]).

use super::change::Assoc;
use super::document::Document;
use std::collections::BTreeSet;
use std::sync::Arc;

/// At most this many ranges per document.
pub const MAX_RANGES: usize = 50_000;
/// Lines longer than this are not scanned for brackets (a minified file would cost every keystroke).
const SCAN_LINE: usize = 4_000;
/// Saved fold state: at most this many files (decision #443).
pub const MAX_SAVED_FILES: usize = 500;
/// … and folds per file.
pub const MAX_SAVED_FOLDS: usize = 2_000;

/// Kind of a fold range (LSP `FoldingRangeKind` plus plain blocks).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FoldKind {
    Block,
    Region,
    Comment,
    Imports,
}

impl FoldKind {
    pub fn from_lsp(s: Option<&str>) -> FoldKind {
        match s {
            Some("comment") => FoldKind::Comment,
            Some("imports") => FoldKind::Imports,
            Some("region") => FoldKind::Region,
            _ => FoldKind::Block,
        }
    }
}

/// One fold range (lines, `end > start`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldRange {
    pub start: usize,
    pub end: usize,
    pub kind: FoldKind,
    /// Text of the placeholder from the server (`collapsedText`), already shortened and without markup.
    pub text: Option<String>,
}

impl FoldRange {
    pub fn new(start: usize, end: usize, kind: FoldKind) -> FoldRange {
        FoldRange { start, end, kind, text: None }
    }

    /// Number of hidden lines when collapsed.
    pub fn hidden(&self) -> usize {
        self.end - self.start
    }
}

/// Stable hash of a header line (FNV-1a over the trimmed text) – stored in the data folder, so it must not change
/// between versions.
pub fn header_hash(line: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in line.trim().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Placeholder text of the server: one line, no control characters, at most 40 chars.
pub fn clean_collapsed_text(s: &str) -> Option<String> {
    let t: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        return None;
    }
    let mut out: String = t.chars().take(40).collect();
    if t.chars().count() > 40 {
        out.push('…');
    }
    Some(out)
}

/// Normalise a list of ranges: drop empty/out of range ones, one range per start line (the longest), sorted by start
/// and capped.
pub fn normalize(mut v: Vec<FoldRange>, n_lines: usize) -> Vec<FoldRange> {
    v.retain(|r| r.end > r.start && r.end < n_lines.max(1));
    v.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    v.dedup_by(|b, a| a.start == b.start);
    v.truncate(MAX_RANGES);
    v
}

/// Ranges from the text: brackets, indentation, region markers, block comments, line comment runs, import runs.
pub fn compute(doc: &Document) -> Vec<FoldRange> {
    let n = doc.len_lines();
    let lines: Vec<String> = (0..n).map(|i| doc.line_string(i)).collect();
    compute_lines(&lines.iter().map(|s| s.trim_end_matches(['\n', '\r'])).collect::<Vec<_>>(), doc.tab_width().max(1))
}

/// Line comment prefix of a trimmed line, if it is one.
fn line_comment(t: &str) -> bool {
    t.starts_with("//") || (t.starts_with('#') && !t.starts_with("#[") && !t.starts_with("#!") && is_region_marker(t).is_none() && !t.starts_with("#include") && !t.starts_with("#define") && !t.starts_with("#if") && !t.starts_with("#e") && !t.starts_with("#pragma")) || t.starts_with("-- ") || t == "--"
}

fn is_import(t: &str) -> bool {
    ["use ", "pub use ", "import ", "from ", "#include ", "#include<", "using ", "require ", "@import "].iter().any(|p| t.starts_with(p))
}

/// `Some(true)` = region start, `Some(false)` = region end.
fn is_region_marker(t: &str) -> Option<bool> {
    let s = t.trim_start_matches(|c: char| matches!(c, '/' | '#' | '-' | '<' | '!' | '*' | ';' | '\'' | '%')).trim_start();
    let s = s.strip_prefix("pragma ").unwrap_or(s);
    let low = s.to_ascii_lowercase();
    let start = |w: &str| low.starts_with(w) && low[w.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric());
    if !(t.starts_with("//") || t.starts_with('#') || t.starts_with("--") || t.starts_with("<!--") || t.starts_with("/*") || t.starts_with(';') || t.starts_with('\'') || t.starts_with('%')) {
        return None;
    }
    if start("#region") || start("region") {
        Some(true)
    } else if start("#endregion") || start("endregion") || start("end region") {
        Some(false)
    } else {
        None
    }
}

fn indent_of(s: &str, tab: usize) -> Option<usize> {
    if s.trim().is_empty() {
        return None;
    }
    let mut v = 0;
    for c in s.chars() {
        match c {
            ' ' => v += 1,
            '\t' => v += tab - v % tab,
            _ => break,
        }
    }
    Some(v)
}

/// [`compute`] on plain lines (without line breaks).
pub fn compute_lines(lines: &[&str], tab: usize) -> Vec<FoldRange> {
    let n = lines.len();
    let mut out: Vec<FoldRange> = Vec::new();
    // ---- region markers
    let mut regions: Vec<usize> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        match is_region_marker(l.trim_start()) {
            Some(true) => regions.push(i),
            Some(false) => {
                if let Some(s) = regions.pop()
                    && i > s + 1
                {
                    out.push(FoldRange::new(s, i - 1, FoldKind::Region));
                }
            }
            None => {}
        }
    }
    // ---- brackets and block comments (simple lexer: strings, line and block comments)
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut block_comment: Option<usize> = None;
    for (i, l) in lines.iter().enumerate() {
        if l.len() > SCAN_LINE {
            continue;
        }
        let chars: Vec<char> = l.chars().collect();
        let mut k = 0;
        let mut quote: Option<char> = None;
        while k < chars.len() {
            let c = chars[k];
            if let Some(s) = block_comment {
                if c == '*' && chars.get(k + 1) == Some(&'/') {
                    if i > s + 1 {
                        out.push(FoldRange::new(s, i - 1, FoldKind::Comment));
                    } else if i == s + 1 && l.trim() != "*/" {
                        out.push(FoldRange::new(s, i, FoldKind::Comment));
                    }
                    block_comment = None;
                    k += 2;
                    continue;
                }
                k += 1;
                continue;
            }
            if let Some(q) = quote {
                if c == '\\' {
                    k += 2;
                    continue;
                }
                if c == q {
                    quote = None;
                }
                k += 1;
                continue;
            }
            match c {
                '/' if chars.get(k + 1) == Some(&'/') => break,
                '/' if chars.get(k + 1) == Some(&'*') => {
                    block_comment = Some(i);
                    k += 2;
                    continue;
                }
                '"' | '`' => quote = Some(c),
                '{' | '[' | '(' => stack.push((c, i)),
                '}' | ']' | ')' => {
                    let open = match c {
                        '}' => '{',
                        ']' => '[',
                        _ => '(',
                    };
                    // Unbalanced text: drop to the matching opener (or ignore a stray closer).
                    if let Some(p) = stack.iter().rposition(|(o, _)| *o == open) {
                        let (_, s) = stack[p];
                        stack.truncate(p);
                        if i > s + 1 {
                            out.push(FoldRange::new(s, i - 1, FoldKind::Block));
                        }
                    }
                }
                _ => {}
            }
            k += 1;
        }
        // Unterminated strings end with the line (most languages).
        if stack.len() > 10_000 {
            stack.clear();
        }
    }
    // ---- indentation (languages without brackets, YAML, Python …): only where no other range starts
    let ind: Vec<Option<usize>> = lines.iter().map(|l| if l.len() > SCAN_LINE { None } else { indent_of(l, tab) }).collect();
    let starts: BTreeSet<usize> = out.iter().map(|r| r.start).collect();
    for i in 0..n {
        let Some(base) = ind[i] else { continue };
        if starts.contains(&i) {
            continue;
        }
        // next non-blank line must be deeper
        let Some(next) = (i + 1..n).find(|j| ind[*j].is_some()) else { continue };
        if ind[next].unwrap_or(0) <= base {
            continue;
        }
        let mut last = next;
        let mut j = next;
        while j < n {
            match ind[j] {
                Some(v) if v <= base => break,
                Some(_) => last = j,
                None => {}
            }
            j += 1;
        }
        // A closing line at the base indentation (`}`, `end`, `</div>`) stays visible anyway; a block that ends with a
        // line of only closing brackets belongs to the bracket ranges.
        if last > i {
            out.push(FoldRange::new(i, last, FoldKind::Block));
        }
    }
    // ---- runs of line comments (3+) and of imports (2+)
    let mut i = 0;
    while i < n {
        let t = lines[i].trim_start();
        if line_comment(t) {
            let s = i;
            while i + 1 < n && line_comment(lines[i + 1].trim_start()) {
                i += 1;
            }
            if i >= s + 2 {
                out.push(FoldRange::new(s, i, FoldKind::Comment));
            }
        } else if is_import(t) {
            let s = i;
            let mut last = i;
            while i + 1 < n && (is_import(lines[i + 1].trim_start()) || lines[i + 1].trim().is_empty()) {
                i += 1;
                if !lines[i].trim().is_empty() {
                    last = i;
                }
            }
            i = last;
            if last > s {
                out.push(FoldRange::new(s, last, FoldKind::Imports));
            }
        }
        i += 1;
    }
    // Prefer the kinds of comments/imports/regions over a plain block on the same line.
    out.sort_by_key(|r| (r.start, match r.kind {
        FoldKind::Region => 0,
        FoldKind::Comment | FoldKind::Imports => 1,
        FoldKind::Block => 2,
    }));
    let mut seen = BTreeSet::new();
    out.retain(|r| seen.insert(r.start));
    normalize(out, n)
}

// ------------------------------------------------------------------------------------------------ hidden lines

/// Hidden lines of the collapsed ranges: merged, sorted, inclusive intervals.
pub fn hidden_spans(ranges: &[FoldRange], collapsed: &BTreeSet<usize>) -> Vec<(usize, usize)> {
    let mut v: Vec<(usize, usize)> = ranges.iter().filter(|r| collapsed.contains(&r.start)).map(|r| (r.start + 1, r.end)).collect();
    v.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(v.len());
    for (a, b) in v {
        match out.last_mut() {
            Some(last) if a <= last.1 + 1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Interval containing `line`, if hidden.
pub fn span_of(spans: &[(usize, usize)], line: usize) -> Option<(usize, usize)> {
    let i = spans.partition_point(|s| s.1 < line);
    spans.get(i).copied().filter(|s| s.0 <= line)
}

pub fn is_hidden(spans: &[(usize, usize)], line: usize) -> bool {
    span_of(spans, line).is_some()
}

/// Next visible line after `line` (may be `>= n` at the end).
pub fn next_visible(spans: &[(usize, usize)], line: usize) -> usize {
    match span_of(spans, line + 1) {
        Some((_, e)) => e + 1,
        None => line + 1,
    }
}

/// Previous visible line before `line` (`None` at the top).
pub fn prev_visible(spans: &[(usize, usize)], line: usize) -> Option<usize> {
    let l = line.checked_sub(1)?;
    match span_of(spans, l) {
        Some((s, _)) => s.checked_sub(1),
        None => Some(l),
    }
}

/// `line` itself if visible, else the header above its fold.
pub fn visible_at_or_above(spans: &[(usize, usize)], line: usize) -> usize {
    match span_of(spans, line) {
        Some((s, _)) => s.saturating_sub(1),
        None => line,
    }
}

/// Number of hidden lines before `line`.
pub fn hidden_before(spans: &[(usize, usize)], line: usize) -> usize {
    spans.iter().take_while(|s| s.0 < line).map(|s| s.1.min(line.saturating_sub(1)) + 1 - s.0).sum()
}

/// Visible line with this index (0 = first visible line).
pub fn line_of_index(spans: &[(usize, usize)], idx: usize) -> usize {
    let mut line = idx;
    for s in spans {
        if s.0 <= line {
            line += s.1 + 1 - s.0;
        } else {
            break;
        }
    }
    line
}

// ------------------------------------------------------------------------------------------------ state

/// Where the ranges come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    Text,
    Server,
}

/// Fold state of one document (shared by all its views).
#[derive(Clone, Debug, Default)]
pub struct FoldState {
    /// Revision the ranges/positions belong to.
    rev: Option<u64>,
    pub ranges: Arc<Vec<FoldRange>>,
    pub source: Source,
    /// Ranges of the server as char positions (header line start, end line start) at `rev`, with kind and text.
    server: Option<Vec<(usize, usize, FoldKind, Option<String>)>>,
    /// Collapsed folds: char position of the header line start (at `rev`).
    collapsed: Vec<usize>,
    /// Hidden lines (merged intervals).
    pub hidden: Arc<Vec<(usize, usize)>>,
    /// Saved state waiting for ranges: (line, header hash).
    restore: Vec<(usize, u64)>,
    pub seeded: bool,
    /// Ranges must be recomputed (switch, new server ranges).
    dirty: bool,
    /// The server answered (ranges or an error): saved folds no longer wait for it.
    answered: bool,
}

impl FoldState {
    /// Saved folds of the file (line, header hash), applied with the next ranges.
    pub fn seed(&mut self, saved: Vec<(usize, u64)>) {
        self.seeded = true;
        self.restore = saved;
        self.dirty = true;
    }

    /// Saved state still waits for ranges (do not overwrite the stored state yet).
    pub fn restore_pending(&self) -> bool {
        !self.restore.is_empty()
    }

    /// Collapsed header lines.
    pub fn collapsed_lines(&self, doc: &Document) -> BTreeSet<usize> {
        self.collapsed.iter().map(|p| doc.char_to_line((*p).min(doc.len_chars()))).collect()
    }

    pub fn has_collapsed(&self) -> bool {
        !self.collapsed.is_empty()
    }

    /// Ranges of the server for the text at revision `rev` (lines). `None` = back to the ranges from the text.
    pub fn set_server(&mut self, doc: &Document, rev: u64, ranges: Option<Vec<FoldRange>>) {
        if rev != doc.revision() {
            return;
        }
        self.bring_up(doc);
        self.answered = true;
        self.server = ranges.map(|v| {
            normalize(v, doc.len_lines())
                .into_iter()
                .map(|r| (doc.line_to_char(r.start), doc.line_to_char(r.end), r.kind, r.text))
                .collect()
        });
        self.dirty = true;
    }

    pub fn has_server(&self) -> bool {
        self.server.is_some()
    }

    /// Map positions to the current revision (keeps `rev` in step).
    fn bring_up(&mut self, doc: &Document) {
        let now = doc.revision();
        let Some(rev) = self.rev else {
            self.rev = Some(now);
            return;
        };
        if rev == now {
            return;
        }
        let ok = doc.map_positions(rev, &mut self.collapsed, Assoc::Before);
        if !ok {
            // The log does not reach back: keep collapsed folds by line (best effort, checked against ranges below).
            self.collapsed.retain(|p| *p <= doc.len_chars());
        }
        if let Some(s) = self.server.as_mut() {
            let mut pos: Vec<usize> = s.iter().flat_map(|(a, b, _, _)| [*a, *b]).collect();
            if doc.map_positions(rev, &mut pos, Assoc::Before) {
                for (i, r) in s.iter_mut().enumerate() {
                    r.0 = pos[2 * i];
                    r.1 = pos[2 * i + 1];
                }
            } else {
                self.server = None;
            }
        }
        self.rev = Some(now);
        self.dirty = true;
    }

    /// Bring the state up to date with the document (each frame; cheap when nothing changed). `enabled` = folding
    /// switched on and the file is not large; `expect_server` = smart mode runs, so saved folds wait for its ranges.
    pub fn update(&mut self, doc: &Document, enabled: bool, expect_server: bool) {
        if !enabled {
            if !self.ranges.is_empty() || !self.collapsed.is_empty() || !self.hidden.is_empty() {
                *self = FoldState { seeded: self.seeded, ..Default::default() };
            }
            return;
        }
        let before = self.rev;
        self.bring_up(doc);
        if !self.dirty && before == self.rev {
            return;
        }
        self.dirty = false;
        let n = doc.len_lines();
        let ranges = match &self.server {
            Some(s) => {
                let v = s.iter().map(|(a, b, k, t)| FoldRange { start: doc.char_to_line(*a), end: doc.char_to_line(*b), kind: *k, text: t.clone() }).collect();
                self.source = Source::Server;
                normalize(v, n)
            }
            None => {
                self.source = Source::Text;
                compute(doc)
            }
        };
        let starts: BTreeSet<usize> = ranges.iter().map(|r| r.start).collect();
        // Collapsed folds stay only where a range starts on their line (positions to line starts).
        let mut lines: BTreeSet<usize> = self.collapsed.iter().map(|p| doc.char_to_line((*p).min(doc.len_chars()))).filter(|l| starts.contains(l)).collect();
        // Saved state: start line and header hash must match a current range.
        if !self.restore.is_empty() && (self.answered || !expect_server) {
            for (l, h) in std::mem::take(&mut self.restore) {
                if starts.contains(&l) && l < n && header_hash(&doc.line_string(l)) == h {
                    lines.insert(l);
                }
            }
        }
        self.collapsed = lines.iter().map(|l| doc.line_to_char(*l)).collect();
        self.hidden = Arc::new(hidden_spans(&ranges, &lines));
        self.ranges = Arc::new(ranges);
    }

    fn set_lines(&mut self, doc: &Document, lines: BTreeSet<usize>) {
        self.bring_up(doc);
        self.collapsed = lines.iter().map(|l| doc.line_to_char((*l).min(doc.len_lines().saturating_sub(1)))).collect();
        self.hidden = Arc::new(hidden_spans(&self.ranges, &lines));
    }

    /// Innermost range containing `line` (header or body).
    pub fn innermost(&self, line: usize) -> Option<&FoldRange> {
        self.ranges.iter().filter(|r| r.start <= line && line <= r.end).min_by_key(|r| r.end - r.start)
    }

    /// Range starting on `line`.
    pub fn starting_at(&self, line: usize) -> Option<&FoldRange> {
        let i = self.ranges.partition_point(|r| r.start < line);
        self.ranges.get(i).filter(|r| r.start == line)
    }

    #[cfg(test)]
    pub fn is_collapsed(&self, doc: &Document, line: usize) -> bool {
        self.collapsed_lines(doc).contains(&line)
    }

    /// Collapse/expand the range starting on `line`. Returns whether something changed.
    pub fn toggle(&mut self, doc: &Document, line: usize) -> bool {
        if self.starting_at(line).is_none() {
            return false;
        }
        let mut set = self.collapsed_lines(doc);
        if !set.remove(&line) {
            set.insert(line);
        }
        self.set_lines(doc, set);
        true
    }

    /// Fold at the cursor: the innermost open range containing `line` (a header line counts). Returns its start.
    pub fn fold_at(&mut self, doc: &Document, line: usize) -> Option<usize> {
        let set = self.collapsed_lines(doc);
        let r = self.ranges.iter().filter(|r| r.start <= line && line <= r.end && !set.contains(&r.start)).min_by_key(|r| r.end - r.start)?.start;
        let mut set = set;
        set.insert(r);
        self.set_lines(doc, set);
        Some(r)
    }

    /// Unfold at the cursor: collapsed ranges starting on or containing `line`.
    pub fn unfold_at(&mut self, doc: &Document, line: usize) -> bool {
        let set = self.collapsed_lines(doc);
        let keep: BTreeSet<usize> = set.iter().copied().filter(|s| !self.ranges.iter().any(|r| r.start == *s && r.start <= line && line <= r.end)).collect();
        let changed = keep.len() != set.len();
        if changed {
            self.set_lines(doc, keep);
        }
        changed
    }

    /// Fold the range at `line` and all ranges inside it.
    pub fn fold_recursive(&mut self, doc: &Document, line: usize) -> bool {
        let Some(outer) = self.innermost(line).cloned() else { return false };
        let mut set = self.collapsed_lines(doc);
        for r in self.ranges.iter().filter(|r| r.start >= outer.start && r.end <= outer.end) {
            set.insert(r.start);
        }
        self.set_lines(doc, set);
        true
    }

    /// Fold all ranges (`kind = None`) or all of one kind.
    pub fn fold_all(&mut self, doc: &Document, kind: Option<FoldKind>) -> bool {
        let mut set = self.collapsed_lines(doc);
        let before = set.len();
        for r in self.ranges.iter().filter(|r| kind.is_none_or(|k| r.kind == k)) {
            set.insert(r.start);
        }
        let changed = set.len() != before;
        self.set_lines(doc, set);
        changed
    }

    pub fn unfold_all(&mut self, doc: &Document) -> bool {
        let changed = !self.collapsed.is_empty();
        self.set_lines(doc, BTreeSet::new());
        changed
    }

    /// Unfold every collapsed range whose hidden lines intersect `lo..=hi` (touching hidden text, jumps, hits).
    pub fn unfold_lines(&mut self, doc: &Document, lo: usize, hi: usize) -> bool {
        if self.hidden.iter().all(|(a, b)| *b < lo || *a > hi) {
            return false;
        }
        let set = self.collapsed_lines(doc);
        let keep: BTreeSet<usize> = set.iter().copied().filter(|s| !self.ranges.iter().any(|r| r.start == *s && r.start < hi && r.end >= lo)).collect();
        let changed = keep.len() != set.len();
        if changed {
            self.set_lines(doc, keep);
        }
        changed
    }

    /// State to save: (header line, hash) of the collapsed folds.
    pub fn saved(&self, doc: &Document) -> Vec<(usize, u64)> {
        if !self.restore.is_empty() && self.collapsed.is_empty() {
            return self.restore.clone();
        }
        self.collapsed_lines(doc).into_iter().take(MAX_SAVED_FOLDS).map(|l| (l, header_hash(&doc.line_string(l)))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(text: &str) -> Vec<(usize, usize, FoldKind)> {
        let lines: Vec<&str> = text.lines().collect();
        compute_lines(&lines, 4).into_iter().map(|r| (r.start, r.end, r.kind)).collect()
    }

    #[test]
    fn brackets_fold_and_keep_the_closing_line() {
        let r = ranges("fn main() {\n    let a = 1;\n    let b = 2;\n}\n");
        assert_eq!(r, vec![(0, 2, FoldKind::Block)]);
        // strings and comments do not count
        let r = ranges("fn f() {\n    let s = \"{\";\n    // }\n    x\n}\n");
        assert_eq!(r.iter().filter(|x| x.0 == 0).count(), 1);
        assert_eq!(r[0], (0, 3, FoldKind::Block));
    }

    #[test]
    fn indentation_regions_comments_and_imports() {
        let py = "def f():\n    a = 1\n    return a\n\nx = 2\n";
        assert_eq!(ranges(py), vec![(0, 2, FoldKind::Block)]);
        let reg = "// #region setup\nlet a = 1;\nlet b = 2;\n// #endregion\n";
        assert_eq!(ranges(reg), vec![(0, 2, FoldKind::Region)]);
        let cs = "#region X\na\nb\n#endregion\n";
        assert_eq!(ranges(cs), vec![(0, 2, FoldKind::Region)]);
        let com = "/**\n * doc\n * more\n */\nfn x() {}\n";
        assert_eq!(ranges(com), vec![(0, 2, FoldKind::Comment)]);
        let lc = "// a\n// b\n// c\nfn x() {}\n";
        assert_eq!(ranges(lc), vec![(0, 2, FoldKind::Comment)]);
        let im = "use a;\nuse b;\n\nuse c;\nfn x() {}\n";
        assert_eq!(ranges(im), vec![(0, 3, FoldKind::Imports)]);
    }

    #[test]
    fn hidden_spans_merge_and_navigate() {
        let r = vec![FoldRange::new(2, 5, FoldKind::Block), FoldRange::new(3, 4, FoldKind::Block), FoldRange::new(8, 10, FoldKind::Block)];
        let set: BTreeSet<usize> = [2, 3, 8].into_iter().collect();
        let h = hidden_spans(&r, &set);
        assert_eq!(h, vec![(3, 5), (9, 10)]);
        assert!(is_hidden(&h, 4) && !is_hidden(&h, 2) && !is_hidden(&h, 6));
        assert_eq!(next_visible(&h, 2), 6);
        assert_eq!(next_visible(&h, 6), 7);
        assert_eq!(prev_visible(&h, 6), Some(2));
        assert_eq!(prev_visible(&h, 0), None);
        assert_eq!(visible_at_or_above(&h, 4), 2);
        assert_eq!(hidden_before(&h, 7), 3);
        assert_eq!(hidden_before(&h, 4), 1);
        assert_eq!(line_of_index(&h, 3), 6);
        assert_eq!(line_of_index(&h, 0), 0);
    }

    #[test]
    fn folds_follow_edits_above_and_only_match_saved_state_with_the_same_header() {
        let mut doc = Document::from_text("a\nfn x() {\n    1\n    2\n}\n");
        let mut f = FoldState::default();
        f.update(&doc, true, false);
        assert!(f.toggle(&doc, 1));
        assert_eq!(*f.hidden, vec![(2, 3)]);
        // insert a line above: the fold moves along
        let mut s = doc.new_selections(0);
        doc.apply_edits(&mut s, vec![crate::editor::TextEdit::insert(0, "new\n")], crate::editor::EditOrigin::User).unwrap();
        f.update(&doc, true, false);
        assert_eq!(*f.hidden, vec![(3, 4)]);
        let saved = f.saved(&doc);
        assert_eq!(saved.len(), 1);
        // restore: same line + hash folds, another header is discarded
        let mut g = FoldState::default();
        g.seed(saved.clone());
        g.update(&doc, true, false);
        assert_eq!(*g.hidden, vec![(3, 4)]);
        let other = Document::from_text("new\na\nfn y() {\n    1\n    2\n}\n");
        let mut h = FoldState::default();
        h.seed(saved);
        h.update(&other, true, false);
        assert!(h.hidden.is_empty(), "Kopfzeile anders: verworfen");
        // waiting for the server keeps the saved state
        let mut w = FoldState::default();
        w.seed(vec![(2, header_hash("fn x() {"))]);
        w.update(&doc, true, true);
        assert!(w.hidden.is_empty());
        w.set_server(&doc, doc.revision(), Some(vec![FoldRange::new(2, 4, FoldKind::Block)]));
        w.update(&doc, true, true);
        assert_eq!(*w.hidden, vec![(3, 4)]);
    }

    #[test]
    fn commands_fold_unfold_recursive_kinds_and_touching() {
        let doc = Document::from_text("use a;\nuse b;\nfn x() {\n    if y {\n        1\n    }\n}\n");
        let mut f = FoldState::default();
        f.update(&doc, true, false);
        assert_eq!(f.fold_at(&doc, 4), Some(3));
        assert_eq!(*f.hidden, vec![(4, 4)]);
        assert!(f.unfold_at(&doc, 3));
        assert!(f.hidden.is_empty());
        assert!(f.fold_recursive(&doc, 2));
        assert_eq!(*f.hidden, vec![(3, 5)]);
        assert!(f.unfold_lines(&doc, 4, 4));
        assert!(f.unfold_all(&doc) || f.hidden.is_empty());
        assert!(f.fold_all(&doc, Some(FoldKind::Imports)));
        assert_eq!(*f.hidden, vec![(1, 1)]);
        f.update(&doc, false, false);
        assert!(f.hidden.is_empty() && f.ranges.is_empty());
    }

    #[test]
    fn collapsed_text_is_cleaned() {
        assert_eq!(clean_collapsed_text("  a\n\tb  "), Some("a b".into()));
        assert_eq!(clean_collapsed_text("   "), None);
        assert_eq!(clean_collapsed_text(&"x".repeat(50)).unwrap().chars().count(), 41);
    }
}
