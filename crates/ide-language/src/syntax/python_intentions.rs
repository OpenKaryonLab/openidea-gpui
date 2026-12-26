//! PyCharm's Python intentions that no Python server offers, as the web version's
//! `semantic/python/{docstring,createFromUsage,typeHints}.ts`: Insert a documentation string stub,
//! Create function / class from usage, type hints for a function's defaulted parameters, and converting the quotes
//! of a string.
//! Offsets are byte offsets into the text.

use crate::{LanguageId, Syntax};
use std::ops::Range;
use tree_sitter::{Node, Tree};

/// One intention: its title, the edits (byte ranges of the text as given, not overlapping) and the
/// selection after them, in the edited text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PythonIntention {
    pub title: String,
    pub edits: Vec<(Range<usize>, String)>,
    pub select: Range<usize>,
    /// A second selection, where the same new name is written once more.
    pub also: Option<Range<usize>>,
}

/// Unresolved-name codes of basedpyright / pyright, Ruff, ty and pyrefly.
pub const UNDEFINED_NAME_CODES: &[&str] = &["reportUndefinedVariable", "F821", "unresolved-reference", "unknown-name"];

impl Syntax {
    /// The intentions at `caret` (an empty selection) of a Python `text`. `unresolved` are the
    /// starts of names a server reports as undefined that the caret touches; `format` is
    /// `editor.docstringFormat` and `unit` the text of one indent level.
    pub fn python_intentions(
        &self,
        lang: &LanguageId,
        text: &str,
        caret: usize,
        unresolved: &[usize],
        format: &str,
        unit: &str,
    ) -> Vec<PythonIntention> {
        self.analyze(lang, text, |g, tree, text| {
            if g.spec.name != "python" {
                return None;
            }
            let mut out: Vec<PythonIntention> =
                unresolved.iter().flat_map(|&at| create_from_usage(tree, text, at, unit)).collect();
            out.extend(docstring_stub(tree, text, caret, format, unit));
            out.extend(type_hints(tree, text, caret));
            out.extend(convert_quotes(tree, text, caret));
            out.extend(super::python_rewrites::rewrites(tree, text, caret, unit));
            Some(out)
        })
        .unwrap_or_default()
    }
}

pub(super) fn slice<'a>(text: &'a str, node: Node) -> &'a str {
    &text[node.byte_range()]
}

pub(super) fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

pub(super) fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

pub(super) fn indent_at(text: &str, at: usize) -> &str {
    let line = &text[line_start(text, at)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

pub(super) fn each<'t>(node: Node<'t>, f: &mut impl FnMut(Node<'t>) -> bool) {
    if !f(node) {
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        each(child, f);
    }
}

/// The innermost `kind` node around `at` (both ends of a range count as inside).
fn around<'t>(tree: &'t Tree, at: usize, kind: &str) -> Option<Node<'t>> {
    let mut found = None;
    each(tree.root_node(), &mut |n| {
        let inside = n.start_byte() <= at && at <= n.end_byte();
        if inside && n.kind() == kind {
            found = Some(n);
        }
        inside
    });
    found
}

// Insert a documentation string stub.

fn is_docstring(statement: Node, text: &str) -> bool {
    if statement.kind() != "expression_statement" || statement.named_child_count() != 1 {
        return false;
    }
    let Some(expr) = statement.named_child(0) else { return false };
    let literal = |n: Node| {
        n.kind() == "string" && {
            let quoted = slice(text, n);
            let prefix = &quoted[..quoted.find(['"', '\'']).unwrap_or(0)];
            matches!(prefix.to_ascii_lowercase().as_str(), "" | "r" | "u" | "ru" | "ur")
        }
    };
    match expr.kind() {
        "concatenated_string" => {
            let mut cursor = expr.walk();
            expr.named_children(&mut cursor).all(literal)
        }
        "parenthesized_expression" => {
            expr.named_child_count() == 1
                && expr.named_child(0).is_some_and(|e| literal(e) || e.kind() == "concatenated_string")
        }
        _ => literal(expr),
    }
}

pub(super) fn first_statement(body: Node) -> Option<Node> {
    let mut cursor = body.walk();
    body.named_children(&mut cursor).find(|n| n.kind() != "comment")
}

/// The parameter names a docstring documents: every parameter but `self` / `cls`, splats without their stars.
fn documented_params(function: Node, text: &str) -> Vec<String> {
    let Some(params) = function.child_by_field_name("parameters") else { return Vec::new() };
    let mut cursor = params.walk();
    params
        .named_children(&mut cursor)
        .filter_map(|p| match p.kind() {
            "identifier" => Some(p),
            "default_parameter" | "typed_default_parameter" => p.child_by_field_name("name"),
            "typed_parameter" | "list_splat_pattern" | "dictionary_splat_pattern" => {
                let first = p.named_child(0)?;
                if first.kind() == "identifier" { Some(first) } else { first.named_child(0) }
            }
            _ => None,
        })
        .map(|n| slice(text, n).to_owned())
        .filter(|n| n != "self" && n != "cls")
        .collect()
}

/// The exceptions `raise` names in a function body, outside nested functions and classes.
fn raised(body: Node, text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    each(body, &mut |n| match n.kind() {
        "function_definition" | "class_definition" => false,
        "raise_statement" => {
            let mut target = n.named_child(0);
            while let Some(t) = target {
                target = match t.kind() {
                    "call" => t.child_by_field_name("function"),
                    "parenthesized_expression" => t.named_child(0),
                    "identifier" | "attribute" => {
                        let name = slice(text, t).to_owned();
                        if !names.contains(&name) {
                            names.push(name);
                        }
                        None
                    }
                    _ => None,
                };
            }
            false
        }
        _ => true,
    });
    names
}

/// The lines below a docstring's summary in `format` (`rest`, `epytext`, `google`, `numpy`; `plain` has none).
fn docstring_tags(params: &[String], returns: bool, raises: &[String], format: &str) -> Vec<String> {
    let sectioned = |sections: Vec<Vec<String>>| {
        let mut out: Vec<String> = Vec::new();
        for s in sections.into_iter().filter(|s| !s.is_empty()) {
            if out.last().is_none_or(|l| !l.is_empty()) {
                out.push(String::new());
            }
            out.extend(s);
        }
        out
    };
    let section = |on: bool, head: &[&str], rows: Vec<String>| {
        if on { head.iter().map(|h| (*h).to_owned()).chain(rows).collect() } else { Vec::new() }
    };
    match format {
        "plain" => Vec::new(),
        "google" => sectioned(vec![
            section(!params.is_empty(), &["Args:"], params.iter().map(|p| format!("    {p}:")).collect()),
            section(returns, &["Returns:", ""], Vec::new()),
            section(!raises.is_empty(), &["Raises:"], raises.iter().map(|r| format!("    {r}:")).collect()),
        ]),
        "numpy" => sectioned(vec![
            section(!params.is_empty(), &["Parameters", "----------"], params.to_vec()),
            section(returns, &["Returns", "-------", ""], Vec::new()),
            section(!raises.is_empty(), &["Raises", "------"], raises.to_vec()),
        ]),
        _ => {
            let (mark, raise) = if format == "epytext" { ("@", "@raise") } else { (":", ":raises") };
            params
                .iter()
                .map(|p| format!("{mark}param {p}:"))
                .chain(returns.then(|| format!("{mark}return:")))
                .chain(raises.iter().map(|r| format!("{raise} {r}:")))
                .collect()
        }
    }
}

fn docstring_stub(tree: &Tree, text: &str, at: usize, format: &str, unit: &str) -> Option<PythonIntention> {
    let function = around(tree, at, "function_definition")?;
    let name = function.child_by_field_name("name")?;
    if !(name.start_byte() <= at && at <= name.end_byte()) {
        return None;
    }
    let body = function.child_by_field_name("body")?;
    let first = first_statement(body);
    if first.is_some_and(|s| is_docstring(s, text)) {
        return None;
    }
    let base = indent_at(text, function.start_byte());
    let colon = {
        let mut cursor = function.walk();
        function.children(&mut cursor).filter(|c| c.kind() == ":").last()?
    };
    let header_end = line_end(text, colon.end_byte());
    let inline = first.is_some_and(|s| s.start_byte() < header_end);
    let indent = match first {
        Some(s) if !inline => {
            let own = indent_at(text, s.start_byte());
            if own.len() > base.len() && own.starts_with(base) { own.to_owned() } else { format!("{base}{unit}") }
        }
        _ => format!("{base}{unit}"),
    };
    let returns = slice(text, name) != "__init__"
        && function.child_by_field_name("return_type").is_none_or(|r| {
            slice(text, r).chars().filter(|c| !matches!(c, '(' | ')') && !c.is_whitespace()).collect::<String>()
                != "None"
        });
    let tags = docstring_tags(&documented_params(function, text), returns, &raised(body, text), format);
    let mut lines = vec![format!("{indent}\"\"\""), indent.clone()];
    lines.extend(tags.iter().map(|t| if t.is_empty() { String::new() } else { format!("{indent}{t}") }));
    lines.push(format!("{indent}\"\"\""));
    let stub = lines.join("\n");
    let (range, insert) = if inline {
        let tail = text[colon.end_byte()..header_end].trim_start();
        (colon.end_byte()..header_end, format!("\n{stub}\n{indent}{tail}"))
    } else {
        (header_end..header_end, format!("\n{stub}"))
    };
    let caret = range.start + 1 + lines[0].len() + 1 + lines[1].len();
    Some(PythonIntention {
        title: "Insert a documentation string stub".into(),
        edits: vec![(range, insert)],
        select: caret..caret,
        also: None,
    })
}

// Create function / class from usage.

fn outside_parentheses(mut node: Node) -> Node {
    while let Some(p) = node.parent().filter(|p| p.kind() == "parenthesized_expression") {
        node = p;
    }
    node
}

/// The call `node` is the callee of.
fn call_of(node: Node) -> Option<Node> {
    let callee = outside_parentheses(node);
    let call = callee.parent().filter(|c| c.kind() == "call")?;
    (call.child_by_field_name("function")?.id() == callee.id()).then_some(call)
}

/// Parameter names for a call's arguments, in an order a `def` accepts: positional ones named after
/// plain-name arguments (else `param<n>`), then `*args`, the keywords, `**kwargs`; unique.
fn params_for(args: Option<Node>, text: &str, receiver: Option<&str>) -> Vec<String> {
    let mut positional: Vec<Option<String>> = Vec::new();
    let mut keywords: Vec<String> = Vec::new();
    let (mut star, mut star_star) = (false, false);
    if let Some(args) = args {
        let mut cursor = args.walk();
        for a in args.named_children(&mut cursor) {
            match a.kind() {
                "comment" => {}
                "list_splat" => star = true,
                "dictionary_splat" => star_star = true,
                "keyword_argument" => {
                    if let Some(n) = a.child_by_field_name("name") {
                        keywords.push(slice(text, n).to_owned());
                    }
                }
                "identifier" => positional.push(Some(slice(text, a).to_owned())),
                _ => positional.push(None),
            }
        }
    }
    let mut used: Vec<String> = keywords.clone();
    let unique = |base: &str, used: &mut Vec<String>| {
        let mut name = base.to_owned();
        let mut i = 1;
        while used.contains(&name) {
            name = format!("{base}{i}");
            i += 1;
        }
        used.push(name.clone());
        name
    };
    let mut out: Vec<String> = receiver.map(|r| unique(r, &mut used)).into_iter().collect();
    let named: Vec<Option<String>> = positional.into_iter().map(|p| p.map(|p| unique(&p, &mut used))).collect();
    let mut next = 0;
    for p in named {
        out.push(match p {
            Some(p) => p,
            None => loop {
                next += 1;
                let placeholder = format!("param{next}");
                if !used.contains(&placeholder) {
                    break unique(&placeholder, &mut used);
                }
            },
        });
    }
    if star {
        out.push(format!("*{}", unique("args", &mut used)));
    }
    out.extend(keywords);
    if star_star {
        out.push(format!("**{}", unique("kwargs", &mut used)));
    }
    out
}

fn create_from_usage(tree: &Tree, text: &str, at: usize, unit: &str) -> Vec<PythonIntention> {
    let Some(node) = tree.root_node().descendant_for_byte_range(at, at) else { return Vec::new() };
    if node.kind() != "identifier" || node.start_byte() != at {
        return Vec::new();
    }
    // A name, not an attribute, keyword or parameter.
    if let Some(p) = node.parent() {
        let field = |f: &str| p.child_by_field_name(f).is_some_and(|c| c.id() == node.id());
        if (p.kind() == "attribute" && field("attribute")) || (p.kind() == "keyword_argument" && field("name")) {
            return Vec::new();
        }
    }
    let mut statement = node;
    while let Some(p) = statement.parent() {
        if p.kind() == "module" {
            break;
        }
        statement = p;
    }
    if statement.parent().is_none() {
        return Vec::new();
    }
    let name = slice(text, node);
    let at = statement.start_byte();
    let gap = "\n\n\n";
    let pass = "pass";
    let mut out = Vec::new();
    let call = call_of(node);
    let args = call.and_then(|c| c.child_by_field_name("arguments"));
    if let Some(call) = call {
        let awaited = outside_parentheses(call).parent().is_some_and(|p| p.kind() == "await");
        let head = format!(
            "{}def {name}({}):\n{unit}",
            if awaited { "async " } else { "" },
            params_for(args, text, None).join(", ")
        );
        let body = at + head.len();
        out.push(PythonIntention {
            title: format!("Create function '{name}'"),
            edits: vec![(at..at, format!("{head}{pass}{gap}"))],
            select: body..body + pass.len(),
            also: None,
        });
    }
    let init = params_for(args, text, Some("self"));
    let head = if init.len() > 1 {
        format!("class {name}:\n{unit}def __init__({}):\n{unit}{unit}", init.join(", "))
    } else {
        format!("class {name}:\n{unit}")
    };
    let body = at + head.len();
    out.push(PythonIntention {
        title: format!("Create class '{name}'"),
        edits: vec![(at..at, format!("{head}{pass}{gap}"))],
        select: body..body + pass.len(),
        also: None,
    });
    out
}

// Type hints for a function's parameters, from their default values.

/// The builtin type a literal default value has.
fn literal_type(value: Node, text: &str) -> Option<&'static str> {
    Some(match value.kind() {
        "integer" => "int",
        "float" => "float",
        "true" | "false" => "bool",
        "list" | "list_comprehension" => "list",
        "dictionary" | "dictionary_comprehension" => "dict",
        "set" | "set_comprehension" => "set",
        "tuple" => "tuple",
        // Python joins only literals of one kind: the first part's is the whole's.
        "concatenated_string" => literal_type(value.named_child(0)?, text)?,
        "string" => {
            let quoted = slice(text, value);
            let prefix = quoted[..quoted.find(['"', '\'']).unwrap_or(0)].to_ascii_lowercase();
            if prefix.contains('b') { "bytes" } else { "str" }
        }
        "unary_operator" => match value.child_by_field_name("argument")?.kind() {
            "integer" => "int",
            "float" => "float",
            _ => return None,
        },
        _ => return None,
    })
}

fn type_hints(tree: &Tree, text: &str, at: usize) -> Option<PythonIntention> {
    let function = around(tree, at, "function_definition")?;
    let body = function.child_by_field_name("body")?;
    let params = function.child_by_field_name("parameters")?;
    if at < function.start_byte() || at > params.end_byte() || at > body.start_byte() {
        return None;
    }
    let mut cursor = params.walk();
    let edits: Vec<(Range<usize>, String)> = params
        .named_children(&mut cursor)
        .filter(|p| p.kind() == "default_parameter")
        .filter_map(|p| {
            let (name, value) = (p.child_by_field_name("name")?, p.child_by_field_name("value")?);
            let gap = name.end_byte()..value.start_byte();
            // A comment between the name and the value would be replaced with the hint.
            if text[gap.clone()].contains('#') {
                return None;
            }
            Some((gap, format!(": {} = ", literal_type(value, text)?)))
        })
        .collect();
    if edits.is_empty() {
        return None;
    }
    let name = slice(text, function.child_by_field_name("name")?);
    let grown: isize =
        edits.iter().filter(|(r, _)| r.end <= at).map(|(r, t)| t.len() as isize - r.len() as isize).sum();
    let caret = at.saturating_add_signed(grown);
    Some(PythonIntention {
        title: format!("Add type hints for function '{name}'"),
        edits,
        select: caret..caret,
        also: None,
    })
}

// Convert single-quoted string to double-quoted string, and back.

/// The outermost strings in the replacement fields of an f-string; `None` when a self-documenting field
/// (`{d["k"]=}`) has one: Python prints that field's source, so other quotes would change the value.
fn nested_strings<'t>(string: Node<'t>) -> Option<Vec<Node<'t>>> {
    let mut out = Vec::new();
    let mut cursor = string.walk();
    for field in string.named_children(&mut cursor).filter(|n| n.kind() == "interpolation") {
        let before = out.len();
        each(field, &mut |n| {
            if n.kind() == "string" {
                out.push(n);
            }
            n.kind() != "string"
        });
        let mut inner = field.walk();
        if out.len() > before && field.children(&mut inner).any(|n| n.kind() == "=") {
            return None;
        }
    }
    Some(out)
}

fn other(quote: char) -> char {
    if quote == '"' { '\'' } else { '"' }
}

/// The quote of a terminated string on one line; `None` when it cannot be converted.
fn quote_of(text: &str, string: Node) -> Option<char> {
    let whole = slice(text, string);
    let at = whole.find(['"', '\''])?;
    let quote = whole[at..].chars().next()?;
    let closed = string.child(string.child_count().checked_sub(1)? as u32)?;
    if string.has_error()
        || whole[at..].starts_with(&quote.to_string().repeat(3))
        || closed.kind() != "string_end"
        || closed.is_missing()
    {
        return None;
    }
    let nested = nested_strings(string)?;
    if nested.iter().any(|n| quote_of(text, *n).is_none()) {
        return None;
    }
    // A raw string keeps its backslashes: a quote that would need one, or lose one, cannot change.
    if whole[..at].contains(['r', 'R']) {
        let mut own = String::new();
        let mut from = string.start_byte() + at + 1;
        for n in &nested {
            own.push_str(&text[from..n.start_byte()]);
            from = n.end_byte();
        }
        own.push_str(&text[from..string.end_byte() - 1]);
        if own.contains(other(quote)) || own.contains(&format!("\\{quote}")) {
            return None;
        }
    }
    Some(quote)
}

/// `text` with `quote` and the other quote swapped: a quote of the new kind gets a backslash, one of the old kind
/// loses its own.
fn flip(text: &str, quote: char) -> String {
    let to = other(quote);
    let mut out = String::with_capacity(text.len() + 2);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c == quote => out.push(to),
            c if c == to => out.extend(['\\', to]),
            '\\' => match chars.next() {
                Some(next) if next == quote => out.push(next),
                Some(next) => out.extend(['\\', next]),
                None => out.push('\\'),
            },
            c => out.push(c),
        }
    }
    out
}

/// The converted text of `string` up to the byte `upto`; the strings in its fields change their own quotes.
fn converted(text: &str, string: Node, quote: char, upto: usize) -> String {
    let mut out = String::new();
    let mut from = string.start_byte();
    for n in nested_strings(string).unwrap_or_default() {
        if n.start_byte() >= upto {
            break;
        }
        out.push_str(&flip(&text[from..n.start_byte()], quote));
        out.push_str(&converted(text, n, quote_of(text, n).unwrap_or(quote), upto));
        from = n.end_byte();
    }
    let end = string.end_byte().min(upto);
    if from < end {
        out.push_str(&flip(&text[from..end], quote));
    }
    out
}

/// The string at the caret changes its quotes, with every part of an implicit concatenation that shares them. Not in
/// a docstring, a triple-quoted string or a replacement field.
fn convert_quotes(tree: &Tree, text: &str, caret: usize) -> Option<PythonIntention> {
    let mut touched: Vec<Node> = Vec::new();
    each(tree.root_node(), &mut |n| {
        let inside = n.start_byte() <= caret && caret <= n.end_byte();
        if inside && n.kind() == "string" {
            touched.push(n);
        }
        inside && n.kind() != "string"
    });
    // Between two strings the one after the caret counts.
    let string = touched.pop()?;
    let mut cursor = string.walk();
    let in_field = string
        .named_children(&mut cursor)
        .any(|n| n.kind() == "interpolation" && n.start_byte() < caret && caret < n.end_byte());
    let quote = quote_of(text, string).filter(|_| !in_field)?;
    let literal = string.parent().filter(|p| p.kind() == "concatenated_string").unwrap_or(string);
    let mut statement = literal.parent();
    while statement.is_some_and(|s| s.kind() == "parenthesized_expression") {
        statement = statement.and_then(|s| s.parent());
    }
    if let Some(s) = statement.filter(|s| is_docstring(*s, text)) {
        let body = s.parent()?;
        let owner = body.parent().map(|o| o.kind());
        let documents = body.kind() == "module" || matches!(owner, Some("function_definition" | "class_definition"));
        if documents && first_statement(body) == Some(s) {
            return None;
        }
    }
    let mut cursor = literal.walk();
    let mut parts: Vec<Node> = literal.named_children(&mut cursor).filter(|n| n.kind() == "string").collect();
    if literal == string || parts.iter().any(|p| quote_of(text, *p) != Some(quote)) {
        parts = vec![string];
    }
    let mut at = caret;
    for p in parts.iter().filter(|p| p.start_byte() < caret) {
        let until = p.end_byte().min(caret);
        at = at + converted(text, *p, quote, until).len() - (until - p.start_byte());
    }
    let title = match quote {
        '\'' => "Convert single-quoted string to double-quoted string",
        _ => "Convert double-quoted string to single-quoted string",
    };
    let edits = parts.iter().map(|p| (p.byte_range(), converted(text, *p, quote, p.end_byte()))).collect();
    Some(PythonIntention { title: title.into(), edits, select: at..at, also: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(text: &str, i: &PythonIntention) -> String {
        let mut out = text.to_owned();
        let mut edits = i.edits.clone();
        edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        for (r, t) in edits {
            out.replace_range(r, &t);
        }
        out
    }

    fn intentions(text: &str, caret: &str, unresolved: &[&str], format: &str) -> Vec<PythonIntention> {
        let at = text.find(caret).unwrap();
        let unresolved: Vec<usize> = unresolved.iter().map(|u| text.find(u).unwrap()).collect();
        Syntax::new().python_intentions(&LanguageId::new("python"), text, at, &unresolved, format, "    ")
    }

    fn titled<'a>(all: &'a [PythonIntention], title: &str) -> &'a PythonIntention {
        all.iter().find(|i| i.title == title).unwrap_or_else(|| panic!("{title} in {all:?}"))
    }

    /// `text` with the caret at `|`, after the quotes of the string there are converted.
    fn quotes(text: &str) -> Option<String> {
        let at = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let all = Syntax::new().python_intentions(&LanguageId::new("python"), &text, at, &[], "rest", "    ");
        let found = all.iter().find(|i| i.title.starts_with("Convert "))?;
        let mut done = apply(&text, found);
        done.insert(found.select.start, '|');
        Some(done)
    }

    #[test]
    fn a_strings_quotes_convert_both_ways_with_their_escapes() {
        for (from, to) in [
            ("x = 'a|b'\n", "x = \"a|b\"\n"),
            ("x = \"a|b\"\n", "x = 'a|b'\n"),
            (r#"x = 'say "hi" it\'s| ok'"#, r#"x = "say \"hi\" it's| ok""#),
            (r"x = b'\n\\|'", r#"x = b"\n\\|""#),
            ("x = 'a' 'b|'\n", "x = \"a\" \"b|\"\n"),
            ("x = \"a\" 'b|'\n", "x = \"a\" \"b|\"\n"),
            ("x = f'{d[\"k\"]} |é'\n", "x = f\"{d['k']} |é\"\n"),
            ("def f():\n    return 'a|'\n", "def f():\n    return \"a|\"\n"),
            // Template strings of Python 3.14, whose fields may hold any quote.
            ("x = t'<a href=\"{url}\">{n:>{w}}|</a>'\n", "x = t\"<a href=\\\"{url}\\\">{n:>{w}}|</a>\"\n"),
            ("x = Rt'\\d{y}|'\n", "x = Rt\"\\d{y}|\"\n"),
            ("x = t'{d[\"k\"]} |b'\n", "x = t\"{d['k']} |b\"\n"),
            ("x = t'{d['k']} |b'\n", "x = t\"{d[\"k\"]} |b\"\n"),
            ("f(t'{d[\"k\"]}', 'b|')\n", "f(t'{d[\"k\"]}', \"b|\")\n"),
        ] {
            assert_eq!(quotes(from).as_deref(), Some(to), "{from}");
        }
    }

    #[test]
    fn strings_whose_value_would_change_keep_their_quotes() {
        for text in [
            "x = '''a|b'''\n",
            "x = 'a|b\n",
            r#"x = r'a"|b'"#,
            r"x = r'a\'|b'",
            "x = f'{d[\"k\"]=} |'\n",
            "x = f'{d[\"k|\"]}'\n",
            "def f():\n    'Do|cs'\n",
            "'Mod|ule'\n",
            "x = |1\n",
        ] {
            assert_eq!(quotes(text), None, "{text}");
        }
    }

    const TASKS: &str = "class Tasks:\n    def add(self, title: str, priority: int = 1) -> Task:\n        if not title:\n            raise ValueError(\"title\")\n        return Task(title, priority)\n";

    #[test]
    fn the_docstring_stub_lists_the_parameters_the_return_and_the_raised_exceptions() {
        let all = intentions(TASKS, "add", &[], "google");
        let stub = titled(&all, "Insert a documentation string stub");
        let done = apply(TASKS, stub);
        assert_eq!(
            done,
            "class Tasks:\n    def add(self, title: str, priority: int = 1) -> Task:\n        \"\"\"\n        \n\n        Args:\n            title:\n            priority:\n\n        Returns:\n\n        Raises:\n            ValueError:\n        \"\"\"\n        if not title:\n            raise ValueError(\"title\")\n        return Task(title, priority)\n"
        );
        assert_eq!(
            &done[..stub.select.start],
            &done[..done.find("\"\"\"\n").unwrap() + 4 + 8],
            "the caret on the summary line"
        );

        let rest = apply(TASKS, titled(&intentions(TASKS, "add", &[], "rest"), "Insert a documentation string stub"));
        assert!(rest.contains("        :param title:\n        :param priority:\n        :return:\n        :raises ValueError:\n        \"\"\""), "{rest}");
        let numpy = apply(TASKS, titled(&intentions(TASKS, "add", &[], "numpy"), "Insert a documentation string stub"));
        assert!(numpy.contains("        Parameters\n        ----------\n        title\n        priority\n\n        Returns\n        -------\n\n        Raises\n        ------\n        ValueError\n"), "{numpy}");
    }

    #[test]
    fn the_docstring_stub_needs_the_caret_on_the_name_and_no_docstring() {
        let documented = "def f(a):\n    \"\"\"Done.\"\"\"\n    return a\n";
        assert!(intentions(documented, "f(", &[], "rest").iter().all(|i| !i.title.starts_with("Insert")));
        assert!(intentions(TASKS, "title:", &[], "rest").iter().all(|i| !i.title.starts_with("Insert")));
        // An inline body moves below the stub; `None` and `__init__` return nothing.
        let inline = "def f(*args, **kw) -> None: pass\n";
        let done = apply(inline, titled(&intentions(inline, "f(", &[], "rest"), "Insert a documentation string stub"));
        assert_eq!(
            done,
            "def f(*args, **kw) -> None:\n    \"\"\"\n    \n    :param args:\n    :param kw:\n    \"\"\"\n    pass\n"
        );
    }

    #[test]
    fn create_from_usage_adds_a_function_or_a_class_above_the_calling_statement() {
        let text = "import os\n\n\ndef main(tasks):\n    print(build_report(tasks, 2, *rest, level=1))\n";
        let all = intentions(text, "build_report", &["build_report"], "rest");
        let function = titled(&all, "Create function 'build_report'");
        let done = apply(text, function);
        assert_eq!(
            done,
            "import os\n\n\ndef build_report(tasks, param1, *args, level):\n    pass\n\n\ndef main(tasks):\n    print(build_report(tasks, 2, *rest, level=1))\n"
        );
        assert_eq!(&done[function.select.clone()], "pass");
        let class = apply(text, titled(&all, "Create class 'build_report'"));
        assert!(
            class.contains(
                "class build_report:\n    def __init__(self, tasks, param1, *args, level):\n        pass\n\n\ndef main"
            ),
            "{class}"
        );
        // An awaited call makes a coroutine; a bare name only a class.
        let text = "async def go():\n    await fetch()\nvalue = Thing\n";
        let all = intentions(text, "fetch", &["fetch", "Thing"], "rest");
        assert!(
            apply(text, titled(&all, "Create function 'fetch'"))
                .starts_with("async def fetch():\n    pass\n\n\nasync def go")
        );
        assert!(all.iter().all(|i| i.title != "Create function 'Thing'"));
        assert!(
            apply(text, titled(&all, "Create class 'Thing'"))
                .contains("await fetch()\nclass Thing:\n    pass\n\n\nvalue = Thing")
        );
    }

    #[test]
    fn type_hints_cope_with_a_default_on_a_later_line() {
        let text = "def fn(a=\n        1, b=2):\n    pass\n";
        let all = intentions(text, "):", &[], "rest");
        let hints = titled(&all, "Add type hints for function 'fn'");
        assert_eq!(apply(text, hints), "def fn(a: int = 1, b: int = 2):\n    pass\n");
        assert_eq!(hints.select.start, text.find("):").unwrap() + 5);
        let text = "def fn(a=  # keep\n        1):\n    pass\n";
        assert!(intentions(text, "):", &[], "rest").iter().all(|i| !i.title.starts_with("Add type")));
    }

    #[test]
    fn type_hints_come_from_literal_defaults() {
        let text = "def add(self, title, priority=1, ratio=-0.5, tag=b'x', name='n', items=[], extra=None, *rest):\n    pass\n";
        let all = intentions(text, "add", &[], "rest");
        let hints = titled(&all, "Add type hints for function 'add'");
        assert_eq!(
            apply(text, hints),
            "def add(self, title, priority: int = 1, ratio: float = -0.5, tag: bytes = b'x', name: str = 'n', items: list = [], extra=None, *rest):\n    pass\n"
        );
        assert!(
            intentions(text, "pass", &[], "rest").iter().all(|i| !i.title.starts_with("Add type")),
            "not in the body"
        );
        let typed = "def f(a: int = 1):\n    pass\n";
        assert!(intentions(typed, "f(", &[], "rest").iter().all(|i| !i.title.starts_with("Add type")));
    }

    #[test]
    fn an_implicitly_concatenated_literal_has_the_type_of_its_parts() {
        let text = "def packet(tag=b'A' b'B', name='a' \"b\"):\n    pass\n";
        let all = intentions(text, "packet", &[], "rest");
        let hints = titled(&all, "Add type hints for function 'packet'");
        assert_eq!(apply(text, hints), "def packet(tag: bytes = b'A' b'B', name: str = 'a' \"b\"):\n    pass\n");
    }
}
