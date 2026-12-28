//! Editing commands of the web editor (`editor/core/cm/editing.ts`, `comments.ts`) as pure functions
//! over the text and the selections. `apply` puts a result into the editor as one undo step.
//!
//! Every function takes any number of selections (the active one first); the vendored kit exposes them all.

use crate::editor::DocView;
use crate::mdstyle::Style;
use crate::prompt::Level;
use crate::quick::Item;
use crate::workspace::Workspace;
use gpui_kit::base::actions::{SelectDown, SelectLeft, SelectRight, SelectUp};
use gpui_kit::base::input::Enter;
use gpui_kit::base::input::{
    AddCursorAbove, AddCursorBelow, DeleteToNextWordEnd, DeleteToPreviousWordStart, MoveEnd, MoveHome, MoveToNextWord,
    MoveToPreviousWord, SelectToNextWordEnd, SelectToPreviousWordStart, SelectToStartOfLine,
};
use gpui_kit::component::input::{Copy, Cut, EditorState, IndentInline, Paste};
use gpui_kit::*;
use std::ops::Range;

actions!(
    edit,
    [
        ReformatChangedText,
        CompareWithClipboard,
        CompareFiles,
        DuplicateLine,
        DeleteLine,
        MoveLineUp,
        MoveLineDown,
        MoveStatementUp,
        MoveStatementDown,
        CommentLine,
        CommentBlock,
        ExtendSelection,
        ShrinkSelection,
        AddNextOccurrence,
        SelectAllOccurrences,
        CaretsToLineEnds,
        UnselectOccurrence,
        ToggleColumnMode,
        FoldAll,
        UnfoldAll,
        FindNext,
        FindPrevious,
        FileStructure,
        OptimizeImports,
        RearrangeCode,
        RemoveUnusedImports,
        AddMissingImports,
        FixAllProblems,
        FixEslintProblems,
        ReformatWithPrettier,
        JoinLines,
        ToggleCase,
        CycleCase,
        CompleteStatement,
        Unwrap,
        NextEditPoint,
        PreviousEditPoint,
        FillParagraph,
        MoveElementLeft,
        MoveElementRight,
        StartNewLine,
        PasteFromHistory,
        CopyReference,
        CopyJsonPointer,
        CopyPathWithLineNumber,
        CopyAbsolutePathWithLineNumber,
        EscapeEntities,
        TextStart,
        TextEnd,
        TextStartWithSelection,
        TextEndWithSelection,
        NextWordInDifferentHumpsMode,
        PreviousWordInDifferentHumpsMode,
        NextWordInDifferentHumpsModeWithSelection,
        PreviousWordInDifferentHumpsModeWithSelection,
        DeleteToWordStartInDifferentHumpsMode,
        DeleteToWordEndInDifferentHumpsMode,
    ]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sel {
    pub anchor: usize,
    pub head: usize,
}

impl Sel {
    pub fn caret(at: usize) -> Self {
        Self { anchor: at, head: at }
    }
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub fn empty(&self) -> bool {
        self.anchor == self.head
    }
    fn like(&self, r: Range<usize>) -> Self {
        if self.head < self.anchor {
            Self { anchor: r.end, head: r.start }
        } else {
            Self { anchor: r.start, head: r.end }
        }
    }
}

/// What a command does: edits against the old text (disjoint) and the selections in the new text.
#[derive(Debug, PartialEq)]
pub struct Out {
    pub edits: Vec<(Range<usize>, String)>,
    pub sels: Vec<Sel>,
}

pub(crate) fn line_start(t: &str, at: usize) -> usize {
    t[..at].rfind('\n').map_or(0, |i| i + 1)
}

pub(crate) fn line_end(t: &str, at: usize) -> usize {
    t[at..].find('\n').map_or(t.len(), |i| at + i)
}

/// Whole lines (start of the first, end of the last, without the break) a selection touches.
fn lines_of(t: &str, r: &Range<usize>) -> Range<usize> {
    let last = if r.end > r.start && t[..r.end].ends_with('\n') { r.end - 1 } else { r.end };
    line_start(t, r.start)..line_end(t, last.max(r.start))
}

/// Merged line spans of all selections (spans that touch or overlap join).
fn spans(t: &str, sels: &[Sel]) -> Vec<Range<usize>> {
    let mut all: Vec<_> = sels.iter().map(|s| lines_of(t, &s.range())).collect();
    all.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in all {
        match out.last_mut() {
            Some(l) if r.start <= l.end + 1 => l.end = l.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

fn sorted(sels: &[Sel]) -> Vec<Sel> {
    let mut v = sels.to_vec();
    v.sort_by_key(|s| s.range().start);
    v
}

/// cmd-D: a caret duplicates its line and moves to the copy, a selection is copied behind itself and selected.
pub fn duplicate(t: &str, sels: &[Sel]) -> Out {
    let sels = sorted(sels);
    let (mut edits, mut out): (Vec<(Range<usize>, String)>, Vec<Sel>) = (Vec::new(), Vec::new());
    let mut added = 0;
    for s in &sels {
        let r = s.range();
        if r.is_empty() {
            let (a, b) = (line_start(t, r.start), line_end(t, r.start));
            let at = match edits.iter().position(|(e, _)| e.start == b) {
                Some(i) => edits[i].1.len() - (b - a) - 1,
                None => {
                    let text = format!("\n{}", &t[a..b]);
                    edits.push((b..b, text.clone()));
                    added += text.len();
                    added - text.len()
                }
            };
            out.push(Sel::caret(s.head + (b - a) + 1 + at));
        } else {
            let text = t[r.clone()].to_owned();
            out.push(s.like(r.end + added..r.end + added + text.len()));
            added += text.len();
            edits.push((r.end..r.end, text));
        }
    }
    Out { edits, sels: out }
}

/// cmd-Backspace: removes every line a caret or selection touches; the caret goes to the start of the line that follows
/// (the end of the one before when the last line went).
pub fn delete_lines(t: &str, sels: &[Sel]) -> Option<Out> {
    let (mut edits, mut carets, mut removed) = (Vec::new(), Vec::new(), 0usize);
    for sp in spans(t, sels) {
        let range = if sp.end < t.len() { sp.start..sp.end + 1 } else { sp.start.saturating_sub(1)..sp.end };
        carets.push(Sel::caret(range.start - removed));
        removed += range.len();
        edits.push((range, String::new()));
    }
    (!edits.is_empty()).then_some(Out { edits, sels: carets })
}

/// Backspace inside the leading spaces of a line goes back to the previous indent stop, as in the web editor.
pub fn unindent_back(t: &str, sels: &[Sel], width: usize) -> Option<Out> {
    let (mut edits, mut carets, mut removed) = (Vec::new(), Vec::new(), 0usize);
    for s in sels {
        let at = s.head;
        let before = &t[line_start(t, at)..at];
        if s.anchor != at || before.len() < 2 || !before.bytes().all(|b| b == b' ') {
            return None;
        }
        let cut = (before.len() - 1) % width + 1;
        edits.push((at - cut..at, String::new()));
        carets.push(Sel::caret(at - cut - removed));
        removed += cut;
    }
    (!edits.is_empty()).then_some(Out { edits, sels: carets })
}

/// alt-shift-Up/Down: swaps the lines of each selection with the line above or below; the selection moves along.
pub fn move_lines(t: &str, sels: &[Sel], up: bool) -> Option<Out> {
    let spans = spans(t, sels);
    let (mut edits, mut deltas) = (Vec::new(), Vec::new());
    for sp in &spans {
        let (a, b) = if up {
            if sp.start == 0 {
                return None;
            }
            (line_start(t, sp.start - 1), sp.end)
        } else {
            if sp.end >= t.len() {
                return None;
            }
            (sp.start, line_end(t, sp.end + 1))
        };
        let (block, other, neighbour_len) = if up {
            let prev = line_start(t, sp.start - 1)..sp.start - 1;
            (sp.clone(), prev.clone(), prev.len() + 1)
        } else {
            let next = sp.end + 1..line_end(t, sp.end + 1);
            (sp.clone(), next.clone(), next.len() + 1)
        };
        let text = if up {
            format!("{}\n{}", &t[block.clone()], &t[other])
        } else {
            format!("{}\n{}", &t[other], &t[block.clone()])
        };
        deltas.push((block, if up { -(neighbour_len as isize) } else { neighbour_len as isize }));
        edits.push((a..b, text));
    }
    let moved = |p: usize| {
        for (block, d) in &deltas {
            if p >= block.start && p <= block.end {
                return (p as isize + d) as usize;
            }
        }
        p
    };
    let sels = sels.iter().map(|s| Sel { anchor: moved(s.anchor), head: moved(s.head) }).collect();
    Some(Out { edits, sels })
}

fn bracket_delta(line: &str) -> i32 {
    let (mut d, mut quote) = (0, None::<char>);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(_) if c == '\\' => {
                chars.next();
            }
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '"' | '\'' | '`' => quote = Some(c),
                '(' | '[' | '{' => d += 1,
                ')' | ']' | '}' => d -= 1,
                _ => {}
            },
        }
    }
    d
}

/// The statement that starts on the line of `at`: the line plus every line until its brackets close
/// (and a `}`/`)` line that continues with `else`, `catch` and the like stays with it).
/// shortcut: brackets and indentation instead of the syntax tree the web uses.
fn statement(lines: &[Range<usize>], t: &str, i: usize) -> Range<usize> {
    let (mut depth, mut j) = (0, i);
    loop {
        depth += bracket_delta(&t[lines[j].clone()]);
        if depth <= 0 || j + 1 >= lines.len() {
            break;
        }
        j += 1;
    }
    while j + 1 < lines.len() {
        let next = t[lines[j + 1].clone()].trim_start();
        if depth == 0
            && (next.starts_with("else")
                || next.starts_with("} else")
                || next.starts_with("catch")
                || next.starts_with("finally"))
            && t[lines[j].clone()].trim_start().starts_with('}')
        {
            depth += bracket_delta(&t[lines[j + 1].clone()]);
            j += 1;
            while depth > 0 && j + 1 < lines.len() {
                j += 1;
                depth += bracket_delta(&t[lines[j].clone()]);
            }
        } else {
            break;
        }
    }
    lines[i].start..lines[j].end
}

/// Move Statement in a file of `language`: by its own rules where it has some.
fn move_statement_in(language: &str, t: &str, sels: &[Sel], up: bool) -> Option<Out> {
    crate::smartkeys::move_statement(language, t, sels, up).unwrap_or_else(|| move_statement(t, sels, up))
}

/// cmd-shift-Up/Down: swaps the statement at the caret with the statement before or after it.
pub fn move_statement(t: &str, sels: &[Sel], up: bool) -> Option<Out> {
    let main = sels.first()?;
    let mut lines: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    for l in t.split('\n') {
        lines.push(at..at + l.len());
        at += l.len() + 1;
    }
    let i = lines.iter().position(|l| main.head >= l.start && main.head <= l.end)?;
    if t[lines[i].clone()].trim().is_empty() {
        return None;
    }
    let indent = |l: &Range<usize>| t[l.clone()].len() - t[l.clone()].trim_start().len();
    let closer = |l: &Range<usize>| matches!(t[l.clone()].trim_start().chars().next(), Some('}' | ')' | ']'));
    let cur = statement(&lines, t, i);
    let first = lines.iter().position(|l| l.start == cur.start)?;
    if closer(&lines[first]) {
        return None;
    }
    let last = lines.iter().position(|l| l.end == cur.end)?;
    let (other, block_first) = if up {
        let mut k = first.checked_sub(1)?;
        if t[lines[k].clone()].trim().is_empty() {
            k = k.checked_sub(1)?;
        }
        if closer(&lines[k]) && indent(&lines[k]) == indent(&lines[first]) {
            let mut depth = 0;
            let mut s = k;
            loop {
                depth -= bracket_delta(&t[lines[s].clone()]);
                if depth <= 0 || s == 0 {
                    break;
                }
                s -= 1;
            }
            (lines[s].start..lines[k].end, s)
        } else if closer(&lines[k]) {
            return None;
        } else {
            let mut s = k;
            while s > 0 && statement(&lines, t, s - 1).end == lines[k].end {
                s -= 1;
            }
            (statement(&lines, t, s).start..lines[k].end, s)
        }
    } else {
        let mut k = last + 1;
        while k < lines.len() && t[lines[k].clone()].trim().is_empty() {
            k += 1;
        }
        if k >= lines.len() || closer(&lines[k]) {
            return None;
        }
        (statement(&lines, t, k), k)
    };
    let _ = block_first;
    let (a, b) = if up { (other.clone(), cur.clone()) } else { (cur.clone(), other.clone()) };
    let gap = &t[a.end..b.start];
    let text = format!("{}{}{}", &t[b.clone()], gap, &t[a.clone()]);
    let moved = |p: usize| {
        if cur.contains(&p) || p == cur.end {
            if up { p - (a.end - a.start) - gap.len() } else { p + (b.end - b.start) + gap.len() }
        } else {
            p
        }
    };
    let sels = sels.iter().map(|s| Sel { anchor: moved(s.anchor), head: moved(s.head) }).collect();
    Some(Out { edits: vec![(a.start..b.end, text)], sels })
}

/// The comment tokens of a language: line token and block pair.
pub fn comment_tokens(language: &str) -> (Option<&'static str>, Option<(&'static str, &'static str)>) {
    const C: Option<(&str, &str)> = Some(("/*", "*/"));
    match language {
        "rust" | "java" | "kotlin" | "javascript" | "typescript" | "tsx" | "jsx" | "typescriptreact"
        | "javascriptreact" | "go" | "c" | "cpp" | "csharp" | "swift" | "scala" | "dart" | "php" | "groovy" | "zig"
        | "proto" | "jsonc" | "json5" | "cfscript" => (Some("//"), C),
        "python" | "ruby" | "shellscript" | "bash" | "sh" | "yaml" | "toml" | "makefile" | "dockerfile" | "perl"
        | "r" | "elixir" | "properties" | "gitignore" | "nix" => (Some("#"), None),
        "sql" | "lua" | "haskell" => (Some("--"), if language == "sql" { C } else { None }),
        "css" | "scss" | "less" => (None, C),
        "html" | "xml" | "markdown" | "vue" | "svelte" => (None, Some(("<!--", "-->"))),
        "gotmpl" | "gohtml" | "helm-template" => (None, Some(("{{/*", "*/}}"))),
        // `//` in the markup of a page is text that prints.
        "cfml" => (None, Some(("<!---", "--->"))),
        "ini" => (Some(";"), None),
        "vim" => (Some("\""), None),
        _ => (None, None),
    }
}

fn leading_ws(s: &str) -> usize {
    s.len() - s.trim_start_matches([' ', '\t']).len()
}

fn starts_comment(s: &str, token: &str) -> bool {
    s.starts_with(token) && (token != ".." || s.len() == 2 || s[2..].starts_with([' ', '\t']))
}

/// cmd-/: comments the lines of the selections, or uncomments when each one is commented. Like the web
/// default (comment at first column, no space) the token goes in front of the line; a caret then moves a line down.
pub fn toggle_line_comment(t: &str, sels: &[Sel], token: &str) -> Option<Out> {
    let blocks = spans(t, sels);
    let line_list = |b: &Range<usize>| -> Vec<Range<usize>> {
        let mut v = Vec::new();
        let mut a = b.start;
        for l in t[b.clone()].split('\n') {
            v.push(a..a + l.len());
            a += l.len() + 1;
        }
        v
    };
    let mut all = true;
    let mut any_commented = false;
    for b in &blocks {
        let ls = line_list(b);
        let single = ls.len() == 1;
        for l in &ls {
            let text = &t[l.clone()];
            let commented = starts_comment(&text[leading_ws(text)..], token);
            let empty = text.trim().is_empty();
            any_commented |= commented && !empty;
            if !commented && (single || !empty) {
                all = false;
            }
        }
        if all && ls.len() > 1 && !any_commented {
            all = false;
        }
    }
    let space = token.ends_with(|c: char| c.is_alphanumeric());
    let mut edits = Vec::new();
    for b in &blocks {
        for l in line_list(b) {
            let text = &t[l.clone()];
            let ws = leading_ws(text);
            if all {
                if !starts_comment(&text[ws..], token) || text.trim().is_empty() {
                    continue;
                }
                let mut end = l.start + ws + token.len();
                if space && t[end..].starts_with(' ') {
                    end += 1;
                }
                if t[end..l.end].trim().is_empty() {
                    edits.push((l.clone(), String::new()));
                } else {
                    edits.push((l.start + ws..end, String::new()));
                }
            } else {
                let more = if space && ws < text.len() { " " } else { "" };
                edits.push((l.start..l.start, format!("{token}{more}")));
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    let map = |p: usize| {
        let mut p2 = p as isize;
        for (r, x) in &edits {
            if r.end <= p {
                p2 += x.len() as isize - r.len() as isize;
            } else if r.start < p {
                p2 += r.start as isize - p as isize + x.len() as isize;
            } else if r.start == p && r.is_empty() {
                p2 += x.len() as isize;
            }
        }
        p2 as usize
    };
    let carets_only = sels.iter().all(Sel::empty) && blocks.len() == sels.len();
    let new_text = splice(t, &edits);
    let out = sels
        .iter()
        .map(|s| {
            let (a, h) = (map(s.anchor), map(s.head));
            if carets_only && s.empty() {
                let ls = line_start(&new_text, h);
                let col = h - ls;
                let end = line_end(&new_text, h);
                if end >= new_text.len() {
                    return Sel::caret(h);
                }
                let below = end + 1;
                Sel::caret(below + col.min(line_end(&new_text, below) - below))
            } else {
                Sel { anchor: a, head: h }
            }
        })
        .collect();
    Some(Out { edits, sels: out })
}

/// cmd-alt-/: wraps the selection in the block comment pair, or unwraps it when it is wrapped.
pub fn toggle_block_comment(t: &str, sels: &[Sel], open: &str, close: &str) -> Option<Out> {
    toggle_block_comments(t, sels.iter().map(|&s| (s, (open, close))).collect())
}

/// [`toggle_block_comment`] where each selection has a pair of its own.
fn toggle_block_comments(t: &str, mut sels: Vec<(Sel, (&str, &str))>) -> Option<Out> {
    sels.sort_by_key(|(s, _)| (s.range().start, s.range().end));
    let mut edits = Vec::new();
    let mut out = Vec::new();
    let mut added = 0isize;
    for (s, (open, close)) in sels {
        let r = if s.empty() {
            line_start(t, s.head) + leading_ws(&t[line_start(t, s.head)..line_end(t, s.head)])..line_end(t, s.head)
        } else {
            s.range()
        };
        // The tokens may stand just outside the selection, as they do after the comment was made.
        let r = match block_comment_around(t, &r, open, close) {
            Some(around) if !s.empty() => around,
            _ => r,
        };
        let inner = &t[r.clone()];
        let (o, c) = (format!("{open} "), format!(" {close}"));
        if inner.trim().is_empty() && s.empty() {
            edits.push((r.start..r.start, format!("{open}  {close}")));
            out.push(Sel::caret((r.start as isize + added) as usize + open.len() + 1));
            added += (open.len() + close.len() + 2) as isize;
        } else if inner.starts_with(open) && inner.ends_with(close) && inner.len() >= open.len() + close.len() {
            let body = inner[open.len()..inner.len() - close.len()]
                .strip_prefix(' ')
                .unwrap_or(&inner[open.len()..inner.len() - close.len()]);
            let body = body.strip_suffix(' ').unwrap_or(body);
            let start = (r.start as isize + added) as usize;
            edits.push((r.clone(), body.to_owned()));
            out.push(Sel { anchor: start, head: start + body.len() });
            added += body.len() as isize - r.len() as isize;
        } else {
            let start = (r.start as isize + added) as usize + o.len();
            edits.push((r.clone(), format!("{o}{inner}{c}")));
            out.push(Sel { anchor: start, head: start + inner.len() });
            added += (o.len() + c.len()) as isize;
        }
    }
    (!edits.is_empty()).then_some(Out { edits, sels: out })
}

/// `r` with the comment tokens that stand right outside it, blanks aside.
fn block_comment_around(t: &str, r: &Range<usize>, open: &str, close: &str) -> Option<Range<usize>> {
    let start = t[..r.start].trim_end().strip_suffix(open)?.len();
    let rest = t[r.end..].trim_start().strip_prefix(close)?;
    Some(start..t.len() - rest.len())
}

/// Where `p` lands once `edits` (ascending, disjoint) are applied; a point inside an edit goes to its start.
fn map_pos(edits: &[(Range<usize>, String)], p: usize) -> usize {
    let mut p2 = p as isize;
    for (r, x) in edits {
        if r.end > p {
            if r.start < p {
                return (r.start as isize + p2 - p as isize) as usize;
            }
            break;
        }
        p2 += x.len() as isize - r.len() as isize;
    }
    p2 as usize
}

fn blank_prefix(s: &str) -> usize {
    s.len() - s.trim_start_matches([' ', '\t']).len()
}

/// ctrl-shift-J: joins every line a selection spans (a caret: the next line) with the next one; the leading blanks of the
/// next line go and one space stays, except beside an opening bracket or before a closing one, `.`, `,`, `;`.
pub fn join_lines(t: &str, sels: &[Sel], language: &str) -> Option<Out> {
    let mut joiner = join::Joiner::new(language, t);
    let mut eols = std::collections::BTreeSet::new();
    for s in sels {
        let l = lines_of(t, &s.range());
        let mut at = line_end(t, l.start);
        if at >= l.end && at < t.len() {
            eols.insert(at);
        }
        while at < l.end {
            eols.insert(at);
            at = line_end(t, at + 1);
        }
    }
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    for eol in eols {
        if let Some(seam) = joiner.string_seam(eol) {
            edits.push((seam, String::new()));
            continue;
        }
        let cur = &t[line_start(t, eol)..eol];
        let kept = cur.trim_end_matches([' ', '\t']);
        let next = &t[eol + 1..line_end(t, eol + 1)];
        let lead = blank_prefix(next);
        let rest = &next[lead..];
        let tight = kept.is_empty()
            || rest.is_empty()
            || kept.ends_with(['(', '[', '{'])
            || rest.starts_with([')', ']', '}', '.', ',', ';']);
        let (start, separator) = match joiner.continuation(eol) {
            Some((end, separator)) => (end, separator),
            None => (eol - (cur.len() - kept.len()), None),
        };
        let separator = separator.unwrap_or(if tight { "" } else { " " });
        if edits.last().is_some_and(|(r, _)| r.end > start) {
            continue;
        }
        edits.push((start..eol + 1 + lead, separator.to_owned()));
    }
    if edits.is_empty() {
        return None;
    }
    let sels = sels
        .iter()
        .map(|s| {
            let r = s.range();
            if r.is_empty() {
                let at = line_end(t, r.start);
                let join = edits.iter().find(|(e, _)| e.start <= at && at <= e.end);
                Sel::caret(map_pos(&edits, join.map_or(r.start, |(e, _)| e.start)))
            } else {
                s.like(map_pos(&edits, r.start)..map_pos(&edits, r.end))
            }
        })
        .collect();
    Some(Out { edits, sels })
}

/// cmd-shift-U: the selections (the word at a caret, which gets selected) go to lower case when any has an upper case letter,
/// else to upper case, as the web editor does.
pub fn toggle_case(t: &str, sels: &[Sel]) -> Option<Out> {
    let sels = sorted(sels);
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let targets: Vec<Range<usize>> = sels
        .iter()
        .map(|s| {
            let r = s.range();
            if !r.is_empty() {
                return r;
            }
            let a = t[..r.start].char_indices().rev().take_while(|(_, c)| word(*c)).last().map_or(r.start, |(i, _)| i);
            let b = t[r.start..].find(|c| !word(c)).map_or(t.len(), |i| r.start + i);
            a..b
        })
        .collect();
    let lower = targets.iter().any(|r| t[r.clone()] != t[r.clone()].to_lowercase());
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut out = Vec::new();
    let mut shift = 0isize;
    for (s, r) in sels.iter().zip(&targets) {
        let new = if lower { t[r.clone()].to_lowercase() } else { t[r.clone()].to_uppercase() };
        let start = (r.start as isize + shift) as usize;
        if edits.last().is_some_and(|(e, _)| e.end > r.start) || r.is_empty() {
            out.push(Sel { anchor: (s.anchor as isize + shift) as usize, head: (s.head as isize + shift) as usize });
            continue;
        }
        shift += new.len() as isize - r.len() as isize;
        out.push(if s.range().is_empty() {
            Sel { anchor: start, head: start + new.len() }
        } else {
            s.like(start..start + new.len())
        });
        edits.push((r.clone(), new));
    }
    (!edits.is_empty()).then_some(Out { edits, sels: out })
}

/// shift-Enter: a new line below each caret line, indented as the editor indents the line after it (`indent_of` the line end), with the caret on it whatever the caret column.
pub fn start_new_line(t: &str, sels: &[Sel], indent_of: &dyn Fn(usize) -> String) -> Out {
    let ends: std::collections::BTreeSet<usize> = sels.iter().map(|s| line_end(t, s.head)).collect();
    let (mut edits, mut carets) = (Vec::new(), Vec::new());
    for at in ends {
        let text = format!("\n{}", indent_of(at));
        let caret = map_pos(&edits, at) + text.len();
        edits.push((at..at, text));
        carets.push(Sel::caret(caret));
    }
    Out { edits, sels: carets }
}

/// cmd-C without a selection: the caret lines, each with its line break.
pub fn copy_lines(t: &str, sels: &[Sel]) -> Option<String> {
    if sels.iter().any(|s| !s.empty()) {
        return None;
    }
    let starts: std::collections::BTreeSet<usize> = sels.iter().map(|s| line_start(t, s.head)).collect();
    Some(starts.into_iter().map(|a| format!("{}\n", &t[a..line_end(t, a)])).collect())
}

/// The caret lines as a selection each, line break included: what copying them leaves selected.
pub fn copied_selection(t: &str, sels: &[Sel]) -> Vec<Sel> {
    let starts: std::collections::BTreeSet<usize> = sels.iter().map(|s| line_start(t, s.head)).collect();
    starts.into_iter().map(|a| Sel { anchor: a, head: (line_end(t, a) + 1).min(t.len()) }).collect()
}

/// A copied line pasted with no selection, by `editor.smartKeys.linePasteMode` (`above` | `caret` | `trim`) as the web does.
pub fn line_paste(t: &str, sels: &[Sel], text: &str, mode: &str) -> Option<Out> {
    let boundary = sels.iter().all(|s| s.head == line_start(t, s.head) || s.head == line_end(t, s.head));
    let [one] = sels else {
        return (mode != "caret" && (mode != "trim" || boundary)).then(|| paste_above(t, sels, text));
    };
    let insert = |text: String| {
        let caret = one.head + text.len();
        Out { edits: vec![(one.head..one.head, text)], sels: vec![Sel::caret(caret)] }
    };
    match mode {
        "caret" => Some(insert(if text.ends_with('\n') { text.to_owned() } else { format!("{text}\n") })),
        "trim" if !boundary => Some(insert(text.trim().to_owned())),
        _ => Some(paste_above(t, sels, text)),
    }
}

/// A copied line pasted at carets goes above the caret line; the carets stay on their text.
pub fn paste_above(t: &str, sels: &[Sel], text: &str) -> Out {
    let starts: std::collections::BTreeSet<usize> = sels.iter().map(|s| line_start(t, s.head)).collect();
    let insert = if text.ends_with('\n') { text.to_owned() } else { format!("{text}\n") };
    let edits: Vec<_> = starts.into_iter().map(|a| (a..a, insert.clone())).collect();
    let sels = sels.iter().map(|s| Sel::caret(map_pos(&edits, s.head))).collect();
    Out { edits, sels }
}

fn pad(n: usize, tabs: bool, tab: usize) -> String {
    if tabs { "\t".repeat(n / tab) + &" ".repeat(n % tab) } else { " ".repeat(n) }
}

/// Indentation columns of the nearest non-blank line above the line that starts at `line`.
fn indent_above(t: &str, line: usize, tab: usize) -> usize {
    t[..line].lines().rev().find(|l| !l.trim().is_empty()).map_or(0, |l| columns(l, tab))
}

fn columns(s: &str, tab: usize) -> usize {
    s.chars()
        .take_while(|c| matches!(c, ' ' | '\t'))
        .fold(0, |col, c| if c == ' ' { col + 1 } else { col + tab - col % tab })
}

/// Reformat on paste: the lines of `text` after the first move so the block starts at column `target`, keeping their
/// indentation relative to each other.
pub fn indent_pasted(text: &str, target: usize, tabs: bool, tab: usize, unit_cols: usize) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let rest: Vec<&str> = lines[1..].iter().copied().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() < 2 || rest.is_empty() {
        return text.to_owned();
    }
    let first_indented = lines[0].starts_with([' ', '\t']);
    let own = if first_indented { Some(lines[0]) } else { None };
    let mut base = own.into_iter().chain(rest.iter().copied()).map(|l| columns(l, tab)).min().unwrap_or(0);
    if !first_indented && base > 0 && lines[0].trim_end().ends_with([':', '{', '(', '[']) {
        base = base.saturating_sub(unit_cols);
    }
    let delta = target as isize - base as isize;
    let pad = |n| pad(n, tabs, tab);
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| match (i, l.trim().is_empty()) {
            (0, _) => l.trim_start().to_owned(),
            (_, true) => String::new(),
            _ => pad((columns(l, tab) as isize + delta).max(0) as usize) + l.trim_start(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Pastes `text` over a single selection with the block moved to the indentation of the caret line.
pub fn reindent_paste(t: &str, sel: &Sel, text: &str, indent: &crate::indent::Indent) -> Option<Out> {
    let text = text.replace("\r\n", "\n");
    let r = sel.range();
    if !text.contains('\n') || text.trim().is_empty() {
        return None;
    }
    let line = line_start(t, r.start);
    let before = &t[line..r.start];
    let at_indent = before.trim().is_empty();
    let blank_line = t[line..line_end(t, line)].trim().is_empty();
    let mut target = columns(if at_indent { before } else { &t[line..] }, indent.tab_size);
    let (tabs, tab) = (!indent.insert_spaces, indent.tab_size);
    let mut prefix = String::new();
    if at_indent && target == 0 {
        // No language indent here: a paste in front of a line's text takes that line's indent, on an empty line the one above.
        let closer = t[line..line_end(t, line)].trim_start().starts_with(['}', ')', ']']);
        let above = if blank_line || closer { indent_above(t, line, tab) } else { columns(&t[line..], tab) };
        if above > 0 {
            (target, prefix) = (above, pad(above, tabs, tab));
        }
    }
    let block = indent_pasted(&text, target, tabs, tab, indent.width());
    let block = if prefix.is_empty() { block } else { prefix + block.trim_start_matches([' ', '\t']) };
    let caret = r.start + block.len();
    Some(Out { edits: vec![(r, block)], sels: vec![Sel::caret(caret)] })
}

pub const MAX_CLIPS: usize = 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub text: String,
    pub linewise: bool,
}

/// What was copied or cut in the editor, newest first (Paste from History).
#[derive(Default)]
pub struct ClipHistory(pub Vec<Clip>);

impl Global for ClipHistory {}

impl ClipHistory {
    pub fn record(&mut self, text: String, linewise: bool) {
        if text.is_empty() {
            return;
        }
        self.0.retain(|c| c.text != text);
        self.0.insert(0, Clip { text, linewise });
        self.0.truncate(MAX_CLIPS);
    }

    /// Only the latest copy decides whether the clipboard text is pasted as a line.
    pub fn linewise(&self, text: &str) -> bool {
        self.0.first().is_some_and(|c| c.linewise && c.text == text)
    }
}

/// A row of the history list: the first non-blank line, shortened, and the line count.
pub fn clip_label(text: &str) -> String {
    let first = text.lines().find(|l| !l.trim().is_empty()).map_or("", str::trim);
    let first = if first.chars().count() > 80 {
        format!("{}\u{2026}", first.chars().take(79).collect::<String>())
    } else {
        first.to_owned()
    };
    let n = text.lines().count();
    let first = if first.is_empty() { "(whitespace)".to_owned() } else { first };
    if n > 1 { format!("{first}  ({n} lines)") } else { first }
}

pub(crate) fn smart<T>(view: &DocView, f: impl Fn(&ide_core::settings::Settings) -> T) -> T
where
    T: Clone + Send + Sync + 'static,
{
    match view.backend.host.project(&view.backend.window) {
        Ok(project) => project.settings.read_effective(f),
        Err(_) => view.backend.host.global_settings.read_effective(f),
    }
}

/// What pasting `text` does: a copied line by `line_mode`, a block re-indented when `reformat`, and with `force` (the history
/// list) a plain replacement of every selection. `None` leaves the paste to the kit.
#[allow(clippy::too_many_arguments, reason = "Keep the public paste planner signature stable")]
pub fn plan_paste(
    t: &str,
    sels: &[Sel],
    text: &str,
    linewise: bool,
    line_mode: &str,
    reformat: bool,
    indent: &crate::indent::Indent,
    force: bool,
) -> Option<Out> {
    let line = (linewise && sels.iter().all(|s| s.empty())).then(|| line_paste(t, sels, text, line_mode)).flatten();
    let line = line.map(|out| {
        let re = match (reformat, out.edits.as_slice(), out.sels.as_slice()) {
            (true, [(r, ins)], [caret]) => reindent_paste(t, &Sel::caret(r.start), ins, indent).map(|re| {
                let grown = re.edits[0].1.len() as isize - ins.len() as isize;
                Out { sels: vec![Sel::caret((caret.head as isize + grown) as usize)], ..re }
            }),
            _ => None,
        };
        re.unwrap_or(out)
    });
    let one = || match (reformat, sels) {
        (true, [one]) => reindent_paste(t, one, text, indent),
        _ => None,
    };
    line.or_else(one).or_else(|| {
        force.then(|| {
            let sorted = sorted(sels);
            let edits: Vec<_> = sorted.iter().map(|s| (s.range(), text.to_owned())).collect();
            let carets = sorted.iter().map(|s| Sel::caret(map_pos(&edits, s.range().end))).collect();
            Out { edits, sels: carets }
        })
    })
}

/// Puts `text` into the editor like Paste. False when the kit's own paste should do it.
fn paste_text(
    view: &mut DocView,
    text: &str,
    linewise: bool,
    force: bool,
    w: &mut Window,
    cx: &mut Context<DocView>,
) -> bool {
    let state = view.state.clone();
    let (doc, sels) = {
        let s = state.read(cx);
        (s.text().to_string(), selections(s))
    };
    let (reformat, mode) = smart(view, |s| {
        let k = &s.editor.smart_keys;
        (matches!(k.reformat_on_paste.as_str(), "indentBlock" | "indentEachLine"), k.line_paste_mode.clone())
    });
    let list = match sels.as_slice() {
        [one] if one.empty() && view.language == "yaml" => yamlpaste::list_paste(&doc, text, one.head),
        _ => None,
    };
    let literal = crate::strclip::paste(&view.language, &doc, &sels, text, &view.indent.unit());
    let smart = if force { None } else { crate::smartkeys::paste(view, &doc, &sels, text) };
    let whole = crate::smartkeys::whole_block(&view.language, &doc, &sels, text, view.indent.width());
    let block = whole.as_deref().filter(|_| reformat && !linewise).unwrap_or(text);
    let planned = || plan_paste(&doc, &sels, block, linewise, &mode, reformat, &view.indent, force);
    let Some(out) = list.or(literal).or(smart).or_else(planned) else { return false };
    let ranges = crate::importpaste::inserted(&out.edits);
    state.update(cx, |s, cx| apply(s, out, w, cx));
    crate::j2k::pasted(view, &ranges, w, cx);
    crate::importpaste::note(view, ranges, cx);
    true
}

pub fn paste_entry(view: &mut DocView, index: usize, w: &mut Window, cx: &mut Context<DocView>) {
    if view.read_only {
        return;
    }
    if let Some(clip) = cx.default_global::<ClipHistory>().0.get(index).cloned() {
        paste_text(view, &clip.text, clip.linewise, true, w, cx);
        cx.default_global::<ClipHistory>().record(clip.text.clone(), clip.linewise);
        cx.write_to_clipboard(ClipboardItem::new_string(clip.text));
    }
}

fn cut_selections(sels: &[Sel]) -> Out {
    let edits: Vec<_> = sorted(sels).iter().map(|s| (s.range(), String::new())).collect();
    let carets = edits.iter().map(|(r, _)| Sel::caret(map_pos(&edits, r.end))).collect();
    Out { edits, sels: carets }
}

/// The selected texts in document order, one per line, as the kit copies them.
pub fn selected_text(t: &str, sels: &[Sel]) -> String {
    sorted(sels).iter().filter(|s| !s.empty()).map(|s| &t[s.range()]).collect::<Vec<_>>().join("\n")
}

fn remember_selection(view: &DocView, cx: &mut Context<DocView>) {
    let s = view.state.read(cx);
    let joined = selected_text(&s.text().to_string(), &selections(s));
    cx.default_global::<ClipHistory>().record(joined, false);
}

pub fn splice(t: &str, edits: &[(Range<usize>, String)]) -> String {
    let mut v: Vec<_> = edits.iter().collect();
    v.sort_by_key(|e| e.0.start);
    let (mut s, mut at) = (String::with_capacity(t.len()), 0);
    for (r, x) in v {
        s.push_str(&t[at..r.start]);
        s.push_str(x);
        at = r.end;
    }
    s.push_str(&t[at..]);
    s
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The identifier at or right before `at`.
pub fn word_at(t: &str, at: usize) -> Option<Range<usize>> {
    let start = t[..at].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(at, |(i, _)| i);
    let end = t[at..].char_indices().find(|(_, c)| !is_word(*c)).map_or(t.len(), |(i, _)| at + i);
    (start < end).then_some(start..end)
}

fn whole_word(t: &str, r: &Range<usize>) -> bool {
    let before = t[..r.start].chars().next_back().is_some_and(is_word);
    let after = t[r.end..].chars().next().is_some_and(is_word);
    !before && !after
}

/// ctrl-G: a caret selects its word; a selection gets the next match after `after` (wrapping), unless it is selected already.
pub fn next_occurrence(t: &str, main: Sel, selected: &[Range<usize>], after: usize) -> Option<(Range<usize>, bool)> {
    if main.empty() {
        return word_at(t, main.head).map(|w| (w, true));
    }
    let r = main.range();
    let (needle, whole) = (&t[r.clone()], whole_word(t, &r));
    let find = |from: usize, to: usize| {
        let mut at = from;
        while let Some(i) = t[at..to].find(needle) {
            let m = at + i..at + i + needle.len();
            if !whole || whole_word(t, &m) {
                return Some(m);
            }
            at = m.start + t[m.start..].chars().next().map_or(1, char::len_utf8);
        }
        None
    };
    let hit = find(after.min(t.len()), t.len()).or_else(|| find(0, after.min(t.len())))?;
    (!selected.contains(&hit)).then_some((hit, false))
}

/// ctrl-cmd-G: every occurrence of the selection, or of the word at a caret (whole words).
pub fn all_occurrences(t: &str, main: Sel) -> Vec<Range<usize>> {
    let (r, whole) = if main.empty() {
        match word_at(t, main.head) {
            Some(w) => (w, true),
            None => return Vec::new(),
        }
    } else {
        let r = main.range();
        let whole = whole_word(t, &r);
        (r, whole)
    };
    let needle = &t[r];
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = t[at..].find(needle) {
        let m = at + i..at + i + needle.len();
        if !whole || whole_word(t, &m) {
            out.push(m.clone());
        }
        at = m.end.max(m.start + 1);
        while !t.is_char_boundary(at) {
            at += 1;
        }
    }
    out
}

/// alt-shift-G: one caret at the end of each line of the selection.
pub fn line_end_carets(t: &str, main: Sel) -> Vec<usize> {
    let r = main.range();
    let sp = lines_of(t, &r);
    let mut out = Vec::new();
    let mut at = sp.start;
    for l in t[sp.clone()].split('\n') {
        out.push(at + l.len());
        at += l.len() + 1;
    }
    out
}

/// Typing an opening bracket or quote over selections wraps each and keeps the text selected.
pub fn surround(t: &str, sels: &[Sel], ch: char) -> Option<Out> {
    let close = match ch {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '"' | '\'' | '`' => ch,
        _ => return None,
    };
    let open = ch.len_utf8();
    let ordered = sorted(sels);
    let (mut edits, mut out, mut added) = (Vec::new(), Vec::new(), 0);
    for sel in &ordered {
        let r = sel.range();
        if r.is_empty() || t[r.clone()].contains('\n') && !matches!(ch, '{' | '(' | '[') {
            return None;
        }
        edits.push((r.start..r.start, ch.to_string()));
        edits.push((r.end..r.end, close.to_string()));
        out.push(sel.like(r.start + added + open..r.end + added + open));
        added += open + close.len_utf8();
    }
    let active = ordered.iter().position(|s| s.range() == sels[0].range()).unwrap_or(0);
    out.swap(0, active);
    Some(Out { edits, sels: out })
}

/// Tab between an empty pair steps over the closing character.
/// shortcut: any caret between `()`, `[]`, `{}` or a pair of quotes, not only pairs the editor inserted.
pub fn tab_out(before: Option<char>, after: Option<char>) -> Option<usize> {
    let (before, after) = (before?, after?);
    let pair = matches!((before, after), ('(', ')') | ('[', ']') | ('{', '}') | ('"', '"') | ('\'', '\'') | ('`', '`'));
    pair.then_some(after.len_utf8())
}

/// A file opens with its import block folded (the web editor does the same). A run of single-line imports is no
/// syntax node, so it becomes a fold candidate here.
pub fn fold_imports(state: &mut EditorState, cx: &mut Context<EditorState>) {
    let text = state.text().to_string();
    let lines: Vec<&str> = text.lines().collect();
    let import = |row: usize| lines.get(row).is_some_and(|l| l.starts_with("import ") || l.starts_with("use "));
    let mut candidates = state.fold_candidates().to_vec();
    let first = match candidates.iter().find(|f| f.end_line > f.start_line && import(f.start_line)) {
        Some(f) => f.start_line,
        None => {
            let Some(start) = (0..lines.len()).find(|&r| import(r)) else { return };
            let end = (start..lines.len()).take_while(|&r| import(r)).count() + start;
            if end - start < 2 {
                return;
            }
            candidates.push(gpui_kit::component::input::FoldRange::new(start, end));
            candidates.sort_by_key(|f| f.start_line);
            state.apply_highlighter_fold_candidates(candidates, cx);
            start
        }
    };
    state.set_folded(first, true, cx);
}

/// Every selection of the editor, the active one first.
pub fn selections(state: &EditorState) -> Vec<Sel> {
    state
        .selections()
        .into_iter()
        .map(|(r, rev)| if rev { Sel { anchor: r.end, head: r.start } } else { Sel { anchor: r.start, head: r.end } })
        .collect()
}

fn utf16(t: &str, at: usize) -> usize {
    t[..at].encode_utf16().count()
}

fn pairs(sels: &[Sel]) -> Vec<(Range<usize>, bool)> {
    sels.iter().map(|s| (s.range(), s.head < s.anchor)).collect()
}

/// Puts `out` into the editor as one undo step (one transaction over all edits) and selects `out.sels`.
pub fn apply(state: &mut EditorState, out: Out, window: &mut Window, cx: &mut Context<EditorState>) {
    state.edit_atomic(&out.edits, &pairs(&out.sels), window, cx);
}

pub fn set_selections(state: &mut EditorState, sels: &[Sel], cx: &mut Context<EditorState>) {
    state.set_selections(&pairs(sels), cx);
}

/// Smart Home: the first non-blank of the line, or column 0 when the caret already is there.
pub fn smart_home(text: &str, sels: &[Sel], select: bool) -> Vec<Sel> {
    sels.iter()
        .map(|s| {
            let start = text[..s.head].rfind('\n').map_or(0, |i| i + 1);
            let blank = text[start..].len() - text[start..].trim_start_matches([' ', '\t']).len();
            let first = (start + blank).min(text[start..].find('\n').map_or(text.len(), |i| start + i));
            let head = if s.head == first { start } else { first };
            Sel { anchor: if select { s.anchor } else { head }, head }
        })
        .collect()
}

fn home(view: &mut DocView, select: bool, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    if !view.focused(window, cx) {
        return false;
    }
    let host = &view.backend.host;
    let read = |s: &ide_core::settings::Settings| s.editor.smart_keys.smart_home;
    let on = match host.project(&view.backend.window) {
        Ok(project) => project.settings.read_effective(read),
        Err(_) => host.global_settings.read_effective(read),
    };
    if !on {
        return false;
    }
    let state = view.state.clone();
    let list = {
        let s = state.read(cx);
        smart_home(&s.text().to_string(), &selections(s), select)
    };
    state.update(cx, |s, cx| set_selections(s, &list, cx));
    true
}

/// Where nothing can have the style, its shortcut goes on to what it is elsewhere (Ctrl+B on a link).
fn style(view: &mut DocView, style: Style, window: &mut Window, cx: &mut Context<DocView>) {
    if !crate::mdstyle::apply(view, style, window, cx) {
        cx.propagate();
    }
}

fn by_word(view: &mut DocView, forward: bool, select: bool, window: &mut Window, cx: &mut Context<DocView>) {
    if view.focused(window, cx) && crate::caretmove::by_word(view, forward, select, false, cx) {
        cx.stop_propagation();
    }
}

fn delete_word(view: &mut DocView, forward: bool, window: &mut Window, cx: &mut Context<DocView>) {
    if view.focused(window, cx) && crate::caretmove::delete_word(view, forward, false, window, cx) {
        cx.stop_propagation();
    }
}

/// Move Caret to Text Start / End: one caret there, or (`select`) every selection extended to it from its anchor.
fn text_boundary(view: &mut DocView, end: bool, select: bool, cx: &mut Context<DocView>) {
    view.state.update(cx, |s, cx| {
        let head = if end { s.text().len() } else { 0 };
        let list: Vec<Sel> =
            if select { selections(s).iter().map(|s| Sel { head, ..*s }).collect() } else { vec![Sel::caret(head)] };
        set_selections(s, &list, cx)
    });
}

fn edit(
    view: &mut DocView,
    window: &mut Window,
    cx: &mut Context<DocView>,
    f: impl FnOnce(&str, &[Sel], &str) -> Option<Out>,
) {
    if view.read_only {
        return;
    }
    let state = view.state.clone();
    let (text, sels) = {
        let s = state.read(cx);
        (s.text().to_string(), selections(s))
    };
    if let Some(out) = f(&text, &sels, &view.language) {
        state.update(cx, |s, cx| apply(s, out, window, cx));
    }
}

/// As [`edit`], with the syntax tree of the text; `None` for a language without a grammar.
fn edit_parsed(
    view: &mut DocView,
    window: &mut Window,
    cx: &mut Context<DocView>,
    f: impl Fn(&str, &[Sel], &str, Option<tree_sitter::Node<'_>>) -> Option<Out>,
) {
    edit(view, window, cx, |t, s, l| match crate::smartkeys::parsed(l, t, |root| Some(f(t, s, l, Some(root)))) {
        Some(out) => out,
        None => f(t, s, l, None),
    })
}

/// Next / Previous Emmet Edit Point; in a file without tags the key goes on to its next binding.
fn edit_point(view: &mut DocView, forward: bool, cx: &mut Context<DocView>) {
    if !crate::editpoints::has_tags(&view.language) {
        return cx.propagate();
    }
    view.state.update(cx, |s, cx| {
        let (text, sels) = (s.text().to_string(), selections(s));
        let step = |root: tree_sitter::Node<'_>| crate::editpoints::step(&text, root, &sels, forward);
        if let Some(sels) = crate::smartkeys::parsed(&view.language, &text, step) {
            set_selections(s, &sels, cx);
        }
    });
}

fn move_element(view: &mut DocView, right: bool, window: &mut Window, cx: &mut Context<DocView>) {
    edit_parsed(view, window, cx, |t, s, _, root| crate::moveelement::swap(t, s, right, root))
}

/// Whether every selection is in the script part of a CFML file: a `<cfscript>` block or a script component.
fn in_cfml_script(text: &str, sels: &[Sel], language: &str) -> bool {
    if text.len() > 1 << 20 || language != "cfml" {
        return false;
    }
    let regions = crate::literals::SYNTAX.script_regions(&ide_core::LanguageId::new(language), text);
    let inside = |r: Range<usize>| regions.iter().any(|s| s.base <= r.start && r.end <= s.base + s.text.len());
    sels.iter().all(|s| inside(s.range()))
}

/// Whether each of `starts` is where a child of a JSX element is: there `//` is text and a comment is `{/* … */}`.
/// Inside a tag, inside `{…}` and around an element used as a value only JavaScript's own comments are valid.
fn jsx_children(text: &str, starts: &[usize], language: &str) -> Vec<bool> {
    let none = vec![false; starts.len()];
    // shortcut: the buffer is parsed again, so a big one keeps `//`; reuse the editor's tree if it gets one here.
    if text.len() > 1 << 20 || !crate::jsxtags::is_jsx(language) {
        return none;
    }
    let child = |root: tree_sitter::Node<'_>, at: usize| {
        let Some(mut node) = root.descendant_for_byte_range(at, at + 1) else { return false };
        if node.kind() != "jsx_text" {
            while let Some(parent) = node.parent().filter(|n| n.start_byte() == at) {
                node = parent;
            }
            node = match node.parent() {
                Some(parent) => parent,
                None => return false,
            };
        }
        matches!(node.kind(), "jsx_text" | "jsx_element" | "jsx_fragment")
    };
    crate::literals::SYNTAX
        .with_parsed(&ide_core::LanguageId::new(language), text, &|| false, |p| {
            starts.iter().map(|&at| child(p.tree.root_node(), at)).collect()
        })
        .unwrap_or(none)
}

/// The language whose comments the file at `path` takes: a `.json` file those of JSON with Comments, which many tools
/// read there; JSON Lines has none.
fn comment_language<'a>(language: &'a str, path: &std::path::Path) -> &'a str {
    let json = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if language == "json" && json { "jsonc" } else { language }
}

fn comment(text: &str, sels: &[Sel], language: &str, block: bool) -> Option<Out> {
    if crate::jsxtags::is_jsx(language) {
        const CHILD: (&str, &str) = ("{/*", "*/}");
        // cmd-/ takes the whole lines, and goes by where the first one starts.
        let ranges: Vec<Sel> = sels
            .iter()
            .map(|s| {
                if s.empty() || block {
                    return *s;
                }
                let lines = lines_of(text, &s.range());
                Sel { anchor: lines.start + leading_ws(&text[lines.clone()]), head: lines.end }
            })
            .collect();
        let starts: Vec<usize> = ranges
            .iter()
            .map(|s| {
                let at = if s.empty() { line_start(text, s.head) } else { s.range().start };
                let at = at + leading_ws(&text[at..line_end(text, at)]);
                match block_comment_around(text, &s.range(), CHILD.0, CHILD.1) {
                    Some(around) if !s.empty() => around.start,
                    _ => at,
                }
            })
            .collect();
        let children = jsx_children(text, &starts, language);
        if children.contains(&true) || block {
            let pairs =
                ranges.into_iter().zip(children).map(|(s, child)| (s, if child { CHILD } else { ("/*", "*/") }));
            return toggle_block_comments(text, pairs.collect());
        }
    }
    let language = if in_cfml_script(text, sels, language) { "cfscript" } else { language };
    match comment_tokens(language) {
        (Some(line), _) if !block => toggle_line_comment(text, sels, line),
        (_, Some((open, close))) => toggle_block_comment(text, sels, open, close),
        (Some(line), None) => toggle_line_comment(text, sels, line),
        _ => None,
    }
}

fn occurrences(view: &mut DocView, cx: &mut Context<DocView>, all: bool) {
    let state = view.state.clone();
    let (text, sels) = {
        let s = state.read(cx);
        (s.text().to_string(), selections(s))
    };
    let main = sels[0];
    let next = if all {
        let ranges = all_occurrences(&text, main);
        let at = ranges.iter().position(|r| r.start == main.range().start).unwrap_or(0);
        let mut list: Vec<Sel> = ranges.into_iter().map(|r| main.like(r)).collect();
        (!list.is_empty()).then(|| {
            list.swap(0, at);
            list
        })
    } else {
        let ranges: Vec<_> = sels.iter().map(Sel::range).collect();
        next_occurrence(&text, main, &ranges, sels.iter().map(|s| s.range().end).max().unwrap_or(0)).map(|(r, word)| {
            let mut list = vec![main.like(r)];
            list.extend(if word { &sels[1..] } else { &sels[..] });
            list
        })
    };
    if let Some(list) = next {
        state.update(cx, |s, cx| set_selections(s, &list, cx));
    }
}

fn extend(view: &mut DocView, grow: bool, window: &mut Window, cx: &mut Context<DocView>) {
    let (text, sels) = {
        let s = view.state.read(cx);
        (s.text().to_string(), selections(s))
    };
    if !grow {
        if let Some(prev) = view.grown.pop() {
            view.state.update(cx, |s, cx| set_selections(s, &prev, cx));
        }
        return;
    }
    if sels.iter().all(|s| s.range().is_empty()) {
        view.grown.clear();
    }
    let offsets: Vec<u32> = sels.iter().map(|s| utf16(&text, s.range().start) as u32).collect();
    let rev = view.decor.rev;
    view.ask(
        move |host, w, _, doc, _| async move {
            let mut all = Vec::new();
            for offset in offsets {
                all.push(ide_host::ops::doc::doc_selection_ranges(&host, &w, doc, offset).await?);
            }
            Ok(all)
        },
        move |this, all, _, cx| {
            if this.decor.rev != rev || selections(this.state.read(cx)) != sels {
                return;
            }
            let rope = this.state.read(cx).text().clone();
            let grown: Vec<Sel> = sels
                .iter()
                .zip(all)
                .map(|(sel, ranges)| {
                    let r = sel.range();
                    ranges
                        .iter()
                        .map(|x| crate::lsp::offset_of(&rope, x.start)..crate::lsp::offset_of(&rope, x.end))
                        .find(|x| x.start <= r.start && x.end >= r.end && *x != r)
                        .map_or(*sel, |x| sel.like(x))
                })
                .collect();
            if grown != sels {
                this.grown.push(sels);
                this.state.update(cx, |s, cx| set_selections(s, &grown, cx));
            }
        },
        window,
        cx,
    );
}

/// shift-arrow in column mode: grows the block by a line or a column.
fn column_step(view: &mut DocView, d_line: isize, d_col: isize, cx: &mut Context<DocView>) {
    let state = view.state.clone();
    let (text, sels) = {
        let s = state.read(cx);
        (s.text().to_string(), selections(s))
    };
    let tab = view.tab_size;
    let by_start = |v: &[Sel]| {
        let mut v = v.to_vec();
        v.sort_by_key(|s| s.range().start);
        v
    };
    let last = view.block.filter(|b| by_start(&crate::carets::block_sels(&text, *b, tab)) == by_start(&sels));
    let block = crate::carets::extend_block(&text, tab, last, sels[0], d_line, d_col);
    view.block = Some(block);
    let list = crate::carets::block_sels(&text, block, tab);
    state.update(cx, |s, cx| set_selections(s, &list, cx));
}

mod join;
mod quotes;
mod rust_imports;
mod yamlpaste;

pub(crate) fn optimize_imports(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    let script = crate::editor::is_script_language(&view.language);
    // Rustc diagnostics carry no document version. A later edit can make an import
    // necessary without touching its line, even after saving. Use the quick fix
    // only for the unedited document. Native organize actions remain available.
    let rust = (view.language == "rust"
        && view.sync_version() == 0
        && view.decor.rev == 0
        && !view.is_dirty()
        && !view.has_stale_reports())
    .then(|| view.intel.read(cx).diagnostics_for(&view.path));
    view.ask(
        move |host, w, _, doc, _| async move {
            // TypeScript and JavaScript: unused imports go first, as the web version does.
            let removed =
                script && apply_source_actions(&host, &w, doc, &["source.removeUnusedImports"], false).await? > 0;
            let at = ide_core::Pos::new(0, 0);
            let kinds = vec!["source.organizeImports".to_owned()];
            let found =
                ide_host::ops::lsp::lsp_code_actions(&host, &w, doc, ide_core::Range { start: at, end: at }, kinds)
                    .await?;
            // Keep this fallback exclusive to the explicit command. Never run quick fixes on save.
            let action = if let Some(diagnostics) = rust
                && let [fix] = found.as_slice()
                && fix.kind.as_deref() == Some("quickfix")
            {
                let project = host.project(&w)?;
                let snapshot = project.documents.snapshot(doc)?;
                if snapshot.language.0 != "rust"
                    || snapshot.version != 0
                    || snapshot.dirty
                    || snapshot.read_only
                    || !project.lsp.servers().iter().any(|s| s.id == fix.server && s.name == "rust-analyzer")
                    || !rust_imports::unused_import(&found, &diagnostics, &snapshot.path.0, &snapshot.text)
                {
                    return Ok(false);
                }
                fix.clone()
            } else if let Some(action) = crate::editor::organize_imports_action(found) {
                action
            } else {
                return Ok(removed);
            };
            ide_host::ops::lsp::lsp_apply_code_action(&host, &w, doc, action).await?;
            Ok(true)
        },
        |this, done, _, cx| {
            if !done {
                this.say(Level::Info, "Nothing to optimize".into(), cx);
            }
        },
        window,
        cx,
    );
}

/// Applies the source actions of `kinds` (`source.fixAll`, `source.removeUnusedImports`…) to the file: with
/// `each_server` the first one of every server in turn (vtsls, then ESLint), asked again after each edit; otherwise
/// the first one found.
pub(crate) fn source_actions(
    view: &mut DocView,
    kinds: &'static [&'static str],
    each_server: bool,
    nothing: &'static str,
    window: &mut Window,
    cx: &mut Context<DocView>,
) {
    view.ask(
        move |host, w, _, doc, _| async move { apply_source_actions(&host, &w, doc, kinds, each_server).await },
        move |this, applied, _, cx| {
            if applied == 0 {
                this.say(Level::Info, nothing.into(), cx);
            }
        },
        window,
        cx,
    );
}

/// Fix ESLint Problems; without a running ESLint server for the file, an empty answer says so instead of "clean".
fn fix_eslint_problems(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    view.ask(
        move |host, w, _, doc, _| async move {
            match apply_source_actions(&host, &w, doc, &["source.fixAll.eslint"], false).await {
                Ok(0) => {}
                Ok(_) => return Ok(None),
                Err(e) if e.kind == ide_core::error::ErrorKind::Unavailable => {}
                Err(e) => return Err(e),
            }
            let project = host.project(&w)?;
            let attached = project.lsp.document_servers(doc);
            let status = project
                .lsp
                .servers()
                .into_iter()
                .find(|s| s.name == "eslint" && attached.contains(&s.id))
                .map(|s| s.status);
            Ok(Some(match status {
                Some(ide_core::event::ServerStatus::Ready | ide_core::event::ServerStatus::Busy) => {
                    "No ESLint problems to fix"
                }
                Some(ide_core::event::ServerStatus::Missing) => {
                    "ESLint is not running: its language server is not installed"
                }
                Some(ide_core::event::ServerStatus::Starting) => "ESLint is still starting",
                _ => "ESLint is not running for this file",
            }))
        },
        |this, text, _, cx| {
            if let Some(text) = text {
                this.say(Level::Info, text.into(), cx);
            }
        },
        window,
        cx,
    );
}

/// The number of actions applied; see [`source_actions`].
pub async fn apply_source_actions(
    host: &ide_host::Host,
    w: &str,
    doc: ide_core::DocId,
    kinds: &[&str],
    each_server: bool,
) -> ide_core::IdeResult<usize> {
    let at = ide_core::Pos::new(0, 0);
    let only: Vec<String> = kinds.iter().map(|k| (*k).to_owned()).collect();
    let mut done = Vec::new();
    loop {
        let found =
            ide_host::ops::lsp::lsp_code_actions(host, w, doc, ide_core::Range { start: at, end: at }, only.clone())
                .await?;
        let next = found.into_iter().find(|a| {
            a.disabled_reason.is_none()
                && !done.contains(&a.server)
                && a.kind
                    .as_deref()
                    .is_some_and(|k| kinds.iter().any(|want| k == *want || k.starts_with(&format!("{want}."))))
        });
        let Some(action) = next else { break };
        done.push(action.server);
        ide_host::ops::lsp::lsp_apply_code_action(host, w, doc, action).await?;
        if !each_server {
            break;
        }
    }
    Ok(done.len())
}

impl DocView {
    pub(crate) fn focused(&self, w: &Window, cx: &App) -> bool {
        self.state.read(cx).focus_handle(cx).is_focused(w)
    }

    fn column_key(&mut self, d_line: isize, d_col: isize, cx: &mut Context<Self>) {
        if self.state.read(cx).is_column_mode() {
            column_step(self, d_line, d_col, cx);
            cx.stop_propagation();
        }
    }
}

/// cmd-C / cmd-X: the copied text goes into the history; without a selection the caret lines are copied (and cut) whole.
fn clip_line(view: &mut DocView, cut: bool, w: &mut Window, cx: &mut Context<DocView>) {
    if !view.focused(w, cx) {
        return;
    }
    let (text, sels) = {
        let s = view.state.read(cx);
        (s.text().to_string(), selections(s))
    };
    if let Some(copied) = crate::strclip::copied(&view.language, &text, &sels) {
        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
        cx.default_global::<ClipHistory>().record(copied, false);
        if cut && !view.read_only {
            edit(view, w, cx, |_, s, _| Some(cut_selections(s)));
        }
        return cx.stop_propagation();
    }
    let Some(copied) = copy_lines(&text, &sels) else {
        remember_selection(view, cx);
        return;
    };
    if !smart(view, |s| s.editor.smart_keys.copy_line_when_no_selection) {
        return;
    }
    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
    cx.default_global::<ClipHistory>().record(copied, true);
    if cut {
        edit(view, w, cx, |t, s, _| delete_lines(t, s));
    } else if smart(view, |s| s.editor.smart_keys.select_copied_line) {
        let state = view.state.clone();
        state.update(cx, |s, cx| set_selections(s, &copied_selection(&text, &sels), cx));
    }
    cx.stop_propagation();
}

/// The handlers of the editing commands, on the view that holds the editor.
/// Remove Unused Imports, Add Missing Imports and the Fix All actions: the file's source actions of that kind.
fn attach_source_actions(root: Div, cx: &mut Context<DocView>) -> Div {
    root.on_action(cx.listener(|this, _: &RemoveUnusedImports, w, cx| {
        source_actions(this, &["source.removeUnusedImports"], false, "No unused imports", w, cx)
    }))
    .on_action(cx.listener(|this, _: &AddMissingImports, w, cx| {
        source_actions(this, &["source.addMissingImports"], false, "No missing imports to add", w, cx)
    }))
    .on_action(cx.listener(|this, _: &FixAllProblems, w, cx| {
        source_actions(this, &["source.fixAll"], true, "Nothing to fix", w, cx)
    }))
    .on_action(cx.listener(|this, _: &FixEslintProblems, w, cx| fix_eslint_problems(this, w, cx)))
    .on_action(cx.listener(|this, _: &ReformatWithPrettier, w, cx| {
        this.format_with(Some(ide_core::settings::ExternalFormatter::Prettier), w, cx)
    }))
}

pub fn attach(root: Div, cx: &mut Context<DocView>) -> Div {
    let root = attach_source_actions(root, cx);
    root.capture_action(cx.listener(|this, _: &gpui_kit::base::input::Backspace, w, cx| {
        if !this.focused(w, cx) || this.read_only {
            return;
        }
        if crate::smartkeys::backspace(this, w, cx) {
            cx.stop_propagation();
            return;
        }
        let width = this.indent.width();
        let before = this.state.read(cx).text().len();
        edit(this, w, cx, |t, s, _| unindent_back(t, s, width));
        if this.state.read(cx).text().len() != before {
            cx.stop_propagation();
        }
    }))
    .capture_action(cx.listener(|this, _: &Copy, w, cx| clip_line(this, false, w, cx)))
    .capture_action(cx.listener(|this, _: &Cut, w, cx| clip_line(this, true, w, cx)))
    .capture_action(cx.listener(|this, _: &Paste, w, cx| {
        if !this.focused(w, cx) || this.read_only {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else { return };
        let linewise = cx.default_global::<ClipHistory>().linewise(&text);
        let sels = selections(this.state.read(cx));
        if paste_text(this, &text, linewise, false, w, cx) {
            cx.stop_propagation();
        } else if let [one] = sels.as_slice() {
            let text = text.replace("\r\n", "\n");
            let start = one.range().start;
            // A plain paste (including a one-line Java method) is inserted by the input widget.
            // The conversion offer rechecks the pasted range before opening and again before editing.
            let ranges = vec![(start..start + text.len(), text)];
            crate::j2k::pasted(this, &ranges, w, cx);
            crate::importpaste::note(this, ranges, cx);
        }
    }))
    .on_action(cx.listener(|this, _: &JoinLines, w, cx| edit(this, w, cx, join_lines)))
    .on_action(cx.listener(|this, _: &ToggleCase, w, cx| edit(this, w, cx, |t, s, _| toggle_case(t, s))))
    .on_action(cx.listener(|this, _: &CycleCase, w, cx| {
        let on = smart(this, |s| s.editor.smart_keys.cycle_case.clone());
        edit(this, w, cx, |t, s, _| crate::identcase::cycle(t, s, &on))
    }))
    .on_action(cx.listener(|this, _: &CompleteStatement, w, cx| {
        let finish = |this: &mut DocView, w: &mut Window, cx: &mut Context<DocView>| {
            let unit = this.indent.unit();
            edit(this, w, cx, |t, s, l| crate::finishstatement::complete(t, s, l, &unit));
        };
        if !this.state.read(cx).is_context_menu_open(cx) {
            return finish(this, w, cx);
        }
        // The item selected in the completion popup is inserted first.
        w.dispatch_action(Enter { secondary: false, shift: false }.boxed_clone(), cx);
        cx.defer_in(w, finish);
    }))
    .on_action(cx.listener(|this, _: &StartNewLine, w, cx| {
        if this.state.read(cx).is_context_menu_open(cx) {
            w.dispatch_action(Enter { secondary: false, shift: true }.boxed_clone(), cx);
            return;
        }
        if this.read_only {
            return;
        }
        let state = this.state.clone();
        let (text, sels) = {
            let s = state.read(cx);
            (s.text().to_string(), selections(s))
        };
        if let Some(out) = crate::smartkeys::start_new_line(this, &text, &sels) {
            state.update(cx, |s, cx| apply(s, out, w, cx));
            return;
        }
        let indents: std::collections::HashMap<usize, String> = sels
            .iter()
            .map(|s| line_end(&text, s.head))
            .map(|at| (at, state.update(cx, |s, _| s.indent_of_next_line_at(at))))
            .collect();
        let out = start_new_line(&text, &sels, &|at| indents[&at].clone());
        state.update(cx, |s, cx| apply(s, out, w, cx));
    }))
    .on_action(cx.listener(|this, _: &CopyReference, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(this.reference(cx)));
    }))
    .on_action(cx.listener(|this, _: &CopyJsonPointer, _, cx| match this.json_pointer(cx) {
        Some(pointer) => cx.write_to_clipboard(ClipboardItem::new_string(pointer)),
        None => {
            this.say(crate::prompt::Level::Info, "Put the caret on a property or a list item of a JSON file".into(), cx)
        }
    }))
    .on_action(cx.listener(|this, _: &CopyPathWithLineNumber, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(this.path_with_line(false, cx)));
    }))
    .on_action(cx.listener(|this, _: &CopyAbsolutePathWithLineNumber, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(this.path_with_line(true, cx)));
    }))
    .on_action(cx.listener(|this, _: &crate::mdstyle::ToggleBold, w, cx| style(this, Style::Bold, w, cx)))
    .on_action(cx.listener(|this, _: &crate::mdstyle::ToggleItalic, w, cx| style(this, Style::Italic, w, cx)))
    .on_action(cx.listener(|this, _: &crate::mdstyle::ToggleStrikethrough, w, cx| style(this, Style::Strike, w, cx)))
    .on_action(cx.listener(|this, _: &crate::mdstyle::ToggleCodeSpan, w, cx| style(this, Style::Code, w, cx)))
    .on_action(cx.listener(|this, _: &crate::mdstyle::CreateLink, w, cx| {
        if !crate::mdlink::apply(this, w, cx) {
            cx.propagate();
        }
    }))
    .on_action(cx.listener(|this, _: &EscapeEntities, w, cx| edit(this, w, cx, crate::entities::encode)))
    .on_action(cx.listener(|this, _: &TextStart, _, cx| text_boundary(this, false, false, cx)))
    .on_action(cx.listener(|this, _: &TextEnd, _, cx| text_boundary(this, true, false, cx)))
    .on_action(cx.listener(|this, _: &TextStartWithSelection, _, cx| text_boundary(this, false, true, cx)))
    .on_action(cx.listener(|this, _: &TextEndWithSelection, _, cx| text_boundary(this, true, true, cx)))
    .on_action(cx.listener(|this, _: &NextWordInDifferentHumpsMode, _, cx| {
        crate::caretmove::by_word(this, true, false, true, cx);
    }))
    .on_action(cx.listener(|this, _: &PreviousWordInDifferentHumpsMode, _, cx| {
        crate::caretmove::by_word(this, false, false, true, cx);
    }))
    .on_action(cx.listener(|this, _: &NextWordInDifferentHumpsModeWithSelection, _, cx| {
        crate::caretmove::by_word(this, true, true, true, cx);
    }))
    .on_action(cx.listener(|this, _: &PreviousWordInDifferentHumpsModeWithSelection, _, cx| {
        crate::caretmove::by_word(this, false, true, true, cx);
    }))
    .on_action(cx.listener(|this, _: &DeleteToWordStartInDifferentHumpsMode, w, cx| {
        crate::caretmove::delete_word(this, false, true, w, cx);
    }))
    .on_action(cx.listener(|this, _: &DeleteToWordEndInDifferentHumpsMode, w, cx| {
        crate::caretmove::delete_word(this, true, true, w, cx);
    }))
    .on_action(cx.listener(|this, _: &PasteFromHistory, _, cx| {
        if this.read_only {
            return;
        }
        if cx.default_global::<ClipHistory>().0.is_empty() {
            return this.say(Level::Info, "The clipboard history is empty".into(), cx);
        }
        let s = this.state.read(cx);
        let at = s.cursor();
        let b = s.range_to_bounds(&(at..at)).unwrap_or_default();
        this.menu = Some(crate::ctxmenu::Menu::History(point(b.origin.x, b.origin.y + b.size.height)));
        cx.notify();
    }))
    .on_action(cx.listener(|this, _: &DuplicateLine, w, cx| edit(this, w, cx, |t, s, _| Some(duplicate(t, s)))))
    .on_action(cx.listener(|this, _: &DeleteLine, w, cx| edit(this, w, cx, |t, s, _| delete_lines(t, s))))
    .on_action(cx.listener(|this, _: &MoveLineUp, w, cx| edit(this, w, cx, |t, s, _| move_lines(t, s, true))))
    .on_action(cx.listener(|this, _: &MoveLineDown, w, cx| edit(this, w, cx, |t, s, _| move_lines(t, s, false))))
    .on_action(cx.listener(|this, _: &NextEditPoint, _, cx| edit_point(this, true, cx)))
    .on_action(cx.listener(|this, _: &PreviousEditPoint, _, cx| edit_point(this, false, cx)))
    .on_action(cx.listener(|this, _: &Unwrap, w, cx| crate::unwrap::run(this, w, cx)))
    .on_action(cx.listener(|this, _: &FillParagraph, w, cx| {
        let (width, tab) = (this.margin_column as usize, this.tab_size);
        edit_parsed(this, w, cx, |t, s, l, root| crate::fillparagraph::fill(t, s, l, width, tab, root))
    }))
    .on_action(cx.listener(|this, _: &MoveElementLeft, w, cx| move_element(this, false, w, cx)))
    .on_action(cx.listener(|this, _: &MoveElementRight, w, cx| move_element(this, true, w, cx)))
    .on_action(
        cx.listener(|this, _: &MoveStatementUp, w, cx| edit(this, w, cx, |t, s, l| move_statement_in(l, t, s, true))),
    )
    .on_action(
        cx.listener(|this, _: &MoveStatementDown, w, cx| {
            edit(this, w, cx, |t, s, l| move_statement_in(l, t, s, false))
        }),
    )
    .on_action(cx.listener(|this, _: &CommentLine, w, cx| {
        let path = this.path.clone();
        edit(this, w, cx, |t, s, l| comment(t, s, comment_language(l, &path), false))
    }))
    .on_action(cx.listener(|this, _: &CommentBlock, w, cx| {
        let path = this.path.clone();
        edit(this, w, cx, |t, s, l| comment(t, s, comment_language(l, &path), true))
    }))
    .on_action(cx.listener(|this, _: &ExtendSelection, w, cx| extend(this, true, w, cx)))
    .on_action(cx.listener(|this, _: &ShrinkSelection, w, cx| extend(this, false, w, cx)))
    .on_action(cx.listener(|this, _: &AddNextOccurrence, _, cx| occurrences(this, cx, false)))
    .on_action(cx.listener(|this, _: &SelectAllOccurrences, _, cx| occurrences(this, cx, true)))
    .on_action(cx.listener(|this, _: &UnselectOccurrence, _, cx| {
        let state = this.state.clone();
        let sels = selections(state.read(cx));
        if let Some(list) = crate::carets::unselect(&sels) {
            state.update(cx, |s, cx| set_selections(s, &list, cx));
        }
    }))
    .on_action(cx.listener(|this, _: &FoldAll, _, cx| this.state.update(cx, |s, cx| s.fold_all(cx))))
    .on_action(cx.listener(|this, _: &UnfoldAll, _, cx| this.state.update(cx, |s, cx| s.unfold_all(cx))))
    .on_action(cx.listener(|this, _: &ToggleColumnMode, _, cx| {
        this.block = None;
        this.state.update(cx, |s, cx| s.set_column_mode(!s.is_column_mode(), cx));
    }))
    .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _, _| {
        this.chord.modifiers(ev.modifiers.alt, std::time::Instant::now());
    }))
    .capture_action(cx.listener(|this, _: &ExtendSelection, w, cx| {
        if !this.focused(w, cx) {
            return;
        }
        if this.chord.armed() {
            w.dispatch_action(AddCursorAbove.boxed_clone(), cx);
            cx.stop_propagation();
        }
    }))
    .capture_action(cx.listener(|this, _: &ShrinkSelection, w, cx| {
        if !this.focused(w, cx) {
            return;
        }
        if this.chord.armed() {
            w.dispatch_action(AddCursorBelow.boxed_clone(), cx);
            cx.stop_propagation();
        }
    }))
    .capture_action(cx.listener(|this, _: &MoveHome, w, cx| {
        if home(this, false, w, cx) {
            cx.stop_propagation();
        }
    }))
    .capture_action(cx.listener(|this, _: &MoveEnd, w, cx| {
        if this.focused(w, cx) && crate::caretmove::end(this, w, cx) {
            cx.stop_propagation();
        }
    }))
    .capture_action(cx.listener(|this, _: &MoveToNextWord, w, cx| by_word(this, true, false, w, cx)))
    .capture_action(cx.listener(|this, _: &MoveToPreviousWord, w, cx| by_word(this, false, false, w, cx)))
    .capture_action(cx.listener(|this, _: &SelectToNextWordEnd, w, cx| by_word(this, true, true, w, cx)))
    .capture_action(cx.listener(|this, _: &SelectToPreviousWordStart, w, cx| by_word(this, false, true, w, cx)))
    .capture_action(cx.listener(|this, _: &DeleteToNextWordEnd, w, cx| delete_word(this, true, w, cx)))
    .capture_action(cx.listener(|this, _: &DeleteToPreviousWordStart, w, cx| delete_word(this, false, w, cx)))
    .capture_action(cx.listener(|this, _: &SelectToStartOfLine, w, cx| {
        if home(this, true, w, cx) {
            cx.stop_propagation();
        }
    }))
    .capture_action(cx.listener(|this, _: &SelectUp, w, cx| {
        if !this.focused(w, cx) {
            return;
        }
        this.column_key(-1, 0, cx)
    }))
    .capture_action(cx.listener(|this, _: &SelectDown, w, cx| {
        if !this.focused(w, cx) {
            return;
        }
        this.column_key(1, 0, cx)
    }))
    .capture_action(cx.listener(|this, _: &SelectLeft, w, cx| {
        if !this.focused(w, cx) {
            return;
        }
        this.column_key(0, -1, cx)
    }))
    .capture_action(cx.listener(|this, _: &SelectRight, w, cx| {
        if !this.focused(w, cx) {
            return;
        }
        this.column_key(0, 1, cx)
    }))
    .on_action(cx.listener(|this, _: &CaretsToLineEnds, _, cx| {
        let state = this.state.clone();
        let (text, main) = {
            let s = state.read(cx);
            (s.text().to_string(), selections(s)[0])
        };
        let sels: Vec<Sel> = line_end_carets(&text, main).into_iter().map(Sel::caret).collect();
        state.update(cx, |s, cx| set_selections(s, &sels, cx));
    }))
    .on_action(cx.listener(|this, _: &FindNext, _, cx| crate::find::step(this, true, cx)))
    .on_action(cx.listener(|this, _: &FindPrevious, _, cx| crate::find::step(this, false, cx)))
    .on_action(cx.listener(|this, _: &crate::find::FindInFile, w, cx| crate::find::open(this, false, w, cx)))
    .on_action(cx.listener(|this, _: &crate::find::ReplaceInFile, w, cx| crate::find::open(this, true, w, cx)))
    .on_action(cx.listener(|this, _: &OptimizeImports, w, cx| optimize_imports(this, w, cx)))
    .on_action(cx.listener(|this, _: &RearrangeCode, w, cx| this.rearrange_code(w, cx)))
    .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
        if !this.focused(w, cx) {
            return;
        }
        let m = ev.keystroke.modifiers;
        let ch = ev.keystroke.key_char.as_deref().and_then(|c| c.chars().next());
        if m.control || m.alt || m.platform || this.read_only {
            return;
        }
        if ch == Some('}') && crate::goblocks::brace(this, w, cx) {
            cx.stop_propagation();
            return;
        }
        let Some(ch) = ch.filter(|c| matches!(c, '(' | '[' | '{' | '"' | '\'' | '`')) else { return };
        let state = this.state.clone();
        let sels = selections(state.read(cx));
        if sels.iter().any(|s| s.range().is_empty()) {
            return;
        }
        let text = state.read(cx).text().to_string();
        let out = quotes::change_quotes(&text, &sels, ch, &this.language).or_else(|| surround(&text, &sels, ch));
        if let Some(out) = out {
            state.update(cx, |s, cx| apply(s, out, w, cx));
            cx.stop_propagation();
        }
    }))
    .capture_action(cx.listener(|this, _: &IndentInline, w, cx| {
        if !this.focused(w, cx) {
            return;
        }
        let state = this.state.clone();
        let (text, sels) = {
            let s = state.read(cx);
            (s.text().clone(), selections(s))
        };
        let to: Option<Vec<Sel>> = sels
            .iter()
            .map(|s| {
                let mut around = text.chars_at(s.head);
                let before = around.clone().reversed().next();
                s.range().is_empty().then(|| tab_out(before, around.next()).map(|w| Sel::caret(s.head + w))).flatten()
            })
            .collect();
        if let Some(list) = to {
            state.update(cx, |s, cx| set_selections(s, &list, cx));
            cx.stop_propagation();
        }
    }))
}

/// cmd-F12: the symbols of the active file in the quick list.
pub fn file_structure(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(view) = ws.active_editor(cx) else { return };
    let (doc, path, backend) = {
        let v = view.read(cx);
        (v.doc, v.path.clone(), v.backend.clone())
    };
    let call = backend.call(cx, move |host, w| async move { ide_host::ops::doc::doc_outline(&host, &w, doc).await });
    cx.spawn_in(window, async move |this, cx| {
        let Ok(items) = call.await else { return };
        this.update_in(cx, |this, window, cx| {
            fn walk(
                items: &[ide_core::OutlineItem],
                path: &std::path::Path,
                depth: usize,
                out: &mut Vec<(Item, &'static str)>,
            ) {
                for i in items {
                    let detail =
                        format!("{}{}", "  ".repeat(depth), i.detail.clone().unwrap_or_default()).trim_end().to_owned();
                    let item = Item {
                        label: i.name.clone(),
                        detail,
                        path: path.to_path_buf(),
                        pos: Some(i.selection_range.start),
                        find: None,
                        run: None,
                        pinned: false,
                    };
                    out.push((item, crate::deco_ui::symbol_icon(i.kind)));
                    walk(&i.children, path, depth + 1, out);
                }
            }
            let mut list = Vec::new();
            walk(&items, &path, 0, &mut list);
            this.quick().update(cx, |q, cx| q.structure(list, window, cx));
        })
        .ok();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn backspace_in_leading_spaces_goes_to_the_previous_stop() {
        let t = "a\n      x";
        let o = unindent_back(t, &[caret(8)], 4).unwrap();
        assert_eq!(run(t, &o), "a\n    x");
        assert_eq!(o.sels, [caret(6)]);
        let o = unindent_back("a\n    x", &[caret(6)], 4).unwrap();
        assert_eq!(run("a\n    x", &o), "a\nx");
        assert!(unindent_back("a\n x", &[caret(3)], 4).is_none());
        assert!(unindent_back("a  x", &[caret(4)], 4).is_none());
    }

    fn run(t: &str, out: &Out) -> String {
        splice(t, &out.edits)
    }
    fn caret(at: usize) -> Sel {
        Sel::caret(at)
    }

    #[test]
    fn smart_home_toggles_between_first_non_blank_and_column_zero() {
        let t = "a\n  bc\n   \nd";
        assert_eq!(smart_home(t, &[caret(6)], false), vec![caret(4)]);
        assert_eq!(smart_home(t, &[caret(4)], false), vec![caret(2)]);
        assert_eq!(smart_home(t, &[caret(2)], false), vec![caret(4)]);
        assert_eq!(smart_home(t, &[caret(8)], false), vec![caret(10)]);
        assert_eq!(smart_home(t, &[Sel { anchor: 6, head: 6 }], true), vec![Sel { anchor: 6, head: 4 }]);
    }

    #[test]
    fn duplicate_moves_caret_to_copy() {
        let o = duplicate("ab\ncd", &[caret(1)]);
        assert_eq!(run("ab\ncd", &o), "ab\nab\ncd");
        assert_eq!(o.sels, vec![caret(4)]);
    }

    #[test]
    fn duplicate_with_two_carets() {
        let t = "ab\ncd\nef";
        let o = duplicate(t, &[caret(1), caret(7)]);
        assert_eq!(run(t, &o), "ab\nab\ncd\nef\nef");
        assert_eq!(o.sels, vec![caret(4), caret(13)]);
    }

    #[test]
    fn duplicate_selection_selects_the_copy() {
        let o = duplicate("hello", &[Sel { anchor: 1, head: 3 }]);
        assert_eq!(run("hello", &o), "helello");
        assert_eq!(o.sels, vec![Sel { anchor: 3, head: 5 }]);
    }

    #[test]
    fn delete_line_puts_caret_on_the_next_line() {
        let t = "abc\nde\nxyz";
        let o = delete_lines(t, &[caret(2)]).unwrap();
        assert_eq!(run(t, &o), "de\nxyz");
        assert_eq!(o.sels, vec![caret(0)]);
    }

    #[test]
    fn delete_last_line_goes_up() {
        let t = "abc\nde";
        let o = delete_lines(t, &[caret(5)]).unwrap();
        assert_eq!(run(t, &o), "abc");
        assert_eq!(o.sels, vec![caret(3)]);
    }

    #[test]
    fn delete_two_carets_two_lines() {
        let t = "a\nb\nc\nd";
        let o = delete_lines(t, &[caret(0), caret(4)]).unwrap();
        assert_eq!(run(t, &o), "b\nd");
        assert_eq!(o.sels.len(), 2);
    }

    #[test]
    fn move_line_down_and_up() {
        let t = "a\nb\nc";
        let o = move_lines(t, &[caret(0)], false).unwrap();
        assert_eq!(run(t, &o), "b\na\nc");
        assert_eq!(o.sels, vec![caret(2)]);
        let o = move_lines(t, &[caret(4)], true).unwrap();
        assert_eq!(run(t, &o), "a\nc\nb");
        assert_eq!(o.sels, vec![caret(2)]);
        assert!(move_lines(t, &[caret(0)], true).is_none());
        assert!(move_lines(t, &[caret(4)], false).is_none());
    }

    #[test]
    fn move_two_separate_lines() {
        let t = "a\nb\nc\nd\ne";
        let o = move_lines(t, &[caret(0), caret(6)], false).unwrap();
        assert_eq!(run(t, &o), "b\na\nc\ne\nd");
    }

    #[test]
    fn move_statement_swaps_blocks() {
        let t = "fn a() {\n    x;\n}\nfn b() {\n    y;\n}";
        let o = move_statement(t, &[caret(1)], false).unwrap();
        assert_eq!(run(t, &o), "fn b() {\n    y;\n}\nfn a() {\n    x;\n}");
        assert_eq!(o.sels, vec![caret(t.len() - "fn a() {\n    x;\n}".len() + 1)]);
        let o = move_statement(t, &[caret(t.len() - 15)], true).unwrap();
        assert_eq!(run(t, &o), "fn b() {\n    y;\n}\nfn a() {\n    x;\n}");
    }

    #[test]
    fn move_statement_stops_at_block_end() {
        let t = "{\n    a;\n    b;\n}";
        assert!(move_statement(t, &[caret(11)], false).is_none());
        let o = move_statement(t, &[caret(7)], false).unwrap();
        assert_eq!(run(t, &o), "{\n    b;\n    a;\n}");
    }

    #[test]
    fn comment_and_uncomment_lines() {
        let t = "a\nb\nc";
        let o = toggle_line_comment(t, &[Sel { anchor: 0, head: 3 }], "//").unwrap();
        assert_eq!(run(t, &o), "//a\n//b\nc");
        let t2 = run(t, &o);
        let o2 = toggle_line_comment(&t2, &[Sel { anchor: 0, head: 8 }], "//").unwrap();
        assert_eq!(run(&t2, &o2), "a\nb\nc");
    }

    #[test]
    fn json_files_take_the_comments_of_json_with_comments_and_json_lines_none() {
        let t = "{\n  \"a\": 1\n}";
        let at = |name: &str, block| {
            let o = comment(t, &[Sel { anchor: 4, head: 10 }], comment_language("json", name.as_ref()), block)?;
            Some(run(t, &o))
        };
        assert_eq!(at("/p/tsconfig.json", false).unwrap(), "{\n//  \"a\": 1\n}");
        assert_eq!(at("/p/A.JSON", true).unwrap(), "{\n  /* \"a\": 1 */\n}");
        assert_eq!(at("/p/log.jsonl", false), None);
    }

    #[test]
    fn a_cfml_page_takes_the_line_token_only_in_its_script() {
        let page = "<cfset a = 1>\n<cfscript>\nb = 2;\n</cfscript>\n";
        let at = |text: &str| {
            let o = comment(page, &[caret(page.find(text).unwrap())], "cfml", false).unwrap();
            run(page, &o)
        };
        assert_eq!(at("b = 2"), page.replace("b = 2", "//b = 2"));
        assert_eq!(at("<cfset"), page.replace("<cfset a = 1>", "<!--- <cfset a = 1> --->"));
    }

    #[test]
    fn jsx_children_take_a_jsx_comment_and_code_the_line_token() {
        let jsx = "const v = (\n  <main>\n    <Button />\n  </main>\n);\nconst a = 1;";
        let at = jsx.find("<Button").unwrap();
        let o = comment(jsx, &[caret(at)], "typescriptreact", false).unwrap();
        let commented = run(jsx, &o);
        assert_eq!(commented, "const v = (\n  <main>\n    {/* <Button /> */}\n  </main>\n);\nconst a = 1;");
        let o = comment(&commented, &[caret(commented.find("{/*").unwrap())], "tsx", false).unwrap();
        assert_eq!(run(&commented, &o), jsx);
        let code = jsx.find("const a").unwrap();
        let o = comment(jsx, &[caret(code)], "typescriptreact", false).unwrap();
        assert!(run(jsx, &o).ends_with("//const a = 1;"));
    }

    #[test]
    fn jsx_code_and_children_are_commented_each_its_own_way() {
        // `¦` is a caret, two of them on one text the ends of a selection.
        let toggled = |text: &str, block: bool| {
            let at: Vec<usize> = text.match_indices('¦').enumerate().map(|(n, (i, m))| i - n * m.len()).collect();
            let plain = text.replace('¦', "");
            let sel = Sel { anchor: at[0], head: *at.last().unwrap() };
            let o = comment(&plain, &[sel], "typescriptreact", block).unwrap();
            let commented = run(&plain, &o);
            let again = if block { o.sels } else { vec![Sel::caret(line_end(&commented, sel.head))] };
            if block || sel.empty() {
                let undone = comment(&commented, &again, "typescriptreact", block).unwrap();
                assert_eq!(run(&commented, &undone), plain, "{text}");
            }
            commented
        };
        for (text, block, expected) in [
            ("const a = (\n  <Foo\n    ¦a={1}\n    b\n  />\n);", false, "//    a={1}\n"),
            ("const a = (\n  <Foo\n    ¦{...rest}\n  >\n    x\n  </Foo>\n);", false, "//    {...rest}\n"),
            ("const a = (\n  <Foo\n    a={\n      ¦value\n    }\n  />\n);", false, "//      value\n"),
            ("const a = <p>\n  <Foo\n    ¦a={1}\n  />\n</p>;", false, "//    a={1}\n"),
            ("const a = <p>\n  {\n    ¦value\n  }\n</p>;", false, "//    value\n"),
            ("const a = (\n  <Foo\n¦    a={1}\n    b={2}\n¦    c\n  />\n);", false, "//    a={1}\n//    b={2}\n    c"),
            ("const a = <p>\n  ¦<Foo a={1} />\n</p>;", false, "\n  {/* <Foo a={1} /> */}\n"),
            ("const a = <p>\n  ¦some text\n</p>;", false, "\n  {/* some text */}\n"),
            ("const a = <p>\n  ¦{value}\n</p>;", false, "\n  {/* {value} */}\n"),
            ("const a = <>\n  ¦<b/>\n</>;", false, "\n  {/* <b/> */}\n"),
            ("const a = <Foo ¦a={1}¦ b />;", true, "<Foo /* a={1} */ b />"),
            ("const a = (¦<b/>¦);", true, "(/* <b/> */)"),
            ("const a = <p>\n  {on && ¦<b/>¦}\n</p>;", true, "{on && /* <b/> */}"),
            ("const a = <p><i/>¦<b/>¦</p>;", true, "<i/>{/* <b/> */}</p>"),
            ("const a = <Foo icon={¦<b/>¦} />;", true, "icon={/* <b/> */}"),
        ] {
            let got = toggled(text, block);
            assert!(got.contains(expected), "{text}\n{got}");
        }

        let both = "const a = <p>\n  <Foo\n    a={1}\n  />\n  <b/>\n</p>;";
        let carets = [caret(both.find("a={1}").unwrap()), caret(both.find("<b/>").unwrap())];
        for sels in [carets, [carets[1], carets[0]]] {
            let o = comment(both, &sels, "typescriptreact", false).unwrap();
            let commented = run(both, &o);
            assert_eq!(commented, "const a = <p>\n  <Foo\n    /* a={1} */\n  />\n  {/* <b/> */}\n</p>;");
            let undone = comment(&commented, &o.sels, "typescriptreact", false).unwrap();
            assert_eq!(run(&commented, &undone), both);
        }
    }

    #[test]
    fn comment_caret_moves_down() {
        let t = "  ab\ncd";
        let o = toggle_line_comment(t, &[caret(3)], "//").unwrap();
        assert_eq!(run(t, &o), "//  ab\ncd");
        assert_eq!(o.sels, vec![caret(9)]);
    }

    #[test]
    fn comment_two_carets() {
        let t = "a\nb\nc\nd";
        let o = toggle_line_comment(t, &[caret(0), caret(4)], "#").unwrap();
        assert_eq!(run(t, &o), "#a\nb\n#c\nd");
    }

    #[test]
    fn block_comment_wraps_and_unwraps() {
        let t = "x = a + b";
        let o = toggle_block_comment(t, &[Sel { anchor: 4, head: 9 }], "/*", "*/").unwrap();
        assert_eq!(run(t, &o), "x = /* a + b */");
        assert_eq!(o.sels, vec![Sel { anchor: 7, head: 12 }]);
        let t2 = run(t, &o);
        let o = toggle_block_comment(&t2, &[Sel { anchor: 4, head: t2.len() }], "/*", "*/").unwrap();
        assert_eq!(run(&t2, &o), t);
    }

    #[test]
    fn surround_wraps_and_keeps_the_selection() {
        let o = surround("a bc d", &[Sel { anchor: 2, head: 4 }], '(').unwrap();
        assert_eq!(run("a bc d", &o), "a (bc) d");
        assert_eq!(o.sels, vec![Sel { anchor: 3, head: 5 }]);
        assert!(surround("abc", &[caret(1)], '(').is_none());
        assert!(surround("abc", &[Sel { anchor: 0, head: 2 }], 'x').is_none());
        let two = surround("ab cd", &[Sel { anchor: 3, head: 5 }, Sel { anchor: 0, head: 2 }], '[').unwrap();
        assert_eq!(run("ab cd", &two), "[ab] [cd]");
        assert_eq!(two.sels, vec![Sel { anchor: 6, head: 8 }, Sel { anchor: 1, head: 3 }]);
    }

    #[test]
    fn tab_steps_over_an_empty_pair() {
        assert_eq!(tab_out(Some('('), Some(')')), Some(1));
        assert_eq!(tab_out(Some('a'), Some(')')), None);
        assert_eq!(tab_out(Some('('), None), None);
    }

    #[test]
    fn occurrences() {
        let t = "foo bar foo barfoo foo";
        assert_eq!(next_occurrence(t, caret(1), &[], 0), Some((0..3, true)));
        assert_eq!(
            next_occurrence(t, Sel { anchor: 0, head: 3 }, std::slice::from_ref(&(0..3)), 3),
            Some((8..11, false))
        );
        assert_eq!(
            next_occurrence(t, Sel { anchor: 19, head: 22 }, std::slice::from_ref(&(19..22)), 22),
            Some((0..3, false))
        );
        assert_eq!(all_occurrences(t, caret(1)), vec![0..3, 8..11, 19..22]);
        assert_eq!(all_occurrences(t, Sel { anchor: 0, head: 3 }).len(), 3);
        assert_eq!(line_end_carets("ab\ncde\nf", Sel { anchor: 0, head: 5 }), vec![2, 6]);
    }

    #[test]
    fn join_lines_strips_the_next_indent_and_keeps_one_space() {
        let t = "a  \n    b\nc";
        let o = join_lines(t, &[caret(1)], "").unwrap();
        assert_eq!(run(t, &o), "a b\nc");
        assert_eq!(o.sels, [caret(1)]);
        let o = join_lines(t, &[Sel { anchor: 0, head: 11 }], "").unwrap();
        assert_eq!(run(t, &o), "a b c");
        assert_eq!(run("f(\n  x\n)", &join_lines("f(\n  x\n)", &[Sel { anchor: 0, head: 8 }], "").unwrap()), "f(x)");
        assert!(join_lines("last", &[caret(2)], "").is_none());
    }

    #[test]
    fn toggle_case_goes_lower_when_any_upper_else_upper() {
        let o = toggle_case("ab cd", &[caret(1)]).unwrap();
        assert_eq!(run("ab cd", &o), "AB cd");
        assert_eq!(o.sels, [Sel { anchor: 0, head: 2 }]);
        let o = toggle_case("AB cd", &[Sel { anchor: 0, head: 5 }]).unwrap();
        assert_eq!(run("AB cd", &o), "ab cd");
        assert!(toggle_case("a  b", &[caret(2)]).is_none());
    }

    #[test]
    fn start_new_line_keeps_the_line_indent_from_any_column() {
        let same = |at: usize| {
            "  ab\ncd"[..at].rsplit('\n').next().map(|l| l[..l.len() - l.trim_start().len()].to_owned()).unwrap()
        };
        let o = start_new_line("  ab\ncd", &[caret(3)], &same);
        assert_eq!(run("  ab\ncd", &o), "  ab\n  \ncd");
        assert_eq!(o.sels, [caret(7)]);
        let deeper = |_: usize| "    ".to_owned();
        let o = start_new_line("if (x) {", &[caret(2)], &deeper);
        assert_eq!(run("if (x) {", &o), "if (x) {\n    ");
        assert_eq!(o.sels, [caret(13)]);
    }

    #[test]
    fn copy_line_and_line_paste() {
        assert_eq!(copy_lines("ab\ncd", &[caret(4)]).as_deref(), Some("cd\n"));
        assert_eq!(copy_lines("ab\ncd\n", &[caret(0), caret(1), caret(4)]).as_deref(), Some("ab\ncd\n"));
        assert!(copy_lines("ab", &[Sel { anchor: 0, head: 1 }]).is_none());
        let o = paste_above("ab\ncd", &[caret(4)], "x\n");
        assert_eq!(run("ab\ncd", &o), "ab\nx\ncd");
        assert_eq!(o.sels, [caret(6)]);
    }

    #[test]
    fn pasted_block_takes_the_caret_line_indent() {
        let indent = crate::indent::Indent { tab_size: 4, insert_spaces: true, indent_size: None };
        let t = "fn f() {\n    \n}";
        let o = reindent_paste(t, &caret(13), "      if x {\n          y\n      }", &indent).unwrap();
        assert_eq!(run(t, &o), "fn f() {\n    if x {\n        y\n    }\n}");
        let o = reindent_paste(t, &caret(13), "if x {\n        y\n    }", &indent).unwrap();
        assert_eq!(run(t, &o), "fn f() {\n    if x {\n            y\n        }\n}");
        assert_eq!(indent_pasted("a\n    b\n    c", 0, false, 4, 4), "a\nb\nc");
        assert_eq!(indent_pasted("    a\n      b", 2, false, 4, 4), "a\n    b");
        assert!(reindent_paste(t, &caret(13), "one line", &indent).is_none());
    }

    #[test]
    fn clipboard_history_dedupes_caps_and_tracks_the_latest_line_copy() {
        let mut h = ClipHistory::default();
        h.record("a".into(), false);
        h.record("b\n".into(), true);
        h.record("a".into(), false);
        h.record(String::new(), false);
        assert_eq!(h.0.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["a", "b\n"]);
        assert!(!h.linewise("a"));
        h.record("b\n".into(), true);
        assert!(h.linewise("b\n"));
        for i in 0..40 {
            h.record(format!("x{i}"), false);
        }
        assert_eq!(h.0.len(), MAX_CLIPS);
        assert_eq!(clip_label("\n  first  \nsecond"), "first  (3 lines)");
    }

    #[test]
    fn join_keeps_a_selection_end_that_was_inside_the_removed_indent() {
        let t = "a\n    b";
        let o = join_lines(t, &[Sel { anchor: 0, head: 4 }], "").unwrap();
        assert_eq!(run(t, &o), "a b");
        assert_eq!(o.sels, [Sel { anchor: 0, head: 1 }]);
    }

    #[test]
    fn history_paste_puts_the_caret_after_the_text() {
        let indent = crate::indent::Indent { tab_size: 4, insert_spaces: true, indent_size: None };
        let plan = |t: &str, sels: &[Sel]| plan_paste(t, sels, "XY", false, "above", false, &indent, true).unwrap();
        let o = plan("ab", &[caret(1)]);
        assert_eq!((run("ab", &o), o.sels), ("aXYb".to_owned(), vec![caret(3)]));
        let o = plan("ab cd", &[Sel { anchor: 0, head: 2 }, caret(5)]);
        assert_eq!((run("ab cd", &o), o.sels), ("XY cdXY".to_owned(), vec![caret(2), caret(7)]));
        assert!(plan_paste("ab", &[caret(1)], "XY", false, "above", false, &indent, false).is_none());
    }

    #[test]
    fn line_paste_follows_the_mode() {
        let t = "ab\ncd";
        let o = line_paste(t, &[caret(4)], "x\n", "above").unwrap();
        assert_eq!((run(t, &o), o.sels), ("ab\nx\ncd".to_owned(), vec![caret(6)]));
        let o = line_paste(t, &[caret(4)], "x\n", "caret").unwrap();
        assert_eq!((run(t, &o), o.sels), ("ab\ncx\nd".to_owned(), vec![caret(6)]));
        let o = line_paste(t, &[caret(4)], "x\n", "trim").unwrap();
        assert_eq!((run(t, &o), o.sels), ("ab\ncxd".to_owned(), vec![caret(5)]));
        let o = line_paste(t, &[caret(3)], "x\n", "trim").unwrap();
        assert_eq!(run(t, &o), "ab\nx\ncd");
        assert!(line_paste(t, &[caret(1), caret(4)], "x\n", "caret").is_none());
    }

    #[test]
    fn copied_lines_are_selected_and_selections_join_in_document_order() {
        assert_eq!(
            copied_selection("ab\ncd", &[caret(1), caret(4)]),
            [Sel { anchor: 0, head: 3 }, Sel { anchor: 3, head: 5 }]
        );
        let t = "one two three";
        let sels = [Sel { anchor: 8, head: 13 }, Sel { anchor: 0, head: 3 }];
        assert_eq!(selected_text(t, &sels), "one\nthree");
    }

    #[test]
    fn paste_on_an_empty_line_starts_at_the_indent_above() {
        let indent = crate::indent::Indent { tab_size: 4, insert_spaces: true, indent_size: None };
        let t = "fn f() {\n    a;\n\n}";
        let o = reindent_paste(t, &caret(16), "if x {\n    y\n}", &indent).unwrap();
        assert_eq!(run(t, &o), "fn f() {\n    a;\n    if x {\n        y\n    }\n}");
        let o = reindent_paste("a\n\nb", &caret(2), "p\n  q", &indent).unwrap();
        assert_eq!(run("a\n\nb", &o), "a\np\nq\nb");
    }

    #[test]
    fn a_line_paste_takes_the_indent_of_the_caret_line() {
        let indent = crate::indent::Indent { tab_size: 4, insert_spaces: true, indent_size: None };
        let t = "fn f() {\n    a;\n}";
        let o = plan_paste(t, &[caret(13)], "if x {\n    y\n}\n", true, "above", true, &indent, false).unwrap();
        assert_eq!(run(t, &o), "fn f() {\n    if x {\n        y\n    }\n    a;\n}");
        assert_eq!(o.sels[0].head, 13 + "    if x {\n        y\n    }\n".len());
        let o = plan_paste(t, &[caret(13)], "if x {\n    y\n}\n", true, "above", false, &indent, false).unwrap();
        assert_eq!(run(t, &o), "fn f() {\nif x {\n    y\n}\n    a;\n}");
    }

    #[test]
    fn a_line_paste_before_a_closer_takes_the_indent_above() {
        let indent = crate::indent::Indent { tab_size: 4, insert_spaces: true, indent_size: None };
        let t = "fn f() {\n    a;\n}";
        let o = plan_paste(t, &[caret(16)], "if x {\n    y\n}\n", true, "above", true, &indent, false).unwrap();
        assert_eq!(run(t, &o), "fn f() {\n    a;\n    if x {\n        y\n    }\n}");
    }

    #[test]
    fn paste_at_column_zero_before_text_takes_the_indent_of_that_line() {
        let indent = crate::indent::Indent { tab_size: 4, insert_spaces: true, indent_size: None };
        let t = "fn f() {\n    a;\n}";
        let o = reindent_paste(t, &caret(9), "if x {\n    y\n}\n", &indent).unwrap();
        assert_eq!(run(t, &o), "fn f() {\n    if x {\n        y\n    }\n    a;\n}");
        let o = reindent_paste(t, &caret(0), "p\n  q\n", &indent).unwrap();
        assert_eq!(run(t, &o), "p\nq\nfn f() {\n    a;\n}");
    }

    #[test]
    fn reindent_fallback_needs_a_blank_line_and_keeps_leading_newlines_out_of_the_trim() {
        let indent = crate::indent::Indent { tab_size: 4, insert_spaces: true, indent_size: None };
        let t = "    a;\nb\n";
        let o = reindent_paste(t, &caret(7), "p\n  q", &indent).unwrap();
        assert_eq!(run(t, &o), "    a;\np\nqb\n");
        let t = "    a;\n\n";
        let o = reindent_paste(t, &caret(7), "\nfoo\n  bar", &indent).unwrap();
        assert_eq!(run(t, &o), "    a;\n    \n    foo\n      bar\n");
    }
}
