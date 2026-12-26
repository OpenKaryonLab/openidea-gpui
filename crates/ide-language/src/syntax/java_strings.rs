//! IntelliJ IDEA's Java intentions Copy String Concatenation Text to the Clipboard and Copy String Literal Text to the
//! Clipboard: the text a concatenation builds, with `?` for each operand that is no literal, or a literal's value; and
//! Break string on '\n' and Replace with regular string literal, which put each line of a literal's or a text block's
//! text in a literal of its own.

use crate::{LanguageId, Syntax};
use regex_lite::Regex;
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::Node;

/// What the intention at the caret copies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaString {
    pub concatenation: bool,
    pub text: String,
}

/// The edits, in order, of an action that rewrites a string literal.
pub type JavaStringEdits = Vec<(Range<usize>, String)>;

impl Syntax {
    /// Break string on '\n' for the Java string literal at byte `caret`: a literal per line of its text, joined with
    /// `+`. `None` without a `\n` before the end of the text. `unit` is one level of indentation.
    pub fn java_break_string(&self, text: &str, caret: usize, unit: &str) -> Option<JavaStringEdits> {
        self.analyze(&LanguageId::new("java"), text, |_, tree, text| {
            let literal = literal_at(tree.root_node(), text, caret)?;
            if slice(text, literal).starts_with("\"\"\"") {
                return None;
            }
            let (from, to) = (literal.start_byte(), literal.end_byte());
            let body = text.get(from + 1..to - 1)?;
            let insert = format!("\"{}\"", separator(text, from, unit));
            let mut edits = Vec::new();
            let mut chars = body.char_indices();
            while let Some((_, c)) = chars.next() {
                if c != '\\' {
                    continue;
                }
                let Some((at, escape)) = chars.next() else { break };
                if escape == 'n' && at + 1 < body.len() {
                    let at = from + 1 + at + 1;
                    edits.push((at..at, insert.clone()));
                }
            }
            if edits.is_empty() {
                return None;
            }
            if binds_tighter(literal) {
                edits.insert(0, (from..from, "(".into()));
                edits.push((to..to, ")".into()));
            }
            Some(edits)
        })
    }

    /// Replace with regular string literal for the Java text block at byte `caret`: a string literal, or a literal per
    /// line of the text joined with `+`. `None` when the text can't be carried over as it is written.
    pub fn java_text_block_to_string(&self, text: &str, caret: usize, unit: &str) -> Option<JavaStringEdits> {
        self.analyze(&LanguageId::new("java"), text, |_, tree, text| {
            let block = literal_at(tree.root_node(), text, caret)?;
            let body = text_block_lines(slice(text, block))?.join("\n");
            if UNSAFE.is_match(&body) {
                return None;
            }
            let mut pieces = vec![String::new()];
            let mut chars = body.chars();
            while let Some(c) = chars.next() {
                let piece = pieces.last_mut()?;
                match c {
                    '\\' => match chars.next()? {
                        // `\` at the end of a line joins it with the next one.
                        '\n' => {}
                        escape => piece.extend(['\\', escape]),
                    },
                    '"' => piece.push_str("\\\""),
                    '\n' => {
                        piece.push_str("\\n");
                        pieces.push(String::new());
                    }
                    c => piece.push(c),
                }
            }
            // The closing delimiter on its own line adds no text after the last line break.
            if pieces.len() > 1 && pieces.last().is_some_and(String::is_empty) {
                pieces.pop();
            }
            let literals: Vec<String> = pieces.iter().map(|piece| format!("\"{piece}\"")).collect();
            let mut insert = literals.join(&separator(text, block.start_byte(), unit));
            if literals.len() > 1 && binds_tighter(block) {
                insert = format!("({insert})");
            }
            Some(vec![(block.byte_range(), insert)])
        })
    }

    /// The string concatenation, else the string literal, around byte `caret` of a Java `text`.
    pub fn java_string_at(&self, lang: &LanguageId, text: &str, caret: usize) -> Option<JavaString> {
        self.analyze(lang, text, |g, tree, text| {
            if g.spec.name != "java" {
                return None;
            }
            let root = tree.root_node();
            // Both sides of the caret, the text after it first.
            [caret, caret.saturating_sub(1)].into_iter().find_map(|at| {
                let node = root.descendant_for_byte_range(at, at)?;
                if let Some(chain) = concatenation(node, text) {
                    return Some(JavaString { concatenation: true, text: chain_text(chain, text) });
                }
                let literal = enclosing(node, |n| n.kind() == "string_literal")?;
                (literal.start_byte() < caret && caret < literal.end_byte())
                    .then(|| JavaString { concatenation: false, text: value(literal, text).unwrap_or_default() })
            })
        })
    }
}

/// Escapes that would mean something else in a string literal: `\u0022` and other Unicode escapes for a quote, a
/// backslash or white space, which Java reads before it splits the code into tokens, and an octal escape that the next
/// line's digit would join (`\1\` + line break + `2`).
static UNSAFE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\\u+(?:00(?:22|5c|0[9a-d]|1[c-f]|20)|1680|20(?:0[0-689a]|2[89]|5f)|3000)|\\[0-7]{1,2}(?:\\\n)+(?:[0-7]|\\u+003[0-7])",
    )
    .unwrap()
});

fn slice<'a>(text: &'a str, node: Node) -> &'a str {
    &text[node.byte_range()]
}

/// The complete string literal at `caret`, its ends included; a string template (`STR."…"`) isn't one.
fn literal_at<'t>(root: Node<'t>, text: &str, caret: usize) -> Option<Node<'t>> {
    let literal = [Some(caret), caret.checked_sub(1)].into_iter().flatten().find_map(|at| {
        let node = root.descendant_for_byte_range(at, at)?;
        [Some(node), node.parent()].into_iter().flatten().find(|n| n.kind() == "string_literal")
    })?;
    (!literal.has_error() && !text[..literal.start_byte()].ends_with('.')).then_some(literal)
}

/// Whether `literal` belongs to something that binds tighter than `+`: `"a\nb".length()`, `(Object) "a\nb"`.
fn binds_tighter(literal: Node) -> bool {
    literal.parent().is_some_and(|p| {
        matches!(p.kind(), "method_invocation" | "field_access" | "method_reference" | "cast_expression")
    })
}

/// What separates the literals of a concatenation that replaces the literal at `from`: `+` and a line break.
fn separator(text: &str, from: usize, unit: &str) -> String {
    let before = &text[text[..from].rfind('\n').map_or(0, |i| i + 1)..from];
    let indent = &before[..before.len() - before.trim_start().len()];
    // A literal that starts its line is indented already.
    let deeper = if matches!(before.trim(), "" | "+") { String::new() } else { unit.repeat(2) };
    format!(" +\n{indent}{deeper}")
}

fn enclosing<'t>(node: Node<'t>, wanted: impl Fn(Node<'t>) -> bool) -> Option<Node<'t>> {
    let mut at = Some(node);
    while let Some(n) = at {
        if wanted(n) {
            return Some(n);
        }
        let kind = n.kind();
        if kind.ends_with("_statement")
            || kind.ends_with("_declaration")
            || kind == "block"
            || kind == "lambda_expression"
        {
            return None;
        }
        at = n.parent();
    }
    None
}

fn is_plus(node: Node, text: &str) -> bool {
    node.kind() == "binary_expression" && node.child_by_field_name("operator").is_some_and(|o| slice(text, o) == "+")
}

/// The whole `a + b + …` chain around `node`, when one of its operands is a string literal.
fn concatenation<'t>(node: Node<'t>, text: &str) -> Option<Node<'t>> {
    let mut chain = enclosing(node, |n| is_plus(n, text))?;
    while let Some(parent) = chain.parent().filter(|p| is_plus(*p, text)) {
        chain = parent;
    }
    operands(chain, text).iter().any(|o| o.kind() == "string_literal").then_some(chain)
}

fn operands<'t>(chain: Node<'t>, text: &str) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    let mut at = Some(chain);
    while let Some(n) = at {
        if !is_plus(n, text) {
            out.push(n);
            break;
        }
        out.extend(n.child_by_field_name("right"));
        at = n.child_by_field_name("left");
    }
    out.reverse();
    out
}

fn chain_text(chain: Node, text: &str) -> String {
    let mut out = String::new();
    let mut end = None;
    for operand in operands(chain, text) {
        // An operand on a new line starts a new line of the text, unless the text already did.
        if let Some(end) = end
            && text[end..operand.start_byte()].contains('\n')
            && !out.is_empty()
            && !out.ends_with('\n')
        {
            out.push('\n');
        }
        out.push_str(value(operand, text).as_deref().unwrap_or("?"));
        end = Some(operand.end_byte());
    }
    out
}

/// The value of a literal; None when `node` is something else.
fn value(node: Node, text: &str) -> Option<String> {
    let source = slice(text, node);
    let quoted = |q: char| source.strip_prefix(q)?.strip_suffix(q).map(unescape);
    match node.kind() {
        "string_literal" if source.starts_with("\"\"\"") => text_block(source),
        "string_literal" => quoted('"'),
        "character_literal" => quoted('\''),
        "true" | "false" => Some(source.to_owned()),
        "decimal_integer_literal" if source.bytes().all(|b| b.is_ascii_digit()) => Some(source.to_owned()),
        "parenthesized_expression" => value(node.named_child(0)?, text),
        _ => None,
    }
}

/// The value of a text block: its lines with the escapes interpreted.
fn text_block(source: &str) -> Option<String> {
    Some(unescape(&text_block_lines(source)?.join("\n")))
}

/// What `String.stripIndent` takes for white space: also the ideographic space, but no no-break space.
fn is_space(c: char) -> bool {
    matches!(c, '\t' | '\u{b}'..='\r' | '\u{1c}'..=' ' | '\u{1680}' | '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200a}'
        | '\u{2028}' | '\u{2029}' | '\u{205f}' | '\u{3000}')
}

/// A text block's lines as written, escapes included, without the common indentation and trailing blanks.
fn text_block_lines(source: &str) -> Option<Vec<&str>> {
    let body = source.strip_prefix("\"\"\"")?.strip_suffix("\"\"\"")?;
    let (_, body) = body.split_once('\n')?;
    let lines: Vec<&str> = body.split('\n').collect();
    let last = lines.len() - 1;
    let indent = lines
        .iter()
        .enumerate()
        .filter(|(i, l)| *i == last || !l.chars().all(is_space))
        .map(|(_, l)| l.chars().take_while(|c| is_space(*c)).count())
        .min()
        .unwrap_or(0);
    let strip = |line: &&'_ str| line.char_indices().nth(indent).map_or(line.len(), |(at, _)| at);
    Some(lines.iter().map(|l| l[strip(l)..].trim_end_matches(is_space)).collect())
}

/// Java's escape sequences: octal, unicode and (in text blocks) line continuations included.
fn unescape(text: &str) -> String {
    let mut out: Vec<u16> = Vec::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let push = |out: &mut Vec<u16>, c: char| out.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    while let Some(c) = chars.next() {
        if c != '\\' {
            push(&mut out, c);
            continue;
        }
        let Some(e) = chars.next() else {
            push(&mut out, c);
            break;
        };
        match e {
            'b' => out.push(8),
            't' => out.push(9),
            'n' => out.push(10),
            'f' => out.push(12),
            'r' => out.push(13),
            's' => out.push(32),
            '\n' => {}
            'u' => {
                while chars.next_if_eq(&'u').is_some() {}
                let hex: String = std::iter::from_fn(|| chars.next_if(char::is_ascii_hexdigit)).take(4).collect();
                out.extend(u16::from_str_radix(&hex, 16));
            }
            '0'..='7' => {
                let mut n = e as u16 - '0' as u16;
                for _ in 0..if e <= '3' { 2 } else { 1 } {
                    let Some(d) = chars.next_if(|c| ('0'..='7').contains(c)) else { break };
                    n = n * 8 + (d as u16 - '0' as u16);
                }
                out.push(n);
            }
            other => push(&mut out, other),
        }
    }
    String::from_utf16_lossy(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The initializer of a field after `edits` for the caret at `|`, or `None` when they aren't offered.
    fn rewritten(value: &str, edits: impl Fn(&Syntax, &str, usize, &str) -> Option<JavaStringEdits>) -> Option<String> {
        let (before, after) = ("class A {\n    Object o = ", ";\n}");
        let caret = before.len() + value.find('|').unwrap();
        let mut text = format!("{before}{}{after}", value.replacen('|', "", 1));
        for (range, insert) in edits(&Syntax::new(), &text, caret, "    ")?.into_iter().rev() {
            text.replace_range(range, &insert);
        }
        Some(text.strip_prefix(before).unwrap().strip_suffix(after).unwrap().to_owned())
    }

    fn broken(value: &str) -> Option<String> {
        rewritten(value, Syntax::java_break_string)
    }

    /// The separator before the next literal of a field's initializer.
    const NEXT: &str = " +\n            ";

    #[test]
    fn a_string_is_broken_after_each_line_break_of_its_text() {
        for (value, want) in [
            (r#""one|\ntwo\nthree""#, format!(r#""one\n"{NEXT}"two\n"{NEXT}"three""#)),
            (r#""o|ne\ntwo\n""#, format!(r#""one\n"{NEXT}"two\n""#)),
            (r#""\n|\n""#, format!(r#""\n"{NEXT}"\n""#)),
            // An escaped backslash before an n is no line break.
            (r#""a\\\nb|""#, format!(r#""a\\\n"{NEXT}"b""#)),
            (r#""a\r\n\"b|\"""#, format!(r#""a\r\n"{NEXT}"\"b\"""#)),
            // Either end of the literal.
            (r#"|"a\nb""#, format!(r#""a\n"{NEXT}"b""#)),
            (r#""é\nb"|"#, format!(r#""é\n"{NEXT}"b""#)),
            // Parentheses where the literal is not a whole operand of +.
            (r#""a|\nb".length()"#, format!(r#"("a\n"{NEXT}"b").length()"#)),
            (r#"(Object) "a|\nb""#, format!(r#"(Object) ("a\n"{NEXT}"b")"#)),
            (r#""a|\nb"::length"#, format!(r#"("a\n"{NEXT}"b")::length"#)),
            (r#"f(1, "a|\nb")"#, format!(r#"f(1, "a\n"{NEXT}"b")"#)),
            (r#"x + "a|\nb" + y"#, format!(r#"x + "a\n"{NEXT}"b" + y"#)),
            // A literal that starts its line keeps its indentation.
            ("\"x\" +\n        \"a|\\nb\"", "\"x\" +\n        \"a\\n\" +\n        \"b\"".to_owned()),
            ("x\n        + \"a|\\nb\"", "x\n        + \"a\\n\" +\n        \"b\"".to_owned()),
        ] {
            assert_eq!(broken(value), Some(want), "{value}");
        }
        for value in [
            r#""o|ne\n""#,
            r#""one| two""#,
            r#""|""#,
            r#""C:\\n|ew\\name""#,
            r#"x +| "a\nb""#,
            "\"\"\"\n        a|\\nb\"\"\"",
            r"'|\n'",
            r#"1 /* "a|\nb" */"#,
            r#"STR."a|\nb""#,
            "\"\"\"\n        say \\\"\"\"hi\\\"\"\" to\n        {\"k\": \"a|\\nb\"}\n        \"\"\"",
        ] {
            assert_eq!(broken(value), None, "{value}");
        }
    }

    #[test]
    fn a_text_block_becomes_a_string_literal_per_line() {
        let replaced = |value: &str| rewritten(value, Syntax::java_text_block_to_string);
        for (value, want) in [
            (
                "\"\"\"\n        <a>|\n          <b/>\n        </a>\n        \"\"\"",
                format!(r#""<a>\n"{NEXT}"  <b/>\n"{NEXT}"</a>\n""#),
            ),
            ("\"\"\"\n    a|\n    \"\"\"", r#""a\n""#.into()),
            ("\"\"\"\n    a|\"\"\"", r#""a""#.into()),
            ("\"\"\"\n    |\"\"\"", r#""""#.into()),
            // Blank lines and the indentation the closing delimiter leaves.
            ("\"\"\"\n    a|\n\n      b\n  \"\"\"", format!(r#""  a\n"{NEXT}"\n"{NEXT}"    b\n""#)),
            // Trailing spaces go, also ideographic ones, but not no-break spaces.
            (
                "\"\"\"\n    a|  \t\n    b\u{3000}\n    c\u{a0}\"\"\"",
                format!("\"a\\n\"{NEXT}\"b\\n\"{NEXT}\"c\u{a0}\""),
            ),
            ("\"\"\"\n    {\"k|\": \"\\\"\\t\\\\\"}\\s\n    \"\"\"", r#""{\"k\": \"\"\t\\\"}\s\n""#.into()),
            // Lines that end with a backslash are joined, not with an escaped one.
            ("\"\"\"\n    one| \\\n    two\n    \"\"\"", r#""one two\n""#.into()),
            ("\"\"\"\n    one|\\\\\n    two\\\n    \"\"\"", format!(r#""one\\\n"{NEXT}"two""#)),
            ("\"\"\"\n    a|\n    b\"\"\".formatted(1)", format!(r#"("a\n"{NEXT}"b").formatted(1)"#)),
            ("\"\"\"\n    a|\"\"\".formatted(1)", r#""a".formatted(1)"#.into()),
            ("f(\"\"\"\n    a|\n    b\"\"\")", format!(r#"f("a\n"{NEXT}"b")"#)),
            ("\"\"\"\n    a| \\\"\"\" b\n    \"\"\"", r#""a \"\"\" b\n""#.into()),
            ("\"\"\"\n    a|\\u00e9\\u2026\"\"\"", r#""a\u00e9\u2026""#.into()),
        ] {
            assert_eq!(replaced(value), Some(want), "{value}");
        }
        for value in [
            // Java reads these before it splits the code into tokens.
            "\"\"\"\n    a|\\u0022\"\"\"",
            "\"\"\"\n    a|\\uu005cn\"\"\"",
            // `\1` and `2` would become `\12`.
            "\"\"\"\n    a|\\1\\\n    2\"\"\"",
            "\"\"\"\n    a|\\1\\\n    \\\n    2\"\"\"",
            "\"\"\"\n    a|\\1\\\n    \\u0032\"\"\"",
            "\"\"\"\n    a|\\u3000\"\"\"",
            "\"a|\"",
            "1 /* \"\"\"\n    a|\n    \"\"\" */",
            "STR.\"\"\"\n    a|\n    \"\"\"",
        ] {
            assert_eq!(replaced(value), None, "{value}");
        }
        assert_eq!(
            copied("\"\"\"\n\u{3000}\u{3000}a\u{3000}\n\u{3000}\u{3000}b\u{a0}\"\"\"", "a\u{3000}").1,
            "a\nb\u{a0}"
        );
    }

    fn at(expression: &str, near: &str) -> Option<JavaString> {
        let text = format!("class A {{ void f() {{ var s = {expression}; }} }}");
        let caret = text.find(near).unwrap() + 1;
        Syntax::new().java_string_at(&LanguageId::new("java"), &text, caret)
    }

    fn copied(expression: &str, near: &str) -> (bool, String) {
        at(expression, near).map(|s| (s.concatenation, s.text)).unwrap()
    }

    #[test]
    fn a_concatenation_keeps_its_literals_and_marks_the_rest() {
        assert_eq!(copied(r#""a = " + a + ", b\n" + 1 + 'c' + true"#, "a = "), (true, "a = ?, b\n1ctrue".into()));
        assert_eq!(copied("\"select *\"\n + \" from t\"", "select"), (true, "select *\n from t".into()));
        assert_eq!(at("1 + 2", "1 +"), None, "no string among the operands");
    }

    #[test]
    fn a_literal_alone_is_copied_with_its_escapes_read() {
        assert_eq!(copied(r#"f("tab\t\"q\" \u0041\101")"#, "tab"), (false, "tab\t\"q\" AA".into()));
        assert_eq!(copied("\"\"\"\n    one\n      two  \n    \"\"\"", "one"), (false, "one\n  two\n".into()));
        assert_eq!(at("f(name)", "name"), None);
    }
}
