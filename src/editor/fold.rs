//! Code folding (#443, 3.13.0): fold ranges, which lines a set of collapsed folds hides, and the per-document fold
//! state that follows the text.
//!
//! Ranges come from the language server (`textDocument/foldingRange`, smart mode) or – everywhere else, without the
//! language pack and on all platforms – from the text itself: brackets, indentation, `#region` markers, block comments,
//! runs of line comments and of imports ([`compute_lines`]). A range is line based: `start` is the header line (stays
//! visible), `start + 1 ..= end` are hidden when it is collapsed; the closing line (`}`) stays visible.
//!
//! The state ([`FoldState`]) keeps the ranges as char positions too and maps them through the change log of the document,
//! so folds stay put while the user types above them; the ranges from a bigger text are computed anew in a helper thread
//! after the typing pause. A collapsed fold is only kept where a current range still starts on its line. Saved state (internal file in the data folder) is a list of
//! (start line, hash of the header line); it is applied only where both match a current range ([`FoldState::seed`]).

use super::change::Assoc;
use super::document::Document;
use ropey::Rope;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

/// Line comment prefix of a trimmed line, if it is one.
fn line_comment(t: &str) -> bool {
    t.starts_with("//") || (t.starts_with('#') && !t.starts_with("#[") && !t.starts_with("#!") && is_region_marker(t).is_none() && !t.starts_with("#include") && !t.starts_with("#define") && !t.starts_with("#if") && !t.starts_with("#e") && !t.starts_with("#pragma")) || t.starts_with("-- ") || t == "--"
}

fn is_import(t: &str) -> bool {
    ["use ", "pub use ", "import ", "from ", "#include ", "#include<", "using ", "require ", "@import "].iter().any(|p| t.starts_with(p))
}

/// `Some(true)` = region start, `Some(false)` = region end.
fn is_region_marker(t: &str) -> Option<bool> {
    if !(t.starts_with("//") || t.starts_with('#') || t.starts_with("--") || t.starts_with("<!--") || t.starts_with("/*") || t.starts_with(';') || t.starts_with('\'') || t.starts_with('%')) {
        return None;
    }
    let s = t.trim_start_matches(['/', '#', '-', '<', '!', '*', ';', '\'', '%']).trim_start();
    let s = s.strip_prefix("pragma ").unwrap_or(s);
    let start = |w: &str| s.get(..w.len()).is_some_and(|p| p.eq_ignore_ascii_case(w)) && s[w.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric());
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

/// Ranges from the text (lines without line breaks): brackets, indentation, region markers, block comments, line comment
/// runs, import runs.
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

/// Hidden lines of the collapsed ranges (sorted by start): merged, sorted, inclusive intervals.
pub fn hidden_spans(ranges: &[FoldRange], collapsed: &BTreeSet<usize>) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (a, b) in collapsed.iter().filter_map(|l| range_at(ranges, *l)).map(|r| (r.start + 1, r.end)) {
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

/// Hidden lines counted up to each interval, for many lookups in one frame (minimap, scrollbar).
pub struct HiddenCount<'a> {
    spans: &'a [(usize, usize)],
    /// Hidden lines in all intervals before this one; the last entry is the total.
    sums: Vec<usize>,
}

impl<'a> HiddenCount<'a> {
    pub fn new(spans: &'a [(usize, usize)]) -> HiddenCount<'a> {
        let mut sums = Vec::with_capacity(spans.len() + 1);
        let mut n = 0;
        sums.push(n);
        for (a, b) in spans {
            n += b + 1 - a;
            sums.push(n);
        }
        HiddenCount { spans, sums }
    }

    pub fn total(&self) -> usize {
        self.sums.last().copied().unwrap_or(0)
    }

    /// Number of hidden lines before `line`.
    pub fn before(&self, line: usize) -> usize {
        match self.spans.partition_point(|s| s.0 < line) {
            0 => 0,
            k => self.sums[k - 1] + self.spans[k - 1].1.min(line - 1) + 1 - self.spans[k - 1].0,
        }
    }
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

/// Up to this size (bytes) the ranges from the text are computed at once; above it in a helper thread after the typing
/// pause – until then the ranges move along with the text.
const SYNC_BYTES: usize = 128 * 1024;
/// Typing pause before the ranges of a bigger text are computed again.
const PAUSE: Duration = Duration::from_millis(300);
/// So many changes without a line break may pile up before the positions are mapped (the line numbers stay right).
const MAX_LAG: u64 = 32;

/// Char positions of a range: start of the header line, start of the last line.
type Span = (usize, usize);

/// Ranges being computed in a helper thread for the text at `rev`.
#[derive(Clone, Debug)]
struct Job {
    rev: u64,
    slot: Arc<Mutex<Option<(Vec<FoldRange>, Vec<Span>)>>>,
}

/// Fold state of one document (shared by all its views).
#[derive(Clone, Debug, Default)]
pub struct FoldState {
    /// Revision the char positions (`pos`, `orphans`) belong to.
    rev: Option<u64>,
    /// Revision the line numbers belong to (`>= rev`) and the number of lines there.
    seen: u64,
    n_lines: usize,
    pub ranges: Arc<Vec<FoldRange>>,
    /// Char positions of `ranges`.
    pos: Vec<Span>,
    pub source: Source,
    /// Collapsed folds: header lines, each the start of a range.
    collapsed: Arc<BTreeSet<usize>>,
    /// Collapsed folds whose ranges got lost (the change log did not reach back): char positions of their header lines,
    /// matched against the next ranges.
    orphans: Vec<usize>,
    /// Hidden lines (merged intervals).
    pub hidden: Arc<Vec<(usize, usize)>>,
    /// Saved state waiting for ranges: (line, header hash).
    restore: Vec<(usize, u64)>,
    pub seeded: bool,
    /// The server answered (ranges or an error): saved folds no longer wait for it.
    answered: bool,
    /// Revision the ranges from the text were computed for (`None` = must be computed).
    computed: Option<u64>,
    /// Last change of the text (typing pause).
    changed_at: Option<Instant>,
    job: Option<Job>,
}

impl FoldState {
    /// Saved folds of the file (line, header hash), applied with the next ranges.
    pub fn seed(&mut self, saved: Vec<(usize, u64)>) {
        self.seeded = true;
        self.restore = saved;
    }

    /// Saved state still waits for ranges (do not overwrite the stored state yet).
    pub fn restore_pending(&self) -> bool {
        !self.restore.is_empty() || !self.orphans.is_empty()
    }

    /// Drop a saved state that still waits (the user unfolded everything). Returns whether there was one.
    pub fn forget_saved(&mut self) -> bool {
        self.orphans.clear();
        !std::mem::take(&mut self.restore).is_empty()
    }

    /// Folding is switched off but the ranges are still used (sticky lines): nothing is collapsed, and the stored state
    /// of the file stays as it is until folding is on again.
    pub fn suspend(&mut self) {
        if self.seeded || self.restore_pending() || !self.collapsed.is_empty() {
            self.seeded = false;
            self.forget_saved();
            self.collapsed = Arc::default();
            self.hidden = Arc::default();
        }
    }

    /// Collapsed header lines (as of the last [`FoldState::update`]).
    pub fn collapsed(&self) -> Arc<BTreeSet<usize>> {
        self.collapsed.clone()
    }

    /// Ranges of the server for the text at revision `rev` (lines). `None` = back to the ranges from the text.
    pub fn set_server(&mut self, doc: &Document, rev: u64, ranges: Option<Vec<FoldRange>>) {
        if rev != doc.revision() {
            return;
        }
        self.bring_up(doc);
        self.answered = true;
        match ranges {
            Some(v) => {
                self.job = None;
                self.computed = None;
                let v = normalize(v, doc.len_lines());
                let pos = v.iter().map(|r| (doc.line_to_char(r.start), doc.line_to_char(r.end))).collect();
                self.source = Source::Server;
                self.install(doc, rev, v, pos);
            }
            // Already from the text: keep them (and a helper thread at work).
            None if self.source == Source::Server => {
                self.source = Source::Text;
                self.computed = None;
            }
            None => {}
        }
    }

    pub fn has_server(&self) -> bool {
        self.source == Source::Server
    }

    /// Move ranges, collapsed folds and hidden lines along with the text (cheap; computes nothing anew).
    pub fn follow(&mut self, doc: &Document) {
        self.bring_up(doc);
    }

    fn bring_up(&mut self, doc: &Document) {
        let now = doc.revision();
        let Some(rev) = self.rev else {
            (self.rev, self.seen, self.n_lines) = (Some(now), now, doc.len_lines());
            return;
        };
        if self.seen == now {
            return;
        }
        self.changed_at = Some(Instant::now());
        if self.orphans.is_empty() && now.saturating_sub(rev) <= MAX_LAG && doc.lines_kept_since(self.seen, self.n_lines) {
            self.seen = now;
            return;
        }
        let orphans_ok = doc.map_positions(rev, &mut self.orphans, Assoc::After);
        match moved(doc, rev, &self.ranges, &self.pos).filter(|_| orphans_ok) {
            Some((ranges, pos, from)) => {
                // A fold stays collapsed only as the same range (two headers can end up on one line).
                let lines = ranges.iter().zip(&from).filter(|(_, i)| self.collapsed.contains(&self.ranges[**i].start)).map(|(r, _)| r.start).collect();
                self.ranges = Arc::new(ranges);
                self.pos = pos;
                self.collapse(lines);
            }
            None => {
                // The log does not reach back: nothing is hidden until there are new ranges.
                let lost = self.ranges.iter().zip(&self.pos).filter(|(r, _)| self.collapsed.contains(&r.start)).map(|(_, p)| p.0);
                self.orphans.extend(lost);
                self.orphans.retain(|p| *p <= doc.len_chars());
                self.ranges = Arc::default();
                self.pos = Vec::new();
                self.collapse(BTreeSet::new());
                self.source = Source::Text;
                self.computed = None;
                self.job = None;
            }
        }
        (self.rev, self.seen, self.n_lines) = (Some(now), now, doc.len_lines());
    }

    /// Take over new ranges (sorted, normalised; char positions at `rev`). Collapsed folds stay where a range starts on
    /// their line. Returns `false` when they can no longer be mapped to the current text.
    fn install(&mut self, doc: &Document, rev: u64, ranges: Vec<FoldRange>, pos: Vec<Span>) -> bool {
        self.bring_up(doc);
        let (ranges, pos) = if rev == doc.revision() {
            (ranges, pos)
        } else {
            let Some((r, p, _)) = moved(doc, rev, &ranges, &pos) else { return false };
            (r, p)
        };
        let orphans: Vec<usize> = std::mem::take(&mut self.orphans).into_iter().map(|p| doc.char_to_line(p)).collect();
        self.ranges = Arc::new(ranges);
        self.pos = pos;
        // `pos` is current now, also when `bring_up` had let changes pile up.
        self.rev = Some(doc.revision());
        let lines = self.collapsed.iter().copied().chain(orphans).filter(|l| self.starting_at(*l).is_some()).collect();
        self.collapse(lines);
        true
    }

    fn compute_now(&mut self, doc: &Document) {
        self.job = None;
        let (ranges, pos) = compute_rope(doc.rope(), doc.tab_width());
        self.install(doc, doc.revision(), ranges, pos);
        self.computed = Some(doc.revision());
    }

    fn start_job(&mut self, doc: &Document) {
        let job = Job { rev: doc.revision(), slot: Arc::default() };
        let (slot, rope, tab) = (job.slot.clone(), doc.rope().clone(), doc.tab_width());
        std::thread::spawn(move || {
            let r = compute_rope(&rope, tab);
            if let Ok(mut s) = slot.lock() {
                *s = Some(r);
            }
        });
        self.job = Some(job);
    }

    fn poll_job(&mut self, doc: &Document) {
        let Some(job) = &self.job else { return };
        let Some((ranges, pos)) = job.slot.lock().ok().and_then(|mut s| s.take()) else { return };
        let rev = job.rev;
        self.job = None;
        if self.install(doc, rev, ranges, pos) {
            self.computed = Some(rev);
        }
    }

    /// Time until the next [`FoldState::update`] has something to do without further input (`None` = nothing to wait for).
    pub fn wait(&self) -> Option<Duration> {
        if self.job.is_some() {
            return Some(Duration::from_millis(30));
        }
        (self.rev.is_some() && self.source == Source::Text && self.computed != Some(self.seen)).then(|| self.pause_left())
    }

    /// Rest of the typing pause (none before the first ranges).
    fn pause_left(&self) -> Duration {
        if self.computed.is_none() {
            return Duration::ZERO;
        }
        self.changed_at.map_or(Duration::ZERO, |t| PAUSE.saturating_sub(t.elapsed()))
    }

    /// Bring the state up to date with the document (each frame; cheap when nothing changed). `enabled` = folding
    /// switched on and the file is not large; `expect_server` = smart mode runs, so saved folds wait for its ranges.
    pub fn update(&mut self, doc: &Document, enabled: bool, expect_server: bool) {
        if !enabled {
            // Also forget that the saved state was taken over: switched on again it comes from the store.
            if self.rev.is_some() || self.seeded {
                *self = FoldState::default();
            }
            return;
        }
        self.bring_up(doc);
        self.poll_job(doc);
        if self.source == Source::Text && self.computed != Some(doc.revision()) {
            if doc.len_bytes() <= SYNC_BYTES {
                self.compute_now(doc);
            } else if self.job.is_none() && self.pause_left().is_zero() {
                self.start_job(doc);
            }
        }
        self.apply_saved(doc, expect_server);
    }

    /// Like [`FoldState::update`], but with ranges for exactly this text (a command of the user does not wait for the
    /// helper thread).
    pub fn update_now(&mut self, doc: &Document, expect_server: bool) {
        self.bring_up(doc);
        if self.source == Source::Text && self.computed != Some(doc.revision()) {
            self.compute_now(doc);
        }
        self.apply_saved(doc, expect_server);
    }

    /// Saved state: start line and header hash must match a current range.
    fn apply_saved(&mut self, doc: &Document, expect_server: bool) {
        if self.restore.is_empty() || (expect_server && !self.answered) || (self.source == Source::Text && self.computed.is_none()) {
            return;
        }
        let mut lines = (*self.collapsed).clone();
        for (l, h) in std::mem::take(&mut self.restore) {
            if self.starting_at(l).is_some() && header_hash(&doc.line_string(l)) == h {
                lines.insert(l);
            }
        }
        self.collapse(lines);
    }

    /// Set the collapsed header lines (each the start of a range).
    fn collapse(&mut self, lines: BTreeSet<usize>) {
        self.hidden = if lines.is_empty() { Arc::default() } else { Arc::new(hidden_spans(&self.ranges, &lines)) };
        self.collapsed = Arc::new(lines);
    }

    /// Innermost range containing `line` (header or body).
    pub fn innermost(&self, line: usize) -> Option<&FoldRange> {
        self.ranges.iter().filter(|r| r.start <= line && line <= r.end).min_by_key(|r| r.end - r.start)
    }

    /// Range starting on `line`.
    pub fn starting_at(&self, line: usize) -> Option<&FoldRange> {
        range_at(&self.ranges, line)
    }

    /// Collapse/expand the range starting on `line`. Returns whether something changed.
    pub fn toggle(&mut self, doc: &Document, line: usize) -> bool {
        self.bring_up(doc);
        if self.starting_at(line).is_none() {
            return false;
        }
        let mut set = (*self.collapsed).clone();
        if !set.remove(&line) {
            set.insert(line);
        }
        self.collapse(set);
        true
    }

    /// Fold at the cursor: the innermost open range containing `line` (a header line counts). Returns its start.
    pub fn fold_at(&mut self, doc: &Document, line: usize) -> Option<usize> {
        self.bring_up(doc);
        let r = self.ranges.iter().filter(|r| r.start <= line && line <= r.end && !self.collapsed.contains(&r.start)).min_by_key(|r| r.end - r.start)?.start;
        let mut set = (*self.collapsed).clone();
        set.insert(r);
        self.collapse(set);
        Some(r)
    }

    /// Unfold at the cursor: collapsed ranges starting on or containing `line`.
    pub fn unfold_at(&mut self, doc: &Document, line: usize) -> bool {
        self.bring_up(doc);
        self.unfold_where(|r| r.start <= line && line <= r.end)
    }

    /// Unfold the collapsed ranges for which `hit` is true. Returns whether there were any.
    fn unfold_where(&mut self, hit: impl Fn(&FoldRange) -> bool) -> bool {
        let keep: BTreeSet<usize> = self.collapsed.iter().copied().filter(|s| !self.starting_at(*s).is_some_and(&hit)).collect();
        let changed = keep.len() != self.collapsed.len();
        if changed {
            self.collapse(keep);
        }
        changed
    }

    /// Fold the range at `line` and all ranges inside it.
    pub fn fold_recursive(&mut self, doc: &Document, line: usize) -> bool {
        self.bring_up(doc);
        let Some(outer) = self.innermost(line).cloned() else { return false };
        let mut set = (*self.collapsed).clone();
        for r in self.ranges.iter().filter(|r| r.start >= outer.start && r.end <= outer.end) {
            set.insert(r.start);
        }
        self.collapse(set);
        true
    }

    /// Fold all ranges (`kind = None`) or all of one kind.
    pub fn fold_all(&mut self, doc: &Document, kind: Option<FoldKind>) -> bool {
        self.bring_up(doc);
        let mut set = (*self.collapsed).clone();
        let before = set.len();
        for r in self.ranges.iter().filter(|r| kind.is_none_or(|k| r.kind == k)) {
            set.insert(r.start);
        }
        let changed = set.len() != before;
        self.collapse(set);
        changed
    }

    pub fn unfold_all(&mut self, doc: &Document) -> bool {
        self.bring_up(doc);
        let changed = !self.collapsed.is_empty();
        self.collapse(BTreeSet::new());
        changed
    }

    /// Unfold every collapsed range whose hidden lines intersect `lo..=hi` (touching hidden text, jumps, hits).
    pub fn unfold_lines(&mut self, doc: &Document, lo: usize, hi: usize) -> bool {
        self.bring_up(doc);
        // First hidden interval that does not end before `lo`.
        let i = self.hidden.partition_point(|(_, b)| *b < lo);
        if self.hidden.get(i).is_none_or(|(a, _)| *a > hi) {
            return false;
        }
        self.unfold_where(|r| r.start < hi && r.end >= lo)
    }

    /// Like [`FoldState::unfold_lines`] for many line ranges at once (replace all); sorted, not overlapping.
    pub fn unfold_spans(&mut self, doc: &Document, spans: &[(usize, usize)]) -> bool {
        self.bring_up(doc);
        if self.hidden.is_empty() {
            return false;
        }
        self.unfold_where(|r| spans.get(spans.partition_point(|(_, hi)| *hi <= r.start)).is_some_and(|(lo, _)| *lo <= r.end))
    }

    /// State to save: (header line, hash) of the collapsed folds.
    pub fn saved(&self, doc: &Document) -> Vec<(usize, u64)> {
        if !self.restore.is_empty() && self.collapsed.is_empty() {
            return self.restore.clone();
        }
        if self.rev.is_some() && self.seen != doc.revision() {
            let mut s = self.clone();
            s.bring_up(doc);
            return s.saved(doc);
        }
        self.collapsed.iter().take(MAX_SAVED_FOLDS).map(|l| (*l, header_hash(&doc.line_string(*l)))).collect()
    }
}

/// Range of the sorted list `ranges` starting on `line`.
pub fn range_at(ranges: &[FoldRange], line: usize) -> Option<&FoldRange> {
    let i = ranges.partition_point(|r| r.start < line);
    ranges.get(i).filter(|r| r.start == line)
}

/// Ranges from the text with the char positions of their lines.
fn compute_rope(rope: &Rope, tab: usize) -> (Vec<FoldRange>, Vec<Span>) {
    // Lines that lie in one piece in the rope are not copied.
    let lines: Vec<Cow<str>> = (0..rope.len_lines()).map(|i| Cow::from(rope.line(i))).collect();
    let ranges = compute_lines(&lines.iter().map(|s| s.trim_end_matches(['\n', '\r'])).collect::<Vec<_>>(), tab.max(1));
    let pos = ranges.iter().map(|r| (rope.line_to_char(r.start), rope.line_to_char(r.end))).collect();
    (ranges, pos)
}

/// `ranges` with the char positions `pos` at revision `rev`, brought to the current text: ranges, positions and the index
/// each one had before. A range whose header line start was deleted falls out; of several on one line the longest stays.
/// `None` when the change log does not reach back to `rev`.
#[allow(clippy::type_complexity)]
fn moved(doc: &Document, rev: u64, ranges: &[FoldRange], pos: &[Span]) -> Option<(Vec<FoldRange>, Vec<Span>, Vec<usize>)> {
    // A line break typed at the start of the header line moves the header down; one at the start of the last line leaves
    // the range shorter rather than hiding more.
    let (mut a, mut b): (Vec<usize>, Vec<usize>) = pos.iter().copied().unzip();
    let mut gone = vec![false; a.len()];
    if !doc.map_line_starts(rev, &mut a, Assoc::After, &mut gone) || !doc.map_line_starts(rev, &mut b, Assoc::Before, &mut vec![false; pos.len()]) {
        return None;
    }
    // Lines before the first change keep their number.
    let first = doc.changed_since(rev).unwrap_or(usize::MAX);
    let mut list: Vec<(usize, usize, usize)> = Vec::with_capacity(ranges.len());
    for (i, r) in ranges.iter().enumerate().filter(|(i, _)| !gone[*i]) {
        let start = if pos[i].0 < first { r.start } else { doc.char_to_line(a[i]) };
        let end = if pos[i].1 < first { r.end } else { doc.char_to_line(b[i]) };
        if end > start {
            list.push((start, end, i));
        }
    }
    list.sort_by(|x, y| x.0.cmp(&y.0).then(y.1.cmp(&x.1)));
    list.dedup_by(|y, x| x.0 == y.0);
    let out = list.iter().map(|(s, e, i)| FoldRange { start: *s, end: *e, kind: ranges[*i].kind, text: ranges[*i].text.clone() }).collect();
    Some((out, list.iter().map(|(_, _, i)| (a[*i], b[*i])).collect(), list.iter().map(|(_, _, i)| *i).collect()))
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
        let c = HiddenCount::new(&h);
        assert_eq!((c.before(7), c.before(4), c.before(3), c.before(10), c.before(50), c.total()), (3, 1, 0, 4, 5, 5));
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

    fn insert(doc: &mut Document, at: usize, text: &str) {
        let mut s = doc.new_selections(0);
        doc.apply_edits(&mut s, vec![crate::editor::TextEdit::insert(at, text)], crate::editor::EditOrigin::User).unwrap();
    }

    /// Text over [`SYNC_BYTES`] with functions of four lines each (header lines 0, 4, 8 …).
    fn big() -> Document {
        let fun = format!("fn x() {{\n    {}\n    b\n}}\n", "a".repeat(200));
        Document::from_text(&fun.repeat(SYNC_BYTES / fun.len() + 2))
    }

    /// Update until nothing is left to wait for (helper thread, typing pause).
    fn settle(f: &mut FoldState, doc: &Document) {
        let t = Instant::now();
        loop {
            f.update(doc, true, false);
            let Some(w) = f.wait() else { return };
            assert!(t.elapsed() < Duration::from_secs(30), "ranges never finished");
            std::thread::sleep(w.min(Duration::from_millis(20)));
        }
    }

    #[test]
    fn a_big_text_is_computed_in_the_background_and_folds_move_along_meanwhile() {
        let mut doc = big();
        let mut f = FoldState::default();
        f.update(&doc, true, false);
        assert!(f.ranges.is_empty(), "not computed on the calling thread");
        settle(&mut f, &doc);
        let n = f.ranges.len();
        assert!(n > 100);
        assert!(f.toggle(&doc, 4));
        assert_eq!(*f.hidden, vec![(5, 6)]);
        // Typing without a line break: nothing moves, the old ranges stay until the pause.
        insert(&mut doc, 0, "x");
        f.update(&doc, true, false);
        assert_eq!((f.ranges.len(), f.hidden.as_slice()), (n, &[(5, 6)][..]));
        assert!(f.job.is_none() && f.computed != Some(doc.revision()), "waits for the typing pause");
        // A new line above: the fold moves in the same update.
        insert(&mut doc, 0, "\n");
        f.update(&doc, true, false);
        assert_eq!(*f.hidden, vec![(6, 7)]);
        assert!(f.starting_at(5).is_some() && f.starting_at(4).is_none());
        // A new block appears after the pause; the collapsed one stays.
        insert(&mut doc, 0, "fn new() {\n    1\n    2\n}\n");
        assert!(f.starting_at(0).is_none());
        settle(&mut f, &doc);
        assert_eq!(f.starting_at(0).map(|r| r.end), Some(2));
        assert_eq!(*f.hidden, vec![(10, 11)]);
        // A command does not wait for the helper thread.
        insert(&mut doc, 0, "fn two() {\n    1\n    2\n}\n");
        f.update_now(&doc, false);
        assert_eq!(f.fold_at(&doc, 1), Some(0));
        assert!(f.wait().is_none());
    }

    #[test]
    fn a_result_for_an_older_text_is_moved_to_the_current_one() {
        let mut doc = big();
        let mut f = FoldState::default();
        f.update(&doc, true, false);
        insert(&mut doc, 0, "\n\n");
        settle(&mut f, &doc);
        assert!(f.starting_at(2).is_some() && f.starting_at(0).is_none());
    }

    #[test]
    fn typing_at_the_edges_of_a_fold_never_hides_more() {
        let text = "a\nfn x() {\n    1\n    2\n}\n";
        let fold = |edit: &dyn Fn(&mut Document)| {
            let mut doc = Document::from_text(text);
            let mut f = FoldState::default();
            f.update(&doc, true, false);
            f.toggle(&doc, 1);
            edit(&mut doc);
            f.follow(&doc);
            f.hidden.to_vec()
        };
        // Enter before the header moves it down; at its end the new line is hidden by nobody else than before.
        assert_eq!(fold(&|d| insert(d, 2, "\n")), vec![(3, 4)]);
        // Enter at the start of the closing line (visible) stays visible.
        assert_eq!(fold(&|d| insert(d, 23, "\n")), vec![(2, 3)]);
        // Header line deleted: nothing may stay hidden without a header.
        let gone = fold(&|d| {
            let mut s = d.new_selections(0);
            d.apply_edits(&mut s, vec![crate::editor::TextEdit::new(0..11, "")], crate::editor::EditOrigin::User).unwrap();
        });
        assert!(gone.is_empty(), "{gone:?}");
    }

    #[test]
    fn folds_survive_more_changes_than_the_document_remembers() {
        let mut doc = Document::from_text("a\nfn x() {\n    1\n    2\n}\n");
        let mut f = FoldState::default();
        f.update(&doc, true, false);
        f.toggle(&doc, 1);
        // Typing frame by frame, far beyond the change log: the line numbers stay right.
        for _ in 0..1500 {
            insert(&mut doc, 0, "x");
            f.follow(&doc);
        }
        assert_eq!(*f.hidden, vec![(2, 3)]);
        // Many changes at once: shown unfolded rather than hiding the wrong lines, and the saved state is not touched.
        for _ in 0..1500 {
            insert(&mut doc, 0, "\n");
        }
        f.follow(&doc);
        assert!(f.hidden.is_empty() && f.restore_pending());
        f.update(&doc, true, false);
        assert!(!f.restore_pending());
    }

    #[test]
    fn many_places_unfold_only_what_they_touch() {
        let doc = Document::from_text(&"fn x() {\n    1\n    2\n}\n".repeat(4));
        let mut f = FoldState::default();
        f.update(&doc, true, false);
        f.fold_all(&doc, None);
        assert_eq!(*f.hidden, vec![(1, 2), (5, 6), (9, 10), (13, 14)]);
        // A header line (4) and a closing line (11) are visible anyway; 1–1 and 10–12 touch hidden lines.
        assert!(f.unfold_spans(&doc, &[(1, 1), (4, 4), (10, 12)]));
        assert_eq!(*f.hidden, vec![(5, 6), (13, 14)]);
        assert!(!f.unfold_spans(&doc, &[(3, 4), (7, 8)]) && !f.unfold_spans(&doc, &[]));
    }

    #[test]
    fn switching_folding_off_lets_go_of_the_saved_state() {
        let doc = Document::from_text("fn x() {\n    1\n    2\n}\n");
        let on = || {
            let mut f = FoldState::default();
            f.seed(Vec::new());
            f.update(&doc, true, false);
            f.toggle(&doc, 0);
            f
        };
        let mut f = on();
        f.update(&doc, false, false);
        assert!(!f.seeded && f.hidden.is_empty(), "taken from the store again when switched on");
        // Sticky lines still need the ranges.
        let mut f = on();
        f.suspend();
        assert!(!f.seeded && f.hidden.is_empty() && !f.ranges.is_empty());
    }

    #[test]
    fn region_markers_are_found_without_copying_the_line() {
        assert!(is_region_marker("// #REGION Setup").is_some());
        assert!(is_region_marker("#pragma region x").is_some());
        assert!(is_region_marker("//regional").is_none());
        assert!(is_region_marker("// endregion").is_some());
        assert!(is_region_marker("// régiön").is_none());
    }

    #[test]
    fn collapsed_text_is_cleaned() {
        assert_eq!(clean_collapsed_text("  a\n\tb  "), Some("a b".into()));
        assert_eq!(clean_collapsed_text("   "), None);
        assert_eq!(clean_collapsed_text(&"x".repeat(50)).unwrap().chars().count(), 41);
    }
}
