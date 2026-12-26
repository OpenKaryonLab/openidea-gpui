//! GitHub views against the fake `gh` of `common/fake_gh.py` and real temporary repositories.

mod common;

use common::gh::fake_gh;
use common::{Rig, git_cli, rig};
use gpui_kit::TestAppContext;
use gpui_kit::component::WindowExt as _;
use ide_gpui::forge::{Account, AccountStatus, Forge, GitHub};
use std::path::Path;
use std::process::Command;

/// A trusted project whose `origin` is `github.com/me/app`.
fn github_project(cx: &mut TestAppContext) -> Rig {
    let mut rig = common::rig_prepared(cx, &[], false, |dir| {
        git_cli(dir, &["init", "-q", "-b", "main"]);
        git_cli(dir, &["remote", "add", "origin", "https://github.com/me/app.git"]);
    });
    rig.trust();
    rig
}

fn two_accounts() -> serde_json::Value {
    serde_json::json!({
        "accounts": [{"login": "alice", "active": true}, {"login": "bob", "active": false}],
        "access": {"alice": ["me/app"], "bob": []},
        "orgs": {"alice": ["acme"]},
    })
}

#[gpui_kit::test]
fn the_forge_reads_accounts_access_and_owners(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let gh = fake_gh(rig.dir.path(), two_accounts());
    let forge = GitHub;
    let accounts = forge.accounts().unwrap();
    assert_eq!(
        accounts.iter().map(|a| (a.login.as_str(), a.active)).collect::<Vec<_>>(),
        [("alice", true), ("bob", false)]
    );
    assert_eq!(forge.status(&accounts[0], Some("me/app")), AccountStatus::Ready);
    assert_eq!(forge.status(&accounts[1], Some("me/app")), AccountStatus::NoAccess("me/app".into()));
    assert_eq!(forge.status(&accounts[1], None), AccountStatus::Ready);
    let gone = Account { forge: "github", host: "github.com".into(), login: "carol".into(), active: false };
    assert!(matches!(forge.status(&gone, None), AccountStatus::NotLoggedIn(_)));
    assert_eq!(forge.owners(&accounts[0]).unwrap(), ["alice", "acme"]);
    assert!(forge.repo_exists(&accounts[0], "me/app").unwrap());
    assert!(!forge.repo_exists(&accounts[1], "me/app").unwrap());
    assert_eq!(gh.callers("repos/me/app"), ["alice", "bob", "alice", "bob"], "each call runs as its account");
    assert_eq!(forge.repo_of_remote("git@github.com:me/app.git").as_deref(), Some("me/app"));
    assert_eq!(forge.repo_of_remote("https://gitlab.com/me/app.git"), None);
}

#[gpui_kit::test]
fn the_accounts_page_shows_access_and_switches_the_project_account(cx: &mut TestAppContext) {
    let rig = github_project(cx);
    let gh = fake_gh(rig.dir.path(), two_accounts());
    let mut rig = rig;
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let page = rig.cx.update(|window, cx| ide_gpui::github::open_accounts(backend.clone(), window, cx));
    let probe = page.clone();
    rig.until("the accounts", |cx| probe.read_with(cx, |p, _| p.state().is_some() && !p.loading()));
    page.read_with(&rig.cx, |p, _| {
        let s = p.state().unwrap();
        assert_eq!(s.repo.as_deref(), Some("me/app"));
        assert_eq!(s.access_of("alice"), Some(&AccountStatus::Ready));
        assert_eq!(s.access_of("bob"), Some(&AccountStatus::NoAccess("me/app".into())));
        assert_eq!(s.status.configured_account, "");
        assert_eq!(s.status.effective_account.as_deref(), Some("alice"));
    });

    // Choosing bob: the project's gh calls (pull requests, commit checks) run as bob.
    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.choose("bob".into(), cx)));
    let probe = page.clone();
    rig.until("bob", |cx| {
        probe.read_with(cx, |p, _| !p.loading() && p.state().is_some_and(|s| s.status.configured_account == "bob"))
    });
    let (host, w) = (backend.host.clone(), backend.window.clone());
    let request = || ide_github::GhApiRequest {
        method: "GET".into(),
        endpoint: "user".into(),
        body: None,
        paginate: false,
        host: None,
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let who = rt.block_on(ide_host::ops::github::gh_api(&host, &w, None, request())).unwrap();
    assert!(who.contains("bob"), "{who}");

    // Back to Automatic: gh's active account again.
    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.choose(String::new(), cx)));
    let probe = page.clone();
    rig.until("automatic", |cx| {
        probe.read_with(cx, |p, _| !p.loading() && p.state().is_some_and(|s| s.status.configured_account.is_empty()))
    });
    let who = rt.block_on(ide_host::ops::github::gh_api(&host, &w, None, request())).unwrap();
    assert!(who.contains("alice"), "{who}");

    // An account added with `gh auth login` shows on Refresh, without a restart.
    gh.edit(|s| {
        s["accounts"].as_array_mut().unwrap().push(serde_json::json!({"login": "carol", "active": false}));
        s["access"]["carol"] = serde_json::json!(["me/app"]);
    });
    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.refresh(cx)));
    let probe = page.clone();
    rig.until("carol", |cx| {
        probe.read_with(cx, |p, _| p.state().is_some_and(|s| s.access_of("carol") == Some(&AccountStatus::Ready)))
    });
}

fn git_model(rig: &Rig) -> gpui_kit::Entity<ide_gpui::git::Git> {
    rig.ws.read_with(&rig.cx, |w, cx| w.git(cx))
}

#[gpui_kit::test]
fn share_refuses_a_taken_name_then_creates_a_private_repository_and_pushes(cx: &mut TestAppContext) {
    use ide_gpui::git::RepoState;
    for (key, value) in [
        ("GIT_AUTHOR_NAME", "Tester"),
        ("GIT_AUTHOR_EMAIL", "t@example.com"),
        ("GIT_COMMITTER_NAME", "Tester"),
        ("GIT_COMMITTER_EMAIL", "t@example.com"),
    ] {
        // SAFETY: the same values for every test of this binary.
        unsafe { std::env::set_var(key, value) };
    }
    let mut rig = common::rig_with(cx, &[("main.txt", b"hello\n")]);
    let gh = fake_gh(
        rig.dir.path(),
        serde_json::json!({
            "accounts": [{"login": "alice", "active": true}],
            "access": {"alice": ["alice/taken"]},
            "orgs": {"alice": ["acme"]},
        }),
    );
    rig.trust();
    let git = git_model(&rig);
    let probe = git.clone();
    rig.until("no repository", |cx| {
        probe.update(cx, |g, cx| g.sync(cx));
        probe.read_with(cx, |g, _| g.repo == RepoState::NotRepo)
    });
    let forge: std::sync::Arc<dyn Forge> = std::sync::Arc::new(GitHub);
    let dialog = rig.cx.update(|window, cx| ide_gpui::git::open_share(git.clone(), forge.clone(), window, cx)).unwrap();
    let probe = dialog.clone();
    rig.until("the owners", |cx| probe.read_with(cx, |d, _| !d.loading() && !d.owners().is_empty()));
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.owners().to_vec()), ["alice", "acme"]);

    // A name the account has already: refused, nothing created or changed.
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_fields("taken", "", window, cx);
            d.share(window, cx);
        })
    });
    let probe = dialog.clone();
    rig.until("the refusal", |cx| probe.read_with(cx, |d, _| !d.sharing() && d.error().is_some()));
    assert_eq!(
        dialog.read_with(&rig.cx, |d, _| d.error().map(str::to_owned)).as_deref(),
        Some("Repository alice/taken already exists")
    );
    assert!(gh.read().get("created").is_none());
    assert!(!rig.project().join(".git").exists());

    // The first Share lists the files of the initial commit and commits nothing.
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_fields("app", "An app", window, cx);
            d.set_owner(1, cx);
            d.share(window, cx);
        })
    });
    let probe = dialog.clone();
    rig.until("the file list", |cx| {
        probe.read_with(cx, |d, _| !d.sharing() && (d.files().is_some() || d.error().is_some()))
    });
    let files = dialog.read_with(&rig.cx, |d, _| d.files().map(<[String]>::to_vec));
    assert!(files.is_some_and(|f| f.len() == 1 && f[0].ends_with("main.txt")));
    assert!(gh.read().get("created").is_none());
    let head = Command::new("git").args(["rev-parse", "--verify", "HEAD"]).current_dir(rig.project()).output().unwrap();
    assert!(!head.status.success(), "nothing is committed before the confirmation");

    // A private repository of the organization: the initial commit, the remote and the push.
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.share(window, cx)));
    let probe = dialog.clone();
    rig.until("the share", |cx| {
        probe.read_with(cx, |d, _| !d.sharing() && (d.shared().is_some() || d.error().is_some()))
    });
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.error().map(str::to_owned)), None);
    assert_eq!(
        gh.read()["created"],
        serde_json::json!([{"full_name": "acme/app", "private": true, "description": "An app"}])
    );
    let dir = rig.project();
    let bare = rig.dir.path().join("gh-remotes").join("acme").join("app.git");
    let branch = git_cli(&dir, &["branch", "--show-current"]).trim().to_owned();
    assert_eq!(git_cli(&bare, &["log", "--format=%s", &branch]).trim(), "Initial commit");
    assert!(git_cli(&bare, &["ls-tree", "--name-only", &branch]).lines().any(|l| l == "main.txt"));
    assert_eq!(git_cli(&dir, &["remote", "get-url", "origin"]).trim(), bare.to_str().unwrap());
    assert_eq!(git_cli(&dir, &["rev-parse", "--abbrev-ref", "@{u}"]).trim(), format!("origin/{branch}"));
    let probe = git.clone();
    rig.until("the remote in the model", |cx| {
        probe.read_with(cx, |g, _| g.busy.is_none() && g.remotes.iter().any(|r| r.name == "origin"))
    });

    // Shared already (a GitHub URL; the fake's is a folder): a notice instead of the dialog.
    git_cli(&dir, &["remote", "set-url", "origin", "https://github.com/acme/app.git"]);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    let probe = git.clone();
    rig.until("the GitHub remote", |cx| {
        probe.read_with(cx, |g, _| g.busy.is_none() && g.remotes.iter().any(|r| r.url.contains("github.com")))
    });
    assert!(rig.cx.update(|window, cx| ide_gpui::git::open_share(git.clone(), forge.clone(), window, cx)).is_none());
}

fn git_identity() {
    for (key, value) in [
        ("GIT_AUTHOR_NAME", "Tester"),
        ("GIT_AUTHOR_EMAIL", "t@example.com"),
        ("GIT_COMMITTER_NAME", "Tester"),
        ("GIT_COMMITTER_EMAIL", "t@example.com"),
    ] {
        // SAFETY: the same values for every test of this binary.
        unsafe { std::env::set_var(key, value) };
    }
}

fn alice_gh(rig: &Rig) -> common::gh::FakeGh {
    fake_gh(
        rig.dir.path(),
        serde_json::json!({"accounts": [{"login": "alice", "active": true}], "access": {"alice": []}, "orgs": {}}),
    )
}

#[gpui_kit::test]
fn share_refuses_a_project_folder_inside_a_larger_repository(cx: &mut TestAppContext) {
    git_identity();
    let mut rig = common::rig_prepared(cx, &[("main.txt", b"hello\n")], false, |dir| {
        let outer = dir.parent().unwrap();
        git_cli(outer, &["init", "-q", "-b", "main"]);
        std::fs::write(outer.join("secret.txt"), "x").unwrap();
        git_cli(outer, &["add", "-A"]);
        git_cli(outer, &["commit", "-q", "-m", "monorepo"]);
    });
    let gh = alice_gh(&rig);
    rig.trust();
    let git = git_model(&rig);
    let probe = git.clone();
    rig.until("the repository", |cx| {
        probe.update(cx, |g, cx| g.sync(cx));
        probe.read_with(cx, |g, _| g.repo == ide_gpui::git::RepoState::Repo)
    });
    let forge: std::sync::Arc<dyn Forge> = std::sync::Arc::new(GitHub);
    let dialog = rig.cx.update(|window, cx| ide_gpui::git::open_share(git.clone(), forge, window, cx)).unwrap();
    let probe = dialog.clone();
    rig.until("the owners", |cx| probe.read_with(cx, |d, _| !d.loading() && !d.owners().is_empty()));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.share(window, cx)));
    let probe = dialog.clone();
    rig.until("the refusal", |cx| probe.read_with(cx, |d, _| !d.sharing() && d.error().is_some()));
    let error = dialog.read_with(&rig.cx, |d, _| d.error().map(str::to_owned)).unwrap();
    assert!(error.contains("inside the repository"), "{error}");
    assert!(gh.read().get("created").is_none());
}

#[gpui_kit::test]
fn share_continues_with_the_created_repository_after_a_failed_push(cx: &mut TestAppContext) {
    git_identity();
    let mut rig = common::rig_prepared(cx, &[("main.txt", b"hello\n")], false, |dir| {
        git_cli(dir, &["init", "-q", "-b", "main"]);
        git_cli(dir, &["add", "-A"]);
        git_cli(dir, &["commit", "-q", "-m", "first"]);
        let hook = dir.join(".git/hooks/pre-push");
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        common::make_executable(&hook);
    });
    let gh = alice_gh(&rig);
    rig.trust();
    let git = git_model(&rig);
    let probe = git.clone();
    rig.until("the repository", |cx| {
        probe.update(cx, |g, cx| g.sync(cx));
        probe.read_with(cx, |g, _| g.repo == ide_gpui::git::RepoState::Repo && g.info.is_some())
    });
    let forge: std::sync::Arc<dyn Forge> = std::sync::Arc::new(GitHub);
    let dialog = rig.cx.update(|window, cx| ide_gpui::git::open_share(git.clone(), forge, window, cx)).unwrap();
    let probe = dialog.clone();
    rig.until("the owners", |cx| probe.read_with(cx, |d, _| !d.loading() && !d.owners().is_empty()));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.share(window, cx)));
    let probe = dialog.clone();
    rig.until("the failed push", |cx| probe.read_with(cx, |d, _| !d.sharing() && d.error().is_some()));
    assert!(dialog.read_with(&rig.cx, |d, _| d.resuming()));
    assert_eq!(gh.read()["created"].as_array().unwrap().len(), 1);

    std::fs::remove_file(rig.project().join(".git/hooks/pre-push")).unwrap();
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.share(window, cx)));
    let probe = dialog.clone();
    rig.until("the retry", |cx| {
        probe.read_with(cx, |d, _| !d.sharing() && (d.shared().is_some() || d.error().is_some()))
    });
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.error().map(str::to_owned)), None);
    assert_eq!(gh.read()["created"].as_array().unwrap().len(), 1);
}

fn many_files_repo(cx: &mut TestAppContext, prepare: impl FnOnce(&Path)) -> (Rig, common::gh::FakeGh) {
    git_identity();
    let names: Vec<String> = (0..40).map(|i| format!("f{i:02}.txt")).collect();
    let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x\n"[..])).collect();
    let mut rig = common::rig_prepared(cx, &files, false, prepare);
    let gh = alice_gh(&rig);
    rig.trust();
    (rig, gh)
}

fn open_dialog_for_share(rig: &mut Rig) -> gpui_kit::Entity<ide_gpui::git::ShareDialog> {
    let git = git_model(rig);
    let probe = git.clone();
    rig.until("the repository state", |cx| {
        probe.update(cx, |g, cx| g.sync(cx));
        probe.read_with(cx, |g, _| g.repo != ide_gpui::git::RepoState::Unknown)
    });
    let forge: std::sync::Arc<dyn Forge> = std::sync::Arc::new(GitHub);
    let dialog = rig.cx.update(|window, cx| ide_gpui::git::open_share(git, forge, window, cx)).unwrap();
    let probe = dialog.clone();
    rig.until("the owners", |cx| probe.read_with(cx, |d, _| !d.loading() && !d.owners().is_empty()));
    dialog
}

fn share_once(rig: &mut Rig, dialog: &gpui_kit::Entity<ide_gpui::git::ShareDialog>) {
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.share(window, cx)));
    let probe = dialog.clone();
    rig.until("the step", |cx| {
        probe.read_with(cx, |d, _| !d.sharing() && (d.files().is_some() || d.shared().is_some() || d.error().is_some()))
    });
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn share_lists_every_file_and_removes_an_unused_repository_on_cancel(cx: &mut TestAppContext) {
    let (mut rig, _gh) = many_files_repo(cx, |_| {});
    let dialog = open_dialog_for_share(&mut rig);
    share_once(&mut rig, &dialog);
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.files().map(<[String]>::len)), Some(40));
    assert!(rig.cx.debug_bounds("share-file-39").is_some(), "the last file is in the list too");
    assert!(rig.project().join(".git").exists());
    drop(dialog);
    rig.cx.update(|window, cx| window.close_dialog(cx));
    rig.cx.run_until_parked();
    assert!(!rig.project().join(".git").exists(), "the repository made for the review is removed");
}

#[gpui_kit::test]
fn share_refuses_files_staged_after_the_list(cx: &mut TestAppContext) {
    let (mut rig, _gh) = many_files_repo(cx, |dir| {
        git_cli(dir, &["init", "-q", "-b", "main"]);
        git_cli(dir, &["add", "f00.txt"]);
    });
    let dialog = open_dialog_for_share(&mut rig);
    share_once(&mut rig, &dialog);
    assert!(dialog.read_with(&rig.cx, |d, _| d.files().is_some()));
    std::fs::write(rig.project().join("late.txt"), "x\n").unwrap();
    git_cli(&rig.project(), &["add", "late.txt"]);
    share_once(&mut rig, &dialog);
    let error = dialog.read_with(&rig.cx, |d, _| d.error().map(str::to_owned)).unwrap();
    assert!(error.contains("changed since"), "{error}");
}

#[gpui_kit::test]
fn cancelling_share_keeps_an_existing_repository_whose_state_was_not_read_yet(cx: &mut TestAppContext) {
    let (mut rig, _gh) = many_files_repo(cx, |dir| {
        git_cli(dir, &["init", "-q", "-b", "main"]);
        git_cli(dir, &["add", "-A"]);
        git_cli(dir, &["commit", "-qm", "history"]);
    });
    let dialog = open_dialog_for_share(&mut rig);
    let git = git_model(&rig);
    rig.cx.update(|_, cx| git.update(cx, |g, _| g.repo = ide_gpui::git::RepoState::Unknown));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.share(window, cx)));
    let probe = dialog.clone();
    rig.until("the step", |cx| probe.read_with(cx, |d, _| !d.sharing()));
    drop(dialog);
    rig.cx.update(|window, cx| window.close_dialog(cx));
    rig.cx.run_until_parked();
    assert_eq!(git_cli(&rig.project(), &["log", "--format=%s"]).trim(), "history");
}

#[gpui_kit::test]
fn closing_share_while_the_files_load_removes_the_repository_it_made(cx: &mut TestAppContext) {
    let (mut rig, _gh) = many_files_repo(cx, |_| {});
    let dialog = open_dialog_for_share(&mut rig);
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.share(window, cx)));
    drop(dialog);
    rig.cx.update(|window, cx| window.close_dialog(cx));
    let git = rig.project().join(".git");
    // The listing goes on in the background; whichever ends second removes the folder.
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(5) {
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(!git.exists(), "the repository made for the list is removed");
}

#[gpui_kit::test]
fn issues_filter_pull_requests_and_manage_only_the_selected_remote(cx: &mut TestAppContext) {
    fn click(rig: &mut Rig, selector: &'static str) {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("missing {selector}")).center();
        rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
        rig.cx.run_until_parked();
    }

    let mut rig = github_project(cx);
    git_cli(&rig.project(), &["remote", "add", "upstream", "https://github.com/test/readonly.git"]);
    let mut state = two_accounts();
    state["access"]["alice"] = serde_json::json!(["me/app", "test/readonly"]);
    state["read_only"] = serde_json::json!(["test/readonly"]);
    let mut items = vec![serde_json::json!({"pull_request":{}}); 100];
    items.push(serde_json::json!({"number":7, "title":"Found on second page", "body":"A description", "state":"open"}));
    state["issues"] = serde_json::json!({"me/app":items});
    state["comments"] = serde_json::json!({"7":[{"body":"A comment", "user":{"login":"alice"}}]});
    let gh = fake_gh(rig.dir.path(), state);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let page = rig.cx.update(|window, cx| ide_gpui::github::issues::open(backend, window, cx));
    let wait = |rig: &mut Rig| {
        rig.until("GitHub issues", |cx| page.read_with(cx, |p, _| !p.busy()));
        assert_eq!(page.read_with(&rig.cx, |p, _| p.error().map(str::to_owned)), None);
        rig.cx.run_until_parked();
    };
    wait(&mut rig);
    assert_eq!(page.read_with(&rig.cx, |p, _| p.numbers()), [7]);
    click(&mut rig, "issue-row-7");
    wait(&mut rig);
    assert!(page.read_with(&rig.cx, |p, _| p.comments()[0]["body"] == "A comment"));
    click(&mut rig, "issues-new");
    click(&mut rig, "issue-title");
    rig.cx.simulate_input("Trial");
    click(&mut rig, "issue-send");
    wait(&mut rig);
    assert_eq!(gh.read()["issues"]["me/app"][0]["title"], "Trial");
    click(&mut rig, "issue-comment");
    click(&mut rig, "issue-body");
    rig.cx.simulate_input("Reply");
    click(&mut rig, "issue-send");
    wait(&mut rig);
    assert_eq!(gh.read()["comments"]["102"][0]["body"], "Reply");
    for state in ["closed", "open"] {
        click(&mut rig, "issue-state");
        wait(&mut rig);
        assert_eq!(gh.read()["issues"]["me/app"][0]["state"], state);
    }
    click(&mut rig, "issue-remote-1");
    wait(&mut rig);
    assert!(page.read_with(&rig.cx, |p, _| !p.writable() && p.comments().is_empty() && p.numbers().is_empty()));
}

fn issues_page(
    rig: &mut Rig,
    state: serde_json::Value,
) -> (gpui_kit::Entity<ide_gpui::github::issues::Issues>, common::gh::FakeGh) {
    let gh = fake_gh(rig.dir.path(), state);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let page = rig.cx.update(|window, cx| ide_gpui::github::issues::open(backend, window, cx));
    wait_for_issues(rig, &page);
    (page, gh)
}

fn wait_for_issues(rig: &mut Rig, page: &gpui_kit::Entity<ide_gpui::github::issues::Issues>) {
    rig.until("GitHub issues", |cx| page.read_with(cx, |p, _| !p.busy()));
    assert_eq!(page.read_with(&rig.cx, |p, _| p.error().map(str::to_owned)), None);
    rig.cx.run_until_parked();
}

fn click_issues(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("missing {selector}")).center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn enter_keeps_the_issues_dialog_open_and_closing_it_asks_before_dropping_a_draft(cx: &mut TestAppContext) {
    let mut rig = github_project(cx);
    let mut state = two_accounts();
    state["issues"] = serde_json::json!({"me/app": [{"number":1, "title":"One", "body":"", "state":"open"}]});
    let (_page, gh) = issues_page(&mut rig, state);
    let open = |rig: &mut Rig| rig.cx.update(|window, cx| window.has_active_dialog(cx));
    click_issues(&mut rig, "issues-new");
    click_issues(&mut rig, "issue-title");
    rig.cx.simulate_input("Draft");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert!(open(&mut rig), "Enter in the title field keeps the dialog");
    assert_eq!(gh.read()["issues"]["me/app"].as_array().unwrap().len(), 1, "nothing was sent");
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(open(&mut rig) && rig.cx.debug_bounds("dialog-1").is_some(), "closing with a draft asks first");
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(open(&mut rig), "Keep Editing leaves the issues open");
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert!(!open(&mut rig), "Discard closes the issues");
}

#[gpui_kit::test]
fn issues_load_one_page_of_the_chosen_state_at_a_time(cx: &mut TestAppContext) {
    let mut rig = github_project(cx);
    let mut state = two_accounts();
    let mut items: Vec<_> = (1..=150)
        .rev()
        .map(|n| serde_json::json!({"number":n, "title":format!("Issue {n}"), "body":"", "state":"open"}))
        .collect();
    items.push(serde_json::json!({"number":200, "title":"Old", "body":"", "state":"closed"}));
    state["issues"] = serde_json::json!({"me/app": items});
    let (page, gh) = issues_page(&mut rig, state);
    let lists = |gh: &common::gh::FakeGh| {
        let calls = gh.read()["calls"].as_array().unwrap().clone();
        calls
            .iter()
            .map(|c| c["args"].as_array().unwrap().iter().filter_map(|a| a.as_str()).collect::<Vec<_>>().join(" "))
            .filter(|a| a.contains("/issues?"))
            .collect::<Vec<_>>()
    };
    assert_eq!(page.read_with(&rig.cx, |p, _| p.numbers().len()), 100);
    assert!(page.read_with(&rig.cx, |p, _| p.has_more()));
    let first = lists(&gh);
    assert!(first.len() == 1 && first[0].contains("state=open"), "{first:?}");
    click_issues(&mut rig, "issues-more");
    wait_for_issues(&mut rig, &page);
    assert_eq!(page.read_with(&rig.cx, |p, _| p.numbers().len()), 150);
    assert!(!page.read_with(&rig.cx, |p, _| p.has_more()));
    click_issues(&mut rig, "issues-state-closed");
    wait_for_issues(&mut rig, &page);
    assert_eq!(page.read_with(&rig.cx, |p, _| p.numbers()), [200]);
    assert!(lists(&gh).last().unwrap().contains("state=closed"));
}

#[gpui_kit::test]
fn a_public_repository_takes_new_issues_without_triage_access_but_keeps_their_state(cx: &mut TestAppContext) {
    let mut rig = github_project(cx);
    let mut state = two_accounts();
    state["read_only"] = serde_json::json!(["me/app"]);
    state["public"] = serde_json::json!(["me/app"]);
    state["issues"] = serde_json::json!({"me/app": [{"number":1, "title":"One", "body":"", "state":"open"}]});
    let (page, gh) = issues_page(&mut rig, state);
    assert!(page.read_with(&rig.cx, |p, _| p.writable() && !p.can_triage()));
    click_issues(&mut rig, "issues-new");
    click_issues(&mut rig, "issue-title");
    rig.cx.simulate_input("Public");
    click_issues(&mut rig, "issue-send");
    wait_for_issues(&mut rig, &page);
    assert_eq!(gh.read()["issues"]["me/app"][0]["title"], "Public");
    click_issues(&mut rig, "issue-state");
    wait_for_issues(&mut rig, &page);
    assert_eq!(gh.read()["issues"]["me/app"][0]["state"], "open", "closing needs triage access");
}

#[gpui_kit::test]
fn the_issue_search_asks_github_for_issues_that_are_not_loaded(cx: &mut TestAppContext) {
    let mut rig = github_project(cx);
    let mut state = two_accounts();
    let items: Vec<_> = (1..=150)
        .rev()
        .map(|n| {
            let title = if n == 30 { "Needle in the haystack".to_owned() } else { format!("Issue {n}") };
            serde_json::json!({"number":n, "title":title, "body":"", "state":"open"})
        })
        .collect();
    state["issues"] = serde_json::json!({"me/app": items});
    let (page, gh) = issues_page(&mut rig, state);
    assert_eq!(page.read_with(&rig.cx, |p, _| p.numbers().len()), 100);
    click_issues(&mut rig, "issues-search");
    rig.cx.simulate_input("#12");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("issues-search-hint").is_some(), "the field says Enter searches GitHub");
    rig.cx.simulate_keystrokes("enter");
    wait_for_issues(&mut rig, &page);
    assert_eq!(page.read_with(&rig.cx, |p, _| p.numbers()), [12]);
    rig.cx.simulate_input("34");
    rig.cx.simulate_keystrokes("enter");
    wait_for_issues(&mut rig, &page);
    assert!(page.read_with(&rig.cx, |p, _| p.numbers().is_empty()), "no issue #1234");
    for _ in 0..5 {
        rig.cx.simulate_keystrokes("backspace");
    }
    wait_for_issues(&mut rig, &page);
    rig.cx.simulate_input("needle");
    rig.cx.simulate_keystrokes("enter");
    wait_for_issues(&mut rig, &page);
    assert_eq!(page.read_with(&rig.cx, |p, _| p.numbers()), [30]);
    assert!(gh.read()["searches"][0].as_str().unwrap().contains("repo:me/app is:issue state:open needle"));
    for _ in 0..6 {
        rig.cx.simulate_keystrokes("backspace");
    }
    wait_for_issues(&mut rig, &page);
    assert_eq!(page.read_with(&rig.cx, |p, _| p.numbers().len()), 100, "an empty field lists the issues again");
}

#[gpui_kit::test]
fn load_more_after_closing_a_loaded_issue_skips_no_issue(cx: &mut TestAppContext) {
    let mut rig = github_project(cx);
    let mut state = two_accounts();
    let items: Vec<_> = (1..=150)
        .rev()
        .map(|n| serde_json::json!({"number":n, "title":format!("Issue {n}"), "body":"", "state":"open"}))
        .collect();
    state["issues"] = serde_json::json!({"me/app": items});
    let (page, _gh) = issues_page(&mut rig, state);
    click_issues(&mut rig, "issue-row-150");
    wait_for_issues(&mut rig, &page);
    click_issues(&mut rig, "issue-state");
    wait_for_issues(&mut rig, &page);
    while page.read_with(&rig.cx, |p, _| p.has_more()) {
        click_issues(&mut rig, "issues-more");
        wait_for_issues(&mut rig, &page);
    }
    let mut numbers = page.read_with(&rig.cx, |p, _| p.numbers());
    numbers.sort_unstable();
    assert_eq!(numbers, (1..=150).collect::<Vec<_>>());
}

#[gpui_kit::test]
fn issues_are_filtered_by_person_and_their_menu_copies_the_url_and_starts_a_branch(cx: &mut TestAppContext) {
    let mut rig = github_project(cx);
    let dir = rig.project();
    git_cli(&dir, &["config", "user.name", "Tester"]);
    git_cli(&dir, &["config", "user.email", "t@example.com"]);
    git_cli(&dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    rig.until("the repository", |cx| git.read_with(cx, |g, _| g.branch_name() == Some("main")));
    let mut state = two_accounts();
    let issue = |n: u64, title: &str, by: &str, to: &str| {
        serde_json::json!({"number":n, "title":title, "body":"", "state":"open", "user":{"login":by},
            "assignees":[{"login":to}], "labels":[{"name":"bug"}], "comments":2, "created_at":"2026-12-01T10:20:30Z"})
    };
    let items = [issue(1, "By alice", "alice", "bob"), issue(2, "Crash on start!", "bob", "alice")];
    state["issues"] = serde_json::json!({"me/app": items});
    let (page, gh) = issues_page(&mut rig, state);
    page.update(&mut rig.cx, |p, _| p.set_git(git.clone()));
    let numbers = |rig: &Rig| page.read_with(&rig.cx, |p, _| p.numbers());
    click_issues(&mut rig, "issues-whose-0");
    wait_for_issues(&mut rig, &page);
    assert_eq!(numbers(&rig), [1]);
    assert!(gh.read()["searches"][0].as_str().unwrap().ends_with("state:open author:@me"));
    click_issues(&mut rig, "issues-whose-1");
    wait_for_issues(&mut rig, &page);
    assert_eq!(numbers(&rig), [2]);
    click_issues(&mut rig, "issues-whose-1");
    wait_for_issues(&mut rig, &page);
    assert_eq!(numbers(&rig), [1, 2], "a second click lists everyone's");

    let menu = |rig: &mut Rig, item: &'static str| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let at = rig.cx.debug_bounds("issue-row-2").expect("the issue").center();
        let (button, none) = (gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
        rig.cx.simulate_mouse_down(at, button, none);
        rig.cx.simulate_mouse_up(at, button, none);
        click_issues(rig, item);
    };
    menu(&mut rig, "issue-menu-1");
    let copied = rig.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("https://github.com/me/app/issues/2"));
    menu(&mut rig, "issue-menu-2");
    assert!(!rig.cx.update(|window, cx| window.has_active_dialog(cx)), "the issues make way for the question");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert!(overlay.read_with(&rig.cx, |o, _| o.is_open()));
    rig.cx.simulate_keystrokes("enter");
    rig.until("the branch", |cx| git.read_with(cx, |g, _| g.branch_name() == Some("issue-2-crash-on-start")));
}

#[gpui_kit::test]
fn issues_are_filtered_by_author_label_and_assignee_and_sorted(cx: &mut TestAppContext) {
    let mut rig = github_project(cx);
    let mut state = two_accounts();
    let issue = |n: u64, by: &str, to: &str, label: &str, comments: u64| {
        serde_json::json!({"number":n, "title":format!("Issue {n}"), "body":"", "state":"open", "user":{"login":by},
            "assignees":[{"login":to}], "labels":[{"name":label}], "comments":comments})
    };
    let items = [
        issue(1, "alice", "bob", "good first issue", 1),
        issue(2, "bob", "alice", "bug", 5),
        issue(3, "carol", "bob", "bug", 3),
    ];
    state["issues"] = serde_json::json!({"me/app": items});
    state["choices"] = serde_json::json!({"labels":[{"name":"bug"}, {"name":"good first issue"}],
        "assignees":[{"login":"alice"}, {"login":"bob"}]});
    let (page, gh) = issues_page(&mut rig, state);
    let numbers = |rig: &Rig| page.read_with(&rig.cx, |p, _| p.numbers());
    let pick = |rig: &mut Rig, chip: &'static str, row: &'static str| {
        click_issues(rig, chip);
        rig.until("the list of the filter", |cx| {
            cx.update(|window, _| window.refresh());
            cx.debug_bounds(row).is_some()
        });
        click_issues(rig, row);
        wait_for_issues(rig, &page);
    };
    pick(&mut rig, "issues-filter-1", "issues-filter-menu-2");
    assert_eq!(numbers(&rig), [1], "a label of several words");
    pick(&mut rig, "issues-filter-1", "issues-filter-menu-1");
    assert_eq!(numbers(&rig), [2, 3]);
    pick(&mut rig, "issues-filter-3", "issues-filter-menu-4");
    assert_eq!(numbers(&rig), [3, 2], "least commented first");
    pick(&mut rig, "issues-filter-2", "issues-filter-menu-2");
    assert_eq!(numbers(&rig), [3], "assigned to bob as well");
    pick(&mut rig, "issues-filter-1", "issues-filter-menu-0");
    assert_eq!(numbers(&rig), [1, 3], "Any lifts the label only");
    pick(&mut rig, "issues-filter-0", "issues-filter-menu-1");
    assert_eq!(numbers(&rig), [1], "written by alice");
    let last = gh.read()["searches"].as_array().unwrap().last().unwrap().as_str().unwrap().to_owned();
    assert!(last.ends_with("state:open author:alice assignee:bob"), "{last}");
    click_issues(&mut rig, "issues-whose-0");
    wait_for_issues(&mut rig, &page);
    let last = gh.read()["searches"].as_array().unwrap().last().unwrap().as_str().unwrap().to_owned();
    assert!(last.contains("author:@me") && !last.contains("author:alice"), "one author at a time: {last}");
}
