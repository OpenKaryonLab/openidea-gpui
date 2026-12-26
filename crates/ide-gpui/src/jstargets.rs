//! JS/TS test calls for the gutter's run icons: Jest / Vitest `describe` / `test` / `it` (Mocha's `specify` and
//! Jasmine's `fdescribe` / `fit` / `xdescribe` / `xit` too), and Playwright's `test.describe` and modifiers. A call
//! may span lines: a `.each` table, or a title below `test(`.

use crate::targets::{Kind, Target, indent_of};
use regex::Regex;
use std::sync::LazyLock;

/// How deep template literals and brackets may nest in each other before a call is given up.
const MAX_NESTING: usize = 64;

/// Offset of the first character after white space and comments at `at`.
fn skip_trivia(text: &str, mut at: usize) -> usize {
    loop {
        let rest = &text[at..];
        let trimmed = rest.trim_start();
        at += rest.len() - trimmed.len();
        if trimmed.starts_with("//") {
            at += trimmed.find('\n').unwrap_or(trimmed.len());
        } else if let Some(end) = trimmed.strip_prefix("/*").and_then(|c| c.find("*/")) {
            at += end + 4;
        } else {
            return at;
        }
    }
}

fn at(text: &str, i: usize) -> Option<char> {
    text[i..].chars().next()
}

/// Offset after the string literal on one line opening at `open`, or `None` when it does not end there.
fn after_quoted(text: &str, open: usize) -> Option<usize> {
    let quote = at(text, open)?;
    let mut chars = text[open + 1..].char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => drop(chars.next()),
            '\n' => return None,
            c if c == quote => return Some(open + 1 + i + 1),
            _ => {}
        }
    }
    None
}

/// Offset after the template literal opening at `open`.
fn after_template(text: &str, open: usize, nesting: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = open + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'`' => return Some(i + 1),
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                i = after_brackets(text, i + 1, nesting + 1)?;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Offset after the bracket closing the one at `open`.
fn after_brackets(text: &str, open: usize, nesting: usize) -> Option<usize> {
    static REGEX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^/(?:[^\\/\[\n*]|\\.|\[(?:[^\]\\\n]|\\.)*\])(?:[^\\/\[\n]|\\.|\[(?:[^\]\\\n]|\\.)*\])*/").unwrap()
    });
    if nesting > MAX_NESTING {
        return None;
    }
    let mut closers = Vec::new();
    // The last character that is not white space or in a comment: tells a regular expression from a division.
    let mut previous = ' ';
    let mut i = open;
    while i < text.len() {
        // `//` after a colon is a URL in JSX text.
        if !(i > 0 && text.as_bytes()[i - 1..].starts_with(b"://")) {
            i = skip_trivia(text, i);
        }
        let ch = at(text, i)?;
        let mut len = ch.len_utf8();
        match ch {
            '`' => {
                i = after_template(text, i, nesting)?;
                previous = ch;
                continue;
            }
            '"' | '\'' => len = after_quoted(text, i).map_or(len, |end| end - i),
            '/' if "([{,;=:!&|?>+".contains(previous) || text[..i].trim_end().ends_with("return") => {
                len = REGEX.find(&text[i..]).map_or(len, |m| m.end());
            }
            '(' => closers.push(')'),
            '[' => closers.push(']'),
            '{' => closers.push('}'),
            ')' | ']' | '}' => {
                if closers.pop() != Some(ch) {
                    return None;
                }
                if closers.is_empty() {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += len;
        previous = ch;
    }
    None
}

/// Offset after the type arguments opening at `open` (`each<[number, string]>`).
fn after_type_arguments(text: &str, open: usize) -> Option<usize> {
    let (mut depth, mut i) = (0, open);
    loop {
        i = skip_trivia(text, i);
        let ch = at(text, i)?;
        match ch {
            ';' => return None,
            '(' | '[' | '{' => {
                i = after_brackets(text, i, 0)?;
                continue;
            }
            '"' | '\'' => {
                i = after_quoted(text, i).unwrap_or(i + 1);
                continue;
            }
            '<' => depth += 1,
            '>' if !text[..i].ends_with('=') => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += ch.len_utf8();
    }
}

/// The character that the escape after a `\` in a JavaScript string stands for. Half of a surrogate pair is U+FFFD, as
/// the runners print it.
fn escaped(chars: &mut std::str::Chars) -> Option<char> {
    fn unit(chars: &mut std::str::Chars, digits: usize) -> Option<u32> {
        let hex = chars.as_str().get(..digits)?;
        let value = hex.chars().all(|c| c.is_ascii_hexdigit()).then(|| u32::from_str_radix(hex, 16).ok())??;
        chars.nth(digits - 1);
        Some(value)
    }
    const LOST: char = char::REPLACEMENT_CHARACTER;
    Some(match chars.next()? {
        '0' => '\0',
        'b' => '\u{8}',
        'f' => '\u{c}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\u{b}',
        'x' => unit(chars, 2).and_then(char::from_u32).unwrap_or('x'),
        'u' => {
            let rest = chars.as_str();
            let braced = rest.strip_prefix('{').and_then(|r| r.split_once('}'));
            if let Some((hex, after)) = braced {
                let code = u32::from_str_radix(hex, 16).ok().filter(|c| *c <= 0x10_ffff);
                let Some(code) = code else { return Some('u') };
                *chars = after.chars();
                return Some(char::from_u32(code).unwrap_or(LOST));
            }
            let Some(high) = unit(chars, 4) else { return Some('u') };
            let mut pair = chars.clone();
            let low = (0xd800..0xdc00)
                .contains(&high)
                .then(|| (pair.next() == Some('\\') && pair.next() == Some('u')).then(|| unit(&mut pair, 4)))
                .flatten()
                .flatten();
            match low.filter(|low| (0xdc00..0xe000).contains(low)) {
                Some(low) => {
                    *chars = pair;
                    char::from_u32(0x1_0000 + ((high - 0xd800) << 10) + (low - 0xdc00)).unwrap_or(LOST)
                }
                None => char::from_u32(high).unwrap_or(LOST),
            }
        }
        c => c,
    })
}

/// The string literal at `start`, on one line: its text without escapes and the offset after it.
fn title_literal(text: &str, start: usize) -> Option<(String, usize)> {
    at(text, start).filter(|c| matches!(c, '\'' | '"' | '`'))?;
    let end = after_quoted(text, start)?;
    let mut name = String::new();
    let mut chars = text[start + 1..end - 1].chars();
    while let Some(c) = chars.next() {
        name.push(if c == '\\' { escaped(&mut chars)? } else { c });
    }
    Some((name, end))
}

/// The title of the test call whose function name ends at `i`, and the offset after it; `None` when it is not one.
fn title(text: &str, mut i: usize) -> Option<(String, usize)> {
    while let Some(rest) = text[i..].strip_prefix('.') {
        let word = &rest[..rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).unwrap_or(rest.len())];
        let after = i + 1 + word.len();
        i = match word {
            "only" | "skip" | "todo" | "concurrent" | "failing" | "fails" | "sequential" | "fixme" | "fail"
            | "serial" | "parallel" => {
                i = after;
                continue;
            }
            "each" | "for" | "skipIf" | "runIf" | "todoIf" | "if" => skip_trivia(text, after),
            _ => return None,
        };
        if at(text, i) == Some('<') {
            i = skip_trivia(text, after_type_arguments(text, i)?);
        }
        i = match at(text, i)? {
            '(' => after_brackets(text, i, 0)?,
            '`' if matches!(word, "each" | "for") => after_template(text, i, 0)?,
            _ => return None,
        };
    }
    let open = skip_trivia(text, i);
    if at(text, open) != Some('(') {
        return None;
    }
    let (mut name, mut end) = title_literal(text, skip_trivia(text, open + 1))?;
    // `"a long " + "title"`
    loop {
        let plus = skip_trivia(text, end);
        let next = (at(text, plus) == Some('+')).then(|| title_literal(text, skip_trivia(text, plus + 1))).flatten();
        let Some((more, after)) = next else { return Some((name, end)) };
        name.push_str(&more);
        end = after;
    }
}

pub fn targets(text: &str) -> Vec<Target> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^([^\S\n]*)(test\.describe|[fx]?describe|suite|context|test|[fx]?it|specify)\b").unwrap()
    });
    let mut out = Vec::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    let (mut from, mut row, mut counted) = (0, 0u32, 0);
    while let Some(m) = HEAD.captures_at(text, from) {
        let (whole, head) = (m.get(0).unwrap(), &m[2]);
        from = whole.end();
        let Some((name, end)) = title(text, whole.end()) else { continue };
        from = end;
        row += text[counted..whole.start()].matches('\n').count() as u32;
        counted = whole.start();
        let indent = indent_of(&m[1]);
        while stack.last().is_some_and(|s| s.0 >= indent) {
            stack.pop();
        }
        let suite = head.ends_with("describe") || matches!(head, "suite" | "context");
        let path: Vec<String> = stack.iter().map(|s| s.1.clone()).chain([name.clone()]).collect();
        let kind = if suite { Kind::Suite } else { Kind::Test };
        out.push(Target { row, kind, name: path.join(" > "), path });
        if suite {
            stack.push((indent, name));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(src: &str) -> Vec<(u32, Kind, String)> {
        targets(src).into_iter().map(|t| (t.row, t.kind, t.path.join("/"))).collect()
    }

    #[test]
    fn parameterized_calls_with_their_cases_on_several_lines() {
        let src = [
            "describe('math', () => {",
            "  it.each([",
            "    [1, 2, 3],",
            "    { a: ')', b: `]${'}'}` }, // it's (",
            "    /[/(]\\/(/,",
            "  ])(\"adds %i\", () => {});",
            "  test.each`",
            "    a    | b",
            "    ${1} | ${{ b: '`' }}",
            "  `('has $a.b.c', () => {});",
            "  test.for<[number, () => string]>([",
            "    [1, () => 'x'],",
            "  ])('for %s', () => {});",
            "});",
            "describe.each([",
            "  1,",
            "])('v%i', () => {",
            "  it('inner', () => {});",
            "});",
            "it('last', () => {});",
        ]
        .join("\n");
        let expected: Vec<(u32, Kind, String)> = [
            (0, Kind::Suite, "math"),
            (1, Kind::Test, "math/adds %i"),
            (6, Kind::Test, "math/has $a.b.c"),
            (10, Kind::Test, "math/for %s"),
            (14, Kind::Suite, "v%i"),
            (17, Kind::Test, "v%i/inner"),
            (19, Kind::Test, "last"),
        ]
        .map(|(r, k, n)| (r, k, n.to_owned()))
        .into();
        assert_eq!(pick(&src), expected);
        assert_eq!(pick(&src.replace('\n', "\r\n")), expected);
    }

    #[test]
    fn the_forms_of_a_test_call() {
        let tests = [
            "it.skipIf(isWindows())('t', () => {})",
            "test.runIf(a && (b || c))('t', () => {})",
            "test.if(ok)('t', () => {})",
            "test.fails('t', () => {})",
            "it.each<number>([1])('t', () => {})",
            "it.concurrent.each(cases())('t', () => {})",
            "test(\n  't',\n  () => {},\n)",
            "test(\n  // why\n  't', () => {})",
            "it.each([() => { return /[(]/; }, a + /\\(/.source])('t', () => {})",
            "it.each([<p>http://x</p>])('t', () => {})",
        ];
        for src in tests {
            assert_eq!(pick(src), [(0, Kind::Test, "t".into())], "{src}");
        }
        assert_eq!(pick("describe.skipIf(ci).each([1])('t', () => {})"), [(0, Kind::Suite, "t".into())]);
        assert_eq!(
            pick("it(\n  'a long ' +\n    \"title\",\n  () => {},\n);"),
            [(0, Kind::Test, "a long title".into())]
        );
        assert_eq!(pick("it('of ' + name, () => {});"), [(0, Kind::Test, "of ".into())]);
    }

    #[test]
    fn what_is_no_test_call() {
        let others = [
            "test.skip(isWindows, 'reason')",
            "test.beforeEach('t', () => {})",
            "test.describe.configure({ mode: 'serial' })",
            "it.each([1, 2])(title, () => {})",
            "it.each([1, 2]\n",
            "it.each([1, 2)('t', () => {})",
            "it.each`a ${1}\n",
            "test.skipIf('t', () => {})",
            "test.each('t')",
            "test(name, 't')",
            "testing('t')",
            "items.test('t')",
            "const it = 1;",
            "it('ünï",
        ];
        for src in others {
            assert_eq!(pick(src), [], "{src}");
        }
        assert_eq!(pick("it.each([1, 2\nit('next', () => {});"), [(1, Kind::Test, "next".into())]);
        let nested = format!("it.each({}", "`${".repeat(50_000));
        assert_eq!(pick(&nested), [], "deep nesting ends the scan of the call");
    }

    #[test]
    fn escapes_in_a_title_are_read() {
        let title = |literal: &str| pick(&format!("it({literal}, () => {{}})")).into_iter().next().map(|t| t.2);
        assert_eq!(title(r#""a\tb\n""#).as_deref(), Some("a\tb\n"));
        assert_eq!(title(r"'it\'s \u00e9 \xe9 \u{1F600} \ud83d\ude00'").as_deref(), Some("it's é é 😀 😀"));
        assert_eq!(title(r"'half \ud83d'").as_deref(), Some("half \u{fffd}"));
        assert_eq!(title(r"'\d \q'").as_deref(), Some("d q"));
        let target = Target { row: 0, kind: Kind::Test, name: String::new(), path: vec!["a\tb".into()] };
        assert_eq!(crate::targets::js_name_pattern(&target, " "), r"^a\x09b$");
    }
}
