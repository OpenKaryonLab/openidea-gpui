//! Worktrees of the Git window and New Worktree from the branch menu, against real repositories.

mod common;

use common::{Rig, git_cli, rig};
use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext};
use ide_gpui::git::{Git, RepoState};
use ide_gpui::workspace::Workspace;
use std::path::PathBuf;

fn wait(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && done(g)));
}

/// A trusted repository on `main` with branch `topic`.
fn repo(rig: &mut Rig) -> (Entity<Git>, PathBuf) {
    let dir = rig.project();
    git_cli(&dir, &["init", "-b", "main"]);
    for args in [["config", "user.name", "Tester"], ["config", "user.email", "t@example.com"]] {
        git_cli(&dir, &args);
    }
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-m", "first"]);
    git_cli(&dir, &["branch", "topic"]);
    rig.trust();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    let probe = git.clone();
    rig.until("the repository", |cx| {
        probe.update(cx, |g, cx| g.sync(cx));
        probe.update(cx, |g, cx| {
            if g.repo != RepoState::Repo && g.busy.is_none() {
                g.refresh(cx)
            }
        });
        probe.read_with(cx, |g, _| g.repo == RepoState::Repo && g.branches.iter().any(|b| b.name == "topic"))
    });
    (git, dir)
}

fn branch(git: &Entity<Git>, rig: &Rig, name: &str) -> ide_vcs::Branch {
    git.read_with(&rig.cx, |g, _| g.branches.iter().find(|b| b.name == name).cloned().unwrap())
}

#[gpui_kit::test]
fn new_worktree_from_the_branch_menu_lists_and_opens_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let topic = branch(&git, &rig, "topic");
    let rows = ide_gpui::git::branch_menu_rows(&topic, Some("main"), false);
    assert!(rows.iter().any(
        |r| matches!(r, ide_gpui::ctxpop::Row::Item { label, .. } if label.contains("New Worktree from 'topic'"))
    ));

    let dialog = rig.cx.update(|window, cx| ide_gpui::git::open_new_worktree(git.clone(), topic.clone(), window, cx));
    let location = dialog.read_with(&rig.cx, |d, cx| d.location(cx));
    assert_eq!(PathBuf::from(&location), dir.parent().unwrap().join("project-topic"));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.create(true, window, cx)));
    let path = PathBuf::from(location);
    wait(&mut rig, &git, "the worktree", |g| g.worktrees.len() == 2);
    assert_eq!(git_cli(&path, &["branch", "--show-current"]).trim(), "topic");
    let opened = path.clone();
    rig.until("the worktree's window", |cx| cx.update(|_, cx| Workspace::find_containing(&opened, cx).is_some()));

    // The branch is checked out there now: a second worktree of it gets a new branch, and a taken one is refused.
    let main = branch(&git, &rig, "main");
    let dialog = rig.cx.update(|window, cx| ide_gpui::git::open_new_worktree(git.clone(), main, window, cx));
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_create_branch(true, "topic", window, cx);
            d.create(false, window, cx);
        })
    });
    assert_eq!(
        dialog.read_with(&rig.cx, |d, _| d.error().map(str::to_owned)).as_deref(),
        Some("Branch 'topic' already exists")
    );
}

#[gpui_kit::test]
fn a_locked_worktree_is_removed_only_once_unlocked_and_after_asking(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let path = dir.parent().unwrap().join("wt-topic");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.add_worktree(path.clone(), "topic".into(), None, false, cx)));
    wait(&mut rig, &git, "the worktree", |g| g.worktrees.len() == 2);
    let tree = |rig: &Rig| git.read_with(&rig.cx, |g, _| g.worktrees.iter().find(|w| !w.main).cloned().unwrap());

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.set_worktree_locked(path.clone(), true, cx)));
    wait(&mut rig, &git, "the lock", |g| g.worktrees.iter().any(|w| w.locked));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let locked = tree(&rig);
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.confirm_remove_worktree(locked, window, cx)));
    assert!(overlay.read_with(&rig.cx, |o, _| o.labels()).is_empty(), "no confirmation for a locked worktree");
    assert!(path.is_dir());

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.set_worktree_locked(path.clone(), false, cx)));
    wait(&mut rig, &git, "the unlock", |g| g.worktrees.iter().all(|w| !w.locked));
    let unlocked = tree(&rig);
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.confirm_remove_worktree(unlocked.clone(), window, cx)));
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.labels()), ["Remove", "Cancel"]);
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));
    assert!(path.is_dir(), "Cancel keeps it");

    // A change in the worktree: Remove fails and offers Force Remove.
    std::fs::write(path.join("a.txt"), "changed\n").unwrap();
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.confirm_remove_worktree(unlocked, window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Remove", window, cx)));
    let probe = overlay.clone();
    rig.until("Force Remove", |cx| probe.read_with(cx, |o, _| o.labels().contains(&"Force Remove")));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Force Remove", window, cx)));
    wait(&mut rig, &git, "the removal", |g| g.worktrees.len() == 1);
    assert!(!path.exists(), "the folder is deleted");
}

#[gpui_kit::test]
fn prune_forgets_a_worktree_whose_folder_is_gone(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let path = dir.parent().unwrap().join("wt-gone");
    git_cli(&dir, &["worktree", "add", path.to_str().unwrap(), "topic"]);
    std::fs::remove_dir_all(&path).unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.show_worktrees(cx)));
    wait(&mut rig, &git, "the prunable worktree", |g| g.worktrees_shown && g.worktrees.iter().any(|w| w.prunable));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.confirm_prune_worktrees(window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Prune", window, cx)));
    wait(&mut rig, &git, "the prune", |g| g.worktrees.len() == 1);
    assert_eq!(git_cli(&dir, &["worktree", "list"]).lines().count(), 1);
}

#[gpui_kit::test]
fn new_worktree_sees_a_branch_checked_out_elsewhere_without_the_worktrees_tab(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let elsewhere = dir.parent().unwrap().join("elsewhere");
    git_cli(&dir, &["worktree", "add", "-q", elsewhere.to_str().unwrap(), "topic"]);
    let topic = branch(&git, &rig, "topic");
    assert!(git.read_with(&rig.cx, |g, _| g.worktrees.is_empty()), "the Worktrees tab was never opened");
    let dialog = rig.cx.update(|window, cx| ide_gpui::git::open_new_worktree(git.clone(), topic, window, cx));
    rig.until("a new branch for the taken one", |cx| dialog.read_with(cx, |d, _| d.creates_branch()));
    let location = dialog.read_with(&rig.cx, |d, cx| d.location(cx));
    assert_eq!(PathBuf::from(location), dir.parent().unwrap().join("project-topic-worktree"));
}

#[gpui_kit::test]
fn the_menu_of_a_worktree_copies_its_name_branch_and_path(cx: &mut TestAppContext) {
    use ide_gpui::workspace::ToolId;
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let path = dir.parent().unwrap().join("wt-topic");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.add_worktree(path.clone(), "topic".into(), None, false, cx)));
    wait(&mut rig, &git, "the worktree", |g| g.worktrees.len() == 2);
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Git, cx));
        git.update(cx, |g, cx| g.show_worktrees(cx));
    });
    rig.cx.run_until_parked();
    let row = git.read_with(&rig.cx, |g, _| g.worktrees.iter().position(|w| !w.main).unwrap());
    let row: &'static str = format!("git-worktree-{row}").leak();
    let shown = git.read_with(&rig.cx, |g, _| g.worktrees.iter().find(|w| !w.main).unwrap().path.display().to_string());
    for (item, copied) in
        [("git-worktree-menu-0", "wt-topic"), ("git-worktree-menu-1", "topic"), ("git-worktree-menu-2", &shown)]
    {
        let at = rig.cx.debug_bounds(row).expect("the row").center();
        rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        rig.cx.run_until_parked();
        let at = rig.cx.debug_bounds(item).unwrap_or_else(|| panic!("no {item}")).center();
        rig.cx.simulate_click(at, Modifiers::none());
        let text = rig.cx.update(|_, cx| cx.read_from_clipboard()).and_then(|c| c.text());
        assert_eq!(text.as_deref(), Some(copied));
        rig.cx.run_until_parked();
        assert!(rig.cx.debug_bounds(item).is_none(), "a choice closes the menu");
    }
}
