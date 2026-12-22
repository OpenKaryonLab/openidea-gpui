//! A commit diff in a project that is not trusted reads blobs only: no program named in the repository's config runs.

mod common;

use common::rig_prepared;
use gpui_kit::TestAppContext;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

fn git(dir: &Path, args: &[&str]) {
    common::git_cli(dir, args);
}

#[gpui_kit::test]
fn a_restricted_project_shows_a_commit_without_starting_a_program(cx: &mut TestAppContext) {
    let marker = tempfile::tempdir().unwrap().keep();
    let armed = marker.clone();
    let mut rig = rig_prepared(cx, &[], false, move |dir| {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]);
        for (k, v) in [("user.name", "T"), ("user.email", "t@example.com"), ("commit.gpgsign", "false")] {
            git(dir, &["config", k, v]);
        }
        let touch = |name: &str| format!("touch {}/{name}; cat", armed.display());
        git(dir, &["config", "diff.external", &touch("external")]);
        git(dir, &["config", "diff.c.textconv", &touch("textconv")]);
        git(dir, &["config", "core.fsmonitor", &touch("fsmonitor")]);
        std::fs::write(dir.join(".gitattributes"), "*.txt diff=c\n").unwrap();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-qm", "first"]);
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        git(dir, &["commit", "-qam", "second"]);
    });
    rig.cx.run_until_parked();
    assert!(!rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().trusted));

    for entry in std::fs::read_dir(&marker).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    let sides = Rc::new(RefCell::new(None));
    let slot = sides.clone();
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| {
        let task = git.read(cx).read_commit_sides(file, None, "HEAD".into(), cx);
        window.spawn(cx, async move |_| *slot.borrow_mut() = Some(task.await)).detach();
    });
    rig.until("the commit sides", |_| sides.borrow().is_some());
    let (before, after) = sides.borrow_mut().take().unwrap().unwrap();
    assert_eq!((before.as_str(), after.as_str()), ("one\n", "two\n"));
    assert_eq!(std::fs::read_dir(&marker).unwrap().count(), 0, "a program of the repository config ran");
}
