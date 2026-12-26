//! The Pull Requests tool window against the fake `gh` of `common/fake_gh.py` and a real temporary repository whose
//! `fix` branch is pull request #7.

mod common;

use common::gh::{FakeGh, fake_gh};
use common::{Rig, rig_prepared};
use gpui_kit::component::diff::{DiffLinePosition, DiffSide};
use gpui_kit::component::input::InputState;
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_github::{GhAvailability, PrState, PrStateFilter};
use ide_gpui::difftab::DiffTab;
use ide_gpui::git::Git;
use ide_gpui::github::pulls::PullRequestsPanel;
use ide_gpui::workspace::ToolId;
use serde_json::json;
use std::path::Path;

fn git_cli(dir: &Path, args: &[&str]) -> String {
    let args: Vec<&str> =
        ["-c", "user.name=T", "-c", "user.email=t@example.com"].into_iter().chain(args.iter().copied()).collect();
    common::git_cli(dir, &args).trim().to_owned()
}

fn pull(number: u64, state: &str, head: &str, head_oid: &str, base_oid: &str) -> serde_json::Value {
    json!({
        "number": number, "title": format!("Change {number}"), "author": {"login": "bob"}, "state": state,
        "isDraft": false, "headRefName": head, "baseRefName": "main", "createdAt": "2024-01-01T00:00:00Z",
        "updatedAt": "2024-01-01T00:00:00Z", "labels": [{"name": "bug", "color": "ff0000"}], "reviewDecision": "REVIEW_REQUIRED",
        "url": format!("https://github.com/me/app/pull/{number}"), "additions": 2, "deletions": 1,
        "body": "Upper-cases the second line.", "headRefOid": head_oid, "baseRefOid": base_oid,
        "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "isCrossRepository": false,
        "statusCheckRollup": [{"__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS",
                               "workflowName": "CI", "detailsUrl": ""}],
        "reviewRequests": [{"login": "carol"}], "reviews": [], "assignees": [],
        "commits": [{"oid": head_oid, "messageHeadline": "Upper-case two", "messageBody": "", "committedDate": "2024-01-01T00:00:00Z",
                     "authors": [{"login": "bob", "name": "Bob"}]}],
        "files": [{"path": "a.txt", "additions": 1, "deletions": 1, "changeType": "MODIFIED"},
                  {"path": "b.txt", "additions": 1, "deletions": 0, "changeType": "ADDED"}],
        "comments": [],
    })
}

/// main has a.txt; `fix` changes its second line and adds b.txt; #7 is `fix`, #8 a closed one.
fn open(cx: &mut TestAppContext, origin: bool) -> (Rig, FakeGh, Entity<Git>, Entity<PullRequestsPanel>) {
    let mut shas = (String::new(), String::new());
    let mut rig = rig_prepared(cx, &[("a.txt", b"one\ntwo\nthree\n")], false, |dir| {
        git_cli(dir, &["init", "-q", "-b", "main"]);
        git_cli(dir, &["add", "."]);
        git_cli(dir, &["commit", "-qm", "init"]);
        git_cli(dir, &["checkout", "-q", "-b", "fix"]);
        std::fs::write(dir.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        std::fs::write(dir.join("b.txt"), "new\n").unwrap();
        git_cli(dir, &["add", "."]);
        git_cli(dir, &["commit", "-qm", "Upper-case two"]);
        git_cli(dir, &["checkout", "-q", "main"]);
        shas = (git_cli(dir, &["rev-parse", "fix"]), git_cli(dir, &["rev-parse", "main"]));
        if origin {
            git_cli(dir, &["remote", "add", "origin", "https://github.com/me/app.git"]);
        }
    });
    let state = json!({
        "accounts": [{"login": "alice", "active": true}],
        "access": {"alice": ["me/app"]},
        "pulls": [pull(7, "OPEN", "fix", &shas.0, &shas.1), pull(8, "CLOSED", "old", &shas.1, &shas.1)],
        "review_comments": {"7": [{"id": 1, "in_reply_to_id": null, "path": "a.txt", "line": 2, "original_line": 2,
                                  "side": "RIGHT", "body": "Why upper case?", "user": {"login": "bob"},
                                  "created_at": "2024-01-01T00:00:00Z", "html_url": "", "diff_hunk": ""}]},
    });
    let gh = fake_gh(rig.dir.path(), state);
    rig.trust();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    let probe = git.clone();
    rig.until("the branch", |cx| {
        probe.update(cx, |g, cx| {
            if g.busy.is_none() {
                g.refresh(cx)
            }
        });
        probe.read_with(cx, |g, _| g.branch_name() == Some("main"))
    });
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(ToolId::PullRequests, window, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.pull_requests());
    let probe = panel.clone();
    rig.until("the check", |cx| probe.read_with(cx, |p, _| p.availability().is_some() && !p.is_loading()));
    rig.cx.run_until_parked();
    (rig, gh, git, panel)
}

fn idle(
    rig: &mut Rig,
    panel: &Entity<PullRequestsPanel>,
    what: &str,
    mut done: impl FnMut(&PullRequestsPanel) -> bool,
) {
    let panel = panel.clone();
    rig.until(what, |cx| panel.read_with(cx, |p, _| !p.is_loading() && done(p)));
    rig.cx.run_until_parked();
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
}

fn type_into(rig: &mut Rig, input: &Entity<InputState>, text: &str) {
    rig.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx)));
}

fn open_seven(rig: &mut Rig, panel: &Entity<PullRequestsPanel>) {
    idle(rig, panel, "the list", |p| !p.list().is_empty());
    click(rig, "gh-pr-row-7");
    idle(rig, panel, "#7", |p| p.details().is_some_and(|d| d.summary.number == 7));
}

#[gpui_kit::test]
fn a_pull_request_opens_with_its_changed_files_and_a_diff_with_comment_threads(cx: &mut TestAppContext) {
    let (mut rig, gh, _git, panel) = open(cx, true);
    idle(&mut rig, &panel, "the list", |p| !p.list().is_empty());
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.repo().map(|r| r.name_with_owner.as_str()), Some("me/app"));
        assert_eq!(p.list().iter().map(|pr| pr.number).collect::<Vec<_>>(), [7], "open ones by default");
    });
    assert!(rig.cx.debug_bounds("gh-pr-row-7").is_some());
    click(&mut rig, "gh-prs-state-all");
    idle(&mut rig, &panel, "every state", |p| p.list().len() == 2);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.state_filter()), PrStateFilter::All);
    let search = panel.read_with(&rig.cx, |p, _| p.search_input().clone());
    type_into(&mut rig, &search, "Change 8");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
    idle(&mut rig, &panel, "the search", |p| p.list().iter().map(|pr| pr.number).eq([8]));
    assert!(gh.read()["calls"].to_string().contains("Change 8"), "the search goes to gh");
    type_into(&mut rig, &search, "");
    click(&mut rig, "gh-prs-state-open");

    open_seven(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| {
        let d = p.details().unwrap();
        assert_eq!(d.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a.txt", "b.txt"]);
        assert_eq!(d.checks.len(), 1);
        assert_eq!(
            d.reviewers.iter().map(|r| (r.login.as_str(), r.state.as_str())).collect::<Vec<_>>(),
            [("carol", "REQUESTED")]
        );
        assert_eq!(p.threads().len(), 1);
    });
    for shown in ["gh-pr-details", "gh-pr-reviewer-carol", "gh-pr-file-a.txt", "gh-pr-file-b.txt"] {
        assert!(rig.cx.debug_bounds(shown).is_some(), "{shown}");
    }

    click(&mut rig, "gh-pr-file-a.txt");
    let ws = rig.ws.clone();
    rig.until("the review diff", |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().is_some_and(|t| t.0.read(cx).review().is_some()))
    });
    let tab: Entity<DiffTab> = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().unwrap().0);
    rig.until("the diff", |cx| tab.read_with(cx, |t, cx| !t.state().read(cx).files().is_empty()));
    rig.cx.run_until_parked();
    rig.cx.run_until_parked();
    assert!(tab.read_with(&rig.cx, |t, _| t.heading()).contains("a.txt"));
    assert!(rig.cx.debug_bounds("review-thread-1").is_some(), "the thread shows beneath its line");

    // A reply joins the thread.
    rig.cx.run_until_parked();
    let reply = tab.read_with(&rig.cx, |t, _| t.review_input(Some(1))).expect("the reply field");
    type_into(&mut rig, &reply, "To match the spec.");
    rig.cx.update(|window, cx| tab.update(cx, |t, cx| t.post_review(Some(1), window, cx)));
    rig.until("the reply", |cx| tab.read_with(cx, |t, _| t.review().unwrap().threads()[0].comments.len() == 2));
    let sent = gh.read()["review_comments"]["7"][1].clone();
    assert_eq!((sent["in_reply_to_id"].as_u64(), sent["body"].as_str()), (Some(1), Some("To match the spec.")));

    // A new comment on the first line.
    rig.cx.update(|_, cx| {
        tab.update(cx, |t, cx| t.start_comment(DiffLinePosition::new("a.txt", DiffSide::Modified, 1), cx))
    });
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("review-draft").is_some(), "the new comment's field");
    let draft = tab.read_with(&rig.cx, |t, _| t.review_input(None)).expect("the new comment field");
    type_into(&mut rig, &draft, "Keep this one.");
    rig.cx.update(|window, cx| draft.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" });
    rig.until("the new thread", |cx| tab.read_with(cx, |t, _| t.review().unwrap().threads().len() == 2));
    let sent = gh.read()["review_comments"]["7"][2].clone();
    let head = panel.read_with(&rig.cx, |p, _| p.details().unwrap().head_oid.clone());
    assert_eq!(
        (sent["path"].as_str(), sent["line"].as_u64(), sent["side"].as_str(), sent["commit_id"].as_str()),
        (Some("a.txt"), Some(1), Some("RIGHT"), Some(head.as_str()))
    );
    assert!(tab.read_with(&rig.cx, |t, _| t.review().unwrap().draft().is_none()), "the draft closes once posted");
}

#[gpui_kit::test]
fn an_approving_review_shows_as_approved(cx: &mut TestAppContext) {
    let (mut rig, gh, _git, panel) = open(cx, true);
    open_seven(&mut rig, &panel);
    let body = panel.read_with(&rig.cx, |p, _| p.review_input().clone());
    type_into(&mut rig, &body, "Looks good");
    click(&mut rig, "gh-pr-approve");
    idle(&mut rig, &panel, "the approval", |p| {
        p.details().is_some_and(|d| d.summary.review_decision.as_deref() == Some("APPROVED"))
    });
    panel.read_with(&rig.cx, |p, cx| {
        let d = p.details().unwrap();
        assert!(d.reviewers.iter().any(|r| r.login == "alice" && r.state == "APPROVED"), "{:?}", d.reviewers);
        assert_eq!(p.notice(), Some("Review submitted"));
        assert_eq!(p.review_input().read(cx).value().as_ref(), "", "the field empties");
    });
    let review = &gh.read()["pulls"][0]["reviews"][0];
    assert_eq!((review["state"].as_str(), review["body"].as_str()), (Some("APPROVED"), Some("Looks good")));
    assert!(rig.cx.debug_bounds("gh-pr-reviewer-alice").is_some());
}

#[gpui_kit::test]
fn merge_from_the_window_completes(cx: &mut TestAppContext) {
    let (mut rig, gh, _git, panel) = open(cx, true);
    open_seven(&mut rig, &panel);
    assert!(rig.cx.debug_bounds("gh-pr-merge-rebase").is_none(), "the repository does not allow rebase merges");
    click(&mut rig, "gh-pr-merge-squash");
    idle(&mut rig, &panel, "the merge", |p| p.details().is_some_and(|d| d.summary.state == PrState::Merged));
    assert_eq!(gh.read()["merges"], json!([{"number": 7, "method": "squash"}]));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.notice().map(str::to_owned)), Some("#7 merged".to_owned()));
    assert!(rig.cx.debug_bounds("gh-pr-merge-squash").is_none(), "no merge for a merged pull request");
    idle(&mut rig, &panel, "the list", |p| p.list().is_empty());
}

#[gpui_kit::test]
fn checkout_switches_to_the_pull_request_branch(cx: &mut TestAppContext) {
    let (mut rig, _gh, git, panel) = open(cx, true);
    open_seven(&mut rig, &panel);
    click(&mut rig, "gh-pr-checkout");
    idle(&mut rig, &panel, "the checkout", |p| p.notice().is_some());
    assert_eq!(git_cli(&rig.project(), &["rev-parse", "--abbrev-ref", "HEAD"]), "fix");
    rig.until("the branch", |cx| git.read_with(cx, |g, _| g.branch_name() == Some("fix")));
}

#[gpui_kit::test]
fn a_new_pull_request_is_created_from_the_current_branch(cx: &mut TestAppContext) {
    let (mut rig, gh, git, panel) = open(cx, true);
    idle(&mut rig, &panel, "the list", |p| !p.list().is_empty());
    git_cli(&rig.project(), &["checkout", "-q", "-b", "feature"]);
    rig.until("the branch", |cx| {
        git.update(cx, |g, cx| {
            if g.busy.is_none() {
                g.refresh(cx)
            }
        });
        git.read_with(cx, |g, _| g.branch_name() == Some("feature"))
    });
    click(&mut rig, "gh-prs-new");
    assert!(rig.cx.debug_bounds("gh-pr-create").is_some());
    let [title, body, base] = panel.read_with(&rig.cx, |p, _| p.create_inputs()).expect("the form");
    rig.cx.read(|cx| {
        assert_eq!(title.read(cx).value().as_ref(), "feature", "the branch name to start with");
        assert_eq!(base.read(cx).value().as_ref(), "main", "the default branch");
    });
    type_into(&mut rig, &title, "Add a feature");
    type_into(&mut rig, &body, "Details");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_create_options(true, false, cx)));
    click(&mut rig, "gh-pr-create-ok");
    idle(&mut rig, &panel, "the new pull request", |p| p.details().is_some_and(|d| d.summary.number == 9));
    let created = &gh.read()["pulls"][2];
    assert_eq!(
        (
            created["title"].as_str(),
            created["headRefName"].as_str(),
            created["baseRefName"].as_str(),
            created["isDraft"].as_bool()
        ),
        (Some("Add a feature"), Some("feature"), Some("main"), Some(true))
    );
    assert!(!panel.read_with(&rig.cx, |p, _| p.is_creating()));
}

#[gpui_kit::test]
fn a_project_without_a_github_remote_says_so(cx: &mut TestAppContext) {
    let (mut rig, gh, _git, panel) = open(cx, false);
    assert!(matches!(
        panel.read_with(&rig.cx, |p, _| p.availability().cloned()),
        Some(GhAvailability::NotGitHub { .. })
    ));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("gh-prs-unavailable").is_some());
    assert!(!gh.read()["calls"].to_string().contains("\"list\""), "no list without a repository");
}

#[gpui_kit::test]
fn a_failed_comments_request_is_reported_with_a_retry(cx: &mut TestAppContext) {
    let (mut rig, gh, _git, panel) = open(cx, true);
    gh.edit(|s| s["fail_comments"] = json!(true));
    open_seven(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| assert!(p.comments_error().is_some_and(|e| e.contains("timeout"))));
    assert!(rig.cx.debug_bounds("gh-pr-comments-retry").is_some());

    gh.edit(|s| s["fail_comments"] = json!(false));
    click(&mut rig, "gh-pr-comments-retry");
    idle(&mut rig, &panel, "the retry", |p| p.comments_error().is_none() && p.threads().len() == 1);
}

#[gpui_kit::test]
fn a_diff_tab_keeps_the_threads_of_its_own_pull_request(cx: &mut TestAppContext) {
    let (mut rig, gh, _git, panel) = open(cx, true);
    gh.edit(|s| {
        let other = json!({"id": 50, "in_reply_to_id": null, "path": "a.txt", "line": 2, "original_line": 2,
            "side": "RIGHT", "body": "Other PR", "user": {"login": "bob"}, "created_at": "2024-01-01T00:00:00Z",
            "html_url": "", "diff_hunk": ""});
        s["review_comments"]["8"] = json!([other]);
    });
    open_seven(&mut rig, &panel);
    click(&mut rig, "gh-pr-file-a.txt");
    let ws = rig.ws.clone();
    rig.until("the review diff", |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().is_some_and(|t| t.0.read(cx).review().is_some()))
    });
    let tab: Entity<DiffTab> = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().unwrap().0);

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.open(8, cx)));
    idle(&mut rig, &panel, "#8", |p| p.details().is_some_and(|d| d.summary.number == 8) && p.threads().len() == 1);
    let bodies = tab.read_with(&rig.cx, |t, _| {
        t.review().unwrap().threads().iter().map(|th| th.comments[0].body.clone()).collect::<Vec<_>>()
    });
    assert_eq!(bodies, ["Why upper case?"]);
}

#[gpui_kit::test]
fn opening_another_project_resets_the_pull_request_panel(cx: &mut TestAppContext) {
    let (mut rig, _gh, _git, panel) = open(cx, true);
    open_seven(&mut rig, &panel);
    let other = rig.dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.load_project(other.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the other project", |cx| {
        ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("other")))
    });
    rig.cx.run_until_parked();
    panel.read_with(&rig.cx, |p, _| {
        assert!(p.selected().is_none() && p.details().is_none() && p.list().is_empty());
        assert!(p.repo().is_none(), "the repository of the old project is forgotten");
    });
}

#[gpui_kit::test]
fn merge_goes_to_the_repository_the_pull_request_was_read_from(cx: &mut TestAppContext) {
    let (mut rig, gh, _git, panel) = open(cx, true);
    open_seven(&mut rig, &panel);
    gh.edit(|s| s["repo"] = json!("other/app"));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.check(cx)));
    idle(&mut rig, &panel, "the check", |p| p.repo().is_some_and(|r| r.name_with_owner == "other/app"));
    click(&mut rig, "gh-pr-merge-squash");
    idle(&mut rig, &panel, "the merge", |p| p.details().is_some_and(|d| d.summary.state == PrState::Merged));
    assert_eq!(gh.read()["merges"], json!([{"number": 7, "method": "squash"}]));
}

#[gpui_kit::test]
fn a_review_draft_stays_with_its_own_pull_request(cx: &mut TestAppContext) {
    let (mut rig, _gh, _git, panel) = open(cx, true);
    open_seven(&mut rig, &panel);
    let body = panel.read_with(&rig.cx, |p, _| p.review_input().clone());
    type_into(&mut rig, &body, "Draft for seven");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.back(cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.open(8, cx)));
    idle(&mut rig, &panel, "#8", |p| p.details().is_some_and(|d| d.summary.number == 8));
    assert_eq!(body.read_with(&rig.cx, |b, _| b.value().to_string()), "", "#8 starts without #7's text");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.open(7, cx)));
    idle(&mut rig, &panel, "#7 again", |p| p.details().is_some_and(|d| d.summary.number == 7));
    assert_eq!(body.read_with(&rig.cx, |b, _| b.value().to_string()), "Draft for seven");
}

#[gpui_kit::test]
fn merge_is_refused_when_the_head_moved_since_it_was_shown(cx: &mut TestAppContext) {
    let (mut rig, gh, _git, panel) = open(cx, true);
    open_seven(&mut rig, &panel);
    gh.edit(|s| s["pulls"][0]["headRefOid"] = json!("ffffffffffffffffffffffffffffffffffffffff"));
    click(&mut rig, "gh-pr-merge-squash");
    idle(&mut rig, &panel, "the new head", |p| {
        p.details().is_some_and(|d| d.head_oid == "ffffffffffffffffffffffffffffffffffffffff")
    });
    assert!(gh.read()["merges"].is_null(), "nothing merged");
    let notice = panel.read_with(&rig.cx, |p, _| p.notice().map(str::to_owned)).unwrap_or_default();
    assert!(notice.contains("new commits"), "{notice}");
}
