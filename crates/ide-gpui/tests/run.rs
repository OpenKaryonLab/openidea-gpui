//! Run configurations through a real host: output, exit codes, stdin, stop, trust and the editor form.

mod common;

use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use common::{Rig, rig};
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::run::Run;
use ide_gpui::workspace::ToolId;
use ide_run::RunConfig;

fn sh(name: &str, script: &str) -> RunConfig {
    RunConfig {
        id: format!("test:{name}"),
        name: name.into(),
        kind: "shell".into(),
        command: "sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn start(rig: &mut Rig, config: RunConfig) {
    let run = run(rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
}

fn text(rig: &Rig, run: &Entity<Run>, tab: usize) -> String {
    run.read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default())
}

fn wait_text(rig: &mut Rig, run: &Entity<Run>, tab: usize, needle: &str) {
    let run = run.clone();
    rig.until(needle, |cx| run.read_with(cx, |r, cx| r.view(tab).is_some_and(|v| v.read(cx).text().contains(needle))));
}

fn wait_exit(rig: &mut Rig, run: &Entity<Run>, tab: usize) -> Option<i32> {
    let r = run.clone();
    rig.until("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(tab).is_some()));
    run.read_with(&rig.cx, |r, _| r.exit_code(tab).unwrap())
}

#[gpui_kit::test]
fn stdout_stderr_and_exit_code_are_shown(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    start(&mut rig, sh("out", "echo to-out; echo to-err >&2; exit 3"));
    assert_eq!(wait_exit(&mut rig, &run, 0), Some(3));
    wait_text(&mut rig, &run, 0, "Process finished with exit code 3");
    let shown = text(&rig, &run, 0);
    assert_eq!(shown.matches("exit code 3").count(), 1, "the host already says it: {shown}");
    assert!(shown.contains("to-out") && shown.contains("to-err"), "{shown}");
    run.read_with(&rig.cx, |r, cx| {
        let view = r.view(0).unwrap().read(cx);
        let grid = view.grid();
        let find = |word: &str| {
            (0..24)
                .find(|&l| word.chars().enumerate().all(|(i, c)| grid[Point::new(Line(l), Column(i))].c == c))
                .map(|l| grid[Point::new(Line(l), Column(0))].fg)
        };
        assert_eq!(find("to-err"), Some(Color::Named(NamedColor::Red)));
        assert_eq!(find("to-out"), Some(Color::Named(NamedColor::Foreground)));
    });
}

#[gpui_kit::test]
fn stop_kills_the_process_and_rerun_reuses_the_tab(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let config = sh("sleeper", "echo pid=$$; exec sleep 300");
    start(&mut rig, config.clone());
    let mut pid = String::new();
    rig.until("the pid", |cx| {
        let t = run.read_with(cx, |r, cx| r.view(0).map(|v| v.read(cx).text()).unwrap_or_default());
        pid = t.lines().filter_map(|l| l.strip_prefix("pid=")).collect();
        !pid.is_empty() && run.read_with(cx, |r, _| r.run_id(0).is_some())
    });
    let alive = |pid: &str| {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    assert!(alive(&pid));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
    wait_exit(&mut rig, &run, 0);
    rig.until("the process to die", |_| !alive(&pid));

    start(&mut rig, config);
    rig.until("the second run", |cx| run.read_with(cx, |r, _| r.exit_code(0).is_none() && r.run_id(0).is_some()));
    assert_eq!(run.read_with(&rig.cx, |r, _| r.tab_count()), 1);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.close_tab(0, cx)));
}

#[gpui_kit::test]
fn a_run_with_a_callback_asks_before_a_second_instance(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let config = sh("server", "exec sleep 300");
    start(&mut rig, config.clone());
    rig.until("the first run", |cx| run.read_with(cx, |r, _| r.run_id(0).is_some()));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start_then(config, |_, _, _| {}, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the rerun prompt", |cx| {
        overlay.read_with(cx, |o, _| o.title().is_some_and(|t| t.contains("\"server\" is running")))
    });
    assert_eq!(run.read_with(&rig.cx, |r, _| r.tab_count()), 1);
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.close_tab(0, cx)));
}

#[gpui_kit::test]
fn typed_input_reaches_stdin(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    start(&mut rig, sh("stdin", "read a; echo got=$a"));
    let r = run.clone();
    rig.until("the run", |cx| r.read_with(cx, |r, _| r.run_id(0).is_some()));
    let view = run.read_with(&rig.cx, |r, _| r.view(0).unwrap().clone());
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.write("hello\r".into(), cx)));
    wait_text(&mut rig, &run, 0, "got=hello");
    assert_eq!(wait_exit(&mut rig, &run, 0), Some(0));
}

#[gpui_kit::test]
fn a_pty_run_renders_as_a_terminal(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let mut config = sh("pty", r"printf '\033[32mgreen\033[0m\n'");
    config.extras.emulate_terminal = true;
    start(&mut rig, config);
    wait_text(&mut rig, &run, 0, "green");
    assert_eq!(wait_exit(&mut rig, &run, 0), Some(0));
}

#[gpui_kit::test]
fn a_restricted_project_does_not_run(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let run = run(&rig);
    start(&mut rig, sh("no", "echo should-not-run"));
    rig.cx.run_until_parked();
    run.read_with(&rig.cx, |r, _| {
        assert_eq!(r.tab_count(), 0);
        assert!(r.message().is_some_and(|m| m.contains("restricted mode")));
    });
    let notice = rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).notice().map(|n| n.1.clone()));
    assert!(notice.is_some_and(|n| n.contains("restricted mode")));
}

#[gpui_kit::test]
fn the_editor_form_saves_a_configuration(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.edit(true, window, cx)));
    rig.cx.run_until_parked();
    click(&mut rig, "cfg-kind-program");
    let form = bar.read_with(&rig.cx, |b, _| b.form().unwrap().clone());
    rig.cx.update(|window, cx| {
        let set =
            |state: &Entity<gpui_kit::component::input::InputState>,
             text: &str,
             window: &mut gpui_kit::Window,
             cx: &mut gpui_kit::App| { state.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx)) };
        let f = form.read(cx);
        let (name, cwd, env) = (f.name.clone(), f.cwd.clone(), f.env.clone());
        set(&name, "Say hi", window, cx);
        form.update(cx, |f, cx| {
            f.set_param("program", "sh", window, cx);
            f.set_param("arguments", "-c 'echo'", window, cx);
        });
        set(&cwd, "", window, cx);
        set(&env, "A=1 B=two", window, cx);
        let config = form.read(cx).config(cx);
        assert_eq!((config.name.as_str(), config.command.as_str()), ("Say hi", "sh"));
        assert_eq!(config.env.get("B").map(String::as_str), Some("two"));
        run.update(cx, |r, cx| r.save(config, cx));
    });
    let r = run.clone();
    rig.until("the saved configuration", |cx| {
        r.read_with(cx, |r, _| r.selected_config().is_some_and(|c| c.name == "Say hi"))
    });
    let saved = std::fs::read_to_string(rig.project().join(".openidea/run.toml")).unwrap();
    assert!(saved.contains("Say hi"), "{saved}");
    assert!(run.read_with(&rig.cx, |r, _| r.configs().iter().any(|c| c.name == "Say hi" && !c.detected)));
}

#[gpui_kit::test]
fn deleting_asks_first_and_removes_the_saved_configuration(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(sh("Doomed", "true"), cx)));
    let r = run.clone();
    rig.until("the saved configuration", |cx| {
        r.read_with(cx, |r, _| r.selected_config().is_some_and(|c| c.name == "Doomed"))
    });

    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.ask_delete(window, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.title().map(str::to_owned)).as_deref(), Some("Delete \"Doomed\"?"));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));
    rig.cx.run_until_parked();
    assert!(run.read_with(&rig.cx, |r, _| r.configs().iter().any(|c| c.name == "Doomed")));

    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.ask_delete(window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Delete", window, cx)));
    let r = run.clone();
    rig.until("it to be gone", |cx| r.read_with(cx, |r, _| !r.configs().iter().any(|c| c.name == "Doomed")));
    let saved = std::fs::read_to_string(rig.project().join(".openidea/run.toml")).unwrap_or_default();
    assert!(!saved.contains("Doomed"), "{saved}");
}

#[gpui_kit::test]
fn a_first_stop_ends_a_run_even_when_the_parent_ignored_sigint(cx: &mut TestAppContext) {
    // what `app &` in a shell leaves behind; the rig restores the defaults, as main does
    unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    start(&mut rig, sh("sleeper", "exec sleep 300"));
    let r = run.clone();
    rig.until("the run", |cx| r.read_with(cx, |r, _| r.run_id(0).is_some()));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
    wait_exit(&mut rig, &run, 0);
}

fn show_run(rig: &mut Rig) {
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Run, cx)));
    rig.cx.run_until_parked();
}

fn click(rig: &mut Rig, selector: &'static str) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
    rig.cx.simulate_click(at.center(), Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_clicked_file_link_in_the_output_opens_the_file_at_its_line(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("src/a.rs", b"one\ntwo\nthree\n")]);
    rig.trust();
    let run = run(&rig);
    start(&mut rig, sh("link", "echo src/a.rs:2:1: boom; echo https://example.com/x"));
    show_run(&mut rig);
    // "boom" is in the echoed command too: wait for the line of the output itself.
    let printed = run.clone();
    rig.until("the printed link", |cx| {
        printed.read_with(cx, |r, cx| {
            r.view(0).is_some_and(|v| v.read(cx).text().lines().any(|l| l.starts_with("src/a.rs:2")))
        })
    });
    rig.cx.run_until_parked();
    let (row, view) = run.read_with(&rig.cx, |r, cx| {
        let v = r.view(0).unwrap().clone();
        (v.read(cx).text().lines().position(|l| l.starts_with("src/a.rs:2")).unwrap(), v)
    });
    let at = view.read_with(&rig.cx, |v, _| v.position_of(row, 3));
    rig.cx.simulate_click(at, Modifiers::default());
    let ws = rig.ws.clone();
    rig.until("the file", |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with("src/a.rs")))
    });
    let line = rig.ws.read_with(&rig.cx, |w, cx| {
        let v = w.editors().read(cx).active().unwrap().read(cx);
        let s = v.state.read(cx);
        ide_gpui::lsp::pos_at(s.text(), s.cursor()).line
    });
    assert_eq!(line, 1);
}

#[gpui_kit::test]
fn a_logged_class_links_to_its_source_and_asks_when_several_match(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(
        cx,
        &[
            ("src/com/acme/OrderService.java", b"package com.acme;\n\npublic class OrderService {}\n"),
            ("src/com/acme/Twice.java", b"package com.acme;\nclass Twice {}\n"),
            ("src/com/apex/Twice.kt", b"package com.apex\nclass Twice\n"),
        ],
    );
    rig.trust();
    let run = run(&rig);
    let script = "echo 'INFO c.a.OrderService - saved'; echo 'WARN c.a.Twice - slow'; echo 'INFO c.a.Absent - gone'";
    start(&mut rig, sh("log", script));
    show_run(&mut rig);
    let view = run.read_with(&rig.cx, |r, _| r.view(0).unwrap().clone());
    let printed = view.clone();
    rig.until("the log", |cx| printed.read_with(cx, |v, _| v.text().lines().any(|l| l.starts_with("INFO c.a.Absent"))));
    rig.cx.run_until_parked();
    let row = |rig: &common::Rig, start: &str| {
        view.read_with(&rig.cx, |v, _| {
            let row = v.text().lines().position(|l| l.starts_with(start)).unwrap();
            v.position_of(row, 8)
        })
    };
    let class = row(&rig, "INFO c.a.OrderService");
    assert!(
        view.read_with(&rig.cx, |v, cx| v.link_shown_at(class, cx).is_none()),
        "nothing before the pointer is there"
    );
    let linked = |rig: &mut common::Rig, at| {
        rig.cx.simulate_mouse_move(at, None, Modifiers::default());
        let view = view.clone();
        rig.until("the link", |cx| view.read_with(cx, |v, cx| v.link_shown_at(at, cx).is_some()));
    };
    linked(&mut rig, class);
    rig.cx.simulate_click(class, Modifiers::default());
    let ws = rig.ws.clone();
    rig.until("the class", |cx| {
        ws.read_with(cx, |w, cx| {
            let active = w.editors().read(cx).active();
            active.is_some_and(|v| v.read(cx).path.ends_with("src/com/acme/OrderService.java"))
        })
    });
    let line = rig.ws.read_with(&rig.cx, |w, cx| {
        let v = w.editors().read(cx).active().unwrap().read(cx);
        let s = v.state.read(cx);
        ide_gpui::lsp::pos_at(s.text(), s.cursor()).line
    });
    assert_eq!(line, 2);

    let twice = row(&rig, "WARN c.a.Twice");
    linked(&mut rig, twice);
    rig.cx.simulate_click(twice, Modifiers::default());
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    rig.until("the chooser", |cx| quick.read_with(cx, |q, _| q.is_open()));
    let mut offered: Vec<_> = quick.read_with(&rig.cx, |q, _| q.items().iter().map(|i| i.label.clone()).collect());
    offered.sort();
    assert_eq!(offered, ["Twice.java", "Twice.kt"]);
    rig.cx.simulate_keystrokes("escape");

    let absent = row(&rig, "INFO c.a.Absent");
    rig.cx.simulate_mouse_move(absent, None, Modifiers::default());
    rig.settle(std::time::Duration::from_millis(300));
    assert!(view.read_with(&rig.cx, |v, cx| v.link_shown_at(absent, cx).is_none()), "a class of a library is no link");
}

/// The first scan of a project may still run when a test is double-clicked.
#[gpui_kit::test]
fn a_test_opens_its_source_once_the_scan_has_found_it(cx: &mut TestAppContext) {
    let report = br#"<testsuite name="cart"><testcase name="sums" file="/ci/work/src/cart.test.js" line="2">
        <failure message="expected 3"/></testcase></testsuite>"#;
    // The other files make a scan long enough to be paused.
    let others: Vec<String> = (0..500).map(|n| format!("other/f{n}.js")).collect();
    let mut files: Vec<(&str, &[u8])> = others.iter().map(|name| (name.as_str(), &b"x\n"[..])).collect();
    files.extend([("report.xml", &report[..]), ("src/cart.test.js", b"one\ntwo\n")]);
    let mut rig = common::rig_with(cx, &files);
    rig.trust();
    let run = run(&rig);
    let path = rig.project().join("report.xml");
    run.update(&mut rig.cx, |r, cx| r.import_tests(path, cx));
    show_run(&mut rig);
    wait_text(&mut rig, &run, 0, "expected 3");

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let index = backend.host.project(&backend.window).unwrap().index.clone();
    let settle = || assert!(index.wait_idle(std::time::Duration::from_secs(20)));
    let listed = || !index.files_named("cart.test.js").is_empty();
    // A scan can end, or list the file, before it is paused: ask for another one then.
    let paused = (0..200).find_map(|_| {
        settle();
        index.set_scope(Vec::new(), vec!["**/cart.test.js".into()]);
        settle();
        assert!(!listed());
        // The scan's task is one of the next ones: other parts of the app may take some too.
        let last = ide_core::TaskId::next().0;
        index.set_scope(Vec::new(), Vec::new());
        while !listed() {
            let scan =
                (last + 1..last + 9).map(ide_core::TaskId).find(|id| index.scan_pause(*id, Some(true)).is_some());
            let Some(scan) = scan else { continue };
            // What the scan was already doing when it was paused.
            std::thread::sleep(std::time::Duration::from_millis(100));
            if !listed() {
                return Some(scan);
            }
            index.scan_pause(scan, Some(false));
        }
        None
    });
    let scan = paused.expect("a scan to pause");

    let row = rig.cx.debug_bounds("test-row-sums").expect("the failed test").center();
    rig.cx.simulate_event(gpui_kit::MouseDownEvent { position: row, click_count: 2, ..Default::default() });
    rig.cx.simulate_event(gpui_kit::MouseUpEvent { position: row, click_count: 2, ..Default::default() });
    // Long enough for a lookup that does not wait to have found nothing.
    std::thread::sleep(std::time::Duration::from_millis(300));
    rig.cx.run_until_parked();
    index.scan_pause(scan, Some(false));
    let ws = rig.ws.clone();
    rig.until("the source", |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with("src/cart.test.js"))
        })
    });
}

#[gpui_kit::test]
fn an_imported_report_shows_its_tests_in_a_tab_that_cannot_run(cx: &mut TestAppContext) {
    let report = br#"<testsuite name="cart">
        <testcase name="adds" file="/ci/work/src/cart.test.js" line="1"/>
        <testcase name="sums" file="/ci/work/src/cart.test.js" line="2"><failure message="expected 3"/></testcase>
        <system-out>of the suite</system-out></testsuite>"#;
    let files: &[(&str, &[u8])] =
        &[("report.xml", report), ("other.xml", b"<project/>"), ("src/cart.test.js", b"one\ntwo\nthree\n")];
    let mut rig = common::rig_with(cx, files);
    rig.trust();
    let run = run(&rig);
    let import = |rig: &mut common::Rig, file: &str| {
        let path = rig.project().join(file);
        run.update(&mut rig.cx, |r, cx| r.import_tests(path, cx));
    };
    import(&mut rig, "report.xml");
    let r = run.clone();
    rig.until("the tab", |cx| r.read_with(cx, |r, _| r.tab_count() == 1));
    show_run(&mut rig);
    wait_text(&mut rig, &run, 0, "expected 3");
    assert!(run.read_with(&rig.cx, |r, cx| r.view(0).unwrap().read(cx).text().contains("of the suite")));
    assert_eq!(
        run.read_with(&rig.cx, |r, _| (r.tab_name(0).map(str::to_owned), r.exit_code(0))),
        (Some("report.xml".to_owned()), Some(Some(1)))
    );
    let panel = run.read_with(&rig.cx, |r, _| r.tests(0).unwrap().clone());
    assert_eq!(panel.read_with(&rig.cx, |p, _| (p.counts().passed, p.counts().failed)), (1, 1));
    let state = run.read_with(&rig.cx, |r, cx| r.test_state_of(|p| p.ends_with(&["sums".to_owned()]), cx));
    assert_eq!(state, None, "no gutter state");

    // Rerun and Debug do nothing: there is nothing to run.
    for tool in ["run-rerun", "run-debug", "tests-rerun-failed"] {
        let at = rig.cx.debug_bounds(tool).unwrap_or_else(|| panic!("no {tool}")).center();
        rig.cx.simulate_click(at, Modifiers::default());
        rig.cx.run_until_parked();
    }
    assert!(rig.cx.debug_bounds("run-automatic").is_none());
    assert_eq!(run.read_with(&rig.cx, |r, _| (r.tab_count(), r.exit_code(0))), (1, Some(Some(1))));

    // The path is of another machine.
    let row = rig.cx.debug_bounds("test-row-sums").expect("the failed test").center();
    rig.cx.simulate_event(gpui_kit::MouseDownEvent { position: row, click_count: 2, ..Default::default() });
    rig.cx.simulate_event(gpui_kit::MouseUpEvent { position: row, click_count: 2, ..Default::default() });
    let ws = rig.ws.clone();
    rig.until("the source", |cx| {
        ws.read_with(cx, |w, cx| {
            let active = w.editors().read(cx).active();
            active.is_some_and(|v| v.read(cx).path.ends_with("src/cart.test.js"))
        })
    });

    import(&mut rig, "other.xml");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the refusal", |cx| {
        overlay.read_with(cx, |o, _| o.notice().is_some_and(|n| n.1.contains("not a JUnit XML report")))
    });
    assert_eq!(run.read_with(&rig.cx, |r, _| r.tab_count()), 1);
}

#[gpui_kit::test]
fn a_failed_assertion_opens_its_values_side_by_side(cx: &mut TestAppContext) {
    let report = br#"<testsuite name="cart"><testcase name="sums" classname="Cart">
        <failure message="expected: &lt;3&gt; but was: &lt;4&gt;"/></testcase>
        <testcase name="throws" classname="Cart"><failure message="boom"/></testcase></testsuite>"#;
    let mut rig = common::rig_with(cx, &[("report.xml", report)]);
    rig.trust();
    let run = run(&rig);
    let path = rig.project().join("report.xml");
    run.update(&mut rig.cx, |r, cx| r.import_tests(path, cx));
    let r = run.clone();
    rig.until("the tab", |cx| r.read_with(cx, |r, _| r.tab_count() == 1));
    show_run(&mut rig);
    wait_text(&mut rig, &run, 0, "boom");

    right_click(&mut rig, "test-row-throws");
    assert!(rig.cx.debug_bounds("tests-row-menu-4").is_some());
    assert!(rig.cx.debug_bounds("tests-row-menu-5").is_none(), "nothing was compared");
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();

    right_click(&mut rig, "test-row-sums");
    click(&mut rig, "tests-row-menu-5");
    rig.cx.run_until_parked();
    let tab = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab());
    let (tab, front) = tab.expect("the diff");
    assert!(front);
    let sides = tab.read_with(&rig.cx, |t, _| t.sides().cloned());
    assert_eq!(sides, Some(("3".to_owned(), "4".to_owned())));
}

#[gpui_kit::test]
fn the_toolbar_clears_finds_wraps_and_the_tabs_reorder(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    rig.trust();
    let run = run(&rig);
    start(&mut rig, sh("first", "echo alpha-output; sleep 300"));
    show_run(&mut rig);
    wait_text(&mut rig, &run, 0, "alpha-output");
    start(&mut rig, sh("second", "exit 2"));
    wait_exit(&mut rig, &run, 1);
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("run-tab-0").is_some() && rig.cx.debug_bounds("run-tab-1").is_some());

    run.update(&mut rig.cx, |r, cx| r.move_tab(1, 0, cx));
    assert_eq!(
        run.read_with(&rig.cx, |r, _| (r.tab_name(0).map(str::to_owned), r.active_tab())),
        (Some("second".into()), 0)
    );
    click(&mut rig, "run-tab-1");
    assert_eq!(run.read_with(&rig.cx, |r, _| r.active_tab()), 1);

    click(&mut rig, "run-soft-wrap");
    assert!(run.read_with(&rig.cx, |r, _| r.soft_wrap()));
    rig.cx.run_until_parked();
    assert!(run.read_with(&rig.cx, |r, cx| r.view(1).unwrap().read(cx).soft_wrap()));

    click(&mut rig, "run-find");
    assert!(run.read_with(&rig.cx, |r, _| r.find_open()));
    let view = run.read_with(&rig.cx, |r, _| r.view(1).unwrap().clone());
    assert!(view.update(&mut rig.cx, |v, cx| v.find("alpha", true, cx)));

    click(&mut rig, "run-more-actions");
    assert!(rig.cx.debug_bounds("run-more-menu-0").is_some(), "the More Actions menu");
    rig.cx.simulate_keystrokes("escape");
    click(&mut rig, "run-clear");
    assert!(!text(&rig, &run, 1).contains("alpha-output"), "{:?}", text(&rig, &run, 1));
    click(&mut rig, "run-stop");
    click(&mut rig, "run-close-1");
    assert_eq!(run.read_with(&rig.cx, |r, _| r.tab_count()), 1);
}

#[gpui_kit::test]
fn rerunning_failed_cargo_tests_and_doctests_keeps_one_tab_and_tree(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let script = r#"
        unit() {
            echo '     Running unittests src/lib.rs (target/debug/deps/app-1)'
            echo 'test tests::a ... FAILED'
        }
        docs() {
            echo '   Doc-tests app'
            echo "test src/lib.rs - price (line 3) ... $1"
        }
        case "$*" in
            "") unit; docs FAILED ;;
            "--tests -- tests::a --exact") unit ;;
            "--doc -- price")
                if [ -f retried ]; then docs ok; exit 0; fi
                touch retried
                docs FAILED ;;
            *) echo "unexpected filters: $*"; exit 3 ;;
        esac
        exit 101
    "#;
    let mut config = sh("cargo test", script);
    config.kind = "cargo".into();
    config.args.push("test".into());
    config.is_test = true;
    config.cwd = Some(rig.project().into());
    start(&mut rig, config);
    for (launches, failed) in [(1, 2), (3, 2), (5, 1)] {
        rig.until("the complete cargo run", |cx| {
            run.read_with(cx, |r, _| r.launches() == launches && r.exit_code(0).is_some())
        });
        let panel = run.read_with(&rig.cx, |r, _| {
            assert_eq!(r.tab_count(), 1);
            assert_eq!(r.exit_code(0), Some(Some(101)), "a successful doctest cannot hide a failed unit test");
            r.tests(0).unwrap().clone()
        });
        let counts = panel.read_with(&rig.cx, |p, _| p.counts());
        assert_eq!((counts.failed, counts.passed), (failed, 2 - failed));
        wait_text(&mut rig, &run, 0, "test src/lib.rs - price");
        assert!(text(&rig, &run, 0).contains("test tests::a ... FAILED"));
        if failed == 2 {
            rig.cx.update(|_, cx| panel.update(cx, |_, cx| cx.emit(ide_gpui::testtree::TestEvt::RerunFailed)));
        }
    }
}

#[gpui_kit::test]
fn a_test_run_fills_the_tree_and_a_click_shows_the_output_of_one_test(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("src/math.rs", b"a\nb\n")]);
    rig.trust();
    let run = run(&rig);
    let script = "echo '     Running unittests src/lib.rs (target/debug/deps/app-1)'; echo 'test math::adds ... ok'; \
        echo 'test math::fails ... FAILED'; echo '---- math::fails stdout ----'; \
        echo \"thread 'x' panicked at src/math.rs:2:5:\"; echo 'boom text'; echo 'failures:'; \
        echo 'test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s'; exit 101";
    let mut config = sh("cargo test", script);
    config.kind = "cargo".into();
    config.args.push("test".into());
    config.is_test = true;
    start(&mut rig, config);
    show_run(&mut rig);
    wait_exit(&mut rig, &run, 0);
    let panel = run.read_with(&rig.cx, |r, _| r.tests(0).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the failing test", |cx| p.read_with(cx, |p, _| p.counts().failed == 1 && p.counts().passed == 1));
    rig.cx.run_until_parked();
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.failed()), [["src/lib.rs", "math", "fails"]]);
    let names: Vec<String> = panel.read_with(&rig.cx, |p, _| p.row_names().into_iter().map(|r| r.0).collect());
    assert_eq!(names, ["src/lib.rs", "math", "fails"], "passed tests are hidden by default");

    let fails = ["math".to_owned(), "fails".to_owned()];
    let state = run.read_with(&rig.cx, |r, cx| r.test_state(&fails, cx));
    assert_eq!(state, Some(ide_gpui::testtree::Status::Failed));
    assert_eq!(
        run.read_with(&rig.cx, |r, cx| r.test_state(&["adds".to_owned()], cx)),
        Some(ide_gpui::testtree::Status::Passed)
    );

    click(&mut rig, "test-row-fails");
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.simulate_keystrokes("cmd--");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.row_names().len()), 1, "cmd-- collapses the tree");
    rig.cx.simulate_keystrokes("cmd-=");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.row_names().len()), 3, "cmd-= expands it");
    let out = panel.read_with(&rig.cx, |p, _| p.selected_output().unwrap());
    assert!(out.iter().any(|l| l == "boom text"), "{out:?}");
    assert!(rig.cx.debug_bounds("tests-show-all").is_some());
    click(&mut rig, "tests-show-all");
    assert!(panel.read_with(&rig.cx, |p, _| p.selected_output().is_none()));

    click(&mut rig, "test-row-fails");
    let at = rig.cx.debug_bounds("test-row-fails").unwrap().center();
    for count in [1, 2] {
        rig.cx.simulate_event(gpui_kit::MouseDownEvent {
            position: at,
            button: gpui_kit::MouseButton::Left,
            modifiers: Default::default(),
            click_count: count,
            first_mouse: false,
        });
        rig.cx.simulate_event(gpui_kit::MouseUpEvent {
            position: at,
            button: gpui_kit::MouseButton::Left,
            modifiers: Default::default(),
            click_count: count,
        });
    }
    let ws = rig.ws.clone();
    rig.until("the panic location", |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with("src/math.rs"))
        })
    });

    click(&mut rig, "tests-show-passed");
    let names: Vec<String> = panel.read_with(&rig.cx, |p, _| p.row_names().into_iter().map(|r| r.0).collect());
    assert!(names.contains(&"adds".to_owned()), "{names:?}");
}

#[gpui_kit::test]
fn the_form_picks_a_type_and_edits_the_before_launch_steps(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    rig.trust();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.edit(true, window, cx)));
    rig.cx.run_until_parked();
    let form = bar.read_with(&rig.cx, |b, _| b.form().unwrap().clone());
    click(&mut rig, "cfg-kind-compound");
    assert_eq!(form.read_with(&rig.cx, |f, _| f.kind().to_owned()), "compound");
    assert!(rig.cx.debug_bounds("cfg-parallel").is_some());
    click(&mut rig, "cfg-launch-command");
    rig.cx.update(|window, cx| {
        let f = form.read(cx);
        let (name, target) = (f.name.clone(), f.launch_target.clone());
        name.update(cx, |s, cx| s.set_value("Both".to_owned(), window, cx));
        target.update(cx, |s, cx| s.set_value("echo before".to_owned(), window, cx));
    });
    click(&mut rig, "cfg-step-add");
    let config = form.read_with(&rig.cx, |f, cx| {
        let errors = f.errors(cx);
        assert_eq!(
            errors.keys().copied().collect::<Vec<&str>>(),
            ["compound"],
            "a compound needs no command, only members"
        );
        assert_eq!(errors["compound"], "Add at least one configuration");
        f.config(cx)
    });
    assert!(rig.cx.debug_bounds("cfg-error-compound").is_some());
    assert!(rig.cx.debug_bounds("cfg-error-command").is_none(), "a compound has no command field");
    assert_eq!((config.kind.as_str(), config.extras.compound.clone()), ("compound", Vec::<String>::new()));
    assert_eq!(config.extras.before_launch.len(), 1);
    assert_eq!(config.extras.before_launch[0].kind, "command");
    click(&mut rig, "cfg-step-remove-0");
    assert!(form.read_with(&rig.cx, |f, _| f.before_launch().is_empty()));
}

#[gpui_kit::test]
fn the_form_edits_the_adapter_the_stop_command_and_the_console_options(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    rig.trust();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.edit(true, window, cx)));
    rig.cx.run_until_parked();
    let form = bar.read_with(&rig.cx, |b, _| b.form().unwrap().clone());
    assert!(rig.cx.debug_bounds("cfg-watch").is_none(), "Watch belongs to test configurations");
    rig.cx.update(|window, cx| {
        let f = form.read(cx);
        let (adapter, stop) = (f.adapter.clone(), f.stop_command.clone());
        adapter.update(cx, |s, cx| s.set_selected_value(&"codelldb".to_owned(), window, cx));
        stop.update(cx, |s, cx| s.set_value("docker stop app".to_owned(), window, cx));
    });
    for id in ["cfg-stdout", "cfg-open-tool", "cfg-is-test", "cfg-shared"] {
        click(&mut rig, id);
    }
    assert!(rig.cx.debug_bounds("cfg-watch").is_some());
    let config = form.read_with(&rig.cx, |f, cx| f.config(cx));
    assert_eq!(config.debug_adapter.as_deref(), Some("codelldb"));
    let x = &config.extras;
    assert_eq!(x.stop_command.as_deref(), Some("docker stop app"));
    assert!(x.show_on_stdout && !x.show_on_stderr && x.local && config.is_test);
    assert_eq!(x.open_tool_window, Some(false));
}

#[gpui_kit::test]
fn build_messages_are_listed_and_a_click_opens_the_file_at_the_place(cx: &mut TestAppContext) {
    use ide_build::compile::{BuildEvent, BuildMessage, BuildSystem};
    let mut rig = common::rig_with(cx, &[("src/lib.rs", b"a\nb\nc\n")]);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Build, cx)));
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.build().clone());
    let file = rig.project().join("src/lib.rs");
    let message = BuildMessage {
        severity: ide_core::Severity::Error,
        text: "mismatched types".into(),
        path: Some(file.into()),
        range: Some(ide_core::Range { start: ide_core::Pos::new(2, 0), end: ide_core::Pos::new(2, 1) }),
        code: None,
    };
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.apply(BuildEvent::Started { system: BuildSystem::Cargo, title: "cargo".into() }, cx);
            p.apply(BuildEvent::Message { message }, cx);
        })
    });
    rig.cx.run_until_parked();
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.messages().len()), 1);
    click(&mut rig, "build-row-1");
    let ws = rig.ws.clone();
    rig.until("the file", |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with("src/lib.rs")))
    });
}

#[gpui_kit::test]
fn a_finished_test_run_recolours_the_play_icons_of_open_files(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("src/math.rs", b"#[test]\nfn adds() {}\n\n#[test]\nfn fails() {}\n")]);
    rig.trust();
    let file = rig.project().join("src/math.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let executor = rig.cx.executor();
    rig.until("the targets", |cx| {
        executor.advance_clock(std::time::Duration::from_millis(100));
        cx.update(|window, _| window.refresh());
        view.read_with(cx, |v, _| v.decor.marks.nth(4, 0).is_some())
    });
    let look = |rig: &Rig, row| rig.cx.read(|cx| view.read(cx).decor.marks.run_look(row, cx).0);
    assert_eq!(look(&rig, 4), ide_gpui::icons::GUTTER_RUN);

    let script = "echo 'test math::adds ... ok'; echo 'test math::fails ... FAILED'; \
        echo 'test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s'; exit 101";
    let mut config = sh("cargo test", script);
    config.kind = "cargo".into();
    config.args.push("test".into());
    config.is_test = true;
    let run = run(&rig);
    start(&mut rig, config);
    wait_exit(&mut rig, &run, 0);
    rig.until("the icons", |cx| view.read_with(cx, |v, cx| v.decor.marks.run_look(4, cx).0.ends_with("runError.svg")));
    assert!(look(&rig, 1).ends_with("runSuccess.svg"));
    let drawn = |rig: &Rig, row: usize| {
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        rig.cx.read(|cx| {
            let found = state.read(cx).line_decorations_in(0..6, cx);
            found.iter().find(|d| d.row() == row).and_then(|d| d.gutter_icon().map(|(i, _)| i.to_string()))
        })
    };
    assert!(drawn(&rig, 4).is_some_and(|i| i.ends_with("runError.svg")), "{:?}", drawn(&rig, 4));
    assert!(drawn(&rig, 1).is_some_and(|i| i.ends_with("runSuccess.svg")));
}

#[gpui_kit::test]
fn the_form_shows_the_fields_of_its_type_and_says_what_is_missing(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    rig.trust();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.edit(true, window, cx)));
    rig.cx.run_until_parked();
    let form = bar.read_with(&rig.cx, |b, _| b.form().unwrap().clone());
    let errors = |rig: &Rig| form.read_with(&rig.cx, |f, cx| f.errors(cx).into_iter().collect::<Vec<_>>());
    assert_eq!(errors(&rig), [("name", "Name is required".to_owned()), ("path", "Script path is required".to_owned())]);
    assert!(rig.cx.debug_bounds("cfg-error-name").is_some() && rig.cx.debug_bounds("cfg-error-path").is_some());
    click(&mut rig, "cfg-kind-program");
    assert_eq!(
        errors(&rig),
        [("name", "Name is required".to_owned()), ("program", "Executable is required".to_owned())]
    );
    assert!(rig.cx.debug_bounds("cfg-error-program").is_some());
    click(&mut rig, "cfg-kind-cargo");
    assert_eq!(errors(&rig), [("name", "Name is required".to_owned())], "the Cargo form runs `cargo run` as it is");
    click(&mut rig, "cfg-kind-compound");
    assert!(rig.cx.debug_bounds("cfg-error-command").is_none());
    assert_eq!(
        errors(&rig),
        [("compound", "Add at least one configuration".to_owned()), ("name", "Name is required".to_owned())]
    );
    click(&mut rig, "cfg-kind-cargo");
    assert_eq!(form.read_with(&rig.cx, |f, _| f.kind().to_owned()), "cargo");
    rig.cx.update(|window, cx| {
        let name = form.read_with(cx, |f, _| f.name.clone());
        name.update(cx, |s, cx| s.set_value("Build".to_owned(), window, cx));
        form.update(cx, |f, cx| f.set_param("command", "build", window, cx));
    });
    assert!(errors(&rig).is_empty());
    assert_eq!(form.read_with(&rig.cx, |f, cx| f.config(cx).args), ["build"]);
}

#[gpui_kit::test]
fn up_and_down_the_stack_trace_open_the_printed_places_and_debug_is_in_the_toolbar(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(
        cx,
        &[
            ("src/a.rs", b"one\ntwo\nthree\n"),
            ("src/b.rs", b"x\ny\n"),
            ("t.sh", b"echo src/a.rs:3:1: first\necho src/b.rs:2:1: second\nsleep 300\n"),
        ],
    );
    rig.trust();
    let run = run(&rig);
    start(&mut rig, sh("trace", "sh t.sh"));
    show_run(&mut rig);
    wait_text(&mut rig, &run, 0, "second");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("run-debug").is_some());
    click(&mut rig, "run-trace-down");
    let ws = rig.ws.clone();
    let open = |rig: &mut Rig, name: &'static str| {
        rig.until(name, |cx| {
            ws.read_with(cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with(name)))
        })
    };
    open(&mut rig, "src/a.rs");
    click(&mut rig, "run-trace-down");
    assert_eq!(run.read_with(&rig.cx, |r, _| r.trace_position()), Some(1));
    open(&mut rig, "src/b.rs");
    click(&mut rig, "run-trace-down");
    assert_eq!(run.read_with(&rig.cx, |r, _| r.trace_position()), Some(1), "stays on the last place");
    click(&mut rig, "run-trace-up");
    open(&mut rig, "src/a.rs");
    assert_eq!(run.read_with(&rig.cx, |r, _| r.trace_position()), Some(0));
    click(&mut rig, "run-stop");
}

#[gpui_kit::test]
fn a_cargo_build_groups_its_error_by_file_and_a_click_jumps_to_it(cx: &mut TestAppContext) {
    if std::process::Command::new("cargo").arg("--version").output().is_err() {
        return;
    }
    let manifest = b"[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let mut rig = common::rig_with(
        cx,
        &[("Cargo.toml", manifest), ("src/main.rs", b"fn main() {\n    let x: u32 = \"a\";\n}\n")],
    );
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Build, cx)));
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.build().clone());
    click(&mut rig, "build-run");
    rig.until("the error", |cx| {
        panel.read_with(cx, |p, _| p.files().iter().any(|f| f.0.ends_with("src/main.rs") && f.1 >= 1))
    });
    rig.until("the build to end", |cx| panel.read_with(cx, |p, _| p.status().is_some_and(|s| s.contains("failed"))));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("build-row-0").is_some(), "the root row");
    assert!(rig.cx.debug_bounds("build-row-1").is_some(), "the file row");
    assert!(panel.read_with(&rig.cx, |p, _| p.outcome().is_some_and(|o| o.contains("error"))));
    click(&mut rig, "build-row-2");
    let ws = rig.ws.clone();
    rig.until("the file", |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with("src/main.rs"))
        })
    });
}

#[gpui_kit::test]
fn the_run_widget_shows_a_status_dot_on_the_icon_while_the_configuration_runs(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let config = sh("Napper", "sleep 30");
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(config.clone(), cx)));
    let r = run.clone();
    rig.until("the saved configuration", |cx| {
        r.read_with(cx, |r, _| r.selected_config().is_some_and(|c| c.name == "Napper"))
    });
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("run-status-dot").is_none());
    let saved = run.read_with(&rig.cx, |r, _| r.selected_config().cloned().unwrap());
    start(&mut rig, saved);
    rig.until("the dot", |cx| {
        cx.update(|window, _| window.refresh());
        cx.debug_bounds("run-status-dot").is_some()
    });
}

#[gpui_kit::test]
fn the_form_browses_for_a_folder_and_files_and_writes_them_project_relative(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.edit(true, window, cx)));
    rig.cx.run_until_parked();
    for button in ["cfg-browse-Cwd", "cfg-browse-EnvFiles", "cfg-browse-Stdin"] {
        assert!(rig.cx.debug_bounds(button).is_some(), "{button}");
    }
    let form = bar.read_with(&rig.cx, |b, _| b.form().unwrap().clone());
    let root = dunce::canonicalize(rig.project()).unwrap();
    rig.cx.update(|window, cx| {
        form.update(cx, |f, cx| {
            f.picked(ide_gpui::run::Browse::Cwd, &root.join("sub"), window, cx);
            f.picked(ide_gpui::run::Browse::EnvFiles, &root.join("a.env"), window, cx);
            f.picked(ide_gpui::run::Browse::EnvFiles, &root.join("b.env"), window, cx);
        });
        let f = form.read(cx);
        assert_eq!(f.cwd.read(cx).value().as_ref(), "sub");
        assert_eq!(f.config(cx).extras.env_files, ["a.env", "b.env"]);
    });
}

fn saved(rig: &mut Rig, config: RunConfig) {
    let run = run(rig);
    let id = config.id.clone();
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(config, cx)));
    rig.until("the saved configuration", |cx| {
        run.read_with(cx, |r, _| r.selected_config().is_some_and(|c| c.id == id))
    });
}

fn open_form(rig: &mut Rig, blank: bool) -> Entity<ide_gpui::run::ConfigForm> {
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.edit(blank, window, cx)));
    rig.cx.run_until_parked();
    bar.read_with(&rig.cx, |b, _| b.form().unwrap().clone())
}

#[gpui_kit::test]
fn a_type_form_writes_its_command_line_and_keeps_the_params_it_does_not_show(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let mut config = sh("web", "");
    config.kind = "npm".into();
    config.command = "npm".into();
    config.args = ["run", "dev"].map(String::from).into();
    config.extras.params = [("packageManager", "npm"), ("command", "run"), ("script", "dev"), ("jre", "/opt/jdk")]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into();
    saved(&mut rig, config);
    let form = open_form(&mut rig, false);
    assert!(rig.cx.debug_bounds("cfg-p-script").is_none(), "text fields are inputs, the chips are selects");
    assert!(
        rig.cx.debug_bounds("cfg-p-command-run").is_some()
            && rig.cx.debug_bounds("cfg-p-packageManager-pnpm").is_some()
    );
    click(&mut rig, "cfg-p-packageManager-pnpm");
    rig.cx.update(|window, cx| form.update(cx, |f, cx| f.set_param("script", "build", window, cx)));
    let config = form.read_with(&rig.cx, |f, cx| f.config(cx));
    assert_eq!((config.command.as_str(), config.args.clone()), ("pnpm", vec!["run".to_owned(), "build".into()]));
    assert_eq!(config.extras.params.get("jre").map(String::as_str), Some("/opt/jdk"), "{:?}", config.extras.params);
    click(&mut rig, "cfg-p-command-test");
    assert!(form.read_with(&rig.cx, |f, cx| f.config(cx).args == ["test"]));
    assert!(form.read_with(&rig.cx, |f, cx| f.errors(cx).is_empty()), "the script is hidden for `test`");
}

#[gpui_kit::test]
fn a_command_the_type_cannot_show_stays_a_command(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let mut config = sh("odd", "");
    config.kind = "npm".into();
    config.command = "make".into();
    config.args = vec!["all".into()];
    saved(&mut rig, config);
    let form = open_form(&mut rig, false);
    assert!(!form.read_with(&rig.cx, |f, _| f.is_typed()));
    let config = form.read_with(&rig.cx, |f, cx| f.config(cx));
    assert_eq!((config.command.as_str(), config.args.clone()), ("make", vec!["all".to_owned()]));
}

#[gpui_kit::test]
fn the_debug_adapter_is_a_select_and_an_unknown_one_is_kept(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let mut config = sh("dbg", "true");
    config.debug_adapter = Some("my-adapter".into());
    saved(&mut rig, config);
    let form = open_form(&mut rig, false);
    assert!(rig.cx.debug_bounds("cfg-adapter").is_some());
    assert_eq!(form.read_with(&rig.cx, |f, cx| f.config(cx).debug_adapter), Some("my-adapter".to_owned()));
    rig.cx.update(|window, cx| {
        let adapter = form.read(cx).adapter.clone();
        adapter.update(cx, |s, cx| s.set_selected_value(&"debugpy".to_owned(), window, cx));
    });
    assert_eq!(form.read_with(&rig.cx, |f, cx| f.config(cx).debug_adapter), Some("debugpy".to_owned()));
}

#[gpui_kit::test]
fn the_environment_dialog_edits_the_variables_and_hands_them_to_the_form(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let mut config = sh("env", "true");
    config.env = [("A".to_owned(), "1".to_owned())].into();
    saved(&mut rig, config);
    let form = open_form(&mut rig, false);
    click(&mut rig, "cfg-env-dialog");
    let editor = form.read_with(&rig.cx, |f, _| f.env_editor.clone().expect("the dialog opened"));
    assert_eq!(editor.read_with(&rig.cx, |e, _| e.row_count()), 1);
    click(&mut rig, "env-add");
    assert_eq!(editor.read_with(&rig.cx, |e, _| e.row_count()), 2);
    assert!(editor.read_with(&rig.cx, |e, cx| e.env(cx).is_ok()), "a blank row is ignored");
    rig.cx.update(|window, cx| editor.update(cx, |e, cx| e.paste_text("A=2\nB=x y", window, cx)));
    let env = editor.read_with(&rig.cx, |e, cx| e.env(cx).unwrap());
    assert_eq!(env.get("A").map(String::as_str), Some("2"));
    assert_eq!(env.get("B").map(String::as_str), Some("x y"));
    rig.until("the system variables", |cx| editor.read_with(cx, |e, _| e.system().is_some_and(|s| !s.is_empty())));
    rig.cx.update(|window, cx| {
        form.update(cx, |f, cx| f.apply_env(&env, false, window, cx));
        let config = form.read(cx).config(cx);
        assert_eq!(config.env, env);
        assert!(!config.extras.include_system_env);
    });
}

#[gpui_kit::test]
fn a_template_fills_a_new_configuration_of_its_type(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.edit_templates(window, cx)));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("cfg-error-name").is_none(), "a template has no name");
    let form = bar.read_with(&rig.cx, |b, _| b.form().unwrap().clone());
    click(&mut rig, "cfg-kind-npm");
    let runner = run(&rig);
    rig.cx.update(|window, cx| {
        form.update(cx, |f, cx| {
            f.set_param("packageManager", "yarn", window, cx);
            f.env.update(cx, |s, cx| s.set_value("MODE=dev".to_owned(), window, cx));
        });
        let config = form.read(cx).config(cx);
        runner.update(cx, |r, cx| r.save_template(config, cx));
    });
    assert_eq!(run(&rig).read_with(&rig.cx, |r, _| r.templates().len()), 1);
    let fresh = open_form(&mut rig, true);
    click(&mut rig, "cfg-kind-npm");
    assert_eq!(fresh.read_with(&rig.cx, |f, cx| f.param("packageManager", cx)), "yarn");
    assert_eq!(fresh.read_with(&rig.cx, |f, cx| f.config(cx).env.get("MODE").cloned()), Some("dev".to_owned()));
}

fn run_toml(rig: &Rig) -> String {
    std::fs::read_to_string(rig.project().join(".openidea/run.toml")).unwrap_or_default()
}

fn rename_and_save(rig: &mut Rig, form: &Entity<ide_gpui::run::ConfigForm>, name: &str) {
    let run = run(rig);
    rig.cx.update(|window, cx| {
        let field = form.read(cx).name.clone();
        field.update(cx, |s, cx| s.set_value(name.to_owned(), window, cx));
        let config = form.read(cx).config(cx);
        run.update(cx, |r, cx| r.save(config, cx));
    });
    rig.until("the renamed configuration", |cx| {
        run.read_with(cx, |r, _| r.selected_config().is_some_and(|c| c.name == name))
    });
}

#[gpui_kit::test]
fn a_configuration_saved_while_the_list_reloads_stays_selected(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    // A detected configuration, which an answer without the saved one selects instead.
    std::fs::write(rig.project().join("package.json"), r#"{"scripts": {"dev": "true"}}"#).unwrap();
    let run = run(&rig);
    let r = run.clone();
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.reload(cx)));
    rig.until("the detected configuration", |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| c.detected)));
    for n in 0..20 {
        let mut config = sh(&format!("Script {n}"), "true");
        config.id = format!("script-{n}");
        let id = config.id.clone();
        rig.cx.update(|_, cx| {
            run.update(cx, |r, cx| {
                r.reload(cx);
                r.save(config, cx);
            })
        });
        let r = run.clone();
        rig.until("the saved configuration in the list", |cx| {
            r.read_with(cx, |r, _| r.configs().iter().any(|c| c.id == id))
        });
        let selected = run.read_with(&rig.cx, |r, _| r.selected_config().map(|c| c.id.clone()));
        assert_eq!(selected.as_deref(), Some(id.as_str()));
    }
}

#[gpui_kit::test]
fn saving_a_renamed_configuration_keeps_its_newlines_and_tabs(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let mut config = sh("Script", "");
    config.command = "cd app\n\tmake".into();
    config.args = vec![];
    config.env = [("KEY".to_owned(), "line1\nline2".to_owned())].into();
    config.extras.params =
        [("mode", "text"), ("script", "cd app\n\tmake")].map(|(k, v)| (k.to_owned(), v.to_owned())).into();
    saved(&mut rig, config);
    let before = run_toml(&rig);
    let form = open_form(&mut rig, false);
    rename_and_save(&mut rig, &form, "Script 2");
    assert_eq!(run_toml(&rig), before.replace("name = \"Script\"", "name = \"Script 2\""));
}

#[gpui_kit::test]
fn another_project_never_shows_or_saves_the_configurations_of_the_first(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let first = rig.project();
    let other = rig.dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let ws = rig.ws.clone();
    let open = |rig: &mut Rig, path: &std::path::Path| {
        let path = path.to_path_buf();
        let root = path.clone();
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_project(path, None, window, cx)));
        let ws = ws.clone();
        rig.until("the project", move |cx| {
            ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with(root.file_name().unwrap())))
        });
    };
    open(&mut rig, &other);
    rig.trust();
    saved(&mut rig, sh("Beta", "true"));
    for dir in 0..200 {
        let dir = other.join(format!("slow{dir}"));
        std::fs::create_dir_all(&dir).unwrap();
        (0..100).for_each(|file| std::fs::write(dir.join(format!("f{file}.txt")), "").unwrap());
    }
    open(&mut rig, &first);
    saved(&mut rig, sh("Alpha", "true"));
    let alpha = run_toml(&rig);
    let run = run(&rig);
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_project(other.clone(), None, window, cx)));
    let (r, w) = (run.clone(), ws.clone());
    rig.until("the configurations of the other project", |cx| {
        if !w.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("other"))) {
            return false;
        }
        let names: Vec<String> = r.read_with(cx, |r, _| r.configs().iter().map(|c| c.name.clone()).collect());
        assert!(!names.contains(&"Alpha".to_owned()), "{names:?}");
        names.contains(&"Beta".to_owned())
    });
    assert_eq!(run_toml(&rig), alpha);
}

/// Opens a file: only a project with open tabs keeps a session.
fn open_tab(rig: &mut Rig, name: &str) {
    let (file, ws) = (rig.project().join(name), rig.ws.clone());
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
}

/// Saves the session of the project and reads the selected run configuration back from its file.
fn session_run(ws: &Entity<ide_gpui::workspace::Workspace>, cx: &mut gpui_kit::App) -> Option<String> {
    ws.update(cx, |w, cx| {
        w.save_session(cx);
        let session = ide_gpui::session::load(&w.backend().dirs.data, &w.project().unwrap().root);
        session.expect("a session with the open tab").tools?.run_config
    })
}

fn remembered(rig: &mut Rig) -> Option<String> {
    let ws = rig.ws.clone();
    rig.cx.update(|_, cx| session_run(&ws, cx))
}

fn switch_project(rig: &mut Rig, root: &std::path::Path) {
    let (path, ws) = (root.to_path_buf(), rig.ws.clone());
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_project(path, None, window, cx)));
    let name = root.file_name().unwrap();
    rig.until("the project", |cx| ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with(name))));
}

/// A start that cannot read `run.toml` selects nothing; the session keeps the selection until the file is repaired.
#[gpui_kit::test]
fn a_failed_detection_keeps_the_selection_of_the_session(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"hello\n")]);
    rig.trust();
    saved(&mut rig, sh("Alpha", "true"));
    saved(&mut rig, sh("Beta", "true"));
    open_tab(&mut rig, "a.txt");
    let (first, other) = (rig.project(), rig.dir.path().join("other"));
    std::fs::create_dir_all(&other).unwrap();
    switch_project(&mut rig, &other);
    rig.trust();
    let (file, toml) = (first.join(".openidea/run.toml"), run_toml(&rig));
    std::fs::write(&file, "[[configurations]\n").unwrap();
    switch_project(&mut rig, &first);
    let (run, ws) = (run(&rig), rig.ws.clone());
    rig.until("the failed detection", |cx| {
        run.read_with(cx, |r, _| r.lists_trusted() && r.loaded() && r.message().is_some())
    });
    rig.until("the restored tab", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some() && !w.editors().read(cx).restoring())
    });
    assert_eq!(remembered(&mut rig).as_deref(), Some("test:Beta"));

    std::fs::write(&file, toml).unwrap();
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.reload(cx)));
    rig.until("the repaired list", |cx| run.read_with(cx, |r, _| r.selected_config().is_some()));
    assert_eq!(remembered(&mut rig).as_deref(), Some("test:Beta"));
}

/// Restricted mode selects nothing. The window knows of the new trust before the run bar asks for the list again, and
/// a session saved in between must not take the empty selection for a deleted one.
#[gpui_kit::test]
fn a_project_trusted_again_gets_its_selection_back(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"hello\n")]);
    rig.trust();
    saved(&mut rig, sh("Alpha", "true"));
    saved(&mut rig, sh("Beta", "true"));
    open_tab(&mut rig, "a.txt");
    assert_eq!(remembered(&mut rig).as_deref(), Some("test:Beta"));
    let (run, ws) = (run(&rig), rig.ws.clone());
    rig.cx.update(|_, cx| {
        ws.update(cx, |w, cx| {
            let root = w.project().unwrap().root.clone();
            w.decide_trust(root, ide_gpui::trust::Decision::Restricted, cx)
        })
    });
    rig.until("restricted mode", |cx| run.read_with(cx, |r, _| r.loaded() && !r.lists_trusted()));
    // Every change of the workspace saves the session, the one that brings the trust first.
    rig.cx.update(|_, cx| {
        cx.observe(&ws, |ws, cx| assert_eq!(session_run(&ws, cx).as_deref(), Some("test:Beta"))).detach()
    });
    rig.trust();
    rig.until("the list", |cx| run.read_with(cx, |r, _| r.selected_config().is_some()));
    assert_eq!(remembered(&mut rig).as_deref(), Some("test:Beta"));
}

/// The session follows a configuration saved a moment ago, goes back when it could not be saved, and forgets a deleted
/// one.
#[gpui_kit::test]
fn the_session_follows_saved_failed_and_deleted_configurations(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"hello\n")]);
    rig.trust();
    saved(&mut rig, sh("Alpha", "true"));
    open_tab(&mut rig, "a.txt");
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(sh("Beta", "true"), cx)));
    assert!(run.read_with(&rig.cx, |r, _| r.selected_config().is_none()), "the list does not hold it yet");
    assert_eq!(remembered(&mut rig).as_deref(), Some("test:Beta"));
    rig.until("the saved configuration", |cx| run.read_with(cx, |r, _| r.selected_config().is_some()));

    // A folder in the place of a file that every save reads.
    let blocked = rig.project().join(".openidea/run.local.toml");
    std::fs::create_dir(&blocked).unwrap();
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(sh("Gamma", "true"), cx)));
    rig.until("the failed save", |cx| run.read_with(cx, |r, _| r.selected_id() == Some("test:Beta")));
    assert_eq!(remembered(&mut rig).as_deref(), Some("test:Beta"));
    std::fs::remove_dir(&blocked).unwrap();

    for (id, left) in [("test:Beta", Some("test:Alpha")), ("test:Alpha", None)] {
        rig.cx.update(|_, cx| run.update(cx, |r, cx| r.delete(id, cx)));
        rig.until("the deletion", |cx| run.read_with(cx, |r, _| r.configs().iter().all(|c| c.id != id)));
        assert_eq!(remembered(&mut rig).as_deref(), left);
    }
}

/// An import selects its configuration before the list holds it, also when a reload asked earlier answers late.
#[gpui_kit::test]
fn an_import_is_never_erased_from_the_session_by_a_late_reload(cx: &mut TestAppContext) {
    let xml = br#"<component name="ProjectRunConfigurationManager">
        <configuration name="Serve" type="PythonConfigurationType" factoryName="Python">
            <option name="SCRIPT_NAME" value="$PROJECT_DIR$/serve.py"/>
        </configuration>
    </component>"#;
    let mut rig = common::rig_with(cx, &[("a.txt", b"hello\n"), (".run/Serve.run.xml", xml)]);
    rig.trust();
    saved(&mut rig, sh("Alpha", "true"));
    open_tab(&mut rig, "a.txt");
    let (run, ws) = (run(&rig), rig.ws.clone());
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::menus::ImportIdeaRuns), cx));
    rig.until("the import preview", |cx| {
        overlay.read_with(cx, |o, _| o.title() == Some("Import JetBrains Run Configurations"))
    });
    rig.cx.update(|window, cx| {
        cx.observe(&run, move |_, cx| assert!(session_run(&ws, cx).is_some(), "the selection was erased")).detach();
        run.update(cx, |r, cx| r.reload(cx));
        overlay.update(cx, |o, cx| o.choose("Import", window, cx));
    });
    rig.until("the imported configuration", |cx| {
        run.read_with(cx, |r, _| r.selected_config().is_some_and(|c| c.name.starts_with("Serve")))
    });
    let imported = run.read_with(&rig.cx, |r, _| r.selected_id().map(str::to_owned));
    assert_eq!(remembered(&mut rig), imported);
}

fn java(kind: &str, args: &[&str], params: &[(&str, &str)]) -> RunConfig {
    let mut config = sh("Jvm", "");
    config.kind = kind.into();
    config.command = "/jdk17/bin/java".into();
    config.args = args.iter().map(|a| (*a).to_owned()).collect();
    config.extras.params = params.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    config
}

#[gpui_kit::test]
fn a_jvm_configuration_keeps_its_jre_when_saved(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let args = ["-cp", "${classpath}", "a.B"];
    let mut app = java("application", &args, &[("mainClass", "a.B"), ("classpath", "${classpath}"), ("jre", "/jdk17")]);
    // What the form writes for a JRE home: `bin/java.exe` on Windows.
    app.command = format!("/jdk17/bin/java{}", std::env::consts::EXE_SUFFIX);
    saved(&mut rig, app);
    let before = run_toml(&rig);
    let form = open_form(&mut rig, false);
    rename_and_save(&mut rig, &form, "Jvm 2");
    assert_eq!(run_toml(&rig), before.replace("name = \"Jvm\"", "name = \"Jvm 2\""));
    let mut jar = java("jar-application", &["-jar", "x.jar"], &[("jarPath", "x.jar"), ("jre", "/jdk17/bin/java")]);
    jar.id = "test:jar".into();
    jar.name = "Jar".into();
    saved(&mut rig, jar);
    let before = run_toml(&rig);
    let form = open_form(&mut rig, false);
    rename_and_save(&mut rig, &form, "Jar 2");
    assert_eq!(run_toml(&rig), before.replace("name = \"Jar\"", "name = \"Jar 2\""));
}

#[gpui_kit::test]
fn a_new_main_class_forgets_the_module_unless_one_is_chosen(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let args = ["-cp", "${classpath}", "a.B"];
    let mut config = java("application", &args, &[("mainClass", "a.B"), ("classpath", "${classpath}")]);
    config.extras.module = Some("svc".into());
    saved(&mut rig, config);
    let form = open_form(&mut rig, false);
    rig.cx.update(|window, cx| form.update(cx, |f, cx| f.set_param("mainClass", "c.D", window, cx)));
    assert_eq!(form.read_with(&rig.cx, |f, cx| f.config(cx).extras.module), None);
    rig.cx.update(|window, cx| form.update(cx, |f, cx| f.set_param("module", "app", window, cx)));
    assert_eq!(form.read_with(&rig.cx, |f, cx| f.config(cx).extras.module).as_deref(), Some("app"));
    rig.cx.update(|window, cx| form.update(cx, |f, cx| f.set_param("module", ".", window, cx)));
    assert_eq!(form.read_with(&rig.cx, |f, cx| f.config(cx).extras.module).as_deref(), Some(""));
}

#[gpui_kit::test]
fn a_compound_keeps_member_ids_with_spaces_and_chips_toggle_members(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let mut member = sh("Member", "true");
    member.id = "user:a b".into();
    saved(&mut rig, member);
    let mut compound = sh("All", "");
    compound.kind = "compound".into();
    compound.command = String::new();
    compound.args = vec![];
    compound.extras.compound = vec!["user:a b".into()];
    saved(&mut rig, compound);
    let before = run_toml(&rig);
    let form = open_form(&mut rig, false);
    assert!(form.read_with(&rig.cx, |f, cx| f.errors(cx).is_empty()));
    rename_and_save(&mut rig, &form, "All 2");
    assert_eq!(run_toml(&rig), before.replace("name = \"All\"", "name = \"All 2\""));
    let form = open_form(&mut rig, false);
    click(&mut rig, "cfg-member-0");
    assert!(form.read_with(&rig.cx, |f, cx| f.config(cx).extras.compound.is_empty()));
    click(&mut rig, "cfg-member-0");
    assert_eq!(form.read_with(&rig.cx, |f, cx| f.config(cx).extras.compound), ["user:a b"]);
}

#[gpui_kit::test]
fn closing_a_tab_left_of_the_active_one_keeps_the_active_run(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    for name in ["one", "two", "three"] {
        start(&mut rig, sh(name, "true"));
    }
    show_run(&mut rig);
    click(&mut rig, "run-tab-1");
    assert_eq!(run.read_with(&rig.cx, |r, _| r.active_tab()), 1);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.close_tab(0, cx)));
    assert_eq!(run.read_with(&rig.cx, |r, _| r.active_tab()), 0);
    assert_eq!(run.read_with(&rig.cx, |r, _| r.tab_name(0).map(str::to_owned)).as_deref(), Some("two"));
}

fn wait_notice(rig: &mut Rig, needle: &str) {
    let ws = rig.ws.clone();
    rig.until(needle, |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).notice().is_some_and(|n| n.1.contains(needle)))
    });
}

fn tabs(rig: &Rig) -> usize {
    run(rig).read_with(&rig.cx, |r, _| r.tab_count())
}

#[gpui_kit::test]
fn a_run_saves_the_open_editors_first(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"hello\n")]);
    rig.trust();
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let state = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("X".to_owned(), window, cx)));
    rig.cx.run_until_parked();
    let run = run(&rig);
    start(&mut rig, sh("cat", "cat a.txt"));
    wait_text(&mut rig, &run, 0, "Xhello");
}

#[gpui_kit::test]
fn a_second_run_asks_before_it_stops_the_first_unless_parallel_runs_are_allowed(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    start(&mut rig, sh("srv", "sleep 30"));
    let first = run.read_with(&rig.cx, |r, _| r.run_id(0));
    rig.until("the first run", |cx| run.read_with(cx, |r, _| r.run_id(0).is_some()));
    let first = first.or_else(|| run.read_with(&rig.cx, |r, _| r.run_id(0)));
    start(&mut rig, sh("srv", "sleep 30"));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the question", |cx| overlay.read_with(cx, |o, _| o.title().is_some_and(|t| t.contains("srv"))));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Stop and Rerun", window, cx)));
    let r = run.clone();
    rig.until("the second run", |cx| r.read_with(cx, |r, _| r.run_id(0).is_some_and(|id| Some(id) != first)));
    assert_eq!(tabs(&rig), 1);
    let mut parallel = sh("par", "sleep 30");
    parallel.allow_parallel = true;
    start(&mut rig, parallel.clone());
    start(&mut rig, parallel);
    assert_eq!(tabs(&rig), 3);
}

#[gpui_kit::test]
fn a_compound_starts_its_members(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    saved(&mut rig, sh("one", "true"));
    saved(&mut rig, sh("two", "true"));
    let mut all = sh("all", "");
    all.kind = "compound".into();
    all.command = String::new();
    all.args = vec![];
    all.extras.compound = vec!["test:one".into(), "test:two".into()];
    saved(&mut rig, all.clone());
    start(&mut rig, all);
    assert_eq!(tabs(&rig), 2);
}

#[gpui_kit::test]
fn before_launch_steps_run_in_order_in_their_own_tabs_and_a_failing_one_stops_the_run(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let step = |kind: &str, target: &str| ide_run::BeforeLaunchTask {
        kind: kind.into(),
        target: target.into(),
        project_dir: None,
    };
    let mut bad = sh("bad", "true");
    bad.extras.before_launch = vec![step("command", "exit 3")];
    start(&mut rig, bad);
    wait_notice(&mut rig, "'bad' was not started. Before launch: Run 'exit 3': 'exit 3' failed");
    assert_eq!(tabs(&rig), 1, "the step has a tab, the configuration was not started");
    let mut good = sh("good", "cat first.marker >/dev/null && touch ran.marker");
    // A command step runs in cmd on Windows, which has no `touch`.
    let touch = if cfg!(windows) { "type nul > first.marker" } else { "touch first.marker" };
    good.extras.before_launch = vec![step("command", touch), step("run", "test:second")];
    saved(&mut rig, sh("second", "test -f first.marker && touch second.marker"));
    saved(&mut rig, good.clone());
    start(&mut rig, good);
    let r = run(&rig);
    rig.until("the run", |cx| r.read_with(cx, |r, _| r.tab_count() == 4));
    for name in ["first.marker", "second.marker"] {
        assert!(rig.project().join(name).exists(), "{name}");
    }
    let mut again = sh("again", "true");
    again.extras.before_launch = vec![step("run", "test:again")];
    saved(&mut rig, again.clone());
    start(&mut rig, again);
    wait_notice(&mut rig, "run in a cycle");
}

#[cfg(unix)] // runs the sh `mvnw`
#[gpui_kit::test]
fn a_maven_step_runs_the_wrapper_of_its_project_and_the_build_step_waits_for_the_build(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let wrapper = rig.project().join("mvnw");
    std::fs::write(&wrapper, "#!/bin/sh\necho \"$@\" > mvn.out\n").unwrap();
    ide_core::script::make_executable(&wrapper);
    let mut main = sh("main", "true");
    main.extras.before_launch =
        vec![ide_run::BeforeLaunchTask { kind: "maven".into(), target: "-q verify".into(), project_dir: None }];
    start(&mut rig, main);
    let r = run(&rig);
    rig.until("both tabs", |cx| r.read_with(cx, |r, _| r.tab_count() == 2));
    assert_eq!(std::fs::read_to_string(rig.project().join("mvn.out")).unwrap().trim(), "-q verify");
    let mut built = sh("built", "true");
    built.extras.before_launch =
        vec![ide_run::BeforeLaunchTask { kind: "build".into(), target: String::new(), project_dir: None }];
    start(&mut rig, built);
    wait_notice(&mut rig, "Before launch: Build Project");
}

#[gpui_kit::test]
fn a_module_classpath_of_an_unknown_module_is_refused_with_a_message(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    start(&mut rig, java("application", &["-cp", "${classpath}", "a.B"], &[]));
    wait_notice(&mut rig, "Cannot determine the module for main class 'a.B'");
    assert_eq!(tabs(&rig), 0);
}

#[gpui_kit::test]
fn cmd_f9_in_the_editor_builds_the_project(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"hello\n")]);
    rig.trust();
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-f9");
    let build = rig.ws.read_with(&rig.cx, |w, _| w.build().clone());
    rig.until("the build", |cx| build.read_with(cx, |b, _| b.status().is_some()));
}

#[gpui_kit::test]
fn the_dialog_lists_the_configurations_and_adds_copies_and_removes(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    saved(&mut rig, sh("One", "true"));
    saved(&mut rig, sh("Two", "true"));
    let form = open_form(&mut rig, false);
    for button in ["cfg-list-0", "cfg-list-1", "cfg-add", "cfg-copy", "cfg-remove"] {
        assert!(rig.cx.debug_bounds(button).is_some(), "{button}");
    }
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    let name = |rig: &Rig| {
        bar.read_with(&rig.cx, |b, _| b.form().unwrap().clone())
            .read_with(&rig.cx, |f, cx| f.name.read(cx).value().to_string())
    };
    let _ = form;
    click(&mut rig, "cfg-list-0");
    let first = name(&rig);
    click(&mut rig, "cfg-list-1");
    assert_ne!(name(&rig), first);
    click(&mut rig, "cfg-copy");
    assert!(name(&rig).ends_with(" copy"));
    click(&mut rig, "cfg-add");
    assert_eq!(name(&rig), "");
    click(&mut rig, "cfg-list-0");
    click(&mut rig, "cfg-remove");
    let run = run(&rig);
    rig.until("one left", |cx| run.read_with(cx, |r, _| r.configs().len() == 1));
    assert!(rig.cx.debug_bounds("cfg-sysenv").is_some());
}

#[gpui_kit::test]
fn the_confirm_rerun_setting_off_restarts_without_a_question(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "run.confirmRerun".into(),
        "false".into(),
    )
    .unwrap();
    let run = run(&rig);
    start(&mut rig, sh("srv", "sleep 30"));
    rig.until("the first run", |cx| run.read_with(cx, |r, _| r.run_id(0).is_some()));
    let first = run.read_with(&rig.cx, |r, _| r.run_id(0));
    start(&mut rig, sh("srv", "sleep 30"));
    let r = run.clone();
    rig.until("the second run", |cx| r.read_with(cx, |r, _| r.run_id(0).is_some_and(|id| Some(id) != first)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert!(overlay.read_with(&rig.cx, |o, _| o.title().is_none()), "no question");
}

#[gpui_kit::test]
fn the_run_widget_offers_rerun_while_active_kill_while_stopping_and_resume_while_paused(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let config = sh("Stubborn", "trap '' INT TERM; echo deaf; while :; do sleep 1; done");
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(config.clone(), cx)));
    let r = run.clone();
    rig.until("the saved configuration", |cx| {
        r.read_with(cx, |r, _| r.selected_config().is_some_and(|c| c.name == "Stubborn"))
    });
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("run-start").is_some());
    let saved = run.read_with(&rig.cx, |r, _| r.selected_config().cloned().unwrap());
    let id = saved.id.clone();
    start(&mut rig, saved);
    rig.until("Rerun instead of Run", |cx| {
        cx.update(|window, _| window.refresh());
        cx.debug_bounds("run-rerun").is_some() && cx.debug_bounds("run-start").is_none()
    });
    assert!(rig.cx.debug_bounds("run-resume").is_none());
    // Before its trap the script would end at the first stop.
    let r = run.clone();
    rig.until("the script to ignore signals", |cx| {
        r.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().lines().any(|l| l.trim_end() == "deaf")))
    });
    click(&mut rig, "run-stop-bar");
    assert!(run.read_with(&rig.cx, |r, _| r.is_stopping(&id)), "the first stop waits for the shutdown");
    click(&mut rig, "run-stop-bar");
    wait_exit(&mut rig, &run, 0);

    let debugger = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| debugger.update(cx, |d, cx| d.stand_at("/x.rs".into(), 1, cx)));
    rig.until("Resume", |cx| {
        cx.update(|window, _| window.refresh());
        cx.debug_bounds("run-resume").is_some()
    });
}

#[gpui_kit::test]
fn stop_ends_a_run_of_another_configuration_than_the_selected_one(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(sh("Picked", "true"), cx)));
    let r = run.clone();
    rig.until("the saved configuration", |cx| {
        r.read_with(cx, |r, _| r.selected_config().is_some_and(|c| c.name == "Picked"))
    });
    start(&mut rig, sh("CMake Install", "exec sleep 300"));
    rig.until("the install", |cx| run.read_with(cx, |r, _| r.run_id(0).is_some()));
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.run_state(cx).2), "Stop is enabled");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::menus::StopSelected), cx));
    wait_exit(&mut rig, &run, 0);
}

#[gpui_kit::test]
fn the_stop_button_cancels_a_running_build(cx: &mut TestAppContext) {
    let manifest = b"[package]\nname = \"slow\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n";
    let slow = b"fn main() { std::thread::sleep(std::time::Duration::from_secs(60)); }\n";
    let mut rig =
        common::rig_with(cx, &[("Cargo.toml", manifest), ("build.rs", slow), ("src/main.rs", b"fn main() {}\n")]);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Build, cx)));
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.build().clone());
    click(&mut rig, "build-run");
    rig.until("the build to start", |cx| panel.read_with(cx, |p, _| p.title().is_some()));
    click(&mut rig, "build-stop");
    rig.until("the build to end", |cx| panel.read_with(cx, |p, _| !p.is_running()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.outcome()).as_deref(), Some("cancelled"));
}

#[gpui_kit::test]
fn a_watched_run_reports_the_debug_port_its_output_announces(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let (tx, mut ports) = futures::channel::mpsc::unbounded();
    let config = sh("jdwp", "printf 'Listening for tran'; printf 'sport dt_socket at address: 41233\\n'");
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start_watched(config, tx, None, cx)));
    wait_exit(&mut rig, &run, 0);
    assert_eq!(ports.try_recv().unwrap(), 41233);
}

#[gpui_kit::test]
fn a_run_that_only_passes_says_that_passed_tests_are_hidden_until_show_passed(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[]);
    rig.trust();
    let run = run(&rig);
    let script = "echo '     Running unittests src/lib.rs (target/debug/deps/app-1)'; echo 'test math::adds ... ok'; \
        echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s'";
    let mut config = sh("cargo test", script);
    config.kind = "cargo".into();
    config.args.push("test".into());
    config.is_test = true;
    start(&mut rig, config);
    show_run(&mut rig);
    wait_exit(&mut rig, &run, 0);
    let panel = run.read_with(&rig.cx, |r, _| r.tests(0).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the passing test", |cx| p.read_with(cx, |p, _| p.counts().passed == 1));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("tests-empty").is_some(), "the empty tree says why");
    let before = rig.cx.debug_bounds("tests-show-passed");
    click(&mut rig, "tests-show-passed");
    let after = rig.cx.debug_bounds("tests-show-passed");
    let said = rig
        .ws
        .read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect::<Vec<_>>());
    assert!(
        rig.cx.debug_bounds("tests-empty").is_none(),
        "the button was at {before:?}, is at {after:?}; the IDE said {said:?}"
    );
    assert!(rig.cx.debug_bounds("test-row-adds").is_some());
}

#[gpui_kit::test]
fn cmd_f_on_a_reused_find_bar_focuses_it_instead_of_typing_into_the_program(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let run = run(&rig);
    start(&mut rig, sh("cat", "cat"));
    show_run(&mut rig);
    click(&mut rig, "run-find");
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(!run.read_with(&rig.cx, |r, _| r.find_open()));
    let view = run.read_with(&rig.cx, |r, _| r.view(0).unwrap().clone());
    rig.cx.update(|window, cx| window.focus(&gpui_kit::Focusable::focus_handle(&view, cx), cx));
    rig.cx.simulate_keystrokes("cmd-f");
    rig.cx.run_until_parked();
    rig.cx.simulate_input("zzq");
    rig.cx.run_until_parked();
    assert_eq!(run.read_with(&rig.cx, |r, cx| r.find_query(cx)).as_deref(), Some("zzq"));
    assert!(!text(&rig, &run, 0).contains("zzq"), "nothing reached the program");
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
}

#[gpui_kit::test]
fn text_sent_to_a_program_arrives_in_the_order_it_was_sent(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    rig.trust();
    let run = run(&rig);
    start(&mut rig, sh("lines", "echo ready; while read l; do echo \"got $l\"; done"));
    let r = run.clone();
    rig.until("the program", |cx| r.read_with(cx, |r, cx| r.ready_tab("test:lines", cx).is_some()));
    for n in 0..200 {
        rig.cx.update(|_, cx| run.update(cx, |r, cx| r.send_input(0, format!("{n}\n"), cx)));
    }
    wait_text(&mut rig, &run, 0, "got 199");
    let got: Vec<u32> =
        text(&rig, &run, 0).lines().filter_map(|l| l.strip_prefix("got ")?.trim().parse().ok()).collect();
    assert_eq!(got, (0..200).collect::<Vec<_>>());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
}

fn confirm_rerun_off(rig: &Rig) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "run.confirmRerun".into(),
        "false".into(),
    )
    .unwrap();
}

#[gpui_kit::test]
fn rerun_before_the_first_process_started_stops_it_and_restarts_in_the_same_tab(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    confirm_rerun_off(&rig);
    let run = run(&rig);
    let log = rig.project().join("starts.log");
    let config = sh("srv", &format!("echo $$ >> '{}'; exec sleep 300", log.display()));
    saved(&mut rig, config.clone());
    // Rerun while the host has not given the first process its id yet.
    rig.cx.update(|_, cx| {
        run.update(cx, |r, cx| {
            r.start(config, cx);
            assert!(r.is_starting("test:srv"));
            r.rerun_selected(cx)
        })
    });
    let asked = std::time::Instant::now();
    let r = run.clone();
    rig.until("the restarted run", |cx| {
        r.read_with(cx, |r, _| r.launches() == 2 && r.run_id(0).is_some() && r.exit_code(0).is_none())
    });
    assert!(asked.elapsed() < std::time::Duration::from_secs(20), "the first run was stopped, not waited for");
    let alive = |pid: &str| {
        let status = std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status();
        status.unwrap().success()
    };
    rig.until("the restarted process", |_| {
        std::fs::read_to_string(&log).is_ok_and(|l| l.lines().last().is_some_and(alive))
    });
    let pids: Vec<String> = std::fs::read_to_string(&log).unwrap().lines().map(str::to_owned).collect();
    let (last, earlier) = pids.split_last().unwrap();
    rig.until("the first process to end", |_| earlier.iter().all(|p| !alive(p)));
    assert_eq!(tabs(&rig), 1);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.close_tab(0, cx)));
    rig.until("the closed tab's process to end", |_| !alive(last));
}

#[gpui_kit::test]
fn run_on_a_running_terminal_configuration_restarts_it_in_the_same_tab(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    confirm_rerun_off(&rig);
    let run = run(&rig);
    let mut config = sh("pty-srv", "echo started; exec sleep 30");
    config.extras.emulate_terminal = true;
    start(&mut rig, config.clone());
    rig.until("the first run", |cx| run.read_with(cx, |r, _| r.run_id(0).is_some()));
    let first = run.read_with(&rig.cx, |r, _| r.run_id(0));
    start(&mut rig, config.clone());
    let r = run.clone();
    rig.until("the second run", |cx| r.read_with(cx, |r, _| r.run_id(0).is_some_and(|id| Some(id) != first)));
    assert_eq!(tabs(&rig), 1);
    start(&mut rig, config);
    let second = run.read_with(&rig.cx, |r, _| r.run_id(0));
    rig.until("the third run", |cx| r.read_with(cx, |r, _| r.run_id(0).is_some_and(|id| Some(id) != second)));
    assert_eq!(tabs(&rig), 1);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.close_tab(0, cx)));
}

#[gpui_kit::test]
fn closing_the_tab_of_a_run_that_is_still_starting_stops_its_process(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let log = rig.project().join("starts.log");
    let config = sh("early", &format!("echo $$ >> '{}'; exec sleep 300", log.display()));
    rig.cx.update(|_, cx| {
        run.update(cx, |r, cx| {
            r.start(config, cx);
            assert!(r.is_starting("test:early"));
            r.close_tab(0, cx)
        })
    });
    assert_eq!(tabs(&rig), 0);
    // The host's own word: the launch reached it, and that run then ended.
    let runs = |rig: &mut Rig| {
        let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
        let task =
            rig.cx.update(|_, cx| backend.call(cx, |host, _| async move { Ok(ide_host::ops::run::run_list(&host)) }));
        let (tx, rx) = std::sync::mpsc::channel();
        rig.cx.update(|_, cx| cx.spawn(async move |_| drop(tx.send(task.await))).detach());
        let mut out = None;
        rig.until("the run list", |_| {
            out = rx.try_recv().ok();
            out.is_some()
        });
        let runs = out.unwrap().unwrap_or_default();
        runs.into_iter().filter(|r| r.config_id == "test:early").collect::<Vec<_>>()
    };
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while runs(&mut rig).is_empty() {
        assert!(std::time::Instant::now() < end, "the launch never reached the host");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let alive = |pid: &str| {
        let status = std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status();
        status.unwrap().success()
    };
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while runs(&mut rig).iter().any(|r| r.running) {
        assert!(std::time::Instant::now() < end, "the closed tab's run is still running");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let pids = std::fs::read_to_string(&log).unwrap_or_default();
    rig.until("no process left", |_| pids.lines().all(|p| !alive(p)));
}

#[gpui_kit::test]
fn automatic_rerun_coalesces_saves_preserves_the_selection_and_cancels_on_disable(cx: &mut TestAppContext) {
    use ide_gpui::backend::BackendEvent;
    use std::time::Duration;

    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let mut config = sh("selected", r#"echo "$SUITE/$1" >> runs"#);
    config.args.extend(["sh".into(), "one test".into()]);
    config.cwd = Some(rig.project().into());
    config.env.insert("SUITE".into(), "unit".into());
    config.is_test = true;
    start(&mut rig, config);
    assert_eq!(wait_exit(&mut rig, &run, 0), Some(0));
    show_run(&mut rig);
    click(&mut rig, "run-automatic");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Enable", window, cx)));
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let save = |rig: &mut Rig| {
        rig.cx.update(|_, cx| {
            events.update(cx, |_, cx| {
                cx.emit(BackendEvent::Saved { doc: ide_core::DocId::next(), result: Ok(()) });
            })
        });
        rig.cx.run_until_parked();
    };
    for _ in 0..3 {
        save(&mut rig);
        rig.cx.executor().advance_clock(Duration::from_millis(200));
    }
    assert_eq!(run.read_with(&rig.cx, |r, _| r.launches()), 1);
    rig.cx.executor().advance_clock(Duration::from_secs(1));
    rig.until("the debounced run", |cx| run.read_with(cx, |r, _| r.launches() == 2 && r.exit_code(0) == Some(Some(0))));
    assert_eq!(std::fs::read_to_string(rig.project().join("runs")).unwrap(), "unit/one test\nunit/one test\n");
    save(&mut rig);
    click(&mut rig, "run-automatic");
    rig.cx.executor().advance_clock(Duration::from_secs(2));
    rig.cx.run_until_parked();
    run.read_with(&rig.cx, |r, _| assert_eq!((r.launches(), r.tab_count()), (2, 1)));
}

fn enable_automatic(rig: &mut Rig) {
    show_run(rig);
    click(rig, "run-automatic");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Enable", window, cx)));
}

#[gpui_kit::test]
fn stopping_an_automatic_rerun_drops_the_run_a_save_queued_meanwhile(cx: &mut TestAppContext) {
    use ide_gpui::backend::BackendEvent;
    use std::time::Duration;

    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    let mut config = sh("slow", "echo run >> runs; if [ -f slow ]; then exec sleep 300; fi");
    config.cwd = Some(rig.project().into());
    config.is_test = true;
    start(&mut rig, config);
    assert_eq!(wait_exit(&mut rig, &run, 0), Some(0));
    enable_automatic(&mut rig);
    std::fs::write(rig.project().join("slow"), "").unwrap();
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let save = |rig: &mut Rig| {
        rig.cx.update(|_, cx| {
            events.update(cx, |_, cx| cx.emit(BackendEvent::Saved { doc: ide_core::DocId::next(), result: Ok(()) }))
        });
        rig.cx.executor().advance_clock(Duration::from_secs(2));
        rig.cx.run_until_parked();
    };
    save(&mut rig);
    rig.until("the automatic run", |cx| run.read_with(cx, |r, _| r.launches() == 2 && r.run_id(0).is_some()));
    save(&mut rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
    rig.until("the stop", |cx| run.read_with(cx, |r, _| r.launches() > 2 || r.exit_code(0).is_some()));
    rig.cx.executor().advance_clock(Duration::from_secs(2));
    rig.cx.run_until_parked();
    run.read_with(&rig.cx, |r, _| assert_eq!((r.launches(), r.exit_code(0).is_some()), (2, true)));
}

#[gpui_kit::test]
fn a_rerun_that_saves_the_open_editors_starts_no_automatic_run(cx: &mut TestAppContext) {
    use std::time::Duration;

    let mut rig = common::rig_with(cx, &[("a.txt", b"hello\n")]);
    rig.trust();
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let run = run(&rig);
    let mut config = sh("cat", "cat a.txt >> runs");
    config.cwd = Some(rig.project().into());
    config.is_test = true;
    start(&mut rig, config.clone());
    assert_eq!(wait_exit(&mut rig, &run, 0), Some(0));
    enable_automatic(&mut rig);
    let state = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("X".to_owned(), window, cx)));
    rig.cx.run_until_parked();
    start(&mut rig, config);
    rig.until("the rerun", |cx| run.read_with(cx, |r, _| r.launches() == 2 && r.exit_code(0).is_some()));
    rig.cx.executor().advance_clock(Duration::from_secs(2));
    rig.cx.run_until_parked();
    assert_eq!(run.read_with(&rig.cx, |r, _| r.launches()), 2);
    assert_eq!(std::fs::read_to_string(rig.project().join("runs")).unwrap(), "hello\nXhello\n");
}

#[gpui_kit::test]
fn import_preview_lists_the_settings_each_row_leaves_out(cx: &mut TestAppContext) {
    let xml = br#"<component name="ProjectRunConfigurationManager">
        <configuration name="Feed" type="PythonConfigurationType" factoryName="Python">
            <option name="SCRIPT_NAME" value="$PROJECT_DIR$/feed.py"/>
            <option name="REDIRECT_INPUT" value="true"/>
        </configuration>
        <configuration name="Serve" type="PythonConfigurationType" factoryName="Python">
            <option name="SCRIPT_NAME" value="$PROJECT_DIR$/serve.py"/>
        </configuration>
    </component>"#;
    let mut rig = common::rig_with(cx, &[(".run/All.run.xml", xml)]);
    rig.trust();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::menus::ImportIdeaRuns), cx));
    rig.until("the import preview", |cx| {
        overlay.read_with(cx, |o, _| o.title() == Some("Import JetBrains Run Configurations"))
    });
    let body = overlay.read_with(&rig.cx, |o, _| o.body().unwrap().to_owned());
    let row = |name: &str| body.lines().find(|l| l.contains(name)).unwrap_or_default().to_owned();
    assert!(row("Feed").ends_with(" · ignored: REDIRECT_INPUT"), "{body}");
    assert!(!row("Serve").contains("ignored"), "{body}");
}

/// A manifest's menu in the Project view installs its dependencies; so does the action, from a file next to it.
#[gpui_kit::test]
fn a_manifest_installs_its_dependencies_from_its_menu_and_the_action(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[("composer.json", b"{}"), ("web/package.json", b"{}"), ("web/a.js", b"1\n")];
    let mut rig = common::rig_with(cx, files);
    rig.trust();
    let root = dunce::canonicalize(rig.project()).unwrap();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.until("the files", |cx| tree.read_with(cx, |t, _| t.visible().contains(&"composer.json".to_owned())));
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(root.join("composer.json"), cx);
            t.run_command(80, window, cx)
        })
    });
    let run = run(&rig);
    rig.until("composer", |cx| run.read_with(cx, |r, _| r.tab_name(0) == Some("composer install")));

    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(root.join("web/a.js"), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::installdeps::InstallDependencies), cx));
    rig.until("npm", |cx| run.read_with(cx, |r, _| (0..3).any(|i| r.tab_name(i) == Some("npm install"))));
}

/// Opening a project with JetBrains configurations offers the import once; nothing is imported by itself.
#[gpui_kit::test]
fn jetbrains_configurations_are_offered_for_import_once(cx: &mut TestAppContext) {
    let xml = br#"<component name="ProjectRunConfigurationManager">
        <configuration default="false" name="Serve" type="PythonConfigurationType">
            <option name="SCRIPT_NAME" value="$PROJECT_DIR$/serve.py"/>
        </configuration>
    </component>"#;
    let mut rig = common::rig_with(cx, &[(".run/Serve.run.xml", xml)]);
    rig.trust();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let offers = |cx: &gpui_kit::VisualTestContext| {
        overlay.read_with(cx, |o, _| {
            o.balloons()
                .iter()
                .filter(|e| e.actions.iter().any(|a| a.0.starts_with("Import")))
                .map(|e| e.id)
                .collect::<Vec<u64>>()
        })
    };
    rig.until("the offer", |cx| offers(cx) != Vec::<u64>::new());
    let run = run(&rig);
    assert!(run.read_with(&rig.cx, |r, _| r.configs().iter().all(|c| c.name != "Serve")), "only offered");
    let id = offers(&rig.cx)[0];
    let action = rig.cx.update(|_, cx| overlay.update(cx, |o, _| o.take_action(id, 0))).unwrap();
    rig.cx.update(|window, cx| action(window, cx));
    rig.until("the import preview", |cx| {
        overlay.read_with(cx, |o, _| o.title() == Some("Import JetBrains Run Configurations"))
    });
    // Trusted again: the project was asked already.
    rig.cx.update(|_, cx| {
        run.update(cx, |r, cx| {
            r.offer_idea_import(cx);
        })
    });
    rig.settle(std::time::Duration::from_millis(200));
    assert!(offers(&rig.cx).is_empty());
}

#[gpui_kit::test]
fn a_launch_of_another_configuration_that_saves_still_reruns_the_automatic_tests(cx: &mut TestAppContext) {
    use std::time::Duration;

    let mut rig = common::rig_with(cx, &[("a.txt", b"hello\n")]);
    rig.trust();
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let run = run(&rig);
    let mut tests = sh("cat", "cat a.txt >> runs");
    tests.cwd = Some(rig.project().into());
    tests.is_test = true;
    start(&mut rig, tests);
    assert_eq!(wait_exit(&mut rig, &run, 0), Some(0));
    enable_automatic(&mut rig);
    let state = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("X".to_owned(), window, cx)));
    rig.cx.run_until_parked();
    start(&mut rig, sh("app", "true"));
    rig.until("the app", |cx| run.read_with(cx, |r, _| r.launches() == 2));
    rig.cx.executor().advance_clock(Duration::from_secs(2));
    rig.until("the automatic rerun", |cx| run.read_with(cx, |r, _| r.launches() == 3));
    let runs = rig.project().join("runs");
    rig.until("its output", |_| std::fs::read_to_string(&runs).is_ok_and(|t| t == "hello\nXhello\n"));
}

#[gpui_kit::test]
fn import_preview_can_cancel_and_select_a_sibling_without_launching_it(cx: &mut TestAppContext) {
    let xml = br#"<component name="ProjectRunConfigurationManager">
        <configuration name="Serve" type="PythonConfigurationType" factoryName="Python">
            <option name="SCRIPT_NAME" value="$PROJECT_DIR$/serve.py"/>
            <option name="WORKING_DIRECTORY" value="$PROJECT_DIR$"/>
        </configuration>
    </component>"#;
    let mut rig = common::rig_with(cx, &[("one/.run/Serve.run.xml", xml), ("two/.run/Serve.run.xml", xml)]);
    rig.trust();
    let run = run(&rig);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    for choice in ["Cancel", "Import"] {
        rig.cx.run_until_parked();
        rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::menus::ImportIdeaRuns), cx));
        rig.until("the import preview", |cx| {
            overlay.read_with(cx, |o, _| o.title() == Some("Import JetBrains Run Configurations"))
        });
        run.read_with(&rig.cx, |r, _| {
            assert_eq!(r.launches(), 0);
            assert!(!r.configs().iter().any(|c| c.name.starts_with("Serve")));
        });
        let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned().unwrap());
        rig.cx.update(|window, cx| {
            input.update(cx, |field, cx| field.set_value("2", window, cx));
            overlay.update(cx, |o, cx| o.choose(choice, window, cx));
        });
    }
    rig.until("only the selected sibling", |cx| {
        run.read_with(cx, |r, _| r.configs().iter().any(|c| !c.detected && c.name.starts_with("Serve")))
    });
    run.read_with(&rig.cx, |r, _| {
        let imported: Vec<_> = r.configs().iter().filter(|c| c.name.starts_with("Serve")).collect();
        assert_eq!(imported.len(), 1);
        assert!(imported[0].cwd.as_deref().unwrap().ends_with("two"));
        assert_eq!(r.launches(), 0);
    });
}

#[gpui_kit::test]
fn the_chooser_groups_by_type_and_folds_a_group(cx: &mut TestAppContext) {
    let toml = b"[[configurations]]\nid = \"user:web\"\nname = \"web\"\nkind = \"shell\"\ncommand = \"echo\"\n\n[[configurations]]\nid = \"user:api\"\nname = \"Api\"\nkind = \"shell\"\ncommand = \"echo\"\n\n[[configurations]]\nid = \"user:make\"\nname = \"all\"\nkind = \"make\"\ncommand = \"make\"\n";
    let mut rig = common::rig_with(cx, &[(".openidea/run.toml", toml)]);
    rig.trust();
    let run = run(&rig);
    let r = run.clone();
    rig.until("the configurations", |cx| r.read_with(cx, |r, _| r.configs().len() == 3));
    rig.cx.run_until_parked();
    click(&mut rig, "run-chooser");
    let web = rig.cx.debug_bounds("run-config-user:web").expect("web is listed");
    assert!(rig.cx.debug_bounds("run-group-make").unwrap().top() > web.bottom(), "another type, another group");
    click(&mut rig, "run-group-shell");
    assert!(rig.cx.debug_bounds("run-config-user:web").is_none(), "its group is folded");
    assert!(rig.cx.debug_bounds("run-config-user:make").is_some());
    // The fold outlives the menu, and a configuration of an open group is picked with a click.
    click(&mut rig, "run-config-user:make");
    assert_eq!(run.read_with(&rig.cx, |r, _| r.selected_config().map(|c| c.name.clone())).as_deref(), Some("all"));
    click(&mut rig, "run-chooser");
    assert!(rig.cx.debug_bounds("run-config-user:web").is_none());
    click(&mut rig, "run-group-shell");
    assert!(rig.cx.debug_bounds("run-config-user:web").is_some());
}

#[gpui_kit::test]
fn sort_configurations_orders_and_saves_the_list_of_the_chosen_one(cx: &mut TestAppContext) {
    let toml = b"[[configurations]]\nid = \"user:web\"\nname = \"web\"\nkind = \"shell\"\ncommand = \"echo\"\n\n[[configurations]]\nid = \"user:api\"\nname = \"Api\"\nkind = \"shell\"\ncommand = \"echo\"\n";
    let mut rig = common::rig_with(cx, &[(".openidea/run.toml", toml)]);
    rig.trust();
    let run = run(&rig);
    let r = run.clone();
    rig.until("the configurations", |cx| r.read_with(cx, |r, _| r.configs().len() == 2));
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.edit(false, window, cx)));
    rig.cx.run_until_parked();
    click(&mut rig, "cfg-sort");
    let r = run.clone();
    rig.until("the new order", |cx| {
        r.read_with(cx, |r, _| r.configs().iter().map(|c| c.name.as_str()).eq(["Api", "web"]))
    });
    let saved = std::fs::read_to_string(rig.project().join(".openidea/run.toml")).unwrap();
    assert!(saved.find("Api").unwrap() < saved.find("\"web\"").unwrap(), "{saved}");
}

/// Runs a `cargo test` whose `math::fails` failed at src/math.rs:2 and returns its tree.
fn failed_math(rig: &mut Rig) -> Entity<ide_gpui::testtree::TestPanel> {
    rig.trust();
    let run = run(rig);
    let script = "echo '     Running unittests src/lib.rs (target/debug/deps/app-1)'; echo 'test math::adds ... ok'; \
        echo 'test math::fails ... FAILED'; echo '---- math::fails stdout ----'; \
        echo \"thread 'x' panicked at src/math.rs:2:5:\"; echo 'failures:'; echo \"args: $*\"; exit 101";
    let mut config = sh("cargo test", script);
    config.kind = "cargo".into();
    config.args.extend(["cargo".into(), "test".into()]);
    config.is_test = true;
    start(rig, config);
    show_run(rig);
    wait_exit(rig, &run, 0);
    let panel = run.read_with(&rig.cx, |r, _| r.tests(0).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the failing test", |cx| p.read_with(cx, |p, _| p.counts().failed == 1 && p.counts().passed == 1));
    rig.cx.run_until_parked();
    panel
}

fn right_click(rig: &mut Rig, selector: &'static str) {
    let position = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    rig.cx.simulate_mouse_down(position, gpui_kit::MouseButton::Right, Modifiers::default());
    rig.cx.simulate_mouse_up(position, gpui_kit::MouseButton::Right, Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn navigate_with_single_click_opens_the_test_and_keeps_the_focus_in_the_tree(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("src/math.rs", b"a\nb\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let panel = failed_math(&mut rig);
    let shown = |rig: &Rig| {
        rig.ws.read_with(&rig.cx, |w, cx| {
            w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with("src/math.rs"))
        })
    };
    click(&mut rig, "test-row-fails");
    rig.settle(std::time::Duration::from_millis(200));
    assert!(!shown(&rig), "a click only selects by default");

    click(&mut rig, "tests-options");
    click(&mut rig, "tests-options-menu-0");
    assert!(panel.read_with(&rig.cx, |p, _| p.navigates_on_click()));
    click(&mut rig, "test-row-fails");
    let ws = rig.ws.clone();
    rig.until("the panic location", |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with("src/math.rs"))
        })
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd--");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.row_names().len()), 1, "the tree still has the keyboard");
}

#[gpui_kit::test]
fn the_menu_of_a_test_runs_it_alone_and_offers_the_other_executors(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("src/math.rs", b"a\nb\n")]);
    failed_math(&mut rig);
    let run = run(&rig);
    right_click(&mut rig, "test-row-fails");
    for row in ["tests-row-menu-0", "tests-row-menu-1", "tests-row-menu-4"] {
        assert!(rig.cx.debug_bounds(row).is_some(), "{row}");
    }
    assert!(rig.cx.debug_bounds("tests-row-menu-2").is_none(), "sh has no coverage");
    click(&mut rig, "tests-row-menu-0");
    let r = run.clone();
    rig.until("the second run", |cx| r.read_with(cx, |r, _| r.launches() == 2 && r.exit_code(0).is_some()));
    wait_text(&mut rig, &run, 0, "math::fails --exact");
}

#[gpui_kit::test]
fn clear_all_in_console_clears_the_run_console_that_has_the_focus(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    rig.trust();
    let run = run(&rig);
    start(&mut rig, sh("out", "echo something"));
    wait_exit(&mut rig, &run, 0);
    wait_text(&mut rig, &run, 0, "something");
    rig.cx.dispatch_action(ide_gpui::run::ClearConsole);
    assert!(text(&rig, &run, 0).contains("something"), "the console has no focus");
    show_run(&mut rig);
    let view = run.read_with(&rig.cx, |r, _| r.view(0).cloned().unwrap());
    let focus = view.read_with(&rig.cx, gpui_kit::Focusable::focus_handle);
    rig.cx.update(|window, cx| window.focus(&focus, cx));
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(ide_gpui::run::ClearConsole);
    assert!(!text(&rig, &run, 0).contains("something"));
}

/// The icon of a Makefile rule offers each of its goals. Skipped without `make`.
#[cfg(unix)]
#[gpui_kit::test]
fn a_makefile_rule_runs_from_its_gutter_icon(cx: &mut TestAppContext) {
    if !std::process::Command::new("make").arg("--version").output().is_ok_and(|o| o.status.success()) {
        return eprintln!("skipped: no make on PATH");
    }
    let mut rig = common::rig_with(cx, &[("tools/tasks.mk", b".PHONY: all\n\nclean lint:\n\t@echo made $@\n")]);
    rig.trust();
    let file = rig.project().join("tools/tasks.mk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let executor = rig.cx.executor();
    rig.until("the run icon", |cx| {
        executor.advance_clock(std::time::Duration::from_millis(100));
        cx.update(|window, _| window.refresh());
        view.read_with(cx, |v, _| v.decor.marks.run_rows() == [2])
    });
    rig.cx.update(|_, cx| view.update(cx, |v, cx| ide_gpui::decor::icon_click(v, 2, 0, cx)));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("run-item").is_some());
    assert!(rig.cx.debug_bounds("debug-item").is_none(), "make has no debugger");
    let lint = rig.cx.debug_bounds("run-item-lint").expect("the second goal").center();
    let config = view.read_with(&rig.cx, |v, cx| {
        let Some((_, ide_gpui::decor::RunMenu::Target(target))) = v.decor.run_menu.clone() else { panic!("no menu") };
        ide_gpui::decor::target_config(v, 2, &target, cx).unwrap()
    });
    assert_eq!((config.command.as_str(), config.args.join(" ")), ("make", "-f tasks.mk clean".to_owned()));
    // From the keyboard: the second goal is the first row.
    assert!(lint.y < rig.cx.debug_bounds("run-item").unwrap().center().y);
    rig.cx.simulate_keystrokes("down enter");
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the rule's output", |cx| {
        run.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains("made lint")))
    });
}

#[gpui_kit::test]
fn a_gleam_projects_main_and_tests_run_from_the_gutter(cx: &mut TestAppContext) {
    let main: &[u8] = b"import gleam/io\n\npub fn main() {\n  io.println(\"a\")\n}\n";
    let files: &[(&str, &[u8])] = &[
        ("shop/gleam.toml", b"name = \"shop\"\nversion = \"1.0.0\"\n"),
        ("shop/src/shop.gleam", main),
        ("shop/src/other.gleam", main),
        ("shop/test/shop_test.gleam", b"pub fn adds_test() {\n  1\n}\n"),
    ];
    let mut rig = common::rig_with(cx, files);
    rig.trust();
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the configurations", |cx| {
        run.read_with(cx, |r, _| r.configs().iter().filter(|c| c.kind == "gleam").count() == 2)
    });
    for (name, row, args) in [
        ("shop/src/shop.gleam", Some(2), "run"),
        ("shop/test/shop_test.gleam", Some(0), "test"),
        ("shop/src/other.gleam", None, ""),
    ] {
        let file = rig.project().join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file))
        });
        let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
        let executor = rig.cx.executor();
        let wanted: Vec<u32> = row.into_iter().collect();
        rig.until("the scan", |cx| {
            executor.advance_clock(std::time::Duration::from_millis(100));
            cx.update(|window, _| window.refresh());
            view.read_with(cx, |v, cx| v.context_target(cx).is_some() && v.decor.marks.run_rows() == wanted)
        });
        let config = view.read_with(&rig.cx, |v, cx| {
            let target = v.context_target(cx).unwrap();
            ide_gpui::decor::target_config(v, target.row, &target, cx)
        });
        assert_eq!(config.map(|c| c.args.join(" ")).unwrap_or_default(), args, "{name}");
    }
}

/// The Run Targets page of the Settings window.
fn targets_page(rig: &mut Rig) -> gpui_kit::Entity<ide_gpui::settings::pages::run_targets::TargetsView> {
    use ide_gpui::settings::pages::{cmake::current, run_targets::TargetsView};
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|window, cx| ide_gpui::settings::open(backend, Some("build.runTargets"), window, cx));
    rig.until("the settings page", |cx| {
        cx.update(|window, cx| {
            window.refresh();
            current::<TargetsView>(cx).is_some()
        })
    });
    rig.cx.update(|_, cx| current::<TargetsView>(cx)).unwrap()
}

#[gpui_kit::test]
fn a_compose_target_is_added_in_settings_with_a_service_of_its_files(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::cmake::Edit;
    let mut rig = common::rig_with(
        cx,
        &[(
            "deploy/dev.yaml",
            b"services:
  web:
    image: x
  db:
    image: y
",
        )],
    );
    rig.trust();
    let page = targets_page(&mut rig);
    let refresh = |rig: &mut Rig| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
    };
    page.update_in(&mut rig.cx, |v, window, cx| v.act(Edit::Add, window, cx));
    refresh(&mut rig);
    let file = rig.project().join("deploy/dev.yaml");
    page.update_in(&mut rig.cx, |v, window, cx| {
        v.set_kind("compose", cx);
        v.type_field("name", "Stack", window, cx);
        v.add_compose_files(&[file], cx);
    });
    let p = page.clone();
    rig.until("the services of the file", |cx| {
        cx.update(|window, _| window.refresh());
        p.read_with(cx, |v, _| v.services() == ["web", "db"])
    });
    assert_eq!(page.read_with(&rig.cx, |v, cx| v.field("composeFiles", cx)), "deploy/dev.yaml");
    refresh(&mut rig);
    click(&mut rig, "run-target-service-list");
    rig.cx.simulate_keystrokes("down down enter");
    page.update_in(&mut rig.cx, |v, window, cx| v.type_field("ports", "8000:80 8001:81", window, cx));
    refresh(&mut rig);

    let view = rig.cx.update(|_, cx| ide_gpui::settings::dialog_view(cx)).expect("Settings is open");
    let draft = view.read_with(&rig.cx, |v, _| v.draft.clone());
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = ide_gpui::settings::Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the settings written", |_| done.get().is_some());
    let targets = rig.ws.read_with(&rig.cx, |w, _| w.backend().effective().run_targets);
    assert_eq!(targets.len(), 1);
    let target = &targets[0];
    assert_eq!((target.name.as_str(), target.service.as_str()), ("Stack", "db"));
    assert_eq!(target.compose_files, ["deploy/dev.yaml"]);
    assert_eq!(target.ports, ["8000:80", "8001:81"]);
}

#[gpui_kit::test]
fn a_configuration_runs_on_a_compose_target_with_ports_of_its_own(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let targets = r#"[{"kind":"compose","id":"stack","name":"Stack","service":"web","ports":["8000:80"],"runOptions":"--no-deps"}]"#;
    let scope = ide_workspace::settings::SettingsScope::Global;
    ide_host::ops::project::set_settings(&backend.host, &backend.window, scope, "runTargets", targets).unwrap();
    let mut other = sh("other", "true");
    other.extras.target = Some("stack".into());
    saved(&mut rig, other);
    saved(&mut rig, sh("mine", "true"));
    let form = open_form(&mut rig, false);
    let config = |rig: &Rig| form.read_with(&rig.cx, |f, cx| f.config(cx));
    assert_eq!(config(&rig).extras.target, None, "nothing changes until a target is chosen");
    assert!(rig.cx.debug_bounds("cfg-compose-inherit").is_none());

    // Default run target, Local machine, Stack.
    click(&mut rig, "cfg-run-on");
    rig.cx.simulate_keystrokes("down down down enter");
    rig.cx.run_until_parked();
    let chosen = config(&rig);
    assert_eq!(chosen.extras.target.as_deref(), Some("stack"));
    assert_eq!(chosen.extras.compose_override, None);
    assert_eq!(form.read_with(&rig.cx, |f, cx| f.on.ports.read(cx).value().to_string()), "8000:80");
    let warning = "Host port 8000/TCP is also published by other.";
    assert_eq!(form.read_with(&rig.cx, |f, cx| f.port_warnings(cx)), [warning]);
    rig.cx.debug_bounds("cfg-port-warning-0").expect("the warning is shown");

    click(&mut rig, "cfg-compose-inherit");
    rig.cx.update(|window, cx| {
        let ports = form.read(cx).on.ports.clone();
        ports.update(cx, |s, cx| s.set_value("8100:80", window, cx));
    });
    rig.cx.run_until_parked();
    let own = config(&rig).extras.compose_override.expect("ports of its own");
    assert_eq!((own.ports, own.run_options.as_str()), (vec!["8100:80".to_owned()], "--no-deps"));
    assert!(form.read_with(&rig.cx, |f, cx| f.port_warnings(cx)).is_empty());

    // Another target is not the one the ports were written for.
    rig.cx.update(|window, cx| form.update(cx, |f, cx| f.set_run_on(Some(String::new()), window, cx)));
    let local = config(&rig).extras;
    assert_eq!((local.target.as_deref(), local.compose_override), (Some(""), None));
}

#[gpui_kit::test]
fn the_console_menu_compares_the_output_with_the_clipboard(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let run = run(&rig);
    start(&mut rig, sh("print", "echo one; echo two"));
    show_run(&mut rig);
    wait_exit(&mut rig, &run, 0);
    rig.cx.update(|_, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("one\nthree".into())));
    right_click(&mut rig, "run-console");
    click(&mut rig, "run-console-menu-2");
    let ws = rig.ws.clone();
    let diff = |cx: &gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().and_then(|(tab, _)| tab.read(cx).sides().cloned()))
    };
    rig.until("the comparison", |cx| diff(cx).is_some());
    let (clipboard, console) = diff(&rig.cx).unwrap();
    assert_eq!(clipboard, "one\nthree");
    assert!(console.contains("one\ntwo"), "{console:?}");

    // Select All, then Copy, from the same menu.
    right_click(&mut rig, "run-console");
    click(&mut rig, "run-console-menu-1");
    right_click(&mut rig, "run-console");
    click(&mut rig, "run-console-menu-0");
    let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())).unwrap();
    assert!(copied.contains("one") && copied.contains("two") && !copied.contains("three"), "{copied:?}");
    right_click(&mut rig, "run-console");
    click(&mut rig, "run-console-menu-3");
    rig.until("the output cleared", |cx| {
        run.read_with(cx, |r, cx| r.view(0).is_some_and(|v| !v.read(cx).text().contains("two")))
    });
}
