//! Breakpoints in the editor gutter, and a real debug session of a tiny cargo project through the host and lldb-dap.

mod common;

use common::{Rig, rig};
use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext, point, px};
use ide_gpui::breakpoints::{self, Breakpoints};
use ide_gpui::debug::Debugger;
use ide_gpui::run::Run;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};

const PROGRAM: &str = "fn main() {
    let pid = std::process::id();
    let mut total = 0;
    for i in 0..5 {
        total += i * 2;
    }
    println!(\"total={total} pid={pid}\");
    std::process::exit(7);
}
";

/// 0-based line of `total += i * 2;`
const LOOP_LINE: u32 = 4;

fn write_project(rig: &Rig) -> PathBuf {
    let dir = rig.project();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"dbgtest\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
        .unwrap();
    std::fs::write(dir.join("src/main.rs"), PROGRAM).unwrap();
    dunce::canonicalize(&dir).unwrap().join("src/main.rs")
}

fn open(rig: &mut Rig, file: &Path) {
    let file = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
}

fn breakpoints(rig: &mut Rig) -> Entity<Breakpoints> {
    rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone())
}

fn debugger(rig: &mut Rig) -> Entity<Debugger> {
    rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone())
}

fn lines(rig: &mut Rig, file: &Path) -> Vec<u32> {
    breakpoints(rig).read_with(&rig.cx, |b, _| b.in_file(file).iter().map(|bp| bp.line).collect())
}

/// The window position of the line-number gutter beside `row`.
fn gutter_at(rig: &mut Rig, row: usize) -> gpui_kit::Point<gpui_kit::Pixels> {
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.run_until_parked();
    let bounds = state.read_with(&rig.cx, |s, _| s.row_bounds(row)).expect("the row is laid out");
    point(bounds.origin.x + px(6.), bounds.origin.y + bounds.size.height / 2.)
}

#[gpui_kit::test]
fn a_native_watchpoint_is_gone_when_the_session_ends(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| {
            b.add_watchpoint("0x7ffd0010/4".into(), "x".into(), "write", Some("lldb-dap"), cx);
            b.add_watchpoint("a.B#f".into(), "f".into(), "write", Some("java-debug"), cx);
            b.set_live(true, cx);
            b.set_live(false, cx);
        })
    });
    let ids: Vec<String> = bps.read_with(&rig.cx, |b, _| b.watchpoints().iter().map(|w| w.data_id.clone()).collect());
    assert_eq!(ids, ["a.B#f"]);
}

#[gpui_kit::test]
fn the_gutter_toggles_breakpoints_and_they_follow_edits_and_restarts(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);

    let at = gutter_at(&mut rig, 4);
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert_eq!(lines(&mut rig, &file), [4]);
    let at = gutter_at(&mut rig, 6);
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    assert_eq!(lines(&mut rig, &file), [4, 6]);
    let at = gutter_at(&mut rig, 6);
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    assert_eq!(lines(&mut rig, &file), [4], "a second click removes it");

    // Text typed at the start of the file pushes the breakpoint down with its line.
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("// one\n// two\n".to_owned(), window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(lines(&mut rig, &file), [6]);

    // A right click on the gutter opens its menu and adds nothing; on a breakpoint's icon it edits that breakpoint.
    let at = gutter_at(&mut rig, 1);
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(lines(&mut rig, &file), [6]);
    assert!(rig.cx.debug_bounds("gutter-menu-0").is_some());
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("gutter-menu-0").is_none());
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(lines(&mut rig, &file), [1, 6]);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let icons = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::Icons).unwrap();
        point(x + width / 2., s.row_bounds(1).unwrap().center().y)
    });
    rig.cx.simulate_mouse_down(icons, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(icons, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("gutter-menu-0").is_none(), "a breakpoint has its own popup");
    assert_eq!(lines(&mut rig, &file), [1, 6]);

    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.update(&file, 6, |bp| bp.condition = Some("i == 3".into()), cx)));
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    let store = rig.dir.path().join("config/breakpoints.json");
    let saved = breakpoints::load(&store, &root);
    assert_eq!(
        saved[&file].iter().map(|b| (b.line, b.condition.clone())).collect::<Vec<_>>(),
        [(1, None), (6, Some("i == 3".into()))]
    );

    // Closing and opening the project again brings them back.
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.set_project(None, true, cx)));
    assert!(lines(&mut rig, &file).is_empty());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.set_project(Some(root.clone()), true, cx)));
    assert_eq!(lines(&mut rig, &file), [1, 6]);

    // The host got them too.
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let at = file.clone();
    rig.until("the host's list", |_| {
        ide_host::ops::debug::debug_breakpoint_states(&host, at.clone())
            .is_ok_and(|s| s.iter().map(|s| s.line).eq([1, 6]))
    });
}

fn config(args: &[&str]) -> RunConfig {
    RunConfig {
        id: "test:cargo".into(),
        name: "dbgtest".into(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("lldb-dap".into()),
        allow_parallel: false,
        extras: Default::default(),
    }
}

fn select(rig: &mut Rig, config: RunConfig) {
    let id = config.id.clone();
    let run: Entity<Run> = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(config, cx)));
    // A reload that started before the save can finish after it and move the selection to another configuration.
    rig.until("the configuration", |cx| {
        run.update(cx, |r, cx| {
            r.select(&id, cx);
            r.selected_config().is_some_and(|c| c.id == id)
        })
    });
}

fn has_var(d: &Debugger, name: &str) -> bool {
    d.variable_rows().iter().any(|v| v.1 == name)
}

/// A killed program can linger as a zombie until its parent is reaped; that is dead.
fn alive(pid: &str) -> bool {
    if cfg!(windows) {
        return ide_core::process::process_alive(pid.trim().parse().unwrap());
    }
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

#[gpui_kit::test]
fn a_real_session_stops_steps_evaluates_and_ends(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| {
            b.toggle(&file, LOOP_LINE, cx);
            b.update(&file, LOOP_LINE, |bp| bp.condition = Some("i == 3".into()), cx);
        })
    });
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.run_until_parked();
    let button = rig.cx.debug_bounds("run-debug").expect("the Debug button");
    rig.cx.simulate_click(button.center(), Modifiers::default());

    let d = dbg.clone();
    rig.until("a stop or a start failure", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()));
    if let Some(message) = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned)) {
        // macOS refuses debugging until developer-tools access is on; the message has to say why.
        common::skipped(&format!("debugging is refused by the host: {message}"));
        assert!(!message.trim().is_empty());
        return;
    }
    let d = dbg.clone();
    rig.until("the frames and variables", |cx| d.read_with(cx, |d, _| !d.frames().is_empty() && has_var(d, "pid")));

    // Stopped at the breakpoint on the iteration the condition names.
    let (frames, location, vars) = dbg.read_with(&rig.cx, |d, _| (d.frames(), d.location(), d.variable_rows()));
    assert_eq!(location, Some((file.clone(), LOOP_LINE)), "{frames:?}");
    assert!(frames[0].0.contains("main"), "{frames:?}");
    let (states, list) = dbg.read_with(&rig.cx, |d, _| (d.thread_states(), d.frame_list()));
    assert!(states.iter().any(|t| t.2 == ide_gpui::debug::ThreadState::AtBreakpoint), "{states:?}");
    assert!(!list[0].library, "the program's own frame is not library code");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.copy_stack(cx)));
    let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert!(copied.is_some_and(|t| t.contains("main") && t.contains("main.rs")), "the stack is on the clipboard");
    let value = |name: &str| vars.iter().find(|v| v.1 == name).map(|v| v.2.clone());
    assert_eq!(value("i").as_deref(), Some("3"), "{vars:?}");
    assert_eq!(value("total").as_deref(), Some("6"), "{vars:?}");
    let pid = value("pid").expect("pid");
    assert!(alive(&pid));

    // The band follows the stop in the editor.
    let tab = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    assert_eq!(tab.read_with(&rig.cx, |v, _| v.path.clone()), file);

    // Selecting another frame moves the location and the variables; selecting the first brings them back.
    if frames.len() > 1 && frames[1].1.is_some() {
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.select_frame(1, cx)));
        let d = dbg.clone();
        rig.until("the second frame", |cx| {
            d.read_with(cx, |d, _| d.location().is_some_and(|l| l.0 != file) && !has_var(d, "pid"))
        });
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.select_frame(0, cx)));
        let d = dbg.clone();
        rig.until("the first frame", |cx| {
            d.read_with(cx, |d, _| d.location() == Some((file.clone(), LOOP_LINE)) && has_var(d, "pid"))
        });
    } else {
        println!("only one frame with a source: frame selection not checked");
    }

    // The hover of an identifier shows its value.
    let hover = dbg.update(&mut rig.cx, |d, cx| d.hover_value("total".into(), cx)).expect("a stopped session answers");
    let hovered = std::rc::Rc::new(std::cell::RefCell::new(None));
    let slot = hovered.clone();
    rig.cx.update(|_, cx| cx.spawn(async move |_| *slot.borrow_mut() = Some(hover.await)).detach());
    rig.until("the hover value", |_| hovered.borrow().is_some());
    assert!(hovered.borrow().clone().flatten().is_some_and(|v| v.contains("= 6")));

    // Step over moves to another line.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.step(ide_dap::StepKind::Over, cx)));
    let d = dbg.clone();
    rig.until("the step", |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.location().is_some_and(|l| l.1 != LOOP_LINE) && has_var(d, "total"))
    });
    let moved = dbg.read_with(&rig.cx, |d, _| d.location().unwrap());
    assert!(moved.1 == 3 || moved.1 == 5, "{moved:?}");
    let vars = dbg.read_with(&rig.cx, |d, _| d.variable_rows());
    assert_eq!(vars.iter().find(|v| v.1 == "total").map(|v| v.2.as_str()), Some("12"), "{vars:?}");

    // Evaluate and a watch.
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.evaluate("total + 1".into(), cx);
            d.add_watch("total".into(), cx);
        })
    });
    let d = dbg.clone();
    rig.until("the evaluation", |cx| {
        d.read_with(cx, |d, _| {
            d.console_text().contains("13") && d.watch_rows().iter().any(|w| w.0 == "total" && w.1.contains("= 12"))
        })
    });

    // Remove the breakpoint and let it run to the end: the exit code arrives and everything clears.
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.remove(&file, LOOP_LINE, cx)));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let at = file.clone();
    rig.until("the removal to reach the host", |_| {
        ide_host::ops::debug::debug_breakpoint_states(&host, at.clone()).is_ok_and(|s| s.is_empty())
    });
    let shown = |rig: &Rig| {
        let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("the editor");
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        state.read_with(&rig.cx, |s, _| s.inlay_hints().iter().map(|h| h.label.to_string()).collect::<Vec<_>>())
    };
    let values = shown(&rig);
    assert!(values.iter().any(|v| v.contains("total: ")), "the locals sit at the line ends: {values:?}");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live() && d.finished().is_some()));
    let ws = rig.ws.clone();
    rig.until("the values to clear", |cx| {
        let view = ws.read_with(cx, |w, cx| w.active_editor(cx)).expect("the editor");
        let state = view.read_with(cx, |v, _| v.state.clone());
        state.read_with(cx, |s, _| s.inlay_hints().is_empty())
    });
    assert!(shown(&rig).is_empty(), "no values once the program runs on");
    dbg.read_with(&rig.cx, |d, _| {
        let finished = d.finished().unwrap();
        assert_eq!(finished.code, Some(7));
        let out: Vec<_> = finished.console.iter().map(|l| l.text.as_str()).collect();
        assert!(out.iter().any(|l| l.contains("total=20")), "{out:?}");
        assert!(d.location().is_none() && d.frames().is_empty() && d.variable_rows().is_empty());
    });
    rig.until("the process to be gone", |_| !alive(&pid));

    // A second session, stopped on purpose: stop kills the program.
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the second stop", |cx| d.read_with(cx, |d, _| d.is_stopped() && has_var(d, "pid")));
    let pid = dbg
        .read_with(&rig.cx, |d, _| d.variable_rows().iter().find(|v| v.1 == "pid").map(|v| v.2.clone()))
        .expect("pid");
    assert!(alive(&pid));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    rig.until("the program to be killed", |_| !alive(&pid));
}

#[gpui_kit::test]
fn a_session_that_cannot_start_shows_the_reason(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    write_project(&rig);
    let mut broken = config(&["run"]);
    broken.debug_adapter = Some("php-debug".into());
    select(&mut rig, broken);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the message", |cx| d.read_with(cx, |d, _| d.message().is_some()));
    let message = dbg.read_with(&rig.cx, |d, _| d.message().unwrap().to_owned());
    assert!(message.contains("not supported yet"), "{message}");
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()));
    assert!(dbg.read_with(&rig.cx, |d, _| d.sessions().is_empty() && d.missing().is_none()));
}

#[gpui_kit::test]
fn a_restricted_project_does_not_debug(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    write_project(&rig);
    let dbg = debugger(&mut rig);
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    rig.cx.run_until_parked();
    let message = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(message.is_some_and(|m| m.contains("restricted mode")));
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()));
}

#[gpui_kit::test]
fn several_sessions_keep_their_own_state_and_can_be_selected(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    let mut pids = Vec::new();
    for n in 1..=2 {
        // The same configuration would replace its session: the second one is another configuration.
        if n == 2 {
            let mut other = config(&["run", "--target-dir", "target"]);
            other.id = "test:cargo-b".into();
            other.name = "dbgtest-b".into();
            select(&mut rig, other);
        }
        let before = dbg.read_with(&rig.cx, |d, _| d.active());
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
        let d = dbg.clone();
        rig.until("a stop", |cx| {
            d.read_with(cx, |d, _| {
                d.sessions().len() == n && d.active() != before && d.is_stopped() && has_var(d, "pid")
            })
        });
        let pid = dbg.read_with(&rig.cx, |d, _| d.variable_rows().iter().find(|v| v.1 == "pid").map(|v| v.2.clone()));
        pids.push(pid.expect("pid"));
    }
    assert_ne!(pids[0], pids[1]);
    let ids: Vec<_> = dbg.read_with(&rig.cx, |d, _| d.sessions().into_iter().map(|s| s.0).collect());
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.active()), Some(ids[1]), "the one that stopped last is shown");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.select_session(ids[0], cx)));
    let (first, second) = (pids[0].clone(), pids[1].clone());
    let d = dbg.clone();
    rig.until("the first session's variables", |cx| {
        d.read_with(cx, |d, _| {
            d.active() == Some(ids[0]) && d.variable_rows().iter().any(|v| v.1 == "pid" && v.2 == first)
        })
    });
    assert!(alive(&second));
    for id in &ids {
        rig.cx.update(|_, cx| {
            dbg.update(cx, |d, cx| {
                d.select_session(*id, cx);
                d.stop(cx)
            })
        });
    }
    let d = dbg.clone();
    rig.until("both sessions to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    rig.until("both programs to die", |_| !alive(&pids[0]) && !alive(&pids[1]));
}

/// Rebuilding a binary that an earlier session left running (same path) used to leave the new session
/// without a first stop; whatever the adapter does, Stop must end the session.
#[gpui_kit::test]
fn a_session_over_a_rebuilt_running_binary_stops_or_can_be_stopped(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let project = rig.project();
    std::fs::write(&file, "fn main() {\n    std::thread::sleep(std::time::Duration::from_secs(120));\n}\n").unwrap();
    let built = std::process::Command::new("cargo")
        .args(["build", "--target-dir", "target"])
        .current_dir(&project)
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .unwrap();
    assert!(built.success());
    let mut holder = std::process::Command::new(project.join("target/debug/dbgtest")).spawn().unwrap();
    std::fs::write(&file, PROGRAM).unwrap();
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let started = std::time::Instant::now();
    let d = dbg.clone();
    rig.until("a stop or a failure", |cx| {
        d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()) || started.elapsed().as_secs() > 15
    });
    let stopped = dbg.read_with(&rig.cx, |d, _| d.is_stopped());
    println!("rebuilt over a running binary: stopped={stopped}");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    holder.kill().ok();
    holder.wait().ok();
}

#[gpui_kit::test]
fn run_to_cursor_stops_at_the_cursor_line(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the first stop", |cx| d.read_with(cx, |d, _| d.is_stopped() && has_var(d, "total")));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.goto(ide_core::Pos::new(6, 0), window, cx)));
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.remove(&file, LOOP_LINE, cx)));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let at = file.clone();
    rig.until("the removal to reach the host", |_| {
        ide_host::ops::debug::debug_breakpoint_states(&host, at.clone()).is_ok_and(|s| s.is_empty())
    });
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.run_to_cursor(cx)));
    let d = dbg.clone();
    rig.until("the stop at the cursor", |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.location() == Some((file.clone(), 6)) && has_var(d, "total"))
    });
    let vars = dbg.read_with(&rig.cx, |d, _| d.variable_rows());
    assert_eq!(vars.iter().find(|v| v.1 == "total").map(|v| v.2.as_str()), Some("20"), "{vars:?}");
    use gpui_kit::component::WindowExt as _;
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.simulate_keystrokes("alt-f8");
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|window, cx| window.has_active_dialog(cx)), "alt-F8 opens the Evaluate dialog");
    rig.cx.simulate_input("total");
    rig.cx.simulate_keystrokes("enter");
    let d = dbg.clone();
    rig.until("the result tree", |cx| d.read_with(cx, |d, _| !d.eval_rows().is_empty()));
    let rows = dbg.read_with(&rig.cx, |d, _| d.eval_rows());
    assert!(rows[0].3.ends_with("20"), "{rows:?}");
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task = rig.cx.update(|_, cx| {
        backend.call_trusted(cx, |host, w| async move {
            let filters = ide_host::ops::debug::debug_exception_filters(&host, &w)?;
            let first = filters.iter().flat_map(|s| s.filters.iter()).next().map(|f| f.filter.clone());
            if let Some(f) = &first {
                ide_host::ops::debug::debug_set_exception_breakpoints(&host, [(f.clone(), true)].into()).await?;
            }
            Ok((filters.len(), first))
        })
    });
    let (tx, rx) = std::sync::mpsc::channel();
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(tx.send(task.await))).detach());
    let mut out = None;
    rig.until("the host answer", |_| {
        out = rx.try_recv().ok();
        out.is_some()
    });
    let (sessions, first) = out.unwrap().expect("the host takes the choice");
    assert_eq!(sessions, 1);
    assert!(first.is_some(), "the adapter offers filters");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn pause_stops_a_running_program(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    std::fs::write(
        &file,
        "fn main() {\n    let mut n = 0u64;\n    loop {\n        n += 1;\n        std::thread::sleep(std::time::Duration::from_millis(5));\n    }\n}\n",
    )
    .unwrap();
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("a running session", |cx| d.read_with(cx, |d, _| d.is_live() && !d.is_stopped()));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(25);
    // A pause before the program has started is refused; ask again until it takes.
    while !dbg.read_with(&rig.cx, |d, _| d.is_stopped()) {
        assert!(std::time::Instant::now() < end, "never paused");
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.pause(cx)));
        for _ in 0..100 {
            rig.cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    let d = dbg.clone();
    rig.until("the frames", |cx| d.read_with(cx, |d, _| !d.frames().is_empty()));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn a_missing_adapter_offers_its_install_and_leaves_no_session(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("dlv", Path::new("/")).is_some() {
        common::skipped("delve is installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    std::fs::write(file.with_file_name("main.go"), "package main\nfunc main() {}\n").unwrap();
    let mut go = config(&["run", "."]);
    (go.kind, go.command, go.debug_adapter) = ("go".into(), "go".into(), Some("delve".into()));
    select(&mut rig, go);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the missing adapter", |cx| d.read_with(cx, |d, _| d.missing().is_some() || d.message().is_some()));
    dbg.read_with(&rig.cx, |d, _| {
        let missing = d.missing().expect("a missing adapter, not a failure message");
        assert!(missing.title.contains("Delve"), "{missing:?}");
        assert!(!missing.note.contains("Settings"), "{missing:?}");
        assert!(!missing.installing && missing.progress.is_none(), "nothing is downloaded before the click");
        assert!(!d.is_live() && d.sessions().is_empty());
    });
}

#[gpui_kit::test]
fn a_detected_codelldb_configuration_runs_under_lldb_dap_when_codelldb_is_missing(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none()
        || ide_dap::adapter::resolve_binary("codelldb", Path::new("/")).is_some()
    {
        common::skipped("needs lldb-dap and no codelldb");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    let mut detected = config(&["run", "--target-dir", "target"]);
    detected.debug_adapter = Some("codelldb".into());
    select(&mut rig, detected);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    // The banner that says lldb-dap runs instead shows as soon as the session starts, before the stop.
    rig.until("a stop", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()));
    dbg.read_with(&rig.cx, |d, _| {
        assert!(d.is_stopped(), "{:?} {:?}", d.message(), d.missing());
        assert!(d.missing().is_none_or(|m| m.tool == "codelldb"), "{:?}", d.missing());
    });
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
}

#[gpui_kit::test]
fn a_launch_the_adapter_rejects_returns_to_not_started_with_the_full_reason(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    write_project(&rig);
    std::fs::write(rig.project().join("notexec"), "plain text\n").unwrap();
    let mut bad = config(&[]);
    (bad.kind, bad.command) = ("shell".into(), "./notexec".into());
    select(&mut rig, bad);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the failure", |cx| d.read_with(cx, |d, _| d.message().is_some()));
    // The sessions the failed start announced are pruned once the host has answered.
    rig.until("no session left", |cx| d.read_with(cx, |d, _| d.sessions().is_empty() && !d.is_live()));
    let message = dbg.read_with(&rig.cx, |d, _| d.message().unwrap().to_owned());
    assert!(message.starts_with("Cannot debug: ") && message.len() > 20, "{message}");
}

#[gpui_kit::test]
fn debug_menu_items_are_available_only_when_they_can_run(cx: &mut TestAppContext) {
    use ide_gpui::debug::{PauseDebug, Resume, StartDebug, StepOver, StopDebug, ToggleBreakpoint};
    fn available(rig: &mut Rig, action: &dyn gpui_kit::Action) -> bool {
        rig.cx.run_until_parked();
        rig.cx.update(|window, cx| window.is_action_available(action, cx))
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    assert!(!available(&mut rig, &StartDebug), "no configuration selected yet");
    assert!(!available(&mut rig, &ToggleBreakpoint), "no editor");
    open(&mut rig, &file);
    assert!(available(&mut rig, &ToggleBreakpoint));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    assert!(available(&mut rig, &StartDebug));
    for idle in [&StepOver as &dyn gpui_kit::Action, &Resume, &PauseDebug, &StopDebug] {
        assert!(!available(&mut rig, idle), "{idle:?}", idle = idle.name());
    }
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("a stop", |cx| d.read_with(cx, |d, _| d.is_stopped()));
    assert!(available(&mut rig, &StepOver) && available(&mut rig, &Resume) && available(&mut rig, &StopDebug));
    assert!(!available(&mut rig, &PauseDebug), "it is paused already");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    assert!(!available(&mut rig, &StepOver));
}

#[gpui_kit::test]
fn debug_pressed_again_replaces_the_session_of_the_same_configuration(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.start(cx);
            d.start(cx);
        })
    });
    let d = dbg.clone();
    rig.until("the first stop", |cx| {
        d.read_with(cx, |d, _| (d.is_stopped() && has_var(d, "pid")) || d.message().is_some())
    });
    if let Some(message) = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned)) {
        common::skipped(&format!("debugging is refused by the host: {message}"));
        return;
    }
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.sessions().len()), 1, "a second press while starting does nothing");
    let pid_of = |rig: &mut Rig| {
        dbg.read_with(&rig.cx, |d, _| d.variable_rows().iter().find(|v| v.1 == "pid").map(|v| v.2.clone()))
            .expect("pid")
    };
    let first = pid_of(&mut rig);
    assert!(alive(&first));

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    rig.until("the program of the first session to be gone", |_| !alive(&first));
    let d = dbg.clone();
    let old = first.clone();
    rig.until("the second stop", |cx| {
        d.read_with(cx, |d, _| {
            let pid = d.variable_rows().iter().find(|v| v.1 == "pid").map(|v| v.2.clone());
            d.is_stopped() && pid.is_some_and(|p| p != old) && d.sessions().len() == 1
        })
    });
    let second = pid_of(&mut rig);
    assert_ne!(first, second);
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.sessions().len()), 1);
    assert!(alive(&second));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    rig.until("the program to be killed", |_| !alive(&second));
}

#[gpui_kit::test]
fn cmd_r_in_the_debug_window_reruns_a_session_that_has_ended(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the first stop", |cx| {
        d.read_with(cx, |d, _| (d.is_stopped() && has_var(d, "pid")) || d.message().is_some())
    });
    if let Some(message) = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned)) {
        common::skipped(&format!("debugging is refused by the host: {message}"));
        return;
    }
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.run_until_parked();
    let tab = rig.cx.debug_bounds("dbg-tab-console").expect("the Console tab").center();
    rig.cx.simulate_click(tab, Modifiers::default());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-r");
    let d = dbg.clone();
    rig.until("the session again", |cx| d.read_with(cx, |d, _| d.is_stopped() && has_var(d, "pid")));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
}

#[gpui_kit::test]
fn the_breakpoints_list_has_an_edit_button_that_opens_the_editor(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
    let view = rig.cx.debug_bounds("dbg-view-bps").expect("the View Breakpoints button");
    rig.cx.simulate_click(view.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert!(!rig.cx.update(|window, cx| window.has_active_dialog(cx)));
    let edit = rig.cx.debug_bounds("dbg-bp-edit-0").expect("an Edit button in the row");
    rig.cx.simulate_click(edit.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|window, cx| window.has_active_dialog(cx)));
}

#[gpui_kit::test]
fn the_toolbar_has_icon_buttons_in_the_web_order_and_mute_reaches_the_breakpoints(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
    let order = [
        "dbg-rerun",
        "dbg-stop",
        "dbg-resume",
        "dbg-pause",
        "dbg-over",
        "dbg-into",
        "dbg-out",
        "dbg-view-bps",
        "dbg-mute",
        "dbg-to",
        "dbg-point",
    ];
    let xs: Vec<_> =
        order.iter().map(|id| rig.cx.debug_bounds(id).unwrap_or_else(|| panic!("button {id}")).origin.x).collect();
    assert!(xs.windows(2).all(|w| w[0] < w[1]), "{xs:?}");
    for tab in ["dbg-tab-threads", "dbg-tab-console"] {
        assert!(rig.cx.debug_bounds(tab).is_some(), "{tab}");
    }
    assert_eq!(bps.read_with(&rig.cx, |b, _| b.for_host().len()), 1);
    let mute = rig.cx.debug_bounds("dbg-mute").expect("mute").center();
    rig.cx.simulate_click(mute, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(bps.read_with(&rig.cx, |b, _| b.is_muted() && b.for_host().is_empty() && b.all().count() == 1));
    rig.cx.simulate_click(mute, Modifiers::default());
    assert!(bps.read_with(&rig.cx, |b, _| !b.is_muted() && b.for_host().len() == 1));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.simulate_keystrokes("cmd-shift-f8");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("bpd-lines").is_some(), "cmd-shift-F8 opens the Breakpoints dialog");
}

#[gpui_kit::test]
fn watches_are_edited_removed_and_kept_for_the_project(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let dbg = debugger(&mut rig);
    rig.cx.run_until_parked();
    let names = |rig: &Rig, dbg: &Entity<Debugger>| {
        dbg.read_with(&rig.cx, |d, _| d.watch_rows().into_iter().map(|r| r.0).collect::<Vec<_>>())
    };
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.add_watch("x + 1".into(), cx);
            d.add_watch("y".into(), cx);
            d.edit_watch(0, "x + 2".into(), cx);
        })
    });
    assert_eq!(names(&rig, &dbg), ["x + 2", "y"]);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.remove_watch(1, cx)));
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    let saved = ide_gpui::dbgdata::load(&rig.dir.path().join("config/debugger.json"), &root);
    assert_eq!(saved.watches, ["x + 2"]);
}

#[gpui_kit::test]
fn the_stopped_line_keeps_its_band_under_the_caret(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let dbg = debugger(&mut rig);
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.run_until_parked();
    assert_eq!(state.read_with(&rig.cx, |s, _| s.active_fill_row()), Some(0), "the caret row is filled");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_at(file.clone(), 0, cx)));
    rig.cx.run_until_parked();
    assert_eq!(state.read_with(&rig.cx, |s, _| s.active_fill_row()), None, "the stopped row has its own band");
}

#[gpui_kit::test]
fn stopping_ends_a_session_the_host_no_longer_lists(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_at(file.clone(), 0, cx)));
    assert!(dbg.read_with(&rig.cx, |d, _| d.is_live()));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let started = std::time::Instant::now();
    rig.until("the session is over", |cx| dbg.read_with(cx, |d, _| !d.is_live()));
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "ended only by the grace timer");
}

#[gpui_kit::test]
fn the_evaluate_field_shows_its_result_in_the_variables_tree(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_at(file.clone(), 0, cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
    let field = rig.cx.debug_bounds("dbg-eval-field").expect("the Evaluate field");
    rig.cx.simulate_click(field.center(), Modifiers::default());
    rig.cx.simulate_input("1 + 1");
    rig.cx.simulate_keystrokes("enter");
    rig.until("the result row", |cx| dbg.read_with(cx, |d, _| !d.eval_rows().is_empty()));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("dbg-eval-0").is_some(), "the result is a row of the tree");
}

#[gpui_kit::test]
fn the_more_button_opens_the_menu_of_force_and_smart_steps(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
    let more = rig.cx.debug_bounds("dbg-more").expect("more button").center();
    rig.cx.simulate_click(more, Modifiers::default());
    rig.cx.run_until_parked();
    for id in [1, 2, 3, 5, 7, 8, 9] {
        let key: &'static str = Box::leak(format!("dbg-menu-{id}").into_boxed_str());
        assert!(rig.cx.debug_bounds(key).is_some(), "row {id}");
    }
}

#[gpui_kit::test]
fn up_and_down_in_the_console_field_walk_the_typed_expressions(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.remember(true, "one");
            d.remember(true, "two");
            d.show_tab(ide_gpui::debug::DebugTab::Console, cx);
        })
    });
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
    let field = rig.cx.debug_bounds("dbg-console-field").expect("the console field").center();
    rig.cx.simulate_click(field, Modifiers::default());
    let newest = |rig: &Rig| dbg.read_with(&rig.cx, |d, _| d.history(true).first().cloned());
    rig.cx.simulate_keystrokes("up up enter");
    rig.cx.run_until_parked();
    assert_eq!(newest(&rig).as_deref(), Some("one"));
    rig.cx.simulate_keystrokes("up down up up enter");
    rig.cx.run_until_parked();
    assert_eq!(newest(&rig).as_deref(), Some("two"));
}

#[gpui_kit::test]
fn enter_in_the_evaluate_dialog_keeps_it_open_for_the_result(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_at(file.clone(), 0, cx)));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.simulate_keystrokes("alt-f8");
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|window, cx| window.has_active_dialog(cx)), "alt-F8 opens the Evaluate dialog");
    rig.cx.simulate_input("total");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|window, cx| window.has_active_dialog(cx)), "Enter runs the expression, the dialog stays");
}

#[gpui_kit::test]
fn child_processes_are_picked_from_the_tab_of_their_launch(cx: &mut TestAppContext) {
    use ide_core::DebugSessionId as Id;
    use ide_core::event::DebugEvent as E;
    let mut rig = rig(cx);
    rig.trust();
    let dbg = debugger(&mut rig);
    for (id, name, parent) in [(7, "main", None), (8, "worker", Some(Id(7))), (9, "grandchild", Some(Id(8)))] {
        let started = E::Started { name: name.into(), adapter: "js-debug".into(), parent };
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.deliver(Id(id), &started, cx)));
    }
    show_debug(&mut rig);
    at(&mut rig, "dbg-session-7");
    for child in ["dbg-session-8", "dbg-session-9"] {
        assert!(rig.cx.debug_bounds(child).is_none(), "{child} is no tab");
    }
    rig.cx.simulate_resize(gpui_kit::size(px(900.), px(600.)));
    let shown = at(&mut rig, "dbg-processes");
    assert!(shown.right() <= px(900.), "a narrow window still shows the processes: {shown:?}");
    let processes = shown.center();
    rig.cx.simulate_click(processes, Modifiers::default());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("down down enter");
    rig.cx.run_until_parked();
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.active()), Some(Id(9)));
    at(&mut rig, "dbg-session-7");
    let main = at(&mut rig, "dbg-session-7").center();
    rig.cx.simulate_click(main, Modifiers::default());
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.active()), Some(Id(7)));
}

#[gpui_kit::test]
fn a_late_output_of_an_ended_session_does_not_bring_it_back(cx: &mut TestAppContext) {
    use ide_core::event::DebugEvent as E;
    let mut rig = rig(cx);
    let dbg = debugger(&mut rig);
    let id = ide_core::DebugSessionId(7);
    let started = E::Started { name: "t".into(), adapter: "java".into(), parent: None };
    for event in [started, E::Terminated, E::Output { category: "stdout".into(), output: "late\n".into() }] {
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.deliver(id, &event, cx)));
    }
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()));
}

#[gpui_kit::test]
fn a_session_that_ended_before_its_start_was_reported_can_be_rerun(cx: &mut TestAppContext) {
    use ide_core::event::DebugEvent as E;
    let mut rig = rig(cx);
    let dbg = debugger(&mut rig);
    let id = ide_core::DebugSessionId(8);
    let started = E::Started { name: "t".into(), adapter: "lldb-dap".into(), parent: None };
    for event in [started, E::Exited { code: 7, signal: None }, E::Terminated] {
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.deliver(id, &event, cx)));
    }
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.started_for_test(id, config(&["run"]), cx)));
    let (live, rerun, active, code) =
        dbg.read_with(&rig.cx, |d, _| (d.is_live(), d.can_rerun(), d.active(), d.finished().and_then(|f| f.code)));
    assert_eq!((live, rerun, active, code), (false, true, None, Some(7)));
}

#[gpui_kit::test]
fn a_click_in_the_debug_window_moves_the_key_focus_into_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.run_until_parked();
    let in_panel =
        |rig: &mut Rig| rig.cx.update(|window, _| window.context_stack().iter().any(|c| c.contains("DebugPanel")));
    assert!(!in_panel(&mut rig));
    for id in ["dbg-tab-console", "dbg-tab-threads"] {
        let tab = rig.cx.debug_bounds(id).expect("a tab").center();
        rig.cx.simulate_click(tab, Modifiers::default());
        rig.cx.run_until_parked();
        assert!(in_panel(&mut rig), "after a click on {id}");
    }
}

#[gpui_kit::test]
fn cmd_r_with_the_key_focus_in_the_debug_window_runs_the_session_again(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.end_session_for_test("dbgtest", config(&[]), cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.run_until_parked();
    let tab = rig.cx.debug_bounds("dbg-tab-console").expect("the Console tab").center();
    rig.cx.simulate_click(tab, Modifiers::default());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-r");
    let d = dbg.clone();
    rig.until("a start or its refusal", |cx| {
        d.read_with(cx, |d, _| d.finished().is_none() || d.message().is_some() || d.missing().is_some())
    });
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

#[gpui_kit::test]
fn a_gutter_test_session_that_ended_is_rerun_from_the_kept_configuration(cx: &mut TestAppContext) {
    if !on_path("dlv") || !on_path("go") {
        common::skipped("needs delve and go");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    std::fs::write(dir.join("go.mod"), "module sumtest\n\ngo 1.21\n").unwrap();
    std::fs::write(dir.join("sum.go"), "package sumtest\n\nfunc Sum(a, b int) int {\n\treturn a + b\n}\n").unwrap();
    let test = dir.join("sum_test.go");
    std::fs::write(
        &test,
        "package sumtest\n\nimport \"testing\"\n\nfunc TestSum(t *testing.T) {\n\tgot := Sum(1, 2)\n\tif got != 3 {\n\t\tt.Fatal(got)\n\t}\n}\n",
    )
    .unwrap();
    open(&mut rig, &test);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&test, 5, cx)));
    let mut config = config(&["test", ".", "-run", "^TestSum$"]);
    (config.id, config.kind, config.command, config.debug_adapter) =
        ("gutter:TestSum".into(), "go".into(), "go".into(), Some("delve".into()));
    config.is_test = true;
    let dbg = debugger(&mut rig);
    // Not saved in the run list: what a gutter test makes on the fly.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the first stop", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()));
    let refused = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(refused.is_none(), "debugging refused: {refused:?}");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    assert!(dbg.read_with(&rig.cx, |d, _| d.can_rerun()));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.rerun(cx)));
    let d = dbg.clone();
    rig.until("the stop after the rerun", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()));
    let stopped = dbg.read_with(&rig.cx, |d, _| d.is_stopped());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    assert!(stopped, "the rerun did not stop at the breakpoint");
}

fn at(rig: &mut Rig, s: &'static str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    common::settled(&mut rig.cx, s).unwrap_or_else(|| panic!("no {s}"))
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn show_debug(rig: &mut Rig) {
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_lone_session_has_a_tab_with_a_state_icon_and_a_close_that_removes_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_at(file.clone(), 0, cx)));
    show_debug(&mut rig);
    let (id, icon) = dbg.read_with(&rig.cx, |d, _| {
        let id = d.sessions()[0].0;
        (id, d.session_icon(id))
    });
    assert_eq!(icon, "thread-suspended", "stopped at a line");
    assert!(rig.cx.debug_bounds(leak(format!("dbg-session-{}", id.0))).is_some(), "the tab of the only session");
    let close = rig.cx.debug_bounds(leak(format!("dbg-session-close-{}", id.0))).expect("its close button");
    rig.cx.simulate_click(close.center(), Modifiers::default());
    rig.until("the session is gone", |cx| dbg.read_with(cx, |d, _| d.sessions().is_empty()));
    assert!(rig.cx.debug_bounds(leak(format!("dbg-session-{}", id.0))).is_none());
}

#[gpui_kit::test]
fn the_breakpoints_dialog_lists_line_breakpoints_above_the_exception_filters(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| {
            b.toggle(&file, 1, cx);
            b.toggle(&file, LOOP_LINE, cx);
            b.update(&file, LOOP_LINE, |bp| bp.condition = Some("i == 3".into()), cx);
        })
    });
    let given = std::rc::Rc::new(std::cell::Cell::new(false));
    let done = given.clone();
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.when_flushed(move |_, _| done.set(true), cx)));
    rig.until("the breakpoints to reach the host", |_| given.get());
    given.set(false);
    let done = given.clone();
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| {
            b.update(&file, LOOP_LINE, |bp| bp.description = Some("the third turn".into()), cx);
            b.when_flushed(move |_, _| done.set(true), cx);
        })
    });
    assert!(given.get(), "a note is not sent to the debugger");
    let dbg = debugger(&mut rig);
    rig.cx.update(|window, cx| ide_gpui::debug::open_breakpoints(dbg.clone(), window, cx));
    rig.cx.run_until_parked();
    let (heading, exceptions) = (at(&mut rig, "bpd-lines"), at(&mut rig, "bpd-exceptions"));
    assert!(
        heading.origin.y < at(&mut rig, "bpd-line-0").origin.y
            && at(&mut rig, "bpd-line-1").origin.y < exceptions.origin.y
    );
    assert!(exceptions.origin.y < at(&mut rig, "bpd-filter-0").origin.y, "the known filters need no session");
    let remove = at(&mut rig, "bpd-rm-0").center();
    rig.cx.simulate_click(remove, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(lines(&mut rig, &file), vec![LOOP_LINE]);
    assert!(rig.cx.debug_bounds("bpd-line-1").is_none());
}

#[gpui_kit::test]
fn java_exception_breakpoints_are_added_with_class_filters_toggled_kept_and_removed(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    write_project(&rig);
    let bps = breakpoints(&mut rig);
    let dbg = debugger(&mut rig);
    rig.cx.update(|window, cx| ide_gpui::debug::open_breakpoints(dbg.clone(), window, cx));
    rig.cx.run_until_parked();
    let heading = at(&mut rig, "bpd-classes");
    assert!(heading.origin.y < at(&mut rig, "bpd-exceptions").origin.y, "above the adapter's filters");

    let input = at(&mut rig, "bpd-class-input").center();
    rig.cx.simulate_click(input, Modifiers::default());
    rig.cx.simulate_input("java.lang.NullPointerException");
    let filters = at(&mut rig, "bpd-class-filters").center();
    rig.cx.simulate_click(filters, Modifiers::default());
    rig.cx.simulate_input("com.acme.* -com.acme.gen.*");
    let add = at(&mut rig, "bpd-class-add").center();
    rig.cx.simulate_click(add, Modifiers::default());
    rig.cx.run_until_parked();
    let list = bps.read_with(&rig.cx, |b, _| b.exceptions().to_vec());
    assert_eq!(list.len(), 1, "{list:?}");
    let e = &list[0];
    assert_eq!(e.class_name, "java.lang.NullPointerException");
    assert_eq!(
        (e.class_filters.clone(), e.class_exclusion_filters.clone()),
        (vec!["com.acme.*".to_owned()], vec!["com.acme.gen.*".to_owned()])
    );
    assert!(e.enabled && e.caught && e.uncaught);
    assert!(rig.cx.debug_bounds("bpd-class-0").is_some(), "listed");

    // Disabled from the list, and kept for the project.
    let on = at(&mut rig, "bpd-class-on-0").center();
    rig.cx.simulate_click(on, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(!bps.read_with(&rig.cx, |b, _| b.exceptions()[0].enabled));
    let store = rig.project().parent().unwrap().join("config/exception-breakpoints.json");
    let saved = std::fs::read_to_string(&store).unwrap();
    assert!(saved.contains("java.lang.NullPointerException") && saved.contains("\"enabled\": false"), "{saved}");

    let remove = at(&mut rig, "bpd-class-rm-0").center();
    rig.cx.simulate_click(remove, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(bps.read_with(&rig.cx, |b, _| b.exceptions().is_empty()));
    assert!(rig.cx.debug_bounds("bpd-class-0").is_none());
}

#[gpui_kit::test]
fn saving_the_edit_of_a_removed_exception_breakpoint_adds_it_again(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    write_project(&rig);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.add_exception("java.lang.NullPointerException", "", cx)));
    let dbg = debugger(&mut rig);
    rig.cx.update(|window, cx| ide_gpui::debug::open_breakpoints(dbg.clone(), window, cx));
    rig.cx.run_until_parked();

    let edit = at(&mut rig, "bpd-class-edit-0").center();
    rig.cx.simulate_click(edit, Modifiers::default());
    let filters = at(&mut rig, "bpd-class-filters").center();
    rig.cx.simulate_click(filters, Modifiers::default());
    rig.cx.simulate_input("com.acme.*");
    let remove = at(&mut rig, "bpd-class-rm-0").center();
    rig.cx.simulate_click(remove, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(bps.read_with(&rig.cx, |b, _| b.exceptions().is_empty()));

    let add = at(&mut rig, "bpd-class-add").center();
    rig.cx.simulate_click(add, Modifiers::default());
    rig.cx.run_until_parked();
    let list = bps.read_with(&rig.cx, |b, _| b.exceptions().to_vec());
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].class_name, "java.lang.NullPointerException");
    assert_eq!(list[0].class_filters, ["com.acme.*"]);
}

#[gpui_kit::test]
fn a_live_adapter_offers_exception_filters_and_accepts_a_choice(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("a stop or a start failure", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()));
    if let Some(message) = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned)) {
        common::skipped(&format!("debugging is refused by the host: {message}"));
        return;
    }
    rig.cx.update(|window, cx| ide_gpui::debug::open_breakpoints(dbg.clone(), window, cx));
    rig.until("the filters of the adapter", |cx| cx.debug_bounds("bpd-filter-0").is_some());
    let filter = rig.cx.debug_bounds("bpd-filter-0").unwrap().center();
    rig.cx.simulate_click(filter, Modifiers::default());
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn exception_choices_are_kept_and_sent_whole(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.set_exception_choice("caught", true, cx);
            d.set_exception_choice("uncaught", false, cx);
        })
    });
    rig.cx.run_until_parked();
    let choices = dbg.read_with(&rig.cx, |d, _| d.exception_choices().clone());
    assert_eq!(choices, [("caught".to_owned(), true), ("uncaught".to_owned(), false)].into());
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.exception_error().map(str::to_owned)), None);
}

const COLLECTIONS: &str = "use std::collections::HashMap;

fn main() {
    let v: Vec<String> = vec![\"a\".to_owned(), \"b\".to_owned()];
    let mut m: HashMap<String, i32> = HashMap::new();
    m.insert(\"one\".to_owned(), 1);
    let o: Option<i32> = Some(5);
    println!(\"{} {} {:?}\", v.len(), m.len(), o);
}
";

fn row(d: &Debugger, name: &str) -> Option<ide_gpui::debug::VarRow> {
    d.current_rows().into_iter().find(|r| r.name == name)
}

fn expand(rig: &mut Rig, dbg: &Entity<Debugger>, name: &str) -> Vec<(String, String)> {
    let path = dbg.read_with(&rig.cx, |d, _| row(d, name).unwrap().path);
    expand_at(rig, dbg, path, name)
}

fn expand_at(rig: &mut Rig, dbg: &Entity<Debugger>, path: Vec<usize>, name: &str) -> Vec<(String, String)> {
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.toggle_node(path.clone(), cx)));
    let d = dbg.clone();
    let depth = path.len();
    let children = move |d: &Debugger| -> Vec<(String, String)> {
        let rows = d.current_rows();
        let Some(at) = rows.iter().position(|r| r.path == path) else { return Vec::new() };
        rows[at + 1..].iter().take_while(|r| r.path.len() > depth).map(|r| (r.name.clone(), r.value.clone())).collect()
    };
    rig.until(&format!("the children of {name}"), |cx| d.read_with(cx, |d, _| !children(d).is_empty()));
    dbg.read_with(&rig.cx, |d, _| children(d))
}

#[gpui_kit::test]
fn rust_collections_show_their_items_and_short_types_and_raw_view_shows_their_fields(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    std::fs::write(&file, COLLECTIONS).unwrap();
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, 7, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.run_until_parked();
    let button = rig.cx.debug_bounds("run-debug").expect("the Debug button");
    rig.cx.simulate_click(button.center(), Modifiers::default());
    let d = dbg.clone();
    // LLDB's PDB reader does not know locals of type Option or Result (`frame variable o`: undeclared
    // identifier), so on Windows the row `o` never comes, and the type of a map's key reads `i32`, not DWARF's `int`.
    let last = if cfg!(windows) { "m" } else { "o" };
    rig.until("the variables", |cx| d.read_with(cx, |d, _| row(d, last).is_some_and(|r| !r.value.is_empty())));

    let (v, m) = dbg.read_with(&rig.cx, |d, _| (row(d, "v").unwrap(), row(d, "m").unwrap()));
    println!("v = {} : {:?}\nm = {} : {:?}", v.value, v.type_name, m.value, m.type_name);
    assert_eq!((v.value.as_str(), v.type_name.as_deref()), ("size=2", Some("Vec<String>")));
    let map_type = if cfg!(windows) { "HashMap<String, i32>" } else { "HashMap<String, int>" };
    assert_eq!((m.value.as_str(), m.type_name.as_deref()), ("size=1", Some(map_type)));
    if !cfg!(windows) {
        let o = dbg.read_with(&rig.cx, |d, _| row(d, "o").unwrap());
        assert_eq!((o.value.as_str(), o.type_name.as_deref()), ("Some(5)", Some("Option<i32>")));
    }
    let items = expand(&mut rig, &dbg, "v");
    assert_eq!(&items[..2], [("[0]".to_owned(), "\"a\"".to_owned()), ("[1]".to_owned(), "\"b\"".to_owned())]);
    assert_eq!(expand(&mut rig, &dbg, "m"), [("[0]".to_owned(), "(\"one\", 1)".to_owned())]);
    let entry_path = [m.path.clone(), vec![0]].concat();
    let entry = expand_at(&mut rig, &dbg, entry_path, "the entry of m");
    assert_eq!(entry, [("key".to_owned(), "\"one\"".to_owned()), ("value".to_owned(), "1".to_owned())]);
    // The type is a column of its own.
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = dbg.read_with(&rig.cx, |d, _| d.current_rows().iter().position(|r| r.name == "v").unwrap());
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let name_row = rig.cx.debug_bounds(leak(format!("dbg-var-{at}")));
    let type_cell = rig.cx.debug_bounds(leak(format!("dbg-var-type-{at}")));
    let (name_row, type_cell) = (name_row.expect("the row of v"), type_cell.expect("the type cell of v"));
    assert!(
        type_cell.right() <= name_row.right() && type_cell.left() > name_row.center().x,
        "{type_cell:?} in {name_row:?}"
    );

    // Show Raw Rust Values: stored for the project, and the same stop shows the Vec's fields.
    assert_eq!(dbg.read_with(&rig.cx, |d, cx| d.rust_raw_view(cx)), Some(false));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.toggle_rust_raw_view(cx)));
    let d = dbg.clone();
    rig.until("the raw value", |cx| d.read_with(cx, |d, _| row(d, "v").is_some_and(|r| !r.value.contains("size="))));
    assert_eq!(dbg.read_with(&rig.cx, |d, cx| d.rust_raw_view(cx)), Some(true));
    let fields: Vec<String> = expand(&mut rig, &dbg, "v").into_iter().map(|(n, _)| n).collect();
    assert_eq!(fields, ["buf", "len"]);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.toggle_rust_raw_view(cx)));
    let d = dbg.clone();
    rig.until("the formatted value again", |cx| {
        d.read_with(cx, |d, _| row(d, "v").is_some_and(|r| r.value == "size=2"))
    });
}

const WATCH: &str = "struct Point {
    x: i32,
    y: i32,
}

fn bump(p: &mut Point) {
    p.y += 1;
    p.x += 10;
}

fn main() {
    let mut p = Point { x: 1, y: 2 };
    bump(&mut p);
    bump(&mut p);
    println!(\"{} {}\", p.x, p.y);
}
";

fn stop_frame(d: &Debugger) -> Option<(String, u32)> {
    d.is_stopped().then(|| d.frames().first().map(|f| (f.0.clone(), f.2))).flatten()
}

#[gpui_kit::test]
fn a_function_breakpoint_and_a_watchpoint_from_variables_stop_where_they_should_and_are_kept(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    std::fs::write(&file, WATCH).unwrap();
    let dbg = debugger(&mut rig);
    let bps = breakpoints(&mut rig);

    // A function breakpoint typed into the Breakpoints dialog.
    rig.cx.update(|window, cx| ide_gpui::debug::open_breakpoints(dbg.clone(), window, cx));
    rig.cx.run_until_parked();
    let field = at(&mut rig, "bpd-function-field").center();
    rig.cx.simulate_click(field, Modifiers::default());
    rig.cx.simulate_input("main");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let names = bps.read_with(&rig.cx, |b, _| b.functions().iter().map(|f| f.name.clone()).collect::<Vec<_>>());
    assert_eq!(names, ["main"]);
    assert!(rig.cx.debug_bounds("bpd-functions").is_some(), "the dialog is still open");
    assert!(rig.cx.debug_bounds("bpd-function-0").is_some(), "listed in the dialog");
    rig.cx.update(gpui_kit::component::WindowExt::close_dialog);
    rig.cx.run_until_parked();

    select(&mut rig, config(&["run", "--target-dir", "target"]));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the stop in main", |cx| d.read_with(cx, |d, _| stop_frame(d).is_some() || d.message().is_some()));
    if let Some(message) = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned)) {
        panic!("the session did not stop: {message}");
    }
    let (frame, line) = dbg.read_with(&rig.cx, |d, _| stop_frame(d).unwrap());
    assert!(frame.contains("main") && !frame.contains("lang_start"), "{frame}");
    assert_eq!(line, 11, "the first line of the body of fn main, not the C main of the runtime");
    let b = bps.clone();
    rig.until("the adapter's answer", |cx| b.read_with(cx, |b, _| b.functions()[0].state.is_some()));
    let state = bps.read_with(&rig.cx, |b, _| b.functions()[0].state.clone());
    assert!(state.as_ref().is_some_and(|s| s.ok), "the adapter verified it: {state:?}");

    // Step over the `let`, then watch p.x from the Variables tree.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.step(ide_dap::StepKind::Over, cx)));
    let d = dbg.clone();
    rig.until("the line of the first bump", |cx| d.read_with(cx, |d, _| stop_frame(d).is_some_and(|f| f.1 == 12)));
    rig.until("p in Variables", |cx| d.read_with(cx, |d, _| row(d, "p").is_some_and(|r| r.expandable)));
    let fields = expand(&mut rig, &dbg, "p");
    assert_eq!(fields.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["x", "y"]);
    show_debug(&mut rig);
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let x = dbg.read_with(&rig.cx, |d, _| d.current_rows().iter().position(|r| r.name == "x" && r.depth > 0).unwrap());
    let x = at(&mut rig, leak(format!("dbg-var-{x}"))).center();
    rig.cx.simulate_mouse_down(x, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(x, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    if rig.cx.debug_bounds("dbg-menu-13").is_none() {
        let rows = dbg.read_with(&rig.cx, |d, _| d.current_rows().into_iter().map(|r| r.name).collect::<Vec<_>>());
        let balloons = rig.ws.read_with(&rig.cx, |w, cx| {
            w.overlay().read(cx).balloons().iter().map(|b| b.text.clone()).collect::<Vec<_>>()
        });
        panic!("no Break When Value Is Read in the menu of the row at {x:?} of {rows:?}; notifications {balloons:?}");
    }
    let changes = at(&mut rig, "dbg-menu-12").center();
    rig.cx.simulate_click(changes, Modifiers::default());
    let b = bps.clone();
    rig.until("the watchpoint", |cx| b.read_with(cx, |b, _| b.watchpoints().iter().any(|w| w.state.is_some())));
    let watch = bps.read_with(&rig.cx, |b, _| b.watchpoints()[0].clone());
    let (label, access, verified) = (watch.label, watch.access, watch.state);
    assert_eq!((label.as_str(), access.as_str()), ("p.x", "write"));
    assert!(verified.is_some_and(|s| s.ok), "the adapter set it");

    // It stops where p.x changes, in bump.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    rig.until("the stop of the watchpoint", |cx| {
        d.read_with(cx, |d, _| stop_frame(d).is_some_and(|f| f.0.contains("bump")) || !d.is_live())
    });
    let (frame, line) = dbg.read_with(&rig.cx, |d, _| stop_frame(d).expect("a stop, not the end"));
    assert!(frame.contains("bump"), "{frame}");
    assert!((6..=8).contains(&line), "at or just after `p.x += 10`: {line}");

    // Both are listed in the dialog; removing the watchpoint there lets the program run to its end.
    rig.cx.update(|window, cx| ide_gpui::debug::open_breakpoints(dbg.clone(), window, cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("bpd-watch-0").is_some() && rig.cx.debug_bounds("bpd-function-0").is_some());
    let remove = at(&mut rig, "bpd-watch-rm-0").center();
    rig.cx.simulate_click(remove, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(bps.read_with(&rig.cx, |b, _| b.watchpoints().is_empty()));
    rig.cx.update(gpui_kit::component::WindowExt::close_dialog);
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    rig.until("the program runs", |cx| d.read_with(cx, |d, _| !d.is_stopped()));
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live() || d.is_stopped()));
    let stop = dbg.read_with(&rig.cx, |d, _| stop_frame(d));
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()), "no stop after the watchpoint was removed: {stop:?}");

    // The function breakpoint is kept for the project.
    let root = dunce::canonicalize(rig.project()).unwrap();
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.set_project(None, true, cx)));
    assert!(bps.read_with(&rig.cx, |b, _| b.functions().is_empty()));
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.set_project(Some(root), true, cx)));
    let names = bps.read_with(&rig.cx, |b, _| b.functions().iter().map(|f| f.name.clone()).collect::<Vec<_>>());
    assert_eq!(names, ["main"]);
}

const REQ: &str = "package com.acme;

public class Req {
    private int count = 0;

    void bump() {
        int local = 1;
        count += local;
    }
}
";

#[gpui_kit::test]
fn the_gutter_of_a_java_field_toggles_a_field_watchpoint_the_host_keeps(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let dir = rig.project().join("src/com/acme");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dunce::canonicalize(&dir).unwrap().join("Req.java");
    std::fs::write(&file, REQ).unwrap();
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    let gutter_menu = |rig: &mut Rig, row: usize| {
        let at = gutter_at(rig, row);
        rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        rig.cx.run_until_parked();
    };

    // Only a field's line offers it.
    gutter_menu(&mut rig, 6);
    assert!(rig.cx.debug_bounds("gutter-menu-0").is_some() && rig.cx.debug_bounds("gutter-menu-3").is_none());
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();

    gutter_menu(&mut rig, 3);
    let item = at(&mut rig, "gutter-menu-3").center();
    rig.cx.simulate_click(item, Modifiers::default());
    let b = bps.clone();
    rig.until("the watchpoint", |cx| b.read_with(cx, |b, _| !b.watchpoints().is_empty()));
    let watch = bps.read_with(&rig.cx, |b, _| b.watchpoints()[0].clone());
    assert_eq!(
        (watch.data_id.as_str(), watch.label.as_str(), watch.access.as_str()),
        ("com.acme.Req#count", "Req.count", "write")
    );
    // The host has it for the next session's adapter.
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let window = rig.ws.read_with(&rig.cx, |w, _| w.backend().window.clone());
    rig.until("the host's watchpoints", |_| {
        let (_, _, data) = ide_host::ops::debug::debug_breakpoints(&host, &window);
        data.iter().any(|d| d.data_id == "com.acme.Req#count" && d.access_type.as_deref() == Some("write"))
    });

    // The menu item again removes it.
    gutter_menu(&mut rig, 3);
    let item = at(&mut rig, "gutter-menu-3").center();
    rig.cx.simulate_click(item, Modifiers::default());
    rig.until("no watchpoint", |cx| b.read_with(cx, |b, _| b.watchpoints().is_empty()));
}

const MEMORY: &str = "fn main() {
    let bytes: &[u8] = b\"hello memory\";
    let n: u32 = 0x11223344;
    let p: *const u32 = &n;
    let boxed = Box::new(0x55u64);
    println!(\"{} {} {:?} {}\", bytes.len(), n, p, boxed);
}
";

fn memory_bytes(rig: &mut Rig, dbg: &Entity<Debugger>, what: &str, start: &'static [u8]) {
    let d = dbg.clone();
    rig.until(what, |cx| d.read_with(cx, |d, _| d.memory.block.as_ref().is_some_and(|b| b.data.starts_with(start))));
}

#[gpui_kit::test]
fn the_memory_tab_shows_a_slice_and_follows_a_pointer_and_disassembly_steps_an_instruction(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    std::fs::write(&file, MEMORY).unwrap();
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, 5, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the variables", |cx| d.read_with(cx, |d, _| row(d, "boxed").is_some()));
    show_debug(&mut rig);
    at(&mut rig, "dbg-tab-memory");
    at(&mut rig, "dbg-tab-disassembly");

    // Show in Memory View on the slice: its bytes, not the pointer and length on the stack.
    let var = |rig: &mut Rig, name: &str| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let i = dbg.read_with(&rig.cx, |d, _| d.current_rows().iter().position(|r| r.name == name).unwrap());
        at(rig, leak(format!("dbg-var-{i}"))).center()
    };
    let bytes = var(&mut rig, "bytes");
    rig.cx.simulate_mouse_down(bytes, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(bytes, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    let show = at(&mut rig, "dbg-menu-16").center();
    rig.cx.simulate_click(show, Modifiers::default());
    memory_bytes(&mut rig, &dbg, "the bytes of the slice", b"hello memory");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let first = dbg.read_with(&rig.cx, |d, _| ide_gpui::memview::rows(d.memory.block.as_ref().unwrap())[0].clone());
    println!("{} | {} | {}", first.0, first.1, first.2);
    assert!(first.1.starts_with("68 65 6C 6C 6F 20 6D 65 6D 6F 72 79") && first.2.starts_with("hello memory"));
    assert!(rig.cx.debug_bounds("dbg-mem-row-0").is_some(), "the Memory tab shows");
    assert!(rig.cx.debug_bounds("dbg-mem-row-15").is_some(), "a page of 256 bytes");

    // Selecting a pointer in Variables: the Memory tab follows to what it points to.
    let tab = at(&mut rig, "dbg-tab-threads").center();
    rig.cx.simulate_click(tab, Modifiers::default());
    let p = var(&mut rig, "p");
    rig.cx.simulate_click(p, Modifiers::default());
    memory_bytes(&mut rig, &dbg, "the u32 p points to", &[0x44, 0x33, 0x22, 0x11]);
    let label = dbg.read_with(&rig.cx, |d, _| d.memory.label.clone());
    assert_eq!(label, "p");
    let boxed = var(&mut rig, "boxed");
    rig.cx.simulate_click(boxed, Modifiers::default());
    memory_bytes(&mut rig, &dbg, "the u64 in the box", &[0x55, 0, 0, 0, 0, 0, 0, 0]);

    // An expression typed in the field.
    let tab = at(&mut rig, "dbg-tab-memory").center();
    rig.cx.simulate_click(tab, Modifiers::default());
    rig.cx.run_until_parked();
    let field = at(&mut rig, "dbg-mem-field").center();
    rig.cx.simulate_click(field, Modifiers::default());
    rig.cx.simulate_input("&n");
    rig.cx.simulate_keystrokes("enter");
    memory_bytes(&mut rig, &dbg, "the bytes of n", &[0x44, 0x33, 0x22, 0x11]);
    assert!(!dbg.read_with(&rig.cx, |d, _| d.memory.follow), "a typed address is kept");

    // Disassembly: the pc's row is marked, and a step by one instruction moves the mark down.
    let tab = at(&mut rig, "dbg-tab-disassembly").center();
    rig.cx.simulate_click(tab, Modifiers::default());
    rig.until("the instructions", |cx| d.read_with(cx, |d, _| d.disassembly.pc_row().is_some()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let (before, pc) = dbg.read_with(&rig.cx, |d, _| (d.disassembly.pc_row().unwrap(), d.disassembly.pc.clone()));
    let marker = at(&mut rig, "dbg-asm-pc");
    assert!(at(&mut rig, leak(format!("dbg-asm-row-{before}"))).contains(&marker.center()));
    let over = at(&mut rig, "dbg-asm-over").center();
    rig.cx.simulate_click(over, Modifiers::default());
    rig.until("the next instruction", |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.disassembly.pc != pc && d.disassembly.pc_row().is_some())
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let after = dbg.read_with(&rig.cx, |d, _| d.disassembly.pc_row().unwrap());
    println!("pc {pc:?} row {before} -> row {after}");
    assert_eq!(after, before + 1, "one instruction further, in the same rows");
    let marker = at(&mut rig, "dbg-asm-pc");
    assert!(at(&mut rig, leak(format!("dbg-asm-row-{after}"))).contains(&marker.center()));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

const SERVE: &str = "fn tick(i: u64) -> u64 {
    i.wrapping_mul(3) % 1000
}

fn main() {
    let mut i = 0;
    loop {
        i = tick(i + 1);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
";

struct Killed(std::process::Child);

impl Drop for Killed {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// Waits, polling the process list, until the rows of the Attach to Process `dialog` satisfy `done`.
fn attach_rows(
    rig: &mut Rig,
    dialog: &Entity<ide_gpui::attachdlg::AttachDialog>,
    what: &str,
    done: impl Fn(&[ide_dap::attach::AttachableProcess]) -> bool,
) -> Vec<ide_dap::attach::AttachableProcess> {
    let d = dialog.clone();
    rig.until(what, |cx| {
        cx.executor().advance_clock(std::time::Duration::from_secs(2));
        d.read_with(cx, |d, cx| done(&d.rows(cx)))
    });
    dialog.read_with(&rig.cx, |d, cx| d.rows(cx))
}

fn attach_and_stop(rig: &mut Rig, pid: u32, name: &str, file: &Path, line: u32, function: &str) {
    let bps = breakpoints(rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(file, line, cx)));
    let dbg = debugger(rig);
    let dialog = rig.cx.update(|window, cx| ide_gpui::attachdlg::open(dbg.clone(), window, cx));
    let all = attach_rows(rig, &dialog, "the process listed", |rows| rows.iter().any(|p| p.pid == pid));
    rig.cx.simulate_input(name);
    let typed = dialog.read_with(&rig.cx, |d, cx| d.query(cx));
    assert_eq!(typed, name, "typed into the filter");
    let rows = attach_rows(rig, &dialog, "the filter", |rows| rows.iter().all(|p| p.name.contains(name)));
    let named: Vec<_> = rows.iter().map(|p| (p.pid, p.kind)).collect();
    println!("{} processes, {} named {name}: {named:?}", all.len(), rows.len());
    assert!(rows.len() < all.len() && rows.iter().any(|p| p.pid == pid), "the filter narrows the list by name");
    let at = rows.iter().position(|p| p.pid == pid).unwrap();
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let row = at_bounds(rig, &format!("attach-row-{at}"));
    rig.cx.simulate_click(row, Modifiers::default());
    let d = dbg.clone();
    rig.until("the stop of the attached process", |cx| {
        d.read_with(cx, |d, _| {
            (d.is_stopped() && !d.frames().is_empty()) || d.message().is_some() || d.missing().is_some()
        })
    });
    let frames = dbg.read_with(&rig.cx, |d, _| d.frames());
    let message = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    println!("attached to {name} ({pid}): {:?} {message:?}", frames.first());
    assert!(message.is_none(), "{message:?}");
    assert!(frames.iter().any(|f| f.0.contains(function) && f.2 == line), "{frames:?}");
    // The process list names a Windows program with its `.exe`.
    let process = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.attach_history().to_vec()), [process]);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    rig.until("the end of the session", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

fn at_bounds(rig: &mut Rig, s: &str) -> gpui_kit::Point<gpui_kit::Pixels> {
    at(rig, leak(s.to_owned())).center()
}

#[gpui_kit::test]
fn attach_to_process_lists_filters_and_stops_a_running_rust_program_and_drops_one_that_exits(cx: &mut TestAppContext) {
    if std::fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope").is_ok_and(|scope| scope.trim() != "0") {
        common::skipped("ptrace_scope is not 0, so attaching to another process is refused");
        return;
    }
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    std::fs::write(&file, SERVE).unwrap();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    // The attach history ranks by process name: not one the other tests' programs (`dbgtest`) share.
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), manifest.replace("\"dbgtest\"", "\"attachtest\"")).unwrap();
    let built = std::process::Command::new("cargo").args(["build", "--quiet"]).current_dir(&dir).status().unwrap();
    assert!(built.success());
    let child = Killed(std::process::Command::new(dir.join("target/debug/attachtest")).spawn().unwrap());
    let pid = child.0.id();
    attach_and_stop(&mut rig, pid, "attachtest", &file, 1, "tick");

    // Listed again, the recent one first; once it exits, it leaves the open list.
    let dbg = debugger(&mut rig);
    let dialog = rig.cx.update(|window, cx| ide_gpui::attachdlg::open(dbg.clone(), window, cx));
    let rows = attach_rows(&mut rig, &dialog, "the process again", |rows| rows.iter().any(|p| p.pid == pid));
    assert_eq!(rows[0].pid, pid, "the program attached to before comes first");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    drop(child);
    attach_rows(&mut rig, &dialog, "the exited process gone", |rows| rows.iter().all(|p| p.pid != pid));
}

const GO_SERVE: &str = "package main

import \"time\"

func tick(i int) int {
	return (i * 3) % 1000
}

func main() {
	i := 0
	for {
		i = tick(i + 1)
		time.Sleep(20 * time.Millisecond)
	}
}
";

#[gpui_kit::test]
fn attach_to_process_tags_a_go_program_and_stops_it_with_delve(cx: &mut TestAppContext) {
    let go = ["/usr/local/go/bin/go", "go"]
        .into_iter()
        .find(|g| std::process::Command::new(g).arg("version").output().is_ok());
    let (Some(go), Some(_)) = (go, ide_dap::adapter::resolve_binary("dlv", Path::new("/"))) else {
        common::skipped("go or dlv is not installed on this machine");
        return;
    };
    let mut rig = rig(cx);
    rig.trust();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    std::fs::write(dir.join("go.mod"), "module goserve\n\ngo 1.21\n").unwrap();
    let file = dir.join("main.go");
    std::fs::write(&file, GO_SERVE).unwrap();
    let built = std::process::Command::new(go)
        .args(["build", "-gcflags=all=-N -l", "-o", "goserve", "."])
        .current_dir(&dir)
        .status()
        .unwrap();
    assert!(built.success());
    let child = Killed(std::process::Command::new(dir.join("goserve")).spawn().unwrap());
    let pid = child.0.id();
    let list = ide_dap::attach::attachable_processes().unwrap();
    let listed = list.iter().find(|p| p.pid == pid).expect("listed");
    let tagged = (listed.kind, ide_gpui::attachdlg::tag(listed.kind), listed.adapter.as_str());
    assert_eq!(tagged, (ide_dap::attach::AttachKind::Go, "Go", "delve"));
    attach_and_stop(&mut rig, pid, "goserve", &file, 5, "tick");
}

const WORKERS: &str = "package main

import (
	\"context\"
	\"runtime/pprof\"
	\"sync\"
)

func worker(n int, ready, done *sync.WaitGroup, ch chan int) {
	defer done.Done()
	ready.Done()
	<-ch
}

func main() {
	ch := make(chan int)
	var ready, done sync.WaitGroup
	for i := 0; i < 50; i++ {
		ready.Add(1)
		done.Add(1)
		go worker(i, &ready, &done, ch)
	}
	pprof.Do(context.Background(), pprof.Labels(\"job\", \"report\"), func(context.Context) {
		ready.Add(1)
		done.Add(1)
		go worker(-1, &ready, &done, ch)
	})
	ready.Wait()
	close(ch)
	done.Wait()
}
";

fn goroutine_rows(rig: &Rig, dbg: &Entity<Debugger>) -> Vec<(i64, String, String, String)> {
    dbg.read_with(&rig.cx, |d, _| {
        d.goroutine_rows().into_iter().map(|(g, status)| (g.id, status, g.function, g.label)).collect()
    })
}

#[gpui_kit::test]
fn goroutines_are_listed_filtered_and_switch_the_frames(cx: &mut TestAppContext) {
    if !on_path("dlv") || !on_path("go") {
        common::skipped("needs delve and go");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    std::fs::write(dir.join("go.mod"), "module workers\n\ngo 1.21\n").unwrap();
    let main = dir.join("main.go");
    std::fs::write(&main, WORKERS).unwrap();
    open(&mut rig, &main);
    let bps = breakpoints(&mut rig);
    let close_line = WORKERS.lines().position(|l| l.contains("close(ch)")).unwrap() as u32;
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&main, close_line, cx)));
    let mut config = config(&["run", "."]);
    (config.id, config.kind, config.command, config.debug_adapter) =
        ("go:workers".into(), "go".into(), "go".into(), Some("delve".into()));
    config.cwd = Some(dir.clone().into());
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the stop", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()));
    let refused = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(refused.is_none(), "debugging refused: {refused:?}");
    assert!(dbg.read_with(&rig.cx, |d, _| d.is_go()));

    // The Goroutines tab: every goroutine with its status, user frame and pprof labels.
    show_debug(&mut rig);
    let tab = rig.cx.debug_bounds("dbg-tab-goroutines").expect("the Goroutines tab").center();
    rig.cx.simulate_click(tab, Modifiers::default());
    let d = dbg.clone();
    rig.until("the wait reasons", |cx| {
        d.read_with(cx, |d, _| d.goroutine_rows().iter().filter(|(_, s)| s == "chan receive").count() >= 40)
    });
    let all = goroutine_rows(&rig, &dbg);
    let workers = all.iter().filter(|g| g.2 == "main.worker").count();
    assert_eq!(workers, 51, "{all:#?}");
    assert!(all.iter().any(|g| g.2 == "main.main" && g.1 == "breakpoint"), "{all:#?}");
    assert!(all.iter().any(|g| g.2 == "main.worker" && g.3 == "job:report"), "{all:#?}");
    assert!(all.iter().any(|g| g.2.starts_with("runtime.")), "the runtime's own goroutines: {all:#?}");

    // Filtering by text narrows the list.
    let field = rig.cx.debug_bounds("dbg-goroutines-filter").expect("the filter").center();
    rig.cx.simulate_click(field, Modifiers::default());
    rig.cx.simulate_input("worker");
    rig.cx.run_until_parked();
    let found = goroutine_rows(&rig, &dbg);
    assert_eq!(found.len(), 51, "{found:#?}");
    assert!(found.iter().all(|g| g.2.contains("worker")));
    for _ in 0.."worker".len() {
        rig.cx.simulate_keystrokes("backspace");
    }
    rig.cx.simulate_input("report");
    rig.cx.run_until_parked();
    let found = goroutine_rows(&rig, &dbg);
    assert_eq!(found.iter().map(|g| g.3.as_str()).collect::<Vec<_>>(), ["job:report"], "by label");
    for _ in 0.."report".len() {
        rig.cx.simulate_keystrokes("backspace");
    }
    rig.cx.run_until_parked();
    assert_eq!(goroutine_rows(&rig, &dbg).len(), all.len());

    // Show user code only hides the runtime's goroutines.
    let user = rig.cx.debug_bounds("dbg-goroutines-user").expect("Show user code only").center();
    rig.cx.simulate_click(user, Modifiers::default());
    rig.cx.run_until_parked();
    let user = goroutine_rows(&rig, &dbg);
    assert!(user.len() < all.len() && user.len() >= 52, "{user:#?}");
    assert!(!user.iter().any(|g| g.2.starts_with("runtime.")), "{user:#?}");

    // A click on a goroutine shows its frames.
    let (id, ..) = user.iter().find(|g| g.2 == "main.worker").cloned().unwrap();
    let row = rig.cx.debug_bounds(leak(format!("dbg-goroutine-{id}"))).expect("the goroutine's row").center();
    rig.cx.simulate_click(row, Modifiers::default());
    let d = dbg.clone();
    rig.until("the goroutine's frames", |cx| {
        d.read_with(cx, |d, _| {
            d.selected_thread() == Some(id) && d.frame_list().iter().any(|f| f.name == "main.worker")
        })
    });

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

fn go_config(id: &str, params: &[(&str, &str)]) -> RunConfig {
    let ty = ide_gpui::runtypes::type_for("go").unwrap();
    let mut q = ty.new_params();
    q.extend(params.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    let mut config = config(&[]);
    (config.id, config.name, config.kind, config.debug_adapter) = (id.into(), id.into(), "go".into(), None);
    ty.apply(config, q)
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

const LOOP: &str = "package main

import (
	\"fmt\"
	\"time\"
)

func main() {
	for i := 0; ; i++ {
		fmt.Println(\"tick\", i)
		time.Sleep(50 * time.Millisecond)
	}
}
";

#[gpui_kit::test]
fn a_go_remote_configuration_attaches_to_a_delve_server_and_stops_at_a_breakpoint(cx: &mut TestAppContext) {
    if !on_path("dlv") || !on_path("go") {
        common::skipped("needs delve and go");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    std::fs::write(dir.join("go.mod"), "module ticker\n\ngo 1.21\n").unwrap();
    let main = dir.join("main.go");
    std::fs::write(&main, LOOP).unwrap();
    let port = free_port();
    // Stopped and reaped however the test ends: a failed assertion must not leave the server running.
    let _server = Killed(
        std::process::Command::new("dlv")
            .args(["debug", "--headless", "--api-version=2", "--accept-multiclient"])
            .arg(format!("--listen=127.0.0.1:{port}"))
            .current_dir(&dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end, "the Delve server did not start");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    open(&mut rig, &main);
    let bps = breakpoints(&mut rig);
    let tick = LOOP.lines().position(|l| l.contains("fmt.Println")).unwrap() as u32;
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&main, tick, cx)));
    let config = go_config("go:remote", &[("goKind", "remote"), ("host", "127.0.0.1"), ("port", &port.to_string())]);
    assert_eq!(config.debug_adapter.as_deref(), Some("delve"));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the stop", |cx| {
        d.read_with(cx, |d, _| (d.is_stopped() && !d.frame_list().is_empty()) || d.message().is_some())
    });
    let refused = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(refused.is_none(), "{refused:?}");
    let top = dbg.read_with(&rig.cx, |d, _| d.frame_list().first().map(|f| (f.name.clone(), f.line)));
    assert_eq!(top, Some(("main.main".to_owned(), tick)));

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn a_go_remote_configuration_without_a_server_shows_the_connection_error(cx: &mut TestAppContext) {
    if !on_path("dlv") {
        common::skipped("needs delve");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let port = free_port();
    let config = go_config("go:remote", &[("goKind", "remote"), ("host", "127.0.0.1"), ("port", &port.to_string())]);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    show_debug(&mut rig);
    let d = dbg.clone();
    rig.until("the failure", |cx| d.read_with(cx, |d, _| d.message().is_some()));
    let message = dbg.read_with(&rig.cx, |d, _| d.message().unwrap().to_owned());
    assert!(message.contains(&format!("127.0.0.1:{port}")), "{message}");
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()), "no session is left behind");
}

const CRASH: &str = "package main

import \"fmt\"

func crash(xs []int) int {
	return xs[3]
}

func main() {
	fmt.Println(crash([]int{1}))
}
";

#[gpui_kit::test]
fn a_go_core_dump_configuration_opens_the_dump_at_the_crash(cx: &mut TestAppContext) {
    if !on_path("dlv") || !on_path("go") || !cfg!(target_os = "linux") {
        common::skipped("needs delve, go and Linux core dumps");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    std::fs::write(dir.join("go.mod"), "module crash\n\ngo 1.21\n").unwrap();
    let main = dir.join("main.go");
    std::fs::write(&main, CRASH).unwrap();
    let built = std::process::Command::new("go")
        .args(["build", "-gcflags=all=-N -l", "-o", "crash", "."])
        .current_dir(&dir)
        .status()
        .unwrap();
    assert!(built.success());
    std::process::Command::new("sh")
        .args(["-c", "ulimit -c unlimited && GOTRACEBACK=crash ./crash"])
        .current_dir(&dir)
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    let Some(core) = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n == "core" || n.starts_with("core."))
    else {
        common::skipped("the system keeps core dumps elsewhere (kernel.core_pattern)");
        return;
    };

    let config = go_config("go:core", &[("goKind", "core"), ("binary", "crash"), ("coreFile", &core)]);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the dump", |cx| {
        d.read_with(cx, |d, _| (d.is_stopped() && !d.frame_list().is_empty()) || d.message().is_some())
    });
    let refused = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(refused.is_none(), "{refused:?}");
    let (frames, at) = dbg.read_with(&rig.cx, |d, _| {
        let frames: Vec<(String, u32)> = d.frame_list().iter().map(|f| (f.name.clone(), f.line)).collect();
        (frames, d.frame_index())
    });
    let line = CRASH.lines().position(|l| l.contains("xs[3]")).unwrap() as u32;
    assert_eq!(frames.get(at), Some(&("main.crash".to_owned(), line)), "the crash frame is selected: {frames:#?}");

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn a_rerun_runs_the_before_launch_steps_again(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    write_project(&rig);
    let dir = dunce::canonicalize(rig.project()).unwrap();
    let marker = dir.join("steps.log");
    // A step that names a file runs it as a program: on Windows a batch file, as Windows runs no `#!` script.
    let script = dir.join(if cfg!(windows) { "step.cmd" } else { "step.sh" });
    let body = if cfg!(windows) {
        format!("@echo step>> \"{}\"\r\n", marker.display())
    } else {
        format!("#!/bin/sh\necho step >> '{}'\n", marker.display())
    };
    std::fs::write(&script, body).unwrap();
    #[cfg(unix)]
    ide_core::script::make_executable(&script);
    let mut config = config(&["run", "--target-dir", "target"]);
    config.extras.before_launch.push(ide_run::BeforeLaunchTask {
        kind: "command".into(),
        target: script.display().to_string(),
        project_dir: None,
    });
    let steps = || std::fs::read_to_string(&marker).map_or(0, |t| t.lines().count());
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the first session to end", |cx| d.read_with(cx, |d, _| d.can_rerun() && !d.is_live()));
    assert_eq!(steps(), 1);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.rerun(cx)));
    rig.until("the step before the rerun", |_| steps() == 2);
}

fn frame(class: &str, method: &str, line: u32) -> ide_jvm_inspect::CoroutineFrame {
    ide_jvm_inspect::CoroutineFrame {
        class_name: class.into(),
        method: method.into(),
        file: Some("Orders.kt".into()),
        line: Some(line),
    }
}

fn coroutine(
    id: u64,
    name: &str,
    state: ide_jvm_inspect::CoroutineState,
    stack: Vec<ide_jvm_inspect::CoroutineFrame>,
) -> ide_jvm_inspect::Coroutine {
    ide_jvm_inspect::Coroutine {
        id,
        name: name.into(),
        number: None,
        state,
        dispatcher: Some("BlockingEventLoop".into()),
        kind: "StandaloneCoroutine".into(),
        thread: None,
        stack,
        creation_stack: Vec::new(),
    }
}

#[gpui_kit::test]
fn the_coroutines_tab_lists_a_kotlin_stops_coroutines_and_opens_where_one_is_suspended(cx: &mut TestAppContext) {
    use ide_gpui::debug::DebugTab;
    use ide_jvm_inspect::CoroutineState;
    let mut rig = rig(cx);
    rig.trust();
    let dir = rig.project();
    let source = dir.join("src/main/kotlin/com/example/orders");
    std::fs::create_dir_all(&source).unwrap();
    let orders = include_str!("../../../fixtures/kotlin-coroutines/src/main/kotlin/com/example/orders/Orders.kt");
    std::fs::write(source.join("Orders.kt"), orders).unwrap();
    let file = dunce::canonicalize(&dir).unwrap().join("src/main/kotlin/com/example/orders/Orders.kt");
    let line = |text: &str| orders.lines().position(|l| l.contains(text)).unwrap() as u32;

    let mut pricing = coroutine(
        5,
        "pricing",
        CoroutineState::Running,
        vec![frame("com.example.orders.OrdersKt$main$1$3", "invokeSuspend", line("priceLoop() }") + 1)],
    );
    pricing.dispatcher = Some("Dispatchers.Default".into());
    pricing.thread = Some("DefaultDispatcher-worker-1".into());
    let checkout = coroutine(
        2,
        "checkout",
        CoroutineState::Suspended,
        vec![
            frame("com.example.orders.OrdersKt", "fetchPrice", line("delay(60_000) // suspension") + 1),
            frame("com.example.orders.OrdersKt", "loadCart", line("total += fetchPrice") + 1),
        ],
    );
    let list = vec![coroutine(1, "main", CoroutineState::Suspended, Vec::new()), checkout, pricing];

    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_in_coroutines_for_test(file.clone(), 0, list, cx)));
    show_debug(&mut rig);
    assert!(rig.cx.debug_bounds("dbg-tab-coroutines").is_some(), "a Kotlin session has the Coroutines tab");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.show_tab(DebugTab::Coroutines, cx)));
    rig.cx.run_until_parked();
    for i in 0..3 {
        assert!(rig.cx.debug_bounds(leak(format!("dbg-coroutine-{i}"))).is_some(), "row {i}");
    }
    let selected = |rig: &mut Rig| dbg.read_with(&rig.cx, |d, _| d.selected_coroutine().map(|c| c.name.clone()));
    assert_eq!(selected(&mut rig).as_deref(), Some("pricing"), "the running coroutine is selected first");

    let target = at(&mut rig, "dbg-coroutine-1").center();
    rig.cx.simulate_click(target, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(selected(&mut rig).as_deref(), Some("checkout"));
    let target = at(&mut rig, "dbg-coroutine-frame-0").center();
    rig.cx.simulate_click(target, Modifiers::default());
    let ws = rig.ws.clone();
    let want = line("delay(60_000) // suspension");
    rig.until("Orders.kt open at the delay", |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|e| {
                let e = e.read(cx);
                e.path == file && e.cursor(cx).line == want
            })
        })
    });
}

#[gpui_kit::test]
fn a_flush_whose_breakpoints_did_not_reach_the_host_reports_why(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let root = rig.project();
    let file = root.join("main.py");
    std::fs::write(&file, "print(1)\n").unwrap();
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    // The host still restricts the project: what the breakpoints send is refused.
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.set_project(Some(root.clone()), true, cx)));
    let result = std::rc::Rc::new(std::cell::RefCell::new(None));
    let got = result.clone();
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| {
            let bp = breakpoints::Bp {
                line: 0,
                enabled: true,
                condition: None,
                hit_condition: None,
                log_message: None,
                description: None,
                state: None,
            };
            b.put(&file, bp, cx);
            b.when_flushed(move |r, _| *got.borrow_mut() = Some(r), cx);
        })
    });
    rig.until("the flush", |_| result.borrow().is_some());
    let result = result.borrow().clone().unwrap();
    assert!(result.as_ref().is_err_and(|e| e.contains("not sent")), "{result:?}");
}

fn set(rig: &mut Rig, key: &str, value: &str) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        key.into(),
        value.into(),
    )
    .unwrap();
}

fn debug_shown(rig: &mut Rig) -> bool {
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, _| w.tool_shown(ide_gpui::workspace::ToolId::Debug))
}

/// Debugger › Breakpoints: Show debug window on breakpoint and Hide debug window on process termination.
#[gpui_kit::test]
fn the_debug_window_follows_the_breakpoint_and_termination_options(cx: &mut TestAppContext) {
    use ide_core::event::DebugEvent as E;
    use ide_gpui::workspace::ToolId;
    let mut rig = rig(cx);
    let dbg = debugger(&mut rig);
    let stop = E::Stopped { thread_id: 1, reason: "breakpoint".into(), description: None, all_threads_stopped: true };
    let deliver = |rig: &mut Rig, id: u32, event: &E| {
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.deliver(ide_core::DebugSessionId(id), event, cx)));
    };
    let hide = |rig: &mut Rig| {
        rig.cx.update(|_, cx| {
            rig.ws.update(cx, |w, cx| {
                if w.tool_shown(ToolId::Debug) {
                    w.toggle_tool(ToolId::Debug, cx)
                }
            })
        })
    };
    let started = E::Started { name: "t".into(), adapter: "java".into(), parent: None };

    set(&mut rig, "debugger.showOnBreakpoint", "false");
    deliver(&mut rig, 1, &started);
    hide(&mut rig);
    deliver(&mut rig, 1, &stop);
    assert!(!debug_shown(&mut rig), "off, a breakpoint leaves the window hidden");
    set(&mut rig, "debugger.showOnBreakpoint", "true");
    deliver(&mut rig, 1, &stop);
    assert!(debug_shown(&mut rig), "on, a breakpoint brings it back");

    deliver(&mut rig, 1, &E::Terminated);
    assert!(debug_shown(&mut rig), "by default the window stays after the session ends");
    set(&mut rig, "debugger.hideOnTermination", "true");
    deliver(&mut rig, 2, &started);
    deliver(&mut rig, 3, &started);
    deliver(&mut rig, 2, &E::Terminated);
    assert!(debug_shown(&mut rig), "another session still runs");
    deliver(&mut rig, 3, &E::Terminated);
    assert!(!debug_shown(&mut rig), "the last session ended");
}

/// Debugger › Data Views › Show value tooltip: off, hovering a name while suspended asks the session nothing.
#[gpui_kit::test]
fn the_value_tooltip_option_turns_the_hover_value_off(cx: &mut TestAppContext) {
    use ide_core::event::DebugEvent as E;
    let mut rig = rig(cx);
    let dbg = debugger(&mut rig);
    let id = ide_core::DebugSessionId(5);
    let started = E::Started { name: "t".into(), adapter: "java".into(), parent: None };
    let stop = E::Stopped { thread_id: 1, reason: "breakpoint".into(), description: None, all_threads_stopped: true };
    for event in [started, stop] {
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.deliver(id, &event, cx)));
    }
    let asks = |rig: &mut Rig| rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.hover_value("x".into(), cx).is_some()));
    assert!(asks(&mut rig));
    set(&mut rig, "debugger.valueTooltip", "false");
    assert!(!asks(&mut rig));
}

#[gpui_kit::test]
fn debug_pressed_again_while_its_steps_run_does_not_run_them_twice(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    write_project(&rig);
    let count = rig.project().join("steps.count");
    let mut slow = config(&["run"]);
    // The step fails, so no session starts; it only counts how often it ran.
    slow.extras.before_launch = vec![ide_run::BeforeLaunchTask {
        kind: "command".into(),
        // A shell line, cmd's on Windows: it counts, waits a second and fails.
        target: if cfg!(windows) {
            "echo x>>steps.count& ping -n 2 127.0.0.1 >nul& exit 1"
        } else {
            "echo x >> steps.count; sleep 1; exit 1"
        }
        .into(),
        project_dir: None,
    }];
    let dbg = debugger(&mut rig);
    let ran = |count: &Path| std::fs::read_to_string(count).unwrap_or_default().lines().count();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(slow.clone()), cx)));
    let c = count.clone();
    rig.until("the step", move |_| ran(&c) == 1);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(slow.clone()), cx)));
    let r: Entity<Run> = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let step = format!("before-launch:{}:{}", slow.id, slow.extras.before_launch[0].target);
    rig.until("the step's end", |cx| r.read_with(cx, |r, _| r.tab_count() > 0 && !r.is_running(&step)));
    rig.cx.run_until_parked();
    assert_eq!(ran(&count), 1, "the second press ran the step again");
    // Once the steps have ended, Debug runs them again.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(slow.clone()), cx)));
    let c = count.clone();
    rig.until("the step again", move |_| ran(&c) == 2);
}

#[gpui_kit::test]
fn editing_a_local_over_dap_refreshes_the_watch_and_keeps_the_old_value_on_rejection(cx: &mut TestAppContext) {
    use ide_dap::{SessionOwner, adapter::AdapterIo};
    use ide_jsonrpc::framing;
    use serde_json::{Value, json};

    let mut rig = rig(cx);
    rig.trust();
    let dbg = debugger(&mut rig);
    dbg.update(&mut rig.cx, |d, cx| d.add_watch("x * 2".into(), cx));
    let (backend, overlay) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.overlay().clone()));
    let (tx, rx) = std::sync::mpsc::channel();
    let task = rig.cx.update(|_, cx| backend.call_trusted(cx, move |host, w| async move {
        let (client, server) = tokio::io::duplex(16384);
        let (reader, writer) = tokio::io::split(client);
        let io = AdapterIo { launch_after_configuration: false, reader: Box::new(reader), writer: Box::new(writer),
            child: None, port: None, stderr: Default::default(), program_output: None };
        tokio::spawn(async move {
            let (reader, mut writer) = tokio::io::split(server);
            let mut reader = tokio::io::BufReader::new(reader);
            let mut value = 2;
            let mut seq = 1;
            while let Ok(Some(bytes)) = framing::read_message(&mut reader).await {
                let msg: Value = serde_json::from_slice(&bytes).unwrap();
                let command = msg["command"].as_str().unwrap();
                let mut success = true;
                let body = match command {
                    "initialize" => json!({"supportsConfigurationDoneRequest":true,"supportsSetVariable":true}),
                    "threads" => json!({"threads":[{"id":1,"name":"main"}]}),
                    "stackTrace" => json!({"stackFrames":[{"id":12,"name":"main","line":1,"column":1}],"totalFrames":1}),
                    "scopes" => json!({"scopes":[{"name":"Locals","variablesReference":88,"expensive":false}]}),
                    "variables" => json!({"variables":[{"name":"x","value":value.to_string(),"variablesReference":0}]}),
                    "evaluate" => json!({"result":(value*2).to_string(),"variablesReference":0}),
                    "setVariable" => {
                        let args = &msg["arguments"];
                        tx.send(args.clone()).unwrap();
                        match args["value"].as_str().unwrap().parse::<i32>() {
                            Ok(n) => value = n,
                            Err(_) => success = false,
                        }
                        json!({"value":value.to_string()})
                    }
                    _ => json!({}),
                };
                let reply = json!({"seq":seq,"type":"response","command":command,"request_seq":msg["seq"],
                    "body":body,"success":success,"message":if success { "" } else { "Expected an integer" }});
                framing::write_message(&mut writer, reply.to_string().as_bytes()).await.unwrap();
                seq += 1;
                let event = match command {
                    "attach" => json!({"seq":seq,"type":"event","event":"initialized"}),
                    "configurationDone" => json!({"seq":seq,"type":"event","event":"stopped","body":{"threadId":1,"reason":"breakpoint"}}),
                    "disconnect" => break,
                    _ => continue,
                };
                framing::write_message(&mut writer, event.to_string().as_bytes()).await.unwrap();
                seq += 1;
            }
        });
        let owner = SessionOwner::new(w.to_string(), host.project(&w)?.sink.clone());
        host.debugger.start_over(io, "Set Value".into(), "fixture".into(), json!({}), owner, None).await
    }));
    rig.cx.update(|_, cx| {
        cx.spawn(async move |_| {
            task.await.unwrap();
        })
        .detach()
    });
    rig.until("the local and watch", |cx| {
        dbg.read_with(cx, |d, _| {
            row(d, "x").is_some_and(|r| r.value == "2") && d.watch_rows().iter().any(|(_, v)| v == "4")
        })
    });
    show_debug(&mut rig);
    let edit = |rig: &mut Rig, text: &str| {
        dbg.update(&mut rig.cx, |d, cx| {
            let path = row(d, "x").unwrap().path;
            d.open_menu(point(px(300.), px(300.)), ide_gpui::debug::DbgMenu::Variable(path), cx);
        });
        rig.until("the Set Value action", |cx| cx.debug_bounds("dbg-menu-17").is_some());
        let button = at(rig, "dbg-menu-17").center();
        rig.cx.simulate_click(button, Modifiers::default());
        rig.until("the value prompt", |cx| overlay.read_with(cx, |o, _| o.title() == Some("Set Value")));
        rig.cx.update(|window, cx| {
            let input = overlay.read(cx).input().unwrap().clone();
            input.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx));
            overlay.update(cx, |o, cx| o.choose("Set Value", window, cx));
        });
    };
    edit(&mut rig, "21");
    rig.until("the assigned value and evaluated watch", |cx| {
        dbg.read_with(cx, |d, _| {
            row(d, "x").is_some_and(|r| r.value == "21") && d.watch_rows().iter().any(|(_, v)| v == "42")
        })
    });
    assert_eq!(rx.try_recv().unwrap(), json!({"variablesReference":88,"name":"x","value":"21"}));
    edit(&mut rig, "bad");
    rig.until("the adapter error", |cx| {
        dbg.read_with(cx, |d, _| d.message().is_some_and(|s| s.contains("Expected an integer")))
    });
    assert_eq!(dbg.read_with(&rig.cx, |d, _| row(d, "x").unwrap().value), "21");
    dbg.update(&mut rig.cx, |d, cx| d.stop(cx));
    rig.until("the end", |cx| dbg.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn opening_a_broken_heap_snapshot_offline_reports_the_error_and_allows_dismissal(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let dbg = debugger(&mut rig);
    let dump = rig.project().join("broken.hprof");
    std::fs::write(&dump, b"partial dump").unwrap();
    let chosen = dump.clone();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.open_heap_snapshot(cx)));
    rig.cx.simulate_path_prompt_response(move |_| Some(vec![chosen]));
    rig.until("the heap error", |cx| cx.debug_bounds("dbg-snapshot-dismiss").is_some());
    assert!(rig.cx.debug_bounds("dbg-tab-snapshot").is_some());
    assert!(debug_shown(&mut rig));
    let dismiss = rig.cx.debug_bounds("dbg-snapshot-dismiss").unwrap().center();
    rig.cx.simulate_click(dismiss, Modifiers::default());
    rig.until("the snapshot tab to close", |cx| cx.debug_bounds("dbg-tab-snapshot").is_none());
    assert!(rig.cx.debug_bounds("dbg-tab-threads").is_some());
    assert_eq!(std::fs::read(dump).unwrap(), b"partial dump");
}

/// The body of a test that skips itself, for the next test.
#[test]
#[ignore = "run by a_test_that_skips_itself_fails_where_skips_are_refused"]
fn skips_itself() {
    common::skipped("the tool is not installed on this machine");
}

/// The macOS job that runs the tests excluded on Linux sets `NO_SKIP`: a test whose tool is missing fails there.
#[test]
fn a_test_that_skips_itself_fails_where_skips_are_refused() {
    let passes = |refused: bool| {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.args(["--ignored", "--exact", "skips_itself"]).env_remove(common::NO_SKIP);
        if refused {
            command.env(common::NO_SKIP, "1");
        }
        command.output().unwrap().status.success()
    };
    assert!(passes(false), "a skip passes");
    assert!(!passes(true), "a refused skip fails");
}

/// A frame whose Locals hold the object `order` with an expression of its own and the number `x`.
fn order_frame(command: &str, _: &serde_json::Value) -> serde_json::Value {
    use serde_json::json;
    match command {
        "stackTrace" => json!({"stackFrames": [{"id": 12, "name": "main", "line": 1, "column": 1}], "totalFrames": 1}),
        "scopes" => json!({"scopes": [{"name": "Locals", "variablesReference": 88, "expensive": false}]}),
        "variables" => json!({"variables": [
            {"name": "order", "value": "Order@1", "type": "com.shop.Order", "evaluateName": "this.order", "variablesReference": 90},
            {"name": "x", "value": "2", "type": "int", "variablesReference": 0}]}),
        "evaluate" => json!({"result": "7", "variablesReference": 0}),
        _ => serde_json::Value::Null,
    }
}

#[gpui_kit::test]
fn a_value_is_evaluated_and_watched_from_its_menu_and_watches_move(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let mut rig = rig(cx);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let dbg = debugger(&mut rig);
    dbg.update(&mut rig.cx, |d, cx| d.add_watch("x + 1".into(), cx));
    let asked = common::dap::scripted(&mut rig, order_frame);
    rig.until("the variables", |cx| dbg.read_with(cx, |d, _| row(d, "x").is_some() && !d.watch_rows()[0].1.is_empty()));
    show_debug(&mut rig);
    let open = |rig: &mut Rig, name: &str| {
        // A new watch reads the frame again: its variables are gone until the adapter has answered.
        rig.until("the variable", |cx| dbg.read_with(cx, |d, _| row(d, name).is_some()));
        dbg.update(&mut rig.cx, |d, cx| {
            let path = row(d, name).unwrap().path;
            d.open_menu(point(px(300.), px(300.)), ide_gpui::debug::DbgMenu::Variable(path), cx);
        });
        rig.cx.run_until_parked();
    };
    let click = |rig: &mut Rig, id: &'static str| {
        let button = at(rig, id).center();
        rig.cx.simulate_click(button, Modifiers::default());
        rig.cx.run_until_parked();
    };
    open(&mut rig, "x");
    assert!(rig.cx.debug_bounds("dbg-menu-24").is_none(), "an int has no declaration to jump to");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.close_menu(cx)));

    open(&mut rig, "order");
    assert!(rig.cx.debug_bounds("dbg-menu-24").is_some(), "Jump to Type Source");
    click(&mut rig, "dbg-menu-25");
    let watches =
        |rig: &Rig| dbg.read_with(&rig.cx, |d, _| d.watch_rows().into_iter().map(|w| w.0).collect::<Vec<_>>());
    assert_eq!(watches(&rig), ["x + 1", "this.order"], "Add to Watches takes the adapter's expression");

    // Evaluate Expression opens the dialog with the value's expression, and Enter runs it.
    open(&mut rig, "order");
    while asked.try_recv().is_ok() {}
    click(&mut rig, "dbg-menu-7");
    assert!(rig.cx.update(|window, cx| window.has_active_dialog(cx)));
    rig.cx.simulate_keystrokes("enter");
    rig.until("the evaluation", |_| {
        asked.try_iter().any(|(command, args)| command == "evaluate" && args["expression"] == "this.order")
    });
    rig.cx.update(|window, cx| window.close_dialog(cx));
    rig.cx.run_until_parked();

    // The selected watch moves with its shortcut, and stops at the end of the list.
    rig.until("both values", |cx| dbg.read_with(cx, |d, _| d.watch_rows().iter().all(|w| w.1 == "7")));
    while asked.try_recv().is_ok() {}
    click(&mut rig, "dbg-watch-0");
    rig.cx.simulate_keystrokes("alt-shift-down");
    assert_eq!(watches(&rig), ["this.order", "x + 1"]);
    rig.cx.simulate_keystrokes("alt-shift-down");
    assert_eq!(watches(&rig), ["this.order", "x + 1"]);
    rig.cx.simulate_keystrokes("alt-shift-up");
    assert_eq!(watches(&rig), ["x + 1", "this.order"]);
    assert!(asked.try_iter().all(|(command, _)| command != "evaluate"), "moving evaluates nothing again");
    dbg.update(&mut rig.cx, |d, cx| d.stop(cx));
    rig.until("the end", |cx| dbg.read_with(cx, |d, _| !d.is_live()));
}

/// The program must not stop again at a watchpoint removed just before Resume, however slowly the adapter answers.
#[gpui_kit::test]
fn resume_waits_until_the_adapter_has_the_removed_watchpoint(cx: &mut TestAppContext) {
    fn slow(command: &str, args: &serde_json::Value) -> serde_json::Value {
        match command {
            "initialize" => serde_json::json!({"supportsConfigurationDoneRequest": true,
                "supportsDataBreakpoints": true, "supportsFunctionBreakpoints": true}),
            "setFunctionBreakpoints" => {
                std::thread::sleep(std::time::Duration::from_millis(100));
                serde_json::json!({"breakpoints": [{"verified": true}]})
            }
            "setDataBreakpoints" => serde_json::json!({"breakpoints":
                args["breakpoints"].as_array().unwrap().iter().map(|_| serde_json::json!({"verified": true}))
                    .collect::<Vec<_>>()}),
            _ => order_frame(command, args),
        }
    }
    let mut rig = rig(cx);
    rig.trust();
    let dbg = debugger(&mut rig);
    let bps = breakpoints(&mut rig);
    let asked = common::dap::scripted(&mut rig, slow);
    rig.until("the stop", |cx| dbg.read_with(cx, |d, _| row(d, "x").is_some()));
    bps.update(&mut rig.cx, |b, cx| {
        b.add_function("main", cx);
        b.add_watchpoint("x/4".into(), "x".into(), "write", None, cx);
    });
    rig.until("the watchpoint", |cx| bps.read_with(cx, |b, _| b.watchpoints()[0].state.as_ref().is_some_and(|s| s.ok)));
    asked.try_iter().for_each(drop);

    bps.update(&mut rig.cx, |b, cx| b.remove_watchpoint(0, cx));
    dbg.update(&mut rig.cx, |d, cx| d.resume(cx));
    let mut told = Vec::new();
    rig.until("the program to go on", |_| {
        told.extend(asked.try_iter());
        told.iter().any(|(command, _)| command == "continue")
    });
    let removed = told.iter().position(|(command, args)| {
        command == "setDataBreakpoints" && args["breakpoints"].as_array().unwrap().is_empty()
    });
    let resumed = told.iter().position(|(command, _)| command == "continue");
    assert!(removed.is_some() && removed < resumed, "{told:?}");
    dbg.update(&mut rig.cx, |d, cx| d.stop(cx));
    rig.until("the end", |cx| dbg.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn a_logged_class_in_the_debug_console_opens_its_source(cx: &mut TestAppContext) {
    use ide_core::event::DebugEvent as E;
    let files: &[(&str, &[u8])] =
        &[("src/com/acme/OrderService.java", b"package com.acme;\n\nclass OrderService {}\n")];
    let mut rig = common::rig_with(cx, files);
    rig.trust();
    let dbg = debugger(&mut rig);
    common::dap::scripted(&mut rig, order_frame);
    rig.until("the stop", |cx| dbg.read_with(cx, |d, _| row(d, "x").is_some()));
    dbg.update(&mut rig.cx, |d, cx| d.show_tab(ide_gpui::debug::DebugTab::Console, cx));
    show_debug(&mut rig);
    let session = dbg.read_with(&rig.cx, |d, _| d.active()).expect("a session");
    let output = E::Output { category: "stdout".into(), output: "INFO c.a.OrderService - saved\n".into() };
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.deliver(session, &output, cx)));
    rig.until("the log", |cx| dbg.read_with(cx, |d, _| d.console_text().contains("OrderService")));
    rig.cx.run_until_parked();
    let row = dbg.read_with(&rig.cx, |d, _| d.console_text().lines().position(|l| l.contains("OrderService"))).unwrap();
    let link = leak(format!("dbg-link-{row}-1"));
    assert!(rig.cx.debug_bounds(link).is_none(), "nothing before the pointer is there");
    let line = at(&mut rig, leak(format!("dbg-line-{row}"))).center();
    rig.cx.simulate_mouse_move(line, None, Modifiers::default());
    rig.until("the link", |cx| cx.debug_bounds(link).is_some());
    let link = at(&mut rig, link).center();
    rig.cx.simulate_click(link, Modifiers::default());
    let ws = rig.ws.clone();
    rig.until("the class", |cx| {
        ws.read_with(cx, |w, cx| {
            let active = w.editors().read(cx).active();
            active.is_some_and(|v| v.read(cx).path.ends_with("src/com/acme/OrderService.java"))
        })
    });
    dbg.update(&mut rig.cx, |d, cx| d.stop(cx));
    rig.until("the end", |cx| dbg.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn clear_all_in_console_empties_the_debug_console(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let dbg = debugger(&mut rig);
    common::dap::scripted(&mut rig, order_frame);
    rig.until("the stop", |cx| dbg.read_with(cx, |d, _| row(d, "x").is_some()));
    dbg.update(&mut rig.cx, |d, cx| d.show_tab(ide_gpui::debug::DebugTab::Console, cx));
    show_debug(&mut rig);
    let field = at(&mut rig, "dbg-console-field").center();
    rig.cx.simulate_click(field, Modifiers::default());
    rig.cx.simulate_input("x + 1");
    rig.cx.simulate_keystrokes("enter");
    rig.until("the value", |cx| dbg.read_with(cx, |d, _| d.console_text().contains("x + 1")));
    rig.cx.dispatch_action(ide_gpui::run::ClearConsole);
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.console_text()), "");
    dbg.update(&mut rig.cx, |d, cx| d.stop(cx));
    rig.until("the end", |cx| dbg.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn exception_filters_are_offered_before_a_session_and_kept_for_the_project(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let dbg = debugger(&mut rig);
    rig.cx.update(|window, cx| ide_gpui::debug::open_breakpoints(dbg.clone(), window, cx));
    rig.cx.run_until_parked();
    for filter in ["java-debug:caught", "debugpy:raised", "js-debug:all", "codelldb:rust_panic"] {
        assert!(rig.cx.debug_bounds(leak(format!("bpd-filter-{filter}"))).is_some(), "{filter}");
    }
    dbg.update(&mut rig.cx, |d, cx| d.set_exception_choice("js-debug:all", true, cx));
    rig.cx.run_until_parked();
    let root = rig.project().to_path_buf();
    let store = rig.dir.path().join("config/debugger.json");
    let kept = ide_gpui::dbgdata::load(&store, &root).exceptions;
    assert_eq!(kept, [("js-debug:all".to_owned(), true)].into());
}

/// An adapter with two exception filters, `odd` on by default.
fn filtering_adapter(command: &str, args: &serde_json::Value) -> serde_json::Value {
    if command != "initialize" {
        return order_frame(command, args);
    }
    serde_json::json!({"supportsConfigurationDoneRequest": true, "exceptionBreakpointFilters": [
        {"filter": "odd", "label": "Odd", "default": true}, {"filter": "even", "label": "Even", "default": false}]})
}

#[gpui_kit::test]
fn a_session_starts_with_the_exception_filters_chosen_before_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let dbg = debugger(&mut rig);
    dbg.update(&mut rig.cx, |d, cx| {
        d.set_exception_choice("fixture:odd", false, cx);
        d.set_exception_choice("fixture:even", true, cx);
    });
    rig.settle(std::time::Duration::from_millis(200));
    let asked = common::dap::scripted(&mut rig, filtering_adapter);
    rig.until("the stop", |cx| dbg.read_with(cx, |d, _| row(d, "x").is_some()));
    let sent: Vec<_> = asked.try_iter().filter(|(command, _)| command == "setExceptionBreakpoints").collect();
    assert_eq!(sent[0].1["filters"], serde_json::json!(["even"]));
    rig.cx.update(|window, cx| ide_gpui::debug::open_breakpoints(dbg.clone(), window, cx));
    rig.until("the adapter's filters", |cx| cx.debug_bounds("bpd-filter-fixture:even").is_some());
    dbg.update(&mut rig.cx, |d, cx| d.stop(cx));
    rig.until("the end", |cx| dbg.read_with(cx, |d, _| !d.is_live()));
}

fn value(name: &str, value: &str, type_name: &str) -> ide_gpui::debug::Node {
    ide_gpui::debug::Node {
        name: name.into(),
        value: value.into(),
        type_name: Some(type_name.into()),
        reference: 0,
        children: None,
        open: false,
        memory: None,
        variable: None,
        evaluate_name: None,
        read_only: true,
    }
}

#[gpui_kit::test]
fn a_pinned_field_comes_first_in_every_object_of_its_type(cx: &mut TestAppContext) {
    use ide_gpui::debug::Node;
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let dbg = debugger(&mut rig);
    show_debug(&mut rig);
    let order = |name: &str, id: &str| Node {
        reference: 2,
        children: Some(vec![value("id", id, "int"), value("total", "9", "int"), value("[0]", "1", "int")]),
        open: true,
        ..value(name, "Order@31", "shop.Order")
    };
    let locals = vec![order("a", "1"), order("b", "2"), value("n", "3", "int")];
    let scope = Node { reference: 1, children: Some(locals), open: true, ..value("Local", "", "") };
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_in_jvm(file.clone(), 0, vec![scope], cx)));
    let names = |rig: &Rig| {
        let rows = dbg.read_with(&rig.cx, |d, _| d.current_rows());
        rows.into_iter().map(|r| if r.pinned { format!("*{}", r.name) } else { r.name }).collect::<Vec<_>>()
    };
    let menu = |rig: &mut Rig, row: usize| {
        dbg.update(&mut rig.cx, |d, cx| {
            let path = d.current_rows()[row].path.clone();
            d.open_menu(point(px(300.), px(300.)), ide_gpui::debug::DbgMenu::Variable(path), cx);
        });
        rig.cx.run_until_parked();
    };
    assert_eq!(names(&rig), ["Local", "a", "id", "total", "[0]", "b", "id", "total", "[0]", "n"]);

    menu(&mut rig, 4);
    at(&mut rig, "dbg-menu-12");
    assert!(rig.cx.debug_bounds("dbg-menu-36").is_none(), "an element is no field");
    dbg.update(&mut rig.cx, |d, cx| d.close_menu(cx));
    menu(&mut rig, 3);
    let pin = at(&mut rig, "dbg-menu-36").center();
    rig.cx.simulate_click(pin, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(names(&rig), ["Local", "a", "*total", "id", "[0]", "b", "*total", "id", "[0]", "n"]);
    at(&mut rig, "dbg-var-pin-2");

    // The moved row still answers for its own field.
    menu(&mut rig, 6);
    let unpin = at(&mut rig, "dbg-menu-36").center();
    rig.cx.simulate_click(unpin, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(names(&rig), ["Local", "a", "id", "total", "[0]", "b", "id", "total", "[0]", "n"]);
}

static GOTO_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn goto_adapter(command: &str, args: &serde_json::Value) -> serde_json::Value {
    match command {
        "stackTrace" => serde_json::json!({"totalFrames": 1, "stackFrames": [
            {"id": 12, "name": "main", "line": 1, "column": 1, "source": {"path": GOTO_FILE.get()}}]}),
        "initialize" => {
            serde_json::json!({"supportsConfigurationDoneRequest": true, "supportsGotoTargetsRequest": true})
        }
        "gotoTargets" => serde_json::json!({"targets": [{"id": 7, "label": "here", "line": args["line"]}]}),
        _ => order_frame(command, args),
    }
}

#[gpui_kit::test]
fn set_next_statement_moves_the_program_to_the_caret_only_in_the_file_it_stands_in(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let here = write_project(&rig);
    let other = here.with_file_name("other.rs");
    std::fs::write(
        &other,
        "fn other() {}
",
    )
    .unwrap();
    GOTO_FILE.set(here.clone()).unwrap();
    let dbg = debugger(&mut rig);
    let asked = common::dap::scripted(&mut rig, goto_adapter);
    rig.until("the stop", |cx| dbg.read_with(cx, |d, _| row(d, "x").is_some()));
    let goto = |asked: &std::sync::mpsc::Receiver<(String, serde_json::Value)>| {
        asked.try_iter().filter(|(c, _)| c.starts_with("goto")).collect::<Vec<_>>()
    };
    goto(&asked);

    let ws = rig.ws.clone();
    let show = |rig: &mut Rig, file: &Path| {
        let (to, file) = (file.to_path_buf(), file.to_path_buf());
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(to, None, window, cx)));
        rig.until("the editor", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file))
        });
    };
    show(&mut rig, &here);
    show(&mut rig, &other);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.set_next_statement(cx)));
    rig.settle(std::time::Duration::from_millis(200));
    assert_eq!(goto(&asked), [], "the caret is in another file");

    show(&mut rig, &here);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.goto(ide_core::Pos::new(2, 0), window, cx)));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.set_next_statement(cx)));
    rig.settle(std::time::Duration::from_millis(300));
    let sent = goto(&asked);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!((&sent[0].0, &sent[0].1["line"]), (&"gotoTargets".to_owned(), &serde_json::json!(3)));
    assert_eq!(sent[1].1, serde_json::json!({"threadId": 1, "targetId": 7}));
}

#[gpui_kit::test]
fn a_marked_jvm_object_shows_its_label_wherever_it_appears_until_it_is_unmarked(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = write_project(&rig);
    open(&mut rig, &file);
    let dbg = debugger(&mut rig);
    show_debug(&mut rig);
    let locals = vec![value("order", "Order@31", "Order"), value("same", "Order@31", "Object"), value("n", "3", "int")];
    let scope = ide_gpui::debug::Node { reference: 1, children: Some(locals), open: true, ..value("Local", "", "") };
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_in_jvm(file.clone(), 0, vec![scope], cx)));

    // From the row's menu.
    let row = at(&mut rig, "dbg-var-1").center();
    rig.cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::none());
    let item = at(&mut rig, "dbg-menu-31").center();
    rig.cx.simulate_click(item, Modifiers::none());
    rig.cx.run_until_parked();
    rig.cx.simulate_input("first");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    let marks =
        |rig: &Rig| dbg.read_with(&rig.cx, |d, _| d.current_rows().into_iter().map(|r| r.mark).collect::<Vec<_>>());
    assert_eq!(marks(&rig), [None, Some("first".into()), Some("first".into()), None]);
    let shown = dbg.read_with(&rig.cx, |d, _| d.variable_rows());
    assert_eq!(shown[1].2, "[first] Order@31");
    at(&mut rig, "dbg-var-mark-2");

    // F3 on the selected row takes it away.
    let row = at(&mut rig, "dbg-var-2").center();
    rig.cx.simulate_click(row, Modifiers::none());
    rig.cx.simulate_keystrokes("f3");
    rig.cx.run_until_parked();
    assert_eq!(marks(&rig), [None, None, None, None]);
}

static INLINE_SOURCE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn inline_frame(command: &str, args: &serde_json::Value) -> serde_json::Value {
    use serde_json::json;
    match command {
        "stackTrace" => {
            let source = json!({"name": "main.rs", "path": INLINE_SOURCE.get().unwrap()});
            json!({"stackFrames": [{"id": 12, "name": "main", "line": 3, "column": 1, "source": source}], "totalFrames": 1})
        }
        "evaluate" => {
            json!({"result": format!("<{}>", args["expression"].as_str().unwrap()), "variablesReference": 0})
        }
        _ => order_frame(command, args),
    }
}

#[gpui_kit::test]
fn inline_watches_show_at_their_lines_follow_edits_and_are_edited_in_variables(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = write_project(&rig);
    INLINE_SOURCE.set(file.clone()).unwrap();
    open(&mut rig, &file);
    let dbg = debugger(&mut rig);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let hints = |cx: &gpui_kit::VisualTestContext| {
        let state = view.read_with(cx, |v, _| v.state.clone());
        state.read_with(cx, |s, _| {
            let line = |at: usize| s.text().to_string()[..at].matches('\n').count();
            s.inlay_hints().iter().map(|h| (line(h.offset), h.label.to_string())).collect::<Vec<_>>()
        })
    };
    let asked = common::dap::scripted(&mut rig, inline_frame);
    rig.until("the variables", |cx| dbg.read_with(cx, |d, _| row(d, "x").is_some()));
    show_debug(&mut rig);

    // The word at the caret, on the caret's line.
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let at = ide_core::Pos::new(4, 9);
            v.select_range(ide_core::Range { start: at, end: at }, cx);
            v.state.update(cx, |s, cx| s.focus(window, cx));
        })
    });
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(ide_gpui::debug::AddInlineWatch);
    rig.until("its value", |cx| hints(cx).iter().any(|(l, t)| *l == 4 && t.ends_with("total: <total>")));

    // A value of Variables goes to the execution line; the other watch is not evaluated again.
    while asked.try_recv().is_ok() {}
    dbg.update(&mut rig.cx, |d, cx| {
        let path = row(d, "order").unwrap().path;
        d.open_menu(point(px(300.), px(300.)), ide_gpui::debug::DbgMenu::Variable(path), cx);
    });
    rig.cx.run_until_parked();
    let add = at(&mut rig, "dbg-menu-32").center();
    rig.cx.simulate_click(add, Modifiers::default());
    rig.until("the second value", |cx| {
        hints(cx).iter().any(|(l, t)| *l == 2 && t.ends_with("this.order: <this.order>"))
    });
    let evaluated: Vec<_> = asked.try_iter().filter(|(c, _)| c == "evaluate").collect();
    assert_eq!(evaluated.len(), 1, "{evaluated:?}");

    // They follow an edit above them and are kept for the project.
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let start = ide_core::Pos::new(0, 0);
            v.select_range(ide_core::Range { start, end: start }, cx);
            v.state.update(cx, |s, cx| s.insert("// one\n", window, cx));
        })
    });
    rig.cx.run_until_parked();
    let rows = |rig: &Rig| {
        let rows = dbg.read_with(&rig.cx, |d, cx| d.inline_rows(cx));
        rows.into_iter().map(|(w, v)| (w.line, w.expression, v)).collect::<Vec<_>>()
    };
    let total = |line| (line, "total".to_owned(), "<total>".to_owned());
    assert_eq!(rows(&rig), [total(5), (3, "this.order".into(), "<this.order>".into())]);
    let saved = std::fs::read_to_string(
        rig.ws.read_with(&rig.cx, |w, _| w.backend().clone()).project_store().join("inline-watches.json"),
    )
    .unwrap();
    assert!(saved.contains("this.order"), "{saved}");

    // The cross of a row removes its watch, also from the editor.
    let remove = at(&mut rig, "dbg-remove-inline-1").center();
    rig.cx.simulate_click(remove, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(rows(&rig), [total(5)]);
    assert!(hints(&rig.cx).iter().all(|(_, t)| !t.contains("this.order")));
    dbg.update(&mut rig.cx, |d, cx| d.stop(cx));
    rig.until("the end", |cx| dbg.read_with(cx, |d, _| !d.is_live()));
    assert!(hints(&rig.cx).iter().all(|(_, t)| !t.contains("total: <")));
}
