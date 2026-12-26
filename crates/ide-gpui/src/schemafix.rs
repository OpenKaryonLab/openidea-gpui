//! Add missing properties in Show Context Actions (Alt+Enter), for the properties a JSON Schema requires. The JSON and
//! YAML servers report them but offer no fix. A property is added the way the server completes its name in that object:
//! with quotes, the brackets of its type, its default, the properties it requires.

use crate::editor::DocView;
use crate::literals::SYNTAX;
use crate::lsp::{Intel, Provider, offset_of, pos_at};
use crate::pyintent::stamp;
use crate::snippet;
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_lsp::types::CompletionItem;
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use tree_sitter::Node;

/// Bigger files are not parsed for a fix.
const MAX_BYTES: usize = 1 << 20;
const NAMES_SHOWN: usize = 3;

pub fn applies(language: &str) -> bool {
    matches!(language, "json" | "jsonc" | "yaml")
}

/// The property a problem of the JSON or YAML server says is missing. `"a | b"` stands for either of two properties, so
/// it names none to add.
fn missing(message: &str) -> Option<&str> {
    let name = message.strip_prefix("Missing property \"")?.strip_suffix("\".")?;
    (!name.is_empty() && !name.contains(" | ")).then_some(name)
}

/// Where the properties missing from one object go.
struct Place {
    /// Names the object already has.
    has: HashSet<String>,
    /// Where in the object the server completes property names; `None` when it has no such place.
    ask: Option<usize>,
    /// The text replaced: `head`, then each property after `lead` with `between` in between, then `tail`.
    range: Range<usize>,
    head: String,
    lead: String,
    between: &'static str,
    tail: String,
    /// Written for a value the snippet leaves empty.
    empty_value: &'static str,
    kind: Kind,
}

enum Kind {
    Json {
        indent: String,
        unit: String,
    },
    Yaml {
        indent: String,
        /// The mapping is a list item with one key, where the server garbles the further lines of a property.
        key_only: bool,
    },
}

/// `text` written so that a snippet stands for it.
fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\").replace('$', "\\$").replace('}', "\\}")
}

fn quoted(name: &str) -> String {
    serde_json::to_string(name).unwrap_or_default()
}

fn line_indent(text: &str, at: usize) -> &str {
    let line = &text[text[..at].rfind('\n').map_or(0, |i| i + 1)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

impl Place {
    /// The snippet of a property, from the one the server completes (`None`: it completes none).
    fn snippet(&self, name: &str, completed: Option<String>) -> String {
        match &self.kind {
            Kind::Json { indent, unit } => {
                let key = escaped(&quoted(name));
                let property = match &completed {
                    Some(completed) => completed.strip_suffix(',').unwrap_or(completed),
                    None => &key,
                };
                if snippet::text(property) == snippet::text(&key) {
                    return format!("{key}: $1");
                }
                let mut lines = property.split('\n');
                let mut out = lines.next().unwrap_or_default().to_owned();
                for line in lines {
                    let rest = line.trim_start_matches('\t');
                    out.push_str(&format!("\n{indent}{}{rest}", unit.repeat(line.len() - rest.len())));
                }
                out
            }
            Kind::Yaml { indent, key_only } => {
                let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-');
                let mut property = completed.unwrap_or_else(|| match name.chars().all(plain) {
                    true => name.to_owned(),
                    false => escaped(&quoted(name)),
                });
                // yaml-language-server fails to write out some defaults and constants that contain objects.
                let open = property.rfind("${").is_some_and(|at| !property[at..].contains('}'));
                let first = property.find('\n').unwrap_or(property.len());
                if *key_only || open || property.contains("[object Object]") {
                    property.truncate(first);
                } else if property.rfind('\n').is_some_and(|at| property[at..].trim().is_empty()) {
                    // An array or object default ends with a line break.
                    property.truncate(property.trim_end().len().max(first));
                }
                let has_colon = property
                    .match_indices(':')
                    .any(|(at, _)| property[at + 1..].chars().next().is_none_or(char::is_whitespace));
                if !has_colon {
                    property.push(':');
                }
                if property.ends_with(':') {
                    property.push(' ');
                }
                property.replace('\n', &format!("\n{indent}"))
            }
        }
    }

    /// The text that replaces `range` to add `names`, and the selection in the document afterwards: the value of the
    /// first of them.
    fn insert(&self, names: &[String], items: &[CompletionItem]) -> (String, Range<usize>) {
        let mut out = self.head.clone();
        let mut select = None;
        for (i, name) in names.iter().enumerate() {
            if i > 0 {
                out.push_str(self.between);
            }
            out.push_str(&self.lead);
            let parsed = snippet::parse(&self.snippet(name, completed(items, name)));
            let value = if parsed.text.trim_end().ends_with(':') { self.empty_value } else { "" };
            let caret = parsed.stops.first().and_then(|s| s.first()).map_or(parsed.text.len(), |r| r.start);
            let at = self.range.start + out.len() + caret;
            select.get_or_insert(at..at + value.len());
            out.push_str(&parsed.text);
            out.push_str(value);
        }
        out.push_str(&self.tail);
        (out, select.unwrap_or(self.range.end..self.range.end))
    }
}

/// The snippet the server inserts for the property `name`.
fn completed(items: &[CompletionItem], name: &str) -> Option<String> {
    // Not by label: the JSON server shortens long ones.
    let item = items.iter().find(|i| {
        let text = if i.is_snippet { snippet::text(&i.insert_text) } else { i.insert_text.clone() };
        let text = text.strip_prefix(['"', '\'']).unwrap_or(&text);
        text.strip_prefix(name).is_some_and(|rest| {
            let rest = rest.strip_prefix(['"', '\'']).unwrap_or(rest).trim_start();
            rest.is_empty() || rest.starts_with(':')
        })
    })?;
    Some(if item.is_snippet { item.insert_text.clone() } else { escaped(&item.insert_text) })
}

fn descendants<'t>(root: Node<'t>) -> impl Iterator<Item = Node<'t>> {
    let mut stack = vec![root];
    std::iter::from_fn(move || {
        let node = stack.pop()?;
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
        Some(node)
    })
}

/// Whether `node` holds a syntax error other than the comma allowed after the last property.
fn is_broken(text: &str, node: Node<'_>) -> bool {
    node.has_error() && descendants(node).any(|n| n.is_missing() || n.is_error() && text[n.byte_range()].trim() != ",")
}

fn named_children<'t>(node: Node<'t>, kind: &str) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|n| n.kind() == kind).collect()
}

/// Skips a comment at the start of `text`; its length.
fn comment_len(text: &str) -> Option<usize> {
    if text.starts_with("//") {
        Some(text.find('\n').unwrap_or(text.len()))
    } else if text.starts_with("/*") {
        text.find("*/").map(|end| end + 2)
    } else {
        None
    }
}

/// The end of the comma after the property that ends at `at`, past blanks and comments.
fn comma_after(text: &str, mut at: usize) -> Option<usize> {
    loop {
        at += text[at..].len() - text[at..].trim_start().len();
        if text[at..].starts_with(',') {
            return Some(at + 1);
        }
        at += comment_len(&text[at..])?;
    }
}

/// The end of the comments that follow `at` on its line.
fn line_tail(text: &str, at: usize) -> usize {
    let mut end = at;
    loop {
        let next = end + text[end..].len() - text[end..].trim_start_matches([' ', '\t']).len();
        match comment_len(&text[next..]) {
            Some(len) if !text[next..next + len].contains('\n') => end = next + len,
            _ => return end,
        }
    }
}

/// The server marks the name of the property the object is the value of, or without one its `{`.
fn json_place(text: &str, root: Node<'_>, from: usize, unit: &str) -> Option<Place> {
    let mut object = root.descendant_for_byte_range(from, (from + 1).min(text.len()))?;
    while object.kind() != "object" {
        object = object.parent()?;
    }
    if object.start_byte() != from {
        let pairs = named_children(object, "pair");
        let named = pairs.into_iter().find(|p| p.start_byte() == from)?;
        object = named.child_by_field_name("value").filter(|v| v.kind() == "object")?;
    }
    if is_broken(text, object) || !text[object.byte_range()].ends_with('}') {
        return None;
    }
    let pairs = named_children(object, "pair");
    let (inside, end) = (object.start_byte() + 1, object.end_byte() - 1);
    let mut indent = format!("{}{unit}", line_indent(text, object.start_byte()));
    let (range, head, lead, tail);
    if let Some(last) = pairs.last() {
        let to = last.end_byte();
        let comma = comma_after(text, to);
        let tail_to = line_tail(text, comma.unwrap_or(to));
        let one_line = !text[object.byte_range()].contains('\n');
        let own = line_indent(text, last.start_byte());
        if one_line {
            indent = line_indent(text, object.start_byte()).to_owned();
        } else if text[..last.start_byte()].ends_with(own) && text[..last.start_byte() - own.len()].ends_with('\n') {
            indent = own.to_owned();
        }
        range = to..tail_to;
        head = format!("{}{}", if comma.is_some() { "" } else { "," }, &text[to..tail_to]);
        lead = if one_line { " ".to_owned() } else { format!("\n{indent}") };
        tail = if comma.is_some() { ",".to_owned() } else { String::new() };
    } else {
        range = inside + text[inside..end].trim_end().len()..end;
        head = String::new();
        lead = format!("\n{indent}");
        tail = format!("\n{}", line_indent(text, object.start_byte()));
    }
    // Right before a name the server completes that name instead of a property.
    let gaps = std::iter::once(inside).chain(pairs.iter().filter_map(|p| comma_after(text, p.end_byte())));
    let ask = gaps.into_iter().find(|at| {
        text[*at..].chars().next().is_some_and(|c| !matches!(c, '"' | '\'' | '_') && !c.is_ascii_alphanumeric())
    });
    let name = |p: &Node<'_>| {
        let key = &text[p.child_by_field_name("key")?.byte_range()];
        serde_json::from_str::<String>(key).ok().or_else(|| Some(key.trim_matches('"').to_owned()))
    };
    Some(Place {
        has: pairs.iter().filter_map(name).collect(),
        ask,
        range,
        head,
        lead,
        between: ",",
        tail,
        empty_value: "null",
        kind: Kind::Json { indent, unit: unit.to_owned() },
    })
}

/// The block mapping, or another mapping or the alias that may stand for one, that is the value of `pair`.
fn yaml_value(pair: Node<'_>) -> Option<Node<'_>> {
    let value = pair.child_by_field_name("value")?;
    let mut cursor = value.walk();
    value.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_mapping" | "flow_mapping" | "alias"))
}

/// The server marks the key the mapping belongs to, or without one the mapping's first character.
fn yaml_mapping(root: Node<'_>, at: Range<usize>) -> Option<Node<'_>> {
    let mut pair = root.descendant_for_byte_range(at.start, at.start + 1)?;
    while pair.kind() != "block_mapping_pair" {
        pair = pair.parent()?;
    }
    let key = pair.child_by_field_name("key")?;
    if key.start_byte() != at.start {
        return None;
    }
    let mapping = pair.parent()?;
    let itself = at.end == at.start + 1 && mapping.start_byte() == at.start;
    let found = match yaml_value(pair) {
        _ if key.end_byte() != at.end => itself.then_some(mapping),
        Some(_) if itself => None,
        None if itself => Some(mapping),
        value => value,
    };
    found.filter(|n| n.kind() == "block_mapping")
}

fn yaml_place(text: &str, root: Node<'_>, at: Range<usize>) -> Option<Place> {
    let mapping = yaml_mapping(root, at)?;
    if mapping.has_error() {
        return None;
    }
    let pairs = named_children(mapping, "block_mapping_pair");
    let (first, last) = (pairs.first()?, pairs.last()?);
    let line = text[..first.start_byte()].rfind('\n').map_or(0, |i| i + 1);
    let indent: String =
        text[line..first.start_byte()].chars().map(|c| if c.is_whitespace() { c } else { ' ' }).collect();
    let content = text[..last.end_byte()].trim_end().len();
    let rest = &text[content..text[content..].find('\n').map_or(text.len(), |i| content + i)];
    // The comment of the last line stays on it.
    let end = if rest.trim_start().starts_with('#') { content + rest.trim_end().len() } else { content };
    let item = mapping.parent().and_then(|n| n.parent()).is_some_and(|n| n.kind() == "block_sequence_item");
    let name = |p: &Node<'_>| {
        let key = &text[p.child_by_field_name("key")?.byte_range()];
        let bare = ['"', '\''].iter().find_map(|q| key.strip_prefix(*q)?.strip_suffix(*q));
        Some(bare.unwrap_or(key).to_owned())
    };
    Some(Place {
        has: pairs.iter().filter_map(name).collect(),
        ask: Some(first.start_byte()),
        range: end..end,
        head: String::new(),
        lead: format!("\n{indent}"),
        between: "",
        tail: String::new(),
        empty_value: "",
        kind: Kind::Yaml { indent, key_only: item && pairs.len() == 1 },
    })
}

fn place(text: &str, language: &str, at: Range<usize>, unit: &str) -> Option<Place> {
    if text.len() > MAX_BYTES || at.start >= text.len() {
        return None;
    }
    let grammar = ide_core::LanguageId::new(if language == "yaml" { "yaml" } else { "json" });
    let find = |root: Node<'_>| match language {
        "yaml" => yaml_place(text, root, at.clone()),
        _ => json_place(text, root, at.start, unit),
    };
    SYNTAX.with_parsed(&grammar, text, &|| false, |p| find(p.tree.root_node())).ok().flatten()
}

/// The names each object with a problem at `at` lacks, by the range the server marked.
fn lacking(
    text: &str,
    language: &str,
    at: &Range<usize>,
    problems: impl Iterator<Item = (Range<usize>, String)>,
) -> Vec<(Range<usize>, Vec<String>)> {
    let mut objects: BTreeMap<(usize, usize), Vec<String>> = BTreeMap::new();
    for (range, message) in problems {
        if range.start > at.end || range.end < at.start {
            continue;
        }
        let Some(name) = missing(&message) else { continue };
        let names = objects.entry((range.start, range.end)).or_default();
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    let objects = objects.into_iter().filter_map(|((from, to), mut names)| {
        let place = place(text, language, from..to, "")?;
        // The problem stays until the server has checked the text with the property added.
        names.retain(|name| !place.has.contains(name));
        (!names.is_empty()).then_some((from..to, names))
    });
    objects.collect()
}

fn title(names: &[String]) -> String {
    let mut shown = names.iter().take(NAMES_SHOWN).map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", ");
    if names.len() > NAMES_SHOWN {
        shown.push_str(", …");
    }
    let source = if names.len() == 1 { "Add missing property {names}" } else { "Add missing properties {names}" };
    crate::locale::message(source, "names", &shown)
}

/// What an action carries: the object the server marked in the text it was listed for, and the names to add.
#[derive(serde::Serialize, serde::Deserialize)]
struct Carried {
    stamp: u64,
    from: usize,
    to: usize,
    names: Vec<String>,
}

pub struct Fixes {
    pub provider: Rc<Provider>,
    pub intel: Entity<Intel>,
    pub path: PathBuf,
    pub language: String,
    pub view: WeakEntity<DocView>,
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        "schema-fixes".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let problems = self.intel.read(cx).diagnostics_for(&self.path);
        if !problems.iter().any(|d| missing(&d.message).is_some()) {
            return Task::ready(Ok(Vec::new()));
        }
        let rope = state.read(cx).text().clone();
        let text = rope.to_string();
        let problems = problems
            .into_iter()
            .map(|d| (offset_of(&rope, d.range.start)..offset_of(&rope, d.range.end), d.message.to_string()));
        let actions = lacking(&text, &self.language, &range, problems).into_iter().map(|(at, names)| {
            let title = title(&names);
            let carried = Carried { stamp: stamp(&text), from: at.start, to: at.end, names };
            lsp_types::CodeAction {
                title,
                kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                data: serde_json::to_value(carried).ok(),
                ..Default::default()
            }
        });
        Task::ready(Ok(actions.collect()))
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let Some(carried) = action.data.and_then(|d| serde_json::from_value::<Carried>(d).ok()) else {
            return Task::ready(Ok(()));
        };
        let (provider, language, view) = (self.provider.clone(), self.language.clone(), self.view.clone());
        // The kit calls this inside the editor state's update, so its text is read once that returns.
        window.spawn(cx, async move |cx| {
            let rope = state.read_with(cx, |s, _| s.text().clone());
            let text = rope.to_string();
            // The list stays open while the text changes under it.
            if stamp(&text) != carried.stamp {
                return Ok(());
            }
            let unit = view.read_with(cx, |v, _| v.indent.unit())?;
            let Some(place) = place(&text, &language, carried.from..carried.to, &unit) else { return Ok(()) };
            let items = match place.ask {
                Some(at) => {
                    let (pos, len) = (pos_at(&rope, at), rope.len());
                    let asked = cx.update(|_, cx| {
                        provider.ask(&provider.action, len, cx, move |host, w, id, doc| async move {
                            let early = ide_host::ops::Channel::new(|_| {});
                            ide_host::ops::lsp::lsp_completion(&host, &w, id, doc, pos, None, early).await
                        })
                    })?;
                    // Without an answer the names alone are still worth adding.
                    asked.await.map(|list| list.items).unwrap_or_default()
                }
                None => Vec::new(),
            };
            let (insert, select) = place.insert(&carried.names, &items);
            state.update_in(cx, |s, window, cx| {
                if stamp(&s.text().to_string()) == carried.stamp {
                    s.edit_atomic(&[(place.range.clone(), insert)], &[(select, false)], window, cx);
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const JSON: &[(&str, &str)] = &[
        ("name", "\"name\": \"$1\","),
        ("port", "\"port\": ${1:8080},"),
        ("on", "\"on\": $1,"),
        ("any", "\"any\""),
        ("tags", "\"tags\": [$1],"),
        ("env", "\"env\": {\n\t\"a\": {\n\t\t\"b\": 1\n\t}\n}$1,"),
        ("$schema", "\"\\$schema\": \"$1\""),
        ("lon…...", "\"longer\": \"$1\""),
        ("long", "\"long\": [$1]"),
    ];
    const YAML: &[(&str, &str)] = &[
        ("name", "name: "),
        ("port", "port: ${1:8080}"),
        ("any", "any"),
        ("spec", "spec:\n  a: $1\n  b:\n    c: $2"),
        ("opts", "opts: \n  - ${1:p}\n  - ${2:q}\n"),
        ("list", "list: \n  - [object Object]\n"),
        ("cst", "cst: \n  a}: ${2:1\n"),
    ];

    fn items(of: &[(&str, &str)]) -> Vec<CompletionItem> {
        let item = |(label, insert): &(&str, &str)| -> CompletionItem {
            serde_json::from_value(serde_json::json!({
                "label": label, "labelDetail": null, "labelDescription": null, "detail": null, "kind": null,
                "documentation": null, "sortText": null, "filterText": null, "preselect": false, "deprecated": false,
                "insertText": insert, "isSnippet": true, "replaceRange": null, "replaceRangeTab": null,
                "additionalEdits": [], "commitCharacters": [], "command": null, "data": null, "server": 0
            }))
            .unwrap()
        };
        of.iter().map(item).collect()
    }

    /// The text after the fix of the only object marked with `«»`, the caret or selection in `‹›`.
    fn fix(language: &str, marked: &str, names: &[&str], known: &[(&str, &str)]) -> Option<String> {
        let from = marked.find('«').unwrap();
        let text = marked.replacen('«', "", 1);
        let to = text.find('»').unwrap();
        let text = text.replacen('»', "", 1);
        let problems = names.iter().map(|n| (from..to, format!("Missing property \"{n}\".")));
        let found = lacking(&text, language, &(from..from), problems);
        let (at, names) = found.into_iter().next()?;
        let place = place(&text, language, at, "  ").unwrap();
        let (insert, select) = place.insert(&names, &items(known));
        let mut out = text;
        out.replace_range(place.range, &insert);
        out.insert(select.end, '›');
        out.insert(select.start, '‹');
        Some(out)
    }

    #[test]
    fn json_properties_take_the_values_the_server_completes() {
        for (before, names, after) in [
            (
                "«{»\n  \"a\": 1\n}\n",
                &["name", "port", "tags"][..],
                "{\n  \"a\": 1,\n  \"name\": \"‹›\",\n  \"port\": 8080,\n  \"tags\": []\n}\n",
            ),
            ("«{» \"a\": 1 }", &["on", "any"], "{ \"a\": 1, \"on\": ‹null›, \"any\": null }"),
            ("{\n  «\"a\"»: {}\n}", &["name"], "{\n  \"a\": {\n    \"name\": \"‹›\"\n  }\n}"),
            ("«{»\n  // c\n}", &["name"], "{\n  // c\n  \"name\": \"‹›\"\n}"),
            ("«{»\n  \"a\": 1 // c\n  // d\n}", &["name"], "{\n  \"a\": 1, // c\n  \"name\": \"‹›\"\n  // d\n}"),
            ("«{»\n  \"a\": 1, // c\n}", &["name"], "{\n  \"a\": 1, // c\n  \"name\": \"‹›\",\n}"),
            (
                "[\n  «{»\n    \"x\": 1\n  }\n]",
                &["env"],
                "[\n  {\n    \"x\": 1,\n    \"env\": {\n      \"a\": {\n        \"b\": 1\n      }\n    }‹›\n  }\n]",
            ),
            (
                "{ \"l\": [{ «\"a\"»: { \"x\": 1 } }] }",
                &["name"],
                "{ \"l\": [{ \"a\": { \"x\": 1, \"name\": \"‹›\" } }] }",
            ),
            ("«{» }", &["$schema"], "{\n  \"$schema\": \"‹›\"\n}"),
            ("«{» }", &["longer", "long"], "{\n  \"longer\": \"‹›\",\n  \"long\": []\n}"),
            ("«{»}", &["$a}\\"], "{\n  \"$a}\\\\\": ‹null›\n}"),
        ] {
            assert_eq!(fix("json", before, names, JSON).as_deref(), Some(after), "{before}");
        }
        assert_eq!(fix("json", "«{»}", &["name"], &[]).unwrap(), "{\n  \"name\": ‹null›\n}", "no answer");
    }

    #[test]
    fn the_json_server_is_asked_where_a_new_name_may_start() {
        let ask = |text: &str| place(text, "json", 0..1, "  ").unwrap().ask;
        assert_eq!(ask("{\n  \"a\": 1\n}"), Some(1));
        assert_eq!(ask("{\"a\": 1, \"b\": 2}"), Some(8));
        assert_eq!(ask("{\"a\":1}"), None);
    }

    #[test]
    fn json_text_that_is_broken_or_complete_gets_no_fix() {
        for (text, name) in [
            ("«{» \"name\": \"\" }", "name"),
            ("«{» \"a\": }", "name"),
            ("«{»}", "a | b"),
            ("{ «\"a\"»: [{ \"x\": 1 }] }", "name"),
        ] {
            assert_eq!(fix("json", text, &[name], JSON), None, "{text}");
        }
    }

    #[test]
    fn yaml_properties_follow_the_last_key() {
        for (before, names, after) in [
            (
                "# x\n«a»: 1\nlast: 2 # c\n# end\n",
                &["spec", "any", "port"][..],
                "# x\na: 1\nlast: 2 # c\nspec:\n  a: ‹›\n  b:\n    c: \nany: \nport: 8080\n# end\n",
            ),
            ("«top»:\n  x: 1\n", &["opts", "name"], "top:\n  x: 1\n  opts: \n    - ‹›p\n    - q\n  name: \n"),
            (
                "«top»:\n    x: |\n      1\n\n      2\nend: 1\n",
                &["spec"],
                "top:\n    x: |\n      1\n\n      2\n    spec:\n      a: ‹›\n      b:\n        c: \nend: 1\n",
            ),
            ("«top»: &a !!map\n  x: 1\n", &["name"], "top: &a !!map\n  x: 1\n  name: ‹›\n"),
            ("«\"top\"»:\n  x: 1", &["name"], "\"top\":\n  x: 1\n  name: ‹›"),
            (
                "l:\n- «x»: 1\n  y: 2\n- z: 3\n",
                &["spec"],
                "l:\n- x: 1\n  y: 2\n  spec:\n    a: ‹›\n    b:\n      c: \n- z: 3\n",
            ),
            ("x: 1\n---\n«x»: 2\n---\nx: 3\n", &["name"], "x: 1\n---\nx: 2\nname: ‹›\n---\nx: 3\n"),
            ("- «x»: 1\n", &["spec", "port"], "- x: 1\n  spec: ‹›\n  port: 8080\n"),
            ("«x»: 1\ny: 2\n", &["list", "cst"], "x: 1\ny: 2\nlist: ‹›\ncst: \n"),
            ("«b»: 1\n", &["name"], "b: 1\nname: ‹›\n"),
            ("a: 1\n«b»:\n  c: 1\n", &["name"], "a: 1\nb:\n  c: 1\n  name: ‹›\n"),
        ] {
            assert_eq!(fix("yaml", before, names, YAML).as_deref(), Some(after), "{before}");
        }
    }

    #[test]
    fn yaml_in_braces_ambiguous_or_broken_gets_no_fix() {
        for text in [
            "«b»:\n  c: 1\n",
            "a: &x { c: 1 }\nw:\n  «b»: *x\n",
            "«top»: {x: 1}\n",
            "«{»x: 1}\n",
            "«x»x: 1\n'name': 2\n",
            "«x»x: 1\nb: [1\n",
        ] {
            assert_eq!(fix("yaml", text, &["name"], YAML), None, "{text}");
        }
    }

    #[test]
    fn the_title_lists_three_names_at_most() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(title(&names(&["a"])), "Add missing property 'a'");
        assert_eq!(title(&names(&["a", "b", "c", "d"])), "Add missing properties 'a', 'b', 'c', …");
    }
}
