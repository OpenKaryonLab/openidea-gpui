//! Tags of HTML, XML and JSX: "Put attributes on separate lines", "Put attributes on one line" and "Collapse empty
//! tag". Only the space around the attributes changes; an empty element loses its closing tag.

use super::{Ask, Intention};
use std::ops::Range;
use tree_sitter::Node;
use unicode_width::UnicodeWidthStr;

const TAB: usize = 4;

pub(super) fn find(ask: &Ask, out: &mut Vec<Intention>) {
    let Some(caret) = ask.caret() else { return };
    if let Some(attributes) = Attributes::at(ask, caret) {
        if let Some(edits) = attributes.split(ask.text) {
            out.push(ask.offer("Put attributes on separate lines", edits));
        }
        if let Some(edits) = attributes.join(ask.text) {
            out.push(ask.offer("Put attributes on one line", edits));
        }
    }
    let element = |n: &Node| matches!(n.kind(), "element" | "jsx_element" | "statement_block");
    if let Some(edit) = ask.node_at(caret, element).and_then(|n| collapse(ask, n)) {
        out.push(ask.offer("Collapse empty tag", vec![edit]));
    }
}

fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

fn is_open_tag(node: &Node) -> bool {
    matches!(
        node.kind(),
        "start_tag" | "self_closing_tag" | "STag" | "EmptyElemTag" | "jsx_opening_element" | "jsx_self_closing_element"
    )
}

fn is_attribute(node: &Node) -> bool {
    let spread = node.kind() == "jsx_expression" && node.parent().is_some_and(|p| is_open_tag(&p));
    spread || matches!(node.kind(), "attribute" | "Attribute" | "jsx_attribute")
}

struct Attributes {
    first: usize,
    /// The space before the first attribute, between them, and before the end of the tag.
    head: Range<usize>,
    between: Vec<Range<usize>>,
    tail: Range<usize>,
    /// The text of an attribute spans lines.
    multiline: bool,
}

impl Attributes {
    /// Those of the tag whose attribute touches `caret`. Code in a value belongs to the attribute, statements and
    /// elements in it don't. `None` when the tag has something else in it: a comment, a template's tag.
    fn at(ask: &Ask, caret: usize) -> Option<Self> {
        let stop = |n: &Node| is_attribute(n) || matches!(n.kind(), "statement_block" | "jsx_element");
        let near = ask.node_at(caret, stop).filter(is_attribute)?;
        let tag = near.parent().filter(is_open_tag)?;
        let parts = children(tag);
        if parts.iter().any(|n| n.is_error() || n.is_missing() || n.kind().to_lowercase().contains("comment")) {
            return None;
        }
        let first = parts.iter().position(is_attribute)?;
        let last = parts.iter().rposition(is_attribute)?;
        let (name, end) = (parts.get(first.checked_sub(1)?)?, parts.get(last + 1)?);
        let attributes = &parts[first..=last];
        if !attributes.iter().all(is_attribute) {
            return None;
        }
        let head = name.end_byte()..parts[first].start_byte();
        let between: Vec<_> = attributes.windows(2).map(|p| p[0].end_byte()..p[1].start_byte()).collect();
        let tail = parts[last].end_byte()..end.start_byte();
        let blank = |gap: &Range<usize>| ask.text[gap.clone()].trim().is_empty();
        let gaps = std::iter::once(&head).chain(&between);
        if !gaps.clone().all(|gap| !gap.is_empty() && blank(gap)) || !blank(&tail) {
            return None;
        }
        let multiline = attributes.iter().any(|a| ask.text[a.byte_range()].contains('\n'));
        Some(Self { first: parts[first].start_byte(), head, between, tail, multiline })
    }

    /// The first attribute stays where it is and the others line up under it.
    fn split(&self, text: &str) -> Option<Vec<(Range<usize>, String)>> {
        if self.between.iter().all(|gap| text[gap.clone()].contains('\n')) {
            return None;
        }
        let before = &text[text[..self.first].rfind('\n').map_or(0, |i| i + 1)..self.first];
        let body = before.trim_start();
        let indent = &before[..before.len() - body.len()];
        let width = body.width() + body.matches('\t').count() * (TAB - 1);
        let insert = format!("\n{indent}{}", " ".repeat(width));
        Some(self.between.iter().map(|gap| (gap.clone(), insert.clone())).collect())
    }

    fn join(&self, text: &str) -> Option<Vec<(Range<usize>, String)>> {
        let broken = |gap: &Range<usize>| text[gap.clone()].contains('\n');
        let gaps = std::iter::once(&self.head).chain(&self.between);
        if self.multiline || !gaps.clone().chain([&self.tail]).any(broken) {
            return None;
        }
        let mut edits: Vec<_> = gaps.map(|gap| (gap.clone(), " ".to_owned())).collect();
        if broken(&self.tail) {
            // Without the space, a slash would become part of an unquoted value.
            let space = if text[self.tail.end..].starts_with('/') { " " } else { "" };
            edits.push((self.tail.clone(), space.to_owned()));
        }
        Some(edits)
    }
}

/// `<a></a>` becomes `<a/>`. HTML has no self-closing elements, so in a template only components do.
fn collapse(ask: &Ask, element: Node) -> Option<(Range<usize>, String)> {
    let parts = children(element);
    let (open, close) = (parts.first()?, parts.last()?);
    let pair = (open.kind(), close.kind());
    let jsx = pair == ("jsx_opening_element", "jsx_closing_element");
    if !jsx && !matches!(pair, ("start_tag", "end_tag") | ("STag", "ETag")) {
        return None;
    }
    let (open_parts, close_parts) = (children(*open), children(*close));
    // `</`, the name and `>`: a comment in the closing tag would be lost, a fragment has no name.
    let [_, close_name, close_end] = close_parts.as_slice() else { return None };
    let name = &ask.text[open_parts.get(1)?.byte_range()];
    let end = open_parts.last()?;
    if end.kind() != ">" || close_end.kind() != ">" || end.is_missing() || close_end.is_missing() {
        return None;
    }
    if name != &ask.text[close_name.byte_range()] {
        return None;
    }
    let capital = name.starts_with(char::is_uppercase);
    let xml = matches!(ask.lang, "xml" | "axaml" | "uxml");
    let component = match ask.lang {
        "vue" => capital || name.contains(['.', '-']),
        "svelte" | "astro" => capital || name.contains('.'),
        _ => xml || jsx,
    };
    // XML keeps all space; JSX and component templates drop it when it has a line break.
    let body = &ask.text[open.end_byte()..close.start_byte()];
    let empty = body.is_empty() || (!xml && body.trim().is_empty() && body.contains('\n'));
    if !component || !empty {
        return None;
    }
    let from = end.start_byte();
    let spaced = ask.text[..from].ends_with(char::is_whitespace);
    Some((from..close.end_byte(), if xml || spaced { "/>" } else { " />" }.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{text, titles};

    const SPLIT: &str = "Put attributes on separate lines";
    const JOIN: &str = "Put attributes on one line";
    const COLLAPSE: &str = "Collapse empty tag";

    #[test]
    fn attributes_line_up_under_the_first() {
        for lang in ["html", "xml"] {
            assert_eq!(
                text(lang, "  <a b=\"|1\" c=\"2\" d=\"3\"/>", SPLIT).as_deref(),
                Some("  <a b=\"1\"\n     c=\"2\"\n     d=\"3\"/>"),
                "{lang}"
            );
            assert_eq!(
                text(lang, "<a\n  b=\"1\"\n  |c=\"2\"\n></a>", JOIN).as_deref(),
                Some("<a b=\"1\" c=\"2\"></a>"),
                "{lang}"
            );
        }
        assert_eq!(
            text("typescriptreact", "const x = <A {...p} b={|1} c />;", SPLIT).as_deref(),
            Some("const x = <A {...p}\n             b={1}\n             c />;")
        );
        assert_eq!(text("javascriptreact", "x = <A\n  |b={1}\n/>;", JOIN).as_deref(), Some("x = <A b={1} />;"));
    }

    #[test]
    fn only_what_would_change_is_offered() {
        assert!(titles("html", "<a b=\"|1\">").is_empty());
        assert_eq!(titles("html", "<a b=\"|1\" c=\"2\"></a>"), [SPLIT]);
        assert_eq!(titles("html", "<a b=\"|1\"\n   c=\"2\"></a>"), [JOIN]);
        assert!(titles("html", "<a b=\"|1\n2\"\n   c=\"2\"></a>").is_empty());
        assert!(titles("html", "<|a b=\"1\" c=\"2\"></a>").is_empty());
        // The statement in a handler is no part of the attribute.
        assert!(titles("javascriptreact", "x = <A b={() => { f|(); }} c />;").is_empty());
    }

    #[test]
    fn an_empty_element_collapses() {
        assert_eq!(text("xml", "<r><a b=\"1\">|</a></r>", COLLAPSE).as_deref(), Some("<r><a b=\"1\"/></r>"));
        assert_eq!(text("typescriptreact", "x = <A.B>\n|</A.B>;", COLLAPSE).as_deref(), Some("x = <A.B />;"));
        assert_eq!(
            text("vue", "<template><my-a>|</my-a></template>", COLLAPSE).as_deref(),
            Some("<template><my-a /></template>")
        );
        assert_eq!(text("svelte", "<Row a={1}>|</Row>", COLLAPSE).as_deref(), Some("<Row a={1} />"));
        assert_eq!(text("astro", "<Row>|</Row>", COLLAPSE).as_deref(), Some("<Row />"));
        for (lang, marked) in [
            ("html", "<div>|</div>"),
            ("vue", "<template><div>|</div></template>"),
            ("xml", "<a> |</a>"),
            ("xml", "<a>|b</a>"),
            ("javascriptreact", "x = <>|</>;"),
            ("javascriptreact", "x = <a> |</a>;"),
        ] {
            assert_eq!(text(lang, marked, COLLAPSE), None, "{marked}");
        }
    }
}
