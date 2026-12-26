//! The two values of a failed Python `assertEqual`, as unittest prints them (under its own runner, Django's or pytest):
//! `AssertionError: 1 != 2`, with long values shortened there and written out in a diff below.

use super::{Comparison, Pattern, captures, is, pattern, re};

/// pytest puts `E` and the statement's indentation before each line.
static MESSAGE: Pattern = pattern(|| re(r"^((?:E +)?)AssertionError: ([A-Za-z0-9_]+ differ: )?(.* != .*)$"));
/// Starts a traceback, or comes between those of chained exceptions; the last one failed the test.
static TRACEBACK: Pattern = pattern(|| {
    re(
        r"^(?:Traceback \(most recent call last\):|During handling of the above exception, another|The above exception was the direct cause)",
    )
});
/// The heading pytest puts over what the test printed or logged, after its failure.
static CAPTURED: Pattern = pattern(|| re(r"^-+ Captured \w+ \w+ -+$"));
static SHORTENED: Pattern = pattern(|| re(r"\[(\d+) chars\]"));
/// What a value's repr begins with, unlike a sentence with ` != ` in it.
static REPR: Pattern =
    pattern(|| re(r#"^(?:['"(\[{<\d-]|[\p{L}_][\p{L}\p{N}_.]*['"(\[]|(?:\p{Lu}[\p{L}\p{N}_.]*|nan|inf)$)"#));
/// After the values of `assertAlmostEqual`.
static TOLERANCE: Pattern = pattern(|| re(r" within .+ (?:places|delta) \(.* difference\)$"));
static TOKEN: Pattern = pattern(|| {
    re(
        r#"b?'[^'\\]*(?:\\.[^'\\]*)*'|b?"[^"\\]*(?:\\.[^"\\]*)*"|[\p{L}_][\p{L}\p{N}_]*(?:'\p{L}+)*| != | : |['"(\[{)\]}]"#,
    )
});
static WORD: Pattern = pattern(|| re(r"^[A-Za-z0-9_.+-]+(?= : )"));
static ESCAPE: Pattern = pattern(|| re(r"\\(?:x([\da-f]{2})|u([\da-f]{4})|U([\da-f]{8})|(.))"));
static QUOTED: Pattern = pattern(|| re(r#"[\\'"\p{C}\p{Z}]"#));
static DIFF_START: Pattern = pattern(|| re(r"^(?:[-+ ] |Diff is \d)"));

fn shortened(text: &str) -> bool {
    is(&SHORTENED, text)
}

fn closing(open: Option<char>) -> Option<char> {
    match open? {
        '[' => Some(']'),
        '(' => Some(')'),
        '{' => Some('}'),
        _ => None,
    }
}

/// The second value without the ` : message` after it, where shortening leaves no quotes and brackets to go by.
fn without_message(second: &str) -> &str {
    if let Ok(Some(word)) = WORD.find(second) {
        return word.as_str();
    }
    let first = second.chars().next();
    let close = closing(first).or(first.filter(|c| matches!(c, '\'' | '"'))).unwrap_or(')');
    second.find(&format!("{close} : ")).map_or(second, |at| &second[..=at])
}

struct Split<'a> {
    values: (&'a str, &'a str),
    /// Whether the second value surely ends there.
    ended: bool,
}

/// The values in `a != b : message`; `None` when it isn't clear where the first ends.
fn split_values(text: &str) -> Option<Split<'_>> {
    let short = shortened(text);
    let first = text.chars().next();
    if short && let (Some(open), Some(close)) = (first, closing(first)) {
        let between = format!("{close} != {open}");
        if let Some(at) = text.find(&between).map(|at| at + 1) {
            // Shortened lists, tuples or dicts may have lost a quote or a bracket.
            if text[at..].contains(&between) {
                return None;
            }
            return Some(Split { values: (&text[..at], without_message(&text[at + 4..])), ended: false });
        }
    }
    let mut at = None;
    let mut end = text.len();
    let mut depth = 0;
    for m in TOKEN.find_iter(text).flatten() {
        match m.as_str() {
            "[" | "(" | "{" => depth += 1,
            "]" | ")" | "}" => depth -= 1,
            "'" | "\"" => break,
            _ if depth != 0 => {}
            " != " if at.is_some() => {
                at = None;
                break;
            }
            " != " => at = Some(m.start()),
            " : " => {
                // `<Book: Dune : Messiah>` goes on after a ` : `.
                if let Some(at) = at
                    && (!text[at + 4..].starts_with('<') || text[..m.start()].ends_with('>'))
                {
                    end = m.start();
                    break;
                }
            }
            _ => {}
        }
    }
    let at = match at {
        Some(at) => at,
        None => {
            // So may one of them next to another value.
            let at = text.find(" != ")?;
            if !short || text[at + 1..].contains(" != ") {
                return None;
            }
            end = at + 4 + without_message(&text[at + 4..]).len();
            at
        }
    };
    let second = &text[at + 4..end];
    let value = TOLERANCE.find(second).ok().flatten().map_or(second, |m| &second[..m.start()]);
    let values = (&text[..at], value);
    (is(&REPR, values.0) && is(&REPR, values.1))
        .then_some(Split { values, ended: end < text.len() || value.len() != second.len() })
}

fn is_string(repr: &str) -> bool {
    repr.len() > 1 && ['\'', '"'].iter().any(|q| repr.starts_with(*q) && repr.ends_with(*q)) && !repr.contains('\n')
}

fn unquote(repr: &str) -> String {
    let code = |m: &fancy_regex::Captures| {
        let hex = m.get(1).or(m.get(2)).or(m.get(3))?;
        char::from_u32(u32::from_str_radix(hex.as_str(), 16).ok()?)
    };
    let text = ESCAPE.replace_all(&repr[1..repr.len() - 1], |m: &fancy_regex::Captures| match m.get(4) {
        Some(c) => match c.as_str() {
            "n" => "\n".to_owned(),
            "r" => "\r".to_owned(),
            "t" => "\t".to_owned(),
            c => c.to_owned(),
        },
        None => code(m).unwrap_or('\u{fffd}').to_string(),
    });
    text.into_owned()
}

/// Python's `repr` of a string.
fn quote(text: &str) -> String {
    let mark = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let body = QUOTED.replace_all(text, |m: &fancy_regex::Captures| {
        let c = m[0].chars().next().unwrap_or_default();
        match c {
            ' ' => " ".to_owned(),
            '\n' => "\\n".to_owned(),
            '\r' => "\\r".to_owned(),
            '\t' => "\\t".to_owned(),
            '\\' => "\\\\".to_owned(),
            c if c == mark => format!("\\{c}"),
            '\'' | '"' => c.to_string(),
            c => match c as u32 {
                code @ ..=0xff => format!("\\x{code:02x}"),
                code @ ..=0xffff => format!("\\u{code:04x}"),
                code => format!("\\U{code:08x}"),
            },
        }
    });
    format!("{mark}{body}{mark}")
}

/// `text` read from a diff, when it is the string shown shortened as `shown`; the diff doesn't show whether its last line
/// ends with a line break. It isn't when the output lost some of its characters (`\r`, colours, lines left out), or when
/// Python before 3.12 put the last two lines of the diff on one (`- b+ c`).
fn string_of(text: &str, shown: &str) -> Option<String> {
    // The parts shown, with the number of characters left out between them. Python counts code points.
    let (mut length, mut from, mut start) = (0usize, 0, None);
    for m in SHORTENED.captures_iter(shown).flatten() {
        let whole = m.get(0)?;
        let part = &shown[from..whole.start()];
        start.get_or_insert(part);
        length = length.checked_add(part.chars().count())?.checked_add(m[1].parse().ok()?)?;
        from = whole.end();
    }
    let end = &shown[from..];
    let start = start.unwrap_or(end);
    length = length.checked_add(end.chars().count())?;
    [text.to_owned(), format!("{text}\n")].into_iter().find(|t| {
        let repr = quote(t);
        repr.starts_with(start) && repr.ends_with(end) && repr.chars().count() == length
    })
}

/// The list, tuple or dict `text` starts with, up to its closing bracket; `None` when that one is missing.
fn container_of(text: &str) -> Option<&str> {
    closing(text.chars().next())?;
    let mut open = Vec::new();
    for m in TOKEN.find_iter(text).flatten() {
        match m.as_str() {
            token @ ("[" | "(" | "{") => open.push(closing(token.chars().next())?),
            token @ ("]" | ")" | "}") => {
                // A repr of its own may have an unpaired one.
                if open.pop()? != token.chars().next()? {
                    return None;
                }
                if open.is_empty() {
                    return Some(&text[..m.end()]);
                }
            }
            "'" | "\"" => return None,
            _ => {}
        }
    }
    None
}

/// Both sides of the `difflib.ndiff` that `lines` start with.
fn diff_sides(lines: &[&str]) -> (String, String) {
    let (mut first, mut second) = (Vec::new(), Vec::new());
    let mut hint = false;
    for line in lines {
        // The `?` lines point at the changes; in a diff of containers an empty line follows each.
        if hint && line.is_empty() {
            hint = false;
            continue;
        }
        let Some(mark) = line.get(..2).filter(|m| matches!(*m, "  " | "- " | "+ " | "? ")) else { break };
        hint = mark == "? ";
        if matches!(mark, "  " | "- ") {
            first.push(&line[2..]);
        }
        if matches!(mark, "  " | "+ ") {
            second.push(&line[2..]);
        }
    }
    (first.join("\n"), second.join("\n"))
}

/// The values of a failed `assert actual == expected` that pytest shortened with `...`, read from the diff it prints
/// below: `-` marks the expected side. `None` when nothing was shortened, or the diff isn't the one of these values.
pub fn pytest_diff(lines: &[&str], actual: &str, expected: &str) -> Option<Comparison> {
    static ASSERT: Pattern = pattern(|| re(r"^(E\s+)(?:AssertionError:\s*)?assert\s"));
    if !actual.contains("...") && !expected.contains("...") {
        return None;
    }
    let (at, prefix) = lines.iter().enumerate().find_map(|(i, l)| Some((i, captures(&ASSERT, l)?[1].len() + 2)))?;
    let rest: Vec<&str> = lines[at + 1..]
        .iter()
        .take_while(|l| l.starts_with('E'))
        .map(|l| l.get(prefix..).unwrap_or_default())
        .collect();
    // Containers have a summary of the first difference before their diff.
    let start = match rest.iter().position(|l| *l == "Full diff:") {
        Some(at) => at + 1,
        None => rest.iter().position(|l| !l.is_empty())?,
    };
    let (minus, plus) = diff_sides(&rest[start..]);
    if is_string(actual) && is_string(expected) {
        let whole = |text: String, shown: &str| {
            let (start, end) = shown.split_once("...").unwrap_or((shown, shown));
            [text.clone(), format!("{text}\n")].into_iter().find(|t| {
                let repr = quote(t);
                repr.starts_with(start) && repr.ends_with(end)
            })
        };
        return Some(Comparison::new(whole(minus, expected)?, whole(plus, actual)?));
    }
    let (expected, actual) = (container_of(&minus)?, container_of(&plus)?);
    (expected != actual).then(|| Comparison::new(expected, actual))
}

pub fn comparison(output: &[&str]) -> Option<Comparison> {
    let captured = output.iter().position(|l| is(&CAPTURED, l)).unwrap_or(output.len());
    let lines = &output[..captured];
    let pytest = lines.iter().any(|l| l.starts_with("E   "));
    let is_message = |l: &str| is(&MESSAGE, l) && (!pytest || l.starts_with('E'));
    let at = lines.iter().rposition(|l| is(&TRACEBACK, l) || is_message(l))?;
    let found = captures(&MESSAGE, lines[at])?;
    let (prefix, message) = (found[1].len(), found.get(3)?.as_str());
    let mut end = lines.len();
    if prefix > 0 {
        end = at + 1 + lines[at + 1..].iter().take_while(|l| l.starts_with('E')).count();
    }
    let rest: Vec<&str> = lines[at + 1..end].iter().map(|l| l.get(prefix..).unwrap_or_default()).collect();
    // The message of a plain `assert`: pytest prints the values after it.
    if prefix > 0 && rest.iter().any(|l| l.starts_with("assert ")) {
        return None;
    }
    let sides = |a: &str, b: &str| Some(Comparison::new(a, b).labelled("First", "Second"));
    let split = split_values(message);
    let strings = split.as_ref().is_some_and(|s| is_string(s.values.0) && is_string(s.values.1));
    let same = |s: &Split| s.values.0.chars().next() == s.values.1.chars().next();
    let containers = closing(message.chars().next()).is_some() && split.as_ref().is_none_or(same);
    // A repr of several lines: only strings and containers are followed by a diff.
    let goes_on = rest.first().is_some_and(|l| !l.is_empty());
    if split.as_ref().is_some_and(|s| !s.ended) && !strings && !containers && goes_on {
        return None;
    }
    let shown = split.as_ref().map(|s| s.values);
    if !shortened(message) {
        let (a, b) = shown?;
        if strings {
            let (first, second) = (unquote(a), unquote(b));
            if first.contains('\n') || second.contains('\n') {
                return sides(&first, &second);
            }
        }
        return sides(a, b);
    }
    if strings {
        let (a, b) = shown?;
        let (first, second) = diff_sides(&rest);
        return match (string_of(&first, a), string_of(&second, b)) {
            (Some(first), Some(second)) => sides(&first, &second),
            _ => sides(a, b),
        };
    }
    if containers {
        // Lists and tuples: the first element that differs comes before the diff, or before the note that it is too long.
        let start = match found.get(2) {
            Some(_) => (1..rest.len()).find(|&i| rest[i - 1].is_empty() && is(&DIFF_START, rest[i])),
            None => Some(0),
        };
        let (first, second) = diff_sides(start.map_or(&[], |start| &rest[start..]));
        if let (Some(first), Some(second)) = (container_of(&first), container_of(&second))
            && first != second
        {
            return sides(first, second);
        }
    }
    let (a, b) = shown?;
    sides(a, b)
}
