//! The test results tree of a run. The web version has no host events for tests: each framework parser turns output
//! lines into events (`src/features/run/testing/*.ts`) and `TestResults` folds them into a tree. This is the same
//! model, fed from the host thread that delivers the output, plus the tool window part ([`TestPanel`]).
//! Parsed here: `cargo test` (libtest) and `cargo nextest`, `go test` (plain), pytest, Gradle and Maven, Jest and Vitest,
//! and Ruby (the host's Minitest reporter, Minitest's verbose output).
//! `swift test` (XCTest and Swift Testing, in `swifttest`), PHPUnit and Pest (`phptests`), `dotnet test`
//! (`dotnettests`).

use crate::icons;
use crate::jsrecords;
use crate::links::FileTarget;
use crate::targets::JsTestRunner;
use crate::testcompare::{self, Comparison};
use crate::theme::{self, metrics};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_run::RunConfig;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

const MAX_OUTPUT_LINES: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Passed,
    Failed,
    Skipped,
}

#[derive(Clone, Debug)]
pub enum Event {
    Result {
        path: Vec<String>,
        status: Status,
        ms: Option<f64>,
    },
    SnapshotFailure {
        path: Vec<String>,
    },
    Location {
        path: Vec<String>,
        target: FileTarget,
    },
    Output {
        path: Vec<String>,
        line: String,
    },
    /// The values a failed assertion compared, as the runner reported them.
    Comparison {
        path: Vec<String>,
        comparison: Comparison,
    },
    Summary {
        passed: u32,
        failed: u32,
        skipped: u32,
        ms: Option<f64>,
    },
}

#[derive(Default)]
pub struct Node {
    pub name: String,
    pub path: Vec<String>,
    pub children: Vec<usize>,
    pub own: Option<Status>,
    pub ms: Option<f64>,
    pub location: Option<FileTarget>,
    pub output: Vec<String>,
    pub comparison: Option<Comparison>,
}

#[derive(Default)]
pub struct Results {
    pub(crate) nodes: Vec<Node>,
    snapshot_failures: std::collections::BTreeMap<String, Vec<Vec<String>>>,
    pub(crate) roots: Vec<usize>,
    index: HashMap<Vec<String>, usize>,
    summary: Option<(u32, u32, u32, Option<f64>)>,
    /// The classes the reports show to be Kotest specs: their tests rerun by name, not as methods.
    pub kotest: std::collections::BTreeSet<String>,
    pub version: u64,
    pub finished: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
    pub running: u32,
}

impl Results {
    /// The node at `path`, added with its parents if it is new.
    pub(crate) fn node(&mut self, path: &[String]) -> usize {
        if let Some(&i) = self.index.get(path) {
            return i;
        }
        let i = self.nodes.len();
        self.nodes.push(Node {
            name: path.last().cloned().unwrap_or_default(),
            path: path.to_vec(),
            ..Node::default()
        });
        self.index.insert(path.to_vec(), i);
        if path.len() <= 1 {
            self.roots.push(i);
        } else {
            let parent = self.node(&path[..path.len() - 1]);
            self.nodes[parent].children.push(i);
        }
        i
    }

    pub(crate) fn find(&self, path: &[String]) -> Option<usize> {
        self.index.get(path).copied()
    }

    pub fn get(&self, i: usize) -> Option<&Node> {
        self.nodes.get(i)
    }

    pub fn apply(&mut self, events: Vec<Event>) {
        if events.is_empty() {
            return;
        }
        self.version += 1;
        for e in events {
            match e {
                Event::Result { path, status, ms } => {
                    let n = self.node(&path);
                    let n = &mut self.nodes[n];
                    if n.own != Some(Status::Failed) || status == Status::Failed {
                        n.own = Some(status);
                    }
                    n.ms = ms.or(n.ms);
                }
                Event::Location { path, target } => {
                    let n = self.node(&path);
                    self.nodes[n].location.get_or_insert(target);
                }
                Event::SnapshotFailure { path } => {
                    if let [file, _, ..] = path.as_slice()
                        && !file.is_empty()
                        && !file.starts_with('-')
                        && Path::new(file).components().all(|c| matches!(c, std::path::Component::Normal(_)))
                    {
                        self.snapshot_failures.entry(file.clone()).or_default().push(path);
                    }
                }
                Event::Output { path, line } => {
                    let n = self.node(&path);
                    let out = &mut self.nodes[n].output;
                    if out.len() < MAX_OUTPUT_LINES {
                        out.push(line);
                    }
                }
                // A test may go on after a failure: the first one's values are kept.
                Event::Comparison { path, comparison } => {
                    let n = self.node(&path);
                    self.nodes[n].comparison.get_or_insert(comparison);
                }
                Event::Summary { passed, failed, skipped, ms } => self.summary = Some((passed, failed, skipped, ms)),
            }
        }
    }

    /// The process ended: a test still running did not report.
    pub fn finish(&mut self, code: Option<i32>) {
        self.finished = true;
        self.version += 1;
        for n in &mut self.nodes {
            if n.own == Some(Status::Running) {
                n.own = if n.children.is_empty() {
                    Some(if code == Some(0) { Status::Passed } else { Status::Skipped })
                } else {
                    None
                };
            }
        }
    }

    pub fn status(&self, i: usize) -> Option<Status> {
        let n = &self.nodes[i];
        if n.children.is_empty() {
            return n.own;
        }
        let kids: Vec<Option<Status>> = n.children.iter().map(|&c| self.status(c)).collect();
        if n.own == Some(Status::Failed) || kids.contains(&Some(Status::Failed)) {
            Some(Status::Failed)
        } else if kids.contains(&Some(Status::Running)) {
            Some(Status::Running)
        } else if kids.iter().all(Option::is_none) {
            n.own
        } else if kids.contains(&Some(Status::Passed)) {
            Some(Status::Passed)
        } else {
            Some(Status::Skipped)
        }
    }

    pub fn duration(&self, i: usize) -> Option<f64> {
        let n = &self.nodes[i];
        n.ms.or_else(|| {
            let kids: Vec<f64> = n.children.iter().filter_map(|&c| self.duration(c)).collect();
            (!kids.is_empty()).then(|| kids.iter().sum())
        })
    }

    /// A node's output followed by its descendants': a group shows the output of its tests.
    pub fn output(&self, i: usize) -> Vec<String> {
        let n = &self.nodes[i];
        n.output.iter().cloned().chain(n.children.iter().flat_map(|&c| self.output(c))).collect()
    }

    pub fn counts(&self) -> Counts {
        let mut c = Counts::default();
        for n in self.nodes.iter().filter(|n| n.children.is_empty()) {
            match n.own {
                Some(Status::Passed) => c.passed += 1,
                Some(Status::Failed) => c.failed += 1,
                Some(Status::Skipped) => c.skipped += 1,
                Some(Status::Running) => c.running += 1,
                None => {}
            }
        }
        if let Some((p, f, s, _)) = self.summary {
            (c.passed, c.failed, c.skipped) = (c.passed.max(p), c.failed.max(f), c.skipped.max(s));
        }
        c
    }

    pub fn total_ms(&self) -> Option<f64> {
        self.summary.and_then(|s| s.3).or_else(|| {
            let d: Vec<f64> = self.roots.iter().filter_map(|&r| self.duration(r)).collect();
            (!d.is_empty()).then(|| d.iter().sum())
        })
    }

    /// The last result of a gutter target: failed when any test whose path ends with `path` failed, else passed.
    pub fn state_of(&self, path: &[String]) -> Option<Status> {
        self.state_where(|p| p.ends_with(path) || crate::python::pytest_group_of(p, path))
    }

    /// The last result of the tests `covers` accepts: failed when any of them failed, else passed.
    pub fn state_where(&self, covers: impl Fn(&[String]) -> bool) -> Option<Status> {
        let mut passed = false;
        for n in self.nodes.iter().filter(|n| n.children.is_empty() && covers(&n.path)) {
            match n.own {
                Some(Status::Failed) => return Some(Status::Failed),
                Some(Status::Passed) => passed = true,
                _ => {}
            }
        }
        passed.then_some(Status::Passed)
    }

    /// The last result of the Minitest tests whose `Class#method` name `names` matches. Other files have groups of
    /// the same name, so a result located in another file than `file` is not theirs.
    pub fn minitest_state(&self, names: &Regex, file: &Path) -> Option<Status> {
        self.state_where(|path| {
            crate::minitest::covers(names, path)
                && self
                    .find(path)
                    .and_then(|i| self.nodes[i].location.as_ref())
                    .is_none_or(|at| file.ends_with(&at.path) || Path::new(&at.path).ends_with(file))
        })
    }

    pub fn failed_paths(&self) -> Vec<Vec<String>> {
        self.nodes
            .iter()
            .filter(|n| n.children.is_empty() && n.own == Some(Status::Failed))
            .map(|n| n.path.clone())
            .collect()
    }

    /// Each file gets its own name filter so tests with the same titles in other files keep their snapshots. Vitest
    /// selects files by part of their path (case aside), so a file whose path is part of another's of the run (`a.test.ts`
    /// of `data.test.ts`) is refused: that file's snapshots would change too.
    fn snapshot_runs(&self, config: &RunConfig) -> Result<std::collections::VecDeque<RunConfig>, String> {
        let Some(report) = js_report(config).filter(|_| self.finished && !self.snapshot_failures.is_empty()) else {
            return Ok(Default::default());
        };
        if report != jsrecords::JEST_REPORT {
            let files: Vec<String> = self.roots.iter().filter_map(|&r| self.nodes[r].path.first()).cloned().collect();
            for failed in self.snapshot_failures.keys() {
                let part = failed.to_lowercase();
                let others: Vec<&str> = files
                    .iter()
                    .filter(|f| *f != failed && f.to_lowercase().contains(&part))
                    .map(String::as_str)
                    .collect();
                if !others.is_empty() {
                    return Err(format!(
                        "Snapshots were not updated: Vitest selects test files by part of their path, so updating {failed} \
                         would also update {}.",
                        others.join(", ")
                    ));
                }
            }
        }
        Ok(self
            .snapshot_failures
            .values()
            .filter_map(|paths| {
                let failed: Vec<&Vec<String>> = paths.iter().filter(|p| !p.is_empty()).collect();
                Some(RunConfig { args: js_file_args(config, &failed)?, ..config.clone() })
            })
            .collect())
    }

    /// Visible rows in tree order: (node, depth). Groups hide when none of their tests pass the filters.
    pub fn rows(&self, show_passed: bool, show_ignored: bool, collapsed: &HashSet<usize>) -> Vec<(usize, usize)> {
        fn keep(r: &Results, i: usize, sp: bool, si: bool) -> bool {
            let n = &r.nodes[i];
            if n.children.is_empty() {
                (sp || n.own != Some(Status::Passed)) && (si || n.own != Some(Status::Skipped))
            } else {
                // A suite whose set-up or tear-down failed shows even when all its tests are hidden.
                n.own == Some(Status::Failed) || n.children.iter().any(|&c| keep(r, c, sp, si))
            }
        }
        fn walk(
            r: &Results,
            i: usize,
            depth: usize,
            sp: bool,
            si: bool,
            collapsed: &HashSet<usize>,
            out: &mut Vec<(usize, usize)>,
        ) {
            if !keep(r, i, sp, si) {
                return;
            }
            out.push((i, depth));
            if !collapsed.contains(&i) {
                for &c in &r.nodes[i].children {
                    walk(r, c, depth + 1, sp, si, collapsed, out);
                }
            }
        }
        let mut out = Vec::new();
        for &r in &self.roots {
            walk(self, r, 0, show_passed, show_ignored, collapsed, &mut out);
        }
        out
    }

    pub fn groups(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.nodes.len()).filter(|&i| !self.nodes[i].children.is_empty())
    }
}

/// `850 ms`, `1.25 s`, `2 m 5 s`.
pub fn format_duration(ms: f64) -> String {
    if ms < 1000. {
        return format!("{} ms", ms.round());
    }
    if ms < 60_000. {
        let text = format!("{:.*}", if ms < 10_000. { 2 } else { 1 }, ms / 1000.);
        return format!("{} s", text.trim_end_matches('0').trim_end_matches('.'));
    }
    let s = (ms / 1000.).round() as u64;
    format!("{} m {} s", s / 60, s % 60)
}

fn seconds(text: &str) -> Option<f64> {
    text.trim_end_matches('s').parse::<f64>().ok().map(|s| (s * 1000.).round())
}

static RUNNING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s+Running (?:unittests )?(\S+) \(.+\)$").unwrap());
static DOCTESTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*Doc-tests (\S+)").unwrap());
static TEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^test (.+?) \.\.\. (ok|FAILED|ignored|bench)(?:,.*?|(:.*?))?(?:\s+<([\d.]+s)>)?$").unwrap()
});
/// What libtest appends to the name of a test that isn't run plainly; `cargo bench` pads the names to one width before.
static TEST_MODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s*(?: - (?:should panic|compile fail|compile))?$").unwrap());
/// A doctest's name: `src/lib.rs - Inv::new (line 15) - compile`.
static DOCTEST_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?) - (.* \(line (\d+)\).*)$").unwrap());
/// criterion: `Benchmarking fib 10: Analyzing`, and the result line, whose name is on a line of its own when long.
static CRITERION_STEP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Benchmarking (.+?)(?:: (?:Warming up|Collecting|Analyzing).*)?$").unwrap());
static CRITERION_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\S.*?)?\s+time:\s+\[.+\]").unwrap());
static FAILURE_HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^---- (.+?) (?:stdout|stderr) ----$").unwrap());
static PANIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"panicked at (?:'.*', |".*", )?(\S.*?):(\d+):(\d+)"#).unwrap());
static SUMMARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;.*?(?:finished in ([\d.]+s))?$",
    )
    .unwrap()
});
/// Status, duration, stress iteration, counter, binary id, test name. The status of a last attempt that failed is
/// worded as that of one about to be retried; only its counter has digits (`(3/8)`, not `(───)`).
static NEXTEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^\s*(TRY \d+ [A-Z+]+(?: \d+)?|SKIP|PASS|LEAK|TIMEOUT-PASS|SLOW(?: \+ LEAK|\+TMPASS)?|FLAKY \d+/\d+",
        r"|FAIL(?: \+ LEAK)?|LEAK-FAIL|XFAIL|TIMEOUT|SIG[A-Z\d]+|ABORT(?: SIG \d+)?|FLKY-FL \d+/\d+)",
        r"\s+\[\s*([\d.]+s)?\]\s+(?:\[\s*\d+(?:/\d+)?\]\s+)?(?:\(([^)]*)\)\s+)?(\S+)\s+(.+)$"
    ))
    .unwrap()
});
static NEXTEST_PASSED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:(?:TRY \d+ )?PASS|LEAK|TIMEOUT-PASS|SLOW.*|FLAKY.*)$").unwrap());
/// Follows the `TRY 2 PASS` of a test with `flaky-result = "fail"`.
static NEXTEST_FLAKY_FAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*- test configured to fail if flaky$").unwrap());
/// Lines about a test still running, or a setup script: no result, and no output of a failure either.
static NEXTEST_NOTICE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:TRY \d+ SLOW|SLOW|TERMINATING|SETUP [A-Z]+)\s+\[").unwrap());
/// nextest's last line: `Summary [   0.032s] 9 tests run: 8 passed, 1 failed, 1 skipped`, `3/8 tests run` after a
/// failure that stopped the run; a stress run counts iterations instead.
static NEXTEST_SUMMARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*Summary \[\s*([\d.]+)s\]\s+\d+(?:/\d+)? (?:tests? run: (.+)|stress run .+)$").unwrap()
});
static NEXTEST_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+) (passed|failed|exec failed|timed out)\b").unwrap());
pub(crate) static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").unwrap());

/// `cargo test` (libtest) and `cargo nextest` output, line by line.
#[derive(Default)]
pub struct CargoParser {
    suite: Option<String>,
    /// The criterion benchmark being measured.
    bench: Option<String>,
    failure: Option<Vec<String>>,
    totals: (u32, u32, u32, f64),
    /// nextest printed its summary: the failures it repeats after it have no output of their own.
    summarised: bool,
    /// The test of nextest's last result line.
    reported: Option<Vec<String>>,
}

impl CargoParser {
    /// A test's node: under its file for a doctest, whose name keeps its `::`.
    fn path(&self, name: &str) -> Vec<String> {
        if self.suite.as_ref().is_some_and(|s| s.starts_with("Doc-tests "))
            && let Some(m) = DOCTEST_NAME.captures(name)
        {
            return self.suite.iter().cloned().chain([m[1].to_owned(), m[2].to_owned()]).collect();
        }
        let name = TEST_MODE.replace(name, "");
        self.suite.iter().cloned().chain(name.split("::").map(str::to_owned)).collect()
    }

    pub fn feed(&mut self, line: &str) -> Vec<Event> {
        let mut out = Vec::new();
        if let Some(m) = RUNNING.captures(line) {
            self.suite = Some(m[1].to_owned());
            self.failure = None;
        } else if let Some(m) = DOCTESTS.captures(line) {
            self.suite = Some(format!("Doc-tests {}", &m[1]));
            self.failure = None;
        } else if let Some(m) = TEST.captures(line) {
            let status = match &m[2] {
                "ok" | "bench" => Status::Passed,
                "FAILED" => Status::Failed,
                _ => Status::Skipped,
            };
            let path = self.path(&m[1]);
            out.push(Event::Result { path: path.clone(), status, ms: m.get(4).and_then(|d| seconds(d.as_str())) });
            if let Some(bench) = m.get(3) {
                out.push(Event::Output { path: path.clone(), line: format!("bench{}", bench.as_str()) });
            }
            // A doctest's panic location is in the code rustdoc generated: its place is the code block.
            let doctest = path.len() == 3 && path[0].starts_with("Doc-tests ");
            if let Some(d) = DOCTEST_NAME.captures(&m[1]).filter(|_| doctest) {
                let target = FileTarget { path: d[1].to_owned(), line: d[3].parse().ok(), col: None, by_name: false };
                out.push(Event::Location { path, target });
            }
        } else if let Some(m) = FAILURE_HEADER.captures(line) {
            self.failure = Some(self.path(&m[1]));
        } else if let Some(m) = SUMMARY.captures(line) {
            self.failure = None;
            let n = |i: usize| m[i].parse::<u32>().unwrap_or(0);
            self.totals.0 += n(1);
            self.totals.1 += n(2);
            self.totals.2 += n(3);
            self.totals.3 += m.get(4).and_then(|d| seconds(d.as_str())).unwrap_or(0.);
            out.push(Event::Summary {
                passed: self.totals.0,
                failed: self.totals.1,
                skipped: self.totals.2,
                ms: Some(self.totals.3),
            });
        } else if let Some(m) = CRITERION_TIME.captures(line) {
            let name = m.get(1).map(|n| n.as_str().trim().to_owned()).or_else(|| self.bench.take());
            if let Some(name) = name {
                let path = self.path(&name);
                out.push(Event::Result { path: path.clone(), status: Status::Passed, ms: None });
                out.push(Event::Output { path, line: line.trim().to_owned() });
            }
            self.bench = None;
        } else if let Some(m) = CRITERION_STEP.captures(line) {
            if self.bench.as_deref() != Some(&m[1]) {
                out.push(Event::Result { path: self.path(&m[1]), status: Status::Running, ms: None });
            }
            self.bench = Some(m[1].to_owned());
        } else if let Some(m) = NEXTEST.captures(line) {
            let status = match &m[1] {
                "SKIP" => Status::Skipped,
                passed if NEXTEST_PASSED.is_match(passed) => Status::Passed,
                _ => Status::Failed,
            };
            let counted = m.get(3).is_some_and(|c| c.as_str().contains(|c: char| c.is_ascii_digit()));
            let will_retry = m[1].starts_with("TRY") && status == Status::Failed && !self.summarised && !counted;
            let path: Vec<String> =
                std::iter::once(m[4].to_owned()).chain(m[5].split("::").map(str::to_owned)).collect();
            // The captured output nextest prints for a failure follows its FAIL line.
            self.failure = (status == Status::Failed && !self.summarised).then(|| path.clone());
            self.reported = Some(path.clone());
            if !will_retry {
                out.push(Event::Result { path, status, ms: m.get(2).and_then(|d| seconds(d.as_str())) });
            }
        } else if NEXTEST_NOTICE.is_match(line) {
            self.failure = None;
        } else if let Some(path) = self.reported.clone().filter(|_| NEXTEST_FLAKY_FAIL.is_match(line)) {
            out.push(Event::Result { path, status: Status::Failed, ms: None });
        } else if let Some(m) = NEXTEST_SUMMARY.captures(line) {
            self.failure = None;
            self.summarised = true;
            let (mut passed, mut failed) = (0u32, 0u32);
            for c in m.get(2).iter().flat_map(|counts| NEXTEST_COUNT.captures_iter(counts.as_str())) {
                let count = if &c[2] == "passed" { &mut passed } else { &mut failed };
                *count = count.saturating_add(c[1].parse().unwrap_or(0));
            }
            // nextest's skipped also counts the tests a name filter left out: only SKIP lines count.
            let ms = m[1].parse::<f64>().ok().map(|s| s * 1000.);
            out.push(Event::Summary { passed, failed, skipped: 0, ms });
        } else if let Some(path) = self.failure.clone() {
            if line.starts_with("failures:") {
                self.failure = None;
            } else {
                if let Some(p) = PANIC.captures(line) {
                    let target = FileTarget {
                        path: p[1].to_owned(),
                        line: p[2].parse().ok(),
                        col: p[3].parse().ok(),
                        by_name: false,
                    };
                    out.push(Event::Location { path: path.clone(), target });
                }
                out.push(Event::Output { path, line: line.to_owned() });
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framework {
    Cargo,
    Go,
    Pytest,
    Jvm,
    /// ScalaTest, MUnit and JUnit tests run through sbt.
    Sbt,
    Js,
    /// `node --test`, Mocha and Jasmine: read from the records of the IDE's reporter (`jsrecords`).
    NodeTest,
    Mocha,
    Jasmine,
    /// `python -m unittest` / `-m doctest` through the IDE's reporters (`crate::python::RecordsParser`).
    Records,
    Ruby,
    Swift,
    Xcode,
    Cpp(crate::cpptests::CppFramework),
    /// PHPUnit and Pest.
    Php,
    Dotnet,
    /// The Unity Test Runner: its results come as events of the Editor (`run::unity`), not from the output.
    Unity,
}

static GO_TEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bgo\s+test\b").unwrap());
static JS_TOOL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(jest|vitest|npm|pnpm|yarn|bun|npx|deno)\b").unwrap());
static JVM_TOOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(gradlew?|mvnw?)\b").unwrap());
static SBT_TOOL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[/\\\s])sbtx?(\.cmd|\.bat|\.sh)?(\s|$)").unwrap());
static PYTEST_TOOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bpytest\b").unwrap());
static NODE_TEST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|[\s/\\])(node|tsx)(\.exe)?(\s+-\S*)*\s+--test(\s|$)").unwrap());
static MOCHA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[\s/\\])_?mocha(\.cmd|\.js)?(\s|$)").unwrap());
static JASMINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[\s/\\])jasmine(\.cmd|\.js)?(\s|$)").unwrap());

/// The test framework of a run (`frameworkFor` of the web, for the parsers that exist here).
pub fn framework_of(config: &RunConfig) -> Option<Framework> {
    if config.kind == "python" {
        if crate::python::reports_records(config) {
            return Some(Framework::Records);
        }
        // A script can itself live under a pytest directory or accept a runner name.
        let executable = config.command.rsplit(['/', '\\']).next().unwrap_or_default();
        let pytest = matches!(executable, "pytest" | "pytest.exe")
            || config
                .args
                .iter()
                .take_while(|a| a.starts_with('-') && *a != "--" && *a != "-c")
                .position(|a| a == "-m")
                .is_some_and(|i| config.args.get(i + 1).is_some_and(|module| module == "pytest"));
        let django = config.args.windows(2).any(|w| w[0].ends_with("manage.py") && w[1] == "test");
        return (pytest || (config.is_test && !django)).then_some(Framework::Pytest);
    }
    let cmd = std::iter::once(config.command.as_str())
        .chain(config.args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    if config.kind == "xcode-test" {
        return Some(Framework::Xcode);
    }
    if config.kind == crate::run::unity::TEST {
        return Some(Framework::Unity);
    }
    if crate::swifttest::is_test_run(config) {
        return Some(Framework::Swift);
    }
    if crate::phptests::is_test_run(config) {
        return Some(Framework::Php);
    }
    if crate::dotnettests::is_test_run(config) {
        return Some(Framework::Dotnet);
    }
    let runner = config.extras.test_runner.as_deref().and_then(crate::cpptests::CppFramework::from_runner);
    let ctest = std::path::Path::new(&config.command).file_stem().is_some_and(|s| s == "ctest");
    if let Some(f) = runner.or(ctest.then_some(crate::cpptests::CppFramework::Ctest)) {
        return Some(Framework::Cpp(f));
    }
    // A `package.json` script names its runner only in package.json: detection records it.
    let js_runner = config.extras.test_runner.as_deref();
    if js_runner == Some("node-test") || NODE_TEST.is_match(&cmd) {
        return Some(Framework::NodeTest);
    }
    if js_runner == Some("mocha") || MOCHA.is_match(&cmd) {
        return Some(Framework::Mocha);
    }
    if js_runner == Some("jasmine") || JASMINE.is_match(&cmd) {
        return Some(Framework::Jasmine);
    }
    match config.kind.as_str() {
        "cargo" => return Some(Framework::Cargo),
        // A `rustc --test` binary prints libtest's output, as `cargo test` relays it.
        "rustc" => return config.is_test.then_some(Framework::Cargo),
        "npm" | "deno" | "bun" => return Some(Framework::Js),
        "pytest" => return Some(Framework::Pytest),
        "go" => return Some(Framework::Go),
        "gradle" | "maven" | "junit" => return Some(Framework::Jvm),
        "sbt" => return Some(Framework::Sbt),
        "unittest" | "doctest" => return Some(Framework::Records),
        "ruby" | "rake" | "rspec" => return Some(Framework::Ruby),
        // Builds, installs and starts an app: Gradle runs no tests there.
        "android" => return None,
        _ => {}
    }
    if cmd.contains("cargo") && cmd.split_whitespace().any(|a| matches!(a, "test" | "nextest" | "t")) {
        Some(Framework::Cargo)
    } else if JS_TOOL.is_match(&cmd) {
        Some(Framework::Js)
    } else if PYTEST_TOOL.is_match(&cmd) {
        Some(Framework::Pytest)
    } else if GO_TEST.is_match(&cmd) {
        Some(Framework::Go)
    } else if SBT_TOOL.is_match(&cmd) {
        Some(Framework::Sbt)
    } else if JVM_TOOL.is_match(&cmd) {
        Some(Framework::Jvm)
    } else {
        None
    }
}

/// `go test` prints a line per test only with `-v`; without it a passing package is the only node in the tree.
/// Minitest likewise (`TESTOPTS=-v` through Rake): the verbose lines are what a run without the host's reporter
/// (a terminal, an old Minitest) is read from. Catch2 reports through its TeamCity reporter and doctest with durations.
pub fn with_reporting(mut config: RunConfig) -> RunConfig {
    match framework_of(&config) {
        Some(Framework::Pytest) => return crate::python::pytest_verbose(config),
        Some(Framework::Records) => return crate::python::with_reporter(config),
        Some(Framework::Ruby) if config.is_test && !is_rspec(&config) => return ruby_verbose(config),
        Some(Framework::Php) => return crate::phptests::with_teamcity(config),
        _ => {}
    }
    if framework_of(&config) == Some(Framework::Swift) {
        return crate::swifttest::with_event_stream(config);
    }
    if let Some(Framework::Cpp(f)) = framework_of(&config) {
        config.args = crate::cpptests::reporting_args(f, &config.args);
        return config;
    }
    if let Some(runner) = records_runner(&config) {
        jsrecords::with_reporting(runner, &mut config.env);
    }
    let go_test = framework_of(&config) == Some(Framework::Go) && config.args.first().is_some_and(|a| a == "test");
    let tool_args = config.args.iter().take_while(|a| !matches!(a.as_str(), "-args" | "--args" | "--"));
    let verbose = |a: &String| {
        let a = a.strip_prefix('-').filter(|a| a.starts_with('-')).unwrap_or(a);
        a == "-v" || a == "-json" || a.starts_with("-v=")
    };
    if go_test && !tool_args.clone().any(verbose) {
        config.args.insert(1, "-v".into());
    }
    // Gradle skips an up-to-date test task, and the Kotest filters are environment, no task input:
    // a test run cleans its test tasks' results first and bypasses the build cache, so its tests always run.
    let gradle = framework_of(&config) == Some(Framework::Jvm)
        && std::path::Path::new(&config.command)
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("gradle"));
    if gradle && (config.is_test || config.args.iter().any(|a| a == "--tests")) {
        let mut args = Vec::with_capacity(config.args.len() + 1);
        for (i, arg) in config.args.iter().enumerate() {
            let (module, name) = arg.rsplit_once(':').unwrap_or(("", arg));
            let task = !arg.starts_with('-') && !(i > 0 && GRADLE_VALUE_FLAGS.contains(&config.args[i - 1].as_str()));
            if task && (name == "test" || name.ends_with("Test")) && !name.starts_with("clean") {
                let mut chars = name.chars();
                let upper: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
                let clean = if arg.contains(':') { format!("{module}:clean{upper}") } else { format!("clean{upper}") };
                if !config.args.contains(&clean) {
                    args.push(clean);
                }
            }
            args.push(arg.clone());
        }
        let kotest = config.env.keys().any(|k| k.starts_with("kotest_filter_"));
        if kotest && !args.iter().any(|a| a == "--no-build-cache") {
            args.push("--no-build-cache".into());
        }
        config.args = args;
    }
    config
}

/// Kotest reads each filter variable as one regular expression: several patterns are alternatives.
fn alternatives(patterns: Vec<String>) -> String {
    match patterns.len() {
        1 => patterns.into_iter().next().unwrap_or_default(),
        _ => format!("({})", patterns.join("|")),
    }
}

/// Gradle options whose value is the next argument, not a task.
const GRADLE_VALUE_FLAGS: &[&str] = &["--tests", "-x", "--exclude-task", "-p", "--project-dir", "--init-script", "-I"];

/// Whether a run's output has tests this module can read.
pub fn recognised(config: &RunConfig) -> bool {
    match framework_of(config) {
        Some(Framework::Cargo) if config.kind == "rustc" => true,
        Some(Framework::Cargo) => {
            let cmd = std::iter::once(config.command.as_str()).chain(config.args.iter().map(String::as_str));
            cmd.into_iter().any(|a| matches!(a, "test" | "nextest" | "t" | "bench"))
        }
        // A Ruby script or `rake build` has no tests.
        Some(Framework::Ruby) => config.is_test,
        other => other.is_some(),
    }
}

/// What starts the runner's JSON report line on stdout, which the console hides ([`with_report`]).
pub fn js_report(config: &RunConfig) -> Option<&'static str> {
    if framework_of(config) != Some(Framework::Js) {
        return None;
    }
    let args = || config.args.iter().map(String::as_str);
    if args().any(|a| a == "--json") {
        Some(jsrecords::JEST_REPORT)
    } else if args().any(|a| a == "--reporter=json") {
        Some(jsrecords::VITEST_REPORT)
    } else {
        None
    }
}

/// The Jest or Vitest a JS run starts: the gutter's runner, `npx jest …`, or a `package.json` script that is the
/// runner alone (`jest`, `OPENIDEA_FAIL=1 vitest run`), read from the package in the run's folder.
fn js_runner(config: &RunConfig, root: Option<&Path>) -> Option<JsTestRunner> {
    if let Some(name) = config.extras.test_runner.as_deref() {
        return JsTestRunner::named(name);
    }
    let program = std::path::Path::new(&config.command).file_stem()?.to_string_lossy().into_owned();
    let mut args = config.args.iter().map(String::as_str);
    let script = match program.as_str() {
        "npx" | "bunx" => return JsTestRunner::named(args.next()?),
        "pnpm" | "yarn" if config.args.first().is_some_and(|a| a == "exec") => {
            return JsTestRunner::named(config.args.get(1)?);
        }
        "npm" | "pnpm" | "yarn" | "bun" => match args.next()? {
            "run" | "run-script" => args.next()?,
            "test" | "t" if program != "bun" => "test",
            _ => return None,
        },
        other => return JsTestRunner::named(other),
    };
    let dir = run_dir(config.cwd.as_deref(), root)?;
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("package.json")).ok()?).ok()?;
    let script = json["scripts"][script].as_str()?;
    // Only a single invocation can receive the reporter options safely.
    if script.contains(['&', '|', ';', '<', '>', '`', '(', '\n', '\r']) {
        return None;
    }
    crate::targets::script_runner(script)
}

/// A Jest or Vitest run prints its own JSON report on stdout for the test tree, the console keeping its usual output:
/// `--json --testLocationInResults` (Jest prints the rest to stderr), `--reporter=default --reporter=json` (Vitest);
/// after `--` for a `package.json` script. `dotnet test` writes a TRX report. `root` is the project's, for a script's
/// package and `global.json`.
pub fn with_report(mut config: RunConfig, root: Option<&std::path::Path>) -> RunConfig {
    if framework_of(&config) == Some(Framework::Dotnet) {
        let dir = run_dir(config.cwd.as_deref(), root);
        return crate::dotnettests::with_report(config, dir.as_deref());
    }
    if framework_of(&config) != Some(Framework::Js) || js_report(&config).is_some() {
        return config;
    }
    let extra: &[&str] = match js_runner(&config, root) {
        Some(JsTestRunner::Jest) => &["--json", "--testLocationInResults"],
        Some(JsTestRunner::Vitest) => &["--reporter=default", "--reporter=json"],
        _ => return config,
    };
    config.args = append_script_args(&config.command, &config.args, extra.iter().map(|a| (*a).to_owned()).collect());
    config
}

/// The runner whose results come as records (`jsrecords`), whose lines the console hides.
pub fn records_runner(config: &RunConfig) -> Option<jsrecords::Runner> {
    match framework_of(config)? {
        Framework::NodeTest => Some(jsrecords::Runner::NodeTest),
        Framework::Mocha => Some(jsrecords::Runner::Mocha),
        Framework::Jasmine => Some(jsrecords::Runner::Jasmine),
        _ => None,
    }
}

pub trait LineParser: Send {
    /// The folder the run works in (absolute), for a parser whose input names files absolutely.
    fn set_cwd(&mut self, _cwd: &str) {}
    fn feed(&mut self, line: &str) -> Vec<Event>;
    /// A line of stdout or stderr; most parsers read both.
    fn feed_from(&mut self, _stderr: bool, line: &str) -> Vec<Event> {
        self.feed(line)
    }
    fn end(&mut self) -> Vec<Event> {
        Vec::new()
    }
}

/// For results that do not come from the output.
struct NoParser;

impl LineParser for NoParser {
    fn feed(&mut self, _: &str) -> Vec<Event> {
        Vec::new()
    }
}

impl LineParser for CargoParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        CargoParser::feed(self, line)
    }
}

pub fn parser_for(config: &RunConfig) -> Box<dyn LineParser> {
    parser_in(config, config.cwd.as_ref().map(|c| c.0.to_path_buf()))
}

/// The parser of a run that works in `dir`.
pub fn parser_in(config: &RunConfig, dir: Option<PathBuf>) -> Box<dyn LineParser> {
    match framework_of(config) {
        Some(Framework::Go) => Box::<GoParser>::default(),
        Some(Framework::Pytest) => Box::<PytestParser>::default(),
        Some(Framework::Jvm) => Box::<JvmParser>::default(),
        Some(Framework::Sbt) => Box::<crate::sbttest::SbtParser>::default(),
        Some(Framework::Js) if js_report(config).is_some() => {
            let flag = config.args.iter().rposition(|a| a == "-t" || a == "--testNamePattern");
            let inline = config.args.iter().rev().find_map(|a| a.strip_prefix("--testNamePattern="));
            let filter = flag.and_then(|i| config.args.get(i + 1)).map(String::as_str).or(inline);
            Box::new(jsrecords::ReportParser::new(filter))
        }
        Some(Framework::Js) => Box::<JsParser>::default(),
        Some(Framework::NodeTest | Framework::Mocha | Framework::Jasmine) => Box::<jsrecords::RecordsParser>::default(),
        Some(Framework::Records) => Box::<crate::python::RecordsParser>::default(),
        Some(Framework::Ruby) => Box::<RubyParser>::default(),
        Some(Framework::Xcode) => Box::new(crate::run::xcresult::Console),
        Some(Framework::Swift) => Box::new(crate::swifttest::TestParser::new(dir)),
        Some(Framework::Cpp(f)) => crate::cpptests::parser(f),
        Some(Framework::Php) => Box::<crate::phptests::PhpParser>::default(),
        Some(Framework::Dotnet) => Box::<crate::dotnettests::TrxParser>::default(),
        Some(Framework::Unity) => Box::new(NoParser),
        _ => Box::<CargoParser>::default(),
    }
}

/// `1.2 s`, `(5 ms)`, `0.00s`, `1m 3s` in milliseconds.
pub fn duration_ms(text: &str) -> Option<f64> {
    static PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)\s*(ms|s|sec|m|min)\b").unwrap());
    let mut total = None;
    for m in PART.captures_iter(text.trim_matches(['(', ')', ' '])) {
        let v: f64 = m[1].parse().ok()?;
        *total.get_or_insert(0.) += match &m[2] {
            "ms" => v,
            "m" | "min" => v * 60_000.,
            _ => v * 1000.,
        };
    }
    total.map(|t: f64| (t * 1000.).round() / 1000.)
}

fn target(path: &str, line: &str, col: Option<&str>, by_name: bool) -> FileTarget {
    FileTarget { path: path.to_owned(), line: line.parse().ok(), col: col.and_then(|c| c.parse().ok()), by_name }
}

fn result(path: Vec<String>, status: Status, ms: Option<f64>) -> Event {
    Event::Result { path, status, ms }
}

// --- go test (plain and -v) ---

static GO_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^=== (?:RUN|CONT|PAUSE)\s+(\S+)").unwrap());
static GO_RESULT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*--- (PASS|FAIL|SKIP): (\S+) \(([\d.]+s)\)").unwrap());
static GO_PKG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(ok|FAIL)\s+(\S+)\s+(?:\(cached\)|([\d.]+s)|\[[^\]]+\])").unwrap());
/// A benchmark's result line: `BenchmarkSum/small-4   10   45.50 ns/op` (the `-4` is GOMAXPROCS), its metrics
/// value-and-unit pairs of any unit (`b.ReportMetric` can replace `ns/op`).
static GO_BENCH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(Benchmark\S*?)(?:-\d+)?\s+\d+(?:\s+[-+]?[\d.]+(?:[eE][-+]?\d+)?\s+\S+)+\s*$").unwrap()
});
/// The test whose output follows, when it changes without a RUN or CONT line.
static GO_SWITCH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^=== (?:NAME {2}(\S+)$|ATTR {2}(\S+) \S|ARTIFACTS (\S+) \S)").unwrap());
static GO_LOCATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s+([\w.-]+\.go):(\d+):").unwrap());

/// Results come per package and the package name is only in the closing `ok` / `FAIL` line: events wait for it.
#[derive(Default)]
pub struct GoParser {
    buffer: Vec<Event>,
    current: Option<Vec<String>>,
    totals: (u32, u32, u32),
    located: HashSet<String>,
}

impl GoParser {
    fn flush(&mut self, pkg: Option<&str>) -> Vec<Event> {
        self.current = None;
        self.located.clear();
        std::mem::take(&mut self.buffer)
            .into_iter()
            .map(|mut e| {
                if let (
                    Some(pkg),
                    Event::Result { path, .. } | Event::Location { path, .. } | Event::Output { path, .. },
                ) = (pkg, &mut e)
                {
                    path.insert(0, pkg.to_owned());
                }
                e
            })
            .collect()
    }
}

impl LineParser for GoParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        if let Some(m) = GO_RUN.captures(line) {
            self.current = Some(m[1].split('/').map(str::to_owned).collect());
        } else if let Some(m) = GO_SWITCH.captures(line) {
            self.current =
                m.iter().skip(1).flatten().next().map(|t| t.as_str().split('/').map(str::to_owned).collect());
        } else if let Some(m) = GO_RESULT.captures(line) {
            let status = match &m[1] {
                "PASS" => Status::Passed,
                "FAIL" => Status::Failed,
                _ => Status::Skipped,
            };
            let path: Vec<String> = m[2].split('/').map(str::to_owned).collect();
            self.buffer.push(result(path.clone(), status, duration_ms(&m[3])));
            if path.len() == 1 {
                match status {
                    Status::Passed => self.totals.0 += 1,
                    Status::Failed => self.totals.1 += 1,
                    _ => self.totals.2 += 1,
                }
            }
            self.current = Some(path);
        } else if let Some(m) = GO_BENCH.captures(line) {
            let path: Vec<String> = m[1].split('/').map(str::to_owned).collect();
            self.buffer.push(result(path.clone(), Status::Passed, None));
            if path.len() == 1 {
                self.totals.0 += 1;
            }
            self.current = Some(path);
        } else if let Some(m) = GO_PKG.captures(line) {
            let pkg = m[2].to_owned();
            let mut events = self.flush(Some(&pkg));
            if !events.iter().any(|e| matches!(e, Event::Result { .. })) {
                let status = if &m[1] == "ok" { Status::Passed } else { Status::Failed };
                events.push(result(vec![pkg], status, m.get(3).and_then(|d| duration_ms(d.as_str()))));
            }
            events.push(Event::Summary {
                passed: self.totals.0,
                failed: self.totals.1,
                skipped: self.totals.2,
                ms: None,
            });
            return events;
        } else if let Some(path) = self.current.clone().filter(|_| line.starts_with([' ', '\t'])) {
            self.buffer.push(Event::Output { path: path.clone(), line: line.to_owned() });
            if let Some(l) = GO_LOCATION.captures(line)
                && self.located.insert(path.join("/"))
            {
                self.buffer.push(Event::Location { path, target: target(&l[1], &l[2], None, true) });
            }
        }
        Vec::new()
    }

    fn end(&mut self) -> Vec<Event> {
        self.flush(None)
    }
}

// --- pytest ---

const OUTCOME: &str = r"(PASSED|FAILED|ERROR|SKIPPED|XFAIL|XPASS)";
/// A node id: the file (whose path may hold spaces) up to the first `::`, then the names.
const NODE_ID: &str = r"(?:[A-Za-z]:)?[^\s:][^:]*?\.py::.+?";
/// `-vv` adds the file an inherited test is declared in.
const INHERITED: &str = r"(?: <- \S+\.py)?";
/// What tells a test's subtests apart: `[msg]`, `(i=1)`, `[msg] (i=1)` or `(<subtest>)`.
const SUBTEST: &str = r"([\[(].*?[\])])";
static PY_VERBOSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^({NODE_ID}){INHERITED}\s+{OUTCOME}(?:\s|$)")).unwrap());
/// `test_x.py::test_y SUBFAILED[msg] (i=1)   [ 50%]`; the pytest-subtests plugin (pytest < 9): `… [msg] (i=1) SUBFAIL`.
/// With `-s`, what the test printed may come before the word: that line isn't read.
static PY_VERBOSE_SUBTEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^(\S+\.py::[^\[\s]+(?:\[.*?\])?){INHERITED}\s+(?:SUBFAILED{SUBTEST}(?:\s+(?:\[[\s\d/]+%?\]|[\d.]+[a-z]+))?\s*$|SUB(?:PASSED|SKIPPED|XFAIL)[\[(]|{SUBTEST} SUB(PASS|FAIL|SKIP|XFAIL|XPASS)(?:\s|$))"
    ))
    .unwrap()
});
/// xdist and the short summary put the id last: `SUBFAILED[msg] (i=1) test_x.py::test_y - msg`.
static PY_FAILED_SUBTEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^(\[gw\d+\]\s+(?:\[\s*\d+%\]\s+)?)?(?:SUBFAILED{SUBTEST}|{SUBTEST} SUBFAIL) (\S+\.py::.+?){INHERITED}(?:\s+-\s+.*)?\s*$"
    ))
    .unwrap()
});
/// The title of a subtest's section: its test's, then what tells the subtest apart.
static PY_SUBTEST_TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^([^\s\[(]+(?:\[.*?\])?) {SUBTEST}$")).unwrap());
static PY_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^(?:\[gw\d+\]\s+(?:\[\s*\d+%\]\s+)?)?{OUTCOME}\s+({NODE_ID}){INHERITED}(?:\s+-\s+.*)?\s*$"))
        .unwrap()
});
/// `R` is a rerun; `u`, `,`, `-`, `y` and `Y` are subtests.
static PY_PROGRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\S+\.py) ([.FEsxXRu,yY-]+)\s*(?:\[\s*\d+%\])?$").unwrap());
static PY_SECTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^_{3,} (.+?) _{3,}$").unwrap());
static PY_LOCATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\S+\.py):(\d+): ").unwrap());
static PY_SUMMARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^=+ (.*\b(?:passed|failed|error|errors|skipped|deselected|xfailed|xpassed|no tests ran)\b.*?) =+$")
        .unwrap()
});
static PY_BANNER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^=+ .* =+$").unwrap());
static PY_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+) (passed|failed|errors?|skipped|xfailed|xpassed)").unwrap());
static PY_IN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" in ([\d.]+s)").unwrap());

fn py_status(outcome: &str) -> Status {
    match outcome {
        "PASSED" | "XFAIL" => Status::Passed,
        "SKIPPED" => Status::Skipped,
        _ => Status::Failed,
    }
}

/// `file.py::Class::test[id]` is `[file.py, Class, test, [id]]`: a case is a child of its test.
fn py_split(nodeid: &str) -> Vec<String> {
    let file = nodeid.find("::").unwrap_or(0);
    let open = nodeid[file + 2.min(nodeid.len() - file)..].find('[').map(|i| i + file + 2);
    let head = open.map_or(nodeid, |o| &nodeid[..o]);
    let mut parts: Vec<String> = head.split("::").filter(|p| !p.is_empty()).map(str::to_owned).collect();
    if let Some(o) = open.filter(|_| parts.len() > 1) {
        parts.push(nodeid[o..].to_owned());
    }
    parts
}

/// The pytest node id of a test path: a case's `[id]` follows its test without `::`.
pub fn pytest_node_id(path: &[String]) -> String {
    match path.last() {
        Some(last) if last.starts_with('[') && path.len() > 2 => format!("{}{last}", path[..path.len() - 1].join("::")),
        _ => path.join("::"),
    }
}

#[derive(Default)]
pub struct PytestParser {
    known: Vec<Vec<String>>,
    failure: Option<Vec<String>>,
    located: bool,
    /// Failure sections that came before their node id (non-verbose runs name tests in the summary at the end).
    unresolved: Vec<PySection>,
    pending: Option<usize>,
    ids: usize,
    /// In the `PASSES` part of `-rA`: the output of tests that passed.
    passes: bool,
    /// Each test's own outcome, without its subtests.
    own: HashMap<Vec<String>, Status>,
    /// The test of each failed subtest, as the run went and in the short summary.
    subtests: [Vec<Vec<String>>; 2],
}

/// A test's section whose test isn't known yet.
struct PySection {
    id: usize,
    /// The end of the test's path, from the section's title.
    parts: Vec<String>,
    subtest: Option<String>,
    events: Vec<Event>,
}

fn ends_with(path: &[String], parts: &[String]) -> bool {
    path.len() >= parts.len() && path[path.len() - parts.len()..] == *parts
}

impl PytestParser {
    /// Gives the test at `path` its section when that came first: the short summary has a line for each section, in
    /// their order.
    fn remember(&mut self, path: &[String], subtest: Option<&str>) -> Vec<Event> {
        if !self.known.iter().any(|k| k == path) {
            self.known.push(path.to_vec());
        }
        let section = self.unresolved.iter().position(|s| ends_with(path, &s.parts) && s.subtest.as_deref() == subtest);
        section.map(|i| Self::at(path, self.unresolved.remove(i).events)).unwrap_or_default()
    }

    fn at(path: &[String], mut events: Vec<Event>) -> Vec<Event> {
        for e in &mut events {
            if let Event::Output { path: p, .. } | Event::Location { path: p, .. } = e {
                *p = path.to_vec();
            }
        }
        events
    }

    /// A test's own outcome. A failed subtest fails its test: pytest itself reports a `TestCase` method as passed.
    fn outcome(&mut self, path: &[String], status: Status) -> Vec<Event> {
        self.own.insert(path.to_vec(), status);
        let failed = self.subtests.iter().flatten().any(|p| p == path);
        let mut events = vec![result(path.to_vec(), if failed { Status::Failed } else { status }, None)];
        events.extend(self.remember(path, None));
        events
    }

    fn failed_subtest(&mut self, path: &[String], subtest: &str, in_summary: bool) -> Vec<Event> {
        self.subtests[usize::from(in_summary)].push(path.to_vec());
        let mut events = vec![result(path.to_vec(), Status::Failed, None)];
        events.extend(self.remember(path, Some(subtest)));
        events
    }

    /// The end of the path of the test a section is about, and its subtest.
    fn title_parts(title: &str) -> (Vec<String>, Option<String>) {
        static PREFIX: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^(ERROR at \w+ of |ERROR collecting )").unwrap());
        let name = PREFIX.replace(title, "");
        let subtest = PY_SUBTEST_TITLE.captures(&name);
        let subtest = subtest.map(|m| (m.get(1).map_or(0, |t| t.end()), m[2].to_owned()));
        let name = subtest.as_ref().map_or(&*name, |(end, _)| &name[..*end]);
        let open = name.find('[');
        let mut parts: Vec<String> = open.map_or(name, |o| &name[..o]).split('.').map(str::to_owned).collect();
        if let Some(o) = open.filter(|o| *o > 0) {
            parts.push(name[o..].to_owned());
        }
        (parts, subtest.map(|s| s.1))
    }

    /// pytest counts a failed subtest as a failed test, and its test by the test's own outcome.
    fn count_tests(&self, passed: &mut u32, failed: &mut u32, skipped: &mut u32) {
        let subtests = self.subtests.iter().rev().find(|s| !s.is_empty()).map_or(&[][..], |s| s);
        *failed = failed.saturating_sub(subtests.len() as u32);
        let tests: std::collections::HashSet<&Vec<String>> = subtests.iter().collect();
        for test in tests {
            match self.own.get(test) {
                Some(Status::Failed) => continue,
                Some(Status::Skipped) => *skipped = skipped.saturating_sub(1),
                _ => *passed = passed.saturating_sub(1),
            }
            *failed += 1;
        }
    }
}

impl LineParser for PytestParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        let mut events = Vec::new();
        // `run.py -x` is a command.
        let progress = || {
            let m = PY_PROGRESS.captures(line).filter(|_| self.failure.is_none())?;
            let option = m[2].strip_prefix('-').is_some_and(|o| o.starts_with(|c: char| c.is_ascii_alphanumeric()));
            (!option).then_some(m)
        };
        if let Some(m) = PY_VERBOSE_SUBTEST.captures(line) {
            let plugin = m.get(3).filter(|_| m.get(4).is_some_and(|word| word.as_str() == "FAIL"));
            if let Some(subtest) = m.get(2).or(plugin) {
                events = self.failed_subtest(&py_split(&m[1]), subtest.as_str(), false);
            }
        } else if let Some(m) = PY_FAILED_SUBTEST.captures(line) {
            let subtest = m.get(2).or(m.get(3)).map_or("", |s| s.as_str());
            events = self.failed_subtest(&py_split(&m[4]), subtest, m.get(1).is_none());
            self.failure = None;
            self.pending = None;
        } else if let Some(m) = PY_VERBOSE.captures(line) {
            events = self.outcome(&py_split(&m[1]), py_status(&m[2]));
        } else if let Some(m) = PY_PREFIX.captures(line) {
            events = self.outcome(&py_split(&m[2]), py_status(&m[1]));
            self.failure = None;
            self.pending = None;
        } else if let Some(m) = progress() {
            let tests = m[2].replace(['R', 'u', ',', 'y', 'Y', '-'], "");
            let status = if tests.contains(['F', 'E']) {
                Status::Failed
            } else if tests.is_empty() || m[2].contains('u') {
                // `u` is a failed subtest, or with `verbosity_subtests` a passed one too: the short summary tells.
                return events;
            } else if tests.chars().all(|c| c == 's' || c == 'x') {
                Status::Skipped
            } else {
                Status::Passed
            };
            events.push(result(vec![m[1].to_owned()], status, None));
        } else if let Some(m) = PY_SUMMARY.captures(line) {
            self.failure = None;
            let (mut passed, mut failed, mut skipped) = (0, 0, 0);
            for c in PY_COUNT.captures_iter(&m[1]) {
                let n: u32 = c[1].parse().unwrap_or(0);
                match &c[2] {
                    "passed" | "xfailed" => passed += n,
                    "skipped" => skipped = n,
                    _ => failed += n,
                }
            }
            self.count_tests(&mut passed, &mut failed, &mut skipped);
            let ms = PY_IN.captures(&m[1]).and_then(|d| duration_ms(&d[1]));
            events.push(Event::Summary { passed, failed, skipped, ms });
        } else if let Some(m) = PY_SECTION.captures(line) {
            let (parts, subtest) = Self::title_parts(&m[1]);
            // The test's output says which of its subtests failed.
            let title = subtest.as_ref().map(|_| m[1].to_owned());
            let hit = self.known.iter().find(|k| ends_with(k, &parts)).cloned();
            self.pending = None;
            if hit.is_none() {
                self.ids += 1;
                self.pending = Some(self.ids);
                self.unresolved.push(PySection { id: self.ids, parts: parts.clone(), subtest, events: Vec::new() });
            }
            let path = hit.unwrap_or(parts);
            if let Some(line) = title {
                let output = Event::Output { path: path.clone(), line };
                match self.unresolved.last_mut().filter(|_| self.pending.is_some()) {
                    Some(section) => section.events.push(output),
                    None => events.push(output),
                }
            }
            self.failure = Some(path);
            self.located = false;
        } else if PY_BANNER.is_match(line) {
            self.failure = None;
            self.pending = None;
            self.passes = line.contains("= PASSES =");
        } else if let Some(path) = self.failure.clone() {
            let mut found = vec![Event::Output { path: path.clone(), line: line.to_owned() }];
            // A line in what a passing test printed isn't where it failed.
            if !self.located
                && !self.passes
                && let Some(l) = PY_LOCATION.captures(line)
            {
                self.located = true;
                found.push(Event::Location { path, target: target(&l[1], &l[2], None, false) });
            }
            match self.pending.and_then(|id| self.unresolved.iter_mut().find(|u| u.id == id)) {
                Some(u) => u.events.extend(found),
                None => events.extend(found),
            }
        }
        events
    }

    fn end(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        for PySection { parts, events, .. } in std::mem::take(&mut self.unresolved) {
            match self.known.iter().find(|k| ends_with(k, &parts)) {
                Some(path) => out.extend(Self::at(path, events)),
                None => {
                    out.push(result(parts, Status::Failed, None));
                    out.extend(events);
                }
            }
        }
        out
    }
}

// --- Gradle and Maven ---

static GRADLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\S[^>]*?(?:\s>\s[^>]+?)+)\s+(PASSED|FAILED|SKIPPED)(?:\s+\(([\d.]+\s*m?s)\))?$").unwrap()
});
static GRADLE_SUMMARY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+) tests? completed(?:, (\d+) failed)?(?:, (\d+) skipped)?").unwrap());
static FRAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:([\w$]+(?:\.[\w$]+)*)\.[\w$<>-]+)?\(([\w$.-]+\.(?:java|kt|kts|scala|groovy)):(\d+)\)|\bat ([\w$.-]+\.(?:java|kt|kts|scala|groovy)):(\d+)").unwrap()
});
static SUREFIRE3: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:\[\w+\]\s+)?([\w$.]+)\.([\w$]+)(?:\(\))?\s+--\s+Time elapsed: ([\d.]+ s(?:ec)?)\s+<<<\s+(FAILURE|ERROR)!",
    )
    .unwrap()
});
static SUREFIRE2: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\[\w+\]\s+)?([\w$]+)\(([\w$.]+)\)\s+Time elapsed: ([\d.]+ s(?:ec)?)\s+<<<\s+(FAILURE|ERROR)!")
        .unwrap()
});
static SUREFIRE_CLASS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\[\w+\]\s+)?Tests run: (\d+), Failures: (\d+), Errors: (\d+), Skipped: (\d+), Time elapsed: ([\d.]+ s(?:ec)?).*?(?:-- in |- in )([\w$.]+)\s*$").unwrap()
});
static SUREFIRE_TOTAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\[\w+\]\s+)?Tests run: (\d+), Failures: (\d+), Errors: (\d+), Skipped: (\d+)\s*$").unwrap()
});
static LIBRARY_FRAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*at\s+(?:\S*/)?(?:org\.junit|junit\.|org\.opentest4j|org\.testng|org\.scalatest|munit\.|scala\.|kotlin\.|jdk\.internal|java\.|javax\.|sun\.|org\.gradle)").unwrap()
});

/// The source place of a frame in the project's code; a frame with a class resolves to its package directory.
pub(crate) fn frame_target(line: &str) -> Option<FileTarget> {
    let f = FRAME.captures(line).filter(|_| !LIBRARY_FRAME.is_match(line))?;
    Some(match f.get(2) {
        Some(file) => {
            let dir = f
                .get(1)
                .map(|c| {
                    c.as_str().rsplit_once('.').map_or(String::new(), |(p, _)| format!("{}/", p.replace('.', "/")))
                })
                .unwrap_or_default();
            target(&format!("{dir}{}", file.as_str()), &f[3], None, true)
        }
        None => target(&f[4], &f[5], None, true),
    })
}

#[derive(Default)]
pub struct JvmParser {
    failure: Option<Vec<String>>,
    located: bool,
}

impl LineParser for JvmParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        let mut events = Vec::new();
        let totals = |run: u32, failed: u32, skipped: u32| Event::Summary {
            passed: run.saturating_sub(failed.saturating_add(skipped)),
            failed,
            skipped,
            ms: None,
        };
        let n = |c: &regex::Captures, i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
        if let Some(m) = GRADLE.captures(line.trim()).filter(|_| !line.starts_with(' ')) {
            let parts: Vec<&str> = m[1].split(" > ").map(str::trim).collect();
            let last = parts.len() - 1;
            let path: Vec<String> = parts
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    if i < last {
                        return (*p).to_owned();
                    }
                    // A Kotest leaf under containers comes as `shop.OrderSpec.Then: it ships`.
                    let p =
                        p.strip_prefix(parts[0]).and_then(|r| r.strip_prefix('.')).filter(|_| last > 1).unwrap_or(p);
                    p.strip_suffix("()").unwrap_or(p).to_owned()
                })
                .collect();
            let status = match &m[2] {
                "PASSED" => Status::Passed,
                "FAILED" => Status::Failed,
                _ => Status::Skipped,
            };
            events.push(result(path.clone(), status, m.get(3).and_then(|d| duration_ms(d.as_str()))));
            self.failure = (status == Status::Failed).then_some(path);
            self.located = false;
        } else if let Some(m) = GRADLE_SUMMARY.captures(line) {
            events.push(totals(n(&m, 1), n(&m, 2), n(&m, 3)));
            self.failure = None;
        } else if let Some((m, v3)) =
            SUREFIRE3.captures(line).map(|m| (m, true)).or_else(|| SUREFIRE2.captures(line).map(|m| (m, false)))
        {
            let (class, method) =
                if v3 { (m[1].to_owned(), m[2].to_owned()) } else { (m[2].to_owned(), m[1].to_owned()) };
            let path = vec![class, method];
            events.push(result(path.clone(), Status::Failed, duration_ms(&m[3])));
            self.failure = Some(path);
            self.located = false;
        } else if let Some(m) = SUREFIRE_CLASS.captures(line) {
            let (run, failed, skipped) = (n(&m, 1), n(&m, 2) + n(&m, 3), n(&m, 4));
            let status = if failed > 0 {
                Status::Failed
            } else if skipped == run {
                Status::Skipped
            } else {
                Status::Passed
            };
            events.push(result(vec![m[6].to_owned()], status, duration_ms(&m[5])));
            self.failure = None;
        } else if let Some(m) = SUREFIRE_TOTAL.captures(line) {
            events.push(totals(n(&m, 1), n(&m, 2) + n(&m, 3), n(&m, 4)));
            self.failure = None;
        } else if let Some(path) = self.failure.clone() {
            if line.trim().is_empty() {
                return events;
            }
            if line.starts_with("[INFO]") || line.starts_with("[WARNING]") {
                self.failure = None;
                return events;
            }
            events.push(Event::Output { path: path.clone(), line: line.to_owned() });
            if !self.located
                && let Some(target) = frame_target(line)
            {
                self.located = true;
                events.push(Event::Location { path, target });
            }
        }
        events
    }
}

// --- Jest and Vitest ---

const PASS_MARKS: &str = "\u{2713}\u{2714}\u{221a}";
const FAIL_MARKS: &str = "\u{2715}\u{00d7}\u{2717}\u{2716}";
const SKIP_MARKS: &str = "\u{25cb}\u{2193}\u{2298}\u{270e}";
const TEST_FILE: &str = r"[^\s>()]+\.(?:[cm]?[jt]sx?|vue|svelte|astro)";

static JS_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^\s*(PASS|FAIL)\s+({TEST_FILE})(?:\s+\(.*\))?\s*$")).unwrap());
static VITEST_FAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^\s*FAIL\s+({TEST_FILE})\s+>\s+(.+?)\s*$")).unwrap());
static JEST_FAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\u{25cf} (.+)$").unwrap());
static VITEST_CONSOLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^(?:stdout|stderr) \| ({TEST_FILE})(?:\s+>\s+(.+?))?\s*$")).unwrap());
static JS_LOCATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?:\(|\s|^)(?:file://)?((?:/|\.{{0,2}}/?)?{TEST_FILE}):(\d+):(\d+)\)?")).unwrap()
});
static JEST_SUMMARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Tests:\s+(.+?)\s*$").unwrap());
static VITEST_SUMMARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*Tests\s+(.+?)\s+\((\d+)\)\s*$").unwrap());
static JS_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:Time:|Duration)\s+([\d.]+\s*m?s)").unwrap());
static TRAILING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+\(?(\d+(?:\.\d+)?\s?m?s)\)?\s*$").unwrap());
static FILE_COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+\((\d+) tests?(?:\s*\|[^)]*)?\)").unwrap());
static FILE_START: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^({TEST_FILE})(\s|$)")).unwrap());
static JS_COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) (passed|failed|skipped|todo|pending)").unwrap());
/// Vitest 3+ adds to a duration: `5ms (retry x1) (repeat x2) 12 MB heap used`, `0ms [why it was skipped]`.
static VITEST_NOTES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"( \d+ms)(?: \(retry x\d+\))?(?: \(repeat x\d+\))?(?: \d+ MB heap used)?$").unwrap());
static VITEST_SKIP_NOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.* \d+ms) \[.*\]$").unwrap());
static SPLIT_GT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+(?:>|\u{203a})\s+").unwrap());

fn skip_chars(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or("", |(i, _)| &s[i..])
}

fn names(text: &str) -> Vec<String> {
    SPLIT_GT.split(text).map(str::to_owned).collect()
}

#[derive(Default)]
pub struct JsParser {
    file: Option<String>,
    describes: Vec<(usize, String)>,
    verbose_block: bool,
    failure: Option<Vec<String>>,
    located: bool,
    console_of: Option<Vec<String>>,
    counts: (u32, u32, u32),
    ms: Option<f64>,
}

impl JsParser {
    fn summary(&self) -> Event {
        Event::Summary { passed: self.counts.0, failed: self.counts.1, skipped: self.counts.2, ms: self.ms }
    }

    fn read_counts(&mut self, text: &str) {
        self.counts = (0, 0, 0);
        for m in JS_COUNT.captures_iter(text) {
            let n: u32 = m[1].parse().unwrap_or(0);
            match &m[2] {
                "passed" => self.counts.0 = n,
                "failed" => self.counts.1 = n,
                _ => self.counts.2 += n,
            }
        }
    }

    fn pop_to(&mut self, indent: usize) {
        while self.describes.last().is_some_and(|d| d.0 >= indent) {
            self.describes.pop();
        }
    }

    fn start_failure(&mut self, path: Vec<String>) {
        self.failure = Some(path);
        self.located = false;
    }

    fn at(&self, loc: &regex::Captures) -> FileTarget {
        target(&loc[1], &loc[2], Some(&loc[3]), false)
    }
}

impl LineParser for JsParser {
    fn feed(&mut self, raw: &str) -> Vec<Event> {
        let mut events = Vec::new();
        let line = raw.trim_end();
        if let Some(path) = self.console_of.clone() {
            if line.is_empty() {
                self.console_of = None;
            } else {
                events.push(Event::Output { path, line: raw.to_owned() });
            }
            return events;
        }
        if let Some(m) = VITEST_CONSOLE.captures(line) {
            let mut path = vec![m[1].to_owned()];
            path.extend(m.get(2).map(|r| names(r.as_str())).unwrap_or_default());
            self.console_of = Some(path);
            return events;
        }
        if let Some(m) = JS_FILE.captures(line) {
            self.file = Some(m[2].to_owned());
            self.describes.clear();
            self.verbose_block = true;
            self.failure = None;
            events.push(result(
                vec![m[2].to_owned()],
                if &m[1] == "PASS" { Status::Passed } else { Status::Failed },
                None,
            ));
            return events;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with('\u{23af}') {
            self.failure = None;
            return events;
        }
        if let Some(m) = VITEST_FAIL.captures(line) {
            let mut path = vec![m[1].to_owned()];
            path.extend(names(&m[2]));
            events.push(result(path.clone(), Status::Failed, None));
            self.start_failure(path);
            return events;
        }
        if let Some(m) = JEST_SUMMARY.captures(line).or_else(|| VITEST_SUMMARY.captures(line)) {
            self.read_counts(&m[1]);
            events.push(self.summary());
            self.failure = None;
            return events;
        }
        if let Some(m) = JS_TIME.captures(line) {
            self.ms = duration_ms(&m[1]);
            events.push(self.summary());
            return events;
        }
        let indent = line.chars().count() - trimmed.chars().count();
        let mark = trimmed.chars().next();
        let second_is_space = trimmed.chars().nth(1) == Some(' ');
        let status = mark.filter(|_| second_is_space).and_then(|c| {
            if PASS_MARKS.contains(c) {
                Some(Status::Passed)
            } else if FAIL_MARKS.contains(c) {
                Some(Status::Failed)
            } else if SKIP_MARKS.contains(c) {
                Some(Status::Skipped)
            } else {
                None
            }
        });
        let trailing = |body: &str| TRAILING.captures(body).and_then(|m| duration_ms(&m[1]));
        if matches!(mark, Some('\u{276f}' | '\u{2192}')) {
            let body = &*VITEST_NOTES.replace(skip_chars(trimmed, 2), "$1");
            if let Some(loc) = JS_LOCATION.captures(body).filter(|_| self.failure.is_some() && !self.located) {
                self.located = true;
                events.push(Event::Location { path: self.failure.clone().unwrap(), target: self.at(&loc) });
                return events;
            }
            if let Some(f) = FILE_START.captures(body).filter(|_| FILE_COUNT.is_match(body)) {
                self.file = Some(f[1].to_owned());
                events.push(result(vec![f[1].to_owned()], Status::Failed, trailing(body)));
                return events;
            }
            static SUITE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?) \(\d+\)$").unwrap());
            if let Some(s) = SUITE.captures(body).filter(|_| self.file.is_some() && self.failure.is_none()) {
                self.pop_to(indent);
                self.describes.push((indent, s[1].to_owned()));
                return events;
            }
            if let Some(path) = self.failure.clone() {
                events.push(Event::Output { path, line: raw.to_owned() });
            }
            return events;
        }
        if let Some(status) = status {
            let notes = if status == Status::Skipped { &VITEST_SKIP_NOTE } else { &VITEST_NOTES };
            let mut body = notes.replace(skip_chars(trimmed, 2), "$1").into_owned();
            let ms = trailing(&body);
            body = TRAILING.replace(&body, "").into_owned();
            if let Some(f) = FILE_START.captures(&body) {
                let rest = &body[f.get(1).unwrap().end()..];
                let file = f[1].to_owned();
                if let Some(sub) =
                    rest.strip_prefix(char::is_whitespace).and_then(|r| r.trim_start().strip_prefix("> "))
                {
                    let mut path = vec![file];
                    path.extend(names(sub.trim()));
                    events.push(result(path, status, ms));
                } else {
                    self.file = Some(file.clone());
                    self.describes.clear();
                    events.push(result(vec![file], status, ms));
                }
                return events;
            }
            body = FILE_COUNT.replace(&body, "").into_owned();
            self.pop_to(indent);
            let mut path: Vec<String> = self.file.iter().cloned().collect();
            path.extend(self.describes.iter().map(|d| d.1.clone()));
            path.extend(names(&body));
            events.push(result(path, status, ms));
            return events;
        }
        if let Some(m) = JEST_FAIL.captures(line) {
            let parts: Vec<String> = m[1].split(" \u{203a} ").map(str::trim).map(str::to_owned).collect();
            if parts[0] == "Test suite failed to run" {
                if let Some(f) = self.file.clone() {
                    self.start_failure(vec![f]);
                }
            } else {
                let mut path: Vec<String> = self.file.iter().cloned().collect();
                path.extend(parts);
                events.push(result(path.clone(), Status::Failed, None));
                self.start_failure(path);
            }
            self.verbose_block = false;
            return events;
        }
        if self.verbose_block && self.file.is_some() && !trimmed.is_empty() && indent > 0 && self.failure.is_none() {
            self.pop_to(indent);
            self.describes.push((indent, trimmed.to_owned()));
            return events;
        }
        if self.verbose_block && trimmed.is_empty() {
            self.verbose_block = false;
        }
        if let Some(path) = self.failure.clone() {
            events.push(Event::Output { path: path.clone(), line: raw.to_owned() });
            if !self.located && !line.contains("node_modules") {
                let frame = line.split_whitespace().any(|w| w == "at") || trimmed.starts_with('\u{276f}');
                if let Some(loc) = JS_LOCATION.captures(line).filter(|_| frame) {
                    self.located = true;
                    events.push(Event::Location { path, target: self.at(&loc) });
                }
            }
        }
        events
    }
}

// --- Ruby: the host's reporter records, Minitest's verbose output ---

/// Starts a record of the host's Minitest reporter (`ide-run/src/ruby_reporter`); a JSON object follows on the line.
pub const RECORD_MARK: &str = "@@OPENIDEA@@";

// Spec descriptions keep their spaces and punctuation in both the class and the test name
// (`Stack::#push#test_0001_adds an item`).
static RB_RESULT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+) = ([\d.]+ s) = ([.FES])$").unwrap());
static RB_STARTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)#(\S+) = (.*)$").unwrap());
static RB_SPEC_STARTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)#(test_\d{4,}_.*?) = (.*)$").unwrap());
static RB_SPEC_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)#(test_\d{4,}_.*)$").unwrap());
static RB_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)#(\S+)$").unwrap());
/// The result of a test that printed output first, right after that output when it had no newline (`abc0.00 s = .`).
static RB_LATE_RESULT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*?)(\d{1,6}\.\d\d s) = ([.FES])$").unwrap());
static RB_SECTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\d+\) (Failure|Error|Skipped):$").unwrap());
/// Where a failure is, after the test's name in the header of its section.
static RB_SECTION_PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" \[(.+):(\d+)\]$").unwrap());
static RB_FRAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s+(\S+?):(\d+):in ").unwrap());
static RB_SUMMARY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+) runs, \d+ assertions, (\d+) failures, (\d+) errors, (\d+) skips").unwrap());
static RB_FINISHED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Finished in ([\d.]+s)").unwrap());
static RB_TEST_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(test|\w*_\d+)").unwrap());
/// Gems and the standard library never locate a failure.
static RB_LIBRARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[/\\](?:gems|rubygems|lib[/\\]ruby)[/\\]").unwrap());

/// How `Class#test_name` splits, most certain first: either side may have a `#` of its own. Only a numbered spec has
/// ` = ` in its name; after another test it starts what the test printed.
fn rb_test_path(id: &str) -> Option<Vec<String>> {
    let named = |m: regex::Captures| vec![m[1].to_owned(), m[2].to_owned()];
    if let Some(m) = RB_SPEC_ID.captures(id) {
        return Some(named(m));
    }
    let plain = id.match_indices("#test_").find(|(at, mark)| {
        let name = &id[at + mark.len()..];
        *at > 0 && !name.is_empty() && !name.contains(" = ")
    });
    if let Some((at, _)) = plain {
        return Some(vec![id[..at].to_owned(), id[at + 1..].to_owned()]);
    }
    RB_ID.captures(id).map(named)
}

/// The test a failure section is about and where it failed: `Class#test_name [file:line]:`, without the place for an
/// error. Names and paths may have brackets too, and a name ends early at ` = ` once its test has printed something:
/// the longest reported test the header starts with wins, then the text before the last bracket.
fn rb_section_test(line: &str, reported: &HashSet<Vec<String>>) -> Option<(Vec<String>, Option<FileTarget>)> {
    let header = line.strip_suffix(':')?;
    let split = |end: usize| {
        let place = RB_SECTION_PLACE.captures(&header[end..]).map(|m| target(&m[1], &m[2], None, false));
        rb_test_path(&header[..end]).map(|path| (path, place))
    };
    let mut ends: Vec<usize> = header.match_indices(" [").chain(header.match_indices(" = ")).map(|(i, _)| i).collect();
    ends.sort_unstable();
    let found = std::iter::once(header.len()).chain(ends.into_iter().rev()).filter_map(split);
    let last = header.rfind(" [").filter(|_| RB_SECTION_PLACE.is_match(header)).unwrap_or(header.len());
    found.into_iter().find(|(path, _)| reported.contains(path)).or_else(|| split(last))
}

fn rb_status(mark: &str) -> Status {
    match mark {
        "." => Status::Passed,
        "S" => Status::Skipped,
        _ => Status::Failed,
    }
}

/// `TESTOPTS=-v` / a trailing `-v` unless the run chose its verbosity (web `rubyVerbose`).
fn ruby_verbose(mut config: RunConfig) -> RunConfig {
    static VERBOSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|\s)(-v|--verbose)(\s|$)").unwrap());
    if config.kind == "rake" {
        match config.args.iter().position(|a| a.starts_with("TESTOPTS=")) {
            None => config.args.push("TESTOPTS=-v".into()),
            Some(at) if !VERBOSE.is_match(&config.args[at]["TESTOPTS=".len()..]) => config.args[at].push_str(" -v"),
            Some(_) => {}
        }
    } else if !config.args.iter().any(|a| a == "-v" || a == "--verbose") {
        config.args.push("-v".into());
    }
    config
}

/// One reporter record (`minitest_reporter.rb`): `t` is start, result or summary.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct Record {
    t: String,
    c: Option<String>,
    n: Option<String>,
    /// The test's path when it is not `[class, name]` (RSpec's example groups and example).
    p: Option<Vec<String>>,
    s: Option<String>,
    /// Seconds.
    d: Option<f64>,
    f: Option<String>,
    l: Option<u32>,
    /// Where a failed test failed.
    af: Option<String>,
    al: Option<u32>,
    m: Option<String>,
    runs: Option<u32>,
    failures: Option<u32>,
    errors: Option<u32>,
    skips: Option<u32>,
    passed: Option<u32>,
}

fn seconds_ms(d: Option<f64>) -> Option<f64> {
    d.map(|d| (d * 1_000_000.).round() / 1000.)
}

/// The most a reporter record may hold: a test's path is nested groups, a record one line of JSON.
const MAX_RECORD: usize = 1 << 20;
const MAX_PATH_DEPTH: usize = 64;

/// Only a supported record at the end of a line consumes the marker and its newline.
/// Programs can also print the marker literally.
fn ruby_record(line: &str) -> Option<(usize, Record)> {
    line.match_indices(RECORD_MARK).find_map(|(at, _)| {
        let json = &line[at + RECORD_MARK.len()..];
        if json.len() > MAX_RECORD {
            return None;
        }
        let r: Record = serde_json::from_str(json).ok()?;
        let path = match &r.p {
            Some(p) => !p.is_empty() && p.len() <= MAX_PATH_DEPTH,
            None => r.c.is_some() && r.n.is_some(),
        };
        let valid = match r.t.as_str() {
            "summary" => r.runs.is_some() || r.passed.is_some(),
            "group" | "start" => path,
            "result" => path && r.s.is_some(),
            _ => false,
        };
        valid.then_some((at, r))
    })
}

fn from_record(r: Record) -> Vec<Event> {
    if r.t == "summary" {
        let failed = r.failures.unwrap_or(0).saturating_add(r.errors.unwrap_or(0));
        let skipped = r.skips.unwrap_or(0);
        let passed = r.passed.unwrap_or_else(|| r.runs.unwrap_or(0).saturating_sub(failed.saturating_add(skipped)));
        return vec![Event::Summary { passed, failed, skipped, ms: seconds_ms(r.d) }];
    }
    let path = match (r.p, r.c, r.n) {
        (Some(p), ..) if !p.is_empty() && p.len() <= MAX_PATH_DEPTH => p,
        (Some(_), ..) => return Vec::new(),
        (None, Some(c), Some(n)) => vec![c, n],
        _ => return Vec::new(),
    };
    let mut events = Vec::new();
    // A node keeps its first location: the test's own line is sent with its result, unless it failed somewhere.
    let (file, line) = match (r.t.as_str(), r.s.as_deref()) {
        ("start", _) => {
            events.push(result(path.clone(), Status::Running, None));
            (None, None)
        }
        ("result", Some(s)) => {
            let status = match s {
                "passed" => Status::Passed,
                "skipped" | "pending" => Status::Skipped,
                _ => Status::Failed,
            };
            events.push(result(path.clone(), status, seconds_ms(r.d)));
            let message = r.m.unwrap_or_default();
            events.extend(message.lines().map(|l| Event::Output { path: path.clone(), line: l.to_owned() }));
            if status == Status::Failed && r.af.is_some() { (r.af, r.al) } else { (r.f, r.l) }
        }
        // An RSpec example group: its line.
        ("group", _) => (r.f, r.l),
        _ => (None, None),
    };
    if let (Some(f), Some(l)) = (file, line) {
        events.push(Event::Location { path, target: target(&f, &l.to_string(), None, false) });
    }
    events
}

/// The console side of the reporter: a record ends with its own newline, so what the line held before the marker
/// (Minitest's progress dot) is all the console shows of it. Output arrives in chunks, which may split a record.
#[derive(Default)]
pub struct RecordFilter {
    /// A possible marker or record split across chunks.
    held: String,
}

impl RecordFilter {
    pub fn filter(&mut self, text: &str) -> String {
        let mut out = String::new();
        for part in text.split_inclusive('\n') {
            self.held.push_str(part);
            if part.ends_with('\n') {
                let end = ruby_record(&self.held).map_or(self.held.len(), |(at, _)| at);
                out.push_str(&self.held[..end]);
                self.held.clear();
                continue;
            }
            if self.held.len() > MAX_LINE {
                out.push_str(&self.held);
                self.held.clear();
                continue;
            }
            let at = self.held.find(RECORD_MARK).unwrap_or_else(|| {
                let keep = (1..RECORD_MARK.len()).rev().find(|&n| self.held.ends_with(&RECORD_MARK[..n]));
                self.held.len() - keep.unwrap_or(0)
            });
            out.push_str(&self.held[..at]);
            self.held.drain(..at);
        }
        out
    }

    /// A final marker prefix without a record is ordinary console output.
    pub fn flush(&mut self) -> String {
        let mut rest = std::mem::take(&mut self.held);
        if let Some((at, _)) = ruby_record(&rest) {
            rest.truncate(at);
        }
        rest
    }
}

#[derive(Default)]
struct RbSection {
    path: Option<Vec<String>>,
    located: bool,
    expect_test: bool,
}

/// Ruby test runs (web `rubyParser`): the host reporter's records when there are any, else Minitest's `-v` lines.
#[derive(Default)]
pub struct RubyParser {
    records: bool,
    /// A test whose result line has not been printed yet: its own output came first.
    pending: Option<Vec<String>>,
    /// `pending` has a result, but text before it: the test may have printed that line, with its real one to come.
    unsure: bool,
    seen: HashSet<Vec<String>>,
    section: Option<RbSection>,
    finished: Option<f64>,
}

impl LineParser for RubyParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        self.feed_from(false, line)
    }

    fn feed_from(&mut self, stderr: bool, line: &str) -> Vec<Event> {
        if !stderr && let Some((_, record)) = ruby_record(line) {
            self.records = true;
            return from_record(record);
        }
        let mut events = Vec::new();
        if self.records {
            return events;
        }
        if let Some(m) = RB_SUMMARY.captures(line) {
            self.section = None;
            let n = |i: usize| m[i].parse::<u32>().unwrap_or(0);
            let (runs, failures, errors, skips) = (n(1), n(2), n(3), n(4));
            let failed = failures.saturating_add(errors);
            let passed = runs.saturating_sub(failed.saturating_add(skips));
            events.push(Event::Summary { passed, failed, skipped: skips, ms: self.finished });
            return events;
        }
        if let Some(m) = RB_FINISHED.captures(line) {
            self.finished = duration_ms(&m[1]);
            self.pending = None;
            return events;
        }
        if RB_SECTION.is_match(line) {
            self.section = Some(RbSection { expect_test: true, ..RbSection::default() });
            return events;
        }
        if let Some(section) = &mut self.section {
            if section.expect_test {
                section.expect_test = false;
                if let Some((path, place)) = rb_section_test(line, &self.seen) {
                    events.push(Event::Output { path: path.clone(), line: line.to_owned() });
                    if let Some(target) = place {
                        section.located = true;
                        events.push(Event::Location { path: path.clone(), target });
                    }
                    section.path = Some(path);
                    return events;
                }
            }
            if let Some(path) = section.path.clone() {
                events.push(Event::Output { path: path.clone(), line: line.to_owned() });
                // An error names no `[file:line]` in its header: its first frame outside the libraries is the place.
                if let Some(frame) = RB_FRAME.captures(line).filter(|f| !section.located && !RB_LIBRARY.is_match(&f[1]))
                {
                    section.located = true;
                    events.push(Event::Location { path, target: target(&frame[1], &frame[2], None, false) });
                }
            }
            return events;
        }
        if let Some(m) = RB_RESULT.captures(line)
            && let Some(path) = rb_test_path(&m[1])
        {
            self.seen.insert(path.clone());
            events.push(result(path, rb_status(&m[3]), duration_ms(&m[2])));
            self.pending = None;
            return events;
        }
        let mut printed = line;
        let started = RB_SPEC_STARTED.captures(line).filter(|m| !m[1].contains(" = "));
        if let Some(m) = started.or_else(|| RB_STARTED.captures(line)).filter(|m| RB_TEST_NAME.is_match(&m[2])) {
            let path = vec![m[1].to_owned(), m[2].to_owned()];
            self.seen.insert(path.clone());
            events.push(result(path.clone(), Status::Running, None));
            (self.pending, self.unsure) = (Some(path), false);
            printed = m.get(3).map_or("", |t| t.as_str());
            if printed.is_empty() {
                return events;
            }
        }
        let Some(path) = self.pending.clone() else { return events };
        if let Some(m) = RB_LATE_RESULT.captures(printed) {
            self.unsure = !m[1].is_empty();
            if self.unsure {
                events.push(Event::Output { path: path.clone(), line: m[1].to_owned() });
            } else {
                self.pending = None;
            }
            events.push(result(path, rb_status(&m[3]), duration_ms(&m[2])));
        } else if !printed.is_empty() || !self.unsure {
            // The blank line before the summary is not the last test's.
            events.push(Event::Output { path, line: printed.to_owned() });
        }
        events
    }
}

// --- rerun failed ---

pub(crate) fn drop_flag(args: &[String], flags: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if flags.contains(&a.as_str()) {
            it.next();
        } else if !flags.iter().any(|f| a.strip_prefix(f).is_some_and(|r| r.starts_with('='))) {
            out.push(a.clone());
        }
    }
    out
}

fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for i in items {
        if !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

pub fn escape_regex(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The configuration that runs only `failed` tests again, in the filter syntax of the run's framework.
pub fn rerun_failed(config: &RunConfig, failed: &[Vec<String>]) -> Option<RunConfig> {
    rerun_failed_in(config, failed, &Default::default())
}

/// [`rerun_failed`], where the tests of the `kotest` classes rerun through Kotest's own filters: the first of
/// [`rerun_failed_runs`].
pub fn rerun_failed_in(
    config: &RunConfig,
    failed: &[Vec<String>],
    kotest: &std::collections::BTreeSet<String>,
) -> Option<RunConfig> {
    rerun_failed_runs(config, failed, kotest).into_iter().next()
}

/// The runs that rerun `failed`, one after the other. Kotest's filters name specs and tests apart, so specs whose
/// failed tests differ go in runs of their own (else spec A would run B's failed test too); the first run also
/// takes the other tests.
pub fn rerun_failed_runs(
    config: &RunConfig,
    failed: &[Vec<String>],
    kotest: &std::collections::BTreeSet<String>,
) -> Vec<RunConfig> {
    if !matches!(framework_of(config), Some(Framework::Jvm)) {
        // Failed doctests next to other Rust tests rerun afterwards, in a `--doc` run of their own.
        let doctests = rerun_failed_doctests(config, failed);
        return rerun_failed_once(config, failed, kotest).into_iter().chain(doctests).collect();
    }
    let (specs, mut first): (Vec<&Vec<String>>, Vec<&Vec<String>>) =
        failed.iter().filter(|p| !p.is_empty()).partition(|p| is_kotest(config, p, kotest));
    // Spec classes by the set of their failed tests' patterns, in the order they failed.
    let mut groups: Vec<(std::collections::BTreeSet<String>, Vec<String>)> = Vec::new();
    for class in unique(specs.iter().map(|p| p[0].clone())) {
        let patterns = specs.iter().filter(|p| p[0] == class).map(|p| kotest_pattern(p)).collect();
        match groups.iter_mut().find(|g| g.0 == patterns) {
            Some(g) => g.1.push(class),
            None => groups.push((patterns, vec![class])),
        }
    }
    let mut runs = Vec::new();
    for (_, classes) in &groups {
        first.extend(specs.iter().filter(|p| classes.contains(&p[0])));
        let paths: Vec<Vec<String>> = std::mem::take(&mut first).into_iter().cloned().collect();
        runs.extend(rerun_failed_once(config, &paths, kotest));
    }
    if groups.is_empty() {
        let paths: Vec<Vec<String>> = first.into_iter().cloned().collect();
        runs.extend(rerun_failed_once(config, &paths, kotest));
    }
    runs
}

fn rerun_failed_once(
    config: &RunConfig,
    failed: &[Vec<String>],
    kotest: &std::collections::BTreeSet<String>,
) -> Option<RunConfig> {
    let failed: Vec<&Vec<String>> = failed.iter().filter(|p| !p.is_empty()).collect();
    let args = match framework_of(config)? {
        Framework::Cargo => return rerun_cargo(config, failed),
        Framework::Unity => return crate::run::unity::with_tests(config, &failed),
        Framework::Go => go_args(&config.args, &failed)?,
        Framework::Pytest => {
            let ids = unique(failed.iter().map(|p| pytest_node_id(p)));
            let kept = drop_flag(&config.args, &["-k"]).into_iter().filter(|a| {
                !a.contains(".py::")
                    && !a.ends_with(".py")
                    && !matches!(a.as_str(), "test" | "tests" | "test/" | "tests/")
            });
            kept.chain(ids).collect()
        }
        Framework::Jvm => {
            let (args, env) = jvm_args(config, &failed, kotest)?;
            return Some(RunConfig { args, env, ..config.clone() });
        }
        Framework::Sbt => crate::sbttest::rerun_args(&config.args, &failed)?,
        Framework::Js => js_args(config, &failed)?,
        Framework::NodeTest => return rerun_node_test(config, &failed),
        Framework::Mocha => mocha_args(config, &failed)?,
        Framework::Jasmine => jasmine_args(config, &failed)?,
        Framework::Records => crate::python::rerun_args(&config.args, &failed)?,
        Framework::Ruby => ruby_args(config, &failed)?,
        Framework::Xcode => crate::run::xcresult::rerun_args(&config.args, &failed)?,
        Framework::Swift => crate::swifttest::rerun_args(&config.args, &failed)?,
        Framework::Cpp(f) => crate::cpptests::rerun_args(f, &config.args, &failed)?,
        Framework::Php => crate::phptests::rerun_args(&config.command, &config.args, &failed)?,
        Framework::Dotnet => crate::dotnettests::rerun_args(&config.args, &failed)?,
    };
    Some(RunConfig { args, ..config.clone() })
}

/// RSpec's full description of an example from its path: a part starting with `#`, `.` or `::` follows the one
/// before it without a space (`Shelf::Book#classic? is true`), as RSpec builds it.
pub fn rspec_description(path: &[String]) -> String {
    let mut out = String::new();
    for part in path {
        if !out.is_empty() && !(part.starts_with('#') || part.starts_with('.') || part.starts_with("::")) {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

pub(crate) fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// One word of the command Rake runs through a shell (`TESTOPTS`, `SPEC_OPTS`): as it is when the shell reads it
/// literally, else quoted for the platform's shell (`sh`, or `cmd` through Ruby on Windows).
pub(crate) fn rake_word(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_-+=:#/.,@%^".contains(c)) {
        s.to_owned()
    } else if cfg!(windows) {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        shell_quote(s)
    }
}

/// The words of a `TESTOPTS` / `SPEC_OPTS` value, as the shell Rake runs them through reads them.
pub(crate) fn rake_words(s: &str) -> Vec<String> {
    ide_run::import::split_args(s)
}

/// RSpec reruns its failed examples by their full descriptions (`-e`, which matches a part of one); the run's own
/// example and line filters go, the files and folders stay. `rake spec` takes them in `SPEC_OPTS`, through a shell.
fn rspec_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let names = unique(failed.iter().map(|p| rspec_description(p)));
    if names.is_empty() {
        return None;
    }
    if config.kind == "rake" {
        let mut args: Vec<String> = config.args.iter().filter(|a| !a.starts_with("SPEC_OPTS=")).cloned().collect();
        let opts = names.iter().map(|n| format!("-e {}", shell_quote(n))).collect::<Vec<_>>().join(" ");
        args.push(format!("SPEC_OPTS={opts}"));
        return Some(args);
    }
    // `spec/a_spec.rb:12` (a gutter run) keeps its file, so the rerun stays in it.
    static LOCATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.rb((:\d+)+|\[[\d:,]+\])$").unwrap());
    let mut args: Vec<String> = Vec::new();
    for a in drop_flag(&config.args, &["-e", "--example", "-E", "--example-matches"]) {
        let a = match LOCATION.find(&a) {
            Some(m) => format!("{}.rb", &a[..m.start()]),
            None => a,
        };
        if !args.contains(&a) {
            args.push(a);
        }
    }
    args.extend(names.into_iter().flat_map(|n| ["-e".to_owned(), n]));
    Some(args)
}

fn is_rspec(config: &RunConfig) -> bool {
    config.kind == "rspec" || (config.kind == "rake" && config.args.iter().any(|a| a == "spec" || a.ends_with(":spec")))
}

/// Minitest's `--name=` (one argument: rake's loader would `require` the value of `-n x`), through `TESTOPTS=` for Rake.
fn ruby_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    if is_rspec(config) {
        return rspec_args(config, failed);
    }
    let tests = unique(failed.iter().filter(|p| p.len() == 2).map(|p| escape_regex(&format!("{}#{}", p[0], p[1]))));
    // One test is named exactly (`Class#test_x`), unless its name needs escaping.
    if tests.is_empty() {
        return None;
    }
    let name = match tests.as_slice() {
        [one] if !one.contains('\\') => format!("--name={one}"),
        _ => format!("--name=/^({})$/", tests.join("|")),
    };
    let is_name = |a: &str| a.starts_with("--name=") || a.starts_with("-n");
    let mut args: Vec<String> = Vec::new();
    let mut it = config.args.iter();
    while let Some(a) = it.next() {
        if a == "-n" || a == "--name" {
            it.next();
        } else if !is_name(a) {
            args.push(a.clone());
        }
    }
    if config.kind == "rake" {
        // Rake's TestTask runs Ruby through a shell, which would split a name at its spaces and read its quotes,
        // `|`, `(` and `$`: each word goes quoted.
        let opts = args.iter().position(|a| a.starts_with("TESTOPTS="));
        let mut words: Vec<String> = Vec::new();
        if let Some(i) = opts {
            let old = rake_words(&args.remove(i)["TESTOPTS=".len()..]);
            let mut it = old.into_iter();
            while let Some(o) = it.next() {
                if o == "-n" || o == "--name" {
                    it.next();
                } else if !is_name(&o) {
                    words.push(o);
                }
            }
        }
        words.push(name);
        args.push(format!("TESTOPTS={}", words.iter().map(|w| rake_word(w)).collect::<Vec<_>>().join(" ")));
    } else {
        args.push(name);
    }
    Some(args)
}

fn go_args(base: &[String], failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let pkgs = unique(failed.iter().map(|p| p[0].clone()));
    if pkgs.len() != 1 {
        return None;
    }
    if failed.iter().any(|p| p.len() == 1) {
        return Some(base.to_vec());
    }
    let pattern = unique(
        failed.iter().map(|p| p[1..].iter().map(|n| format!("^{}$", escape_regex(n))).collect::<Vec<_>>().join("/")),
    )
    .join("|");
    let rest = drop_flag(base.get(1..).unwrap_or(&[]), &["-run", "-test.run", "--run", "--test.run"]);
    Some(["test".to_owned(), "-run".to_owned(), pattern].into_iter().chain(rest).collect())
}

/// Whether a failed JVM test is a Kotest one: its class is a known spec, the run was a Kotest one, or its name is
/// no method's (a JUnit 5 method ends in `()`, a JUnit 4 parameterized one in `[n]`, and an invocation of a JUnit 5
/// parameterized method, `adds(int, int) > [1] 1, 2`, starts with `[` under its method).
fn is_kotest(config: &RunConfig, path: &[String], kotest: &std::collections::BTreeSet<String>) -> bool {
    static PARAMETERIZED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w$]+\[.*\]$").unwrap());
    let Some(last) = path.last().filter(|_| path.len() >= 2) else { return false };
    let invocation = last.starts_with('[') && path[1..path.len() - 1].iter().any(|s| s.ends_with(')'));
    kotest.contains(&path[0])
        || config.env.contains_key("kotest_filter_specs")
        || (!last.ends_with(')')
            && !PARAMETERIZED.is_match(last)
            && !invocation
            && (path.len() > 2 || last.contains(char::is_whitespace)))
}

/// The `kotest_filter_tests` pattern of a failed Kotest test's path (spec first).
fn kotest_pattern(path: &[String]) -> String {
    let names: Vec<String> = path[1..].iter().map(|n| kotest_name(n).to_owned()).collect();
    crate::targets::kotest_filter(&names)
}

/// A Kotest test's name in its path: the log shows BehaviorSpec's with their keyword (`Given: an order`).
fn kotest_name(name: &str) -> &str {
    ["Given: ", "When: ", "Then: ", "And: "].iter().find_map(|k| name.strip_prefix(k)).unwrap_or(name)
}

fn jvm_args(
    config: &RunConfig,
    failed: &[&Vec<String>],
    kotest: &std::collections::BTreeSet<String>,
) -> Option<(Vec<String>, std::collections::BTreeMap<String, String>)> {
    let (specs, failed): (Vec<&Vec<String>>, Vec<&Vec<String>>) =
        failed.iter().copied().partition(|p| is_kotest(config, p, kotest));
    let tests: Vec<(String, String)> = failed
        .iter()
        .filter(|p| p.len() >= 2)
        .map(|p| (p[0].clone(), p[1].split('(').next().unwrap_or(&p[1]).to_owned()))
        .collect();
    let spec_classes = unique(specs.iter().map(|p| p[0].clone()));
    let classes = unique(failed.iter().filter(|p| p.len() == 1).map(|p| p[0].clone()).chain(spec_classes.clone()));
    if tests.is_empty() && classes.is_empty() {
        return None;
    }
    let mut env = config.env.clone();
    env.remove("kotest_filter_specs");
    env.remove("kotest_filter_tests");
    if !specs.is_empty() {
        let patterns = specs.iter().map(|p| kotest_pattern(p));
        env.insert("kotest_filter_specs".into(), alternatives(spec_classes.iter().map(|c| escape_regex(c)).collect()));
        env.insert("kotest_filter_tests".into(), alternatives(unique(patterns)));
    }
    if config.kind == "maven" || config.command.contains("mvn") {
        let mut specs: Vec<String> = Vec::new();
        for class in unique(tests.iter().map(|t| t.0.clone())) {
            let methods = unique(tests.iter().filter(|t| t.0 == class).map(|t| t.1.clone())).join("+");
            specs.push(format!("{class}#{methods}"));
        }
        specs.extend(classes.into_iter().filter(|c| !tests.iter().any(|t| &t.0 == c)));
        let mut args: Vec<String> = config.args.iter().filter(|a| !a.starts_with("-Dtest=")).cloned().collect();
        args.push(format!("-Dtest={}", specs.join(",")));
        return Some((args, env));
    }
    let filters = unique(tests.iter().map(|t| format!("{}.{}", t.0, t.1)).chain(classes));
    let args = drop_flag(&config.args, &["--tests"])
        .into_iter()
        .chain(filters.into_iter().flat_map(|f| ["--tests".to_owned(), f]))
        .collect();
    Some((args, env))
}

fn js_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let (mut extra, names) = files_and_names(failed)?;
    let dashes = config.args.iter().position(|a| a == "--");
    let flags = ["-t", "--testNamePattern"];
    let args = match dashes {
        None => drop_flag(&config.args, &flags),
        Some(i) => config.args[..i]
            .iter()
            .cloned()
            .chain(["--".to_owned()])
            .chain(drop_flag(&config.args[i + 1..], &flags))
            .collect(),
    };
    extra.retain(|file| !args.contains(file));
    if !names.is_empty() {
        extra.extend(["-t".to_owned(), js_names_pattern(config, failed)]);
    }
    Some(append_script_args(&config.command, &args, extra))
}

/// Jest 30's options that take a value (`jest --help`), aliases included.
const JEST_VALUE_FLAGS: &str = "-c --config -w --maxWorkers -t --testNamePattern --env --testEnvironment --cacheDirectory \
    --changedSince --collectCoverageFrom --coverageDirectory --coverageProvider --coverageThreshold --filter \
    --globalSetup --globalTeardown --globals --haste --maxConcurrency --moduleNameMapper --notifyMode \
    --openHandlesTimeout --outputFile --preset --prettierPath --resolver --rootDir --runner --seed --shard \
    --testEnvironmentOptions --testFailureExitCode --testResultsProcessor --testRunner --testSequencer --testTimeout \
    --transform --workerGracefulExitTimeout";

/// Jest's array options, which take every argument up to the next option.
const JEST_ARRAY_FLAGS: &str = "--coveragePathIgnorePatterns --coverageReporters --ignoreProjects --moduleDirectories \
    --moduleFileExtensions --modulePathIgnorePatterns --modulePaths --projects --reporters --roots --selectProjects \
    --setupFiles --setupFilesAfterEnv --snapshotSerializers --testMatch --testPathIgnorePatterns --testPathPatterns \
    --testRegex --transformIgnorePatterns --unmockedModulePathPatterns --watchPathIgnorePatterns";

/// Vitest 5's options that take a value (`vitest --help`), optional ones (`--changed [since]`) and nested ones included.
const VITEST_VALUE_FLAGS: &str = "-c -p -r -t -u --api --attachmentsDir --bail --browser --changed --config \
    --configLoader --diff --dir --environment --exclude --execArgv --experimental --fsModuleCachePath --hookTimeout \
    --inspect --inspectBrk --listTags --maxConcurrency --maxWorkers --mergeReports --mode --outputFile --pool --project \
    --repeats --reporter --retry --root --sequence --shard --silent --slowTestThreshold --tagsFilter --teardownTimeout \
    --testNamePattern --testTimeout --update --vmMemoryLimit --browser.connectTimeout --browser.detailsPanelPosition \
    --browser.locators --browser.name --browser.trace --browser.traceView.mode --coverage.changed \
    --coverage.customProviderModule --coverage.exclude --coverage.htmlDir --coverage.ignoreClassMethods \
    --coverage.include --coverage.processingConcurrency --coverage.provider --coverage.reporter \
    --coverage.reportsDirectory --coverage.thresholds.autoUpdate --coverage.thresholds.branches \
    --coverage.thresholds.functions --coverage.thresholds.lines --coverage.thresholds.perFile \
    --coverage.thresholds.statements --coverage.watermarks.branches --coverage.watermarks.functions \
    --coverage.watermarks.lines --coverage.watermarks.statements --diff.aAnnotation --diff.aIndicator \
    --diff.bAnnotation --diff.bIndicator --diff.commonIndicator --diff.contextLines \
    --diff.emptyFirstOrLastLinePlaceholder --diff.maxDepth --diff.truncateAnnotation --diff.truncateThreshold \
    --expect.poll.interval --expect.poll.timeout --experimental.importDurations.limit \
    --experimental.importDurations.print --experimental.importDurations.thresholds.danger \
    --experimental.importDurations.thresholds.warn --experimental.vcsProvider --retry.condition --retry.count \
    --retry.delay --sequence.hooks --sequence.seed --sequence.setupFiles --typecheck.checker --typecheck.spawnTimeout \
    --typecheck.tsconfig";

/// Whether `arg` is one of `flags`, spelled in camelCase or kebab-case as both runners take.
fn js_flag_in(flags: &str, arg: &str) -> bool {
    let name = arg.trim_start_matches('-');
    let mut camel = arg[..arg.len() - name.len()].to_owned();
    let mut upper = false;
    for c in name.chars() {
        match c {
            '-' => upper = true,
            c if upper => {
                camel.extend(c.to_uppercase());
                upper = false;
            }
            c => camel.push(c),
        }
    }
    flags.split_ascii_whitespace().any(|f| f == camel)
}

/// [`js_args`] for the failed tests of one file alone, as `-u` needs: the run's own file filters would add their
/// files (the filters are alternatives), so they go, and Jest takes the file as an exact path. Vitest has no exact
/// form: it matches the path, folders included, as part of the file's path.
fn js_file_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let (files, names) = files_and_names(failed)?;
    let jest = js_report(config)? == jsrecords::JEST_REPORT;
    let args = &config.args;
    let first = |n: usize| args.get(n).map(String::as_str);
    let mut start = match args.iter().position(|a| a == "--") {
        Some(i) => i + 1,
        None => match std::path::Path::new(&config.command).file_stem().and_then(|s| s.to_str()) {
            Some("npx" | "bunx") => 1,
            Some("pnpm" | "yarn") if first(0) == Some("exec") => 2,
            Some("npm" | "pnpm" | "yarn" | "bun") if matches!(first(0), Some("run" | "run-script")) => 2,
            Some("npm" | "pnpm" | "yarn" | "bun") => 1,
            _ => 0,
        },
    };
    if !jest && matches!(first(start), Some("run" | "watch" | "dev" | "related" | "bench")) {
        start += 1;
    }
    let start = start.min(args.len());
    let (values, arrays) = if jest { (JEST_VALUE_FLAGS, JEST_ARRAY_FLAGS) } else { (VITEST_VALUE_FLAGS, "") };
    let (mut value, mut array) = (false, false);
    let options = drop_flag(&args[start..], &["-t", "--testNamePattern", "--testPathPattern", "--testPathPatterns"])
        .into_iter()
        .filter(|a| {
            if a.starts_with('-') {
                (value, array) = (js_flag_in(values, a), js_flag_in(arrays, a));
                return true;
            }
            std::mem::take(&mut value) || array
        });
    let kept: Vec<String> = args[..start].iter().cloned().chain(options).collect();
    let mut extra: Vec<String> = jest.then(|| "--runTestsByPath".to_owned()).into_iter().chain(files).collect();
    if !names.is_empty() {
        extra.extend(["-t".to_owned(), js_names_pattern(config, failed)]);
    }
    Some(append_script_args(&config.command, &kept, extra))
}

/// The `-t` pattern of the failed tests' full names. Vitest 5 joins the names of the describe blocks by " > ",
/// earlier versions and Jest by a space.
fn js_names_pattern(config: &RunConfig, failed: &[&Vec<String>]) -> String {
    let vitest = match js_report(config) {
        Some(report) => report != jsrecords::JEST_REPORT,
        None => std::iter::once(&config.command).chain(&config.args).any(|a| a.contains("vitest")),
    };
    let separator = if vitest { " (?:> )?" } else { " " };
    let names = failed.iter().filter(|p| p.len() > 1);
    let names = names.map(|p| p[1..].iter().map(|n| escape_regex(n)).collect::<Vec<_>>().join(separator));
    format!("^(?:{})$", unique(names).join("|"))
}

/// The files of `failed` (records start with the file) and the full names of its tests (describe chain and name).
fn files_and_names(failed: &[&Vec<String>]) -> Option<(Vec<String>, Vec<String>)> {
    let files = unique(failed.iter().map(|p| p[0].clone()));
    let names = unique(failed.iter().filter(|p| p.len() > 1).map(|p| p[1..].join(" ")));
    (!files.is_empty()).then_some((files, names))
}

fn any_of(names: &[String]) -> String {
    names.iter().map(|n| escape_regex(n)).collect::<Vec<_>>().join("|")
}

/// `args` with `extra` appended, after `--` when `command` runs a `package.json` script (`npm run test -- …`).
fn append_script_args(command: &str, args: &[String], extra: Vec<String>) -> Vec<String> {
    let base = std::path::Path::new(command).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let script = base == "npm"
        || (base == "pnpm" && args.first().is_none_or(|a| a != "exec"))
        || (matches!(base.as_str(), "yarn" | "bun") && args.first().is_some_and(|a| a == "run"));
    let mut out = args.to_vec();
    if script && !args.iter().any(|a| a == "--") {
        out.push("--".into());
    }
    out.extend(extra);
    out
}

/// A bare node --test package script can rerun through Node directly. Keep wrappers, lifecycle
/// hooks, custom options and other runners on their original command.
pub(crate) fn node_rerun_base(config: &RunConfig, root: Option<&Path>) -> Option<RunConfig> {
    if config.extras.test_runner.as_deref() != Some("node-test")
        || config.command != "npm"
        || config.args.len() != 2
        || config.args[0] != "run"
    {
        return None;
    }
    let dir = run_dir(config.cwd.as_deref(), root)?;
    let path = dir.join("package.json");
    if path.metadata().ok()?.len() > 1024 * 1024 {
        return None;
    }
    let pkg: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let scripts = pkg["scripts"].as_object()?;
    let name = &config.args[1];
    if scripts.contains_key(&format!("pre{name}"))
        || scripts.contains_key(&format!("post{name}"))
        || scripts.get(name)?.as_str()?.trim() != "node --test"
    {
        return None;
    }
    Some(RunConfig { command: "node".into(), kind: "node".into(), args: vec!["--test".into()], ..config.clone() })
}

/// Node 20 accepts name filters only on the command line and matches the leaf test name.
fn rerun_node_test(config: &RunConfig, failed: &[&Vec<String>]) -> Option<RunConfig> {
    let (files, names) = files_and_names(failed)?;
    if config.command == "node" && config.args.iter().any(|a| a == "--test") {
        let leaves = unique(failed.iter().filter(|p| p.len() > 1).map(|p| p.last().unwrap().clone()));
        let mut args = drop_flag(&config.args, &["--test-name-pattern"]);
        let at = args.iter().position(|a| a == "--test")? + 1;
        args.retain(|a| !files.contains(a));
        if !leaves.is_empty() {
            args.insert(at, format!("--test-name-pattern=^(?:{})$", any_of(&leaves)));
        }
        args.extend(files);
        return Some(RunConfig { args, ..config.clone() });
    }
    let mut env = config.env.clone();
    if !names.is_empty() {
        jsrecords::with_name_pattern(&mut env, &format!("^(?:{})$", any_of(&names)));
    }
    // A file named again would run twice: the failed files replace the run's own.
    let kept: Vec<String> = config.args.iter().filter(|a| !files.contains(a)).cloned().collect();
    Some(RunConfig { args: append_script_args(&config.command, &kept, files), env, ..config.clone() })
}

/// Mocha's `--grep` matches a test's full title: its describe chain and name, space separated.
fn mocha_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let (files, names) = files_and_names(failed)?;
    let flags = ["-g", "--grep", "-f", "--fgrep"];
    let base: Vec<String> = drop_flag(&config.args, &flags).into_iter().filter(|a| !files.contains(a)).collect();
    let mut extra = files;
    if !names.is_empty() {
        extra.extend(["--grep".to_owned(), format!("^(?:{})$", any_of(&names))]);
    }
    Some(append_script_args(&config.command, &base, extra))
}

/// Jasmine's `--filter=` matches a spec's full name; a failed suite (`afterAll`) has no spec of its name: its name
/// followed by a space matches its specs.
fn jasmine_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let (files, names) = files_and_names(failed)?;
    let base: Vec<String> = drop_flag(&config.args, &["--filter"]).into_iter().filter(|a| !files.contains(a)).collect();
    let mut extra = files;
    if !names.is_empty() {
        extra.push(format!("--filter=^(?:{})(?: |$)", any_of(&names)));
    }
    Some(append_script_args(&config.command, &base, extra))
}

const CARGO_TARGETS: [&str; 11] = [
    "--doc",
    "--lib",
    "--bin",
    "--bins",
    "--test",
    "--tests",
    "--example",
    "--examples",
    "--bench",
    "--benches",
    "--all-targets",
];

fn is_doctest(p: &[String]) -> bool {
    p.len() == 3 && p[0].starts_with("Doc-tests ")
}

/// The filter that reruns a doctest: rustdoc splits its test arguments at whitespace, so the whole name
/// (`src/lib.rs - Inv::speak (line 38)`) would be five filters, `-` among them matching every doctest. Its item
/// (`Inv::speak`) is one word; a crate-level doctest goes by its file.
fn doctest_filter(p: &[String]) -> String {
    let item = p[2].split("(line").next().unwrap_or("").split_whitespace().next().unwrap_or("");
    if item.is_empty() { p[1].split_whitespace().next().unwrap_or("").to_owned() } else { item.to_owned() }
}

/// `config.args` split at `--`.
fn cargo_parts(config: &RunConfig) -> (Vec<String>, Vec<String>) {
    match config.args.iter().position(|a| a == "--") {
        Some(i) => {
            (config.args[..i].to_vec(), config.args[i + 1..].iter().filter(|a| *a != "--exact").cloned().collect())
        }
        None => (config.args.clone(), Vec::new()),
    }
}

/// A `rustc --test` binary runs the failed tests by name: its output has no `Running` line, so a path is the name.
fn rerun_rustc(config: &RunConfig, failed: &[&Vec<String>]) -> Option<RunConfig> {
    let mut names: Vec<String> = failed.iter().map(|p| p.join("::")).collect();
    names.sort();
    names.dedup();
    let args: Vec<String> = names.into_iter().chain(["--exact".to_owned()]).collect();
    (args.len() > 1).then(|| RunConfig { args, ..config.clone() })
}

fn rerun_cargo(config: &RunConfig, failed: Vec<&Vec<String>>) -> Option<RunConfig> {
    if config.kind == "rustc" {
        return rerun_rustc(config, &failed);
    }
    let doctests: Vec<String> = unique(failed.iter().filter(|p| is_doctest(p)).map(|p| doctest_filter(p)));
    let mut names: Vec<String> = failed
        .iter()
        .filter(|p| !p[0].starts_with("Doc-tests "))
        .map(|p| match p.len() {
            1 => p.join("::"),
            _ => p[1..].join("::"),
        })
        .collect();
    names.sort();
    names.dedup();
    let (mut before, rest) = cargo_parts(config);
    let chose = before.iter().any(|a| CARGO_TARGETS.contains(&a.as_str()));
    if names.is_empty() {
        // Only doctests failed: only the doctests are built and run again, when no target was chosen.
        if doctests.is_empty() {
            return None;
        }
        if !chose {
            before.push("--doc".into());
        }
        let args = before.into_iter().chain(["--".to_owned()]).chain(rest).chain(doctests).collect();
        return Some(RunConfig { args, ..config.clone() });
    }
    // Doctests failed too: they run again afterwards (`rerun_failed_doctests`), as `--exact` would match none of
    // them and applies to every test binary of one cargo run.
    if !doctests.is_empty() && !chose {
        before.push("--tests".into());
    }
    before.retain(|a| a != "--doc");
    let args = before.into_iter().chain(["--".to_owned()]).chain(rest).chain(names).chain(["--exact".to_owned()]);
    Some(RunConfig { args: args.collect(), ..config.clone() })
}

/// The second run of a Rerun Failed in which both doctests and other Rust tests failed: the doctests, by item.
fn rerun_failed_doctests(config: &RunConfig, failed: &[Vec<String>]) -> Option<RunConfig> {
    if framework_of(config)? != Framework::Cargo
        || !failed.iter().any(|p| !p.is_empty() && !p[0].starts_with("Doc-tests "))
    {
        return None;
    }
    let doctests = unique(failed.iter().filter(|p| is_doctest(p)).map(|p| doctest_filter(p)));
    if doctests.is_empty() {
        return None;
    }
    let (mut before, rest) = cargo_parts(config);
    before.retain(|a| !CARGO_TARGETS.contains(&a.as_str()));
    before.push("--doc".into());
    let args = before.into_iter().chain(["--".to_owned()]).chain(rest).chain(doctests).collect();
    Some(RunConfig { args, ..config.clone() })
}

/// The folder a run works in: its own (relative to the project), else the project's.
pub fn run_dir(cwd: Option<&Path>, root: Option<&Path>) -> Option<PathBuf> {
    match (cwd, root) {
        (Some(cwd), Some(root)) => Some(ide_core::host_path::join(root, cwd)),
        (Some(cwd), None) => Some(cwd.to_path_buf()),
        (None, root) => root.map(Path::to_path_buf),
    }
}

/// What the host thread that delivers a run's output keeps: the unfinished line of each stream, the parser and the
/// results.
pub struct Shared {
    pub name: String,
    pub cwd: String,
    /// stdout's and stderr's unfinished lines: a line of one is never completed by the other.
    pending: [String; 2],
    /// A stream whose unfinished line grew past [`MAX_LINE`]: the rest of that line is dropped.
    dropping: [bool; 2],
    parser: Box<dyn LineParser>,
    pub results: Results,
    wake: UnboundedSender<()>,
}

/// The longest unfinished line the test tree keeps: a longer one is dropped up to its end.
pub const MAX_LINE: usize = crate::swifttest::MAX_RECORD;

pub type Feed = Arc<Mutex<Shared>>;

/// The kind of the configuration an imported report shows in place of a run's.
pub(crate) const IMPORTED: &str = "imported-tests";

/// Whether the results come from a file: nothing ran, so nothing can be rerun.
pub(crate) fn imported(config: &RunConfig) -> bool {
    config.kind == IMPORTED
}

impl Shared {
    pub fn new(config: &RunConfig) -> (Feed, futures::channel::mpsc::UnboundedReceiver<()>) {
        Self::in_dir(config, config.cwd.as_deref())
    }

    /// A feed for a run that works in `dir` (its own folder, else the project's).
    pub fn in_dir(config: &RunConfig, dir: Option<&Path>) -> (Feed, futures::channel::mpsc::UnboundedReceiver<()>) {
        let (wake, rx) = unbounded();
        let cwd = dir.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut parser = parser_in(config, dir.map(Path::to_path_buf));
        parser.set_cwd(&cwd);
        (
            Arc::new(Mutex::new(Self {
                name: config.name.clone(),
                cwd,
                pending: Default::default(),
                dropping: [false; 2],
                parser,
                results: Results::default(),
                wake,
            })),
            rx,
        )
    }

    /// The folder the run works in, against which its results' files are relative.
    pub fn set_cwd(&mut self, cwd: String) {
        self.parser.set_cwd(&cwd);
        self.cwd = cwd;
    }

    /// Results that do not come from the output.
    pub(crate) fn apply(&mut self, events: Vec<Event>) {
        self.results.apply(events);
        self.wake.unbounded_send(()).ok();
    }

    /// Output of the run's stdout.
    pub fn push(&mut self, text: &str) {
        self.push_from(false, text)
    }

    /// A complete event-file record, separate from either output stream's unfinished line.
    #[cfg(any(windows, test))]
    pub(crate) fn push_record(&mut self, line: &str) {
        self.results.apply(self.parser.feed(line));
        self.wake.unbounded_send(()).ok();
    }

    pub fn push_from(&mut self, stderr: bool, text: &str) {
        let s = usize::from(stderr);
        let text = ANSI.replace_all(text, "");
        let mut rest = text.as_ref();
        let mut events = Vec::new();
        while let Some(at) = rest.find('\n') {
            if std::mem::take(&mut self.dropping[s]) {
                self.pending[s].clear();
            } else {
                self.pending[s].push_str(&rest[..at]);
                let line = std::mem::take(&mut self.pending[s]);
                events.extend(self.parser.feed_from(stderr, line.trim_end_matches('\r')));
            }
            rest = &rest[at + 1..];
        }
        if !self.dropping[s] {
            self.pending[s].push_str(rest);
            if self.pending[s].len() > MAX_LINE {
                self.pending[s] = String::new();
                self.dropping[s] = true;
            }
        }
        self.results.apply(events);
        self.wake.unbounded_send(()).ok();
    }

    /// Flush libtest's last line and keep its results for the following rustdoc process.
    pub(crate) fn continue_cargo(&mut self, exit: i32) {
        self.finish(Some(exit));
        self.results.finished = false;
        let (passed, failed, skipped, ms) = self.results.summary.unwrap_or_default();
        self.parser = Box::new(CargoParser {
            totals: (passed, failed, skipped, ms.unwrap_or_default()),
            ..CargoParser::default()
        });
    }

    pub fn finish(&mut self, code: Option<i32>) {
        let mut events = Vec::new();
        for (stderr, rest) in std::mem::take(&mut self.pending).into_iter().enumerate() {
            events.extend(self.parser.feed_from(stderr == 1, rest.trim_end()));
        }
        self.dropping = [false; 2];
        events.extend(self.parser.end());
        self.results.apply(events);
        self.results.finish(code);
        self.wake.unbounded_send(()).ok();
    }
}

/// Folders (below the project root) whose `build/test-results` a Gradle run of module tasks (`:core:model:test`)
/// wrote: the log of such a run names no test, the XML reports do. `cwd` is the run's working directory.
pub fn gradle_test_modules(config: &RunConfig, cwd: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Another runner's run in the same folder would take the reports a Gradle run left there.
    if !crate::jvmagent::is_gradle(config) {
        return out;
    }
    // The tasks: `:app:test` is the module `app`, a bare `test` the build itself; flags and their values are not.
    let tasks =
        config.args.iter().enumerate().filter(|(i, a)| {
            !a.starts_with('-') && !(*i > 0 && GRADLE_VALUE_FLAGS.contains(&config.args[i - 1].as_str()))
        });
    for (_, task) in tasks {
        let parts: Vec<&str> = task.split(':').filter(|p| !p.is_empty()).collect();
        let [module @ .., _] = parts.as_slice() else { continue };
        let dir =
            std::iter::once(cwd).filter(|c| !c.is_empty()).chain(module.iter().copied()).collect::<Vec<_>>().join("/");
        if !out.contains(&dir) {
            out.push(dir);
        }
    }
    out
}

impl Shared {
    /// The tests of the XML reports that the log did not name (Gradle's log lists only the failed ones).
    pub fn add_reports(&mut self, cases: Vec<ide_run::junit::TestCaseReport>) {
        use ide_run::junit::TestCaseStatus;
        let mut events = Vec::new();
        for case in cases {
            if case.output.as_deref().is_some_and(|o| o.contains("io.kotest.engine.")) {
                self.results.kotest.insert(case.class_name.clone());
            }
            let simple = case.class_name.rsplit('.').next().unwrap_or(&case.class_name).to_owned();
            // Gradle's log names a nested test with its containers (`Spec > context > test`), the report without.
            let named = |class: &str| {
                let names = [case.name.clone(), format!("{}()", case.name)];
                self.results.nodes.iter().any(|n| {
                    n.children.is_empty()
                        && n.path.last().is_some_and(|l| names.contains(l))
                        && n.path[..n.path.len() - 1].iter().any(|c| c == class)
                })
            };
            if named(&case.class_name) || named(&simple) {
                continue;
            }
            let path = vec![case.class_name, case.name];
            let status = match case.status {
                TestCaseStatus::Passed => Status::Passed,
                TestCaseStatus::Failed => Status::Failed,
                TestCaseStatus::Skipped => Status::Skipped,
            };
            events.push(result(path.clone(), status, case.duration_ms));
            let text = [case.message, case.output, case.stdout].into_iter().flatten().collect::<Vec<_>>().join("\n");
            events.extend(text.lines().map(|l| Event::Output { path: path.clone(), line: l.to_owned() }));
        }
        self.results.apply(events);
        self.wake.unbounded_send(()).ok();
    }
}

actions!(testtree, [ExpandAll, CollapseAll, UpdateSnapshots, ToggleNavigateWithSingleClick]);

/// Whether a click on a test also opens its source, kept for the user.
const NAVIGATE_ON_CLICK: &str = "tests-navigate-on-click";

/// How the tests selected in the tree are launched from its menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Launch {
    Run,
    Debug,
    Coverage,
    Profile,
}

pub enum TestEvt {
    /// Opens a test's source; `focus` moves the keyboard focus into the editor.
    Jump {
        target: FileTarget,
        focus: bool,
    },
    /// Launches the run's configuration narrowed to the tests at these paths.
    Launch(Launch, Vec<Vec<String>>),
    /// Opens a failed assertion's values side by side; the name is the test's path.
    ShowDiff {
        name: String,
        comparison: Comparison,
    },
    RerunFailed,
    UpdateSnapshots,
    Selected,
}

impl EventEmitter<TestEvt> for TestPanel {}

pub struct TestPanel {
    feed: Feed,
    show_passed: bool,
    show_ignored: bool,
    collapsed: HashSet<usize>,
    selected: Option<usize>,
    focus: FocusHandle,
    export_menu: Option<Point<Pixels>>,
    options_menu: Option<Point<Pixels>>,
    row_menu: Option<(usize, Point<Pixels>)>,
    config: RunConfig,
    data: std::path::PathBuf,
    _task: Task<()>,
}

impl TestPanel {
    /// `config` is the configuration the shown run came from; `data` the folder of the user's own state.
    pub fn new(
        feed: Feed,
        mut wake: futures::channel::mpsc::UnboundedReceiver<()>,
        config: RunConfig,
        data: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let task = cx.spawn(async move |this, cx| {
            while wake.next().await.is_some() {
                while wake.try_recv().is_ok() {}
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            feed,
            show_passed: false,
            show_ignored: true,
            collapsed: HashSet::new(),
            selected: None,
            focus: cx.focus_handle(),
            export_menu: None,
            options_menu: None,
            row_menu: None,
            config,
            data,
            _task: task,
        }
    }

    pub fn counts(&self) -> Counts {
        self.feed.lock().unwrap().results.counts()
    }

    pub fn state_of(&self, path: &[String]) -> Option<Status> {
        self.feed.lock().unwrap().results.state_of(path)
    }

    pub fn state_where(&self, covers: impl Fn(&[String]) -> bool) -> Option<Status> {
        self.feed.lock().unwrap().results.state_where(covers)
    }

    pub fn minitest_state(&self, names: &Regex, file: &Path) -> Option<Status> {
        self.feed.lock().unwrap().results.minitest_state(names, file)
    }

    pub fn failed(&self) -> Vec<Vec<String>> {
        self.feed.lock().unwrap().results.failed_paths()
    }

    pub(crate) fn snapshot_runs(&self, config: &RunConfig) -> Result<std::collections::VecDeque<RunConfig>, String> {
        self.feed.lock().unwrap().results.snapshot_runs(config)
    }

    /// The classes the run's reports show to be Kotest specs.
    pub fn kotest(&self) -> std::collections::BTreeSet<String> {
        self.feed.lock().unwrap().results.kotest.clone()
    }

    pub fn row_names(&self) -> Vec<(String, usize)> {
        let r = &self.feed.lock().unwrap().results;
        r.rows(self.show_passed, self.show_ignored, &self.collapsed)
            .into_iter()
            .map(|(i, d)| (r.get(i).map(|n| n.name.clone()).unwrap_or_default(), d))
            .collect()
    }

    /// The duration of the test or group at `path`, in milliseconds.
    pub fn duration_of(&self, path: &[String]) -> Option<f64> {
        let r = &self.feed.lock().unwrap().results;
        r.duration(*r.index.get(path)?)
    }

    /// The captured output of the selected test (or group).
    pub fn selected_output(&self) -> Option<Vec<String>> {
        let r = &self.feed.lock().unwrap().results;
        let out = r.output(self.selected?);
        (!out.is_empty()).then_some(out)
    }

    pub fn select_name(&mut self, name: &str, cx: &mut Context<Self>) {
        let found = {
            let r = &self.feed.lock().unwrap().results;
            r.rows(true, true, &HashSet::new()).into_iter().find(|&(i, _)| r.get(i).is_some_and(|n| n.name == name))
        };
        self.selected = found.map(|(i, _)| i);
        cx.emit(TestEvt::Selected);
        cx.notify();
    }

    pub fn show_all_output(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        cx.emit(TestEvt::Selected);
        cx.notify();
    }

    pub fn set_filters(&mut self, passed: bool, ignored: bool, cx: &mut Context<Self>) {
        (self.show_passed, self.show_ignored) = (passed, ignored);
        cx.notify();
    }

    fn set_collapsed(&mut self, all: bool, cx: &mut Context<Self>) {
        self.collapsed = if all { self.feed.lock().unwrap().results.groups().collect() } else { HashSet::new() };
        cx.notify();
    }

    /// Asks where to save, then writes the report.
    fn export(&mut self, format: crate::testexport::Format, cx: &mut Context<Self>) {
        self.export_menu = None;
        let (name, cwd) = {
            let f = self.feed.lock().unwrap();
            (f.name.clone(), f.cwd.clone())
        };
        let dir = if cwd.is_empty() { std::env::temp_dir() } else { cwd.clone().into() };
        let file = format!("{}.{}", name.replace(['/', '\\', ':'], "_"), format.ext());
        let asked = cx.prompt_for_new_path(&dir, Some(&file));
        let feed = self.feed.clone();
        cx.spawn(async move |_, _| {
            let Ok(Ok(Some(path))) = asked.await else { return };
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let info = crate::testexport::Info { name: &name, cwd: &cwd, date: crate::testexport::date(secs) };
            let body = crate::testexport::render(format, &feed.lock().unwrap().results, &info);
            std::fs::write(path, body).ok();
        })
        .detach();
    }

    /// The tests of the row `i`: itself, or every test below a group.
    fn tests_of(&self, i: usize) -> Vec<Vec<String>> {
        let r = &self.feed.lock().unwrap().results;
        let (mut out, mut todo) = (Vec::new(), vec![i]);
        while let Some(n) = todo.pop().and_then(|i| r.get(i)) {
            if n.children.is_empty() {
                out.push(n.path.clone());
            }
            todo.extend(n.children.iter().rev());
        }
        out
    }

    pub fn navigates_on_click(&self) -> bool {
        crate::session::ui_load(&self.data, NAVIGATE_ON_CLICK).unwrap_or(false)
    }

    fn toggle_navigate_on_click(&mut self, cx: &mut Context<Self>) {
        crate::session::ui_store(&self.data, NAVIGATE_ON_CLICK, &!self.navigates_on_click());
        cx.notify();
    }

    fn options_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.options_menu?;
        let (pick, close) = (cx.entity(), cx.entity());
        let rows = [crate::ctxpop::Row::item(0, "Navigate with Single Click").active(self.navigates_on_click())];
        let menu = crate::ctxpop::menu(
            "tests-options-menu",
            at,
            &rows,
            move |_| {
                let panel = pick.clone();
                Box::new(move |_, _, cx| {
                    panel.update(cx, |p, cx| {
                        p.options_menu = None;
                        p.toggle_navigate_on_click(cx)
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |p, cx| {
                    p.options_menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }

    /// The right-click menu of a row: the executors the run's configuration has, for this row's tests only.
    fn row_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::ctxpop::Row;
        const JUMP: usize = 4;
        const DIFF: usize = 5;
        const LAUNCHES: [Launch; 4] = [Launch::Run, Launch::Debug, Launch::Coverage, Launch::Profile];
        let (i, at) = self.row_menu?;
        let (name, running) = {
            let r = &self.feed.lock().unwrap().results;
            (r.get(i)?.name.clone(), !r.finished)
        };
        let tests = self.tests_of(i);
        let runs = if running { 0 } else { rerun_failed_runs(&self.config, &tests, &self.kotest()).len() };
        // Only Run can start one run after the other: a selection that needs several is not for the other executors.
        let (on, single) = (runs > 0, runs == 1);
        let mut rows =
            vec![Row::item(0, format!("Run '{name}'")).when(on), Row::item(1, format!("Debug '{name}'")).when(single)];
        if crate::coverage::supports(&self.config) {
            rows.push(Row::item(2, format!("Run '{name}' with Coverage")).when(single));
        }
        if crate::profiler::supports(&self.config) {
            rows.push(Row::item(3, format!("Profile '{name}'")).when(single));
        }
        rows.push(Row::Sep);
        if self.comparison_of(i).is_some() {
            rows.push(Row::item(DIFF, "Show Diff"));
        }
        rows.extend([Row::item(JUMP, "Jump to Source").when(self.source_of(i).is_some())]);
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = crate::ctxpop::menu(
            "tests-row-menu",
            at,
            &rows,
            move |id| {
                let (panel, tests) = (pick.clone(), tests.clone());
                Box::new(move |_, _, cx| {
                    panel.update(cx, |p, cx| {
                        p.row_menu = None;
                        cx.notify();
                        match LAUNCHES.get(id) {
                            Some(how) => cx.emit(TestEvt::Launch(*how, tests.clone())),
                            None if id == DIFF => p.show_diff(i, cx),
                            None => p.jump(i, true, cx),
                        }
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |p, cx| {
                    p.row_menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }

    /// The values of the failed assertion at the row `i`, and the test's path.
    fn comparison_of(&self, i: usize) -> Option<(String, Comparison)> {
        let r = &self.feed.lock().unwrap().results;
        let node = r.get(i).filter(|n| n.own == Some(Status::Failed))?;
        Some((node.path.join("/"), testcompare::of(node)?))
    }

    pub fn show_diff(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some((name, comparison)) = self.comparison_of(i) {
            cx.emit(TestEvt::ShowDiff { name, comparison });
        }
    }

    fn source_of(&self, i: usize) -> Option<FileTarget> {
        let feed = self.feed.lock().unwrap();
        let node = feed.results.get(i)?;
        // A pytest test that did not fail has no line in the output: its `def`.
        node.location.clone().or_else(|| crate::python::pytest_declaration(&node.path, &feed.cwd))
    }

    fn jump(&mut self, i: usize, focus: bool, cx: &mut Context<Self>) {
        if let Some(target) = self.source_of(i) {
            cx.emit(TestEvt::Jump { target, focus });
        }
    }

    pub(crate) fn status_icon(status: Option<Status>) -> &'static str {
        match status {
            Some(Status::Passed) => "test-passed",
            Some(Status::Failed) => "test-failed",
            Some(Status::Skipped) => "test-ignored",
            Some(Status::Running) | None => "test-pending",
        }
    }
}

impl Render for TestPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (counts, total, rows, failed_any, snapshots, running) = {
            let r = &self.feed.lock().unwrap().results;
            let rows = r.rows(self.show_passed, self.show_ignored, &self.collapsed);
            (r.counts(), r.total_ms(), rows, !r.failed_paths().is_empty(), !r.snapshot_failures.is_empty(), !r.finished)
        };
        let failed_any = failed_any && !imported(&self.config);
        let outcome = if counts.failed > 0 {
            Some(Status::Failed)
        } else if counts.passed > 0 {
            Some(Status::Passed)
        } else if counts.skipped > 0 {
            Some(Status::Skipped)
        } else {
            None
        };
        let count =
            |n: u32, text: &str, color: Hsla| (n > 0).then(|| div().text_color(color).child(format!("{n} {text}")));
        let status_bar = div()
            .flex_none()
            .h(px(26.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(icons::icon(if running { "test-pending" } else { Self::status_icon(outcome) }, px(14.), cx))
            .children(count(counts.failed, "failing", p.danger))
            .children(count(counts.passed, "passed", p.fg))
            .children(count(counts.skipped, "ignored", p.fg_muted))
            .when(outcome.is_none(), |d| {
                d.child(div().text_color(p.fg_muted).child(if running { "Running\u{2026}" } else { "No tests" }))
            })
            .children(total.map(|ms| div().text_color(p.fg_muted).child(format_duration(ms))));
        let button = |id: &'static str, icon: &str, tip: &str, pressed: bool, enabled: bool, cx: &App| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .when(pressed, |d| d.bg(p.tab_selected))
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
                .when(!enabled, |d| d.opacity(0.4))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip.to_owned()))
        };
        let toolbar = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(1.))
            .px_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                button("tests-rerun-failed", "rerun", "Rerun Failed Tests", false, failed_any && !running, cx)
                    .when(failed_any && !running, |d| {
                        d.on_click(cx.listener(|_, _, _, cx| cx.emit(TestEvt::RerunFailed)))
                    }),
            )
            .when(snapshots && !running, |d| {
                d.child(
                    button("tests-update-snapshots", "refresh", "Update Snapshots", false, true, cx)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(TestEvt::UpdateSnapshots))),
                )
            })
            .child(button("tests-show-passed", "show-passed", "Show Passed", self.show_passed, true, cx).on_click(
                cx.listener(|this, _, _, cx| {
                    this.show_passed = !this.show_passed;
                    cx.notify();
                }),
            ))
            .child(button("tests-show-ignored", "show-ignored", "Show Ignored", self.show_ignored, true, cx).on_click(
                cx.listener(|this, _, _, cx| {
                    this.show_ignored = !this.show_ignored;
                    cx.notify();
                }),
            ))
            .child(
                button(
                    "tests-expand",
                    "expand-all",
                    &crate::ctxmenu::tip("Expand All", &ExpandAll, cx),
                    false,
                    true,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_collapsed(false, cx))),
            )
            .child(
                button(
                    "tests-collapse",
                    "collapse-all",
                    &crate::ctxmenu::tip("Collapse All", &CollapseAll, cx),
                    false,
                    true,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_collapsed(true, cx))),
            )
            .child(button("tests-export", "export", "Export Test Results", false, true, cx).on_click(cx.listener(
                |this, e: &ClickEvent, _, cx| {
                    this.export_menu = Some(e.position() + point(px(0.), px(12.)));
                    cx.notify();
                },
            )))
            .child(
                button("tests-options", "more", "Test Runner Options", self.options_menu.is_some(), true, cx).on_click(
                    cx.listener(|this, e: &ClickEvent, _, cx| {
                        this.options_menu = Some(e.position() + point(px(0.), px(12.)));
                        cx.notify();
                    }),
                ),
            );
        let export_menu = self.export_menu.map(|at| {
            use crate::testexport::Format;
            let (pick, close) = (cx.entity(), cx.entity());
            let rows = [crate::ctxpop::Row::item(0, "HTML"), crate::ctxpop::Row::item(1, "XML")];
            crate::ctxpop::menu(
                "tests-export-menu",
                at,
                &rows,
                move |id| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |p, cx| p.export(if id == 0 { Format::Html } else { Format::Xml }, cx))
                    })
                },
                move |_, cx| {
                    close.update(cx, |p, cx| {
                        p.export_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let (options_menu, row_menu) = (self.options_view(cx), self.row_view(cx));
        let shown = rows.len();
        let list = uniform_list(
            "test-rows",
            rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let p = *theme::palette(cx);
                let r = &this.feed.lock().unwrap().results;
                range
                    .filter_map(|k| rows.get(k).map(|&(i, depth)| (k, i, depth)))
                    .filter_map(|(k, i, depth)| {
                        let n = r.get(i)?;
                        let group = !n.children.is_empty();
                        let (status, ms) = (r.status(i), r.duration(i));
                        let name = n.name.clone();
                        Some(
                            div()
                                .id(("test-row", k))
                                .w_full()
                                .debug_selector(move || format!("test-row-{name}"))
                                .h(metrics::row())
                                .pl(px(6. + 14. * depth as f32))
                                .pr_2()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.))
                                .cursor_pointer()
                                .when(this.selected == Some(i), |d| d.bg(p.selected))
                                .when(this.selected != Some(i), |d| d.hover(|d| d.bg(p.hover)))
                                .child(div().w(px(12.)).flex_none().when(group, |d| {
                                    d.child(icons::icon(
                                        if this.collapsed.contains(&i) { "chevron-right" } else { "chevron-down" },
                                        px(12.),
                                        cx,
                                    ))
                                }))
                                .child(icons::icon(Self::status_icon(status), px(14.), cx))
                                .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().child(n.name.clone()))
                                .children(
                                    ms.map(|ms| div().flex_none().text_color(p.fg_muted).child(format_duration(ms))),
                                )
                                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                    window.focus(&this.focus, cx);
                                    if e.click_count() >= 2 {
                                        this.jump(i, true, cx);
                                        return;
                                    }
                                    if group && e.position().x < px(20. + 14.) && !this.collapsed.remove(&i) {
                                        this.collapsed.insert(i);
                                    }
                                    this.selected = Some(i);
                                    cx.emit(TestEvt::Selected);
                                    if this.navigates_on_click() {
                                        this.jump(i, false, cx);
                                    }
                                    cx.notify();
                                }))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                        window.focus(&this.focus, cx);
                                        this.selected = Some(i);
                                        this.row_menu = Some((i, e.position));
                                        cx.emit(TestEvt::Selected);
                                        cx.notify();
                                    }),
                                ),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full();
        let empty = (shown == 0).then(|| {
            let text = if running {
                "Waiting for test results\u{2026}"
            } else if outcome.is_none() {
                "No test results"
            } else {
                "Passed tests are hidden"
            };
            div().id("tests-empty").debug_selector(|| "tests-empty".into()).p_2().text_color(p.fg_muted).child(text)
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .key_context("TestTree")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &ExpandAll, _, cx| this.set_collapsed(false, cx)))
            .on_action(cx.listener(|this, _: &CollapseAll, _, cx| this.set_collapsed(true, cx)))
            .on_action(cx.listener(|this, _: &ToggleNavigateWithSingleClick, _, cx| this.toggle_navigate_on_click(cx)))
            .on_action(cx.listener(|_, _: &UpdateSnapshots, _, cx| cx.emit(TestEvt::UpdateSnapshots)))
            .child(status_bar)
            .child(toolbar)
            .child(div().flex_1().min_h_0().children(empty.is_none().then_some(list)).children(empty))
            .children(export_menu)
            .children(options_menu)
            .children(row_menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn run(lines: &[&str]) -> Results {
        let mut parser = CargoParser::default();
        let mut results = Results::default();
        for l in lines {
            results.apply(parser.feed(l));
        }
        results
    }

    const OUTPUT: &[&str] = &[
        "     Running unittests src/lib.rs (target/debug/deps/app-1)",
        "test math::adds ... ok",
        "test math::fails ... FAILED",
        "test slow ... ignored",
        "failures:",
        "",
        "---- math::fails stdout ----",
        "thread 'math::fails' panicked at src/math.rs:12:5:",
        "assertion failed",
        "failures:",
        "    math::fails",
        "test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.02s",
    ];

    #[test]
    fn a_run_works_in_its_own_folder_on_a_windows_host_too() {
        let root = Path::new("C:/src/app");
        let dir = |cwd: &str| run_dir(Some(Path::new(cwd)), Some(root)).unwrap();
        assert_eq!(dir("web"), Path::new("C:/src/app/web"));
        assert_eq!(dir("C:/src/app/web"), Path::new("C:/src/app/web"));
        assert_eq!(run_dir(None, Some(root)).unwrap(), root);
    }

    #[test]
    fn libtest_output_becomes_a_tree_with_counts_output_and_a_location() {
        let r = run(OUTPUT);
        assert_eq!(r.counts(), Counts { passed: 1, failed: 1, skipped: 1, running: 0 });
        assert_eq!(r.total_ms(), Some(20.));
        let fails = r.index[&vec!["src/lib.rs".to_owned(), "math".into(), "fails".into()]];
        assert_eq!(
            r.get(fails).unwrap().location.as_ref().map(|t| (t.path.as_str(), t.line)),
            Some(("src/math.rs", Some(12)))
        );
        assert_eq!(r.output(fails), ["thread 'math::fails' panicked at src/math.rs:12:5:", "assertion failed"]);
        let math = r.index[&vec!["src/lib.rs".to_owned(), "math".into()]];
        assert_eq!(r.status(math), Some(Status::Failed));
        assert_eq!(r.failed_paths(), [["src/lib.rs", "math", "fails"]]);
    }

    #[test]
    fn the_names_of_benchmarks_and_should_panic_tests_have_no_padding_or_mode() {
        let r = run(&[
            "     Running unittests src/lib.rs (target/release/deps/a-300010c2bc30a84b)",
            "test tests::plain ... ignored",
            "test tests::boom    ... FAILED",
            "test tests::bytes   ... bench:         290.56 ns/iter (+/- 565.60) = 3448 MB/s",
            "test tests::panics - should panic ... ok",
        ]);
        let mut names: Vec<_> = r.index.keys().filter(|p| p.len() == 3).map(|p| p[2].as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["boom", "bytes", "panics", "plain"]);
        assert_eq!(r.failed_paths(), [["src/lib.rs", "tests", "boom"]]);
    }

    /// `cargo nextest run --no-fail-fast` 0.9.152 on `fixtures/rust-app` with `--features failing-tests`, an excerpt.
    const NEXTEST_OUTPUT: &[&str] = &[
        "    Starting 10 tests across 3 binaries",
        "        PASS [   0.008s] ( 1/10) inventory tests::formats_prices",
        "        FAIL [   0.125s] ( 5/10) inventory tests::intentionally_failing",
        "  stderr ───",
        "    thread 'tests::intentionally_failing' (14898) panicked at src/lib.rs:162:9:",
        "    assertion `left == right` failed",
        "        PASS [   0.016s] (10/10) inventory::integration unknown_sku_is_an_error",
        "────────────",
        "     Summary [   0.147s] 10 tests run: 9 passed, 1 failed",
        "        FAIL [   0.125s] ( 5/10) inventory tests::intentionally_failing",
        "error: test run failed",
    ];

    #[test]
    fn nextest_output_becomes_a_tree_by_binary_and_reruns_with_nextest() {
        let r = run(NEXTEST_OUTPUT);
        assert_eq!(r.counts(), Counts { passed: 9, failed: 1, skipped: 0, running: 0 });
        assert_eq!(r.total_ms(), Some(147.));
        let failing = r.index[&vec!["inventory".to_owned(), "tests".into(), "intentionally_failing".into()]];
        assert_eq!(
            r.get(failing).unwrap().location.as_ref().map(|t| (t.path.as_str(), t.line)),
            Some(("src/lib.rs", Some(162)))
        );
        assert!(r.index.contains_key(&vec!["inventory::integration".to_owned(), "unknown_sku_is_an_error".into()]));
        let config = RunConfig {
            id: "n".into(),
            name: "n".into(),
            kind: "cargo".into(),
            command: "cargo".into(),
            args: vec!["nextest".into(), "run".into()],
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let again = rerun_failed(&config, &r.failed_paths()).unwrap();
        assert_eq!(again.args, ["nextest", "run", "--", "tests::intentionally_failing", "--exact"]);
    }

    /// `cargo test --doc` (rustc 1.100) of a crate with a failing doctest.
    const DOCTEST_OUTPUT: &[&str] = &[
        "   Doc-tests probe",
        "",
        "running 4 tests",
        "test src/lib.rs - Inv::new (line 15) - compile ... ok",
        "test src/lib.rs - inner::X (line 49) ... ignored",
        "test src/lib.rs - Wrap<T>::get (line 24) ... ok",
        "test src/lib.rs - Inv::speak (line 38) ... FAILED",
        "",
        "failures:",
        "",
        "---- src/lib.rs - Inv::speak (line 38) stdout ----",
        "Test executable failed (exit status: 101).",
        "",
        "stderr:",
        "",
        "thread 'main' (21571) panicked at src/lib.rs:3:1:",
        "fails",
        "",
        "failures:",
        "    src/lib.rs - Inv::speak (line 38)",
        "",
        "test result: FAILED. 2 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.26s",
    ];

    #[test]
    fn doctests_are_nodes_under_their_file_at_their_code_block_and_rerun_by_name() {
        let r = run(DOCTEST_OUTPUT);
        assert_eq!(r.counts(), Counts { passed: 2, failed: 1, skipped: 1, running: 0 });
        let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let speak = r.index[&path(&["Doc-tests probe", "src/lib.rs", "Inv::speak (line 38)"])];
        assert_eq!(
            r.get(speak).unwrap().location.as_ref().map(|t| (t.path.as_str(), t.line)),
            Some(("src/lib.rs", Some(38)))
        );
        assert!(r.output(speak).iter().any(|l| l == "fails"));
        assert_eq!(r.state_of(&path(&["Inv::new (line 15) - compile"])), Some(Status::Passed));
        let config = RunConfig {
            id: "gutter:src/lib.rs:Inv::speak (line 38)".into(),
            name: "d".into(),
            kind: "cargo".into(),
            command: "cargo".into(),
            args: vec!["test".into()],
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let again = rerun_failed(&config, &r.failed_paths()).unwrap();
        assert_eq!(again.args, ["test", "--doc", "--", "Inv::speak"]);
        assert!(rerun_failed_doctests(&config, &r.failed_paths()).is_none());
        // With other tests: those exactly (`tests::a`, not `tests::a_b`), then the doctests in a run of their own.
        let mixed = [path(&["src/lib.rs", "tests", "a"]), r.failed_paths()[0].clone()];
        let again = rerun_failed(&config, &mixed).unwrap();
        assert_eq!(again.args, ["test", "--tests", "--", "tests::a", "--exact"]);
        let runs: Vec<Vec<String>> =
            rerun_failed_runs(&config, &mixed, &Default::default()).into_iter().map(|c| c.args).collect();
        assert_eq!(
            runs,
            [vec!["test", "--tests", "--", "tests::a", "--exact"], vec!["test", "--doc", "--", "Inv::speak"]]
        );
        assert_eq!(rerun_failed_runs(&config, &r.failed_paths(), &Default::default()).len(), 1);
        let crate_level = path(&["Doc-tests probe", "src/lib.rs", "(line 3)"]);
        assert_eq!(doctest_filter(&crate_level), "src/lib.rs");
    }

    #[test]
    fn benchmarks_are_nodes_with_their_timing() {
        let r = run(&[
            "     Running unittests src/lib.rs (target/release/deps/app-1)",
            "test benches::adds ... bench:          17.21 ns/iter (+/- 0.40)",
            "     Running benches/fib.rs (target/release/deps/fib-97d2e326223ad600)",
            "Benchmarking fib 10",
            "Benchmarking fib 10: Warming up for 200.00 ms",
            "Benchmarking fib 10: Collecting 100 samples in estimated 500.26 ms (4.3M iterations)",
            "Benchmarking fib 10: Analyzing",
            "fib 10                  time:   [113.71 ns 114.00 ns 114.27 ns]",
            "Found 6 outliers among 100 measurements (6.00%)",
            "Benchmarking small/a rather long benchmark name: Analyzing",
            "small/a rather long benchmark name",
            "                        time:   [9.8623 ns 9.8909 ns 9.9209 ns]",
            "Benchmarking slow",
            "Benchmarking slow: Warming up for 3.0000 s",
        ]);
        let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let adds = r.index[&path(&["src/lib.rs", "benches", "adds"])];
        assert_eq!(r.status(adds), Some(Status::Passed));
        assert_eq!(r.output(adds), ["bench:          17.21 ns/iter (+/- 0.40)"]);
        let fib = r.index[&path(&["benches/fib.rs", "fib 10"])];
        assert_eq!(r.output(fib), ["fib 10                  time:   [113.71 ns 114.00 ns 114.27 ns]"]);
        let long = r.index[&path(&["benches/fib.rs", "small/a rather long benchmark name"])];
        assert_eq!(r.status(long), Some(Status::Passed));
        assert_eq!(r.counts(), Counts { passed: 3, failed: 0, skipped: 0, running: 1 });
        assert!(recognised(&RunConfig {
            id: "b".into(),
            name: "b".into(),
            kind: "cargo".into(),
            command: "cargo".into(),
            args: vec!["bench".into()],
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        }));
    }

    #[test]
    fn a_gutter_target_takes_the_last_result_of_its_path() {
        let r = run(OUTPUT);
        let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(r.state_of(&path(&["math", "fails"])), Some(Status::Failed));
        assert_eq!(r.state_of(&path(&["adds"])), Some(Status::Passed));
        assert_eq!(r.state_of(&path(&["slow"])), None);
        assert_eq!(r.state_of(&path(&["other"])), None);
    }

    #[test]
    fn passed_tests_are_filtered_out_until_asked_for() {
        let r = run(OUTPUT);
        let names = |p, i| {
            r.rows(p, i, &HashSet::new())
                .iter()
                .filter_map(|&(n, _)| r.get(n).map(|n| n.name.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(names(false, true), ["src/lib.rs", "math", "fails", "slow"]);
        assert_eq!(names(true, false), ["src/lib.rs", "math", "adds", "fails"]);
    }

    #[test]
    fn rerun_names_the_failed_tests_exactly() {
        let config = RunConfig {
            id: "c".into(),
            name: "t".into(),
            kind: "cargo".into(),
            command: "cargo".into(),
            args: vec!["test".into(), "--".into(), "--nocapture".into(), "--exact".into()],
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        assert!(recognised(&config));
        let again = rerun_failed(&config, &run(OUTPUT).failed_paths()).unwrap();
        assert_eq!(again.args, ["test", "--", "--nocapture", "math::fails", "--exact"]);
        assert_eq!(format_duration(1250.), "1.25 s");
    }

    #[test]
    fn a_panic_location_may_have_a_drive_spaces_and_quotes_in_its_path() {
        for (line, path) in [
            ("thread 'm' panicked at src/math.rs:12:5:", "src/math.rs"),
            (r"thread 'm' panicked at C:\my src\a.rs:3:5:", r"C:\my src\a.rs"),
            ("thread 'm' (7) panicked at /tmp/it's here/x.rs:9:1:", "/tmp/it's here/x.rs"),
            ("thread 'main' panicked at 'boom: 1:2:3', src/main.rs:3:5", "src/main.rs"),
            ("thread 'main' panicked at \"a\", src/lib.rs:4:2", "src/lib.rs"),
        ] {
            let m = PANIC.captures(line).unwrap_or_else(|| panic!("{line}"));
            assert_eq!(&m[1], path, "{line}");
        }
        assert_eq!(&PANIC.captures("panicked at /a b/c.rs:3:5:").unwrap()[3], "5");
    }

    #[test]
    fn a_rustc_test_build_reads_libtest_output_and_reruns_the_failed_names_exactly() {
        let mut config = cfg("rustc", "/run/hello-1", &["--exact"]);
        assert_eq!((framework_of(&config), recognised(&config)), (Some(Framework::Cargo), true));
        let r = parse(
            &config,
            "running 3 tests\ntest tests::a ... ok\ntest tests::b ... FAILED\ntest c ... FAILED\n\nfailures:\n",
        );
        assert_eq!(r.counts(), Counts { passed: 1, failed: 2, skipped: 0, running: 0 });
        let failed = r.failed_paths();
        assert!(failed.contains(&vec!["tests".to_owned(), "b".to_owned()]) && failed.contains(&vec!["c".to_owned()]));
        assert_eq!(failed.len(), 2);
        let again = rerun_failed(&config, &failed).unwrap();
        assert_eq!((again.kind.as_str(), again.command.as_str()), ("rustc", "/run/hello-1"));
        assert_eq!(again.args, ["c", "tests::b", "--exact"]);
        assert!(rerun_failed(&config, &[]).is_none());
        config.is_test = false;
        assert_eq!((framework_of(&config), recognised(&config)), (None, false), "a program, not tests");
    }

    #[test]
    fn lines_split_across_chunks_are_parsed_whole() {
        let (feed, _rx) = Shared::new(&cfg("cargo", "cargo", &["test"]));
        let mut f = feed.lock().unwrap();
        f.push("test a::b .");
        f.push(".. ok\n\x1b[32mtest c ... FAILED\x1b[0m\n");
        assert_eq!(f.results.counts(), Counts { passed: 1, failed: 1, skipped: 0, running: 0 });
    }

    #[test]
    fn a_nested_kotest_leaf_loses_the_spec_name_gradle_puts_before_it() {
        let c = cfg("gradle", "gradle", &["test"]);
        let r = parse(
            &c,
            "shop.OrderSpec > Given: an order > When: paid > shop.OrderSpec.Then: it ships FAILED\nshop.CartSpec > shop.CartSpec.x PASSED\n",
        );
        assert_eq!(
            own(&r, &["shop.OrderSpec", "Given: an order", "When: paid", "Then: it ships"]),
            Some(Status::Failed)
        );
        assert_eq!(own(&r, &["shop.CartSpec", "shop.CartSpec.x"]), Some(Status::Passed));
    }

    #[test]
    fn a_gradle_test_run_cleans_its_test_tasks_first() {
        let c =
            cfg("gradle", "./gradlew", &[":app:test", "--tests", "shop.CartSpec", "integrationTest", "-x", "lintTest"]);
        assert_eq!(
            with_reporting(c).args,
            [
                ":app:cleanTest",
                ":app:test",
                "--tests",
                "shop.CartSpec",
                "cleanIntegrationTest",
                "integrationTest",
                "-x",
                "lintTest"
            ]
        );
        let mut again = cfg("gradle", "gradle", &["cleanTest", "test", "--tests", "a.B", "--no-build-cache"]);
        again.env.insert("kotest_filter_specs".into(), "a.B".into());
        assert_eq!(with_reporting(again.clone()).args, again.args);
        assert_eq!(with_reporting(cfg("gradle", "gradle", &["test"])).args, ["cleanTest", "test"]);
        let mut kotest = cfg("gradle", "gradle", &["test"]);
        kotest.env.insert("kotest_filter_specs".into(), "a.B".into());
        assert_eq!(with_reporting(kotest).args, ["cleanTest", "test", "--no-build-cache"]);
        // A task run that is no test run stays as it is.
        let build = RunConfig { is_test: false, ..cfg("gradle", "gradle", &["test"]) };
        assert_eq!(with_reporting(build).args, ["test"]);
    }

    #[test]
    fn kotest_failures_rerun_their_specs_through_kotest_filters() {
        let c = cfg("gradle", "./gradlew", &["test"]);
        let mut r = Results::default();
        r.apply(JvmParser::default().feed("shop.CartSpec > discounts > ten percent FAILED"));
        r.apply(JvmParser::default().feed("shop.OrderSpec > Given: an order > When: paid > Then: it ships FAILED"));
        r.apply(JvmParser::default().feed("shop.MathTest > adds() FAILED"));
        // The specs failed different tests: each reruns in a run of its own, the first with the JUnit tests.
        let runs = rerun_failed_runs(&c, &r.failed_paths(), &Default::default());
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].args, ["test", "--tests", "shop.MathTest.adds", "--tests", "shop.CartSpec"]);
        assert_eq!(runs[0].env["kotest_filter_specs"], r"shop\.CartSpec");
        assert_eq!(runs[0].env["kotest_filter_tests"], "discounts( -- ten percent( -- *)?)?");
        assert_eq!(runs[1].args, ["test", "--tests", "shop.OrderSpec"]);
        assert_eq!(runs[1].env["kotest_filter_specs"], r"shop\.OrderSpec");
        assert_eq!(runs[1].env["kotest_filter_tests"], "an order( -- paid( -- it ships( -- *)?)?)?");
        assert_eq!(rerun_failed(&c, &r.failed_paths()).as_ref(), runs.first());
        // A test named like a method is a Kotest one when the reports show its class is a spec.
        let mut r = Results::default();
        r.apply(JvmParser::default().feed("shop.CartSpec > fails FAILED"));
        let plain = rerun_failed(&c, &r.failed_paths()).unwrap();
        assert_eq!(plain.args, ["test", "--tests", "shop.CartSpec.fails"]);
        let kotest = ["shop.CartSpec".to_owned()].into_iter().collect();
        let again = rerun_failed_in(&c, &r.failed_paths(), &kotest).unwrap();
        assert_eq!(again.args, ["test", "--tests", "shop.CartSpec"]);
        assert_eq!(again.env["kotest_filter_tests"], "fails( -- *)?");
    }

    #[test]
    fn an_invocation_of_a_parameterized_junit_test_reruns_its_method() {
        let c = cfg("gradle", "./gradlew", &["test"]);
        let mut r = Results::default();
        r.apply(JvmParser::default().feed("shop.MathTest > adds(int, int) > [1] 1, 2 FAILED"));
        let again = rerun_failed(&c, &r.failed_paths()).unwrap();
        assert_eq!(again.args, ["test", "--tests", "shop.MathTest.adds"]);
        assert!(!again.env.contains_key("kotest_filter_specs"), "{:?}", again.env);
    }

    #[test]
    fn kotest_reruns_keep_each_spec_with_its_own_failed_tests() {
        let c = cfg("gradle", "./gradlew", &["test"]);
        let kotest = ["shop.ASpec".to_owned(), "shop.BSpec".to_owned()].into_iter().collect();
        let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let failed = [path(&["shop.ASpec", "one"]), path(&["shop.BSpec", "two"])];
        let first = rerun_failed_in(&c, &failed, &kotest).unwrap();
        assert_eq!(first.args, ["test", "--tests", "shop.ASpec"]);
        assert_eq!(first.env["kotest_filter_specs"], r"shop\.ASpec");
        assert_eq!(first.env["kotest_filter_tests"], "one( -- *)?");
        let runs = rerun_failed_runs(&c, &failed, &kotest);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1].args, ["test", "--tests", "shop.BSpec"]);
        assert_eq!(runs[1].env["kotest_filter_tests"], "two( -- *)?");
        // Specs that failed the same tests share a run.
        let same = [path(&["shop.ASpec", "one"]), path(&["shop.BSpec", "one"])];
        let runs = rerun_failed_runs(&c, &same, &kotest);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].env["kotest_filter_specs"], r"(shop\.ASpec|shop\.BSpec)");
    }

    #[test]
    fn only_a_gradle_run_reads_gradle_reports() {
        assert!(gradle_test_modules(&cfg("go", "go", &["test"]), "").is_empty());
        assert!(gradle_test_modules(&cfg("cargo", "cargo", &["test"]), "/p").is_empty());
        assert_eq!(gradle_test_modules(&cfg("gradle", "./gradlew", &["test"]), "/p"), ["/p"]);
    }

    fn cfg(kind: &str, command: &str, args: &[&str]) -> RunConfig {
        RunConfig {
            id: "c".into(),
            name: "t".into(),
            kind: kind.into(),
            command: command.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    #[test]
    fn jest_and_vitest_runs_print_their_json_report_once_and_their_reruns_keep_it() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = r#"{"scripts": {"test": "jest", "test:failing": "OPENIDEA_FAIL=1 jest", "unit": "vitest run",
            "both": "tsc && jest", "lint": "eslint ."}}"#;
        std::fs::create_dir(dir.path().join("web")).unwrap();
        std::fs::write(dir.path().join("web/package.json"), scripts).unwrap();
        let root = Some(dir.path());
        let in_web = |args: &[&str]| {
            let mut c = cfg("npm", "npm", args);
            c.cwd = Some(std::path::PathBuf::from("web").into());
            with_report(c, root).args
        };
        assert_eq!(in_web(&["run", "test"]), ["run", "test", "--", "--json", "--testLocationInResults"]);
        assert_eq!(in_web(&["test"]), ["test", "--", "--json", "--testLocationInResults"]);
        assert_eq!(in_web(&["run", "test:failing"]).last().unwrap(), "--testLocationInResults");
        assert_eq!(in_web(&["run", "unit"]), ["run", "unit", "--", "--reporter=default", "--reporter=json"]);
        // Arguments would reach the last command only, or no runner: left alone and read from the console.
        assert_eq!(in_web(&["run", "both"]), ["run", "both"]);
        assert_eq!(in_web(&["run", "lint"]), ["run", "lint"]);
        let bun = |args: &[&str]| {
            let mut c = cfg("bun", "bun", args);
            c.cwd = Some(std::path::PathBuf::from("web").into());
            with_report(c, root).args
        };
        assert_eq!(bun(&["test"]), ["test"], "bun test is bun's own runner, not the script");
        assert_eq!(bun(&["run", "test"]).last().unwrap(), "--testLocationInResults");

        let mut gutter = cfg("node", "npx", &["vitest", "run", "test/a.test.js", "-t", "a b"]);
        gutter.extras.test_runner = Some("vitest".into());
        let gutter = with_report(gutter, None);
        assert_eq!(gutter.args[5..], ["--reporter=default", "--reporter=json"]);
        assert_eq!(js_report(&gutter), Some(jsrecords::VITEST_REPORT));
        assert_eq!(with_report(gutter.clone(), None).args, gutter.args, "added once");
        let jest = with_report(cfg("node", "npx", &["jest", "a.test.js"]), None);
        assert_eq!(jest.args, ["jest", "a.test.js", "--json", "--testLocationInResults"]);
        assert!(with_report(cfg("node", "node", &["main.js"]), None).args == ["main.js"]);

        // A rerun keeps the report and selects the failed tests.
        let mut c = cfg("npm", "npm", &["run", "test"]);
        c.cwd = Some(std::path::PathBuf::from("web").into());
        let c = with_report(c, root);
        let failed = vec!["test/a.test.js".to_owned(), "Ledger".into(), "fails (1)".into()];
        let rerun = with_report(rerun_failed(&c, &[failed]).unwrap(), root);
        let expected = ["run", "test", "--", "--json", "--testLocationInResults", "test/a.test.js", "-t"];
        assert_eq!(rerun.args[..7], expected);
        assert_eq!(rerun.args[7], r"^(?:Ledger fails \(1\))$");
        assert_eq!(js_report(&rerun), Some(jsrecords::JEST_REPORT));
    }

    #[test]
    fn the_gutter_and_json_report_agree_about_the_package_runner() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("order.test.ts");
        let run = cfg("npm", "npm", &["run", "test"]);
        for (script, runner, mark) in [
            ("env NODE_ENV=test ./node_modules/.bin/jest.cmd --ci", JsTestRunner::Jest, Some(jsrecords::JEST_REPORT)),
            ("cross-env CI=1 pnpm exec vitest run", JsTestRunner::Vitest, Some(jsrecords::VITEST_REPORT)),
            ("tsc && jest", JsTestRunner::Jest, None),
            ("jest\nnpm run clean", JsTestRunner::Jest, None),
            ("vitest run > out", JsTestRunner::Vitest, None),
            ("vitest run | tee test.log", JsTestRunner::Vitest, None),
            ("node --test", JsTestRunner::NodeTest, None),
            ("mocha", JsTestRunner::Mocha, None),
        ] {
            let json = serde_json::json!({"scripts": {"test": script}});
            std::fs::write(dir.path().join("package.json"), json.to_string()).unwrap();
            assert_eq!(crate::targets::js_runner(&file), Some(runner), "{script}");
            let reported = with_report(run.clone(), Some(dir.path()));
            assert_eq!(js_report(&reported), mark, "{script}");
        }
    }

    #[test]
    fn update_snapshots_targets_only_failed_snapshot_assertions_in_each_file() {
        let config = with_report(cfg("node", "npx", &["jest"]), None);
        let report = serde_json::json!({"testResults": [
            {"name": "a.test.js", "assertionResults": [
                {"title":"a (snap)", "status":"failed", "failureMessages":["Error: expect(received).toMatchSnapshot()\n\nSnapshot name: `a (snap) 1`"]},
                {"title":"other", "status":"failed", "failureMessages":["Error: expected 1 to be 2"]},
                {"title":"passed", "status":"passed", "failureMessages":[]}
            ]},
            {"name": "b.test.js", "assertionResults": [
                {"title":"second", "status":"failed", "failureMessages":["Error: Snapshot `second 1` mismatched"]}
            ]}
        ]});
        let line = format!("{}1,{}", jsrecords::JEST_REPORT, &report.to_string()[1..]);
        let mut r = parse(&config, &line);
        assert!(r.snapshot_runs(&config).unwrap().is_empty(), "cannot update a running test");
        r.finish(Some(1));
        let runs = r.snapshot_runs(&config).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].args[3..], ["--runTestsByPath", "a.test.js", "-t", r"^(?:a \(snap\))$"]);
        assert_eq!(runs[1].args[3..], ["--runTestsByPath", "b.test.js", "-t", "^(?:second)$"]);
        assert!(r.snapshot_runs(&cfg("node", "node", &["--test"])).unwrap().is_empty());
    }

    #[test]
    fn update_snapshots_runs_the_failed_file_alone_without_the_runs_own_file_filters() {
        let report = |name: &str| {
            let tests =
                serde_json::json!([{"title":"a", "status":"failed", "failureMessages":["Snapshot name: `a 1`"]}]);
            serde_json::json!({"testResults": [{"name": "src/a.test.js", "assertionResults": tests}]})
                .to_string()
                .replacen('{', &format!("{name}1,"), 1)
        };
        let snapshot_args = |config: RunConfig, mark: &str| {
            let mut r = parse(&config, &report(mark));
            r.finish(Some(1));
            r.snapshot_runs(&config).unwrap().pop_front().unwrap().args
        };
        let jest = with_report(cfg("node", "npx", &["jest", "--config", "jest.config.js", "src", "-t", "x"]), None);
        assert_eq!(
            snapshot_args(jest, jsrecords::JEST_REPORT),
            ["jest", "--config", "jest.config.js", "--json", "--testLocationInResults", "--runTestsByPath"]
                .into_iter()
                .chain(["src/a.test.js", "-t", "^(?:a)$"])
                .collect::<Vec<_>>()
        );
        let mut script = cfg("npm", "npm", &["test", "--", "src", "lib"]);
        script.extras.test_runner = Some("jest".into());
        let script = with_report(script, None);
        assert_eq!(
            snapshot_args(script, jsrecords::JEST_REPORT),
            ["test", "--", "--json", "--testLocationInResults", "--runTestsByPath", "src/a.test.js", "-t", "^(?:a)$"]
        );
        let vitest = with_report(cfg("node", "npx", &["vitest", "run", "src", "--reporter", "dot"]), None);
        assert_eq!(
            snapshot_args(vitest, jsrecords::VITEST_REPORT),
            ["vitest", "run", "--reporter", "dot", "--reporter=default", "--reporter=json", "src/a.test.js", "-t"]
                .into_iter()
                .chain(["^(?:a)$"])
                .collect::<Vec<_>>()
        );
    }

    /// The values of the run's options stay (Jest 30 and Vitest 5 option lists, kebab-case spellings, Jest's arrays
    /// that take every value up to the next option); only its file filters go.
    #[test]
    fn update_snapshots_keeps_the_values_of_every_option_that_takes_one() {
        let failed = vec!["src/a.test.js".to_owned(), "a".to_owned()];
        let args = |args: &[&str]| js_file_args(&with_report(cfg("node", "npx", args), None), &[&failed]).unwrap();
        let kept = |args: &[&str], report: &[&str]| -> Vec<String> {
            let filters = args.iter().filter(|a| !matches!(**a, "src" | "lib"));
            filters.chain(report).map(|a| (*a).to_owned()).collect()
        };
        let jest: Vec<&str> = "jest --cacheDirectory /tmp/c --changed-since main --coverageReporters text lcov \
                               --testMatch **/*.test.js --ci src --coverageProvider v8 lib"
            .split_ascii_whitespace()
            .collect();
        let report = ["--json", "--testLocationInResults", "--runTestsByPath", "src/a.test.js", "-t", "^(?:a)$"];
        assert_eq!(args(&jest), kept(&jest, &report));
        let vitest =
            ["vitest", "run", "--coverage.reporter", "text", "--project", "web", "--changed", "main", "--run", "src"];
        let report = ["--reporter=default", "--reporter=json", "src/a.test.js", "-t", "^(?:a)$"];
        assert_eq!(args(&vitest), kept(&vitest, &report));
    }

    #[test]
    fn vitest_snapshots_are_not_updated_for_a_file_whose_path_is_part_of_another_files() {
        let runs = |runner: &str, files: &[&str]| {
            let failed =
                serde_json::json!({"title":"a", "status":"failed", "failureMessages":["Snapshot `a 1` mismatched"]});
            let passed = serde_json::json!({"title":"b", "status":"passed", "failureMessages":[]});
            let results: Vec<_> = files
                .iter()
                .map(|f| {
                    let test = if *f == "a.test.ts" { &failed } else { &passed };
                    serde_json::json!({"name": f, "assertionResults": [test]})
                })
                .collect();
            let config = with_report(cfg("node", "npx", &[runner, "run"]), None);
            let report = serde_json::json!({"testResults": results}).to_string();
            let mut r = parse(&config, &format!("{}1,{}", js_report(&config).unwrap(), &report[1..]));
            r.finish(Some(1));
            r.snapshot_runs(&config).map(|runs| runs.len())
        };
        let refused = runs("vitest", &["a.test.ts", "Data.test.ts"]).unwrap_err();
        assert!(refused.contains("a.test.ts would also update Data.test.ts"), "{refused}");
        assert_eq!(runs("vitest", &["a.test.ts", "b.test.ts"]), Ok(1));
        assert_eq!(runs("jest", &["a.test.ts", "data.test.ts"]), Ok(1), "Jest takes exact paths");
    }

    #[test]
    fn pnpm_exec_forwards_the_report_and_rerun_flags_directly() {
        let c = with_report(cfg("node", "pnpm", &["exec", "vitest", "run", "order.test.ts"]), None);
        assert_eq!(c.args, ["exec", "vitest", "run", "order.test.ts", "--reporter=default", "--reporter=json"]);
        let again = rerun_failed(&c, &[vec!["order.test.ts".into(), "creates".into()]]).unwrap();
        assert_eq!(
            again.args,
            ["exec", "vitest", "run", "order.test.ts", "--reporter=default", "--reporter=json", "-t", "^(?:creates)$"]
        );
    }

    fn parse(config: &RunConfig, text: &str) -> Results {
        let mut parser = parser_for(config);
        let mut r = Results::default();
        for l in text.lines() {
            r.apply(parser.feed(l));
        }
        r.apply(parser.end());
        r
    }

    fn at(r: &Results, path: &[&str]) -> Option<usize> {
        r.index.get(&path.iter().map(|s| s.to_string()).collect::<Vec<_>>()).copied()
    }

    fn own(r: &Results, path: &[&str]) -> Option<Status> {
        at(r, path).and_then(|i| r.get(i)?.own)
    }

    fn rerun_args(config: &RunConfig, r: &Results) -> Vec<String> {
        rerun_failed(config, &r.failed_paths()).unwrap().args
    }

    const GO: &str = "=== RUN   TestAdd\n--- PASS: TestAdd (0.00s)\n=== RUN   TestSub\n    math_test.go:12: expected 0, got 1\n--- FAIL: TestSub (0.01s)\n=== RUN   TestTable\n=== RUN   TestTable/zero\n=== RUN   TestTable/one\n--- PASS: TestTable (0.00s)\n    --- PASS: TestTable/zero (0.00s)\n    --- SKIP: TestTable/one (0.00s)\nFAIL\nFAIL\texample.com/calc\t0.004s\nok  \texample.com/util\t(cached)\n?   \texample.com/cmd\t[no test files]\n";

    #[test]
    fn go_tests_and_subtests_group_under_their_package_and_rerun_by_pattern() {
        let c = cfg("go", "go", &["test", "-v", "./..."]);
        let r = parse(&c, GO);
        assert_eq!(own(&r, &["example.com/calc", "TestAdd"]), Some(Status::Passed));
        let sub = at(&r, &["example.com/calc", "TestSub"]).unwrap();
        assert_eq!((r.get(sub).unwrap().own, r.get(sub).unwrap().ms), (Some(Status::Failed), Some(10.)));
        let loc = r.get(sub).unwrap().location.clone().unwrap();
        assert_eq!((loc.path.as_str(), loc.line, loc.by_name), ("math_test.go", Some(12), true));
        assert_eq!(own(&r, &["example.com/calc", "TestTable", "one"]), Some(Status::Skipped));
        assert_eq!(own(&r, &["example.com/util"]), Some(Status::Passed));
        assert_eq!(rerun_args(&c, &r), ["test", "-run", "^TestSub$", "-v", "./..."]);
    }

    #[test]
    fn go_benchmark_results_become_nodes() {
        let c = cfg("go", "go", &["test", "-v", "-run", "^$", "-bench", "^BenchmarkSum$"]);
        let r = parse(
            &c,
            "goos: linux\nBenchmarkSum\nBenchmarkSum-4   \t     100\t        45.50 ns/op\nBenchmarkSum/small\nBenchmarkSum/small-4         \t      10\t        45.50 ns/op\nPASS\nok  \texample.com/calc\t0.016s\n",
        );
        assert_eq!(own(&r, &["example.com/calc", "BenchmarkSum"]), Some(Status::Passed));
        assert_eq!(own(&r, &["example.com/calc", "BenchmarkSum", "small"]), Some(Status::Passed));
    }

    #[test]
    fn a_go_benchmark_with_only_custom_metrics_becomes_a_node() {
        let c = cfg("go", "go", &["test", "-v", "-run", "^$", "-bench", "."]);
        let r = parse(
            &c,
            "BenchmarkScan\nBenchmarkScan-4   \t     100\t        12.00 items/op\nBenchmarkMem-4 \t 5\t 3.1e+06 ns/op\t      16 B/op\t       1 allocs/op\nPASS\nok  \texample.com/calc\t0.016s\n",
        );
        assert_eq!(own(&r, &["example.com/calc", "BenchmarkScan"]), Some(Status::Passed));
        assert_eq!(own(&r, &["example.com/calc", "BenchmarkMem"]), Some(Status::Passed));
    }

    #[test]
    fn go_without_verbose_locates_failures_printed_after_the_result() {
        let c = cfg("go", "go", &["test"]);
        let r =
            parse(&c, "--- FAIL: TestSub (0.00s)\n    math_test.go:9: nope\nFAIL\nFAIL\texample.com/calc\t0.002s\n");
        let i = at(&r, &["example.com/calc", "TestSub"]).unwrap();
        assert_eq!(r.get(i).unwrap().location.as_ref().and_then(|l| l.line), Some(9));
    }

    #[test]
    fn a_go_test_run_gets_v_and_shows_its_test_and_subtests() {
        let gutter = cfg("go", "go", &["test", "-run", "^TestSum$"]);
        let c = with_reporting(gutter.clone());
        assert_eq!(c.args, ["test", "-v", "-run", "^TestSum$"]);
        assert_eq!(with_reporting(c.clone()).args, c.args);
        assert_eq!(with_reporting(cfg("go", "go", &["run", "."])).args, ["run", "."]);
        assert_eq!(
            with_reporting(cfg("go", "go", &["test", "./...", "-args", "-v"])).args,
            ["test", "-v", "./...", "-args", "-v"]
        );
        assert_eq!(
            with_reporting(cfg("go", "go", &["test", "./...", "--args", "-v"])).args,
            ["test", "-v", "./...", "--args", "-v"]
        );
        assert_eq!(with_reporting(cfg("go", "go", &["test", "--v", "./..."])).args, ["test", "--v", "./..."]);
        let failed = [vec!["p".to_owned(), "TestA".to_owned()]];
        let args: Vec<String> = ["test", "--run", "Old", "--race", "./..."].map(str::to_owned).to_vec();
        assert_eq!(
            go_args(&args, &failed.iter().collect::<Vec<_>>()).unwrap(),
            ["test", "-run", "^TestA$", "--race", "./..."]
        );
        let r = parse(
            &c,
            "=== RUN   TestSum\n=== RUN   TestSum/empty\n=== RUN   TestSum/one\n--- PASS: TestSum (0.00s)\n    --- PASS: TestSum/empty (0.00s)\n    --- PASS: TestSum/one (0.01s)\nPASS\nok  \texample.com/shop/pkg/money\t0.004s\n",
        );
        let pkg = "example.com/shop/pkg/money";
        assert_eq!(own(&r, &[pkg, "TestSum"]), Some(Status::Passed));
        assert_eq!(own(&r, &[pkg, "TestSum", "empty"]), Some(Status::Passed));
        assert_eq!(own(&r, &[pkg, "TestSum", "one"]), Some(Status::Passed));
        assert!(r.get(at(&r, &[pkg, "TestSum", "one"]).unwrap()).unwrap().ms.is_some());
    }

    const PYTEST: &str = "============================= test session starts ==============================\ncollected 4 items\n\ntests/test_math.py::test_add PASSED                                      [ 25%]\ntests/test_math.py::test_sub FAILED                                      [ 50%]\ntests/test_math.py::TestDiv::test_zero[1] SKIPPED (no zero)              [ 75%]\ntests/test_math.py::TestDiv::test_ok PASSED                              [100%]\n\n=================================== FAILURES ===================================\n___________________________________ test_sub ___________________________________\n\n    def test_sub():\n>       assert 1 - 1 == 1\nE       assert 0 == 1\n\ntests/test_math.py:7: AssertionError\n=========================== short test summary info ============================\nFAILED tests/test_math.py::test_sub - assert 0 == 1\n=============== 1 failed, 2 passed, 1 skipped in 0.12s ===============\n";

    #[test]
    fn pytest_verbose_ids_become_a_tree_with_failure_sections() {
        let c = cfg("pytest", "pytest", &["tests/", "-k", "x", "-v"]);
        let r = parse(&c, PYTEST);
        assert_eq!(own(&r, &["tests/test_math.py", "test_add"]), Some(Status::Passed));
        assert_eq!(own(&r, &["tests/test_math.py", "TestDiv", "test_zero", "[1]"]), Some(Status::Skipped));
        let sub = at(&r, &["tests/test_math.py", "test_sub"]).unwrap();
        assert_eq!(r.get(sub).unwrap().location.as_ref().and_then(|l| l.line), Some(7));
        assert!(r.output(sub).iter().any(|l| l.contains("assert 0 == 1")));
        assert_eq!(r.counts(), Counts { passed: 2, failed: 1, skipped: 1, running: 0 });
        assert_eq!(rerun_args(&c, &r), ["-v", "tests/test_math.py::test_sub"]);
    }

    /// `test_a.py`, run by pytest 9.2 (traceback bodies shortened): `test_u` and `test_msg` are `TestCase` methods.
    const SUBTEST_SECTIONS: &str = r#"
=================================== FAILURES ===================================
___________________________ T.test_msg [a - b] (i=1) ___________________________

E           AssertionError: boom - x

test_a.py:11: AssertionError
__________________________________ T.test_msg __________________________________

E       AssertionError: own

test_a.py:12: AssertionError
----------------------------- Captured stdout call -----------------------------
SUBFAILED[a - b] (i=1)                            [ 16%]
________________________________ T.test_u (i=1) ________________________________

E               AssertionError: 1 == 1

test_a.py:7: AssertionError
____________________________ test_sub [even] (i=1) _____________________________

E               assert 1 != 1

test_a.py:22: AssertionError
___________________________________ test_sub ___________________________________
contains 1 failed subtest
___________________________ test_par[a b] (p='a b') ____________________________

E           AssertionError: assert 'a b' == 'c'

test_a.py:35: AssertionError
________________________________ test_par[a b] _________________________________
contains 1 failed subtest
=========================== short test summary info ============================
SUBFAILED[a - b] (i=1) test_a.py::T::test_msg - AssertionError: boom - x
FAILED test_a.py::T::test_msg - AssertionError: own
SUBFAILED(i=1) test_a.py::T::test_u - AssertionError: 1 == 1
SUBFAILED[even] (i=1) test_a.py::test_sub - assert 1 != 1
FAILED test_a.py::test_sub - contains 1 failed subtest
SUBFAILED(p='a b') test_a.py::test_par[a b] - AssertionError: assert 'a b' ==...
FAILED test_a.py::test_par[a b] - contains 1 failed subtest
"#;
    const SUBTEST_TOTAL: &str = "============== 7 failed, 4 passed, 4 subtests passed in 0.05s ==============\n";

    #[test]
    fn a_failed_pytest_subtest_fails_its_test() {
        let sections = format!("{SUBTEST_SECTIONS}{SUBTEST_TOTAL}");
        let verbose = r#"test_a.py::T::test_clean PASSED                                          [ 14%]
test_a.py::T::test_msg FAILED                                            [ 28%]
test_a.py::T::test_u PASSED                                              [ 42%]
test_a.py::test_sub SUBPASSED[even] (i=0)                                [ 57%]
test_a.py::test_sub SUBFAILED[even] (i=1)                                [ 57%]
test_a.py::test_sub FAILED                                               [ 57%]
test_a.py::test_par[a b] SUBFAILED(p='a b')                              [ 71%]
test_a.py::test_par[a b] FAILED                                          [ 71%]
test_a.py::test_par[c] SUBPASSED(p='c PASSED d')                         [ 85%]
test_a.py::test_par[c] PASSED                                            [ 85%]
test_a.py::test_skip SUBSKIPPED[s] (no)                                  [100%]
test_a.py::test_skip PASSED                                              [100%]
"#;
        let xdist = r#"[gw1] [ 14%] SUBPASSED(i='0') test_a.py::T::test_clean 
[gw1] [ 14%] PASSED test_a.py::T::test_clean 
[gw0] [ 28%] SUBFAILED[a - b] (i=1) test_a.py::T::test_msg 
[gw0] [ 28%] FAILED test_a.py::T::test_msg 
[gw1] [ 42%] SUBFAILED(i=1) test_a.py::T::test_u 
[gw1] [ 42%] PASSED test_a.py::T::test_u 
[gw0] [ 57%] SUBFAILED[even] (i=1) test_a.py::test_sub 
[gw0] [ 57%] FAILED test_a.py::test_sub 
[gw0] [ 71%] SUBFAILED(p='a b') test_a.py::test_par[a b] 
[gw0] [ 71%] FAILED test_a.py::test_par[a b] 
[gw0] [ 85%] PASSED test_a.py::test_par[c] 
[gw0] [100%] PASSED test_a.py::test_skip 
"#;
        let progress = "test_a.py .F.uFuF..                                                      [100%]\n";
        let plugin = r#"test_a.py::T::test_clean PASSED                                          [ 14%]
test_a.py::T::test_msg FAILED                                            [ 28%]
test_a.py::T::test_u PASSED                                              [ 42%]
test_a.py::test_sub [even] (i=0) SUBPASS                                 [ 57%]
test_a.py::test_sub [even] (i=1) SUBFAIL                                 [ 57%]
test_a.py::test_sub PASSED                                               [ 57%]
test_a.py::test_par[a b] (p='a b') SUBFAIL                               [ 71%]
test_a.py::test_par[a b] PASSED                                          [ 71%]
test_a.py::test_par[c] (p='c PASSED d') SUBPASS                          [ 85%]
test_a.py::test_par[c] PASSED                                            [ 85%]
test_a.py::test_skip [s] SUBSKIP (no)                                    [100%]
test_a.py::test_skip PASSED                                              [100%]
"#;
        // The plugin (pytest < 9) lets a test with failed subtests pass, and puts the words last.
        let plugin_sections = Regex::new(r"(?m)^SUBFAILED(\S.*?[\])]) (test_a)").unwrap();
        let plugin_sections = plugin_sections.replace_all(SUBTEST_SECTIONS, "$1 SUBFAIL $2");
        let plugin_sections =
            Regex::new(r"(?m)^FAILED test_a.py::test_.*\n").unwrap().replace_all(&plugin_sections, "");
        let plugin_sections = Regex::new(r"(?m)^_+ test_\S+(?: b\])? _+\ncontains 1 failed subtest\n")
            .unwrap()
            .replace_all(&plugin_sections, "");
        let total = "============== 5 failed, 6 passed, 4 subtests passed in 0.06s ==============\n";
        let runs = [
            format!("{verbose}{sections}"),
            format!("{xdist}{sections}"),
            format!("{progress}{sections}"),
            format!("{plugin}{plugin_sections}{total}"),
        ];
        for run in runs {
            let r = parse(&cfg("pytest", "pytest", &[]), &run);
            let mut failed: Vec<String> = r.failed_paths().iter().map(|p| pytest_node_id(p)).collect();
            failed.sort();
            let want =
                ["test_a.py::T::test_msg", "test_a.py::T::test_u", "test_a.py::test_par[a b]", "test_a.py::test_sub"];
            assert_eq!(failed, want, "{run}");
            let output = |p: &[&str]| r.output(at(&r, p).unwrap()).join("\n");
            let line = |p: &[&str]| r.get(at(&r, p).unwrap()).unwrap().location.as_ref().and_then(|l| l.line);
            let u = output(&["test_a.py", "T", "test_u"]);
            assert!(u.starts_with("T.test_u (i=1)") && u.contains("1 == 1"), "{u}");
            assert_eq!(line(&["test_a.py", "T", "test_u"]), Some(7));
            let msg = output(&["test_a.py", "T", "test_msg"]);
            for part in ["T.test_msg [a - b] (i=1)", "boom - x", "AssertionError: own"] {
                assert!(msg.contains(part), "{part} in {msg}");
            }
            assert!(output(&["test_a.py", "test_sub"]).contains("assert 1 != 1"));
            assert!(output(&["test_a.py", "test_par", "[a b]"]).contains("'a b' == 'c'"));
            assert_eq!(line(&["test_a.py", "test_par", "[a b]"]), Some(35));
            // Subtests aren't tests of their own: 7 tests ran.
            assert_eq!(r.counts(), Counts { passed: 3, failed: 4, skipped: 0, running: 0 }, "{run}");
        }
    }

    #[test]
    fn pytest_subtests_that_did_not_fail_leave_their_test_alone() {
        let c = cfg("pytest", "pytest", &[]);
        let r = parse(
            &c,
            "test_a.py::test_ok SUBPASSED[a PASSED b]   [ 50%]\ntest_a.py::test_ok SUBSKIPPED[s] (no)   [ 50%]\ntest_a.py::test_ok SUBXFAIL(i=1) (known)   [ 50%]\ntest_a.py::test_ok SKIPPED (later)   [ 50%]\ntest_a.py::test_case[x SUBFAILED(i=1)] PASSED   [100%]\n",
        );
        assert_eq!(own(&r, &["test_a.py", "test_ok"]), Some(Status::Skipped));
        assert_eq!(own(&r, &["test_a.py", "test_case", "[x SUBFAILED(i=1)]"]), Some(Status::Passed));
        assert_eq!(r.nodes.len(), 4);
        // Skipped after a failed subtest: one failed test.
        let r = parse(
            &c,
            "test_a.py::test_x SUBFAILED(i=1)   [ 50%]\ntest_a.py::test_x SKIPPED (later)   [ 50%]\ntest_a.py::test_y PASSED   [100%]\n=== 1 failed, 1 passed, 1 skipped in 0.01s ===\n",
        );
        assert_eq!(r.counts(), Counts { passed: 1, failed: 1, skipped: 0, running: 0 });
        // Printed text (`-s`) and commands name no test or file.
        let r = parse(
            &c,
            "test_a.py::test_x working... SUBFAILED(i=1)\ntest_a.py::test_x working... (i=1) SUBFAIL\nrun.py -F\nmanage.py -x\ntest_a.py::test_x FAILED\n",
        );
        assert_eq!(r.nodes.len(), 2);
    }

    #[test]
    fn pytest_subtests_of_one_name_in_two_files_go_to_their_own_test() {
        let section = |f: &str| format!("____ test_sub (i=1) ____\nE   from {f}\n\n{f}:3: AssertionError\n");
        let run = format!(
            "a.py u.   [ 50%]\nb.py u.   [100%]\n=== FAILURES ===\n{}{}=== short test summary info ===\nSUBFAILED(i=1) a.py::test_sub - from a.py\nSUBFAILED(i=1) b.py::test_sub - from b.py\n=== 2 failed, 2 passed in 0.01s ===\n",
            section("a.py"),
            section("b.py")
        );
        let r = parse(&cfg("pytest", "pytest", &[]), &run);
        for f in ["a.py", "b.py"] {
            let output = r.output(at(&r, &[f, "test_sub"]).unwrap()).join("\n");
            assert!(output.contains(&format!("from {f}")), "{output}");
        }
        assert_eq!(r.counts(), Counts { passed: 0, failed: 2, skipped: 0, running: 0 });
    }

    #[test]
    fn pytest_progress_letters_of_reruns_and_unnamed_subtests() {
        let c = cfg("pytest", "pytest", &[]);
        let r = parse(&c, "a.py R..   [ 50%]\nb.py RRF   [ 75%]\nc.py Rs   [ 90%]\nd.py u.   [100%]\n");
        let state = |f: &str| at(&r, &[f]).and_then(|i| r.get(i).unwrap().own);
        assert_eq!(["a.py", "b.py", "c.py"].map(state), [Status::Passed, Status::Failed, Status::Skipped].map(Some));
        assert!(at(&r, &["d.py"]).is_none());
        let r = parse(
            &c,
            "a.py::test_x FAILED   [100%]\n=== FAILURES ===\n____ test_x ____\n--- Captured stdout call ---\nsetup.py -\n",
        );
        assert!(r.output(at(&r, &["a.py", "test_x"]).unwrap()).iter().any(|l| l == "setup.py -"));
        // `-rA`: what a passing test printed isn't its place.
        let r = parse(
            &c,
            "a.py::test_ok PASSED   [100%]\n=== PASSES ===\n____ test_ok ____\nlib/foo.py:10: Warning: x\n=== short test summary info ===\nPASSED a.py::test_ok\n=== 1 passed in 0.01s ===\n",
        );
        let i = at(&r, &["a.py", "test_ok"]).unwrap();
        assert!(r.output(i).iter().any(|l| l.contains("lib/foo.py:10")) && r.get(i).unwrap().location.is_none());
    }

    #[test]
    fn a_run_without_a_folder_works_in_the_project() {
        let root = Path::new("/p");
        assert_eq!(run_dir(None, Some(root)).as_deref(), Some(root));
        assert_eq!(run_dir(Some(Path::new("tests")), Some(root)).as_deref(), Some(Path::new("/p/tests")));
        assert_eq!(run_dir(Some(Path::new("/q")), Some(root)).as_deref(), Some(Path::new("/q")));
        assert_eq!(run_dir(None, None), None);
    }

    #[test]
    fn pytest_non_verbose_failures_are_resolved_from_the_short_summary() {
        let c = cfg("pytest", "pytest", &[]);
        let r = parse(
            &c,
            "tests/test_a.py .F\n=== FAILURES ===\n___ test_two[1.5] ___\n\nE   boom\ntests/test_a.py:4: Error\n=== short test summary info ===\nFAILED tests/test_a.py::test_two[1.5] - boom\n=== 1 failed, 1 passed in 0.01s ===\n",
        );
        let i = at(&r, &["tests/test_a.py", "test_two", "[1.5]"]).unwrap();
        assert_eq!(r.get(i).unwrap().own, Some(Status::Failed));
        assert_eq!(r.get(i).unwrap().location.as_ref().and_then(|l| l.line), Some(4));
    }

    #[test]
    fn pytest_results_keep_a_file_path_with_spaces() {
        let c = cfg("pytest", "pytest", &[]);
        let r = parse(
            &c,
            "integration tests/test_api.py::test_ok PASSED [ 50%]\nintegration tests/test_api.py::TestA::test_b[x y] FAILED [100%]\n=== short test summary info ===\nFAILED integration tests/test_api.py::TestA::test_b[x y] - boom\n=== 1 failed, 1 passed in 0.01s ===\n",
        );
        assert_eq!(own(&r, &["integration tests/test_api.py", "test_ok"]), Some(Status::Passed));
        assert_eq!(own(&r, &["integration tests/test_api.py", "TestA", "test_b", "[x y]"]), Some(Status::Failed));
    }

    #[test]
    fn gradle_logging_and_surefire_reports_are_read_and_rerun() {
        let c = cfg("gradle", "./gradlew", &["test", "--tests", "Old"]);
        let r = parse(
            &c,
            "> Task :test\n\nOrderControllerTest > shouldListOrders() PASSED\n\nOrderControllerTest > shouldCreateOrder() FAILED\n    org.opentest4j.AssertionFailedError at OrderControllerTest.kt:22\n\nOrderControllerTest > Paging > firstPage() SKIPPED\n\n3 tests completed, 1 failed, 1 skipped\n",
        );
        assert_eq!(own(&r, &["OrderControllerTest", "shouldListOrders"]), Some(Status::Passed));
        assert_eq!(own(&r, &["OrderControllerTest", "Paging", "firstPage"]), Some(Status::Skipped));
        let i = at(&r, &["OrderControllerTest", "shouldCreateOrder"]).unwrap();
        let loc = r.get(i).unwrap().location.clone().unwrap();
        assert_eq!((loc.path.as_str(), loc.line, loc.by_name), ("OrderControllerTest.kt", Some(22), true));
        assert_eq!(r.counts(), Counts { passed: 1, failed: 1, skipped: 1, running: 0 });
        assert_eq!(rerun_args(&c, &r), ["test", "--tests", "OrderControllerTest.shouldCreateOrder"]);

        let m = cfg("maven", "mvn", &["test"]);
        let r = parse(
            &m,
            "[INFO] Running com.acme.OrderTest\n[ERROR] Tests run: 2, Failures: 1, Errors: 0, Skipped: 0, Time elapsed: 0.05 s <<< FAILURE! -- in com.acme.OrderTest\n[ERROR] com.acme.OrderTest.shouldTotal -- Time elapsed: 0.01 s <<< FAILURE!\norg.opentest4j.AssertionFailedError: expected: <3> but was: <2>\n\tat org.junit.jupiter.api.AssertionUtils.fail(AssertionUtils.java:151)\n\tat com.acme.OrderTest.shouldTotal(OrderTest.java:31)\n\n[INFO] Tests run: 1, Failures: 0, Errors: 0, Skipped: 0, Time elapsed: 0.01 s -- in com.acme.UserTest\n[ERROR] Tests run: 3, Failures: 1, Errors: 0, Skipped: 0\n",
        );
        assert_eq!(own(&r, &["com.acme.UserTest"]), Some(Status::Passed));
        let i = at(&r, &["com.acme.OrderTest", "shouldTotal"]).unwrap();
        let loc = r.get(i).unwrap().location.clone().unwrap();
        assert_eq!((loc.path.as_str(), loc.line), ("com/acme/OrderTest.java", Some(31)));
        assert_eq!(r.counts(), Counts { passed: 2, failed: 1, skipped: 0, running: 0 });
        assert_eq!(rerun_args(&m, &r), ["test", "-Dtest=com.acme.OrderTest#shouldTotal"]);
    }

    const JEST: &str = "PASS src/math.test.ts\n  math\n    \u{2713} adds (2 ms)\n    nested\n      \u{2713} deep (1 ms)\n  \u{2713} top level\n\nFAIL src/order.test.ts (5.2 s)\n  orders\n    \u{2713} lists (3 ms)\n    \u{2715} creates (12 ms)\n    \u{25cb} skipped later\n\n  \u{25cf} orders \u{203a} creates\n\n    expect(received).toBe(expected) // Object.is equality\n\n    Expected: 2\n    Received: 1\n\n      at Object.<anonymous> (node_modules/expect/build/index.js:1:1)\n      at Object.<anonymous> (src/order.test.ts:14:21)\n\nTest Suites: 1 failed, 1 passed, 2 total\nTests:       1 failed, 1 skipped, 4 passed, 6 total\nSnapshots:   0 total\nTime:        6.1 s\n";

    #[test]
    fn jest_describe_blocks_nest_by_indentation_and_failures_link_to_the_project_frame() {
        let c = cfg("npm", "npx", &["jest"]);
        let r = parse(&c, JEST);
        assert_eq!(own(&r, &["src/math.test.ts", "math", "adds"]), Some(Status::Passed));
        assert_eq!(at(&r, &["src/math.test.ts", "math", "adds"]).and_then(|i| r.get(i)?.ms), Some(2.));
        assert_eq!(own(&r, &["src/math.test.ts", "math", "nested", "deep"]), Some(Status::Passed));
        assert_eq!(own(&r, &["src/math.test.ts", "top level"]), Some(Status::Passed));
        assert_eq!(own(&r, &["src/order.test.ts", "orders", "skipped later"]), Some(Status::Skipped));
        let i = at(&r, &["src/order.test.ts", "orders", "creates"]).unwrap();
        let loc = r.get(i).unwrap().location.clone().unwrap();
        assert_eq!((loc.path.as_str(), loc.line, loc.col), ("src/order.test.ts", Some(14), Some(21)));
        assert!(r.output(i).iter().any(|l| l.contains("Expected: 2")));
        assert_eq!(r.counts(), Counts { passed: 4, failed: 1, skipped: 1, running: 0 });
        assert_eq!(r.total_ms(), Some(6100.));
        assert_eq!(
            rerun_args(&c, &r),
            ["jest", "--", "src/order.test.ts", "-t", "^(?:orders creates)$"]
                .map(String::from)
                .iter()
                .filter(|a| *a != "--")
                .cloned()
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn vitest_failure_headers_and_flat_verbose_lines_are_read() {
        let c = cfg("npm", "npx", &["vitest", "run"]);
        let r = parse(
            &c,
            " \u{2713} src/a.test.ts > suite > fine 2ms\n FAIL  src/b.test.ts > Cart > removes item\nAssertionError: x\n \u{276f} src/b.test.ts:5:13\n\u{23af}\u{23af}\u{23af}\n Tests  1 failed | 1 passed (2)\n   Duration  1.5s\n",
        );
        assert_eq!(own(&r, &["src/a.test.ts", "suite", "fine"]), Some(Status::Passed));
        let i = at(&r, &["src/b.test.ts", "Cart", "removes item"]).unwrap();
        assert_eq!(r.get(i).unwrap().location.as_ref().and_then(|l| l.line), Some(5));
        assert_eq!(r.counts(), Counts { passed: 1, failed: 1, skipped: 0, running: 0 });
    }

    #[test]
    fn vitests_notes_after_a_duration_are_not_part_of_the_name() {
        let c = cfg("npm", "npx", &["vitest", "run"]);
        let r = parse(
            &c,
            " RUN  v3.2.4 /p\n\n \u{276f} src/a.test.ts (4 tests | 1 failed) 816ms 13 MB heap used\n   \u{2713} Cart > flaky 3ms (retry x1)\n   \u{2713} Cart > both 2ms (retry x4) (repeat x1)\n   \u{2713} Cart > waits (retry x2) 0ms\n   \u{d7} Cart > always fails 1ms (retry x2)\n     \u{2192} expected 1 to be 2\n\n FAIL  src/a.test.ts > Cart > always fails\nAssertionError: expected 1 to be 2\n",
        );
        for name in ["flaky", "both", "waits (retry x2)"] {
            assert_eq!(own(&r, &["src/a.test.ts", "Cart", name]), Some(Status::Passed), "{name}");
        }
        assert_eq!(r.failed_paths(), [["src/a.test.ts", "Cart", "always fails"]]);
        assert_eq!(r.counts(), Counts { passed: 3, failed: 1, skipped: 0, running: 0 });

        // Titles that look like those notes stay.
        let r = parse(
            &c,
            " RUN  v5.0.5 /p\n\n \u{2713} src/a.test.ts > waits 5ms [fast] 1ms\n \u{2713} src/a.test.ts > caps at 12 MB heap used 1ms 11 MB heap used\n \u{2193} src/a.test.ts > waits 5ms [slow] 0ms [not today]\n \u{2193} src/a.test.ts > parses [1, 2]\n",
        );
        for (name, status) in [
            ("waits 5ms [fast]", Status::Passed),
            ("caps at 12 MB heap used", Status::Passed),
            ("waits 5ms [slow]", Status::Skipped),
            ("parses [1, 2]", Status::Skipped),
        ] {
            assert_eq!(own(&r, &["src/a.test.ts", name]), Some(status), "{name}");
        }
    }

    #[test]
    fn module_tasks_name_the_folders_of_their_xml_reports() {
        let c =
            cfg("gradle", "./gradlew", &["-Pa=b", ":core:model:test", "--tests", "X", ":app:test", ":test", "test"]);
        assert_eq!(gradle_test_modules(&c, ""), ["core/model", "app", ""]);
        assert_eq!(gradle_test_modules(&c, "gshop"), ["gshop/core/model", "gshop/app", "gshop"]);
        let root = cfg("gradle", "gradle", &["test", "--tests", "shop.CartSpec", "-x", "lint"]);
        assert_eq!(gradle_test_modules(&root, "/p/shop"), ["/p/shop"]);
        let (feed, _wake) = Shared::new(&c);
        let case = |name: &str, status| ide_run::junit::TestCaseReport {
            class_name: "shop.core.model.MoneyTest".into(),
            name: name.into(),
            status,
            duration_ms: Some(3.0),
            message: None,
            output: None,
            stdout: None,
        };
        let mut shared = feed.lock().unwrap();
        shared.finish(Some(0));
        assert_eq!(shared.results.counts(), Counts::default());
        shared.add_reports(vec![
            case("addsCents", ide_run::junit::TestCaseStatus::Passed),
            case("fails", ide_run::junit::TestCaseStatus::Failed),
        ]);
        assert_eq!(shared.results.counts(), Counts { passed: 1, failed: 1, skipped: 0, running: 0 });
    }

    #[test]
    fn a_line_of_stderr_does_not_split_a_record_on_stdout() {
        let (feed, _wake) = Shared::new(&cfg("swiftpm", "swift", &["test"]));
        let mut shared = feed.lock().unwrap();
        let id = "M.S/fails()/A.swift:3:4";
        shared.push(&format!(r#"{{"kind":"event","payload":{{"kind":"testStarted","testID":"{id}"}},"version":0}}"#));
        shared.push("\n");
        let issue = format!(
            r#"{{"kind":"event","payload":{{"kind":"issueRecorded","issue":{{"isKnown":false}},"testID":"{id}"}},"version":0}}"#
        );
        let (head, tail) = issue.split_at(issue.len() / 2);
        shared.push(head);
        shared.push_from(true, "diagnostic on stderr\n");
        shared.push(&format!("{tail}\n"));
        shared.push(&format!(r#"{{"kind":"event","payload":{{"kind":"testEnded","testID":"{id}"}},"version":0}}"#));
        shared.push("\n");
        shared.finish(Some(1));
        assert_eq!(shared.results.state_of(&["M", "S", "fails()"].map(String::from)), Some(Status::Failed));
    }

    #[test]
    fn an_unfinished_line_is_bounded() {
        let (feed, _wake) = Shared::new(&cfg("cargo", "cargo", &["test"]));
        let mut shared = feed.lock().unwrap();
        let chunk = "x".repeat(64 * 1024);
        for _ in 0..(MAX_LINE / chunk.len() + 4) {
            shared.push(&chunk);
            assert!(shared.pending[0].len() <= MAX_LINE + chunk.len());
        }
        shared.push("\ntest a ... ok\n");
        assert_eq!(shared.results.state_of(&["a".to_owned()]), Some(Status::Passed));
    }

    #[test]
    fn swift_results_without_a_folder_of_their_own_are_rooted_in_the_projects_package() {
        let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app");
        let config = cfg("swiftpm", "swift", &["test"]);
        assert!(config.cwd.is_none());
        let dir = run_dir(config.cwd.as_deref(), Some(&package));
        let (feed, _wake) = Shared::in_dir(&config, dir.as_deref());
        let mut shared = feed.lock().unwrap();
        shared.push(include_str!("../tests/fixtures/swift-test-linux.txt"));
        shared.finish(Some(1));
        let xc = ["TallyTests", "TallyXCTests", "testTotalAddsPrices"].map(String::from);
        let st = ["TallyTests", "TallySuite", "addsPrices()"].map(String::from);
        assert_eq!(shared.results.state_of(&xc), Some(Status::Passed));
        assert_eq!(shared.results.state_of(&st), Some(Status::Passed));
        let rows = shared.results.rows(true, true, &Default::default());
        let roots: Vec<&str> = rows
            .iter()
            .filter(|(_, depth)| *depth == 0)
            .filter_map(|(i, _)| Some(shared.results.get(*i)?.name.as_str()))
            .collect();
        assert_eq!(roots, ["TallyTests"], "XCTest and Swift Testing in one tree");
        assert_eq!(shared.cwd, package.to_string_lossy());
    }

    #[test]
    fn xml_reports_add_the_tests_a_gradle_log_left_out() {
        let c = cfg("gradle", "./gradlew", &[":core:model:test"]);
        let (feed, _wake) = Shared::new(&c);
        let case = |name: &str, status| ide_run::junit::TestCaseReport {
            class_name: "shop.core.model.MoneyTest".into(),
            name: name.into(),
            status,
            duration_ms: Some(3.0),
            message: None,
            output: None,
            stdout: None,
        };
        let mut shared = feed.lock().unwrap();
        shared.results.apply(vec![result(vec!["MoneyTest".into(), "addsCents".into()], Status::Failed, None)]);
        shared.finish(Some(1));
        shared.add_reports(vec![
            case("addsCents", ide_run::junit::TestCaseStatus::Failed),
            case("formats", ide_run::junit::TestCaseStatus::Passed),
            case("later", ide_run::junit::TestCaseStatus::Skipped),
        ]);
        assert_eq!(shared.results.counts(), Counts { passed: 1, failed: 1, skipped: 1, running: 0 });
        assert_eq!(shared.results.rows(true, true, &Default::default()).len(), 5);
    }

    #[test]
    fn python_scripts_do_not_open_a_test_tree() {
        let run = |args: &[&str]| RunConfig { is_test: false, ..cfg("python", "/usr/bin/python3", args) };
        for args in [vec!["main.py"], vec!["/tmp/pytest/main.py", "pytest"], vec!["-m", "app", "-m", "pytest"]] {
            let config = run(&args);
            assert!(!recognised(&config));
            assert_eq!(with_reporting(config.clone()).args, config.args);
        }
        assert_eq!(framework_of(&run(&["-u", "-m", "pytest", "test_main.py"])), Some(Framework::Pytest));
        assert_eq!(framework_of(&run(&["-m", "unittest"])), Some(Framework::Records));
        assert_eq!(framework_of(&run(&["-m", "doctest", "sample.py"])), Some(Framework::Records));
    }

    #[test]
    fn frameworks_are_told_from_kind_and_command() {
        let f = |k, c, a: &[&str]| framework_of(&cfg(k, c, a));
        assert_eq!(f("go", "go", &["test"]), Some(Framework::Go));
        assert_eq!(f("", "python", &["-m", "pytest"]), Some(Framework::Pytest));
        assert_eq!(f("", "./gradlew", &["test"]), Some(Framework::Jvm));
        assert_eq!(f("", "npx", &["vitest"]), Some(Framework::Js));
        assert_eq!(f("", "make", &["test"]), None);
    }

    #[test]
    fn node_test_mocha_and_jasmine_read_records_and_rerun_by_full_name() {
        let mut script = cfg("npm", "npm", &["run", "test"]);
        script.extras.test_runner = Some("node-test".into());
        assert_eq!(framework_of(&script), Some(Framework::NodeTest));
        assert_eq!(framework_of(&cfg("node", "node", &["--test", "test/a.js"])), Some(Framework::NodeTest));
        assert_eq!(framework_of(&cfg("node", "node", &["server.js", "--test"])), None);
        assert_eq!(framework_of(&cfg("node", "/p/node_modules/.bin/mocha", &["test/a.js"])), Some(Framework::Mocha));
        assert_eq!(framework_of(&cfg("node", "npx", &["jasmine", "spec/a.js"])), Some(Framework::Jasmine));
        assert!(with_reporting(script.clone()).env["NODE_OPTIONS"].contains("--test-reporter=spec"));

        let record =
            |path: &[&str], status: &str| format!("{}{{\"path\":{:?},\"status\":\"{status}\"}}", jsrecords::MARK, path);
        let lines = [
            "\u{25b6} inventory".to_owned(),
            record(&["test/a.js", "inventory", "counts"], "passed"),
            record(&["test/a.js", "inventory", "shipping", "refuses \"more\" (x)"], "failed"),
            record(&["test/b.js", "loads"], "failed"),
            record(&["test/b.js", "later"], "skipped"),
        ];
        let r = parse(&script, &lines.join("\n"));
        assert_eq!(own(&r, &["test/a.js", "inventory", "counts"]), Some(Status::Passed));
        assert_eq!((r.counts().passed, r.counts().failed, r.counts().skipped), (1, 2, 1));

        let tmp = tempfile::tempdir().unwrap();
        let package = tmp.path().join("package.json");
        std::fs::write(&package, r#"{"scripts":{"test":"node --test"}}"#).unwrap();
        let direct = node_rerun_base(&script, Some(tmp.path())).unwrap();
        let filtered = rerun_failed(&direct, &r.failed_paths()).unwrap();
        assert_eq!(
            filtered.args,
            ["--test", r#"--test-name-pattern=^(?:refuses "more" \(x\)|loads)$"#, "test/a.js", "test/b.js"]
        );
        assert_eq!(rerun_failed(&filtered, &r.failed_paths()).unwrap().args, filtered.args);
        std::fs::write(package, r#"{"scripts":{"test":"node --test","pretest":"echo prepare"}}"#).unwrap();
        assert!(node_rerun_base(&script, Some(tmp.path())).is_none());
        let node = rerun_failed(&script, &r.failed_paths()).unwrap();
        assert_eq!(node.args, ["run", "test", "--", "test/a.js", "test/b.js"]);
        assert_eq!(
            node.env["NODE_OPTIONS"],
            r#"--test-name-pattern="^(?:inventory shipping refuses \"more\" \\(x\\)|loads)$""#
        );
        let mocha = cfg("node", "npx", &["mocha", "test/a.js", "--grep", "^inventory counts$"]);
        assert_eq!(
            rerun_args(&mocha, &r),
            ["mocha", "test/a.js", "test/b.js", "--grep", r#"^(?:inventory shipping refuses "more" \(x\)|loads)$"#]
        );
        let mut jasmine = cfg("npm", "pnpm", &["run", "test"]);
        jasmine.extras.test_runner = Some("jasmine".into());
        assert_eq!(
            rerun_args(&jasmine, &r),
            [
                "run",
                "test",
                "--",
                "test/a.js",
                "test/b.js",
                r#"--filter=^(?:inventory shipping refuses "more" \(x\)|loads)(?: |$)"#
            ]
        );
    }

    const MINITEST_RECORDS: &str = r##"Run options: --seed 1

# Running:

@@OPENIDEA@@{"t":"start","c":"Outer::MixedTest","n":"test_pass","f":"/p/test/mixed_test.rb","l":5}
.@@OPENIDEA@@{"t":"result","c":"Outer::MixedTest","n":"test_pass","s":"passed","d":1.0765999945760996e-05,"f":"/p/test/mixed_test.rb","l":5,"m":""}
@@OPENIDEA@@{"t":"start","c":"Outer::MixedTest","n":"test_fail","f":"/p/test/mixed_test.rb","l":9}
F@@OPENIDEA@@{"t":"result","c":"Outer::MixedTest","n":"test_fail","s":"failed","d":3.638099997260724e-05,"f":"/p/test/mixed_test.rb","l":9,"m":"Expected: 4\n  Actual: 3","af":"/p/test/mixed_test.rb","al":10}
@@OPENIDEA@@{"t":"start","c":"Outer::MixedTest","n":"test_skip","f":"/p/test/mixed_test.rb","l":17}
S@@OPENIDEA@@{"t":"result","c":"Outer::MixedTest","n":"test_skip","s":"skipped","d":6.413999926735414e-06,"f":"/p/test/mixed_test.rb","l":17,"m":"later","af":"/p/test/mixed_test.rb","al":18}
@@OPENIDEA@@{"t":"start","c":"Outer::MixedTest","n":"test_error","f":"/p/test/mixed_test.rb","l":13}
E@@OPENIDEA@@{"t":"result","c":"Outer::MixedTest","n":"test_error","s":"failed","d":3.39670000357728e-05,"f":"/p/test/mixed_test.rb","l":13,"m":"RuntimeError: boom\n    test/mixed_test.rb:14:in `test_error'","af":"/p/test/mixed_test.rb","al":14}
@@OPENIDEA@@{"t":"start","c":"Outer::MixedTest","n":"test_prints","f":"/p/test/mixed_test.rb","l":21}
hello from test
.@@OPENIDEA@@{"t":"result","c":"Outer::MixedTest","n":"test_prints","s":"passed","d":6.783000003451889e-06,"f":"/p/test/mixed_test.rb","l":21,"m":""}


Finished in 0.003778s, 1323.6061 runs/s, 794.1636 assertions/s.

  1) Failure:
Outer::MixedTest#test_fail [test/mixed_test.rb:10]:
Expected: 4
  Actual: 3

5 runs, 3 assertions, 1 failures, 1 errors, 1 skips
@@OPENIDEA@@{"t":"summary","runs":5,"failures":1,"errors":1,"skips":1,"d":0.0019943469999361696}
"##;

    const MINITEST_VERBOSE: &str = "Run options: -v --seed 1

# Running:

Outer::MixedTest#test_pass = 0.00 s = .
Outer::MixedTest#test_fail = 0.00 s = F
Outer::MixedTest#test_skip = 0.00 s = S
Outer::MixedTest#test_error = 0.00 s = E
Outer::MixedTest#test_prints = hello from test
0.00 s = .

Finished in 0.006555s, 762.7835 runs/s, 457.6701 assertions/s.

  1) Failure:
Outer::MixedTest#test_fail [test/mixed_test.rb:10]:
Expected: 4
  Actual: 3

  2) Skipped:
Outer::MixedTest#test_skip [test/mixed_test.rb:18]:
later

  3) Error:
Outer::MixedTest#test_error:
RuntimeError: boom
    /usr/lib/ruby/3.3.0/minitest/test.rb:94:in `block in run'
    test/mixed_test.rb:14:in `test_error'

5 runs, 3 assertions, 1 failures, 1 errors, 1 skips
";

    fn location(r: &Results, path: &[&str]) -> Option<(String, Option<u32>)> {
        let target = r.get(at(r, path)?)?.location.clone()?;
        Some((target.path, target.line))
    }

    fn ruby_tree_is_checked(r: &Results, file: &str) {
        let t = |n: &'static str| ["Outer::MixedTest", n];
        assert_eq!(own(r, &t("test_pass")), Some(Status::Passed));
        assert_eq!(own(r, &t("test_fail")), Some(Status::Failed));
        assert_eq!(own(r, &t("test_error")), Some(Status::Failed));
        assert_eq!(own(r, &t("test_skip")), Some(Status::Skipped));
        assert_eq!(own(r, &t("test_prints")), Some(Status::Passed));
        assert_eq!(location(r, &t("test_fail")), Some((file.to_owned(), Some(10))), "the failed assertion");
        assert_eq!(location(r, &t("test_error")), Some((file.to_owned(), Some(14))), "the error's frame in the test");
        let fail = r.get(at(r, &t("test_fail")).unwrap()).unwrap();
        assert!(fail.output.iter().any(|l| l.contains("Expected: 4")), "{:?}", fail.output);
        assert_eq!(r.summary.map(|s| (s.0, s.1, s.2)), Some((2, 2, 1)));
    }

    #[test]
    fn minitest_reporter_records_become_the_tree_with_failure_locations() {
        let c = cfg("rake", "bundle", &["exec", "rake", "test"]);
        assert!(recognised(&c));
        let r = parse(&c, MINITEST_RECORDS);
        ruby_tree_is_checked(&r, "/p/test/mixed_test.rb");
        assert_eq!(location(&r, &["Outer::MixedTest", "test_pass"]), Some(("/p/test/mixed_test.rb".into(), Some(5))));
        // The failure sections that follow the records add nothing.
        assert_eq!(r.get(at(&r, &["Outer::MixedTest", "test_fail"]).unwrap()).unwrap().output.len(), 2);
    }

    #[test]
    fn minitest_verbose_output_alone_gives_the_same_tree() {
        let r = parse(&cfg("ruby", "ruby", &["-Itest", "test/mixed_test.rb", "-v"]), MINITEST_VERBOSE);
        ruby_tree_is_checked(&r, "test/mixed_test.rb");
        let prints = r.get(at(&r, &["Outer::MixedTest", "test_prints"]).unwrap()).unwrap();
        assert_eq!(prints.output, ["hello from test"]);
    }

    #[test]
    fn a_ruby_script_is_no_test_run() {
        let mut script = cfg("ruby", "ruby", &["bin/tool"]);
        script.is_test = false;
        assert!(!recognised(&script));
        assert_eq!(with_reporting(script.clone()).args, script.args);
    }

    #[test]
    fn reporter_records_never_reach_the_console_even_split_across_chunks() {
        let mut whole = RecordFilter::default();
        assert_eq!(whole.filter(MINITEST_RECORDS).matches(RECORD_MARK).count(), 0);
        for size in [1, 3, 7, 13, 64] {
            let mut f = RecordFilter::default();
            let mut out = String::new();
            let chars: Vec<char> = MINITEST_RECORDS.chars().collect();
            for chunk in chars.chunks(size) {
                out.push_str(&f.filter(&chunk.iter().collect::<String>()));
            }
            out.push_str(&f.flush());
            assert!(!out.contains("OPENIDEA") && !out.contains("\"t\":"), "{size}: {out}");
            assert!(out.contains("\n.\n") || out.contains(".\nF"), "the progress marks stay: {out}");
            assert!(out.contains("hello from test\n") && out.contains("5 runs, 3 assertions"), "{out}");
        }
        let mut f = RecordFilter::default();
        assert_eq!(f.filter("price @@ 3"), "price @@ 3");
        assert_eq!(f.filter("total @@OPEN"), "total ");
        assert_eq!(f.flush(), "@@OPEN");
        let plain = "report @@OPENIDEA@@not a record\n@@OPENIDEA@@{\"t\":\"other\"}\n";
        assert_eq!(f.filter(plain), plain);
        assert_eq!(f.filter("support@"), "support");
        assert_eq!(f.flush(), "@");
    }

    #[test]
    fn ruby_reporter_uses_stdout_even_when_stderr_interrupts_a_record() {
        let (feed, _rx) = Shared::new(&cfg("rspec", "rspec", &["spec"]));
        let mut shared = feed.lock().unwrap();
        shared.push("@@OPENIDEA@@{\"t\":\"result\",\"p\":[\"Book\",\"title\"],");
        shared.push_from(true, "warning\n@@OPENIDEA@@{\"t\":\"summary\",\"runs\":4}\n");
        shared.push("\"s\":\"failed\",\"m\":\"wrong title\"}\n");
        shared.finish(Some(1));
        assert_eq!(own(&shared.results, &["Book", "title"]), Some(Status::Failed));
        assert!(shared.results.summary.is_none());
    }

    #[test]
    fn minitest_runs_get_verbose_output_unless_they_chose() {
        let args = |c: RunConfig| with_reporting(c).args;
        assert_eq!(args(cfg("rake", "rake", &["test"])), ["test", "TESTOPTS=-v"]);
        assert_eq!(
            args(cfg("rake", "rake", &["test", "TESTOPTS=--name=A#test_x"])),
            ["test", "TESTOPTS=--name=A#test_x -v"]
        );
        assert_eq!(args(cfg("rake", "rake", &["test", "TESTOPTS=--verbose"])), ["test", "TESTOPTS=--verbose"]);
        assert_eq!(args(cfg("ruby", "ruby", &["-Itest", "t.rb"])), ["-Itest", "t.rb", "-v"]);
        assert_eq!(args(cfg("rspec", "rspec", &[])), Vec::<String>::new());
    }

    #[test]
    fn malformed_records_neither_overflow_nor_nest_without_end() {
        let big =
            format!("{{\"t\":\"summary\",\"runs\":1,\"failures\":{},\"errors\":1,\"skips\":{}}}", u32::MAX, u32::MAX);
        let (_, record) = ruby_record(&format!("{RECORD_MARK}{big}")).unwrap();
        match from_record(record).as_slice() {
            [Event::Summary { passed, failed, .. }] => assert_eq!((*passed, *failed), (0, u32::MAX)),
            other => panic!("{}", other.len()),
        }
        let deep = format!("{{\"t\":\"start\",\"p\":{:?}}}", vec!["g"; 10_000]);
        assert!(ruby_record(&format!("{RECORD_MARK}{deep}")).is_none());
    }

    #[test]
    fn rerun_failed_minitest_tests_by_name() {
        let r = parse(&cfg("rake", "rake", &["test"]), MINITEST_RECORDS);
        let rake = cfg("rake", "bundle", &["exec", "rake", "test", "TESTOPTS=-v --name=Old#test_y"]);
        let name = "--name=/^(Outer::MixedTest#test_fail|Outer::MixedTest#test_error)$/";
        // Rake's shell is cmd on Windows.
        let opts = if cfg!(windows) { format!("TESTOPTS=-v \"{name}\"") } else { format!("TESTOPTS=-v '{name}'") };
        assert_eq!(rerun_args(&rake, &r), ["exec", "rake", "test", opts.as_str()]);
        let runner = cfg("ruby", "ruby", &["-Ilib", "-Itest", "-e", "RUNNER", "test", "-v"]);
        assert_eq!(
            rerun_args(&runner, &r).last().unwrap(),
            "--name=/^(Outer::MixedTest#test_fail|Outer::MixedTest#test_error)$/"
        );
        let one = rerun_failed(&cfg("rake", "rake", &["test"]), &[vec!["A::BTest".into(), "test_x".into()]]).unwrap();
        assert_eq!(one.args, ["test", "TESTOPTS=--name=A::BTest#test_x"]);
        // A Minitest spec's group is the class name, spaces and quotes included; the shell Rake runs reads it whole.
        let spec = vec!["Customer's cart".to_owned(), "test_0001_totals".to_owned()];
        let kept = cfg("rake", "rake", &["test", "TESTOPTS=-v --seed='1 2' --name=Old#test_y"]);
        let args = rerun_failed(&kept, &[spec]).unwrap().args;
        if cfg!(unix) {
            assert_eq!(args, ["test", "TESTOPTS=-v '--seed=1 2' '--name=Customer'\\''s cart#test_0001_totals'"]);
        }
        assert_eq!(
            rake_words(&args[1]["TESTOPTS=".len()..]),
            ["-v", "--seed=1 2", "--name=Customer's cart#test_0001_totals"]
        );
    }

    const RSPEC_RECORDS: &str = r##"@@OPENIDEA@@{"t":"group","p":["Shelf::Book"],"f":"/p/spec/book_spec.rb","l":5}
@@OPENIDEA@@{"t":"start","p":["Shelf::Book","strips the title"],"f":"/p/spec/book_spec.rb","l":8}
.@@OPENIDEA@@{"t":"result","p":["Shelf::Book","strips the title"],"s":"passed","d":0.000391046,"m":"","f":"/p/spec/book_spec.rb","l":8}
@@OPENIDEA@@{"t":"group","p":["Shelf::Book","#classic?"],"f":"/p/spec/book_spec.rb","l":12}
@@OPENIDEA@@{"t":"start","p":["Shelf::Book","#classic?","is true after fifty years"],"f":"/p/spec/book_spec.rb","l":13}
.@@OPENIDEA@@{"t":"result","p":["Shelf::Book","#classic?","is true after fifty years"],"s":"passed","d":0.000228483,"m":"","f":"/p/spec/book_spec.rb","l":13}
@@OPENIDEA@@{"t":"group","p":["Shelf::Book","when OPENIDEA_FAIL is set"],"f":"/p/spec/book_spec.rb","l":22}
@@OPENIDEA@@{"t":"start","p":["Shelf::Book","when OPENIDEA_FAIL is set","fails on purpose"],"f":"/p/spec/book_spec.rb","l":23}
F@@OPENIDEA@@{"t":"result","p":["Shelf::Book","when OPENIDEA_FAIL is set","fails on purpose"],"s":"failed","d":0.004815414,"m":"expected: \"Dune\"\n     got: \"Dune by Frank Herbert (1965)\"\n\n(compared using ==)\n","f":"/p/spec/book_spec.rb","l":23,"af":"/p/spec/book_spec.rb","al":25}
*@@OPENIDEA@@{"t":"result","p":["Shelf::Book","later"],"s":"skipped","d":0.0001,"m":"Temporarily skipped with xit","f":"/p/spec/book_spec.rb","l":30}

Finished in 0.00801 seconds (files took 0.05938 seconds to load)
4 examples, 1 failure, 1 pending
@@OPENIDEA@@{"t":"summary","runs":4,"passed":2,"failures":1,"errors":0,"skips":1,"d":0.008007272}
"##;

    #[test]
    fn rspec_records_become_nested_groups_and_reruns_use_full_descriptions() {
        let c = cfg("rspec", "bundle", &["exec", "rspec"]);
        assert!(recognised(&c));
        assert_eq!(with_reporting(c.clone()).args, c.args, "RSpec runs keep their own format");
        let r = parse(&c, RSPEC_RECORDS);
        assert_eq!(own(&r, &["Shelf::Book", "strips the title"]), Some(Status::Passed));
        assert_eq!(own(&r, &["Shelf::Book", "#classic?", "is true after fifty years"]), Some(Status::Passed));
        let failed = ["Shelf::Book", "when OPENIDEA_FAIL is set", "fails on purpose"];
        assert_eq!(own(&r, &failed), Some(Status::Failed));
        assert_eq!(own(&r, &["Shelf::Book", "later"]), Some(Status::Skipped));
        assert_eq!(location(&r, &failed), Some(("/p/spec/book_spec.rb".into(), Some(25))));
        assert_eq!(location(&r, &["Shelf::Book", "#classic?"]), Some(("/p/spec/book_spec.rb".into(), Some(12))));
        assert_eq!(r.get(at(&r, &["Shelf::Book"]).unwrap()).unwrap().children.len(), 4);
        assert_eq!(r.summary.map(|s| (s.0, s.1, s.2)), Some((2, 1, 1)));

        assert_eq!(
            rspec_description(&failed.map(String::from)),
            "Shelf::Book when OPENIDEA_FAIL is set fails on purpose"
        );
        assert_eq!(rspec_description(&["A".into(), "#b".into(), ".c".into(), "::D".into(), "e".into()]), "A#b.c::D e");
        let narrowed = cfg("rspec", "rspec", &["--format", "d", "spec/book_spec.rb:13", "spec/models", "-e", "old"]);
        assert_eq!(
            rerun_args(&narrowed, &r),
            [
                "--format",
                "d",
                "spec/book_spec.rb",
                "spec/models",
                "-e",
                "Shelf::Book when OPENIDEA_FAIL is set fails on purpose"
            ]
        );
        let rake = cfg("rake", "rake", &["spec"]);
        let it = vec!["Shelf::Book".to_owned(), "it's done".to_owned()];
        assert_eq!(rerun_failed(&rake, &[it]).unwrap().args, ["spec", "SPEC_OPTS=-e 'Shelf::Book it'\\''s done'"]);
        assert_eq!(with_reporting(rake).args, ["spec"]);
    }

    #[test]
    fn the_output_of_parallel_go_tests_goes_to_the_test_named_last() {
        let c = cfg("go", "go", &["test", "-v", "./..."]);
        let r = parse(
            &c,
            "=== RUN   TestA\n=== PAUSE TestA\n=== RUN   TestB\n=== PAUSE TestB\n=== CONT  TestA\n    par_test.go:10: a starts\n=== CONT  TestB\n    par_test.go:18: b is fine\n=== NAME  TestA\n    par_test.go:12: a is wrong\n--- FAIL: TestA (0.20s)\n--- PASS: TestB (0.30s)\nFAIL\nFAIL\texample.com/par\t0.464s\n",
        );
        let output = |r: &Results, path: &[&str]| r.get(at(r, path).unwrap()).unwrap().output.clone();
        assert_eq!(
            output(&r, &["example.com/par", "TestA"]),
            ["    par_test.go:10: a starts", "    par_test.go:12: a is wrong"]
        );
        assert_eq!(output(&r, &["example.com/par", "TestB"]), ["    par_test.go:18: b is fine"]);
        for marker in ["=== ATTR  TestA/one owner me", "=== ARTIFACTS TestA/one /tmp/artifacts", "=== NAME  TestA/one"]
        {
            let r = parse(
                &c,
                &format!(
                    "=== RUN   TestA\n=== RUN   TestA/one\n=== RUN   TestA/two\n    a_test.go:16: two logs\n{marker}\n    a_test.go:12: one failed\n--- FAIL: TestA (0.00s)\n    --- FAIL: TestA/one (0.00s)\n    --- PASS: TestA/two (0.00s)\nFAIL\nFAIL\texample.com/par\t0.2s\n"
                ),
            );
            assert_eq!(output(&r, &["example.com/par", "TestA", "one"]), ["    a_test.go:12: one failed"], "{marker}");
            assert_eq!(output(&r, &["example.com/par", "TestA", "two"]), ["    a_test.go:16: two logs"], "{marker}");
        }
        for banner in ["=== ARTIFACTS ===", "=== NAME of the build ==="] {
            let r = parse(
                &c,
                &format!(
                    "=== RUN   TestA\n{banner}\n    dist/app.js\n--- PASS: TestA (0.00s)\nPASS\nok  \texample.com/par\t0.2s\n"
                ),
            );
            assert_eq!(output(&r, &["example.com/par", "TestA"]), ["    dist/app.js"], "{banner}");
        }
    }

    /// cargo-nextest 0.9.154, `--status-level all`, without the tests' output.
    const NEXTEST_OUTCOMES: &str = r#"        SKIP [         ] (─────) app tests::ignored
  TRY 1 FAIL [   0.019s] (─────) app tests::flaky
  TRY 1 FAIL [   0.029s] (─────) app tests::retry_fails
     SIGABRT [   0.030s] ( 1/13) app tests::aborts
     SIGKILL [   0.039s] ( 2/13) app tests::killed
  TRY 1 FAIL [   0.040s] (─────) app tests::flaky_strict
  TRY 1 KILL [   0.039s] (─────) app tests::retry_killed
        PASS [   0.040s] ( 3/13) app tests::passes
        FAIL [   0.048s] ( 4/13) app tests::fails
  TRY 2 PASS [   0.029s] ( 5/13) app tests::flaky
  TRY 2 FAIL [   0.023s] (─────) app tests::retry_fails
  TRY 2 PASS [   0.015s] ( 6/13) app tests::flaky_strict
           - test configured to fail if flaky
  TRY 2 KILL [   0.018s] (─────) app tests::retry_killed
  TRY 3 FAIL [   0.009s] ( 7/13) app tests::retry_fails
  TRY 3 KILL [   0.014s] ( 8/13) app tests::retry_killed
   LEAK-FAIL [   0.149s] ( 9/13) app tests::leak_fail
 FAIL + LEAK [   0.237s] (10/13) app tests::fails_leaking
        LEAK [   0.256s] (11/13) app tests::leaks
 TERMINATING [>  1.000s] (─────) app tests::times_out
 TERMINATING [>  1.000s] (─────) app tests::time_pass
TIMEOUT-PASS [   1.017s] (12/13) app tests::time_pass
     TIMEOUT [   1.016s] (13/13) app tests::times_out
────────────
"#;
    const NEXTEST_OUTCOMES_SUMMARY: &str = r#"     Summary [   1.021s] 13 tests run: 4 passed (1 flaky, 1 leaky), 8 failed (1 due to being leaky), 1 timed out, 1 skipped
 SLOW+TMPASS [   1.017s] (12/13) app tests::time_pass
   FLAKY 2/3 [   0.029s] ( 5/13) app tests::flaky
 FLKY-FL 2/3 [   0.015s] ( 6/13) app tests::flaky_strict
"#;

    fn nextest_tests(text: &str) -> (Results, Vec<(String, Option<Status>)>) {
        let r = parse(&cfg("cargo", "cargo", &["nextest", "run"]), text);
        let own = at(&r, &["app", "tests"]).map(|i| r.get(i).unwrap().children.clone()).unwrap_or_default();
        let mut own: Vec<_> = own.iter().map(|&c| r.get(c).unwrap()).map(|n| (n.name.clone(), n.own)).collect();
        own.sort_by(|a, b| a.0.cmp(&b.0));
        (r, own)
    }

    #[test]
    fn every_nextest_status_tells_whether_the_test_passed() {
        let passed = ["flaky", "leaks", "passes", "time_pass"];
        for text in [NEXTEST_OUTCOMES.to_owned(), format!("{NEXTEST_OUTCOMES}{NEXTEST_OUTCOMES_SUMMARY}")] {
            let (r, own) = nextest_tests(&text);
            assert_eq!(own.len(), 14);
            for (name, status) in own {
                let expected = match &*name {
                    "ignored" => Status::Skipped,
                    name if passed.contains(&name) => Status::Passed,
                    _ => Status::Failed,
                };
                assert_eq!(status, Some(expected), "{name}");
            }
            let c = r.counts();
            assert_eq!((c.passed, c.failed, c.skipped), (4, 9, 1));
        }
        for status in ["XFAIL", "ABORT", "ABORT SIG 64"] {
            let (_, own) = nextest_tests(&format!("{status:>12} [   0.010s] (1/1) app tests::a"));
            assert_eq!(own, [("a".to_owned(), Some(Status::Failed))], "{status}");
        }
    }

    #[test]
    fn a_nextest_attempt_without_a_counter_waits_for_the_last_one() {
        let attempts = r#"  TRY 1 FAIL [   0.012s] app tests::flaky
  TRY 1 FAIL [   0.012s] app tests::fails
  TRY 2 START [         ] app tests::flaky
  TRY 2 PASS [   0.010s] app tests::flaky
  TRY 2 SIG 64 [   0.011s] app tests::fails
"#;
        let flaky = ("flaky".to_owned(), Some(Status::Passed));
        assert_eq!(nextest_tests(attempts).1, std::slice::from_ref(&flaky));
        let summary = "     Summary [   0.060s] 2 tests run: 1 passed (1 flaky), 1 failed, 10 skipped\n   FLAKY 2/2 [   0.010s] app tests::flaky\n  TRY 2 SIG 64 [   0.011s] app tests::fails";
        let failed = ("fails".to_owned(), Some(Status::Failed));
        assert_eq!(nextest_tests(&format!("{attempts}{summary}")).1, [failed, flaky]);
        let stress = "        PASS [   0.015s] [ 1/10] (1/1) app tests::a\n        FAIL [   0.015s] [10/10] (1/1) app tests::a\n        PASS [   0.015s] [3] (1/1) app tests::b";
        let expected = [("a".to_owned(), Some(Status::Failed)), ("b".to_owned(), Some(Status::Passed))];
        assert_eq!(nextest_tests(stress).1, expected);
        let (r, own) =
            nextest_tests("     Summary [   0.022s] 3/13 tests run: 1 passed, 1 failed, 1 exec failed, 2 skipped");
        assert!(own.is_empty());
        assert_eq!((r.counts().passed, r.counts().failed, r.total_ms()), (1, 2, Some(22.)));
        let notices = "  SETUP PASS [   0.015s] (1/1) db: ./start-db\n        SLOW [> 60.000s] (───) app tests::a\n  TRY 2 SLOW [> 60.000s] (───) app tests::a";
        assert!(nextest_tests(notices).0.nodes.is_empty());
    }

    /// `ruby spec_test.rb -v --seed 1` (Minitest 5.25.5), trimmed: a run without the IDE's reporter.
    const MINITEST_SPECS: &str = r#"Run options: -v --seed 1

# Running:

Thing#test_0003_raises on: x = 0.00 s = E
Thing#test_0004_is skipped = 0.00 s = S
Thing#test_0005_prints first = hello = there
0.00 s = .
Thing#test_0010_calls #test_x = 0.00 s = .
Thing#test_0002_fails [a] = b = 0.00 s = F
Thing#test_0001_does a thing = 0.00 s = .
Thing#test_0008_a = b = 0.00 s = .
Thing#test_0011_спека ok = 0.00 s = .
Thing#test_0006_logs a call = 
calling Foo#test_connection with x = 5
Foo#test_a b = 1
0.00 s = .
Thing::#test_connection#test_0001_opens it = 0.00 s = .
Thing::#save#test_0001_keeps the order = 0.00 s = .
Thing::#save#test_0002_fails = 0.00 s = F
PlainTest#test_two words = 0.00 s = .
PlainTest#test_: Stack should be empty.  = 0.00 s = .
PlainTest#test_plain = 0.00 s = .

Finished in 0.000843s, 21352.3128 runs/s, 3558.7188 assertions/s.

  1) Error:
Thing#test_0003_raises on: x:
RuntimeError: boom
    spec_test.rb:5:in `block (2 levels) in <main>'

  2) Skipped:
Thing#test_0004_is skipped [spec_test.rb:6]:
later

  3) Failure:
Thing#test_0002_fails [a] = b [spec_test.rb:4]:
Expected: 2
  Actual: 1

  4) Failure:
Thing::#save#test_0002_fails [spec_test.rb:16]:
msg

15 runs, 3 assertions, 2 failures, 1 errors, 1 skips"#;
    /// `ruby print_test.rb -v --seed 1` (Minitest 5.25.4; 5.11.3 prints the same).
    const MINITEST_PRINTS: &str = r#"Spec#test_0001_prints a = b = abc0.00 s = .
Spec#test_0002_prints a word = abc0.00 s = .
PrintTest#test_a_plain = 0.00 s = .
PrintTest#test_b_print = abc0.00 s = .
PrintTest#test_d_lines = one
two0.00 s = .
PrintTest#test_e_fail = bad 0.00 s = F
PrintTest#test_f_error = x = 0.00 s = E
PrintTest#test_g_skip = s0.00 s = S
PrintTest#test_i_version = v1.0.00 s = .
PrintTest#test_k_puts_nl = a

0.00 s = .

Finished in 0.000677s, 20679.4672 runs/s, 17725.2576 assertions/s.

  1) Failure:
PrintTest#test_e_fail [print_test.rb:8]:
Expected: 1
  Actual: 2"#;

    /// Every test of a Minitest run: its class, name, status and output.
    fn minitest_tests(text: &str) -> Vec<(String, String, Status, Vec<String>)> {
        let r = parse(&cfg("ruby", "ruby", &["a_test.rb", "-v"]), text);
        let leaves = r.nodes.iter().filter(|n| n.path.len() == 2);
        leaves.map(|n| (n.path[0].clone(), n.name.clone(), n.own.unwrap(), n.output.clone())).collect()
    }

    #[test]
    fn minitest_names_keep_their_spaces_and_punctuation() {
        use Status::*;
        let found: Vec<_> = minitest_tests(MINITEST_SPECS).into_iter().map(|t| (t.0, t.1, t.2)).collect();
        let expected = [
            ("Thing", "test_0003_raises on: x", Failed),
            ("Thing", "test_0004_is skipped", Skipped),
            ("Thing", "test_0005_prints first", Passed),
            ("Thing", "test_0010_calls #test_x", Passed),
            ("Thing", "test_0002_fails [a] = b", Failed),
            ("Thing", "test_0001_does a thing", Passed),
            ("Thing", "test_0008_a = b", Passed),
            ("Thing", "test_0011_спека ok", Passed),
            ("Thing", "test_0006_logs a call", Passed),
            ("Thing::#test_connection", "test_0001_opens it", Passed),
            ("Thing::#save", "test_0001_keeps the order", Passed),
            ("Thing::#save", "test_0002_fails", Failed),
            ("PlainTest", "test_two words", Passed),
            ("PlainTest", "test_: Stack should be empty. ", Passed),
            ("PlainTest", "test_plain", Passed),
        ];
        assert_eq!(found, expected.map(|(class, name, status)| (class.to_owned(), name.to_owned(), status)));
        let r = parse(&cfg("ruby", "ruby", &["spec_test.rb", "-v"]), MINITEST_SPECS);
        let output = |path: &[&str]| r.get(at(&r, path).unwrap()).unwrap().output.clone();
        // What a test prints stays with it, even when it looks like a test.
        assert_eq!(output(&["Thing", "test_0005_prints first"]), ["hello = there"]);
        let logs = ["calling Foo#test_connection with x = 5", "Foo#test_a b = 1"];
        assert_eq!(output(&["Thing", "test_0006_logs a call"]), logs);
        assert!(output(&["Thing", "test_0002_fails [a] = b"]).contains(&"  Actual: 1".to_owned()));
        let line = |path: &[&str]| location(&r, path).and_then(|l| l.1);
        assert_eq!(line(&["Thing", "test_0002_fails [a] = b"]), Some(4));
        assert_eq!(line(&["Thing", "test_0003_raises on: x"]), Some(5));
        assert_eq!(line(&["Thing::#save", "test_0002_fails"]), Some(16));
    }

    #[test]
    fn a_minitest_failure_section_goes_to_the_test_its_header_starts_with() {
        let failed = |result: &str, header: &str| {
            minitest_tests(&format!("{result}\n\nFinished in 0.1s\n\n  1) Failure:\n{header}\nmsg")).remove(0)
        };
        let test = |name: &str, output: &[&str]| {
            (
                "T".to_owned(),
                name.to_owned(),
                Status::Failed,
                output.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>(),
            )
        };
        let header = "T#test_x [test/cases [old]/a_test.rb:5]:";
        assert_eq!(failed("T#test_x = 0.00 s = F", header), test("test_x", &[header, "msg"]));
        // An error has no place in its header.
        let header = "T#test_0001_parses [10:30]:";
        assert_eq!(
            failed("T#test_0001_parses [10:30] = 0.00 s = E", header),
            test("test_0001_parses [10:30]", &[header, "msg"])
        );
        let header = "T#test_0008_a = b [a_test.rb:4]:";
        assert_eq!(
            failed("T#test_0008_a = b = out\n0.00 s = F", header),
            test("test_0008_a", &["b = out", header, "msg"])
        );
        // A failure without a backtrace.
        let header = "T#test_x [unknown:-1]:";
        assert_eq!(failed("T#test_x = 0.00 s = F", header), test("test_x", &[header, "msg"]));
        for line in ["total = 0.10 s = .", "a # b = 0.10 s = .", "#test_x = 0.10 s = ."] {
            assert!(minitest_tests(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn a_minitest_result_is_read_after_output_without_a_newline() {
        use Status::*;
        let run = |text: &str| -> Vec<(String, Status, Vec<String>)> {
            minitest_tests(text).into_iter().map(|t| (t.1, t.2, t.3)).collect()
        };
        let tests = |expected: &[(&str, Status, &[&str])]| -> Vec<(String, Status, Vec<String>)> {
            let owned = |lines: &[&str]| lines.iter().map(|l| (*l).to_owned()).collect();
            expected.iter().map(|(name, status, output)| ((*name).to_owned(), *status, owned(output))).collect()
        };
        let expected = tests(&[
            ("test_0001_prints a", Passed, &["b = abc"]),
            ("test_0002_prints a word", Passed, &["abc"]),
            ("test_a_plain", Passed, &[]),
            ("test_b_print", Passed, &["abc"]),
            ("test_d_lines", Passed, &["one", "two"]),
            (
                "test_e_fail",
                Failed,
                &["bad ", "PrintTest#test_e_fail [print_test.rb:8]:", "Expected: 1", "  Actual: 2"],
            ),
            ("test_f_error", Failed, &["x = "]),
            ("test_g_skip", Skipped, &["s"]),
            ("test_i_version", Passed, &["v1."]),
            ("test_k_puts_nl", Passed, &["a", ""]),
        ]);
        assert_eq!(run(MINITEST_PRINTS), expected);
        let ends_early = tests(&[("test_a", Passed, &["calling Bar#test_0001_x = 5"])]);
        assert_eq!(run("A#test_a = calling Bar#test_0001_x = 5\n0.00 s = ."), ends_early);
        // The last result counts when the test prints a line that ends like one.
        let last = tests(&[("test_a", Failed, &["took ", "more"]), ("test_b", Passed, &[])]);
        assert_eq!(run("A#test_a = took 0.10 s = .\nmore\n0.00 s = F\nA#test_b = 0.00 s = ."), last);
        let config = cfg("ruby", "ruby", &["a_test.rb", "-v"]);
        let ms = |text: &str| parse(&config, text).nodes[0].ms.or(parse(&config, text).nodes[1].ms);
        assert_eq!((ms("A#test_a = v1.0.25 s = ."), ms("A#test_a = ...12.34 s = .")), (Some(250.), Some(12340.)));
    }
}
