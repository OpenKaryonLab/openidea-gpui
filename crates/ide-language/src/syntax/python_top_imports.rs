//! The modules a Python file imports, for syncing `requirements.txt` with the imports.

use crate::{LanguageId, Syntax};
use tree_sitter::Node;

impl Syntax {
    /// The dotted names of the absolute imports of a Python `text`, sorted and unique: `a.b.c` for `import a.b.c`,
    /// and `a.b.c` for `from a.b import c` (`c` may be a name, not a module: the caller shortens it). Relative
    /// imports, `from __future__` and `__main__` are left out; imports inside functions, classes and `try` / `if`
    /// blocks count.
    pub fn python_imports(&self, text: &str) -> Vec<String> {
        let mut names = self
            .analyze(&LanguageId::new("python"), text, |_, tree, text| {
                let mut names = Vec::new();
                visit(tree.root_node(), text, &mut names);
                Some(names)
            })
            .unwrap_or_default();
        names.retain(|n| n.split('.').next() != Some("__main__"));
        names.sort();
        names.dedup();
        names
    }
}

fn visit(root: Node, text: &str, names: &mut Vec<String>) {
    let mut cursor = root.walk();
    'walk: loop {
        let node = cursor.node();
        let nested = match node.kind() {
            "import_statement" => {
                imported(node, text, names);
                false
            }
            "import_from_statement" => {
                imported_from(node, text, names);
                false
            }
            _ => true,
        };
        if nested && cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                continue 'walk;
            }
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

fn imported_name(item: Node<'_>) -> Option<Node<'_>> {
    if item.kind() == "aliased_import" { item.child_by_field_name("name") } else { Some(item) }
}

fn imported(node: Node, text: &str, names: &mut Vec<String>) {
    let mut cursor = node.walk();
    for item in node.children_by_field_name("name", &mut cursor) {
        names.extend(imported_name(item).and_then(|n| dotted(n, text)));
    }
}

fn imported_from(node: Node, text: &str, names: &mut Vec<String>) {
    let Some(module) = node.child_by_field_name("module_name").and_then(|n| dotted(n, text)) else { return };
    let mut cursor = node.walk();
    let mut any = false;
    for item in node.children_by_field_name("name", &mut cursor) {
        if let Some(name) = imported_name(item).and_then(|n| dotted(n, text)) {
            names.push(format!("{module}.{name}"));
            any = true;
        }
    }
    if !any {
        names.push(module);
    }
}

/// A dotted name without its whitespace; `None` for a relative import.
fn dotted(node: Node, text: &str) -> Option<String> {
    if node.kind() != "dotted_name" {
        return None;
    }
    let name: String = text.get(node.byte_range())?.chars().filter(|c| !c.is_whitespace()).collect();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn imports(text: &str) -> Vec<String> {
        Syntax::new().python_imports(text)
    }

    #[test]
    fn absolute_imports_as_dotted_names() {
        let text = "\
import os, sys.path as p
import requests.adapters
from yaml import safe_load
from . import sibling
from ..pkg import other
from __future__ import annotations
from google.cloud import storage as gcs
from numpy.linalg import (
    norm,
)
from wild import *
import __main__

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
        assert_eq!(
            imports(text),
            [
                "bs4",
                "dataclasses.dataclass",
                "google.cloud.storage",
                "json",
                "numpy.linalg.norm",
                "os",
                "requests.adapters",
                "sys.path",
                "ujson",
                "wild",
                "yaml.safe_load"
            ]
        );
    }

    #[test]
    fn broken_text_still_lists_what_parses() {
        assert_eq!(imports("import a\nimport b\nx = (\n"), ["a", "b"]);
        assert!(imports("").is_empty());
    }
}
