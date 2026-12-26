//! Completion inside a plain Python string as if it were an f-string: a name typed after `{` in `"hello {na"` is
//! completed from the scope, and accepting it turns the literal into `f"hello {name}"`. The server is asked about a
//! copy of the text in which that already happened.

use ide_core::{Pos, Range, TextEdit};
use ide_lsp::types::CompletionItem;

/// Prefixes Python accepts before a string quote (lowercase).
const PREFIXES: [&str; 13] = ["r", "u", "b", "f", "t", "br", "rb", "fr", "rf", "tr", "rt", "ur", "ru"];

struct Literal<'a> {
    start: usize,
    prefix: &'a str,
    body: std::ops::Range<usize>,
    end: usize,
    closed: bool,
}

/// The string prefix that ends at the quote at `quote`, or nothing.
fn prefix_at(text: &str, quote: usize) -> &str {
    let letters =
        text.as_bytes()[..quote].iter().rev().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count();
    let word = &text[quote - letters..quote];
    let known = PREFIXES.contains(&word.to_ascii_lowercase().as_str());
    if known { word } else { "" }
}

/// The literal whose quote is at `quote`.
fn literal(text: &str, quote: usize) -> Literal<'_> {
    let prefix = prefix_at(text, quote);
    let mark = match &text[quote..] {
        t if t.starts_with("\"\"\"") => "\"\"\"",
        t if t.starts_with("'''") => "'''",
        t => &t[..1],
    };
    let body = quote + mark.len();
    let of = |to: usize, closed: bool| {
        let end = if closed { to + mark.len() } else { to };
        Literal { start: quote - prefix.len(), prefix, body: body..to, end, closed }
    };
    let fstring = prefix.contains(['f', 'F']);
    let (bytes, mut i) = (text.as_bytes(), body);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += if bytes[i..].starts_with(b"\\\r\n") { 3 } else { 2 },
            _ if bytes[i..].starts_with(mark.as_bytes()) => return of(i, true),
            b'\n' | b'\r' if mark.len() == 1 => return of(i, false),
            b'{' | b'}' if fstring && bytes.get(i + 1) == Some(&bytes[i]) => i += 2,
            b'{' if fstring => match field_end(text, i + 1, mark.len() == 3) {
                Ok(next) => i = next,
                Err(at) => return of(at, false),
            },
            _ => i += 1,
        }
    }
    of(text.len(), false)
}

/// Skips the replacement field of an f-string that starts at `i`: the byte after its `}`, or where it breaks off.
fn field_end(text: &str, mut i: usize, triple: bool) -> Result<usize, usize> {
    let bytes = text.as_bytes();
    let mut depth = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'\'' | b'"' => i = literal(text, i).end.max(i + 1),
            b'#' => match text[i..].find('\n') {
                Some(n) if triple => i += n + 1,
                Some(n) => return Err(i + n),
                None => return Err(text.len()),
            },
            b'\n' | b'\r' if !triple => return Err(i),
            b'}' if depth == 1 => return Ok(i + 1),
            b => {
                depth = match b {
                    b'{' => depth + 1,
                    b'}' => depth - 1,
                    _ => depth,
                };
                i += 1;
            }
        }
    }
    Err(text.len())
}

/// Length of a `\\` or `\N{NAME}` escape at `i` of a literal that isn't raw; its braces are not fields.
fn escape_len(body: &str, i: usize) -> usize {
    let rest = &body[i..];
    if rest.starts_with("\\\\") {
        2
    } else if rest.starts_with("\\N{") {
        rest.find('}').map_or(0, |n| n + 1)
    } else {
        0
    }
}

/// Whether the expression that is `depth` braces deep at `i` is closed in `body`.
fn closed_after(body: &str, mut i: usize, mut depth: usize) -> bool {
    let bytes = body.as_bytes();
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => {
                i = literal(body, i).end.max(i + 1);
                continue;
            }
            b'{' => depth += 1,
            b'}' if depth == 1 => return true,
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Whether `caret` is in an expression after an unescaped `{` of `body`, and whether its `}` is there already.
fn expression_at(body: &str, caret: usize, raw: bool) -> Option<bool> {
    let bytes = body.as_bytes();
    let (mut i, mut depth, mut start) = (0, 0usize, 0);
    while i < caret {
        let b = bytes[i];
        if depth == 0 {
            let escape = if raw || b != b'\\' { 0 } else { escape_len(body, i) };
            if escape > 0 {
                i += escape;
                if i > caret {
                    return None;
                }
            } else if matches!(b, b'{' | b'}') && bytes.get(i + 1) == Some(&b) {
                i += 2;
            } else {
                if b == b'{' {
                    (depth, start) = (1, i);
                }
                i += 1;
            }
            continue;
        }
        match b {
            b'\'' | b'"' => {
                let end = literal(body, i).end.max(i + 1);
                if caret < end {
                    break;
                }
                i = end;
                continue;
            }
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    (depth > 0 && !body[start + 1..caret].contains(['\r', '\n'])).then(|| closed_after(body, caret, depth))
}

/// The prefix the f-string of a plain string gets: `f`, `fr` or `fR`. Python 3 ignores `u`, and `fu` is invalid; bytes
/// and templates cannot become f-strings.
fn f_prefix(prefix: &str) -> Option<String> {
    let plain = prefix.chars().all(|c| matches!(c, 'r' | 'R' | 'u' | 'U'));
    plain.then(|| format!("f{}", prefix.chars().filter(|c| matches!(c, 'r' | 'R')).collect::<String>()))
}

/// The plain string at the caret as the f-string it becomes.
#[derive(Debug)]
pub struct Request {
    /// The document with that f-string in it.
    pub text: String,
    /// The caret in `text`.
    pub pos: Pos,
    /// The literal's prefix and what replaces it.
    prefix: (Range, String),
    /// Where the missing `}` goes: after the name at the caret.
    pub close: Option<Pos>,
}

fn pos_of(text: &str, at: usize) -> Pos {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    Pos::new(text[..start].matches('\n').count() as u32, text[start..at].encode_utf16().count() as u32)
}

/// The string at byte `at` of `text` when the caret is in a `{` expression of it that an f-string would evaluate.
pub fn request(text: &str, at: usize) -> Option<Request> {
    let mut i = 0;
    let found = loop {
        let next = i + text[i..at].find(['"', '\'', '#'])?;
        if text.as_bytes()[next] == b'#' {
            i = next + text[next..at].find('\n')? + 1;
            continue;
        }
        let literal = literal(text, next);
        if (literal.body.start..=literal.body.end).contains(&at) {
            break literal;
        }
        i = literal.end.max(next + 1);
        if i > at {
            return None;
        }
    };
    let new = f_prefix(found.prefix)?;
    // The fields of `"{name}".format(name=x)` are the call's arguments, not names in scope.
    let after = text[found.end..].trim_start_matches(|c: char| c.is_whitespace() || c == ')');
    let call = after.strip_prefix('.').map(|s| s.trim_start()).and_then(|s| s.strip_prefix("format"));
    if found.closed && call.is_some_and(|s| s.strip_prefix("_map").unwrap_or(s).trim_start().starts_with('(')) {
        return None;
    }
    let raw = found.prefix.contains(['r', 'R']);
    let has_close = expression_at(&text[found.body.clone()], at - found.body.start, raw)?;
    let quote = found.start + found.prefix.len();
    let name = text[at..found.body.end].find(|c: char| !(c.is_alphanumeric() || c == '_'));
    let close = name.map_or(found.body.end, |n| at + n);
    let brace = if has_close { "" } else { "}" };
    let before = format!("{}{new}{}", &text[..found.start], &text[quote..at]);
    Some(Request {
        pos: pos_of(&before, before.len()),
        text: format!("{before}{}{brace}{}", &text[at..close], &text[close..]),
        prefix: (Range::new(pos_of(text, found.start), pos_of(text, quote)), new),
        close: (!has_close).then(|| pos_of(text, close)),
    })
}

impl Request {
    /// A position before the caret or in the name at it, back in the document.
    fn real(&self, pos: Pos) -> Pos {
        let Range { start, end } = self.prefix.0;
        if pos.line != start.line || pos.col <= start.col {
            return pos;
        }
        let col = (pos.col + (end.col - start.col)).saturating_sub(self.prefix.1.len() as u32);
        Pos::new(pos.line, col.max(start.col))
    }

    /// An answer of the server as it applies to the document, with the edit that makes the literal an f-string. None
    /// for a name that needs an import: the copy the server would add it to is gone.
    pub fn item(&self, mut item: CompletionItem) -> Option<CompletionItem> {
        if item.detail.as_deref() == Some("Auto-import") && item.additional_edits.is_empty() {
            return None;
        }
        let real = |r: Range| Range::new(self.real(r.start), self.real(r.end));
        item.replace_range = item.replace_range.map(real);
        item.replace_range_tab = item.replace_range_tab.map(real);
        item.additional_edits.iter_mut().for_each(|e| e.range = real(e.range));
        item.additional_edits.push(TextEdit { range: self.prefix.0, new_text: self.prefix.1.clone() });
        item.data = None;
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(marked: &str) -> Option<Request> {
        request(&marked.replacen('|', "", 1), marked.find('|').unwrap())
    }

    #[test]
    fn a_plain_string_is_asked_about_as_an_f_string() {
        for (marked, asked, col, close) in [
            ("s = \"hello {|\"", "s = f\"hello {}\"", 13, Some(12)),
            ("s = \"hello {na|\"", "s = f\"hello {na}\"", 15, Some(14)),
            ("s = 'hello {na|'", "s = f'hello {na}'", 15, Some(14)),
            ("s = \"\"\"hello {na|\"\"\"", "s = f\"\"\"hello {na}\"\"\"", 17, Some(16)),
            ("s = r\"hello {na|\"", "s = fr\"hello {na}\"", 16, Some(15)),
            ("s = R\"hello {na|\"", "s = fR\"hello {na}\"", 16, Some(15)),
            ("s = u\"hello {na|\"", "s = f\"hello {na}\"", 15, Some(15)),
            ("s = \"hello {na|me}\"", "s = f\"hello {name}\"", 15, None),
            ("s = \"{na|me and more\"", "s = f\"{name} and more\"", 9, Some(10)),
            ("s = \"hello {{{na|\"", "s = f\"hello {{{na}\"", 17, Some(16)),
            ("s = \"é {d['a'][na|\"", "s = f\"é {d['a'][na}\"", 18, Some(17)),
            ("s = f'{a}' + \"{na|\"", "s = f'{a}' + f\"{na}\"", 18, Some(17)),
        ] {
            let found = at(marked).unwrap_or_else(|| panic!("{marked}"));
            assert_eq!(found.text, asked, "{marked}");
            assert_eq!((found.pos, found.close), (Pos::new(0, col), close.map(|c| Pos::new(0, c))), "{marked}");
        }
        assert!(at("s = \"\"\"hello\n{na|\"\"\"").is_some());
    }

    #[test]
    fn other_strings_are_left_alone() {
        for marked in [
            "s = f\"hello {na|\"",
            "s = f\"hello {|}\"",
            "s = \"hello {name}|\"",
            "s = \"hello {{|\"",
            "s = \"hello {{name}|\"",
            "s = b\"hello {na|\"",
            "s = rb\"hello {na|\"",
            "s = \"\\N{DA|SH}\"",
            "s = \"\"\"hello {na\n|\"\"\"",
            "s = \"{na|}\".format(name=1)",
            "s = (\"{na|}\") .format_map(m)",
            "x = {|",
            "x = {na|",
            "# \"hello {|\"",
        ] {
            assert!(at(marked).is_none(), "{marked}");
        }
    }

    #[test]
    fn ranges_of_the_answer_are_those_of_the_document() {
        let found = at("s = \"hello {na|\"").unwrap();
        assert_eq!(found.real(Pos::new(0, 13)), Pos::new(0, 12));
        assert_eq!(found.real(Pos::new(0, 15)), Pos::new(0, 14));
        assert_eq!(found.real(Pos::new(0, 0)), Pos::new(0, 0));
        let unicode = at("s = u\"hello {na|\"").unwrap();
        assert_eq!(unicode.real(Pos::new(0, 13)), Pos::new(0, 13));
    }
}
