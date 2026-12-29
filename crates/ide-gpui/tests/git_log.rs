//! The Git Log through a real host: copy actions, containing branches, branch comparison and the Select… popup.

mod common;

use common::{Rig, git_cli, rig};
use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext};
use ide_gpui::git::{Git, LogPanel, RepoState};
use std::path::{Path, PathBuf};

fn wait(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && done(g)));
}

fn commit(dir: &Path, file: &str, message: &str) {
    let file = dir.join(file);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, message).unwrap();
    git_cli(dir, &["add", "-A"]);
    git_cli(dir, &["commit", "-qm", message]);
}

/// A repository on `main` filled by `fill`, with the log of its Git window on screen.
fn log(rig: &mut Rig, fill: impl FnOnce(&Path)) -> (Entity<Git>, PathBuf, Entity<LogPanel>) {
    rig.trust();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    wait(rig, &git, "the repository state", |g| g.repo == RepoState::NotRepo);
    let dir = rig.project();
    git_cli(&dir, &["init", "-q", "-b", "main"]);
    for args in [["user.name", "Tester"], ["user.email", "t@example.com"], ["commit.gpgsign", "false"]] {
        git_cli(&dir, &["config", args[0], args[1]]);
    }
    fill(&dir);
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Git, cx));
        git.update(cx, |g, cx| {
            g.refresh(cx);
            g.load_log(true, cx)
        });
    });
    wait(rig, &git, "the log", |g| !g.log.is_empty() && !g.branches.is_empty());
    rig.cx.run_until_parked();
    rig.cx.simulate_resize(gpui_kit::size(gpui_kit::px(1600.), gpui_kit::px(1200.)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_maximized(ide_gpui::workspace::ToolId::Git, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.log_panel());
    (git, dir, panel)
}

/// Draws what the last events changed: `debug_bounds` reads the last frame drawn.
fn redraw(rig: &mut Rig) {
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
}

fn click(rig: &mut Rig, selector: &'static str, modifiers: Modifiers) {
    redraw(rig);
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not on screen")).center();
    rig.cx.simulate_click(at, modifiers);
    redraw(rig);
}

fn right_click(rig: &mut Rig, selector: &'static str) {
    redraw(rig);
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not on screen")).center();
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(rig);
}

fn copied(rig: &mut Rig) -> Option<String> {
    rig.cx.read_from_clipboard().and_then(|c| c.text())
}

fn subjects(rig: &Rig, git: &Entity<Git>) -> Vec<String> {
    git.read_with(&rig.cx, |g, _| g.log.iter().map(|c| c.summary.clone()).collect())
}

fn select(rig: &mut Rig, git: &Entity<Git>, subject: &str) {
    let id = git.read_with(&rig.cx, |g, _| g.log.iter().find(|c| c.summary == subject).unwrap().id.clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.show_commit(id, cx)));
    wait(rig, git, "the details", |g| !g.commit_files.is_empty() && g.containing.is_some());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn copy_commit_message_takes_the_whole_messages_newest_first(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _, panel) = log(&mut rig, |dir| {
        commit(dir, "a.txt", "Add a parser");
        commit(dir, "b.txt", "Between");
        commit(dir, "c.txt", "Fix the parser\n\nExplain the change.");
    });
    // The older one first: the order of the log counts, not that of the clicks.
    select(&mut rig, &git, "Add a parser");
    let newest = git.read_with(&rig.cx, |g, _| g.log[0].id.clone());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick(newest, false, true, cx)));
    right_click(&mut rig, "git-row-summary-0");
    click(&mut rig, "git-commit-menu-15", Modifiers::none());
    rig.until("the clipboard", |cx| cx.read_from_clipboard().is_some());
    assert_eq!(copied(&mut rig).unwrap(), "Fix the parser\n\nExplain the change.\n\nAdd a parser");
}

fn two_topics(dir: &Path) {
    commit(dir, "a.txt", "base");
    git_cli(dir, &["checkout", "-qb", "one"]);
    commit(dir, "one.txt", "only one");
    git_cli(dir, &["checkout", "-qb", "two", "main"]);
    commit(dir, "two.txt", "only two");
    git_cli(dir, &["checkout", "-q", "main"]);
    commit(dir, "main.txt", "only main");
}

#[gpui_kit::test]
fn two_picked_branches_are_compared_and_their_names_copied(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _, _) = log(&mut rig, two_topics);
    let toggle = rig.cx.update(|_, cx| Modifiers::secondary_key(cx));
    click(&mut rig, "git-branch-one", toggle);
    click(&mut rig, "git-branch-two", toggle);
    assert!(git.read_with(&rig.cx, |g, _| g.filter.is_empty()), "picking does not filter");
    right_click(&mut rig, "git-branch-two");
    click(&mut rig, "git-branches-menu-11", Modifiers::none());
    assert_eq!(copied(&mut rig).unwrap(), "one\ntwo");

    right_click(&mut rig, "git-branch-one");
    click(&mut rig, "git-branches-menu-8", Modifiers::none());
    wait(&mut rig, &git, "what the second has", |g| g.log.len() == 1 && g.log[0].summary == "only two");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.compare_side(false, cx)));
    wait(&mut rig, &git, "what the first has", |g| g.log.len() == 1 && g.log[0].summary == "only one");
}

#[gpui_kit::test]
fn the_menu_of_several_branches_shows_their_file_differences_and_deletes_them(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, _) = log(&mut rig, two_topics);
    let toggle = rig.cx.update(|_, cx| Modifiers::secondary_key(cx));
    let ws = rig.ws.clone();
    let diff = |cx: &gpui_kit::App| ws.read(cx).editors().read(cx).diff_tab().is_some();
    assert!(!rig.cx.read(diff));
    click(&mut rig, "git-branch-one", toggle);
    click(&mut rig, "git-branch-two", toggle);
    right_click(&mut rig, "git-branch-two");
    click(&mut rig, "git-branches-menu-12", Modifiers::none());
    rig.until("the files that differ", |cx| cx.read(diff));
    assert!(git.read_with(&rig.cx, |g, _| g.filter.is_empty()), "the log is not filtered by the comparison");

    click(&mut rig, "git-branch-main", toggle);
    right_click(&mut rig, "git-branch-two");
    click(&mut rig, "git-branches-menu-5", Modifiers::none());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert!(overlay.read_with(&rig.cx, |o, _| o.title().is_none()), "the checked out branch is not deleted");
    rig.cx.simulate_keystrokes("escape");

    click(&mut rig, "git-branch-main", toggle);
    right_click(&mut rig, "git-branch-two");
    click(&mut rig, "git-branches-menu-5", Modifiers::none());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Delete", window, cx)));
    wait(&mut rig, &git, "the deletion", |g| g.branches.len() == 1);
    assert_eq!(git_cli(&dir, &["branch", "--format=%(refname:short)"]).trim(), "main");
}

#[gpui_kit::test]
fn update_selected_updates_every_picked_branch_with_an_upstream(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, _) = log(&mut rig, |dir| {
        two_topics(dir);
        let origin = dir.parent().unwrap().join("origin.git");
        git_cli(dir, &["init", "-q", "--bare", origin.to_str().unwrap()]);
        git_cli(dir, &["remote", "add", "origin", origin.to_str().unwrap()]);
        for branch in ["one", "two"] {
            git_cli(dir, &["push", "-q", "-u", "origin", branch]);
            git_cli(dir, &["branch", "-f", branch, &format!("{branch}~1")]);
        }
    });
    let toggle = rig.cx.update(|_, cx| Modifiers::secondary_key(cx));
    click(&mut rig, "git-branch-one", toggle);
    click(&mut rig, "git-branch-two", toggle);
    right_click(&mut rig, "git-branch-two");
    click(&mut rig, "git-branches-menu-7", Modifiers::none());
    let tip = |name: &str| git_cli(&dir, &["log", "-1", "--format=%s", name]).trim().to_owned();
    rig.until("both branches", |_| tip("one") == "only one" && tip("two") == "only two");
    wait(&mut rig, &git, "the update to end", |g| g.output.is_empty());
}

#[gpui_kit::test]
fn a_worktree_copies_its_name_branch_and_path(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, _) = log(&mut rig, |dir| {
        two_topics(dir);
        let tree = dir.parent().unwrap().join("tree-one");
        git_cli(dir, &["worktree", "add", "-q", tree.to_str().unwrap(), "one"]);
    });
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.show_worktrees(cx)));
    wait(&mut rig, &git, "the worktrees", |g| g.worktrees.len() == 2);
    let at = git.read_with(&rig.cx, |g, _| g.worktrees.iter().position(|w| w.branch.as_deref() == Some("one")));
    assert_eq!(at, Some(1));
    let path = dunce::canonicalize(dir.parent().unwrap().join("tree-one")).unwrap();
    for (item, text) in [
        ("git-worktree-menu-0", "tree-one".to_owned()),
        ("git-worktree-menu-1", "one".to_owned()),
        ("git-worktree-menu-2", path.display().to_string()),
    ] {
        right_click(&mut rig, "git-worktree-1");
        click(&mut rig, item, Modifiers::none());
        assert_eq!(copied(&mut rig).unwrap(), text);
    }
}

#[gpui_kit::test]
fn the_details_name_the_branches_that_contain_the_commit(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _, panel) = log(&mut rig, |dir| {
        two_topics(dir);
        for name in ["c", "d", "e"] {
            git_cli(dir, &["branch", name, "one"]);
        }
    });
    select(&mut rig, &git, "base");
    let names = panel.read_with(&rig.cx, |p, cx| p.containing_branches(cx).unwrap());
    assert_eq!(names, ["c", "d", "e", "main", "one", "two"]);
    assert!(rig.cx.debug_bounds("git-containing-4").is_some() && rig.cx.debug_bounds("git-containing-5").is_none());
    click(&mut rig, "git-containing-all", Modifiers::none());
    assert!(rig.cx.debug_bounds("git-containing-5").is_some(), "Show all");
    click(&mut rig, "git-containing-copy-1", Modifiers::none());
    assert_eq!(copied(&mut rig).unwrap(), "d");
    click(&mut rig, "git-containing-3", Modifiers::none());
    wait(&mut rig, &git, "the tip of main", |g| {
        g.selected.as_ref().is_some_and(|id| g.log.iter().any(|c| c.id == *id && c.summary == "only main"))
            && g.containing.as_ref().is_some_and(|b| b == &["main"])
    });
}

#[gpui_kit::test]
fn containing_branches_are_sorted_by_the_last_commit_when_asked(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _, panel) = log(&mut rig, |dir| {
        commit(dir, "a.txt", "base");
        git_cli(dir, &["branch", "a-old"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        commit(dir, "b.txt", "later");
    });
    select(&mut rig, &git, "base");
    let names = |rig: &Rig| panel.read_with(&rig.cx, |p, cx| p.containing_branches(cx).unwrap());
    assert_eq!(names(&rig), ["a-old", "main"]);
    click(&mut rig, "git-containing-sort", Modifiers::none());
    click(&mut rig, "git-log-options-1", Modifiers::none());
    assert_eq!(names(&rig), ["main", "a-old"]);
}

#[gpui_kit::test]
fn the_branches_pane_groups_by_directory_and_filters_on_a_click_until_told_otherwise(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _, panel) = log(&mut rig, |dir| {
        commit(dir, "a.txt", "base");
        git_cli(dir, &["branch", "feature/login"]);
    });
    let left = |rig: &mut Rig| rig.cx.debug_bounds("git-branch-feature/login").expect("the branch").size.width;
    let _ = left(&mut rig);
    let top = |rig: &mut Rig| rig.cx.debug_bounds("git-branch-feature/login").expect("the branch").top();
    let grouped = top(&mut rig);
    click(&mut rig, "git-branches-group", Modifiers::none());
    assert!(top(&mut rig) < grouped, "the row of the folder is gone");
    let file = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().read(cx).backend().dirs.data.clone());
    let saved = std::fs::read_to_string(file.join("git-log-view.json")).unwrap();
    assert!(saved.contains("\"group_by_directory\":false"), "{saved}");

    click(&mut rig, "git-branch-main", Modifiers::none());
    wait(&mut rig, &git, "the filter of one click", |g| g.filter.branches() == ["main"]);
    click(&mut rig, "git-branch-main", Modifiers::none());
    wait(&mut rig, &git, "no filter", |g| g.filter.is_empty());
    click(&mut rig, "git-branches-view", Modifiers::none());
    click(&mut rig, "git-log-options-3", Modifiers::none());
    assert!(!panel.read_with(&rig.cx, |p, _| p.view_options().click_filters));
    click(&mut rig, "git-branch-main", Modifiers::none());
    assert!(git.read_with(&rig.cx, |g, _| g.filter.is_empty()), "one click only selects");
    let at = rig.cx.debug_bounds("git-branch-main").unwrap().center();
    for click_count in [1, 2] {
        let (button, modifiers) = (MouseButton::Left, Modifiers::none());
        rig.cx.simulate_event(gpui_kit::MouseDownEvent {
            position: at,
            button,
            modifiers,
            click_count,
            first_mouse: false,
        });
        rig.cx.simulate_event(gpui_kit::MouseUpEvent { position: at, button, modifiers, click_count });
    }
    wait(&mut rig, &git, "the filter of a double click", |g| g.filter.branches() == ["main"]);
}

fn open_chooser(rig: &mut Rig, panel: &Entity<LogPanel>, user: bool) {
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.open_chooser(user, gpui_kit::point(gpui_kit::px(300.), gpui_kit::px(300.)), window, cx)
        })
    });
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn select_filters_the_log_by_several_branches_and_escape_changes_nothing(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _, panel) = log(&mut rig, two_topics);
    open_chooser(&mut rig, &panel, false);
    rig.cx.simulate_input("on");
    click(&mut rig, "git-choose-0", Modifiers::none());
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("git-choose").is_none(), "Escape closes it");
    assert!(git.read_with(&rig.cx, |g, _| g.filter.is_empty()));

    open_chooser(&mut rig, &panel, false);
    rig.cx.simulate_input("on");
    click(&mut rig, "git-choose-0", Modifiers::none());
    let other = panel.read_with(&rig.cx, |p, _| p.chooser_inputs().unwrap().1.clone());
    rig.cx.update(|window, cx| other.update(cx, |i, cx| i.set_value("two, one", window, cx)));
    click(&mut rig, "git-choose-ok", Modifiers::none());
    wait(&mut rig, &git, "both branches", |g| g.filter.branches() == ["one", "two"] && g.log.len() == 3);
    let mut shown = subjects(&rig, &git);
    shown.sort();
    assert_eq!(shown, ["base", "only one", "only two"]);
}

#[gpui_kit::test]
fn select_filters_the_log_by_several_users(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _, panel) = log(&mut rig, |dir| {
        for name in ["Ann", "Bob", "Cid"] {
            git_cli(dir, &["config", "user.name", name]);
            git_cli(dir, &["config", "user.email", &format!("{name}@example.com")]);
            commit(dir, &format!("{name}.txt"), name);
        }
    });
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.want_users(cx)));
    wait(&mut rig, &git, "the users", |g| g.users.len() == 3);
    // One author, as the menu of the filter picks it.
    let one = git.read_with(&rig.cx, |g, _| {
        let mut filter = g.filter.clone();
        filter.set_authors(vec![g.users[1].clone()]);
        filter
    });
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.set_filter(one, cx)));
    wait(&mut rig, &git, "one user", |g| g.log.len() == 1 && g.log[0].summary == "Bob");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.set_filter(Default::default(), cx)));
    open_chooser(&mut rig, &panel, true);
    click(&mut rig, "git-choose-0", Modifiers::none());
    click(&mut rig, "git-choose-2", Modifiers::none());
    rig.cx.simulate_keystrokes("enter");
    wait(&mut rig, &git, "two users", |g| g.filter.authors().len() == 2 && g.log.len() == 2);
    // Both of the picked people stand for all their identities.
    let dir = rig.project();
    git_cli(&dir, &["config", "user.name", "Cidney Roe"]);
    commit(&dir, "again.txt", "Cid again");
    rig.cx.update(|_, cx| {
        git.update(cx, |g, cx| {
            g.refresh(cx);
            g.load_users(cx)
        })
    });
    wait(&mut rig, &git, "the new identity", |g| g.users.len() == 4);
    let two = git.read_with(&rig.cx, |g, _| g.filter.clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.set_filter(two, cx)));
    wait(&mut rig, &git, "the second person's other identity", |g| g.log.len() == 3);
}

#[gpui_kit::test]
fn several_users_of_the_log_filter_each_stand_for_all_their_identities(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _, _) = log(&mut rig, |dir| {
        for (name, email) in [
            ("Ann Lee", "ann@old.example"),
            ("Ann Lee", "ann@new.example"),
            ("Bob", "bob@example.com"),
            ("Cid Roe", "cid@old.example"),
            ("Cid Roe", "cid@new.example"),
        ] {
            git_cli(dir, &["config", "user.name", name]);
            git_cli(dir, &["config", "user.email", email]);
            commit(dir, "a.txt", email);
        }
    });
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.want_users(cx)));
    wait(&mut rig, &git, "the users", |g| g.users.len() == 5);
    rig.cx.update(|_, cx| {
        git.update(cx, |g, cx| {
            let mut filter = g.filter.clone();
            filter.set_authors(g.people().into_iter().filter(|p| !p.starts_with("Bob")).collect());
            assert_eq!(filter.authors().len(), 2);
            g.set_filter(filter, cx)
        })
    });
    wait(&mut rig, &git, "every commit of both", |g| g.log.len() == 4 && g.log.iter().all(|c| c.author != "Bob"));
}

#[gpui_kit::test]
fn copy_in_the_changed_files_takes_the_names_of_the_selected_rows(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (git, _, _) = log(&mut rig, |dir| {
        std::fs::create_dir_all(dir.join("src/app")).unwrap();
        std::fs::write(dir.join("src/app/a.ts"), "a").unwrap();
        std::fs::write(dir.join("src/app/b.ts"), "b").unwrap();
        commit(dir, "README.md", "files");
    });
    select(&mut rig, &git, "files");
    let rows = git.read_with(&rig.cx, |g, _| g.commit_files.len());
    assert!(rows >= 3);
    // README.md, then the folder and its files.
    let folder = ["git-details-file-0", "git-details-file-1", "git-details-file-2", "git-details-file-3"];
    click(&mut rig, folder[2], Modifiers::none());
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-c" });
    let one = copied(&mut rig).unwrap();
    assert!(!one.contains('/') && !one.contains('\n'), "a file is its name: {one}");
    click(&mut rig, folder[0], Modifiers::none());
    click(&mut rig, folder[3], Modifiers::shift());
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-c" });
    let all = copied(&mut rig).unwrap();
    assert_eq!(all.lines().count(), 4, "{all}");
    assert!(all.lines().any(|l| l == "src/app") && all.contains("a.ts"), "{all}");
}

#[gpui_kit::test]
fn every_picked_branch_is_told_from_a_tag_of_the_same_name(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _, _) = log(&mut rig, |dir| {
        two_topics(dir);
        git_cli(dir, &["tag", "two", "main"]);
    });
    let both = git.read_with(&rig.cx, |g, _| {
        let mut filter = g.filter.clone();
        filter.set_branches(vec!["one".into(), "two".into()]);
        filter
    });
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.set_filter(both, cx)));
    wait(&mut rig, &git, "the commits of both branches", |g| {
        let mut found: Vec<_> = g.log.iter().map(|c| c.summary.as_str()).collect();
        found.sort();
        found == ["base", "only one", "only two"]
    });
}
