//! PhpStorm's PHP rewrites at the caret, as the web version's `semantic/php/{shortArray,arrowFunction,promoteProperty,
//! invertIf}.ts`: `array()` as `[]`, a closure as an arrow function and back, a property as a promoted constructor
//! parameter, and inverting an `if`.

use super::IntentionStyle;
use super::python_intentions::{each, indent_at, line_end, line_start, slice};
use super::rewrites::{
    Edit, Intention, all_children, ancestors, child_of_kind, children, ends_in_word, operands, rewrite, sides,
    starts_with_word,
};
use std::ops::Range;
use tree_sitter::{Node, Tree};

/// Every rewrite that applies with the caret at `at`.
pub(super) fn rewrites(tree: &Tree, text: &str, at: usize, style: &IntentionStyle) -> Vec<Intention> {
    let sides = sides(tree, at);
    let level: Option<f32> = style.php_level.as_deref().and_then(|l| l.parse().ok());
    let before = |version: f32| level.is_some_and(|l| l < version);
    let mut out = Vec::new();
    out.extend(short_array(&sides, text, at));
    out.extend(arrow_function(&sides, text, at, &style.unit, before(7.4)));
    if !before(8.0) {
        out.extend(promote_property(&sides, text, at, &style.unit));
    }
    out.extend(invert_if(&sides, text, at));
    out
}

fn is_comment(node: Node) -> bool {
    node.kind() == "comment"
}

/// The node of the keyword or bracket `kind` right in `node`.
fn token<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    child_of_kind(node, kind)
}

// Convert to short array syntax.

/// The keyword and parentheses of an `array(…)` literal; `None` for `[…]` and while the literal is incomplete.
fn traditional_array(node: Node) -> Option<[Node; 3]> {
    if node.kind() != "array_creation_expression" || node.has_error() {
        return None;
    }
    Some([token(node, "array")?, token(node, "(")?, token(node, ")")?])
}

fn short_array(sides: &[Node], text: &str, at: usize) -> Option<Intention> {
    let literal = sides.iter().find_map(|side| {
        let node = ancestors(*side).find(|n| traditional_array(*n).is_some())?;
        let [keyword, open, _] = traditional_array(node)?;
        (keyword.start_byte() <= at && at <= open.end_byte()).then_some(node)
    })?;
    let mut edits = Vec::new();
    each(literal, &mut |n| {
        if let Some([keyword, open, close]) = traditional_array(n) {
            // A comment may stand between the keyword and the parenthesis.
            let next = keyword.next_sibling().map_or(open.start_byte(), |n| n.start_byte());
            let gap = if text[keyword.end_byte()..next].trim().is_empty() { next } else { keyword.end_byte() };
            edits.push((keyword.start_byte()..gap, String::new()));
            edits.push((open.byte_range(), "[".into()));
            edits.push((close.byte_range(), "]".into()));
        }
        true
    });
    Some(rewrite("Convert to short array syntax", edits, at))
}

// Convert closure to arrow function and back.

const CLOSURE: &str = "anonymous_function";
const ARROW: &str = "arrow_function";

/// Variables that are the same in every scope.
const SUPERGLOBALS: &[&str] =
    &["$GLOBALS", "$_SERVER", "$_GET", "$_POST", "$_FILES", "$_COOKIE", "$_SESSION", "$_REQUEST", "$_ENV", "$this"];

/// Declarations with variables of their own, unreachable from the code around them.
fn has_own_scope(node: Node) -> bool {
    matches!(node.kind(), "function_definition" | "property_hook" | "declaration_list" | "enum_declaration_list")
}

/// Names in the order they were met.
#[derive(Default)]
struct Names(Vec<String>);

impl Names {
    fn add(&mut self, name: &str) {
        if !SUPERGLOBALS.contains(&name) && !self.has(name) {
            self.0.push(name.to_owned());
        }
    }

    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|n| n == name)
    }
}

/// The name in `"${name}"` or `"${name[0]}"`; `None` for a computed one, such as `"${$n}"`.
fn interpolated_name<'a>(node: Node, text: &'a str) -> Option<&'a str> {
    let inner = operands(node).first().copied()?;
    let name = if inner.kind() == "subscript_expression" { inner.named_child(0)? } else { inner };
    (name.kind() == "name").then(|| slice(text, name))
}

/// Adds the local variables `node` uses in its own scope, leaving out nodes `skip` says no to.
fn add_variables(node: Node, text: &str, out: &mut Names, skip: &dyn Fn(Node) -> bool) {
    if has_own_scope(node) || skip(node) {
        return;
    }
    match node.kind() {
        "variable_name" => {
            // `A::$name` is a property, but `A::$name()` calls the method `$name` holds.
            let property = node.parent().is_some_and(|p| {
                p.kind() == "property_element"
                    || (p.kind() == "scoped_property_access_expression" && p.child_by_field_name("name") == Some(node))
            });
            if !property {
                out.add(slice(text, node));
            }
        }
        CLOSURE => {
            if let Some(uses) = child_of_kind(node, "anonymous_function_use_clause") {
                add_variables(uses, text, out, skip);
            }
        }
        ARROW => {
            let mut body = Names::default();
            if let Some(value) = node.child_by_field_name("body") {
                add_variables(value, text, &mut body, skip);
            }
            let own = parameters(node, text);
            body.0.iter().filter(|n| !own.has(n)).for_each(|n| out.add(n));
        }
        kind => {
            if kind == "dynamic_variable_name"
                && let Some(name) = interpolated_name(node, text)
            {
                out.add(&format!("${name}"));
            }
            operands(node).into_iter().for_each(|child| add_variables(child, text, out, skip));
        }
    }
}

fn parameters(function: Node, text: &str) -> Names {
    let mut out = Names::default();
    if let Some(list) = function.child_by_field_name("parameters") {
        add_variables(list, text, &mut out, &|_| false);
    }
    out
}

fn contains(node: Node, other: Node) -> bool {
    node.start_byte() <= other.start_byte() && other.end_byte() <= node.end_byte()
}

/// The variable written by an assignment whose value contains the function, so set only after that is created.
fn assigned_after(node: Node) -> Option<Node> {
    if node.kind() != "assignment_expression" {
        return None;
    }
    let mut target = node.child_by_field_name("left")?;
    while target.kind() == "subscript_expression" {
        target = target.named_child(0)?;
    }
    matches!(target.kind(), "variable_name" | "list_literal" | "array_creation_expression").then_some(target)
}

/// The variables of the code around `function` that may be set where it is created: named before it, or anywhere in
/// a loop around it. The flag is false when there can be others: a file shares the variables of the one that
/// includes it, and `extract()` names none.
fn surrounding_variables(function: Node, text: &str) -> (Names, bool) {
    let mut names = Names::default();
    let mut scope = function;
    let mut outer_loop = None;
    let mut later = Vec::new();
    while let Some(parent) = scope.parent().filter(|p| !has_own_scope(*p)) {
        scope = parent;
        if scope.kind() == CLOSURE {
            break;
        }
        if matches!(scope.kind(), "for_statement" | "foreach_statement" | "while_statement" | "do_statement") {
            outer_loop = Some(scope);
        }
        later.extend(assigned_after(scope));
        if scope.kind() == ARROW {
            parameters(scope, text).0.iter().for_each(|n| names.add(n));
        }
    }
    // Coming from the body of a function or property hook, the parent is the one with the parameters.
    if let Some(parent) = scope.parent().filter(|p| matches!(p.kind(), "function_definition" | "property_hook")) {
        scope = parent;
    }
    if scope.kind() == "property_hook" && scope.child_by_field_name("parameters").is_none() {
        let name = child_of_kind(scope, "name").map(|n| slice(text, n).to_ascii_lowercase());
        if name.as_deref() == Some("set") {
            names.add("$value");
        }
    }
    // What another arrow function sets stays inside it.
    let apart = |n: Node| n.kind() == ARROW && !contains(n, function);
    let unset = |n: Node| n.start_byte() >= function.start_byte() || later.iter().any(|t| contains(*t, n));
    for child in operands(scope) {
        add_variables(child, text, &mut names, &|n| apart(n) || unset(n));
    }
    if let Some(outer) = outer_loop {
        add_variables(outer, text, &mut names, &|n| apart(n) || n == function);
    }
    let in_function = scope.kind() != "program" && scope.parent().is_some();
    (names, in_function && !uses_variables_by_name(scope, text))
}

/// Whether `node` contains code that reaches variables by name, so what it uses can't be told from its text.
fn uses_variables_by_name(node: Node, text: &str) -> bool {
    let mut found = false;
    each(node, &mut |n| {
        found |= match n.kind() {
            "dynamic_variable_name" => interpolated_name(n, text).is_none(),
            "include_expression" | "include_once_expression" | "require_expression" | "require_once_expression" => true,
            "function_call_expression" => n.child_by_field_name("function").is_some_and(|f| {
                let name = slice(text, f).trim_start_matches('\\').to_ascii_lowercase();
                matches!(name.as_str(), "compact" | "extract" | "get_defined_vars" | "eval" | "parse_str")
            }),
            _ => false,
        };
        !found
    });
    found
}

/// `text` without the comments and spaces at its end.
fn before_comments(mut text: &str) -> &str {
    loop {
        text = text.trim_end();
        if text.ends_with("|>") {
            return text;
        }
        if text.ends_with("*/") {
            let Some(start) = text.rfind("/*") else { return text };
            text = &text[..start];
            continue;
        }
        let line = &text[line_start(text, text.len())..];
        let Some(comment) = line.find("//").or_else(|| line.find('#')) else { return text };
        text = &text[..text.len() - line.len() + comment];
    }
}

/// Whether the function can be swapped for the other kind without parentheses. The body of an arrow function runs on
/// through any operator after it, and `|>` takes no bare arrow function.
fn stands_alone(function: Node, text: &str) -> bool {
    let after = text[function.end_byte()..].trim_start();
    let ends = after.starts_with([',', ';', ')', ']', '}']) || after.starts_with("?>");
    if !(ends || (after.starts_with(':') && !after.starts_with("::"))) {
        return false;
    }
    if before_comments(&text[..function.start_byte()]).ends_with("|>") {
        return false;
    }
    // Only a constant expression may stand there: PHP 8.5 allows a static closure, but no arrow function.
    !ancestors(function).skip(1).take_while(|n| !matches!(n.kind(), "compound_statement" | "property_hook")).any(|n| {
        matches!(
            n.kind(),
            "property_declaration"
                | "const_declaration"
                | "simple_parameter"
                | "property_promotion_parameter"
                | "attribute"
                | "enum_case"
        )
    })
}

fn is_string(node: Node) -> bool {
    matches!(node.kind(), "string" | "encapsed_string" | "heredoc" | "nowdoc" | "shell_command_expression")
}

/// Starts of the lines `node` continues on, without those inside a string or HTML, where indentation is text.
fn continuation_lines(node: Node, text: &str) -> Vec<usize> {
    let mut opaque: Vec<Range<usize>> = Vec::new();
    each(node, &mut |n| {
        if is_string(n) || n.kind() == "text_interpolation" {
            opaque.push(n.byte_range());
        }
        true
    });
    let mut out = Vec::new();
    let mut at = line_end(text, node.start_byte()) + 1;
    while at < node.end_byte() {
        let end = line_end(text, at);
        if !text[at..end].trim().is_empty() && !opaque.iter().any(|s| s.start < at && at < s.end) {
            out.push(at);
        }
        at = end + 1;
    }
    out
}

fn arrow_function(sides: &[Node], text: &str, at: usize, unit: &str, no_arrows: bool) -> Option<Intention> {
    sides.iter().find_map(|side| {
        let function = ancestors(*side).find(|n| n.is_named() && matches!(n.kind(), CLOSURE | ARROW))?;
        let arrow = function.kind() == ARROW;
        // Only on the header; a comment in it has no sure place in the other form.
        let body = if arrow { token(function, "=>")? } else { function.child_by_field_name("body")? };
        if at > body.start_byte()
            || function.has_error()
            || all_children(function).into_iter().any(is_comment)
            || !stands_alone(function, text)
            || (!arrow && no_arrows)
        {
            return None;
        }
        let (title, edits) = if arrow {
            ("Convert arrow function to closure", arrow_to_closure(function, text, unit)?)
        } else {
            ("Convert closure to arrow function", closure_to_arrow(function, text)?)
        };
        Some(rewrite(title, edits, at))
    })
}

fn closure_to_arrow(function: Node, text: &str) -> Option<Vec<Edit>> {
    let keyword = token(function, "function")?;
    let list = function.child_by_field_name("parameters")?;
    let block = function.child_by_field_name("body")?;
    let uses = child_of_kind(function, "anonymous_function_use_clause");
    if uses.is_some_and(|u| all_children(u).into_iter().any(|n| is_comment(n) || n.kind() == "by_ref")) {
        return None;
    }
    // `{`, the return statement and `}`; `return`, the expression and `;`. A comment beside them would be lost.
    let [_, statement, _] = all_children(block)[..] else { return None };
    let [returns, value, end] = all_children(statement)[..] else { return None };
    if statement.kind() != "return_statement" || returns.kind() != "return" || end.kind() != ";" {
        return None;
    }
    let mut known = Names::default();
    if let Some(uses) = uses {
        add_variables(uses, text, &mut known, &|_| false);
    }
    if !known.0.is_empty() && uses_variables_by_name(value, text) {
        return None;
    }
    parameters(function, text).0.iter().for_each(|n| known.add(n));
    let mut used = Names::default();
    add_variables(value, text, &mut used, &|_| false);
    let (around, complete) = surrounding_variables(function, text);
    // Unset in the closure, but an arrow function would see the outer variable.
    if used.0.iter().any(|n| !known.has(n) && (around.has(n) || !complete)) {
        return None;
    }
    let mut edits = vec![(keyword.start_byte()..keyword.next_sibling()?.start_byte(), "fn".to_owned())];
    if let Some(uses) = uses {
        edits.push((list.end_byte()..uses.end_byte(), String::new()));
    }
    edits.push((block.prev_sibling()?.end_byte()..value.start_byte(), " => ".into()));
    let outer = indent_at(text, block.start_byte());
    let inner = indent_at(text, value.start_byte());
    if inner.len() > outer.len() && inner.starts_with(outer) {
        for from in continuation_lines(value, text) {
            if indent_at(text, from).starts_with(inner) {
                edits.push((from + outer.len()..from + inner.len(), String::new()));
            }
        }
    }
    edits.push((value.end_byte()..function.end_byte(), String::new()));
    Some(edits)
}

fn arrow_to_closure(function: Node, text: &str, unit: &str) -> Option<Vec<Edit>> {
    let keyword = token(function, "fn")?;
    let list = function.child_by_field_name("parameters")?;
    let arrow = token(function, "=>")?;
    let value = function.child_by_field_name("body")?;
    let own = parameters(function, text);
    let mut used = Names::default();
    add_variables(value, text, &mut used, &|_| false);
    let (around, complete) = surrounding_variables(function, text);
    let outside: Vec<&String> = used.0.iter().filter(|n| !own.has(n)).collect();
    let captured: Vec<&str> = outside.iter().filter(|n| around.has(n)).map(|n| n.as_str()).collect();
    // The rest are the body's own, like `$m` in `preg_match('/x/', $s, $m)`, unless they may come from elsewhere.
    if captured.len() < outside.len() && !complete {
        return None;
    }
    let before = arrow.prev_sibling()?;
    let never = function
        .child_by_field_name("return_type")
        .is_some_and(|t| slice(text, t).trim_start_matches('\\').eq_ignore_ascii_case("never"));
    // A function that never returns may not say `return`.
    let lead = if value.kind() == "throw_expression" || never { "" } else { "return " };
    let outer = indent_at(text, arrow.start_byte());
    let mut edits = vec![(keyword.start_byte()..keyword.next_sibling()?.start_byte(), "function ".to_owned())];
    if !captured.is_empty() {
        edits.push((list.end_byte()..list.end_byte(), format!(" use ({})", captured.join(", "))));
    }
    edits.push((before.end_byte()..value.start_byte(), format!(" {{\n{outer}{unit}{lead}")));
    if line_start(text, arrow.start_byte()) == line_start(text, value.start_byte()) {
        edits.extend(continuation_lines(value, text).into_iter().map(|from| (from..from, unit.to_owned())));
    }
    edits.push((value.end_byte()..value.end_byte(), format!(";\n{outer}}}")));
    Some(edits)
}

// Convert to promoted property.

struct Property<'t> {
    node: Node<'t>,
    /// With the `$`.
    name: String,
    attributes: Option<Node<'t>>,
    modifiers: String,
    type_: Option<String>,
}

fn is_modifier(node: &Node) -> bool {
    matches!(node.kind(), "visibility_modifier" | "readonly_modifier" | "var_modifier")
}

/// The property `node` declares; `None` for one that can't be a parameter as it stands.
fn property_of<'t>(node: Node<'t>, text: &str) -> Option<Property<'t>> {
    // Only `;` may follow the name: not a second property, nor hooks. A default value would be lost, and it is what
    // a subclass that skips this constructor sees.
    let parts = all_children(node);
    let [.., element, end] = parts[..] else { return None };
    if node.has_error() || end.kind() != ";" || element.kind() != "property_element" || element.child_count() != 1 {
        return None;
    }
    let attributes = node.child_by_field_name("attributes");
    let declared = node.child_by_field_name("type");
    let rest = parts[..parts.len() - 2].iter().filter(|p| Some(**p) != attributes && Some(**p) != declared);
    let mut modifiers: Vec<String> = Vec::new();
    for part in rest {
        // Not for `static`, `final` or a comment in between.
        if !is_modifier(part) {
            return None;
        }
        let own = slice(text, *part);
        modifiers.push(if own.eq_ignore_ascii_case("var") { "public".into() } else { own.to_owned() });
    }
    // `readonly` needs a type, and a declaration without a visibility is public.
    Some(Property {
        node,
        name: slice(text, element).to_owned(),
        attributes,
        modifiers: modifiers.join(" "),
        type_: declared.map(|t| slice(text, t).to_owned()),
    })
}

/// The members of a type, so that `?int` and `null|int` compare equal.
fn type_members(type_: &str) -> Vec<String> {
    let own: String = type_.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    let own = own.strip_prefix('?').map(|t| format!("null|{t}")).unwrap_or(own);
    let mut members: Vec<String> = own.split('|').map(str::to_owned).collect();
    members.sort();
    members
}

/// The edit that spells out the type a promoted parameter needs, if any; `None` when the declared types differ.
fn type_change(parameter: Node, property: &Property, text: &str) -> Option<Vec<Edit>> {
    let (node, declared) = match (parameter.child_by_field_name("type"), &property.type_) {
        (None, None) => return Some(Vec::new()),
        (Some(node), Some(declared)) => (node, declared),
        _ => return None,
    };
    let own = slice(text, node);
    let mut members = type_members(own);
    // `int $x = null` accepts null, but a promoted parameter has to say so.
    let default = parameter.child_by_field_name("default_value").map(|v| slice(text, v).trim_start_matches('\\'));
    let implicit =
        default.is_some_and(|d| d.eq_ignore_ascii_case("null")) && !members.iter().any(|m| m == "null" || m == "mixed");
    if implicit {
        members.push("null".into());
        members.sort();
    }
    (type_members(declared) == members)
        .then(|| if implicit { vec![(node.byte_range(), declared.clone())] } else { Vec::new() })
}

/// Whether `statement` is `$this->x = $x;` for the variable `name`.
fn assigns(statement: Node, name: &str, text: &str) -> bool {
    let assignment = statement.child(0).filter(|n| n.kind() == "assignment_expression");
    let Some((target, value)) =
        assignment.and_then(|a| Some((a.child_by_field_name("left")?, a.child_by_field_name("right")?)))
    else {
        return false;
    };
    let of = |field: &str| target.child_by_field_name(field).map(|n| (n.kind(), slice(text, n)));
    statement.kind() == "expression_statement"
        && target.kind() == "member_access_expression"
        && of("object") == Some(("variable_name", "$this"))
        && of("name") == Some(("name", &name[1..]))
        && slice(text, value) == name
}

/// Whether `$x` at `node` is only read there; a call may take its argument by reference.
fn is_read(node: Node) -> bool {
    let Some(parent) = node.parent() else { return false };
    match parent.kind() {
        "binary_expression" | "unary_op_expression" | "conditional_expression" | "encapsed_string" | "heredoc_body" => {
            true
        }
        "member_access_expression"
        | "nullsafe_member_access_expression"
        | "member_call_expression"
        | "nullsafe_member_call_expression" => parent.child_by_field_name("object") == Some(node),
        "assignment_expression" | "augmented_assignment_expression" => {
            parent.child_by_field_name("right") == Some(node)
        }
        _ => false,
    }
}

/// Whether code ahead of the assignment could change the parameter, use the property or leave the constructor.
fn interferes(statement: Node, property: &Property, text: &str) -> bool {
    let mut found = uses_variables_by_name(statement, text);
    each(statement, &mut |n| {
        if found {
            return false;
        }
        match n.kind() {
            "return_statement" => {
                let own = |n: &Node| matches!(n.kind(), CLOSURE | "method_declaration" | "function_definition");
                found = !ancestors(n).take_while(|a| *a != statement).any(|a| own(&a));
            }
            // `parent::__construct()`, or any method of an ancestor, runs on this object and may use the property.
            "scoped_call_expression" => found = true,
            "variable_name" if slice(text, n) == property.name => found = !is_read(n),
            "variable_name" if slice(text, n) == "$this" => {
                let member = n.parent().filter(|p| p.kind() == "member_access_expression");
                let name = member.and_then(|m| m.child_by_field_name("name")).filter(|n| n.kind() == "name");
                found = name.is_none_or(|name| slice(text, name) == &property.name[1..]);
            }
            _ => {}
        }
        !found
    });
    found
}

/// Whether a comment follows `node` on its last line.
fn has_trailing_comment(node: Node, text: &str) -> bool {
    let next = node.next_sibling().filter(|n| is_comment(*n));
    next.is_some_and(|n| n.start_byte() <= line_end(text, node.end_byte()))
}

/// Whether a comment stands on the lines of `node` or right above it.
fn is_commented(node: Node, text: &str) -> bool {
    let before = node.prev_sibling().filter(|n| is_comment(*n));
    before.is_some_and(|b| b.end_byte() + 1 >= line_start(text, node.start_byte())) || has_trailing_comment(node, text)
}

/// Whether the comment `above` is about `node`: on its line, or on lines of its own with no blank one between.
fn belongs_to(above: Node, node: Node, text: &str) -> bool {
    let between = &text[above.end_byte()..node.start_byte()];
    let line = line_start(text, above.start_byte());
    between.matches('\n').count() < 2
        && (line_end(text, above.start_byte()) >= node.start_byte() || text[line..above.start_byte()].trim().is_empty())
}

/// Removes `range` with its lines when nothing else is on them, and one of the blank lines that would meet.
fn removal(text: &str, range: Range<usize>) -> Edit {
    let (first, last) = (line_start(text, range.start), line_end(text, range.end));
    let before = &text[first..range.start];
    if !before.trim().is_empty() || !text[range.end..last].trim().is_empty() || last == text.len() {
        return (range.start - (before.len() - before.trim_end().len())..range.end, String::new());
    }
    let above = if first == 0 { "" } else { text[line_start(text, first - 1)..first - 1].trim() };
    let next = last + 1..line_end(text, last + 1);
    let blank =
        text[next.clone()].trim().is_empty() && next.end < text.len() && (above.is_empty() || above.ends_with('{'));
    (first..if blank { next.end } else { last } + 1, String::new())
}

/// Puts every parameter of `list` on a line of its own, where it isn't already; `None` when a comment is in the way.
fn split_lines(list: Node, constructor: Node, indent: &str, text: &str) -> Option<Vec<Edit>> {
    let mut edits = Vec::new();
    for pair in all_children(list).windows(2) {
        let [before, part] = [pair[0], pair[1]];
        let gap = before.end_byte()..part.start_byte();
        if part.kind() == "," || is_comment(part) || text[gap.clone()].contains('\n') {
            continue;
        }
        if is_comment(before) {
            return None;
        }
        let close = part.kind() == ")";
        let comma = if close && before.kind() != "," { "," } else { "" };
        let to = if close { indent_at(text, constructor.start_byte()) } else { indent };
        edits.push((gap, format!("{comma}\n{to}")));
    }
    Some(edits)
}

/// The edits that turn `property` into the parameter of the same name, or `None` when that isn't possible.
fn promotion(property: &Property, constructor: Node, text: &str, unit: &str) -> Option<Vec<Edit>> {
    let list = constructor.child_by_field_name("parameters")?;
    let block = constructor.child_by_field_name("body")?;
    // Right after each other: a comment between them would be lost.
    if list.next_sibling() != Some(block) || constructor.has_error() {
        return None;
    }
    // By reference, the property would stay tied to the caller's variable.
    let parameter = operands(list).into_iter().find(|p| {
        p.kind() == "simple_parameter"
            && p.child_by_field_name("name").is_some_and(|n| slice(text, n) == property.name)
            && p.child_by_field_name("reference_modifier").is_none()
    })?;
    let types = type_change(parameter, property, text)?;
    let start = all_children(parameter).into_iter().find(|p| p.kind() != "attribute_list")?;
    // The attributes of a promoted parameter are read from both: together they could repeat one.
    if property.attributes.is_some() && start.start_byte() != parameter.start_byte() {
        return None;
    }
    let body = all_children(block);
    let body = &body[1..body.len() - 1];
    let index = body.iter().position(|s| assigns(*s, &property.name, text))?;
    let assignment = body[index];
    if is_commented(assignment, text) || body[..index].iter().any(|s| interferes(*s, property, text)) {
        return None;
    }
    let node = property.node;
    let comment = node
        .prev_sibling()
        .filter(|above| is_comment(*above) && slice(text, *above).starts_with("/*") && belongs_to(*above, node, text));
    if has_trailing_comment(node, text) || is_commented(comment.unwrap_or(node), text) {
        return None;
    }
    let above: Vec<Node> = comment.into_iter().chain(property.attributes).collect();
    let first = all_children(list).get(1).copied()?;
    let own_line = text[line_start(text, first.start_byte())..first.start_byte()].trim().is_empty();
    let indent = if own_line {
        indent_at(text, first.start_byte()).to_owned()
    } else {
        format!("{}{unit}", indent_at(text, constructor.start_byte()))
    };
    let from = indent_at(text, node.start_byte());
    let mut lead = String::new();
    for part in &above {
        let own = slice(text, *part);
        let mut long = false;
        each(*part, &mut |n| {
            long |= is_string(n) && slice(text, n).contains('\n');
            true
        });
        for (i, line) in own.split('\n').enumerate() {
            if i > 0 {
                lead.push('\n');
            }
            match line.strip_prefix(from).filter(|_| i > 0 && !long) {
                Some(rest) => {
                    lead += &indent;
                    lead += rest;
                }
                None => lead += line,
            }
        }
        lead += &format!("\n{indent}");
    }
    let mut edits = if above.is_empty() { Vec::new() } else { split_lines(list, constructor, &indent, text)? };
    edits.push(removal(text, comment.unwrap_or(node).start_byte()..node.end_byte()));
    // With attributes of its own, the modifiers go behind them.
    if start.start_byte() == parameter.start_byte() {
        let at = parameter.start_byte();
        edits.push((at..at, format!("{lead}{} ", property.modifiers)));
    } else {
        let (at, start) = (parameter.start_byte(), start.start_byte());
        if !lead.is_empty() {
            edits.push((at..at, lead));
        }
        edits.push((start..start, format!("{} ", property.modifiers)));
    }
    edits.extend(types);
    if body.len() == 1 {
        edits.push((list.end_byte()..block.end_byte(), " {}".into()));
    } else {
        edits.push(removal(text, assignment.byte_range()));
        // The brace goes with the `)` that now has a line of its own.
        if !above.is_empty() {
            edits.push((list.end_byte()..block.start_byte(), " ".into()));
        }
    }
    Some(edits)
}

fn promote_property(sides: &[Node], text: &str, at: usize, unit: &str) -> Option<Intention> {
    sides.iter().find_map(|side| {
        let node = ancestors(*side).find(|n| matches!(n.kind(), "property_declaration" | "simple_parameter"))?;
        let parameter = node.kind() == "simple_parameter";
        let member = if parameter { node.parent()?.parent()? } else { node };
        let members = operands(member.parent().filter(|p| p.kind() == "declaration_list")?);
        let constructor = *members.iter().find(|m| {
            m.kind() == "method_declaration"
                && m.child_by_field_name("name").is_some_and(|n| slice(text, n).eq_ignore_ascii_case("__construct"))
        })?;
        let property = if parameter {
            let name = slice(text, node.child_by_field_name("name").filter(|_| member == constructor)?);
            members
                .iter()
                .filter(|m| m.kind() == "property_declaration")
                .filter_map(|m| property_of(*m, text))
                .find(|p| p.name == name)?
        } else {
            property_of(node, text)?
        };
        Some(rewrite("Convert to promoted property", promotion(&property, constructor, text, unit)?, at))
    })
}

// Invert if statement.

fn opposite(operator: &str) -> Option<&'static str> {
    Some(match operator {
        "&&" => "||",
        "||" => "&&",
        "and" => "or",
        "or" => "and",
        "==" => "!=",
        "!=" | "<>" => "==",
        "===" => "!==",
        "!==" => "===",
        _ => return None,
    })
}

/// How tight a logical operator binds.
fn precedence(operator: &str) -> Option<u8> {
    ["or", "and", "||", "&&"].iter().position(|o| *o == operator).map(|i| i as u8)
}

/// Two pieces of code one after the other, with a space where they would read as one name.
fn joined(left: &str, right: &str) -> String {
    let apart = ends_in_word(left) && (starts_with_word(right) || right.starts_with(['$', '\\']));
    format!("{left}{}{right}", if apart { " " } else { "" })
}

/// Whether an expression binds at least as tight as a `!` in front of it.
fn is_tight(node: Node) -> bool {
    matches!(
        node.kind(),
        "variable_name"
            | "dynamic_variable_name"
            | "name"
            | "qualified_name"
            | "relative_name"
            | "member_access_expression"
            | "nullsafe_member_access_expression"
            | "member_call_expression"
            | "nullsafe_member_call_expression"
            | "subscript_expression"
            | "scoped_property_access_expression"
            | "class_constant_access_expression"
            | "scoped_call_expression"
            | "function_call_expression"
            | "cast_expression"
            | "parenthesized_expression"
    )
}

/// The operator of a binary expression, in lower case.
fn operator_of<'t>(node: Node<'t>, text: &str) -> Option<(Node<'t>, String)> {
    let operator = node.child_by_field_name("operator").filter(|_| node.kind() == "binary_expression")?;
    Some((operator, slice(text, operator).to_ascii_lowercase()))
}

/// The source of the opposite of `node`, for a place where only its truthiness counts. Comments and line breaks
/// inside stay. `<` and the like are wrapped in `!(…)`: `>=` differs for NAN.
fn negated(text: &str, node: Node, nested: bool) -> String {
    let own = slice(text, node);
    if node.kind() == "boolean" {
        let to = if own.eq_ignore_ascii_case("true") { "false" } else { "true" };
        return if own.chars().all(char::is_uppercase) { to.to_uppercase() } else { to.to_owned() };
    }
    if node.kind() == "parenthesized_expression"
        && let Some(inner) = operands(node).first().copied()
        && (inner.kind() == "parenthesized_expression"
            || operator_of(inner, text).is_some_and(|(_, o)| opposite(&o).is_some()))
    {
        let (open, close) = (node.start_byte()..inner.start_byte(), inner.end_byte()..node.end_byte());
        return format!("{}{}{}", &text[open], negated(text, inner, true), &text[close]);
    }
    if node.kind() == "unary_op_expression" && own.starts_with('!') {
        if let Some(operand) = node.child_by_field_name("argument")
            && !nested
            && operand.kind() == "parenthesized_expression"
            && all_children(node).len() == 2
            // Without a comment in the parentheses, which may need the closing one on the next line.
            && let [_, inner, _] = all_children(operand)[..]
        {
            return slice(text, inner).to_owned();
        }
        return own[1..].trim_start().to_owned();
    }
    let operator = operator_of(node, text);
    if let Some((token, symbol)) = &operator
        && let Some(to) = opposite(symbol)
        && let (Some(left), Some(right)) = (node.child_by_field_name("left"), node.child_by_field_name("right"))
    {
        let side = |operand: Node| {
            let Some(own) = precedence(symbol).and(precedence(to)) else { return slice(text, operand).to_owned() };
            let result = negated(text, operand, true);
            // `$a && $b || $c` → `(!$a || !$b) && !$c`
            let inner = operator_of(operand, text).and_then(|(_, o)| precedence(opposite(&o)?));
            if inner.is_some_and(|i| i < own) { format!("({result})") } else { result }
        };
        let upper = slice(text, *token).starts_with(|c: char| c.is_ascii_uppercase());
        let to = if upper { to.to_uppercase() } else { to.to_owned() };
        let before = format!("{}{}{to}", side(left), &text[left.end_byte()..token.start_byte()]);
        // `$a and!f()` → `!$a or f()`
        return joined(&before, &format!("{}{}", &text[token.end_byte()..right.start_byte()], side(right)));
    }
    if is_tight(node) || operator.is_some_and(|(_, o)| o == "instanceof") {
        format!("!{own}")
    } else {
        format!("!({own})")
    }
}

/// Whether the parser gave up in `condition`, or may have grouped it differently than PHP does, as after `@`, `new`
/// and `clone`, and for a `print` or `yield` that is only a part of it.
fn unclear(condition: Node) -> bool {
    let mut found = condition.has_error();
    each(condition, &mut |n| {
        found |= match n.kind() {
            "object_creation_expression" | "clone_expression" | "error_suppression_expression" => {
                operands(n).iter().any(|c| matches!(c.kind(), "binary_expression" | "conditional_expression"))
            }
            // Alone in the parentheses, the whole of it is negated.
            "print_intrinsic" | "yield_expression" => n.parent().is_none_or(|p| p.kind() != "parenthesized_expression"),
            _ => false,
        };
        !found
    });
    found
}

#[derive(PartialEq, Clone, Copy)]
enum Form {
    Block,
    Colon,
    Statement,
}

/// The form of a branch: `{ … }`, `: …` or a statement ending in `;`; `None` for one that can't be moved.
fn form(text: &str, branch: Node) -> Option<Form> {
    match branch.kind() {
        "compound_statement" => slice(text, branch).ends_with('}').then_some(Form::Block),
        "colon_block" => Some(Form::Colon),
        "expression_statement"
        | "echo_statement"
        | "return_statement"
        | "break_statement"
        | "continue_statement"
        | "unset_statement" => slice(text, branch).ends_with(';').then_some(Form::Statement),
        _ => None,
    }
}

/// Whether `branch` ends in an `if` that would take an `else` behind it.
fn ends_in_open_if(branch: Node) -> bool {
    fn last<'t>(node: &Node<'t>) -> Option<Node<'t>> {
        all_children(*node).last().copied()
    }
    std::iter::successors(last(&branch), last).take_while(|n| n.kind() != "compound_statement").any(|n| {
        n.kind() == "if_statement" && !all_children(n).iter().any(|c| matches!(c.kind(), "else_clause" | "endif"))
    })
}

/// A `: …` branch with the HTML after its statements, which the parser puts beside it; `None` with a comment there.
fn with_html(branch: Node) -> Option<Range<usize>> {
    let mut range = branch.byte_range();
    let clause = branch.parent().filter(|p| p.kind() != "if_statement");
    // Only the last branch of a clause has nothing behind it in there.
    let mut next = branch.next_sibling().or_else(|| clause?.next_sibling());
    while let Some(node) = next.filter(|n| !matches!(n.kind(), "else_clause" | "else_if_clause" | "endif")) {
        if node.kind() != "text_interpolation" {
            return None;
        }
        range.end = node.end_byte();
        next = node.next_sibling();
    }
    Some(range)
}

fn invert_if(sides: &[Node], text: &str, at: usize) -> Option<Intention> {
    // The `if` or `elseif` whose keyword or condition is at the caret, not from a function inside the condition.
    let owner = sides.iter().find_map(|side| {
        let around = |n: &Node| matches!(n.kind(), "if_statement" | "compound_statement" | "colon_block");
        let statement = ancestors(*side).find(around).filter(|n| n.kind() == "if_statement")?;
        let clauses = children(statement).into_iter().filter(|n| n.kind() == "else_if_clause");
        std::iter::once(statement).chain(clauses).find(|n| {
            let condition = n.child_by_field_name("condition");
            condition.is_some_and(|c| n.start_byte() <= at && at <= c.end_byte())
        })
    })?;
    let condition = owner.child_by_field_name("condition")?;
    let yes = owner.child_by_field_name("body")?;
    let mut clause = if owner.kind() == "if_statement" { yes } else { owner }.next_sibling()?;
    while clause.kind() == "text_interpolation" {
        clause = clause.next_sibling()?;
    }
    // A comment next to a branch is a sibling too: it would end up at the other branch.
    if condition.next_sibling() != Some(yes) || clause.kind() != "else_clause" {
        return None;
    }
    let no = clause.child_by_field_name("body").filter(|n| n.prev_sibling().is_some_and(|p| p.kind() == "else"))?;
    let branches = form(text, yes)?;
    if Some(branches) != form(text, no) || unclear(condition) || yes.has_error() || no.has_error() {
        return None;
    }
    // A comment behind `else { … }` can stay: it is about the whole statement or the code below.
    let after = text[no.end_byte()..line_end(text, no.end_byte())].trim_start();
    let blocked = match branches {
        Form::Colon => ends_in_open_if(no) || token(clause.parent()?, "endif").is_none(),
        Form::Statement => ["//", "/*", "#"].iter().any(|c| after.starts_with(c)),
        Form::Block => false,
    };
    if blocked {
        return None;
    }
    let inner = operands(condition).first().copied()?;
    let (open, close) = (condition.start_byte()..inner.start_byte(), inner.end_byte()..condition.end_byte());
    let inverted = format!("{}{}{}", &text[open], negated(text, inner, false), &text[close]);
    let (yes, no) = match branches {
        Form::Colon => (with_html(yes)?, with_html(no)?),
        _ => (yes.byte_range(), no.byte_range()),
    };
    // Puts `branch` where `old` is, apart from the keywords around it.
    let place = |branch: &Range<usize>, old: &Range<usize>| {
        let own = &text[branch.clone()];
        let space = |apart: bool| if apart { " " } else { "" };
        let before = &text[..old.start];
        let after = &text[old.end..];
        let lead = ends_in_word(before) && (starts_with_word(own) || own.starts_with(['$', '\\']));
        let tail = ends_in_word(own) && starts_with_word(after);
        (old.clone(), format!("{}{own}{}", space(lead), space(tail)))
    };
    let caret = at.min(condition.start_byte() + inverted.len());
    let mut edits = vec![(condition.byte_range(), inverted), place(&no, &yes), place(&yes, &no)];
    edits.sort_by_key(|(r, _)| r.start);
    Some(Intention { title: "Invert if statement".into(), edits, select: caret..caret, also: None })
}
