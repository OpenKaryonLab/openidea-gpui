//! The two values of a failed C++ equality assertion, as GoogleTest, Catch2 (its TeamCity reporter) and doctest print
//! them. None of them says which one is expected.

use super::{Comparison, Pattern, captures, is, pattern, re};
use std::borrow::Cow;

type Values = (String, String);

/// How many ends of a value to try, as any amount of the test's own output may follow.
const MAX_TRIES: usize = 100;

fn is_quoted(s: &str) -> bool {
    s.len() > 1 && s.starts_with('"') && s.ends_with('"')
}

/// `text` without its string and character literals.
fn outside_literals(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut out = String::new();
    // Once a quote isn't closed, no later one is: the text is searched for its end only once.
    let mut unclosed = [false; 2];
    let (mut from, mut i) = (0, 0);
    while i < bytes.len() {
        let quote = bytes[i];
        let kind = usize::from(quote == b'\'');
        if !matches!(quote, b'"' | b'\'') || unclosed[kind] {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < bytes.len() && bytes[end] != quote {
            end += if bytes[end] == b'\\' { 2 } else { 1 };
        }
        if end >= bytes.len() {
            unclosed[kind] = true;
            i += 1;
            continue;
        }
        out.push_str(&text[from..i]);
        from = end + 1;
        i = from;
    }
    if from == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[from..]);
    Cow::Owned(out)
}

/// Whether the brackets outside `text`'s string and character literals are paired.
fn is_balanced(text: &str) -> bool {
    let mut open = Vec::new();
    for c in outside_literals(text).chars() {
        match c {
            '(' => open.push(')'),
            '[' => open.push(']'),
            '{' => open.push('}'),
            ')' | ']' | '}' if open.pop() != Some(c) => return false,
            _ => {}
        }
    }
    open.is_empty()
}

/// The only way to cut `text` in two at `separator`; `None` when there are several, as a value may hold it too.
fn split_at(text: &str, separator: &str, is_value: impl Fn(&str) -> bool) -> Option<Values> {
    let cuts: Vec<usize> = text.match_indices(separator).map(|(at, _)| at).take(MAX_TRIES).collect();
    if cuts.len() >= MAX_TRIES {
        return None;
    }
    let sides = |at: &usize| (&text[..*at], &text[at + separator.len()..]);
    let splits: Vec<_> = cuts.iter().map(sides).filter(|(a, b)| is_value(a) && is_value(b)).collect();
    let paired: Vec<_> = match splits.len() {
        1 => splits,
        // `P{1, 2}, P{1, 3}`: a comma is mostly inside brackets, unlike the ` == ` of a string.
        _ if separator == ", " => splits.into_iter().filter(|(a, b)| is_balanced(a) && is_balanced(b)).collect(),
        _ => return None,
    };
    match paired[..] {
        [(a, b)] => Some((a.to_owned(), b.to_owned())),
        _ => None,
    }
}

/// Whether the asserted expression, as written in the source, compares with `==`.
fn is_equality(expression: &str) -> bool {
    outside_literals(expression).contains("==")
}

/// Strings of several lines or with letters GoogleTest escapes, without quotes and escapes, unless that hides a
/// character.
fn readable(values: Values, text: impl Fn(&str) -> Option<String>) -> Values {
    static HIDDEN: Pattern = pattern(|| re(r"(?![\n\t ])[\p{C}\p{Z}]"));
    if !is_quoted(&values.0) || !is_quoted(&values.1) {
        return values;
    }
    let (Some(left), Some(right)) = (text(&values.0), text(&values.1)) else { return values };
    let plain = |s: &str| s.chars().all(|c| c == '\t' || (' '..='~').contains(&c));
    if (plain(&left) && plain(&right)) || is(&HIDDEN, &left) || is(&HIDDEN, &right) {
        return values;
    }
    (left, right)
}

/// `None` for values that print the same, as `{?}` for a type that can't be printed.
fn sides((left, right): Values) -> Option<Comparison> {
    (left != right).then(|| Comparison::new(left, right).labelled("Left", "Right"))
}

// --- GoogleTest ---

/// Ends the line of a failure's location; MSVC's has the message's first line after it.
static GTEST_FAILURE: Pattern = pattern(|| re(r"^(?:\S.*:\d+|unknown file): Failure$|^\S.*\(\d+\): error: "));
static GTEST_EQUALITY: Pattern = pattern(|| re(r"(?:^|: error: )Expected equality of these values:$"));
const GTEST_VALUE: &str = "    Which is: ";
const GTEST_AS_TEXT: &str = "    As Text: ";

/// What GoogleTest prints after the values.
fn gtest_after(line: &str) -> bool {
    matches!(line, "With diff:" | "Ignoring case" | "Google Test trace:" | "")
}

/// The text of a string GoogleTest printed as a literal, a byte at a time; `None` when it isn't UTF-8.
fn unescape(literal: &str) -> Option<String> {
    static PART: Pattern = pattern(|| re(r#"\\x([\dA-F]+)|\\(.)|" "|[^\\"]+"#));
    let mut bytes = Vec::new();
    for part in PART.captures_iter(&literal[1..literal.len() - 1]).flatten() {
        if let Some(hex) = part.get(1) {
            bytes.push(u32::from_str_radix(hex.as_str(), 16).ok()? as u8);
        } else if let Some(escaped) = part.get(2) {
            match escaped.as_str() {
                "0" => bytes.push(0),
                "a" => bytes.push(7),
                "b" => bytes.push(8),
                "t" => bytes.push(9),
                "n" => bytes.push(10),
                "v" => bytes.push(11),
                "f" => bytes.push(12),
                "r" => bytes.push(13),
                other => bytes.extend(other.bytes()),
            }
        } else if &part[0] != "\" \"" {
            // `"\xC3" "a"`: a literal is broken off where its next character would go on the escape.
            bytes.extend(part[0].bytes());
        }
    }
    String::from_utf8(bytes).ok()
}

/// The index of the last line of the expression at `at`: a raw string in it may have several.
fn expression_end(lines: &[&str], at: usize) -> usize {
    static RAW: Pattern = pattern(|| re(r#"R"([^\s()\\]{0,16})\((?!.*\)\1")"#));
    let Some(raw) = captures(&RAW, lines[at]) else { return at };
    let end = format!("){}\"", &raw[1]);
    lines[at + 1..].iter().position(|l| l.contains(&end)).map_or(at, |n| at + 1 + n)
}

/// A side of the comparison, and the index of the line after it.
struct Side {
    text: String,
    end: usize,
}

/// The side printed from `at` on: an expression, then its value unless it is the same.
fn gtest_side(lines: &[&str], at: usize, unbracketed: impl Fn() -> Option<usize>) -> Option<Side> {
    let expression = lines.get(at)?.strip_prefix("  ")?;
    let from = expression_end(lines, at) + 1;
    let Some(first) = lines.get(from).and_then(|l| l.strip_prefix(GTEST_VALUE)) else {
        return Some(Side { text: expression.to_owned(), end: at + 1 });
    };
    if is_quoted(first) {
        // The same string may follow unescaped, in as many lines as it has.
        let as_text = lines.get(from + 1).is_some_and(|l| l.starts_with(GTEST_AS_TEXT));
        let shown = if as_text { unescape(first).map_or(1, |t| t.split('\n').count()) } else { 0 };
        return Some(Side { text: first.to_owned(), end: from + 1 + shown });
    }
    let value = |end: usize| {
        let end = end.min(lines.len());
        let text = std::iter::once(first).chain(lines[from + 1..end].iter().copied()).collect::<Vec<_>>().join("\n");
        Side { text, end }
    };
    // An empty line ends the message.
    let mut end = from + 1;
    while end <= lines.len() && !lines[end - 1].is_empty() {
        let side = value(end);
        if is_balanced(&side.text) {
            return Some(if end > from + 1 { side } else { value(end.max(unbracketed().unwrap_or(0))) });
        }
        end += 1;
    }
    Some(value(from + 1))
}

/// The values under `Expected equality of these values:`.
fn gtest_values(lines: &[&str]) -> Option<Values> {
    let is_expression = |i: usize| {
        let text = lines[i].strip_prefix("  ").is_some_and(|l| l.starts_with(|c: char| !c.is_whitespace()));
        text && lines.get(i + 1).is_some_and(|l| l.starts_with(GTEST_VALUE))
    };
    // A value of several lines without brackets, as a matrix, goes on up to the other expression and its value.
    let left = gtest_side(lines, 0, || (2..lines.len()).find(|i| is_expression(*i)))?;
    // Then the other one does, too, up to what GoogleTest prints next.
    let right = gtest_side(lines, left.end, || {
        left.text.split_once('\n').filter(|(first, _)| is_balanced(first))?;
        Some((left.end + 1..lines.len()).find(|i| gtest_after(lines[*i])).unwrap_or(lines.len()))
    })?;
    Some((left.text, right.text))
}

fn gtest(lines: &[&str], at: usize) -> Option<Comparison> {
    let after = &lines[at + 1..];
    let next = after.iter().position(|l| is(&GTEST_FAILURE, l)).unwrap_or(after.len());
    sides(readable(gtest_values(&after[..next])?, unescape))
}

// --- Catch2 ---

/// The values in the `message` its TeamCity reporter gives a failure: `a == b` under `with expansion:`, or with `==` on
/// a line of its own when they are long.
pub(crate) fn catch2(message: &str) -> Option<Comparison> {
    static EXPANSION: Pattern =
        pattern(|| re(r"\n {2}(?:CATCH_)?(?:CHECK|REQUIRE)\( ([\s\S]+?) \)\nwith expansion:\n {2}([\s\S]+)\n$"));
    let found = captures(&EXPANSION, message)?;
    let expansion = &found[2];
    if !is_equality(&found[1]) {
        return None;
    }
    // A string is in quotes, but not escaped.
    let is_value =
        |side: &str| !side.is_empty() && (is_quoted(side) || !(side.starts_with('"') || side.ends_with('"')));
    let separator = if expansion.contains('\n') { "\n==\n" } else { " == " };
    let values = split_at(expansion, separator, is_value)?;
    sides(readable(values, |s| Some(s[1..s.len() - 1].to_owned())))
}

// --- doctest ---

static DOCTEST_ERROR: Pattern = pattern(|| re(r"^\S.*(?::\d+|\(\d+\)): (?:FATAL )?ERROR: "));
static DOCTEST_VALUES: Pattern = pattern(|| re(r"^ {2}values: \w+\( "));

/// The values in `values: CHECK( a == b )` or `CHECK_EQ( a, b )`, where a string is neither quoted nor escaped.
fn doctest(lines: &[&str], at: usize) -> Option<Comparison> {
    static ASSERTION: Pattern =
        pattern(|| re(r"ERROR: (?:DOCTEST_)?(?:FAST_)?(?:CHECK|REQUIRE)(_EQ)?\( ([\s\S]+) \) is NOT correct!$"));
    // The assertion has several lines if it holds a raw string that does.
    let error = lines[..at].iter().rposition(|l| is(&DOCTEST_ERROR, l))?;
    let head = lines[error..at].join("\n");
    let found = captures(&ASSERTION, &head)?;
    let equals = found.get(1).is_some();
    if !equals && !is_equality(&found[2]) {
        return None;
    }
    let skipped = DOCTEST_VALUES.find(lines[at]).ok().flatten()?.end();
    let mut first = None;
    let mut tries = 0;
    for end in at..lines.len() {
        if tries >= MAX_TRIES || (end > at && (is(&DOCTEST_ERROR, lines[end]) || lines[end].starts_with("  logged: ")))
        {
            break;
        }
        if !lines[end].ends_with(" )") {
            continue;
        }
        tries += 1;
        let text = lines[at..=end].join("\n");
        let Some(text) = text.get(skipped..text.len() - 2) else { continue };
        let values = split_at(text, if equals { ", " } else { " == " }, |_| true);
        // The ` )` may be one of a value of several lines, unless the brackets before it are paired.
        if is_balanced(text) {
            first = values;
            break;
        }
        first = first.or(values);
    }
    sides(first?)
}

/// The values of the first failed equality in a GoogleTest or doctest test's output.
pub fn comparison(lines: &[&str]) -> Option<Comparison> {
    lines.iter().enumerate().find_map(|(at, line)| {
        if is(&GTEST_EQUALITY, line) {
            gtest(lines, at)
        } else if is(&DOCTEST_VALUES, line) {
            doctest(lines, at)
        } else {
            None
        }
    })
}
