//! Cases from the Windows and macOS review that had no test: a CRLF CSV through the data view, a
//! case-only rename, a run output link among two `main.rs`, Ctrl+F2 for Stop, Ctrl+Left in a terminal,
//! autosave after a branch switch, unstage of a renamed file, Choose JDK, go to definition in another file.
//! They run on every system (the keymap ones off macOS); the case-insensitive file systems of macOS and
//! Windows are where the rename matters.

mod common;

use common::rig_with;
#[cfg(not(target_os = "macos"))]
use gpui_kit::{KeyContext, Keystroke};
use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};

fn click(rig: &mut common::Rig, selector: &'static str, count: usize) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    for click_count in 1..=count {
        rig.cx.simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        rig.cx.simulate_event(MouseUpEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count,
        });
    }
    rig.cx.run_until_parked();
}

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[gpui_kit::test]
fn a_crlf_csv_keeps_its_bytes_through_the_data_view(cx: &mut TestAppContext) {
    let original: &[u8] = b"id,code\r\n1,\"007\"\r\n2,008\r\n";
    let mut rig = rig_with(cx, &[("codes.csv", original)]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("codes.csv");
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    rig.until("the CSV tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    click(&mut rig, "delimited-Data", 1);
    rig.cx.dispatch_action(ide_gpui::workspace::SaveAll);
    rig.cx.run_until_parked();
    assert_eq!(std::fs::read(&file).unwrap(), original, "showing the data view changed the file");

    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    if rig.cx.debug_bounds("data-cell-2-0").is_none() {
        let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
        let prompt = ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).title().map(str::to_owned));
        let grid = rig.cx.debug_bounds("data-column-0").is_some();
        panic!("the data view shows no row 3: grid on screen {grid}, prompt {prompt:?}, document text {text:?}");
    }
    click(&mut rig, "data-cell-2-0", 2);
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| {
        let area = overlay.read(cx).area().unwrap().clone();
        area.update(cx, |s, cx| s.set_value("3".to_owned(), window, cx));
        overlay.update(cx, |o, cx| o.choose("Apply", window, cx));
    });
    rig.cx.run_until_parked();
    rig.until("the edited cell", |cx| view.read_with(cx, |v, _| v.is_dirty()));
    rig.cx.dispatch_action(ide_gpui::workspace::SaveAll);
    rig.until("the edited CSV on disk", |cx| !view.read_with(cx, |v, _| v.is_dirty()));
    // Only the edited field changes: the quoted "007" and every CRLF stay as they were.
    assert_eq!(String::from_utf8(std::fs::read(&file).unwrap()).unwrap(), "id,code\r\n1,\"007\"\r\n3,008\r\n");
}

#[gpui_kit::test]
fn a_case_only_rename_changes_the_name_on_disk_and_of_the_open_tab(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("Readme.md", b"# Notes\n")]);
    rig.trust();
    let source = rig.project().join("Readme.md");
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(source.clone(), None, window, cx)));
    rig.until("the Readme tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let tree = ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(source.clone(), cx);
            t.rename_selected(window, cx);
        });
    });
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.title().map(str::to_owned)).as_deref(), Some("Rename"));
    let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned().unwrap());
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value("README.md".to_owned(), window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Rename", window, cx)));
    let project = rig.project();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while names(&project) != ["README.md"] {
        // No Markdown server on the machine: the IDE asks about the import updates first.
        if overlay.read_with(&rig.cx, |o, _| o.title() == Some("Import updates incomplete")) {
            rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Rename Anyway", window, cx)));
        }
        // A case-insensitive file system reports the new name as existing: the rename must not stop there.
        let said: Vec<String> = overlay.read_with(&rig.cx, |o, _| {
            o.log()
                .iter()
                .map(|e| e.text.clone())
                .chain(o.title().map(str::to_owned))
                .chain(o.body().map(str::to_owned))
                .collect()
        });
        assert!(std::time::Instant::now() < end, "the file is still {:?}; the IDE said {said:?}", names(&project));
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(project.join("README.md")).unwrap(), "# Notes\n");
    // The move may close the tab and open it again: the open tabs show the new name only.
    let tabs = |cx: &mut gpui_kit::VisualTestContext| -> Vec<String> {
        ws.read_with(cx, |w, cx| {
            w.editors()
                .read(cx)
                .tabs()
                .iter()
                .map(|v| v.read(cx).path.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        })
    };
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while tabs(&mut rig.cx) != ["README.md"] {
        assert!(std::time::Instant::now() < end, "the open tabs are {:?}", tabs(&mut rig.cx));
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// `b/src/main.rs:3` printed by a run whose folder is `a`: the path is not under the run folder, so
/// it is looked up by name, and of the two `main.rs` the one whose path ends with it opens (Windows
/// paths use backslashes).
#[gpui_kit::test]
fn a_run_output_link_opens_the_main_rs_its_path_names_among_two(cx: &mut TestAppContext) {
    let main = b"fn main() {\n    let x = 1;\n    println!(\"{x}\");\n}\n";
    let mut rig = rig_with(cx, &[("a/src/main.rs", main), ("b/src/main.rs", main)]);
    rig.trust();
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let config = ide_run::RunConfig {
        id: "test:links".into(),
        name: "links".into(),
        kind: "shell".into(),
        command: "sh".into(),
        args: vec!["-c".into(), "echo b/src/main.rs:3:5: boom".into()],
        cwd: Some("a".into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx)));
    let printed = run.clone();
    rig.until("the printed link", |cx| {
        printed.read_with(cx, |r, cx| {
            r.view(0).is_some_and(|v| v.read(cx).text().lines().any(|l| l.starts_with("b/src/main.rs:3")))
        })
    });
    rig.cx.run_until_parked();
    let (row, view) = run.read_with(&rig.cx, |r, cx| {
        let v = r.view(0).unwrap().clone();
        (v.read(cx).text().lines().position(|l| l.starts_with("b/src/main.rs:3")).unwrap(), v)
    });
    let at = view.read_with(&rig.cx, |v, _| v.position_of(row, 3));
    rig.cx.simulate_click(at, Modifiers::default());
    let ws = rig.ws.clone();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).active().is_none()) {
        if std::time::Instant::now() > end {
            let said: Vec<String> =
                ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect());
            let line = view.read_with(&rig.cx, |v, _| v.text().lines().nth(row).map(str::to_owned));
            panic!(
                "a click on the link opened no tab in 60 s; the line {line:?}, clicked at {at:?}, the IDE said {said:?}"
            );
        }
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let opened = ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).active().unwrap().read(cx).path.clone());
    assert!(opened.ends_with("b/src/main.rs"), "opened {}", opened.display());
    let line = ws.read_with(&rig.cx, |w, cx| {
        let v = w.editors().read(cx).active().unwrap().read(cx);
        let s = v.state.read(cx);
        ide_gpui::lsp::pos_at(s.text(), s.cursor()).line
    });
    assert_eq!(line, 2);
}

/// Windows and Linux stop the running program with Ctrl+F2, the IDE's Stop key there (the default `cmd-f2` is
/// the Windows key on those systems). The key is pressed in an editor, as a user does.
#[cfg(not(target_os = "macos"))]
#[gpui_kit::test]
fn ctrl_f2_stops_the_running_program(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a\n")]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.txt");
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let run = ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let config = ide_run::RunConfig {
        id: "test:sleep".into(),
        name: "sleep".into(),
        kind: "shell".into(),
        command: "sh".into(),
        args: vec!["-c".into(), "echo started; exec sleep 300".into()],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    let started = run.clone();
    rig.until("the program", |cx| {
        started.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains("started")))
    });
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("ctrl-f2");
    let stopped = run.clone();
    wait(&mut rig, 20, "Ctrl+F2 to end the program", |cx| stopped.read_with(cx, |r, _| r.exit_code(0).is_some()));
}

/// In a terminal Ctrl+Left moves the shell's caret a word back (Windows and Linux shells): the
/// workspace's Ctrl+Left (previous tab) must not take it.
#[cfg(not(target_os = "macos"))]
#[gpui_kit::test]
fn ctrl_left_in_a_terminal_is_left_to_the_shell(cx: &mut TestAppContext) {
    let action = cx.update(|cx| {
        ide_gpui::keymap::bind(cx);
        let stack = [KeyContext::parse("Workspace").unwrap(), KeyContext::parse("Terminal").unwrap()];
        let keymap = cx.key_bindings();
        let (found, _) = keymap.borrow().bindings_for_input(&[Keystroke::parse("ctrl-left").unwrap()], &stack);
        found.first().map(|b| b.action().name().to_owned())
    });
    assert!(
        action.is_none() || action.as_deref().is_some_and(|n| n.ends_with("NoAction")),
        "ctrl-left in a terminal runs {action:?}"
    );
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// A branch switch outside the IDE while a tab has unsaved text, then the window loses the focus: the
/// autosave must not write the edit made on the old branch over the file of the checked-out branch.
#[gpui_kit::test]
fn autosave_after_a_branch_switch_does_not_overwrite_the_checked_out_file(cx: &mut TestAppContext) {
    let mut rig = common::rig_prepared(cx, &[("a.txt", b"main\n")], false, |dir| {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.email", "test@example.com"]);
        git(dir, &["config", "user.name", "Test"]);
        git(dir, &["config", "core.autocrlf", "false"]);
        git(dir, &["add", "a.txt"]);
        git(dir, &["commit", "-q", "-m", "main"]);
        git(dir, &["checkout", "-q", "-b", "other"]);
        std::fs::write(dir.join("a.txt"), "other\n").unwrap();
        git(dir, &["commit", "-q", "-am", "other"]);
        git(dir, &["checkout", "-q", "main"]);
    });
    rig.trust();
    let file = rig.project().join("a.txt");
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    rig.cx.update(|window, _| window.activate_window());
    rig.cx.run_until_parked();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("edit ".to_owned(), window, cx)));
    rig.until("the unsaved edit", |cx| view.read_with(cx, |v, _| v.is_dirty()));
    git(&rig.project(), &["checkout", "-q", "other"]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "other\n");
    let seen = std::time::Instant::now() + std::time::Duration::from_secs(3);
    rig.until("the IDE to see the checkout", |_| std::time::Instant::now() >= seen);

    // Another window takes the focus: Files › Autosave (on by default) saves when the window is left.
    let (other, _) = rig.cx.update(|_, cx| {
        gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
            gpui_kit::AppContext::new(cx, |_| gpui_kit::Empty)
        })
        .unwrap()
    });
    other.update(&mut rig.cx, |_, window, _| window.activate_window()).unwrap();
    rig.cx.run_until_parked();
    let settled = std::time::Instant::now() + std::time::Duration::from_secs(3);
    rig.until("the autosave", |_| std::time::Instant::now() >= settled);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "other\n",
        "the autosave overwrote the checked-out branch's file"
    );
}

fn git_out(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Unstage on the row of a staged rename (what the Commit panel passes: the new path), then a commit of
/// another staged file: the rename stays out of the commit whole, the old file is not deleted in it.
#[gpui_kit::test]
fn unstaging_a_renamed_file_then_committing_leaves_the_rename_out(cx: &mut TestAppContext) {
    let mut rig = common::rig_prepared(cx, &[("a.txt", b"a\n")], false, |dir| {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.email", "test@example.com"]);
        git(dir, &["config", "user.name", "Test"]);
        git(dir, &["config", "commit.gpgsign", "false"]);
        git(dir, &["add", "a.txt"]);
        git(dir, &["commit", "-q", "-m", "first"]);
        git(dir, &["mv", "a.txt", "b.txt"]);
        std::fs::write(dir.join("c.txt"), "c\n").unwrap();
        git(dir, &["add", "c.txt"]);
    });
    rig.trust();
    let git_model = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    let wait = |rig: &mut common::Rig, what: &str, done: &dyn Fn(&ide_gpui::git::Git) -> bool| {
        let g = git_model.clone();
        rig.until(what, |cx| g.read_with(cx, |g, _| g.busy.is_none() && done(g)));
    };
    rig.cx.update(|_, cx| git_model.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, "the staged rename and c", &|g| g.staged().len() == 2);
    let renamed = git_model.read_with(&rig.cx, |g, _| {
        g.changes.iter().find(|c| c.renamed_from.is_some()).map(|c| c.path.0.clone()).expect("a staged rename row")
    });
    rig.cx.update(|_, cx| git_model.update(cx, |g, cx| g.unstage(vec![renamed], cx)));
    let dir = rig.project();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        let (idle, renamed, rows) = git_model.read_with(&rig.cx, |g, _| {
            let staged = g.staged();
            let rows: Vec<String> =
                staged.iter().map(|c| format!("{} from {:?}", c.rel_path, c.renamed_from)).collect();
            (g.busy.is_none(), staged.iter().any(|c| c.renamed_from.is_some()), rows)
        });
        if idle && !renamed {
            break;
        }
        if std::time::Instant::now() > end {
            let prompt = rig.ws.read_with(&rig.cx, |w, cx| {
                let o = w.overlay().read(cx);
                let said: Vec<String> = o.log().iter().map(|e| e.text.clone()).collect();
                (o.title().map(str::to_owned), said)
            });
            let status = git_out(&dir, &["status", "--porcelain"]);
            panic!(
                "the rename is still staged after 120 s: idle {idle}, staged {rows:?}, git status {status:?}, the IDE said {prompt:?}"
            );
        }
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let staged = git_out(&dir, &["diff", "--cached", "--name-status"]);
    rig.cx.update(|_, cx| git_model.update(cx, |g, cx| g.commit("only c".into(), false, cx)));
    wait(&mut rig, "the commit", &|g| g.staged().is_empty());
    let tree = git_out(&dir, &["ls-tree", "--name-only", "HEAD"]);
    assert!(
        tree.lines().any(|l| l == "a.txt") && tree.lines().any(|l| l == "c.txt") && !tree.lines().any(|l| l == "b.txt"),
        "HEAD has {tree:?}; staged before the commit: {staged:?}"
    );
}

/// Choose JDK on the Gradle page opens the SDKs page, whether the page was reached without a search or
/// through the "gradle jvm" search that hides the SDKs page (settings_window.rs has the second too, but
/// does not build on Windows).
fn choose_jdk(cx: &mut TestAppContext, search: Option<&str>) {
    let mut rig = rig_with(cx, &[("a.txt", b"a\n")]);
    rig.cx.update(|_, cx| ide_gpui::settings::pages::no_detected_jdks_for_test(cx));
    let file = rig.project().join("a.txt");
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-,");
    rig.cx.run_until_parked();
    let settings = rig.cx.update(|_, cx| ide_gpui::settings::dialog_view(cx)).expect("Cmd+, opens Settings");
    match search {
        Some(query) => settings.update_in(&mut rig.cx, |v, window, cx| v.search(query, window, cx)),
        None => assert!(settings.update(&mut rig.cx, |v, cx| v.select("build.gradle", cx))),
    }
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(settings.read_with(&rig.cx, |v, cx| v.selected(cx)).as_deref(), Some("build.gradle"));
    let choose = rig.cx.debug_bounds("gradle-choose-jdk").expect("Choose JDK is visible without a JDK");
    rig.cx.simulate_click(choose.center(), Default::default());
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(settings.read_with(&rig.cx, |v, cx| v.selected(cx)).as_deref(), Some("build.sdks"));
    assert!(rig.cx.debug_bounds("sdk-download-jdk").is_some(), "the SDKs page is rendered");
}

#[gpui_kit::test]
fn choose_jdk_from_the_gradle_page_without_a_search_opens_the_sdk_page(cx: &mut TestAppContext) {
    choose_jdk(cx, None);
}

#[gpui_kit::test]
fn choose_jdk_from_the_gradle_jvm_search_opens_the_sdk_page(cx: &mut TestAppContext) {
    choose_jdk(cx, Some("gradle jvm"));
}

fn wait(rig: &mut common::Rig, secs: u64, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while !done(&mut rig.cx) {
        assert!(std::time::Instant::now() < end, "timed out after {secs} s waiting for {what}");
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Go to definition crosses into another file with the real rust-analyzer. intel.rs has this as well, but
/// looks for a file named `rust-analyzer` on PATH and so passes without running on Windows, where it is
/// `rust-analyzer.exe`. Here a missing server fails the test.
#[gpui_kit::test]
fn go_to_definition_with_rust_analyzer_opens_the_other_file(cx: &mut TestAppContext) {
    let exe = format!("rust-analyzer{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::var_os("PATH").unwrap_or_default();
    assert!(std::env::split_paths(&path).any(|dir| dir.join(&exe).is_file()), "{exe} is on PATH");
    let manifest = "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let main = "mod shapes;\nuse shapes::Point;\n\nfn main() {\n    let p = Point { alpha: 1 };\n    let n: i32 = \"text\";\n    println!(\"{}\", p.alpha + n);\n}\n";
    let shapes = "pub struct Point {\n    pub alpha: i32,\n}\n";
    let mut rig = rig_with(
        cx,
        &[("Cargo.toml", manifest.as_bytes()), ("src/main.rs", main.as_bytes()), ("src/shapes.rs", shapes.as_bytes())],
    );
    rig.trust();
    // Opened under its real path, as intel.rs does: the temporary folder is reached through a link on macOS
    // (/var -> /private/var) and an 8.3 short name on Windows (RUNNER~1), which the server never sees.
    let real = std::fs::canonicalize(rig.project()).unwrap();
    let real = real.to_str().and_then(|p| p.strip_prefix(r"\\?\")).map(std::path::PathBuf::from).unwrap_or(real);
    let file = real.join("src/main.rs");
    let ws = rig.ws.clone();
    let open = file.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(open, None, window, cx)));
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let intel = ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let mut last = String::new();
    wait(&mut rig, 300, "rust-analyzer's type error in main.rs", |cx| {
        intel.read_with(cx, |i, _| {
            let now = i.status_text();
            if now != last {
                println!("intel: {now}");
                last = now;
            }
            i.files()
                .iter()
                .any(|(p, d)| p.ends_with("src/main.rs") && d.iter().any(|d| d.message.contains("mismatched")))
        })
    });
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = main.find("Point {").unwrap() + 1;
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(at..at, cx);
        s.focus(window, cx);
    });
    let mut asked = std::time::Instant::now() - std::time::Duration::from_secs(60);
    wait(&mut rig, 120, "shapes.rs as the active tab", |cx| {
        if asked.elapsed() > std::time::Duration::from_secs(3) {
            cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
            asked = std::time::Instant::now();
        }
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with("src/shapes.rs"))
        })
    });
}
