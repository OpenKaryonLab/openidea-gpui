//! The Pull Requests tool window (`features/github/toolwindow`): the pull requests of the project's GitHub repository
//! with state and search filters, a pull request's details (description, checks, reviewers, commits, changed files,
//! conversation), its review diff with the comment threads in the diff tab, a submitted review, checkout, merge, and
//! a new pull request from the current branch. Everything goes through `gh` as the project's account.

use crate::backend::Backend;
use crate::difftab::{ChainFile, DiffTab, Poster, ReviewPost, ReviewThread, threads_of};
use crate::git::Git;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::diff::DiffSide;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeError, IdeResult, RequestId};
use ide_github::{
    CheckStatus, CreatePullRequest, GhApiRequest, GhAvailability, GhRepo, PrListQuery, PrReviewComment, PrState,
    PrStateFilter, PullRequestDetails, PullRequestSummary, ReviewEvent,
};
use ide_host::ops::{self, Channel};
use std::collections::HashMap;
use std::rc::Rc;

/// How a pull request is merged (`merge_method` of the REST merge endpoint).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    pub const ALL: [MergeMethod; 3] = [MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase];

    fn api(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Squash => "squash",
            Self::Rebase => "rebase",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Merge => "Merge",
            Self::Squash => "Squash and Merge",
            Self::Rebase => "Rebase and Merge",
        }
    }

    fn allowed(self, repo: &GhRepo) -> bool {
        match self {
            Self::Merge => repo.merge_commit_allowed,
            Self::Squash => repo.squash_merge_allowed,
            Self::Rebase => repo.rebase_merge_allowed,
        }
    }
}

const STATES: [(PrStateFilter, &str); 4] = [
    (PrStateFilter::Open, "Open"),
    (PrStateFilter::Closed, "Closed"),
    (PrStateFilter::Merged, "Merged"),
    (PrStateFilter::All, "All"),
];

/// The badges of a row: draft, the review decision and the labels.
pub fn badges(pr: &PullRequestSummary) -> Vec<String> {
    let mut out = Vec::new();
    if pr.is_draft {
        out.push("Draft".to_owned());
    }
    match pr.state {
        PrState::Merged => out.push("Merged".to_owned()),
        PrState::Closed => out.push("Closed".to_owned()),
        PrState::Open => {}
    }
    match pr.review_decision.as_deref() {
        Some("APPROVED") => out.push("Approved".to_owned()),
        Some("CHANGES_REQUESTED") => out.push("Changes requested".to_owned()),
        Some("REVIEW_REQUIRED") => out.push("Review required".to_owned()),
        _ => {}
    }
    out.extend(pr.labels.iter().map(|l| l.name.clone()));
    out
}

fn check_icon(status: CheckStatus) -> &'static str {
    match status {
        CheckStatus::Success => "success",
        CheckStatus::Failure => "ci-failed",
        CheckStatus::Pending => "ci-pending",
        CheckStatus::Cancelled | CheckStatus::Skipped | CheckStatus::Neutral => "ci-skipped",
    }
}

fn reviewer_state(state: &str) -> &'static str {
    match state {
        "APPROVED" => "approved",
        "CHANGES_REQUESTED" => "requested changes",
        "COMMENTED" => "commented",
        "DISMISSED" => "dismissed",
        _ => "review requested",
    }
}

struct CreateForm {
    title: Entity<InputState>,
    body: Entity<InputState>,
    base: Entity<InputState>,
    draft: bool,
    push: bool,
}

pub struct PullRequestsPanel {
    git: Entity<Git>,
    backend: Backend,
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    availability: Option<GhAvailability>,
    checking: bool,
    state_filter: PrStateFilter,
    search: Entity<InputState>,
    list: Vec<PullRequestSummary>,
    loading: bool,
    error: Option<String>,
    selected: Option<u32>,
    details: Option<PullRequestDetails>,
    comments: Vec<PrReviewComment>,
    details_loading: bool,
    review_body: Entity<InputState>,
    /// Unsent review texts by repository and pull request, and the pull request the field holds the text of.
    review_drafts: HashMap<(String, u32), String>,
    review_for: Option<(String, u32)>,
    busy: Option<&'static str>,
    notice: Option<String>,
    /// The review diffs opened from here, which get the threads again after a comment.
    diffs: Vec<(String, u32, WeakEntity<DiffTab>)>,
    comments_error: Option<String>,
    creating: Option<CreateForm>,
    seq: u64,
    check_seq: u64,
    /// The repository the shown pull request was read from.
    shown_repo: Option<String>,
    started: bool,
    _subscriptions: Vec<Subscription>,
}

impl PullRequestsPanel {
    pub fn new(
        git: Entity<Git>,
        backend: Backend,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search pull requests"));
        let review_body = cx.new(|cx| InputState::new(window, cx).placeholder("Review comment"));
        let subscriptions = vec![cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.refresh(cx);
            }
        })];
        Self {
            git,
            backend,
            workspace,
            focus: cx.focus_handle(),
            availability: None,
            checking: false,
            state_filter: PrStateFilter::Open,
            search,
            list: Vec::new(),
            loading: false,
            error: None,
            selected: None,
            details: None,
            comments: Vec::new(),
            details_loading: false,
            review_body,
            review_drafts: HashMap::new(),
            review_for: None,
            busy: None,
            notice: None,
            diffs: Vec::new(),
            comments_error: None,
            creating: None,
            seq: 0,
            check_seq: 0,
            shown_repo: None,
            started: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn repo(&self) -> Option<&GhRepo> {
        match &self.availability {
            Some(GhAvailability::Ready { repo, .. }) => Some(repo),
            _ => None,
        }
    }

    pub fn availability(&self) -> Option<&GhAvailability> {
        self.availability.as_ref()
    }

    pub fn list(&self) -> &[PullRequestSummary] {
        &self.list
    }

    pub fn is_loading(&self) -> bool {
        self.loading || self.checking || self.details_loading || self.busy.is_some()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn selected(&self) -> Option<u32> {
        self.selected
    }

    pub fn details(&self) -> Option<&PullRequestDetails> {
        self.details.as_ref()
    }

    pub fn comments_error(&self) -> Option<&str> {
        self.comments_error.as_deref()
    }

    pub fn threads(&self) -> Vec<ReviewThread> {
        threads_of(&self.comments)
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    pub fn review_input(&self) -> &Entity<InputState> {
        &self.review_body
    }

    pub fn state_filter(&self) -> PrStateFilter {
        self.state_filter
    }

    /// The first showing checks gh and the repository, then lists the pull requests.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.started {
            return;
        }
        self.started = true;
        self.check(cx);
    }

    /// Checks gh, the login and the repository again, then lists the pull requests.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        self.started = true;
        self.checking = true;
        self.check_seq += 1;
        let check_seq = self.check_seq;
        let task =
            self.backend.call_trusted(cx, |host, w| async move { ops::github::gh_availability(&host, &w, None).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.check_seq != check_seq {
                    return;
                }
                this.checking = false;
                this.availability = Some(result.unwrap_or_else(|e| GhAvailability::Error { message: e.message }));
                if this.repo().is_some() {
                    this.refresh(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn set_state_filter(&mut self, state: PrStateFilter, cx: &mut Context<Self>) {
        self.state_filter = state;
        self.refresh(cx);
    }

    /// Lists the pull requests of the filters.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.repo().is_none() {
            return;
        }
        self.seq += 1;
        let seq = self.seq;
        self.loading = true;
        let query = PrListQuery {
            state: self.state_filter,
            author_me: false,
            review_requested: false,
            assignee_me: false,
            search: self.search.read(cx).value().to_string(),
            limit: 100,
        };
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::github::gh_pr_list(&host, &w, None, query).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.seq != seq {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(list) => {
                        this.list = list;
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Shows pull request `number`: its details and review comments.
    pub fn open(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.selected != Some(number) {
            self.details = None;
            self.comments.clear();
            self.comments_error = None;
        }
        self.selected = Some(number);
        self.creating = None;
        self.notice = None;
        self.reload(cx);
    }

    pub fn back(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.details = None;
        self.comments.clear();
        self.comments_error = None;
        self.notice = None;
        cx.notify();
    }

    /// Forgets everything read for the previous project; the next showing checks gh and the repository again.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.seq += 1;
        self.check_seq += 1;
        self.shown_repo = None;
        let started = self.started;
        self.started = false;
        (self.availability, self.checking, self.loading, self.details_loading) = (None, false, false, false);
        (self.list, self.selected, self.details, self.creating) = (Vec::new(), None, None, None);
        (self.comments, self.comments_error, self.error, self.notice) = (Vec::new(), None, None, None);
        self.diffs.clear();
        self.busy = None;
        if started {
            self.start(cx);
        }
        cx.notify();
    }

    /// Reads the shown pull request again (and its comments, handing the threads to its open diffs).
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(number) = self.selected else { return };
        self.details_loading = true;
        let repo = self.repo().map(|r| r.name_with_owner.clone());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let details = ops::github::gh_pr_view(&host, &w, None, number).await?;
            let comments = ops::github::gh_pr_review_comments(&host, &w, None, number).await;
            Ok((details, comments))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.selected != Some(number) {
                    return;
                }
                this.details_loading = false;
                match result {
                    Ok((details, comments)) => {
                        this.details = Some(details);
                        this.shown_repo = repo;
                        match comments {
                            Ok(comments) => {
                                this.comments = comments;
                                this.comments_error = None;
                                this.hand_threads(cx);
                            }
                            Err(e) => this.comments_error = Some(e.message),
                        }
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn hand_threads(&mut self, cx: &mut Context<Self>) {
        let threads = self.threads();
        self.diffs.retain(|(_, _, d)| d.upgrade().is_some());
        let repo = self.shown_repo.clone().unwrap_or_default();
        for tab in self
            .diffs
            .iter()
            .filter(|(r, n, _)| *r == repo && Some(*n) == self.selected)
            .filter_map(|(_, _, d)| d.upgrade())
        {
            tab.update(cx, |t, cx| t.set_review_threads(threads.clone(), cx));
        }
    }

    /// Runs `work` on the backend as the window's one operation, then reads the pull request (and the list) again.
    fn act<T: Send + 'static, Fut>(
        &mut self,
        what: &'static str,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        work: impl FnOnce(std::sync::Arc<ide_host::Host>, std::sync::Arc<str>) -> Fut + Send + 'static,
        cx: &mut Context<Self>,
    ) where
        Fut: std::future::Future<Output = IdeResult<T>> + Send + 'static,
    {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(what);
        self.error = None;
        self.notice = None;
        let task = self.backend.call_trusted(cx, work);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                match result {
                    Ok(value) => done(this, value, cx),
                    Err(e) => this.error = Some(format!("{what} failed: {}", e.message)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Keeps the review field with the pull request it was typed for: the text of the one left is put aside and the
    /// shown one's own draft comes back.
    fn sync_review_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.repo().map(|r| r.name_with_owner.clone()).unwrap_or_default();
        let shown = self.selected.map(|n| (repo, n));
        if shown == self.review_for {
            return;
        }
        let typed = self.review_body.read(cx).value().to_string();
        if let Some(left) = self.review_for.take() {
            if typed.trim().is_empty() {
                self.review_drafts.remove(&left);
            } else {
                self.review_drafts.insert(left, typed);
            }
        }
        let draft = shown.as_ref().and_then(|k| self.review_drafts.get(k)).cloned().unwrap_or_default();
        self.review_body.update(cx, |f, cx| f.set_value(draft, window, cx));
        self.review_for = shown;
    }

    /// Submits a review of the shown pull request with the text of the review field.
    pub fn submit_review(&mut self, event: ReviewEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(number) = self.selected else { return };
        self.sync_review_draft(window, cx);
        let body = self.review_body.read(cx).value().trim().to_owned();
        let field = self.review_body.clone();
        let window = window.window_handle();
        let label = match event {
            ReviewEvent::Approve => "Approve",
            ReviewEvent::RequestChanges => "Request changes",
            ReviewEvent::Comment => "Comment",
        };
        self.act(
            label,
            move |this, (), cx| {
                window.update(cx, |_, window, cx| field.update(cx, |f, cx| f.set_value("", window, cx))).ok();
                this.notice = Some("Review submitted".to_owned());
                this.reload(cx);
                this.refresh(cx);
            },
            move |host, w| async move { ops::github::gh_pr_review(&host, &w, None, number, event, body).await },
            cx,
        );
    }

    /// Merges the shown pull request with `method` (`PUT pulls/{n}/merge`).
    pub fn merge(&mut self, method: MergeMethod, cx: &mut Context<Self>) {
        let (Some(number), Some(repo)) = (self.selected, self.shown_repo.clone()) else {
            return;
        };
        // The head the reviewer saw: GitHub refuses the merge when the branch has moved on since.
        let Some(sha) = self.details.as_ref().filter(|d| d.summary.number == number).map(|d| d.head_oid.clone()) else {
            return;
        };
        let body = serde_json::json!({ "merge_method": method.api(), "sha": sha }).to_string();
        self.act(
            method.label(),
            move |this, merged: Result<String, String>, cx| {
                match merged {
                    Ok(_) => {
                        this.notice = Some(format!("#{number} merged"));
                        this.refresh(cx);
                    }
                    // A notice, as the reload that shows the new head clears errors.
                    Err(moved) => this.notice = Some(moved),
                }
                this.reload(cx);
            },
            move |host, w| async move {
                let request = GhApiRequest {
                    method: "PUT".into(),
                    endpoint: format!("repos/{repo}/pulls/{number}/merge"),
                    body: Some(body),
                    paginate: false,
                    host: None,
                };
                match ops::github::gh_api(&host, &w, None, request).await {
                    Ok(text) => Ok(Ok(text)),
                    Err(e) if e.message.contains("Head branch was modified") => Ok(Err(
                        "The pull request has new commits since it was shown; review them and merge again".into(),
                    )),
                    Err(e) => Err(e),
                }
            },
            cx,
        );
    }

    /// Checks out the shown pull request's branch (`gh pr checkout`).
    pub fn checkout(&mut self, cx: &mut Context<Self>) {
        let Some(number) = self.selected else { return };
        let git = self.git.clone();
        self.act(
            "Checkout",
            move |this, (), cx| {
                this.notice = Some(format!("Checked out #{number}"));
                git.update(cx, |g, cx| g.refresh(cx));
            },
            move |host, w| async move {
                let output = Channel::new(|_: String| {});
                ops::github::gh_pr_checkout(&host, &w, None, RequestId::next(), number, output).await
            },
            cx,
        );
    }

    /// Opens the review diff of `path` (one of the changed files): the merge base against the head, with the comment
    /// threads; the other changed files are a step away.
    pub fn open_diff(&mut self, path: &str, cx: &mut Context<Self>) {
        let (Some(number), Some(details), Some(repo)) = (self.selected, self.details.as_ref(), self.shown_repo.clone())
        else {
            return;
        };
        let (head, base, base_ref) =
            (details.head_oid.clone(), details.base_oid.clone(), details.summary.base_ref.clone());
        let wanted = path.to_owned();
        self.act(
            "Opening the diff",
            move |this, revs: ide_github::PrDiffRevisions, cx| {
                let root = revs.root.0.clone();
                let chain: Vec<ChainFile> = revs
                    .files
                    .iter()
                    .map(|f| ChainFile { path: root.join(&f.path), old: f.old_path.as_ref().map(|o| root.join(o)) })
                    .collect();
                let at = revs.files.iter().position(|f| f.path == wanted).unwrap_or(0);
                let Some(workspace) = this.workspace.upgrade() else { return };
                let tab = workspace
                    .update(cx, |w, cx| w.open_review_diff(chain, at, revs.base.clone(), revs.head.clone(), cx));
                let post = this.poster(number, revs.head.clone(), cx);
                let threads = this.threads();
                tab.update(cx, |t, cx| t.set_review(threads, post, cx));
                let repo = this.shown_repo.clone().unwrap_or_default();
                this.diffs.push((repo, number, tab.downgrade()));
            },
            move |host, w| async move {
                let output = Channel::new(|_: String| {});
                ops::github::gh_pr_prepare_diff(
                    &host,
                    &w,
                    None,
                    RequestId::next(),
                    number,
                    head,
                    base,
                    base_ref,
                    repo,
                    output,
                )
                .await
            },
            cx,
        );
    }

    /// Posts a reply or a new line comment of pull request `number`, then reads the comments again.
    fn poster(&self, number: u32, head: String, cx: &Context<Self>) -> Poster {
        let (backend, me) = (self.backend.clone(), cx.entity().downgrade());
        let repo = self.shown_repo.clone().unwrap_or_default();
        Rc::new(move |post: ReviewPost, cx: &mut App| {
            let (endpoint, body) = match post {
                // No thread here is given as one that can be resolved.
                ReviewPost::Resolve { .. } => return Task::ready(Err(IdeError::invalid("resolving a thread"))),
                ReviewPost::Reply { to, body } => {
                    (format!("repos/{repo}/pulls/{number}/comments/{to}/replies"), serde_json::json!({ "body": body }))
                }
                ReviewPost::New { path, line, side, body, .. } => (
                    format!("repos/{repo}/pulls/{number}/comments"),
                    serde_json::json!({
                        "body": body, "commit_id": head, "path": path, "line": line,
                        "side": if side == DiffSide::Original { "LEFT" } else { "RIGHT" },
                    }),
                ),
            };
            let task = backend.call_trusted(cx, move |host, w| async move {
                let request = GhApiRequest {
                    method: "POST".into(),
                    endpoint,
                    body: Some(body.to_string()),
                    paginate: false,
                    host: None,
                };
                ops::github::gh_api(&host, &w, None, request).await?;
                ops::github::gh_pr_review_comments(&host, &w, None, number).await
            });
            let me = me.clone();
            cx.spawn(async move |cx| {
                let comments = task.await?;
                me.update(cx, |this, cx| {
                    if this.selected == Some(number) {
                        this.comments = comments;
                        this.hand_threads(cx);
                        cx.notify();
                    }
                })
                .ok();
                Ok(())
            })
        })
    }

    /// Shows the New Pull Request form for the current branch.
    pub fn start_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let base = self.repo().and_then(|r| r.default_branch.clone()).unwrap_or_else(|| "main".into());
        let title = self.git.read(cx).branch_name().unwrap_or_default().to_owned();
        self.creating = Some(CreateForm {
            title: cx.new(|cx| InputState::new(window, cx).placeholder("Title").default_value(title)),
            body: cx.new(|cx| InputState::new(window, cx).placeholder("Description")),
            base: cx.new(|cx| InputState::new(window, cx).default_value(base)),
            draft: false,
            push: true,
        });
        self.selected = None;
        self.details = None;
        cx.notify();
    }

    pub fn is_creating(&self) -> bool {
        self.creating.is_some()
    }

    /// The fields of the form: title, description, base branch.
    pub fn create_inputs(&self) -> Option<[Entity<InputState>; 3]> {
        self.creating.as_ref().map(|f| [f.title.clone(), f.body.clone(), f.base.clone()])
    }

    pub fn set_create_options(&mut self, draft: bool, push: bool, cx: &mut Context<Self>) {
        if let Some(form) = self.creating.as_mut() {
            form.draft = draft;
            form.push = push;
            cx.notify();
        }
    }

    /// Creates the pull request of the form, then shows it.
    pub fn create(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.creating.as_ref() else { return };
        let value = |e: &Entity<InputState>| e.read(cx).value().to_string();
        let pr = CreatePullRequest {
            title: value(&form.title),
            body: value(&form.body),
            base: value(&form.base),
            draft: form.draft,
            push: form.push,
        };
        self.act(
            "Create pull request",
            |this, url: String, cx| {
                this.creating = None;
                this.notice = Some(format!("Created {url}"));
                let number = url.rsplit('/').next().and_then(|n| n.parse::<u32>().ok());
                this.refresh(cx);
                if let Some(number) = number {
                    this.open(number, cx);
                }
            },
            move |host, w| async move {
                let output = Channel::new(|_: String| {});
                ops::github::gh_pr_create(&host, &w, None, RequestId::next(), pr, output).await
            },
            cx,
        );
    }

    pub fn cancel_create(&mut self, cx: &mut Context<Self>) {
        self.creating = None;
        cx.notify();
    }

    fn open_url(&self, cx: &mut App) {
        if let Some(d) = &self.details {
            cx.open_url(&d.summary.url);
        }
    }
}

impl Focusable for PullRequestsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A button tests and the inspector can find by its id.
fn tagged(id: impl Into<String>, button: Button) -> Div {
    let id = id.into();
    div().debug_selector(move || id.clone()).child(button)
}

fn section(title: &'static str, p: &theme::Palette) -> Div {
    div()
        .pt_2()
        .pb_1()
        .text_size(metrics::fs_small())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.fg_secondary)
        .child(title)
}

pub(super) fn badge(text: String, p: &theme::Palette) -> Div {
    div()
        .px_1()
        .rounded(metrics::control_radius())
        .border_1()
        .border_color(p.border)
        .text_size(metrics::fs_small())
        .text_color(p.fg_secondary)
        .child(text)
}

impl PullRequestsPanel {
    fn render_unavailable(&self, p: &theme::Palette, cx: &mut Context<Self>) -> Div {
        let text = match &self.availability {
            None => "Checking GitHub\u{2026}".to_owned(),
            Some(GhAvailability::NotInstalled) => "The GitHub CLI (gh) is not installed.".to_owned(),
            Some(GhAvailability::NotLoggedIn { .. }) => {
                "Not logged in to GitHub. Run gh auth login, or choose the account in Git \u{203a} GitHub Accounts\u{2026}"
                    .to_owned()
            }
            Some(GhAvailability::NotGitHub { .. }) => "Not connected to a GitHub repository".to_owned(),
            Some(GhAvailability::Error { message }) => message.clone(),
            Some(GhAvailability::Ready { .. }) => String::new(),
        };
        div()
            .debug_selector(|| "gh-prs-unavailable".into())
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .text_color(p.fg_muted)
            .child(text)
            .when(self.availability.is_some(), |d| {
                d.child(tagged(
                    "gh-prs-check",
                    Button::new("gh-prs-check")
                        .small()
                        .label("Check Again")
                        .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
                ))
            })
    }

    fn render_list(&self, p: &theme::Palette, cx: &mut Context<Self>) -> Div {
        let tabs = div().flex().flex_row().gap_1().children(STATES.iter().map(|(state, label)| {
            let state = *state;
            let id = SharedString::from(format!("gh-prs-state-{}", label.to_lowercase()));
            let selector = id.to_string();
            div()
                .id(id)
                .debug_selector(move || selector.clone())
                .px_2()
                .h(px(22.))
                .flex()
                .items_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(self.state_filter == state, |d| d.bg(p.selected))
                .hover(|d| d.bg(p.hover))
                .child(*label)
                .on_click(cx.listener(move |this, _, _, cx| this.set_state_filter(state, cx)))
        }));
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .pb_1()
            .child(div().flex_1().min_w_0().child(Input::new(&self.search).small()))
            .child(
                div().debug_selector(|| "gh-prs-refresh".into()).child(
                    crate::find::icon_button(
                        "gh-prs-refresh",
                        "refresh",
                        "Refresh Pull Requests List".into(),
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                ),
            )
            .child(
                div().debug_selector(|| "gh-prs-new".into()).child(
                    crate::find::icon_button("gh-prs-new", "plus", "New Pull Request".into(), false, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.start_create(window, cx))),
                ),
            );
        let rows = self.list.iter().enumerate().map(|(i, pr)| {
            let number = pr.number;
            div()
                .id(("gh-pr-row", i))
                .debug_selector(move || format!("gh-pr-row-{number}"))
                .px_2()
                .py_1()
                .flex()
                .flex_col()
                .gap_0p5()
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .child(div().flex_1().min_w_0().truncate().child(pr.title.clone()))
                        .child(div().flex_none().text_color(p.fg_muted).child(format!("#{number}"))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_1()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(format!("{} \u{b7} {} \u{2192} {}", pr.author, pr.head_ref, pr.base_ref))
                        .children(badges(pr).into_iter().map(|b| badge(b, p))),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.open(number, cx)))
        });
        let empty = (self.list.is_empty()).then(|| {
            div().p_2().text_color(p.fg_muted).child(if self.loading { "Loading\u{2026}" } else { "No pull requests" })
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(div().px_2().py_1().child(tabs.flex_wrap()))
            .child(div().id("gh-prs-list").flex_1().min_h_0().overflow_y_scroll().children(rows).children(empty))
    }

    fn render_details(&self, d: &PullRequestDetails, p: &theme::Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let s = &d.summary;
        let busy = self.busy.is_some();
        let open = s.state == PrState::Open;
        let merges = self.repo().map(|r| MergeMethod::ALL.into_iter().filter(|m| m.allowed(r)).collect::<Vec<_>>());
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div().debug_selector(|| "gh-pr-back".into()).child(
                    crate::find::icon_button("gh-pr-back", "chevron-left", "Back to the list".into(), false, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
                ),
            )
            .child(
                div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).child(format!("{} #{}", s.title, s.number)),
            )
            .child(
                div().debug_selector(|| "gh-pr-browser".into()).child(
                    crate::find::icon_button("gh-pr-browser", "external-link", "Open on GitHub".into(), false, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.open_url(cx))),
                ),
            );
        let state = match s.state {
            PrState::Open if s.is_draft => "Draft",
            PrState::Open => "Open",
            PrState::Closed => "Closed",
            PrState::Merged => "Merged",
        };
        let actions = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .child(tagged(
                "gh-pr-checkout",
                Button::new("gh-pr-checkout")
                    .small()
                    .label("Checkout")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.checkout(cx))),
            ))
            .when(open, |el| {
                el.children(merges.unwrap_or_default().into_iter().map(|m| {
                    tagged(
                        format!("gh-pr-merge-{}", m.api()),
                        Button::new(SharedString::from(format!("gh-pr-merge-{}", m.api())))
                            .small()
                            .label(m.label())
                            .disabled(busy || d.mergeable == "CONFLICTING")
                            .on_click(cx.listener(move |this, _, _, cx| this.merge(m, cx))),
                    )
                }))
            });
        let review = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().debug_selector(|| "gh-pr-review-input".into()).child(Input::new(&self.review_body).small()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .child(tagged(
                        "gh-pr-approve",
                        Button::new("gh-pr-approve")
                            .small()
                            .primary()
                            .label("Approve")
                            .disabled(busy || !open)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.submit_review(ReviewEvent::Approve, window, cx)),
                            ),
                    ))
                    .child(tagged(
                        "gh-pr-request-changes",
                        Button::new("gh-pr-request-changes")
                            .small()
                            .label("Request Changes")
                            .disabled(busy || !open)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_review(ReviewEvent::RequestChanges, window, cx)
                            })),
                    ))
                    .child(tagged(
                        "gh-pr-comment",
                        Button::new("gh-pr-comment").small().label("Comment").disabled(busy).on_click(
                            cx.listener(|this, _, window, cx| this.submit_review(ReviewEvent::Comment, window, cx)),
                        ),
                    )),
            );
        let files = d.files.iter().enumerate().map(|(i, f)| {
            let path = f.path.clone();
            let kind = match f.change_type.as_str() {
                "ADDED" => "A",
                "DELETED" => "D",
                "RENAMED" => "R",
                _ => "M",
            };
            let threads = self.comments.iter().filter(|c| c.path == f.path && c.in_reply_to.is_none()).count();
            div()
                .id(("gh-pr-file", i))
                .debug_selector({
                    let path = f.path.clone();
                    move || format!("gh-pr-file-{path}")
                })
                .px_1()
                .flex()
                .flex_row()
                .gap_2()
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .child(div().w(px(12.)).text_color(p.fg_muted).child(kind))
                .child(div().flex_1().min_w_0().truncate().child(f.path.clone()))
                .when(threads > 0, |d| {
                    d.child(badge(format!("{threads} comment{}", if threads == 1 { "" } else { "s" }), p))
                })
                .child(div().text_color(p.success).child(format!("+{}", f.additions)))
                .child(div().text_color(p.danger).child(format!("-{}", f.deletions)))
                .on_click(cx.listener(move |this, _, _, cx| this.open_diff(&path, cx)))
        });
        div()
            .id("gh-pr-details")
            .debug_selector(|| "gh-pr-details".into())
            .size_full()
            .overflow_y_scroll()
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(header)
            .when_some(self.comments_error.clone(), |d, e| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_color(p.danger)
                        .child(div().flex_1().min_w_0().child(format!("Review comments are not loaded: {e}")))
                        .child(tagged(
                            "gh-pr-comments-retry",
                            Button::new("gh-pr-comments-retry")
                                .small()
                                .label("Retry")
                                .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                        )),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .text_color(p.fg_muted)
                    .child(badge(state.to_owned(), p))
                    .child(
                        div()
                            .min_w_0()
                            .child(format!("{} wants to merge {} into {}", s.author, s.head_ref, s.base_ref)),
                    )
                    .children(s.labels.iter().map(|l| badge(l.name.clone(), p))),
            )
            .child(actions)
            .child(section("Review", p))
            .child(review)
            .child(section("Description", p))
            .child(div().whitespace_normal().child(if d.body.trim().is_empty() {
                "No description provided.".to_owned()
            } else {
                d.body.clone()
            }))
            .child(section("Checks", p))
            .children(d.checks.is_empty().then(|| div().text_color(p.fg_muted).child("No checks")))
            .children(d.checks.iter().map(|c| {
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .items_center()
                    .child(crate::icons::icon(check_icon(c.status), metrics::ICON, cx))
                    .child(match &c.workflow {
                        Some(w) if !w.is_empty() => format!("{w} / {}", c.name),
                        _ => c.name.clone(),
                    })
            }))
            .child(section("Reviewers", p))
            .children(d.reviewers.is_empty().then(|| div().text_color(p.fg_muted).child("No reviewers")))
            .children(d.reviewers.iter().map(|r| {
                div()
                    .debug_selector({
                        let login = r.login.clone();
                        move || format!("gh-pr-reviewer-{login}")
                    })
                    .child(format!("{} \u{b7} {}", r.login, reviewer_state(&r.state)))
            }))
            .child(section("Commits", p))
            .children(d.commits.iter().map(|c| {
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(div().text_color(p.fg_muted).child(c.oid.chars().take(7).collect::<String>()))
                    .child(div().flex_1().min_w_0().truncate().child(c.headline.clone()))
            }))
            .child(section("Files", p))
            .children(files)
            .when(!d.timeline.is_empty(), |el| {
                el.child(section("Conversation", p)).children(d.timeline.iter().map(|t| {
                    div()
                        .py_0p5()
                        .flex()
                        .flex_col()
                        .child(div().text_color(p.fg_muted).child(match &t.review_state {
                            Some(state) => format!("{} \u{b7} {}", t.author, reviewer_state(state)),
                            None => t.author.clone(),
                        }))
                        .when(!t.body.trim().is_empty(), |d| d.child(div().whitespace_normal().child(t.body.clone())))
                }))
            })
    }

    fn render_create(&self, form: &CreateForm, p: &theme::Palette, cx: &mut Context<Self>) -> Div {
        let branch = self.git.read(cx).branch_name().unwrap_or("?").to_owned();
        let busy = self.busy.is_some();
        let (draft, push) = (form.draft, form.push);
        div()
            .debug_selector(|| "gh-pr-create".into())
            .size_full()
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("New Pull Request"))
            .child(div().text_color(p.fg_muted).child(format!("From {branch} into")))
            .child(Input::new(&form.base).small())
            .child(Input::new(&form.title).small())
            .child(Input::new(&form.body).small())
            .child(
                Checkbox::new("gh-pr-create-draft")
                    .label("Draft")
                    .checked(draft)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_create_options(!draft, push, cx))),
            )
            .child(
                Checkbox::new("gh-pr-create-push")
                    .label("Push the branch first")
                    .checked(push)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_create_options(draft, !push, cx))),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(tagged(
                        "gh-pr-create-ok",
                        Button::new("gh-pr-create-ok")
                            .small()
                            .primary()
                            .label("Create Pull Request")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                    ))
                    .child(tagged(
                        "gh-pr-create-cancel",
                        Button::new("gh-pr-create-cancel")
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_create(cx))),
                    )),
            )
    }
}

impl Render for PullRequestsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_review_draft(window, cx);
        if !self.started {
            cx.spawn(async move |this, cx| this.update(cx, |this, cx| this.start(cx)).ok()).detach();
        }
        let p = *theme::palette(cx);
        let status = self
            .error
            .clone()
            .map(|e| (e, p.danger))
            .or_else(|| self.busy.map(|b| (format!("{b}\u{2026}"), p.fg_muted)))
            .or_else(|| self.notice.clone().map(|n| (n, p.fg_muted)));
        let body = if self.repo().is_none() {
            self.render_unavailable(&p, cx).into_any_element()
        } else if let Some(form) = &self.creating {
            self.render_create(form, &p, cx).into_any_element()
        } else if let Some(details) = self.details.as_ref().filter(|d| Some(d.summary.number) == self.selected) {
            self.render_details(details, &p, cx).into_any_element()
        } else if self.selected.is_some() {
            div().p_2().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()
        } else {
            self.render_list(&p, cx).into_any_element()
        };
        div()
            .id("gh-prs")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .children(status.map(|(text, color)| {
                div()
                    .debug_selector(|| "gh-prs-status".into())
                    .px_2()
                    .py_1()
                    .text_size(metrics::fs_small())
                    .text_color(color)
                    .child(text)
            }))
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn pr() -> PullRequestSummary {
        PullRequestSummary {
            number: 7,
            title: "Fix".into(),
            author: "bob".into(),
            state: PrState::Open,
            is_draft: true,
            head_ref: "fix".into(),
            base_ref: "main".into(),
            created_at: String::new(),
            updated_at: String::new(),
            labels: vec![ide_github::PrLabel { name: "bug".into(), color: "ff0000".into() }],
            review_decision: Some("APPROVED".into()),
            url: String::new(),
            additions: 1,
            deletions: 0,
        }
    }

    #[test]
    fn a_row_shows_draft_review_decision_and_labels() {
        assert_eq!(badges(&pr()), ["Draft", "Approved", "bug"]);
        let merged = PullRequestSummary { state: PrState::Merged, is_draft: false, review_decision: None, ..pr() };
        assert_eq!(badges(&merged), ["Merged", "bug"]);
    }

    #[test]
    fn merge_methods_follow_the_repository() {
        let repo = GhRepo {
            name_with_owner: "me/app".into(),
            url: String::new(),
            default_branch: None,
            merge_commit_allowed: true,
            squash_merge_allowed: false,
            rebase_merge_allowed: true,
            viewer_permission: String::new(),
        };
        let allowed: Vec<_> = MergeMethod::ALL.into_iter().filter(|m| m.allowed(&repo)).map(MergeMethod::api).collect();
        assert_eq!(allowed, ["merge", "rebase"]);
    }
}
