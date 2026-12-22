//! IntelliJ IDEA's Java intentions Copy String Concatenation Text to the Clipboard and Copy String Literal Text to the
//! Clipboard: the text a concatenation builds, with `?` for each operand that is no literal, or a literal's value.

use crate::{LanguageId, Syntax};
use tree_sitter::Node;

/// What the intention at the caret copies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaString {
    pub concatenation: bool,
    pub text: String,
}

impl Syntax {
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

fn slice<'a>(text: &'a str, node: Node) -> &'a str {
    &text[node.byte_range()]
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

/// The value of a text block: the common indentation and trailing blanks removed, escapes interpreted.
fn text_block(source: &str) -> Option<String> {
    let body = source.strip_prefix("\"\"\"")?.strip_suffix("\"\"\"")?;
    let (_, body) = body.split_once('\n')?;
    let blank = [' ', '\t', '\u{c}', '\r'];
    let lines: Vec<&str> = body.split('\n').collect();
    let last = lines.len() - 1;
    let indent = lines
        .iter()
        .enumerate()
        .filter(|(i, l)| *i == last || !l.trim_matches(blank).is_empty())
        .map(|(_, l)| l.len() - l.trim_start_matches(blank).len())
        .min()
        .unwrap_or(0);
    let stripped: Vec<&str> = lines.iter().map(|l| l.get(indent..).unwrap_or("").trim_end_matches(blank)).collect();
    Some(unescape(&stripped.join("\n")))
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
