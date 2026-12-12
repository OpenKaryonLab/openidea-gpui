//! Manage Remotes, tag deletion and the push options of tags and remotes, against real repositories and bare remotes.

mod common;

use common::{Rig, rig};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::git::{Git, RemoteEditing, RemotesDialog, RepoState};
use std::path::{Path, PathBuf};
use std::process::Command;

fn git_cli(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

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

/// A trusted repository on `main` with one commit, pushed to the bare repository `origin`.
fn repo(rig: &mut Rig) -> (Entity<Git>, PathBuf, PathBuf) {
    rig.trust();
    let git = model(rig);
    wait(rig, &git, "the repository state", |g| g.repo == RepoState::NotRepo);
    let dir = rig.project();
    git_cli(&dir, &["init", "-b", "main"]);
    for args in [
        ["config", "user.name", "Tester"],
        ["config", "user.email", "t@example.com"],
        ["config", "commit.gpgsign", "false"],
    ] {
        git_cli(&dir, &args);
    }
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-m", "first"]);
    let origin = rig.dir.path().join("origin.git");
    git_cli(rig.dir.path(), &["init", "--bare", "-b", "main", origin.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git_cli(&dir, &["push", "-u", "origin", "main"]);
    refresh(rig, &git);
    wait(rig, &git, "the repository", |g| g.repo == RepoState::Repo && g.remotes.len() == 1);
    (git, dir, origin)
}

fn dialog(rig: &mut Rig, git: &Entity<Git>) -> Entity<RemotesDialog> {
    let git = git.clone();
    let d = rig.cx.update(|window, cx| ide_gpui::git::open_remotes(git, window, cx));
    let probe = d.clone();
    rig.until("the remotes", |cx| probe.read_with(cx, |d, _| !d.remotes().is_empty()));
    d
}

fn fill(rig: &mut Rig, d: &Entity<RemotesDialog>, name: &str, url: &str) {
    let (name, url) = (name.to_owned(), url.to_owned());
    rig.cx.update(|window, cx| {
        d.update(cx, |d, cx| d.set_form(&name, &url, window, cx));
    });
}

#[gpui_kit::test]
fn manage_remotes_adds_renames_and_removes(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, origin) = repo(&mut rig);
    let d = dialog(&mut rig, &git);
    let second = rig.dir.path().join("second.git");
    git_cli(rig.dir.path(), &["init", "--bare", "-b", "main", second.to_str().unwrap()]);

    rig.cx.update(|window, cx| d.update(cx, |d, cx| d.start_add(window, cx)));
    assert_eq!(d.read_with(&rig.cx, |d, _| d.editing().cloned()), Some(RemoteEditing::Add));
    fill(&mut rig, &d, "origin", second.to_str().unwrap());
    assert_eq!(d.read_with(&rig.cx, |d, cx| d.form_problem(cx)).as_deref(), Some("Remote 'origin' already exists"));
    fill(&mut rig, &d, "second", second.to_str().unwrap());
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.save(cx)));
    let probe = d.clone();
    rig.until("the added remote", |cx| probe.read_with(cx, |d, _| d.remotes().iter().any(|r| r.name == "second")));
    assert!(git_cli(&dir, &["remote"]).lines().any(|l| l == "second"));
    wait(&mut rig, &git, "the model's remotes", |g| g.remotes.len() == 2);

    // The new remote is a push target in the Push dialog.
    let sync = rig.ws.read_with(&rig.cx, |w, _| w.sync_dialog().clone());
    rig.cx.update(|window, cx| sync.update(cx, |s, cx| s.open_push(window, cx)));
    rig.until("the push plan", |cx| sync.read_with(cx, |s, _| s.plan().is_some()));
    assert_eq!(sync.read_with(&rig.cx, |s, _| s.plan().unwrap().remotes.clone()), ["origin", "second"]);
    rig.cx.update(|_, cx| sync.update(cx, |s, cx| s.close(cx)));

    // Rename origin: the tracking of main follows and the push target is the new name.
    let at = d.read_with(&rig.cx, |d, _| d.remotes().iter().position(|r| r.name == "origin").unwrap());
    rig.cx.update(|window, cx| {
        d.update(cx, |d, cx| {
            d.select(at, cx);
            d.start_edit(window, cx);
        })
    });
    assert_eq!(d.read_with(&rig.cx, |d, _| d.editing().cloned()), Some(RemoteEditing::Edit("origin".into())));
    fill(&mut rig, &d, "upstream", origin.to_str().unwrap());
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.save(cx)));
    rig.until("the renamed remote", |cx| d.read_with(cx, |d, _| d.remotes().iter().any(|r| r.name == "upstream")));
    assert_eq!(git_cli(&dir, &["config", "branch.main.remote"]).trim(), "upstream");
    rig.cx.update(|window, cx| sync.update(cx, |s, cx| s.open_push(window, cx)));
    rig.until("the push plan", |cx| sync.read_with(cx, |s, _| s.plan().is_some()));
    assert_eq!(sync.read_with(&rig.cx, |s, _| s.plan().unwrap().remote.clone()), "upstream");
    rig.cx.update(|_, cx| sync.update(cx, |s, cx| s.close(cx)));

    // Remove asks first; Cancel keeps it, Remove deletes it.
    let at = d.read_with(&rig.cx, |d, _| d.remotes().iter().position(|r| r.name == "second").unwrap());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| {
        d.update(cx, |d, cx| {
            d.select(at, cx);
            d.confirm_remove(window, cx);
        })
    });
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.labels()), ["Remove", "Cancel"]);
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Remove", window, cx)));
    rig.until("the removed remote", |cx| d.read_with(cx, |d, _| d.remotes().iter().all(|r| r.name != "second")));
    assert_eq!(git_cli(&dir, &["remote"]).trim(), "upstream");
}

#[gpui_kit::test]
fn deleting_a_tag_offers_restore_and_delete_on_remote(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, origin) = repo(&mut rig);
    git_cli(&dir, &["tag", "-a", "v1", "-m", "release one"]);
    git_cli(&dir, &["push", "origin", "v1"]);

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.delete_tag("v1".into(), cx)));
    wait(&mut rig, &git, "the deleted tag", |g| g.last_deleted_tag.is_some());
    assert!(git_cli(&dir, &["tag"]).trim().is_empty());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let actions: Vec<&str> = overlay.read_with(&rig.cx, |o, _| {
        o.log().last().map(|e| e.actions.iter().map(|(l, _)| *l).collect()).unwrap_or_default()
    });
    assert_eq!(actions, ["Restore", "Delete on Remote"]);

    let deleted = git.read_with(&rig.cx, |g, _| g.last_deleted_tag.clone().unwrap());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.restore_tag(deleted.clone(), cx)));
    wait(&mut rig, &git, "the restored tag", |g| g.last_deleted_tag.is_none());
    assert_eq!(git_cli(&dir, &["tag"]).trim(), "v1");
    assert_eq!(git_cli(&dir, &["cat-file", "-t", "v1"]).trim(), "tag", "the annotated tag comes back annotated");

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.delete_tag("v1".into(), cx)));
    wait(&mut rig, &git, "the deleted tag", |g| g.last_deleted_tag.is_some());
    let deleted = git.read_with(&rig.cx, |g, _| g.last_deleted_tag.clone().unwrap());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.delete_tag_on_remotes(deleted, cx)));
    wait(&mut rig, &git, "the remote deletion", |_| true);
    assert!(git_cli(&origin, &["tag"]).trim().is_empty(), "the tag is gone on the remote");
}

#[gpui_kit::test]
fn push_tags_all_and_push_to_another_remote(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, origin) = repo(&mut rig);
    let second = rig.dir.path().join("second.git");
    git_cli(rig.dir.path(), &["init", "--bare", "-b", "main", second.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "second", second.to_str().unwrap()]);
    std::fs::write(dir.join("a.txt"), "b\n").unwrap();
    git_cli(&dir, &["commit", "-am", "second"]);
    git_cli(&dir, &["tag", "light"]);
    refresh(&mut rig, &git);
    wait(&mut rig, &git, "two remotes", |g| g.remotes.len() == 2);

    let sync = rig.ws.read_with(&rig.cx, |w, _| w.sync_dialog().clone());
    rig.cx.update(|window, cx| sync.update(cx, |s, cx| s.open_push(window, cx)));
    rig.until("the push plan", |cx| sync.read_with(cx, |s, _| s.plan().is_some()));
    rig.cx.update(|_, cx| {
        sync.update(cx, |s, cx| {
            s.set_options(true, true, false, false, cx);
            s.set_all_tags(true, cx);
            s.set_remote("second".into(), cx);
        })
    });
    rig.until("the commits for second", |cx| {
        sync.read_with(cx, |s, _| !s.counting() && s.plan().is_some_and(|p| p.commits.len() == 2))
    });
    rig.cx.update(|window, cx| {
        sync.update(cx, |s, cx| {
            s.run_push(window, cx);
        })
    });
    wait(&mut rig, &git, "the push", |_| true);
    rig.cx.run_until_parked();
    let pushed = git_cli(&second, &["for-each-ref", "--format=%(refname)"]);
    assert!(pushed.contains("refs/heads/main") && pushed.contains("refs/tags/light"), "{pushed}");
    assert!(!git_cli(&origin, &["tag"]).contains("light"), "origin is left alone");

    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.push_tag("light".into(), "origin".into(), cx)));
    wait(&mut rig, &git, "the tag push", |_| true);
    rig.cx.run_until_parked();
    assert_eq!(git_cli(&origin, &["tag"]).trim(), "light");
}

#[gpui_kit::test]
fn manage_remotes_shows_the_configured_url_not_the_expanded_one(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir, _origin) = repo(&mut rig);
    git_cli(&dir, &["config", "url.https://token@example.com/.insteadOf", "short:"]);
    git_cli(&dir, &["remote", "add", "shorty", "short:me/app.git"]);
    refresh(&mut rig, &git);
    let d = dialog(&mut rig, &git);
    rig.until("the remotes", |cx| d.read_with(cx, |d, _| d.remotes().iter().any(|r| r.name == "shorty")));
    let url = d.read_with(&rig.cx, |d, _| d.remotes().iter().find(|r| r.name == "shorty").unwrap().url.clone());
    assert_eq!(url, "short:me/app.git");
}
