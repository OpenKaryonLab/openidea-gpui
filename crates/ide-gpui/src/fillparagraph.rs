//! Fill Paragraph: re-wraps the paragraph at the caret to the hard wrap column. A paragraph is a run of line comments
//! with the same marker, of ` * ` lines of a block comment, or of non-blank lines of a plain text file. A blank line, a
//! comment opener or closer, a line with code or a `@tag` line ends it. Elsewhere in code nothing happens.

use crate::actions::{Out, Sel, comment_tokens};
use crate::literals::{Kind, literal_at};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::Node;
use unicode_segmentation::UnicodeSegmentation;

/// Only no-break spaces (`10\u{a0}km`) don't separate words.
fn is_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn solid(text: &str) -> usize {
    text.chars().filter(|c| !is_space(*c)).count()
}

fn words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut gap) = (0, None::<(usize, bool)>);
    for (i, c) in text.char_indices() {
        if is_space(c) {
            let breaks = !matches!(c, '\u{a0}' | '\u{2007}' | '\u{202f}' | '\u{feff}');
            gap = Some(gap.map_or((i, breaks), |(from, b)| (from, b || breaks)));
        } else if let Some((from, breaks)) = gap.take()
            && breaks
        {
            out.push(&text[start..from]);
            start = i;
        }
    }
    out.push(&text[start..]);
    out
}

fn column(text: &str, tab: usize) -> usize {
    text.graphemes(true).fold(0, |at, g| if g == "\t" { at + tab - at % tab } else { at + 1 })
}

/// The marker of a line comment: `token`, its last symbol repeated, `!` and `:` (`///`, `//!`, `#:`), and other symbols
/// up to a space (`#'`, `//----`). `None` when symbols run into a word, as in the directives `//#region`, `//@ts-ignore`.
fn line_marker<'a>(token: &str, text: &'a str) -> Option<&'a str> {
    // A word, an emoji, or one opening quote or bracket (`[` opens a tag) and a word.
    static TEXT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^(?:$|\s|[["`\p{Ps}\p{Pi}]--\[]?[\p{L}\p{N}_]|\p{Emoji_Presentation}|\p{Emoji}\x{FE0F})"#)
            .unwrap()
    });
    let last = token.chars().next_back().filter(|c| !c.is_alphanumeric());
    let rest = text.strip_prefix(token)?;
    let rest = rest.trim_start_matches(|c| matches!(c, '!' | ':') || Some(c) == last);
    if TEXT.is_match(rest) {
        return Some(&text[..text.len() - rest.len()]);
    }
    let after = rest.trim_start_matches(|c: char| !is_space(c) && !c.is_alphanumeric() && c != '_');
    (after.is_empty() || after.starts_with(is_space)).then(|| &text[..text.len() - after.len()])
}

struct Page<'t> {
    text: &'t str,
    lines: Vec<Range<usize>>,
    language: &'t str,
    root: Option<Node<'t>>,
}

impl<'t> Page<'t> {
    /// Without a grammar the text alone tells.
    fn in_comment(&self, at: usize) -> bool {
        self.root.is_none_or(|r| literal_at(r, at).is_some_and(|(_, kind)| kind == Kind::Comment))
    }

    /// What a paragraph's line starts with: its indentation and `//`, `#` or `*`.
    fn marker(&self, n: usize) -> Option<&'t str> {
        let line = &self.text[self.lines[n].clone()];
        let rest = line.trim_start_matches([' ', '\t']);
        let indent = line.len() - rest.len();
        if matches!(self.language, "" | "plaintext" | "text") {
            return Some(&line[..indent]);
        }
        let (token, block) = comment_tokens(self.language);
        // A shebang, and a block comment that starts like a line comment, are no line comments.
        if n == 0 && rest.starts_with("#!") || block.is_some_and(|(open, _)| rest.starts_with(open)) {
            return None;
        }
        let at = self.lines[n].start + indent;
        let marker = token.and_then(|t| line_marker(t, rest)).map(str::len);
        let marker = marker.or((rest.starts_with('*') && !rest.starts_with("*/")).then_some(1));
        marker.filter(|_| self.in_comment(at)).map(|len| &line[..indent + len])
    }

    fn content(&self, n: usize, marker: &str) -> Option<&'t str> {
        if self.marker(n)? != marker {
            return None;
        }
        let text = self.text[self.lines[n].clone()][marker.len()..].trim_matches(is_space);
        (!text.is_empty() && !text.contains("*/")).then_some(text)
    }
}

pub fn fill(text: &str, sels: &[Sel], language: &str, width: usize, tab: usize, root: Option<Node>) -> Option<Out> {
    let head = sels.first()?.head;
    let mut at = 0;
    let lines = text.split('\n').map(|l| (at..at + l.len(), at += l.len() + 1).0).collect();
    let page = Page { text, lines, language, root };
    let caret = page.lines.partition_point(|l| l.end < head);
    let marker = page.marker(caret)?;
    page.content(caret, marker)?;
    // In a comment a `@tag`, `<p>` or list item starts a paragraph of its own.
    static STARTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?i:@|</?(?:p|pre|ul|ol|li)(?:\W|$))").unwrap());
    let starts = |n| !marker.trim().is_empty() && page.content(n, marker).is_some_and(|t| STARTS.is_match(t));
    let (mut first, mut last) = (caret, caret);
    while !starts(first) && first > 0 && page.content(first - 1, marker).is_some() {
        first -= 1;
    }
    while last + 1 < page.lines.len() && !starts(last + 1) && page.content(last + 1, marker).is_some() {
        last += 1;
    }
    let start = &text[page.lines[first].clone()][marker.len()..];
    let blank = start.len() - start.trim_start_matches([' ', '\t']).len();
    let prefix = format!("{marker}{}", &start[..blank]);

    let (mut out, mut current, mut before) = (Vec::new(), String::new(), 0);
    for n in first..=last {
        let content = page.content(n, marker)?;
        if n < caret {
            before += solid(content);
        } else if n == caret {
            before += text.get(page.lines[n].start + marker.len()..head).map_or(0, solid);
        }
        for word in words(content) {
            if current.is_empty() {
                current = word.to_owned();
            } else if column(&format!("{prefix}{current} {word}"), tab) > width {
                out.push(std::mem::replace(&mut current, word.to_owned()));
            } else {
                current = format!("{current} {word}");
            }
        }
    }
    out.push(current);

    let range = page.lines[first].start..page.lines[last].end;
    let insert = out.iter().map(|l| format!("{prefix}{l}")).collect::<Vec<_>>().join("\n");
    if insert == text[range.clone()] {
        return None;
    }
    // The caret stays after the same character of the paragraph.
    let (mut caret, mut pos, mut left) = (range.start + insert.len(), range.start, before);
    for line in &out {
        let count = solid(line);
        if left <= count {
            let mut ends = line.char_indices().filter(|(_, c)| !is_space(*c)).map(|(i, c)| i + c.len_utf8());
            caret = pos + prefix.len() + if left == 0 { 0 } else { ends.nth(left - 1).unwrap_or(line.len()) };
            break;
        }
        left -= count;
        pos += prefix.len() + line.len() + 1;
    }
    let map = |p: usize| match p {
        p if p <= range.start => p,
        p if p >= range.end => p - range.len() + insert.len(),
        _ => range.start,
    };
    let mut to = vec![Sel::caret(caret)];
    to.extend(sels[1..].iter().map(|s| Sel { anchor: map(s.anchor), head: map(s.head) }));
    Some(Out { edits: vec![(range, insert)], sels: to })
}

#[cfg(test)]
mod tests {
    use super::{Sel, fill};

    fn filled(language: &str, marked: &str, width: usize) -> String {
        let at = marked.find('|').unwrap();
        let mut text = marked.replacen('|', "", 1);
        let sels = [Sel::caret(at)];
        let out = crate::smartkeys::parsed(language, &text, |r| Some(fill(&text, &sels, language, width, 4, Some(r))))
            .unwrap_or_else(|| fill(&text, &sels, language, width, 4, None));
        let Some(out) = out else { return marked.to_owned() };
        out.edits.iter().rev().for_each(|(r, new)| text.replace_range(r.clone(), new));
        text.insert(out.sels[0].head, '|');
        text
    }

    #[test]
    fn a_paragraph_of_a_comment_is_wrapped_at_the_column() {
        for (width, from, to) in [
            (
                40,
                "class A {\n  // one two three\n  // four| five six\n  // seven\n  int a;\n}",
                "class A {\n  // one two three four| five six seven\n  int a;\n}",
            ),
            (
                10,
                "// aaa bbb ccc ddd| eee\n// supercalifragilistic x",
                "// aaa bbb\n// ccc ddd|\n// eee\n// supercalifragilistic\n// x",
            ),
            (80, "int a; // trailing\n// a\n// b|\n//\n// c\nint b;", "int a; // trailing\n// a b|\n//\n// c\nint b;"),
            (
                80,
                "/**\n * Returns the\n * sum| of a\n * and b.\n *\n * @param a first\n */\nint f;",
                "/**\n * Returns the sum| of a and b.\n *\n * @param a first\n */\nint f;",
            ),
            (
                80,
                "/**\n * @param a the| first\n *   operand\n * @param b second\n */",
                "/**\n * @param a the| first operand\n * @param b second\n */",
            ),
            (
                80,
                "/**\n * one\n * two|\n * <p>three\n * <pre>\n *   x();\n * </pre>\n */",
                "/**\n * one two|\n * <p>three\n * <pre>\n *   x();\n * </pre>\n */",
            ),
            (80, "/// doc a\n// b|\n// c", "/// doc a\n// b| c"),
            (80, "//a\n//b|", "//a b|"),
            (13, "//привет| мир и труд", "//привет| мир\n//и труд"),
            (12, "//⚠️ slow| path here", "//⚠️ slow|\n//path here"),
            (11, "//✅ done| and more", "//✅ done|\n//and more"),
            (14, "//\"quoted\"| text here", "//\"quoted\"|\n//text here"),
            (80, "//「参数」 说明|\n//返回 值", "//「参数」 说明| 返回 值"),
            (80, "//(see| above)\n//and below", "//(see| above) and below"),
            (13, "// size| is 10\u{a0}km now", "// size| is\n// 10\u{a0}km now"),
            (80, "// 1\u{2007}000|  2\t3", "// 1\u{2007}000| 2 3"),
            (80, "// a| \u{a0} b\u{a0}\n// c", "// a| b c"),
        ] {
            assert_eq!(filled("java", from, width), to);
        }
    }

    #[test]
    fn the_markers_of_other_languages_and_plain_text() {
        for (language, from, to) in [
            ("python", "def f():\n    # one\n    # two|\n    return 1\n", "def f():\n    # one two|\n    return 1\n"),
            ("python", "#!/usr/bin/env python\n# a\n# b|\n", "#!/usr/bin/env python\n# a b|\n"),
            ("rust", "//! crate\n//! doc|\n// plain\n//tight\n", "//! crate doc|\n// plain\n//tight\n"),
            ("r", "#' Adds| two\n#' numbers\n# plain", "#' Adds| two numbers\n# plain"),
            ("plaintext", "hello\n@world|\nfoo", "hello @world| foo"),
            ("plaintext", "Title\n\nalpha\ngamma| delta\n\nnext", "Title\n\nalpha gamma| delta\n\nnext"),
        ] {
            assert_eq!(filled(language, from, 80), to, "{language}");
        }
    }

    #[test]
    fn code_directives_and_comment_openers_are_left_alone() {
        for (language, text) in [
            ("java", "int| a = 1;\nint b = 2;"),
            ("java", "String s = \"// not| a comment\";\nint b;"),
            ("java", "// a\n|\n// b"),
            ("java", "|//#region a b c\n// a\n// b"),
            ("java", "|//[START a b]\n// a"),
            ("java", "|//@ts-ignore a b\n// a"),
            ("lua", "-- note|\n--[==[\nfree text\n]==]"),
            ("r", "#'@param| x the x\n#'@param y the y"),
            ("python", "#!/usr/bin/env| python\n# hello\n"),
        ] {
            assert_eq!(filled(language, text, 10), text);
        }
        for line in ["//════", "//★★★ Section", "//----", "//{{{ Section", "//{", "//[=["] {
            let text = format!("{line}\n//a\n//b|\n{line}");
            assert_eq!(filled("java", &text, 80), format!("{line}\n//a b|\n{line}"));
        }
    }

    #[test]
    fn the_other_carets_stay() {
        let out = fill("// a\n// b\nint x;", &[Sel::caret(9), Sel::caret(16)], "java", 80, 4, None).unwrap();
        assert_eq!(out.sels, [Sel::caret(6), Sel::caret(13)]);
    }
}
