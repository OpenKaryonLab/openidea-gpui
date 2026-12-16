//! IntelliJ's Kotlin refactorings that need no type checker, over the tree-sitter tree: Change
//! Signature (the declaration and each call), Extract Interface, Extract Superclass, Introduce Parameter
//! and Introduce Property. Callers come from the language server; this reads and rewrites the text.
//! Offsets are byte offsets into the text.

use crate::{LanguageId, Syntax};
use std::ops::Range;
use tree_sitter::{Node, Tree};

/// Replacements in a Kotlin text: byte ranges and their new text.
pub type KotlinEdits = Vec<(Range<usize>, String)>;

/// A parameter of a Kotlin function as declared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinParam {
    pub name: String,
    pub type_name: String,
    /// The default value's text.
    pub default: Option<String>,
    /// `vararg `, `crossinline `, annotations: the text before the name.
    pub prefix: String,
}

impl KotlinParam {
    fn is_vararg(&self) -> bool {
        self.prefix.split_whitespace().any(|w| w == "vararg")
    }

    fn is_function(&self) -> bool {
        let t = self.type_name.trim_start_matches("suspend ").trim_start_matches('(');
        self.type_name.contains("->") && !t.is_empty()
    }
}

/// A Kotlin function declaration, for Change Signature and Introduce Parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinFunction {
    pub name: String,
    pub name_range: Range<usize>,
    pub params: Vec<KotlinParam>,
    /// Inside the parentheses.
    pub params_range: Range<usize>,
    pub return_type: Option<String>,
    pub return_range: Option<Range<usize>>,
    /// Inside the body (after `{` or `=`); empty for an abstract function.
    pub body_range: Range<usize>,
    /// The function is an `override`, or in an interface: its signature is not its own.
    pub inherited: bool,
}

/// A parameter of the new signature: an old one (`original`) or a new one, which needs a default
/// value so that calls need not pass it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewParam {
    pub name: String,
    pub type_name: String,
    pub original: Option<usize>,
    /// The declaration's default value.
    pub default: Option<String>,
}

/// An argument of a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinArg {
    pub name: Option<String>,
    /// The value, without `name =`.
    pub text: String,
}

/// A call of a function, found from the name the call uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinCall {
    pub args: Vec<KotlinArg>,
    /// Where each of `args` stands, with its name.
    pub arg_ranges: Vec<Range<usize>>,
    /// The `(…)` with its parentheses; `None` when the call passes a trailing lambda alone.
    pub args_range: Option<Range<usize>>,
    /// The trailing lambda.
    pub lambda: Option<Range<usize>>,
    /// The name the call uses.
    pub callee: Range<usize>,
}

/// A member Extract Interface can declare and Extract Superclass can move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinMember {
    pub name: String,
    /// `fun price(item: Item, qty: Int = 1): Int` or `val tax: Int`, as the interface declares it.
    pub declaration: String,
    /// Where `override ` goes.
    pub modifiers_at: usize,
    /// Default values the overriding function must drop (the interface declares them).
    pub defaults: Vec<Range<usize>>,
    /// The type could not be read from the text; the member cannot be declared.
    pub missing_type: bool,
    /// The declaration with its KDoc: a body member, or a property of the primary constructor.
    pub span: Range<usize>,
    pub constructor: bool,
    /// `private`, `protected` or `internal`: Extract Interface leaves it out.
    pub private: bool,
}

/// A class Extract Interface starts from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinClass {
    pub name: String,
    pub members: Vec<KotlinMember>,
    /// Where `, Name` goes in the supertype list, or `: Name` when the class has none.
    pub supertypes_at: usize,
    pub has_supertypes: bool,
    /// The superclass call in the supertype list (`Base()`), with its text.
    pub superclass: Option<(Range<usize>, String)>,
    /// The other declarations of the class (overriding members, constructor parameters), with their
    /// text: a moved member must not use one, and one that uses a moved private member makes it `protected`.
    pub others: Vec<(String, Range<usize>)>,
    /// Why the class can't get a superclass (generic, an enum, an interface), if it can't.
    pub no_superclass: Option<String>,
    pub package: Option<String>,
    pub imports: Vec<String>,
}

/// An expression to introduce as a parameter or property, and what it may become.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinIntroduce {
    pub expression: String,
    pub range: Range<usize>,
    /// Its type when the text tells it (a literal, a constructor call).
    pub type_name: Option<String>,
    /// Locals of the function it reads: it cannot move out of the function.
    pub locals: Vec<String>,
    /// Parameters of the function it reads: it cannot become a property.
    pub params: Vec<String>,
    pub function: KotlinFunction,
    /// The class body to add a property to (`{` end), when the function is a member.
    pub class_body: Option<usize>,
    /// Indent of the class's members.
    pub member_indent: String,
}

pub(super) fn kotlin(lang: &LanguageId) -> bool {
    matches!(lang.as_str(), "kotlin")
}

pub(super) fn text_of<'a>(n: Node, text: &'a str) -> &'a str {
    &text[n.byte_range()]
}

pub(super) fn named_children(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}

pub(super) fn child_kind<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    named_children(n).into_iter().find(|c| c.kind() == kind)
}

fn innermost<'t>(tree: &'t Tree, at: usize, kind: &str) -> Option<Node<'t>> {
    let mut n = tree.root_node().descendant_for_byte_range(at, at)?;
    loop {
        if n.kind() == kind {
            return Some(n);
        }
        n = n.parent()?;
    }
}

pub(super) fn is_type(kind: &str) -> bool {
    matches!(kind, "user_type" | "nullable_type" | "function_type" | "parenthesized_type" | "non_nullable_type")
}

/// The parameters of a `function_value_parameters` node: each `parameter`, the modifiers before
/// it and the default value after it.
pub(super) fn parameters(list: Node, text: &str) -> Vec<KotlinParam> {
    let mut out: Vec<KotlinParam> = Vec::new();
    let mut prefix_from: Option<usize> = None;
    let mut after_param = false;
    for c in named_children(list) {
        match c.kind() {
            "parameter" => {
                let parts = named_children(c);
                let name = parts.first().map(|n| text_of(*n, text).to_owned()).unwrap_or_default();
                let type_name = parts.iter().find(|n| is_type(n.kind())).map(|n| text_of(*n, text).to_owned());
                let prefix = prefix_from.map(|s| text[s..c.start_byte()].to_owned()).unwrap_or_default();
                out.push(KotlinParam { name, type_name: type_name.unwrap_or_default(), default: None, prefix });
                prefix_from = None;
                after_param = true;
            }
            "parameter_modifiers" | "annotation" | "modifiers" => {
                prefix_from.get_or_insert(c.start_byte());
                after_param = false;
            }
            "line_comment" | "block_comment" => {}
            _ if after_param => {
                if let Some(last) = out.last_mut() {
                    last.default = Some(text_of(c, text).to_owned());
                }
                after_param = false;
            }
            _ => {}
        }
    }
    out
}

fn has_modifier(decl: Node, text: &str, word: &str) -> bool {
    child_kind(decl, "modifiers").is_some_and(|m| text_of(m, text).split_whitespace().any(|w| w == word))
}

fn function(decl: Node, text: &str) -> Option<KotlinFunction> {
    let name = decl.child_by_field_name("name")?;
    let list = child_kind(decl, "function_value_parameters")?;
    let after_list = named_children(decl).into_iter().skip_while(|c| c.id() != list.id()).skip(1);
    let ret = after_list.clone().take_while(|c| c.kind() != "function_body").find(|c| is_type(c.kind()));
    let body = child_kind(decl, "function_body");
    let body_range = match body {
        Some(b) => match child_kind(b, "block") {
            Some(block) => block.start_byte() + 1..block.end_byte().saturating_sub(1),
            None => b.byte_range(),
        },
        None => decl.end_byte()..decl.end_byte(),
    };
    let in_interface = decl
        .parent()
        .and_then(|b| b.parent())
        .is_some_and(|c| c.kind() == "class_declaration" && text_of(c, text).trim_start().starts_with("interface"));
    Some(KotlinFunction {
        name: text_of(name, text).to_owned(),
        name_range: name.byte_range(),
        params: parameters(list, text),
        params_range: list.start_byte() + 1..list.end_byte() - 1,
        return_type: ret.map(|r| text_of(r, text).to_owned()),
        return_range: ret.map(|r| r.byte_range()),
        body_range,
        inherited: has_modifier(decl, text, "override") || in_interface,
    })
}

/// The text between items of a list that spans lines: `,` and the first item's indent.
fn separator(list: &str) -> String {
    if !list.contains('\n') {
        return ", ".into();
    }
    let indent: String = list
        .lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.chars().take_while(|c| c.is_whitespace()).collect())
        .unwrap_or_default();
    format!(",\n{indent}")
}

/// Rewrites a parameter list, keeping the layout of a list over several lines.
fn list_text(old: &str, items: &[String]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let sep = separator(old);
    if sep == ", " {
        return items.join(", ");
    }
    let lead: String = old.chars().take_while(|c| c.is_whitespace()).collect();
    let trail_start = old.trim_end().len();
    let trailing_comma = old.trim_end().ends_with(',');
    let mut out = format!("{lead}{}", items.join(&sep));
    if trailing_comma {
        out.push(',');
    }
    out.push_str(&old[trail_start..]);
    out
}

/// `old` with its whole-word, non-member uses of `from` renamed to `to` (for a renamed parameter).
fn rename_in(
    tree_text: &str,
    root: Node,
    range: &Range<usize>,
    from: &str,
    to: &str,
    out: &mut Vec<(Range<usize>, String)>,
) {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.end_byte() <= range.start || n.start_byte() >= range.end {
            continue;
        }
        if n.kind() == "identifier" && text_of(n, tree_text) == from {
            let member = n.parent().is_some_and(|p| {
                p.kind() == "navigation_expression" && p.named_child(0).is_some_and(|first| first.id() != n.id())
            });
            let label = n.parent().is_some_and(|p| {
                p.kind() == "value_argument"
                    && p.named_child_count() > 1
                    && p.named_child(0).is_some_and(|f| f.id() == n.id())
            });
            if !member && !label {
                out.push((n.byte_range(), to.to_owned()));
            }
            continue;
        }
        stack.extend(named_children(n));
    }
}

/// Names declared inside `range` (locals and lambda parameters).
fn declared_in(root: Node, text: &str, range: &Range<usize>) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.end_byte() <= range.start || n.start_byte() >= range.end {
            continue;
        }
        match n.kind() {
            "variable_declaration" | "lambda_parameter" => {
                if let Some(id) = named_children(n).into_iter().find(|c| c.kind() == "identifier") {
                    out.push((text_of(id, text).to_owned(), n.start_byte()));
                }
            }
            "lambda_literal" => out.push(("it".to_owned(), n.start_byte())),
            _ => {}
        }
        stack.extend(named_children(n));
    }
    out
}

/// The identifiers a node reads (not members after a dot, not argument labels).
fn reads(n: Node, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![n];
    while let Some(n) = stack.pop() {
        if n.kind() == "identifier" {
            let member = n.parent().is_some_and(|p| {
                p.kind() == "navigation_expression" && p.named_child(0).is_some_and(|first| first.id() != n.id())
            });
            let callee = n.parent().is_some_and(|p| p.kind() == "call_expression");
            if !member && !callee {
                out.push(text_of(n, text).to_owned());
            }
        } else if n.kind() == "string_literal" {
            // The grammar leaves `$name` as string content when the name ends the string.
            out.extend(template_names(text_of(n, text)));
        }
        stack.extend(named_children(n));
    }
    out.sort();
    out.dedup();
    out
}

/// The names `$name` and `${name…}` read in the text of a string.
fn template_names(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = content;
    while let Some(i) = rest.find('$') {
        if rest[..i].ends_with('\\') {
            rest = &rest[i + 1..];
            continue;
        }
        rest = &rest[i + 1..];
        let name_at = rest.strip_prefix('{').unwrap_or(rest);
        let name: String = name_at.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        if name.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            out.push(name);
        }
    }
    out
}

/// A type the text of an expression tells: literals and constructor calls.
pub fn kotlin_literal_type(expression: &str) -> Option<String> {
    let e = expression.trim();
    let numeric = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '_');
    Some(match e {
        "true" | "false" => "Boolean".into(),
        _ if e.starts_with('"') => "String".into(),
        _ if e.starts_with('\'') => "Char".into(),
        _ if e.ends_with('L') && numeric(&e[..e.len() - 1]) => "Long".into(),
        _ if numeric(e) || e.starts_with("0x") => "Int".into(),
        _ if e.ends_with(['f', 'F']) && e[..e.len() - 1].parse::<f64>().is_ok() => "Float".into(),
        _ if e.parse::<f64>().is_ok() => "Double".into(),
        _ => {
            let callee = e.split('(').next()?.trim();
            let ctor = e.ends_with(')')
                && callee.split('.').next_back().is_some_and(|n| n.starts_with(|c: char| c.is_ascii_uppercase()))
                && callee.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '_');
            if !ctor {
                return None;
            }
            callee.rsplit('.').next()?.to_owned()
        }
    })
}

fn call_of(name: Node, text: &str) -> Option<KotlinCall> {
    if name.kind() != "identifier" {
        return None;
    }
    let mut callee = name;
    if let Some(p) = name.parent().filter(|p| p.kind() == "navigation_expression") {
        if p.named_child(u32::try_from(p.named_child_count().checked_sub(1)?).ok()?)?.id() != name.id() {
            return None;
        }
        callee = p;
    }
    let call = callee.parent().filter(|c| c.kind() == "call_expression")?;
    if call.named_child(0)?.id() != callee.id() {
        return None;
    }
    let args_node = child_kind(call, "value_arguments");
    let args = args_node
        .map(|list| {
            named_children(list)
                .into_iter()
                .filter(|a| a.kind() == "value_argument")
                .map(|a| {
                    let parts = named_children(a);
                    let labelled = parts.len() > 1
                        && parts[0].kind() == "identifier"
                        && text[parts[0].end_byte()..parts[1].start_byte()].contains('=');
                    if labelled {
                        KotlinArg {
                            name: Some(text_of(parts[0], text).to_owned()),
                            text: text[parts[1].start_byte()..a.end_byte()].to_owned(),
                        }
                    } else {
                        KotlinArg { name: None, text: text_of(a, text).to_owned() }
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    // `f(a) { … }` parses as a call of the call `f(a)` with the lambda.
    let lambda = child_kind(call, "annotated_lambda").or_else(|| {
        let outer = call.parent().filter(|o| o.kind() == "call_expression")?;
        (outer.named_child(0)?.id() == call.id()).then(|| child_kind(outer, "annotated_lambda")).flatten()
    });
    let arg_ranges = args_node
        .map(|l| {
            named_children(l).into_iter().filter(|a| a.kind() == "value_argument").map(|a| a.byte_range()).collect()
        })
        .unwrap_or_default();
    Some(KotlinCall {
        args,
        arg_ranges,
        args_range: args_node.map(|n| n.byte_range()),
        lambda: lambda.map(|n| n.byte_range()),
        callee: name.byte_range(),
    })
}

/// The name a call's callee ends in: `f` of `f(..)` and `a.b.f(..)`.
fn callee_name(call: Node) -> Option<Node> {
    let callee = call.named_child(0)?;
    match callee.kind() {
        "identifier" => Some(callee),
        "navigation_expression" => named_children(callee).pop().filter(|l| l.kind() == "identifier"),
        _ => None,
    }
}

impl Syntax {
    /// The function whose declaration holds `at` in a Kotlin `text`.
    pub fn kotlin_function_at(&self, lang: &LanguageId, text: &str, at: usize) -> Option<KotlinFunction> {
        if !kotlin(lang) {
            return None;
        }
        self.analyze(lang, text, |_, tree, text| function(innermost(tree, at, "function_declaration")?, text))
    }

    /// The call that uses the name starting at `at` in a Kotlin `text`.
    pub fn kotlin_call_at(&self, lang: &LanguageId, text: &str, at: usize) -> Option<KotlinCall> {
        if !kotlin(lang) {
            return None;
        }
        self.analyze(lang, text, |_, tree, text| {
            let name = tree.root_node().descendant_for_byte_range(at, at)?;
            call_of(name, text)
        })
    }

    /// The innermost call whose callee name or argument list holds `at`.
    pub fn kotlin_call_around(&self, lang: &LanguageId, text: &str, at: usize) -> Option<KotlinCall> {
        if !kotlin(lang) {
            return None;
        }
        self.analyze(lang, text, |_, tree, text| {
            let mut n = tree.root_node().descendant_for_byte_range(at, at)?;
            loop {
                // A call the fill cannot name (`a[0](|)`, `Base(|)` in a supertype, `this(|)`) is not its caller's.
                if n.kind() == "value_arguments"
                    && n.start_byte() < at
                    && at < n.end_byte()
                    && !n.parent().is_some_and(|p| p.kind() == "call_expression" && callee_name(p).is_some())
                {
                    return None;
                }
                if n.kind() == "call_expression" {
                    let name = callee_name(n);
                    let in_args =
                        child_kind(n, "value_arguments").is_some_and(|a| a.start_byte() < at && at < a.end_byte());
                    if let Some(name) = name.filter(|m| in_args || (m.start_byte() <= at && at <= m.end_byte())) {
                        return call_of(name, text);
                    }
                }
                n = n.parent()?;
            }
        })
    }

    /// How a Kotlin `text` names types: its package, imports and own declarations.
    pub fn kotlin_types(&self, lang: &LanguageId, text: &str) -> KotlinTypes {
        if !kotlin(lang) {
            return KotlinTypes::default();
        }
        self.analyze(lang, text, |_, tree, text| {
            let root = tree.root_node();
            let package = child_kind(root, "package_header").and_then(|p| child_kind(p, "qualified_identifier"));
            Some(file_types(root, text, package.map_or("", |p| text_of(p, text))))
        })
        .unwrap_or_default()
    }

    /// The functions, constructors and classes named `name` in a Kotlin `text`.
    pub fn kotlin_declarations(&self, lang: &LanguageId, text: &str, name: &str) -> Vec<KotlinDecl> {
        if !kotlin(lang) {
            return Vec::new();
        }
        self.analyze(lang, text, |_, tree, text| {
            let root = tree.root_node();
            let package = child_kind(root, "package_header").and_then(|p| child_kind(p, "qualified_identifier"));
            let package = package.map(|p| text_of(p, text).to_owned()).unwrap_or_default();
            let mut out = Vec::new();
            let types = file_types(root, text, &package);
            let mut scope = Scope {
                name,
                package: &package,
                types: &types,
                container: Vec::new(),
                generics: Vec::new(),
                class_range: None,
                alias: None,
            };
            declarations(root, text, &mut scope, &mut out);
            Some(out)
        })
        .unwrap_or_default()
    }

    /// The variables, parameters and properties a name at `at` can read, nearest first.
    pub fn kotlin_variables_at(&self, lang: &LanguageId, text: &str, at: usize) -> Vec<KotlinVariable> {
        if !kotlin(lang) {
            return Vec::new();
        }
        self.analyze(lang, text, |_, tree, text| Some(variables(tree, text, at))).unwrap_or_default()
    }

    /// Edits changing the Kotlin function at `at` to `name`, `returns` and `params`: its
    /// declaration, and the uses of renamed parameters in its body.
    pub fn kotlin_change_declaration(
        &self,
        lang: &LanguageId,
        text: &str,
        at: usize,
        name: &str,
        returns: &str,
        params: &[NewParam],
    ) -> Result<KotlinEdits, String> {
        if !kotlin(lang) {
            return Err("Not a Kotlin file".into());
        }
        self.analyze(lang, text, |_, tree, text| {
            let decl = innermost(tree, at, "function_declaration")?;
            let f = function(decl, text)?;
            Some(declaration_edits(tree, text, &f, name, returns, params))
        })
        .unwrap_or_else(|| Err("Caret should be on a function declaration".into()))
    }

    /// The class at `at` of a Kotlin `text` and the members Extract Interface can declare.
    pub fn kotlin_class_at(&self, lang: &LanguageId, text: &str, at: usize) -> Option<KotlinClass> {
        if !kotlin(lang) {
            return None;
        }
        self.analyze(lang, text, |_, tree, text| {
            let mut class = innermost(tree, at, "class_declaration")?;
            // A caret in a nested function's class still means that class; an interface is no start.
            while text_of(class, text).trim_start().starts_with("interface") {
                class = class.parent().and_then(|p| p.parent()).filter(|c| c.kind() == "class_declaration")?;
            }
            Some(class_info(tree, class, text))
        })
    }

    /// The expression `range` selects in a Kotlin function, for Introduce Parameter / Property.
    pub fn kotlin_introduce_at(&self, lang: &LanguageId, text: &str, range: Range<usize>) -> Option<KotlinIntroduce> {
        if !kotlin(lang) {
            return None;
        }
        self.analyze(lang, text, |_, tree, text| {
            let start = text[range.clone()].len() - text[range.clone()].trim_start().len() + range.start;
            let end = range.start + text[range.clone()].trim_end().len();
            if start >= end {
                return None;
            }
            let mut n = tree.root_node().descendant_for_byte_range(start, end)?;
            while n.byte_range() != (start..end) || !n.is_named() {
                if n.start_byte() < start || n.end_byte() > end {
                    return None;
                }
                n = n.parent()?;
            }
            let statement = matches!(
                n.kind(),
                "block"
                    | "statements"
                    | "function_body"
                    | "property_declaration"
                    | "variable_declaration"
                    | "assignment"
                    | "function_declaration"
                    | "class_body"
                    | "source_file"
                    | "value_argument"
            );
            if statement {
                return None;
            }
            let decl = innermost(tree, start, "function_declaration")?;
            let f = function(decl, text)?;
            if !(f.body_range.start <= start && end <= f.body_range.end) {
                return None;
            }
            let read = reads(n, text);
            let locals: Vec<String> = declared_in(decl, text, &f.body_range)
                .into_iter()
                .filter(|(name, at)| *at < start && read.contains(name))
                .map(|(name, _)| name)
                .collect();
            let params = f.params.iter().filter(|p| read.contains(&p.name)).map(|p| p.name.clone()).collect();
            let body = decl.parent().filter(|b| b.kind() == "class_body");
            let member_indent = body
                .and_then(|b| named_children(b).first().map(|m| line_indent(text, m.start_byte())))
                .unwrap_or_else(|| "    ".into());
            let expression = text_of(n, text).to_owned();
            Some(KotlinIntroduce {
                type_name: kotlin_literal_type(&expression),
                expression,
                range: start..end,
                locals,
                params,
                class_body: body.map(|b| b.start_byte() + 1),
                member_indent,
                function: f,
            })
        })
    }
}

pub(super) fn line_indent(text: &str, at: usize) -> String {
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    text[line_start..].chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

fn param_text(p: &NewParam, old: Option<&KotlinParam>) -> String {
    let prefix = old.map(|o| o.prefix.as_str()).unwrap_or("");
    let default =
        p.default.as_deref().filter(|d| !d.trim().is_empty()).map(|d| format!(" = {}", d.trim())).unwrap_or_default();
    format!("{prefix}{}: {}{default}", p.name, p.type_name)
}

fn declaration_edits(
    tree: &Tree,
    text: &str,
    f: &KotlinFunction,
    name: &str,
    returns: &str,
    params: &[NewParam],
) -> Result<KotlinEdits, String> {
    let mut edits = Vec::new();
    if name != f.name {
        edits.push((f.name_range.clone(), name.to_owned()));
    }
    let items: Vec<String> = params.iter().map(|p| param_text(p, p.original.and_then(|i| f.params.get(i)))).collect();
    let old_list = &text[f.params_range.clone()];
    let new_list = list_text(old_list, &items);
    if new_list != old_list {
        edits.push((f.params_range.clone(), new_list));
    }
    let returns = returns.trim();
    match (&f.return_range, f.return_type.as_deref()) {
        (Some(r), Some(old)) if old != returns => {
            if returns == "Unit" || returns.is_empty() {
                // `fun f(): T` → `fun f()`: from after the `)` to the type's end.
                edits.push((f.params_range.end + 1..r.end, String::new()));
            } else {
                edits.push((r.clone(), returns.to_owned()));
            }
        }
        (None, _) if !returns.is_empty() && returns != "Unit" => {
            edits.push((f.params_range.end + 1..f.params_range.end + 1, format!(": {returns}")));
        }
        _ => {}
    }
    let locals = declared_in(tree.root_node(), text, &f.body_range);
    for p in params {
        let Some(old) = p.original.and_then(|i| f.params.get(i)) else { continue };
        if old.name == p.name {
            continue;
        }
        if locals.iter().any(|(n, _)| *n == p.name || *n == old.name) {
            return Err(format!("The body of {} declares `{}`: rename the parameter by hand", f.name, p.name));
        }
        rename_in(text, tree.root_node(), &f.body_range, &old.name, &p.name, &mut edits);
    }
    edits.sort_by_key(|(r, _)| r.start);
    Ok(edits)
}

/// The edits turning `call` of a function with `old` parameters into a call of `new`; `name` is
/// the function's new name.
pub fn kotlin_call_edits(
    text: &str,
    call: &KotlinCall,
    name: Option<&str>,
    old: &[KotlinParam],
    new: &[NewParam],
) -> Result<KotlinEdits, String> {
    // Which argument each old parameter got.
    let mut given: Vec<Option<(String, bool)>> = vec![None; old.len()];
    let mut position = 0;
    for arg in &call.args {
        match &arg.name {
            Some(n) => {
                let i = old
                    .iter()
                    .position(|p| p.name == *n)
                    .ok_or_else(|| format!("a call names `{n}`, which is not a parameter"))?;
                // Kotlin permits positional arguments after named ones that are still in declaration
                // order. Advance the cursor or the next argument would overwrite this named argument.
                if i == position {
                    position += 1;
                }
                given[i] = Some((arg.text.clone(), true));
            }
            // Positional arguments fill the parameters in order; a vararg takes all that follow.
            None => {
                let p = old.get(position).ok_or("a call passes more arguments than the function has")?;
                if p.is_vararg() {
                    let slot = given[position].get_or_insert_with(|| (String::new(), false));
                    if !slot.0.is_empty() {
                        slot.0.push_str(", ");
                    }
                    slot.0.push_str(&arg.text);
                } else {
                    given[position] = Some((arg.text.clone(), false));
                    position += 1;
                }
            }
        }
    }
    let lambda_text = call.lambda.as_ref().map(|r| text[r.clone()].to_owned());
    if lambda_text.is_some() {
        let last = old.len().checked_sub(1).ok_or("a call passes a lambda the function does not take")?;
        given[last] = None;
    }
    let lambda_param = lambda_text.as_ref().map(|_| old.len() - 1);
    // The lambda stays trailing when its parameter is still the last one.
    let keeps_trailing = lambda_param.is_some() && new.last().and_then(|p| p.original) == lambda_param;
    let mut items = Vec::new();
    let mut must_name = false;
    for (i, p) in new.iter().enumerate() {
        let value = match p.original {
            Some(o) if Some(o) == lambda_param => {
                if keeps_trailing && i + 1 == new.len() {
                    continue;
                }
                lambda_text.clone().map(|t| (t, false))
            }
            Some(o) => given.get(o).cloned().flatten(),
            // A new parameter: calls leave it to its default.
            None => None,
        };
        let Some((value, named)) = value else {
            let optional = p.default.as_deref().is_some_and(|d| !d.trim().is_empty())
                || p.original.and_then(|o| old.get(o)).is_some_and(|q| q.is_vararg());
            if !optional {
                return Err(format!("a call does not pass `{}`, which has no default value", p.name));
            }
            must_name = true;
            continue;
        };
        let vararg = p.original.and_then(|o| old.get(o)).filter(|q| q.is_vararg() && !named);
        if named || must_name {
            must_name = true;
            if let Some(q) = vararg {
                items.push(format!("{} = *{}({value})", p.name, array_of(&q.type_name)));
            } else {
                items.push(format!("{} = {value}", p.name));
            }
        } else {
            items.push(value);
        }
    }
    let mut edits = Vec::new();
    if let Some(name) = name {
        edits.push((call.callee.clone(), name.to_owned()));
    }
    let args = format!("({})", items.join(", "));
    let lambda_cut = call.lambda.as_ref().filter(|_| !keeps_trailing).map(|l| text[..l.start].trim_end().len()..l.end);
    match &call.args_range {
        Some(r) => {
            let old_inner = &text[r.start + 1..r.end - 1];
            let inner = list_text(old_inner, &items);
            if inner != old_inner {
                edits.push((r.clone(), format!("({inner})")));
            }
            if let Some(cut) = lambda_cut {
                edits.push((cut, String::new()));
            }
        }
        // `f { … }`: the lambda moves into the new parentheses, or they go before it.
        None => match lambda_cut {
            Some(cut) => edits.push((cut, args)),
            None if items.is_empty() => {}
            None => {
                let at = call.lambda.as_ref().map_or(call.callee.end, |l| text[..l.start].trim_end().len());
                edits.push((at..at, args));
            }
        },
    }
    edits.sort_by_key(|(r, _)| r.start);
    Ok(edits)
}

/// The array a vararg of `type_name` passes in a named argument: `*intArrayOf(…)` for `Int`.
fn array_of(type_name: &str) -> String {
    match type_name {
        "Int" | "Long" | "Short" | "Byte" | "Double" | "Float" | "Char" | "Boolean" => {
            format!("{}ArrayOf", type_name.to_lowercase())
        }
        _ => "arrayOf".into(),
    }
}

fn class_info(tree: &Tree, class: Node, text: &str) -> KotlinClass {
    let _ = tree;
    let name = class.child_by_field_name("name").map(|n| text_of(n, text).to_owned()).unwrap_or_default();
    let mut members = Vec::new();
    let mut others = Vec::new();
    let private = |decl: Node| ["private", "protected", "internal"].iter().any(|w| has_modifier(decl, text, w));
    if let Some(params) = child_kind(class, "primary_constructor").and_then(|p| child_kind(p, "class_parameters")) {
        for p in named_children(params).into_iter().filter(|p| p.kind() == "class_parameter") {
            let words = text_of(p, text);
            let property = words.split_whitespace().any(|w| w == "val" || w == "var");
            let parts = named_children(p);
            let Some(id) = parts.iter().find(|n| n.kind() == "identifier") else { continue };
            if !property || has_modifier(p, text, "override") {
                others.push((text_of(*id, text).to_owned(), p.byte_range()));
                continue;
            }
            let ty = parts.iter().find(|n| is_type(n.kind())).map(|n| text_of(*n, text)).unwrap_or("");
            let kw = if words.split_whitespace().any(|w| w == "var") { "var" } else { "val" };
            let at = p.start_byte();
            members.push(KotlinMember {
                name: text_of(*id, text).to_owned(),
                declaration: format!("{kw} {}: {ty}", text_of(*id, text)),
                modifiers_at: at,
                defaults: Vec::new(),
                missing_type: ty.is_empty(),
                span: p.byte_range(),
                constructor: true,
                private: private(p),
            });
        }
    }
    if let Some(body) = child_kind(class, "class_body") {
        let children = named_children(body);
        for (i, &m) in children.iter().enumerate() {
            if has_modifier(m, text, "override") {
                others.extend(declared_name(m, text).map(|n| (n, m.byte_range())));
                continue;
            }
            let at = m.start_byte();
            // The comments right above it (KDoc, a TODO) go with it.
            let mut start = at;
            for c in children[..i].iter().rev() {
                let gap = &text[c.end_byte()..start];
                let comment = text_of(*c, text).starts_with("//") || text_of(*c, text).starts_with("/*");
                if !comment || !gap.trim().is_empty() || gap.matches('\n').count() > 1 {
                    break;
                }
                start = c.start_byte();
            }
            let span = start..m.end_byte();
            match m.kind() {
                "function_declaration" => {
                    let Some(f) = function(m, text) else { continue };
                    let list = child_kind(m, "function_value_parameters");
                    let mut defaults = Vec::new();
                    if let Some(list) = list {
                        let mut after = false;
                        let mut end_of_param = 0;
                        for c in named_children(list) {
                            if c.kind() == "parameter" {
                                after = true;
                                end_of_param = c.end_byte();
                            } else if after && !matches!(c.kind(), "line_comment" | "block_comment") {
                                defaults.push(end_of_param..c.end_byte());
                                after = false;
                            }
                        }
                    }
                    let header_end = f.return_range.as_ref().map_or(f.params_range.end + 1, |r| r.end);
                    let start = child_kind(m, "modifiers").map_or(m.start_byte(), |x| x.end_byte());
                    let header = text[start..header_end].trim().to_owned();
                    let expression_body =
                        child_kind(m, "function_body").is_some_and(|b| child_kind(b, "block").is_none());
                    let missing_type = f.return_type.is_none() && expression_body;
                    let suspend = if has_modifier(m, text, "suspend") { "suspend " } else { "" };
                    members.push(KotlinMember {
                        name: f.name.clone(),
                        declaration: format!("{suspend}{header}"),
                        modifiers_at: at,
                        defaults,
                        missing_type,
                        span,
                        constructor: false,
                        private: private(m),
                    });
                }
                "property_declaration" => {
                    let Some(var) = child_kind(m, "variable_declaration") else { continue };
                    let parts = named_children(var);
                    let Some(id) = parts.iter().find(|n| n.kind() == "identifier") else { continue };
                    let ty = parts.iter().find(|n| is_type(n.kind())).map(|n| text_of(*n, text).to_owned());
                    let value = named_children(m)
                        .into_iter()
                        .filter(|c| c.start_byte() > var.end_byte())
                        .find(|c| !matches!(c.kind(), "getter" | "setter" | "property_delegate"));
                    let ty = ty.or_else(|| value.and_then(|v| kotlin_literal_type(text_of(v, text))));
                    let kw = if text_of(m, text).split_whitespace().any(|w| w == "var") { "var" } else { "val" };
                    members.push(KotlinMember {
                        name: text_of(*id, text).to_owned(),
                        declaration: format!("{kw} {}: {}", text_of(*id, text), ty.clone().unwrap_or_default()),
                        modifiers_at: at,
                        defaults: Vec::new(),
                        missing_type: ty.is_none(),
                        span,
                        constructor: false,
                        private: private(m),
                    });
                }
                "anonymous_initializer" | "secondary_constructor" => others.push((String::new(), span)),
                "companion_object" => {
                    let inner = child_kind(m, "class_body").map(named_children).unwrap_or_default();
                    others.extend(inner.into_iter().filter_map(|d| declared_name(d, text)).map(|n| (n, span.clone())));
                }
                "class_declaration" | "object_declaration" => {
                    others.extend(declared_name(m, text).map(|n| (n, span)));
                }
                _ => {}
            }
        }
    }
    let header =
        &text[class.start_byte()..class.child_by_field_name("name").map_or(class.start_byte(), |n| n.start_byte())];
    let no_superclass = if child_kind(class, "type_parameters").is_some() {
        Some(format!("{name} has type parameters: the new class can't be declared for them"))
    } else if header.split_whitespace().any(|w| matches!(w, "enum" | "value" | "inline" | "annotation" | "interface")) {
        Some(format!("{name} is not a plain class: it can't extend a new class"))
    } else {
        None
    };
    let specifiers = child_kind(class, "delegation_specifiers");
    let superclass = specifiers
        .into_iter()
        .flat_map(named_children)
        .find_map(
            |s| if s.kind() == "constructor_invocation" { Some(s) } else { child_kind(s, "constructor_invocation") },
        )
        .map(|c| (c.byte_range(), text_of(c, text).to_owned()));
    let supertypes_at = match specifiers {
        Some(s) => s.end_byte(),
        None => child_kind(class, "primary_constructor")
            .or_else(|| child_kind(class, "type_parameters"))
            .or_else(|| class.child_by_field_name("name"))
            .map_or(class.end_byte(), |n| n.end_byte()),
    };
    let root = class_root(class);
    let package = child_kind(root, "package_header")
        .and_then(|p| named_children(p).into_iter().find(|c| c.kind() != "line_comment"))
        .map(|q| text_of(q, text).to_owned());
    let imports = named_children(root)
        .into_iter()
        .filter(|c| c.kind() == "import")
        .map(|c| text_of(c, text).trim().to_owned())
        .collect();
    KotlinClass {
        name,
        members,
        supertypes_at,
        has_supertypes: specifiers.is_some(),
        superclass,
        others,
        no_superclass,
        package,
        imports,
    }
}

/// The name a class body declaration introduces: a function, a property, a nested class.
fn declared_name(decl: Node, text: &str) -> Option<String> {
    let name = match decl.kind() {
        "property_declaration" => {
            child_kind(child_kind(decl, "variable_declaration")?, "identifier").map(|n| text_of(n, text))
        }
        _ => decl.child_by_field_name("name").map(|n| text_of(n, text)),
    };
    name.map(str::to_owned)
}

fn class_root(mut n: Node) -> Node {
    while let Some(p) = n.parent() {
        n = p;
    }
    n
}

/// The edits extracting `chosen` members of `class` into the interface `name`: the class's
/// edits, and the new file's text.
pub fn kotlin_extract_interface(
    text: &str,
    class: &KotlinClass,
    name: &str,
    chosen: &[usize],
) -> Result<(KotlinEdits, String), String> {
    let members: Vec<&KotlinMember> = chosen.iter().filter_map(|i| class.members.get(*i)).collect();
    if members.is_empty() {
        return Err("Choose at least one member".into());
    }
    if let Some(m) = members.iter().find(|m| m.private) {
        return Err(format!("`{}` is not public: an interface can't declare it", m.name));
    }
    if let Some(m) = members.iter().find(|m| m.missing_type) {
        return Err(format!("Declare the type of `{}` first: it can't be read from the code", m.name));
    }
    let mut edits = Vec::new();
    for m in &members {
        edits.push((m.modifiers_at..m.modifiers_at, "override ".to_owned()));
        for d in &m.defaults {
            edits.push((d.clone(), String::new()));
        }
    }
    let supertype = if class.has_supertypes { format!(", {name}") } else { format!(" : {name}") };
    edits.push((class.supertypes_at..class.supertypes_at, supertype));
    edits.sort_by_key(|(r, _)| r.start);
    let mut file = String::new();
    if let Some(p) = &class.package {
        file.push_str(&format!("package {p}\n\n"));
    }
    let body: Vec<String> = members.iter().map(|m| format!("    {}", m.declaration)).collect();
    push_imports(&mut file, class, &body);
    file.push_str(&format!("interface {name} {{\n{}\n}}\n", body.join("\n")));
    let _ = text;
    Ok((edits, file))
}

/// The imports of `class` that `body` uses, then a blank line.
fn push_imports(file: &mut String, class: &KotlinClass, body: &[String]) {
    let used: Vec<&String> = class
        .imports
        .iter()
        .filter(|i| {
            let simple = i.trim_start_matches("import").trim().rsplit('.').next().unwrap_or("").trim();
            let alias = i.split(" as ").nth(1).map(str::trim);
            let word = alias.unwrap_or(simple);
            !word.is_empty() && body.iter().any(|b| contains_word(b, word))
        })
        .collect();
    for i in &used {
        file.push_str(i);
        file.push('\n');
    }
    if !used.is_empty() {
        file.push('\n');
    }
}

/// The edits extracting `chosen` members of `class` into the superclass `name`, and the new file's text.
/// Body members move with their bodies; a constructor property stays where it is, `override`, and the
/// superclass declares it `abstract`. A superclass the class had (`Base()`) becomes the new one's.
pub fn kotlin_extract_superclass(
    text: &str,
    class: &KotlinClass,
    name: &str,
    chosen: &[usize],
) -> Result<(KotlinEdits, String), String> {
    let members: Vec<&KotlinMember> = chosen.iter().filter_map(|i| class.members.get(*i)).collect();
    if members.is_empty() {
        return Err("Choose at least one member".into());
    }
    if let Some(why) = &class.no_superclass {
        return Err(why.clone());
    }
    if let Some((_, call)) = &class.superclass
        && !call.trim_end().ends_with("()")
    {
        return Err(format!("{} already extends {call}: its arguments can't move to {name}", class.name));
    }
    if let Some(m) = members.iter().find(|m| m.constructor && m.private) {
        return Err(format!("`{}` is a private constructor property: it stays in {}", m.name, class.name));
    }
    let staying: Vec<(&str, &str)> = class
        .members
        .iter()
        .enumerate()
        .filter(|(i, _)| !chosen.contains(i))
        .map(|(_, m)| (m.name.as_str(), &text[m.span.clone()]))
        .chain(class.others.iter().map(|(n, r)| (n.as_str(), &text[r.clone()])))
        .collect();
    for m in members.iter().filter(|m| !m.constructor) {
        if let Some((used, _)) = staying.iter().find(|(s, _)| !s.is_empty() && contains_word(&text[m.span.clone()], s))
        {
            return Err(format!("`{}` uses `{used}`, which stays in {}: move it too", m.name, class.name));
        }
    }
    let mut edits = Vec::new();
    let mut body = Vec::new();
    for m in &members {
        if m.constructor {
            edits.push((m.modifiers_at..m.modifiers_at, "override ".to_owned()));
            body.push(format!("    abstract {}", m.declaration));
            continue;
        }
        let (kdoc, decl) = (&text[m.span.start..m.modifiers_at], &text[m.modifiers_at..m.span.end]);
        // A private member the class still uses becomes visible to it.
        let used = staying.iter().any(|(_, t)| contains_word(t, &m.name));
        let private_at = decl.find("private ").filter(|&i| {
            !decl[..i].contains(['=', '{']) && decl[..i].ends_with(|c: char| c.is_whitespace())
                || decl.starts_with("private ")
        });
        let decl = match private_at {
            Some(i) if used => format!("{}protected {}", &decl[..i], &decl[i + "private ".len()..]),
            _ => decl.to_owned(),
        };
        body.push(format!("    {kdoc}{decl}"));
    }
    let moved: Vec<Range<usize>> = members.iter().filter(|m| !m.constructor).map(|m| m.span.clone()).collect();
    edits.extend(removals(text, &moved).into_iter().map(|r| (r, String::new())));
    let call = format!("{name}()");
    let parent = match &class.superclass {
        Some((range, old)) => {
            edits.push((range.clone(), call));
            format!(" : {old}")
        }
        None => {
            let supertype = if class.has_supertypes { format!(", {call}") } else { format!(" : {call}") };
            edits.push((class.supertypes_at..class.supertypes_at, supertype));
            String::new()
        }
    };
    edits.sort_by_key(|(r, _)| r.start);
    let mut file = String::new();
    if let Some(p) = &class.package {
        file.push_str(&format!("package {p}\n\n"));
    }
    let mut used = body.clone();
    used.push(parent.clone());
    push_imports(&mut file, class, &used);
    let abstract_member = body
        .iter()
        .any(|b| b.split_whitespace().take_while(|w| !matches!(*w, "val" | "var" | "fun")).any(|w| w == "abstract"));
    let kind = if members.iter().any(|m| m.constructor) || abstract_member { "abstract" } else { "open" };
    file.push_str(&format!("{kind} class {name}{parent} {{\n{}\n}}\n", body.join("\n\n")));
    Ok((edits, file))
}

/// The edits removing `spans` (whole declarations) with the blank lines that would be left over.
fn removals(text: &str, spans: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        lines.push(at..at + line.len());
        at += line.len();
    }
    let blank = |i: usize| text[lines[i].clone()].trim().is_empty();
    let mut removed = vec![false; lines.len()];
    let mut edits = Vec::new();
    for span in spans {
        let first = lines.iter().position(|l| l.end > span.start).unwrap_or(0);
        let last = lines.iter().position(|l| l.end >= span.end).unwrap_or(lines.len() - 1);
        let alone =
            text[lines[first].start..span.start].trim().is_empty() && text[span.end..lines[last].end].trim().is_empty();
        if alone {
            removed[first..=last].iter_mut().for_each(|r| *r = true);
        } else {
            edits.push(span.clone());
        }
    }
    let mut i = 0;
    while i < lines.len() {
        if !removed[i] {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i;
        // Blank lines between two removed declarations go with them.
        let mut j = i + 1;
        while j < lines.len() && (removed[j] || blank(j)) {
            if removed[j] {
                end = j;
            }
            j += 1;
        }
        let (mut from, mut to) = (start, end);
        let opens = |k: usize| text[lines[k].clone()].trim_end().ends_with('{');
        let closes = |k: usize| text[lines[k].clone()].trim_start().starts_with('}');
        if to + 1 < lines.len() && blank(to + 1) && (from == 0 || blank(from - 1) || opens(from - 1)) {
            to += 1;
        } else if from > 0 && blank(from - 1) && (to + 1 >= lines.len() || closes(to + 1)) {
            from -= 1;
        }
        edits.push(lines[from].start..lines[to].end);
        i = end + 1;
    }
    edits
}

pub(super) fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let ok = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        ok(text[..at].chars().next_back()) && ok(text[at + word.len()..].chars().next())
    })
}

/// Introduce Parameter: the selected expression becomes the last parameter of its function, with
/// the expression as its default value, so calls stay as they are.
pub fn kotlin_introduce_parameter(
    text: &str,
    found: &KotlinIntroduce,
    name: &str,
    type_name: &str,
) -> Result<KotlinEdits, String> {
    if let Some(local) = found.locals.first() {
        return Err(format!("The expression reads the local `{local}`, which a default value can't see"));
    }
    let f = &found.function;
    if f.params.iter().any(|p| p.name == name) {
        return Err(format!("{} already has a parameter `{name}`", f.name));
    }
    if f.inherited {
        return Err(format!("{} overrides or declares an inherited function: change the signature there", f.name));
    }
    if type_name.trim().is_empty() {
        return Err("Specify the parameter's type".into());
    }
    let new = format!("{name}: {} = {}", type_name.trim(), found.expression);
    // Before a trailing lambda's parameter, which callers pass after the parentheses.
    let before_lambda = f.params.last().filter(|p| p.is_function()).is_some() && !f.params.is_empty();
    let list = &text[f.params_range.clone()];
    let mut edits = Vec::new();
    if f.params.is_empty() {
        edits.push((f.params_range.clone(), new));
    } else if before_lambda {
        let items: Vec<String> = split_top(list);
        let mut items: Vec<String> = items.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
        let last = items.pop().unwrap_or_default();
        items.push(new);
        items.push(last);
        edits.push((f.params_range.clone(), list_text(list, &items)));
    } else {
        let end = f.params_range.start + list.trim_end().trim_end_matches(',').len();
        let sep = separator(list);
        edits.push((end..end, format!("{sep}{new}")));
    }
    edits.push((found.range.clone(), name.to_owned()));
    edits.sort_by_key(|(r, _)| r.start);
    Ok(edits)
}

/// Introduce Property: the selected expression becomes a private property of the class, first in
/// its body.
pub fn kotlin_introduce_property(
    text: &str,
    found: &KotlinIntroduce,
    name: &str,
    type_name: &str,
) -> Result<KotlinEdits, String> {
    let Some(at) = found.class_body else {
        return Err("The function is not a member of a class".into());
    };
    if let Some(read) = found.locals.first().or(found.params.first()) {
        return Err(format!("The expression reads `{read}`, which a property can't see"));
    }
    let ty = if type_name.trim().is_empty() { String::new() } else { format!(": {}", type_name.trim()) };
    let indent = &found.member_indent;
    let line_end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let declaration = format!("\n{indent}private val {name}{ty} = {}", found.expression);
    let mut edits = vec![(line_end..line_end, declaration), (found.range.clone(), name.to_owned())];
    edits.sort_by_key(|(r, _)| r.start);
    Ok(edits)
}

/// Items of a comma list at depth 0 (not inside brackets, strings or lambdas).
fn split_top(list: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut depth, mut start, mut quote) = (0i32, 0, None);
    for (i, c) in list.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[' | '{' | '<') => depth += 1,
            (None, ')' | ']' | '}' | '>') => depth -= 1,
            (None, ',') if depth == 0 => {
                out.push(list[start..i].to_owned());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(list[start..].to_owned());
    out
}

/// A function, constructor or class declared in a file, found by its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinDecl {
    pub name: String,
    pub package: String,
    /// The classes and objects around it, outermost first; for a constructor, around its class.
    pub container: Vec<String>,
    /// The receiver type of an extension function.
    pub receiver: Option<String>,
    /// A primary or secondary constructor of the class `name`.
    pub constructor: bool,
    pub params: Vec<KotlinParam>,
    /// What a definition lookup of a call may point at: from the start of the declaration to its name or, for a
    /// constructor, up to its parameter list (and the class header, for a class with secondary constructors only).
    pub name_at: Vec<Range<usize>>,
    pub private: bool,
    /// Where a private declaration can be used: its class, or the whole file when `None`.
    pub visible_in: Option<Range<usize>>,
    /// The type parameters of the function and the classes around it.
    pub generics: Vec<String>,
    /// How the file that declares it names types.
    pub types: KotlinTypes,
}

/// How a file names its types: its package and what it imports or declares.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KotlinTypes {
    package: String,
    names: Vec<(String, String)>,
}

impl KotlinTypes {
    fn qualified(&self, simple: &str) -> Option<&str> {
        self.names.iter().find(|(n, _)| n == simple).map(|(_, q)| q.as_str())
    }

    /// Whether every name in `type_name` means the same type here and in `other`: the same import, or the same
    /// package for a type declared or imported by one file only.
    pub fn same_as(&self, other: &KotlinTypes, type_name: &str) -> bool {
        let package_of = |q: &str| q.rsplit_once('.').map_or(String::new(), |(p, _)| p.to_owned());
        type_name.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).all(|w| {
            match (self.qualified(w), other.qualified(w)) {
                (Some(a), Some(b)) => a == b,
                (Some(a), None) => package_of(a) == other.package,
                (None, Some(b)) => package_of(b) == self.package,
                (None, None) => self.package == other.package || is_default_type(w),
            }
        })
    }
}

/// Names every Kotlin file sees without importing them (the common ones of `kotlin` and `kotlin.collections`).
fn is_default_type(name: &str) -> bool {
    matches!(
        name,
        "String"
            | "Int"
            | "Long"
            | "Short"
            | "Byte"
            | "Double"
            | "Float"
            | "Boolean"
            | "Char"
            | "Any"
            | "Unit"
            | "Nothing"
            | "Number"
            | "Array"
            | "List"
            | "MutableList"
            | "Map"
            | "MutableMap"
            | "Set"
            | "MutableSet"
            | "Collection"
            | "Iterable"
            | "Sequence"
            | "Pair"
            | "Triple"
            | "Throwable"
            | "Exception"
            | "Comparable"
            | "in"
            | "out"
            | "vararg"
    )
}

fn file_types(root: Node, text: &str, package: &str) -> KotlinTypes {
    let mut names = Vec::new();
    for import in named_children(root).into_iter().filter(|n| n.kind() == "import") {
        let Some(path) = child_kind(import, "qualified_identifier").map(|q| text_of(q, text).to_owned()) else {
            continue;
        };
        if let Some(alias) = child_kind(import, "identifier") {
            names.push((text_of(alias, text).to_owned(), path));
        } else if !text_of(import, text).contains('*') {
            names.push((path.rsplit('.').next().unwrap_or_default().to_owned(), path));
        }
    }
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        for c in named_children(n) {
            match c.kind() {
                "class_declaration" | "object_declaration" | "type_alias" => {
                    if let Some(id) = c.child_by_field_name("name").map(|i| text_of(i, text)) {
                        let qualified = if package.is_empty() { id.to_owned() } else { format!("{package}.{id}") };
                        if !names.iter().any(|(n, _)| n == id) {
                            names.push((id.to_owned(), qualified));
                        }
                    }
                    stack.push(c);
                }
                "companion_object" | "class_body" | "enum_class_body" => stack.push(c),
                _ => {}
            }
        }
    }
    KotlinTypes { package: package.to_owned(), names }
}

/// A variable, parameter or property a name can read at some place, with its type when the text tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinVariable {
    pub name: String,
    pub type_name: Option<String>,
}

fn class_parameters(list: Node, text: &str) -> Vec<KotlinParam> {
    named_children(list)
        .into_iter()
        .filter(|p| p.kind() == "class_parameter")
        .filter_map(|p| {
            let parts: Vec<Node> = named_children(p).into_iter().filter(|c| !c.kind().ends_with("comment")).collect();
            let id = parts.iter().find(|n| n.kind() == "identifier")?;
            let type_name = parts.iter().find(|n| is_type(n.kind())).map(|n| text_of(*n, text).to_owned());
            let default = parts.iter().skip_while(|n| !is_type(n.kind())).nth(1).map(|n| text_of(*n, text).to_owned());
            Some(KotlinParam {
                name: text_of(*id, text).to_owned(),
                type_name: type_name.unwrap_or_default(),
                default,
                prefix: text[p.start_byte()..id.start_byte()].to_owned(),
            })
        })
        .collect()
}

fn type_parameter_names(decl: Node, text: &str) -> Vec<String> {
    let list = child_kind(decl, "type_parameters").map(named_children).unwrap_or_default();
    list.into_iter().filter_map(|p| child_kind(p, "identifier")).map(|i| text_of(i, text).to_owned()).collect()
}

fn keyword<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut c = n.walk();
    n.children(&mut c).find(|x| x.kind() == kind)
}

struct Scope<'a> {
    name: &'a str,
    package: &'a str,
    types: &'a KotlinTypes,
    container: Vec<String>,
    generics: Vec<String>,
    /// The class whose body is being read.
    class_range: Option<Range<usize>>,
    /// The header of that class when its constructors are all secondary: a lookup may point at it.
    alias: Option<Range<usize>>,
}

fn declarations(node: Node, text: &str, scope: &mut Scope, out: &mut Vec<KotlinDecl>) {
    let name = scope.name;
    let decl = |scope: &Scope,
                container: &[String],
                receiver,
                constructor,
                params,
                name_at,
                owner: Node,
                (extra, inside): (Vec<String>, Option<Range<usize>>)| {
        let mut generics = scope.generics.clone();
        generics.extend(extra);
        let private = has_modifier(owner, text, "private");
        KotlinDecl {
            name: name.to_owned(),
            package: scope.package.to_owned(),
            container: container.to_vec(),
            receiver,
            constructor,
            params,
            name_at,
            private,
            visible_in: inside.filter(|_| private),
            generics,
            types: scope.types.clone(),
        }
    };
    for c in named_children(node) {
        match c.kind() {
            "function_declaration" => {
                let Some(id) = c.child_by_field_name("name").filter(|n| text_of(*n, text) == name) else { continue };
                let Some(list) = child_kind(c, "function_value_parameters") else { continue };
                let receiver = named_children(c)
                    .into_iter()
                    .take_while(|n| n.id() != id.id())
                    .find(|n| is_type(n.kind()))
                    .map(|n| text_of(n, text).to_owned());
                let more = (type_parameter_names(c, text), scope.class_range.clone());
                let at = std::iter::once(c.start_byte()..id.end_byte()).collect();
                out.push(decl(scope, &scope.container, receiver, false, parameters(list, text), at, c, more));
            }
            "secondary_constructor" if scope.container.last().is_some_and(|n| n == name) => {
                let Some(list) = child_kind(c, "function_value_parameters") else { continue };
                let outer = &scope.container[..scope.container.len() - 1];
                let mut at: Vec<_> = std::iter::once(c.start_byte()..list.start_byte()).collect();
                at.extend(scope.alias.clone());
                let more = (Vec::new(), scope.class_range.clone());
                out.push(decl(scope, outer, None, true, parameters(list, text), at, c, more));
            }
            "class_declaration" | "object_declaration" | "companion_object" => {
                let id = c.child_by_field_name("name");
                let class = id.map_or("Companion", |n| text_of(n, text));
                let own = type_parameter_names(c, text);
                let body = child_kind(c, "class_body").or_else(|| child_kind(c, "enum_class_body"));
                let secondary = body.is_some_and(|b| child_kind(b, "secondary_constructor").is_some());
                let primary = child_kind(c, "primary_constructor");
                let name_end = id.map_or(c.start_byte(), |n| n.end_byte());
                if c.kind() == "class_declaration" && class == name && (primary.is_some() || !secondary) {
                    let list = primary.and_then(|p| child_kind(p, "class_parameters"));
                    let params = list.map(|l| class_parameters(l, text)).unwrap_or_default();
                    let at = std::iter::once(c.start_byte()..list.map_or(name_end, |l| l.start_byte())).collect();
                    let owner = primary.filter(|p| has_modifier(*p, text, "private")).unwrap_or(c);
                    let inside = if owner.id() == c.id() { scope.class_range.clone() } else { Some(c.byte_range()) };
                    out.push(decl(scope, &scope.container, None, true, params, at, owner, (own.clone(), inside)));
                }
                // A companion's private members are the class's own: its range stays the class around.
                let range =
                    if c.kind() == "companion_object" { scope.class_range.clone() } else { Some(c.byte_range()) };
                let outer = (std::mem::replace(&mut scope.class_range, range), scope.alias.take());
                if primary.is_none() && secondary {
                    scope.alias = Some(c.start_byte()..name_end);
                }
                scope.container.push(class.to_owned());
                let before = scope.generics.len();
                scope.generics.extend(own);
                if let Some(body) = body {
                    declarations(body, text, scope, out);
                }
                scope.generics.truncate(before);
                scope.container.pop();
                (scope.class_range, scope.alias) = outer;
            }
            _ => {}
        }
    }
}

/// What a property declaration declares: its name and its type, written or told by its initializer.
fn property_variables(p: Node, text: &str) -> Vec<KotlinVariable> {
    let mut before = named_children(p)
        .into_iter()
        .take_while(|c| !matches!(c.kind(), "variable_declaration" | "multi_variable_declaration"));
    if before.any(|c| is_type(c.kind())) {
        return Vec::new();
    }
    if let Some(many) = child_kind(p, "multi_variable_declaration") {
        let ids = named_children(many).into_iter().filter_map(|v| child_kind(v, "identifier"));
        return ids.map(|id| KotlinVariable { name: text_of(id, text).to_owned(), type_name: None }).collect();
    }
    let Some(v) = child_kind(p, "variable_declaration") else { return Vec::new() };
    variable_of(v, text, Some(p)).into_iter().collect()
}

/// A `variable_declaration`; `property` is the declaration whose initializer may tell its type.
fn variable_of(v: Node, text: &str, property: Option<Node>) -> Option<KotlinVariable> {
    let name = text_of(child_kind(v, "identifier")?, text).to_owned();
    let written = named_children(v).into_iter().find(|n| is_type(n.kind())).map(|n| text_of(n, text).to_owned());
    let told = || {
        let p = property?;
        let init = named_children(p).into_iter().skip_while(|c| c.id() != v.id()).skip(1).find(|c| {
            !matches!(c.kind(), "type_constraints" | "line_comment" | "block_comment" | "getter" | "setter")
        })?;
        if text[v.end_byte()..init.start_byte()].trim() != "=" {
            return None;
        }
        let value = text_of(init, text);
        let ctor = init.kind() == "call_expression" && init.named_child(0).is_some_and(|f| f.kind() == "identifier");
        if ctor { kotlin_literal_type(value) } else { scalar_type(value) }
    };
    Some(KotlinVariable { name, type_name: written.or_else(told) })
}

fn typed(name: String, type_name: String) -> KotlinVariable {
    KotlinVariable { name, type_name: Some(type_name).filter(|t| !t.is_empty()) }
}

/// A binder whose type the text does not tell: it hides an outer variable of its name without being offered.
fn untyped(v: Node, text: &str) -> Option<KotlinVariable> {
    child_kind(v, "identifier").and_then(|id| untyped_name(id, text))
}

fn untyped_name(id: Node, text: &str) -> Option<KotlinVariable> {
    Some(KotlinVariable { name: text_of(id, text).to_owned(), type_name: None })
}

fn binders(list: Node, text: &str) -> Vec<KotlinVariable> {
    let mut out = Vec::new();
    for v in named_children(list) {
        match v.kind() {
            "variable_declaration" => out.extend(variable_of(v, text, None)),
            "multi_variable_declaration" => out.extend(named_children(v).into_iter().filter_map(|d| untyped(d, text))),
            _ => {}
        }
    }
    out
}

fn variables(tree: &Tree, text: &str, at: usize) -> Vec<KotlinVariable> {
    let mut out = Vec::new();
    let mut n = tree.root_node().descendant_for_byte_range(at, at);
    // Past a companion, object or nested class, the members of the classes around are not in scope.
    let mut outer_hidden = false;
    // A constructor parameter that is no property is read in initializers only, not in member functions.
    let mut in_member = false;
    while let Some(node) = n {
        match node.kind() {
            "function_declaration" | "secondary_constructor" | "anonymous_function" => {
                in_member |= node.kind() != "anonymous_function"
                    && node.parent().is_some_and(|p| matches!(p.kind(), "class_body" | "enum_class_body"));
                let list = child_kind(node, "function_value_parameters");
                out.extend(
                    list.map(|l| parameters(l, text))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|p| typed(p.name, p.type_name)),
                );
            }
            "class_declaration" => {
                let list = child_kind(node, "primary_constructor").and_then(|p| child_kind(p, "class_parameters"));
                if !outer_hidden {
                    for p in list.map(|l| class_parameters(l, text)).unwrap_or_default() {
                        let property = p.prefix.split_whitespace().any(|w| w == "val" || w == "var");
                        if property {
                            out.push(typed(p.name, p.type_name));
                        } else if !in_member {
                            out.push(KotlinVariable { name: p.name, type_name: None });
                        }
                    }
                }
                outer_hidden |= member_of_type(node) && !has_modifier(node, text, "inner");
            }
            "object_declaration" | "companion_object" => outer_hidden |= member_of_type(node),
            "object_literal" => in_member = false,
            "getter" => in_member = true,
            "setter" => {
                in_member = true;
                out.extend(child_kind(node, "identifier").and_then(|id| untyped_name(id, text)));
            }
            "lambda_literal" => {
                out.extend(child_kind(node, "lambda_parameters").map(|l| binders(l, text)).unwrap_or_default())
            }
            "for_statement" => {
                if keyword(node, ")").is_some_and(|close| close.end_byte() <= at) {
                    let heads = named_children(node).into_iter().take_while(|c| c.end_byte() <= at);
                    for h in heads.filter(|c| matches!(c.kind(), "variable_declaration" | "multi_variable_declaration"))
                    {
                        match h.kind() {
                            "variable_declaration" => out.extend(variable_of(h, text, None)),
                            _ => out.extend(named_children(h).into_iter().filter_map(|d| untyped(d, text))),
                        }
                    }
                }
            }
            "catch_block" => {
                if child_kind(node, "block").is_some_and(|b| b.start_byte() <= at) {
                    out.extend(
                        child_kind(node, "identifier")
                            .map(|id| KotlinVariable { name: text_of(id, text).to_owned(), type_name: None }),
                    );
                }
            }
            "when_expression" => {
                let subject = child_kind(node, "when_subject").filter(|s| s.end_byte() <= at);
                out.extend(subject.and_then(|s| child_kind(s, "variable_declaration")).and_then(|v| untyped(v, text)));
            }
            _ => {}
        }
        if matches!(node.kind(), "source_file" | "class_body" | "enum_class_body" | "block" | "lambda_literal") {
            let everywhere = matches!(node.kind(), "source_file" | "class_body" | "enum_class_body");
            let members = matches!(node.kind(), "class_body" | "enum_class_body");
            for p in named_children(node).into_iter().filter(|p| p.kind() == "property_declaration") {
                let inside = p.start_byte() <= at && at < p.end_byte();
                if (everywhere || p.end_byte() <= at) && !(members && outer_hidden) {
                    let found = property_variables(p, text);
                    // Its own initializer reads the property before it has a value, but the name stays taken.
                    if inside {
                        out.extend(found.into_iter().map(|v| KotlinVariable { type_name: None, ..v }));
                    } else {
                        out.extend(found);
                    }
                }
            }
        }
        n = node.parent();
    }
    out
}

/// Whether a class, object or companion is declared in a type or file, not inside a function.
fn member_of_type(node: Node) -> bool {
    node.parent().is_some_and(|p| matches!(p.kind(), "class_body" | "enum_class_body" | "source_file"))
}

/// The type a scalar literal tells, but not an expression that only starts like one (`"a".length`).
fn scalar_type(e: &str) -> Option<String> {
    let e = e.trim();
    let body = e.strip_prefix('-').unwrap_or(e);
    let literal = match body.chars().next()? {
        '"' => body.len() > 1 && body.ends_with('"') && !body[1..body.len() - 1].replace("\\\"", "").contains('"'),
        '\'' => body.len() > 1 && body.ends_with('\''),
        c => c.is_ascii_digit() || matches!(e, "true" | "false"),
    };
    literal.then(|| kotlin_literal_type(body)).flatten()
}

fn bare(name: &str) -> &str {
    name.trim_matches('`')
}

fn no_space(t: &str) -> String {
    t.split_whitespace().collect()
}

/// Whether a value of type `have` goes where `want` is declared: `T` fits `T?`. A type that names one of the type
/// `generics` fits nothing: the `T` of the call site is not the `T` of the declaration.
fn fits(have: &str, want: &str, generics: &[String]) -> bool {
    let named =
        |t: &str| t.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| generics.iter().any(|g| g == w));
    if named(want) || named(have) {
        return false;
    }
    let (have, want) = (no_space(have), no_space(want));
    have == want || want.strip_suffix('?') == Some(have.as_str())
}

/// A scalar literal for a parameter of another scalar type (an `Int` literal also fits `Long`, `Short` and `Byte`).
fn literal_clash(arg: &str, param_type: &str) -> bool {
    let Some(have) = scalar_type(arg) else { return false };
    let want = no_space(param_type);
    let want = want.trim_end_matches('?');
    let scalar = ["Boolean", "String", "Char", "Long", "Int", "Float", "Double", "Short", "Byte"].contains(&want);
    scalar && want != have && !(have == "Int" && matches!(want, "Long" | "Short" | "Byte"))
}

/// Escapes `text` for a snippet.
fn snippet_text(text: &str) -> String {
    text.replace('\\', "\\\\").replace('$', "\\$").replace('}', "\\}")
}

/// The edit that adds the named arguments `call` lacks for `params`: the range to replace and the snippet to put
/// there. `None` when nothing is missing; `Err` when the call does not fit the signature. A missing argument takes
/// the variable of its name when exactly one is visible and its type fits, else a tab stop.
pub fn kotlin_fill_arguments(
    text: &str,
    call: &KotlinCall,
    decl: &KotlinDecl,
    include_defaults: bool,
    variables: &[KotlinVariable],
    types: &KotlinTypes,
) -> Result<Option<(Range<usize>, String)>, String> {
    let params = &decl.params[..];
    let mut given = vec![false; params.len()];
    let mut position = 0;
    for arg in &call.args {
        let i = match &arg.name {
            Some(n) => {
                let i = params
                    .iter()
                    .position(|p| bare(&p.name) == bare(n))
                    .ok_or_else(|| format!("`{n}` is not a parameter"))?;
                if i == position {
                    position += 1;
                }
                i
            }
            None => {
                let i = position;
                let p = params.get(i).ok_or("the call passes more arguments than there are parameters")?;
                position += usize::from(!p.is_vararg());
                i
            }
        };
        if given[i] && !params[i].is_vararg() {
            return Err(format!("`{}` is passed twice", params[i].name));
        }
        if literal_clash(&arg.text, &params[i].type_name) {
            return Err(format!("`{}` does not fit `{}: {}`", arg.text.trim(), params[i].name, params[i].type_name));
        }
        given[i] = true;
    }
    if call.lambda.is_some() {
        let last = params.len().checked_sub(1).filter(|l| params[*l].is_function() && !given[*l]);
        given[last.ok_or("the trailing lambda fits no parameter")?] = true;
    }
    let mut items = Vec::new();
    let mut stops = 0;
    for (p, _) in
        params.iter().zip(&given).filter(|(p, g)| !**g && !p.is_vararg() && (include_defaults || p.default.is_none()))
    {
        let same: Vec<_> = variables.iter().filter(|v| bare(&v.name) == bare(&p.name)).collect();
        let value = match same.as_slice() {
            [v] if v
                .type_name
                .as_deref()
                .is_some_and(|t| fits(t, &p.type_name, &decl.generics) && types.same_as(&decl.types, &p.type_name)) =>
            {
                snippet_text(&v.name)
            }
            _ => {
                stops += 1;
                format!("${{{stops}:TODO()}}")
            }
        };
        items.push(format!("{} = {value}", snippet_text(&p.name)));
    }
    if items.is_empty() {
        return Ok(None);
    }
    let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |i| i + 1);
    let own_line = |a: &&Range<usize>| text[line_start(a.start)..a.start].trim().is_empty();
    let Some(parens) = &call.args_range else {
        let at = call.lambda.as_ref().map_or(call.callee.end, |l| text[..l.start].trim_end().len());
        return Ok(Some((at..at, format!("({})", items.join(", ")))));
    };
    let close = parens.end - 1;
    let Some(last) = call.arg_ranges.last() else {
        return Ok(Some((parens.start + 1..parens.start + 1, items.join(", "))));
    };
    let rest = &text[last.end..close];
    let comma = rest.trim_start().starts_with(',').then(|| last.end + rest.find(',').unwrap_or(0) + 1);
    let Some(on_line) = call.arg_ranges.iter().rev().find(own_line) else {
        return Ok(Some(match comma {
            Some(c) => (c..c, format!(" {},", items.join(", "))),
            None => (last.end..last.end, format!(", {}", items.join(", "))),
        }));
    };
    let indent = &text[line_start(on_line.start)..on_line.start];
    // The new arguments go on the line after the last one, past a comment that ends its line.
    let from = comma.unwrap_or(last.end);
    let tail = text[from..close].lines().next().unwrap_or("").trim_end();
    let note = tail.trim_start();
    let comment = note.starts_with("//") || (note.starts_with("/*") && note.ends_with("*/"));
    let to = from + if note.is_empty() || comment { tail.len() } else { 0 };
    let joined = items.join(&format!(",\n{indent}"));
    Ok(Some(match comma {
        Some(_) => (to..to, format!("\n{indent}{joined},")),
        None => (last.end..to, format!(",{}\n{indent}{joined}", snippet_text(&text[last.end..to]))),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lang() -> LanguageId {
        LanguageId::new("kotlin")
    }

    fn apply(text: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
        edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        let mut out = text.to_owned();
        for (r, t) in edits {
            out.replace_range(r, &t);
        }
        out
    }

    const SHOP: &str = "class Shop {
    fun price(item: Item, qty: Int = 1, note: String): Int {
        val total = item.price * qty
        return total + note.length
    }
}

fun main() {
    val s = Shop()
    s.price(Item(), 2, \"a\")
    s.price(item = Item(), note = \"b\")
    s.price(Item(), note = \"c\")
}
";

    fn params(spec: &[(&str, &str, Option<usize>, &str)]) -> Vec<NewParam> {
        spec.iter()
            .map(|(n, t, o, d)| NewParam {
                name: (*n).into(),
                type_name: (*t).into(),
                original: *o,
                default: Some((*d).to_owned()).filter(|d| !d.is_empty()),
            })
            .collect()
    }

    fn calls(
        text: &str,
        name: &str,
        new_name: Option<&str>,
        f: &KotlinFunction,
        new: &[NewParam],
    ) -> Result<String, String> {
        let s = Syntax::new();
        let mut edits = Vec::new();
        for (at, _) in text.match_indices(&format!("{name}(")).chain(text.match_indices(&format!("{name} {{"))) {
            let Some(call) = s.kotlin_call_at(&lang(), text, at) else { continue };
            edits.extend(kotlin_call_edits(text, &call, new_name, &f.params, new)?);
        }
        Ok(apply(text, edits))
    }

    #[test]
    fn reads_a_functions_signature() {
        let s = Syntax::new();
        let f = s.kotlin_function_at(&lang(), SHOP, SHOP.find("price").unwrap()).unwrap();
        assert_eq!(f.name, "price");
        assert_eq!(f.return_type.as_deref(), Some("Int"));
        let names: Vec<_> =
            f.params.iter().map(|p| (p.name.as_str(), p.type_name.as_str(), p.default.as_deref())).collect();
        assert_eq!(names, [("item", "Item", None), ("qty", "Int", Some("1")), ("note", "String", None)]);
        assert!(!f.inherited);
        let vararg = "fun f(vararg tags: String, block: (Int) -> Unit) {}";
        let f = s.kotlin_function_at(&lang(), vararg, 2).unwrap();
        assert_eq!(f.params[0].prefix, "vararg ");
        assert!(f.params[1].is_function() && f.params[0].is_vararg());
    }

    #[test]
    fn reordering_parameters_updates_the_declaration_and_every_call() {
        let s = Syntax::new();
        let at = SHOP.find("price").unwrap();
        let f = s.kotlin_function_at(&lang(), SHOP, at).unwrap();
        let new =
            params(&[("note", "String", Some(2), ""), ("item", "Item", Some(0), ""), ("qty", "Int", Some(1), "1")]);
        let decl = s.kotlin_change_declaration(&lang(), SHOP, at, "price", "Int", &new).unwrap();
        let text = apply(SHOP, decl);
        assert!(text.contains("fun price(note: String, item: Item, qty: Int = 1): Int {"), "{text}");
        let text = calls(&text, "price", None, &f, &new).unwrap();
        assert!(text.contains("s.price(\"a\", Item(), 2)"), "{text}");
        assert!(text.contains("s.price(note = \"b\", item = Item())"), "{text}");
        assert!(text.contains("s.price(note = \"c\", item = Item())"), "{text}");
    }

    #[test]
    fn positional_arguments_after_an_in_order_named_argument_survive_reordering() {
        let s = Syntax::new();
        let f = s.kotlin_function_at(&lang(), SHOP, SHOP.find("price").unwrap()).unwrap();
        let new =
            params(&[("note", "String", Some(2), ""), ("item", "Item", Some(0), ""), ("qty", "Int", Some(1), "1")]);
        let caller = "fun main() { Shop().price(item = Item(), 2, \"paid\") }";
        let text = calls(caller, "price", None, &f, &new).unwrap();
        assert_eq!(text, "fun main() { Shop().price(\"paid\", item = Item(), qty = 2) }");
    }

    #[test]
    fn renames_add_and_remove_parameters() {
        let s = Syntax::new();
        let at = SHOP.find("price").unwrap();
        let f = s.kotlin_function_at(&lang(), SHOP, at).unwrap();
        let new = params(&[
            ("product", "Item", Some(0), ""),
            ("count", "Int", Some(1), "1"),
            ("rush", "Boolean", None, "false"),
        ]);
        let decl = s.kotlin_change_declaration(&lang(), SHOP, at, "cost", "Long", &new).unwrap();
        let text = apply(SHOP, decl);
        assert!(text.contains("fun cost(product: Item, count: Int = 1, rush: Boolean = false): Long {"), "{text}");
        assert!(text.contains("val total = product.price * count"), "the body uses the new names: {text}");
        assert!(text.contains("return total + note.length"), "a removed parameter's uses stay: {text}");
        let text = calls(&text, "price", Some("cost"), &f, &new).unwrap();
        assert!(text.contains("s.cost(Item(), 2)"), "{text}");
        assert!(text.contains("s.cost(product = Item())"), "{text}");
        assert!(text.contains("s.cost(Item())"), "{text}");
    }

    #[test]
    fn trailing_lambdas_and_varargs_survive() {
        let src = "fun run(tag: String, vararg ids: Int, block: () -> Unit) {}\nfun main() {\n    run(\"a\", 1, 2) { println() }\n}\n";
        let s = Syntax::new();
        let f = s.kotlin_function_at(&lang(), src, 4).unwrap();
        let swap = params(&[
            ("tag", "String", Some(0), ""),
            ("block", "() -> Unit", Some(2), ""),
            ("ids", "Int", Some(1), ""),
        ]);
        let text = calls(src, "run", None, &f, &swap).unwrap();
        assert!(text.contains("run(\"a\", { println() }, 1, 2)"), "{text}");
        let src2 = "fun put(a: Int = 0, vararg ids: Int) {}\nfun main() {\n    put(ids = *intArrayOf(1))\n    put(1, 2, 3)\n}\n";
        let put = s.kotlin_function_at(&lang(), src2, 4).unwrap();
        let named = params(&[("first", "Int", None, "7"), ("a", "Int", Some(0), "0"), ("ids", "Int", Some(1), "")]);
        let text = calls(src2, "put", None, &put, &named).unwrap();
        assert!(text.contains("put(ids = *intArrayOf(1))"), "{text}");
        assert!(
            text.contains("put(a = 1, ids = *intArrayOf(2, 3))"),
            "after a new parameter left to its default: {text}"
        );
        let dropped = params(&[("ids", "Int", Some(1), "")]);
        let text = calls(src2, "put", None, &put, &dropped).unwrap();
        assert!(text.contains("put(2, 3)"), "the argument of a removed parameter goes: {text}");
        let keep = params(&[
            ("ids", "Int", Some(1), ""),
            ("tag", "String", Some(0), ""),
            ("block", "() -> Unit", Some(2), ""),
        ]);
        let text = calls(src, "run", None, &f, &keep).unwrap();
        assert!(text.contains("run(1, 2, \"a\") { println() }"), "{text}");
        let decl = s.kotlin_change_declaration(&lang(), src, 4, "run", "", &keep).unwrap();
        assert!(apply(src, decl).starts_with("fun run(vararg ids: Int, tag: String, block: () -> Unit) {}"));
    }

    #[test]
    fn a_call_without_a_required_argument_is_refused() {
        let src = "fun f(a: Int, b: Int) {}\nfun g() { f(b = 1) }\n";
        let s = Syntax::new();
        let f = s.kotlin_function_at(&lang(), src, 4).unwrap();
        let new = params(&[("b", "Int", Some(1), ""), ("a", "Int", Some(0), "")]);
        assert!(calls(src, "f", None, &f, &new).unwrap_err().contains("does not pass `a`"));
        let new = params(&[("a", "Int", Some(0), ""), ("c", "Int", None, "")]);
        let decl = s.kotlin_change_declaration(&lang(), src, 4, "f", "", &new).unwrap();
        assert_eq!(apply(src, decl).lines().next(), Some("fun f(a: Int, c: Int) {}"));
    }

    #[test]
    fn multi_line_parameter_lists_keep_their_layout() {
        let src = "fun f(\n    a: Int,\n    b: String,\n) {}\n";
        let s = Syntax::new();
        let new = params(&[("b", "String", Some(1), ""), ("a", "Int", Some(0), "")]);
        let decl = s.kotlin_change_declaration(&lang(), src, 4, "f", "", &new).unwrap();
        assert_eq!(apply(src, decl), "fun f(\n    b: String,\n    a: Int,\n) {}\n");
    }

    const API: &str = "package com.example.shop

import java.math.BigDecimal
import kotlin.random.Random

class Shop(val name: String, private val key: Int) : Base() {
    val tax: Int = 3
    var count = 0
    private val secret = 1
    fun price(item: Item, qty: Int = 1): BigDecimal = item.cost(qty)
    suspend fun load(id: Long) { }
    fun guess() = compute()
    override fun toString() = name
}
";

    #[test]
    fn extract_interface_lists_public_members_and_moves_defaults_to_the_interface() {
        let s = Syntax::new();
        let class = s.kotlin_class_at(&lang(), API, API.find("fun load").unwrap()).unwrap();
        assert_eq!(class.name, "Shop");
        let names: Vec<_> =
            class.members.iter().filter(|m| !m.private).map(|m| (m.name.as_str(), m.missing_type)).collect();
        assert_eq!(
            names,
            [("name", false), ("tax", false), ("count", false), ("price", false), ("load", false), ("guess", true)]
        );
        let private: Vec<_> = class.members.iter().filter(|m| m.private).map(|m| m.name.as_str()).collect();
        assert_eq!(private, ["key", "secret"]);
        let chosen = [0, 2, 5, 6];
        let (edits, file) = kotlin_extract_interface(API, &class, "ShopApi", &chosen).unwrap();
        assert_eq!(
            file,
            "package com.example.shop\n\nimport java.math.BigDecimal\n\ninterface ShopApi {\n    val name: String\n    val tax: Int\n    fun price(item: Item, qty: Int = 1): BigDecimal\n    suspend fun load(id: Long)\n}\n"
        );
        let text = apply(API, edits);
        assert!(
            text.contains("class Shop(override val name: String, private val key: Int) : Base(), ShopApi {"),
            "{text}"
        );
        assert!(text.contains("    override val tax: Int = 3"), "{text}");
        assert!(text.contains("    override fun price(item: Item, qty: Int): BigDecimal"), "{text}");
        assert!(text.contains("    override suspend fun load(id: Long)"), "{text}");
        assert!(kotlin_extract_interface(API, &class, "ShopApi", &[7]).unwrap_err().contains("`guess`"));
        assert!(kotlin_extract_interface(API, &class, "ShopApi", &[4]).unwrap_err().contains("`secret` is not public"));
    }

    #[test]
    fn a_class_without_supertypes_gets_one() {
        let src = "class Cart {\n    fun total(): Int = 0\n}\n";
        let s = Syntax::new();
        let class = s.kotlin_class_at(&lang(), src, 15).unwrap();
        let (edits, file) = kotlin_extract_interface(src, &class, "Totals", &[0]).unwrap();
        assert_eq!(apply(src, edits), "class Cart : Totals {\n    override fun total(): Int = 0\n}\n");
        assert_eq!(file, "interface Totals {\n    fun total(): Int\n}\n");
    }

    const CART: &str = "package com.example.shop

import java.math.BigDecimal
import kotlin.random.Random

class Cart(val owner: String, private val discount: Int) {
    val currency = \"EUR\"

    /** The price of [qty] items. */
    fun price(unit: BigDecimal, qty: Int): BigDecimal = unit * qty.toBigDecimal()

    fun label(): String = \"$owner's cart\"

    fun total(): Int = 100 - discount
}
";

    #[test]
    fn extract_superclass_moves_the_members_and_declares_constructor_properties_abstract() {
        let s = Syntax::new();
        let class = s.kotlin_class_at(&lang(), CART, CART.find("fun label").unwrap()).unwrap();
        let names: Vec<_> = class.members.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["owner", "discount", "currency", "price", "label", "total"]);
        assert!(class.members[1].private && class.members[1].constructor && class.others.is_empty());
        let (edits, file) = kotlin_extract_superclass(CART, &class, "AbstractCart", &[0, 2, 3, 4]).unwrap();
        assert_eq!(
            file,
            "package com.example.shop\n\nimport java.math.BigDecimal\n\nabstract class AbstractCart {\n    abstract val owner: String\n\n    val currency = \"EUR\"\n\n    /** The price of [qty] items. */\n    fun price(unit: BigDecimal, qty: Int): BigDecimal = unit * qty.toBigDecimal()\n\n    fun label(): String = \"$owner's cart\"\n}\n"
        );
        assert_eq!(
            apply(CART, edits),
            CART.replace(
                "class Cart(val owner: String, private val discount: Int) {\n    val currency = \"EUR\"\n\n    /** The price of [qty] items. */\n    fun price(unit: BigDecimal, qty: Int): BigDecimal = unit * qty.toBigDecimal()\n\n    fun label(): String = \"$owner's cart\"\n\n",
                "class Cart(override val owner: String, private val discount: Int) : AbstractCart() {\n",
            )
        );
        let refused = kotlin_extract_superclass(CART, &class, "AbstractCart", &[5]).unwrap_err();
        assert!(refused.contains("`total` uses `discount`"), "{refused}");
        let refused = kotlin_extract_superclass(CART, &class, "AbstractCart", &[4]).unwrap_err();
        assert!(refused.contains("`label` uses `owner`"), "{refused}");
        let refused = kotlin_extract_superclass(CART, &class, "AbstractCart", &[1]).unwrap_err();
        assert!(refused.contains("`discount` is a private constructor property"), "{refused}");
    }

    #[test]
    fn a_moved_private_member_the_class_still_uses_becomes_protected() {
        let src = "class Shelf {\n    private val books = mutableListOf<String>()\n    private val tags = mutableListOf<String>()\n\n    fun add(b: String) {\n        books += b\n    }\n\n    fun count() = books.size\n}\n";
        let s = Syntax::new();
        let class = s.kotlin_class_at(&lang(), src, src.find("fun add").unwrap()).unwrap();
        let (edits, file) = kotlin_extract_superclass(src, &class, "Base", &[0, 1, 2]).unwrap();
        assert_eq!(
            file,
            "open class Base {\n    protected val books = mutableListOf<String>()\n\n    private val tags = mutableListOf<String>()\n\n    fun add(b: String) {\n        books += b\n    }\n}\n"
        );
        assert_eq!(apply(src, edits), "class Shelf : Base() {\n    fun count() = books.size\n}\n");
    }

    #[test]
    fn extract_superclass_keeps_the_old_superclass_above_the_new_one() {
        let src = "class Shop : Base(), Runnable {\n    fun open() {}\n\n    fun close() {}\n\n    override fun run() {}\n}\n";
        let s = Syntax::new();
        let class = s.kotlin_class_at(&lang(), src, src.find("fun close").unwrap()).unwrap();
        assert_eq!(class.superclass.as_ref().map(|(_, t)| t.as_str()), Some("Base()"));
        let (edits, file) = kotlin_extract_superclass(src, &class, "Store", &[1]).unwrap();
        assert_eq!(file, "open class Store : Base() {\n    fun close() {}\n}\n");
        assert_eq!(
            apply(src, edits),
            "class Shop : Store(), Runnable {\n    fun open() {}\n\n    override fun run() {}\n}\n"
        );
        let with_args = src.replace("Base()", "Base(1)");
        let class = s.kotlin_class_at(&lang(), &with_args, with_args.find("fun close").unwrap()).unwrap();
        assert!(kotlin_extract_superclass(&with_args, &class, "Store", &[1]).unwrap_err().contains("Base(1)"));
    }

    fn superclass_of(src: &str, at: &str, name: &str, chosen: &[usize]) -> Result<(KotlinEdits, String), String> {
        let class = Syntax::new().kotlin_class_at(&lang(), src, src.find(at).unwrap()).unwrap();
        kotlin_extract_superclass(src, &class, name, chosen)
    }

    #[test]
    fn extract_superclass_sees_init_companion_and_nested_declarations() {
        let src = "class A {\n    companion object {\n        const val LIMIT = 3\n    }\n\n    private val seed = 1\n\n    init {\n        println(seed)\n    }\n\n    fun cap() = LIMIT\n}\n";
        let refused = superclass_of(src, "fun cap", "B", &[1]).unwrap_err();
        assert!(refused.contains("`cap` uses `LIMIT`"), "{refused}");
        let (edits, file) = superclass_of(src, "fun cap", "B", &[0]).unwrap();
        assert!(file.contains("protected val seed = 1"), "{file}");
        assert!(apply(src, edits).contains("init {"));
        let nested = "class A {\n    class Key\n\n    fun key() = Key()\n}\n";
        assert!(superclass_of(nested, "fun key", "B", &[0]).unwrap_err().contains("`Key`"));
    }

    #[test]
    fn extract_superclass_refuses_classes_it_cannot_extend() {
        let generic = "class Repo<T>(val items: List<T>) {\n    fun size() = 1\n}\n";
        assert!(superclass_of(generic, "fun size", "B", &[1]).unwrap_err().contains("type parameters"));
        let enumeration = "enum class Mode(val n: Int) {\n    A(1)\n}\n";
        let refused = superclass_of(enumeration, "enum class", "B", &[0]).unwrap_err();
        assert!(refused.contains("not a plain class"), "{refused}");
    }

    #[test]
    fn extract_superclass_of_an_abstract_member_is_abstract_and_keeps_the_old_import() {
        let src = "import a.Base\n\nabstract class A : Base() {\n    abstract fun run()\n}\n";
        let (_, file) = superclass_of(src, "abstract fun", "B", &[0]).unwrap();
        assert_eq!(file, "import a.Base\n\nabstract class B : Base() {\n    abstract fun run()\n}\n");
    }

    #[test]
    fn a_volatile_private_member_becomes_protected() {
        let src = "class A {\n    @Volatile private var n = 0\n\n    fun bump() {\n        n++\n    }\n\n    fun read() = n\n}\n";
        let (_, file) = superclass_of(src, "fun bump", "B", &[0, 1]).unwrap();
        assert!(file.contains("@Volatile protected var n = 0"), "{file}");
    }

    #[test]
    fn an_override_constructor_property_is_not_a_member() {
        let src = "class A(override val id: Int) : Base() {\n    fun a() = id\n}\n";
        let class = Syntax::new().kotlin_class_at(&lang(), src, src.find("fun a").unwrap()).unwrap();
        assert_eq!(class.members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["a"]);
        assert!(superclass_of(src, "fun a", "B", &[0]).unwrap_err().contains("`a` uses `id`"));
    }

    const BILL: &str = "class Bill(val rate: Int) {
    fun total(amount: Int, block: (Int) -> Unit): Int {
        val fee = 25
        block(amount * 3 + fee)
        return amount * 3
    }
}
";

    #[test]
    fn introduce_parameter_adds_a_defaulted_parameter_before_a_trailing_lambda() {
        let s = Syntax::new();
        let at = BILL.rfind("amount * 3").unwrap();
        let found = s.kotlin_introduce_at(&lang(), BILL, at..at + "amount * 3".len()).unwrap();
        assert_eq!(found.expression, "amount * 3");
        assert_eq!(found.params, ["amount"]);
        let edits = kotlin_introduce_parameter(BILL, &found, "base", "Int").unwrap();
        let text = apply(BILL, edits);
        assert!(text.contains("fun total(amount: Int, base: Int = amount * 3, block: (Int) -> Unit): Int {"), "{text}");
        assert!(text.contains("        return base\n"), "{text}");

        let at = BILL.find("amount * 3 + fee").unwrap();
        let found = s.kotlin_introduce_at(&lang(), BILL, at..at + "amount * 3 + fee".len()).unwrap();
        assert_eq!(found.locals, ["fee"]);
        assert!(kotlin_introduce_parameter(BILL, &found, "x", "Int").unwrap_err().contains("`fee`"));
    }

    #[test]
    fn introduce_property_moves_a_constant_expression_into_the_class() {
        let s = Syntax::new();
        let at = BILL.find("25").unwrap();
        let found = s.kotlin_introduce_at(&lang(), BILL, at..at + 2).unwrap();
        assert_eq!(found.type_name.as_deref(), Some("Int"));
        let text = apply(BILL, kotlin_introduce_property(BILL, &found, "baseFee", "").unwrap());
        assert!(
            text.starts_with("class Bill(val rate: Int) {\n    private val baseFee = 25\n    fun total("),
            "{text}"
        );
        assert!(text.contains("val fee = baseFee"), "{text}");
        let at = BILL.rfind("amount * 3").unwrap();
        let found = s.kotlin_introduce_at(&lang(), BILL, at..at + "amount * 3".len()).unwrap();
        assert!(kotlin_introduce_property(BILL, &found, "x", "").unwrap_err().contains("`amount`"));
    }

    #[test]
    fn a_string_template_reads_the_names_it_interpolates() {
        let s = Syntax::new();
        let text = "class L {\n    fun lend(isbn: String): String {\n        return \"unknown ISBN $isbn ${isbn.length}\"\n    }\n}\n";
        let at = text.find('"').unwrap();
        let end = text.rfind('"').unwrap() + 1;
        let found = s.kotlin_introduce_at(&lang(), text, at..end).unwrap();
        assert_eq!(found.params, ["isbn"]);
        let text = "class Library(private val loanDays: Long = 14) {\n    fun lend(member: String, isbn: String, on: LocalDate = LocalDate.now(), days: Long = loanDays): LoanResult {\n        val book = books[isbn] ?: return LoanResult.Unavailable(\"unknown ISBN $isbn\")\n        return LoanResult.Ok(book)\n    }\n}\n";
        let at = text.find("\"unknown").unwrap();
        let end = at + "\"unknown ISBN $isbn\"".len();
        let found = s.kotlin_introduce_at(&lang(), text, at..end).unwrap();
        assert_eq!(found.params, ["isbn"]);
        assert_eq!(template_names("a $x \\$y ${z.length} $"), ["x", "z"]);
    }

    #[test]
    fn literal_types() {
        let t = |e: &str| kotlin_literal_type(e);
        assert_eq!(t("3").as_deref(), Some("Int"));
        assert_eq!(t("3L").as_deref(), Some("Long"));
        assert_eq!(t("1.5").as_deref(), Some("Double"));
        assert_eq!(t("\"x\"").as_deref(), Some("String"));
        assert_eq!(t("Item(1)").as_deref(), Some("Item"));
        assert_eq!(t("a.b.Item()").as_deref(), Some("Item"));
        assert_eq!(t("compute()"), None);
    }

    /// Fills the call at `|` against the first declaration of `name` in the text; the snippet stands in the result.
    fn fill(src: &str, name: &str, defaults: bool) -> Result<Option<String>, String> {
        let s = Syntax::new();
        let at = src.find('|').unwrap();
        let text = src.replacen('|', "", 1);
        let call = s.kotlin_call_around(&lang(), &text, at).expect("a call");
        let decls = s.kotlin_declarations(&lang(), &text, name);
        let vars = s.kotlin_variables_at(&lang(), &text, call.callee.start);
        let types = s.kotlin_types(&lang(), &text);
        Ok(kotlin_fill_arguments(&text, &call, &decls[0], defaults, &vars, &types)?.map(|(r, snippet)| {
            let mut out = text.clone();
            out.replace_range(r, &snippet);
            out
        }))
    }

    fn filled(src: &str, name: &str) -> String {
        fill(src, name, false).unwrap().expect("something to fill")
    }

    #[test]
    fn fills_a_constructor_and_a_function() {
        let ctor = "class Item(val name: String, val qty: Int = 1)\nfun f() = Item(|)\n";
        assert_eq!(
            filled(ctor, "Item"),
            "class Item(val name: String, val qty: Int = 1)\nfun f() = Item(name = ${1:TODO()})\n"
        );
        let top = "fun order(id: Int, note: String, tags: List<String>) {}\nfun f() = order(7|)\n";
        assert!(filled(top, "order").ends_with("order(7, note = ${1:TODO()}, tags = ${2:TODO()})\n"));
    }

    #[test]
    fn keeps_what_the_call_has_and_follows_a_trailing_lambda() {
        let src = "fun on(a: Int, name: String, block: () -> Unit) {}\nfun f() { on(name = \"x\"|) { println() } }\n";
        assert!(filled(src, "on").contains("on(name = \"x\", a = ${1:TODO()}) { println() }"));
        let bare = "fun on(a: Int, block: () -> Unit) {}\nfun f() { on| { println() } }\n";
        assert!(filled(bare, "on").contains("on(a = ${1:TODO()}) { println() }"));
        let both = "fun on(a: Int, b: Int, block: () -> Unit) {}\nfun f() { on(1|) {} }\n";
        assert!(filled(both, "on").contains("on(1, b = ${1:TODO()}) {}"));
    }

    #[test]
    fn omits_defaults_unless_asked() {
        let src = "fun g(a: Int, b: Int = 2, vararg rest: String) {}\nfun f() = g(|)\n";
        assert!(filled(src, "g").ends_with("g(a = ${1:TODO()})\n"));
        let all = fill(src, "g", true).unwrap().unwrap();
        assert!(all.ends_with("g(a = ${1:TODO()}, b = ${2:TODO()})\n"), "{all}");
        let none = "fun g(a: Int, b: Int = 2) {}\nfun f() = g(1|)\n";
        assert_eq!(fill(none, "g", false), Ok(None));
    }

    #[test]
    fn lays_out_a_list_over_several_lines_and_keeps_comments() {
        let comma = "fun g(a: Int, b: Int, c: Int) {}\nfun f() = g(\n    a = 1, // first\n    |\n)\n";
        assert!(
            filled(comma, "g").contains("g(\n    a = 1, // first\n    b = ${1:TODO()},\n    c = ${2:TODO()},\n    \n)"),
            "{}",
            filled(comma, "g")
        );
        let none = "fun g(a: Int, b: Int) {}\nfun f() = g(\n    a = 1 // first\n|)\n";
        assert!(filled(none, "g").contains("g(\n    a = 1, // first\n    b = ${1:TODO()}\n)"), "{}", filled(none, "g"));
        let single = "fun g(a: Int, b: Int) {}\nfun f() = g(1 /* one */|)\n";
        assert!(filled(single, "g").contains("g(1, b = ${1:TODO()} /* one */)"));
        let trailing = "fun g(a: Int, b: Int) {}\nfun f() = g(1,|)\n";
        assert!(filled(trailing, "g").contains("g(1, b = ${1:TODO()},)"));
    }

    #[test]
    fn takes_a_visible_variable_only_when_it_is_the_one() {
        let src = "val b: Int = 5\nfun g(a: String, b: Int, c: Int?) {}\nfun f(a: String, c: Int) { g(|) }\n";
        assert!(filled(src, "g").contains("g(a = a, b = b, c = c)"), "{}", filled(src, "g"));
        let wrong = "fun g(a: String) {}\nfun f(a: Int) { g(|) }\n";
        assert!(filled(wrong, "g").contains("g(a = ${1:TODO()})"));
        let shadowed = "val a = \"x\"\nfun g(a: String) {}\nfun f() { val a = \"y\"; g(|) }\n";
        assert!(filled(shadowed, "g").contains("g(a = ${1:TODO()})"));
        let unknown = "fun g(a: String) {}\nfun f() { val a = compute(); g(|) }\n";
        assert!(filled(unknown, "g").contains("g(a = ${1:TODO()})"));
        let local = "fun g(a: String) {}\nfun f() { val a = \"y\"\n g(|) }\n";
        assert!(filled(local, "g").contains("g(a = a)"));
        let later = "fun g(a: String) {}\nfun f() { g(|)\n val a = \"y\" }\n";
        assert!(filled(later, "g").contains("g(a = ${1:TODO()})"));
        let lambda = "fun g(a: String) {}\nfun f() { run { a: String -> g(|) } }\n";
        assert!(filled(lambda, "g").contains("g(a = a)"));
        let property = "class K(val a: String) { val n = 1\n fun h() { g(|) } }\nfun g(a: String, n: Int) {}\n";
        assert!(filled(property, "g").contains("g(a = a, n = n)"));
    }

    #[test]
    fn refuses_a_call_the_signature_does_not_fit() {
        let src = "fun g(a: Int, b: String) {}\n";
        assert!(fill(&format!("{src}fun f() = g(1, \"x\", 3|)\n"), "g", false).is_err());
        assert!(fill(&format!("{src}fun f() = g(c = 1|)\n"), "g", false).is_err());
        assert!(fill(&format!("{src}fun f() = g(\"x\"|)\n"), "g", false).is_err());
        assert!(fill(&format!("{src}fun f() = g(1.5|)\n"), "g", false).is_err());
        assert!(fill(&format!("{src}fun f() = g(1, a = 2|)\n"), "g", false).is_err());
        assert!(fill(&format!("{src}fun f() = g(1|) {{ }}\n"), "g", false).is_err());
        assert_eq!(fill(&format!("{src}fun f() = g(-1, b = \"s\"|)\n"), "g", false), Ok(None));
        assert!(fill("fun h(a: Long) {}\nfun f() = h(1|)\n", "h", false).is_ok());
        assert!(fill("fun h(a: Any?, b: Int) {}\nfun f() = h(\"s\"|)\n", "h", false).unwrap().is_some());
    }

    #[test]
    fn a_vararg_takes_the_rest_and_a_second_run_adds_nothing() {
        let src = "fun g(a: Int, vararg tags: String, b: Int) {}\nfun f() = g(1, \"x\", \"y\"|)\n";
        let first = filled(src, "g");
        assert!(first.ends_with("g(1, \"x\", \"y\", b = ${1:TODO()})\n"), "{first}");
        let again = first.replace("${1:TODO()}", "0").replace("g(1,", "g(|1,");
        assert_eq!(fill(&again, "g", false), Ok(None));
    }

    #[test]
    fn reads_generics_and_function_types() {
        let src = "fun <T> g(map: Map<String, List<Int>>, pick: (Int, String) -> T, items: Array<out T>?, n: Int = 1) {}\nfun f() = g(|)\n";
        assert!(filled(src, "g").ends_with("g(map = ${1:TODO()}, pick = ${2:TODO()}, items = ${3:TODO()})\n"));
        let lambda = "fun <T> g(map: Map<String, Int>, pick: (Int) -> T) {}\nfun f() = g(|) { it }\n";
        assert!(filled(lambda, "g").contains("g(map = ${1:TODO()}) { it }"));
    }

    #[test]
    fn finds_the_call_around_the_caret_and_the_declarations() {
        let s = Syntax::new();
        let text = "package a.b\nclass K { constructor(x: Int) : this() ; fun k(a: Int) = outer(inner(1), 2) }\nfun String.ext(a: Int) {}\nclass K()\n";
        let at = |needle: &str, d: usize| text.find(needle).unwrap() + d;
        let call = |p| s.kotlin_call_around(&lang(), text, p).map(|c| text[c.callee].to_owned());
        assert_eq!(call(at("outer", 2)).as_deref(), Some("outer"));
        assert_eq!(call(at("inner", 0)).as_deref(), Some("inner"));
        assert_eq!(call(at("1)", 0)).as_deref(), Some("inner"));
        assert_eq!(call(at(", 2", 2)).as_deref(), Some("outer"));
        assert_eq!(call(at("fun k", 0)), None);
        let k = s.kotlin_declarations(&lang(), text, "K");
        assert_eq!(k.len(), 2, "a class with a secondary constructor has no implicit one");
        assert!(k.iter().all(|d| d.constructor && d.package == "a.b" && d.container.is_empty()));
        assert_eq!(k.iter().filter(|d| d.params.len() == 1).count(), 1);
        let ext = s.kotlin_declarations(&lang(), text, "ext");
        assert_eq!(ext[0].receiver.as_deref(), Some("String"));
    }

    #[test]
    fn the_members_of_the_classes_around_are_visible_only_where_they_are_in_scope() {
        let head = "class User(val name: String, val age: Int) {\n";
        let member = format!("{head} fun copy() = User(|)\n}}\n");
        assert!(filled(&member, "User").contains("User(name = name, age = age)"));
        let companion = format!("{head} companion object {{ fun create() = User(|) }}\n}}\n");
        assert!(filled(&companion, "User").contains("User(name = ${1:TODO()}, age = ${2:TODO()})"));
        let nested = "fun g(size: Int) {}\nclass A { val size = 1\n class B { fun f() = g(|) } }\n";
        assert!(filled(nested, "g").contains("g(size = ${1:TODO()})"));
        let inner =
            "fun g(size: Int) {}\nclass A {\n    inner class B {\n        fun f() = g(|)\n    }\n    val size = 1\n}\n";
        assert!(filled(inner, "g").contains("g(size = size)"));
        let local = "fun g(size: Int) {}\nclass A {\n    val size = 1\n    fun h() {\n        class L {\n            fun f() = g(|)\n        }\n    }\n}\n";
        assert!(filled(local, "g").contains("g(size = size)"));
    }

    #[test]
    fn a_class_with_only_secondary_constructors_fills_the_one_the_server_chose() {
        let src = "class V { constructor(ctx: Int, id: Int) }\nfun f() = V(|)\n";
        assert!(filled(src, "V").contains("V(ctx = ${1:TODO()}, id = ${2:TODO()})"));
        let s = Syntax::new();
        assert_eq!(s.kotlin_declarations(&lang(), "class W\nclass X()\n", "W").len(), 1);
        let text = "class V { private constructor(a: Int); constructor() }\n";
        let all = s.kotlin_declarations(&lang(), text, "V");
        assert_eq!(
            all.iter().map(|d| (d.private, &text[d.name_at[0].clone()])).collect::<Vec<_>>(),
            [(true, "private constructor"), (false, "constructor")]
        );
        assert!(all.iter().all(|d| hit(d, text.find("V").unwrap())), "a lookup of the class finds its constructors");
    }

    #[test]
    fn a_comment_with_dollars_is_kept_as_written() {
        let src = "fun g(a: Int, b: Int) {}\nfun f() = g(\n    a = 1 // from $HOME ${BASE} $1\n|)\n";
        let out = filled(src, "g");
        assert!(out.contains("a = 1, // from \\$HOME \\${BASE\\} \\$1\n    b = ${1:TODO()}"), "{out}");
        let wide = "fun g(a: Int, b: Int) {}\nfun f() = g(\n    a = 1 // привет\n|)\n";
        assert!(filled(wide, "g").contains("a = 1, // привет\n    b = ${1:TODO()}"));
    }

    #[test]
    fn variables_come_from_the_call_not_the_caret() {
        let src = "fun order(n: Int, note: String) {}\nfun f() { order(run { val note = \"x\"; note.length }) }\n";
        let s = Syntax::new();
        let at = src.find("note.length").unwrap();
        let call = s.kotlin_call_around(&lang(), src, at).expect("the call around the caret");
        assert_eq!(&src[call.callee.clone()], "order");
        let vars = s.kotlin_variables_at(&lang(), src, call.callee.start);
        assert!(vars.iter().all(|v| v.name != "note"), "{vars:?}");
    }

    #[test]
    fn what_hides_a_name_blocks_the_guess() {
        let g = "fun g(name: String) {}\n";
        let plain = |body: &str| filled(&format!("{g}{body}"), "g");
        let destructured = plain("fun r(name: String, rows: List<Pair<Int, Int>>) { for ((name, n) in rows) g(|) }\n");
        assert!(destructured.contains("g(name = ${1:TODO()})"), "{destructured}");
        assert!(
            plain("fun r(name: String, m: Map<Int, Int>) { m.forEach { (name, n) -> g(|) } }\n")
                .contains("g(name = ${1:TODO()})")
        );
        assert!(
            plain("fun r(name: String) { try { } catch (name: Exception) { g(|) } }\n")
                .contains("g(name = ${1:TODO()})")
        );
        assert!(
            plain("fun r(name: String, x: Int) { when (val name = x) { else -> g(|) } }\n")
                .contains("g(name = ${1:TODO()})")
        );
        assert!(plain("fun r(name: String) { val (name, n) = Pair(1, 2)\n g(|) }\n").contains("g(name = ${1:TODO()})"));
        let ctor = plain("val name: String = \"a\"\nclass K(name: String) { val x = g(|) }\n");
        assert!(ctor.contains("g(name = ${1:TODO()})"), "{ctor}");
        assert!(plain("fun r(name: String, rows: List<String>) { for (n in g(|)) {} }\n").contains("g(name = name)"));
        let extension = format!("{g}class User\nval User.name: String get() = \"\"\nfun f() = g(|)\n");
        assert!(filled(&extension, "g").contains("g(name = ${1:TODO()})"));
        let own = format!("{g}class User\nclass K {{ val name: String = g(|) }}\n");
        assert!(filled(&own, "g").contains("g(name = ${1:TODO()})"));
        let top = format!("{g}val name: String = g(|)\n");
        assert!(filled(&top, "g").contains("g(name = ${1:TODO()})"));
    }

    #[test]
    fn a_call_the_fill_cannot_name_is_not_its_callers() {
        let s = Syntax::new();
        let around = |src: &str| {
            let at = src.find('|').unwrap();
            s.kotlin_call_around(&lang(), &src.replacen('|', "", 1), at).is_some()
        };
        assert!(!around("fun f(h: List<() -> Unit>) = configure(h[0](|))\n"));
        assert!(!around("fun f() = register(object : Base(|) {})\n"));
        assert!(!around("class K : Base { constructor() : super(|) }\n"));
        assert!(!around("@Anno(|) fun f() {}\n"));
        assert!(around("fun f() = outer(inner(|))\n"));
    }

    #[test]
    fn a_declaration_is_found_by_its_name_not_by_its_parameters() {
        let s = Syntax::new();
        let text = "fun action(action: (Int) -> Unit) { action(1) }\n";
        let found = s.kotlin_declarations(&lang(), text, "action");
        let d = &found[0];
        assert_eq!(&text[d.name_at[0].clone()], "fun action");
        assert!(hit(d, 4) && !hit(d, text.find("action:").unwrap()), "the parameter is not the function");
        let class = "class Box private constructor(val v: Int)\n";
        let found = s.kotlin_declarations(&lang(), class, "Box");
        let d = &found[0];
        assert!(d.private);
        assert_eq!(&class[d.name_at[0].clone()], "class Box private constructor");
    }

    fn hit(d: &KotlinDecl, byte: usize) -> bool {
        d.name_at.iter().any(|r| r.start <= byte && byte <= r.end)
    }

    #[test]
    fn a_lookup_may_point_anywhere_in_a_constructor_header() {
        let s = Syntax::new();
        let at = |text: &str, name: &str, needle: &str| {
            let found = s.kotlin_declarations(&lang(), text, name);
            hit(&found[0], text.find(needle).unwrap())
        };
        let generic = "class Box<T>(val v: T)\n";
        assert!(at(generic, "Box", "<T>") && at(generic, "Box", "(val") && !at(generic, "Box", "val v"));
        let inject = "class A @Inject constructor(val x: Int)\n";
        assert!(at(inject, "A", "@Inject") && at(inject, "A", "constructor") && !at(inject, "A", "x:"));
        let private = "class M private constructor(val c: Long)\n";
        assert!(at(private, "M", "private") && at(private, "M", "(val"));
        let secondary = "class P {\n @Inject constructor(a: Int)\n}\n";
        assert!(at(secondary, "P", "@Inject") && at(secondary, "P", "P {") && !at(secondary, "P", "a: Int"));
    }

    #[test]
    fn the_same_name_from_another_package_is_not_the_same_type() {
        let s = Syntax::new();
        let decl = "package a\nclass User\nfun render(user: User) {}\n";
        let fill_in = |call: &str| {
            let at = call.find('|').unwrap();
            let call = call.replacen('|', "", 1);
            let c = s.kotlin_call_around(&lang(), &call, at).unwrap();
            let found = s.kotlin_declarations(&lang(), decl, "render");
            let d = &found[0];
            let vars = s.kotlin_variables_at(&lang(), &call, c.callee.start);
            let types = s.kotlin_types(&lang(), &call);
            kotlin_fill_arguments(&call, &c, d, false, &vars, &types).unwrap().unwrap().1
        };
        assert_eq!(fill_in("package b\nimport c.User\nfun f(user: User) { render(|) }\n"), "user = ${1:TODO()}");
        assert_eq!(fill_in("package b\nclass User\nfun f(user: User) { render(|) }\n"), "user = ${1:TODO()}");
        assert_eq!(fill_in("package b\nimport a.User\nfun f(user: User) { render(|) }\n"), "user = user");
        assert_eq!(fill_in("package a\nfun f(user: User) { render(|) }\n"), "user = user");
        assert_eq!(fill_in("package b\nfun f(user: String) { render(|) }\n"), "user = ${1:TODO()}");
    }

    #[test]
    fn a_constructor_parameter_that_is_no_property_is_read_in_initializers_only() {
        let g = "fun greet(name: String) {}\n";
        let src = |body: &str| filled(&format!("{g}val name: String = \"a\"\n{body}"), "greet");
        assert!(src("class S(name: String) { val x = greet(|) }\n").contains("greet(name = ${1:TODO()})"));
        assert!(src("class S(name: String) { init { greet(|) } }\n").contains("greet(name = ${1:TODO()})"));
        let member = src("class S(name: String) { fun f() = greet(|) }\n");
        assert!(member.contains("greet(name = name)"), "{member}");
        let accessor = src("class S(name: String) { val x: String get() = greet(|) }\n");
        assert!(accessor.contains("greet(name = name)"), "{accessor}");
    }

    #[test]
    fn a_private_companion_function_is_visible_in_its_class() {
        let src = "class A {\n    companion object {\n        private fun make(a: Int, b: Int) = a\n    }\n    fun f() = make(1)\n}\n";
        let found = Syntax::new().kotlin_declarations(&lang(), src, "make");
        let range = found[0].visible_in.clone().expect("private");
        assert!(found[0].private && range.contains(&src.find("make(1").unwrap()));
        assert_eq!(&src[range], &src[..src.len() - 1]);
    }

    #[test]
    fn a_type_of_the_same_name_in_another_package_is_not_the_same_type() {
        let s = Syntax::new();
        let decl = "package domain\nfun save(user: User, name: String) {}\n";
        let fill_in = |call: &str| {
            let at = call.find('|').unwrap();
            let call = call.replacen('|', "", 1);
            let c = s.kotlin_call_around(&lang(), &call, at).unwrap();
            let found = s.kotlin_declarations(&lang(), decl, "save");
            let vars = s.kotlin_variables_at(&lang(), &call, c.callee.start);
            let types = s.kotlin_types(&lang(), &call);
            kotlin_fill_arguments(&call, &c, &found[0], false, &vars, &types).unwrap().unwrap().1
        };
        let head = "fun f(user: User, name: String) { save(|) }\n";
        assert_eq!(fill_in(&format!("package web\n{head}")), "user = ${1:TODO()}, name = name");
        assert_eq!(fill_in(&format!("package domain\n{head}")), "user = user, name = name");
    }

    #[test]
    fn an_object_literal_reads_the_constructor_parameters_of_its_class() {
        let src = "fun greet(name: String) {}\nclass P(name: String?) {\n    private val name: String = name ?: \"\"\n    val l = object : L {\n        override fun on() { greet(|) }\n    }\n}\n";
        let out = filled(src, "greet");
        assert!(out.contains("greet(name = ${1:TODO()})"), "{out}");
    }

    #[test]
    fn a_setter_parameter_hides_the_property_it_shares_a_name_with() {
        let src =
            "fun store(value: String) {}\nclass K(val value: String) { var n: Int = 0\n set(value) { store(|) } }\n";
        let out = filled(src, "store");
        assert!(out.contains("store(value = ${1:TODO()})"), "{out}");
    }

    #[test]
    fn a_property_being_initialized_keeps_its_name_taken() {
        let src = "fun wrap(name: String) = name\ninterface Named {\n    val name: String\n}\nfun named(name: String): Named {\n    return object : Named {\n        override val name: String = wrap(|)\n    }\n}\n";
        let out = filled(src, "wrap");
        assert!(out.contains("wrap(name = ${1:TODO()})"), "{out}");
    }

    #[test]
    fn a_type_parameter_never_fits_and_enum_companions_are_found() {
        let src = "class Repo<T> { fun save(item: T) {} }\nfun <T> f(repo: Repo<String>, item: T) { repo.save(|) }\n";
        assert!(filled(src, "save").contains("save(item = ${1:TODO()})"));
        let s = Syntax::new();
        let text = "enum class Mode {\n    A;\n\n    companion object {\n        fun of(id: Int) = A\n    }\n}\n";
        let of = s.kotlin_declarations(&lang(), text, "of");
        assert_eq!(of.len(), 1);
        assert_eq!(of[0].container, ["Mode", "Companion"]);
    }

    #[test]
    fn an_override_is_filled_like_any_function() {
        let plain = "class UserRepo : Repo() {\n    override fun save(user: User) {}\n}\nfun f(r: UserRepo) {\n    r.save(|)\n}\n";
        assert!(filled(plain, "save").contains("    r.save(user = ${1:TODO()})\n"));
        let defaults =
            "class R : S() {\n    override fun save(id: Int, force: Boolean) {}\n}\nfun f(r: R) {\n    r.save(|)\n}\n";
        assert!(filled(defaults, "save").contains("r.save(id = ${1:TODO()}, force = ${2:TODO()})"));
        let complete = "class R : S() {\n    override fun save(id: Int, force: Boolean) {}\n}\nfun f(r: R) {\n    r.save(1, true|)\n}\n";
        assert_eq!(fill(complete, "save", false), Ok(None));
    }

    #[test]
    fn escapes_snippet_text() {
        assert_eq!(snippet_text("a$b}c\\d"), "a\\$b\\}c\\\\d");
    }
}
