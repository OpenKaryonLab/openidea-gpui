//! The Commit tool window: the changes tree with ticks, the context menu, rollback and what a commit takes.

mod common;

use common::{Rig, git_cli, rig};
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};
use ide_gpui::git::{CommitPanel, Git, RepoState};
use ide_gpui::workspace::ToolId;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn wait(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && done(g)));
}

/// A trusted project that is a repository with `a.txt` and `b.txt` committed.
pub fn repo(rig: &mut Rig) -> (Entity<Git>, PathBuf) {
    rig.trust();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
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
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-m", "first"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(rig, &git, "a clean tree", |g| g.changes.is_empty() && g.branch_name().is_some());
    (git, dir)
}

pub fn panel(rig: &mut Rig) -> Entity<CommitPanel> {
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Commit, cx)));
    rig.ws.read_with(&rig.cx, |w, _| w.commit_panel())
}

pub fn bounds(rig: &mut Rig, selector: &'static str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no element {selector}"))
}

fn ticked(rig: &Rig, panel: &Entity<CommitPanel>, suffix: &str) -> Option<bool> {
    panel.read_with(&rig.cx, |p, _| p.visible().into_iter().find(|(k, _, _)| k.ends_with(suffix)).map(|r| r.2))
}

/// Three changes: a.txt modified (unstaged), b.txt modified and staged, n.txt untracked.
fn changed(rig: &mut Rig) -> (Entity<Git>, PathBuf, Entity<CommitPanel>) {
    let (git, dir) = repo(rig);
    std::fs::write(dir.join("a.txt"), "a changed\n").unwrap();
    std::fs::write(dir.join("b.txt"), "b changed\n").unwrap();
    std::fs::write(dir.join("n.txt"), "new\n").unwrap();
    git_cli(&dir, &["add", "b.txt"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(rig, &git, "three changes", |g| g.changes.len() == 3);
    let panel = panel(rig);
    rig.cx.run_until_parked();
    (git, dir, panel)
}

#[gpui_kit::test]
fn the_tree_has_groups_folders_and_ticks_that_choose_the_commit(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = changed(&mut rig);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/c.txt"), "c\n").unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "four changes", |g| g.changes.len() == 4);
    rig.cx.run_until_parked();
    let keys = panel.read_with(&rig.cx, |p, _| p.visible());
    assert!(keys.iter().any(|(k, d, _)| k == "list:default" && *d == 0), "{keys:?}");
    assert!(keys.iter().any(|(k, d, _)| k.starts_with("dir:list:unversioned:sub") && *d == 1), "{keys:?}");
    // The file rows are keyed by the file's path, with the platform's separator.
    let c_txt = Path::new("sub").join("c.txt").display().to_string();
    assert!(keys.iter().any(|(k, d, _)| k.ends_with(&c_txt) && *d == 2), "{keys:?}");
    assert_eq!(ticked(&rig, &panel, "b.txt"), Some(true), "a staged file starts ticked");
    assert_eq!(ticked(&rig, &panel, "a.txt"), Some(true), "a changed tracked file starts ticked");
    assert_eq!(ticked(&rig, &panel, "n.txt"), Some(false), "an unversioned file is opt-in");
    assert_eq!(ticked(&rig, &panel, &c_txt), Some(false));

    let at = bounds(&mut rig, "commit-collapse-all").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.visible().len()), 2, "only the two group rows are left");
    let at = bounds(&mut rig, "commit-expand-all").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
    let at = bounds(&mut rig, "commit-file-b.txt-check").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(ticked(&rig, &panel, "b.txt"), Some(false));
    // the ticks never touch the index
    assert_eq!(git_cli(&dir, &["diff", "--cached", "--name-only"]).trim(), "b.txt");

    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.message().update(cx, |m, cx| m.set_value("take a", window, cx)))
    });
    let at = bounds(&mut rig, "commit-button").center();
    rig.cx.simulate_click(at, Modifiers::none());
    wait(&mut rig, &git, "the commit", |g| g.changes.len() == 3);
    assert_eq!(git_cli(&dir, &["show", "--name-only", "--format=%s", "HEAD"]).trim(), "take a\n\na.txt");
    assert_eq!(
        git_cli(&dir, &["diff", "--cached", "--name-only"]).trim(),
        "b.txt",
        "the unticked staged file stays staged"
    );
}

#[gpui_kit::test]
fn double_click_opens_the_diff_and_the_menu_rolls_back_after_asking(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = changed(&mut rig);
    let at = bounds(&mut rig, "commit-file-a.txt").center();
    let down = |click_count| MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count,
        first_mouse: false,
    };
    rig.cx.simulate_event(down(1));
    rig.cx.simulate_event(MouseUpEvent {
        position: at,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    rig.cx.simulate_event(down(2));
    rig.cx.simulate_event(MouseUpEvent {
        position: at,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
    });
    let ws = rig.ws.clone();
    rig.until("the diff tab", |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).diff_tab().is_some_and(|(t, front)| front && t.read(cx).title() == "a.txt")
        })
    });

    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    let at = bounds(&mut rig, "commit-menu-5").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a changed\n", "nothing is lost before the answer");
    rig.cx.update(|window, cx| {
        let overlay = rig.ws.read(cx).overlay().clone();
        overlay.update(cx, |o, cx| o.choose("Revert", window, cx))
    });
    wait(&mut rig, &git, "the rollback", |g| g.changes.len() == 2);
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a\n");
    assert!(panel.read_with(&rig.cx, |p, _| !p.menu_open()));
}

#[gpui_kit::test]
fn a_change_list_takes_files_and_the_commit_window_lists_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir, panel) = changed(&mut rig);
    rig.cx.update(|_, cx| {
        git.update(cx, |g, cx| {
            g.edit_lists(
                |s| {
                    let id = ide_gpui::git::add_list(s, "Work");
                    ide_gpui::git::move_files(s, &["a.txt".into()], &id);
                },
                cx,
            )
        })
    });
    rig.cx.run_until_parked();
    let keys: Vec<String> = panel.read_with(&rig.cx, |p, _| p.visible().into_iter().map(|r| r.0).collect());
    let work = keys.iter().position(|k| k.starts_with("list:list-")).expect("the new list");
    assert!(keys[work + 1].ends_with("a.txt"), "{keys:?}");
    let file = rig.project().join(".openidea/changelists.json");
    rig.until("the list is saved", |_| std::fs::read_to_string(&file).is_ok_and(|s| s.contains("Work")));
}

#[gpui_kit::test]
fn author_sign_off_hooks_history_and_commit_and_push(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = changed(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    let hook = dir.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
    Command::new("chmod").args(["+x", hook.to_str().unwrap()]).status().unwrap();

    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.message().update(cx, |m, cx| m.set_value("msg one", window, cx)))
    });
    let at = bounds(&mut rig, "commit-options-button").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.message_author().update(cx, |a, cx| a.set_value("Other Person <o@example.com>", window, cx))
        })
    });
    let at = bounds(&mut rig, "commit-sign-off").center();
    rig.cx.simulate_click(at, Modifiers::none());
    let at = bounds(&mut rig, "commit-push-button").center();
    rig.cx.simulate_click(at, Modifiers::none());
    wait(&mut rig, &git, "the hook to refuse", |g| !g.output.is_empty());
    assert_eq!(git_cli(&dir, &["log", "--format=%s"]).trim(), "first", "a refusing hook stops the commit");

    let at = bounds(&mut rig, "commit-hooks").center();
    rig.cx.simulate_click(at, Modifiers::none());
    let at = bounds(&mut rig, "commit-push-button").center();
    rig.cx.simulate_click(at, Modifiers::none());
    wait(&mut rig, &git, "the commit and the push", |g| {
        g.info.as_ref().is_some_and(|i| i.upstream.is_some() && i.ahead == 0) && g.history.len() == 1
    });
    assert_eq!(git_cli(&dir, &["log", "-1", "--format=%an|%ae|%s"]).trim(), "Other Person|o@example.com|msg one");
    assert!(git_cli(&dir, &["log", "-1", "--format=%B"]).contains("Signed-off-by:"));
    assert_eq!(git_cli(&bare, &["log", "--format=%s", "-1", "--all"]).trim(), "msg one");

    let at = bounds(&mut rig, "commit-history-button").center();
    rig.cx.simulate_click(at, Modifiers::none());
    assert!(panel.read_with(&rig.cx, |p, _| p.history_open()));
    let at = bounds(&mut rig, "commit-history-0").center();
    rig.cx.simulate_click(at, Modifiers::none());
    assert_eq!(panel.read_with(&rig.cx, |p, cx| p.message().read(cx).value().to_string()), "msg one");
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_commit_whose_hook_never_returns_can_be_cancelled(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = changed(&mut rig);
    let (hook, started) = (dir.join(".git/hooks/pre-commit"), rig.dir.path().join("started"));
    std::fs::write(&hook, format!("#!/bin/sh\necho > '{}'\nsleep 120\n", started.display())).unwrap();
    Command::new("chmod").args(["+x", hook.to_str().unwrap()]).status().unwrap();
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.message().update(cx, |m, cx| m.set_value("msg one", window, cx)))
    });
    let at = bounds(&mut rig, "commit-button").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.until("the hook to start", |_| started.exists());
    let at = bounds(&mut rig, "commit-cancel").center();
    rig.cx.simulate_click(at, Modifiers::none());
    wait(&mut rig, &git, "the commit to stop", |g| !g.committing() && g.output.is_empty());
    assert_eq!(git_cli(&dir, &["log", "--format=%s"]).trim(), "first", "nothing is committed");
    assert!(rig.cx.debug_bounds("commit-cancel").is_none(), "Cancel goes with the commit");
}

#[gpui_kit::test]
fn cmd_k_shows_the_commit_window_with_the_cursor_in_the_message(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, _dir) = repo(&mut rig);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.update(|window, cx| {
        let handle = gpui_kit::Focusable::focus_handle(rig.ws.read(cx), cx);
        window.focus(&handle, cx)
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-k");
    rig.cx.run_until_parked();
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.open_tools().0), Some(ToolId::Commit));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.commit_panel());
    let focused = rig.cx.update(|window, cx| {
        let message = panel.read(cx).message().clone();
        gpui_kit::Focusable::focus_handle(message.read(cx), cx).is_focused(window)
    });
    assert!(focused);
}

fn diff_tab(rig: &Rig) -> Entity<ide_gpui::difftab::DiffTab> {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().expect("a diff tab").0)
}

#[gpui_kit::test]
fn the_diff_tab_shows_words_modes_whitespace_folds_and_jumps(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::DiffMode;
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let old: String = (1..=60).map(|i| if i == 5 { "a  b\n".to_owned() } else { format!("line {i}\n") }).collect();
    std::fs::write(dir.join("a.txt"), &old).unwrap();
    git_cli(&dir, &["commit", "-qam", "wide"]);
    let new: String = (1..=60)
        .map(|i| match i {
            5 => "a b\n".to_owned(),
            50 => "line fifty\n".to_owned(),
            _ => format!("line {i}\n"),
        })
        .collect();
    std::fs::write(dir.join("a.txt"), new).unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "the change", |g| g.changes.len() == 1);
    let path = dir.join("a.txt");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(path, cx)));
    let tab = diff_tab(&rig);
    rig.until("the diff", |cx| tab.read_with(cx, |t, cx| !t.is_loading() && t.state().read(cx).files().len() == 1));
    let counts = |rig: &Rig| {
        tab.read_with(&rig.cx, |t, cx| {
            let f = &t.state().read(cx).files()[0];
            (f.additions(), f.deletions())
        })
    };
    assert_eq!(counts(&rig), (2, 2), "the whitespace change counts");
    assert_eq!(
        tab.read_with(&rig.cx, |t, cx| t.state().read(cx).context_lines()),
        Some(3),
        "unchanged parts start folded"
    );

    rig.cx.update(|window, cx| {
        tab.update(cx, |t, cx| {
            let options = ide_gpui::difftab::Options { ignore: ide_gpui::difftab::Ignore::Whitespace, ..t.options() };
            t.set_options(options, window, cx);
        })
    });
    rig.until("the whitespace to be ignored", |cx| tab.read_with(cx, |t, _| !t.is_loading() && t.ignores_whitespace()));
    assert_eq!(counts(&rig), (1, 1));

    let at = bounds(&mut rig, "diff-split").center();
    rig.cx.simulate_click(at, Modifiers::none());
    assert_eq!(tab.read_with(&rig.cx, |t, cx| t.state().read(cx).mode()), DiffMode::Split);
    let at = bounds(&mut rig, "diff-unified").center();
    rig.cx.simulate_click(at, Modifiers::none());
    assert_eq!(tab.read_with(&rig.cx, |t, cx| t.state().read(cx).mode()), DiffMode::Unified);

    let at = bounds(&mut rig, "diff-fold").center();
    rig.cx.simulate_click(at, Modifiers::none());
    assert_eq!(tab.read_with(&rig.cx, |t, cx| t.state().read(cx).context_lines()), None, "every line is shown");

    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.update(|window, cx| {
        let handle = gpui_kit::Focusable::focus_handle(tab.read(cx), cx);
        window.focus(&handle, cx)
    });
    rig.cx.simulate_keystrokes("ctrl-alt-shift-down");
    let at = bounds(&mut rig, "diff-previous").center();
    rig.cx.simulate_click(at, Modifiers::none());
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.jumps), 2);

    // the overview lane: a mark per change, 12 px wide, and a click on a mark shows its line
    let lane = bounds(&mut rig, "diff-lane");
    assert_eq!(f32::from(lane.size.width), 12.);
    let marks = tab.read_with(&rig.cx, |t, _| t.marks().to_vec());
    assert_eq!(marks.len(), 1, "the whitespace change is ignored: {marks:?}");
    let at = bounds(&mut rig, "diff-lane-mark-0").center();
    rig.cx.simulate_click(at, Modifiers::none());
    let shown = tab.read_with(&rig.cx, |t, cx| {
        let pos = gpui_kit::component::diff::DiffLinePosition::new(
            "a.txt",
            gpui_kit::component::diff::DiffSide::Modified,
            marks[0].new_line,
        );
        t.state().read(cx).has_line(&pos)
    });
    assert!(shown);

    // closing the tab leaves the file and the index alone
    let close = bounds(&mut rig, "diff-tab-close-0").center();
    rig.cx.simulate_click(close, Modifiers::none());
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().is_none()));
    assert!(git_cli(&dir, &["diff", "--cached", "--name-only"]).trim().is_empty());
}

fn commit_file(dir: &Path, name: &str, text: &str, message: &str) {
    std::fs::write(dir.join(name), text).unwrap();
    git_cli(dir, &["add", name]);
    git_cli(dir, &["commit", "-qm", message]);
}

fn notice(rig: &Rig) -> Option<String> {
    rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).notice().map(|(_, text)| text.clone()))
}

fn focus_workspace(rig: &mut Rig) {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.update(|window, cx| {
        let handle = gpui_kit::Focusable::focus_handle(rig.ws.read(cx), cx);
        window.focus(&handle, cx)
    });
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_push_dialog_shows_in_zen_mode(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_cli(&dir, &["push", "-q", "-u", "origin", "HEAD"]);
    commit_file(&dir, "c1.txt", "1\n", "second");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "one commit ahead", |g| g.info.as_ref().is_some_and(|i| i.ahead == 1));
    focus_workspace(&mut rig);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.toggle_view_mode(ide_gpui::modes::Mode::Zen, window, cx)));
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.sync_dialog().clone());
    rig.cx.simulate_keystrokes("cmd-shift-k");
    rig.until("the plan", |cx| dialog.read_with(cx, |d, _| d.plan().is_some()));
    bounds(&mut rig, "push-dialog-commit-0");
}

#[gpui_kit::test]
fn the_push_dialog_lists_the_commits_and_pushes_only_on_its_button(cx: &mut TestAppContext) {
    use ide_gpui::git::SyncMode;
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_cli(&dir, &["push", "-q", "-u", "origin", "HEAD"]);
    commit_file(&dir, "c1.txt", "1\n", "second");
    commit_file(&dir, "c2.txt", "2\n", "third");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "two commits ahead", |g| g.info.as_ref().is_some_and(|i| i.ahead == 2));
    focus_workspace(&mut rig);
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.sync_dialog().clone());

    rig.cx.simulate_keystrokes("cmd-shift-k");
    rig.until("the plan", |cx| dialog.read_with(cx, |d, _| d.plan().is_some()));
    assert_eq!(
        dialog.read_with(&rig.cx, |d, _| (d.mode(), d.plan().unwrap().commits.len())),
        (Some(SyncMode::Push), 2)
    );
    bounds(&mut rig, "push-dialog-commit-1");
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.mode()), None);
    assert_eq!(
        git_cli(&bare, &["log", "--format=%s", "-1", "--all"]).trim(),
        "first",
        "closing the dialog pushes nothing"
    );

    rig.cx.simulate_keystrokes("cmd-shift-k");
    rig.until("the plan again", |cx| dialog.read_with(cx, |d, _| d.plan().is_some()));
    let at = bounds(&mut rig, "push-dialog-run").center();
    rig.cx.simulate_click(at, Modifiers::none());
    wait(&mut rig, &git, "the push", |g| g.info.as_ref().is_some_and(|i| i.ahead == 0));
    assert_eq!(git_cli(&bare, &["log", "--format=%s", "-1", "--all"]).trim(), "third");
    assert!(notice(&rig).is_some_and(|n| n.starts_with("Pushed 2 commits to ")), "{:?}", notice(&rig));
}

#[gpui_kit::test]
fn the_update_dialog_rebases_and_says_what_it_did(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_cli(&dir, &["push", "-q", "-u", "origin", "HEAD"]);
    let other = rig.dir.path().join("other");
    git_cli(rig.dir.path(), &["clone", "-q", bare.to_str().unwrap(), other.to_str().unwrap()]);
    for args in [
        ["config", "user.name", "Other"],
        ["config", "user.email", "o@example.com"],
        ["config", "commit.gpgsign", "false"],
    ] {
        git_cli(&other, &args);
    }
    commit_file(&other, "theirs.txt", "t\n", "theirs");
    git_cli(&other, &["push", "-q"]);
    commit_file(&dir, "mine.txt", "m\n", "mine");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "one commit ahead", |g| g.info.as_ref().is_some_and(|i| i.ahead == 1));
    focus_workspace(&mut rig);

    rig.cx.simulate_keystrokes("cmd-t");
    // The dialog opens once the host has said whether it is wanted.
    rig.until("the update dialog", |cx| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("update-dialog-rebase").is_some()
    });
    let at = bounds(&mut rig, "update-dialog-rebase").center();
    rig.cx.simulate_click(at, Modifiers::none());
    let at = bounds(&mut rig, "update-dialog-run").center();
    rig.cx.simulate_click(at, Modifiers::none());
    wait(&mut rig, &git, "the update", |g| g.info.as_ref().is_some_and(|i| i.behind == 0));
    assert_eq!(git_cli(&dir, &["log", "--format=%s", "-2"]).trim(), "mine\ntheirs");
    assert!(git_cli(&dir, &["log", "--merges", "--format=%s"]).trim().is_empty(), "rebased, not merged");
    assert_eq!(notice(&rig).as_deref(), Some("Updated by rebase: 1 commit"));
}

fn update_project_without_the_dialog(
    cx: &mut TestAppContext,
    method: &str,
    popup: bool,
) -> (Rig, Entity<Git>, PathBuf) {
    use ide_workspace::settings::SettingsScope::Project;
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_cli(&dir, &["push", "-q", "-u", "origin", "HEAD"]);
    let other = rig.dir.path().join("other");
    git_cli(rig.dir.path(), &["clone", "-q", bare.to_str().unwrap(), other.to_str().unwrap()]);
    for args in [
        ["config", "user.name", "Other"],
        ["config", "user.email", "o@example.com"],
        ["config", "commit.gpgsign", "false"],
    ] {
        git_cli(&other, &args);
    }
    commit_file(&other, "theirs.txt", "t\n", "theirs");
    git_cli(&other, &["push", "-q"]);
    commit_file(&dir, "mine.txt", "m\n", "mine");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "one commit ahead", |g| g.info.as_ref().is_some_and(|i| i.ahead == 1));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    for (key, value) in
        [("vcs.confirmation.showUpdateOptions", "false".to_owned()), ("vcs.git.updateMethod", format!("\"{method}\""))]
    {
        ide_host::ops::project::settings_set(&backend.host, &backend.window, Project, key.into(), value).unwrap();
    }
    if popup {
        rig.cx.update(|window, cx| git.update(cx, |g, cx| g.popup_action("git-act-update", window, cx)));
    } else {
        focus_workspace(&mut rig);
        rig.cx.simulate_keystrokes("cmd-t");
    }
    rig.until("their commit", |_| dir.join("theirs.txt").exists());
    wait(&mut rig, &git, "the update", |g| g.info.as_ref().is_some_and(|i| i.behind == 0));
    assert!(rig.cx.debug_bounds("update-dialog-run").is_none(), "no dialog");
    (rig, git, dir)
}

#[gpui_kit::test]
fn update_project_rebases_without_the_dialog_when_its_options_are_hidden(cx: &mut TestAppContext) {
    let (rig, _git, dir) = update_project_without_the_dialog(cx, "rebase", false);
    assert!(git_cli(&dir, &["log", "--merges", "--format=%s"]).trim().is_empty(), "rebased, not merged");
    assert_eq!(notice(&rig).as_deref(), Some("Updated by rebase: 1 commit"));
}

#[gpui_kit::test]
fn update_project_merges_without_the_dialog_when_its_options_are_hidden(cx: &mut TestAppContext) {
    let (_rig, _git, dir) = update_project_without_the_dialog(cx, "merge", false);
    assert!(!git_cli(&dir, &["log", "--merges", "--format=%s"]).trim().is_empty(), "merged");
}

#[gpui_kit::test]
fn the_branch_popup_updates_without_the_dialog_when_its_options_are_hidden(cx: &mut TestAppContext) {
    let (_rig, _git, dir) = update_project_without_the_dialog(cx, "merge", true);
    assert!(!git_cli(&dir, &["log", "--merges", "--format=%s"]).trim().is_empty(), "merged");
}

#[gpui_kit::test]
fn cmd_alt_k_commits_the_ticked_files_and_pushes(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = changed(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.message().update(cx, |m, cx| m.set_value("by key", window, cx)))
    });
    focus_workspace(&mut rig);
    rig.cx.simulate_keystrokes("cmd-alt-k");
    wait(&mut rig, &git, "the commit and the push", |g| g.info.as_ref().is_some_and(|i| i.upstream.is_some()));
    assert_eq!(git_cli(&dir, &["log", "-1", "--format=%s"]).trim(), "by key");
}

#[gpui_kit::test]
fn a_forced_push_asks_first_and_a_new_push_dialog_starts_without_force(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    commit_file(&dir, "c1.txt", "1\n", "second");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "a commit to push", |g| g.info.is_some());
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.sync_dialog().clone());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());

    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.open_push(window, cx)));
    rig.until("the plan", |cx| dialog.read_with(cx, |d, _| d.plan().is_some()));
    rig.cx.update(|window, cx| {
        let target = dialog.read(cx).target().clone();
        target.update(cx, |t, cx| t.set_value("feature", window, cx));
        dialog.update(cx, |d, cx| d.set_options(false, true, true, false, cx));
        dialog.update(cx, |d, cx| d.run_push(window, cx));
    });
    rig.cx.run_until_parked();
    overlay.read_with(&rig.cx, |o, _| assert_eq!(o.title(), Some("Force Push")));
    assert!(git_cli(&bare, &["branch", "--list"]).trim().is_empty(), "nothing is pushed before the answer");
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));

    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.close(cx)));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.open_push(window, cx)));
    assert!(!dialog.read_with(&rig.cx, |d, _| d.force()), "force is off again in a new dialog");
}

#[gpui_kit::test]
fn a_refresh_that_started_before_a_list_edit_does_not_undo_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir, _panel) = changed(&mut rig);
    let before = git.read_with(&rig.cx, |g, _| g.revision);
    rig.cx.update(|_, cx| {
        git.update(cx, |g, cx| {
            g.refresh(cx);
            g.edit_lists(|s| drop(ide_gpui::git::add_list(s, "Late")), cx);
        })
    });
    wait(&mut rig, &git, "the refresh", |g| g.revision > before);
    assert!(git.read_with(&rig.cx, |g, _| g.lists.lists.iter().any(|l| l.name == "Late")));
}

#[gpui_kit::test]
fn closing_the_push_dialog_leaves_the_focus_in_the_workspace(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    commit_file(&dir, "c1.txt", "1\n", "second");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "a commit to push", |g| g.info.is_some());
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = dir.join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    std::fs::write(dir.join("a.txt"), "a changed\n").unwrap();
    let file = dir.join("a.txt");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(file, cx)));
    rig.until("the diff tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().is_some_and(|t| t.1)));
    assert!(!rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tab_is_shown(0)), "only the diff tab looks active");
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.sync_dialog().clone());
    for by_button in [true, false] {
        let gone = rig.cx.update(|window, cx| {
            let gone = cx.focus_handle();
            window.focus(&gone, cx);
            gone
        });
        rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.open_push(window, cx)));
        rig.until("the plan", |cx| dialog.read_with(cx, |d, _| d.plan().is_some()));
        drop(gone);
        if by_button {
            let at = bounds(&mut rig, "push-dialog-run").center();
            rig.cx.simulate_click(at, Modifiers::none());
        } else {
            rig.cx.simulate_keystrokes("escape");
        }
        rig.cx.run_until_parked();
        let ok = rig.cx.update(|window, cx| window.is_action_available(&ide_gpui::menus::ViewTerminal, cx));
        assert!(ok, "by_button {by_button}");
    }

    rig.cx.simulate_keystrokes("cmd-w");
    rig.cx.run_until_parked();
    let (files, diff) = rig.ws.read_with(&rig.cx, |w, cx| {
        let area = w.editors().read(cx);
        (area.tabs().len(), area.diff_tab().is_some())
    });
    assert_eq!((files, diff), (1, false), "cmd-w closes the diff tab in front, not the file behind it");
}

#[gpui_kit::test]
fn a_protected_branch_is_never_force_pushed(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    commit_file(&dir, "c1.txt", "1\n", "second");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "a commit to push", |g| g.info.is_some());
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.sync_dialog().clone());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.open_push(window, cx)));
    rig.until("the plan", |cx| dialog.read_with(cx, |d, _| d.plan().is_some()));
    rig.cx.update(|window, cx| {
        let target = dialog.read(cx).target().clone();
        target.update(cx, |t, cx| t.set_value("main", window, cx));
        dialog.update(cx, |d, cx| d.set_options(false, true, true, false, cx));
        dialog.update(cx, |d, cx| d.run_push(window, cx));
    });
    rig.cx.run_until_parked();
    overlay.read_with(&rig.cx, |o, _| assert_eq!(o.title(), None, "no force confirmation for a protected branch"));
    wait(&mut rig, &git, "the push", |_| git_cli(&bare, &["branch", "--list", "main"]).contains("main"));
}

#[gpui_kit::test]
fn the_branch_widget_shows_ahead_as_an_arrow_icon_and_not_as_text(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_cli(&dir, &["push", "-q", "-u", "origin", "HEAD"]);
    commit_file(&dir, "c1.txt", "1\n", "second");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "one commit ahead", |g| g.info.as_ref().is_some_and(|i| i.ahead == 1));
    let at = bounds(&mut rig, "git-outgoing").center();
    assert!(rig.cx.debug_bounds("git-incoming").is_none());
    rig.cx.simulate_click(at, Modifiers::none());
    wait(&mut rig, &git, "the outgoing commits", |g| g.log.len() == 1 && g.log[0].summary == "second");
    assert!(!rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).is_open()), "the marker does not open the popup");
}

#[gpui_kit::test]
fn the_branch_popup_starts_with_the_actions_of_the_web_widget(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir) = repo(&mut rig);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.git_bar().update(cx, |b, cx| b.toggle(cx))));
    rig.cx.run_until_parked();
    let (update, push) = (bounds(&mut rig, "git-act-update"), bounds(&mut rig, "git-act-push"));
    for id in ["git-act-commit", "git-act-sync", "git-act-new"] {
        bounds(&mut rig, id);
    }
    assert!(update.top() < push.top());
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.sync_dialog().clone());
    rig.cx.simulate_click(push.center(), Modifiers::none());
    rig.until("the push dialog", |cx| dialog.read_with(cx, |d, _| d.mode().is_some()));
    drop(git);
}

#[gpui_kit::test]
fn the_diff_tab_opens_side_by_side_with_icon_buttons(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::DiffMode;
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "the change", |g| g.changes.len() == 1);
    let path = dir.join("a.txt");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(path, cx)));
    let tab = diff_tab(&rig);
    rig.cx.run_until_parked();
    assert_eq!(tab.read_with(&rig.cx, |t, cx| t.state().read(cx).mode()), DiffMode::Split);
    let unified = bounds(&mut rig, "diff-unified");
    assert!(unified.size.width <= gpui_kit::px(26.), "an icon button, not a text one: {unified:?}");
}

#[gpui_kit::test]
fn the_commit_toolbar_has_update_view_options_and_preview_diff(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, _dir, panel) = changed(&mut rig);
    let at = bounds(&mut rig, "commit-update").center();
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.sync_dialog().clone());
    rig.cx.simulate_click(at, Modifiers::none());
    rig.until("the update dialog", |cx| dialog.read_with(cx, |d, _| d.mode().is_some()));
    dialog.update(&mut rig.cx, |d, cx| d.close(cx));
    let at = bounds(&mut rig, "commit-preview").center();
    rig.cx.simulate_click(at, Modifiers::none());
    assert!(panel.read_with(&rig.cx, |p, _| p.preview()));
    let at = bounds(&mut rig, "commit-file-a.txt").center();
    rig.cx.simulate_click(at, Modifiers::none());
    let ws = rig.ws.clone();
    rig.until("the preview", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().is_some()));
    let at = bounds(&mut rig, "commit-view-options").center();
    rig.cx.simulate_click(at, Modifiers::none());
    assert!(panel.read_with(&rig.cx, |p, _| p.view_menu_open()));
}

#[gpui_kit::test]
fn delete_in_the_change_menu_asks_and_removes_the_file(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, _panel) = changed(&mut rig);
    let at = bounds(&mut rig, "commit-file-a.txt").center();
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    let at = bounds(&mut rig, "commit-menu-12").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
    assert!(dir.join("a.txt").exists(), "nothing is deleted before the answer");
    rig.cx.update(|window, cx| {
        let overlay = rig.ws.read(cx).overlay().clone();
        overlay.update(cx, |o, cx| o.choose("Delete", window, cx))
    });
    wait(&mut rig, &git, "the deletion", |_| !dir.join("a.txt").exists());
}

#[gpui_kit::test]
fn delete_in_the_change_menu_stages_the_deletion_when_the_setting_says_so(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, _panel) = changed(&mut rig);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let on = ide_workspace::settings::SettingsScope::Project;
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        on,
        "vcs.confirmation.onDelete".into(),
        "\"silently\"".into(),
    )
    .unwrap();
    let at = bounds(&mut rig, "commit-file-a.txt").center();
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    let at = bounds(&mut rig, "commit-menu-12").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| {
        let overlay = rig.ws.read(cx).overlay().clone();
        overlay.update(cx, |o, cx| o.choose("Delete", window, cx))
    });
    wait(&mut rig, &git, "the deletion", |_| !dir.join("a.txt").exists());
    rig.until("the deletion staged", |_| git_cli(&dir, &["diff", "--cached", "--name-status"]).starts_with("D\ta.txt"));
}

#[gpui_kit::test]
fn ticking_amend_fills_the_message_with_the_last_commit_and_unticking_restores_the_text(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_, dir, panel) = changed(&mut rig);
    git_cli(&dir, &["commit", "--allow-empty", "-m", "the last one"]);
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.message().update(cx, |m, cx| m.set_value("draft", window, cx)))
    });
    let message =
        |cx: &mut gpui_kit::VisualTestContext| panel.read_with(cx, |p, cx| p.message().read(cx).value().to_string());
    let at = bounds(&mut rig, "git-amend").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.until("the last message", |cx| message(cx) == "the last one");
    let at = bounds(&mut rig, "git-amend").center();
    rig.cx.simulate_click(at, Modifiers::none());
    assert_eq!(message(&mut rig.cx), "draft");
}

#[gpui_kit::test]
fn amend_prefills_the_message_of_head_not_of_the_newest_commit_of_another_branch(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_, dir, panel) = changed(&mut rig);
    git_cli(&dir, &["commit", "--allow-empty", "-m", "head message"]);
    git_cli(&dir, &["checkout", "-q", "-b", "other"]);
    git_cli(&dir, &["commit", "--allow-empty", "-m", "tip of the other branch"]);
    git_cli(&dir, &["checkout", "-q", "-"]);
    let message =
        |cx: &mut gpui_kit::VisualTestContext| panel.read_with(cx, |p, cx| p.message().read(cx).value().to_string());
    let at = bounds(&mut rig, "git-amend").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.until("the head message", |cx| !message(cx).is_empty());
    assert_eq!(message(&mut rig.cx), "head message");
}

fn answer(rig: &mut Rig, label: &'static str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_stash_tab_stashes_applies_pops_and_drops(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a changed\n").unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "a change", |g| g.changes.len() == 1);
    let panel = panel(&mut rig);
    for selector in ["commit-tab-stash", "stash-new"] {
        let at = bounds(&mut rig, selector).center();
        rig.cx.simulate_click(at, Modifiers::default());
    }
    answer(&mut rig, "Stash");
    wait(&mut rig, &git, "the stash", |g| g.stashes.len() == 1 && g.changes.is_empty());
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a\n");
    assert!(bounds(&mut rig, "commit-tab-stash").size.width > gpui_kit::px(0.));

    let at = bounds(&mut rig, "stash-row-0").center();
    rig.cx.simulate_click(at, Modifiers::default());
    let stash = panel.read_with(&rig.cx, |p, _| p.stash().clone());
    rig.until("the stash's files", |cx| stash.read_with(cx, |s, _| s.files().len() == 1));
    let at = bounds(&mut rig, "stash-file-0").center();
    rig.cx.simulate_click(at, Modifiers::default());
    let ws = rig.ws.clone();
    rig.until("the diff of the stash", |cx| cx.read(|cx| rig_has_diff(&ws, cx)));

    let at = bounds(&mut rig, "stash-apply").center();
    rig.cx.simulate_click(at, Modifiers::default());
    wait(&mut rig, &git, "applied", |g| g.changes.len() == 1);
    assert_eq!(git.read_with(&rig.cx, |g, _| g.stashes.len()), 1, "Apply keeps the stash");
    git_cli(&dir, &["checkout", "a.txt"]);

    let at = bounds(&mut rig, "stash-pop").center();
    rig.cx.simulate_click(at, Modifiers::default());
    wait(&mut rig, &git, "popped", |g| g.changes.len() == 1 && g.stashes.is_empty());
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a changed\n");

    git_cli(&dir, &["stash"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "stashed again", |g| g.stashes.len() == 1);
    let at = bounds(&mut rig, "stash-drop").center();
    rig.cx.simulate_click(at, Modifiers::default());
    answer(&mut rig, "Drop");
    wait(&mut rig, &git, "dropped", |g| g.stashes.is_empty());
    assert_eq!(git_cli(&dir, &["stash", "list"]), "");
}

/// The shelf keeps its own files in the project, so the tree is clean when `a.txt` is.
fn touches_a(g: &Git) -> bool {
    g.changes.iter().any(|c| c.path.0.ends_with("a.txt"))
}

#[gpui_kit::test]
fn the_shelf_tab_shelves_shows_unshelves_and_deletes(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a changed\n").unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "a change", |g| g.changes.len() == 1);
    let panel = panel(&mut rig);
    rig.until("the change ticked", |cx| panel.read_with(cx, |p, _| p.checked().len() == 1));
    let at = bounds(&mut rig, "commit-shelve").center();
    rig.cx.simulate_click(at, Modifiers::default());
    answer(&mut rig, "Shelve");
    wait(&mut rig, &git, "the shelf", |g| g.shelves.len() == 1 && !touches_a(g));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a\n");

    let at = bounds(&mut rig, "commit-tab-shelf").center();
    rig.cx.simulate_click(at, Modifiers::default());
    let at = bounds(&mut rig, "shelf-row-0").center();
    rig.cx.simulate_click(at, Modifiers::default());
    let shelf = panel.read_with(&rig.cx, |p, _| p.shelf().clone());
    rig.until("the shelf's files", |cx| shelf.read_with(cx, |s, cx| s.files(cx).len() == 1));
    let at = bounds(&mut rig, "shelf-file-0").center();
    rig.cx.simulate_click(at, Modifiers::default());
    let ws = rig.ws.clone();
    rig.until("the diff of the shelf", |cx| cx.read(|cx| rig_has_diff(&ws, cx)));

    let at = bounds(&mut rig, "shelf-pop").center();
    rig.cx.simulate_click(at, Modifiers::default());
    wait(&mut rig, &git, "unshelved", |g| touches_a(g) && g.shelves.is_empty());
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a changed\n");

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.shelve("again".into(), vec![dir.join("a.txt")], cx)));
    wait(&mut rig, &git, "shelved again", |g| g.shelves.len() == 1 && !touches_a(g));
    let at = bounds(&mut rig, "shelf-delete").center();
    rig.cx.simulate_click(at, Modifiers::default());
    answer(&mut rig, "Delete");
    wait(&mut rig, &git, "deleted", |g| g.shelves.is_empty());
}

fn shelve_now(rig: &mut Rig, git: &Entity<Git>, files: Vec<PathBuf>) {
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.shelve("work".into(), files, cx)));
    wait(rig, git, "the shelf", |g| !g.shelves.is_empty());
}

#[gpui_kit::test]
fn an_untracked_file_is_shelved_and_comes_back(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("n.txt"), "new\n").unwrap();
    shelve_now(&mut rig, &git, vec![dir.join("n.txt")]);
    assert!(!dir.join("n.txt").exists());
    let id = git.read_with(&rig.cx, |g, _| g.shelves[0].id.clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.unshelve(id, true, cx)));
    wait(&mut rig, &git, "unshelved", |g| g.shelves.is_empty());
    assert_eq!(std::fs::read_to_string(dir.join("n.txt")).unwrap(), "new\n");
}

#[gpui_kit::test]
fn unshelve_saves_the_open_buffer_of_the_same_file_first(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let lines = |last: &str| format!("{}{last}\n", (1..12).map(|n| format!("l{n}\n")).collect::<String>());
    std::fs::write(dir.join("a.txt"), lines("l12")).unwrap();
    git_cli(&dir, &["commit", "-qam", "lines"]);
    std::fs::write(dir.join("a.txt"), lines("shelved")).unwrap();
    shelve_now(&mut rig, &git, vec![dir.join("a.txt")]);
    rig.cx.update(|window, cx| {
        let file = dir.join("a.txt");
        rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx))
    });
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("x".to_owned(), window, cx)));
    rig.until("the edit", |cx| view.read_with(cx, |v, _| v.is_dirty()));
    let id = git.read_with(&rig.cx, |g, _| g.shelves[0].id.clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.unshelve(id, true, cx)));
    wait(&mut rig, &git, "unshelved", |g| g.shelves.is_empty());
    let text = std::fs::read_to_string(dir.join("a.txt")).unwrap();
    assert!(text.starts_with("xl1\n"), "the buffer edit was saved: {text:?}");
    assert!(text.ends_with("shelved\n"), "the shelved change was applied: {text:?}");
}

#[gpui_kit::test]
fn a_conflicting_unshelve_keeps_the_shelf_and_rename_renames_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a changed\n").unwrap();
    shelve_now(&mut rig, &git, vec![dir.join("a.txt")]);
    std::fs::write(dir.join("a.txt"), "different\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "other"]);
    let panel = panel(&mut rig);
    for selector in ["commit-tab-shelf", "shelf-pop"] {
        let at = bounds(&mut rig, selector).center();
        rig.cx.simulate_click(at, Modifiers::default());
    }
    wait(&mut rig, &git, "the attempt", |_| true);
    rig.until("the conflict", |cx| git.read_with(cx, |g, _| g.output.contains("conflicts")));
    assert_eq!(git.read_with(&rig.cx, |g, _| g.shelves.len()), 1, "the shelf stays");

    let at = bounds(&mut rig, "shelf-rename").center();
    rig.cx.simulate_click(at, Modifiers::default());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned()).unwrap();
    rig.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value("renamed", window, cx)));
    answer(&mut rig, "OK");
    wait(&mut rig, &git, "renamed", |g| g.shelves.first().is_some_and(|s| s.name == "renamed"));
    drop(panel);
}

#[gpui_kit::test]
fn show_history_lists_the_commits_of_the_file_and_selecting_one_opens_its_diff(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a two\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "touch a"]);
    std::fs::write(dir.join("b.txt"), "b two\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "touch b"]);
    rig.cx.update(|window, cx| {
        let file = dir.join("a.txt");
        rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx))
    });
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(ide_gpui::menus::GitShowHistory);
    wait(&mut rig, &git, "the history", |g| g.histories.first().is_some_and(|t| t.rows.len() == 2));
    let (label, subjects): (String, Vec<_>) = git.read_with(&rig.cx, |g, _| {
        (g.histories[0].label(), g.histories[0].rows.iter().map(|r| r.summary.clone()).collect())
    });
    assert_eq!((label.as_str(), subjects), ("History: a.txt", vec!["touch a".to_owned(), "first".to_owned()]));
    assert_eq!(git.read_with(&rig.cx, |g, _| g.history_shown), Some(0));
    assert!(git.read_with(&rig.cx, |g, _| g.filter.is_empty()), "the Log keeps its filter");
    assert!(bounds(&mut rig, "git-tab-history-0").size.width > gpui_kit::px(0.));

    let at = bounds(&mut rig, "git-history-row-0").center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.until("the diff of the file", |cx| cx.read(|cx| rig_has_diff(&ws, cx)));

    rig.cx.dispatch_action(ide_gpui::menus::GitShowHistory);
    assert_eq!(git.read_with(&rig.cx, |g, _| g.histories.len()), 1, "the tab is focused, not opened twice");

    let at = bounds(&mut rig, "git-tab-close-0").center();
    rig.cx.simulate_click(at, Modifiers::default());
    wait(&mut rig, &git, "the tab closed", |g| g.histories.is_empty() && g.history_shown.is_none());
}

#[gpui_kit::test]
fn history_for_selection_lists_the_commits_that_touched_the_lines(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("s.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    git_cli(&dir, &["add", "s.txt"]);
    git_cli(&dir, &["commit", "-qm", "add s"]);
    std::fs::write(dir.join("s.txt"), "ONE\ntwo\nthree\nfour\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "change the first line"]);
    std::fs::write(dir.join("s.txt"), "ONE\ntwo\nthree\nFOUR\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "change the last line"]);
    rig.cx.update(|window, cx| {
        let file = dir.join("s.txt");
        rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx))
    });
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    let end = "one\ntwo\nthree\nFOUR".len();
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.state.update(cx, |s, cx| s.set_selected_range(14..end, cx))));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.selected_lines(cx).1), (3, 3));
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.state.update(cx, |s, cx| s.set_selected_range(9..end, cx))));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.selected_lines(cx).1), (2, 3));

    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.state.update(cx, |s, cx| s.set_selected_range(0..0, cx))));
    rig.cx.dispatch_action(ide_gpui::menus::GitShowHistoryForSelection);
    wait(&mut rig, &git, "the history of line 1", |g| g.histories.first().is_some_and(|t| !t.loading));
    let (label, subjects): (String, Vec<_>) = git.read_with(&rig.cx, |g, _| {
        (g.histories[0].label(), g.histories[0].rows.iter().map(|r| r.summary.clone()).collect())
    });
    assert_eq!(label, "History: s.txt:1");
    assert_eq!(subjects, ["change the first line", "add s"]);

    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.state.update(cx, |s, cx| s.set_selected_range(0..13, cx))));
    rig.cx.dispatch_action(ide_gpui::menus::GitShowHistoryForSelection);
    wait(&mut rig, &git, "the history of lines 1-3", |g| g.histories.len() == 2 && !g.histories[1].loading);
    let (label, n) = git.read_with(&rig.cx, |g, _| (g.histories[1].label(), g.histories[1].rows.len()));
    assert_eq!((label.as_str(), n), ("History: s.txt:1-3", 2));
    assert!(bounds(&mut rig, "git-tab-history-1").size.width > gpui_kit::px(0.));
}

fn rig_has_diff(ws: &Entity<ide_gpui::workspace::Workspace>, cx: &gpui_kit::App) -> bool {
    ws.read(cx).editors().read(cx).diff_tab().is_some()
}

/// Sets `edits` in the user settings and applies them, as the Settings dialog does.
fn apply_settings(rig: &mut Rig, edits: &[(&str, serde_json::Value)]) {
    use gpui_kit::AppContext as _;
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let draft = rig.cx.update(|_, cx| cx.new(|_| ide_gpui::settings::Draft::new(backend)));
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| {
            for (key, value) in edits {
                d.set(key, value.clone(), ide_gpui::settings::PageScope::Global, cx);
            }
        })
    });
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = ide_gpui::settings::Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_commit_settings_keep_a_chosen_sign_off_warn_about_the_message_and_ask_before_large_files(
    cx: &mut TestAppContext,
) {
    let mut rig = rig(cx);
    let (git, dir, panel) = changed(&mut rig);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_options(true, true, true, cx)));
    apply_settings(&mut rig, &[("editor.fontSize", serde_json::json!(15))]);
    assert!(panel.read_with(&rig.cx, |p, _| p.sign_off()), "an unrelated change keeps the chosen sign-off");
    apply_settings(&mut rig, &[("vcs.git.signOff", serde_json::json!(true))]);
    apply_settings(&mut rig, &[("vcs.git.signOff", serde_json::json!(false))]);
    assert!(!panel.read_with(&rig.cx, |p, _| p.sign_off()), "a change of the default itself resets it");

    apply_settings(&mut rig, &[("vcs.commit.subjectLimit", serde_json::json!(10))]);
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.message().update(cx, |m, cx| m.set_value("A subject that is long", window, cx)))
    });
    let problems = panel.read_with(&rig.cx, |p, cx| p.message_problems(cx));
    assert_eq!(problems, vec!["Subject is 22 characters long; the limit is 10".to_owned()]);

    apply_settings(&mut rig, &[("vcs.git.largeFileMb", serde_json::json!(1))]);
    std::fs::write(dir.join("n.txt"), vec![b'x'; 1_200_000]).unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    rig.cx.run_until_parked();
    let n = dunce::canonicalize(dir.join("n.txt")).unwrap();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_checked(std::slice::from_ref(&n), true, cx)));
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.commit(window, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    rig.until("the question", move |cx| o.read_with(cx, |o, _| o.is_open()));
    overlay.read_with(&rig.cx, |o, _| {
        assert_eq!(o.title(), Some("Commit a large file?"));
        assert!(o.body().is_some_and(|b| b.contains("n.txt (1.1 MB)")), "{:?}", o.body());
    });
    assert_eq!(git_cli(&dir, &["log", "--format=%s"]).trim(), "first", "nothing is committed before the answer");
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Commit Anyway", window, cx)));
    wait(&mut rig, &git, "the commit", |g| g.history.len() == 1);
    assert_eq!(git_cli(&dir, &["log", "-1", "--format=%s"]).trim(), "A subject that is long");
}

#[gpui_kit::test]
fn a_project_protected_branch_is_never_force_pushed(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let bare = rig.dir.path().join("remote.git");
    git_cli(rig.dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Project,
        "vcs.git.protectedBranches".into(),
        "\"release/*\"".into(),
    )
    .unwrap();
    commit_file(&dir, "c1.txt", "1\n", "second");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "a commit to push", |g| g.info.is_some());
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.sync_dialog().clone());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.open_push(window, cx)));
    rig.until("the plan", |cx| dialog.read_with(cx, |d, _| d.plan().is_some()));
    rig.cx.update(|window, cx| {
        let target = dialog.read(cx).target().clone();
        target.update(cx, |t, cx| t.set_value("release/1.0", window, cx));
        dialog.update(cx, |d, cx| d.set_options(false, true, true, false, cx));
        dialog.update(cx, |d, cx| d.run_push(window, cx));
    });
    rig.cx.run_until_parked();
    overlay.read_with(&rig.cx, |o, _| assert_eq!(o.title(), None, "no force confirmation for a protected branch"));
}

/// Commit Checks › Check TODO asks before committing changes that add TODO items; Clear initial commit
/// message off keeps the committed message in the box, on empties it.
#[gpui_kit::test]
fn check_todo_asks_first_and_the_message_stays_unless_cleared(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = changed(&mut rig);
    let set_message = |rig: &mut Rig, text: &'static str| {
        rig.cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.message().update(cx, |m, cx| m.set_value(text, window, cx)))
        })
    };
    let message = |rig: &Rig| panel.read_with(&rig.cx, |p, cx| p.message().read(cx).value().to_string());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());

    apply_settings(
        &mut rig,
        &[
            ("vcs.commit.checkTodo", serde_json::json!(true)),
            ("vcs.commit.clearInitialMessage", serde_json::json!(false)),
        ],
    );
    std::fs::write(dir.join("a.txt"), "a\n// TODO: finish\n").unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    rig.cx.run_until_parked();
    let a = dunce::canonicalize(dir.join("a.txt")).unwrap();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_checked(std::slice::from_ref(&a), true, cx)));
    set_message(&mut rig, "Add a todo");
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.commit(window, cx)));
    let o = overlay.clone();
    rig.until("the question", move |cx| o.read_with(cx, |o, _| o.is_open()));
    overlay.read_with(&rig.cx, |o, _| {
        assert_eq!(o.title(), Some("1 TODO item found"));
        assert!(o.body().is_some_and(|b| b.contains("a.txt:2: // TODO: finish")), "{:?}", o.body());
    });
    assert_eq!(git_cli(&dir, &["log", "--format=%s"]).trim(), "first", "nothing is committed before the answer");
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Commit Anyway", window, cx)));
    wait(&mut rig, &git, "the commit", |g| g.history.len() == 1);
    assert_eq!(git_cli(&dir, &["log", "-1", "--format=%s"]).trim(), "Add a todo");
    rig.cx.run_until_parked();
    assert_eq!(message(&rig), "Add a todo", "off, the message stays for the next commit");

    // A change that adds no TODO item commits without asking; on, the box is emptied.
    apply_settings(&mut rig, &[("vcs.commit.clearInitialMessage", serde_json::json!(true))]);
    let n = dunce::canonicalize(dir.join("n.txt")).unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_checked(std::slice::from_ref(&n), true, cx)));
    set_message(&mut rig, "Add n");
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.commit(window, cx)));
    wait(&mut rig, &git, "the second commit", |g| g.history.len() == 2);
    rig.cx.run_until_parked();
    assert!(!overlay.read_with(&rig.cx, |o, _| o.is_open()));
    assert_eq!(git_cli(&dir, &["log", "-1", "--format=%s"]).trim(), "Add n");
    assert_eq!(message(&rig), "");
}

#[gpui_kit::test]
fn staging_area_separates_partial_changes_and_checks_and_commits_only_the_index(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = changed(&mut rig);
    let b = dir.join("b.txt");
    std::fs::write(&b, "b\n// TODO: staged\n").unwrap();
    git_cli(&dir, &["add", "b.txt"]);
    std::fs::write(&b, "b\nworking copy only\n").unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "partial staging", |g| {
        g.changes.iter().any(|f| f.rel_path == "b.txt" && f.staged.is_some() && f.unstaged.is_some())
    });
    apply_settings(
        &mut rig,
        &[("vcs.git.stagingArea", serde_json::json!(true)), ("vcs.commit.checkTodo", serde_json::json!(true))],
    );
    let config = rig.dir.path().join("config");
    let persisted = || ide_workspace::SettingsStore::load(&config, Some(&dir)).effective().vcs.git.staging_area;
    assert!(persisted());
    let _ = bounds(&mut rig, "commit-group-Staged");
    let _ = bounds(&mut rig, "commit-group-Unstaged");
    assert!(rig.cx.debug_bounds("commit-new-list").is_none());
    assert!(rig.cx.debug_bounds("commit-file-b.txt-check").is_none());
    let rows = panel.read_with(&rig.cx, |p, _| p.visible());
    let both: Vec<_> = rows.iter().filter(|(key, _, _)| key.ends_with("b.txt")).collect();
    assert_eq!(both.len(), 2, "{rows:?}");
    assert_ne!(both[0].0, both[1].0);
    assert!(both[0].2 && !both[1].2);

    for (selector, count) in [("commit-file-n.txt-unstaged-action", 2), ("commit-file-n.txt-staged-action", 1)] {
        let at = bounds(&mut rig, selector).center();
        rig.cx.simulate_click(at, Modifiers::default());
        wait(&mut rig, &git, selector, |g| g.staged().len() == count);
    }

    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.message().update(cx, |m, cx| m.set_value("Index only", window, cx));
            p.commit(window, cx);
        })
    });
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the staged TODO check", |cx| overlay.read_with(cx, |o, _| o.is_open()));
    assert!(overlay.read_with(&rig.cx, |o, _| o.body().is_some_and(|b| b.contains("b.txt:2: // TODO: staged"))));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Commit Anyway", window, cx)));
    wait(&mut rig, &git, "a commit from the index", |g| g.history.len() == 1);
    assert_eq!(git_cli(&dir, &["show", "HEAD:b.txt"]), "b\n// TODO: staged\n");
    assert_eq!(git_cli(&dir, &["show", "HEAD:a.txt"]), "a\n");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "b\nworking copy only\n");

    apply_settings(&mut rig, &[("vcs.git.stagingArea", serde_json::json!(false))]);
    assert!(!persisted());
    let _ = bounds(&mut rig, "commit-file-a.txt-check");
    assert!(rig.cx.debug_bounds("commit-group-Staged").is_none());
}

#[gpui_kit::test]
fn unstaging_a_staged_rename_also_unstages_its_old_name(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let _panel = panel(&mut rig);
    apply_settings(&mut rig, &[("vcs.git.stagingArea", serde_json::json!(true))]);
    git_cli(&dir, &["mv", "a.txt", "moved.txt"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "a staged rename", |g| {
        g.staged().iter().any(|c| c.rel_path == "moved.txt" && c.renamed_from.as_deref() == Some("a.txt"))
    });
    let at = bounds(&mut rig, "commit-file-moved.txt-staged-action").center();
    rig.cx.simulate_click(at, Modifiers::default());
    wait(&mut rig, &git, "the rename unstaged", |g| !g.staged().iter().any(|c| c.rel_path == "moved.txt"));
    // A commit now must not delete a.txt without adding moved.txt.
    assert_eq!(git_cli(&dir, &["diff", "--cached", "--name-status"]), "");
    assert!(git.read_with(&rig.cx, |g, _| g.staged().is_empty()));
    assert!(git_cli(&dir, &["status", "--porcelain"]).contains("?? moved.txt"));
}

#[gpui_kit::test]
fn unstage_during_another_git_operation_says_why_nothing_happened(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let _panel = panel(&mut rig);
    apply_settings(&mut rig, &[("vcs.git.stagingArea", serde_json::json!(true))]);
    std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
    git_cli(&dir, &["add", "a.txt"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "a staged file", |g| g.staged().iter().any(|c| c.rel_path == "a.txt"));
    rig.cx.update(|_, cx| git.update(cx, |g, _| g.busy = Some("Fetching\u{2026}".into())));
    let at = bounds(&mut rig, "commit-file-a.txt-staged-action").center();
    rig.cx.simulate_click(at, Modifiers::default());
    let said = rig
        .ws
        .read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect::<Vec<_>>());
    assert!(said.iter().any(|t| t.contains("Fetching") && t.contains("Try again")), "{said:?}");
    assert_eq!(git_cli(&dir, &["diff", "--cached", "--name-only"]).trim(), "a.txt");
}

/// The changelist the change of `rel` is in, by name.
fn list_name(git: &Entity<Git>, rig: &Rig, rel: &str) -> String {
    git.read_with(&rig.cx, |g, _| {
        let id = ide_gpui::git::list_of(&g.lists, rel).to_owned();
        g.lists.lists.iter().find(|l| l.id == id).unwrap().name.clone()
    })
}

#[gpui_kit::test]
fn unshelve_goes_to_the_changelist_that_was_named_and_adds_a_new_one(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a changed\n").unwrap();
    shelve_now(&mut rig, &git, vec![dir.join("a.txt")]);
    let _panel = panel(&mut rig);
    for selector in ["commit-tab-shelf", "shelf-unshelve-into"] {
        let at = bounds(&mut rig, selector).center();
        rig.cx.simulate_click(at, Modifiers::default());
    }
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the question", |cx| overlay.read_with(cx, |o, _| o.is_open()));
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    rig.cx.simulate_input("Feature");
    answer(&mut rig, "Unshelve and Delete");
    wait(&mut rig, &git, "unshelved", |g| touches_a(g) && g.shelves.is_empty());
    assert_eq!(list_name(&git, &rig, "a.txt"), "Feature");

    // Shelved again as "work": the list of that name is preferred to the active one, whatever list the file was in.
    rig.cx.update(|_, cx| {
        git.update(cx, |g, cx| {
            g.edit_lists(
                |s| {
                    ide_gpui::git::add_list(s, "work");
                },
                cx,
            )
        })
    });
    shelve_now(&mut rig, &git, vec![dir.join("a.txt")]);
    wait(&mut rig, &git, "shelved", |g| !touches_a(g));
    let id = git.read_with(&rig.cx, |g, _| g.shelves[0].id.clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.unshelve(id, true, cx)));
    wait(&mut rig, &git, "unshelved again", |g| touches_a(g) && g.shelves.is_empty());
    assert_eq!(list_name(&git, &rig, "a.txt"), "work");
    assert_eq!(git.read_with(&rig.cx, |g, _| g.lists.lists.len()), 3, "a known name adds no list");
}

fn drag(rig: &mut Rig, from: &'static str, to: &'static str) {
    let (from, to) = (bounds(rig, from).center(), bounds(rig, to).center());
    rig.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    let near = from + gpui_kit::point(gpui_kit::px(6.), gpui_kit::px(3.));
    rig.cx.simulate_mouse_move(near, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn files_are_dragged_between_staged_and_unstaged(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _, _panel) = changed(&mut rig);
    apply_settings(&mut rig, &[("vcs.git.stagingArea", serde_json::json!(true))]);
    let staged = |g: &Git| g.staged().iter().map(|c| c.rel_path.clone()).collect::<Vec<_>>();
    assert_eq!(git.read_with(&rig.cx, |g, _| staged(g)), ["b.txt"]);
    drag(&mut rig, "commit-file-a.txt-unstaged", "commit-group-Staged");
    wait(&mut rig, &git, "a.txt staged", |g| staged(g).len() == 2);
    drag(&mut rig, "commit-file-b.txt-staged", "commit-file-n.txt-unstaged");
    wait(&mut rig, &git, "b.txt unstaged", |g| staged(g) == ["a.txt"]);
    // Dropped where it already is: nothing happens.
    drag(&mut rig, "commit-file-a.txt-staged", "commit-group-Staged");
    assert_eq!(git.read_with(&rig.cx, |g, _| (staged(g), g.busy.is_none())), (vec!["a.txt".to_owned()], true));
}

#[gpui_kit::test]
fn a_commit_closes_the_diff_of_a_file_it_left_without_changes(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = changed(&mut rig);
    let open = |rig: &mut Rig, name: &str| {
        let path = dir.join(name);
        rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(path, cx)));
        rig.cx.run_until_parked();
    };
    let commit = |rig: &mut Rig, name: &str| {
        let (all, one) = (panel.read_with(&rig.cx, |p, _| p.checked()), dir.join(name));
        rig.cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.set_checked(&all, false, cx);
                p.set_checked(&[one], true, cx);
                p.message().update(cx, |m, cx| m.set_value(name.to_owned(), window, cx));
                p.commit(window, cx);
            })
        });
        wait(rig, &git, "the commit", |g| !g.changes.iter().any(|c| c.rel_path == name));
        rig.cx.run_until_parked();
    };
    open(&mut rig, "a.txt");
    commit(&mut rig, "b.txt");
    assert!(rig.ws.read_with(&rig.cx, |w, cx| rig_has_diff(&rig.ws, cx) || w.editors().read(cx).diff_tab().is_some()));
    commit(&mut rig, "a.txt");
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().is_none()), "nothing left to show");
}

#[gpui_kit::test]
fn reformat_wraps_the_body_of_the_message_as_one_undoable_edit(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (_, _, panel) = changed(&mut rig);
    apply_settings(
        &mut rig,
        &[("vcs.commit.limitBody", serde_json::json!(true)), ("vcs.commit.bodyLimit", serde_json::json!(20))],
    );
    let long = "Subject\n\nA body line that is much too long\n\nFixes: #12 stays on its line";
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.message().update(cx, |m, cx| m.set_value(long, window, cx));
            p.focus_message(window, cx);
        })
    });
    let text = |rig: &Rig| panel.read_with(&rig.cx, |p, cx| p.message().read(cx).value().to_string());
    let at = bounds(&mut rig, "commit-reformat").center();
    rig.cx.simulate_click(at, Modifiers::default());
    let wrapped = "Subject\n\nA body line that is\nmuch too long\n\nFixes: #12 stays on its line";
    assert_eq!(text(&rig), wrapped);
    rig.cx.simulate_keystrokes(common::UNDO);
    assert_eq!(text(&rig), long, "one Undo brings the message back");
    rig.cx.simulate_keystrokes("cmd-alt-l");
    assert_eq!(text(&rig), wrapped);
}

#[gpui_kit::test]
fn the_message_completes_the_committed_files_and_the_authors_of_trailers(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (git, dir, panel) = changed(&mut rig);
    std::fs::write(dir.join("parser_core.rs"), "x\n").unwrap();
    git_cli(&dir, &["add", "parser_core.rs"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "the new file", |g| g.changes.iter().any(|c| c.rel_path == "parser_core.rs"));
    rig.cx.run_until_parked();
    // Seen between its creation and `git add` it was unversioned, and those start unticked.
    let files = [git.read_with(&rig.cx, |g, _| {
        g.changes.iter().find(|c| c.rel_path == "parser_core.rs").unwrap().path.to_path_buf()
    })];
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.set_checked(&files, true, cx);
            p.focus_message(window, cx)
        })
    });
    let shown = |rig: &Rig| panel.read_with(&rig.cx, |p, _| p.completions());
    let text = |rig: &Rig| panel.read_with(&rig.cx, |p, cx| p.message().read(cx).value().to_string());
    rig.cx.simulate_input("Fix pars");
    assert!(shown(&rig).0.is_empty());
    rig.cx.simulate_input("e");
    assert_eq!(shown(&rig), (vec!["parser_core.rs".to_owned()], None), "offered, not chosen");
    rig.cx.simulate_keystrokes("down enter");
    assert_eq!(text(&rig), "Fix parser_core.rs");
    assert!(shown(&rig).0.is_empty());

    rig.cx.simulate_keystrokes("enter enter");
    rig.cx.simulate_input("Co-authored-by: te");
    wait(&mut rig, &git, "the authors", |g| !g.users.is_empty());
    rig.cx.simulate_input("s");
    assert_eq!(shown(&rig), (vec!["Tester <t@example.com>".to_owned()], Some(0)));
    rig.cx.simulate_keystrokes("escape");
    assert!(shown(&rig).0.is_empty());
    rig.cx.simulate_input("t");
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(text(&rig), "Fix parser_core.rs\n\nCo-authored-by: Tester <t@example.com>");

    rig.cx.simulate_keystrokes("enter ctrl-space");
    assert!(shown(&rig).0.contains(&"a.txt".to_owned()) && shown(&rig).1 == Some(0), "{:?}", shown(&rig));
}

#[gpui_kit::test]
fn a_row_the_panel_cuts_off_names_its_whole_path(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, panel) = changed(&mut rig);
    let long = format!("{}/{}.txt", "folder_with_a_long_name", "file_with_a_very_long_name_".repeat(4));
    std::fs::create_dir_all(dir.join("folder_with_a_long_name")).unwrap();
    std::fs::write(dir.join(&long), "x\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "the file", |g| g.changes.iter().any(|c| c.rel_path == long));
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| {
        panel.read_with(cx, |p, _| {
            assert_eq!(p.row_tooltip(&long, window), Some(long.clone()));
            assert_eq!(p.row_tooltip("a.txt", window), None, "a row that fits needs none");
        })
    });
}

#[gpui_kit::test]
fn the_menu_opens_the_selected_files_in_their_application(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_, dir, panel) = changed(&mut rig);
    // A stand-in for the system's opener notes what it was asked to open.
    let bin = rig.dir.path().join("opener");
    std::fs::create_dir_all(&bin).unwrap();
    let (tool, log) = (bin.join(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }), bin.join("log"));
    std::fs::write(&tool, format!("#!/bin/sh\necho \"$1\" >> '{}'\n", log.display())).unwrap();
    common::make_executable(&tool);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let paths = std::iter::once(bin.clone()).chain(std::env::split_paths(&path));
    // SAFETY: only adds a folder in front; no other test of this file starts the opener.
    unsafe { std::env::set_var("PATH", std::env::join_paths(paths).unwrap()) };
    let at = bounds(&mut rig, "commit-file-a.txt").center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    assert!(panel.read_with(&rig.cx, |p, _| p.menu_open()));
    let at = bounds(&mut rig, "commit-menu-14").center();
    rig.cx.simulate_click(at, Modifiers::default());
    if cfg!(windows) {
        // The shell opens it there.
        rig.cx.run_until_parked();
        return assert_eq!(rig.cx.opened_path(), Some(dir.join("a.txt")));
    }
    rig.until("the opener", |_| std::fs::read_to_string(&log).is_ok_and(|t| t.ends_with('\n')));
    assert_eq!(std::fs::read_to_string(&log).unwrap().trim(), dir.join("a.txt").display().to_string());
}

#[gpui_kit::test]
fn a_missing_folder_dialog_is_reported_and_a_chosen_folder_is_returned(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let folder = rig.project();
    let mut answer = |a: Result<Option<Vec<PathBuf>>, &str>| {
        rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.chosen_folder(a, cx)))
    };
    assert_eq!(answer(Ok(Some(vec![folder.clone()]))), Some(folder));
    assert_eq!(answer(Ok(None)), None);
    assert_eq!(answer(Err("no desktop portal")), None);
    assert_eq!(notice(&rig).as_deref(), Some("Cannot open the folder dialog: no desktop portal"));
}

#[gpui_kit::test]
fn saving_a_gitignore_offers_once_to_unstage_the_new_files_it_matches(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("local.log"), "data\n").unwrap();
    std::fs::write(dir.join(".gitignore"), "# rules\n").unwrap();
    git_cli(&dir, &["add", "local.log"]);
    let (ws, file) = (rig.ws.clone(), dir.join(".gitignore"));
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("the ignore file", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let offers = |cx: &mut gpui_kit::VisualTestContext| -> Vec<(u64, String)> {
        overlay.read_with(cx, |o, _| {
            o.balloons()
                .iter()
                .filter(|e| e.text.starts_with("Unstage the new"))
                .map(|e| (e.id, e.text.clone()))
                .collect()
        })
    };
    let save = |rig: &mut Rig, text: &str| {
        rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert(text.to_owned(), window, cx)));
        rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
        let view = view.clone();
        rig.until("the save", |cx| view.read_with(cx, |v, _| !v.is_dirty()));
    };
    save(&mut rig, "*.log\n");
    rig.until("the offer", |cx| !offers(cx).is_empty());
    let (id, text) = offers(&mut rig.cx).remove(0);
    assert_eq!(
        text,
        "Unstage the new files matched by .gitignore? Git will ignore them and keep the local copies.\nlocal.log"
    );
    // The same files are not offered again; a newly matched one is, alone.
    std::fs::write(dir.join("more.tmp"), "data\n").unwrap();
    git_cli(&dir, &["add", "more.tmp"]);
    save(&mut rig, "*.tmp\n");
    rig.until("the second offer", |cx| offers(cx).len() == 2);
    assert!(offers(&mut rig.cx)[1].1.ends_with("\nmore.tmp"), "{:?}", offers(&mut rig.cx));

    let unstage = overlay.update(&mut rig.cx, |o, _| o.take_action(id, 0)).unwrap();
    rig.cx.update(|window, cx| unstage(window, cx));
    rig.until("the file unstaged", |_| !git_cli(&dir, &["ls-files"]).contains("local.log"));
    wait(&mut rig, &git, "the refresh", |g| !g.changes.iter().any(|c| c.rel_path == "local.log"));
    assert!(git_cli(&dir, &["ls-files"]).contains("more.tmp"), "only the files of that offer");
    assert_eq!(std::fs::read_to_string(dir.join("local.log")).unwrap(), "data\n");
}

#[gpui_kit::test]
fn the_log_filter_takes_the_branch_and_not_the_tag_of_the_same_name(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    git_cli(&dir, &["branch", "release"]);
    git_cli(&dir, &["commit", "--allow-empty", "-m", "second"]);
    git_cli(&dir, &["tag", "release"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "the branch", |g| g.branches.iter().any(|b| b.name == "release"));
    rig.cx.update(|_, cx| {
        git.update(cx, |g, cx| {
            let filter = ide_gpui::git::LogFilter { branch: Some("release".into()), ..Default::default() };
            g.set_filter(filter, cx)
        })
    });
    wait(&mut rig, &git, "the branch's commits", |g| {
        g.log.iter().map(|c| c.summary.as_str()).collect::<Vec<_>>() == ["first"]
    });
}

#[gpui_kit::test]
fn the_user_filter_lists_a_person_once_and_finds_all_their_commits(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    for (author, message) in [
        ("Ann Lee <ann@old.example>", "old address"),
        ("ann.lee <ann@new.example>", "new address"),
        ("Bob Ray <bob@example.com>", "other"),
    ] {
        git_cli(&dir, &["commit", "--allow-empty", "--author", author, "-m", message]);
    }
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.load_users(cx)));
    wait(&mut rig, &git, "the users", |g| g.people().iter().any(|p| p.starts_with("Bob")));
    let people = git.read_with(&rig.cx, |g, _| g.people());
    let ann: Vec<&String> = people.iter().filter(|p| p.to_lowercase().contains("ann")).collect();
    assert_eq!(ann.len(), 1, "{people:?}");
    let filter = ide_gpui::git::LogFilter { author: Some(ann[0].clone()), ..Default::default() };
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.set_filter(filter, cx)));
    wait(&mut rig, &git, "both of Ann's commits", |g| {
        g.log.iter().map(|c| c.summary.as_str()).collect::<Vec<_>>() == ["new address", "old address"]
    });
}

#[gpui_kit::test]
fn the_draft_amend_replaced_is_in_the_message_history_after_the_commit(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _, panel) = changed(&mut rig);
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.message().update(cx, |m, cx| m.set_value("my draft", window, cx)))
    });
    let at = bounds(&mut rig, "git-amend").center();
    rig.cx.simulate_click(at, Modifiers::none());
    let probe = panel.clone();
    rig.until("the last message", |cx| probe.read_with(cx, |p, cx| p.message().read(cx).value() == "first"));
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.commit(window, cx)));
    wait(&mut rig, &git, "the amended commit", |g| g.changes.len() == 1);
    let history = git.read_with(&rig.cx, |g, _| g.history.clone());
    assert_eq!(history, ["my draft", "first"]);
}

#[gpui_kit::test]
fn the_commit_shortcuts_work_in_the_message_and_in_the_tree(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (git, dir, panel) = changed(&mut rig);
    let subject = |dir: &Path| git_cli(dir, &["log", "-1", "--format=%s"]).trim().to_owned();
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.set_checked(&p.checked(), false, cx);
            p.set_checked(&[dir.join("a.txt")], true, cx);
            p.message().update(cx, |m, cx| m.set_value("from the message", window, cx));
            p.focus_message(window, cx);
        })
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-enter");
    wait(&mut rig, &git, "the first commit", |g| g.changes.len() == 2);
    assert_eq!(subject(&dir), "from the message");

    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.set_checked(&[dir.join("b.txt")], true, cx);
            p.message().update(cx, |m, cx| m.set_value("from the tree", window, cx));
        })
    });
    let at = bounds(&mut rig, "commit-file-b.txt").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-alt-enter");
    rig.until("the second commit", |_| subject(&dir) == "from the tree");
    // There is no remote: Commit and Push goes on to a push, which says so.
    wait(&mut rig, &git, "the push", |g| !g.output.is_empty());
}

#[gpui_kit::test]
fn the_files_of_a_stash_are_grouped_by_directory(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    for file in ["src/one/x.txt", "src/one/y.txt", "a.txt"] {
        let file = dir.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "changed\n").unwrap();
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["stash"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "the stash", |g| g.stashes.len() == 1);
    let panel = panel(&mut rig);
    let at = bounds(&mut rig, "commit-tab-stash").center();
    rig.cx.simulate_click(at, Modifiers::none());
    let stash = panel.read_with(&rig.cx, |p, _| p.stash().clone());
    rig.until("the stash's files", |cx| stash.read_with(cx, |s, _| s.files().len() == 3));
    bounds(&mut rig, "stash-file-2");
    assert!(rig.cx.debug_bounds("stash-dir-src/one").is_none(), "one list until the grouping is on");

    let at = bounds(&mut rig, "stash-by-dir").center();
    rig.cx.simulate_click(at, Modifiers::none());
    let at = bounds(&mut rig, "stash-dir-src/one").center();
    let x = stash.read_with(&rig.cx, |s, _| s.files().iter().position(|f| f.path == "src/one/x.txt").unwrap());
    let x: &'static str = format!("stash-file-{x}").leak();
    assert!(bounds(&mut rig, x).top() > at.y, "the file is under its folder");
    rig.cx.simulate_click(at, Modifiers::none());
    bounds(&mut rig, "stash-dir-src/one");
    assert!(rig.cx.debug_bounds(x).is_none(), "a closed folder hides its files");
}

/// The `commit` fixture: a button that writes the message, and a check that wants `type: ` before it.
fn with_commit_plugin(cx: &mut TestAppContext) -> (Rig, Entity<Git>, PathBuf, Entity<CommitPanel>) {
    let mut rig = rig(cx);
    let (git, dir, panel) = changed(&mut rig);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/commit");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.install_plugin(fixture, window, cx)));
    let o = overlay.clone();
    rig.until("the consent question", |cx| o.read_with(cx, |o, _| o.title().is_some()));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install", window, cx)));
    rig.until("its command", |cx| cx.read(|cx| !ide_gpui::plugins::commands(cx).is_empty()));
    (rig, git, dir, panel)
}

fn click(rig: &mut Rig, selector: &'static str) {
    let at = bounds(rig, selector).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_plugin_writes_the_message_of_the_ticked_changes(cx: &mut TestAppContext) {
    let (mut rig, _, dir, panel) = with_commit_plugin(cx);
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.set_checked(&[dir.join("a.txt"), dir.join("b.txt"), dir.join("n.txt")], false, cx);
            p.set_checked(&[dir.join("a.txt"), dir.join("n.txt")], true, cx);
        })
    });
    click(&mut rig, "plugin-tool-test.commit-describe");
    let field = panel.read_with(&rig.cx, |p, _| p.message().clone());
    rig.until("the message", |cx| field.read_with(cx, |m, _| m.value().starts_with("chore: ")));
    let message = field.read_with(&rig.cx, |m, _| m.value().to_string());
    assert!(message.contains("a.txt") && message.contains("n.txt") && !message.contains("b.txt"), "{message}");
}

#[gpui_kit::test]
fn a_plugins_check_holds_a_commit_until_the_user_insists_or_turns_it_off(cx: &mut TestAppContext) {
    let (mut rig, git, dir, panel) = with_commit_plugin(cx);
    std::fs::write(dir.join("a.txt"), "a\nDO NOT COMMIT\n").unwrap();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let commit = |rig: &mut Rig, message: &str, files: &[&str]| {
        let files: Vec<_> = files.iter().map(|f| dir.join(f)).collect();
        rig.cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.set_checked(&[dir.join("a.txt"), dir.join("b.txt"), dir.join("n.txt")], false, cx);
                p.set_checked(&files, true, cx);
                p.message().clone().update(cx, |m, cx| m.set_value(message.to_owned(), window, cx));
            })
        });
        click(rig, "commit-button");
    };
    let subjects = || git_cli(&dir, &["log", "--format=%s"]);

    commit(&mut rig, "no type", &["a.txt"]);
    let o = overlay.clone();
    rig.until("the question", |cx| o.read_with(cx, |o, _| o.title().is_some()));
    let asked = overlay.read_with(&rig.cx, |o, _| o.title().map(str::to_owned));
    assert_eq!(asked.as_deref(), Some("Commit checks found 2 problems"));
    assert_eq!(subjects(), "first\n");
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Show Problem", window, cx)));
    let ws = rig.ws.clone();
    rig.until("the marked line", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("a.txt")))
    });
    assert_eq!(subjects(), "first\n");

    commit(&mut rig, "still no type", &["b.txt"]);
    let o = overlay.clone();
    rig.until("the question", |cx| o.read_with(cx, |o, _| o.title() == Some("A commit check found a problem")));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Commit Anyway", window, cx)));
    wait(&mut rig, &git, "the commit", |g| g.changes.len() == 2);
    assert_eq!(subjects(), "still no type\nfirst\n");

    click(&mut rig, "commit-options-button");
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let at = bounds(&mut rig, "commit-check-test.commit/markers");
    rig.cx.simulate_click(at.origin + gpui_kit::point(gpui_kit::px(8.), gpui_kit::px(8.)), Modifiers::default());
    rig.until("the setting", |_| {
        host.global_settings.effective().vcs.commit.disabled_plugin_checks == ["test.commit/markers"]
    });
    commit(&mut rig, "nobody asks", &["n.txt"]);
    wait(&mut rig, &git, "the last commit", |g| g.changes.len() == 1);
    assert_eq!(subjects(), "nobody asks\nstill no type\nfirst\n");
}
