//! JSX tags while typing in a `.tsx` / `.jsx` file (`linkedTags.ts`, lang-javascript's `autoCloseTags`):
//! `>` closes the tag it ends, `</` completes the closing tag, and renaming one tag of a pair renames the other.
//! Everything reads the syntax tree, so a `<` of a comparison or of type arguments is left alone.

use std::ops::Range;
use tree_sitter::Node;

/// Whether `language` (an editor language id or a grammar name) is JSX.
pub fn is_jsx(language: &str) -> bool {
    matches!(language, "typescriptreact" | "javascriptreact" | "tsx" | "jsx")
}

/// The edit to make after typing: replace `range` with `insert`, then put the caret at `caret`.
#[derive(Clone, Debug, PartialEq)]
pub struct Follow {
    pub range: Range<usize>,
    pub insert: String,
    pub caret: Option<usize>,
}

fn parsed<R>(language: &str, text: &str, f: impl FnOnce(Node<'_>, &str) -> Option<R>) -> Option<R> {
    static SYNTAX: std::sync::LazyLock<ide_language::Syntax> = std::sync::LazyLock::new(ide_language::Syntax::new);
    // A big buffer is parsed again on every key; leave it alone.
    if !is_jsx(language) || text.len() > 1 << 20 {
        return None;
    }
    let lang = ide_core::LanguageId::new(match language {
        "tsx" => "typescriptreact",
        "jsx" => "javascriptreact",
        other => other,
    });
    SYNTAX.with_parsed(&lang, text, &|| false, |p| f(p.tree.root_node(), text)).ok().flatten()
}

fn ancestors(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    std::iter::successors(Some(node), |n| n.parent())
}

fn is_tag(node: &Node<'_>) -> bool {
    matches!(node.kind(), "jsx_opening_element" | "jsx_closing_element")
}

/// The name of a tag: `""` for a fragment's `<>` / `</>`.
fn tag_name<'t>(tag: &Node<'_>, text: &'t str) -> Option<&'t str> {
    match tag.child_by_field_name("name") {
        Some(name) if !name.is_missing() => text.get(name.byte_range()),
        Some(_) => None,
        None => Some(""),
    }
}

/// The other tag of the element `tag` opens or closes.
fn partner<'a>(tag: &Node<'a>) -> Option<Node<'a>> {
    let element = tag.parent().filter(|e| e.kind() == "jsx_element")?;
    let field = if tag.kind() == "jsx_opening_element" { "close_tag" } else { "open_tag" };
    element.child_by_field_name(field).filter(|t| !t.is_missing() && !t.byte_range().is_empty())
}

/// `>` typed at `at - 1`: the closing tag of the opening tag it ends, unless the element already has one.
pub fn close_on_gt(language: &str, text: &str, at: usize) -> Option<Follow> {
    if at < 2 || text.get(at - 1..at) != Some(">") || text.get(at - 2..at - 1) == Some("/") {
        return None;
    }
    let name = parsed(language, text, |root, text| {
        let token = root.descendant_for_byte_range(at - 1, at)?;
        let open = ancestors(token).find(|n| n.kind() == "jsx_opening_element" && n.end_byte() == at)?;
        let name = tag_name(&open, text)?;
        let closed = partner(&open).is_some_and(|close| tag_name(&close, text) == Some(name));
        (!closed).then(|| name.to_owned())
    })?;
    Some(Follow { range: at..at, insert: format!("</{name}>"), caret: Some(at) })
}

/// `/` typed after `<` at `at - 1`: the name of the innermost open element and `>`.
pub fn complete_close(language: &str, text: &str, at: usize) -> Option<Follow> {
    if at < 2 || text.get(at - 2..at) != Some("</") {
        return None;
    }
    // A name or `>` is already there.
    if text[at..].starts_with(|c: char| c == '>' || c.is_alphanumeric() || c == '_' || c == '$') {
        return None;
    }
    let name = parsed(language, text, |root, text| {
        let token = root.descendant_for_byte_range(at - 1, at)?;
        let element = ancestors(token).find(|n| {
            n.kind() == "jsx_element" && n.child_by_field_name("open_tag").is_some_and(|o| o.end_byte() <= at - 2)
        })?;
        tag_name(&element.child_by_field_name("open_tag")?, text).map(str::to_owned)
    })?;
    let insert = format!("{name}>");
    let caret = at + insert.len();
    Some(Follow { range: at..at, insert, caret: Some(caret) })
}

/// An edit of `start..end` (the text it put there, replacing `deleted`) inside the name of a tag:
/// the same name for the other tag of the pair, when that one still has the name before the edit.
pub fn rename_partner(language: &str, text: &str, start: usize, end: usize, deleted: &str) -> Option<Follow> {
    parsed(language, text, |root, text| {
        let ident = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '-' | '.' | ':');
        // A deletion at the end of a name is found by the character before it.
        let at = if start == end && start > 0 && text[..start].ends_with(ident) { start - 1 } else { start };
        let node = root.descendant_for_byte_range(at, end.max(at + 1))?;
        let name = ancestors(node).find(|n| n.parent().is_some_and(|p| is_tag(&p)))?;
        let tag = name.parent()?;
        if tag.child_by_field_name("name") != Some(name) || name.start_byte() > start || end > name.end_byte() {
            return None;
        }
        let other = partner(&tag)?.child_by_field_name("name").filter(|n| !n.is_missing())?;
        let (renamed, old) = (text.get(name.byte_range())?, text.get(other.byte_range())?);
        let (prefix, suffix) = (&text[name.start_byte()..start], &text[end..name.end_byte()]);
        let was = old.strip_prefix(prefix).and_then(|s| s.strip_suffix(suffix)) == Some(deleted);
        (was && old != renamed).then(|| Follow { range: other.byte_range(), insert: renamed.to_owned(), caret: None })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` marks the caret right after the typed character; the text after the follow-up, `|` at the caret.
    fn typed(language: &str, text: &str, f: fn(&str, &str, usize) -> Option<Follow>) -> Option<String> {
        let at = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let follow = f(language, &text, at)?;
        let mut out = text.clone();
        out.replace_range(follow.range.clone(), &follow.insert);
        out.insert(follow.caret.unwrap_or(at), '|');
        Some(out)
    }

    #[test]
    fn gt_closes_the_tag_it_ends() {
        for lang in ["tsx", "jsx"] {
            let gt = |t: &str| typed(lang, t, close_on_gt);
            assert_eq!(gt("const a = <div>|;").as_deref(), Some("const a = <div>|</div>;"));
            assert_eq!(
                gt("const a = <div className=\"x\">|;").as_deref(),
                Some("const a = <div className=\"x\">|</div>;")
            );
            assert_eq!(gt("const a = <ul>\n  <li>|\n</ul>;").as_deref(), Some("const a = <ul>\n  <li>|</li>\n</ul>;"));
            assert_eq!(gt("const a = <Foo.Bar>|;").as_deref(), Some("const a = <Foo.Bar>|</Foo.Bar>;"));
            assert_eq!(gt("const a = <>|;").as_deref(), Some("const a = <>|</>;"));
            // Already closed, self-closing, or not a tag at all.
            assert_eq!(gt("const a = <div>|</div>;"), None);
            assert_eq!(gt("const a = <br />|;"), None);
            assert_eq!(gt("const b = 1 >| 2;"), None);
            assert_eq!(gt("const f = () =>| 1;"), None);
            assert_eq!(gt("const s = \"<div>|\";"), None);
        }
        assert_eq!(typed("tsx", "const m = new Map<string>|();", close_on_gt), None);
        assert_eq!(typed("typescript", "const a = <div>|;", close_on_gt), None);
    }

    #[test]
    fn slash_after_lt_completes_the_closing_tag() {
        for lang in ["tsx", "jsx"] {
            let slash = |t: &str| typed(lang, t, complete_close);
            assert_eq!(slash("const a = <div>\n  text\n</|;").as_deref(), Some("const a = <div>\n  text\n</div>|;"));
            assert_eq!(slash("const a = <ul><li>one</li></|;").as_deref(), Some("const a = <ul><li>one</li></ul>|;"));
            assert_eq!(slash("const a = <>x</|;").as_deref(), Some("const a = <>x</>|;"));
            assert_eq!(slash("const a = <div>x</|div>;"), None);
            assert_eq!(slash("const r = /a</|;"), None);
        }
    }

    /// `text` before, the edit as `[old|new]` in `edited`; the text once the other tag follows.
    fn renamed(lang: &str, edited: &str) -> Option<String> {
        let (open, bar, close) = (edited.find('[').unwrap(), edited.find('|').unwrap(), edited.find(']').unwrap());
        let deleted = &edited[open + 1..bar];
        let new = &edited[bar + 1..close];
        let text = format!("{}{new}{}", &edited[..open], &edited[close + 1..]);
        let follow = rename_partner(lang, &text, open, open + new.len(), deleted)?;
        let mut out = text;
        out.replace_range(follow.range, &follow.insert);
        Some(out)
    }

    #[test]
    fn renaming_one_tag_renames_its_pair() {
        for lang in ["tsx", "jsx"] {
            assert_eq!(renamed(lang, "const a = <d[|x]iv>a</div>;").as_deref(), Some("const a = <dxiv>a</dxiv>;"));
            assert_eq!(renamed(lang, "const a = <div>a</[div|span]>;").as_deref(), Some("const a = <span>a</span>;"));
            assert_eq!(renamed(lang, "const a = <di[v|]>a</div>;").as_deref(), Some("const a = <di>a</di>;"));
            assert_eq!(
                renamed(lang, "const a = <div>\n  <div>x</div>\n</[div|main]>;").as_deref(),
                Some("const a = <main>\n  <div>x</div>\n</main>;")
            );
            // Tags that did not match stay as they are; an attribute is no tag name.
            assert_eq!(renamed(lang, "const a = <d[|x]iv>a</span>;"), None);
            assert_eq!(renamed(lang, "const a = <[div|span]>a</nav>;"), None);
            assert_eq!(renamed(lang, "const a = <div id=\"[|x]\">a</div>;"), None);
        }
    }

    #[test]
    fn only_jsx_languages() {
        assert!(is_jsx("typescriptreact") && is_jsx("javascriptreact"));
        assert!(!is_jsx("typescript") && !is_jsx("javascript"));
    }
}
