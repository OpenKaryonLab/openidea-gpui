//! Interactively Rebase from Here: the plan dialog and a rebase that stops, against real repositories.

mod common;

use common::{Rig, git_cli, rig};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::git::{Git, RebasePlanDialog, RepoState, action_name};
use ide_host::ops::vcs::commands::GitOperation;
use ide_vcs::{ChangeKind, RebaseAction};
use std::path::{Path, PathBuf};

fn wait(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && done(g)));
}

fn commit(dir: &Path, file: &str, text: &str, subject: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git_cli(dir, &["add", "-A"]);
    git_cli(dir, &["commit", "-qm", subject]);
}

/// A trusted repository with `first` and then `commits` (file, text, subject); the log is loaded.
fn repo(rig: &mut Rig, commits: &[(&str, &str, &str)]) -> (Entity<Git>, PathBuf) {
    let dir = rig.project();
    git_cli(&dir, &["init", "-b", "main"]);
    for args in [["config", "user.name", "Tester"], ["config", "user.email", "t@example.com"]] {
        git_cli(&dir, &args);
    }
    commit(&dir, "a.txt", "a\n", "first");
    for (file, text, subject) in commits {
        commit(&dir, file, text, subject);
    }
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
        probe.read_with(cx, |g, _| g.repo == RepoState::Repo)
    });
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Git, cx));
        git.update(cx, |g, cx| g.load_log(true, cx));
    });
    let count = commits.len() + 1;
    wait(rig, &git, "the log", |g| g.log.len() == count);
    (git, dir)
}

fn subjects(dir: &Path) -> Vec<String> {
    git_cli(dir, &["log", "--format=%s"]).lines().map(str::to_owned).collect()
}

fn id_of(git: &Entity<Git>, rig: &Rig, subject: &str) -> String {
    git.read_with(&rig.cx, |g, _| g.log.iter().find(|c| c.summary == subject).unwrap().id.clone())
}

/// Interactively Rebase from Here on the commit `subject`; the plan dialog.
fn plan(rig: &mut Rig, git: &Entity<Git>, subject: &str) -> Entity<RebasePlanDialog> {
    let id = id_of(git, rig, subject);
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.interactive_rebase(id, window, cx)));
    let probe = git.clone();
    rig.until("the plan dialog", |cx| probe.read_with(cx, |g, _| g.rebase_plan.is_some()));
    git.read_with(&rig.cx, |g, _| g.rebase_plan.clone().unwrap().upgrade().unwrap())
}

fn shape(rig: &Rig, dialog: &Entity<RebasePlanDialog>) -> Vec<(String, &'static str)> {
    dialog
        .read_with(&rig.cx, |d, _| d.rows().iter().map(|r| (r.commit.summary.clone(), action_name(r.action))).collect())
}

fn on(
    rig: &mut Rig,
    dialog: &Entity<RebasePlanDialog>,
    f: impl FnOnce(&mut RebasePlanDialog, &mut gpui_kit::Window, &mut gpui_kit::Context<RebasePlanDialog>),
) {
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| f(d, window, cx)));
}

fn log_subjects(git: &Git) -> Vec<String> {
    git.log.iter().map(|c| c.summary.clone()).collect()
}

#[gpui_kit::test]
fn reordering_and_squashing_two_commits_updates_the_log(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig, &[("b.txt", "b\n", "b"), ("c.txt", "c\n", "c"), ("d.txt", "d\n", "d")]);
    let dialog = plan(&mut rig, &git, "b");
    let pick = |s: &str| (s.to_owned(), "Pick");
    assert_eq!(shape(&rig, &dialog), [pick("b"), pick("c"), pick("d")], "oldest first, all picked");

    on(&mut rig, &dialog, |d, w, cx| d.move_row(2, 1, w, cx));
    on(&mut rig, &dialog, |d, w, cx| d.set_action(RebaseAction::Squash, w, cx));
    assert_eq!(shape(&rig, &dialog), [pick("b"), ("d".into(), "Squash"), pick("c")]);
    assert_eq!(dialog.read_with(&rig.cx, |d, cx| d.message(cx)).as_deref(), Some("b\n\n\nd"), "the combined message");
    on(&mut rig, &dialog, |d, w, cx| d.set_message("b and d", w, cx));
    on(&mut rig, &dialog, |d, w, cx| d.start(w, cx));

    wait(&mut rig, &git, "the rebased log", |g| log_subjects(g) == ["c", "b and d", "first"]);
    assert_eq!(subjects(&dir), ["c", "b and d", "first"]);
    assert_eq!(
        git_cli(&dir, &["show", "--format=", "--name-only", "HEAD~1"]).lines().collect::<Vec<_>>(),
        ["b.txt", "d.txt"]
    );
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let undo = overlay.read_with(&rig.cx, |o, _| o.log().iter().any(|e| e.actions.iter().any(|a| a.0 == "Undo")));
    assert!(undo, "the notice offers Undo");
}

#[gpui_kit::test]
fn reword_changes_the_message_and_autosquash_folds_fixups(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) =
        repo(&mut rig, &[("b.txt", "b\n", "feat"), ("c.txt", "c\n", "other"), ("b.txt", "b2\n", "fixup! feat")]);
    let dialog = plan(&mut rig, &git, "feat");
    on(&mut rig, &dialog, |d, w, cx| d.set_autosquash(true, w, cx));
    let shown = shape(&rig, &dialog);
    assert_eq!(shown, [("feat".into(), "Pick"), ("fixup! feat".into(), "Fixup"), ("other".into(), "Pick")]);
    on(&mut rig, &dialog, |d, w, cx| d.select(2, w, cx));
    on(&mut rig, &dialog, |d, w, cx| d.set_action(RebaseAction::Reword, w, cx));
    on(&mut rig, &dialog, |d, w, cx| d.set_message("", w, cx));
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.problem()), Some("Enter a commit message"));
    on(&mut rig, &dialog, |d, w, cx| d.set_message("other, reworded", w, cx));
    on(&mut rig, &dialog, |d, w, cx| d.start(w, cx));

    wait(&mut rig, &git, "the reworded log", |g| log_subjects(g) == ["other, reworded", "feat", "first"]);
    assert_eq!(git_cli(&dir, &["show", "HEAD~1:b.txt"]), "b2\n", "the fixup is in feat");
}

#[gpui_kit::test]
fn a_conflict_stops_the_rebase_and_continue_finishes_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig, &[("a.txt", "a\nx\n", "x"), ("a.txt", "a\nx\ny\n", "y")]);
    let dialog = plan(&mut rig, &git, "x");
    on(&mut rig, &dialog, |d, w, cx| d.set_action(RebaseAction::Drop, w, cx));
    on(&mut rig, &dialog, |d, w, cx| d.start(w, cx));

    let conflicted =
        |g: &Git| g.changes.iter().any(|c| c.rel_path == "a.txt" && c.unstaged == Some(ChangeKind::Conflicted));
    wait(&mut rig, &git, "the conflict", |g| g.rebasing() && conflicted(g));
    assert!(std::fs::read_to_string(dir.join("a.txt")).unwrap().contains("<<<<<<<"));

    std::fs::write(dir.join("a.txt"), "a\ny\n").unwrap();
    git_cli(&dir, &["add", "a.txt"]);
    git.update(&mut rig.cx, |g, cx| g.refresh(cx));
    wait(&mut rig, &git, "the resolution", |g| !conflicted(g));
    git.update(&mut rig.cx, |g, cx| g.rebase_step(GitOperation::Continue, cx));
    wait(&mut rig, &git, "the finished rebase", |g| !g.rebasing() && log_subjects(g) == ["y", "first"]);
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a\ny\n");
}

#[gpui_kit::test]
fn edit_stops_after_the_commit_and_abort_goes_back(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig, &[("b.txt", "b\n", "b"), ("c.txt", "c\n", "c")]);
    let head = git_cli(&dir, &["rev-parse", "HEAD"]);
    let dialog = plan(&mut rig, &git, "b");
    on(&mut rig, &dialog, |d, w, cx| d.set_action(RebaseAction::Edit, w, cx));
    on(&mut rig, &dialog, |d, w, cx| d.start(w, cx));
    wait(&mut rig, &git, "the stop", |g| g.rebasing());
    assert_eq!(subjects(&dir), ["b", "first"], "stopped after b");

    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let abort = || GitOperation::Abort { expected: None, expected_rebase: None };
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.confirm_rebase_step(abort(), window, cx)));
    overlay.read_with(&rig.cx, |o, _| assert_eq!(o.labels(), ["Abort Rebase", "Cancel"]));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));
    rig.cx.run_until_parked();
    assert!(git.read_with(&rig.cx, |g, _| g.rebasing()), "Cancel keeps the rebase");
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.confirm_rebase_step(abort(), window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Abort Rebase", window, cx)));
    wait(&mut rig, &git, "the abort", |g| !g.rebasing());
    assert_eq!(git_cli(&dir, &["rev-parse", "HEAD"]), head);
}

#[gpui_kit::test]
fn the_plan_follows_keys_and_drag_and_drop(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir) = repo(&mut rig, &[("b.txt", "b\n", "b"), ("c.txt", "c\n", "c"), ("d.txt", "d\n", "d")]);
    let dialog = plan(&mut rig, &git, "b");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("down alt-down f");
    let pick = |s: &str| (s.to_owned(), "Pick");
    assert_eq!(shape(&rig, &dialog), [pick("b"), pick("d"), ("c".into(), "Fixup")]);
    rig.cx.simulate_keystrokes("up up d");
    assert_eq!(shape(&rig, &dialog)[0], ("b".into(), "Drop"));
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.problem()), None);

    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let from = rig.cx.debug_bounds("plan-row-2").expect("row c").center();
    let to = rig.cx.debug_bounds("plan-row-0").expect("row b").center();
    rig.cx.simulate_mouse_down(from, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
    rig.cx.simulate_mouse_move(
        gpui_kit::point(from.x, from.y - gpui_kit::px(10.)),
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    rig.cx.simulate_mouse_move(to, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
    rig.cx.simulate_mouse_up(to, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(shape(&rig, &dialog), [("c".into(), "Fixup"), ("b".into(), "Drop"), pick("d")], "c dragged to the top");
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.problem()), Some("The first commit cannot be squashed or fixed up"));
}
