//! PyCharm's Python rewrites at the caret, as the web version's `semantic/python/{collections,deMorgan,conditional,
//! splitIf,dictForm,lambdaToFunction,flipComparison}.ts`: converting a literal between list, tuple and set,
//! De Morgan's laws, a conditional expression as if/else, splitting and joining an `if`, a dict literal
//! as `dict()` and back, a lambda as a function, and flipping a comparison.

use super::python_intentions::{PythonIntention, each, first_statement, indent_at, line_end, line_start, slice};
use super::rewrites::{
    Edit, ancestors, child_of_kind, children, ends_in_word, is_blank, is_word, operands, rewrite, sides,
    starts_with_word,
};
use std::collections::HashSet;
use std::ops::Range;
use tree_sitter::{Node, Tree};

/// Every rewrite that applies with the caret at `at`; `unit` is one indent level.
pub(super) fn rewrites(tree: &Tree, text: &str, at: usize, unit: &str) -> Vec<PythonIntention> {
    let sides = sides(tree, at);
    let mut out = collections(&sides, text, at);
    out.extend(de_morgan(&sides, text, at));
    out.extend(conditional(&sides, text, at, unit));
    out.extend(split_and_join(&sides, text, at, unit));
    out.extend(dict_form(tree, &sides, text, at));
    out.extend(lambda_to_function(&sides, text, unit));
    out.extend(flip_comparison(&sides, text, at));
    out
}

fn unparenthesized(mut node: Node) -> Node {
    while node.kind() == "parenthesized_expression" {
        let Some(inner) = operands(node).first().copied() else { break };
        node = inner;
    }
    node
}

fn has_comment(root: Node, range: Range<usize>) -> bool {
    let mut found = false;
    each(root, &mut |n| {
        found |= n.kind() == "comment" && range.contains(&n.start_byte());
        !found && n.start_byte() < range.end && n.end_byte() > range.start
    });
    found
}

// Convert list to tuple and its siblings.

const LITERALS: [&str; 3] = ["list", "tuple", "set"];

fn collections(sides: &[Node], text: &str, at: usize) -> Vec<PythonIntention> {
    literal_at(sides).and_then(|literal| convert_literal(literal, text, at)).unwrap_or_default()
}

/// The innermost list, tuple or set around the caret; a dictionary, comprehension or target in between hides it.
fn literal_at<'t>(sides: &[Node<'t>]) -> Option<Node<'t>> {
    for side in sides {
        for node in ancestors(*side) {
            if LITERALS.contains(&node.kind()) {
                return Some(node);
            }
            if matches!(node.kind(), "list_pattern" | "tuple_pattern") {
                return None;
            }
            if node.kind() == "dictionary" || is_comprehension(node) {
                break;
            }
        }
    }
    None
}

fn is_comprehension(node: Node) -> bool {
    node.kind().ends_with("_comprehension") || node.kind() == "generator_expression"
}

/// `node`, or the outermost of the parentheses and tuples it is nested in.
fn outermost_tuple(node: Node) -> Node {
    let nested = |n: &Node| matches!(n.parent().map(|p| p.kind()), Some("parenthesized_expression" | "tuple"));
    ancestors(node).find(|n| !nested(n)).unwrap_or(node)
}

fn convert_literal(literal: Node, text: &str, at: usize) -> Option<Vec<PythonIntention>> {
    let outer = outermost_tuple(literal);
    let parent = outer.parent()?;
    let grandparent = parent.parent().map(|p| p.kind());
    // `del (a, b)`, `with a as (b, c)`, `except (A, B)` and `with (a, b)` need their kind of literal.
    if matches!(
        parent.kind(),
        "delete_statement" | "as_pattern_target" | "except_clause" | "except_group_clause" | "with_item"
    ) || (parent.kind() == "as_pattern"
        && matches!(grandparent, Some("except_clause" | "except_group_clause" | "with_item")))
    {
        return None;
    }
    if literal.parent().filter(|p| p.kind() == "subscript").and_then(|p| p.child_by_field_name("value")).is_some_and(
        |callee| {
            let name = slice(text, callee);
            name == "Callable" || name.ends_with(".Callable")
        },
    ) || ancestors(literal)
        .any(|n| matches!(n.kind(), "type" | "case_pattern" | "as_pattern_target" | "delete_statement" | "ERROR"))
    {
        return None;
    }
    let mut cursor = literal.walk();
    if literal.children(&mut cursor).any(|n| n.is_error() || n.is_missing()) {
        return None;
    }
    let elements = operands(literal);
    // `{}` is a dictionary, and in an f-string `{{` is a brace.
    let set =
        !elements.is_empty() && elements.iter().all(|e| hashable(*e)) && !text[..literal.start_byte()].ends_with('{');
    let tuple_only =
        parent.kind() == "set" || (parent.kind() == "pair" && parent.child_by_field_name("key") == Some(outer));
    let kind = literal.kind();
    let mut out = Vec::new();
    for to in LITERALS {
        if to == kind || (to != "tuple" && tuple_only) || (to == "set" && !set) {
            continue;
        }
        let (open, close) = match to {
            "list" => ("[", "]"),
            "tuple" => ("(", ")"),
            _ => ("{", "}"),
        };
        let (from, end) = (literal.start_byte(), literal.end_byte());
        let mut edits = vec![(from..from + 1, open.to_owned()), (end - 1..end, close.to_owned())];
        if let [only] = elements[..] {
            let after = only.end_byte();
            let comma = child_of_kind(literal, ",");
            let rest = text[after..end - 1].trim_start();
            if to == "tuple" && comma.is_none() {
                edits.push((after..after, ",".into()));
            } else if kind == "tuple" && rest.strip_prefix(',').is_some_and(is_blank) {
                // A comma that ends its line stays, as in any list written one element per line.
                edits.push((after..end - 1, String::new()));
            }
        }
        out.push(rewrite(format!("Convert {kind} to {to}"), edits, at));
    }
    Some(out)
}

/// Whether `element` can be in a set, as far as its literals tell.
fn hashable(element: Node) -> bool {
    match element.kind() {
        "list" | "set" | "dictionary" | "list_comprehension" | "set_comprehension" | "dictionary_comprehension" => {
            false
        }
        "tuple" | "parenthesized_expression" => operands(element).into_iter().all(hashable),
        _ => true,
    }
}

// Replace 'and' with 'or'.

fn is_logical(node: Node) -> bool {
    matches!(node.kind(), "boolean_operator" | "not_operator")
}

fn operator_of(node: Node) -> Option<&'static str> {
    (node.kind() == "boolean_operator").then(|| node.child_by_field_name("operator").map(|o| o.kind())).flatten()
}

fn opposite(operator: &str) -> &'static str {
    if operator == "and" { "or" } else { "and" }
}

/// The `a and b and c` that is `node`: its operands and the operators between them.
fn chain<'t>(node: Node<'t>, operator: &str, parts: &mut Vec<Node<'t>>, operators: &mut Vec<Node<'t>>) {
    if operator_of(node) == Some(operator)
        && let (Some(left), Some(token), Some(right)) =
            (node.child_by_field_name("left"), node.child_by_field_name("operator"), node.child_by_field_name("right"))
    {
        chain(left, operator, parts, operators);
        operators.push(token);
        chain(right, operator, parts, operators);
    } else {
        parts.push(node);
    }
}

fn chain_of<'t>(node: Node<'t>) -> (Vec<Node<'t>>, Vec<Node<'t>>) {
    let (mut parts, mut operators) = (Vec::new(), Vec::new());
    chain(node, operator_of(node).unwrap_or_default(), &mut parts, &mut operators);
    (parts, operators)
}

fn negated_comparison(operator: &str) -> Option<&'static str> {
    Some(match operator {
        "==" => "!=",
        "!=" | "<>" => "==",
        "is" => "is not",
        "is not" => "is",
        "in" => "not in",
        "not in" => "in",
        _ => return None,
    })
}

/// The operator of a comparison of two operands.
fn comparison(node: Node) -> Option<Node> {
    let children = children(node);
    (node.kind() == "comparison_operator" && children.len() == 3).then(|| children[1])
}

/// Whether the value is always `True` or `False`; with `opposite`, whether that of its negated form is. `==` and `<`
/// may give an array or an SQL clause, which has no truth value, so they count only where the code asks for it
/// already (`tested`), as for all but the last part of an `and`.
fn is_boolean(node: Node, opposite: bool, tested: bool) -> bool {
    match node.kind() {
        "parenthesized_expression" => operands(node).first().is_some_and(|n| is_boolean(*n, opposite, tested)),
        "not_operator" => !opposite || node.child_by_field_name("argument").is_some_and(|n| is_boolean(n, false, true)),
        "boolean_operator" => {
            let (parts, _) = chain_of(node);
            let last = parts.len() - 1;
            parts.iter().enumerate().all(|(i, p)| is_boolean(*p, opposite, tested || i < last))
        }
        "true" | "false" => true,
        "comparison_operator" => {
            opposite || tested || children(node).get(1).is_some_and(|o| o.kind().starts_with(char::is_alphabetic))
        }
        _ => opposite,
    }
}

/// From the `not` to what it negates; a comment or line break in between stays.
fn drop_not(text: &str, not: Node) -> Edit {
    let after = not.start_byte() + "not".len();
    let space = text[after..].len() - text[after..].trim_start_matches([' ', '\t']).len();
    (not.start_byte()..after + space, String::new())
}

/// The edits that turn `node` into its opposite.
fn negate(text: &str, node: Node, edits: &mut Vec<Edit>) {
    let insert = |at: usize, s: &str| (at..at, s.to_owned());
    match node.kind() {
        "not_operator" => edits.push(drop_not(text, node)),
        "parenthesized_expression" => match operands(node).first() {
            Some(inner)
                if is_logical(*inner) || matches!(inner.kind(), "comparison_operator" | "parenthesized_expression") =>
            {
                negate(text, *inner, edits)
            }
            _ => edits.push(insert(node.start_byte(), "not ")),
        },
        "boolean_operator" => {
            let (parts, operators) = chain_of(node);
            let to = opposite(operator_of(node).unwrap_or_default());
            edits.extend(operators.iter().map(|o| (o.byte_range(), to.to_owned())));
            for part in parts {
                // The `and` in `a and b or c` becomes the looser operator.
                let looser = operator_of(part) == Some("and");
                if looser {
                    edits.push(insert(part.start_byte(), "("));
                }
                negate(text, part, edits);
                if looser {
                    edits.push(insert(part.end_byte(), ")"));
                }
            }
        }
        _ => match comparison(node).and_then(|o| Some((o, negated_comparison(o.kind())?))) {
            // `a < b` isn't the opposite of `a >= b` for sets or NaN, and `a == b == c` has none.
            Some((operator, to)) => edits.push((operator.byte_range(), to.to_owned())),
            None => edits.push(insert(node.start_byte(), "not ")),
        },
    }
}

/// `edits` in document order, with a space where two words would meet, as in `(a)and(b)`.
fn spaced(text: &str, mut edits: Vec<Edit>) -> Vec<Edit> {
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    for i in 0..edits.len() {
        let joined = i.checked_sub(1).map(|p| &edits[p]).filter(|(r, s)| !s.is_empty() && r.end == edits[i].0.start);
        let before = match joined {
            Some((_, previous)) => ends_in_word(previous),
            None => ends_in_word(&text[..edits[i].0.start]),
        };
        if before && starts_with_word(&edits[i].1) {
            edits[i].1.insert(0, ' ');
        }
    }
    edits
}

fn de_morgan(sides: &[Node], text: &str, at: usize) -> Option<PythonIntention> {
    let token =
        *sides.iter().find(|n| matches!(n.kind(), "and" | "or" | "not") && n.parent().is_some_and(is_logical))?;
    let owner = token.parent()?;
    let logical = ancestors(owner).take_while(|n| is_logical(*n) || n.kind() == "parenthesized_expression");
    let outermost = logical.last()?;
    let broken = |n: Option<Node>| n.is_some_and(|n| n.is_error());
    if outermost.has_error() || broken(outermost.next_sibling()) || broken(outermost.prev_sibling()) {
        return None;
    }
    let chain = if token.kind() == "not" {
        let argument = owner.child_by_field_name("argument").filter(|n| n.kind() == "parenthesized_expression")?;
        operands(argument).first().copied().filter(|n| n.kind() == "boolean_operator")?
    } else {
        let same = |n: &Node| operator_of(*n) == Some(token.kind());
        ancestors(owner).take_while(same).last()?
    };
    let operator = operator_of(chain)?;
    let (parts, _) = chain_of(chain);
    // `not lambda: x` is not an expression.
    if parts.iter().any(|p| p.kind() == "lambda") {
        return None;
    }
    // Whether only the truthiness counts, as in a condition.
    let tested = |node: Node| {
        node != outermost
            && ancestors(node)
                .skip(1)
                .take_while(|n| n.id() != outermost.id())
                .chain([outermost])
                .any(|n| n.kind() == "not_operator")
            || matches!(outermost.prev_sibling().map(|n| n.kind()), Some("if" | "elif" | "while" | "assert"))
    };
    let not = chain
        .parent()
        .filter(|p| p.kind() == "parenthesized_expression")
        .and_then(|p| p.parent())
        .filter(|p| p.kind() == "not_operator" && chain != outermost);
    let mut edits = Vec::new();
    if let Some(not) = not {
        if !tested(not) && !is_boolean(chain, true, false) {
            return None;
        }
        unwrap(text, not, chain, &mut edits);
        negate(text, chain, &mut edits);
    } else {
        if !tested(chain) && !is_boolean(chain, false, false) {
            return None;
        }
        edits.push((chain.start_byte()..chain.start_byte(), "not (".into()));
        negate(text, chain, &mut edits);
        edits.push((chain.end_byte()..chain.end_byte(), ")".into()));
    }
    Some(rewrite(format!("Replace '{operator}' with '{}'", opposite(operator)), spaced(text, edits), at))
}

/// Takes the `not` and, where they aren't needed, the parentheses off `chain`.
fn unwrap(text: &str, not: Node, chain: Node, edits: &mut Vec<Edit>) {
    let Some(parens) = chain.parent() else { return };
    let (from, to) = (parens.start_byte(), parens.end_byte());
    let around = [&text[from + 1..chain.start_byte()], &text[chain.end_byte()..to - 1]];
    let outer = not.parent().filter(|p| is_logical(*p));
    let and = operator_of(chain) == Some("and");
    edits.push(drop_not(text, not));
    // Without them, a line break would end the statement, and `{{` in an f-string is a brace.
    let braces = text[..not.start_byte()].ends_with('{') && slice(text, chain).starts_with('{');
    if braces
        || around.iter().any(|s| !s.trim().is_empty())
        || slice(text, parens).contains('\n')
        || outer.is_some_and(|o| o.kind() == "not_operator" || (operator_of(o) == Some("and") && and))
    {
        return;
    }
    // `not (a and b)if c else d`
    let space = if starts_with_word(&text[to..]) { " " } else { "" };
    edits.push((from..chain.start_byte(), String::new()));
    edits.push((chain.end_byte()..to, space.into()));
}

// Transform conditional expression into if/else statement.

/// The leaves of `root` in `range`; a string counts as one.
fn tokens<'t>(root: Node<'t>, range: &Range<usize>, out: &mut Vec<Node<'t>>) {
    if root.end_byte() <= range.start || root.start_byte() >= range.end {
        return;
    }
    let inside = range.start <= root.start_byte() && root.end_byte() <= range.end;
    if inside && (root.child_count() == 0 || root.kind() == "string") {
        out.push(root);
        return;
    }
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        tokens(child, range, out);
    }
}

/// Whether a line break in `range` of `root` is only allowed by the parentheses around it.
fn needs_brackets(text: &str, root: Node, range: Range<usize>) -> bool {
    let (mut depth, mut end) = (0, range.start);
    let mut leaves = Vec::new();
    tokens(root, &range, &mut leaves);
    for leaf in leaves {
        let gap = &text[end..leaf.start_byte()];
        if depth == 0 && gap.match_indices('\n').any(|(i, _)| !gap[..i].ends_with('\\')) {
            return true;
        }
        match leaf.kind() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            _ => {}
        }
        end = leaf.end_byte();
    }
    false
}

/// `range` as written, in parentheses when it only spans lines thanks to the ones around it.
fn operand_text(text: &str, root: Node, range: Range<usize>) -> String {
    let own = &text[range.clone()];
    if needs_brackets(text, root, range) { format!("({own})") } else { own.to_owned() }
}

/// Whether `statement` has the start of its line to itself, also when a backslash joins the line before to it.
fn starts_its_line(text: &str, statement: Node) -> bool {
    let line = line_start(text, statement.start_byte());
    if !text[line..statement.start_byte()].trim().is_empty() {
        return false;
    }
    if !text[..line].ends_with("\\\n") {
        return true;
    }
    let mut root = statement;
    while let Some(parent) = root.parent() {
        root = parent;
    }
    root.descendant_for_byte_range(line - 2, line - 1).is_some_and(|n| n.kind() == "comment")
}

fn conditional(sides: &[Node], text: &str, at: usize, unit: &str) -> Option<PythonIntention> {
    let statement = sides.iter().flat_map(|s| ancestors(*s)).find(|n| match n.kind() {
        "return_statement" => true,
        "assignment" => n.parent().is_none_or(|p| p.kind() != "assignment"),
        _ => false,
    })?;
    let (value, target_end) = if statement.kind() == "return_statement" {
        (*operands(statement).first()?, statement.start_byte() + "return".len())
    } else {
        let mut last = statement;
        while let Some(next) = last.child_by_field_name("right").filter(|n| n.kind() == "assignment") {
            last = next;
        }
        (last.child_by_field_name("right")?, child_of_kind(last, "=")?.end_byte())
    };
    if at < value.start_byte() || at > value.end_byte() {
        return None;
    }
    // Only a value that is the conditional and nothing else: `a if c else b, d` is a tuple.
    let inner = unparenthesized(value);
    let [then, condition, otherwise] = operands(inner)[..] else { return None };
    if inner.kind() != "conditional_expression" || statement.has_error() {
        return None;
    }
    // Comments between the operands would have no place to go.
    let mut lost = false;
    each(statement, &mut |n| {
        lost |= n.kind() == "comment"
            && ![then, condition, otherwise].iter().any(|o| o.byte_range().contains(&n.start_byte()));
        true
    });
    let end = line_end(text, value.end_byte());
    let note = text[value.end_byte()..end].trim();
    if lost || !starts_its_line(text, statement) || !(note.is_empty() || note.starts_with('#')) {
        return None;
    }
    let from = statement.start_byte();
    let indent = indent_at(text, from);
    let mut target = text[from..target_end].to_owned();
    let mut declaration = String::new();
    if let Some(annotation) = statement.child_by_field_name("type") {
        // `x: int` goes first: repeating it is an error to type checkers, one branch alone hides it from the other.
        let name = statement.child_by_field_name("left")?;
        // Python evaluates `a[f()]` in `a[f()]: int` too, so only `x` and `self.x` can be written twice.
        let simple = |n: Node| n.kind() == "identifier";
        let plain = simple(name)
            || (name.kind() == "attribute"
                && name.child_by_field_name("object").is_some_and(simple)
                && !slice(text, name).contains(char::is_whitespace));
        let mut special = false;
        each(annotation, &mut |n| {
            special |= n.kind() == "identifier" && matches!(slice(text, n), "Final" | "TypeAlias");
            true
        });
        if special || !plain {
            return None;
        }
        declaration = format!("{}\n{indent}", &text[from..annotation.end_byte()]);
        target = format!("{} =", slice(text, name));
    }
    let [then, condition, otherwise] =
        [then, condition, otherwise].map(|o| operand_text(text, statement, o.byte_range()));
    let note = if note.is_empty() { String::new() } else { format!("  {note}") };
    let caret = from + declaration.len();
    let insert = format!(
        "{declaration}if {condition}:{note}\n{indent}{unit}{target} {then}\n{indent}else:\n{indent}{unit}{target} {otherwise}"
    );
    Some(PythonIntention {
        title: "Transform conditional expression into if/else statement".into(),
        edits: vec![(from..end, insert)],
        select: caret..caret,
        also: None,
    })
}

// Split into 2 'if' statements, Join two 'if' statements.

/// One `if` or `elif` of a statement.
struct Branch<'t> {
    keyword: Node<'t>,
    condition: Node<'t>,
    colon: usize,
    body: Node<'t>,
    /// No `elif` or `else` follows.
    last: bool,
}

fn branches(statement: Node) -> Vec<Branch> {
    let mut cursor = statement.walk();
    let alternatives: Vec<Node> = statement.children_by_field_name("alternative", &mut cursor).collect();
    let mut out = Vec::new();
    for (i, node) in std::iter::once(statement).chain(alternatives.iter().copied()).enumerate() {
        if node.kind() == "else_clause" {
            continue;
        }
        let found = (|| {
            Some(Branch {
                keyword: node.child(0)?,
                condition: node.child_by_field_name("condition")?,
                colon: child_of_kind(node, ":")?.start_byte(),
                body: node.child_by_field_name("consequence")?,
                last: i == alternatives.len(),
            })
        })();
        out.extend(found);
    }
    out
}

/// The end of the last line of `body`, with the comments below it that are indented deeper than its `if`.
fn body_end(text: &str, body: Node, base: &str) -> usize {
    let trimmed = body.start_byte() + slice(text, body).trim_end().len();
    let mut end = line_end(text, trimmed);
    let mut at = end;
    while at < text.len() {
        let line = &text[at + 1..line_end(text, at + 1)];
        let own = line.trim_start_matches([' ', '\t']);
        at += 1 + line.len();
        if own.trim().is_empty() {
            continue;
        }
        if !own.starts_with('#') || line.len() - own.len() <= base.len() {
            break;
        }
        end = at;
    }
    end
}

/// The non-blank lines after the one of `colon` up to `end`, without those that start inside a string.
fn body_lines(text: &str, root: Node, colon: usize, end: usize) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut at = line_end(text, colon) + 1;
    while at <= end && at <= text.len() {
        let line = at..line_end(text, at);
        at = line.end + 1;
        let inside = |n: Node| n.kind() == "string" && n.start_byte() < line.start && line.start < n.end_byte();
        let node = root.descendant_for_byte_range(line.start, (line.start + 1).min(root.end_byte()));
        if !text[line.clone()].trim().is_empty() && !node.is_some_and(|n| ancestors(n).any(inside)) {
            lines.push(line);
        }
    }
    lines
}

fn split_and_join(sides: &[Node], text: &str, at: usize, unit: &str) -> Vec<PythonIntention> {
    let mut out: Vec<PythonIntention> = Vec::new();
    for statement in sides.iter().flat_map(|s| ancestors(*s)).filter(|n| n.kind() == "if_statement") {
        if statement.has_error() {
            continue;
        }
        for branch in branches(statement) {
            for found in [split_if(text, &branch, statement, at, unit), join_if(text, &branch, statement, at)] {
                out.extend(found.filter(|f| out.iter().all(|o| o.title != f.title)));
            }
        }
    }
    out
}

/// Every `and` and `or` of a condition outside brackets, and whether it holds a lambda.
fn operators<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) -> bool {
    match node.kind() {
        "boolean_operator" => {
            out.extend(node.child_by_field_name("operator"));
            operands(node).into_iter().map(|n| operators(n, out)).filter(|loose| *loose).count() > 0
        }
        "not_operator" => node.child_by_field_name("argument").is_some_and(|n| operators(n, out)),
        kind => matches!(kind, "lambda" | "conditional_expression" | "named_expression"),
    }
}

fn split_if(text: &str, branch: &Branch, statement: Node, at: usize, unit: &str) -> Option<PythonIntention> {
    let Branch { keyword, condition, colon, body, last } = *branch;
    let content = unparenthesized(condition);
    let mut found = Vec::new();
    let loose = operators(content, &mut found);
    let operator = *found.iter().find(|n| n.start_byte() <= at && at <= n.end_byte())?;
    if loose || has_comment(statement, condition.byte_range()) {
        return None;
    }
    let and = operator.kind() == "and";
    if and && (!last || found.iter().any(|n| n.kind() == "or")) {
        return None;
    }
    let owner = operator.parent()?;
    let left_end = owner.child_by_field_name("left")?.end_byte();
    let right_start = owner.child_by_field_name("right")?.start_byte();
    let left = operand_text(text, content, content.start_byte()..left_end);
    let right = operand_text(text, content, right_start..content.end_byte());
    let base = indent_at(text, keyword.start_byte());
    let end = body_end(text, body, base);
    let header = keyword.end_byte()..condition.end_byte();
    let title = "Split into 2 'if' statements";
    if !and {
        // A `global` or `nonlocal` name can't be declared again after its use.
        let mut declares = false;
        each(body, &mut |n| {
            declares |= matches!(n.kind(), "global_statement" | "nonlocal_statement");
            !matches!(n.kind(), "function_definition" | "class_definition")
        });
        if declares {
            return None;
        }
        let copy = format!("\n{base}elif {right}{}", &text[colon..end]);
        return Some(rewrite(title, vec![(header, format!(" {left}")), (end..end, copy)], at));
    }
    let first = first_statement(body)?;
    let inline = line_start(text, first.start_byte()) == line_start(text, colon);
    let indent = indent_at(text, first.start_byte());
    if !inline && (!indent.starts_with(base) || indent == base) {
        return None;
    }
    let unit = if inline { unit } else { &indent[base.len()..] };
    let mut edits = vec![(header, format!(" {left}:\n{base}{unit}if {right}"))];
    if !inline {
        for line in body_lines(text, statement, colon, end) {
            let from = line.start + if text[line.clone()].starts_with(base) { base.len() } else { 0 };
            edits.push((from..from, unit.to_owned()));
        }
    }
    Some(rewrite(title, edits, at))
}

fn join_if(text: &str, outer: &Branch, statement: Node, at: usize) -> Option<PythonIntention> {
    let [only] = operands(outer.body)[..] else { return None };
    if !outer.last || only.kind() != "if_statement" {
        return None;
    }
    let inner = branches(only).into_iter().next().filter(|b| b.last)?;
    let header_end = line_end(text, inner.colon).min(first_statement(inner.body)?.start_byte());
    if at < outer.keyword.start_byte() || at > header_end {
        return None;
    }
    if has_comment(statement, outer.keyword.start_byte()..inner.colon) {
        return None;
    }
    let operand = |node: Node| {
        let mut found = Vec::new();
        let loose = operators(node, &mut found);
        let own = slice(text, node);
        if loose || found.iter().any(|n| n.kind() == "or") { format!("({own})") } else { own.to_owned() }
    };
    let base = indent_at(text, outer.keyword.start_byte());
    let indent = indent_at(text, inner.keyword.start_byte());
    if !indent.starts_with(base) {
        return None;
    }
    let joined = format!(" {} and {}", operand(outer.condition), operand(inner.condition));
    let mut edits = vec![(outer.keyword.end_byte()..inner.condition.end_byte(), joined)];
    for line in body_lines(text, statement, inner.colon, body_end(text, inner.body, base)) {
        if text[line.clone()].starts_with(indent) {
            edits.push((line.start + base.len()..line.start + indent.len(), String::new()));
        }
    }
    Some(rewrite("Join two 'if' statements", edits, at))
}

// Convert dict literal to dict constructor and back.

const KEYWORDS: &[&str] = &[
    "False",
    "None",
    "True",
    "and",
    "as",
    "assert",
    "async",
    "await",
    "break",
    "class",
    "continue",
    "def",
    "del",
    "elif",
    "else",
    "except",
    "finally",
    "for",
    "from",
    "global",
    "if",
    "import",
    "in",
    "is",
    "lambda",
    "nonlocal",
    "not",
    "or",
    "pass",
    "raise",
    "return",
    "try",
    "while",
    "with",
    "yield",
    "__debug__",
];

fn dict_form(tree: &Tree, sides: &[Node], text: &str, at: usize) -> Vec<PythonIntention> {
    type Form = (&'static str, &'static str, fn(&str, Node) -> Option<Vec<Edit>>);
    let forms: [Form; 2] = [
        ("call", "Convert dict constructor to dict literal", dict_literal),
        ("dictionary", "Convert dict literal to dict constructor", dict_call),
    ];
    let mut out = Vec::new();
    for (kind, title, convert) in forms {
        let found = sides.iter().filter_map(|side| ancestors(*side).find(|n| n.kind() == kind));
        let Some((node, edits)) = found.into_iter().find_map(|n| Some((n, convert(text, n)?))) else { continue };
        if !redefines_dict(tree, text, node) {
            out.push(rewrite(title, edits, at));
        }
    }
    out
}

/// Whether `node` is evaluated in the scope of a class body, as a method's default values and annotations are.
fn in_class_body(node: Node) -> bool {
    let mut child = node;
    for up in ancestors(node).skip(1) {
        match up.kind() {
            "class_definition" => return true,
            "function_definition" | "lambda" if up.child_by_field_name("body") == Some(child) => return false,
            _ => {}
        }
        child = up;
    }
    false
}

/// Whether the name `node` is given a value here, by any kind of statement or pattern.
fn is_binding(node: Node) -> bool {
    let Some(parent) = node.parent() else { return false };
    let is = |n: Node, field: &str, of: Node| of.child_by_field_name(field) == Some(n);
    match parent.kind() {
        "function_definition" | "class_definition" | "typed_default_parameter" | "default_parameter" => {
            return is(node, "name", parent);
        }
        "parameters" | "lambda_parameters" | "typed_parameter" | "splat_pattern" => return true,
        "aliased_import" => return is(node, "alias", parent),
        "dotted_name" => {
            let first = parent.named_child(0) == Some(node);
            let alone = parent.named_child_count() == 1;
            return match parent.parent() {
                Some(up) if up.kind() == "import_statement" => first,
                Some(up) if up.kind() == "import_from_statement" => !is(parent, "module_name", up),
                Some(up) if up.kind() == "case_pattern" => alone,
                _ => false,
            };
        }
        "type" => {
            // `type dict = int`, and the parameters of `def f[dict]()`.
            let named = |n: Node| n.kind() == "type_parameter";
            return parent
                .parent()
                .is_some_and(|up| named(up) || (up.kind() == "type_alias_statement" && is(parent, "left", up)));
        }
        "as_pattern" if node.prev_sibling().is_some_and(|p| p.kind() == "as") => return true,
        _ => {}
    }
    let mut target = node;
    while let Some(up) = target.parent() {
        match up.kind() {
            "pattern_list"
            | "tuple_pattern"
            | "list_pattern"
            | "list_splat_pattern"
            | "dictionary_splat_pattern"
            | "tuple"
            | "list"
            | "parenthesized_expression"
            | "list_splat" => target = up,
            "parameters" | "lambda_parameters" | "as_pattern_target" | "typed_parameter" => return true,
            "assignment" | "augmented_assignment" | "for_statement" | "for_in_clause" => return is(target, "left", up),
            "named_expression" => return is(target, "name", up),
            _ => return false,
        }
    }
    false
}

/// Whether the file gives the name `dict` a meaning of its own that could reach `node`.
fn redefines_dict(tree: &Tree, text: &str, node: Node) -> bool {
    let member = in_class_body(node);
    let mut found = false;
    each(tree.root_node(), &mut |n| {
        if n.kind() == "identifier" && slice(text, n) == "dict" && is_binding(n) {
            let parent = n.parent();
            let named = parent.filter(|p| matches!(p.kind(), "function_definition" | "class_definition"));
            let parameter = parent.is_some_and(|p| p.kind().ends_with("parameter") || p.kind().ends_with("parameters"));
            // A member, such as pydantic's `def dict(self)`, is only visible directly in the class body.
            found |= parameter || member || !in_class_body(named.unwrap_or(n));
        }
        !found
    });
    found
}

/// Whether Python renames the keyword argument `name` at `node`: `__a` in a class is `_Class__a`.
fn is_mangled(name: &str, node: Node) -> bool {
    name.starts_with("__") && !name.ends_with("__") && ancestors(node).any(|n| n.kind() == "class_definition")
}

/// The key, separator and value of every entry of `list`, or `None` when some entry differs.
fn entries<'t>(list: Node<'t>, kind: &str, fields: [&str; 2]) -> Option<Vec<[Node<'t>; 3]>> {
    if list.has_error() {
        return None;
    }
    let entry = |n: Node<'t>| {
        let separator = children(n).into_iter().find(|c| matches!(c.kind(), "=" | ":"))?;
        (n.kind() == kind).then_some([n.child_by_field_name(fields[0])?, separator, n.child_by_field_name(fields[1])?])
    };
    operands(list).into_iter().map(entry).collect()
}

fn dict_literal(text: &str, call: Node) -> Option<Vec<Edit>> {
    let callee = call.child_by_field_name("function")?;
    let arguments = call.child_by_field_name("arguments")?;
    if slice(text, callee) != "dict" || arguments.kind() != "argument_list" {
        return None;
    }
    // The braces and quotes would end up in the string.
    if !is_blank(&text[callee.end_byte()..arguments.start_byte()]) || ancestors(call).any(|n| n.kind() == "string") {
        return None;
    }
    let (start, end) = (arguments.start_byte(), arguments.end_byte());
    let mut edits = vec![(call.start_byte()..start + 1, "{".to_owned()), (end - 1..end, "}".to_owned())];
    for [name, sign, value] in entries(arguments, "keyword_argument", ["name", "value"])? {
        let key = slice(text, name);
        // Python reads identifiers in a normal form that other letters may not have.
        if !key.chars().all(is_normal) || is_mangled(key, call) {
            return None;
        }
        edits.push((name.byte_range(), format!("'{key}'")));
        let joined = is_blank(&text[name.end_byte()..sign.start_byte()]);
        let from = if joined { name.end_byte() } else { sign.start_byte() };
        let to = if sign.end_byte() == value.start_byte() { ": " } else { ":" };
        edits.push((from..sign.end_byte(), to.to_owned()));
    }
    Some(edits)
}

/// Whether Python keeps the letter as it is in a name: ASCII, Greek and Cyrillic without the compatibility forms.
fn is_normal(c: char) -> bool {
    c.is_ascii() || matches!(c, 'α'..='ω' | 'Α'..='Ω' | 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё')
}

fn dict_call(text: &str, dict: Node) -> Option<Vec<Edit>> {
    // `return{}` needs no space, `return dict()` does.
    let space = if ends_in_word(&text[..dict.start_byte()]) { " " } else { "" };
    let (start, end) = (dict.start_byte(), dict.end_byte());
    let mut edits = vec![(start..start + 1, format!("{space}dict(")), (end - 1..end, ")".to_owned())];
    let mut seen = HashSet::new();
    for [key, sign, value] in entries(dict, "pair", ["key", "value"])? {
        let quoted = slice(text, key).trim_start_matches(['u', 'U']);
        let name = ['\'', '"'].iter().find_map(|q| quoted.strip_prefix(*q)?.strip_suffix(*q))?;
        if key.kind() != "string"
            || !name.starts_with(|c: char| c.is_alphabetic() || c == '_')
            || !name.chars().all(|c| is_word(c) && is_normal(c))
            || KEYWORDS.contains(&name)
            || !seen.insert(name)
            || is_mangled(name, dict)
        {
            return None;
        }
        edits.push((key.byte_range(), name.to_owned()));
        let joined = is_blank(&text[key.end_byte()..sign.start_byte()]);
        let same_line = is_blank(&text[sign.end_byte()..value.start_byte()]);
        let from = if joined { key.end_byte() } else { sign.start_byte() };
        let to = if same_line { value.start_byte() } else { sign.end_byte() };
        edits.push((from..to, "=".to_owned()));
    }
    Some(edits)
}

// Convert lambda to function.

fn lambda_to_function(sides: &[Node], text: &str, unit: &str) -> Option<PythonIntention> {
    let lambda = sides
        .iter()
        .filter_map(|s| ancestors(*s).find(|n| n.is_named() && n.kind() == "lambda"))
        .max_by_key(|n| n.start_byte())?;
    let statement = ancestors(lambda).find(|n| n.parent().is_some_and(|p| matches!(p.kind(), "module" | "block")))?;
    let body = lambda.child_by_field_name("body")?;
    let parameters = lambda.child_by_field_name("parameters");
    // The `def` needs a line of its own, and a comment before the body has no place to go.
    if statement.has_error()
        || !starts_its_line(text, statement)
        || has_comment(lambda, lambda.start_byte()..body.start_byte())
    {
        return None;
    }
    let from = statement.start_byte();
    let indent = indent_at(text, from);
    let definition = |name: &str| {
        let parameters = parameters.map_or("", |p| slice(text, p).trim());
        let value = operand_text(text, lambda, body.byte_range());
        format!("def {name}({parameters}):\n{indent}{unit}return {value}")
    };
    let title = "Convert lambda to function".to_owned();
    let at = from + "def ".len();
    let assignment =
        statement.named_child(0).filter(|n| n.kind() == "assignment" && statement.named_child_count() == 1);
    let target = assignment
        .filter(|a| a.child_by_field_name("right") == Some(lambda) && a.child_by_field_name("type").is_none());
    if let Some(name) = target.and_then(|a| a.child_by_field_name("left")).filter(|n| n.kind() == "identifier") {
        // `a = lambda: 1; b()` keeps its line.
        if !text[statement.end_byte()..line_end(text, statement.end_byte())].trim_start().starts_with(';') {
            let edits = vec![(statement.byte_range(), definition(slice(text, name)))];
            return Some(PythonIntention { title, edits, select: at..at, also: None });
        }
    }
    if !can_move_above(text, lambda, parameters, statement) {
        return None;
    }
    let words: HashSet<&str> = text.split(|c| !is_word(c)).collect();
    let name = (0..)
        .map(|n| if n == 0 { "function".to_owned() } else { format!("function{n}") })
        .find(|n| !words.contains(n.as_str()))?;
    let insert = format!("{}\n{indent}", definition(&name));
    let used = lambda.start_byte() + insert.len();
    Some(PythonIntention {
        title,
        edits: vec![(from..from, insert), (lambda.byte_range(), name.clone())],
        select: used..used + name.len(),
        also: Some(at..at + name.len()),
    })
}

fn names_in<'a>(text: &'a str, node: Node, names: &mut HashSet<&'a str>) {
    each(node, &mut |n| {
        if n.kind() == "identifier" {
            names.insert(slice(text, n));
        }
        true
    });
}

/// Whether the lambda means the same in a `def` above `statement`, which evaluates its default values earlier.
fn can_move_above(text: &str, lambda: Node, parameters: Option<Node>, statement: Node) -> bool {
    // The names only visible inside the statement, and whether another lambda or a comprehension holds this one.
    let mut names = HashSet::new();
    let mut nested = false;
    for node in ancestors(lambda).skip(1) {
        if let Some(own) = node.child_by_field_name("type_parameters") {
            names_in(text, own, &mut names);
        }
        if node.kind() == "lambda" {
            nested = true;
            if let Some(own) = node.child_by_field_name("parameters") {
                names_in(text, own, &mut names);
            }
        }
        for clause in children(node).into_iter().filter(|n| n.kind() == "for_in_clause") {
            nested = true;
            if let Some(target) = clause.child_by_field_name("left") {
                names_in(text, target, &mut names);
            }
        }
        if node == statement {
            break;
        }
    }
    let assigns = text[statement.start_byte()..lambda.start_byte()].contains(":=")
        || text[lambda.end_byte()..statement.end_byte()].contains(":=");
    // Statements whose parts run repeatedly, conditionally or after others have bound names.
    let staged = matches!(
        statement.kind(),
        "if_statement" | "while_statement" | "with_statement" | "match_statement" | "try_statement"
    ) || text[..statement.start_byte()].trim_end().ends_with(';');
    for value in parameters.into_iter().flat_map(operands).filter_map(|p| p.child_by_field_name("value")) {
        let literal = matches!(value.kind(), "integer" | "float" | "none" | "true" | "false" | "ellipsis")
            || (value.kind() == "string" && child_of_kind(value, "interpolation").is_none());
        if !literal && (value.kind() != "identifier" || nested || assigns || staged) {
            return false;
        }
    }
    // Lambdas and comprehensions don't see the names of the class body they are in.
    let class = ancestors(statement).skip(1).find(|n| matches!(n.kind(), "function_definition" | "class_definition"));
    if nested && (assigns || class.is_some_and(|n| n.kind() == "class_definition")) {
        return false;
    }
    let mut used = HashSet::new();
    names_in(text, lambda, &mut used);
    names.is_disjoint(&used)
}

// Flip comparison.

fn flipped(operator: &str) -> Option<&'static str> {
    Some(match operator {
        "==" => "==",
        "!=" => "!=",
        "<>" => "<>",
        "<" => ">",
        ">" => "<",
        "<=" => ">=",
        ">=" => "<=",
        _ => return None,
    })
}

/// Whether `user` has a name that `binder` assigns, as in `(n := f()) > n // 2`.
fn uses_name_bound_in(text: &str, binder: Node, user: Node) -> bool {
    let mut bound = HashSet::new();
    each(binder, &mut |n| {
        if n.kind() == "named_expression" {
            bound.extend(n.child_by_field_name("name").map(|n| slice(text, n)));
        }
        true
    });
    let mut used = false;
    each(user, &mut |n| {
        let read = |p: Node| {
            p.child_by_field_name("attribute") != Some(n)
                && !(p.kind() == "keyword_argument" && p.child_by_field_name("name") == Some(n))
        };
        used |= n.kind() == "identifier" && bound.contains(slice(text, n)) && n.parent().is_none_or(read);
        !bound.is_empty() && !used
    });
    used
}

fn flip_comparison(sides: &[Node], text: &str, at: usize) -> Option<PythonIntention> {
    let comparable =
        |n: &Node| n.kind() == "comparison_operator" && children(*n).iter().any(|c| flipped(c.kind()).is_some());
    let node = sides.iter().find_map(|s| ancestors(*s).find(comparable))?;
    // `a < b < c` compares `b` twice, so neither half can be flipped alone.
    let [left, sign, right] = children(node)[..] else { return None };
    if [left, right].iter().any(|n| n.kind().starts_with("list_splat")) {
        return None;
    }
    let broken = |n: Option<Node>| n.is_some_and(|n| n.is_error());
    if node.has_error() || broken(node.prev_sibling()) || broken(node.next_sibling()) {
        return None;
    }
    // A field like `{a < b=}` prints its own source.
    if ancestors(node).any(|n| n.kind() == "ERROR" || (n.kind() == "interpolation" && child_of_kind(n, "=").is_some()))
    {
        return None;
    }
    // The other order would read the name before it is assigned, or assign it before it is read.
    if uses_name_bound_in(text, left, right) || uses_name_bound_in(text, right, left) {
        return None;
    }
    let to = flipped(sign.kind())?;
    let (mut first, mut last) = (slice(text, right).to_owned(), slice(text, left).to_owned());
    // `if(a)<b` would become `ifb>(a)`, and `{{` in an f-string is a brace.
    let before = &text[..left.start_byte()];
    if (ends_in_word(before) && starts_with_word(&first)) || (before.ends_with('{') && first.starts_with('{')) {
        first.insert(0, ' ');
    }
    if ends_in_word(&last) && starts_with_word(&text[right.end_byte()..]) {
        last.push(' ');
    }
    let title = if sign.kind() == to { format!("Flip '{to}'") } else { format!("Flip '{}' to '{to}'", sign.kind()) };
    let edits = vec![(left.byte_range(), first), (sign.byte_range(), to.to_owned()), (right.byte_range(), last)];
    Some(rewrite(title, edits, at))
}
