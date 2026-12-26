//! The Unity Test Runner and the Unity Console as run configurations: they start no process, the running Editor does the
//! work and its `UnityTests` and `UnityConsole` events fill the tab.

use super::{Run, Sink, render_chunk};
use crate::links::FileTarget;
use crate::testtree::{Event, Status};
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::event::{
    UnityConsoleEntry, UnityConsoleLevel, UnityTestCase, UnityTestMode, UnityTestOutcome, UnityTestRun,
    UnityTestRunStatus,
};
use ide_core::{RequestId, RunId};
use ide_host::ops;
use ide_run::{OutputChunk, RunConfig};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const TEST: &str = "unity-test";
pub const CONSOLE: &str = "unity-console";

/// A tab of these kinds: what it does and where its text goes.
pub(super) struct Tab {
    session: Session,
    sink: Sink,
}

enum Session {
    Tests { request: RequestId, results: Results },
    Console,
}

pub fn is_unity(config: &RunConfig) -> bool {
    matches!(config.kind.as_str(), TEST | CONSOLE)
}

/// The configurations of the Unity project at `root`: its two test suites and the Console.
pub fn run_configs(root: &Path) -> Vec<RunConfig> {
    if !ide_workspace::unity::is_project(root) {
        return Vec::new();
    }
    let config = |id: &str, name: &str, kind: &str, mode: Option<&str>| RunConfig {
        id: id.into(),
        name: name.into(),
        kind: kind.into(),
        command: String::new(),
        args: Vec::new(),
        cwd: None,
        env: Default::default(),
        detected: true,
        is_test: mode.is_some(),
        debug_adapter: None,
        allow_parallel: false,
        extras: ide_run::RunExtras {
            params: mode.map(|m| ("mode".to_owned(), m.to_owned())).into_iter().collect(),
            ..Default::default()
        },
    };
    vec![
        config("unity-test:editMode", "Unity EditMode Tests", TEST, Some("editMode")),
        config("unity-test:playMode", "Unity PlayMode Tests", TEST, Some("playMode")),
        config("unity-console", "Unity Console", CONSOLE, None),
    ]
}

fn mode(config: &RunConfig) -> UnityTestMode {
    match config.extras.params.get("mode").map(String::as_str) {
        Some("playMode") => UnityTestMode::PlayMode,
        _ => UnityTestMode::EditMode,
    }
}

fn filter(config: &RunConfig) -> Option<String> {
    config.extras.params.get("filter").map(|f| f.trim().to_owned()).filter(|f| !f.is_empty())
}

/// `config` for the tests `paths` only. Unity runs the tests whose name contains one text: that of several tests is the
/// part of the name they share.
pub fn with_tests(config: &RunConfig, paths: &[&Vec<String>]) -> Option<RunConfig> {
    let names: Vec<String> = paths.iter().filter(|p| !p.is_empty()).map(|p| p.join(".")).collect();
    let (first, rest) = names.split_first()?;
    let shared = |name: &String| {
        first.split('.').zip(name.split('.')).take_while(|(a, b)| a == b).map(|(a, _)| a).collect::<Vec<_>>().join(".")
    };
    let common = rest.iter().map(shared).min_by_key(String::len).unwrap_or_else(|| first.clone());
    let mut config = config.clone();
    config.extras.params.insert("filter".into(), common);
    Some(config)
}

/// Which suite runs the tests of `file` in the project at `root`: PlayMode when the assembly definition above it is not
/// for the Editor alone.
fn suite_of(root: &Path, file: &Path) -> UnityTestMode {
    let assembly = file.ancestors().skip(1).take_while(|d| d.starts_with(root)).find_map(|dir| {
        let entries = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path());
        entries.into_iter().find(|p| p.extension().is_some_and(|e| e == "asmdef"))
    });
    let text = assembly.and_then(|p| std::fs::read_to_string(p).ok());
    let Some(json) =
        text.and_then(|t| serde_json::from_str::<serde_json::Value>(t.trim_start_matches('\u{feff}')).ok())
    else {
        return UnityTestMode::EditMode;
    };
    match json["includePlatforms"].as_array().map(Vec::as_slice) {
        Some([only]) if only == "Editor" => UnityTestMode::EditMode,
        _ => UnityTestMode::PlayMode,
    }
}

/// The run of the test (or class) `path` of the C# file `file`, when the project at `root` is a Unity one.
pub fn test_config(root: &Path, file: &Path, path: &Vec<String>) -> Option<RunConfig> {
    let suite = run_configs(root).into_iter().nth(usize::from(suite_of(root, file) == UnityTestMode::PlayMode))?;
    let mut config = with_tests(&suite, &[path])?;
    config.detected = false;
    Some(config)
}

/// `Namespace.Class.Method(1.5)` as `[Namespace.Class, Method(1.5)]`, the path of a C# test in the editor.
fn path(name: &str) -> Vec<String> {
    let name = name.trim();
    let head = name.split('(').next().unwrap_or(name);
    match head.rfind('.').filter(|&at| at > 0) {
        Some(at) => vec![name[..at].to_owned(), name[at + 1..].to_owned()],
        None if name.is_empty() => Vec::new(),
        None => vec![name.to_owned()],
    }
}

/// Turns the snapshots of a run, each with all results so far, into the events of what is new.
#[derive(Default)]
pub(super) struct Results {
    /// The last result of each test, by name and place among those of the same name.
    applied: HashMap<(String, usize), UnityTestCase>,
    ended: bool,
}

impl Results {
    fn apply(&mut self, run: &UnityTestRun) -> Vec<Event> {
        let mut out = Vec::new();
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for test in &run.results {
            let path = path(&test.full_name);
            if path.is_empty() {
                continue;
            }
            let nth = seen.entry(&test.full_name).or_default();
            let before = self.applied.insert((test.full_name.clone(), *nth), test.clone());
            *nth += 1;
            if before.as_ref() == Some(test) {
                continue;
            }
            let status = match test.status {
                UnityTestOutcome::Passed => Status::Passed,
                UnityTestOutcome::Failed => Status::Failed,
                UnityTestOutcome::Skipped | UnityTestOutcome::Inconclusive => Status::Skipped,
            };
            out.push(Event::Result { path: path.clone(), status, ms: Some(test.duration_ms as f64) });
            if let Some(at) = &test.location {
                let target = FileTarget {
                    path: at.file.replace('\\', "/"),
                    line: Some(at.line),
                    col: Some(at.column).filter(|c| *c > 0),
                    by_name: false,
                };
                out.push(Event::Location { path: path.clone(), target });
            }
            if test.status != UnityTestOutcome::Failed {
                continue;
            }
            let printed: HashSet<&str> = before.as_ref().map(details).into_iter().flatten().collect();
            let lines = details(test).filter(|l| !printed.contains(l));
            out.extend(lines.map(|line| Event::Output { path: path.clone(), line: line.to_owned() }));
        }
        if run.status != UnityTestRunStatus::Running && !std::mem::replace(&mut self.ended, true) {
            let s = &run.summary;
            let (passed, failed, skipped) = (s.passed, s.failed, s.skipped + s.inconclusive);
            out.push(Event::Summary { passed, failed, skipped, ms: Some(run.duration_ms as f64) });
        }
        out
    }
}

/// The lines of a test's message and stack.
fn details(test: &UnityTestCase) -> impl Iterator<Item = &str> {
    [&test.message, &test.stack_trace].into_iter().flatten().flat_map(|t| t.lines()).filter(|l| !l.trim().is_empty())
}

/// An entry of the Unity Console as the tab prints it: errors red, warnings yellow.
fn console_text(entry: &UnityConsoleEntry) -> String {
    let trace = entry.stack_trace.as_deref().unwrap_or_default().trim_end();
    let mut text = entry.message.trim_end().replace("\r\n", "\n") + "\n";
    if !trace.is_empty() {
        text += &(trace.replace("\r\n", "\n") + "\n");
    }
    match entry.level {
        UnityConsoleLevel::Error => render_chunk(OutputChunk::Stderr { text }, false),
        UnityConsoleLevel::Warning => format!("\x1b[33m{}\x1b[0m", render_chunk(OutputChunk::Stdout { text }, false)),
        UnityConsoleLevel::Log => render_chunk(OutputChunk::Stdout { text }, false),
    }
}

impl Run {
    /// Starts the tab's session with the Editor in place of a process.
    pub(super) fn start_unity(&mut self, index: usize, config: &RunConfig, sink: Sink, cx: &mut Context<Self>) {
        let id = RunId::next();
        let tab = &mut self.tabs[index];
        let serial = tab.serial;
        tab.id.set(Some(id));
        let request = RequestId::next();
        let tests = config.kind == TEST;
        let session = if tests { Session::Tests { request, results: Results::default() } } else { Session::Console };
        tab.unity = Some(Tab { session, sink });
        if let Some(at) = self.reporting.iter().position(|(s, _)| *s == serial) {
            let (_, started) = self.reporting.remove(at);
            started(self, Ok(()), cx);
        }
        let (mode, filter) = (mode(config), filter(config));
        let line = match (tests, mode) {
            (false, _) => "Waiting for output of the Unity Editor",
            (_, UnityTestMode::EditMode) => "Running EditMode tests",
            (_, UnityTestMode::PlayMode) => "Running PlayMode tests",
        };
        self.print(id, OutputChunk::System { text: crate::locale::text(line).to_string() });
        if !tests {
            return;
        }
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::unity::unity_run_tests(&host, &w, mode, filter, request).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let (text, code) = match result {
                    Ok(run) => {
                        this.unity_results(id, &run);
                        match run.status {
                            UnityTestRunStatus::Cancelled => (Some("Unity tests were cancelled".to_owned()), None),
                            UnityTestRunStatus::Failed => {
                                (Some(run.message.unwrap_or_else(|| "Unity tests failed to run".to_owned())), None)
                            }
                            _ => (None, Some(i32::from(run.summary.failed > 0))),
                        }
                    }
                    Err(e) if e.kind == ErrorKind::Cancelled => (Some("Unity tests were cancelled".to_owned()), None),
                    Err(e) => (Some(e.message), None),
                };
                if let Some(text) = text {
                    this.print(id, OutputChunk::System { text: crate::locale::text(&text).to_string() });
                }
                // A closed tab has nothing to end.
                if this.tabs.iter().any(|t| t.id.get() == Some(id)) {
                    this.exited(id, code, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn print(&self, id: RunId, chunk: OutputChunk) {
        if let Some(tab) = self.tabs.iter().find(|t| t.id.get() == Some(id))
            && let Some(unity) = &tab.unity
        {
            unity.sink.try_send(render_chunk(chunk, false));
        }
    }

    fn unity_results(&mut self, id: RunId, run: &UnityTestRun) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id.get() == Some(id)) else { return };
        let (Some(Tab { session: Session::Tests { results, .. }, .. }), Some((feed, ..))) =
            (&mut tab.unity, &tab.tests)
        else {
            return;
        };
        let events = results.apply(run);
        let lines: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                Event::Result { path, status: Status::Failed, .. } => Some(format!("{}\n", path.join("."))),
                Event::Output { line, .. } => Some(format!("{line}\n")),
                _ => None,
            })
            .collect();
        feed.lock().unwrap().apply(events);
        if !lines.is_empty() {
            self.print(id, OutputChunk::Stderr { text: lines.concat() });
        }
    }

    /// The Editor runs one test run at a time: its progress belongs to the tab that runs.
    pub(crate) fn unity_tests(&mut self, run: &UnityTestRun, cx: &mut Context<Self>) {
        let tests = |t: &super::RunTab| t.unity.as_ref().is_some_and(|u| matches!(u.session, Session::Tests { .. }));
        let running = self.tabs.iter().find(|t| t.exit.is_none() && tests(t));
        if let Some(id) = running.filter(|t| mode(&t.config) == run.mode).and_then(|t| t.id.get()) {
            self.unity_results(id, run);
            cx.notify();
        }
    }

    pub(crate) fn unity_console(&mut self, entries: &[UnityConsoleEntry], cx: &mut Context<Self>) {
        for unity in self.tabs.iter().filter(|t| t.exit.is_none()).filter_map(|t| t.unity.as_ref()) {
            if matches!(unity.session, Session::Console) {
                entries.iter().for_each(|e| unity.sink.try_send(console_text(e)));
            }
        }
        cx.notify();
    }

    /// Stop of a tab without a process; `false` for any other.
    pub(super) fn stop_unity(&mut self, tab: usize, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.tabs[tab].id.get() else { return false };
        match self.tabs[tab].unity.as_ref().map(|u| &u.session) {
            None => return false,
            Some(Session::Tests { request, .. }) => self.backend.host.cancel_request(*request),
            Some(Session::Console) => self.exited(id, None, cx),
        }
        true
    }

    /// Runs the test suite `mode` of the Unity project, only the tests whose name contains `filter` when there is one.
    pub fn run_unity_tests(&mut self, mode: UnityTestMode, filter: &str, cx: &mut Context<Self>) {
        let listed = self.configs.iter().find(|c| c.kind == TEST && self::mode(c) == mode).cloned();
        let at = usize::from(mode == UnityTestMode::PlayMode);
        let Some(mut config) = listed.or_else(|| run_configs(&self.key.as_ref()?.0).into_iter().nth(at)) else {
            return;
        };
        if !filter.is_empty() {
            config.extras.params.insert("filter".into(), filter.to_owned());
        }
        self.start(config, cx);
    }

    /// Shows the output of the Unity Console, following it from now on when no tab does yet.
    pub fn show_unity_console(&mut self, cx: &mut Context<Self>) {
        let live = self.tabs.iter().find(|t| t.exit.is_none() && t.config.kind == CONSOLE).map(|t| t.config.id.clone());
        if live.is_some_and(|id| self.show_running(&id, cx)) {
            return;
        }
        let listed = self.configs.iter().find(|c| c.kind == CONSOLE).cloned();
        if let Some(config) = listed.or_else(|| run_configs(&self.key.as_ref()?.0).pop()) {
            self.start(config, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_core::event::{UnityTestLocation, UnityTestSummary};

    fn case(name: &str, status: UnityTestOutcome, message: Option<&str>) -> UnityTestCase {
        UnityTestCase {
            full_name: name.into(),
            status,
            duration_ms: 5,
            message: message.map(str::to_owned),
            stack_trace: None,
            location: message.map(|_| UnityTestLocation { file: r"Assets\A.cs".into(), line: 7, column: 0 }),
        }
    }

    #[test]
    fn a_snapshot_adds_only_what_is_new() {
        let mut run = UnityTestRun {
            mode: UnityTestMode::EditMode,
            filter: None,
            status: UnityTestRunStatus::Running,
            summary: UnityTestSummary::default(),
            results: vec![case("Game.Tests.Adds(1.5)", UnityTestOutcome::Passed, None)],
            duration_ms: 9,
            message: None,
        };
        let mut results = Results::default();
        let first = results.apply(&run);
        let added = vec!["Game.Tests".to_owned(), "Adds(1.5)".to_owned()];
        assert!(matches!(&first[..], [Event::Result { path, status: Status::Passed, .. }] if *path == added));
        run.results.push(case("Game.Tests.Fails", UnityTestOutcome::Failed, Some("Expected 1\nBut was 2")));
        run.status = UnityTestRunStatus::Completed;
        run.summary = UnityTestSummary { total: 2, passed: 1, failed: 1, ..Default::default() };
        let second = results.apply(&run);
        let [Event::Result { status: Status::Failed, .. }, Event::Location { target, .. }, rest @ ..] = &second[..]
        else {
            panic!("{second:?}")
        };
        assert_eq!((target.path.as_str(), target.line, target.col), ("Assets/A.cs", Some(7), None));
        assert!(matches!(
            rest,
            [Event::Output { .. }, Event::Output { line, .. }, Event::Summary { passed: 1, failed: 1, .. }]
                if line == "But was 2"
        ));
        assert!(results.apply(&run).is_empty());
    }

    #[test]
    fn several_tests_run_by_the_name_they_share() {
        let dir = tempfile::tempdir().unwrap();
        assert!(run_configs(dir.path()).is_empty());
        for (file, text) in
            [("ProjectSettings/ProjectVersion.txt", "m_EditorVersion: 6000.7.0f1"), ("Assets/a.txt", "")]
        {
            let file = dir.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let configs = run_configs(dir.path());
        assert_eq!(configs.len(), 3);
        let tests =
            [["Game.A".to_owned(), "One".to_owned()].to_vec(), ["Game.A".to_owned(), "Two".to_owned()].to_vec()];
        let chosen = with_tests(&configs[1], &[&tests[0]]).unwrap();
        assert_eq!((mode(&chosen), filter(&chosen).as_deref()), (UnityTestMode::PlayMode, Some("Game.A.One")));
        let both = with_tests(&configs[0], &[&tests[0], &tests[1]]).unwrap();
        assert_eq!(filter(&both).as_deref(), Some("Game.A"));
        assert_eq!(filter(&configs[0]), None);
        let file = dir.path().join("Assets/Tests/A.cs");
        let suite = |platforms: &str| {
            std::fs::create_dir_all(dir.path().join("Assets/Tests")).unwrap();
            let text = format!("{{\"name\": \"T\", \"includePlatforms\": [{platforms}]}}");
            std::fs::write(dir.path().join("Assets/Tests/T.asmdef"), text).unwrap();
            mode(&test_config(dir.path(), &file, &tests[0]).unwrap())
        };
        assert_eq!((suite("\"Editor\""), suite("")), (UnityTestMode::EditMode, UnityTestMode::PlayMode));
    }
}
