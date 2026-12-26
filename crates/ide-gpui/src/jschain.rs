//! A line of a JavaScript or TypeScript method chain is indented as its leading dot is typed
//! (`jsChains.ts` of the web editor): under the chain's previous dot, else one level past the line it starts on.

use std::ops::Range;
use tree_sitter::Node;

const MAX: usize = 1 << 20;

/// The script of `text` around `at` and the language to read it as; the whole of a script file.
fn script(language: &str, text: &str, at: usize) -> Option<(Range<usize>, &'static str)> {
    match language {
        "javascript" | "javascriptreact" => Some((0..text.len(), "javascriptreact")),
        "typescript" => Some((0..text.len(), "typescript")),
        "typescriptreact" => Some((0..text.len(), "typescriptreact")),
        "vue" | "svelte" | "astro" | "html" => {
            let open = text[..at].rfind("<script")?;
            let from = open + text[open..at].find('>')? + 1;
            let to = text[from..].find("</script").map_or(text.len(), |i| from + i);
            (at <= to).then_some((from..to, "typescript"))
        }
        _ => None,
    }
}

pub fn has_scripts(language: &str) -> bool {
    matches!(language, "javascript" | "javascriptreact" | "typescript" | "typescriptreact")
        || matches!(language, "vue" | "svelte" | "astro" | "html")
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_indent(text: &str, at: usize) -> &str {
    let line = &text[line_start(text, at)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// The `.` or `?.` with which `node` itself reads a member or calls.
fn access_dot(node: Node<'_>) -> Option<usize> {
    let mut cursor = node.walk();
    node.children(&mut cursor).find(|c| matches!(c.kind(), "." | "?." | "optional_chain")).map(|c| c.start_byte())
}

/// The indent of a line whose first text is the `.` or `?.` at `dot`; `None` where it continues no expression.
fn chain_indent(language: &str, text: &str, dot: usize, unit: &str) -> Option<String> {
    if text.len() > MAX {
        return None;
    }
    let (range, lang) = script(language, text, dot)?;
    let (script, dot) = (&text[range.clone()], dot - range.start);
    let after = dot + if script[dot..].starts_with("?.") { 2 } else { 1 };
    // A lone dot is no expression yet: read it with a name behind it.
    let named = script[after..].starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '$' | '#' | '(' | '['));
    let code = if named { script.to_owned() } else { format!("{}x{}", &script[..after], &script[after..]) };
    let id = ide_core::LanguageId::new(lang);
    crate::literals::SYNTAX
        .with_parsed(&id, &code, &|| false, |p| {
            let token = p.tree.root_node().descendant_for_byte_range(dot, after)?;
            let access = std::iter::successors(Some(token), |n| n.parent())
                .take(3)
                .find(|n| matches!(n.kind(), "member_expression" | "call_expression" | "subscript_expression"))?;
            let mut cursor = access.walk();
            // `[a, .x]` is read as `a.x` with the comma skipped.
            let skipped = access.children(&mut cursor).any(|c| c.is_error() && c.start_byte() < dot);
            if skipped || access_dot(access) != Some(dot) {
                return None;
            }
            let mut node = access.child(0);
            while let Some(n) = node {
                if let Some(at) = access_dot(n)
                    && code[line_start(&code, at)..at].trim().is_empty()
                {
                    return Some(line_indent(&code, at).to_owned());
                }
                node = n.child(0);
            }
            // The line in the whole document: a script may start in the middle of one.
            Some(format!("{}{unit}", line_indent(text, range.start + access.start_byte())))
        })
        .ok()
        .flatten()
}

/// The dot typed at `at` ends a lone `.` or `?.` at the start of its line: the blanks to replace and the new indent.
pub fn on_dot(language: &str, text: &str, at: usize, unit: &str) -> Option<(Range<usize>, String)> {
    if text.as_bytes().get(at) != Some(&b'.') {
        return None;
    }
    let line = line_start(text, at);
    let lead = line_indent(text, at).len();
    let dot = match &text[line + lead..=at] {
        "." => at,
        "?." => at - 1,
        _ => return None,
    };
    let indent = chain_indent(language, text, dot, unit)?;
    (indent != text[line..dot]).then_some((line..dot, indent))
}

/// Enter at `caret` right before a chain's dot: the indent of the new line.
pub fn enter(language: &str, text: &str, caret: usize, unit: &str) -> Option<crate::doccomment::Enter> {
    let end = caret + text[caret..].len() - text[caret..].trim_start_matches([' ', '\t']).len();
    let rest = &text[end..];
    let dot = rest.strip_prefix("?.").or_else(|| rest.strip_prefix('.'))?;
    if dot.starts_with(|c: char| c == '.' || c.is_ascii_digit()) || text[line_start(text, caret)..caret].trim() == "" {
        return None;
    }
    let broken = format!("{}\n{}", &text[..caret], rest);
    let indent = chain_indent(language, &broken, caret + 1, unit)?;
    let insert = format!("\n{indent}");
    Some(crate::doccomment::Enter { range: caret..end, caret: caret + insert.len(), insert })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` with a dot (or `?.`) typed at `|`.
    fn typed(language: &str, text: &str, dot: &str, unit: &str) -> String {
        let at = text.find('|').unwrap();
        let mut text = text.replacen('|', dot, 1);
        if let Some((range, indent)) = on_dot(language, &text, at + dot.len() - 1, unit) {
            text.replace_range(range, &indent);
        }
        text
    }

    #[test]
    fn a_chain_line_goes_one_level_past_its_statement() {
        for lang in ["javascript", "javascriptreact", "typescript", "typescriptreact"] {
            assert_eq!(typed(lang, "const r = load()\n|", ".", "  "), "const r = load()\n  .");
            assert_eq!(typed(lang, "load()\n|", "?.", "    "), "load()\n    ?.");
            assert_eq!(typed(lang, "load()\n  .then()\n|\nnext();", ".", "  "), "load()\n  .then()\n  .\nnext();");
        }
        for (from, to) in [
            ("run(\n  load()\n  |\n);", "run(\n  load()\n    .\n);"),
            ("x = [\n  a\n  |\n];", "x = [\n  a\n    .\n];"),
            ("class A {\n  s = z.object()\n  |\n}", "class A {\n  s = z.object()\n    .\n}"),
            ("const f = (x) =>\n  load(x)\n  |", "const f = (x) =>\n  load(x)\n    ."),
            ("function f() {\n  return load()\n  |\n}", "function f() {\n  return load()\n    .\n}"),
        ] {
            assert_eq!(typed("typescript", from, ".", "  "), to);
        }
    }

    #[test]
    fn a_chain_line_goes_under_the_previous_dot() {
        let chain = "load()\n      .then(() => {\n        go();\n      })\n";
        assert_eq!(typed("typescript", &format!("{chain}|"), ".", "  "), format!("{chain}      ."));
    }

    #[test]
    fn a_dot_that_continues_nothing_stays() {
        for text in [
            "x = [\n  a,\n      |\n];",
            "f({\n      |\n});",
            "if (a) {\n  b();\n}\n|",
            "load();\n|",
            "x = `\na\n|`;",
            "/*\na\n|*/",
        ] {
            assert_eq!(typed("typescript", text, ".", "  "), text.replacen('|', ".", 1));
        }
        assert_eq!(typed("rust", "load()\n|", ".", "  "), "load()\n.");
    }

    #[test]
    fn scripts_of_a_page_but_not_its_styles() {
        for lang in ["vue", "html", "svelte", "astro"] {
            assert_eq!(
                typed(lang, "<script>\n  load()\n  |\n</script>\n", ".", "  "),
                "<script>\n  load()\n    .\n</script>\n"
            );
            let style = "<script>\n</script>\n<style>\na {}\n      |\n</style>\n";
            assert_eq!(typed(lang, style, ".", "  "), style.replacen('|', ".", 1));
        }
    }

    #[test]
    fn enter_before_a_dot_indents_it_the_same_way() {
        let text = "run(\n  load().then(),\n);";
        let at = text.find(".then").unwrap();
        let e = enter("typescript", text, at, "  ").unwrap();
        assert_eq!((e.insert.as_str(), e.caret), ("\n    ", at + 5));
        assert!(enter("typescript", "f(...a)", 2, "  ").is_none());
    }
}
