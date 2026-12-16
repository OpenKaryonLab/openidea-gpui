//! Kotlin `@Deprecated(…, ReplaceWith(…))` migration over the tree-sitter tree: the annotation of a declaration, the
//! replacement of one usage (arguments in place of the parameters, evaluation order kept) and the imports a file then
//! needs. A usage that cannot be migrated safely comes back with the reason, for the user to review.
//! Offsets are byte offsets into the text.

use super::kotlin_refactor::{KotlinEdits, child_kind, is_type, kotlin, named_children, parameters, text_of};
use super::{Grammar, parse};
use crate::{LanguageId, Syntax};
use std::collections::BTreeMap;
use std::ops::Range;
use tree_sitter::{Node, Tree};

/// What a snippet is parsed as: the expression is the value of this property.
const WRAP: &str = "val __r = ";
/// Packages every Kotlin file sees without an import.
const DEFAULT_PACKAGES: &[&str] = &[
    "kotlin",
    "kotlin.annotation",
    "kotlin.collections",
    "kotlin.comparisons",
    "kotlin.io",
    "kotlin.ranges",
    "kotlin.sequences",
    "kotlin.text",
    "kotlin.jvm",
    "java.lang",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeprecatedKind {
    Function,
    Property,
    Class,
    Constructor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiverKind {
    None,
    Member,
    Extension,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplaceParam {
    pub name: String,
    pub default: Option<String>,
    pub vararg: bool,
}

/// A deprecated declaration with its `ReplaceWith`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinDeprecated {
    /// The name its usages carry (the class for a constructor).
    pub name: String,
    pub name_range: Range<usize>,
    pub kind: DeprecatedKind,
    pub receiver: ReceiverKind,
    pub params: Vec<ReplaceParam>,
    /// Type parameters of the declaration: they mean nothing at a usage.
    pub type_params: Vec<String>,
    pub expression: String,
    pub imports: Vec<String>,
}

/// The text a usage becomes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinReplacement {
    pub range: Range<usize>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplaceOutcome {
    Replace(KotlinReplacement),
    /// Not migrated by guessing: why.
    Review(String),
    /// Not a usage of the code (an import).
    Skip,
}

struct Parsed {
    tree: Tree,
    src: String,
}

impl Parsed {
    fn expr(&self) -> Option<Node<'_>> {
        let root = self.tree.root_node();
        if root.has_error() {
            return None;
        }
        let decl = child_kind(root, "property_declaration")?;
        let e = named_children(decl).into_iter().last()?;
        (e.start_byte() == WRAP.len() && e.end_byte() == self.src.len()).then_some(e)
    }
}

fn parse_expr(g: &Grammar, expr: &str) -> Option<Parsed> {
    let src = format!("{WRAP}{}", expr.trim());
    let tree = parse(&g.language, &src, None)?;
    let parsed = Parsed { tree, src };
    parsed.expr()?;
    Some(parsed)
}

fn atomic_node(n: Node, src: &str) -> bool {
    match n.kind() {
        "identifier"
        | "string_literal"
        | "multiline_string_literal"
        | "character_literal"
        | "number_literal"
        | "float_literal"
        | "collection_literal"
        | "this_expression"
        | "super_expression"
        | "parenthesized_expression"
        | "call_expression"
        | "navigation_expression"
        | "index_expression"
        | "object_literal" => true,
        "unary_expression" => !text_of(n, src).starts_with(['+', '-', '!']),
        _ => false,
    }
}

/// Whether `text` is a primary or postfix expression, which needs no parentheses as an operand or a receiver.
fn is_atomic(g: &Grammar, text: &str) -> bool {
    // A prefix operator may bind looser than a navigation that follows, so the whole text is wrapped.
    !text.trim_start().starts_with(['+', '-', '!'])
        && parse_expr(g, text).is_some_and(|p| p.expr().is_some_and(|e| atomic_node(e, &p.src)))
}

fn plain_string(n: Node) -> bool {
    matches!(n.kind(), "string_literal" | "multiline_string_literal")
        && !named_children(n).iter().any(|c| c.kind() == "interpolation")
}

fn signed_number(n: Node, src: &str) -> bool {
    n.kind() == "unary_expression"
        && text_of(n, src).starts_with(['+', '-'])
        && n.child_by_field_name("argument").is_some_and(|a| matches!(a.kind(), "number_literal" | "float_literal"))
}

/// Literals, plain names, `this` and lambdas: evaluating them twice or never changes nothing.
fn is_pure(g: &Grammar, text: &str) -> bool {
    parse_expr(g, text).is_some_and(|p| {
        p.expr().is_some_and(|e| {
            matches!(
                e.kind(),
                "identifier"
                    | "number_literal"
                    | "float_literal"
                    | "character_literal"
                    | "this_expression"
                    | "lambda_literal"
            ) || plain_string(e)
                || signed_number(e, &p.src)
        })
    })
}

fn is_literal(g: &Grammar, text: &str) -> bool {
    parse_expr(g, text).is_some_and(|p| {
        p.expr().is_some_and(|e| {
            matches!(e.kind(), "number_literal" | "float_literal" | "character_literal")
                || plain_string(e)
                || signed_number(e, &p.src)
                || (e.kind() == "identifier" && matches!(text_of(e, &p.src), "true" | "false" | "null"))
        })
    })
}

fn unescape(escape: &str) -> Option<char> {
    let body = escape.strip_prefix('\\')?;
    match body {
        "n" => Some('\n'),
        "t" => Some('\t'),
        "r" => Some('\r'),
        "b" => Some('\u{8}'),
        "'" | "\"" | "\\" | "$" => body.chars().next(),
        _ => u32::from_str_radix(body.strip_prefix('u')?, 16).ok().and_then(char::from_u32),
    }
}

const NOT_PLAIN: &str = "The ReplaceWith expression is not a plain string (a template or a constant)";

/// The value of a string literal, or of literals joined by `+`.
fn literal(n: Node, text: &str) -> Result<String, String> {
    match n.kind() {
        "string_literal" | "multiline_string_literal" => {
            let raw = text_of(n, text);
            let dollar = raw.match_indices('$').any(|(i, _)| {
                !raw[..i].ends_with('\\')
                    && raw[i + 1..].starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '{')
            });
            if dollar {
                return Err(NOT_PLAIN.into());
            }
            let mut out = String::new();
            for c in named_children(n) {
                match c.kind() {
                    "string_content" => out.push_str(text_of(c, text)),
                    "escape_sequence" => out.push(unescape(text_of(c, text)).ok_or(NOT_PLAIN)?),
                    _ => return Err(NOT_PLAIN.into()),
                }
            }
            Ok(out)
        }
        "binary_expression" => {
            let (left, right) = (n.child_by_field_name("left"), n.child_by_field_name("right"));
            let (Some(left), Some(right)) = (left, right) else { return Err(NOT_PLAIN.into()) };
            if text[left.end_byte()..right.start_byte()].trim() != "+" {
                return Err(NOT_PLAIN.into());
            }
            Ok(literal(left, text)? + &literal(right, text)?)
        }
        "parenthesized_expression" => literal(n.named_child(0).ok_or(NOT_PLAIN)?, text),
        _ => Err(NOT_PLAIN.into()),
    }
}

struct Arg<'t> {
    label: Option<String>,
    node: Node<'t>,
    spread: bool,
}

fn value_args<'t>(list: Node<'t>, text: &str) -> Vec<Arg<'t>> {
    named_children(list)
        .into_iter()
        .filter(|a| a.kind() == "value_argument")
        .filter_map(|a| {
            let parts: Vec<Node> = named_children(a).into_iter().filter(|p| !p.kind().ends_with("_comment")).collect();
            let node = *parts.last()?;
            let labelled = parts.len() > 1
                && parts[0].kind() == "identifier"
                && text[parts[0].end_byte()..parts[1].start_byte()].contains('=');
            let from = if labelled { parts[0].end_byte() } else { a.start_byte() };
            Some(Arg {
                label: labelled.then(|| text_of(parts[0], text).to_owned()),
                node,
                spread: node.kind() == "spread_expression" || text[from..node.start_byte()].contains('*'),
            })
        })
        .collect()
}

fn declaration_at<'t>(tree: &'t Tree, at: usize) -> Option<Node<'t>> {
    let root = tree.root_node();
    let mut n = root.descendant_for_byte_range(at, (at + 1).min(root.end_byte()))?;
    loop {
        if matches!(
            n.kind(),
            "function_declaration" | "property_declaration" | "class_declaration" | "secondary_constructor"
        ) {
            return Some(n);
        }
        n = n.parent()?;
    }
}

fn deprecated_arguments<'t>(decl: Node<'t>, text: &str) -> Option<Node<'t>> {
    let modifiers = child_kind(decl, "modifiers")?;
    named_children(modifiers).into_iter().filter(|a| a.kind() == "annotation").find_map(|a| {
        let call = child_kind(a, "constructor_invocation")?;
        let ty = call.named_child(0)?;
        matches!(text_of(ty, text), "Deprecated" | "kotlin.Deprecated").then(|| child_kind(call, "value_arguments"))?
    })
}

fn strings(n: Node, text: &str) -> Result<Vec<String>, String> {
    let items = match n.kind() {
        "collection_literal" => named_children(n),
        "call_expression" => {
            let list = child_kind(n, "value_arguments").ok_or(NOT_PLAIN)?;
            value_args(list, text).into_iter().map(|a| a.node).collect()
        }
        _ => vec![n],
    };
    items.into_iter().map(|i| literal(i, text)).collect()
}

fn replace_with(args: Node, text: &str) -> Result<(String, Vec<String>), String> {
    let list = value_args(args, text);
    let node = list
        .iter()
        .find(|a| a.label.as_deref() == Some("replaceWith"))
        .or_else(|| list.get(1).filter(|a| a.label.is_none()))
        .map(|a| a.node)
        .ok_or("This @Deprecated has no ReplaceWith")?;
    let ok = node.kind() == "call_expression"
        && node.named_child(0).is_some_and(|c| matches!(text_of(c, text), "ReplaceWith" | "kotlin.ReplaceWith"));
    if !ok {
        return Err("The ReplaceWith is not written out in the annotation".into());
    }
    let with = value_args(child_kind(node, "value_arguments").ok_or("ReplaceWith has no arguments")?, text);
    let unlabelled: Vec<&Arg> = with.iter().filter(|a| a.label.is_none()).collect();
    let expression = with
        .iter()
        .find(|a| a.label.as_deref() == Some("expression"))
        .or(unlabelled.first().copied())
        .ok_or("ReplaceWith has no expression")?;
    let expression = literal(expression.node, text)?;
    if expression.trim().is_empty() {
        return Err("ReplaceWith has an empty expression".into());
    }
    let mut imports = Vec::new();
    for a in &with {
        if a.label.as_deref() == Some("imports") {
            imports.extend(strings(a.node, text)?);
        }
    }
    let skip = usize::from(with.iter().all(|a| a.label.as_deref() != Some("expression")));
    for a in unlabelled.iter().skip(skip) {
        imports.extend(strings(a.node, text)?);
    }
    let imports = imports.into_iter().map(|i| i.trim().trim_start_matches("import ").trim().to_owned()).collect();
    Ok((expression, imports))
}

fn class_params(ctor: Node, text: &str) -> Vec<ReplaceParam> {
    let Some(list) = child_kind(ctor, "class_parameters") else { return Vec::new() };
    named_children(list)
        .into_iter()
        .filter(|c| c.kind() == "class_parameter")
        .filter_map(|c| {
            let name = named_children(c).into_iter().find(|n| n.kind() == "identifier")?;
            let mut cursor = c.walk();
            let mut after_eq = false;
            let mut default = None;
            for child in c.children(&mut cursor) {
                if after_eq && child.is_named() {
                    default = Some(text_of(child, text).to_owned());
                    break;
                }
                after_eq = child.kind() == "=";
            }
            let vararg = child_kind(c, "modifiers").is_some_and(|m| text_of(m, text).contains("vararg"));
            Some(ReplaceParam { name: text_of(name, text).to_owned(), default, vararg })
        })
        .collect()
}

fn read_deprecated(tree: &Tree, text: &str, at: usize) -> Result<KotlinDeprecated, String> {
    let decl = declaration_at(tree, at).ok_or("Put the caret on a function, property or class")?;
    let args = deprecated_arguments(decl, text).ok_or("This declaration has no @Deprecated with a ReplaceWith")?;
    let (expression, imports) = replace_with(args, text)?;
    let in_class = decl.parent().is_some_and(|p| matches!(p.kind(), "class_body" | "enum_class_body"));
    let before =
        |name_at: usize| named_children(decl).into_iter().any(|c| is_type(c.kind()) && c.end_byte() <= name_at);
    let receiver_of = |name_at: usize| {
        if before(name_at) {
            ReceiverKind::Extension
        } else if in_class {
            ReceiverKind::Member
        } else {
            ReceiverKind::None
        }
    };
    let params_of = |list: Option<Node>| -> Vec<ReplaceParam> {
        list.map(|l| {
            parameters(l, text)
                .into_iter()
                .map(|p| ReplaceParam {
                    vararg: p.prefix.split_whitespace().any(|w| w == "vararg"),
                    name: p.name,
                    default: p.default,
                })
                .collect()
        })
        .unwrap_or_default()
    };
    let (name_node, kind, receiver, params) = match decl.kind() {
        "function_declaration" => {
            let name = decl.child_by_field_name("name").ok_or("The function has no name")?;
            let params = params_of(child_kind(decl, "function_value_parameters"));
            (name, DeprecatedKind::Function, receiver_of(name.start_byte()), params)
        }
        "property_declaration" => {
            let var =
                child_kind(decl, "variable_declaration").ok_or("A destructuring declaration cannot be migrated")?;
            let name = named_children(var).into_iter().find(|n| n.kind() == "identifier").ok_or("No property name")?;
            (name, DeprecatedKind::Property, receiver_of(var.start_byte()), Vec::new())
        }
        "class_declaration" => {
            let name = decl.child_by_field_name("name").ok_or("The class has no name")?;
            let params = child_kind(decl, "primary_constructor").map(|c| class_params(c, text)).unwrap_or_default();
            (name, DeprecatedKind::Class, ReceiverKind::None, params)
        }
        _ => {
            let class = decl.parent().and_then(|b| b.parent()).ok_or("The constructor is outside a class")?;
            let name = class.child_by_field_name("name").ok_or("The class has no name")?;
            let params = params_of(child_kind(decl, "function_value_parameters"));
            (name, DeprecatedKind::Constructor, ReceiverKind::None, params)
        }
    };
    let name_range = if kind == DeprecatedKind::Constructor {
        let mut cursor = decl.walk();
        let keyword = decl.children(&mut cursor).find(|c| c.kind() == "constructor");
        keyword.map_or(decl.start_byte()..decl.start_byte(), |k| k.byte_range())
    } else {
        name_node.byte_range()
    };
    Ok(KotlinDeprecated {
        name: text_of(name_node, text).to_owned(),
        name_range,
        kind,
        receiver,
        params,
        type_params: child_kind(decl, "type_parameters")
            .map(|t| {
                named_children(t)
                    .into_iter()
                    .filter_map(|p| named_children(p).into_iter().find(|i| i.kind() == "identifier"))
                    .map(|i| text_of(i, text).to_owned())
                    .collect()
            })
            .unwrap_or_default(),
        expression,
        imports,
    })
}

struct Import {
    path: String,
    alias: Option<String>,
    star: bool,
    range: Range<usize>,
}

impl Import {
    fn name(&self) -> &str {
        self.alias.as_deref().unwrap_or_else(|| self.path.rsplit('.').next().unwrap_or_default())
    }
}

fn file_imports(root: Node, text: &str) -> Vec<Import> {
    named_children(root)
        .into_iter()
        .filter(|n| n.kind() == "import")
        .map(|n| {
            let body = text_of(n, text).trim().trim_start_matches("import").trim().trim_end_matches(';').trim();
            let (path, alias) = match body.split_once(" as ") {
                Some((p, a)) => (p.trim(), Some(a.trim().to_owned())),
                None => (body, None),
            };
            let star = path.ends_with(".*");
            Import { path: path.trim_end_matches(".*").to_owned(), alias, star, range: n.byte_range() }
        })
        .collect()
}

fn file_package(root: Node, text: &str) -> Option<(String, usize)> {
    let header = child_kind(root, "package_header")?;
    let name = text_of(header, text).trim().trim_start_matches("package").trim().trim_end_matches(';').trim();
    Some((name.to_owned(), header.end_byte()))
}

fn import_clash(root: Node, text: &str, add: &[String], old_name: &str) -> Option<String> {
    let existing = file_imports(root, text);
    add.iter().find_map(|path| {
        let name = path.rsplit('.').next().unwrap_or_default();
        // The import of the old declaration goes away with its usages.
        let old = |e: &Import| e.alias.is_none() && e.path.rsplit('.').next() == Some(old_name);
        let clash = existing.iter().find(|e| !e.star && e.name() == name && e.path != *path && !old(e))?;
        Some(format!("{name} is already imported from {}", clash.path))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    This,
    Param(usize),
}

struct Trailing {
    range: Range<usize>,
    prefix: &'static str,
}

struct Hole {
    range: Range<usize>,
    slot: Slot,
    wrap: bool,
    bare: bool,
    in_lambda: bool,
    conditional: bool,
    trailing: Option<Trailing>,
}

#[derive(Default)]
struct Scan {
    error: Option<String>,
    labeled_this: bool,
}

fn operand(n: Node) -> bool {
    let Some(p) = n.parent() else { return false };
    match p.kind() {
        "binary_expression" | "in_expression" | "range_expression" | "infix_expression" | "spread_expression"
        | "unary_expression" | "is_expression" | "as_expression" => true,
        "navigation_expression" | "call_expression" | "index_expression" => {
            p.named_child(0).is_some_and(|f| f.id() == n.id())
        }
        _ => false,
    }
}

fn is_reference(n: Node, src: &str) -> bool {
    let Some(p) = n.parent() else { return false };
    let first = p.named_child(0).is_some_and(|f| f.id() == n.id());
    match p.kind() {
        "navigation_expression" => first,
        "value_argument" => {
            let parts = named_children(p);
            !(first && parts.len() > 1 && src[n.end_byte()..parts[1].start_byte()].contains('='))
        }
        "infix_expression" => p.named_child(1).is_none_or(|m| m.id() != n.id()),
        "user_type"
        | "type_arguments"
        | "callable_reference"
        | "label"
        | "variable_declaration"
        | "lambda_parameters"
        | "parameter"
        | "class_parameter"
        | "import"
        | "qualified_identifier"
        | "constructor_invocation"
        | "annotation"
        | "type_parameter"
        | "this_expression"
        | "super_expression"
        | "function_declaration"
        | "class_declaration"
        | "navigation_suffix" => false,
        _ => true,
    }
}

fn trailing_of(n: Node) -> Option<Trailing> {
    let arg = n.parent().filter(|p| p.kind() == "value_argument" && p.named_child_count() == 1)?;
    let list = arg.parent().filter(|p| p.kind() == "value_arguments")?;
    let call = list.parent().filter(|p| p.kind() == "call_expression")?;
    let args: Vec<Node> = named_children(list).into_iter().filter(|a| a.kind() == "value_argument").collect();
    if child_kind(call, "annotated_lambda").is_some()
        || call.end_byte() != list.end_byte()
        || args.last().is_none_or(|l| l.id() != arg.id())
    {
        return None;
    }
    match args.len().checked_sub(2).map(|i| args[i]) {
        Some(prev) => Some(Trailing { range: prev.end_byte()..list.end_byte(), prefix: ") " }),
        None => Some(Trailing { range: list.byte_range(), prefix: " " }),
    }
}

fn collect(
    n: Node,
    src: &str,
    dep: &KotlinDeprecated,
    in_lambda: bool,
    conditional: bool,
    out: &mut Vec<Hole>,
    scan: &mut Scan,
) {
    let slot = match n.kind() {
        "identifier" if is_reference(n, src) => {
            dep.params.iter().position(|p| p.name == text_of(n, src)).map(Slot::Param)
        }
        "this_expression" if dep.receiver != ReceiverKind::None => {
            if text_of(n, src) == "this" {
                Some(Slot::This)
            } else {
                scan.labeled_this = true;
                None
            }
        }
        _ => None,
    };
    if let Some(slot) = slot {
        let bare = n.parent().is_some_and(|p| p.kind() == "interpolation") && src[..n.start_byte()].ends_with('$');
        out.push(Hole {
            range: n.byte_range(),
            slot,
            wrap: operand(n),
            bare,
            in_lambda,
            conditional,
            trailing: trailing_of(n),
        });
    }
    if n.kind() == "lambda_parameters" {
        for c in named_children(n) {
            for id in named_children(c).into_iter().filter(|i| i.kind() == "identifier") {
                if dep.params.iter().any(|p| p.name == text_of(id, src)) {
                    scan.error = Some(format!("The lambda parameter '{}' hides a parameter", text_of(id, src)));
                }
            }
        }
    }
    let lambda = in_lambda || matches!(n.kind(), "lambda_literal" | "anonymous_function");
    let branch = conditional || matches!(n.kind(), "if_expression" | "when_expression" | "try_expression");
    let short = n.kind() == "binary_expression"
        && n.child_by_field_name("operator").is_some_and(|o| matches!(o.kind(), "&&" | "||" | "?:"));
    let right = n.child_by_field_name("right").map(|r| r.id());
    let first = n.named_child(0).map(|f| f.id());
    let safe = n.kind() == "call_expression"
        && n.named_child(0).is_some_and(|f| {
            f.kind() == "navigation_expression"
                && f.named_child(0).is_some_and(|r| src[r.end_byte()..f.end_byte()].contains("?."))
        });
    let mut cursor = n.walk();
    for c in n.named_children(&mut cursor) {
        let cond = branch || (short && Some(c.id()) == right) || (safe && Some(c.id()) != first);
        collect(c, src, dep, lambda, cond, out, scan);
    }
}

fn named_type_param(n: Node, src: &str, params: &[String]) -> Option<String> {
    if n.kind() == "identifier" && params.iter().any(|p| p == text_of(n, src)) {
        return Some(text_of(n, src).to_owned());
    }
    named_children(n).into_iter().find_map(|c| named_type_param(c, src, params))
}

fn declared_names(n: Node, src: &str, out: &mut Vec<String>) {
    for c in named_children(n) {
        if c.kind() == "identifier" {
            out.push(text_of(c, src).to_owned());
        } else {
            declared_names(c, src, out);
        }
    }
}

fn free_name(n: Node, src: &str, dep: &KotlinDeprecated, head: Node, lambda_names: &[String]) -> Option<String> {
    let called =
        n.parent().is_some_and(|p| p.kind() == "call_expression" && p.named_child(0).is_some_and(|f| f.id() == n.id()));
    if n.kind() == "identifier" && n.id() != head.id() && is_reference(n, src) && !called {
        let name = text_of(n, src);
        let skip = !name.starts_with(|c: char| c.is_lowercase())
            || matches!(name, "true" | "false" | "null" | "it")
            || dep.params.iter().any(|p| p.name == name)
            || lambda_names.iter().any(|l| l == name)
            || dep.imports.iter().any(|i| i.rsplit('.').next() == Some(name));
        if !skip {
            return Some(name.to_owned());
        }
    }
    named_children(n).into_iter().find_map(|c| free_name(c, src, dep, head, lambda_names))
}

fn head(mut n: Node) -> Option<Node> {
    loop {
        match n.kind() {
            "identifier" => return Some(n),
            "call_expression" | "navigation_expression" | "index_expression" => n = n.named_child(0)?,
            _ => return None,
        }
    }
}

#[derive(Clone)]
struct Value {
    text: String,
    pure: bool,
    /// A plain name: it can change when something else is evaluated first.
    name: bool,
    trailing: bool,
}

fn value(g: &Grammar, text: &str, trailing: bool) -> Value {
    let name = parse_expr(g, text).is_some_and(|p| {
        p.expr().is_some_and(|e| e.kind() == "identifier" && !matches!(text.trim(), "true" | "false" | "null"))
    });
    Value { text: text.to_owned(), pure: is_pure(g, text), name, trailing }
}

fn shown(v: &Value) -> String {
    let t = v.text.replace('\n', " ");
    let cut: String = t.chars().take(30).collect();
    if cut.len() < t.len() { format!("'{cut}…'") } else { format!("'{cut}'") }
}

fn wrapped(g: &Grammar, text: &str, wrap: bool) -> String {
    if wrap && !is_atomic(g, text) { format!("({text})") } else { text.to_owned() }
}

struct Site {
    qualifier: Option<(Value, bool)>,
    values: Vec<Result<Value, String>>,
    written: Vec<usize>,
    /// Names the file declares, which would win over the replacement's.
    declared: Vec<String>,
    /// `this` as written may mean another receiver where the usage stands.
    shaky_this: bool,
}

fn expand(g: &Grammar, dep: &KotlinDeprecated, site: &Site) -> Result<String, String> {
    let parsed = parse_expr(g, &dep.expression).ok_or("The ReplaceWith expression cannot be read")?;
    let e = parsed.expr().ok_or("The ReplaceWith expression cannot be read")?;
    let src = &parsed.src;
    for p in &dep.params {
        let pat = format!("${}", p.name);
        let used = src
            .match_indices(&pat)
            .any(|(i, _)| !src[i + pat.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_'));
        if used {
            return Err(format!("A string template of the expression uses '{}'", p.name));
        }
    }
    let (mut holes, mut scan) = (Vec::new(), Scan::default());
    collect(e, src, dep, false, false, &mut holes, &mut scan);
    if let Some(why) = scan.error {
        return Err(why);
    }
    let explicit = site.qualifier.is_some();
    if explicit && dep.receiver == ReceiverKind::None {
        return Err("A qualified call of a function without a receiver".into());
    }
    if explicit && scan.labeled_this {
        return Err("The expression names a labeled this".into());
    }
    if let Some(t) = named_type_param(e, src, &dep.type_params) {
        return Err(format!("The expression names the type parameter '{t}' of the declaration"));
    }
    let head_node = head(e);
    if let Some(h) = head_node {
        let name = text_of(h, src);
        if !dep.params.iter().any(|p| p.name == name) && site.declared.iter().any(|d| d == name) {
            return Err(format!("The file declares '{name}' itself, which would win over the replacement"));
        }
    }
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut uses: Vec<(usize, Slot)> = Vec::new();
    let guard = |v: &Value, h: &Hole| -> Result<(), String> {
        if h.in_lambda {
            return Err(format!("{} would move into a lambda of the expression", shown(v)));
        }
        if !v.pure && h.conditional {
            return Err(format!("{} would be evaluated only conditionally", shown(v)));
        }
        Ok(())
    };
    for h in &holes {
        match h.slot {
            Slot::This => {
                let Some((recv, safe)) = &site.qualifier else {
                    if site.shaky_this {
                        return Err("'this' may mean another receiver inside a lambda or an extension function".into());
                    }
                    continue;
                };
                if *safe {
                    return Err("A safe call whose receiver moves into the expression".into());
                }
                guard(recv, h)?;
                edits.push((h.range.clone(), bare(&wrapped(g, &recv.text, h.wrap), h.bare)));
            }
            Slot::Param(i) => {
                if dep.params[i].vararg {
                    return Err("A vararg parameter".into());
                }
                let v = site.values[i].clone()?;
                guard(&v, h)?;
                match &h.trailing {
                    Some(t) if v.trailing => edits.push((t.range.clone(), format!("{}{}", t.prefix, v.text))),
                    _ => edits.push((h.range.clone(), bare(&wrapped(g, &v.text, h.wrap), h.bare))),
                }
            }
        }
        uses.push((h.range.start, h.slot));
    }
    let this_in = holes.iter().any(|h| h.slot == Slot::This);
    if let Some((recv, safe)) = &site.qualifier
        && !this_in
    {
        let at = head_node
            .filter(|h| holes.iter().all(|x| x.range != h.byte_range()))
            .ok_or("The receiver has no place in the expression")?;
        let name = text_of(at, src);
        let qualified = at.parent().is_some_and(|p| {
            p.kind() == "navigation_expression" && p.named_child(0).is_some_and(|f| f.id() == at.id())
        });
        let imported =
            dep.receiver == ReceiverKind::Member && dep.imports.iter().any(|i| i.rsplit('.').next() == Some(name));
        if qualified || imported || name.starts_with(|c: char| c.is_uppercase()) {
            return Err("The receiver cannot go before a qualified, imported or capitalised name".into());
        }
        let plain = e.kind() == "identifier"
            || (e.kind() == "call_expression" && e.named_child(0).is_some_and(|f| f.kind() == "identifier"));
        if *safe && !plain {
            return Err("A safe call whose expression goes on after the call".into());
        }
        let mut lambda_names = Vec::new();
        collect_lambda_names(e, src, &mut lambda_names);
        if let Some(name) = free_name(e, src, dep, at, &lambda_names) {
            return Err(format!("'{name}' would no longer come from the receiver of the call"));
        }
        edits.push((
            at.start_byte()..at.start_byte(),
            format!("{}{}", wrapped(g, &recv.text, true), if *safe { "?." } else { "." }),
        ));
        uses.push((at.start_byte(), Slot::This));
    }
    let any_impure = site.qualifier.iter().any(|(r, _)| !r.pure)
        || site.written.iter().any(|&i| site.values[i].as_ref().is_ok_and(|v| !v.pure));
    // A plain name is read when it is evaluated: next to a side effect it keeps its place too.
    let mut expected: Vec<(Slot, &Value)> = Vec::new();
    if let Some((recv, _)) = site.qualifier.as_ref().filter(|(r, _)| !r.pure || (any_impure && r.name)) {
        expected.push((Slot::This, recv));
    }
    for &i in &site.written {
        if let Ok(v) = &site.values[i]
            && (!v.pure || (any_impure && v.name))
        {
            expected.push((Slot::Param(i), v));
        }
    }
    for (slot, v) in &expected {
        match (uses.iter().filter(|u| u.1 == *slot).count(), v.pure) {
            (0, true) | (1, _) => {}
            (0, false) => return Err(format!("{} would be dropped", shown(v))),
            (_, false) => return Err(format!("{} would be evaluated twice", shown(v))),
            (_, true) => return Err(format!("{} would be read more than once next to a side effect", shown(v))),
        }
    }
    expected.retain(|(s, _)| uses.iter().any(|u| u.1 == *s));
    uses.sort_by_key(|u| u.0);
    let order: Vec<Slot> = uses.iter().map(|u| u.1).filter(|s| expected.iter().any(|(x, _)| x == s)).collect();
    if order != expected.iter().map(|(s, _)| *s).collect::<Vec<_>>() {
        return Err("The order of evaluation would change".into());
    }
    edits.sort_by_key(|e| std::cmp::Reverse(e.0.start));
    let mut out = src.clone();
    for (range, text) in edits {
        out.replace_range(range, &text);
    }
    Ok(out[WRAP.len()..].to_owned())
}

fn collect_lambda_names(n: Node, src: &str, out: &mut Vec<String>) {
    if n.kind() == "lambda_parameters" {
        declared_names(n, src, out);
    }
    for c in named_children(n) {
        collect_lambda_names(c, src, out);
    }
}

fn bare(text: &str, bare: bool) -> String {
    let name = text.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_alphanumeric() || c == '_');
    if bare && !name { format!("{{{text}}}") } else { text.to_owned() }
}

fn last_named(n: Node) -> Option<Node> {
    n.named_child(u32::try_from(n.named_child_count().checked_sub(1)?).ok()?)
}

/// Contexts in which a use of the name cannot be rewritten as an expression.
fn refuse(up: Option<Node>, callee: Node) -> Result<(), String> {
    let Some(up) = up else { return Ok(()) };
    let first = up.named_child(0).is_some_and(|f| f.id() == callee.id());
    match up.kind() {
        "callable_reference" => Err("A callable reference".into()),
        "infix_expression" if up.named_child(1).is_some_and(|m| m.id() == callee.id()) => Err("An infix call".into()),
        "assignment" if first => Err("An assignment".into()),
        "unary_expression" if matches!(up.child_by_field_name("operator").map(|o| o.kind()), Some("++" | "--")) => {
            Err("An increment".into())
        }
        _ => Ok(()),
    }
}

/// The values of the parameters, and the parameters in the order the call writes them.
type Bound = (Vec<Result<Value, String>>, Vec<usize>);

fn bind<'t>(g: &Grammar, call: Node<'t>, text: &str, dep: &KotlinDeprecated) -> Result<Bound, String> {
    if call.has_error() {
        return Err("The call cannot be read".into());
    }
    if lost_comment(call) {
        return Err("A comment inside the call would be lost".into());
    }
    // `f(a) { … }` can parse as the call `f(a)` called with the lambda.
    let inner =
        call.named_child(0).filter(|c| c.kind() == "call_expression" && child_kind(call, "value_arguments").is_none());
    let lambda_of = call;
    let call = inner.unwrap_or(call);
    if child_kind(call, "type_arguments").is_some() {
        return Err("Explicit type arguments".into());
    }
    let args = child_kind(call, "value_arguments").map(|l| value_args(l, text)).unwrap_or_default();
    let params = &dep.params;
    let mut bound: Vec<Option<Value>> = vec![None; params.len()];
    let mut written = Vec::new();
    let (mut next, mut named) = (0, false);
    let mut put = |i: usize, v: Value, bound: &mut Vec<Option<Value>>| -> Result<(), String> {
        if params[i].vararg {
            return Err("A vararg parameter".into());
        }
        if bound[i].replace(v).is_some() {
            return Err(format!("'{}' is passed twice", params[i].name));
        }
        written.push(i);
        Ok(())
    };
    for a in &args {
        if a.spread {
            return Err("A spread argument".into());
        }
        let v = value(g, text_of(a.node, text), false);
        if v.text.contains(&format!("@{}", dep.name)) {
            return Err(format!("A lambda argument returns to the label @{}", dep.name));
        }
        match &a.label {
            Some(l) => {
                named = true;
                let i =
                    params.iter().position(|p| &p.name == l).ok_or_else(|| format!("Unknown named argument '{l}'"))?;
                put(i, v, &mut bound)?;
            }
            None => {
                if named {
                    return Err("A positional argument after a named one".into());
                }
                if next >= params.len() {
                    return Err("More arguments than parameters".into());
                }
                put(next, v, &mut bound)?;
                next += 1;
            }
        }
    }
    if let Some(lambda) = child_kind(lambda_of, "annotated_lambda") {
        let parts = named_children(lambda);
        let [literal] = parts.as_slice() else { return Err("An annotated or labeled lambda".into()) };
        if literal.kind() != "lambda_literal" {
            return Err("An annotated or labeled lambda".into());
        }
        let last = params.len().checked_sub(1).ok_or("More arguments than parameters")?;
        let lambda = value(g, text_of(*literal, text), true);
        if lambda.text.contains(&format!("@{}", dep.name)) {
            return Err(format!("A lambda argument returns to the label @{}", dep.name));
        }
        put(last, lambda, &mut bound)?;
    }
    let values = params
        .iter()
        .zip(bound)
        .map(|(p, b)| match (b, &p.default) {
            (Some(v), _) => Ok(v),
            (None, Some(d)) if is_literal(g, d) => {
                Ok(Value { text: d.clone(), pure: true, name: false, trailing: false })
            }
            (None, Some(_)) => Err(format!("The default of '{}' is not a literal", p.name)),
            (None, None) => Err(format!("There is no argument for '{}'", p.name)),
        })
        .collect();
    Ok((values, written))
}

fn render(g: &Grammar, tree: &Tree, text: &str, at: usize, dep: &KotlinDeprecated) -> ReplaceOutcome {
    let root = tree.root_node();
    let id = root
        .descendant_for_byte_range(at, at + dep.name.len())
        .filter(|n| n.kind() == "identifier" && text_of(*n, text) == dep.name);
    let Some(id) = id.filter(|n| !n.parent().is_some_and(|p| p.has_error())) else {
        return ReplaceOutcome::Review("The usage cannot be read".into());
    };
    let mut up = id.parent();
    while let Some(p) = up {
        if matches!(p.kind(), "import" | "package_header") {
            return ReplaceOutcome::Skip;
        }
        up = p.parent();
    }
    match render_usage(g, root, text, id, dep) {
        Ok(r) => ReplaceOutcome::Replace(r),
        Err(why) => ReplaceOutcome::Review(why),
    }
}

fn render_usage(
    g: &Grammar,
    root: Node,
    text: &str,
    id: Node,
    dep: &KotlinDeprecated,
) -> Result<KotlinReplacement, String> {
    if let Some(why) = import_clash(root, text, &dep.imports, &dep.name) {
        return Err(why);
    }
    let mut callee = id;
    let mut qualifier = None;
    // A prefix operator in front of a call binds looser than the call: it stays outside what is replaced.
    let mut start: Option<usize> = None;
    if let Some(p) =
        id.parent().filter(|p| p.kind() == "navigation_expression" && last_named(*p).is_some_and(|l| l.id() == id.id()))
    {
        let recv = p.named_child(0).ok_or("The usage cannot be read")?;
        let mut recv_start = recv.start_byte();
        let mut cur = recv;
        loop {
            let mut n = cur;
            while matches!(n.kind(), "navigation_expression" | "call_expression" | "index_expression") {
                n = n.named_child(0).ok_or("The usage cannot be read")?;
            }
            if !prefix_op(n, text) {
                break;
            }
            if text_of(n, text).starts_with("++") || text_of(n, text).starts_with("--") {
                return Err("An increment".into());
            }
            cur = n.child_by_field_name("argument").ok_or("The usage cannot be read")?;
            recv_start = cur.start_byte();
            start = Some(recv_start);
        }
        let op = text[recv.end_byte()..id.start_byte()].trim();
        if op.contains("::") {
            return Err("A callable reference".into());
        }
        if recv.kind() == "super_expression" {
            return Err("A call on super".into());
        }
        qualifier = Some((value(g, &text[recv_start..recv.end_byte()], false), op.ends_with("?.")));
        callee = p;
    }
    let mut holder = callee;
    if qualifier.is_none()
        && let Some(u) = callee.parent().filter(|u| {
            prefix_op(*u, text)
                && u.parent().is_some_and(|c| {
                    c.kind() == "call_expression" && c.named_child(0).is_some_and(|f| f.id() == u.id())
                })
        })
    {
        if text_of(u, text).starts_with("++") || text_of(u, text).starts_with("--") {
            return Err("An increment".into());
        }
        holder = u;
        start = Some(callee.start_byte());
    }
    let up = holder.parent();
    refuse(up, holder)?;
    let call = up.filter(|c| c.kind() == "call_expression" && c.named_child(0).is_some_and(|f| f.id() == holder.id()));
    let own_declared = declared_names_of(id, root, text, qualifier.is_none());
    let head_name = dep.expression.trim().split('.').next().unwrap_or_default();
    let own = |why: &str| {
        own_declared.iter().any(|d| d == head_name).then(|| format!("The file declares '{head_name}' itself{why}"))
    };
    let call = call.map(|c| match c.parent() {
        Some(o)
            if o.kind() == "call_expression"
                && o.named_child(0).is_some_and(|f| f.id() == c.id())
                && child_kind(o, "annotated_lambda").is_some() =>
        {
            o
        }
        _ => c,
    });
    let finish = |node: Node, site_qualifier, values, written, is_call: bool| -> Result<KotlinReplacement, String> {
        let site = Site {
            qualifier: site_qualifier,
            values,
            written,
            declared: own_declared.clone(),
            shaky_this: shaky(node),
        };
        let mut out = expand(g, dep, &site)?;
        if (operand(node) || start.is_some()) && !is_atomic(g, &out) {
            out = format!("({out})");
        }
        let bare_name = !is_call
            && node.parent().is_some_and(|p| p.kind() == "interpolation")
            && text[..node.start_byte()].ends_with('$');
        Ok(KotlinReplacement {
            range: start.unwrap_or(node.start_byte())..node.end_byte(),
            text: bare(&out, bare_name),
        })
    };
    match (dep.kind, call) {
        (DeprecatedKind::Function | DeprecatedKind::Constructor, None) => Err("Not a call".into()),
        (DeprecatedKind::Property, Some(_)) => Err("A call of a property".into()),
        (DeprecatedKind::Property, None) => finish(callee, qualifier, Vec::new(), Vec::new(), false),
        (DeprecatedKind::Class, None) => {
            let user_type =
                up.filter(|u| u.kind() == "user_type").ok_or("A use of the class that is not a type or a call")?;
            let segments = named_children(user_type).iter().filter(|c| c.kind() == "identifier").count();
            if !dep.imports.is_empty() && segments > 1 {
                return Err("A package-qualified type: the import would not apply".into());
            }
            if !type_name_ok(g, dep) || (dep.expression.contains('.') && segments > 1) {
                return Err("The ReplaceWith expression is not a type name".into());
            }
            if let Some(why) = own(", which would win over the replacement") {
                return Err(why);
            }
            Ok(KotlinReplacement { range: id.byte_range(), text: dep.expression.trim().to_owned() })
        }
        (DeprecatedKind::Class, Some(_)) if type_name_ok(g, dep) => {
            if qualifier.is_some() {
                return Err("A qualified call of the class".into());
            }
            if let Some(why) = own(", which would win over the replacement") {
                return Err(why);
            }
            Ok(KotlinReplacement { range: id.byte_range(), text: dep.expression.trim().to_owned() })
        }
        (_, Some(call)) => {
            let (values, written) = bind(g, call, text, dep)?;
            finish(call, qualifier, values, written, true)
        }
    }
}

fn prefix_op(n: Node, text: &str) -> bool {
    n.kind() == "unary_expression" && text_of(n, text).starts_with(['!', '-', '+'])
}

fn type_name_ok(g: &Grammar, dep: &KotlinDeprecated) -> bool {
    parse_expr(g, &dep.expression)
        .is_some_and(|e| e.expr().is_some_and(|n| matches!(n.kind(), "identifier" | "navigation_expression")))
        && !dep.expression.contains(['(', '<'])
}

/// Names that would win over the replacement's at the usage: the declarations around it, and the local names, parameters
/// and properties of the file. After a receiver those cannot win.
fn declared_names_of(usage: Node, root: Node, text: &str, locals: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut up = usage.parent();
    while let Some(p) = up {
        if matches!(p.kind(), "function_declaration" | "class_declaration" | "object_declaration")
            && let Some(name) = p.child_by_field_name("name")
        {
            out.push(text_of(name, text).to_owned());
        }
        up = p.parent();
    }
    let mut stack = if locals { vec![root] } else { Vec::new() };
    while let Some(n) = stack.pop() {
        if matches!(n.kind(), "variable_declaration" | "parameter" | "class_parameter")
            && let Some(name) = named_children(n).into_iter().find(|c| c.kind() == "identifier")
        {
            out.push(text_of(name, text).to_owned());
        }
        stack.extend(named_children(n));
    }
    out
}

/// Whether `this` could mean another receiver at the usage: inside a lambda, an object or an extension function.
fn shaky(n: Node) -> bool {
    let mut up = n.parent();
    while let Some(p) = up {
        if matches!(p.kind(), "lambda_literal" | "anonymous_function" | "object_literal") {
            return true;
        }
        if p.kind() == "function_declaration" {
            let name = p.child_by_field_name("name").map_or(0, |n| n.start_byte());
            if named_children(p).into_iter().any(|c| is_type(c.kind()) && c.end_byte() <= name) {
                return true;
            }
        }
        up = p.parent();
    }
    false
}

/// A comment the rewrite drops: one that is not inside the text of an argument or a lambda, which are kept as written.
fn lost_comment(n: Node) -> bool {
    let comment = |c: Node| c.kind().ends_with("_comment");
    if comment(n) {
        return true;
    }
    named_children(n).into_iter().any(|c| match n.kind() {
        "value_argument" | "annotated_lambda" => comment(c),
        _ => lost_comment(c),
    })
}

fn used_outside_imports(n: Node, text: &str, name: &str) -> bool {
    if matches!(n.kind(), "import" | "package_header") {
        return false;
    }
    if n.kind() == "identifier" && text_of(n, text) == name {
        return true;
    }
    let mut cursor = n.walk();
    n.named_children(&mut cursor).any(|c| used_outside_imports(c, text, name))
}

/// After the shebang and the `@file:` annotations at the top.
fn header_end(root: Node, text: &str) -> usize {
    let end = named_children(root)
        .into_iter()
        .filter(|c| matches!(c.kind(), "shebang" | "file_annotation"))
        .map(|c| c.end_byte())
        .max();
    end.map_or(0, |e| if text[..e].ends_with('\n') { e } else { line_end(text, e) })
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i + 1)
}

fn imports_edits(
    g: &Grammar,
    tree: &Tree,
    original: &str,
    replaced: &str,
    add: &[String],
    old_name: &str,
) -> KotlinEdits {
    let root = tree.root_node();
    let imports = file_imports(root, original);
    let package = file_package(root, original);
    let mut removals: Vec<Range<usize>> = Vec::new();
    let still_used =
        parse(&g.language, replaced, None).is_none_or(|t| used_outside_imports(t.root_node(), replaced, old_name));
    // The replacement brings an import of the same simple name: it takes the place of the old one.
    let renamed = !old_name.is_empty() && add.iter().any(|a| a.rsplit('.').next() == Some(old_name));
    if !still_used || renamed {
        for i in imports.iter().filter(|i| {
            !i.star && i.alias.is_none() && i.path.rsplit('.').next() == Some(old_name) && !add.contains(&i.path)
        }) {
            let end = if original[i.range.end..].lines().next().is_some_and(|l| l.trim().is_empty()) {
                line_end(original, i.range.end)
            } else {
                i.range.end
            };
            removals.push(i.range.start..end);
        }
    }
    let mut wanted: Vec<String> = Vec::new();
    for path in add {
        let path = path.clone();
        let parent = path.rsplit_once('.').map_or("", |p| p.0);
        let known =
            imports.iter().any(|i| (!i.star && i.alias.is_none() && i.path == path) || (i.star && i.path == parent));
        let local = package.as_ref().is_some_and(|p| p.0 == parent) || DEFAULT_PACKAGES.contains(&parent);
        if !known && !local && !wanted.contains(&path) {
            wanted.push(path);
        }
    }
    wanted.sort();
    let sorted = imports.windows(2).all(|w| w[0].path <= w[1].path);
    let mut inserts: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for path in wanted {
        let line = format!("import {path}\n");
        let place = match imports.iter().find(|i| sorted && i.path > path) {
            Some(i) => original[..i.range.start].rfind('\n').map_or(0, |n| n + 1),
            None => match (imports.last(), &package) {
                (Some(last), _) => line_end(original, last.range.end),
                (None, Some((_, end))) => line_end(original, *end),
                (None, None) => header_end(root, original),
            },
        };
        inserts.entry(place).or_default().push(line);
    }
    let mut edits: KotlinEdits = removals.iter().map(|r| (r.clone(), String::new())).collect();
    for (at, lines) in inserts {
        let at = removals.iter().find(|r| r.start == at).map_or(at, |r| r.end);
        let mut joined = lines.concat();
        if imports.is_empty() {
            joined = if package.is_some() || at > 0 { format!("\n{joined}") } else { format!("{joined}\n") };
        }
        if at == original.len() && !original.is_empty() && !original.ends_with('\n') {
            joined.insert(0, '\n');
        }
        edits.push((at..at, joined));
    }
    edits
}

impl Syntax {
    /// The `@Deprecated` with a `ReplaceWith` of the declaration at `at` (anywhere in its header), or why there is none.
    pub fn kotlin_deprecated_at(&self, lang: &LanguageId, text: &str, at: usize) -> Result<KotlinDeprecated, String> {
        if !kotlin(lang) {
            return Err("Not a Kotlin file".into());
        }
        self.analyze(lang, text, |_, tree, text| Some(read_deprecated(tree, text, at)))
            .unwrap_or_else(|| Err("The file cannot be read".into()))
    }

    /// The migration of the usage whose name starts at `at` in `text`.
    pub fn kotlin_replace_usage(
        &self,
        lang: &LanguageId,
        text: &str,
        at: usize,
        dep: &KotlinDeprecated,
    ) -> ReplaceOutcome {
        if !kotlin(lang) {
            return ReplaceOutcome::Review("Not a Kotlin file".into());
        }
        self.analyze(lang, text, |g, tree, text| Some(render(g, tree, text, at, dep)))
            .unwrap_or_else(|| ReplaceOutcome::Review("The file cannot be read".into()))
    }

    /// The edits of the imports of `original` once its usages are migrated to `replaced`: the imports `add` brings,
    /// and the one of `old_name` when `replaced` no longer uses the name.
    pub fn kotlin_replace_imports(
        &self,
        lang: &LanguageId,
        original: &str,
        replaced: &str,
        add: &[String],
        old_name: &str,
    ) -> KotlinEdits {
        if !kotlin(lang) {
            return Vec::new();
        }
        self.analyze(lang, original, |g, tree, original| {
            Some(imports_edits(g, tree, original, replaced, add, old_name))
        })
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lang() -> LanguageId {
        LanguageId::new("kotlin")
    }

    fn apply(text: &str, mut edits: KotlinEdits) -> String {
        edits.sort_by_key(|(r, _)| std::cmp::Reverse((r.start, r.end)));
        let mut out = text.to_owned();
        for (r, t) in edits {
            out.replace_range(r, &t);
        }
        out
    }

    fn read(decl: &str, marker: &str) -> Result<KotlinDeprecated, String> {
        let at = decl.find(marker).ok_or("no marker")?;
        Syntax::new().kotlin_deprecated_at(&lang(), decl, at)
    }

    /// `usage` with its first `old` migrated by the declaration `decl`; the reason when it needs review.
    fn migrate(decl: &str, usage: &str) -> Result<String, String> {
        let dep = read(decl, "fun ").or_else(|_| read(decl, "val ")).or_else(|_| read(decl, "class ")).unwrap();
        let at = usage.find(&dep.name).unwrap();
        match Syntax::new().kotlin_replace_usage(&lang(), usage, at, &dep) {
            ReplaceOutcome::Replace(r) => Ok(apply(usage, vec![(r.range, r.text)])),
            ReplaceOutcome::Review(why) => Err(why),
            ReplaceOutcome::Skip => Err("skip".into()),
        }
    }

    fn with(expr: &str, signature: &str) -> String {
        format!("@Deprecated(\"use fresh\", ReplaceWith(\"{expr}\"))\n{signature}\n")
    }

    fn member(expr: &str, signature: &str) -> String {
        format!("class Box {{\n    @Deprecated(\"use fresh\", ReplaceWith(\"{expr}\"))\n    {signature}\n}}\n")
    }

    #[test]
    fn the_annotation_is_read_in_every_form() {
        let d = read(
            "@kotlin.Deprecated(message = \"m\", replaceWith = ReplaceWith(imports = [\"a.b.fresh\", \"a.c.Other\"], expression = \"fresh(\" + \"a)\"), level = DeprecationLevel.WARNING)\nfun old(a: Int, b: Int = 2) {}",
            "fun ",
        )
        .unwrap();
        assert_eq!((d.name.as_str(), d.kind, d.receiver), ("old", DeprecatedKind::Function, ReceiverKind::None));
        assert_eq!(d.expression, "fresh(a)");
        assert_eq!(d.imports, ["a.b.fresh", "a.c.Other"]);
        assert_eq!(d.params.len(), 2);
        assert_eq!(d.params[1].default.as_deref(), Some("2"));

        let d = read(
            "@Deprecated(\"m\", ReplaceWith(\"fresh(a)\", \"a.b.fresh\", \"a.b.Other\"))\nfun old(a: Int) {}",
            "fun ",
        )
        .unwrap();
        assert_eq!(d.imports, ["a.b.fresh", "a.b.Other"]);

        let d =
            read("class Box {\n    @Deprecated(\"m\", ReplaceWith(\"size\"))\n    val old: Int get() = 1\n}", "val ")
                .unwrap();
        assert_eq!((d.kind, d.receiver), (DeprecatedKind::Property, ReceiverKind::Member));

        let d =
            read("@Deprecated(\"m\", ReplaceWith(\"Fresh(a)\"))\nclass Old(val a: Int, b: Int = 3)", "class ").unwrap();
        assert_eq!(d.kind, DeprecatedKind::Class);
        assert_eq!(d.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["a", "b"]);

        let d = read(
            "class Old {\n    @Deprecated(\"m\", ReplaceWith(\"Old.of(a)\"))\n    constructor(a: Int)\n}",
            "constructor",
        )
        .unwrap();
        assert_eq!((d.kind, d.name.as_str()), (DeprecatedKind::Constructor, "Old"));

        let d = read("@Deprecated(\"m\", ReplaceWith(\"fresh(this)\"))\nfun String.old() {}", "fun ").unwrap();
        assert_eq!(d.receiver, ReceiverKind::Extension);
    }

    #[test]
    fn a_template_a_constant_or_no_replacement_is_refused() {
        let why = read("@Deprecated(\"m\", ReplaceWith(\"fresh($NAME)\"))\nfun old() {}", "fun ").unwrap_err();
        assert!(why.contains("not a plain string"), "{why}");
        let why =
            read("const val E = \"fresh()\"\n@Deprecated(\"m\", ReplaceWith(E))\nfun old() {}", "fun ").unwrap_err();
        assert!(why.contains("not a plain string"), "{why}");
        let why = read("@Deprecated(\"m\")\nfun old() {}", "fun ").unwrap_err();
        assert!(why.contains("ReplaceWith"), "{why}");
        let why = read("fun old() {}", "fun ").unwrap_err();
        assert!(why.contains("no @Deprecated"), "{why}");
    }

    #[test]
    fn arguments_take_the_place_of_the_parameters() {
        let d = with("fresh(a, b)", "fun old(a: Int, b: Int) {}");
        assert_eq!(migrate(&d, "fun f() { old(1, 2) }").unwrap(), "fun f() { fresh(1, 2) }");
        assert_eq!(migrate(&d, "fun f() { old(b = 2, a = 1) }").unwrap(), "fun f() { fresh(1, 2) }");
        let d = with("fresh(b, a)", "fun old(a: Int, b: Int) {}");
        assert_eq!(migrate(&d, "fun f() { old(b = x.y, a = 1) }").unwrap(), "fun f() { fresh(x.y, 1) }");
        let d = with("fresh(a, a)", "fun old(a: Int) {}");
        assert_eq!(migrate(&d, "fun f() { old(7) }").unwrap(), "fun f() { fresh(7, 7) }");
    }

    #[test]
    fn names_after_a_dot_and_labels_are_not_parameters() {
        let d = with("fresh(a, other.a, a = a)", "fun old(a: Int) {}");
        assert_eq!(migrate(&d, "fun f() { old(1) }").unwrap(), "fun f() { fresh(1, other.a, a = 1) }");
    }

    #[test]
    fn the_order_of_evaluation_is_kept() {
        let d = with("fresh(a, b)", "fun old(a: Int, b: Int) {}");
        assert_eq!(migrate(&d, "fun f() { old(next(), other()) }").unwrap(), "fun f() { fresh(next(), other()) }");
        let swapped = with("fresh(b, a)", "fun old(a: Int, b: Int) {}");
        let why = migrate(&swapped, "fun f() { old(next(), other()) }").unwrap_err();
        assert!(why.contains("order"), "{why}");
        assert_eq!(migrate(&swapped, "fun f() { old(next(), 1) }").unwrap(), "fun f() { fresh(1, next()) }");
        assert_eq!(
            migrate(&swapped, "fun f() { old(b = other(), a = next()) }").unwrap(),
            "fun f() { fresh(other(), next()) }"
        );
        let why = migrate(&d, "fun f() { old(b = other(), a = next()) }").unwrap_err();
        assert!(why.contains("order"), "{why}");
    }

    #[test]
    fn an_argument_is_not_evaluated_twice_or_dropped() {
        let twice = with("fresh(a, a)", "fun old(a: Int) {}");
        let why = migrate(&twice, "fun f() { old(next()) }").unwrap_err();
        assert_eq!(why, "'next()' would be evaluated twice");
        let dropped = with("fresh(a)", "fun old(a: Int, b: Int) {}");
        let why = migrate(&dropped, "fun f() { old(1, next()) }").unwrap_err();
        assert_eq!(why, "'next()' would be dropped");
        assert_eq!(migrate(&dropped, "fun f() { old(1, 2) }").unwrap(), "fun f() { fresh(1) }");
        let lazily = with("run { a }", "fun old(a: Int) {}");
        let why = migrate(&lazily, "fun f() { old(next()) }").unwrap_err();
        assert!(why.contains("lambda"), "{why}");
        assert!(migrate(&lazily, "fun f() { old(x) }").unwrap_err().contains("lambda"));
        let maybe = with("a ?: b", "fun old(a: Int?, b: Int) {}");
        let why = migrate(&maybe, "fun f() { old(1, next()) }").unwrap_err();
        assert!(why.contains("conditionally"), "{why}");
    }

    #[test]
    fn the_receiver_stays_in_front_or_goes_where_this_is() {
        let on_member = member("fresh(n)", "fun old(n: Int) {}");
        assert_eq!(migrate(&on_member, "fun f() { x.old(1) }").unwrap(), "fun f() { x.fresh(1) }");
        assert_eq!(migrate(&on_member, "fun f() { x?.old(1) }").unwrap(), "fun f() { x?.fresh(1) }");
        assert_eq!(migrate(&on_member, "fun f() { a.b().old(1) }").unwrap(), "fun f() { a.b().fresh(1) }");
        assert_eq!(migrate(&on_member, "fun f() { old(1) }").unwrap(), "fun f() { fresh(1) }");
        let ext = with("fresh(n, this)", "fun String.old(n: Int) {}");
        assert_eq!(migrate(&ext, "fun f() { \"a\".old(2) }").unwrap(), "fun f() { fresh(2, \"a\") }");
        let why = migrate(&ext, "fun f() { s?.old(2) }").unwrap_err();
        assert!(why.contains("safe call"), "{why}");
        let why = migrate(&ext, "fun f() { next().old(other()) }").unwrap_err();
        assert!(why.contains("order"), "{why}");
        assert_eq!(migrate(&ext, "fun f() { next().old(2) }").unwrap(), "fun f() { fresh(2, next()) }");
        let literal = member("1", "fun old() {}");
        let why = migrate(&literal, "fun f() { x.old() }").unwrap_err();
        assert!(why.contains("no place"), "{why}");
        let top = with("fresh()", "fun old() {}");
        let why = migrate(&top, "fun f() { pkg.old() }").unwrap_err();
        assert!(why.contains("qualified"), "{why}");
    }

    #[test]
    fn operands_and_receivers_are_parenthesized() {
        let sum = with("n + 1", "fun old(n: Int) = n");
        assert_eq!(migrate(&sum, "val v = old(3)").unwrap(), "val v = 3 + 1");
        assert_eq!(migrate(&sum, "val v = old(3) * 2").unwrap(), "val v = (3 + 1) * 2");
        assert_eq!(migrate(&sum, "val v = old(3).toString()").unwrap(), "val v = (3 + 1).toString()");
        let times = with("n * 2", "fun old(n: Int) = n");
        assert_eq!(migrate(&times, "val v = old(b + c)").unwrap(), "val v = (b + c) * 2");
        assert_eq!(migrate(&times, "val v = old(f(b))").unwrap(), "val v = f(b) * 2");
        let call = with("n.toString()", "fun old(n: Int) = n");
        assert_eq!(migrate(&call, "val v = old(b + c)").unwrap(), "val v = (b + c).toString()");
        assert_eq!(migrate(&call, "val v = old(-1)").unwrap(), "val v = (-1).toString()");
    }

    #[test]
    fn omitted_defaults_are_filled_in_only_when_they_are_literals() {
        let d = with("fresh(a, b)", "fun old(a: Int, b: Int = 5) {}");
        assert_eq!(migrate(&d, "fun f() { old(1) }").unwrap(), "fun f() { fresh(1, 5) }");
        assert_eq!(migrate(&d, "fun f() { old(1, 2) }").unwrap(), "fun f() { fresh(1, 2) }");
        let computed = with("fresh(a, b)", "fun old(a: Int, b: Int = a * 2) {}");
        let why = migrate(&computed, "fun f() { old(1) }").unwrap_err();
        assert!(why.contains("not a literal"), "{why}");
        let unused = with("fresh(a)", "fun old(a: Int, b: Int = a * 2) {}");
        assert_eq!(migrate(&unused, "fun f() { old(1) }").unwrap(), "fun f() { fresh(1) }");
    }

    #[test]
    fn a_trailing_lambda_stays_trailing() {
        let d = with("fresh(a, block)", "fun old(a: Int, block: () -> Unit) {}");
        assert_eq!(migrate(&d, "fun f() { old(1) { go() } }").unwrap(), "fun f() { fresh(1) { go() } }");
        assert_eq!(migrate(&d, "fun f() { old(1, { go() }) }").unwrap(), "fun f() { fresh(1, { go() }) }");
        let only = with("run(block)", "fun old(block: () -> Unit) {}");
        assert_eq!(migrate(&only, "fun f() { old { go() } }").unwrap(), "fun f() { run { go() } }");
        let middle = with("fresh(block, a)", "fun old(a: Int, block: () -> Unit) {}");
        assert_eq!(migrate(&middle, "fun f() { old(1) { go() } }").unwrap(), "fun f() { fresh({ go() }, 1) }");
    }

    #[test]
    fn properties_and_classes_are_migrated() {
        let prop = member("size", "val old: Int\n        get() = 1");
        assert_eq!(migrate(&prop, "fun f() = box.old + 1").unwrap(), "fun f() = box.size + 1");
        let why = migrate(&prop, "fun f() { box.old = 1 }").unwrap_err();
        assert!(why.contains("assignment"), "{why}");
        let class = with("Fresh(a, b)", "class Old(val a: Int, val b: Int = 1)");
        assert_eq!(migrate(&class, "val v = Old(1)").unwrap(), "val v = Fresh(1, 1)");
        let renamed = with("Fresh", "class Old(val a: Int)");
        assert_eq!(migrate(&renamed, "val v: Old = make()").unwrap(), "val v: Fresh = make()");
    }

    #[test]
    fn what_cannot_be_migrated_is_reported() {
        let d = with("fresh(a)", "fun old(a: Int) {}");
        for (usage, reason) in [
            ("val f = ::old", "callable reference"),
            ("fun f() { old(zzz = 1) }", "Unknown named argument"),
            ("fun f() { old(1, 2) }", "More arguments"),
            ("fun f() { old(*xs) }", "spread"),
            ("fun f() { old(1 }", "cannot be read"),
        ] {
            let why = migrate(&d, usage).unwrap_err();
            assert!(why.contains(reason), "{usage}: {why}");
        }
        let infix = with("fresh(this, n)", "infix fun Int.old(n: Int) {}");
        let why = migrate(&infix, "val v = 1 old 2").unwrap_err();
        assert!(why.contains("infix"), "{why}");
        let vararg = with("fresh(a)", "fun old(vararg a: Int) {}");
        let why = migrate(&vararg, "fun f() { old(1, 2) }").unwrap_err();
        assert!(why.contains("vararg"), "{why}");
    }

    #[test]
    fn imports_are_skipped_and_a_clashing_name_needs_review() {
        let dep =
            read("@Deprecated(\"m\", ReplaceWith(\"fresh(a)\", \"a.b.fresh\"))\nfun old(a: Int) {}", "fun ").unwrap();
        let s = Syntax::new();
        let file = "import a.b.old\n\nfun f() { old(1) }\n";
        assert_eq!(s.kotlin_replace_usage(&lang(), file, file.find("old").unwrap(), &dep), ReplaceOutcome::Skip);
        let clash = "import other.fresh\n\nfun f() { old(1) }\n";
        let at = clash.rfind("old").unwrap();
        let ReplaceOutcome::Review(why) = s.kotlin_replace_usage(&lang(), clash, at, &dep) else { panic!() };
        assert!(why.contains("already imported from other.fresh"), "{why}");
    }

    #[test]
    fn review_findings_are_reported_not_guessed() {
        let class = with("Fresh", "class Old(val a: Int)");
        assert_eq!(migrate(&class, "val v = Old(1)").unwrap(), "val v = Fresh(1)");
        let utils = member("Utils.fresh(n)", "fun old(n: Int) {}");
        assert!(migrate(&utils, "fun f() { Utils.old(1) }").unwrap_err().contains("capitalised"));
        let size = member("fresh(size, n)", "fun old(n: Int) {}");
        assert!(migrate(&size, "fun f() { x.old(1) }").unwrap_err().contains("'size'"));
        let lambda = with("update { it + n }", "fun old(n: Int) {}");
        assert!(migrate(&lambda, "fun f() { xs.forEach { old(it) } }").unwrap_err().contains("lambda"));
        let this = with("fresh(this, n)", "fun Box.old(n: Int) {}");
        assert!(migrate(&this, "fun f() { \"s\".apply { old(1) } }").unwrap_err().contains("another receiver"));
        let own_fn = with("fresh(n)", "fun old(n: Int) {}");
        assert!(migrate(&own_fn, "fun fresh(n: Int): Int = old(n)").unwrap_err().contains("declares 'fresh'"));
        let on = member("fresh(n)", "fun old(n: Int) {}");
        assert_eq!(migrate(&on, "fun f() { if (!x.old(1)) {} }").unwrap(), "fun f() { if (!x.fresh(1)) {} }");
        assert_eq!(migrate(&on, "fun f() = -x.y.old(1)").unwrap(), "fun f() = -x.y.fresh(1)");
        let top = with("fresh(n)", "fun old(n: Int) {}");
        assert_eq!(migrate(&top, "fun f() = !old(1)").unwrap(), "fun f() = !fresh(1)");
        let sum = with("n + 1", "fun old(n: Int) {}");
        assert_eq!(migrate(&sum, "fun f() = -old(1)").unwrap(), "fun f() = -(1 + 1)");
        assert_eq!(migrate(&sum, "fun f() = !old(1)").unwrap(), "fun f() = !(1 + 1)");
        let own = with("Fresh", "class Old(val a: Int)");
        assert!(migrate(&own, "class Fresh : Old()").unwrap_err().contains("declares 'Fresh'"));
        let param = member("size", "val old: Int\n        get() = 1");
        assert!(migrate(&param, "fun grow(size: Int) = size > old").unwrap_err().contains("declares 'size'"));
        let qualified = member("kotlin.math.abs(n)", "fun old(n: Int) {}");
        assert!(migrate(&qualified, "fun f() { x.old(1) }").unwrap_err().contains("qualified"));
        let imported = "class Box {\n    @Deprecated(\"m\", ReplaceWith(\"fresh(n)\", \"lib.fresh\"))\n    fun old(n: Int) {}\n}\n";
        assert!(migrate(imported, "fun f() { x.old(1) }").unwrap_err().contains("imported"));
        let called = member("fresh(compute(n))", "fun old(n: Int) {}");
        assert_eq!(migrate(&called, "fun f() { x.old(1) }").unwrap(), "fun f() { x.fresh(compute(1)) }");
        assert_eq!(
            migrate(&top, "fun fresh(n: Int) {}\nfun g() { old(1) }").unwrap(),
            "fun fresh(n: Int) {}\nfun g() { fresh(1) }"
        );
        let block = with("fresh(a, block)", "fun old(a: Int, block: () -> Unit) {}");
        assert_eq!(
            migrate(&block, "fun f() { old(1) { go() /* c */ } }").unwrap(),
            "fun f() { fresh(1) { go() /* c */ } }"
        );
        let abs = with("n.abs()", "fun old(n: Int) = n");
        assert_eq!(migrate(&abs, "val v = old(-x.y())").unwrap(), "val v = (-x.y()).abs()");
        let swapped = with("fresh(b, a)", "fun old(a: Int, b: Int) {}");
        assert!(migrate(&swapped, "fun f() { old(i, i++) }").unwrap_err().contains("order"));
        let safe = with("b?.fresh(a)", "fun old(a: Int, b: Int?) {}");
        assert!(migrate(&safe, "fun f() { old(next(), b) }").unwrap_err().contains("conditionally"));
        let comment = with("fresh(a, b)", "fun old(a: Int, b: Int) {}");
        assert!(migrate(&comment, "fun f() { old(1, /* w */ 2) }").unwrap_err().contains("comment"));
        let template = with("\\\"\\$n\\\"", "fun old(n: Int) {}");
        assert!(migrate(&template, "fun f() { old(5) }").unwrap_err().contains("template"));
        let sup = member("fresh(n)", "fun old(n: Int) {}");
        assert!(migrate(&sup, "fun f() { super.old(1) }").unwrap_err().contains("super"));
    }

    #[test]
    fn plain_member_and_extension_migrations_work_and_risky_ones_are_reviewed() {
        let title = member("title", "val old: Int\n        get() = 1");
        assert_eq!(
            migrate(&title, "fun f() { val title = page.old }").unwrap(),
            "fun f() { val title = page.title }"
        );
        let ext = "@Deprecated(\"m\", ReplaceWith(\"fresh(n)\", \"lib.fresh\"))\nfun String.old(n: Int) {}\n";
        assert_eq!(migrate(ext, "fun f() { \"a\".old(1) }").unwrap(), "fun f() { \"a\".fresh(1) }");
        let generic = "@Deprecated(\"m\", ReplaceWith(\"fresh<T>(s)\"))\nfun <T> old(s: T) {}\n";
        assert!(migrate(generic, "val v: Foo = old(s)").unwrap_err().contains("type parameter"));
        let label = with("fresh(a, block)", "fun old(a: Int, block: () -> Unit) {}");
        assert!(migrate(&label, "fun f() { old(1) { if (x) return@old } }").unwrap_err().contains("label"));
        let value = member("fresh(n).value", "fun old(n: Int) {}");
        assert!(migrate(&value, "fun f() { x?.old(1) }").unwrap_err().contains("safe call"));
        assert_eq!(migrate(&value, "fun f() { x.old(1) }").unwrap(), "fun f() { x.fresh(1).value }");
        let moved = "@Deprecated(\"m\", ReplaceWith(\"Fresh\", \"new.pkg.Fresh\"))\nclass Old\n";
        assert!(migrate(moved, "val v: old.pkg.Old = make()").unwrap_err().contains("package-qualified"));
    }

    #[test]
    fn a_move_to_another_package_under_the_same_name_is_migrated() {
        let dep = read(
            "@Deprecated(\"m\", ReplaceWith(\"runTest(a)\", \"new.pkg.runTest\"))\nfun runTest(a: Int) {}",
            "fun ",
        )
        .unwrap();
        let file = "import old.pkg.runTest\n\nfun f() { runTest(1) }\n";
        let at = file.rfind("runTest").unwrap();
        let outcome = Syntax::new().kotlin_replace_usage(&lang(), file, at, &dep);
        assert!(matches!(outcome, ReplaceOutcome::Replace(_)), "{outcome:?}");
        let add = vec!["new.pkg.runTest".to_owned()];
        let edits = Syntax::new().kotlin_replace_imports(&lang(), file, file, &add, "runTest");
        assert_eq!(apply(file, edits), "import new.pkg.runTest\n\nfun f() { runTest(1) }\n");
    }

    #[test]
    fn imports_survive_aliases_and_unmigrated_rows_and_stay_below_file_annotations() {
        let aliased = "import a.b.fresh as f\n\nfun g() {}\n";
        assert_eq!(
            imports(aliased, aliased, &["a.b.fresh"]),
            "import a.b.fresh as f\nimport a.b.fresh\n\nfun g() {}\n"
        );
        let file = "import a.b.old\n\nfun f() { a + b }\n";
        let add = vec!["a.b.fresh".to_owned()];
        let kept = apply(file, Syntax::new().kotlin_replace_imports(&lang(), file, file, &add, ""));
        assert_eq!(kept, "import a.b.fresh\nimport a.b.old\n\nfun f() { a + b }\n");
        let annotated = "@file:Suppress(\"x\")\n\nfun f() {}\n";
        assert_eq!(imports(annotated, annotated, &["m.M"]), "@file:Suppress(\"x\")\n\nimport m.M\n\nfun f() {}\n");
        let multi = "@file:Suppress(\n    \"x\"\n)\n\nfun f() {}\n";
        assert_eq!(imports(multi, multi, &["m.M"]), "@file:Suppress(\n    \"x\"\n)\n\nimport m.M\n\nfun f() {}\n");
        let shebang = "#!/usr/bin/env kotlin\n\nfun f() {}\n";
        assert_eq!(imports(shebang, shebang, &["m.M"]), "#!/usr/bin/env kotlin\n\nimport m.M\n\nfun f() {}\n");
        let bare = "fun f() {}\n";
        assert_eq!(imports(bare, bare, &["a.A", "b.B"]), "import a.A\nimport b.B\n\nfun f() {}\n");
        let pkg = "package p\n\nfun f() {}\n";
        assert_eq!(imports(pkg, pkg, &["a.A", "b.B"]), "package p\n\nimport a.A\nimport b.B\n\nfun f() {}\n");
    }

    fn imports(original: &str, replaced: &str, add: &[&str]) -> String {
        let add: Vec<String> = add.iter().map(|s| s.to_string()).collect();
        apply(original, Syntax::new().kotlin_replace_imports(&lang(), original, replaced, &add, "old"))
    }

    #[test]
    fn imports_follow_the_replacement() {
        let file = "package app\n\nimport a.b.old\nimport z.util.Zed\n\nfun f() { old(1) }\n";
        let migrated = file.replace("old(1)", "fresh(1)");
        assert_eq!(
            imports(file, &migrated, &["a.b.fresh"]),
            "package app\n\nimport a.b.fresh\nimport z.util.Zed\n\nfun f() { old(1) }\n"
        );
        let still = file.replace("old(1)", "fresh(1) + old(2)");
        assert_eq!(
            imports(file, &still, &["a.b.fresh"]),
            "package app\n\nimport a.b.fresh\nimport a.b.old\nimport z.util.Zed\n\nfun f() { old(1) }\n"
        );
    }

    #[test]
    fn an_import_that_is_not_needed_is_not_added() {
        let file = "package app.core\n\nimport a.b.*\nimport c.d.Known\n\nfun f() {}\n";
        assert_eq!(
            imports(file, file, &["a.b.fresh", "c.d.Known", "app.core.Same", "kotlin.collections.listOf"]),
            file
        );
    }

    #[test]
    fn imports_go_after_the_last_import_of_an_unsorted_list_or_after_the_package() {
        let unsorted = "import z.Z\nimport a.A\n\nfun f() {}\n";
        assert_eq!(imports(unsorted, unsorted, &["m.M"]), "import z.Z\nimport a.A\nimport m.M\n\nfun f() {}\n");
        let none = "package app\n\nfun f() {}\n";
        assert_eq!(imports(none, none, &["m.M"]), "package app\n\nimport m.M\n\nfun f() {}\n");
        let bare = "fun f() {}\n";
        assert_eq!(imports(bare, bare, &["m.M"]), "import m.M\n\nfun f() {}\n");
        let sorted = "import a.A\nimport z.Z\n\nfun f() {}\n";
        assert_eq!(
            imports(sorted, sorted, &["m.M", "b.B"]),
            "import a.A\nimport b.B\nimport m.M\nimport z.Z\n\nfun f() {}\n"
        );
    }
}
