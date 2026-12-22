//! Calls that may be recursive: a Java method calling its own name. A server's definition decides which of them reach
//! the method itself and not an overload.

use crate::{LanguageId, Syntax};
use ide_core::Pos;
use tree_sitter::Node;

/// A call of the enclosing method's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaRecursion {
    /// The name in the call.
    pub call: Pos,
    /// The name in the declaration of the enclosing method.
    pub method: Pos,
    /// `Calc.f()` inside `Calc`: the qualifier and the name of the class, which a variable may shadow.
    pub qualifier: Option<(Pos, Pos)>,
}

impl Syntax {
    /// The calls of a Java `text` that name the method they are in, unqualified or qualified by `this` or the class,
    /// outside lambdas and nested classes.
    pub fn java_recursive_calls(&self, lang: &LanguageId, text: &str) -> Vec<JavaRecursion> {
        self.analyze(lang, text, |g, tree, text| {
            if g.spec.name != "java" {
                return None;
            }
            let mut out = Vec::new();
            let mut pending = vec![tree.root_node()];
            while let Some(node) = pending.pop() {
                if node.kind() == "method_invocation" {
                    out.extend(recursion(node, text));
                }
                let mut cursor = node.walk();
                pending.extend(node.named_children(&mut cursor));
            }
            out.sort_by_key(|r| (r.call.line, r.call.col));
            Some(out)
        })
        .unwrap_or_default()
    }
}

fn slice<'a>(text: &'a str, node: Node) -> &'a str {
    &text[node.byte_range()]
}

fn pos(node: Node, text: &str) -> Pos {
    let at = node.start_position();
    let line = &text[node.start_byte() - at.column..node.start_byte()];
    Pos::new(at.row as u32, line.encode_utf16().count() as u32)
}

fn ancestor<'t>(node: Node<'t>, wanted: impl Fn(&str) -> bool) -> Option<Node<'t>> {
    std::iter::successors(node.parent(), |n| n.parent()).find(|n| wanted(n.kind()))
}

fn recursion(call: Node, text: &str) -> Option<JavaRecursion> {
    let name = call.child_by_field_name("name")?;
    let method = ancestor(call, |k| k == "method_declaration" || k == "lambda_expression" || k.ends_with("_body"))?;
    let declared = method.child_by_field_name("name").filter(|_| method.kind() == "method_declaration")?;
    if slice(text, name) != slice(text, declared) {
        return None;
    }
    let class = ancestor(method, |k| {
        matches!(k, "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration")
            || k == "object_creation_expression"
    })
    .and_then(|c| c.child_by_field_name("name"));
    let qualifier = match call.child_by_field_name("object") {
        None => None,
        Some(object) => match slice(text, object).strip_suffix("this") {
            Some("") => None,
            // `Outer.this.f()` is another object unless it names the class itself.
            Some(outer) => {
                class.filter(|c| outer.trim_end_matches('.').trim() == slice(text, *c))?;
                None
            }
            None => {
                let class =
                    class.filter(|c| object.kind() == "identifier" && slice(text, object) == slice(text, *c))?;
                Some((pos(object, text), pos(class, text)))
            }
        },
    };
    // `Calc.super.f()` has a `super` child beside its object.
    let mut cursor = call.walk();
    if call.children(&mut cursor).any(|c| c.kind() == "super") {
        return None;
    }
    Some(JavaRecursion { call: pos(name, text), method: pos(declared, text), qualifier })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_of_the_enclosing_method_outside_lambdas_and_nested_classes() {
        let text = "class Calc {
  static int fact(int n) { return n < 2 ? 1 : /* é */ fact(n - 1); }
  int depth(Node n) { return 1 + this.depth(n.next); }
  static long fib(int n) { return Calc.fib(n - 1); }
  void walk(Calc other) { other.walk(this); super.walk(other); Calc.super.walk(other); }
  void later() { Runnable r = () -> later(); new Thread() { public void run() { later(); } }; }
  void ref() { Runnable r = this::ref; }
  void calls() { fact(3); }
  void inner() { Calc.this.inner(); Other.this.inner(); }
}
";
        let found = Syntax::new().java_recursive_calls(&LanguageId::new("java"), text);
        let col = |line: usize, part: &str| {
            let line = text.lines().nth(line).unwrap();
            line[..line.rfind(part).unwrap()].encode_utf16().count() as u32
        };
        let rows: Vec<_> = found.iter().map(|r| (r.call.line, r.call.col, r.qualifier.is_some())).collect();
        assert_eq!(
            rows,
            [
                (1, col(1, "fact(n"), false),
                (2, col(2, "depth(n"), false),
                (3, col(3, "fib(n"), true),
                (8, col(8, "inner(); O"), false),
            ]
        );
        assert_eq!(found[0].method, Pos::new(1, 13));
        assert_eq!(found[2].qualifier, Some((Pos::new(3, 34), Pos::new(0, 6))));
    }
}
