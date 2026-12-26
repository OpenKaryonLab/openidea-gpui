//! The declaration Change Signature edits in Go: gopls rewrites a function and every call when its `func` keyword is
//! renamed to the new function type.

use super::lines::{LineIndex, byte_at};
use super::rewrites::{all_children, ancestors, sides};
use crate::{LanguageId, Syntax};
use ide_core::Pos;
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoFunction {
    pub name: String,
    /// Where its `func` keyword starts.
    pub keyword: Pos,
    /// Name and type of each parameter; blank ones are numbered (`_0`), as gopls does.
    pub parameters: Vec<(String, String)>,
    /// The results as written: `(Result, error)`, `error`, or empty.
    pub results: String,
}

impl Syntax {
    /// The function or method whose `func` keyword or name is at `pos`.
    pub fn go_function(&self, text: &str, pos: Pos) -> Option<GoFunction> {
        self.analyze(&LanguageId::new("go"), text, |_, tree, text| {
            let at = byte_at(text, pos)?;
            let on = |range: std::ops::Range<usize>| range.start <= at && at <= range.end;
            let (declaration, name) = sides(tree, at).into_iter().find_map(|node| {
                let found =
                    ancestors(node).find(|n| matches!(n.kind(), "function_declaration" | "method_declaration"))?;
                let name = found.child_by_field_name("name")?;
                (on(found.child(0)?.byte_range()) || on(name.byte_range())).then_some((found, name))
            })?;
            let mut parameters: Vec<(String, String)> = Vec::new();
            for group in all_children(declaration.child_by_field_name("parameters")?) {
                let variadic = group.kind() == "variadic_parameter_declaration";
                if !variadic && group.kind() != "parameter_declaration" {
                    continue;
                }
                let ty = format!(
                    "{}{}",
                    if variadic { "..." } else { "" },
                    &text[group.child_by_field_name("type")?.byte_range()]
                );
                let mut cursor = group.walk();
                let names: Vec<&str> =
                    group.children_by_field_name("name", &mut cursor).map(|n| &text[n.byte_range()]).collect();
                match names.as_slice() {
                    [] => parameters.push((String::new(), ty)),
                    names => parameters.extend(names.iter().map(|n| ((*n).to_owned(), ty.clone()))),
                }
            }
            let mut used: HashSet<String> = parameters.iter().map(|(name, _)| name.clone()).collect();
            let mut numbers = 0..;
            for (name, _) in parameters.iter_mut().filter(|(name, _)| name.is_empty() || name == "_") {
                *name = numbers.by_ref().map(|n| format!("_{n}")).find(|n| used.insert(n.clone()))?;
            }
            Some(GoFunction {
                name: text[name.byte_range()].to_owned(),
                keyword: LineIndex::new(text).pos(declaration.start_byte()),
                parameters,
                results: declaration
                    .child_by_field_name("result")
                    .map(|n| text[n.byte_range()].to_owned())
                    .unwrap_or_default(),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "package a\n\n// é func\nfunc (s *Store[T]) Load(path, mode string, _ int, f func(a int) (b error), xs ...int) (string, error) { return s.Load() }\n\nfunc F[T any](int, map[string]T) map[string]int { return nil }\nfunc g() {}\n";

    fn at(needle: &str, plus: u32) -> Option<GoFunction> {
        let byte = SOURCE.find(needle).unwrap();
        let mut pos = LineIndex::new(SOURCE).pos(byte);
        pos.col += plus;
        Syntax::new().go_function(SOURCE, pos)
    }

    fn named(all: &[(&str, &str)]) -> Vec<(String, String)> {
        all.iter().map(|(n, t)| ((*n).to_owned(), (*t).to_owned())).collect()
    }

    #[test]
    fn a_declaration_is_read_at_its_keyword_and_name() {
        let load = at("Load(path", 2).unwrap();
        assert_eq!(
            load,
            GoFunction {
                name: "Load".into(),
                keyword: Pos::new(3, 0),
                parameters: named(&[
                    ("path", "string"),
                    ("mode", "string"),
                    ("_0", "int"),
                    ("f", "func(a int) (b error)"),
                    ("xs", "...int")
                ]),
                results: "(string, error)".into(),
            }
        );
        assert_eq!(at("func (s", 4).as_ref(), Some(&load));
        let f = at("F[T", 1).unwrap();
        assert_eq!(
            (f.parameters, f.results.as_str()),
            (named(&[("_0", "int"), ("_1", "map[string]T")]), "map[string]int")
        );
        let g = at("g()", 0).unwrap();
        assert_eq!((g.parameters, g.results.as_str()), (Vec::new(), ""));
    }

    #[test]
    fn a_body_or_a_parameter_is_no_declaration() {
        assert_eq!(at("s.Load", 3), None);
        assert_eq!(at("path,", 1), None);
        assert_eq!(at("package", 1), None);
    }
}
