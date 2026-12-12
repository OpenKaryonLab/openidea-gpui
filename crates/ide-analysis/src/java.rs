//! Source-only Java analysis. A reference needs a declaration in its lexical scope.
//! Ambiguous dispatch and dependencies outside the chosen scope stay unresolved.
use crate::{Loader, SourceFile, lines::Lines};
use ide_core::{CancellationToken, IdeError, IdeResult, LanguageId, Pos, Range};
use ide_language::Syntax;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};
use tree_sitter::Node;

mod flow;
mod packages;
#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct Step {
    pub path: PathBuf,
    pub rel: String,
    pub range: Range,
    pub label: String,
    pub depth: usize,
}

pub struct Group {
    pub title: String,
    pub steps: Vec<Step>,
}

#[derive(Default)]
pub struct Report {
    pub groups: Vec<Group>,
    pub unresolved: usize,
    pub truncated: bool,
}

#[derive(Clone)]
pub enum Analysis {
    Cycles,
    Flow { path: PathBuf, caret: Pos, forward: bool },
}

pub fn analyse(
    syntax: &Syntax,
    files: &[SourceFile],
    load: Loader<'_>,
    kind: Analysis,
    cancel: &CancellationToken,
) -> IdeResult<Report> {
    let mut packages = packages::Packages::default();
    let mut graph = flow::Graph::default();
    for file in files {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if file.path.extension().is_none_or(|ext| ext != "java") {
            continue;
        }
        let Some((language, source)) = load(&file.path) else { continue };
        if language.as_str() != "java" {
            continue;
        }
        let result = syntax.with_parsed(&language, &source, &|| cancel.is_cancelled(), |parsed| {
            let root = parsed.tree.root_node();
            let unit = Unit::new(file, root, &source);
            match kind {
                Analysis::Cycles => packages.visit(&unit, root, cancel),
                Analysis::Flow { .. } => graph.visit(&unit, root, cancel),
            }
        });
        if result.is_err() && !cancel.is_cancelled() {
            return Err(IdeError::invalid(format!("Cannot parse {}", file.rel_path)));
        }
    }
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    match kind {
        Analysis::Cycles => packages.report(cancel),
        Analysis::Flow { path, caret, forward } => graph.trace(&path, caret, forward, cancel),
    }
}

fn text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    &source[node.byte_range()]
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|n| !n.is_extra()).collect()
}

fn descendants<'a>(root: Node<'a>, cancel: &CancellationToken) -> impl Iterator<Item = Node<'a>> {
    let mut queue = vec![root];
    std::iter::from_fn(move || {
        if cancel.is_cancelled() {
            return None;
        }
        let n = queue.pop()?;
        queue.extend(children(n).into_iter().rev());
        Some(n)
    })
}

fn parent<'a>(mut n: Node<'a>, kinds: &[&str]) -> Option<Node<'a>> {
    while let Some(p) = n.parent() {
        if kinds.contains(&p.kind()) {
            return Some(p);
        }
        n = p;
    }
    None
}

fn type_name(name: &str) -> &str {
    let name = name.trim();
    // List<T>[] is an array. Avoid treating it as a List.
    if name.ends_with('>') { name.split('<').next().unwrap_or("").trim() } else { name }
}

const TYPES: &[&str] = &["class_declaration", "interface_declaration", "record_declaration", "enum_declaration"];
const METHODS: &[&str] = &["method_declaration", "constructor_declaration"];

#[derive(Default)]
struct Imports {
    package: String,
    exact: BTreeMap<String, String>,
    stars: Vec<String>,
    ambiguous: BTreeSet<String>,
}

impl Imports {
    fn new(root: Node<'_>, src: &str) -> Self {
        let mut imports = Imports::default();
        for n in children(root) {
            let Some(name) = n.named_child(0).map(|id| text(id, src)) else { continue };
            match n.kind() {
                "package_declaration" => imports.package = name.to_owned(),
                "import_declaration" if !text(n, src).starts_with("import static") => {
                    if text(n, src).contains('*') {
                        if !imports.stars.iter().any(|star| star == name) {
                            imports.stars.push(name.to_owned());
                        }
                    } else if let Some((_, simple)) = name.rsplit_once('.')
                        && imports.exact.insert(simple.to_owned(), name.to_owned()).is_some_and(|old| old != name)
                    {
                        imports.ambiguous.insert(simple.to_owned());
                    }
                }
                _ => {}
            }
        }
        imports
    }

    fn qualified(&self, short: &str) -> String {
        if short.contains('.') || self.package.is_empty() { short.into() } else { format!("{}.{short}", self.package) }
    }
}

struct Unit<'a> {
    file: &'a SourceFile,
    source: &'a str,
    lines: Lines<'a>,
    imports: Imports,
}

impl<'a> Unit<'a> {
    fn new(file: &'a SourceFile, root: Node<'_>, source: &'a str) -> Self {
        Self { file, source, lines: Lines::new(source), imports: Imports::new(root, source) }
    }

    fn qualified_type(&self, mut declaration: Node<'_>) -> Option<String> {
        let mut names = Vec::new();
        loop {
            names.push(text(declaration.child_by_field_name("name")?, self.source));
            let Some(owner) = parent(declaration, TYPES) else { break };
            declaration = owner;
        }
        if !self.imports.package.is_empty() {
            names.push(&self.imports.package);
        }
        names.reverse();
        Some(names.join("."))
    }

    fn step(&self, n: Node<'_>, label: String) -> Step {
        Step {
            path: self.file.path.clone(),
            rel: self.file.rel_path.clone(),
            range: self.lines.range(n.start_byte(), n.end_byte()),
            label,
            depth: 0,
        }
    }
}

struct Declaration {
    at: usize,
    field: bool,
    scope: std::ops::Range<usize>,
    ty: Option<String>,
}

/// The scope is the nearest block, loop, method or class. A shadowing declaration
/// masks its parent even when its own type cannot be inferred.
pub(crate) struct Bindings {
    imports: Imports,
    locals: BTreeMap<String, Vec<Declaration>>,
    types: BTreeSet<String>,
    expressions: BTreeMap<(usize, usize), String>,
}

impl Bindings {
    fn collect(root: Node<'_>, src: &str, cancel: &CancellationToken) -> Self {
        let mut locals = BTreeMap::<String, Vec<Declaration>>::new();
        let mut types = BTreeSet::new();
        let mut imports = Imports::new(root, src);
        for node in descendants(root, cancel) {
            if node.kind() == "type_parameter" {
                // A type variable can hide a concrete import. Without a generic
                // substitution model, never use that spelling to authorize an edit.
                if let Some(id) = children(node).into_iter().find(|n| n.kind() == "type_identifier") {
                    imports.ambiguous.insert(text(id, src).to_owned());
                }
            }
            if TYPES.contains(&node.kind()) {
                if let Some(id) = node.child_by_field_name("name") {
                    types.insert(text(id, src).to_owned());
                }
                continue;
            }
            let (name, ty) = match node.kind() {
                "identifier"
                    if node.parent().is_some_and(|p| {
                        p.kind() == "inferred_parameters"
                            || p.kind() == "lambda_expression" && p.child_by_field_name("parameters") == Some(node)
                    }) =>
                {
                    (Some(node), None)
                }
                "variable_declarator" => {
                    (node.child_by_field_name("name"), node.parent().and_then(|p| p.child_by_field_name("type")))
                }
                "formal_parameter" | "enhanced_for_statement" | "catch_formal_parameter" => {
                    (node.child_by_field_name("name"), node.child_by_field_name("type"))
                }
                _ => continue,
            };
            let Some(name) = name else { continue };
            let Some(block) = parent(
                name,
                &[
                    "block",
                    "class_body",
                    "method_declaration",
                    "constructor_declaration",
                    "for_statement",
                    "enhanced_for_statement",
                    "lambda_expression",
                    "catch_clause",
                ],
            ) else {
                continue;
            };
            let mut ty = ty.map(|n| type_name(text(n, src)));
            if node.child_by_field_name("dimensions").is_some() {
                ty = None;
            } else if ty == Some("var") {
                ty = node
                    .child_by_field_name("value")
                    .filter(|v| matches!(v.kind(), "object_creation_expression" | "cast_expression"))
                    .and_then(|v| v.child_by_field_name("type"))
                    .map(|n| type_name(text(n, src)));
            }
            let start = if block.kind() == "class_body" { block.start_byte() } else { name.start_byte() };
            locals.entry(text(name, src).into()).or_default().push(Declaration {
                field: block.kind() == "class_body",
                at: name.start_byte(),
                scope: start..block.end_byte(),
                ty: ty.map(str::to_owned),
            });
        }
        Self { imports, locals, types, expressions: BTreeMap::new() }
    }

    fn lookup(&self, name: &str, at: usize) -> Option<&Declaration> {
        self.locals.get(name)?.iter().filter(|d| d.scope.contains(&at)).max_by_key(|d| d.scope.start)
    }

    pub(crate) fn parse(syntax: &Syntax, source: &str, cancel: &CancellationToken) -> Option<Self> {
        syntax
            .with_parsed(&LanguageId::new("java"), source, &|| cancel.is_cancelled(), |parsed| {
                let root = parsed.tree.root_node();
                let mut scope = Self::collect(root, source, cancel);
                scope.resolve_expressions(root, source, cancel);
                scope
            })
            .ok()
    }

    /// Collect the result of casts, constructor calls, field accesses and unambiguous
    /// calls in the enclosing type. Do not infer runtime dispatch or choose overloads.
    fn resolve_expressions(&mut self, root: Node<'_>, src: &str, cancel: &CancellationToken) {
        let mut methods = BTreeMap::<(usize, &str, usize), Option<&str>>::new();
        for n in descendants(root, cancel).filter(|n| n.kind() == "method_declaration") {
            let Some(owner) = parent(n, TYPES) else { continue };
            let Some(name) = n.child_by_field_name("name") else { continue };
            let Some(params) = n.child_by_field_name("parameters") else { continue };
            let key = (owner.id(), text(name, src), children(params).len());
            let ty = n.child_by_field_name("type").map(|t| type_name(text(t, src)));
            methods.entry(key).and_modify(|v| *v = None).or_insert(ty);
        }
        for outer in descendants(root, cancel) {
            let mut n = outer;
            while n.kind() == "parenthesized_expression" {
                let Some(inner) = n.named_child(0) else { break };
                n = inner;
            }
            let ty = match n.kind() {
                "identifier" if n != outer => self.lookup(text(n, src), n.start_byte()).and_then(|d| d.ty.as_deref()),
                "object_creation_expression" | "cast_expression" => {
                    n.child_by_field_name("type").map(|t| type_name(text(t, src)))
                }
                "field_access" if n.child_by_field_name("object").is_some_and(|r| r.kind() == "this") => {
                    let Some(f) = n.child_by_field_name("field") else { continue };
                    self.locals
                        .get(text(f, src))
                        .into_iter()
                        .flatten()
                        .filter(|d| d.field && d.scope.contains(&n.start_byte()))
                        .max_by_key(|d| d.scope.start)
                        .and_then(|d| d.ty.as_deref())
                }
                "method_invocation" if n.child_by_field_name("object").is_none_or(|r| r.kind() == "this") => {
                    let Some(owner) = parent(n, TYPES) else { continue };
                    let Some(name) = n.child_by_field_name("name") else { continue };
                    let Some(args) = n.child_by_field_name("arguments") else { continue };
                    methods.get(&(owner.id(), text(name, src), children(args).len())).copied().flatten()
                }
                _ => continue,
            };
            if let Some(ty) = ty {
                self.expressions.insert((outer.start_byte(), outer.end_byte()), ty.to_owned());
            }
        }
    }

    pub(crate) fn matches(&self, name: &str, at: usize, expected: &str, known: &KnownTypes) -> Option<bool> {
        let ty = self
            .expressions
            .get(&(at, at + name.len()))
            .map(String::as_str)
            .or_else(|| self.lookup(name.trim(), at)?.ty.as_deref())?;
        let resolved = if self.imports.ambiguous.contains(ty) {
            return None;
        } else if ty.contains('.') {
            known.contains(ty).then(|| ty.to_owned())?
        } else if self.types.contains(ty) {
            self.imports.qualified(ty)
        } else if let Some(import) = self.imports.exact.get(ty) {
            known.contains(import).then(|| import.clone())?
        } else if known.contains(&self.imports.qualified(ty)) {
            self.imports.qualified(ty)
        } else if matches!(ty, "int" | "long" | "float" | "double" | "short" | "byte" | "char" | "boolean") {
            ty.to_owned()
        } else {
            // A wildcard import alone is not evidence that the type exists.
            // An incomplete index cannot rule out a second package's same-named type.
            if self.imports.stars.len() > 1 {
                return None;
            }
            let mut candidates = self
                .imports
                .stars
                .iter()
                .map(String::as_str)
                .chain(["java.lang"])
                .map(|package| format!("{package}.{ty}"))
                .filter(|name| known.contains(name));
            let first = candidates.next()?;
            if candidates.next().is_some() {
                return None;
            }
            first
        };
        let expected = type_name(expected);
        if expected.contains('.') {
            Some(resolved == expected)
        } else {
            Some(resolved.rsplit('.').next() == Some(expected))
        }
    }
}

/// Names confirmed in the chosen sources, plus standard Java types that can
/// be recognized without launching a compiler or trusting the build.
#[derive(Default)]
pub(crate) struct KnownTypes(BTreeMap<String, bool>);

impl KnownTypes {
    fn contains(&self, name: &str) -> bool {
        if let Some(unique) = self.0.get(name) {
            return *unique;
        }
        match name.rsplit_once('.') {
            Some(("java.lang", ty)) => matches!(
                ty,
                "String"
                    | "Object"
                    | "Boolean"
                    | "Integer"
                    | "Long"
                    | "Double"
                    | "Float"
                    | "Character"
                    | "Short"
                    | "Byte"
                    | "StringBuilder"
                    | "Class"
                    | "CharSequence"
                    | "Iterable"
                    | "Number"
                    | "Throwable"
                    | "Exception"
            ),
            Some(("java.util", ty)) => matches!(
                ty,
                "List"
                    | "Map"
                    | "Set"
                    | "Collection"
                    | "ArrayList"
                    | "LinkedList"
                    | "HashMap"
                    | "LinkedHashMap"
                    | "TreeMap"
                    | "HashSet"
                    | "TreeSet"
                    | "LinkedHashSet"
                    | "Queue"
                    | "Deque"
                    | "ArrayDeque"
                    | "Optional"
                    | "Iterator"
                    | "Vector"
                    | "Stack"
                    | "Date"
                    | "Arrays"
                    | "Collections"
            ),
            _ => false,
        }
    }
    pub(crate) fn index(syntax: &Syntax, files: &[SourceFile], load: Loader<'_>, cancel: &CancellationToken) -> Self {
        let mut names = Self::default();
        for file in files {
            if cancel.is_cancelled() {
                break;
            }
            if file.path.extension().is_none_or(|ext| ext != "java") {
                continue;
            }
            let Some((lang, src)) = load(&file.path) else { continue };
            if lang.as_str() != "java" {
                continue;
            }
            let _ = syntax.with_parsed(&lang, &src, &|| cancel.is_cancelled(), |parsed| {
                let root = parsed.tree.root_node();
                let unit = Unit::new(file, root, &src);
                for node in descendants(root, cancel).filter(|n| TYPES.contains(&n.kind())) {
                    if let Some(name) = unit.qualified_type(node) {
                        names.0.entry(name).and_modify(|unique| *unique = false).or_insert(true);
                    }
                }
            });
        }
        names
    }
}
