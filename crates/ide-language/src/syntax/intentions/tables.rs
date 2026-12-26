//! Markdown tables, as in IDEA: the context actions that reformat a table and insert, remove, move and align its
//! columns and rows, Tab between the cells, and Start New Line for an empty row.

use super::{Ask, Change, Intention};
use std::ops::Range;

/// The width of a character on screen, in columns.
fn width_of(c: char) -> usize {
    match c {
        '\u{300}'..='\u{36f}' | '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' | '\u{20d0}'..='\u{20ff}' => 0,
        '\u{1100}'..='\u{115f}'
        | '\u{2e80}'..='\u{a4cf}'
        | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}'
        | '\u{fe30}'..='\u{fe6f}'
        | '\u{ff00}'..='\u{ff60}'
        | '\u{ffe0}'..='\u{ffe6}'
        | '\u{1f300}'..='\u{1faff}'
        | '\u{20000}'..='\u{3fffd}' => 2,
        _ => 1,
    }
}

fn width(text: &str) -> usize {
    text.chars().map(width_of).sum()
}

#[derive(Clone, Debug)]
struct Cell<'t> {
    range: Range<usize>,
    text: &'t str,
}

#[derive(Clone, Debug)]
struct Row<'t> {
    /// Without the quote marks or the indent before it, nor blanks after it.
    range: Range<usize>,
    cells: Vec<Cell<'t>>,
    /// Where its pipes are, the outer ones included.
    pipes: Vec<usize>,
}

struct Table<'t> {
    text: &'t str,
    /// The header, then the rows below the delimiter row.
    rows: Vec<Row<'t>>,
    delimiter: Row<'t>,
}

fn line_at(text: &str, at: usize) -> Range<usize> {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    start..text[at..].find('\n').map_or(text.len(), |i| at + i)
}

fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r')
}

/// The column after `text` at the start of a line; Markdown's tab stops are 4 apart whatever the editor's are.
fn column(text: &str) -> usize {
    text.chars().fold(0, |col, c| if c == '\t' { col + 4 - col % 4 } else { col + width_of(c) })
}

/// The length of the list marker at the start of `text`, the blanks after it included.
fn list_marker(text: &str) -> Option<usize> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let mark = match text[digits..].chars().next()? {
        '-' | '+' | '*' if digits == 0 => 1,
        '.' | ')' if (1..=9).contains(&digits) => digits + 1,
        _ => return None,
    };
    let blanks = text[mark..].len() - text[mark..].trim_start_matches([' ', '\t']).len();
    (blanks > 0 || text.len() == mark).then_some(mark + blanks)
}

/// The length of the quote marks and blanks at the start of `line`.
fn quote(line: &str) -> usize {
    line.len() - line.trim_start_matches(['>', ' ', '\t']).len()
}

/// Where the row of a table on `line` starts: after quote marks, blanks, and for a header a list's marker.
fn prefix(line: &str, header: bool) -> usize {
    let mut at = quote(line);
    while header && let Some(mark) = list_marker(&line[at..]) {
        at += mark;
    }
    at
}

fn row(text: &str, line: Range<usize>, prefix: usize) -> Row<'_> {
    let start = line.start + prefix;
    let end = start + text[start..line.end].trim_end_matches(is_blank).len();
    let (mut pipes, mut escaped) = (Vec::new(), false);
    for (i, b) in text[start..end].bytes().enumerate() {
        if b == b'|' && !escaped {
            pipes.push(start + i);
        }
        escaped = b == b'\\' && !escaped;
    }
    let (mut cells, mut from) = (Vec::new(), start);
    for &to in pipes.iter().chain([&end]) {
        let raw = &text[from..to];
        let trimmed = raw.trim_matches(is_blank);
        // A blank cell starts after its first space, as a formatted one does.
        let lead =
            if trimmed.is_empty() { raw.len().min(1) } else { raw.len() - raw.trim_start_matches(is_blank).len() };
        cells.push(Cell { range: from + lead..from + lead + trimmed.len(), text: trimmed });
        from = to + 1;
    }
    if !pipes.is_empty() {
        if cells[0].text.is_empty() {
            cells.remove(0);
        }
        if cells.last().is_some_and(|c| c.text.is_empty()) {
            cells.pop();
        }
    }
    Row { range: start..end, cells, pipes }
}

fn is_delimiter(row: &Row<'_>) -> bool {
    let dashes = |c: &Cell<'_>| {
        let t = c.text.strip_prefix(':').unwrap_or(c.text);
        let t = t.strip_suffix(':').unwrap_or(t);
        !t.is_empty() && t.bytes().all(|b| b == b'-')
    };
    !row.pipes.is_empty() && !row.cells.is_empty() && row.cells.iter().all(dashes)
}

/// The mark of the code fence `line` starts, and whether it is one.
fn fence(line: &str) -> Option<&str> {
    let t = &line[prefix(line, true)..];
    let mark = t.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let len = t.len() - t.trim_start_matches(mark).len();
    (len >= 3 && !(mark == '`' && t[len..].contains('`'))).then(|| &t[..len])
}

/// Whether the line that starts at `at` is inside a fenced code block.
fn in_fence(text: &str, at: usize) -> bool {
    let mut open: Option<&str> = None;
    for line in text[..at].lines() {
        let Some(mark) = fence(line) else { continue };
        match open {
            Some(o) if mark.starts_with(o) && line.trim_end().ends_with(mark) => open = None,
            Some(_) => {}
            None => open = Some(mark),
        }
    }
    open.is_some()
}

impl<'t> Table<'t> {
    /// The table on the line of `pos`.
    fn at(text: &'t str, pos: usize) -> Option<Self> {
        let own = line_at(text, pos);
        if !text[own.clone()].contains('|') {
            // Most lines: a table's row without a pipe is possible, one below a delimiter row.
            let above = own.start.checked_sub(1).map(|e| line_at(text, e));
            above.filter(|l| text[l.clone()].contains('|'))?;
        }
        let blank = |l: &Range<usize>| text[l.clone()].trim_matches(['>', ' ', '\t', '\r']).is_empty();
        if blank(&own) {
            return None;
        }
        let mut first = own.clone();
        while let Some(above) = first.start.checked_sub(1).map(|e| line_at(text, e)).filter(|l| !blank(l)) {
            first = above;
        }
        let mut lines = Vec::new();
        let mut line = first;
        loop {
            lines.push(line.clone());
            if line.end >= text.len() {
                break;
            }
            line = line_at(text, line.end + 1);
            if blank(&line) {
                break;
            }
        }
        // The header is the line above the first delimiter row with as many cells.
        let (head, header, delimiter) = lines.windows(2).enumerate().find_map(|(i, w)| {
            let delimiter = row(text, w[1].clone(), prefix(&text[w[1].clone()], false));
            if !is_delimiter(&delimiter) {
                return None;
            }
            let header = row(text, w[0].clone(), prefix(&text[w[0].clone()], true));
            (header.cells.len() == delimiter.cells.len()).then_some((i, header, delimiter))
        })?;
        let lead = &text[lines[head].start..header.range.start];
        let quotes = |t: &str| t.matches('>').count();
        // Four columns past the content of the table's quote or list item is indented code.
        let container = if lead.trim_matches(['>', ' ', '\t']).is_empty() {
            column(&lead[..lead.rfind('>').map_or(0, |i| (i + 2).min(lead.len()))])
        } else {
            column(lead)
        };
        let mut rows = vec![header];
        let mut last = delimiter.range.end;
        for l in &lines[head + 2..] {
            let line = &text[l.clone()];
            let own = &line[..prefix(line, false)];
            let indent = column(own) as isize - container as isize;
            let starts_block = list_marker(&line[own.len()..]).is_some()
                || fence(line).is_some()
                || line[own.len()..].starts_with("# ")
                || line[own.len()..].starts_with("##");
            if quotes(own) != quotes(lead) || !(0..4).contains(&indent) || starts_block {
                break;
            }
            let row = row(text, l.clone(), own.len());
            last = row.range.end;
            rows.push(row);
        }
        let inside = own.start >= lines[head].start && own.start <= last;
        (inside && !in_fence(text, lines[head].start)).then_some(Table { text, rows, delimiter })
    }

    fn lines(&self) -> impl Iterator<Item = &Row<'t>> {
        self.rows.iter().chain([&self.delimiter])
    }

    /// The column the caret is in; `None` unless every row has both outer pipes.
    fn column(&self, caret: usize) -> Option<usize> {
        let closed = |r: &Row<'_>| {
            r.pipes.len() > 1 && r.pipes[0] == r.range.start && r.pipes[r.pipes.len() - 1] + 1 == r.range.end
        };
        if !self.lines().all(closed) {
            return None;
        }
        let row = self.lines().find(|r| r.range.start <= caret && caret <= r.range.end)?;
        let column = row.pipes.iter().filter(|&&p| p < caret).count().checked_sub(1)?;
        // Cells past the last column aren't rendered and belong to none.
        (column < row.pipes.len().min(self.delimiter.pipes.len()) - 1).then_some(column)
    }
}

fn change(mut edits: Vec<(Range<usize>, String)>, caret: usize) -> Option<Change> {
    edits.sort_by_key(|e| (e.0.start, e.0.end));
    (!edits.is_empty()).then(|| Change { edits, caret: 0 }.around(caret))
}

/// The new cells go outside the pipes around the caret's cell, so the caret stays in that cell.
fn insert_column(table: &Table<'_>, column: usize, right: bool, caret: usize) -> Option<Change> {
    let mut edits = Vec::new();
    for row in table.lines() {
        // A short row has nothing to move over.
        let Some(&pipe) = row.pipes.get(column + usize::from(right)) else { continue };
        let cell = if row.range == table.delimiter.range { " --- " } else { "     " };
        edits.push(if right { (pipe + 1..pipe + 1, format!("{cell}|")) } else { (pipe..pipe, format!("|{cell}")) });
    }
    change(edits, caret)
}

/// The neighbor changes sides, so the caret stays in its cell.
fn move_column(table: &Table<'_>, column: usize, right: bool, caret: usize) -> Option<Change> {
    let first = if right { column } else { column.checked_sub(1)? };
    if first + 2 >= table.delimiter.pipes.len() {
        return None;
    }
    let mut edits = Vec::new();
    for row in table.lines() {
        let (Some(&open), Some(&middle)) = (row.pipes.get(first), row.pipes.get(first + 1)) else { continue };
        match row.pipes.get(first + 2) {
            // A short row ends here: its last value, or the caret, moves past a new empty cell.
            None => {
                let filled = row.cells.get(first).is_some_and(|c| !c.text.is_empty());
                if filled || (row.range.start <= caret && caret <= row.range.end) {
                    edits.push((open..open, "| ".to_owned()));
                }
            }
            Some(&close) if right => {
                edits.push((open..open, table.text[middle..close].to_owned()));
                edits.push((middle..close, String::new()));
            }
            Some(&close) => {
                edits.push((open..middle, String::new()));
                edits.push((close..close, table.text[open..middle].to_owned()));
            }
        }
    }
    change(edits, caret)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Align {
    Left,
    Center,
    Right,
}

/// Sets the colons of the delimiter row and moves the padding of the cells accordingly.
fn align_column(table: &Table<'_>, column: usize, align: Align, caret: usize) -> Option<Change> {
    let mark = table.delimiter.cells.get(column)?;
    let (start, end) = (align != Align::Right, align != Align::Left);
    if mark.text.starts_with(':') == start && mark.text.ends_with(':') == end {
        return None;
    }
    let colon = |on: bool| if on { ":" } else { "" };
    let dashes = mark.text.len().saturating_sub(usize::from(start) + usize::from(end)).max(1);
    let mut edits = vec![(mark.range.clone(), format!("{}{}{}", colon(start), "-".repeat(dashes), colon(end)))];
    for row in &table.rows {
        let Some(cell) = row.cells.get(column).filter(|c| !c.text.is_empty()) else { continue };
        let (open, close) = (row.pipes[column] + 1, row.pipes[column + 1]);
        // One space on each side isn't padding.
        let blanks = cell.range.start - open + close - cell.range.end;
        if cell.range.start == open || cell.range.end == close || blanks <= 2 {
            continue;
        }
        let space = blanks - 2;
        let before = match align {
            Align::Left => 0,
            Align::Center => space / 2,
            Align::Right => space,
        };
        edits.push((open..cell.range.start, " ".repeat(before + 1)));
        edits.push((cell.range.end..close, " ".repeat(space - before + 1)));
    }
    change(edits, caret)
}

fn remove_column(table: &Table<'_>, column: usize, caret: usize) -> Option<Change> {
    if table.delimiter.cells.len() < 2 {
        return None;
    }
    let mut edits = Vec::new();
    for Row { pipes, .. } in table.lines() {
        let (Some(&open), Some(&close)) = (pipes.get(column), pipes.get(column + 1)) else { continue };
        edits.push(if pipes.len() == 2 {
            // The only cell of a short row is emptied: a row needs one.
            (open + 1..close, " ".to_owned())
        } else if column + 2 < pipes.len() {
            // The caret goes to the next cell, or to the previous one from the last.
            (open + 1..close + 1, String::new())
        } else {
            (open..close, String::new())
        });
    }
    change(edits, caret)
}

fn remove_row(table: &Table<'_>, caret: usize) -> Option<Change> {
    let text = table.text;
    let line = line_at(text, caret);
    let index = table.rows[1..].iter().position(|r| line.start <= r.range.start && r.range.end <= line.end)?;
    // The caret goes to the next row, or to the line above from the last one.
    let last = index + 2 == table.rows.len();
    let target = line_at(text, if last { line.start - 1 } else { line.end + 1 });
    let offset = text[line.start..caret].chars().count();
    let at = text[target.clone()].char_indices().nth(offset).map_or(target.len(), |(i, _)| i);
    Some(if last {
        Change { edits: vec![(target.end..line.end, String::new())], caret: target.start + at }
    } else {
        Change { edits: vec![(line.start..target.start, String::new())], caret: line.start + at }
    })
}

/// Aligned columns and borders on both sides. Only the blanks and pipes between the cells change, so a caret in a
/// cell stays where it is.
fn reformat(table: &Table<'_>, caret: usize) -> Option<Change> {
    let columns: Vec<(bool, bool, usize)> = table
        .delimiter
        .cells
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let widest = table.rows.iter().filter_map(|r| r.cells.get(i)).map(|c| width(c.text)).max();
            (c.text.starts_with(':'), c.text.ends_with(':'), widest.unwrap_or(0).max(3))
        })
        .collect();
    let mut edits = Vec::new();
    let mut replace = |range: Range<usize>, insert: String| {
        if table.text[range.clone()] != insert {
            edits.push((range, insert));
        }
    };
    for row in &table.rows {
        let (mut at, mut gap) = (row.range.start, "| ".to_owned());
        // Cells past the last column aren't rendered; they are kept rather than lost.
        let count = columns.len().max(row.cells.len());
        for i in 0..count {
            let cell = row.cells.get(i);
            let text = cell.map_or("", |c| c.text);
            let (before, after) = columns.get(i).map_or((0, 0), |&(left, right, w)| {
                let space = w - width(text);
                let before = match (left, right) {
                    _ if text.is_empty() => 0,
                    (true, true) => space / 2,
                    (false, true) => space,
                    _ => 0,
                };
                (before, space - before)
            });
            gap.push_str(&" ".repeat(before));
            if let Some(cell) = cell {
                replace(at..cell.range.start.max(at), std::mem::take(&mut gap));
                at = cell.range.end.max(at);
            }
            gap.push_str(&" ".repeat(after));
            gap.push_str(if i + 1 < count { " | " } else { " |" });
        }
        replace(at..row.range.end.max(at), gap);
    }
    let colon = |on: bool| if on { ':' } else { '-' };
    let dashes: Vec<String> =
        columns.iter().map(|&(l, r, w)| format!("{}{}{}", colon(l), "-".repeat(w - 2), colon(r))).collect();
    replace(table.delimiter.range.clone(), format!("| {} |", dashes.join(" | ")));
    change(edits, caret)
}

pub(super) fn find(ask: &Ask, out: &mut Vec<Intention>) {
    let Some(caret) = ask.caret() else { return };
    let found = intentions(ask.text, caret).into_iter();
    // `markdown.rs` has Reformat table where there is a grammar.
    out.extend(found.filter(|(title, _)| ask.lang != "markdown" || *title != "Reformat table").map(Intention::from));
}

/// The titles and edits of the context actions at `caret`.
fn intentions(text: &str, caret: usize) -> Vec<(&'static str, Change)> {
    let Some(table) = Table::at(text, caret) else { return Vec::new() };
    let mut out = Vec::new();
    let mut add = |title, change: Option<Change>| out.extend(change.map(|c| (title, c)));
    add("Reformat table", reformat(&table, caret));
    if let Some(column) = table.column(caret) {
        add("Align column left", align_column(&table, column, Align::Left, caret));
        add("Align column center", align_column(&table, column, Align::Center, caret));
        add("Align column right", align_column(&table, column, Align::Right, caret));
        add("Insert column to the left", insert_column(&table, column, false, caret));
        add("Insert column to the right", insert_column(&table, column, true, caret));
        add("Move column left", move_column(&table, column, false, caret));
        add("Move column right", move_column(&table, column, true, caret));
        add("Remove column", remove_column(&table, column, caret));
    }
    add("Remove row", remove_row(&table, caret));
    out
}

/// Where Tab or Shift+Tab takes the caret from a cell of a table, `None` outside of one.
pub fn next_cell(text: &str, caret: usize, forward: bool) -> Option<usize> {
    let table = Table::at(text, caret)?;
    let index = table.rows.iter().position(|r| r.range.start <= caret && caret <= r.range.end)?;
    let row = &table.rows[index];
    let before = |pos: usize| row.pipes.iter().filter(|&&p| p < pos).count();
    // Before the first pipe or after the last one there is no cell.
    let column = before(caret).checked_sub(before(row.cells.first()?.range.start))?;
    if column >= row.cells.len() {
        return None;
    }
    if !forward {
        let above = table.rows[..index].iter().rev().find_map(|r| r.cells.last());
        let previous = if column > 0 { row.cells.get(column - 1) } else { above };
        // The table's first cell keeps the caret: unindenting its line could move it out of the table.
        return Some(previous.map_or(caret, |c| c.range.end));
    }
    let below = table.rows[index + 1..].iter().find_map(|r| r.cells.first());
    match row.cells.get(column + 1).or(below) {
        Some(cell) => Some(cell.range.start),
        // From the table's last cell the caret goes to the end of its row, where Tab indents again.
        None => (caret < row.range.end).then_some(row.range.end),
    }
}

/// Start New Line in a table: an empty row below the caret's, as wide as the header.
pub fn new_row(text: &str, caret: usize) -> Option<Change> {
    let line = line_at(text, caret);
    let table = Table::at(text, line.start)?;
    // Below the header comes the delimiter row, so a new row can't go there.
    let row = std::iter::once(&table.delimiter)
        .chain(&table.rows[1..])
        .find(|r| line.start <= r.range.start && r.range.start <= line.end)?;
    let header = &table.rows[0];
    let blanks: Vec<String> = header
        .cells
        .iter()
        .map(|c| {
            let open = header.pipes.iter().rev().find(|&&p| p < c.range.start);
            let close = header.pipes.iter().find(|&&p| p >= c.range.end);
            // Without a pipe on a side, a space takes the place of the one before it.
            let width = match (open, close) {
                (Some(open), Some(close)) => width(&text[open + 1..*close]),
                _ => width(c.text) + 2,
            };
            " ".repeat(width.max(1))
        })
        .collect();
    // The quote marks or the indent of a table in a quote or a list item.
    let prefix = &text[line.start..row.range.start];
    let insert = format!("\n{prefix}|{}|", blanks.join("|"));
    // After the first cell's leading space.
    Some(Change { edits: vec![(line.end..line.end, insert)], caret: line.end + 1 + prefix.len() + 2 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(marked: &str) -> (String, usize) {
        (marked.replacen('¦', "", 1), marked.find('¦').unwrap())
    }

    /// `¦` marks the caret, as `|` is the table's.
    fn on(title: &str, marked: &str) -> Option<String> {
        let (text, caret) = split(marked);
        let found = intentions(&text, caret).into_iter().find(|(t, _)| *t == title)?.1;
        let mut out = found.applied(&text);
        out.insert(found.caret, '¦');
        Some(out)
    }

    const TABLE: &str = "| a | b¦ |\n| --- | --- |\n| 1 | 2 |\n";

    #[test]
    fn edits_columns() {
        assert_eq!(
            on("Insert column to the left", TABLE).as_deref(),
            Some("| a |     | b¦ |\n| --- | --- | --- |\n| 1 |     | 2 |\n")
        );
        assert_eq!(
            on("Insert column to the right", TABLE).as_deref(),
            Some("| a | b¦ |     |\n| --- | --- | --- |\n| 1 | 2 |     |\n")
        );
        assert_eq!(on("Move column left", TABLE).as_deref(), Some("| b¦ | a |\n| --- | --- |\n| 2 | 1 |\n"));
        assert_eq!(on("Move column right", TABLE), None);
        assert_eq!(
            on("Move column right", "| a¦ | b |\n|---|:-:|\n| 1 |\n").as_deref(),
            Some("| b | a¦ |\n|:-:|---|\n| | 1 |\n")
        );
        assert_eq!(on("Remove column", TABLE).as_deref(), Some("| a ¦|\n| --- |\n| 1 |\n"));
        assert_eq!(on("Remove column", "| a¦ |\n| - |\n"), None);
        // Without the outer pipes a column has no clear borders.
        assert_eq!(on("Remove column", "a¦ | b\n--- | ---\n"), None);
    }

    #[test]
    fn aligns_a_column() {
        assert_eq!(
            on("Align column right", "| abc¦ |\n| --- |\n| 1   |\n").as_deref(),
            Some("| abc¦ |\n| --: |\n|   1 |\n")
        );
        assert_eq!(on("Align column left", "| a¦ |\n| :-- |\n"), None);
        assert_eq!(on("Align column center", "| a¦ |\n| - |\n").as_deref(), Some("| a¦ |\n| :-: |\n"));
    }

    #[test]
    fn removes_a_row() {
        let t = "| a |\n|---|\n| 1¦ |\n| 22 |\n";
        assert_eq!(on("Remove row", t).as_deref(), Some("| a |\n|---|\n| 2¦2 |\n"));
        assert_eq!(on("Remove row", "| a |\n|---|\n| 1¦ |").as_deref(), Some("| a |\n|--¦-|"));
        assert_eq!(on("Remove row", "| a¦ |\n|---|\n| 1 |\n"), None);
    }

    #[test]
    fn reformats() {
        assert_eq!(
            on("Reformat table", "a|bcde¦\n:-:|--:\n1|2\n\\|x|\n").as_deref(),
            Some("|  a  | bcde¦ |\n| :-: | ---: |\n|  1  |    2 |\n| \\|x |      |\n")
        );
        assert_eq!(on("Reformat table", "| a¦   | b   |\n| --- | --- |\n"), None);
        assert_eq!(on("Reformat table", "| 你好¦ |\n|-|\n| a |\n").as_deref(), Some("| 你好¦ |\n| ---- |\n| a    |\n"));
    }

    #[test]
    fn a_table_ends_where_markdown_ends_it() {
        for t in [
            "```\n| a¦ |\n|---|\n```\n",
            "| a |\n|---|\n\n| b¦ |\n",
            "| a |\n|---|\n- | b¦ |\n",
            "| a |\n|---|\n    | b¦ |\n",
            "> | a |\n> |---|\n| b¦ |\n",
            "a¦ | b\n-|\n",
            "x | y¦\n",
        ] {
            let (text, caret) = split(t);
            assert!(intentions(&text, caret).is_empty(), "{t}");
        }
        assert!(on("Insert column to the left", "> | a |\n> |---|\n> | b¦ |\n").is_some());
        assert!(on("Insert column to the left", "- | a |\n  |---|\n  | b¦ |\n").is_some());
        assert!(on("Insert column to the left", "text above\n| a |\n|---|\n| b¦ |\n").is_some());
    }

    #[test]
    fn tab_goes_from_cell_to_cell() {
        let go = |marked: &str, forward| {
            let (text, caret) = split(marked);
            let mut out = text.clone();
            next_cell(&text, caret, forward).map(|at| {
                out.insert(at, '¦');
                out
            })
        };
        assert_eq!(go(TABLE, true).as_deref(), Some("| a | b |\n| --- | --- |\n| ¦1 | 2 |\n"));
        assert_eq!(go(TABLE, false).as_deref(), Some("| a¦ | b |\n| --- | --- |\n| 1 | 2 |\n"));
        assert_eq!(go("| a |\n|---|\n| 1¦ |\n", true).as_deref(), Some("| a |\n|---|\n| 1 |¦\n"));
        assert_eq!(go("| a |\n|---|\n| 1 |¦\n", true), None);
        assert_eq!(go("| a¦ |\n|---|\n", false).as_deref(), Some("| a¦ |\n|---|\n"));
        assert_eq!(go("| a |\n|-¦--|\n", true), None);
        assert_eq!(go("tex¦t\n", true), None);
    }

    #[test]
    fn start_new_line_adds_an_empty_row() {
        let new = |marked: &str| {
            let (text, caret) = split(marked);
            new_row(&text, caret).map(|c| {
                let mut out = c.applied(&text);
                out.insert(c.caret, '¦');
                out
            })
        };
        assert_eq!(new("> | ab | c |\n> |-¦|-|\n").as_deref(), Some("> | ab | c |\n> |-|-|\n> | ¦   |   |\n"));
        assert_eq!(new("a | b\n-|-\n1¦ | 2").as_deref(), Some("a | b\n-|-\n1 | 2\n| ¦  |   |"));
        assert_eq!(new("| a¦ |\n|---|\n"), None);
    }
}
