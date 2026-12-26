//! Lines pasted into a YAML list become its items, with one `- ` each whether they were copied with it or not.

use super::{Out, Sel, line_end, line_start};
use crate::literals::SYNTAX;
use std::ops::Range;
use tree_sitter::Node;

/// Bigger files are pasted into as they are.
const MAX_BYTES: usize = 1 << 20;

fn parsed<R>(yaml: &str, f: impl FnOnce(Node<'_>) -> Option<R>) -> Option<R> {
    let language = ide_core::LanguageId::new("yaml");
    SYNTAX.with_parsed(&language, yaml, &|| false, |p| f(p.tree.root_node())).ok().flatten()
}

fn is_valid(yaml: &str) -> bool {
    parsed(yaml, |root| (!root.has_error()).then_some(())).is_some()
}

fn ancestors(node: Option<Node<'_>>) -> impl Iterator<Item = Node<'_>> {
    std::iter::successors(node, |n| n.parent())
}

fn node_at(root: Node<'_>, range: Range<usize>) -> Option<Node<'_>> {
    root.descendant_for_byte_range(range.start, range.end)
}

fn column(t: &str, at: usize) -> usize {
    at - line_start(t, at)
}

/// The text after a `- ` at the start of `line`; `None` when it has none.
fn unmarked(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('-')?;
    rest.starts_with([' ', '\t']).then(|| rest.trim_start())
}

fn without_blank_lines_above(text: &str) -> &str {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if !line.trim().is_empty() || !line.ends_with('\n') {
            break;
        }
        at += line.len();
    }
    &text[at..]
}

/// The values of pasted lines that are one list item each, with or without a `- `; blank lines and comments stay as
/// they are. `None` for anything else: a mapping, a nested list, a value on several lines, a single value.
fn pasted_values(text: &str) -> Option<Vec<&str>> {
    let lines: Vec<&str> = without_blank_lines_above(text).trim_end().split('\n').collect();
    let is_item = |line: &&str| !line.trim().is_empty() && !line.trim_start().starts_with('#');
    let indent = |line: &str| line.len() - line.trim_start().len();
    let items: Vec<&str> = lines.iter().copied().filter(|l| is_item(l)).collect();
    let (first, rest) = items.split_first()?;
    if rest.is_empty() && unmarked(first).is_none() {
        return None;
    }
    if let Some(second) = rest.first() {
        // The first line may have been copied without its indentation.
        if rest.iter().any(|l| indent(l) != indent(second)) {
            return None;
        }
        // `one⏎  two` is one value on two lines.
        if indent(second) > indent(first) && rest.iter().all(|l| unmarked(l).is_none()) {
            return None;
        }
    }
    let value = |line: &&'_ str| -> bool { is_item(line) };
    let values: Vec<&str> = lines
        .iter()
        .map(|l| if value(l) { unmarked(l).unwrap_or(l.trim_start()).trim_end() } else { l.trim() })
        .collect();
    let list: Vec<&str> = lines.iter().zip(&values).filter(|(l, _)| value(l)).map(|(_, v)| *v).collect();
    // A value left with only a comment is an empty item.
    let document = |v: &str| v == "---" || v == "..." || v.starts_with("--- ") || v.starts_with("... ");
    if list.iter().any(|v| v.is_empty() || v.starts_with('#') || document(v)) {
        return None;
    }
    let yaml: String = list.iter().map(|v| format!("- {v}\n")).collect();
    parsed(&yaml, |root| {
        let (mut items, mut nested) = (0, root.has_error());
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "block_sequence_item" => items += 1,
                "block_mapping" | "block_scalar" => nested = true,
                "block_sequence" => nested |= node.start_byte() > 0,
                _ => {}
            }
            let mut cursor = node.walk();
            stack.extend(node.children(&mut cursor));
        }
        (!nested && items == list.len()).then_some(())
    })?;
    Some(values)
}

/// The nearest code before or after `at` as a range of one byte, past blanks and comments.
fn code_beside(t: &str, root: Node<'_>, mut at: usize, before: bool) -> Option<Range<usize>> {
    loop {
        let found = if before {
            let end = t[..at].trim_end().len();
            (end > 0).then(|| end - 1..end)?
        } else {
            let start = t.len() - t[at..].trim_start().len();
            (start < t.len()).then(|| start..start + 1)?
        };
        match node_at(root, found.clone()).filter(|n| n.kind() == "comment") {
            Some(comment) => at = if before { comment.start_byte() } else { comment.end_byte() },
            None => return Some(found),
        }
    }
}

/// The `-` of the empty item the caret is in, after the space that follows the marker.
fn empty_item(t: &str, root: Node<'_>, caret: usize) -> Option<usize> {
    let line = &t[line_start(t, caret)..caret];
    if !t[caret..line_end(t, caret)].trim().is_empty() || !line.ends_with([' ', '\t']) {
        return None;
    }
    let dash = line_start(t, caret) + line.trim_end().strip_suffix('-')?.len();
    let node = node_at(root, dash..dash + 1)?;
    if node.kind() != "-" || node.parent()?.kind() != "block_sequence_item" {
        return None;
    }
    // The content may be on the lines below.
    let below = code_beside(t, root, caret, false);
    below.is_none_or(|next| column(t, next.start) <= column(t, dash)).then_some(dash)
}

fn is_scalar_or_flow(kind: &str) -> bool {
    kind.ends_with("_scalar") || kind.starts_with("flow_")
}

/// The column of the list that has a place for an item on the blank line of the caret.
fn list_column(t: &str, root: Node<'_>, caret: usize) -> Option<usize> {
    // An unfinished string or flow list may go on here.
    if root.has_error() {
        return None;
    }
    let inside = |n: Node<'_>| {
        is_scalar_or_flow(n.kind())
            && n.start_byte() < caret
            && n.end_byte() > caret
            && !t[caret..n.end_byte()].trim().is_empty()
    };
    if ancestors(node_at(root, caret..caret)).any(inside) {
        return None;
    }
    let col = column(t, caret);
    let node = |at: &Option<Range<usize>>| at.clone().and_then(|r| node_at(root, r));
    let before = code_beside(t, root, caret, true);
    // Without indentation the line below a script (`- |`) goes on with the script.
    if col == 0 && ancestors(node(&before)).any(|n| n.kind() == "block_scalar") {
        return None;
    }
    let after = code_beside(t, root, caret, false);
    if let Some(next) = &after {
        let next_col = column(t, next.start);
        // Between two items the line may have no indentation.
        let sequence = ancestors(node(&after)).find(|n| n.kind() == "block_sequence");
        let marker = node(&after).is_some_and(|n| n.kind() == "-");
        if col == 0 && marker && sequence.is_some_and(|s| s.start_byte() < caret) {
            return Some(next_col);
        }
        if next_col > col {
            return None;
        }
    }
    [before, after]
        .iter()
        .any(|side| ancestors(node(side)).any(|n| n.kind() == "block_sequence" && column(t, n.start_byte()) == col))
        .then_some(col)
}

/// The edit that makes each pasted line an item of the list at the caret.
fn items(t: &str, root: Node<'_>, text: &str, caret: usize) -> Option<Out> {
    let values = pasted_values(text)?;
    let (line, end) = (line_start(t, caret), line_end(t, caret));
    let insert = |col: usize, replaced: Range<usize>, marker: &str, below: &str| {
        let lines: Vec<String> = values
            .iter()
            .map(|v| match *v {
                "" => String::new(),
                v => format!("{}{}{v}", " ".repeat(col), if v.starts_with('#') { "" } else { marker }),
            })
            .collect();
        // The text before the edit is the indentation of the first line, or an outer `- `.
        let mut block = lines.join("\n").split_off(replaced.start - line);
        // Whole lines leave the caret on the line below them.
        let at = replaced.start + block.len() + if text.ends_with('\n') { below.len() } else { 0 };
        block.push_str(below);
        Some(Out { edits: vec![(replaced, block)], sels: vec![Sel::caret(at)] })
    };
    if let Some(dash) = empty_item(t, root, caret) {
        return insert(column(t, dash), dash..end, &t[dash..caret], "");
    }
    let indentation = &t[line..caret];
    if !indentation.trim().is_empty() {
        return None;
    }
    let next_line = format!("\n{indentation}");
    if !t[caret..end].trim().is_empty() {
        let next = node_at(root, caret..caret + 1)?;
        return (next.kind() == "-").then(|| insert(indentation.len(), caret..caret, "- ", &next_line)).flatten();
    }
    let below = if text.ends_with('\n') { next_line.as_str() } else { "" };
    insert(list_column(t, root, caret)?, line..end, "- ", below)
}

/// `- |` and copied items that hold keys or lists: the first one brings the marker that is there already.
fn blocks(t: &str, root: Node<'_>, text: &str, caret: usize) -> Option<Out> {
    unmarked(text.trim_start())?;
    let dash = empty_item(t, root, caret)?;
    let block = without_blank_lines_above(text).trim_end();
    let col = column(t, dash);
    let mut lines = block.split('\n');
    let first = lines.next()?;
    let indent = |line: &str| line.len() - line.trim_start_matches(' ').len();
    // Lines that are YAML as they stand keep their layout; else the first one was copied without its indentation.
    let cut = if !first.starts_with([' ', '\t']) && is_valid(&format!("{block}\n")) {
        0
    } else {
        lines.clone().filter(|l| !l.trim().is_empty()).map(indent).min().map_or(0, |least| match indent(first) {
            0 => least,
            own => least.min(own),
        })
    };
    let mut insert = first.trim_start().to_owned();
    for line in lines {
        insert.push('\n');
        if !line.trim().is_empty() {
            insert.push_str(&" ".repeat(col));
            insert.push_str(line.get(cut..).unwrap_or(line));
        }
    }
    let end = dash + insert.len();
    Some(Out { edits: vec![(dash..caret, insert)], sels: vec![Sel::caret(end)] })
}

/// What pasting `text` at `caret` does in a list; `None` leaves it to the usual paste.
pub fn list_paste(t: &str, text: &str, caret: usize) -> Option<Out> {
    if t.len() + text.len() > MAX_BYTES || text.trim().is_empty() {
        return None;
    }
    let text = text.replace("\r\n", "\n");
    parsed(t, |root| items(t, root, &text, caret).or_else(|| blocks(t, root, &text, caret)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn pasted(marked: &str, text: &str) -> Option<String> {
        let caret = marked.find('~').unwrap();
        let doc = marked.replacen('~', "", 1);
        let out = list_paste(&doc, text, caret)?;
        let mut done = super::super::splice(&doc, &out.edits);
        done.insert(out.sels[0].head, '~');
        Some(done)
    }

    #[test]
    fn pasted_lines_become_items() {
        for (before, text, after) in [
            ("- x\n- ~", "a\nb\n", "- x\n- a\n- b~"),
            ("- x\n- ~", "- a\n- b\n", "- x\n- a\n- b~"),
            ("- x\n- ~\n- y", "- a", "- x\n- a~\n- y"),
            ("- ~", "- a\nb\n- c", "- a\n- b\n- c~"),
            ("k:\n  - ~\nz: 1", "- a\n      - b", "k:\n  - a\n  - b~\nz: 1"),
            ("k:\n  - ~", "      a\n      b", "k:\n  - a\n  - b~"),
            ("- ~", "\na\n\n# c\nb", "- a\n\n# c\n- b~"),
            ("- ~", "\"a: b\"\n{c: 1}\nhttp://d:1 # e", "- \"a: b\"\n- {c: 1}\n- http://d:1 # e~"),
            ("-   ~", "a\nb", "-   a\n-   b~"),
            ("- - x\n  - ~", "a\nb", "- - x\n  - a\n  - b~"),
            ("- - ~", "a\nb", "- - a\n  - b~"),
            ("k:\n  - x\n  ~\nz: 1", "a\nb\n", "k:\n  - x\n  - a\n  - b\n  ~\nz: 1"),
            ("k:\n  ~\n  - x", "a\nb", "k:\n  - a\n  - b~\n  - x"),
            ("k:\n  - x\n~\n  - y", "a\nb", "k:\n  - x\n  - a\n  - b~\n  - y"),
            ("k:\n  - x\n  ~- y", "a\nb\n", "k:\n  - x\n  - a\n  - b\n  ~- y"),
            ("- - x\n~", "a\nb", "- - x\n- a\n- b~"),
            ("k:\n  - >\n    a\n  ~", "a\nb", "k:\n  - >\n    a\n  - a\n  - b~"),
        ] {
            assert_eq!(pasted(before, text).as_deref(), Some(after), "{before:?} {text:?}");
        }
    }

    #[test]
    fn items_with_blocks_do_not_repeat_the_marker() {
        for (before, text, after) in [
            ("k:\n  - ~\nz: 1", "- a: 1\n  b: 2\n- a: 3\n", "k:\n  - a: 1\n    b: 2\n  - a: 3~\nz: 1"),
            ("- ~", "- a: 1\n    b: 2\n  - a: 3", "- a: 1\n  b: 2\n- a: 3~"),
            ("- ~", "    - a: 1\n      b: 2", "- a: 1\n  b: 2~"),
            ("- ~", "- a:\n      - 1\n  - b", "- a:\n    - 1\n- b~"),
            ("- - ~", "- a: 1\n  b: 2", "- - a: 1\n    b: 2~"),
            ("- ~", "- a:\n      c: 1\n  b: 2", "- a:\n      c: 1\n  b: 2~"),
            ("k:\n  - ~", "- - a\n  - b", "k:\n  - - a\n    - b~"),
            ("k:\n  - ~", "- a\n  b", "k:\n  - a\n    b~"),
            ("- ~", "- [a,\n   b]", "- [a,\n   b]~"),
            ("- ~", "- a\n- # c\n- b", "- a\n- # c\n- b~"),
            ("- ~", "- run: |\n    a\n    b\n- c", "- run: |\n    a\n    b\n- c~"),
        ] {
            assert_eq!(pasted(before, text).as_deref(), Some(after), "{before:?} {text:?}");
        }
    }

    #[test]
    fn other_pastes_are_left_alone() {
        for (before, text) in [
            ("- ~", "a: 1\nb: 2"),
            ("- ~", "'a\nb'"),
            ("- ~", "a\n  b"),
            ("- [a,\n~", "b,\nc]"),
            ("k:\n  - {a: 1,\n  ~", "b,\nc}"),
            ("- \"a\n~", "b\nc\""),
            ("- ~", "a\nb\n  c"),
            ("- ~", "---\na"),
            ("- x\n~", "a"),
            ("k:\n  - x\nz: 1\n~", "a\nb"),
            ("k:\n  ~", "a\nb"),
            ("- a: 1\n~\n  b: 2", "a\nb"),
            ("- a\n~\n  b", "a\nb"),
            ("- [a,\n~\n  b]", "a\nb"),
            ("- x~", "a\nb"),
            ("- x\n-~", "a\nb"),
            ("- |\n  a\n~", "a\nb"),
            ("k: |\n  - x\n  ~\n  - y", "a\nb"),
        ] {
            assert_eq!(pasted(before, text), None, "{before:?} {text:?}");
        }
    }
}
