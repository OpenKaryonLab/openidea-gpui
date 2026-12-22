//! The GitHub Actions tool window against the fake `gh` of `common/fake_gh.py` and a real temporary repository.

mod common;

use common::gh::{FakeGh, fake_gh};
use common::{Rig, rig_prepared};
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::git::Git;
use ide_gpui::github::actions::{ActionsPanel, Outcome, Rerun, Selected};
use ide_gpui::workspace::ToolId;
use serde_json::json;
use std::path::Path;

fn git_cli(dir: &Path, args: &[&str]) {
    let args: Vec<&str> =
        ["-c", "user.name=T", "-c", "user.email=t@example.com"].into_iter().chain(args.iter().copied()).collect();
    common::git_cli(dir, &args);
}

fn run(id: u64, number: u64, branch: &str, status: &str, conclusion: Option<&str>) -> serde_json::Value {
    json!({
        "id": id, "name": "CI", "display_title": format!("Change {number}"), "run_number": number,
        "event": "push", "status": status, "conclusion": conclusion, "head_branch": branch,
        "head_sha": "0123456789abcdef", "html_url": format!("https://github.com/me/app/actions/runs/{id}"),
        "created_at": "2024-01-01T00:00:00Z", "pull_requests": [],
    })
}

fn job(id: u64, run: u64, name: &str, status: &str, conclusion: Option<&str>) -> serde_json::Value {
    json!({
        "id": id, "run_id": run, "name": name, "status": status, "conclusion": conclusion,
        "started_at": "2024-01-01T00:00:00Z",
        "completed_at": if status == "completed" { json!("2024-01-01T00:05:03Z") } else { json!(null) },
        "html_url": format!("https://github.com/me/app/actions/runs/{run}/job/{id}"),
    })
}

/// Run 1 on main failed (job 11 failed, job 12 passed); run 2 is another branch's.
fn state() -> serde_json::Value {
    json!({
        "accounts": [{"login": "alice", "active": true}],
        "access": {"alice": ["me/app"]},
        "actions": {
            "runs": [run(1, 5, "main", "completed", Some("failure")), run(2, 6, "other", "completed", Some("success"))],
            "jobs": {
                "1": [job(11, 1, "test", "completed", Some("failure")), job(12, 1, "lint", "completed", Some("success"))],
                "2": [job(21, 2, "test", "completed", Some("success"))],
            },
            "logs": {
                "11": "\u{feff}2024-01-01T00:00:01.0000000Z ##[group]Run cargo test\n\
                       2024-01-01T00:00:02.0000000Z running 3 tests\n\
                       2024-01-01T00:00:03.0000000Z ##[endgroup]\n\
                       2024-01-01T00:00:04.0000000Z ##[error]Process completed with exit code 101.\n",
            },
        },
    })
}

/// A trusted project on `main` whose `origin` is `github.com/me/app`, the fake `gh` with `state`, and the Actions
/// window open once the remote and the branch are known.
fn open(
    cx: &mut TestAppContext,
    origin: bool,
    state: serde_json::Value,
) -> (Rig, FakeGh, Entity<Git>, Entity<ActionsPanel>) {
    let mut rig = rig_prepared(cx, &[("a.txt", b"a\n")], false, |dir| {
        git_cli(dir, &["init", "-q", "-b", "main"]);
        git_cli(dir, &["add", "."]);
        git_cli(dir, &["commit", "-qm", "init"]);
        git_cli(dir, &["branch", "other"]);
        if origin {
            git_cli(dir, &["remote", "add", "origin", "https://github.com/me/app.git"]);
        }
    });
    let gh = fake_gh(rig.dir.path(), state);
    rig.trust();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    let probe = git.clone();
    rig.until("the branch and the remotes", |cx| {
        probe.update(cx, |g, cx| {
            if g.busy.is_none() {
                g.refresh(cx)
            }
        });
        probe.read_with(cx, |g, _| g.branch_name() == Some("main") && g.remotes.len() == usize::from(origin))
    });
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(ToolId::Actions, window, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.actions());
    (rig, gh, git, panel)
}

fn loaded(rig: &mut Rig, panel: &Entity<ActionsPanel>, what: &str, mut done: impl FnMut(&ActionsPanel) -> bool) {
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

fn log_texts(panel: &Entity<ActionsPanel>, rig: &Rig) -> Vec<(bool, String)> {
    panel.read_with(&rig.cx, |p, _| {
        p.log().map(|l| l.lines.iter().map(|l| (l.error, l.text.clone())).collect()).unwrap_or_default()
    })
}

#[gpui_kit::test]
fn the_window_lists_the_runs_of_the_current_branch_and_opens_a_job_log(cx: &mut TestAppContext) {
    let (mut rig, gh, git, panel) = open(cx, true, state());
    loaded(&mut rig, &panel, "the runs", |p| !p.runs().is_empty());
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.repo(), Some(&("me".to_owned(), "app".to_owned())));
        assert_eq!(p.runs().iter().map(|r| r.id).collect::<Vec<_>>(), [1], "only main's runs");
        assert_eq!(p.runs()[0].outcome(), Outcome::Failed);
    });
    assert!(!gh.callers("actions/runs?per_page=30&branch=main").is_empty(), "asked for main's runs");
    assert!(rig.cx.debug_bounds("gh-actions-run-1").is_some(), "the run's row");

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(1, cx)));
    loaded(&mut rig, &panel, "the jobs", |p| p.jobs(1).is_some());
    assert!(rig.cx.debug_bounds("gh-actions-job-12").is_some(), "the jobs show under the run");
    click(&mut rig, "gh-actions-job-11");
    loaded(&mut rig, &panel, "the log", |p| p.log().is_some_and(|l| !l.lines.is_empty()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selected()), Some(Selected::Job(11)));
    assert_eq!(
        log_texts(&panel, &rig),
        [
            (false, "\u{25be} Run cargo test".to_owned()),
            (false, "running 3 tests".to_owned()),
            (true, "Process completed with exit code 101.".to_owned()),
        ],
        "no timestamps, no group markers; the error line is an error"
    );
    assert!(rig.cx.debug_bounds("gh-actions-log-line-2").is_some(), "the log shows");

    // Every branch, then back to the current one, which follows a checkout.
    click(&mut rig, "gh-actions-branch");
    loaded(&mut rig, &panel, "every branch's runs", |p| p.runs().len() == 2);
    assert!(!panel.read_with(&rig.cx, |p, _| p.branch_only()));
    click(&mut rig, "gh-actions-branch");
    loaded(&mut rig, &panel, "main's runs", |p| p.runs().len() == 1);
    git_cli(&rig.project(), &["checkout", "-q", "other"]);
    let probe = git.clone();
    rig.until("the checkout", |cx| {
        probe.update(cx, |g, cx| {
            if g.busy.is_none() {
                g.refresh(cx)
            }
        });
        probe.read_with(cx, |g, _| g.branch_name() == Some("other"))
    });
    loaded(&mut rig, &panel, "the other branch's runs", |p| p.runs().iter().map(|r| r.id).eq([2]));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.branch().map(str::to_owned)), Some("other".to_owned()));
}

#[gpui_kit::test]
fn rerun_failed_jobs_queues_the_run_again_and_polls_it(cx: &mut TestAppContext) {
    let (mut rig, gh, _git, panel) = open(cx, true, state());
    loaded(&mut rig, &panel, "the runs", |p| !p.runs().is_empty());
    click(&mut rig, "gh-actions-run-1");
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.selected(), Some(Selected::Run(1)));
        assert!(p.can_rerun(Rerun::FailedJobs) && p.can_rerun(Rerun::AllJobs));
        assert!(!p.can_rerun(Rerun::Job), "no job selected");
        assert!(!p.is_polling(), "nothing runs");
    });
    click(&mut rig, "gh-actions-rerun-failed");
    loaded(&mut rig, &panel, "the queued run", |p| p.runs().first().is_some_and(|r| r.outcome() == Outcome::Pending));
    assert_eq!(gh.read()["actions"]["reruns"], json!(["runs/1/rerun-failed-jobs"]));
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.notice(), Some("Re-run of #5 requested"));
        assert!(!p.can_rerun(Rerun::FailedJobs), "not while it runs");
        assert!(p.is_polling(), "an active run is read again");
    });
    let jobs = &gh.read()["actions"]["jobs"]["1"];
    assert_eq!((jobs[0]["status"].as_str(), jobs[1]["status"].as_str()), (Some("queued"), Some("completed")));

    // Re-run one job of a finished run.
    gh.edit(|s| s["actions"]["runs"][0] = run(1, 5, "main", "completed", Some("failure")));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
    loaded(&mut rig, &panel, "the finished run", |p| p.runs().first().is_some_and(|r| !r.is_active()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(1, cx)));
    loaded(&mut rig, &panel, "the jobs", |p| p.jobs(1).is_some());
    click(&mut rig, "gh-actions-job-12");
    assert!(panel.read_with(&rig.cx, |p, _| p.can_rerun(Rerun::Job)));
    click(&mut rig, "gh-actions-rerun-job");
    rig.until("the job re-run", |_| gh.read()["actions"]["reruns"].as_array().is_some_and(|r| r.len() == 2));
    assert_eq!(gh.read()["actions"]["reruns"][1], json!("jobs/12/rerun"));
}

#[gpui_kit::test]
fn the_log_of_a_running_job_follows_it(cx: &mut TestAppContext) {
    let mut s = state();
    s["actions"]["runs"] = json!([run(1, 5, "main", "in_progress", None)]);
    s["actions"]["jobs"] = json!({"1": [job(11, 1, "test", "in_progress", None)]});
    s["actions"]["logs"] = json!({"11": "2024-01-01T00:00:01.0000000Z step 1\n"});
    let (mut rig, gh, _git, panel) = open(cx, true, s);
    loaded(&mut rig, &panel, "the runs", |p| !p.runs().is_empty());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(1, cx)));
    loaded(&mut rig, &panel, "the jobs", |p| p.jobs(1).is_some());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Selected::Job(11), cx)));
    loaded(&mut rig, &panel, "the log so far", |p| p.log().is_some_and(|l| l.lines.len() == 1));
    assert!(panel.read_with(&rig.cx, |p, _| p.is_polling()), "a running job is polled");

    gh.edit(|s| {
        s["actions"]["logs"]["11"] = json!("2024-01-01T00:00:01.0000000Z step 1\n2024-01-01T00:00:02.0000000Z step 2\n")
    });
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
    loaded(&mut rig, &panel, "the new log lines", |p| p.log().is_some_and(|l| l.lines.len() == 2));

    gh.edit(|s| {
        s["actions"]["runs"] = json!([run(1, 5, "main", "completed", Some("success"))]);
        s["actions"]["jobs"]["1"] = json!([job(11, 1, "test", "completed", Some("success"))]);
        s["actions"]["logs"]["11"] = json!("step 1\nstep 2\ndone\n");
    });
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
    loaded(&mut rig, &panel, "the finished log", |p| p.log().is_some_and(|l| l.lines.len() == 3));
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.jobs(1).unwrap()[0].outcome(), Outcome::Success);
        assert!(!p.is_polling(), "nothing runs any more");
    });
    let reads = gh.callers("actions/jobs/11/logs").len();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
    loaded(&mut rig, &panel, "a refresh", |_| true);
    assert_eq!(gh.callers("actions/jobs/11/logs").len(), reads, "a finished job's log is not read again");
}

#[gpui_kit::test]
fn a_job_without_a_log_yet_says_when_it_comes(cx: &mut TestAppContext) {
    let mut s = state();
    s["actions"]["runs"] = json!([run(1, 5, "main", "queued", None)]);
    s["actions"]["jobs"] = json!({"1": [job(11, 1, "test", "queued", None)]});
    s["actions"]["logs"] = json!({});
    let (mut rig, _gh, _git, panel) = open(cx, true, s);
    loaded(&mut rig, &panel, "the runs", |p| !p.runs().is_empty());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(1, cx)));
    loaded(&mut rig, &panel, "the jobs", |p| p.jobs(1).is_some());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Selected::Job(11), cx)));
    loaded(&mut rig, &panel, "the message", |p| p.log().is_some_and(|l| l.message.is_some()));
    assert_eq!(
        panel.read_with(&rig.cx, |p, _| p.log().unwrap().message.clone()).as_deref(),
        Some("The log is available once the job finishes.")
    );
}

#[gpui_kit::test]
fn a_project_without_a_github_remote_says_so(cx: &mut TestAppContext) {
    let (mut rig, gh, _git, panel) = open(cx, false, state());
    rig.cx.run_until_parked();
    assert!(panel.read_with(&rig.cx, |p, _| p.repo().is_none()));
    assert!(rig.cx.debug_bounds("gh-actions-not-connected").is_some());
    assert!(gh.callers("actions").is_empty(), "no GitHub call");
}

#[gpui_kit::test]
fn a_failed_log_read_of_a_finished_job_is_retried_on_refresh(cx: &mut TestAppContext) {
    let mut s = state();
    s["actions"]["logs"] = json!({});
    let (mut rig, gh, _git, panel) = open(cx, true, s);
    loaded(&mut rig, &panel, "the runs", |p| !p.runs().is_empty());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(1, cx)));
    loaded(&mut rig, &panel, "the jobs", |p| p.jobs(1).is_some());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Selected::Job(11), cx)));
    loaded(&mut rig, &panel, "the error", |p| p.log().is_some_and(|l| l.message.is_some()));

    gh.edit(|s| s["actions"]["logs"] = json!({"11": "2024-01-01T00:00:01.0000000Z back\n"}));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
    loaded(&mut rig, &panel, "the log after the retry", |p| {
        p.log().is_some_and(|l| l.message.is_none() && l.lines.len() == 1)
    });
}
