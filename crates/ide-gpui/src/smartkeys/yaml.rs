//! Smart keys in YAML: the `- ` of a list item that comes and goes with the item, Move Statement for a key or an
//! item with everything nested in it, `server.ssl.enabled` pasted as nested keys, and the nesting of a pasted block.

use super::Change;
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// `key: value` of a block mapping.
    Pair,
    /// `- value` of a block sequence.
    Item,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Empty,
    /// Only an anchor or a tag, which wait for their value.
    Props,
    Plain,
    Quoted,
    Flow,
    /// A quote or bracket that isn't closed.
    Open,
    /// `|` or `>`; `keep` with a `+`, which makes the blank lines below part of the value.
    Block {
        keep: bool,
    },
    Nested,
}

#[derive(Clone, Debug)]
struct Node {
    kind: Kind,
    /// The key or the `-`.
    start: usize,
    col: usize,
    parent: Option<usize>,
    doc: usize,
    key: Range<usize>,
    colon: usize,
    /// The scalar or flow value with its anchor and tag.
    value: Range<usize>,
    shape: Shape,
    /// The end of its last text, that of nested entries included; comments are not.
    end: usize,
}

/// The entries of a YAML text in order. Text it can't place (a template tag, a conflict marker, an explicit `? key`)
/// is a barrier: entries on both sides of one are no neighbours.
#[derive(Default)]
struct Outline {
    nodes: Vec<Node>,
    barriers: Vec<usize>,
    docs: Vec<usize>,
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

fn blank(text: &str) -> bool {
    text.trim().is_empty()
}

fn skip_blanks(text: &str, at: usize) -> usize {
    at + text[at..].len() - text[at..].trim_start_matches([' ', '\t']).len()
}

/// Whether a comment or the end of the line is at `at`, which follows a blank.
fn ends(text: &str, at: usize) -> bool {
    text[at..].is_empty() || text[at..].starts_with(['#', '\n', '\r'])
}

/// The marker `c` with a blank or the end of the line behind it.
fn marker(text: &str, at: usize, c: char) -> bool {
    text[at..].starts_with(c) && (text.len() == at + 1 || text[at + 1..].starts_with([' ', '\t', '\n', '\r']))
}

/// The end of the quoted scalar at `at`.
fn quoted(text: &str, at: usize) -> Option<usize> {
    let quote = text.as_bytes()[at];
    let bytes = text.as_bytes();
    let mut i = at + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quote == b'"' => i += 1,
            b if b == quote && quote == b'\'' && bytes.get(i + 1) == Some(&b'\'') => i += 1,
            b if b == quote => return Some(i + 1),
            _ => {}
        }
        i += 1;
    }
    None
}

/// The end of the flow collection at `at`.
fn flow(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let (mut i, mut depth) = (at, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'[' | b'{' => depth += 1,
            b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            b'"' | b'\'' if !bytes[i - 1].is_ascii_alphanumeric() => i = quoted(text, i)? - 1,
            b'#' if bytes[i - 1].is_ascii_whitespace() => i = line_end(text, i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// The anchors and tags at `at` skipped.
fn after_props(text: &str, mut at: usize) -> usize {
    while text[at..].starts_with(['&', '!']) {
        let end = at + text[at..].find(char::is_whitespace).unwrap_or(text.len() - at);
        at = skip_blanks(text, end);
    }
    at
}

/// The end of the plain scalar at `at` on its line, without a comment.
fn plain_end(text: &str, at: usize) -> usize {
    let line = &text[at..line_end(text, at)];
    let end = [" #", "\t#"].iter().filter_map(|c| line.find(c)).min().unwrap_or(line.len());
    at + line[..end].trim_end().len()
}

/// The key at `at` and where its `:` is.
fn key_at(text: &str, at: usize) -> Option<(Range<usize>, usize)> {
    let from = after_props(text, at);
    let end = line_end(text, from);
    let colon_ends = |i: usize| marker(text, i, ':');
    match text[from..end].chars().next()? {
        '"' | '\'' => {
            let close = quoted(text, from).filter(|&c| c <= end)?;
            let colon = skip_blanks(text, close);
            (colon < end && colon_ends(colon)).then_some((from..close, colon))
        }
        '[' | '{' | '|' | '>' | '%' | '@' | '`' | '#' | ',' | ']' | '}' => None,
        _ => {
            let limit = plain_end(text, from);
            let colon = text[from..limit].match_indices(':').map(|(i, _)| from + i).find(|&i| colon_ends(i))?;
            let key = from..from + text[from..colon].trim_end().len();
            (!key.is_empty()).then_some((key, colon))
        }
    }
}

impl Outline {
    fn new(text: &str) -> Self {
        let mut out = Outline::default();
        let mut stack: Vec<usize> = Vec::new();
        let mut at = 0;
        while at < text.len() {
            let start = at;
            let pos = skip_blanks(text, start);
            at = line_end(text, pos) + 1;
            if ends(text, pos) {
                continue;
            }
            if pos == start
                && (text[pos..].starts_with("---") || text[pos..].starts_with("..."))
                && (text[pos + 3..].is_empty() || text[pos + 3..].starts_with(char::is_whitespace))
            {
                out.docs.push(pos);
                stack.clear();
                continue;
            }
            at = out.line(text, start, pos, &mut stack).max(at.min(text.len()));
            // `line` stops inside the last line of a value it read; the rest of that line has nothing to read.
            if at > 0 && at < text.len() && !text[..at].ends_with('\n') {
                at = line_end(text, at) + 1;
            }
        }
        out
    }

    /// Reads the line with text at `pos`; where reading goes on.
    fn line(&mut self, text: &str, start: usize, mut pos: usize, stack: &mut Vec<usize>) -> usize {
        let mut item = false;
        loop {
            let col = pos - start;
            if marker(text, pos, '-') {
                self.open(Kind::Item, pos, col, pos..pos, pos, stack);
                (pos, item) = (skip_blanks(text, pos + 1), true);
                if ends(text, pos) {
                    return line_end(text, pos);
                }
                continue;
            }
            if let Some((key, colon)) = key_at(text, pos) {
                self.open(Kind::Pair, pos, col, key, colon, stack);
                let value = skip_blanks(text, colon + 1);
                if ends(text, value) {
                    return line_end(text, value);
                }
                return self.value(text, value, stack);
            }
            if item {
                return self.value(text, pos, stack);
            }
            // Text that starts a line: a value below its key, or the next line of a plain one.
            let explicit = marker(text, pos, '?') || marker(text, pos, ':');
            let open = stack.last().copied().filter(|&n| self.nodes[n].col < col && !explicit);
            match open.map(|n| self.nodes[n].shape) {
                Some(Shape::Empty | Shape::Props) => return self.value(text, pos, stack),
                Some(Shape::Plain) => {
                    let end = plain_end(text, pos);
                    self.nodes[stack[stack.len() - 1]].value.end = end;
                    self.reach(end, stack);
                    return end;
                }
                _ => {
                    self.barriers.push(pos);
                    while stack.last().is_some_and(|&n| self.nodes[n].col >= col) {
                        stack.pop();
                    }
                    return line_end(text, pos);
                }
            }
        }
    }

    fn open(&mut self, kind: Kind, start: usize, col: usize, key: Range<usize>, colon: usize, stack: &mut Vec<usize>) {
        while let Some(&top) = stack.last() {
            let node = &self.nodes[top];
            // Items may stand at the column of the key that holds them.
            if node.col < col || node.col == col && kind == Kind::Item && node.kind == Kind::Pair {
                break;
            }
            stack.pop();
        }
        let parent = stack.last().copied();
        if let Some(parent) = parent {
            self.nodes[parent].shape = Shape::Nested;
        }
        let end = colon + 1;
        let doc = self.docs.len();
        self.nodes.push(Node { kind, start, col, parent, doc, key, colon, value: end..end, shape: Shape::Empty, end });
        stack.push(self.nodes.len() - 1);
        self.reach(end, stack);
    }

    fn reach(&mut self, end: usize, stack: &[usize]) {
        for &n in stack {
            self.nodes[n].end = self.nodes[n].end.max(end);
        }
    }

    /// Reads the value at `at` for the innermost open entry.
    fn value(&mut self, text: &str, at: usize, stack: &[usize]) -> usize {
        let node = stack[stack.len() - 1];
        let from = after_props(text, at);
        let line = line_end(text, at);
        let (shape, end) = match text[from..].chars().next() {
            _ if from >= line || ends(text, from) => (Shape::Props, at + text[at..from.min(line)].trim_end().len()),
            Some('|' | '>') => {
                let header = plain_end(text, from);
                let keep = text[from..header].contains('+');
                let (mut end, mut next) = (header, line + 1);
                while next < text.len() {
                    let (pos, last) = (skip_blanks(text, next), line_end(text, next));
                    if !blank(&text[next..last]) {
                        if pos - next <= self.nodes[node].col {
                            break;
                        }
                        end = next + text[next..last].trim_end().len();
                    }
                    next = last + 1;
                }
                (Shape::Block { keep }, end)
            }
            Some('"' | '\'') => quoted(text, from).map_or((Shape::Open, line), |e| (Shape::Quoted, e)),
            Some('[' | '{') => flow(text, from).map_or((Shape::Open, line), |e| (Shape::Flow, e)),
            _ => (Shape::Plain, plain_end(text, from)),
        };
        self.nodes[node].value = at..end;
        self.nodes[node].shape = shape;
        self.reach(end, stack);
        end
    }

    /// The last entry that starts on the line of `at`, which is the innermost there.
    fn on_line(&self, text: &str, at: usize) -> Option<usize> {
        let line = line_start(text, at)..=line_end(text, at);
        self.nodes.iter().rposition(|n| line.contains(&n.start))
    }

    fn ancestors(&self, node: Option<usize>) -> impl Iterator<Item = usize> {
        std::iter::successors(node, |&n| self.nodes[n].parent)
    }

    /// The entries of the mapping or sequence `node` is in.
    fn siblings(&self, node: usize) -> impl DoubleEndedIterator<Item = usize> {
        let own = &self.nodes[node];
        (0..self.nodes.len())
            .filter(move |&n| (self.nodes[n].parent, self.nodes[n].doc) == (own.parent, own.doc))
            .filter(move |&n| (self.nodes[n].kind, self.nodes[n].col) == (own.kind, own.col))
    }

    fn sibling(&self, node: usize, up: bool) -> Option<usize> {
        let other =
            if up { self.siblings(node).rfind(|&n| n < node) } else { self.siblings(node).find(|&n| n > node) }?;
        let (a, b) = (self.nodes[node.min(other)].start, self.nodes[node.max(other)].start);
        (!self.barriers.iter().any(|p| (a..b).contains(p))).then_some(other)
    }

    /// Whether `node` ends with a `|+` or `>+` scalar, whose value includes the blank lines after it.
    fn keeps_blank_lines(&self, node: usize) -> bool {
        let end = self.nodes[node].end;
        self.nodes[node..].iter().any(|n| n.end == end && n.shape == Shape::Block { keep: true })
    }
}

/// Big files are read again on every key; leave them alone.
fn outline(text: &str) -> Option<Outline> {
    (text.len() <= 1 << 20).then(|| Outline::new(text))
}

/// The entry of the empty item the caret is in, after the space that follows its marker.
fn empty_item(text: &str, outline: &Outline, caret: usize) -> Option<usize> {
    let node = outline.on_line(text, caret)?;
    let Node { kind, start, shape, .. } = outline.nodes[node];
    let alone = kind == Kind::Item && shape == Shape::Empty && caret > start + 1;
    (alone && blank(&text[start + 1..caret]) && blank(&text[caret..line_end(text, caret)])).then_some(node)
}

/// Enter in a list: `- web|` starts a new item below; on an empty item the marker goes, and the caret moves back to
/// the level of what holds the list.
pub fn enter(text: &str, caret: usize) -> Option<Change> {
    let (start, end) = (line_start(text, caret), line_end(text, caret));
    if !text[start..caret].contains('-') || !blank(&text[caret..end]) {
        return None;
    }
    let outline = outline(text)?;
    if let Some(item) = empty_item(text, &outline, caret) {
        let dash = outline.nodes[item].start;
        if !blank(&text[start..dash]) {
            return Some(Change { edits: vec![(dash..end, String::new())], caret: dash });
        }
        // A sequence at the root holds its own level.
        let owner = outline.nodes[item].parent.unwrap_or(item);
        let indent = " ".repeat(outline.nodes[owner].col);
        return Some(Change { caret: start + indent.len(), edits: vec![(start..end, indent)] });
    }
    let node = &outline.nodes[outline.on_line(text, caret)?];
    // An item that holds a mapping or a block scalar goes on instead.
    let complete = matches!(node.shape, Shape::Plain | Shape::Quoted | Shape::Flow);
    if node.kind != Kind::Item || !complete || node.end > caret || node.value.start > end {
        return None;
    }
    let after = text[node.end..caret].trim_start();
    if node.end < start || !(after.is_empty() || after.starts_with('#')) {
        return None;
    }
    let marker = format!("\n{}{}", " ".repeat(node.col), &text[node.start..node.value.start]);
    Some(Change { caret: caret + marker.len(), edits: vec![(caret..end, marker)] })
}

/// `- |` on Backspace: the marker goes with its space, the indentation stays.
pub fn backspace(text: &str, caret: usize) -> Option<Change> {
    if !text[line_start(text, caret)..caret].trim_end().ends_with('-') {
        return None;
    }
    let outline = outline(text)?;
    let dash = outline.nodes[empty_item(text, &outline, caret)?].start;
    Some(Change { edits: vec![(dash..caret, String::new())], caret: dash })
}

/// A comment that programs read at the top of the file; it is not about the entry below it.
static DIRECTIVE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#(!|cloud-config|\s*(yaml-language-server:|\$schema:|yamllint\s))").unwrap());

/// The line that ends the text of `node`.
fn content_end(text: &str, outline: &Outline, node: usize) -> usize {
    let mut end = line_end(text, outline.nodes[node].end);
    if outline.keeps_blank_lines(node) {
        while end < text.len() {
            let next = line_end(text, end + 1);
            // The last line of the file is no blank line, only its end.
            if next >= text.len() || !blank(&text[end..next]) {
                break;
            }
            end = next;
        }
    }
    end
}

/// What moves with `node`: its text, the comments nested in it and those above that go with it.
fn entry(text: &str, outline: &Outline, node: usize) -> Range<usize> {
    let Node { start, col, .. } = outline.nodes[node];
    let mut end = content_end(text, outline, node);
    // Comments indented deeper than the entry are still inside it.
    let mut next = end + 1;
    while next < text.len() {
        let last = line_end(text, next);
        let pos = skip_blanks(text, next);
        if pos < last {
            if pos - next <= col || !text[pos..].starts_with('#') {
                break;
            }
            end = last;
        }
        next = last + 1;
    }
    let above = outline.sibling(node, true).map_or(0, |s| content_end(text, outline, s) + 1);
    let mut from = start;
    let mut line = start - col;
    let mut prefix = &text[line..start];
    while line > above && blank(prefix) {
        line = line_start(text, line - 1);
        let own = &text[line..line_end(text, line)];
        // The comment can share its line with the dash of the item the entry is in.
        let Some(lead) = own.get(..col).filter(|p| p.chars().all(|c| matches!(c, ' ' | '-'))) else { break };
        if !own[col..].starts_with('#') || DIRECTIVE.is_match(own) {
            break;
        }
        (prefix, from) = (lead, line + col);
    }
    from..end
}

/// Move Statement: swaps the key or item around the caret with its neighbour in the same mapping or sequence. The
/// first and the last one stay: past its parent's line or its next key an entry breaks the document.
pub fn move_entry(text: &str, caret: usize, up: bool) -> Option<Change> {
    let outline = Outline::new(text);
    let first = skip_blanks(text, line_start(text, caret));
    // On the line of a dash the whole item moves, on a line inside an entry the innermost one.
    let starts = outline.nodes.iter().position(|n| n.start == first);
    let node = starts.or_else(|| outline.nodes.iter().rposition(|n| n.start <= caret && caret <= n.end))?;
    let other = outline.sibling(node, up)?;
    let (moved, other) = (entry(text, &outline, node), entry(text, &outline, other));
    let (first, second) = if up { (&other, &moved) } else { (&moved, &other) };
    if first.end > second.start {
        return None;
    }
    let between = &text[first.end..second.start];
    let start = if up { first.start } else { first.start + second.len() + between.len() };
    let swapped = format!("{}{between}{}", &text[second.clone()], &text[first.clone()]);
    let caret = (start + caret).checked_sub(moved.start)?;
    Some(Change { edits: vec![(first.start..second.end, swapped)], caret })
}

/// `server.ssl.enabled`, optionally with the colon. Not `app.kubernetes.io/name`, one key, or `10.0.0.1`.
static KEY_SEQUENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}_$][\p{L}\p{N}_$-]*(?:\.[\p{L}\p{N}_$][\p{L}\p{N}_$-]*)+:?\s*$").unwrap());

/// Where keys pasted at the caret go: beside an entry of a mapping, or under a key without a value.
enum Target {
    Beside(usize),
    Under,
}

fn paste_target(text: &str, outline: &Outline, caret: usize) -> Option<Target> {
    let start = line_start(text, caret);
    let col = caret - start;
    if !blank(&text[caret..line_end(text, caret)]) {
        let pair = outline.nodes.iter().rposition(|n| n.start == caret && n.kind == Kind::Pair)?;
        return Some(Target::Beside(pair));
    }
    if !blank(&text[start..caret]) {
        return None;
    }
    let inside = |n: &Node| {
        n.shape != Shape::Empty && n.value.start < caret && caret < n.value.end && !blank(&text[caret..n.value.end])
    };
    if outline.nodes.iter().any(inside) {
        return None;
    }
    let doc = outline.docs.iter().filter(|&&d| d < caret).count();
    let here = |n: &usize| outline.nodes[*n].doc == doc;
    let before = outline.nodes.iter().rposition(|n| n.start < caret).filter(here);
    let after = outline.nodes.iter().position(|n| n.start >= caret).filter(here);
    let beside =
        |side| outline.ancestors(side).find(|&n| outline.nodes[n].kind == Kind::Pair && outline.nodes[n].col == col);
    if let Some(pair) = beside(before).or_else(|| beside(after)) {
        return Some(Target::Beside(pair));
    }
    let pair = outline.ancestors(before).find(|&n| outline.nodes[n].kind == Kind::Pair)?;
    let Node { shape, col: own, .. } = outline.nodes[pair];
    (shape == Shape::Empty && own < col).then_some(Target::Under)
}

/// Pasting `server.ssl.enabled` where a key goes adds nested keys, reusing those already there, as in IDEA.
/// The caret goes after the last key.
pub fn paste_keys(text: &str, caret: usize, pasted: &str, unit: usize) -> Option<Change> {
    if !KEY_SEQUENCE.is_match(pasted) {
        return None;
    }
    let keys: Vec<&str> = pasted.trim().trim_end_matches(':').split('.').collect();
    let outline = Outline::new(text);
    let nodes = &outline.nodes;
    let insert = |names: &[&str], indent: usize, range: Range<usize>, prefix: &str, suffix: &str| {
        let line =
            |(i, name): (usize, &&str)| format!("{}{name}:", " ".repeat(if i == 0 { 0 } else { indent + i * unit }));
        let lines = names.iter().enumerate().map(line).collect::<Vec<_>>().join("\n");
        let caret = range.start + prefix.len() + lines.len();
        Some(Change { edits: vec![(range, format!("{prefix}{lines}{suffix}"))], caret })
    };
    let insert_after = |names: &[&str], indent: usize, pair: usize| {
        if outline.keeps_blank_lines(pair) {
            return None;
        }
        let end = line_end(text, nodes[pair].end);
        insert(names, indent, end..end, &format!("\n{}", " ".repeat(indent)), "")
    };
    let mut mapping = match paste_target(text, &outline, caret)? {
        Target::Beside(pair) => Some(pair),
        Target::Under => None,
    };
    let mut i = 0;
    while let Some(first) = mapping {
        let pairs: Vec<usize> = outline.siblings(first).collect();
        let name = |p: usize| text[nodes[p].key.clone()].trim_matches(['"', '\'']);
        // A file may have some of the keys joined with dots already: the longest match wins.
        let found = (i + 1..=keys.len()).rev().find_map(|next| {
            let key = keys[i..next].join(".");
            pairs.iter().find(|&&p| name(p) == key).map(|&p| (next, p))
        });
        let Some((next, pair)) = found else {
            let inside = |&&p: &&usize| {
                let n = &nodes[p];
                n.start < caret && caret < n.end && !blank(&text[caret..n.end])
            };
            // On a blank line among the lines of a value, the keys go after that value.
            let after = if i > 0 { pairs.last() } else { pairs.iter().find(inside) };
            match after {
                Some(&after) => return insert_after(&keys[i..], nodes[first].col, after),
                None => break,
            }
        };
        if next == keys.len() {
            return Some(Change { edits: Vec::new(), caret: nodes[pair].colon + 1 });
        }
        if nodes[pair].shape == Shape::Empty {
            return insert_after(&keys[next..], nodes[pair].col + unit, pair);
        }
        let child = nodes.iter().position(|n| n.parent == Some(pair)).filter(|&c| nodes[c].kind == Kind::Pair)?;
        (mapping, i) = (Some(child), next);
    }
    let col = caret - line_start(text, caret);
    let end = line_end(text, caret);
    if blank(&text[caret..end]) {
        insert(&keys, col, caret..end, "", "")
    } else {
        insert(&keys, col, caret..caret, "", &format!("\n{}", " ".repeat(col)))
    }
}

/// A line's `- ` markers, its key, and what the key opens: a block scalar's header, or nothing beside it.
static KEY_LINE: LazyLock<Regex> = LazyLock::new(|| {
    let key = r#"(?:"(?:[^"\\]|\\.)*"|'(?:[^']|'')*'|[^#\s](?:[^\s:#]|:\S|\S#|\s+[^\s#:])*?)"#;
    let opens = r"(?P<opens>(?:\s+[&!]\S*)*(?:\s+(?P<scalar>[|>][-+\d]{0,2}))?)(?:\s+#.*|\s*)$";
    Regex::new(&format!(r"^(?P<markers>(?:- +)*){key}\s*:(?:{opens}|\s)")).unwrap()
});

/// The column a block was copied from when its first line `first` came without its indentation and holds a script
/// (`run: |`) or starts a list item with more keys; `rest` are the lines with text after it and their columns.
/// `None` leaves other blocks to the common rule.
fn block_column(first: &str, rest: &[(usize, &str)], unit: usize) -> Option<usize> {
    let line = KEY_LINE.captures(first)?;
    let markers = line.name("markers").map_or(0, |m| m.len());
    let (own, below) = *rest.first()?;
    let base = rest.iter().map(|l| l.0).min()?;
    let starts = |line: &str, dash: bool| {
        let t = line.trim_start();
        t.starts_with('#') || t.starts_with("- ") || dash && t.trim_end() == "-"
    };
    if line.name("scalar").is_some() {
        if own == base {
            return Some(base.saturating_sub(unit + markers));
        }
        // Below the script: the next item, the next key of the same item, or a key at the dash's column.
        let next = rest.iter().find(|l| l.0 == base)?.1;
        let sibling = !starts(next, false) && own - base <= markers;
        return Some(if sibling { base.saturating_sub(markers) } else { base });
    }
    let open = first.rfind(['[', '{']).is_some_and(|i| !first[i..].contains([']', '}']));
    if markers == 0 || own != base || starts(below, true) || open {
        return None;
    }
    // Under `- key:` a 4-space file counts its step from the dash.
    let step = if line.name("opens").is_some() { unit + if unit > markers { 0 } else { markers } } else { markers };
    Some(base.saturating_sub(step))
}

/// `pasted` with every line one column in and the first one where it was copied from, when that is known: a block
/// that moves as a whole keeps its nesting. `None` inside a block scalar, whose text is no YAML.
pub fn whole_block(text: &str, at: usize, pasted: &str, unit: usize) -> Option<String> {
    let (first, rest) = pasted.split_once('\n')?;
    if first.starts_with([' ', '\t']) || pasted.contains('\t') {
        return None;
    }
    let first = first.trim_end_matches('\r');
    let lines: Vec<(usize, &str)> =
        rest.lines().filter(|l| !blank(l)).map(|l| (l.len() - l.trim_start().len(), l)).collect();
    let column = block_column(first, &lines, unit)?;
    let col = at - line_start(text, at);
    let scalar = outline(text)?.nodes.into_iter().rfind(|n| {
        let end = line_end(text, n.value.end);
        matches!(n.shape, Shape::Block { .. }) && n.value.start < at && (at <= end || blank(&text[end..at]))
    });
    if scalar.is_some_and(|n| at < n.value.end && !blank(&text[at..n.value.end]) || col == 0 || col > n.col) {
        return None;
    }
    let line = |l: &str| if blank(l) { String::new() } else { format!(" {l}") };
    let rest: Vec<String> = rest.split('\n').map(line).collect();
    Some(format!("{}{first}\n{}", " ".repeat(column + 1), rest.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(marked: &str) -> (String, usize) {
        (marked.replacen('¦', "", 1), marked.find('¦').unwrap())
    }

    fn shown(change: Option<Change>, text: &str) -> Option<String> {
        change.map(|c| {
            let mut out = c.applied(text);
            out.insert(c.caret, '¦');
            out
        })
    }

    #[track_caller]
    fn check(f: impl Fn(&str, usize) -> Option<Change>, cases: &[(&str, &str)]) {
        for (before, after) in cases {
            let (text, caret) = split(before);
            assert_eq!(shown(f(&text, caret), &text).as_deref().unwrap_or("-"), *after, "{before:?}");
        }
    }

    #[test]
    fn enter_after_an_item_starts_the_next() {
        check(
            enter,
            &[
                ("- web¦", "- web\n- ¦"),
                ("hosts:\n  - web¦", "hosts:\n  - web\n  - ¦"),
                ("hosts:\n- web¦\nport: 1", "hosts:\n- web\n- ¦\nport: 1"),
                ("- a¦\n- b", "- a\n- ¦\n- b"),
                ("- - a¦", "- - a\n  - ¦"),
                ("-   web¦", "-   web\n-   ¦"),
                ("- web # main¦", "- web # main\n- ¦"),
                ("- web¦  ", "- web\n- ¦"),
                ("- \"a: \\\"b\\\"\"¦", "- \"a: \\\"b\\\"\"\n- ¦"),
                ("- 'it''s'¦", "- 'it''s'\n- ¦"),
                ("- http://x:80¦", "- http://x:80\n- ¦"),
                ("- [a, b]¦", "- [a, b]\n- ¦"),
                ("- {a: 1}¦", "- {a: 1}\n- ¦"),
                ("- *base¦", "- *base\n- ¦"),
                ("- &a !!str web¦", "- &a !!str web\n- ¦"),
            ],
        );
    }

    #[test]
    fn enter_adds_no_marker_elsewhere() {
        for text in [
            "- name: web¦",
            "- env:¦",
            "- |¦",
            "run: |\n  - web¦",
            "a:\n  - x\nb: c¦",
            "- foo¦\n  bar",
            "# - web¦",
            "- we¦b",
            "- \"web¦",
            "- \"web\\\"¦",
            "- [a, b¦",
            "- {a: 1¦",
            "- &base¦",
            "- !include¦",
            "- foo\n  bar¦",
            "-¦",
            "- ¦\n  name: web",
            "- ¦\n  # note\n  name: web",
        ] {
            check(enter, &[(text, "-")]);
        }
    }

    #[test]
    fn enter_on_an_empty_item_ends_the_list() {
        check(
            enter,
            &[
                ("- a\n- ¦", "- a\n¦"),
                ("hosts:\n  - a\n  - ¦", "hosts:\n  - a\n¦"),
                ("x:\n  hosts:\n    - a\n    - ¦\ny: 1", "x:\n  hosts:\n    - a\n  ¦\ny: 1"),
                ("- name: web\n  tags:\n    - a\n    - ¦", "- name: web\n  tags:\n    - a\n  ¦"),
                ("- - a\n  - ¦", "- - a\n¦"),
                ("a:\n  hosts: !!set\n    - a\n    - ¦", "a:\n  hosts: !!set\n    - a\n  ¦"),
                ("- # note\n  - a\n  - ¦", "- # note\n  - a\n¦"),
                ("- - ¦", "- ¦"),
                ("a:\n  - x\n  - ¦  ", "a:\n  - x\n¦"),
            ],
        );
    }

    #[test]
    fn backspace_removes_the_marker() {
        check(
            backspace,
            &[
                ("a:\n  - x\n  - ¦", "a:\n  - x\n  ¦"),
                ("-   ¦", "¦"),
                ("- - ¦", "- ¦"),
                ("- a\n- ¦\n- b", "- a\n¦\n- b"),
                ("- ¦web", "-"),
                ("- ¦# note", "-"),
                ("- a\n- # todo - ¦", "-"),
                ("- ¦\n  name: web", "-"),
                ("run: |\n  - ¦", "-"),
                ("- web¦", "-"),
                ("- a\n-¦", "-"),
            ],
        );
    }

    const SERVICES: &str = "services:\n  web:\n    image: a\n    ports: 80\n  d¦b:\n    image: b\n\n  cache: c\n";

    #[test]
    fn move_takes_the_whole_entry() {
        check(
            |t, c| move_entry(t, c, true),
            &[
                (SERVICES, "services:\n  d¦b:\n    image: b\n  web:\n    image: a\n    ports: 80\n\n  cache: c\n"),
                ("b:\n  c: 2\n  d: 3\n¦a: 1\n", "¦a: 1\nb:\n  c: 2\n  d: 3\n"),
                ("- name: x\n  r¦un: 1\n- 2\n", "- r¦un: 1\n  name: x\n- 2\n"),
                ("- - a\n  - ¦b\n", "- - ¦b\n  - a\n"),
                ("a:\n  b: 1\n ¦ c:\n    d: 2\n", "a:\n ¦ c:\n    d: 2\n  b: 1\n"),
                ("a: 1\nrun: |\n  # one\n  t¦wo\n\nb: 2\n", "run: |\n  # one\n  t¦wo\na: 1\n\nb: 2\n"),
                ("a: 1\nb: {c: 1,\n  ¦d: 2}\n", "b: {c: 1,\n  ¦d: 2}\na: 1\n"),
                ("- 1\n- # two\n  t¦wo\n", "- # two\n  t¦wo\n- 1\n"),
                (
                    "a: 1 # one\n# two\n¦b:\n  c: 2 # three\n  # d: 4\n\n# free\n\ne: 5\n",
                    "# two\n¦b:\n  c: 2 # three\n  # d: 4\na: 1 # one\n\n# free\n\ne: 5\n",
                ),
                ("#cloud-config\na: 1\n¦b: 2\n", "#cloud-config\n¦b: 2\na: 1\n"),
                ("a: |+\n  x\n\n\n¦b: 1\n", "¦b: 1\na: |+\n  x\n\n\n"),
                ("a: |\n  x\n\n\n¦b: 1\n", "¦b: 1\n\n\na: |\n  x\n"),
                ("a: | # c+\n  x\n\n¦b: 1\n", "¦b: 1\n\na: | # c+\n  x\n"),
                ("- a: 1\n  # two\n  ¦b: 2\n", "- # two\n  ¦b: 2\n  a: 1\n"),
                ("a: \"x\n# y\"\n¦b: 1\n", "¦b: 1\na: \"x\n# y\"\n"),
                ("a:\n  b: 1\n¦c: 2", "¦c: 2\na:\n  b: 1"),
                ("a:\n  ¦b:\n    c: 1\n  d: 2\n", "-"),
                ("---\n¦a:\n  b: 1\n", "-"),
                ("a:\n- ¦b\n", "-"),
                ("m:\n  a: 1\n  {% if x %}\n  ¦b: 2\n  {% endif %}\n  c: 3\n", "-"),
                ("a: 1\n=======\n¦b: 3\n", "-"),
                ("? a\n¦: 1\n? b\n: 2\n", "-"),
                ("a: 1\n? b\n: 2\n¦c: 3\n", "-"),
            ],
        );
        check(
            |t, c| move_entry(t, c, false),
            &[
                (SERVICES, "services:\n  web:\n    image: a\n    ports: 80\n  cache: c\n\n  d¦b:\n    image: b\n"),
                ("¦a: 1\nb:\n  c: 2\n  d: 3\n", "b:\n  c: 2\n  d: 3\n¦a: 1\n"),
                (
                    "steps:\n  - na¦me: x\n    run: 1\n  - name: y\n    run: 2\n",
                    "steps:\n  - name: y\n    run: 2\n  - na¦me: x\n    run: 1\n",
                ),
                ("steps:\n  ¦- a: x\n    b: 1\n  - c: y\n", "steps:\n  - c: y\n  ¦- a: x\n    b: 1\n"),
                ("¦a:\n- 1\n- 2\nb: 3\n", "b: 3\n¦a:\n- 1\n- 2\n"),
                ("¦a: 1\n# two\nb: 2\n", "# two\nb: 2\n¦a: 1\n"),
                ("a:\n  -\n¦b:\n  -\n\n# c\nc: 1\n", "a:\n  -\n# c\nc: 1\n\n¦b:\n  -\n"),
                ("¦-\n# two\n- 2\n", "# two\n- 2\n¦-\n"),
                ("¦- # one\n  a: 1\n- 2\n", "- 2\n¦- # one\n  a: 1\n"),
                ("- # two\n  ¦b: 2\n  a: 1\n", "- a: 1\n  # two\n  ¦b: 2\n"),
                ("a:\n  ¦b:\n    c: 1\nd:\n  e: 2\n", "-"),
                ("¦a:\n  b: 1\n---\nc: 1\n", "-"),
                ("a:\n  - ¦b\nc:\n  d: 1\n", "-"),
            ],
        );
    }

    #[test]
    fn pasting_a_key_sequence_adds_nested_keys() {
        check(
            |t, c| paste_keys(t, c, "server.ssl.enabled", 2),
            &[
                ("a: 1\n¦", "a: 1\nserver:\n  ssl:\n    enabled:¦"),
                ("a: 1\n¦\nb: 2\n", "a: 1\nserver:\n  ssl:\n    enabled:¦\nb: 2\n"),
                ("¦\na: 1\n", "server:\n  ssl:\n    enabled:¦\na: 1\n"),
                ("a: 1\n¦b: 2\n", "a: 1\nserver:\n  ssl:\n    enabled:¦\nb: 2\n"),
                ("app:\n  a: 1\n  ¦\nb: 2", "app:\n  a: 1\n  server:\n    ssl:\n      enabled:¦\nb: 2"),
                ("app:\n  ¦\n  a: 1\n", "app:\n  server:\n    ssl:\n      enabled:¦\n  a: 1\n"),
                ("app:\n  ¦\nb: 2", "app:\n  server:\n    ssl:\n      enabled:¦\nb: 2"),
                ("- a: 1\n  ¦\n- b", "- a: 1\n  server:\n    ssl:\n      enabled:¦\n- b"),
                ("- ¦a: 1\n", "- server:\n    ssl:\n      enabled:¦\n  a: 1\n"),
                ("a:\n- b\n¦", "a:\n- b\nserver:\n  ssl:\n    enabled:¦"),
                ("a:\n  b: |\n    x\n  ¦", "a:\n  b: |\n    x\n  server:\n    ssl:\n      enabled:¦"),
                ("a: 1\n---\nb: 2\n¦", "a: 1\n---\nb: 2\nserver:\n  ssl:\n    enabled:¦"),
                (
                    "app:\n  a: 1\n¦\n  b: 2 # x\nc: 3\n",
                    "app:\n  a: 1\n\n  b: 2 # x\nserver:\n  ssl:\n    enabled:¦\nc: 3\n",
                ),
                ("server:\n  port: 1\nb: 2\n¦", "server:\n  port: 1\n  ssl:\n    enabled:¦\nb: 2\n"),
                (
                    "server:\n  ssl:\n    key: x # k\n\nb: 2\n¦",
                    "server:\n  ssl:\n    key: x # k\n    enabled:¦\n\nb: 2\n",
                ),
                ("server: # web\nb: 2\n¦", "server: # web\n  ssl:\n    enabled:¦\nb: 2\n"),
                ("'server':\n  \"ssl\":\n    a: 1\n¦", "'server':\n  \"ssl\":\n    a: 1\n    enabled:¦\n"),
                ("server.ssl.enabled: true\nb: 2\n¦", "server.ssl.enabled:¦ true\nb: 2\n"),
                ("server.ssl:\n  a: 1\n¦", "server.ssl:\n  a: 1\n  enabled:¦\n"),
                ("host: ¦", "-"),
                ("a¦: 1", "-"),
                ("a:\n  - ¦", "-"),
                ("a: {\n¦\n}", "-"),
                ("a: \"b\n¦\nc\"", "-"),
                ("a: |\n  x\n¦\n  y\nb: 1", "-"),
                ("a: 1\n# ¦", "-"),
                ("¦", "-"),
                ("a: 1\n    ¦", "-"),
                ("server: 1\n¦", "-"),
                ("server:\n- 1\n¦", "-"),
                ("x:\n  a: |+\n    b\n\nc: 1\n¦", "x:\n  a: |+\n    b\n\nc: 1\nserver:\n  ssl:\n    enabled:¦"),
                ("server:\n  a: |+\n    b\n\nc: 1\n¦", "-"),
            ],
        );
        for text in ["server", "x.y: 2", "http://x.y", "app.kubernetes.io/name", "10.0.0.1", "1.2.3", "...", "x.y\nz.w"]
        {
            assert_eq!(paste_keys("a: 1\n", 5, text, 2), None, "{text}");
        }
        for text in ["server.port:", "server.port\n", "server.port: "] {
            let out = paste_keys("a: 1\n", 5, text, 2).unwrap().applied("a: 1\n");
            assert_eq!(out, "a: 1\nserver:\n  port:", "{text}");
        }
    }

    #[test]
    fn a_pasted_block_knows_its_column() {
        let column = |clip: &str| {
            let mut lines = clip.split('\n');
            let first = lines.next().unwrap();
            let rest: Vec<_> = lines.map(|l| (l.len() - l.trim_start().len(), l)).collect();
            block_column(first, &rest, 2)
        };
        assert_eq!(column("run: |\n  c\n  d"), Some(0));
        assert_eq!(column("- run: |\n    c\n    d"), Some(0));
        assert_eq!(column("- run: >-\n    - c"), Some(0));
        assert_eq!(column("- run: |\n      c\n    env: 1"), Some(2));
        assert_eq!(column("- run: |\n      c\n  - d: 1"), Some(2));
        assert_eq!(column("run: |\n      c\n    d: 1"), Some(4));
        assert_eq!(column("- p: 1\n  q: 2"), Some(0));
        assert_eq!(column("- p: 1\n    q: 2\n  - r: 3"), None);
        assert_eq!(column("p:\n  q: 1"), None);
    }
}
