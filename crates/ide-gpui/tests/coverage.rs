//! The Coverage tool window and editor stripes from an imported JaCoCo report: the tree with line and branch
//! percentages, Enter on a file opens it, the open editor gets green / yellow / red stripes, and Hide Coverage takes
//! them away until Show Coverage.

mod common;

use common::{Rig, rig_with};
use gpui_kit::component::input::RopeExt as _;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::coverage::{CoveragePanel, LineState};
use ide_gpui::editor::DocView;
use ide_gpui::workspace::ToolId;
use std::time::Duration;

const PRICES: &str = "package shop;\n\npublic class Prices {\n    public int total(int a) {\n        if (a > 0) return a;\n        return 0;\n    }\n}\n";
const REPORT: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><!DOCTYPE report PUBLIC "-//JACOCO//DTD Report 1.1//EN" "report.dtd"><report name="shop"><sessioninfo id="s" start="1" dump="2"/><package name="shop"><class name="shop/Prices" sourcefilename="Prices.java"/><sourcefile name="Prices.java"><line nr="3" mi="0" ci="3" mb="0" cb="0"/><line nr="5" mi="0" ci="4" mb="1" cb="1"/><line nr="6" mi="2" ci="0" mb="0" cb="0"/><counter type="LINE" missed="1" covered="2"/></sourcefile></package></report>"#;

fn wait_for(rig: &mut Rig, what: &str, done: impl Fn(&mut Rig) -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(30);
    while !done(rig) {
        assert!(std::time::Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn stripes(rig: &Rig, view: &Entity<DocView>) -> Vec<(u32, LineState)> {
    view.read_with(&rig.cx, |v, cx| {
        let text = v.state.read(cx).text().clone();
        let rows = |offset: usize| text.offset_to_point(offset).row as u32;
        v.decor.coverage_stripes(cx).into_iter().map(|(r, s)| (rows(r.start), s)).collect()
    })
}

#[gpui_kit::test]
fn an_imported_report_fills_the_window_and_stripes_the_editor(cx: &mut TestAppContext) {
    let report = "build/reports/jacoco/test/jacocoTestReport.xml";
    let mut rig = rig_with(cx, &[("src/main/java/shop/Prices.java", PRICES.as_bytes()), (report, REPORT.as_bytes())]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let panel: Entity<CoveragePanel> = rig.ws.read_with(&rig.cx, |w, _| w.coverage());
    assert!(panel.read_with(&rig.cx, |p, _| p.active().is_none()));

    // Import while no editor is open; the window shows the module's source folder and the file.
    let path = rig.project().join(report);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Coverage, cx)));
    panel.update(&mut rig.cx, |p, cx| p.import(path, cx));
    let p = panel.clone();
    wait_for(&mut rig, "the suite", |r| p.read_with(&r.cx, |p, _| p.active().is_some() || p.error().is_some()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.error().map(str::to_owned)), None);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.open_right()), Some(ToolId::Coverage));
    let (name, runner, branches) = panel.read_with(&rig.cx, |p, _| {
        let s = p.active().unwrap();
        (s.name.clone(), s.data.runner.clone(), s.data.has_branches)
    });
    assert_eq!((name.as_str(), runner.as_str(), branches), ("jacocoTestReport.xml", "JaCoCo", true));
    let rows = panel.read_with(&rig.cx, |p, _| p.visible_rows());
    let shown: Vec<_> = rows
        .iter()
        .map(|r| (r.depth, r.name.as_str(), ide_gpui::coverage::format_percent(r.lines.0, r.lines.1)))
        .collect();
    assert_eq!(shown, [(0, "src/main/java/shop", "66% (2/3)".to_owned()), (1, "Prices.java", "66% (2/3)".to_owned())]);
    assert_eq!(ide_gpui::coverage::format_percent(rows[1].branches.0, rows[1].branches.1), "50% (1/2)");

    // Down twice and Enter: the file opens with a stripe on each reported line.
    panel.update_in(&mut rig.cx, |p, window, cx| window.focus(p.focus_handle(), cx));
    rig.cx.simulate_keystrokes("down down enter");
    let ws = rig.ws.clone();
    wait_for(&mut rig, "the editor", |r| {
        ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("Prices.java")))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let v = view.clone();
    wait_for(&mut rig, "the stripes", |r| !stripes(r, &v).is_empty());
    let expected = [(2, LineState::Covered), (4, LineState::Partial), (5, LineState::Uncovered)];
    assert_eq!(stripes(&rig, &view), expected);

    // Split Right shows the file twice: the second view gets the stripes too.
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    editors.update(&mut rig.cx, |a, cx| a.split(ide_gpui::groups::Dir::Row, false, cx));
    let e = editors.clone();
    wait_for(&mut rig, "the second view", |r| e.read_with(&r.cx, |a, _| a.shown().iter().any(|v| *v != view)));
    let second = editors.read_with(&rig.cx, |a, _| a.shown().into_iter().find(|v| *v != view)).unwrap();
    let s = second.clone();
    wait_for(&mut rig, "the stripes of the second view", |r| !stripes(r, &s).is_empty());
    assert_eq!(stripes(&rig, &second), expected);

    // Hide Coverage clears them; Show Coverage brings them back.
    rig.cx.dispatch_action(ide_gpui::coverage::HideCoverage);
    rig.cx.run_until_parked();
    assert!(!panel.read_with(&rig.cx, |p, _| p.visible()));
    assert_eq!(stripes(&rig, &view), []);
    rig.cx.dispatch_action(ide_gpui::coverage::ShowCoverage);
    rig.cx.run_until_parked();
    assert_eq!(stripes(&rig, &view), expected);

    // Closing the suite clears the editor too.
    let id = panel.read_with(&rig.cx, |p, _| p.active().unwrap().id);
    panel.update(&mut rig.cx, |p, cx| p.close_suite(id, cx));
    assert_eq!(stripes(&rig, &view), []);
}

#[gpui_kit::test]
fn the_tree_follows_the_editor_and_opens_files_with_one_click(cx: &mut TestAppContext) {
    use ide_coverage::{CoverageSuite, FileCoverage};
    let mut rig = rig_with(cx, &[("a/one.py", b"x = 1\n"), ("a/deep/two.py", b"y = 2\n"), ("b/three.py", b"z = 3\n")]);
    rig.trust();
    let root = rig.project().to_path_buf();
    let file = |rel: &str| FileCoverage {
        path: root.join(rel).into(),
        lines: vec![],
        lines_total: 1,
        lines_covered: 1,
        branches_total: 0,
        branches_covered: 0,
    };
    let files = ["a/one.py", "a/deep/two.py", "b/three.py"].map(file).to_vec();
    let suite = CoverageSuite { runner: "coverage.py".into(), has_branches: false, files, tests: vec![] };
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.coverage());
    panel.update(&mut rig.cx, |p, cx| p.add_suite("run".into(), suite, cx));
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    let active = |rig: &Rig| rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).path.clone()));
    let selected = |rig: &Rig| panel.read_with(&rig.cx, |p, _| p.selected().map(std::path::Path::to_path_buf));

    // Off by default: opening a file leaves the tree alone, selecting one opens nothing.
    let two = root.join("a/deep/two.py");
    editors.update_in(&mut rig.cx, |e, window, cx| e.open(two.clone(), None, window, cx));
    wait_for(&mut rig, "the first editor", |r| active(r).as_ref() == Some(&two));
    assert_eq!(selected(&rig), None);

    // Always Select Opened File takes the active file at once, opening its folder.
    panel.update(&mut rig.cx, |p, cx| p.toggle_select_opened(cx));
    assert_eq!(selected(&rig).as_ref(), Some(&two));
    assert!(panel.read_with(&rig.cx, |p, _| p.visible_rows().iter().any(|r| r.path == two)));
    let three = root.join("b/three.py");
    editors.update_in(&mut rig.cx, |e, window, cx| e.open(three.clone(), None, window, cx));
    wait_for(&mut rig, "the selection of the opened file", |r| selected(r).as_ref() == Some(&three));

    // Navigate with Single Click: moving the selection opens the file and keeps the focus in the tree.
    panel.update(&mut rig.cx, |p, cx| p.toggle_single_click(cx));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Coverage, cx)));
    panel.update_in(&mut rig.cx, |p, window, cx| {
        p.select(root.join("a/deep"), cx);
        window.focus(p.focus_handle(), cx)
    });
    rig.cx.simulate_keystrokes("down");
    wait_for(&mut rig, "the editor of the selected file", |r| active(r).as_ref() == Some(&two));
    assert_eq!(selected(&rig).as_ref(), Some(&two));
    assert!(panel.update_in(&mut rig.cx, |p, window, _| p.focus_handle().is_focused(window)));
}

/// A stand-in `python3` without coverage.py until `-m pip install coverage` ran; `-m coverage lcov` then writes a
/// report that covers line 1 of `main.py`.
#[cfg(unix)]
const FAKE_PYTHON: &str = r#"#!/bin/sh
here=$(dirname "$0")
case "$*" in
  "-m pip install coverage") echo installed > "$here/installed"; echo "Successfully installed coverage"; exit 0 ;;
  "-m coverage --version") [ -f "$here/installed" ] || exit 1; echo "Coverage.py 7"; exit 0 ;;
  "-m coverage run --branch main.py") [ -f "$here/installed" ] || exit 1; echo ran >> "$here/runs"; exit 0 ;;
  "-m coverage lcov"*)
    for last; do :; done
    printf 'SF:main.py\nDA:1,1\nDA:2,0\nLF:2\nLH:1\nend_of_record\n' > "$last"; exit 0 ;;
esac
echo "unexpected: $*" >&2
exit 2
"#;

#[cfg(unix)]
#[gpui_kit::test]
fn a_missing_coverage_tool_is_installed_from_its_balloon_and_the_run_goes_on(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("main.py", b"print(1)\nprint(2)\n")]);
    rig.trust();
    let bin = rig.project().join("fakebin");
    std::fs::create_dir_all(&bin).unwrap();
    let python = bin.join("python3");
    std::fs::write(&python, FAKE_PYTHON).unwrap();
    ide_core::script::make_executable(&python);
    let config = ide_run::RunConfig {
        id: "main".into(),
        name: "main".into(),
        kind: "python".into(),
        command: python.to_string_lossy().into_owned(),
        args: vec!["main.py".into()],
        cwd: Some(rig.project().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| ide_gpui::coverage::run(w, config, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    // Other notifications such as file watcher warnings may arrive first.
    let offer = "coverage is not installed.";
    wait_for(&mut rig, "the install offer", |r| {
        o.read_with(&r.cx, |o, _| o.log().iter().any(|entry| entry.text.starts_with(offer)))
    });
    let (id, text, labels) = overlay.read_with(&rig.cx, |o, _| {
        let entry = o.log().iter().rev().find(|entry| entry.text.starts_with(offer)).unwrap();
        (entry.id, entry.text.clone(), entry.actions.iter().map(|a| a.0).collect::<Vec<_>>())
    });
    assert!(text.starts_with("coverage is not installed."), "{text}");
    assert!(text.ends_with(&format!("Install runs: {} -m pip install coverage", python.display())), "{text}");
    assert_eq!(labels, ["Install"]);

    let take = overlay.update(&mut rig.cx, |o, _| o.take_action(id, 0)).expect("the Install action");
    rig.cx.update(|window, cx| take(window, cx));
    let panel: Entity<CoveragePanel> = rig.ws.read_with(&rig.cx, |w, _| w.coverage());
    let p = panel.clone();
    wait_for(&mut rig, "the suite of the run after the install", |r| p.read_with(&r.cx, |p, _| p.active().is_some()));
    assert!(bin.join("installed").is_file());
    assert_eq!(std::fs::read_to_string(bin.join("runs")).unwrap(), "ran\n", "the run went on once");
    let (name, lines) = panel.read_with(&rig.cx, |p, _| {
        let s = p.active().unwrap();
        (s.name.clone(), s.data.files.iter().map(|f| (f.lines_covered, f.lines_total)).collect::<Vec<_>>())
    });
    assert_eq!((name.as_str(), lines), ("main", vec![(1, 2)]));
}

/// A gutter target names a bare `python3`: its coverage runs on the project's interpreter, as its plain run does.
#[cfg(unix)]
#[gpui_kit::test]
fn a_bare_python_runs_with_coverage_on_the_projects_interpreter(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("main.py", b"print(1)\nprint(2)\n"), (".venv/pyvenv.cfg", b"home = /usr/bin\n")]);
    rig.trust();
    let bin = rig.project().join(".venv/bin");
    std::fs::create_dir_all(&bin).unwrap();
    for name in ["python", "python3"] {
        std::fs::write(bin.join(name), FAKE_PYTHON).unwrap();
        ide_core::script::make_executable(&bin.join(name));
    }
    std::fs::write(bin.join("installed"), "").unwrap();
    let config = ide_run::RunConfig {
        id: "gutter:main.py:main".into(),
        name: "main.py".into(),
        kind: "python".into(),
        command: "python3".into(),
        args: vec!["main.py".into()],
        cwd: Some(rig.project().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| ide_gpui::coverage::run(w, config, cx)));
    let panel: Entity<CoveragePanel> = rig.ws.read_with(&rig.cx, |w, _| w.coverage());
    wait_for(&mut rig, "the suite", |r| panel.read_with(&r.cx, |p, _| p.active().is_some()));
    assert_eq!(std::fs::read_to_string(bin.join("runs")).unwrap(), "ran\n");
}

#[gpui_kit::test]
fn covering_tests_open_the_test_definition_and_new_suites_replace_the_list(cx: &mut TestAppContext) {
    use ide_coverage::{CoverageSuite, CoveringTest, FileCoverage, LineCoverage, TestLines};
    let mut rig = rig_with(
        cx,
        &[("app.py", b"answer = 42\n"), ("test_app.py", b"import app\ndef test_answer(): assert app.answer == 42\n")],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let app = rig.project().join("app.py");
    let test = rig.project().join("test_app.py");
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.coverage());
    let suite = CoverageSuite {
        runner: "coverage.py".into(),
        has_branches: false,
        files: vec![FileCoverage {
            path: app.clone().into(),
            lines: vec![LineCoverage { line: 0, hits: 1, branches_total: 0, branches_covered: 0 }],
            lines_total: 1,
            lines_covered: 1,
            branches_total: 0,
            branches_covered: 0,
        }],
        tests: vec![CoveringTest {
            id: "test_app.py::test_answer".into(),
            source: test.clone().into(),
            line: 1,
            files: vec![TestLines { path: app.clone().into(), lines: vec![0] }],
        }],
    };
    let ws = rig.ws.clone();
    panel.update(&mut rig.cx, |p, cx| p.add_suite("first".into(), suite.clone(), cx));
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(app.clone(), None, window, cx)));
    wait_for(&mut rig, "the covered line", |r| {
        ws.read_with(&r.cx, |w, cx| {
            w.active_editor(cx).is_some_and(|view| ide_gpui::coverage::covered_stripe(view.read(cx), 0, cx).is_some())
        })
    });
    rig.cx.dispatch_action(ide_gpui::coverage::ShowCoveringTests);
    rig.until("the test list", |cx| cx.debug_bounds("cov-test-0").is_some());
    let at = rig.cx.debug_bounds("cov-test-0").unwrap().center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::default());
    wait_for(&mut rig, "the test source at its definition", |r| {
        ws.read_with(&r.cx, |w, cx| {
            w.active_editor(cx).is_some_and(|view| view.read(cx).path == test && view.read(cx).cursor(cx).line == 1)
        })
    });
    panel
        .update(&mut rig.cx, |p, cx| p.add_suite("aggregate".into(), CoverageSuite { tests: Vec::new(), ..suite }, cx));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("cov-test-0").is_none());
    panel.update(&mut rig.cx, |p, cx| p.show_covering_tests(&app, 0, cx));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("cov-tests-unavailable").is_some());
    assert!(rig.cx.debug_bounds("cov-test-0").is_none());
}

fn covered(path: std::path::PathBuf, covered: u32) -> ide_coverage::FileCoverage {
    ide_coverage::FileCoverage {
        path: path.into(),
        lines: Vec::new(),
        lines_covered: covered,
        lines_total: 4,
        branches_covered: 0,
        branches_total: 0,
    }
}

#[gpui_kit::test]
fn the_toolbar_filters_hide_covered_and_unmodified_files(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[("done.rs", b"one\n"), ("half.rs", b"one\n"), ("old.rs", b"one\n")];
    let mut rig = common::rig_prepared(cx, files, false, |root| {
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "first"],
        ] {
            common::git_cli(root, args);
        }
        std::fs::write(root.join("done.rs"), "two\n").unwrap();
        std::fs::write(root.join("half.rs"), "two\n").unwrap();
    });
    rig.trust();
    let panel: Entity<CoveragePanel> = rig.ws.read_with(&rig.cx, |w, _| w.coverage());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Coverage, cx)));
    let root = rig.project();
    let suite = ide_coverage::CoverageSuite {
        runner: "t".into(),
        has_branches: false,
        files: vec![
            covered(root.join("done.rs"), 4),
            covered(root.join("half.rs"), 2),
            covered(root.join("old.rs"), 1),
        ],
        tests: Vec::new(),
    };
    panel.update(&mut rig.cx, |p, cx| p.add_suite("tests".into(), suite, cx));
    let names = |rig: &Rig| -> Vec<String> {
        panel.read_with(&rig.cx, |p, _| p.visible_rows().into_iter().map(|r| r.name).collect())
    };
    let click = |rig: &mut Rig, id: &'static str| {
        rig.cx.run_until_parked();
        let before = rig.cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"));
        rig.cx.simulate_click(before.center(), gpui_kit::Modifiers::default());
        rig.cx.run_until_parked();
        let window = rig.cx.update(|window, _| window.viewport_size());
        let over = rig.ws.read_with(&rig.cx, |w, cx| {
            w.overlay().read(cx).balloons().iter().map(|b| b.text.to_string()).collect::<Vec<_>>()
        });
        eprintln!("clicked {id} at {before:?}, now {:?}, in {window:?}, under {over:?}", rig.cx.debug_bounds(id));
    };
    let ws = rig.ws.clone();
    wait_for(&mut rig, "the local changes", |r| ws.read_with(&r.cx, |w, cx| w.git(cx).read(cx).changes.len() == 2));
    assert_eq!(names(&rig), ["done.rs", "half.rs", "old.rs"]);
    click(&mut rig, "coverage-only-modified");
    assert_eq!(names(&rig), ["done.rs", "half.rs"]);
    click(&mut rig, "coverage-hide-covered");
    assert_eq!(names(&rig), ["half.rs"]);
    click(&mut rig, "coverage-only-modified");
    assert_eq!(names(&rig), ["half.rs", "old.rs"]);
}
