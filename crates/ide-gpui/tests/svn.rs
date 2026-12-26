//! A Subversion working copy as the project, against a repository `svnadmin` made: its changes, a commit, and
//! what the Subversion menu does.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::component::WindowExt as _;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::git::{Git, svn::open_properties, svnview};
use ide_gpui::tree::cmd;
use std::path::{Path, PathBuf};
use std::process::Command;

fn svn(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("svn").args(args).arg("--non-interactive").current_dir(dir).output().expect("svn runs");
    assert!(out.status.success(), "svn {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The project as a checkout of `trunk`, with `a.txt` committed; none where Subversion is not installed.
fn checkout(cx: &mut TestAppContext) -> Option<(Rig, Entity<Git>, PathBuf, String, tempfile::TempDir)> {
    if Command::new("svnadmin").arg("--version").output().is_err()
        || Command::new("svn").arg("--version").output().is_err()
    {
        common::skipped("Subversion is not installed");
        return None;
    }
    let server = tempfile::tempdir().unwrap();
    let repo = dunce::canonicalize(server.path()).unwrap().join("repo");
    assert!(Command::new("svnadmin").arg("create").arg(&repo).status().unwrap().success());
    let url = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, repo.to_string_lossy().replace('\\', "/"));
    svn(server.path(), &["mkdir", "-q", "-m", "layout", &format!("{url}/trunk"), &format!("{url}/branches")]);
    let trunk = format!("{url}/trunk");
    let mut rig = rig_prepared(cx, &[("a.txt", b"one\n")], false, |project| {
        svn(project, &["checkout", "-q", "--force", &trunk, "."]);
        svn(project, &["add", "-q", "a.txt"]);
        svn(project, &["commit", "-q", "-m", "first"]);
    });
    rig.trust();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    let probe = git.clone();
    rig.until("the working copy", |cx| probe.read_with(cx, |g, _| g.busy.is_none() && !g.svn_roots().is_empty()));
    Some((rig, git, dir, url, server))
}

fn wait(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && done(g)));
}

fn run(rig: &mut Rig, command: usize, paths: Vec<PathBuf>) {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.svn_command(command, paths, window, cx)));
    rig.cx.run_until_parked();
}

fn answer(rig: &mut Rig, text: &str, choice: &str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| {
        overlay.update(cx, |o, cx| {
            if let Some(input) = o.input().cloned() {
                input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx));
            }
            o.choose(choice, window, cx)
        })
    });
}

#[gpui_kit::test]
fn a_working_copy_lists_its_changes_and_commits_them(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, url, _server)) = checkout(cx) else { return };
    let a = dir.join("a.txt");
    std::fs::write(&a, "two\n").unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "the change", |g| g.changes.len() == 1 && g.changes[0].path.0 == a);
    let request =
        ide_gpui::git::CommitRequest { message: "second".into(), include: Some(vec![a.clone()]), ..Default::default() };
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.commit_with(request, cx)));
    wait(&mut rig, &git, "the commit", |g| g.changes.is_empty());
    assert_eq!(svn(&dir, &["cat", &format!("{url}/trunk/a.txt")]), "two\n");
}

#[gpui_kit::test]
fn the_subversion_menu_updates_ignores_locks_and_branches(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, url, server)) = checkout(cx) else { return };
    let a = dir.join("a.txt");

    // Someone else commits; Update of the file takes it.
    svn(server.path(), &["checkout", "-q", &format!("{url}/trunk"), "other"]);
    std::fs::write(server.path().join("other/a.txt"), "theirs\n").unwrap();
    svn(&server.path().join("other"), &["commit", "-q", "-m", "theirs"]);
    run(&mut rig, cmd::SVN_UPDATE, vec![a.clone()]);
    let file = a.clone();
    rig.until("the update", |_| std::fs::read_to_string(&file).unwrap() == "theirs\n");
    wait(&mut rig, &git, "the update to end", |_| true);

    std::fs::write(dir.join("x.log"), "").unwrap();
    std::fs::write(dir.join("y.log"), "").unwrap();
    run(&mut rig, cmd::SVN_IGNORE, vec![dir.join("x.log")]);
    answer(&mut rig, "*.log", "Ignore");
    wait(&mut rig, &git, "the ignore", |g| g.changes.iter().any(|c| c.path.0 == dir));
    assert_eq!(svn(&dir, &["propget", "svn:ignore", "."]).trim(), "*.log");
    assert!(!svn(&dir, &["status"]).contains(".log"));

    run(&mut rig, cmd::SVN_LOCK, vec![a.clone()]);
    answer(&mut rig, "mine", "Lock");
    let at = dir.clone();
    rig.until("the lock", |_| svn(&at, &["info", "a.txt"]).contains("Lock Comment"));
    wait(&mut rig, &git, "the lock to end", |_| true);
    run(&mut rig, cmd::SVN_UNLOCK, vec![a.clone()]);
    answer(&mut rig, "", "Unlock");
    rig.until("the unlock", |_| !svn(&at, &["info", "a.txt"]).contains("Lock Comment"));
    wait(&mut rig, &git, "the unlock to end", |_| true);

    run(&mut rig, cmd::SVN_LINE, vec![a]);
    answer(&mut rig, "feature", "Create");
    let want = format!("{url}/branches/feature");
    rig.until("the branch", |_| svn(&at, &["info", "--show-item", "url"]).trim() == want);
    wait(&mut rig, &git, "the switch to end", |_| true);

    // Trunk moves on; Merge From brings its change into the branch, uncommitted.
    std::fs::write(server.path().join("other/b.txt"), "from trunk\n").unwrap();
    svn(&server.path().join("other"), &["add", "-q", "b.txt"]);
    svn(&server.path().join("other"), &["commit", "-q", "-m", "more"]);
    run(&mut rig, cmd::SVN_MERGE, vec![dir.clone()]);
    answer(&mut rig, "trunk", "Merge");
    rig.until("the merge", |_| at.join("b.txt").is_file());
    wait(&mut rig, &git, "the merge to end", |_| true);
    assert!(svn(&at, &["status"]).contains("b.txt"));
}

#[gpui_kit::test]
fn properties_are_listed_set_and_deleted(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, _url, _server)) = checkout(cx) else { return };
    let a = dir.join("a.txt");
    let dialog = rig.cx.update(|window, cx| open_properties(git.clone(), a.clone(), window, cx));
    let ready = |rig: &mut Rig, n: usize| {
        let probe = dialog.clone();
        rig.until("the properties", |cx| probe.read_with(cx, |d, _| !d.is_busy() && d.rows().len() == n));
    };
    ready(&mut rig, 0);
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_form("svn:eol-style", "LF", window, cx);
            d.set(cx)
        })
    });
    ready(&mut rig, 1);
    dialog.read_with(&rig.cx, |d, _| {
        assert_eq!((d.rows()[0].value.as_deref(), d.rows()[0].base_value.as_deref()), (Some("LF"), None));
    });
    assert_eq!(svn(&dir, &["propget", "svn:eol-style", "a.txt"]).trim(), "LF");
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.select(0, window, cx);
            d.delete(cx)
        })
    });
    ready(&mut rig, 0);
    assert_eq!(svn(&dir, &["proplist", "a.txt"]), "");
}

#[gpui_kit::test]
fn get_from_version_control_checks_out_a_subversion_url(cx: &mut TestAppContext) {
    let Some((mut rig, _git, _dir, url, server)) = checkout(cx) else { return };
    let trunk = format!("{url}/trunk");
    svn(server.path(), &["mkdir", "-q", "-m", "later", &format!("{trunk}/later")]);
    let ws = rig.ws.clone();
    let dialog = rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.get_from_vcs(window, cx)));
    let dest = dunce::canonicalize(server.path()).unwrap().join("copy");
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_subversion(true, window, cx);
            d.set_url(&trunk, window, cx);
            assert!(d.dir(cx).ends_with("repo"), "{}", d.dir(cx));
            d.set_dir(&dest.to_string_lossy(), window, cx);
            d.set_branch("2", window, cx);
            d.start(cx);
        })
    });
    let probe = dialog.clone();
    rig.until("the checkout", |cx| probe.read_with(cx, |d, _| !d.running()));
    dialog.read_with(&rig.cx, |d, _| assert_eq!((d.error(), d.cloned()), (None, Some(dest.as_path()))));
    assert_eq!(svn(&dest, &["info", "--show-item", "revision"]).trim(), "2");
    assert!(dest.join("a.txt").is_file() && !dest.join("later").exists(), "the revision asked for");
}

/// Commits `text` as `a.txt` of trunk from another checkout.
fn commit_elsewhere(server: &tempfile::TempDir, url: &str, name: &str, text: &str, message: &str) {
    let other = server.path().join("other");
    if other.exists() {
        svn(&other, &["update", "-q"]);
    } else {
        svn(server.path(), &["checkout", "-q", &format!("{url}/trunk"), "other"]);
    }
    let there = other.join(name).exists();
    std::fs::write(other.join(name), text).unwrap();
    if !there {
        svn(&other, &["add", "-q", name]);
    }
    svn(&other, &["commit", "-q", "-m", message]);
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("missing {selector}")).center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn incoming_changes_lists_newer_revisions_and_shows_what_they_changed(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, url, server)) = checkout(cx) else { return };
    commit_elsewhere(&server, &url, "a.txt", "two\n", "change a");
    commit_elsewhere(&server, &url, "b.txt", "new\n", "add b");
    let ws = rig.ws.downgrade();
    let view = rig.cx.update(|window, cx| svnview::open_incoming(git.clone(), ws, window, cx));
    rig.until("the revisions", |cx| view.read_with(cx, |v, _| !v.is_busy()));
    assert_eq!(view.read_with(&rig.cx, |v, _| v.error().map(str::to_owned)), None);
    let subjects: Vec<_> = view.read_with(&rig.cx, |v, _| v.revisions().iter().map(|r| r.message.clone()).collect());
    assert_eq!(subjects, ["add b", "change a"], "newest first");
    click(&mut rig, "svn-incoming-1");
    let files = view.read_with(&rig.cx, |v, _| v.files());
    assert_eq!(files.len(), 1);
    assert_eq!((files[0].0.action.as_str(), files[0].0.path.as_str()), ("M", "/trunk/a.txt"));
    click(&mut rig, "svn-incoming-file-0");
    let ws = rig.ws.clone();
    rig.until("the diff", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().is_some()));
    let tab = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab()).unwrap().0;
    rig.until("the change", |cx| tab.read_with(cx, |t, _| !t.is_loading() && t.hunks().len() == 1));
    assert!(!rig.cx.update(|window, cx| window.has_active_dialog(cx)), "the window makes way for the diff");
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n", "nothing is updated by looking");

    let ws = rig.ws.downgrade();
    rig.cx.update(|window, cx| svnview::open_incoming(git.clone(), ws, window, cx));
    rig.cx.run_until_parked();
    rig.until("the revisions again", |cx| {
        cx.update(|window, _| window.refresh());
        cx.debug_bounds("svn-incoming-1").is_some()
    });
    click(&mut rig, "svn-incoming-update");
    let a = dir.join("a.txt");
    rig.until("the update", |_| std::fs::read_to_string(&a).unwrap() == "two\n");
}

#[gpui_kit::test]
fn working_copies_shows_each_checkout_and_checks_a_partial_one_out_in_full(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, url, server)) = checkout(cx) else { return };
    commit_elsewhere(&server, &url, "b.txt", "new\n", "add b");
    svn(&dir, &["update", "-q", "--set-depth", "empty"]);
    let view = rig.cx.update(|window, cx| svnview::open_working_copies(git.clone(), window, cx));
    rig.until("the working copies", |cx| view.read_with(cx, |v, _| !v.is_busy()));
    let info = view.read_with(&rig.cx, |v, _| v.infos()[0].clone());
    assert_eq!((info.url.as_str(), info.depth.as_str()), (format!("{url}/trunk").as_str(), "empty"));
    click(&mut rig, "svn-copy-fix-0");
    assert!(!dir.join("b.txt").exists(), "it asks first");
    click(&mut rig, "svn-copy-fix-now");
    rig.until("the full checkout", |cx| {
        view.read_with(cx, |v, _| !v.is_busy() && v.infos().first().is_some_and(|i| i.depth == "infinity"))
    });
    assert!(dir.join("a.txt").exists() && dir.join("b.txt").exists());
}

#[gpui_kit::test]
fn the_repository_browser_opens_folders_shows_history_and_text_and_changes_the_repository(cx: &mut TestAppContext) {
    let Some((mut rig, git, _dir, url, _server)) = checkout(cx) else { return };
    let ws = rig.ws.downgrade();
    let root = url.clone();
    let view = rig.cx.update(|window, cx| svnview::open_browser(git.clone(), ws, Some(root), window, cx));
    let ready = |rig: &mut Rig| {
        rig.until("the repository", |cx| view.read_with(cx, |v, _| !v.is_busy()));
        assert_eq!(view.read_with(&rig.cx, |v, _| v.error().map(str::to_owned)), None);
        rig.cx.run_until_parked();
    };
    let names = |rig: &Rig| view.read_with(&rig.cx, |v, _| v.names());
    ready(&mut rig);
    assert_eq!(names(&rig), ["branches", "trunk"]);
    click(&mut rig, "svn-browser-toggle-1");
    ready(&mut rig);
    assert_eq!(names(&rig), ["branches", "trunk", "a.txt"]);
    click(&mut rig, "svn-browser-2");
    ready(&mut rig);
    assert_eq!(view.read_with(&rig.cx, |v, _| v.commits()[0].message.trim().to_owned()), "first");
    click(&mut rig, "svn-browser-preview");
    ready(&mut rig);
    assert_eq!(view.read_with(&rig.cx, |v, _| v.text().map(str::to_owned)).as_deref(), Some("one\n"));
    click(&mut rig, "svn-browser-history");
    ready(&mut rig);

    let change = |rig: &mut Rig, change, at: &str, target: &str| {
        rig.cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.ask(change, at.to_owned(), window, cx);
                v.fill_form(target, "from the browser", window, cx);
            })
        });
        click(rig, "svn-change-ok");
        ready(rig);
    };
    change(&mut rig, svnview::Change::Folder, &url, "my tags");
    assert_eq!(names(&rig), ["branches", "my tags", "trunk", "a.txt"]);
    change(&mut rig, svnview::Change::Copy, &format!("{url}/trunk"), &format!("{url}/v1"));
    assert_eq!(names(&rig), ["branches", "my tags", "trunk", "a.txt", "v1"]);
    change(&mut rig, svnview::Change::Delete, &format!("{url}/my%20tags"), "");
    assert_eq!(names(&rig), ["branches", "trunk", "a.txt", "v1"]);
    assert_eq!(svn(rig.dir.path(), &["log", "-q", &url]).lines().filter(|l| l.starts_with('r')).count(), 5);

    let out = tempfile::tempdir().unwrap();
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.export_to(format!("{url}/trunk"), out.path().into(), cx)));
    ready(&mut rig);
    assert_eq!(std::fs::read_to_string(out.path().join("trunk/a.txt")).unwrap(), "one\n");
    assert!(!out.path().join("trunk/.svn").exists());
}
