//! JavaScript and TypeScript: typing `${` in a quoted string turns it into a template string.

use super::parsed;
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::Node;

pub fn applies(language: &str) -> bool {
    matches!(language, "javascript" | "javascriptreact" | "typescript" | "typescriptreact")
}

/// Before a string: where TypeScript takes only a string literal, though the syntax tree shows a call.
static MODULE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:\btypeof\s+import|\bimport\s+(?:type\s+)?[\w$]+\s*=\s*require)\s*\(\s*$").unwrap()
});
/// Markup without a closing tag yet parses as plain code: `name="…"` is an attribute there.
static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\w$:-]=$").unwrap());

/// Whether the string is a value rather than a module name, a type, a directive or the name of a member.
fn is_value(text: &str, node: Node<'_>, jsx: bool) -> bool {
    let Some(parent) = node.parent().filter(|p| !p.is_error()) else { return false };
    let named = |field| parent.child_by_field_name(field) == Some(node);
    let literal = matches!(
        parent.kind(),
        "import_statement"
            | "import_specifier"
            | "import_require_clause"
            | "export_specifier"
            | "namespace_export"
            | "namespace_import"
            | "literal_type"
            | "enum_body"
            | "enum_assignment"
            | "jsx_attribute"
            | "module"
    );
    if named("key") || named("source") || literal && !(parent.kind() == "enum_assignment" && named("value")) {
        return false;
    }
    if named("name") && parent.kind() != "subscript_expression" {
        return false;
    }
    let before = &text[text[..node.start_byte()].rfind('\n').map_or(0, |i| i + 1)..node.start_byte()];
    if jsx && parent.kind() != "variable_declarator" && ATTRIBUTE.is_match(before) || MODULE_NAME.is_match(before) {
        return false;
    }
    // A directive, or a statement that would become a tagged template of the line above.
    !std::iter::successors(Some(parent), |n| n.parent())
        .any(|n| n.kind() == "type_query" || n.kind() == "expression_statement" && n.start_byte() == node.start_byte())
}

/// `text` between quotes, written for a template string of the same value; `None` with an octal escape, which is an
/// error in a template string.
fn template_text(text: &str, quote: char) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let next = chars.next()?;
                if matches!(next, '1'..='9') || next == '0' && chars.peek().is_some_and(char::is_ascii_digit) {
                    return None;
                }
                if next != quote {
                    out.push('\\');
                }
                out.push(next);
            }
            '`' => out.push_str("\\`"),
            '$' if chars.peek() == Some(&'{') => out.push_str("\\$"),
            _ => out.push(c),
        }
    }
    Some(out)
}

/// The edits that turn the string around `${|` into a template string. `at` is after the typed `{`, `rest` after
/// the `}` the editor may have paired it with.
pub fn to_template(language: &str, text: &str, at: usize, rest: usize) -> Option<Vec<(Range<usize>, String)>> {
    let dollar = at.checked_sub(2)?;
    if !applies(language) || text.get(dollar..at) != Some("${") {
        return None;
    }
    let string = parsed(language, text, |root| {
        let node = root.descendant_for_byte_range(dollar, at)?;
        let string = std::iter::successors(Some(node), |n| n.parent()).find(|n| n.kind() == "string")?;
        // `\$` asks for the literal text.
        let slashes = text[..dollar].len() - text[..dollar].trim_end_matches('\\').len();
        let jsx = language.ends_with("react");
        (slashes.is_multiple_of(2) && string.start_byte() < dollar && is_value(text, string, jsx))
            .then(|| string.byte_range())
    })?;
    let quote = text[string.clone()].chars().next().filter(|c| matches!(c, '"' | '\''))?;
    // Not closed yet.
    if string.end <= rest || !text[..string.end].ends_with(quote) {
        return None;
    }
    let mut edits = vec![(string.start..string.start + 1, "`".to_owned())];
    for part in [string.start + 1..dollar, rest..string.end - 1] {
        let new = template_text(&text[part.clone()], quote)?;
        if new != text[part.clone()] {
            edits.push((part, new));
        }
    }
    edits.push((string.end - 1..string.end, "`".to_owned()));
    Some(edits)
}

#[cfg(test)]
mod tests {
    use super::super::Change;
    use super::*;

    /// The text after `{` at `|`, paired with a `}`.
    fn typed(language: &str, marked: &str) -> String {
        let at = marked.find('|').unwrap() + 1;
        let text = marked.replacen('|', "{}", 1);
        let edits = to_template(language, &text, at, at + 1).unwrap_or_default();
        Change { edits, caret: 0 }.around(at).marked(&text)
    }

    #[test]
    fn a_value_becomes_a_template() {
        for language in ["javascript", "javascriptreact", "typescript", "typescriptreact"] {
            assert_eq!(typed(language, "const s = \"a $| b\";"), "const s = `a ${|} b`;");
            assert_eq!(typed(language, "log('$|');"), "log(`${|}`);");
        }
        for (before, after) in [
            ("f(1, \"$|\")", "f(1, `${|}`)"),
            ("({ a: \"$|\" })", "({ a: `${|}` })"),
            ("x[\"$|\"]", "x[`${|}`]"),
            ("class A { x = \"$|\"; }", "class A { x = `${|}`; }"),
            ("const { a = \"$|\" } = b", "const { a = `${|}` } = b"),
            ("const x = require(\"./$|\")", "const x = require(`./${|}`)"),
            ("import(\"./$|\")", "import(`./${|}`)"),
            ("export default \"$|\"", "export default `${|}`"),
            ("x = \"$|\".length", "x = `${|}`.length"),
            ("x = \"a\" + \"$|\" + c", "x = \"a\" + `${|}` + c"),
            (
                "x = \"`a` ${b} \\\"c\\\" it\\'s \\n$| `d` ${e}\"",
                "x = `\\`a\\` \\${b} \"c\" it\\'s \\n${|} \\`d\\` \\${e}`",
            ),
            ("x = \"\\\\$|\"", "x = `\\\\${|}`"),
        ] {
            assert_eq!(typed("typescript", before), after);
        }
        assert_eq!(typed("typescriptreact", "<a b={\"$|\"} />"), "<a b={`${|}`} />");
        assert_eq!(typed("typescriptreact", "let a=\"$|\""), "let a=`${|}`");
    }

    #[test]
    fn names_types_and_directives_keep_their_quotes() {
        for text in [
            "x = \"\\$|\"",
            "x = \"a|\"",
            "x = \"\\1$|\"",
            "x = \"$|\\07\"",
            "import a from \"$|\"",
            "export * from \"$|\"",
            "import { \"$|\" as b } from \"c\"",
            "({ \"$|\": 1 })",
            "class A { \"$|\"() {} }",
            "const { \"$|\": b } = c",
            "type A = \"$|\"",
            "let x: \"$|\" = y",
            "f<\"$|\">()",
            "interface I { \"$|\": 1 }",
            "interface I { \"$|\"(): void }",
            "type T = typeof import(\"$|\")",
            "import x = require(\"$|\")",
            "\"$|\";",
            "f\n\"$|\".trim()",
            "// \"$|\"",
            "x = \"a $|",
            "x = `$|`",
        ] {
            assert_eq!(typed("typescript", text), text.replace('|', "{|}"), "{text}");
        }
        for text in ["<a b=\"$|\" />", "<a b=\"$|\">", "return (<h1>a</h1>\n<img src=\"$|\" />)"] {
            assert_eq!(typed("typescriptreact", text), text.replace('|', "{|}"), "{text}");
        }
    }
}
