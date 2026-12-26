//! Smart keys in Python: `self` or `cls` when `(` follows the name of a method, and Enter in the middle of a
//! statement, which keeps it one statement.

use super::{Change, parsed};
use std::ops::Range;
use tree_sitter::Node;

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

fn ancestors(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    std::iter::successors(Some(node), |n| n.parent())
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    (0..node.child_count()).filter_map(|i| node.child(i as u32)).collect()
}

/// The first parameter of the method whose name (or type parameters) the `(` typed before `at` follows. `rest` is
/// where the text goes on after what typing put there, the closing `)` included.
pub fn first_parameter(text: &str, at: usize, rest: usize) -> Option<&'static str> {
    let pos = at.checked_sub(1)?;
    let start = line_start(text, pos);
    let head = text[start..pos].trim_start();
    let head = head.strip_prefix("async").map_or(head, str::trim_start);
    let (end, after) = (line_end(text, rest), text[rest..].trim_start_matches([' ', '\t']));
    if !head.starts_with("def")
        || after.starts_with('(')
        || after.starts_with(|c: char| c == '_' || c.is_alphanumeric())
    {
        return None;
    }
    // The line as it will read, so that the parser sees a whole method.
    let below = text[end..].lines().skip(1).find(|l| !l.trim().is_empty()).unwrap_or("");
    let indent = |l: &str| l.len() - l.trim_start().len();
    let body = if indent(below) > indent(&text[start..end]) { "" } else { " pass" };
    let whole = format!("{}(x):{body}{}", &text[..pos], &text[end..]);
    parsed("python", &whole, |root| {
        let node = root.descendant_for_byte_range(pos, pos + 1)?;
        let parameters = ancestors(node).find(|n| n.kind() == "parameters" && n.start_byte() == pos)?;
        let method = parameters.parent().filter(|n| n.kind() == "function_definition")?;
        let name = &whole[method.child_by_field_name("name")?.byte_range()];
        let decorated = method.parent().filter(|p| p.kind() == "decorated_definition");
        // A method may sit in an `if` or `try` of the class body.
        let outer = ancestors(decorated.unwrap_or(method))
            .skip(1)
            .find(|n| matches!(n.kind(), "class_definition" | "function_definition"))?;
        if outer.kind() != "class_definition" {
            return None;
        }
        let decorators: Vec<&str> = decorated
            .into_iter()
            .flat_map(children)
            .filter(|n| n.kind() == "decorator")
            .map(|n| whole[n.byte_range()].trim_start_matches('@').trim())
            .map(|d| &d[..d.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.'))).unwrap_or(d.len())])
            .map(|d| d.rsplit('.').next().unwrap_or(d))
            .collect();
        if decorators.iter().any(|d| matches!(*d, "staticmethod" | "abstractstaticmethod")) {
            return None;
        }
        // Python passes the class to these without a decorator.
        let class = matches!(name, "__new__" | "__init_subclass__" | "__class_getitem__")
            || decorators.iter().any(|d| matches!(*d, "classmethod" | "abstractclassmethod"));
        Some(if class { "cls" } else { "self" })
    })
}

fn is_expression(kind: &str) -> bool {
    matches!(
        kind,
        "binary_operator"
            | "boolean_operator"
            | "comparison_operator"
            | "not_operator"
            | "unary_operator"
            | "named_expression"
            | "conditional_expression"
            | "lambda"
            | "await"
            | "call"
            | "attribute"
            | "subscript"
            | "concatenated_string"
            | "tuple"
            | "list"
            | "set"
            | "dictionary"
            | "list_comprehension"
            | "set_comprehension"
            | "dictionary_comprehension"
            | "generator_expression"
            | "parenthesized_expression"
    )
}

fn is_statement(kind: &str) -> bool {
    kind.ends_with("_statement")
        || matches!(kind, "function_definition" | "class_definition" | "decorator" | "case_clause")
}

/// Whether `pos` sits inside a pair of brackets that belongs to `node` itself.
fn inside_brackets(node: Node<'_>, pos: usize) -> bool {
    let mut depth = 0;
    for c in children(node).into_iter().take_while(|c| c.end_byte() <= pos) {
        match c.kind() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            _ => {}
        }
    }
    depth > 0
}

/// Whether the statement has a syntax error outside the block it introduces.
fn has_error(node: Node<'_>) -> bool {
    node.is_error()
        || node.is_missing()
        || node.has_error() && children(node).into_iter().any(|c| c.kind() != "block" && has_error(c))
}

/// Whether the parser read the statement as a whole: it ends one at syntax it does not know and starts another in
/// the middle of the line, which is no place for a parenthesis.
fn is_whole(text: &str, statement: Node<'_>) -> bool {
    let before = text[line_start(text, statement.start_byte())..statement.start_byte()].trim_end();
    let end = statement.start_byte() + text[statement.byte_range()].trim_end().len();
    let after = text[end..line_end(text, end)].trim_start();
    (before.is_empty() || before.ends_with([';', ':']))
        && (after.is_empty() || after.starts_with([';', '#']))
        && !has_error(statement)
}

/// The comma-separated values or names around the gap that are direct children of `statement`.
fn list_around(statement: Node<'_>, from: usize, to: usize) -> Option<Range<usize>> {
    let imported = statement.kind() == "import_from_statement";
    if !imported && statement.kind() != "expression_statement" {
        return None;
    }
    let all = children(statement);
    let first = if imported { all.iter().position(|c| c.kind() == "import")? + 1 } else { 0 };
    let list = &all[first..];
    let plain = |c: &Node<'_>| c.kind() == "," || if imported { c.kind() != "wildcard_import" } else { c.is_named() };
    let range = list.first()?.start_byte()..list.last()?.end_byte();
    (list.len() > 1 && list.iter().all(plain) && range.start < from && range.end > to).then_some(range)
}

/// Whether a backslash in code, not one in a string or a comment, joins lines of `range`.
fn has_backslash(root: Node<'_>, text: &str, range: &Range<usize>) -> bool {
    text[range.clone()].match_indices("\\\n").any(|(i, _)| {
        let at = range.start + i;
        root.descendant_for_byte_range(at, at + 1)
            .is_none_or(|n| !ancestors(n).any(|n| matches!(n.kind(), "string" | "comment")))
    })
}

fn columns(text: &str, tab: usize) -> usize {
    text.chars().fold(0, |col, c| if c == '\t' { col + tab - col % tab } else { col + 1 })
}

fn indent_of(line: &str, tab: usize) -> usize {
    columns(&line[..line.len() - line.trim_start().len()], tab)
}

/// The indentation of a file.
#[derive(Clone, Copy)]
pub struct Unit {
    pub tabs: bool,
    pub tab: usize,
    pub width: usize,
}

/// Enter in the middle of a statement: the expression around the caret goes in parentheses, or, without
/// `parentheses` or where they cannot go, the line ends with a backslash.
pub fn enter(text: &str, caret: usize, parentheses: bool, smart_indent: bool, unit: Unit) -> Option<Change> {
    let (start, end) = (line_start(text, caret), line_end(text, caret));
    let (before, after) = (text[start..caret].trim_end(), text[caret..end].trim_start());
    if before.is_empty() || after.is_empty() || after.starts_with('#') || before.ends_with('\\') {
        return None;
    }
    let (from, to) = (start + before.len(), end - after.len());
    let (range, column) = parsed("python", text, |root| {
        let (mut expression, mut list): (Option<Range<usize>>, Option<Range<usize>>) = (None, None);
        let gap = root.descendant_for_byte_range(from - 1, to + 1)?;
        for n in ancestors(gap) {
            if n.start_byte() >= from || n.end_byte() <= to {
                continue;
            }
            // Inside a word, a string or a comment, or where Python joins the lines itself.
            if n.child_count() == 0 || n.kind() == "string" || inside_brackets(n, from) {
                return None;
            }
            // Before the body of a one-line block.
            if children(n).iter().any(|c| c.kind() == "block" && c.start_byte() == to) {
                return None;
            }
            match n.kind() {
                "module" | "block" => return None,
                "expression_list" | "pattern_list" => list = Some(n.byte_range()),
                kind if is_expression(kind) => expression = Some(n.byte_range()),
                kind if is_statement(kind) => {
                    if !is_whole(text, n) {
                        return None;
                    }
                    let range = expression.or(list).or_else(|| list_around(n, from, to));
                    // An expression already continued with backslashes goes on with them.
                    let range = range.filter(|r| parentheses && !has_backslash(root, text, r));
                    let own = indent_of(&text[start..end], unit.tab);
                    let column = match &range {
                        _ if !smart_indent => own,
                        Some(r) => columns(&text[line_start(text, r.start)..r.start], unit.tab) + 1,
                        // A line below a backslash stays where that one is; the first one goes a level in, two under
                        // the header of a block, to set it off.
                        None if text[..start].ends_with("\\\n") => own,
                        None => {
                            let block = children(n).last().is_some_and(|c| c.kind() == "block");
                            let first = line_start(text, n.start_byte());
                            let levels = if block { 2 } else { 1 };
                            indent_of(&text[first..line_end(text, first)], unit.tab) + levels * unit.width
                        }
                    };
                    return Some((range, column));
                }
                _ => {}
            }
        }
        None
    })?;
    let indent =
        if unit.tabs { "\t".repeat(column / unit.tab) + &" ".repeat(column % unit.tab) } else { " ".repeat(column) };
    let line = format!("{}\n{indent}", if range.is_some() { "" } else { " \\" });
    let caret = from + line.len() + usize::from(range.is_some());
    let mut edits = vec![(from..to, line)];
    if let Some(r) = range {
        edits.insert(0, (r.start..r.start, "(".to_owned()));
        edits.push((r.end..r.end, ")".to_owned()));
    }
    Some(Change { edits, caret })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `(` at `|` adds, with the `)` the editor pairs it with.
    fn paren(marked: &str) -> Option<&'static str> {
        let at = marked.find('|').unwrap() + 1;
        first_parameter(&marked.replacen('|', "()", 1), at, at + 1)
    }

    #[test]
    fn a_method_takes_self_or_cls() {
        for text in [
            "class A:\n    def area|",
            "class A:\n    async def area|\n\n    x = 1\n",
            "class A:\n    def größe|",
            "class A:\n    def area|: pass\n",
            "class A:\n    def first[T]|\n",
            "class A(\n    B,\n):\n    \"\"\"Text\nat the margin.\n\"\"\"\n\n    def f|\n",
            "class A:\n    if DEBUG:\n        def f|\n",
            "def make():\n    class A:\n        def f|\n",
            "class A:\n    @staticmethod\n    def f(): pass\n\n    def g|",
            "class A:\n    @property\n    def f|",
            "class A:\n    @classmethods.register\n    def f|",
            "class A:\n    def f|\n        return 1\n",
        ] {
            assert_eq!(paren(text), Some("self"), "{text}");
        }
        for text in [
            "class A:\n    @classmethod\n    def f|",
            "class A:\n    @classmethod  # note\n    @cache\n    def f|",
            "class A:\n    def __new__|",
            "class A:\n    def __init_subclass__|",
            "class A:\n    @abc.abstractclassmethod\n    def f|",
        ] {
            assert_eq!(paren(text), Some("cls"), "{text}");
        }
        for text in [
            "class A:\n    @staticmethod\n    def f|",
            "class A:\n    @cache\n    @builtins.staticmethod\n    def f|",
            "def f|",
            "class A:\n    pass\n\ndef f|\n",
            "class A:\n    def g(self):\n        def f|\n",
            "class A:\n    x = f|\n",
            "class A:\n    def g(self, x=f|): pass\n",
            "class A:\n    def g(self) -> f|: pass\n",
            "class A:\n    class B|\n",
            "class A:\n    # def f|\n",
            "class A:\n    s = \"\"\"\n    def f|\n\"\"\"\n",
            "class A:\n    def f|(self): pass\n",
            "class A:\n    def f|oo\n",
        ] {
            assert_eq!(paren(text), None, "{text}");
        }
    }

    const SPACES: Unit = Unit { tabs: false, tab: 4, width: 4 };

    fn pressed(marked: &str, parentheses: bool, smart: bool, unit: Unit) -> Option<String> {
        let (at, text) = (marked.find('|').unwrap(), marked.replacen('|', "", 1));
        enter(&text, at, parentheses, smart, unit).map(|c| c.marked(&text))
    }

    #[test]
    fn enter_parenthesizes_the_expression() {
        for (before, after) in [
            ("x = a + |b", "x = (a +\n     |b)"),
            ("x = a+|b", "x = (a+\n     |b)"),
            ("query.all()|.first()", "(query.all()\n |.first())"),
            ("x = a * b + c| if d else e", "x = (a * b + c\n     |if d else e)"),
            ("f = lambda a, b: a + |b", "f = (lambda a, b: a +\n     |b)"),
            ("x = 'a' |'b'", "x = ('a'\n     |'b')"),
            ("if a and |b:\n    pass", "if (a and\n    |b):\n    pass"),
            ("def f():\n    return a and |b", "def f():\n    return (a and\n            |b)"),
            ("if a: x = b + |c", "if a: x = (b +\n           |c)"),
            ("x = a + |b; y = 1", "x = (a +\n     |b); y = 1"),
            ("x = a + |b  # why", "x = (a +\n     |b)  # why"),
            ("return a, |b", "return (a,\n        |b)"),
            ("a, |b", "(a,\n |b)"),
            ("for k, v in a, |b:\n    pass", "for k, v in (a,\n             |b):\n    pass"),
            ("a, |b = c, d", "(a,\n |b) = c, d"),
            ("a, b = c, |d", "a, b = (c,\n        |d)"),
            ("from m import a, |b as c", "from m import (a,\n               |b as c)"),
            ("assert a and |b, c", "assert (a and\n        |b), c"),
            ("x: a.|b = 1", "x: (a.\n    |b) = 1"),
            ("x = f(a,  # \\\n  b) + |c", "x = (f(a,  # \\\n  b) +\n     |c)"),
            ("async for a in b + |c:\n    pass", "async for a in (b +\n                |c):\n    pass"),
            ("x = f(\n    a,\n) + |b", "x = (f(\n    a,\n) +\n     |b)"),
        ] {
            assert_eq!(pressed(before, true, true, SPACES).as_deref(), Some(after), "{before}");
        }
        let tabs = Unit { tabs: true, tab: 4, width: 4 };
        assert_eq!(pressed("if a:\n\tx = b + |c", true, true, tabs).as_deref(), Some("if a:\n\tx = (b +\n\t\t |c)"));
        assert_eq!(
            pressed("if a:\n    x = b + |c", true, false, SPACES).as_deref(),
            Some("if a:\n    x = (b +\n    |c)")
        );
    }

    #[test]
    fn enter_ends_the_line_with_a_backslash() {
        for (before, after) in [
            ("x = |a + b", "x = \\\n    |a + b"),
            ("assert a, |b", "assert a, \\\n    |b"),
            ("with a as b, |c as d:\n    pass", "with a as b, \\\n        |c as d:\n    pass"),
            ("import a, |b", "import a, \\\n    |b"),
            ("from a |import *", "from a \\\n    |import *"),
            ("def f() |-> int:\n    pass", "def f() \\\n        |-> int:\n    pass"),
            ("def f():\n    global a, |b", "def f():\n    global a, \\\n        |b"),
            ("x = a + \\\n  b + |c", "x = a + \\\n  b + \\\n  |c"),
        ] {
            assert_eq!(pressed(before, true, true, SPACES).as_deref(), Some(after), "{before}");
        }
        assert_eq!(pressed("x = a + |b", false, true, SPACES).as_deref(), Some("x = a + \\\n    |b"));
        assert_eq!(pressed("from m import a, |b", false, true, SPACES).as_deref(), Some("from m import a, \\\n    |b"));
    }

    #[test]
    fn enter_only_breaks_the_line_elsewhere() {
        for text in [
            "f(a, |b)",
            "x = (a + |b)",
            "x[a, |b] = 1",
            "x = a + b|",
            "x = a +|",
            "x = a + b |# why",
            "if a:\n    |x = a + b",
            "x = a; |y = b",
            "if a: |x = b",
            "x = a + na|me",
            "a() |b()",
            "!ls -l a |b",
            "x = \"\"\"a |b\"\"\"",
            "x = f'{a + |b}'",
            "# a |b",
        ] {
            assert_eq!(pressed(text, true, true, SPACES), None, "{text}");
        }
    }
}
