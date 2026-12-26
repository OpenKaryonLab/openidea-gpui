//! The document outline as the editor keeps it: a flat, sorted list the breadcrumbs, the sticky lines and the status bar read.

use crate::breakpoints::RowEdit;
use ide_core::{OutlineItem, SymbolKind};

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub name: String,
    pub kind: SymbolKind,
    pub detail: Option<String>,
    /// First and last row of the symbol.
    pub start: u32,
    pub end: u32,
    /// Where navigation lands: row and UTF-16 column of the identifier.
    pub at: (u32, u32),
    pub visibility: Option<ide_core::Visibility>,
    /// Rust `impl Trait for Type`: row and column of the trait's name.
    pub implements: Option<(u32, u32)>,
    parent: Option<u32>,
}

/// The nodes of a document in the order they start; every parent comes before its children.
#[derive(Default)]
pub struct Outline {
    nodes: Vec<Node>,
}

/// What the web version pins: scopes, not the fields and variables inside them.
fn scope(kind: SymbolKind) -> bool {
    use SymbolKind::*;
    matches!(
        kind,
        Class
            | Interface
            | Struct
            | Enum
            | Trait
            | Function
            | Method
            | Constructor
            | Module
            | Namespace
            | Package
            | Macro
            | TestSuite
            | Test
    )
}

/// Where a row lands after an edit; `false` when the row was removed by it.
pub fn map_row(row: u32, e: RowEdit) -> (u32, bool) {
    let (start, old_end, new_end) = (e.start.0 as i64, e.old_end.0 as i64, e.new_end.0 as i64);
    let (removed, added) = (old_end - start, new_end - start);
    if removed == added {
        return (row, true);
    }
    let whole_lines = e.start.1 == 0 && e.old_end.1 == 0 && removed > 0 && e.new_end == (e.start.0, 0);
    let inserted_above = e.start.1 == 0 && removed == 0 && added > 0;
    let l = i64::from(row);
    let (to, kept) = if whole_lines {
        match l {
            l if l < start => (l, true),
            l if l < old_end => (start, false),
            l => (l - removed, true),
        }
    } else {
        match l {
            l if l < start => (l, true),
            l if l == start => (l + if inserted_above { added } else { 0 }, true),
            l if l <= old_end => (start, false),
            l => (l + added - removed, true),
        }
    };
    (to.max(0) as u32, kept)
}

impl Outline {
    pub fn new(items: &[OutlineItem]) -> Self {
        fn walk(items: &[OutlineItem], parent: Option<u32>, out: &mut Vec<Node>) {
            for item in items {
                let me = out.len() as u32;
                out.push(Node {
                    name: item.name.clone(),
                    kind: item.kind,
                    detail: item.detail.clone(),
                    start: item.range.start.line,
                    end: item.range.end.line,
                    at: (item.selection_range.start.line, item.selection_range.start.col),
                    visibility: item.visibility,
                    implements: item.implements.map(|r| (r.start.line, r.start.col)),
                    parent,
                });
                walk(&item.children, Some(me), out);
            }
        }
        let mut nodes = Vec::new();
        walk(items, None, &mut nodes);
        Self { nodes }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn parent_kind(&self, i: usize) -> Option<SymbolKind> {
        self.nodes[i].parent.map(|p| self.nodes[p as usize].kind)
    }

    /// The nodes with the same parent as `i` (the crumb chooser), `i` included, in order.
    pub fn siblings(&self, i: usize) -> Vec<usize> {
        let parent = self.nodes[i].parent;
        (0..self.nodes.len()).filter(|&n| self.nodes[n].parent == parent).collect()
    }

    /// The node that holds `i`.
    pub fn owner(&self, i: usize) -> Option<usize> {
        self.nodes[i].parent.map(|p| p as usize)
    }

    pub fn parent(&self, i: usize) -> Option<usize> {
        self.nodes[i].parent.map(|p| p as usize)
    }

    pub fn node(&self, i: usize) -> &Node {
        &self.nodes[i]
    }

    /// The row a pinned line shows: the one with the name, not the attributes or comments the symbol's range starts with.
    pub fn header_row(&self, i: usize) -> u32 {
        self.nodes[i].at.0
    }

    /// The declaration Safe Delete takes at `at`: the one whose name is there, else the first of the row.
    pub fn deletable(&self, at: (u32, u32)) -> Option<usize> {
        use SymbolKind::*;
        let mut row = (0..self.nodes.len()).filter(|&i| {
            let n = &self.nodes[i];
            n.at.0 == at.0
                && matches!(
                    n.kind,
                    Class
                        | Interface
                        | Struct
                        | Enum
                        | Trait
                        | Function
                        | Method
                        | Constructor
                        | Field
                        | Property
                        | Constant
                )
        });
        let named = |&i: &usize| {
            let n = &self.nodes[i];
            (n.at.1..=n.at.1 + n.name.encode_utf16().count() as u32).contains(&at.1)
        };
        row.clone().find(named).or_else(|| row.next())
    }

    /// Whether the row that names `i` also names something `i` does not hold, which deleting whole rows would take along.
    pub fn shares_row(&self, i: usize) -> bool {
        let inside = |mut n: usize| {
            while n != i {
                match self.nodes[n].parent {
                    Some(p) => n = p as usize,
                    None => return false,
                }
            }
            true
        };
        (0..self.nodes.len()).any(|n| self.nodes[n].at.0 == self.nodes[i].at.0 && !inside(n))
    }

    /// Moves the rows with an edit until the next outline arrives; the order of the nodes stays.
    pub fn shift(&mut self, e: RowEdit) {
        if e.start.0 == e.old_end.0 && e.start.0 == e.new_end.0 {
            return;
        }
        for n in &mut self.nodes {
            n.start = map_row(n.start, e).0;
            n.end = map_row(n.end, e).0;
            n.at.0 = map_row(n.at.0, e).0;
        }
    }

    /// The nodes that contain `row`, outermost first.
    pub fn chain(&self, row: u32) -> Vec<usize> {
        let last = self.nodes.partition_point(|n| n.start <= row);
        let mut at = last.checked_sub(1);
        while let Some(i) = at {
            if self.nodes[i].end >= row {
                break;
            }
            at = self.nodes[i].parent.map(|p| p as usize);
        }
        let mut chain = Vec::new();
        while let Some(i) = at {
            chain.push(i);
            at = self.nodes[i].parent.map(|p| p as usize);
        }
        chain.reverse();
        chain
    }

    fn headers(&self, row: u32) -> Vec<usize> {
        let mut chain = self.chain(row);
        chain.retain(|&i| {
            let n = &self.nodes[i];
            scope(n.kind) && n.start < row && n.end > n.start
        });
        chain
    }

    /// The scope headers to pin above `first`, the first visible row, with the pinned rows counted in.
    pub fn sticky(&self, first: u32, max: usize) -> Vec<usize> {
        let mut shown = 0;
        for _ in 0..=max {
            let wanted = self.headers(first + shown as u32).len().min(max);
            if wanted == shown {
                break;
            }
            shown = wanted;
        }
        let mut headers = self.headers(first + shown as u32);
        headers.truncate(max);
        headers
    }
}

/// How a file is indented, read from its first lines: `(width, uses spaces)`.
pub fn detect_indent(text: &str) -> (u8, bool) {
    let (mut tabs, mut spaces) = (0, 0);
    let mut deltas = [0u32; 9];
    let mut previous = 0usize;
    for line in text.lines().take(2000) {
        let body = line.trim_start_matches([' ', '\t']);
        if body.is_empty() {
            continue;
        }
        let lead = &line[..line.len() - body.len()];
        match lead.as_bytes().first() {
            Some(b'\t') => tabs += 1,
            Some(b' ') => spaces += 1,
            _ => {}
        }
        let width = lead.len();
        if width > previous && !lead.contains('\t') && width - previous <= 8 {
            deltas[width - previous] += 1;
        }
        previous = width;
    }
    if tabs > spaces {
        return (4, false);
    }
    let best = (2..=8).max_by_key(|&d| (deltas[d], std::cmp::Reverse(d))).filter(|&d| deltas[d] > 0);
    (best.map_or(4, |d| d as u8), true)
}

pub fn indent_label(width: u8, spaces: bool) -> String {
    if spaces { format!("{width} spaces") } else { format!("Tab ({width})") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::{Pos, Range};

    fn item(name: &str, kind: SymbolKind, start: u32, end: u32, children: Vec<OutlineItem>) -> OutlineItem {
        let range = Range { start: Pos::new(start, 0), end: Pos::new(end, 1) };
        OutlineItem {
            name: name.into(),
            detail: None,
            kind,
            range,
            selection_range: Range { start: Pos::new(start, 3), end: Pos::new(start, 5) },
            children,
            visibility: None,
            implements: None,
            self_type: None,
        }
    }

    /// `class Ok(val loan: Loan)` and `val size get() = 1`, and `int a, b;`.
    #[test]
    fn safe_delete_takes_the_declaration_whose_name_is_at_the_caret() {
        let named = |name: &str, kind, row, col, children| {
            let mut i = item(name, kind, row, row, children);
            i.selection_range = Range { start: Pos::new(row, col), end: Pos::new(row, col + name.len() as u32) };
            i
        };
        let o = Outline::new(&[
            named("Ok", SymbolKind::Class, 0, 6, vec![named("loan", SymbolKind::Property, 0, 13, vec![])]),
            named("size", SymbolKind::Property, 1, 4, vec![named("get", SymbolKind::Method, 1, 9, vec![])]),
            named("a", SymbolKind::Field, 2, 4, vec![]),
            named("b", SymbolKind::Field, 2, 7, vec![]),
        ]);
        let at = |row, col| o.deletable((row, col)).map(|i| (o.node(i).name.as_str(), o.shares_row(i)));
        assert_eq!(at(0, 7), Some(("Ok", false)));
        assert_eq!(at(0, 0), Some(("Ok", false)));
        assert_eq!(at(0, 14), Some(("loan", true)));
        assert_eq!(at(1, 5), Some(("size", false)));
        assert_eq!(at(1, 10), Some(("get", true)));
        assert_eq!(at(2, 7), Some(("b", true)));
        assert_eq!(at(3, 0), None);
    }

    fn sample() -> Outline {
        Outline::new(&[item(
            "Shop",
            SymbolKind::Struct,
            0,
            30,
            vec![
                item("open", SymbolKind::Method, 2, 9, vec![]),
                item("close", SymbolKind::Method, 11, 29, vec![item("inner", SymbolKind::Function, 14, 20, vec![])]),
            ],
        )])
    }

    fn names(o: &Outline, rows: Vec<usize>) -> Vec<&str> {
        rows.into_iter().map(|i| o.node(i).name.as_str()).collect()
    }

    #[test]
    fn the_chain_runs_from_the_outermost_scope_to_the_innermost() {
        let o = sample();
        assert_eq!(names(&o, o.chain(16)), ["Shop", "close", "inner"]);
        assert_eq!(names(&o, o.chain(10)), ["Shop"]);
        assert_eq!(names(&o, o.chain(5)), ["Shop", "open"]);
        assert!(o.chain(40).is_empty());
    }

    #[test]
    fn sticky_lines_count_themselves_in() {
        let o = sample();
        assert!(o.sticky(0, 5).is_empty());
        assert_eq!(names(&o, o.sticky(3, 5)), ["Shop", "open"]);
        // Two rows are pinned, so the first row left in view is 16 and `inner` (14..20) is a header too.
        assert_eq!(names(&o, o.sticky(15, 5)), ["Shop", "close", "inner"]);
        assert_eq!(names(&o, o.sticky(15, 2)), ["Shop", "close"]);
    }

    #[test]
    fn a_pinned_line_is_the_one_with_the_name_not_its_attributes() {
        let mut attributed = item("tests", SymbolKind::Module, 0, 9, vec![]);
        attributed.selection_range = Range { start: Pos::new(2, 4), end: Pos::new(2, 9) };
        assert_eq!(Outline::new(&[attributed]).header_row(0), 2);
    }

    #[test]
    fn the_scope_that_ended_above_the_viewport_is_not_pinned() {
        let o = sample();
        assert_eq!(names(&o, o.sticky(10, 5)), ["Shop"]);
    }

    #[test]
    fn edits_move_the_rows_and_the_chain_follows() {
        let mut o = sample();
        o.shift(RowEdit { start: (1, 0), old_end: (1, 0), new_end: (3, 0) });
        assert_eq!(names(&o, o.chain(7)), ["Shop", "open"]);
        assert_eq!(names(&o, o.chain(18)), ["Shop", "close", "inner"]);
        assert_eq!(o.node(0).end, 32);
    }

    #[test]
    fn rows_inside_a_removed_span_are_reported_removed() {
        let e = RowEdit { start: (4, 2), old_end: (6, 1), new_end: (4, 2) };
        assert_eq!(map_row(3, e), (3, true));
        assert_eq!(map_row(5, e), (4, false));
        assert_eq!(map_row(8, e), (6, true));
    }

    #[test]
    fn indentation_is_read_from_the_text() {
        assert_eq!(detect_indent("fn a() {\n    b();\n    if c {\n        d();\n    }\n}\n"), (4, true));
        assert_eq!(detect_indent("a:\n  b:\n    c: 1\n  d: 2\n"), (2, true));
        assert_eq!(detect_indent("func a() {\n\tb()\n\tif c {\n\t\td()\n\t}\n}\n"), (4, false));
        assert_eq!(detect_indent("one\ntwo\n"), (4, true));
        assert_eq!(indent_label(4, true), "4 spaces");
        assert_eq!(indent_label(4, false), "Tab (4)");
    }

    #[test]
    fn siblings_share_a_parent() {
        let outline = Outline::new(&[
            item(
                "a",
                SymbolKind::Struct,
                0,
                9,
                vec![item("x", SymbolKind::Method, 1, 3, vec![]), item("y", SymbolKind::Method, 4, 8, vec![])],
            ),
            item("b", SymbolKind::Function, 10, 12, vec![]),
        ]);
        assert_eq!(outline.siblings(1), [1, 2]);
        assert_eq!(outline.siblings(3), [0, 3]);
    }
}
