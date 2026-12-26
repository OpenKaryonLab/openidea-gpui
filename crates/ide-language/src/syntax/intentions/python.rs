//! "Invert if statement" in Python: the condition is negated with De Morgan's laws and flipped comparisons, and the
//! branches change places. Without an `else`, the first branch becomes `pass`.

use super::{Ask, Intention};
use std::collections::HashSet;
use std::ops::Range;
use tree_sitter::Node;

pub(super) fn find(ask: &Ask, out: &mut Vec<Intention>) {
    let found = ask.caret().and_then(|caret| {
        let node = ask.node_at(caret, |n| n.kind() == "if_statement")?;
        inverted(ask, node, caret)
    });
    if let Some(edits) = found {
        out.push(ask.offer("Invert if statement", edits));
    }
}

fn inverted(ask: &Ask, node: Node, caret: usize) -> Option<Vec<(Range<usize>, String)>> {
    let text = ask.text;
    if node.has_error() {
        return None;
    }
    let (condition, body) = (node.child_by_field_name("condition")?, node.child_by_field_name("consequence")?);
    let mut cursor = node.walk();
    let others: Vec<Node> = node.children_by_field_name("alternative", &mut cursor).collect();
    let otherwise = match others.as_slice() {
        [] => None,
        [one] if one.kind() == "else_clause" => Some(*one),
        // Around an `elif`, another branch would run.
        _ => return None,
    };
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let row_at = |at: usize| starts.partition_point(|s| *s <= at) - 1;
    let last_row = |n: &Node| row_at(n.start_byte() + text[n.byte_range()].trim_end().len().max(1) - 1);
    let end_row = otherwise.map_or(last_row(&body), |e| e.start_position().row - 1);
    let caret_row = row_at(caret);
    if caret_row < node.start_position().row || caret_row > end_row {
        return None;
    }

    let then = Block::read(text, &starts, colon_row(node, &body)? + 1..end_row + 1)?;
    let (mut negated, _) = negate(condition, text);
    if condition.start_byte() == node.child(0)?.end_byte() && !negated.starts_with('(') {
        negated.insert(0, ' ');
    }
    let mut edits = vec![(condition.byte_range(), negated)];
    let Some(otherwise) = otherwise else {
        let first = starts[node.start_position().row];
        let base = &text[first..first + indent_of(&text[first..]).len()];
        edits.push((then.range.start..then.range.start, format!("{}pass\n{base}else:\n", then.indent)));
        return Some(edits);
    };
    let other_body = otherwise.child_by_field_name("body")?;
    let other = Block::read(text, &starts, colon_row(otherwise, &other_body)? + 1..last_row(&other_body) + 1)?;
    let mut in_string = HashSet::new();
    string_rows(node, &mut in_string);
    let moved = |from: &Block, to: &Block| from.indented(text, &starts, to.indent, &in_string);
    edits.push((then.range.clone(), moved(&other, &then)));
    edits.push((other.range.clone(), moved(&then, &other)));
    Some(edits)
}

/// The row of the colon before `body`; `None` when the body is on that line.
fn colon_row(owner: Node, body: &Node) -> Option<usize> {
    let mut cursor = owner.walk();
    let colon = owner.children(&mut cursor).find(|n| n.kind() == ":")?.start_position().row;
    (body.start_position().row > colon).then_some(colon)
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// The rows that start inside a string, whose indentation is part of its value.
fn string_rows(node: Node, rows: &mut HashSet<usize>) {
    if node.kind() == "string" {
        rows.extend(node.start_position().row + 1..=node.end_position().row);
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        string_rows(child, rows);
    }
}

/// The lines of a branch, without the blank ones around them.
struct Block<'a> {
    rows: Range<usize>,
    /// Without the last line break.
    range: Range<usize>,
    indent: &'a str,
}

fn line<'a>(text: &'a str, starts: &[usize], row: usize) -> &'a str {
    let end = starts.get(row + 1).map_or(text.len(), |next| next - 1);
    &text[starts[row]..end]
}

impl<'a> Block<'a> {
    fn read(text: &'a str, starts: &[usize], rows: Range<usize>) -> Option<Self> {
        let blank = |row: &usize| line(text, starts, *row).trim().is_empty();
        let first = rows.clone().find(|r| !blank(r))?;
        let last = rows.rev().find(|r| !blank(r))?;
        let code = (first..=last).map(|r| line(text, starts, r));
        let indent = indent_of(code.into_iter().find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))?);
        let range = starts[first]..starts[last] + line(text, starts, last).len();
        Some(Self { rows: first..last + 1, range, indent })
    }

    fn indented(&self, text: &str, starts: &[usize], to: &str, keep: &HashSet<usize>) -> String {
        let lines = self.rows.clone().map(|row| {
            let line = line(text, starts, row);
            match line.strip_prefix(self.indent) {
                Some(rest) if !keep.contains(&row) && !line.trim().is_empty() => format!("{to}{rest}"),
                _ => line.to_owned(),
            }
        });
        lines.collect::<Vec<_>>().join("\n")
    }
}

/// How tightly an expression binds.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Binds {
    Loose,
    Or,
    And,
    Not,
    Compare,
    Atom,
}

fn binds(node: Node, text: &str) -> Binds {
    match node.kind() {
        "boolean_operator" if operator(node, text) == Some("or") => Binds::Or,
        "boolean_operator" => Binds::And,
        "not_operator" => Binds::Not,
        "comparison_operator" => Binds::Compare,
        "conditional_expression" | "lambda" | "named_expression" | "yield" | "tuple" | "generator_expression" => {
            Binds::Loose
        }
        _ => Binds::Atom,
    }
}

fn operator<'a>(node: Node, text: &'a str) -> Option<&'a str> {
    Some(&text[node.child_by_field_name("operator")?.byte_range()])
}

/// The one expression in parentheses that they are not needed for: neither its kind nor a line break asks for them.
fn unwrapped<'t>(node: Node<'t>, text: &str) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    let inner = node.named_children(&mut cursor).find(|n| n.kind() != "comment")?;
    let plain = node.kind() == "parenthesized_expression" && !text[node.byte_range()].contains('\n');
    (plain && binds(inner, text) != Binds::Loose).then_some(inner)
}

/// The opposite of a condition. What stands between its parts, line breaks included, stays.
fn negate(node: Node, text: &str) -> (String, Binds) {
    let source = &text[node.byte_range()];
    match node.kind() {
        "parenthesized_expression" => {
            if let Some(inner) = unwrapped(node, text) {
                return negate(inner, text);
            }
            let mut cursor = node.walk();
            let inner = node.named_children(&mut cursor).find(|n| n.kind() != "comment");
            match inner.filter(|n| binds(*n, text) != Binds::Loose) {
                Some(inner) => {
                    let (before, after) = (node.start_byte()..inner.start_byte(), inner.end_byte()..node.end_byte());
                    (format!("{}{}{}", &text[before], negate(inner, text).0, &text[after]), Binds::Atom)
                }
                None => (format!("not {source}"), Binds::Not),
            }
        }
        "boolean_operator" => {
            let parts = (node.child_by_field_name("left"), node.child_by_field_name("operator"));
            let ((Some(left), Some(op)), Some(right)) = (parts, node.child_by_field_name("right")) else {
                return (format!("not ({source})"), Binds::Not);
            };
            let (word, own) = match &text[op.byte_range()] {
                "or" => ("and", Binds::And),
                _ => ("or", Binds::Or),
            };
            let side = |n: Node| {
                let (code, binds) = negate(n, text);
                if binds < own { format!("({code})") } else { code }
            };
            let gaps = [left.end_byte()..op.start_byte(), op.end_byte()..right.start_byte()].map(|r| &text[r]);
            (format!("{}{}{word}{}{}", side(left), gaps[0], gaps[1], side(right)), own)
        }
        "not_operator" => match node.child_by_field_name("argument") {
            Some(argument) => {
                let argument = unwrapped(argument, text).unwrap_or(argument);
                (text[argument.byte_range()].to_owned(), binds(argument, text))
            }
            None => (format!("not ({source})"), Binds::Not),
        },
        "comparison_operator" => {
            let mut cursor = node.walk();
            let operators: Vec<Node> = node.children_by_field_name("operators", &mut cursor).collect();
            let (Some(first), Some(last)) = (operators.first(), operators.last()) else {
                return (format!("not ({source})"), Binds::Not);
            };
            let written = text[first.start_byte()..last.end_byte()].split_whitespace().collect::<Vec<_>>().join(" ");
            let flipped = match written.as_str() {
                "==" => "!=",
                "!=" | "<>" => "==",
                "<" => ">=",
                "<=" => ">",
                ">" => "<=",
                ">=" => "<",
                "is" => "is not",
                "is not" => "is",
                "in" => "not in",
                "not in" => "in",
                // A chain: `a < b < c`.
                _ => return (format!("not ({source})"), Binds::Not),
            };
            let (before, after) = (node.start_byte()..first.start_byte(), last.end_byte()..node.end_byte());
            (format!("{}{flipped}{}", &text[before], &text[after]), Binds::Compare)
        }
        "identifier" | "call" | "attribute" | "subscript" | "string" | "integer" | "float" | "true" | "false"
        | "none" => (format!("not {source}"), Binds::Not),
        _ => (format!("not ({source})"), Binds::Not),
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::text;

    const TITLE: &str = "Invert if statement";

    fn condition(source: &str) -> String {
        let out = text("python", &format!("i|f {source}:\n    a()\n"), TITLE).expect("an action");
        let end = out.find(":\n    pass\nelse:\n    a()\n").unwrap_or_else(|| panic!("{out}"));
        out[3..end].to_owned()
    }

    #[test]
    fn conditions_are_negated() {
        for (source, negated) in [
            ("a", "not a"),
            ("not a", "a"),
            ("nothing", "not nothing"),
            ("a.b(c)[0]", "not a.b(c)[0]"),
            ("a == b", "a != b"),
            ("a is not None", "a is None"),
            ("a not in b", "a in b"),
            ("a < b", "a >= b"),
            ("a < b < c", "not (a < b < c)"),
            ("a and b", "not a or not b"),
            ("a or b or c", "not a and not b and not c"),
            ("a and b or c", "(not a or not b) and not c"),
            ("(a or b) and c", "not a and not b or not c"),
            ("not (a and b)", "a and b"),
            ("not (a and b) or c", "a and b and not c"),
            ("(a == 1)", "a != 1"),
            ("a + b", "not (a + b)"),
            ("a or b if c else d", "not (a or b if c else d)"),
            ("(n := f())", "not (n := f())"),
            ("not (n := f())", "(n := f())"),
            ("lambda: a or b", "not (lambda: a or b)"),
            ("(\n    a  # why\n    and b\n)", "(\n    not a  # why\n    or not b\n)"),
            ("a == 1 and \\\n    b", "a != 1 or \\\n    not b"),
            ("x == ' or '", "x != ' or '"),
        ] {
            assert_eq!(condition(source), negated, "{source}");
        }
        assert_eq!(text("python", "if|(a):\n    b\n", TITLE).as_deref(), Some("if not a:\n    pass\nelse:\n    b\n"));
    }

    #[test]
    fn the_branches_change_places() {
        assert_eq!(
            text("python", "def f():\n    if a:  # c\n        # first\n        x|()\n\n    else:\n      s = '''\n  t'''\n      y()\n    z()\n", TITLE)
                .as_deref(),
            Some("def f():\n    if not a:  # c\n        s = '''\n  t'''\n        y()\n\n    else:\n      # first\n      x()\n    z()\n")
        );
        assert_eq!(
            text("python", "for a in b:\n    if a:\n        x()\n        |y()\n    z()\n", TITLE).as_deref(),
            Some("for a in b:\n    if not a:\n        pass\n    else:\n        x()\n        y()\n    z()\n")
        );
    }

    #[test]
    fn other_ifs_stay() {
        for marked in [
            "if |a:\n    x()\nelif b:\n    y()\nelse:\n    z()\n",
            "if |a: x()\n",
            "if |a:\n    x()\nelse: y()\n",
            "if a:\n    x()\nelse:\n    |y()\n",
            "if a:\n    x()\n|z()\n",
            "if |a b:\n    x()\n",
            "x = 1 i|f a else 2\n",
        ] {
            assert_eq!(text("python", marked, TITLE), None, "{marked}");
        }
    }
}
