//! JavaScript through the real `node`: Run Context Configuration of a file, and the test runners (node:test, Mocha,
//! Jasmine, Jest, Vitest) on the fixtures. Skipped when `node`, or a fixture's `npm install`, is missing.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::run::{ConfigForm, Run};

fn has(tool: &str) -> bool {
    std::process::Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn open(rig: &mut Rig, name: &str) {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn output(rig: &Rig, run: &Entity<Run>) -> String {
    run.read_with(&rig.cx, |r, cx| r.view(0).map(|v| v.read(cx).text()).unwrap_or_default())
}

#[gpui_kit::test]
fn a_missing_javascript_debugger_offers_install_and_retry(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("js-debug-adapter", std::path::Path::new("/")).is_some() {
        return eprintln!("skipped: js-debug-adapter is installed");
    }
    let mut rig = rig_with(cx, &[("app.js", b"console.log('hello');")]);
    rig.trust();
    let file = rig.project().join("app.js");
    let target = ide_gpui::targets::script("app.js").unwrap();
    let config = ide_gpui::targets::config(&target, &file, "app.js").unwrap();
    let debugger = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| debugger.update(cx, |d, cx| d.start_with(Some(config), cx)));
    rig.until("the missing adapter", |cx| {
        debugger.read_with(cx, |d, _| d.missing().is_some() || d.message().is_some() || d.is_live())
    });
    debugger.read_with(&rig.cx, |d, _| {
        let missing = d.missing().unwrap_or_else(|| panic!("expected an install offer, got {:?}", d.message()));
        assert_eq!(missing.tool, "js-debug");
        if has("curl") {
            assert!(missing.can_install && missing.note.contains("retry"));
        } else {
            assert!(!missing.can_install && missing.note.contains("curl"), "{}", missing.note);
        }
        assert!(!missing.installing && missing.progress.is_none() && d.sessions().is_empty());
    });
}

/// The install itself needs the network (js-debug comes from the GitHub release API and no override exists), so this
/// ends it by hand and checks what the debugger does next: retry the offered configuration, or only show the error, or,
/// after another project was opened, only say it is installed.
#[gpui_kit::test]
fn a_finished_js_debug_install_retries_the_offered_configuration_only_in_its_project(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.js", b"console.log('hello');")]);
    rig.trust();
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    let file = rig.project().join("app.js");
    let config = ide_gpui::targets::config(&ide_gpui::targets::script("app.js").unwrap(), &file, "app.js").unwrap();
    let debugger = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    let finish = |rig: &mut Rig, root: std::path::PathBuf, result: Result<(), String>| {
        let (debugger, config) = (debugger.clone(), config.clone());
        rig.cx.update(|_, cx| debugger.update(cx, |d, cx| d.finish_install_for_test((root, config), result, cx)));
    };
    // A retry that ran: a live session, or the offer made again (no error, not installing, the install hint). A
    // failed start only leaves a message.
    let started = |cx: &mut gpui_kit::VisualTestContext| {
        debugger.read_with(cx, |d, _| {
            d.is_live()
                || d.message().is_none()
                    && d.missing().is_some_and(|m| {
                        m.error.is_none()
                            && !m.installing
                            && (m.note.contains("retry") || (!m.can_install && m.note.contains("curl")))
                    })
        })
    };
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());

    finish(&mut rig, root.clone(), Err("offline".into()));
    for _ in 0..100 {
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    debugger.read_with(&rig.cx, |d, _| {
        let missing = d.missing().expect("the offer stays");
        assert_eq!(missing.error.as_deref(), Some("offline"));
        assert!(!missing.installing && d.message().is_none() && !d.is_live());
    });

    let elsewhere = rig.dir.path().join("elsewhere");
    finish(&mut rig, elsewhere, Ok(()));
    for _ in 0..100 {
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!started(&mut rig.cx), "another project's configuration is not started");
    let told = overlay
        .read_with(&rig.cx, |o, _| o.log().iter().any(|e| e.text == "js-debug installed. Press Debug to start."));
    assert!(told, "the install is only announced");

    finish(&mut rig, root, Ok(()));
    assert!(debugger.read_with(&rig.cx, |d, _| d.missing().is_none()), "the offer is gone");
    rig.until("the retry", started);
}

#[gpui_kit::test]
fn ctrl_shift_r_runs_the_javascript_file_with_node_from_its_package(cx: &mut TestAppContext) {
    if !has("node") {
        eprintln!("skipped: no node on PATH");
        return;
    }
    let files: &[(&str, &[u8])] = &[
        ("web/package.json", br#"{"name": "web", "type": "module"}"#),
        (
            "web/src/main.js",
            b"import { basename } from 'node:path';\nconsole.log(`hello from ${basename(process.cwd())}`);\nprocess.exit(4);\n",
        ),
    ];
    let mut rig = rig_with(cx, files);
    rig.trust();
    open(&mut rig, "web/src/main.js");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let target = view.read_with(&rig.cx, |v, cx| v.context_target(cx)).expect("the file is runnable");
    assert_eq!(ide_gpui::targets::title(&target), "Run 'main.js'");

    rig.cx.simulate_keystrokes("ctrl-shift-f10");
    let run = run(&rig);
    let r = run.clone();
    rig.until("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some()));
    assert_eq!(run.read_with(&rig.cx, |r, _| r.exit_code(0).unwrap()), Some(4));
    let shown = output(&rig, &run);
    assert!(shown.contains("hello from web"), "runs from the package folder: {shown}");
}

#[gpui_kit::test]
fn a_package_json_script_runs_from_its_line_as_the_detected_configuration(cx: &mut TestAppContext) {
    if !has("npm") {
        eprintln!("skipped: no npm on PATH");
        return;
    }
    let package = "{\n  \"name\": \"web\",\n  \"scripts\": {\n    \"hello\": \"node -e \\\"console.log('hi from ' + process.cwd().split('/').pop())\\\"\",\n    \"fail\": \"exit 3\"\n  }\n}\n";
    let files: &[(&str, &[u8])] =
        &[("package.json", br#"{"name": "top", "private": true}"#), ("web/package.json", package.as_bytes())];
    let mut rig = rig_with(cx, files);
    rig.trust();
    let run = run(&rig);
    let r = run.clone();
    rig.until("the detected scripts", |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| c.id == "npm:web:hello")));
    open(&mut rig, "web/package.json");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let v = view.clone();
    rig.until("the script icons", |cx| v.read_with(cx, |v, _| v.decor.marks.run_rows().len() == 2));
    assert_eq!(view.read_with(&rig.cx, |v, _| v.decor.marks.run_rows()), [3, 4]);

    // The caret on the `hello` line: Run Context Configuration runs that script.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = package.find("\"hello\"").unwrap();
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(at..at, cx)));
    let target = view.read_with(&rig.cx, |v, cx| v.context_target(cx)).unwrap();
    assert_eq!(ide_gpui::targets::title(&target), "Run 'hello'");
    rig.cx.simulate_keystrokes("ctrl-shift-f10");
    let r = run.clone();
    rig.until("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some()));
    let shown = output(&rig, &run);
    assert!(shown.contains("hi from web"), "runs in the package folder: {shown}");
    let name = run.read_with(&rig.cx, |r, _| r.tab_config(0).map(|c| (c.id.clone(), c.name.clone())));
    assert_eq!(name, Some(("npm:web:hello".into(), "web: npm run hello".into())), "the detected configuration ran");
    let v = view.clone();
    rig.until("the passed icon", |cx| {
        v.read_with(cx, |v, _| v.decor.marks.run_state(3) == Some(ide_gpui::testtree::Status::Passed))
    });
}

/// The files of `fixtures/<name>` (without `node_modules`), for `rig_with`.
fn fixture(name: &str) -> Vec<(String, Vec<u8>)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name);
    let mut out = Vec::new();
    let mut dirs = vec![root.clone()];
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() {
                if e.file_name() != "node_modules" {
                    dirs.push(path);
                }
            } else {
                let rel = path.strip_prefix(&root).unwrap().to_string_lossy().into_owned();
                out.push((rel, std::fs::read(&path).unwrap()));
            }
        }
    }
    out
}

fn rig_of(cx: &mut TestAppContext, name: &str) -> Rig {
    let files = fixture(name);
    let files: Vec<(&str, &[u8])> = files.iter().map(|(p, b)| (p.as_str(), b.as_slice())).collect();
    let mut rig = rig_with(cx, &files);
    let modules =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name).join("node_modules");
    if modules.is_dir() {
        common::dir_link(&modules, &rig.project().join("node_modules"));
    }
    rig.trust();
    rig
}

fn tab_of(rig: &Rig, run: &Entity<Run>, id: &str) -> Option<usize> {
    run.read_with(&rig.cx, |r, _| (0..).map_while(|i| r.tab_config(i)).position(|c| c.id == id))
}

/// The detected `npm run test` of the fixture, failing on purpose (`OPENIDEA_FAIL`), started from the run list:
/// its tab.
fn run_failing_tests(rig: &mut Rig, run: &Entity<Run>) -> usize {
    run_failing(rig, run, "npm:test")
}

/// The detected configuration `id`, failing on purpose (`OPENIDEA_FAIL`), started from the run list: its tab.
fn run_failing(rig: &mut Rig, run: &Entity<Run>, id: &str) -> usize {
    let r = run.clone();
    rig.until("the detected test script", |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| c.id == id)));
    let mut config = run.read_with(&rig.cx, |r, _| r.configs().iter().find(|c| c.id == id).unwrap().clone());
    config.env.insert("OPENIDEA_FAIL".into(), "1".into());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    rig.cx.run_until_parked();
    let tab = tab_of(rig, run, id).expect("the run's tab");
    let r = run.clone();
    rig.until("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(tab).is_some()));
    rig.cx.run_until_parked();
    tab
}

fn tree(rig: &Rig, run: &Entity<Run>, tab: usize) -> Entity<ide_gpui::testtree::TestPanel> {
    run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"))
}

fn names(rig: &Rig, panel: &Entity<ide_gpui::testtree::TestPanel>) -> Vec<(String, usize)> {
    panel.read_with(&rig.cx, |p, _| p.row_names())
}

fn click(rig: &mut Rig, id: &str, count: usize) {
    let selector: &'static str = Box::leak(id.to_owned().into_boxed_str());
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {id}")).center();
    for count in 1..=count {
        let (button, modifiers) = (gpui_kit::MouseButton::Left, Default::default());
        rig.cx.simulate_event(gpui_kit::MouseDownEvent {
            position: at,
            button,
            modifiers,
            click_count: count,
            first_mouse: false,
        });
        rig.cx.simulate_event(gpui_kit::MouseUpEvent { position: at, button, modifiers, click_count: count });
    }
    rig.cx.run_until_parked();
}

/// A double click on a test row opens its file at the declaration: the file is the active one and the caret is on the
/// line (the jump is deferred, so a file that is open already is waited for too).
fn opens_at(rig: &mut Rig, row: &str, file: &str, line: u32) {
    click(rig, row, 2);
    let ws = rig.ws.clone();
    let file = file.to_owned();
    rig.until("the caret on the test's line", |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).active().is_some_and(|v| {
                let v = v.read(cx);
                let s = v.state.read(cx);
                v.path.ends_with(&file) && s.text().to_string()[..s.cursor()].matches('\n').count() as u32 == line - 1
            })
        })
    });
}

#[gpui_kit::test]
fn node_test_results_fill_the_tree_and_rerun_failed_runs_only_the_failed_test(cx: &mut TestAppContext) {
    if !has("npm") {
        eprintln!("skipped: no npm on PATH");
        return;
    }
    let mut rig = rig_of(cx, "node-test-app");
    let run = run(&rig);
    let tab = run_failing_tests(&mut rig, &run);
    let panel = tree(&rig, &run, tab);
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed), (4, 1), "{counts:?}");
    let failed = "intentionally fails (set OPENIDEA_FAIL=1)";
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.failed()), [["test/inventory.test.js", "inventory", failed]]);
    let shown: Vec<String> = names(&rig, &panel).into_iter().map(|r| r.0).collect();
    assert_eq!(shown, ["test/inventory.test.js", "inventory", failed], "the failed test under its file and suite");
    rig.ws.update_in(&mut rig.cx, |w, _, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx));
    rig.cx.run_until_parked();
    click(&mut rig, &format!("test-row-{failed}"), 1);
    let out = panel.read_with(&rig.cx, |p, _| p.selected_output().unwrap());
    assert!(out.iter().any(|l| l.contains("1 !== 2")), "the failure's message: {out:?}");
    let console = output(&rig, &run);
    assert!(console.contains("intentionally fails") && !console.contains("@@openidea"), "{console}");
    opens_at(&mut rig, &format!("test-row-{failed}"), "test/inventory.test.js", 20);

    click(&mut rig, "tests-rerun-failed", 1);
    let r = run.clone();
    rig.until("the rerun", |cx| r.read_with(cx, |r, _| r.exit_code(tab).is_some_and(|c| c.is_some())));
    let config = run.read_with(&rig.cx, |r, _| r.tab_config(tab).cloned().unwrap());
    assert_eq!(config.command, "node");
    assert_eq!(
        config.args,
        [
            "--test",
            r#"--test-name-pattern=^(?:intentionally fails \(set OPENIDEA_FAIL=1\))$"#,
            "test/inventory.test.js"
        ]
    );
    assert!(!config.env["NODE_OPTIONS"].contains("--test-name-pattern"));
    let panel = tree(&rig, &run, tab);
    let p = panel.clone();
    rig.until("the rerun's tree", |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed), (0, 1), "only the failed test ran: {counts:?}");
}

#[gpui_kit::test]
fn a_mocha_test_runs_alone_from_its_line_and_rerun_failed_greps_the_failed_test(cx: &mut TestAppContext) {
    let modules =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mocha-app/node_modules/.bin/mocha");
    if !has("npm") || !modules.exists() {
        eprintln!("skipped: no npm, or no Mocha in fixtures/mocha-app (npm install there)");
        return;
    }
    let mut rig = rig_of(cx, "mocha-app");
    let run = run(&rig);
    open(&mut rig, "test/pricing.spec.js");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let v = view.clone();
    rig.until("the test icons", |cx| v.read_with(cx, |v, _| v.decor.marks.run_rows().len() == 8));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let text = std::fs::read_to_string(rig.project().join("test/pricing.spec.js")).unwrap();
    let at = text.find("it(\"rejects").unwrap();
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(at..at, cx)));
    let target = view.read_with(&rig.cx, |v, cx| v.context_target(cx)).unwrap();
    assert_eq!(ide_gpui::targets::title(&target), "Run 'pricing > withTax > rejects a negative rate'");
    rig.cx.simulate_keystrokes("ctrl-shift-f10");
    let r = run.clone();
    rig.until("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some_and(|c| c.is_some())));
    let config = run.read_with(&rig.cx, |r, _| r.tab_config(0).cloned().unwrap());
    assert_eq!(config.command, "npx");
    assert_eq!(config.args, ["mocha", "test/pricing.spec.js", "--grep", "^pricing withTax rejects a negative rate$"]);
    let panel = tree(&rig, &run, 0);
    let p = panel.clone();
    rig.until("the result", |cx| p.read_with(cx, |p, _| p.counts().passed == 1));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed, counts.skipped), (1, 0, 0), "only that test ran: {counts:?}");
    let v = view.clone();
    rig.until("the passed icon", |cx| {
        v.read_with(cx, |v, _| v.decor.marks.run_state(9) == Some(ide_gpui::testtree::Status::Passed))
    });

    let tab = run_failing_tests(&mut rig, &run);
    let panel = tree(&rig, &run, tab);
    let p = panel.clone();
    rig.until("the failed test", |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let failed = "intentionally fails (set OPENIDEA_FAIL=1)";
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.failed()), [["test/pricing.spec.js", "pricing", failed]]);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.counts().passed), 4);
    rig.ws.update_in(&mut rig.cx, |w, _, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx));
    rig.cx.run_until_parked();
    click(&mut rig, &format!("test-row-{failed}"), 1);
    let out = panel.read_with(&rig.cx, |p, _| p.selected_output().unwrap());
    assert!(out.iter().any(|l| l.contains("11 !== 11.5")), "the failure's message: {out:?}");
    opens_at(&mut rig, &format!("test-row-{failed}"), "test/pricing.spec.js", 25);

    click(&mut rig, "tests-rerun-failed", 1);
    let r = run.clone();
    rig.until("the rerun", |cx| r.read_with(cx, |r, _| r.exit_code(tab).is_some_and(|c| c.is_some())));
    let config = run.read_with(&rig.cx, |r, _| r.tab_config(tab).cloned().unwrap());
    let grep = r"^(?:pricing intentionally fails \(set OPENIDEA_FAIL=1\))$";
    assert_eq!(config.args, ["run", "test", "--", "test/pricing.spec.js", "--grep", grep]);
    let panel = tree(&rig, &run, tab);
    let p = panel.clone();
    rig.until("the rerun's tree", |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.counts().passed), 0, "only the failed test ran");
}

/// Whether `fixtures/<fixture>` has `bin` installed (`npm install` there) and npm is on PATH.
fn installed(fixture: &str, bin: &str) -> bool {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(fixture);
    has("npm") && root.join("node_modules/.bin").join(bin).exists()
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

/// Clicks Rerun Failed Tests of the shown tree and waits for the rerun's tree to have its failed test: the rerun's
/// configuration.
fn rerun_failed(rig: &mut Rig, run: &Entity<Run>, tab: usize) -> ide_run::RunConfig {
    click(rig, "tests-rerun-failed", 1);
    let r = run.clone();
    rig.until("the rerun", |cx| r.read_with(cx, |r, _| r.exit_code(tab).is_some_and(|c| c.is_some())));
    let panel = tree(rig, run, tab);
    let p = panel.clone();
    rig.until("the rerun's tree", |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    run.read_with(&rig.cx, |r, _| r.tab_config(tab).cloned().unwrap())
}

#[gpui_kit::test]
fn update_snapshots_rewrites_only_the_failed_jest_snapshot_once(cx: &mut TestAppContext) {
    if !installed("js-app", "jest") {
        return eprintln!("skipped: no npm, or no Jest in fixtures/js-app (npm install there)");
    }
    let mut rig = rig_of(cx, "js-app");
    let file = rig.project().join("test/inline.test.js");
    let source = r#"test("a (snap)", () => expect("changed").toMatchInlineSnapshot(`"before"`));"#;
    std::fs::write(&file, source).unwrap();
    let run = run(&rig);
    let tab = run_failing_tests(&mut rig, &run);
    let panel = tree(&rig, &run, tab);
    rig.until("both failures", |cx| panel.read_with(cx, |p, _| p.counts().failed == 2));
    rig.ws.update_in(&mut rig.cx, |w, _, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx));
    rig.cx.run_until_parked();
    click(&mut rig, "tests-update-snapshots", 1);
    rig.until("the snapshot update", |cx| run.read_with(cx, |r, _| r.exit_code(tab) == Some(Some(0))));
    assert!(std::fs::read_to_string(&file).unwrap().contains("`\"changed\"`"));
    let config = run.read_with(&rig.cx, |r, _| r.tab_config(tab).unwrap().clone());
    assert!(!config.args.iter().any(|a| a == "-u"), "a normal rerun must not update snapshots");
    let counts = tree(&rig, &run, tab).read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed), (1, 0));
}

#[gpui_kit::test]
fn jest_results_fill_the_tree_and_rerun_failed_runs_only_the_failed_test(cx: &mut TestAppContext) {
    if !installed("js-app", "jest") {
        return eprintln!("skipped: no npm, or no Jest in fixtures/js-app (npm install there)");
    }
    let mut rig = rig_of(cx, "js-app");
    let run = run(&rig);
    let tab = run_failing_tests(&mut rig, &run);
    let panel = tree(&rig, &run, tab);
    let p = panel.clone();
    rig.until("Jest's report", |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed, counts.skipped), (3, 1, 0), "{counts:?}");
    let failed = path(&["test/ledger.test.js", "Ledger", "formatting", "fails on request"]);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.failed()), std::slice::from_ref(&failed));
    let passed = path(&["test/ledger.test.js", "Ledger", "sums the entries"]);
    for test in [&failed, &passed] {
        assert!(panel.read_with(&rig.cx, |p, _| p.duration_of(test)).is_some(), "the duration of {test:?}");
    }
    rig.ws.update_in(&mut rig.cx, |w, _, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx));
    rig.cx.run_until_parked();
    click(&mut rig, "test-row-fails on request", 1);
    let out = panel.read_with(&rig.cx, |p, _| p.selected_output().unwrap());
    assert!(out.iter().any(|l| l.contains("Expected: 2")), "the failure's message: {out:?}");
    let console = output(&rig, &run);
    assert!(console.contains("fails on request") && !console.contains("numFailedTestSuites"), "{console}");
    // Where it failed: the `expect` line.
    opens_at(&mut rig, "test-row-fails on request", "test/ledger.test.js", 21);

    let config = rerun_failed(&mut rig, &run, tab);
    let pattern = "^(?:Ledger formatting fails on request)$";
    let expected = ["run", "test", "--", "--json", "--testLocationInResults", "test/ledger.test.js", "-t", pattern];
    assert_eq!(config.args, expected);
    let counts = tree(&rig, &run, tab).read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed, counts.skipped), (0, 1, 0), "only the failed test ran: {counts:?}");
}

const STOCK: &str = "npm:@warehouse/stock:test";

#[gpui_kit::test]
fn vitest_results_of_a_workspace_member_fill_the_tree_and_rerun_failed_runs_in_the_member(cx: &mut TestAppContext) {
    if !installed("vitest-app", "vitest") {
        return eprintln!("skipped: no npm, or no Vitest in fixtures/vitest-app (npm install there)");
    }
    let mut rig = rig_of(cx, "vitest-app");
    let run = run(&rig);
    let tab = run_failing(&mut rig, &run, STOCK);
    let panel = tree(&rig, &run, tab);
    let p = panel.clone();
    rig.until("Vitest's report", |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed, counts.skipped), (3, 1, 0), "{counts:?}");
    let failed = path(&["test/stock.test.js", "Stock", "shipping", "fails on request"]);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.failed()), std::slice::from_ref(&failed));
    assert!(panel.read_with(&rig.cx, |p, _| p.duration_of(&failed)).is_some(), "the failed test's duration");
    rig.ws.update_in(&mut rig.cx, |w, _, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx));
    rig.cx.run_until_parked();
    click(&mut rig, "test-row-fails on request", 1);
    let out = panel.read_with(&rig.cx, |p, _| p.selected_output().unwrap());
    assert!(out.iter().any(|l| l.contains("expected 1 to be 2")), "the failure's message: {out:?}");
    let console = output(&rig, &run);
    assert!(console.contains("fails on request") && !console.contains("numTotalTestSuites"), "{console}");
    opens_at(&mut rig, "test-row-fails on request", "packages/stock/test/stock.test.js", 20);

    let config = rerun_failed(&mut rig, &run, tab);
    assert!(config.cwd.as_deref().is_some_and(|c| c.ends_with("packages/stock")), "in the member: {:?}", config.cwd);
    let pattern = "^(?:Stock (?:> )?shipping (?:> )?fails on request)$";
    let expected = ["run", "test", "--", "--reporter=default", "--reporter=json", "test/stock.test.js", "-t", pattern];
    assert_eq!(config.args, expected);
    let counts = tree(&rig, &run, tab).read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed, counts.skipped), (0, 1, 0), "only the failed test ran: {counts:?}");
}

#[gpui_kit::test]
fn a_vitest_test_in_a_workspace_member_runs_alone_from_the_member(cx: &mut TestAppContext) {
    if !installed("vitest-app", "vitest") {
        return eprintln!("skipped: no npm, or no Vitest in fixtures/vitest-app (npm install there)");
    }
    let mut rig = rig_of(cx, "vitest-app");
    let run = run(&rig);
    let file = "packages/stock/test/stock.test.js";
    open(&mut rig, file);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let text = std::fs::read_to_string(rig.project().join(file)).unwrap();
    let at = text.find("it(\"ships").unwrap();
    let row = text[..at].matches('\n').count() as u32;
    let v = view.clone();
    rig.until("the test icons", |cx| v.read_with(cx, |v, _| v.decor.marks.run_rows().contains(&row)));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(at..at, cx)));
    let target = view.read_with(&rig.cx, |v, cx| v.context_target(cx)).unwrap();
    assert_eq!(ide_gpui::targets::title(&target), "Run 'Stock > shipping > ships what is there'");
    rig.cx.simulate_keystrokes("ctrl-shift-f10");
    let r = run.clone();
    rig.until("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some_and(|c| c.is_some())));
    let config = run.read_with(&rig.cx, |r, _| r.tab_config(0).cloned().unwrap());
    assert_eq!(config.command, "npx");
    assert_eq!(config.cwd.as_deref(), Some(rig.project().join("packages/stock").as_path()), "from the member");
    let name = "^Stock (?:> )?shipping (?:> )?ships what is there$";
    let expected = ["vitest", "run", "test/stock.test.js", "-t", name, "--reporter=default", "--reporter=json"];
    assert_eq!(config.args, expected);
    let panel = tree(&rig, &run, 0);
    let p = panel.clone();
    rig.until("the result", |cx| p.read_with(cx, |p, _| p.counts().passed == 1));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed, counts.skipped), (1, 0, 0), "only that test: {counts:?}");
    let v = view.clone();
    rig.until("the passed icon", |cx| {
        v.read_with(cx, |v, _| v.decor.marks.run_state(row) == Some(ide_gpui::testtree::Status::Passed))
    });
}

#[gpui_kit::test]
fn a_failing_vitest_test_in_a_ts_file_is_red_in_the_tree_and_the_gutter(cx: &mut TestAppContext) {
    if !installed("ts-app", "vitest") {
        return eprintln!("skipped: no npm, or no Vitest in fixtures/ts-app (npm install there)");
    }
    let mut rig = rig_of(cx, "ts-app");
    let run = run(&rig);
    let tab = run_failing_tests(&mut rig, &run);
    let panel = tree(&rig, &run, tab);
    let p = panel.clone();
    rig.until("Vitest's report", |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let failed = path(&["tests/cart.test.ts", "Cart", "intentionally fails (set OPENIDEA_FAIL=1)"]);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.failed()), std::slice::from_ref(&failed));
    let status = |path: &[&str]| panel.read_with(&rig.cx, |p, _| p.state_of(&self::path(path)));
    use ide_gpui::testtree::Status::{Failed, Passed};
    assert_eq!(status(&failed.iter().map(String::as_str).collect::<Vec<_>>()), Some(Failed));
    assert_eq!(status(&["tests/cart.test.ts", "money", "formats cents"]), Some(Passed));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed), (4, 1), "{counts:?}");
    rig.ws.update_in(&mut rig.cx, |w, _, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx));
    rig.cx.run_until_parked();
    let row = "test-row-intentionally fails (set OPENIDEA_FAIL=1)";
    click(&mut rig, row, 1);
    let out = panel.read_with(&rig.cx, |p, _| p.selected_output().unwrap());
    assert!(out.iter().any(|l| l.contains("expected '$19.99' to be '$19.98'")), "the failure's message: {out:?}");
    opens_at(&mut rig, row, "tests/cart.test.ts", 29);

    // The test's play icon in the editor is the failed one.
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let text = std::fs::read_to_string(rig.project().join("tests/cart.test.ts")).unwrap();
    let line = text[..text.find("it.skipIf").unwrap()].matches('\n').count() as u32;
    let v = view.clone();
    rig.until("the failed icon", |cx| v.read_with(cx, |v, _| v.decor.marks.run_state(line) == Some(Failed)));
}

#[gpui_kit::test]
fn a_jasmine_spec_runs_alone_from_its_line_and_rerun_failed_filters_the_failed_spec(cx: &mut TestAppContext) {
    if !installed("jasmine-app", "jasmine") {
        return eprintln!("skipped: no npm, or no Jasmine in fixtures/jasmine-app (npm install there)");
    }
    let mut rig = rig_of(cx, "jasmine-app");
    let run = run(&rig);
    let file = "spec/cartSpec.js";
    open(&mut rig, file);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let v = view.clone();
    rig.until("the spec icons", |cx| v.read_with(cx, |v, _| v.decor.marks.run_rows().len() == 8));
    let text = std::fs::read_to_string(rig.project().join(file)).unwrap();
    let at = text.find("it(\"rejects").unwrap();
    let row = text[..at].matches('\n').count() as u32;
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(at..at, cx)));
    let target = view.read_with(&rig.cx, |v, cx| v.context_target(cx)).unwrap();
    assert_eq!(ide_gpui::targets::title(&target), "Run 'cart > addItem > rejects a zero quantity'");
    rig.cx.simulate_keystrokes("ctrl-shift-f10");
    let r = run.clone();
    rig.until("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some_and(|c| c.is_some())));
    let config = run.read_with(&rig.cx, |r, _| r.tab_config(0).cloned().unwrap());
    assert_eq!(config.command, "npx");
    assert_eq!(config.args, ["jasmine", file, "--filter=^cart addItem rejects a zero quantity$"]);
    let panel = tree(&rig, &run, 0);
    let p = panel.clone();
    rig.until("the result", |cx| p.read_with(cx, |p, _| p.counts().passed == 1));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed), (1, 0), "only that spec ran: {counts:?}");
    let v = view.clone();
    rig.until("the passed icon", |cx| {
        v.read_with(cx, |v, _| v.decor.marks.run_state(row) == Some(ide_gpui::testtree::Status::Passed))
    });

    let tab = run_failing_tests(&mut rig, &run);
    let panel = tree(&rig, &run, tab);
    let p = panel.clone();
    rig.until("the failed spec", |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let failed = "intentionally fails (set OPENIDEA_FAIL=1)";
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.failed()), [[file, "cart", failed]]);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.counts().passed), 4);
    rig.ws.update_in(&mut rig.cx, |w, _, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx));
    rig.cx.run_until_parked();
    click(&mut rig, &format!("test-row-{failed}"), 1);
    let out = panel.read_with(&rig.cx, |p, _| p.selected_output().unwrap());
    assert!(out.iter().any(|l| l.contains("Expected 6 to be 7")), "the failure's message: {out:?}");
    let console = output(&rig, &run);
    assert!(!console.contains("@@openidea"), "{console}");
    opens_at(&mut rig, &format!("test-row-{failed}"), file, 24);

    let config = rerun_failed(&mut rig, &run, tab);
    let filter = r"--filter=^(?:cart intentionally fails \(set OPENIDEA_FAIL=1\))(?: |$)";
    assert_eq!(config.args, ["run", "test", "--", file, filter]);
    assert_eq!(tree(&rig, &run, tab).read_with(&rig.cx, |p, _| p.counts().passed), 0, "only the failed spec ran");
}

fn editor_text(rig: &Rig) -> String {
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    view.read_with(&rig.cx, |v, cx| v.state.read(cx).text().to_string())
}

fn select(rig: &mut Rig, range: std::ops::Range<usize>) {
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(range, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn reformat_code_follows_the_projects_prettierrc_for_the_file_and_a_selection(cx: &mut TestAppContext) {
    if !has("prettier") {
        eprintln!("skipped: no prettier on PATH");
        return;
    }
    let source = "const a = \"x\";\nconst b = \"y\";\n";
    let files: &[(&str, &[u8])] = &[
        ("package.json", br#"{"name": "web"}"#),
        (".prettierrc.json", br#"{"singleQuote": true, "semi": false}"#),
        ("src/a.js", source.as_bytes()),
        ("src/b.js", source.as_bytes()),
    ];
    let mut rig = rig_with(cx, files);
    rig.trust();
    open(&mut rig, "src/a.js");
    select(&mut rig, 0..0);
    rig.cx.simulate_keystrokes("cmd-alt-l");
    let ws = rig.ws.clone();
    rig.until("Prettier's output", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| v.read(cx).state.read(cx).text() == "const a = 'x'\nconst b = 'y'\n")
        })
    });

    let file = rig.project().join("src/b.js");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the second tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 2));
    rig.cx.run_until_parked();
    let second = source.find("const b").unwrap();
    select(&mut rig, second..source.len());
    rig.cx.simulate_keystrokes("cmd-alt-l");
    let ws = rig.ws.clone();
    rig.until("the selection formatted", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| v.read(cx).state.read(cx).text().to_string().contains("'y'"))
        })
    });
    assert_eq!(editor_text(&rig), "const a = \"x\";\nconst b = 'y'\n", "only the selected statement");
}

#[gpui_kit::test]
fn reformat_with_prettier_uses_prettier_without_a_configuration(cx: &mut TestAppContext) {
    if !has("prettier") {
        eprintln!("skipped: no prettier on PATH");
        return;
    }
    let files: &[(&str, &[u8])] =
        &[("package.json", br#"{"name": "web"}"#), ("src/a.js", b"const a = 'x'\nfunction f( ){return 1}\n")];
    let mut rig = rig_with(cx, files);
    rig.trust();
    open(&mut rig, "src/a.js");
    select(&mut rig, 0..0);
    let in_menu = ide_gpui::menus::menus().iter().find(|m| m.name == "Code").is_some_and(|m| {
        m.items.iter().any(|i| matches!(i, gpui_kit::MenuItem::Action { name, .. } if name == "Reformat with Prettier"))
    });
    assert!(in_menu, "the Code menu has Reformat with Prettier");
    rig.cx.simulate_keystrokes("cmd-alt-shift-p");
    let ws = rig.ws.clone();
    rig.until("Prettier's defaults", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                v.read(cx).state.read(cx).text() == "const a = \"x\";\nfunction f() {\n  return 1;\n}\n"
            })
        })
    });
}

/// Types `typed` at the end of `name`'s empty editor, then Tab: the editor's text and caret.
fn expand(cx: &mut TestAppContext, name: &str, typed: &str) -> (String, usize) {
    let mut rig = rig_with(cx, &[("package.json", b"{\"name\":\"t\"}\n"), (name, b"")]);
    rig.trust();
    open(&mut rig, name);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_input(typed);
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("escape tab");
    rig.cx.run_until_parked();
    state.read_with(&rig.cx, |s, _| (s.text().to_string(), s.selected_range().start))
}

#[gpui_kit::test]
fn log_and_rfc_expand_with_tab_in_javascript_and_jsx(cx: &mut TestAppContext) {
    let (text, caret) = expand(cx, "src/main.js", "log");
    assert_eq!(text.trim_end(), "console.log();");
    assert_eq!(caret, "console.log(".len(), "the caret between the parentheses");

    let (text, _) = expand(cx, "src/user-card.jsx", "rfc");
    assert!(text.starts_with("export default function UserCard() {\n"), "{text}");
    assert!(text.contains("<div>") && text.trim_end().ends_with('}'), "{text}");
}

#[gpui_kit::test]
fn a_package_without_node_modules_offers_npm_install_and_install_runs_it(cx: &mut TestAppContext) {
    if !has("npm") {
        return eprintln!("skipped: no npm");
    }
    let package = br#"{"name": "app", "dependencies": {"local": "file:./local"}}"#;
    let mut rig = rig_with(cx, &[("package.json", package), ("local/package.json", br#"{"name": "local"}"#)]);
    rig.trust();
    let text = "Dependencies are not installed. Run 'npm install' to install them.";
    let ws = rig.ws.clone();
    rig.until("the notification", move |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text == text))
    });
    let actions = rig.ws.read_with(&rig.cx, |w, cx| {
        let entry = w.overlay().read(cx).log().iter().find(|e| e.text == text).unwrap();
        entry.actions.iter().map(|(label, f)| (*label, f.clone())).collect::<Vec<_>>()
    });
    assert_eq!(
        actions.iter().map(|(l, _)| *l).collect::<Vec<_>>(),
        ["Install", "Ignore", "Don't Show Again", "Don't Show Again for This Project"]
    );
    let install = actions[0].1.clone();
    rig.cx.update(|window, cx| install(window, cx));
    let modules = rig.project().join("node_modules/local");
    rig.until("npm install ran", move |_| modules.exists());
    let run = run(&rig);
    assert!(run.read_with(&rig.cx, |r, _| r.tab_config(0).is_some_and(|c| c.name == "npm install")));
}

/// The run configuration form of a new configuration of `kind`, its interpreters loaded.
fn new_form(rig: &mut Rig, kind: &'static str) -> Entity<ConfigForm> {
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.edit(true, window, cx)));
    rig.cx.run_until_parked();
    let form = bar.read_with(&rig.cx, |b, _| b.form().unwrap().clone());
    rig.cx.update(|window, cx| form.update(cx, |f, cx| f.set_kind(kind, window, cx)));
    let f = form.clone();
    rig.until("the interpreters", move |cx| f.read_with(cx, |f, _| !f.loading_interpreters()));
    form
}

#[gpui_kit::test]
fn the_node_interpreter_is_chosen_from_the_detected_installs_and_npm_shows_the_folders_package_manager(
    cx: &mut TestAppContext,
) {
    let Some(on_path) = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|d| d.join(if cfg!(windows) { "node.exe" } else { "node" }))
        .find(|n| n.is_file())
    else {
        return eprintln!("skipped: no node on PATH");
    };
    let version = std::process::Command::new(&on_path).arg("--version").output().unwrap();
    let version = String::from_utf8_lossy(&version.stdout).trim().trim_start_matches('v').to_owned();
    let files: &[(&str, &[u8])] = &[
        ("package.json", br#"{"name": "app", "scripts": {"start": "node index.js"}}"#),
        ("pnpm-lock.yaml", b"lockfileVersion: '9.0'\n"),
        ("index.js", b"console.log(process.version);\n"),
    ];
    let mut rig = rig_with(cx, files);
    rig.trust();

    let form = new_form(&mut rig, "node");
    let options = form.read_with(&rig.cx, |f, _| f.interpreters.clone());
    let real = |p: &str| std::fs::canonicalize(p).ok();
    let at = options
        .iter()
        .position(|(path, _)| real(path) == on_path.canonicalize().ok())
        .unwrap_or_else(|| panic!("the node on PATH is not offered: {options:?}"));
    let (path, label) = options[at].clone();
    assert!(label.starts_with(&format!("Node.js {version} (")), "version and source: {label}");
    // Chip 0 is Project default.
    click(&mut rig, &format!("cfg-p-interpreter-{}", at + 1), 1);
    let config = form.read_with(&rig.cx, |f, cx| f.config(cx));
    assert_eq!(config.extras.params.get("interpreter"), Some(&path));
    assert_eq!(config.command, path);
    click(&mut rig, "cfg-p-interpreter-0", 1);
    let config = form.read_with(&rig.cx, |f, cx| f.config(cx));
    assert_eq!(config.command, "node");
    assert!(!config.extras.params.contains_key("interpreter"), "{:?}", config.extras.params);
    // A path of its own, typed in the field.
    rig.cx.update(|window, cx| form.update(cx, |f, cx| f.set_param("interpreter", "/opt/node/bin/node", window, cx)));
    assert_eq!(form.read_with(&rig.cx, |f, cx| f.config(cx)).command, "/opt/node/bin/node");
    rig.cx.update(gpui_kit::component::WindowExt::close_dialog);

    let form = new_form(&mut rig, "npm");
    assert_eq!(form.read_with(&rig.cx, |f, cx| f.param("packageManager", cx)), "pnpm");
    click(&mut rig, &format!("cfg-p-nodeInterpreter-{}", at + 1), 1);
    let config = form.read_with(&rig.cx, |f, cx| f.config(cx));
    assert_eq!(config.extras.params.get("nodeInterpreter"), Some(&path));
    assert_eq!(config.command, "pnpm");
}

mod js_debug {
    // Real js-debug sessions from the native editor's launch configurations.
    // With js-debug-adapter, node, npm and fixture dependencies installed:
    // cargo test -p ide-gpui --test javascript -- --ignored js_debug
    // The adapter is the `js-debug-adapter` command: the tools folder's `js-debug` (the app's install, or a release
    // `js-debug-dap-*.tar.gz` unpacked there) or a `js-debug-adapter` wrapper on PATH that runs
    // `node <unpacked js-debug>/src/dapDebugServer.js`.

    use ide_core::event::DebugEvent;
    use ide_core::{DebugSessionId, IdeEvent};
    use ide_dap::{Breakpoint, DebugManager, SessionOwner};
    use ide_gpui::{launch, runtypes, targets};
    use ide_run::RunConfig;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::mpsc;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name).canonicalize().unwrap()
    }

    fn gutter(root: &Path, file: &str, name: &str) -> RunConfig {
        let path = root.join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        let target = targets::find(file, &text).into_iter().find(|t| t.name == name).unwrap();
        targets::config(&target, &path, file).unwrap()
    }

    fn script(root: &Path, file: &str) -> RunConfig {
        targets::config(&targets::script(file).unwrap(), &root.join(file), file).unwrap()
    }

    struct Debug {
        manager: Arc<DebugManager>,
        session: DebugSessionId,
        stops: mpsc::UnboundedReceiver<(DebugSessionId, i64)>,
        ends: mpsc::UnboundedReceiver<(DebugSessionId, DebugEvent)>,
    }

    impl Debug {
        async fn start(root: &Path, config: RunConfig, locations: &[(&str, u32)]) -> Self {
            let manager = DebugManager::new(Arc::new(ide_language::LanguageRegistry::from_configs(Vec::new())));
            let (tx, stops) = mpsc::unbounded_channel();
            let (end_tx, ends) = mpsc::unbounded_channel();
            let owner = SessionOwner::new(
                "js",
                Arc::new(move |event: IdeEvent| match event {
                    IdeEvent::Debug { session, event: DebugEvent::Stopped { thread_id, .. } } => {
                        let _ = tx.send((session, thread_id));
                    }
                    IdeEvent::Debug {
                        session,
                        event: event @ (DebugEvent::Terminated | DebugEvent::Exited { .. } | DebugEvent::Output { .. }),
                    } => {
                        let _ = end_tx.send((session, event));
                    }
                    _ => {}
                }),
            );
            for &(file, line) in locations {
                let bp = Breakpoint {
                    line: line - 1,
                    condition: None,
                    hit_condition: None,
                    log_message: None,
                    enabled: true,
                };
                manager.set_breakpoints("js", root.join(file), vec![bp]).await.unwrap();
            }
            let launch = launch::launch_config(&config, root.to_str().unwrap()).unwrap();
            let session = manager.start(launch, owner).await.unwrap();
            Self { manager, session, stops, ends }
        }

        /// The next stop, which must be at `path`:`line`; returns the session, thread and top frame.
        async fn stop_at(&mut self, path: &Path, line: u32) -> (DebugSessionId, i64, i64) {
            let stopped = tokio::time::timeout(Duration::from_secs(45), self.stops.recv()).await;
            let Ok(Some((session, thread))) = stopped else {
                let _ = self.manager.stop(self.session).await;
                panic!("no stop at {}:{line}", path.display());
            };
            let frames = self.manager.stack_trace(session, thread).await.unwrap();
            let top = &frames[0];
            assert_eq!(top.path.as_ref().unwrap().canonicalize().unwrap(), path.canonicalize().unwrap());
            assert_eq!(top.line + 1, line);
            (session, thread, top.id)
        }

        async fn hit(&mut self, path: &Path, line: u32, expression: &str, resume: bool) -> String {
            let (session, thread, frame) = self.stop_at(path, line).await;
            let value = self.manager.evaluate(session, Some(frame), expression.into()).await.unwrap().value;
            if resume {
                self.manager.resume(session, thread).await.unwrap();
            }
            value
        }

        /// Like `hit`, but reads `name` from the frame's scopes and their variable lists (what the Variables view shows).
        async fn hit_local(&mut self, path: &Path, line: u32, name: &str, resume: bool) -> String {
            let (session, thread, frame) = self.stop_at(path, line).await;
            let scopes = self.manager.scopes(session, frame).await.unwrap();
            let mut vars = Vec::new();
            for scope in scopes.iter().filter(|s| !s.expensive) {
                vars.extend(self.manager.variables(session, scope.variables_reference).await.unwrap());
            }
            let value = vars
                .iter()
                .find(|v| v.name == name)
                .unwrap_or_else(|| {
                    panic!(
                        "no `{name}` in {vars:?} (scopes {:?})",
                        scopes.iter().map(|s| s.name.as_str()).collect::<Vec<_>>()
                    )
                })
                .value
                .clone();
            if resume {
                self.manager.resume(session, thread).await.unwrap();
            }
            value
        }

        /// The program ends on its own after the last resume: the session terminates, none is left, and the program's own
        /// last line, `last_line`, was printed (js-debug sends no `exited`, so a non-zero exit code after that line is not
        /// noticed). Output may arrive after `Terminated`, so it is read for up to 5 s more; the line may span two chunks.
        async fn ends_with_the_program(mut self, last_line: &str) {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
            let mut printed = String::new();
            let mut terminated = false;
            let mut grace = None;
            loop {
                let until = grace.unwrap_or(deadline);
                match tokio::time::timeout_at(until, self.ends.recv()).await {
                    Ok(Some((_, DebugEvent::Exited { code, .. }))) => assert_eq!(code, 0, "the program's exit code"),
                    Ok(Some((_, DebugEvent::Output { category, output }))) if category == "stdout" => {
                        printed.push_str(&output);
                    }
                    Ok(Some((session, DebugEvent::Terminated))) if session == self.session => {
                        terminated = true;
                        grace = Some(tokio::time::Instant::now() + Duration::from_secs(5));
                    }
                    Ok(Some(_)) => {}
                    _ if terminated => break,
                    _ => {
                        let _ = self.manager.stop(self.session).await;
                        panic!("the session did not end with the program");
                    }
                }
                if terminated && printed.contains(last_line) {
                    break;
                }
            }
            assert!(
                printed.contains(last_line),
                "the program did not print `{last_line}` before the session ended; output: {printed:?}"
            );
            while !self.manager.sessions(None).is_empty() {
                assert!(tokio::time::Instant::now() < deadline, "sessions left: {:?}", self.manager.sessions(None));
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }

        async fn stop(self) {
            self.manager.stop(self.session).await.unwrap();
        }
    }

    /// An ESM entry that imports an ESM module, which imports a CommonJS one; `start` is its npm script.
    fn esm_and_commonjs_project() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("package.json"), r#"{"private":true,"scripts":{"start":"node index.mjs"}}"#).unwrap();
        std::fs::write(root.join("index.mjs"), "import sum from './sum.mjs';\nconsole.log(`sum is ${sum(3)}`);\n")
            .unwrap();
        std::fs::write(
            root.join("sum.mjs"),
            "import inc from './inc.cjs';\nexport default function sum(n) {\n  return inc(n + 2);\n}\n",
        )
        .unwrap();
        std::fs::write(root.join("inc.cjs"), "module.exports = function inc(n) {\n  return n + 1;\n};\n").unwrap();
        (dir, root)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs js-debug-adapter, Node and npm"]
    async fn npm_start_stops_in_both_imported_esm_and_commonjs_modules() {
        let (_dir, root) = esm_and_commonjs_project();
        let mut d =
            Debug::start(&root, gutter(&root, "package.json", "start"), &[("sum.mjs", 3), ("inc.cjs", 2)]).await;
        assert_eq!(d.hit_local(&root.join("sum.mjs"), 3, "n", true).await, "3");
        assert_eq!(d.hit_local(&root.join("inc.cjs"), 2, "n", true).await, "5");
        d.ends_with_the_program("sum is 6").await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs js-debug-adapter and Node"]
    async fn a_file_debugged_directly_stops_in_its_imported_esm_and_commonjs_modules() {
        let (_dir, root) = esm_and_commonjs_project();
        let mut d = Debug::start(&root, script(&root, "index.mjs"), &[("sum.mjs", 3), ("inc.cjs", 2)]).await;
        assert_eq!(d.hit_local(&root.join("sum.mjs"), 3, "n", true).await, "3");
        assert_eq!(d.hit_local(&root.join("inc.cjs"), 2, "n", true).await, "5");
        d.ends_with_the_program("sum is 6").await;
    }

    /// fixtures/js-app's ESM report imports its CommonJS modules; no `npm install` is needed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs js-debug-adapter and Node"]
    async fn the_fixtures_esm_report_stops_in_a_commonjs_module() {
        let root = fixture("js-app");
        let mut d = Debug::start(&root, script(&root, "src/report/summary.mjs"), &[("src/money.js", 26)]).await;
        assert_eq!(d.hit_local(&root.join("src/money.js"), 26, "b", true).await, "120000");
        d.ends_with_the_program("Report:").await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs js-debug-adapter, Node and npm install in fixtures/js-app and fixtures/ts-app"]
    async fn gutter_debug_stops_in_jest_and_vitest_and_their_imports() {
        for (package, test, name, at, src, inside, expression, expected) in [
            ("js-app", "test/ledger.test.js", "Ledger > sums the entries", 6, "src/ledger.js", 14, "amount", "100"),
            ("ts-app", "tests/cart.test.ts", "Cart > adds and merges lines", 10, "src/cart.ts", 21, "quantity", "1"),
        ] {
            let root = fixture(package);
            assert!(super::installed(package, if package == "js-app" { "jest" } else { "vitest" }));
            let mut d = Debug::start(&root, gutter(&root, test, name), &[(test, at), (src, inside)]).await;
            assert_eq!(d.hit(&root.join(test), at, "2+2", true).await, "4");
            assert_eq!(d.hit(&root.join(src), inside, expression, false).await, expected);
            d.stop().await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs js-debug-adapter, Node and npm install in fixtures/ts-app (TypeScript 5.7+)"]
    async fn compiled_typescript_stops_in_the_original_cart_source() {
        let fixture = fixture("ts-app");
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        for name in ["package.json", "src/index.ts", "src/cart.ts", "src/money.ts"] {
            std::fs::copy(fixture.join(name), root.join(name)).unwrap();
        }
        let cfg = serde_json::json!({"compilerOptions": {
            "target":"ES2022", "module":"NodeNext", "strict":true, "sourceMap":true,
            "rewriteRelativeImportExtensions":true, "rootDir":"src", "outDir":"dist"
        }});
        std::fs::write(root.join("tsconfig.json"), cfg.to_string()).unwrap();
        let built = std::process::Command::new("node")
            .arg(fixture.join("node_modules/typescript/bin/tsc"))
            .args(["-p", "."])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(built.success());
        let mut d = Debug::start(&root, script(&root, "dist/index.js"), &[("src/cart.ts", 21)]).await;
        assert_eq!(d.hit(&root.join("src/cart.ts"), 21, "product.price", false).await, "8999");
        d.stop().await;
    }

    /// Debug 'index.ts' runs the source itself, its types stripped by Node; no `npm install` is needed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs js-debug-adapter and Node 22.6+"]
    async fn the_fixtures_index_ts_debugged_directly_stops_in_cart_ts() {
        let root = fixture("ts-app");
        let file = root.join("src/index.ts");
        let dir = targets::script_dir(&file, "src/index.ts").unwrap().to_path_buf();
        targets::warm_node_version(&dir);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while targets::node_version_of(&dir).is_none() {
            assert!(tokio::time::Instant::now() < deadline, "node --version did not answer");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let config = script(&root, "src/index.ts");
        assert_eq!(config.command, "node", "{config:?}");
        let mut d = Debug::start(&root, config, &[("src/cart.ts", 52)]).await;
        assert_eq!(d.hit(&root.join("src/cart.ts"), 52, "subtotal", true).await, "14997");
        d.ends_with_the_program("Total:").await;
    }

    /// A process watcher starts a replacement with the same inspector address. Only the first attach is manual.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs js-debug-adapter and Node"]
    async fn attach_to_node_reconnects_to_a_restarted_inspector() {
        use tokio::io::{AsyncBufReadExt as _, BufReader};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("app.js");
        std::fs::write(&file, "let count = 0;\nsetInterval(() => {\n  count++;\n}, 100);\nconsole.log('ready');\n")
            .unwrap();
        let port = ide_dap::adapter::free_port().unwrap();
        let spawn = || async {
            let mut child = tokio::process::Command::new("node")
                .arg(format!("--inspect=127.0.0.1:{port}"))
                .arg(&file)
                .stdout(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
            let line = tokio::time::timeout(Duration::from_secs(10), stdout.next_line()).await.unwrap().unwrap();
            assert_eq!(line.as_deref(), Some("ready"));
            child
        };
        let mut first = spawn().await;
        let ty = runtypes::type_for("node-attach").unwrap();
        let mut params = ty.new_params();
        params.insert("port".into(), port.to_string());
        params.insert("host".into(), "127.0.0.1".into());
        params.insert("reconnect".into(), "true".into());
        let base = RunConfig { kind: ty.id.into(), ..script(&root, "app.js") };
        let cfg = ty.apply(base, params);
        let mut d = Debug::start(&root, cfg, &[("app.js", 3)]).await;
        assert_eq!(d.hit(&file, 3, "process.pid", false).await, first.id().unwrap().to_string());
        first.kill().await.unwrap();
        let mut second = spawn().await;
        assert_eq!(d.hit(&file, 3, "process.pid", false).await, second.id().unwrap().to_string());
        d.stop().await;
        if second.try_wait().unwrap().is_none() {
            second.kill().await.unwrap();
        }
    }
}
