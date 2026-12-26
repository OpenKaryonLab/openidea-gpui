//! Expected and actual values of an assertion failure, reported by the runner or read from what the test printed, for
//! the test tree's Show Diff.

mod cpp;
mod js;
mod python;

use crate::testtree::Node;
use fancy_regex::{Captures, Regex};
use std::sync::LazyLock;

pub(crate) use cpp::catch2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub expected: String,
    pub actual: String,
    /// The sides' names when the framework doesn't say which one is expected (Rust's `left` and `right`, C++).
    pub labels: Option<(&'static str, &'static str)>,
}

impl Comparison {
    pub fn new(expected: impl Into<String>, actual: impl Into<String>) -> Self {
        Self { expected: expected.into(), actual: actual.into(), labels: None }
    }

    fn labelled(self, first: &'static str, second: &'static str) -> Self {
        Self { labels: Some((first, second)), ..self }
    }
}

/// The values the runner reported with the failure, else the ones its output shows.
pub fn of(node: &Node) -> Option<Comparison> {
    node.comparison.clone().or_else(|| printed(&node.output))
}

/// The values the lines a failed test printed show.
pub fn printed(output: &[String]) -> Option<Comparison> {
    let lines: Vec<&str> = output.iter().map(String::as_str).collect();
    cpp::comparison(&lines).or_else(|| parse(&lines))
}

type Pattern = LazyLock<Regex>;

/// A pattern of this module: all of them are constants.
const fn pattern(make: fn() -> Regex) -> Pattern {
    LazyLock::new(make)
}

fn re(text: &str) -> Regex {
    Regex::new(text).unwrap()
}

fn is(pattern: &Regex, text: &str) -> bool {
    pattern.is_match(text).unwrap_or(false)
}

fn captures<'t>(pattern: &Regex, text: &'t str) -> Option<Captures<'t>> {
    pattern.captures(text).ok().flatten()
}

/// The value `text` starts with, without the bracket closing it: `List<A>>` → `List<A>`. The frameworks end the message
/// with that bracket, so it is the first one that ends a line and leaves the value's own brackets paired. A value with an
/// unpaired one (`x < y`) ends with the line of the first closing bracket. Stack frames and the next failure come after
/// the value, unless it holds such a line itself.
fn until_closing(text: &str, open: char, close: char) -> Option<&str> {
    static AFTER: Pattern = pattern(|| re(r"(?i)\n(?:\s*at [^\s(]+\(|.*\bexpected:? ?[<\[])"));
    static ENDS_LINE: Pattern = pattern(|| re(r"^\.?\s*(?:\n|$)"));
    static BRACKET: Pattern = pattern(|| re(r"-->|[-=]>|[<>\[\]]"));
    let after = AFTER.find(text).ok().flatten().map(|m| m.start());
    let output = match after {
        Some(at) if text[..at].contains(close) => &text[..at],
        _ => text,
    };
    let ends_line = |at: usize| is(&ENDS_LINE, &output[at + 1..]);
    let mut depth = 0i32;
    // `->` and `=>` in a value pair with nothing, `-->` pairs with `<!--`.
    for m in BRACKET.find_iter(output).flatten() {
        let at = m.end() - 1;
        if output[at..].starts_with(open) {
            depth += 1;
        } else if output[at..].starts_with(close) {
            if depth == 0 && ends_line(at) {
                return Some(&output[..at]);
            }
            if m.as_str().len() != 2 {
                depth -= 1;
                if depth < 0 {
                    break;
                }
            }
        }
    }
    let first = output.find(close)?;
    let line_end = output[first..].find('\n').map_or(output.len(), |n| first + n);
    let last = output[..line_end].rfind(close)?;
    Some(&output[..if ends_line(last) && !output[first..last].contains(open) { last } else { first }])
}

/// The two sides of the unified diff Minitest prints in place of long or multi-line values. It has only the changed
/// lines and those around them: the `@@` line before each further part stays on both sides.
fn minitest_diff(lines: &[&str]) -> Option<Comparison> {
    static HUNK: Pattern = pattern(|| re(r"^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@"));
    let mut at = lines.windows(2).position(|w| w == ["--- expected", "+++ actual"])? + 2;
    let (mut expected, mut actual) = (Vec::new(), Vec::new());
    while let Some(hunk) = lines.get(at).and_then(|l| captures(&HUNK, l)) {
        if !expected.is_empty() || !actual.is_empty() {
            expected.push(lines[at]);
            actual.push(lines[at]);
        }
        at += 1;
        let count = |n| hunk.get(n).map_or(Some(1), |m| m.as_str().parse::<usize>().ok());
        let (mut left, mut right) = (count(1)?, count(2)?);
        while left > 0 || right > 0 {
            let line = *lines.get(at)?;
            at += 1;
            // Anything else stands for lines left out of a long output.
            let mark = line.chars().next().filter(|c| matches!(c, ' ' | '+' | '-'))?;
            if mark != '+' && left > 0 {
                left -= 1;
                expected.push(&line[1..]);
            }
            if mark != '-' && right > 0 {
                right -= 1;
                actual.push(&line[1..]);
            }
        }
    }
    let some = !expected.is_empty() || !actual.is_empty();
    some.then(|| Comparison::new(expected.join("\n"), actual.join("\n")))
}

static ACTUAL_LINE: Pattern = pattern(|| re(r"^\s*(Actual|But was):\s+(\S.*)$"));

/// xUnit and Minitest: `Expected: x`, then `Actual: y`; NUnit and MSTest's strings: `But was:  y`. Skips what isn't a
/// value: a condition (`Not 1`, `greater than 5`), or an object printed on several lines.
fn labelled_pair(lines: &[&str]) -> Option<Comparison> {
    static EXPECTED_LINE: Pattern = pattern(|| re(r"^\s*Expected:\s+(\S.*)$"));
    static CONDITION: Pattern = pattern(|| re(r"^(?!null$)[a-z]|^String "));
    static OPEN: Pattern = pattern(|| re(r"^<[^>]*$"));
    lines.windows(2).find_map(|pair| {
        let actual = captures(&ACTUAL_LINE, pair[1])?;
        let expected = captures(&EXPECTED_LINE, pair[0])?;
        let condition =
            if &actual[1] == "Actual" { expected[1].starts_with("Not ") } else { is(&CONDITION, &expected[1]) };
        (!condition && !is(&OPEN, &actual[2])).then(|| Comparison::new(&expected[1], &actual[2]))
    })
}

fn parse(lines: &[&str]) -> Option<Comparison> {
    static JUNIT: Pattern = pattern(|| re(r"expected:\s*(<[\s\S]*?>|\S[^\n]*?)\s*but was:\s*(<?)"));
    static TESTNG: Pattern = pattern(|| re(r"expected \[([\s\S]*?)\] but found \["));
    static MSTEST: Pattern = pattern(|| re(r"Expected:<([\s\S]*?)>\. Actual:<"));
    static KOTLIN: Pattern = pattern(|| re(r"Expected <([\s\S]*?)>, actual <"));
    static LEFT: Pattern = pattern(|| re(r"^\s*left:\s"));
    static RIGHT: Pattern = pattern(|| re(r"^\s*right:\s"));
    static EXPECTED: Pattern = pattern(|| re(r"^\s*Expected:\s"));
    static RECEIVED: Pattern = pattern(|| re(r"^\s*Received:\s"));
    static TESTIFY: Pattern = pattern(|| re(r"^\s*(?:Error:\s+Not equal:\s*)?expected:\s"));
    static TESTIFY_ACTUAL: Pattern = pattern(|| re(r"^\s*actual\s*:\s"));
    static PYTEST: Pattern = pattern(|| re(r"(?m)^(?:E\s+)?(?:AssertionError:\s*)?assert\s+(.+?)\s+==\s+(.+)$"));

    // First, as the values it prints may hold lines the others look for; so may those of the next.
    if let Some(found) = python::comparison(lines).or_else(|| minitest_diff(lines)) {
        return Some(found);
    }
    if let Some(found) = js::comparison(lines) {
        return found;
    }
    let text = lines.join("\n");
    // The brackets frameworks wrap values in (`<1>`; `"a"` stays as written).
    let unwrap = |s: &str| {
        let s = s.trim();
        s.strip_prefix('<').and_then(|s| s.strip_suffix('>')).unwrap_or(s).to_owned()
    };
    // JUnit, opentest4j, AssertJ, Hamcrest: `expected: <x> but was: <y>`.
    if let Some(m) = captures(&JUNIT, &text) {
        let rest = &text[m.get(0)?.end()..];
        let bracket = &m[2];
        let actual = if bracket.is_empty() { None } else { until_closing(rest, '<', '>') };
        let line = || unwrap(&format!("{bracket}{}", rest.lines().next().unwrap_or_default()));
        return Some(Comparison::new(unwrap(&m[1]), actual.map_or_else(line, str::to_owned)));
    }
    // TestNG `Assert.assertEquals`: `expected [x] but found [y]`.
    if let Some(m) = captures(&TESTNG, &text)
        && let Some(actual) = until_closing(&text[m.get(0)?.end()..], '[', ']')
    {
        return Some(Comparison::new(&m[1], actual));
    }
    // MSTest: `Assert.AreEqual failed. Expected:<x>. Actual:<y>.`, then the source of both or a message.
    if let Some(m) = captures(&MSTEST, &text) {
        let rest = &text[m.get(0)?.end()..];
        let end = rest.find(">. 'expected' expression: ").map(|end| &rest[..end]);
        if let Some(actual) = end.or_else(|| until_closing(rest, '<', '>')) {
            return Some(Comparison::new(&m[1], actual));
        }
    }
    // kotlin.test: `Expected <x>, actual <y>.`
    if let Some(m) = captures(&KOTLIN, &text)
        && let Some(actual) = until_closing(&text[m.get(0)?.end()..], '<', '>')
    {
        return Some(Comparison::new(&m[1], actual));
    }
    let after = |line: &str| line.split_once(':').map_or("", |(_, value)| value.trim_start()).to_owned();
    // Rust's `assert_eq!`: `  left: x`, ` right: y` (the macro doesn't say which one is expected).
    if let Some(left) = lines.iter().position(|l| is(&LEFT, l))
        && let Some(right) = lines.get(left + 1).filter(|l| is(&RIGHT, l))
    {
        return Some(Comparison::new(after(lines[left]), after(right)).labelled("Left", "Right"));
    }
    // Jest, Vitest: `Expected: x`, then `Received: y`.
    let next_is_actual = |i: usize| lines.get(i + 1).is_some_and(|l| is(&ACTUAL_LINE, l));
    if let Some(at) = (0..lines.len()).find(|&i| is(&EXPECTED, lines[i]) && !next_is_actual(i))
        && let Some(received) = lines[at + 1..].iter().find(|l| is(&RECEIVED, l))
    {
        return Some(Comparison::new(after(lines[at]), after(received)));
    }
    // Go's testify: `expected: x`, then `actual  : y`.
    if let Some(at) = lines.iter().position(|l| is(&TESTIFY, l))
        && let Some(actual) = lines[at + 1..].iter().find(|l| is(&TESTIFY_ACTUAL, l))
    {
        let expected = lines[at].split_once("expected:").map_or("", |(_, value)| value.trim_start());
        return Some(Comparison::new(expected, after(actual)));
    }
    // Python's doctest: `Expected:` and `Got:` blocks, each line indented four spaces.
    if let Some(want) = lines.iter().position(|l| *l == "Expected:")
        && let Some(got) = lines[want + 1..].iter().position(|l| *l == "Got:").map(|n| want + 1 + n)
    {
        let block =
            |lines: &[&str]| lines.iter().map(|l| l.strip_prefix("    ").unwrap_or(l)).collect::<Vec<_>>().join("\n");
        let end = lines[got + 1..].iter().position(|l| !l.starts_with("    ")).map_or(lines.len(), |n| got + 1 + n);
        return Some(Comparison::new(block(&lines[want + 1..got]), block(&lines[got + 1..end])));
    }
    // pytest: `assert actual == expected`.
    if let Some(m) = captures(&PYTEST, &text) {
        let (actual, expected) = (m[1].trim(), m[2].trim());
        // Long values are shortened there and may read the same; the diff below has them in full.
        return python::pytest_diff(lines, actual, expected)
            .or_else(|| (actual != expected).then(|| Comparison::new(expected, actual)));
    }
    labelled_pair(lines)
}

#[cfg(test)]
mod tests;
