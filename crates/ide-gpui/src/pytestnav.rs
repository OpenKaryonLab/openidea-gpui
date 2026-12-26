//! Navigate › Test in Python goes from a function or method to its test and back (`testNaming.ts`,
//! `methodPositionInOutline` of the web): `add` ↔ `test_add`, `TaskList` ↔ `TestTaskList`.

use ide_core::Pos;
use tree_sitter::Node;

/// A top-level function, or a method of a top-level class.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Method {
    name: String,
    class: Option<String>,
    /// Where the name is.
    at: Pos,
    lines: std::ops::RangeInclusive<u32>,
}

fn methods(text: &str) -> Vec<Method> {
    fn defs<'t>(block: Node<'t>, kind: &str) -> Vec<(Node<'t>, Node<'t>)> {
        let mut cursor = block.walk();
        block
            .named_children(&mut cursor)
            .filter_map(|whole| {
                let def = whole.child_by_field_name("definition").unwrap_or(whole);
                (def.kind() == kind).then_some((whole, def))
            })
            .collect()
    }
    let collect = |root: Node<'_>| {
        let mut out = Vec::new();
        let mut add = |block: Node<'_>, class: Option<&str>| {
            for (whole, def) in defs(block, "function_definition") {
                let Some(name) = def.child_by_field_name("name") else { continue };
                let line = name.start_position().row as u32;
                let start = name.start_byte() - name.start_position().column;
                out.push(Method {
                    name: text[name.byte_range()].to_owned(),
                    class: class.map(str::to_owned),
                    at: Pos::new(line, text[start..name.start_byte()].encode_utf16().count() as u32),
                    lines: whole.start_position().row as u32..=whole.end_position().row as u32,
                });
            }
        };
        add(root, None);
        for (_, class) in defs(root, "class_definition") {
            if let (Some(name), Some(body)) = (class.child_by_field_name("name"), class.child_by_field_name("body")) {
                add(body, Some(&text[name.byte_range()]));
            }
        }
        out
    };
    let python = ide_core::LanguageId::new("python");
    crate::literals::SYNTAX.with_parsed(&python, text, &|| false, |p| collect(p.tree.root_node())).unwrap_or_default()
}

/// The names to look for on the other side, best first, and the classes that may hold them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    names: Vec<String>,
    classes: Vec<String>,
}

/// What the function or method around `line` is called on the other side: in its tests, or with `from_test` in the
/// subject.
pub fn wanted(text: &str, line: u32, from_test: bool) -> Option<Wanted> {
    let method = methods(text).into_iter().find(|m| m.lines.contains(&line))?;
    let class = method.class.unwrap_or_default();
    let mut classes = Vec::new();
    let names = if from_test {
        classes.extend(class.strip_prefix("Test"));
        classes.extend(["Tests", "Test"].iter().filter_map(|s| class.strip_suffix(s)));
        match method.name.strip_prefix("test_")? {
            "" => return None,
            "init" => vec!["init".to_owned(), "__init__".to_owned()],
            name => vec![name.to_owned()],
        }
    } else {
        let name = if method.name == "__init__" { "init" } else { method.name.as_str() };
        vec![if name.starts_with("test_") { name.to_owned() } else { format!("test_{name}") }]
    };
    let classes = match from_test {
        true => classes.into_iter().filter(|c| !c.is_empty()).map(str::to_owned).collect(),
        false if class.is_empty() => Vec::new(),
        false => vec![format!("Test{class}"), format!("{class}Test")],
    };
    Some(Wanted { names, classes })
}

/// Where `text` declares what is wanted: in one of its classes, else as a function, else anywhere.
pub fn find(text: &str, wanted: &Wanted) -> Option<Pos> {
    let methods = methods(text);
    wanted.names.iter().find_map(|name| {
        let named: Vec<&Method> = methods.iter().filter(|m| m.name == *name).collect();
        let in_class = |class: &String| named.iter().find(|m| m.class.as_ref() == Some(class));
        let found = wanted.classes.iter().find_map(in_class);
        found.or_else(|| named.iter().find(|m| m.class.is_none())).or(named.first()).map(|m| m.at)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUBJECT: &str = "def add(a, b):\n    return a + b\n\n\nclass TaskList:\n    def __init__(self):\n        pass\n\n    @property\n    def size(self):\n        def inner():\n            pass\n        return 1\n";
    const TEST: &str = "def test_size():\n    pass\n\n\ndef test_add():\n    pass\n\n\nclass TestTaskList:\n    def test_init(self):\n        pass\n\n    async def test_size(self):\n        pass\n";

    #[test]
    fn a_method_and_its_test_find_each_other() {
        let to_test = |line| find(TEST, &wanted(SUBJECT, line, false).unwrap());
        assert_eq!(to_test(1), Some(Pos::new(4, 4)));
        assert_eq!(to_test(5), Some(Pos::new(9, 8)));
        // The decorator and a nested function belong to the method; its class comes before the function of that name.
        for line in [8, 9, 11] {
            assert_eq!(to_test(line), Some(Pos::new(12, 14)));
        }
        let to_subject = |line| find(SUBJECT, &wanted(TEST, line, true).unwrap());
        assert_eq!(to_subject(4), Some(Pos::new(0, 4)));
        assert_eq!(to_subject(9), Some(Pos::new(5, 8)));
        assert_eq!(to_subject(12), Some(Pos::new(9, 8)));
    }

    #[test]
    fn outside_a_method_there_is_nothing_to_find() {
        assert_eq!(wanted(SUBJECT, 3, false), None);
        assert_eq!(wanted("def helper():\n    pass\n", 0, true), None);
        assert_eq!(find("def test_other(): pass\n", &wanted(SUBJECT, 0, false).unwrap()), None);
    }
}
