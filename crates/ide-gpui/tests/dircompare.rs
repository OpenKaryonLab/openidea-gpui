//! Compare Directories on real folders: the tree of differences, a file's diff, and Copy to Right.

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_gpui::dircompare::status_label;
use ide_gpui::tree::TreeEvent;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

const FILES: &[(&str, &[u8])] = &[
    ("left/same.txt", b"same\n"),
    ("left/b.txt", b"one\nold\nthree\n"),
    ("left/sub/deep.txt", b"deep\n"),
    ("left/only.txt", b"left only\n"),
    ("right/same.txt", b"same\n"),
    ("right/b.txt", b"one\nnew\nthree\n"),
    ("right/sub/deep.txt", b"deep\n"),
    ("right/extra.txt", b"right only\n"),
];

#[gpui_kit::test]
fn two_folders_list_their_differences_and_copy_to_the_right(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, FILES);
    rig.trust();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    let (left, right) = (dir.join("left"), dir.join("right"));

    // The project tree's Compare Directories with the two folders selected.
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let tree_ready = tree.clone();
    rig.until("the tree", |cx| tree_ready.read_with(cx, |t, _| t.visible().iter().any(|r| r.ends_with("right"))));
    let asked: Rc<RefCell<Option<(PathBuf, PathBuf)>>> = Rc::default();
    let seen = asked.clone();
    let _sub = rig.cx.update(|_, cx| {
        cx.subscribe(&tree, move |_, e: &TreeEvent, _| {
            if let TreeEvent::CompareDirectories(l, r) = e {
                *seen.borrow_mut() = Some((l.clone(), r.clone()));
            }
        })
    });
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select_many(vec![left.clone(), right.clone()], cx);
            t.run_command(ide_gpui::tree::cmd::COMPARE_DIRS, window, cx);
        })
    });
    rig.cx.run_until_parked();
    assert_eq!(asked.borrow().clone(), Some((left.clone(), right.clone())));

    let dialog = rig
        .cx
        .update(|window, cx| rig.ws.update(cx, |w, cx| w.compare_directories(left.clone(), right.clone(), window, cx)));
    let probe = dialog.clone();
    rig.until("the comparison", |cx| probe.read_with(cx, |d, _| !d.is_busy() && !d.rows().is_empty()));
    let listed = |rig: &mut common::Rig| -> Vec<(String, &'static str)> {
        dialog.read_with(&rig.cx, |d, _| d.rows().iter().map(|r| (r.path.clone(), status_label(r.status))).collect())
    };
    assert_eq!(
        listed(&mut rig),
        [
            ("b.txt".to_owned(), "Different"),
            ("extra.txt".to_owned(), "Only on the right"),
            ("only.txt".to_owned(), "Only on the left"),
        ],
        "equal files and folders with nothing different are left out"
    );
    assert!(rig.cx.debug_bounds("dircompare-row-2").is_some());

    // A double-click on the changed file shows its diff.
    let at = rig.cx.debug_bounds("dircompare-row-0").unwrap().center();
    rig.cx.simulate_event(gpui_kit::MouseDownEvent {
        position: at,
        button: gpui_kit::MouseButton::Left,
        modifiers: Default::default(),
        click_count: 2,
        first_mouse: false,
    });
    rig.cx.simulate_event(gpui_kit::MouseUpEvent {
        position: at,
        button: gpui_kit::MouseButton::Left,
        modifiers: Default::default(),
        click_count: 2,
    });
    let probe = dialog.clone();
    rig.until("the diff", |cx| probe.read_with(cx, |d, cx| d.diff().is_some_and(|t| t.read(cx).sides().is_some())));
    dialog.read_with(&rig.cx, |d, cx| {
        let sides = d.diff().unwrap().read(cx).sides().unwrap().clone();
        assert_eq!(sides, ("one\nold\nthree\n".to_owned(), "one\nnew\nthree\n".to_owned()));
        assert!(d.can_copy(true) && d.can_copy(false));
    });

    // Copy to Right: the right file takes the left content, and the row goes away.
    let at = rig.cx.debug_bounds("dircompare-to-right").unwrap().center();
    rig.cx.simulate_click(at, Default::default());
    rig.cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(right.join("b.txt")).unwrap(), "one\nnew\nthree\n", "nothing before the answer");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Replace", window, cx)));
    let probe = dialog.clone();
    rig.until("the copy", |cx| probe.read_with(cx, |d, _| !d.is_busy() && d.rows().len() == 2));
    assert_eq!(std::fs::read_to_string(right.join("b.txt")).unwrap(), "one\nold\nthree\n");
    dialog.read_with(&rig.cx, |d, _| assert!(d.diff().is_none(), "the diff of the copied file is closed"));

    // A file only the left has goes to the right with Copy to Right; Copy to Left is not offered for it.
    let only = dialog.read_with(&rig.cx, |d, _| d.rows().iter().position(|r| r.path == "only.txt").unwrap());
    dialog.update(&mut rig.cx, |d, cx| d.select(only, cx));
    dialog.read_with(&rig.cx, |d, _| assert!(d.can_copy(true) && !d.can_copy(false)));
    dialog.update(&mut rig.cx, |d, cx| d.copy(true, cx));
    let probe = dialog.clone();
    rig.until("the second copy", |cx| probe.read_with(cx, |d, _| !d.is_busy() && d.rows().len() == 1));
    assert_eq!(std::fs::read_to_string(right.join("only.txt")).unwrap(), "left only\n");
    assert_eq!(listed(&mut rig), [("extra.txt".to_owned(), "Only on the right")]);
}

#[gpui_kit::test]
fn keys_move_the_selection_and_enter_shows_a_one_sided_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, FILES);
    rig.trust();
    let dir = rig.project();
    let dialog = rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.compare_directories(dir.join("left"), dir.join("right"), window, cx))
    });
    let probe = dialog.clone();
    rig.until("the comparison", |cx| probe.read_with(cx, |d, _| !d.is_busy() && d.rows().len() == 3));
    rig.cx.simulate_keystrokes("down down");
    dialog.read_with(&rig.cx, |d, _| assert_eq!(d.selected(), Some(1)));
    rig.cx.simulate_keystrokes("enter");
    let probe = dialog.clone();
    rig.until("the diff", |cx| probe.read_with(cx, |d, cx| d.diff().is_some_and(|t| t.read(cx).sides().is_some())));
    dialog.read_with(&rig.cx, |d, cx| {
        let sides = d.diff().unwrap().read(cx).sides().unwrap().clone();
        assert_eq!(sides, (String::new(), "right only\n".to_owned()), "extra.txt is only on the right");
    });
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("dircompare-tree").is_none(), "Escape closes the dialog");
}

#[gpui_kit::test]
fn the_preview_shows_the_file_on_disk_that_copy_writes(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, FILES);
    rig.trust();
    let dir = rig.project();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = dir.join("left/b.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("z z");
    rig.cx.run_until_parked();
    let dialog = rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.compare_directories(dir.join("left"), dir.join("right"), window, cx))
    });
    let probe = dialog.clone();
    rig.until("the comparison", |cx| probe.read_with(cx, |d, _| !d.is_busy() && !d.rows().is_empty()));
    dialog.update(&mut rig.cx, |d, cx| d.open_diff(0, cx));
    let probe = dialog.clone();
    rig.until("the diff", |cx| probe.read_with(cx, |d, cx| d.diff().is_some_and(|t| t.read(cx).sides().is_some())));
    dialog.read_with(&rig.cx, |d, cx| {
        assert_eq!(d.diff().unwrap().read(cx).sides().unwrap().0, "one\nold\nthree\n");
    });
}

#[gpui_kit::test]
fn copy_over_a_different_file_asks_before_replacing_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, FILES);
    rig.trust();
    let (left, right) = (rig.project().join("left"), rig.project().join("right"));
    let dialog = rig
        .cx
        .update(|window, cx| rig.ws.update(cx, |w, cx| w.compare_directories(left.clone(), right.clone(), window, cx)));
    let probe = dialog.clone();
    rig.until("the comparison", |cx| probe.read_with(cx, |d, _| !d.is_busy() && !d.rows().is_empty()));
    dialog.update(&mut rig.cx, |d, cx| d.select(0, cx));
    let at = rig.cx.debug_bounds("dircompare-to-right").unwrap().center();
    rig.cx.simulate_click(at, Default::default());
    rig.cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(right.join("b.txt")).unwrap(), "one\nnew\nthree\n", "nothing before the answer");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Replace", window, cx)));
    let probe = dialog.clone();
    rig.until("the copy", |cx| probe.read_with(cx, |d, _| !d.is_busy() && d.rows().len() == 2));
    assert_eq!(std::fs::read_to_string(right.join("b.txt")).unwrap(), "one\nold\nthree\n");
}

#[gpui_kit::test]
fn selected_rows_are_copied_and_deleted_together_and_the_sides_swap(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("left/a.txt", b"left\n"),
            ("left/b.txt", b"left\n"),
            ("left/new/one.txt", b"1\n"),
            ("left/new/two.txt", b"2\n"),
            ("right/a.txt", b"right\n"),
            ("right/b.txt", b"right\n"),
            ("right/old.txt", b"old\n"),
        ],
    );
    rig.trust();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    let (left, right) = (dir.join("left"), dir.join("right"));
    let dialog = rig
        .cx
        .update(|window, cx| rig.ws.update(cx, |w, cx| w.compare_directories(left.clone(), right.clone(), window, cx)));
    let settled = |rig: &mut common::Rig, rows: &[&str]| {
        let probe = dialog.clone();
        rig.until("the comparison", |cx| {
            probe
                .read_with(cx, |d, _| !d.is_busy() && d.rows().iter().map(|r| r.path.as_str()).eq(rows.iter().copied()))
        });
    };
    settled(&mut rig, &["a.txt", "b.txt", "new", "new/one.txt", "new/two.txt", "old.txt"]);

    let click = |rig: &mut common::Rig, what: &'static str, modifiers| {
        let at = rig.cx.debug_bounds(what).unwrap().center();
        rig.cx.simulate_click(at, modifiers);
    };
    let answer = |rig: &mut common::Rig, title: &str, choice: &str| {
        let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
        assert_eq!(overlay.read_with(&rig.cx, |o, _| o.title().map(str::to_owned)).as_deref(), Some(title));
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(choice, window, cx)));
    };
    click(&mut rig, "dircompare-row-0", Default::default());
    click(&mut rig, "dircompare-row-4", gpui_kit::Modifiers::shift());
    click(&mut rig, "dircompare-to-right", Default::default());
    answer(&mut rig, "Replace 2 files on the right?", "Replace");
    settled(&mut rig, &["old.txt"]);
    assert_eq!(std::fs::read_to_string(right.join("b.txt")).unwrap(), "left\n");
    assert_eq!(std::fs::read_to_string(right.join("new/two.txt")).unwrap(), "2\n");

    click(&mut rig, "dircompare-swap", Default::default());
    settled(&mut rig, &["old.txt"]);
    dialog.read_with(&rig.cx, |d, _| {
        assert_eq!((&d.left, &d.right), (&right, &left));
        assert_eq!(status_label(d.rows()[0].status), "Only on the left");
    });
}

/// An uncompressed tar of `files`, gzipped by the system's own tool.
fn tar_gz(at: &std::path::Path, files: &[(&str, &str)]) {
    let source = tempfile::tempdir().unwrap();
    for (name, text) in files {
        std::fs::create_dir_all(source.path().join(name).parent().unwrap()).unwrap();
        std::fs::write(source.path().join(name), text).unwrap();
    }
    let done = std::process::Command::new("tar").arg("-czf").arg(at).arg("-C").arg(source.path()).arg(".").status();
    assert!(done.unwrap().success());
}

#[gpui_kit::test]
fn archives_are_compared_as_read_only_folders(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("readme.txt", b"")]);
    rig.trust();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    let (old, new) = (dir.join("old.tar.gz"), dir.join("new.tar.gz"));
    tar_gz(&old, &[("src/a.txt", "one\n"), ("same.txt", "same\n")]);
    tar_gz(&new, &[("src/a.txt", "two\n"), ("same.txt", "same\n")]);
    let dialog = rig
        .cx
        .update(|window, cx| rig.ws.update(cx, |w, cx| w.compare_directories(old.clone(), new.clone(), window, cx)));
    let probe = dialog.clone();
    rig.until("the comparison", |cx| probe.read_with(cx, |d, _| !d.is_busy() && !d.rows().is_empty()));
    let file = dialog.read_with(&rig.cx, |d, _| {
        let rows: Vec<&str> = d.rows().iter().map(|r| r.path.as_str()).collect();
        assert_eq!(rows, ["src", "src/a.txt"], "{:?}", d.error());
        rows.len() - 1
    });
    dialog.update(&mut rig.cx, |d, cx| d.open_diff(file, cx));
    let probe = dialog.clone();
    rig.until("the diff", |cx| probe.read_with(cx, |d, cx| d.diff().is_some_and(|t| t.read(cx).sides().is_some())));
    dialog.read_with(&rig.cx, |d, cx| {
        assert_eq!(d.diff().unwrap().read(cx).sides().unwrap(), &("one\n".to_owned(), "two\n".to_owned()));
        assert!(!d.can_copy(true) && !d.can_copy(false), "an archive is read-only");
    });
}
