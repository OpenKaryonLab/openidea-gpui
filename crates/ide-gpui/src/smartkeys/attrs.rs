//! What typing adds to a tag: the quotes of an attribute's value on `=`, and the closing tag of an HTML element in
//! a Javadoc comment on `>`.

use super::markup::{Dialect, Doc, Kind};
use regex::Regex;
use std::sync::LazyLock;

/// How far back an open `{{` or `{%` is looked for.
const TEMPLATE_CODE: usize = 2000;

fn floor(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Svelte and Astro stay out: their values are as often `{expressions}`.
pub fn quotes_apply(language: &str) -> bool {
    Dialect::of(language).is_some_and(|d| d != Dialect::Component) || language == "vue"
}

/// Whether the `=` typed before `at` follows the name of an attribute without a value in a tag.
pub fn opens_value(language: &str, text: &str, at: usize) -> bool {
    let Some(before) = text.get(..at).and_then(|t| t.strip_suffix('=')) else { return false };
    if !quotes_apply(language) || text.len() > 1 << 20 {
        return false;
    }
    let (Some(dialect), pos) = (Dialect::of(language), before.len()) else { return false };
    if !(text[at..].is_empty() || text[at..].starts_with(|c: char| c.is_whitespace() || matches!(c, '/' | '>'))) {
        return false;
    }
    let code = &before[floor(text, pos.saturating_sub(TEMPLATE_CODE))..];
    let open = |mark: &str, end: &str| code.rfind(mark).is_some_and(|i| !code[i..].contains(end));
    if open("{{", "}}") || open("{%", "%}") {
        return false;
    }
    let text = format!("{before}{}", &text[at..]);
    let doc = Doc::parse(&text, dialect);
    let Some(token) = doc.token_at(pos, true).map(|i| &doc.tokens[i]) else { return false };
    if !matches!(token.kind, Kind::Open | Kind::Empty) {
        return false;
    }
    let Some(attr) = token.attrs.iter().find(|a| a.name.end == pos && a.value.is_none()) else { return false };
    if attr.range.end != pos || text[attr.name.clone()].contains(['{', '}']) {
        return false;
    }
    // `a <b && c` in a template's code reads as a tag with attributes.
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""[^"]*"|'[^']*'"#).unwrap());
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&&|\|\||;|\s\?\s").unwrap());
    !CODE.is_match(&QUOTED.replace_all(&text[token.range.start..attr.range.start], ""))
}

const PAIRED: &str = "a|abbr|b|big|blockquote|caption|cite|code|dd|del|details|div|dl|dt|em|h[1-6]|i|ins|kbd|li|ol|p|pre|q|s|samp|section|small|span|strong|sub|summary|sup|table|tbody|td|th|thead|tr|tt|u|ul|var";

/// An opening HTML tag still missing its `>`, at the end of the text; its name is the second group.
static OPEN_TAG: LazyLock<Regex> = LazyLock::new(|| {
    let attributes = r#"(?:\s+[a-z][\w-]*(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s"'<>]+))?)*"#;
    Regex::new(&format!(r"(?i)(^|.)<({PAIRED}){attributes}\s*$")).unwrap()
});
static TYPE_PARAMETER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\s/*]*@param\s+<\w+$").unwrap());

/// `text` without its inline tags (`{@code List<b>}`), whose text is not HTML; `true` when it ends inside one.
fn without_inline_tags(text: &str) -> (String, bool) {
    let (mut html, mut depth) = (String::new(), 0);
    for (i, c) in text.char_indices() {
        if if depth > 0 { c == '{' } else { text[i..].starts_with("{@") } {
            depth += 1;
        } else if depth > 0 && c == '}' {
            depth -= 1;
        } else if depth == 0 {
            html.push(c);
        }
    }
    (html, depth > 0)
}

/// The `name` tags of `text` without a partner in it: opening ones, and closing ones before them.
fn unpaired(text: &str, name: &str) -> (usize, usize) {
    let Ok(tags) = Regex::new(&format!(r"(?i)<(/?){}\b[^<>]*>", regex::escape(name))) else { return (0, 0) };
    let (mut open, mut close) = (0, 0);
    for m in tags.captures_iter(text) {
        match (m[1].is_empty(), open) {
            (true, _) => open += 1,
            (false, 0) => close += 1,
            (false, _) => open -= 1,
        }
    }
    (open, close)
}

/// The Javadoc comment of a Java file around `at`: strings and other comments before it are told apart.
fn javadoc(text: &str, at: usize) -> Option<std::ops::Range<usize>> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < at {
        let rest = &text.as_bytes()[i..];
        let end = if rest.starts_with(b"/*") {
            let end = text[i + 2..].find("*/").map_or(text.len(), |n| i + n + 4);
            if at < end && i < at {
                return (rest.starts_with(b"/**") && at >= i + 3).then_some(i..end);
            }
            end
        } else if rest.starts_with(b"//") {
            text[i..].find('\n').map_or(text.len(), |n| i + n)
        } else if rest.starts_with(b"\"\"\"") {
            text[i + 3..].find("\"\"\"").map_or(text.len(), |n| i + n + 6)
        } else if matches!(rest[0], b'"' | b'\'') {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != rest[0] && bytes[j] != b'\n' {
                j += if bytes[j] == b'\\' { 2 } else { 1 };
            }
            j + 1
        } else {
            i + 1
        };
        i = end;
    }
    None
}

/// The closing tag the `>` typed before `at` in a Javadoc comment calls for.
pub fn javadoc_closing_tag(text: &str, at: usize) -> Option<String> {
    let before = text.get(..at)?.strip_suffix('>')?;
    let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
    let m = OPEN_TAG.captures(line)?;
    let name = &m[2];
    let upper = name.starts_with(|c: char| c.is_ascii_uppercase());
    // Type variables: `<S>`, `Map<TR>`, `@param <A>`. A tag right after a word (`H<sub>`) is lower case.
    let word = m[1].ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'));
    if upper && (name.len() == 1 || word) || TYPE_PARAMETER.is_match(line) {
        return None;
    }
    let comment = javadoc(text, at)?;
    let (above, open) = without_inline_tags(&text[comment.start..before.len()]);
    if open {
        return None;
    }
    // The `>` of an element that has its closing tag was deleted and is typed again.
    let (below, _) = without_inline_tags(&text[at..comment.end]);
    // Elements whose closing tag HTML lets you leave out: an earlier open one says nothing.
    let optional = matches!(name.to_ascii_lowercase().as_str(), "p" | "li" | "dd" | "dt" | "td" | "th" | "tr");
    let earlier = if optional { 0 } else { unpaired(&above, name).0 };
    (unpaired(&below, name).1 <= earlier).then(|| format!("</{name}>"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quotes(language: &str, marked: &str) -> bool {
        let at = marked.find('|').unwrap() + 1;
        opens_value(language, &marked.replacen('|', "=", 1), at)
    }

    #[test]
    fn equals_after_an_attribute_name_opens_its_value() {
        for (language, text) in [
            ("html", "<div class|></div>"),
            ("html", "<div class| id=\"a\">"),
            ("html", "<input disabled| />"),
            ("html", "<div class|"),
            ("xml", "<a><b x:y|/></a>"),
            ("vue", "<template><p :class|></p></template>"),
            ("vue", "<p @click.prevent|>"),
            ("html", "<div {{ attrs }} class|>"),
            ("php", "<?php if ($a < 1) {} ?><a href|>"),
        ] {
            assert!(quotes(language, text), "{text}");
        }
        for (language, text) in [
            ("html", "<div class|=\"a\">"),
            ("html", "<div cl|ass>"),
            ("html", "a|"),
            ("html", "<div>a|</div>"),
            ("html", "<div class=\"a|\">"),
            ("html", "<div|>"),
            ("html", "{% if a <b && c| %}"),
            ("html", "<script>a|</script>"),
            ("svelte", "<div class|></div>"),
            ("php", "<?php if ($a <b && $c|) {} ?>"),
            ("typescriptreact", "<div class|></div>"),
        ] {
            assert!(!quotes(language, text), "{text}");
        }
    }

    fn doc(body: &str) -> String {
        format!("class A {{\n/**\n * {body}\n */\nvoid f() {{}}\n}}")
    }

    fn closing(marked: &str) -> Option<String> {
        let at = marked.find('|').unwrap() + 1;
        javadoc_closing_tag(&marked.replacen('|', ">", 1), at)
    }

    #[test]
    fn gt_closes_an_html_tag_in_javadoc() {
        for (body, tag) in [
            ("a <code| b", "</code>"),
            ("H<sub|", "</sub>"),
            ("<PRE|", "</PRE>"),
            ("<a href=\"https://example.com/a?b=1\"|", "</a>"),
            ("files src/*.java are <b|", "</b>"),
            ("<b| and <b>more</b>", "</b>"),
            ("<ul>\n * <li><ul|\n * </ul>", "</ul>"),
            ("<ul|\n * <ul>\n * </ul>", "</ul>"),
            ("<i| {@code </i>}", "</i>"),
            ("@param a the <b|", "</b>"),
            ("{@code x} <b|", "</b>"),
        ] {
            assert_eq!(closing(&doc(body)).as_deref(), Some(tag), "{body}");
        }
        for body in [
            "<br|",
            "<img src='a.png'|",
            "</b|",
            "<p/|",
            "<|",
            "x |",
            "a <b && c |",
            "<b|bold</b> and <b>more</b>",
            "<ul|\n *   <li>a</li>\n * </ul>",
            "<li>a\n * <li|b</li>",
            "<a title=\"x|",
            "List<S|",
            "Map<TR|",
            "@param <A|",
            "{@code <b|}",
            "{@code if (a) { x } <b|}",
            "{@snippet :\n * <b|\n * }",
        ] {
            assert_eq!(closing(&doc(body)), None, "{body}");
        }
        assert_eq!(closing("/* <b| */"), None);
        assert_eq!(closing("// <b|"), None);
        assert_eq!(closing("String s = \"/** <b|\";"), None);
        assert_eq!(closing("/** <b| */ /** x</b> */").as_deref(), Some("</b>"));
    }
}
