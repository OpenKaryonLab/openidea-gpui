//! The top-level modules a Python file imports, for syncing `requirements.txt` with the imports.

use crate::{LanguageId, Syntax};
use tree_sitter::Node;

impl Syntax {
    /// The top-level names of the absolute imports of a Python `text` (`a` for `import a.b` and
    /// `from a.b import c`), sorted and unique. Relative imports and `from __future__` are left
    /// out; imports inside functions, classes and `try` / `if` blocks count.
    pub fn python_top_level_imports(&self, text: &str) -> Vec<String> {
        let mut names = self
            .analyze(&LanguageId::new("python"), text, |_, tree, text| {
                let mut names = Vec::new();
                visit(tree.root_node(), text, &mut names);
                Some(names)
            })
            .unwrap_or_default();
        names.sort();
        names.dedup();
        names
    }
}

fn visit(node: Node, text: &str, names: &mut Vec<String>) {
    match node.kind() {
        "import_statement" => {
            let mut cursor = node.walk();
            for item in node.children_by_field_name("name", &mut cursor) {
                let name = if item.kind() == "aliased_import" { item.child_by_field_name("name") } else { Some(item) };
                names.extend(name.and_then(|n| root_of(n, text)));
            }
            return;
        }
        "import_from_statement" => {
            names.extend(node.child_by_field_name("module_name").and_then(|n| root_of(n, text)));
            return;
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        visit(child, text, names);
    }
}

/// The first segment of a dotted name; `None` for a relative import.
fn root_of(node: Node, text: &str) -> Option<String> {
    if node.kind() != "dotted_name" {
        return None;
    }
    let name = text.get(node.byte_range())?.split('.').next()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn imports(text: &str) -> Vec<String> {
        Syntax::new().python_top_level_imports(text)
    }

    #[test]
    fn absolute_imports_by_top_level_name() {
        let text = "\
import os, sys.path as p
import requests.adapters
from yaml import safe_load
from . import sibling
from ..pkg import other
from __future__ import annotations
from numpy.linalg import (
    norm,
)

def f():
    import bs4
    try:
        import ujson as json
    except ImportError:
        import json

class C:
    from dataclasses import dataclass

x = 'import not_an_import'
# import commented
";
        assert_eq!(imports(text), ["bs4", "dataclasses", "json", "numpy", "os", "requests", "sys", "ujson", "yaml"]);
    }

    #[test]
    fn broken_text_still_lists_what_parses() {
        assert_eq!(imports("import a\nimport b\nx = (\n"), ["a", "b"]);
        assert!(imports("").is_empty());
    }
}
