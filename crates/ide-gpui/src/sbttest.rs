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
    ST_SUITE = r"^[\w$]+:$";
    ST_TESTS = r"^Tests: succeeded (\d+), failed (\d+), canceled (\d+), ignored (\d+), pending (\d+)$";
    ST_PLACE = r"\(([\w.$-]+\.(?:scala|java|kt)):(\d+)\)\s*$";
    ST_MARKER = r"\s+!!! (\w+) !!!";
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

#[derive(Default)]
pub struct SbtParser {
    /// The test the following lines belong to, until the next test or summary line.
    failure: Option<Vec<String>>,
    located: bool,
    /// The suite MUnit is running; its `+` lines name the test only.
    munit: Option<String>,
    /// The ScalaTest suite of the `- name` lines (its simple class name).
    scalatest: Option<String>,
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
            self.located = at.is_some();
            events.extend(at.map(|at| Event::Location { path: path.clone(), target: place(&at, false) }));
            self.failure = Some(path);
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
            self.failure = Some(path);
            self.located = false;
            return Some(events);
        }
        let m = JUNIT_IGNORE.captures(content)?;
        Some(vec![Event::Result { path: split(&m[1]), status: Status::Skipped, ms: None }])
    }

    /// ScalaTest logs through sbt: the `[info]` prefix keeps a line of an MUnit diff (`- item`) from reading as a test.
    fn scalatest_line(&mut self, line: &str, content: &str) -> Option<Vec<Event>> {
        let logged = line.starts_with("[info]");
        if let (true, Some(name), Some(suite)) = (logged, content.strip_prefix("- "), &self.scalatest) {
            let (status, name) = if name.contains(FAILED) {
                (Status::Failed, name.replace(FAILED, ""))
            } else if ST_MARKER.is_match(name) {
                (Status::Skipped, ST_MARKER.replace(name, "").into_owned())
            } else {
                (Status::Passed, name.to_owned())
            };
            let path = vec![suite.clone(), name.trim().to_owned()];
            if status == Status::Failed {
                self.failure = Some(path.clone());
                self.located = false;
            }
            return Some(vec![Event::Result { path, status, ms: None }]);
        }
        if logged && ST_SUITE.is_match(content) {
            self.scalatest = Some(content.trim_end_matches(':').to_owned());
            return Some(Vec::new());
        }
        if let Some(m) = ST_TESTS.captures(content) {
            let skipped = count(&m, 3).saturating_add(count(&m, 4)).saturating_add(count(&m, 5));
            return Some(vec![Event::Summary { passed: count(&m, 1), failed: count(&m, 2), skipped, ms: None }]);
        }
        if ST_CLOSING.is_match(content) {
            self.scalatest = None;
            return Some(Vec::new());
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
        let before = self.failure.take();
        let found = self
            .munit_line(line, content)
            .or_else(|| self.junit_line(content))
            .or_else(|| self.scalatest_line(line, content))
            .or_else(|| self.sbt_line(content));
        if let Some(events) = found {
            return events;
        }
        // Everything else after a failure is its details.
        let Some(path) = before else { return Vec::new() };
        let mut events = vec![Event::Output { path: path.clone(), line: content.to_owned() }];
        if !self.located {
            let frame = content.trim_start().starts_with("at ");
            let bare = || ST_PLACE.captures(content).filter(|_| !frame).map(|m| place(&m, true));
            if let Some(target) = frame_target(content).or_else(bare) {
                self.located = true;
                events.push(Event::Location { path: path.clone(), target });
            }
        }
        self.failure = Some(path);
        events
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
        (c.passed as u32, c.failed as u32, c.skipped as u32)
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
}
