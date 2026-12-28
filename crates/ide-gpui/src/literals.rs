//! The strings and comments of a text, read from its syntax tree, for editing commands that must know what is code.

use ide_language::Syntax;
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::Node;

/// The grammars, for a parse of a buffer outside the document cache; loaded once for the whole app.
pub static SYNTAX: LazyLock<Syntax> = LazyLock::new(Syntax::new);

/// A bigger text is parsed too slowly for a keystroke; the commands then treat it as having no literals.
const MAX_BYTES: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    String,
    Comment,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Literal {
    pub range: Range<usize>,
    pub kind: Kind,
}

/// The literals of a text in the order they start; one inside a template's `${…}` follows the template.
#[derive(Default, Debug)]
pub struct Literals(Vec<Literal>);

fn kind_of(node: &str, shell: bool) -> Option<Kind> {
    if node.contains("comment") {
        return Some(Kind::Comment);
    }
    let string = matches!(
        node,
        "string"
            | "raw_string"
            | "ansi_c_string"
            | "translated_string"
            | "template_string"
            | "string_literal"
            | "raw_string_literal"
            | "verbatim_string_literal"
            | "interpolated_string_expression"
            | "interpreted_string_literal"
            | "multiline_string_literal"
            | "multi_line_string_literal"
            | "line_string_literal"
            | "raw_str_literal"
            | "encapsed_string"
            | "char_literal"
            | "character_literal"
            | "rune_literal"
            | "double_quoted_string"
            | "single_quoted_string"
            | "double_quote_scalar"
            | "single_quote_scalar"
            | "system_lib_string"
            | "text_block"
    ) || shell && matches!(node, "heredoc_body");
    string.then_some(Kind::String)
}

impl Literals {
    pub fn of(language: &str, text: &str) -> Self {
        if text.len() > MAX_BYTES {
            return Self::default();
        }
        let shell = matches!(language, "shellscript" | "bash" | "sh");
        let lang = ide_core::LanguageId::new(language);
        let read = |p: ide_language::ParsedTree<'_>| {
            let mut found = Vec::new();
            let mut cursor = p.tree.walk();
            'walk: loop {
                let node = cursor.node();
                let literal = kind_of(node.kind(), shell).filter(|_| node.is_named());
                if let Some(kind) = literal {
                    found.push(Literal { range: node.byte_range(), kind });
                }
                if literal != Some(Kind::Comment) && cursor.goto_first_child() {
                    continue;
                }
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        break 'walk;
                    }
                }
            }
            Self(found)
        };
        SYNTAX.with_parsed(&lang, text, &|| false, read).unwrap_or_default()
    }

    /// The innermost literal that holds the character at `at`.
    pub fn at(&self, at: usize) -> Option<&Literal> {
        const NESTED: usize = 64;
        let after = self.0.partition_point(|l| l.range.start <= at);
        self.0[..after].iter().rev().take(NESTED).find(|l| l.range.contains(&at))
    }
}

/// The innermost string or comment that holds the character at `at`; code interpolated in a string is in neither.
pub fn literal_at(root: Node<'_>, at: usize) -> Option<(Node<'_>, Kind)> {
    let mut node = root.descendant_for_byte_range(at, at + 1)?;
    loop {
        let kind = node.kind();
        let heredoc = kind.contains("heredoc") || kind.contains("nowdoc");
        let found = kind_of(kind, false).or(heredoc.then_some(Kind::String)).filter(|_| node.is_named());
        if let Some(found) = found {
            return Some((node, found));
        }
        let code = kind.contains("interpolat") || kind.contains("substitution");
        node = node.parent().filter(|_| !code)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn strings_and_comments_are_found_in_each_language() {
        for (language, text) in [
            ("java", "f(\"a\"); // c"),
            ("javascript", "f('a'); // c"),
            ("typescriptreact", "f(\"a\"); // c"),
            ("python", "f('a')  # c"),
            ("kotlin", "val x = \"a\" // c"),
            ("csharp", "var x = \"a\"; // c"),
            ("go", "var x = \"a\" // c"),
            ("c", "char *x = \"a\"; // c"),
            ("cpp", "auto x = \"a\"; // c"),
            ("rust", "f(\"a\"); // c"),
            ("shellscript", "echo 'a' # c"),
        ] {
            let found = Literals::of(language, text);
            let quote = text.find(['"', '\'']).unwrap();
            let string = found.at(quote).unwrap_or_else(|| panic!("{language}: {found:?}"));
            assert_eq!((string.range.clone(), string.kind), (quote..quote + 3, Kind::String), "{language}");
            assert_eq!(found.at(text.len() - 1).map(|l| l.kind), Some(Kind::Comment), "{language}");
            assert_eq!(found.at(0), None, "{language}");
        }
    }
}
