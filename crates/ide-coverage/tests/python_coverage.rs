//! Run with Coverage of the `fixtures/python-app` tests with the real coverage.py: the LCOV export gives per-file
//! percentages and covered and missed lines of `models.py`. Without pytest and coverage.py in `python3` the test
//! returns early.

use ide_coverage::{CoveragePrepared, collect, prepare};
use ide_run::RunConfig;
use std::path::{Path, PathBuf};
use std::process::Command;

fn python_with(modules: &str) -> bool {
    Command::new("python3").args(["-c", &format!("import {modules}")]).output().is_ok_and(|o| o.status.success())
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            if entry.file_name() != "__pycache__" {
                copy_dir(&src, &dst);
            }
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/python-app")
}

#[test]
fn a_pytest_run_with_coverage_reports_models_py_with_its_missed_lines() {
    if !python_with("pytest, coverage") {
        return eprintln!("skipped: python3 without pytest and coverage.py");
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    copy_dir(&fixture(), &root);
    let config = RunConfig {
        id: "t".into(),
        name: "pytest".into(),
        kind: "pytest".into(),
        command: "python3".into(),
        args: vec!["-m".into(), "pytest".into(), "-q".into(), "tests/test_models.py".into()],
        cwd: Some(root.clone().into()),
        env: Default::default(),
        detected: true,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let out = tempfile::tempdir().unwrap();
    let CoveragePrepared::Ready { runner, launch, report } = prepare(&root, &config, out.path()) else {
        panic!("not ready")
    };
    assert_eq!(runner, "coverage.py");
    assert_eq!(&launch.args[..4], ["-m", "coverage", "run", "--branch"]);
    let run = Command::new(&launch.command).args(&launch.args).envs(&launch.env).current_dir(&root).output().unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));

    let suite = collect(&report).unwrap();
    assert!(suite.has_branches, "--branch records branches");
    let models = suite
        .files
        .iter()
        .find(|f| f.path.as_ref() as &Path == root.join("src/tasks/models.py"))
        .unwrap_or_else(|| panic!("models.py in {:?}", suite.files.iter().map(|f| &f.path).collect::<Vec<_>>()));
    assert!(models.lines_total > 0 && models.lines_covered < models.lines_total, "{models:?}");
    assert!(models.lines_covered > 0);
    let text = std::fs::read_to_string(root.join("src/tasks/models.py")).unwrap();
    let line_of = |needle: &str| text.lines().position(|l| l.contains(needle)).unwrap() as u32;
    let hits = |line: u32| models.lines.iter().find(|l| l.line == line).map(|l| l.hits);
    assert!(hits(line_of("task = Task(title.strip()")).is_some_and(|h| h > 0), "add ran");
    assert_eq!(hits(line_of("raise KeyError(title)")), Some(0), "completing an unknown task never ran");
}

#[test]
fn shared_and_exclusive_lines_are_attributed_to_pytest_node_ids_per_run() {
    if !python_with("pytest, coverage") {
        return eprintln!("skipped: python3 without pytest and coverage.py");
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let app = root.join("app.py");
    let tests = root.join("test_app.py");
    std::fs::write(&app, "def f(yes):\n    if yes:\n        return 1\n    return 0\n").unwrap();
    std::fs::write(
        &tests,
        "from app import f\ndef test_one(): assert f(True) == 1\ndef test_zero(): assert f(False) == 0\n",
    )
    .unwrap();
    let run = |target: &str| {
        let config = RunConfig {
            id: "t".into(),
            name: "pytest".into(),
            kind: "pytest".into(),
            command: "python3".into(),
            args: vec!["-m".into(), "pytest".into(), "-q".into(), target.into()],
            cwd: Some(root.clone().into()),
            env: Default::default(),
            detected: true,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let out = tempfile::tempdir().unwrap();
        let CoveragePrepared::Ready { launch, report, .. } = prepare(&root, &config, out.path()) else {
            panic!("not ready")
        };
        let run =
            Command::new(&launch.command).args(&launch.args).envs(&launch.env).current_dir(&root).output().unwrap();
        assert!(run.status.success(), "{run:?}");
        collect(&report).unwrap()
    };
    let suite = run("test_app.py");
    let ids = |line| suite.covering_tests(&app, line).map(|t| t.id.as_str()).collect::<Vec<_>>();
    assert_eq!(ids(1), ["test_app.py::test_one", "test_app.py::test_zero"]);
    assert_eq!(ids(2), ["test_app.py::test_one"]);
    assert_eq!(ids(3), ["test_app.py::test_zero"]);
    assert_eq!(suite.tests[0].source.0, tests);
    assert_eq!(suite.tests[0].line, 1);
    assert!(suite.files.iter().all(|f| !f.path.0.ends_with("_openidea_pytest_contexts.py")));
    let suite = run("test_app.py::test_zero");
    assert_eq!(suite.covering_tests(&app, 1).count(), 1);
    assert_eq!(suite.covering_tests(&app, 2).count(), 0);
}
