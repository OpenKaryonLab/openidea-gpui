//! Git through a real host and temporary repositories: changes, commit, revert, hunks, branches, remotes, log.

mod common;

use common::{Rig, git_cli, git_cli_env, git_conflict, rig};
use gpui_kit::{Entity, Focusable as _, Modifiers, MouseButton, TestAppContext};
use ide_gpui::git::{Git, RepoState};
use std::path::Path;

fn model(rig: &Rig) -> Entity<Git> {
    rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone())
}

fn wait(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && done(g)));
}

fn refresh(rig: &mut Rig, git: &Entity<Git>) {
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
}

/// A trusted project turned into a repository with one commit of a 40 line file.
fn repo(rig: &mut Rig) -> (Entity<Git>, std::path::PathBuf) {
    rig.trust();
    let git = model(rig);
    wait(rig, &git, "the repository state", |g| g.repo == RepoState::NotRepo);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.init_repository(cx)));
    wait(rig, &git, "init", |g| g.repo == RepoState::Repo);
    let dir = rig.project();
    for args in [
        ["config", "user.name", "Tester"],
        ["config", "user.email", "t@example.com"],
        ["config", "commit.gpgsign", "false"],
    ] {
        git_cli(&dir, &args);
    }
    let text: String = (1..=40).map(|i| format!("line {i}\n")).collect();
    std::fs::write(dir.join("a.txt"), text).unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-m", "first"]);
    refresh(rig, &git);
    wait(rig, &git, "a clean tree", |g| g.changes.is_empty() && g.branch_name().is_some());
    (git, dir)
}

#[gpui_kit::test]
fn a_plain_folder_offers_init(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let git = model(&rig);
    wait(&mut rig, &git, "not a repository", |g| g.repo == RepoState::NotRepo);
    rig.trust();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.init_repository(cx)));
    wait(&mut rig, &git, "init", |g| g.repo == RepoState::Repo);
    assert!(rig.project().join(".git").exists());
}

#[gpui_kit::test]
fn stage_unstage_and_commit(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
    std::fs::write(dir.join("new.txt"), "new\n").unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "two changes", |g| g.unstaged().len() == 1 && g.untracked().len() == 1);

    let (a, new) = (dir.join("a.txt"), dir.join("new.txt"));
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.stage(vec![a.clone(), new.clone()], cx)));
    wait(&mut rig, &git, "staged", |g| g.staged().len() == 2);
    assert!(git_cli(&dir, &["status", "--porcelain"]).contains("M  a.txt"));
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.unstage(vec![new.clone()], cx)));
    wait(&mut rig, &git, "unstaged", |g| g.staged().len() == 1 && g.untracked().len() == 1);
    assert!(git_cli(&dir, &["status", "--porcelain"]).contains("?? new.txt"));

    git.read_with(&rig.cx, |g, _| {
        assert_eq!(g.commit_block("", false), Some("Enter a commit message"));
        assert_eq!(g.commit_block("m", false), None);
    });
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.commit("second".into(), false, cx)));
    wait(&mut rig, &git, "committed", |g| g.staged().is_empty() && g.output.is_empty());
    assert!(git_cli(&dir, &["log", "--format=%s"]).starts_with("second"));
    git.read_with(&rig.cx, |g, _| assert_eq!(g.commit_block("m", false), Some("Nothing is staged")));
    assert!(git_cli(&dir, &["status", "--porcelain"]).contains("?? new.txt"));

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.stage(vec![new.clone()], cx)));
    wait(&mut rig, &git, "staged", |g| g.staged().len() == 1);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.commit("third".into(), true, cx)));
    wait(&mut rig, &git, "amended", |g| g.staged().is_empty());
    assert_eq!(git_cli(&dir, &["log", "--format=%s"]).lines().collect::<Vec<_>>(), ["third", "first"]);
}

#[gpui_kit::test]
fn a_commit_closes_the_diff_of_a_file_it_leaves_without_changes(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&a, "changed\n").unwrap();
    std::fs::write(&b, "new\n").unwrap();
    git_cli(&dir, &["add", "b.txt"]);
    refresh(&mut rig, &git);
    // A status read before the `add` has both changes too, but nothing to commit.
    wait(&mut rig, &git, "two changes", |g| g.changes.len() == 2 && g.staged().len() == 1);
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(a.clone(), cx)));

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.commit("the other file".into(), false, cx)));
    wait(&mut rig, &git, "the first commit", |g| g.changes.len() == 1);
    rig.cx.run_until_parked();
    assert!(editors.read_with(&rig.cx, |e, _| e.diff_tab().is_some()), "a.txt still has its change");

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.stage(vec![a.clone()], cx)));
    wait(&mut rig, &git, "staged", |g| g.staged().len() == 1);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.commit("this file".into(), false, cx)));
    rig.until("the diff closes", |cx| editors.read_with(cx, |e, _| e.diff_tab().is_none()));
}

#[gpui_kit::test]
fn an_error_from_a_refresh_goes_away_with_the_next_good_refresh(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let index = dir.join(".git").join("index");
    let good = std::fs::read(&index).unwrap();
    std::fs::write(&index, b"not an index").unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the error", |g| !g.output.is_empty());
    std::fs::write(&index, good).unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the error gone", |g| g.output.is_empty());
}

#[gpui_kit::test]
fn a_failing_hook_is_shown_in_full(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let hook = dir.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\necho 'hook says no: line one'\necho 'hook says no: line two' >&2\nexit 1\n")
        .unwrap();
    common::make_executable(&hook);
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "untracked", |g| g.untracked().len() == 1);
    let b = dir.join("b.txt");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.stage(vec![b], cx)));
    wait(&mut rig, &git, "staged", |g| g.staged().len() == 1);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.commit("nope".into(), false, cx)));
    wait(&mut rig, &git, "the error", |g| !g.output.is_empty());
    git.read_with(&rig.cx, |g, _| {
        assert!(
            g.output.contains("hook says no: line one") && g.output.contains("hook says no: line two"),
            "{}",
            g.output
        );
        assert_eq!(g.staged().len(), 1);
    });
}

#[gpui_kit::test]
fn revert_asks_first_and_cancel_keeps_the_file(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "precious\n").unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "a change", |g| g.unstaged().len() == 1);
    let a = dir.join("a.txt");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());

    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.confirm_revert(a.clone(), window, cx)));
    overlay.read_with(&rig.cx, |o, _| {
        assert!(o.title().is_some_and(|t| t.contains("a.txt")), "{:?}", o.title());
        assert_eq!(o.labels(), ["Revert", "Cancel"]);
    });
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "precious\n");

    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.confirm_revert(a.clone(), window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Revert", window, cx)));
    wait(&mut rig, &git, "the revert", |g| g.changes.is_empty());
    assert!(std::fs::read_to_string(&a).unwrap().starts_with("line 1\n"));
}

#[gpui_kit::test]
fn one_hunk_can_be_staged(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let text: String = (1..=40)
        .map(|i| match i {
            2 => "TWO\n".to_owned(),
            38 => "THIRTY-EIGHT\n".to_owned(),
            _ => format!("line {i}\n"),
        })
        .collect();
    std::fs::write(dir.join("a.txt"), &text).unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "a change", |g| g.unstaged().len() == 1);
    let a = git.read_with(&rig.cx, |g, _| g.changes[0].path.0.clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.show_file(a.clone(), false, cx)));
    wait(&mut rig, &git, "two hunks", |g| g.diff.as_ref().is_some_and(|d| d.hunks.len() == 2));
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.stage_hunk(0, cx)));
    wait(&mut rig, &git, "one staged hunk", |g| g.staged().len() == 1);
    let cached = git_cli(&dir, &["diff", "--cached"]);
    assert!(cached.contains("+TWO") && !cached.contains("THIRTY-EIGHT"), "{cached}");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), text);
    let rest = git_cli(&dir, &["diff"]);
    assert!(rest.contains("+THIRTY-EIGHT") && !rest.contains("+TWO"), "{rest}");
}

#[gpui_kit::test]
fn branches_checkout_create_and_a_blocked_checkout(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.create_branch("feature".into(), cx)));
    wait(&mut rig, &git, "the new branch", |g| g.branch_name() == Some("feature"));
    assert_eq!(git_cli(&dir, &["branch", "--show-current"]).trim(), "feature");
    git.read_with(&rig.cx, |g, _| assert!(g.branches.iter().any(|b| b.name == base && !b.remote)));

    std::fs::write(dir.join("a.txt"), "feature version\n").unwrap();
    git_cli(&dir, &["commit", "-am", "on feature"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.checkout(base.clone(), cx)));
    wait(&mut rig, &git, "back on the base", |g| g.branch_name() == Some(base.as_str()));

    // a local edit of a file that differs between the branches blocks the switch
    std::fs::write(dir.join("a.txt"), "unsaved work\n").unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.checkout("feature".into(), cx)));
    wait(&mut rig, &git, "the message", |g| !g.output.is_empty());
    git.read_with(&rig.cx, |g, _| {
        assert!(g.output.contains("a.txt") && g.output.contains("Nothing was changed"), "{}", g.output);
        assert_eq!(g.branch_name(), Some(base.as_str()));
    });
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "unsaved work\n");
}

#[gpui_kit::test]
fn push_goes_to_a_local_bare_repository_and_only_on_request(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    rig.cx.run_until_parked();
    assert!(git_cli(&bare, &["branch", "--list"]).trim().is_empty());

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.push(cx)));
    wait(&mut rig, &git, "the push", |g| g.info.as_ref().is_some_and(|i| i.upstream.is_some()));
    git.read_with(&rig.cx, |g, _| assert!(g.output.is_empty(), "{}", g.output));
    assert_eq!(git_cli(&bare, &["log", "--format=%s", "-1", "--all"]).trim(), "first");

    std::fs::write(dir.join("c.txt"), "c\n").unwrap();
    git_cli(&dir, &["add", "c.txt"]);
    git_cli(&dir, &["commit", "-m", "second"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.push(cx)));
    wait(&mut rig, &git, "the second push", |g| g.info.as_ref().is_some_and(|i| i.ahead == 0));
    assert_eq!(git_cli(&bare, &["log", "--format=%s", "-1", "--all"]).trim(), "second");

    // a rewritten history is rejected, never forced
    git_cli(&dir, &["commit", "--amend", "-m", "rewritten"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.push(cx)));
    wait(&mut rig, &git, "the rejection", |g| !g.output.is_empty());
    assert_eq!(git_cli(&bare, &["log", "--format=%s", "-1", "--all"]).trim(), "second");
}

#[gpui_kit::test]
fn the_log_pages_and_a_commit_lists_its_files(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("n.txt"), "start\n").unwrap();
    git_cli(&dir, &["add", "n.txt"]);
    for i in 0..55 {
        std::fs::write(dir.join("n.txt"), format!("{i}\n")).unwrap();
        git_cli(&dir, &["commit", "-qam", &format!("c{i}")]);
    }
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.load_log(true, cx)));
    wait(&mut rig, &git, "the first page", |g| g.log.len() == 50 && g.log_more);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.load_log(false, cx)));
    wait(&mut rig, &git, "the second page", |g| g.log.len() == 56 && !g.log_more);
    let (id, subject) = git.read_with(&rig.cx, |g, _| (g.log[0].id.clone(), g.log[0].summary.clone()));
    assert_eq!(subject, "c54");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.show_commit(id, cx)));
    wait(&mut rig, &git, "the commit files", |g| g.commit_files.len() == 1);
}

#[gpui_kit::test]
fn a_long_commit_message_scrolls_inside_the_details_pane(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
    let message: String = (0..80).map(|i| format!("body line {i}\n")).collect();
    git_cli(&dir, &["commit", "-qam", &format!("subject\n\n{message}")]);
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| {
            w.show_tool(ide_gpui::workspace::ToolId::Git, cx);
            w.git_bar().update(cx, |b, cx| b.toggle(cx));
        });
        git.update(cx, |g, cx| g.load_log(true, cx));
    });
    wait(&mut rig, &git, "the log", |g| !g.log.is_empty());
    let id = git.read_with(&rig.cx, |g, _| g.log[0].id.clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.show_commit(id, cx)));
    wait(&mut rig, &git, "the files", |g| !g.commit_files.is_empty());
    rig.cx.run_until_parked();
    let bounds = rig.cx.debug_bounds("git-details-message").expect("the message is shown");
    assert!(bounds.size.height <= gpui_kit::px(160.), "a scrolled box, not 80 lines: {:?}", bounds.size);
}

#[gpui_kit::test]
fn changes_made_outside_show_up_on_their_own(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("out.txt"), "x\n").unwrap();
    git_cli(&dir, &["add", "out.txt"]);
    wait(&mut rig, &git, "the staged file", |g| g.staged().len() == 1);
}

#[gpui_kit::test]
fn the_tool_window_and_branch_popup_render(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "x\n").unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "a change", |g| g.unstaged().len() == 1);
    let a = git.read_with(&rig.cx, |g, _| g.changes[0].path.0.clone());
    rig.cx.update(|_, cx| {
        git.update(cx, |g, cx| {
            g.show_file(a.clone(), false, cx);
            g.load_log(true, cx);
        });
        rig.ws.update(cx, |w, cx| {
            w.show_tool(ide_gpui::workspace::ToolId::Git, cx);
            w.git_bar().update(cx, |b, cx| b.toggle(cx));
        });
    });
    wait(&mut rig, &git, "the diff and log", |g| g.diff.is_some() && !g.log.is_empty());
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).is_open()));
}

#[gpui_kit::test]
fn the_log_has_a_graph_loads_pages_on_scroll_and_filters(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    std::fs::write(dir.join("s.txt"), "s\n").unwrap();
    git_cli(&dir, &["add", "s.txt"]);
    git_cli(&dir, &["commit", "-qm", "on side"]);
    git_cli(&dir, &["checkout", "-q", "-"]);
    std::fs::write(dir.join("m.txt"), "m\n").unwrap();
    git_cli(&dir, &["add", "m.txt"]);
    git_cli(&dir, &["commit", "-qm", "on main"]);
    git_cli(&dir, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
    for i in 0..60 {
        std::fs::write(dir.join("n.txt"), format!("{i}\n")).unwrap();
        git_cli(&dir, &["add", "n.txt"]);
        git_cli(&dir, &["commit", "-qm", &format!("c{i}")]);
    }
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Git, cx));
        git.update(cx, |g, cx| g.load_log(true, cx));
    });
    wait(&mut rig, &git, "the first page and its graph", |g| g.log.len() == 50 && g.graph.len() == 50);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.log_panel());
    // The scroll handle defers scrolling until the next frame. Request it explicitly
    // so that loading the next page does not rely on another Git update.
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, _| p.scroll_to_row(49));
        window.refresh();
    });
    rig.cx.run_until_parked();
    wait(&mut rig, &git, "the next page from the scroll", |g| g.log.len() > 50 && g.graph.len() == g.log.len());
    git.read_with(&rig.cx, |g, _| {
        assert_eq!(g.log.len(), 64);
        assert!(g.graph.iter().any(|r| r.width > 1), "the merge opens a second lane");
    });

    let mut filter = git.read_with(&rig.cx, |g, _| g.filter.clone());
    filter.text = "on side".into();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.set_filter(filter, cx)));
    wait(&mut rig, &git, "the filtered log", |g| g.log.len() == 1 && g.graph.len() == 1);
    let id = git.read_with(&rig.cx, |g, _| g.log[0].id.clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.show_commit(id, cx)));
    wait(&mut rig, &git, "the changed files", |g| g.commit_files.len() == 1);
    git.read_with(&rig.cx, |g, _| assert_eq!(g.commit_files[0].path, "s.txt"));
}

#[gpui_kit::test]
fn the_commit_menu_cherry_picks_and_a_hard_reset_asks_first(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    std::fs::write(dir.join("s.txt"), "s\n").unwrap();
    git_cli(&dir, &["add", "s.txt"]);
    git_cli(&dir, &["commit", "-qm", "on side"]);
    let side = git_cli(&dir, &["rev-parse", "HEAD"]).trim().to_owned();
    git_cli(&dir, &["checkout", "-q", "-"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "back on the base", |g| g.branch_name().is_some_and(|b| b != "side"));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.log_panel());
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.run_commit(side.clone(), 1, window, cx)));
    wait(&mut rig, &git, "the cherry-pick", |_| dir.join("s.txt").exists());
    let head = git_cli(&dir, &["rev-parse", "HEAD"]).trim().to_owned();

    // reset to the first commit asks: nothing moves until an answer
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.run_commit(head.clone(), 3, window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(git_cli(&dir, &["rev-parse", "HEAD"]).trim(), head);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert!(overlay.read_with(&rig.cx, |o, _| o.is_open() && o.labels().contains(&"Hard")));
}

#[gpui_kit::test]
fn the_branch_popup_searches_and_its_menu_merges_renames_and_asks_before_delete(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    git_cli(&dir, &["checkout", "-q", "-b", "feature/x"]);
    std::fs::write(dir.join("x.txt"), "x\n").unwrap();
    git_cli(&dir, &["add", "x.txt"]);
    git_cli(&dir, &["commit", "-qm", "x"]);
    git_cli(&dir, &["checkout", "-q", &base]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "both branches", |g| g.branches.len() == 2 && g.branch_name() == Some(base.as_str()));
    let feature = git.read_with(&rig.cx, |g, _| g.branches.iter().find(|b| b.name == "feature/x").cloned().unwrap());

    let rows = ide_gpui::git::branch_menu_rows(&feature, Some(&base), false);
    assert!(rows.len() >= 6);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.git_bar().clone());
    rig.cx.update(|window, cx| {
        bar.update(cx, |b, cx| {
            b.toggle(cx);
            b.search().update(cx, |s, cx| s.set_value("feat", window, cx));
        })
    });
    rig.cx.run_until_parked();
    assert_eq!(bar.read_with(&rig.cx, |b, cx| b.search().read(cx).value().to_string()), "feat");

    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.branch_action(feature.clone(), 3, window, cx)));
    wait(&mut rig, &git, "the merge", |_| dir.join("x.txt").exists());
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.branch_action(feature.clone(), 4, window, cx)));
    rig.cx.run_until_parked();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert!(overlay.read_with(&rig.cx, |o, _| o.is_open()));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Rename", window, cx)));
    rig.cx.run_until_parked();
    assert!(git_cli(&dir, &["branch", "--list", "feature/x"]).contains("feature/x"), "unchanged name keeps the branch");

    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.branch_action(feature.clone(), 5, window, cx)));
    rig.cx.run_until_parked();
    assert!(git_cli(&dir, &["branch", "--list", "feature/x"]).contains("feature/x"), "delete waits for the answer");
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Delete", window, cx)));
    wait(&mut rig, &git, "the delete", |_| git_cli(&dir, &["branch", "--list", "feature/x"]).trim().is_empty());
}

fn conflicted_repo(rig: &mut Rig) -> (Entity<Git>, std::path::PathBuf) {
    conflicted_repo_at(rig, "a.txt")
}

/// `conflicted_repo` with the conflict in `file`, which is committed first when it is not `a.txt`.
fn conflicted_repo_at(rig: &mut Rig, file: &str) -> (Entity<Git>, std::path::PathBuf) {
    let (git, dir) = repo(rig);
    if file != "a.txt" {
        std::fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
        std::fs::write(dir.join(file), (1..=40).map(|i| format!("line {i}\n")).collect::<String>()).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"dependencies":{"dep":"1.0.0"}}"#).unwrap();
        git_cli(&dir, &["add", "-A"]);
        git_cli(&dir, &["commit", "-qm", "dep"]);
    }
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    let edit = |line: &str| {
        let text: String = (1..=40).map(|i| if i == 5 { format!("{line}\n") } else { format!("line {i}\n") }).collect();
        std::fs::write(dir.join(file), text).unwrap();
    };
    edit("from side");
    git_cli(&dir, &["commit", "-qam", "side edit"]);
    git_cli(&dir, &["checkout", "-q", &base]);
    edit("from main");
    git_cli(&dir, &["commit", "-qam", "main edit"]);
    git_conflict(&dir, &["merge", "side"]);
    refresh(rig, &git);
    wait(rig, &git, "the conflict", |g| !ide_gpui::git::ConflictsDialog::conflicted(g).is_empty());
    (git, dir)
}

#[gpui_kit::test]
fn the_resolver_lists_conflicts_resolves_a_block_and_apply_marks_it_resolved(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = conflicted_repo(&mut rig);
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.conflicts().clone());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.until("the three panes", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    let result = dialog.read_with(&rig.cx, |d, cx| d.result().unwrap().read(cx).value().to_string());
    assert!(result.contains("<<<<<<<") && result.contains("from side") && result.contains("from main"), "{result}");
    rig.cx.run_until_parked();
    let tinted = dialog.read_with(&rig.cx, |d, _| d.tinted().to_vec());
    assert_eq!(tinted.len(), 1, "the conflict block is tinted");
    assert!(
        result[tinted[0].clone()].starts_with("<<<<<<<") && result[tinted[0].clone()].contains(">>>>>>>"),
        "{tinted:?}"
    );

    rig.cx.update(|_window, cx| dialog.update(cx, |d, cx| d.apply(cx)));
    rig.cx.run_until_parked();
    assert!(dialog.read_with(&rig.cx, |d, _| d.error().is_some()), "applying with markers left is refused");

    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.resolve(Some(0), ide_gpui::git::How::Theirs, window, cx)));
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.apply(cx)));
    wait(&mut rig, &git, "the file resolved", |g| ide_gpui::git::ConflictsDialog::conflicted(g).is_empty());
    let text = std::fs::read_to_string(dir.join("a.txt")).unwrap();
    assert!(text.contains("from side") && !text.contains("<<<<<<<") && !text.contains("from main"), "{text}");
    assert!(git_cli(&dir, &["diff", "--name-only", "--diff-filter=U"]).trim().is_empty());
}

#[gpui_kit::test]
fn the_merge_editor_of_a_plugin_resolves_a_file_when_settings_choose_it(cx: &mut TestAppContext) {
    use ide_workspace::settings::SettingsScope::Global;
    let mut rig = rig(cx);
    let (git, dir) = conflicted_repo(&mut rig);
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/merge-editor");
    plugins.install_from_dir(&fixture, &ide_host::plugins::Consent::all()).unwrap();
    let ws = rig.ws.clone();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.refresh_plugins(cx)));
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.conflicts().clone());

    // Installing it changes nothing.
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.until("the built-in editor", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.close(cx)));

    set_setting(&rig, Global, "vcs.mergeEditor", "\"test.merge-editor\"");
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.cx.run_until_parked();
    let button = rig.cx.debug_bounds("conflict-plugin").expect("the button that runs the plugin");
    assert!(dialog.read_with(&rig.cx, |d, _| d.result().is_none()));
    rig.cx.simulate_click(button.center(), gpui_kit::Modifiers::none());
    wait(&mut rig, &git, "the file resolved", |g| ide_gpui::git::ConflictsDialog::conflicted(g).is_empty());
    assert!(git_cli(&dir, &["diff", "--name-only", "--diff-filter=U"]).trim().is_empty());
    assert!(!dialog.read_with(&rig.cx, |d, _| d.is_open()));

    // Without the plugin the built-in one opens again.
    plugins.set_enabled("test.merge-editor", false).unwrap();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.refresh_plugins(cx)));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let chosen = rig.cx.update(|_, cx| ide_gpui::plugins::merge::editor_of(&dir.join("a.txt"), &backend, cx));
    assert!(chosen.is_none());
}

#[gpui_kit::test]
fn a_resolution_is_not_reused_when_the_file_conflicts_again(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    let edit = |name: &str, line: &str| {
        let text: String = (1..=40).map(|i| if i == 5 { format!("{line}\n") } else { format!("line {i}\n") }).collect();
        std::fs::write(dir.join(name), text).unwrap();
    };
    edit("b.txt", "base");
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "b"]);
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    edit("a.txt", "from side");
    edit("b.txt", "b side");
    git_cli(&dir, &["commit", "-qam", "side edit"]);
    git_cli(&dir, &["checkout", "-q", &base]);
    edit("a.txt", "from main");
    edit("b.txt", "b main");
    git_cli(&dir, &["commit", "-qam", "main edit"]);
    git_conflict(&dir, &["merge", "side"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "two conflicts", |g| ide_gpui::git::ConflictsDialog::conflicted(g).len() == 2);
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.conflicts().clone());
    let a = dir.join("a.txt");
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.select(a.clone(), window, cx)));
    rig.until("a loaded", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.resolve(None, ide_gpui::git::How::Theirs, window, cx)));
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.apply(cx)));
    wait(&mut rig, &git, "a resolved", |g| ide_gpui::git::ConflictsDialog::conflicted(g).len() == 1);
    rig.until("b selected", |cx| {
        cx.update(|window, _| window.refresh());
        dialog.read_with(cx, |d, _| d.selected().is_some_and(|s| s.ends_with("b.txt")) && d.result().is_some())
    });

    git_cli(&dir, &["checkout", "-m", "--", "a.txt"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "a conflicts again", |g| ide_gpui::git::ConflictsDialog::conflicted(g).len() == 2);
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.select(a.clone(), window, cx)));
    rig.until("a loaded", |cx| {
        dialog.read_with(cx, |d, _| d.selected().is_some_and(|s| s.ends_with("a.txt")) && d.result().is_some())
    });
    let result = dialog.read_with(&rig.cx, |d, cx| d.result().unwrap().read(cx).value().to_string());
    assert!(result.contains("<<<<<<<"), "the old resolution came back: {result}");
}

#[gpui_kit::test]
fn accept_theirs_resolves_the_whole_file(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = conflicted_repo(&mut rig);
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.conflicts().clone());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.accept(ide_vcs::ConflictSide::Theirs, cx)));
    wait(&mut rig, &git, "the file resolved", |g| ide_gpui::git::ConflictsDialog::conflicted(g).is_empty());
    assert!(std::fs::read_to_string(dir.join("a.txt")).unwrap().contains("from side"));
}

fn latin1(lines: impl Iterator<Item = String>) -> Vec<u8> {
    lines.flat_map(|l| l.chars().map(|c| c as u8).chain(*b"\r\n").collect::<Vec<_>>()).collect()
}

#[gpui_kit::test]
fn applying_a_merge_keeps_the_encoding_and_line_endings_and_updates_the_open_tab(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    let file = |mid: &str| latin1((1..=40).map(|i| if i == 5 { mid.to_owned() } else { format!("caf\u{e9} {i}") }));
    std::fs::write(dir.join("a.txt"), file("caf\u{e9} base")).unwrap();
    git_cli(&dir, &["commit", "-qam", "latin1"]);
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    std::fs::write(dir.join("a.txt"), file("side \u{e9}")).unwrap();
    git_cli(&dir, &["commit", "-qam", "side edit"]);
    git_cli(&dir, &["checkout", "-q", &base]);
    std::fs::write(dir.join("a.txt"), file("main \u{e9}")).unwrap();
    git_cli(&dir, &["commit", "-qam", "main edit"]);
    git_conflict(&dir, &["merge", "side"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the conflict", |g| !ide_gpui::git::ConflictsDialog::conflicted(g).is_empty());
    let path = dir.join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path)));

    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.conflicts().clone());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.until("the three panes", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.resolve(Some(0), ide_gpui::git::How::Theirs, window, cx)));
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.apply(cx)));
    wait(&mut rig, &git, "the file resolved", |g| ide_gpui::git::ConflictsDialog::conflicted(g).is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), file("side \u{e9}"));
    rig.until("the tab shows the result", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).text(cx).contains("side \u{e9}\n")))
    });
}

#[gpui_kit::test]
fn the_tree_git_menu_adds_a_file(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("new.txt"), "x\n").unwrap();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(dir.join("new.txt"), cx);
            t.run_command(18, window, cx);
        })
    });
    wait(&mut rig, &git, "the file staged", |_| {
        git_cli(&dir, &["diff", "--cached", "--name-only"]).contains("new.txt")
    });
}

#[gpui_kit::test]
fn a_tree_rollback_names_untracked_files_and_spares_ignored_ones(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join(".gitignore"), ".env\n").unwrap();
    git_cli(&dir, &["add", ".gitignore"]);
    git_cli(&dir, &["commit", "-m", "ignore"]);
    std::fs::create_dir(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/draft.rs"), "draft\n").unwrap();
    std::fs::write(dir.join(".env"), "secret\n").unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the draft", |g| g.untracked().iter().any(|c| c.rel_path.starts_with("src")));
    let dir = dunce::canonicalize(&dir).unwrap();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());

    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(dir.join(".env"), cx);
            t.run_command(25, window, cx);
        })
    });
    rig.cx.run_until_parked();
    overlay.read_with(&rig.cx, |o, _| assert!(o.title().is_none(), "no prompt for an ignored file"));
    assert!(dir.join(".env").exists());

    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(dir.join("src"), cx);
            t.run_command(25, window, cx);
        })
    });
    rig.cx.run_until_parked();
    overlay.read_with(&rig.cx, |o, _| {
        assert!(o.body().is_some_and(|b| b.contains("untracked")), "{:?}", o.body());
    });
}

#[gpui_kit::test]
fn during_a_rebase_yours_keeps_the_users_own_lines(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    let edit = |line: &str| {
        let text: String = (1..=40).map(|i| if i == 5 { format!("{line}\n") } else { format!("line {i}\n") }).collect();
        std::fs::write(dir.join("a.txt"), text).unwrap();
    };
    git_cli(&dir, &["checkout", "-q", "-b", "mine"]);
    edit("my work");
    git_cli(&dir, &["commit", "-qam", "mine"]);
    git_cli(&dir, &["checkout", "-q", &base]);
    edit("upstream");
    git_cli(&dir, &["commit", "-qam", "upstream"]);
    git_cli(&dir, &["checkout", "-q", "mine"]);
    git_conflict(&dir, &["rebase", &base]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the conflict", |g| !ide_gpui::git::ConflictsDialog::conflicted(g).is_empty());
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.conflicts().clone());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.until("the three panes", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));

    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.resolve(Some(0), ide_gpui::git::How::Ours, window, cx)));
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.apply(cx)));
    wait(&mut rig, &git, "the file resolved", |g| ide_gpui::git::ConflictsDialog::conflicted(g).is_empty());
    let text = std::fs::read_to_string(dir.join("a.txt")).unwrap();
    assert!(text.contains("my work") && !text.contains("upstream"), "{text}");
}

#[gpui_kit::test]
fn push_in_the_branch_menu_opens_the_push_dialog(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the branches", |g| g.branches.iter().any(|b| b.current));
    let current = git.read_with(&rig.cx, |g, _| g.branches.iter().find(|b| b.current).cloned().unwrap());
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.sync_dialog().clone());
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.branch_action(current, 6, window, cx)));
    rig.until("the plan", |cx| dialog.read_with(cx, |d, _| d.plan().is_some()));
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.mode()), Some(ide_gpui::git::SyncMode::Push));
}

fn commit_ticked(rig: &mut Rig, git: &Entity<Git>, ticked: Vec<std::path::PathBuf>) {
    let request =
        ide_gpui::git::CommitRequest { message: "ticked".into(), include: Some(ticked), ..Default::default() };
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.commit_with(request, cx)));
}

#[gpui_kit::test]
fn an_unticked_staged_rename_is_left_out_whole(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    git_cli(&dir, &["mv", "a.txt", "b.txt"]);
    std::fs::write(dir.join("c.txt"), "c\n").unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the rename and c", |g| {
        g.changes.len() == 2 && g.changes.iter().any(|c| c.rel_path == "c.txt")
    });
    let c = git.read_with(&rig.cx, |g, _| g.changes.iter().find(|c| c.rel_path == "c.txt").unwrap().path.0.clone());
    commit_ticked(&mut rig, &git, vec![c]);
    wait(&mut rig, &git, "the commit", |g| own_changes(g) == 1);
    let tree = git_cli(&dir, &["ls-tree", "--name-only", "HEAD"]);
    assert!(tree.contains("a.txt") && tree.contains("c.txt") && !tree.contains("b.txt"), "{tree}");
}

#[gpui_kit::test]
fn a_ticked_file_is_committed_with_its_staged_and_its_unstaged_part(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "staged part\n").unwrap();
    git_cli(&dir, &["add", "a.txt"]);
    std::fs::write(dir.join("a.txt"), "staged part\nlater edit\n").unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "both halves", |g| g.changes.iter().any(|c| c.staged.is_some() && c.unstaged.is_some()));
    let a = git.read_with(&rig.cx, |g, _| g.changes[0].path.0.clone());
    commit_ticked(&mut rig, &git, vec![a.clone()]);
    wait(&mut rig, &git, "the commit", |g| g.changes.is_empty());
    assert_eq!(git_cli(&dir, &["show", "HEAD:a.txt"]), "staged part\nlater edit\n");

    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    git_cli(&dir, &["add", "a.txt"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "staged only", |g| g.changes.iter().any(|c| c.staged.is_some() && c.unstaged.is_none()));
    std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
    commit_ticked(&mut rig, &git, vec![a]);
    wait(&mut rig, &git, "the commit", |g| g.changes.is_empty());
    assert_eq!(
        git_cli(&dir, &["show", "HEAD:a.txt"]),
        "one\ntwo\n",
        "an edit made after the last refresh is taken too"
    );
}

#[gpui_kit::test]
fn resolved_blocks_survive_reselecting_and_closing_the_resolver(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, dir) = conflicted_repo(&mut rig);
    let path = dunce::canonicalize(dir.join("a.txt")).unwrap();
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.conflicts().clone());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.until("the three panes", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.resolve(Some(0), ide_gpui::git::How::Theirs, window, cx)));
    let resolved = dialog.read_with(&rig.cx, |d, cx| d.result().unwrap().read(cx).value().to_string());
    assert!(!resolved.contains("<<<<<<<"), "{resolved}");

    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.select(path.clone(), window, cx)));
    rig.until("the panes again", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    let again = dialog.read_with(&rig.cx, |d, cx| d.result().unwrap().read(cx).value().to_string());
    assert_eq!(again, resolved, "selecting the file again keeps the resolved blocks");

    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.close(cx)));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.until("the panes after closing", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    let reopened = dialog.read_with(&rig.cx, |d, cx| d.result().unwrap().read(cx).value().to_string());
    assert_eq!(reopened, resolved, "closing and reopening keeps them too");
}

#[gpui_kit::test]
fn a_conflict_in_a_library_file_is_resolved_and_the_file_stays_read_only(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = conflicted_repo_at(&mut rig, "node_modules/dep/index.js");
    let file = dir.join("node_modules/dep/index.js");
    let (host, window) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().host.clone(), w.backend().window.clone()));
    let docs = host.project(&window).unwrap().documents.clone();
    // Open as a tab would be; the lock follows once the libraries are scanned.
    let held = docs.open(&file).unwrap();
    rig.until("the libraries to be scanned", |_| docs.is_read_only(held.id).unwrap());

    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.conflicts().clone());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.until("the three panes", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.resolve(None, ide_gpui::git::How::Theirs, window, cx)));
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.apply(cx)));
    wait(&mut rig, &git, "the file resolved", |g| ide_gpui::git::ConflictsDialog::conflicted(g).is_empty());
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("from side") && !text.contains("<<<<<<<") && !text.contains("from main"), "{text}");
    assert!(git_cli(&dir, &["diff", "--name-only", "--diff-filter=U"]).trim().is_empty());
    assert!(docs.is_read_only(held.id).unwrap(), "the tab stays locked");
    docs.close(held.id);
    assert!(docs.open(&file).unwrap().read_only, "and so does the file when opened again");
}

#[gpui_kit::test]
fn a_file_resolved_by_hand_starts_the_resolver_from_its_own_text(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, dir) = conflicted_repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "resolved by hand\n").unwrap();
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.conflicts().clone());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.until("the three panes", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    let result = dialog.read_with(&rig.cx, |d, cx| d.result().unwrap().read(cx).value().to_string());
    assert_eq!(result, "resolved by hand\n");
}

#[gpui_kit::test]
fn a_refresh_keeps_as_many_commits_as_were_loaded(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    for i in 0..59 {
        std::fs::write(dir.join("a.txt"), format!("{i}\n")).unwrap();
        git_cli(&dir, &["commit", "-qam", &format!("c{i}")]);
    }
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.load_log(true, cx)));
    wait(&mut rig, &git, "the first page", |g| g.log.len() == 50);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.load_log(false, cx)));
    wait(&mut rig, &git, "all commits", |g| g.log.len() == 60);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the refresh", |g| g.revision > 2);
    rig.cx.run_until_parked();
    wait(&mut rig, &git, "the log back", |g| g.log.len() == 60);
}

#[gpui_kit::test]
fn a_file_changed_outside_the_editor_shows_up_as_a_change(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    // The events of the git commands above refresh by themselves; let them pass.
    for _ in 0..40 {
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::fs::write(dir.join("a.txt"), "changed outside\n").unwrap();
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();
    let executor = rig.cx.executor();
    rig.until("both files in the changes", |cx| {
        executor.advance_clock(std::time::Duration::from_millis(100));
        git.read_with(cx, |g, _| ["a.txt", "new.txt"].iter().all(|n| g.changes.iter().any(|c| c.path.ends_with(n))))
    });
}

fn show_log(rig: &mut Rig, git: &Entity<Git>, select: bool) {
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| {
            w.show_tool(ide_gpui::workspace::ToolId::Git, cx);
            w.git_bar().update(cx, |b, cx| b.toggle(cx));
        });
        git.update(cx, |g, cx| g.load_log(true, cx));
    });
    wait(rig, git, "the log", |g| !g.log.is_empty());
    if select {
        let id = git.read_with(&rig.cx, |g, _| g.log[0].id.clone());
        rig.cx.update(|_, cx| git.update(cx, |g, cx| g.show_commit(id, cx)));
        wait(rig, git, "the files", |g| !g.commit_files.is_empty());
    }
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn with_a_commit_selected_the_table_keeps_its_share_and_the_details_do_not_cover_the_filters(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir) = repo(&mut rig);
    show_log(&mut rig, &git, true);
    let list = rig.cx.debug_bounds("git-log-column").expect("the table");
    let details = rig.cx.debug_bounds("git-details-pane").expect("the details");
    let filters = rig.cx.debug_bounds("git-filter-bar").expect("the filter bar");
    assert!(list.size.width > details.size.width, "commits 54%, details 28%: {list:?} {details:?}");
    assert!(filters.right() <= details.left() + gpui_kit::px(1.), "{filters:?} {details:?}");
}

#[gpui_kit::test]
fn a_commit_with_three_labels_keeps_its_message_and_stays_out_of_the_author_column(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    for name in [
        "feature/a-rather-long-branch-name-one",
        "feature/a-rather-long-branch-name-two",
        "feature/a-rather-long-branch-name-three",
    ] {
        git_cli(&dir, &["branch", name]);
    }
    show_log(&mut rig, &git, false);
    let summary = rig.cx.debug_bounds("git-row-summary-0").expect("the message is laid out");
    assert!(summary.size.width >= gpui_kit::px(60.), "{summary:?}");
}

#[gpui_kit::test]
fn in_a_small_window_the_message_keeps_its_place_and_the_other_columns_shrink(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir) = repo(&mut rig);
    show_log(&mut rig, &git, true);
    rig.cx.simulate_resize(gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(600.)));
    rig.cx.run_until_parked();
    let summary = rig.cx.debug_bounds("git-row-summary-0").expect("the message is laid out");
    let author = rig.cx.debug_bounds("git-col-author").expect("the author column");
    let column = rig.cx.debug_bounds("git-log-column").expect("the table");
    assert!(summary.size.width >= gpui_kit::px(70.), "{summary:?} {column:?}");
    assert!(summary.right() <= author.left(), "the author does not cover the message: {summary:?} {author:?}");
}

fn commit_on(dir: &Path, file: &str, message: &str, day: &str) {
    std::fs::write(dir.join(file), format!("{message}\n")).unwrap();
    git_cli(dir, &["add", file]);
    let date = format!("{day}T12:00:00Z");
    let env = [
        ("GIT_AUTHOR_NAME", "Tester"),
        ("GIT_AUTHOR_EMAIL", "t@example.com"),
        ("GIT_COMMITTER_NAME", "Tester"),
        ("GIT_COMMITTER_EMAIL", "t@example.com"),
        ("GIT_AUTHOR_DATE", &date),
        ("GIT_COMMITTER_DATE", &date),
    ];
    git_cli_env(dir, &["commit", "-qm", message], &env);
}

#[gpui_kit::test]
fn the_date_filter_takes_a_custom_range_and_refuses_a_bad_one(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    commit_on(&dir, "b.txt", "in march", "2030-03-10");
    commit_on(&dir, "c.txt", "in may", "2030-05-10");
    show_log(&mut rig, &git, false);
    wait(&mut rig, &git, "three commits", |g| g.log.len() == 3);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.log_panel());
    let set = |rig: &mut Rig, from: &str, to: &str| {
        rig.cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                let (f, t) = p.range_inputs();
                let (f, t) = (f.clone(), t.clone());
                f.update(cx, |i, cx| i.set_value(from, window, cx));
                t.update(cx, |i, cx| i.set_value(to, window, cx));
                p.apply_range(cx);
            })
        });
    };

    set(&mut rig, "2030-03-01", "2030-03-10");
    wait(&mut rig, &git, "the range", |g| g.log.len() == 1 && g.log[0].summary == "in march");
    let by_git = git_cli(&dir, &["log", "--format=%s", "--since=2030-03-01T00:00:00Z", "--until=2030-03-11T00:00:00Z"]);
    assert_eq!(by_git.trim(), "in march");
    git.read_with(&rig.cx, |g, _| assert_eq!(g.filter.date_label.as_deref(), Some("2030-03-01 \u{2013} 2030-03-10")));

    set(&mut rig, "2030-05-10", "2030-03-01");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.range_error()), Some("The start date is after the end date"));
    set(&mut rig, "", "");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.range_error()), Some("Choose a start or end date"));
    assert_eq!(git.read_with(&rig.cx, |g, _| g.log.len()), 1, "a refused range changes nothing");

    set(&mut rig, "2030-04-01", "");
    wait(&mut rig, &git, "open start", |g| g.log.len() == 1 && g.log[0].summary == "in may");
    let by_git = git_cli(&dir, &["log", "--format=%s", "--since=2030-04-01T00:00:00Z"]);
    assert_eq!(by_git.trim(), "in may");
}

fn subjects(dir: &Path) -> Vec<String> {
    git_cli(dir, &["log", "--format=%s"]).lines().map(str::to_owned).collect()
}

fn id_of(dir: &Path, subject: &str) -> String {
    git_cli(dir, &["log", "--format=%H", "--grep", &format!("^{subject}$")]).trim().to_owned()
}

/// `first`, then `b`, `c`, `d`, each adding its own file; the log of the model is loaded.
fn linear(rig: &mut Rig) -> (Entity<Git>, std::path::PathBuf, Entity<ide_gpui::git::LogPanel>) {
    let (git, dir) = repo(rig);
    for name in ["b", "c", "d"] {
        std::fs::write(dir.join(format!("{name}.txt")), format!("{name}\n")).unwrap();
        git_cli(&dir, &["add", "-A"]);
        git_cli(&dir, &["commit", "-qm", name]);
    }
    refresh(rig, &git);
    show_log(rig, &git, false);
    wait(rig, &git, "four commits", |g| g.log.len() == 4);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.log_panel());
    (git, dir, panel)
}

fn choose(rig: &mut Rig, label: &'static str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
}

fn asked(rig: &mut Rig) -> (bool, Vec<&'static str>) {
    rig.cx.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(300));
    rig.cx.run_until_parked();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    // The git work before the question can take longer than that (on Windows): every caller expects one.
    rig.until("the question", |cx| overlay.read_with(cx, |o, _| o.is_open()));
    overlay.read_with(&rig.cx, |o, _| (o.is_open(), o.labels()))
}

fn menu(rig: &mut Rig, panel: &Entity<ide_gpui::git::LogPanel>, id: &str, action: usize) {
    let id = id.to_owned();
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.run_commit(id, action, window, cx)));
}

#[gpui_kit::test]
fn dropping_a_commit_asks_first_and_git_agrees_afterwards(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = linear(&mut rig);
    let c = id_of(&dir, "c");
    menu(&mut rig, &panel, &c, 11);
    let (open, labels) = asked(&mut rig);
    assert!(open && labels.contains(&"Drop"), "{labels:?}");
    assert_eq!(subjects(&dir), ["d", "c", "b", "first"], "nothing moves before the answer");
    choose(&mut rig, "Cancel");
    assert_eq!(subjects(&dir), ["d", "c", "b", "first"]);

    menu(&mut rig, &panel, &c, 11);
    asked(&mut rig);
    choose(&mut rig, "Drop");
    wait(&mut rig, &git, "the drop", |_| subjects(&dir).len() == 3);
    assert_eq!(subjects(&dir), ["d", "b", "first"]);
    assert!(!dir.join("c.txt").exists() && dir.join("d.txt").exists());
    assert!(git_cli(&dir, &["status", "--porcelain"]).trim().is_empty());
}

#[gpui_kit::test]
fn the_only_commit_of_a_branch_cannot_be_dropped(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    show_log(&mut rig, &git, false);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.log_panel());
    let first = id_of(&dir, "first");
    menu(&mut rig, &panel, &first, 11);
    let (open, labels) = asked(&mut rig);
    assert!(open && labels == ["OK"], "{labels:?}");
    assert_eq!(subjects(&dir), ["first"]);
}

#[gpui_kit::test]
fn a_rewrite_is_refused_during_a_merge(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = linear(&mut rig);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    git_cli(&dir, &["checkout", "-q", "-b", "side", "HEAD~3"]);
    std::fs::write(dir.join("a.txt"), "side\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "side"]);
    git_cli(&dir, &["checkout", "-q", &base]);
    std::fs::write(dir.join("a.txt"), "main\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "main"]);
    git_conflict(&dir, &["merge", "side"]);
    assert!(dir.join(".git/MERGE_HEAD").exists());
    refresh(&mut rig, &git);
    show_log(&mut rig, &git, false);
    wait(&mut rig, &git, "the log", |g| g.log.len() >= 5);
    let before = git_cli(&dir, &["rev-parse", "HEAD"]);
    let c = id_of(&dir, "c");
    menu(&mut rig, &panel, &c, 11);
    let (open, labels) = asked(&mut rig);
    assert!(open && labels == ["OK"], "{labels:?}");
    assert_eq!(git_cli(&dir, &["rev-parse", "HEAD"]), before);
    assert!(dir.join(".git/MERGE_HEAD").exists(), "the merge is left alone");
}

fn bare_remote(rig: &Rig, dir: &Path) -> std::path::PathBuf {
    let remote = rig.project().parent().unwrap().join(format!("remote-{}.git", std::process::id()));
    git_cli(dir, &["init", "-q", "--bare", remote.to_str().unwrap()]);
    git_cli(dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
    remote
}

#[gpui_kit::test]
fn commits_on_a_protected_remote_branch_are_not_rewritten_and_pushed_ones_ask(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = linear(&mut rig);
    let remote = bare_remote(&rig, &dir);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    git_cli(&dir, &["push", "-q", "-u", "origin", &base]);
    git_cli(&dir, &["branch", "-m", "work"]);
    git_cli(&dir, &["fetch", "-q"]);
    refresh(&mut rig, &git);
    let c = id_of(&dir, "c");
    let before = git_cli(&dir, &["rev-parse", "HEAD"]);
    menu(&mut rig, &panel, &c, 11);
    let (_, labels) = asked(&mut rig);
    // origin/<base> is master or main: protected, so no question, only the refusal
    assert_eq!(labels, ["OK"], "{labels:?}");
    assert_eq!(git_cli(&dir, &["rev-parse", "HEAD"]), before);
    choose(&mut rig, "OK");

    // a remote branch that is not protected: the commit is published, so Continue is asked first
    git_cli(&remote, &["config", "receive.denyDeleteCurrent", "ignore"]);
    git_cli(&dir, &["push", "-q", "origin", &format!(":{base}")]);
    git_cli(&dir, &["push", "-q", "-u", "origin", "work"]);
    git_cli(&dir, &["fetch", "-q", "--prune"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "work tracks origin/work", |g| {
        g.info.as_ref().is_some_and(|i| i.upstream.as_deref() == Some("origin/work"))
    });
    menu(&mut rig, &panel, &c, 11);
    let (_, labels) = asked(&mut rig);
    assert_eq!(labels, ["Continue", "Cancel"], "{labels:?}");
    assert_eq!(git_cli(&dir, &["rev-parse", "HEAD"]), before);
    choose(&mut rig, "Continue");
    let (_, labels) = asked(&mut rig);
    assert!(labels.contains(&"Drop"), "{labels:?}");
    drop(remote);
}

#[gpui_kit::test]
fn picked_commits_are_squashed_with_the_message_that_was_edited(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = linear(&mut rig);
    let (c, d) = (id_of(&dir, "c"), id_of(&dir, "d"));
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.pick(d.clone(), false, false, cx);
            p.pick(c.clone(), false, true, cx);
        })
    });
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selection_of(&c).len()), 2);
    menu(&mut rig, &panel, &c, 12);
    let (open, labels) = asked(&mut rig);
    assert!(open && labels.contains(&"Squash"), "{labels:?}");
    let area = rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).area().cloned()).unwrap();
    assert_eq!(area.read_with(&rig.cx, |a, _| a.value().to_string()), "c\n\n\nd");
    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.set_value("c and d", window, cx)));
    choose(&mut rig, "Squash");
    wait(&mut rig, &git, "the squash", |_| subjects(&dir) == ["c and d", "b", "first"]);
    assert_eq!(subjects(&dir), ["c and d", "b", "first"]);
    assert!(dir.join("c.txt").exists() && dir.join("d.txt").exists());
}

#[gpui_kit::test]
fn a_patch_of_a_commit_is_written_where_asked(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, _panel) = linear(&mut rig);
    let c = id_of(&dir, "c");
    let out = dir.join("out").join("c.patch");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.create_patch(vec![c.clone()], Some(out.clone()), cx)));
    wait(&mut rig, &git, "the patch", |_| out.exists());
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("+++ b/c.txt") && !text.contains("d.txt"), "{text}");
    let scratch = dir.parent().unwrap().join(format!("scratch-{}", std::process::id()));
    git_cli(&dir, &["init", "-q", scratch.to_str().unwrap()]);
    git_cli(&scratch, &["apply", "--check", out.to_str().unwrap()]);
}

#[gpui_kit::test]
fn a_tag_is_made_on_the_commit_and_a_bad_or_taken_name_is_refused(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, _panel) = linear(&mut rig);
    let b = id_of(&dir, "b");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.create_tag(b.clone(), "v1".into(), cx)));
    wait(&mut rig, &git, "the tag", |_| git_cli(&dir, &["tag", "-l", "v1"]).trim() == "v1");
    assert_eq!(git_cli(&dir, &["rev-parse", "v1^{commit}"]).trim(), b);
    for bad in ["has space", "v1"] {
        let d = id_of(&dir, "d");
        rig.cx.update(|_, cx| git.update(cx, |g, cx| g.create_tag(d.clone(), bad.into(), cx)));
        wait(&mut rig, &git, "the refusal", |g| !g.output.is_empty());
        assert_eq!(git_cli(&dir, &["tag", "-l"]).trim(), "v1");
    }
}

#[gpui_kit::test]
fn the_branch_menu_updates_compares_and_keeps_favorites(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = linear(&mut rig);
    let remote = bare_remote(&rig, &dir);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    git_cli(&dir, &["push", "-q", "-u", "origin", &base]);
    git_cli(&dir, &["branch", "topic", "HEAD~2"]);
    git_cli(&dir, &["checkout", "-q", "topic"]);
    std::fs::write(dir.join("t.txt"), "t\n").unwrap();
    git_cli(&dir, &["add", "t.txt"]);
    git_cli(&dir, &["commit", "-qm", "on topic"]);
    git_cli(&dir, &["checkout", "-q", &base]);

    // a second clone moves the remote ahead; Update fast-forwards the checked out branch
    let other = remote.parent().unwrap().join(format!("other-{}", std::process::id()));
    git_cli(&dir, &["clone", "-q", remote.to_str().unwrap(), other.to_str().unwrap()]);
    for args in
        [["config", "user.name", "O"], ["config", "user.email", "o@example.com"], ["config", "commit.gpgsign", "false"]]
    {
        git_cli(&other, &args);
    }
    std::fs::write(other.join("e.txt"), "e\n").unwrap();
    git_cli(&other, &["add", "e.txt"]);
    git_cli(&other, &["commit", "-qm", "from elsewhere"]);
    git_cli(&other, &["push", "-q", "origin", "HEAD"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "branches", |g| g.branches.iter().any(|b| b.name == "topic"));
    let current = git.read_with(&rig.cx, |g, _| g.branches.iter().find(|b| b.current).cloned().unwrap());
    let topic = git.read_with(&rig.cx, |g, _| g.branches.iter().find(|b| b.name == "topic").cloned().unwrap());
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.branch_action(current.clone(), 7, window, cx)));
    wait(&mut rig, &git, "the update", |_| dir.join("e.txt").exists());
    assert_eq!(git_cli(&dir, &["rev-parse", "HEAD"]), git_cli(&other, &["rev-parse", "HEAD"]));

    // compare: the log shows exactly what git says for each side, whatever text filter was typed before
    let text = panel.read_with(&rig.cx, |p, _| p.text_input().clone());
    rig.cx.update(|window, cx| {
        text.update(cx, |t, cx| t.set_value("no such commit", window, cx));
        git.update(cx, |g, cx| {
            let mut f = g.filter.clone();
            f.text = "no such commit".into();
            g.set_filter(f, cx)
        })
    });
    wait(&mut rig, &git, "the text filter", |g| g.filter.text == "no such commit");
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.branch_action(topic.clone(), 8, window, cx)));
    let incoming = git_cli(&dir, &["log", "--format=%s", &format!("{base}..topic")]);
    wait(&mut rig, &git, "the incoming side", |g| {
        g.log.iter().map(|c| c.summary.clone()).collect::<Vec<_>>() == incoming.lines().collect::<Vec<_>>()
            && !g.log.is_empty()
    });
    assert_eq!(text.read_with(&rig.cx, |t, _| t.value().to_string()), "");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.compare_side(false, cx)));
    let outgoing = git_cli(&dir, &["log", "--format=%s", &format!("topic..{base}")]);
    wait(&mut rig, &git, "the outgoing side", |g| {
        g.log.iter().map(|c| c.summary.clone()).collect::<Vec<_>>() == outgoing.lines().collect::<Vec<_>>()
    });
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.end_compare(cx)));
    wait(&mut rig, &git, "the whole log", |g| g.log.len() > outgoing.lines().count() && g.compare.is_none());

    // favorites: main/master by default, an edit replaces the defaults
    git.read_with(&rig.cx, |g, _| assert!(g.is_favorite(&current) && !g.is_favorite(&topic)));
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.branch_action(topic.clone(), 9, window, cx)));
    git.read_with(&rig.cx, |g, _| assert!(g.is_favorite(&topic) && g.is_favorite(&current)));
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.branch_action(current.clone(), 9, window, cx)));
    git.read_with(&rig.cx, |g, _| assert!(g.is_favorite(&topic) && !g.is_favorite(&current)));
}

#[gpui_kit::test]
fn an_update_keeps_the_commits_it_received_for_the_update_info_log(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, _panel) = linear(&mut rig);
    let remote = bare_remote(&rig, &dir);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    git_cli(&dir, &["push", "-q", "-u", "origin", &base]);
    let other = remote.parent().unwrap().join(format!("other2-{}", std::process::id()));
    git_cli(&dir, &["clone", "-q", remote.to_str().unwrap(), other.to_str().unwrap()]);
    for args in
        [["config", "user.name", "O"], ["config", "user.email", "o@example.com"], ["config", "commit.gpgsign", "false"]]
    {
        git_cli(&other, &args);
    }
    for name in ["e1", "e2"] {
        std::fs::write(other.join(format!("{name}.txt")), name).unwrap();
        git_cli(&other, &["add", "-A"]);
        git_cli(&other, &["commit", "-qm", name]);
    }
    git_cli(&other, &["push", "-q", "origin", "HEAD"]);

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.pull_with(false, cx)));
    wait(&mut rig, &git, "the update", |g| g.update_info.is_some());
    let (range, count) = git.read_with(&rig.cx, |g, _| g.update_info.clone().unwrap());
    assert_eq!(count, 2);
    let expected = git_cli(&dir, &["log", "--format=%s", &range]);
    assert_eq!(expected.lines().collect::<Vec<_>>(), ["e2", "e1"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.show_update_info(cx)));
    wait(&mut rig, &git, "the received commits", |g| {
        g.log.iter().map(|c| c.summary.as_str()).collect::<Vec<_>>() == ["e2", "e1"]
    });

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.end_update_info(cx)));
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.pull_with(false, cx)));
    wait(&mut rig, &git, "a second update brings nothing", |g| g.update_info.is_none() && g.log.len() == 6);
}

fn open_log(rig: &mut Rig, git: &Entity<Git>) -> Entity<ide_gpui::git::LogPanel> {
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Git, cx));
        git.update(cx, |g, cx| g.load_log(true, cx));
    });
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, _| w.log_panel())
}

fn log_subjects(rig: &Rig, git: &Entity<Git>) -> Vec<String> {
    git.read_with(&rig.cx, |g, _| g.log.iter().map(|c| c.summary.clone()).collect())
}

#[gpui_kit::test]
fn the_sort_menu_options_change_the_log_and_refresh_reads_it_again(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    std::fs::write(dir.join("s.txt"), "s\n").unwrap();
    git_cli(&dir, &["add", "s.txt"]);
    git_cli(&dir, &["commit", "-qm", "on side"]);
    git_cli(&dir, &["checkout", "-q", "-"]);
    std::fs::write(dir.join("m.txt"), "m\n").unwrap();
    git_cli(&dir, &["add", "m.txt"]);
    git_cli(&dir, &["commit", "-qm", "on main"]);
    git_cli(&dir, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
    git_cli(&dir, &["branch", "-q", "-d", "side"]);
    let panel = open_log(&mut rig, &git);
    wait(&mut rig, &git, "the merged log", |g| g.log.iter().any(|c| c.summary == "merge side"));
    assert!(log_subjects(&rig, &git).contains(&"on side".to_owned()));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_sort(3, cx)));
    wait(&mut rig, &git, "the first-parent log", |g| {
        g.filter.first_parent && !g.log.iter().any(|c| c.summary == "on side")
    });
    assert!(log_subjects(&rig, &git).contains(&"merge side".to_owned()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_sort(3, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_sort(4, cx)));
    wait(&mut rig, &git, "the log without merges", |g| {
        g.filter.no_merges && !g.log.iter().any(|c| c.summary == "merge side")
    });
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_sort(4, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_sort(0, cx)));
    wait(&mut rig, &git, "the date order", |g| g.filter.order == ide_vcs::LogOrder::Date && g.log.len() == 4);

    std::fs::write(dir.join("m.txt"), "m2\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "added later"]);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
    wait(&mut rig, &git, "the refreshed log", |g| g.log.first().is_some_and(|c| c.summary == "added later"));
}

#[gpui_kit::test]
fn the_view_menu_dims_the_commits_that_were_cherry_picked_already(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    let mut ids = Vec::new();
    for name in ["s1", "s2"] {
        std::fs::write(dir.join(format!("{name}.txt")), name).unwrap();
        git_cli(&dir, &["add", "-A"]);
        git_cli(&dir, &["commit", "-qm", name]);
        ids.push(git_cli(&dir, &["rev-parse", "HEAD"]).trim().to_owned());
    }
    git_cli(&dir, &["checkout", "-q", "-"]);
    git_cli(&dir, &["cherry-pick", &ids[0]]);
    let panel = open_log(&mut rig, &git);
    let mut filter = git.read_with(&rig.cx, |g, _| g.filter.clone());
    filter.branch = Some("side".into());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.set_filter(filter, cx)));
    wait(&mut rig, &git, "the side log", |g| g.log.iter().any(|c| c.summary == "s2"));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_view(2, cx)));
    let p = panel.clone();
    rig.until("the answer of the host", |cx| p.read_with(cx, |p, _| p.cherry_unpicked().is_some()));
    let unpicked = panel.read_with(&rig.cx, |p, _| p.cherry_unpicked().cloned().unwrap());
    assert_eq!(unpicked.into_iter().collect::<Vec<_>>(), [ids[1].clone()], "s1 is on the current branch");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_view(2, cx)));
    assert!(panel.read_with(&rig.cx, |p, _| p.cherry_unpicked().is_none()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_view(0, cx)));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.show_columns()), (false, true));
}

#[gpui_kit::test]
fn ctrl_l_in_the_log_focuses_the_text_filter(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir) = repo(&mut rig);
    show_log(&mut rig, &git, false);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.log_panel());
    let at = rig.cx.debug_bounds("git-filter-paths").expect("the filter bar");
    rig.cx.simulate_click(at.center(), gpui_kit::Modifiers::default());
    rig.cx.run_until_parked();
    let text = panel.read_with(&rig.cx, |p, _| p.text_input().clone());
    let focused = |rig: &mut Rig| rig.cx.update(|window, cx| text.read(cx).focus_handle(cx).is_focused(window));
    assert!(!focused(&mut rig));
    rig.cx.simulate_keystrokes("ctrl-l");
    rig.cx.run_until_parked();
    assert!(focused(&mut rig));
}

#[gpui_kit::test]
fn show_repository_at_revision_browses_the_tree_of_the_commit_read_only(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "fn old() {}\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "add lib"]);
    let old = git_cli(&dir, &["rev-parse", "HEAD"]).trim().to_owned();
    std::fs::write(dir.join("src/lib.rs"), "fn new() {}\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "change lib"]);
    let panel = open_log(&mut rig, &git);
    wait(&mut rig, &git, "the log", |g| g.log.len() == 3);
    let labels = panel.read_with(&rig.cx, |p, cx| p.commit_menu_labels(&old, cx));
    assert!(labels.iter().any(|l| l == "Show Repository at Revision"), "{labels:?}");
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.run_commit(old.clone(), 13, window, cx)));
    let browser = panel.read_with(&rig.cx, |p, _| p.revision_browser().cloned().expect("the browser opened"));
    let rows =
        |rig: &Rig| browser.read_with(&rig.cx, |b, cx| b.rows(cx).iter().map(|r| r.0.clone()).collect::<Vec<_>>());
    let b = browser.clone();
    rig.until("the root of the tree", |cx| b.read_with(cx, |b, cx| !b.rows(cx).is_empty()));
    assert_eq!(rows(&rig), ["a.txt", "src/"]);
    assert!(
        browser.read_with(&rig.cx, |b, cx| std::rc::Rc::ptr_eq(&b.rows(cx), &b.rows(cx))),
        "the rows are kept between two renders"
    );
    assert!(git.read_with(&rig.cx, |g, _| g.branches_version > 0), "the branch list counts its changes");
    rig.cx.update(|_, cx| browser.update(cx, |b, cx| b.toggle("src/", cx)));
    let b = browser.clone();
    rig.until("the children of src", |cx| b.read_with(cx, |b, cx| b.rows(cx).len() == 3));
    assert_eq!(rows(&rig)[2], "src/lib.rs");
    rig.cx.update(|window, cx| browser.update(cx, |b, cx| b.select("src/lib.rs", window, cx)));
    let b = browser.clone();
    rig.until("the file", |cx| b.read_with(cx, |b, _| b.source().is_some()));
    let (text, state) = browser.read_with(&rig.cx, |b, _| b.source().map(|(t, s)| (t.to_owned(), s.clone())).unwrap());
    assert_eq!(text, "fn old() {}\n", "the file as it was at the revision, not the working tree");
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("x");
    rig.cx.run_until_parked();
    assert_eq!(state.read_with(&rig.cx, |s, _| s.value().to_string()), "fn old() {}\n", "read only");
    rig.cx.update(|window, cx| browser.read(cx).query().clone().update(cx, |q, cx| q.focus(window, cx)));
    rig.cx.run_until_parked();
    rig.cx.simulate_input("lib");
    rig.cx.executor().advance_clock(std::time::Duration::from_millis(300));
    let b = browser.clone();
    rig.until("the search", |cx| b.read_with(cx, |b, cx| *b.rows(cx) == [("src/lib.rs".to_owned(), 0)]));
}

#[gpui_kit::test]
fn git_actions_that_rewrite_files_save_the_open_editors_first(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "add b"]);
    let id = git_cli(&dir, &["rev-parse", "HEAD"]).trim().to_owned();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "a clean tree", |g| g.changes.is_empty());
    let file = dir.join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    rig.cx.simulate_input("x");
    assert!(std::fs::read_to_string(dir.join("a.txt")).unwrap().starts_with("line 1"), "typing does not save");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.revert_commits(vec![id], cx)));
    wait(&mut rig, &git, "the revert", |_| !dir.join("b.txt").exists());
    assert!(std::fs::read_to_string(dir.join("a.txt")).unwrap().starts_with("xline 1"), "the buffer was saved first");
}

#[gpui_kit::test]
fn cherry_pick_and_revert_take_the_whole_selection(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    for name in ["c1", "c2", "c3"] {
        std::fs::write(dir.join(format!("{name}.txt")), name).unwrap();
        git_cli(&dir, &["add", "-A"]);
        git_cli(&dir, &["commit", "-qm", name]);
    }
    git_cli(&dir, &["checkout", "-q", "-"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "back on the base", |g| g.branch_name().is_some_and(|b| b != "side"));
    let mut filter = git.read_with(&rig.cx, |g, _| g.filter.clone());
    filter.branch = Some("side".into());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.set_filter(filter, cx)));
    wait(&mut rig, &git, "the side log", |g| g.log.len() == 4);
    let ids = git.read_with(&rig.cx, |g, _| g.log.iter().take(3).map(|c| c.id.clone()).collect::<Vec<_>>());
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.log_panel());
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| p.pick(ids[0].clone(), false, false, cx));
        panel.update(cx, |p, cx| p.pick(ids[2].clone(), true, false, cx));
    });
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.run_commit(ids[0].clone(), 1, window, cx)));
    wait(&mut rig, &git, "the cherry-picks", |_| dir.join("c3.txt").exists());
    let subjects = git_cli(&dir, &["log", "--format=%s", "-3"]);
    assert_eq!(subjects.lines().collect::<Vec<_>>(), ["c3", "c2", "c1"]);

    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.run_commit(ids[0].clone(), 4, window, cx)));
    wait(&mut rig, &git, "the reverts", |_| !dir.join("c1.txt").exists());
    assert!(!dir.join("c2.txt").exists() && !dir.join("c3.txt").exists());
}

#[gpui_kit::test]
fn a_dropped_commit_comes_back_with_the_undo_of_its_notice(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = linear(&mut rig);
    let (c, head) = (id_of(&dir, "c"), id_of(&dir, "d"));
    menu(&mut rig, &panel, &c, 11);
    asked(&mut rig);
    choose(&mut rig, "Drop");
    wait(&mut rig, &git, "the drop", |_| subjects(&dir).len() == 3);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let undo = overlay
        .read_with(&rig.cx, |o, _| {
            o.log().iter().flat_map(|e| e.actions.iter()).find(|a| a.0 == "Undo").map(|a| a.1.clone())
        })
        .expect("the notice offers Undo");
    rig.cx.update(|window, cx| undo(window, cx));
    wait(&mut rig, &git, "the undo", |_| subjects(&dir).len() == 4);
    assert_eq!(git_cli(&dir, &["rev-parse", "HEAD"]).trim(), head);
    assert!(dir.join("c.txt").exists());
}

#[gpui_kit::test]
fn updating_the_checked_out_branch_pulls_when_it_has_diverged(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, _panel) = linear(&mut rig);
    let remote = bare_remote(&rig, &dir);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    git_cli(&dir, &["push", "-q", "-u", "origin", &base]);
    let other = remote.parent().unwrap().join(format!("diverge-{}", std::process::id()));
    git_cli(&dir, &["clone", "-q", remote.to_str().unwrap(), other.to_str().unwrap()]);
    for args in
        [["config", "user.name", "O"], ["config", "user.email", "o@example.com"], ["config", "commit.gpgsign", "false"]]
    {
        git_cli(&other, &args);
    }
    std::fs::write(other.join("e.txt"), "e\n").unwrap();
    git_cli(&other, &["add", "e.txt"]);
    git_cli(&other, &["commit", "-qm", "from elsewhere"]);
    git_cli(&other, &["push", "-q", "origin", "HEAD"]);
    std::fs::write(dir.join("l.txt"), "l\n").unwrap();
    git_cli(&dir, &["add", "l.txt"]);
    git_cli(&dir, &["commit", "-qm", "local"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "branches", |g| g.branches.iter().any(|b| b.current && b.upstream.is_some()));
    let current = git.read_with(&rig.cx, |g, _| g.branches.iter().find(|b| b.current).cloned().unwrap());
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.branch_action(current, 7, window, cx)));
    wait(&mut rig, &git, "the update", |_| dir.join("e.txt").exists());
    assert!(dir.join("l.txt").exists());
}

#[gpui_kit::test]
fn a_new_project_does_not_keep_the_log_range_of_the_old_one(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir) = repo(&mut rig);
    let mut filter = git.read_with(&rig.cx, |g, _| g.filter.clone());
    filter.range = Some("HEAD~0..HEAD".into());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.set_filter(filter, cx)));
    let other = rig.dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_project(other, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the other project", |cx| {
        cx.update(|window, _| window.refresh());
        ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("other")))
    });
    rig.until("the model follows", |cx| {
        cx.update(|window, _| window.refresh());
        git.read_with(cx, |g, _| g.root().is_some_and(|r| r.ends_with("other")))
    });
    assert_eq!(git.read_with(&rig.cx, |g, _| g.filter.range.clone()), None);
}

fn double_click(rig: &mut Rig, at: gpui_kit::Point<gpui_kit::Pixels>) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
    for click_count in [1, 2] {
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
}

#[gpui_kit::test]
fn a_double_click_on_a_file_of_a_commit_opens_its_diff_in_a_tab_and_no_pane_stays_under_the_log(
    cx: &mut TestAppContext,
) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "second"]);
    show_log(&mut rig, &git, true);
    let at = rig.cx.debug_bounds("git-details-file-0").expect("the file of the commit").center();
    double_click(&mut rig, at);
    let ws = rig.ws.clone();
    rig.until("the diff tab", |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).diff_tab().is_some_and(|(t, front)| {
                let t = t.read(cx);
                front && !t.is_loading() && t.title() == "a.txt" && t.state().read(cx).files().len() == 1
            })
        })
    });
    let (additions, deletions) = ws.read_with(&rig.cx, |w, cx| {
        let tab = w.editors().read(cx).diff_tab().unwrap().0;
        let f = &tab.read(cx).state().read(cx).files()[0];
        (f.additions(), f.deletions())
    });
    assert_eq!((additions, deletions), (1, 40), "what the commit changed, not the working tree");
    assert!(git.read_with(&rig.cx, |g, _| g.diff.is_none()), "the log keeps no diff of its own");
}

#[gpui_kit::test]
fn the_message_takes_the_free_width_and_fetch_is_an_icon_in_the_branches_pane(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir) = repo(&mut rig);
    show_log(&mut rig, &git, false);
    let column = rig.cx.debug_bounds("git-log-column").expect("the table");
    let summary = rig.cx.debug_bounds("git-row-summary-0").expect("the message");
    let fixed = gpui_kit::px(130. + 140. + 3. * 8. + 8.);
    assert!(summary.right() + fixed >= column.right() - gpui_kit::px(2.), "{column:?} {summary:?}");
    let fetch = rig.cx.debug_bounds("git-fetch").expect("the fetch icon");
    assert!(fetch.right() <= column.left(), "in the branches pane: {fetch:?} {column:?}");
}

#[gpui_kit::test]
fn the_hash_column_and_the_column_menu_of_the_log_header(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir) = repo(&mut rig);
    let panel = open_log(&mut rig, &git);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.columns()), ["Author", "Date"], "Hash is off by default");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_view(3, cx)));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.columns()), ["Author", "Date", "Hash"]);
    let right_click = |rig: &mut Rig, selector: &'static str| {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
        rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        rig.cx.run_until_parked();
    };
    let click = |rig: &mut Rig, selector: &'static str| {
        let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
        rig.cx.simulate_click(at, Modifiers::none());
        rig.cx.run_until_parked();
    };
    right_click(&mut rig, "git-col-hash");
    click(&mut rig, "git-column-menu-0");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.columns()), ["Author", "Hash", "Date"], "Move Left");
    right_click(&mut rig, "git-col-hash");
    click(&mut rig, "git-column-menu-3");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.columns()), ["Author", "Date"], "Hide Column");
}

#[gpui_kit::test]
fn dragging_a_header_border_of_the_log_resizes_the_two_columns_beside_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir) = repo(&mut rig);
    let panel = open_log(&mut rig, &git);
    let width = |rig: &Rig, t: &str| panel.read_with(&rig.cx, |p, _| p.width_of(t)).unwrap();
    assert_eq!((width(&rig, "Author"), width(&rig, "Date")), (130., 140.));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds("git-resize-date").expect("the border between Author and Date").center();
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    for dx in [-10., -20., -30.] {
        rig.cx.simulate_mouse_move(
            gpui_kit::point(at.x + gpui_kit::px(dx), at.y),
            MouseButton::Left,
            Modifiers::none(),
        );
    }
    rig.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert_eq!((width(&rig, "Author"), width(&rig, "Date")), (100., 170.));
}

#[gpui_kit::test]
fn the_signature_column_marks_signed_commits_of_the_rows_on_screen(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    git_cli(&dir, &["add", "b.txt"]);
    git_cli(&dir, &["commit", "-qm", "second"]);
    let raw = git_cli(&dir, &["cat-file", "commit", "HEAD"]);
    let (head, rest) = raw.split_once("\n\n").unwrap();
    let signed =
        format!("{head}\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n abc\n -----END PGP SIGNATURE-----\n\n{rest}");
    let mut child = std::process::Command::new("git")
        .current_dir(&dir)
        .args(["hash-object", "-t", "commit", "-w", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), signed.as_bytes()).unwrap();
    let id = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    git_cli(&dir, &["reset", "-q", "--soft", id.trim()]);
    refresh(&mut rig, &git);
    let panel = open_log(&mut rig, &git);
    wait(&mut rig, &git, "the log", |g| g.log.len() == 2);
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("git-sig-0").is_none(), "the column is off by default");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_view(4, cx)));
    for _ in 0..200 {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        if rig.cx.debug_bounds("git-sig-0").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(rig.cx.debug_bounds("git-sig-0").is_some(), "the signed tip has a mark");
    assert!(rig.cx.debug_bounds("git-sig-1").is_none(), "the unsigned commit has none");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.columns()), ["Author", "Date", "Signature"]);
}

fn checks_log(rig: &mut Rig, remote: Option<&str>) -> (Entity<ide_gpui::git::LogPanel>, Entity<Git>) {
    checks_log_of(rig, remote, true, 2)
}

fn checks_log_of(
    rig: &mut Rig,
    remote: Option<&str>,
    trusted: bool,
    more: usize,
) -> (Entity<ide_gpui::git::LogPanel>, Entity<Git>) {
    if trusted {
        rig.trust();
    }
    let (git, dir) = repo(rig);
    for n in (0..more).map(|i| format!("c{i}")) {
        std::fs::write(dir.join(format!("{n}.txt")), "x\n").unwrap();
        git_cli(&dir, &["add", "."]);
        git_cli(&dir, &["commit", "-qm", &n]);
    }
    if let Some(url) = remote {
        git_cli(&dir, &["remote", "add", "origin", url]);
    }
    refresh(rig, &git);
    let panel = open_log(rig, &git);
    wait(rig, &git, "the log", |g| g.log.len() == more + 1);
    (panel, git)
}

fn settle_log(rig: &mut Rig) {
    for _ in 0..5 {
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn show_checks(rig: &mut Rig, panel: &Entity<ide_gpui::git::LogPanel>, until: &'static str) {
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_view(5, cx)));
    for _ in 0..50 {
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        if rig.cx.debug_bounds(until).is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[gpui_kit::test]
fn the_github_checks_column_shows_a_state_icon_per_commit_from_a_local_server(cx: &mut TestAppContext) {
    use std::io::{Read, Write};
    let mut rig = rig(cx);
    let (panel, git) = checks_log(&mut rig, Some("https://github.com/acme/widgets.git"));
    let ids: Vec<String> = git.read_with(&rig.cx, |g, _| g.log.iter().map(|c| c.id.clone()).collect());
    let states = ["SUCCESS", "FAILURE", "IN_PROGRESS"];
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let known = ids.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 8192];
            let body = loop {
                let n = conn.read(&mut buf).unwrap();
                raw.extend_from_slice(&buf[..n]);
                if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&raw[..at]).to_lowercase();
                    let len: usize =
                        head.split("content-length: ").nth(1).unwrap().split("\r\n").next().unwrap().parse().unwrap();
                    if raw.len() >= at + 4 + len {
                        break serde_json::from_slice::<serde_json::Value>(&raw[at + 4..at + 4 + len]).unwrap();
                    }
                }
            };
            let mut repo = serde_json::Map::new();
            for i in 0.. {
                let Some(oid) = body["variables"].get(format!("oid{i}")) else { break };
                let at = known.iter().position(|k| k == oid.as_str().unwrap()).unwrap();
                repo.insert(format!("c{i}"), serde_json::json!({"statusCheckRollup": {"state": states[at]}}));
            }
            let payload = serde_json::json!({"data": {"repository": repo}}).to_string();
            write!(conn, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}", payload.len())
                .unwrap();
        }
    });
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = calls.clone();
    panel.update(&mut rig.cx, |p, _| {
        p.set_checks_sender(std::sync::Arc::new(move |body: String| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut conn = std::net::TcpStream::connect(addr).unwrap();
            write!(conn, "POST /graphql HTTP/1.1\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
                .unwrap();
            let mut text = String::new();
            conn.read_to_string(&mut text).unwrap();
            Ok(text.split_once("\r\n\r\n").unwrap().1.to_owned())
        }))
    });
    settle_log(&mut rig);
    assert!(rig.cx.debug_bounds("git-check-0-success").is_none(), "off by default");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing is asked while the column is off");
    show_checks(&mut rig, &panel, "git-check-2-pending");
    assert!(rig.cx.debug_bounds("git-check-0-success").is_some());
    assert!(rig.cx.debug_bounds("git-check-1-failure").is_some());
    assert!(rig.cx.debug_bounds("git-check-2-pending").is_some());
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.columns()), ["Author", "Date", "GitHub Commit Checks"]);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.width_of("GitHub Commit Checks")), Some(44.));
}

fn checks_stay_empty(cx: &mut TestAppContext, remote: &str, asks: bool) {
    let mut rig = rig(cx);
    let (panel, _) = checks_log(&mut rig, Some(remote));
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = calls.clone();
    panel.update(&mut rig.cx, |p, _| {
        p.set_checks_sender(std::sync::Arc::new(move |_| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(ide_core::IdeError::unavailable("not logged in"))
        }))
    });
    show_checks(&mut rig, &panel, "never");
    for name in ["git-check-0-success", "git-check-0-failure", "git-check-0-pending"] {
        assert!(rig.cx.debug_bounds(name).is_none());
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst) > 0, asks);
}

#[gpui_kit::test]
fn the_github_checks_column_stays_empty_without_a_login(cx: &mut TestAppContext) {
    checks_stay_empty(cx, "https://github.com/acme/widgets.git", true);
}

#[gpui_kit::test]
fn the_github_checks_column_does_not_ask_for_a_non_github_remote(cx: &mut TestAppContext) {
    checks_stay_empty(cx, "https://gitlab.com/acme/widgets.git", false);
}

#[gpui_kit::test]
fn the_github_checks_column_runs_no_gh_in_an_untrusted_project(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let dir = rig.project();
    for args in [
        &["init", "-q"][..],
        &["config", "user.name", "Tester"],
        &["config", "user.email", "t@example.com"],
        &["config", "commit.gpgsign", "false"],
        &["remote", "add", "origin", "https://github.com/acme/widgets.git"],
        &["commit", "-q", "--allow-empty", "-m", "first"],
    ] {
        git_cli(&dir, args);
    }
    let git = model(&rig);
    wait(&mut rig, &git, "the repository state", |g| g.repo == RepoState::Repo);
    let panel = open_log(&mut rig, &git);
    wait(&mut rig, &git, "the log", |g| g.log.len() == 1);
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = calls.clone();
    panel.update(&mut rig.cx, |p, _| {
        p.set_checks_sender(std::sync::Arc::new(move |_| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(String::new())
        }))
    });
    show_checks(&mut rig, &panel, "never");
    settle_log(&mut rig);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn the_github_checks_column_asks_in_serial_batches_of_at_most_twenty(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (panel, _) = checks_log_of(&mut rig, Some("https://github.com/acme/widgets.git"), true, 45);
    let (live, peak, sizes) = (
        std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        std::sync::Arc::new(std::sync::Mutex::new(Vec::<usize>::new())),
    );
    let (l, pk, sz) = (live.clone(), peak.clone(), sizes.clone());
    panel.update(&mut rig.cx, |p, _| {
        p.set_checks_sender(std::sync::Arc::new(move |body: String| {
            use std::sync::atomic::Ordering::SeqCst;
            pk.fetch_max(l.fetch_add(1, SeqCst) + 1, SeqCst);
            let n = body.matches("GitObjectID!").count();
            sz.lock().unwrap().push(n);
            std::thread::sleep(std::time::Duration::from_millis(60));
            l.fetch_sub(1, SeqCst);
            Err(ide_core::IdeError::unavailable("offline"))
        }))
    });
    show_checks(&mut rig, &panel, "never");
    for _ in 0..30 {
        settle_log(&mut rig);
    }
    let sizes = sizes.lock().unwrap().clone();
    assert!(!sizes.is_empty() && sizes.iter().all(|n| *n <= 20), "{sizes:?}");
    assert_eq!(peak.load(std::sync::atomic::Ordering::SeqCst), 1, "one request in flight at a time");
}

#[gpui_kit::test]
fn checkout_tag_or_revision_detaches_head_and_reports_an_unknown_revision(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().map(str::to_owned));
    git_cli(&dir, &["tag", "v1"]);
    std::fs::write(dir.join("later.txt"), "x\n").unwrap();
    git_cli(&dir, &["add", "later.txt"]);
    git_cli(&dir, &["commit", "-qm", "later"]);
    refresh(&mut rig, &git);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.checkout_revision("nope".into(), cx)));
    wait(&mut rig, &git, "the error", |g| g.output.contains("Revision was not found"));
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.checkout_revision("v1".into(), cx)));
    wait(&mut rig, &git, "a detached HEAD", |g| g.branch_name() != base.as_deref());
    assert_eq!(git_cli(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(), "HEAD");
    assert!(!dir.join("later.txt").exists());
}

#[gpui_kit::test]
fn a_click_on_a_branch_of_the_popup_opens_its_menu_and_does_not_check_it_out(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    git_cli(&dir, &["branch", "side"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "both branches", |g| g.branches.len() == 2);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.git_bar().update(cx, |b, cx| b.toggle(cx))));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let row = rig.cx.debug_bounds("git-branch-row-side").expect("the branch row");
    assert!(rig.cx.debug_bounds("git-branch-arrow-side").is_some(), "a submenu arrow on the row");
    rig.cx.simulate_click(row.center(), gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("git-popup-branch-menu-0").is_some(), "the branch menu with Checkout");
    assert_eq!(git_cli(&dir, &["branch", "--show-current"]).trim(), base);
}

fn set_setting(rig: &Rig, scope: ide_workspace::settings::SettingsScope, key: &str, value: &str) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, key.into(), value.into()).unwrap();
}

#[gpui_kit::test]
fn undo_of_a_drop_restores_this_branch_when_another_branch_is_ahead(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = linear(&mut rig);
    let (c, head) = (id_of(&dir, "c"), id_of(&dir, "d"));
    git_cli(&dir, &["checkout", "-q", "-b", "topic"]);
    std::fs::write(dir.join("e.txt"), "e\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "e"]);
    git_cli(&dir, &["checkout", "-q", "-"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "back on the base", |g| g.branch_name().is_some_and(|b| b != "topic"));
    menu(&mut rig, &panel, &c, 11);
    asked(&mut rig);
    choose(&mut rig, "Drop");
    wait(&mut rig, &git, "the drop", |_| git_cli(&dir, &["log", "--format=%s", "HEAD"]).lines().count() == 3);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let undo = overlay
        .read_with(&rig.cx, |o, _| {
            o.log().iter().flat_map(|e| e.actions.iter()).find(|a| a.0 == "Undo").map(|a| a.1.clone())
        })
        .expect("the notice offers Undo");
    rig.cx.update(|window, cx| undo(window, cx));
    wait(&mut rig, &git, "the undo", |_| git_cli(&dir, &["log", "--format=%s", "HEAD"]).lines().count() == 4);
    assert_eq!(git_cli(&dir, &["rev-parse", "HEAD"]).trim(), head);
}

#[gpui_kit::test]
fn the_project_confirmation_setting_decides_whether_a_drop_asks(cx: &mut TestAppContext) {
    use ide_workspace::settings::SettingsScope::{Global, Project};
    let mut rig = rig(cx);
    let (_git, dir, panel) = linear(&mut rig);
    set_setting(&rig, Global, "vcs.confirmation.confirmDropCommits", "false");
    set_setting(&rig, Project, "vcs.confirmation.confirmDropCommits", "true");
    let c = id_of(&dir, "c");
    menu(&mut rig, &panel, &c, 11);
    let (open, labels) = asked(&mut rig);
    assert!(open && labels.contains(&"Drop"), "{labels:?}");
    assert_eq!(subjects(&dir).len(), 4, "nothing moves before the answer");
}

#[gpui_kit::test]
fn a_project_protected_branch_stops_a_rewrite_of_its_commits(cx: &mut TestAppContext) {
    use ide_workspace::settings::SettingsScope::Project;
    let mut rig = rig(cx);
    let (git, dir, panel) = linear(&mut rig);
    let remote = bare_remote(&rig, &dir);
    git_cli(&dir, &["branch", "-m", "work"]);
    git_cli(&dir, &["push", "-q", "-u", "origin", "work"]);
    git_cli(&dir, &["fetch", "-q"]);
    set_setting(&rig, Project, "vcs.git.protectedBranches", "\"work\"");
    refresh(&mut rig, &git);
    let c = id_of(&dir, "c");
    let before = git_cli(&dir, &["rev-parse", "HEAD"]);
    menu(&mut rig, &panel, &c, 11);
    let (_, labels) = asked(&mut rig);
    assert_eq!(labels, ["OK"], "{labels:?}");
    assert_eq!(git_cli(&dir, &["rev-parse", "HEAD"]), before);
    drop(remote);
}

#[gpui_kit::test]
fn branch_context_restores_after_success_and_undo_leaves_head_alone(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    set_setting(&rig, ide_workspace::settings::SettingsScope::Project, "vcs.restoreBranchContext", "true");
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    let ws = rig.ws.clone();
    let show = |r: &mut Rig, name: &str| {
        r.cx.update(|window, cx| {
            ws.update(cx, |w, cx| {
                w.close_all_tabs(window, cx);
                w.open_file(dir.join(name), None, window, cx);
            })
        });
        r.until(name, |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).name() == name)));
    };
    let active = |r: &Rig| ws.read_with(&r.cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).name()));
    show(&mut rig, "a.txt");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.create_branch("review".into(), cx)));
    wait(&mut rig, &git, "review", |g| g.branch_name() == Some("review"));
    std::fs::write(dir.join("b.txt"), "review\n").unwrap();
    show(&mut rig, "b.txt");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.checkout("no-such-branch".into(), cx)));
    wait(&mut rig, &git, "checkout failure", |g| !g.output.is_empty());
    assert_eq!(active(&rig).as_deref(), Some("b.txt"));
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.checkout(base.clone(), cx)));
    wait(&mut rig, &git, "original branch", |g| g.branch_name() == Some(base.as_str()));
    rig.until("the original tabs", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).name() == "a.txt"))
    });
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.undo_context(window, cx)));
    rig.until("undo view", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).name() == "b.txt"))
    });
    assert_eq!(git_cli(&dir, &["branch", "--show-current"]).trim(), base);
}

#[gpui_kit::test]
fn an_automatic_save_after_a_context_checkout_keeps_the_checked_out_file(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    set_setting(&rig, ide_workspace::settings::SettingsScope::Project, "vcs.restoreBranchContext", "true");
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    git_cli(&dir, &["checkout", "-q", "-b", "other"]);
    std::fs::write(dir.join("a.txt"), "other\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "other"]);
    git_cli(&dir, &["checkout", "-q", &base]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the base branch", |g| g.branch_name() == Some(base.as_str()));
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(dir.join("a.txt"), None, window, cx)));
    rig.until("a.txt", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("unsaved ", window, cx)));
    rig.until("the edit", |cx| view.read_with(cx, |v, _| v.is_dirty()));

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.checkout("other".into(), cx)));
    wait(&mut rig, &git, "the other branch", |g| g.branch_name() == Some("other"));
    // An operation's automatic save (and so leaving the window or the tab) must not write
    // the base branch's unsaved text over the file the checkout wrote.
    let ran = std::rc::Rc::new(std::cell::Cell::new(false));
    rig.cx.update(|_, cx| {
        let ran = ran.clone();
        ws.read(cx).editors().clone().update(cx, |e, cx| e.save_all_then(move |_, _| ran.set(true), cx));
    });
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let refused = |cx: &mut gpui_kit::VisualTestContext| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text.contains("a.txt changed on disk")))
    };
    rig.until("the save to finish", |cx| ran.get() || refused(cx));
    assert!(!ran.get(), "the operation ran after overwriting the file");
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "other\n");
    rig.until("the conflict bar", |cx| view.read_with(cx, |v, _| v.is_dirty() && v.conflict.is_some()));
}

fn confirmation(rig: &Rig, key: &str, value: &str) {
    let (key, value) = (format!("vcs.confirmation.{key}"), format!("\"{value}\""));
    set_setting(rig, ide_workspace::settings::SettingsScope::Project, &key, &value);
}

fn staged(dir: &Path) -> String {
    git_cli(dir, &["diff", "--cached", "--name-status"])
}

fn made(rig: &mut Rig, git: &Entity<Git>, paths: &[std::path::PathBuf]) {
    let paths = paths.to_vec();
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.created(paths, window, cx)));
}

/// The Project view lists a file written after it loaded once its watcher has run.
fn listed(rig: &mut Rig, tree: &Entity<ide_gpui::tree::Tree>, names: &[&str]) {
    let tree = tree.clone();
    rig.until("the Project view listing", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(300));
        tree.read_with(cx, |t, _| names.iter().all(|n| t.visible().iter().any(|v| v == n)))
    });
}

fn removed(rig: &mut Rig, git: &Entity<Git>, paths: &[std::path::PathBuf]) {
    let paths = paths.to_vec();
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.deleted(paths, window, cx)));
}

fn question(rig: &Rig) -> (Option<String>, Option<String>) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    overlay.read_with(&rig.cx, |o, _| (o.title().map(str::to_owned), o.body().map(str::to_owned)))
}

/// With one of the two settings changed, the other kind of change must leave the file alone: the changed
/// one follows the unchanged one, so its staging proves the unchanged one was already over.
#[gpui_kit::test]
fn a_new_file_is_left_untracked_by_default(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    confirmation(&rig, "onDelete", "silently");
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();
    std::fs::remove_file(dir.join("a.txt")).unwrap();
    made(&mut rig, &git, &[dir.join("new.txt")]);
    removed(&mut rig, &git, &[dir.join("a.txt")]);
    wait(&mut rig, &git, "the deletion staged", |_| staged(&dir).contains("a.txt"));
    assert_eq!(question(&rig).0, None);
    assert!(git_cli(&dir, &["status", "--porcelain"]).contains("?? new.txt"));
}

#[gpui_kit::test]
fn a_deleted_file_is_left_unstaged_by_default(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    confirmation(&rig, "onCreate", "silently");
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();
    std::fs::remove_file(dir.join("a.txt")).unwrap();
    removed(&mut rig, &git, &[dir.join("a.txt")]);
    made(&mut rig, &git, &[dir.join("new.txt")]);
    wait(&mut rig, &git, "the file added", |_| staged(&dir).contains("new.txt"));
    assert_eq!(question(&rig).0, None);
    assert!(!staged(&dir).contains("a.txt"), "{}", staged(&dir));
}

#[gpui_kit::test]
fn a_created_file_is_offered_to_git_and_cancel_leaves_it_untracked(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    confirmation(&rig, "onCreate", "ask");
    std::fs::create_dir(dir.join("pkg")).unwrap();
    std::fs::write(dir.join("pkg/one.txt"), "1\n").unwrap();
    std::fs::write(dir.join("pkg/two.txt"), "2\n").unwrap();
    made(&mut rig, &git, &[dir.join("pkg")]);
    let (_, labels) = asked(&mut rig);
    assert_eq!(labels, ["Add", "Cancel"]);
    let (title, body) = question(&rig);
    assert_eq!(title.as_deref(), Some("Add to Git"));
    assert!(body.is_some_and(|b| b.contains("2 files")));
    choose(&mut rig, "Cancel");
    assert_eq!(staged(&dir), "");

    made(&mut rig, &git, &[dir.join("pkg/one.txt")]);
    asked(&mut rig);
    choose(&mut rig, "Add");
    wait(&mut rig, &git, "the file added", |_| staged(&dir).contains("pkg/one.txt"));
    assert!(!staged(&dir).contains("two.txt"));
}

#[gpui_kit::test]
fn an_ignored_file_is_never_offered_and_a_silent_add_takes_only_the_new_one(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join(".gitignore"), ".env\n").unwrap();
    git_cli(&dir, &["add", ".gitignore"]);
    git_cli(&dir, &["commit", "-m", "ignore"]);
    std::fs::write(dir.join(".env"), "secret\n").unwrap();
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();
    confirmation(&rig, "onCreate", "ask");
    made(&mut rig, &git, &[dir.join(".env"), dir.join("new.txt")]);
    asked(&mut rig);
    assert!(question(&rig).1.is_some_and(|b| b.contains("new.txt") && !b.contains("files")), "{:?}", question(&rig));
    choose(&mut rig, "Cancel");
    confirmation(&rig, "onCreate", "silently");
    made(&mut rig, &git, &[dir.join(".env"), dir.join("new.txt")]);
    wait(&mut rig, &git, "the new file added", |_| staged(&dir).contains("new.txt"));
    assert!(!staged(&dir).contains(".env"));
}

#[gpui_kit::test]
fn two_quick_creations_are_offered_one_after_the_other(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    confirmation(&rig, "onCreate", "ask");
    std::fs::write(dir.join("one.txt"), "1\n").unwrap();
    std::fs::write(dir.join("two.txt"), "2\n").unwrap();
    made(&mut rig, &git, &[dir.join("one.txt")]);
    made(&mut rig, &git, &[dir.join("two.txt")]);
    asked(&mut rig);
    choose(&mut rig, "Add");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the second question", |cx| overlay.read_with(cx, |o, _| o.is_open()));
    choose(&mut rig, "Add");
    wait(&mut rig, &git, "both added", |_| {
        let added = staged(&dir);
        added.contains("one.txt") && added.contains("two.txt")
    });
}

#[gpui_kit::test]
fn a_deleted_tracked_file_has_its_deletion_staged_when_asked_or_silently(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    git_cli(&dir, &["add", "b.txt"]);
    git_cli(&dir, &["commit", "-qm", "b"]);
    confirmation(&rig, "onDelete", "ask");
    std::fs::remove_file(dir.join("a.txt")).unwrap();
    removed(&mut rig, &git, &[dir.join("a.txt")]);
    let (_, labels) = asked(&mut rig);
    assert_eq!(labels, ["Stage", "Cancel"]);
    assert_eq!(question(&rig).0.as_deref(), Some("Stage the Deletion"));
    choose(&mut rig, "Cancel");
    assert_eq!(staged(&dir), "");

    confirmation(&rig, "onDelete", "silently");
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    removed(&mut rig, &git, &[dir.join("a.txt"), dir.join("b.txt")]);
    wait(&mut rig, &git, "both deletions staged", |_| staged(&dir).lines().count() == 2);
    assert!(staged(&dir).lines().all(|l| l.starts_with('D')), "{}", staged(&dir));
}

#[gpui_kit::test]
fn the_project_view_stages_what_it_deletes_and_adds_what_it_creates(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    git_cli(&dir, &["add", "b.txt"]);
    git_cli(&dir, &["commit", "-qm", "b"]);
    confirmation(&rig, "onDelete", "silently");
    confirmation(&rig, "onCreate", "silently");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let root = dunce::canonicalize(&dir).unwrap();
    listed(&mut rig, &tree, &["a.txt", "b.txt"]);
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select_many(vec![root.join("a.txt"), root.join("b.txt")], cx);
            t.delete_selected(window, cx);
        })
    });
    asked(&mut rig);
    choose(&mut rig, "Delete");
    wait(&mut rig, &git, "both deletions staged", |_| staged(&dir).lines().count() == 2);

    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("a/__init__.py"), "").unwrap();
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.new_package(ide_gpui::tree::PackageKind::Python, window, cx)));
    let input = tree.read_with(&rig.cx, |t, _| t.inline_input()).expect("the name editor");
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value("a.b".to_owned(), window, cx)));
    rig.cx.simulate_keystrokes("enter");
    wait(&mut rig, &git, "the new init file added", |_| staged(&dir).contains("a/b/__init__.py"));
    assert!(!staged(&dir).contains("a/__init__.py"), "{}", staged(&dir));
}

#[gpui_kit::test]
fn a_new_file_adds_only_itself_and_not_the_untracked_files_around_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    confirmation(&rig, "onCreate", "silently");
    std::fs::create_dir(dir.join("folder")).unwrap();
    std::fs::write(dir.join("folder/other.txt"), "o\n").unwrap();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let root = dunce::canonicalize(&dir).unwrap();
    listed(&mut rig, &tree, &["folder"]);
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(root.join("folder"), cx);
            t.new_item(false, window, cx);
        })
    });
    let input = tree.read_with(&rig.cx, |t, _| t.inline_input()).expect("the name editor");
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value("new.txt".to_owned(), window, cx)));
    rig.cx.simulate_keystrokes("enter");
    wait(&mut rig, &git, "the new file added", |_| staged(&dir).contains("folder/new.txt"));
    assert!(!staged(&dir).contains("other.txt"), "{}", staged(&dir));
}

fn set_busy(rig: &mut Rig, git: &Entity<Git>, busy: Option<&str>) {
    rig.cx.update(|_, cx| {
        git.update(cx, |g, cx| {
            g.busy = busy.map(str::to_owned);
            cx.notify();
        })
    });
}

fn idle_for_a_while(rig: &mut Rig) {
    rig.cx.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(500));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_request_made_while_git_is_busy_is_done_after_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    confirmation(&rig, "onCreate", "silently");
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();
    set_busy(&mut rig, &git, Some("Pushing"));
    made(&mut rig, &git, &[dir.join("new.txt")]);
    idle_for_a_while(&mut rig);
    assert!(!staged(&dir).contains("new.txt"), "{}", staged(&dir));
    assert_eq!(git.read_with(&rig.cx, |g, _| g.busy.clone()).as_deref(), Some("Pushing"));
    set_busy(&mut rig, &git, None);
    wait(&mut rig, &git, "the file added", |_| staged(&dir).contains("new.txt"));
}

#[gpui_kit::test]
fn a_request_of_the_project_left_is_dropped(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    confirmation(&rig, "onCreate", "silently");
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();
    set_busy(&mut rig, &git, Some("Pushing"));
    made(&mut rig, &git, &[dir.join("new.txt")]);
    idle_for_a_while(&mut rig);
    let other = rig.dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_project(other, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the other project", |cx| {
        cx.update(|window, _| window.refresh());
        ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("other")))
    });
    set_busy(&mut rig, &git, None);
    idle_for_a_while(&mut rig);
    assert!(!staged(&dir).contains("new.txt"), "{}", staged(&dir));
}

#[gpui_kit::test]
fn a_file_that_is_no_longer_new_is_not_staged_later(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    confirmation(&rig, "onCreate", "silently");
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();
    std::fs::write(dir.join("kept.txt"), "k\n").unwrap();
    set_busy(&mut rig, &git, Some("Pushing"));
    made(&mut rig, &git, &[dir.join("new.txt"), dir.join("kept.txt")]);
    idle_for_a_while(&mut rig);
    std::fs::remove_file(dir.join("new.txt")).unwrap();
    set_busy(&mut rig, &git, None);
    wait(&mut rig, &git, "the other file added", |_| staged(&dir).contains("kept.txt"));
    assert!(git.read_with(&rig.cx, |g, _| g.output.is_empty()));
}

#[gpui_kit::test]
fn a_file_in_a_new_folder_is_added_alone(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    confirmation(&rig, "onCreate", "silently");
    std::fs::create_dir(dir.join("newdir")).unwrap();
    std::fs::write(dir.join("newdir/a.txt"), "a\n").unwrap();
    std::fs::write(dir.join("newdir/b.txt"), "b\n").unwrap();
    made(&mut rig, &git, &[dir.join("newdir/a.txt")]);
    wait(&mut rig, &git, "the file added", |_| staged(&dir).contains("newdir/a.txt"));
    assert!(!staged(&dir).contains("b.txt"), "{}", staged(&dir));
}

#[gpui_kit::test]
fn save_as_adds_the_new_file_to_git(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    confirmation(&rig, "onCreate", "silently");
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(dir.join("a.txt"), None, window, cx)));
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.write_as(dir.join("copy.txt"), cx)));
    wait(&mut rig, &git, "the copy added", |_| staged(&dir).contains("copy.txt"));
}

/// The actions of the notice a patch saved to a file leaves, with `after` as the project's setting.
fn patch_notice_actions(cx: &mut TestAppContext, after: Option<&str>) -> Vec<&'static str> {
    let mut rig = rig(cx);
    let (git, dir, _panel) = linear(&mut rig);
    if let Some(after) = after {
        confirmation(&rig, "onPatchCreated", after);
    }
    let c = id_of(&dir, "c");
    let out = dir.join("out").join("c.patch");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.create_patch(vec![c.clone()], Some(out.clone()), cx)));
    wait(&mut rig, &git, "the patch", |_| out.exists());
    rig.cx.run_until_parked();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    overlay.read_with(&rig.cx, |o, _| {
        let saved = o.log().iter().find(|e| e.text == "Patch saved to c.patch").expect("the notice");
        saved.actions.iter().map(|a| a.0).collect()
    })
}

#[gpui_kit::test]
fn a_saved_patch_only_says_so_by_default(cx: &mut TestAppContext) {
    assert!(patch_notice_actions(cx, None).is_empty());
}

#[gpui_kit::test]
fn a_saved_patch_offers_the_file_manager_when_asked(cx: &mut TestAppContext) {
    assert_eq!(patch_notice_actions(cx, Some("ask")), ["Finder"]);
}

fn commit_all(dir: &Path, message: &str) -> String {
    git_cli(dir, &["add", "-A"]);
    git_cli(dir, &["commit", "-qm", message]);
    git_cli(dir, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn edit_a(dir: &Path, line: &str) {
    let text: String = (1..=40).map(|i| if i == 5 { format!("{line}\n") } else { format!("line {i}\n") }).collect();
    std::fs::write(dir.join("a.txt"), text).unwrap();
}

/// The commit to pick conflicts in a.txt and adds s.txt; b.txt has a local change made before the pick.
fn pick_setup(rig: &mut Rig) -> (Entity<Git>, std::path::PathBuf, String) {
    let (git, dir) = repo(rig);
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    commit_all(&dir, "add b");
    let base = git_cli(&dir, &["branch", "--show-current"]).trim().to_owned();
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    edit_a(&dir, "from side");
    std::fs::write(dir.join("s.txt"), "s\n").unwrap();
    let side = commit_all(&dir, "side edit");
    git_cli(&dir, &["checkout", "-q", &base]);
    edit_a(&dir, "from main");
    commit_all(&dir, "main edit");
    std::fs::write(dir.join("b.txt"), "b local\n").unwrap();
    refresh(rig, &git);
    show_log(rig, &git, false);
    wait(rig, &git, "the log and the local change", |g| g.log.iter().any(|c| c.id == side) && !g.changes.is_empty());
    (git, dir, side)
}

/// The changes without the project's own `.openidea` files, which saving the changelists creates.
fn own_changes(g: &Git) -> usize {
    g.changes.iter().filter(|c| !c.rel_path.starts_with(".openidea/")).count()
}

fn lists_of(git: &Entity<Git>, rig: &Rig) -> Vec<(String, Vec<String>)> {
    git.read_with(&rig.cx, |g, _| {
        let files: Vec<&str> =
            g.changes.iter().map(|c| c.rel_path.as_str()).filter(|p| !p.starts_with(".openidea/")).collect();
        g.lists
            .lists
            .iter()
            .map(|l| {
                let mut own: Vec<String> = files
                    .iter()
                    .filter(|f| ide_gpui::git::list_of(&g.lists, f) == l.id)
                    .map(|f| f.to_string())
                    .collect();
                own.sort();
                (l.name.clone(), own)
            })
            .collect()
    })
}

/// Two refreshes in a row: at least one of them started after everything before the call.
fn settle(rig: &mut Rig, git: &Entity<Git>) {
    let rev = git.read_with(&rig.cx, |g, _| g.revision);
    refresh(rig, git);
    refresh(rig, git);
    wait(rig, git, "a refresh after the failure", |g| g.revision >= rev + 2);
}

fn automatic_lists(rig: &Rig, scope: ide_workspace::settings::SettingsScope) {
    set_setting(rig, scope, "vcs.createChangelistsAutomatically", "true");
}

#[gpui_kit::test]
fn a_conflicting_cherry_pick_puts_its_changes_in_a_list_named_after_the_commit(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, side) = pick_setup(&mut rig);
    automatic_lists(&rig, ide_workspace::settings::SettingsScope::Global);
    let active = git.read_with(&rig.cx, |g, _| g.lists.active.clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.cherry_pick(vec![side], cx)));
    wait(&mut rig, &git, "the new list", |g| g.lists.lists.len() == 2);
    // A status read while git still works can have the first file without the second.
    wait(&mut rig, &git, "both files", |g| {
        ["a.txt", "s.txt"].iter().all(|p| g.changes.iter().any(|c| c.rel_path == *p))
    });
    assert!(dir.join("s.txt").exists());
    let lists = lists_of(&git, &rig);
    assert_eq!(lists[1], ("side edit".to_owned(), vec!["a.txt".to_owned(), "s.txt".to_owned()]), "{lists:?}");
    assert_eq!(lists[0].1, vec!["b.txt".to_owned()], "{lists:?}");
    assert_eq!(git.read_with(&rig.cx, |g, _| g.lists.active.clone()), active);
}

#[gpui_kit::test]
fn a_conflicting_revert_puts_its_changes_in_a_list_named_after_the_commit(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    commit_all(&dir, "add b");
    edit_a(&dir, "from x");
    std::fs::write(dir.join("s.txt"), "s\n").unwrap();
    let x = commit_all(&dir, "x edit");
    edit_a(&dir, "from y");
    commit_all(&dir, "y edit");
    std::fs::write(dir.join("b.txt"), "b local\n").unwrap();
    refresh(&mut rig, &git);
    show_log(&mut rig, &git, false);
    wait(&mut rig, &git, "the log and the local change", |g| g.log.iter().any(|c| c.id == x) && !g.changes.is_empty());
    automatic_lists(&rig, ide_workspace::settings::SettingsScope::Global);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.revert_commits(vec![x], cx)));
    wait(&mut rig, &git, "the new list", |g| g.lists.lists.len() == 2);
    // A status read while git still works can have the first file without the second.
    wait(&mut rig, &git, "both files", |g| {
        ["a.txt", "s.txt"].iter().all(|p| g.changes.iter().any(|c| c.rel_path == *p))
    });
    let lists = lists_of(&git, &rig);
    assert_eq!(lists[1], ("x edit".to_owned(), vec!["a.txt".to_owned(), "s.txt".to_owned()]), "{lists:?}");
    assert_eq!(lists[0].1, vec!["b.txt".to_owned()], "{lists:?}");
}

#[gpui_kit::test]
fn a_conflicting_cherry_pick_adds_no_list_while_the_option_is_off(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir, side) = pick_setup(&mut rig);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.cherry_pick(vec![side], cx)));
    wait(&mut rig, &git, "the failure", |g| !g.output.is_empty());
    settle(&mut rig, &git);
    wait(&mut rig, &git, "the conflict", |g| g.changes.iter().any(|c| c.rel_path == "a.txt"));
    assert_eq!(lists_of(&git, &rig).len(), 1, "{:?}", lists_of(&git, &rig));
}

#[gpui_kit::test]
fn a_refused_cherry_pick_adds_no_list(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let base = git_cli(&dir, &["branch", "--show-current"]).trim().to_owned();
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    let text: String =
        (1..=40).map(|i| if i == 30 { "from side\n".to_owned() } else { format!("line {i}\n") }).collect();
    std::fs::write(dir.join("a.txt"), text).unwrap();
    let side = commit_all(&dir, "side edit");
    git_cli(&dir, &["checkout", "-q", &base]);
    refresh(&mut rig, &git);
    show_log(&mut rig, &git, false);
    wait(&mut rig, &git, "the log", |g| g.log.iter().any(|c| c.id == side));
    automatic_lists(&rig, ide_workspace::settings::SettingsScope::Project);
    // the pick starts before any refresh has seen the file
    edit_a(&dir, "local");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.cherry_pick(vec![side], cx)));
    wait(&mut rig, &git, "the refusal", |g| !g.output.is_empty());
    settle(&mut rig, &git);
    wait(&mut rig, &git, "the refreshed tree", |g| g.changes.iter().any(|c| c.rel_path == "a.txt"));
    assert_eq!(lists_of(&git, &rig).len(), 1, "{:?}", lists_of(&git, &rig));
}

#[gpui_kit::test]
fn the_project_setting_turns_automatic_changelists_on(cx: &mut TestAppContext) {
    use ide_workspace::settings::SettingsScope::{Global, Project};
    let mut rig = rig(cx);
    let (git, _dir, side) = pick_setup(&mut rig);
    set_setting(&rig, Global, "vcs.createChangelistsAutomatically", "false");
    automatic_lists(&rig, Project);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.cherry_pick(vec![side], cx)));
    wait(&mut rig, &git, "the new list", |g| g.lists.lists.iter().any(|l| l.name == "side edit"));
}

#[gpui_kit::test]
fn a_pick_of_several_commits_names_the_list_after_the_operation(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, side) = pick_setup(&mut rig);
    git_cli(&dir, &["checkout", "-q", "side"]);
    std::fs::write(dir.join("t.txt"), "t\n").unwrap();
    git_cli(&dir, &["add", "t.txt"]);
    git_cli(&dir, &["commit", "-qm", "side two"]);
    let two = git_cli(&dir, &["rev-parse", "HEAD"]).trim().to_owned();
    git_cli(&dir, &["checkout", "-q", "-"]);
    show_log(&mut rig, &git, false);
    wait(&mut rig, &git, "both commits", |g| g.log.iter().any(|c| c.id == two) && g.log.iter().any(|c| c.id == side));
    automatic_lists(&rig, ide_workspace::settings::SettingsScope::Global);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.cherry_pick(vec![side, two], cx)));
    wait(&mut rig, &git, "the new list", |g| g.lists.lists.len() == 2);
    assert_eq!(lists_of(&git, &rig)[1].0, "Cherry-pick");
}

#[gpui_kit::test]
fn an_existing_list_of_that_name_is_reused_and_kept(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, side) = pick_setup(&mut rig);
    automatic_lists(&rig, ide_workspace::settings::SettingsScope::Global);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.edit_lists(|s| _ = ide_gpui::git::add_list(s, "side edit"), cx)));
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.cherry_pick(vec![side], cx)));
    wait(&mut rig, &git, "the files in the list", |g| {
        g.changes.iter().any(|c| c.rel_path == "s.txt") && g.lists.files.contains_key("s.txt")
    });
    let lists = lists_of(&git, &rig);
    assert_eq!(lists.len(), 2, "{lists:?}");
    assert_eq!(lists[1], ("side edit".to_owned(), vec!["a.txt".to_owned(), "s.txt".to_owned()]), "{lists:?}");
    git_cli(&dir, &["cherry-pick", "--abort"]);
    settle(&mut rig, &git);
    wait(&mut rig, &git, "the abort", |g| own_changes(g) == 1);
    assert_eq!(lists_of(&git, &rig).len(), 2, "a list that existed stays");
}

#[gpui_kit::test]
fn the_automatic_list_goes_away_when_the_pick_is_aborted(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, side) = pick_setup(&mut rig);
    automatic_lists(&rig, ide_workspace::settings::SettingsScope::Global);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.cherry_pick(vec![side], cx)));
    wait(&mut rig, &git, "the new list", |g| g.lists.lists.len() == 2 && g.lists.files.contains_key("s.txt"));
    git_cli(&dir, &["cherry-pick", "--abort"]);
    settle(&mut rig, &git);
    wait(&mut rig, &git, "the list removed", |g| g.lists.lists.len() == 1 && own_changes(g) == 1);
    assert_eq!(lists_of(&git, &rig)[0].1, vec!["b.txt".to_owned()]);
}

#[gpui_kit::test]
fn the_automatic_list_goes_away_when_the_pick_is_committed(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, side) = pick_setup(&mut rig);
    automatic_lists(&rig, ide_workspace::settings::SettingsScope::Global);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.cherry_pick(vec![side], cx)));
    wait(&mut rig, &git, "the new list", |g| g.lists.lists.len() == 2 && g.lists.files.contains_key("s.txt"));
    std::fs::write(dir.join("a.txt"), "resolved\n").unwrap();
    git_cli(&dir, &["add", "a.txt"]);
    git_cli(&dir, &["-c", "core.editor=true", "cherry-pick", "--continue"]);
    settle(&mut rig, &git);
    wait(&mut rig, &git, "the list removed", |g| g.lists.lists.len() == 1 && own_changes(g) == 1);
}

#[gpui_kit::test]
fn a_pick_that_stops_without_a_conflict_adds_no_list(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let base = git_cli(&dir, &["branch", "--show-current"]).trim().to_owned();
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    std::fs::write(dir.join("s.txt"), "s\n").unwrap();
    let side = commit_all(&dir, "side edit");
    git_cli(&dir, &["checkout", "-q", &base]);
    git_cli(&dir, &["config", "commit.gpgsign", "true"]);
    git_cli(&dir, &["config", "gpg.program", "false"]);
    refresh(&mut rig, &git);
    show_log(&mut rig, &git, false);
    wait(&mut rig, &git, "the log", |g| g.log.iter().any(|c| c.id == side));
    automatic_lists(&rig, ide_workspace::settings::SettingsScope::Global);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.cherry_pick(vec![side], cx)));
    wait(&mut rig, &git, "the failure", |g| !g.output.is_empty());
    settle(&mut rig, &git);
    wait(&mut rig, &git, "the pick left waiting", |g| {
        g.changes.iter().any(|c| c.rel_path == "s.txt") && g.info.as_ref().is_some_and(|i| i.operation.is_some())
    });
    assert_eq!(lists_of(&git, &rig).len(), 1, "{:?}", lists_of(&git, &rig));
}

/// Picks with the option on, lets `touch` change the automatic list while the pick waits, aborts it and
/// returns the lists once a refresh after the abort has run.
fn keep_after_abort(
    cx: &mut TestAppContext,
    touch: impl FnOnce(&mut ide_vcs::ChangelistState, &str) + 'static,
) -> Vec<(String, Vec<String>)> {
    let mut rig = rig(cx);
    let (git, dir, side) = pick_setup(&mut rig);
    automatic_lists(&rig, ide_workspace::settings::SettingsScope::Global);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.cherry_pick(vec![side], cx)));
    wait(&mut rig, &git, "the new list", |g| g.lists.lists.len() == 2 && g.lists.files.contains_key("s.txt"));
    let id = git.read_with(&rig.cx, |g, _| g.lists.lists[1].id.clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.edit_lists(|s| touch(s, &id), cx)));
    git_cli(&dir, &["cherry-pick", "--abort"]);
    settle(&mut rig, &git);
    wait(&mut rig, &git, "the abort", |g| own_changes(g) == 1);
    lists_of(&git, &rig)
}

#[gpui_kit::test]
fn an_automatic_list_the_user_made_active_stays(cx: &mut TestAppContext) {
    let lists = keep_after_abort(cx, |s, id| s.active = id.to_owned());
    assert_eq!(lists.len(), 2, "{lists:?}");
}

#[gpui_kit::test]
fn an_automatic_list_the_user_renamed_stays(cx: &mut TestAppContext) {
    let lists =
        keep_after_abort(cx, |s, id| s.lists.iter_mut().filter(|l| l.id == id).for_each(|l| l.name = "mine".into()));
    assert_eq!(lists.len(), 2, "{lists:?}");
    assert_eq!(lists[1].0, "mine");
}

#[gpui_kit::test]
fn an_automatic_list_with_a_file_still_changed_stays(cx: &mut TestAppContext) {
    let lists = keep_after_abort(cx, |s, id| ide_gpui::git::move_files(s, &["b.txt".to_owned()], id));
    assert_eq!(lists.len(), 2, "{lists:?}");
    assert_eq!(lists[1].1, vec!["b.txt".to_owned()]);
}

#[gpui_kit::test]
fn two_quick_list_edits_both_survive_a_refresh(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir) = repo(&mut rig);
    rig.cx.update(|_, cx| {
        git.update(cx, |g, cx| {
            g.edit_lists(|s| _ = ide_gpui::git::add_list(s, "one"), cx);
            g.edit_lists(|s| _ = ide_gpui::git::add_list(s, "two"), cx);
        })
    });
    settle(&mut rig, &git);
    let names: Vec<String> = lists_of(&git, &rig).into_iter().map(|l| l.0).collect();
    assert_eq!(names, ["Changes", "one", "two"]);
}

/// A merge that conflicts in the imports of `C.java`.
#[gpui_kit::test]
fn conflicts_of_java_imports_resolve_to_both_sides_when_asked(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let write = |imports: &str| {
        std::fs::write(dir.join("C.java"), format!("package p;\n\n{imports}\nclass C {{\n}}\n")).unwrap();
        git_cli(&dir, &["add", "-A"]);
        git_cli(&dir, &["commit", "-qm", "imports"]);
    };
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    write("import a.A;\n");
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    write("import a.A;\nimport a.Side;\n");
    git_cli(&dir, &["checkout", "-q", &base]);
    write("import a.A;\nimport a.Main;\n");
    git_conflict(&dir, &["merge", "side"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the conflict", |g| !ide_gpui::git::ConflictsDialog::conflicted(g).is_empty());
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.conflicts().clone());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.until("the panes", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    let text = |rig: &Rig| dialog.read_with(&rig.cx, |d, cx| d.result().unwrap().read(cx).value().to_string());
    assert!(text(&rig).contains("<<<<<<<"), "off until asked");
    let result = dialog.read_with(&rig.cx, |d, _| d.result().unwrap().clone());
    let brace = text(&rig).find("{").unwrap();
    result.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(brace..brace, cx));
    rig.cx.run_until_parked();
    assert_eq!(dialog.read_with(&rig.cx, |d, cx| d.brace_ranges(cx))[1], [brace..brace + 1, brace + 2..brace + 3]);

    let at = rig.cx.debug_bounds("conflict-imports").expect("the option of a Java file").center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    let want = "package p;\n\nimport a.A;\nimport a.Main;\nimport a.Side;\n\nclass C {\n}\n";
    assert_eq!(text(&rig), want);

    let path = dialog.read_with(&rig.cx, |d, _| d.selected().unwrap().clone());
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            result.update(cx, |r, cx| r.set_value("", window, cx));
            d.select(path, window, cx)
        })
    });
    rig.until("the file again", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    assert!(dialog.read_with(&rig.cx, |d, _| d.resolves_imports()));
}

#[gpui_kit::test]
fn a_resolved_file_leaves_the_conflicts_before_the_repository_is_read_again(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = conflicted_repo(&mut rig);
    // The conflicts at every notice of the model once the operation is over.
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = seen.clone();
    let _watch = rig.cx.update(|_, cx| {
        cx.observe(&git, move |git, cx| {
            let g = git.read(cx);
            if g.busy.is_none() {
                log.borrow_mut().push(ide_gpui::git::ConflictsDialog::conflicted(g).len());
            }
        })
    });
    let a = dir.join("a.txt");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.accept_side(vec![a.clone()], ide_vcs::ConflictSide::Theirs, cx)));
    rig.until("the operation", |_| !seen.borrow().is_empty());
    assert_eq!(seen.borrow()[0], 0, "gone with the operation, not with the refresh after it");
    wait(&mut rig, &git, "the refresh", |g| ide_gpui::git::ConflictsDialog::conflicted(g).is_empty());
    assert!(std::fs::read_to_string(&a).unwrap().contains("from side"));
}
