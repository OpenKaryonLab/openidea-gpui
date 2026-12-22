//! Compare with Branch or Revision on a real repository: the files that differ, their diff, and Get.

mod common;

use common::{Rig, git_cli, rig_with};
use gpui_kit::{Modifiers, TestAppContext};
use ide_gpui::menus::GitCompareWithRevision;
use std::path::PathBuf;

/// `release` holds four files; the branch checked out changed, moved and dropped some and added one.
fn repo(cx: &mut TestAppContext) -> (Rig, PathBuf) {
    let files: &[(&str, &[u8])] = &[
        ("src/edited.txt", b"one\ntwo\nthree\n"),
        ("src/gone.txt", b"gone\n"),
        ("src/old.txt", b"a file\nthat moves\nto another name\n"),
        ("src/same.txt", b"same\n"),
    ];
    let mut rig = rig_with(cx, files);
    rig.trust();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.name", "Tester"],
        &["config", "user.email", "t@example.com"],
        &["config", "commit.gpgsign", "false"],
        &["add", "src"],
        &["commit", "-qm", "release"],
        &["branch", "release"],
        &["rm", "-q", "src/gone.txt"],
        &["mv", "src/old.txt", "src/renamed.txt"],
    ] {
        git_cli(&dir, args);
    }
    std::fs::write(dir.join("src/edited.txt"), "one\n2\nthree\n").unwrap();
    std::fs::write(dir.join("src/added.txt"), "added\n").unwrap();
    git_cli(&dir, &["add", "src"]);
    git_cli(&dir, &["commit", "-qm", "work"]);
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    rig.until("the branch", |cx| git.read_with(cx, |g, _| g.busy.is_none() && g.branch_name() == Some("main")));
    (rig, dir)
}

#[gpui_kit::test]
fn files_of_a_branch_are_compared_and_taken_from_it(cx: &mut TestAppContext) {
    let (mut rig, dir) = repo(cx);
    let src = dir.join("src");
    let dialog =
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.compare_with_revision(vec![src.clone()], window, cx)));
    let probe = dialog.clone();
    rig.until("the branches", |cx| probe.read_with(cx, |d, cx| d.choices(cx).len() == 2));

    // The typed text narrows the list; Enter takes the highlighted branch.
    rig.cx.simulate_input("rel");
    assert_eq!(dialog.read_with(&rig.cx, |d, cx| d.choices(cx)), ["release"]);
    rig.cx.simulate_keystrokes("enter");
    let probe = dialog.clone();
    rig.until("the comparison", |cx| probe.read_with(cx, |d, _| !d.is_busy() && !d.rows().is_empty()));
    let listed = |rig: &Rig| -> Vec<String> {
        dialog.read_with(&rig.cx, |d, _| d.rows().iter().map(|r| r.change.path.clone()).collect())
    };
    assert_eq!(listed(&rig), ["src/added.txt", "src/edited.txt", "src/gone.txt", "src/renamed.txt"]);
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.compared().map(str::to_owned)).as_deref(), Some("release"));

    let row = |rig: &mut Rig, i: &'static str, modifiers: Modifiers| {
        rig.cx.run_until_parked();
        let at = rig.cx.debug_bounds(i).expect("the row").center();
        rig.cx.simulate_click(at, modifiers);
    };
    row(&mut rig, "branchcompare-row-1", Modifiers::default());
    let probe = dialog.clone();
    rig.until("the diff", |cx| {
        probe.read_with(cx, |d, cx| {
            d.diff().and_then(|t| t.read(cx).sides().cloned())
                == Some(("one\ntwo\nthree\n".to_owned(), "one\n2\nthree\n".to_owned()))
        })
    });

    // Get with the changed, the deleted and the renamed file selected; Cancel first.
    row(&mut rig, "branchcompare-row-3", Modifiers::shift());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    for answer in ["Cancel", "Get"] {
        let at = rig.cx.debug_bounds("branchcompare-get").unwrap().center();
        rig.cx.simulate_click(at, Modifiers::default());
        assert_eq!(
            overlay.read_with(&rig.cx, |o, _| o.title().map(str::to_owned)).as_deref(),
            Some("Get from Revision")
        );
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(answer, window, cx)));
        rig.cx.run_until_parked();
        if answer == "Cancel" {
            assert!(!src.join("gone.txt").exists());
        }
    }
    let probe = dialog.clone();
    rig.until("the comparison after Get", |cx| probe.read_with(cx, |d, _| !d.is_busy() && d.rows().len() == 1));
    assert_eq!(listed(&rig), ["src/added.txt"], "the file that was not selected still differs");
    assert_eq!(std::fs::read_to_string(src.join("edited.txt")).unwrap(), "one\ntwo\nthree\n");
    assert_eq!(std::fs::read_to_string(src.join("gone.txt")).unwrap(), "gone\n");
    assert!(src.join("old.txt").exists() && !src.join("renamed.txt").exists(), "a renamed file goes back");
}

#[gpui_kit::test]
fn the_file_in_the_editor_is_compared_with_a_typed_revision(cx: &mut TestAppContext) {
    let (mut rig, dir) = repo(cx);
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.open_file(dir.join("src/edited.txt"), None, window, cx));
    });
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.until("the editor", |cx| editors.read_with(cx, |a, _| a.active().is_some()));
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(GitCompareWithRevision);
    rig.until("the dialog", |cx| cx.debug_bounds("branchcompare-revision").is_some());
    rig.cx.simulate_input("nowhere");
    rig.cx.simulate_keystrokes("enter");
    rig.until("the error", |cx| cx.debug_bounds("branchcompare-status").is_some());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("branchcompare-row-0").is_none());
}
