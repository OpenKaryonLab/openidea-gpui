//! Generate Missing Actuals: the `actual` text of a Kotlin `expect` declaration, over the tree-sitter tree. Modifiers,
//! visibility, annotations, type parameters, receivers, parameter names and types and the return type are kept, default
//! values and KDoc are dropped, and bodies are `TODO("Not yet implemented")`. Offsets are byte offsets.

use super::kotlin_refactor::{child_kind, contains_word, is_type, line_indent, named_children, text_of};
use crate::{LanguageId, Syntax};
use std::ops::Range;
use tree_sitter::{Node, Tree};

const TODO: &str = "TODO(\"Not yet implemented\")";

type Edits = Vec<(Range<usize>, String)>;

/// The `actual` counterpart of the `expect` declaration at the caret.
#[derive(Clone, Debug, PartialEq)]
pub struct ActualStub {
    pub name: String,
    /// The row (0-based) of the declaration's name in the expect file.
    pub row: u32,
    /// The package of the expect file, empty for none.
    pub package: String,
    /// The declaration, ending in a newline.
    pub text: String,
    /// The `import` lines of the expect file that the stub uses (star imports always).
    pub imports: Vec<String>,
}

fn expect_range(decl: Node, text: &str) -> Option<Range<usize>> {
    let modifiers = child_kind(decl, "modifiers")?;
    let mut cursor = modifiers.walk();
    modifiers.children(&mut cursor).find(|c| text_of(*c, text) == "expect").map(|c| c.byte_range())
}

fn has_modifier(decl: Node, text: &str, word: &str) -> bool {
    child_kind(decl, "modifiers").is_some_and(|m| text_of(m, text).split_whitespace().any(|w| w == word))
}

/// `expect` becomes `actual`; a member of an expect class gets the modifier after its own.
fn mark_actual(decl: Node, text: &str, edits: &mut Edits) {
    if let Some(range) = expect_range(decl, text) {
        edits.push((range, "actual".into()));
    } else if let Some(m) = child_kind(decl, "modifiers") {
        edits.push((m.end_byte()..m.end_byte(), " actual".into()));
    } else {
        edits.push((decl.start_byte()..decl.start_byte(), "actual ".into()));
    }
}

/// Removes ` = value` of every parameter (or class parameter) in `n`.
fn drop_defaults(n: Node, edits: &mut Edits) {
    let mut cursor = n.walk();
    for eq in n.children(&mut cursor).filter(|c| c.kind() == "=") {
        if let (Some(before), Some(value)) = (eq.prev_sibling(), eq.next_sibling()) {
            edits.push((before.end_byte()..value.end_byte(), String::new()));
        }
    }
}

fn has_child(n: Node, kind: &str) -> bool {
    let mut cursor = n.walk();
    n.children(&mut cursor).any(|c| c.kind() == kind)
}

fn render(n: Node, text: &str, in_interface: bool) -> Result<String, String> {
    let label = |what: &str| format!("{what} can't be written as an actual");
    if n.has_error() {
        return Err("The declaration has a syntax error".into());
    }
    let indent = line_indent(text, n.start_byte());
    let mut edits: Edits = Vec::new();
    mark_actual(n, text, &mut edits);
    match n.kind() {
        "function_declaration" => {
            let list =
                child_kind(n, "function_value_parameters").ok_or_else(|| label("A function without parameters"))?;
            drop_defaults(list, &mut edits);
            if !in_interface && !has_modifier(n, text, "abstract") {
                let returns = named_children(n)
                    .into_iter()
                    .skip_while(|c| c.id() != list.id())
                    .skip(1)
                    .take_while(|c| c.kind() != "function_body")
                    .any(|c| is_type(c.kind()));
                let body = if returns { format!("= {TODO}") } else { format!("{{ {TODO} }}") };
                match child_kind(n, "function_body") {
                    Some(b) => edits.push((b.byte_range(), body)),
                    None => edits.push((n.end_byte()..n.end_byte(), format!(" {body}"))),
                }
            }
        }
        "property_declaration" => {
            if !in_interface && !has_modifier(n, text, "abstract") {
                let from = child_kind(n, "modifiers").map_or(n.start_byte(), |m| m.end_byte());
                let mutable = text[from..n.end_byte()].split_whitespace().next() == Some("var");
                let mut accessors = format!("\n{indent}    get() = {TODO}");
                if mutable {
                    accessors.push_str(&format!("\n{indent}    set(value) {{ {TODO} }}"));
                }
                edits.push((n.end_byte()..n.end_byte(), accessors));
            }
        }
        "class_declaration" | "object_declaration" | "companion_object" => {
            let interface = has_child(n, "interface");
            if let Some(ctor) = child_kind(n, "primary_constructor") {
                if let Some(params) = child_kind(ctor, "class_parameters") {
                    named_children(params).into_iter().for_each(|p| drop_defaults(p, &mut edits));
                }
                let mut cursor = ctor.walk();
                let keyword = ctor.children(&mut cursor).find(|c| c.kind() == "constructor");
                match keyword {
                    Some(k) => edits.push((k.start_byte()..k.start_byte(), "actual ".into())),
                    None if child_kind(ctor, "modifiers").is_some() => {
                        return Err(label("A constructor with modifiers but no `constructor` keyword"));
                    }
                    None => edits.push((ctor.start_byte()..ctor.start_byte(), " actual constructor".into())),
                }
            }
            let class_body = child_kind(n, "class_body").or_else(|| child_kind(n, "enum_class_body"));
            if let Some(b) = class_body {
                edits.push((b.byte_range(), body(b, text, &indent, interface)?));
            }
        }
        other => return Err(label(&format!("`{other}`"))),
    }
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = text_of(n, text).to_owned();
    for (r, t) in edits {
        out.replace_range(r.start - n.start_byte()..r.end - n.start_byte(), &t);
    }
    Ok(out)
}

/// The body of a class: enum entries first, then the members, each written as an actual.
fn body(b: Node, text: &str, indent: &str, interface: bool) -> Result<String, String> {
    let mut entries = Vec::new();
    let mut members = Vec::new();
    for c in named_children(b) {
        match c.kind() {
            k if k.ends_with("comment") => {}
            "enum_entry" => entries.push(text_of(c, text).to_owned()),
            "function_declaration"
            | "property_declaration"
            | "class_declaration"
            | "object_declaration"
            | "companion_object" => {
                let own = line_indent(text, c.start_byte());
                let own = if own.is_empty() { format!("{indent}    ") } else { own };
                members.push((own, render(c, text, interface)?));
            }
            other => return Err(format!("`{other}` in a class body can't be written as an actual")),
        }
    }
    if entries.is_empty() && members.is_empty() {
        return Ok("{}".into());
    }
    let mut out = String::from("{\n");
    let inner = format!("{indent}    ");
    for (i, entry) in entries.iter().enumerate() {
        let end = if i + 1 < entries.len() {
            ","
        } else if members.is_empty() {
            ""
        } else {
            ";"
        };
        out.push_str(&format!("{inner}{entry}{end}\n"));
    }
    for (i, (own, member)) in members.iter().enumerate() {
        if i > 0 || !entries.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("{own}{member}\n"));
    }
    out.push_str(indent);
    out.push('}');
    Ok(out)
}

fn import_used(import: &str, stub: &str) -> bool {
    let Some(path) = import.strip_prefix("import").map(str::trim) else { return false };
    if path.ends_with(".*") {
        return true;
    }
    let last = match path.rsplit_once(" as ") {
        Some((_, alias)) => alias.trim(),
        None => path.rsplit('.').next().unwrap_or(path),
    };
    contains_word(stub, last.trim_matches('`'))
}

fn stub(tree: &Tree, text: &str, at: usize) -> Result<Option<ActualStub>, String> {
    let root = tree.root_node();
    let decl = named_children(root).into_iter().find(|d| {
        matches!(d.kind(), "function_declaration" | "property_declaration" | "class_declaration" | "object_declaration")
            && d.start_byte() <= at
            && at <= d.end_byte()
            && expect_range(*d, text).is_some()
    });
    let Some(decl) = decl else { return Ok(None) };
    let name = decl
        .child_by_field_name("name")
        .or_else(|| child_kind(decl, "variable_declaration").and_then(|v| child_kind(v, "identifier")))
        .ok_or("The declaration has no name")?;
    let mut rendered = render(decl, text, false)?;
    rendered.push('\n');
    let imports = named_children(root)
        .into_iter()
        .filter(|c| c.kind() == "import")
        .map(|c| text_of(c, text).trim().trim_end_matches(';').trim().to_owned())
        .filter(|i| import_used(i, &rendered))
        .collect();
    let package = child_kind(root, "package_header")
        .map(|p| text_of(p, text).trim().trim_start_matches("package").trim().to_owned())
        .unwrap_or_default();
    Ok(Some(ActualStub {
        name: text_of(name, text).to_owned(),
        row: name.start_position().row as u32,
        package,
        text: rendered,
        imports,
    }))
}

impl Syntax {
    /// The `actual` stub of the top-level `expect` declaration holding `at` in a Kotlin `text`: None when there is
    /// none, an error with the reason when it can't be written safely.
    pub fn kotlin_actual_stub(&self, lang: &LanguageId, text: &str, at: usize) -> Result<Option<ActualStub>, String> {
        if lang.as_str() != "kotlin" {
            return Ok(None);
        }
        self.analyze(lang, text, |_, tree, text| Some(stub(tree, text, at))).unwrap_or(Ok(None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_at(text: &str, needle: &str) -> Result<Option<ActualStub>, String> {
        Syntax::new().kotlin_actual_stub(&LanguageId::new("kotlin"), text, text.find(needle).unwrap())
    }

    fn text_at(text: &str, needle: &str) -> String {
        stub_at(text, needle).unwrap().unwrap().text
    }

    #[test]
    fn a_function_keeps_its_generics_and_loses_its_defaults() {
        let text = "package a\n\n/** Sorts. */\ninternal expect fun <T : Comparable<T>> List<T>.sorted(limit: Int = 3, by: String): T\n";
        let stub = stub_at(text, "sorted").unwrap().unwrap();
        assert_eq!(
            stub.text,
            "internal actual fun <T : Comparable<T>> List<T>.sorted(limit: Int, by: String): T = TODO(\"Not yet implemented\")\n"
        );
        assert_eq!((stub.name.as_str(), stub.row, stub.package.as_str()), ("sorted", 3, "a"));
    }

    #[test]
    fn a_function_without_a_return_type_gets_a_block_body() {
        assert_eq!(
            text_at("expect fun log(msg: String)\n", "log"),
            "actual fun log(msg: String) { TODO(\"Not yet implemented\") }\n"
        );
    }

    #[test]
    fn a_property_gets_accessors() {
        assert_eq!(
            text_at("expect val name: String\n", "name"),
            "actual val name: String\n    get() = TODO(\"Not yet implemented\")\n"
        );
        assert_eq!(
            text_at("expect var mode: Int\n", "mode"),
            "actual var mode: Int\n    get() = TODO(\"Not yet implemented\")\n    set(value) { TODO(\"Not yet implemented\") }\n"
        );
    }

    #[test]
    fn a_class_gets_actual_members_and_constructor() {
        let text = "expect class Clock(val zone: String = \"UTC\") {\n    fun now(): Long\n    val label: String\n}\n";
        assert_eq!(
            text_at(text, "Clock"),
            "actual class Clock actual constructor(val zone: String) {\n    actual fun now(): Long = TODO(\"Not yet implemented\")\n\n    actual val label: String\n        get() = TODO(\"Not yet implemented\")\n}\n"
        );
    }

    #[test]
    fn interface_and_abstract_members_stay_without_a_body() {
        let text = "expect interface Source {\n    fun read(): String\n}\n";
        assert_eq!(text_at(text, "Source"), "actual interface Source {\n    actual fun read(): String\n}\n");
        let text = "expect abstract class Base {\n    abstract fun run()\n}\n";
        assert_eq!(text_at(text, "Base"), "actual abstract class Base {\n    abstract actual fun run()\n}\n");
    }

    #[test]
    fn enum_entries_are_kept() {
        let text = "expect enum class Level { LOW, HIGH }\n";
        assert_eq!(text_at(text, "Level"), "actual enum class Level {\n    LOW,\n    HIGH\n}\n");
    }

    #[test]
    fn only_the_imports_the_stub_uses_are_kept() {
        let text =
            "import a.b.Used\nimport a.b.Unused\nimport c.*\nimport d.E as Alias\n\nexpect fun f(x: Used, y: Alias)\n";
        assert_eq!(
            stub_at(text, "f(").unwrap().unwrap().imports,
            ["import a.b.Used", "import c.*", "import d.E as Alias"]
        );
    }

    #[test]
    fn what_cannot_be_written_safely_is_refused() {
        let text = "expect class A {\n    constructor(x: Int)\n}\n";
        assert!(stub_at(text, "A").unwrap_err().contains("secondary_constructor"));
        assert_eq!(stub_at("fun plain() {}\n", "plain").unwrap(), None);
    }
}
