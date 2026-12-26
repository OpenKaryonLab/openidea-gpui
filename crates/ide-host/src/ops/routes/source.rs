//! A source with its comments and string contents blanked out, so the route parsers can look for brackets,
//! commas and names without tripping over either. Offsets are bytes of the original text.

use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Lang {
    Jvm,
    Python,
    Php,
    CSharp,
    Js,
}

/// A string literal: `open..end` with its quotes and prefix, `text` is what is between the quotes.
#[derive(Clone, Debug)]
struct Literal {
    outer: Range<usize>,
    inner: Range<usize>,
}

pub(super) struct Source<'a> {
    pub text: &'a str,
    /// `text` with comments and string contents as spaces; quotes and line breaks stay. Same length.
    pub code: String,
    literals: Vec<Literal>,
    lines: Vec<usize>,
}

pub(super) fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

impl<'a> Source<'a> {
    pub fn new(text: &'a str, lang: Lang) -> Self {
        let b = text.as_bytes();
        let mut code = b.to_vec();
        let mut literals = Vec::new();
        let blank = |code: &mut Vec<u8>, range: Range<usize>| {
            for c in &mut code[range] {
                if *c != b'\n' {
                    *c = b' ';
                }
            }
        };
        let at = |i: usize, s: &str| b[i..].starts_with(s.as_bytes());
        let find = |from: usize, s: &str| text.as_bytes()[from..].windows(s.len()).position(|w| w == s.as_bytes());
        // The last byte of code before the current one that is not blank: tells a division from a regular expression.
        let mut before = b'(';
        let mut i = 0;
        while i < b.len() {
            let line_comment = match lang {
                Lang::Python => b[i] == b'#',
                Lang::Php => at(i, "//") || (b[i] == b'#' && !at(i, "#[")),
                _ => at(i, "//"),
            };
            if line_comment {
                let end = find(i, "\n").map_or(b.len(), |n| i + n);
                blank(&mut code, i..end);
                i = end;
                continue;
            }
            if lang != Lang::Python && at(i, "/*") {
                let end = find(i + 2, "*/").map_or(b.len(), |n| i + 2 + n + 2);
                blank(&mut code, i..end);
                i = end;
                continue;
            }
            let quote = b[i];
            if lang == Lang::Js
                && quote == b'/'
                && regex_may_start(before)
                && let Some(end) = regex_end(b, i)
            {
                blank(&mut code, i..end);
                before = b')';
                i = end;
                continue;
            }
            if quote == b'"' || quote == b'\'' || (quote == b'`' && lang == Lang::Js) {
                let triple = [quote; 3];
                let long = b[i..].starts_with(&triple) && !matches!(lang, Lang::Php | Lang::Js);
                let verbatim = lang == Lang::CSharp && i > 0 && (b[i - 1] == b'@' || (i > 1 && b[i - 2] == b'@'));
                let start = i + if long { 3 } else { 1 };
                let mut end = start;
                while end < b.len() {
                    if long {
                        if b[end..].starts_with(&triple) {
                            break;
                        }
                    } else if verbatim {
                        if b[end..].starts_with(b"\"\"") {
                            end += 2;
                            continue;
                        }
                        if b[end] == quote {
                            break;
                        }
                    } else if b[end] == b'\\' {
                        end += 2;
                        continue;
                    } else if b[end] == quote || (b[end] == b'\n' && quote != b'`' && lang != Lang::Php) {
                        break;
                    }
                    end += 1;
                }
                let end = end.min(b.len());
                let close = (end + if long { 3 } else { 1 }).min(b.len());
                literals.push(Literal { outer: i..close, inner: start..end });
                blank(&mut code, start..end);
                before = quote;
                i = close;
                continue;
            }
            if !b[i].is_ascii_whitespace() {
                before = b[i];
            }
            i += 1;
        }
        let lines = std::iter::once(0).chain(b.iter().enumerate().filter(|(_, c)| **c == b'\n').map(|(i, _)| i + 1));
        Source { text, lines: lines.collect(), code: String::from_utf8_lossy(&code).into_owned(), literals }
    }

    pub fn bytes(&self) -> &[u8] {
        self.code.as_bytes()
    }

    /// 0-based line and UTF-16 column of a byte offset.
    pub fn position(&self, at: usize) -> (u32, u32) {
        let line = self.lines.partition_point(|&s| s <= at).saturating_sub(1);
        let col = self.text.get(self.lines[line]..at).map_or(0, |s| s.encode_utf16().count());
        (line as u32, col as u32)
    }

    pub fn skip_space(&self, mut at: usize) -> usize {
        while self.bytes().get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        at
    }

    /// The word at `at`, dots included when `dotted`.
    pub fn word(&self, at: usize, dotted: bool) -> &str {
        let b = self.bytes();
        let mut end = at;
        while b.get(end).is_some_and(|c| is_word(*c) || (dotted && *c == b'.')) {
            end += 1;
        }
        &self.code[at..end]
    }

    /// The offset of the bracket that closes the one at `open`.
    pub fn close(&self, open: usize) -> Option<usize> {
        let mut depth = 0usize;
        for (i, c) in self.bytes().iter().enumerate().skip(open) {
            match c {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// The inside of the brackets that open at `open`.
    pub fn inside(&self, open: usize) -> Option<Range<usize>> {
        Some(open + 1..self.close(open)?)
    }

    /// `range` cut at each `separator` outside brackets, trimmed; empty parts are left out.
    pub fn split(&self, range: Range<usize>, separator: u8) -> Vec<Range<usize>> {
        let b = self.bytes();
        let (mut out, mut depth, mut start) = (Vec::new(), 0i32, range.start);
        for i in range.clone() {
            match b[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                c if c == separator && depth == 0 => {
                    out.push(start..i);
                    start = i + 1;
                }
                _ => {}
            }
        }
        out.push(start..range.end);
        out.into_iter().map(|r| self.trim(r)).filter(|r| !r.is_empty()).collect()
    }

    pub fn trim(&self, mut r: Range<usize>) -> Range<usize> {
        let b = self.bytes();
        while r.start < r.end && b[r.start].is_ascii_whitespace() {
            r.start += 1;
        }
        while r.start < r.end && b[r.end - 1].is_ascii_whitespace() {
            r.end -= 1;
        }
        r
    }

    /// The arguments of a call or an annotation: each with its name when it is written `name = value` / `name: value`.
    pub fn arguments(&self, open: usize) -> Vec<(Option<&str>, Range<usize>)> {
        let Some(inside) = self.inside(open) else { return Vec::new() };
        let named = |r: Range<usize>| {
            let word = self.word(r.start, false);
            let after = self.skip_space(r.start + word.len());
            let b = self.bytes();
            let next = b.get(after + 1).copied().unwrap_or_default();
            let sign =
                after < r.end && (b[after] == b'=' && next != b'=' && next != b'>' || b[after] == b':' && next != b':');
            if !word.is_empty() && sign { (Some(word), self.trim(after + 1..r.end)) } else { (None, r) }
        };
        self.split(inside, b',').into_iter().map(named).collect()
    }

    /// The literal that starts at `at` (its prefix, as in `f"…"` or `@"…"`, skipped) and ends the range.
    fn literal(&self, r: &Range<usize>) -> Option<&Literal> {
        let i = self.literals.partition_point(|l| l.outer.start < r.start);
        let found = self.literals.get(i)?;
        let prefix = self.code.get(r.start..found.outer.start)?;
        (found.outer.end == r.end && prefix.len() < 3 && prefix.bytes().all(|c| is_word(c) || c == b'@'))
            .then_some(found)
    }

    /// The text of a string expression: literals and names (`resolve`) joined with `join`.
    pub fn string(&self, r: Range<usize>, join: u8, resolve: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        let parts = self.split(r, join);
        // `Routes.API` is a name where `.` joins strings too (PHP has no such names; it writes `Routes::API`).
        if parts.is_empty() {
            return None;
        }
        let mut out = String::new();
        for part in parts {
            if let Some(literal) = self.literal(&part) {
                out.push_str(&interpolate(&self.text[literal.inner.clone()], resolve));
            } else {
                let name = self.code.get(part)?;
                if name.is_empty() || !name.bytes().all(|c| is_word(c) || c == b'.' || c == b':') {
                    return None;
                }
                out.push_str(&resolve(name)?);
            }
        }
        Some(out)
    }

    /// The prefix and the text of each literal of `"a" 'b'`, the way Python joins them; `None` for anything else.
    pub fn adjacent(&self, r: Range<usize>) -> Option<Vec<(&str, &str)>> {
        let first = self.literals.partition_point(|l| l.outer.start < r.start);
        let (mut at, mut out) = (r.start, Vec::new());
        for l in self.literals[first..].iter().take_while(|l| l.outer.end <= r.end) {
            let prefix = self.code[at..l.outer.start].trim_matches(|c: char| c.is_ascii_whitespace() || c == '\\');
            if prefix.len() > 2 || !prefix.bytes().all(|c| c.is_ascii_alphabetic()) {
                return None;
            }
            out.push((prefix, &self.text[l.inner.clone()]));
            at = l.outer.end;
        }
        (!out.is_empty() && self.code[at..r.end].trim().is_empty()).then_some(out)
    }

    /// What is between the quotes of every literal.
    pub fn literal_texts(&self) -> impl Iterator<Item = &str> {
        self.literals.iter().map(|l| &self.text[l.inner.clone()])
    }

    /// The end of the line at `from`, going on through brackets and `\` at a line's end.
    pub fn statement_end(&self, from: usize) -> usize {
        let (b, mut depth) = (self.bytes(), 0i32);
        for i in from..b.len() {
            match b[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'\n' if depth <= 0 && !self.code[..i].trim_end_matches('\r').ends_with('\\') => return i,
                _ => {}
            }
        }
        b.len()
    }

    /// The strings of `x` or of a list `{x, y}` / `[x, y]` / `arrayOf(x, y)`.
    pub fn strings(&self, r: Range<usize>, join: u8, resolve: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
        self.items(r).into_iter().filter_map(|r| self.string(r, join, resolve)).collect()
    }

    /// The items of a list `{x, y}` / `[x, y]` / `(x, y)` / `f(x, y)`, or the range itself.
    pub fn items(&self, r: Range<usize>) -> Vec<Range<usize>> {
        let b = self.bytes();
        let open = r.start + self.word(r.start, false).len();
        if open < r.end && matches!(b[open], b'{' | b'[' | b'(') && self.close(open) == Some(r.end - 1) {
            return self.split(open + 1..r.end - 1, b',');
        }
        vec![r]
    }

    /// Offsets in the code where `word` stands on its own.
    pub fn words<'s>(&'s self, word: &'s str) -> impl Iterator<Item = usize> + 's {
        let b = self.bytes();
        self.code
            .match_indices(word)
            .map(|(i, _)| i)
            .filter(move |&i| (i == 0 || !is_word(b[i - 1])) && !b.get(i + word.len()).is_some_and(|c| is_word(*c)))
    }
}

/// `${NAME}` of a Kotlin or JavaScript template that `resolve` knows; any other becomes a path variable.
fn interpolate(text: &str, resolve: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        let mut depth = 0;
        let end = rest[at..].char_indices().find(|(_, c)| {
            depth += i32::from(*c == '{') - i32::from(*c == '}');
            depth == 0 && *c == '}'
        });
        let Some(end) = end.map(|(n, _)| at + n) else {
            out.push_str(&rest[at..]);
            return out;
        };
        let name = &rest[at + 2..end];
        match resolve(name) {
            Some(value) => out.push_str(&value),
            None => out.push_str(&format!("{{{name}}}")),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// A value with its placeholders replaced by their defaults: `${PORT:8081}` and `${PORT:${SERVER_PORT:8081}}` are
/// `8081`. `None` when one has no default.
pub(super) fn resolved(value: &str) -> Option<String> {
    let Some(start) = value.find("${") else { return Some(value.to_owned()) };
    let (mut depth, mut colon) = (0, None);
    let end = value[start + 1..].char_indices().find_map(|(i, c)| {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ':' if depth == 1 && colon.is_none() => colon = Some(start + 1 + i),
            _ => {}
        }
        (depth == 0).then_some(start + 1 + i)
    });
    let Some(end) = end else { return Some(value.to_owned()) };
    let default = resolved(&value[colon? + 1..end])?;
    Some(format!("{}{default}{}", &value[..start], resolved(&value[end + 1..])?))
}

fn regex_may_start(before: u8) -> bool {
    matches!(before, b'(' | b',' | b'=' | b':' | b'[' | b'!' | b'&' | b'|' | b'?' | b'{' | b'}' | b';' | b'>')
}

fn regex_end(b: &[u8], start: usize) -> Option<usize> {
    let (mut i, mut class) = (start + 1, false);
    loop {
        match *b.get(i)? {
            b'\n' => return None,
            b'\\' => i += 1,
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => return Some(i + 1),
            _ => {}
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_strings_are_blanked_and_offsets_stay() {
        let text = "f(\"a)b\", /* ) */ X + \"/c\") // )\n";
        let s = Source::new(text, Lang::Jvm);
        assert_eq!(s.code.len(), text.len());
        assert_eq!(s.close(1), text.rfind(") //"));
        let args = s.arguments(1);
        assert_eq!(args.len(), 2);
        let known = |n: &str| (n == "X").then(|| "/x".to_owned());
        assert_eq!(s.string(args[0].1.clone(), b'+', &known).as_deref(), Some("a)b"));
        assert_eq!(s.string(args[1].1.clone(), b'+', &known).as_deref(), Some("/x/c"));
    }

    #[test]
    fn a_regular_expression_does_not_open_a_string() {
        let s = Source::new("app.get(/it's/, h); app.post('/x', a / b)", Lang::Js);
        assert_eq!(s.words("post").count(), 1);
        assert!(s.close(7).is_some());
    }

    #[test]
    fn positions_count_utf16() {
        let s = Source::new("a\n\"😀\" x", Lang::Js);
        assert_eq!(s.position(s.text.find('x').unwrap()), (1, 5));
    }
}
