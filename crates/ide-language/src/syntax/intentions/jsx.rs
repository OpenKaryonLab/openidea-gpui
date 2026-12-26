//! JSX: "Expand tag" writes a self-closing element with a closing tag; `tags.rs` has the reverse.

use super::{Ask, Intention};
use crate::syntax::markup::is_void;

fn is_blank(text: &str) -> bool {
    text.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

pub(super) fn find(ask: &Ask, out: &mut Vec<Intention>) {
    let Some(caret) = ask.caret() else { return };
    // A statement in an attribute's value is not part of the element.
    let around = ["jsx_element", "jsx_self_closing_element", "statement_block"];
    let Some(node) = ask.node_at(caret, |n| around.contains(&n.kind())) else { return };
    if node.kind() != "jsx_self_closing_element" || node.has_error() {
        return;
    }
    let Some(name) = node.child_by_field_name("name").map(|n| &ask.text[n.byte_range()]) else { return };
    let end = node.end_byte() - 2;
    let line = ask.text[..end].rfind('\n').map_or(0, |i| i + 1);
    // The space of `<Foo />` goes; the indentation of a `/>` on its own line stays.
    let from = if is_blank(&ask.text[line..end]) { end } else { ask.text[..end].trim_end().len() };
    if !is_void(name) {
        out.push(ask.offer("Expand tag", vec![(from..node.end_byte(), format!("></{name}>"))]));
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::text;

    #[test]
    fn a_self_closing_element_gets_a_closing_tag() {
        let on = |marked| text("typescriptreact", marked, "Expand tag");
        assert_eq!(on("const a = <Fo|o a={1} />;").as_deref(), Some("const a = <Foo a={1}></Foo>;"));
        assert_eq!(on("const a = <Foo a={1} />|;").as_deref(), Some("const a = <Foo a={1}></Foo>;"));
        assert_eq!(on("const a = <Foo>|</Foo>;"), None);
        assert_eq!(on("const a = <b|r />;"), None);
        assert_eq!(on("const a = <Foo a={() => { x|; }} />;"), None);
    }
}
