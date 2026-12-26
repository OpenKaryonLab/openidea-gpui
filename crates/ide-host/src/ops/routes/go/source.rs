//! What the Go files of a project say about their routers, reduced from their syntax trees to the declarations,
//! calls and assignments that `super` follows across files. Names are resolved to local variables and imports here.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use tree_sitter::Node;

pub type Name = Rc<str>;
/// Places in the lists of [`Program`].
pub type ExprId = usize;
pub type VarId = usize;
pub type FuncId = usize;

/// Deeper expressions than this are not looked into.
const MAX_DEPTH: usize = 400;
const UNKNOWN: ExprId = 0;

#[derive(Clone, Debug)]
pub struct TypeRef {
    pub dir: Name,
    /// Its import path; none for a type of the file's own package.
    pub pkg: Option<Name>,
    pub name: Name,
    pub pointer: bool,
}

/// One value a local name stands for: a new one for each assignment, so `r = r.With(auth)` changes only what
/// follows it.
#[derive(Default)]
pub struct Variable {
    pub ty: Option<TypeRef>,
    /// What it may hold: several after a branch that assigns it.
    pub values: Vec<ExprId>,
    /// The function it is a parameter of, and which one.
    pub param: Option<(FuncId, usize)>,
    /// After branches: the variables it may be.
    joined: Vec<VarId>,
}

#[derive(Default)]
pub struct Func {
    pub dir: Name,
    pub name: Name,
    pub receiver: Option<Name>,
    pub literal: bool,
    pub params: Vec<VarId>,
    pub results: Vec<Option<TypeRef>>,
    pub returns: Vec<Vec<ExprId>>,
}

pub struct Call {
    pub callee: ExprId,
    pub args: Vec<ExprId>,
    pub offset: usize,
    /// The function the call is made in; none for the value of a package variable.
    pub within: Option<FuncId>,
    /// The call made on this one's result: `.Methods("GET")` after `r.HandleFunc(…)`.
    pub next: Option<ExprId>,
}

pub enum Key {
    Name(Name),
    Index(usize),
}

pub enum Expr {
    Unknown,
    Local(VarId),
    Name {
        dir: Name,
        name: Name,
    },
    Imported {
        dir: Name,
        pkg: Name,
        name: Name,
    },
    Member {
        of: ExprId,
        name: Name,
    },
    Text(String),
    Concat(ExprId, ExprId),
    Struct {
        ty: TypeRef,
        fields: Vec<(Key, ExprId)>,
    },
    List(Vec<ExprId>),
    Func(FuncId),
    /// One of the results of a call.
    Result(ExprId, usize),
    /// An element of a collection being ranged over.
    Element(ExprId),
    Call(Call),
}

pub struct Field {
    pub name: Name,
    pub ty: Option<TypeRef>,
    pub embedded: bool,
}

pub enum Type {
    Interface,
    Struct(Vec<Field>),
}

#[derive(Default)]
pub struct GoFile {
    pub dir: Name,
    pub package: Name,
    /// The module path, for a `go.mod`; such a file has nothing else.
    pub module: Option<Name>,
    pub funcs: Vec<FuncId>,
    pub types: Vec<(Name, Type)>,
    pub vars: Vec<(Name, VarId)>,
    pub consts: Vec<(Name, ExprId)>,
    pub calls: Vec<ExprId>,
    /// Assignments to a field or a package variable: the target and its value.
    pub assignments: Vec<(ExprId, ExprId)>,
    /// What is passed, assigned or returned: a function among them may be called from anywhere.
    pub values: Vec<ExprId>,
    pub literals: Vec<ExprId>,
}

pub struct Program {
    pub files: Vec<GoFile>,
    pub exprs: Vec<Expr>,
    pub vars: Vec<Variable>,
    pub funcs: Vec<Func>,
}

impl Program {
    /// `sources` are the paths, with `/`, and texts of `.go` and `go.mod` files.
    pub fn read(sources: &[(String, &str)]) -> Self {
        let mut program =
            Program { files: Vec::new(), exprs: vec![Expr::Unknown], vars: Vec::new(), funcs: Vec::new() };
        let mut parser = tree_sitter::Parser::new();
        if parser.set_language(&tree_sitter_go::LANGUAGE.into()).is_err() {
            return program;
        }
        for (path, text) in sources {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let mut file = GoFile { dir: dir.into(), ..GoFile::default() };
            if name == "go.mod" {
                let module = text.lines().find_map(|l| l.trim_start().strip_prefix("module")).map(str::trim_start);
                let module = module.map(|m| m.trim_start_matches('"').split([' ', '\t', '"', '\r']).next());
                file.module = module.flatten().filter(|m| !m.is_empty()).map(Name::from);
            } else {
                let plain = text.strip_prefix('\u{feff}').map(|rest| format!("   {rest}"));
                let text = plain.as_deref().unwrap_or(text);
                if let Some(tree) = parser.parse(text, None) {
                    file = Reader::new(&mut program, text, file).read(tree.root_node());
                }
            }
            program.files.push(file);
        }
        program
    }
}

type ScopeId = usize;

struct Scope {
    parent: Option<ScopeId>,
    declared: HashMap<Name, VarId>,
    assigned: HashMap<Name, VarId>,
}

struct Reader<'p, 't> {
    program: &'p mut Program,
    text: &'t str,
    file: GoFile,
    imports: HashMap<Name, Name>,
    scopes: Vec<Scope>,
    within: Option<FuncId>,
    result_names: HashMap<FuncId, Vec<Name>>,
    depth: usize,
}

fn children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.children(&mut cursor).filter(|n| n.kind() != "comment").collect()
}

fn named(node: Node) -> Vec<Node> {
    children(node).into_iter().filter(|n| n.is_named()).collect()
}

fn fields<'n>(node: Node<'n>, name: &str) -> Vec<Node<'n>> {
    let mut cursor = node.walk();
    node.children_by_field_name(name, &mut cursor).filter(|n| n.is_named()).collect()
}

/// The specs of `var x = 1` and of `var ( … )`.
fn specs<'n>(node: Node<'n>, kind: &str) -> Vec<Node<'n>> {
    let each = named(node).into_iter();
    each.flat_map(|n| if n.kind().ends_with("_list") { named(n) } else { vec![n] })
        .filter(|n| n.kind() == kind)
        .collect()
}

/// The text of a string literal; none for escapes a path has no use for.
fn string_value(literal: &str) -> Option<String> {
    match literal.strip_prefix('`') {
        Some(raw) => Some(raw.strip_suffix('`')?.replace('\r', "")),
        None => serde_json::from_str(literal).ok(),
    }
}

/// The names a package may have by its import path: usually the last folder, but not a major version (`chi/v5`,
/// `chi.v5`), and without what a Go name can't have (`go-users`, `user-api`).
fn package_names(path: &str) -> Vec<String> {
    let version = |s: &str| s.strip_prefix('v').is_some_and(|n| n.parse::<u32>().is_ok_and(|n| n > 1));
    let plain = path.rsplit_once('.').filter(|(_, v)| v.starts_with('v') && v[1..].parse::<u32>().is_ok());
    let mut parts = plain.map_or(path, |(before, _)| before).rsplit('/');
    let last = parts.next().unwrap_or_default();
    let folders = std::iter::once(last).chain(parts.next().filter(|_| version(last)));
    folders
        .flat_map(|name| {
            let go = name.strip_prefix("go-").unwrap_or(name);
            let go = go.strip_suffix("-go").or_else(|| go.strip_suffix(".go")).unwrap_or(go);
            [name.to_owned(), go.to_owned(), name.replace(['-', '.'], "")]
        })
        .collect()
}

impl<'p, 't> Reader<'p, 't> {
    fn new(program: &'p mut Program, text: &'t str, file: GoFile) -> Self {
        Reader {
            program,
            text,
            file,
            imports: HashMap::new(),
            scopes: Vec::new(),
            within: None,
            result_names: HashMap::new(),
            depth: 0,
        }
    }

    fn read(mut self, root: Node) -> GoFile {
        let nodes = named(root);
        for node in nodes.iter().filter(|n| n.kind() == "import_declaration") {
            self.read_imports(*node);
        }
        for node in nodes {
            self.read_declaration(node);
        }
        self.file
    }

    fn text_of(&self, node: Node) -> &'t str {
        self.text.get(node.byte_range()).unwrap_or_default()
    }

    fn name_of(&self, node: Node) -> Name {
        self.text_of(node).into()
    }

    fn names_of(&self, node: Node) -> Vec<Name> {
        fields(node, "name").into_iter().map(|n| self.name_of(n)).collect()
    }

    fn add(&mut self, expr: Expr) -> ExprId {
        self.program.exprs.push(expr);
        self.program.exprs.len() - 1
    }

    fn variable(&mut self, ty: Option<TypeRef>, values: Vec<ExprId>) -> VarId {
        self.program.vars.push(Variable { ty, values, ..Variable::default() });
        self.program.vars.len() - 1
    }

    // Scopes

    fn scope(&mut self, parent: Option<ScopeId>) -> ScopeId {
        self.scopes.push(Scope { parent, declared: HashMap::new(), assigned: HashMap::new() });
        self.scopes.len() - 1
    }

    fn find(&self, scope: ScopeId, name: &str) -> Option<VarId> {
        let mut at = Some(scope);
        while let Some(scope) = at.map(|at| &self.scopes[at]) {
            if let Some(found) = scope.declared.get(name).or_else(|| scope.assigned.get(name)) {
                return Some(*found);
            }
            at = scope.parent;
        }
        None
    }

    fn declare(&mut self, scope: ScopeId, name: Name, variable: VarId) {
        if &*name != "_" {
            self.scopes[scope].declared.insert(name, variable);
        }
    }

    fn assign(&mut self, scope: ScopeId, name: Name, variable: VarId) {
        let scope = &mut self.scopes[scope];
        let to = if scope.declared.contains_key(&name) { &mut scope.declared } else { &mut scope.assigned };
        to.insert(name, variable);
    }

    /// After branches, each read as if the others weren't there, a variable holds what any of them gave it; also
    /// what it held before, unless one of the branches is `always` taken.
    fn join(&mut self, scope: ScopeId, branches: &[ScopeId], always: bool) {
        let mut names: Vec<Name> = branches.iter().flat_map(|b| self.scopes[*b].assigned.keys().cloned()).collect();
        names.sort();
        names.dedup();
        for name in names {
            let Some(before) = self.find(scope, &name) else { continue };
            let held = branches.iter().map(|b| self.scopes[*b].assigned.get(&name).copied().unwrap_or(before));
            let (mut joined, mut seen) = (Vec::new(), HashSet::new());
            for variable in (!always).then_some(before).into_iter().chain(held) {
                let parts = &self.program.vars[variable].joined;
                let parts = if parts.is_empty() { std::slice::from_ref(&variable) } else { parts };
                joined.extend(parts.iter().copied().filter(|p| seen.insert(*p)));
            }
            let values = joined.iter().map(|v| self.add(Expr::Local(*v))).collect();
            let ty = self.program.vars[before].ty.clone();
            let variable = self.variable(ty, values);
            self.program.vars[variable].joined = joined;
            self.assign(scope, name, variable);
        }
    }

    // Declarations

    fn read_imports(&mut self, node: Node) {
        let mut guessed: Vec<(Name, Name)> = Vec::new();
        for spec in specs(node, "import_spec") {
            let path = spec.child_by_field_name("path").and_then(|p| string_value(self.text_of(p)));
            let Some(path) = path.map(Name::from) else { continue };
            let names = match spec.child_by_field_name("name") {
                Some(alias) => vec![self.text_of(alias).to_owned()],
                None => package_names(&path),
            };
            let mut names = names.into_iter().map(Name::from);
            if let Some(name) = names.next() {
                self.imports.insert(name, path.clone());
            }
            guessed.extend(names.map(|other| (other, path.clone())));
        }
        // A folder's own name comes before what another one may be called.
        for (name, path) in guessed {
            self.imports.entry(name).or_insert(path);
        }
    }

    fn read_declaration(&mut self, node: Node) {
        let scope = self.scope(None);
        match node.kind() {
            "package_clause" => {
                if let Some(name) = named(node).first() {
                    self.file.package = self.name_of(*name);
                }
            }
            "function_declaration" | "method_declaration" => {
                let func = self.read_func(node, scope);
                self.file.funcs.push(func);
            }
            "type_declaration" => specs(node, "type_spec").into_iter().for_each(|spec| self.read_type(spec)),
            "var_declaration" => {
                for spec in specs(node, "var_spec") {
                    let vars = self.read_variables(spec, scope);
                    self.file.vars.extend(vars);
                }
            }
            "const_declaration" => {
                for spec in specs(node, "const_spec") {
                    for (name, variable) in self.read_variables(spec, scope) {
                        let value = self.program.vars[variable].values.first().copied().unwrap_or(UNKNOWN);
                        self.file.consts.push((name, value));
                    }
                }
            }
            _ => {}
        }
    }

    fn read_type(&mut self, spec: Node) {
        let (Some(name), Some(ty)) = (spec.child_by_field_name("name"), spec.child_by_field_name("type")) else {
            return;
        };
        let found = match ty.kind() {
            "interface_type" => Type::Interface,
            "struct_type" => {
                let mut out = Vec::new();
                for field in specs(ty, "field_declaration") {
                    let names = self.names_of(field);
                    let pointer = children(field).first().is_some_and(|c| c.kind() == "*");
                    let ty = self.type_ref(field.child_by_field_name("type"), pointer);
                    if let (true, Some(ty)) = (names.is_empty(), &ty) {
                        out.push(Field { name: ty.name.clone(), ty: Some(ty.clone()), embedded: true });
                    }
                    out.extend(names.into_iter().map(|name| Field { name, ty: ty.clone(), embedded: false }));
                }
                Type::Struct(out)
            }
            _ => return,
        };
        self.file.types.push((self.name_of(name), found));
    }

    fn type_ref(&self, node: Option<Node>, pointer: bool) -> Option<TypeRef> {
        let node = node?;
        let own = |pkg, name| Some(TypeRef { dir: self.file.dir.clone(), pkg, name, pointer });
        match node.kind() {
            "type_identifier" | "identifier" => own(None, self.name_of(node)),
            "qualified_type" => {
                let pkg = self.imports.get(self.text_of(node.child_by_field_name("package")?))?;
                own(Some(pkg.clone()), self.name_of(node.child_by_field_name("name")?))
            }
            "pointer_type" => self.type_ref(named(node).first().copied(), true),
            "parenthesized_type" => self.type_ref(named(node).first().copied(), pointer),
            "generic_type" => self.type_ref(node.child_by_field_name("type"), pointer),
            _ => None,
        }
    }

    fn read_func(&mut self, node: Node, outer: ScopeId) -> FuncId {
        let receiver = self.read_parameters(node.child_by_field_name("receiver")).into_iter().next();
        let func = self.program.funcs.len();
        self.program.funcs.push(Func {
            dir: self.file.dir.clone(),
            name: node.child_by_field_name("name").map(|n| self.name_of(n)).unwrap_or_default(),
            receiver: receiver.as_ref().and_then(|(_, ty)| Some(ty.as_ref()?.name.clone())),
            literal: node.kind() == "func_literal",
            ..Func::default()
        });
        let scope = self.scope(Some(outer));
        let within = self.within.replace(func);
        if let Some((name, ty)) = receiver {
            let variable = self.variable(ty, Vec::new());
            self.declare(scope, name, variable);
        }
        let params = self.read_parameters(node.child_by_field_name("parameters"));
        for (index, (name, ty)) in params.into_iter().enumerate() {
            let variable = self.variable(ty, Vec::new());
            self.program.vars[variable].param = Some((func, index));
            self.program.funcs[func].params.push(variable);
            self.declare(scope, name, variable);
        }
        match node.child_by_field_name("result") {
            Some(list) if list.kind() == "parameter_list" => {
                let results = self.read_parameters(Some(list));
                self.result_names.insert(func, results.iter().map(|(name, _)| name.clone()).collect());
                for (name, ty) in results {
                    self.program.funcs[func].results.push(ty.clone());
                    let variable = self.variable(ty, Vec::new());
                    self.declare(scope, name, variable);
                }
            }
            Some(ty) => {
                let ty = self.type_ref(Some(ty), false);
                self.program.funcs[func].results.push(ty);
            }
            None => {}
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.read_statements(body, scope, Some(func));
        }
        // Runs at any time or never, so what it assigns outside may or may not have happened.
        self.join(outer, &[scope], false);
        self.within = within;
        func
    }

    fn read_parameters(&self, list: Option<Node>) -> Vec<(Name, Option<TypeRef>)> {
        let mut out = Vec::new();
        for parameter in list.map(named).unwrap_or_default() {
            let variadic = parameter.kind() == "variadic_parameter_declaration";
            let ty = parameter.child_by_field_name("type").filter(|_| !variadic);
            let ty = self.type_ref(ty, false);
            let names = self.names_of(parameter);
            let names = if names.is_empty() { vec!["_".into()] } else { names };
            out.extend(names.into_iter().map(|name| (name, ty.clone())));
        }
        out
    }

    // Statements

    fn read_statements(&mut self, parent: Node, scope: ScopeId, func: Option<FuncId>) {
        for node in named(parent) {
            self.read_statement(node, scope, func);
        }
    }

    /// `func` takes the `return` statements; none for an expression, which has none of its own.
    fn read_statement(&mut self, node: Node, scope: ScopeId, func: Option<FuncId>) {
        if self.depth > MAX_DEPTH {
            return;
        }
        self.depth += 1;
        self.statement(node, scope, func);
        self.depth -= 1;
    }

    fn statement(&mut self, node: Node, scope: ScopeId, func: Option<FuncId>) {
        match node.kind() {
            "if_statement" => {
                let inner = self.scope(Some(scope));
                let mut branches = Vec::new();
                for child in named(node) {
                    if matches!(child.kind(), "block" | "if_statement") {
                        let branch = self.scope(Some(inner));
                        self.read_statement(child, branch, func);
                        branches.push(branch);
                    } else {
                        self.read_statement(child, inner, func);
                    }
                }
                self.join(inner, &branches, node.child_by_field_name("alternative").is_some());
                self.join(scope, &[inner], true);
            }
            "expression_switch_statement" | "type_switch_statement" | "select_statement" => {
                let inner = self.scope(Some(scope));
                let (mut branches, mut always) = (Vec::new(), node.kind() == "select_statement");
                for child in named(node) {
                    if child.kind().ends_with("_case") {
                        let branch = self.scope(Some(inner));
                        self.read_statements(child, branch, func);
                        branches.push(branch);
                        always |= child.kind() == "default_case";
                    } else if node.child_by_field_name("alias") == Some(child) {
                        self.declare_unknown(child, inner);
                    } else {
                        self.read_statement(child, inner, func);
                    }
                }
                self.join(inner, &branches, always);
                self.join(scope, &[inner], true);
            }
            "block" | "for_statement" => {
                let inner = self.scope(Some(scope));
                self.read_statements(node, inner, func);
                // A loop may not run at all.
                self.join(scope, &[inner], node.kind() == "block");
            }
            "var_declaration" | "const_declaration" => {
                let kind = if node.kind() == "var_declaration" { "var_spec" } else { "const_spec" };
                for spec in specs(node, kind) {
                    for (name, variable) in self.read_variables(spec, scope) {
                        self.declare(scope, name, variable);
                    }
                }
            }
            "short_var_declaration" => {
                let values = self.read_list(node.child_by_field_name("right"), scope);
                let names = node.child_by_field_name("left").map(named).unwrap_or_default();
                for (i, name) in names.iter().enumerate() {
                    let values = self.value_at(&values, i, names.len());
                    let variable = self.variable(None, values);
                    self.declare(scope, self.name_of(*name), variable);
                }
            }
            "assignment_statement" => self.read_assignment(node, scope),
            "range_clause" => {
                let of = node.child_by_field_name("right").map_or(UNKNOWN, |right| self.read_expr(right, scope));
                if children(node).iter().any(|c| c.kind() == ":=") {
                    for name in node.child_by_field_name("left").map(named).unwrap_or_default() {
                        let element = self.add(Expr::Element(of));
                        let variable = self.variable(None, vec![element]);
                        self.declare(scope, self.name_of(name), variable);
                    }
                }
            }
            "receive_statement" => {
                if let Some(right) = node.child_by_field_name("right") {
                    self.read_expr(right, scope);
                }
                if let Some(left) = node.child_by_field_name("left") {
                    self.declare_unknown(left, scope);
                }
            }
            "return_statement" => {
                let mut values = self.read_list(named(node).first().copied(), scope);
                let names = func.and_then(|f| self.result_names.get(&f)).cloned().unwrap_or_default();
                if values.is_empty() {
                    for name in names {
                        let variable = self.find(scope, &name);
                        let value = variable.map_or(UNKNOWN, |variable| self.add(Expr::Local(variable)));
                        values.push(value);
                    }
                }
                if let Some(func) = func {
                    self.program.funcs[func].returns.push(values);
                }
            }
            kind if is_expression(kind) => {
                self.read_expr(node, scope);
            }
            _ => self.read_statements(node, scope, func),
        }
    }

    fn declare_unknown(&mut self, names: Node, scope: ScopeId) {
        for name in named(names) {
            let variable = self.variable(None, Vec::new());
            self.declare(scope, self.name_of(name), variable);
        }
    }

    /// What one of `count` names gets: its own value, or a result of the one call.
    fn value_at(&mut self, values: &[ExprId], index: usize, count: usize) -> Vec<ExprId> {
        match values {
            _ if values.len() == count => vec![values[index]],
            [one] => vec![self.add(Expr::Result(*one, index))],
            _ => Vec::new(),
        }
    }

    fn read_variables(&mut self, spec: Node, scope: ScopeId) -> Vec<(Name, VarId)> {
        let ty = self.type_ref(spec.child_by_field_name("type"), false);
        let values = self.read_list(spec.child_by_field_name("value"), scope);
        let names = self.names_of(spec);
        let count = names.len();
        let each = names.into_iter().enumerate().map(|(i, name)| {
            let values = self.value_at(&values, i, count);
            (name, self.variable(ty.clone(), values))
        });
        each.collect()
    }

    fn read_assignment(&mut self, node: Node, scope: ScopeId) {
        let values = self.read_list(node.child_by_field_name("right"), scope);
        let plain = node.child_by_field_name("operator").is_some_and(|o| self.text_of(o) == "=");
        let targets = node.child_by_field_name("left").map(named).unwrap_or_default();
        for (i, target) in targets.iter().enumerate() {
            let assigned = if plain { self.value_at(&values, i, targets.len()) } else { vec![UNKNOWN] };
            let name = self.name_of(*target);
            let local = self.find(scope, &name).filter(|_| target.kind() == "identifier");
            if let Some(local) = local {
                let ty = self.program.vars[local].ty.clone();
                let variable = self.variable(ty, assigned);
                self.assign(scope, name, variable);
            } else {
                let target = self.read_expr(*target, scope);
                self.file.assignments.extend(assigned.into_iter().map(|value| (target, value)));
            }
        }
    }

    // Expressions

    /// The values of an `expression_list` or an argument list.
    fn read_list(&mut self, list: Option<Node>, scope: ScopeId) -> Vec<ExprId> {
        let nodes = list.map(named).unwrap_or_default();
        nodes.into_iter().map(|node| self.read_value(node, scope)).collect()
    }

    fn read_value(&mut self, node: Node, scope: ScopeId) -> ExprId {
        let value = self.read_expr(node, scope);
        self.file.values.push(value);
        value
    }

    fn read_expr(&mut self, node: Node, scope: ScopeId) -> ExprId {
        if self.depth > MAX_DEPTH {
            return UNKNOWN;
        }
        self.depth += 1;
        let expr = self.expression(node, scope);
        self.depth -= 1;
        expr
    }

    fn expression(&mut self, node: Node, scope: ScopeId) -> ExprId {
        match node.kind() {
            "interpreted_string_literal" | "raw_string_literal" => {
                string_value(self.text_of(node)).map_or(UNKNOWN, |text| self.add(Expr::Text(text)))
            }
            "identifier" => {
                let name = self.name_of(node);
                let expr = match self.find(scope, &name) {
                    Some(variable) => Expr::Local(variable),
                    None => Expr::Name { dir: self.file.dir.clone(), name },
                };
                self.add(expr)
            }
            "parenthesized_expression" => named(node).first().map_or(UNKNOWN, |inner| self.read_expr(*inner, scope)),
            "unary_expression" => {
                let Some(operand) = node.child_by_field_name("operand") else { return UNKNOWN };
                let value = self.read_expr(operand, scope);
                let operator = node.child_by_field_name("operator").map(|o| self.text_of(o));
                if matches!(operator, Some("*" | "&")) { value } else { UNKNOWN }
            }
            "type_assertion_expression" => {
                node.child_by_field_name("operand").map_or(UNKNOWN, |operand| self.read_expr(operand, scope))
            }
            "binary_expression" => {
                let (Some(left), Some(right)) = (node.child_by_field_name("left"), node.child_by_field_name("right"))
                else {
                    return UNKNOWN;
                };
                let (left, right) = (self.read_expr(left, scope), self.read_expr(right, scope));
                let plus = node.child_by_field_name("operator").is_some_and(|o| self.text_of(o) == "+");
                if plus { self.add(Expr::Concat(left, right)) } else { UNKNOWN }
            }
            "selector_expression" => {
                let (Some(of), Some(field)) = (node.child_by_field_name("operand"), node.child_by_field_name("field"))
                else {
                    return UNKNOWN;
                };
                let name = self.name_of(field);
                let own = self.text_of(of);
                let package = (of.kind() == "identifier" && self.find(scope, own).is_none())
                    .then(|| self.imports.get(own).cloned())
                    .flatten();
                let expr = match package {
                    Some(pkg) => Expr::Imported { dir: self.file.dir.clone(), pkg, name },
                    None => Expr::Member { of: self.read_expr(of, scope), name },
                };
                self.add(expr)
            }
            "call_expression" => self.read_call(node, scope),
            "func_literal" => {
                let func = self.read_func(node, scope);
                self.add(Expr::Func(func))
            }
            "composite_literal" => self.read_literal(node, scope),
            _ => {
                for child in named(node) {
                    self.read_statement(child, scope, None);
                }
                UNKNOWN
            }
        }
    }

    fn read_call(&mut self, node: Node, scope: ScopeId) -> ExprId {
        let (Some(mut callee), Some(list)) =
            (node.child_by_field_name("function"), node.child_by_field_name("arguments"))
        else {
            return UNKNOWN;
        };
        if callee.kind() == "identifier" && self.text_of(callee) == "new" {
            let ty = self.type_ref(named(list).first().copied(), false);
            return ty.map_or(UNKNOWN, |ty| self.add(Expr::Struct { ty, fields: Vec::new() }));
        }
        // `register[T](r)`
        if callee.kind() == "index_expression" {
            callee = callee.child_by_field_name("operand").unwrap_or(callee);
        } else if callee.kind() == "type_instantiation_expression" {
            callee = callee.child_by_field_name("type").unwrap_or(callee);
        }
        let expr = self.read_expr(callee, scope);
        let args = self.read_list(Some(list), scope);
        // The member's own position: a chain has one route on each of its lines.
        let member = (callee.kind() == "selector_expression").then(|| callee.child_by_field_name("field")).flatten();
        let offset = member.unwrap_or(node).start_byte();
        let call = self.add(Expr::Call(Call { callee: expr, args, offset, within: self.within, next: None }));
        if let Expr::Member { of, .. } = self.program.exprs[expr]
            && let Expr::Call(before) = &mut self.program.exprs[of]
        {
            before.next = Some(call);
        }
        self.file.calls.push(call);
        call
    }

    fn read_literal(&mut self, node: Node, scope: ScopeId) -> ExprId {
        let ty = node.child_by_field_name("type");
        let elements = node.child_by_field_name("body").map(named).unwrap_or_default();
        let mut items = Vec::new();
        for (i, element) in elements.into_iter().enumerate() {
            let key = element.child_by_field_name("key").map(|key| self.name_of(key));
            let value = element.child_by_field_name("value").unwrap_or(element);
            // A `literal_element` holds the expression.
            let value = named(value).into_iter().next().filter(|_| value.kind() == "literal_element").unwrap_or(value);
            items.push((key.map_or(Key::Index(i), Key::Name), self.read_value(value, scope)));
        }
        if let Some(ty) = self.type_ref(ty, false) {
            let literal = self.add(Expr::Struct { ty, fields: items });
            self.file.literals.push(literal);
            return literal;
        }
        if ty.is_some_and(|ty| matches!(ty.kind(), "slice_type" | "array_type" | "implicit_length_array_type")) {
            return self.add(Expr::List(items.into_iter().map(|(_, value)| value).collect()));
        }
        UNKNOWN
    }
}

fn is_expression(kind: &str) -> bool {
    kind.ends_with("_expression")
        || matches!(
            kind,
            "identifier" | "interpreted_string_literal" | "raw_string_literal" | "func_literal" | "composite_literal"
        )
}
