//! PHPUnit and Pest results (web `run/testing/phpunit.ts`), read from `--teamcity`: a service message per suite and
//! test event. Tests are named `[...suites, test]`: the configured suite (`Unit`), the class, then the method (with
//! its data set under it). The console hides the messages.

use crate::cpptests::service_message;
use crate::links::FileTarget;
use crate::testtree::{Event, LineParser, Status, escape_regex};
use ide_run::RunConfig;
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

/// Starts the lines the console hides.
pub const MARK: &str = "##teamcity[";

static HINT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:php|pest)_qn://(.+?\.php)(?:::|$)").unwrap());
static FRAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:at )?((?:[A-Za-z]:)?[^:]+\.php):(\d+)$").unwrap());
static VENDOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[/\\])vendor[/\\]").unwrap());
/// Prose before a path: a word, then a space or an absolute path.
static PROSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^/\\\s]+\s|\s[/\\]").unwrap());
static RUNNER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[/\\])(?:phpunit|pest)(?:\.phar|\.bat)?$").unwrap());
static PHP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:^|[/\\])php[\d.]*(?:\.exe)?$").unwrap());
/// Options that choose what PHPUnit prints; the ones writing a report to a file go along with `--teamcity`.
const OUTPUT_OPTIONS: [&str; 3] = ["--teamcity", "--testdox", "--no-output"];
/// `--log-teamcity` to a stream (`php://stdout`, `/dev/stderr`) already prints the service messages.
static TEAMCITY_TO_STREAM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^--log-teamcity[= ](?:php://|/dev/)").unwrap());
const DATA_SET: &str = " with data set ";

pub fn is_test_run(config: &RunConfig) -> bool {
    config.kind == "phpunit" && (RUNNER.is_match(&config.command) || runner_len(&config.command, &config.args) > 0)
}

/// The first stack frame inside the project (not `vendor/`): `/app/tests/FooTest.php:12`.
fn failure_location(details: &str) -> Option<FileTarget> {
    details.lines().map(str::trim).find_map(|frame| {
        // Pest's `at ` permits spaces even in the first directory.
        if !frame.starts_with("at ") && PROSE.is_match(frame) {
            return None;
        }
        let m = FRAME.captures(frame).filter(|m| !VENDOR.is_match(&m[1]))?;
        Some(FileTarget { path: m[1].to_owned(), line: m[2].parse().ok(), col: None, by_name: false })
    })
}

struct Open {
    path: Vec<String>,
    file: Option<String>,
    done: bool,
}

#[derive(Default)]
pub struct PhpParser {
    /// Open suites, outermost first (the data provider suite `Class::method` is one of them).
    suites: Vec<String>,
    open: HashMap<String, Open>,
}

impl LineParser for PhpParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        let Some((kind, a)) = service_message(line) else { return Vec::new() };
        let get = |k: &str| a.get(k).map(String::as_str);
        let name = get("name").unwrap_or_default().to_owned();
        let mut events = Vec::new();
        match kind.as_str() {
            // The outermost suite is the configuration file.
            "testSuiteStarted" => self.suites.push(if name.ends_with(".xml") { String::new() } else { name }),
            "testSuiteFinished" => {
                if self.suites.last().is_some_and(|s| *s == name || (s.is_empty() && name.ends_with(".xml"))) {
                    self.suites.pop();
                }
            }
            "testStarted" => {
                // A data provider suite is `Class::method`; the class is open already.
                let mut path: Vec<String> = self
                    .suites
                    .iter()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.rfind("::").filter(|at| *at > 0).map_or(s.as_str(), |at| &s[at + 2..]).to_owned())
                    .collect();
                path.push(name.clone());
                let file = get("locationHint").and_then(|h| HINT.captures(h)).map(|m| m[1].to_owned());
                events.push(Event::Result { path: path.clone(), status: Status::Running, ms: None });
                self.open.insert(name, Open { path, file, done: false });
            }
            "testFailed" | "testIgnored" => {
                let Some(test) = self.open.get_mut(&name) else { return events };
                let details = get("details").unwrap_or_default();
                let mut text = get("message").unwrap_or_default().to_owned();
                if let (Some(expected), Some(actual)) = (get("expected"), get("actual")) {
                    text.push_str(&format!("\nExpected: {expected}\nActual: {actual}"));
                    let comparison = crate::testcompare::Comparison::new(expected, actual);
                    events.push(Event::Comparison { path: test.path.clone(), comparison });
                }
                text.push('\n');
                text.push_str(details);
                let output = text.lines().filter(|l| !l.trim().is_empty());
                events.extend(output.map(|l| Event::Output { path: test.path.clone(), line: l.to_owned() }));
                let hint = || {
                    let path = test.file.clone()?;
                    Some(FileTarget { path, line: None, col: None, by_name: false })
                };
                if let Some(target) = failure_location(details).or_else(hint) {
                    events.push(Event::Location { path: test.path.clone(), target });
                }
                let status = if kind == "testFailed" { Status::Failed } else { Status::Skipped };
                events.push(Event::Result { path: test.path.clone(), status, ms: None });
                test.done = true;
            }
            "testFinished" => {
                // A failed or ignored test has its result; the finish only reports a pass.
                if let Some(test) = self.open.remove(&name).filter(|t| !t.done) {
                    let ms = get("duration").and_then(|d| d.parse().ok());
                    events.push(Event::Result { path: test.path, status: Status::Passed, ms });
                }
            }
            _ => {}
        }
        events
    }

    /// A fatal error ends the run inside a test.
    fn end(&mut self) -> Vec<Event> {
        let died = self.open.drain().filter(|(_, t)| !t.done);
        died.map(|(_, t)| Event::Result { path: t.path, status: Status::Failed, ms: None }).collect()
    }
}

/// Number of arguments up to and including the runner (`-d memory_limit=1G vendor/bin/phpunit` under `php`); PHPUnit's
/// own options follow.
fn runner_len(command: &str, args: &[String]) -> usize {
    if RUNNER.is_match(command) {
        return 0;
    }
    let mut i = 0;
    // PHP's `-d` and `-c` take a value, which may be attached (`-dmemory_limit=1G`).
    if PHP.is_match(command) {
        while let Some(arg) = args.get(i).filter(|a| a.starts_with('-')) {
            i += if arg == "-d" || arg == "-c" { 2 } else { 1 };
        }
    }
    if args.get(i).is_some_and(|a| RUNNER.is_match(a)) { i + 1 } else { 0 }
}

/// `--teamcity` ahead of any path, unless the run already chose what it prints.
pub fn with_teamcity(mut config: RunConfig) -> RunConfig {
    let args = &config.args;
    let to_stream = |i: usize, a: &str| {
        let next = args.get(i + 1).map_or("", String::as_str);
        TEAMCITY_TO_STREAM.is_match(a) || TEAMCITY_TO_STREAM.is_match(&format!("{a} {next}"))
    };
    if !args.iter().enumerate().any(|(i, a)| OUTPUT_OPTIONS.contains(&a.as_str()) || to_stream(i, a)) {
        config.args.insert(runner_len(&config.command, args), "--teamcity".into());
    }
    config
}

/// The `--filter` pattern of one method, with its data sets.
pub fn method_filter(class: &str, method: &str) -> String {
    format!("/^{}::{}({DATA_SET}.*)?$/", pattern(class), pattern(method))
}

/// PHPUnit reads a filter between slashes as a regular expression.
fn pattern(name: &str) -> String {
    escape_regex(name).replace('/', "\\/")
}

/// [`pattern`] of a reported test. Pest reports a method in words (`Adds two numbers` for `testAddsTwoNumbers`).
fn reported_pattern(name: &str) -> String {
    if name.starts_with("test") {
        return pattern(name);
    }
    let words: Vec<String> = name.split(' ').map(pattern).collect();
    format!("(?i:(?:test_?)?{})", words.join("[ _]?"))
}

/// The arguments that run only `failed` again. PHPUnit stops reading options at the first path, so the filter goes
/// right after the runner.
pub fn rerun_args(command: &str, args: &[String], failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let mut parts: Vec<String> = Vec::new();
    for path in failed {
        let last = path.last()?;
        let (method, class) = match last.split_once(DATA_SET) {
            // A data set sits under a node named after its method.
            Some((method, _)) => (method, path.len().checked_sub(3).map(|i| &path[i])),
            None => (last.as_str(), path.len().checked_sub(2).map(|i| &path[i])),
        };
        let part = match class {
            // A `setUpBeforeClass` failure is a leaf named after its class.
            Some(class) if class != last => format!("{}::{}({DATA_SET}.*)?", pattern(class), reported_pattern(method)),
            _ => format!("{}::.*", pattern(last)),
        };
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut out = crate::testtree::drop_flag(args, &["--filter"]);
    let at = runner_len(command, &out);
    out.splice(at..at, ["--filter".to_owned(), format!("/({})$/", parts.join("|"))]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn strings(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    fn results(lines: &str) -> Vec<(Vec<String>, Status)> {
        let mut parser = PhpParser::default();
        let mut events: Vec<Event> = lines.lines().flat_map(|l| parser.feed(l)).collect();
        events.extend(parser.end());
        let done = events.into_iter().filter_map(|e| match e {
            Event::Result { path, status, .. } if status != Status::Running => Some((path, status)),
            _ => None,
        });
        done.collect()
    }

    #[test]
    fn suites_methods_and_data_sets_become_a_tree() {
        let run = r"##teamcity[testSuiteStarted name='/app/phpunit.xml' flowId='1']
##teamcity[testSuiteStarted name='Unit' locationHint='php_qn:///app/phpunit.xml::\Unit' flowId='1']
##teamcity[testSuiteStarted name='App\DutyTest' flowId='1']
##teamcity[testStarted name='testAdds' flowId='1']
##teamcity[testFinished name='testAdds' duration='3' flowId='1']
##teamcity[testStarted name='testLater' flowId='1']
##teamcity[testIgnored name='testLater' message='not yet' flowId='1']
##teamcity[testFinished name='testLater' duration='0' flowId='1']
##teamcity[testSuiteStarted name='App\DutyTest::testRate' flowId='1']
##teamcity[testStarted name='testRate with data set #0' flowId='1']
##teamcity[testFailed name='testRate with data set #0' message='no' details='' flowId='1']
##teamcity[testFinished name='testRate with data set #0' duration='0' flowId='1']
##teamcity[testSuiteFinished name='App\DutyTest::testRate' flowId='1']
##teamcity[testStarted name='testDies' flowId='1']";
        let path = |rest: &[&str]| [&strings(&["Unit", r"App\DutyTest"])[..], &strings(rest)[..]].concat();
        assert_eq!(
            results(run),
            [
                (path(&["testAdds"]), Status::Passed),
                (path(&["testLater"]), Status::Skipped),
                (path(&["testRate", "testRate with data set #0"]), Status::Failed),
                (path(&["testDies"]), Status::Failed),
            ]
        );
    }

    #[test]
    fn a_failure_opens_the_first_frame_outside_vendor() {
        let at = |details: &str| failure_location(details).map(|t| (t.path, t.line));
        let expected = Some(("/my app/tests/OrderTest.php".to_owned(), Some(24)));
        assert_eq!(at(" /my app/vendor/phpunit/Assert.php:10\n /my app/tests/OrderTest.php:24\n"), expected);
        assert_eq!(at("at tests/Rates/OrderTest.php:24"), Some(("tests/Rates/OrderTest.php".into(), Some(24))));
        assert_eq!(at("Could not load tests/OrderTest.php:10"), None);
        assert_eq!(at("I/O error while including /app/tests/OrderTest.php:10"), None);
    }

    #[test]
    fn the_run_reports_and_reruns_through_options_before_the_path() {
        let config: RunConfig = serde_json::from_value(serde_json::json!({
            "id": "t", "name": "t", "kind": "phpunit", "command": "php",
            "args": ["vendor/bin/phpunit", "--filter", "x", "tests/DutyTest.php"], "cwd": null, "env": {},
            "detected": false, "isTest": true, "debugAdapter": null, "allowParallel": false
        }))
        .unwrap();
        assert!(is_test_run(&config));
        let args = with_teamcity(config.clone()).args;
        assert_eq!(args[..2], ["vendor/bin/phpunit", "--teamcity"]);
        let failed = [
            strings(&["Unit", r"App\DutyTest", "testFails"]),
            strings(&["Unit", r"App\DutyTest", "testRate", "testRate with data set \"low\""]),
        ];
        let rerun = rerun_args(&config.command, &config.args, &failed.iter().collect::<Vec<_>>()).unwrap();
        assert_eq!(
            rerun,
            [
                "vendor/bin/phpunit",
                "--filter",
                r"/(App\\DutyTest::testFails( with data set .*)?|App\\DutyTest::testRate( with data set .*)?)$/",
                "tests/DutyTest.php"
            ]
        );
    }

    fn reported(command: &str, args: &[&str]) -> Vec<String> {
        let config: RunConfig = serde_json::from_value(serde_json::json!({
            "id": "t", "name": "t", "kind": "phpunit", "command": command, "args": args, "cwd": null, "env": {},
            "detected": false, "isTest": true, "debugAdapter": null, "allowParallel": false
        }))
        .unwrap();
        with_teamcity(config).args
    }

    #[test]
    fn a_report_written_to_a_file_keeps_the_results() {
        let reports: [&[&str]; 5] = [
            &["--log-junit", "report.xml"],
            &["--log-junit=report.xml"],
            &["--testdox-text", "testdox.txt"],
            &["--testdox-html=testdox.html"],
            &["--log-teamcity", "teamcity.txt"],
        ];
        for report in reports {
            let args = [report, &["tests"]].concat();
            assert_eq!(reported("vendor/bin/phpunit", &args), strings(&[&["--teamcity"], &args[..]].concat()));
        }
        let chosen: [&[&str]; 7] = [
            &["--testdox", "--log-junit", "report.xml"],
            &["--no-output"],
            &["--teamcity"],
            &["--log-teamcity", "php://stdout"],
            &["--log-teamcity=php://stdout"],
            &["--log-teamcity", "php://stderr"],
            &["--log-teamcity", "/dev/stdout"],
        ];
        for args in chosen {
            assert_eq!(reported("vendor/bin/phpunit", args), strings(args));
        }
    }

    #[test]
    fn the_runner_is_found_after_phps_own_options() {
        let options: [&[&str]; 3] =
            [&["-d", "memory_limit=1G"], &["-dmemory_limit=1G"], &["-n", "-c", "php.ini", "-d", "a=1"]];
        for php in options {
            let runner = [php, &["vendor/bin/phpunit"]].concat();
            let with = |rest: &[&str]| strings(&[&runner[..], rest].concat());
            assert_eq!(reported("php", &[&runner[..], &["tests"]].concat()), with(&["--teamcity", "tests"]));
            let failed = strings(&["Unit", "DutyTest", "testFails"]);
            let rerun = rerun_args("php", &with(&["--filter", "old", "tests"]), &[&failed]).unwrap();
            assert_eq!(rerun, with(&["--filter", "/(DutyTest::testFails( with data set .*)?)$/", "tests"]));
        }
        // A test directory named `phpunit` is not the runner, and a wrapper takes PHPUnit's options, not PHP's.
        assert_eq!(reported("vendor/bin/phpunit", &["tests/phpunit"]), ["--teamcity", "tests/phpunit"]);
        for command in ["vendor/bin/phpunit", "vendor/bin/simple-phpunit"] {
            let args = ["-c", "ci.xml", "tests/phpunit"];
            assert_eq!(reported(command, &args), strings(&[&["--teamcity"], &args[..]].concat()));
        }
    }

    #[test]
    fn pest_reports_methods_in_words_and_its_own_tests_as_written() {
        let args = strings(&["vendor/bin/pest"]);
        let class = strings(&["Unit", r"App\DutyTest", "Adds two numbers"]);
        let own = strings(&["Unit", r"Tests\PestTest", "`cart` \u{2192} it fails"]);
        let filter = |failed| rerun_args("php", &args, &[failed]).unwrap()[2].clone();
        let matches = |filter: &str, id: &str| Regex::new(filter.trim_matches('/')).unwrap().is_match(id);
        assert!(matches(&filter(&class), r"App\DutyTest::testAddsTwoNumbers"));
        assert!(matches(&filter(&class), r"App\DutyTest::test_adds_two_numbers with data set #0"));
        assert!(!matches(&filter(&class), r"App\DutyTest::testAddsTwoNumbersTwice"));
        assert!(matches(&filter(&own), "Tests\\PestTest::`cart` \u{2192} it fails"));
    }
}
