//! GoLand's Update struct layout: orders the fields of a struct from the largest alignment to the smallest, which
//! leaves the least padding between them. Sizes are those of 64-bit platforms.

use super::rewrites::{Edit, all_children, ancestors};
use crate::{LanguageId, Syntax};
use std::collections::{HashMap, HashSet};
use tree_sitter::{Node, Tree};

#[derive(Clone, Copy, Debug)]
struct Layout {
    size: u64,
    align: u64,
}

const fn scalar(size: u64) -> Layout {
    Layout { size, align: size }
}

/// Strings, slices and interfaces are made of pointer-sized words.
const fn words(count: u64) -> Layout {
    Layout { size: count * 8, align: 8 }
}

fn predeclared(name: &str) -> Option<Layout> {
    Some(match name {
        "bool" | "byte" | "int8" | "uint8" => scalar(1),
        "int16" | "uint16" => scalar(2),
        "int32" | "uint32" | "rune" | "float32" => scalar(4),
        "int" | "uint" | "uintptr" | "int64" | "uint64" | "float64" => scalar(8),
        "complex64" => Layout { size: 8, align: 4 },
        "complex128" | "string" | "error" | "any" => words(2),
        _ => return None,
    })
}

/// Common standard library types, by import path; only those whose size is the same in every Go release.
fn standard(package: &str, name: &str) -> Option<Layout> {
    Some(match (package, name) {
        ("context", "Context") | ("io", "Reader" | "ReadCloser" | "Writer") | ("sync/atomic", "Value") => words(2),
        ("encoding/json", "RawMessage") | ("time", "Time") => words(3),
        ("sync", "Mutex") => Layout { size: 8, align: 4 },
        ("sync", "Once") => Layout { size: 12, align: 4 },
        ("sync", "RWMutex") => Layout { size: 24, align: 4 },
        ("sync/atomic", "Bool" | "Int32" | "Uint32") => scalar(4),
        ("sync/atomic", "Int64" | "Uint64" | "Pointer") => scalar(8),
        ("time", "Duration" | "Month" | "Weekday") => scalar(8),
        _ => return None,
    })
}

/// The layout of a struct with `fields` in this order; `None` for sizes no program has.
fn struct_layout(fields: impl IntoIterator<Item = Layout>) -> Option<Layout> {
    let (mut size, mut align, mut last) = (0u64, 1, None);
    for field in fields {
        size = size.checked_next_multiple_of(field.align)?.checked_add(field.size)?;
        align = align.max(field.align);
        last = Some(field.size);
    }
    // A pointer to an empty last field must not point past the struct.
    if size > 0 && last == Some(0) {
        size += 1;
    }
    Some(Layout { size: size.checked_next_multiple_of(align)?, align })
}

fn names(field: Node) -> Vec<Node> {
    let mut cursor = field.walk();
    field.children_by_field_name("name", &mut cursor).filter(Node::is_named).collect()
}

/// Sizes of the types written in one file. A type declared in another one has none.
struct FileTypes<'t> {
    text: &'t str,
    /// The types the declarations at the file's top level name; `None` for one declared in a function, which may
    /// hide one of another file, or not reach the struct.
    specs: HashMap<&'t str, Option<Node<'t>>>,
    imports: HashMap<&'t str, &'t str>,
    resolving: HashSet<&'t str>,
}

impl<'t> FileTypes<'t> {
    fn new(tree: &'t Tree, text: &'t str) -> Self {
        let mut types = FileTypes { text, specs: HashMap::new(), imports: HashMap::new(), resolving: HashSet::new() };
        let mut nodes = vec![tree.root_node()];
        while let Some(node) = nodes.pop() {
            let part = |field| node.child_by_field_name(field).map(|n: Node| &text[n.byte_range()]);
            match node.kind() {
                "type_spec" | "type_alias" => {
                    let top = node.parent().and_then(|d| d.parent()).is_some_and(|p| p.kind() == "source_file");
                    let ty = node.child_by_field_name("type").filter(|_| top);
                    types.specs.insert(part("name").unwrap_or_default(), ty);
                }
                "import_spec" => {
                    let path = part("path").unwrap_or_default().trim_matches(['"', '`']);
                    types.imports.insert(part("name").unwrap_or(path.rsplit('/').next().unwrap_or(path)), path);
                }
                _ => {}
            }
            nodes.extend(all_children(node).into_iter().rev());
        }
        types
    }

    /// The layout of all the names a field declares (`a, b int`).
    fn field(&mut self, field: Node<'t>) -> Option<Layout> {
        let count = names(field).len().max(1) as u64;
        let pointer = field.child(0).is_some_and(|c| c.kind() == "*");
        let layout = if pointer { words(1) } else { self.layout(field.child_by_field_name("type")?)? };
        Some(Layout { size: layout.size.checked_mul(count)?, align: layout.align })
    }

    fn layout(&mut self, ty: Node<'t>) -> Option<Layout> {
        match ty.kind() {
            "pointer_type" | "map_type" | "channel_type" | "function_type" => Some(words(1)),
            "slice_type" => Some(words(3)),
            "interface_type" => Some(words(2)),
            "parenthesized_type" => self.layout(ty.named_child(0)?),
            "array_type" => {
                // A constant's value isn't known here, and `010` is octal.
                let length = ty.child_by_field_name("length").filter(|l| l.kind() == "int_literal")?;
                let length = self.text[length.byte_range()].replace('_', "").to_lowercase();
                let count: u64 = match length.strip_prefix("0x") {
                    Some(hex) => u64::from_str_radix(hex, 16).ok()?,
                    None if length.len() > 1 && length.starts_with('0') => return None,
                    None => length.parse().ok()?,
                };
                let element = self.layout(ty.child_by_field_name("element")?)?;
                Some(Layout { size: element.size.checked_mul(count)?, align: element.align })
            }
            "struct_type" => {
                let list = ty.named_child(0)?;
                let fields = all_children(list).into_iter().filter(|n| n.kind() == "field_declaration");
                let layouts = fields.map(|f| self.field(f)).collect::<Option<Vec<_>>>()?;
                struct_layout(layouts)
            }
            "generic_type" => {
                self.layout(ty.child_by_field_name("type").filter(|base| base.kind() == "qualified_type")?)
            }
            "qualified_type" => {
                let part = |field| ty.child_by_field_name(field).map(|n| &self.text[n.byte_range()]);
                standard(self.imports.get(part("package")?)?, part("name")?)
            }
            "type_identifier" => self.named(ty),
            _ => None,
        }
    }

    fn named(&mut self, node: Node<'t>) -> Option<Layout> {
        let text = self.text;
        let name = &text[node.byte_range()];
        let is_parameter = ancestors(node).filter_map(|n| n.child_by_field_name("type_parameters")).any(|params| {
            all_children(params).into_iter().flat_map(names).any(|parameter| &text[parameter.byte_range()] == name)
        });
        if is_parameter {
            return None;
        }
        let ty = match self.specs.get(name) {
            None => return predeclared(name),
            Some(ty) => (*ty)?,
        };
        if !self.resolving.insert(name) {
            return None;
        }
        let layout = self.layout(ty);
        self.resolving.remove(name);
        layout
    }
}

/// The better field order of a struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructLayout {
    pub name: String,
    /// Where the type's name starts.
    pub at: usize,
    /// The struct's size in bytes now and with `edits`.
    pub before: u64,
    pub after: u64,
    pub edits: Vec<Edit>,
}

/// A field with the comments above and beside it, as whole lines.
struct FieldLines {
    range: std::ops::Range<usize>,
    layout: Layout,
}

fn field_lines<'t>(text: &str, body: Node<'t>, types: &mut FileTypes<'t>) -> Option<Vec<FieldLines>> {
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let line = |row: usize| {
        let end = starts.get(row + 1).map_or(text.len(), |next| next - 1);
        starts[row]..end
    };
    let blank = |row: usize| text[line(row)].trim().is_empty();
    let mut out = Vec::new();
    // The first line that a field can take, and the first one of the comments right above the next field.
    let (mut free, mut above) = (body.start_position().row + 1, None);
    for node in all_children(body) {
        let (first, last) = (node.start_position().row, node.end_position().row);
        match node.kind() {
            "{" | "}" | ";" | "\n" => {}
            "comment" => {
                if first < free {
                    // Beside the previous field.
                    if last >= free {
                        return None;
                    }
                } else {
                    if above.is_none() || blank(first - 1) {
                        above = Some(first);
                    }
                    free = last + 1;
                }
            }
            "field_declaration" => {
                let layout = types.field(node)?;
                // Fields that share a line can't change places by line, and a blank field is there for the layout.
                let leads = text[line(first).start..node.start_byte()].trim().is_empty();
                if !leads || first < free || names(node).iter().any(|n| &text[n.byte_range()] == "_") {
                    return None;
                }
                let start = above.filter(|_| !blank(first - 1)).unwrap_or(first);
                out.push(FieldLines { range: line(start).start..line(last).end, layout });
                (above, free) = (None, last + 1);
            }
            _ => return None,
        }
    }
    (body.end_position().row >= free).then_some(out)
}

/// The struct whose declaration has `at` between its start and its `{`: its name and fields.
fn struct_at(tree: &Tree, at: usize) -> Option<(Node<'_>, Node<'_>)> {
    let root = tree.root_node();
    let near = [root.descendant_for_byte_range(at, at), super::rewrites::innermost(tree, at, false)];
    near.into_iter().flatten().find_map(|node| {
        let decl = ancestors(node).find(|n| n.kind() == "type_declaration")?;
        let alone = decl.child(1).is_none_or(|c| c.kind() != "(");
        all_children(decl).into_iter().filter(|n| n.kind() == "type_spec").find_map(|spec| {
            let ty = spec.child_by_field_name("type").filter(|t| t.kind() == "struct_type")?;
            let body = ty.named_child(0)?;
            let from = if alone { decl } else { spec }.start_byte();
            (from <= at && at <= body.start_byte() + 1).then_some((spec.child_by_field_name("name")?, body))
        })
    })
}

fn layout_at(tree: &Tree, text: &str, at: usize) -> Option<StructLayout> {
    let (name, body) = struct_at(tree, at)?;
    if body.has_error() || !text[body.byte_range()].ends_with('}') {
        return None;
    }
    let fields = field_lines(text, body, &mut FileTypes::new(tree, text))?;
    // Empty fields first: at the end one would add padding. Equal ones keep their order.
    let mut sorted: Vec<&FieldLines> = fields.iter().collect();
    sorted.sort_by_key(|f| (f.layout.size > 0, std::cmp::Reverse(f.layout.align)));
    let before = struct_layout(fields.iter().map(|f| f.layout))?.size;
    let after = struct_layout(sorted.iter().map(|f| f.layout))?.size;
    let edits = fields
        .iter()
        .zip(sorted)
        .filter(|(slot, field)| slot.range != field.range)
        .map(|(slot, field)| (slot.range.clone(), text[field.range.clone()].to_owned()));
    (after < before).then(|| StructLayout {
        name: text[name.byte_range()].to_owned(),
        at: name.start_byte(),
        before,
        after,
        edits: edits.collect(),
    })
}

/// Which literals of a type list the values of the struct without field names.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FieldOrder {
    /// The struct itself, or a type that is one.
    Fields,
    /// The elements (or keys and values) written without a type are literals of these.
    Elements(Option<Box<FieldOrder>>, Option<Box<FieldOrder>>),
    /// What a type argument is used for isn't known, so any nested literal counts.
    Nested,
}

/// What a usage of a type means for the order of the struct's fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldOrderUse {
    None,
    /// Values without field names.
    Breaks,
    /// Another type made of it, whose name is at this offset.
    Derived(usize, FieldOrder),
}

fn literal(element: Option<Node>) -> Option<Node> {
    let element = element?;
    let inner = if element.kind() == "literal_element" { element.named_child(0)? } else { element };
    (inner.kind() == "literal_value").then_some(inner)
}

impl FieldOrder {
    /// The literals of `ty`, where the name at `at` stands for a type with the literals `self`.
    fn within(&self, ty: Option<Node>, at: usize) -> Option<FieldOrder> {
        let ty = ty.filter(|t| t.byte_range().contains(&at))?;
        let of = |field| self.within(ty.child_by_field_name(field), at).map(Box::new);
        let elements = |key: Option<Box<_>>, value: Option<Box<_>>| {
            (key.is_some() || value.is_some()).then_some(FieldOrder::Elements(key, value))
        };
        match ty.kind() {
            "pointer_type" | "parenthesized_type" => self.within(ty.named_child(0), at),
            "slice_type" | "array_type" | "implicit_length_array_type" => elements(None, of("element")),
            "map_type" => elements(of("key"), of("value")),
            "generic_type" if ty.child_by_field_name("type_arguments").is_some_and(|a| a.start_byte() <= at) => {
                Some(FieldOrder::Nested)
            }
            _ => Some(self.clone()),
        }
    }

    fn broken_by(&self, body: Node) -> bool {
        all_children(body).into_iter().filter(Node::is_named).any(|element| {
            let keyed = element.kind() == "keyed_element";
            let key = literal(element.child_by_field_name("key").filter(|_| keyed));
            let value = literal(if keyed { element.child_by_field_name("value") } else { Some(element) });
            match self {
                FieldOrder::Fields => !keyed && element.kind() != "comment",
                FieldOrder::Nested => key.is_some() || value.is_some(),
                FieldOrder::Elements(keys, values) => {
                    let breaks = |order: &Option<Box<FieldOrder>>, literal: Option<Node>| {
                        order.as_ref().zip(literal).is_some_and(|(order, literal)| order.broken_by(literal))
                    };
                    breaks(keys, key) || breaks(values, value)
                }
            }
        })
    }
}

fn use_at(tree: &Tree, at: usize, order: &FieldOrder) -> Option<FieldOrderUse> {
    let node = super::rewrites::innermost(tree, at, true)?;
    for node in ancestors(node) {
        match node.kind() {
            // The parser gave up here, on valid code too, so a literal would go unnoticed.
            "ERROR" => return None,
            "composite_literal" => {
                let body = node.child_by_field_name("body")?;
                if at < body.start_byte() {
                    let order = order.within(node.child_by_field_name("type"), at);
                    let breaks = order.is_some_and(|o| o.broken_by(body));
                    return Some(if breaks { FieldOrderUse::Breaks } else { FieldOrderUse::None });
                }
            }
            "struct_type" | "function_type" | "interface_type" | "type_parameter_list" | "block" => break,
            "type_spec" | "type_alias" => {
                let derived = order.within(node.child_by_field_name("type"), at);
                let name = node.child_by_field_name("name")?.start_byte();
                return Some(derived.map_or(FieldOrderUse::None, |order| FieldOrderUse::Derived(name, order)));
            }
            _ => {}
        }
    }
    Some(FieldOrderUse::None)
}

impl Syntax {
    /// The better field order of the Go struct declared at `at`, when it saves bytes.
    pub fn go_struct_layout(&self, text: &str, at: usize) -> Option<StructLayout> {
        self.analyze(&LanguageId::new("go"), text, |_, tree, text| layout_at(tree, text, at))
    }

    /// What the usage at `at` of a type with the literals `order` means; `None` where the code can't be read.
    pub fn go_field_order_use(&self, text: &str, at: usize, order: &FieldOrder) -> Option<FieldOrderUse> {
        self.analyze(&LanguageId::new("go"), text, |_, tree, _| use_at(tree, at, order))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix(source: &str) -> Option<(StructLayout, String)> {
        let at = source.find('|').unwrap();
        let mut text = source.replacen('|', "", 1);
        let fix = Syntax::new().go_struct_layout(&text, at)?;
        for (range, new) in fix.edits.iter().rev() {
            text.replace_range(range.clone(), new);
        }
        Some((fix, text))
    }

    fn source(fields: &[&str], rest: &str) -> String {
        let lines: String =
            fields.iter().map(|f| if f.is_empty() { "\n".into() } else { format!("\t{f}\n") }).collect();
        format!("package a\n\ntype T| struct {{\n{lines}}}\n{rest}")
    }

    fn sizes_with(fields: &[&str], rest: &str) -> Option<(u64, u64)> {
        fix(&source(fields, rest)).map(|(fix, _)| (fix.before, fix.after))
    }

    fn sizes(fields: &[&str]) -> Option<(u64, u64)> {
        sizes_with(fields, "")
    }

    fn reordered(fields: &[&str]) -> Vec<String> {
        let (_, text) = fix(&source(fields, "")).unwrap();
        let body = &text[text.find("{\n").unwrap() + 2..text.rfind("\n}").unwrap()];
        body.split('\n').map(|l| l.trim().to_owned()).collect()
    }

    #[test]
    fn fields_go_from_the_largest_alignment_when_that_saves_bytes() {
        assert_eq!(sizes(&["A byte", "B int32", "C byte"]), Some((12, 8)));
        assert_eq!(reordered(&["A byte", "B int32", "C byte"]), ["B int32", "A byte", "C byte"]);
        assert_eq!(
            reordered(&["A bool", "B string", "C int16", "D *T", "E uint16", "F bool"]),
            ["B string", "D *T", "C int16", "E uint16", "A bool", "F bool"]
        );
        assert_eq!(sizes(&["A int64", "B byte"]), None);
        assert_eq!(sizes(&["A byte", "B int64"]), None, "the padding would only move to the end");
        assert_eq!(sizes(&[]), None);
        assert_eq!(sizes(&["A int64", "B struct{}"]), Some((16, 8)), "Go pads an empty last field");
        assert_eq!(reordered(&["A int64", "B struct{}"]), ["B struct{}", "A int64"]);
        assert_eq!(sizes(&["A byte", "_ [3]byte", "B int64", "C byte"]), None);
    }

    #[test]
    fn sizes_of_types() {
        let between = |ty: &str, rest: &str| sizes_with(&["A byte", &format!("B {ty}"), "C byte"], rest);
        for ty in ["int", "uintptr", "float64", "map[string]int", "chan int", "func(a int) (int, error)", "*T"] {
            assert_eq!(between(ty, ""), Some((24, 16)), "{ty}");
        }
        for ty in ["string", "error", "any", "interface{ M() }", "complex128", "[2]int64", "[0x2]*T"] {
            assert_eq!(between(ty, ""), Some((32, 24)), "{ty}");
        }
        assert_eq!(between("[]byte", ""), Some((40, 32)));
        assert_eq!(between("complex64", ""), Some((16, 12)));
        assert_eq!(between("(int32)", ""), Some((12, 8)));
        assert_eq!(between("struct{ a int32; b bool }", ""), Some((16, 12)));
        assert_eq!(between("[0xffffffffffffffff]int64", ""), None);
        // Types of the file, which hide the predeclared ones.
        assert_eq!(sizes_with(&["A byte", "Kind", "C byte"], "type Kind int32\n"), Some((12, 8)));
        assert_eq!(sizes(&["A byte", "*pkg.Kind", "C byte"]), Some((24, 16)));
        assert_eq!(between("Kind", "type Kind = Other\ntype Other struct{ a, b int32 }\n"), Some((16, 12)));
        assert_eq!(between("int64", "type int64 byte\n"), None);
        assert_eq!(between("Kind", "func f() { type Kind int32 }\n"), None);
        for ty in ["Other", "pkg.Other", "[n]int64", "[010]int64", "List[int]", "T"] {
            assert_eq!(sizes(&["A byte", &format!("B {ty}"), "C byte", "D int32", "E byte"]), None, "{ty}");
        }
        let generic = "package a\n\ntype T|[P any, int64 any] struct {\n\tA byte\n\tB int64\n\tC byte\n}\n";
        assert!(fix(generic).is_none());
        assert_eq!(fix(&generic.replace("B int64", "B []P")).unwrap().0.after, 32);
    }

    #[test]
    fn standard_library_types_by_their_import() {
        let after = |import: &str, ty: &str| {
            let text = format!("package a\n\nimport {import}\n\ntype T| struct {{\n\tA bool\n\tB {ty}\n\tC bool\n}}\n");
            fix(&text).map(|(fix, _)| fix.after)
        };
        assert_eq!(after("\"sync\"", "sync.Mutex"), Some(12));
        assert_eq!(after("\"sync/atomic\"", "atomic.Pointer[T]"), Some(16));
        assert_eq!(after("clock \"time\"", "clock.Time"), Some(32));
        assert_eq!(after("\"example.com/time\"", "time.Time"), None);
    }

    #[test]
    fn comments_and_tags_move_with_their_field() {
        assert_eq!(
            reordered(&[
                "// A comes first.",
                "// Really.",
                "A byte `json:\"a\"` // a",
                "",
                "// Section.",
                "",
                "/* B",
                "",
                "is wide */",
                "B int32",
                "C, D bool /* c */",
                "// End.",
            ]),
            [
                "/* B",
                "",
                "is wide */",
                "B int32",
                "",
                "// Section.",
                "",
                "// A comes first.",
                "// Really.",
                "A byte `json:\"a\"` // a",
                "C, D bool /* c */",
                "// End.",
            ]
        );
        assert_eq!(
            reordered(&["A byte", "B struct {", "X int32", "}", "C byte"]),
            ["B struct {", "X int32", "}", "A byte", "C byte"]
        );
    }

    #[test]
    fn where_it_is_offered() {
        assert_eq!(sizes(&["A byte; B int32", "C byte"]), None);
        assert_eq!(sizes(&["A byte /* one", "two */", "B int32", "C byte"]), None);
        assert_eq!(sizes(&["A byte", "B int32 +", "C byte"]), None);
        assert!(fix("package a\n\ntype T| struct { A byte; B int32; C byte }\n").is_none());
        assert!(fix("package a\n\ntype T| struct {\n\tA byte\n\tB int32\n\tC byte\n").is_none());
        let body = "struct {\n\tA byte\n\tB int32\n\tC byte\n}";
        for head in ["|type T ", "type T |", "ty|pe T "] {
            assert!(fix(&format!("package a\n\n{head}{body}\n")).is_some(), "{head}");
        }
        assert!(fix(&format!("package a\n\ntype T {}\n", body.replace('{', "{|"))).is_some());
        assert!(fix(&format!("package a\n\ntype T {}\n", body.replace('A', "|A"))).is_none());
        let group = format!("package a\n\ntype (\n\tK int\n\tT| {body}\n\tU {body}\n)\n");
        assert_eq!(fix(&group).unwrap().0.name, "T");
        assert!(fix(&format!("package a\n\ntype (\n\tK| int\n\tT {body}\n)\n")).is_none());
    }

    /// Whether some literal in `code` depends on the field order of `T`, also through the types made of it.
    fn breaks(code: &str) -> Option<bool> {
        let text = format!("package a\n\n{code}\n");
        let syntax = Syntax::new();
        let mut queue = vec![("T".to_owned(), FieldOrder::Fields)];
        let mut found = false;
        while let Some((name, order)) = queue.pop() {
            for m in regex::Regex::new(&format!(r"\b{name}\b")).unwrap().find_iter(&text) {
                if text[..m.start()].ends_with("type ") {
                    continue;
                }
                match syntax.go_field_order_use(&text, m.start(), &order)? {
                    FieldOrderUse::None => {}
                    FieldOrderUse::Breaks => found = true,
                    FieldOrderUse::Derived(at, order) => queue.push((text[at..at + 1].to_owned(), order)),
                }
            }
        }
        Some(found)
    }

    #[test]
    fn literals_without_field_names_depend_on_the_order() {
        for code in [
            "var a = T{1, 2, 3}",
            "var a = &T{1, 2, 3}",
            "var a = []T{{A: 1}, {1, 2, 3}}",
            "var a = []*T{{1, 2, 3}}",
            "var a = [][2]T{{{1, 2, 3}}}",
            "var a = [...]T{{1, 2, 3}}",
            "var a = map[string]T{\"k\": {1, 2, 3}}",
            "var a = map[T]bool{{1, 2, 3}: true}",
            "var a = List[T]{{1, 2, 3}}",
            "var a = []any{T{1, 2, 3}}",
            "type U T\nvar a = U{1, 2, 3}",
            "type U map[string]T\nvar a = U{\"k\": {1, 2, 3}}",
            "type U map[T]bool\nvar a = U{{1, 2, 3}: true}",
            "type U map[T]T\nvar a = U{{A: 1}: {1, 2, 3}}",
            "type U []T\nvar a = []U{{{1, 2, 3}}}",
            "var a = Set[T]{{1, 2, 3}: true}",
            "type U []T\n\ntype V = U\nvar a = V{{1, 2, 3}}",
        ] {
            assert_eq!(breaks(code), Some(true), "{code}");
        }
        for code in [
            "var a = T{}",
            "var a = T{A: 1}",
            "var a = []T{{A: 1}, {}}",
            "var a = map[string]int{\"k\": len([]T{})}",
            "type U struct{ t T }\nvar a = U{x}",
            "func f(t T) []int { return []int{1, 2} }",
        ] {
            assert_eq!(breaks(code), Some(false), "{code}");
        }
        assert_eq!(breaks("var a = = T{1"), None);
    }
}
