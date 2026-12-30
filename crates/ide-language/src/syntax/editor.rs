//! The bundled highlight queries in the form the GPUI editor reads: one capture vocabulary, the first
//! pattern wins for a node, and no predicates the editor does not know.

use super::grammars::SPECS;
use super::highlight::{Paint, SyntaxHighlightKind as K, lua_pattern_to_regex, paint_for};
use tree_sitter::Language;

/// Parts of the node kinds that call a function.
const CALLS: &[&str] = &["call", "expression", "application", "apply", "selector"];

/// Captures that tell an editor something else than a colour. The first name on a node wins, so one of
/// these before `@comment` would leave the comment plain.
const NO_COLOUR: &[&str] = &["spell", "nospell"];

/// A bundled grammar and the query that colours it in the editor.
pub struct EditorGrammar {
    /// Grammar name, as `tree-sitter = "<name>"` in `languages/*.toml` names it.
    pub name: &'static str,
    pub language: Language,
    pub highlights: String,
    /// Which parts are other languages (`injections.scm`), empty for most.
    pub injections: &'static str,
}

/// Every bundled grammar with a highlight query.
pub fn editor_grammars() -> impl Iterator<Item = EditorGrammar> {
    SPECS.iter().filter_map(editor_grammar_from)
}

/// Names of bundled grammars without converting their highlight queries.
pub fn editor_grammar_names() -> impl Iterator<Item = &'static str> {
    SPECS.iter().filter(|spec| spec.highlights.is_some()).map(|spec| spec.name)
}

/// Converts only the requested grammar's highlight query for the editor.
pub fn editor_grammar(name: &str) -> Option<EditorGrammar> {
    SPECS.iter().find(|spec| spec.name == name).and_then(editor_grammar_from)
}

fn editor_grammar_from(spec: &super::grammars::Spec) -> Option<EditorGrammar> {
    let own = spec.highlights.as_ref()?;
    let highlights = match spec.name {
        // The editor keeps the match that ends first: the name alone would win over `let f x`, which ends at `x`.
        "ocaml" | "ocaml_interface" => {
            let variables = "(value_path (value_name) @variable)\n(type_variable) @variable";
            editor_query(&own.query.replace("[(value_name) (type_variable)] @variable", variables), own.first_wins)
        }
        // `(const (_) @constant)` matches before the pattern of the literal inside, wherever it stands.
        "fsharp" | "fsharp_signature" => editor_query(
            &own.query.replace("(const\n  [\n   (_) @constant\n", "(const\n  [\n").replace(" @spell", ""),
            own.first_wins,
        ),
        _ => editor_query(own.query, own.first_wins),
    };
    let injections = match spec.name {
        "cfml" => include_str!("../../queries/cfml/injections.scm"),
        "dockerfile" => tree_sitter_containerfile::INJECTIONS_QUERY,
        "perl" => ts_parser_perl::INJECTIONS_QUERY,
        _ => "",
    };
    Some(EditorGrammar { name: spec.name, language: Language::new(spec.language), highlights, injections })
}

/// The editor's highlight name of a paint.
fn editor_name(paint: Paint) -> &'static str {
    let Paint::Kind(kind) = paint else { return "embedded" };
    match kind {
        K::Keyword => "keyword",
        K::String => "string",
        K::StringSpecial => "string.special",
        K::Escape => "string.escape",
        K::Regexp => "string.regex",
        K::Atom => "string.special.symbol",
        K::Number => "number",
        K::Constant => "constant",
        K::Comment => "comment",
        K::DocComment => "comment.doc",
        K::Function => "function",
        K::FunctionCall | K::Builtin | K::Command => "function.call",
        K::Type | K::Namespace => "type",
        K::Variable | K::Parameter => "variable",
        K::SelfVariable => "variable.special",
        K::Property => "property",
        K::Attribute => "attribute",
        K::Macro => "function.macro",
        K::Label => "label",
        K::Tag => "tag",
        K::Operator => "operator",
        K::Punctuation => "punctuation",
    }
}

fn editor_query(query: &str, first_wins: bool) -> String {
    let mut patterns: Vec<String> = patterns(query).into_iter().filter_map(rewrite).collect();
    if !first_wins {
        patterns.reverse();
    }
    patterns.join("\n")
}

#[derive(Clone, Copy, PartialEq)]
enum Token<'a> {
    Text(&'a str),
    Str(&'a str),
    Capture(&'a str),
    Predicate(&'a str),
    Comment,
}

/// Splits a query into its captures, predicates, string literals and what is between them.
fn tokens(source: &str) -> Vec<Token<'_>> {
    let bytes = source.as_bytes();
    let name = |from: usize| {
        let named = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.');
        from + bytes[from..].iter().take_while(|b| named(b)).count()
    };
    let (mut out, mut i, mut text) = (Vec::new(), 0, 0);
    while i < bytes.len() {
        let (end, token): (usize, fn(&str) -> Token<'_>) = match bytes[i] {
            b'"' => {
                let mut end = i + 1;
                while end < bytes.len() && bytes[end] != b'"' {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                ((end + 1).min(bytes.len()), |s| Token::Str(s))
            }
            b';' => (source[i..].find('\n').map_or(bytes.len(), |n| i + n), |_| Token::Comment),
            b'@' => (name(i + 1), |s| Token::Capture(&s[1..])),
            b'#' => {
                let end = name(i + 1);
                (end + usize::from(matches!(bytes.get(end), Some(b'?' | b'!'))), |s| Token::Predicate(&s[1..]))
            }
            _ => {
                i += 1;
                continue;
            }
        };
        if text < i {
            out.push(Token::Text(&source[text..i]));
        }
        out.push(token(&source[i..end]));
        (i, text) = (end, end);
    }
    if text < bytes.len() {
        out.push(Token::Text(&source[text..]));
    }
    out
}

/// The top-level patterns of a query, comments left out.
fn patterns(source: &str) -> Vec<Vec<Token<'_>>> {
    let mut out: Vec<Vec<Token<'_>>> = Vec::new();
    let mut depth = 0usize;
    for token in tokens(source) {
        match token {
            Token::Comment => {}
            Token::Text(text) => {
                let mut from = 0;
                for (i, c) in text.char_indices() {
                    match c {
                        '(' | '[' => {
                            if depth == 0 {
                                if let Some(last) = out.last_mut() {
                                    last.push(Token::Text(&text[from..i]));
                                }
                                out.push(Vec::new());
                                from = i;
                            }
                            depth += 1;
                        }
                        ')' | ']' => depth = depth.saturating_sub(1),
                        _ => {}
                    }
                }
                if let Some(last) = out.last_mut() {
                    last.push(Token::Text(&text[from..]));
                }
            }
            Token::Str(_) if depth == 0 => out.push(vec![token]),
            _ => {
                if let Some(last) = out.last_mut() {
                    last.push(token);
                }
            }
        }
    }
    out
}

/// A pattern in the editor's vocabulary, or `None` when it needs a predicate the editor ignores.
fn rewrite(pattern: Vec<Token<'_>>) -> Option<String> {
    // The queries name calls and declarations alike `@function`; the editor colours only declarations.
    let call = pattern.iter().any(|t| matches!(t, Token::Text(s) if CALLS.iter().any(|c| s.contains(c))));
    let predicate = pattern.iter().any(|t| matches!(t, Token::Predicate(_)));
    // Two captures that would become one name keep their own, as a predicate may name either.
    let mut renamed: Vec<(&str, &str)> = Vec::new();
    let mut clash = false;
    for token in &pattern {
        if let Token::Capture(name) = token
            && !renamed.iter().any(|(own, _)| own == name)
        {
            let to: &str = match *name {
                "function" | "function.method" | "method" if !call => "function",
                name => match paint_for(name) {
                    Some(paint) => editor_name(paint),
                    None => name,
                },
            };
            clash |= predicate && renamed.iter().any(|(_, other)| *other == to);
            renamed.push((name, to));
        }
    }
    let (mut out, mut lua) = (String::new(), false);
    for token in pattern {
        match token {
            Token::Text(text) => {
                lua &= !text.contains(')');
                out.push_str(text);
            }
            Token::Str(text) if lua => {
                let regex = lua_pattern_to_regex(text.trim_matches('"'));
                out.push_str(&format!("\"{}\"", regex.replace('\\', "\\\\")));
            }
            Token::Str(text) => out.push_str(text),
            Token::Capture(name) if NO_COLOUR.contains(&name) => {}
            Token::Capture(name) => {
                let to = renamed.iter().find(|(own, _)| *own == name).map_or(name, |(_, to)| *to);
                out.push('@');
                out.push_str(if clash { name } else { to });
            }
            Token::Predicate(name) => {
                let name = match name {
                    "lua-match?" => "match?",
                    "not-lua-match?" => "not-match?",
                    "eq?" | "not-eq?" | "any-eq?" | "any-not-eq?" | "match?" | "not-match?" | "any-match?"
                    | "any-not-match?" | "any-of?" | "not-any-of?" | "is?" | "is-not?" | "set!" => name,
                    _ => return None,
                };
                lua = token == Token::Predicate("lua-match?") || token == Token::Predicate("not-lua-match?");
                out.push('#');
                out.push_str(name);
            }
            Token::Comment => {}
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_that_name_no_colour_are_dropped() {
        assert_eq!(editor_query("(line_comment) @spell @comment", true).trim(), "(line_comment)  @comment");
    }

    #[test]
    fn patterns_are_reversed_renamed_and_freed_of_foreign_predicates() {
        let query = "; a comment with (parens)\n(id) @variable\n[\"(\" \"@x\"] @punctuation.bracket\n\"if\" @conditional\n\
                    ((id) @constant (#lua-match? @constant \"^%u+$\"))\n((id) @type (#has-parent? @type x))";
        let expect = "((id) @constant (#match? @constant \"^[A-Z]+$\"))\n\"if\" @keyword\n\
                      [\"(\" \"@x\"] @punctuation\n(id) @variable";
        let got = editor_query(query, false);
        let squeeze = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(squeeze(&got), squeeze(expect));
    }

    #[test]
    fn individual_grammars_match_the_catalogue() {
        let names: Vec<_> = editor_grammar_names().collect();
        let all: Vec<_> = editor_grammars().collect();
        assert_eq!(names, all.iter().map(|g| g.name).collect::<Vec<_>>());
        for expected in all {
            let actual = editor_grammar(expected.name).unwrap();
            assert_eq!(actual.name, expected.name);
            assert_eq!(actual.language, expected.language);
            assert_eq!(actual.highlights, expected.highlights);
            assert_eq!(actual.injections, expected.injections);
        }
        assert!(editor_grammar("__not_a_grammar__").is_none());
    }

    #[test]
    fn every_editor_query_compiles() {
        for grammar in editor_grammars() {
            if let Err(e) = tree_sitter::Query::new(&grammar.language, &grammar.highlights) {
                panic!("{}: {e}", grammar.name);
            }
            if let Err(e) = tree_sitter::Query::new(&grammar.language, grammar.injections) {
                panic!("{} injections: {e}", grammar.name);
            }
        }
    }
}
