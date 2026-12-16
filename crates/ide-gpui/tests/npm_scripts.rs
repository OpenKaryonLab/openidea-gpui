//! The npm Scripts tool window on a pnpm workspace: packages and their scripts, Jump to Source, Run and Debug from the
//! package's own folder, refreshing on edits and removals, and nothing running by itself.

mod common;

use common::{Rig, rig_opened, rig_with};
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
use ide_gpui::run::Run;
use ide_gpui::workspace::ToolId;

const LIB: &str =
    "{\n  \"name\": \"lib\",\n  \"scripts\": {\n    \"build\": \"tsc\",\n    \"typecheck\": \"tsc --noEmit\"\n  }\n}\n";
const WEB: &str = "{\n  \"name\": \"web\",\n  \"scripts\": {\n    \"typecheck\": \"tsc --noEmit\"\n  }\n}\n";
const WEB_LINTED: &str = "{\n  \"name\": \"web\",\n  \"scripts\": {\n    \"lint\": \"eslint .\",\n    \"typecheck\": \"tsc --noEmit\"\n  }\n}\n";

const WEB_SCRIPT: &str = "npm-script-npm:web:typecheck";
const LIB_SCRIPT: &str = "npm-script-npm:lib:typecheck";
const WEB_PACKAGE: &str = "npm-package-apps/web";
const LIB_PACKAGE: &str = "npm-package-packages/lib";

fn files() -> Vec<(&'static str, &'static [u8])> {
    vec![
        ("package.json", br#"{"name": "repo", "private": true, "scripts": {"build": "echo root"}}"#),
        ("pnpm-workspace.yaml", b"packages:\n  - \"apps/*\"\n  - \"packages/*\"\n"),
        ("pnpm-lock.yaml", b"lockfileVersion: '9.0'\n"),
        ("apps/web/package.json", WEB.as_bytes()),
        ("packages/lib/package.json", LIB.as_bytes()),
        ("node_modules/ghost/package.json", br#"{"name": "ghost", "scripts": {"typecheck": "x"}}"#),
        ("dist/gen/package.json", br#"{"name": "gen", "scripts": {"typecheck": "x"}}"#),
    ]
}

fn show(rig: &mut Rig) {
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::NpmScripts, cx)));
}

/// `until` for what a timer of the project's watcher brings: the test clock does not run by itself.
fn until_ticking(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while !done(&mut rig.cx) {
        assert!(std::time::Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn click(rig: &mut Rig, selector: &'static str) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not shown")).center();
    rig.cx.simulate_click(at, Modifiers::none());
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn listed(rig: &mut Rig) {
    show(rig);
    rig.until("the packages", |cx| {
        ["npm-package-.", WEB_PACKAGE, LIB_PACKAGE, WEB_SCRIPT, LIB_SCRIPT].iter().all(|s| cx.debug_bounds(s).is_some())
    });
}

/// The file in the editor and its caret line, once `name` is open.
fn open_at(rig: &mut Rig, name: &str) -> u32 {
    let ws = rig.ws.clone();
    rig.until(name, |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(name)))
    });
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    view.read_with(&rig.cx, |v, cx| v.cursor(cx).line)
}

#[gpui_kit::test]
fn packages_list_their_scripts_and_opening_or_jumping_runs_nothing(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files());
    rig.trust();
    listed(&mut rig);
    let run = run(&rig);
    let cwds: Vec<String> = run.read_with(&rig.cx, |r, _| {
        r.configs().iter().filter_map(|c| c.cwd.as_ref().map(|d| d.0.to_string_lossy().into_owned())).collect()
    });
    assert!(cwds.iter().all(|d| !d.contains("node_modules") && !d.contains("dist")), "{cwds:?}");

    click(&mut rig, LIB_SCRIPT);
    click(&mut rig, "npm-source");
    assert_eq!(open_at(&mut rig, "packages/lib/package.json"), 4, "the caret is on the script's line");
    assert_eq!(run.read_with(&rig.cx, |r, _| r.launches()), 0);
}

#[gpui_kit::test]
fn the_view_menu_opens_the_window_and_the_keyboard_alone_reaches_a_script(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files());
    rig.trust();
    rig.cx.dispatch_action(ide_gpui::npmscripts::ShowNpmScripts);
    rig.until("the packages", |cx| cx.debug_bounds(LIB_SCRIPT).is_some());
    // The first row is selected by opening: root package, its build script, then the web package and its script.
    rig.cx.simulate_keystrokes("down down down");
    rig.cx.simulate_keystrokes("f4");
    assert_eq!(open_at(&mut rig, "apps/web/package.json"), 3);
    assert_eq!(run(&rig).read_with(&rig.cx, |r, _| r.launches()), 0);
}

#[gpui_kit::test]
fn run_starts_the_script_of_its_own_package_from_its_folder(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files());
    rig.trust();
    listed(&mut rig);
    let run = run(&rig);
    click(&mut rig, LIB_SCRIPT);
    click(&mut rig, "npm-run");
    // The tab is there before the process starts, so a machine without pnpm shows the failure in it.
    let r = run.clone();
    rig.until("the tab", |cx| r.read_with(cx, |r, _| r.tab_count() > 0));
    run.read_with(&rig.cx, |r, _| {
        let config = r.tab_config(0).unwrap();
        assert_eq!(config.id, "npm:lib:typecheck");
        assert_eq!(config.command, "pnpm");
        assert_eq!(config.args, ["run", "typecheck"]);
        assert!(config.cwd.as_ref().is_some_and(|d| d.0.ends_with("packages/lib")), "{:?}", config.cwd);
    });
}

#[gpui_kit::test]
fn debug_hands_the_debugger_the_selected_script(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("js-debug-adapter", std::path::Path::new("/")).is_some() {
        return eprintln!("skipped: js-debug-adapter is installed");
    }
    let mut rig = rig_with(cx, &files());
    rig.trust();
    listed(&mut rig);
    click(&mut rig, WEB_SCRIPT);
    click(&mut rig, "npm-debug");
    let debugger = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.until("the missing adapter", |cx| {
        debugger.read_with(cx, |d, _| d.missing().is_some() || d.message().is_some() || d.is_live())
    });
    debugger.read_with(&rig.cx, |d, _| {
        let missing = d.missing().unwrap_or_else(|| panic!("expected an install offer, got {:?}", d.message()));
        assert_eq!(missing.tool, "js-debug");
    });
    assert_eq!(run(&rig).read_with(&rig.cx, |r, _| r.launches()), 0, "Debug does not start a run");
}

#[gpui_kit::test]
fn edits_and_removals_refresh_while_folds_and_the_selection_stay(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files());
    rig.trust();
    listed(&mut rig);
    click(&mut rig, LIB_PACKAGE);
    rig.cx.simulate_keystrokes("left");
    rig.until("the folded package", |cx| cx.debug_bounds(LIB_SCRIPT).is_none());
    click(&mut rig, WEB_SCRIPT);

    std::fs::write(rig.project().join("apps/web/package.json"), WEB_LINTED).unwrap();
    until_ticking(&mut rig, "the new script", |cx| cx.debug_bounds("npm-script-npm:web:lint").is_some());
    assert!(rig.cx.debug_bounds(LIB_PACKAGE).is_some() && rig.cx.debug_bounds(LIB_SCRIPT).is_none(), "still folded");
    // The selection is the web script still: F4 opens its package.json at the script.
    rig.cx.simulate_keystrokes("f4");
    assert_eq!(open_at(&mut rig, "apps/web/package.json"), 4);

    std::fs::remove_dir_all(rig.project().join("packages/lib")).unwrap();
    until_ticking(&mut rig, "the removed package", |cx| cx.debug_bounds(LIB_PACKAGE).is_none());
    assert!(rig.cx.debug_bounds(WEB_SCRIPT).is_some());
    assert_eq!(run(&rig).read_with(&rig.cx, |r, _| r.launches()), 0);
}

#[gpui_kit::test]
fn a_restricted_project_shows_the_notice_and_runs_nothing(cx: &mut TestAppContext) {
    let mut rig = rig_opened(cx, &files(), false, true, |_| {});
    show(&mut rig);
    let run = run(&rig);
    let r = run.clone();
    rig.until("the notice", |cx| r.read_with(cx, |r, _| r.message().is_some_and(|m| m.contains("restricted"))));
    rig.until("the notice shown", |cx| cx.debug_bounds("npm-empty").is_some());
    assert!(rig.cx.debug_bounds("npm-package-.").is_none() && rig.cx.debug_bounds(LIB_SCRIPT).is_none());
    assert_eq!(run.read_with(&rig.cx, |r, _| r.launches()), 0);
}
