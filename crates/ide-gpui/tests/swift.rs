//! Swift packages with the real toolchain: gutter test runs and their tree, Rerun Failed, debugging a
//! product and a test with lldb-dap, Resolve Swift Packages and External Libraries, the Swift Throw
//! breakpoint, SwiftLint. Skipped without `swift` (and `lldb-dap`, `swiftlint`).

mod common;

use common::Rig;
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::debug::Debugger;
use ide_gpui::run::Run;
use ide_gpui::swift::PackageOperation;
use ide_gpui::targets::{self, Kind, Target};
use ide_gpui::testtree::TestPanel;
use std::path::{Path, PathBuf};

fn has_swift() -> bool {
    let found = ide_core::process::find_executable("swift", &ide_core::tool_path::search_path()).is_some();
    if !found {
        common::skipped("swift is not installed on this machine");
    }
    found
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == ".build" || name == ".swiftpm" {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to.join(&name));
        } else {
            std::fs::copy(entry.path(), to.join(&name)).unwrap();
        }
    }
}

/// A trusted window on a copy of `fixtures/swiftpm-app`; returns its canonical folder.
fn tally(cx: &mut TestAppContext) -> (Rig, PathBuf) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app");
    let mut rig = common::rig_prepared(cx, &[], false, |project| copy_dir(&fixture, project));
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    (rig, root)
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn debugger(rig: &Rig) -> Entity<Debugger> {
    rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone())
}

/// The gutter target of the file `rel` whose test path ends with `name`.
fn target(root: &Path, rel: &str, name: &str) -> Target {
    let text = std::fs::read_to_string(root.join(rel)).unwrap();
    let found = targets::find(rel, &text);
    found
        .iter()
        .find(|t| t.path.last().is_some_and(|n| n == name))
        .cloned()
        .unwrap_or_else(|| panic!("no target {name} in {found:?}"))
}

fn gutter_config(root: &Path, rel: &str, name: &str) -> ide_run::RunConfig {
    targets::config(&target(root, rel, name), &root.join(rel), rel).expect("a configuration")
}

fn wait_exit(rig: &mut Rig, run: &Entity<Run>, tab: usize) -> Option<i32> {
    let r = run.clone();
    rig.until("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(tab).is_some()));
    run.read_with(&rig.cx, |r, _| r.exit_code(tab).unwrap())
}

fn panel(rig: &mut Rig, run: &Entity<Run>, tab: usize) -> Entity<TestPanel> {
    run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"))
}

fn wait_counts(rig: &mut Rig, panel: &Entity<TestPanel>, passed: u32, failed: u32) {
    let p = panel.clone();
    rig.until("the results", |cx| {
        p.read_with(cx, |p, _| {
            let c = p.counts();
            c.passed == passed && c.failed == failed
        })
    });
}

#[gpui_kit::test]
fn gutter_test_runs_fill_the_tree_and_rerun_failed_runs_only_the_failure(cx: &mut TestAppContext) {
    if !has_swift() {
        return;
    }
    let (mut rig, root) = tally(cx);
    let run = run(&rig);

    // XCTest: the class from its gutter icon, with the failing test switched on.
    let xctests = "Tests/TallyTests/TallyXCTests.swift";
    let mut config = gutter_config(&root, xctests, "TallyXCTests");
    assert_eq!(config.args[..2], ["test", "--filter"]);
    let filter = regex::Regex::new(&config.args[2]).unwrap();
    assert!(filter.is_match("TallyTests.TallyXCTests/testTotalAddsPrices"));
    assert!(!filter.is_match("OtherTests.TallyXCTests/testTotalAddsPrices"));
    config.env.insert("OPENIDEA_FAIL".into(), "1".into());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config.clone(), cx)));
    assert_eq!(wait_exit(&mut rig, &run, 0), Some(1));
    let tree = panel(&mut rig, &run, 0);
    wait_counts(&mut rig, &tree, 2, 1);
    let failed = tree.read_with(&rig.cx, |p, _| p.failed());
    assert_eq!(failed, [["TallyTests", "TallyXCTests", "testDeliberatelyFails"]]);

    let rerun = ide_gpui::testtree::rerun_failed(&config, &failed).expect("a rerun");
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(rerun, cx)));
    let tab = run.read_with(&rig.cx, |r, _| r.tab_count()) - 1;
    assert_eq!(wait_exit(&mut rig, &run, tab), Some(1));
    let tree = panel(&mut rig, &run, tab);
    wait_counts(&mut rig, &tree, 0, 1);

    // Swift Testing: a suite, its display-named test and the console without the event stream's JSON.
    let swift_tests = "Tests/TallyTests/TallySwiftTests.swift";
    let mut config = gutter_config(&root, swift_tests, "TallySuite");
    config.env.insert("OPENIDEA_FAIL".into(), "1".into());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    let tab = run.read_with(&rig.cx, |r, _| r.tab_count()) - 1;
    assert_eq!(wait_exit(&mut rig, &run, tab), Some(1));
    let tree = panel(&mut rig, &run, tab);
    wait_counts(&mut rig, &tree, 2, 1);
    let failed = tree.read_with(&rig.cx, |p, _| p.failed());
    assert_eq!(failed, [["TallyTests", "TallySuite", "deliberatelyFails()"]]);
    let console = run.read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default());
    assert!(!console.contains("{\"kind\""), "{console}");
    assert!(console.contains("deliberatelyFails"), "{console}");
}

fn has_lldb_dap() -> bool {
    let found = ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_some();
    if !found {
        common::skipped("lldb-dap is not installed on this machine");
    }
    found
}

/// Debugs `config` with a breakpoint on the 0-based `line` of `file` and waits for the stop there.
fn debug_to(rig: &mut Rig, config: ide_run::RunConfig, file: &Path, line: u32) {
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    let at = file.to_path_buf();
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&at, line, cx)));
    let dbg = debugger(rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    // The first debug builds the package (and its tests) before lldb-dap starts.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(600);
    while !d.read_with(&rig.cx, |d, _| d.is_stopped() || d.message().is_some()) {
        assert!(std::time::Instant::now() < end, "timed out waiting for the stop");
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let message = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert_eq!(message, None);
    // The stop's stack trace is requested once the stop arrives and comes back later.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while d.read_with(&rig.cx, |d, _| d.location().is_none()) && std::time::Instant::now() < end {
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let location = dbg.read_with(&rig.cx, |d, _| d.location());
    let frames = dbg.read_with(&rig.cx, |d, _| d.frames());
    let console = dbg.read_with(&rig.cx, |d, _| d.console_text());
    assert_eq!(location, Some((file.to_path_buf(), line)), "{frames:?}\n{console}");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&at, line, cx)));
}

fn line_of(file: &Path, needle: &str) -> u32 {
    let text = std::fs::read_to_string(file).unwrap();
    text.lines().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle} in {}", file.display())) as u32
}

#[gpui_kit::test]
fn debugging_a_product_and_tests_stops_at_their_breakpoints(cx: &mut TestAppContext) {
    if !has_swift() || !has_lldb_dap() {
        return;
    }
    let (mut rig, root) = tally(cx);

    // The product: built by its before launch step, then the binary runs under lldb-dap.
    let main = root.join("Sources/Checkout/main.swift");
    let found = targets::find("Sources/Checkout/main.swift", &std::fs::read_to_string(&main).unwrap());
    let product = found.iter().find(|t| t.kind == Kind::Main).expect("a main target").clone();
    let mut config = targets::config(&product, &main, "Sources/Checkout/main.swift").unwrap();
    config.args.extend(["100".to_owned(), "250".to_owned()]);
    debug_to(&mut rig, config, &main, line_of(&main, "receipt.add(price: price)"));

    // An XCTest method and a Swift Testing function: the package's test binary, one test selected.
    let xctests = root.join("Tests/TallyTests/TallyXCTests.swift");
    let config = gutter_config(&root, "Tests/TallyTests/TallyXCTests.swift", "testTotalAddsPrices");
    debug_to(&mut rig, config, &xctests, line_of(&xctests, "XCTAssertEqual(total([1, 2]), 3)"));
    let swift_tests = root.join("Tests/TallyTests/TallySwiftTests.swift");
    let single = target(&root, "Tests/TallyTests/TallySwiftTests.swift", "singlePrice");
    let config = targets::config(&single, &swift_tests, "Tests/TallyTests/TallySwiftTests.swift").unwrap();
    debug_to(&mut rig, config, &swift_tests, line_of(&swift_tests, "#expect(total([7]) == 7)"));
}

#[gpui_kit::test]
fn resolve_swift_packages_lists_a_path_dependency_under_external_libraries(cx: &mut TestAppContext) {
    if !has_swift() {
        return;
    }
    let mut rig = common::rig_prepared(cx, &[], false, |project| {
        let lib = project.parent().unwrap().join("Pricing");
        std::fs::create_dir_all(lib.join("Sources/Pricing")).unwrap();
        std::fs::write(
            lib.join("Package.swift"),
            "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"Pricing\", \
             products: [.library(name: \"Pricing\", targets: [\"Pricing\"])], targets: [.target(name: \"Pricing\")])\n",
        )
        .unwrap();
        std::fs::write(lib.join("Sources/Pricing/Pricing.swift"), "public let currency = \"EUR\"\n").unwrap();
        std::fs::create_dir_all(project.join("Sources/Shop")).unwrap();
        std::fs::write(
            project.join("Package.swift"),
            "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"Shop\", \
             dependencies: [.package(path: \"../Pricing\")], \
             targets: [.executableTarget(name: \"Shop\", dependencies: [\"Pricing\"])])\n",
        )
        .unwrap();
        std::fs::write(project.join("Sources/Shop/main.swift"), "import Pricing\nprint(currency)\n").unwrap();
    });
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.until("the libraries node", |cx| tree.read_with(cx, |t, _| !t.extra_roots().is_empty()));
    // Opened before the dependency is resolved: the list follows Resolve.
    let at = tree.read_with(&rig.cx, |t, _| t.visible().len());
    let row: &'static str = Box::leak(format!("tree-row-{at}").into_boxed_str());
    rig.cx.run_until_parked();
    let bounds = rig.cx.debug_bounds(row).expect("the External Libraries row");
    rig.cx.simulate_click(bounds.center(), Modifiers::default());
    rig.cx.run_until_parked();

    let run = run(&rig);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.swift_package(PackageOperation::Resolve, None, cx)));
    rig.until("the run tab", |cx| run.read_with(cx, |r, _| r.tab_count() == 1));
    assert_eq!(wait_exit(&mut rig, &run, 0), Some(0));
    assert!(root.join(".build/workspace-state.json").is_file());
    let t = tree.clone();
    rig.until("the dependency", |cx| t.read_with(cx, |t, _| t.visible().contains(&"Pricing".to_owned())));
}

#[gpui_kit::test]
fn the_swift_throw_breakpoint_stops_where_an_error_is_thrown(cx: &mut TestAppContext) {
    if !has_swift() || !has_lldb_dap() {
        return;
    }
    let main = "struct Oops: Error {}\n\
                func check(_ n: Int) throws -> Int {\n\
                \x20   if n > 1 { throw Oops() }\n\
                \x20   return n\n\
                }\n\
                do { print(try check(2)) } catch { print(\"caught\") }\n";
    let mut rig = common::rig_prepared(cx, &[], false, |project| {
        std::fs::create_dir_all(project.join("Sources/Thrower")).unwrap();
        std::fs::write(
            project.join("Package.swift"),
            "// swift-tools-version:5.9\nimport PackageDescription\n\
             let package = Package(name: \"Thrower\", targets: [.executableTarget(name: \"Thrower\")])\n",
        )
        .unwrap();
        std::fs::write(project.join("Sources/Thrower/main.swift"), main).unwrap();
    });
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let file = root.join("Sources/Thrower/main.swift");
    let found = targets::find("Sources/Thrower/main.swift", main);
    let product = found.iter().find(|t| t.kind == Kind::Main).expect("a main target").clone();
    let config = targets::config(&product, &file, "Sources/Thrower/main.swift").unwrap();

    // lldb-dap's Swift filters, as the Breakpoints dialog lists them once a session reported them.
    let dbg = debugger(&rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.set_exception_choice("swift_throw", true, cx)));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(600);
    while !d.read_with(&rig.cx, |d, _| d.is_stopped() || d.message().is_some()) {
        assert!(std::time::Instant::now() < end, "timed out waiting for the stop");
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned)), None);
    let d = dbg.clone();
    rig.until("the throwing frame", |cx| d.read_with(cx, |d, _| d.location().is_some()));
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.location()), Some((file.clone(), 2)));
    let (host, window) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().host.clone(), w.backend().window.clone()));
    let filters = ide_host::ops::debug::debug_exception_filters(&host, &window).unwrap_or_default();
    let labels: Vec<String> = filters.iter().flat_map(|s| s.filters.iter().map(|f| f.label.clone())).collect();
    assert!(labels.iter().any(|l| l == "Swift Throw"), "{labels:?}");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

fn has_swiftlint() -> bool {
    let found = ide_core::process::find_executable("swiftlint", &ide_core::tool_path::search_path()).is_some();
    if !found {
        common::skipped("swiftlint is not installed on this machine");
    }
    found
}

const LINTED: &[(&str, &[u8])] = &[
    (".swiftlint.yml", b"only_rules:\n  - force_cast\n"),
    ("Sources/App/main.swift", b"let any: Any = 1\nlet n = any as! Int\nprint(n)\n"),
];

fn swiftlint_findings(
    intel: &Entity<ide_gpui::lsp::Intel>,
    cx: &gpui_kit::VisualTestContext,
    file: &Path,
) -> Vec<ide_core::Diagnostic> {
    let found = intel.read_with(cx, |i, _| i.diagnostics_for(file));
    found.into_iter().filter(|d| d.source.as_deref() == Some("SwiftLint")).collect()
}

fn open_main(rig: &mut Rig) -> PathBuf {
    let file = rig.project().canonicalize().unwrap().join("Sources/App/main.swift");
    let at = file.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(at, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    file
}

#[gpui_kit::test]
fn swift_method_breakpoints_toggle_at_the_caret(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("Sources/App/main.swift", b"struct App { static func start() {} }")]);
    open_main(&mut rig);
    let dbg = debugger(&rig);
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.toggle_method_breakpoint(cx)));
    assert_eq!(bps.read_with(&rig.cx, |b, _| b.functions()[0].name.clone()), "App.start");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.toggle_method_breakpoint(cx)));
    assert!(bps.read_with(&rig.cx, |b, _| b.functions().is_empty()));
}

#[gpui_kit::test]
fn new_swift_package_opens_with_its_run_configuration_selected(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[]);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.new_project(window, cx)));
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.new_project_dialog().cloned()).unwrap();
    let location = rig.dir.path().join("made");
    std::fs::create_dir_all(&location).unwrap();
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.select_id("swift", window, cx);
            assert_eq!(d.generator().name, "Swift Package");
            d.set_name("Hello", window, cx);
            d.set_location(&location.display().to_string(), window, cx);
        })
    });
    rig.until("Swift requirements", |cx| dialog.read_with(cx, |d, _| d.requirements.is_some()));
    if !has_swift() {
        dialog.read_with(&rig.cx, |d, _| {
            assert!(d.missing().iter().any(|r| r.program == "swift" && r.hint.contains("swift.org/install")));
        });
        return;
    }
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.create(cx)));
    let ws = rig.ws.clone();
    rig.until("new Swift package", |cx| {
        ws.read_with(cx, |w, _| {
            w.new_project_dialog().is_none() && w.project().is_some_and(|p| p.root.ends_with("made/Hello"))
        })
    });
    let run = run(&rig);
    rig.until("Swift run configuration", |cx| {
        run.read_with(cx, |r, _| {
            r.selected_config().is_some_and(|c| c.command == "swift" && c.args == ["run", "--skip-build", "Hello"])
        })
    });
    assert!(location.join("Hello/Package.swift").is_file());
}

#[gpui_kit::test]
fn swiftlint_findings_show_in_the_editor_and_problems_and_follow_edits(cx: &mut TestAppContext) {
    if !has_swiftlint() {
        return;
    }
    let mut rig = common::rig_prepared(cx, LINTED, false, |_| {});
    rig.trust();
    let file = open_main(&mut rig);
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    rig.until("the force cast", |cx| !swiftlint_findings(&intel, cx, &file).is_empty());
    let found = swiftlint_findings(&intel, &rig.cx, &file);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0].range.start.line, found[0].severity), (1, ide_core::Severity::Error));
    assert!(found[0].message.contains("Force casts should be avoided"), "{}", found[0].message);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let v = view.clone();
    rig.until("the editor's marker", |cx| v.read_with(cx, |v, cx| v.diagnostics_shown(cx) > 0));
    let problems = rig.ws.read_with(&rig.cx, |w, _| w.problems());
    let listed = problems.read_with(&rig.cx, |p, cx| p.arranged(cx));
    assert!(listed.iter().any(|(path, items)| path == &file && !items.is_empty()), "{listed:?}");

    // Fixed in the editor, not saved: the buffer is linted.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let from = "let any: Any = 1\nlet n = any ".len();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(from..from + 7, cx);
        gpui_kit::EntityInputHandler::replace_text_in_range(s, None, "as? Int ?? 0", window, cx);
    });
    rig.until("the finding to go", |cx| swiftlint_findings(&intel, cx, &file).is_empty());
}

#[gpui_kit::test]
fn a_restricted_project_runs_no_swiftlint(cx: &mut TestAppContext) {
    if !has_swiftlint() {
        return;
    }
    let mut rig = common::rig_prepared(cx, LINTED, false, |_| {});
    let file = open_main(&mut rig);
    // Longer than the host's pause before a lint and a SwiftLint run.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < end {
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    assert!(swiftlint_findings(&intel, &rig.cx, &file).is_empty());
}

#[gpui_kit::test]
fn xcode_project_chooser_carries_the_platform_to_both_templates(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[]);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.new_project(window, cx)));
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.new_project_dialog().cloned()).unwrap();
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| d.select_id("apple-app", window, cx));
    });
    let click = |rig: &mut Rig, id: &'static str| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let at = rig.cx.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}")).center();
        rig.cx.simulate_click(at, Modifiers::default());
        rig.cx.run_until_parked();
    };
    click(&mut rig, "np-platform-ios");
    click(&mut rig, "np-template-apple-framework");
    click(&mut rig, "np-xcode-next");
    assert!(rig.cx.debug_bounds("np-xcode-bundle").is_some());
    dialog.read_with(&rig.cx, |d, cx| {
        assert_eq!(d.generator().id, "apple-framework");
        assert_eq!(d.collect(cx)["platform"], "ios");
        assert_eq!(d.collect(cx)["testing"], "swift-testing");
    });
    click(&mut rig, "np-xcode-back");
    click(&mut rig, "np-template-apple-app");
    click(&mut rig, "np-xcode-next");
    dialog.read_with(&rig.cx, |d, cx| {
        assert_eq!(d.generator().id, "apple-app");
        assert_eq!(d.collect(cx)["platform"], "ios");
        assert_eq!(d.collect(cx)["interface"], "SwiftUI");
    });
    rig.until("Xcode requirements", |cx| dialog.read_with(cx, |d, _| d.requirements.is_some()));
    if !cfg!(target_os = "macos") {
        assert!(dialog.read_with(&rig.cx, |d, _| {
            d.missing().iter().any(|r| r.program == "xcodebuild" && r.hint.contains("Xcode 16"))
        }));
    }
}

/// Captured xccov data and a representative xcresult share the same bundle, including when a
/// test fails. Run in a child so the mock tools on PATH cannot interfere with other tests.
#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn xcode_coverage_shares_the_bundle_with_the_test_tree(cx: &mut TestAppContext) {
    use ide_gpui::coverage::{self, LineState};
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    const CHILD: &str = "OPENIDEA_XCCOV_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let tools = tempfile::tempdir().unwrap();
        let script = |name: &str, body: &str| {
            let file = tools.path().join(name);
            fs::write(&file, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        };
        script(
            "xcodebuild",
            r#"
while [ "$#" -gt 0 ]; do
    case "$1" in
        -enableCodeCoverage) coverage=$2; shift ;;
        -resultBundlePath) bundle=$2; shift ;;
    esac
    shift
done
[ "$coverage" = YES ]
[ "$(basename "$bundle")" = coverage.xcresult ]
mkdir "$bundle"
pwd > "$bundle/root"
exit 65
"#,
        );
        script(
            "xcrun",
            r#"
case "$1" in
    xcresulttool)
        [ "$2 $3 $4 $5 $6" = "get test-results tests --compact --path" ]
        [ "$(cat "$7/root")" = "$PWD" ]
        cat tests.json ;;
    xccov)
        [ "$2 $4" = "view --json" ]
        [ "$(cat "$5/root")" = "$PWD" ]
        case "$3" in
            --report) cat report.json ;;
            --archive) cat archive.json ;;
            *) exit 1 ;;
        esac ;;
    *) exit 1 ;;
esac
"#,
        );
        let path = std::env::var_os("PATH").unwrap_or_default();
        let paths = std::iter::once(tools.path().to_owned()).chain(std::env::split_paths(&path));
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["xcode_coverage_shares_the_bundle_with_the_test_tree", "--nocapture"])
            .env(CHILD, "1")
            .env("PATH", std::env::join_paths(paths).unwrap())
            .status()
            .unwrap();
        assert!(result.success(), "{result}");
        return;
    }

    let mut rig = common::rig_with(cx, &[("CovDemo/Calculator.swift", "// code\n".repeat(32).as_bytes())]);
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    for (name, data) in [
        ("report.json", include_str!("../../ide-coverage/tests/fixtures/xccov-report.json")),
        ("archive.json", include_str!("../../ide-coverage/tests/fixtures/xccov-archive.json")),
        ("tests.json", include_str!("fixtures/xcresult-tests.json")),
    ] {
        fs::write(root.join(name), data.replace("/Users/me/CovDemo", &root.to_string_lossy())).unwrap();
    }
    let file = root.join("CovDemo/Calculator.swift");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("Calculator.swift", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let config = ide_run::RunConfig {
        id: "xcode:test:Cart".into(),
        name: "Cart".into(),
        kind: "xcode-test".into(),
        command: "xcodebuild".into(),
        args: ["test", "-scheme", "Cart", "-destination", "id=PHONE"].map(str::to_owned).into(),
        cwd: Some(root.into()),
        env: Default::default(),
        detected: true,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    assert!(coverage::supports(&config));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| coverage::run(w, config, cx)));
    let runs = run(&rig);
    assert_eq!(wait_exit(&mut rig, &runs, 0), Some(65));
    let tree = panel(&mut rig, &runs, 0);
    wait_counts(&mut rig, &tree, 1, 1);
    let coverage = rig.ws.read_with(&rig.cx, |w, _| w.coverage());
    rig.until("xccov suite", |cx| coverage.read_with(cx, |p, _| p.active().is_some()));
    coverage.read_with(&rig.cx, |p, _| {
        assert_eq!(p.active().unwrap().data.runner, "xccov");
        let (_, report) = p.file_coverage(&file).unwrap();
        assert_eq!((report.lines_covered, report.lines_total), (14, 17));
    });
    rig.until("coverage gutter", |cx| {
        view.read_with(cx, |v, cx| {
            let marks = v.decor.coverage_stripes(cx);
            [LineState::Covered, LineState::Partial, LineState::Uncovered]
                .into_iter()
                .all(|state| marks.iter().any(|(_, s)| *s == state))
        })
    });
}
