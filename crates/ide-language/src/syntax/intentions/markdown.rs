//! Markdown: "Fix list item numbering" on the ordered list at the caret, "Reformat table" on its table and "Omit
//! heading from table of contents" on a heading.

use super::{Ask, Intention};
use std::ops::Range;
use tree_sitter::Node;
use unicode_width::UnicodeWidthStr;

pub(super) fn find(ask: &Ask, out: &mut Vec<Intention>) {
    let Some(caret) = ask.caret() else { return };
    if let Some(edits) = numbering(ask, caret).filter(|e| !e.is_empty()) {
        out.push(ask.offer("Fix list item numbering", edits));
    }
    let table = table_at(ask, caret).map(|t| t.reformatted(ask.text));
    if let Some(edits) = table.filter(|e| !e.is_empty()) {
        out.push(ask.offer("Reformat table", edits));
    }
    if let Some(at) = ask.tree.and_then(|tree| super::super::toc::heading_to_omit(ask.text, tree.root_node(), caret)) {
        const COMMENT: &str = "<!-- omit from toc -->\n";
        let mut found = ask.offer("Omit heading from table of contents", vec![(at..at, COMMENT.to_owned())]);
        // The caret stays in the heading, also at its start.
        found.select = caret + COMMENT.len()..caret + COMMENT.len();
        out.push(found);
    }
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

/// The innermost node on the caret's line: what the caret is behind, or in the indentation what starts after it.
fn node_near<'a>(ask: &Ask<'a>, caret: usize) -> Option<Node<'a>> {
    let start = line_start(ask.text, caret);
    let line = &ask.text[start..line_end(ask.text, caret)];
    if line.trim().is_empty() {
        return None;
    }
    let first = start + line.len() - line.trim_start().len();
    let (from, to) = if caret > first { (caret - 1, caret) } else { (first, first + 1) };
    ask.tree?.root_node().descendant_for_byte_range(from, to)
}

struct Item<'t> {
    node: Node<'t>,
    /// The number as written, e.g. `07`.
    digits: Range<usize>,
}

impl Item<'_> {
    fn number(&self, text: &str) -> Option<u64> {
        text[self.digits.clone()].parse().ok()
    }
}

/// The items of an ordered list; `None` for a bullet list.
fn ordered_items<'t>(list: Node<'t>, text: &str) -> Option<Vec<Item<'t>>> {
    let mut cursor = list.walk();
    let items = list.named_children(&mut cursor).filter(|n| n.kind() == "list_item");
    let items: Option<Vec<Item>> = items
        .map(|node| {
            let marker =
                node.named_child(0).filter(|m| matches!(m.kind(), "list_marker_dot" | "list_marker_parenthesis"))?;
            let lead = text[marker.byte_range()].find(|c: char| c.is_ascii_digit())?;
            let from = marker.start_byte() + lead;
            let len = text[from..].bytes().take_while(u8::is_ascii_digit).count();
            Some(Item { node, digits: from..from + len })
        })
        .collect();
    items.filter(|i| !i.is_empty())
}

fn numbering(ask: &Ask, caret: usize) -> Option<Vec<(Range<usize>, String)>> {
    let near = node_near(ask, caret)?;
    std::iter::successors(Some(near), |n| n.parent())
        .filter(|n| n.kind() == "list")
        .find_map(|list| renumbered(ask.text, list).filter(|e| !e.is_empty()))
}

/// The edits that number `list` correctly; none when it is, or when that would change what belongs to an item.
fn renumbered(text: &str, list: Node) -> Option<Vec<(Range<usize>, String)>> {
    let items = ordered_items(list, text)?;
    // `- 2. text`: the inner "list" is most likely text.
    if let Some(outer) = list.parent().filter(|p| p.kind() == "list_item")
        && outer.start_position().row == list.start_position().row
    {
        return None;
    }
    let numbers: Vec<u64> = items.iter().map(|i| i.number(text)).collect::<Option<_>>()?;
    // A list may count up or repeat one number.
    if items.len() > 1 && numbers.iter().all(|n| *n == numbers[0]) {
        return None;
    }
    let start = start_number(text, list, numbers[0]);
    let written = &text[items[0].digits.clone()];
    let digits = if written.len() > 1 && written.starts_with('0') { written.len() } else { 1 };
    let mut edits = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let number = start + i as u64;
        if numbers[i] == number {
            continue;
        }
        let number = format!("{number:0digits$}");
        let moved = shifted_lines(text, item, number.len())?;
        edits.push((item.digits.clone(), number));
        edits.extend(moved);
    }
    Some(edits)
}

/// The number the list has to start with: 1, 0, or the next one after the ordered list before it.
fn start_number(text: &str, list: Node, first: u64) -> u64 {
    if first == 0 {
        return 0;
    }
    let previous = std::iter::successors(list.prev_named_sibling(), |n| n.prev_named_sibling())
        .find_map(|n| (n.kind() == "list").then(|| ordered_items(n, text)).flatten());
    let Some(previous) = previous else { return 1 };
    // The number its last item has, or is shown with when the list repeats one number.
    let written = previous.last().and_then(|i| i.number(text));
    let shown = previous[0].number(text).map(|n| n + previous.len() as u64 - 1);
    if [written, shown].contains(&Some(first - 1)) { first } else { 1 }
}

/// The edits that keep the lines below the first one of `item` under its text when its number gets `width` digits.
/// `None` when that would take in the line after the item, or where tabs or a quote make the columns uncertain.
fn shifted_lines(text: &str, item: &Item, width: usize) -> Option<Vec<(Range<usize>, String)>> {
    let shift = width as isize - item.digits.len() as isize;
    if shift == 0 {
        return Some(Vec::new());
    }
    let start = line_start(text, item.digits.start);
    let lead = &text[start..item.digits.start];
    let end = item.node.start_byte() + text[item.node.byte_range()].trim_end().len();
    if !lead.chars().all(|c| c == ' ') || text[start..end].contains('\t') {
        return None;
    }
    let first = &text[item.digits.end + 1..line_end(text, item.digits.start)];
    let space = first.len() - first.trim_start().len();
    // Without text, or with indented code, the item's text starts one column after the marker.
    let space = if first.trim().is_empty() || space > 4 { 1 } else { space };
    let column = lead.len() + item.digits.len() + 1 + space;
    let mut edits = Vec::new();
    let mut at = line_end(text, item.digits.start) + 1;
    while at < text.len() {
        let line = &text[at..line_end(text, at)];
        let indent = line.len() - line.trim_start_matches(' ').len();
        if !line.trim().is_empty() {
            if at > end {
                if indent as isize >= column as isize + shift {
                    return None;
                }
                break;
            }
            // A line that continues a paragraph without the indentation stays.
            if indent >= column {
                let cut = shift.min(0).unsigned_abs();
                edits.push((at..at + cut, " ".repeat(shift.max(0) as usize)));
            }
        }
        at += line.len() + 1;
    }
    Some(edits)
}

struct Row {
    range: Range<usize>,
    cells: Vec<Range<usize>>,
}

struct Table {
    /// The header, then the rows below the delimiter row.
    rows: Vec<Row>,
    delimiter: Row,
}

/// The cells of a row; blank text outside the outer pipes is no cell. A pipe with a backslash is text.
fn row(text: &str, range: Range<usize>) -> Row {
    let mut cells = Vec::new();
    let mut from = range.start;
    let mut escaped = false;
    let mut push = |from: usize, to: usize| {
        let raw = &text[from..to];
        let trimmed = raw.trim_matches([' ', '\t']);
        // A blank cell starts after its first space, as a formatted one does.
        let start =
            if trimmed.is_empty() { raw.len().min(1) } else { raw.len() - raw.trim_start_matches([' ', '\t']).len() };
        cells.push(from + start..from + start + trimmed.len());
    };
    let mut pipes = false;
    for (i, c) in text[range.clone()].char_indices() {
        if c == '|' && !escaped {
            push(from, range.start + i);
            from = range.start + i + 1;
            pipes = true;
        }
        escaped = c == '\\' && !escaped;
    }
    push(from, range.end);
    if pipes && cells.first().is_some_and(|c| c.is_empty()) {
        cells.remove(0);
    }
    if pipes && cells.last().is_some_and(|c| c.is_empty()) {
        cells.pop();
    }
    Row { range, cells }
}

/// The table on the caret's line.
fn table_at(ask: &Ask, caret: usize) -> Option<Table> {
    let near = node_near(ask, caret)?;
    let table = std::iter::successors(Some(near), |n| n.parent()).find(|n| n.kind() == "pipe_table")?;
    let mut rows = Vec::new();
    let mut delimiter = None;
    let mut cursor = table.walk();
    for node in table.named_children(&mut cursor) {
        let trimmed = ask.text[node.byte_range()].trim_end();
        let read = row(ask.text, node.start_byte()..node.start_byte() + trimmed.len());
        match node.kind() {
            "pipe_table_header" | "pipe_table_row" => rows.push(read),
            "pipe_table_delimiter_row" => delimiter = Some(read),
            _ => {}
        }
    }
    let delimiter = delimiter?;
    (rows.first()?.cells.len() == delimiter.cells.len()).then_some(Table { rows, delimiter })
}

impl Table {
    /// The edits that align its columns and put a pipe on both sides; none when it is formatted. Only the space and
    /// pipes between the cells change, so a caret in a cell stays where it is.
    fn reformatted(&self, text: &str) -> Vec<(Range<usize>, String)> {
        let width = |cell: Option<&Range<usize>>| cell.map_or(0, |c| text[c.clone()].width());
        let columns: Vec<(bool, bool, usize)> = self
            .delimiter
            .cells
            .iter()
            .enumerate()
            .map(|(i, cell)| {
                let dashes = &text[cell.clone()];
                let widest = self.rows.iter().map(|row| width(row.cells.get(i))).max().unwrap_or(0);
                (dashes.starts_with(':'), dashes.ends_with(':'), widest.max(3))
            })
            .collect();
        let mut edits = Vec::new();
        let mut replace = |range: Range<usize>, insert: String| {
            if text[range.clone()] != insert {
                edits.push((range, insert));
            }
        };
        for (n, row) in self.rows.iter().enumerate() {
            let mut at = row.range.start;
            let mut gap = String::from("| ");
            // Cells past the last column aren't shown; they are kept rather than lost.
            let count = columns.len().max(row.cells.len());
            for i in 0..count {
                let cell = row.cells.get(i);
                let (mut before, mut after) = (0, 0);
                if let Some((left, right, wide)) = columns.get(i) {
                    let space = wide.saturating_sub(width(cell));
                    before = match (left, right) {
                        _ if width(cell) == 0 => 0,
                        (true, true) => space / 2,
                        (false, true) => space,
                        _ => 0,
                    };
                    after = space - before;
                }
                gap.extend(std::iter::repeat_n(' ', before));
                if let Some(cell) = cell {
                    replace(at..cell.start, std::mem::take(&mut gap));
                    at = cell.end;
                }
                gap.extend(std::iter::repeat_n(' ', after));
                gap.push_str(if i + 1 < count { " | " } else { " |" });
            }
            replace(at..row.range.end, gap);
            if n == 0 {
                let dashes: Vec<String> = columns
                    .iter()
                    .map(|(left, right, wide)| {
                        let end = |colon: &bool| if *colon { ":" } else { "-" };
                        format!("{}{}{}", end(left), "-".repeat(wide - 2), end(right))
                    })
                    .collect();
                replace(self.delimiter.range.clone(), format!("| {} |", dashes.join(" | ")));
            }
        }
        edits
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// The text after the action, with the caret at `¦` before and after.
    fn run(marked: &str, title: &str) -> Option<String> {
        thread_local!(static SYNTAX: Syntax = Syntax::new());
        let at = marked.find('¦').expect("a caret");
        let mut text = marked.replacen('¦', "", 1);
        let found = SYNTAX.with(|s| {
            s.intentions(
                &LanguageId::new("markdown"),
                &text,
                at..at,
                &crate::IntentionStyle { unit: "  ".into(), php_level: None },
            )
        });
        let action = found.into_iter().find(|i| i.title == title)?;
        for (range, insert) in action.edits.iter().rev() {
            text.replace_range(range.clone(), insert);
        }
        text.insert(action.select.start, '¦');
        Some(text)
    }

    fn fixed(marked: &str) -> Option<String> {
        run(marked, "Fix list item numbering")
    }

    fn table(marked: &str) -> Option<String> {
        run(marked, "Reformat table").map(|t| t.replace('¦', ""))
    }

    #[test]
    fn a_list_counts_up_from_one() {
        assert_eq!(fixed("1. a\n3. b¦\n3. c\n").as_deref(), Some("1. a\n2. b¦\n3. c\n"));
        assert_eq!(fixed("5) a¦\n7) b\n").as_deref(), Some("1) a¦\n2) b\n"));
        assert_eq!(fixed("0. a¦\n2. b\n").as_deref(), Some("0. a¦\n1. b\n"));
        assert_eq!(fixed("01. a¦\n03. b\n").as_deref(), Some("01. a¦\n02. b\n"));
        // The list goes on after a paragraph.
        assert_eq!(
            fixed("1. a\n2. b\n\ntext\n\n3. c¦\n5. d\n").as_deref(),
            Some("1. a\n2. b\n\ntext\n\n3. c¦\n4. d\n")
        );
    }

    #[test]
    fn a_right_or_repeating_list_stays() {
        for text in ["1. a¦\n2. b\n", "1. a¦\n1. b\n", "- a¦\n- b\n", "- 2. a¦\n", "text¦\n", "1. a\n3. b\n\n¦"] {
            assert_eq!(fixed(text), None, "{text}");
        }
    }

    #[test]
    fn the_lines_of_an_item_move_with_its_text() {
        let long: String = (1..=9).map(|n| format!("{n}. x\n")).collect();
        assert_eq!(
            fixed(&format!("{long}9. a¦\n\n   more\n   - b\n\nend\n")),
            Some(format!("{long}10. a¦\n\n    more\n    - b\n\nend\n"))
        );
        assert_eq!(fixed("1. a\n10. b¦\n\n    more\n").as_deref(), Some("1. a\n2. b¦\n\n   more\n"));
        // The inner list is right, the outer one is not.
        assert_eq!(fixed("1. a\n   1. b¦\n   2. c\n3. d\n").as_deref(), Some("1. a\n   1. b¦\n   2. c\n2. d\n"));
    }

    #[test]
    fn a_table_gets_aligned_columns_and_outer_pipes() {
        assert_eq!(
            table("a|long name¦\n-|:-:\n1|2\n3\n").as_deref(),
            Some("| a   | long name |\n| --- | :-------: |\n| 1   |     2     |\n| 3   |           |\n")
        );
        assert_eq!(
            table("| n |¦\n|--:|\n| 1000 |\n| 名 |\n").as_deref(),
            Some("|    n |\n| ---: |\n| 1000 |\n|   名 |\n")
        );
        assert_eq!(
            table("> |a|b|\n> |-|-|\n> |x\\|y|z¦|\n").as_deref(),
            Some("> | a    | b   |\n> | ---- | --- |\n> | x\\|y | z   |\n")
        );
    }

    #[test]
    fn a_caret_in_a_cell_stays_there_and_a_formatted_table_stays() {
        assert_eq!(
            run("|a|b|\n|-|-|\n|x|o¦ne|\n", "Reformat table").as_deref(),
            Some("| a   | b   |\n| --- | --- |\n| x   | o¦ne |\n")
        );
        assert_eq!(table("| a   |\n| --- |\n| ¦1   |\n"), None);
        assert_eq!(table("a | b¦\n"), None);
    }

    #[test]
    fn a_heading_is_left_out_of_the_table_of_contents() {
        let omit = |marked: &str| run(marked, "Omit heading from table of contents");
        for (before, after) in [
            ("# A\n\n## B¦c\n", "# A\n\n<!-- omit from toc -->\n## B¦c\n"),
            ("text\n# A¦", "text\n<!-- omit from toc -->\n# A¦"),
            ("A\nb\n==¦=\n", "<!-- omit from toc -->\nA\nb\n==¦=\n"),
            ("x\n\n ¦ # A", "x\n\n<!-- omit from toc -->\n ¦ # A"),
            ("---\na: b\n---\n# A¦", "---\na: b\n---\n<!-- omit from toc -->\n# A¦"),
            ("<!-- x -->\n# A¦", "<!-- x -->\n<!-- omit from toc -->\n# A¦"),
            ("x\n\n¦# A", "x\n\n<!-- omit from toc -->\n¦# A"),
        ] {
            assert_eq!(omit(before).as_deref(), Some(after), "{before}");
            assert_eq!(omit(after), None, "{after}");
        }
        for none in [
            "# A\n\nte¦xt",
            "# A\n¦\n# B",
            "<!-- omit from toc -->\n\n# A¦",
            "# A¦ <!-- omit in toc -->",
            "> # A¦",
            "- # A¦",
            "---\ntitle¦: x\n---\n# A",
            "```sh\n# A¦\n```",
        ] {
            assert_eq!(omit(none), None, "{none}");
        }
    }
}
