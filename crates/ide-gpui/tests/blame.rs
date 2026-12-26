//! Annotate gutter and inline blame through a real host and a temporary repository.

mod common;

use common::{Rig, git_cli, rig_with};
use gpui_kit::component::input::Position;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

fn wait(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    let executor = rig.cx.executor();
    rig.until(what, |cx| {
        executor.advance_clock(Duration::from_millis(100));
        cx.update(|window, _| window.refresh());
        done(cx)
    });
}

fn open(rig: &mut Rig, name: &str) -> Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

#[gpui_kit::test]
fn annotate_and_inline_blame_follow_edits_and_open_a_popup_on_click(cx: &mut TestAppContext) {
    let text: String = (1..=10).map(|i| format!("line {i}\n")).collect();
    let mut rig = rig_with(cx, &[("a.txt", text.as_bytes())]);
    let dir = rig.project();
    git_cli(&dir, &["init", "-q"]);
    for args in [
        ["config", "user.name", "Tester"],
        ["config", "user.email", "t@example.com"],
        ["config", "commit.gpgsign", "false"],
    ] {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "first commit"]);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "vcs.git.inlineBlame".into(),
        "true".into(),
    )
    .unwrap();
    let view = open(&mut rig, "a.txt");
    let blame = view.read_with(&rig.cx, |v, _| v.blame.clone());

    // nothing is asked before the debounce, then the lines arrive
    assert!(!blame.read_with(&rig.cx, |b, _| b.is_fresh()));
    rig.cx.update(|_, cx| blame.update(cx, |b, cx| b.toggle_annotate(cx)));
    wait(&mut rig, "the blame", |cx| blame.read_with(cx, |b, _| b.is_fresh() && b.lines().len() == 10));
    blame.read_with(&rig.cx, |b, _| {
        assert_eq!(b.lines()[0].author, "Tester");
        assert!(!ide_gpui::blame::uncommitted(&b.lines()[3]));
    });

    // an edit marks its row uncommitted at once (no popup for it), and the blame comes back after the debounce
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(Position::new(3, 0), window, cx);
        s.insert("edited ".to_owned(), window, cx);
    });
    rig.cx.run_until_parked();
    blame.read_with(&rig.cx, |b, _| {
        assert!(!b.is_fresh());
        assert!(ide_gpui::blame::uncommitted(&b.lines()[3]) && !ide_gpui::blame::uncommitted(&b.lines()[2]));
    });
    rig.cx.update(|_, cx| {
        blame.update(cx, |b, cx| b.open_popup(3, gpui_kit::point(gpui_kit::px(10.), gpui_kit::px(10.)), cx))
    });
    assert!(blame.read_with(&rig.cx, |b, _| b.popup_line().is_none()), "off for an edited line");
    wait(&mut rig, "the blame again", |cx| blame.read_with(cx, |b, _| b.is_fresh()));
    blame.read_with(&rig.cx, |b, _| {
        assert!(ide_gpui::blame::uncommitted(&b.lines()[3]) && !ide_gpui::blame::uncommitted(&b.lines()[4]))
    });

    // a click on a committed row opens the popup with the full message
    rig.cx.update(|_, cx| {
        blame.update(cx, |b, cx| b.open_popup(1, gpui_kit::point(gpui_kit::px(10.), gpui_kit::px(10.)), cx))
    });
    wait(&mut rig, "the message", |cx| {
        blame.read_with(cx, |b, _| b.popup_message().is_some_and(|m| m.contains("first commit")))
    });
}

#[gpui_kit::test]
fn saving_another_file_does_not_blame_this_one_again(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\n"), ("b.txt", b"three\n")]);
    let dir = rig.project();
    git_cli(&dir, &["init", "-q"]);
    for args in [["config", "user.name", "Tester"], ["config", "user.email", "t@example.com"]] {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "first"]);
    rig.trust();
    let a = open(&mut rig, "a.txt");
    let blame = a.read_with(&rig.cx, |v, _| v.blame.clone());
    rig.cx.update(|_, cx| blame.update(cx, |b, cx| b.toggle_annotate(cx)));
    wait(&mut rig, "the blame", |cx| blame.read_with(cx, |b, _| b.is_fresh() && b.lines().len() == 2));

    let file = dir.join("b.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the second tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 2));
    let b = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = b.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("x".to_owned(), window, cx)));
    rig.cx.update(|_, cx| b.update(cx, |v, cx| v.save(cx)));
    wait(&mut rig, "the save", |_| std::fs::read_to_string(dir.join("b.txt")).is_ok_and(|t| t.starts_with('x')));
    rig.cx.run_until_parked();
    assert!(blame.read_with(&rig.cx, |b, _| b.is_fresh()));
}

#[gpui_kit::test]
fn a_right_click_in_the_gutter_offers_annotate_and_adds_no_breakpoint(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree\n")]);
    let view = open(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.run_until_parked();
    let row = state.read_with(&rig.cx, |s, _| s.row_bounds(1)).expect("the row is laid out");
    let at = gpui_kit::point(row.origin.x + gpui_kit::px(6.), row.center().y);
    rig.cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let item = rig.cx.debug_bounds("gutter-menu-0").expect("the gutter menu");
    let breakpoints = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    let file = rig.project().canonicalize().unwrap().join("a.txt");
    assert!(breakpoints.read_with(&rig.cx, |b, _| b.in_file(&file).is_empty()));

    let blame = view.read_with(&rig.cx, |v, _| v.blame.clone());
    assert!(!blame.read_with(&rig.cx, |b, _| b.annotate));
    rig.cx.simulate_click(item.center(), gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    assert!(blame.read_with(&rig.cx, |b, _| b.annotate));
    assert!(rig.cx.debug_bounds("gutter-menu-0").is_none());
}

fn rev(dir: &Path, name: &str) -> String {
    let out = Command::new("git").args(["rev-parse", name]).current_dir(dir).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[gpui_kit::test]
fn the_gutter_menu_goes_back_a_revision_ignores_whitespace_and_ignores_a_commit(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree\nfour\n")]);
    let dir = rig.project();
    git_cli(&dir, &["init", "-q"]);
    for args in [
        ["config", "user.name", "Tester"],
        ["config", "user.email", "t@example.com"],
        ["config", "commit.gpgsign", "false"],
    ] {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "first"]);
    std::fs::write(dir.join("a.txt"), "one\nTWO\nthree\nfour\n").unwrap();
    git_cli(&dir, &["commit", "-q", "-am", "second"]);
    std::fs::write(dir.join("a.txt"), "one\nTWO\n    three\nfour\n").unwrap();
    git_cli(&dir, &["commit", "-q", "-am", "indent"]);
    let (first, second, third) = (rev(&dir, "HEAD~2"), rev(&dir, "HEAD~1"), rev(&dir, "HEAD"));
    rig.trust();
    let view = open(&mut rig, "a.txt");
    let blame = view.read_with(&rig.cx, |v, _| v.blame.clone());
    rig.cx.update(|_, cx| blame.update(cx, |b, cx| b.toggle_annotate(cx)));
    wait(&mut rig, "the blame", |cx| blame.read_with(cx, |b, _| b.is_fresh() && b.lines().len() == 4));
    let commits =
        |rig: &Rig| blame.read_with(&rig.cx, |b, _| b.lines().iter().map(|l| l.commit.clone()).collect::<Vec<_>>());
    // Whitespace is ignored by default: the indented line still belongs to the first commit.
    assert_eq!(commits(&rig), [first.clone(), second.clone(), first.clone(), first.clone()]);

    let at = gpui_kit::point(gpui_kit::px(10.), gpui_kit::px(10.));
    rig.cx.update(|_, cx| blame.update(cx, |b, cx| b.open_menu(1, at, cx)));
    assert_eq!(blame.read_with(&rig.cx, |b, _| b.menu_open()), Some(1));
    rig.cx.update(|_, cx| blame.update(cx, |b, cx| b.run_menu(1, ide_gpui::blame::item::PREVIOUS, at, cx)));
    wait(&mut rig, "the previous revision", |cx| {
        blame.read_with(cx, |b, _| b.revision() == Some(first.as_str()) && b.is_fresh())
    });
    let back = commits(&rig);
    assert_eq!(back[0], first);
    assert!(ide_gpui::blame::uncommitted(&blame.read_with(&rig.cx, |b, _| b.lines()[1].clone())), "{back:?}");

    rig.cx.update(|_, cx| blame.update(cx, |b, cx| b.run_menu(0, ide_gpui::blame::item::CURRENT, at, cx)));
    wait(&mut rig, "the current revision", |cx| blame.read_with(cx, |b, _| b.revision().is_none() && b.is_fresh()));
    assert_eq!(commits(&rig)[1], second);

    rig.cx.update(|_, cx| blame.update(cx, |b, cx| b.run_menu(0, ide_gpui::blame::item::WHITESPACE, at, cx)));
    let third_line = third.clone();
    wait(&mut rig, "whitespace counted", |cx| {
        blame.read_with(cx, |b, _| b.is_fresh() && b.lines().get(2).is_some_and(|l| l.commit == third_line))
    });

    rig.cx.update(|_, cx| blame.update(cx, |b, cx| b.run_menu(1, ide_gpui::blame::item::IGNORE, at, cx)));
    let ignored = dir.join(".git-blame-ignore-revs");
    wait(&mut rig, "the ignore list", |_| std::fs::read_to_string(&ignored).is_ok_and(|t| t.contains(&second)));
    let gone = second.clone();
    wait(&mut rig, "the blame without the ignored commit", |cx| {
        blame.read_with(cx, |b, _| b.is_fresh() && b.lines().get(1).is_some_and(|l| l.commit != gone))
    });

    rig.cx.update(|_, cx| blame.update(cx, |b, cx| b.run_menu(0, ide_gpui::blame::item::CLOSE, at, cx)));
    assert!(!blame.read_with(&rig.cx, |b, _| b.annotate));
}

/// A link of the project to a file of a repository elsewhere is annotated with the history of that file.
#[cfg(unix)]
#[gpui_kit::test]
fn a_linked_file_is_annotated_with_the_history_of_its_target(cx: &mut TestAppContext) {
    let elsewhere = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(elsewhere.path()).unwrap();
    std::fs::write(dir.join("notes.txt"), "one\ntwo\n").unwrap();
    git_cli(&dir, &["init", "-q"]);
    for args in [["config", "user.name", "Target"], ["config", "user.email", "t@example.com"]] {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "notes"]);
    let mut rig = rig_with(cx, &[("a.txt", b"plain\n")]);
    std::os::unix::fs::symlink(dir.join("notes.txt"), rig.project().join("linked.txt")).unwrap();
    rig.trust();
    let view = open(&mut rig, "linked.txt");
    let blame = view.read_with(&rig.cx, |v, _| v.blame.clone());
    rig.cx.update(|_, cx| blame.update(cx, |b, cx| b.toggle_annotate(cx)));
    wait(&mut rig, "the blame", |cx| blame.read_with(cx, |b, _| b.is_fresh()));
    let authors = blame.read_with(&rig.cx, |b, _| b.lines().iter().map(|l| l.author.clone()).collect::<Vec<_>>());
    assert_eq!(authors, ["Target", "Target"]);
}
