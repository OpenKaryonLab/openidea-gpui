//! Logcat filter expressions in the shape Android Studio accepts (`features/logcat/query.ts`):
//!
//! ```text
//! tag:glide            the tag contains "glide"
//! process:MyApp        the tag before " (": an iOS Simulator line's process
//! subsystem:com.apple  the tag's "(subsystem:category)" part on iOS Simulator lines
//! message:boom         the message contains "boom"
//! pid:4242             the process (or thread) id is 4242
//! level:error          the level is error or above; a list is exact (`level:warn,error`, names or letters), as is
//!                      one level with a comma (`level:error,`)
//! age:5m               logged in the last 5 minutes (s, m, h or d), counted from when the query was compiled
//! is:crash             lines of an app crash, Java or native
//! is:stacktrace        lines of a Java stack trace, whatever their level
//! -tag:chatty          "not": drops matching lines
//! a b                  both, implicitly and-ed (`&` works too)
//! tag:a tag:b          either: repeating a field without an operator or-s its terms
//! a|b                  either, or-ed
//! (a|b) -c             grouping
//! package:com.example  the line's process belongs to that package (`com.example.app:remote` too)
//! package:mine         the application ids of the open project's Android modules
//! message~:^Tile.*     a case-insensitive regular expression
//! message:"two words"  quoted values, single or double
//! "pid: 12 died"       a quoted colon is text, not a field
//! ```
//!
//! A bare word matches the tag, the message, or `#pid`. `package:` is new here (Android Studio has it): logcat lines
//! carry only a pid, so it needs the device's process table, handed to [`Filter::test`] in a [`Lookup`].

use ide_android::{LogcatLevel, LogcatLine};
use jiff::{SignedDuration, ToSpan, Zoned, civil};
use regex::{Regex, RegexBuilder};
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Tag,
    Process,
    Subsystem,
    Message,
    Pid,
    Level,
    Age,
    Is,
    Package,
    Text,
}

/// What a line alone does not say: which process a pid is, and which packages are the project's.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lookup<'a> {
    /// pid → process name on the device.
    pub processes: Option<&'a HashMap<i32, String>>,
    /// The application ids of the open project.
    pub mine: &'a [String],
    /// The computer's clock, which tells the year of a line; read when `None`.
    pub now: Option<civil::DateTime>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    pub field: Field,
    pub value: String,
    /// `key~:value`: `value` is a regular expression.
    pub regex: bool,
}

#[derive(Debug)]
enum Node {
    Term(Matcher),
    Not(Box<Node>),
    And(Vec<Node>),
    Or(Vec<Node>),
}

#[derive(Debug)]
enum Test {
    Contains(String),
    Empty,
    Regex(Regex),
}

#[derive(Debug)]
enum Matcher {
    Text {
        field: Field,
        test: Test,
        hash: Option<String>,
    },
    Pid(Option<i32>),
    Levels(Vec<LogcatLevel>),
    /// This level and the more severe ones.
    Least(LogcatLevel),
    /// Logged at this time or later.
    Since(civil::DateTime),
    Kind(LineKind),
    Package(Test),
    Mine,
}

/// What `is:` selects. Every line of a crash or a trace is a log line of its own, so each is judged alone.
#[derive(Clone, Copy, Debug)]
enum LineKind {
    Crash,
    StackTrace,
}

/// A frame, `Caused by: …`, `... 12 more`, or the exception a trace starts with (`java.io.IOException: closed`).
static STACK_TRACE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\s*(?:at [^\s()]+\.[^\s()]+\(|(?:Caused by|Suppressed): |\.{3} \d+ more$|(?:[\w$]+\.)+[\w$]*(?:Exception|Error)(?::|$))",
    )
    .expect("a valid pattern")
});

impl LineKind {
    fn test(self, line: &LogcatLine) -> bool {
        match self {
            // The runtime logs an uncaught exception as AndroidRuntime; a native crash is logged by libc and debuggerd
            // (DEBUG).
            LineKind::Crash => match line.tag.as_str() {
                "AndroidRuntime" => matches!(line.level, LogcatLevel::Error | LogcatLevel::Fatal),
                "libc" | "DEBUG" => line.level == LogcatLevel::Fatal,
                _ => false,
            },
            LineKind::StackTrace => STACK_TRACE_LINE.is_match(&line.message),
        }
    }
}

/// A compiled filter. Every line passes when the query is empty or invalid.
#[derive(Debug, Default)]
pub struct Filter {
    node: Option<Node>,
    /// Why an invalid query was ignored.
    pub error: Option<String>,
    /// The query has a `package:` term, so the device's process table is needed.
    pub uses_package: bool,
}

fn field_of(key: &str) -> Option<Field> {
    Some(match key {
        "tag" => Field::Tag,
        "process" => Field::Process,
        "subsystem" => Field::Subsystem,
        "message" | "msg" => Field::Message,
        "pid" => Field::Pid,
        "level" => Field::Level,
        "age" => Field::Age,
        "is" => Field::Is,
        "package" => Field::Package,
        _ => return None,
    })
}

fn level_named(name: &str) -> Option<LogcatLevel> {
    Some(match name {
        "verbose" | "v" => LogcatLevel::Verbose,
        "debug" | "d" => LogcatLevel::Debug,
        "info" | "i" => LogcatLevel::Info,
        "warn" | "warning" | "w" => LogcatLevel::Warn,
        "error" | "e" => LogcatLevel::Error,
        "fatal" | "assert" | "a" | "f" => LogcatLevel::Fatal,
        "unknown" => LogcatLevel::Unknown,
        _ => return None,
    })
}

/// Splits one word at its `colon` into a term. Unknown `key:value` pairs stay plain text.
fn term(raw: &str, colon: Option<usize>) -> Term {
    if let Some(colon) = colon.filter(|&c| c > 0) {
        let key = raw[..colon].to_lowercase();
        let (key, regex) = match key.strip_suffix('~') {
            Some(k) => (k.to_owned(), true),
            None => (key, false),
        };
        if let Some(field) = field_of(&key) {
            return Term { field, value: raw[colon + 1..].to_owned(), regex };
        }
    }
    Term { field: Field::Text, value: raw.to_owned(), regex: false }
}

struct Parser<'a> {
    /// When the query was applied: `age:` counts back from it.
    applied: civil::DateTime,
    src: &'a [char],
    at: usize,
    uses_package: bool,
    depth: usize,
}

/// How deep `(` and `-` may nest before a pasted wall of them is refused.
const MAX_DEPTH: usize = 64;

impl Parser<'_> {
    fn peek(&mut self) -> Option<char> {
        while self.src.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
        self.src.get(self.at).copied()
    }

    fn parse(&mut self) -> Result<Option<Node>, String> {
        let node = self.or()?;
        match self.peek() {
            Some(c) => Err(format!("Unexpected \u{201c}{c}\u{201d}")),
            None => Ok(node),
        }
    }

    fn or(&mut self) -> Result<Option<Node>, String> {
        let mut nodes = Vec::new();
        if let Some(first) = self.and()? {
            nodes.push(first);
        }
        while self.peek() == Some('|') {
            self.at += 1;
            nodes.push(self.and()?.ok_or("Nothing to match after |")?);
        }
        Ok(match nodes.len() {
            0 => None,
            1 => nodes.pop(),
            _ => Some(Node::Or(nodes)),
        })
    }

    fn and(&mut self) -> Result<Option<Node>, String> {
        let mut nodes = Vec::new();
        // Where each field stands since the last `&`: a repeated field matches any of its values.
        let mut fields: Vec<(Field, usize)> = Vec::new();
        loop {
            match self.peek() {
                None | Some('|') | Some(')') => break,
                Some('&') => {
                    self.at += 1;
                    fields.clear();
                }
                Some('-' | '!' | '(') => nodes.push(self.unary()?),
                Some(_) => {
                    let (field, matcher) = self.single()?;
                    let node = Node::Term(matcher);
                    match fields.iter().find(|(f, _)| *f == field) {
                        Some(&(_, at)) => match &mut nodes[at] {
                            Node::Or(same) => same.push(node),
                            same => {
                                let first = std::mem::replace(same, Node::Or(Vec::new()));
                                *same = Node::Or(vec![first, node]);
                            }
                        },
                        None => {
                            if field != Field::Text {
                                fields.push((field, nodes.len()));
                            }
                            nodes.push(node);
                        }
                    }
                }
            }
        }
        Ok(match nodes.len() {
            0 => None,
            1 => nodes.pop(),
            _ => Some(Node::And(nodes)),
        })
    }

    fn unary(&mut self) -> Result<Node, String> {
        if self.depth >= MAX_DEPTH {
            return Err("Query nested too deeply".into());
        }
        self.depth += 1;
        let node = self.unary_inner();
        self.depth -= 1;
        node
    }

    fn unary_inner(&mut self) -> Result<Node, String> {
        match self.peek() {
            Some('-') | Some('!') => {
                self.at += 1;
                Ok(Node::Not(Box::new(self.unary()?)))
            }
            Some('(') => {
                self.at += 1;
                let node = self.or()?.ok_or("Empty parentheses")?;
                if self.peek() != Some(')') {
                    return Err("Missing )".into());
                }
                self.at += 1;
                Ok(node)
            }
            _ => Ok(Node::Term(self.single()?.1)),
        }
    }

    /// One term, with the field it is about.
    fn single(&mut self) -> Result<(Field, Matcher), String> {
        let next = self.peek();
        let (word, colon) = self.word();
        if word.is_empty() {
            return Err(format!("Unexpected \u{201c}{}\u{201d}", next.unwrap_or(' ')));
        }
        let term = term(&word, colon);
        self.uses_package |= term.field == Field::Package;
        Ok((term.field, matcher(term, self.applied)?))
    }

    /// A run of characters up to whitespace or a separator, quotes removed, and where its first colon is: `None` when
    /// it has none or the first one was quoted.
    fn word(&mut self) -> (String, Option<usize>) {
        let mut word = String::new();
        let mut colon = None;
        while let Some(&c) = self.src.get(self.at) {
            if c.is_whitespace() || matches!(c, '|' | '&' | '(' | ')') {
                break;
            }
            self.at += 1;
            if c == '"' || c == '\'' {
                while let Some(&q) = self.src.get(self.at) {
                    self.at += 1;
                    if q == c {
                        break;
                    }
                    word.push(q);
                }
                continue;
            }
            if c == ':' && !word.contains(':') {
                colon = Some(word.len());
            }
            word.push(c);
        }
        (word, colon)
    }
}

/// `5m` as a duration.
fn age(value: &str) -> Option<SignedDuration> {
    let unit = match value.chars().last()? {
        's' | 'S' => 1,
        'm' | 'M' => 60,
        'h' | 'H' => 3600,
        'd' | 'D' => 86_400,
        _ => return None,
    };
    let count = &value[..value.len() - 1];
    if !count.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    count.parse::<i64>().ok()?.checked_mul(unit).map(SignedDuration::from_secs)
}

/// When a line was logged. Logcat prints no year, so it is the last one that does not put the line in the future, give
/// or take a day for a device whose clock is ahead.
fn logged_at(time: &str, now: civil::DateTime) -> Option<civil::DateTime> {
    let latest = now.saturating_add(1.day());
    [latest.year(), latest.year() - 1]
        .into_iter()
        .filter_map(|year| format!("{year:04}-{}", time.replace(' ', "T")).parse::<civil::DateTime>().ok())
        .find(|at| *at <= latest)
}

fn matcher(term: Term, applied: civil::DateTime) -> Result<Matcher, String> {
    match term.field {
        Field::Level => {
            let mut levels = Vec::new();
            let list = term.value.trim_end().strip_suffix(',').unwrap_or(&term.value);
            for name in list.split(',').map(|n| n.trim().to_lowercase()) {
                levels.push(level_named(&name).ok_or_else(|| format!("Unknown level \u{201c}{name}\u{201d}"))?);
            }
            Ok(match levels[..] {
                [least] if least != LogcatLevel::Unknown && !term.value.contains(',') => Matcher::Least(least),
                _ => Matcher::Levels(levels),
            })
        }
        Field::Age => {
            let age = age(&term.value).ok_or("age: takes a number and s, m, h or d, such as age:5m")?;
            Ok(Matcher::Since(applied.saturating_sub(age)))
        }
        Field::Is => match term.value.to_lowercase().as_str() {
            "crash" => Ok(Matcher::Kind(LineKind::Crash)),
            "stacktrace" => Ok(Matcher::Kind(LineKind::StackTrace)),
            _ => Err(format!("Unknown value \u{201c}{}\u{201d} for is:", term.value)),
        },
        Field::Pid => Ok(Matcher::Pid(term.value.trim().parse().ok())),
        Field::Package if !term.regex && term.value.eq_ignore_ascii_case("mine") => Ok(Matcher::Mine),
        Field::Package => Ok(Matcher::Package(if term.regex {
            Test::Regex(RegexBuilder::new(&term.value).case_insensitive(true).build().map_err(|e| e.to_string())?)
        } else {
            Test::Contains(term.value.to_lowercase())
        })),
        field => {
            let value = term.value.to_lowercase();
            let test = if term.regex {
                Test::Regex(RegexBuilder::new(&term.value).case_insensitive(true).build().map_err(|e| e.to_string())?)
            } else if value.is_empty() {
                Test::Empty
            } else {
                Test::Contains(value.clone())
            };
            let hash = (field == Field::Text).then(|| value.strip_prefix('#').map(str::to_owned)).flatten();
            Ok(Matcher::Text { field, test, hash })
        }
    }
}

/// "MyApp (com.example:net)" → ("MyApp", "com.example:net"); a plain tag has no subsystem.
fn tag_parts(tag: &str) -> (&str, &str) {
    match tag.find(" (") {
        Some(open) if tag.ends_with(')') => (&tag[..open], &tag[open + 2..tag.len() - 1]),
        _ => (tag, ""),
    }
}

impl Test {
    fn hit(&self, text: &str) -> bool {
        match self {
            Test::Empty => text.is_empty(),
            Test::Contains(value) => text.to_lowercase().contains(value),
            Test::Regex(re) => re.is_match(text),
        }
    }
}

/// The package of the process `pid`: `com.example.app:remote` belongs to `com.example.app`.
fn package_of<'a>(pid: i32, lookup: &Lookup<'a>) -> Option<&'a str> {
    let name = lookup.processes?.get(&pid)?;
    Some(name.split(':').next().unwrap_or(name))
}

impl Matcher {
    fn test(&self, line: &LogcatLine, lookup: &Lookup) -> bool {
        match self {
            Matcher::Package(test) => package_of(line.pid, lookup).is_some_and(|p| test.hit(p)),
            Matcher::Mine => package_of(line.pid, lookup).is_some_and(|p| lookup.mine.iter().any(|m| m == p)),
            Matcher::Levels(levels) => levels.contains(&line.level),
            Matcher::Least(least) => line.level >= *least && line.level != LogcatLevel::Unknown,
            Matcher::Since(since) => {
                let now = lookup.now.unwrap_or_else(|| Zoned::now().datetime());
                logged_at(&line.time, now).is_some_and(|at| at >= *since)
            }
            Matcher::Kind(kind) => kind.test(line),
            Matcher::Pid(pid) => pid.is_some_and(|pid| line.pid == pid || line.tid == pid),
            Matcher::Text { field, test, hash } => match field {
                Field::Tag => test.hit(&line.tag),
                Field::Process => test.hit(tag_parts(&line.tag).0),
                Field::Subsystem => test.hit(tag_parts(&line.tag).1),
                Field::Message => test.hit(&line.message),
                _ => {
                    test.hit(&line.message)
                        || test.hit(&line.tag)
                        || hash.as_ref().is_some_and(|h| line.pid.to_string() == *h || line.tid.to_string() == *h)
                }
            },
        }
    }
}

impl Node {
    fn test(&self, line: &LogcatLine, lookup: &Lookup) -> bool {
        match self {
            Node::Term(m) => m.test(line, lookup),
            Node::Not(node) => !node.test(line, lookup),
            Node::And(nodes) => nodes.iter().all(|n| n.test(line, lookup)),
            Node::Or(nodes) => nodes.iter().any(|n| n.test(line, lookup)),
        }
    }
}

impl Filter {
    pub fn test(&self, line: &LogcatLine, lookup: &Lookup) -> bool {
        self.node.as_ref().is_none_or(|n| n.test(line, lookup))
    }

    pub fn is_empty(&self) -> bool {
        self.node.is_none()
    }
}

/// Parses and compiles a query; its `age:` counts back from now.
pub fn compile(query: &str) -> Filter {
    compile_at(query, Zoned::now().datetime())
}

fn compile_at(query: &str, applied: civil::DateTime) -> Filter {
    let chars: Vec<char> = query.trim().chars().collect();
    let mut parser = Parser { applied, src: &chars, at: 0, uses_package: false, depth: 0 };
    match parser.parse() {
        Ok(node) => Filter { node, error: None, uses_package: parser.uses_package },
        Err(error) => Filter { node: None, error: Some(error), uses_package: false },
    }
}

/// Lines at or above `min` pass; lines logcat printed outside its format always do.
pub fn at_least(level: LogcatLevel, min: LogcatLevel) -> bool {
    level == LogcatLevel::Unknown || level >= min
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(level: LogcatLevel, tag: &str, message: &str, pid: i32) -> LogcatLine {
        LogcatLine { time: String::new(), pid, tid: pid + 1, level, tag: tag.into(), message: message.into() }
    }

    fn lines() -> Vec<LogcatLine> {
        vec![
            line(LogcatLevel::Info, "Glide", "loaded image", 100),
            line(LogcatLevel::Warn, "chatty", "uid=1000 expire 3 lines", 200),
            line(LogcatLevel::Error, "flutter", "Tile failed: two words", 300),
            line(LogcatLevel::Debug, "MyApp (com.example:net)", "request sent", 400),
            line(LogcatLevel::Unknown, "", "--------- beginning of main", 0),
        ]
    }

    /// The messages of the lines `query` keeps.
    fn kept(query: &str) -> Vec<String> {
        let filter = compile(query);
        assert_eq!(filter.error, None, "{query}");
        lines().into_iter().filter(|l| filter.test(l, &Lookup::default())).map(|l| l.message).collect()
    }

    #[test]
    fn fields_match_their_part_of_the_line_case_insensitively() {
        assert_eq!(kept("tag:glide"), ["loaded image"]);
        assert_eq!(kept("message:REQUEST"), ["request sent"]);
        assert_eq!(kept("msg:request"), ["request sent"]);
        assert_eq!(kept("pid:200"), ["uid=1000 expire 3 lines"]);
        assert_eq!(kept("pid:301"), ["Tile failed: two words"], "a thread id matches too");
        assert_eq!(kept("level:warn,e"), ["uid=1000 expire 3 lines", "Tile failed: two words"]);
        assert_eq!(kept("process:myapp"), ["request sent"]);
        assert_eq!(kept("subsystem:com.example"), ["request sent"]);
    }

    #[test]
    fn one_level_is_a_minimum_and_a_list_is_exact() {
        let (warn, error) = ("uid=1000 expire 3 lines", "Tile failed: two words");
        assert_eq!(kept("level:info"), ["loaded image", warn, error]);
        assert_eq!(kept("level:WARN"), [warn, error]);
        assert_eq!(kept("level:warn,"), [warn]);
        assert_eq!(kept("level:i,e"), ["loaded image", error]);
        assert_eq!(kept("-level:warn"), ["loaded image", "request sent", "--------- beginning of main"]);
        assert_eq!(kept("level:unknown"), ["--------- beginning of main"]);
        assert!(compile("level:warn,,").error.is_some());
    }

    #[test]
    fn bare_words_match_the_tag_the_message_or_a_hash_pid() {
        assert_eq!(kept("flutter"), ["Tile failed: two words"]);
        assert_eq!(kept("#400"), ["request sent"]);
        assert_eq!(kept("unknown:x"), Vec::<String>::new(), "an unknown key is plain text");
    }

    #[test]
    fn negation_and_or_and_grouping_combine() {
        assert_eq!(kept("-tag:chatty level:w,"), Vec::<String>::new());
        assert_eq!(kept("!tag:chatty & level:w,e"), ["Tile failed: two words"]);
        assert_eq!(kept("tag:glide|tag:flutter"), ["loaded image", "Tile failed: two words"]);
        assert_eq!(kept("(tag:glide | tag:flutter) -level:e"), ["loaded image"]);
    }

    #[test]
    fn a_field_repeated_without_an_operator_matches_any_of_its_values() {
        let (warn, error) = ("uid=1000 expire 3 lines", "Tile failed: two words");
        assert_eq!(kept("tag:glide tag:flutter"), ["loaded image", error]);
        assert_eq!(kept("tag:glide level:warn, tag~:^flu level:info, tag:chatty"), ["loaded image", warn]);
        assert_eq!(kept("message:tile msg:image tag:flutter"), [error]);
        assert_eq!(kept("tag:glide tag:flutter tag:chatty"), ["loaded image", warn, error]);
        // Operators, negations, parentheses and bare words keep their meaning.
        assert_eq!(kept("tag:glide & tag:flutter"), Vec::<String>::new());
        assert_eq!(kept("tag:flutter & tag:glide tag:flutter"), [error]);
        assert_eq!(kept("-tag:glide -tag:flutter level:i"), [warn]);
        assert_eq!(kept("tag:glide (tag:flutter)"), Vec::<String>::new());
        assert_eq!(kept("tile glide"), Vec::<String>::new());
    }

    #[test]
    fn crash_and_stack_trace_lines_are_selected_by_is() {
        let lines = [
            line(LogcatLevel::Error, "AndroidRuntime", "FATAL EXCEPTION: main", 1),
            line(LogcatLevel::Error, "AndroidRuntime", "java.lang.IllegalStateException: boom", 1),
            line(LogcatLevel::Error, "AndroidRuntime", "\tat com.example.Main.onCreate(Main.kt:12)", 1),
            line(LogcatLevel::Debug, "AndroidRuntime", "Shutting down VM", 1),
            line(LogcatLevel::Fatal, "libc", "Fatal signal 11 (SIGSEGV)", 1),
            line(LogcatLevel::Warn, "libc", "Access denied finding property", 1),
            line(LogcatLevel::Fatal, "DEBUG", "backtrace:", 1),
            line(LogcatLevel::Warn, "Http", "Caused by: java.io.IOException: closed", 1),
            line(LogcatLevel::Warn, "Http", "... 12 more", 1),
            line(LogcatLevel::Info, "Http", "look at the sky (blue)", 1),
        ];
        let kept = |query: &str| -> Vec<usize> {
            let filter = compile(query);
            assert_eq!(filter.error, None, "{query}");
            (0..lines.len()).filter(|&i| filter.test(&lines[i], &Lookup::default())).collect()
        };
        assert_eq!(kept("is:crash"), [0, 1, 2, 4, 6]);
        assert_eq!(kept("is:StackTrace"), [1, 2, 7, 8]);
        assert_eq!(kept("is:crash is:stacktrace"), [0, 1, 2, 4, 6, 7, 8]);
        assert_eq!(kept("is:crash & is:stacktrace"), [1, 2]);
        assert_eq!(kept("-is:crash tag:libc"), [5]);
    }

    /// The times `query`, applied at `applied`, keeps when the clock shows `now`.
    fn since<'a>(query: &str, times: &[&'a str], applied: civil::DateTime, now: civil::DateTime) -> Vec<&'a str> {
        let filter = compile_at(query, applied);
        assert_eq!(filter.error, None, "{query}");
        let lookup = Lookup { now: Some(now), ..Lookup::default() };
        times
            .iter()
            .copied()
            .filter(|time| {
                let line = LogcatLine { time: (*time).into(), ..line(LogcatLevel::Info, "app", time, 1) };
                filter.test(&line, &lookup)
            })
            .collect()
    }

    #[test]
    fn an_age_keeps_the_lines_logged_since_then_and_all_later_ones() {
        let now = civil::date(2026, 11, 4).at(12, 0, 0, 0);
        let log = [
            "11-03 11:59:59.999",
            "11-03 12:00:00.000",
            "11-04 09:00:00.000",
            "11-04 11:54:59.999",
            "11-04 11:55:00.000",
            "11-04 11:59:30.000",
        ];
        let kept = |query: &str| since(query, &log, now, now);
        assert_eq!(kept("age:30s"), log[5..]);
        assert_eq!(kept("age:5m"), log[4..]);
        assert_eq!(kept("age:3h"), log[2..]);
        assert_eq!(kept("AGE:1D"), log[1..]);
        assert_eq!(kept("-age:5m"), log[..4]);
        assert_eq!(kept("age:30s age:5m"), log[4..], "a repeated age is the longer one");
        assert_eq!(kept("age:5m | message:09:00"), [log[2], log[4], log[5]]);
        // Applied long ago: what came since stays, and so does what a clock running ahead stamps.
        let later = civil::date(2026, 11, 9).at(0, 0, 0, 0);
        let after = ["11-04 11:00:00.000", "11-04 12:00:00.001", "11-08 18:00:00.000", "11-09 00:00:40.000"];
        assert_eq!(since("age:5m", &after, now, later), after[1..]);
        // Boot lines from before the device's clock was set are old, and a line without a time has no age.
        assert_eq!(since("age:5m", &["01-01 00:00:05.000", ""], now, now), Vec::<&str>::new());
    }

    #[test]
    fn an_age_counts_across_new_year() {
        let times = ["12-31 23:50:00.000", "12-31 23:58:00.000", "01-01 00:01:00.000"];
        let midnight = civil::date(2027, 1, 1).at(0, 2, 0, 0);
        assert_eq!(since("age:5m", &times, midnight, midnight), times[1..]);
        let before = civil::date(2026, 12, 31).at(23, 59, 0, 0);
        assert_eq!(since("age:5m", &times, before, civil::date(2027, 1, 5).at(0, 0, 0, 0)), times[1..]);
    }

    #[test]
    fn a_malformed_age_is_an_error() {
        for query in ["age:", "age:5", "age:m", "age:5w", "age:-5m", "age:1.5h", "age:5m3s", "age:+5m"] {
            let error = compile(query).error.unwrap_or_default();
            assert!(error.starts_with("age: takes a number"), "{query}: {error}");
        }
        assert!(compile("age:99999999999999999d").error.is_some());
        assert!(compile("age:999999999d").error.is_none(), "longer than any log");
        assert_eq!(kept("\"age:5m\""), Vec::<String>::new(), "quoted, it is text");
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_stack_overflow() {
        let filter = compile(&format!("{}a{}", "(".repeat(5000), ")".repeat(5000)));
        assert!(filter.error.is_some());
        assert!(compile(&format!("{}a{}", "(".repeat(10), ")".repeat(10))).error.is_none());
    }

    #[test]
    fn regular_expressions_and_quotes() {
        assert_eq!(kept("message~:^tile.*words$"), ["Tile failed: two words"]);
        assert_eq!(kept("message:\"two words\""), ["Tile failed: two words"]);
        assert_eq!(kept("message:'expire 3'"), ["uid=1000 expire 3 lines"]);
        assert_eq!(kept("tag:"), ["--------- beginning of main"], "an empty value matches an empty field");
    }

    #[test]
    fn a_quoted_phrase_is_text_even_when_it_starts_like_a_field() {
        let lines = [
            line(LogcatLevel::Info, "Zygote", "pid: 12 died", 1),
            line(LogcatLevel::Info, "Zygote", "battery level: 3 reached", 1),
        ];
        let kept = |query: &str| -> Vec<&str> {
            let filter = compile(query);
            assert_eq!(filter.error, None, "{query}");
            lines.iter().filter(|l| filter.test(l, &Lookup::default())).map(|l| l.message.as_str()).collect()
        };
        assert_eq!(kept("\"pid: 12 died\""), ["pid: 12 died"]);
        assert_eq!(kept("'level: 3 reached'"), ["battery level: 3 reached"]);
        assert_eq!(kept("-\"level: 3\""), ["pid: 12 died"]);
        assert_eq!(kept("message:\"pid: 12\""), ["pid: 12 died"]);
    }

    #[test]
    fn an_invalid_query_lets_everything_through_and_says_why() {
        for (query, error) in [
            ("tag:a |", "Nothing to match after |"),
            ("(tag:a", "Missing )"),
            ("()", "Empty parentheses"),
            ("tag:a )", "Unexpected \u{201c})\u{201d}"),
            ("level:loud", "Unknown level \u{201c}loud\u{201d}"),
            ("is:fine", "Unknown value \u{201c}fine\u{201d} for is:"),
        ] {
            let filter = compile(query);
            assert_eq!(filter.error.as_deref(), Some(error), "{query}");
            assert!(lines().iter().all(|l| filter.test(l, &Lookup::default())));
        }
        assert!(compile("message~:(").error.is_some());
        assert!(compile("   ").is_empty());
    }

    #[test]
    fn a_package_matches_the_processes_of_that_package() {
        let processes: HashMap<i32, String> =
            [(100, "com.example.app".into()), (200, "com.example.app:remote".into()), (300, "system_server".into())]
                .into();
        let mine = ["com.example.app".to_owned()];
        let lookup = Lookup { processes: Some(&processes), mine: &mine, now: None };
        let kept = |query: &str| -> Vec<i32> {
            let filter = compile(query);
            assert!(filter.uses_package, "{query}");
            lines().into_iter().filter(|l| filter.test(l, &lookup)).map(|l| l.pid).collect()
        };
        assert_eq!(kept("package:example"), [100, 200]);
        assert_eq!(kept("package:mine"), [100, 200]);
        assert_eq!(kept("package~:^com\\.example\\.app$"), [100, 200], "the :remote suffix is not the package");
        assert_eq!(kept("-package:mine"), [300, 400, 0], "an unknown pid has no package");
        assert!(!compile("tag:x").uses_package);
        let none = compile("package:mine");
        assert!(lines().iter().all(|l| !none.test(l, &Lookup::default())), "nothing is mine without a project");
    }

    #[test]
    fn the_minimum_level_keeps_unformatted_lines() {
        assert!(at_least(LogcatLevel::Error, LogcatLevel::Warn));
        assert!(!at_least(LogcatLevel::Info, LogcatLevel::Warn));
        assert!(at_least(LogcatLevel::Unknown, LogcatLevel::Fatal));
    }
}
