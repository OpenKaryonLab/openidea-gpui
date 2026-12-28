//! IntelliJ IDEA's language injection comments: `// language=SQL`, `/* language=JSON */` or `# language=sql` right
//! before a declaration, statement or argument names the language of the string that follows. Strings joined with `+`
//! are one fragment. [`comment_injections`] finds them for the editor's colours; [`Syntax::inject_language`] and
//! [`Syntax::uninject_language`] write and remove the comment.

use super::{Change, LanguageId, Syntax};
use std::borrow::Cow;
use std::ops::Range;
use tree_sitter::Node;

/// Longer texts have no injected languages: they are looked for on every parse.
const MAX_TEXT: usize = 1_000_000;

/// The ids offered after `language=`, all of them languages with a bundled grammar.
pub const INJECTED_LANGUAGES: &[&str] = &[
    "SQL",
    "PostgreSQL",
    "MySQL",
    "MariaDB",
    "SQLite",
    "TSQL",
    "PLSQL",
    "JSON",
    "YAML",
    "XML",
    "HTML",
    "CSS",
    "JavaScript",
    "TypeScript",
    "GraphQL",
    "Markdown",
    "Shell",
    "Kotlin",
    "Java",
    "Python",
    "Lua",
    "TOML",
];

/// The grammar for the id in a comment: IDEA's ids, a language's name or a usual short form of it.
fn grammar_name(id: &str) -> Cow<'static, str> {
    let id = id.to_lowercase();
    let known = match id.as_str() {
        "genericsql" | "postgresql" | "postgres" | "mysql" | "mariadb" | "sqlite" | "tsql" | "sqlserver" | "plsql"
        | "oracle" | "jpaql" | "jpql" | "hql" => "sql",
        "shell" | "shellscript" | "shell-script" | "sh" | "zsh" => "bash",
        "js" | "ecmascript" | "ecmascript 6" => "javascript",
        "ts" => "typescript",
        "yml" => "yaml",
        "md" => "markdown",
        "gql" => "graphql",
        "py" => "python",
        "kt" => "kotlin",
        "rb" => "ruby",
        "rs" => "rust",
        "golang" => "go",
        "c++" => "cpp",
        "c#" => "csharp",
        "svg" => "xml",
        "json5" | "jsonc" => "json",
        _ => return id.into(),
    };
    known.into()
}

/// How a language writes strings and what a comment can stand before.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Host {
    Java,
    Kotlin,
    Script,
    Python,
    Go,
    Rust,
    Cpp,
    Php,
    Yaml,
}

impl Host {
    /// By language id or grammar name.
    fn of(language: &str) -> Option<Self> {
        Some(match language {
            "java" => Self::Java,
            "kotlin" => Self::Kotlin,
            "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "tsx" => Self::Script,
            "python" => Self::Python,
            "go" => Self::Go,
            "rust" => Self::Rust,
            "c" | "cpp" => Self::Cpp,
            "php" => Self::Php,
            "yaml" => Self::Yaml,
            _ => return None,
        })
    }

    /// Whether a comment right before `node` can name the language of a string in it.
    fn target(self, node: Node, text: &str) -> bool {
        let kind = node.kind();
        if self.literal(node) {
            return self != Self::Yaml && !is_tagged(node);
        }
        match self {
            Self::Java => matches!(
                kind,
                "field_declaration"
                    | "constant_declaration"
                    | "local_variable_declaration"
                    | "expression_statement"
                    | "return_statement"
            ),
            Self::Kotlin => match kind {
                "binary_expression" => self.join(node, text),
                _ => matches!(
                    kind,
                    "property_declaration"
                        | "assignment"
                        | "return_expression"
                        | "call_expression"
                        | "navigation_expression"
                        | "value_argument"
                        | "if_expression"
                        | "unary_expression"
                        | "parenthesized_expression"
                ),
            },
            Self::Script => matches!(
                kind,
                "lexical_declaration"
                    | "variable_declaration"
                    | "expression_statement"
                    | "return_statement"
                    | "export_statement"
                    | "field_definition"
                    | "public_field_definition"
            ),
            Self::Python => matches!(kind, "expression_statement" | "return_statement" | "concatenated_string"),
            Self::Go => matches!(
                kind,
                "const_declaration"
                    | "var_declaration"
                    | "const_spec"
                    | "var_spec"
                    | "assignment_statement"
                    | "short_var_declaration"
                    | "expression_statement"
                    | "return_statement"
                    | "go_statement"
                    | "defer_statement"
            ),
            Self::Rust => matches!(kind, "const_item" | "static_item" | "let_declaration" | "expression_statement"),
            Self::Cpp => match kind {
                "binary_expression" => self.join(node, text),
                _ => matches!(
                    kind,
                    "declaration"
                        | "field_declaration"
                        | "expression_statement"
                        | "return_statement"
                        | "concatenated_string"
                        | "user_defined_literal"
                ),
            },
            Self::Php => match kind {
                "binary_expression" => self.join(node, text),
                _ => matches!(
                    kind,
                    "expression_statement"
                        | "return_statement"
                        | "const_declaration"
                        | "property_declaration"
                        | "echo_statement"
                        | "throw_expression"
                ),
            },
            // A scalar with its anchor and tag; not a mapping, whose comment names the first pair's value.
            Self::Yaml => match kind {
                "flow_node" | "block_node" => children(node).any(|c| self.literal(c)),
                _ => matches!(kind, "block_mapping_pair" | "block_sequence_item"),
            },
        }
    }

    fn literal(self, node: Node) -> bool {
        let kind = node.kind();
        match self {
            Self::Java => kind == "string_literal",
            Self::Kotlin => matches!(kind, "string_literal" | "multiline_string_literal"),
            Self::Script => matches!(kind, "string" | "template_string") && node.is_named(),
            Self::Python => kind == "string",
            Self::Go => matches!(kind, "interpreted_string_literal" | "raw_string_literal"),
            Self::Rust | Self::Cpp => matches!(kind, "string_literal" | "raw_string_literal"),
            Self::Php => matches!(kind, "string" | "encapsed_string" | "heredoc" | "nowdoc") && node.is_named(),
            Self::Yaml => {
                matches!(kind, "plain_scalar" | "single_quote_scalar" | "double_quote_scalar" | "block_scalar")
            }
        }
    }

    /// Whether the strings in `node` are parts of one text.
    fn join(self, node: Node, text: &str) -> bool {
        match node.kind() {
            "concatenated_string" | "user_defined_literal" => true,
            "parenthesized_expression" => self != Self::Yaml,
            "binary_expression" | "binary_operator" => {
                let operator = if self == Self::Php { "." } else { "+" };
                let mut before = node.start_byte();
                let Some(found) = children(node).find(|c| {
                    let found = !c.is_named() && c.kind() == operator;
                    if !found && c.is_named() && !c.is_extra() {
                        before = c.end_byte();
                    }
                    found
                }) else {
                    return false;
                };
                // A Kotlin statement ends before a `+` on the next line, except in parentheses.
                self != Self::Kotlin || !text[before..found.start_byte()].contains('\n') || in_parentheses(node)
            }
            _ => false,
        }
    }

    /// Nodes that are not searched for the string: the bodies of nested functions and classes.
    fn opaque(self, node: Node) -> bool {
        let kind = node.kind();
        match self {
            Self::Java => matches!(
                kind,
                "block" | "class_body" | "interface_body" | "enum_body" | "lambda_expression" | "annotation"
            ),
            Self::Kotlin => {
                matches!(
                    kind,
                    "block"
                        | "function_body"
                        | "class_body"
                        | "lambda_literal"
                        | "anonymous_function"
                        | "annotation"
                        | "getter"
                        | "setter"
                )
            }
            Self::Script => {
                matches!(kind, "statement_block" | "class_body" | "arrow_function" | "function_expression")
            }
            Self::Python => matches!(kind, "block" | "lambda"),
            Self::Go => matches!(kind, "block" | "func_literal" | "field_declaration_list"),
            Self::Rust => matches!(kind, "block" | "declaration_list" | "closure_expression"),
            Self::Cpp => matches!(
                kind,
                "compound_statement" | "field_declaration_list" | "lambda_expression" | "enumerator_list"
            ),
            Self::Php => matches!(
                kind,
                "compound_statement"
                    | "declaration_list"
                    | "anonymous_function"
                    | "anonymous_function_creation_expression"
                    | "arrow_function"
                    | "match_block"
            ),
            Self::Yaml => matches!(kind, "block_mapping" | "block_sequence" | "flow_mapping" | "flow_sequence"),
        }
    }

    /// The first string of `node` that is its value.
    fn first_literal<'t>(self, node: Node<'t>) -> Option<Node<'t>> {
        if self.literal(node) {
            return Some(node);
        }
        if self.opaque(node) {
            return None;
        }
        if node.kind() == "block_mapping_pair" {
            return self.first_literal(node.child_by_field_name("value")?);
        }
        let kids: Vec<Node> = children(node).filter(|c| c.is_named() && !c.is_extra()).collect();
        // Kotlin: the condition of an `if`, and the index a value is stored at.
        let skipped = match node.kind() {
            "if_expression" if self == Self::Kotlin => 1,
            "assignment" if self == Self::Kotlin && kids[0].kind() == "index_expression" => 1,
            _ => 0,
        };
        kids.into_iter().skip(skipped).find_map(|c| self.first_literal(c))
    }

    /// The strings of the text that `literal` is a part of, joined from the byte `from` on.
    fn joined<'t>(self, literal: Node<'t>, from: usize, text: &str) -> Vec<Node<'t>> {
        let mut root = literal;
        while let Some(parent) = root.parent().filter(|p| p.start_byte() >= from && self.join(*p, text)) {
            root = parent;
        }
        let mut found = Vec::new();
        self.collect(root, text, &mut found);
        found
    }

    fn collect<'t>(self, node: Node<'t>, text: &str, out: &mut Vec<Node<'t>>) {
        if self.literal(node) {
            out.push(node);
        } else if self.join(node, text) {
            children(node).for_each(|c| self.collect(c, text, out));
        }
    }

    /// The strings that a comment ending right before the byte `at` names.
    fn named_at<'t>(self, root: Node<'t>, at: usize, text: &str) -> Vec<Node<'t>> {
        let Some(mut leaf) = root.descendant_for_byte_range(at, (at + 1).min(text.len())) else { return Vec::new() };
        if leaf.start_byte() != at {
            return Vec::new();
        }
        if self == Self::Kotlin {
            // A `+` on a line of its own statement is read as going on with the statement above.
            if leaf.kind() == "+" && leaf.parent().is_some_and(|p| p.kind() == "binary_expression") {
                let next = std::iter::successors(leaf.next_sibling(), Node::next_sibling).find(|n| !n.is_extra());
                return next.map_or_else(Vec::new, |n| self.fragment(n, text));
            }
            // An annotation above a declaration is a statement before it.
            let mut statement = leaf;
            while let Some(parent) = statement.parent().filter(|p| p.start_byte() == at && p.parent().is_some()) {
                statement = parent;
            }
            if statement.kind() == "annotated_expression" {
                let next = std::iter::successors(statement.next_sibling(), Node::next_sibling).find(|n| !n.is_extra());
                if let Some(next) = next {
                    return self.named_at(root, next.start_byte(), text);
                }
            }
        }
        let mut target = None;
        loop {
            if self.target(leaf, text) {
                target = Some(leaf);
            }
            match leaf.parent().filter(|p| p.start_byte() == at) {
                Some(parent) => leaf = parent,
                None => break,
            }
        }
        target.map_or_else(Vec::new, |t| self.fragment(t, text))
    }

    fn fragment<'t>(self, target: Node<'t>, text: &str) -> Vec<Node<'t>> {
        self.first_literal(target).map_or_else(Vec::new, |l| self.joined(l, target.start_byte(), text))
    }

    /// The text of `literal` without its quotes, substitutions and escapes.
    fn content(self, literal: Node, text: &str) -> Vec<Range<usize>> {
        let source = &text[literal.byte_range()];
        let start = literal.start_byte();
        match literal.kind() {
            "plain_scalar" => return vec![literal.byte_range()],
            "block_scalar" => {
                let Some(body) = source.find('\n').map(|i| i + 1) else { return Vec::new() };
                let lines = source[body..].lines().filter(|l| !l.trim().is_empty());
                let indent = lines.map(|l| l.len() - l.trim_start_matches(' ').len()).min().unwrap_or(0);
                return dedented(&source[body..], start + body, &" ".repeat(indent));
            }
            "heredoc" | "nowdoc" => {
                let Some(body) = children(literal).find(|c| matches!(c.kind(), "heredoc_body" | "nowdoc_body")) else {
                    return Vec::new();
                };
                let last = source.rfind('\n').map_or("", |i| &source[i + 1..]);
                let indent = &last[..last.len() - last.trim_start_matches([' ', '\t']).len()];
                let own = &text[body.byte_range()];
                let skipped = own.len() - own.trim_start_matches('\r').trim_start_matches('\n').len();
                let skipped = if own.starts_with(['\r', '\n']) { skipped.min(2) } else { 0 };
                let lines = dedented(&own[skipped..], body.start_byte() + skipped, indent);
                return minus(lines, &holes(body));
            }
            _ => {}
        }
        let Some((open, close)) = delimiters(source) else { return Vec::new() };
        let closed = source.len() >= open + close.len() && source.ends_with(&close);
        let end = if closed { source.len() - close.len() } else { source.len() };
        if end <= open {
            return Vec::new();
        }
        let body = start + open..start + end;
        let holes = if self == Self::Kotlin { kotlin_holes(literal, text, body.clone()) } else { holes(literal) };
        minus(vec![body], &holes)
    }
}

fn children<'t>(node: Node<'t>) -> impl Iterator<Item = Node<'t>> {
    let mut cursor = node.walk();
    let mut more = cursor.goto_first_child();
    std::iter::from_fn(move || {
        let found = more.then(|| cursor.node());
        more = more && cursor.goto_next_sibling();
        found
    })
}

/// Whether `node` stands in the parentheses of an expression or a call, not in a block inside them.
fn in_parentheses(node: Node) -> bool {
    std::iter::successors(node.parent(), Node::parent)
        .find_map(|p| match p.kind() {
            "parenthesized_expression" | "value_arguments" | "index_expression" => Some(true),
            "block" | "lambda_literal" | "class_body" => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

/// The template of a tagged template: a comment can't stand between the tag and it.
fn is_tagged(node: Node) -> bool {
    node.kind() == "template_string" && node.parent().is_some_and(|p| p.kind() == "call_expression")
}

/// The length of the opening quotes, with their prefix, and the closing ones.
fn delimiters(source: &str) -> Option<(usize, String)> {
    let prefix = source.bytes().take_while(u8::is_ascii_alphanumeric).count();
    let raw = source[..prefix].ends_with(['r', 'R']);
    let rest = &source[prefix..];
    let hashes = rest.bytes().take_while(|b| *b == b'#').count();
    if raw && hashes > 0 {
        return rest[hashes..].starts_with('"').then(|| (prefix + hashes + 1, format!("\"{}", "#".repeat(hashes))));
    }
    if source[..prefix].ends_with('R')
        && let Some(tag) = rest.strip_prefix('"').and_then(|r| r.split_once('(')).map(|(tag, _)| tag)
        && !tag.contains(['"', ')', '\\', '\n', ' '])
    {
        return Some((prefix + tag.len() + 2, format!("){tag}\"")));
    }
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\'' | '`'))?;
    let triple = quote.to_string().repeat(3);
    if quote != '`' && rest.starts_with(&triple) {
        return Some((prefix + 3, triple));
    }
    Some((prefix + 1, quote.into()))
}

/// The parts of a string that are not its text: escapes and substitutions.
fn holes(node: Node) -> Vec<Range<usize>> {
    const TEXT: &[&str] = &["string_content", "fragment", "literal_content", "nowdoc_string", "heredoc_body"];
    let mut found = Vec::new();
    for child in children(node) {
        if TEXT.iter().any(|t| child.kind().ends_with(t)) {
            found.extend(holes(child));
        } else {
            found.push(child.byte_range());
        }
    }
    found
}

/// As [`holes`]: a substitution begins with as many `$` as stand before the string, one without any.
fn kotlin_holes(literal: Node, text: &str, body: Range<usize>) -> Vec<Range<usize>> {
    let start = literal.start_byte();
    let dollars = text[..start].bytes().rev().take_while(|b| *b == b'$').count().max(1);
    let raw = literal.kind() == "multiline_string_literal";
    let bytes = &text.as_bytes()[..body.end];
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = Vec::new();
    let mut at = body.start;
    while at < body.end {
        match bytes[at] {
            b'\\' if !raw => {
                let next = text[at + 1..body.end].chars().next();
                let len = match next {
                    Some('u') => 1 + text[at + 2..body.end].bytes().take(4).take_while(u8::is_ascii_hexdigit).count(),
                    Some(c) => c.len_utf8(),
                    None => 0,
                };
                found.push(at..at + 1 + len);
                at += 1 + len;
            }
            b'$' => {
                let run = bytes[at..].iter().take_while(|b| **b == b'$').count();
                let name = at + run;
                let rest = &text[name..body.end];
                let end = match rest.chars().next() {
                    Some('{') => {
                        let node = literal.descendant_for_byte_range(name, name + 1);
                        let within = std::iter::successors(node, Node::parent).find(|n| n.kind() == "interpolation");
                        within.map_or(body.end, |n| n.end_byte())
                    }
                    Some('`') => rest[1..].find('`').map_or(name, |i| name + i + 2),
                    Some(c) if ident(c) && !c.is_numeric() => name + rest.find(|c| !ident(c)).unwrap_or(rest.len()),
                    _ => name,
                };
                if run >= dollars && end > name {
                    found.push(name - dollars..end);
                    at = end;
                } else {
                    at = name;
                }
            }
            _ => at += 1,
        }
    }
    found
}

fn minus(ranges: Vec<Range<usize>>, holes: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    for range in ranges {
        let mut from = range.start;
        for hole in holes.iter().filter(|h| h.start < range.end && h.end > range.start) {
            if hole.start > from {
                out.push(from..hole.start);
            }
            from = from.max(hole.end);
        }
        if from < range.end {
            out.push(from..range.end);
        }
    }
    out
}

/// The lines of `text`, which starts at the byte `base`, without the indentation `indent` or what they have of it.
fn dedented(text: &str, base: usize, indent: &str) -> Vec<Range<usize>> {
    if indent.is_empty() {
        return (!text.is_empty()).then(|| base..base + text.len()).into_iter().collect();
    }
    let mut at = base;
    let lines = text.split_inclusive('\n').map(|line| {
        let shared = line.bytes().zip(indent.bytes()).take_while(|(a, b)| a == b).count();
        at += line.len();
        at - line.len() + shared..at
    });
    lines.filter(|r| !r.is_empty()).collect()
}

/// The comment that contains the byte `at`.
fn comment_at(root: Node, at: usize) -> Option<Node> {
    let node = root.descendant_for_byte_range(at, at + 1)?;
    std::iter::successors(Some(node), Node::parent).find(|n| n.kind().ends_with("comment"))
}

/// Where the id of a `language=` comment starts, and the id as far as it is written.
fn language_id(host: Host, comment: &str) -> Option<(usize, &str)> {
    let marks = if let Some(rest) = comment.strip_prefix("/*") {
        // KDoc is documentation.
        let stars = rest.len() - rest.trim_start_matches('*').len();
        if host == Host::Kotlin && stars > 0 {
            return None;
        }
        2 + stars
    } else if comment.starts_with("//") {
        2
    } else if comment.starts_with('#') {
        1
    } else {
        return None;
    };
    let rest = comment[marks..].trim_start().strip_prefix("language")?.trim_start().strip_prefix('=')?;
    let rest = rest.trim_start_matches([' ', '\t']);
    let len = rest.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | '+' | '#' | '-'));
    Some((comment.len() - rest.len(), &rest[..len.unwrap_or(rest.len())]))
}

/// Whether [`comment_injections`] finds anything in the language or grammar `language`.
pub fn takes_language_comments(language: &str) -> bool {
    Host::of(language).is_some()
}

/// The strings in a tree of the grammar `language` that a comment gives a language: that language's grammar and the
/// text in it.
pub fn comment_injections(language: &str, root: Node, text: &str) -> Vec<(Cow<'static, str>, Vec<Range<usize>>)> {
    let Some(host) = Host::of(language).filter(|_| text.len() <= MAX_TEXT) else { return Vec::new() };
    let mut found = Vec::new();
    for (at, _) in text.match_indices("language") {
        let Some(comment) = comment_at(root, at) else { continue };
        let source = &text[comment.byte_range()];
        let own = source.find("language").is_some_and(|i| comment.start_byte() + i == at);
        let Some((_, id)) = language_id(host, source).filter(|(_, id)| own && !id.is_empty()) else { continue };
        let end = comment.start_byte() + source.trim_end().len();
        let next = text.len() - text[end..].trim_start().len();
        let ranges: Vec<_> = host.named_at(root, next, text).iter().flat_map(|l| host.content(*l, text)).collect();
        if !ranges.is_empty() {
            found.push((grammar_name(id), ranges));
        }
    }
    found
}

/// Whether the string has a language already: a tag names it, or the annotation it is in.
fn embedded(host: Host, literal: Node, text: &str) -> bool {
    match host {
        Host::Script => {
            is_tagged(literal) && {
                let tag = literal.parent().and_then(|p| p.child_by_field_name("function"));
                let name = tag.map_or("", |t| &text[t.byte_range()]);
                matches!(name, "css" | "html" | "js" | "json" | "sql" | "ts" | "yaml" | "yml" | "gql" | "graphql")
            }
        }
        Host::Java => {
            let around = std::iter::successors(literal.parent(), Node::parent).find(|n| n.kind() == "annotation");
            let name = around.and_then(|a| a.child_by_field_name("name")).map_or("", |n| &text[n.byte_range()]);
            let name = name.rsplit('.').next().unwrap_or_default();
            let script = text[literal.byte_range()].trim_start_matches('"').trim_start().starts_with("<script");
            matches!(name, "Select" | "Insert" | "Update" | "Delete" | "NativeQuery") && !script
        }
        _ => false,
    }
}

/// The strings of the text the caret is in, but not in the code of a substitution, a path or a tag.
fn string_at<'t>(host: Host, root: Node<'t>, text: &str, caret: usize) -> Option<Vec<Node<'t>>> {
    let sides = [(caret, caret + 1), (caret.wrapping_sub(1), caret)];
    for (from, to) in sides.into_iter().filter(|(from, to)| from < to && *to <= text.len()) {
        let leaf = root.descendant_for_byte_range(from, to);
        let Some(literal) = std::iter::successors(leaf, Node::parent).find(|n| host.literal(*n)) else { continue };
        let source = literal.byte_range();
        // On the far side of a quote the caret is outside.
        if caret <= source.start && literal.kind() != "plain_scalar" || caret > source.end {
            continue;
        }
        let quoted = !matches!(literal.kind(), "plain_scalar" | "block_scalar");
        if quoted && caret == source.end {
            continue;
        }
        let code = |n: &Node| {
            let kind = n.kind();
            n.id() != literal.id() && (kind.contains("interpolation") || kind.contains("substitution"))
                || host == Host::Php && matches!(kind, "variable_name" | "member_access_expression")
        };
        if std::iter::successors(leaf, Node::parent).take_while(|n| n.id() != literal.id()).any(|n| code(&n)) {
            continue;
        }
        const NOT_TEXT: &[&str] = &[
            "import_statement",
            "import_spec",
            "field_declaration",
            "preproc_include",
            "preproc_line",
            "linkage_specification",
            "extern_modifier",
            "module",
        ];
        let parent = literal.parent().map_or("", |p| p.kind());
        let path = match parent {
            "field_declaration" => host == Host::Go,
            // `export * from "./a"`; of Python, `module` is the whole file.
            "export_statement" => true,
            "module" => host == Host::Script,
            _ => NOT_TEXT.contains(&parent),
        };
        if path {
            continue;
        }
        return Some(host.joined(literal, 0, text));
    }
    None
}

/// The nodes in front of which a comment names the language of `literals`, from the inside out; the outermost of those
/// that start at one place.
fn places<'t>(host: Host, root: Node<'t>, literals: &[Node<'t>], text: &str) -> Vec<Node<'t>> {
    let mut found: Vec<Node> = Vec::new();
    for mut node in std::iter::successors(literals.first().copied(), Node::parent) {
        if !host.target(node, text) {
            continue;
        }
        // Kotlin's annotations stand before the declaration.
        while let Some(before) = node.prev_named_sibling().filter(|n| n.kind() == "annotated_expression") {
            node = before;
        }
        let named = host.named_at(root, node.start_byte(), text);
        if named.iter().map(Node::id).eq(literals.iter().map(Node::id)) {
            found.pop_if(|last| last.start_byte() == node.start_byte());
            found.push(node);
        }
    }
    found
}

/// The `language=` comment that ends right before the byte `at`.
fn comment_before<'t>(host: Host, root: Node<'t>, at: usize, text: &str) -> Option<Node<'t>> {
    let end = text[..at].trim_end().len();
    let comment = comment_at(root, end.checked_sub(1)?)?;
    let source = &text[comment.byte_range()];
    let whole = comment.start_byte() + source.trim_end().len() == end;
    language_id(host, source).filter(|(_, id)| whole && !id.is_empty()).map(|_| comment)
}

fn line_of(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

impl Syntax {
    fn in_string<R>(
        &self,
        lang: &LanguageId,
        text: &str,
        caret: usize,
        read: impl FnOnce(Host, Node, &[Node]) -> Option<R>,
    ) -> Option<R> {
        let host = Host::of(lang.as_str()).filter(|_| text.len() <= MAX_TEXT && text.is_char_boundary(caret))?;
        let found = self.with_parsed(lang, text, &|| false, |p| {
            let root = p.tree.root_node();
            read(host, root, &string_at(host, root, text, caret)?)
        });
        found.ok()?
    }

    /// Writes the comment that names `id` as the language of the string at `caret`: above the declaration, statement
    /// or string, or right before the string. `None` where it has a language or no comment fits.
    pub fn inject_language(&self, lang: &LanguageId, text: &str, caret: usize, id: &str) -> Option<Change> {
        self.in_string(lang, text, caret, |host, root, literals| {
            let literal = *literals.first()?;
            let places = places(host, root, literals, text);
            if embedded(host, literal, text)
                || places.iter().any(|n| comment_before(host, root, n.start_byte(), text).is_some())
            {
                return None;
            }
            let line = if matches!(host, Host::Python | Host::Yaml) { "#" } else { "//" };
            let inline = line == "//";
            let mut above = None;
            for target in &places {
                let at = target.start_byte();
                let own = line_of(text, at);
                if !text[own..at].trim().is_empty() {
                    continue;
                }
                // A comment can't stand between a line continued with `\` and the next one.
                if text[..own].trim_end_matches(['\r', '\n']).ends_with('\\') {
                    continue;
                }
                // A bracket opened above the string's line: the comment goes to the string.
                let from = line_of(text, literal.start_byte());
                let mut around = std::iter::successors(Some(literal), Node::parent)
                    .take_while(|n| n.id() != target.id() && n.start_byte() >= at);
                if inline && around.any(|n| n.start_byte() < from) {
                    break;
                }
                above = Some((own, &text[own..at]));
                break;
            }
            let edit = match above {
                Some((own, indent)) => {
                    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
                    (own..own, format!("{indent}{line} language={id}{newline}"))
                }
                None => {
                    let at = places.first().filter(|_| inline)?.start_byte();
                    (at..at, format!("/* language={id} */ "))
                }
            };
            let after = caret + edit.1.len();
            Some(Change { edits: vec![edit], caret: after })
        })
    }

    /// Deletes the comment that names the language of the string at `caret`, with its line when nothing else is on it.
    pub fn uninject_language(&self, lang: &LanguageId, text: &str, caret: usize) -> Option<Change> {
        self.in_string(lang, text, caret, |host, root, literals| {
            let places = places(host, root, literals, text);
            let comment = places.iter().find_map(|n| comment_before(host, root, n.start_byte(), text))?;
            let source = &text[comment.byte_range()];
            let (from, to) = (comment.start_byte(), comment.start_byte() + source.trim_end().len());
            let first = line_of(text, from);
            let end = text[to..].find('\n').map_or(text.len(), |i| to + i);
            let (before, after) = (&text[first..from], &text[to..end]);
            let cut = if !after.trim().is_empty() {
                from..to + after.len() - after.trim_start().len()
            } else if before.trim().is_empty() {
                first..(end + 1).min(text.len())
            } else {
                first + before.trim_end().len()..to
            };
            let caret = caret - cut.len();
            Some(Change { edits: vec![(cut, String::new())], caret })
        })
    }

    /// Where the id after `language=` starts when `caret` is at the end of it, in a comment.
    pub fn language_id_at(&self, lang: &LanguageId, text: &str, caret: usize) -> Option<usize> {
        let host = Host::of(lang.as_str()).filter(|_| text.len() <= MAX_TEXT)?;
        if !text.get(line_of(text, caret)..caret)?.contains("language") {
            return None;
        }
        let found = self.with_parsed(lang, text, &|| false, |p| {
            let comment = comment_at(p.tree.root_node(), caret.checked_sub(1)?)?;
            let start = comment.start_byte();
            let (from, id) = language_id(host, &text[start..caret])?;
            (start + from + id.len() == caret).then_some(start + from)
        });
        found.ok()?
    }
}

#[cfg(test)]
#[path = "langcomment_tests.rs"]
mod tests;
