//! Copy and paste inside JavaScript and TypeScript strings (`stringClipboard.ts` of the web): what is pasted into a
//! quoted string is escaped, several lines become one string per line joined with `+` where a concatenation can stand,
//! and what is copied from a string loses its escapes. JSX attributes have no escapes and stay as they are. In C# and
//! Swift the same is done for plain strings, on one line; verbatim, raw, multi-line and interpolated ones stay as they
//! are.

use crate::actions::{Out, Sel};
use std::ops::Range;
use tree_sitter::Node;

const MAX: usize = 1_000_000;

/// Whose escapes are written and read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Escapes {
    Js,
    CSharp,
    Swift,
}

fn escapes(language: &str) -> Option<Escapes> {
    match language {
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" => Some(Escapes::Js),
        "csharp" => Some(Escapes::CSharp),
        "swift" => Some(Escapes::Swift),
        _ => None,
    }
}

struct Literal {
    quote: char,
    /// The indentation of the following lines when several lines may become a concatenation.
    split: Option<String>,
}

/// The string literals that hold `sels` whole, without cutting an escape in two; `None` unless each is in one.
fn literals(language: &str, text: &str, sels: &[Sel], unit: &str) -> Option<Vec<Literal>> {
    let kind = escapes(language)?;
    if text.len() > MAX || sels.is_empty() {
        return None;
    }
    let quoted = |s: &Sel| {
        let line = text[..s.range().start].rfind('\n').map_or(0, |i| i + 1);
        text[line..s.range().start].contains(['"', '\'', '\\']) || text[..line].ends_with("\\\n")
    };
    if !sels.iter().all(quoted) {
        return None;
    }
    let find = |root: Node| sels.iter().map(|s| literal(kind, root, text, s.range(), unit)).collect::<Option<Vec<_>>>();
    crate::literals::SYNTAX
        .with_parsed(&ide_core::LanguageId::new(language), text, &|| false, |p| find(p.tree.root_node()))
        .ok()?
}

fn literal(kind: Escapes, root: Node, text: &str, range: Range<usize>, unit: &str) -> Option<Literal> {
    let mut node = root.descendant_for_byte_range(range.start, range.end)?;
    let string = match kind {
        Escapes::Js => "string",
        Escapes::CSharp => "string_literal",
        Escapes::Swift => "line_string_literal",
    };
    while node.kind() != string {
        node = node.parent()?;
    }
    let source = &text[node.byte_range()];
    let quote = source.chars().next()?;
    let whole = source.len() >= 2 && source.ends_with(quote) && (kind != Escapes::Js || !node.has_error());
    if !whole || range.start <= node.start_byte() || range.end >= node.end_byte() {
        return None;
    }
    let mut cursor = node.walk();
    let cut = |n: Node| [range.start, range.end].iter().any(|at| n.start_byte() < *at && *at < n.end_byte());
    let mut parts = node.children(&mut cursor);
    if parts.any(|n| {
        n.kind() == "interpolated_expression" || matches!(n.kind(), "escape_sequence" | "str_escaped_char") && cut(n)
    }) {
        return None;
    }
    if kind != Escapes::Js {
        // The path of a `#line` has no escapes; an empty `$""` reads as a `$` and a string.
        let marked = text[..node.start_byte()].ends_with(['$', '@', '#']);
        let directive = node.parent().is_some_and(|p| p.kind().starts_with("preproc_"));
        let plain = !marked && !directive && !source.contains('\n');
        return (plain && quote == '"').then_some(Literal { quote, split: None });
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

fn escaped(text: &str, quote: char, kind: Escapes) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ if c == quote => out.extend(['\\', c]),
            '\0'..='\x1f' if kind == Escapes::Swift => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            '\u{85}' if kind != Escapes::CSharp => out.push(c),
            '\u{2028}' | '\u{2029}' if kind == Escapes::Swift => out.push(c),
            '\0'..='\x1f' | '\u{85}' | '\u{2028}' | '\u{2029}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

/// What pasting `text` does when every selection is inside a string; `None` leaves the paste as it is.
pub fn paste(language: &str, doc: &str, sels: &[Sel], text: &str, unit: &str) -> Option<Out> {
    let kind = escapes(language)?;
    let text = text.replace("\r\n", "\n");
    let mut sels = sels.to_vec();
    sels.sort_by_key(|s| s.range().start);
    let literals = literals(language, doc, &sels, unit)?;
    let insert = |l: &Literal| match &l.split {
        // A line break at the end stays in the last string instead of adding an empty one.
        Some(indent) => {
            let lines: Vec<String> = text.split_inclusive('\n').map(|line| escaped(line, l.quote, kind)).collect();
            lines.join(&format!("{0} +\n{indent}{0}", l.quote))
        }
        None => escaped(&text, l.quote, kind),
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
    let kind = escapes(language)?;
    Some(sels.iter().map(|s| unescaped(&doc[s.range()], kind)).collect::<Vec<_>>().join("\n"))
}

fn unescaped(text: &str, kind: Escapes) -> String {
    // Two `\u` escapes may be the halves of one character.
    let mut units: Vec<u16> = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c != '\\' {
            units.extend(c.encode_utf16(&mut [0; 2]).iter());
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let (len, value) = match kind {
            Escapes::Js => escape(&rest[1..]),
            _ => strict_escape(&rest[1..], kind),
        };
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

/// [`escape`] in C# and Swift, where a backslash before any other character is an error and stays.
fn strict_escape(rest: &str, kind: Escapes) -> (usize, Option<Vec<u16>>) {
    let Some(c) = rest.chars().next() else { return (0, None) };
    let csharp = kind == Escapes::CSharp;
    let simple = match c {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        '0' => '\0',
        '\\' | '"' | '\'' => c,
        'a' if csharp => '\x07',
        'b' if csharp => '\x08',
        'e' if csharp => '\x1b',
        'f' if csharp => '\x0c',
        'v' if csharp => '\x0b',
        'x' | 'u' | 'U' => {
            // How many digits there may be, and what stands around them.
            let (open, least, most) = match c {
                'x' if csharp => (1, 1, 4),
                'u' if csharp => (1, 4, 4),
                'U' if csharp => (1, 8, 8),
                'u' if rest[1..].starts_with('{') => (2, 1, 8),
                _ => return (1, None),
            };
            let digits = rest[open..].bytes().take(most).take_while(u8::is_ascii_hexdigit).count();
            let end = open + digits;
            let closed = csharp || rest[end..].starts_with('}');
            let value = u32::from_str_radix(&rest[open..end], 16).ok().filter(|_| digits >= least && closed);
            let units = value.and_then(|v| match u16::try_from(v) {
                Ok(unit) if csharp || char::from_u32(v).is_some() => Some(vec![unit]),
                _ => char::from_u32(v).map(|c| c.encode_utf16(&mut [0; 2]).to_vec()),
            });
            return if units.is_some() { (end + usize::from(!csharp), units) } else { (1, None) };
        }
        _ => return (c.len_utf8(), None),
    };
    (1, Some(vec![simple as u16]))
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

    #[test]
    fn plain_csharp_and_swift_strings_take_escapes() {
        const TEXT: &str = "say \"hi\" \\path\\new\t$a {b}\nnext";
        const ESCAPED: &str = "say \\\"hi\\\" \\\\path\\\\new\\t$a {b}\\nnext";
        for (lang, code) in [("csharp", "class A { string a = \"¦\"; }"), ("swift", "let a = \"¦\"")] {
            assert_eq!(pasted(lang, code, TEXT), Some(code.replace('¦', &format!("{ESCAPED}¦"))), "{lang}");
            assert_eq!(copy(lang, &code.replace('¦', &format!("¦{ESCAPED}¦"))).as_deref(), Some(TEXT), "{lang}");
        }
        for code in ["f(\"#\", \"¦\")", "f(\"a /b\", \"¦\")", "f(a / b, \"¦\")", "f(/* c */ \"¦\")"] {
            assert_eq!(pasted("swift", code, "\""), Some(code.replace('¦', "\\\"¦")), "{code}");
        }
        let control = "\0\x1b\u{85}\u{2028}";
        let csharp = pasted("csharp", "var a = \"¦\";", control);
        assert_eq!(csharp.as_deref(), Some("var a = \"\\u0000\\u001b\\u0085\\u2028¦\";"));
        let swift = pasted("swift", "let a = \"¦\"", control);
        assert_eq!(swift.as_deref(), Some("let a = \"\\u{0}\\u{1b}\u{85}\u{2028}¦\""));
    }

    #[test]
    fn a_copy_reads_only_the_languages_own_escapes() {
        let csharp = copy("csharp", "var a = \"¦\\x41\\u0042\\U00000043\\0\\a\\e\\q¦\";");
        assert_eq!(csharp.as_deref(), Some("ABC\0\x07\x1b\\q"));
        assert_eq!(copy("csharp", "var a = \"¦\\uD83D\\uDE00\\U0001F600¦\";").as_deref(), Some("😀😀"));
        let swift = copy("swift", "let a = \"¦\\u{41}\\u{1F600}\\0\\'\\x41\\b¦\"");
        assert_eq!(swift.as_deref(), Some("A😀\0'\\x41\\b"));
    }

    #[test]
    fn other_csharp_and_swift_literals_stay_as_they_are() {
        for code in [
            "var a = @\"¦\";",
            "var a = $\"¦\";",
            "var a = \"\"\"¦\"\"\";",
            "var a = \"\"\"\n\"¦\"\n\"\"\";",
            "var a = \"\"\"\n  \"¦\"\n  \"\"\";",
            "var a = $\"\"\"\n  {b}\"¦\"\n  \"\"\";",
            "#line 1 \"¦\"",
            "var a = '¦';",
            "// \"¦\"",
        ] {
            assert_eq!(pasted("csharp", code, "\"\\"), None, "{code}");
        }
        for code in [
            "let a = #\"¦\"#",
            "let a = \"\"\"\n\"¦\"\n\"\"\"",
            "let a = \"\"\"\n  \"¦\"\n  \"\"\"",
            "let a = \"\"\"\n  \\(b)\"¦\"\n  \"\"\"",
            "let a = \"¦\\(b)\"",
            "// \"¦\"",
            "let a = #\"say \"hi\" there \"¦\" end\"#",
            "let a = ##\"say \"hi\" \"¦\"\"##",
            "let r = /\"¦\"/",
            "let r = /a\"b\"c\"¦\"/",
            "f(#/\"¦\"/#)",
            "s.first{/\"¦\"/}",
        ] {
            assert_eq!(pasted("swift", code, "\"\\"), None, "{code}");
        }
    }
}
