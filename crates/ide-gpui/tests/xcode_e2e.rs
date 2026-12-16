//! Xcode projects made by the App and Framework templates, with this Mac's Xcode: Debug of a
//! Mac-only scheme, an iOS app debugged on a simulator, XCTest and Swift Testing results with
//! Rerun Failed. `cargo test -p ide-gpui --test xcode_e2e -- --ignored --test-threads=1`.
#![cfg(target_os = "macos")]

mod common;

use common::Rig;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::debug::Debugger;
use ide_gpui::run::Run;
use ide_gpui::testtree::TestPanel;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A first build, a simulator boot or `xcodebuild test` takes minutes on a cold machine.
const SLOW: Duration = Duration::from_secs(900);

fn has_xcode() -> bool {
    let found = std::process::Command::new("xcodebuild").arg("-version").output().is_ok_and(|o| o.status.success());
    if !found {
        common::skipped("Xcode is not installed on this machine");
    }
    found
}

fn has_iphone_simulator() -> bool {
    let out = std::process::Command::new("xcrun").args(["simctl", "list", "devices", "available", "-j"]).output();
    let list = out.ok().and_then(|o| ide_run::simulator::parse_list(&String::from_utf8_lossy(&o.stdout)).ok());
    let found = list.is_some_and(|l| l.iter().any(|d| !d.physical && d.name.starts_with("iPhone")));
    if !found {
        common::skipped("no iPhone simulator is available on this machine");
    }
    found
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A trusted window on a project the `generator` template makes as "Counter" with `values`,
/// changed by `edit` before it opens; returns its canonical folder.
fn project(
    cx: &mut TestAppContext,
    generator: &str,
    values: &[(&str, &str)],
    edit: impl FnOnce(&Path),
) -> (Rig, PathBuf) {
    let made = tempfile::tempdir().unwrap();
    let req = ide_scaffold::CreateRequest {
        generator: generator.into(),
        location: made.path().to_path_buf().into(),
        name: "Counter".into(),
        git: false,
        values: values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        tool_dirs: Vec::new(),
    };
    let dir = ide_scaffold::create(&req, &ide_core::CancellationToken::new(), &|_| {})
        .unwrap_or_else(|e| panic!("{generator}: {}", e.message));
    let mut rig = common::rig_prepared(cx, &[], false, |project| {
        copy_dir(&dir, project);
        edit(project);
    });
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    (rig, root)
}

fn until_slow(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    let end = Instant::now() + SLOW;
    while !done(&mut rig.cx) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn debugger(rig: &Rig) -> Entity<Debugger> {
    rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone())
}

/// The detected configuration of `kind` (`xcode` runs the scheme, `xcode-test` tests it).
fn detected(rig: &mut Rig, kind: &str) -> RunConfig {
    let r = run(rig);
    rig.until(kind, |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| c.kind == kind)));
    r.read_with(&rig.cx, |r, _| r.configs().iter().find(|c| c.kind == kind).cloned().unwrap())
}

fn console(rig: &Rig, tab: usize) -> String {
    run(rig).read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default())
}

fn last_tab(rig: &Rig) -> usize {
    run(rig).read_with(&rig.cx, |r, _| r.tab_count()) - 1
}

fn wait_exit(rig: &mut Rig, tab: usize) -> Option<i32> {
    let r = run(rig);
    until_slow(rig, "the run to end", |cx| r.read_with(cx, |r, _| r.exit_code(tab).is_some()));
    r.read_with(&rig.cx, |r, _| r.exit_code(tab).unwrap())
}

fn line_of(file: &Path, needle: &str) -> u32 {
    let text = std::fs::read_to_string(file).unwrap();
    text.lines().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle} in {}", file.display())) as u32
}

/// Debug of a scheme whose app runs only on the Mac says why it cannot, in the Run console, and
/// leaves nothing half started: the next Debug launches again and says the same.
#[gpui_kit::test]
#[ignore = "builds an Xcode project with this Mac's Xcode"]
fn debug_of_a_mac_only_scheme_says_why_and_the_next_debug_starts(cx: &mut TestAppContext) {
    if !has_xcode() {
        return;
    }
    let (mut rig, _) = project(cx, "apple-app", &[("platform", "macos"), ("testing", "none")], |_| {});
    let config = detected(&mut rig, "xcode");
    let (runs, dbg) = (run(&rig), debugger(&rig));
    const WHY: &str = "This scheme runs on the Mac, and debugging a macOS app is not supported yet";
    for attempt in 1..=2 {
        let before = runs.read_with(&rig.cx, |r, _| r.launches());
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config.clone()), cx)));
        let (r, d) = (runs.clone(), dbg.clone());
        until_slow(&mut rig, "the Debug to end", |cx| {
            r.read_with(cx, |r, _| r.launches() > before)
                && d.read_with(cx, |d, _| d.message().is_some())
                && r.read_with(cx, |r, _| r.tab_count() > 0 && r.exit_code(r.tab_count() - 1).is_some())
        });
        let tab = last_tab(&rig);
        let text = console(&rig, tab);
        assert!(text.contains(WHY), "attempt {attempt}: {text}");
        let message = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
        println!("attempt {attempt}: the debugger says {message:?}");
        assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()), "attempt {attempt}: a session is left");
    }
}

/// An iOS app debugged on a simulator stops at a breakpoint in its own code; Stop ends the
/// session and the run that launched the app.
#[gpui_kit::test]
#[ignore = "builds an iOS app and boots a simulator with this Mac's Xcode"]
fn an_ios_app_on_a_simulator_stops_at_its_breakpoint_and_stop_ends_the_run(cx: &mut TestAppContext) {
    if !has_xcode() || !has_iphone_simulator() {
        return;
    }
    let (mut rig, root) = project(cx, "apple-app", &[("platform", "ios"), ("testing", "none")], |project| {
        let app = project.join("Counter/CounterApp.swift");
        let text = std::fs::read_to_string(&app).unwrap();
        let text = text.replace(
            "struct CounterApp: App {\n",
            "struct CounterApp: App {\n    init() {\n        let launches = 1\n        print(\"launch \\(launches)\")\n    }\n\n",
        );
        assert!(text.contains("init()"), "{text}");
        std::fs::write(&app, text).unwrap();
    });
    let config = detected(&mut rig, "xcode");
    let file = root.join("Counter/CounterApp.swift");
    let line = line_of(&file, "print(\"launch");
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    let at = file.clone();
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&at, line, cx)));
    let dbg = debugger(&rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    until_slow(&mut rig, "the stop at the breakpoint", |cx| {
        d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some())
    });
    let tab = last_tab(&rig);
    let message = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert_eq!(message, None, "{}", console(&rig, tab));
    // The stop's stack trace is requested once the stop arrives and comes back later.
    rig.until("the stop's location", |cx| d.read_with(cx, |d, _| d.location().is_some()));
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.location()), Some((file.clone(), line)));
    assert_eq!(run(&rig).read_with(&rig.cx, |r, _| r.exit_code(tab)), None, "the app's run is still going");

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    let r = run(&rig);
    rig.until("the app's run to end", |cx| r.read_with(cx, |r, _| r.exit_code(tab).is_some()));
}

fn panel(rig: &Rig, tab: usize) -> Entity<TestPanel> {
    run(rig).read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"))
}

fn wait_counts(rig: &mut Rig, tab: usize, passed: u32, failed: u32) {
    let p = panel(rig, tab);
    let ok = |c: ide_gpui::testtree::Counts| c.passed == passed && c.failed == failed;
    let end = Instant::now() + Duration::from_secs(120);
    while !p.read_with(&rig.cx, |p, _| ok(p.counts())) {
        let counts = p.read_with(&rig.cx, |p, _| p.counts());
        assert!(Instant::now() < end, "{passed} passed and {failed} failed, not {counts:?}: {}", console(rig, tab));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

const SWIFT_TESTS: &str = r#"import Testing
@testable import Counter

struct CounterTests {
    @Test func greets() {
        #expect(greeting(for: "World") == "Hello, World!")
    }

    @Test func deliberatelyFails() {
        #expect(greeting(for: "World") == "Bye")
    }
}
"#;

const XCTESTS: &str = r#"import XCTest
@testable import Counter

final class LegacyTests: XCTestCase {
    func testGreeting() {
        XCTAssertEqual(greeting(for: "World"), "Hello, World!")
    }

    func testDeliberatelyFails() {
        XCTAssertEqual(greeting(for: "World"), "Bye")
    }
}
"#;

/// `xcodebuild test` of a framework whose tests mix Swift Testing and XCTest, one failing in each:
/// the tree shows all four from the result bundle, and Rerun Failed runs only the two failures.
#[gpui_kit::test]
#[ignore = "tests an iOS framework on a simulator with this Mac's Xcode"]
fn xctest_and_swift_testing_results_fill_the_tree_and_rerun_failed_runs_only_the_failures(cx: &mut TestAppContext) {
    if !has_xcode() || !has_iphone_simulator() {
        return;
    }
    let values = [("platform", "ios"), ("testing", "swift-testing")];
    let (mut rig, _) = project(cx, "apple-framework", &values, |project| {
        std::fs::write(project.join("CounterTests/CounterTests.swift"), SWIFT_TESTS).unwrap();
        std::fs::write(project.join("CounterTests/LegacyTests.swift"), XCTESTS).unwrap();
    });
    let config = detected(&mut rig, "xcode-test");
    let runs = run(&rig);
    rig.cx.update(|_, cx| runs.update(cx, |r, cx| r.start(config.clone(), cx)));
    let tab = last_tab(&rig);
    assert_eq!(wait_exit(&mut rig, tab), Some(65), "{}", console(&rig, tab));
    wait_counts(&mut rig, tab, 2, 2);
    let mut failed = panel(&rig, tab).read_with(&rig.cx, |p, _| p.failed());
    failed.sort();
    let names: Vec<_> = failed.iter().map(|p| p.last().cloned().unwrap_or_default()).collect();
    assert_eq!(names.len(), 2, "{failed:?}");
    assert!(names.iter().all(|n| n.contains("eliberatelyFails")), "{failed:?}");

    let rerun = ide_gpui::testtree::rerun_failed(&config, &failed).expect("a rerun");
    assert_eq!(rerun.args.iter().filter(|a| a.starts_with("-only-testing:")).count(), 2, "{:?}", rerun.args);
    rig.cx.update(|_, cx| runs.update(cx, |r, cx| r.start(rerun, cx)));
    let tab = last_tab(&rig);
    assert_eq!(wait_exit(&mut rig, tab), Some(65), "{}", console(&rig, tab));
    wait_counts(&mut rig, tab, 0, 2);
    let mut again = panel(&rig, tab).read_with(&rig.cx, |p, _| p.failed());
    again.sort();
    assert_eq!(again, failed);
}
