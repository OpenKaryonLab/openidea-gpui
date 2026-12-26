//! Python step definitions: behave's `@given('…')` decorators (with its `parse`, `cfparse` and `re` step matchers, switched
//! by `use_step_matcher`) and pytest-bdd's (plain strings matched exactly, `parsers.parse` / `cfparse` / `re`).

use super::steps::{Definition, Insertion, Snippet, escape, line_of};
use fancy_regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framework {
    Behave,
    PytestBdd,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Matcher {
    Parse,
    Re,
    Text,
}

fn re(source: &str) -> regex::Regex {
    regex::Regex::new(source).unwrap()
}

/// pytest-bdd when the file imports it, behave otherwise.
pub fn framework(text: &str) -> Framework {
    static IMPORT: LazyLock<regex::Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*(?:from|import)[ \t]+pytest_bdd\b"));
    if IMPORT.is_match(text) { Framework::PytestBdd } else { Framework::Behave }
}

/// The step definitions of a Python file.
pub fn definitions(text: &str) -> Vec<Definition> {
    // A decorator starts its line, so a commented one is not read.
    static DECORATOR: LazyLock<regex::Regex> =
        LazyLock::new(|| re(r"(?m)^[ \t]*@(?:given|when|then|step|Given|When|Then|Step)\s*\(\s*"));
    static SWITCH: LazyLock<regex::Regex> =
        LazyLock::new(|| re(r#"(?m)^[^#\n]*\b(?:use_step_matcher|step_matcher)\s*\(\s*["'](\w+)["']\s*\)"#));
    static PARSER: LazyLock<regex::Regex> = LazyLock::new(|| re(r"^(?:parsers\.)?(parse|cfparse|re|string)\s*\(\s*"));
    let framework = framework(text);
    // behave's matcher in effect from each `use_step_matcher(…)` call on.
    let switches: Vec<(usize, Matcher)> = SWITCH
        .captures_iter(text)
        .map(|c| (c.get(0).unwrap().start(), if &c[1] == "re" { Matcher::Re } else { Matcher::Parse }))
        .collect();
    let mut out = Vec::new();
    for m in DECORATOR.find_iter(text) {
        let mut at = m.end();
        let mut matcher = match framework {
            Framework::PytestBdd => Matcher::Text,
            Framework::Behave => switches
                .iter()
                .rev()
                .find(|(from, _)| *from < m.start())
                .map_or(Matcher::Parse, |(_, matcher)| *matcher),
        };
        if let Some(parser) = PARSER.captures(&text[at..]) {
            matcher = match &parser[1] {
                "re" => Matcher::Re,
                "string" => Matcher::Text,
                _ => Matcher::Parse,
            };
            at += parser[0].len();
        }
        let Some((source, to)) = string(text, at) else { continue };
        if let Some(pattern) = pattern(&source, matcher) {
            out.push(Definition {
                from: at,
                to,
                #[cfg(test)]
                source,
                pattern,
            });
        }
    }
    out
}

/// The string literal at `at` (an `r`/`u`/`b` prefix and triple quotes included) and where it ends; no f-strings.
fn string(text: &str, at: usize) -> Option<(String, usize)> {
    let rest = &text[at..];
    let prefix = rest.bytes().take(2).take_while(|b| b"rRuUbB".contains(b)).count();
    let raw = rest[..prefix].contains(['r', 'R']);
    let body = &rest[prefix..];
    let quote = body.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let triple = quote.to_string().repeat(3);
    let close = if body.starts_with(&triple) { triple.as_str() } else { &triple[..1] };
    let mut value = String::new();
    let mut i = close.len();
    while let Some(c) = body[i..].chars().next() {
        if body[i..].starts_with(close) {
            return Some((value, at + prefix + i + close.len()));
        }
        i += c.len_utf8();
        if c == '\n' && close.len() == 1 {
            return None;
        }
        if c != '\\' {
            value.push(c);
            continue;
        }
        let Some(next) = body[i..].chars().next() else { break };
        i += next.len_utf8();
        // Raw strings keep the backslash; others resolve the escapes a pattern can contain.
        match next {
            '\\' | '\'' | '"' if !raw => value.push(next),
            'n' if !raw => value.push('\n'),
            _ => value.extend(['\\', next]),
        }
    }
    None
}

fn pattern(value: &str, matcher: Matcher) -> Option<Regex> {
    match matcher {
        Matcher::Text => Regex::new(&format!("^{}$", escape(value))).ok(),
        Matcher::Parse => parse_format(value),
        // Steps match the whole text.
        Matcher::Re => Regex::new(&format!("^(?:{value})$")).ok(),
    }
}

const NUMBER: &str = r"[-+]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][-+]?\d+)?";

/// A `parse` format (`there are {count:d} cucumbers`) as an anchored, case-insensitive regular expression, as `parse`
/// matches. `{{` and `}}` are literal braces; dates, registered types and cfparse's cardinality (`{names:w+}`) match any
/// text. `None` when a field is not closed.
pub fn parse_format(format: &str) -> Option<Regex> {
    // What precedes the type in a format spec: fill and alignment, sign, width, grouping, precision.
    static OPTIONS: LazyLock<regex::Regex> = LazyLock::new(|| re(r"^(?:.?[<>=^])?[-+ ]?\d*[,_]?(?:\.\d*)?"));
    let mut out = String::from("(?i)^");
    let mut rest = format;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if matches!(c, '{' | '}') && rest.starts_with(c) {
            out.push('\\');
            out.push(c);
            rest = &rest[1..];
        } else if c == '{' {
            let end = rest.find('}')?;
            let spec = rest[..end].split_once(':').map_or("", |(_, spec)| spec);
            out.push('(');
            out.push_str(match &*OPTIONS.replace(spec, "") {
                "d" => r"[-+]?\d+",
                "n" => r"[-+]?\d[\d,]*",
                "f" | "F" | "e" | "g" => NUMBER,
                "w" => r"\w+",
                "W" => r"\W+",
                "s" => r"\s+",
                "S" => r"\S+",
                "D" => r"\D+",
                "l" => "[A-Za-z]+",
                _ => ".+?",
            });
            out.push(')');
            rest = &rest[end + 1..];
        } else {
            out.push_str(&escape(c.encode_utf8(&mut [0; 4])));
        }
    }
    out.push('$');
    Regex::new(&out).ok()
}

/// The pending definition behave or pytest-bdd suggests for an undefined step, at the top level of the module.
pub fn snippet(keyword: &str, text: &str, framework: Framework) -> Snippet {
    let decorator = keyword.to_lowercase();
    let quoted = |s: &str| format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"));
    let text = match framework {
        Framework::PytestBdd => format!("@{decorator}({})\ndef _():\n    raise NotImplementedError\n", quoted(text)),
        // behave reads the pattern as a `parse` format: braces in the step are literal.
        Framework::Behave => format!(
            "@{decorator}({})\ndef step_impl(context):\n    raise NotImplementedError({})\n",
            quoted(&text.replace('{', "{{").replace('}', "}}")),
            quoted(&format!("STEP: {keyword} {text}"))
        ),
    };
    Snippet { text, body: 2 }
}

/// What adds `keyword` to the `from behave import …` (or `pytest_bdd`) line, if the line lacks it.
pub fn import(file: &str, keyword: &str, framework: Framework) -> Option<Insertion> {
    let module = if framework == Framework::PytestBdd { "pytest_bdd" } else { "behave" };
    let line = file.lines().scan(0, |at, line| {
        let start = *at;
        *at = line_of(file, start).end;
        Some((start, line))
    });
    let (end, names) = line.into_iter().find_map(|(start, line)| {
        let rest = line.strip_prefix("from")?.trim_start().strip_prefix(module)?;
        let names = rest.trim_start().strip_prefix("import")?;
        let plain = names.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | ',' | ' ' | '\t'));
        (plain && names.starts_with([' ', '\t'])).then(|| (start + line.trim_end().len(), names))
    })?;
    let name = keyword.to_lowercase();
    let known = names.split(',').any(|n| n.trim() == name);
    (!known).then(|| Insertion { at: end, text: format!(", {name}") })
}
