//! Every clickable thing in every state, through real mouse events, and every registered action with the
//! focus on the workspace and on the editor. The only assertion is that nothing panics (a view read while
//! it is being updated, a nested update, an index out of range).
//!
//! Buttons are found by sweeping a grid of clicks over the window: no list of them to keep up to date.
//! Not reached: elements smaller than the grid step, right clicks and drags (except the gutter right
//! click, tested elsewhere), keyboard-only paths inside popups, and a terminal that has the focus.
//! Excluded by name: Quit and the folder picker (and three window-manager actions the test platform
//! does not implement); there is no remote, so Push goes nowhere.

mod common;

use common::{Rig, rig};
use gpui_kit::{Entity, Focusable as _, Modifiers, TestAppContext, point, px};
use ide_gpui::run::Run;
use ide_gpui::workspace::ToolId;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};

const STEP: f32 = 16.;
const EXCLUDED: [&str; 6] = ["Quit", "OpenFolder", "GitPush", "ShowCharacterPalette", "Minimize", "Zoom"];

fn sweep(rig: &mut Rig) {
    let size = rig.cx.update(|window, _| window.viewport_size());
    let (w, h) = (f32::from(size.width), f32::from(size.height));
    let mut y = 4.;
    while y < h {
        let mut x = 4.;
        while x < w {
            rig.cx.simulate_click(point(px(x), px(y)), Modifiers::none());
            x += STEP;
        }
        y += STEP;
    }
    rig.cx.run_until_parked();
}

fn dispatch_all(rig: &mut Rig) -> usize {
    let mut names: Vec<&'static str> = rig.cx.update(|_, cx| cx.all_action_names().to_vec());
    // The registry's order differs from build to build.
    names.sort_unstable();
    let mut sent = 0;
    for name in names.into_iter().filter(|n| !EXCLUDED.iter().any(|x| n.contains(x))) {
        rig.cx.update(|window, cx| {
            if let Ok(action) = cx.build_action(name, None) {
                window.dispatch_action(action, cx);
            }
        });
        sent += 1;
    }
    rig.cx.run_until_parked();
    sent
}

fn focus_workspace(rig: &mut Rig) {
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| window.focus(&ws.read(cx).focus_handle(cx), cx));
}

fn focus_editor(rig: &mut Rig) -> bool {
    let Some(view) = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)) else { return false };
    let handle = view.read_with(&rig.cx, |v, cx| v.state.read(cx).focus_handle(cx));
    rig.cx.update(|window, cx| window.focus(&handle, cx));
    true
}

/// All of it, in one state.
fn exercise(rig: &mut Rig, state: &str) {
    focus_workspace(rig);
    let a = dispatch_all(rig);
    let b = if focus_editor(rig) { dispatch_all(rig) } else { 0 };
    for tool in ToolId::ALL {
        rig.ws.update(&mut rig.cx, |w, cx| w.show_tool(tool, cx));
        rig.cx.run_until_parked();
        sweep(rig);
    }
    println!("{state}: {a} actions on the workspace, {b} on the editor, {} tool windows swept", ToolId::ALL.len());
}

fn write_project(rig: &Rig) -> PathBuf {
    let dir = rig.project();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"dbgtest\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
        .unwrap();
    std::fs::write(dir.join("src/main.rs"), "fn main() {\n    let mut n = 0u64;\n    loop {\n        n += 1;\n        std::thread::sleep(std::time::Duration::from_millis(5));\n    }\n}\n").unwrap();
    dir.canonicalize().unwrap().join("src/main.rs")
}

fn open(rig: &mut Rig, file: &Path) {
    let file = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
}

fn run_entity(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn config(name: &str, command: &str, args: &[&str], adapter: Option<&str>, kind: &str) -> RunConfig {
    RunConfig {
        id: "test:cfg".into(),
        name: name.into(),
        kind: kind.into(),
        command: command.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: adapter.map(str::to_owned),
        allow_parallel: false,
        extras: Default::default(),
    }
}

fn select(rig: &mut Rig, config: RunConfig) {
    let run = run_entity(rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(config, cx)));
    rig.until("the configuration", |cx| {
        run.update(cx, |r, cx| {
            r.select("test:cfg", cx);
            r.selected_config().is_some_and(|c| c.id == "test:cfg")
        })
    });
}

#[gpui_kit::test]
fn restricted_project(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let file = write_project(&rig);
    open(&mut rig, &file);
    exercise(&mut rig, "restricted");
}

#[gpui_kit::test]
fn trusted_and_idle(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    select(&mut rig, config("idle", "sh", &["-c", "true"], None, "shell"));
    exercise(&mut rig, "trusted and idle");
}

#[gpui_kit::test]
fn running(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    select(&mut rig, config("sleeper", "sh", &["-c", "sleep 60"], None, "shell"));
    let run = run_entity(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.run_selected(cx)));
    exercise(&mut rig, "running");
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.close_tab(0, cx)));
}

#[gpui_kit::test]
fn dirty_editor(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("// edited\n".to_owned(), window, cx)));
    rig.cx.run_until_parked();
    exercise(&mut rig, "dirty editor");
}

fn debug_session(cx: &mut TestAppContext, stopped: bool) -> bool {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        println!("SKIPPED: lldb-dap is not installed on this machine");
        return false;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    if stopped {
        let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
        rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, 3, cx)));
    }
    select(&mut rig, config("dbgtest", "cargo", &["run", "--target-dir", "target"], Some("lldb-dap"), "cargo"));
    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    if stopped {
        rig.until("a stop", |cx| d.read_with(cx, |d, _| d.is_stopped() && !d.variable_rows().is_empty()));
    } else {
        rig.until("a running session", |cx| d.read_with(cx, |d, _| d.is_live() && !d.is_stopped()));
    }
    exercise(&mut rig, if stopped { "debug stopped" } else { "debug running" });
    // The sweep may have pressed Debug again: end every session it left.
    let d = dbg.clone();
    rig.until("the end", |cx| {
        d.update(cx, |d, cx| {
            for (id, _) in d.sessions() {
                d.select_session(id, cx);
                d.stop(cx);
            }
            !d.is_live()
        })
    });
    true
}

#[gpui_kit::test]
fn debug_session_running(cx: &mut TestAppContext) {
    debug_session(cx, false);
}

/// Whether the breakpoint stop reaches the session within the rig's wait depends on the lldb-dap
/// build: it passes with Ubuntu's lldb-dap 18 on some runs and not on others, and failed in a
/// local macOS run, with no change to the code. `cargo test -- --ignored` runs it.
#[gpui_kit::test]
#[ignore = "real lldb-dap session: the breakpoint stop arrives late or never with some lldb-dap builds"]
fn debug_session_stopped(cx: &mut TestAppContext) {
    debug_session(cx, true);
}

#[gpui_kit::test]
fn no_project(cx: &mut TestAppContext) {
    use gpui_kit::{AppContext as _, VisualTestContext, WindowOptions};
    use ide_gpui::backend::{Backend, Dirs};
    use ide_gpui::workspace::Workspace;
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().to_path_buf();
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| cx.new(|cx| Workspace::new(None, window, cx)))
            .unwrap()
    });
    let mut rig = Rig { dir, ws, cx: VisualTestContext::from_window(handle, cx) };
    exercise(&mut rig, "no project");
}
