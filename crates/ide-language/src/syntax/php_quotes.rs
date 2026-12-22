//! PhpStorm's Replace quotes: turns the string literal at the caret from single- to double-quoted and back,
//! re-escaping its text so its value stays the same. Not offered on a double-quoted string that interpolates
//! variables or uses an escape a single-quoted string can't express.

use std::ops::Range;
use tree_sitter::{Node, Tree};

/// One character of a literal's value and where the body spells it.
struct Char {
    value: char,
    range: Range<usize>,
}

/// The value of a single-quoted body: only `\\` and `\'` are escapes.
fn single_quoted(body: &str) -> Option<Vec<Char>> {
    let mut out = Vec::new();
    let mut chars = body.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match (c, chars.peek()) {
            ('\\', Some(&(_, next @ ('\\' | '\'')))) => {
                chars.next();
                out.push(Char { value: next, range: at..at + 2 });
            }
            ('\\', None) => return None,
            _ => out.push(Char { value: c, range: at..at + c.len_utf8() }),
        }
    }
    Some(out)
}

/// The value of a double-quoted body, or `None` when it interpolates or needs a double-quoted escape.
fn double_quoted(body: &str) -> Option<Vec<Char>> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(c) = body[at..].chars().next() {
        let mut rest = body[at + c.len_utf8()..].chars();
        let (next, after) = (rest.next(), rest.next());
        match (c, next) {
            ('\\', None) => return None,
            ('\\', Some(value @ ('\\' | '"' | '$'))) => {
                out.push(Char { value, range: at..at + 2 });
                at += 2;
                continue;
            }
            ('\\', Some(next)) if starts_escape(next, after) => return None,
            // PHP names may start with any non-ASCII letter.
            ('$', Some(next)) if next.is_ascii_alphabetic() || matches!(next, '_' | '{') || !next.is_ascii() => {
                return None;
            }
            ('{', Some('$')) => return None,
            _ => {}
        }
        out.push(Char { value: c, range: at..at + c.len_utf8() });
        at += c.len_utf8();
    }
    Some(out)
}

/// Whether a backslash before `next` and `after` is a double-quoted escape other than `\\`, `\"` or `\$`.
fn starts_escape(next: char, after: Option<char>) -> bool {
    match next {
        'n' | 'r' | 't' | 'v' | 'e' | 'f' | '0'..='7' => true,
        'x' => after.is_some_and(|c| c.is_ascii_hexdigit()),
        'u' => after == Some('{'),
        _ => false,
    }
}

/// How `chars[k]` is spelled in a literal quoted with `quote`.
fn spelled(chars: &[Char], k: usize, quote: char) -> String {
    let c = chars[k].value;
    let next = chars.get(k + 1).map(|c| c.value);
    let doubled = match (quote, c) {
        ('\'', '\'') | ('"', '"' | '$') => return format!("\\{c}"),
        // A backslash stays single unless it would escape what follows it.
        ('\'', '\\') => matches!(next, None | Some('\\' | '\'')),
        ('"', '\\') => {
            let after = chars.get(k + 2).map(|c| c.value);
            matches!(next, None | Some('\\' | '"' | '$')) || next.is_some_and(|n| starts_escape(n, after))
        }
        _ => false,
    };
    if doubled { "\\\\".into() } else { c.into() }
}

/// The edits that swap the quotes of the string literal at `caret`.
pub(super) fn replace(tree: &Tree, text: &str, caret: usize) -> Option<Vec<(Range<usize>, String)>> {
    let after = (caret, (caret + 1).min(text.len()));
    let before = (caret.saturating_sub(1), caret);
    [after, before].into_iter().find_map(|(from, to)| {
        let mut node = tree.root_node().descendant_for_byte_range(from, to)?;
        while !matches!(node.kind(), "string" | "encapsed_string") {
            node = node.parent()?;
        }
        swap(node, text)
    })
}

fn swap(node: Node, text: &str) -> Option<Vec<(Range<usize>, String)>> {
    let source = &text[node.byte_range()];
    let open = usize::from(source.starts_with(['b', 'B']));
    let quote = source[open..].chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let body = source[open + 1..].strip_suffix(quote)?;
    let chars = if quote == '\'' { single_quoted(body) } else { double_quoted(body) }?;
    let target = if quote == '\'' { '"' } else { '\'' };
    let start = node.start_byte() + open + 1;
    let mut edits = vec![(start - 1..start, target.to_string())];
    for (k, c) in chars.iter().enumerate() {
        let insert = spelled(&chars, k, target);
        if insert != body[c.range.clone()] {
            edits.push((start + c.range.start..start + c.range.end, insert));
        }
    }
    edits.push((node.end_byte() - 1..node.end_byte(), target.to_string()));
    Some(edits)
}

#[cfg(test)]
mod tests {
    use crate::Syntax;

    const PREFIX: &str = "<?php $x = ";

    fn edited(text: &str, caret: usize) -> Option<String> {
        let edits = Syntax::new().php_replace_quotes(text, caret)?;
        let mut out = text.to_owned();
        for (range, insert) in edits.into_iter().rev() {
            out.replace_range(range, &insert);
        }
        Some(out)
    }

    /// `literal` with its quotes replaced, the caret `at` in it.
    fn at(literal: &str, at: usize) -> Option<String> {
        let out = edited(&format!("{PREFIX}{literal};\n"), PREFIX.len() + at)?;
        Some(out[PREFIX.len()..out.len() - 2].to_owned())
    }

    #[test]
    fn the_value_stays_the_same_both_ways() {
        for (from, to) in [
            (r"'plain'", r#""plain""#),
            (r"'it\'s'", r#""it's""#),
            (r#"'say "hi" to $name {$x}'"#, r#""say \"hi\" to \$name {\$x}""#),
            ("''", r#""""#),
            ("b'bytes'", r#"b"bytes""#),
            (r"'C:\Users\new'", r#""C:\Users\\new""#),
            (r"'\d+\.\w'", r#""\d+\.\w""#),
            (r"'a\\b'", r#""a\b""#),
            (r"'dir\\'", r#""dir\\""#),
            (r"'\x41 \xZ \u{41} \u0041 \0 \e'", r#""\\x41 \xZ \\u{41} \u0041 \\0 \\e""#),
            (r#"'\"'"#, r#""\\\"""#),
            (r"'\$'", r#""\\\$""#),
            (r#""it's""#, r"'it\'s'"),
            (r#""say \"hi\" for \$5""#, r#"'say "hi" for $5'"#),
            (r#""costs $ 5, $1, {not} $""#, "'costs $ 5, $1, {not} $'"),
            (r#""C:\\Users\\""#, r"'C:\Users\\'"),
            (r#""\\'""#, r"'\\\''"),
        ] {
            assert_eq!(at(from, 0).as_deref(), Some(to), "{from}");
        }
        for same in [r"'it\'s'", r"'C:\Users\new'", r#"'say "hi" $x'"#, r"'dir\\'"] {
            assert_eq!(at(&at(same, 0).unwrap(), 0).as_deref(), Some(same));
        }
    }

    #[test]
    fn it_is_not_offered_where_a_single_quoted_string_cannot_keep_the_value() {
        for literal in [
            r#""hi $name""#,
            r#""hi {$user->name}""#,
            r#""hi ${name}""#,
            r#""hi $имя""#,
            r#""line\n""#,
            r#""\101""#,
            r#""\x41""#,
            r#""\u{41}""#,
            "<<<EOT\nhi\nEOT",
            "<<<'EOT'\nhi\nEOT",
            "strlen('a')",
        ] {
            assert_eq!(at(literal, 0), None, "{literal}");
        }
        assert_eq!(edited("<?php $x = 'abc';\n", 0), None);
    }

    #[test]
    fn the_caret_may_be_anywhere_in_the_string_of_php_only() {
        assert_eq!(at("'abc'", 2).as_deref(), Some(r#""abc""#));
        assert_eq!(at("'abc'", 5).as_deref(), Some(r#""abc""#));
        let inside = r#""{$a['k']}""#;
        assert_eq!(at(inside, inside.find(']').unwrap()).as_deref(), Some(r#""{$a["k"]}""#));
        let page = "<script>var a = 'x';</script>\n<?php $b = 'x';\n";
        assert_eq!(edited(page, page.find("'x").unwrap()), None);
        assert_eq!(
            edited(page, page.rfind("'x").unwrap()).as_deref(),
            Some("<script>var a = 'x';</script>\n<?php $b = \"x\";\n")
        );
    }
}
