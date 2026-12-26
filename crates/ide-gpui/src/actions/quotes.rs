//! Typing another quote over a selected quote changes both quotes of that string, and over a whole quoted text the
//! quotes around it. Quotes inside are escaped or unescaped to match; anything else is wrapped as before.

use super::{Out, Sel, map_pos};
use crate::literals::{Kind, Literals};
use std::ops::Range;

struct Quoted {
    /// From the opening quote to past the closing one.
    range: Range<usize>,
    /// A backslash escapes a quote inside.
    escapes: bool,
}

/// The string whose opening or closing quote is at `at`.
fn quoted_at(text: &str, literals: &Literals, language: &str, at: usize) -> Option<Quoted> {
    let found = literals.at(at).filter(|l| l.kind == Kind::String)?;
    let whole = &text[found.range.clone()];
    let open = whole.find(['"', '\'', '`'])?;
    let prefix = &whole[..open];
    let range = found.range.start + open..found.range.end;
    let quote = &text[at..at + 1];
    let closed = range.len() >= 2 && text[range.clone()].starts_with(quote) && text[range.clone()].ends_with(quote);
    if !closed || at != range.start && at != range.end - 1 {
        return None;
    }
    let body = &text[range.start + 1..range.end - 1];
    let raw = prefix.contains(['r', 'R', 'f', 'F', '$', '@']);
    let interpolated = body.contains("${") || body.contains("#{") || body.contains("\\(");
    let attribute = crate::jsxtags::is_jsx(language)
        && text[..range.start].strip_suffix('=').is_some_and(|t| t.ends_with(|c: char| c.is_alphanumeric()));
    Some(Quoted { range, escapes: !raw && !interpolated && !attribute })
}

/// The edits that turn the quotes of `quoted` into `typed`; none when that would break the text.
fn requote(text: &str, quoted: &Quoted, typed: char) -> Option<Vec<(Range<usize>, String)>> {
    let Range { start, end } = quoted.range;
    let quote = text[start..].chars().next()?;
    let mut inside = Vec::new();
    let mut chars = text[start + 1..end - 1].char_indices();
    while let Some((i, c)) = chars.next() {
        let escaped = c == '\\';
        let Some((i, c)) = (if escaped { chars.next() } else { Some((i, c)) }) else { break };
        let at = start + 1 + i;
        // Several literals, a triple quote or a doubled quote: not one pair around plain text.
        if c == quote && !escaped {
            return None;
        }
        if c != quote && c != typed || typed == quote {
            continue;
        }
        if !quoted.escapes {
            return None;
        }
        if c == quote {
            inside.push((at - 1..at, String::new()));
        } else if !escaped {
            inside.push((at..at, "\\".to_owned()));
        }
    }
    if typed == quote {
        return Some(Vec::new());
    }
    let mut edits = vec![(start..start + 1, typed.to_string())];
    edits.extend(inside);
    edits.push((end - 1..end, typed.to_string()));
    Some(edits)
}

/// The change for `ch` typed over `sels`, when each of them is a quote of a string or a whole quoted text.
pub fn change_quotes(text: &str, sels: &[Sel], ch: char, language: &str) -> Option<Out> {
    let is_quote = |c: char| matches!(c, '"' | '\'' | '`');
    if !is_quote(ch) || !sels.iter().all(|s| text[s.range()].starts_with(is_quote)) {
        return None;
    }
    let literals = Literals::of(language, text);
    let mut edits = Vec::new();
    for sel in sels {
        let r = sel.range();
        let first = text[r.clone()].chars().next()?;
        let quoted = quoted_at(text, &literals, language, r.start);
        let own = if r.len() == 1 {
            requote(text, quoted.as_ref().filter(|_| first != ch)?, ch)?
        } else if text[r.clone()].ends_with(first) {
            let whole = quoted.filter(|q| q.range == r);
            requote(text, &whole.unwrap_or(Quoted { range: r, escapes: false }), ch)?
        } else {
            return None;
        };
        edits.extend(own);
    }
    // Both quotes of one string may be selected: its changes are made once.
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    edits.dedup();
    let sels = sels
        .iter()
        .map(|sel| {
            let r = sel.range();
            if r.len() == 1 {
                return Sel::caret(map_pos(&edits, r.start) + 1);
            }
            // What is inserted right after the opening quote belongs to the text.
            let start = map_pos(&edits, r.start) + 1;
            let end = map_pos(&edits, r.end) - 1;
            sel.like(start..end)
        })
        .collect();
    Some(Out { edits, sels })
}

#[cfg(test)]
mod tests {
    use super::super::splice;
    use super::*;
    use core::prelude::v1::test;

    /// `ch` typed over the selections marked `[…]`; the result marks selections the same way and carets as `|`.
    fn over(language: &str, marked: &str, ch: char) -> Option<String> {
        let (mut text, mut sels, mut start) = (String::new(), Vec::new(), 0);
        for c in marked.chars() {
            match c {
                '[' => start = text.len(),
                ']' => sels.push(Sel { anchor: start, head: text.len() }),
                c => text.push(c),
            }
        }
        let out = change_quotes(&text, &sels, ch, language)?;
        let mut done = splice(&text, &out.edits);
        for s in out.sels.iter().rev() {
            let r = s.range();
            if r.is_empty() {
                done.insert(r.start, '|');
            } else {
                done.insert(r.end, ']');
                done.insert(r.start, '[');
            }
        }
        Some(done)
    }

    #[test]
    fn a_quote_typed_over_a_quote_changes_both() {
        for (text, ch, expected) in [
            ("x = [']test';", '`', "x = `|test`;"),
            ("x = 'test['];", '`', "x = `test`|;"),
            ("x = [`]a ${b} c`;", '"', "x = \"|a ${b} c\";"),
            ("x = ['][']", '"', "x = \"|\"|"),
            ("f([']a', 'b')", '"', "f(\"|a\", 'b')"),
            ("x = ['test'];", '"', "x = \"[test]\";"),
            ("x = ['test'];", '\'', "x = '[test]';"),
            ("// ['test'] it", '`', "// `[test]` it"),
            ("x = [']say \"hi\"';", '"', r#"x = "|say \"hi\"";"#),
            (r"x = 'it\'s['];", '"', "x = \"it's\"|;"),
            ("x = ['\"a\"'];", '"', r#"x = "[\"a\"]";"#),
            ("x = <a b=[']c' />;", '"', "x = <a b=\"|c\" />;"),
            ("f([']a', [']b')", '"', "f(\"|a\", \"|b\")"),
            ("f([']a['])", '"', "f(\"|a\"|)"),
        ] {
            assert_eq!(over("typescriptreact", text, ch).as_deref(), Some(expected), "{text}");
        }
        assert_eq!(over("python", "x = b[']test'", '"').as_deref(), Some("x = b\"|test\""));
    }

    #[test]
    fn a_selection_that_is_not_one_quoted_text_is_left_to_the_wrapping() {
        for (text, ch) in [
            ("x = ['a' + 'b'];", '`'),
            ("x = [test];", '\''),
            ("// don[']t", '"'),
            ("x = [`]a ${b.c} \"`;", '"'),
            ("x = <a b=[']c \"d\"' />;", '"'),
            ("x = ['a'];", '('),
        ] {
            assert_eq!(over("typescriptreact", text, ch), None, "{text}");
        }
    }
}
