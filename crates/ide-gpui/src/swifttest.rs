//! `swift test` output: XCTest's per-test lines and Swift Testing's JSON event stream, as the web version reads
//! them (`features/run/testing/swift.ts`), and the filters that rerun failed tests (`testing/rerun.ts`).

use crate::links::FileTarget;
use crate::testtree::{Event, LineParser, Status};
use ide_run::RunConfig;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// macOS: `-[TallyTests.TallyXCTests testAdds]`; swift-corelibs-xctest (Linux, Windows): `TallyXCTests.testAdds`.
const XC_NAME: &str = r"(?:-\[(\w+)\.(\w+) (\w+)\]|(\w+)\.(\w+))";
static XC_CASE: LazyLock<Regex> = LazyLock::new(|| {
    // Text the code under test printed without a newline can stand before it.
    Regex::new(&format!(
        r"Test Case '{XC_NAME}' (?:started(?:\.| at \S+ \S+)|(passed|failed|skipped) \((\d+(?:\.\d+)?) seconds\)\.?)$"
    ))
    .unwrap()
});
static XC_ERROR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^(.+\.swift):(\d+): (?:error|warning): {XC_NAME} : (.*)$")).unwrap());
static XC_SKIP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^(.+\.swift):(\d+): {XC_NAME} : (Test skipped.*)$")).unwrap());
static XC_TOTAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*Executed (\d+) tests?, with (?:(\d+) tests? skipped and )?(\d+) failures?.*? in ([\d.]+) ")
        .unwrap()
});
const RECORD: &str = "{\"kind\":";

/// Swift Testing's event stream records in a line of `swift test` output, and the rest of the line: the
/// stream is written to the same stdout as the readable output, so a record and a line of text may share a line.
pub fn split_records(line: &str) -> (Vec<Value>, String) {
    let (mut records, mut text, mut rest) = (Vec::new(), String::new(), line);
    while let Some(at) = rest.find(RECORD) {
        let mut stream = serde_json::Deserializer::from_str(&rest[at..]).into_iter::<Value>();
        match stream.next() {
            Some(Ok(v)) if is_stream_record(&v) => {
                text.push_str(&rest[..at]);
                records.push(v);
                rest = &rest[at + stream.byte_offset()..];
            }
            _ => {
                text.push_str(&rest[..at + RECORD.len()]);
                rest = &rest[at + RECORD.len()..];
            }
        }
    }
    text.push_str(rest);
    (records, text)
}

/// A record of the event stream this module asks for (`--experimental-event-stream-version 0`): a `test` or an
/// `event`, with its payload and version.
fn is_stream_record(v: &Value) -> bool {
    matches!(v["kind"].as_str(), Some("test" | "event")) && v.get("payload").is_some() && v["version"] == 0
}

/// The longest unfinished record a consumer keeps; a longer one is dropped up to the end of its line.
pub const MAX_RECORD: usize = 1 << 20;

/// Where in `text` a record may begin: its first record, else an unfinished `{"kind":` at its end.
fn record_start(text: &str) -> Option<usize> {
    text.find(RECORD)
        .or_else(|| (1..RECORD.len()).rev().find(|&k| text.ends_with(&RECORD[..k])).map(|k| text.len() - k))
}

/// Keeps the event stream out of the console. Text that cannot be part of a record passes at once, with its own
/// line ends (a terminator's `\r` included); a line keeps only its text once it ends.
#[derive(Default)]
pub struct ConsoleFilter {
    pending: String,
    /// Part of the current line has been shown.
    shown: bool,
    /// An oversized record is dropped until its line ends.
    dropping: bool,
}

impl ConsoleFilter {
    pub fn filter(&mut self, text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while !rest.is_empty() {
            let line_end = rest.find('\n').map(|i| i + 1);
            if self.dropping {
                let Some(end) = line_end else { break };
                self.dropping = false;
                if std::mem::take(&mut self.shown) {
                    out.push('\n');
                }
                rest = &rest[end..];
                continue;
            }
            let Some(end) = line_end else {
                self.pending.push_str(rest);
                break;
            };
            self.pending.push_str(&rest[..end]);
            rest = &rest[end..];
            let line = std::mem::take(&mut self.pending);
            let body = line.trim_end_matches(['\n', '\r']);
            let (records, text) = split_records(body);
            // A record's own line break leaves an empty line behind; a line that was only records goes.
            if std::mem::take(&mut self.shown) || records.is_empty() || !text.trim().is_empty() {
                out.push_str(&text);
                out.push_str(&line[body.len()..]);
            }
        }
        if !self.dropping {
            let hold = record_start(&self.pending).unwrap_or(self.pending.len());
            if hold > 0 {
                out.extend(self.pending.drain(..hold));
                self.shown = true;
            }
            if self.pending.len() > MAX_RECORD {
                self.pending = String::new();
                self.dropping = true;
            }
        }
        out
    }

    pub fn flush(&mut self) -> String {
        let rest = std::mem::take(&mut self.pending);
        self.shown = false;
        if std::mem::take(&mut self.dropping) { String::new() } else { split_records(&rest).1 }
    }
}

/// `TallyTests.TallySuite/addsPrices()/TallySwiftTests.swift:5:6` → `[TallyTests, TallySuite, addsPrices()]`: the
/// module, the enclosing types and the function, without the source location.
pub fn test_path(id: &str) -> Vec<String> {
    let mut parts: Vec<&str> = id.split('/').collect();
    if parts.len() > 1
        && parts
            .last()
            .is_some_and(|l| l.rsplitn(3, ':').count() == 3 && l.rsplit(':').take(2).all(|n| n.parse::<u32>().is_ok()))
    {
        parts.pop();
    }
    let mut out = Vec::new();
    match parts[0].split_once('.') {
        Some((module, rest)) => out.extend([module.to_owned(), rest.to_owned()]),
        None => out.push(parts[0].to_owned()),
    }
    out.extend(parts[1..].iter().map(|p| (*p).to_owned()));
    out
}

/// The longest test ID, and the most `/` parts one has, that become tree rows: a longer one is malformed.
const MAX_ID: usize = 4096;
const MAX_ID_PARTS: usize = 64;

fn valid_id(id: &str) -> bool {
    id.len() <= MAX_ID && id.split('/').count() <= MAX_ID_PARTS
}

fn location(v: &Value) -> Option<FileTarget> {
    let file = v.get("_filePath").or_else(|| v.get("filePath"))?.as_str()?;
    Some(FileTarget {
        path: file.to_owned(),
        line: v.get("line").and_then(Value::as_u64).map(|l| l as u32),
        col: v.get("column").and_then(Value::as_u64).map(|c| c as u32),
        by_name: false,
    })
}

/// `swift test`: XCTest's per-test lines and Swift Testing's JSON event stream ([`with_event_stream`]).
/// Swift Testing results are rooted at the test module (`TallyTests > TallySuite > addsPrices()`).
#[derive(Default)]
pub struct TestParser {
    suites: HashSet<String>,
    locations: HashMap<String, FileTarget>,
    started: HashMap<String, f64>,
    failed: HashSet<String>,
    xc: (u32, u32, u32, f64),
    st: Option<(u32, u32, u32, f64)>,
    st_counts: (u32, u32, u32),
    /// The package folder: XCTest on Linux names no module, so a class's module is read from its test target.
    package: Option<PathBuf>,
    modules: Option<HashMap<String, String>>,
    /// The XCTest test between its `started` line and its result.
    running: Option<String>,
}

/// The path of an XCTest failure, without text the code under test printed before it on the line.
fn after_output(path: &str) -> &str {
    static DRIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[A-Za-z]:$").unwrap());
    path.find('/').filter(|&at| !DRIVE.is_match(&path[..at])).map_or(path, |at| &path[at..])
}

static XC_CLASS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bclass\s+(\w+)\s*:[^{]*\bXCTestCase\b").unwrap());

/// The `XCTestCase` subclasses of a package's test targets (`Tests/<module>/…`), by name; a name that two targets
/// declare maps to "" (the output names no module, so the class cannot be told apart).
pub fn xctest_modules(package: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(targets) = std::fs::read_dir(package.join("Tests")) else { return out };
    for target in targets.flatten().filter(|t| t.file_type().is_ok_and(|kind| kind.is_dir())) {
        let module = target.file_name().to_string_lossy().into_owned();
        let mut dirs = vec![target.path()];
        let mut files = 0;
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_symlink() {
                    continue;
                } else if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "swift") && files < 2000 {
                    files += 1;
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    for m in XC_CLASS.captures_iter(&text) {
                        let known = out.entry(m[1].to_owned()).or_insert_with(|| module.clone());
                        if *known != module {
                            known.clear();
                        }
                    }
                }
            }
        }
    }
    out
}

impl TestParser {
    /// A parser for a `swift test` run in `package` (the run's folder), when known.
    pub fn new(package: Option<PathBuf>) -> Self {
        Self { package, ..Self::default() }
    }

    /// `[Class, method]` of corelibs XCTest, rooted at the class's module when its test target is found.
    fn with_module(&mut self, mut path: Vec<String>) -> Vec<String> {
        let package = self.package.clone();
        let modules = self.modules.get_or_insert_with(|| package.as_deref().map(xctest_modules).unwrap_or_default());
        if let Some(module) = modules.get(&path[0]).filter(|m| !m.is_empty()) {
            path.insert(0, module.clone());
        }
        path
    }

    fn summary(&self) -> Event {
        let st = self.st.unwrap_or_default();
        Event::Summary {
            passed: self.xc.0.saturating_add(st.0),
            failed: self.xc.1.saturating_add(st.1),
            skipped: self.xc.2.saturating_add(st.2),
            ms: Some((self.xc.3 + st.3) * 1000.),
        }
    }

    fn record(&mut self, r: &Value) -> Vec<Event> {
        let p = &r["payload"];
        let kind = p["kind"].as_str().unwrap_or_default();
        if r["kind"] == "test" {
            let Some(id) = p["id"].as_str().filter(|id| valid_id(id)) else { return Vec::new() };
            if kind == "suite" {
                self.suites.insert(id.to_owned());
            }
            if let Some(l) = location(&p["sourceLocation"]) {
                self.locations.insert(id.to_owned(), l);
            }
            return Vec::new();
        }
        if kind == "runEnded" {
            let (passed, failed, skipped) = self.st_counts;
            let text = p["messages"][0]["text"].as_str().unwrap_or_default();
            let secs = text.rsplit("after ").next().and_then(|t| t.split(' ').next()).and_then(|s| s.parse().ok());
            self.st = Some((passed, failed, skipped, secs.unwrap_or(0.)));
            return vec![self.summary()];
        }
        // Suites finish through their tests; their own events only repeat them.
        let Some(id) = p["testID"].as_str().filter(|id| !self.suites.contains(*id) && valid_id(id)) else {
            return Vec::new();
        };
        let path = test_path(id);
        let mut out: Vec<Event> = Vec::new();
        let at = self.locations.get(id).cloned();
        match kind {
            "testStarted" => {
                if let Some(t) = p["instant"]["absolute"].as_f64() {
                    self.started.insert(id.to_owned(), t);
                }
                // The declaration's place comes with the result: a failure's own line goes first.
                out.push(Event::Result { path, status: Status::Running, ms: None });
            }
            "testSkipped" => {
                self.st_counts.2 += 1;
                out.extend(at.map(|target| Event::Location { path: path.clone(), target }));
                out.push(Event::Result { path, status: Status::Skipped, ms: None });
            }
            "issueRecorded" if p["issue"]["isKnown"] != true => {
                // A warning (`Issue.record(_:severity: .warning)`) is reported, but the test still passes.
                let issue = &p["issue"];
                if issue["severity"] != "warning" && issue["isFailure"] != false {
                    self.failed.insert(id.to_owned());
                    // The failing line, ahead of the test's own declaration.
                    if let Some(target) = location(&issue["sourceLocation"]) {
                        out.push(Event::Location { path: path.clone(), target });
                    }
                }
                for m in p["messages"].as_array().into_iter().flatten() {
                    if let Some(text) = m["text"].as_str() {
                        out.push(Event::Output { path: path.clone(), line: text.to_owned() });
                    }
                }
            }
            "testEnded" => {
                let from = self.started.get(id);
                let ms = from.zip(p["instant"]["absolute"].as_f64()).map(|(a, b)| ((b - a) * 1000.).max(0.));
                let failed = self.failed.contains(id);
                out.extend(at.map(|target| Event::Location { path: path.clone(), target }));
                if failed {
                    self.st_counts.1 += 1;
                } else {
                    self.st_counts.0 += 1;
                }
                out.push(Event::Result { path, status: if failed { Status::Failed } else { Status::Passed }, ms });
            }
            _ => {}
        }
        out
    }

    fn xc_path(&mut self, m: &regex::Captures, at: usize) -> Vec<String> {
        if let Some(module) = m.get(at) {
            vec![module.as_str().to_owned(), m[at + 1].to_owned(), m[at + 2].to_owned()]
        } else {
            self.with_module(vec![m[at + 3].to_owned(), m[at + 4].to_owned()])
        }
    }

    fn xctest(&mut self, line: &str) -> Vec<Event> {
        if let Some(m) = XC_ERROR.captures(line).or_else(|| XC_SKIP.captures(line)) {
            let path = self.xc_path(&m, 3);
            let target =
                FileTarget { path: after_output(&m[1]).to_owned(), line: m[2].parse().ok(), col: None, by_name: false };
            return vec![Event::Location { path: path.clone(), target }, Event::Output { path, line: m[8].to_owned() }];
        }
        if let Some(m) = XC_CASE.captures(line) {
            let name = (1..=5).filter_map(|i| m.get(i)).map(|n| n.as_str()).collect::<Vec<_>>().join(".");
            let status = match m.get(6).map(|s| s.as_str()) {
                None => Status::Running,
                Some("passed") => Status::Passed,
                Some("failed") => Status::Failed,
                Some(_) => Status::Skipped,
            };
            // XCTest runs one test at a time: after other text, only its result or, between tests, a start is not a
            // quote.
            let expected = if status == Status::Running { None } else { Some(&name) };
            if !line.starts_with("Test Case") && self.running.as_ref() != expected {
                return Vec::new();
            }
            self.running = (status == Status::Running).then_some(name);
            let ms = m.get(7).and_then(|d| d.as_str().parse::<f64>().ok()).map(|s| s * 1000.);
            let path = self.xc_path(&m, 1);
            return vec![Event::Result { path, status, ms }];
        }
        if let Some(m) = XC_TOTAL.captures(line) {
            // The last `Executed` line is the run's (`All tests`); the ones before it are its suites'.
            let n = |i: usize| m.get(i).and_then(|v| v.as_str().parse::<u32>().ok()).unwrap_or(0);
            let (total, skipped, failed) = (n(1), n(2), n(3));
            self.xc =
                (total.saturating_sub(skipped.saturating_add(failed)), failed, skipped, m[4].parse().unwrap_or(0.));
            return vec![self.summary()];
        }
        Vec::new()
    }
}

impl LineParser for TestParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        let (records, text) = split_records(line);
        let mut out: Vec<Event> = records.iter().flat_map(|r| self.record(r)).collect();
        out.extend(self.xctest(text.trim_end()));
        out
    }
}

/// Whether `config` runs `swift test`.
pub fn is_test_run(config: &RunConfig) -> bool {
    let name = config.command.rsplit(['/', '\\']).next().unwrap_or(&config.command);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    (name == "swift" && config.args.first().is_some_and(|a| a == "test")) || name == "swift-test"
}

/// `swift test` with Swift Testing's event stream on stdout. Windows attaches a file at process
/// startup instead. Swift 6.0's SwiftPM knows only the `--experimental-` spelling, which later
/// toolchains still accept next to `--event-stream-output-path`.
pub fn with_event_stream(config: RunConfig) -> RunConfig {
    if cfg!(windows) || !is_test_run(&config) {
        return config;
    }
    with_event_stream_for(config, stream_supported())
}

/// Swift Testing's event stream needs a 6.0 toolchain; `swift --version` is asked once, and a toolchain that
/// does not answer gets no stream.
pub(crate) fn stream_supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let path = ide_core::tool_path::search_path();
        let swift = ide_core::process::find_executable("swift", &path).unwrap_or_else(|| PathBuf::from("swift"));
        let out = ide_core::process::prepare(std::process::Command::new(swift).arg("--version")).output();
        out.is_ok_and(|o| swift_major(&String::from_utf8_lossy(&o.stdout)).is_some_and(|m| m >= 6))
    })
}

/// The major version of `swift --version` (`Apple Swift version 6.0.3 (swiftlang-…)`).
fn swift_major(text: &str) -> Option<u32> {
    let rest = text.split_once("Swift version ")?.1;
    rest.split('.').next()?.parse().ok()
}

fn needs_event_stream(config: &RunConfig) -> bool {
    is_test_run(config)
        && !config.args.iter().take_while(|a| *a != "--").any(|a| {
            matches!(
                a.split('=').next().unwrap_or_default(),
                "--event-stream-output-path" | "--experimental-event-stream-output" | "list" | "--list-tests"
            )
        })
}

fn add_event_stream(config: &mut RunConfig, path: &str) {
    let at = config.args.iter().position(|a| a == "--").unwrap_or(config.args.len());
    let added = ["--experimental-event-stream-output", path, "--experimental-event-stream-version", "0"];
    config.args.splice(at..at, added.map(str::to_owned));
}

fn with_event_stream_for(mut config: RunConfig, supported: bool) -> RunConfig {
    if !cfg!(windows) && supported && needs_event_stream(&config) {
        add_event_stream(&mut config, "/dev/stdout");
    }
    config
}

/// Windows has no /dev/stdout. Own a fresh stream for the lifetime of one local run, including
/// startup failures. The launch copy gets the filename so the saved configuration and reruns do not.
#[cfg(any(windows, test))]
pub(crate) struct EventFile {
    dir: tempfile::TempDir,
    offset: u64,
    pending: Vec<u8>,
    dropping: bool,
}

#[cfg(any(windows, test))]
impl EventFile {
    pub(crate) fn prepare(config: &mut RunConfig, supported: impl FnOnce() -> bool) -> std::io::Result<Option<Self>> {
        if config.extras.target.is_some() || !needs_event_stream(config) || !supported() {
            return Ok(None);
        }
        let dir = tempfile::Builder::new().prefix("openidea-swift-").tempdir()?;
        add_event_stream(config, &dir.path().join("events.jsonl").to_string_lossy());
        Ok(Some(Self { dir, offset: 0, pending: Vec::new(), dropping: false }))
    }

    /// Read only bytes written since the previous output callback. A writer may split a record at
    /// any byte. Bound partial records and skip an oversized one up to its delimiter.
    pub(crate) fn drain(&mut self, mut feed: impl FnMut(&str)) -> std::io::Result<()> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(self.dir.path().join("events.jsonl"))?;
        let len = file.metadata()?.len();
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = file.take(len.saturating_sub(self.offset));
        let mut buf = [0; 8192];
        loop {
            let len = reader.read(&mut buf)?;
            if len == 0 {
                return Ok(());
            }
            self.offset += len as u64;
            for part in buf[..len].split_inclusive(|&b| b == b'\n') {
                if !self.dropping {
                    if self.pending.len() + part.len() > MAX_RECORD {
                        self.dropping = true;
                    } else {
                        self.pending.extend_from_slice(part);
                    }
                }
                if part.ends_with(b"\n") {
                    if !self.dropping
                        && let Ok(line) = std::str::from_utf8(&self.pending)
                    {
                        feed(line.trim_end_matches(['\r', '\n']));
                    }
                    self.pending.clear();
                    self.dropping = false;
                }
            }
        }
    }
}

/// The event stream options [`with_event_stream`] added, which a rerun adds again.
fn without_event_stream(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = 0;
    for a in args {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if matches!(a.as_str(), "--experimental-event-stream-output" | "--experimental-event-stream-version") {
            skip = 1;
            continue;
        }
        out.push(a.clone());
    }
    out
}

/// `swift test` arguments that run only `failed` tests: a `--filter` per test, a regular expression over
/// `Module.Type/test(label:)` (XCTest on Linux names no module), so the path's parts may be joined by either
/// separator. A Swift Testing function keeps its argument labels, which tell its overloads apart.
pub fn rerun_args(args: &[String], failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let mut filters: Vec<String> = Vec::new();
    for p in failed {
        let parts: Vec<String> = p.iter().map(|n| regex::escape(n)).collect();
        let end = if p.last().is_some_and(|n| n.ends_with(')')) { "(?:/|$)" } else { r"\b" };
        let f = format!(r"\b{}{end}", parts.join("[./]"));
        if !filters.contains(&f) {
            filters.push(f);
        }
    }
    if filters.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let mut skip = false;
    for a in without_event_stream(args) {
        if skip {
            skip = false;
            continue;
        }
        if a == "--filter" {
            skip = true;
            continue;
        }
        if a.starts_with("--filter=") {
            continue;
        }
        out.push(a);
    }
    let at = out.iter().position(|a| a == "--").unwrap_or(out.len());
    out.splice(at..at, filters.into_iter().flat_map(|f| ["--filter".to_owned(), f]));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testtree::Results;

    const LINUX: &str = include_str!("../tests/fixtures/swift-test-linux.txt");
    /// The web version's recording of the same run on macOS.
    const MACOS: &str = include_str!("../data/swift-test.txt");

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app")
    }

    fn events(text: &str, package: Option<PathBuf>) -> Vec<Event> {
        let mut parser = TestParser::new(package);
        let mut out: Vec<Event> = text.lines().flat_map(|l| parser.feed(l)).collect();
        out.extend(parser.end());
        out
    }

    fn results(events: Vec<Event>) -> Results {
        let mut r = Results::default();
        r.apply(events);
        r
    }

    fn path(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn xctest_and_swift_testing_results_share_the_test_module_on_linux_and_macos() {
        for (text, package) in [(LINUX, Some(fixture())), (MACOS, None)] {
            let r = results(events(text, package));
            let state = |p: &[&str]| r.state_of(&path(p));
            assert_eq!(state(&["TallyTests", "TallyXCTests", "testTotalAddsPrices"]), Some(Status::Passed));
            assert_eq!(state(&["TallyTests", "TallyXCTests", "testDeliberatelyFails"]), Some(Status::Failed));
            assert_eq!(state(&["TallyTests", "TallySuite", "addsPrices()"]), Some(Status::Passed));
            assert_eq!(state(&["TallyTests", "TallySuite", "singlePrice()"]), Some(Status::Passed));
            assert_eq!(state(&["TallyTests", "TallySuite", "deliberatelyFails()"]), Some(Status::Failed));
            assert_eq!(state(&["TallyTests", "freeFunctionTest()"]), Some(Status::Passed));
            assert_eq!(r.failed_paths().len(), 2, "{:?}", r.failed_paths());
        }
        // Without the package folder, XCTest on Linux has no module to root at.
        let r = results(events(LINUX, None));
        assert_eq!(r.state_of(&path(&["TallyXCTests", "testTotalAddsPrices"])), Some(Status::Passed));
    }

    #[test]
    fn failures_keep_their_message_and_the_failing_line() {
        let all = events(LINUX, Some(fixture()));
        let xc = path(&["TallyTests", "TallyXCTests", "testDeliberatelyFails"]);
        let st = path(&["TallyTests", "TallySuite", "deliberatelyFails()"]);
        let output = |p: &Vec<String>| -> Vec<String> {
            all.iter()
                .filter_map(|e| match e {
                    Event::Output { path, line } if path == p => Some(line.clone()),
                    _ => None,
                })
                .collect()
        };
        let location = |p: &Vec<String>| {
            all.iter().find_map(|e| match e {
                Event::Location { path, target } if path == p => Some(target.clone()),
                _ => None,
            })
        };
        assert!(output(&xc).iter().any(|l| l.contains("XCTAssertEqual failed: (\"4\") is not equal to (\"5\")")));
        let at = location(&xc).unwrap();
        assert_eq!((at.path.as_str(), at.line), ("/work/tally/Tests/TallyTests/TallyXCTests.swift", Some(16)));
        assert!(output(&st).iter().any(|l| l.contains("Expectation failed")));
        // The issue's own line, where `#expect` failed, before the function's declaration.
        let at = location(&st).unwrap();
        assert_eq!(
            (at.path.as_str(), at.line, at.col),
            ("/work/tally/Tests/TallyTests/TallySwiftTests.swift", Some(18), Some(9))
        );
        let summary = all.iter().rev().find_map(|e| match e {
            Event::Summary { passed, failed, skipped, .. } => Some((*passed, *failed, *skipped)),
            _ => None,
        });
        assert_eq!(summary, Some((5, 2, 0)));
    }

    #[test]
    fn skipped_tests_and_known_issues() {
        let lines = [
            r#"{"kind":"test","payload":{"id":"M.S","kind":"suite","name":"S"},"version":0}"#,
            r#"{"kind":"event","payload":{"kind":"testSkipped","testID":"M.S/off()/A.swift:3:4"},"version":0}"#,
            r#"{"kind":"event","payload":{"kind":"testStarted","instant":{"absolute":1.0},"testID":"M.S/known()/A.swift:5:4"},"version":0}"#,
            r#"{"kind":"event","payload":{"kind":"issueRecorded","issue":{"isKnown":true},"testID":"M.S/known()/A.swift:5:4"},"version":0}"#,
            r#"{"kind":"event","payload":{"kind":"testEnded","instant":{"absolute":1.5},"testID":"M.S/known()/A.swift:5:4"},"version":0}"#,
            r#"{"kind":"event","payload":{"kind":"testEnded","testID":"M.S"},"version":0}"#,
            "Test Case 'Calc.testSkip' skipped (0.001 seconds)",
        ];
        let all = events(&lines.join("\n"), None);
        let r = results(all.clone());
        let own = |p: &[&str]| {
            let rows = r.rows(true, true, &Default::default());
            rows.iter().filter_map(|(i, _)| r.get(*i)).find(|n| n.path == path(p)).and_then(|n| n.own)
        };
        assert_eq!(own(&["M", "S", "off()"]), Some(Status::Skipped));
        assert_eq!(own(&["M", "S", "known()"]), Some(Status::Passed));
        assert_eq!(own(&["Calc", "testSkip"]), Some(Status::Skipped));
        assert!(all.iter().any(|e| matches!(e, Event::Result { path: p, ms: Some(ms), .. } if p.last().unwrap() == "known()" && (*ms - 500.).abs() < 1e-6)));
        assert!(
            !all.iter().any(|e| matches!(e, Event::Result { path: p, .. } if p == &path(&["M", "S"]))),
            "a suite's own events"
        );
    }

    #[test]
    fn test_ids_split_into_module_types_and_function() {
        assert_eq!(
            test_path("TallyTests.Outer/Inner/each(n:)/TallySwiftTests.swift:26:10"),
            ["TallyTests", "Outer", "Inner", "each(n:)"]
        );
        assert_eq!(
            test_path("TallyTests.freeFunctionTest()/TallySwiftTests.swift:20:2"),
            ["TallyTests", "freeFunctionTest()"]
        );
        assert_eq!(test_path("TallyTests.TallySuite"), ["TallyTests", "TallySuite"]);
    }

    #[test]
    fn records_and_text_that_share_a_line_are_split() {
        let line = r#"{"kind":"event","payload":{"kind":"runStarted"},"version":0}◇ Test run started."#;
        let (records, text) = split_records(line);
        assert_eq!((records.len(), text.as_str()), (1, "◇ Test run started."));
        let (records, text) = split_records(r#"print {"kind": not json"#);
        assert_eq!((records.len(), text.as_str()), (0, r#"print {"kind": not json"#));
    }

    #[test]
    fn the_console_shows_the_readable_output_only() {
        let mut filter = ConsoleFilter::default();
        let mut shown = String::new();
        // Chunks split anywhere but inside a character, records included.
        let mut at = 0;
        while at < LINUX.len() {
            let end = ((at + 37).min(LINUX.len())..=LINUX.len()).find(|&i| LINUX.is_char_boundary(i)).unwrap();
            shown.push_str(&filter.filter(&LINUX[at..end]));
            at = end;
        }
        let shown = shown + &filter.flush();
        assert!(!shown.contains("{\"kind\":"), "{shown}");
        assert!(shown.contains("✔ Test addsPrices() passed"));
        assert!(shown.contains("Test Case 'TallyXCTests.testTotalAddsPrices' passed"));
        assert!(shown.contains("◇ Test run started."));
    }

    fn config(command: &str, args: &[&str]) -> RunConfig {
        RunConfig {
            id: "t".into(),
            name: "t".into(),
            kind: "swiftpm".into(),
            command: command.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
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
    fn the_event_stream_needs_a_swift_6_toolchain() {
        assert_eq!(
            swift_major("swift-driver version: 1.115 Apple Swift version 6.0.3 (swiftlang-6.0.3.1.10)"),
            Some(6)
        );
        assert_eq!(swift_major("Swift version 5.10 (swift-5.10-RELEASE)"), Some(5));
        assert_eq!(swift_major("command not found"), None);
        let c = config("swift", &["test"]);
        assert_eq!(with_event_stream_for(c.clone(), false).args, c.args);
    }

    #[test]
    fn other_json_lines_stay_in_the_console() {
        let mut filter = ConsoleFilter::default();
        let line = "{\"kind\":\"metric\",\"payload\":{\"a\":1}}\n";
        assert_eq!(filter.filter(line), line);
    }

    #[test]
    fn the_console_keeps_line_ends_and_shows_progress_at_once() {
        let mut filter = ConsoleFilter::default();
        // An emulated terminal ends lines with `\r\n` and redraws progress with a lone `\r`.
        assert_eq!(filter.filter("Building\r\n"), "Building\r\n");
        assert_eq!(filter.filter("[1/9] Compiling\r"), "[1/9] Compiling\r");
        assert_eq!(filter.filter("[2/9] Compil"), "[2/9] Compil");
        let record = r#"{"kind":"event","payload":{"kind":"runStarted"},"version":0}"#;
        assert_eq!(filter.filter(&format!("ing\r\n{record}\r\n")), "ing\r\n");
        // An unfinished record start is held back; text before it is not.
        assert_eq!(filter.filter("done {\"ki"), "done ");
        assert_eq!(filter.filter("nd\":\"event\",\"payload\":{},\"version\":0}\r\n"), "\r\n");
        assert_eq!(filter.filter("{\"ki"), "");
        assert_eq!(filter.filter("t\": 1}\n"), "{\"kit\": 1}\n");
    }

    #[test]
    fn output_without_line_ends_is_bounded_and_streamed() {
        let mut filter = ConsoleFilter::default();
        let chunk = "x".repeat(64 * 1024);
        let mut shown = 0;
        for _ in 0..64 {
            shown += filter.filter(&chunk).len();
        }
        assert_eq!(shown, 64 * chunk.len(), "plain text passes before its line ends");
        assert!(filter.pending.is_empty());
        assert_eq!(filter.filter("\n"), "\n");
        // An oversized record is dropped up to its line end, and what follows shows again.
        let mut shown = filter.filter("{\"kind\":\"event\",\"payload\":\"");
        for _ in 0..(MAX_RECORD / chunk.len() + 2) {
            shown += &filter.filter(&chunk);
            assert!(filter.pending.len() <= MAX_RECORD + chunk.len());
        }
        shown += &filter.filter("\"}\nnext\n");
        assert_eq!(shown, "next\n");
    }

    #[test]
    fn a_warning_issue_does_not_fail_its_test() {
        let lines = [
            r#"{"kind":"event","payload":{"kind":"testStarted","testID":"M.S/slow()/A.swift:3:4"},"version":0}"#,
            r#"{"kind":"event","payload":{"kind":"issueRecorded","issue":{"isKnown":false,"severity":"warning","isFailure":false},"messages":[{"text":"slow response"}],"testID":"M.S/slow()/A.swift:3:4"},"version":0}"#,
            r#"{"kind":"event","payload":{"kind":"testEnded","testID":"M.S/slow()/A.swift:3:4"},"version":0}"#,
        ];
        let all = events(&lines.join("\n"), None);
        assert!(all.iter().any(|e| matches!(e, Event::Output { line, .. } if line == "slow response")));
        let r = results(all);
        assert_eq!(r.state_of(&path(&["M", "S", "slow()"])), Some(Status::Passed));
        assert!(r.failed_paths().is_empty());
    }

    #[test]
    fn malformed_swift_metadata_and_xctest_totals_are_bounded() {
        let mut parser = TestParser::default();
        let deep = "T/".repeat(MAX_ID_PARTS);
        parser.record(&serde_json::json!({"kind":"test","payload":{"kind":"suite","id":deep}}));
        assert!(parser.suites.is_empty());
        let events = parser.xctest("Executed 1 test, with 4294967295 tests skipped and 1 failure in 0.1 seconds");
        assert!(matches!(events.first(), Some(Event::Summary { passed: 0, .. })));
    }

    #[test]
    fn a_test_id_with_too_many_parts_is_ignored() {
        let deep = format!("M.S/{}f()/A.swift:1:1", "T/".repeat(100_000));
        let line = format!(r#"{{"kind":"event","payload":{{"kind":"testStarted","testID":"{deep}"}},"version":0}}"#);
        assert!(events(&line, None).is_empty());
        let long = format!("M.S/{}()", "f".repeat(MAX_ID));
        let line = format!(r#"{{"kind":"event","payload":{{"kind":"testStarted","testID":"{long}"}},"version":0}}"#);
        assert!(events(&line, None).is_empty());
    }

    #[test]
    fn rerun_failed_keeps_the_argument_labels_of_an_overload() {
        let failed = [path(&["M", "S", "check(id:)"])];
        let rerun = rerun_args(&["test".to_owned()], &failed.iter().collect::<Vec<_>>()).unwrap();
        let re = regex::Regex::new(&rerun[2]).unwrap();
        assert!(re.is_match("M.S/check(id:)"));
        assert!(re.is_match("M.S/check(id:)/A.swift:3:4"));
        assert!(!re.is_match("M.S/check(name:)"));
        assert!(!re.is_match("M.S/check(id:other:)"));
    }

    #[test]
    fn a_class_two_targets_declare_is_left_without_a_module() {
        let tmp = tempfile::tempdir().unwrap();
        for (module, class) in [("ATests", "Same"), ("BTests", "Same"), ("BTests", "Own")] {
            let dir = tmp.path().join("Tests").join(module);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{class}.swift")), format!("final class {class}: XCTestCase {{}}"))
                .unwrap();
        }
        let m = xctest_modules(tmp.path());
        assert_eq!((m["Same"].as_str(), m["Own"].as_str()), ("", "BTests"));
    }

    #[test]
    fn swift_event_files_are_private_to_a_launch_and_drain_complete_records_once() {
        use std::io::Write;
        let original = config("swift.exe", &["test", "--", "arg"]);
        let mut launch = original.clone();
        let mut stream = EventFile::prepare(&mut launch, || true).unwrap().unwrap();
        let path = PathBuf::from(&launch.args[2]);
        assert_eq!(launch.args[5..], ["--", "arg"]);
        assert!(!path.exists());
        assert!(EventFile::prepare(&mut launch, || true).unwrap().is_none());
        let (feed, _) = crate::testtree::Shared::new(&original);
        let push = |line: &str| feed.lock().unwrap().push_record(line);
        let mut file = std::fs::File::create(&path).unwrap();
        let started = r#"{"kind":"event","payload":{"kind":"testStarted","testID":"M.S/check()"},"version":0}"#;
        file.write_all(&started.as_bytes()[..30]).unwrap();
        stream.drain(push).unwrap();
        let check = ["M", "S", "check()"].map(String::from);
        let state = || feed.lock().unwrap().results.state_of(&check);
        assert_eq!(state(), None);
        writeln!(file, "{}", &started[30..]).unwrap();
        file.write_all(&vec![b'x'; MAX_RECORD + 1]).unwrap();
        stream.drain(push).unwrap();
        assert!(stream.dropping);
        writeln!(file, "\n{}", started.replace("testStarted", "testEnded")).unwrap();
        stream.drain(push).unwrap();
        assert_eq!(state(), Some(Status::Passed));
        stream.drain(|_| panic!("record replayed twice")).unwrap();
        drop(file);
        drop(stream);
        assert!(!path.exists());

        let mut rerun = original.clone();
        let another = EventFile::prepare(&mut rerun, || true).unwrap().unwrap();
        assert_ne!(rerun.args[2], launch.args[2]);
        let parent = another.dir.path().to_path_buf();
        drop(another);
        assert!(!parent.exists(), "cleanup on spawn failure");
    }

    #[test]
    fn swift_event_files_respect_old_toolchains_remote_runs_and_explicit_choices() {
        let mut c = config("swift", &["test"]);
        assert!(EventFile::prepare(&mut c, || false).unwrap().is_none());
        c.extras.target = Some("remote".into());
        assert!(EventFile::prepare(&mut c, || true).unwrap().is_none());
        for arg in ["list", "--event-stream-output-path=mine", "--experimental-event-stream-output=mine"] {
            let mut c = config("swift", &["test", arg]);
            assert!(EventFile::prepare(&mut c, || true).unwrap().is_none());
            assert_eq!(with_event_stream_for(c.clone(), true).args, c.args);
        }
    }

    #[test]
    fn swift_test_gets_the_event_stream_once() {
        assert!(is_test_run(&config("swift", &["test"])));
        assert!(is_test_run(&config("/usr/bin/swift", &["test", "--filter", "x"])));
        assert!(!is_test_run(&config("swift", &["run", "Checkout"])));
        assert!(!is_test_run(&config("swift", &["main.swift"])));
        let c = with_event_stream_for(config("swift", &["test", "--filter", "x"]), true);
        let stream = ["--experimental-event-stream-output", "/dev/stdout", "--experimental-event-stream-version", "0"];
        if cfg!(windows) {
            assert_eq!(c.args, ["test", "--filter", "x"]);
        } else {
            assert_eq!(c.args[3..], stream);
        }
        assert_eq!(with_event_stream_for(c.clone(), true).args, c.args);
        let own = config("swift", &["test", "--event-stream-output-path", "/tmp/e"]);
        assert_eq!(with_event_stream_for(own.clone(), true).args, own.args);
        let list = config("swift", &["test", "list"]);
        assert_eq!(with_event_stream_for(list.clone(), true).args, list.args);
    }

    #[test]
    fn rerun_failed_filters_each_test_in_either_form() {
        let args: Vec<String> =
            with_event_stream_for(config("swift", &["test", "--filter", "Tally", "-c", "debug"]), true).args;
        let failed = [
            path(&["TallyTests", "TallySuite", "deliberatelyFails()"]),
            path(&["TallyTests", "TallyXCTests", "testDeliberatelyFails"]),
        ];
        let rerun = rerun_args(&args, &failed.iter().collect::<Vec<_>>()).unwrap();
        assert_eq!(
            rerun,
            [
                "test",
                "-c",
                "debug",
                "--filter",
                r"\bTallyTests[./]TallySuite[./]deliberatelyFails\(\)(?:/|$)",
                "--filter",
                r"\bTallyTests[./]TallyXCTests[./]testDeliberatelyFails\b"
            ]
        );
        let re = regex::Regex::new(&rerun[4]).unwrap();
        assert!(re.is_match("TallyTests.TallySuite/deliberatelyFails()"));
        let re = regex::Regex::new(&rerun[6]).unwrap();
        assert!(re.is_match("TallyTests.TallyXCTests/testDeliberatelyFails"));
        assert!(rerun_args(&args, &[]).is_none());
    }

    #[test]
    fn xctest_results_are_read_after_text_a_test_printed_without_a_newline() {
        // swift-corelibs-xctest, Swift 6.1 on Linux.
        let text = r#"setup Test Case 'XC.testA' started at 2026-12-23 18:21:24.276
helloTest Case 'XC.testA' passed (0.001 seconds)
Test Case 'XC.testB' started at 2026-12-23 18:21:24.276
dots.../w/Tests/TallyTests/X.swift:5: error: XC.testB : XCTAssertEqual failed: ("1") is not equal to ("2") - 
Test Case 'XC.testB' failed (0.0 seconds)
helloTest Case '-[M.XC testC]' started.
helloTest Case '-[M.XC testC]' passed (0.002 seconds)."#;
        let (mut parser, mut results) = (TestParser::default(), crate::testtree::Results::default());
        text.lines().for_each(|l| results.apply(parser.feed(l)));
        let own = |path: &[&str]| results.nodes.iter().find(|n| n.path == path).and_then(|n| n.own);
        assert_eq!(own(&["XC", "testA"]), Some(Status::Passed));
        assert_eq!(own(&["XC", "testB"]), Some(Status::Failed));
        assert_eq!(own(&["M", "XC", "testC"]), Some(Status::Passed));
        let failed = results.nodes.iter().find(|n| n.name == "testB").unwrap();
        assert_eq!(failed.location.as_ref().unwrap().path, "/w/Tests/TallyTests/X.swift");
        for path in ["C:\\w\\X.swift", "C:/w/X.swift"] {
            let events = TestParser::default().feed(&format!("{path}:5: error: XC.testB : failed - a/b"));
            assert!(matches!(&events[0], Event::Location { target, .. } if target.path == path), "{events:?}");
        }
    }

    #[test]
    fn quoted_xctest_lines_are_no_results() {
        let mut parser = TestParser::default();
        let quoted = "Test Case 'A.b' passed (0.1 seconds)";
        assert!(parser.feed(&format!("expected: {quoted}")).is_empty());
        assert_eq!(parser.feed("Test Case 'XC.testA' started at 2026-12-23 18:21:24.276").len(), 1);
        assert!(parser.feed(&format!("expected: {quoted}")).is_empty());
        assert!(parser.feed("expected: Test Case 'A.b' started.").is_empty());
        let events = parser.feed(&format!("/w/X.swift:5: error: XC.testA : failed - got {quoted}"));
        assert!(matches!(&events[1], Event::Output { line, .. } if *line == format!("failed - got {quoted}")));
        let events = parser.feed("okTest Case 'XC.testA' failed (0.1 seconds)");
        assert!(matches!(&events[..], [Event::Result { status: Status::Failed, .. }]), "{events:?}");
    }
}
