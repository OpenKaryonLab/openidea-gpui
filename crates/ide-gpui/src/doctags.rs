//! The parts of documentation comments, as IntelliJ colours them: a block tag at the start of a line and an inline
//! `{@tag`, the value some tags take (a `@param` name, a KDoc subject or `[link]`, a PHPDoc `$variable`) and HTML markup.
//! In Java the `///` lines of a Markdown comment (JEP 467) count too.

use fancy_regex::Regex as Fancy;
use regex::Regex;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Body,
    Tag,
    Value,
    Markup,
}

impl Kind {
    /// Its name in the highlight theme.
    pub fn style(self) -> &'static str {
        match self {
            Kind::Body => "comment.doc",
            Kind::Tag => "comment.doc.tag",
            Kind::Value => "comment.doc.value",
            Kind::Markup => "comment.doc.markup",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Java,
    Kotlin,
    Script,
    Php,
}

fn dialect(language: &str) -> Option<Dialect> {
    Some(match language {
        "java" => Dialect::Java,
        "kotlin" => Dialect::Kotlin,
        "javascript" | "typescript" | "javascriptreact" | "typescriptreact" => Dialect::Script,
        "php" => Dialect::Php,
        _ => return None,
    })
}

pub fn supported(language: &str) -> bool {
    dialect(language).is_some()
}

macro_rules! regex {
    ($name:ident, $type:ident, $re:expr) => {
        static $name: LazyLock<$type> = LazyLock::new(|| $type::new($re).unwrap());
    };
}

regex!(BLOCK_TAG, Regex, r"^@[A-Za-z][A-Za-z0-9_\\-]*");
regex!(INLINE_TAG, Regex, r"\{@[A-Za-z][A-Za-z0-9_-]*");
regex!(INLINE, Regex, r"\{@[^{}]*\}");
// Known HTML elements only, so generics such as `List<String>` stay text.
regex!(
    MARKUP,
    Regex,
    r"(?i)</?(?:a|abbr|b|big|blockquote|caption|cite|code|dd|del|details|div|dl|dt|em|h[1-6]|i|ins|kbd|li|ol|p|pre|q|s|samp|section|small|span|strong|sub|summary|sup|table|tbody|td|th|thead|tr|tt|u|ul|var|br|hr|img)\b[^<>]*>"
);
regex!(KDOC_LINK, Fancy, r"\[[^\[\]\n]+\](?![(\[])");
// `[List]`, `[text][List]`, `[String#chars()]`; an escaped `\[` is matched to be skipped.
regex!(JAVA_LINK, Fancy, r"\\.|\[[\w$.#/]+(?:\((?:\\.|[^()\[\]\\])*\))?\](?![(\[])");
regex!(CODE_FENCE, Fancy, r"^\s*(`{3,}(?=[^`]*$)|~{3,})(.*)$");
regex!(CODE_SPAN, Fancy, r"(`+)(?:[^`]|[^`].*?[^`])\1(?!`)");
regex!(JAVA_VALUE, Regex, r"^\s+(<\w+>|[\w$]+)");
regex!(KDOC_SUBJECT, Regex, r"^\s+(\[[^\]\n]+\]|[\w.]+)");
regex!(PHP_VALUED, Regex, r"^@(?:[a-z]+-)?(?:param|var|property(?:-read|-write)?)$");
regex!(PHP_VALUE, Regex, r"^.*?(?:\s|&|\.\.\.)(\$[A-Za-z_]\w*)");

impl Dialect {
    /// The value of a block tag in `rest`, the line after it.
    fn value(self, tag: &str, rest: &str) -> Option<Range<usize>> {
        let of = |regex: &Regex| Some(regex.captures(rest)?.get(1)?.range());
        match self {
            Dialect::Java if tag == "@param" => of(&JAVA_VALUE),
            Dialect::Kotlin
                if matches!(tag, "@param" | "@property" | "@throws" | "@exception" | "@see" | "@sample") =>
            {
                of(&KDOC_SUBJECT)
            }
            Dialect::Php if PHP_VALUED.is_match(tag) => of(&PHP_VALUE),
            _ => None,
        }
    }
}

type Part = (Range<usize>, Kind);

fn shifted(range: Range<usize>, by: usize) -> Range<usize> {
    range.start + by..range.end + by
}

/// The text of a comment line from `base`, after its asterisks: the block tag it starts with.
fn block_tag(dialect: Dialect, text: &str, base: usize, out: &mut Vec<Part>) {
    let Some(tag) = BLOCK_TAG.find(text) else { return };
    out.push((shifted(tag.range(), base), Kind::Tag));
    if let Some(value) = dialect.value(tag.as_str(), &text[tag.end()..]) {
        out.push((shifted(value, base + tag.end()), Kind::Value));
    }
}

fn inline_tags(text: &str, base: usize, out: &mut Vec<Part>) {
    out.extend(INLINE_TAG.find_iter(text).map(|m| (base + m.start() + 1..base + m.end(), Kind::Tag)));
}

fn markup(text: &str, base: usize, out: &mut Vec<Part>) {
    out.extend(MARKUP.find_iter(text).map(|m| (shifted(m.range(), base), Kind::Markup)));
}

/// The lines of the `/** */` comment `text`, which starts at `start`.
fn block_comment(dialect: Dialect, text: &str, start: usize, out: &mut Vec<Part>) {
    let text = text.strip_suffix("*/").unwrap_or(text);
    let mut at = 0;
    for whole in text.split_inclusive('\n') {
        let skip = if at == 0 { 3 } else { 0 };
        let (line, base) = (whole[skip..].trim_end_matches(['\r', '\n']), start + at + skip);
        let body = line.trim_start().trim_start_matches('*').trim_start();
        block_tag(dialect, body, base + line.len() - body.len(), out);
        if dialect == Dialect::Kotlin {
            let links = KDOC_LINK.find_iter(line).flatten();
            out.extend(links.map(|m| (shifted(m.range(), base), Kind::Value)));
        } else {
            inline_tags(line, base, out);
            markup(line, base, out);
        }
        at += whole.len();
    }
}

fn blank(text: &str) -> String {
    " ".repeat(text.len())
}

/// One `///` line that is not in a code fence; tags and links in `code spans` are text.
fn markdown_line(line: &str, base: usize, out: &mut Vec<Part>) {
    let text = CODE_SPAN.replace_all(line, |m: &fancy_regex::Captures| blank(&m[0]));
    let body = text.trim_start();
    block_tag(Dialect::Java, body, base + text.len() - body.len(), out);
    inline_tags(&text, base, out);
    let plain: Cow<str> = INLINE.replace_all(&text, |m: &regex::Captures| blank(&m[0]));
    let links = JAVA_LINK.find_iter(&plain).flatten().filter(|m| m.as_str().starts_with('['));
    out.extend(links.map(|m| (shifted(m.range(), base), Kind::Value)));
    markup(&text, base, out);
}

/// The code fence still open after a line's `text`, given the one open before it.
fn fence_after(text: &str, open: Option<String>) -> Option<String> {
    let Ok(Some(m)) = CODE_FENCE.captures(text) else { return open };
    match open {
        None => Some(m[1].to_owned()),
        Some(open) => Some(open).filter(|open| !(m[1].starts_with(open.as_str()) && m[2].trim().is_empty())),
    }
}

/// The comments of `root`, in order.
fn comments(root: tree_sitter::Node<'_>) -> Vec<Range<usize>> {
    let mut cursor = root.walk();
    let mut out = Vec::new();
    loop {
        let comment = cursor.node().kind().contains("comment");
        if comment {
            out.push(cursor.node().byte_range());
        }
        if !comment && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return out;
            }
        }
    }
}

/// The documentation comments of `text` in their parts, in order and without overlaps.
pub fn find(text: &str, language: &str) -> Vec<Part> {
    let Some(dialect) = dialect(language) else { return Vec::new() };
    let comments = crate::smartkeys::parsed(language, text, |root| Some(comments(root))).unwrap_or_default();
    let mut out = Vec::new();
    // The code fence open in a run of `///` lines, and where its last line ends.
    let (mut fence, mut last) = (None, None);
    for comment in comments {
        // Some grammars end a line comment after its line break.
        let source = text[comment.clone()].trim_end_matches(['\r', '\n']);
        let comment = comment.start..comment.start + source.len();
        let mut parts = Vec::new();
        if source.starts_with("/**") && !source.starts_with("/**/") {
            block_comment(dialect, source, comment.start, &mut parts);
        } else if dialect == Dialect::Java && source.starts_with("///") && !source.starts_with("////") {
            let row = text[..comment.start].rfind('\n').map_or(0, |i| i + 1);
            if !text[row..comment.start].trim().is_empty() {
                continue;
            }
            let next = |end: usize| text[end..row].trim_end_matches(['\r', '\n']).is_empty() && row - end <= 2;
            if !last.is_some_and(next) {
                fence = None;
            }
            let before = fence.is_some();
            fence = fence_after(&source[3..], fence);
            if !before && fence.is_none() {
                markdown_line(&source[3..], comment.start + 3, &mut parts);
            }
            last = Some(comment.end);
        } else {
            continue;
        }
        parts.sort_by_key(|(range, _)| range.start);
        let mut at = comment.start;
        for (range, kind) in parts {
            if range.start < at {
                continue;
            }
            if range.start > at {
                out.push((at..range.start, Kind::Body));
            }
            at = range.end;
            out.push((range, kind));
        }
        if at < comment.end {
            out.push((at..comment.end, Kind::Body));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// The coloured parts besides the comments' own text.
    fn parts(language: &str, text: &str) -> Vec<String> {
        let found = find(text, language);
        assert!(found.windows(2).all(|w| w[0].0.end <= w[1].0.start), "{found:?}");
        let parts = found.into_iter().filter(|(_, kind)| *kind != Kind::Body);
        parts.map(|(range, kind)| format!("{:?} {}", kind, &text[range])).collect()
    }

    fn body(language: &str, text: &str) -> String {
        find(text, language).into_iter().map(|(range, _)| &text[range]).collect::<Vec<_>>().join("")
    }

    #[test]
    fn javadoc_tags_values_and_markup() {
        let text = "/**\n * Sums {@link Math#addExact} values, mail dev@example.com.\n * <p>Second @param paragraph, \
                    List<String> stays text.</p>\n * @param <T> the type\n * @param left the left\n * @return the sum\n \
                    * @throws ArithmeticException on overflow\n */\n/* @param plain */\n// @param line\nclass A { String \
                    s = \"/** @param x */\"; /**/ }\n/** @deprecated use {@link B} */";
        assert_eq!(
            parts("java", text),
            [
                "Tag @link",
                "Markup <p>",
                "Markup </p>",
                "Tag @param",
                "Value <T>",
                "Tag @param",
                "Value left",
                "Tag @return",
                "Tag @throws",
                "Tag @deprecated",
                "Tag @link"
            ]
        );
        let body = body("java", text);
        assert!(body.contains("mail dev@example.com") && !body.contains("plain") && !body.contains("line"));
    }

    #[test]
    fn java_markdown_comments() {
        let text = [
            "/// Sums {@link Math#addExact} values as [Math#addExact(int, int)], see [the list][java.util.List].",
            "/// Also [String#copyValueOf(char\\[\\])] and <b>bold</b>.",
            "/// Text: `@param [Code]`, ``{@code `x`} [Code]``, {@code [Code]}, \\[Escaped], [a note], [site](https://example.com), a[0][1].",
            "/// @param <T> the type",
            "///   @param left the [Left]",
            "/// ```java",
            "/// @Override [Code]",
            "/// ~~~",
            "/// {@code still code}",
            "/// ```",
            "/// @return the sum",
            "//// @param banner",
            "// @param line",
            "int a; /// @param trailing",
            "String s = \"\"\"",
            "  /// @param text",
            "  \"\"\";",
            "/// ~~~",
            "/// @param unclosed",
            "int b;",
            "/// @since 1",
        ]
        .join("\n");
        assert_eq!(
            parts("java", &text),
            [
                "Tag @link",
                "Value [Math#addExact(int, int)]",
                "Value [java.util.List]",
                "Value [String#copyValueOf(char\\[\\])]",
                "Markup <b>",
                "Markup </b>",
                "Tag @code",
                "Value [1]",
                "Tag @param",
                "Value <T>",
                "Tag @param",
                "Value left",
                "Value [Left]",
                "Tag @return",
                "Tag @since"
            ]
        );
        assert_eq!(
            body("java", "/// Books a room.\n/// @param id the id\n// Plain note.\nint a; /// Trailing note.\n"),
            "/// Books a room./// @param id the id"
        );
        assert_eq!(parts("typescript", "/// @param x {@link A}\nlet a = 1;"), [""; 0]);
    }

    #[test]
    fn kdoc_subjects_and_links() {
        let text = "/**\n * Adds [a] to b, see [Math.max] or [the docs](https://example.com).\n * @param a the a\n * \
                    @throws IllegalStateException never\n * @return the sum, {@link Foo} is not KDoc\n */\nfun f(a: Int) \
                    = a // @param x\n/* @param plain */";
        assert_eq!(
            parts("kotlin", text),
            [
                "Value [a]",
                "Value [Math.max]",
                "Tag @param",
                "Value a",
                "Tag @throws",
                "Value IllegalStateException",
                "Tag @return"
            ]
        );
        let nested =
            "/* plain\n/** @param hidden */\n * @return hidden\n */\n/** docs\n/* nested */\n * @return shown\n */";
        assert_eq!(parts("kotlin", nested), ["Tag @return"]);
    }

    #[test]
    fn jsdoc_and_phpdoc_tags() {
        let text = "/**\n * Formats {@link Date} values for user@example.com.\n * @param {string} name the name\n * \
                    @returns {string}\n */\n/* @param plain */\nconst s = '/** @param x */';";
        for language in ["javascript", "typescript", "javascriptreact", "typescriptreact"] {
            assert_eq!(parts(language, text), ["Tag @link", "Tag @param", "Tag @returns"], "{language}");
        }
        let text = "<?php\n/**\n * Finds a user, {@inheritDoc}\n * @param int|string $id the id\n * @param array<int, \
                    string> ...$rest\n * @var Foo&Bar $x\n * @return ?User\n */\nfunction find($id) {} # @param \
                    $y\n/* @param int $z */";
        assert_eq!(
            parts("php", text),
            [
                "Tag @inheritDoc",
                "Tag @param",
                "Value $id",
                "Tag @param",
                "Value $rest",
                "Tag @var",
                "Value $x",
                "Tag @return"
            ]
        );
        assert_eq!(parts("rust", "/** @param x */\nfn f() {}"), [""; 0]);
    }

    #[test]
    fn a_long_comment_keeps_its_tags() {
        let text = format!("/**\n{} */\n", " * @param item description\n".repeat(20_000));
        assert_eq!(find(&text, "java").iter().filter(|(_, kind)| *kind == Kind::Tag).count(), 20_000);
    }
}
