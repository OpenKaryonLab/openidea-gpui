//! What IDEA colours apart from other variables and no language server says: Java's reassigned locals and
//! parameters, and the names a JavaScript module imports or exports.
//!
//! Reassigned follows IDEA's `ControlFlowUtil.isReassigned`: a parameter (method, lambda, catch, for-each,
//! pattern) counts once it is assigned at all; a local once a second assignment may follow the first, i.e. an
//! initialised local that is assigned again, two assignments outside exclusive branches, or one inside a loop the
//! local is declared outside of. `final` variables and try-with-resources resources never count. There is no
//! real control flow: `if (a) { x = 1; return; } x = 2;` is judged by its branches only.

use std::collections::{HashMap, HashSet};
use tree_sitter::{Node, Tree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VariableRole {
    ReassignedLocal,
    ReassignedParameter,
    /// Imported or exported by the module. A local of the same name has it too.
    Exported,
}

/// The roles by the start of the name: line and UTF-16 column.
pub type VariableRoles = HashMap<(u32, u32), VariableRole>;

pub(super) fn variable_roles(grammar: &str, tree: &Tree, text: &str) -> VariableRoles {
    let found = match grammar {
        "java" => reassigned(tree.root_node(), text),
        "javascript" | "typescript" | "tsx" => exported(tree.root_node(), text),
        _ => return VariableRoles::new(),
    };
    found.into_iter().map(|(node, role)| (start_of(node, text), role)).collect()
}

fn start_of(node: Node<'_>, text: &str) -> (u32, u32) {
    let (start, at) = (node.start_position(), node.start_byte());
    let column = text[at - start.column..at].encode_utf16().count();
    (start.row as u32, column as u32)
}

/// Calls `f` for every named node under `root`, parents first, and `leave` when the walk is done with it.
fn walk<'t>(root: Node<'t>, enter: &mut dyn FnMut(Node<'t>), leave: &mut dyn FnMut(Node<'t>)) {
    let mut cursor = root.walk();
    loop {
        if cursor.node().is_named() {
            enter(cursor.node());
        }
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.node().is_named() {
                leave(cursor.node());
            }
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

struct Variable<'t> {
    parameter: bool,
    initialized: bool,
    scope: Node<'t>,
    /// The declaration and every use.
    names: Vec<Node<'t>>,
    writes: Vec<Node<'t>>,
}

/// The variables by name; `None` is a name that hides outer ones and is never reassigned (a field, `final`).
struct Scope<'t, 's> {
    node: Node<'t>,
    names: HashMap<&'s str, Option<usize>>,
}

fn is_class_body(kind: &str) -> bool {
    matches!(kind, "class_body" | "interface_body" | "enum_body" | "annotation_type_body")
}

fn is_scope(kind: &str) -> bool {
    matches!(
        kind,
        "block"
            | "constructor_body"
            | "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "lambda_expression"
            | "for_statement"
            | "enhanced_for_statement"
            | "catch_clause"
            | "try_with_resources_statement"
            | "switch_block"
            | "switch_rule"
    )
}

fn is_final(declaration: Node<'_>, text: &str) -> bool {
    let mut cursor = declaration.walk();
    declaration
        .named_children(&mut cursor)
        .filter(|c| c.kind() == "modifiers")
        .any(|m| text[m.byte_range()].split_whitespace().any(|w| w == "final"))
}

/// The variable an identifier declares: whether it is a parameter, and its declaration. `Err` hides outer names.
fn declared(name: Node<'_>) -> Option<Result<(bool, Node<'_>), ()>> {
    let owner = name.parent()?;
    let is = |field: &str| owner.child_by_field_name(field) == Some(name);
    match owner.kind() {
        "variable_declarator" if is("name") => {
            let declaration = owner.parent()?;
            match declaration.kind() {
                "local_variable_declaration" => Some(Ok((false, declaration))),
                "spread_parameter" => Some(Ok((true, declaration))),
                _ => None,
            }
        }
        "formal_parameter" | "catch_formal_parameter" | "enhanced_for_statement" | "instanceof_expression"
            if is("name") =>
        {
            Some(Ok((true, owner)))
        }
        "lambda_expression" if is("parameters") => Some(Ok((true, owner))),
        "inferred_parameters" => Some(Ok((true, owner))),
        "type_pattern" | "record_pattern_component" if name.next_named_sibling().is_none() => Some(Ok((true, owner))),
        "resource" if is("name") => Some(Err(())),
        _ => None,
    }
}

fn fields<'s>(body: Node<'_>, text: &'s str) -> HashMap<&'s str, Option<usize>> {
    let mut out = HashMap::new();
    let mut add = |n: Option<Node<'_>>| {
        if let Some(n) = n {
            out.insert(&text[n.byte_range()], None);
        }
    };
    let mut parents = vec![body];
    while let Some(parent) = parents.pop() {
        let mut cursor = parent.walk();
        for member in parent.named_children(&mut cursor) {
            match member.kind() {
                "field_declaration" | "constant_declaration" => {
                    let mut names = member.walk();
                    member
                        .children_by_field_name("declarator", &mut names)
                        .for_each(|d| add(d.child_by_field_name("name")));
                }
                "enum_constant" => add(member.child_by_field_name("name")),
                "enum_body_declarations" => parents.push(member),
                _ => {}
            }
        }
    }
    if let Some(record) = body.parent().filter(|p| p.kind() == "record_declaration")
        && let Some(components) = record.child_by_field_name("parameters")
    {
        let mut cursor = components.walk();
        components.named_children(&mut cursor).for_each(|c| add(c.child_by_field_name("name")));
    }
    out
}

fn is_member_name(name: Node<'_>) -> bool {
    name.parent().is_some_and(|p| match p.kind() {
        "field_access" => p.child_by_field_name("field") == Some(name),
        "method_invocation" | "method_declaration" => p.child_by_field_name("name") == Some(name),
        _ => false,
    })
}

fn is_write(name: Node<'_>) -> bool {
    name.parent().is_some_and(|p| match p.kind() {
        "update_expression" => true,
        "assignment_expression" => p.child_by_field_name("left") == Some(name),
        _ => false,
    })
}

fn reassigned<'t>(root: Node<'t>, text: &str) -> Vec<(Node<'t>, VariableRole)> {
    let mut variables: Vec<Variable<'t>> = Vec::new();
    let scopes = std::cell::RefCell::new(Vec::<Scope<'t, '_>>::new());
    walk(
        root,
        &mut |node| {
            let mut scopes = scopes.borrow_mut();
            let kind = node.kind();
            if is_scope(kind) {
                scopes.push(Scope { node, names: HashMap::new() });
            } else if is_class_body(kind) {
                scopes.push(Scope { node, names: fields(node, text) });
            } else if kind == "identifier" {
                let name = &text[node.byte_range()];
                if let Some(declared) = declared(node) {
                    let Some(scope) = scopes.last_mut() else { return };
                    let variable = declared.ok().filter(|(_, d)| !is_final(*d, text)).map(|(parameter, _)| {
                        let initialized = node.parent().is_some_and(|p| p.child_by_field_name("value").is_some());
                        variables.push(Variable {
                            parameter,
                            initialized,
                            scope: scope.node,
                            names: vec![node],
                            writes: Vec::new(),
                        });
                        variables.len() - 1
                    });
                    scope.names.insert(name, variable);
                } else if let Some(Some(i)) = scopes.iter().rev().find_map(|s| s.names.get(name))
                    && !is_member_name(node)
                {
                    variables[*i].names.push(node);
                    if is_write(node) {
                        variables[*i].writes.push(node);
                    }
                }
            }
        },
        &mut |node| {
            if is_scope(node.kind()) || is_class_body(node.kind()) {
                scopes.borrow_mut().pop();
            }
        },
    );
    let mut out = Vec::new();
    for v in variables.iter().filter(|v| is_reassigned(v)) {
        let role = if v.parameter { VariableRole::ReassignedParameter } else { VariableRole::ReassignedLocal };
        out.extend(v.names.iter().map(|n| (*n, role)));
    }
    out
}

fn is_reassigned(v: &Variable<'_>) -> bool {
    if v.writes.is_empty() {
        return false;
    }
    v.parameter
        || v.initialized
        || v.writes.iter().any(|w| in_loop_below(*w, v.scope))
        || v.writes.iter().enumerate().any(|(i, a)| v.writes[i + 1..].iter().any(|b| !exclusive(*a, *b)))
}

fn in_loop_below(node: Node<'_>, scope: Node<'_>) -> bool {
    std::iter::successors(node.parent(), |n| n.parent())
        .take_while(|n| *n != scope)
        .any(|n| matches!(n.kind(), "while_statement" | "do_statement" | "for_statement" | "enhanced_for_statement"))
}

/// Whether at most one of the two writes can run: different branches of an `if`, `?:` or `switch`.
fn exclusive(a: Node<'_>, b: Node<'_>) -> bool {
    let path = |n| {
        let mut path: Vec<Node<'_>> = std::iter::successors(Some(n), |n: &Node<'_>| n.parent()).collect();
        path.reverse();
        path
    };
    let (path_a, path_b) = (path(a), path(b));
    let shared = path_a.iter().zip(&path_b).take_while(|(a, b)| a == b).count();
    let (Some(common), Some(&a), Some(&b)) =
        (shared.checked_sub(1).map(|i| path_a[i]), path_a.get(shared), path_b.get(shared))
    else {
        return false;
    };
    match common.kind() {
        // The condition runs before either branch.
        "if_statement" | "ternary_expression" => {
            common.child_by_field_name("condition").is_some_and(|condition| a != condition && b != condition)
        }
        "switch_block" => a.kind() == "switch_rule" || !falls_into(a, b),
        _ => false,
    }
}

/// Whether an old-style `case` group can run on into a later one: none from the first up to it ends in a jump.
fn falls_into(first: Node<'_>, second: Node<'_>) -> bool {
    std::iter::successors(Some(first), |n| n.next_named_sibling())
        .take_while(|n| *n != second)
        .filter(|n| n.kind() == "switch_block_statement_group")
        .all(|group| !last_statement(group).is_some_and(jumps))
}

fn last_statement(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|n| !n.is_extra()).last()
}

fn jumps(node: Node<'_>) -> bool {
    match node.kind() {
        "break_statement" | "continue_statement" | "return_statement" | "throw_statement" => true,
        "block" => last_statement(node).is_some_and(jumps),
        _ => false,
    }
}

/// The names a pattern binds, without those its default values use.
fn bindings<'s>(node: Node<'_>, text: &'s str, out: &mut HashSet<&'s str>) {
    match node.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => {
            out.insert(&text[node.byte_range()]);
        }
        "pair_pattern" => node.child_by_field_name("value").into_iter().for_each(|n| bindings(n, text, out)),
        "assignment_pattern" | "object_assignment_pattern" => {
            node.child_by_field_name("left").into_iter().for_each(|n| bindings(n, text, out));
        }
        "object_pattern" | "array_pattern" | "rest_pattern" => {
            let mut cursor = node.walk();
            node.named_children(&mut cursor).for_each(|n| bindings(n, text, out));
        }
        _ => {}
    }
}

fn exported<'t>(root: Node<'t>, text: &str) -> Vec<(Node<'t>, VariableRole)> {
    let mut names = HashSet::new();
    let mut cursor = root.walk();
    for statement in root.named_children(&mut cursor) {
        match statement.kind() {
            "import_statement" => walk(
                statement,
                &mut |n| {
                    // `import { a as b }` binds `b` only.
                    let renamed = n.parent().is_some_and(|p| {
                        p.kind() == "import_specifier" && p.child_by_field_name("alias").is_some_and(|alias| alias != n)
                    });
                    if n.kind() == "identifier" && !renamed {
                        names.insert(&text[n.byte_range()]);
                    }
                },
                &mut |_| {},
            ),
            "export_statement" => {
                if let Some(declaration) = statement.child_by_field_name("declaration") {
                    let mut children = declaration.walk();
                    for d in declaration.named_children(&mut children).filter(|d| d.kind() == "variable_declarator") {
                        d.child_by_field_name("name").into_iter().for_each(|n| bindings(n, text, &mut names));
                    }
                }
                if let Some(value) = statement.child_by_field_name("value") {
                    bindings(value, text, &mut names);
                }
                // `export { a } from "./m"` names another module's bindings.
                if statement.child_by_field_name("source").is_none() {
                    let mut children = statement.walk();
                    for clause in statement.named_children(&mut children).filter(|c| c.kind() == "export_clause") {
                        let mut specifiers = clause.walk();
                        for s in clause.named_children(&mut specifiers) {
                            s.child_by_field_name("name").into_iter().for_each(|n| bindings(n, text, &mut names));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if !names.is_empty() {
        walk(
            root,
            &mut |n| {
                let variable = matches!(
                    n.kind(),
                    "identifier" | "shorthand_property_identifier" | "shorthand_property_identifier_pattern"
                );
                if variable && names.contains(&text[n.byte_range()]) {
                    out.push((n, VariableRole::Exported));
                }
            },
            &mut |_| {},
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::Syntax;
    use super::*;
    use ide_core::LanguageId;

    /// `name@line` of every name with `role`, in the order of the text.
    fn names(lang: &str, text: &str, role: VariableRole) -> Vec<String> {
        let mut found: Vec<_> = Syntax::new()
            .variable_roles(&LanguageId::new(lang), text)
            .into_iter()
            .filter(|(_, r)| *r == role)
            .collect();
        found.sort_by_key(|(at, _)| *at);
        let name = |(line, col): (u32, u32)| {
            let units: Vec<u16> = text.lines().nth(line as usize).unwrap().encode_utf16().skip(col as usize).collect();
            let rest = String::from_utf16(&units).unwrap();
            let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
            format!("{}@{line}", &rest[..end])
        };
        found.into_iter().map(|(at, _)| name(at)).collect()
    }

    fn method(body: &str) -> String {
        format!("class A {{\n  int field = 0;\n  void m(int p, final int q) {{\n{body}\n  }}\n}}\n")
    }

    #[test]
    fn a_java_local_assigned_again_is_reassigned_everywhere_it_is_named() {
        let local = |body: &str| names("java", &method(body), VariableRole::ReassignedLocal);
        assert_eq!(local("int a = 1; a = 2; use(a);\nint b = 1; use(b);"), ["a@3", "a@3", "a@3"]);
        assert_eq!(local("int a; a = 1; use(a);"), Vec::<String>::new(), "its first value");
        assert_eq!(local("int a; a = 1;\na++;"), ["a@3", "a@3", "a@4"]);
        assert_eq!(local("int a; if (p > 0) a = 1; else a = 2;"), Vec::<String>::new(), "one of two branches");
        assert_eq!(local("int a; while (p > 0) { a = 1; }"), ["a@3", "a@3"]);
        assert_eq!(local("String s = \"\u{1F600}\"; int a = 1; a = 2;"), ["a@3", "a@3"], "columns are UTF-16");
        assert_eq!(local("this.field = 1; field = 2;"), Vec::<String>::new(), "fields do not count");
    }

    #[test]
    fn a_java_switch_is_exclusive_unless_a_case_falls_into_the_next() {
        let local = |body: &str| names("java", &method(body), VariableRole::ReassignedLocal).len();
        assert_eq!(local("int a; switch (p) { case 1: a = 1; break; default: a = 2; }"), 0);
        assert_eq!(local("int a; switch (p) { case 1: a = 1; default: a = 2; }"), 3);
        assert_eq!(local("int a; switch (p) { case 1 -> a = 1; default -> a = 2; }"), 0);
    }

    #[test]
    fn a_java_parameter_counts_once_it_is_assigned() {
        let parameter = |body: &str| names("java", &method(body), VariableRole::ReassignedParameter);
        assert_eq!(parameter("p = 1;"), ["p@2", "p@3"]);
        assert_eq!(parameter("use(p, q);"), Vec::<String>::new());
        assert_eq!(parameter("for (String s : all) { s = s.trim(); }"), ["s@3", "s@3", "s@3"]);
        assert_eq!(parameter("run(x -> { x = 1; });"), ["x@3", "x@3"]);
        assert_eq!(parameter("{ int p2 = 1; other.p = 2; }"), Vec::<String>::new());
    }

    #[test]
    fn a_module_marks_the_names_it_imports_or_exports() {
        let text = "import def, { a as b, c } from './m';\nexport const { x, y: z = 1 } = c;\nconst own = 1;\n\
                    const later = 2;\nexport { later as l };\nexport { gone } from './n';\nb(own, z, { x });\n";
        for lang in ["typescript", "javascript", "typescriptreact"] {
            assert_eq!(
                names(lang, text, VariableRole::Exported),
                ["def@0", "b@0", "c@0", "x@1", "z@1", "c@1", "later@3", "later@4", "b@6", "z@6", "x@6"],
                "{lang}"
            );
        }
        assert!(names("typescript", "const own = 1;\nown;\n", VariableRole::Exported).is_empty(), "a script");
    }
}
