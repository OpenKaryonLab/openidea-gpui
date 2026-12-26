//! node:test, Mocha and Jasmine results: the reporter and hooks in `data/` (from the web version), loaded
//! through `NODE_OPTIONS`, print a record per finished test (`@@openidea:test@@{…}`, web `records.ts`). The test
//! tree reads the records; the console hides them. Jest and Vitest print their own JSON report instead
//! ([`ReportParser`]).

use crate::links::FileTarget;
use crate::testtree::{ANSI, Event, LineParser, Status};
use base64::Engine as _;
use std::collections::BTreeMap;
use std::sync::LazyLock;

pub const MARK: &str = "@@openidea:test@@";

const NODE_TEST_REPORTER: &str = include_str!("../data/nodeTestReporter.js");
const MOCHA_HOOK: &str = include_str!("../data/mochaHook.js");
const JASMINE_HOOK: &str = include_str!("../data/jasmineHook.js");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runner {
    NodeTest,
    Mocha,
    Jasmine,
}

fn data_url(source: &str) -> String {
    format!("data:text/javascript;base64,{}", base64::engine::general_purpose::STANDARD.encode(source))
}

static REPORTER: LazyLock<String> = LazyLock::new(|| format!("--test-reporter={}", data_url(NODE_TEST_REPORTER)));
static MOCHA: LazyLock<String> = LazyLock::new(|| format!("--import={}", data_url(MOCHA_HOOK)));
static JASMINE: LazyLock<String> = LazyLock::new(|| format!("--import={}", data_url(JASMINE_HOOK)));

fn add_options(env: &mut BTreeMap<String, String>, added: &[&str]) {
    let options = env.get("NODE_OPTIONS").map(String::as_str).unwrap_or_default();
    let joined = std::iter::once(options).chain(added.iter().copied()).filter(|o| !o.is_empty());
    env.insert("NODE_OPTIONS".into(), joined.collect::<Vec<_>>().join(" "));
}

/// `NODE_OPTIONS` with the runner's reporter or hook added once (node:test keeps `spec` for the console, unless the
/// run chose its own reporter).
pub fn with_reporting(runner: Runner, env: &mut BTreeMap<String, String>) {
    let options = env.get("NODE_OPTIONS").cloned().unwrap_or_default();
    match runner {
        Runner::NodeTest => {
            let chosen =
                options.split_whitespace().any(|o| o == "--test-reporter" || o.starts_with("--test-reporter="));
            if !chosen {
                let destination = "--test-reporter-destination=stdout";
                add_options(env, &["--test-reporter=spec", destination, &REPORTER, destination]);
            }
        }
        Runner::Mocha if !options.contains(MOCHA.as_str()) => add_options(env, &[&MOCHA]),
        Runner::Jasmine if !options.contains(JASMINE.as_str()) => add_options(env, &[&JASMINE]),
        _ => {}
    }
}

/// `NODE_OPTIONS` selecting the node:test tests whose full name (describe chain and name, space separated) matches
/// `pattern`, in place of an earlier pattern: a `package.json` script's arguments can't carry it (`node --test`
/// reads options only before its file patterns).
pub fn with_name_pattern(env: &mut BTreeMap<String, String>, pattern: &str) {
    static EARLIER: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#"(^|\s)--test-name-pattern=(?:"(?:[^"\\]|\\.)*"|\S+)"#).unwrap());
    let options = env.get("NODE_OPTIONS").map(String::as_str).unwrap_or_default();
    let kept = EARLIER.replace_all(options, "").trim().to_owned();
    env.insert("NODE_OPTIONS".into(), kept);
    // NODE_OPTIONS splits at spaces outside double quotes, where a backslash escapes the next character.
    let quoted = format!("\"{}\"", pattern.replace('\\', "\\\\").replace('"', "\\\""));
    add_options(env, &[&format!("--test-name-pattern={quoted}")]);
}

/// The record lines as test events: a result, the declaration line, the failure's message.
#[derive(Default)]
pub struct RecordsParser;

#[derive(serde::Deserialize)]
struct Record {
    path: Vec<String>,
    status: String,
    ms: Option<f64>,
    file: Option<String>,
    line: Option<u32>,
    col: Option<u32>,
    error: Option<String>,
}

impl LineParser for RecordsParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        let Some(at) = line.find(MARK) else { return Vec::new() };
        let Ok(r) = serde_json::from_str::<Record>(&line[at + MARK.len()..]) else { return Vec::new() };
        if r.path.is_empty() {
            return Vec::new();
        }
        let status = match r.status.as_str() {
            "failed" => Status::Failed,
            "skipped" => Status::Skipped,
            _ => Status::Passed,
        };
        let mut events = vec![Event::Result { path: r.path.clone(), status, ms: r.ms }];
        let file = r.file.clone().or_else(|| (r.path.len() > 1).then(|| r.path[0].clone()));
        if let (Some(line), Some(file)) = (r.line, file) {
            let target = FileTarget { path: file, line: Some(line), col: r.col, by_name: false };
            events.push(Event::Location { path: r.path.clone(), target });
        }
        for text in r.error.iter().flat_map(|e| e.lines()) {
            events.push(Event::Output { path: r.path.clone(), line: text.to_owned() });
        }
        events
    }
}

/// Starts the one-line JSON report Jest (`--json`) prints on stdout.
pub const JEST_REPORT: &str = "{\"numFailedTestSuites\":";
/// Starts the one-line JSON report Vitest (`--reporter=json`) prints on stdout.
pub const VITEST_REPORT: &str = "{\"numTotalTestSuites\":";

/// Jest's and Vitest's results from their JSON report, which has the same shape in both: a file's tests with their
/// describe chain, status, duration, failure messages and (Jest's `--testLocationInResults`) declaration.
/// Paths are relative to the run's folder, as the runners print them and take them back. The tests a name filter
/// (`-t`) left out are in the report as skipped: they are left out of the tree.
#[derive(Default)]
pub struct ReportParser {
    cwd: String,
    selected: Option<regex::Regex>,
}

#[derive(serde::Deserialize)]
struct Report {
    #[serde(rename = "testResults", default)]
    files: Vec<FileReport>,
}

#[derive(serde::Deserialize)]
struct FileReport {
    name: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    message: String,
    #[serde(rename = "assertionResults", default)]
    tests: Vec<TestReport>,
}

#[derive(serde::Deserialize)]
struct TestReport {
    #[serde(rename = "ancestorTitles", default)]
    ancestors: Vec<String>,
    title: String,
    status: String,
    duration: Option<f64>,
    #[serde(rename = "failureMessages", default)]
    failures: Vec<String>,
    location: Option<Declared>,
}

#[derive(serde::Deserialize)]
struct Declared {
    line: u32,
    column: Option<u32>,
}

/// Where in `file` (absolute, as the report names it) a failure's stack first is: `…/a.test.js:21:49`.
fn failure_at(messages: &[String], file: &str) -> Option<(u32, u32)> {
    let at = format!("{file}:");
    messages.iter().find_map(|m| {
        m.match_indices(&at).find_map(|(i, _)| {
            let mut numbers = m[i + at.len()..].splitn(3, |c: char| !c.is_ascii_digit());
            Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
        })
    })
}

impl ReportParser {
    /// `name_filter` is the run's `-t`, matched against a test's describe chain and name, space separated.
    pub fn new(name_filter: Option<&str>) -> Self {
        let selected = name_filter.and_then(|f| regex::RegexBuilder::new(f).case_insensitive(true).build().ok());
        Self { cwd: String::new(), selected }
    }

    fn relative(&self, file: &str) -> String {
        let file = file.replace('\\', "/");
        let cwd = self.cwd.replace('\\', "/");
        let cwd = cwd.trim_end_matches('/');
        match file.strip_prefix(cwd).and_then(|r| r.strip_prefix('/')) {
            Some(rel) if !cwd.is_empty() => rel.to_owned(),
            _ => file,
        }
    }
}

/// Jest names the mismatched snapshot on its own line. Vitest puts it in the assertion error.
fn snapshot_failure(messages: &[String]) -> bool {
    messages.iter().flat_map(|m| m.lines()).any(|line| {
        let line = ANSI.replace_all(line, "");
        let line = line.trim();
        line.starts_with("Snapshot name: `")
            || (line.contains("Snapshot `") && line.ends_with("` mismatched"))
            || line.contains("New snapshot was not written")
    })
}

impl LineParser for ReportParser {
    fn set_cwd(&mut self, cwd: &str) {
        self.cwd = cwd.to_owned();
    }

    fn feed_from(&mut self, stderr: bool, line: &str) -> Vec<Event> {
        if stderr { Vec::new() } else { self.feed(line) }
    }

    fn feed(&mut self, line: &str) -> Vec<Event> {
        let Some(at) = line.find(JEST_REPORT).or_else(|| line.find(VITEST_REPORT)) else { return Vec::new() };
        let value = serde_json::Deserializer::from_str(&line[at..]).into_iter::<serde_json::Value>().next();
        let Some(Ok(report)) = value.map(|v| v.and_then(serde_json::from_value::<Report>)) else { return Vec::new() };
        let mut events = Vec::new();
        for f in report.files {
            let file = self.relative(&f.name);
            // The file failed to run (a syntax error, a failing import), or a hook (`afterAll`) failed after its
            // tests passed: it is the failed node.
            let hook_failed = !f.message.is_empty() && !f.tests.iter().any(|t| t.status == "failed");
            if f.status == "failed" && (f.tests.is_empty() || hook_failed) {
                let path = vec![file.clone()];
                events.push(Event::Result { path: path.clone(), status: Status::Failed, ms: None });
                for text in f.message.lines() {
                    events.push(Event::Output { path: path.clone(), line: ANSI.replace_all(text, "").into_owned() });
                }
            }
            for t in f.tests {
                let path: Vec<String> =
                    std::iter::once(file.clone()).chain(t.ancestors).chain(std::iter::once(t.title)).collect();
                let status = match t.status.as_str() {
                    "passed" => Status::Passed,
                    "failed" => Status::Failed,
                    _ => Status::Skipped,
                };
                let full_name = path[1..].join(" ");
                if status == Status::Skipped && self.selected.as_ref().is_some_and(|r| !r.is_match(&full_name)) {
                    continue;
                }
                events.push(Event::Result { path: path.clone(), status, ms: t.duration });
                if status == Status::Failed && snapshot_failure(&t.failures) {
                    events.push(Event::SnapshotFailure { path: path.clone() });
                }
                let failed_at = failure_at(&t.failures, &f.name).filter(|_| status == Status::Failed);
                let at = failed_at.or_else(|| t.location.as_ref().map(|l| (l.line, l.column.unwrap_or(1))));
                if let Some((line, col)) = at {
                    let target = FileTarget { path: file.clone(), line: Some(line), col: Some(col), by_name: false };
                    events.push(Event::Location { path: path.clone(), target });
                }
                for text in t.failures.iter().flat_map(|m| m.lines()) {
                    events.push(Event::Output { path: path.clone(), line: ANSI.replace_all(text, "").into_owned() });
                }
            }
        }
        events
    }
}

/// The console side: what a run prints, without the records (from the mark to the end of its line; Jasmine's
/// progress dots share a line with them). A chunk may end inside a record, or inside the mark.
pub struct RecordFilter {
    mark: &'static str,
    held: String,
}

impl Default for RecordFilter {
    fn default() -> Self {
        Self { mark: MARK, held: String::new() }
    }
}

impl RecordFilter {
    /// Hides the lines from `mark` on: Jest's or Vitest's JSON report ([`JEST_REPORT`], [`VITEST_REPORT`]).
    pub fn with_mark(mark: &'static str) -> Self {
        Self { mark, held: String::new() }
    }

    pub fn filter(&mut self, text: &str) -> String {
        let mut rest = std::mem::take(&mut self.held) + text;
        let mut out = String::new();
        let mark = self.mark;
        while let Some(at) = rest.find(mark) {
            out.push_str(&rest[..at]);
            match rest[at..].find('\n') {
                Some(end) => rest = rest[at + end + 1..].to_owned(),
                None => {
                    self.held = rest[at..].to_owned();
                    return out;
                }
            }
        }
        let start = (1..mark.len().min(rest.len() + 1))
            .rev()
            .map(|n| rest.len() - n)
            .find(|&i| rest.is_char_boundary(i) && mark.starts_with(&rest[i..]))
            .unwrap_or(rest.len());
        out.push_str(&rest[..start]);
        self.held = rest[start..].to_owned();
        out
    }

    /// What is held back when the run ends: the start of a line that turned out not to be a record.
    pub fn finish(&mut self) -> String {
        let held = std::mem::take(&mut self.held);
        if held.starts_with(self.mark) { String::new() } else { held }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_becomes_a_result_a_location_and_the_failure() {
        let line = r#"@@openidea:test@@{"path":["test/a.test.js","inventory","ships"],"status":"failed","ms":1.5,"line":11,"col":5,"error":"AssertionError: 1 !== 2\n    at x"}"#;
        let events = RecordsParser.feed(line);
        let path: Vec<String> = ["test/a.test.js", "inventory", "ships"].map(String::from).to_vec();
        assert!(
            matches!(&events[0], Event::Result { path: p, status: Status::Failed, ms: Some(ms) } if *p == path && *ms == 1.5)
        );
        assert!(matches!(&events[1], Event::Location { target, .. }
            if target.path == "test/a.test.js" && target.line == Some(11) && target.col == Some(5)));
        let output: Vec<&str> = events
            .iter()
            .filter_map(|e| if let Event::Output { line, .. } = e { Some(line.as_str()) } else { None })
            .collect();
        assert_eq!(output, ["AssertionError: 1 !== 2", "    at x"]);
        assert!(RecordsParser.feed("  ✔ counts received stock (0.6ms)").is_empty());
        assert!(RecordsParser.feed("@@openidea:test@@{not json").is_empty());
    }

    /// Needs `node` 20 or newer, as the tests in `tests/javascript.rs`.
    #[test]
    fn a_failing_todo_test_of_node_is_not_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let test = "const { test } = require('node:test');\n\
                    test('later', { todo: true }, () => { throw new Error('not yet'); });\n\
                    test('breaks', () => { throw new Error('no'); });\n";
        std::fs::write(dir.path().join("a.test.js"), test).unwrap();
        let mut env = BTreeMap::new();
        with_reporting(Runner::NodeTest, &mut env);
        let mut command = std::process::Command::new("node");
        // A test run started inside another one reports to that one.
        command.args(["--test", "a.test.js"]).current_dir(dir.path()).envs(&env).env_remove("NODE_TEST_CONTEXT");
        let out = command.output().expect("node");
        let text = String::from_utf8_lossy(&out.stdout);
        let events: Vec<Event> = text.lines().flat_map(|l| RecordsParser.feed(l)).collect();
        let status = |name: &str| {
            events.iter().find_map(|e| match e {
                Event::Result { path, status, .. } if path.last().is_some_and(|n| n == name) => Some(*status),
                _ => None,
            })
        };
        assert_eq!((status("later"), status("breaks")), (Some(Status::Skipped), Some(Status::Failed)), "{text}");
    }

    fn kinds(events: &[Event]) -> Vec<String> {
        events
            .iter()
            .map(|e| match e {
                Event::Result { path, status, ms } => format!("result {} {status:?} {ms:?}", path.join(" > ")),
                Event::Location { path, target } => {
                    format!("at {} {}:{:?}:{:?}", path.join(" > "), target.path, target.line, target.col)
                }
                Event::Output { path, line } => format!("out {}: {line}", path.join(" > ")),
                Event::SnapshotFailure { path } => format!("snapshot {}", path.join(" > ")),
                Event::Comparison { path, .. } => format!("comparison {}", path.join(" > ")),
                Event::Summary { .. } => "summary".into(),
            })
            .collect()
    }

    #[test]
    fn jests_json_report_gives_the_tests_durations_failures_and_where_they_failed() {
        // Trimmed from `jest --json --testLocationInResults` on fixtures/js-app.
        let line = r#"{"numFailedTestSuites":1,"numFailedTests":1,"testResults":[{"assertionResults":[{"ancestorTitles":["Ledger"],"duration":4,"failureMessages":[],"fullName":"Ledger sums the entries","location":{"column":3,"line":5},"status":"passed","title":"sums the entries"},{"ancestorTitles":["Ledger","formatting"],"duration":1,"failureMessages":["Error: expect(received).toBe(expected)\n\nExpected: 2\nReceived: 1\n    at Object.toBe (/w/js-app/node_modules/x.js:1:1)\n    at Object.toBe (/w/js-app/test/ledger.test.js:21:49)"],"location":{"column":5,"line":20},"status":"failed","title":"fails on request"},{"ancestorTitles":[],"duration":null,"failureMessages":[],"status":"pending","title":"later"}],"message":"","name":"/w/js-app/test/ledger.test.js","status":"failed"},{"assertionResults":[],"message":"SyntaxError: Unexpected token","name":"/w/js-app/test/broken.test.js","status":"failed"}]}"#;
        let mut parser = ReportParser::default();
        parser.set_cwd("/w/js-app/");
        assert!(parser.feed("PASS test/ledger.test.js").is_empty());
        let file = "test/ledger.test.js";
        assert_eq!(
            kinds(&parser.feed(line)),
            [
                format!("result {file} > Ledger > sums the entries Passed Some(4.0)"),
                format!("at {file} > Ledger > sums the entries {file}:Some(5):Some(3)"),
                format!("result {file} > Ledger > formatting > fails on request Failed Some(1.0)"),
                format!("at {file} > Ledger > formatting > fails on request {file}:Some(21):Some(49)"),
                format!("out {file} > Ledger > formatting > fails on request: Error: expect(received).toBe(expected)"),
                format!("out {file} > Ledger > formatting > fails on request: "),
                format!("out {file} > Ledger > formatting > fails on request: Expected: 2"),
                format!("out {file} > Ledger > formatting > fails on request: Received: 1"),
                format!(
                    "out {file} > Ledger > formatting > fails on request:     at Object.toBe (/w/js-app/node_modules/x.js:1:1)"
                ),
                format!(
                    "out {file} > Ledger > formatting > fails on request:     at Object.toBe (/w/js-app/test/ledger.test.js:21:49)"
                ),
                format!("result {file} > later Skipped None"),
                "result test/broken.test.js Failed None".into(),
                "out test/broken.test.js: SyntaxError: Unexpected token".into(),
            ]
        );
    }

    #[test]
    fn a_failed_hook_fails_the_file_and_the_report_is_read_from_stdout_only() {
        let line = r#"{"numFailedTestSuites":1,"testResults":[{"assertionResults":[{"ancestorTitles":[],"title":"ok","status":"passed","failureMessages":[]}],"message":"\u001b[31mError: afterAll boom\u001b[39m\n    at x","name":"/w/a.test.js","status":"failed"}]} trailing"#;
        let mut parser = ReportParser::default();
        parser.set_cwd("/w");
        assert!(parser.feed_from(true, line).is_empty());
        assert_eq!(
            kinds(&parser.feed_from(false, line)),
            [
                "result a.test.js Failed None",
                "out a.test.js: Error: afterAll boom",
                "out a.test.js:     at x",
                "result a.test.js > ok Passed None",
            ]
        );
    }

    #[test]
    fn vitests_json_report_reads_like_jests_and_its_line_is_hidden_from_the_console() {
        // Trimmed from `vitest run --reporter=default --reporter=json` (Vitest 3): no declarations without
        // `includeTaskLocation`, the failure's frame without `Object.` in front.
        let line = r#"{"numTotalTestSuites":3,"numPassedTestSuites":0,"testResults":[{"assertionResults":[{"ancestorTitles":["Stock","shipping"],"fullName":"Stock shipping fails on request","status":"failed","title":"fails on request","duration":4.8,"failureMessages":["AssertionError: expected 1 to be 2 // Object.is equality\n    at /w/app/packages/stock/test/stock.test.js:20:60"],"meta":{}}],"startTime":1,"endTime":2,"status":"failed","message":"","name":"/w/app/packages/stock/test/stock.test.js"}]}"#;
        let mut parser = ReportParser::default();
        parser.set_cwd("/w/app/packages/stock");
        let events = kinds(&parser.feed(line));
        let test = "test/stock.test.js > Stock > shipping > fails on request";
        assert_eq!(events[0], format!("result {test} Failed Some(4.8)"));
        assert_eq!(events[1], format!("at {test} test/stock.test.js:Some(20):Some(60)"));
        assert_eq!(events[2], format!("out {test}: AssertionError: expected 1 to be 2 // Object.is equality"));

        let skipped = r#"{"numTotalTestSuites":1,"testResults":[{"assertionResults":[{"ancestorTitles":["Stock"],"title":"receives goods","status":"skipped","failureMessages":[]},{"ancestorTitles":["Stock"],"title":"waits","status":"skipped","failureMessages":[]}],"status":"passed","message":"","name":"/w/app/packages/stock/test/stock.test.js"}]}"#;
        let mut parser = ReportParser::new(Some("^(?:Stock waits)$"));
        parser.set_cwd("/w/app/packages/stock");
        assert_eq!(kinds(&parser.feed(skipped)), ["result test/stock.test.js > Stock > waits Skipped None"]);

        let mut f = RecordFilter::with_mark(VITEST_REPORT);
        let printed = format!(" Tests  1 failed | 3 passed (4)\n{line}\n");
        let shown: String = printed.as_bytes().chunks(9).map(|c| f.filter(std::str::from_utf8(c).unwrap())).collect();
        assert_eq!(shown + &f.finish(), " Tests  1 failed | 3 passed (4)\n");
    }

    #[test]
    fn the_console_hides_records_split_across_chunks() {
        let mut f = RecordFilter::default();
        let mut shown = String::new();
        let run = "  ✔ adds\n@@openidea:test@@{\"path\":[\"a\"]}\n.@@openidea:test@@{\"path\":[\"b\"]}\n.done @@\n";
        for chunk in run.as_bytes().chunks(7) {
            shown += &f.filter(std::str::from_utf8(chunk).unwrap_or_else(|_| unreachable!()));
        }
        shown += &f.finish();
        assert_eq!(shown, "  ✔ adds\n..done @@\n");
        let mut f = RecordFilter::default();
        assert_eq!(f.filter("prompt: @@open"), "prompt: ");
        assert_eq!(f.finish(), "@@open");
    }

    #[test]
    fn node_options_get_the_reporter_once_and_one_name_pattern() {
        let mut env = BTreeMap::from([("NODE_OPTIONS".to_owned(), "--max-old-space-size=512".to_owned())]);
        with_reporting(Runner::NodeTest, &mut env);
        with_reporting(Runner::NodeTest, &mut env);
        let options = env["NODE_OPTIONS"].clone();
        assert!(
            options.starts_with("--max-old-space-size=512 --test-reporter=spec --test-reporter-destination=stdout")
        );
        assert_eq!(options.matches("--test-reporter=data:text/javascript;base64,").count(), 1);
        with_name_pattern(&mut env, "^a \"b\"$");
        with_name_pattern(&mut env, "^inventory shipping");
        let options = &env["NODE_OPTIONS"];
        assert!(options.ends_with(" --test-name-pattern=\"^inventory shipping\""), "{options}");
        assert_eq!(options.matches("--test-name-pattern").count(), 1);
        let mut own = BTreeMap::from([("NODE_OPTIONS".to_owned(), "--test-reporter=tap".to_owned())]);
        with_reporting(Runner::NodeTest, &mut own);
        assert_eq!(own["NODE_OPTIONS"], "--test-reporter=tap");
        let mut env = BTreeMap::new();
        with_reporting(Runner::Mocha, &mut env);
        with_reporting(Runner::Mocha, &mut env);
        assert_eq!(env["NODE_OPTIONS"].matches("--import=data:").count(), 1);
    }
}
