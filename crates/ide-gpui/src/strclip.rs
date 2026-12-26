//! Copy and paste inside JavaScript and TypeScript strings (`stringClipboard.ts` of the web): what is pasted into a
//! quoted string is escaped, several lines become one string per line joined with `+` where a concatenation can stand,
//! and what is copied from a string loses its escapes. JSX attributes have no escapes and stay as they are.

use crate::actions::{Out, Sel};
use std::ops::Range;
use tree_sitter::Node;

const MAX: usize = 1_000_000;

fn applies(language: &str) -> bool {
    matches!(language, "javascript" | "javascriptreact" | "typescript" | "typescriptreact")
}

struct Literal {
    quote: char,
    /// The indentation of the following lines when several lines may become a concatenation.
    split: Option<String>,
}

/// The string literals that hold `sels` whole, without cutting an escape in two; `None` unless each is in one.
fn literals(language: &str, text: &str, sels: &[Sel], unit: &str) -> Option<Vec<Literal>> {
    if !applies(language) || text.len() > MAX || sels.is_empty() {
        return None;
    }
    let quoted = |s: &Sel| {
        let line = text[..s.range().start].rfind('\n').map_or(0, |i| i + 1);
        text[line..s.range().start].contains(['"', '\'', '\\']) || text[..line].ends_with("\\\n")
    };
    if !sels.iter().all(quoted) {
        return None;
    }
    let find = |root: Node| sels.iter().map(|s| literal(root, text, s.range(), unit)).collect::<Option<Vec<_>>>();
    crate::literals::SYNTAX
        .with_parsed(&ide_core::LanguageId::new(language), text, &|| false, |p| find(p.tree.root_node()))
        .ok()?
}

fn literal(root: Node, text: &str, range: Range<usize>, unit: &str) -> Option<Literal> {
    let mut node = root.descendant_for_byte_range(range.start, range.end)?;
    while node.kind() != "string" {
        node = node.parent()?;
    }
    let source = &text[node.byte_range()];
    let quote = source.chars().next()?;
    let whole = source.len() >= 2 && source.ends_with(quote) && !node.has_error();
    if !whole || range.start <= node.start_byte() || range.end >= node.end_byte() {
        return None;
    }
    let mut cursor = node.walk();
    let cut = |n: Node| [range.start, range.end].iter().any(|at| n.start_byte() < *at && *at < n.end_byte());
    if node.children(&mut cursor).any(|n| n.kind() == "escape_sequence" && cut(n)) {
        return None;
    }
    // Markup without a closing tag yet reads as plain code.
    let before = text[..node.start_byte()].strip_suffix('=');
    let attribute =
        before.is_some_and(|b| b.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | ':' | '-')));
    let parent = node.parent()?;
    if parent.kind() == "jsx_attribute" || (attribute && root_has_jsx(root)) {
        return None;
    }
    let split = concatenable(node, parent, text).then(|| {
        let line = text[..range.start].rfind('\n').map_or(0, |i| i + 1);
        let code = &text[line..];
        format!("{}{unit}", &code[..code.len() - code.trim_start_matches([' ', '\t']).len()])
    });
    Some(Literal { quote, split })
}

/// Whether the file has markup at all, or an error that may be markup being typed.
fn root_has_jsx(root: Node) -> bool {
    fn any(node: Node, left: &mut usize) -> bool {
        *left = left.saturating_sub(1);
        if *left == 0 || node.kind().starts_with("jsx_") {
            return true;
        }
        let mut cursor = node.walk();
        node.named_children(&mut cursor).any(|n| any(n, left))
    }
    root.has_error() || any(root, &mut 100_000)
}

/// Whether `node` can become `"a" + "b"` without parentheses and keep the meaning of the code.
fn concatenable(node: Node, parent: Node, text: &str) -> bool {
    let in_field = |name: &str| parent.child_by_field_name(name).is_some_and(|n| n.id() == node.id());
    match parent.kind() {
        "variable_declarator"
        | "assignment_expression"
        | "augmented_assignment_expression"
        | "arguments"
        | "array"
        | "parenthesized_expression"
        | "ternary_expression"
        | "sequence_expression"
        | "arrow_function"
        | "return_statement"
        | "throw_statement"
        | "yield_expression"
        | "template_substitution"
        | "jsx_expression" => true,
        "assignment_pattern" | "object_assignment_pattern" => in_field("right"),
        "pair"
        | "switch_case"
        | "field_definition"
        | "public_field_definition"
        | "required_parameter"
        | "optional_parameter"
        | "export_statement" => in_field("value"),
        "subscript_expression" => in_field("index"),
        "binary_expression" => parent.child_by_field_name("operator").is_some_and(|op| {
            matches!(
                &text[op.byte_range()],
                "+" | "==" | "!=" | "===" | "!==" | "<" | ">" | "<=" | ">=" | "in" | "instanceof" | "&&" | "||" | "??"
            )
        }),
        _ => false,
    }
}

fn escaped(text: &str, quote: char) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ if c == quote => out.extend(['\\', c]),
            '\0'..='\x1f' | '\u{2028}' | '\u{2029}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

/// What pasting `text` does when every selection is inside a string; `None` leaves the paste as it is.
pub fn paste(language: &str, doc: &str, sels: &[Sel], text: &str, unit: &str) -> Option<Out> {
    let text = text.replace("\r\n", "\n");
    let mut sels = sels.to_vec();
    sels.sort_by_key(|s| s.range().start);
    let literals = literals(language, doc, &sels, unit)?;
    let insert = |l: &Literal| match &l.split {
        // A line break at the end stays in the last string instead of adding an empty one.
        Some(indent) => {
            let lines: Vec<String> = text.split_inclusive('\n').map(|line| escaped(line, l.quote)).collect();
            lines.join(&format!("{0} +\n{indent}{0}", l.quote))
        }
        None => escaped(&text, l.quote),
    };
    let edits: Vec<(Range<usize>, String)> = sels.iter().zip(&literals).map(|(s, l)| (s.range(), insert(l))).collect();
    if edits.iter().all(|(_, insert)| *insert == text) {
        return None;
    }
    let mut grown = 0isize;
    let carets = edits.iter().map(|(range, insert)| {
        let at = (range.start as isize + grown) as usize + insert.len();
        grown += insert.len() as isize - range.len() as isize;
        Sel::caret(at)
    });
    let sels = carets.collect();
    Some(Out { edits, sels })
}

/// What copying `sels` puts on the clipboard when each is inside a string and has escapes.
pub fn copied(language: &str, doc: &str, sels: &[Sel]) -> Option<String> {
    let mut sels = sels.to_vec();
    sels.sort_by_key(|s| s.range().start);
    if sels.iter().any(Sel::empty) || !sels.iter().any(|s| doc[s.range()].contains('\\')) {
        return None;
    }
    literals(language, doc, &sels, "")?;
    Some(sels.iter().map(|s| unescaped(&doc[s.range()])).collect::<Vec<_>>().join("\n"))
}

fn unescaped(text: &str) -> String {
    // Two `\u` escapes may be the halves of one character.
    let mut units: Vec<u16> = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c != '\\' {
            units.extend(c.encode_utf16(&mut [0; 2]).iter());
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let (len, value) = escape(&rest[1..]);
        match value {
            Some(value) => units.extend(value),
            None => units.extend(rest[..1 + len].encode_utf16()),
        }
        rest = &rest[1 + len..];
    }
    String::from_utf16_lossy(&units)
}

/// The escape after a backslash: how long it is and what it stands for; `None` when it is written wrong.
fn escape(rest: &str) -> (usize, Option<Vec<u16>>) {
    let Some(c) = rest.chars().next() else { return (0, None) };
    let unit = |c: char| Some(c.encode_utf16(&mut [0; 2]).to_vec());
    let hex = |from: usize, len: usize| {
        let digits = rest.get(from..from + len).filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()));
        digits.and_then(|d| u32::from_str_radix(d, 16).ok())
    };
    let simple = match c {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'b' => '\x08',
        'f' => '\x0c',
        'v' => '\x0b',
        '0' if !rest[1..].starts_with(|c: char| c.is_ascii_digit()) => '\0',
        // A line break after a backslash is not part of the string.
        '\n' => return (1, Some(Vec::new())),
        'x' => return hex(1, 2).map_or((1, None), |v| (3, Some(vec![v as u16]))),
        'u' if rest[1..].starts_with('{') => {
            let end = rest.find('}').filter(|end| *end > 2);
            let value = end.and_then(|end| hex(2, end - 2)).and_then(char::from_u32);
            return end.zip(value).map_or((1, None), |(end, v)| (end + 1, unit(v)));
        }
        'u' => return hex(1, 4).map_or((1, None), |v| (5, Some(vec![v as u16]))),
        '1'..='9' | '0' => return (1, None),
        _ => c,
    };
    (c.len_utf8(), unit(simple))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sels(marked: &str) -> (String, Vec<Sel>) {
        let at = marked.find('¦').unwrap();
        let text = marked.replacen('¦', "", 1);
        match text.find('¦') {
            Some(end) => (text.replacen('¦', "", 1), vec![Sel { anchor: at, head: end }]),
            None => (text, vec![Sel::caret(at)]),
        }
    }

    fn pasted(language: &str, marked: &str, text: &str) -> Option<String> {
        let (doc, sels) = sels(marked);
        let out = paste(language, &doc, &sels, text, "  ")?;
        let mut done = crate::actions::splice(&doc, &out.edits);
        done.insert(out.sels[0].head, '¦');
        Some(done)
    }

    fn copy(language: &str, marked: &str) -> Option<String> {
        let (doc, sels) = sels(marked);
        copied(language, &doc, &sels)
    }

    #[test]
    fn a_paste_into_a_string_is_escaped() {
        for lang in ["javascript", "typescript", "javascriptreact", "typescriptreact"] {
            assert_eq!(pasted(lang, "f('a¦b');", "it's \\ \t").as_deref(), Some("f('ait\\'s \\\\ \\t¦b');"), "{lang}");
        }
        assert_eq!(pasted("javascript", "f(\"¦a¦\");", "\u{2028}\u{1}").as_deref(), Some("f(\"\\u2028\\u0001¦\");"));
        assert_eq!(pasted("javascript", "f(\"¦\");", "plain ' text"), None);
        for raw in ["f(¦);", "f(`¦`);", "// \"¦\"", "f(\"a\"¦);", "x = \"¦", "f(\"\\¦n\");"] {
            assert_eq!(pasted("javascript", raw, "a\n\"b\""), None, "{raw}");
        }
    }

    #[test]
    fn several_lines_become_a_concatenation_where_one_can_stand() {
        assert_eq!(
            pasted("typescript", "  const a = \"¦\";", "one\r\ntwo\n").as_deref(),
            Some("  const a = \"one\\n\" +\n    \"two\\n¦\";")
        );
        assert_eq!(pasted("javascript", "x = {a: '¦'};", "1\n2").as_deref(), Some("x = {a: '1\\n' +\n  '2¦'};"));
        for one in ["x = {'¦': 1};", "x = '¦'.length;", "x = '¦' * 2;", "x = '¦' as const;"] {
            assert_eq!(pasted("typescript", one, "1\n2"), Some(one.replace('¦', "1\\n2¦")), "{one}");
        }
    }

    #[test]
    fn jsx_attributes_have_no_escapes() {
        assert_eq!(pasted("typescriptreact", "x = <a b=\"¦\" />;", "\\\n"), None);
        assert_eq!(pasted("javascriptreact", "x = <a b=\"¦\">;", "\\\n"), None);
        assert_eq!(
            pasted("typescriptreact", "x = <a b={\"¦\"} />;", "\\").as_deref(),
            Some("x = <a b={\"\\\\¦\"} />;")
        );
        assert_eq!(copy("typescriptreact", "x = <a b=\"¦\\n¦\" />;"), None);
    }

    #[test]
    fn a_copy_from_a_string_loses_the_escapes() {
        assert_eq!(
            copy("javascript", "f('¦a\\n\\'\\x41\\u{1F600}\\uD83D\\uDE00\\/¦');").as_deref(),
            Some("a\n'A😀😀/")
        );
        for raw in ["f('¦ab¦');", "f(¦'a\\n'¦);", "f('¦a\\¦n');", "f(`¦\\n¦`);"] {
            assert_eq!(copy("javascript", raw), None, "{raw}");
        }
    }
}
