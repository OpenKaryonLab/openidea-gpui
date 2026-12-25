//! GitLab in the window, against a mock GitLab serving recorded gitlab.com answers.

mod common;

use common::{Rig, rig};
use gpui_kit::Entity;
use ide_gitlab::mock::MockServer;
use ide_gpui::gitlab::accounts::{AccountsDialog, Check, Mode};

struct Mock {
    server: MockServer,
    _rt: tokio::runtime::Runtime,
}

fn mock(setup: impl FnOnce(&MockServer)) -> Mock {
    ide_ssh::secrets::testing::use_memory_store();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let server = rt.block_on(MockServer::with_fixtures());
    setup(&server);
    Mock { server, _rt: rt }
}

fn dialog(rig: &mut Rig) -> Entity<AccountsDialog> {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.gitlab_accounts(window, cx)))
}

fn add_token(rig: &mut Rig, d: &Entity<AccountsDialog>, server: &str, token: &str) {
    let (server, token) = (server.to_owned(), token.to_owned());
    rig.cx.update(|window, cx| {
        d.update(cx, |d, cx| {
            d.open(window, cx);
            d.show_mode(Mode::AddToken, window, cx);
            d.server_input().update(cx, |i, cx| i.set_value(server, window, cx));
            d.token_input().update(cx, |i, cx| i.set_value(token, window, cx));
            d.add_token(cx);
        })
    });
}

#[gpui_kit::test]
fn an_account_added_with_a_token_is_checked_and_can_be_removed(cx: &mut gpui_kit::TestAppContext) {
    let m = mock(|_| {});
    let mut rig = rig(cx);
    let d = dialog(&mut rig);
    add_token(&mut rig, &d, &m.server.url, "glpat-secret-token");
    let gitlab = rig.ws.read_with(&rig.cx, |w, _| w.gitlab().clone());
    rig.until("the account", |cx| gitlab.read_with(cx, |g, _| g.list.accounts.len() == 1));
    let id = gitlab.read_with(&rig.cx, |g, _| g.list.accounts[0].id.clone());
    rig.until("the check", |cx| d.read_with(cx, |d, _| matches!(d.check(&id), Some(Check::Valid(_)))));
    d.read_with(&rig.cx, |d, _| {
        assert_eq!(d.mode(), Mode::List);
        assert!(d.error().is_none());
        let Some(Check::Valid(user)) = d.check(&id) else { unreachable!() };
        assert_eq!(user.username, "user1");
    });
    gitlab.read_with(&rig.cx, |g, _| {
        let a = &g.list.accounts[0];
        assert_eq!((a.username.as_str(), a.server.as_str()), ("user1", m.server.url.as_str()));
        assert_eq!(g.list.default_account.as_deref(), Some(id.as_str()));
        assert!(a.scopes.iter().any(|s| s == "api"));
    });
    let sent = m.server.requests_to("GET", "/api/v4/user");
    assert_eq!(sent[0].header("private-token"), Some("glpat-secret-token"));
    let leaked = ide_ssh::secrets::testing::files_containing(rig.dir.path(), "glpat-secret-token");
    assert!(leaked.iter().all(|f| !f.starts_with(rig.project())), "token in the project: {leaked:?}");

    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.remove(id.clone(), cx)));
    rig.until("no accounts", |cx| gitlab.read_with(cx, |g, _| g.list.accounts.is_empty()));
}

#[gpui_kit::test]
fn the_windows_and_dialogs_are_made_at_their_first_use(cx: &mut gpui_kit::TestAppContext) {
    use ide_gpui::workspace::ToolId::{MergeRequests, Pipelines};
    let _m = mock(|_| {});
    let mut rig = rig(cx);
    let made = |rig: &mut Rig| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.ws.read_with(&rig.cx, |w, _| (w.gitlab_dialogs_made(), w.has_panel(MergeRequests), w.has_panel(Pipelines)))
    };
    assert_eq!(made(&mut rig), (0, false, false), "nothing at the start");

    // Shown the way a restored session or a plugin shows it: the next frame makes the content.
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(MergeRequests, cx)));
    assert_eq!(made(&mut rig), (0, true, false));
    assert!(rig.cx.debug_bounds("gitlab-mr-empty").is_some(), "the content is on screen");
    let panel =
        |rig: &mut Rig| rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.merge_requests(window, cx))).entity_id();
    let first = panel(&mut rig);
    for _ in 0..2 {
        rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_tool(MergeRequests, cx)));
        rig.cx.run_until_parked();
    }
    assert_eq!(panel(&mut rig), first, "hiding keeps it");

    let accounts = dialog(&mut rig);
    assert_eq!(made(&mut rig), (1, true, false), "only the dialog asked for");
    assert_eq!(dialog(&mut rig).entity_id(), accounts.entity_id());
}

#[gpui_kit::test]
fn merge_requests_are_read_when_their_window_is_first_shown(cx: &mut gpui_kit::TestAppContext) {
    let m = mock(|_| {});
    let mut rig = linked_rig(cx, &m);
    rig.cx.run_until_parked();
    let requested = || {
        m.server.requests().iter().any(|r| {
            r.method == "GET" && r.target.split('?').next().is_some_and(|path| path.ends_with("/merge_requests"))
        })
    };
    assert!(!requested(), "no requests before the window opens");
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.open_tool(ide_gpui::workspace::ToolId::MergeRequests, window, cx))
    });
    let panel = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.merge_requests(window, cx)));
    rig.until("the list", |cx| panel.read_with(cx, |p, _| p.merge_requests().len() == 3));
    assert!(requested(), "showing the window fetched the list");
}

#[gpui_kit::test]
fn a_refused_token_keeps_the_form_with_the_servers_answer(cx: &mut gpui_kit::TestAppContext) {
    let m = mock(|s| {
        s.on("GET", "/api/v4/personal_access_tokens/self", 401, r#"{"message":"401 Unauthorized"}"#);
        s.on("GET", "/api/v4/user", 401, r#"{"message":"401 Unauthorized"}"#);
    });
    let mut rig = rig(cx);
    let d = dialog(&mut rig);
    add_token(&mut rig, &d, &m.server.url, "glpat-wrong");
    rig.until("the error", |cx| d.read_with(cx, |d, _| d.error().is_some()));
    d.read_with(&rig.cx, |d, _| {
        assert_eq!(d.mode(), Mode::AddToken);
        assert!(d.error().unwrap().contains("401"), "{:?}", d.error());
    });
    let gitlab = rig.ws.read_with(&rig.cx, |w, _| w.gitlab().clone());
    assert!(gitlab.read_with(&rig.cx, |g, _| g.list.accounts.is_empty()));
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let args: Vec<&str> = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    common::git_cli(dir, &args);
}

#[gpui_kit::test]
fn clone_lists_searches_filters_and_clones_a_project(cx: &mut gpui_kit::TestAppContext) {
    let origin = tempfile::tempdir().unwrap();
    git(origin.path(), &["init", "-q"]);
    std::fs::write(origin.path().join("README.md"), "hello\n").unwrap();
    git(origin.path(), &["add", "-A"]);
    git(origin.path(), &["commit", "-qm", "first"]);
    // A server that names a parent-relative path and a local repository URL.
    let project = serde_json::json!([{
        "id": 7, "name": "App", "path": "../app", "path_with_namespace": "team/app",
        "description": "The app", "visibility": "private",
        "http_url_to_repo": format!("file://{}", origin.path().display()),
        "ssh_url_to_repo": "git@gitlab.example:team/app.git",
        "web_url": "https://gitlab.example/team/app", "last_activity_at": "2026-12-01T10:00:00Z"
    }]);
    let m = mock(|s| {
        s.on("GET", "/api/v4/projects", 200, &project.to_string());
    });
    let mut rig = rig(cx);
    let accounts = dialog(&mut rig);
    add_token(&mut rig, &accounts, &m.server.url, "glpat-clone");
    let gitlab = rig.ws.read_with(&rig.cx, |w, _| w.gitlab().clone());
    rig.until("the account", |cx| gitlab.read_with(cx, |g, _| g.list.accounts.len() == 1));
    rig.cx.update(|_, cx| accounts.update(cx, |d, cx| d.close(cx)));

    let d = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.gitlab_clone(window, cx)));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.show_gitlab_clone(window, cx)));
    rig.until("the projects", |cx| d.read_with(cx, |d, _| !d.is_loading() && d.projects().len() == 1));
    assert_eq!(
        d.read_with(&rig.cx, |d, _| d.selected().map(|p| p.path_with_namespace.clone())),
        Some("team/app".into())
    );
    let listed = m.server.requests_to("GET", "/api/v4/projects");
    assert!(listed.last().unwrap().target.contains("membership=true"), "{}", listed.last().unwrap().target);

    rig.cx.update(|window, cx| d.update(cx, |d, cx| d.set_filter(ide_gitlab::ProjectFilter::Owned, window, cx)));
    rig.until("owned", |_| {
        m.server.requests_to("GET", "/api/v4/projects").iter().any(|r| r.target.contains("owned=true"))
    });
    let search = d.read_with(&rig.cx, |d, _| d.search_input().clone());
    rig.cx.update(|window, cx| search.update(cx, |i, cx| i.focus(window, cx)));
    rig.cx.run_until_parked();
    rig.cx.simulate_input("app");
    // The search waits for the typing to pause.
    rig.cx.executor().advance_clock(std::time::Duration::from_millis(300));
    rig.until("the search", |_| {
        m.server.requests_to("GET", "/api/v4/projects").iter().any(|r| r.target.contains("search=app"))
    });
    rig.until("the projects again", |cx| d.read_with(cx, |d, _| !d.is_loading() && d.selected().is_some()));

    let suggested = d.read_with(&rig.cx, |d, cx| d.directory_input().read(cx).value().to_string());
    assert!(!suggested.contains(".."), "{suggested}");

    let dest = rig.dir.path().join("clones/app");
    let target = dest.to_string_lossy().into_owned();
    rig.cx.update(|window, cx| {
        d.update(cx, |d, cx| {
            d.directory_input().update(cx, |i, cx| i.set_value(target, window, cx));
            d.clone_selected(cx);
        })
    });
    rig.until("the clone", |cx| d.read_with(cx, |d, _| !d.is_cloning()));
    let error = d.read_with(&rig.cx, |d, _| d.error().map(|e| e.to_string()));
    assert!(error.as_deref().is_some_and(|e| e.contains("outside the server")), "{error:?}");
    assert!(!dest.join("README.md").exists());
}

#[gpui_kit::test]
fn share_creates_the_project_in_the_chosen_group_and_pushes(cx: &mut gpui_kit::TestAppContext) {
    let server_repo = tempfile::tempdir().unwrap();
    git(server_repo.path(), &["init", "-q", "--bare"]);
    let namespaces = serde_json::json!([
        { "id": 3, "name": "user1", "path": "user1", "full_path": "user1", "kind": "user" },
        { "id": 7, "name": "Team", "path": "team", "full_path": "team", "kind": "group" }
    ]);
    let m = mock(|s| {
        s.on("GET", "/api/v4/namespaces", 200, &namespaces.to_string());
    });
    let repo_url = format!("{}/team/project.git", m.server.url);
    let created = serde_json::json!({
        "id": 9, "name": "project", "path": "project", "path_with_namespace": "team/project",
        "http_url_to_repo": repo_url,
        "ssh_url_to_repo": "git@gitlab.example:team/project.git",
        "web_url": "https://gitlab.example/team/project"
    });
    m.server.on("POST", "/api/v4/projects", 201, &created.to_string());
    let mut rig = common::rig_prepared(cx, &[("main.rs", b"fn main() {}\n")], false, |dir| {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", "first"]);
        // The URL GitLab gives is checked as is; Git then pushes to a local copy.
        let local = format!("url.file://{}.insteadOf", server_repo.path().display());
        git(dir, &["config", &local, &repo_url]);
    });
    rig.trust();
    let accounts = dialog(&mut rig);
    add_token(&mut rig, &accounts, &m.server.url, "glpat-share");
    let gitlab = rig.ws.read_with(&rig.cx, |w, _| w.gitlab().clone());
    rig.until("the account", |cx| gitlab.read_with(cx, |g, _| g.list.accounts.len() == 1));
    rig.cx.update(|_, cx| accounts.update(cx, |d, cx| d.close(cx)));

    let d = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.gitlab_share(window, cx)));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.show_gitlab_share(window, cx)));
    rig.until("the namespaces", |cx| d.read_with(cx, |d, _| d.namespaces().len() == 2));
    assert_eq!(d.read_with(&rig.cx, |d, cx| d.remote_input().read(cx).value().to_string()), "origin");
    assert_eq!(d.read_with(&rig.cx, |d, cx| d.name_input().read(cx).value().to_string()), "project");
    rig.cx.update(|window, cx| {
        d.update(cx, |d, cx| {
            d.set_namespace(Some(7), window, cx);
            d.set_visibility("internal", window, cx);
            d.share(cx);
        })
    });
    rig.until("the push", |cx| d.read_with(cx, |d, _| !d.is_sharing()));
    d.read_with(&rig.cx, |d, _| {
        assert!(d.error().is_none(), "{:?}", d.error());
        assert!(!d.is_open());
    });
    let body = m.server.requests_to("POST", "/api/v4/projects")[0].body.clone();
    assert!(body.contains(r#""namespace_id":7"#) && body.contains(r#""visibility":"internal""#), "{body}");
    let pushed = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "-q", "refs/heads/main"])
        .current_dir(server_repo.path())
        .output()
        .unwrap();
    assert!(pushed.status.success(), "main was not pushed");
    let config = std::fs::read_to_string(rig.project().join(".git/config")).unwrap();
    assert!(config.contains("[remote \"origin\"]") && !config.contains("glpat-share"), "{config}");
}

#[gpui_kit::test]
fn share_never_sends_a_group_of_one_server_to_another(cx: &mut gpui_kit::TestAppContext) {
    let namespaces = serde_json::json!([
        { "id": 3, "name": "user1", "path": "user1", "full_path": "user1", "kind": "user" },
        { "id": 7, "name": "Team", "path": "team", "full_path": "team", "kind": "group" }
    ]);
    let first = mock(|s| {
        s.on("GET", "/api/v4/namespaces", 200, &namespaces.to_string());
    });
    let second = mock(|s| {
        s.on("GET", "/api/v4/namespaces", 500, r#"{"message":"500 Internal Server Error"}"#);
    });
    let mut rig = common::rig_prepared(cx, &[("main.rs", b"fn main() {}\n")], false, |dir| {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", "first"]);
    });
    rig.trust();
    let accounts = dialog(&mut rig);
    let gitlab = rig.ws.read_with(&rig.cx, |w, _| w.gitlab().clone());
    add_token(&mut rig, &accounts, &first.server.url, "glpat-first");
    rig.until("the first account", |cx| gitlab.read_with(cx, |g, _| g.list.accounts.len() == 1));
    add_token(&mut rig, &accounts, &second.server.url, "glpat-second");
    rig.until("the second account", |cx| gitlab.read_with(cx, |g, _| g.list.accounts.len() == 2));
    rig.cx.update(|_, cx| accounts.update(cx, |d, cx| d.close(cx)));
    let ids: Vec<(String, String)> =
        gitlab.read_with(&rig.cx, |g, _| g.list.accounts.iter().map(|a| (a.id.clone(), a.server.clone())).collect());
    let id_of = |server: &str| ids.iter().find(|(_, s)| s == server).unwrap().0.clone();

    let d = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.gitlab_share(window, cx)));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.show_gitlab_share(window, cx)));
    let first_id = id_of(&first.server.url);
    rig.cx.update(|window, cx| d.update(cx, |d, cx| d.set_account(&first_id, window, cx)));
    rig.until("the first server's groups", |cx| d.read_with(cx, |d, _| d.namespaces().len() == 2));
    rig.cx.update(|window, cx| d.update(cx, |d, cx| d.set_namespace(Some(7), window, cx)));

    // Another account, and Share before (or without) its groups: nothing is created anywhere.
    let second_id = id_of(&second.server.url);
    rig.cx.update(|window, cx| {
        d.update(cx, |d, cx| {
            d.set_account(&second_id, window, cx);
            d.share(cx);
        })
    });
    assert!(d.read_with(&rig.cx, |d, _| d.namespaces().is_empty() && !d.is_sharing()));
    rig.until("the failed lookup", |_| !second.server.requests_to("GET", "/api/v4/namespaces").is_empty());
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.share(cx)));
    rig.cx.run_until_parked();
    assert!(d.read_with(&rig.cx, |d, _| d.error().is_some() && !d.is_sharing()));
    assert!(second.server.requests_to("POST", "/api/v4/projects").is_empty());
    assert!(first.server.requests_to("POST", "/api/v4/projects").is_empty());
}

/// A trusted project whose `origin` is the mock's recorded project, with an account for the mock.
fn linked_rig(cx: &mut gpui_kit::TestAppContext, m: &Mock) -> Rig {
    let url = format!("{}/{}.git", m.server.url, ide_gitlab::mock::FIXTURE_PROJECT);
    let mut rig = common::rig_prepared(cx, &[("main.rs", b"fn main() {}\n")], false, |dir| {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", "first"]);
        git(dir, &["remote", "add", "origin", &url]);
    });
    rig.trust();
    let accounts = dialog(&mut rig);
    add_token(&mut rig, &accounts, &m.server.url, "glpat-linked");
    rig.cx.update(|_, cx| accounts.update(cx, |d, cx| d.close(cx)));
    let gitlab = rig.ws.read_with(&rig.cx, |w, _| w.gitlab().clone());
    rig.until("the project link", |cx| gitlab.read_with(cx, |g, _| g.link.is_some()));
    rig
}

#[gpui_kit::test]
fn merge_requests_are_listed_filtered_and_shown_with_their_details(cx: &mut gpui_kit::TestAppContext) {
    let m = mock(|_| {});
    let mut rig = linked_rig(cx, &m);
    let panel = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.merge_requests(window, cx)));
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.open_tool(ide_gpui::workspace::ToolId::MergeRequests, window, cx))
    });
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(cx)));
    rig.until("the list", |cx| panel.read_with(cx, |p, _| !p.is_loading() && p.merge_requests().len() == 3));
    assert!(panel.read_with(&rig.cx, |p, _| p.error().is_none()));

    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.author_input().clone().update(cx, |i, cx| i.set_value("user1", window, cx));
            p.label_input().clone().update(cx, |i, cx| i.set_value("bug, ui", window, cx));
            p.reload(cx);
        })
    });
    let prefix = format!("/api/v4/projects/{}/merge_requests?", ide_gitlab::mock::FIXTURE_PROJECT_ID);
    rig.until("the filtered list", |_| {
        m.server.requests_to("GET", &prefix).iter().any(|r| r.target.contains("author_username=user1"))
    });
    let filtered = m.server.requests_to("GET", &prefix).last().unwrap().target.clone();
    assert!(filtered.contains("labels=bug%2Cui") || filtered.contains("labels=bug,ui"), "{filtered}");
    assert!(filtered.contains("state=opened"), "{filtered}");

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(ide_gitlab::mock::FIXTURE_MR, cx)));
    rig.until("the details", |cx| panel.read_with(cx, |p, _| p.details().is_some_and(|d| !d.commits.is_empty())));
    panel.read_with(&rig.cx, |p, _| {
        let d = p.details().unwrap();
        assert_eq!(d.mr.iid, ide_gitlab::mock::FIXTURE_MR);
        assert!(!d.files.is_empty() && d.approvals.is_some());
        assert!(d.mr.head_pipeline.is_some());
    });
}

#[gpui_kit::test]
fn review_threads_are_resolved_answered_and_new_comments_land_on_their_line(cx: &mut gpui_kit::TestAppContext) {
    use ide_gitlab::mock::{FIXTURE_MR, FIXTURE_PROJECT_ID};
    let threads: serde_json::Value = serde_json::from_str(ide_gitlab::mock::fixture::DISCUSSIONS).unwrap();
    let thread = threads.as_array().unwrap().iter().find(|d| d["notes"][0]["resolvable"] == true).unwrap().clone();
    let id = thread["id"].as_str().unwrap().to_owned();
    let mr = format!("/api/v4/projects/{FIXTURE_PROJECT_ID}/merge_requests/{FIXTURE_MR}");
    let note = r#"{"id":99,"body":"ok","system":false,"resolvable":true,"resolved":false}"#;
    let m = mock(|s| {
        s.on("PUT", &format!("{mr}/discussions/{id}"), 200, &thread.to_string());
        s.on("POST", &format!("{mr}/discussions/{id}/notes"), 201, note);
        s.on("POST", &format!("{mr}/discussions"), 201, &format!(r#"{{"id":"new","notes":[{note}]}}"#));
    });
    let mut rig = linked_rig(cx, &m);
    let panel = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.merge_requests(window, cx)));
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.select(FIXTURE_MR, cx);
            p.set_tab(ide_gpui::gitlab::mr::Tab::Changes, cx);
        })
    });
    rig.until("the review", |cx| panel.read_with(cx, |p, _| p.review().is_some()));
    let review = panel.read_with(&rig.cx, |p, _| p.review().unwrap().clone());
    assert!(review.read_with(&rig.cx, |r, _| r.threads().any(|d| d.id == id)), "the inline thread is placed");

    rig.cx.update(|_, cx| review.update(cx, |r, cx| r.set_resolved(id.clone(), true, cx)));
    rig.until("the resolve", |_| !m.server.requests_to("PUT", &format!("{mr}/discussions/")).is_empty());
    assert!(m.server.requests_to("PUT", &mr)[0].body.contains(r#""resolved":true"#));

    rig.cx.update(|window, cx| {
        review.update(cx, |r, cx| {
            let input = r.reply_input(&id, window, cx);
            input.update(cx, |i, cx| i.set_value("Thanks, fixed", window, cx));
            r.send_reply(id.clone(), cx);
        })
    });
    rig.until("the reply", |_| !m.server.requests_to("POST", &format!("{mr}/discussions/{id}/notes")).is_empty());
    assert!(m.server.requests_to("POST", &format!("{mr}/discussions/{id}/notes"))[0].body.contains("Thanks, fixed"));

    rig.until("the review idle", |cx| review.read_with(cx, |r, _| !r.is_busy()));
    rig.cx.update(|window, cx| {
        review.update(cx, |r, cx| {
            let draft = ide_gpui::gitlab::review::Draft { path: "network/gitlab.go".into(), new_side: true, line: 790 };
            r.comment_on(draft, window, cx);
            let input = r.draft().unwrap().1.clone();
            input.update(cx, |i, cx| i.set_value("Nit: name this", window, cx));
            r.send_comment(cx);
        })
    });
    let new = format!("{mr}/discussions");
    rig.until("the comment", |_| m.server.requests_to("POST", &new).iter().any(|r| r.target.ends_with("/discussions")));
    let body =
        m.server.requests_to("POST", &new).into_iter().find(|r| r.target.ends_with("/discussions")).unwrap().body;
    assert!(body.contains("Nit: name this") && body.contains(r#""new_line":790"#), "{body}");
    assert!(body.contains(r#""new_path":"network/gitlab.go""#), "{body}");
    rig.until("the draft closed", |cx| review.read_with(cx, |r, _| r.draft().is_none()));
}

#[gpui_kit::test]
fn a_merge_request_that_fails_to_load_shows_the_error_and_a_retry(cx: &mut gpui_kit::TestAppContext) {
    use ide_gitlab::mock::{FIXTURE_MR, FIXTURE_PROJECT_ID};
    let mr = format!("/api/v4/projects/{FIXTURE_PROJECT_ID}/merge_requests/{FIXTURE_MR}");
    let m = mock(|s| {
        s.on("GET", &format!("{mr}/discussions"), 404, r#"{"message":"404 Merge Request Not Found"}"#);
    });
    let mut rig = linked_rig(cx, &m);
    let panel = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.merge_requests(window, cx)));
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.open_tool(ide_gpui::workspace::ToolId::MergeRequests, window, cx))
    });
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(FIXTURE_MR, cx)));
    rig.until("the failed load", |cx| panel.read_with(cx, |p, _| p.status().is_some_and(|s| !s.0)));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("gitlab-mr-details-error").is_some(), "the error is shown");
    let retry = rig.cx.debug_bounds("gitlab-mr-details-retry").expect("with a retry");
    let asked = m.server.requests_to("GET", &format!("{mr}/discussions")).len();
    rig.cx.simulate_click(retry.center(), gpui_kit::Modifiers::none());
    rig.until("the retry", |_| m.server.requests_to("GET", &format!("{mr}/discussions")).len() > asked);
}

fn selected_mr(rig: &mut Rig) -> Entity<ide_gpui::gitlab::mr::MrPanel> {
    let panel = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.merge_requests(window, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(ide_gitlab::mock::FIXTURE_MR, cx)));
    rig.until("the details", |cx| panel.read_with(cx, |p, _| p.details().is_some() && !p.is_loading()));
    panel
}

#[gpui_kit::test]
fn a_merge_request_is_approved_merged_with_options_and_marked_as_draft(cx: &mut gpui_kit::TestAppContext) {
    use ide_gitlab::mock::{FIXTURE_MR, FIXTURE_PROJECT_ID, fixture};
    let mr = format!("/api/v4/projects/{FIXTURE_PROJECT_ID}/merge_requests/{FIXTURE_MR}");
    let auto = fixture::MERGE_REQUEST.replacen(
        r#""merge_when_pipeline_succeeds": false"#,
        r#""merge_when_pipeline_succeeds": true"#,
        1,
    );
    let m = mock(|s| {
        s.on("POST", &format!("{mr}/approve"), 201, "{}");
        s.on("POST", &format!("{mr}/unapprove"), 201, "{}");
        s.on("PUT", &format!("{mr}/merge"), 200, &auto);
        s.on("PUT", &mr, 200, fixture::MERGE_REQUEST);
    });
    let mut rig = linked_rig(cx, &m);
    let panel = selected_mr(&mut rig);
    let idle = |rig: &mut Rig, what: &str| rig.until(what, |cx| panel.read_with(cx, |p, _| !p.is_busy()));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.approve(true, cx)));
    idle(&mut rig, "the approval");
    let approve = m.server.requests_to("POST", &format!("{mr}/approve"));
    assert_eq!(approve.len(), 1);
    assert!(approve[0].body.contains(r#""sha":"a3956cf4"#), "{}", approve[0].body);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.status().cloned()), Some((true, "Approved".to_owned())));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.approve(false, cx)));
    idle(&mut rig, "the revoke");
    assert_eq!(m.server.requests_to("POST", &format!("{mr}/unapprove")).len(), 1);

    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.toggle_merge_form(cx);
            assert!(p.merge_form().open);
            let form = ide_gpui::gitlab::mr_actions::MergeForm {
                open: true,
                squash: true,
                remove_source_branch: true,
                when_pipeline_succeeds: true,
            };
            p.set_merge_form(form, cx);
            p.merge(cx);
        })
    });
    idle(&mut rig, "the merge");
    let merge = m.server.requests_to("PUT", &format!("{mr}/merge"));
    let body = merge[0].json();
    assert_eq!(body["squash"], true);
    assert_eq!(body["should_remove_source_branch"], true);
    assert_eq!(body["merge_when_pipeline_succeeds"], true);
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.status().cloned(), Some((true, "Set to merge when the pipeline succeeds".to_owned())));
        assert!(!p.merge_form().open, "the form closes after the merge");
    });

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_draft(true, cx)));
    idle(&mut rig, "the draft");
    let put = m.server.requests().into_iter().filter(|r| r.method == "PUT" && r.target == mr).collect::<Vec<_>>();
    assert!(put[0].json()["title"].as_str().unwrap().starts_with("Draft: "), "{}", put[0].body);
}

#[gpui_kit::test]
fn an_action_on_a_shown_merge_request_never_lands_on_the_project_the_remote_names_now(
    cx: &mut gpui_kit::TestAppContext,
) {
    let m = mock(|_| {});
    let mut rig = linked_rig(cx, &m);
    let panel = selected_mr(&mut rig);
    // The remote now names another project on the same server, which may have a merge request with the same number.
    git(&rig.project(), &["remote", "set-url", "origin", &format!("{}/other/app.git", m.server.url)]);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_draft(true, cx)));
    rig.until("the refusal", |cx| panel.read_with(cx, |p, _| !p.is_busy() && p.status().is_some()));
    assert_eq!(
        panel.read_with(&rig.cx, |p, _| p.status().cloned()),
        Some((false, ide_host::gitlab::PROJECT_CHANGED.to_owned()))
    );
    assert!(m.server.requests().iter().all(|r| r.method != "PUT"), "nothing was written");
}

#[gpui_kit::test]
fn editing_the_remote_in_an_open_project_links_the_project_it_names_now(cx: &mut gpui_kit::TestAppContext) {
    let m = mock(|_| {});
    let mut rig = linked_rig(cx, &m);
    git(&rig.project(), &["remote", "set-url", "origin", &format!("{}/other/app.git", m.server.url)]);
    let repo = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    rig.cx.update(|_, cx| repo.update(cx, |g, cx| g.refresh(cx)));
    let gitlab = rig.ws.read_with(&rig.cx, |w, _| w.gitlab().clone());
    rig.until("the new link", |cx| {
        gitlab.read_with(cx, |g, _| g.link.as_ref().is_some_and(|l| l.project == "other/app"))
    });
}

#[gpui_kit::test]
fn a_merge_request_is_created_from_the_current_branch_and_offered_after_a_push(cx: &mut gpui_kit::TestAppContext) {
    use ide_gitlab::mock::{FIXTURE_PROJECT_ID, fixture};
    let p = format!("/api/v4/projects/{FIXTURE_PROJECT_ID}");
    let m = mock(|s| {
        s.on(
            "GET",
            &format!("{p}/repository/branches"),
            200,
            r#"[{"name":"main","default":true},{"name":"feature/add-login"}]"#,
        );
        s.on("GET", &format!("{p}/users"), 200, r#"[{"id":7,"username":"alice","name":"Alice"}]"#);
        s.on("GET", &format!("{p}/merge_requests"), 200, "[]");
        s.on("POST", &format!("{p}/merge_requests"), 201, fixture::MERGE_REQUEST);
    });
    let mut rig = linked_rig(cx, &m);
    git(&rig.project(), &["checkout", "-qb", "feature/add-login"]);
    let git_entity = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    rig.cx.update(|_, cx| git_entity.update(cx, |g, cx| g.refresh(cx)));
    rig.until("the branch", |cx| git_entity.read_with(cx, |g, _| g.branch_name() == Some("feature/add-login")));

    // A push of a branch without a merge request offers one.
    let pushed = ide_gpui::git::PushTarget { remote: "origin".into(), branch: "feature/add-login".into() };
    rig.cx.update(|_, cx| git_entity.update(cx, |_, cx| cx.emit(ide_gpui::git::GitEvent::Pushed(pushed))));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the offer", |cx| {
        overlay.read_with(cx, |o, _| o.notice().is_some_and(|(_, t)| t.contains("Create a merge request")))
    });
    let asked = m.server.requests_to("GET", &format!("{p}/merge_requests?"));
    assert!(asked.iter().any(|r| r.target.contains("source_branch=feature%2Fadd-login")), "{asked:?}");
    m.server.on("GET", &format!("{p}/merge_requests"), 200, fixture::MERGE_REQUESTS);

    // Another branch checked out before the offer is taken: the form is still for the pushed one.
    git(&rig.project(), &["checkout", "-qb", "other"]);
    rig.cx.update(|_, cx| git_entity.update(cx, |g, cx| g.refresh(cx)));
    rig.until("the other branch", |cx| git_entity.read_with(cx, |g, _| g.branch_name() == Some("other")));
    let dialog = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.gitlab_create_mr(window, cx)));
    let create = rig.cx.update(|_, cx| {
        overlay.update(cx, |o, _| {
            let id = o.log().iter().rev().find(|e| e.text.contains("Create a merge request")).map(|e| e.id).unwrap();
            o.take_action(id, 0).unwrap()
        })
    });
    rig.cx.update(|window, cx| create(window, cx));
    rig.until("the target", |cx| dialog.read_with(cx, |d, cx| d.target(cx).is_some()));
    dialog.read_with(&rig.cx, |d, cx| {
        assert!(d.is_open());
        assert_eq!(d.source(), "feature/add-login");
        assert_eq!(d.target(cx).as_deref(), Some("main"));
        assert_eq!(d.title_input().read(cx).value().as_ref(), "Add login");
    });
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.reviewers_input().update(cx, |i, cx| i.set_value("@alice", window, cx));
            d.labels_input().update(cx, |i, cx| i.set_value("ui, auth", window, cx));
            d.set_draft(true, cx);
            d.create(cx);
        })
    });
    rig.until("the dialog closed", |cx| dialog.read_with(cx, |d, _| !d.is_open()));
    let sent = m.server.requests_to("POST", &format!("{p}/merge_requests"))[0].json();
    assert_eq!(sent["source_branch"], "feature/add-login");
    assert_eq!(sent["target_branch"], "main");
    assert_eq!(sent["title"], "Draft: Add login");
    assert_eq!(sent["reviewer_ids"], serde_json::json!([7]));
    assert_eq!(sent["labels"], "ui,auth");
    let panel = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.merge_requests(window, cx)));
    rig.until("the new one shown", |cx| panel.read_with(cx, |p, _| p.details().is_some()));
}

fn show_log(rig: &mut Rig) -> Entity<ide_gpui::git::LogPanel> {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(ide_gpui::workspace::ToolId::Git, window, cx)));
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    rig.until("the log", |cx| git.read_with(cx, |g, _| !g.log.is_empty()));
    rig.ws.read_with(&rig.cx, |w, _| w.log_panel())
}

#[gpui_kit::test]
fn the_log_shows_each_commits_pipeline_and_the_branch_widget_the_branchs(cx: &mut gpui_kit::TestAppContext) {
    let m = mock(|_| {});
    let mut rig = linked_rig(cx, &m);
    let log = show_log(&mut rig);
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    let head = git.read_with(&rig.cx, |g, _| g.log[0].id.clone());
    assert!(log.read_with(&rig.cx, |l, _| l.shows_pipelines()));
    assert!(rig.cx.debug_bounds("git-col-pipelines").is_some(), "the column header");
    rig.until("the commit's pipeline", |cx| log.read_with(cx, |l, _| l.commit_pipeline(&head).is_some()));
    log.read_with(&rig.cx, |l, _| {
        let pl = l.commit_pipeline(&head).unwrap();
        assert_eq!(pl.status, "failed");
        assert!(pl.stages.iter().any(|(stage, state)| stage == "test" && state == "failed"));
        assert!(pl.web_url.starts_with(&m.server.url) && pl.web_url.ends_with("/pipelines/3163635291"));
    });
    let asked = m.server.requests_to("POST", "/api/graphql");
    assert_eq!(asked.len(), 1, "one batch for the rows on screen");
    assert!(asked[0].body.contains(&head));

    let prefix = format!("/api/v4/projects/{}/pipelines?", ide_gitlab::mock::FIXTURE_PROJECT_ID);
    rig.until("the branch pipeline", |_| {
        m.server.requests_to("GET", &prefix).iter().any(|r| r.target.contains("ref=main"))
    });
    rig.until("the badge", |cx| cx.debug_bounds("gitlab-branch-pipeline-running").is_some());
}

#[gpui_kit::test]
fn a_remote_without_an_account_shows_no_pipeline_column_and_asks_nothing(cx: &mut gpui_kit::TestAppContext) {
    let m = mock(|_| {});
    let url = format!("{}/{}.git", m.server.url, ide_gitlab::mock::FIXTURE_PROJECT);
    let mut rig = common::rig_prepared(cx, &[("main.rs", b"fn main() {}\n")], false, |dir| {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", "first"]);
        git(dir, &["remote", "add", "origin", &url]);
    });
    rig.trust();
    let log = show_log(&mut rig);
    rig.cx.run_until_parked();
    assert!(!log.read_with(&rig.cx, |l, _| l.shows_pipelines()));
    assert!(m.server.requests_to("POST", "/api/graphql").is_empty());
    assert!(m.server.requests_to("GET", "/api/v4/projects/").is_empty());
    assert!(rig.cx.debug_bounds("git-resize-pipelines").is_none());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert!(overlay.read_with(&rig.cx, |o, _| o.notice().is_none_or(|(l, _)| *l != ide_gpui::prompt::Level::Error)));
}

#[gpui_kit::test]
fn pipelines_show_their_jobs_and_coloured_logs_and_ask_before_a_retry_or_cancel(cx: &mut gpui_kit::TestAppContext) {
    use ide_gitlab::mock::{FIXTURE_PIPELINE, FIXTURE_PROJECT_ID};
    use ide_gpui::gitlab::pipelines::{Target, Verb};
    let p = format!("/api/v4/projects/{FIXTURE_PROJECT_ID}");
    let job = 18712775489u64;
    let m = mock(|s| {
        // The pipeline whose jobs are recorded is listed, so a reload of the list (the remotes or the branch
        // read again) keeps it selected; the recorded list has others only, and their jobs answer 404.
        let list = format!("[{}]", ide_gitlab::mock::fixture::PIPELINE);
        s.on("GET", &format!("{p}/pipelines"), 200, &list);
        s.on("POST", &format!("{p}/jobs/{job}/retry"), 201, r#"{"id":1,"name":"unit tests","status":"pending"}"#);
        s.on(
            "POST",
            &format!("{p}/pipelines/{FIXTURE_PIPELINE}/cancel"),
            200,
            r#"{"id":3163635291,"status":"canceled"}"#,
        );
    });
    let mut rig = linked_rig(cx, &m);
    let panel = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.pipelines(window, cx)));
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.open_tool(ide_gpui::workspace::ToolId::Pipelines, window, cx))
    });
    rig.until("the pipelines", |cx| panel.read_with(cx, |p, _| !p.pipelines().is_empty()));
    let asked = m.server.requests_to("GET", &format!("{p}/pipelines?"));
    assert!(asked.iter().any(|r| r.target.contains("ref=main")), "the current branch: {asked:?}");

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(FIXTURE_PIPELINE, cx)));
    rig.until("the jobs", |cx| panel.read_with(cx, |p, _| !p.jobs().is_empty()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.open_job(job, cx)));
    rig.until("the log", |cx| panel.read_with(cx, |p, _| !p.trace().is_empty()));
    panel.read_with(&rig.cx, |p, _| {
        assert!(p.trace().iter().any(|l| l.spans.iter().any(|s| s.fg.is_some())), "ANSI colours are kept");
        assert!(p.trace().iter().any(|l| l.section.is_some()), "sections fold");
    });

    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.ask(Verb::Retry, Target::Job(job), window, cx)));
    rig.cx.run_until_parked();
    assert!(overlay.read_with(&rig.cx, |o, _| o.title().is_some_and(|t| t.starts_with("Retry"))));
    assert!(m.server.requests_to("POST", &format!("{p}/jobs/")).is_empty(), "nothing before the answer");
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Retry", window, cx)));
    rig.until("the retry", |cx| panel.read_with(cx, |p, _| p.status().is_some()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.status().cloned()), Some((true, "Started job unit tests".to_owned())));
    assert_eq!(m.server.requests_to("POST", &format!("{p}/jobs/{job}/retry")).len(), 1);

    let cancel = format!("{p}/pipelines/{FIXTURE_PIPELINE}/cancel");
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.ask(Verb::Cancel, Target::Pipeline(FIXTURE_PIPELINE), window, cx))
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));
    rig.cx.run_until_parked();
    assert!(m.server.requests_to("POST", &cancel).is_empty(), "dismissed");
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.ask(Verb::Cancel, Target::Pipeline(FIXTURE_PIPELINE), window, cx))
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel Pipeline", window, cx)));
    rig.until("the cancel", |_| !m.server.requests_to("POST", &cancel).is_empty());
}

type Panel = Entity<ide_gpui::gitlab::pipelines::PipelinesPanel>;

fn pipelines_path(suffix: &str) -> String {
    format!("/api/v4/projects/{}/pipelines{suffix}", ide_gitlab::mock::FIXTURE_PROJECT_ID)
}

/// How often pipeline `id` itself was read (not its jobs).
fn pipeline_reads(m: &Mock, id: u64) -> usize {
    let path = pipelines_path(&format!("/{id}"));
    m.server.requests_to("GET", &path).iter().filter(|r| r.target == path).count()
}

/// The recorded list does not have FIXTURE_PIPELINE (it is newer pipelines only); its jobs and log are recorded.
/// Selects it once the list of the current branch is shown, so no late reload of the list follows.
fn open_unlisted_pipeline(rig: &mut Rig, m: &Mock, panel: &Panel, branch: &str) {
    use ide_gitlab::mock::FIXTURE_PIPELINE;
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.open_tool(ide_gpui::workspace::ToolId::Pipelines, window, cx))
    });
    let asked = format!("ref={branch}");
    rig.until("the list of the branch", |cx| {
        panel.read_with(cx, |p, _| !p.is_loading() && !p.pipelines().is_empty())
            && m.server.requests_to("GET", &pipelines_path("?")).iter().any(|r| r.target.contains(&asked))
    });
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(FIXTURE_PIPELINE, cx)));
    rig.until("the jobs", |cx| {
        panel.read_with(cx, |p, _| p.selected() == Some(FIXTURE_PIPELINE) && !p.jobs().is_empty())
    });
}

fn reload_pipelines(rig: &mut Rig, panel: &Panel) {
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(cx)));
    rig.until("the reload", |cx| panel.read_with(cx, |p, _| !p.is_loading()));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_reload_keeps_the_selected_pipeline_that_fell_off_the_list_and_its_open_job(cx: &mut gpui_kit::TestAppContext) {
    use ide_gitlab::mock::FIXTURE_PIPELINE;
    let m = mock(|_| {});
    let mut rig = linked_rig(cx, &m);
    let panel = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.pipelines(window, cx)));
    open_unlisted_pipeline(&mut rig, &m, &panel, "main");
    let job = 18712775489u64;
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.open_job(job, cx)));
    rig.until("the log", |cx| panel.read_with(cx, |p, _| !p.trace().is_empty()));

    let before = pipeline_reads(&m, FIXTURE_PIPELINE);
    reload_pipelines(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.selected(), Some(FIXTURE_PIPELINE));
        assert!(p.pipelines().iter().any(|l| l.id == FIXTURE_PIPELINE), "its row stays");
        assert!(!p.jobs().is_empty());
        assert!(!p.trace().is_empty(), "the open job stays");
    });
    assert!(pipeline_reads(&m, FIXTURE_PIPELINE) > before, "the pipeline was read by its id");

    // Another failure of that read keeps the row.
    m.server.on(
        "GET",
        &pipelines_path(&format!("/{FIXTURE_PIPELINE}")),
        500,
        r#"{"message":"500 Internal Server Error"}"#,
    );
    reload_pipelines(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.selected(), Some(FIXTURE_PIPELINE));
        assert!(p.pipelines().iter().any(|l| l.id == FIXTURE_PIPELINE), "the old row stays");
        assert!(!p.trace().is_empty());
    });

    // Gone from GitLab: the first pipeline.
    m.server.on("GET", &pipelines_path(&format!("/{FIXTURE_PIPELINE}")), 404, r#"{"message":"404 Not found"}"#);
    reload_pipelines(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.selected(), p.pipelines().first().map(|l| l.id));
        assert!(p.pipelines().iter().all(|l| l.id != FIXTURE_PIPELINE));
    });
}

#[gpui_kit::test]
fn a_selection_made_while_the_list_loads_is_kept_though_the_new_list_lacks_it(cx: &mut gpui_kit::TestAppContext) {
    use ide_gitlab::mock::{FIXTURE_PIPELINE, fixture};
    let m = mock(|_| {});
    let mut rig = linked_rig(cx, &m);
    let panel = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.pipelines(window, cx)));
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.open_tool(ide_gpui::workspace::ToolId::Pipelines, window, cx))
    });
    rig.until("the list", |cx| panel.read_with(cx, |p, _| !p.is_loading() && p.pipelines().len() > 1));
    let ids: Vec<u64> = panel.read_with(&rig.cx, |p, _| p.pipelines().iter().map(|l| l.id).collect());
    let (shown, picked) = (ids[0], ids[1]);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(shown, cx)));
    rig.cx.run_until_parked();

    // Newer pipelines push both off the list; GitLab still has the picked one.
    m.server.on("GET", &pipelines_path(""), 200, &format!("[{}]", fixture::PIPELINE));
    let row = fixture::PIPELINE.replace(&FIXTURE_PIPELINE.to_string(), &picked.to_string());
    m.server.on("GET", &pipelines_path(&format!("/{picked}")), 200, &row);
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.reload(cx);
            p.select(picked, cx);
        })
    });
    rig.until("the reload", |cx| panel.read_with(cx, |p, _| !p.is_loading()));
    rig.cx.run_until_parked();
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.selected(), Some(picked));
        assert!(p.pipelines().iter().any(|l| l.id == picked), "its row is read");
    });
}

#[gpui_kit::test]
fn a_reload_for_another_branch_or_scope_selects_the_first_pipeline(cx: &mut gpui_kit::TestAppContext) {
    use ide_gitlab::mock::FIXTURE_PIPELINE;
    use ide_gpui::gitlab::pipelines::Scope;
    let m = mock(|_| {});
    let mut rig = linked_rig(cx, &m);
    let panel = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.pipelines(window, cx)));
    open_unlisted_pipeline(&mut rig, &m, &panel, "main");
    let first = |rig: &Rig| panel.read_with(&rig.cx, |p, _| p.pipelines().first().map(|l| l.id));
    let before = pipeline_reads(&m, FIXTURE_PIPELINE);

    git(&rig.project(), &["checkout", "-q", "-b", "topic"]);
    let git_entity = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    rig.cx.update(|_, cx| git_entity.update(cx, |g, cx| g.refresh(cx)));
    rig.until("the other branch", |cx| {
        git_entity.read_with(cx, |g, _| g.branch_name() == Some("topic"))
            && panel.read_with(cx, |p, _| !p.is_loading())
            && m.server.requests_to("GET", &pipelines_path("?")).iter().any(|r| r.target.contains("ref=topic"))
    });
    rig.cx.run_until_parked();
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selected()), first(&rig));
    assert_ne!(first(&rig), Some(FIXTURE_PIPELINE));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(FIXTURE_PIPELINE, cx)));
    rig.until("the jobs", |cx| panel.read_with(cx, |p, _| !p.jobs().is_empty()));
    reload_pipelines(&mut rig, &panel);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selected()), Some(FIXTURE_PIPELINE), "the same list keeps it");
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.set_scope(Scope::All, window, cx)));
    rig.until("the other scope", |cx| panel.read_with(cx, |p, _| !p.is_loading()));
    rig.cx.run_until_parked();
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selected()), first(&rig));
    assert!(pipeline_reads(&m, FIXTURE_PIPELINE) > before);
}

#[gpui_kit::test]
fn references_in_messages_link_to_gitlab_and_show_their_title_on_hover(cx: &mut gpui_kit::TestAppContext) {
    use ide_gitlab::mock::FIXTURE_PROJECT_ID;
    let m = mock(|s| {
        let issue = r#"{"iid":12,"title":"Crash when the log is empty","state":"opened"}"#;
        s.on("GET", &format!("/api/v4/projects/{FIXTURE_PROJECT_ID}/issues/12"), 200, issue);
    });
    let mut rig = linked_rig(cx, &m);
    std::fs::write(rig.project().join("main.rs"), "fn main() { run() }\n").unwrap();
    git(&rig.project(), &["commit", "-qam", "Fix #12\n\nSee !8136 and other/lib#7"]);

    // The Git Log details.
    let git_entity = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    rig.cx.update(|_, cx| git_entity.update(cx, |g, cx| g.load_log(true, cx)));
    let log = show_log(&mut rig);
    rig.until("the new commit", |cx| git_entity.read_with(cx, |g, _| g.log.len() == 2));
    let id = git_entity.read_with(&rig.cx, |g, _| g.log[0].id.clone());
    rig.cx.update(|_, cx| git_entity.update(cx, |g, cx| g.show_commit(id, cx)));
    rig.until("the files", |cx| git_entity.read_with(cx, |g, _| !g.commit_files.is_empty()));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("git-details-message").is_some());
    drop(log);

    // The commit message being written.
    let commit = rig.ws.read_with(&rig.cx, |w, _| w.commit_panel());
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.open_tool(ide_gpui::workspace::ToolId::Commit, window, cx));
        let message = commit.read(cx).message().clone();
        message.update(cx, |i, cx| i.set_value("Closes #12", window, cx));
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let links = rig.cx.debug_bounds("git-commit-references-links").expect("the references under the message");
    rig.cx.simulate_mouse_move(
        gpui_kit::point(links.left() + gpui_kit::px(6.), links.center().y),
        None,
        gpui_kit::Modifiers::none(),
    );
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    rig.cx.run_until_parked();
    let gitlab = rig.ws.read_with(&rig.cx, |w, _| w.gitlab().clone());
    let titles = gitlab.read_with(&rig.cx, |g, _| g.titles.clone());
    let shown = gitlab.read_with(&rig.cx, |g, _| g.link.as_ref().unwrap().key());
    let key = (shown, ide_gitlab::mock::FIXTURE_PROJECT.to_owned(), ide_gitlab::RefKind::Issue, 12);
    rig.until("the title", |cx| titles.read_with(cx, |t, _| t.get(&key).is_some()));
    let title = titles.read_with(&rig.cx, |t, _| t.get(&key).cloned()).unwrap().unwrap();
    assert_eq!(title.title, "Crash when the log is empty");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("gitlab-ref-tooltip").is_some(), "the title shows on hover");

    // The same reference under an account on another instance (same host, another port) is read
    // from that instance, not taken from the first one's cache.
    let other = mock(|_| {});
    let accounts = dialog(&mut rig);
    add_token(&mut rig, &accounts, &other.server.url, "glpat-other");
    rig.until("the second account", |cx| gitlab.read_with(cx, |g, _| g.list.accounts.len() == 2));
    rig.cx.update(|_, cx| accounts.update(cx, |d, cx| d.close(cx)));
    let url = format!("{}/{}.git", other.server.url, ide_gitlab::mock::FIXTURE_PROJECT);
    git(&rig.project(), &["remote", "set-url", "origin", &url]);
    rig.cx.update(|_, cx| git_entity.update(cx, |g, cx| g.refresh(cx)));
    rig.until("the other instance", |cx| {
        gitlab.read_with(cx, |g, _| g.link.as_ref().is_some_and(|l| l.account.server == other.server.url))
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.simulate_mouse_move(gpui_kit::point(gpui_kit::px(1.), gpui_kit::px(1.)), None, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    let links = rig.cx.debug_bounds("git-commit-references-links").expect("the references under the message");
    rig.cx.simulate_mouse_move(
        gpui_kit::point(links.left() + gpui_kit::px(6.), links.center().y),
        None,
        gpui_kit::Modifiers::none(),
    );
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    rig.cx.run_until_parked();
    let issue = format!("/api/v4/projects/{}/issues/12", ide_gitlab::mock::FIXTURE_PROJECT_ID);
    rig.until("the other instance's title", |_| !other.server.requests_to("GET", &issue).is_empty());
}

#[gpui_kit::test]
fn a_snippet_is_made_of_the_selected_lines_and_its_url_is_copied(cx: &mut gpui_kit::TestAppContext) {
    use ide_gitlab::mock::FIXTURE_PROJECT_ID;
    let snippets = format!("/api/v4/projects/{FIXTURE_PROJECT_ID}/snippets");
    let url = "https://gitlab.example.com/gitlab-org/gitlab-runner/-/snippets/5";
    let m = mock(|s| {
        s.on("POST", &snippets, 201, &format!(r#"{{"id":5,"title":"setup","web_url":"{url}"}}"#));
    });
    let mut rig = linked_rig(cx, &m);
    let path = rig.project().join("lib.rs");
    std::fs::write(&path, "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    // From inside the first line to inside the second: both whole lines.
    rig.cx.update(|_, cx| {
        let state = view.read(cx).state.clone();
        state.update(cx, |s, cx| s.set_selected_range(3..14, cx));
    });

    let dialog = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.gitlab_snippet(window, cx)));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.show_gitlab_snippet(window, cx)));
    dialog.read_with(&rig.cx, |d, cx| {
        assert!(d.is_open());
        let source = d.source().unwrap();
        assert_eq!(source.content, "fn a() {}\nfn b() {}");
        assert_eq!(source.lines, Some((1, 2)));
        assert_eq!(d.title_input().read(cx).value().as_ref(), "lib.rs");
    });
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.title_input().clone().update(cx, |i, cx| i.set_value("setup", window, cx));
            d.set_visibility("internal", window, cx);
            d.create(cx);
        })
    });
    rig.until("the dialog closed", |cx| dialog.read_with(cx, |d, _| !d.is_open()));
    let sent = m.server.requests_to("POST", &snippets)[0].json();
    assert_eq!(sent["title"], "setup");
    assert_eq!(sent["visibility"], "internal");
    assert_eq!(sent["files"][0]["file_path"], "lib.rs");
    assert_eq!(sent["files"][0]["content"], "fn a() {}\nfn b() {}");
    let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some(url));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert!(overlay.read_with(&rig.cx, |o, _| o.notice().is_some_and(|(_, t)| t.contains(url))));
}
