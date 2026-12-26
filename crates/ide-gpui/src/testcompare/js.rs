//! The two sides of the diff Jest, Vitest and Playwright print for values that take several lines, where
//! `Expected: x` / `Received: y` lines would not do.

use super::{Comparison, Pattern, captures, is, pattern, re};
use fancy_regex::Regex;

/// `- Expected  - 2` over `+ Received  + 1`; the counts of changed lines are Jest's and Playwright's. Some matchers say
/// what they compare: `- Expected message  - 1`.
static EXPECTED: Pattern = pattern(|| re(r"^(\s*)- (?:Expected|Snapshot|Expected \w+(?=\s+- \d))(?:\s+- (\d+))?\s*$"));
static RECEIVED: Pattern = pattern(|| re(r"^\s*\+ (?:Received|Received \w+(?=\s+\+ \d))(?:\s+\+ (\d+))?\s*$"));
/// Values on one line each: `Expected: 1`, `Expected substring: "a"`, then `Received…: …`.
static EXPECTED_LINE: Pattern = pattern(|| re(r"^\s*(?:Expected|Snapshot)(?: \w+)?:\s"));
static RECEIVED_LINE: Pattern = pattern(|| re(r"^\s*Received(?: \w+)?:\s"));
/// `@@ -47,11 +47,12 @@`: the next lines are 11 of the expected value and 12 of the received one. A long diff has only
/// such parts; the line before each further one stays on both sides.
static HUNK: Pattern = pattern(|| re(r"^@@ -\d+,(\d+) \+\d+,(\d+) @@$"));
/// The source excerpt after a diff, with a caret line under the failing one: `> 2 | expect(…)`, Vitest's `2| expect(…)`.
static EXCERPT: Pattern = pattern(|| re(r"^\s+(?:>\s*)?\d*\s*\|"));
static VITEST_EXCERPT: Pattern = pattern(|| re(r"^\s+(?:\d+|\s)\|"));
static CARET: Pattern = pattern(|| re(r"^\s+\|\s*\^"));
static STACK: Pattern = pattern(|| re(r"^ +at .*[:(]"));
/// What Vitest prints after a value: the stack, the error's other properties, its cause, the next error.
static VITEST_AFTER: Pattern = pattern(|| re(r"^(?: ❯ |⎯|Serialized Error: |Caused by: |\w*Error: )"));
/// Stands for the rest of a long output, or of a long diff in Vitest.
static OMITTED: Pattern = pattern(|| re(r"^(?:… .+ …|\.\.\. Diff result is truncated)$"));
/// Jest's mark for an empty first or last line.
const EMPTY_LINE: &str = "↵";

/// The first failure's values, if it printed them as a diff: `Some(None)` when a part of the diff is missing, `None`
/// when there is no diff or an earlier failure printed its values another way.
pub fn comparison(lines: &[&str]) -> Option<Option<Comparison>> {
    for (at, line) in lines.iter().enumerate() {
        let next = lines.get(at + 1).copied().unwrap_or_default();
        if is(&EXPECTED_LINE, line) && is(&RECEIVED_LINE, next) {
            return None;
        }
        if *line == "- Expected:" && lines[at..].contains(&"+ Received:") {
            return Some(whole_values(lines, at));
        }
        let gap = lines.get(at + 2).is_none_or(|l| l.trim().is_empty());
        if gap && is(&EXPECTED, line) && is(&RECEIVED, next) {
            return Some(diff_sides(lines, at));
        }
    }
    None
}

/// Vitest, when the values have no line in common: `- Expected:` and `+ Received:`, each over its value.
fn whole_values(lines: &[&str], at: usize) -> Option<Comparison> {
    let received = at + lines[at..].iter().position(|l| *l == "+ Received:")?;
    let mut end = received + 1;
    while end < lines.len() && !is(&VITEST_AFTER, lines[end]) && !excerpt_at(lines, end, &VITEST_EXCERPT) {
        end += 1;
    }
    if lines[at..end].iter().any(|l| is(&OMITTED, l)) {
        return None;
    }
    let joined = |lines: &[&str]| lines.join("\n").trim_end_matches('\n').to_owned();
    Some(Comparison::new(joined(&lines[at + 1..received]), joined(&lines[received + 1..end])))
}

fn diff_sides(lines: &[&str], at: usize) -> Option<Comparison> {
    let heads = (captures(&EXPECTED, lines[at])?, captures(&RECEIVED, lines[at + 1])?);
    let indent = heads.0.get(1).map_or("", |m| m.as_str());
    let count = |m: Option<fancy_regex::Match>| m.and_then(|m| m.as_str().parse::<usize>().ok());
    let (minus, plus) = (count(heads.0.get(2)), count(heads.1.get(1)));
    // Vitest prints neither the counts nor an indent.
    let excerpt = if !indent.is_empty() || minus.is_some() { &EXCERPT } else { &VITEST_EXCERPT };
    let (mut expected, mut actual): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
    let (mut removed, mut added) = (0, 0);
    // How long the sides are at the end of the part under the last `@@` line.
    let mut part: Option<(usize, usize)> = None;
    for i in at + 3..lines.len() {
        let line = lines[i];
        let text = line.strip_prefix(indent).or_else(|| line.trim().is_empty().then_some(""));
        let complete = removed + added > 0 && removed >= minus.unwrap_or(0) && added >= plus.unwrap_or(0);
        let in_part = part.is_some_and(|(e, a)| expected.len() < e || actual.len() < a);
        if !in_part && let Some(hunk) = text.and_then(|t| captures(&HUNK, t)) {
            if part.is_some() {
                let head = &text.unwrap_or_default()[..hunk[0].len()];
                expected.push(head);
                actual.push(head);
            }
            let count = |n: usize| hunk[n].parse::<usize>().ok();
            part = Some((expected.len().checked_add(count(1)?)?, actual.len().checked_add(count(2)?)?));
            continue;
        }
        if is(&OMITTED, line) {
            return None;
        }
        let Some(text) = text.filter(|_| part.is_none() || in_part) else { break };
        // All the changes are read: the stack may follow at once, as in `error.stack`.
        if minus.is_some() && !in_part && complete && stack_at(lines, i) {
            break;
        }
        // An empty line is an unchanged one, or the end of the diff. Only an indented diff has stack lines like its own.
        let stack = !indent.is_empty() && lines.get(i + 1).is_some_and(|l| is(&STACK, l));
        if text.trim().is_empty() && !in_part && complete && (excerpt_at(lines, i + 1, excerpt) || stack) {
            break;
        }
        let mark = match text.as_bytes() {
            _ if text.trim().is_empty() => b' ',
            [b' ', b' ', ..] => b' ',
            [mark @ (b'-' | b'+')] | [mark @ (b'-' | b'+'), b' ', ..] => *mark,
            _ => break,
        };
        let value = text.get(2..).filter(|v| *v != EMPTY_LINE).unwrap_or_default();
        if mark != b'+' {
            expected.push(value);
        }
        if mark != b'-' {
            actual.push(value);
        }
        removed += usize::from(mark == b'-');
        added += usize::from(mark == b'+');
    }
    // Cut off: the end of the output is missing.
    let complete = removed + added > 0 && removed >= minus.unwrap_or(0) && added >= plus.unwrap_or(0);
    if !complete || part.is_some_and(|(e, a)| expected.len() < e || actual.len() < a) {
        return None;
    }
    // The empty lines both sides end with separate the diff from what follows.
    while expected.last() == Some(&"") && actual.last() == Some(&"") {
        expected.pop();
        actual.pop();
    }
    Some(Comparison::new(expected.join("\n"), actual.join("\n")))
}

fn excerpt_at(lines: &[&str], from: usize, excerpt: &Regex) -> bool {
    let after = lines.get(from..).unwrap_or_default();
    if after.first().is_some_and(|l| is(&CARET, l)) {
        return false;
    }
    after.iter().take_while(|l| is(excerpt, l)).any(|l| is(&CARET, l))
}

/// Whether only stack lines go on from here, up to an empty line.
fn stack_at(lines: &[&str], from: usize) -> bool {
    let stack = lines[from..].iter().take_while(|l| is(&STACK, l)).count();
    stack > 0 && lines.get(from + stack).is_none_or(|l| l.trim().is_empty())
}
