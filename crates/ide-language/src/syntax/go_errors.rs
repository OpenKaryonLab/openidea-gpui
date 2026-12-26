//! GoLand's error checks (`.rr`, `.varCheckError`): the `return` of the function around the caret, with zero values
//! beside the error.

use tree_sitter::{Node, Tree};

fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

/// The type `name` is declared as in this file.
fn declared_type<'t>(root: Node<'t>, text: &str, name: &str) -> Option<Node<'t>> {
    children(root)
        .into_iter()
        .filter(|n| n.kind() == "type_declaration")
        .flat_map(children)
        .find(|spec| spec.child_by_field_name("name").is_some_and(|n| &text[n.byte_range()] == name))?
        .child_by_field_name("type")
}

/// The zero value of a type, or `None` when it can't be told from this file; `seen` ends an invalid `type A A`.
fn zero_value(root: Node, text: &str, node: Node, seen: &mut Vec<String>) -> Option<String> {
    let source = &text[node.byte_range()];
    match node.kind() {
        "pointer_type" | "slice_type" | "map_type" | "channel_type" | "function_type" | "interface_type" => {
            return Some("nil".into());
        }
        "struct_type" | "array_type" => return Some(format!("{source}{{}}")),
        "parenthesized_type" => return zero_value(root, text, node.named_child(0)?, seen),
        _ => {}
    }
    let name = if node.kind() == "generic_type" { node.child_by_field_name("type")? } else { node };
    if name.kind() != "type_identifier" {
        return None;
    }
    let name = text[name.byte_range()].to_owned();
    if !seen.contains(&name)
        && let Some(declared) = declared_type(root, text, &name)
    {
        seen.push(name);
        let zero = zero_value(root, text, declared, seen)?;
        return Some(if zero.ends_with("{}") { format!("{source}{{}}") } else { zero });
    }
    let zero = match name.as_str() {
        "string" => "\"\"",
        "bool" => "false",
        "any" | "error" => "nil",
        "int" | "int8" | "int16" | "int32" | "int64" | "uint" | "uint8" | "uint16" | "uint32" | "uint64"
        | "uintptr" | "byte" | "rune" | "float32" | "float64" | "complex64" | "complex128" => "0",
        _ => return None,
    };
    Some(zero.into())
}

/// Result types of the function around `at`, one per value; `None` outside every function.
fn result_types<'t>(root: Node<'t>, at: usize) -> Option<Vec<Node<'t>>> {
    let mut node = root.descendant_for_byte_range(at.saturating_sub(1), at)?;
    let function = loop {
        let parent = node.parent()?;
        let body = matches!(parent.kind(), "function_declaration" | "method_declaration" | "func_literal")
            && parent.child_by_field_name("body") == Some(node);
        if body {
            break parent;
        }
        node = parent;
    };
    let Some(result) = function.child_by_field_name("result") else { return Some(Vec::new()) };
    if result.kind() != "parameter_list" {
        return Some(vec![result]);
    }
    let mut types = Vec::new();
    for parameter in children(result).into_iter().filter(|n| n.kind() == "parameter_declaration") {
        let names = parameter.children_by_field_name("name", &mut parameter.walk()).count();
        if let Some(node) = parameter.child_by_field_name("type") {
            types.extend(std::iter::repeat_n(node, names.max(1)));
        }
    }
    Some(types)
}

/// `return 0, \0` for the function around `at`, `\0` where the error goes; `*new(T)` is the zero value of any type.
pub(super) fn error_return(tree: &Tree, text: &str, at: usize) -> Option<String> {
    let root = tree.root_node();
    let types = result_types(root, at)?;
    let source = |node: &Node| text[node.byte_range()].to_owned();
    // Without a plain `error`, a type named like one (`*AppError`) takes it: `nil` there would hide the failure.
    let plain = types.iter().any(|t| source(t) == "error");
    let takes_error = |name: &str| {
        let lower = name.to_lowercase();
        if plain { name == "error" } else { lower.ends_with("err") || lower.ends_with("error") }
    };
    let values: Vec<String> = types
        .iter()
        .map(|node| {
            let name = source(node);
            if takes_error(&name) {
                return "\0".into();
            }
            zero_value(root, text, *node, &mut Vec::new()).unwrap_or_else(|| format!("*new({name})"))
        })
        .collect();
    Some(if values.is_empty() { "return".into() } else { format!("return {}", values.join(", ")) })
}

#[cfg(test)]
mod tests {
    use crate::Syntax;

    fn returned(signature: &str, rest: &str) -> Option<String> {
        let before = format!("package a\n\n{signature} {{\n\terr.rr");
        Syntax::new().go_error_return(&format!("{before}\n}}\n{rest}"), before.len()).map(|r| r.replace('\0', "err"))
    }

    #[test]
    fn the_other_results_get_their_zero_values() {
        for (signature, want) in [
            ("func f()", "return"),
            ("func f(open func() error)", "return"),
            ("func (s *S) f()", "return"),
            ("func (s *S) f(n int) (int, error)", "return 0, err"),
            ("func f() (string, bool, float64, any, error)", "return \"\", false, 0, nil, err"),
            (
                "func f() (*T, []T, map[string]T, chan T, func() T, interface{ M() }, error)",
                "return nil, nil, nil, nil, nil, nil, err",
            ),
            ("func f() (x, y int, err error)", "return 0, 0, err"),
            ("func f() ([2]int, struct{}, error)", "return [2]int{}, struct{}{}, err"),
            ("func f() (int, error) /* why */", "return 0, err"),
            ("func f() bool", "return false"),
            ("func f() (int, *AppError)", "return 0, err"),
            ("func f() (*ParseError, error)", "return nil, err"),
        ] {
            assert_eq!(returned(signature, "").as_deref(), Some(want), "{signature}");
        }
    }

    #[test]
    fn a_named_type_is_looked_up_in_the_file() {
        let types = "type P struct{ x int }\ntype (\n\tKind int\n\tQ = P\n\tBox[T any] struct{ v T }\n\tR interface{ M() }\n\tL L\n)\n";
        assert_eq!(
            returned("func f() (P, Q, Box[int], Kind, R, error)", types).as_deref(),
            Some("return P{}, Q{}, Box[int]{}, 0, nil, err")
        );
        // Struct or interface can't be told here; `*new(T)` compiles for both.
        assert_eq!(
            returned("func f[T any]() (T, io.Reader, Other, L, error)", types).as_deref(),
            Some("return *new(T), *new(io.Reader), *new(Other), *new(L), err")
        );
    }

    #[test]
    fn the_closest_function_counts() {
        let before = "package a\n\nfunc f() error {\n\trun(func() (int, error) {\n\terr.rr";
        let text = format!("{before}\n\t}})\n}}\n");
        assert_eq!(Syntax::new().go_error_return(&text, before.len()).as_deref(), Some("return 0, \0"));
        assert_eq!(Syntax::new().go_error_return("package a\n\nerr.rr", 17), None);
    }
}
