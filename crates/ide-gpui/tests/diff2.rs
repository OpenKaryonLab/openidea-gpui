//! Diffs of whole commits, branch comparisons, renames, single changes staged from the diff and a finished merge.

mod common;

use common::{Rig, git_cli, git_conflict, rig};
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::difftab::{DiffTab, Highlight, Ignore, Options};
use ide_gpui::git::{Git, RepoState};
use std::path::{Path, PathBuf};

fn wait(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && done(g)));
}

fn refresh(rig: &mut Rig, git: &Entity<Git>) {
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
}

fn lines(n: usize) -> String {
    (1..=n).map(|i| format!("line {i}\n")).collect()
}

/// A trusted repository with `a.txt` (40 lines) and `b.txt` committed.
fn repo(rig: &mut Rig) -> (Entity<Git>, PathBuf) {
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
    std::fs::write(dir.join("a.txt"), lines(40)).unwrap();
    std::fs::write(dir.join("b.txt"), lines(10)).unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "first"]);
    refresh(rig, &git);
    wait(rig, &git, "a clean tree", |g| g.changes.is_empty() && g.branch_name().is_some());
    (git, dir)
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

fn double_click(rig: &mut Rig, at: gpui_kit::Point<gpui_kit::Pixels>) {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent};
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

fn diff_tab(rig: &Rig) -> Entity<DiffTab> {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().expect("a diff tab").0)
}

fn loaded(rig: &mut Rig, tab: &Entity<DiffTab>, what: &str) {
    let tab = tab.clone();
    rig.until(what, |cx| tab.read_with(cx, |t, cx| !t.is_loading() && !t.state().read(cx).files().is_empty()));
}

fn set_options(rig: &mut Rig, tab: &Entity<DiffTab>, change: impl FnOnce(&mut Options)) {
    rig.cx.update(|window, cx| {
        tab.update(cx, |t, cx| {
            let mut o = t.options();
            change(&mut o);
            t.set_options(o, window, cx);
        })
    });
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    rig.cx.simulate_click(at, Modifiers::none());
}

#[gpui_kit::test]
fn a_commit_opens_as_one_diff_with_its_file_list_and_next_and_previous_file(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), lines(41)).unwrap();
    std::fs::write(dir.join("b.txt"), "other\n").unwrap();
    std::fs::write(dir.join("c.txt"), "new\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "three files"]);
    show_log(&mut rig, &git, true);
    let at = rig.cx.debug_bounds("git-details-file-0").expect("the first file").center();
    double_click(&mut rig, at);
    let tab = diff_tab(&rig);
    loaded(&mut rig, &tab, "the first file");
    assert_eq!(
        tab.read_with(&rig.cx, |t, _| (t.files().len(), t.file_index(), t.heading())),
        (3, 0, "a.txt".to_owned())
    );
    for i in 0..3 {
        assert!(
            rig.cx.debug_bounds(Box::leak(format!("diff-file-{i}").into_boxed_str())).is_some(),
            "file {i} is listed"
        );
    }
    assert!(rig.cx.debug_bounds("diff-previous-file").is_some());
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.file_counter()), "1/3 files");
    assert!(rig.cx.debug_bounds("diff-file-counter").is_some());
    click(&mut rig, "diff-next-file");
    rig.until("the second file", |cx| {
        tab.read_with(cx, |t, cx| t.file_index() == 1 && !t.is_loading() && !t.state().read(cx).files().is_empty())
    });
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.heading()), "b.txt");
    click(&mut rig, "diff-file-2");
    rig.until("the third file", |cx| {
        tab.read_with(cx, |t, cx| {
            t.file_index() == 2
                && !t.is_loading()
                && t.state().read(cx).files().first().is_some_and(|f| f.additions() == 1 && f.deletions() == 0)
        })
    });
    click(&mut rig, "diff-previous-file");
    rig.until("back to the second", |cx| tab.read_with(cx, |t, _| t.file_index() == 1));
}

#[gpui_kit::test]
fn next_difference_goes_on_to_the_next_file_on_a_second_press(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), lines(40).replacen("line 1\n", "ONE\n", 1)).unwrap();
    std::fs::write(dir.join("b.txt"), "other\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "two files"]);
    show_log(&mut rig, &git, true);
    let at = rig.cx.debug_bounds("git-details-file-0").expect("the first file").center();
    double_click(&mut rig, at);
    let tab = diff_tab(&rig);
    loaded(&mut rig, &tab, "the first file");
    rig.cx.run_until_parked();
    let index = |rig: &Rig| tab.read_with(&rig.cx, |t, _| t.file_index());
    // Past the only change of the file.
    for _ in 0..3 {
        if !tab.read_with(&rig.cx, |t, cx| t.state().read(cx).has_change(true)) {
            break;
        }
        click(&mut rig, "diff-next");
        rig.cx.run_until_parked();
    }
    assert_eq!(index(&rig), 0);
    click(&mut rig, "diff-next");
    rig.cx.run_until_parked();
    assert_eq!(index(&rig), 0, "the first press only says so");
    click(&mut rig, "diff-next");
    rig.until("the second file", |cx| tab.read_with(cx, |t, _| t.file_index() == 1 && !t.is_loading()));
    rig.cx.run_until_parked();
    click(&mut rig, "diff-previous");
    click(&mut rig, "diff-previous");
    rig.until("the first file again", |cx| tab.read_with(cx, |t, _| t.file_index() == 0));
}

#[gpui_kit::test]
fn comparing_with_a_branch_lists_the_changed_files_and_opens_their_diff(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    git_cli(&dir, &["checkout", "-q", "-b", "topic"]);
    std::fs::write(dir.join("a.txt"), lines(41)).unwrap();
    std::fs::write(dir.join("t.txt"), "t\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "on topic"]);
    git_cli(&dir, &["checkout", "-q", "-"]);
    show_log(&mut rig, &git, false);
    refresh(&mut rig, &git);
    // A refresh that started while the commands above ran can land after them with topic still current, and
    // Compare with Current compares with the branch shown: wait for the one checked out again.
    wait(&mut rig, &git, "branches", |g| {
        g.branches.iter().any(|b| b.name == "topic") && g.branch_name() == Some(base.as_str())
    });
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.compare_with("topic".into(), window, cx)));
    wait(&mut rig, &git, "the comparison", |g| g.compare.is_some() && g.log.len() == 1);
    rig.cx.run_until_parked();
    let bar = rig.cx.debug_bounds("git-range-bar").expect("the comparison bar");
    let button = rig.cx.debug_bounds("git-compare-diff").expect("Show Branch Diff");
    assert!(button.right() <= bar.right(), "the toolbar is not cut: {bar:?} {button:?}");
    click(&mut rig, "git-compare-diff");
    let ws = rig.ws.clone();
    rig.until("the diff tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().is_some()));
    let tab = diff_tab(&rig);
    loaded(&mut rig, &tab, "the first file");
    let names = tab.read_with(&rig.cx, |t, _| {
        t.files().iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>()
    });
    assert_eq!(names, ["a.txt", "t.txt"]);
    let (add, del) = tab.read_with(&rig.cx, |t, cx| {
        let f = &t.state().read(cx).files()[0];
        (f.additions(), f.deletions())
    });
    assert_eq!((add, del), (0, 1), "from topic to main: the added line is gone");
}

#[gpui_kit::test]
fn a_rename_shows_old_to_new_with_no_changes_when_the_content_is_the_same(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::DiffFileStatus;
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    git_cli(&dir, &["mv", "b.txt", "moved.txt"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the rename", |g| g.changes.iter().any(|c| c.renamed_from.is_some()));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Commit, cx)));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("commit-file-moved.txt").is_some(), "the Commit tree has the row");
    let moved =
        git.read_with(&rig.cx, |g, _| g.changes.iter().find(|c| c.rel_path == "moved.txt").unwrap().path.0.clone());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(moved.clone(), cx)));
    let tab = diff_tab(&rig);
    loaded(&mut rig, &tab, "the staged rename");
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.heading()), "b.txt -> moved.txt");
    let (status, adds, dels) = tab.read_with(&rig.cx, |t, cx| {
        let f = &t.state().read(cx).files()[0];
        (f.status(), f.additions(), f.deletions())
    });
    assert_eq!((status, adds, dels), (DiffFileStatus::Renamed, 0, 0), "R100: no content change");

    git_cli(&dir, &["commit", "-qm", "move"]);
    std::fs::write(dir.join("moved.txt"), format!("{}extra\n", lines(10))).unwrap();
    git_cli(&dir, &["commit", "-qam", "edit"]);
    git_cli(&dir, &["mv", "moved.txt", "again.txt"]);
    git_cli(&dir, &["commit", "-qm", "move again"]);
    show_log(&mut rig, &git, true);
    let row = rig.cx.debug_bounds("git-details-file-0").expect("the renamed file");
    double_click(&mut rig, row.center());
    let ws = rig.ws.clone();
    rig.until("the committed rename", |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).diff_tab().is_some_and(|t| t.0.read(cx).heading() == "moved.txt -> again.txt")
        })
    });
    let tab = diff_tab(&rig);
    loaded(&mut rig, &tab, "the committed rename");
    let (status, adds, dels) = tab.read_with(&rig.cx, |t, cx| {
        let f = &t.state().read(cx).files()[0];
        (f.status(), f.additions(), f.deletions())
    });
    assert_eq!((status, adds, dels), (DiffFileStatus::Renamed, 0, 0));
}

#[gpui_kit::test]
fn one_change_of_a_file_is_staged_from_the_diff_and_unstaged_again(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let edited: String = (1..=40)
        .map(|i| match i {
            2 => "TWO\n".to_owned(),
            38 => "THIRTY-EIGHT\n".to_owned(),
            _ => format!("line {i}\n"),
        })
        .collect();
    std::fs::write(dir.join("a.txt"), &edited).unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "a change", |g| g.unstaged().len() == 1);
    let a = git.read_with(&rig.cx, |g, _| g.changes[0].path.0.clone());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(a.clone(), cx)));
    let tab = diff_tab(&rig);
    loaded(&mut rig, &tab, "the diff");
    rig.until("the editors", |cx| tab.read_with(cx, |t, _| t.doc().is_some()));
    click(&mut rig, "diff-stage-0");
    wait(&mut rig, &git, "one staged change", |g| g.staged().len() == 1);
    let cached = git_cli(&dir, &["diff", "--cached"]);
    assert!(cached.contains("+TWO") && !cached.contains("THIRTY-EIGHT"), "{cached}");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), edited, "the file itself is untouched");

    rig.until("both parts offered", |cx| rig_has(cx, "diff-staging-staged"));
    click(&mut rig, "diff-staging-staged");
    rig.until("the staged part", |cx| {
        tab.read_with(cx, |t, _| t.staging() == ide_gpui::git::Staging::Staged && !t.is_loading())
    });
    rig.cx.run_until_parked();
    click(&mut rig, "diff-stage-0");
    wait(&mut rig, &git, "unstaged again", |g| g.staged().is_empty());
    assert!(git_cli(&dir, &["diff", "--cached"]).is_empty());
}

fn rig_has(cx: &mut gpui_kit::VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

fn conflicted(rig: &mut Rig) -> (Entity<Git>, PathBuf) {
    let (git, dir) = repo(rig);
    let base = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    let edit = |line: &str| {
        let text: String = (1..=40).map(|i| if i == 5 { format!("{line}\n") } else { format!("line {i}\n") }).collect();
        std::fs::write(dir.join("a.txt"), text).unwrap();
    };
    edit("from side");
    git_cli(&dir, &["commit", "-qam", "side edit"]);
    git_cli(&dir, &["checkout", "-q", &base]);
    edit("from main");
    git_cli(&dir, &["commit", "-qam", "main edit"]);
    git_conflict(&dir, &["merge", "side"]);
    git_cli(&dir, &["checkout", "--ours", "a.txt"]);
    git_cli(&dir, &["add", "a.txt"]);
    refresh(rig, &git);
    wait(rig, &git, "the merge state", |g| g.merging() && g.changes.is_empty());
    (git, dir)
}

fn message_of(rig: &Rig) -> String {
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.commit_panel());
    panel.read_with(&rig.cx, |p, cx| p.message().read(cx).value().to_string())
}

#[gpui_kit::test]
fn a_resolved_merge_offers_its_message_and_commits_with_nothing_ticked(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = conflicted(&mut rig);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Commit, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.commit_panel());
    rig.until("the prepared message", |cx| {
        panel.read_with(cx, |p, cx| p.message().read(cx).value().contains("Merge branch 'side'"))
    });
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("commit-merge-banner").is_some());
    assert!(rig.cx.debug_bounds("commit-abort-merge").is_some());
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.commit(window, cx)));
    wait(&mut rig, &git, "the merge commit", |g| !g.merging());
    assert_eq!(git_cli(&dir, &["rev-list", "--parents", "-n1", "HEAD"]).split_whitespace().count(), 3);
    assert!(message_of(&rig).is_empty());
}

#[gpui_kit::test]
fn abort_merge_restores_the_branch(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = conflicted(&mut rig);
    let head = git_cli(&dir, &["rev-parse", "HEAD"]);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Commit, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.commit_panel());
    rig.until("the prepared message", |cx| {
        panel.read_with(cx, |p, cx| p.message().read(cx).value().contains("Merge branch 'side'"))
    });
    click(&mut rig, "commit-abort-merge");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    overlay.read_with(&rig.cx, |o, _| assert_eq!(o.labels(), ["Abort Merge", "Cancel"]));
    assert!(git.read_with(&rig.cx, |g, _| g.merging()), "nothing is aborted before the answer");
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Abort Merge", window, cx)));
    wait(&mut rig, &git, "the abort", |g| !g.merging());
    assert_eq!(git_cli(&dir, &["rev-parse", "HEAD"]), head);
    assert!(!dir.join(".git/MERGE_HEAD").exists());
}

/// A repository with `a.txt` changed on line 2, `b.txt` open as the active tab and the diff of `a.txt` mounted.
fn editing(rig: &mut Rig) -> (Entity<Git>, PathBuf, PathBuf, Entity<DiffTab>) {
    let (git, dir) = repo(rig);
    let b = dir.join("b.txt");
    rig.cx.update(|window, cx| {
        let file = b.clone();
        rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx))
    });
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    std::fs::write(dir.join("a.txt"), lines(40).replacen("line 2\n", "TWO\n", 1)).unwrap();
    refresh(rig, &git);
    wait(rig, &git, "a change", |g| g.unstaged().len() == 1);
    let a = git.read_with(&rig.cx, |g, _| g.changes[0].path.0.clone());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(a.clone(), cx)));
    let tab = diff_tab(rig);
    loaded(rig, &tab, "the diff");
    rig.until("the editors", |cx| tab.read_with(cx, |t, _| t.doc().is_some()));
    rig.cx.run_until_parked();
    (git, dir, a, tab)
}

fn type_at_end(rig: &mut Rig, tab: &Entity<DiffTab>, text: &str) {
    type_at(rig, tab, usize::MAX, text);
}

fn type_at(rig: &mut Rig, tab: &Entity<DiffTab>, at: usize, text: &str) {
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    rig.cx.update(|window, cx| {
        doc.update(cx, |d, cx| {
            let end = d.state.read(cx).text().len().min(at);
            d.state.update(cx, |s, cx| s.set_selected_range(end..end, cx));
            d.request_focus(cx);
        });
        window.refresh();
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_input(text);
    rig.cx.run_until_parked();
}

fn hunks_follow(rig: &mut Rig, tab: &Entity<DiffTab>, n: usize) {
    let tab = tab.clone();
    rig.until("the hunks to follow the text", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        tab.read_with(cx, |t, _| !t.is_loading() && t.hunks().len() == n)
    });
}

#[gpui_kit::test]
fn the_working_tree_side_is_an_editor_of_the_open_document_and_the_hunks_follow(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, dir, a, tab) = editing(&mut rig);
    assert!(rig.cx.debug_bounds("diff-left").is_some() && rig.cx.debug_bounds("diff-editor").is_some());
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.hunks().len()), 1);
    let edited = std::fs::read_to_string(&a).unwrap();

    type_at_end(&mut rig, &tab, "ADDED\n");
    let typed = format!("{edited}ADDED\n");
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    assert_eq!(doc.read_with(&rig.cx, |d, cx| d.text(cx)), typed);
    assert!(doc.read_with(&rig.cx, |d, _| d.is_dirty()));
    let tabs = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().to_vec());
    let a_tab = tabs.iter().find(|t| t.read_with(&rig.cx, |t, _| t.path == a)).expect("the file is a tab").clone();
    assert!(a_tab.read_with(&rig.cx, |t, _| t.is_dirty()), "the tab of the file is dirty too");
    assert_eq!(
        rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).active_tab().unwrap().read(cx).path.clone()),
        dir.join("b.txt")
    );
    hunks_follow(&mut rig, &tab, 2);
    assert_eq!(std::fs::read_to_string(&a).unwrap(), edited, "nothing is written before saving");

    rig.cx.dispatch_action(ide_gpui::workspace::Save);
    rig.until("the file on disk", |_| std::fs::read_to_string(&a).is_ok_and(|t| t == typed));
    assert_eq!(git_cli(&dir, &["diff", "--numstat"]), "2\t1\ta.txt\n");
}

#[gpui_kit::test]
fn the_save_shortcut_saves_the_working_tree_side_of_a_diff_tab(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, _dir, a, tab) = editing(&mut rig);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let edited = std::fs::read_to_string(&a).unwrap();
    type_at_end(&mut rig, &tab, "ADDED\n");
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    rig.cx.update(|window, cx| {
        doc.update(cx, |d, cx| d.request_focus(cx));
        window.refresh();
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-s");
    let typed = format!("{edited}ADDED\n");
    rig.until("the file on disk", |_| std::fs::read_to_string(&a).is_ok_and(|t| t == typed));
}

#[gpui_kit::test]
fn deleting_the_only_changed_line_keeps_the_editors_mounted(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, _dir, _a, tab) = editing(&mut rig);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    rig.cx.update(|window, cx| {
        doc.update(cx, |d, cx| {
            d.state.update(cx, |s, cx| s.set_selected_range(7..11, cx));
            d.request_focus(cx);
        });
        window.refresh();
    });
    rig.cx.run_until_parked();
    assert_eq!(doc.read_with(&rig.cx, |d, cx| d.text(cx)[7..11].to_owned()), "TWO\n");
    rig.cx.simulate_keystrokes("backspace");
    hunks_follow(&mut rig, &tab, 1);
    let restored = lines(40).replacen("line 2\n", "", 1);
    assert_eq!(doc.read_with(&rig.cx, |d, cx| d.text(cx)), restored);
    let code = tab.read_with(&rig.cx, |t, _| t.hunks().to_vec());
    assert_eq!((code[0].old.clone(), code[0].new.clone()), (1..2, 1..1));
    rig.cx.simulate_input("line 2\n");
    hunks_follow(&mut rig, &tab, 0);
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("diff-editor").is_some(), "the editor stays when nothing differs");
    assert!(tab.read_with(&rig.cx, |t, _| t.doc().is_some()));
}

#[gpui_kit::test]
fn closing_the_tab_of_the_file_does_not_take_the_diff_editor_away(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, _dir, a, tab) = editing(&mut rig);
    let view = rig
        .ws
        .read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().iter().find(|t| t.read(cx).path == a).cloned())
        .unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.editors().update(cx, |e, cx| e.close(&view, window, cx))));
    rig.cx.run_until_parked();
    let open =
        |rig: &Rig| rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().iter().any(|t| t.read(cx).path == a));
    assert!(open(&rig), "the document stays while the diff shows it");
    type_at_end(&mut rig, &tab, "ADDED\n");
    rig.cx.dispatch_action(ide_gpui::workspace::Save);
    rig.until("the file on disk", |_| std::fs::read_to_string(&a).is_ok_and(|t| t.ends_with("ADDED\n")));
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    rig.until("a clean document", |cx| {
        !view.read_with(cx, |v, _| v.is_dirty()) && !doc.read_with(cx, |v, _| v.is_dirty())
    });
    drop(doc);

    let gid = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).focused_id());
    drop(tab);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.editors().update(cx, |e, cx| e.close_diff(gid, cx))));
    let ws = rig.ws.clone();
    rig.until("the tab only the diff opened to go with it", |cx| {
        !ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().iter().any(|t| t.read(cx).path == a))
    });
}

#[gpui_kit::test]
fn the_dirty_document_of_a_closed_diff_stays_a_tab(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, _dir, a, tab) = editing(&mut rig);
    type_at_end(&mut rig, &tab, "ADDED\n");
    let gid = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).focused_id());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.editors().update(cx, |e, cx| e.close_diff(gid, cx))));
    drop(tab);
    let ws = rig.ws.clone();
    rig.until("the typed text in the tab of the file", |cx| {
        ws.read_with(cx, |w, cx| {
            let tabs = w.editors().read(cx).tabs();
            tabs.iter().find(|t| t.read(cx).path == a).is_some_and(|t| t.read(cx).text(cx).ends_with("ADDED\n"))
        })
    });
}

#[gpui_kit::test]
fn the_stage_arrow_takes_the_hunk_of_the_saved_text(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, a, tab) = editing(&mut rig);
    type_at(&mut rig, &tab, 0, "ADDED\n");
    hunks_follow(&mut rig, &tab, 2);
    click(&mut rig, "diff-stage-0");
    rig.cx.run_until_parked();
    assert_eq!(git_cli(&dir, &["diff", "--cached"]), "", "unsaved text never goes to the index");
    rig.cx.dispatch_action(ide_gpui::workspace::Save);
    rig.until("the file on disk", |_| std::fs::read_to_string(&a).is_ok_and(|t| t.starts_with("ADDED\n")));
    // The file was already unstaged before Save. Wait for a fresh status and the diff reload it triggers.
    let revision = git.read_with(&rig.cx, |g, _| g.revision);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "the saved change", |g| g.revision > revision && g.unstaged().len() == 1);
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    rig.until("a clean buffer and the hunks of the saved text", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        !doc.read_with(cx, |d, _| d.is_dirty())
            && tab.read_with(cx, |t, _| {
                !t.is_loading() && t.hunks().len() == 2 && t.sides().is_some_and(|s| s.1.starts_with("ADDED\n"))
            })
    });
    click(&mut rig, "diff-stage-0");
    wait(&mut rig, &git, "one staged change", |g| g.staged().len() == 1);
    let cached = git_cli(&dir, &["diff", "--cached"]);
    assert!(cached.contains("+ADDED") && !cached.contains("TWO"), "{cached}");
}

/// A Git refresh can read the diff of the shown file again while the stage button is pressed (the save's own
/// refresh did so in `the_stage_arrow_takes_the_hunk_of_the_saved_text`): the button stays drawn, so the release
/// is still its click, and the click stages the hunk on screen.
#[gpui_kit::test]
fn a_stage_click_survives_a_reload_of_the_same_file_between_press_and_release(cx: &mut TestAppContext) {
    use gpui_kit::MouseButton;
    let mut rig = rig(cx);
    let (git, dir, _a, tab) = editing(&mut rig);
    let at = rig.cx.debug_bounds("diff-stage-0").expect("the stage button").center();
    rig.cx.simulate_mouse_move(at, None, Modifiers::none());
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    // The window draws the tab while the diff is read again.
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.load(cx)));
    assert!(tab.read_with(&rig.cx, |t, _| t.is_loading()), "the reload runs");
    rig.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    wait(&mut rig, &git, "one staged change", |g| g.staged().len() == 1);
    let cached = git_cli(&dir, &["diff", "--cached"]);
    assert!(cached.contains("+TWO"), "{cached}");
}

#[gpui_kit::test]
fn a_stage_click_on_a_diff_that_changed_since_it_was_drawn_stages_nothing(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, a, tab) = editing(&mut rig);
    let drawn = tab.read_with(&rig.cx, |t, _| t.diff_version());
    // A new first hunk: what the button of hunk 0 was drawn for is hunk 1 now.
    type_at(&mut rig, &tab, 0, "TOP\n");
    rig.cx.dispatch_action(ide_gpui::workspace::Save);
    rig.until("the file on disk", |_| std::fs::read_to_string(&a).is_ok_and(|t| t.starts_with("TOP\n")));
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    rig.until("a clean buffer and the hunks of the saved text", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        !doc.read_with(cx, |d, _| d.is_dirty())
            && tab.read_with(cx, |t, _| !t.is_loading() && t.hunks().len() == 2 && t.diff_version() != drawn)
    });
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.stage_change(0, drawn, cx)));
    rig.cx.run_until_parked();
    assert_eq!(git_cli(&dir, &["diff", "--cached"]), "", "a button of an earlier diff stages nothing");
    let shown = tab.read_with(&rig.cx, |t, _| t.diff_version());
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.stage_change(0, shown, cx)));
    wait(&mut rig, &git, "one staged change", |g| g.staged().len() == 1);
    let cached = git_cli(&dir, &["diff", "--cached"]);
    assert!(cached.contains("+TOP") && !cached.contains("TWO"), "{cached}");
}

#[gpui_kit::test]
fn a_diff_of_a_commit_has_no_editable_side(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), lines(41)).unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "second"]);
    show_log(&mut rig, &git, true);
    let at = rig.cx.debug_bounds("git-details-file-0").expect("the first file").center();
    double_click(&mut rig, at);
    let tab = diff_tab(&rig);
    loaded(&mut rig, &tab, "the commit diff");
    rig.cx.run_until_parked();
    assert!(!tab.read_with(&rig.cx, |t, _| t.editable() || t.doc().is_some()));
    assert!(rig.cx.debug_bounds("diff-editor").is_none());
}

fn answer(rig: &mut Rig, choice: &'static str) {
    rig.cx.update(|window, cx| {
        let overlay = rig.ws.read(cx).overlay().clone();
        overlay.update(cx, |o, cx| o.choose(choice, window, cx))
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
}

fn file_tab(rig: &Rig, a: &Path) -> Option<Entity<ide_gpui::editor::DocView>> {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().iter().find(|t| t.read(cx).path == a).cloned())
}

fn close_tab(rig: &mut Rig, a: &Path) {
    let view = file_tab(rig, a).expect("the tab");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.editors().update(cx, |e, cx| e.close(&view, window, cx))));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn closing_a_claimed_tab_with_save_keeps_the_document_for_the_diff(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, _dir, a, tab) = editing(&mut rig);
    type_at_end(&mut rig, &tab, "ADDED\n");
    close_tab(&mut rig, &a);
    answer(&mut rig, "Save");
    rig.until("the file on disk", |_| std::fs::read_to_string(&a).is_ok_and(|t| t.ends_with("ADDED\n")));
    assert!(file_tab(&rig, &a).is_some(), "the diff still holds the document");
    let ws = rig.ws.clone();
    rig.until("the tab out of the group", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tab_marks(cx).len() == 1));
    type_at_end(&mut rig, &tab, "MORE\n");
    hunks_follow(&mut rig, &tab, 2);
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    assert!(doc.read_with(&rig.cx, |d, cx| d.text(cx).ends_with("ADDED\nMORE\n")));

    let gid = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).focused_id());
    drop((tab, doc));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.editors().update(cx, |e, cx| e.close_diff(gid, cx))));
    let ws = rig.ws.clone();
    rig.until("the dirty document back in a group", |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).tab_marks(cx).len() == 2)
    });
}

#[gpui_kit::test]
fn closing_a_claimed_tab_with_dont_save_reloads_the_disk_text(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, _dir, a, tab) = editing(&mut rig);
    let on_disk = std::fs::read_to_string(&a).unwrap();
    type_at_end(&mut rig, &tab, "ADDED\n");
    close_tab(&mut rig, &a);
    answer(&mut rig, "Don't Save");
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    rig.until("the text of the disk", |cx| doc.read_with(cx, |d, cx| d.text(cx) == on_disk));
    assert!(file_tab(&rig, &a).is_some());
    assert_eq!(std::fs::read_to_string(&a).unwrap(), on_disk);
    type_at_end(&mut rig, &tab, "AGAIN\n");
    hunks_follow(&mut rig, &tab, 2);
}

#[gpui_kit::test]
fn the_ignore_whitespace_switch_takes_the_stage_buttons_away(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, _dir, _a, tab) = editing(&mut rig);
    assert!(rig.cx.debug_bounds("diff-stage-0").is_some());
    click(&mut rig, "diff-options");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("diff-options-menu-100").is_some(), "the menu");
    set_options(&mut rig, &tab, |o| o.ignore = Ignore::Whitespace);
    rig.until("the switch", |cx| tab.read_with(cx, |t, _| t.ignores_whitespace() && !t.is_loading()));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("diff-stage-0").is_none());
}

#[gpui_kit::test]
fn the_sides_and_the_hunks_always_belong_together(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, _dir, a, tab) = editing(&mut rig);
    type_at_end(&mut rig, &tab, "ADDED\n");
    let coherent = |cx: &mut gpui_kit::VisualTestContext| {
        tab.read_with(cx, |t, _| {
            let (old, new) = t.sides().expect("sides");
            assert_eq!(ide_gpui::difftab::hunk_ranges(old, new, Ignore::None), t.hunks(), "the hunks are of the sides");
        })
    };
    rig.cx.dispatch_action(ide_gpui::workspace::Save);
    for _ in 0..40 {
        refresh(&mut rig, &git);
        coherent(&mut rig.cx);
        rig.cx.run_until_parked();
        coherent(&mut rig.cx);
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
    }
    rig.until("the file on disk", |_| std::fs::read_to_string(&a).is_ok_and(|t| t.ends_with("ADDED\n")));
    hunks_follow(&mut rig, &tab, 2);
    coherent(&mut rig.cx);
}

#[gpui_kit::test]
fn the_strip_follows_folded_imports_and_wrapped_lines(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let mut src = String::new();
    for i in 0..8 {
        src.push_str(&format!("use std::collections::Hash{i};\n"));
    }
    src.push_str(&format!("\nfn main() {{\n    let long = \"{}\";\n", "x".repeat(900)));
    for i in 0..20 {
        src.push_str(&format!("    let v{i} = {i};\n"));
    }
    src.push_str("}\n");
    std::fs::write(dir.join("lib.rs"), &src).unwrap();
    git_cli(&dir, &["add", "lib.rs"]);
    git_cli(&dir, &["commit", "-qm", "lib"]);
    std::fs::write(dir.join("lib.rs"), src.replace("let v10 = 10;", "let v10 = 99;")).unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "a change", |g| g.unstaged().len() == 1);
    let path = git.read_with(&rig.cx, |g, _| g.changes[0].path.0.clone());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(path, cx)));
    let tab = diff_tab(&rig);
    rig.until("the editors", |cx| tab.read_with(cx, |t, _| t.doc().is_some() && !t.is_loading()));
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    let state = doc.read_with(&rig.cx, |d, _| d.state.clone());
    let line = 21;
    let lh = gpui_kit::px(22.);
    rig.until("the button level with its row", |cx| {
        let Some(button) = cx.debug_bounds("diff-stage-0") else { return false };
        let Some(row) = state.read_with(cx, |s, _| s.row_bounds(line)) else { return false };
        (button.center().y - row.center().y).abs() < gpui_kit::px(8.)
    });
    let (row, input) = state.read_with(&rig.cx, |s, _| (s.row_bounds(line).unwrap(), s.input_bounds()));
    assert!(
        (row.origin.y - (input.origin.y + lh * line as f32)).abs() > lh,
        "the line is not where line times height puts it: {row:?} in {input:?}"
    );
}

#[gpui_kit::test]
fn typing_right_after_staging_diffs_against_the_new_index(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, a, tab) = editing(&mut rig);
    type_at(&mut rig, &tab, 0, "ADDED\n");
    rig.cx.dispatch_action(ide_gpui::workspace::Save);
    rig.until("the file on disk", |_| std::fs::read_to_string(&a).is_ok_and(|t| t.starts_with("ADDED\n")));
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    rig.until("a clean buffer", |cx| !doc.read_with(cx, |d, _| d.is_dirty()));
    wait(&mut rig, &git, "the saved change", |g| g.unstaged().len() == 1);
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_staging(ide_gpui::git::Staging::Unstaged, cx)));
    rig.until("the unstaged view", |cx| {
        tab.read_with(cx, |t, _| {
            !t.is_loading() && t.hunks().len() == 2 && t.sides().is_some_and(|s| !s.0.contains("TWO"))
        })
    });
    rig.until("the editors and their diff", |cx| {
        tab.read_with(cx, |t, _| t.doc().is_some() && !t.is_loading() && t.hunks().len() == 2)
    });
    wait(&mut rig, &git, "an idle repository", |_| true);
    rig.cx.run_until_parked();
    click(&mut rig, "diff-stage-1");
    type_at_end(&mut rig, &tab, "X\n");
    wait(&mut rig, &git, "TWO staged", |g| g.staged().len() == 1);
    assert!(git_cli(&dir, &["diff", "--cached"]).contains("+TWO"));
    rig.until("hunks against the new index", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        tab.read_with(cx, |t, _| {
            !t.is_loading()
                && t.sides().is_some_and(|s| {
                    s.0.contains("TWO")
                        && s.1.ends_with("X\n")
                        && ide_gpui::difftab::hunk_ranges(&s.0, &s.1, Ignore::None) == t.hunks()
                })
        })
    });
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.hunks().len()), 2, "ADDED and X, not TWO again");
}

#[gpui_kit::test]
fn the_unified_viewer_follows_an_edit_after_the_editors_were_shown(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::DiffMode;
    let mut rig = rig(cx);
    let (_git, _dir, a, tab) = editing(&mut rig);
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_mode(DiffMode::Unified, cx)));
    loaded(&mut rig, &tab, "the unified diff");
    let additions = |rig: &Rig| tab.read_with(&rig.cx, |t, cx| t.state().read(cx).files()[0].additions());
    assert_eq!(additions(&rig), 1);
    // Typed in the tab of the file, and not saved.
    let tabs = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().to_vec());
    let doc = tabs.iter().find(|t| t.read_with(&rig.cx, |t, _| t.path == a)).expect("the file is a tab").clone();
    let state = doc.read_with(&rig.cx, |d, _| d.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        let end = s.text().len();
        s.set_selected_range(end..end, cx);
        s.insert("ADDED\n", window, cx);
    });
    hunks_follow(&mut rig, &tab, 2);
    assert_eq!(additions(&rig), 2, "the list on screen has the typed line");
}

#[gpui_kit::test]
fn the_unified_viewer_hands_the_editor_back_to_the_tab(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::DiffMode;
    let mut rig = rig(cx);
    let (_git, dir, a, tab) = editing(&mut rig);
    let active =
        |rig: &Rig| rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).active().unwrap().read(cx).path.clone());
    assert_eq!(active(&rig), a);
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_mode(DiffMode::Unified, cx)));
    rig.cx.run_until_parked();
    assert_eq!(active(&rig), dir.join("b.txt"), "the group's tab, not the hidden editor");
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_mode(DiffMode::Split, cx)));
    rig.cx.run_until_parked();
    assert_eq!(active(&rig), a);
}

#[gpui_kit::test]
fn the_commit_diff_of_an_added_file_paints_its_text_on_the_right_in_both_modes(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::DiffSide;
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("money.go"), "package money\n\nfunc Add(a, b int) int { return a + b }\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "money"]);
    show_log(&mut rig, &git, true);
    let at = rig.cx.debug_bounds("git-details-file-0").expect("the file").center();
    double_click(&mut rig, at);
    let tab = diff_tab(&rig);
    loaded(&mut rig, &tab, "the added file");
    let (sides, files) = tab.read_with(&rig.cx, |t, cx| {
        let f = &t.state().read(cx).files()[0];
        let lines: Vec<(DiffSide, String)> = f.source_lines().map(|(p, s)| (p.side(), s.to_string())).collect();
        (t.sides().cloned(), (f.status(), f.additions(), f.deletions(), lines))
    });
    assert_eq!(sides.as_ref().map(|s| s.0.as_str()), Some(""));
    assert_eq!((files.0, files.1, files.2), (gpui_kit::component::diff::DiffFileStatus::Added, 3, 0));
    assert_eq!(files.3[0], (DiffSide::Modified, "package money".to_owned()));
    for mode in [gpui_kit::component::diff::DiffMode::Unified, gpui_kit::component::diff::DiffMode::Split] {
        rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_mode(mode, cx)));
        for _ in 0..3 {
            rig.cx.run_until_parked();
            rig.cx.update(|window, _| window.refresh());
        }
        let painted = tab.read_with(&rig.cx, |t, cx| t.state().read(cx).painted_lines(DiffSide::Modified));
        assert_eq!(painted, ["package money", "func Add(a, b int) int { return a + b }"], "{mode:?}");
    }
}

#[gpui_kit::test]
fn a_side_by_side_diff_paints_its_text_on_the_first_frames_after_the_load(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::{DiffMode, DiffSide};
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("money.go"), "package money\n\nfunc Add(a, b int) int { return a + b }\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "money"]);
    show_log(&mut rig, &git, true);
    let at = rig.cx.debug_bounds("git-details-file-0").expect("the file").center();
    double_click(&mut rig, at);
    let tab = diff_tab(&rig);
    rig.until("the added file", |cx| {
        tab.read_with(cx, |t, cx| !t.is_loading() && !t.state().read(cx).files().is_empty())
    });
    rig.cx.run_until_parked();
    let (mode, painted) = tab
        .read_with(&rig.cx, |t, cx| (t.state().read(cx).mode(), t.state().read(cx).painted_lines(DiffSide::Modified)));
    assert_eq!(mode, DiffMode::Split);
    assert_eq!(painted, ["package money", "func Add(a, b int) int { return a + b }"]);
}

#[gpui_kit::test]
#[allow(clippy::single_range_in_vec_init)]
fn the_side_by_side_editors_mark_changed_words_and_braces_and_follow_the_font_size(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "f(a, b) {\nlet total = 1;\n}\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "code"]);
    std::fs::write(dir.join("a.txt"), "f(a, b) {\nlet sum = 1;\n}\n").unwrap();
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "a change", |g| g.unstaged().len() == 1);
    let a = git.read_with(&rig.cx, |g, _| g.changes[0].path.0.clone());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(a, cx)));
    let tab = diff_tab(&rig);
    rig.until("the editors", |cx| tab.read_with(cx, |t, _| t.doc().is_some() && !t.is_loading()));
    let fills = |rig: &Rig| tab.read_with(&rig.cx, |t, cx| t.fills(cx).unwrap());
    assert_eq!(fills(&rig), [vec![10..25, 14..19], vec![10..23, 14..17]], "the line, then the word in it");
    set_options(&mut rig, &tab, |o| o.highlight = Highlight::Characters);
    rig.until("the characters", |cx| tab.read_with(cx, |t, _| !t.is_loading()));
    assert_eq!(fills(&rig), [vec![10..25, 14..19], vec![10..23, 14..17]], "nothing in common in the word");
    set_options(&mut rig, &tab, |o| o.highlight = Highlight::Lines);
    rig.until("no words", |cx| tab.read_with(cx, |t, _| !t.is_loading()));
    assert_eq!(fills(&rig), [vec![10..25], vec![10..23]], "only the lines");

    let left = tab.read_with(&rig.cx, |t, _| t.left().unwrap().clone());
    left.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(8..8, cx));
    rig.cx.run_until_parked();
    assert_eq!(tab.read_with(&rig.cx, |t, cx| t.left_braces(cx)), [8..9, 25..26]);

    let rows = |rig: &mut Rig| {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let right = tab.read_with(&rig.cx, |t, cx| t.doc().unwrap().read(cx).state.clone());
        [&left, &right].map(|s| s.read_with(&rig.cx, |s, _| s.row_bounds(2).expect("laid out").size.height))
    };
    let before = rows(&mut rig);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.zoom_editors(6, cx)));
    let after = rows(&mut rig);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.zoom_editors(0, cx)));
    assert!(before[0] == before[1] && after[0] == after[1], "both sides keep level: {before:?} {after:?}");
    assert!(after[0] > before[0], "{before:?} {after:?}");
}

#[gpui_kit::test]
fn the_revert_arrow_takes_a_change_back_from_the_left_side_and_undo_returns_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_, _, a, tab) = editing(&mut rig);
    type_at_end(&mut rig, &tab, "last");
    hunks_follow(&mut rig, &tab, 2);
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().cloned().unwrap());
    let edited = doc.read_with(&rig.cx, |d, cx| d.text(cx));
    click(&mut rig, "diff-revert-0");
    hunks_follow(&mut rig, &tab, 1);
    assert_eq!(doc.read_with(&rig.cx, |d, cx| d.text(cx)), edited.replacen("TWO", "line 2", 1), "only that change");
    assert_ne!(std::fs::read_to_string(&a).unwrap(), lines(40), "the file waits for a save");

    let bottom = tab.read_with(&rig.cx, |t, _| t.marks()[0]);
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.show_mark(bottom, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    click(&mut rig, "diff-revert-0");
    hunks_follow(&mut rig, &tab, 0);
    assert_eq!(doc.read_with(&rig.cx, |d, cx| d.text(cx)), lines(40), "the added last line goes too");
    doc.update(&mut rig.cx, |d, cx| d.request_focus(cx));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let undo = if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" };
    rig.cx.simulate_keystrokes(undo);
    hunks_follow(&mut rig, &tab, 1);
}

#[gpui_kit::test]
fn the_left_side_of_a_diff_has_a_find_panel(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_, _, _, tab) = editing(&mut rig);
    let left = tab.read_with(&rig.cx, |t, _| t.left().cloned().unwrap());
    let at = rig.cx.debug_bounds("diff-left").unwrap().center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    let height = |rig: &mut Rig| left.read_with(&rig.cx, |s, _| s.input_bounds().size.height);
    let before = height(&mut rig);
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-f" } else { "ctrl-f" });
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(height(&mut rig) < before, "the panel takes a row above the text");
}

#[gpui_kit::test]
fn the_options_menu_wraps_both_sides_and_the_next_diff_keeps_the_choice(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, _dir, a, tab) = editing(&mut rig);
    let wraps = |rig: &mut Rig, tab: &Entity<DiffTab>| {
        let right = tab.read_with(&rig.cx, |t, cx| t.doc().unwrap().read(cx).state.clone());
        rig.cx.update(|_, cx| ide_gpui::viewopts::shown(&right, cx)[0])
    };
    assert!(!wraps(&mut rig, &tab), "long lines are not wrapped at first");
    click(&mut rig, "diff-options");
    click(&mut rig, "diff-options-menu-100");
    rig.cx.run_until_parked();
    assert!(wraps(&mut rig, &tab) && tab.read_with(&rig.cx, |t, _| t.options().soft_wrap));
    assert!(rig.cx.debug_bounds("diff-options-menu-100").is_none(), "a choice closes the menu");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(a, cx)));
    assert!(diff_tab(&rig).read_with(&rig.cx, |t, _| t.options().soft_wrap), "the next diff");
}

#[gpui_kit::test]
fn the_sides_scroll_together_until_the_option_is_off(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_git, _dir, _a, tab) = editing(&mut rig);
    let left = tab.read_with(&rig.cx, |t, _| t.left().unwrap().clone());
    let right = tab.read_with(&rig.cx, |t, cx| t.doc().unwrap().read(cx).state.clone());
    let scroll = |rig: &mut Rig, y: f64| {
        rig.cx.update(|_, cx| left.update(cx, |s, cx| s.set_scroll_y_f64(y, cx)));
        rig.cx.run_until_parked();
        right.read_with(&rig.cx, |s, _| s.target_scroll_y_f64())
    };
    let followed = scroll(&mut rig, -60.);
    assert!(followed < -1., "{followed}");
    set_options(&mut rig, &tab, |o| o.sync_scroll = false);
    assert_eq!(scroll(&mut rig, 0.), followed, "the right side stays");
    set_options(&mut rig, &tab, |o| o.sync_scroll = true);
    assert_ne!(scroll(&mut rig, -20.), followed);
}
