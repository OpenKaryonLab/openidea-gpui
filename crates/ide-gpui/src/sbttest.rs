//! Scala tests run through sbt, whose three test frameworks report into one stream: ScalaTest's stdout reporter
//! (`[info]` lines, `- name` per test), MUnit's console (`==> X` / `==> i` per test, `Test run …` per suite) and
//! junit-interface (`Test <class>.<method> failed: …`, failures only at the default verbosity).

use crate::links::FileTarget;
use crate::testtree::{Event, LineParser, Status, frame_target};
use regex::{Captures, Regex};
use std::sync::LazyLock;

macro_rules! patterns {
    ($($name:ident = $re:literal;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).unwrap());)*
    };
}

patterns! {
    // sbt's log level; MUnit writes its own lines without one.
    PREFIX = r"^\[(?:info|warn|error|success|debug)\] ?";
    // A scope (`describe("…")`, `"…" when {`) is a bare line. Its tests have the same indentation, the scopes inside
    // it two spaces more.
    ST_SUITE = r"^[\w$]+:$";
    ST_TEST = r"^((?: {2})*)- (.*)$";
    ST_TESTS = r"^Tests: succeeded (\d+), failed (\d+), canceled (\d+), ignored (\d+), pending (\d+)$";
    ST_PLACE = r"\(([\w.$-]+\.(?:scala|java|kt)):(\d+)\)\s*$";
    // A stack frame, or the `...` a shortened stack ends in.
    ST_STACK = r"^\s*(?:at \S+\(.*\)|\.\.\.)$";
    // What follows a stack for the exception's cause: its class, and a message of its own.
    ST_CAUSE = r"^ *Cause: [\w$]+\.";
    ST_NOTE = r"^ *\+ ";
    // What the tested code logs with Play's default pattern: `[info] application - message`.
    APP_LOG = r"^[a-z][\w.$]* - ";
    ST_MARKER = r"\s+(?:!!! (\w+) !!!|\(pending\)$)";
    // The reporter's closing lines after the last test.
    ST_CLOSING = r"^(?:Run completed in |Total number of tests run:|Suites: completed|All tests passed\.|\*\*\* \d+ TESTS? FAILED \*\*\*)";
    MUNIT_HEADER = r"^([\w$]+(?:\.[\w$]+)*):$";
    MUNIT_START = r"^Test run (.+) started$";
    MUNIT_FINISHED = r"^Test run (.+) finished: (\d+) failed, (\d+) ignored, (\d+) total(?: ([\d.]+)s)?$";
    MUNIT_FAIL = r"^==> X (.+?) +([\d.]+)s (.*)$";
    MUNIT_SKIP = r"^==> [is] (.+?)(?: (?:ignored|PENDING))?(?: ([\d.]+)s)?$";
    // In debug log mode, or from the compact reporter of older MUnit releases.
    MUNIT_PASS = r"^ {2}\+ (.+?) ([\d.]+)s$";
    MUNIT_PLACE = r"(?:^|:\s+)((?:[A-Za-z]:)?[^:\r\n]+\.(?:scala|java|kt)):(\d+)(?:\s|$)";
    JUNIT_FAIL = r"^Test (.+?) failed: (.*)$";
    JUNIT_IGNORE = r"^Test (.+?) ignored$";
    JUNIT_TOOK = r",\s*took\s+([\d.]+) sec\s*$";
    // sbt's aggregate: `Total` counts the tests that ran, not the ignored ones.
    SBT_SUMMARY = r"^(?:Passed|Failed): Total (\d+), Failed (\d+), Errors (\d+), Passed (\d+)(?:, Ignored (\d+))?(?:, Skipped (\d+))?$";
}

const FAILED: &str = "*** FAILED ***";

fn count(m: &Captures, i: usize) -> u32 {
    m.get(i).and_then(|n| n.as_str().parse().ok()).unwrap_or(0)
}

fn ms(m: &Captures, i: usize) -> Option<f64> {
    m.get(i).and_then(|n| n.as_str().parse::<f64>().ok()).map(|s| s * 1000.)
}

/// `<class>.<test>` split at its last dot.
fn split(full: &str) -> Vec<String> {
    full.rsplit_once('.').map_or_else(|| vec![full.to_owned()], |(class, test)| vec![class.to_owned(), test.to_owned()])
}

fn place(m: &Captures, by_name: bool) -> FileTarget {
    FileTarget { path: m[1].to_owned(), line: m[2].parse().ok(), col: None, by_name }
}

#[derive(Clone)]
struct Failure {
    path: Vec<String>,
    located: bool,
}

/// A line of ScalaTest's reporter that may name a scope, or be a detail of the failure before it.
#[derive(Clone)]
struct ScalaLine {
    indent: usize,
    text: String,
    /// The notes printed under it.
    notes: Vec<String>,
    in_failure: bool,
}

#[derive(Default)]
pub struct SbtParser {
    /// The test the following lines belong to, until the next test or summary line.
    failure: Option<Failure>,
    /// The suite MUnit is running; its `+` lines name the test only.
    munit: Option<String>,
    /// The ScalaTest suite of the `- name` lines (its simple class name).
    scalatest: Option<String>,
    /// The ScalaTest scopes, outermost first.
    scopes: Vec<ScalaLine>,
    /// The ScalaTest lines since the last test that may name scopes, each deeper than the one before. Only a test
    /// after them tells its scopes from the end of the previous test's failure.
    recent: Vec<ScalaLine>,
    /// `recent` before an `info("…")` of several lines, until the line that ends it.
    before_note: Option<Vec<ScalaLine>>,
    /// The indentation of the last ScalaTest test if it failed or was canceled.
    failed_at: Option<usize>,
    /// The message of that test is being printed: a place or a stack ends it.
    in_message: bool,
    /// The last ScalaTest line was a stack's: a `Cause: …` with a message of its own can follow.
    after_stack: bool,
}

fn failure_line(of: &mut Failure, line: &str) -> Vec<Event> {
    let mut events = vec![Event::Output { path: of.path.clone(), line: line.to_owned() }];
    if !of.located {
        let frame = line.trim_start().starts_with("at ");
        let bare = || ST_PLACE.captures(line).filter(|_| !frame).map(|m| place(&m, true));
        if let Some(target) = frame_target(line).or_else(bare) {
            of.located = true;
            events.push(Event::Location { path: of.path.clone(), target });
        }
    }
    events
}

impl SbtParser {
    fn munit_path(&self, full: &str) -> Vec<String> {
        let own = self.munit.as_ref().and_then(|s| Some((s, full.strip_prefix(s.as_str())?.strip_prefix('.')?)));
        // A compact run can start with a failure or an ignored test, before the suite's header.
        own.map_or_else(|| split(full), |(suite, test)| vec![suite.clone(), test.to_owned()])
    }

    fn munit_line(&mut self, line: &str, content: &str) -> Option<Vec<Event>> {
        if let Some(m) = MUNIT_START.captures(content).or_else(|| MUNIT_HEADER.captures(line)) {
            self.munit = Some(m[1].to_owned());
            return Some(Vec::new());
        }
        if let Some(m) = MUNIT_FINISHED.captures(content) {
            let (failed, ignored, total) = (count(&m, 2), count(&m, 3), count(&m, 4));
            let status = match failed {
                0 if ignored == total && total > 0 => Status::Skipped,
                0 => Status::Passed,
                _ => Status::Failed,
            };
            self.munit = None;
            return Some(vec![Event::Result { path: vec![m[1].to_owned()], status, ms: ms(&m, 5) }]);
        }
        if let Some(m) = MUNIT_FAIL.captures(content) {
            let path = self.munit_path(&m[1]);
            let mut events = vec![
                Event::Result { path: path.clone(), status: Status::Failed, ms: ms(&m, 2) },
                Event::Output { path: path.clone(), line: m[3].to_owned() },
            ];
            let at = MUNIT_PLACE.captures(&m[3]);
            let located = at.is_some();
            events.extend(at.map(|at| Event::Location { path: path.clone(), target: place(&at, false) }));
            self.failure = Some(Failure { path, located });
            return Some(events);
        }
        if let Some(m) = MUNIT_SKIP.captures(content) {
            return Some(vec![Event::Result { path: self.munit_path(&m[1]), status: Status::Skipped, ms: ms(&m, 2) }]);
        }
        let m = MUNIT_PASS.captures(content)?;
        let path = vec![self.munit.clone()?, m[1].to_owned()];
        Some(vec![Event::Result { path, status: Status::Passed, ms: ms(&m, 2) }])
    }

    fn junit_line(&mut self, content: &str) -> Option<Vec<Event>> {
        if let Some(m) = JUNIT_FAIL.captures(content) {
            let path = split(&m[1]);
            let took = JUNIT_TOOK.captures(&m[2]);
            let mut events = vec![Event::Result {
                path: path.clone(),
                status: Status::Failed,
                ms: took.as_ref().and_then(|t| ms(t, 1)),
            }];
            let message = JUNIT_TOOK.replace(&m[2], "").trim().to_owned();
            if !message.is_empty() {
                events.push(Event::Output { path: path.clone(), line: message });
            }
            self.failure = Some(Failure { path, located: false });
            return Some(events);
        }
        let m = JUNIT_IGNORE.captures(content)?;
        Some(vec![Event::Result { path: split(&m[1]), status: Status::Skipped, ms: None }])
    }

    /// The recent lines at `indent` or deeper name no scope: they are details of the failure before them.
    fn flush_recent(&mut self, indent: usize) -> Vec<Event> {
        // Each line is deeper than the one before.
        let from = self.recent.partition_point(|l| l.indent < indent);
        let lines = self.recent.split_off(from);
        let Some(of) = self.failure.as_mut() else { return Vec::new() };
        let details = lines.iter().filter(|l| l.in_failure);
        details.flat_map(|l| std::iter::once(&l.text).chain(&l.notes)).flat_map(|t| failure_line(of, t)).collect()
    }

    /// Whether an `- item` line is a test, and not a line of the last failure's message.
    fn is_test(&self, content: &str, indent: usize) -> bool {
        match self.failed_at {
            // Deeper than the failed test, it needs a scope of its own depth.
            Some(at) if indent > at && !content.contains(FAILED) => {
                !self.in_message && self.recent.iter().any(|l| l.indent == indent)
            }
            _ => true,
        }
    }

    /// A line that is no test: the failure details it ends, and whether it may itself name a scope or is a note of one.
    fn scalatest_detail(&mut self, content: &str, indent: usize) -> (Vec<Event>, bool) {
        let mut events = Vec::new();
        let (stack, placed) = (ST_STACK.is_match(content), ST_PLACE.is_match(content));
        let note = !self.in_message && ST_NOTE.is_match(content);
        // The reporter ends an `info` with a space; a scope can be named `+ operator`.
        if note && content.ends_with(' ') {
            if let Some(last) = self.recent.last_mut() {
                last.notes.push(content.to_owned());
                return (events, true);
            }
        } else if let Some(before) = self.before_note.take_if(|_| content.ends_with(' ')) {
            self.recent = before;
        } else if self.failed_at.is_some() && self.after_stack && ST_CAUSE.is_match(content) {
            events = self.flush_recent(0);
            self.in_message = true;
        } else if self.in_message || stack || ST_TEST.is_match(content) {
            events = self.flush_recent(0);
            if stack || placed {
                self.in_message = false;
            }
        } else if !content.trim().is_empty() && !APP_LOG.is_match(content) {
            if note {
                self.before_note = Some(self.recent.clone());
            }
            events = self.flush_recent(indent);
            let in_failure = self.failure.is_some();
            self.recent.push(ScalaLine { indent, text: content.to_owned(), notes: Vec::new(), in_failure });
            return (events, true);
        }
        self.after_stack = stack;
        (events, false)
    }

    /// ScalaTest logs through sbt: the `[info]` prefix keeps a line of an MUnit diff (`- item`) from reading as a test.
    fn scalatest_line(&mut self, line: &str, content: &str) -> Option<Vec<Event>> {
        let logged = line.starts_with("[info]");
        let indent = content.len() - content.trim_start().len();
        if let (true, Some(suite), Some(m)) = (logged, self.scalatest.clone(), ST_TEST.captures(content))
            && self.is_test(content, indent)
        {
            let mut events = self.flush_recent(indent + 1);
            if let Some(first) = self.recent.first() {
                let outer = first.indent;
                self.scopes.retain(|s| s.indent < outer);
                self.scopes.append(&mut self.recent);
            }
            let failed = content.contains(FAILED);
            let marker = ST_MARKER.captures(content).filter(|_| !failed);
            let (status, name) = match &marker {
                _ if failed => (Status::Failed, m[2].replace(FAILED, "")),
                Some(_) => (Status::Skipped, ST_MARKER.replace(&m[2], "").into_owned()),
                None => (Status::Passed, m[2].to_owned()),
            };
            let scopes = self.scopes.iter().filter(|s| s.indent <= indent).map(|s| s.text.trim().to_owned());
            let path: Vec<String> = std::iter::once(suite).chain(scopes).chain([name.trim().to_owned()]).collect();
            events.push(Event::Result { path: path.clone(), status, ms: None });
            self.failure = failed.then_some(Failure { path, located: false });
            let canceled = marker.and_then(|m| m.get(1)).is_some_and(|m| m.as_str() == "CANCELED");
            self.in_message = failed || canceled;
            self.failed_at = self.in_message.then_some(indent);
            (self.after_stack, self.before_note) = (false, None);
            return Some(events);
        }
        if logged && ST_SUITE.is_match(content) {
            let events = self.flush_recent(0);
            self.scalatest = Some(content.trim_end_matches(':').to_owned());
            self.scopes.clear();
            (self.failure, self.failed_at, self.before_note) = (None, None, None);
            (self.in_message, self.after_stack) = (false, false);
            return Some(events);
        }
        if let Some(m) = ST_TESTS.captures(content) {
            let skipped = count(&m, 3).saturating_add(count(&m, 4)).saturating_add(count(&m, 5));
            self.failure = None;
            return Some(vec![Event::Summary { passed: count(&m, 1), failed: count(&m, 2), skipped, ms: None }]);
        }
        if ST_CLOSING.is_match(content) {
            let events = self.flush_recent(0);
            (self.scalatest, self.failure) = (None, None);
            return Some(events);
        }
        None
    }

    fn sbt_line(&mut self, content: &str) -> Option<Vec<Event>> {
        let m = SBT_SUMMARY.captures(content)?;
        (self.munit, self.scalatest) = (None, None);
        Some(vec![Event::Summary {
            passed: count(&m, 4),
            failed: count(&m, 2).saturating_add(count(&m, 3)),
            skipped: count(&m, 5).saturating_add(count(&m, 6)),
            ms: None,
        }])
    }
}

impl LineParser for SbtParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        let content = &*PREFIX.replace(line, "");
        let scala = self.scalatest.is_some() && line.starts_with("[info]");
        let before = self.failure.take();
        if let Some(events) = self.munit_line(line, content).or_else(|| self.junit_line(content)) {
            return events;
        }
        // ScalaTest's next line may show that the ones before it are still the failure's.
        self.failure = before;
        if let Some(events) = self.scalatest_line(line, content) {
            return events;
        }
        if let Some(events) = self.sbt_line(content) {
            self.failure = None;
            return events;
        }
        let mut events = Vec::new();
        if scala {
            let (details, done) = self.scalatest_detail(content, content.len() - content.trim_start().len());
            events = details;
            if done {
                return events;
            }
        }
        // Everything else after a failure is its details.
        if let Some(of) = self.failure.as_mut() {
            events.extend(failure_line(of, content));
        }
        events
    }

    fn end(&mut self) -> Vec<Event> {
        self.flush_recent(0)
    }
}

/// The arguments that run only the suites of `failed`: `testOnly` in place of the test task. ScalaTest prints a
/// suite's simple name, which any package may hold.
pub fn rerun_args(args: &[String], failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let mut suites: Vec<String> = Vec::new();
    for suite in failed.iter().filter_map(|p| p.first()) {
        let pattern = if suite.contains('.') { suite.clone() } else { format!("*{suite}") };
        if !suites.contains(&pattern) {
            suites.push(pattern);
        }
    }
    let task = args.iter().position(|a| {
        let name = a.split_whitespace().next().unwrap_or_default().rsplit(['/', ':']).next().unwrap_or_default();
        matches!(name, "test" | "testOnly" | "testQuick")
    })?;
    let first = args[task].split_whitespace().next()?;
    let scope = first.rfind(['/', ':']).map_or("", |i| &first[..=i]);
    let mut out = args[..task].to_vec();
    out.push(format!("{scope}testOnly {}", suites.join(" ")));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testtree::{Node, Results, framework_of, parser_for};

    // `sbt test` of sbt 1.11.7 with ScalaTest 3.2.19, MUnit 1.3.6 and junit-interface 0.13.2.
    const MIXED: &str = r#"[error] Test calc.JUnitStyleTest.fails failed: java.lang.AssertionError: expected:<1> but was:<2>, took 0.001 sec
[error]     at calc.JUnitStyleTest.fails(JUnitStyleTest.scala:8)
[error]     at jdk.internal.reflect.DirectMethodHandleAccessor.invoke(DirectMethodHandleAccessor.java:104)
[error]     at java.lang.reflect.Method.invoke(Method.java:583)
[error]     ...
Test run calc.AllPassSuite started
calc.AllPassSuite: finished 0.023s
Test run calc.AllPassSuite finished: 0 failed, 0 ignored, 2 total 0.032s
[info] CalcSpec:
[info] - adds
[info] - subtracts
[info] - multiplies !!! IGNORED !!!
[info] FailingSpec:
[info] - passes one
[info] - fails one *** FAILED ***
[info]   org.scalatest.exceptions.TestFailedException was thrown. (CalcSpec.scala:13)
Test run calc.MUnitCalc started
==> X calc.MUnitCalc.fails 0.022s munit.ComparisonFailException: src/test/scala/calc/MUnitCalc.scala:5
4:  test("adds") { assertEquals(1 + 1, 2) }
5:  test("fails") { assertEquals(1, 2) }
6:  test("ignored".ignore) { assertEquals(1, 1) }
values are not the same
=> Obtained
1
=> Diff (- expected, + obtained)
-2
+1
    at munit.FunSuite.assertEquals(FunSuite.scala:12)
    at calc.MUnitCalc.$anonfun$new$3(MUnitCalc.scala:5)
==> i calc.MUnitCalc.ignored ignored 0.0s
calc.MUnitCalc: finished 0.044s
Test run calc.MUnitCalc finished: 1 failed, 1 ignored, 2 total 0.049s
[info] ScalaTest
[info] Run completed in 138 milliseconds.
[info] Total number of tests run: 4
[info] Suites: completed 2, aborted 0
[info] Tests: succeeded 3, failed 1, canceled 0, ignored 1, pending 0
[info] *** 1 TEST FAILED ***
[error] Failed: Total 10, Failed 3, Errors 0, Passed 7, Ignored 2
[error] Failed tests:
[error] 	calc.FailingSpec
[error] 	calc.JUnitStyleTest
[error] 	calc.MUnitCalc
"#;
    const MUNIT: &str = r#"Test run calc.MUnitCalc started
==> X calc.MUnitCalc.fails 0.012s munit.ComparisonFailException: src/test/scala/calc/MUnitCalc.scala:5
4:  test("adds") { assertEquals(1 + 1, 2) }
5:  test("fails") { assertEquals(1, 2) }
6:  test("ignored".ignore) { assertEquals(1, 1) }
values are not the same
=> Obtained
1
=> Diff (- expected, + obtained)
-2
+1
    at munit.FunSuite.assertEquals(FunSuite.scala:12)
    at calc.MUnitCalc.$anonfun$new$3(MUnitCalc.scala:5)
==> i calc.MUnitCalc.ignored ignored 0.0s
calc.MUnitCalc: finished 0.033s
Test run calc.MUnitCalc finished: 1 failed, 1 ignored, 2 total 0.043s
[error] Failed: Total 2, Failed 1, Errors 0, Passed 1, Ignored 1
"#;
    const DEBUG: &str = r#"Test run calc.MUnitCalc started
calc.MUnitCalc:
  + adds 0.003s
==> X calc.MUnitCalc.fails 0.012s munit.ComparisonFailException: src/test/scala/calc/MUnitCalc.scala:5
values are not the same
    at munit.FunSuite.assertEquals(FunSuite.scala:12)
    at calc.MUnitCalc.$anonfun$new$3(MUnitCalc.scala:5)
==> i calc.MUnitCalc.ignored ignored 0.0s
calc.MUnitCalc: finished 0.033s
Test run calc.MUnitCalc finished: 1 failed, 1 ignored, 2 total 0.042s
"#;
    const JUNIT: &str = r#"[error] Test calc.JUnitStyleTest.fails failed: java.lang.AssertionError: expected:<1> but was:<2>, took 0.0 sec
[error]     at calc.JUnitStyleTest.fails(JUnitStyleTest.scala:8)
[error]     at jdk.internal.reflect.DirectMethodHandleAccessor.invoke(DirectMethodHandleAccessor.java:104)
[error]     at java.lang.reflect.Method.invoke(Method.java:583)
[error]     ...
[error] Failed: Total 2, Failed 1, Errors 0, Passed 1
[error] Failed tests:
[error] 	calc.JUnitStyleTest
"#;

    fn results(text: &str) -> Results {
        let config =
            ide_run::RunConfig { is_test: true, ..crate::runany::shell_config("", std::path::Path::new("/p")) };
        let config =
            ide_run::RunConfig { kind: "sbt".into(), command: "sbt".into(), args: vec!["test".into()], ..config };
        assert!(framework_of(&config).is_some());
        let (mut parser, mut results) = (parser_for(&config), Results::default());
        for line in text.lines() {
            results.apply(parser.feed(line));
        }
        results.apply(parser.end());
        results
    }

    fn node<'a>(r: &'a Results, path: &[&str]) -> Option<&'a Node> {
        (0..).map_while(|i| r.get(i)).find(|n| n.path == path)
    }

    fn counts(r: &Results) -> (u32, u32, u32) {
        let c = r.counts();
        (c.passed, c.failed, c.skipped)
    }

    #[test]
    fn the_three_frameworks_of_a_run_share_one_tree() {
        let r = results(MIXED);
        let own = |path: &[&str]| node(&r, path).and_then(|n| n.own);
        assert_eq!(own(&["CalcSpec", "adds"]), Some(Status::Passed));
        assert_eq!(own(&["CalcSpec", "multiplies"]), Some(Status::Skipped));
        assert_eq!(own(&["calc.AllPassSuite"]), Some(Status::Passed));
        assert_eq!(own(&["calc.MUnitCalc", "ignored"]), Some(Status::Skipped));
        assert_eq!(counts(&r), (7, 3, 2), "sbt's aggregate counts the whole run");

        let scalatest = node(&r, &["FailingSpec", "fails one"]).unwrap();
        assert_eq!(scalatest.own, Some(Status::Failed));
        assert_eq!(scalatest.location, Some(place_of("CalcSpec.scala", 13, true)));
        assert_eq!(scalatest.output.len(), 1, "{:?}", scalatest.output);
        let munit = node(&r, &["calc.MUnitCalc", "fails"]).unwrap();
        assert_eq!(munit.location, Some(place_of("src/test/scala/calc/MUnitCalc.scala", 5, false)));
        assert!(munit.output.iter().any(|l| l == "values are not the same"));
        assert!(!munit.output.iter().any(|l| l.contains("TestFailedException")));
        let junit = node(&r, &["calc.JUnitStyleTest", "fails"]).unwrap();
        assert_eq!(junit.location, Some(place_of("calc/JUnitStyleTest.scala", 8, true)));
        assert_eq!(junit.output[0], "java.lang.AssertionError: expected:<1> but was:<2>");
    }

    fn place_of(path: &str, line: u32, by_name: bool) -> FileTarget {
        FileTarget { path: path.into(), line: Some(line), col: None, by_name }
    }

    #[test]
    fn munit_reports_its_suite_and_in_debug_mode_its_passing_tests() {
        let r = results(MUNIT);
        let suite = node(&r, &["calc.MUnitCalc"]).unwrap();
        assert_eq!((suite.own, suite.ms.map(f64::round)), (Some(Status::Failed), Some(43.)));
        assert!(node(&r, &["calc.MUnitCalc", "adds"]).is_none(), "no line of its own in the default mode");
        assert!(node(&r, &["calc.MUnitCalc", "ignored"]).unwrap().output.is_empty());
        assert_eq!(node(&results(DEBUG), &["calc.MUnitCalc", "adds"]).unwrap().own, Some(Status::Passed));
    }

    #[test]
    fn an_ignored_test_may_come_before_the_header_of_its_suite() {
        let r = results(
            "==> i calc.AddSuite.adds 10 ignored 0.0s\ncalc.AddSuite:\n  + adds 1 0.002s\n\
             [info] Passed: Total 2, Failed 0, Errors 0, Passed 2, Ignored 1",
        );
        assert_eq!(node(&r, &["calc.AddSuite", "adds 10"]).unwrap().own, Some(Status::Skipped));
        assert_eq!(counts(&r), (2, 0, 1));
    }

    #[test]
    fn lists_of_other_tasks_and_library_frames_are_passed_over() {
        let r = results(
            "[info] - unrelated\n[error] Test calc.AddTest.adds10 failed: java.lang.AssertionError: null, took 0.001 sec\n\
             [error]     at org.junit.Assert.fail(Assert.java:89)\n[error]     at calc.AddTest.adds10(Examples.scala:12)",
        );
        assert!(node(&r, &["unrelated"]).is_none());
        assert_eq!(node(&r, &["calc.AddTest", "adds10"]).unwrap().location.as_ref().unwrap().line, Some(12));
        assert_eq!(counts(&results(JUNIT)), (1, 1, 0));
    }

    #[test]
    fn failed_suites_run_again_with_test_only() {
        let paths =
            [vec!["CalcSpec".to_owned(), "a".into()], vec!["calc.MUnit".into(), "b".into()], vec!["CalcSpec".into()]];
        let failed: Vec<&Vec<String>> = paths.iter().collect();
        let of = |args: &[&str]| rerun_args(&args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>(), &failed);
        assert_eq!(of(&["-batch", "test"]).unwrap(), ["-batch", "testOnly *CalcSpec calc.MUnit"]);
        assert_eq!(of(&["core/testOnly calc.X"]).unwrap(), ["core/testOnly *CalcSpec calc.MUnit"]);
        assert_eq!(of(&["run"]), None);
    }

    // sbt 1.11.7 with ScalaTest 3.2.19 specs that have scopes, library frames trimmed.
    const FUN_SPEC: &str = r#"[info] AccountSpec:
[info] Account
[info] + scope info 
[info] - opens
[info]   when overdrawn
[info]   + inner info 
[info]   - rejects *** FAILED ***
[info]     java.lang.RuntimeException: boom
[info] raw line
[info]   raw indented
[info]     at calc.AccountSpec.$anonfun$new$4(More.scala:10)
[info]     ...
[info]     twice
[info]     - closes *** FAILED ***
[info]       org.scalatest.exceptions.TestFailedException was thrown. (More.scala:11)
[info]     +
[info]     - adds
[info] - fails before scope *** FAILED ***
[info]   org.scalatest.exceptions.TestFailedException was thrown. (More.scala:14)
[info]   later
[info]   - works
[info]   empty
[info] Ledger
[info]   when new
[info]   - is blank
"#;
    const WORD_SPEC: &str = r#"[info] ListSpec:
[info] A list
[info]   when empty
[info]   - should have size 0 *** FAILED ***
[info]     org.scalatest.exceptions.TestFailedException was thrown. (More.scala:21)
[info]     + a note 
[info]   - should be ignored !!! IGNORED !!!
[info]   - should be pending (pending)
[info]   - should be canceled !!! CANCELED !!!
[info]     no db (All.scala:19)
[info] A map
[info]   when empty
[info]   - should have size 0
[info] Run completed in 212 milliseconds.
"#;

    /// Every test's path and status, in tree order.
    fn tests(r: &Results) -> Vec<String> {
        fn visit(r: &Results, i: usize, out: &mut Vec<String>) {
            let n = r.get(i).unwrap();
            if n.children.is_empty() {
                out.push(format!("{}: {}", n.path.join(" > "), format!("{:?}", n.own.unwrap()).to_lowercase()));
            }
            n.children.iter().for_each(|&c| visit(r, c, out));
        }
        let mut out = Vec::new();
        r.roots.iter().for_each(|&i| visit(r, i, &mut out));
        out
    }

    #[test]
    fn scalatest_tests_are_under_their_nested_scopes() {
        let r = results(FUN_SPEC);
        let expected = [
            "AccountSpec > Account > opens: passed",
            "AccountSpec > Account > when overdrawn > rejects: failed",
            "AccountSpec > Account > when overdrawn > twice > closes: failed",
            "AccountSpec > Account > when overdrawn > + > adds: passed",
            "AccountSpec > Account > fails before scope: failed",
            "AccountSpec > Account > later > works: passed",
            "AccountSpec > Ledger > when new > is blank: passed",
        ];
        assert_eq!(tests(&r), expected);
        // The names of the next scopes are not a failure's output.
        let rejects = node(&r, &["AccountSpec", "Account", "when overdrawn", "rejects"]).unwrap();
        let output = [
            "    java.lang.RuntimeException: boom",
            "raw line",
            "  raw indented",
            "    at calc.AccountSpec.$anonfun$new$4(More.scala:10)",
            "    ...",
        ];
        assert_eq!(rejects.output, output);
        assert_eq!(rejects.location, Some(place_of("calc/More.scala", 10, true)));
        let closes = node(&r, &["AccountSpec", "Account", "when overdrawn", "twice", "closes"]).unwrap();
        assert_eq!((closes.output.len(), closes.location.clone()), (1, Some(place_of("More.scala", 11, true))));
        assert_eq!(node(&r, &["AccountSpec", "Account", "fails before scope"]).unwrap().output.len(), 1);

        let r = results(WORD_SPEC);
        let expected = [
            "ListSpec > A list > when empty > should have size 0: failed",
            "ListSpec > A list > when empty > should be ignored: skipped",
            "ListSpec > A list > when empty > should be pending: skipped",
            "ListSpec > A list > when empty > should be canceled: skipped",
            "ListSpec > A map > when empty > should have size 0: passed",
        ];
        assert_eq!(tests(&r), expected);
        // A note printed after the failure stays with it.
        let failed = node(&r, &["ListSpec", "A list", "when empty", "should have size 0"]).unwrap();
        assert_eq!(failed.output.last().unwrap(), "    + a note ");
        // Each suite starts without the scopes of the one before.
        let r = results(&format!("{FUN_SPEC}[info] CalcSpec:\n[info] - adds"));
        assert_eq!(node(&r, &["CalcSpec", "adds"]).unwrap().own, Some(Status::Passed));
    }

    #[test]
    fn a_list_in_a_scalatest_failure_is_its_message() {
        let r = results(
            r#"[info] ReportSpec:
[info] Report
[info] - lists *** FAILED ***
[info]   Missing:
[info]   - apples
[info]   - pears (More.scala:26)
[info]   inner
[info]   - works"#,
        );
        assert_eq!(tests(&r), ["ReportSpec > Report > lists: failed", "ReportSpec > Report > inner > works: passed"]);
        let lists = node(&r, &["ReportSpec", "Report", "lists"]).unwrap();
        assert_eq!(lists.output, ["  Missing:", "  - apples", "  - pears (More.scala:26)"]);
        assert_eq!(lists.location, Some(place_of("More.scala", 26, true)));
    }

    #[test]
    fn every_scalatest_message_is_read_to_its_end() {
        let r = results(
            r#"[info] RevSpec:
[info] Outer
[info]   in
[info]   - cause list *** FAILED ***
[info]     java.lang.RuntimeException: top
[info]     at calc.RevSpec.$anonfun$new$6(Rev.scala:14)
[info]     ...
[info]     Cause: java.lang.RuntimeException: Missing:
[info]     - apples
[info]     at calc.RevSpec.$anonfun$new$6(Rev.scala:14)
[info]     ...
[info]   - cancel list !!! CANCELED !!!
[info]     Missing:
[info]     - apples
[info]     - pears (Rev.scala:15)
[info]   - blank *** FAILED ***
[info]     a
[info]     
[info]     at index 2:
[info]     - b (Rev.scala:17)
[info]   - raw list *** FAILED ***
[info]     java.lang.RuntimeException: a
[info] 
[info] - b
[info]     at calc.RevSpec.$anonfun$new$10(Rev.scala:18)
[info]     ...
[info]   - ok"#,
        );
        assert_eq!(
            tests(&r),
            [
                "RevSpec > Outer > in > cause list: failed",
                "RevSpec > Outer > in > cancel list: skipped",
                "RevSpec > Outer > in > blank: failed",
                "RevSpec > Outer > in > raw list: failed",
                "RevSpec > Outer > in > ok: passed",
                "RevSpec > Outer > b: passed"
            ]
        );
        assert_eq!(node(&r, &["RevSpec", "Outer", "in", "cause list"]).unwrap().output.len(), 7);
        let blank = node(&r, &["RevSpec", "Outer", "in", "blank"]).unwrap();
        assert_eq!(blank.output, ["    a", "    ", "    at index 2:", "    - b (Rev.scala:17)"]);
        assert_eq!(blank.location, Some(place_of("Rev.scala", 17, true)));
    }

    #[test]
    fn scalatest_notes_of_several_lines_and_blank_lines_are_no_scopes() {
        let r = results(
            r#"[info] NoteSpec:
[info] Outer
[info] + one
[info] two
[info]   three 
[info] - noted
[info]   + t1
[info] t2 
[info]   in
[info]   + in one
[info] in two 
[info]   - ok
[info] 
[info] - last
[info]   Cause: unknown
[info]   - scoped"#,
        );
        assert_eq!(
            tests(&r),
            [
                "NoteSpec > Outer > noted: passed",
                "NoteSpec > Outer > in > ok: passed",
                "NoteSpec > Outer > last: passed",
                "NoteSpec > Outer > Cause: unknown > scoped: passed"
            ]
        );
    }

    #[test]
    fn a_scalatest_scope_may_be_named_like_a_cause() {
        let r = results(
            r#"[info] ASpec:
[info] Outer
[info] - a *** FAILED ***
[info]   java.lang.RuntimeException: x
[info]   at calc.A.b(A.scala:3)
[info]   ...
[info] - ok
[info]   Cause: unknown
[info]   - scoped"#,
        );
        assert_eq!(
            tests(&r),
            [
                "ASpec > Outer > a: failed",
                "ASpec > Outer > ok: passed",
                "ASpec > Outer > Cause: unknown > scoped: passed"
            ]
        );
    }

    #[test]
    fn a_list_in_a_property_checks_message_is_the_message() {
        let r = results(
            r#"[info] TableSpec:
[info] - table *** FAILED ***
[info]   TestFailedException was thrown during property evaluation. (Проверка.scala:44)
[info]     Message: Missing:
[info]   - apples
[info]     - pears
[info]     Location: (Проверка.scala:45)
[info] - next"#,
        );
        assert_eq!(tests(&r), ["TableSpec > table: failed", "TableSpec > next: passed"]);
        let table = node(&r, &["TableSpec", "table"]).unwrap();
        assert_eq!((table.output.len(), table.location.clone()), (5, Some(place_of("Проверка.scala", 44, true))));
    }

    #[test]
    fn a_scope_follows_a_scalatest_failure_without_a_stack() {
        let r = results(
            r#"[info] LoopSpec:
[info] Retry
[info] - a *** FAILED ***
[info]   calc.LoopSpec$$anon$1: x
[info]   ...
[info]   deep
[info]   - b"#,
        );
        assert_eq!(tests(&r), ["LoopSpec > Retry > a: failed", "LoopSpec > Retry > deep > b: passed"]);
    }

    #[test]
    fn printed_lines_between_a_scope_and_its_tests_are_passed_over() {
        let r = results(
            r#"[info] LoopSpec:
[info] Retry
  - printed
[info]   deep
- printed
[info]   - b"#,
        );
        assert_eq!(tests(&r), ["LoopSpec > Retry > deep > b: passed"]);
    }

    #[test]
    fn a_scalatest_failure_keeps_its_own_place_and_details() {
        let r = results(
            r#"[info] ASpec:
[info] - a *** FAILED ***
[info]   1 did not equal 2 (ASpec.scala:3)
java.lang.RuntimeException: logged
    at calc.Svc.run(Svc.scala:40)
[info] - b"#,
        );
        assert_eq!(node(&r, &["ASpec", "a"]).unwrap().location, Some(place_of("ASpec.scala", 3, true)));
        assert_eq!(node(&r, &["ASpec", "b"]).unwrap().own, Some(Status::Passed));
        // The run stops at the failure.
        let r = results(
            r#"[info] LoopSpec:
[info] Retry
[info] - a *** FAILED ***
[info]   1 did not equal 2 (More.scala:3)"#,
        );
        let failed = node(&r, &["LoopSpec", "Retry", "a"]).unwrap();
        assert_eq!(failed.output, ["  1 did not equal 2 (More.scala:3)"]);
        assert_eq!(failed.location, Some(place_of("More.scala", 3, true)));
    }

    #[test]
    fn scalatest_scopes_are_found_after_other_lines() {
        let cases: [(&[&str], &[&str]); 6] = [
            (&["B", "- b1", "A", "  empty", "- t"], &["B > b1", "A > t"]),
            (&["A", "  empty", "    deeper", "  in", "  - t"], &["A > in > t"]),
            (&["A", "- a", "  + *mark*", "  in", "  - t"], &["A > a", "A > in > t"]),
            (&["A", "  in", "  - a", "  + op", "  - t"], &["A > in > a", "A > + op > t"]),
            (&["A", "application - Started", "- t"], &["A > t"]),
            (&["A", "  +", "  - t"], &["A > + > t"]),
        ];
        for (lines, expected) in cases {
            let text: Vec<String> = ["S:"].iter().chain(lines).map(|l| format!("[info] {l}")).collect();
            let expected: Vec<String> = expected.iter().map(|p| format!("S > {p}: passed")).collect();
            assert_eq!(tests(&results(&text.join("\n"))), expected, "{lines:?}");
        }
    }
}
