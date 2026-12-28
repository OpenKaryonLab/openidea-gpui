//! Cucumber steps, both sides: the step definitions of JavaScript / TypeScript files (`Given('a {int} item cart', …)` of
//! `@cucumber/cucumber`, `playwright-bdd`'s `createBdd()` functions) and Java / Kotlin files (cucumber-jvm's `@Given("…")`)
//! and the steps of Gherkin `.feature` files, with Cucumber expression and regular expression matching between them.
//! Offsets are bytes. Python files are read by `python`.

use super::python::{self, Framework};
use fancy_regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;

/// A step definition: the pattern literal of a `Given` / `When` / `Then` / `Step` call or annotation.
#[derive(Clone, Debug)]
pub struct Definition {
    /// The literal, quotes or slashes included.
    pub from: usize,
    pub to: usize,
    /// The pattern as written, without quotes.
    #[cfg(test)]
    pub source: String,
    pub pattern: Regex,
}

impl Definition {
    pub fn matches(&self, step: &Step) -> bool {
        self.pattern.is_match(&step.matched).unwrap_or(false)
    }
}

/// What a step keyword is, in English.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Given,
    When,
    Then,
    /// `And`, `But` and `*`: the kind of the step before.
    Same,
}

/// A step of a feature file, with the text it is matched by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The step's text, after the keyword.
    pub from: usize,
    pub to: usize,
    /// The keyword as written, in the file's language.
    pub keyword: String,
    pub kind: Kind,
    pub text: String,
    /// The text definitions match: Scenario Outline placeholders take the first example's values.
    pub matched: String,
}

/// `s` as a regular expression that matches it.
pub fn escape(s: &str) -> String {
    regex::escape(s)
}

/// The line that starts at `start`, its break included.
pub fn line_of(text: &str, start: usize) -> Range<usize> {
    start..text[start..].find('\n').map_or(text.len(), |i| start + i + 1)
}

fn has_extension(path: &Path, names: &[&str]) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| names.iter().any(|n| e.eq_ignore_ascii_case(n)))
}

/// Stands in a pattern for a joined part that isn't a literal, such as a constant: it matches anything.
const UNKNOWN: char = '\u{FFFC}';

/// The step definitions of the script at `path`.
pub fn definitions(text: &str, path: &Path) -> Vec<Definition> {
    static DEFINE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\b(?:Given|When|Then|And|But|Step|defineStep)\s*(?:<[^<>()]*>\s*)?\(\s*").unwrap()
    });
    if has_extension(path, &["py"]) {
        return python::definitions(text);
    }
    let kotlin = has_extension(path, &["kt", "kts"]);
    let mut commented: Option<Vec<Range<usize>>> = None;
    let mut out = Vec::new();
    for m in DEFINE.find_iter(text) {
        let Some(literal) = pattern_at(text, m.end(), kotlin) else { continue };
        let commented = commented.get_or_insert_with(|| comments(text, kotlin));
        if commented.iter().any(|c| c.contains(&m.start())) {
            continue;
        }
        let pattern = match literal.pattern {
            Some(pattern) => Some(pattern),
            None => string_pattern(&literal.value),
        };
        if let Some(pattern) = pattern {
            out.push(Definition {
                from: m.end(),
                to: literal.end,
                #[cfg(test)]
                source: literal.value.replace(UNKNOWN, "\u{2026}"),
                pattern,
            });
        }
    }
    out
}

/// Where the quoted text at `at` ends, `None` when its line ends first.
fn quoted_end(text: &str, at: usize, quote: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = at + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'\n' => return None,
            b if b == quote => return Some(i + 1),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Where the `"""` string at `at` ends. Kotlin's raw strings have no escapes.
fn triple_end(text: &str, at: usize, kotlin: bool) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = at + 3;
    while i < bytes.len() {
        if bytes[i] == b'\\' && !kotlin {
            i += 2;
        } else if bytes[i..].starts_with(b"\"\"\"") {
            i += 3;
            while kotlin && bytes.get(i) == Some(&b'"') {
                i += 1;
            }
            return Some(i);
        } else {
            i += 1;
        }
    }
    None
}

/// Where the regular expression literal whose `/` is at `at` ends, before its flags.
fn regex_end(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let (mut i, mut class) = (at + 1, false);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'[' => class = true,
            b']' => class = false,
            b'\n' => return None,
            b'/' if !class => return Some(i + 1),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Where the regular expression literal behind the operator or `return` at `at` ends; a division can't follow those.
fn operand_regex_end(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let word = |i: usize| bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    let behind = if b"(,=:[!&|?;+".contains(&bytes[at]) {
        at + if bytes[at..].starts_with(b"=>") { 2 } else { 1 }
    } else if bytes[at..].starts_with(b"return") && !word(at + 6) && !(at > 0 && word(at - 1)) {
        at + 6
    } else {
        return None;
    };
    let slash = behind + bytes[behind..].iter().take_while(|b| b.is_ascii_whitespace()).count();
    if bytes.get(slash) != Some(&b'/') || matches!(bytes.get(slash + 1), None | Some(b'/' | b'*')) {
        return None;
    }
    regex_end(text, slash)
}

/// The comments of a JavaScript, TypeScript, Java or Kotlin file. One right after a word, quote or other operator is left
/// out: it may be JSX text (`src/*`, `http://…`) or part of a regular expression, and a definition must not vanish for it.
fn comments(text: &str, kotlin: bool) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    // The braces open inside each template substitution being read.
    let mut substitutions: Vec<usize> = Vec::new();
    // Template text up to its closing backtick or the next substitution, where a template opened or went on at `i`.
    let template = |mut i: usize, substitutions: &mut Vec<usize>| {
        let from = i;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 1,
                b'`' => return i + 1,
                b'$' if bytes.get(i + 1) == Some(&b'{') => {
                    substitutions.push(0);
                    return i + 2;
                }
                _ => {}
            }
            i += 1;
        }
        from
    };
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        let comment = if rest.starts_with(b"//") {
            Some(text[i..].find('\n').map_or(text.len(), |n| i + n))
        } else if rest.starts_with(b"/*") {
            text[i + 2..].find("*/").map(|n| i + 2 + n + 2)
        } else {
            None
        };
        if let Some(end) = comment {
            let own = i == 0 || b" \t\r\n\x0b\x0c;{}(),".contains(&bytes[i - 1]);
            if own {
                out.push(i..end);
            }
            i = if own { end } else { i + 2 };
            continue;
        }
        i = match rest[0] {
            b'"' if rest.starts_with(b"\"\"\"") => triple_end(text, i, kotlin).or_else(|| quoted_end(text, i, b'"')),
            quote @ (b'"' | b'\'') => quoted_end(text, i, quote),
            b'`' => Some(template(i + 1, &mut substitutions)),
            b'{' => {
                if let Some(open) = substitutions.last_mut() {
                    *open += 1;
                }
                None
            }
            b'}' => match substitutions.last_mut() {
                Some(0) => {
                    substitutions.pop();
                    Some(template(i + 1, &mut substitutions))
                }
                Some(open) => {
                    *open -= 1;
                    None
                }
                None => None,
            },
            _ => operand_regex_end(text, i),
        }
        .unwrap_or(i + 1);
    }
    out
}

/// The pattern of a string: a regular expression when it is anchored with `^` or `$` (how Cucumber's expression factory
/// tells them apart, and how cucumber-jvm annotations write them), else a Cucumber expression.
fn string_pattern(value: &str) -> Option<Regex> {
    if !value.starts_with('^') && !value.ends_with('$') {
        return expression(&value.replace(UNKNOWN, "{}"));
    }
    Regex::new(&value.replace(UNKNOWN, ".*")).ok()
}

struct Literal {
    value: String,
    end: usize,
    pattern: Option<Regex>,
}

/// Where the blanks and comments at `at` end.
fn gap(text: &str, mut at: usize) -> usize {
    loop {
        let rest = &text[at..];
        let blank = rest.len() - rest.trim_start().len();
        let comment = if rest[blank..].starts_with("//") {
            rest[blank..].find('\n').map(|n| n + 1)
        } else if rest[blank..].starts_with("/*") {
            rest[blank..].find("*/").map(|n| n + 2)
        } else {
            None
        };
        at += blank;
        match comment {
            Some(len) => at += len,
            None => return at,
        }
    }
}

/// The literal at `at`, or the strings joined with `+` there.
fn pattern_at(text: &str, at: usize, kotlin: bool) -> Option<Literal> {
    let mut whole = literal(text, at, kotlin)?;
    if whole.pattern.is_some() {
        return Some(whole);
    }
    loop {
        let plus = gap(text, whole.end);
        if !text[plus..].starts_with('+') {
            return Some(whole);
        }
        let next = gap(text, plus + 1);
        if let Some(part) = literal(text, next, kotlin).filter(|l| l.pattern.is_none()) {
            whole.value.push_str(&part.value);
            whole.end = part.end;
            continue;
        }
        whole.value.push(UNKNOWN);
        let operand = text[next..].find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.')));
        match operand.unwrap_or(text.len() - next) {
            0 => return Some(whole),
            len => whole.end = next + len,
        }
    }
}

/// A `"""` string at `at`: Kotlin's raw string (without templates) or Java's text block.
fn triple_quoted(text: &str, at: usize, kotlin: bool) -> Option<Literal> {
    let end = triple_end(text, at, kotlin)?;
    let body = &text[at + 3..end - 3];
    if kotlin {
        let template = body
            .match_indices('$')
            .any(|(i, _)| body[i + 1..].starts_with(|c: char| c == '{' || c == '_' || c.is_ascii_alphanumeric()));
        return (!template).then(|| Literal { value: body.to_owned(), end, pattern: None });
    }
    let (first, body) = body.split_once('\n')?;
    if !first.trim().is_empty() {
        return None;
    }
    let lines: Vec<&str> = body.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    // The closing quotes' line counts for the indentation even when it is blank.
    let indents = lines.iter().enumerate().filter(|(i, l)| !l.trim().is_empty() || i + 1 == lines.len());
    let indent = indents.map(|(_, l)| l.len() - l.trim_start().len()).min().unwrap_or(0);
    let lines: Vec<&str> = lines.iter().map(|l| l.get(indent..).unwrap_or("").trim_end()).collect();
    let body = lines.join("\n");
    let (mut value, mut chars) = (String::new(), body.chars());
    while let Some(c) = chars.next() {
        match (c, if c == '\\' { chars.next() } else { None }) {
            (_, Some('\n')) => {}
            (_, Some(c @ ('"' | '\\'))) => value.push(c),
            (_, Some(c)) => value.extend(['\\', c]),
            (c, None) => value.push(c),
        }
    }
    Some(Literal { value, end, pattern: None })
}

/// A string, template (without substitutions) or regular expression literal at `at`.
fn literal(text: &str, at: usize, kotlin: bool) -> Option<Literal> {
    let rest = &text[at..];
    if rest.starts_with("\"\"\"") {
        return triple_quoted(text, at, kotlin);
    }
    match rest.chars().next()? {
        quote @ ('\'' | '"' | '`') => {
            let mut value = String::new();
            let mut chars = rest.char_indices().skip(1).peekable();
            while let Some((i, c)) = chars.next() {
                match c {
                    '\\' => match chars.next() {
                        // An escaped quote or backslash is itself (`'\\('` is the expression `\(`); other escapes stay as
                        // written.
                        Some((_, next)) if next == quote || next == '\\' => value.push(next),
                        Some((_, next)) => value.extend([c, next]),
                        None => return None,
                    },
                    c if c == quote => return Some(Literal { value, end: at + i + 1, pattern: None }),
                    '\n' if quote != '`' => return None,
                    '$' if quote == '`' && chars.peek().is_some_and(|(_, n)| *n == '{') => return None,
                    c => value.push(c),
                }
            }
            None
        }
        '/' => {
            let close = regex_end(text, at)?;
            let value = text[at + 1..close - 1].to_owned();
            let flags: String = text[close..].chars().take_while(char::is_ascii_lowercase).collect();
            let known: String = flags.chars().filter(|c| "ims".contains(*c)).collect();
            let pattern = if known.is_empty() { value.clone() } else { format!("(?{known}){value}") };
            Some(Literal { value, end: close + flags.len(), pattern: Some(Regex::new(&pattern).ok()?) })
        }
        _ => None,
    }
}

/// The pattern of a built-in parameter type; a custom one (`defineParameterType`) matches anything.
fn parameter(name: &str) -> &'static str {
    match name {
        "int" | "byte" | "short" | "long" | "biginteger" => r"-?\d+",
        "float" | "double" | "bigdecimal" => r"-?(?:\d+(?:[.,]\d*)?|[.,]\d+)(?:[eE][-+]?\d+)?",
        "word" => r"[^\s]+",
        "string" => r#""(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'"#,
        "" => ".*",
        _ => ".*?",
    }
}

/// A Cucumber expression as an anchored regular expression: `{type}` parameters, `(optional)` text, `a/b` alternatives
/// within a word, `\` escapes. `None` when it is malformed.
pub fn expression(source: &str) -> Option<Regex> {
    let mut out = String::from("^");
    // Alternatives apply within a run of text without whitespace, parameters or optionals.
    let mut word = vec![String::new()];
    fn flush(out: &mut String, word: &mut Vec<String>) {
        match word.as_slice() {
            [only] => out.push_str(only),
            all => out.push_str(&format!("(?:{})", all.join("|"))),
        }
        *word = vec![String::new()];
    }
    let mut rest = source;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        let escaped = escape(c.encode_utf8(&mut [0; 4]));
        let last = word.last_mut()?;
        match c {
            '\\' if !rest.is_empty() => {
                let next = rest.chars().next()?;
                last.push_str(&escape(next.encode_utf8(&mut [0; 4])));
                rest = &rest[next.len_utf8()..];
            }
            '{' => {
                let end = rest.find('}')?;
                flush(&mut out, &mut word);
                out.push_str(&format!("({})", parameter(rest[..end].trim())));
                rest = &rest[end + 1..];
            }
            '(' => {
                let end = rest.find(')')?;
                last.push_str(&format!("(?:{})?", escape(&rest[..end])));
                rest = &rest[end + 1..];
            }
            '/' => word.push(String::new()),
            c if c.is_whitespace() => {
                flush(&mut out, &mut word);
                out.push_str(&escaped);
            }
            _ => last.push_str(&escaped),
        }
    }
    flush(&mut out, &mut word);
    out.push('$');
    Regex::new(&out).ok()
}

/// A spoken language's Gherkin keywords; step keywords keep their trailing space (`Given `, but `假如`). From Cucumber's
/// gherkin-languages.json (MIT License, Copyright (c) Cucumber Ltd, Gaspar Nagy, Björn Rasmusson, Peter Sergeant and
/// contributors).
#[derive(Debug, Deserialize)]
struct Dialect {
    given: Vec<String>,
    when: Vec<String>,
    then: Vec<String>,
    and: Vec<String>,
    but: Vec<String>,
    // Section keywords, before their `:`.
    features: Vec<String>,
    rules: Vec<String>,
    backgrounds: Vec<String>,
    scenarios: Vec<String>,
    outlines: Vec<String>,
    examples: Vec<String>,
}

impl Dialect {
    /// The step keywords, longest first.
    fn keywords(&self) -> Vec<(&str, Kind)> {
        let kinds = [
            (&self.given, Kind::Given),
            (&self.when, Kind::When),
            (&self.then, Kind::Then),
            (&self.and, Kind::Same),
            (&self.but, Kind::Same),
        ];
        let mut out = vec![("* ", Kind::Same)];
        out.extend(kinds.iter().flat_map(|(words, kind)| words.iter().map(|w| (w.as_str(), *kind))));
        out.sort_by_key(|(word, _)| std::cmp::Reverse(word.len()));
        out
    }
}

static DIALECTS: LazyLock<HashMap<String, Dialect>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../data/gherkin.json")).unwrap());

/// What a section of a feature file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Feature,
    Rule,
    Background,
    Scenario,
    Examples,
}

/// The keywords a feature file may use, to colour them.
pub struct Words {
    sections: HashMap<&'static str, Section>,
    /// Longest first.
    steps: Vec<&'static str>,
}

impl Words {
    fn new(dialects: &[&'static Dialect]) -> Self {
        let sections = dialects.iter().flat_map(|d| {
            let kinds = [
                (&d.features, Section::Feature),
                (&d.rules, Section::Rule),
                (&d.backgrounds, Section::Background),
                (&d.scenarios, Section::Scenario),
                (&d.outlines, Section::Scenario),
                (&d.examples, Section::Examples),
            ];
            kinds.into_iter().flat_map(|(words, section)| words.iter().map(move |w| (w.as_str(), section)))
        });
        let mut steps: Vec<_> = dialects.iter().flat_map(|d| d.keywords()).map(|(word, _)| word).collect();
        steps.sort_by_key(|word| (std::cmp::Reverse(word.len()), *word));
        steps.dedup();
        // One word can name different sections in two languages: the earlier kind stands.
        let mut by_word = HashMap::new();
        for (word, section) in sections {
            let kind = by_word.entry(word).or_insert(section);
            *kind = std::cmp::min_by_key(*kind, section, |s| *s as u8);
        }
        Self { sections: by_word, steps }
    }

    /// The section a trimmed line opens, and the length of its keyword with the colon.
    pub fn section(&self, line: &str) -> Option<(usize, Section)> {
        let (word, _) = line.split_once(':')?;
        Some((word.len() + 1, *self.sections.get(word)?))
    }

    /// The length of the step keyword a trimmed line starts with.
    pub fn step(&self, line: &str) -> Option<usize> {
        self.steps.iter().find(|word| line.starts_with(**word)).map(|word| word.len())
    }
}

/// The keywords of a feature file: of the language its header names, or of every language.
pub fn words_of(text: &str) -> &'static Words {
    static WORDS: LazyLock<HashMap<&'static str, Words>> = LazyLock::new(|| {
        let mut all: Vec<_> = DIALECTS.values().collect();
        all.sort_by_key(|d| !std::ptr::eq(*d, &DIALECTS["en"]));
        let one = DIALECTS.iter().map(|(code, dialect)| (code.as_str(), Words::new(&[dialect])));
        one.chain([("", Words::new(&all))]).collect()
    });
    language_of(text).and_then(|code| WORDS.get(code)).unwrap_or_else(|| &WORDS[""])
}

/// The language a feature file's `# language: <code>` header names.
fn language_of(text: &str) -> Option<&str> {
    let header = text.lines().map(str::trim).filter(|l| !l.is_empty()).map_while(|l| l.strip_prefix('#'));
    header.into_iter().find_map(|l| {
        let named = l.trim_start().strip_prefix("language")?.trim_start().strip_prefix(':')?;
        named.split_whitespace().next()
    })
}

/// The dialect of a feature file's header, English when it names none or an unknown one.
fn dialect_of(text: &str) -> &'static Dialect {
    language_of(text).and_then(|c| DIALECTS.get(c)).unwrap_or_else(|| &DIALECTS["en"])
}

/// The cells of a `| a | b |` row, with `\|` and `\\` unescaped; other backslashes stay as written.
fn cells(row: &str) -> Vec<String> {
    let (mut out, mut cell) = (Vec::new(), String::new());
    let mut chars = row.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek().is_some_and(|n| matches!(n, '|' | '\\')) => cell.extend(chars.next()),
            '|' => out.push(std::mem::take(&mut cell).trim().to_owned()),
            c => cell.push(c),
        }
    }
    if !cell.trim().is_empty() {
        out.push(cell.trim().to_owned());
    }
    // Nothing precedes the opening pipe.
    out.split_off(1.min(out.len()))
}

/// `text` with the `<name>` placeholders `values` knows filled in.
fn fill(text: &str, values: &HashMap<&str, &str>) -> String {
    static PLACEHOLDER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new("<([^<>]+)>").unwrap());
    let value = |c: &regex::Captures| values.get(&c[1]).map_or_else(|| c[0].to_owned(), |v| v.to_string());
    PLACEHOLDER.replace_all(text, value).into_owned()
}

/// The steps of a feature file, placeholders filled from each outline's first example.
pub fn feature_steps(text: &str) -> Vec<Step> {
    let dialect = dialect_of(text);
    let keywords = dialect.keywords();
    let others = [&dialect.features, &dialect.rules, &dialect.backgrounds, &dialect.scenarios, &dialect.outlines];
    let opens = |line: &str, words: &[String]| {
        words.iter().any(|w| line.strip_prefix(w.as_str()).is_some_and(|rest| rest.starts_with(':')))
    };
    let mut out: Vec<Step> = Vec::new();
    // The steps of the outline being read, and what its examples said so far.
    let (mut outline, mut header, mut examples) = (Vec::new(), None::<Vec<String>>, false);
    let mut quotes: Option<&str> = None;
    let mut start = 0;
    for line in text.split('\n') {
        let line_start = start;
        start += line.len() + 1;
        let trimmed = line.trim();
        if let Some(close) = quotes {
            if trimmed.starts_with(close) {
                quotes = None;
            }
            continue;
        }
        if trimmed.starts_with("\"\"\"") || trimmed.starts_with("```") {
            quotes = Some(&trimmed[..3]);
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with(['#', '@']) {
            continue;
        }
        let of_examples = opens(trimmed, &dialect.examples);
        if of_examples || others.iter().any(|words| opens(trimmed, words)) {
            examples = of_examples;
            if !examples {
                outline.clear();
            }
            header = None;
            continue;
        }
        if trimmed.starts_with('|') {
            if !examples {
                continue;
            }
            let row = cells(trimmed);
            match &mut header {
                None => header = Some(row),
                Some(names) if !names.is_empty() => {
                    let cell = |i: usize| row.get(i).map_or("", String::as_str);
                    let values = names.iter().enumerate().map(|(i, name)| (name.as_str(), cell(i))).collect();
                    for step in &outline {
                        let step: &mut Step = &mut out[*step];
                        step.matched = fill(&step.text, &values);
                    }
                    // Later examples rows give the same steps: the first one stands for them.
                    names.clear();
                }
                Some(_) => {}
            }
            continue;
        }
        let Some((keyword, kind)) = keywords.iter().find(|(word, _)| trimmed.starts_with(word)) else { continue };
        let rest = &trimmed[keyword.len()..];
        let step = rest.trim();
        if step.is_empty() {
            continue;
        }
        let blanks = (line.len() - line.trim_start().len()) + (rest.len() - rest.trim_start().len());
        let from = line_start + blanks + keyword.len();
        if step.contains('<') {
            outline.push(out.len());
        }
        out.push(Step {
            from,
            to: from + step.len(),
            keyword: keyword.trim_end().to_owned(),
            kind: *kind,
            text: step.to_owned(),
            matched: step.to_owned(),
        });
    }
    out
}

/// The keyword the definition of `steps[at]` is written with: `And`, `But` and `*` continue the step before.
pub fn defining_keyword(steps: &[Step], at: usize) -> &'static str {
    match steps[..=at].iter().rev().find(|s| s.kind != Kind::Same).map(|s| s.kind) {
        Some(Kind::When) => "When",
        Some(Kind::Then) => "Then",
        _ => "Given",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Cucumber,
    PlaywrightBdd,
    Java,
    Kotlin,
    Python(Framework),
}

/// How the definitions of a step file are written.
pub fn style_of(path: &Path, text: &str) -> Style {
    static BDD: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\bcreateBdd\s*\(").unwrap());
    if has_extension(path, &["java"]) {
        Style::Java
    } else if has_extension(path, &["kt", "kts"]) {
        Style::Kotlin
    } else if has_extension(path, &["py"]) {
        Style::Python(python::framework(text))
    } else if BDD.is_match(text) {
        Style::PlaywrightBdd
    } else {
        Style::Cucumber
    }
}

/// `text` as a Cucumber expression inside a string literal of the snippet's language.
fn expression_text(text: &str, style: Style) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' | '(' | ')' | '{' | '}' | '/' => out.extend(['\\', '\\', c]),
            '"' if matches!(style, Style::Java | Style::Kotlin) => out.push_str("\\\""),
            '$' if style == Style::Kotlin => out.push_str("\\$"),
            '\'' if !matches!(style, Style::Java | Style::Kotlin) => out.push_str("\\'"),
            c => out.push(c),
        }
    }
    out
}

/// cucumber-jvm's method name for a step: its words without the parameters, in snake case (camel case in Kotlin).
fn method_name(words: &str, style: Style) -> String {
    let lower = words.to_lowercase();
    let parts: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|p| !p.is_empty()).collect();
    let name = match parts.split_first() {
        None => return "step".into(),
        Some(_) if style == Style::Java => parts.join("_"),
        Some((first, rest)) => {
            let capital = |p: &&str| format!("{}{}", p[..1].to_uppercase(), &p[1..]);
            format!("{first}{}", rest.iter().map(capital).collect::<String>())
        }
    };
    if name.starts_with(|c: char| c.is_ascii_digit()) { format!("_{name}") } else { name }
}

pub struct Snippet {
    pub text: String,
    /// The line of the text the caret goes to.
    pub body: usize,
}

const COMMENT: &str = "// Write code here that turns the phrase above into concrete actions";

/// The step definition Cucumber suggests for an undefined step: its strings and numbers become `{string}`, `{float}`
/// (`{double}` on the JVM) and `{int}` parameters of a pending step. `playwright-bdd` steps take the fixtures first; Java
/// and Kotlin ones are annotated methods, indented for a class body.
pub fn snippet(keyword: &str, text: &str, style: Style) -> Snippet {
    static VALUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?<![\w.-])("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|-?\d+\.\d+|-?\d+)(?![\w.])"#).unwrap()
    });
    if let Style::Python(framework) = style {
        return python::snippet(keyword, text, framework);
    }
    let jvm = matches!(style, Style::Java | Style::Kotlin);
    let (mut pattern, mut words, mut last) = (String::new(), String::new(), 0);
    // Each parameter's type and name.
    let mut parameters: Vec<(&str, String)> = Vec::new();
    for m in VALUE.find_iter(text).flatten() {
        let kind = match m.as_str() {
            v if v.starts_with(['"', '\'']) => "string",
            v if v.contains('.') && jvm => "double",
            v if v.contains('.') => "float",
            _ => "int",
        };
        pattern.push_str(&format!("{}{{{kind}}}", expression_text(&text[last..m.start()], style)));
        words.push_str(&format!(" {}", &text[last..m.start()]));
        let nth = parameters.iter().filter(|(k, _)| *k == kind).count() + 1;
        // cucumber-jvm numbers its int and double parameters from 1.
        let plain = nth == 1 && (kind == "string" || !jvm);
        parameters.push((kind, if plain { kind.to_owned() } else { format!("{kind}{nth}") }));
        last = m.end();
    }
    pattern.push_str(&expression_text(&text[last..], style));
    words.push_str(&format!(" {}", &text[last..]));
    let list = |one: &dyn Fn(&(&str, String)) -> String| parameters.iter().map(one).collect::<Vec<_>>().join(", ");
    let (text, body) = match style {
        Style::Java => {
            let params = list(&|(kind, name)| {
                let class = match *kind {
                    "int" => "Integer",
                    "double" => "Double",
                    _ => "String",
                };
                format!("{class} {name}")
            });
            let name = method_name(&words, style);
            let head = format!("    @{keyword}(\"{pattern}\")\n    public void {name}({params}) {{");
            (format!("{head}\n        {COMMENT}\n        throw new io.cucumber.java.PendingException();\n    }}\n"), 3)
        }
        Style::Kotlin => {
            let params = list(&|(kind, name)| {
                let class = match *kind {
                    "int" => "Int",
                    "double" => "Double",
                    _ => "String",
                };
                format!("{name}: {class}")
            });
            let name = method_name(&words, style);
            let head = format!("    @{keyword}(\"{pattern}\")\n    fun {name}({params}) {{");
            (format!("{head}\n        {COMMENT}\n        throw io.cucumber.java.PendingException()\n    }}\n"), 3)
        }
        Style::PlaywrightBdd => {
            let params: String = parameters.iter().map(|(_, name)| format!(", {name}")).collect();
            (format!("{keyword}('{pattern}', async ({{}}{params}) => {{\n  {COMMENT}\n}});\n"), 1)
        }
        _ => {
            let params = list(&|(_, name)| name.clone());
            let head = format!("{keyword}('{pattern}', async function ({params}) {{");
            (format!("{head}\n  {COMMENT}\n  return 'pending';\n}});\n"), 2)
        }
    };
    Snippet { text, body }
}

/// A text insertion at an offset of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Insertion {
    pub at: usize,
    pub text: String,
}

/// Where a definition goes in a step file: at its end, or before the closing brace of its class for Java and Kotlin, which
/// also get the keyword's `io.cucumber.java.en` import when the file imports others from there. With the line and columns
/// of the snippet's body in the file after the insertions.
pub fn insertions(file: &str, keyword: &str, snippet: &Snippet, style: Style) -> (Vec<Insertion>, u32, Range<u32>) {
    static IMPORT: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?m)^import\s+io\.cucumber\.java\.en\.(\w+|\*);?[ \t]*$").unwrap());
    let mut out = Vec::new();
    let (at, insert) = if matches!(style, Style::Java | Style::Kotlin) {
        let close = file.rfind('}');
        let at = close.map_or(file.len(), |c| file[..c].trim_end().len());
        let mut insert = format!("\n\n{}", snippet.text.trim_end_matches('\n'));
        if close.is_some_and(|c| !file[at..c].contains('\n')) {
            insert.push('\n');
        }
        let imports: Vec<_> = IMPORT.captures_iter(file).collect();
        if let Some(last) = imports.last()
            && !imports.iter().any(|m| &m[1] == keyword || &m[1] == "*")
        {
            let semicolon = if style == Style::Java { ";" } else { "" };
            let text = format!("\nimport io.cucumber.java.en.{keyword}{semicolon}");
            out.push(Insertion { at: last.get(0).unwrap().end(), text });
        }
        (at, insert)
    } else {
        let python = match style {
            Style::Python(framework) => Some(framework),
            _ => None,
        };
        out.extend(python.and_then(|framework| python::import(file, keyword, framework)));
        // Python separates top-level functions with two blank lines.
        let breaks = if python.is_some() { 3 } else { 2 };
        let ending = file.len() - file.trim_end_matches('\n').len();
        let lead = if file.is_empty() { 0 } else { breaks - ending.min(breaks) };
        (file.len(), format!("{}{}", "\n".repeat(lead), snippet.text))
    };
    let breaks = |s: &str| s.matches('\n').count();
    let before: usize = out.iter().filter(|i| i.at < at).map(|i| breaks(&i.text)).sum();
    let lead = insert.len() - insert.trim_start().len();
    let first = breaks(&file[..at]) + before + breaks(&insert[..lead]);
    out.push(Insertion { at, text: insert });
    let body = snippet.text.lines().nth(snippet.body).unwrap_or_default();
    let indent = (body.len() - body.trim_start().len()) as u32;
    (out, (first + snippet.body) as u32, indent..body.encode_utf16().count() as u32)
}
