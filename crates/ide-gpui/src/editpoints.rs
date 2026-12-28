//! Next / Previous Emmet Edit Point: the places in markup still to be filled in, which are an empty attribute value
//! (`class="|"`), the spot between two adjacent tags (`<li>|</li>`) and a blank line in the content.

use crate::actions::{Sel, line_end, line_start};
use tree_sitter::Node;

/// Languages with HTML, XML or JSX tags.
pub fn has_tags(language: &str) -> bool {
    matches!(
        language,
        "html"
            | "xml"
            | "vue"
            | "svelte"
            | "astro"
            | "razor"
            | "jsp"
            | "gsp"
            | "twig"
            | "freemarker"
            | "django-html"
            | "jinja-html"
            | "gohtml"
            | "javascript"
            | "javascriptreact"
            | "typescriptreact"
    )
}

/// Offsets in the line at `from` that look like edit points, in order.
fn candidates(line: &str, from: usize) -> Vec<usize> {
    if line.trim().is_empty() {
        return vec![from + line.len()];
    }
    let pairs = line.as_bytes().windows(2).enumerate();
    let mut after = 0;
    let points = pairs.filter(|(i, pair)| {
        let hit = *i >= after && matches!(*pair, b"\"\"" | b"''" | b"><");
        // `""` takes both quotes, `>` only itself.
        after = if hit && pair[0] != b'>' { i + 2 } else { after };
        hit
    });
    points.map(|(i, _)| from + i + 1).collect()
}

/// The nearest edit point after (`forward`) or before `at`.
pub fn next(text: &str, root: Node, at: usize, forward: bool) -> Option<usize> {
    let mut from = line_start(text, at);
    loop {
        let end = line_end(text, from);
        let mut points = candidates(&text[from..end], from);
        points.retain(|p| if forward { *p > at } else { *p < at } && is_point(text, root, *p));
        if let Some(found) = if forward { points.first() } else { points.last() } {
            return Some(*found);
        }
        from = match forward {
            true if end < text.len() => end + 1,
            false if from > 0 => line_start(text, from - 1),
            _ => return None,
        };
    }
}

/// Whether the syntax tree has an edit point at `at`, one of the [`candidates`].
fn is_point(text: &str, root: Node, at: usize) -> bool {
    // The blank line after the last line break has no text of its own.
    if at >= text.len() {
        return false;
    }
    let tag = |n: Node| {
        let tag = std::iter::successors(Some(n), |n| n.parent()).take(2).find(|n| {
            matches!(
                n.kind(),
                "start_tag"
                    | "end_tag"
                    | "self_closing_tag"
                    | "STag"
                    | "ETag"
                    | "EmptyElemTag"
                    | "jsx_opening_element"
                    | "jsx_closing_element"
                    | "jsx_self_closing_element"
            )
        })?;
        Some((tag.kind(), tag.byte_range()))
    };
    let Some(after) = root.descendant_for_byte_range(at, at + 1) else { return false };
    match text.as_bytes()[at] {
        b'"' | b'\'' => root.descendant_for_byte_range(at - 1, at + 1).is_some_and(|value| {
            let attribute = matches!(value.kind(), "quoted_attribute_value" | "AttValue")
                || value.kind() == "string" && value.parent().is_some_and(|p| p.kind() == "jsx_attribute");
            attribute && value.byte_range() == (at - 1..at + 1)
        }),
        b'<' => {
            let before = root.descendant_for_byte_range(at - 1, at).and_then(tag);
            // `/>` leaves nothing to fill in.
            before.is_some_and(|(_, range)| range.end == at && !text[..at].ends_with("/>"))
                && tag(after).is_some_and(|(_, range)| range.start == at)
        }
        _ => matches!(
            after.kind(),
            "document"
                | "component"
                | "fragment"
                | "element"
                | "template_element"
                | "text"
                | "content"
                | "CharData"
                | "jsx_element"
                | "jsx_text"
        ),
    }
}

/// Each caret at its next or previous edit point; one without any stays. `None` when none moves.
pub fn step(text: &str, root: Node, sels: &[Sel], forward: bool) -> Option<Vec<Sel>> {
    let mut order: Vec<usize> = (0..sels.len()).collect();
    order.sort_by_key(|i| sels[*i].head);
    if !forward {
        order.reverse();
    }
    let mut out = sels.to_vec();
    let mut point = None::<usize>;
    let mut moved = false;
    for i in order {
        let head = sels[i].head;
        // A caret short of the point the last one found shares it.
        if point.is_none_or(|p| if forward { p <= head } else { p >= head }) {
            point = next(text, root, head, forward);
        }
        let Some(to) = point else { break };
        out[i] = Sel::caret(to);
        moved = true;
    }
    moved.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::{Sel, next, step};

    /// `text` with `|` at every edit point, found going forward; going back must find the same ones.
    fn marked(language: &str, text: &str) -> String {
        crate::smartkeys::parsed(language, text, |root| {
            let walk = |from, forward| {
                std::iter::successors(next(text, root, from, forward), |p| next(text, root, *p, forward))
                    .collect::<Vec<_>>()
            };
            let points = walk(0, true);
            let mut back = walk(text.len(), false);
            back.reverse();
            assert_eq!(back, points);
            let mut out = text.to_owned();
            points.iter().rev().for_each(|p| out.insert(*p, '|'));
            Some(out)
        })
        .unwrap()
    }

    fn press(text: &str, forward: bool) -> String {
        let parts: Vec<&str> = text.split('|').collect();
        let mut doc = parts.concat();
        let mut at = 0;
        let carets = parts[..parts.len() - 1].iter().map(|p| {
            at += p.len();
            Sel::caret(at)
        });
        let carets: Vec<Sel> = carets.collect();
        let mut after = crate::smartkeys::parsed("html", &doc, |root| step(&doc, root, &carets, forward))
            .unwrap_or(carets)
            .iter()
            .map(|s| s.head)
            .collect::<Vec<_>>();
        after.sort_unstable();
        after.dedup();
        after.iter().rev().for_each(|p| doc.insert(*p, '|'));
        doc
    }

    #[test]
    fn empty_values_adjacent_tags_and_blank_lines_are_edit_points() {
        for (language, expected) in [
            ("html", "<ul class=\"|\" id='|'>\n  |\n  <li>|</li>|<li>a</li>\n|\n</ul>"),
            ("html", "<p>one\n|\ntwo</p>"),
            ("xml", "<a x=\"|\">\n|\n  <b>|</b>|<c/><d>1</d>\n  <![CDATA[<e></e>]]>\n</a>"),
            (
                "typescriptreact",
                "const a = \"\";\n\nconst b = f<A<B>>(<ul className=\"|\" x={\"\"}>\n|\n  <li>|</li>|<Item/><b>x</b>\n  \
                 {a}<>|</>\n</ul>);\n\nconst c = 1;",
            ),
        ] {
            assert_eq!(marked(language, &expected.replace('|', "")), expected, "{language}");
        }
    }

    #[test]
    fn filled_values_comments_scripts_and_styles_have_none() {
        let text = "<p title=\"a\" lang=' '>it's \"\" and ''</p>\n<br/><b>x</b>\n<!--\n\n<i></i> a=\"\" -->\n<script>\n\n\
                    const a = \"\", b = \"<i></i>\";\n</script>\n<style>\n\na::before { content: \"\"; }\n</style>";
        assert_eq!(marked("html", text), text);
    }

    #[test]
    fn every_caret_moves_to_its_next_or_previous_point() {
        for (from, forward, to) in [
            ("|<p id=\"\"></p>", true, "<p id=\"|\"></p>"),
            ("<p id=\"|\"></p>", true, "<p id=\"\">|</p>"),
            ("<p id=\"\">|</p>", true, "<p id=\"\">|</p>"),
            ("<p id=\"\">|</p>", false, "<p id=\"|\"></p>"),
            ("<p>\n|    \n</p>", true, "<p>\n    |\n</p>"),
            ("<p>\n    \n</p>|", false, "<p>\n    |\n</p>"),
            ("<p>|a</p>\n<i></i>\n<p>|b</p>", true, "<p>a</p>\n<i>|</i>\n<p>|b</p>"),
            ("<p>a|</p>\n<i></i>\n<p>|b</p>", false, "<p>a|</p>\n<i>|</i>\n<p>b</p>"),
            ("<p>|a|</p>\n<i></i>\n<b>|</b>", true, "<p>a</p>\n<i>|</i>\n<b>|</b>"),
        ] {
            assert_eq!(press(from, forward), to);
        }
    }
}
